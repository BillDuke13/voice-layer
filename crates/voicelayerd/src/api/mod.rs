//! Code-first `/v1` Axum routes and OpenAPI 3.1 schema generation via `utoipa-axum`.

pub mod error;

use std::convert::Infallible;
use std::path::PathBuf;
use std::time::Instant;

use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use utoipa::{OpenApi, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;
use voicelayer_audio::{decode_audio_file_16k, list_input_devices, trim_silence_16k};
use voicelayer_core::{
    AudioDeviceInfo, CaptureSession, ComposeRequest, CompositionReceipt, CreatePresetRequest,
    CreateSnippetRequest, CreateVocabularyRequest, DaemonEvent, DictationCaptureResult,
    EventEnvelope, FocusedAppContext, HealthResponse, HistoryQuery, HistoryRecord, InjectRequest,
    InjectionPlan, InjectionReceipt, ModelKind, ModelSpec, ProblemDetails, PromptPreset,
    ProviderDescriptor, RewriteRequest, SelectionActionRequest, Snippet, StartDictationRequest,
    StopDictationRequest, TranscribeRequest, TranscriptionResult, TranslateRequest,
    VocabularyEntry, VoiceLayerConfig, WorkflowStreamDelta, now_epoch_millis,
};
use voicelayer_inference::{
    AudioBuffer, DownloadProgressFn, TranscribeOptions, build_initial_prompt, clean_asr_artifacts,
    postprocess_transcript,
};

use crate::api::error::ApiError;
use crate::dictation;
use crate::state::AppState;
use crate::workflows;

/// Wrapper returned by `GET /v1/providers`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ProvidersResponse {
    pub providers: Vec<ProviderDescriptor>,
}

/// Wrapper returned by deletion endpoints.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DeletedResponse {
    pub deleted: bool,
    pub id: String,
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "VoiceLayer Local Daemon API",
        version = "0.3.0",
        description = "Local-first voice dictation, structured composition, selection rewrite, model management, and OS host injection API served over a Unix domain socket.",
        license(name = "Apache-2.0")
    ),
    tags(
        (name = "System", description = "Daemon health, hardware profile, configuration, providers, and live SSE event bus"),
        (name = "Sessions", description = "Live dictation capture sessions and offline audio transcription"),
        (name = "Workflows", description = "Structured composition, rewrite, translation, and selection Quick Action workflows"),
        (name = "Host", description = "Focused application context, dry-run injection plans, and OS text injection"),
        (name = "Models", description = "Local model catalog, verified downloads, activation, and cleanup"),
        (name = "Knowledge", description = "Personal vocabulary, spoken snippets, prompt presets, and FTS5 history")
    ),
    components(schemas(
        ProvidersResponse,
        DeletedResponse,
        HealthResponse,
        AudioDeviceInfo,
        VoiceLayerConfig,
        CaptureSession,
        StartDictationRequest,
        StopDictationRequest,
        DictationCaptureResult,
        TranscribeRequest,
        TranscriptionResult,
        ComposeRequest,
        RewriteRequest,
        TranslateRequest,
        SelectionActionRequest,
        CompositionReceipt,
        WorkflowStreamDelta,
        FocusedAppContext,
        InjectRequest,
        InjectionPlan,
        InjectionReceipt,
        ModelSpec,
        VocabularyEntry,
        CreateVocabularyRequest,
        Snippet,
        CreateSnippetRequest,
        PromptPreset,
        CreatePresetRequest,
        HistoryRecord,
        HistoryQuery,
        EventEnvelope,
        ProblemDetails
    ))
)]
pub struct ApiDoc;

