# VoiceLayer Desktop (`apps/desktop`)

Tauri v2 desktop application for VoiceLayer, combining a pure-Rust host shell (`src-tauri`) with a React 19, TypeScript, Vite 6, and Tailwind CSS v4 frontend (`src/`).

## Surfaces

| Window Label | URL | Purpose |
| --- | --- | --- |
| `main` | `index.html` | **VoiceLayer Studio**: Dictation workbench, Workflows, Model Manager, Dictionary & Snippets, FTS5 History, System Doctor, and hot-reloading Settings. |
| `hud` | `index.html?surface=hud` | **Floating HUD**: Frameless, always-on-top, non-activating live-waveform capsule displaying VAD voice activity, partial transcripts, and Stop/Cancel controls. |
| `quick-action` | `index.html?surface=quick-action` | **Selection Quick Action**: Spotlight command bar that receives the pre-captured focused selection (`vl://quick-action-opened`), runs an LLM rewrite, and hides before injecting the replacement into the underlying editor. |

All three pre-created windows intercept `CloseRequested` and hide cleanly to the system tray instead of destroying the webview.

## IPC & Event Bridge

- `src-tauri/src/lib.rs` communicates with `voicelayerd` over the owner-only Unix domain socket via `voicelayer_core::DaemonClient`, checks for a live daemon socket before auto-spawning a sibling `voicelayerd`, and forwards `/v1/events/stream` envelopes to all webviews on `vl://event`.
- Global shortcuts register on the main thread inside Tauri `.setup(...)` via `voicelayer_host::spawn_global_hotkeys` (XDG `GlobalShortcuts` on Linux Wayland, `global-hotkey` on macOS) and stay alive via `GlobalHotkeyGuard`.
- `src/lib/bridge.ts` automatically falls back to deterministic in-memory preview mocks when running outside Tauri (`pnpm dev` in a browser or `vitest`).

## Commands

```bash
# Install dependencies (from repo root)
pnpm --dir apps/desktop install --frozen-lockfile

# Run browser preview dev server on http://127.0.0.1:1420
pnpm --dir apps/desktop dev

# Typecheck, run Vitest unit tests, and build production bundle into dist/
pnpm --dir apps/desktop typecheck
pnpm --dir apps/desktop test
pnpm --dir apps/desktop build

# Run the native Tauri desktop binary (requires dist/ built first)
cargo run -p voicelayer-desktop
```

## Documentation

See [Desktop App & Global Shortcuts](../../docs/guides/desktop.html) and the root [README](../../README.md).
