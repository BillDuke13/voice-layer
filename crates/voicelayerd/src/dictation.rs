//! Concurrent dictation lifecycle coordinator (`OneShot`, `VadStream`, `Fixed`).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};
use uuid::Uuid;
use voicelayer_audio::{
    AudioPipeline, PipelineConfig, PipelineEvent, TARGET_SAMPLE_RATE, trim_silence_16k,
    write_wav_file,
};
use voicelayer_core::{
    CaptureSession, DaemonEvent, DictationCaptureResult, HistoryRecord, InjectRequest,
    LanguageProfile, LanguageStrategy, SegmentationMode, SessionMode, SessionState,
    StartDictationRequest, StopDictationRequest, TranscriptChunk, TranscriptionResult,
    now_epoch_millis,
};
use voicelayer_inference::{
    AudioBuffer, TranscribeOptions, build_initial_prompt, clean_asr_artifacts,
    postprocess_transcript, stitch_chunks,
};

use crate::api::error::ApiError;
use crate::state::AppState;

/// In-flight dictation session stored in `AppState`.
pub struct ActiveDictation {
    pub session: CaptureSession,
    pub request: StartDictationRequest,
    pub pipeline: Option<AudioPipeline>,
    pub cancel: CancellationToken,
    pub collector: JoinHandle<CollectedSegments>,
    pub provider_id: String,
    pub model_id: Option<String>,
    pub initial_prompt: Option<String>,
    pub language: Option<String>,
    pub started_at_millis: u64,
}

/// Segments transcribed concurrently while microphone capture was active.
#[derive(Default)]
pub struct CollectedSegments {
    pub chunks: BTreeMap<u32, String>,
    pub detected_language: Option<String>,
    pub notes: Vec<String>,
}

/// Start a new live dictation session using real microphone capture or the synthetic test hook.
pub async fn start_dictation(
    state: &AppState,
    req: StartDictationRequest,
) -> Result<CaptureSession, ApiError> {
    let config = state.config.read().await.clone();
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
    let initial_prompt = build_initial_prompt(&vocab, None);

    let profile = req.language_profile.clone().unwrap_or_default();
    let language = resolve_language_hint(&profile, config.asr.language.as_deref());
    let model_id = req
        .model_id
        .clone()
        .or_else(|| config.asr.default_model.clone());

    let mut audio_settings = config.audio.clone();
    if let Some(dev) = req.input_device.as_deref().filter(|d| !d.trim().is_empty()) {
        audio_settings.input_device = Some(dev.to_owned());
    }

    let pipe_cfg = PipelineConfig {
        audio: audio_settings,
        vad: config.vad.clone(),
        segmentation: req.segmentation.clone(),
        keep_full_audio: req.keep_audio || matches!(req.segmentation, SegmentationMode::OneShot),
    };

    let mut pipeline = if let Some((samples, rate)) = state.synthetic_audio() {
        AudioPipeline::start_synthetic(samples, rate, pipe_cfg)?
    } else {
        AudioPipeline::start(pipe_cfg)?
    };

    let events_rx = pipeline
        .take_events()
        .ok_or_else(|| ApiError::internal("audio pipeline missing event stream"))?;

    let session = CaptureSession::new(
        SessionMode::Dictation,
        req.trigger,
        profile,
        req.segmentation.clone(),
        Some(provider_id.clone()),
        model_id.clone(),
    );
    let session_id = session.session_id;
    let started_at_millis = session.created_at_millis;

    state.record_session(session.clone()).await;
    state
        .events
        .publish(DaemonEvent::DictationSessionStarted { session_id });

    let cancel = CancellationToken::new();
    let collector_cancel = cancel.clone();
    let bus = state.events.clone();
    let translate_to_english = req.translate_to_english;
    let seg_mode = req.segmentation.clone();
    let lang_for_task = language.clone();
    let model_for_task = model_id.clone();
    let prompt_for_task = initial_prompt.clone();

    // Background consumer: streams 30Hz AudioLevel telemetry and runs concurrent ASR tasks per segment.
    let collector = tokio::spawn(async move {
        type SegmentOutput = Option<(u32, String, Option<String>)>;
        type SegmentTaskList = Arc<Mutex<Vec<JoinHandle<SegmentOutput>>>>;
        let mut rx = events_rx;
        let in_flight: SegmentTaskList = Arc::new(Mutex::new(Vec::new()));
        let mut collected = CollectedSegments::default();

        while let Some(ev) = rx.recv().await {
            if collector_cancel.is_cancelled() {
                break;
            }
            match ev {
                PipelineEvent::Level {
                    frame,
                    speech_active,
                } => {
                    bus.publish(DaemonEvent::AudioLevel {
                        session_id,
                        rms: frame.rms,
                        peak_db: frame.peak_db,
                        bands: frame.bands,
                        speech_active,
                    });
                }
                PipelineEvent::SegmentReady(seg) => {
                    if matches!(seg_mode, SegmentationMode::OneShot) {
                        continue;
                    }
                    let engine_cl = Arc::clone(&engine);
                    let bus_cl = bus.clone();
                    let cancel_cl = collector_cancel.clone();
                    let opts = TranscribeOptions {
                        language: lang_for_task.clone(),
                        translate_to_english,
                        model_id: model_for_task.clone(),
                        initial_prompt: prompt_for_task.clone(),
                    };
                    let handle = tokio::spawn(async move {
                        if cancel_cl.is_cancelled() {
                            return None;
                        }
                        match engine_cl
                            .transcribe(
                                AudioBuffer {
                                    samples_16k: seg.samples,
                                },
                                opts,
                            )
                            .await
                        {
                            Ok(res) => {
                                let cleaned = clean_asr_artifacts(&res.text);
                                if !cleaned.is_empty() && !cancel_cl.is_cancelled() {
                                    bus_cl.publish(DaemonEvent::TranscriptDelta {
                                        chunk: TranscriptChunk {
                                            session_id,
                                            segment_index: seg.index,
                                            text: cleaned.clone(),
                                            is_final: true,
                                            language: res.detected_language.clone(),
                                            start_ms: Some(seg.start_ms),
                                            end_ms: Some(seg.end_ms),
                                        },
                                    });
                                    Some((seg.index, cleaned, res.detected_language))
                                } else {
                                    None
                                }
                            }
                            Err(err) => {
                                warn!(%session_id, segment = seg.index, %err, "segment ASR failed");
                                None
                            }
                        }
                    });
                    in_flight.lock().await.push(handle);
                }
            }
        }

        let handles = std::mem::take(&mut *in_flight.lock().await);
        for handle in handles {
            if let Ok(Some((idx, text, lang))) = handle.await {
                collected.chunks.insert(idx, text);
                if collected.detected_language.is_none() {
                    collected.detected_language = lang;
                }
            }
        }
        collected
    });

    state
        .insert_active_dictation(
            session_id,
            ActiveDictation {
                session: session.clone(),
                request: req,
                pipeline: Some(pipeline),
                cancel,
                collector,
                provider_id,
                model_id,
                initial_prompt,
                language,
                started_at_millis,
            },
        )
        .await;

    Ok(session)
}

