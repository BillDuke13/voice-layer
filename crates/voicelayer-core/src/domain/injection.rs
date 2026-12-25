//! Host text injection planning, execution receipts, and focused application context.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// ANSI bracketed-paste start escape sequence (`ESC[200~`).
pub const BRACKETED_PASTE_START: &str = "\u{1b}[200~";

/// ANSI bracketed-paste end escape sequence (`ESC[201~`).
pub const BRACKETED_PASTE_END: &str = "\u{1b}[201~";

/// Destination host surface requested for text injection.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InjectTarget {
    /// Automatically choose the best available semantic or clipboard channel for the focused app.
    #[default]
    Auto,
    /// Prefer semantic accessibility text insertion (Linux AT-SPI2 / macOS AXUIElement).
    GuiAccessible,
    /// Clipboard write + synthetic paste shortcut with original clipboard restoration.
    GuiClipboard,
    /// Copy to system clipboard only without triggering paste.
    ClipboardOnly,
    /// Wrap text in ANSI bracketed-paste control sequences.
    TerminalBracketedPaste,
    /// Deliver text directly into a tmux pane (`target_id` = pane id such as `%2`).
    TerminalTmux,
    /// Deliver text directly into a WezTerm pane (`target_id` = numeric pane id).
    TerminalWezterm,
    /// Deliver text directly into a Kitty target (`target_id` = match expression).
    TerminalKittyRemote,
}

/// Concrete transport mechanism that actually delivered an injection.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InjectionMethod {
    AtspiEditableText,
    WaylandLibeiClipboardPaste,
    WaylandWtype,
    LinuxYdotoolClipboardPaste,
    MacosAxDirect,
    MacosPasteboardCgEvent,
    TerminalTmux,
    TerminalWezterm,
    TerminalKitty,
    ClipboardOnly,
    DryRunPlan,
}

/// Request body for `POST /v1/inject/plan` and `POST /v1/inject/execute`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct InjectRequest {
    #[serde(default)]
    pub target: InjectTarget,
    pub text: String,
    /// Explicit terminal target selector (tmux pane id, WezTerm pane id, or Kitty match).
    #[serde(default)]
    pub target_id: Option<String>,
    /// Never submit commands automatically unless explicitly requested.
    #[serde(default)]
    pub auto_submit: bool,
    /// Override whether the previous clipboard contents are restored after paste.
    #[serde(default)]
    pub restore_clipboard: Option<bool>,
}

/// Formatted payload ready to hand to a host injection adapter.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct InjectionPlan {
    pub target: InjectTarget,
    #[serde(default)]
    pub target_id: Option<String>,
    pub payload: String,
    pub auto_submit: bool,
    pub restore_clipboard: bool,
}

impl InjectionPlan {
    /// Build a host-ready injection plan from `request`.
    ///
    /// Terminal bracketed paste wraps `text` in `ESC[200~` / `ESC[201~` and appends `\n`
    /// only when `auto_submit` is explicitly `true`.
    pub fn from_request(request: &InjectRequest) -> Self {
        let payload = match request.target {
            InjectTarget::TerminalBracketedPaste => {
                // Strip embedded bracketed-paste delimiters so untrusted text cannot escape
                // paste mode and execute trailing newlines as shell commands.
                let safe_text = request
                    .text
                    .replace(BRACKETED_PASTE_END, "")
                    .replace(BRACKETED_PASTE_START, "");
                let suffix = if request.auto_submit { "\n" } else { "" };
                format!("{BRACKETED_PASTE_START}{safe_text}{BRACKETED_PASTE_END}{suffix}")
            }
            InjectTarget::TerminalKittyRemote
            | InjectTarget::TerminalTmux
            | InjectTarget::TerminalWezterm => {
                if request.auto_submit {
                    format!("{}\n", request.text)
                } else {
                    request.text.clone()
                }
            }
            InjectTarget::Auto
            | InjectTarget::GuiAccessible
            | InjectTarget::GuiClipboard
            | InjectTarget::ClipboardOnly => request.text.clone(),
        };

        Self {
            target: request.target.clone(),
            target_id: request.target_id.clone(),
            payload,
            auto_submit: request.auto_submit,
            restore_clipboard: request.restore_clipboard.unwrap_or(true),
        }
    }
}

/// Receipt emitted after executing a host text injection.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct InjectionReceipt {
    pub delivered: bool,
    pub method: InjectionMethod,
    pub target: InjectTarget,
    pub chars_injected: usize,
    pub clipboard_restored: bool,
    pub elapsed_ms: u64,
    #[serde(default)]
    pub focused_app: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
}

/// Snapshot of the currently focused desktop application and active selection.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct FocusedAppContext {
    #[serde(default)]
    pub app_id: Option<String>,
    #[serde(default)]
    pub app_name: Option<String>,
    #[serde(default)]
    pub window_title: Option<String>,
    pub is_terminal: bool,
    pub editable: bool,
    #[serde(default)]
    pub selected_text: Option<String>,
}
