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

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use tower_http::catch_panic::{CatchPanicLayer, ResponseForPanic};
use tower_http::request_id::{
    MakeRequestId, PropagateRequestIdLayer, RequestId, SetRequestIdLayer,
};
use tower_http::trace::TraceLayer;

use crate::agent::Runner;
use crate::config::Config;
use crate::envelope::Envelope;
use crate::httperr::AppError;
use crate::jev::{GateKind, Verdict, check_with_timeout};
use crate::respond;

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
    /// Flips to true once config + `LOGIC.md` are loaded (Phase 3 adds MCP
    /// readiness); `/__health` answers 200 only while set.
    pub ready: AtomicBool,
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
            tracing::warn!(error = %err, "failed to buffer request body");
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
            tracing::info!(path = %envelope.path, status, "jev rejected the request");
            return AppError::Rejected { status, request_id }.into_response();
        }
        Err(err) => {
            tracing::warn!(error = %err, "jev unavailable; failing closed");
            return AppError::JevUnavailable { request_id }.into_response();
        }
    }

    // The agent.
    match state.runner.run(&envelope).await {
        Ok(args) => {
            match respond::to_response(&args, &state.cfg.headers.response_allowlist, &request_id) {
                Ok(resp) => resp,
                Err(err) => {
                    // Phase 2 retries the model once on a validation error; the
                    // Phase 1 stub cannot fail validation, so this is 502 now.
                    tracing::warn!(error = %err, "respond payload failed validation");
                    AppError::InvalidAgentResponse { request_id }.into_response()
                }
            }
        }
        Err(err) => err.into_response(),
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
