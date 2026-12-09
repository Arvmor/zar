//! The JEV gate: classifies the envelope before any agent run.
//!
//! A reject returns 4xx immediately with no LLM call. Two implementations
//! dispatch through [`GateKind`] (an enum, no boxing):
//!
//! * [`StubGate`] — allow-all, or reject by a path-regex rule file
//!   (`JEV_RULES_PATH`, one regex per line, `#` comments allowed).
//! * [`ModelGate`] — a small, fast model through the provider client
//!   (Phase 2 supplies the client; until then it fails per `JEV_FAIL_MODE`).

use std::sync::Arc;

use regex::Regex;
use serde_json::json;

use crate::config::{JevConfig, JevMode, LlmConfig};
use crate::envelope::Envelope;
use crate::llm::openai::{OpenAiProvider, RetryPolicy};
use crate::llm::{ChatMessage, ChatRequest, ChatTool, Provider, ToolChoice};
use crate::prompt::{DEFAULT_JEV_PROMPT, verdict_tool};

/// The gate's decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    /// Reject with the gate's status (contract enum: 400, 403, 404, 429).
    Reject {
        status: u16,
        reason: Option<String>,
    },
}

/// Why the gate could not produce a verdict (timeout, provider error,
/// unparsable verdict). [`crate::httperr::AppError`] maps these per
/// `JEV_FAIL_MODE`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JevError {
    #[error("jev timed out after {millis}ms")]
    Timeout { millis: u64 },
    #[error("jev unavailable: {reason}")]
    Unavailable { reason: String },
}

/// The gate interface (PLAN.md Phase 1: trait + enum dispatch, no boxing).
///
/// RPITIT with an explicit `+ Send` bound (a plain `async fn` in trait would
/// hide auto traits, and the ingress handler awaits gate futures).
pub trait Gate: Send + Sync + 'static {
    fn check(
        &self,
        env: &Envelope,
    ) -> impl std::future::Future<Output = Result<Verdict, JevError>> + Send;
}

/// Enum dispatch over the two gate implementations.
#[derive(Clone)]
pub enum GateKind {
    Stub(Arc<StubGate>),
    Model(Arc<ModelGate>),
}

impl GateKind {
    /// Build the gate from config: stub rules load eagerly (bad regex is a
    /// startup failure, not a per-request one).
    pub fn from_config(jev: &JevConfig, llm: &LlmConfig) -> Result<Self, String> {
        match jev.mode {
            JevMode::Stub => Ok(GateKind::Stub(Arc::new(StubGate::new(
                jev.rules_path.as_deref(),
            )?))),
            JevMode::Model => Ok(GateKind::Model(Arc::new(ModelGate::new(jev, llm)?))),
        }
    }

    /// Classify an envelope, applying the configured timeout and fail mode.
    pub async fn check(&self, env: &Envelope) -> Result<Verdict, JevError> {
        match self {
            GateKind::Stub(g) => g.check_path(env),
            GateKind::Model(g) => g.check(env).await,
        }
    }
}

/// Allow-all or reject-by-rule-file. No LLM call, no I/O past startup.
#[derive(Debug)]
pub struct StubGate {
    rules: Vec<Rule>,
}

#[derive(Debug)]
struct Rule {
    regex: Regex,
    /// Status to reject with; the contract default is 404.
    status: u16,
}

