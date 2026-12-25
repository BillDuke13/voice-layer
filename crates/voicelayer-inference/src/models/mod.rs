//! Curated local model registry, hardware accelerator detection, and SHA-256 checksum-recording
//! downloader (with digest enforcement whenever a model entry pins an expected SHA-256).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;
use uuid::Uuid;
use voicelayer_core::{HardwareProfile, ModelInstallState, ModelKind, ModelSpec, now_epoch_millis};
use voicelayer_storage::{InstalledModelRow, Storage};

use crate::InferenceError;

/// Progress callback invoked during streaming model download.
pub type DownloadProgressFn = Box<dyn Fn(u64, Option<u64>, &str) + Send + Sync>;

/// Curated local models vetted for Apache-2.0 / MIT compatibility and desktop latency.
pub fn builtin_model_catalog() -> Vec<ModelSpec> {
    vec![
        ModelSpec {
            id: "silero-vad-v5".to_owned(),
            display_name: "Silero VAD v5 (ONNX)".to_owned(),
            kind: ModelKind::Vad,
            engine: "silero_onnx".to_owned(),
            description: "Ultra-light 32 ms frame-level voice activity detector eliminating silence hallucinations.".to_owned(),
            languages: vec!["multilingual".to_owned()],
            size_bytes: 2_327_524,
            download_url: "https://github.com/snakers4/silero-vad/raw/master/src/silero_vad/data/silero_vad.onnx".to_owned(),
            sha256: String::new(), // Empty sha256 accepts upstream rolling release while recording computed digest.
            filename: "silero_vad_v5.onnx".to_owned(),
            license: "MIT".to_owned(),
            recommended: true,
            state: ModelInstallState::Available,
            local_path: None,
        },
        ModelSpec {
            id: "parakeet-tdt-0.6b-v3-int8".to_owned(),
            display_name: "NVIDIA Parakeet TDT 0.6B v3 (INT8 ONNX)".to_owned(),
            kind: ModelKind::Asr,
            engine: "onnx_parakeet".to_owned(),
            description: "High-accuracy, faster-than-realtime CPU/GPU multilingual ASR (English + 24 European languages).".to_owned(),
            languages: vec!["en".to_owned(), "es".to_owned(), "fr".to_owned(), "de".to_owned(), "multilingual".to_owned()],
            size_bytes: 670_000_000,
            download_url: "https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/main/encoder-model.int8.onnx".to_owned(),
            sha256: String::new(),
            filename: "parakeet-tdt-0.6b-v3-int8.onnx".to_owned(),
            license: "CC-BY-4.0".to_owned(),
            recommended: true,
            state: ModelInstallState::Available,
            local_path: None,
        },
        ModelSpec {
            id: "sensevoice-small-int8".to_owned(),
            display_name: "SenseVoice Small (INT8 ONNX)".to_owned(),
            kind: ModelKind::Asr,
            engine: "onnx_sensevoice".to_owned(),
            description: "Low-latency CJK + English ASR (ZH/EN/JA/KO/YUE) with automatic punctuation.".to_owned(),
            languages: vec!["zh".to_owned(), "en".to_owned(), "ja".to_owned(), "ko".to_owned(), "yue".to_owned()],
            size_bytes: 238_000_000,
            download_url: "https://huggingface.co/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/main/model.int8.onnx".to_owned(),
            sha256: String::new(),
            filename: "sensevoice-small-int8.onnx".to_owned(),
            license: "MIT".to_owned(),
            recommended: true,
            state: ModelInstallState::Available,
            local_path: None,
        },
        ModelSpec {
            id: "moonshine-base-onnx".to_owned(),
            display_name: "Moonshine Base (ONNX)".to_owned(),
            kind: ModelKind::Asr,
            engine: "onnx_moonshine".to_owned(),
            description: "Compact streaming-friendly English speech recognizer (~62M params).".to_owned(),
            languages: vec!["en".to_owned()],
            size_bytes: 165_000_000,
            download_url: "https://huggingface.co/UsefulSensors/moonshine/resolve/main/onnx/merged/base/float/encoder_model.onnx".to_owned(),
            sha256: String::new(),
            filename: "moonshine-base.onnx".to_owned(),
            license: "MIT".to_owned(),
            recommended: false,
            state: ModelInstallState::Available,
            local_path: None,
        },
        ModelSpec {
            id: "whisper-large-v3-turbo-q5_0".to_owned(),
            display_name: "Whisper Large v3 Turbo (GGML Q5_0)".to_owned(),
            kind: ModelKind::Asr,
            engine: "whisper_server".to_owned(),
            description: "99-language Whisper Large v3 Turbo quantized for Apple Silicon Metal & NVIDIA/Vulkan GPUs.".to_owned(),
            languages: vec!["multilingual".to_owned()],
            size_bytes: 574_041_195,
            download_url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin".to_owned(),
            sha256: String::new(),
            filename: "ggml-large-v3-turbo-q5_0.bin".to_owned(),
            license: "MIT".to_owned(),
            recommended: true,
            state: ModelInstallState::Available,
            local_path: None,
        },
        ModelSpec {
            id: "whisper-base-q5_1".to_owned(),
            display_name: "Whisper Base (GGML Q5_1)".to_owned(),
            kind: ModelKind::Asr,
            engine: "whisper_server".to_owned(),
            description: "Tiny 60 MB Whisper model ideal for rapid CPU dictation and CI smoke tests.".to_owned(),
            languages: vec!["multilingual".to_owned()],
            size_bytes: 59_707_625,
            download_url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base-q5_1.bin".to_owned(),
            sha256: String::new(),
            filename: "ggml-base-q5_1.bin".to_owned(),
            license: "MIT".to_owned(),
            recommended: false,
            state: ModelInstallState::Available,
            local_path: None,
        },
        ModelSpec {
            id: "gemma-4-e4b-q4_k_m".to_owned(),
            display_name: "Gemma 4 E4B Instruct (GGUF Q4_K_M)".to_owned(),
            kind: ModelKind::Llm,
            engine: "openai_http".to_owned(),
            description: "Fast local open-weights LLM for compose, rewrite, and technical translation via llama-server.".to_owned(),
            languages: vec!["multilingual".to_owned()],
            size_bytes: 2_850_000_000,
            download_url: "https://huggingface.co/ggml-org/gemma-4-E4B-it-GGUF/resolve/main/gemma-4-E4B-it-Q4_K_M.gguf".to_owned(),
            sha256: String::new(),
            filename: "gemma-4-E4B-it-Q4_K_M.gguf".to_owned(),
            license: "Apache-2.0".to_owned(),
            recommended: true,
            state: ModelInstallState::Available,
            local_path: None,
        },
    ]
}

