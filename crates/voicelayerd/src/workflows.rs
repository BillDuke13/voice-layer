//! Compose, rewrite, translate, and selection-action LLM workflow orchestration
//! supporting both JSON responses and live SSE token streaming.

use std::convert::Infallible;
use std::pin::Pin;
use std::time::Instant;

use axum::Json;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::{Stream, StreamExt};
use uuid::Uuid;
use voicelayer_core::{
    ComposeRequest, CompositionArchetype, CompositionReceipt, DaemonEvent, HistoryRecord,
    InjectRequest, InjectTarget, PreviewArtifact, PreviewStatus, RewriteRequest, RewriteStyle,
    SelectionActionRequest, SessionMode, TranslateRequest, WorkflowStreamDelta, now_epoch_millis,
};
use voicelayer_inference::LlmRequest;

use crate::api::error::ApiError;
use crate::state::AppState;

pub struct WorkflowSpec {
    pub mode: SessionMode,
    pub mode_name: &'static str,
    pub title: String,
    pub system_prompt: String,
    pub user_prompt: String,
    pub source_text: String,
    pub language: Option<String>,
    pub stream: bool,
    pub auto_inject: bool,
    pub target: Option<InjectTarget>,
}

pub async fn build_compose_spec(
    state: &AppState,
    req: ComposeRequest,
) -> Result<WorkflowSpec, ApiError> {
    if req.spoken_prompt.trim().is_empty() {
        return Err(ApiError::bad_request("spoken_prompt must not be empty"));
    }
    let config = state.config.read().await.clone();
    let out_lang = req
        .output_language
        .clone()
        .or(config.ui.default_output_language.clone());
    let archetype = req.archetype.unwrap_or(CompositionArchetype::Custom);

    let base_system = if let Some(preset_id) = req.preset_id.as_deref()
        && let Ok(Some(preset)) = state.storage.get_preset(preset_id)
    {
        preset.system_prompt
    } else {
        archetype_system_prompt(archetype).to_owned()
    };
    let system_prompt = append_output_language(base_system, out_lang.as_deref());

    Ok(WorkflowSpec {
        mode: SessionMode::Compose,
        mode_name: "compose",
        title: format!("Compose ({archetype:?})"),
        system_prompt,
        user_prompt: req.spoken_prompt.clone(),
        source_text: req.spoken_prompt,
        language: out_lang,
        stream: req.stream,
        auto_inject: false,
        target: None,
    })
}

pub async fn build_rewrite_spec(
    state: &AppState,
    req: RewriteRequest,
) -> Result<WorkflowSpec, ApiError> {
    if req.source_text.trim().is_empty() {
        return Err(ApiError::bad_request("source_text must not be empty"));
    }
    let config = state.config.read().await.clone();
    let out_lang = req
        .output_language
        .clone()
        .or(config.ui.default_output_language.clone());

    let base_system = if let Some(preset_id) = req.preset_id.as_deref()
        && let Ok(Some(preset)) = state.storage.get_preset(preset_id)
    {
        preset.system_prompt
    } else {
        rewrite_style_prompt(req.style).to_owned()
    };
    let system_prompt = append_output_language(base_system, out_lang.as_deref());

    let user_prompt = match req
        .instruction
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(extra) => format!("Instruction: {extra}\n\nText:\n{}", req.source_text),
        None => req.source_text.clone(),
    };

    Ok(WorkflowSpec {
        mode: SessionMode::Rewrite,
        mode_name: "rewrite",
        title: format!("Rewrite ({:?})", req.style),
        system_prompt,
        user_prompt,
        source_text: req.source_text,
        language: out_lang,
        stream: req.stream,
        auto_inject: false,
        target: None,
    })
}

