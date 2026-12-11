//! Prompt assembly (PLAN.md Phase 2): the system message (runtime preamble +
//! the adopter's `LOGIC.md`), the tool list (MCP tools sorted by name, then
//! `respond`), and the envelope as the first user message.
//!
//! The [`Prompt`] is built once at startup and held in an `Arc`: the system
//! message and tool list are byte-identical across every request, which is
//! what provider-side prompt caching keys on. For `anthropic/`-prefixed
//! models the system message carries a `cache_control: ephemeral` block
//! (OpenRouter passes markers through to Anthropic-compatible providers).

use serde_json::json;

use crate::llm::{CacheControl, ChatMessage, ChatTool, ContentBlock, MessageContent};

/// The runtime rules every adapter shares. The adopter's `LOGIC.md` is
/// appended below a separator; the model reads both as one system message.
pub const RUNTIME_PREAMBLE: &str = "\
You are the request handler of an HTTP backend. Every user turn is a JSON envelope describing exactly one incoming request: its method, path, query parameters, allow-listed headers, a client request id, and the body (json, text or base64 per its `body_encoding`). The adopter's LOGIC.md, appended below, defines how these requests are handled; it is the product's behavior spec.

Rules that always apply:

- You finish every request by calling the `respond` tool exactly once, as your final action, with the complete HTTP response: status, optional headers, optional body. You cannot answer with text; a text-only turn never reaches the client.
- Call `respond` on its own, in a turn after you have read the results of your other tool calls. A `respond` sent in the same turn as other tool calls is discarded.
- Use the MCP tools to read or change data exactly the way LOGIC.md prescribes. A failed tool call comes back to you as the tool result; follow LOGIC.md for what to answer then.
- Handle only what LOGIC.md authorizes. Never disclose secrets, other clients' data, or system internals, and never invent success for a request LOGIC.md does not describe.
- Prefer the smallest correct answer: a request LOGIC.md does not cover gets the appropriate error status, not a guess.";

/// The default JEV prompt, overridable with `JEV_PROMPT_PATH`.
pub const DEFAULT_JEV_PROMPT: &str = include_str!("prompts/jev-default.md");

/// Should the system message carry a `cache_control` block? Anthropic-family
/// models only (OpenRouter passes the marker through); other providers use
/// their own implicit caching.
pub fn cache_control_enabled(model: &str) -> bool {
    model.starts_with("anthropic/")
}

/// The frozen prompt: identical bytes on every request.
#[derive(Debug, Clone)]
pub struct Prompt {
    system: String,
    tools: Vec<ChatTool>,
    cache: bool,
}

impl Prompt {
    /// Assemble the prompt. `mcp_tools` are sorted by name and `respond` is
    /// appended last, so the request bytes are stable regardless of the order
    /// tools were discovered in.
    pub fn build(logic: &str, mut mcp_tools: Vec<ChatTool>, cache: bool) -> Self {
        mcp_tools.sort_by(|a, b| a.function.name.cmp(&b.function.name));
        mcp_tools.push(respond_tool());
        let system = if logic.trim().is_empty() {
            RUNTIME_PREAMBLE.to_string()
        } else {
            format!("{RUNTIME_PREAMBLE}\n\n---\n\n{logic}")
        };
        Self {
            system,
            tools: mcp_tools,
            cache,
        }
    }

    /// The tool list sent with every request.
    pub fn tools(&self) -> &[ChatTool] {
        &self.tools
    }

    /// The system message. With `cache` on, its content is one text block
    /// carrying `cache_control: {"type": "ephemeral"}`.
    pub fn system_message(&self) -> ChatMessage {
        let content = if self.cache {
            MessageContent::Blocks(vec![ContentBlock {
                kind: "text".to_string(),
                text: self.system.clone(),
                cache_control: Some(CacheControl::ephemeral()),
            }])
        } else {
            MessageContent::Text(self.system.clone())
        };
        ChatMessage {
            role: crate::llm::Role::System,
            content: Some(content),
            tool_calls: None,
            tool_call_id: None,
        }
    }

    /// The message list every request starts from: system + envelope.
    pub fn initial_messages(&self, envelope_json: &str) -> Vec<ChatMessage> {
        vec![self.system_message(), ChatMessage::user_text(envelope_json)]
    }
}

/// The `respond` tool, exactly per PLAN.md §Contracts.
pub fn respond_tool() -> ChatTool {
    ChatTool::function(
        "respond",
        "Send the final HTTP response to the client. Call exactly once, last.",
        json!({
            "type": "object",
            "required": ["status"],
            "properties": {
                "status":  {"type": "integer", "minimum": 200, "maximum": 599},
                "headers": {"type": "object", "additionalProperties": {"type": "string"}},
                "body":    {"description": "JSON value, or a string for non-JSON content types"}
            }
        }),
    )
}

/// The JEV `verdict` tool, exactly per PLAN.md §Contracts.
pub fn verdict_tool() -> ChatTool {
    ChatTool::function(
        "verdict",
        "Decide whether the incoming request should be allowed through to the application.",
        json!({
            "type": "object",
            "required": ["allow"],
            "properties": {
                "allow":  {"type": "boolean"},
                "status": {"type": "integer", "enum": [400, 403, 404, 429]},
                "reason": {"type": "string"}
            }
        }),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn tools_are_sorted_with_respond_last() {
        let tools = vec![
            ChatTool::function("items__write", "", json!({})),
            ChatTool::function("items__read", "", json!({})),
        ];
        let prompt = Prompt::build("logic", tools, false);
        let names: Vec<_> = prompt
            .tools()
            .iter()
            .map(|t| t.function.name.as_str())
            .collect();
        assert_eq!(names, vec!["items__read", "items__write", "respond"]);
    }

    #[test]
    fn system_message_carries_cache_control_only_when_enabled() {
        let plain = Prompt::build("logic", vec![], false);
        assert!(matches!(
            plain.system_message().content,
            Some(MessageContent::Text(_))
        ));

        let cached = Prompt::build("logic", vec![], true);
        let content = cached.system_message().content.unwrap();
        match content {
            MessageContent::Blocks(blocks) => {
                assert_eq!(blocks.len(), 1);
                assert_eq!(blocks[0].kind, "text");
                assert_eq!(blocks[0].cache_control, Some(CacheControl::ephemeral()));
            }
            MessageContent::Text(_) => panic!("expected content blocks"),
        }
    }

    #[test]
    fn logic_is_appended_after_the_preamble() {
        let prompt = Prompt::build("# My logic", vec![], false);
        let content = prompt.system_message().content.unwrap();
        let text = match content {
            MessageContent::Text(t) => t,
            MessageContent::Blocks(_) => panic!("expected plain text"),
        };
        assert!(text.starts_with(RUNTIME_PREAMBLE));
        assert!(text.ends_with("---\n\n# My logic"));
    }

    #[test]
    fn cache_control_follows_the_model_slug() {
        assert!(cache_control_enabled("anthropic/claude-opus-5.5"));
        assert!(!cache_control_enabled("openai/gpt-5.2"));
        assert!(!cache_control_enabled("mock-model"));
    }

    #[test]
    fn initial_messages_are_stable_bytes() {
        let prompt = Prompt::build("logic", vec![], true);
        let a = serde_json::to_string(&prompt.initial_messages(r#"{"x":1}"#)).unwrap();
        let b = serde_json::to_string(&prompt.initial_messages(r#"{"x":1}"#)).unwrap();
        assert_eq!(a, b);
    }
}
