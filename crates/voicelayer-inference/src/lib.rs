//! Pluggable pure-Rust ASR & LLM inference engine, deterministic post-processing,
//! hardware accelerator detection, and SHA-256 checksum-tracked model management.

pub mod asr;
pub mod llm;
pub mod models;
pub mod postprocess;
pub mod traits;

use std::path::PathBuf;
use std::sync::Arc;

use voicelayer_core::VoiceLayerConfig;

pub use asr::{
    NativeOnnxAsrEngine, NativeWhisperAsrEngine, OpenAiHttpAsrEngine, WhisperServerAsrEngine,
};
pub use llm::OpenAiCompatibleLlm;
pub use models::{
    DownloadProgressFn, ModelManager, builtin_model_catalog, detect_hardware_profile,
};
pub use postprocess::{
    build_initial_prompt, clean_asr_artifacts, postprocess_transcript, stitch_chunks,
};
pub use traits::{
    AsrEngine, AudioBuffer, InferenceError, LlmEngine, LlmRequest, LlmResponse, ProviderRegistry,
    TokenStream, TranscribeOptions,
};

/// Handles to concrete built-in engines so configuration reloads can update them in place.
#[derive(Clone)]
pub struct BuiltinEngines {
    pub registry: ProviderRegistry,
    pub whisper_server: Arc<WhisperServerAsrEngine>,
    pub openai_asr: Arc<OpenAiHttpAsrEngine>,
    pub native_whisper: Arc<NativeWhisperAsrEngine>,
    pub openai_llm: Arc<OpenAiCompatibleLlm>,
}

impl BuiltinEngines {
    /// Construct and register all built-in pure-Rust ASR and LLM engines from `config`.
    pub async fn from_config(config: &VoiceLayerConfig, models: ModelManager) -> Self {
        let registry = ProviderRegistry::new(&config.asr.default_provider, "openai_llm");
        let whisper_server = Arc::new(WhisperServerAsrEngine::new(
            config.asr.whisper_server.clone(),
        ));
        let openai_asr = Arc::new(OpenAiHttpAsrEngine::new(config.asr.openai_http.clone()));
        let native_whisper = Arc::new(NativeWhisperAsrEngine::new(
            models.clone(),
            config
                .asr
                .whisper_server
                .model_path
                .as_deref()
                .map(PathBuf::from),
        ));
        let openai_llm = Arc::new(OpenAiCompatibleLlm::new(config.llm.clone()));

        registry.register_asr(whisper_server.clone()).await;
        registry.register_asr(openai_asr.clone()).await;
        registry
            .register_asr(Arc::new(NativeOnnxAsrEngine::parakeet(models.clone())))
            .await;
        registry
            .register_asr(Arc::new(NativeOnnxAsrEngine::sensevoice(models.clone())))
            .await;
        registry
            .register_asr(Arc::new(NativeOnnxAsrEngine::moonshine(models)))
            .await;
        registry.register_asr(native_whisper.clone()).await;
        registry.register_llm(openai_llm.clone()).await;

        Self {
            registry,
            whisper_server,
            openai_asr,
            native_whisper,
            openai_llm,
        }
    }

    pub async fn apply_config(&self, config: &VoiceLayerConfig) {
        self.registry
            .set_default_asr(config.asr.default_provider.clone())
            .await;
        self.whisper_server
            .update_settings(config.asr.whisper_server.clone())
            .await;
        self.openai_asr
            .update_settings(config.asr.openai_http.clone())
            .await;
        self.native_whisper
            .update_configured_path(
                config
                    .asr
                    .whisper_server
                    .model_path
                    .as_deref()
                    .map(PathBuf::from),
            )
            .await;
        self.openai_llm.update_settings(config.llm.clone()).await;
    }

    pub async fn shutdown(&self) {
        self.whisper_server.shutdown().await;
        self.openai_llm.shutdown().await;
    }
}

#[cfg(test)]
mod tests {
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use futures_util::StreamExt;
    use tokio::net::TcpListener;
    use voicelayer_core::{LlmSettings, WhisperServerSettings};

    use super::*;

    #[tokio::test]
    async fn whisper_server_engine_transcribes_in_memory_pcm() {
        let app = Router::new().route("/", get(|| async { "ok" })).route(
            "/inference",
            post(|| async {
                Json(serde_json::json!({
                    "text": "  Hello pure Rust world  ",
                    "language": "en"
                }))
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let engine = WhisperServerAsrEngine::new(WhisperServerSettings {
            host: addr.ip().to_string(),
            port: addr.port(),
            ..WhisperServerSettings::default()
        });
        let result = engine
            .transcribe(
                AudioBuffer {
                    samples_16k: vec![0.1; 1600],
                },
                TranscribeOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(result.text, "Hello pure Rust world");
        assert_eq!(result.detected_language.as_deref(), Some("en"));
    }

    #[tokio::test]
    async fn openai_llm_streams_tokens_over_sse() {
        let app = Router::new()
            .route(
                "/v1/models",
                get(|| async { Json(serde_json::json!({ "data": [{ "id": "gemma-4" }] })) }),
            )
            .route(
                "/v1/chat/completions",
                post(|| async {
                    let body = concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"Pure \"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"Rust \"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"streaming!\"}}]}\n\n",
                        "data: [DONE]\n\n"
                    );
                    ([("content-type", "text/event-stream")], body).into_response()
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let llm = OpenAiCompatibleLlm::new(LlmSettings {
            endpoint: Some(format!("http://{addr}")),
            model: Some("gemma-4".to_owned()),
            ..LlmSettings::default()
        });

        let mut stream = llm
            .complete_stream(LlmRequest {
                system_prompt: "system".to_owned(),
                user_prompt: "user".to_owned(),
                temperature: None,
            })
            .await
            .unwrap();
        let mut collected = String::new();
        while let Some(item) = stream.next().await {
            collected.push_str(&item.unwrap());
        }
        assert_eq!(collected, "Pure Rust streaming!");
    }
}
