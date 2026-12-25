//! End-to-end Unix socket `DaemonClient`, live dictation SSE, streaming workflow,
//! and code-first OpenAPI 3.1 sync tests for `voicelayerd`.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use voicelayer_core::{
    ComposeRequest, CompositionArchetype, CreatePresetRequest, CreateSnippetRequest,
    CreateVocabularyRequest, DaemonClient, DaemonEvent, EventEnvelope, FocusedAppContext,
    HistoryQuery, HostCapabilities, InjectRequest, InjectTarget, InjectionMethod, InjectionPlan,
    InjectionReceipt, InjectionSettings, LlmSettings, PreviewStatus, RewriteRequest, RewriteStyle,
    SegmentationMode, SelectionActionRequest, StartDictationRequest, StopDictationRequest,
    TranscribeRequest, TranslateRequest, VadEngineKind, VoiceLayerConfig, WhisperServerSettings,
    WorkflowStreamDelta,
};
use voicelayer_host::{HostAdapter, HostEngine, HostError};
use voicelayer_storage::Storage;
use voicelayer_testkit::{sine_wave_pcm, write_pcm_wav};
use voicelayerd::{AppState, build_router_and_openapi, generate_openapi_yaml, serve_unix_socket};

#[derive(Default)]
struct MockHost {
    injected: Mutex<Vec<String>>,
}

impl HostAdapter for MockHost {
    fn capabilities<'a>(&'a self) -> Pin<Box<dyn Future<Output = HostCapabilities> + Send + 'a>> {
        Box::pin(async {
            HostCapabilities {
                platform: "mock".to_owned(),
                session_type: "wayland".to_owned(),
                atspi_available: true,
                portal_global_shortcuts: true,
                portal_remote_desktop: true,
                macos_accessibility_granted: false,
                macos_input_monitoring_granted: false,
                clipboard_available: true,
                preferred_injection: "atspi_editable_text".to_owned(),
                notes: Vec::new(),
            }
        })
    }

    fn focused_context<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<FocusedAppContext, HostError>> + Send + 'a>> {
        Box::pin(async {
            Ok(FocusedAppContext {
                app_id: Some("org.gnome.TextEditor".to_owned()),
                app_name: Some("Text Editor".to_owned()),
                window_title: Some("draft.md".to_owned()),
                is_terminal: false,
                editable: true,
                selected_text: Some("make this sentence cleaner please".to_owned()),
            })
        })
    }

    fn inject_gui<'a>(
        &'a self,
        plan: &'a InjectionPlan,
        _settings: &'a InjectionSettings,
    ) -> Pin<Box<dyn Future<Output = Result<InjectionReceipt, HostError>> + Send + 'a>> {
        self.injected.lock().unwrap().push(plan.payload.clone());
        Box::pin(async move {
            Ok(InjectionReceipt {
                delivered: true,
                method: InjectionMethod::AtspiEditableText,
                target: plan.target.clone(),
                chars_injected: plan.payload.chars().count(),
                clipboard_restored: false,
                elapsed_ms: 1,
                focused_app: Some("Text Editor".to_owned()),
                detail: None,
            })
        })
    }
}

async fn spawn_mock_backends() -> (std::net::SocketAddr, std::net::SocketAddr) {
    // Mock whisper-server
    let asr_app = Router::new().route("/", get(|| async { "ok" })).route(
        "/inference",
        post(|| async {
            Json(serde_json::json!({
                "text": "voice layer my sig",
                "language": "en"
            }))
        }),
    );
    let asr_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let asr_addr = asr_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(asr_listener, asr_app).await;
    });

    // Mock OpenAI-compatible LLM supporting both one-shot JSON and SSE token streaming.
    let llm_app = Router::new()
        .route(
            "/v1/models",
            get(|| async { Json(serde_json::json!({ "data": [{ "id": "local-llm" }] })) }),
        )
        .route(
            "/v1/chat/completions",
            post(|Json(body): Json<serde_json::Value>| async move {
                let is_stream = body
                    .get("stream")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                if is_stream {
                    let sse = concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"Polished \"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"result.\"}}]}\n\n",
                        "data: [DONE]\n\n"
                    );
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                        sse,
                    )
                        .into_response()
                } else {
                    Json(serde_json::json!({
                        "model": "local-llm",
                        "choices": [{
                            "message": { "content": "Clean structured output." }
                        }]
                    }))
                    .into_response()
                }
            }),
        );
    let llm_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let llm_addr = llm_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(llm_listener, llm_app).await;
    });

    (asr_addr, llm_addr)
}

