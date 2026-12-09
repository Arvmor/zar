//! mock-llm binary: serves the YAML script named by `MOCK_SCRIPTS` on `PORT`.

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let scripts_path = std::env::var("MOCK_SCRIPTS").unwrap_or_else(|_| "scripts.yaml".into());
    let yaml = std::fs::read_to_string(&scripts_path)
        .map_err(|e| anyhow::anyhow!("reading {scripts_path}: {e}"))?;
    let scripts = mock_llm::load_scripts(&yaml)
        .map_err(|e| anyhow::anyhow!("parsing {scripts_path}: {e}"))?;
    tracing_stub(&scripts_path, scripts.len());

    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(8081);
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await?;
    axum::serve(listener, mock_llm::router(scripts)).await?;
    Ok(())
}

fn tracing_stub(path: &str, count: usize) {
    eprintln!("mock-llm: loaded {count} script(s) from {path}");
}
