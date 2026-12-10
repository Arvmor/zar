//! Ingress: the `axum` router whose single `fallback` handler takes every
//! method and path (PLAN.md §Phase 1).
//!
//! Layers, innermost first: `SetRequestIdLayer` (ULID in `x-request-id`),
//! `CatchPanicLayer` (500 contract JSON), `TraceLayer`, then
//! `PropagateRequestIdLayer` (echoes the id on the response).
//!
//! The body limit is enforced in the fallback handler via
//! `axum::body::to_bytes(body, MAX_BODY_BYTES)` rather than
//! `RequestBodyLimitLayer`, because the layer answers with a bare 413 and the
//! contract requires the JSON error body `{"error":{"code","request_id"}}`.

use std::any::Any;
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderName, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use tokio_util::sync::CancellationToken;
use tower_http::catch_panic::{CatchPanicLayer, ResponseForPanic};
use tower_http::request_id::{
    MakeRequestId, PropagateRequestIdLayer, RequestId, SetRequestIdLayer,
};
use tower_http::trace::TraceLayer;
use tracing::Instrument;

use crate::agent::Runner;
use crate::config::Config;
use crate::envelope::Envelope;
use crate::httperr::AppError;
use crate::idempotency::{self, Begin, IdempotencyStore, StoredResponse};
use crate::jev::{GateKind, Verdict, check_with_timeout};
use crate::respond;
use crate::telemetry;

// The current request id, visible to the panic handler on the same thread.
// `CatchPanicLayer`'s handler only receives the panic payload, not the
// request, so the fallback handler stashes the id here first thing; a panic
// during the same poll sees it.
thread_local! {
    static CURRENT_REQUEST_ID: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Generates a ULID per request (26-char sortable id, contract-visible).
#[derive(Clone, Copy)]
struct UlidRequestId;

impl MakeRequestId for UlidRequestId {
    fn make_request_id<B>(&mut self, _request: &Request<B>) -> Option<RequestId> {
        let id = ulid::Ulid::new().to_string();
        let value = HeaderValue::from_str(&id).ok()?;
        Some(RequestId::new(value))
    }
}

/// Turns a caught panic into the 500 contract JSON body.
#[derive(Clone)]
struct PanicToJson;

impl ResponseForPanic for PanicToJson {
    type ResponseBody = axum::body::Body;

    fn response_for_panic(
        &mut self,
        err: Box<dyn Any + Send + 'static>,
    ) -> Response<axum::body::Body> {
        let message = err
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| err.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "<no panic payload>".to_string());
        tracing::error!(panic = %message, "handler panicked; answering 500");
        let request_id = CURRENT_REQUEST_ID.with(|c| c.borrow().clone());
        AppError::Internal { request_id }.into_response()
    }
}

/// Shared state for every request.
pub struct AppState<R> {
    pub cfg: Arc<Config>,
    pub gate: GateKind,
    pub runner: Arc<R>,
    /// Idempotency store for write-shaped requests (Phase 4).
    pub idem: Arc<dyn IdempotencyStore>,
    /// Flips to true once config + `LOGIC.md` are loaded (Phase 3 adds MCP
    /// readiness); `/__health` answers 200 only while set.
    pub ready: AtomicBool,
}

/// Cancels a detached run when the handler future is dropped (client
/// disconnect) — but only while nothing has been written (PLAN.md Phase 4).
/// After a write, the spawned task finishes on its own deadline and stores
/// the result under the idempotency key.
struct DisconnectGuard {
    token: CancellationToken,
    wrote: Arc<AtomicBool>,
}

impl Drop for DisconnectGuard {
    fn drop(&mut self) {
        if !self.wrote.load(Ordering::Relaxed) {
            self.token.cancel();
        }
    }
}

