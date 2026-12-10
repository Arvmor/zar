//! The contract error type: one variant per code in PLAN.md §Contracts,
//! serializing as `{"error": {"code": "...", "request_id": "..."}}`.

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

/// An error the adapter answers with, per the contract error table.
///
/// Every variant carries the `request_id` so the JSON body can echo it.
#[derive(Debug, Clone, thiserror::Error)]
pub enum AppError {
    /// JEV said no; the status is the gate's (contract enum: 400/403/404/429,
    /// default 404).
    #[error("jev rejected the request (status {status})")]
    Rejected { status: u16, request_id: String },
    /// Body over `MAX_BODY_BYTES`.
    #[error("payload too large")]
    PayloadTooLarge { request_id: String },
    /// JEV timed out or errored; fail closed.
    #[error("jev unavailable")]
    JevUnavailable { request_id: String },
    /// Provider still failing after retries.
    #[error("llm unavailable")]
    LlmUnavailable { request_id: String },
    /// Same idempotency key, different request.
    #[error("idempotency conflict")]
    IdempotencyConflict { request_id: String },
    /// Same idempotency key still running.
    #[error("idempotency in progress")]
    IdempotencyInProgress { request_id: String },
    /// `IDEMPOTENCY_REQUIRED=true` and a write-shaped request arrived
    /// without an `Idempotency-Key` header. (Phase 4 addition to the
    /// contract error table; documented in docs/ARCHITECTURE.md.)
    #[error("idempotency key required")]
    IdempotencyKeyRequired { request_id: String },
    /// The idempotency store itself failed (e.g. DynamoDB down). Fail
    /// closed: a write whose key cannot be claimed must not run. (Phase 4
    /// addition; documented in docs/ARCHITECTURE.md.)
    #[error("idempotency store unavailable")]
    IdempotencyUnavailable { request_id: String },
    /// `respond` payload failed validation twice.
    #[error("invalid agent response")]
    InvalidAgentResponse { request_id: String },
    /// Step or token budget ran out.
    #[error("agent budget exceeded")]
    AgentBudgetExceeded { request_id: String },
    /// `RUN_DEADLINE_S` passed.
    #[error("agent deadline exceeded")]
    AgentDeadlineExceeded { request_id: String },
    /// A panic escaped the handler (caught by `CatchPanicLayer`). Not part of
    /// the adopter-facing vocabulary; the code `internal_error` is reserved for
    /// framework bugs.
    #[error("internal error")]
    Internal { request_id: String },
}

impl AppError {
    /// The contract error code for this variant.
    pub fn code(&self) -> &'static str {
        match self {
            AppError::Rejected { .. } => "rejected",
            AppError::PayloadTooLarge { .. } => "payload_too_large",
            AppError::JevUnavailable { .. } => "jev_unavailable",
            AppError::LlmUnavailable { .. } => "llm_unavailable",
            AppError::IdempotencyConflict { .. } => "idempotency_conflict",
            AppError::IdempotencyInProgress { .. } => "idempotency_in_progress",
            AppError::IdempotencyKeyRequired { .. } => "idempotency_key_required",
            AppError::IdempotencyUnavailable { .. } => "idempotency_unavailable",
            AppError::InvalidAgentResponse { .. } => "invalid_agent_response",
            AppError::AgentBudgetExceeded { .. } => "agent_budget_exceeded",
            AppError::AgentDeadlineExceeded { .. } => "agent_deadline_exceeded",
            AppError::Internal { .. } => "internal_error",
        }
    }

    /// The HTTP status for this variant (`Rejected` uses the gate's status).
    pub fn status(&self) -> u16 {
        match self {
            AppError::Rejected { status, .. } => *status,
            AppError::PayloadTooLarge { .. } => 413,
            AppError::JevUnavailable { .. } | AppError::LlmUnavailable { .. } => 503,
            AppError::IdempotencyUnavailable { .. } => 503,
            AppError::IdempotencyConflict { .. } | AppError::IdempotencyInProgress { .. } => 409,
            AppError::IdempotencyKeyRequired { .. } => 400,
            AppError::InvalidAgentResponse { .. } => 502,
            AppError::AgentBudgetExceeded { .. } | AppError::Internal { .. } => 500,
            AppError::AgentDeadlineExceeded { .. } => 504,
        }
    }

    fn request_id(&self) -> &str {
        match self {
            AppError::Rejected { request_id, .. }
            | AppError::PayloadTooLarge { request_id }
            | AppError::JevUnavailable { request_id }
            | AppError::LlmUnavailable { request_id }
            | AppError::IdempotencyConflict { request_id }
            | AppError::IdempotencyInProgress { request_id }
            | AppError::IdempotencyKeyRequired { request_id }
            | AppError::IdempotencyUnavailable { request_id }
            | AppError::InvalidAgentResponse { request_id }
            | AppError::AgentBudgetExceeded { request_id }
            | AppError::AgentDeadlineExceeded { request_id }
            | AppError::Internal { request_id } => request_id,
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status =
            StatusCode::from_u16(self.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let body = Json(json!({
            "error": {
                "code": self.code(),
                "request_id": self.request_id(),
            }
        }));
        (status, body).into_response()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[tokio::test]
    async fn error_body_matches_the_contract_shape() {
        let err = AppError::PayloadTooLarge {
            request_id: "req_1".into(),
        };
        let resp = err.into_response();
        assert_eq!(resp.status(), 413);
        let body = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["error"]["code"], "payload_too_large");
        assert_eq!(json["error"]["request_id"], "req_1");
    }

    #[tokio::test]
    async fn rejected_uses_the_gate_status() {
        for status in [400u16, 403, 404, 429] {
            let err = AppError::Rejected {
                status,
                request_id: "req_1".into(),
            };
            let resp = err.into_response();
            assert_eq!(resp.status(), status);
        }
    }
}
