//! An OpenAI-compatible mock LLM for tests and local dev.
//!
//! It serves `POST /v1/chat/completions` by replaying scripted turns from YAML.
//! Each script entry declares a `match` (envelope `path` substring and/or
//! `method`) and an ordered list of `responses`. The Nth request matching an
//! entry gets the Nth response (cycling), which lets a test script a multi-step
//! tool sequence: first turn forces tool calls, second turn finishes with
//! content.
//!
//! A scripted string may contain the placeholder `${tool_result}`: when the
//! request carries a tool result (the last `role: "tool"` message), it is
//! substituted verbatim, so a demo response can echo real tool output (e.g. a
//! freshly stored item) instead of canned data.

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

/// One scripted conversation, selected by an envelope marker.
#[derive(Debug, Clone, Deserialize)]
pub struct Script {
    pub r#match: ScriptMatch,
    pub responses: Vec<Turn>,
}

/// What an incoming request must look like for a script to apply.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ScriptMatch {
    /// Substring match against the envelope's `path`.
    pub path: Option<String>,
    /// Exact (case-insensitive) match against the envelope's `method`.
    pub method: Option<String>,
}

/// One scripted assistant turn: forced tool calls, content, or both.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Turn {
    /// OpenAI finish_reason: `tool_calls`, `stop`, ... Defaults to `stop`.
    pub finish_reason: Option<String>,
    /// Text content for the turn.
    pub content: Option<String>,
    /// Forced tool calls for the turn.
    pub tool_calls: Option<Vec<TurnToolCall>>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TurnToolCall {
    pub name: String,
    /// Tool arguments as a JSON value; serialized to a string in the response,
    /// matching the OpenAI wire format.
    #[serde(default)]
    pub arguments: Value,
}

/// Parse a script file (a YAML sequence of [`Script`]).
pub fn load_scripts(yaml: &str) -> Result<Vec<Script>, serde_norway::Error> {
    serde_norway::from_str(yaml)
}

#[derive(Clone)]
struct MockState {
    scripts: Vec<Script>,
    /// Per-script response cursor, advanced on every match.
    cursors: Arc<Mutex<Vec<usize>>>,
}

/// Build the mock server router.
pub fn router(scripts: Vec<Script>) -> Router {
    let n_scripts = scripts.len();
    let state = MockState {
        scripts,
        cursors: Arc::new(Mutex::new(vec![0usize; n_scripts])),
    };
    Router::new()
        .route("/v1/chat/completions", post(chat_completions))
        .route("/__health", get(health))
        .with_state(state)
}

async fn chat_completions(State(state): State<MockState>, body: Json<Value>) -> impl IntoResponse {
    let request = body.0;
    let model = request
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("mock-model")
        .to_string();

    let envelope = extract_envelope(&request);

    let Some(index) = select_script(&state.scripts, envelope.as_ref()) else {
        let message = format!(
            "mock-llm: no script matched envelope {}",
            envelope
                .as_ref()
                .map(|e| json!({"method": e.get("method"), "path": e.get("path")}).to_string())
                .unwrap_or_else(|| "<unparsable>".to_string())
        );
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": {"message": message, "type": "mock_llm_no_script"}})),
        );
    };

    // Advance the cursor for this script and pick the response.
    let turn = {
        let mut cursors = state
            .cursors
            .lock()
            .map_err(|_| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "mock-llm: cursor lock poisoned",
                )
            })
            .ok();
        let Some(cursors) = cursors.as_mut() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(
                    json!({"error": {"message": "mock-llm: cursor lock poisoned", "type": "mock_llm_internal"}}),
                ),
            );
        };
        let script = &state.scripts[index];
        if script.responses.is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                Json(
                    json!({"error": {"message": format!("mock-llm: script {index} has no responses"), "type": "mock_llm_no_script"}}),
                ),
            );
        }
        let cursor = cursors[index];
        cursors[index] = (cursor + 1) % script.responses.len();
        script.responses[cursor].clone()
    };

    // `${tool_result}` placeholders echo the latest tool output back into the
    // scripted turn (content and tool-call arguments alike).
    let turn = substitute_tool_result(turn, last_tool_result(&request).as_deref());

    let assistant = assistant_message(&turn);
    let finish_reason = turn
        .finish_reason
        .clone()
        .unwrap_or_else(|| "stop".to_string());

    let response = json!({
        "id": "chatcmpl-mock",
        "object": "chat.completion",
        "created": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        "model": model,
        "choices": [{
            "index": 0,
            "message": assistant,
            "finish_reason": finish_reason,
        }],
        "usage": {"prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0},
    });
    (StatusCode::OK, Json(response))
}

