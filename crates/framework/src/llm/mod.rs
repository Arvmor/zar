//! The LLM layer: wire types for the OpenAI chat-completions API and the
//! [`Provider`] trait every agent loop talks to.
//!
//! [`openai::OpenAiProvider`] is the production implementation (OpenRouter by
//! default). Tests and the JEV gate use it directly; the runner never sees
//! reqwest, only [`Provider`].

pub mod openai;

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Message role. The OpenAI API accepts these four for chat completions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

/// Message content: a plain string, or Anthropic-style content blocks.
///
/// Blocks exist only for prompt caching (`cache_control` on the system
/// message); everything else stays [`MessageContent::Text`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MessageContent {
    Text(String),
    Blocks(Vec<ContentBlock>),
}

/// One content block of a [`MessageContent::Blocks`] list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContentBlock {
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
    /// Anthropic prompt-caching marker; `None` for non-Anthropic models.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControl>,
}

/// Anthropic `cache_control` marker (OpenRouter passes it through to
/// Anthropic-compatible providers).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheControl {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl: Option<String>,
}

impl CacheControl {
    /// The default (`"ephemeral"`, 5-minute TTL on Anthropic's side).
    pub fn ephemeral() -> Self {
        Self {
            kind: "ephemeral".to_string(),
            ttl: None,
        }
    }
}

/// A function call as carried by requests and responses (the same shape on
/// both sides of the wire: `{"id", "type", "function": {"name", "arguments"}}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    /// Wire `type`, always `"function"`. It must be present when the call is
    /// echoed back in the assistant turn: OpenRouter drops untyped tool calls,
    /// and Anthropic then rejects the conversation as assistant prefill.
    #[serde(
        rename = "type",
        default = "default_call_kind",
        skip_serializing_if = "Option::is_none"
    )]
    pub kind: Option<String>,
    pub function: FunctionCall,
}

fn default_call_kind() -> Option<String> {
    Some("function".to_string())
}

/// The call itself. `arguments` is the raw JSON string the model produced.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunctionCall {
    pub name: String,
    pub arguments: String,
}

/// A tool definition sent with a request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatTool {
    #[serde(rename = "type", default = "default_tool_kind")]
    pub kind: String,
    pub function: FunctionSpec,
}

fn default_tool_kind() -> String {
    "function".to_string()
}

/// A tool's function schema.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunctionSpec {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// JSON Schema for the arguments.
    pub parameters: serde_json::Value,
}

impl ChatTool {
    /// A `type: "function"` tool.
    pub fn function(
        name: impl Into<String>,
        description: impl Into<String>,
        parameters: serde_json::Value,
    ) -> Self {
        Self {
            kind: "function".to_string(),
            function: FunctionSpec {
                name: name.into(),
                description: Some(description.into()),
                parameters,
            },
        }
    }
}

/// `tool_choice`. Serializes to the exact wire shapes: `"required"`,
/// `"auto"`, `"none"`, or `{"type":"function","function":{"name":...}}`.
///
/// The manual [`Serialize`] impl is deliberate: `#[serde(untagged)]` does
/// not apply `rename` to unit variants (they serialize as `null`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolChoice {
    Auto,
    Required,
    None,
    Forced(ForcedToolChoice),
}

impl Serialize for ToolChoice {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Auto => serializer.serialize_str("auto"),
            Self::Required => serializer.serialize_str("required"),
            Self::None => serializer.serialize_str("none"),
            Self::Forced(forced) => {
                use serde::ser::SerializeStruct;
                let mut st = serializer.serialize_struct("ToolChoice", 2)?;
                st.serialize_field("type", &forced.kind)?;
                st.serialize_field("function", &forced.function)?;
                st.end()
            }
        }
    }
}

/// The `{"type":"function","function":{"name":...}}` tool_choice form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ForcedToolChoice {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub function: ForcedFunction,
}

/// The function selector of [`ForcedToolChoice`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ForcedFunction {
    pub name: String,
}

impl ToolChoice {
    /// Force one tool by name.
    pub fn forced(name: impl Into<String>) -> Self {
        Self::Forced(ForcedToolChoice {
            kind: "function",
            function: ForcedFunction { name: name.into() },
        })
    }
}

impl ChatMessage {
    /// A system message with plain-string content.
    pub fn system_text(text: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: Some(MessageContent::Text(text.into())),
            tool_calls: None,
            tool_call_id: None,
        }
    }

    /// A user message with plain-string content.
    pub fn user_text(text: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: Some(MessageContent::Text(text.into())),
            tool_calls: None,
            tool_call_id: None,
        }
    }

    /// A tool-result message echoing the call's `tool_call_id`.
    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: Role::Tool,
            content: Some(MessageContent::Text(content.into())),
            tool_calls: None,
            tool_call_id: Some(tool_call_id.into()),
        }
    }

    /// An assistant message with text content only.
    pub fn assistant_text(text: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: Some(MessageContent::Text(text.into())),
            tool_calls: None,
            tool_call_id: None,
        }
    }
}

