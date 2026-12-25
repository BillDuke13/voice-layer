//! Core asynchronous traits and extensible provider registry for ASR and LLM engines.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;

use futures_util::Stream;
use tokio::sync::RwLock;
use voicelayer_core::{ProviderDescriptor, ProviderHealth, TranscriptionResult};

/// Errors produced by ASR, LLM, or model management backends.
#[derive(Debug, thiserror::Error)]
pub enum InferenceError {
    #[error("provider `{0}` is not registered")]
    UnknownProvider(String),
    #[error("provider is not configured or unavailable: {0}")]
    Unavailable(String),
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("inference failed: {0}")]
    Invocation(String),
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("audio error: {0}")]
    Audio(#[from] voicelayer_audio::AudioError),
    #[error("storage error: {0}")]
    Storage(#[from] voicelayer_storage::StorageError),
}

/// Audio input handed to an [`AsrEngine`]: 16 kHz mono `f32` PCM purely in memory.
#[derive(Debug, Clone)]
pub struct AudioBuffer {
    pub samples_16k: Vec<f32>,
}

impl AudioBuffer {
    pub fn duration_ms(&self) -> u64 {
        (self.samples_16k.len() as u64 * 1000) / 16_000
    }
}

/// Options controlling a single ASR transcription call.
#[derive(Debug, Clone, Default)]
pub struct TranscribeOptions {
    pub language: Option<String>,
    pub translate_to_english: bool,
    pub model_id: Option<String>,
    /// Optional glossary / prompt hint (budgeted to ~200 tokens for Whisper).
    pub initial_prompt: Option<String>,
}

/// Asynchronous speech-to-text backend contract.
pub trait AsrEngine: Send + Sync {
    fn descriptor(&self) -> ProviderDescriptor;

    fn health(&self) -> Pin<Box<dyn std::future::Future<Output = ProviderHealth> + Send + '_>>;

    fn transcribe(
        &self,
        audio: AudioBuffer,
        options: TranscribeOptions,
    ) -> Pin<
        Box<
            dyn std::future::Future<Output = Result<TranscriptionResult, InferenceError>>
                + Send
                + '_,
        >,
    >;
}

/// Chat completion request for compose, rewrite, translate, and selection actions.
#[derive(Debug, Clone)]
pub struct LlmRequest {
    pub system_prompt: String,
    pub user_prompt: String,
    pub temperature: Option<f32>,
}

/// Completed non-streaming LLM output.
#[derive(Debug, Clone)]
pub struct LlmResponse {
    pub text: String,
    pub model: String,
}

/// Stream of incremental text tokens emitted by a streaming LLM call.
pub type TokenStream = Pin<Box<dyn Stream<Item = Result<String, InferenceError>> + Send>>;

/// Asynchronous LLM backend contract supporting both one-shot and SSE token streaming.
pub trait LlmEngine: Send + Sync {
    fn descriptor(&self) -> ProviderDescriptor;

    fn health(&self) -> Pin<Box<dyn std::future::Future<Output = ProviderHealth> + Send + '_>>;

    fn complete(
        &self,
        request: LlmRequest,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<LlmResponse, InferenceError>> + Send + '_>>;

    fn complete_stream(
        &self,
        request: LlmRequest,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<TokenStream, InferenceError>> + Send + '_>>;
}

/// Concurrent runtime registry of all active ASR and LLM providers.
#[derive(Clone, Default)]
pub struct ProviderRegistry {
    asr: Arc<RwLock<HashMap<String, Arc<dyn AsrEngine>>>>,
    llm: Arc<RwLock<HashMap<String, Arc<dyn LlmEngine>>>>,
    default_asr: Arc<RwLock<String>>,
    default_llm: Arc<RwLock<String>>,
}

impl ProviderRegistry {
    pub fn new(default_asr: impl Into<String>, default_llm: impl Into<String>) -> Self {
        Self {
            asr: Arc::new(RwLock::new(HashMap::new())),
            llm: Arc::new(RwLock::new(HashMap::new())),
            default_asr: Arc::new(RwLock::new(default_asr.into())),
            default_llm: Arc::new(RwLock::new(default_llm.into())),
        }
    }

    pub async fn register_asr(&self, engine: Arc<dyn AsrEngine>) {
        let id = engine.descriptor().id;
        self.asr.write().await.insert(id, engine);
    }

    pub async fn register_llm(&self, engine: Arc<dyn LlmEngine>) {
        let id = engine.descriptor().id;
        self.llm.write().await.insert(id, engine);
    }

    pub async fn set_default_asr(&self, id: String) {
        *self.default_asr.write().await = id;
    }

    pub async fn default_asr_id(&self) -> String {
        self.default_asr.read().await.clone()
    }

    pub async fn resolve_asr(
        &self,
        requested: Option<&str>,
    ) -> Result<Arc<dyn AsrEngine>, InferenceError> {
        let map = self.asr.read().await;
        let id = match requested.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => id.to_owned(),
            None => self.default_asr.read().await.clone(),
        };
        map.get(&id)
            .cloned()
            .ok_or(InferenceError::UnknownProvider(id))
    }

    pub async fn resolve_llm(
        &self,
        requested: Option<&str>,
    ) -> Result<Arc<dyn LlmEngine>, InferenceError> {
        let map = self.llm.read().await;
        let id = match requested.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => id.to_owned(),
            None => self.default_llm.read().await.clone(),
        };
        map.get(&id)
            .cloned()
            .ok_or(InferenceError::UnknownProvider(id))
    }

    pub async fn list_descriptors(&self) -> Vec<ProviderDescriptor> {
        let mut out = Vec::new();
        for engine in self.asr.read().await.values() {
            out.push(engine.descriptor());
        }
        for engine in self.llm.read().await.values() {
            out.push(engine.descriptor());
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    /// Concurrently probe every registered provider's health without holding locks across awaits.
    pub async fn probe_all_health(&self) -> Vec<ProviderHealth> {
        let asr_engines: Vec<Arc<dyn AsrEngine>> =
            self.asr.read().await.values().cloned().collect();
        let llm_engines: Vec<Arc<dyn LlmEngine>> =
            self.llm.read().await.values().cloned().collect();

        let mut handles = Vec::with_capacity(asr_engines.len() + llm_engines.len());
        for engine in asr_engines {
            handles.push(tokio::spawn(async move { engine.health().await }));
        }
        for engine in llm_engines {
            handles.push(tokio::spawn(async move { engine.health().await }));
        }

        let mut results = Vec::with_capacity(handles.len());
        for handle in handles {
            if let Ok(health) = handle.await {
                results.push(health);
            }
        }
        results.sort_by(|a, b| a.id.cmp(&b.id));
        results
    }
}
