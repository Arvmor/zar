//! Typed configuration: env vars on the adapter, each set by a typed Terraform
//! variable (PLAN.md §Contracts §Configuration). Renaming or removing a field
//! here is a breaking (major) change.
//!
//! [`Config::from_map`] is the pure core: it takes the environment as a map and
//! returns every validation problem at once (one clear message per problem), so
//! the adapter can print them all and exit non-zero.

use std::collections::BTreeMap;
use std::path::PathBuf;

/// Where `LOGIC.md` comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogicSource {
    /// A file baked into the image (default).
    Image,
    /// An S3 object pinned by version ID (Phase 6).
    S3,
}

/// JEV gate mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JevMode {
    /// Allow-all or reject by a path-regex rule file. No LLM call.
    Stub,
    /// A small, fast model called through the provider client.
    Model,
}

/// What the gate does when it is unavailable (timeout, error, unparsable).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JevFailMode {
    /// Fail closed: 503 `jev_unavailable`. The v1 default and only mode so far.
    Closed,
}

/// The loop's `tool_choice` mode. `auto` works for every model; `required`
/// is stricter but some models reject it (Anthropic's thinking-mandatory
/// models, e.g. the Claude 5 family, do not support forced tool choice).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolChoiceMode {
    Auto,
    Required,
}

/// The LLM provider (OpenAI-compatible chat completions; first target OpenRouter).
#[derive(Debug, Clone)]
pub struct LlmConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub fallback_model: Option<String>,
    /// `LLM_TOOL_CHOICE`: `auto` (default) or `required`.
    pub tool_choice: ToolChoiceMode,
    /// USD per million tokens, for cost metrics (Phase 5).
    pub price_in: Option<f64>,
    pub price_out: Option<f64>,
    pub price_cached: Option<f64>,
}

/// The JEV gate.
#[derive(Debug, Clone)]
pub struct JevConfig {
    pub mode: JevMode,
    pub model: Option<String>,
    pub timeout: std::time::Duration,
    pub fail_mode: JevFailMode,
    /// Override for the built-in JEV prompt (adopters describe their API here).
    pub prompt_path: Option<PathBuf>,
    /// Stub-mode rule file: one path regex per line, `#` comments allowed.
    pub rules_path: Option<PathBuf>,
}

/// Agent budgets (PLAN.md §Contracts).
#[derive(Debug, Clone)]
pub struct Budgets {
    pub max_steps: u32,
    pub max_tokens: u64,
    pub run_deadline: std::time::Duration,
    pub tool_timeout: std::time::Duration,
    pub max_body_bytes: usize,
    pub max_tool_result_bytes: usize,
}

/// Where `LOGIC.md` comes from.
#[derive(Debug, Clone)]
pub struct LogicConfig {
    pub source: LogicSource,
    pub path: PathBuf,
    pub s3_uri: Option<String>,
    pub s3_version: Option<String>,
    /// `LOGIC_VERSION`, embedded in every log line and metric (Phase 5).
    pub version: Option<String>,
}

/// Idempotency store (Phase 4).
#[derive(Debug, Clone)]
pub struct IdempotencyConfig {
    pub table: Option<String>,
    pub ttl_hours: u32,
    pub required: bool,
}

/// Header filtering and log redaction.
#[derive(Debug, Clone)]
pub struct HeaderConfig {
    /// Headers copied into the envelope (always lower-cased).
    pub envelope_allowlist: Vec<String>,
    /// Headers allowed out of `respond` (PLAN.md default set).
    pub response_allowlist: Vec<String>,
    /// Headers redacted in logs.
    pub redact: Vec<String>,
}

