//! The response mapper: validates a `respond` tool payload and writes it back
//! as the HTTP response (PLAN.md §Contracts).

use std::collections::BTreeMap;

use axum::{
    body::Body,
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::Response,
};

/// The `respond` tool arguments, as the model produced them.
#[derive(Debug, Clone, PartialEq)]
pub struct RespondArgs {
    pub status: i64,
    pub headers: BTreeMap<String, String>,
    pub body: Option<serde_json::Value>,
}

/// Validation problems found in a `respond` payload. Phase 2's runner sends the
/// first problem back to the model once; a second failure ends the run with 502.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RespondError {
    #[error("status must be an integer in 200..=599, got {0}")]
    StatusOutOfRange(i64),
}

/// Filter `respond` headers against the allowlist, logging every drop
/// (the contract says: drop and log). Disallowed and invalid headers never
/// reach the client.
fn filter_headers(headers: &BTreeMap<String, String>, allowlist: &[String]) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, value) in headers {
        let name = name.to_lowercase();
        if !allowlist.contains(&name) {
            tracing::warn!(header = %name, "respond header dropped: not in allowlist");
            continue;
        }
        let Ok(hname) = HeaderName::try_from(name.as_str()) else {
            tracing::warn!(header = %name, "respond header dropped: invalid name");
            continue;
        };
        match HeaderValue::from_str(value) {
            Ok(hv) => {
                out.insert(hname, hv);
            }
            Err(_) => tracing::warn!(header = %name, "respond header dropped: invalid value"),
        }
    }
    out
}

/// Map validated `respond` args into an HTTP response.
///
/// * Status outside 200..=599 → [`RespondError::StatusOutOfRange`] (the runner
///   retries the model once, then 502 `invalid_agent_response`).
/// * Headers are filtered by the allowlist (drops are logged).
/// * Default `content-type` is `application/json` when none was set.
/// * `x-request-id` is always present.
pub fn to_response(
    args: &RespondArgs,
    allowlist: &[String],
    request_id: &str,
) -> Result<Response, RespondError> {
    if !(200..=599).contains(&args.status) {
        return Err(RespondError::StatusOutOfRange(args.status));
    }
    let status = StatusCode::from_u16(args.status as u16)
        .map_err(|_| RespondError::StatusOutOfRange(args.status))?;

    let mut headers = filter_headers(&args.headers, allowlist);

    // Default content-type when the model set none.
    if !headers.contains_key(axum::http::header::CONTENT_TYPE) {
        headers.insert(
            axum::http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
    }

    headers.insert(
        HeaderName::from_static("x-request-id"),
        HeaderValue::from_str(request_id).unwrap_or_else(|_| HeaderValue::from_static("")),
    );

    // Body: JSON-serialized when present; otherwise an empty body.
    let body = match &args.body {
        Some(value) => Body::from(serde_json::to_vec(value).unwrap_or_else(|_| b"null".to_vec())),
        None => Body::empty(),
    };

    let mut response = Response::new(body);
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    Ok(response)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn allowlist() -> Vec<String> {
        ["content-type", "location"]
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    }

    #[test]
    fn disallowed_response_headers_are_dropped() {
        let args = RespondArgs {
            status: 200,
            headers: [
                ("content-type".to_string(), "text/plain".to_string()),
                ("x-secret".to_string(), "leak".to_string()),
            ]
            .into_iter()
            .collect(),
            body: Some(serde_json::json!({"ok": true})),
        };
        let resp = to_response(&args, &allowlist(), "req_1").unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp.headers().contains_key("content-type"));
        assert!(!resp.headers().contains_key("x-secret"));
        assert_eq!(resp.headers()["x-request-id"], "req_1");
    }

    #[test]
    fn status_out_of_range_is_rejected() {
        let args = RespondArgs {
            status: 700,
            headers: BTreeMap::new(),
            body: None,
        };
        assert!(matches!(
            to_response(&args, &allowlist(), "req_1"),
            Err(RespondError::StatusOutOfRange(700))
        ));
    }

    #[test]
    fn json_body_gets_default_content_type() {
        let args = RespondArgs {
            status: 201,
            headers: BTreeMap::new(),
            body: Some(serde_json::json!({"id": "42"})),
        };
        let resp = to_response(&args, &allowlist(), "req_1").unwrap();
        assert_eq!(resp.headers()["content-type"], "application/json");
    }
}
