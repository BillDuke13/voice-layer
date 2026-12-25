//! Pure-Rust local daemon serving the `/v1` HTTP + SSE API over a Unix domain socket.

pub mod api;
pub mod dictation;
pub mod events;
pub mod state;
pub mod workflows;

use std::future::Future;
use std::path::Path;

use axum::Router;
use tokio::net::UnixListener;
use tracing::info;

pub use api::{ApiDoc, build_router_and_openapi, generate_openapi_yaml};
pub use state::AppState;

#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("storage error: {0}")]
    Storage(#[from] voicelayer_storage::StorageError),
    #[error("configuration error: {0}")]
    Config(#[from] voicelayer_core::ConfigError),
}

/// Bind an owner-only (`0700` dir / `0600` socket) Unix domain socket and serve `router`
/// until `shutdown` resolves.
pub async fn serve_unix_socket(
    socket_path: &Path,
    router: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), DaemonError> {
    if let Some(parent) = socket_path.parent() {
        std::fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    if socket_path.exists() {
        let _ = std::fs::remove_file(socket_path);
    }

    let listener = UnixListener::bind(socket_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600))?;
    }

    info!(socket = %socket_path.display(), "voicelayerd listening on Unix domain socket");
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown)
        .await?;

    let _ = std::fs::remove_file(socket_path);
    Ok(())
}