/// Build the adapter router: `/__health` plus a fallback that takes every
/// method and path.
pub fn router<R: Runner>(state: Arc<AppState<R>>) -> Router {
    Router::new()
        .route("/__health", get(health::<R>))
        .fallback(handle::<R>)
        .layer(SetRequestIdLayer::x_request_id(UlidRequestId))
        .layer(CatchPanicLayer::custom(PanicToJson))
        .layer(TraceLayer::new_for_http())
        .layer(PropagateRequestIdLayer::x_request_id())
        .with_state(state)
}

/// 200 once the adapter is ready, 503 until then.
async fn health<R: Runner>(State(state): State<Arc<AppState<R>>>) -> Response {
    if state.ready.load(Ordering::Relaxed) {
        (StatusCode::OK, "ok").into_response()
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "loading").into_response()
    }
}

/// The single fallback handler: envelope → JEV gate → runner → response.
///
/// Wrapped in a per-request span (PLAN.md Phase 5) carrying `request_id`,
/// `logic_version` and `model`; the `in_flight` gauge brackets the whole
/// request and one EMF document (dimensioned by outcome + logic version) goes
/// out per request.
async fn handle<R: Runner>(State(state): State<Arc<AppState<R>>>, req: Request) -> Response {
    // SetRequestIdLayer always runs first; the extension is there unless the
    // client supplied its own x-request-id (which it then keeps — tower-http
    // does not override an incoming id).
    let request_id = req
        .extensions()
        .get::<RequestId>()
        .map(|r| r.header_value().to_str().unwrap_or("unknown").to_string())
        .unwrap_or_else(|| ulid::Ulid::new().to_string());

    CURRENT_REQUEST_ID.with(|c| *c.borrow_mut() = request_id.clone());

    let logic_version = state
        .cfg
        .logic
        .version
        .as_deref()
        .unwrap_or("none")
        .to_string();
    let model = state.cfg.llm.model.clone();
    let span = tracing::info_span!(
        "request",
        request_id = %request_id,
        logic_version = %logic_version,
        model = %model,
    );
    telemetry::in_flight_add(1);
    let started = Instant::now();
    let response = handle_inner(state, request_id, req).instrument(span).await;
    telemetry::in_flight_add(-1);
    telemetry::emit_emf(
        &[
            ("requests", 1.0),
            (
                "request_duration_ms",
                started.elapsed().as_secs_f64() * 1000.0,
            ),
        ],
        &[
            ("Outcome", &response.status().as_u16().to_string()),
            ("LogicVersion", &logic_version),
        ],
        telemetry::DEFAULT_EMF_NAMESPACE,
    );
    response
}

