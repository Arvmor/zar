//! Phase 2 "Done when" runner tests: every exit path of the agent loop,
//! driven by an in-process scripted provider (no network).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::VecDeque;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use framework::agent::Runner;
use framework::config::Budgets;
use framework::envelope::Envelope;
use framework::httperr::AppError;
use framework::llm::{
    ChatMessage, ChatRequest, ChatResponse, Choice, FunctionCall, LlmError, MessageContent,
    Provider, Role, ToolCall, Usage,
};
use framework::prompt::Prompt;
use framework::respond::RespondArgs;
use framework::runner::{AgentRunner, EmptyExecutor, ToolExecutor};
use serde_json::{Value, json};

/// A fresh shared write flag (the Runner trait's Phase 4 contract).
fn wrote_flag() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

// ---------------------------------------------------------------------------
// Scripted provider
// ---------------------------------------------------------------------------

/// What the provider does on one `complete()` call, in queue order.
enum Turn {
    /// A canned chat response.
    Response(ChatResponse),
    /// A canned error (provider failure after its own retries).
    Error(LlmError),
    /// Hang forever (deadline tests).
    Never,
}

#[derive(Clone)]
struct ScriptedProvider {
    turns: Arc<Mutex<VecDeque<Turn>>>,
    requests: Arc<Mutex<Vec<ChatRequest>>>,
}

impl ScriptedProvider {
    fn new(turns: Vec<Turn>) -> Self {
        Self {
            turns: Arc::new(Mutex::new(VecDeque::from(turns))),
            requests: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn request_count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    /// The messages of the nth request the runner made.
    fn request_messages(&self, n: usize) -> Vec<ChatMessage> {
        self.requests.lock().unwrap()[n].messages.clone()
    }
}

impl Provider for ScriptedProvider {
    fn model(&self) -> &str {
        "scripted-model"
    }

    async fn complete(&self, req: ChatRequest) -> Result<ChatResponse, LlmError> {
        self.requests.lock().unwrap().push(req);
        // Scoped: the MutexGuard must not live across an await.
        let turn = { self.turns.lock().unwrap().pop_front() };
        match turn {
            Some(Turn::Response(resp)) => Ok(resp),
            Some(Turn::Error(err)) => Err(err),
            // Exhausted script or a hang: park forever; the run must end on a
            // budget or deadline error before this matters.
            None | Some(Turn::Never) => std::future::pending().await,
        }
    }
}

// ---------------------------------------------------------------------------
// Executors
// ---------------------------------------------------------------------------

/// Records every call and answers with a fixed JSON value.
#[derive(Clone)]
struct SpyExecutor {
    calls: Arc<Mutex<Vec<String>>>,
}

impl SpyExecutor {
    fn new() -> (Self, Arc<Mutex<Vec<String>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                calls: Arc::clone(&calls),
            },
            calls,
        )
    }
}

impl ToolExecutor for SpyExecutor {
    async fn call(&self, name: &str, _arguments: &Value) -> Result<Value, String> {
        self.calls.lock().unwrap().push(name.to_string());
        Ok(json!({"seen": name}))
    }

    fn is_write(&self, _name: &str) -> bool {
        false
    }
}

/// Never answers: exercises the per-tool timeout.
#[derive(Clone, Copy)]
struct HangingExecutor;

impl ToolExecutor for HangingExecutor {
    async fn call(&self, _name: &str, _arguments: &Value) -> Result<Value, String> {
        std::future::pending().await
    }

