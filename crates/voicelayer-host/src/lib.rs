//! Cross-platform OS host adapters for text injection, focused context, and global hotkeys.

pub mod clipboard;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod terminal;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use tokio::sync::broadcast;
use voicelayer_core::{
    FocusedAppContext, HostCapabilities, HotkeySettings, InjectRequest, InjectTarget,
    InjectionMethod, InjectionPlan, InjectionReceipt, InjectionSettings,
};

/// Errors returned by OS host adapters and terminal injection channels.
#[derive(Debug, thiserror::Error)]
pub enum HostError {
    #[error("AT-SPI2 error: {0}")]
    Atspi(String),
    #[error("XDG Desktop Portal error: {0}")]
    Portal(String),
    #[error("macOS accessibility/pasteboard error: {0}")]
    MacOs(String),
    #[error("clipboard error: {0}")]
    Clipboard(String),
    #[error("terminal injection error: {0}")]
    Terminal(String),
    #[error("host capability unavailable: {0}")]
    Unavailable(String),
}

/// Logical desktop hotkey actions triggered by OS global shortcut listeners.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    ToggleDictation,
    PushToTalkPress,
    PushToTalkRelease,
    QuickAction,
    PasteLast,
}

/// Event emitted over a broadcast channel when a global shortcut fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyEvent {
    pub action: HotkeyAction,
}

/// Platform-specific host adapter interface (mockable in tests).
pub trait HostAdapter: Send + Sync {
    fn capabilities<'a>(&'a self) -> Pin<Box<dyn Future<Output = HostCapabilities> + Send + 'a>>;

    fn focused_context<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<FocusedAppContext, HostError>> + Send + 'a>>;

    fn inject_gui<'a>(
        &'a self,
        plan: &'a InjectionPlan,
        settings: &'a InjectionSettings,
    ) -> Pin<Box<dyn Future<Output = Result<InjectionReceipt, HostError>> + Send + 'a>>;
}

/// Fallback adapter for non-Linux/non-macOS platforms.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[derive(Default)]
pub struct FallbackHostAdapter;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
impl HostAdapter for FallbackHostAdapter {
    fn capabilities<'a>(&'a self) -> Pin<Box<dyn Future<Output = HostCapabilities> + Send + 'a>> {
        Box::pin(async move {
            let clipboard_available = clipboard::probe_clipboard_available().await;
            HostCapabilities {
                platform: std::env::consts::OS.to_owned(),
                session_type: "unknown".to_owned(),
                atspi_available: false,
                portal_global_shortcuts: false,
                portal_remote_desktop: false,
                macos_accessibility_granted: false,
                macos_input_monitoring_granted: false,
                clipboard_available,
                preferred_injection: if clipboard_available {
                    "clipboard_only".to_owned()
                } else {
                    "none".to_owned()
                },
                notes: vec!["Running on fallback host adapter (clipboard only).".to_owned()],
            }
        })
    }

    fn focused_context<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<FocusedAppContext, HostError>> + Send + 'a>> {
        Box::pin(async { Ok(FocusedAppContext::default()) })
    }

    fn inject_gui<'a>(
        &'a self,
        plan: &'a InjectionPlan,
        _settings: &'a InjectionSettings,
    ) -> Pin<Box<dyn Future<Output = Result<InjectionReceipt, HostError>> + Send + 'a>> {
        Box::pin(async move {
            clipboard::write_clipboard_text(&plan.payload).await?;
            Ok(InjectionReceipt {
                delivered: true,
                method: InjectionMethod::ClipboardOnly,
                target: plan.target.clone(),
                chars_injected: plan.payload.chars().count(),
                clipboard_restored: false,
                elapsed_ms: 0,
                focused_app: None,
                detail: Some("copied to clipboard (fallback host)".to_owned()),
            })
        })
    }
}

/// High-level injection and desktop context engine owned by `voicelayerd`.
#[derive(Clone)]
pub struct HostEngine {
    adapter: Arc<dyn HostAdapter>,
}