/// The pipeline proper: envelope → JEV gate → idempotency → runner → response.
async fn handle_inner<R: Runner>(
    state: Arc<AppState<R>>,
    request_id: String,
    req: Request,
) -> Response {
    // Take the request parts before the body consumes `req`.
    let method = req.method().as_str().to_string();
    let path = req.uri().path().to_string();
    let query = req.uri().query().unwrap_or("").to_string();
    let headers: Vec<(String, String)> = req
        .headers()
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_string(),
                value.to_str().unwrap_or("<invalid>").to_string(),
            )
        })
        .collect();

    // Body limit → contract 413.
    let max = state.cfg.budgets.max_body_bytes;
    let body = match axum::body::to_bytes(req.into_body(), max).await {
        Ok(bytes) => bytes,
        Err(err) if is_body_too_large(&err) => {
            return AppError::PayloadTooLarge { request_id }.into_response();
        }
        Err(err) => {
            // Client aborted mid-body and similar; Phase 4 turns this into
            // proper cancellation. For now: log and 500.
            tracing::warn!(error = %err, request_id = %request_id, "failed to buffer request body");
            return AppError::Internal { request_id }.into_response();
        }
    };

    let envelope = Envelope::from_parts(
        request_id.clone(),
        &method,
        &path,
        &query,
        headers,
        &state.cfg.headers.envelope_allowlist,
        &body,
        now_rfc3339(),
    );

    // JEV gate: fail closed (timeout or error → 503 jev_unavailable).
    match check_with_timeout(state.cfg.jev.timeout, state.gate.check(&envelope)).await {
        Ok(Verdict::Allow) => {}
        Ok(Verdict::Reject { status, .. }) => {
            tracing::info!(
                request_id = %request_id,
                logic_version = state.cfg.logic.version.as_deref().unwrap_or("none"),
                path = %envelope.path,
                status,
                "jev rejected the request"
            );
            telemetry::emit_emf(
                &[("jev_rejects", 1.0)],
                &[
                    ("Outcome", &status.to_string()),
                    (
                        "LogicVersion",
                        state.cfg.logic.version.as_deref().unwrap_or("none"),
                    ),
                ],
                telemetry::DEFAULT_EMF_NAMESPACE,
            );
            return AppError::Rejected { status, request_id }.into_response();
        }
        Err(err) => {
            tracing::warn!(error = %err, request_id = %request_id, "jev unavailable; failing closed");
            return AppError::JevUnavailable { request_id }.into_response();
        }
    }

    // Phase 4: idempotency for write-shaped methods.
    let write_method = matches!(method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE");
    let idem_key = if write_method {
        envelope.headers.get("idempotency-key").cloned()
    } else {
        None
    };
    if write_method && state.cfg.idempotency.required && idem_key.is_none() {
        return AppError::IdempotencyKeyRequired { request_id }.into_response();
    }

    let hash = match &idem_key {
        Some(_) => idempotency::request_hash(&method, &path, &body),
        None => String::new(),
    };
    if let Some(key) = &idem_key {
        match state.idem.begin(key, &hash).await {
            Err(err) => {
                // Fail closed: a write whose key cannot be claimed must not run.
                tracing::error!(error = %err, request_id = %request_id, "idempotency store unavailable");
                return AppError::IdempotencyUnavailable { request_id }.into_response();
            }
            Ok(Begin::Conflict) => {
                return AppError::IdempotencyConflict { request_id }.into_response();
            }
            Ok(Begin::InProgress) => {
                return AppError::IdempotencyInProgress { request_id }.into_response();
            }
            Ok(Begin::Replay(stored)) => {
                tracing::info!(request_id, "idempotency replay");
                return replay_response(stored);
            }
            Ok(Begin::Started) => {}
        }
    }

    // The agent, detached from the handler future: axum drops the handler when
    // the client leaves, so the run lives in its own task. The guard cancels it
    // on disconnect only while nothing has been written; after a write the task
    // finishes on its own deadline and stores the result under the key.
    let wrote = Arc::new(AtomicBool::new(false));
    let token = CancellationToken::new();
    let run_task = {
        let runner = Arc::clone(&state.runner);
        let wrote_flag = Arc::clone(&wrote);
        let wrote_after_run = Arc::clone(&wrote);
        let cancel = token.clone();
        let env = envelope.clone();
        let idem = Arc::clone(&state.idem);
        let key = idem_key.clone();
        let hash = hash.clone();
        tokio::spawn(async move {
            let result = tokio::select! {
                res = runner.run(&env, wrote_flag) => res,
                _ = cancel.cancelled() => {
                    // The handler is gone and nothing was written: drop the run.
                    tracing::info!(request_id = %env.request_id, "run cancelled on client disconnect");
                    Err(AppError::Internal {
                        request_id: env.request_id.clone(),
                    })
                }
            };
            // Store policy (PLAN.md Phase 4): a run that finished — successfully,
            // or with an error *after* a write — stores its wire response under
            // the key, so a retry replays it instead of double-writing. A run
            // cancelled before any write, or that failed before writing
            // anything, releases the claim so the key can be claimed afresh.
            // Store failures are logged, never fatal — the client must not lose
            // its response because the store did.
            if let Some(key) = &key {
                let keep = result.is_ok() || wrote_after_run.load(Ordering::Relaxed);
                let outcome = if keep {
                    idem.finish(key, &hash, &stored_from_result(&result, &env.request_id))
                        .await
                } else {
                    idem.release(key).await
                };
                if let Err(err) = outcome {
                    tracing::error!(error = %err, request_id = %env.request_id, "idempotency cleanup failed");
                }
            }
            result
        })
    };
    let _guard = DisconnectGuard {
        token: token.clone(),
        wrote: Arc::clone(&wrote),
    };

    match run_task.await {
        Ok(result) => match result {
            Ok(args) => {
                match respond::to_response(
                    &args,
                    &state.cfg.headers.response_allowlist,
                    &request_id,
                ) {
                    Ok(resp) => resp,
                    Err(err) => {
                        tracing::warn!(error = %err, request_id = %request_id, "respond payload failed validation");
                        AppError::InvalidAgentResponse { request_id }.into_response()
                    }
                }
            }
            Err(err) => err.into_response(),
        },
        Err(join_err) => {
            // A panicking run is a framework bug; the contract answer is 500.
            tracing::error!(error = %join_err, request_id = %request_id, "run task failed");
            AppError::Internal { request_id }.into_response()
        }
    }
}

