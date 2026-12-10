//! sample-items: the framework's example MCP server.
//!
//! Tools: `list_items`, `get_item`, `put_item`, `delete_item` against a
//! DynamoDB table, served over streamable HTTP on `:9001/mcp`. This doubles as
//! the reference for adopters writing their own MCP server (in any language).
//!
//! Tool-design rules demonstrated here (PLAN.md Phase 3/4):
//! - every input is validated server-side with an actionable error message;
//! - reads carry `readOnlyHint` annotations;
//! - `put_item` accepts an optional `expected_version` for optimistic locking
//!   (a mismatch is a *conflict error result*, not a crash);
//! - tool failures come back as `isError` results the agent can reason about.
//!
//! Environment:
//! - `TABLE_NAME` (default `items`)
//! - standard AWS env/credential config; for DynamoDB Local set
//!   `AWS_ENDPOINT_URL_DYNAMODB=http://host:8000` and `AWS_REGION=us-east-1`
//! - `PORT` (default 9001)
//! - `MCP_ALLOWED_HOSTS` (comma-separated `Host` values the streamable-HTTP
//!   server accepts; rmcp defaults to loopback-only for DNS-rebinding
//!   protection, so container-network hostnames must be listed)

use aws_sdk_dynamodb::{Client, types::AttributeValue};
use aws_smithy_types::error::metadata::ProvideErrorMetadata as _;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::transport::streamable_http_server::{
    StreamableHttpService, session::local::LocalSessionManager,
};
use rmcp::{schemars, tool, tool_router};
use serde::Deserialize;

/// Longest id/name we accept. Keep schemas tight: the model should never be
/// able to smuggle unbounded strings into the store.
const MAX_LEN: usize = 256;

#[derive(Clone)]
struct Items {
    client: Client,
    table: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListParams {
    /// Maximum number of items to return (default 25, max 100).
    limit: Option<i32>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct IdParams {
    /// The item id (non-empty, at most 256 characters).
    id: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct PutParams {
    /// Item id; generated when omitted.
    id: Option<String>,
    /// Item name (non-empty, at most 256 characters).
    name: String,
    /// Optimistic locking: when set, the write only succeeds if the stored
    /// item's current `version` equals this value (and the item exists).
    /// Omit to overwrite unconditionally.
    expected_version: Option<i64>,
}

fn text(s: impl Into<String>) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(s.into())])
}

fn error(s: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(s.into())])
}

/// Validate a free-form field the model controls: trimmed, non-empty, bounded.
fn checked_field(value: &str, what: &str) -> Result<String, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("{what} must be a non-empty string"));
    }
    if trimmed.chars().count() > MAX_LEN {
        return Err(format!(
            "{what} must be at most {MAX_LEN} characters (got {})",
            trimmed.chars().count()
        ));
    }
    Ok(trimmed.to_string())
}

fn is_conflict(err: &impl aws_smithy_types::error::metadata::ProvideErrorMetadata) -> bool {
    err.code()
        .is_some_and(|code| code == "ConditionalCheckFailedException")
}

fn attr_str(map: &std::collections::HashMap<String, AttributeValue>, key: &str) -> String {
    map.get(key)
        .and_then(|v| v.as_s().ok())
        .map(String::from)
        .unwrap_or_default()
}

fn attr_version(map: &std::collections::HashMap<String, AttributeValue>) -> i64 {
    map.get("version")
        .and_then(|v| v.as_n().ok())
        .and_then(|n| n.parse::<i64>().ok())
        .unwrap_or(0)
}

