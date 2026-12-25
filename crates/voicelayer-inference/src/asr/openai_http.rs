//! Generic OpenAI-compatible `/v1/audio/transcriptions` ASR client (local or optional cloud).

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use reqwest::multipart::{Form, Part};
use tokio::sync::RwLock;
use voicelayer_audio::{TARGET_SAMPLE_RATE, encode_wav_bytes};
use voicelayer_core::{
    ComponentStatus, OpenAiAsrSettings, ProviderCapabilities, ProviderDescriptor, ProviderHealth,
    ProviderKind, TranscriptionResult,
};

use crate::postprocess::clean_asr_artifacts;
use crate::traits::{AsrEngine, AudioBuffer, InferenceError, TranscribeOptions};

/// Calls any OpenAI-compatible `/v1/audio/transcriptions` server (e.g. Speaches, vLLM, Qwen3-ASR, Groq, OpenAI).
pub struct OpenAiHttpAsrEngine {
    settings: Arc<RwLock<OpenAiAsrSettings>>,
    http: reqwest::Client,
}

impl OpenAiHttpAsrEngine {
    pub fn new(settings: OpenAiAsrSettings) -> Self {
        Self {
            settings: Arc::new(RwLock::new(settings)),
            http: reqwest::Client::new(),
        }
    }

    pub async fn update_settings(&self, next: OpenAiAsrSettings) {
        *self.settings.write().await = next;
    }

    fn resolve_url(endpoint: &str, translate: bool) -> String {
        let base = endpoint.trim_end_matches('/');
        let leaf = if translate {
            "translations"
        } else {
            "transcriptions"
        };
        if base.ends_with("/audio/transcriptions") || base.ends_with("/audio/translations") {
            base.to_owned()
        } else if base.ends_with("/v1") {
            format!("{base}/audio/{leaf}")
        } else {
            format!("{base}/v1/audio/{leaf}")
        }
    }
}

impl AsrEngine for OpenAiHttpAsrEngine {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            id: "openai_http".to_owned(),
            display_name: "OpenAI-Compatible ASR HTTP".to_owned(),
            kind: ProviderKind::Asr,
            engine: "openai_http".to_owned(),
            local: false,
            available: true,
            capabilities: ProviderCapabilities {
                streaming_input: false,
                streaming_output: false,
                translate_to_english: true,
                initial_prompt_bias: true,
                word_timestamps: false,
                accelerators: vec!["remote_or_local_server".to_owned()],
            },
            license: "user_supplied".to_owned(),
            detail: Some(
                "Connects to any local or cloud /v1/audio/transcriptions endpoint.".to_owned(),
            ),
        }
    }

    fn health(&self) -> Pin<Box<dyn std::future::Future<Output = ProviderHealth> + Send + '_>> {
        Box::pin(async move {
            let cfg = self.settings.read().await.clone();
            let Some(endpoint) = cfg.endpoint.filter(|e| !e.trim().is_empty()) else {
                return ProviderHealth {
                    id: "openai_http".to_owned(),
                    kind: ProviderKind::Asr,
                    status: ComponentStatus::Unconfigured,
                    active_model: cfg.model,
                    endpoint: None,
                    detail: Some(
                        "Set `asr.openai_http.endpoint` and `model` to enable.".to_owned(),
                    ),
                };
            };
            ProviderHealth {
                id: "openai_http".to_owned(),
                kind: ProviderKind::Asr,
                status: ComponentStatus::Ready,
                active_model: cfg.model,
                endpoint: Some(endpoint),
                detail: Some("OpenAI-compatible ASR endpoint configured".to_owned()),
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
            let cfg = self.settings.read().await.clone();
            let endpoint = cfg.endpoint.as_deref().ok_or_else(|| {
                InferenceError::Unavailable(
                    "OpenAI-compatible ASR requires `asr.openai_http.endpoint`".to_owned(),
                )
            })?;
            let model = options
                .model_id
                .clone()
                .or(cfg.model.clone())
                .unwrap_or_else(|| "whisper-1".to_owned());

            let duration_ms = audio.duration_ms();
            let wav_bytes = encode_wav_bytes(&audio.samples_16k, TARGET_SAMPLE_RATE)?;
            let file_part = Part::bytes(wav_bytes)
                .file_name("capture.wav")
                .mime_str("audio/wav")
                .map_err(|e| InferenceError::Invocation(e.to_string()))?;

            let mut form = Form::new()
                .part("file", file_part)
                .text("model", model.clone())
                .text("response_format", "verbose_json");

            if let Some(lang) = options
                .language
                .as_deref()
                .filter(|l| !l.trim().is_empty() && *l != "auto")
            {
                form = form.text("language", lang.to_owned());
            }
            if let Some(prompt) = options
                .initial_prompt
                .as_deref()
                .filter(|p| !p.trim().is_empty())
            {
                form = form.text("prompt", prompt.to_owned());
            }

            let url = Self::resolve_url(endpoint, options.translate_to_english);
            let mut req = self
                .http
                .post(&url)
                .timeout(Duration::from_secs(cfg.timeout_seconds.max(10)))
                .multipart(form);
            if let Some(key) = cfg.api_key.as_deref().filter(|k| !k.trim().is_empty()) {
                req = req.bearer_auth(key);
            }

            let resp = req.send().await?;
            if !resp.status().is_success() {
                let code = resp.status();
                let body = resp.text().await.unwrap_or_default();
                return Err(InferenceError::Invocation(format!(
                    "OpenAI ASR endpoint returned HTTP {code}: {}",
                    body.trim()
                )));
            }

            let payload: serde_json::Value = resp.json().await?;
            let raw_text = payload
                .get("text")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_owned();
            let text = clean_asr_artifacts(&raw_text);
            let detected_language = payload
                .get("language")
                .and_then(serde_json::Value::as_str)
                .map(ToOwned::to_owned)
                .or(options.language);

            Ok(TranscriptionResult {
                text,
                raw_text: Some(raw_text),
                detected_language,
                provider_id: Some("openai_http".to_owned()),
                model_id: Some(model),
                duration_ms,
                notes: vec![format!("Transcribed via OpenAI-compatible endpoint {url}")],
            })
        })
    }
}
