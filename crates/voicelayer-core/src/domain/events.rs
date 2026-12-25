//! Typed real-time daemon events streamed over `GET /v1/events/stream`.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::{InjectionReceipt, TranscriptChunk, now_epoch_millis};

/// Daemon event payload. The `event_type` tag matches the SSE `event:` field.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq)]
#[serde(tag = "event_type", rename_all = "snake_case")]
pub enum DaemonEvent {
    DictationSessionStarted {
        session_id: Uuid,
    },
    /// ~30 Hz real-time microphone energy and 8-band spectrum envelope for HUD/TUI waveforms.
    AudioLevel {
        session_id: Uuid,
        rms: f32,
        peak_db: f32,
        bands: [f32; 8],
        speech_active: bool,
    },
    /// Incremental or finalized ASR transcript chunk.
    TranscriptDelta {
        chunk: TranscriptChunk,
    },
    DictationTranscribing {
        session_id: Uuid,
    },
    DictationCompleted {
        session_id: Uuid,
        transcript_chars: usize,
        text: String,
    },
    DictationCancelled {
        session_id: Uuid,
    },
    DictationFailed {
        session_id: Uuid,
        detail: String,
    },
    /// Streaming LLM token emitted during compose/rewrite/translate/selection-action.
    LlmToken {
        job_id: Uuid,
        delta: String,
        done: bool,
    },
    WorkflowCompleted {
        job_id: Uuid,
        title: String,
    },
    InjectionCompleted {
        receipt: InjectionReceipt,
    },
    ModelDownloadProgress {
        model_id: String,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
        stage: String,
    },
    ConfigUpdated,
    /// Synthesized when an SSE subscriber lags behind the broadcast channel.
    EventsLost {
        count: u64,
    },
}

impl DaemonEvent {
    /// Stable wire name used as the SSE `event:` field.
    pub fn name(&self) -> &'static str {
        match self {
            Self::DictationSessionStarted { .. } => "dictation_session_started",
            Self::AudioLevel { .. } => "audio_level",
            Self::TranscriptDelta { .. } => "transcript_delta",
            Self::DictationTranscribing { .. } => "dictation_transcribing",
            Self::DictationCompleted { .. } => "dictation_completed",
            Self::DictationCancelled { .. } => "dictation_cancelled",
            Self::DictationFailed { .. } => "dictation_failed",
            Self::LlmToken { .. } => "llm_token",
            Self::WorkflowCompleted { .. } => "workflow_completed",
            Self::InjectionCompleted { .. } => "injection_completed",
            Self::ModelDownloadProgress { .. } => "model_download_progress",
            Self::ConfigUpdated => "config_updated",
            Self::EventsLost { .. } => "events_lost",
        }
    }
}

/// Timestamped wrapper around a [`DaemonEvent`] emitted on the SSE stream.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq)]
pub struct EventEnvelope {
    pub created_at_millis: u64,
    #[serde(flatten)]
    pub event: DaemonEvent,
}

impl EventEnvelope {
    pub fn new(event: DaemonEvent) -> Self {
        Self {
            created_at_millis: now_epoch_millis(),
            event,
        }
    }
}