/// Build the complete Axum router alongside the live OpenAPI 3.1 specification.
pub fn build_router_and_openapi(state: AppState) -> (Router, utoipa::openapi::OpenApi) {
    let openapi_router = OpenApiRouter::with_openapi(ApiDoc::openapi())
        .routes(routes!(get_health))
        .routes(routes!(post_health_refresh))
        .routes(routes!(get_providers))
        .routes(routes!(get_audio_devices))
        .routes(routes!(get_config, patch_config))
        .routes(routes!(get_events_stream))
        .routes(routes!(get_sessions))
        .routes(routes!(post_dictation_start))
        .routes(routes!(post_dictation_stop))
        .routes(routes!(post_dictation_cancel))
        .routes(routes!(post_transcriptions))
        .routes(routes!(post_workflow_compose))
        .routes(routes!(post_workflow_rewrite))
        .routes(routes!(post_workflow_translate))
        .routes(routes!(post_workflow_selection_action))
        .routes(routes!(get_host_context))
        .routes(routes!(post_inject_plan))
        .routes(routes!(post_inject_execute))
        .routes(routes!(post_inject_paste_last))
        .routes(routes!(get_models))
        .routes(routes!(post_model_pull))
        .routes(routes!(post_model_activate))
        .routes(routes!(delete_model))
        .routes(routes!(get_vocabulary, post_vocabulary))
        .routes(routes!(delete_vocabulary))
        .routes(routes!(get_snippets, post_snippets))
        .routes(routes!(delete_snippet))
        .routes(routes!(get_presets, post_presets))
        .routes(routes!(delete_preset))
        .routes(routes!(get_history))
        .routes(routes!(delete_history))
        .with_state(state);

    let (router, api) = openapi_router.split_for_parts();
    let api_for_route = api.clone();
    let router = router.route(
        "/v1/openapi.json",
        axum::routing::get(move || {
            let doc = api_for_route.clone();
            async move { Json(doc) }
        }),
    );

    (router, api)
}

/// Generate the canonical OpenAPI 3.1 YAML specification directly from the route definitions.
pub async fn generate_openapi_yaml() -> Result<String, String> {
    let storage = voicelayer_storage::Storage::open_in_memory().map_err(|e| e.to_string())?;
    let state = AppState::new(
        VoiceLayerConfig::default(),
        None,
        storage,
        voicelayer_host::HostEngine::native(),
    )
    .await;
    let (_, api) = build_router_and_openapi(state);
    api.to_yaml().map_err(|e| e.to_string())
}

// -----------------------------------------------------------------------------
// System & Configuration
// -----------------------------------------------------------------------------

#[utoipa::path(
    get,
    path = "/v1/health",
    tag = "System",
    responses((status = 200, description = "Cached daemon health snapshot", body = HealthResponse))
)]
async fn get_health(State(state): State<AppState>) -> Json<HealthResponse> {
    Json(state.health().await)
}

#[utoipa::path(
    post,
    path = "/v1/health/refresh",
    tag = "System",
    responses((status = 200, description = "Fresh daemon health probe", body = HealthResponse))
)]
async fn post_health_refresh(State(state): State<AppState>) -> Json<HealthResponse> {
    Json(state.refresh_health().await)
}

#[utoipa::path(
    get,
    path = "/v1/providers",
    tag = "System",
    responses((status = 200, description = "Registered ASR and LLM providers", body = ProvidersResponse))
)]
async fn get_providers(State(state): State<AppState>) -> Json<ProvidersResponse> {
    let providers = state.engines.registry.list_descriptors().await;
    Json(ProvidersResponse { providers })
}

#[utoipa::path(
    get,
    path = "/v1/audio/devices",
    tag = "System",
    responses((status = 200, description = "Available microphone input devices", body = [AudioDeviceInfo]))
)]
async fn get_audio_devices() -> Json<Vec<AudioDeviceInfo>> {
    let devices = tokio::task::spawn_blocking(list_input_devices)
        .await
        .unwrap_or_default();
    Json(devices)
}

#[utoipa::path(
    get,
    path = "/v1/config",
    tag = "System",
    responses((status = 200, description = "Current active VoiceLayer configuration", body = VoiceLayerConfig))
)]
async fn get_config(State(state): State<AppState>) -> Json<VoiceLayerConfig> {
    Json(state.config.read().await.clone())
}

