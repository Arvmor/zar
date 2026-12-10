//! The MCP client manager (PLAN.md Phase 3): one open session per
//! `MCP_SERVERS` entry, tools exposed as `<server>__<tool>`, frozen at
//! startup so the prompt prefix stays byte-stable for provider caching.
//!
//! The manager implements the runner's [`ToolExecutor`]: tool calls route to
//! the owning session under `MCP_TOOL_TIMEOUT_S`; a session-level failure
//! reconnects once and retries once, then returns a tool error (never a run
//! failure — the model decides what to do with it).
//!
//! Startup: every server must connect and answer `tools/list` within
//! [`STARTUP_WINDOW`]; after that the adapter exits non-zero so the task
//! supervisor replaces it. A changed tool list needs a redeploy.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::llm::{ChatTool, FunctionSpec};
use crate::runner::ToolExecutor;

use rmcp::model::{CallToolRequestParams, PaginatedRequestParams};
use rmcp::service::RunningService;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{RoleClient, serve_client};

/// Startup connection retry window (PLAN.md Phase 3: up to 60 s, then exit).
pub const STARTUP_WINDOW: Duration = Duration::from_secs(60);

/// The client type for every session: rmcp's do-nothing handler.
type Client = RunningService<RoleClient, ()>;

/// Connects to every configured MCP server and routes tool calls.
pub struct Manager {
    /// Server name → URL, for reconnects. Frozen at startup.
    servers: BTreeMap<String, String>,
    /// Server name → bearer token (`MCP_AUTH_<NAME>`), for reconnects.
    auth: BTreeMap<String, String>,
    /// Qualified tool name (`<server>__<tool>`) → server name. Frozen.
    routes: BTreeMap<String, String>,
    /// The frozen tool list, fed to [`crate::prompt::Prompt::build`].
    tools: Vec<ChatTool>,
    /// Qualified tool names that count as writes (PLAN.md Phase 4): every
    /// tool whose MCP annotations do not say `readOnlyHint: true`. Frozen
    /// at startup, read per call.
    write_tools: std::collections::HashSet<String>,
    /// Live sessions, keyed by server name; swapped on reconnect. Shared
    /// through `Arc` so concurrent calls ride one connection per server.
    sessions: tokio::sync::Mutex<BTreeMap<String, Arc<Client>>>,
    tool_timeout: Duration,
}

impl Manager {
    /// Connect every server and freeze the tool list.
    ///
    /// `servers` is the ordered `MCP_SERVERS` config (`name=url` pairs);
    /// names were validated by [`crate::config`]. `auth` maps a server name
    /// to the bearer token sent as `Authorization` (`MCP_AUTH_<NAME>`).
    /// Servers connect concurrently; each gets [`STARTUP_WINDOW`] of
    /// backoff-retrying. Any server still down at the window end fails startup.
    pub async fn connect_all(
        servers: &[(String, String)],
        auth: &BTreeMap<String, String>,
        tool_timeout: Duration,
    ) -> Result<Self, String> {
        // Duplicate server names would silently shadow each other.
        let mut seen_servers = std::collections::HashSet::new();
        for (name, _) in servers {
            if !seen_servers.insert(name.as_str()) {
                return Err(format!("MCP_SERVERS has duplicate server name {name:?}"));
            }
        }

        // Connect each server concurrently, each within its own window.
        let mut joined = tokio::task::JoinSet::new();
        for (name, url) in servers {
            let name = name.clone();
            let url = url.clone();
            let token = auth.get(&name).cloned();
            joined.spawn(async move {
                let connected = connect_with_retry(&name, &url, token.as_deref()).await?;
                Ok::<(String, String, Client, Vec<rmcp::model::Tool>), String>((
                    name,
                    url,
                    connected.0,
                    connected.1,
                ))
            });
        }

        let manager_servers: BTreeMap<String, String> = servers.iter().cloned().collect();
        let mut sessions: BTreeMap<String, Arc<Client>> = BTreeMap::new();
        let mut routes: BTreeMap<String, String> = BTreeMap::new();
        let mut tools: Vec<ChatTool> = Vec::new();
        let mut write_tools: std::collections::HashSet<String> = std::collections::HashSet::new();

        while let Some(result) = joined.join_next().await {
            let (name, _url, client, listed) = match result {
                Ok(Ok(tuple)) => tuple,
                Ok(Err(err)) => return Err(err),
                Err(join_err) => {
                    return Err(format!("MCP connect task panicked: {join_err}"));
                }
            };
            // Reuse the connection established during the listing round.
            sessions.insert(name.clone(), Arc::new(client));
            for tool in listed {
                validate_tool_name(&tool.name)?;
                let qualified = format!("{name}__{}", tool.name);
                if routes.insert(qualified.clone(), name.clone()).is_some() {
                    return Err(format!("duplicate MCP tool name {qualified:?}"));
                }
                // No `readOnlyHint: true` annotation ⇒ counts as a write.
                let read_only = tool
                    .annotations
                    .as_ref()
                    .and_then(|a| a.read_only_hint)
                    .unwrap_or(false);
                if !read_only {
                    write_tools.insert(qualified.clone());
                }
                tools.push(chat_tool(&qualified, &tool));
            }
        }

        Ok(Self {
            servers: manager_servers,
            auth: auth.clone(),
            routes,
            tools,
            write_tools,
            sessions: tokio::sync::Mutex::new(sessions),
            tool_timeout,
        })
    }

