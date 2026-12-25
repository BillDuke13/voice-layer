//! Crash-isolated persistent `whisper-server` ASR engine with optional Rust-native process supervision.

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use reqwest::multipart::{Form, Part};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, RwLock};
use voicelayer_audio::{TARGET_SAMPLE_RATE, encode_wav_bytes};
use voicelayer_core::{
    ComponentStatus, ProviderCapabilities, ProviderDescriptor, ProviderHealth, ProviderKind,
    TranscriptionResult, WhisperServerSettings,
};

use crate::postprocess::clean_asr_artifacts;
use crate::traits::{AsrEngine, AudioBuffer, InferenceError, TranscribeOptions};

/// Talks to a persistent `whisper-server` over HTTP using in-memory WAV uploads.
pub struct WhisperServerAsrEngine {
    settings: Arc<RwLock<WhisperServerSettings>>,
    http: reqwest::Client,
    managed_child: Arc<Mutex<Option<Child>>>,
}

impl WhisperServerAsrEngine {
    pub fn new(settings: WhisperServerSettings) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(settings.timeout_seconds.max(10)))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            settings: Arc::new(RwLock::new(settings)),
            http,
            managed_child: Arc::new(Mutex::new(None)),
        }
    }

    pub async fn update_settings(&self, next: WhisperServerSettings) {
        let should_stop = {
            let mut cur = self.settings.write().await;
            let changed = cur.host != next.host
                || cur.port != next.port
                || cur.server_bin != next.server_bin
                || cur.model_path != next.model_path
                || cur.extra_args != next.extra_args
                || !next.auto_start;
            *cur = next;
            changed
        };
        if should_stop {
            self.shutdown().await;
        }
    }

    pub async fn shutdown(&self) {
        let mut guard = self.managed_child.lock().await;
        if let Some(mut child) = guard.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }

    async fn probe(&self, base_url: &str) -> Result<(), String> {
        let resp = self
            .http
            .get(base_url)
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .map_err(|e| format!("unreachable: {e}"))?;
        if resp.status().as_u16() < 500 {
            Ok(())
        } else {
            Err(format!("HTTP {}", resp.status()))
        }
    }

    async fn ensure_running(&self, cfg: &WhisperServerSettings) -> Result<(), InferenceError> {
        let base_url = cfg.base_url();
        if self.probe(&base_url).await.is_ok() {
            return Ok(());
        }
        if !cfg.auto_start {
            return Err(InferenceError::Unavailable(format!(
                "whisper-server is not reachable at {base_url} (enable `asr.whisper_server.auto_start` or start whisper-server)"
            )));
        }
        let bin = cfg.server_bin.as_deref().ok_or_else(|| {
            InferenceError::Unavailable(
                "whisper-server autostart requires `asr.whisper_server.server_bin`".to_owned(),
            )
        })?;
        let model = cfg.model_path.as_deref().ok_or_else(|| {
            InferenceError::Unavailable(
                "whisper-server autostart requires `asr.whisper_server.model_path`".to_owned(),
            )
        })?;

        let mut guard = self.managed_child.lock().await;
        if self.probe(&base_url).await.is_ok() {
            return Ok(());
        }
        if let Some(mut stale) = guard.take() {
            let _ = stale.kill().await;
            let _ = stale.wait().await;
        }
        let mut cmd = Command::new(bin);
        cmd.args([
            "-m",
            model,
            "--host",
            &cfg.host,
            "--port",
            &cfg.port.to_string(),
        ])
        .args(&cfg.extra_args)
        .kill_on_drop(true);
        let child = cmd
            .spawn()
            .map_err(|e| InferenceError::Unavailable(format!("failed to spawn `{bin}`: {e}")))?;
        *guard = Some(child);

        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if let Some(child_ref) = guard.as_mut()
                && let Ok(Some(status)) = child_ref.try_wait()
            {
                *guard = None;
                return Err(InferenceError::Unavailable(format!(
                    "whisper-server exited prematurely with status {status}"
                )));
            }
            if self.probe(&base_url).await.is_ok() {
                return Ok(());
            }
        }
        if let Some(mut failed) = guard.take() {
            let _ = failed.kill().await;
            let _ = failed.wait().await;
        }
        Err(InferenceError::Unavailable(format!(
            "whisper-server did not become reachable at {base_url} within 10s"
        )))
    }
}

