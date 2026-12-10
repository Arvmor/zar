//! Phase 5 "Done when" checks (PLAN.md §Phase 5):
//!
//! * one JSON `run` event per request, complete enough that a single Logs
//!   Insights query (`filter request_id = "…"`) reconstructs the run;
//! * redaction: no secret from a redacted header ever reaches the logs;
//! * cost: provider-supplied cost wins, the price table is the fallback;
//! * the `in_flight` gauge brackets requests (returns to its baseline).
//!
//! Log capture: a process-global subscriber writing JSON lines into a shared
//! buffer. Tests are parallel, so every test uses unique probe strings and
//! filters the captured lines by them.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use framework::agent::Runner;
use framework::config::Config;
use framework::envelope::Envelope;
use framework::httperr::AppError;
use framework::idempotency::MemoryStore;
use framework::ingress::{AppState, router};
use framework::jev::GateKind;
use framework::llm::{
    ChatMessage, ChatRequest, ChatResponse, Choice, FunctionCall, LlmError, Provider, Role,
    ToolCall, Usage, UsageDetails,
};
use framework::prompt::Prompt;
use framework::respond::RespondArgs;
use framework::runner::{AgentRunner, ToolExecutor};
use framework::telemetry::{self, Observability, Prices};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use tracing::Instrument as _;
use tracing_subscriber::prelude::*;

// ---------------------------------------------------------------------------
// Capturing subscriber
// ---------------------------------------------------------------------------

static BUFFER: OnceLock<Mutex<Vec<u8>>> = OnceLock::new();

fn buffer() -> &'static Mutex<Vec<u8>> {
    BUFFER.get_or_init(|| Mutex::new(Vec::new()))
}

fn lock_buffer() -> std::sync::MutexGuard<'static, Vec<u8>> {
    buffer().lock().unwrap_or_else(|e| e.into_inner())
}

/// One JSON object per log line; the fmt layer appends `\n` per event.
fn captured_lines() -> Vec<String> {
    lock_buffer()
        .split_inclusive(|b| *b == b'\n')
        .map(|chunk| String::from_utf8_lossy(chunk).trim_end().to_string())
        .filter(|line| !line.is_empty())
        .collect()
}

/// The fmt layer's sink: appends every event into the shared buffer.
#[derive(Clone, Copy)]
struct CaptureWriter;

impl<'writer> tracing_subscriber::fmt::writer::MakeWriter<'writer> for CaptureWriter {
    type Writer = Capture;
    fn make_writer(&'writer self) -> Capture {
        Capture
    }
}

struct Capture;

impl std::io::Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        lock_buffer().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn init_subscriber() {
    static INIT: OnceLock<()> = OnceLock::new();
    INIT.get_or_init(|| {
        let layer = tracing_subscriber::fmt::layer()
            .json()
            .with_target(true)
            .with_ansi(false)
            .with_writer(CaptureWriter)
            .with_filter(tracing_subscriber::filter::EnvFilter::new("trace"));
        tracing::subscriber::set_global_default(tracing_subscriber::registry().with(layer))
            .expect("set global subscriber");
    });
}

/// The JSON object of the first captured line containing `probe`.
fn find_line(probe: &str) -> Value {
    let lines = captured_lines();
    for line in &lines {
        if line.contains(probe) {
            return serde_json::from_str(line).expect("captured line is JSON");
        }
    }
    panic!(
        "no captured log line contains {probe:?}; captured {} line(s)",
        lines.len()
    );
}

fn count_lines_with(probe: &str) -> usize {
    captured_lines()
        .iter()
        .filter(|l| l.contains(probe))
        .count()
}

// ---------------------------------------------------------------------------
// Scripted provider / executor
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ScriptedProvider {
    turns: Arc<Mutex<VecDeque<ChatResponse>>>,
}

impl Provider for ScriptedProvider {
    fn model(&self) -> &str {
        "scripted-model"
    }

    async fn complete(&self, _req: ChatRequest) -> Result<ChatResponse, LlmError> {
        let turn = { self.turns.lock().unwrap().pop_front() };
        match turn {
            Some(resp) => Ok(resp),
            None => std::future::pending().await,
        }
    }
}

/// Treats one tool as a write (no `readOnlyHint`), the rest as reads.
#[derive(Clone, Copy)]
struct Executor;

impl ToolExecutor for Executor {
    async fn call(&self, name: &str, _arguments: &Value) -> Result<Value, String> {
        Ok(json!({"tool": name, "ok": true}))
    }

    fn is_write(&self, name: &str) -> bool {
        name == "items__put_item"
    }
}