    /// The frozen tool list (MCP tools only; `respond` is appended by
    /// [`crate::prompt::Prompt::build`]).
    pub fn tools(&self) -> Vec<ChatTool> {
        self.tools.clone()
    }

    /// One connected session, reconnecting on demand. Shared through `Arc`.
    async fn session(&self, server: &str) -> Result<Arc<Client>, String> {
        let mut sessions = self.sessions.lock().await;
        if let Some(client) = sessions.get(server) {
            // Cheap liveness check: a cancelled/closed service is replaced.
            if !client.is_closed() {
                return Ok(Arc::clone(client));
            }
        }
        let url = self
            .servers
            .get(server)
            .ok_or_else(|| format!("unknown MCP server {server:?}"))?
            .clone();
        let token = self.auth.get(server).map(String::as_str);
        let client = Arc::new(connect_client(&url, token).await?);
        sessions.insert(server.to_string(), Arc::clone(&client));
        Ok(client)
    }

    /// Call `<server>__<tool>`: route, apply the per-tool timeout, and on a
    /// session-level failure reconnect once and retry once.
    async fn call(&self, qualified: &str, arguments: &Value) -> Result<Value, String> {
        let server = self
            .routes
            .get(qualified)
            .ok_or_else(|| format!("no MCP server provides tool {qualified:?}"))?
            .clone();

        let mut last_error: Option<String> = None;
        // Attempt 0: the current session. Attempt 1: one reconnect + retry.
        for _ in 0..2 {
            let client = match self.session(&server).await {
                Ok(client) => client,
                Err(err) => {
                    last_error = Some(err);
                    continue;
                }
            };
            // The wire name drops the `<server>__` prefix: the server only
            // knows its own tool names.
            let bare = bare_tool_name(qualified, &server);
            let params = CallToolRequestParams::new(bare.to_string())
                .with_arguments(arguments.as_object().cloned().unwrap_or_default());
            match tokio::time::timeout(self.tool_timeout, client.call_tool(params)).await {
                Ok(Ok(result)) => return result_to_value(result),
                Ok(Err(err)) => {
                    // Session-level failure: the next attempt reconnects.
                    tracing::warn!(
                        server = %server,
                        tool = %qualified,
                        error = %err,
                        "MCP session failed; reconnecting once"
                    );
                    last_error = Some(format!("MCP session error: {err}"));
                    self.sessions.lock().await.remove(&server);
                }
                Err(_) => {
                    // Timeout: the call is gone, but the session may be
                    // healthy — report the tool error without reconnecting.
                    return Err(format!(
                        "tool {qualified:?} timed out after {}s",
                        self.tool_timeout.as_secs()
                    ));
                }
            }
        }
        Err(match last_error {
            Some(err) => format!("tool {qualified:?} failed: {err}"),
            None => format!("tool {qualified:?} failed: session unavailable"),
        })
    }
}

