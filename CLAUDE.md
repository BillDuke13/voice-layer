# VoiceLayer Contributor Instructions

This file provides contributor and agent instructions for this repository.
`AGENTS.md` is a symbolic link to this file; edit `CLAUDE.md` only.

## Product Focus

VoiceLayer is a local-first, 100% pure-Rust voice composition layer for Ubuntu and macOS (Apple Silicon) desktop workflows; Ubuntu GNOME Wayland is the primary target.
It is not a traditional input method editor. The product supports:

- Low-latency live dictation with 32 ms streaming VAD, real-time audio spectrum telemetry, and direct host insertion.
- Structured composition workflows for longer text such as email, issue descriptions, prompts, and technical notes.
- Text rewrite, translation, and focused-selection Quick Action workflows with live token streaming.
- GUI (Tauri v2 multi-window Studio + non-activating HUD + Quick Action) and terminal/TUI (`vl` + Ratatui) sharing the same domain model.

## Engineering Rules

- Research dependencies and prior art before adding new code paths or third-party packages.
- Prefer readable, direct implementations over unnecessary abstractions.
- Default to Google-style API design and code-first OpenAPI 3.1 documentation via `utoipa` / `utoipa-axum`.
- Use inclusive language in code, docs, and user-visible text.
- Keep the core repository Apache-2.0 compatible. Restrictive or copyleft components must stay outside the required runtime path.
- Keep local execution as the default. Cloud OpenAI-compatible providers are optional enhancements.

## Architecture Defaults

- **100% Pure Rust backend** (`crates/`):
  - `voicelayer-core`: shared domain schemas (`utoipa::ToSchema`), unified `config.toml` + `VOICELAYER_*` overrides + atomic `0600` persistence, and UTF-8-safe bounded SSE async UDS `DaemonClient`.
  - `voicelayer-audio`: zero-allocation `cpal` capture, lock-free `ringbuf`, `rubato` Sinc resampling, 8-band Goertzel telemetry, 32 ms frame-level Silero v5 ONNX (`vad-onnx`, cached process-global `ort` environment) / Energy VAD, and `symphonia`/`hound` audio decoding.
  - `voicelayer-inference`: pure-Rust `AsrEngine` & `LlmEngine` traits, managed `whisper-server` + OpenAI-compatible HTTP/SSE clients (loopback-guarded `llama-server` autostart), feature-gated native `whisper-rs` (`whisper_native`, cached `WhisperContext`), deterministic post-processing, and SHA-256 checksum-tracked `ModelManager` (enforcing pinned digests when provided).
  - `voicelayer-host`: Ubuntu GNOME Wayland (AT-SPI2, XDG RemoteDesktop/GlobalShortcuts portals, `wtype`/`ydotool` fallback), macOS (`AXUIElement`, `NSWorkspace`, `CGPreflightListenEventAccess`, multi-type `NSPasteboard` transient+restore, `CGEvent`, main-thread `global-hotkey`), and terminal adapters (`tmux`, `WezTerm`, `Kitty`, breakout-safe bracketed paste).
  - `voicelayer-storage`: owner-only (`0700`/`0600`) SQLite WAL + FTS5 persistence for history, vocabulary, snippets, presets, and installed models.
  - `voicelayerd`: local `/v1` Axum HTTP + SSE daemon over an owner-only (`0700`/`0600`) Unix domain socket with `--export-openapi`.
  - `voicelayer-cli`: `vl` CLI and interactive `ratatui` live dictation studio.
- **Tauri v2 Desktop App** (`apps/desktop`): Rust host (`apps/desktop/src-tauri`) with system tray, hide-on-close across all three surfaces, main-thread global shortcuts, pre-focus Quick Action selection capture, SSE bridge, and React 19 + TypeScript + Vite 6 + Tailwind CSS v4 frontend rendering Studio, floating HUD, and Quick Action surfaces.
- The canonical OpenAPI 3.1 schema lives at `openapi/voicelayerd.v1.yaml` and is verified in CI against `voicelayerd --export-openapi`.

## Host Strategy

- Ubuntu GNOME Wayland is the primary desktop target; macOS Apple Silicon is supported.
- Global shortcuts prefer the XDG Global Shortcuts portal (`Activated` + `Deactivated` for Push-to-Talk) on Linux and main-thread `global-hotkey` / Carbon hotkeys on macOS.
- GUI text injection prefers semantic accessibility (`AT-SPI2 EditableText` / macOS `AXUIElement`), then clipboard paste with restoration.
- Terminal injection prefers bracketed paste (`tmux`, `WezTerm`, `Kitty`, or ANSI bracketed sequences) and **never auto-submits by default** (`auto_submit = false`).
- Keyboard simulation tools (`wtype`, `ydotool`) remain fallbacks, with safe clipboard-only degradation.

## Workflow

- Keep `README.md`, `apps/desktop/README.md`, `SECURITY.md`, OpenAPI (`openapi/voicelayerd.v1.yaml`), and HTML documentation aligned with shipped behavior.
- Standalone docs under `docs/` are maintained directly as HTML. Guard tests verify internal links, parse-validate `config/config.toml.example`, and prevent stale references across `docs/**/*.html` (excluding `docs/assets/`), `README.md`, `apps/desktop/README.md`, `SECURITY.md`, `CLAUDE.md`, `openapi/voicelayerd.v1.yaml`, `systemd/*`, and `.github/` templates.
- Before closing a task, run the authoritative verification chain below.
- Use the `memenow/voice-layer` fork workflow: `origin` = personal fork, `upstream` = `memenow/voice-layer`, branch from `upstream/main`, open squash-merge PRs against `upstream` `main` using Conventional Commits 1.0, and pin GitHub Actions to full commit SHAs.