    fn is_write(&self, _name: &str) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// Turn factories
// ---------------------------------------------------------------------------

fn tool_calls_response(calls: &[(&str, Value)]) -> ChatResponse {
    let tool_calls: Vec<ToolCall> = calls
        .iter()
        .enumerate()
        .map(|(i, (name, args))| ToolCall {
            id: format!("call_{i}"),
            kind: Some("function".to_string()),
            function: FunctionCall {
                name: (*name).to_string(),
                arguments: args.to_string(),
            },
        })
        .collect();
    ChatResponse {
        id: Some("resp".to_string()),
        model: Some("scripted-model".to_string()),
        choices: vec![Choice {
            message: ChatMessage {
                role: Role::Assistant,
                content: None,
                tool_calls: Some(tool_calls),
                tool_call_id: None,
            },
            finish_reason: Some("tool_calls".to_string()),
        }],
        usage: None,
    }
}

fn text_response(text: &str) -> ChatResponse {
    ChatResponse {
        id: Some("resp".to_string()),
        model: Some("scripted-model".to_string()),
        choices: vec![Choice {
            message: ChatMessage {
                role: Role::Assistant,
                content: Some(MessageContent::Text(text.to_string())),
                tool_calls: None,
                tool_call_id: None,
            },
            finish_reason: Some("stop".to_string()),
        }],
        usage: None,
    }
}

fn respond_response(status: Value) -> ChatResponse {
    tool_calls_response(&[("respond", status)])
}

fn usage_response(prompt_tokens: u64, turns_body: ChatResponse) -> ChatResponse {
    // Swap the canned usage onto any response.
    ChatResponse {
        usage: Some(Usage {
            prompt_tokens: Some(prompt_tokens),
            completion_tokens: Some(0),
            total_tokens: None,
            prompt_tokens_details: None,
            cost: None,
        }),
        ..turns_body
    }
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

fn budgets(max_steps: u32, max_tokens: u64) -> Budgets {
    Budgets {
        max_steps,
        max_tokens,
        run_deadline: Duration::from_secs(30),
        tool_timeout: Duration::from_millis(200),
        max_body_bytes: 1_048_576,
        max_tool_result_bytes: 65_536,
    }
}

fn agent<E: ToolExecutor>(
    provider: ScriptedProvider,
    executor: E,
    budgets: Budgets,
) -> AgentRunner<ScriptedProvider, E> {
    AgentRunner::new(
        Arc::new(provider),
        Arc::new(Prompt::build("# test logic", vec![], false)),
        Arc::new(executor),
        budgets,
        framework::llm::ToolChoice::Required,
        framework::telemetry::Observability::default(),
    )
}

fn envelope(path: &str) -> Envelope {
    Envelope::from_parts(
        "req_test",
        "GET",
        path,
        "",
        std::iter::empty::<(String, String)>(),
        &[],
        b"",
        "2026-12-09T00:00:00Z",
    )
}

fn err_code(err: &AppError) -> &'static str {
    err.code()
}

// ---------------------------------------------------------------------------
// Exit paths
// ---------------------------------------------------------------------------

/// The happy path: a tool call whose result the model reads, then `respond`.
#[tokio::test]
async fn tool_call_then_respond() {
    let provider = ScriptedProvider::new(vec![
        Turn::Response(tool_calls_response(&[(
            "items__get_item",
            json!({"id": "x"}),
        )])),
        Turn::Response(respond_response(
            json!({"status": 200, "body": {"ok": true}}),
        )),
    ]);
    let runner = agent(provider.clone(), EmptyExecutor, budgets(25, 200_000));

    let args: RespondArgs = runner
        .run(&envelope("/items/x"), wrote_flag())
        .await
        .unwrap();
    assert_eq!(args.status, 200);
    assert_eq!(args.body, Some(json!({"ok": true})));

    // The second request carries the tool error as a tool message.
    assert_eq!(provider.request_count(), 2);
    let messages = provider.request_messages(1);
    let tool_msgs: Vec<_> = messages
        .iter()
        .filter(|m| matches!(m.role, Role::Tool))
        .collect();
    assert_eq!(tool_msgs.len(), 1);
    let content = tool_msgs[0].content.as_ref().unwrap();
    assert!(
        matches!(content, MessageContent::Text(t) if t.contains("not connected")),
        "{content:?}"
    );
    // And the tool message answers the call id from the assistant turn.
    assert_eq!(tool_msgs[0].tool_call_id.as_deref(), Some("call_0"));
}

/// `respond` alongside other calls was decided blind: the other calls run,
/// the `respond` is discarded, and the model answers again from the results.
#[tokio::test]
async fn batched_respond_is_discarded_and_retried() {
    let (spy, calls) = SpyExecutor::new();
    let provider = ScriptedProvider::new(vec![
        Turn::Response(tool_calls_response(&[
            ("respond", json!({"status": 401, "body": null})),
            ("items__read", json!({"id": "x"})),
        ])),
        Turn::Response(respond_response(
            json!({"status": 200, "body": {"id": "x"}}),
        )),
    ]);
    let runner = agent(provider.clone(), spy, budgets(25, 200_000));

    let args = runner.run(&envelope("/items"), wrote_flag()).await.unwrap();
    assert_eq!(args.status, 200);
    assert_eq!(provider.request_count(), 2);
    assert_eq!(*calls.lock().unwrap(), vec!["items__read".to_string()]);

    // Both call ids from the batched turn are answered before the retry.
    let tool_msgs: Vec<ChatMessage> = provider
        .request_messages(1)
        .into_iter()
        .filter(|m| m.role == Role::Tool)
        .collect();
    let mut ids: Vec<&str> = tool_msgs
        .iter()
        .filter_map(|m| m.tool_call_id.as_deref())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, vec!["call_0", "call_1"]);
}