impl ToolExecutor for Manager {
    async fn call(&self, name: &str, arguments: &Value) -> Result<Value, String> {
        self.call(name, arguments).await
    }

    fn is_write(&self, name: &str) -> bool {
        self.write_tools.contains(name)
    }
}

/// Connect one server and list its tools, retrying with backoff until the
/// startup window expires. Returns the live session plus its frozen tool list.
async fn connect_with_retry(
    name: &str,
    url: &str,
    token: Option<&str>,
) -> Result<(Client, Vec<rmcp::model::Tool>), String> {
    let deadline = Instant::now() + STARTUP_WINDOW;
    let mut delay = Duration::from_millis(250);
    // Assigned in the first `Err` arm before any read.
    let mut last_error;
    loop {
        match connect_and_list(name, url, token).await {
            Ok(connected) => return Ok(connected),
            Err(err) => {
                last_error = err;
                if Instant::now() >= deadline {
                    return Err(format!(
                        "MCP server {name:?} ({url}) did not connect within {:?}: {last_error}",
                        STARTUP_WINDOW
                    ));
                }
                tracing::warn!(
                    server = %name,
                    error = %last_error,
                    delay_ms = delay.as_millis() as u64,
                    "MCP server not ready; retrying"
                );
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(5));
            }
        }
    }
}

/// One connect + initialize + `tools/list` (paginated) round trip. The
/// session is kept: the caller stores it as the live connection.
async fn connect_and_list(
    name: &str,
    url: &str,
    token: Option<&str>,
) -> Result<(Client, Vec<rmcp::model::Tool>), String> {
    let client = connect_client(url, token).await?;
    let mut tools = Vec::new();
    let mut cursor: Option<String> = None;
    // Bound the pagination loop; a misbehaving server cannot spin forever.
    for _ in 0..1000 {
        let params = cursor
            .as_ref()
            .map(|c| PaginatedRequestParams::default().with_cursor(Some(c.clone())));
        let page = client
            .list_tools(params)
            .await
            .map_err(|e| format!("tools/list failed: {e}"))?;
        tools.extend(page.tools);
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => return Ok((client, tools)),
        }
    }
    Err(format!(
        "MCP server {name:?} paginated past 1000 tool pages"
    ))
}

/// One connected client over streamable HTTP, with `Authorization: Bearer`
/// when the server has a token.
async fn connect_client(url: &str, token: Option<&str>) -> Result<Client, String> {
    let mut config = StreamableHttpClientTransportConfig::with_uri(url);
    if let Some(token) = token {
        config = config.auth_header(token);
    }
    let transport = StreamableHttpClientTransport::from_config(config);
    serve_client((), transport)
        .await
        .map_err(|e| format!("connecting to {url}: {e}"))
}

/// `<server>__<tool>` → `<tool>` (the name the MCP server itself knows).
/// Falls back to the qualified name if the prefix is missing (shouldn't
/// happen: routes are built from the same pieces).
fn bare_tool_name<'a>(qualified: &'a str, server: &str) -> &'a str {
    qualified
        .strip_prefix(server)
        .and_then(|rest| rest.strip_prefix("__"))
        .unwrap_or(qualified)
}

/// Tool names become `<server>__<tool>`; the framework's routing and the
/// model's tool selection both want a tight alphabet.
fn validate_tool_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if ok {
        Ok(())
    } else {
        Err(format!(
            "MCP tool name {name:?} is invalid (want [A-Za-z0-9_-]{{1,64}})"
        ))
    }
}

