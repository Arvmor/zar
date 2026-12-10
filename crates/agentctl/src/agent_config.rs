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
    /// Extra adapter env vars from the framework config contract
    /// (docs/CONFIG.md), e.g. `ENVELOPE_HEADER_ALLOWLIST`. Variables
    /// `agentctl dev` derives itself (LLM, MCP, logic, port) are rejected.
    #[serde(default)]
    pub adapter_env: BTreeMap<String, String>,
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
    /// Published image (alternative to `build`).
    #[serde(default)]
    pub image: Option<String>,
    /// Remote MCP endpoint (alternative to `build`/`image`): nothing runs
    /// locally, the adapter connects to this URL directly.
    #[serde(default)]
    pub url: Option<String>,
    /// Container (and, when exposed, host) port. Required for `build`/`image`.
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Environment variable holding a bearer token for this server (never
    /// the token itself); the adapter sends it as `Authorization: Bearer`.
    #[serde(default)]
    pub auth_env: Option<String>,
}

impl McpServer {
    /// The URL the adapter dials from inside the compose network.
    fn adapter_url(&self, name: &str) -> String {
        match &self.url {
            Some(url) => url.clone(),
            None => format!("http://{name}:{}/mcp", self.port.unwrap_or_default()),
        }
    }

    /// The URL reachable from the host (`agentctl validate --mcp`).
    pub fn host_url(&self) -> String {
        match &self.url {
            Some(url) => url.clone(),
            None => format!("http://localhost:{}/mcp", self.port.unwrap_or_default()),
        }
    }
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
            match (&server.build, &server.image, &server.url) {
                (Some(build), None, None) => {
                    let ctx = cfg_dir.join(build);
                    if !ctx.exists() {
                        bail!(
                            "mcp_servers.{name}: build context {} missing",
                            ctx.display()
                        );
                    }
                }
                (None, Some(_), None) => {}
                (None, None, Some(url)) => {
                    if !(url.starts_with("https://") || url.starts_with("http://")) {
                        bail!("mcp_servers.{name}: url must start with http:// or https://");
                    }
                    if url.contains(',') {
                        bail!(
                            "mcp_servers.{name}: url may not contain ',' (MCP_SERVERS is comma-separated); repeat query params instead"
                        );
                    }
                    if server.port.is_some() || !server.env.is_empty() {
                        bail!("mcp_servers.{name}: `port`/`env` only apply to `build`/`image`");
                    }
                }
                (None, None, None) => bail!("mcp_servers.{name}: set `build`, `image` or `url`"),
                _ => bail!("mcp_servers.{name}: set only one of `build`/`image`/`url`"),
            }
            if server.url.is_none() {
                match server.port {
                    None => bail!("mcp_servers.{name}: `port` is required for `build`/`image`"),
                    Some(port) if port == self.port => {
                        bail!("mcp_servers.{name}: port {port} collides with the adapter's")
                    }
                    Some(_) => {}
                }
            }
            if let Some(var) = &server.auth_env
                && var.trim().is_empty()
            {
                bail!("mcp_servers.{name}: auth_env must name an environment variable");
            }
        }
        if !self.llm.mock && self.llm.model.as_deref().unwrap_or("").is_empty() {
            bail!("llm.model is required when llm.mock is false");
        }
        Ok(())
    }

    /// The MCP_SERVERS value for the adapter env: `name=url` comma-separated,
    /// URLs pointing at the compose-network service names (or the remote
    /// `url`). The name part is sanitized to the adapter's contract
    /// (`^[a-z][a-z0-9_]{0,30}$`) — agent.yaml keys may use hyphens and
    /// capitals; the URL keeps the real compose service name.
    pub fn mcp_servers_env(&self) -> String {
        self.mcp_servers
            .iter()
            .map(|(name, s)| format!("{}={}", sanitize_mcp_name(name), s.adapter_url(name)))
            .collect::<Vec<_>>()
            .join(",")
    }

    /// `(MCP_AUTH_<NAME>, auth_env)` for every server with a token: the
    /// adapter variable and the host variable it is read from. Fails when a
    /// referenced host variable is unset, so a missing token is caught before
    /// the adapter's startup window runs out.
    pub fn mcp_auth_env(&self) -> Result<Vec<(String, String)>> {
        let mut out = Vec::new();
        for (name, server) in &self.mcp_servers {
            let Some(var) = &server.auth_env else {
                continue;
            };
            read_token(name, var)?;
            out.push((
                format!(
                    "{}{}",
                    framework::config::MCP_AUTH_PREFIX,
                    sanitize_mcp_name(name).to_ascii_uppercase()
                ),
                var.clone(),
            ));
        }
        Ok(out)
    }

    /// Server name → bearer token, read (and trimmed, as the adapter does)
    /// from each server's `auth_env`. Fails on any unset or empty variable so
    /// `validate --mcp` never silently connects without credentials.
    pub fn mcp_auth_tokens(&self) -> Result<BTreeMap<String, String>> {
        let mut out = BTreeMap::new();
        for (name, server) in &self.mcp_servers {
            if let Some(var) = &server.auth_env {
                out.insert(name.clone(), read_token(name, var)?);
            }
        }
        Ok(out)
    }
}

/// The trimmed, non-empty value of `var`, the token for server `name`.
fn read_token(name: &str, var: &str) -> Result<String> {
    match std::env::var(var) {
        Ok(v) if !v.trim().is_empty() => Ok(v.trim().to_string()),
        _ => bail!("mcp_servers.{name}: set {var} in the environment (auth_env)"),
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
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::{AgentConfig, sanitize_mcp_name};

    #[test]
    fn remote_servers_pass_their_url_and_require_their_token() {
        let cfg: AgentConfig = serde_norway::from_str(
            r#"
name: demo
image: {base: x}
logic: ./LOGIC.md
mcp_servers:
  neon:
    url: https://mcp.neon.tech/mcp?projectId=p-1&category=querying
    auth_env: AGENTCTL_TEST_UNSET_TOKEN_VAR
  sample-items:
    build: ./items
    port: 9001
"#,
        )
        .unwrap();
        assert_eq!(
            cfg.mcp_servers_env(),
            "neon=https://mcp.neon.tech/mcp?projectId=p-1&category=querying,\
             sample_items=http://sample-items:9001/mcp"
        );
        let err = cfg.mcp_auth_env().unwrap_err().to_string();
        assert!(err.contains("AGENTCTL_TEST_UNSET_TOKEN_VAR"), "{err}");
        let err = cfg.mcp_auth_tokens().unwrap_err().to_string();
        assert!(err.contains("AGENTCTL_TEST_UNSET_TOKEN_VAR"), "{err}");
    }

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
