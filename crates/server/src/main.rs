//! Server binary for the Dutch Blitz REST API.

use anyhow::{Context, Result};
use tokio::{net::TcpListener, signal};
use tracing::{info, warn};
use tracing_subscriber::{fmt, EnvFilter};

use dutch_blitz_server::{build_app, config_from_args, AppState, GameRegistry};

#[tokio::main]
async fn main() -> Result<()> {
    let config = config_from_args(std::env::args())?;
    init_tracing();

    tokio::fs::create_dir_all(config.log_dir())
        .await
        .with_context(|| format!("create log directory {}", config.log_dir().display()))?;

    let listener = TcpListener::bind(config.bind())
        .await
        .with_context(|| format!("bind HTTP listener to {}", config.bind()))?;

    info!(
        bind = %config.bind(),
        bound = %listener.local_addr()?,
        log_dir = %config.log_dir().display(),
        start_timeout_ms = config.start_timeout().as_millis(),
        stall_grace_ms = config.stall_grace().as_millis(),
        seed_configured = config.default_seed().is_some(),
        "server starting"
    );

    let app = build_app(AppState::new(config, GameRegistry::new()));
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("serve HTTP requests")?;

    Ok(())
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    fmt()
        .json()
        .with_env_filter(filter)
        .with_target(true)
        .init();
}

async fn shutdown_signal() {
    if let Err(error) = signal::ctrl_c().await {
        warn!(error = %error, "failed to wait for shutdown signal");
        return;
    }
    info!("shutdown signal received");
}
