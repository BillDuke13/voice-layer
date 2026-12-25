//! Unified VoiceLayer configuration (`config.toml` + `VOICELAYER_*` environment overrides).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::domain::{InjectTarget, SegmentationMode};

/// Directory for runtime Unix sockets and transient capture state.
///
/// Prefers `XDG_RUNTIME_DIR` (via `directories::ProjectDirs::runtime_dir`), falling back
/// to a UID-scoped directory under the system temp directory to prevent multi-user hijacking.
pub fn default_runtime_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("voicelayer");
    }
    if let Some(dirs) = directories::ProjectDirs::from("com", "memenow", "voicelayer")
        && let Some(rt) = dirs.runtime_dir()
    {
        return rt.to_path_buf();
    }
    std::env::temp_dir().join(format!("voicelayer-{}", current_user_scope()))
}

fn current_user_scope() -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(meta) = std::fs::metadata("/proc/self") {
            return meta.uid().to_string();
        }
        if let Some(home) = std::env::var_os("HOME")
            && let Ok(meta) = std::fs::metadata(home)
        {
            return meta.uid().to_string();
        }
    }
    std::env::var("UID")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| format!("pid-{}", std::process::id()))
}

/// Default daemon control socket (`daemon.sock` under [`default_runtime_dir`]).
pub fn default_socket_path() -> PathBuf {
    default_runtime_dir().join("daemon.sock")
}

/// Default persistent application data directory (SQLite DB + downloaded models).
pub fn default_data_dir() -> PathBuf {
    directories::ProjectDirs::from("com", "memenow", "voicelayer")
        .map(|dirs| dirs.data_local_dir().to_path_buf())
        .unwrap_or_else(|| default_runtime_dir().join("data"))
}

/// Default directory for downloaded local ASR/VAD/LLM models.
pub fn default_models_dir() -> PathBuf {
    default_data_dir().join("models")
}

/// Resolve the platform `config.toml` path.
pub fn config_path() -> Result<PathBuf, ConfigError> {
    let dirs = directories::ProjectDirs::from("com", "memenow", "voicelayer")
        .ok_or(ConfigError::NoConfigDir)?;
    Ok(dirs.config_dir().join("config.toml"))
}

/// Errors encountered while reading, parsing, updating, or writing `config.toml`.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("unable to determine the platform config directory for VoiceLayer")]
    NoConfigDir,
    #[error("failed to read or write config file: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to parse config TOML: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("failed to encode config TOML: {0}")]
    Encode(#[from] toml::ser::Error),
    #[error("unknown or invalid config key `{0}`")]
    InvalidKey(String),
    #[error("invalid value `{value}` for key `{key}`: {reason}")]
    InvalidValue {
        key: String,
        value: String,
        reason: String,
    },
}

/// Unified root configuration shared across `voicelayerd`, `vl`, and `vl-desktop`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct VoiceLayerConfig {
    pub daemon: DaemonSettings,
    pub audio: AudioSettings,
    pub vad: VadSettings,
    pub asr: AsrSettings,
    pub llm: LlmSettings,
    pub injection: InjectionSettings,
    pub hotkeys: HotkeySettings,
    pub ui: UiSettings,
    pub terminal: TerminalSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct DaemonSettings {
    #[serde(rename = "socket_path")]
    pub socket_path_raw: Option<String>,
    pub data_dir: Option<String>,
    pub models_dir: Option<String>,
    pub log_level: String,
}

impl Default for DaemonSettings {
    fn default() -> Self {
        Self {
            socket_path_raw: None,
            data_dir: None,
            models_dir: None,
            log_level: "info".to_owned(),
        }
    }
}

impl DaemonSettings {
    pub fn socket_path(&self) -> PathBuf {
        self.socket_path_raw
            .as_deref()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(default_socket_path)
    }

    pub fn data_dir(&self) -> PathBuf {
        self.data_dir
            .as_deref()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(default_data_dir)
    }

