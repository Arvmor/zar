//! Phase 4 "Done when" checks (PLAN.md §Phase 4): replay, conflict,
//! in-progress, store failure, and client-disconnect safety.
//!
//! The disconnect tests simulate a client leaving by dropping the router's
//! service future mid-request — exactly what axum/hyper does to the handler
//! future when the connection closes. The framework's contract is about the
//! handler future being dropped, not about TCP semantics.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use framework::agent::Runner;
use framework::config::Config;
use framework::envelope::Envelope;
use framework::httperr::AppError;
use framework::idempotency::{Begin, IdempotencyStore, MemoryStore, StoredResponse};
use framework::ingress::{AppState, router};
use framework::jev::GateKind;
use framework::respond::RespondArgs;
use tower::ServiceExt as _;

// ---------------------------------------------------------------------------
// Config
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Spy store: delegates to MemoryStore, can fail, counts operations
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct SpyStore {
    inner: Arc<MemoryStore>,
    fail_begin: Arc<AtomicBool>,
    fail_finish: Arc<AtomicBool>,
    finishes: Arc<AtomicUsize>,
    releases: Arc<AtomicUsize>,
}

impl SpyStore {
    fn new() -> Self {
        Self {
            inner: Arc::new(MemoryStore::new(24)),
            fail_begin: Arc::new(AtomicBool::new(false)),
            fail_finish: Arc::new(AtomicBool::new(false)),
            finishes: Arc::new(AtomicUsize::new(0)),
            releases: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn with_failing_begin(self) -> Self {
        self.fail_begin.store(true, Ordering::SeqCst);
        self
    }

    fn with_failing_finish(self) -> Self {
        self.fail_finish.store(true, Ordering::SeqCst);
        self
    }

    fn finish_count(&self) -> usize {
        self.finishes.load(Ordering::SeqCst)
    }

    fn release_count(&self) -> usize {
        self.releases.load(Ordering::SeqCst)
    }
}

impl IdempotencyStore for SpyStore {
    fn begin<'a>(
        &'a self,
        key: &'a str,
        hash: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Begin, String>> + Send + 'a>>
    {
        Box::pin(async move {
            if self.fail_begin.load(Ordering::SeqCst) {
                return Err("store is down".to_string());
            }
            self.inner.begin(key, hash).await
        })
    }

    fn finish<'a>(
        &'a self,
        key: &'a str,
        hash: &'a str,
        response: &'a StoredResponse,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            if self.fail_finish.load(Ordering::SeqCst) {
                return Err("store is down".to_string());
            }
            self.finishes.fetch_add(1, Ordering::SeqCst);
            self.inner.finish(key, hash, response).await
        })
    }

    fn release<'a>(
        &'a self,
        key: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            self.releases.fetch_add(1, Ordering::SeqCst);
            self.inner.release(key).await
        })
    }
}

// ---------------------------------------------------------------------------
// Controllable runner
// ---------------------------------------------------------------------------

/// A runner the test controls: counts calls, optionally flips the shared write
/// flag, optionally signals entry, and blocks until the test releases it.
///
/// The release gate is a flag the test flips, not a one-shot permit, so every
/// run — including retries the test issues later — passes once released.
#[derive(Clone)]
struct ControlRunner {
    calls: Arc<AtomicUsize>,
    entered: Arc<tokio::sync::Notify>,
    block: Arc<AtomicBool>,
    released: Arc<AtomicBool>,
    sets_wrote: bool,
    respond_status: u16,
    respond_body: serde_json::Value,
}

impl ControlRunner {
    fn new() -> Self {
        Self {
            calls: Arc::new(AtomicUsize::new(0)),
            entered: Arc::new(tokio::sync::Notify::new()),
            block: Arc::new(AtomicBool::new(false)),
            released: Arc::new(AtomicBool::new(false)),
            sets_wrote: false,
            respond_status: 200,
            respond_body: serde_json::json!({"stub": true}),
        }
    }

    /// Every run blocks until the test calls [`ControlRunner::release`].
    fn blocking(self) -> Self {
        self.block.store(true, Ordering::SeqCst);
        self
    }

    fn writing(mut self) -> Self {
        self.sets_wrote = true;
        self
    }

