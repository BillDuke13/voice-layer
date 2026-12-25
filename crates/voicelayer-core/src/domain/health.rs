//! Generic health, hardware acceleration, audio device, and host capability snapshots.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::ProviderKind;

/// Readiness state of an individual subsystem or provider.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ComponentStatus {
    Ready,
    Degraded,
    Unconfigured,
    Unavailable,
}

/// Generic health report for any registered ASR, LLM, or VAD provider.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct ProviderHealth {
    pub id: String,
    pub kind: ProviderKind,
    pub status: ComponentStatus,
    #[serde(default)]
    pub active_model: Option<String>,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
}

/// Detected host CPU/GPU hardware accelerators used for model recommendations.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct HardwareProfile {
    pub os: String,
    pub arch: String,
    pub cpu_cores: usize,
    pub accelerators: Vec<String>,
    pub recommended_asr_engine: String,
    pub recommended_asr_model: String,
}

/// Enumerated microphone input device.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct AudioDeviceInfo {
    pub name: String,
    pub is_default: bool,
    pub sample_rate: Option<u32>,
    pub channels: Option<u16>,
}

/// OS host integration capability and permission diagnostics.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct HostCapabilities {
    pub platform: String,
    pub session_type: String,
    pub atspi_available: bool,
    pub portal_global_shortcuts: bool,
    pub portal_remote_desktop: bool,
    pub macos_accessibility_granted: bool,
    pub macos_input_monitoring_granted: bool,
    pub clipboard_available: bool,
    pub preferred_injection: String,
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Top-level response returned by `GET /v1/health` and `POST /v1/health/refresh`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct HealthResponse {
    pub status: ComponentStatus,
    pub version: String,
    pub socket_path: String,
    pub data_dir: String,
    pub audio_input_available: bool,
    pub hardware: HardwareProfile,
    pub host: HostCapabilities,
    pub providers: Vec<ProviderHealth>,
}