    pub fn models_dir(&self) -> PathBuf {
        self.models_dir
            .as_deref()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.data_dir().join("models"))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct AudioSettings {
    /// Preferred input device name (`None` = system default microphone).
    pub input_device: Option<String>,
    /// Pre-roll ring buffer in milliseconds to prevent clipping speech onset.
    pub pre_roll_ms: u32,
    /// Safety upper bound for a single live dictation session in seconds.
    pub max_duration_secs: u32,
    /// Audio level telemetry update rate pushed over SSE (Hz).
    pub level_fps: u32,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            input_device: None,
            pre_roll_ms: 300,
            max_duration_secs: 600,
            level_fps: 30,
        }
    }
}

/// VAD backend selection.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VadEngineKind {
    #[default]
    Auto,
    SileroOnnx,
    Energy,
    Disabled,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct VadSettings {
    pub engine: VadEngineKind,
    pub model_path: Option<String>,
    pub threshold: f32,
    pub min_speech_ms: u32,
    pub min_silence_ms: u32,
    pub speech_pad_ms: u32,
    pub max_utterance_secs: u32,
}

impl Default for VadSettings {
    fn default() -> Self {
        Self {
            engine: VadEngineKind::Auto,
            model_path: None,
            threshold: 0.5,
            min_speech_ms: 250,
            min_silence_ms: 550,
            speech_pad_ms: 120,
            max_utterance_secs: 25,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct AsrSettings {
    /// Active ASR provider id (for example `whisper_server`, `whisper_native`, `onnx_parakeet`, `openai_http`).
    pub default_provider: String,
    /// Active local model id from the model registry (or explicit path).
    pub default_model: Option<String>,
    /// Default BCP-47 language tag (`None` = auto-detect).
    pub language: Option<String>,
    pub translate_to_english: bool,
    pub segmentation: SegmentationMode,
    pub whisper_server: WhisperServerSettings,
    pub openai_http: OpenAiAsrSettings,
}

impl Default for AsrSettings {
    fn default() -> Self {
        Self {
            default_provider: "whisper_server".to_owned(),
            default_model: None,
            language: None,
            translate_to_english: false,
            segmentation: SegmentationMode::VadStream,
            whisper_server: WhisperServerSettings::default(),
            openai_http: OpenAiAsrSettings::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct WhisperServerSettings {
    pub host: String,
    pub port: u16,
    pub auto_start: bool,
    pub server_bin: Option<String>,
    pub model_path: Option<String>,
    pub extra_args: Vec<String>,
    pub timeout_seconds: u64,
}

impl Default for WhisperServerSettings {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_owned(),
            port: 8188,
            auto_start: false,
            server_bin: None,
            model_path: None,
            extra_args: Vec::new(),
            timeout_seconds: 120,
        }
    }
}

impl WhisperServerSettings {
    pub fn base_url(&self) -> String {
        format!("http://{}:{}", self.host, self.port)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct OpenAiAsrSettings {
    pub endpoint: Option<String>,
    pub model: Option<String>,
    pub api_key: Option<String>,
    pub timeout_seconds: u64,
}

impl Default for OpenAiAsrSettings {
    fn default() -> Self {
        Self {
            endpoint: None,
            model: None,
            api_key: None,
            timeout_seconds: 120,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct LlmSettings {
    pub endpoint: Option<String>,
    pub model: Option<String>,
    pub api_key: Option<String>,
    pub temperature: f32,
    pub stream: bool,
    pub timeout_seconds: u64,
    pub auto_start: bool,
    pub server_bin: Option<String>,
    pub model_path: Option<String>,
    pub hf_repo: Option<String>,
    pub server_args: Vec<String>,
}

impl Default for LlmSettings {
    fn default() -> Self {
        Self {
            endpoint: None,
            model: None,
            api_key: None,
            temperature: 0.2,
            stream: true,
            timeout_seconds: 60,
            auto_start: false,
            server_bin: None,
            model_path: None,
            hf_repo: None,
            server_args: Vec::new(),
        }
    }
}

impl LlmSettings {
    pub fn is_configured(&self) -> bool {
        self.endpoint
            .as_deref()
            .is_some_and(|v| !v.trim().is_empty())
            && self.model.as_deref().is_some_and(|v| !v.trim().is_empty())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct InjectionSettings {
    pub default_target: InjectTarget,
    pub auto_inject_on_stop: bool,
    pub restore_clipboard: bool,
    pub restore_delay_ms: u64,
    pub auto_submit: bool,
}

impl Default for InjectionSettings {
    fn default() -> Self {
        Self {
            default_target: InjectTarget::Auto,
            auto_inject_on_stop: true,
            restore_clipboard: true,
            restore_delay_ms: 180,
            auto_submit: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct HotkeySettings {
    pub toggle_dictation: String,
    pub push_to_talk: String,
    pub quick_action: String,
    pub paste_last: String,
}

impl Default for HotkeySettings {
    fn default() -> Self {
        Self {
            toggle_dictation: "F9".to_owned(),
            push_to_talk: "Alt+Space".to_owned(),
            quick_action: "Super+Shift+V".to_owned(),
            paste_last: "Super+Shift+L".to_owned(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct UiSettings {
    /// `system` | `dark` | `light`
    pub theme: String,
    /// `top_center` | `bottom_center` | `top_right`
    pub hud_position: String,
    pub show_hud_waveform: bool,
    pub reduce_motion: bool,
    pub start_minimized: bool,
    pub launch_at_login: bool,
    pub default_output_language: Option<String>,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            theme: "dark".to_owned(),
            hud_position: "top_center".to_owned(),
            show_hud_waveform: true,
            reduce_motion: false,
            start_minimized: false,
            launch_at_login: false,
            default_output_language: None,
        }
    }
}

/// Action taken when `vl dictate ptt` finishes a capture.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StopAction {
    #[default]
    Inject,
    Copy,
    Save,
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct TerminalSettings {
    pub ptt_key: String,
    pub tmux_target_pane: Option<String>,
    pub wezterm_target_pane_id: Option<String>,
    pub kitty_match: Option<String>,
    pub default_stop_action: StopAction,
    pub copy_on_stop: bool,
    pub restore_clipboard_on_exit: bool,
    pub save_dir: Option<String>,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            ptt_key: "space".to_owned(),
            tmux_target_pane: None,
            wezterm_target_pane_id: None,
            kitty_match: None,
            default_stop_action: StopAction::Inject,
            copy_on_stop: false,
            restore_clipboard_on_exit: true,
            save_dir: None,
        }
    }
}

impl VoiceLayerConfig {
    /// Load `config.toml` from the default platform path and apply `VOICELAYER_*` overrides.
    pub fn load() -> Result<Self, ConfigError> {
        let path = config_path()?;
        Self::load_from(&path)
    }

    pub fn default_with_env() -> Self {
        let mut config = Self::default();
        config.apply_env_overrides();
        config
    }

    pub fn load_file_only(path: &Path) -> Result<Self, ConfigError> {
        if path.is_file() {
            Ok(toml::from_str::<Self>(&std::fs::read_to_string(path)?)?)
        } else {
            Ok(Self::default())
        }
    }

    pub fn load_from(path: &Path) -> Result<Self, ConfigError> {
        let mut config = Self::load_file_only(path)?;
        config.apply_env_overrides();
        Ok(config)
    }

    pub fn to_toml_string(&self) -> Result<String, ConfigError> {
        Ok(toml::to_string_pretty(self)?)
    }

    /// Validate security-sensitive fields and numeric bounds before applying or saving config.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let host = self.asr.whisper_server.host.trim();
        if host.is_empty()
            || host.contains("://")
            || host.chars().any(|c| {
                c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@' | '\\') || c.is_control()
            })
        {
            return Err(ConfigError::InvalidValue {
                key: "asr.whisper_server.host".to_owned(),
                value: self.asr.whisper_server.host.clone(),
                reason: "must be a bare hostname or IP address without scheme or path".to_owned(),
            });
        }
        if self.asr.whisper_server.port == 0 {
            return Err(ConfigError::InvalidValue {
                key: "asr.whisper_server.port".to_owned(),
                value: "0".to_owned(),
                reason: "port must be in 1..=65535".to_owned(),
            });
        }
        for (key, url_opt) in [
            (
                "asr.openai_http.endpoint",
                self.asr.openai_http.endpoint.as_deref(),
            ),
            ("llm.endpoint", self.llm.endpoint.as_deref()),
        ] {
            if let Some(raw) = url_opt.map(str::trim).filter(|s| !s.is_empty()) {
                let valid_scheme = raw.starts_with("http://") || raw.starts_with("https://");
                if !valid_scheme || raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
                    return Err(ConfigError::InvalidValue {
                        key: key.to_owned(),
                        value: raw.to_owned(),
                        reason: "endpoint must be a valid http:// or https:// URL".to_owned(),
                    });
                }
            }
        }
        if !(0.0..=1.0).contains(&self.vad.threshold) || !self.vad.threshold.is_finite() {
            return Err(ConfigError::InvalidValue {
                key: "vad.threshold".to_owned(),
                value: self.vad.threshold.to_string(),
                reason: "must be a finite float in 0.0..=1.0".to_owned(),
            });
        }
        if !(1..=120).contains(&self.audio.level_fps) {
            return Err(ConfigError::InvalidValue {
                key: "audio.level_fps".to_owned(),
                value: self.audio.level_fps.to_string(),
                reason: "must be in 1..=120".to_owned(),
            });
        }
        if self.audio.max_duration_secs == 0 {
            return Err(ConfigError::InvalidValue {
                key: "audio.max_duration_secs".to_owned(),
                value: "0".to_owned(),
                reason: "must be >= 1".to_owned(),
            });
        }
        Ok(())
    }

    pub fn save_to(&self, path: &Path) -> Result<(), ConfigError> {
        self.validate()?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let created = !parent.exists();
            std::fs::create_dir_all(parent)?;
            #[cfg(unix)]
            if created {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        let body = self.to_toml_string()?;
        let tmp_name = format!(
            ".{}.{}.tmp",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("config.toml"),
            uuid::Uuid::new_v4()
        );
        let tmp_path = path.with_file_name(tmp_name);
        {
            use std::io::Write as _;
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = opts.open(&tmp_path)?;
            file.write_all(body.as_bytes())?;
            file.sync_all()?;
        }
        std::fs::rename(&tmp_path, path)?;
        Ok(())
    }

    /// Set a dotted configuration key (used by `vl config set <key> <value>`).
    pub fn set_key(&mut self, key: &str, raw: &str) -> Result<(), ConfigError> {
        let opt = || {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
                None
            } else {
                Some(trimmed.to_owned())
            }
        };
        let parse_bool = || match raw.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Ok(true),
            "0" | "false" | "no" | "off" => Ok(false),
            _ => Err(ConfigError::InvalidValue {
                key: key.to_owned(),
                value: raw.to_owned(),
                reason: "expected boolean (true/false)".to_owned(),
            }),
        };

        match key {
            "daemon.socket_path" => self.daemon.socket_path_raw = opt(),
            "daemon.data_dir" => self.daemon.data_dir = opt(),
            "daemon.models_dir" => self.daemon.models_dir = opt(),
            "daemon.log_level" => self.daemon.log_level = raw.trim().to_owned(),
            "audio.input_device" => self.audio.input_device = opt(),
            "audio.pre_roll_ms" => {
                self.audio.pre_roll_ms =
                    raw.trim().parse().map_err(|_| ConfigError::InvalidValue {
                        key: key.to_owned(),
                        value: raw.to_owned(),
                        reason: "expected unsigned integer".to_owned(),
                    })?;
            }
            "vad.threshold" => {
                self.vad.threshold = raw.trim().parse().map_err(|_| ConfigError::InvalidValue {
                    key: key.to_owned(),
                    value: raw.to_owned(),
                    reason: "expected float in 0.0..=1.0".to_owned(),
                })?;
            }
            "vad.model_path" => self.vad.model_path = opt(),
            "asr.default_provider" => self.asr.default_provider = raw.trim().to_owned(),
            "asr.default_model" => self.asr.default_model = opt(),
            "asr.language" => self.asr.language = opt(),
            "asr.translate_to_english" => self.asr.translate_to_english = parse_bool()?,
            "asr.whisper_server.host" => self.asr.whisper_server.host = raw.trim().to_owned(),
            "asr.whisper_server.port" => {
                self.asr.whisper_server.port =
                    raw.trim().parse().map_err(|_| ConfigError::InvalidValue {
                        key: key.to_owned(),
                        value: raw.to_owned(),
                        reason: "expected TCP port (u16)".to_owned(),
                    })?;
            }
            "asr.whisper_server.auto_start" => self.asr.whisper_server.auto_start = parse_bool()?,
            "asr.whisper_server.server_bin" => self.asr.whisper_server.server_bin = opt(),
            "asr.whisper_server.model_path" => self.asr.whisper_server.model_path = opt(),
            "asr.openai_http.endpoint" => self.asr.openai_http.endpoint = opt(),
            "asr.openai_http.model" => self.asr.openai_http.model = opt(),
            "asr.openai_http.api_key" => self.asr.openai_http.api_key = opt(),
            "llm.endpoint" => self.llm.endpoint = opt(),
            "llm.model" => self.llm.model = opt(),
            "llm.api_key" => self.llm.api_key = opt(),
            "llm.stream" => self.llm.stream = parse_bool()?,
            "llm.auto_start" => self.llm.auto_start = parse_bool()?,
            "llm.server_bin" => self.llm.server_bin = opt(),
            "llm.model_path" => self.llm.model_path = opt(),
            "llm.hf_repo" => self.llm.hf_repo = opt(),
            "injection.auto_inject_on_stop" => self.injection.auto_inject_on_stop = parse_bool()?,
            "injection.restore_clipboard" => self.injection.restore_clipboard = parse_bool()?,
            "injection.auto_submit" => self.injection.auto_submit = parse_bool()?,
            "hotkeys.toggle_dictation" => self.hotkeys.toggle_dictation = raw.trim().to_owned(),
            "hotkeys.push_to_talk" => self.hotkeys.push_to_talk = raw.trim().to_owned(),
            "hotkeys.quick_action" => self.hotkeys.quick_action = raw.trim().to_owned(),
            "hotkeys.paste_last" => self.hotkeys.paste_last = raw.trim().to_owned(),
            "ui.theme" => self.ui.theme = raw.trim().to_owned(),
            "ui.hud_position" => self.ui.hud_position = raw.trim().to_owned(),
            "ui.show_hud_waveform" => self.ui.show_hud_waveform = parse_bool()?,
            "terminal.ptt_key" => self.terminal.ptt_key = raw.trim().to_owned(),
            "terminal.tmux_target_pane" => self.terminal.tmux_target_pane = opt(),
            "terminal.wezterm_target_pane_id" => self.terminal.wezterm_target_pane_id = opt(),
            "terminal.kitty_match" => self.terminal.kitty_match = opt(),
            "terminal.copy_on_stop" => self.terminal.copy_on_stop = parse_bool()?,
            "terminal.restore_clipboard_on_exit" => {
                self.terminal.restore_clipboard_on_exit = parse_bool()?;
            }
            "terminal.save_dir" => self.terminal.save_dir = opt(),
            "terminal.default_stop_action" => {
                self.terminal.default_stop_action = match raw.trim().to_ascii_lowercase().as_str() {
                    "inject" => StopAction::Inject,
                    "copy" => StopAction::Copy,
                    "save" => StopAction::Save,
                    "none" => StopAction::None,
                    _ => {
                        return Err(ConfigError::InvalidValue {
                            key: key.to_owned(),
                            value: raw.to_owned(),
                            reason: "expected inject | copy | save | none".to_owned(),
                        });
                    }
                };
            }
            _ => return Err(ConfigError::InvalidKey(key.to_owned())),
        }
        Ok(())
    }

    pub fn apply_env_overrides(&mut self) {
        let env = Env;
        env.string("VOICELAYER_SOCKET", &mut self.daemon.socket_path_raw);
        env.string("VOICELAYER_SOCKET_PATH", &mut self.daemon.socket_path_raw);
        env.string("VOICELAYER_DATA_DIR", &mut self.daemon.data_dir);
        env.string("VOICELAYER_MODELS_DIR", &mut self.daemon.models_dir);
        env.string_req("VOICELAYER_LOG_LEVEL", &mut self.daemon.log_level);

        env.string("VOICELAYER_AUDIO_DEVICE", &mut self.audio.input_device);
        env.string("VOICELAYER_VAD_MODEL_PATH", &mut self.vad.model_path);

        env.string_req("VOICELAYER_ASR_PROVIDER", &mut self.asr.default_provider);
        env.string("VOICELAYER_ASR_MODEL", &mut self.asr.default_model);
        env.string("VOICELAYER_ASR_LANGUAGE", &mut self.asr.language);
        env.string_req(
            "VOICELAYER_WHISPER_SERVER_HOST",
            &mut self.asr.whisper_server.host,
        );
        env.u16(
            "VOICELAYER_WHISPER_SERVER_PORT",
            &mut self.asr.whisper_server.port,
        );
        env.flag(
            "VOICELAYER_WHISPER_SERVER_AUTO_START",
            &mut self.asr.whisper_server.auto_start,
        );
        env.string(
            "VOICELAYER_WHISPER_SERVER_BIN",
            &mut self.asr.whisper_server.server_bin,
        );
        env.string(
            "VOICELAYER_WHISPER_MODEL_PATH",
            &mut self.asr.whisper_server.model_path,
        );
        env.string(
            "VOICELAYER_OPENAI_ASR_ENDPOINT",
            &mut self.asr.openai_http.endpoint,
        );
        env.string(
            "VOICELAYER_OPENAI_ASR_MODEL",
            &mut self.asr.openai_http.model,
        );
        env.string(
            "VOICELAYER_OPENAI_ASR_API_KEY",
            &mut self.asr.openai_http.api_key,
        );

        env.string("VOICELAYER_LLM_ENDPOINT", &mut self.llm.endpoint);
        env.string("VOICELAYER_LLM_MODEL", &mut self.llm.model);
        env.string("VOICELAYER_LLM_API_KEY", &mut self.llm.api_key);
        env.flag("VOICELAYER_LLM_AUTO_START", &mut self.llm.auto_start);
        env.string("VOICELAYER_LLAMA_SERVER_BIN", &mut self.llm.server_bin);
        env.string("VOICELAYER_LLAMA_MODEL_PATH", &mut self.llm.model_path);
        env.string("VOICELAYER_LLAMA_HF_REPO", &mut self.llm.hf_repo);
    }
}

struct Env;

impl Env {
    fn get(&self, key: &str) -> Option<String> {
        std::env::var(key).ok().filter(|v| !v.trim().is_empty())
    }

    fn string(&self, key: &str, target: &mut Option<String>) {
        if let Some(val) = self.get(key) {
            *target = Some(val);
        }
    }

    fn string_req(&self, key: &str, target: &mut String) {
        if let Some(val) = self.get(key) {
            *target = val;
        }
    }

    fn flag(&self, key: &str, target: &mut bool) {
        if let Some(val) = self.get(key) {
            *target = matches!(
                val.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            );
        }
    }

    fn u16(&self, key: &str, target: &mut u16) {
        if let Some(val) = self.get(key).and_then(|v| v.parse().ok()) {
            *target = val;
        }
    }
}