impl HostEngine {
    /// Construct the native platform host engine for the current OS.
    pub fn native() -> Self {
        #[cfg(target_os = "linux")]
        let adapter: Arc<dyn HostAdapter> = Arc::new(linux::LinuxHostAdapter::new());
        #[cfg(target_os = "macos")]
        let adapter: Arc<dyn HostAdapter> = Arc::new(macos::MacosHostAdapter::new());
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let adapter: Arc<dyn HostAdapter> = Arc::new(FallbackHostAdapter);
        Self { adapter }
    }

    /// Construct a host engine backed by a custom or mock adapter (for tests).
    pub fn with_adapter(adapter: Arc<dyn HostAdapter>) -> Self {
        Self { adapter }
    }

    /// Query host capabilities and permission diagnostics.
    pub async fn capabilities(&self) -> HostCapabilities {
        self.adapter.capabilities().await
    }

    /// Inspect the currently focused desktop window and selected text.
    pub async fn focused_context(&self) -> Result<FocusedAppContext, HostError> {
        self.adapter.focused_context().await
    }

    /// Build a deterministic dry-run [`InjectionPlan`] without mutating host state.
    pub fn plan(&self, request: &InjectRequest, settings: &InjectionSettings) -> InjectionPlan {
        let mut effective = request.clone();
        if effective.restore_clipboard.is_none() {
            effective.restore_clipboard = Some(settings.restore_clipboard);
        }
        InjectionPlan::from_request(&effective)
    }

    /// Execute an [`InjectRequest`] through the appropriate terminal or GUI host channel.
    pub async fn execute(
        &self,
        request: &InjectRequest,
        settings: &InjectionSettings,
    ) -> Result<InjectionReceipt, HostError> {
        let plan = self.plan(request, settings);
        match plan.target {
            InjectTarget::TerminalTmux => terminal::inject_tmux(&plan).await,
            InjectTarget::TerminalWezterm => terminal::inject_wezterm(&plan).await,
            InjectTarget::TerminalKittyRemote => terminal::inject_kitty(&plan).await,
            InjectTarget::TerminalBracketedPaste => {
                // Bracketed-paste sequence is copied to clipboard or returned for terminal paste.
                clipboard::write_clipboard_text(&plan.payload).await?;
                Ok(InjectionReceipt {
                    delivered: true,
                    method: InjectionMethod::ClipboardOnly,
                    target: InjectTarget::TerminalBracketedPaste,
                    chars_injected: plan.payload.chars().count(),
                    clipboard_restored: false,
                    elapsed_ms: 0,
                    focused_app: None,
                    detail: Some("staged bracketed-paste sequence on clipboard".to_owned()),
                })
            }
            InjectTarget::Auto
            | InjectTarget::GuiAccessible
            | InjectTarget::GuiClipboard
            | InjectTarget::ClipboardOnly => self.adapter.inject_gui(&plan, settings).await,
        }
    }
}

/// Keeps OS-native global hotkey registrations and background listener tasks alive.
pub struct GlobalHotkeyGuard {
    #[cfg(not(target_os = "macos"))]
    _task: Option<tokio::task::JoinHandle<()>>,
    #[cfg(target_os = "macos")]
    _thread: Option<std::thread::JoinHandle<()>>,
    #[cfg(target_os = "macos")]
    _manager: Option<global_hotkey::GlobalHotKeyManager>,
}

