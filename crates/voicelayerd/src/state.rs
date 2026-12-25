//! Shared runtime application state for `voicelayerd`.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::{Mutex, RwLock};
use uuid::Uuid;
use voicelayer_audio::list_input_devices;
use voicelayer_core::{
    CaptureSession, ComponentStatus, HealthResponse, SessionState, VoiceLayerConfig,
    now_epoch_millis,
};
use voicelayer_host::HostEngine;
use voicelayer_inference::{BuiltinEngines, ModelManager, detect_hardware_profile};
use voicelayer_storage::Storage;

use crate::dictation::ActiveDictation;
use crate::events::EventBus;

const MAX_RECENT_SESSIONS: usize = 200;

type SyntheticAudioSlot = Arc<RwLock<Option<(Vec<f32>, u32)>>>;

/// Cloneable handle to all daemon subsystems.
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<RwLock<VoiceLayerConfig>>,
    pub config_path: Option<PathBuf>,
    pub storage: Storage,
    pub models: ModelManager,
    pub engines: BuiltinEngines,
    pub host: HostEngine,
    pub events: EventBus,
    sessions: Arc<RwLock<VecDeque<CaptureSession>>>,
    active_dictations: Arc<Mutex<HashMap<Uuid, ActiveDictation>>>,
    pub dictation_start_lock: Arc<Mutex<()>>,
    cached_health: Arc<RwLock<Option<HealthResponse>>>,
    synthetic_audio: SyntheticAudioSlot,
}

impl AppState {
    pub async fn new(
        config: VoiceLayerConfig,
        config_path: Option<PathBuf>,
        storage: Storage,
        host: HostEngine,
    ) -> Self {
        let models = ModelManager::new(config.daemon.models_dir(), storage.clone());
        let engines = BuiltinEngines::from_config(&config, models.clone()).await;
        Self {
            config: Arc::new(RwLock::new(config)),
            config_path,
            storage,
            models,
            engines,
            host,
            events: EventBus::default(),
            sessions: Arc::new(RwLock::new(VecDeque::with_capacity(64))),
            active_dictations: Arc::new(Mutex::new(HashMap::new())),
            dictation_start_lock: Arc::new(Mutex::new(())),
            cached_health: Arc::new(RwLock::new(None)),
            synthetic_audio: Arc::new(RwLock::new(None)),
        }
    }

    /// Configure a deterministic synthetic PCM input buffer for headless integration tests.
    pub async fn set_synthetic_audio(&self, samples: Vec<f32>, sample_rate: u32) {
        *self.synthetic_audio.write().await = Some((samples, sample_rate));
    }

    pub fn synthetic_audio(&self) -> Option<(Vec<f32>, u32)> {
        self.synthetic_audio.try_read().ok().and_then(|g| g.clone())
    }

    pub async fn record_session(&self, session: CaptureSession) {
        let mut list = self.sessions.write().await;
        if list.len() >= MAX_RECENT_SESSIONS {
            list.pop_back();
        }
        list.push_front(session);
    }

    pub async fn update_session_state(&self, id: Uuid, state: SessionState) {
        let mut list = self.sessions.write().await;
        if let Some(item) = list.iter_mut().find(|s| s.session_id == id) {
            item.state = state;
            if matches!(
                state,
                SessionState::Completed | SessionState::Cancelled | SessionState::Failed
            ) {
                item.completed_at_millis = Some(now_epoch_millis());
            }
        }
    }

    pub async fn replace_session(&self, updated: CaptureSession) {
        let mut list = self.sessions.write().await;
        if let Some(item) = list.iter_mut().find(|s| s.session_id == updated.session_id) {
            *item = updated;
        } else {
            list.push_front(updated);
        }
    }

    pub async fn list_sessions(&self) -> Vec<CaptureSession> {
        self.sessions.read().await.iter().cloned().collect()
    }

    pub async fn has_active_dictation(&self) -> bool {
        !self.active_dictations.lock().await.is_empty()
    }

    pub async fn insert_active_dictation(&self, id: Uuid, active: ActiveDictation) {
        self.active_dictations.lock().await.insert(id, active);
    }

    pub async fn take_active_dictation(&self, id: Uuid) -> Option<ActiveDictation> {
        self.active_dictations.lock().await.remove(&id)
    }

    /// Return cached health snapshot or compute one if not yet populated.
    pub async fn health(&self) -> HealthResponse {
        if let Some(cached) = self.cached_health.read().await.clone() {
            return cached;
        }
        self.refresh_health().await
    }

    /// Re-probe hardware, audio devices, host capabilities, and all registered providers concurrently.
    pub async fn refresh_health(&self) -> HealthResponse {
        let config = self.config.read().await.clone();
        let (providers, host, devices) = tokio::join!(
            self.engines.registry.probe_all_health(),
            self.host.capabilities(),
            tokio::task::spawn_blocking(list_input_devices)
        );
        let devices = devices.unwrap_or_default();
        let audio_input_available = !devices.is_empty();
        let hardware = detect_hardware_profile();

        let default_asr_ready = providers
            .iter()
            .any(|p| p.id == config.asr.default_provider && p.status == ComponentStatus::Ready);
        let any_asr_ready = providers.iter().any(|p| {
            p.kind == voicelayer_core::ProviderKind::Asr && p.status == ComponentStatus::Ready
        });

        let status = if default_asr_ready {
            ComponentStatus::Ready
        } else if any_asr_ready || audio_input_available {
            ComponentStatus::Degraded
        } else {
            ComponentStatus::Unavailable
        };

        let snapshot = HealthResponse {
            status,
            version: env!("CARGO_PKG_VERSION").to_owned(),
            socket_path: config.daemon.socket_path().display().to_string(),
            data_dir: config.daemon.data_dir().display().to_string(),
            audio_input_available,
            hardware,
            host,
            providers,
        };
        *self.cached_health.write().await = Some(snapshot.clone());
        snapshot
    }
}
