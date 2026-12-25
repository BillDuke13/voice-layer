//! VoiceLayer Tauri v2 desktop shell: system tray, global hotkeys, non-activating HUD,
//! daemon auto-discovery, SSE event bridge, and typed IPC commands.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::{Mutex, mpsc};
use tracing::{debug, info, warn};
use uuid::Uuid;
use voicelayer_core::{
    AudioDeviceInfo, CaptureSession, ComposeRequest, CompositionReceipt, CreatePresetRequest,
    CreateSnippetRequest, CreateVocabularyRequest, DaemonClient, DaemonEvent,
    DictationCaptureResult, EventEnvelope, FocusedAppContext, HealthResponse, HistoryQuery,
    HistoryRecord, InjectRequest, InjectionReceipt, ModelSpec, PromptPreset, ProviderDescriptor,
    RewriteRequest, SelectionActionRequest, Snippet, StartDictationRequest, StopDictationRequest,
    TranslateRequest, TriggerKind, VocabularyEntry, VoiceLayerConfig, config_path,
    default_socket_path,
};
use voicelayer_host::{HotkeyAction, spawn_global_hotkeys};

/// Shared desktop host state injected into Tauri IPC commands.
#[derive(Clone)]
pub struct DesktopState {
    pub client: DaemonClient,
    pub active_session: Arc<Mutex<Option<Uuid>>>,
}

impl DesktopState {
    fn from_config(config: &VoiceLayerConfig) -> Self {
        Self {
            client: DaemonClient::new(config.daemon.socket_path()),
            active_session: Arc::new(Mutex::new(None)),
        }
    }
}

fn load_config() -> VoiceLayerConfig {
    config_path()
        .ok()
        .and_then(|p| VoiceLayerConfig::load_from(&p).ok())
        .unwrap_or_else(VoiceLayerConfig::default_with_env)
}

fn daemon_socket_is_live(socket_path: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::net::UnixStream::connect(socket_path).is_ok()
    }
    #[cfg(not(unix))]
    {
        socket_path.exists()
    }
}

/// Ensure a local `voicelayerd` daemon is running; spawn a sibling binary if no live daemon answers.
fn ensure_daemon_running(socket_path: &std::path::Path) {
    if daemon_socket_is_live(socket_path) {
        return;
    }
    let candidate = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("voicelayerd")))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("voicelayerd"));

    match std::process::Command::new(&candidate)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => {
            info!(pid = child.id(), bin = %candidate.display(), "auto-started voicelayerd")
        }
        Err(err) => {
            debug!(%err, bin = %candidate.display(), "could not auto-spawn voicelayerd (start manually if needed)")
        }
    }
}

#[cfg(target_os = "macos")]
fn configure_macos_hud_non_activating(window: &tauri::WebviewWindow) {
    // Configure the HUD window level & non-activating collection behavior so it floats
    // over full-screen spaces without stealing focus from the target application.
    use objc2_app_kit::{NSWindow, NSWindowCollectionBehavior};
    if let Ok(raw) = window.ns_window() {
        let ns_win = raw as *mut NSWindow;
        if let Some(win) = unsafe { ns_win.as_ref() } {
            win.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );
            win.setHidesOnDeactivate(false);
        }
    }
}

fn show_surface_window(app: &AppHandle, label: &str, focus: bool) -> Result<(), String> {
    if let Some(win) = app.get_webview_window(label) {
        let _ = win.show();
        if focus {
            let _ = win.set_focus();
        }
        Ok(())
    } else {
        Err(format!("window `{label}` not found"))
    }
}

fn hide_surface_window(app: &AppHandle, label: &str) -> Result<(), String> {
    if let Some(win) = app.get_webview_window(label) {
        let _ = win.hide();
    }
    Ok(())
}

/// Capture the currently focused external application and selected text *before*
/// focusing Quick Action so AT-SPI2 / AXUIElement never reads Quick Action itself.
async fn open_quick_action_flow(app: &AppHandle, state: &DesktopState) -> Result<(), String> {
    let captured_ctx = state.client.host_context().await.ok();
    show_surface_window(app, "quick-action", true)?;
    let _ = app.emit("vl://quick-action-opened", captured_ctx);
    Ok(())
}

async fn toggle_dictation_flow(app: &AppHandle, state: &DesktopState, trigger: TriggerKind) {
    let mut active = state.active_session.lock().await;
    if let Some(sid) = active.take() {
        drop(active);
        let _ = state
            .client
            .stop_dictation(
                sid,
                &StopDictationRequest {
                    auto_inject: Some(true),
                },
            )
            .await;
        let _ = hide_surface_window(app, "hud");
    } else {
        let req = StartDictationRequest {
            trigger,
            auto_inject: true,
            ..StartDictationRequest::default()
        };
        if let Ok(session) = state.client.start_dictation(&req).await {
            *active = Some(session.session_id);
            let _ = show_surface_window(app, "hud", false);
        }
    }
}