/// Detect local CPU/GPU hardware accelerators to guide model recommendations.
pub fn detect_hardware_profile() -> HardwareProfile {
    let os = std::env::consts::OS.to_owned();
    let arch = std::env::consts::ARCH.to_owned();
    let cpu_cores = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(4);

    let mut accelerators = Vec::new();
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        accelerators.push("metal".to_owned());
        accelerators.push("neon".to_owned());
    }
    #[cfg(target_os = "linux")]
    {
        if Path::new("/dev/nvidiactl").exists()
            || std::process::Command::new("nvidia-smi")
                .arg("-L")
                .output()
                .is_ok_and(|o| o.status.success())
        {
            accelerators.push("cuda".to_owned());
        }
        if Path::new("/usr/share/vulkan/icd.d").is_dir()
            && std::fs::read_dir("/usr/share/vulkan/icd.d")
                .map(|mut d| d.next().is_some())
                .unwrap_or(false)
        {
            accelerators.push("vulkan".to_owned());
        }
    }
    accelerators.push("cpu".to_owned());

    let has_gpu = accelerators
        .iter()
        .any(|a| matches!(a.as_str(), "metal" | "cuda" | "vulkan"));
    let (recommended_asr_engine, recommended_asr_model) = if has_gpu {
        (
            "whisper_server".to_owned(),
            "whisper-large-v3-turbo-q5_0".to_owned(),
        )
    } else {
        ("whisper_server".to_owned(), "whisper-base-q5_1".to_owned())
    };

    HardwareProfile {
        os,
        arch,
        cpu_cores,
        accelerators,
        recommended_asr_engine,
        recommended_asr_model,
    }
}