/// Stop an active dictation session, drain & transcribe remaining audio, post-process,
/// persist to SQLite history, and optionally inject into the focused host surface.
pub async fn stop_dictation(
    state: &AppState,
    session_id: Uuid,
    stop_req: StopDictationRequest,
) -> Result<DictationCaptureResult, ApiError> {
    let mut active = state
        .take_active_dictation(session_id)
        .await
        .ok_or_else(|| {
            ApiError::not_found(format!("active dictation session `{session_id}` not found"))
        })?;

    state
        .update_session_state(session_id, SessionState::Transcribing)
        .await;
    state
        .events
        .publish(DaemonEvent::DictationTranscribing { session_id });

    // Stop capture pipeline on blocking pool so DSP thread drains and closes events channel cleanly.
    let full_pcm = if let Some(pipeline) = active.pipeline.take() {
        tokio::task::spawn_blocking(move || pipeline.stop())
            .await
            .map_err(|e| ApiError::internal(format!("audio stop task panicked: {e}")))?
            .map_err(ApiError::from)?
    } else {
        Vec::new()
    };

    let collected = active
        .collector
        .await
        .map_err(|e| ApiError::internal(format!("dictation collector panicked: {e}")))?;

    let config = state.config.read().await.clone();
    let mut notes = collected.notes;
    let mut detected_language = collected.detected_language;

    let raw_text = if matches!(active.request.segmentation, SegmentationMode::OneShot)
        || (collected.chunks.is_empty() && !full_pcm.is_empty())
    {
        let trimmed = trim_silence_16k(&full_pcm, &config.vad, config.audio.pre_roll_ms);
        let pcm = if trimmed.is_empty() {
            full_pcm.clone()
        } else {
            trimmed
        };
        if pcm.is_empty() {
            String::new()
        } else {
            let engine = state
                .engines
                .registry
                .resolve_asr(Some(&active.provider_id))
                .await?;
            let res = engine
                .transcribe(
                    AudioBuffer { samples_16k: pcm },
                    TranscribeOptions {
                        language: active.language.clone(),
                        translate_to_english: active.request.translate_to_english,
                        model_id: active.model_id.clone(),
                        initial_prompt: active.initial_prompt.clone(),
                    },
                )
                .await?;
            detected_language = res.detected_language.or(detected_language);
            notes.extend(res.notes);
            clean_asr_artifacts(&res.text)
        }
    } else {
        let ordered: Vec<String> = collected.chunks.into_values().collect();
        let refs: Vec<&str> = ordered.iter().map(String::as_str).collect();
        stitch_chunks(&refs)
    };

    let focused = state.host.focused_context().await.ok();
    let app_scope = focused
        .as_ref()
        .and_then(|ctx| ctx.app_id.as_deref().or(ctx.app_name.as_deref()));

    let vocab = state.storage.list_vocabulary().unwrap_or_default();
    let snippets = state.storage.list_snippets().unwrap_or_default();
    let final_text = postprocess_transcript(&raw_text, &vocab, &snippets, app_scope);

    let audio_file = if active.request.keep_audio && !full_pcm.is_empty() {
        let rec_dir = config.daemon.data_dir().join("recordings");
        let path: PathBuf = rec_dir.join(format!("{session_id}.wav"));
        match write_wav_file(&path, &full_pcm, TARGET_SAMPLE_RATE) {
            Ok(()) => Some(path.display().to_string()),
            Err(err) => {
                debug!("failed to keep audio recording: {err}");
                None
            }
        }
    } else {
        None
    };

    let duration_ms = if !full_pcm.is_empty() {
        (full_pcm.len() as u64 * 1000) / u64::from(TARGET_SAMPLE_RATE)
    } else {
        now_epoch_millis().saturating_sub(active.started_at_millis)
    };

    let transcription = TranscriptionResult {
        text: final_text.clone(),
        raw_text: if raw_text != final_text {
            Some(raw_text.clone())
        } else {
            None
        },
        detected_language: detected_language.clone(),
        provider_id: Some(active.provider_id.clone()),
        model_id: active.model_id.clone(),
        duration_ms,
        notes,
    };

    let history_id = if !final_text.trim().is_empty() {
        let id = Uuid::new_v4();
        let record = HistoryRecord {
            id,
            session_id,
            mode: "dictation".to_owned(),
            provider_id: Some(active.provider_id.clone()),
            model_id: active.model_id.clone(),
            language: detected_language,
            raw_text,
            final_text: final_text.clone(),
            target_app: focused.as_ref().and_then(|c| c.app_name.clone()),
            duration_ms,
            audio_path: audio_file.clone(),
            created_at_millis: now_epoch_millis(),
        };
        if let Err(err) = state.storage.insert_history(&record) {
            warn!(%err, "failed to persist dictation history record");
            None
        } else {
            Some(id)
        }
    } else {
        None
    };

    let should_inject = stop_req.auto_inject.unwrap_or(active.request.auto_inject);
    let injection = if should_inject && !final_text.trim().is_empty() {
        let req = InjectRequest {
            target: config.injection.default_target.clone(),
            text: final_text.clone(),
            target_id: None,
            auto_submit: config.injection.auto_submit,
            restore_clipboard: Some(config.injection.restore_clipboard),
        };
        match state.host.execute(&req, &config.injection).await {
            Ok(receipt) => {
                state.events.publish(DaemonEvent::InjectionCompleted {
                    receipt: receipt.clone(),
                });
                Some(receipt)
            }
            Err(err) => {
                warn!(%err, "auto-inject failed after dictation stop");
                None
            }
        }
    } else {
        None
    };

    let mut completed_session = active.session;
    completed_session.state = SessionState::Completed;
    completed_session.completed_at_millis = Some(now_epoch_millis());
    state.replace_session(completed_session.clone()).await;

    state.events.publish(DaemonEvent::DictationCompleted {
        session_id,
        transcript_chars: final_text.chars().count(),
        text: final_text,
    });

    Ok(DictationCaptureResult {
        session: completed_session,
        transcription,
        audio_file,
        history_id,
        injection,
    })
}

