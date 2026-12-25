import type {
  AudioDeviceInfo,
  CaptureSession,
  CompositionReceipt,
  DaemonEventEnvelope,
  DictationCaptureResult,
  FocusedAppContext,
  HealthResponse,
  HistoryRecord,
  InjectionReceipt,
  InjectTarget,
  ModelSpec,
  PromptPreset,
  ProviderDescriptor,
  SegmentationMode,
  Snippet,
  VocabularyEntry,
  VoiceLayerConfig,
} from "../types/api";

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

async function tauriInvoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<T>(cmd, args);
}

type EventListener = (event: DaemonEventEnvelope) => void;
const previewListeners = new Set<EventListener>();
let previewTimer: number | null = null;
let previewActiveSession: string | null = null;

function emitPreview(event: DaemonEventEnvelope) {
  for (const listener of previewListeners) {
    listener(event);
  }
}

// Rich interactive fallback state when running standalone in Vite browser preview or Vitest.
const mockState: {
  config: VoiceLayerConfig;
  models: ModelSpec[];
  vocabulary: VocabularyEntry[];
  snippets: Snippet[];
  presets: PromptPreset[];
  history: HistoryRecord[];
} = {
  config: {
    daemon: { log_level: "info" },
    audio: { input_device: null, pre_roll_ms: 300, max_duration_secs: 600, level_fps: 30 },
    vad: {
      engine: "auto",
      model_path: null,
      threshold: 0.5,
      min_speech_ms: 250,
      min_silence_ms: 600,
      speech_pad_ms: 120,
      max_utterance_secs: 25,
    },
    asr: {
      default_provider: "whisper_server",
      default_model: "whisper-large-v3-turbo-q5_0",
      language: null,
      translate_to_english: false,
      segmentation: { mode: "vad_stream" },
      whisper_server: {
        host: "127.0.0.1",
        port: 8188,
        auto_start: true,
        extra_args: [],
        timeout_seconds: 120,
      },
      openai_http: { timeout_seconds: 120 },
    },
    llm: {
      endpoint: "http://127.0.0.1:8080/v1",
      model: "gemma-4-e4b",
      temperature: 0.2,
      stream: true,
      timeout_seconds: 60,
      auto_start: false,
      server_args: [],
    },
    injection: {
      default_target: "auto",
      auto_inject_on_stop: true,
      restore_clipboard: true,
      restore_delay_ms: 180,
      auto_submit: false,
    },
    hotkeys: {
      toggle_dictation: "F9",
      push_to_talk: "Alt+Space",
      quick_action: "Super+Shift+V",
      paste_last: "Super+Shift+L",
    },
    ui: {
      theme: "dark",
      hud_position: "top_center",
      show_hud_waveform: true,
      reduce_motion: false,
      start_minimized: false,
      launch_at_login: false,
      default_output_language: null,
    },
    terminal: {
      ptt_key: "space",
      tmux_target_pane: null,
      wezterm_target_pane_id: null,
      kitty_match: null,
      default_stop_action: "inject",
      copy_on_stop: false,
      restore_clipboard_on_exit: true,
      save_dir: null,
    },
  },
  models: [
    {
      id: "whisper-large-v3-turbo-q5_0",
      display_name: "Whisper Large v3 Turbo (Q5_0)",
      kind: "asr",
      engine: "whisper_server",
      description: "99-language multilingual speech recognition with fast local GPU/CPU inference.",
      languages: ["en", "zh", "ja", "ko", "es", "fr", "de"],
      size_bytes: 574_041_195,
      download_url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin",
      sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
      filename: "ggml-large-v3-turbo-q5_0.bin",
      license: "MIT",
      recommended: true,
      state: "active",
      local_path: "~/.local/share/voicelayer/models/ggml-large-v3-turbo-q5_0.bin",
    },
    {
      id: "parakeet-tdt-0.6b-v3-int8",
      display_name: "NVIDIA Parakeet TDT 0.6B v3 (INT8 ONNX)",
      kind: "asr",
      engine: "onnx_parakeet",
      description: "Ultra-fast local CPU/ONNX transcription across 25 European languages.",
      languages: ["en", "de", "fr", "es", "it"],
      size_bytes: 670_000_000,
      download_url: "https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/main/encoder-model.int8.onnx",
      sha256: "",
      filename: "parakeet-tdt-0.6b-v3-int8.onnx",
      license: "CC-BY-4.0",
      recommended: true,
      state: "available",
    },
    {
      id: "sensevoice-small-int8",
      display_name: "SenseVoice Small (INT8 ONNX)",
      kind: "asr",
      engine: "onnx_sensevoice",
      description: "High-accuracy Chinese, English, Japanese, Korean, and Cantonese ASR.",
      languages: ["zh", "en", "ja", "ko", "yue"],
      size_bytes: 238_000_000,
      download_url: "https://huggingface.co/sherpa-onnx/sense-voice/resolve/main/model.int8.onnx",
      sha256: "",
      filename: "sensevoice-small-int8.onnx",
      license: "MIT",
      recommended: true,
      state: "installed",
      local_path: "~/.local/share/voicelayer/models/sensevoice-small-int8.onnx",
    },
    {
      id: "silero-vad-v5",
      display_name: "Silero VAD v5 (ONNX)",
      kind: "vad",
      engine: "silero_onnx",
      description: "32 ms frame-level neural voice activity detector (~2 MB).",
      languages: ["multilingual"],
      size_bytes: 2_327_524,
      download_url: "https://github.com/snakers4/silero-vad/raw/master/src/silero_vad/data/silero_vad.onnx",
      sha256: "",
      filename: "silero_vad_v5.onnx",
      license: "MIT",
      recommended: true,
      state: "installed",
      local_path: "~/.local/share/voicelayer/models/silero_vad_v5.onnx",
    },
  ],
  vocabulary: [
    {
      id: "11111111-1111-4111-8111-111111111111",
      term: "VoiceLayer",
      aliases: ["voice layer", "voicelayer"],
      boost: 2.0,
      app_scope: null,
      enabled: true,
      created_at_millis: Date.now() - 86_400_000,
    },
    {
      id: "22222222-2222-4222-8222-222222222222",
      term: "AT-SPI2",
      aliases: ["at spi 2", "atspi2"],
      boost: 1.5,
      app_scope: null,
      enabled: true,
      created_at_millis: Date.now() - 43_200_000,
    },
  ],
  snippets: [
    {
      id: "33333333-3333-4333-8333-333333333333",
      trigger_phrase: "insert pr template",
      expansion: "## Summary\n- \n\n## Verification\n- cargo test --workspace",
      description: "Standard pull request checklist",
      enabled: true,
      created_at_millis: Date.now() - 36_000_000,
    },
  ],
  presets: [
    {
      id: "builtin-compose-email",
      name: "Email Draft",
      kind: "compose",
      system_prompt: "Turn spoken intent into a crisp, ready-to-send email.",
      is_builtin: true,
      created_at_millis: Date.now() - 100_000,
    },
    {
      id: "builtin-compose-prompt",
      name: "Coding Agent Prompt",
      kind: "compose",
      system_prompt: "Structure spoken technical specs into an engineering prompt.",
      is_builtin: true,
      created_at_millis: Date.now() - 100_000,
    },
    {
      id: "builtin-rewrite-polish",
      name: "Technical Polish",
      kind: "rewrite",
      system_prompt: "Improve clarity and technical precision while preserving identifiers.",
      is_builtin: true,
      created_at_millis: Date.now() - 100_000,
    },
    {
      id: "builtin-translate-faithfully",
      name: "Faithful Technical Translation",
      kind: "translate",
      system_prompt: "Translate faithfully while preserving code spans and markdown.",
      is_builtin: true,
      created_at_millis: Date.now() - 100_000,
    },
  ],
  history: [
    {
      id: "44444444-4444-4444-8444-444444444444",
      session_id: "55555555-5555-4555-8555-555555555555",
      mode: "dictation",
      provider_id: "whisper_server",
      model_id: "whisper-large-v3-turbo-q5_0",
      language: "en",
      raw_text: "voice layer v0.3 runs purely in rust with at spi 2 injection",
      final_text: "VoiceLayer v0.3 runs purely in Rust with AT-SPI2 injection.",
      target_app: "GNOME Text Editor",
      duration_ms: 2450,
      audio_path: null,
      created_at_millis: Date.now() - 120_000,
    },
    {
      id: "66666666-6666-4666-8666-666666666666",
      session_id: "77777777-7777-4777-8777-777777777777",
      mode: "rewrite",
      provider_id: "openai_llm",
      model_id: "gemma-4-e4b",
      language: "en",
      raw_text: "we should ship the rust rewrite soon because its way faster",
      final_text: "Let's ship the pure-Rust rewrite soon—it eliminates cold-start latency and cuts memory overhead.",
      target_app: "WezTerm",
      duration_ms: 820,
      audio_path: null,
      created_at_millis: Date.now() - 900_000,
    },
  ],
};

