import { ArrowRight, Check, CornerDownLeft, Sparkles, X } from "lucide-react";
import { useEffect, useState } from "react";
import { isTauriRuntime, vlBridge } from "../lib/bridge";
import type { FocusedAppContext } from "../types/api";

const QUICK_CHIPS = [
  { label: "Fix Grammar", instruction: "Fix grammar and punctuation while preserving tone" },
  { label: "Shorter", instruction: "Make this significantly shorter and more direct" },
  { label: "More Technical", instruction: "Rewrite in crisp engineering terminology" },
  { label: "More Formal", instruction: "Rewrite in a polite, formal executive tone" },
  { label: "Translate -> EN", instruction: "Translate faithfully into natural English" },
];

export function QuickActionSurface() {
  const [context, setContext] = useState<FocusedAppContext | null>(null);
  const [sourceText, setSourceText] = useState("");
  const [instruction, setInstruction] = useState("");
  const [preview, setPreview] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState<string | null>(null);

  useEffect(() => {
    document.body.classList.add("vl-transparent");
    let disposed = false;
    let unlistenOpened: (() => void) | undefined;

    const applyContext = (ctx: FocusedAppContext | null) => {
      if (disposed) return;
      setContext(ctx);
      if (ctx?.selected_text) {
        setSourceText(ctx.selected_text);
      }
    };

    // In standalone browser preview / tests (outside Tauri), seed initial context on mount.
    // Inside Tauri, the host captures FocusedAppContext BEFORE focusing Quick Action and sends it
    // via `vl://quick-action-opened` so AT-SPI2 / AXUIElement never reads Quick Action itself.
    if (!isTauriRuntime()) {
      vlBridge
        .getHostContext()
        .then(applyContext)
        .catch((err) => {
          if (!disposed) setStatus(String(err));
        });
    }

    vlBridge
      .subscribeQuickActionOpened((ctx) => {
        if (disposed) return;
        setPreview(null);
        setStatus(null);
        applyContext(ctx);
      })
      .then((fn) => {
        if (disposed) {
          fn();
        } else {
          unlistenOpened = fn;
        }
      });

    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        void vlBridge.hideQuickAction();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => {
      disposed = true;
      document.body.classList.remove("vl-transparent");
      window.removeEventListener("keydown", onKey);
      unlistenOpened?.();
    };
  }, []);

  const runTransform = async (prompt: string) => {
    const trimmed = prompt.trim();
    if (!trimmed) return;
    setBusy(true);
    setStatus(null);
    try {
      const receipt = await vlBridge.runSelectionAction({
        instruction: trimmed,
        source_text: sourceText || undefined,
        auto_inject: false,
      });
      setPreview(receipt.preview.generated_text ?? receipt.preview.notes.join(" "));
    } catch (err) {
      setStatus(String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleReplace = async () => {
    if (!preview) return;
    setBusy(true);
    setStatus(null);
    try {
      // Hide Quick Action first so focus returns to the user's editor before injection runs.
      await vlBridge.hideQuickAction();
      await new Promise((resolve) => window.setTimeout(resolve, 60));
      const res = await vlBridge.executeInjection(preview, "auto");
      setStatus(`Replaced via ${res.method}`);
    } catch (err) {
      setStatus(String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <main className="flex h-full w-full items-center justify-center p-3">
      <section
        id="vl-quick-action-panel"
        className="flex w-full max-w-[540px] flex-col gap-3 rounded-2xl border border-white/15 bg-[#12161c]/96 p-4 shadow-2xl backdrop-blur-xl"
      >
        <header className="flex items-center justify-between">
          <div className="flex items-center gap-2">
            <Sparkles className="h-4 w-4 text-emerald-400" />
            <h1 className="text-sm font-semibold tracking-tight text-slate-100">
              Selection Quick Action
            </h1>
            {context?.app_name && (
              <span className="rounded bg-white/5 px-2 py-0.5 text-[11px] text-slate-400">
                {context.app_name}
              </span>
            )}
          </div>
          <button
            id="qa-close-btn"
            type="button"
            aria-label="Close Quick Action"
            onClick={() => void vlBridge.hideQuickAction()}
            className="rounded-lg p-1 text-slate-400 hover:bg-white/10 hover:text-slate-100"
          >
            <X className="h-4 w-4" />
          </button>
        </header>

        <div className="rounded-xl border border-white/8 bg-[#0c0f13] px-3 py-2">
          <p className="mb-1 text-[11px] font-medium uppercase tracking-wider text-slate-500">
            Captured Selection
          </p>
          <textarea
            id="qa-source-input"
            value={sourceText}
            onChange={(e) => setSourceText(e.target.value)}
            rows={2}
            placeholder="Select text in any app or paste here..."
            className="w-full resize-none bg-transparent text-xs leading-relaxed text-slate-200 focus:outline-none"
          />
        </div>

        <form
          className="flex gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            void runTransform(instruction);
          }}
        >
          <input
            id="qa-instruction-input"
            type="text"
            value={instruction}
            onChange={(e) => setInstruction(e.target.value)}
            placeholder="Tell VoiceLayer how to transform this selection..."
            className="flex-1 rounded-xl border border-white/10 bg-[#1a2029] px-3 py-2 text-sm text-slate-100 placeholder:text-slate-500 focus:border-emerald-500/60 focus:outline-none"
          />
          <button
            id="qa-run-btn"
            type="submit"
            disabled={busy || !instruction.trim()}
            className="inline-flex items-center gap-1.5 rounded-xl bg-emerald-500 px-3.5 py-2 text-sm font-medium text-slate-950 transition hover:bg-emerald-400 disabled:opacity-50"
          >
            Run
            <ArrowRight className="h-3.5 w-3.5" />
          </button>
        </form>

        <div className="flex flex-wrap gap-1.5">
          {QUICK_CHIPS.map((chip) => (
            <button
              key={chip.label}
              type="button"
              onClick={() => {
                setInstruction(chip.instruction);
                void runTransform(chip.instruction);
              }}
              className="rounded-lg border border-white/10 bg-white/5 px-2.5 py-1 text-xs text-slate-300 transition hover:border-white/20 hover:bg-white/10"
            >
              {chip.label}
            </button>
          ))}
        </div>

        {preview && (
          <div className="rounded-xl border border-emerald-500/25 bg-emerald-500/[0.06] p-3">
            <p className="mb-1 text-[11px] font-medium uppercase tracking-wider text-emerald-400">
              Preview Replacement
            </p>
            <p id="qa-preview-text" className="whitespace-pre-wrap text-sm leading-relaxed text-slate-100">
              {preview}
            </p>
            <div className="mt-3 flex items-center justify-between">
              <span className="text-[11px] text-slate-400">
                <kbd className="vl-kbd">Esc</kbd> cancel
              </span>
              <button
                id="qa-replace-btn"
                type="button"
                onClick={() => void handleReplace()}
                className="inline-flex items-center gap-1.5 rounded-lg bg-emerald-500 px-3 py-1.5 text-xs font-semibold text-slate-950 hover:bg-emerald-400"
              >
                <Check className="h-3.5 w-3.5" />
                Replace Selection
                <CornerDownLeft className="h-3 w-3 opacity-70" />
              </button>
            </div>
          </div>
        )}

        {status && <p className="text-xs text-amber-300">{status}</p>}
      </section>
    </main>
  );
}
