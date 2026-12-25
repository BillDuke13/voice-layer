//! Terminal multiplexer & emulator direct injection adapters (`tmux`, `WezTerm`, `Kitty`).
//!
//! All terminal adapters respect the safety invariant: commands are NEVER auto-submitted
//! unless `plan.auto_submit == true`.

use std::process::Stdio;
use std::time::Instant;

use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use voicelayer_core::{InjectTarget, InjectionMethod, InjectionPlan, InjectionReceipt};

use crate::HostError;

const KNOWN_TERMINAL_KEYWORDS: &[&str] = &[
    "terminal",
    "ptyxis",
    "foot",
    "alacritty",
    "kitty",
    "wezterm",
    "ghostty",
    "konsole",
    "tilix",
    "terminator",
    "xterm",
    "urxvt",
    "iterm",
    "warp",
    "hyper",
    "rio",
    "tmux",
    "zellij",
];

/// Heuristically determine whether the focused desktop application is a terminal emulator.
pub fn is_terminal_app(
    app_id: Option<&str>,
    app_name: Option<&str>,
    window_title: Option<&str>,
) -> bool {
    let check = |value: Option<&str>| {
        value.is_some_and(|raw| {
            let lower = raw.to_ascii_lowercase();
            KNOWN_TERMINAL_KEYWORDS.iter().any(|kw| lower.contains(kw))
        })
    };
    check(app_id) || check(app_name) || check(window_title)
}

static TMUX_BUFFER_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn validate_non_flag_target(raw: &str, kind: &str) -> Result<String, HostError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') || trimmed.chars().any(|c| c.is_control()) {
        return Err(HostError::Terminal(format!(
            "invalid {kind} target_id `{trimmed}` (must not start with `-` or contain control chars)"
        )));
    }
    Ok(trimmed.to_owned())
}

fn validate_wezterm_pane_id(raw: &str) -> Result<String, HostError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.chars().all(|c| c.is_ascii_digit()) {
        return Err(HostError::Terminal(format!(
            "invalid WezTerm pane_id `{trimmed}` (expected numeric pane id)"
        )));
    }
    Ok(trimmed.to_owned())
}