impl StubGate {
    /// `rules_path: None` → allow-all. The rule file is one regex per line;
    /// an optional tab-separated status follows the pattern (`^/wp-.*\t403`).
    pub fn new(rules_path: Option<&std::path::Path>) -> Result<Self, String> {
        let mut rules = Vec::new();
        if let Some(path) = rules_path {
            let text = std::fs::read_to_string(path)
                .map_err(|e| format!("reading JEV rule file {path:?}: {e}"))?;
            for (line_no, line) in text.lines().enumerate() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let (pattern, status) = match line.split_once('\t') {
                    Some((p, s)) => (
                        p,
                        s.trim().parse::<u16>().map_err(|_| {
                            format!(
                                "JEV rule file {path:?} line {}: bad status {s:?}",
                                line_no + 1
                            )
                        })?,
                    ),
                    None => (line, 404u16),
                };
                let regex = Regex::new(pattern).map_err(|e| {
                    format!(
                        "JEV rule file {path:?} line {}: bad regex {pattern:?}: {e}",
                        line_no + 1
                    )
                })?;
                rules.push(Rule { regex, status });
            }
        }
        Ok(Self { rules })
    }

    /// Pure path classification (no I/O): the synchronous core of the stub.
    pub fn check_path(&self, env: &Envelope) -> Result<Verdict, JevError> {
        for rule in &self.rules {
            if rule.regex.is_match(&env.path) {
                return Ok(Verdict::Reject {
                    status: rule.status,
                    reason: None,
                });
            }
        }
        Ok(Verdict::Allow)
    }
}

impl Gate for StubGate {
    async fn check(&self, env: &Envelope) -> Result<Verdict, JevError> {
        self.check_path(env)
    }
}

/// JEV verdict output tokens. The verdict is a three-field object; this is
/// generous and not configurable (it is not part of the env contract).
const JEV_MAX_TOKENS: u64 = 256;

/// Model-backed gate: the same provider client as the agent, pointed at
/// `JEV_MODEL` with the `verdict` tool forced. Every failure mode maps to
/// [`JevError::Unavailable`], which the caller fails closed (503).
pub struct ModelGate {
    provider: Arc<OpenAiProvider>,
    system: String,
    verdict_tool: ChatTool,
}

impl ModelGate {
    /// `jev.model` is required in model mode (config validation enforces it);
    /// the JEV prompt comes from `JEV_PROMPT_PATH` or the built-in default.
    pub fn new(jev: &JevConfig, llm: &LlmConfig) -> Result<Self, String> {
        let model = jev
            .model
            .clone()
            .ok_or_else(|| "JEV_MODEL is required when JEV_MODE=model".to_string())?;
        let provider = OpenAiProvider::new(llm, RetryPolicy::default())
            .map_err(|e| format!("building the JEV provider: {e}"))?
            .with_model(model);
        let system = match &jev.prompt_path {
            Some(path) => std::fs::read_to_string(path)
                .map_err(|e| format!("reading JEV prompt {path:?}: {e}"))?,
            None => DEFAULT_JEV_PROMPT.to_string(),
        };
        Ok(Self {
            provider: Arc::new(provider),
            system,
            verdict_tool: verdict_tool(),
        })
    }

    async fn check_model(&self, env: &Envelope) -> Result<Verdict, JevError> {
        let request = ChatRequest {
            model: self.provider.model().to_string(),
            messages: vec![
                ChatMessage::system_text(self.system.clone()),
                ChatMessage::user_text(trimmed_envelope(env)),
            ],
            tools: vec![self.verdict_tool.clone()],
            tool_choice: ToolChoice::forced("verdict"),
            temperature: 0.0,
            max_tokens: JEV_MAX_TOKENS,
        };
        let response =
            self.provider
                .complete(request)
                .await
                .map_err(|e| JevError::Unavailable {
                    reason: e.to_string(),
                })?;

        let call = response
            .choices
            .first()
            .and_then(|c| c.message.tool_calls.as_ref())
            .and_then(|calls| calls.iter().find(|c| c.function.name == "verdict"))
            .ok_or_else(|| JevError::Unavailable {
                reason: "provider response carried no verdict tool call".to_string(),
            })?;

        let args: serde_json::Value =
            serde_json::from_str(&call.function.arguments).map_err(|e| JevError::Unavailable {
                reason: format!("verdict arguments did not parse: {e}"),
            })?;
        let allow = args
            .get("allow")
            .and_then(serde_json::Value::as_bool)
            .ok_or_else(|| JevError::Unavailable {
                reason: "verdict arguments missing 'allow'".to_string(),
            })?;

        Ok(if allow {
            Verdict::Allow
        } else {
            // The contract enum is [400, 403, 404, 429]; anything else
            // collapses to the default 404.
            let status = args
                .get("status")
                .and_then(serde_json::Value::as_u64)
                .map(|s| s as u16)
                .filter(|s| matches!(s, 400 | 403 | 404 | 429))
                .unwrap_or(404);
            let reason = args
                .get("reason")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            Verdict::Reject { status, reason }
        })
    }
}