/// MAX_STEPS caps the number of provider calls.
#[tokio::test]
async fn step_budget_exceeded() {
    let provider = ScriptedProvider::new(
        (0..5)
            .map(|_| Turn::Response(tool_calls_response(&[("items__read", json!({}))])))
            .collect(),
    );
    let runner = agent(provider.clone(), EmptyExecutor, budgets(2, 200_000));

    let err = runner
        .run(&envelope("/items"), wrote_flag())
        .await
        .expect_err("budget error");
    assert_eq!(err_code(&err), "agent_budget_exceeded");
    assert_eq!(provider.request_count(), 2);
}

/// MAX_TOKENS counts usage across turns.
#[tokio::test]
async fn token_budget_exceeded() {
    let provider = ScriptedProvider::new(vec![
        Turn::Response(usage_response(600, text_response("one"))),
        Turn::Response(usage_response(600, text_response("two"))),
    ]);
    let runner = agent(provider.clone(), EmptyExecutor, budgets(25, 1_000));

    let err = runner
        .run(&envelope("/items"), wrote_flag())
        .await
        .expect_err("budget error");
    assert_eq!(err_code(&err), "agent_budget_exceeded");
    assert_eq!(provider.request_count(), 2);
}

/// RUN_DEADLINE_S bounds the whole run.
#[tokio::test]
async fn run_deadline_exceeded() {
    let provider = ScriptedProvider::new(vec![Turn::Never]);
    let mut b = budgets(25, 200_000);
    b.run_deadline = Duration::from_millis(150);
    let runner = agent(provider, EmptyExecutor, b);

    let err = runner
        .run(&envelope("/items"), wrote_flag())
        .await
        .expect_err("deadline");
    assert_eq!(err_code(&err), "agent_deadline_exceeded");
}

/// A `respond` that fails validation twice ends the run with 502; the first
/// failure is sent back to the model as the call's tool result.
#[tokio::test]
async fn invalid_respond_twice_ends_the_run() {
    let bad = json!({"status": 700});
    let provider = ScriptedProvider::new(vec![
        Turn::Response(respond_response(bad.clone())),
        Turn::Response(respond_response(bad)),
    ]);
    let runner = agent(provider.clone(), EmptyExecutor, budgets(25, 200_000));

    let err = runner
        .run(&envelope("/items"), wrote_flag())
        .await
        .expect_err("502");
    assert_eq!(err_code(&err), "invalid_agent_response");
    assert_eq!(provider.request_count(), 2);

    // The correction reached the model: request 2 has the validation problem.
    let messages = provider.request_messages(1);
    assert!(
        messages.iter().any(|m| {
            matches!(m.role, Role::Tool)
                && matches!(&m.content, Some(MessageContent::Text(t)) if t.contains("200 and 599"))
        }),
        "{messages:?}"
    );
}

/// An invalid `respond` followed by a valid one succeeds (the one retry).
#[tokio::test]
async fn invalid_respond_then_valid_recovers() {
    let provider = ScriptedProvider::new(vec![
        Turn::Response(respond_response(json!({"status": 199}))),
        Turn::Response(respond_response(
            json!({"status": 200, "body": {"ok": true}}),
        )),
    ]);
    let runner = agent(provider.clone(), EmptyExecutor, budgets(25, 200_000));

    let args = runner.run(&envelope("/items"), wrote_flag()).await.unwrap();
    assert_eq!(args.status, 200);
    assert_eq!(provider.request_count(), 2);
}