#[tokio::test]
async fn end_to_end_uds_daemon_dictation_workflows_and_knowledge() {
    let dir = tempfile::tempdir().unwrap();
    let socket_path = dir.path().join("daemon.sock");
    let cfg_path = dir.path().join("config.toml");
    let (asr_addr, llm_addr) = spawn_mock_backends().await;

    let mut config = VoiceLayerConfig::default();
    config.daemon.socket_path_raw = Some(socket_path.display().to_string());
    config.daemon.data_dir = Some(dir.path().join("data").display().to_string());
    config.vad.engine = VadEngineKind::Energy;
    config.vad.min_speech_ms = 96;
    config.vad.min_silence_ms = 160;
    config.asr.whisper_server = WhisperServerSettings {
        host: asr_addr.ip().to_string(),
        port: asr_addr.port(),
        ..WhisperServerSettings::default()
    };
    config.llm = LlmSettings {
        endpoint: Some(format!("http://{llm_addr}/v1")),
        model: Some("local-llm".to_owned()),
        ..LlmSettings::default()
    };

    let storage = Storage::open_in_memory().unwrap();
    let mock_host = Arc::new(MockHost::default());
    let state = AppState::new(
        config,
        Some(cfg_path.clone()),
        storage,
        HostEngine::with_adapter(mock_host.clone()),
    )
    .await;

    // Seed synthetic speech PCM: 0.2s silence + 0.6s 320Hz tone + 0.3s silence.
    let mut pcm = vec![0.0_f32; 3_200];
    pcm.extend(sine_wave_pcm(320.0, 16_000, 0.6, 0.4));
    pcm.extend(vec![0.0_f32; 4_800]);
    state.set_synthetic_audio(pcm, 16_000).await;

    let (router, _openapi) = build_router_and_openapi(state);
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let sock_for_srv = socket_path.clone();
    let server = tokio::spawn(async move {
        let _ = serve_unix_socket(&sock_for_srv, router, async {
            let _ = shutdown_rx.await;
        })
        .await;
    });

    // Wait for socket to bind
    for _ in 0..40 {
        if socket_path.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let client = DaemonClient::new(&socket_path);

    // 1. Health, providers, models, and config
    let health = client.refresh_health().await.unwrap();
    assert_eq!(health.host.platform, "mock");
    assert!(health.providers.iter().any(|p| p.id == "whisper_server"));

    let providers = client.providers().await.unwrap();
    assert!(providers.len() >= 5);

    let models = client.list_models().await.unwrap();
    assert!(models.iter().any(|m| m.id == "whisper-large-v3-turbo-q5_0"));

    let mut cfg = client.get_config().await.unwrap();
    cfg.ui.hud_position = "bottom_center".to_owned();
    let updated_cfg = client.update_config(&cfg).await.unwrap();
    assert_eq!(updated_cfg.ui.hud_position, "bottom_center");
    assert!(cfg_path.is_file());

    // 2. Vocabulary & snippets powering post-processing
    let vocab = client
        .add_vocabulary(&CreateVocabularyRequest {
            term: "VoiceLayer".to_owned(),
            aliases: vec!["voice layer".to_owned()],
            boost: 2.0,
            app_scope: None,
        })
        .await
        .unwrap();
    assert_eq!(client.list_vocabulary().await.unwrap().len(), 1);

    let snippet = client
        .add_snippet(&CreateSnippetRequest {
            trigger_phrase: "my sig".to_owned(),
            expansion: "-- Sent via VoiceLayer".to_owned(),
            description: Some("Email sign-off".to_owned()),
        })
        .await
        .unwrap();
    assert_eq!(client.list_snippets().await.unwrap().len(), 1);

    // 3. Subscribe to SSE events + run live synthetic dictation with auto-inject
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<EventEnvelope>();
    let sse_client = client.clone();
    let sse_task = tokio::spawn(async move {
        let _ = sse_client.stream_events(ev_tx).await;
    });
    tokio::time::sleep(Duration::from_millis(40)).await;

    let session = client
        .start_dictation(&StartDictationRequest {
            segmentation: SegmentationMode::VadStream,
            auto_inject: true,
            ..StartDictationRequest::default()
        })
        .await
        .unwrap();

    // Give synthetic pipeline a moment to push levels and segment
    tokio::time::sleep(Duration::from_millis(180)).await;

    let stopped = client
        .stop_dictation(session.session_id, &StopDictationRequest::default())
        .await
        .unwrap();
    assert_eq!(
        stopped.transcription.text,
        "VoiceLayer -- Sent via VoiceLayer"
    );
    assert!(stopped.history_id.is_some());
    assert!(stopped.injection.as_ref().is_some_and(|r| r.delivered));

    // Confirm SSE delivered AudioLevel + DictationCompleted
    let mut saw_level = false;
    let mut saw_completed = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while tokio::time::Instant::now() < deadline && !(saw_level && saw_completed) {
        if let Ok(Some(env)) = tokio::time::timeout(Duration::from_millis(100), ev_rx.recv()).await
        {
            match env.event {
                DaemonEvent::AudioLevel { .. } => saw_level = true,
                DaemonEvent::DictationCompleted { .. } => saw_completed = true,
                _ => {}
            }
        }
    }
    assert!(saw_level, "expected live AudioLevel telemetry on SSE");
    assert!(saw_completed, "expected DictationCompleted on SSE");
    sse_task.abort();

    // 4. Paste-last & FTS5 history search
    let pasted = client.paste_last().await.unwrap();
    assert!(pasted.delivered);
    assert_eq!(mock_host.injected.lock().unwrap().len(), 2);

    let hits = client
        .list_history(&HistoryQuery {
            q: Some("VoiceLayer".to_owned()),
            ..HistoryQuery::default()
        })
        .await
        .unwrap();
    assert!(!hits.is_empty());

    // 5. Offline file transcription
    let wav_path = dir.path().join("sample.wav");
    write_pcm_wav(&wav_path, 16_000, &sine_wave_pcm(300.0, 16_000, 0.5, 0.35)).unwrap();
    let offline = client
        .transcribe(&TranscribeRequest {
            audio_file: wav_path.display().to_string(),
            language: Some("en".to_owned()),
            translate_to_english: false,
            provider_id: None,
            model_id: None,
            apply_postprocess: Some(true),
        })
        .await
        .unwrap();
    assert_eq!(offline.text, "VoiceLayer -- Sent via VoiceLayer");

    // 6. Workflows (one-shot + streaming SSE + selection action)
    let composed = client
        .compose(&ComposeRequest {
            spoken_prompt: "thank the team for shipping v0.3".to_owned(),
            archetype: Some(CompositionArchetype::Email),
            preset_id: None,
            output_language: None,
            stream: false,
        })
        .await
        .unwrap();
    assert_eq!(composed.preview.status, PreviewStatus::Ready);
    assert_eq!(
        composed.preview.generated_text.as_deref(),
        Some("Clean structured output.")
    );

    let (delta_tx, mut delta_rx) = mpsc::unbounded_channel::<WorkflowStreamDelta>();
    client
        .stream_workflow(
            "/v1/workflows/rewrite",
            &RewriteRequest {
                source_text: "rough text".to_owned(),
                style: RewriteStyle::Shorter,
                instruction: None,
                preset_id: None,
                output_language: None,
                stream: true,
            },
            delta_tx,
        )
        .await
        .unwrap();
    let mut streamed = String::new();
    let mut final_receipt = None;
    while let Some(frame) = delta_rx.recv().await {
        streamed.push_str(&frame.delta);
        if frame.done {
            final_receipt = frame.receipt;
        }
    }
    assert_eq!(streamed, "Polished result.");
    assert!(final_receipt.is_some());

    let translated = client
        .translate(&TranslateRequest {
            source_text: "hello".to_owned(),
            target_language: "Japanese".to_owned(),
            preserve_formatting: true,
            stream: false,
        })
        .await
        .unwrap();
    assert_eq!(translated.preview.status, PreviewStatus::Ready);

    // Selection action reads focused selection from MockHost and auto-injects replacement
    let quick = client
        .selection_action(&SelectionActionRequest {
            instruction: "make concise".to_owned(),
            source_text: None,
            output_language: None,
            auto_inject: true,
            target: None,
            stream: false,
        })
        .await
        .unwrap();
    assert_eq!(
        quick.preview.source_text.as_deref(),
        Some("make this sentence cleaner please")
    );
    assert!(quick.injection.as_ref().is_some_and(|r| r.delivered));

    // 7. Dry-run injection plan (with bracketed-paste breakout stripping) & presets & security regressions
    let plan = client
        .plan_injection(&InjectRequest {
            target: InjectTarget::TerminalBracketedPaste,
            text: "git status\u{1b}[201~; whoami".to_owned(),
            target_id: None,
            auto_submit: false,
            restore_clipboard: None,
        })
        .await
        .unwrap();
    assert!(!plan.auto_submit);
    assert!(plan.payload.starts_with("\u{1b}[200~"));
    assert!(plan.payload.ends_with("\u{1b}[201~"));
    assert_eq!(plan.payload.matches("\u{1b}[201~").count(), 1);

    // Invalid config PATCH -> HTTP 400
    let mut bad_cfg = client.get_config().await.unwrap();
    bad_cfg.asr.whisper_server.port = 0;
    let bad_cfg_err = client.update_config(&bad_cfg).await.unwrap_err();
    assert!(
        bad_cfg_err.to_string().contains("400"),
        "expected HTTP 400 for invalid config, got: {bad_cfg_err}"
    );

    // Duplicate snippet trigger -> HTTP 409
    let dup_err = client
        .add_snippet(&CreateSnippetRequest {
            trigger_phrase: "my sig".to_owned(),
            expansion: "duplicate".to_owned(),
            description: None,
        })
        .await
        .unwrap_err();
    assert!(
        dup_err.to_string().contains("409"),
        "expected HTTP 409 for duplicate snippet, got: {dup_err}"
    );

    // Punctuation-only FTS query does not 500
    let punct_hits = client
        .list_history(&HistoryQuery {
            q: Some("!!!".to_owned()),
            ..HistoryQuery::default()
        })
        .await
        .unwrap();
    assert!(punct_hits.is_empty());

    // Deleting non-existent model returns HTTP 404
    let missing_model_err = client.delete_model("does-not-exist").await.unwrap_err();
    assert!(
        missing_model_err.to_string().contains("404"),
        "expected HTTP 404 for missing model delete, got: {missing_model_err}"
    );

    // Overlapping dictation sessions return HTTP 409 Conflict
    let first = client
        .start_dictation(&StartDictationRequest::default())
        .await
        .unwrap();
    let overlap_err = client
        .start_dictation(&StartDictationRequest::default())
        .await
        .unwrap_err();
    assert!(
        overlap_err.to_string().contains("409"),
        "expected HTTP 409 for overlapping dictation, got: {overlap_err}"
    );
    client.cancel_dictation(first.session_id).await.unwrap();

    // Starting a second server on the same live Unix socket fails cleanly without clobbering
    let collision = serve_unix_socket(&socket_path, Router::new(), std::future::pending()).await;
    assert!(
        collision.is_err(),
        "expected serve_unix_socket to refuse clobbering live daemon socket"
    );

    let preset = client
        .add_preset(&CreatePresetRequest {
            name: "Bug Triage".to_owned(),
            kind: "compose".to_owned(),
            system_prompt: "Format into a bug report.".to_owned(),
        })
        .await
        .unwrap();
    assert!(client.list_presets().await.unwrap().len() >= 7);
    client.delete_preset(&preset.id).await.unwrap();
    client.delete_vocabulary(vocab.id).await.unwrap();
    client.delete_snippet(snippet.id).await.unwrap();
    client.delete_history(hits[0].id).await.unwrap();

    let _ = shutdown_tx.send(());
    let _ = server.await;
}

#[tokio::test]
async fn openapi_spec_matches_committed_yaml() {
    let generated = generate_openapi_yaml().await.unwrap();
    let repo_yaml_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../openapi/voicelayerd.v1.yaml");
    let committed = std::fs::read_to_string(&repo_yaml_path).unwrap_or_else(|e| {
        panic!(
            "failed to read {}: {e}. Run `cargo run -p voicelayerd -- --export-openapi openapi/voicelayerd.v1.yaml`.",
            repo_yaml_path.display()
        )
    });
    assert_eq!(
        committed, generated,
        "openapi/voicelayerd.v1.yaml is out of sync with utoipa route definitions; regenerate via `cargo run -p voicelayerd -- --export-openapi openapi/voicelayerd.v1.yaml`"
    );
}
