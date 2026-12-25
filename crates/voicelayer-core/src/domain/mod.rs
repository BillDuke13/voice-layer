//! Shared domain model types with `utoipa::ToSchema` for single-source OpenAPI generation.

mod events;
mod health;
mod injection;
mod knowledge;
mod provider;
mod session;
mod workflow;

use std::time::{SystemTime, UNIX_EPOCH};

pub use events::{DaemonEvent, EventEnvelope};
pub use health::{
    AudioDeviceInfo, ComponentStatus, HardwareProfile, HealthResponse, HostCapabilities,
    ProviderHealth,
};
pub use injection::{
    BRACKETED_PASTE_END, BRACKETED_PASTE_START, FocusedAppContext, InjectRequest, InjectTarget,
    InjectionMethod, InjectionPlan, InjectionReceipt,
};
pub use knowledge::{
    CreatePresetRequest, CreateSnippetRequest, CreateVocabularyRequest, HistoryQuery,
    HistoryRecord, ModelInstallState, ModelKind, ModelSpec, PromptPreset, Snippet, VocabularyEntry,
};
pub use provider::{ProviderCapabilities, ProviderDescriptor, ProviderKind};
pub use session::{
    CaptureSession, DictationCaptureResult, LanguageProfile, LanguageStrategy, SegmentationMode,
    SessionMode, SessionState, StartDictationRequest, StopDictationRequest, TranscribeRequest,
    TranscriptChunk, TranscriptionResult, TriggerKind,
};
pub use workflow::{
    ComposeRequest, CompositionArchetype, CompositionReceipt, PreviewArtifact, PreviewStatus,
    ProblemDetails, RewriteRequest, RewriteStyle, SelectionActionRequest, TranslateRequest,
    WorkflowStreamDelta,
};

/// Current Unix epoch time in milliseconds.
pub fn now_epoch_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