/// A text-only turn is nudged once, then fails.
#[tokio::test]
async fn text_only_turn_is_nudged_once() {
    let provider = ScriptedProvider::new(vec![
        Turn::Response(text_response("Here is your answer:")),
        Turn::Response(text_response("Still text.")),
    ]);
    let runner = agent(provider.clone(), EmptyExecutor, budgets(25, 200_000));

    let err = runner
        .run(&envelope("/items"), wrote_flag())
        .await
        .expect_err("502");
    assert_eq!(err_code(&err), "invalid_agent_response");
    assert_eq!(provider.request_count(), 2);

    // The nudge is the last message of request 2.
    let messages = provider.request_messages(1);
    let last = messages.last().expect("messages");
    assert_eq!(last.role, Role::User);
    assert!(
        matches!(&last.content, Some(MessageContent::Text(t)) if t.contains("respond")),
        "{last:?}"
    );
}

/// A hanging tool call hits the per-tool timeout and comes back as an error
/// tool result; the run continues.
#[tokio::test]
async fn hanging_tool_times_out_as_error_result() {
    let provider = ScriptedProvider::new(vec![
        Turn::Response(tool_calls_response(&[("items__slow", json!({}))])),
        Turn::Response(respond_response(json!({"status": 504, "body": null}))),
    ]);
    let mut b = budgets(25, 200_000);
    b.tool_timeout = Duration::from_millis(50);
    let runner = agent(provider.clone(), HangingExecutor, b);

    let args = runner.run(&envelope("/items"), wrote_flag()).await.unwrap();
    assert_eq!(args.status, 504);

    let messages = provider.request_messages(1);
    assert!(
        messages.iter().any(|m| {
            matches!(m.role, Role::Tool)
                && matches!(&m.content, Some(MessageContent::Text(t)) if t.contains("timed out"))
        }),
        "{messages:?}"
    );
}

/// Oversized tool results are truncated with a marker.
#[tokio::test]
async fn tool_result_truncation() {
    struct BigExecutor;
    impl ToolExecutor for BigExecutor {
        async fn call(&self, _name: &str, _arguments: &Value) -> Result<Value, String> {
            Ok(json!({"blob": "x".repeat(10_000)}))
        }

        fn is_write(&self, _name: &str) -> bool {
            false
        }
    }

    let provider = ScriptedProvider::new(vec![
        Turn::Response(tool_calls_response(&[("items__big", json!({}))])),
        Turn::Response(respond_response(json!({"status": 200}))),
    ]);
    let mut b = budgets(25, 200_000);
    b.max_tool_result_bytes = 128;
    let runner = agent(provider.clone(), BigExecutor, b);

    let args = runner.run(&envelope("/items"), wrote_flag()).await.unwrap();
    assert_eq!(args.status, 200);

    let messages = provider.request_messages(1);
    let tool_content = messages
        .iter()
        .find(|m| matches!(m.role, Role::Tool))
        .and_then(|m| m.content.as_ref())
        .cloned();
    let text = match tool_content {
        Some(MessageContent::Text(t)) => t,
        other => panic!("expected text content, got {other:?}"),
    };
    assert!(text.ends_with("…[truncated]"), "{text}");
    assert!(text.len() < 128 + 32, "{}", text.len());
}

/// A provider failure surfaces as 503 `llm_unavailable` (the provider's own
/// retries already happened inside the client).
#[tokio::test]
async fn provider_failure_maps_to_llm_unavailable() {
    let provider = ScriptedProvider::new(vec![Turn::Error(LlmError::HttpStatus {
        status: 400,
        body: "bad".to_string(),
        retry_after: None,
    })]);
    let runner = agent(provider.clone(), EmptyExecutor, budgets(25, 200_000));

    let err = runner
        .run(&envelope("/items"), wrote_flag())
        .await
        .expect_err("503");
    assert_eq!(err_code(&err), "llm_unavailable");
    assert_eq!(provider.request_count(), 1);
}

/// A response with no choices is provider misbehaviour → `llm_unavailable`.
#[tokio::test]
async fn no_choices_maps_to_llm_unavailable() {
    let provider = ScriptedProvider::new(vec![Turn::Response(ChatResponse {
        id: None,
        model: None,
        choices: vec![],
        usage: None,
    })]);
    let runner = agent(provider.clone(), EmptyExecutor, budgets(25, 200_000));

    let err = runner
        .run(&envelope("/items"), wrote_flag())
        .await
        .expect_err("503");
    assert_eq!(err_code(&err), "llm_unavailable");
}