#[utoipa::path(
    patch,
    path = "/v1/config",
    tag = "System",
    request_body = VoiceLayerConfig,
    responses(
        (status = 200, description = "Updated and hot-reloaded configuration", body = VoiceLayerConfig),
        (status = 400, description = "Invalid configuration", body = ProblemDetails)
    )
)]
async fn patch_config(
    State(state): State<AppState>,
    Json(new_config): Json<VoiceLayerConfig>,
) -> Result<Json<VoiceLayerConfig>, ApiError> {
    new_config.validate()?;
    if let Some(path) = &state.config_path {
        new_config.save_to(path)?;
    }
    *state.config.write().await = new_config.clone();
    state.engines.apply_config(&new_config).await;
    state.events.publish(DaemonEvent::ConfigUpdated);
    let _ = state.refresh_health().await;
    Ok(Json(new_config))
}

#[utoipa::path(
    get,
    path = "/v1/events/stream",
    tag = "System",
    responses((status = 200, description = "Server-Sent Events stream of DaemonEvent envelopes", content_type = "text/event-stream"))
)]
async fn get_events_stream(
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = state.events.subscribe();
    let stream = BroadcastStream::new(rx).map(|item| {
        let envelope = match item {
            Ok(env) => env,
            Err(BroadcastStreamRecvError::Lagged(count)) => {
                EventEnvelope::new(DaemonEvent::EventsLost { count })
            }
        };
        let event_name = envelope.event.name();
        let data = serde_json::to_string(&envelope).unwrap_or_default();
        Ok(Event::default().event(event_name).data(data))
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

// -----------------------------------------------------------------------------
// Sessions & Transcriptions
// -----------------------------------------------------------------------------

#[utoipa::path(
    get,
    path = "/v1/sessions",
    tag = "Sessions",
    responses((status = 200, description = "Recent and active capture sessions", body = [CaptureSession]))
)]
async fn get_sessions(State(state): State<AppState>) -> Json<Vec<CaptureSession>> {
    Json(state.list_sessions().await)
}

#[utoipa::path(
    post,
    path = "/v1/sessions/dictation/start",
    tag = "Sessions",
    request_body = StartDictationRequest,
    responses(
        (status = 200, description = "Dictation capture session started", body = CaptureSession),
        (status = 409, description = "Another dictation session is already active", body = ProblemDetails),
        (status = 503, description = "Audio input or ASR provider unavailable", body = ProblemDetails)
    )
)]
async fn post_dictation_start(
    State(state): State<AppState>,
    Json(req): Json<StartDictationRequest>,
) -> Result<Json<CaptureSession>, ApiError> {
    let session = dictation::start_dictation(&state, req).await?;
    Ok(Json(session))
}

#[utoipa::path(
    post,
    path = "/v1/sessions/dictation/{id}/stop",
    tag = "Sessions",
    params(("id" = Uuid, Path, description = "Active capture session ID")),
    request_body = StopDictationRequest,
    responses(
        (status = 200, description = "Finalized transcript and optional injection receipt", body = DictationCaptureResult),
        (status = 404, description = "Session not found", body = ProblemDetails)
    )
)]
async fn post_dictation_stop(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    body: Option<Json<StopDictationRequest>>,
) -> Result<Json<DictationCaptureResult>, ApiError> {
    let req = body.map(|Json(v)| v).unwrap_or_default();
    let result = dictation::stop_dictation(&state, id, req).await?;
    Ok(Json(result))
}

