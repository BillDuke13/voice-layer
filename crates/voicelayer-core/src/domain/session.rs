//! Session lifecycle, dictation request/response, and transcript chunk types.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::now_epoch_millis;

/// Workflow mode executed by a [`CaptureSession`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionMode {
    Dictation,
    Compose,
    Rewrite,
    Translate,
}

/// Lifecycle state of a [`CaptureSession`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Idle,
    Listening,
    Transcribing,
    Previewing,
    AwaitingConfirmation,
    Completed,
    Cancelled,
    Failed,
}

/// Entry point that initiated a [`CaptureSession`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TriggerKind {
    PushToTalk,
    Toggle,
    Cli,
    Tui,
    TrayButton,
    DesktopUi,
    QuickAction,
}

/// Language selection strategy applied during transcription.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LanguageStrategy {
    AutoDetect,
    Locked,
    Bilingual,
}

/// Language preferences attached to a [`CaptureSession`].
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct LanguageProfile {
    pub strategy: LanguageStrategy,
    pub input_languages: Vec<String>,
    #[serde(default)]
    pub output_language: Option<String>,
}

impl Default for LanguageProfile {
    fn default() -> Self {
        Self {
            strategy: LanguageStrategy::AutoDetect,
            input_languages: vec![
                "en".to_owned(),
                "zh".to_owned(),
                "ja".to_owned(),
                "ko".to_owned(),
                "es".to_owned(),
            ],
            output_language: None,
        }
    }
}

/// How live dictation partitions continuous microphone audio.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum SegmentationMode {
    /// Capture continuously until stopped, run VAD trim, and transcribe once.
    OneShot,
    /// Real-time 32ms frame-level VAD segments speech units and transcribes concurrently.
    #[default]
    VadStream,
    /// Fixed-duration sliding chunks transcribed concurrently while recording continues.
    Fixed {
        #[serde(default = "default_segment_secs")]
        segment_secs: u32,
    },
}

fn default_segment_secs() -> u32 {
    10
}

/// Snapshot of a dictation or composition capture session.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct CaptureSession {
    pub session_id: Uuid,
    pub mode: SessionMode,
    pub state: SessionState,
    pub trigger: TriggerKind,
    pub language_profile: LanguageProfile,
    pub segmentation: SegmentationMode,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    pub created_at_millis: u64,
    #[serde(default)]
    pub completed_at_millis: Option<u64>,
}

impl CaptureSession {
    pub fn new(
        mode: SessionMode,
        trigger: TriggerKind,
        language_profile: LanguageProfile,
        segmentation: SegmentationMode,
        provider_id: Option<String>,
        model_id: Option<String>,
    ) -> Self {
        Self {
            session_id: Uuid::new_v4(),
            mode,
            state: SessionState::Listening,
            trigger,
            language_profile,
            segmentation,
            provider_id,
            model_id,
            created_at_millis: now_epoch_millis(),
            completed_at_millis: None,
        }
    }
}

/// Single emitted ASR segment associated with a session.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct TranscriptChunk {
    pub session_id: Uuid,
    pub segment_index: u32,
    pub text: String,
    pub is_final: bool,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub start_ms: Option<u64>,
    #[serde(default)]
    pub end_ms: Option<u64>,
}

/// Request body for `POST /v1/sessions/dictation/start`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct StartDictationRequest {
    #[serde(default = "default_trigger")]
    pub trigger: TriggerKind,
    #[serde(default)]
    pub language_profile: Option<LanguageProfile>,
    #[serde(default)]
    pub translate_to_english: bool,
    #[serde(default)]
    pub keep_audio: bool,
    #[serde(default)]
    pub auto_inject: bool,
    #[serde(default)]
    pub segmentation: SegmentationMode,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub input_device: Option<String>,
}

fn default_trigger() -> TriggerKind {
    TriggerKind::Cli
}

impl Default for StartDictationRequest {
    fn default() -> Self {
        Self {
            trigger: TriggerKind::Cli,
            language_profile: None,
            translate_to_english: false,
            keep_audio: false,
            auto_inject: false,
            segmentation: SegmentationMode::default(),
            provider_id: None,
            model_id: None,
            input_device: None,
        }
    }
}

/// Optional body for `POST /v1/sessions/dictation/{id}/stop`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct StopDictationRequest {
    #[serde(default)]
    pub auto_inject: Option<bool>,
}

/// Request body for `POST /v1/transcriptions`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct TranscribeRequest {
    pub audio_file: String,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub translate_to_english: bool,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub apply_postprocess: Option<bool>,
}

/// Normalized transcription output from an ASR provider.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct TranscriptionResult {
    pub text: String,
    #[serde(default)]
    pub raw_text: Option<String>,
    #[serde(default)]
    pub detected_language: Option<String>,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Terminal result returned when stopping a live dictation session.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct DictationCaptureResult {
    pub session: CaptureSession,
    pub transcription: TranscriptionResult,
    #[serde(default)]
    pub audio_file: Option<String>,
    #[serde(default)]
    pub history_id: Option<Uuid>,
    #[serde(default)]
    pub injection: Option<super::InjectionReceipt>,
}
