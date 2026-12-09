//! The adapter binary: wires the framework modules into an HTTP server.
//!
//! Phase 1: config → LOGIC.md → JEV gate → ingress with the stub runner.
//! Phase 2 swaps `StubRunner` for the real LLM loop behind the same trait.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use framework::agent::StubRunner;
use framework::config::Config;
use framework::ingress::{AppState, router};
use framework::jev::GateKind;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_target(false).init();

    // Bad config: one clear message per problem, then exit non-zero.
    let cfg = match Config::from_env() {
        Ok(cfg) => Arc::new(cfg),
        Err(problems) => {
            for problem in &problems {
                tracing::error!(problem = %problem, "configuration problem");
            }
            eprintln!("configuration failed with {} problem(s)", problems.len());
            std::process::exit(1);
        }
    };

    // LOGIC.md must load at startup (fail fast; Phase 3 adds MCP readiness).
    let logic = match cfg.load_logic() {
        Ok(logic) => logic,
        Err(err) => {
            tracing::error!(error = %err, "LOGIC.md not loaded");
            eprintln!("{err}");
            std::process::exit(1);
        }
    };
    tracing::info!(bytes = logic.len(), version = ?cfg.logic.version, "LOGIC.md loaded");

    let gate = match GateKind::from_config(&cfg.jev) {
        Ok(gate) => gate,
        Err(err) => {
            tracing::error!(error = %err, "JEV gate failed to start");
            eprintln!("{err}");
            std::process::exit(1);
        }
    };

    let state = Arc::new(AppState {
        cfg: Arc::clone(&cfg),
        gate,
        runner: Arc::new(StubRunner),
        ready: AtomicBool::new(false),
    });
    state.ready.store(true, Ordering::Relaxed);

    let app = router(state);
    let addr = std::net::SocketAddr::from(([0, 0, 0, 0], cfg.port));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(%addr, "adapter listening");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            let _ = sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("shutdown signal received");
}
