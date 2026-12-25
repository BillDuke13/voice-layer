//! XDG Desktop Portal integration (RemoteDesktop synthetic paste + GlobalShortcuts PTT).

use std::time::Duration;

use ashpd::desktop::global_shortcuts::{BindShortcutsOptions, GlobalShortcuts, NewShortcut};
use ashpd::desktop::remote_desktop::{
    DeviceType, KeyState, NotifyKeyboardKeysymOptions, RemoteDesktop, SelectDevicesOptions,
    StartOptions,
};
use ashpd::desktop::{CreateSessionOptions, PersistMode, Session};
use futures_util::StreamExt;
use tokio::process::Command;
use tokio::sync::{Mutex, broadcast};
use tracing::{debug, info, warn};
use voicelayer_core::HotkeySettings;

use crate::clipboard::which_exists;
use crate::{HostError, HotkeyAction, HotkeyEvent};

const PORTAL_PROBE_TIMEOUT: Duration = Duration::from_millis(800);

// X11 KeySym constants used by org.freedesktop.portal.RemoteDesktop.NotifyKeyboardKeysym
const XK_CONTROL_L: i32 = 0xffe3;
const XK_SHIFT_L: i32 = 0xffe1;
const XK_V: i32 = 0x0076;

/// Availability summary for XDG Desktop Portals in the current desktop session.
#[derive(Debug, Clone, Copy, Default)]
pub struct PortalAvailability {
    pub global_shortcuts: bool,
    pub remote_desktop: bool,
}

/// Probe whether XDG `GlobalShortcuts` and `RemoteDesktop` portals are exposed on the session bus.
pub async fn probe_portals() -> PortalAvailability {
    let gs = tokio::time::timeout(PORTAL_PROBE_TIMEOUT, GlobalShortcuts::new())
        .await
        .ok()
        .and_then(Result::ok)
        .is_some();
    let rd = tokio::time::timeout(PORTAL_PROBE_TIMEOUT, RemoteDesktop::new())
        .await
        .ok()
        .and_then(Result::ok)
        .is_some();
    PortalAvailability {
        global_shortcuts: gs,
        remote_desktop: rd,
    }
}

struct ActiveRemoteSession {
    proxy: RemoteDesktop,
    session: Session<RemoteDesktop>,
}

/// Lazily initialized XDG `RemoteDesktop` session for Wayland synthetic paste dispatch.
pub struct PortalPasteClient {
    session: Mutex<Option<ActiveRemoteSession>>,
    restore_token: Mutex<Option<String>>,
}

impl Default for PortalPasteClient {
    fn default() -> Self {
        Self {
            session: Mutex::new(None),
            restore_token: Mutex::new(None),
        }
    }
}

impl PortalPasteClient {
    /// Dispatch a synthetic `Ctrl+V` (or `Ctrl+Shift+V` for terminal emulators) via XDG RemoteDesktop.
    pub async fn send_paste_shortcut(&self, is_terminal: bool) -> Result<(), HostError> {
        let mut guard = self.session.lock().await;
        if guard.is_none() {
            let token = self.restore_token.lock().await.clone();
            let active = open_remote_desktop_session(token.as_deref()).await?;
            if let Some(new_token) = active.1 {
                *self.restore_token.lock().await = Some(new_token);
            }
            *guard = Some(active.0);
        }

        let Some(active) = guard.as_ref() else {
            return Err(HostError::Portal(
                "remote desktop session failed to initialize".to_owned(),
            ));
        };

        let send_res = dispatch_paste_keysyms(&active.proxy, &active.session, is_terminal).await;
        if send_res.is_err() {
            // Drop cached session so the next attempt can re-establish cleanly.
            *guard = None;
        }
        send_res
    }
}

async fn open_remote_desktop_session(
    restore_token: Option<&str>,
) -> Result<(ActiveRemoteSession, Option<String>), HostError> {
    let proxy = RemoteDesktop::new()
        .await
        .map_err(|e| HostError::Portal(format!("RemoteDesktop portal unavailable: {e}")))?;
    let session = proxy
        .create_session(CreateSessionOptions::default())
        .await
        .map_err(|e| HostError::Portal(format!("RemoteDesktop CreateSession failed: {e}")))?;

    let select_opts = SelectDevicesOptions::default()
        .set_devices(DeviceType::KEYBOARD)
        .set_persist_mode(PersistMode::ExplicitlyRevoked)
        .set_restore_token(restore_token);

    proxy
        .select_devices(&session, select_opts)
        .await
        .map_err(|e| HostError::Portal(format!("RemoteDesktop SelectDevices failed: {e}")))?
        .response()
        .map_err(|e| HostError::Portal(format!("RemoteDesktop SelectDevices response: {e}")))?;

    let selected = proxy
        .start(&session, None, StartOptions::default())
        .await
        .map_err(|e| HostError::Portal(format!("RemoteDesktop Start failed: {e}")))?
        .response()
        .map_err(|e| HostError::Portal(format!("RemoteDesktop Start response: {e}")))?;

    let next_token = selected.restore_token().map(str::to_owned);
    Ok((ActiveRemoteSession { proxy, session }, next_token))
}

