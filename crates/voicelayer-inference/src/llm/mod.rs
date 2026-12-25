//! Pure-Rust OpenAI-compatible Chat Completions engine with native SSE token streaming
//! and optional local `llama-server` process supervision.

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, RwLock, mpsc};
use voicelayer_core::{
    ComponentStatus, LlmSettings, ProviderCapabilities, ProviderDescriptor, ProviderHealth,
    ProviderKind,
};

use crate::traits::{InferenceError, LlmEngine, LlmRequest, LlmResponse, TokenStream};

/// Streams or completes chat prompts against any OpenAI-compatible endpoint
/// (local `llama-server`, Ollama, LM Studio, or optional cloud APIs).
pub struct OpenAiCompatibleLlm {
    settings: Arc<RwLock<LlmSettings>>,
    http: reqwest::Client,
    managed_child: Arc<Mutex<Option<Child>>>,
}

impl OpenAiCompatibleLlm {
    pub fn new(settings: LlmSettings) -> Self {
        Self {
            settings: Arc::new(RwLock::new(settings)),
            http: reqwest::Client::new(),
            managed_child: Arc::new(Mutex::new(None)),
        }
    }

    pub async fn update_settings(&self, next: LlmSettings) {
        let should_stop = {
            let mut cur = self.settings.write().await;
            let changed = cur.endpoint != next.endpoint
                || cur.model_path != next.model_path
                || cur.hf_repo != next.hf_repo
                || cur.server_bin != next.server_bin
                || cur.server_args != next.server_args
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

    pub fn chat_completions_url(endpoint: &str) -> String {
        let trimmed = endpoint.trim_end_matches('/');
        if trimmed.ends_with("/v1/chat/completions") {
            trimmed.to_owned()
        } else if trimmed.ends_with("/v1") {
            format!("{trimmed}/chat/completions")
        } else {
            format!("{trimmed}/v1/chat/completions")
        }
    }

    pub fn models_url(endpoint: &str) -> String {
        let trimmed = endpoint.trim_end_matches('/');
        if let Some(prefix) = trimmed.strip_suffix("/chat/completions") {
            format!("{prefix}/models")
        } else if trimmed.ends_with("/v1") {
            format!("{trimmed}/models")
        } else {
            format!("{trimmed}/v1/models")
        }
    }

    /// Strictly validate that `endpoint` is an `http`/`https` loopback URL and extract its port.
    pub fn parse_local_endpoint_port(endpoint: &str) -> Option<u16> {
        let parsed = reqwest::Url::parse(endpoint).ok()?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return None;
        }
        let host = parsed.host_str()?;
        let is_loopback = host.eq_ignore_ascii_case("localhost")
            || host == "127.0.0.1"
            || host == "::1"
            || host == "[::1]";
        if !is_loopback {
            return None;
        }
        parsed.port_or_known_default()
    }

    async fn probe(&self, cfg: &LlmSettings) -> Result<(), String> {
        let Some(endpoint) = cfg.endpoint.as_deref().filter(|e| !e.trim().is_empty()) else {
            return Err("LLM endpoint not configured".to_owned());
        };
        let mut req = self
            .http
            .get(Self::models_url(endpoint))
            .timeout(Duration::from_secs(4));
        if let Some(key) = cfg.api_key.as_deref().filter(|k| !k.trim().is_empty()) {
            req = req.bearer_auth(key);
        }
        let resp = req.send().await.map_err(|e| format!("unreachable: {e}"))?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(format!("HTTP {}", resp.status()))
        }
    }

    async fn ensure_ready(&self, cfg: &LlmSettings) -> Result<(), InferenceError> {
        if !cfg.is_configured() {
            return Err(InferenceError::Unavailable(
                "LLM provider is not configured; set `llm.endpoint` and `llm.model`.".to_owned(),
            ));
        }
        if self.probe(cfg).await.is_ok() {
            return Ok(());
        }
        if !cfg.auto_start {
            return Err(InferenceError::Unavailable(format!(
                "LLM endpoint `{}` is unreachable",
                cfg.endpoint.as_deref().unwrap_or("")
            )));
        }

        let endpoint = cfg.endpoint.as_deref().unwrap_or("");
        let port = Self::parse_local_endpoint_port(endpoint).ok_or_else(|| {
            InferenceError::Unavailable(
                "Automatic llama-server startup is only allowed for loopback http/https endpoints."
                    .to_owned(),
            )
        })?;
        let bin = cfg
            .server_bin
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("llama-server");

        let mut guard = self.managed_child.lock().await;
        if self.probe(cfg).await.is_ok() {
            return Ok(());
        }
        if let Some(mut stale) = guard.take() {
            let _ = stale.kill().await;
            let _ = stale.wait().await;
        }

        let mut cmd = Command::new(bin);
        if let Some(model_path) = cfg.model_path.as_deref().filter(|s| !s.trim().is_empty()) {
            cmd.args(["-m", model_path]);
        } else if let Some(hf_repo) = cfg.hf_repo.as_deref().filter(|s| !s.trim().is_empty()) {
            cmd.args(["-hf", hf_repo]);
        } else {
            return Err(InferenceError::Unavailable(
                "llama-server autostart requires `llm.model_path` or `llm.hf_repo`.".to_owned(),
            ));
        }
        cmd.args(["--port", &port.to_string()])
            .args(&cfg.server_args)
            .kill_on_drop(true);
        let child = cmd
            .spawn()
            .map_err(|e| InferenceError::Unavailable(format!("failed to spawn `{bin}`: {e}")))?;
        *guard = Some(child);

        for _ in 0..60 {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if let Some(child_ref) = guard.as_mut()
                && let Ok(Some(status)) = child_ref.try_wait()
            {
                *guard = None;
                return Err(InferenceError::Unavailable(format!(
                    "llama-server exited prematurely with status {status}"
                )));
            }
            if self.probe(cfg).await.is_ok() {
                return Ok(());
            }
        }
        if let Some(mut failed) = guard.take() {
            let _ = failed.kill().await;
            let _ = failed.wait().await;
        }
        Err(InferenceError::Unavailable(format!(
            "llama-server did not become reachable at {endpoint}"
        )))
    }
}

