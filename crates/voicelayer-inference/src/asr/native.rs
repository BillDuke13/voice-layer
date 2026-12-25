//! Feature-gated in-process native ASR engines:
//! - `native-onnx`: Parakeet TDT v3 / SenseVoice / Moonshine descriptor slots (reserved for future `ort` execution)
//! - `native-whisper`: Whisper GGML in-process via `whisper-rs` (Metal / Vulkan / CUDA)

use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use tokio::sync::RwLock;
use voicelayer_core::{
    ComponentStatus, ProviderCapabilities, ProviderDescriptor, ProviderHealth, ProviderKind,
    TranscriptionResult,
};

use crate::models::ModelManager;
use crate::traits::{AsrEngine, AudioBuffer, InferenceError, TranscribeOptions};

/// Native ONNX ASR engine descriptor & runner (Parakeet TDT v3, SenseVoice, Moonshine).
pub struct NativeOnnxAsrEngine {
    id: String,
    display_name: String,
    default_model_id: String,
    license: String,
    models: ModelManager,
    active_model_path: Arc<RwLock<Option<PathBuf>>>,
}

impl NativeOnnxAsrEngine {
    pub fn parakeet(models: ModelManager) -> Self {
        Self {
            id: "onnx_parakeet".to_owned(),
            display_name: "Parakeet TDT v3 (Native ONNX)".to_owned(),
            default_model_id: "parakeet-tdt-0.6b-v3-int8".to_owned(),
            license: "CC-BY-4.0".to_owned(),
            models,
            active_model_path: Arc::new(RwLock::new(None)),
        }
    }

    pub fn sensevoice(models: ModelManager) -> Self {
        Self {
            id: "onnx_sensevoice".to_owned(),
            display_name: "SenseVoice Small (Native ONNX)".to_owned(),
            default_model_id: "sensevoice-small-int8".to_owned(),
            license: "MIT".to_owned(),
            models,
            active_model_path: Arc::new(RwLock::new(None)),
        }
    }

    pub fn moonshine(models: ModelManager) -> Self {
        Self {
            id: "onnx_moonshine".to_owned(),
            display_name: "Moonshine Base (Native ONNX)".to_owned(),
            default_model_id: "moonshine-base-onnx".to_owned(),
            license: "MIT".to_owned(),
            models,
            active_model_path: Arc::new(RwLock::new(None)),
        }
    }

    async fn resolve_model_path(&self, requested: Option<&str>) -> Option<PathBuf> {
        if let Some(id) = requested
            && let Ok(Some(p)) = self.models.resolve_installed_path(id)
        {
            return Some(p);
        }
        if let Some(p) = self.active_model_path.read().await.clone()
            && p.is_file()
        {
            return Some(p);
        }
        self.models
            .resolve_installed_path(&self.default_model_id)
            .ok()
            .flatten()
    }
}

impl AsrEngine for NativeOnnxAsrEngine {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            id: self.id.clone(),
            display_name: self.display_name.clone(),
            kind: ProviderKind::Asr,
            engine: self.id.clone(),
            local: true,
            available: false,
            capabilities: ProviderCapabilities {
                streaming_input: self.id == "onnx_moonshine",
                streaming_output: false,
                translate_to_english: false,
                initial_prompt_bias: false,
                word_timestamps: true,
                accelerators: vec!["cpu".to_owned(), "coreml".to_owned(), "cuda".to_owned()],
            },
            license: self.license.clone(),
            detail: Some(format!(
                "Experimental ONNX ASR adapter (`{}`); use `whisper_server` or `whisper_native` for production local ASR.",
                self.default_model_id
            )),
        }
    }

    fn health(&self) -> Pin<Box<dyn std::future::Future<Output = ProviderHealth> + Send + '_>> {
        Box::pin(async move {
            let model_path = self.resolve_model_path(None).await;
            ProviderHealth {
                id: self.id.clone(),
                kind: ProviderKind::Asr,
                status: ComponentStatus::Unavailable,
                active_model: model_path.map(|p| p.display().to_string()),
                endpoint: None,
                detail: Some(
                    "In-process multi-file ONNX ASR pipeline not yet enabled; use `whisper_server` or `openai_http`."
                        .to_owned(),
                ),
            }
        })
    }

    fn transcribe(
        &self,
        _audio: AudioBuffer,
        options: TranscribeOptions,
    ) -> Pin<
        Box<
            dyn std::future::Future<Output = Result<TranscriptionResult, InferenceError>>
                + Send
                + '_,
        >,
    > {
        Box::pin(async move {
            let _ = self.resolve_model_path(options.model_id.as_deref()).await;
            Err(InferenceError::Unavailable(format!(
                "`{}` in-process ONNX ASR execution is not enabled yet; switch `asr.default_provider` to `whisper_server`, `whisper_native`, or `openai_http`.",
                self.id
            )))
        })
    }
}

