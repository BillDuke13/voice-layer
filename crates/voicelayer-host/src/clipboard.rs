//! Clipboard snapshot, transient write, and safe delayed restoration.

use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tracing::debug;

use crate::HostError;

/// Captured clipboard contents prior to a VoiceLayer paste operation.
#[derive(Debug, Clone)]
pub enum ClipboardSnapshot {
    Text(String),
    #[cfg(target_os = "macos")]
    MacPasteboard(Vec<Vec<(String, Vec<u8>)>>),
    Empty,
}

/// Read the current clipboard text using `arboard` with a Wayland `wl-paste` fallback.
pub async fn read_clipboard_text() -> Result<Option<String>, HostError> {
    let arboard_res = tokio::task::spawn_blocking(|| {
        let mut cb = arboard::Clipboard::new().map_err(|e| e.to_string())?;
        match cb.get_text() {
            Ok(text) => Ok(Some(text)),
            Err(arboard::Error::ContentNotAvailable) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    })
    .await
    .map_err(|e| HostError::Clipboard(format!("clipboard worker failed: {e}")))?;

    match arboard_res {
        Ok(text) => Ok(text),
        Err(err) => {
            if std::env::var_os("WAYLAND_DISPLAY").is_some()
                && let Ok(output) = Command::new("wl-paste")
                    .arg("--no-newline")
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .output()
                    .await
                && output.status.success()
            {
                return Ok(Some(String::from_utf8_lossy(&output.stdout).into_owned()));
            }
            Err(HostError::Clipboard(err))
        }
    }
}

/// Write `text` to the system clipboard using `arboard` with a Wayland `wl-copy` fallback.
pub async fn write_clipboard_text(text: &str) -> Result<(), HostError> {
    let owned = text.to_owned();
    let arboard_res = tokio::task::spawn_blocking(move || {
        let mut cb = arboard::Clipboard::new().map_err(|e| e.to_string())?;
        cb.set_text(owned).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| HostError::Clipboard(format!("clipboard worker failed: {e}")))?;

    match arboard_res {
        Ok(()) => Ok(()),
        Err(err) => {
            if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                let mut child = Command::new("wl-copy")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .spawn()
                    .map_err(|e| HostError::Clipboard(format!("{err}; wl-copy failed: {e}")))?;
                if let Some(mut stdin) = child.stdin.take() {
                    stdin
                        .write_all(text.as_bytes())
                        .await
                        .map_err(|e| HostError::Clipboard(e.to_string()))?;
                    drop(stdin);
                }
                let status = child
                    .wait()
                    .await
                    .map_err(|e| HostError::Clipboard(e.to_string()))?;
                if status.success() {
                    return Ok(());
                }
            }
            Err(HostError::Clipboard(err))
        }
    }
}

/// Quick availability probe for clipboard access on the current session.
pub async fn probe_clipboard_available() -> bool {
    let arboard_ok = tokio::task::spawn_blocking(|| arboard::Clipboard::new().is_ok())
        .await
        .unwrap_or(false);
    if arboard_ok {
        return true;
    }
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return which_exists("wl-copy");
    }
    false
}

/// Snapshot clipboard contents before temporarily staging injected text.
pub async fn snapshot_clipboard() -> ClipboardSnapshot {
    #[cfg(target_os = "macos")]
    {
        if let Ok(Ok(items)) =
            tokio::task::spawn_blocking(crate::macos::snapshot_pasteboard_items).await
        {
            return ClipboardSnapshot::MacPasteboard(items);
        }
    }
    match read_clipboard_text().await {
        Ok(Some(text)) => ClipboardSnapshot::Text(text),
        _ => ClipboardSnapshot::Empty,
    }
}

/// Write transient text intended for a synthetic paste action.
pub async fn stage_transient_text(text: &str) -> Result<(), HostError> {
    #[cfg(target_os = "macos")]
    {
        let owned = text.to_owned();
        if let Ok(Ok(())) =
            tokio::task::spawn_blocking(move || crate::macos::write_transient_pasteboard(&owned))
                .await
        {
            return Ok(());
        }
    }
    write_clipboard_text(text).await
}

/// Restore `snapshot` after `delay_ms` if the clipboard still contains `staged_text`.
///
/// Returns `true` when the previous clipboard contents were restored.
pub async fn restore_clipboard_if_unchanged(
    snapshot: ClipboardSnapshot,
    staged_text: &str,
    delay_ms: u64,
) -> bool {
    if delay_ms > 0 {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
    }

    if let Ok(Some(current)) = read_clipboard_text().await
        && current != staged_text
    {
        debug!("skipping clipboard restore because user modified clipboard during paste");
        return false;
    }

    match snapshot {
        ClipboardSnapshot::Text(previous) => write_clipboard_text(&previous).await.is_ok(),
        #[cfg(target_os = "macos")]
        ClipboardSnapshot::MacPasteboard(items) => {
            tokio::task::spawn_blocking(move || crate::macos::restore_pasteboard_items(&items))
                .await
                .ok()
                .and_then(Result::ok)
                .is_some()
        }
        ClipboardSnapshot::Empty => false,
    }
}

pub(crate) fn which_exists(binary: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| {
        let candidate = dir.join(binary);
        candidate.is_file()
    })
}