impl LlmEngine for OpenAiCompatibleLlm {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            id: "openai_llm".to_owned(),
            display_name: "OpenAI-Compatible LLM (Local / Cloud)".to_owned(),
            kind: ProviderKind::Llm,
            engine: "openai_http".to_owned(),
            local: true,
            available: true,
            capabilities: ProviderCapabilities {
                streaming_input: false,
                streaming_output: true,
                translate_to_english: true,
                initial_prompt_bias: false,
                word_timestamps: false,
                accelerators: vec![
                    "llama_server".to_owned(),
                    "ollama".to_owned(),
                    "http_sse".to_owned(),
                ],
            },
            license: "user_supplied".to_owned(),
            detail: Some(
                "Native SSE streaming chat completions for Compose, Rewrite, and Translate."
                    .to_owned(),
            ),
        }
    }

    fn health(&self) -> Pin<Box<dyn std::future::Future<Output = ProviderHealth> + Send + '_>> {
        Box::pin(async move {
            let cfg = self.settings.read().await.clone();
            if !cfg.is_configured() {
                return ProviderHealth {
                    id: "openai_llm".to_owned(),
                    kind: ProviderKind::Llm,
                    status: ComponentStatus::Unconfigured,
                    active_model: cfg.model,
                    endpoint: cfg.endpoint,
                    detail: Some(
                        "Configure `llm.endpoint` and `llm.model` to enable AI workflows."
                            .to_owned(),
                    ),
                };
            }
            match self.probe(&cfg).await {
                Ok(()) => ProviderHealth {
                    id: "openai_llm".to_owned(),
                    kind: ProviderKind::Llm,
                    status: ComponentStatus::Ready,
                    active_model: cfg.model,
                    endpoint: cfg.endpoint,
                    detail: Some("LLM endpoint reachable".to_owned()),
                },
                Err(err) => ProviderHealth {
                    id: "openai_llm".to_owned(),
                    kind: ProviderKind::Llm,
                    status: if cfg.auto_start {
                        ComponentStatus::Ready
                    } else {
                        ComponentStatus::Degraded
                    },
                    active_model: cfg.model,
                    endpoint: cfg.endpoint,
                    detail: Some(if cfg.auto_start {
                        "llama-server auto-start armed".to_owned()
                    } else {
                        err
                    }),
                },
            }
        })
    }

    fn complete(
        &self,
        request: LlmRequest,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<LlmResponse, InferenceError>> + Send + '_>>
    {
        Box::pin(async move {
            let cfg = self.settings.read().await.clone();
            self.ensure_ready(&cfg).await?;
            let endpoint = cfg.endpoint.as_deref().unwrap_or("");
            let model = cfg.model.clone().unwrap_or_default();

            let body = serde_json::json!({
                "model": model,
                "messages": [
                    { "role": "system", "content": request.system_prompt },
                    { "role": "user", "content": request.user_prompt },
                ],
                "temperature": request.temperature.unwrap_or(cfg.temperature),
                "stream": false,
            });

            let mut req = self
                .http
                .post(Self::chat_completions_url(endpoint))
                .timeout(Duration::from_secs(cfg.timeout_seconds.max(10)))
                .json(&body);
            if let Some(key) = cfg.api_key.as_deref().filter(|k| !k.trim().is_empty()) {
                req = req.bearer_auth(key);
            }

            let resp = req.send().await?;
            if !resp.status().is_success() {
                let code = resp.status();
                let text = resp.text().await.unwrap_or_default();
                return Err(InferenceError::Invocation(format!(
                    "LLM endpoint returned HTTP {code}: {}",
                    text.trim()
                )));
            }
            let payload: serde_json::Value = resp.json().await?;
            let content = extract_message_content(&payload).ok_or_else(|| {
                InferenceError::Invocation(
                    "LLM response missing choices[0].message.content".to_owned(),
                )
            })?;
            Ok(LlmResponse {
                text: content,
                model,
            })
        })
    }

    fn complete_stream(
        &self,
        request: LlmRequest,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<TokenStream, InferenceError>> + Send + '_>>
    {
        Box::pin(async move {
            let cfg = self.settings.read().await.clone();
            self.ensure_ready(&cfg).await?;
            let endpoint = cfg.endpoint.as_deref().unwrap_or("");
            let model = cfg.model.clone().unwrap_or_default();

            let body = serde_json::json!({
                "model": model,
                "messages": [
                    { "role": "system", "content": request.system_prompt },
                    { "role": "user", "content": request.user_prompt },
                ],
                "temperature": request.temperature.unwrap_or(cfg.temperature),
                "stream": true,
            });

            let mut req = self
                .http
                .post(Self::chat_completions_url(endpoint))
                .timeout(Duration::from_secs(cfg.timeout_seconds.max(10)))
                .json(&body);
            if let Some(key) = cfg.api_key.as_deref().filter(|k| !k.trim().is_empty()) {
                req = req.bearer_auth(key);
            }

            let resp = req.send().await?;
            if !resp.status().is_success() {
                let code = resp.status();
                let text = resp.text().await.unwrap_or_default();
                return Err(InferenceError::Invocation(format!(
                    "LLM streaming endpoint returned HTTP {code}: {}",
                    text.trim()
                )));
            }

            let (tx, mut rx) = mpsc::unbounded_channel::<Result<String, InferenceError>>();
            tokio::spawn(async move {
                let mut byte_stream = resp.bytes_stream();
                let mut raw_buf = Vec::<u8>::new();
                while let Some(chunk_res) = byte_stream.next().await {
                    match chunk_res {
                        Ok(bytes) => {
                            raw_buf.extend_from_slice(&bytes);
                            if raw_buf.len() > 4 * 1024 * 1024 {
                                let _ = tx.send(Err(InferenceError::Invocation(
                                    "LLM SSE line exceeded 4 MiB limit".to_owned(),
                                )));
                                return;
                            }
                            while let Some(nl) = raw_buf.iter().position(|&b| b == b'\n') {
                                let line_bytes: Vec<u8> = raw_buf.drain(..=nl).collect();
                                if let Ok(line) = std::str::from_utf8(&line_bytes)
                                    && let Some(delta) = parse_sse_token_line(line)
                                    && tx.send(Ok(delta)).is_err()
                                {
                                    return;
                                }
                            }
                        }
                        Err(err) => {
                            let _ = tx.send(Err(InferenceError::Http(err)));
                            return;
                        }
                    }
                }
                if !raw_buf.is_empty()
                    && let Ok(line) = std::str::from_utf8(&raw_buf)
                    && let Some(delta) = parse_sse_token_line(line)
                {
                    let _ = tx.send(Ok(delta));
                }
            });

            let stream = futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx));
            Ok(Box::pin(stream) as TokenStream)
        })
    }
}