/// Native in-process Whisper GGML engine (`--features native-whisper` via `whisper-rs`).
pub struct NativeWhisperAsrEngine {
    models: ModelManager,
    configured_path: Arc<RwLock<Option<PathBuf>>>,
    #[cfg(feature = "native-whisper")]
    cached_ctx: Arc<tokio::sync::Mutex<Option<(PathBuf, Arc<whisper_rs::WhisperContext>)>>>,
}

impl NativeWhisperAsrEngine {
    pub fn new(models: ModelManager, configured_path: Option<PathBuf>) -> Self {
        Self {
            models,
            configured_path: Arc::new(RwLock::new(configured_path)),
            #[cfg(feature = "native-whisper")]
            cached_ctx: Arc::new(tokio::sync::Mutex::new(None)),
        }
    }

    pub async fn update_configured_path(&self, path: Option<PathBuf>) {
        *self.configured_path.write().await = path;
        #[cfg(feature = "native-whisper")]
        {
            *self.cached_ctx.lock().await = None;
        }
    }

    async fn resolve_model_path(&self, requested: Option<&str>) -> Option<PathBuf> {
        if let Some(id) = requested
            && let Ok(Some(p)) = self.models.resolve_installed_path(id)
        {
            return Some(p);
        }
        if let Some(p) = self.configured_path.read().await.clone()
            && p.is_file()
        {
            return Some(p);
        }
        for candidate in ["whisper-large-v3-turbo-q5_0", "whisper-base-q5_1"] {
            if let Ok(Some(p)) = self.models.resolve_installed_path(candidate) {
                return Some(p);
            }
        }
        None
    }
}

