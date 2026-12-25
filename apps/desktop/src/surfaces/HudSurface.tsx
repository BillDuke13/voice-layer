import { Square, X } from "lucide-react";
import { useEffect, useState } from "react";
import { Waveform } from "../components/Waveform";
import { vlBridge } from "../lib/bridge";

export function HudSurface() {
  const [sessionId, setSessionId] = useState<string | null>(null);
  const [bands, setBands] = useState<number[]>([0.16, 0.28, 0.42, 0.56, 0.48, 0.36, 0.24, 0.18]);
  const [speechActive, setSpeechActive] = useState(true);
  const [partial, setPartial] = useState("Listening for speech...");

  useEffect(() => {
    document.body.classList.add("vl-transparent");
    let unlisten: (() => void) | undefined;
    vlBridge.subscribeEvents((ev) => {
      if (ev.event_type === "dictation_session_started") {
        setSessionId(ev.session_id);
        setPartial("Listening...");
      } else if (ev.event_type === "audio_level") {
        setBands(ev.bands);
        setSpeechActive(ev.speech_active);
      } else if (ev.event_type === "transcript_delta") {
        setPartial(ev.chunk.text);
      } else if (ev.event_type === "dictation_completed" || ev.event_type === "dictation_cancelled") {
        setSessionId(null);
      }
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      document.body.classList.remove("vl-transparent");
      unlisten?.();
    };
  }, []);

  const handleStop = async () => {
    if (sessionId) {
      await vlBridge.stopDictation(sessionId, true);
    }
    await vlBridge.hideHud();
  };

  const handleCancel = async () => {
    if (sessionId) {
      await vlBridge.cancelDictation(sessionId);
    }
    await vlBridge.hideHud();
  };

  return (
    <main className="flex h-full w-full items-center justify-center p-2">
      <div
        id="vl-hud-capsule"
        data-tauri-drag-region
        className="flex h-[64px] w-full max-w-[368px] items-center gap-3 rounded-full border border-white/15 bg-[#12161c]/95 px-4 shadow-2xl backdrop-blur-xl"
      >
        <div className="flex items-center gap-2">
          <span
            className={`h-2.5 w-2.5 rounded-full ${
              speechActive ? "bg-emerald-400" : "bg-red-400"
            }`}
          />
          <Waveform bands={bands} active={true} speechActive={speechActive} compact={true} />
        </div>

        <div className="min-w-0 flex-1">
          <p className="truncate text-[13px] font-medium text-slate-100">{partial}</p>
          <p className="text-[11px] text-slate-400">
            {speechActive ? "Speech detected" : "Silence / VAD ready"}
          </p>
        </div>

        <div className="flex items-center gap-1.5">
          <button
            id="hud-stop-btn"
            type="button"
            onClick={handleStop}
            title="Stop & inject"
            className="flex h-8 w-8 items-center justify-center rounded-full bg-emerald-500/20 text-emerald-300 transition hover:bg-emerald-500/30"
          >
            <Square className="h-3.5 w-3.5 fill-current" />
          </button>
          <button
            id="hud-cancel-btn"
            type="button"
            onClick={handleCancel}
            title="Cancel dictation"
            className="flex h-8 w-8 items-center justify-center rounded-full bg-white/5 text-slate-300 transition hover:bg-white/10"
          >
            <X className="h-4 w-4" />
          </button>
        </div>
      </div>
    </main>
  );
}
