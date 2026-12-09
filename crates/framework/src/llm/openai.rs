//! The OpenAI-compatible chat-completions client (OpenRouter by default).
//!
//! One shared `reqwest::Client` (connection pool) per provider; retries on
//! 429/5xx/timeouts with exponential backoff + jitter, honouring
//! `Retry-After`; after the attempts are exhausted, one single attempt with
//! [`LlmConfig::fallback_model`] when configured. Non-retryable statuses
//! (400, 401, ...) fail the run immediately — retrying those wastes quota.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::config::LlmConfig;

use super::{ChatRequest, ChatResponse, LlmError, Provider};

/// Retry shape for transient provider failures (PLAN.md Phase 2: ≤4 attempts).
#[derive(Debug, Clone)]
pub struct RetryPolicy {
    /// Total attempts per request, including the first one.
    pub max_attempts: u32,
    /// Backoff before the first retry; doubles per attempt, capped at
    /// `max_delay`, jittered to [`base/2`, `base`].
    pub initial_delay: Duration,
    /// Ceiling for the exponential backoff.
    pub max_delay: Duration,
    /// Ceiling applied to a server-provided `Retry-After` (a hostile or
    /// misconfigured server cannot park a run longer than this).
    pub max_retry_after: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 4,
            initial_delay: Duration::from_millis(250),
            max_delay: Duration::from_secs(10),
            max_retry_after: Duration::from_secs(120),
        }
    }
}

/// The production [`Provider`]: OpenAI-compatible `/chat/completions`.
pub struct OpenAiProvider {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
    model: String,
    fallback_model: Option<String>,
    retry: RetryPolicy,
}

impl OpenAiProvider {
    /// Build from config. The shared client is created once.
    pub fn new(llm: &LlmConfig, retry: RetryPolicy) -> Result<Self, LlmError> {
        let client = reqwest::Client::builder()
            .build()
            .map_err(|e| LlmError::Transport {
                reason: format!("building HTTP client: {e}"),
            })?;
        Ok(Self {
            client,
            base_url: llm.base_url.trim_end_matches('/').to_string(),
            api_key: llm.api_key.clone(),
            model: llm.model.clone(),
            fallback_model: llm.fallback_model.clone(),
            retry,
        })
    }

    /// Override the model slug (the JEV gate reuses this type).
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
    }

    /// Per-request total timeout on the shared client. Production leaves this
    /// unset — `RUN_DEADLINE_S` bounds the run — but timeouts are a retry
    /// trigger (PLAN.md Phase 2), so tests pin one.
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        if let Ok(client) = reqwest::Client::builder().timeout(timeout).build() {
            self.client = client;
        }
        self
    }

    /// The configured fallback model, if any.
    pub fn fallback_model(&self) -> Option<&str> {
        self.fallback_model.as_deref()
    }

    /// Attempts with retries, then the one-shot fallback attempt.
    async fn send(&self, req: &ChatRequest) -> Result<ChatResponse, LlmError> {
        match self.send_with_retries(req).await {
            Ok(resp) => Ok(resp),
            Err(err) if err.retryable() => {
                let Some(fallback) = self.fallback_model.clone() else {
                    return Err(err);
                };
                tracing::warn!(
                    error = %err,
                    model = %fallback,
                    "primary model exhausted retries; trying the fallback model once"
                );
                let mut req = req.clone();
                req.model = fallback;
                match self.post(&req).await {
                    Ok(resp) => Ok(resp),
                    Err(fallback_err) => {
                        tracing::warn!(error = %fallback_err, "fallback model attempt failed too");
                        // Report the primary error: it is the one the retries
                        // were spent on.
                        Err(err)
                    }
                }
            }
            // Non-retryable (400, 401, unparsable): fail now, no fallback.
            Err(err) => Err(err),
        }
    }

    /// The retry loop: at most `retry.max_attempts` attempts, backoff +
    /// jitter between them, `Retry-After` honoured (capped).
    async fn send_with_retries(&self, req: &ChatRequest) -> Result<ChatResponse, LlmError> {
        let mut last: Option<LlmError> = None;
        for attempt in 0..self.retry.max_attempts {
            if attempt > 0 {
                let delay = self.delay_before(attempt, last.as_ref());
                tracing::debug!(
                    attempt,
                    delay_ms = delay.as_millis() as u64,
                    "retrying llm request"
                );
                tokio::time::sleep(delay).await;
            }
            match self.post(req).await {
                Ok(resp) => return Ok(resp),
                Err(err) if err.retryable() => last = Some(err),
                Err(err) => return Err(err),
            }
        }
        Err(last.unwrap_or_else(|| LlmError::BadResponse {
            reason: "no provider attempt was made".to_string(),
        }))
    }

    /// How long to wait before retry number `attempt` (1-based).
    fn delay_before(&self, attempt: u32, last: Option<&LlmError>) -> Duration {
        if let Some(LlmError::HttpStatus {
            retry_after: Some(ra),
            ..
        }) = last
        {
            return (*ra).min(self.retry.max_retry_after);
        }
        let exp = self
            .retry
            .initial_delay
            .saturating_mul(2u32.saturating_pow(attempt - 1))
            .min(self.retry.max_delay);
        jitter_down(exp)
    }

    /// One POST to `/chat/completions`, no retries.
    async fn post(&self, req: &ChatRequest) -> Result<ChatResponse, LlmError> {
        let url = format!("{}/chat/completions", self.base_url);
        let body = serde_json::to_vec(req).map_err(|e| LlmError::BadResponse {
            reason: format!("request serialization failed: {e}"),
        })?;

        let response = self
            .client
            .post(&url)
            .bearer_auth(&self.api_key)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    LlmError::Timeout
                } else {
                    LlmError::Transport {
                        reason: e.to_string(),
                    }
                }
            })?;

        let status = response.status().as_u16();
        let retry_after = parse_retry_after(response.headers().get(reqwest::header::RETRY_AFTER));

        if (200..300).contains(&status) {
            let text = response.text().await.map_err(|e| LlmError::Transport {
                reason: format!("reading response body: {e}"),
            })?;
            serde_json::from_str(&text).map_err(|e| LlmError::BadResponse {
                reason: format!("{e}: {}", truncate(&text, 300)),
            })
        } else {
            // Best-effort body capture for the error message; the body itself
            // is never logged raw at info level.
            let text = response.text().await.unwrap_or_default();
            Err(LlmError::HttpStatus {
                status,
                body: truncate(&text, 512),
                retry_after,
            })
        }
    }
}