export const vlBridge = {
  async subscribeEvents(cb: EventListener): Promise<() => void> {
    if (isTauriRuntime()) {
      const { listen } = await import("@tauri-apps/api/event");
      const unlisten = await listen<DaemonEventEnvelope>("vl://event", (ev) => cb(ev.payload));
      return unlisten;
    }
    previewListeners.add(cb);
    return () => {
      previewListeners.delete(cb);
    };
  },

  async subscribeQuickActionOpened(
    cb: (ctx: FocusedAppContext | null) => void,
  ): Promise<() => void> {
    if (isTauriRuntime()) {
      const { listen } = await import("@tauri-apps/api/event");
      return listen<FocusedAppContext | null>("vl://quick-action-opened", (ev) =>
        cb(ev.payload ?? null),
      );
    }
    return () => {};
  },

  async getHealth(refresh = false): Promise<HealthResponse> {
    if (isTauriRuntime()) {
      return tauriInvoke(refresh ? "refresh_health" : "get_health");
    }
    return {
      status: "ready",
      version: "0.3.0",
      socket_path: "/run/user/1000/voicelayer/daemon.sock",
      data_dir: "~/.local/share/voicelayer",
      audio_input_available: true,
      hardware: {
        os: "linux",
        arch: "x86_64",
        cpu_cores: 16,
        accelerators: ["vulkan", "cpu"],
        recommended_asr_engine: "whisper_server",
        recommended_asr_model: "whisper-large-v3-turbo-q5_0",
      },
      host: {
        platform: "linux",
        session_type: "wayland",
        atspi_available: true,
        portal_global_shortcuts: true,
        portal_remote_desktop: true,
        macos_accessibility_granted: false,
        macos_input_monitoring_granted: false,
        clipboard_available: true,
        preferred_injection: "atspi_editable_text",
        notes: [],
      },
      providers: [
        {
          id: "whisper_server",
          kind: "asr",
          status: "ready",
          active_model: "whisper-large-v3-turbo-q5_0",
          endpoint: "http://127.0.0.1:8188",
          detail: "Managed local whisper-server reachable",
        },
        {
          id: "onnx_parakeet",
          kind: "asr",
          status: "unconfigured",
          detail: "Pull parakeet-tdt-0.6b-v3-int8 to enable",
        },
        {
          id: "openai_llm",
          kind: "llm",
          status: "ready",
          active_model: "gemma-4-e4b",
          endpoint: "http://127.0.0.1:8080/v1",
          detail: "Local OpenAI-compatible server ready",
        },
      ],
    };
  },

  async listProviders(): Promise<ProviderDescriptor[]> {
    if (isTauriRuntime()) return tauriInvoke("list_providers");
    return [
      {
        id: "whisper_server",
        display_name: "Whisper.cpp Managed Server",
        kind: "asr",
        engine: "whisper_server",
        local: true,
        available: true,
        license: "MIT",
      },
      {
        id: "onnx_parakeet",
        display_name: "Parakeet TDT ONNX",
        kind: "asr",
        engine: "onnx_parakeet",
        local: true,
        available: true,
        license: "CC-BY-4.0",
      },
      {
        id: "openai_llm",
        display_name: "OpenAI-Compatible LLM",
        kind: "llm",
        engine: "openai_http",
        local: true,
        available: true,
        license: "Apache-2.0",
      },
    ];
  },

  async listAudioDevices(): Promise<AudioDeviceInfo[]> {
    if (isTauriRuntime()) return tauriInvoke("list_audio_devices");
    return [
      { name: "PipeWire Default Microphone", is_default: true, sample_rate: 48000, channels: 1 },
      { name: "USB Studio Condenser", is_default: false, sample_rate: 48000, channels: 2 },
    ];
  },

  async getConfig(): Promise<VoiceLayerConfig> {
    if (isTauriRuntime()) return tauriInvoke("get_config");
    return structuredClone(mockState.config);
  },

  async updateConfig(config: VoiceLayerConfig): Promise<VoiceLayerConfig> {
    if (isTauriRuntime()) return tauriInvoke("update_config", { config });
    mockState.config = structuredClone(config);
    emitPreview({ created_at_millis: Date.now(), event_type: "config_updated" });
    return structuredClone(mockState.config);
  },

  async startDictation(opts: {
    segmentation: SegmentationMode;
    auto_inject: boolean;
    keep_audio?: boolean;
  }): Promise<CaptureSession> {
    if (isTauriRuntime()) {
      return tauriInvoke("start_dictation", {
        request: {
          trigger: "desktop_ui",
          segmentation: opts.segmentation,
          auto_inject: opts.auto_inject,
          keep_audio: opts.keep_audio ?? false,
          translate_to_english: false,
        },
      });
    }
    const session_id = crypto.randomUUID();
    previewActiveSession = session_id;
    emitPreview({ created_at_millis: Date.now(), event_type: "dictation_session_started", session_id });
    let tick = 0;
    if (previewTimer !== null) window.clearInterval(previewTimer);
    previewTimer = window.setInterval(() => {
      tick += 1;
      const phase = tick * 0.35;
      const bands = Array.from({ length: 8 }, (_, i) =>
        Math.min(1, Math.max(0.08, 0.25 + 0.55 * Math.abs(Math.sin(phase + i * 0.55)))),
      );
      emitPreview({
        created_at_millis: Date.now(),
        event_type: "audio_level",
        session_id,
        rms: 0.22 + 0.14 * Math.abs(Math.sin(phase)),
        peak_db: -11.4 + 4.0 * Math.sin(phase),
        bands,
        speech_active: tick % 14 < 11,
      });
      if (tick === 10) {
        emitPreview({
          created_at_millis: Date.now(),
          event_type: "transcript_delta",
          chunk: {
            session_id,
            segment_index: 0,
            text: "VoiceLayer pure-Rust streaming VAD captures speech cleanly",
            is_final: true,
            language: "en",
          },
        });
      }
    }, 80);

    return {
      session_id,
      mode: "dictation",
      state: "listening",
      trigger: "desktop_ui",
      segmentation: opts.segmentation,
      provider_id: "whisper_server",
      model_id: "whisper-large-v3-turbo-q5_0",
      created_at_millis: Date.now(),
    };
  },

  async stopDictation(sessionId: string, autoInject: boolean): Promise<DictationCaptureResult> {
    if (isTauriRuntime()) {
      return tauriInvoke("stop_dictation", {
        sessionId,
        request: { auto_inject: autoInject },
      });
    }
    if (previewTimer !== null) {
      window.clearInterval(previewTimer);
      previewTimer = null;
    }
    previewActiveSession = null;
    const text =
      "VoiceLayer pure-Rust streaming VAD captures speech cleanly and injects directly into the focused editor.";
    const rec: HistoryRecord = {
      id: crypto.randomUUID(),
      session_id: sessionId,
      mode: "dictation",
      provider_id: "whisper_server",
      model_id: "whisper-large-v3-turbo-q5_0",
      language: "en",
      raw_text: text,
      final_text: text,
      target_app: "GNOME Text Editor",
      duration_ms: 1950,
      created_at_millis: Date.now(),
    };
    mockState.history.unshift(rec);
    emitPreview({
      created_at_millis: Date.now(),
      event_type: "dictation_completed",
      session_id: sessionId,
      transcript_chars: text.length,
      text,
    });
    return {
      session: {
        session_id: sessionId,
        mode: "dictation",
        state: "completed",
        trigger: "desktop_ui",
        segmentation: { mode: "vad_stream" },
        created_at_millis: Date.now() - 2000,
        completed_at_millis: Date.now(),
      },
      transcription: {
        text,
        detected_language: "en",
        provider_id: "whisper_server",
        model_id: "whisper-large-v3-turbo-q5_0",
        duration_ms: 1950,
        notes: [],
      },
      history_id: rec.id,
      injection: autoInject
        ? {
            delivered: true,
            method: "atspi_editable_text",
            target: "auto",
            chars_injected: text.length,
            clipboard_restored: false,
            elapsed_ms: 6,
            focused_app: "GNOME Text Editor",
          }
        : null,
    };
  },

  async cancelDictation(sessionId: string): Promise<void> {
    if (isTauriRuntime()) return tauriInvoke("cancel_dictation", { sessionId });
    if (previewTimer !== null) {
      window.clearInterval(previewTimer);
      previewTimer = null;
    }
    if (previewActiveSession === sessionId) previewActiveSession = null;
    emitPreview({ created_at_millis: Date.now(), event_type: "dictation_cancelled", session_id: sessionId });
  },

  async runCompose(req: {
    spoken_prompt: string;
    archetype?: string;
    preset_id?: string;
    output_language?: string;
  }): Promise<CompositionReceipt> {
    if (isTauriRuntime()) {
      return tauriInvoke("run_compose", { request: { ...req, stream: false } });
    }
    const generated = `Subject: Follow-up on ${req.spoken_prompt.slice(0, 48)}\n\nHi team,\n\n${req.spoken_prompt.trim()}\n\nBest regards,\nVoiceLayer`;
    return {
      job_id: crypto.randomUUID(),
      preview: {
        artifact_id: crypto.randomUUID(),
        status: "ready",
        title: "Compose Draft",
        source_text: req.spoken_prompt,
        generated_text: generated,
        model: "gemma-4-e4b",
        notes: [],
      },
    };
  },

  async runRewrite(req: {
    source_text: string;
    style: string;
    instruction?: string;
    preset_id?: string;
  }): Promise<CompositionReceipt> {
    if (isTauriRuntime()) {
      return tauriInvoke("run_rewrite", { request: { ...req, stream: false } });
    }
    const generated = `[${req.style.replace("_", " ")}] ${req.source_text.trim().replace(/\s+/g, " ")}`;
    return {
      job_id: crypto.randomUUID(),
      preview: {
        artifact_id: crypto.randomUUID(),
        status: "ready",
        title: "Rewrite Preview",
        source_text: req.source_text,
        generated_text: generated,
        model: "gemma-4-e4b",
        notes: [],
      },
    };
  },

  async runTranslate(req: {
    source_text: string;
    target_language: string;
    preserve_formatting: boolean;
  }): Promise<CompositionReceipt> {
    if (isTauriRuntime()) {
      return tauriInvoke("run_translate", { request: { ...req, stream: false } });
    }
    return {
      job_id: crypto.randomUUID(),
      preview: {
        artifact_id: crypto.randomUUID(),
        status: "ready",
        title: `Translate -> ${req.target_language}`,
        source_text: req.source_text,
        generated_text: `[${req.target_language}] ${req.source_text.trim()}`,
        model: "gemma-4-e4b",
        notes: [],
      },
    };
  },

  async runSelectionAction(req: {
    instruction: string;
    source_text?: string;
    auto_inject: boolean;
  }): Promise<CompositionReceipt> {
    if (isTauriRuntime()) {
      return tauriInvoke("run_selection_action", { request: { ...req, stream: false } });
    }
    const src = req.source_text ?? "we need to refactor the daemon into rust so startup is instant";
    const generated =
      req.instruction.toLowerCase().includes("shorter")
        ? "Refactor the daemon to Rust for instant startup."
        : `Refined (${req.instruction}): ${src.charAt(0).toUpperCase()}${src.slice(1)}.`;
    return {
      job_id: crypto.randomUUID(),
      preview: {
        artifact_id: crypto.randomUUID(),
        status: "ready",
        title: "Selection Quick Action",
        source_text: src,
        generated_text: generated,
        model: "gemma-4-e4b",
        notes: [],
      },
      injection: req.auto_inject
        ? {
            delivered: true,
            method: "atspi_editable_text",
            target: "auto",
            chars_injected: generated.length,
            clipboard_restored: false,
            elapsed_ms: 4,
            focused_app: "GNOME Text Editor",
          }
        : null,
    };
  },

  async getHostContext(): Promise<FocusedAppContext> {
    if (isTauriRuntime()) return tauriInvoke("get_host_context");
    return {
      app_id: "org.gnome.TextEditor",
      app_name: "GNOME Text Editor",
      window_title: "release-notes.md",
      is_terminal: false,
      editable: true,
      selected_text: "we need to refactor the daemon into rust so startup is instant",
    };
  },

  async executeInjection(text: string, target: InjectTarget = "auto"): Promise<InjectionReceipt> {
    if (isTauriRuntime()) {
      return tauriInvoke("execute_injection", {
        request: { target, text, auto_submit: false },
      });
    }
    return {
      delivered: true,
      method: target === "clipboard_only" ? "clipboard_only" : "atspi_editable_text",
      target,
      chars_injected: text.length,
      clipboard_restored: target !== "clipboard_only",
      elapsed_ms: 5,
      focused_app: "GNOME Text Editor",
    };
  },

  async pasteLast(): Promise<InjectionReceipt> {
    if (isTauriRuntime()) return tauriInvoke("paste_last");
    const last = mockState.history[0]?.final_text ?? "";
    return this.executeInjection(last, "auto");
  },

  async listModels(): Promise<ModelSpec[]> {
    if (isTauriRuntime()) return tauriInvoke("list_models");
    return structuredClone(mockState.models);
  },

  async pullModel(modelId: string): Promise<ModelSpec> {
    if (isTauriRuntime()) return tauriInvoke("pull_model", { modelId });
    const target = mockState.models.find((m) => m.id === modelId);
    if (!target) throw new Error(`Unknown model ${modelId}`);
    target.state = "installed";
    target.local_path = `~/.local/share/voicelayer/models/${target.filename}`;
    return structuredClone(target);
  },

  async activateModel(modelId: string): Promise<ModelSpec> {
    if (isTauriRuntime()) return tauriInvoke("activate_model", { modelId });
    for (const m of mockState.models) {
      if (m.kind === "asr" && m.state === "active") m.state = "installed";
    }
    const target = mockState.models.find((m) => m.id === modelId);
    if (!target) throw new Error(`Unknown model ${modelId}`);
    target.state = "active";
    return structuredClone(target);
  },

  async deleteModel(modelId: string): Promise<void> {
    if (isTauriRuntime()) return tauriInvoke("delete_model", { modelId });
    const target = mockState.models.find((m) => m.id === modelId);
    if (target) {
      target.state = "available";
      target.local_path = null;
    }
  },

  async listVocabulary(): Promise<VocabularyEntry[]> {
    if (isTauriRuntime()) return tauriInvoke("list_vocabulary");
    return structuredClone(mockState.vocabulary);
  },

  async addVocabulary(term: string, aliases: string[], boost = 1.5): Promise<VocabularyEntry> {
    if (isTauriRuntime()) {
      return tauriInvoke("add_vocabulary", { request: { term, aliases, boost } });
    }
    const entry: VocabularyEntry = {
      id: crypto.randomUUID(),
      term,
      aliases,
      boost,
      enabled: true,
      created_at_millis: Date.now(),
    };
    mockState.vocabulary.unshift(entry);
    return entry;
  },

  async deleteVocabulary(id: string): Promise<void> {
    if (isTauriRuntime()) return tauriInvoke("delete_vocabulary", { id });
    mockState.vocabulary = mockState.vocabulary.filter((v) => v.id !== id);
  },

  async listSnippets(): Promise<Snippet[]> {
    if (isTauriRuntime()) return tauriInvoke("list_snippets");
    return structuredClone(mockState.snippets);
  },

  async addSnippet(triggerPhrase: string, expansion: string, description?: string): Promise<Snippet> {
    if (isTauriRuntime()) {
      return tauriInvoke("add_snippet", {
        request: { trigger_phrase: triggerPhrase, expansion, description },
      });
    }
    const item: Snippet = {
      id: crypto.randomUUID(),
      trigger_phrase: triggerPhrase,
      expansion,
      description,
      enabled: true,
      created_at_millis: Date.now(),
    };
    mockState.snippets.unshift(item);
    return item;
  },

  async deleteSnippet(id: string): Promise<void> {
    if (isTauriRuntime()) return tauriInvoke("delete_snippet", { id });
    mockState.snippets = mockState.snippets.filter((s) => s.id !== id);
  },

  async listPresets(): Promise<PromptPreset[]> {
    if (isTauriRuntime()) return tauriInvoke("list_presets");
    return structuredClone(mockState.presets);
  },

  async listHistory(q?: string, mode?: string): Promise<HistoryRecord[]> {
    if (isTauriRuntime()) {
      return tauriInvoke("list_history", {
        query: { q: q || null, mode: mode || null, limit: 50, offset: 0 },
      });
    }
    return mockState.history.filter((row) => {
      const matchMode = !mode || row.mode === mode;
      const needle = (q ?? "").trim().toLowerCase();
      const matchQ =
        !needle ||
        row.final_text.toLowerCase().includes(needle) ||
        row.raw_text.toLowerCase().includes(needle);
      return matchMode && matchQ;
    });
  },

  async deleteHistory(id: string): Promise<void> {
    if (isTauriRuntime()) return tauriInvoke("delete_history", { id });
    mockState.history = mockState.history.filter((h) => h.id !== id);
  },

  async hideQuickAction(): Promise<void> {
    if (isTauriRuntime()) return tauriInvoke("hide_quick_action");
  },

  async hideHud(): Promise<void> {
    if (isTauriRuntime()) return tauriInvoke("hide_hud");
  },
};
