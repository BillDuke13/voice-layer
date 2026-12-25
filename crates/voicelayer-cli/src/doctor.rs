//! Human-readable formatting for `vl doctor` and `vl providers`.

use voicelayer_core::{AudioDeviceInfo, ComponentStatus, HealthResponse, ProviderDescriptor};

pub fn format_doctor_report(health: &HealthResponse, devices: &[AudioDeviceInfo]) -> String {
    let mut out = String::new();
    out.push_str(&format!("VoiceLayer Doctor (v{})\n", health.version));
    out.push_str(&format!(
        "  Overall status : {}\n",
        status_badge(health.status)
    ));
    out.push_str(&format!("  Daemon socket  : {}\n", health.socket_path));
    out.push_str(&format!("  Data directory : {}\n\n", health.data_dir));

    out.push_str("Hardware Profile:\n");
    out.push_str(&format!(
        "  Platform       : {}/{} ({} CPU cores)\n",
        health.hardware.os, health.hardware.arch, health.hardware.cpu_cores
    ));
    out.push_str(&format!(
        "  Accelerators   : {}\n",
        health.hardware.accelerators.join(", ")
    ));
    out.push_str(&format!(
        "  Recommended    : {} ({})\n\n",
        health.hardware.recommended_asr_engine, health.hardware.recommended_asr_model
    ));

    out.push_str("Audio Input Devices:\n");
    if devices.is_empty() {
        out.push_str("  (none detected)\n");
    } else {
        for dev in devices {
            let mark = if dev.is_default { "*" } else { " " };
            let rate = dev
                .sample_rate
                .map(|r| format!("{r} Hz"))
                .unwrap_or_else(|| "unknown rate".to_owned());
            let ch = dev
                .channels
                .map(|c| format!("{c}ch"))
                .unwrap_or_else(|| "?ch".to_owned());
            out.push_str(&format!("  [{mark}] {} ({rate}, {ch})\n", dev.name));
        }
    }
    out.push('\n');

    out.push_str("Host Integration:\n");
    out.push_str(&format!(
        "  Platform/Session : {} / {}\n",
        health.host.platform, health.host.session_type
    ));
    out.push_str(&format!(
        "  Preferred inject : {}\n",
        health.host.preferred_injection
    ));
    out.push_str(&format!(
        "  Clipboard        : {}\n",
        yes_no(health.host.clipboard_available)
    ));
    if health.host.platform == "linux" {
        out.push_str(&format!(
            "  AT-SPI2 bus      : {}\n",
            yes_no(health.host.atspi_available)
        ));
        out.push_str(&format!(
            "  XDG GlobalKeys   : {}\n",
            yes_no(health.host.portal_global_shortcuts)
        ));
        out.push_str(&format!(
            "  XDG RemoteDesk   : {}\n",
            yes_no(health.host.portal_remote_desktop)
        ));
    } else if health.host.platform == "macos" {
        out.push_str(&format!(
            "  Accessibility    : {}\n",
            yes_no(health.host.macos_accessibility_granted)
        ));
        out.push_str(&format!(
            "  Input Monitoring : {}\n",
            yes_no(health.host.macos_input_monitoring_granted)
        ));
    }
    for note in &health.host.notes {
        out.push_str(&format!("  Note             : {note}\n"));
    }
    out.push('\n');

    out.push_str("Inference Providers:\n");
    for p in &health.providers {
        let model = p.active_model.as_deref().unwrap_or("-");
        let detail = p
            .detail
            .as_deref()
            .map(|d| format!(" — {d}"))
            .unwrap_or_default();
        out.push_str(&format!(
            "  - {:<16} [{:?}] {:<12} model={}{}\n",
            p.id,
            p.kind,
            status_badge(p.status),
            model,
            detail
        ));
    }

    out
}

pub fn format_providers_table(providers: &[ProviderDescriptor]) -> String {
    let mut out = String::new();
    out.push_str("ID               KIND   LOCAL  STREAM  NAME\n");
    for p in providers {
        out.push_str(&format!(
            "{:<16} {:<6} {:<6} {:<7} {}\n",
            p.id,
            format!("{:?}", p.kind).to_ascii_lowercase(),
            yes_no(p.local),
            yes_no(p.capabilities.streaming_output || p.capabilities.streaming_input),
            p.display_name
        ));
    }
    out
}

fn status_badge(status: ComponentStatus) -> &'static str {
    match status {
        ComponentStatus::Ready => "READY",
        ComponentStatus::Degraded => "DEGRADED",
        ComponentStatus::Unconfigured => "UNCONFIGURED",
        ComponentStatus::Unavailable => "UNAVAILABLE",
    }
}

fn yes_no(flag: bool) -> &'static str {
    if flag { "yes" } else { "no" }
}