/// Spawn the OS-native global hotkey listener (XDG `GlobalShortcuts` on Linux, `global-hotkey` on macOS).
///
/// On macOS, call this on the main thread (where the AppKit/Carbon event loop runs) and keep the
/// returned [`GlobalHotkeyGuard`] alive for the duration of the application.
pub fn spawn_global_hotkeys(
    settings: HotkeySettings,
) -> (broadcast::Receiver<HotkeyEvent>, GlobalHotkeyGuard) {
    let (tx, rx) = broadcast::channel(64);
    #[cfg(target_os = "linux")]
    {
        let handle = linux::portal::spawn_global_shortcuts_listener(settings, tx);
        (
            rx,
            GlobalHotkeyGuard {
                _task: Some(handle),
            },
        )
    }
    #[cfg(target_os = "macos")]
    {
        let (manager, handle) = macos::spawn_macos_hotkeys(settings, tx);
        (
            rx,
            GlobalHotkeyGuard {
                _thread: handle,
                _manager: manager,
            },
        )
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (settings, tx);
        (rx, GlobalHotkeyGuard { _task: None })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct MockAdapter {
        seen_plans: Mutex<Vec<InjectionPlan>>,
    }

    impl HostAdapter for MockAdapter {
        fn capabilities<'a>(
            &'a self,
        ) -> Pin<Box<dyn Future<Output = HostCapabilities> + Send + 'a>> {
            Box::pin(async {
                HostCapabilities {
                    platform: "mock".to_owned(),
                    session_type: "mock".to_owned(),
                    atspi_available: true,
                    portal_global_shortcuts: true,
                    portal_remote_desktop: true,
                    macos_accessibility_granted: false,
                    macos_input_monitoring_granted: false,
                    clipboard_available: true,
                    preferred_injection: "atspi_editable_text".to_owned(),
                    notes: Vec::new(),
                }
            })
        }

        fn focused_context<'a>(
            &'a self,
        ) -> Pin<Box<dyn Future<Output = Result<FocusedAppContext, HostError>> + Send + 'a>>
        {
            Box::pin(async {
                Ok(FocusedAppContext {
                    app_id: Some("org.gnome.TextEditor".to_owned()),
                    app_name: Some("Text Editor".to_owned()),
                    window_title: Some("notes.md".to_owned()),
                    is_terminal: false,
                    editable: true,
                    selected_text: Some("draft paragraph".to_owned()),
                })
            })
        }

        fn inject_gui<'a>(
            &'a self,
            plan: &'a InjectionPlan,
            _settings: &'a InjectionSettings,
        ) -> Pin<Box<dyn Future<Output = Result<InjectionReceipt, HostError>> + Send + 'a>>
        {
            let captured = plan.clone();
            self.seen_plans.lock().unwrap().push(captured);
            Box::pin(async move {
                Ok(InjectionReceipt {
                    delivered: true,
                    method: InjectionMethod::AtspiEditableText,
                    target: plan.target.clone(),
                    chars_injected: plan.payload.chars().count(),
                    clipboard_restored: false,
                    elapsed_ms: 2,
                    focused_app: Some("Text Editor".to_owned()),
                    detail: None,
                })
            })
        }
    }

    #[tokio::test]
    async fn host_engine_plans_bracketed_paste_without_auto_submit_and_executes_gui() {
        let mock = Arc::new(MockAdapter::default());
        let engine = HostEngine::with_adapter(mock.clone());
        let settings = InjectionSettings::default();

        let term_plan = engine.plan(
            &InjectRequest {
                target: InjectTarget::TerminalBracketedPaste,
                text: "rm -rf /tmp/demo".to_owned(),
                target_id: None,
                auto_submit: false,
                restore_clipboard: None,
            },
            &settings,
        );
        assert!(term_plan.payload.starts_with("\u{1b}[200~"));
        assert!(term_plan.payload.ends_with("\u{1b}[201~"));
        assert!(!term_plan.auto_submit);

        let receipt = engine
            .execute(
                &InjectRequest {
                    target: InjectTarget::Auto,
                    text: "Hello VoiceLayer".to_owned(),
                    target_id: None,
                    auto_submit: false,
                    restore_clipboard: None,
                },
                &settings,
            )
            .await
            .unwrap();
        assert!(receipt.delivered);
        assert_eq!(receipt.method, InjectionMethod::AtspiEditableText);
        assert_eq!(receipt.chars_injected, 16);
        assert_eq!(mock.seen_plans.lock().unwrap().len(), 1);
    }
}