fn parse_sse_token_line(line: &str) -> Option<String> {
    let data = line.trim().strip_prefix("data:")?.trim();
    if data.is_empty() || data == "[DONE]" {
        return None;
    }
    let json: serde_json::Value = serde_json::from_str(data).ok()?;
    let delta = json
        .pointer("/choices/0/delta/content")
        .and_then(serde_json::Value::as_str)?;
    (!delta.is_empty()).then(|| delta.to_owned())
}

fn extract_message_content(payload: &serde_json::Value) -> Option<String> {
    let content = payload.pointer("/choices/0/message/content")?;
    if let Some(s) = content.as_str() {
        let trimmed = s.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    if let Some(arr) = content.as_array() {
        let joined: Vec<&str> = arr
            .iter()
            .filter_map(|item| item.get("text").and_then(serde_json::Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !joined.is_empty() {
            return Some(joined.join("\n"));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::OpenAiCompatibleLlm;

    #[test]
    fn loopback_endpoint_parser_rejects_spoofed_hostnames() {
        assert_eq!(
            OpenAiCompatibleLlm::parse_local_endpoint_port("http://127.0.0.1:8080/v1"),
            Some(8080)
        );
        assert_eq!(
            OpenAiCompatibleLlm::parse_local_endpoint_port("http://localhost:8080/v1"),
            Some(8080)
        );
        assert_eq!(
            OpenAiCompatibleLlm::parse_local_endpoint_port("http://[::1]:8080/v1"),
            Some(8080)
        );
        assert_eq!(
            OpenAiCompatibleLlm::parse_local_endpoint_port("http://localhost.attacker.com:8080/v1"),
            None
        );
        assert_eq!(
            OpenAiCompatibleLlm::parse_local_endpoint_port("http://127.0.0.1.evil.example/v1"),
            None
        );
        assert_eq!(
            OpenAiCompatibleLlm::parse_local_endpoint_port("https://api.openai.com/v1"),
            None
        );
    }
}
