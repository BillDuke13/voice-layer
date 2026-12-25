export type ComponentStatus = "ready" | "degraded" | "unconfigured" | "unavailable";
export type ProviderKind = "asr" | "llm" | "vad" | "host_adapter";
export type ModelKind = "asr" | "vad" | "llm";
export type ModelInstallState = "available" | "downloading" | "installed" | "active" | "failed";
export type InjectTarget =
  | "auto"
  | "gui_accessible"
  | "gui_clipboard"
  | "clipboard_only"
  | "terminal_bracketed_paste"
  | "terminal_tmux"
  | "terminal_wezterm"
  | "terminal_kitty_remote";

export type SegmentationMode =
  | { mode: "one_shot" }
  | { mode: "vad_stream" }
  | { mode: "fixed"; segment_secs: number };

export interface HardwareProfile {
  os: string;
  arch: string;
  cpu_cores: number;
  accelerators: string[];
  recommended_asr_engine: string;
  recommended_asr_model: string;
}

export interface AudioDeviceInfo {
  name: string;
  is_default: boolean;
  sample_rate: number | null;
  channels: number | null;
}

export interface HostCapabilities {
  platform: string;
  session_type: string;
  atspi_available: boolean;
  portal_global_shortcuts: boolean;
  portal_remote_desktop: boolean;
  macos_accessibility_granted: boolean;
  macos_input_monitoring_granted: boolean;
  clipboard_available: boolean;
  preferred_injection: string;
  notes: string[];
}

export interface ProviderHealth {
  id: string;
  kind: ProviderKind;
  status: ComponentStatus;
  active_model?: string | null;
  endpoint?: string | null;
  detail?: string | null;
}

export interface HealthResponse {
  status: ComponentStatus;
  version: string;
  socket_path: string;
  data_dir: string;
  audio_input_available: boolean;
  hardware: HardwareProfile;
  host: HostCapabilities;
  providers: ProviderHealth[];
}

export interface ProviderDescriptor {
  id: string;
  display_name: string;
  kind: ProviderKind;
  engine: string;
  local: boolean;
  available: boolean;
  license: string;
  detail?: string | null;
}

export interface ModelSpec {
  id: string;
  display_name: string;
  kind: ModelKind;
  engine: string;
  description: string;
  languages: string[];
  size_bytes: number;
  download_url: string;
  sha256: string;
  filename: string;
  license: string;
  recommended: boolean;
  state: ModelInstallState;
  local_path?: string | null;
}

export interface CaptureSession {
  session_id: string;
  mode: string;
  state: string;
  trigger: string;
  segmentation: SegmentationMode;
  provider_id?: string | null;
  model_id?: string | null;
  created_at_millis: number;
  completed_at_millis?: number | null;
}

export interface TranscriptionResult {
  text: string;
  raw_text?: string | null;
  detected_language?: string | null;
  provider_id?: string | null;
  model_id?: string | null;
  duration_ms: number;
  notes: string[];
}

export interface InjectionReceipt {
  delivered: boolean;
  method: string;
  target: InjectTarget;
  chars_injected: number;
  clipboard_restored: boolean;
  elapsed_ms: number;
  focused_app?: string | null;
  detail?: string | null;
}

export interface DictationCaptureResult {
  session: CaptureSession;
  transcription: TranscriptionResult;
  audio_file?: string | null;
  history_id?: string | null;
  injection?: InjectionReceipt | null;
}

export interface PreviewArtifact {
  artifact_id: string;
  status: "ready" | "streaming" | "needs_provider" | "rejected";
  title: string;
  source_text?: string | null;
  generated_text?: string | null;
  model?: string | null;
  notes: string[];
}

export interface CompositionReceipt {
  job_id: string;
  preview: PreviewArtifact;
  history_id?: string | null;
  injection?: InjectionReceipt | null;
}

export interface FocusedAppContext {
  app_id?: string | null;
  app_name?: string | null;
  window_title?: string | null;
  is_terminal: boolean;
  editable: boolean;
  selected_text?: string | null;
}

export interface VocabularyEntry {
  id: string;
  term: string;
  aliases: string[];
  boost: number;
  app_scope?: string | null;
  enabled: boolean;
  created_at_millis: number;
}