/// An MCP tool → the wire [`ChatTool`] (description and input schema pass
/// through unchanged; the name is the qualified one).
fn chat_tool(qualified: &str, tool: &rmcp::model::Tool) -> ChatTool {
    ChatTool {
        kind: "function".to_string(),
        function: FunctionSpec {
            name: qualified.to_string(),
            description: tool
                .description
                .as_ref()
                .map(ToString::to_string)
                .filter(|d| !d.is_empty()),
            parameters: serde_json::to_value(&tool.input_schema)
                .unwrap_or_else(|_| json!({"type": "object"})),
        },
    }
}

/// An MCP `CallToolResult` → the runner's tool value / error string.
///
/// `isError` results become `Err` (the runner turns that into the
/// `{"error": ...}` tool message); structured content wins over text.
fn result_to_value(result: rmcp::model::CallToolResult) -> Result<Value, String> {
    let text = result
        .content
        .iter()
        .filter_map(|block| match block {
            rmcp::model::ContentBlock::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");

    if result.is_error == Some(true) {
        return Err(if text.is_empty() {
            "tool reported an error".to_string()
        } else {
            text
        });
    }
    if let Some(structured) = &result.structured_content {
        return Ok(structured.clone());
    }
    if text.is_empty() {
        return Ok(Value::Null);
    }
    // A single JSON document arrives cleaner parsed than quoted.
    Ok(serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text)))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn qualified_names_strip_the_server_prefix() {
        assert_eq!(bare_tool_name("items__put_item", "items"), "put_item");
        assert_eq!(bare_tool_name("items__get_item", "items"), "get_item");
        // A server name that is itself a prefix of another must not confuse
        // the strip: routes are exact-match, so this only guards odd names.
        assert_eq!(bare_tool_name("items__items__list", "items"), "items__list");
        // Unrecognized shape falls through unchanged.
        assert_eq!(bare_tool_name("other__tool", "items"), "other__tool");
    }

    #[test]
    fn tool_name_validation() {
        assert!(validate_tool_name("get_item").is_ok());
        assert!(validate_tool_name("a-b_1").is_ok());
        assert!(validate_tool_name("").is_err());
        assert!(validate_tool_name("has space").is_err());
        assert!(validate_tool_name(&"x".repeat(65)).is_err());
    }

    #[test]
    fn call_tool_result_conversion() {
        let ok = rmcp::model::CallToolResult::success(vec![rmcp::model::ContentBlock::text(
            r#"{"id": "1"}"#,
        )]);
        assert_eq!(result_to_value(ok).unwrap(), json!({"id": "1"}));

        let plain = rmcp::model::CallToolResult::success(vec![rmcp::model::ContentBlock::text(
            "just words",
        )]);
        assert_eq!(
            result_to_value(plain).unwrap(),
            Value::String("just words".into())
        );

        let err = rmcp::model::CallToolResult::error(vec![rmcp::model::ContentBlock::text(
            "no item with id",
        )]);
        assert_eq!(result_to_value(err), Err("no item with id".to_string()));
    }

    #[tokio::test]
    async fn bearer_token_rides_the_initialize_request() {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};

        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;
        let url = format!("{}/mcp", server.uri());

        assert!(connect_client(&url, Some("napi_test")).await.is_err());
        assert!(connect_client(&url, None).await.is_err());

        let requests = server.received_requests().await.unwrap();
        let auth: Vec<Option<&str>> = requests
            .iter()
            .map(|r| r.headers.get("authorization").and_then(|v| v.to_str().ok()))
            .collect();
        assert_eq!(auth.first().copied().flatten(), Some("Bearer napi_test"));
        assert_eq!(auth.last().copied().flatten(), None, "no token, no header");
    }

    #[test]
    fn chat_tool_carries_schema_unchanged() {
        let tool: rmcp::model::Tool = serde_json::from_value(json!({
            "name": "get_item",
            "description": "Fetch one item",
            "inputSchema": {"type": "object", "required": ["id"], "properties": {"id": {"type": "string"}}}
        }))
        .unwrap();
        let chat = chat_tool("items__get_item", &tool);
        assert_eq!(chat.function.name, "items__get_item");
        assert_eq!(chat.function.description.as_deref(), Some("Fetch one item"));
        assert_eq!(chat.function.parameters["required"], json!(["id"]));
    }
}