#[utoipa::path(
    post,
    path = "/v1/sessions/dictation/{id}/cancel",
    tag = "Sessions",
    params(("id" = Uuid, Path, description = "Active capture session ID")),
    responses(
        (status = 200, description = "Cancelled capture session", body = CaptureSession),
        (status = 404, description = "Session not found", body = ProblemDetails)
    )
)]
async fn post_dictation_cancel(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<CaptureSession>, ApiError> {
    let cancelled = dictation::cancel_dictation(&state, id).await?;
    Ok(Json(cancelled))
}

#[utoipa::path(
    post,
    path = "/v1/transcriptions",
    tag = "Sessions",
    request_body = TranscribeRequest,
    responses(
        (status = 200, description = "Offline file transcription result", body = TranscriptionResult),
        (status = 400, description = "Invalid audio path or format", body = ProblemDetails)
    )
)]
async fn post_transcriptions(
    State(state): State<AppState>,
    Json(req): Json<TranscribeRequest>,
) -> Result<Json<TranscriptionResult>, ApiError> {
    let audio_path = PathBuf::from(&req.audio_file);
    if !audio_path.is_file() {
        return Err(ApiError::bad_request(format!(
            "audio file does not exist: {}",
            req.audio_file
        )));
    }

    let config = state.config.read().await.clone();
    let path_cl = audio_path.clone();
    let vad_cfg = config.vad.clone();
    let pre_roll = config.audio.pre_roll_ms;

    let samples = tokio::task::spawn_blocking(move || {
        let raw = decode_audio_file_16k(&path_cl)?;
        let trimmed = trim_silence_16k(&raw, &vad_cfg, pre_roll);
        Ok::<Vec<f32>, voicelayer_audio::AudioError>(if trimmed.is_empty() { raw } else { trimmed })
    })
    .await
    .map_err(|e| ApiError::internal(format!("audio decode task failed: {e}")))??;

    let provider_id = req
        .provider_id
        .clone()
        .unwrap_or_else(|| config.asr.default_provider.clone());
    let engine = state
        .engines
        .registry
        .resolve_asr(Some(&provider_id))
        .await?;

    let vocab = state.storage.list_vocabulary().unwrap_or_default();
    let snippets = state.storage.list_snippets().unwrap_or_default();
    let initial_prompt = build_initial_prompt(&vocab, None);

    let started = Instant::now();
    let mut result = engine
        .transcribe(
            AudioBuffer {
                samples_16k: samples,
            },
            TranscribeOptions {
                language: req.language.clone().or(config.asr.language.clone()),
                translate_to_english: req.translate_to_english,
                model_id: req.model_id.clone().or(config.asr.default_model.clone()),
                initial_prompt,
            },
        )
        .await?;

    let raw_cleaned = clean_asr_artifacts(&result.text);
    let apply_post = req.apply_postprocess.unwrap_or(true);
    let final_text = if apply_post {
        postprocess_transcript(&raw_cleaned, &vocab, &snippets, None)
    } else {
        raw_cleaned.clone()
    };

    if raw_cleaned != final_text {
        result.raw_text = Some(raw_cleaned.clone());
    }
    result.text = final_text.clone();
    if result.duration_ms == 0 {
        result.duration_ms = started.elapsed().as_millis() as u64;
    }

    if !final_text.trim().is_empty() {
        let rec = HistoryRecord {
            id: Uuid::new_v4(),
            session_id: Uuid::new_v4(),
            mode: "transcribe".to_owned(),
            provider_id: result.provider_id.clone(),
            model_id: result.model_id.clone(),
            language: result.detected_language.clone(),
            raw_text: raw_cleaned,
            final_text,
            target_app: None,
            duration_ms: result.duration_ms,
            audio_path: Some(req.audio_file),
            created_at_millis: now_epoch_millis(),
        };
        let _ = state.storage.insert_history(&rec);
    }

    Ok(Json(result))
}

// -----------------------------------------------------------------------------
// Workflows
// -----------------------------------------------------------------------------