async fn dispatch_paste_keysyms(
    proxy: &RemoteDesktop,
    session: &Session<RemoteDesktop>,
    is_terminal: bool,
) -> Result<(), HostError> {
    let press = |sym: i32| async move {
        proxy
            .notify_keyboard_keysym(
                session,
                sym,
                KeyState::Pressed,
                NotifyKeyboardKeysymOptions::default(),
            )
            .await
            .map_err(|e| HostError::Portal(format!("keysym press {sym:#x} failed: {e}")))
    };
    let release = |sym: i32| async move {
        proxy
            .notify_keyboard_keysym(
                session,
                sym,
                KeyState::Released,
                NotifyKeyboardKeysymOptions::default(),
            )
            .await
            .map_err(|e| HostError::Portal(format!("keysym release {sym:#x} failed: {e}")))
    };

    let mut pressed = Vec::<i32>::with_capacity(3);
    let result: Result<(), HostError> = async {
        press(XK_CONTROL_L).await?;
        pressed.push(XK_CONTROL_L);
        if is_terminal {
            press(XK_SHIFT_L).await?;
            pressed.push(XK_SHIFT_L);
        }
        press(XK_V).await?;
        pressed.push(XK_V);
        tokio::time::sleep(Duration::from_millis(12)).await;
        Ok(())
    }
    .await;

    let mut release_err: Option<HostError> = None;
    for sym in pressed.into_iter().rev() {
        if let Err(err) = release(sym).await
            && release_err.is_none()
        {
            release_err = Some(err);
        }
    }
    result?;
    if let Some(err) = release_err {
        return Err(err);
    }
    Ok(())
}

/// Trigger paste via `wtype` fallback (`Ctrl+V` or `Ctrl+Shift+V`).
pub async fn send_paste_via_wtype(is_terminal: bool) -> Result<(), HostError> {
    if !which_exists("wtype") {
        return Err(HostError::Unavailable("wtype not installed".to_owned()));
    }
    let mut args = vec!["-M", "ctrl"];
    if is_terminal {
        args.extend(["-M", "shift"]);
    }
    args.extend(["-k", "v"]);
    if is_terminal {
        args.extend(["-m", "shift"]);
    }
    args.extend(["-m", "ctrl"]);

    let output = Command::new("wtype")
        .args(&args)
        .output()
        .await
        .map_err(|e| HostError::Portal(format!("wtype failed: {e}")))?;
    if !output.status.success() {
        return Err(HostError::Portal(format!(
            "wtype exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

/// Trigger paste via `ydotool` fallback (Linux evdev keycodes: LCtrl=29, LShift=42, V=47).
pub async fn send_paste_via_ydotool(is_terminal: bool) -> Result<(), HostError> {
    if !which_exists("ydotool") {
        return Err(HostError::Unavailable("ydotool not installed".to_owned()));
    }
    let seq: &[&str] = if is_terminal {
        &["key", "29:1", "42:1", "47:1", "47:0", "42:0", "29:0"]
    } else {
        &["key", "29:1", "47:1", "47:0", "29:0"]
    };
    let output = Command::new("ydotool")
        .args(seq)
        .output()
        .await
        .map_err(|e| HostError::Portal(format!("ydotool failed: {e}")))?;
    if !output.status.success() {
        return Err(HostError::Portal(format!(
            "ydotool exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

/// Spawn a background task listening to XDG `GlobalShortcuts` (`Activated` and `Deactivated`).
///
/// Emits `HotkeyAction::PushToTalkPress` on `Activated` and `HotkeyAction::PushToTalkRelease`
/// on `Deactivated`, enabling native Hold-to-Talk on GNOME 48+ / KDE 6 Wayland.
pub fn spawn_global_shortcuts_listener(
    settings: HotkeySettings,
    tx: broadcast::Sender<HotkeyEvent>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let proxy = match GlobalShortcuts::new().await {
            Ok(p) => p,
            Err(err) => {
                debug!("XDG GlobalShortcuts portal unavailable: {err}");
                return;
            }
        };
        let session = match proxy.create_session(CreateSessionOptions::default()).await {
            Ok(s) => s,
            Err(err) => {
                warn!("GlobalShortcuts CreateSession failed: {err}");
                return;
            }
        };

        let shortcuts = vec![
            NewShortcut::new("toggle_dictation", "VoiceLayer: Toggle Dictation")
                .preferred_trigger(Some(settings.toggle_dictation.as_str())),
            NewShortcut::new("push_to_talk", "VoiceLayer: Push-to-Talk (Hold)")
                .preferred_trigger(Some(settings.push_to_talk.as_str())),
            NewShortcut::new("quick_action", "VoiceLayer: Selection Quick Action")
                .preferred_trigger(Some(settings.quick_action.as_str())),
            NewShortcut::new("paste_last", "VoiceLayer: Paste Last Transcript")
                .preferred_trigger(Some(settings.paste_last.as_str())),
        ];

        if let Err(err) = proxy
            .bind_shortcuts(&session, &shortcuts, None, BindShortcutsOptions::default())
            .await
        {
            warn!("GlobalShortcuts BindShortcuts failed: {err}");
            return;
        }
        info!("XDG GlobalShortcuts portal listener active");

        let Ok(mut activated) = proxy.receive_activated().await else {
            return;
        };
        let Ok(mut deactivated) = proxy.receive_deactivated().await else {
            return;
        };

        loop {
            tokio::select! {
                Some(ev) = activated.next() => {
                    let action = match ev.shortcut_id() {
                        "toggle_dictation" => Some(HotkeyAction::ToggleDictation),
                        "push_to_talk" => Some(HotkeyAction::PushToTalkPress),
                        "quick_action" => Some(HotkeyAction::QuickAction),
                        "paste_last" => Some(HotkeyAction::PasteLast),
                        _ => None,
                    };
                    if let Some(action) = action {
                        let _ = tx.send(HotkeyEvent { action });
                    }
                }
                Some(ev) = deactivated.next() => {
                    if ev.shortcut_id() == "push_to_talk" {
                        let _ = tx.send(HotkeyEvent {
                            action: HotkeyAction::PushToTalkRelease,
                        });
                    }
                }
                else => break,
            }
        }
        let _ = session.close().await;
    })
}
