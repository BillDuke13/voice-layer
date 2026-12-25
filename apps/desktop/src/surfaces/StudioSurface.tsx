import {
  Activity,
  BookOpen,
  Check,
  ClipboardCopy,
  Clock,
  Cpu,
  Download,
  Mic,
  Plus,
  RefreshCw,
  Send,
  Settings,
  Sliders,
  Sparkles,
  Square,
  Trash2,
} from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { Waveform } from "../components/Waveform";
import { isTauriRuntime, vlBridge } from "../lib/bridge";
import type {
  AudioDeviceInfo,
  HealthResponse,
  HistoryRecord,
  InjectTarget,
  ModelSpec,
  PromptPreset,
  SegmentationMode,
  Snippet,
  VocabularyEntry,
  VoiceLayerConfig,
} from "../types/api";

type TabId = "dictation" | "workflows" | "models" | "knowledge" | "history" | "doctor" | "settings";

const NAV_ITEMS: { id: TabId; label: string; icon: typeof Mic }[] = [
  { id: "dictation", label: "Dictation", icon: Mic },
  { id: "workflows", label: "Workflows", icon: Sparkles },
  { id: "models", label: "Models", icon: Cpu },
  { id: "knowledge", label: "Dictionary", icon: BookOpen },
  { id: "history", label: "History", icon: Clock },
  { id: "doctor", label: "Doctor", icon: Activity },
  { id: "settings", label: "Settings", icon: Settings },
];

function formatBytes(bytes: number): string {
  if (bytes >= 1_000_000_000) return `${(bytes / 1_000_000_000).toFixed(2)} GB`;
  if (bytes >= 1_000_000) return `${(bytes / 1_000_000).toFixed(0)} MB`;
  return `${(bytes / 1_000).toFixed(0)} KB`;
}

function errorMessage(err: unknown): string {
  if (err instanceof Error) return err.message;
  return String(err);
}