#[utoipa::path(
    post,
    path = "/v1/workflows/compose",
    tag = "Workflows",
    request_body = ComposeRequest,
    responses(
        (status = 200, description = "Composed preview receipt (or SSE token stream when stream=true)", body = CompositionReceipt),
        (status = 400, description = "Invalid compose request", body = ProblemDetails)
    )
)]
async fn post_workflow_compose(
    State(state): State<AppState>,
    Json(req): Json<ComposeRequest>,
) -> Result<Response, ApiError> {
    let spec = workflows::build_compose_spec(&state, req).await?;
    workflows::run_workflow(state, spec).await
}

#[utoipa::path(
    post,
    path = "/v1/workflows/rewrite",
    tag = "Workflows",
    request_body = RewriteRequest,
    responses(
        (status = 200, description = "Rewritten preview receipt (or SSE token stream when stream=true)", body = CompositionReceipt),
        (status = 400, description = "Invalid rewrite request", body = ProblemDetails)
    )
)]
async fn post_workflow_rewrite(
    State(state): State<AppState>,
    Json(req): Json<RewriteRequest>,
) -> Result<Response, ApiError> {
    let spec = workflows::build_rewrite_spec(&state, req).await?;
    workflows::run_workflow(state, spec).await
}

#[utoipa::path(
    post,
    path = "/v1/workflows/translate",
    tag = "Workflows",
    request_body = TranslateRequest,
    responses(
        (status = 200, description = "Translated preview receipt (or SSE token stream when stream=true)", body = CompositionReceipt),
        (status = 400, description = "Invalid translate request", body = ProblemDetails)
    )
)]
async fn post_workflow_translate(
    State(state): State<AppState>,
    Json(req): Json<TranslateRequest>,
) -> Result<Response, ApiError> {
    let spec = workflows::build_translate_spec(&state, req).await?;
    workflows::run_workflow(state, spec).await
}

#[utoipa::path(
    post,
    path = "/v1/workflows/selection-action",
    tag = "Workflows",
    request_body = SelectionActionRequest,
    responses(
        (status = 200, description = "Selection rewrite preview & optional in-place replacement", body = CompositionReceipt),
        (status = 400, description = "Missing selection or instruction", body = ProblemDetails)
    )
)]
async fn post_workflow_selection_action(
    State(state): State<AppState>,
    Json(req): Json<SelectionActionRequest>,
) -> Result<Response, ApiError> {
    let spec = workflows::build_selection_action_spec(&state, req).await?;
    workflows::run_workflow(state, spec).await
}

// -----------------------------------------------------------------------------
// Host & Injection
// -----------------------------------------------------------------------------

#[utoipa::path(
    get,
    path = "/v1/host/context",
    tag = "Host",
    responses((status = 200, description = "Currently focused desktop application and active selection", body = FocusedAppContext))
)]
async fn get_host_context(
    State(state): State<AppState>,
) -> Result<Json<FocusedAppContext>, ApiError> {
    let ctx = state.host.focused_context().await.unwrap_or_default();
    Ok(Json(ctx))
}

#[utoipa::path(
    post,
    path = "/v1/inject/plan",
    tag = "Host",
    request_body = InjectRequest,
    responses((status = 200, description = "Deterministic dry-run injection plan", body = InjectionPlan))
)]
async fn post_inject_plan(
    State(state): State<AppState>,
    Json(req): Json<InjectRequest>,
) -> Json<InjectionPlan> {
    let settings = state.config.read().await.injection.clone();
    Json(state.host.plan(&req, &settings))
}

#[utoipa::path(
    post,
    path = "/v1/inject/execute",
    tag = "Host",
    request_body = InjectRequest,
    responses(
        (status = 200, description = "Host text injection execution receipt", body = InjectionReceipt),
        (status = 500, description = "Host injection failed", body = ProblemDetails)
    )
)]
async fn post_inject_execute(
    State(state): State<AppState>,
    Json(req): Json<InjectRequest>,
) -> Result<Json<InjectionReceipt>, ApiError> {
    let settings = state.config.read().await.injection.clone();
    let receipt = state.host.execute(&req, &settings).await?;
    state.events.publish(DaemonEvent::InjectionCompleted {
        receipt: receipt.clone(),
    });
    Ok(Json(receipt))
}

