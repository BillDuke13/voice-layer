//! Shared async HTTP/1.1 + Server-Sent Events client over the local Unix domain socket.

use std::path::{Path, PathBuf};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde::{Serialize, de::DeserializeOwned};
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::config::VoiceLayerConfig;
use crate::domain::{
    AudioDeviceInfo, CaptureSession, ComposeRequest, CompositionReceipt, CreatePresetRequest,
    CreateSnippetRequest, CreateVocabularyRequest, DictationCaptureResult, EventEnvelope,
    FocusedAppContext, HealthResponse, HistoryQuery, HistoryRecord, InjectRequest, InjectionPlan,
    InjectionReceipt, ModelSpec, ProblemDetails, PromptPreset, ProviderDescriptor, RewriteRequest,
    SelectionActionRequest, Snippet, StartDictationRequest, StopDictationRequest,
    TranscribeRequest, TranscriptionResult, TranslateRequest, VocabularyEntry, WorkflowStreamDelta,
};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("unable to connect to voicelayerd at {socket_path}: {source}")]
    Connect {
        socket_path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("HTTP transport error: {0}")]
    Http(#[from] hyper::Error),
    #[error("HTTP request build error: {0}")]
    HttpBuild(#[from] hyper::http::Error),
    #[error("JSON encode/decode error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("daemon returned HTTP {status}: {detail}")]
    Api { status: u16, detail: String },
    #[error("invalid UTF-8 in SSE stream: {0}")]
    Utf8(#[from] std::string::FromUtf8Error),
}

/// Typed client talking to `voicelayerd` over its local Unix domain socket.
#[derive(Debug, Clone)]
pub struct DaemonClient {
    socket_path: PathBuf,
}

impl DaemonClient {
    pub fn new(socket_path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
        }
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    pub async fn health(&self) -> Result<HealthResponse, ClientError> {
        self.get_json("/v1/health").await
    }

    pub async fn refresh_health(&self) -> Result<HealthResponse, ClientError> {
        self.post_empty("/v1/health/refresh").await
    }

    pub async fn providers(&self) -> Result<Vec<ProviderDescriptor>, ClientError> {
        #[derive(serde::Deserialize)]
        struct Wrap {
            providers: Vec<ProviderDescriptor>,
        }
        let wrap: Wrap = self.get_json("/v1/providers").await?;
        Ok(wrap.providers)
    }

    pub async fn audio_devices(&self) -> Result<Vec<AudioDeviceInfo>, ClientError> {
        self.get_json("/v1/audio/devices").await
    }

    pub async fn get_config(&self) -> Result<VoiceLayerConfig, ClientError> {
        self.get_json("/v1/config").await
    }

    pub async fn update_config(
        &self,
        config: &VoiceLayerConfig,
    ) -> Result<VoiceLayerConfig, ClientError> {
        self.send_json(Method::PATCH, "/v1/config", Some(config))
            .await
    }

    pub async fn sessions(&self) -> Result<Vec<CaptureSession>, ClientError> {
        self.get_json("/v1/sessions").await
    }

    pub async fn start_dictation(
        &self,
        req: &StartDictationRequest,
    ) -> Result<CaptureSession, ClientError> {
        self.post_json("/v1/sessions/dictation/start", req).await
    }

    pub async fn stop_dictation(
        &self,
        session_id: Uuid,
        req: &StopDictationRequest,
    ) -> Result<DictationCaptureResult, ClientError> {
        self.post_json(&format!("/v1/sessions/dictation/{session_id}/stop"), req)
            .await
    }

    pub async fn cancel_dictation(&self, session_id: Uuid) -> Result<(), ClientError> {
        let _: serde_json::Value = self
            .post_empty(&format!("/v1/sessions/dictation/{session_id}/cancel"))
            .await?;
        Ok(())
    }

    pub async fn transcribe(
        &self,
        req: &TranscribeRequest,
    ) -> Result<TranscriptionResult, ClientError> {
        self.post_json("/v1/transcriptions", req).await
    }

    pub async fn compose(&self, req: &ComposeRequest) -> Result<CompositionReceipt, ClientError> {
        self.post_json("/v1/workflows/compose", req).await
    }

    pub async fn rewrite(&self, req: &RewriteRequest) -> Result<CompositionReceipt, ClientError> {
        self.post_json("/v1/workflows/rewrite", req).await
    }

    pub async fn translate(
        &self,
        req: &TranslateRequest,
    ) -> Result<CompositionReceipt, ClientError> {
        self.post_json("/v1/workflows/translate", req).await
    }

    pub async fn selection_action(
        &self,
        req: &SelectionActionRequest,
    ) -> Result<CompositionReceipt, ClientError> {
        self.post_json("/v1/workflows/selection-action", req).await
    }

    /// Stream tokens from any workflow endpoint (`compose`, `rewrite`, `translate`, `selection-action`).
    pub async fn stream_workflow<B: Serialize>(
        &self,
        path: &str,
        body: &B,
        tx: mpsc::UnboundedSender<WorkflowStreamDelta>,
    ) -> Result<(), ClientError> {
        let payload = serde_json::to_vec(body)?;
        let mut resp = self
            .raw_request(Method::POST, path, Some(payload), Some("text/event-stream"))
            .await?;
        let status = resp.status();
        if !status.is_success() {
            let bytes = resp.into_body().collect().await?.to_bytes();
            return Err(api_error(status, &bytes));
        }
        let mut raw_buf = Vec::<u8>::new();
        while let Some(frame) = resp.body_mut().frame().await {
            let frame = frame?;
            if let Some(chunk) = frame.data_ref() {
                raw_buf.extend_from_slice(chunk);
                if raw_buf.len() > MAX_SSE_BUFFER_BYTES {
                    return Err(ClientError::Api {
                        status: 502,
                        detail: "SSE frame exceeded maximum buffer size".to_owned(),
                    });
                }
                while let Some(block) = take_next_sse_block(&mut raw_buf) {
                    if let Ok(text) = String::from_utf8(block)
                        && let Some(data) = extract_sse_data(&text)
                        && let Ok(delta) = serde_json::from_str::<WorkflowStreamDelta>(&data)
                        && tx.send(delta).is_err()
                    {
                        return Ok(());
                    }
                }
            }
        }
        if !raw_buf.is_empty()
            && let Ok(text) = String::from_utf8(raw_buf)
            && let Some(data) = extract_sse_data(&text)
            && let Ok(delta) = serde_json::from_str::<WorkflowStreamDelta>(&data)
        {
            let _ = tx.send(delta);
        }
        Ok(())
    }

    pub async fn host_context(&self) -> Result<FocusedAppContext, ClientError> {
        self.get_json("/v1/host/context").await
    }

    pub async fn plan_injection(&self, req: &InjectRequest) -> Result<InjectionPlan, ClientError> {
        self.post_json("/v1/inject/plan", req).await
    }

    pub async fn execute_injection(
        &self,
        req: &InjectRequest,
    ) -> Result<InjectionReceipt, ClientError> {
        self.post_json("/v1/inject/execute", req).await
    }

    pub async fn paste_last(&self) -> Result<InjectionReceipt, ClientError> {
        self.post_empty("/v1/inject/paste-last").await
    }

    pub async fn list_models(&self) -> Result<Vec<ModelSpec>, ClientError> {
        self.get_json("/v1/models").await
    }

    pub async fn pull_model(&self, model_id: &str) -> Result<ModelSpec, ClientError> {
        self.post_empty(&format!("/v1/models/{}/pull", url_encode(model_id)))
            .await
    }

    pub async fn activate_model(&self, model_id: &str) -> Result<ModelSpec, ClientError> {
        self.post_empty(&format!("/v1/models/{}/activate", url_encode(model_id)))
            .await
    }

    pub async fn delete_model(&self, model_id: &str) -> Result<(), ClientError> {
        let _: serde_json::Value = self
            .send_json::<(), _>(
                Method::DELETE,
                &format!("/v1/models/{}", url_encode(model_id)),
                None,
            )
            .await?;
        Ok(())
    }

    pub async fn list_vocabulary(&self) -> Result<Vec<VocabularyEntry>, ClientError> {
        self.get_json("/v1/vocabulary").await
    }

    pub async fn add_vocabulary(
        &self,
        req: &CreateVocabularyRequest,
    ) -> Result<VocabularyEntry, ClientError> {
        self.post_json("/v1/vocabulary", req).await
    }

    pub async fn delete_vocabulary(&self, id: Uuid) -> Result<(), ClientError> {
        let _: serde_json::Value = self
            .send_json::<(), _>(Method::DELETE, &format!("/v1/vocabulary/{id}"), None)
            .await?;
        Ok(())
    }

    pub async fn list_snippets(&self) -> Result<Vec<Snippet>, ClientError> {
        self.get_json("/v1/snippets").await
    }

    pub async fn add_snippet(&self, req: &CreateSnippetRequest) -> Result<Snippet, ClientError> {
        self.post_json("/v1/snippets", req).await
    }

    pub async fn delete_snippet(&self, id: Uuid) -> Result<(), ClientError> {
        let _: serde_json::Value = self
            .send_json::<(), _>(Method::DELETE, &format!("/v1/snippets/{id}"), None)
            .await?;
        Ok(())
    }

    pub async fn list_presets(&self) -> Result<Vec<PromptPreset>, ClientError> {
        self.get_json("/v1/presets").await
    }

    pub async fn add_preset(&self, req: &CreatePresetRequest) -> Result<PromptPreset, ClientError> {
        self.post_json("/v1/presets", req).await
    }

    pub async fn delete_preset(&self, id: &str) -> Result<(), ClientError> {
        let _: serde_json::Value = self
            .send_json::<(), _>(
                Method::DELETE,
                &format!("/v1/presets/{}", url_encode(id)),
                None,
            )
            .await?;
        Ok(())
    }

    pub async fn list_history(
        &self,
        query: &HistoryQuery,
    ) -> Result<Vec<HistoryRecord>, ClientError> {
        let mut params = Vec::new();
        if let Some(q) = &query.q
            && !q.trim().is_empty()
        {
            params.push(format!("q={}", url_encode(q)));
        }
        if let Some(mode) = &query.mode
            && !mode.trim().is_empty()
        {
            params.push(format!("mode={}", url_encode(mode)));
        }
        if let Some(limit) = query.limit {
            params.push(format!("limit={limit}"));
        }
        if let Some(offset) = query.offset {
            params.push(format!("offset={offset}"));
        }
        let path = if params.is_empty() {
            "/v1/history".to_owned()
        } else {
            format!("/v1/history?{}", params.join("&"))
        };
        self.get_json(&path).await
    }

    pub async fn delete_history(&self, id: Uuid) -> Result<(), ClientError> {
        let _: serde_json::Value = self
            .send_json::<(), _>(Method::DELETE, &format!("/v1/history/{id}"), None)
            .await?;
        Ok(())
    }

    /// Subscribe to `/v1/events/stream` and forward parsed [`EventEnvelope`] frames to `tx`.
    pub async fn stream_events(
        &self,
        tx: mpsc::UnboundedSender<EventEnvelope>,
    ) -> Result<(), ClientError> {
        let mut resp = self
            .raw_request(
                Method::GET,
                "/v1/events/stream",
                None,
                Some("text/event-stream"),
            )
            .await?;
        let status = resp.status();
        if !status.is_success() {
            let bytes = resp.into_body().collect().await?.to_bytes();
            return Err(api_error(status, &bytes));
        }

        let mut raw_buf = Vec::<u8>::new();
        while let Some(frame) = resp.body_mut().frame().await {
            let frame = frame?;
            if let Some(chunk) = frame.data_ref() {
                raw_buf.extend_from_slice(chunk);
                if raw_buf.len() > MAX_SSE_BUFFER_BYTES {
                    return Err(ClientError::Api {
                        status: 502,
                        detail: "SSE event exceeded maximum buffer size".to_owned(),
                    });
                }
                while let Some(block) = take_next_sse_block(&mut raw_buf) {
                    if let Ok(text) = String::from_utf8(block)
                        && let Some(data) = extract_sse_data(&text)
                        && let Ok(envelope) = serde_json::from_str::<EventEnvelope>(&data)
                        && tx.send(envelope).is_err()
                    {
                        return Ok(());
                    }
                }
            }
        }
        if !raw_buf.is_empty()
            && let Ok(text) = String::from_utf8(raw_buf)
            && let Some(data) = extract_sse_data(&text)
            && let Ok(envelope) = serde_json::from_str::<EventEnvelope>(&data)
        {
            let _ = tx.send(envelope);
        }
        Ok(())
    }

    async fn get_json<R: DeserializeOwned>(&self, path: &str) -> Result<R, ClientError> {
        self.send_json::<(), R>(Method::GET, path, None).await
    }

    async fn post_json<B: Serialize, R: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<R, ClientError> {
        self.send_json(Method::POST, path, Some(body)).await
    }

    async fn post_empty<R: DeserializeOwned>(&self, path: &str) -> Result<R, ClientError> {
        self.send_json::<(), R>(Method::POST, path, None).await
    }

    async fn send_json<B: Serialize, R: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
    ) -> Result<R, ClientError> {
        let payload = match body {
            Some(b) => Some(serde_json::to_vec(b)?),
            None => None,
        };
        let resp = self
            .raw_request(method, path, payload, Some("application/json"))
            .await?;
        let status = resp.status();
        let bytes = resp.into_body().collect().await?.to_bytes();
        if !status.is_success() {
            return Err(api_error(status, &bytes));
        }
        Ok(serde_json::from_slice(&bytes)?)
    }

    async fn raw_request(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        accept: Option<&str>,
    ) -> Result<hyper::Response<hyper::body::Incoming>, ClientError> {
        let stream = UnixStream::connect(&self.socket_path)
            .await
            .map_err(|source| ClientError::Connect {
                socket_path: self.socket_path.clone(),
                source,
            })?;
        let io = TokioIo::new(stream);
        let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await?;
        tokio::spawn(async move {
            let _ = conn.await;
        });

        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost");
        if let Some(accept_hdr) = accept {
            builder = builder.header("accept", accept_hdr);
        }
        let body_bytes = if let Some(payload) = body {
            builder = builder.header("content-type", "application/json");
            Bytes::from(payload)
        } else {
            Bytes::new()
        };
        let req = builder.body(Full::new(body_bytes))?;
        Ok(sender.send_request(req).await?)
    }
}

fn api_error(status: StatusCode, bytes: &[u8]) -> ClientError {
    let detail = serde_json::from_slice::<ProblemDetails>(bytes)
        .map(|p| format!("{}: {}", p.title, p.detail))
        .unwrap_or_else(|_| String::from_utf8_lossy(bytes).trim().to_owned());
    ClientError::Api {
        status: status.as_u16(),
        detail,
    }
}

fn extract_sse_data(block: &str) -> Option<String> {
    let mut lines = Vec::new();
    for line in block.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("data:") {
            lines.push(rest.trim_start());
        }
    }
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

const MAX_SSE_BUFFER_BYTES: usize = 4 * 1024 * 1024;

/// Extract the next complete SSE block delimited by `\n\n` or `\r\n\r\n` without breaking UTF-8.
fn take_next_sse_block(buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    let mut i = 0;
    while i + 1 < buf.len() {
        if buf[i] == b'\n' && buf[i + 1] == b'\n' {
            let block = buf[..i].to_vec();
            buf.drain(..i + 2);
            return Some(block);
        }
        if i + 3 < buf.len()
            && buf[i] == b'\r'
            && buf[i + 1] == b'\n'
            && buf[i + 2] == b'\r'
            && buf[i + 3] == b'\n'
        {
            let block = buf[..i].to_vec();
            buf.drain(..i + 4);
            return Some(block);
        }
        i += 1;
    }
    None
}

fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_byte_framer_preserves_split_multibyte_utf8_and_crlf() {
        let payload = "data: {\"text\":\"你好世界\"}\r\n\r\n".as_bytes();
        let split_at = 17;
        let mut buf = Vec::new();
        buf.extend_from_slice(&payload[..split_at]);
        assert!(take_next_sse_block(&mut buf).is_none());
        buf.extend_from_slice(&payload[split_at..]);
        let block = take_next_sse_block(&mut buf).unwrap();
        let text = String::from_utf8(block).unwrap();
        assert_eq!(
            extract_sse_data(&text).as_deref(),
            Some("{\"text\":\"你好世界\"}")
        );
    }
}