pub async fn build_translate_spec(
    _state: &AppState,
    req: TranslateRequest,
) -> Result<WorkflowSpec, ApiError> {
    if req.source_text.trim().is_empty() {
        return Err(ApiError::bad_request("source_text must not be empty"));
    }
    if req.target_language.trim().is_empty() {
        return Err(ApiError::bad_request("target_language must not be empty"));
    }
    let format_rule = if req.preserve_formatting {
        " Preserve markdown, code spans, URLs, and line breaks verbatim."
    } else {
        ""
    };
    let system_prompt = format!(
        "You are VoiceLayer Translate. Translate the user's text faithfully into {}.{} Output only the translated text with no extra commentary.",
        req.target_language.trim(),
        format_rule
    );

    Ok(WorkflowSpec {
        mode: SessionMode::Translate,
        mode_name: "translate",
        title: format!("Translate -> {}", req.target_language.trim()),
        system_prompt,
        user_prompt: req.source_text.clone(),
        source_text: req.source_text,
        language: Some(req.target_language),
        stream: req.stream,
        auto_inject: false,
        target: None,
    })
}

pub async fn build_selection_action_spec(
    state: &AppState,
    req: SelectionActionRequest,
) -> Result<WorkflowSpec, ApiError> {
    if req.instruction.trim().is_empty() {
        return Err(ApiError::bad_request("instruction must not be empty"));
    }
    let source_text = match req.source_text.filter(|s| !s.trim().is_empty()) {
        Some(text) => text,
        None => {
            let ctx = state.host.focused_context().await.unwrap_or_default();
            ctx.selected_text.ok_or_else(|| {
                ApiError::bad_request(
                    "no selected text detected in focused application; pass source_text explicitly or select text first",
                )
            })?
        }
    };

    let config = state.config.read().await.clone();
    let out_lang = req
        .output_language
        .clone()
        .or(config.ui.default_output_language.clone());
    let base_system = "You are VoiceLayer Quick Action. Transform the selected text strictly according to the user's instruction. Output ONLY the replacement text with no explanations or surrounding markdown fences.".to_owned();
    let system_prompt = append_output_language(base_system, out_lang.as_deref());

    Ok(WorkflowSpec {
        mode: SessionMode::Rewrite,
        mode_name: "selection_action",
        title: "Selection Quick Action".to_owned(),
        system_prompt,
        user_prompt: format!(
            "Instruction: {}\n\nSelected text:\n{}",
            req.instruction.trim(),
            source_text
        ),
        source_text,
        language: out_lang,
        stream: req.stream,
        auto_inject: req.auto_inject,
        target: req.target,
    })
}