/// The full adapter configuration.
#[derive(Debug, Clone)]
pub struct Config {
    pub port: u16,
    pub llm: LlmConfig,
    pub jev: JevConfig,
    pub budgets: Budgets,
    pub logic: LogicConfig,
    pub idempotency: IdempotencyConfig,
    pub headers: HeaderConfig,
    /// `MCP_SERVERS`: ordered `name=url` pairs (Phase 3 consumes these).
    pub mcp_servers: Vec<(String, String)>,
    /// `MCP_AUTH_<NAME>`: server name → bearer token, for remote MCP servers
    /// that need an `Authorization` header (e.g. a hosted database MCP).
    pub mcp_auth: BTreeMap<String, String>,
}

/// Default header allowlists, per PLAN.md §Contracts.
pub const DEFAULT_RESPONSE_HEADER_ALLOWLIST: &[&str] = &[
    "content-type",
    "location",
    "cache-control",
    "etag",
    "retry-after",
];
/// Conservative default: only headers the runtime needs plus the idempotency
/// key (Phase 4). Adopters widen it with `ENVELOPE_HEADER_ALLOWLIST`.
pub const DEFAULT_ENVELOPE_HEADER_ALLOWLIST: &[&str] =
    &["content-type", "accept", "user-agent", "idempotency-key"];
pub const DEFAULT_LOG_REDACT_HEADERS: &[&str] = &["authorization", "cookie"];
/// Env-var prefix for per-server MCP bearer tokens (`MCP_AUTH_NEON`).
pub const MCP_AUTH_PREFIX: &str = "MCP_AUTH_";

impl Config {
    /// Load from the process environment; every problem comes back as one
    /// message per issue.
    pub fn from_env() -> Result<Self, Vec<String>> {
        let map: BTreeMap<String, String> = std::env::vars().collect();
        Self::from_map(&map)
    }