#[utoipa::path(
    post,
    path = "/v1/inject/paste-last",
    tag = "Host",
    responses(
        (status = 200, description = "Re-injected latest history transcript", body = InjectionReceipt),
        (status = 404, description = "No history entries exist yet", body = ProblemDetails)
    )
)]
async fn post_inject_paste_last(
    State(state): State<AppState>,
) -> Result<Json<InjectionReceipt>, ApiError> {
    let latest = state
        .storage
        .latest_history()?
        .ok_or_else(|| ApiError::not_found("no previous transcript in history"))?;
    let settings = state.config.read().await.injection.clone();
    let req = InjectRequest {
        target: settings.default_target.clone(),
        text: latest.final_text,
        target_id: None,
        auto_submit: settings.auto_submit,
        restore_clipboard: Some(settings.restore_clipboard),
    };
    let receipt = state.host.execute(&req, &settings).await?;
    state.events.publish(DaemonEvent::InjectionCompleted {
        receipt: receipt.clone(),
    });
    Ok(Json(receipt))
}

// -----------------------------------------------------------------------------
// Models
// -----------------------------------------------------------------------------

#[utoipa::path(
    get,
    path = "/v1/models",
    tag = "Models",
    responses((status = 200, description = "Curated local model catalog with installed status", body = [ModelSpec]))
)]
async fn get_models(State(state): State<AppState>) -> Result<Json<Vec<ModelSpec>>, ApiError> {
    let cfg = state.config.read().await;
    let active_owned: Vec<String> = [
        cfg.asr.default_model.clone(),
        cfg.asr.whisper_server.model_path.clone(),
        cfg.vad.model_path.clone(),
        cfg.llm.model.clone(),
        cfg.llm.model_path.clone(),
    ]
    .into_iter()
    .flatten()
    .collect();
    drop(cfg);
    let active_refs: Vec<&str> = active_owned.iter().map(String::as_str).collect();
    let models = state.models.list(&active_refs)?;
    Ok(Json(models))
}

#[utoipa::path(
    post,
    path = "/v1/models/{id}/pull",
    tag = "Models",
    params(("id" = String, Path, description = "Catalog model identifier")),
    responses(
        (status = 200, description = "Downloaded and verified model metadata", body = ModelSpec),
        (status = 400, description = "Unknown model id", body = ProblemDetails)
    )
)]
async fn post_model_pull(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<ModelSpec>, ApiError> {
    let bus = state.events.clone();
    let model_id_for_cb = id.clone();
    let progress: DownloadProgressFn = Box::new(move |downloaded, total, stage: &str| {
        bus.publish(DaemonEvent::ModelDownloadProgress {
            model_id: model_id_for_cb.clone(),
            downloaded_bytes: downloaded,
            total_bytes: total,
            stage: stage.to_owned(),
        });
    });
    let spec = state.models.pull(&id, Some(progress)).await?;
    Ok(Json(spec))
}

#[utoipa::path(
    post,
    path = "/v1/models/{id}/activate",
    tag = "Models",
    params(("id" = String, Path, description = "Installed model identifier")),
    responses(
        (status = 200, description = "Activated model specification", body = ModelSpec),
        (status = 400, description = "Model is not installed", body = ProblemDetails)
    )
)]
async fn post_model_activate(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<ModelSpec>, ApiError> {
    let path = state.models.resolve_installed_path(&id)?.ok_or_else(|| {
        ApiError::bad_request(format!("model `{id}` is not installed; pull it first"))
    })?;

    let mut models = state.models.list(&[id.as_str()])?;
    let spec = models
        .iter_mut()
        .find(|m| m.id == id)
        .ok_or_else(|| ApiError::not_found(format!("unknown model `{id}`")))?
        .clone();

    let mut cfg = state.config.write().await;
    match spec.kind {
        ModelKind::Asr => {
            cfg.asr.default_model = Some(spec.id.clone());
            cfg.asr.default_provider = spec.engine.clone();
            if spec.engine == "whisper_server" || spec.engine == "whisper_native" {
                cfg.asr.whisper_server.model_path = Some(path.display().to_string());
            }
        }
        ModelKind::Vad => {
            cfg.vad.model_path = Some(path.display().to_string());
        }
        ModelKind::Llm => {
            cfg.llm.model = Some(spec.id.clone());
            cfg.llm.model_path = Some(path.display().to_string());
        }
    }
    let snapshot = cfg.clone();
    drop(cfg);

    if let Some(cfg_path) = &state.config_path {
        snapshot.save_to(cfg_path)?;
    }
    state.engines.apply_config(&snapshot).await;
    state.events.publish(DaemonEvent::ConfigUpdated);

    Ok(Json(spec))
}

#[utoipa::path(
    delete,
    path = "/v1/models/{id}",
    tag = "Models",
    params(("id" = String, Path, description = "Model identifier to remove")),
    responses(
        (status = 200, description = "Model deleted", body = DeletedResponse),
        (status = 404, description = "Model not installed", body = ProblemDetails)
    )
)]
async fn delete_model(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<DeletedResponse>, ApiError> {
    state.models.remove(&id).await?;
    Ok(Json(DeletedResponse { deleted: true, id }))
}

// -----------------------------------------------------------------------------
// Knowledge & History
// -----------------------------------------------------------------------------

#[utoipa::path(
    get,
    path = "/v1/vocabulary",
    tag = "Knowledge",
    responses((status = 200, description = "Personal vocabulary entries", body = [VocabularyEntry]))
)]
async fn get_vocabulary(
    State(state): State<AppState>,
) -> Result<Json<Vec<VocabularyEntry>>, ApiError> {
    Ok(Json(state.storage.list_vocabulary()?))
}

