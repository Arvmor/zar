//! `agentctl` — the adopter CLI (PLAN.md §Phase 7).
//!
//! Four jobs, one per workflow moment:
//!
//! - `init`     scaffold a new project from the framework template
//! - `dev`      generate + run the local stack described by `agent.yaml`
//! - `eval`     run `evals/cases/*.yaml` against a backend
//! - `validate` check LOGIC.md, agent.yaml and the eval files

mod agent_config;
mod dev;
mod scaffold;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Result;
use clap::{Parser, Subcommand};

/// Largest LOGIC.md `validate` accepts (it is streamed into every prompt;
/// anything beyond this is almost certainly a mistake).
const MAX_LOGIC_BYTES: u64 = 256 * 1024;

#[derive(Parser)]
#[command(
    name = "agentctl",
    version,
    about = "Adopter tooling for the agent-backend framework"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Scaffold a new project from the framework template
    Init {
        /// Directory to create the project in
        dir: PathBuf,
        /// Replace the YOUR_ORG placeholder (image paths, module source)
        #[arg(long)]
        org: Option<String>,
        /// Overwrite existing files
        #[arg(long)]
        force: bool,
    },
    /// Generate and run the local dev stack described by agent.yaml
    Dev {
        /// Path to agent.yaml (default: ./agent.yaml)
        #[arg(long, default_value = "agent.yaml")]
        config: PathBuf,
        /// Force the mock LLM even if agent.yaml says otherwise
        #[arg(long)]
        mock_llm: bool,
        /// Tear the generated stack down instead of starting it
        #[arg(long)]
        down: bool,
    },
    /// Run eval cases against a backend
    Eval {
        /// Backend base URL (default: http://localhost:8080)
        #[arg(long, default_value = "http://localhost:8080")]
        url: String,
        /// Directory of eval case YAML files (default: ./evals/cases)
        #[arg(long, default_value = "evals/cases")]
        cases: PathBuf,
    },
    /// Check LOGIC.md, agent.yaml and the eval files
    Validate {
        /// Path to agent.yaml (default: ./agent.yaml)
        #[arg(long, default_value = "agent.yaml")]
        config: PathBuf,
        /// Also connect to every MCP server in agent.yaml and list its tools
        /// (the stack must be running: `agentctl dev` first)
        #[arg(long)]
        mcp: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Init { dir, org, force } => cmd_init(&dir, org.as_deref(), force),
        Command::Dev {
            config,
            mock_llm,
            down,
        } => with_runtime(|| cmd_dev(&config, mock_llm, down)),
        Command::Eval { url, cases } => with_runtime(|| cmd_eval(&url, &cases)),
        Command::Validate { config, mcp } => with_runtime(|| cmd_validate(&config, mcp)),
    };
    match result {
        Ok(code) => ExitCode::from(code),
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn with_runtime<F>(f: impl FnOnce() -> F) -> Result<u8>
where
    F: std::future::Future<Output = Result<u8>>,
{
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(f())
}

/// Exit code 0 = everything passed.
fn cmd_init(dir: &Path, org: Option<&str>, force: bool) -> Result<u8> {
    let written = scaffold::init(dir, org, force)?;
    for line in &written {
        println!("  {line}");
    }
    println!();
    println!("  ✓ project scaffolded in {}", dir.display());
    println!("    next: edit LOGIC.md + agent.yaml, then `agentctl dev` and `agentctl eval`");
    Ok(0)
}

async fn cmd_dev(config: &Path, mock_llm: bool, down: bool) -> Result<u8> {
    let (cfg, cfg_dir) = agent_config::AgentConfig::load(config)?;
    if down {
        dev::down(&cfg_dir)?;
        return Ok(0);
    }
    dev::run(&cfg, &cfg_dir, mock_llm).await?;
    Ok(0)
}

async fn cmd_eval(url: &str, cases_dir: &Path) -> Result<u8> {
    let cases = framework::eval::load_cases(cases_dir).map_err(anyhow::Error::msg)?;
    if cases.is_empty() {
        anyhow::bail!("no eval cases found in {}", cases_dir.display());
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()?;
    let outcomes = framework::eval::run_cases(&client, url, &cases, cases_dir).await;

    let mut failed = 0usize;
    for outcome in &outcomes {
        let total = outcome.runs.max(1);
        if outcome.ok() {
            println!("  PASS  {} ({}/{total})", outcome.name, outcome.passed);
        } else {
            failed += 1;
            println!("  FAIL  {} ({}/{total})", outcome.name, outcome.passed);
            for failure in &outcome.failures {
                println!("        {failure}");
            }
            if !outcome.request_ids.is_empty() {
                println!("        request-ids: {}", outcome.request_ids.join(", "));
            }
        }
    }
    println!();
    println!(
        "  {} cases, {failed} failed (backend: {url})",
        outcomes.len()
    );
    Ok(u8::from(failed > 0))
}

async fn cmd_validate(config: &Path, mcp: bool) -> Result<u8> {
    let mut problems = 0usize;

    // agent.yaml anchors everything else: LOGIC.md and the eval cases are
    // checked relative to its directory.
    let agent_yaml = config;
    let mut cfg_dir = PathBuf::from(".");
    if agent_yaml.exists() {
        match agent_config::AgentConfig::load(agent_yaml) {
            Ok((cfg, dir)) => {
                cfg_dir = dir;
                println!("  PASS  agent.yaml ({} MCP servers)", cfg.mcp_servers.len());
                let logic = cfg_dir.join(&cfg.logic);
                match std::fs::metadata(&logic) {
                    Ok(meta) if meta.len() > MAX_LOGIC_BYTES => {
                        println!(
                            "  FAIL  {} is {} bytes (limit {MAX_LOGIC_BYTES})",
                            cfg.logic.display(),
                            meta.len()
                        );
                        problems += 1;
                    }
                    Ok(meta) => println!(
                        "  PASS  {} present ({} bytes)",
                        cfg.logic.display(),
                        meta.len()
                    ),
                    Err(_) => {
                        println!("  FAIL  {} not found", cfg.logic.display());
                        problems += 1;
                    }
                }
                if mcp && !cfg.mcp_servers.is_empty() {
                    let servers: Vec<(String, String)> = cfg
                        .mcp_servers
                        .iter()
                        .map(|(name, s)| (name.clone(), s.host_url()))
                        .collect();
                    let auth: std::collections::BTreeMap<String, String> = cfg
                        .mcp_servers
                        .iter()
                        .filter_map(|(name, s)| {
                            let token = std::env::var(s.auth_env.as_ref()?).ok()?;
                            Some((name.clone(), token))
                        })
                        .collect();
                    match framework::mcpmgr::Manager::connect_all(
                        &servers,
                        &auth,
                        std::time::Duration::from_secs(60),
                    )
                    .await
                    {
                        Ok(manager) => {
                            let tools = manager.tools();
                            println!("  PASS  MCP tools listed: {}", tools.len());
                            for tool in &tools {
                                println!("        {}", tool.function.name);
                            }
                        }
                        Err(e) => {
                            println!("  FAIL  MCP servers: {e}");
                            problems += 1;
                        }
                    }
                }
            }
            Err(e) => {
                println!("  FAIL  agent.yaml: {e:#}");
                problems += 1;
            }
        }
    } else {
        println!("  note  no agent.yaml (checking bare LOGIC.md only)");
        let logic = Path::new("LOGIC.md");
        match std::fs::metadata(logic) {
            Ok(meta) if meta.len() > MAX_LOGIC_BYTES => {
                println!(
                    "  FAIL  LOGIC.md is {} bytes (limit {MAX_LOGIC_BYTES})",
                    meta.len()
                );
                problems += 1;
            }
            Ok(meta) => println!("  PASS  LOGIC.md present ({} bytes)", meta.len()),
            Err(_) => {
                println!("  FAIL  LOGIC.md not found");
                problems += 1;
            }
        }
    }

    // Eval cases parse + referenced schemas exist.
    let cases_dir = cfg_dir.join("evals/cases");
    if cases_dir.is_dir() {
        match framework::eval::load_cases(&cases_dir) {
            Ok(cases) => {
                let mut schema_problems = 0usize;
                for case in &cases {
                    if let Some(schema) = &case.expect.body_schema {
                        let path = cases_dir.join(schema);
                        match std::fs::read_to_string(&path)
                            .map_err(|e| e.to_string())
                            .and_then(|text| {
                                serde_json::from_str::<serde_json::Value>(&text)
                                    .map(|_| ())
                                    .map_err(|e| e.to_string())
                            }) {
                            Ok(()) => {}
                            Err(e) => {
                                println!("  FAIL  {}: body_schema {schema}: {e}", case.name);
                                schema_problems += 1;
                            }
                        }
                    }
                }
                if schema_problems == 0 {
                    println!("  PASS  {} eval cases parse", cases.len());
                } else {
                    problems += schema_problems;
                }
            }
            Err(e) => {
                println!("  FAIL  eval cases: {e}");
                problems += 1;
            }
        }
    } else {
        println!("  note  no {} (nothing to eval)", cases_dir.display());
    }

    println!();
    if problems == 0 {
        println!("  ✓ validation passed");
        Ok(0)
    } else {
        println!("  ✗ {problems} problem(s)");
        Ok(1)
    }
}