fn assistant_message(turn: &Turn) -> Value {
    let mut message = json!({"role": "assistant"});
    match &turn.content {
        Some(content) => message["content"] = json!(content),
        None => message["content"] = Value::Null,
    }
    if let Some(tool_calls) = &turn.tool_calls {
        let calls: Vec<Value> = tool_calls
            .iter()
            .enumerate()
            .map(|(i, call)| {
                json!({
                    "id": format!("call_mock_{i}"),
                    "type": "function",
                    "function": {
                        "name": call.name,
                        "arguments": call.arguments.to_string(),
                    },
                })
            })
            .collect();
        message["tool_calls"] = json!(calls);
    }
    message
}

/// The placeholder scripts use to echo the latest tool result.
pub const TOOL_RESULT_PLACEHOLDER: &str = "${tool_result}";

/// The content of the last `role: "tool"` message, if the request has one.
fn last_tool_result(request: &Value) -> Option<String> {
    let messages = request.get("messages")?.as_array()?;
    messages
        .iter()
        .rev()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("tool"))?
        .get("content")?
        .as_str()
        .map(str::to_string)
}

/// Replace every `${tool_result}` occurrence in a turn's strings.
fn substitute_tool_result(turn: Turn, tool_result: Option<&str>) -> Turn {
    let Some(result) = tool_result else {
        return turn;
    };
    let Turn {
        finish_reason,
        content,
        tool_calls,
    } = turn;
    let content = content.map(|c| c.replace(TOOL_RESULT_PLACEHOLDER, result));
    let tool_calls = tool_calls.map(|calls| {
        calls
            .into_iter()
            .map(|mut call| {
                substitute_in_value(&mut call.arguments, result);
                call
            })
            .collect()
    });
    Turn {
        finish_reason,
        content,
        tool_calls,
    }
}

/// Recursively replace the placeholder in every string leaf of a JSON value.
///
/// A leaf that *is exactly* the placeholder becomes the parsed tool result
/// (so `body: "${tool_result}"` yields a JSON object, not a quoted string);
/// an embedded occurrence is substituted textually.
fn substitute_in_value(value: &mut Value, result: &str) {
    match value {
        Value::String(s) => {
            if s == TOOL_RESULT_PLACEHOLDER {
                *value = serde_json::from_str::<Value>(result)
                    .unwrap_or_else(|_| Value::String(result.to_string()));
            } else if s.contains(TOOL_RESULT_PLACEHOLDER) {
                *s = s.replace(TOOL_RESULT_PLACEHOLDER, result);
            }
        }
        Value::Array(items) => items
            .iter_mut()
            .for_each(|v| substitute_in_value(v, result)),
        Value::Object(map) => map
            .values_mut()
            .for_each(|v| substitute_in_value(v, result)),
        _ => {}
    }
}

/// Pull the request envelope out of the last user message, if it is JSON.
fn extract_envelope(request: &Value) -> Option<Value> {
    let messages = request.get("messages")?.as_array()?;
    let content = messages
        .iter()
        .rev()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))?
        .get("content")?
        .as_str()?;
    serde_json::from_str::<Value>(content).ok()
}

async fn health() -> StatusCode {
    StatusCode::OK
}