async fn handle_hotkey_action(app: &AppHandle, state: &DesktopState, action: HotkeyAction) {
    match action {
        HotkeyAction::ToggleDictation => {
            toggle_dictation_flow(app, state, TriggerKind::Toggle).await;
        }
        HotkeyAction::PushToTalkPress => {
            let mut active = state.active_session.lock().await;
            if active.is_none() {
                let req = StartDictationRequest {
                    trigger: TriggerKind::PushToTalk,
                    auto_inject: true,
                    ..StartDictationRequest::default()
                };
                if let Ok(session) = state.client.start_dictation(&req).await {
                    *active = Some(session.session_id);
                    let _ = show_surface_window(app, "hud", false);
                }
            }
        }
        HotkeyAction::PushToTalkRelease => {
            let sid = state.active_session.lock().await.take();
            if let Some(sid) = sid {
                let _ = state
                    .client
                    .stop_dictation(
                        sid,
                        &StopDictationRequest {
                            auto_inject: Some(true),
                        },
                    )
                    .await;
                let _ = hide_surface_window(app, "hud");
            }
        }
        HotkeyAction::QuickAction => {
            let _ = open_quick_action_flow(app, state).await;
        }
        HotkeyAction::PasteLast => {
            let _ = state.client.paste_last().await;
        }
    }
}

// -----------------------------------------------------------------------------
// Tauri IPC Commands
// -----------------------------------------------------------------------------