/// Execute a workflow either as a JSON [`CompositionReceipt`] or an SSE token stream.
pub async fn run_workflow(state: AppState, spec: WorkflowSpec) -> Result<Response, ApiError> {
    let config = state.config.read().await.clone();
    let job_id = Uuid::new_v4();

    if !config.llm.is_configured() {
        let receipt = CompositionReceipt {
            job_id,
            preview: PreviewArtifact::needs_provider(&spec.title, spec.mode),
            history_id: None,
            injection: None,
        };
        if spec.stream {
            let delta = WorkflowStreamDelta {
                job_id,
                delta: String::new(),
                done: true,
                receipt: Some(receipt),
            };
            let stream: Pin<Box<dyn Stream<Item = Result<Event, Infallible>> + Send>> =
                Box::pin(futures_util::stream::once(async move {
                    let data = serde_json::to_string(&delta).unwrap_or_default();
                    Ok(Event::default().event("delta").data(data))
                }));
            return Ok(Sse::new(stream)
                .keep_alive(KeepAlive::default())
                .into_response());
        }
        return Ok(Json(receipt).into_response());
    }

    let llm = state.engines.registry.resolve_llm(None).await?;
    let llm_req = LlmRequest {
        system_prompt: spec.system_prompt.clone(),
        user_prompt: spec.user_prompt.clone(),
        temperature: Some(config.llm.temperature),
    };

    if !spec.stream {
        let started = Instant::now();
        let output = llm.complete(llm_req).await?;
        let receipt = finalize_workflow(
            &state,
            job_id,
            &spec,
            output.text,
            output.model,
            started.elapsed().as_millis() as u64,
        )
        .await;
        return Ok(Json(receipt).into_response());
    }

    // Streaming SSE response
    let started = Instant::now();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Event, Infallible>>();
    let model_name = config.llm.model.clone().unwrap_or_else(|| "llm".to_owned());
    let state_task = state.clone();

    tokio::spawn(async move {
        let mut full_text = String::new();
        match llm.complete_stream(llm_req).await {
            Ok(mut stream) => {
                while let Some(item) = stream.next().await {
                    match item {
                        Ok(token) => {
                            if tx.is_closed() {
                                return;
                            }
                            full_text.push_str(&token);
                            state_task.events.publish(DaemonEvent::LlmToken {
                                job_id,
                                delta: token.clone(),
                                done: false,
                            });
                            let frame = WorkflowStreamDelta {
                                job_id,
                                delta: token,
                                done: false,
                                receipt: None,
                            };
                            if let Ok(json) = serde_json::to_string(&frame)
                                && tx
                                    .send(Ok(Event::default().event("delta").data(json)))
                                    .is_err()
                            {
                                return;
                            }
                        }
                        Err(err) => {
                            let err_receipt = CompositionReceipt {
                                job_id,
                                preview: PreviewArtifact {
                                    artifact_id: Uuid::new_v4(),
                                    status: PreviewStatus::Rejected,
                                    title: spec.title.clone(),
                                    source_text: Some(spec.source_text.clone()),
                                    generated_text: if full_text.is_empty() {
                                        None
                                    } else {
                                        Some(full_text.clone())
                                    },
                                    model: Some(model_name.clone()),
                                    notes: vec![err.to_string()],
                                },
                                history_id: None,
                                injection: None,
                            };
                            let frame = WorkflowStreamDelta {
                                job_id,
                                delta: String::new(),
                                done: true,
                                receipt: Some(err_receipt),
                            };
                            if let Ok(json) = serde_json::to_string(&frame) {
                                let _ = tx.send(Ok(Event::default().event("delta").data(json)));
                            }
                            return;
                        }
                    }
                }
            }
            Err(err) => {
                let err_receipt = CompositionReceipt {
                    job_id,
                    preview: PreviewArtifact {
                        artifact_id: Uuid::new_v4(),
                        status: PreviewStatus::Rejected,
                        title: spec.title.clone(),
                        source_text: Some(spec.source_text.clone()),
                        generated_text: None,
                        model: Some(model_name.clone()),
                        notes: vec![err.to_string()],
                    },
                    history_id: None,
                    injection: None,
                };
                let frame = WorkflowStreamDelta {
                    job_id,
                    delta: String::new(),
                    done: true,
                    receipt: Some(err_receipt),
                };
                if let Ok(json) = serde_json::to_string(&frame) {
                    let _ = tx.send(Ok(Event::default().event("delta").data(json)));
                }
                return;
            }
        }

        // Do not persist or trigger host auto-injection if the SSE client disconnected.
        if tx.is_closed() {
            return;
        }

        let receipt = finalize_workflow(
            &state_task,
            job_id,
            &spec,
            full_text,
            model_name,
            started.elapsed().as_millis() as u64,
        )
        .await;
        state_task.events.publish(DaemonEvent::LlmToken {
            job_id,
            delta: String::new(),
            done: true,
        });
        let done_frame = WorkflowStreamDelta {
            job_id,
            delta: String::new(),
            done: true,
            receipt: Some(receipt),
        };
        if let Ok(json) = serde_json::to_string(&done_frame) {
            let _ = tx.send(Ok(Event::default().event("delta").data(json)));
        }
    });

    let stream = tokio_stream::wrappers::UnboundedReceiverStream::new(rx);
    Ok(Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response())
}