export function StudioSurface() {
  const [tab, setTab] = useState<TabId>("dictation");
  const [health, setHealth] = useState<HealthResponse | null>(null);
  const [devices, setDevices] = useState<AudioDeviceInfo[]>([]);
  const [config, setConfig] = useState<VoiceLayerConfig | null>(null);
  const [models, setModels] = useState<ModelSpec[]>([]);
  const [vocab, setVocab] = useState<VocabularyEntry[]>([]);
  const [snippets, setSnippets] = useState<Snippet[]>([]);
  const [presets, setPresets] = useState<PromptPreset[]>([]);
  const [history, setHistory] = useState<HistoryRecord[]>([]);
  const [toast, setToast] = useState<string | null>(null);

  // Dictation state
  const [activeSessionId, setActiveSessionId] = useState<string | null>(null);
  const activeSessionRef = useRef<string | null>(null);
  const [bands, setBands] = useState<number[]>([0.12, 0.14, 0.16, 0.18, 0.18, 0.16, 0.14, 0.12]);
  const [peakDb, setPeakDb] = useState(-60);
  const [speechActive, setSpeechActive] = useState(false);
  const [transcript, setTranscript] = useState("");
  const [segMode, setSegMode] = useState<"vad_stream" | "one_shot" | "fixed">("vad_stream");
  const [autoInject, setAutoInject] = useState(false);
  const [injectTarget, setInjectTarget] = useState<InjectTarget>("auto");

  // Workflow workbench state
  const [wfKind, setWfKind] = useState<"compose" | "rewrite" | "translate">("compose");
  const [wfArchetype, setWfArchetype] = useState("email");
  const [selectedPresetId, setSelectedPresetId] = useState<string | null>(null);
  const [wfInput, setWfInput] = useState("");
  const [wfStyle, setWfStyle] = useState("more_technical");
  const [wfLang, setWfLang] = useState("English");
  const [wfOutput, setWfOutput] = useState("");
  const [wfBusy, setWfBusy] = useState(false);

  // Knowledge forms
  const [newTerm, setNewTerm] = useState("");
  const [newAliases, setNewAliases] = useState("");
  const [newTrigger, setNewTrigger] = useState("");
  const [newExpansion, setNewExpansion] = useState("");

  // History search
  const [historyQuery, setHistoryQuery] = useState("");
  const [historyMode, setHistoryMode] = useState("");

  // Model download/mutation state
  const [pullProgress, setPullProgress] = useState<Record<string, string>>({});
  const [busyModelId, setBusyModelId] = useState<string | null>(null);

  useEffect(() => {
    activeSessionRef.current = activeSessionId;
  }, [activeSessionId]);

  const flash = useCallback((msg: string) => {
    setToast(msg);
    window.setTimeout(() => setToast((cur) => (cur === msg ? null : cur)), 3600);
  }, []);

  const hydrate = useCallback(async () => {
    try {
      const [h, d, c, m, v, s, p, hist] = await Promise.all([
        vlBridge.getHealth(false),
        vlBridge.listAudioDevices(),
        vlBridge.getConfig(),
        vlBridge.listModels(),
        vlBridge.listVocabulary(),
        vlBridge.listSnippets(),
        vlBridge.listPresets(),
        vlBridge.listHistory(),
      ]);
      setHealth(h);
      setDevices(d);
      setConfig(c);
      setModels(m);
      setVocab(v);
      setSnippets(s);
      setPresets(p);
      setHistory(hist);
    } catch (err) {
      flash(`Daemon connection error: ${errorMessage(err)}`);
    }
  }, [flash]);

  useEffect(() => {
    void hydrate();
    let disposed = false;
    let unlisten: (() => void) | undefined;
    vlBridge
      .subscribeEvents((ev) => {
        if (disposed) return;
        if (ev.event_type === "dictation_session_started") {
          activeSessionRef.current = ev.session_id;
          setActiveSessionId(ev.session_id);
        } else if (ev.event_type === "audio_level") {
          if (!activeSessionRef.current || ev.session_id === activeSessionRef.current) {
            setBands(ev.bands);
            setPeakDb(ev.peak_db);
            setSpeechActive(ev.speech_active);
          }
        } else if (ev.event_type === "transcript_delta") {
          if (!activeSessionRef.current || ev.chunk.session_id === activeSessionRef.current) {
            setTranscript((prev) => (prev ? `${prev} ${ev.chunk.text}` : ev.chunk.text));
          }
        } else if (ev.event_type === "dictation_completed") {
          setTranscript(ev.text);
          activeSessionRef.current = null;
          setActiveSessionId(null);
          setSpeechActive(false);
          void vlBridge
            .listHistory()
            .then((rows) => {
              if (!disposed) setHistory(rows);
            })
            .catch(() => {});
        } else if (ev.event_type === "dictation_cancelled") {
          activeSessionRef.current = null;
          setActiveSessionId(null);
          setSpeechActive(false);
        } else if (ev.event_type === "dictation_failed") {
          activeSessionRef.current = null;
          setActiveSessionId(null);
          setSpeechActive(false);
          flash(`Dictation failed: ${ev.detail}`);
        } else if (ev.event_type === "config_updated") {
          void vlBridge
            .getConfig()
            .then((cfg) => {
              if (!disposed) setConfig(cfg);
            })
            .catch(() => {});
        } else if (ev.event_type === "model_download_progress") {
          const pct =
            ev.total_bytes && ev.total_bytes > 0
              ? `${Math.round((ev.downloaded_bytes / ev.total_bytes) * 100)}%`
              : `${formatBytes(ev.downloaded_bytes)}`;
          setPullProgress((prev) => ({ ...prev, [ev.model_id]: `${ev.stage} (${pct})` }));
        }
      })
      .then((fn) => {
        if (disposed) {
          fn();
        } else {
          unlisten = fn;
        }
      });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [hydrate, flash]);

  useEffect(() => {
    let cancelled = false;
    const timer = window.setTimeout(() => {
      void vlBridge
        .listHistory(historyQuery, historyMode)
        .then((rows) => {
          if (!cancelled) setHistory(rows);
        })
        .catch((err) => {
          if (!cancelled) flash(`History query failed: ${errorMessage(err)}`);
        });
    }, 120);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [historyQuery, historyMode, flash]);

  const toggleRecording = async () => {
    try {
      if (activeSessionId) {
        const res = await vlBridge.stopDictation(activeSessionId, autoInject);
        setTranscript(res.transcription.text);
        activeSessionRef.current = null;
        setActiveSessionId(null);
        setSpeechActive(false);
        flash(
          res.injection?.delivered
            ? `Injected ${res.injection.chars_injected} chars via ${res.injection.method}`
            : `Captured ${res.transcription.text.length} chars`,
        );
        setHistory(await vlBridge.listHistory(historyQuery, historyMode));
      } else {
        setTranscript("");
        const segmentation: SegmentationMode =
          segMode === "fixed" ? { mode: "fixed", segment_secs: 10 } : { mode: segMode };
        const session = await vlBridge.startDictation({
          segmentation,
          auto_inject: autoInject,
        });
        activeSessionRef.current = session.session_id;
        setActiveSessionId(session.session_id);
      }
    } catch (err) {
      flash(`Dictation error: ${errorMessage(err)}`);
    }
  };

  const handleInject = async (text: string, target: InjectTarget = injectTarget) => {
    if (!text.trim()) return;
    try {
      const receipt = await vlBridge.executeInjection(text, target);
      flash(`Delivered ${receipt.chars_injected} chars via ${receipt.method}`);
    } catch (err) {
      flash(`Injection failed: ${errorMessage(err)}`);
    }
  };

  const handleRunWorkflow = async () => {
    if (!wfInput.trim()) return;
    setWfBusy(true);
    try {
      const receipt =
        wfKind === "compose"
          ? await vlBridge.runCompose({
              spoken_prompt: wfInput,
              archetype: wfArchetype,
              preset_id: selectedPresetId ?? undefined,
            })
          : wfKind === "rewrite"
            ? await vlBridge.runRewrite({
                source_text: wfInput,
                style: wfStyle,
                preset_id: selectedPresetId ?? undefined,
              })
            : await vlBridge.runTranslate({
                source_text: wfInput,
                target_language: wfLang,
                preserve_formatting: true,
              });
      setWfOutput(receipt.preview.generated_text ?? receipt.preview.notes.join("\n"));
    } catch (err) {
      flash(`Workflow failed: ${errorMessage(err)}`);
    } finally {
      setWfBusy(false);
    }
  };

  const handleSaveConfig = async () => {
    if (!config) return;
    try {
      const saved = await vlBridge.updateConfig(config);
      setConfig(saved);
      flash("Configuration saved and hot-reloaded");
    } catch (err) {
      flash(`Failed to save configuration: ${errorMessage(err)}`);
    }
  };

  return (
    <div className="flex h-full w-full overflow-hidden bg-[#0c0e11] text-slate-100">
      {/* Left navigation rail */}
      <aside className="flex w-[224px] shrink-0 flex-col border-r border-white/8 bg-[#111419] p-3">
        <div className="mb-5 flex items-center gap-2.5 px-2 pt-1">
          <div className="flex h-8 w-8 items-center justify-center rounded-lg bg-emerald-500/15 text-emerald-400">
            <Mic className="h-4 w-4" />
          </div>
          <div>
            <p className="text-sm font-semibold tracking-tight text-slate-100">VoiceLayer</p>
            <p className="text-[11px] text-slate-400">v0.3 Pure Rust</p>
          </div>
        </div>

        <nav className="flex flex-1 flex-col gap-1" aria-label="Studio navigation">
          {NAV_ITEMS.map(({ id, label, icon: Icon }) => {
            const active = tab === id;
            return (
              <button
                key={id}
                id={`nav-${id}`}
                type="button"
                onClick={() => setTab(id)}
                className={`flex items-center gap-2.5 rounded-lg px-2.5 py-2 text-left text-sm transition ${
                  active
                    ? "bg-white/10 font-medium text-white"
                    : "text-slate-400 hover:bg-white/[0.04] hover:text-slate-200"
                }`}
              >
                <Icon className={`h-4 w-4 ${active ? "text-emerald-400" : "text-slate-500"}`} />
                {label}
              </button>
            );
          })}
        </nav>

        <div className="mt-4 rounded-xl border border-white/8 bg-[#161a21] p-2.5 text-xs">
          <div className="flex items-center justify-between">
            <span className="text-slate-400">Daemon</span>
            <span className="flex items-center gap-1.5 font-medium text-emerald-400">
              <span className="h-2 w-2 rounded-full bg-emerald-400" />
              {health?.status ?? "connecting"}
            </span>
          </div>
          <p className="mt-1 truncate text-[11px] text-slate-500">
            {isTauriRuntime() ? "Tauri UDS IPC" : "Browser Preview Mode"}
          </p>
        </div>
      </aside>

      {/* Main workspace */}
      <main className="flex flex-1 flex-col overflow-y-auto px-7 py-6">
        {toast && (
          <div
            role="status"
            className="mb-4 flex items-center justify-between rounded-xl border border-emerald-500/30 bg-emerald-500/10 px-4 py-2 text-xs text-emerald-200"
          >
            <span>{toast}</span>
            <Check className="h-3.5 w-3.5 text-emerald-400" />
          </div>
        )}

        {tab === "dictation" && (
          <section className="mx-auto flex w-full max-w-4xl flex-col gap-5">
            <header className="flex items-end justify-between">
              <div>
                <h1 className="text-xl font-semibold tracking-tight">Live Dictation Studio</h1>
                <p className="mt-0.5 text-sm text-slate-400">
                  Zero-allocation capture, 32 ms streaming VAD, vocabulary biasing, and direct host injection.
                </p>
              </div>
              <button
                id="btn-paste-last"
                type="button"
                onClick={async () => {
                  try {
                    const r = await vlBridge.pasteLast();
                    flash(`Pasted last transcript (${r.chars_injected} chars via ${r.method})`);
                  } catch (err) {
                    flash(`Paste Last failed: ${errorMessage(err)}`);
                  }
                }}
                className="inline-flex items-center gap-1.5 rounded-lg border border-white/10 bg-white/5 px-3 py-1.5 text-xs font-medium text-slate-200 hover:bg-white/10"
              >
                <ClipboardCopy className="h-3.5 w-3.5" />
                Paste Last
              </button>
            </header>

            <div className="vl-panel flex flex-col gap-5 rounded-2xl p-5">
              <div className="flex flex-wrap items-center justify-between gap-4">
                <div className="flex items-center gap-4">
                  <button
                    id="btn-toggle-dictation"
                    type="button"
                    onClick={() => void toggleRecording()}
                    className={`inline-flex h-12 items-center gap-2.5 rounded-xl px-5 text-sm font-semibold transition ${
                      activeSessionId
                        ? "bg-red-500 text-white hover:bg-red-400"
                        : "bg-emerald-500 text-slate-950 hover:bg-emerald-400"
                    }`}
                  >
                    {activeSessionId ? (
                      <>
                        <Square className="h-4 w-4 fill-current" />
                        Stop Dictation
                      </>
                    ) : (
                      <>
                        <Mic className="h-4 w-4" />
                        Start Dictation
                      </>
                    )}
                  </button>

                  <Waveform bands={bands} active={Boolean(activeSessionId)} speechActive={speechActive} />

                  <div className="vl-tabular text-xs text-slate-400">
                    <p className="font-medium text-slate-200">
                      {activeSessionId ? (speechActive ? "Voice active" : "Listening") : "Standby"}
                    </p>
                    <p className="font-mono">{peakDb.toFixed(1)} dBFS</p>
                  </div>
                </div>

                <div className="flex flex-wrap items-center gap-2 text-xs">
                  <select
                    aria-label="Segmentation mode"
                    value={segMode}
                    onChange={(e) => setSegMode(e.target.value as "vad_stream" | "one_shot" | "fixed")}
                    className="rounded-lg border border-white/10 bg-[#1c222b] px-2.5 py-1.5 text-slate-200"
                  >
                    <option value="vad_stream">VAD Stream (Real-time)</option>
                    <option value="one_shot">One-Shot + Trim</option>
                    <option value="fixed">Fixed 10s Chunks</option>
                  </select>

                  <label className="flex cursor-pointer items-center gap-1.5 rounded-lg border border-white/10 bg-[#1c222b] px-2.5 py-1.5 text-slate-300">
                    <input
                      type="checkbox"
                      checked={autoInject}
                      onChange={(e) => setAutoInject(e.target.checked)}
                      className="accent-emerald-500"
                    />
                    Auto-inject on stop
                  </label>
                </div>
              </div>

              <textarea
                id="dictation-transcript-box"
                value={transcript}
                onChange={(e) => setTranscript(e.target.value)}
                rows={7}
                placeholder="Start dictation or press your global shortcut (F9 / Alt+Space). Spoken text appears here in real time..."
                className="w-full rounded-xl border border-white/8 bg-[#0e1116] p-4 text-sm leading-relaxed text-slate-100 placeholder:text-slate-500 focus:border-emerald-500/40 focus:outline-none"
              />

              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="flex items-center gap-2 text-xs text-slate-400">
                  <span>Target:</span>
                  <select
                    aria-label="Injection target"
                    value={injectTarget}
                    onChange={(e) => setInjectTarget(e.target.value as InjectTarget)}
                    className="rounded-lg border border-white/10 bg-[#1c222b] px-2.5 py-1 text-slate-200"
                  >
                    <option value="auto">Auto (AT-SPI2 / Portal / AX)</option>
                    <option value="gui_accessible">GUI Accessible</option>
                    <option value="gui_clipboard">Clipboard + Paste</option>
                    <option value="terminal_bracketed_paste">Terminal Bracketed Paste</option>
                    <option value="terminal_tmux">tmux Pane</option>
                    <option value="terminal_wezterm">WezTerm Pane</option>
                    <option value="terminal_kitty_remote">Kitty Remote</option>
                    <option value="clipboard_only">Clipboard Only</option>
                  </select>
                </div>

                <div className="flex items-center gap-2">
                  <button
                    type="button"
                    disabled={!transcript.trim()}
                    onClick={() => void handleInject(transcript, "clipboard_only")}
                    className="inline-flex items-center gap-1.5 rounded-lg border border-white/10 bg-white/5 px-3 py-1.5 text-xs font-medium text-slate-200 hover:bg-white/10 disabled:opacity-40"
                  >
                    <ClipboardCopy className="h-3.5 w-3.5" />
                    Copy
                  </button>
                  <button
                    id="btn-inject-transcript"
                    type="button"
                    disabled={!transcript.trim()}
                    onClick={() => void handleInject(transcript)}
                    className="inline-flex items-center gap-1.5 rounded-lg bg-emerald-500 px-3.5 py-1.5 text-xs font-semibold text-slate-950 hover:bg-emerald-400 disabled:opacity-40"
                  >
                    <Send className="h-3.5 w-3.5" />
                    Inject Text
                  </button>
                </div>
              </div>
            </div>

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
              <div className="vl-panel rounded-xl p-3.5">
                <p className="text-[11px] uppercase tracking-wider text-slate-500">Toggle Dictation</p>
                <p className="mt-1 font-mono text-sm text-slate-200">
                  {config?.hotkeys.toggle_dictation ?? "F9"}
                </p>
              </div>
              <div className="vl-panel rounded-xl p-3.5">
                <p className="text-[11px] uppercase tracking-wider text-slate-500">Hold Push-to-Talk</p>
                <p className="mt-1 font-mono text-sm text-slate-200">
                  {config?.hotkeys.push_to_talk ?? "Alt+Space"}
                </p>
              </div>
              <div className="vl-panel rounded-xl p-3.5">
                <p className="text-[11px] uppercase tracking-wider text-slate-500">Selection Quick Action</p>
                <p className="mt-1 font-mono text-sm text-slate-200">
                  {config?.hotkeys.quick_action ?? "Super+Shift+V"}
                </p>
              </div>
            </div>
          </section>
        )}

        {tab === "workflows" && (
          <section className="mx-auto flex w-full max-w-4xl flex-col gap-5">
            <header>
              <h1 className="text-xl font-semibold tracking-tight">Composition & Rewrite Workflows</h1>
              <p className="mt-0.5 text-sm text-slate-400">
                Draft structured documents, polish tone, or translate using your local or cloud OpenAI-compatible LLM.
              </p>
            </header>

            <div className="flex gap-2">
              {(["compose", "rewrite", "translate"] as const).map((kind) => (
                <button
                  key={kind}
                  type="button"
                  onClick={() => {
                    setWfKind(kind);
                    setSelectedPresetId(null);
                  }}
                  className={`rounded-lg px-3.5 py-1.5 text-xs font-medium capitalize transition ${
                    wfKind === kind
                      ? "bg-emerald-500 text-slate-950"
                      : "border border-white/10 bg-white/5 text-slate-300 hover:bg-white/10"
                  }`}
                >
                  {kind}
                </button>
              ))}
            </div>

            <div className="vl-panel flex flex-col gap-4 rounded-2xl p-5">
              <div className="flex flex-wrap items-center gap-2">
                {presets
                  .filter((p) => p.kind === wfKind)
                  .map((p) => {
                    const active = selectedPresetId === p.id;
                    return (
                      <button
                        key={p.id}
                        type="button"
                        onClick={() => setSelectedPresetId(active ? null : p.id)}
                        className={`rounded-md border px-2.5 py-1 text-[11px] transition ${
                          active
                            ? "border-emerald-400/60 bg-emerald-500/20 text-emerald-200"
                            : "border-white/10 bg-white/[0.04] text-slate-300 hover:bg-white/10"
                        }`}
                      >
                        {p.name}
                      </button>
                    );
                  })}
                {wfKind === "compose" && (
                  <select
                    aria-label="Compose archetype"
                    value={wfArchetype}
                    onChange={(e) => setWfArchetype(e.target.value)}
                    className="ml-auto rounded-lg border border-white/10 bg-[#1c222b] px-2.5 py-1 text-xs text-slate-200"
                  >
                    <option value="email">Email</option>
                    <option value="issue">GitHub Issue</option>
                    <option value="pull_request_description">PR Description</option>
                    <option value="daily_report">Daily Standup</option>
                    <option value="prompt">Coding Prompt</option>
                    <option value="technical_summary">Technical Summary</option>
                    <option value="cover_letter">Cover Letter</option>
                    <option value="custom">Custom</option>
                  </select>
                )}
                {wfKind === "rewrite" && (
                  <select
                    aria-label="Rewrite style"
                    value={wfStyle}
                    onChange={(e) => setWfStyle(e.target.value)}
                    className="ml-auto rounded-lg border border-white/10 bg-[#1c222b] px-2.5 py-1 text-xs text-slate-200"
                  >
                    <option value="more_technical">More Technical</option>
                    <option value="shorter">Shorter</option>
                    <option value="more_formal">More Formal</option>
                    <option value="politer">Politer</option>
                    <option value="fix_grammar">Fix Grammar</option>
                  </select>
                )}
                {wfKind === "translate" && (
                  <input
                    type="text"
                    aria-label="Target language"
                    value={wfLang}
                    onChange={(e) => setWfLang(e.target.value)}
                    placeholder="Target language"
                    className="ml-auto rounded-lg border border-white/10 bg-[#1c222b] px-2.5 py-1 text-xs text-slate-200"
                  />
                )}
              </div>

              <textarea
                id="wf-input-box"
                value={wfInput}
                onChange={(e) => setWfInput(e.target.value)}
                rows={4}
                placeholder="Paste source text or spoken notes..."
                className="w-full rounded-xl border border-white/8 bg-[#0e1116] p-3.5 text-sm text-slate-100 placeholder:text-slate-500 focus:outline-none"
              />

              <div className="flex justify-end">
                <button
                  id="btn-run-workflow"
                  type="button"
                  disabled={wfBusy || !wfInput.trim()}
                  onClick={() => void handleRunWorkflow()}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-emerald-500 px-4 py-2 text-xs font-semibold text-slate-950 hover:bg-emerald-400 disabled:opacity-40"
                >
                  <Sparkles className="h-3.5 w-3.5" />
                  {wfBusy ? "Generating..." : `Run ${wfKind}`}
                </button>
              </div>

              {wfOutput && (
                <div className="rounded-xl border border-white/10 bg-[#0e1116] p-4">
                  <div className="mb-2 flex items-center justify-between">
                    <span className="text-[11px] font-medium uppercase tracking-wider text-emerald-400">
                      Preview Artifact
                    </span>
                    <button
                      type="button"
                      onClick={() => void handleInject(wfOutput)}
                      className="inline-flex items-center gap-1 rounded-md bg-white/10 px-2.5 py-1 text-[11px] text-slate-100 hover:bg-white/15"
                    >
                      <Send className="h-3 w-3" />
                      Inject
                    </button>
                  </div>
                  <pre className="whitespace-pre-wrap font-sans text-sm leading-relaxed text-slate-100">
                    {wfOutput}
                  </pre>
                </div>
              )}
            </div>
          </section>
        )}

        {tab === "models" && (
          <section className="mx-auto flex w-full max-w-4xl flex-col gap-5">
            <header className="flex items-end justify-between">
              <div>
                <h1 className="text-xl font-semibold tracking-tight">Local Model Manager</h1>
                <p className="mt-0.5 text-sm text-slate-400">
                  Local ASR and neural VAD weights with SHA-256 checksum recording (and digest verification when pinned), running without Python.
                </p>
              </div>
              {health && (
                <div className="vl-tabular rounded-lg border border-white/10 bg-white/[0.04] px-3 py-1.5 text-xs text-slate-300">
                  {health.hardware.cpu_cores} cores · {health.hardware.accelerators.join(" / ")}
                </div>
              )}
            </header>

            <div className="flex flex-col gap-3">
              {models.map((m) => (
                <div key={m.id} className="vl-panel flex flex-wrap items-center justify-between gap-4 rounded-xl p-4">
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <h2 className="text-sm font-semibold text-slate-100">{m.display_name}</h2>
                      <span className="rounded bg-white/8 px-2 py-0.5 font-mono text-[11px] text-slate-300">
                        {m.engine}
                      </span>
                      <span className="rounded bg-white/5 px-2 py-0.5 text-[11px] text-slate-400">
                        {m.license}
                      </span>
                      {m.state === "active" && (
                        <span className="rounded bg-emerald-500/20 px-2 py-0.5 text-[11px] font-medium text-emerald-300">
                          Active
                        </span>
                      )}
                    </div>
                    <p className="mt-1 text-xs text-slate-400">{m.description}</p>
                    <p className="vl-tabular mt-1.5 font-mono text-[11px] text-slate-500">
                      {formatBytes(m.size_bytes)} · {m.languages.slice(0, 6).join(", ")}
                      {pullProgress[m.id] ? ` · ${pullProgress[m.id]}` : ""}
                    </p>
                  </div>

                  <div className="flex items-center gap-2">
                    {m.state === "available" && (
                      <button
                        type="button"
                        disabled={busyModelId === m.id}
                        onClick={async () => {
                          setBusyModelId(m.id);
                          try {
                            await vlBridge.pullModel(m.id);
                            setModels(await vlBridge.listModels());
                            flash(`Downloaded ${m.id}`);
                          } catch (err) {
                            flash(`Download failed: ${errorMessage(err)}`);
                          } finally {
                            setBusyModelId((cur) => (cur === m.id ? null : cur));
                          }
                        }}
                        className="inline-flex items-center gap-1.5 rounded-lg bg-emerald-500 px-3 py-1.5 text-xs font-semibold text-slate-950 hover:bg-emerald-400 disabled:opacity-50"
                      >
                        <Download className="h-3.5 w-3.5" />
                        {busyModelId === m.id ? "Downloading..." : "Download"}
                      </button>
                    )}
                    {m.state === "installed" && (
                      <>
                        <button
                          type="button"
                          disabled={busyModelId === m.id}
                          onClick={async () => {
                            setBusyModelId(m.id);
                            try {
                              await vlBridge.activateModel(m.id);
                              setModels(await vlBridge.listModels());
                              flash(`Activated ${m.id}`);
                            } catch (err) {
                              flash(`Activation failed: ${errorMessage(err)}`);
                            } finally {
                              setBusyModelId((cur) => (cur === m.id ? null : cur));
                            }
                          }}
                          className="rounded-lg bg-white/10 px-3 py-1.5 text-xs font-medium text-white hover:bg-white/15 disabled:opacity-50"
                        >
                          Activate
                        </button>
                        <button
                          type="button"
                          disabled={busyModelId === m.id}
                          onClick={async () => {
                            setBusyModelId(m.id);
                            try {
                              await vlBridge.deleteModel(m.id);
                              setModels(await vlBridge.listModels());
                              flash(`Removed ${m.id}`);
                            } catch (err) {
                              flash(`Removal failed: ${errorMessage(err)}`);
                            } finally {
                              setBusyModelId((cur) => (cur === m.id ? null : cur));
                            }
                          }}
                          className="rounded-lg p-1.5 text-slate-400 hover:bg-white/10 hover:text-red-400 disabled:opacity-50"
                          title="Remove model"
                          aria-label={`Remove model ${m.display_name}`}
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      </>
                    )}
                  </div>
                </div>
              ))}
            </div>
          </section>
        )}

        {tab === "knowledge" && (
          <section className="mx-auto flex w-full max-w-4xl flex-col gap-6">
            <header>
              <h1 className="text-xl font-semibold tracking-tight">Personal Vocabulary & Snippets</h1>
              <p className="mt-0.5 text-sm text-slate-400">
                Custom jargon biases ASR prompts and normalizes casing; spoken triggers expand automatically.
              </p>
            </header>

            <div className="grid grid-cols-1 gap-5 lg:grid-cols-2">
              <div className="vl-panel flex flex-col gap-3 rounded-2xl p-4">
                <h2 className="text-sm font-semibold">Vocabulary Terms</h2>
                <form
                  className="flex flex-col gap-2"
                  onSubmit={async (e) => {
                    e.preventDefault();
                    if (!newTerm.trim()) return;
                    const aliases = newAliases
                      .split(",")
                      .map((a) => a.trim())
                      .filter(Boolean);
                    try {
                      await vlBridge.addVocabulary(newTerm.trim(), aliases);
                      setNewTerm("");
                      setNewAliases("");
                      setVocab(await vlBridge.listVocabulary());
                    } catch (err) {
                      flash(`Failed to add term: ${errorMessage(err)}`);
                    }
                  }}
                >
                  <input
                    value={newTerm}
                    onChange={(e) => setNewTerm(e.target.value)}
                    placeholder="Canonical term (e.g. Kubernetes)"
                    className="rounded-lg border border-white/10 bg-[#0e1116] px-3 py-1.5 text-xs text-slate-100"
                  />
                  <div className="flex gap-2">
                    <input
                      value={newAliases}
                      onChange={(e) => setNewAliases(e.target.value)}
                      placeholder="Aliases (comma-separated)"
                      className="flex-1 rounded-lg border border-white/10 bg-[#0e1116] px-3 py-1.5 text-xs text-slate-100"
                    />
                    <button
                      type="submit"
                      className="inline-flex items-center gap-1 rounded-lg bg-emerald-500 px-3 py-1.5 text-xs font-semibold text-slate-950"
                    >
                      <Plus className="h-3.5 w-3.5" />
                      Add
                    </button>
                  </div>
                </form>

                <ul className="flex flex-col gap-2">
                  {vocab.map((v) => (
                    <li
                      key={v.id}
                      className="flex items-center justify-between rounded-lg border border-white/8 bg-[#0e1116] px-3 py-2 text-xs"
                    >
                      <div>
                        <p className="font-medium text-slate-100">{v.term}</p>
                        {v.aliases.length > 0 && (
                          <p className="text-[11px] text-slate-500">{v.aliases.join(", ")}</p>
                        )}
                      </div>
                      <button
                        type="button"
                        aria-label={`Delete vocabulary term ${v.term}`}
                        onClick={async () => {
                          try {
                            await vlBridge.deleteVocabulary(v.id);
                            setVocab(await vlBridge.listVocabulary());
                          } catch (err) {
                            flash(`Failed to delete term: ${errorMessage(err)}`);
                          }
                        }}
                        className="text-slate-500 hover:text-red-400"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </button>
                    </li>
                  ))}
                </ul>
              </div>

              <div className="vl-panel flex flex-col gap-3 rounded-2xl p-4">
                <h2 className="text-sm font-semibold">Spoken Snippets</h2>
                <form
                  className="flex flex-col gap-2"
                  onSubmit={async (e) => {
                    e.preventDefault();
                    if (!newTrigger.trim() || !newExpansion.trim()) return;
                    try {
                      await vlBridge.addSnippet(newTrigger.trim(), newExpansion);
                      setNewTrigger("");
                      setNewExpansion("");
                      setSnippets(await vlBridge.listSnippets());
                    } catch (err) {
                      flash(`Failed to add snippet: ${errorMessage(err)}`);
                    }
                  }}
                >
                  <input
                    value={newTrigger}
                    onChange={(e) => setNewTrigger(e.target.value)}
                    placeholder="Spoken trigger phrase (e.g. my calendar link)"
                    className="rounded-lg border border-white/10 bg-[#0e1116] px-3 py-1.5 text-xs text-slate-100"
                  />
                  <textarea
                    value={newExpansion}
                    onChange={(e) => setNewExpansion(e.target.value)}
                    rows={2}
                    placeholder="Expanded text..."
                    className="rounded-lg border border-white/10 bg-[#0e1116] px-3 py-1.5 text-xs text-slate-100"
                  />
                  <button
                    type="submit"
                    className="inline-flex items-center justify-center gap-1 rounded-lg bg-emerald-500 px-3 py-1.5 text-xs font-semibold text-slate-950"
                  >
                    <Plus className="h-3.5 w-3.5" />
                    Add Snippet
                  </button>
                </form>

                <ul className="flex flex-col gap-2">
                  {snippets.map((s) => (
                    <li
                      key={s.id}
                      className="flex items-start justify-between gap-2 rounded-lg border border-white/8 bg-[#0e1116] px-3 py-2 text-xs"
                    >
                      <div className="min-w-0">
                        <p className="font-mono text-emerald-400">&ldquo;{s.trigger_phrase}&rdquo;</p>
                        <p className="mt-0.5 whitespace-pre-wrap text-[11px] text-slate-300">
                          {s.expansion}
                        </p>
                      </div>
                      <button
                        type="button"
                        aria-label={`Delete snippet ${s.trigger_phrase}`}
                        onClick={async () => {
                          try {
                            await vlBridge.deleteSnippet(s.id);
                            setSnippets(await vlBridge.listSnippets());
                          } catch (err) {
                            flash(`Failed to delete snippet: ${errorMessage(err)}`);
                          }
                        }}
                        className="text-slate-500 hover:text-red-400"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </button>
                    </li>
                  ))}
                </ul>
              </div>
            </div>
          </section>
        )}

        {tab === "history" && (
          <section className="mx-auto flex w-full max-w-4xl flex-col gap-5">
            <header>
              <h1 className="text-xl font-semibold tracking-tight">Transcript & Workflow History</h1>
              <p className="mt-0.5 text-sm text-slate-400">
                Indexed locally in owner-only SQLite + FTS5 for instant recall and re-injection.
              </p>
            </header>

            <div className="flex flex-wrap gap-2">
              <input
                id="history-search-input"
                type="search"
                value={historyQuery}
                onChange={(e) => setHistoryQuery(e.target.value)}
                placeholder="Search history (FTS5 full-text)..."
                className="flex-1 rounded-xl border border-white/10 bg-[#161a21] px-3.5 py-2 text-sm text-slate-100 placeholder:text-slate-500 focus:outline-none"
              />
              {["", "dictation", "compose", "rewrite", "translate"].map((mode) => (
                <button
                  key={mode || "all"}
                  type="button"
                  onClick={() => setHistoryMode(mode)}
                  className={`rounded-lg px-3 py-1.5 text-xs capitalize ${
                    historyMode === mode
                      ? "bg-white/15 font-medium text-white"
                      : "border border-white/10 text-slate-400 hover:bg-white/5"
                  }`}
                >
                  {mode || "All"}
                </button>
              ))}
            </div>

            <div className="flex flex-col gap-2.5">
              {history.map((row) => (
                <article key={row.id} className="vl-panel rounded-xl p-4">
                  <div className="mb-2 flex items-center justify-between text-[11px] text-slate-400">
                    <div className="flex items-center gap-2">
                      <span className="rounded bg-white/8 px-2 py-0.5 font-mono uppercase text-slate-300">
                        {row.mode}
                      </span>
                      {row.target_app && <span>{row.target_app}</span>}
                      {row.model_id && <span className="font-mono text-slate-500">{row.model_id}</span>}
                    </div>
                    <div className="flex items-center gap-2">
                      <button
                        type="button"
                        onClick={() => void handleInject(row.final_text)}
                        className="rounded bg-white/8 px-2 py-0.5 text-slate-200 hover:bg-white/15"
                      >
                        Re-inject
                      </button>
                      <button
                        type="button"
                        aria-label={`Delete history item ${row.id}`}
                        onClick={async () => {
                          try {
                            await vlBridge.deleteHistory(row.id);
                            setHistory(await vlBridge.listHistory(historyQuery, historyMode));
                          } catch (err) {
                            flash(`Failed to delete history: ${errorMessage(err)}`);
                          }
                        }}
                        className="text-slate-500 hover:text-red-400"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </button>
                    </div>
                  </div>
                  <p className="text-sm leading-relaxed text-slate-100">{row.final_text}</p>
                </article>
              ))}
            </div>
          </section>
        )}

        {tab === "doctor" && health && (
          <section className="mx-auto flex w-full max-w-4xl flex-col gap-5">
            <header className="flex items-end justify-between">
              <div>
                <h1 className="text-xl font-semibold tracking-tight">System Doctor & Permissions</h1>
                <p className="mt-0.5 text-sm text-slate-400">
                  Live probe of OS desktop portals, accessibility bridges, audio capture devices, and inference providers.
                </p>
              </div>
              <button
                type="button"
                onClick={async () => {
                  try {
                    setHealth(await vlBridge.getHealth(true));
                    setDevices(await vlBridge.listAudioDevices());
                    flash("Refreshed system probe");
                  } catch (err) {
                    flash(`Refresh probe failed: ${errorMessage(err)}`);
                  }
                }}
                className="inline-flex items-center gap-1.5 rounded-lg border border-white/10 bg-white/5 px-3 py-1.5 text-xs text-slate-200 hover:bg-white/10"
              >
                <RefreshCw className="h-3.5 w-3.5" />
                Refresh Probe
              </button>
            </header>

            <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
              <div className="vl-panel rounded-xl p-4 text-xs">
                <h2 className="mb-3 text-sm font-semibold">Host Integration ({health.host.platform})</h2>
                <dl className="space-y-2">
                  <div className="flex justify-between">
                    <dt className="text-slate-400">Session</dt>
                    <dd className="font-mono text-slate-200">{health.host.session_type}</dd>
                  </div>
                  <div className="flex justify-between">
                    <dt className="text-slate-400">Preferred channel</dt>
                    <dd className="font-mono text-emerald-400">{health.host.preferred_injection}</dd>
                  </div>
                  <div className="flex justify-between">
                    <dt className="text-slate-400">AT-SPI2 Accessibility</dt>
                    <dd>{health.host.atspi_available ? "Available" : "Off"}</dd>
                  </div>
                  <div className="flex justify-between">
                    <dt className="text-slate-400">XDG GlobalShortcuts</dt>
                    <dd>{health.host.portal_global_shortcuts ? "Available" : "Unavailable"}</dd>
                  </div>
                  <div className="flex justify-between">
                    <dt className="text-slate-400">XDG RemoteDesktop</dt>
                    <dd>{health.host.portal_remote_desktop ? "Available" : "Unavailable"}</dd>
                  </div>
                </dl>
              </div>

              <div className="vl-panel rounded-xl p-4 text-xs">
                <h2 className="mb-3 text-sm font-semibold">Audio Input Devices</h2>
                <ul className="space-y-2">
                  {devices.map((d) => (
                    <li key={d.name} className="flex items-center justify-between rounded-lg bg-[#0e1116] px-3 py-2">
                      <span className="font-medium text-slate-200">
                        {d.name} {d.is_default ? "(Default)" : ""}
                      </span>
                      <span className="vl-tabular font-mono text-slate-400">
                        {d.sample_rate ?? "?"} Hz · {d.channels ?? "?"}ch
                      </span>
                    </li>
                  ))}
                </ul>
              </div>
            </div>

            <div className="vl-panel rounded-xl p-4 text-xs">
              <h2 className="mb-3 text-sm font-semibold">Inference Providers</h2>
              <div className="space-y-2">
                {health.providers.map((p) => (
                  <div key={p.id} className="flex items-center justify-between rounded-lg bg-[#0e1116] px-3 py-2">
                    <div>
                      <span className="font-mono font-medium text-slate-200">{p.id}</span>
                      <span className="ml-2 text-slate-500">{p.detail ?? p.endpoint ?? ""}</span>
                    </div>
                    <span
                      className={`rounded px-2 py-0.5 font-mono text-[11px] uppercase ${
                        p.status === "ready"
                          ? "bg-emerald-500/20 text-emerald-300"
                          : "bg-white/10 text-slate-400"
                      }`}
                    >
                      {p.status}
                    </span>
                  </div>
                ))}
              </div>
            </div>
          </section>
        )}

        {tab === "settings" && config && (
          <section className="mx-auto flex w-full max-w-4xl flex-col gap-5">
            <header className="flex items-end justify-between">
              <div>
                <h1 className="text-xl font-semibold tracking-tight">Unified Configuration</h1>
                <p className="mt-0.5 text-sm text-slate-400">
                  Backed by a single <code className="text-slate-300">config.toml</code> hot-reloaded across daemon, CLI, and desktop.
                </p>
              </div>
              <button
                id="btn-save-settings"
                type="button"
                onClick={() => void handleSaveConfig()}
                className="inline-flex items-center gap-1.5 rounded-lg bg-emerald-500 px-4 py-2 text-xs font-semibold text-slate-950 hover:bg-emerald-400"
              >
                <Sliders className="h-3.5 w-3.5" />
                Save & Hot-Reload
              </button>
            </header>

            <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
              <div className="vl-panel flex flex-col gap-3 rounded-xl p-4 text-xs">
                <h2 className="text-sm font-semibold">ASR & VAD</h2>
                <label className="flex flex-col gap-1">
                  <span className="text-slate-400">Default ASR Provider</span>
                  <select
                    value={config.asr.default_provider}
                    onChange={(e) =>
                      setConfig({
                        ...config,
                        asr: { ...config.asr, default_provider: e.target.value },
                      })
                    }
                    className="rounded-lg border border-white/10 bg-[#0e1116] px-3 py-1.5 text-slate-100"
                  >
                    <option value="whisper_server">whisper_server (Managed Local)</option>
                    <option value="whisper_native">whisper_native (In-Process Feature)</option>
                    <option value="openai_http">openai_http (External / Cloud)</option>
                  </select>
                </label>
                <label className="flex flex-col gap-1">
                  <span className="text-slate-400">Whisper Server Port</span>
                  <input
                    type="number"
                    value={config.asr.whisper_server.port}
                    onChange={(e) =>
                      setConfig({
                        ...config,
                        asr: {
                          ...config.asr,
                          whisper_server: {
                            ...config.asr.whisper_server,
                            port: Number(e.target.value) || 8188,
                          },
                        },
                      })
                    }
                    className="rounded-lg border border-white/10 bg-[#0e1116] px-3 py-1.5 font-mono text-slate-100"
                  />
                </label>
              </div>

              <div className="vl-panel flex flex-col gap-3 rounded-xl p-4 text-xs">
                <h2 className="text-sm font-semibold">LLM Endpoint (Optional)</h2>
                <label className="flex flex-col gap-1">
                  <span className="text-slate-400">OpenAI-Compatible Base URL</span>
                  <input
                    type="url"
                    value={config.llm.endpoint ?? ""}
                    onChange={(e) =>
                      setConfig({
                        ...config,
                        llm: { ...config.llm, endpoint: e.target.value || null },
                      })
                    }
                    placeholder="http://127.0.0.1:8080/v1"
                    className="rounded-lg border border-white/10 bg-[#0e1116] px-3 py-1.5 font-mono text-slate-100"
                  />
                </label>
                <label className="flex flex-col gap-1">
                  <span className="text-slate-400">Model ID</span>
                  <input
                    type="text"
                    value={config.llm.model ?? ""}
                    onChange={(e) =>
                      setConfig({
                        ...config,
                        llm: { ...config.llm, model: e.target.value || null },
                      })
                    }
                    placeholder="gemma-4-e4b"
                    className="rounded-lg border border-white/10 bg-[#0e1116] px-3 py-1.5 font-mono text-slate-100"
                  />
                </label>
              </div>

              <div className="vl-panel flex flex-col gap-3 rounded-xl p-4 text-xs">
                <h2 className="text-sm font-semibold">Global Hotkeys</h2>
                <label className="flex flex-col gap-1">
                  <span className="text-slate-400">Toggle Dictation</span>
                  <input
                    value={config.hotkeys.toggle_dictation}
                    onChange={(e) =>
                      setConfig({
                        ...config,
                        hotkeys: { ...config.hotkeys, toggle_dictation: e.target.value },
                      })
                    }
                    className="rounded-lg border border-white/10 bg-[#0e1116] px-3 py-1.5 font-mono text-slate-100"
                  />
                </label>
                <label className="flex flex-col gap-1">
                  <span className="text-slate-400">Hold Push-to-Talk</span>
                  <input
                    value={config.hotkeys.push_to_talk}
                    onChange={(e) =>
                      setConfig({
                        ...config,
                        hotkeys: { ...config.hotkeys, push_to_talk: e.target.value },
                      })
                    }
                    className="rounded-lg border border-white/10 bg-[#0e1116] px-3 py-1.5 font-mono text-slate-100"
                  />
                </label>
              </div>

              <div className="vl-panel flex flex-col gap-3 rounded-xl p-4 text-xs">
                <h2 className="text-sm font-semibold">Injection Safety</h2>
                <label className="flex items-center gap-2 text-slate-300">
                  <input
                    type="checkbox"
                    checked={config.injection.restore_clipboard}
                    onChange={(e) =>
                      setConfig({
                        ...config,
                        injection: { ...config.injection, restore_clipboard: e.target.checked },
                      })
                    }
                    className="accent-emerald-500"
                  />
                  Restore previous clipboard after synthetic paste
                </label>
                <label className="flex items-center gap-2 text-slate-300">
                  <input
                    type="checkbox"
                    checked={config.injection.auto_submit}
                    onChange={(e) =>
                      setConfig({
                        ...config,
                        injection: { ...config.injection, auto_submit: e.target.checked },
                      })
                    }
                    className="accent-emerald-500"
                  />
                  Auto-submit terminal commands (not recommended)
                </label>
              </div>
            </div>
          </section>
        )}
      </main>
    </div>
  );
}