    fn with_respond(mut self, status: u16, body: serde_json::Value) -> Self {
        self.respond_status = status;
        self.respond_body = body;
        self
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    /// Wait until the first run has started.
    async fn entered_once(&self) {
        self.entered.notified().await;
    }

    /// Let every blocking run through (idempotent; later runs pass at once).
    fn release(&self) {
        self.released.store(true, Ordering::SeqCst);
    }
}

impl Runner for ControlRunner {
    async fn run(&self, _env: &Envelope, wrote: Arc<AtomicBool>) -> Result<RespondArgs, AppError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.sets_wrote {
            wrote.store(true, Ordering::Relaxed);
        }
        self.entered.notify_one();
        if self.block.load(Ordering::SeqCst) {
            while !self.released.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        Ok(RespondArgs {
            status: i64::from(self.respond_status),
            headers: BTreeMap::new(),
            body: Some(self.respond_body.clone()),
        })
    }
}

// ---------------------------------------------------------------------------
// App + request helpers
// ---------------------------------------------------------------------------

fn make_app(cfg: Config, runner: ControlRunner, idem: Arc<dyn IdempotencyStore>) -> axum::Router {
    let gate = GateKind::from_config(&cfg.jev, &cfg.llm).expect("gate");
    let state = Arc::new(AppState {
        cfg: Arc::new(cfg),
        gate,
        runner: Arc::new(runner),
        idem,
        ready: AtomicBool::new(true),
    });
    router(state)
}

fn request(
    method: &str,
    uri: &str,
    body: &[u8],
    idem_key: Option<&str>,
) -> axum::http::Request<axum::body::Body> {
    let mut builder = axum::http::Request::builder().method(method).uri(uri);
    if let Some(key) = idem_key {
        builder = builder.header("idempotency-key", key);
    }
    builder.body(axum::body::Body::from(body.to_vec())).unwrap()
}

async fn body_bytes(resp: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// Poll until `cond` holds (spawned tasks finish off-test-thread).
async fn wait_until(mut cond: impl FnMut() -> bool) {
    for _ in 0..500 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("condition not met within 5s");
}

// ---------------------------------------------------------------------------
// Done when: replay / conflict / in-progress / key required
// ---------------------------------------------------------------------------

/// Same key + same request twice → the agent runs once; the second response
/// is the stored first response, verbatim.
#[tokio::test]
async fn replay_on_same_key_runs_the_agent_once() {
    let runner = ControlRunner::new().with_respond(201, serde_json::json!({"id": "demo-1"}));
    let idem = SpyStore::new();
    let app = make_app(test_config(&[]), runner.clone(), Arc::new(idem.clone()));

    let first = app
        .clone()
        .oneshot(request("POST", "/items", br#"{"name":"w"}"#, Some("key-1")))
        .await
        .unwrap();
    assert_eq!(first.status(), 201);

    let second = app
        .clone()
        .oneshot(request("POST", "/items", br#"{"name":"w"}"#, Some("key-1")))
        .await
        .unwrap();
    assert_eq!(second.status(), 201);
    let json = body_bytes(second).await;
    assert_eq!(json, serde_json::json!({"id": "demo-1"}));

    assert_eq!(runner.call_count(), 1, "the agent must not run twice");
    wait_until(|| idem.finish_count() == 1).await;
}

/// Same key, different request body → 409 conflict, agent runs once.
#[tokio::test]
async fn different_body_same_key_is_a_conflict() {
    let runner = ControlRunner::new();
    let app = make_app(test_config(&[]), runner.clone(), Arc::new(SpyStore::new()));

    let first = app
        .clone()
        .oneshot(request("POST", "/items", br#"{"name":"a"}"#, Some("key-1")))
        .await
        .unwrap();
    assert_eq!(first.status(), 200);

    let second = app
        .clone()
        .oneshot(request("POST", "/items", br#"{"name":"b"}"#, Some("key-1")))
        .await
        .unwrap();
    assert_eq!(second.status(), 409);
    let json = body_bytes(second).await;
    assert_eq!(json["error"]["code"], "idempotency_conflict");

    assert_eq!(runner.call_count(), 1);
}

/// Same key while the first run is still going → 409 in-progress.
#[tokio::test]
async fn same_key_while_running_is_in_progress() {
    let runner = ControlRunner::new().blocking();
    let app = make_app(test_config(&[]), runner.clone(), Arc::new(SpyStore::new()));

    let first = tokio::spawn({
        let app = app.clone();
        async move {
            app.oneshot(request("POST", "/items", b"{}", Some("key-1")))
                .await
                .unwrap()
                .status()
        }
    });

    // Wait until the run is actually in flight (the claim exists).
    runner.entered_once().await;

    let second = app
        .oneshot(request("POST", "/items", b"{}", Some("key-1")))
        .await
        .unwrap();
    assert_eq!(second.status(), 409);
    let json = body_bytes(second).await;
    assert_eq!(json["error"]["code"], "idempotency_in_progress");

    // Let the first run finish; its response is a normal 200.
    runner.release();
    assert_eq!(first.await.unwrap(), 200);
}

/// `IDEMPOTENCY_REQUIRED=true` → write-shaped methods without the header
/// get 400; GET is unaffected.
#[tokio::test]
async fn missing_key_when_required_is_400() {
    let app = make_app(
        test_config(&[("IDEMPOTENCY_REQUIRED", "true")]),
        ControlRunner::new(),
        Arc::new(SpyStore::new()),
    );

    let resp = app
        .clone()
        .oneshot(request("POST", "/items", b"{}", None))
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    let json = body_bytes(resp).await;
    assert_eq!(json["error"]["code"], "idempotency_key_required");

    // With the header it goes through.
    let resp = app
        .clone()
        .oneshot(request("POST", "/items", b"{}", Some("key-1")))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // GET never needs a key.
    let resp = app
        .oneshot(request("GET", "/items", b"", None))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

// ---------------------------------------------------------------------------
// Done when: store failure handling
// ---------------------------------------------------------------------------

/// The store being down fails closed: 503 and the agent never runs.
#[tokio::test]
async fn store_failure_fails_closed_and_skips_the_run() {
    let runner = ControlRunner::new();
    let app = make_app(
        test_config(&[]),
        runner.clone(),
        Arc::new(SpyStore::new().with_failing_begin()),
    );

    let resp = app
        .oneshot(request("POST", "/items", b"{}", Some("key-1")))
        .await
        .unwrap();
    assert_eq!(resp.status(), 503);
    let json = body_bytes(resp).await;
    assert_eq!(json["error"]["code"], "idempotency_unavailable");
    assert_eq!(
        runner.call_count(),
        0,
        "fail closed: no run without a claim"
    );
}

/// The finish write failing is logged, never fatal: the client still gets
/// its response.
#[tokio::test]
async fn finish_failure_does_not_lose_the_response() {
    let runner = ControlRunner::new().with_respond(201, serde_json::json!({"id": "x"}));
    let app = make_app(
        test_config(&[]),
        runner.clone(),
        Arc::new(SpyStore::new().with_failing_finish()),
    );

    let resp = app
        .oneshot(request("POST", "/items", b"{}", Some("key-1")))
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);
    let json = body_bytes(resp).await;
    assert_eq!(json, serde_json::json!({"id": "x"}));
    assert_eq!(runner.call_count(), 1);
}

// ---------------------------------------------------------------------------
// Done when: client-disconnect safety
// ---------------------------------------------------------------------------

/// Client leaves before any write → the run is cancelled, the claim is
/// released, and a retry with the same key gets a fresh run.
#[tokio::test]
async fn disconnect_before_write_cancels_and_releases_the_key() {
    let runner = ControlRunner::new().blocking(); // never sets wrote
    let idem = SpyStore::new();
    let app = make_app(test_config(&[]), runner.clone(), Arc::new(idem.clone()));

    // The client "leaves": drive the request until the run is in flight, then
    // drop the future mid-run — exactly what hyper does to the handler future
    // when the connection closes.
    let timed_out = tokio::time::timeout(
        Duration::from_millis(100),
        app.clone()
            .oneshot(request("POST", "/items", b"{}", Some("key-1"))),
    )
    .await
    .is_err();
    assert!(timed_out, "the run must still be going when we drop it");
    assert_eq!(runner.call_count(), 1);

    wait_until(|| idem.release_count() == 1).await;

    // The claim is gone: a retry claims afresh and runs (released up front,
    // so the blocking runner lets the retry through at once).
    runner.release();
    let resp = app
        .oneshot(request("POST", "/items", b"{}", Some("key-1")))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(runner.call_count(), 2);
}

/// Client leaves after a write → the run finishes on its own and stores the
/// response; a retry with the same key replays the stored response.
#[tokio::test]
async fn disconnect_after_write_completes_and_stores() {
    let runner = ControlRunner::new()
        .blocking()
        .writing()
        .with_respond(201, serde_json::json!({"id": "demo-1"}));
    let idem = SpyStore::new();
    let app = make_app(test_config(&[]), runner.clone(), Arc::new(idem.clone()));

    // Same disconnect simulation; here the runner sets the write flag before
    // it blocks, so dropping the handler must NOT cancel the run.
    let timed_out = tokio::time::timeout(
        Duration::from_millis(100),
        app.clone()
            .oneshot(request("POST", "/items", b"{}", Some("key-1"))),
    )
    .await
    .is_err();
    assert!(timed_out);
    assert_eq!(runner.call_count(), 1);

    // The detached run completes once the tool result arrives.
    runner.release();
    wait_until(|| idem.finish_count() == 1).await;
    assert_eq!(
        idem.release_count(),
        0,
        "a written run must not be released"
    );

    // A retry replays the stored response instead of running again.
    let resp = app
        .oneshot(request("POST", "/items", b"{}", Some("key-1")))
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);
    let json = body_bytes(resp).await;
    assert_eq!(json, serde_json::json!({"id": "demo-1"}));
    assert_eq!(
        runner.call_count(),
        1,
        "the retry must be a replay, not a run"
    );
}