impl AsrEngine for WhisperServerAsrEngine {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            id: "whisper_server".to_owned(),
            display_name: "whisper.cpp Server (Crash-Isolated)".to_owned(),
            kind: ProviderKind::Asr,
            engine: "whisper_server".to_owned(),
            local: true,
            available: true,
            capabilities: ProviderCapabilities {
                streaming_input: false,
                streaming_output: false,
                translate_to_english: true,
                initial_prompt_bias: true,
                word_timestamps: false,
                accelerators: vec!["metal".to_owned(), "cuda".to_owned(), "vulkan".to_owned(), "cpu".to_owned()],
            },
            license: "MIT".to_owned(),
            detail: Some("Persistent HTTP whisper-server with zero-disk WAV upload and optional Rust supervision.".to_owned()),
        }
    }

    fn health(&self) -> Pin<Box<dyn std::future::Future<Output = ProviderHealth> + Send + '_>> {
        Box::pin(async move {
            let cfg = self.settings.read().await.clone();
            let url = cfg.base_url();
            match self.probe(&url).await {
                Ok(()) => ProviderHealth {
                    id: "whisper_server".to_owned(),
                    kind: ProviderKind::Asr,
                    status: ComponentStatus::Ready,
                    active_model: cfg.model_path,
                    endpoint: Some(url),
                    detail: Some("whisper-server reachable".to_owned()),
                },
                Err(err) => {
                    let status =
                        if cfg.auto_start && cfg.server_bin.is_some() && cfg.model_path.is_some() {
                            ComponentStatus::Ready
                        } else {
                            ComponentStatus::Unconfigured
                        };
                    ProviderHealth {
                        id: "whisper_server".to_owned(),
                        kind: ProviderKind::Asr,
                        status,
                        active_model: cfg.model_path,
                        endpoint: Some(url),
                        detail: Some(if status == ComponentStatus::Ready {
                            "auto-start ready on demand".to_owned()
                        } else {
                            err
                        }),
                    }
                }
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
            let duration_ms = audio.duration_ms();
            if audio.samples_16k.is_empty() {
                return Ok(TranscriptionResult {
                    text: String::new(),
                    raw_text: Some(String::new()),
                    detected_language: options.language,
                    provider_id: Some("whisper_server".to_owned()),
                    model_id: options.model_id,
                    duration_ms: 0,
                    notes: vec!["Empty audio buffer skipped.".to_owned()],
                });
            }

            let cfg = self.settings.read().await.clone();
            self.ensure_running(&cfg).await?;

            let wav_bytes = encode_wav_bytes(&audio.samples_16k, TARGET_SAMPLE_RATE)?;
            let language = options
                .language
                .clone()
                .filter(|l| !l.trim().is_empty())
                .unwrap_or_else(|| "auto".to_owned());

            let file_part = Part::bytes(wav_bytes)
                .file_name("capture.wav")
                .mime_str("audio/wav")
                .map_err(|e| InferenceError::Invocation(e.to_string()))?;

            let mut form = Form::new()
                .part("file", file_part)
                .text("response_format", "json")
                .text("language", language.clone())
                .text(
                    "translate",
                    if options.translate_to_english {
                        "true"
                    } else {
                        "false"
                    },
                );

            if let Some(prompt) = options.initial_prompt
                && !prompt.trim().is_empty()
            {
                form = form.text("prompt", prompt);
            }

            let url = format!("{}/inference", cfg.base_url());
            let resp = self
                .http
                .post(&url)
                .timeout(Duration::from_secs(cfg.timeout_seconds.max(10)))
                .multipart(form)
                .send()
                .await?;

            if !resp.status().is_success() {
                let code = resp.status();
                let body = resp.text().await.unwrap_or_default();
                return Err(InferenceError::Invocation(format!(
                    "whisper-server returned HTTP {code}: {}",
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
            let detected_language = if language == "auto" {
                payload
                    .get("language")
                    .and_then(serde_json::Value::as_str)
                    .map(ToOwned::to_owned)
            } else {
                Some(language)
            };

            Ok(TranscriptionResult {
                text,
                raw_text: Some(raw_text),
                detected_language,
                provider_id: Some("whisper_server".to_owned()),
                model_id: options.model_id.or_else(|| cfg.model_path.clone()),
                duration_ms,
                notes: vec![format!(
                    "Transcribed via whisper-server at {}",
                    cfg.base_url()
                )],
            })
        })
    }
}
