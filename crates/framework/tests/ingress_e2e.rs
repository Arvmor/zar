//! Phase 1 "Done when" checks against the real router (PLAN.md §Phase 1).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use framework::agent::Runner;
use framework::config::Config;
use framework::envelope::Envelope;
use framework::httperr::AppError;
use framework::ingress::{AppState, router};
use framework::jev::GateKind;
use framework::respond::RespondArgs;
use tower::ServiceExt as _;

/// Config with the two required vars plus per-test overrides.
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

/// A runner that counts calls, can panic on chosen path prefixes, and can emit
/// a disallowed response header.
#[derive(Clone)]
struct MockRunner {
    calls: Arc<AtomicUsize>,
    panic_prefixes: Arc<Vec<String>>,
    emit_bad_headers: bool,
}

impl MockRunner {
    fn new() -> Self {
        Self {
            calls: Arc::new(AtomicUsize::new(0)),
            panic_prefixes: Arc::new(Vec::new()),
            emit_bad_headers: false,
        }
    }

    fn panicking_on(mut self, prefixes: &[&str]) -> Self {
        self.panic_prefixes = Arc::new(prefixes.iter().map(|s| (*s).to_string()).collect());
        self
    }

    fn with_bad_headers(mut self) -> Self {
        self.emit_bad_headers = true;
        self
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Runner for MockRunner {
    async fn run(&self, env: &Envelope, _wrote: Arc<AtomicBool>) -> Result<RespondArgs, AppError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self
            .panic_prefixes
            .iter()
            .any(|p| env.path.starts_with(p.as_str()))
        {
            panic!("boom: {}", env.path);
        }
        let headers = if self.emit_bad_headers {
            BTreeMap::from([
                ("x-secret".to_string(), "leak".to_string()),
                ("content-type".to_string(), "text/plain".to_string()),
            ])
        } else {
            BTreeMap::new()
        };
        Ok(RespondArgs {
            status: 200,
            headers,
            body: Some(serde_json::json!({"stub": true})),
        })
    }
}

fn make_app<R: Runner>(cfg: Config, runner: R, ready: bool) -> axum::Router {
    let gate = GateKind::from_config(&cfg.jev, &cfg.llm).expect("gate");
    let state = Arc::new(AppState {
        cfg: Arc::new(cfg),
        gate,
        runner: Arc::new(runner),
        idem: Arc::new(framework::idempotency::MemoryStore::new(24)),
        ready: AtomicBool::new(ready),
    });
    router(state)
}

fn request(method: &str, uri: &str, body: &[u8]) -> axum::http::Request<axum::body::Body> {
    axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .body(axum::body::Body::from(body.to_vec()))
        .unwrap()
}

async fn body_bytes(resp: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// Every method and path reaches the fallback and gets the stub 200.
#[tokio::test]
async fn fallback_takes_every_method_and_path() {
    let app = make_app(test_config(&[]), MockRunner::new(), true);
    for (method, uri) in [
        ("GET", "/orders?a=1&a=2"),
        ("POST", "/orders"),
        ("PUT", "/upload"),
        ("DELETE", "/orders/42"),
        ("PATCH", "/weird-path-with-dots"),
    ] {
        let resp = app
            .clone()
            .oneshot(request(method, uri, b""))
            .await
            .unwrap();
        assert_eq!(resp.status(), 200, "{method} {uri}");
        let x_request_id = resp
            .headers()
            .get("x-request-id")
            .expect("x-request-id header")
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(x_request_id.len(), 26, "ULID: {x_request_id}");
    }
}

/// A JEV reject returns the gate's status with no call to the runner.
#[tokio::test]
async fn jev_reject_returns_status_without_calling_runner() {
    let dir = std::env::temp_dir().join("ingress-e2e-jev");
    std::fs::create_dir_all(&dir).unwrap();
    let rules = dir.join("rules.txt");
    std::fs::write(&rules, "^/wp-.*\t403\n").unwrap();

    let runner = MockRunner::new();
    let app = make_app(
        test_config(&[("JEV_RULES_PATH", rules.to_str().unwrap())]),
        runner.clone(),
        true,
    );

    let resp = app
        .clone()
        .oneshot(request("GET", "/wp-login.php", b""))
        .await
        .unwrap();
    assert_eq!(resp.status(), 403);
    let json = body_bytes(resp).await;
    assert_eq!(json["error"]["code"], "rejected");

    // The runner was never called for the rejected path.
    assert_eq!(runner.call_count(), 0);

    // A non-matching path still reaches the runner.
    let resp = app.oneshot(request("GET", "/orders", b"")).await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(runner.call_count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Fail-closed: JEV in model mode pointed at a dead port → 503. (The
/// provider client is real now; the dead base URL keeps this test offline.)
#[tokio::test]
async fn jev_unavailable_fails_closed_with_503() {
    let app = make_app(
        test_config(&[
            ("JEV_MODE", "model"),
            ("JEV_MODEL", "small-model"),
            ("LLM_BASE_URL", "http://127.0.0.1:1"),
        ]),
        MockRunner::new(),
        true,
    );
    let resp = app.oneshot(request("GET", "/orders", b"")).await.unwrap();
    assert_eq!(resp.status(), 503);
    let json = body_bytes(resp).await;
    assert_eq!(json["error"]["code"], "jev_unavailable");
}

/// Oversized body → 413 with the contract JSON body.
#[tokio::test]
async fn oversized_body_returns_413() {
    let app = make_app(
        test_config(&[("MAX_BODY_BYTES", "10")]),
        MockRunner::new(),
        true,
    );
    let big = vec![b'x'; 100];
    let resp = app
        .clone()
        .oneshot(request("POST", "/orders", &big))
        .await
        .unwrap();
    assert_eq!(resp.status(), 413);
    let json = body_bytes(resp).await;
    assert_eq!(json["error"]["code"], "payload_too_large");
    assert!(json["error"]["request_id"].as_str().unwrap().len() == 26);

    // Exactly at the limit passes.
    let resp = app
        .oneshot(request("POST", "/orders", &[b'x'; 10]))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

/// A panic in the handler returns 500 and the server keeps serving.
#[tokio::test]
async fn panic_returns_500_and_server_keeps_serving() {
    let app = make_app(
        test_config(&[]),
        MockRunner::new().panicking_on(&["/boom"]),
        true,
    );

    let resp = app
        .clone()
        .oneshot(request("GET", "/boom", b""))
        .await
        .unwrap();
    assert_eq!(resp.status(), 500);
    let json = body_bytes(resp).await;
    assert_eq!(json["error"]["code"], "internal_error");

    // The next request still works.
    let resp = app.oneshot(request("GET", "/ok", b"")).await.unwrap();
    assert_eq!(resp.status(), 200);
    let json = body_bytes(resp).await;
    assert_eq!(json, serde_json::json!({"stub": true}));
}

/// Disallowed response headers from `respond` are dropped (and logged).
#[tokio::test]
async fn disallowed_response_headers_are_dropped() {
    let app = make_app(test_config(&[]), MockRunner::new().with_bad_headers(), true);
    let resp = app.oneshot(request("GET", "/orders", b"")).await.unwrap();
    assert_eq!(resp.status(), 200);
    assert!(!resp.headers().contains_key("x-secret"));
    // content-type is in the default allowlist, so it survives.
    assert_eq!(resp.headers()["content-type"], "text/plain");
}

/// `/__health` reflects readiness.
#[tokio::test]
async fn health_reflects_readiness() {
    let app = make_app(test_config(&[]), MockRunner::new(), false);
    let resp = app
        .clone()
        .oneshot(request("GET", "/__health", b""))
        .await
        .unwrap();
    assert_eq!(resp.status(), 503);

    let app = make_app(test_config(&[]), MockRunner::new(), true);
    let resp = app.oneshot(request("GET", "/__health", b"")).await.unwrap();
    assert_eq!(resp.status(), 200);
}
