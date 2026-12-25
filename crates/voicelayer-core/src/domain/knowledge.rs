//! Models, personal vocabulary, snippets, presets, and searchable history types.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// Category of downloadable local model.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ModelKind {
    Asr,
    Vad,
    Llm,
}

/// Installation state for a cataloged local model.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ModelInstallState {
    Available,
    Downloading,
    Installed,
    Active,
    Failed,
}

/// Curated local model catalog entry with checksum and hardware recommendations.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct ModelSpec {
    pub id: String,
    pub display_name: String,
    pub kind: ModelKind,
    pub engine: String,
    pub description: String,
    pub languages: Vec<String>,
    pub size_bytes: u64,
    pub download_url: String,
    pub sha256: String,
    pub filename: String,
    pub license: String,
    pub recommended: bool,
    pub state: ModelInstallState,
    #[serde(default)]
    pub local_path: Option<String>,
}

/// Personal vocabulary entry used for ASR prompt biasing and post-processing normalization.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq)]
pub struct VocabularyEntry {
    pub id: Uuid,
    pub term: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default = "default_boost")]
    pub boost: f32,
    #[serde(default)]
    pub app_scope: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub created_at_millis: u64,
}

fn default_boost() -> f32 {
    1.0
}

fn default_true() -> bool {
    true
}

/// Request body for `POST /v1/vocabulary`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq)]
pub struct CreateVocabularyRequest {
    pub term: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default = "default_boost")]
    pub boost: f32,
    #[serde(default)]
    pub app_scope: Option<String>,
}

/// Spoken trigger phrase expanded into structured boilerplate text.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct Snippet {
    pub id: Uuid,
    pub trigger_phrase: String,
    pub expansion: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub created_at_millis: u64,
}

/// Request body for `POST /v1/snippets`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct CreateSnippetRequest {
    pub trigger_phrase: String,
    pub expansion: String,
    #[serde(default)]
    pub description: Option<String>,
}

/// Reusable system prompt template for compose, rewrite, or translate workflows.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct PromptPreset {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub system_prompt: String,
    pub is_builtin: bool,
    pub created_at_millis: u64,
}

/// Request body for `POST /v1/presets`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct CreatePresetRequest {
    pub name: String,
    pub kind: String,
    pub system_prompt: String,
}

/// Persisted dictation or workflow history record stored in SQLite + FTS5.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct HistoryRecord {
    pub id: Uuid,
    pub session_id: Uuid,
    pub mode: String,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    pub raw_text: String,
    pub final_text: String,
    #[serde(default)]
    pub target_app: Option<String>,
    pub duration_ms: u64,
    #[serde(default)]
    pub audio_path: Option<String>,
    pub created_at_millis: u64,
}

/// Query parameters for `GET /v1/history`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct HistoryQuery {
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub offset: Option<u32>,
}
