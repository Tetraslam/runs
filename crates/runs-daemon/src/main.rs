use anyhow::Result;
use clap::Parser;
use runs_core::config::{AppConfig, default_config_path};
use runs_daemon::{DaemonState, api, sync};
use std::path::PathBuf;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(name = "runsd", version, about = "Local daemon for runs")]
struct Args {
    /// Path to config.toml (defaults to ~/.config/runs/config.toml)
    #[arg(long)]
    config: Option<PathBuf>,

    /// Override bind address (e.g. 127.0.0.1:4730)
    #[arg(long)]
    bind: Option<String>,

    /// Override data/cache directory
    #[arg(long)]
    data_dir: Option<PathBuf>,

    /// Disable serving the embedded Web UI (API-only mode)
    #[arg(long)]
    no_ui: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let args = Args::parse();
    let cfg_path = args.config.unwrap_or_else(default_config_path);
    let mut cfg = AppConfig::load(&cfg_path)?;
    if let Some(bind) = args.bind {
        cfg.daemon.bind = bind;
    }
    if let Some(dd) = args.data_dir {
        cfg.daemon.data_dir = Some(dd.to_string_lossy().into_owned());
    }

    let bind = cfg.daemon.bind.clone();
    let state = DaemonState::new(cfg)?;
    sync::spawn_sync_loops(state.clone());

    let router = api::build_router_with_ui(state, !args.no_ui);
    let listener = tokio::net::TcpListener::bind(&bind).await?;
    tracing::info!(bind = %bind, config = %cfg_path.display(), "runsd listening");
    axum::serve(listener, router).await?;
    Ok(())
}
