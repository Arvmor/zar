//! The agent runner: turns an envelope into a `respond` payload.
//!
//! Phase 1 ships [`StubRunner`] (always `respond(200, {"stub": true})`);
//! Phase 2 replaces it with the real LLM loop behind the same trait.

use std::collections::BTreeMap;

use crate::envelope::Envelope;
use crate::httperr::AppError;
use crate::respond::RespondArgs;

/// Runs an envelope through the adopter's logic and produces the response the
/// adapter writes back.
///
/// The returned future is explicitly `Send`: a plain `async fn` in trait would
/// hide that, and the ingress handler's future (which awaits it across
/// suspension points) could not be proven `Send`, breaking axum's `Handler`
/// bound for generic runners.
pub trait Runner: Send + Sync + 'static {
    fn run(
        &self,
        env: &Envelope,
    ) -> impl std::future::Future<Output = Result<RespondArgs, AppError>> + Send;
}

/// Phase 1 stub: every request gets `200 {"stub": true}`.
#[derive(Clone, Copy, Default, Debug)]
pub struct StubRunner;

impl Runner for StubRunner {
    async fn run(&self, _env: &Envelope) -> Result<RespondArgs, AppError> {
        Ok(RespondArgs {
            status: 200,
            headers: BTreeMap::new(),
            body: Some(serde_json::json!({"stub": true})),
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[tokio::test]
    async fn stub_runner_always_responds_200_stub_true() {
        let env = crate::envelope::Envelope::from_parts(
            "req_1",
            "GET",
            "/anything",
            "",
            std::iter::empty::<(String, String)>(),
            &[],
            b"",
            "2026-12-09T00:00:00Z",
        );
        let args = StubRunner.run(&env).await.unwrap();
        assert_eq!(args.status, 200);
        assert_eq!(args.body, Some(serde_json::json!({"stub": true})));
    }
}
