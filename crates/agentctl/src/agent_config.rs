//! `agent.yaml` — the adopter's local dev stack description, read by
//! `agentctl dev`. The shape is documented in templates/project/agent.yaml;
//! unknown keys are rejected so typos fail loudly instead of doing nothing.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// The parsed `agent.yaml`. Paths inside are resolved against the directory
/// that contained the file (`cfg_dir`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentConfig {
    /// Project name; used for compose naming and the image tag.
    pub name: String,
    /// Host port the adapter listens on locally.
    #[serde(default = "default_port")]
    pub port: u16,
    pub image: ImageRef,
    /// Path to the adopter's LOGIC.md (relative to this file's directory).
    pub logic: PathBuf,
    /// Run DynamoDB Local alongside (for MCP servers that store items).
    #[serde(default = "default_dynamodb")]
    pub dynamodb: bool,
    #[serde(default)]
    pub llm: Llm,
    #[serde(default)]
    pub mcp_servers: BTreeMap<String, McpServer>,
}

/// The framework base image the adopter's local image is built FROM.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageRef {
    pub base: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Llm {
    // (fields below carry serde defaults; `Default` is derived manually so
    // `#[serde(default)]` on AgentConfig.llm works.)
    /// true: run the framework's mock LLM (no API key, deterministic).
    #[serde(default)]
    pub mock: bool,
    #[serde(default = "default_base_url")]
    pub base_url: String,
    /// Model slug (required when `mock` is false).
    #[serde(default)]
    pub model: Option<String>,
    /// Environment variable holding the API key (never the key itself).
    #[serde(default = "default_api_key_env")]
    pub api_key_env: String,
    #[serde(default)]
    pub prices: Option<Prices>,
}

impl Default for Llm {
    fn default() -> Self {
        Llm {
            mock: false,
            base_url: default_base_url(),
            model: None,
            api_key_env: default_api_key_env(),
            prices: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prices {
    #[serde(rename = "in")]
    pub in_per_m: Option<f64>,
    #[serde(rename = "out")]
    pub out_per_m: Option<f64>,
    #[serde(rename = "cached")]
    pub cached_per_m: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpServer {
    /// Local build context (path, relative to the agent.yaml directory).
    #[serde(default)]
    pub build: Option<PathBuf>,
    /// Published image (alternative to `build`; exactly one must be set).
    #[serde(default)]
    pub image: Option<String>,
    /// Container (and, when exposed, host) port.
    pub port: u16,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

fn default_port() -> u16 {
    8080
}
fn default_dynamodb() -> bool {
    true
}
fn default_base_url() -> String {
    "https://openrouter.ai/api/v1".into()
}
fn default_api_key_env() -> String {
    "OPENROUTER_API_KEY".into()
}

impl AgentConfig {
    /// Load `agent.yaml` from `path`, resolving relative paths against its
    /// directory and checking the cross-field rules the CLI relies on.
    pub fn load(path: &Path) -> Result<(AgentConfig, PathBuf)> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let cfg: AgentConfig =
            serde_norway::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        // Absolute, so relative paths inside agent.yaml resolve consistently
        // no matter where the command runs from — and so the walk-up searches
        // in dev.rs can't descend into the empty path (parent of "." is "").
        let cfg_dir = std::path::absolute(path)
            .with_context(|| format!("resolving the directory of {}", path.display()))?;
        let cfg_dir = cfg_dir
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        cfg.check(&cfg_dir)?;
        Ok((cfg, cfg_dir))
    }

    fn check(&self, cfg_dir: &Path) -> Result<()> {
        if !cfg_dir.join(&self.logic).exists() {
            bail!(
                "logic: {} not found (relative to {})",
                self.logic.display(),
                cfg_dir.display()
            );
        }
        for (name, server) in &self.mcp_servers {
            match (&server.build, &server.image) {
                (None, None) => bail!("mcp_servers.{name}: set `build` or `image`"),
                (Some(_), Some(_)) => bail!("mcp_servers.{name}: set only one of `build`/`image`"),
                (Some(build), None) => {
                    let ctx = cfg_dir.join(build);
                    if !ctx.exists() {
                        bail!(
                            "mcp_servers.{name}: build context {} missing",
                            ctx.display()
                        );
                    }
                }
                (None, Some(_)) => {}
            }
            if server.port == self.port {
                bail!(
                    "mcp_servers.{name}: port {} collides with the adapter's",
                    server.port
                );
            }
        }
        if !self.llm.mock && self.llm.model.as_deref().unwrap_or("").is_empty() {
            bail!("llm.model is required when llm.mock is false");
        }
        Ok(())
    }

    /// The MCP_SERVERS value for the adapter env: `name=url` comma-separated,
    /// URLs pointing at the compose-network service names. The name part is
    /// sanitized to the adapter's contract (`^[a-z][a-z0-9_]{0,30}$`) — agent.yaml
    /// keys may use hyphens and capitals; the URL keeps the real compose
    /// service name.
    pub fn mcp_servers_env(&self) -> String {
        self.mcp_servers
            .iter()
            .map(|(name, s)| {
                format!(
                    "{}=http://{name}:{}/mcp",
                    sanitize_mcp_name(name),
                    s.port
                )
            })
            .collect::<Vec<_>>()
            .join(",")
    }
}

/// Force an MCP server name into the adapter's `^[a-z][a-z0-9_]{0,30}$`:
/// ASCII uppercase is lowercased, anything outside [a-z0-9_] becomes `_`,
/// the first char is forced to a lowercase letter, and the result is capped
/// at 31 chars.
fn sanitize_mcp_name(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_uppercase() {
                c.to_ascii_lowercase()
            } else if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() || !out.starts_with(|c: char| c.is_ascii_lowercase()) {
        out.insert(0, 'm');
    }
    out.truncate(31);
    out
}

#[cfg(test)]
mod tests {
    use super::sanitize_mcp_name;

    #[test]
    fn sanitize_forces_the_adapter_name_contract() {
        // ^[a-z][a-z0-9_]{0,30}$
        assert_eq!(sanitize_mcp_name("sample-items"), "sample_items");
        // Uppercase is lowercased, punctuation maps to `_`.
        assert_eq!(sanitize_mcp_name("My.Server"), "my_server");
        assert_eq!(sanitize_mcp_name("2fast"), "m2fast");
        assert_eq!(sanitize_mcp_name(""), "m");
        assert_eq!(sanitize_mcp_name("already_ok"), "already_ok");
        assert_eq!(sanitize_mcp_name(&"x".repeat(50)).len(), 31);
    }
}