## Commands

- Authoritative verification chain:

  ```bash
  cargo fmt --all -- --check \
    && cargo clippy --workspace --all-targets -- -D warnings \
    && cargo check -p voicelayer-audio --all-features --tests \
    && cargo check -p voicelayer-inference --features native-onnx \
    && cargo test --workspace \
    && cargo run -p voicelayerd -- --export-openapi /tmp/voicelayerd.v1.yaml \
    && diff -u openapi/voicelayerd.v1.yaml /tmp/voicelayerd.v1.yaml \
    && pnpm --dir apps/desktop typecheck \
    && pnpm --dir apps/desktop test \
    && pnpm --dir apps/desktop build \
    && shellcheck scripts/*.sh
  ```

- Regenerate OpenAPI 3.1 schema after route changes: `cargo run -p voicelayerd -- --export-openapi openapi/voicelayerd.v1.yaml`
- Run the daemon from source: `cargo run -p voicelayerd`
- Inspect runtime environment, host permissions, and provider reachability: `cargo run -p voicelayer-cli -- doctor`
- Launch interactive terminal dictation TUI: `cargo run -p voicelayer-cli -- dictate ptt`
- Run the Tauri desktop app in dev mode: `pnpm --dir apps/desktop dev` and `cargo run -p voicelayer-desktop`

## Domain Vocabulary

Public types use the domain terms `CaptureSession`, `PreviewArtifact`, `InjectionPlan`, and `ProviderDescriptor`.
The canonical schema for the local daemon API lives at `openapi/voicelayerd.v1.yaml`.

<!-- gitnexus:start -->
# GitNexus — Code Intelligence

This project is indexed by GitNexus as **voice-layer** (2941 symbols, 7538 relationships, 241 execution flows).

> Index stale? Run `node .gitnexus/run.cjs analyze --index-only` from the project root — it auto-selects an available runner. No `.gitnexus/run.cjs` yet? Bootstrap with `npx`, `bunx`, or `pnpm dlx` — e.g. `bunx gitnexus@latest analyze` (npm 11 npx crash; #1939).

## Always Do

- **MUST run impact before editing.** Use `impact({target: "symbolName", direction: "upstream"})` or `node .gitnexus/run.cjs impact "symbolName" --direction upstream --repo .`; report callers, processes, and risk. Never substitute grep for graph analysis.
- **MUST analyze graph changes before committing.** Use `detect_changes({scope: "all"})` (MCP) or `node .gitnexus/run.cjs detect-changes --scope all --repo .` (CLI fallback). `partial: true` or `truncated: true` is not a clean check — a zero means unseen, not unaffected; re-run it. For regression review: `detect_changes({scope: "compare", base_ref: "main"})` or `node .gitnexus/run.cjs detect-changes --scope compare --base-ref "main" --repo .`.
- MUST warn on HIGH/CRITICAL `risk` pre-edit; never use `riskSharedAxes` to waive a HIGH/CRITICAL `risk` warning. Compare File/symbol: MCP File omits axes; Graph-RAG expands File.
- **MUST treat `risk: UNKNOWN` as unresolved, not as low.** An empty caller set is not evidence the symbol is unused — it can also mean the callers are not resolvable by the index (plain-object property access, dynamic dispatch, cross-language calls). `impact` pairs `UNKNOWN` with a `riskNote` saying so. Confirm with a text search before treating the symbol as safe to change or delete; do not proceed on the strength of a zero.
- **MUST use `query({search_query: "concept"})` for concepts/flows, `context({name: "symbolName"})` for a named symbol, or `impact` for blast radius, on read-only callers, dependencies, imports, or execution flow.** Graph first; text search only for empty/`UNKNOWN`/literals.
- For security review, `explain({target: "fileOrSymbol"})` lists taint findings (source→sink flows; needs `analyze --pdg`).

## Never Do

- NEVER edit a function, class, or method before MCP/CLI impact analysis.
- NEVER ignore HIGH or CRITICAL risk warnings from impact analysis, and never read `UNKNOWN` as an all-clear — it means the walk could not answer, which is the one verdict that requires confirming by other means.
- NEVER rename symbols with find-and-replace — use `rename` which understands the call graph.
- NEVER commit before MCP/CLI graph change analysis.

## Resources

| Resource | Use for |
| --- | --- |
| `gitnexus://repo/voice-layer/context` | Codebase overview, check index freshness |
| `gitnexus://repo/voice-layer/clusters` | All functional areas |
| `gitnexus://repo/voice-layer/processes` | All execution flows |
| `gitnexus://repo/voice-layer/process/{name}` | Step-by-step execution trace |

## CLI

| Task | Read this skill file |
| --- | --- |
| Understand architecture / "How does X work?" | `.claude/skills/gitnexus-exploring/SKILL.md` |
| Blast radius / "What breaks if I change X?" | `.claude/skills/gitnexus-impact-analysis/SKILL.md` |
| Trace bugs / "Why is X failing?" | `.claude/skills/gitnexus-debugging/SKILL.md` |
| Rename / extract / split / refactor | `.claude/skills/gitnexus-refactoring/SKILL.md` |
| Tools, resources, schema reference | `.claude/skills/gitnexus-guide/SKILL.md` |
| Index, status, clean, wiki CLI commands | `.claude/skills/gitnexus-cli/SKILL.md` |

<!-- gitnexus:end -->
