//! Phase 2 "Done when" provider tests (PLAN.md §Phase 2): the retry policy
//! (429 + `Retry-After`, 5xx, no retry on 400, timeouts) and the one-shot
//! fallback-model attempt, against a wiremock OpenAI-compatible server.
//! Also covers the JEV `ModelGate` through the same client.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use framework::config::{JevConfig, JevMode, LlmConfig};
use framework::jev::{Gate as _, JevError, ModelGate, Verdict};
use framework::llm::openai::{OpenAiProvider, RetryPolicy};
use framework::llm::{ChatRequest, LlmError, Provider};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// A fast retry policy: tests assert attempt counts, not wall-clock.
fn fast_retry() -> RetryPolicy {
    RetryPolicy {
        max_attempts: 4,
        initial_delay: Duration::from_millis(1),
        max_delay: Duration::from_millis(4),
        max_retry_after: Duration::from_millis(50),
    }
}

fn llm_config(base_url: &str) -> LlmConfig {
    LlmConfig {
        // Mirrors production: the base URL includes the API version prefix.
        base_url: format!("{base_url}/v1"),
        api_key: "test-key".to_string(),
        model: "primary-model".to_string(),
        fallback_model: None,
        tool_choice: framework::config::ToolChoiceMode::Auto,
        price_in: None,
        price_out: None,
        price_cached: None,
    }
}

fn provider(llm: LlmConfig) -> OpenAiProvider {
    OpenAiProvider::new(&llm, fast_retry()).expect("provider")
}

/// A valid chat-completions body the provider can parse.
fn completion_json() -> serde_json::Value {
    serde_json::json!({
        "id": "resp_1",
        "model": "primary-model",
        "choices": [{
            "message": {"role": "assistant", "content": "hi"},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 7, "completion_tokens": 3, "total_tokens": 10}
    })
}

fn ok_template() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(completion_json())
}

fn test_request() -> ChatRequest {
    ChatRequest {
        model: "primary-model".to_string(),
        messages: vec![],
        tools: vec![],
        tool_choice: framework::llm::ToolChoice::Required,
        temperature: 0.0,
        max_tokens: 100,
    }
}

/// A 429 with `Retry-After: 0` is retried once and succeeds.
#[tokio::test]
async fn retries_429_with_retry_after() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "0"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ok_template())
        .mount(&server)
        .await;

    let resp = provider(llm_config(&server.uri()))
        .complete(test_request())
        .await;
    assert!(resp.is_ok(), "{resp:?}");
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

/// A 503 is retried; the second attempt succeeds.
#[tokio::test]
async fn retries_5xx() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ok_template())
        .mount(&server)
        .await;

    let resp = provider(llm_config(&server.uri()))
        .complete(test_request())
        .await;
    assert!(resp.is_ok());
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

/// A 400 is not transient: exactly one request, no retries.
#[tokio::test]
async fn no_retry_on_400() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(400).set_body_string("bad request"))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    let err = provider(llm_config(&server.uri()))
        .complete(test_request())
        .await
        .expect_err("400 must fail");
    assert!(
        matches!(&err, LlmError::HttpStatus { status: 400, .. }),
        "{err:?}"
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

/// Timeouts are retryable: with a request timeout shorter than the server
/// delay, every attempt times out and the error surfaces after max_attempts.
#[tokio::test]
async fn retries_timeouts() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ok_template().set_delay(Duration::from_secs(30)))
        .mount(&server)
        .await;

    let p = provider(llm_config(&server.uri())).with_request_timeout(Duration::from_millis(50));
    let err = p
        .complete(test_request())
        .await
        .expect_err("timeouts must fail");
    assert!(matches!(err, LlmError::Timeout), "{err:?}");
    assert_eq!(server.received_requests().await.unwrap().len(), 4);
}

/// With no fallback configured, transient errors exhaust max_attempts (4).
#[tokio::test]
async fn exhausts_attempts_without_fallback() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;

    let err = provider(llm_config(&server.uri()))
        .complete(test_request())
        .await
        .expect_err("500s must fail");
    assert!(err.retryable());
    assert_eq!(server.received_requests().await.unwrap().len(), 4);
}