/// Manages local model files, catalog hydration, SHA-256 verification, and downloads.
#[derive(Clone)]
pub struct ModelManager {
    models_dir: PathBuf,
    storage: Storage,
    http: reqwest::Client,
    catalog: Vec<ModelSpec>,
    pull_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
}

struct PartFileGuard {
    path: PathBuf,
    armed: bool,
}

impl PartFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PartFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl ModelManager {
    pub fn new(models_dir: PathBuf, storage: Storage) -> Self {
        Self::with_catalog(models_dir, storage, builtin_model_catalog())
    }

    pub fn with_catalog(models_dir: PathBuf, storage: Storage, catalog: Vec<ModelSpec>) -> Self {
        Self {
            models_dir,
            storage,
            http: reqwest::Client::builder()
                .user_agent("VoiceLayer/0.3")
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            catalog,
            pull_locks: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn models_dir(&self) -> &Path {
        &self.models_dir
    }

    /// Return all cataloged models enriched with installed/active state from SQLite & disk.
    ///
    /// `active_ids` may contain the active ASR, VAD, and LLM model identifiers or local paths.
    pub fn list(&self, active_ids: &[&str]) -> Result<Vec<ModelSpec>, InferenceError> {
        let installed = self.storage.list_installed_models()?;
        let mut out = Vec::with_capacity(self.catalog.len());
        for spec in &self.catalog {
            let mut item = spec.clone();
            if let Some(row) = installed.iter().find(|r| r.id == item.id)
                && Path::new(&row.path).is_file()
            {
                item.local_path = Some(row.path.clone());
                let is_active = active_ids
                    .iter()
                    .any(|active| *active == item.id || *active == row.path);
                item.state = if is_active {
                    ModelInstallState::Active
                } else {
                    ModelInstallState::Installed
                };
            }
            out.push(item);
        }
        Ok(out)
    }

    /// Find an installed model's local filesystem path by `model_id`.
    pub fn resolve_installed_path(
        &self,
        model_id: &str,
    ) -> Result<Option<PathBuf>, InferenceError> {
        let installed = self.storage.list_installed_models()?;
        Ok(installed
            .into_iter()
            .find(|r| r.id == model_id)
            .map(|r| PathBuf::from(r.path))
            .filter(|p| p.is_file()))
    }

    /// Stream-download `model_id`, verify SHA-256 (when pinned), atomically move into place,
    /// and record in SQLite. Concurrent pulls of the same model are serialized cleanly.
    pub async fn pull(
        &self,
        model_id: &str,
        progress: Option<DownloadProgressFn>,
    ) -> Result<ModelSpec, InferenceError> {
        let mut spec = self
            .catalog
            .iter()
            .find(|m| m.id == model_id)
            .cloned()
            .ok_or_else(|| {
                InferenceError::InvalidRequest(format!("unknown model id `{model_id}`"))
            })?;

        let model_lock = {
            let mut map = self.pull_locks.lock().await;
            Arc::clone(
                map.entry(model_id.to_owned())
                    .or_insert_with(|| Arc::new(Mutex::new(()))),
            )
        };
        let _pull_guard = model_lock.lock().await;

        tokio::fs::create_dir_all(&self.models_dir).await?;
        let final_path = self.models_dir.join(&spec.filename);
        let part_path = self
            .models_dir
            .join(format!("{}.{}.part", spec.filename, Uuid::new_v4()));
        let mut cleanup = PartFileGuard::new(part_path.clone());

        if let Some(cb) = &progress {
            cb(0, Some(spec.size_bytes), "connecting");
        }

        let response = self
            .http
            .get(&spec.download_url)
            .send()
            .await?
            .error_for_status()?;
        let total = response.content_length().or(Some(spec.size_bytes));
        let mut file = tokio::fs::File::create(&part_path).await?;
        let mut hasher = Sha256::new();
        let mut downloaded: u64 = 0;
        let mut last_emit = Instant::now() - Duration::from_secs(1);

        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            file.write_all(&chunk).await?;
            hasher.update(&chunk);
            downloaded += chunk.len() as u64;
            if let Some(cb) = &progress
                && last_emit.elapsed() >= Duration::from_millis(150)
            {
                cb(downloaded, total, "downloading");
                last_emit = Instant::now();
            }
        }
        file.flush().await?;
        drop(file);

        let digest = hex_lower(&hasher.finalize());
        if !spec.sha256.is_empty() && !spec.sha256.eq_ignore_ascii_case(&digest) {
            return Err(InferenceError::Invocation(format!(
                "SHA-256 mismatch for {}: expected {}, got {}",
                spec.id, spec.sha256, digest
            )));
        }

        if let Some(cb) = &progress {
            cb(downloaded, total, "verifying");
        }

        tokio::fs::rename(&part_path, &final_path).await?;
        cleanup.disarm();

        let path_str = final_path.display().to_string();
        self.storage.upsert_installed_model(&InstalledModelRow {
            id: spec.id.clone(),
            kind: spec.kind,
            engine: spec.engine.clone(),
            path: path_str.clone(),
            sha256: digest,
            size_bytes: downloaded,
            installed_at_millis: now_epoch_millis(),
        })?;

        if let Some(cb) = &progress {
            cb(downloaded, total, "installed");
        }

        spec.state = ModelInstallState::Installed;
        spec.local_path = Some(path_str);
        spec.size_bytes = downloaded;
        Ok(spec)
    }

    /// Delete a downloaded model from disk and SQLite.
    pub async fn remove(&self, model_id: &str) -> Result<(), InferenceError> {
        if let Some(path) = self.resolve_installed_path(model_id)? {
            let _ = tokio::fs::remove_file(path).await;
        }
        self.storage.delete_installed_model(model_id)?;
        Ok(())
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use axum::{Router, routing::get};
    use tokio::net::TcpListener;

    use super::*;

    #[tokio::test]
    async fn pull_verifies_sha256_and_records_in_sqlite() {
        let payload = b"voicelayer-model-weights-v0.3";
        let expected_sha = hex_lower(&Sha256::digest(payload));

        let app = Router::new().route("/model.bin", get(move || async move { payload.as_slice() }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::open_in_memory().unwrap();
        let catalog = vec![ModelSpec {
            id: "test-model".to_owned(),
            display_name: "Test Model".to_owned(),
            kind: ModelKind::Asr,
            engine: "whisper_server".to_owned(),
            description: "Synthetic test fixture".to_owned(),
            languages: vec!["en".to_owned()],
            size_bytes: payload.len() as u64,
            download_url: format!("http://{addr}/model.bin"),
            sha256: expected_sha,
            filename: "test-model.bin".to_owned(),
            license: "MIT".to_owned(),
            recommended: true,
            state: ModelInstallState::Available,
            local_path: None,
        }];

        let manager = ModelManager::with_catalog(dir.path().to_path_buf(), storage, catalog);
        let installed = manager.pull("test-model", None).await.unwrap();
        assert_eq!(installed.state, ModelInstallState::Installed);
        assert!(Path::new(installed.local_path.as_deref().unwrap()).is_file());

        let listed = manager.list(&["test-model"]).unwrap();
        assert_eq!(listed[0].state, ModelInstallState::Active);

        manager.remove("test-model").await.unwrap();
        assert!(
            manager
                .resolve_installed_path("test-model")
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn pull_cleans_up_part_file_on_sha256_mismatch() {
        let payload = b"corrupted-model-weights";
        let app = Router::new().route("/bad.bin", get(move || async move { payload.as_slice() }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::open_in_memory().unwrap();
        let catalog = vec![ModelSpec {
            id: "bad-model".to_owned(),
            display_name: "Bad Model".to_owned(),
            kind: ModelKind::Asr,
            engine: "whisper_server".to_owned(),
            description: "Corrupted fixture".to_owned(),
            languages: vec!["en".to_owned()],
            size_bytes: payload.len() as u64,
            download_url: format!("http://{addr}/bad.bin"),
            sha256: "0000000000000000000000000000000000000000000000000000000000000000".to_owned(),
            filename: "bad-model.bin".to_owned(),
            license: "MIT".to_owned(),
            recommended: false,
            state: ModelInstallState::Available,
            local_path: None,
        }];

        let manager = ModelManager::with_catalog(dir.path().to_path_buf(), storage, catalog);
        let err = manager.pull("bad-model", None).await.unwrap_err();
        assert!(err.to_string().contains("SHA-256 mismatch"));
        let remaining: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert!(remaining.is_empty(), "expected .part file to be cleaned up");
    }
}