/// Inject text into a `tmux` pane using `load-buffer` + `paste-buffer -d -p` (bracketed paste).
pub async fn inject_tmux(plan: &InjectionPlan) -> Result<InjectionReceipt, HostError> {
    let started = Instant::now();
    let target_pane = match plan.target_id.as_deref().filter(|v| !v.trim().is_empty()) {
        Some(explicit) => validate_non_flag_target(explicit, "tmux")?,
        None => discover_tmux_pane().await?,
    };

    // Pass payload via stdin to `tmux load-buffer -` with a unique buffer name so concurrent
    // injections never collide and arbitrary quotes/newlines remain safe.
    let seq = TMUX_BUFFER_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let buffer_name = format!("voicelayer-{}-{seq}", std::process::id());
    let mut load = Command::new("tmux")
        .args(["load-buffer", "-b", &buffer_name, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| HostError::Terminal(format!("failed to spawn tmux load-buffer: {e}")))?;

    let payload = strip_trailing_submit(&plan.payload, plan.auto_submit);
    if let Some(mut stdin) = load.stdin.take() {
        stdin
            .write_all(payload.as_bytes())
            .await
            .map_err(|e| HostError::Terminal(format!("tmux load-buffer stdin error: {e}")))?;
        drop(stdin);
    }
    let load_out = load
        .wait_with_output()
        .await
        .map_err(|e| HostError::Terminal(format!("tmux load-buffer wait failed: {e}")))?;
    if !load_out.status.success() {
        return Err(HostError::Terminal(format!(
            "tmux load-buffer failed: {}",
            String::from_utf8_lossy(&load_out.stderr).trim()
        )));
    }

    // `-d` deletes buffer after paste, `-p` enables bracketed paste mode, `-r` keeps newlines raw.
    let paste_out = Command::new("tmux")
        .args([
            "paste-buffer",
            "-d",
            "-p",
            "-r",
            "-b",
            &buffer_name,
            "-t",
            &target_pane,
        ])
        .output()
        .await
        .map_err(|e| HostError::Terminal(format!("failed to run tmux paste-buffer: {e}")))?;
    if !paste_out.status.success() {
        let _ = Command::new("tmux")
            .args(["delete-buffer", "-b", &buffer_name])
            .output()
            .await;
        return Err(HostError::Terminal(format!(
            "tmux paste-buffer failed: {}",
            String::from_utf8_lossy(&paste_out.stderr).trim()
        )));
    }

    if plan.auto_submit {
        let enter_out = Command::new("tmux")
            .args(["send-keys", "-t", &target_pane, "Enter"])
            .output()
            .await
            .map_err(|e| HostError::Terminal(format!("tmux send-keys Enter failed: {e}")))?;
        if !enter_out.status.success() {
            return Err(HostError::Terminal(format!(
                "tmux send-keys Enter returned non-zero: {}",
                String::from_utf8_lossy(&enter_out.stderr).trim()
            )));
        }
    }

    Ok(InjectionReceipt {
        delivered: true,
        method: InjectionMethod::TerminalTmux,
        target: InjectTarget::TerminalTmux,
        chars_injected: payload.chars().count(),
        clipboard_restored: false,
        elapsed_ms: started.elapsed().as_millis() as u64,
        focused_app: Some(format!("tmux:{target_pane}")),
        detail: Some(format!("pasted into tmux pane {target_pane}")),
    })
}

/// Inject text into a WezTerm pane via `wezterm cli send-text`.
pub async fn inject_wezterm(plan: &InjectionPlan) -> Result<InjectionReceipt, HostError> {
    let started = Instant::now();
    let pane_id = match plan.target_id.as_deref().filter(|v| !v.trim().is_empty()) {
        Some(explicit) => validate_wezterm_pane_id(explicit)?,
        None => discover_wezterm_pane().await?,
    };

    let mut cmd = Command::new("wezterm")
        .args(["cli", "send-text", "--pane-id", &pane_id])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| HostError::Terminal(format!("failed to spawn wezterm cli: {e}")))?;

    if let Some(mut stdin) = cmd.stdin.take() {
        stdin
            .write_all(plan.payload.as_bytes())
            .await
            .map_err(|e| HostError::Terminal(format!("wezterm stdin error: {e}")))?;
        drop(stdin);
    }

    let output = cmd
        .wait_with_output()
        .await
        .map_err(|e| HostError::Terminal(format!("wezterm cli wait failed: {e}")))?;
    if !output.status.success() {
        return Err(HostError::Terminal(format!(
            "wezterm cli send-text failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    Ok(InjectionReceipt {
        delivered: true,
        method: InjectionMethod::TerminalWezterm,
        target: InjectTarget::TerminalWezterm,
        chars_injected: plan.payload.chars().count(),
        clipboard_restored: false,
        elapsed_ms: started.elapsed().as_millis() as u64,
        focused_app: Some(format!("wezterm:{pane_id}")),
        detail: Some(format!("sent to WezTerm pane {pane_id}")),
    })
}

/// Inject text into a Kitty window via `kitten @ send-text --stdin --bracketed-paste auto`.
pub async fn inject_kitty(plan: &InjectionPlan) -> Result<InjectionReceipt, HostError> {
    let started = Instant::now();
    let mut args = vec![
        "@".to_owned(),
        "send-text".to_owned(),
        "--stdin".to_owned(),
        "--bracketed-paste".to_owned(),
        "auto".to_owned(),
    ];
    if let Some(match_expr) = plan.target_id.as_deref().filter(|v| !v.trim().is_empty()) {
        let valid = validate_non_flag_target(match_expr, "kitty")?;
        args.push("--match".to_owned());
        args.push(valid);
    }

    let mut cmd = Command::new("kitten")
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| HostError::Terminal(format!("failed to spawn kitten remote control: {e}")))?;

    if let Some(mut stdin) = cmd.stdin.take() {
        stdin
            .write_all(plan.payload.as_bytes())
            .await
            .map_err(|e| HostError::Terminal(format!("kitten stdin error: {e}")))?;
        drop(stdin);
    }

    let output = cmd
        .wait_with_output()
        .await
        .map_err(|e| HostError::Terminal(format!("kitten wait failed: {e}")))?;
    if !output.status.success() {
        return Err(HostError::Terminal(format!(
            "kitten @ send-text failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    Ok(InjectionReceipt {
        delivered: true,
        method: InjectionMethod::TerminalKitty,
        target: InjectTarget::TerminalKittyRemote,
        chars_injected: plan.payload.chars().count(),
        clipboard_restored: false,
        elapsed_ms: started.elapsed().as_millis() as u64,
        focused_app: Some("kitty".to_owned()),
        detail: Some("sent via Kitty remote control".to_owned()),
    })
}

async fn discover_tmux_pane() -> Result<String, HostError> {
    let self_pane = std::env::var("TMUX_PANE").ok();
    let output = Command::new("tmux")
        .args([
            "list-panes",
            "-a",
            "-F",
            "#{pane_id} #{pane_active} #{window_active}",
        ])
        .output()
        .await
        .map_err(|e| HostError::Terminal(format!("failed to query tmux panes: {e}")))?;
    if !output.status.success() {
        return Err(HostError::Terminal(
            "no running tmux server found (specify target_id or start tmux)".to_owned(),
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    select_tmux_pane(&stdout, self_pane.as_deref()).ok_or_else(|| {
        HostError::Terminal(
            "unable to pick a non-self tmux target pane; pass explicit target_id".to_owned(),
        )
    })
}

/// Select the best active tmux pane while avoiding self-injection into VoiceLayer's own pane.
pub(crate) fn select_tmux_pane(list_output: &str, self_pane: Option<&str>) -> Option<String> {
    let mut candidates: Vec<(String, u8)> = Vec::new();
    for line in list_output.lines() {
        let mut parts = line.split_whitespace();
        let Some(pane_id) = parts.next() else {
            continue;
        };
        if self_pane.is_some_and(|me| me == pane_id) {
            continue;
        }
        let pane_active = parts.next() == Some("1");
        let window_active = parts.next() == Some("1");
        let score = match (window_active, pane_active) {
            (true, true) => 3,
            (false, true) => 2,
            (true, false) => 1,
            (false, false) => 0,
        };
        candidates.push((pane_id.to_owned(), score));
    }
    candidates.sort_by_key(|a| std::cmp::Reverse(a.1));
    candidates.into_iter().next().map(|(id, _)| id)
}

async fn discover_wezterm_pane() -> Result<String, HostError> {
    let self_pane = std::env::var("WEZTERM_PANE").ok();
    let output = Command::new("wezterm")
        .args(["cli", "list"])
        .output()
        .await
        .map_err(|e| HostError::Terminal(format!("failed to list WezTerm panes: {e}")))?;
    if !output.status.success() {
        return Err(HostError::Terminal(
            "wezterm cli list failed (pass explicit target_id)".to_owned(),
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in stdout.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if let Some(pane_id) = cols.get(2)
            && pane_id.chars().all(|c| c.is_ascii_digit())
            && self_pane.as_deref() != Some(*pane_id)
        {
            return Ok((*pane_id).to_owned());
        }
    }
    Err(HostError::Terminal(
        "no non-self WezTerm pane found; pass explicit target_id".to_owned(),
    ))
}

fn strip_trailing_submit(payload: &str, auto_submit: bool) -> &str {
    if auto_submit {
        payload.strip_suffix('\n').unwrap_or(payload)
    } else {
        payload
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_detection_recognizes_common_emulators() {
        assert!(is_terminal_app(Some("org.gnome.Ptyxis"), None, None));
        assert!(is_terminal_app(None, Some("WezTerm"), None));
        assert!(is_terminal_app(None, Some("Ghostty"), None));
        assert!(!is_terminal_app(
            Some("org.mozilla.firefox"),
            Some("Firefox"),
            Some("GitHub")
        ));
    }

    #[test]
    fn tmux_pane_selector_avoids_self_pane_and_prefers_active() {
        let listing = "%0 1 1\n%1 0 1\n%2 1 0\n";
        assert_eq!(select_tmux_pane(listing, Some("%0")).as_deref(), Some("%2"));
        assert_eq!(select_tmux_pane(listing, None).as_deref(), Some("%0"));
        assert_eq!(select_tmux_pane("%0 1 1\n", Some("%0")), None);
    }

    #[test]
    fn target_validators_reject_flag_and_option_injection() {
        assert!(validate_non_flag_target("%3", "tmux").is_ok());
        assert!(validate_non_flag_target("id:12", "kitty").is_ok());
        assert!(validate_non_flag_target("--no-paste", "kitty").is_err());
        assert!(validate_non_flag_target("-t", "tmux").is_err());
        assert!(validate_non_flag_target("bad\nflag", "tmux").is_err());
        assert!(validate_wezterm_pane_id("42").is_ok());
        assert!(validate_wezterm_pane_id("--no-paste").is_err());
        assert!(validate_wezterm_pane_id("42;rm").is_err());
    }
}