export interface Snippet {
  id: string;
  trigger_phrase: string;
  expansion: string;
  description?: string | null;
  enabled: boolean;
  created_at_millis: number;
}

export interface PromptPreset {
  id: string;
  name: string;
  kind: string;
  system_prompt: string;
  is_builtin: boolean;
  created_at_millis: number;
}

export interface HistoryRecord {
  id: string;
  session_id: string;
  mode: string;
  provider_id?: string | null;
  model_id?: string | null;
  language?: string | null;
  raw_text: string;
  final_text: string;
  target_app?: string | null;
  duration_ms: number;
  audio_path?: string | null;
  created_at_millis: number;
}

export interface VoiceLayerConfig {
  daemon: {
    socket_path?: string | null;
    data_dir?: string | null;
    models_dir?: string | null;
    log_level: string;
  };
  audio: {
    input_device?: string | null;
    pre_roll_ms: number;
    max_duration_secs: number;
    level_fps: number;
  };
  vad: {
    engine: "auto" | "silero_onnx" | "energy" | "disabled";
    model_path?: string | null;
    threshold: number;
    min_speech_ms: number;
    min_silence_ms: number;
    speech_pad_ms: number;
    max_utterance_secs: number;
  };
  asr: {
    default_provider: string;
    default_model?: string | null;
    language?: string | null;
    translate_to_english: boolean;
    segmentation: SegmentationMode;
    whisper_server: {
      host: string;
      port: number;
      auto_start: boolean;
      server_bin?: string | null;
      model_path?: string | null;
      extra_args: string[];
      timeout_seconds: number;
    };
    openai_http: {
      endpoint?: string | null;
      model?: string | null;
      api_key?: string | null;
      timeout_seconds: number;
    };
  };
  llm: {
    endpoint?: string | null;
    model?: string | null;
    api_key?: string | null;
    temperature: number;
    stream: boolean;
    timeout_seconds: number;
    auto_start: boolean;
    server_bin?: string | null;
    model_path?: string | null;
    hf_repo?: string | null;
    server_args: string[];
  };
  injection: {
    default_target: InjectTarget;
    auto_inject_on_stop: boolean;
    restore_clipboard: boolean;
    restore_delay_ms: number;
    auto_submit: boolean;
  };
  hotkeys: {
    toggle_dictation: string;
    push_to_talk: string;
    quick_action: string;
    paste_last: string;
  };
  ui: {
    theme: string;
    hud_position: string;
    show_hud_waveform: boolean;
    reduce_motion: boolean;
    start_minimized: boolean;
    launch_at_login: boolean;
    default_output_language?: string | null;
  };
  terminal: {
    ptt_key: string;
    tmux_target_pane?: string | null;
    wezterm_target_pane_id?: string | null;
    kitty_match?: string | null;
    default_stop_action: "inject" | "copy" | "save" | "none";
    copy_on_stop: boolean;
    restore_clipboard_on_exit: boolean;
    save_dir?: string | null;
  };
}

export type DaemonEventEnvelope =
  | {
      created_at_millis: number;
      event_type: "dictation_session_started";
      session_id: string;
    }
  | {
      created_at_millis: number;
      event_type: "audio_level";
      session_id: string;
      rms: number;
      peak_db: number;
      bands: number[];
      speech_active: boolean;
    }
  | {
      created_at_millis: number;
      event_type: "transcript_delta";
      chunk: {
        session_id: string;
        segment_index: number;
        text: string;
        is_final: boolean;
        language?: string | null;
      };
    }
  | {
      created_at_millis: number;
      event_type: "dictation_completed";
      session_id: string;
      transcript_chars: number;
      text: string;
    }
  | {
      created_at_millis: number;
      event_type: "dictation_cancelled";
      session_id: string;
    }
  | {
      created_at_millis: number;
      event_type: "dictation_failed";
      session_id: string;
      detail: string;
    }
  | {
      created_at_millis: number;
      event_type: "model_download_progress";
      model_id: string;
      downloaded_bytes: number;
      total_bytes?: number | null;
      stage: string;
    }
  | {
      created_at_millis: number;
      event_type: "llm_token";
      job_id: string;
      delta: string;
      done: boolean;
    }
  | {
      created_at_millis: number;
      event_type: "config_updated";
    };