fn tool_call_response(calls: &[(String, Value)], usage: Option<Usage>) -> ChatResponse {
    let tool_calls: Vec<ToolCall> = calls
        .iter()
        .enumerate()
        .map(|(i, (name, args))| ToolCall {
            id: format!("call_{i}"),
            kind: Some("function".to_string()),
            function: FunctionCall {
                name: name.clone(),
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
        usage,
    }
}

fn usage(prompt: u64, completion: u64, cached: u64, cost: Option<f64>) -> Usage {
    Usage {
        prompt_tokens: Some(prompt),
        completion_tokens: Some(completion),
        total_tokens: Some(prompt + completion),
        prompt_tokens_details: Some(UsageDetails {
            cached_tokens: Some(cached),
        }),
        cost,
    }
}

/// Two-turn run: a write tool call, then `respond(200)`.
fn two_turn_provider(turn1: Usage, turn2: Usage) -> ScriptedProvider {
    ScriptedProvider {
        turns: Arc::new(Mutex::new(VecDeque::from([
            tool_call_response(
                &[(
                    "items__put_item".to_string(),
                    json!({"id": "a", "version": 1}),
                )],
                Some(turn1),
            ),
            tool_call_response(
                &[(
                    "respond".to_string(),
                    json!({"status": 200, "headers": {}, "body": {"created": true}}),
                )],
                Some(turn2),
            ),
        ]))),
    }
}

fn obs() -> Observability {
    Observability {
        logic_version: Some("v-test".to_string()),
        prices: Prices {
            in_per_m: Some(3.0),
            out_per_m: Some(15.0),
            cached_per_m: Some(0.3),
        },
        redact: vec!["authorization".to_string(), "cookie".to_string()],
        emf_namespace: telemetry::DEFAULT_EMF_NAMESPACE.to_string(),
    }
}

const SECRET: &str = "Bearer sk-super-secret-value";

fn envelope_with_secret(request_id: &str) -> Envelope {
    Envelope::from_parts(
        request_id,
        "POST",
        "/items",
        "",
        [("authorization".to_string(), SECRET.to_string())],
        &["authorization".to_string()],
        br#"{"name": "widget"}"#,
        "2026-12-09T00:00:00Z",
    )
}

async fn run_two_turn(request_id: &str, turn1: Usage, turn2: Usage) {
    let runner = AgentRunner::new(
        Arc::new(two_turn_provider(turn1, turn2)),
        Arc::new(Prompt::build("# test logic", vec![], false)),
        Arc::new(Executor),
        framework::config::Budgets {
            max_steps: 10,
            max_tokens: 100_000,
            run_deadline: Duration::from_secs(10),
            tool_timeout: Duration::from_secs(1),
            max_body_bytes: 1_048_576,
            max_tool_result_bytes: 65_536,
        },
        framework::llm::ToolChoice::Auto,
        obs(),
    );
    let wrote = Arc::new(AtomicBool::new(false));
    let wrote_flag = Arc::clone(&wrote);
    let result = runner
        .run(&envelope_with_secret(request_id), wrote_flag)
        .await;
    assert!(
        result.is_ok(),
        "run should succeed: {:?}",
        result.err().map(|e| e.code())
    );
    assert!(
        wrote.load(Ordering::Relaxed),
        "write tool must set the wrote flag"
    );
}

// ---------------------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

/// One query by request id reconstructs the run: the single `run` event
/// carries request_id, model, logic version, the redacted envelope, the tool
/// call with its arguments, tokens, cost and the outcome.
#[tokio::test]
async fn run_event_is_complete() {
    init_subscriber();
    run_two_turn(
        "obs-complete-1",
        usage(1_000, 10, 500, None),
        usage(2_000, 20, 0, None),
    )
    .await;

    let line = find_line("obs-complete-1");
    assert_eq!(line["target"], "agent_backend::run");
    let fields = &line["fields"];
    assert_eq!(fields["event"], "run");
    assert_eq!(fields["request_id"], "obs-complete-1");
    assert_eq!(fields["model"], "scripted-model");
    assert_eq!(fields["logic_version"], "v-test");
    assert_eq!(fields["outcome"], "responded:200");
    assert_eq!(fields["wrote"], true);
    assert_eq!(fields["steps"], 2);
    assert_eq!(fields["tool_calls"], 1);
    assert_eq!(fields["tokens_in"], 3_000);
    assert_eq!(fields["tokens_out"], 30);
    assert_eq!(fields["tokens_cached"], 500);
    assert_eq!(fields["response_status"], 200);
    assert_eq!(fields["response_body"], "{\"created\":true}");
    assert!(fields["elapsed_ms"].is_number());

    // Cost with no provider cost: the price table estimate.
    // (3_000 - 500) * 3/M + 500 * 0.3/M + 30 * 15/M = (7500 + 150 + 450)/1e6
    let cost = fields["cost_usd"]
        .as_str()
        .expect("cost_usd is Some(..) debug string");
    assert!(cost.starts_with("Some("), "{cost}");
    let value: f64 = cost
        .trim_start_matches("Some(")
        .trim_end_matches(')')
        .parse()
        .expect("numeric cost");
    assert!((value - 0.0081).abs() < 1e-9, "{value}");

    // The envelope summary: method/path and the redacted header.
    let envelope: Value =
        serde_json::from_str(fields["envelope"].as_str().expect("envelope json")).unwrap();
    assert_eq!(envelope["method"], "POST");
    assert_eq!(envelope["path"], "/items");
    assert_eq!(envelope["headers"]["authorization"], "***");

    // The tool call detail: name, arguments, result.
    let detail = fields["tool_call_detail"]
        .as_str()
        .expect("tool_call_detail debug list");
    assert!(detail.contains("items__put_item"), "{detail}");
    assert!(detail.contains("arguments"), "{detail}");
}

/// Redaction: the secret value from a redacted header never appears in any
/// captured log line; only the `***` marker does.
#[tokio::test]
async fn no_secret_reaches_the_logs() {
    init_subscriber();
    run_two_turn(
        "obs-redaction-1",
        usage(100, 10, 0, None),
        usage(100, 10, 0, None),
    )
    .await;

    let leaks: Vec<String> = captured_lines()
        .into_iter()
        .filter(|l| l.contains(SECRET))
        .collect();
    assert!(
        leaks.is_empty(),
        "secret leaked into {} line(s)",
        leaks.len()
    );
    assert!(count_lines_with("obs-redaction-1") >= 1);
    // And the marker did.
    assert!(find_line("obs-redaction-1").to_string().contains("***"));
}

/// Provider-supplied cost wins over the price table.
#[tokio::test]
async fn provider_cost_wins_over_prices() {
    init_subscriber();
    run_two_turn(
        "obs-provider-cost-1",
        usage(1_000, 100, 0, Some(0.25)),
        usage(1_000, 100, 0, Some(0.25)),
    )
    .await;

    let line = find_line("obs-provider-cost-1");
    let cost = line["fields"]["cost_usd"].as_str().expect("Some(..)");
    let value: f64 = cost
        .trim_start_matches("Some(")
        .trim_end_matches(')')
        .parse()
        .expect("numeric");
    assert!(
        (value - 0.5).abs() < 1e-9,
        "provider cost must accumulate: {value}"
    );
}

/// Span fields ride along: an event emitted inside an instrumented future
/// carries the span's fields (this is what makes `filter request_id` work
/// for every line of a request, not just the run event).
#[tokio::test]
async fn span_fields_ride_on_events() {
    init_subscriber();
    let span = tracing::info_span!(
        "request",
        request_id = "obs-span-1",
        logic_version = "v-test",
        model = "scripted-model"
    );
    async {
        tracing::info!(event = "span-probe", "inside the span");
    }
    .instrument(span)
    .await;

    let line = find_line("obs-span-1");
    // Either the formatter merged the span fields into `fields`, or the span
    // list carries them; Logs Insights can query either.
    let raw = line.to_string();
    assert!(raw.contains("obs-span-1"), "{raw}");
    assert!(raw.contains("v-test"), "{raw}");
}

/// The in_flight gauge brackets requests: it is back at its baseline once the
/// last response is delivered.
#[tokio::test]
async fn in_flight_gauge_brackets_requests() {
    init_subscriber();
    let before = telemetry::in_flight();

    let cfg = test_config(&[]);
    let gate = GateKind::from_config(&cfg.jev, &cfg.llm).expect("gate");
    let state = Arc::new(AppState {
        cfg: Arc::new(cfg),
        gate,
        runner: Arc::new(SilentRunner),
        idem: Arc::new(MemoryStore::new(1)),
        ready: AtomicBool::new(true),
    });
    let app = router(state);

    for i in 0..5u32 {
        let req = axum::http::Request::builder()
            .method("GET")
            .uri(format!("/items/{i}"))
            .body(axum::body::Body::empty())
            .unwrap();
        let resp = tokio::time::timeout(Duration::from_secs(5), app.clone().oneshot(req))
            .await
            .expect("request completes")
            .expect("response");
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
    }
    assert_eq!(
        telemetry::in_flight(),
        before,
        "gauge must return to baseline"
    );
}

fn test_config(extra: &[(&str, &str)]) -> Config {
    let mut vars: BTreeMap<String, String> = [
        ("LLM_API_KEY".to_string(), "k".to_string()),
        ("LLM_MODEL".to_string(), "m".to_string()),
    ]
    .into_iter()
    .collect();
    for &(key, value) in extra {
        vars.insert(key.to_string(), value.to_string());
    }
    Config::from_map(&vars).expect("test config")
}

/// A runner that answers 200 without logging anything itself.
struct SilentRunner;

impl Runner for SilentRunner {
    async fn run(&self, _env: &Envelope, _wrote: Arc<AtomicBool>) -> Result<RespondArgs, AppError> {
        Ok(RespondArgs {
            status: 200,
            headers: BTreeMap::new(),
            body: Some(json!({"ok": true})),
        })
    }
}