    /// Pure core: validate a map of env vars. Used by tests and `from_env`.
    pub fn from_map(vars: &BTreeMap<String, String>) -> Result<Self, Vec<String>> {
        // RefCell: several closures below collect problems through it; a plain
        // `Vec` captured mutably by more than one closure would not borrow.
        let problems = std::cell::RefCell::new(Vec::new());

        let get = |key: &str| vars.get(key).filter(|v| !v.trim().is_empty()).cloned();

        let int = |key: &str, default: i64| -> Option<i64> {
            match get(key) {
                None => Some(default),
                Some(raw) => match raw.trim().parse::<i64>() {
                    Ok(n) if n > 0 => Some(n),
                    Ok(_) => {
                        problems
                            .borrow_mut()
                            .push(format!("{key} must be a positive integer, got {raw:?}"));
                        None
                    }
                    Err(_) => {
                        problems
                            .borrow_mut()
                            .push(format!("{key} must be an integer, got {raw:?}"));
                        None
                    }
                },
            }
        };

        let string = |key: &str, default: &str| -> Option<String> {
            match get(key) {
                Some(v) => Some(v),
                None => Some(default.to_string()),
            }
        };

        let required = |key: &str| -> Option<String> {
            match get(key) {
                Some(v) => Some(v),
                None => {
                    problems.borrow_mut().push(format!("{key} is required"));
                    None
                }
            }
        };

        let list = |key: &str, defaults: &[&str]| -> Option<Vec<String>> {
            match get(key) {
                Some(raw) => Some(
                    raw.split(',')
                        .map(|s| s.trim().to_lowercase())
                        .filter(|s| !s.is_empty())
                        .collect(),
                ),
                None => Some(defaults.iter().map(|s| s.to_string()).collect()),
            }
        };

        // PORT
        let port = match int("PORT", 8080) {
            Some(n) if (1..=65535).contains(&n) => n as u16,
            Some(_) => {
                problems
                    .borrow_mut()
                    .push("PORT must be between 1 and 65535".to_string());
                8080
            }
            None => 8080,
        };

        // LLM
        let tool_choice = match get("LLM_TOOL_CHOICE").as_deref() {
            None | Some("auto") => ToolChoiceMode::Auto,
            Some("required") => ToolChoiceMode::Required,
            Some(other) => {
                problems.borrow_mut().push(format!(
                    "LLM_TOOL_CHOICE must be 'auto' or 'required', got {other:?}"
                ));
                ToolChoiceMode::Auto
            }
        };
        let llm = LlmConfig {
            base_url: string("LLM_BASE_URL", "https://openrouter.ai/api/v1").unwrap_or_default(),
            api_key: required("LLM_API_KEY").unwrap_or_default(),
            model: required("LLM_MODEL").unwrap_or_default(),
            fallback_model: get("LLM_FALLBACK_MODEL"),
            tool_choice,
            price_in: get("LLM_PRICE_IN").and_then(|v| v.trim().parse().ok()),
            price_out: get("LLM_PRICE_OUT").and_then(|v| v.trim().parse().ok()),
            price_cached: get("LLM_PRICE_CACHED").and_then(|v| v.trim().parse().ok()),
        };
        for key in ["LLM_PRICE_IN", "LLM_PRICE_OUT", "LLM_PRICE_CACHED"] {
            if let Some(raw) = get(key).filter(|raw| raw.trim().parse::<f64>().is_err()) {
                problems
                    .borrow_mut()
                    .push(format!("{key} must be a number, got {raw:?}"));
            }
        }

        // JEV
        let jev_mode = match get("JEV_MODE").as_deref() {
            None | Some("stub") => JevMode::Stub,
            Some("model") => JevMode::Model,
            Some(other) => {
                problems
                    .borrow_mut()
                    .push(format!("JEV_MODE must be 'stub' or 'model', got {other:?}"));
                JevMode::Stub
            }
        };
        let jev_model = get("JEV_MODEL");
        if jev_mode == JevMode::Model && jev_model.is_none() {
            problems
                .borrow_mut()
                .push("JEV_MODEL is required when JEV_MODE=model".to_string());
        }
        let jev = JevConfig {
            mode: jev_mode,
            model: jev_model,
            timeout: std::time::Duration::from_millis(
                int("JEV_TIMEOUT_MS", 2000).unwrap_or(2000) as u64
            ),
            fail_mode: JevFailMode::Closed,
            prompt_path: get("JEV_PROMPT_PATH").map(PathBuf::from),
            rules_path: get("JEV_RULES_PATH").map(PathBuf::from),
        };

        // Budgets
        let budgets = Budgets {
            max_steps: int("MAX_STEPS", 25).unwrap_or(25) as u32,
            max_tokens: int("MAX_TOKENS", 200000).unwrap_or(200000) as u64,
            run_deadline: std::time::Duration::from_secs(
                int("RUN_DEADLINE_S", 300).unwrap_or(300) as u64
            ),
            tool_timeout: std::time::Duration::from_secs(
                int("MCP_TOOL_TIMEOUT_S", 30).unwrap_or(30) as u64,
            ),
            max_body_bytes: int("MAX_BODY_BYTES", 1048576).unwrap_or(1048576) as usize,
            max_tool_result_bytes: int("MAX_TOOL_RESULT_BYTES", 65536).unwrap_or(65536) as usize,
        };

        // LOGIC.md
        let logic_source = match get("LOGIC_SOURCE").as_deref() {
            None | Some("image") => LogicSource::Image,
            Some("s3") => LogicSource::S3,
            Some(other) => {
                problems.borrow_mut().push(format!(
                    "LOGIC_SOURCE must be 'image' or 's3', got {other:?}"
                ));
                LogicSource::Image
            }
        };
        let logic = LogicConfig {
            source: logic_source,
            path: get("LOGIC_PATH")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/app/logic/LOGIC.md")),
            s3_uri: get("LOGIC_S3_URI"),
            s3_version: get("LOGIC_S3_VERSION"),
            version: get("LOGIC_VERSION"),
        };
        if logic.source == LogicSource::S3 && logic.s3_uri.is_none() {
            problems
                .borrow_mut()
                .push("LOGIC_S3_URI is required when LOGIC_SOURCE=s3".to_string());
        }

        // Idempotency (Phase 4)
        let idempotency = IdempotencyConfig {
            table: get("IDEMPOTENCY_TABLE"),
            ttl_hours: int("IDEMPOTENCY_TTL_H", 24).unwrap_or(24) as u32,
            required: matches!(
                get("IDEMPOTENCY_REQUIRED").as_deref(),
                Some("true") | Some("1")
            ),
        };

        // Headers
        let headers = HeaderConfig {
            envelope_allowlist: list(
                "ENVELOPE_HEADER_ALLOWLIST",
                DEFAULT_ENVELOPE_HEADER_ALLOWLIST,
            )
            .unwrap_or_default(),
            response_allowlist: list(
                "RESPONSE_HEADER_ALLOWLIST",
                DEFAULT_RESPONSE_HEADER_ALLOWLIST,
            )
            .unwrap_or_default(),
            redact: list("LOG_REDACT_HEADERS", DEFAULT_LOG_REDACT_HEADERS).unwrap_or_default(),
        };

        // MCP_SERVERS: comma-separated name=url pairs (Phase 3 consumes).
        let mcp_servers = match get("MCP_SERVERS") {
            None => Vec::new(),
            Some(raw) => {
                let mut parsed = Vec::new();
                for pair in raw.split(',') {
                    let pair = pair.trim();
                    if pair.is_empty() {
                        continue;
                    }
                    let (name, url) = pair.split_once('=').unwrap_or((pair, ""));
                    if !is_mcp_name(name) {
                        problems.borrow_mut().push(format!(
                            "MCP_SERVERS name {name:?} must match ^[a-z][a-z0-9_]{{0,30}}$"
                        ));
                    }
                    if url.is_empty() {
                        problems
                            .borrow_mut()
                            .push(format!("MCP_SERVERS entry {name:?} has no =url"));
                    }
                    parsed.push((name.to_string(), url.to_string()));
                }
                parsed
            }
        };

        // MCP_AUTH_<NAME>: optional bearer token per server. A token for a
        // name that is not in MCP_SERVERS is a typo, not something to ignore.
        let mut mcp_auth = BTreeMap::new();
        for (key, token) in vars {
            let Some(suffix) = key.strip_prefix(MCP_AUTH_PREFIX) else {
                continue;
            };
            let token = token.trim();
            if token.is_empty() {
                continue;
            }
            let name = suffix.to_ascii_lowercase();
            if mcp_servers.iter().any(|(n, _)| *n == name) {
                mcp_auth.insert(name, token.to_string());
            } else {
                problems.borrow_mut().push(format!(
                    "{key} is set but MCP_SERVERS has no server {name:?}"
                ));
            }
        }

        let problems = problems.into_inner();
        if problems.is_empty() {
            Ok(Config {
                port,
                llm,
                jev,
                budgets,
                logic,
                idempotency,
                headers,
                mcp_servers,
                mcp_auth,
            })
        } else {
            Err(problems)
        }
    }