#[utoipa::path(
    post,
    path = "/v1/vocabulary",
    tag = "Knowledge",
    request_body = CreateVocabularyRequest,
    responses(
        (status = 200, description = "Created vocabulary entry", body = VocabularyEntry),
        (status = 400, description = "Empty term", body = ProblemDetails)
    )
)]
async fn post_vocabulary(
    State(state): State<AppState>,
    Json(req): Json<CreateVocabularyRequest>,
) -> Result<Json<VocabularyEntry>, ApiError> {
    if req.term.trim().is_empty() {
        return Err(ApiError::bad_request("vocabulary term must not be empty"));
    }
    Ok(Json(state.storage.add_vocabulary(&req)?))
}

#[utoipa::path(
    delete,
    path = "/v1/vocabulary/{id}",
    tag = "Knowledge",
    params(("id" = Uuid, Path, description = "Vocabulary entry ID")),
    responses(
        (status = 200, description = "Vocabulary entry deleted", body = DeletedResponse),
        (status = 404, description = "Not found", body = ProblemDetails)
    )
)]
async fn delete_vocabulary(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<DeletedResponse>, ApiError> {
    state.storage.delete_vocabulary(id)?;
    Ok(Json(DeletedResponse {
        deleted: true,
        id: id.to_string(),
    }))
}

#[utoipa::path(
    get,
    path = "/v1/snippets",
    tag = "Knowledge",
    responses((status = 200, description = "Spoken text expansion snippets", body = [Snippet]))
)]
async fn get_snippets(State(state): State<AppState>) -> Result<Json<Vec<Snippet>>, ApiError> {
    Ok(Json(state.storage.list_snippets()?))
}

#[utoipa::path(
    post,
    path = "/v1/snippets",
    tag = "Knowledge",
    request_body = CreateSnippetRequest,
    responses(
        (status = 200, description = "Created snippet", body = Snippet),
        (status = 400, description = "Invalid snippet", body = ProblemDetails),
        (status = 409, description = "Duplicate snippet trigger phrase", body = ProblemDetails)
    )
)]
async fn post_snippets(
    State(state): State<AppState>,
    Json(req): Json<CreateSnippetRequest>,
) -> Result<Json<Snippet>, ApiError> {
    if req.trigger_phrase.trim().is_empty() || req.expansion.is_empty() {
        return Err(ApiError::bad_request(
            "trigger_phrase and expansion must not be empty",
        ));
    }
    Ok(Json(state.storage.add_snippet(&req)?))
}