#[tauri::command]
async fn get_health(state: State<'_, DesktopState>) -> Result<HealthResponse, String> {
    state.client.health().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn refresh_health(state: State<'_, DesktopState>) -> Result<HealthResponse, String> {
    state
        .client
        .refresh_health()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_providers(state: State<'_, DesktopState>) -> Result<Vec<ProviderDescriptor>, String> {
    state.client.providers().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_audio_devices(
    state: State<'_, DesktopState>,
) -> Result<Vec<AudioDeviceInfo>, String> {
    state
        .client
        .audio_devices()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_config(state: State<'_, DesktopState>) -> Result<VoiceLayerConfig, String> {
    state.client.get_config().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn update_config(
    state: State<'_, DesktopState>,
    config: VoiceLayerConfig,
) -> Result<VoiceLayerConfig, String> {
    state
        .client
        .update_config(&config)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn start_dictation(
    app: AppHandle,
    state: State<'_, DesktopState>,
    request: StartDictationRequest,
) -> Result<CaptureSession, String> {
    let session = state
        .client
        .start_dictation(&request)
        .await
        .map_err(|e| e.to_string())?;
    *state.active_session.lock().await = Some(session.session_id);
    let _ = show_surface_window(&app, "hud", false);
    Ok(session)
}

#[tauri::command]
async fn stop_dictation(
    app: AppHandle,
    state: State<'_, DesktopState>,
    session_id: Uuid,
    request: StopDictationRequest,
) -> Result<DictationCaptureResult, String> {
    let res = state
        .client
        .stop_dictation(session_id, &request)
        .await
        .map_err(|e| e.to_string())?;
    let mut active = state.active_session.lock().await;
    if *active == Some(session_id) {
        *active = None;
    }
    let _ = hide_surface_window(&app, "hud");
    Ok(res)
}

#[tauri::command]
async fn cancel_dictation(
    app: AppHandle,
    state: State<'_, DesktopState>,
    session_id: Uuid,
) -> Result<(), String> {
    state
        .client
        .cancel_dictation(session_id)
        .await
        .map_err(|e| e.to_string())?;
    let mut active = state.active_session.lock().await;
    if *active == Some(session_id) {
        *active = None;
    }
    let _ = hide_surface_window(&app, "hud");
    Ok(())
}

#[tauri::command]
async fn run_compose(
    state: State<'_, DesktopState>,
    request: ComposeRequest,
) -> Result<CompositionReceipt, String> {
    state
        .client
        .compose(&request)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn run_rewrite(
    state: State<'_, DesktopState>,
    request: RewriteRequest,
) -> Result<CompositionReceipt, String> {
    state
        .client
        .rewrite(&request)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn run_translate(
    state: State<'_, DesktopState>,
    request: TranslateRequest,
) -> Result<CompositionReceipt, String> {
    state
        .client
        .translate(&request)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn run_selection_action(
    state: State<'_, DesktopState>,
    request: SelectionActionRequest,
) -> Result<CompositionReceipt, String> {
    state
        .client
        .selection_action(&request)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_host_context(state: State<'_, DesktopState>) -> Result<FocusedAppContext, String> {
    state.client.host_context().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn execute_injection(
    state: State<'_, DesktopState>,
    request: InjectRequest,
) -> Result<InjectionReceipt, String> {
    state
        .client
        .execute_injection(&request)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn paste_last(state: State<'_, DesktopState>) -> Result<InjectionReceipt, String> {
    state.client.paste_last().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_models(state: State<'_, DesktopState>) -> Result<Vec<ModelSpec>, String> {
    state.client.list_models().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn pull_model(state: State<'_, DesktopState>, model_id: String) -> Result<ModelSpec, String> {
    state
        .client
        .pull_model(&model_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn activate_model(
    state: State<'_, DesktopState>,
    model_id: String,
) -> Result<ModelSpec, String> {
    state
        .client
        .activate_model(&model_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_model(state: State<'_, DesktopState>, model_id: String) -> Result<(), String> {
    state
        .client
        .delete_model(&model_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_vocabulary(state: State<'_, DesktopState>) -> Result<Vec<VocabularyEntry>, String> {
    state
        .client
        .list_vocabulary()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn add_vocabulary(
    state: State<'_, DesktopState>,
    request: CreateVocabularyRequest,
) -> Result<VocabularyEntry, String> {
    state
        .client
        .add_vocabulary(&request)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_vocabulary(state: State<'_, DesktopState>, id: Uuid) -> Result<(), String> {
    state
        .client
        .delete_vocabulary(id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_snippets(state: State<'_, DesktopState>) -> Result<Vec<Snippet>, String> {
    state
        .client
        .list_snippets()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn add_snippet(
    state: State<'_, DesktopState>,
    request: CreateSnippetRequest,
) -> Result<Snippet, String> {
    state
        .client
        .add_snippet(&request)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_snippet(state: State<'_, DesktopState>, id: Uuid) -> Result<(), String> {
    state
        .client
        .delete_snippet(id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_presets(state: State<'_, DesktopState>) -> Result<Vec<PromptPreset>, String> {
    state.client.list_presets().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn add_preset(
    state: State<'_, DesktopState>,
    request: CreatePresetRequest,
) -> Result<PromptPreset, String> {
    state
        .client
        .add_preset(&request)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_preset(state: State<'_, DesktopState>, id: String) -> Result<(), String> {
    state
        .client
        .delete_preset(&id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_history(
    state: State<'_, DesktopState>,
    query: HistoryQuery,
) -> Result<Vec<HistoryRecord>, String> {
    state
        .client
        .list_history(&query)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_history(state: State<'_, DesktopState>, id: Uuid) -> Result<(), String> {
    state
        .client
        .delete_history(id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn show_hud(app: AppHandle) -> Result<(), String> {
    show_surface_window(&app, "hud", false)
}

#[tauri::command]
fn hide_hud(app: AppHandle) -> Result<(), String> {
    hide_surface_window(&app, "hud")
}

#[tauri::command]
async fn open_quick_action(app: AppHandle, state: State<'_, DesktopState>) -> Result<(), String> {
    open_quick_action_flow(&app, &state).await
}

#[tauri::command]
fn hide_quick_action(app: AppHandle) -> Result<(), String> {
    hide_surface_window(&app, "quick-action")
}

#[tauri::command]
fn show_main(app: AppHandle) -> Result<(), String> {
    show_surface_window(&app, "main", true)
}

/// Launch the VoiceLayer Tauri v2 desktop application.
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .try_init();

    let config = load_config();
    let socket = config.daemon.socket_path();
    if socket == default_socket_path() || !daemon_socket_is_live(&socket) {
        ensure_daemon_running(&socket);
    }

    let desktop_state = DesktopState::from_config(&config);
    let hotkeys_cfg = config.hotkeys.clone();

    tauri::Builder::default()
        .manage(desktop_state.clone())
        .on_window_event(|window, event| {
            if matches!(window.label(), "main" | "hud" | "quick-action")
                && let tauri::WindowEvent::CloseRequested { api, .. } = event
            {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            if let Some(hud) = app.get_webview_window("hud") {
                configure_macos_hud_non_activating(&hud);
            }

            // Build native system tray menu
            let toggle_item = MenuItem::with_id(
                app,
                "toggle_dictation",
                "Toggle Dictation",
                true,
                None::<&str>,
            )?;
            let paste_item = MenuItem::with_id(
                app,
                "paste_last",
                "Paste Last Transcript",
                true,
                None::<&str>,
            )?;
            let quick_item = MenuItem::with_id(
                app,
                "quick_action",
                "Selection Quick Action",
                true,
                None::<&str>,
            )?;
            let studio_item = MenuItem::with_id(
                app,
                "open_studio",
                "Open VoiceLayer Studio",
                true,
                None::<&str>,
            )?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit VoiceLayer", true, None::<&str>)?;
            let menu = Menu::with_items(
                app,
                &[
                    &toggle_item,
                    &paste_item,
                    &quick_item,
                    &studio_item,
                    &quit_item,
                ],
            )?;

            let tray_state = desktop_state.clone();
            let mut tray_builder = TrayIconBuilder::new()
                .menu(&menu)
                .tooltip("VoiceLayer — Local Voice Composition");
            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon);
            }
            let _tray = tray_builder
                .on_menu_event(move |app_handle, event| {
                    let st = tray_state.clone();
                    let handle = app_handle.clone();
                    match event.id.as_ref() {
                        "toggle_dictation" => {
                            tauri::async_runtime::spawn(async move {
                                toggle_dictation_flow(&handle, &st, TriggerKind::TrayButton).await;
                            });
                        }
                        "paste_last" => {
                            tauri::async_runtime::spawn(async move {
                                let _ = st.client.paste_last().await;
                            });
                        }
                        "quick_action" => {
                            tauri::async_runtime::spawn(async move {
                                let _ = open_quick_action_flow(&handle, &st).await;
                            });
                        }
                        "open_studio" => {
                            let _ = show_surface_window(&handle, "main", true);
                        }
                        "quit" => {
                            handle.exit(0);
                        }
                        _ => {}
                    }
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let _ = show_surface_window(tray.app_handle(), "main", true);
                    }
                })
                .build(app);

            // Spawn background SSE bridge from voicelayerd -> Tauri `vl://event`
            let sse_app = app.handle().clone();
            let sse_state = desktop_state.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    let (tx, mut rx) = mpsc::unbounded_channel::<EventEnvelope>();
                    let c = sse_state.client.clone();
                    let reader = tokio::spawn(async move { c.stream_events(tx).await });
                    while let Some(envelope) = rx.recv().await {
                        match &envelope.event {
                            DaemonEvent::DictationSessionStarted { session_id } => {
                                *sse_state.active_session.lock().await = Some(*session_id);
                            }
                            DaemonEvent::DictationCompleted { session_id, .. }
                            | DaemonEvent::DictationCancelled { session_id }
                            | DaemonEvent::DictationFailed { session_id, .. } => {
                                let mut active = sse_state.active_session.lock().await;
                                if *active == Some(*session_id) {
                                    *active = None;
                                }
                                let _ = hide_surface_window(&sse_app, "hud");
                            }
                            _ => {}
                        }
                        if let Ok(payload) = serde_json::to_value(&envelope) {
                            let _ = sse_app.emit("vl://event", payload);
                        }
                    }
                    let _ = reader.await;
                    warn!("daemon SSE stream closed; reconnecting in 1.5s");
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                }
            });

            // Initialize OS global shortcuts on the main thread (required by macOS HIToolbox /
            // global-hotkey) with Tokio entered so Linux XDG portal registration can spawn cleanly.
            let (mut hk_rx, hk_guard) =
                tauri::async_runtime::block_on(async { spawn_global_hotkeys(hotkeys_cfg) });
            app.manage(hk_guard);
            let hk_app = app.handle().clone();
            let hk_state = desktop_state.clone();
            tauri::async_runtime::spawn(async move {
                while let Ok(ev) = hk_rx.recv().await {
                    handle_hotkey_action(&hk_app, &hk_state, ev.action).await;
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_health,
            refresh_health,
            list_providers,
            list_audio_devices,
            get_config,
            update_config,
            start_dictation,
            stop_dictation,
            cancel_dictation,
            run_compose,
            run_rewrite,
            run_translate,
            run_selection_action,
            get_host_context,
            execute_injection,
            paste_last,
            list_models,
            pull_model,
            activate_model,
            delete_model,
            list_vocabulary,
            add_vocabulary,
            delete_vocabulary,
            list_snippets,
            add_snippet,
            delete_snippet,
            list_presets,
            add_preset,
            delete_preset,
            list_history,
            delete_history,
            show_hud,
            hide_hud,
            open_quick_action,
            hide_quick_action,
            show_main
        ])
        .run(tauri::generate_context!())
        .expect("error running VoiceLayer desktop application");
}
