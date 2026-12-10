//! The adapter binary: wires the framework modules into an HTTP server.
//!
//! config → MCP sessions → LOGIC.md → prompt (frozen) → JEV gate → ingress
//! with the real agent loop ([`AgentRunner`]). Every `MCP_SERVERS` entry must
//! connect and list its tools within the startup window, or we exit non-zero
//! so the task supervisor replaces us (PLAN.md Phase 3).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use framework::config::Config;
use framework::idempotency::{IdempotencyStore, MemoryStore};
use framework::ingress::{AppState, router};
use framework::jev::GateKind;
use framework::llm::openai::{OpenAiProvider, RetryPolicy};
use framework::mcpmgr::Manager;
use framework::prompt::{Prompt, cache_control_enabled};
use framework::runner::AgentRunner;
use framework::telemetry;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Phase 5: JSON logs, one line per event, targets included so the `run`
    // event (target `agent_backend::run`) is filterable in Logs Insights.
    tracing_subscriber::fmt().json().with_target(true).init();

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

    // Every MCP server must connect and answer `tools/list` within the
    // startup window; a changed tool list needs a redeploy (frozen prompt).
    let manager =
        match Manager::connect_all(&cfg.mcp_servers, &cfg.mcp_auth, cfg.budgets.tool_timeout).await
        {
            Ok(manager) => manager,
            Err(err) => {
                tracing::error!(error = %err, "MCP manager failed to start");
                eprintln!("{err}");
                std::process::exit(1);
            }
        };
    let mcp_tools = manager.tools();
    tracing::info!(
        servers = cfg.mcp_servers.len(),
        tools = mcp_tools.len(),
        "MCP sessions ready"
    );

    let gate = match GateKind::from_config(&cfg.jev, &cfg.llm) {
        Ok(gate) => gate,
        Err(err) => {
            tracing::error!(error = %err, "JEV gate failed to start");
            eprintln!("{err}");
            std::process::exit(1);
        }
    };

    // The prompt is built once and frozen: identical bytes on every request,
    // which is what provider-side prompt caching keys on.
    let provider = match OpenAiProvider::new(&cfg.llm, RetryPolicy::default()) {
        Ok(provider) => provider,
        Err(err) => {
            tracing::error!(error = %err, "LLM provider failed to start");
            eprintln!("{err}");
            std::process::exit(1);
        }
    };
    let prompt = Prompt::build(&logic, mcp_tools, cache_control_enabled(&cfg.llm.model));
    let tool_choice = match cfg.llm.tool_choice {
        framework::config::ToolChoiceMode::Auto => framework::llm::ToolChoice::Auto,
        framework::config::ToolChoiceMode::Required => framework::llm::ToolChoice::Required,
    };
    let obs = telemetry::Observability {
        logic_version: cfg.logic.version.clone(),
        prices: telemetry::Prices {
            in_per_m: cfg.llm.price_in,
            out_per_m: cfg.llm.price_out,
            cached_per_m: cfg.llm.price_cached,
        },
        redact: cfg.headers.redact.clone(),
        emf_namespace: telemetry::DEFAULT_EMF_NAMESPACE.to_string(),
    };
    let runner = AgentRunner::new(
        Arc::new(provider),
        Arc::new(prompt),
        Arc::new(manager),
        cfg.budgets.clone(),
        tool_choice,
        obs.clone(),
    );
    // Phase 5: republish the in_flight gauge as EMF every 10 s — the metric
    // the module's autoscaling policy targets.
    telemetry::spawn_in_flight_reporter(obs, std::time::Duration::from_secs(10));
    tracing::info!(
        model = %cfg.llm.model,
        fallback = ?cfg.llm.fallback_model,
        max_steps = cfg.budgets.max_steps,
        "agent runner ready"
    );

    // Phase 4: unset `IDEMPOTENCY_TABLE` runs the in-memory fake (dev);
    // production sets it and the module creates the table.
    let idem: Arc<dyn IdempotencyStore> = match cfg.idempotency.table.as_deref() {
        Some(table) => {
            match framework::idempotency::DynamoStore::new(table, cfg.idempotency.ttl_hours).await {
                Ok(store) => {
                    tracing::info!(%table, "idempotency store on DynamoDB");
                    Arc::new(store)
                }
                Err(err) => {
                    tracing::error!(error = %err, "idempotency store failed to start");
                    eprintln!("{err}");
                    std::process::exit(1);
                }
            }
        }
        None => {
            tracing::info!("idempotency store: in-memory (IDEMPOTENCY_TABLE unset)");
            Arc::new(MemoryStore::new(cfg.idempotency.ttl_hours))
        }
    };

    let state = Arc::new(AppState {
        cfg: Arc::clone(&cfg),
        gate,
        runner: Arc::new(runner),
        idem,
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
