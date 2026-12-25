//! Compose, rewrite, translate, selection-action, and RFC 9457 error types.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::{InjectTarget, InjectionReceipt, SessionMode};

/// Preset prompt archetype for `POST /v1/workflows/compose`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CompositionArchetype {
    Email,
    CoverLetter,
    DailyReport,
    Issue,
    PullRequestDescription,
    Prompt,
    TechnicalSummary,
    Custom,
}

/// Request body for `POST /v1/workflows/compose`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct ComposeRequest {
    pub spoken_prompt: String,
    #[serde(default)]
    pub archetype: Option<CompositionArchetype>,
    #[serde(default)]
    pub preset_id: Option<String>,
    #[serde(default)]
    pub output_language: Option<String>,
    #[serde(default)]
    pub stream: bool,
}

/// Target transformation style for `POST /v1/workflows/rewrite`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RewriteStyle {
    MoreFormal,
    Shorter,
    Politer,
    MoreTechnical,
    FixGrammar,
    Translate,
    Custom,
}

/// Request body for `POST /v1/workflows/rewrite`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct RewriteRequest {
    pub source_text: String,
    pub style: RewriteStyle,
    #[serde(default)]
    pub instruction: Option<String>,
    #[serde(default)]
    pub preset_id: Option<String>,
    #[serde(default)]
    pub output_language: Option<String>,
    #[serde(default)]
    pub stream: bool,
}

/// Request body for `POST /v1/workflows/translate`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct TranslateRequest {
    pub source_text: String,
    pub target_language: String,
    #[serde(default)]
    pub preserve_formatting: bool,
    #[serde(default)]
    pub stream: bool,
}

/// Request body for `POST /v1/workflows/selection-action`.
///
/// Reads the currently selected text from the focused host application (or uses
/// `source_text` when explicitly provided), transforms it with the configured LLM
/// according to `instruction`, and optionally replaces the selection in place.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct SelectionActionRequest {
    pub instruction: String,
    #[serde(default)]
    pub source_text: Option<String>,
    #[serde(default)]
    pub output_language: Option<String>,
    #[serde(default)]
    pub auto_inject: bool,
    #[serde(default)]
    pub target: Option<InjectTarget>,
    #[serde(default)]
    pub stream: bool,
}

/// Availability status of a [`PreviewArtifact`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PreviewStatus {
    Ready,
    Streaming,
    NeedsProvider,
    Rejected,
}

/// Generated text preview returned before or alongside host injection.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct PreviewArtifact {
    pub artifact_id: Uuid,
    pub status: PreviewStatus,
    pub title: String,
    #[serde(default)]
    pub source_text: Option<String>,
    #[serde(default)]
    pub generated_text: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub notes: Vec<String>,
}

impl PreviewArtifact {
    pub fn needs_provider(title: &str, mode: SessionMode) -> Self {
        let mode_label = match mode {
            SessionMode::Dictation => "dictation",
            SessionMode::Compose => "composition",
            SessionMode::Rewrite => "rewrite",
            SessionMode::Translate => "translation",
        };
        Self {
            artifact_id: Uuid::new_v4(),
            status: PreviewStatus::NeedsProvider,
            title: title.to_owned(),
            source_text: None,
            generated_text: None,
            model: None,
            notes: vec![format!(
                "No configured LLM provider is available for the {mode_label} workflow."
            )],
        }
    }
}

/// Response pairing a job identifier with a generated [`PreviewArtifact`].
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct CompositionReceipt {
    pub job_id: Uuid,
    pub preview: PreviewArtifact,
    #[serde(default)]
    pub history_id: Option<Uuid>,
    #[serde(default)]
    pub injection: Option<InjectionReceipt>,
}

/// Streaming token frame emitted by streaming workflow endpoints (`stream = true`).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct WorkflowStreamDelta {
    pub job_id: Uuid,
    pub delta: String,
    pub done: bool,
    #[serde(default)]
    pub receipt: Option<CompositionReceipt>,
}

/// RFC 9457 problem details returned on non-2xx daemon responses.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct ProblemDetails {
    #[serde(rename = "type")]
    pub problem_type: String,
    pub title: String,
    pub status: u16,
    pub detail: String,
}

impl ProblemDetails {
    pub fn new(
        problem_type: impl Into<String>,
        title: impl Into<String>,
        status: u16,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            problem_type: problem_type.into(),
            title: title.into(),
            status,
            detail: detail.into(),
        }
    }
}
