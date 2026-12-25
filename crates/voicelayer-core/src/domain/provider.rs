//! Extensible provider descriptor and capability taxonomy.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Capability category served by a provider.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Asr,
    Llm,
    Vad,
    HostAdapter,
}

/// Runtime capability flags advertised by a provider.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct ProviderCapabilities {
    #[serde(default)]
    pub streaming_input: bool,
    #[serde(default)]
    pub streaming_output: bool,
    #[serde(default)]
    pub translate_to_english: bool,
    #[serde(default)]
    pub initial_prompt_bias: bool,
    #[serde(default)]
    pub word_timestamps: bool,
    #[serde(default)]
    pub accelerators: Vec<String>,
}

/// Catalog entry returned by `GET /v1/providers`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct ProviderDescriptor {
    pub id: String,
    pub display_name: String,
    pub kind: ProviderKind,
    /// Underlying engine family (for example `whisper_server`, `whisper_native`, `onnx_parakeet`, `openai_http`).
    pub engine: String,
    /// `true` when execution stays on the local host.
    pub local: bool,
    /// `true` when usable right now without extra setup.
    pub available: bool,
    pub capabilities: ProviderCapabilities,
    /// SPDX license identifier, or `system` / `user_supplied`.
    pub license: String,
    #[serde(default)]
    pub detail: Option<String>,
}