#[tool_router(server_handler)]
impl Items {
    #[tool(
        description = "List items from the store. Returns a JSON array of {id, name, version}.",
        annotations(read_only_hint = true)
    )]
    async fn list_items(&self, Parameters(p): Parameters<ListParams>) -> CallToolResult {
        let limit = p.limit.unwrap_or(25).clamp(1, 100);
        match self
            .client
            .scan()
            .table_name(&self.table)
            .limit(limit)
            .send()
            .await
        {
            Ok(out) => {
                let items: Vec<_> = out
                    .items()
                    .iter()
                    .map(|map| {
                        serde_json::json!({
                            "id": attr_str(map, "id"),
                            "name": attr_str(map, "name"),
                            "version": attr_version(map),
                        })
                    })
                    .collect();
                text(serde_json::to_string(&items).unwrap_or_else(|_| "[]".into()))
            }
            Err(e) => error(format!("list_items failed: {e}")),
        }
    }

    #[tool(
        description = "Get one item by id. Returns {id, name, version}, or an error result when missing.",
        annotations(read_only_hint = true)
    )]
    async fn get_item(&self, Parameters(p): Parameters<IdParams>) -> CallToolResult {
        let id = match checked_field(&p.id, "id") {
            Ok(id) => id,
            Err(problem) => return error(problem),
        };
        match self
            .client
            .get_item()
            .table_name(&self.table)
            .key("id", AttributeValue::S(id.clone()))
            .send()
            .await
        {
            Ok(out) => match out.item() {
                Some(item) => {
                    let doc = serde_json::json!({
                        "id": attr_str(item, "id"),
                        "name": attr_str(item, "name"),
                        "version": attr_version(item),
                    });
                    text(serde_json::to_string(&doc).unwrap_or_default())
                }
                None => error(format!(
                    "no item with id {id:?}; check the id and try list_items"
                )),
            },
            Err(e) => error(format!("get_item failed: {e}")),
        }
    }

    #[tool(
        description = "Create or update an item. With expected_version set, the write only \
                       succeeds when the stored item exists at exactly that version \
                       (optimistic locking); a mismatch returns a conflict error. Returns the \
                       stored {id, name, version}."
    )]
    async fn put_item(&self, Parameters(p): Parameters<PutParams>) -> CallToolResult {
        let name = match checked_field(&p.name, "name") {
            Ok(name) => name,
            Err(problem) => return error(problem),
        };
        let explicit_id = match p.id.as_deref() {
            None | Some("") => None,
            Some(raw) => match checked_field(raw, "id") {
                Ok(id) => Some(id),
                Err(problem) => return error(problem),
            },
        };
        let id = explicit_id.unwrap_or_else(random_id);
        let expected = p.expected_version;

        // Best-effort current version, so an unconditional overwrite still
        // bumps the counter. (Production write correctness — idempotent
        // replays under retries — is the framework's job, PLAN.md Phase 4.)
        let current_version = self.fetch_version(&id).await.unwrap_or(0);

        let mut request = self
            .client
            .put_item()
            .table_name(&self.table)
            .item("id", AttributeValue::S(id.clone()))
            .item("name", AttributeValue::S(name.clone()))
            .item(
                "version",
                AttributeValue::N(current_version.saturating_add(1).to_string()),
            );

        if let Some(exp) = expected {
            request = request
                .condition_expression("attribute_exists(#key_id) AND #item_version = :expected")
                .expression_attribute_names("#key_id", "id")
                .expression_attribute_names("#item_version", "version")
                .expression_attribute_values(":expected", AttributeValue::N(exp.to_string()));
        }

        match request.send().await {
            Ok(_) => text(
                serde_json::to_string(&serde_json::json!({
                    "id": id,
                    "name": name,
                    "version": current_version.saturating_add(1),
                }))
                .unwrap_or_default(),
            ),
            Err(e) if is_conflict(&e) => {
                // Actionable: tell the caller what the store actually holds.
                // (A conflict implies `expected` was set — the condition only
                // exists in that case.)
                let expected = expected.unwrap_or_default();
                match self.fetch_version(&id).await {
                    Some(current) => error(format!(
                        "version conflict for item {id:?}: expected version {expected}, \
                         current version is {current} (re-read with get_item and retry)"
                    )),
                    None => error(format!(
                        "version conflict for item {id:?}: expected version {expected}, \
                         but no item exists (create it without expected_version)"
                    )),
                }
            }
            Err(e) => error(format!("put_item failed: {e}")),
        }
    }

    #[tool(description = "Delete an item by id. Returns the deleted id.")]
    async fn delete_item(&self, Parameters(p): Parameters<IdParams>) -> CallToolResult {
        let id = match checked_field(&p.id, "id") {
            Ok(id) => id,
            Err(problem) => return error(problem),
        };
        match self
            .client
            .delete_item()
            .table_name(&self.table)
            .key("id", AttributeValue::S(id.clone()))
            .send()
            .await
        {
            Ok(_) => {
                text(serde_json::to_string(&serde_json::json!({"deleted": id})).unwrap_or_default())
            }
            Err(e) => error(format!("delete_item failed: {e}")),
        }
    }
}

impl Items {
    /// The stored `version` for `id`, or `None` when absent/unreadable.
    async fn fetch_version(&self, id: &str) -> Option<i64> {
        let out = self
            .client
            .get_item()
            .table_name(&self.table)
            .key("id", AttributeValue::S(id.to_string()))
            .send()
            .await
            .ok()?;
        out.item().map(attr_version)
    }
}

fn random_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{nanos:016x}")
}

/// Create the items table if it does not exist yet (dev convenience;
/// production tables belong in the adopter's infrastructure).
async fn ensure_table(client: &Client, table: &str) -> anyhow::Result<()> {
    use aws_sdk_dynamodb::types::{
        AttributeDefinition, BillingMode, KeySchemaElement, KeyType, ScalarAttributeType,
    };
    let outcome = client
        .create_table()
        .table_name(table)
        .attribute_definitions(
            AttributeDefinition::builder()
                .attribute_name("id")
                .attribute_type(ScalarAttributeType::S)
                .build()?,
        )
        .key_schema(
            KeySchemaElement::builder()
                .key_type(KeyType::Hash)
                .attribute_name("id")
                .build()?,
        )
        .billing_mode(BillingMode::PayPerRequest)
        .send()
        .await;
    match outcome {
        Ok(_) => {
            eprintln!("table {table:?} created");
            Ok(())
        }
        Err(err) if err.code().is_some_and(|c| c == "ResourceInUseException") => Ok(()),
        Err(err) => Err(err.into()),
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let sdk_config = aws_config::from_env().load().await;
    let items = Items {
        client: Client::new(&sdk_config),
        table: std::env::var("TABLE_NAME").unwrap_or_else(|_| "items".into()),
    };
    ensure_table(&items.client, &items.table).await?;

    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(9001);

    // rmcp's server rejects non-loopback `Host` headers by default (DNS
    // rebinding protection); callers on another hostname (e.g. a compose
    // service name) must be listed explicitly.
    let mut config = rmcp::transport::streamable_http_server::StreamableHttpServerConfig::default();
    config.allowed_hosts = std::env::var("MCP_ALLOWED_HOSTS")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(|list| {
            list.split(',')
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_else(|| config.allowed_hosts);

    let service = StreamableHttpService::new(
        move || Ok(items.clone()),
        LocalSessionManager::default().into(),
        config,
    );
    let app = axum::Router::new().route_service("/mcp", service);
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await?;
    eprintln!("sample-items listening on :{port}/mcp");
    axum::serve(listener, app).await?;
    Ok(())
}