impl AsrEngine for NativeWhisperAsrEngine {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            id: "whisper_native".to_owned(),
            display_name: "Whisper (Native In-Process)".to_owned(),
            kind: ProviderKind::Asr,
            engine: "whisper_native".to_owned(),
            local: true,
            available: cfg!(feature = "native-whisper"),
            capabilities: ProviderCapabilities {
                streaming_input: false,
                streaming_output: false,
                translate_to_english: true,
                initial_prompt_bias: true,
                word_timestamps: true,
                accelerators: vec![
                    "metal".to_owned(),
                    "vulkan".to_owned(),
                    "cuda".to_owned(),
                    "cpu".to_owned(),
                ],
            },
            license: "MIT".to_owned(),
            detail: Some(if cfg!(feature = "native-whisper") {
                "In-process whisper-rs engine with cached WhisperContext and concurrent decoding."
                    .to_owned()
            } else {
                "Rebuild voicelayerd with `--features native-whisper` or use crash-isolated `whisper_server`.".to_owned()
            }),
        }
    }

    fn health(&self) -> Pin<Box<dyn std::future::Future<Output = ProviderHealth> + Send + '_>> {
        Box::pin(async move {
            let model = self.resolve_model_path(None).await;
            if !cfg!(feature = "native-whisper") {
                return ProviderHealth {
                    id: "whisper_native".to_owned(),
                    kind: ProviderKind::Asr,
                    status: ComponentStatus::Unavailable,
                    active_model: model.map(|p| p.display().to_string()),
                    endpoint: None,
                    detail: Some("Feature `native-whisper` disabled in this build".to_owned()),
                };
            }
            match model {
                Some(path) => ProviderHealth {
                    id: "whisper_native".to_owned(),
                    kind: ProviderKind::Asr,
                    status: ComponentStatus::Ready,
                    active_model: Some(path.display().to_string()),
                    endpoint: None,
                    detail: Some("GGML model installed and ready".to_owned()),
                },
                None => ProviderHealth {
                    id: "whisper_native".to_owned(),
                    kind: ProviderKind::Asr,
                    status: ComponentStatus::Unconfigured,
                    active_model: None,
                    endpoint: None,
                    detail: Some("Run `vl models pull whisper-large-v3-turbo-q5_0`".to_owned()),
                },
            }
        })
    }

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
    > {
        Box::pin(async move {
            #[cfg(not(feature = "native-whisper"))]
            {
                let _ = (audio, options);
                Err(InferenceError::Unavailable(
                    "`whisper_native` requires compiling with `--features native-whisper` (or use `whisper_server`).".to_owned(),
                ))
            }
            #[cfg(feature = "native-whisper")]
            {
                use crate::postprocess::clean_asr_artifacts;
                use whisper_rs::{
                    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters,
                };

                let duration_ms = audio.duration_ms();
                let model_path = self
                    .resolve_model_path(options.model_id.as_deref())
                    .await
                    .ok_or_else(|| {
                        InferenceError::Unavailable(
                            "No local Whisper GGML model installed. Run `vl models pull whisper-large-v3-turbo-q5_0`.".to_owned(),
                        )
                    })?;

                let ctx = {
                    let mut guard = self.cached_ctx.lock().await;
                    if let Some((cached_path, cached)) = guard.as_ref()
                        && cached_path == &model_path
                    {
                        Arc::clone(cached)
                    } else {
                        let path_str = model_path.display().to_string();
                        let loaded = tokio::task::spawn_blocking(move || {
                            WhisperContext::new_with_params(
                                &path_str,
                                WhisperContextParameters::default(),
                            )
                            .map(Arc::new)
                            .map_err(|e| InferenceError::Invocation(e.to_string()))
                        })
                        .await
                        .map_err(|e| InferenceError::Invocation(e.to_string()))??;
                        *guard = Some((model_path.clone(), Arc::clone(&loaded)));
                        loaded
                    }
                };

                let samples = audio.samples_16k;
                let lang = options.language.clone();
                let prompt = options.initial_prompt.clone();
                let translate = options.translate_to_english;

                let raw_text =
                    tokio::task::spawn_blocking(move || -> Result<String, InferenceError> {
                        let mut state = ctx
                            .create_state()
                            .map_err(|e| InferenceError::Invocation(e.to_string()))?;
                        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
                        params.set_translate(translate);
                        params.set_print_special(false);
                        params.set_print_progress(false);
                        params.set_print_realtime(false);
                        params.set_print_timestamps(false);
                        if let Some(l) = lang.as_deref().filter(|s| !s.is_empty() && *s != "auto") {
                            params.set_language(Some(l));
                        }
                        if let Some(p) = prompt.as_deref().filter(|s| !s.is_empty()) {
                            params.set_initial_prompt(p);
                        }
                        state
                            .full(params, &samples)
                            .map_err(|e| InferenceError::Invocation(e.to_string()))?;
                        let mut out = String::new();
                        for seg in state.as_iter() {
                            if let Ok(text) = seg.to_str_lossy() {
                                out.push_str(&text);
                            }
                        }
                        Ok(out)
                    })
                    .await
                    .map_err(|e| InferenceError::Invocation(e.to_string()))??;

                Ok(TranscriptionResult {
                    text: clean_asr_artifacts(&raw_text),
                    raw_text: Some(raw_text),
                    detected_language: options.language,
                    provider_id: Some("whisper_native".to_owned()),
                    model_id: Some(model_path.display().to_string()),
                    duration_ms,
                    notes: vec!["Transcribed in-process via whisper-rs.".to_owned()],
                })
            }
        })
    }
}
