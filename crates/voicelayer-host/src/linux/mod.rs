//! Linux desktop host adapter (Ubuntu GNOME Wayland primary target).

pub mod atspi;
pub mod portal;

use std::future::Future;
use std::pin::Pin;
use std::time::Instant;

use tracing::{debug, warn};
use voicelayer_core::{
    FocusedAppContext, HostCapabilities, InjectTarget, InjectionMethod, InjectionPlan,
    InjectionReceipt, InjectionSettings,
};

use crate::clipboard::{
    probe_clipboard_available, restore_clipboard_if_unchanged, snapshot_clipboard,
    stage_transient_text, which_exists, write_clipboard_text,
};
use crate::{HostAdapter, HostError};

/// Linux host adapter prioritizing AT-SPI2 semantic insertion, then Portal clipboard paste,
/// then `wtype`/`ydotool` fallback, and finally safe clipboard copy.
#[derive(Default)]
pub struct LinuxHostAdapter {
    portal_paste: portal::PortalPasteClient,
}

impl LinuxHostAdapter {
    pub fn new() -> Self {
        Self::default()
    }

    async fn clipboard_paste_chain(
        &self,
        plan: &InjectionPlan,
        settings: &InjectionSettings,
        focused: &FocusedAppContext,
        started: Instant,
    ) -> Result<InjectionReceipt, HostError> {
        let should_restore = plan.restore_clipboard && settings.restore_clipboard;
        let snapshot = if should_restore {
            Some(snapshot_clipboard().await)
        } else {
            None
        };

        stage_transient_text(&plan.payload).await?;

        let paste_method = match self
            .portal_paste
            .send_paste_shortcut(focused.is_terminal)
            .await
        {
            Ok(()) => Some(InjectionMethod::WaylandLibeiClipboardPaste),
            Err(portal_err) => {
                debug!("RemoteDesktop portal paste unavailable ({portal_err}), trying fallbacks");
                if portal::send_paste_via_wtype(focused.is_terminal)
                    .await
                    .is_ok()
                {
                    Some(InjectionMethod::WaylandWtype)
                } else if portal::send_paste_via_ydotool(focused.is_terminal)
                    .await
                    .is_ok()
                {
                    Some(InjectionMethod::LinuxYdotoolClipboardPaste)
                } else {
                    None
                }
            }
        };

        let Some(method) = paste_method else {
            // Leave staged text in clipboard rather than restoring, so the user can press Ctrl+V.
            return Ok(InjectionReceipt {
                delivered: true,
                method: InjectionMethod::ClipboardOnly,
                target: plan.target.clone(),
                chars_injected: plan.payload.chars().count(),
                clipboard_restored: false,
                elapsed_ms: started.elapsed().as_millis() as u64,
                focused_app: focused.app_name.clone(),
                detail: Some(
                    "synthetic paste shortcut unavailable; text placed on clipboard (press Ctrl+V)"
                        .to_owned(),
                ),
            });
        };

        let clipboard_restored = if let Some(snap) = snapshot {
            restore_clipboard_if_unchanged(snap, &plan.payload, settings.restore_delay_ms).await
        } else {
            false
        };

        Ok(InjectionReceipt {
            delivered: true,
            method,
            target: plan.target.clone(),
            chars_injected: plan.payload.chars().count(),
            clipboard_restored,
            elapsed_ms: started.elapsed().as_millis() as u64,
            focused_app: focused.app_name.clone(),
            detail: None,
        })
    }
}