impl Provider for OpenAiProvider {
    fn model(&self) -> &str {
        &self.model
    }

    async fn complete(&self, req: ChatRequest) -> Result<ChatResponse, LlmError> {
        self.send(&req).await
    }
}

/// Parse a `Retry-After` header: integer seconds (the common form).
/// HTTP-date form is ignored — backoff covers it.
fn parse_retry_after(value: Option<&reqwest::header::HeaderValue>) -> Option<Duration> {
    let value = value?;
    let text = value.to_str().ok()?;
    text.trim().parse::<u64>().ok().map(Duration::from_secs)
}

/// Jitter a delay down to `[base/2, base]` without a RNG crate: the low
/// bits of the current nanosecond clock are enough decorrelation for
/// per-process retries.
fn jitter_down(base: Duration) -> Duration {
    let span = base.as_nanos() as u64;
    if span <= 1 {
        return Duration::ZERO;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let half = span / 2;
    Duration::from_nanos(half + nanos % (half + 1))
}

/// Truncate a string for error messages, at a char boundary.
fn truncate(s: &str, max: usize) -> String {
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
    fn retryable_classification() {
        assert!(
            LlmError::HttpStatus {
                status: 429,
                body: String::new(),
                retry_after: None
            }
            .retryable()
        );
        assert!(
            LlmError::HttpStatus {
                status: 503,
                body: String::new(),
                retry_after: None
            }
            .retryable()
        );
        assert!(LlmError::Timeout.retryable());
        assert!(
            LlmError::Transport {
                reason: "refused".into()
            }
            .retryable()
        );
        assert!(
            !LlmError::HttpStatus {
                status: 400,
                body: String::new(),
                retry_after: None
            }
            .retryable()
        );
        assert!(!LlmError::BadResponse { reason: "x".into() }.retryable());
    }

    #[test]
    fn retry_after_parses_seconds_only() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(reqwest::header::RETRY_AFTER, "3".parse().unwrap());
        assert_eq!(
            parse_retry_after(headers.get(reqwest::header::RETRY_AFTER)),
            Some(Duration::from_secs(3))
        );
        headers.insert(
            reqwest::header::RETRY_AFTER,
            "Wed, 21 Oct 2015 07:28:00 GMT".parse().unwrap(),
        );
        assert_eq!(
            parse_retry_after(headers.get(reqwest::header::RETRY_AFTER)),
            None
        );
    }

    #[test]
    fn jitter_stays_in_range() {
        let base = Duration::from_millis(100);
        for _ in 0..32 {
            let d = jitter_down(base);
            assert!(d >= Duration::from_millis(50) && d <= base, "{d:?}");
        }
        assert_eq!(jitter_down(Duration::ZERO), Duration::ZERO);
    }

    #[test]
    fn truncate_respects_char_boundaries() {
        let s = "aäb€dc";
        let t = truncate(s, 4);
        assert!(t.starts_with("aäb") && t.ends_with("…[truncated]"), "{t}");
        assert_eq!(truncate("short", 10), "short");
    }
}