#[utoipa::path(
    delete,
    path = "/v1/snippets/{id}",
    tag = "Knowledge",
    params(("id" = Uuid, Path, description = "Snippet ID")),
    responses(
        (status = 200, description = "Snippet deleted", body = DeletedResponse),
        (status = 404, description = "Not found", body = ProblemDetails)
    )
)]
async fn delete_snippet(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<DeletedResponse>, ApiError> {
    state.storage.delete_snippet(id)?;
    Ok(Json(DeletedResponse {
        deleted: true,
        id: id.to_string(),
    }))
}

#[utoipa::path(
    get,
    path = "/v1/presets",
    tag = "Knowledge",
    responses((status = 200, description = "Built-in and custom workflow prompt presets", body = [PromptPreset]))
)]
async fn get_presets(State(state): State<AppState>) -> Result<Json<Vec<PromptPreset>>, ApiError> {
    Ok(Json(state.storage.list_presets()?))
}

#[utoipa::path(
    post,
    path = "/v1/presets",
    tag = "Knowledge",
    request_body = CreatePresetRequest,
    responses(
        (status = 200, description = "Created custom preset", body = PromptPreset),
        (status = 400, description = "Invalid preset", body = ProblemDetails)
    )
)]
async fn post_presets(
    State(state): State<AppState>,
    Json(req): Json<CreatePresetRequest>,
) -> Result<Json<PromptPreset>, ApiError> {
    if req.name.trim().is_empty() || req.system_prompt.trim().is_empty() {
        return Err(ApiError::bad_request(
            "preset name and system_prompt must not be empty",
        ));
    }
    Ok(Json(state.storage.add_preset(&req)?))
}

#[utoipa::path(
    delete,
    path = "/v1/presets/{id}",
    tag = "Knowledge",
    params(("id" = String, Path, description = "Custom preset ID")),
    responses(
        (status = 200, description = "Custom preset deleted", body = DeletedResponse),
        (status = 404, description = "Preset not found or built-in", body = ProblemDetails)
    )
)]
async fn delete_preset(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<DeletedResponse>, ApiError> {
    state.storage.delete_preset(&id)?;
    Ok(Json(DeletedResponse { deleted: true, id }))
}

#[utoipa::path(
    get,
    path = "/v1/history",
    tag = "Knowledge",
    params(
        ("q" = Option<String>, Query, description = "FTS5 full-text search query"),
        ("mode" = Option<String>, Query, description = "Optional workflow mode filter"),
        ("limit" = Option<u32>, Query, description = "Maximum rows to return (default 50)"),
        ("offset" = Option<u32>, Query, description = "Pagination offset")
    ),
    responses((status = 200, description = "Matching transcript & workflow history entries", body = [HistoryRecord]))
)]
async fn get_history(
    State(state): State<AppState>,
    Query(query): Query<HistoryQuery>,
) -> Result<Json<Vec<HistoryRecord>>, ApiError> {
    Ok(Json(state.storage.list_history(&query)?))
}

#[utoipa::path(
    delete,
    path = "/v1/history/{id}",
    tag = "Knowledge",
    params(("id" = Uuid, Path, description = "History record ID")),
    responses(
        (status = 200, description = "History entry deleted", body = DeletedResponse),
        (status = 404, description = "Not found", body = ProblemDetails)
    )
)]
async fn delete_history(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<DeletedResponse>, ApiError> {
    state.storage.delete_history(id)?;
    Ok(Json(DeletedResponse {
        deleted: true,
        id: id.to_string(),
    }))
}