    /// Load `LOGIC.md` for the configured source. Phase 1: image source only.
    pub fn load_logic(&self) -> Result<String, String> {
        match self.logic.source {
            LogicSource::Image => std::fs::read_to_string(&self.logic.path)
                .map_err(|e| format!("reading LOGIC.md from {:?}: {e}", self.logic.path)),
            LogicSource::S3 => {
                Err("LOGIC_SOURCE=s3 lands in Phase 6; set LOGIC_SOURCE=image for now".to_string())
            }
        }
    }
}

fn is_mcp_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() => {}
        _ => return false,
    }
    name.len() <= 31
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn base_vars() -> BTreeMap<String, String> {
        [
            ("LLM_API_KEY".to_string(), "k".to_string()),
            ("LLM_MODEL".to_string(), "m".to_string()),
        ]
        .into_iter()
        .collect()
    }

    #[test]
    fn defaults_match_the_contract() {
        let cfg = Config::from_map(&base_vars()).unwrap();
        assert_eq!(cfg.port, 8080);
        assert_eq!(cfg.llm.base_url, "https://openrouter.ai/api/v1");
        assert_eq!(cfg.jev.mode, JevMode::Stub);
        assert_eq!(cfg.jev.timeout, std::time::Duration::from_millis(2000));
        assert_eq!(cfg.budgets.max_steps, 25);
        assert_eq!(cfg.budgets.max_tokens, 200000);
        assert_eq!(
            cfg.budgets.run_deadline,
            std::time::Duration::from_secs(300)
        );
        assert_eq!(cfg.budgets.max_body_bytes, 1048576);
        assert_eq!(
            cfg.headers.response_allowlist,
            vec![
                "content-type",
                "location",
                "cache-control",
                "etag",
                "retry-after"
            ]
        );
        assert!(cfg.mcp_servers.is_empty());
    }

    #[test]
    fn required_vars_are_enforced_with_one_message_each() {
        let errs = Config::from_map(&BTreeMap::new()).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("LLM_API_KEY is required")));
        assert!(errs.iter().any(|e| e.contains("LLM_MODEL is required")));
    }

    #[test]
    fn bad_values_report_every_problem() {
        let mut vars = base_vars();
        vars.insert("PORT".into(), "abc".into());
        vars.insert("JEV_MODE".into(), "wat".into());
        vars.insert("MAX_STEPS".into(), "-1".into());
        vars.insert("MCP_SERVERS".into(), "Bad Name=x".into());
        let errs = Config::from_map(&vars).unwrap_err();
        assert_eq!(errs.len(), 4, "{errs:?}");
        assert!(errs.iter().any(|e| e.contains("PORT must be an integer")));
        assert!(errs.iter().any(|e| e.contains("JEV_MODE must be")));
        assert!(
            errs.iter()
                .any(|e| e.contains("MAX_STEPS must be a positive integer"))
        );
        assert!(errs.iter().any(|e| e.contains("MCP_SERVERS name")));
    }

    #[test]
    fn mcp_auth_tokens_attach_to_named_servers() {
        let mut vars = base_vars();
        vars.insert(
            "MCP_SERVERS".into(),
            "neon=https://mcp.neon.tech/mcp?category=querying,items=http://localhost:9001/mcp"
                .into(),
        );
        vars.insert("MCP_AUTH_NEON".into(), " napi_secret ".into());
        let cfg = Config::from_map(&vars).unwrap();
        assert_eq!(
            cfg.mcp_servers[0],
            (
                "neon".to_string(),
                "https://mcp.neon.tech/mcp?category=querying".to_string()
            )
        );
        assert_eq!(
            cfg.mcp_auth.get("neon").map(String::as_str),
            Some("napi_secret")
        );
        assert!(!cfg.mcp_auth.contains_key("items"));

        vars.insert("MCP_AUTH_NEOM".into(), "typo".into());
        let errs = Config::from_map(&vars).unwrap_err();
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(errs[0].contains("MCP_AUTH_NEOM"));
        assert!(!errs[0].contains("typo"), "token value must not be echoed");
    }

    #[test]
    fn tool_choice_mode_parses() {
        let mut vars = base_vars();
        assert_eq!(
            Config::from_map(&vars).unwrap().llm.tool_choice,
            ToolChoiceMode::Auto
        );
        vars.insert("LLM_TOOL_CHOICE".into(), "required".into());
        assert_eq!(
            Config::from_map(&vars).unwrap().llm.tool_choice,
            ToolChoiceMode::Required
        );
        vars.insert("LLM_TOOL_CHOICE".into(), "wat".into());
        let errs = Config::from_map(&vars).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("LLM_TOOL_CHOICE")));
    }

    #[test]
    fn jev_model_mode_requires_a_model() {
        let mut vars = base_vars();
        vars.insert("JEV_MODE".into(), "model".into());
        let errs = Config::from_map(&vars).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("JEV_MODEL is required")));
    }
}