async fn finalize_workflow(
    state: &AppState,
    job_id: Uuid,
    spec: &WorkflowSpec,
    generated: String,
    model: String,
    duration_ms: u64,
) -> CompositionReceipt {
    let trimmed = generated.trim().to_owned();
    let history_id = if !trimmed.is_empty() {
        let id = Uuid::new_v4();
        let rec = HistoryRecord {
            id,
            session_id: job_id,
            mode: spec.mode_name.to_owned(),
            provider_id: Some("openai_llm".to_owned()),
            model_id: Some(model.clone()),
            language: spec.language.clone(),
            raw_text: spec.source_text.clone(),
            final_text: trimmed.clone(),
            target_app: None,
            duration_ms,
            audio_path: None,
            created_at_millis: now_epoch_millis(),
        };
        state.storage.insert_history(&rec).ok().map(|()| id)
    } else {
        None
    };

    let injection = if spec.auto_inject && !trimmed.is_empty() {
        let config = state.config.read().await.clone();
        let req = InjectRequest {
            target: spec
                .target
                .clone()
                .unwrap_or_else(|| config.injection.default_target.clone()),
            text: trimmed.clone(),
            target_id: None,
            auto_submit: config.injection.auto_submit,
            restore_clipboard: Some(config.injection.restore_clipboard),
        };
        state.host.execute(&req, &config.injection).await.ok()
    } else {
        None
    };

    state.events.publish(DaemonEvent::WorkflowCompleted {
        job_id,
        title: spec.title.clone(),
    });

    CompositionReceipt {
        job_id,
        preview: PreviewArtifact {
            artifact_id: Uuid::new_v4(),
            status: PreviewStatus::Ready,
            title: spec.title.clone(),
            source_text: Some(spec.source_text.clone()),
            generated_text: Some(trimmed),
            model: Some(model),
            notes: Vec::new(),
        },
        history_id,
        injection,
    }
}

fn archetype_system_prompt(archetype: CompositionArchetype) -> &'static str {
    match archetype {
        CompositionArchetype::Email => {
            "You are VoiceLayer Compose. Draft a clear, professional email from the spoken intent. Output only the email text."
        }
        CompositionArchetype::CoverLetter => {
            "You are VoiceLayer Compose. Draft a tailored, concise cover letter from the spoken notes. Output only the letter."
        }
        CompositionArchetype::DailyReport => {
            "You are VoiceLayer Compose. Format spoken status notes into a crisp daily standup report with Done, Next, and Blockers sections."
        }
        CompositionArchetype::Issue => {
            "You are VoiceLayer Compose. Structure spoken notes into a clear GitHub issue with Context, Expected Behavior, and Acceptance Criteria."
        }
        CompositionArchetype::PullRequestDescription => {
            "You are VoiceLayer Compose. Structure spoken notes into a Pull Request description with Summary, Key Changes, and Verification."
        }
        CompositionArchetype::Prompt => {
            "You are VoiceLayer Compose. Turn spoken ideas into a structured, unambiguous prompt for an AI coding assistant."
        }
        CompositionArchetype::TechnicalSummary => {
            "You are VoiceLayer Compose. Synthesize spoken engineering notes into a concise technical summary."
        }
        CompositionArchetype::Custom => {
            "You are VoiceLayer Compose. Transform the spoken prompt into polished, ready-to-paste text. Output only the composed text."
        }
    }
}

fn rewrite_style_prompt(style: RewriteStyle) -> &'static str {
    match style {
        RewriteStyle::MoreFormal => {
            "You are VoiceLayer Rewrite. Rewrite the text in a more formal, executive tone while preserving meaning. Output only the rewritten text."
        }
        RewriteStyle::Shorter => {
            "You are VoiceLayer Rewrite. Shorten and tighten the text aggressively without dropping key facts. Output only the rewritten text."
        }
        RewriteStyle::Politer => {
            "You are VoiceLayer Rewrite. Rewrite the text to be warmer, clearer, and more polite. Output only the rewritten text."
        }
        RewriteStyle::MoreTechnical => {
            "You are VoiceLayer Rewrite. Rewrite the text with crisp, precise engineering terminology while preserving identifiers. Output only the rewritten text."
        }
        RewriteStyle::FixGrammar => {
            "You are VoiceLayer Rewrite. Fix grammar, punctuation, and awkward phrasing while preserving the author's voice. Output only the corrected text."
        }
        RewriteStyle::Translate => {
            "You are VoiceLayer Rewrite. Translate the text faithfully according to the requested target language. Output only the translation."
        }
        RewriteStyle::Custom => {
            "You are VoiceLayer Rewrite. Transform the text according to the user's instruction. Output only the resulting text."
        }
    }
}

fn append_output_language(mut prompt: String, lang: Option<&str>) -> String {
    if let Some(l) = lang.map(str::trim).filter(|s| !s.is_empty()) {
        prompt.push_str(&format!(" Write the final response strictly in {l}."));
    }
    prompt
}