/// Rebuild the wire response from a stored one (idempotency replay).
fn replay_response(stored: StoredResponse) -> Response {
    let status = StatusCode::from_u16(stored.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut builder = Response::builder().status(status);
    for (name, value) in stored.headers {
        let Ok(header_name) = HeaderName::from_bytes(name.as_bytes()) else {
            continue;
        };
        let Ok(header_value) = HeaderValue::from_str(&value) else {
            continue;
        };
        builder = builder.header(header_name, header_value);
    }
    let body = stored.body.map(axum::body::Body::from).unwrap_or_default();
    builder
        .body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// The wire-level shape of a finished run, for the idempotency store.
fn stored_from_result(
    result: &Result<crate::respond::RespondArgs, AppError>,
    request_id: &str,
) -> StoredResponse {
    match result {
        Ok(args) => StoredResponse {
            status: args.status as u16,
            headers: args
                .headers
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
            body: args.body.as_ref().map(ToString::to_string),
        },
        Err(err) => StoredResponse {
            status: err.status(),
            headers: Vec::new(),
            body: Some(
                serde_json::json!({"error": {"code": err.code(), "request_id": request_id}})
                    .to_string(),
            ),
        },
    }
}

/// Does this error chain contain the body-limit marker?
fn is_body_too_large(err: &axum::Error) -> bool {
    let mut source = std::error::Error::source(err);
    while let Some(current) = source {
        if current.is::<http_body_util::LengthLimitError>() {
            return true;
        }
        source = current.source();
    }
    false
}

/// RFC 3339 timestamp for the envelope's `received_at` (UTC, no deps).
fn now_rfc3339() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
    let sod = secs.rem_euclid(86_400);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60
    )
}

/// Days since the Unix epoch → (year, month, day); Hinnant's civil algorithm.
/// All inputs are non-negative (days since 1970), so `/` is floor division.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if month <= 2 { y + 1 } else { y }, month, day)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn civil_from_days_matches_known_dates() {
        // Anchors computed from `date -u -d <date> +%s` / 86400.
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(10_957), (2000, 1, 1));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29)); // leap day
        assert_eq!(civil_from_days(20_796), (2026, 12, 9));
        assert_eq!(civil_from_days(20_833), (2027, 1, 15));
    }

    #[test]
    fn rfc3339_shape() {
        let ts = now_rfc3339();
        assert_eq!(ts.len(), 20, "{ts}");
        assert!(ts.ends_with('Z'), "{ts}");
        // Parse the date part back through civil_from_days for consistency.
        let date = &ts[..10];
        let mut parts = date.split('-');
        let y: i64 = parts.next().unwrap().parse().unwrap();
        let m: u32 = parts.next().unwrap().parse().unwrap();
        let d: u32 = parts.next().unwrap().parse().unwrap();
        assert!((1..=12).contains(&m));
        assert!((1..=31).contains(&d));
        assert!(y >= 2024);
    }
}