/// Cancel an active dictation session immediately without persisting or injecting.
pub async fn cancel_dictation(
    state: &AppState,
    session_id: Uuid,
) -> Result<CaptureSession, ApiError> {
    let mut active = state
        .take_active_dictation(session_id)
        .await
        .ok_or_else(|| {
            ApiError::not_found(format!("active dictation session `{session_id}` not found"))
        })?;

    active.cancel.cancel();
    if let Some(pipeline) = active.pipeline.take() {
        let _ = tokio::task::spawn_blocking(move || drop(pipeline)).await;
    }
    active.collector.abort();

    let mut cancelled = active.session;
    cancelled.state = SessionState::Cancelled;
    cancelled.completed_at_millis = Some(now_epoch_millis());
    state.replace_session(cancelled.clone()).await;
    state
        .events
        .publish(DaemonEvent::DictationCancelled { session_id });

    Ok(cancelled)
}

fn resolve_language_hint(
    profile: &LanguageProfile,
    config_default: Option<&str>,
) -> Option<String> {
    match profile.strategy {
        LanguageStrategy::Locked => profile
            .input_languages
            .first()
            .cloned()
            .or_else(|| config_default.map(str::to_owned)),
        LanguageStrategy::AutoDetect | LanguageStrategy::Bilingual => {
            config_default.map(str::to_owned)
        }
    }
}