/// One chat message, on the wire and in the conversation we accumulate.
///
/// Both [`Serialize`] and [`Deserialize`]: the runner echoes assistant
/// messages (with their `tool_calls`) straight back into the next request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: Role,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<MessageContent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

/// A chat-completions request.
#[derive(Debug, Clone, Serialize)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ChatTool>,
    pub tool_choice: ToolChoice,
    pub temperature: f64,
    pub max_tokens: u64,
}

/// A chat-completions response (the fields the framework reads).
#[derive(Debug, Clone, Deserialize)]
pub struct ChatResponse {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub choices: Vec<Choice>,
    #[serde(default)]
    pub usage: Option<Usage>,
}

/// One completion choice.
#[derive(Debug, Clone, Deserialize)]
pub struct Choice {
    /// Required: providers always answer with a message per choice.
    pub message: ChatMessage,
    #[serde(default)]
    pub finish_reason: Option<String>,
}

/// Token accounting. Every field is optional: mock and proxy servers vary.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub prompt_tokens: Option<u64>,
    #[serde(default)]
    pub completion_tokens: Option<u64>,
    #[serde(default)]
    pub total_tokens: Option<u64>,
    #[serde(default)]
    pub prompt_tokens_details: Option<UsageDetails>,
    /// Provider-supplied cost in USD (OpenRouter sends this on some routes).
    /// When present it wins over the config price table (PLAN.md Phase 5).
    #[serde(default)]
    pub cost: Option<f64>,
}

/// Prompt-token breakdown (cache hits land here on Anthropic via OpenRouter).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UsageDetails {
    #[serde(default)]
    pub cached_tokens: Option<u64>,
}

impl Usage {
    /// Prompt tokens consumed (0 when the provider omits them).
    pub fn tokens_in(&self) -> u64 {
        self.prompt_tokens.unwrap_or(0)
    }
    /// Completion tokens consumed.
    pub fn tokens_out(&self) -> u64 {
        self.completion_tokens.unwrap_or(0)
    }
    /// Prompt tokens served from cache.
    pub fn tokens_cached(&self) -> u64 {
        self.prompt_tokens_details
            .as_ref()
            .and_then(|d| d.cached_tokens)
            .unwrap_or(0)
    }
    /// Total tokens consumed.
    pub fn tokens_total(&self) -> u64 {
        self.tokens_in() + self.tokens_out()
    }
}

/// What can go wrong talking to a provider.
#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    /// The provider answered with a non-success status.
    #[error("llm provider returned HTTP {status}: {body}")]
    HttpStatus {
        status: u16,
        body: String,
        retry_after: Option<Duration>,
    },
    /// The request timed out at the transport level.
    #[error("llm provider request timed out")]
    Timeout,
    /// Connection-level failure (DNS, refused, reset, TLS). The field is not
    /// named `source`: thiserror 2 treats that name as the error source chain.
    #[error("llm provider transport error: {reason}")]
    Transport { reason: String },
    /// The provider answered, but the body did not parse.
    #[error("llm provider response did not parse: {reason}")]
    BadResponse { reason: String },
}

impl LlmError {
    /// Should the client retry this? Per PLAN.md: 429, 5xx and timeouts are
    /// transient; transport failures are retried too (they are almost always
    /// transient). Everything else (400, 401, parse errors) fails the run.
    pub fn retryable(&self) -> bool {
        match self {
            Self::HttpStatus { status, .. } => *status == 429 || *status >= 500,
            Self::Timeout | Self::Transport { .. } => true,
            Self::BadResponse { .. } => false,
        }
    }
}

/// The provider interface every agent loop talks to.
///
/// RPITIT with an explicit `+ Send` bound: a plain `async fn` in trait would
/// hide that, and the ingress handler awaits provider futures.
pub trait Provider: Send + Sync + 'static {
    /// The model slug this provider calls (e.g. `anthropic/claude-opus-5.5`).
    fn model(&self) -> &str;

    /// One chat-completions call. Implementations own retries and fallback.
    fn complete(
        &self,
        req: ChatRequest,
    ) -> impl std::future::Future<Output = Result<ChatResponse, LlmError>> + Send;
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn echoed_tool_calls_carry_type_function() {
        for wire in [
            r#"{"id": "toolu_1", "type": "function", "function": {"name": "f", "arguments": "{}"}}"#,
            r#"{"id": "toolu_1", "function": {"name": "f", "arguments": "{}"}}"#,
        ] {
            let call: ToolCall = serde_json::from_str(wire).unwrap();
            assert_eq!(call.kind.as_deref(), Some("function"));
            let echoed = serde_json::to_value(&call).unwrap();
            assert_eq!(echoed["type"], "function", "{echoed}");
            assert!(echoed.get("kind").is_none(), "{echoed}");
        }
    }
}