/// After the retries are exhausted, exactly one attempt goes to the fallback
/// model — and that attempt succeeds.
#[tokio::test]
async fn fallback_model_gets_one_attempt() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(4)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ok_template())
        .up_to_n_times(1)
        .mount(&server)
        .await;

    let mut llm = llm_config(&server.uri());
    llm.fallback_model = Some("fallback-model".to_string());
    let resp = provider(llm).complete(test_request()).await;
    assert!(resp.is_ok(), "{resp:?}");

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 5);
    let models: Vec<String> = requests
        .iter()
        .map(|r| {
            let body: serde_json::Value = r.body_json().unwrap();
            body["model"].as_str().unwrap().to_string()
        })
        .collect();
    assert_eq!(
        models,
        vec![
            "primary-model".to_string(),
            "primary-model".to_string(),
            "primary-model".to_string(),
            "primary-model".to_string(),
            "fallback-model".to_string(),
        ]
    );
}

/// A non-retryable failure never reaches the fallback model.
#[tokio::test]
async fn fallback_is_skipped_for_non_retryable_errors() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(400))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    let mut llm = llm_config(&server.uri());
    llm.fallback_model = Some("fallback-model".to_string());
    let err = provider(llm)
        .complete(test_request())
        .await
        .expect_err("400 fails");
    assert!(
        matches!(err, LlmError::HttpStatus { status: 400, .. }),
        "{err:?}"
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

/// The request body is the OpenAI wire shape the framework promises.
#[tokio::test]
async fn request_body_matches_the_wire_shape() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ok_template())
        .mount(&server)
        .await;

    provider(llm_config(&server.uri()))
        .complete(test_request())
        .await
        .unwrap();

    let requests = server.received_requests().await.unwrap();
    let body: serde_json::Value = requests[0].body_json().unwrap();
    assert_eq!(body["model"], "primary-model");
    assert_eq!(body["tool_choice"], "required");
    assert_eq!(body["temperature"], serde_json::json!(0.0));
    assert_eq!(body["max_tokens"], 100);
    assert!(body["messages"].is_array());
}

/// JEV model mode: a `verdict` allow comes back as `Verdict::Allow`, and
/// the request forces the verdict tool.
#[tokio::test]
async fn jev_model_gate_allow() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(verdict_json(
            serde_json::json!({"allow": true, "reason": "ordinary traffic"}),
        ))
        .mount(&server)
        .await;

    let gate = model_gate(&server);
    let env = envelope("/orders");
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), gate.check(&env))
            .await
            .expect("gate timeout")
            .unwrap(),
        Verdict::Allow
    );
}

/// JEV model mode: a `verdict` reject carries the gate's status.
#[tokio::test]
async fn jev_model_gate_reject() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(verdict_json(
            serde_json::json!({"allow": false, "status": 403, "reason": "probe"}),
        ))
        .mount(&server)
        .await;

    let gate = model_gate(&server);
    let env = envelope("/.env");
    let verdict = gate.check(&env).await.unwrap();
    assert_eq!(
        verdict,
        Verdict::Reject {
            status: 403,
            reason: Some("probe".to_string())
        }
    );
}

/// A provider response without a verdict tool call is "unavailable", never
/// a silent allow.
#[tokio::test]
async fn jev_model_gate_unparsable_fails_closed() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ok_template())
        .mount(&server)
        .await;

    let gate = model_gate(&server);
    let err = gate
        .check(&envelope("/orders"))
        .await
        .expect_err("must fail closed");
    assert!(matches!(err, JevError::Unavailable { .. }), "{err:?}");
}

fn verdict_json(verdict: serde_json::Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "id": "resp_1",
        "model": "jev-model",
        "choices": [{
            "message": {"role": "assistant", "content": null, "tool_calls": [{
                "id": "call_1",
                "type": "function",
                "function": {"name": "verdict", "arguments": verdict.to_string()}
            }]},
            "finish_reason": "tool_calls"
        }],
        "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
    }))
}

fn model_gate(server: &MockServer) -> ModelGate {
    let jev = JevConfig {
        mode: JevMode::Model,
        model: Some("jev-model".to_string()),
        timeout: Duration::from_secs(2),
        fail_mode: framework::config::JevFailMode::Closed,
        prompt_path: None,
        rules_path: None,
    };
    ModelGate::new(&jev, &llm_config(&server.uri())).expect("model gate")
}

fn envelope(path: &str) -> framework::envelope::Envelope {
    framework::envelope::Envelope::from_parts(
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