fn select_script(scripts: &[Script], envelope: Option<&Value>) -> Option<usize> {
    let path = envelope
        .and_then(|e| e.get("path"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let method = envelope
        .and_then(|e| e.get("method"))
        .and_then(Value::as_str)
        .unwrap_or("");

    scripts
        .iter()
        .enumerate()
        .find(|(_, script)| {
            let path_ok = match &script.r#match.path {
                Some(needle) => path.contains(needle.as_str()),
                None => true,
            };
            let method_ok = match &script.r#match.method {
                Some(want) => method.eq_ignore_ascii_case(want),
                None => true,
            };
            path_ok && method_ok
        })
        .map(|(index, _)| index)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    const TWO_STEP_SCRIPT: &str = r#"
- match:
    path: "/items"
  responses:
    - finish_reason: tool_calls
      tool_calls:
        - name: items__list_items
          arguments: {limit: 10}
        - name: items__get_item
          arguments: {id: "42"}
    - finish_reason: stop
      content: '{"status": 200, "body": {"items": []}}'
- match:
    path: "/orders"
    method: POST
  responses:
    - finish_reason: stop
      content: '{"status": 201, "body": {"id": "o1"}}'
"#;

    async fn spawn(scripts: Vec<Script>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = router(scripts);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}")
    }

    fn chat_request(envelope: Value) -> Value {
        json!({
            "model": "test-model",
            "messages": [
                {"role": "system", "content": "you are a backend"},
                {"role": "user", "content": envelope.to_string()},
            ],
        })
    }

    #[tokio::test]
    async fn scripts_a_two_step_tool_sequence() {
        let scripts = load_scripts(TWO_STEP_SCRIPT).unwrap();
        assert_eq!(scripts.len(), 2);
        let base = spawn(scripts).await;
        let client = reqwest::Client::new();
        let envelope = json!({"method": "GET", "path": "/items"});

        // First call: forced tool calls.
        let first: Value = client
            .post(format!("{base}/v1/chat/completions"))
            .json(&chat_request(envelope.clone()))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let message = &first["choices"][0]["message"];
        assert_eq!(first["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(
            message["tool_calls"][0]["function"]["name"],
            "items__list_items"
        );
        assert_eq!(
            message["tool_calls"][1]["function"]["name"],
            "items__get_item"
        );
        // Arguments arrive as a JSON-encoded string, per the OpenAI wire format.
        let args: Value = serde_json::from_str(
            message["tool_calls"][0]["function"]["arguments"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(args, json!({"limit": 10}));

        // Second call: the scripted finish.
        let second: Value = client
            .post(format!("{base}/v1/chat/completions"))
            .json(&chat_request(envelope))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(second["choices"][0]["finish_reason"], "stop");
        assert_eq!(
            second["choices"][0]["message"]["content"],
            r#"{"status": 200, "body": {"items": []}}"#
        );
    }

    const PLACEHOLDER_SCRIPT: &str = r#"
- match:
    path: "/items"
    method: POST
  responses:
    - finish_reason: stop
      content: '{"status": 201, "body": ${tool_result}}'
"#;

    #[tokio::test]
    async fn tool_result_placeholder_echoes_the_last_tool_message() {
        let scripts = load_scripts(PLACEHOLDER_SCRIPT).unwrap();
        let base = spawn(scripts).await;
        let client = reqwest::Client::new();

        // A request carrying a tool result: the placeholder is substituted.
        let mut request = chat_request(json!({"method": "POST", "path": "/items"}));
        request["messages"]
            .as_array_mut()
            .unwrap()
            .push(json!({"role": "tool", "content": r#"{"id": "x1", "version": 1}"#}));
        let response: Value = client
            .post(format!("{base}/v1/chat/completions"))
            .json(&request)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            response["choices"][0]["message"]["content"],
            r#"{"status": 201, "body": {"id": "x1", "version": 1}}"#
        );

        // No tool message: the placeholder stays literal.
        let response: Value = client
            .post(format!("{base}/v1/chat/completions"))
            .json(&chat_request(json!({"method": "POST", "path": "/items"})))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            response["choices"][0]["message"]["content"],
            r#"{"status": 201, "body": ${tool_result}}"#
        );
    }

    #[test]
    fn whole_value_placeholder_becomes_the_parsed_result() {
        let mut args = json!({"status": 201, "body": "${tool_result}"});
        substitute_in_value(&mut args, r#"{"id": "x1"}"#);
        assert_eq!(args, json!({"status": 201, "body": {"id": "x1"}}));

        // Unparsable result stays a string leaf rather than breaking the turn.
        let mut args = json!({"body": "${tool_result}"});
        substitute_in_value(&mut args, "plain text");
        assert_eq!(args, json!({"body": "plain text"}));
    }

    #[tokio::test]
    async fn matches_on_method_and_rejects_unscripted_paths() {
        let scripts = load_scripts(TWO_STEP_SCRIPT).unwrap();
        let base = spawn(scripts).await;
        let client = reqwest::Client::new();

        // POST /orders is scripted; GET /orders is not.
        let ok: Value = client
            .post(format!("{base}/v1/chat/completions"))
            .json(&chat_request(json!({"method": "POST", "path": "/orders"})))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(ok["choices"][0]["finish_reason"], "stop");

        let bad = client
            .post(format!("{base}/v1/chat/completions"))
            .json(&chat_request(json!({"method": "GET", "path": "/orders"})))
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status(), reqwest::StatusCode::BAD_REQUEST);
    }
}
