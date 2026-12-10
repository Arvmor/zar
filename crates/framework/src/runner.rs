//! The agent loop (PLAN.md Phase 2): drive a [`Provider`] until the model
//! calls `respond`, executing MCP tool calls concurrently in between.
//!
//! Determinism knobs, all from config: `temperature: 0`, `tool_choice:
//! "required"`, step/token budgets, a whole-run deadline, per-tool timeout and
//! tool-result truncation. Every exit path is a contract error code:
//!
//! * `respond` parsed and valid → the response.
//! * `respond` invalid → sent back to the model once, then 502.
//! * Text-only turn → one nudge, then 502.
//! * Step or token budget → 500 `agent_budget_exceeded`.
//! * `RUN_DEADLINE_S` → 504 `agent_deadline_exceeded`.
//! * Provider failure after retries → 503 `llm_unavailable`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::agent::Runner;
use crate::config::Budgets;
use crate::envelope::Envelope;
use crate::httperr::AppError;
use crate::llm::{ChatMessage, ChatRequest, Provider, ToolCall, ToolChoice};
use crate::prompt::Prompt;
use crate::respond::{self, RespondArgs};

/// Executes one MCP tool call. Phase 3 supplies the real executor behind this
/// trait; Phase 2 ships [`EmptyExecutor`].
///
/// Implementations must not panic: a panicking executor aborts the run with
/// 500 (the `JoinSet` task is gone, and with it the call-id bookkeeping).
///
/// RPITIT with an explicit `+ Send` bound, same reason as [`Runner`].
pub trait ToolExecutor: Send + Sync + 'static {
    fn call(
        &self,
        name: &str,
        arguments: &Value,
    ) -> impl std::future::Future<Output = Result<Value, String>> + Send;

    /// Does invoking `name` change state? PLAN.md Phase 4: a tool whose MCP
    /// annotations do not say `readOnlyHint: true` counts as a write; the
    /// default answer is therefore "yes" for real executors and "no" for the
    /// empty one (no tools connected → nothing was written).
    fn is_write(&self, name: &str) -> bool;
}

/// Phase 2 placeholder: no MCP servers are connected yet, so every tool call
/// comes back as an error result the model can read and route around.
#[derive(Clone, Copy, Default, Debug)]
pub struct EmptyExecutor;

impl ToolExecutor for EmptyExecutor {
    async fn call(&self, name: &str, _arguments: &Value) -> Result<Value, String> {
        Err(format!(
            "tool {name:?} is not connected (MCP servers land in Phase 3)"
        ))
    }

    fn is_write(&self, _name: &str) -> bool {
        false
    }
}

/// One tool call's accounting, kept for the run record.
#[derive(Debug, Clone)]
pub struct ToolCallRecord {
    pub name: String,
    pub duration: Duration,
    pub ok: bool,
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunOutcome {
    /// The model called `respond` with a valid payload.
    Responded { status: u16 },
    /// The run ended on a contract error code.
    Failed { code: &'static str },
}

impl std::fmt::Display for RunOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Responded { status } => write!(f, "responded:{status}"),
            Self::Failed { code } => write!(f, "failed:{code}"),
        }
    }
}

/// Per-run accounting (PLAN.md Phase 2 `RunRecord`; Phase 5 formalizes it
/// into the structured `run` event).
#[derive(Debug, Clone)]
pub struct RunRecord {
    pub request_id: String,
    pub model: String,
    pub steps: u32,
    pub tool_calls: Vec<ToolCallRecord>,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub tokens_cached: u64,
    pub elapsed: Duration,
    pub outcome: RunOutcome,
    /// Did the run change state? Always `false` until Phase 4 tracks writes
    /// from MCP tool annotations.
    pub wrote: bool,
}

/// The agent loop.
pub struct AgentRunner<P: Provider, E: ToolExecutor> {
    provider: Arc<P>,
    prompt: Arc<Prompt>,
    executor: Arc<E>,
    budgets: Budgets,
    tool_choice: ToolChoice,
}

impl<P: Provider, E: ToolExecutor> AgentRunner<P, E> {
    pub fn new(
        provider: Arc<P>,
        prompt: Arc<Prompt>,
        executor: Arc<E>,
        budgets: Budgets,
        tool_choice: ToolChoice,
    ) -> Self {
        Self {
            provider,
            prompt,
            executor,
            budgets,
            tool_choice,
        }
    }

    /// The budgets this runner enforces (tests and Phase 5 read these).
    pub fn budgets(&self) -> &Budgets {
        &self.budgets
    }
}

impl<P: Provider, E: ToolExecutor> Runner for AgentRunner<P, E> {
    async fn run(&self, env: &Envelope, wrote: Arc<AtomicBool>) -> Result<RespondArgs, AppError> {
        match tokio::time::timeout(self.budgets.run_deadline, self.run_inner(env, wrote)).await {
            Ok(result) => result,
            Err(_) => {
                // The run record lives inside `run_inner` and is lost with the
                // cancelled future; Phase 5 will lift it out.
                tracing::warn!(
                    request_id = %env.request_id,
                    deadline = ?self.budgets.run_deadline,
                    "run deadline exceeded"
                );
                Err(AppError::AgentDeadlineExceeded {
                    request_id: env.request_id.clone(),
                })
            }
        }
    }
}