impl Gate for ModelGate {
    async fn check(&self, env: &Envelope) -> Result<Verdict, JevError> {
        self.check_model(env).await
    }
}

/// The trimmed envelope the JEV model sees (PLAN.md §Contracts): method,
/// path, query, headers, and the first 2 KB of the body.
fn trimmed_envelope(env: &Envelope) -> String {
    let body = env
        .body
        .as_ref()
        .and_then(|b| serde_json::to_string(b).ok());
    let body = body.map(|text| {
        if text.len() <= 2048 {
            return text;
        }
        let mut end = 2048;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}…[truncated]", &text[..end])
    });
    json!({
        "method": env.method,
        "path": env.path,
        "query": env.query,
        "headers": env.headers,
        "body": body,
    })
    .to_string()
}

/// Apply the JEV timeout and fail-closed handling around a gate check.
/// Shared by the ingress handler and tests.
pub async fn check_with_timeout<F>(
    timeout: std::time::Duration,
    check: F,
) -> Result<Verdict, JevError>
where
    F: std::future::Future<Output = Result<Verdict, JevError>>,
{
    match tokio::time::timeout(timeout, check).await {
        Ok(result) => result,
        Err(_) => Err(JevError::Timeout {
            millis: timeout.as_millis() as u64,
        }),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn env_with_path(path: &str) -> Envelope {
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

    #[test]
    fn stub_gate_rules_reject_matching_paths() {
        let dir = std::env::temp_dir().join("jev-rules-test");
        std::fs::create_dir_all(&dir).unwrap();
        let rules = dir.join("rules.txt");
        std::fs::write(
            &rules,
            "# comment line\n^/wp-.*\n^/\\.env$\n^/\\.git/.*\t403\n",
        )
        .unwrap();

        let gate = StubGate::new(Some(&rules)).unwrap();
        assert_eq!(
            gate.check_path(&env_with_path("/wp-login.php")).unwrap(),
            Verdict::Reject {
                status: 404,
                reason: None
            }
        );
        assert_eq!(
            gate.check_path(&env_with_path("/.env")).unwrap(),
            Verdict::Reject {
                status: 404,
                reason: None
            }
        );
        assert_eq!(
            gate.check_path(&env_with_path("/.git/config")).unwrap(),
            Verdict::Reject {
                status: 403,
                reason: None
            }
        );
        assert_eq!(
            gate.check_path(&env_with_path("/orders")).unwrap(),
            Verdict::Allow
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stub_gate_without_rules_allows_all() {
        let gate = StubGate::new(None).unwrap();
        assert_eq!(
            gate.check_path(&env_with_path("/anything")).unwrap(),
            Verdict::Allow
        );
    }

    #[test]
    fn bad_regex_is_a_startup_failure() {
        let dir = std::env::temp_dir().join("jev-rules-bad");
        std::fs::create_dir_all(&dir).unwrap();
        let rules = dir.join("rules.txt");
        std::fs::write(&rules, "^/unclosed(").unwrap();
        let err = StubGate::new(Some(&rules)).unwrap_err();
        assert!(err.contains("bad regex"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn timeout_maps_to_jev_error() {
        let err = check_with_timeout(std::time::Duration::from_millis(10), async {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            Ok(Verdict::Allow)
        })
        .await
        .unwrap_err();
        assert!(matches!(err, JevError::Timeout { .. }), "{err:?}");
    }
}
