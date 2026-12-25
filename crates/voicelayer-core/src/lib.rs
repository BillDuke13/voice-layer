//! VoiceLayer core domain types, unified configuration, and Unix-socket HTTP/SSE client.

#[cfg(feature = "client")]
pub mod client;
pub mod config;
pub mod domain;

#[cfg(feature = "client")]
pub use client::{ClientError, DaemonClient};
pub use config::{
    AsrSettings, AudioSettings, ConfigError, DaemonSettings, HotkeySettings, InjectionSettings,
    LlmSettings, OpenAiAsrSettings, StopAction, TerminalSettings, UiSettings, VadEngineKind,
    VadSettings, VoiceLayerConfig, WhisperServerSettings, config_path, default_data_dir,
    default_models_dir, default_runtime_dir, default_socket_path,
};
pub use domain::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injection_plan_never_auto_submits_terminal_by_default() {
        let plan = InjectionPlan::from_request(&InjectRequest {
            target: InjectTarget::TerminalBracketedPaste,
            text: "cargo test --workspace".to_owned(),
            target_id: None,
            auto_submit: false,
            restore_clipboard: None,
        });
        assert_eq!(plan.payload, "\u{1b}[200~cargo test --workspace\u{1b}[201~");
        assert!(!plan.auto_submit);
        assert!(plan.restore_clipboard);
    }

    #[test]
    fn injection_plan_appends_newline_only_on_explicit_auto_submit() {
        let plan = InjectionPlan::from_request(&InjectRequest {
            target: InjectTarget::TerminalBracketedPaste,
            text: "echo hi".to_owned(),
            target_id: None,
            auto_submit: true,
            restore_clipboard: Some(false),
        });
        assert_eq!(plan.payload, "\u{1b}[200~echo hi\u{1b}[201~\n");
        assert!(plan.auto_submit);
        assert!(!plan.restore_clipboard);
    }

    #[test]
    fn config_round_trip_and_set_key_work() {
        let mut cfg = VoiceLayerConfig::default();
        cfg.set_key("asr.default_provider", "openai_http").unwrap();
        cfg.set_key("asr.language", "zh").unwrap();
        cfg.set_key("llm.endpoint", "http://127.0.0.1:8080")
            .unwrap();
        cfg.set_key("llm.model", "gemma-4").unwrap();
        cfg.set_key("injection.auto_inject_on_stop", "false")
            .unwrap();
        cfg.set_key("terminal.default_stop_action", "copy").unwrap();

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        cfg.save_to(&path).unwrap();

        let loaded = VoiceLayerConfig::load_file_only(&path).unwrap();
        assert_eq!(loaded, cfg);
        assert!(loaded.llm.is_configured());
        assert_eq!(loaded.asr.language.as_deref(), Some("zh"));
        assert!(!loaded.injection.auto_inject_on_stop);
        assert_eq!(loaded.terminal.default_stop_action, StopAction::Copy);

        // Saving directly inside an existing shared directory (e.g. /tmp) must not fail chmod.
        let shared_tmp = std::env::temp_dir().join(format!("vl-cfg-{}.toml", uuid::Uuid::new_v4()));
        cfg.save_to(&shared_tmp).unwrap();
        let _ = std::fs::remove_file(&shared_tmp);
    }
}
