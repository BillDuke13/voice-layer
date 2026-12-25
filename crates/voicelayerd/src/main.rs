//! Entry point for `voicelayerd` — VoiceLayer's local pure-Rust daemon.

use std::path::PathBuf;

use clap::Parser;
use tracing::{error, info};
use voicelayer_core::{VoiceLayerConfig, config_path};
use voicelayer_host::HostEngine;
use voicelayer_storage::Storage;
use voicelayerd::{AppState, build_router_and_openapi, generate_openapi_yaml, serve_unix_socket};

#[derive(Debug, Parser)]
#[command(
    name = "voicelayerd",
    version,
    about = "VoiceLayer local voice composition daemon"
)]
struct Args {
    /// Override path to config.toml
    #[arg(long)]
    config: Option<PathBuf>,

    /// Override Unix domain socket path
    #[arg(long)]
    socket: Option<PathBuf>,

    /// Export the generated OpenAPI 3.1 YAML specification to PATH and exit
    #[arg(long)]
    export_openapi: Option<PathBuf>,
}

#[tokio::main]
async fn main() {
    let args = Args::parse();

    if let Some(export_path) = args.export_openapi {
        match generate_openapi_yaml().await {
            Ok(yaml) => {
                if let Some(parent) = export_path.parent()
                    && !parent.as_os_str().is_empty()
                {
                    let _ = std::fs::create_dir_all(parent);
                }
                if let Err(err) = std::fs::write(&export_path, yaml) {
                    eprintln!("failed to write OpenAPI YAML: {err}");
                    std::process::exit(1);
                }
                println!("Exported OpenAPI 3.1 spec to {}", export_path.display());
                return;
            }
            Err(err) => {
                eprintln!("failed to generate OpenAPI YAML: {err}");
                std::process::exit(1);
            }
        }
    }

    let explicit_cfg = args.config.is_some();
    let cfg_path = args.config.or_else(|| config_path().ok());
    let mut config = match &cfg_path {
        Some(path) if path.exists() => match VoiceLayerConfig::load_from(path) {
            Ok(cfg) => cfg,
            Err(err) => {
                eprintln!(
                    "failed to load configuration from `{}`: {err}",
                    path.display()
                );
                std::process::exit(1);
            }
        },
        Some(path) if explicit_cfg => {
            eprintln!("specified config file `{}` does not exist", path.display());
            std::process::exit(1);
        }
        _ => VoiceLayerConfig::default_with_env(),
    };
    if let Some(sock) = args.socket {
        config.daemon.socket_path_raw = Some(sock.display().to_string());
    }
    if let Err(err) = config.validate() {
        eprintln!("invalid VoiceLayer configuration: {err}");
        std::process::exit(1);
    }

    init_tracing(&config.daemon.log_level);

    let db_path = config.daemon.data_dir().join("voicelayer.db");
    let storage = match Storage::open(&db_path) {
        Ok(s) => s,
        Err(err) => {
            error!(%err, path = %db_path.display(), "failed to initialize SQLite database");
            std::process::exit(1);
        }
    };

    let socket_path = config.daemon.socket_path();
    let state = AppState::new(config, cfg_path, storage, HostEngine::native()).await;

    // Warm health cache in background so startup is instant while first `/v1/health` is fast.
    let warm_state = state.clone();
    tokio::spawn(async move {
        let _ = warm_state.refresh_health().await;
    });

    let (router, _) = build_router_and_openapi(state.clone());

    let shutdown_state = state.clone();
    let shutdown = async move {
        wait_for_shutdown_signal().await;
        info!("shutdown signal received; stopping managed inference servers");
        shutdown_state.engines.shutdown().await;
    };

    if let Err(err) = serve_unix_socket(&socket_path, router, shutdown).await {
        error!(%err, "voicelayerd exited with error");
        std::process::exit(1);
    }
}

fn init_tracing(level: &str) {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(level));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}

async fn wait_for_shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}