/// The text-only nudge, sent exactly once before failing the run.
const NUDGE: &str = "You produced a text-only turn. Text never reaches the client: \
finish the run by calling the `respond` tool exactly once, with the complete HTTP \
response (status, headers, body).";

impl<P: Provider, E: ToolExecutor> AgentRunner<P, E> {
    async fn run_inner(
        &self,
        env: &Envelope,
        wrote: Arc<AtomicBool>,
    ) -> Result<RespondArgs, AppError> {
        let started = Instant::now();
        let mut record = RunRecord {
            request_id: env.request_id.clone(),
            model: self.provider.model().to_string(),
            steps: 0,
            tool_calls: Vec::new(),
            tokens_in: 0,
            tokens_out: 0,
            tokens_cached: 0,
            elapsed: Duration::ZERO,
            outcome: RunOutcome::Failed {
                code: "internal_error",
            },
            wrote: false,
        };

        let envelope_json = env.to_json_string().map_err(|e| {
            tracing::error!(error = %e, "envelope serialization failed");
            AppError::Internal {
                request_id: env.request_id.clone(),
            }
        })?;
        let mut messages = self.prompt.initial_messages(&envelope_json);

        let mut tokens_total = 0u64;
        let mut invalid_responds = 0u32;
        let mut nudged = false;

        loop {
            // Step budget: checked before the call, so `max_steps` is the
            // number of provider calls a run may make.
            if record.steps >= self.budgets.max_steps {
                return Err(self.fail(&mut record, started, "agent_budget_exceeded"));
            }
            record.steps += 1;

            let request = ChatRequest {
                model: self.provider.model().to_string(),
                messages: messages.clone(),
                tools: self.prompt.tools().to_vec(),
                tool_choice: self.tool_choice.clone(),
                temperature: 0.0,
                max_tokens: self.budgets.max_tokens,
            };

            let response = match self.provider.complete(request).await {
                Ok(response) => response,
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        request_id = %env.request_id,
                        "llm provider failed after retries"
                    );
                    return Err(self.fail(&mut record, started, "llm_unavailable"));
                }
            };

            if let Some(usage) = &response.usage {
                record.tokens_in += usage.tokens_in();
                record.tokens_out += usage.tokens_out();
                record.tokens_cached += usage.tokens_cached();
                tokens_total += usage.tokens_total();
            }
            if tokens_total > self.budgets.max_tokens {
                return Err(self.fail(&mut record, started, "agent_budget_exceeded"));
            }

            let Some(choice) = response.choices.first() else {
                tracing::warn!(
                    request_id = %env.request_id,
                    "provider returned no choices"
                );
                return Err(self.fail(&mut record, started, "llm_unavailable"));
            };

            let tool_calls: Vec<ToolCall> = choice.message.tool_calls.clone().unwrap_or_default();
            if tool_calls.is_empty() {
                // Text-only turn: nudge once, then fail.
                if !nudged {
                    nudged = true;
                    messages.push(ChatMessage {
                        role: crate::llm::Role::Assistant,
                        content: choice.message.content.clone(),
                        tool_calls: None,
                        tool_call_id: None,
                    });
                    messages.push(ChatMessage::user_text(NUDGE));
                    continue;
                }
                return Err(self.fail(&mut record, started, "invalid_agent_response"));
            }

            // Echo the assistant turn (with its tool calls) into the
            // conversation before the tool results.
            messages.push(ChatMessage {
                role: crate::llm::Role::Assistant,
                content: choice.message.content.clone(),
                tool_calls: Some(tool_calls.clone()),
                tool_call_id: None,
            });

            // Non-`respond` calls run concurrently; `respond` ends the run.
            let others: Vec<ToolCall> = tool_calls
                .iter()
                .filter(|c| c.function.name != "respond")
                .cloned()
                .collect();
            if !others.is_empty() {
                match self.run_tool_calls(&others, &mut record, &wrote).await {
                    Ok(results) => messages.extend(results),
                    Err(code) => return Err(self.fail(&mut record, started, code)),
                }
            }

            if let Some(respond_call) = tool_calls.iter().find(|c| c.function.name == "respond") {
                if tool_calls
                    .iter()
                    .filter(|c| c.function.name == "respond")
                    .count()
                    > 1
                {
                    tracing::warn!(request_id = %env.request_id, "model called respond more than once; using the first");
                }
                match respond::parse_arguments(&respond_call.function.arguments) {
                    Ok(args) => {
                        record.outcome = RunOutcome::Responded {
                            status: args.status as u16,
                        };
                        self.log_record(&record, started);
                        return Ok(args);
                    }
                    Err(problem) => {
                        invalid_responds += 1;
                        if invalid_responds >= 2 {
                            tracing::warn!(
                                request_id = %env.request_id,
                                "invalid respond payload, second failure ends the run"
                            );
                            return Err(self.fail(&mut record, started, "invalid_agent_response"));
                        }
                        // The one correction: the validation problem goes back
                        // to the model as this call's tool result.
                        messages.push(ChatMessage::tool_result(
                            respond_call.id.clone(),
                            json!({"error": problem}).to_string(),
                        ));
                    }
                }
            }
            // No `respond` in the turn: the tool results above are the next
            // context; loop for the following model turn.
        }
    }
}