impl HostAdapter for LinuxHostAdapter {
    fn capabilities<'a>(&'a self) -> Pin<Box<dyn Future<Output = HostCapabilities> + Send + 'a>> {
        Box::pin(async move {
            let session_type = std::env::var("XDG_SESSION_TYPE")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| {
                    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                        "wayland".to_owned()
                    } else if std::env::var_os("DISPLAY").is_some() {
                        "x11".to_owned()
                    } else {
                        "headless".to_owned()
                    }
                });

            let (atspi_available, portals, clipboard_available) = tokio::join!(
                atspi::probe_atspi_available(),
                portal::probe_portals(),
                probe_clipboard_available()
            );

            let has_wtype = which_exists("wtype");
            let has_ydotool = which_exists("ydotool");

            let preferred_injection = if atspi_available {
                "atspi_editable_text"
            } else if portals.remote_desktop {
                "wayland_portal_clipboard_paste"
            } else if has_wtype {
                "wayland_wtype"
            } else if has_ydotool {
                "linux_ydotool_clipboard_paste"
            } else if clipboard_available {
                "clipboard_only"
            } else {
                "none"
            }
            .to_owned();

            let mut notes = Vec::new();
            if !atspi_available {
                notes.push(
                    "AT-SPI2 accessibility bus unavailable; enable GNOME toolkit-accessibility for semantic editing and selection reading.".to_owned(),
                );
            }
            if !portals.global_shortcuts {
                notes.push(
                    "XDG GlobalShortcuts portal unavailable; desktop hotkeys require xdg-desktop-portal >= 1.18.".to_owned(),
                );
            }
            if !portals.remote_desktop && !has_wtype && !has_ydotool {
                notes.push(
                    "No Wayland synthetic paste backend detected (XDG RemoteDesktop, wtype, or ydotool); injections will fall back to clipboard copy.".to_owned(),
                );
            }

            HostCapabilities {
                platform: "linux".to_owned(),
                session_type,
                atspi_available,
                portal_global_shortcuts: portals.global_shortcuts,
                portal_remote_desktop: portals.remote_desktop,
                macos_accessibility_granted: false,
                macos_input_monitoring_granted: false,
                clipboard_available,
                preferred_injection,
                notes,
            }
        })
    }

    fn focused_context<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<FocusedAppContext, HostError>> + Send + 'a>> {
        Box::pin(async move {
            match atspi::focused_context().await {
                Ok(ctx) => Ok(ctx),
                Err(err) => {
                    debug!("AT-SPI2 focused context unavailable: {err}");
                    Ok(FocusedAppContext::default())
                }
            }
        })
    }

    fn inject_gui<'a>(
        &'a self,
        plan: &'a InjectionPlan,
        settings: &'a InjectionSettings,
    ) -> Pin<Box<dyn Future<Output = Result<InjectionReceipt, HostError>> + Send + 'a>> {
        Box::pin(async move {
            let started = Instant::now();
            if plan.target == InjectTarget::ClipboardOnly {
                write_clipboard_text(&plan.payload).await?;
                return Ok(InjectionReceipt {
                    delivered: true,
                    method: InjectionMethod::ClipboardOnly,
                    target: InjectTarget::ClipboardOnly,
                    chars_injected: plan.payload.chars().count(),
                    clipboard_restored: false,
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    focused_app: None,
                    detail: Some("copied text to clipboard".to_owned()),
                });
            }

            let focused = self.focused_context().await.unwrap_or_default();

            if matches!(
                plan.target,
                InjectTarget::Auto | InjectTarget::GuiAccessible
            ) {
                match atspi::insert_editable_text(&plan.payload).await {
                    Ok(ctx) => {
                        return Ok(InjectionReceipt {
                            delivered: true,
                            method: InjectionMethod::AtspiEditableText,
                            target: plan.target.clone(),
                            chars_injected: plan.payload.chars().count(),
                            clipboard_restored: false,
                            elapsed_ms: started.elapsed().as_millis() as u64,
                            focused_app: ctx.app_name,
                            detail: Some("inserted via AT-SPI2 EditableText".to_owned()),
                        });
                    }
                    Err(err) => {
                        if plan.target == InjectTarget::GuiAccessible {
                            warn!(
                                "GuiAccessible explicitly requested but AT-SPI2 failed: {err}; degrading to clipboard paste"
                            );
                        } else {
                            debug!(
                                "AT-SPI2 direct insert skipped ({err}); falling back to clipboard paste"
                            );
                        }
                    }
                }
            }

            self.clipboard_paste_chain(plan, settings, &focused, started)
                .await
        })
    }
}
