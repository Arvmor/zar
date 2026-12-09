//! `agentctl` — the adopter CLI (Phase 7 fills in init/dev/eval/validate).

use clap::{Parser, Subcommand};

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
    /// Scaffold a new project from templates/project/
    Init { dir: std::path::PathBuf },
    /// Run the local dev stack described by agent.yaml
    Dev { mock_llm: bool },
    /// Run eval cases against a backend
    Eval { url: Option<String> },
    /// Validate LOGIC.md, agent.yaml and eval files
    Validate,
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Init { .. } => not_implemented("init"),
        Command::Dev { .. } => not_implemented("dev"),
        Command::Eval { .. } => not_implemented("eval"),
        Command::Validate => not_implemented("validate"),
    }
}

fn not_implemented(name: &str) -> anyhow::Result<()> {
    anyhow::bail!("`agentctl {name}` lands in Phase 7 of the build plan")
}