impl<P: Provider, E: ToolExecutor> AgentRunner<P, E> {
    /// Execute the non-`respond` calls of one turn concurrently, each under
    /// `tool_timeout`, and return the tool-result messages to append.
    /// `Err(code)` means the run must end (executor panic → 500).
    async fn run_tool_calls(
        &self,
        calls: &[ToolCall],
        record: &mut RunRecord,
        wrote: &AtomicBool,
    ) -> Result<Vec<ChatMessage>, &'static str> {
        let mut set = tokio::task::JoinSet::new();
        for call in calls {
            let executor = Arc::clone(&self.executor);
            let id = call.id.clone();
            let name = call.function.name.clone();
            let arguments = call.function.arguments.clone();
            let timeout = self.budgets.tool_timeout;
            // PLAN.md Phase 4: a tool whose annotations do not say
            // `readOnlyHint: true` marks the run as having written — even if
            // the call itself later fails (the write may have landed).
            if executor.is_write(&name) {
                wrote.store(true, Ordering::Relaxed);
                record.wrote = true;
            }
            set.spawn(async move {
                let started = Instant::now();
                let parsed: Value = serde_json::from_str(&arguments).unwrap_or_else(|_| json!({}));
                let result = tokio::time::timeout(timeout, executor.call(&name, &parsed)).await;
                let (ok, content) = match result {
                    Ok(Ok(value)) => (
                        true,
                        serde_json::to_string(&value).unwrap_or_else(|_| "null".to_string()),
                    ),
                    Ok(Err(problem)) => (false, json!({"error": problem}).to_string()),
                    Err(_) => (
                        false,
                        json!({"error": format!("tool timed out after {}s", timeout.as_secs())})
                            .to_string(),
                    ),
                };
                (id, name, ok, content, started.elapsed())
            });
        }

        let mut out = Vec::with_capacity(calls.len());
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok((id, name, ok, content, duration)) => {
                    record
                        .tool_calls
                        .push(ToolCallRecord { name, duration, ok });
                    let content = truncate_text(&content, self.budgets.max_tool_result_bytes);
                    out.push(ChatMessage::tool_result(id, content));
                }
                Err(join_err) => {
                    // A panicking executor is a framework bug; the run cannot
                    // answer the outstanding tool calls, so it ends 500.
                    tracing::error!(
                        error = %join_err,
                        "tool task panicked; ending the run"
                    );
                    return Err("internal_error");
                }
            }
        }
        Ok(out)
    }

    /// Record the failure, log the run record, return the contract error.
    fn fail(&self, record: &mut RunRecord, started: Instant, code: &'static str) -> AppError {
        record.outcome = RunOutcome::Failed { code };
        self.log_record(record, started);
        let request_id = record.request_id.clone();
        match code {
            "agent_budget_exceeded" => AppError::AgentBudgetExceeded { request_id },
            "agent_deadline_exceeded" => AppError::AgentDeadlineExceeded { request_id },
            "llm_unavailable" => AppError::LlmUnavailable { request_id },
            "invalid_agent_response" => AppError::InvalidAgentResponse { request_id },
            // Unknown codes are framework bugs; 500 is the honest answer.
            _ => AppError::Internal { request_id },
        }
    }

    /// The Phase 2 stand-in for the structured `run` event (Phase 5 makes it
    /// one JSON line with redaction and cost).
    fn log_record(&self, record: &RunRecord, started: Instant) {
        let elapsed = started.elapsed();
        tracing::info!(
            target: "agent_backend::run",
            request_id = %record.request_id,
            model = %record.model,
            steps = record.steps,
            tool_calls = record.tool_calls.len(),
            tool_call_names = %record.tool_calls.iter().map(|t| t.name.as_str()).collect::<Vec<_>>().join(","),
            tool_call_outcomes = %record.tool_calls.iter().map(|t| format!("{}:{}", t.name, t.ok)).collect::<Vec<_>>().join(","),
            wrote = record.wrote,
            tokens_in = record.tokens_in,
            tokens_out = record.tokens_out,
            tokens_cached = record.tokens_cached,
            elapsed_ms = elapsed.as_millis() as u64,
            outcome = %record.outcome,
            "run record"
        );
    }
}

/// Truncate a tool result to `max` bytes, at a char boundary, with a marker.
fn truncate_text(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…[truncated]", &s[..end])
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn truncate_respects_char_boundaries() {
        assert_eq!(truncate_text("hello", 100), "hello");
        let t = truncate_text("aäb€dc", 4);
        assert!(t.starts_with("aäb") && t.ends_with("…[truncated]"), "{t}");
        assert_eq!(truncate_text("x", 0), "…[truncated]");
    }
}
