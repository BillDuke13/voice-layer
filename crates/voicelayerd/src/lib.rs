//! Pure-Rust local daemon serving the `/v1` HTTP + SSE API over a Unix domain socket.

pub mod api;
pub mod dictation;
pub mod events;
pub mod state;
pub mod workflows;

use std::future::Future;
use std::io;
use std::path::Path;

use axum::Router;
use tokio::net::{UnixListener, UnixStream};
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

#[cfg(unix)]
fn current_euid() -> u32 {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: geteuid has no preconditions and takes no arguments.
    unsafe { geteuid() }
}

/// Bind an owner-only (`0700` dir / `0600` socket) Unix domain socket and serve `router`
/// until `shutdown` resolves.
pub async fn serve_unix_socket(
    socket_path: &Path,
    router: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), DaemonError> {
    if let Some(parent) = socket_path.parent()
        && !parent.as_os_str().is_empty()
    {
        if parent.symlink_metadata().is_err() {
            std::fs::create_dir_all(parent)?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            let meta = std::fs::symlink_metadata(parent)?;
            if !meta.file_type().is_dir() {
                return Err(DaemonError::Io(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "socket parent `{}` is not a regular directory (refusing symlink or non-dir)",
                        parent.display()
                    ),
                )));
            }
            let uid = current_euid();
            if meta.uid() != uid {
                return Err(DaemonError::Io(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "socket parent `{}` is owned by uid {}, expected current uid {}",
                        parent.display(),
                        meta.uid(),
                        uid
                    ),
                )));
            }
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
        }
    }

    if let Ok(meta) = std::fs::symlink_metadata(socket_path) {
        if meta.file_type().is_symlink() || meta.file_type().is_dir() {
            return Err(DaemonError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "refusing to replace non-socket path `{}`",
                    socket_path.display()
                ),
            )));
        }
        // Probe whether another live daemon already owns this socket before unlinking.
        if UnixStream::connect(socket_path).await.is_ok() {
            return Err(DaemonError::Io(io::Error::new(
                io::ErrorKind::AddrInUse,
                format!(
                    "another voicelayerd instance is already listening on `{}`",
                    socket_path.display()
                ),
            )));
        }
        std::fs::remove_file(socket_path)?;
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
