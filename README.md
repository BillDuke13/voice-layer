# VoiceLayer

**Local-first, pure-Rust voice composition layer for Ubuntu GNOME Wayland and macOS Apple Silicon.**

VoiceLayer goes beyond basic speech-to-text dictation. Built entirely in Rust with a lightweight Tauri v2 desktop shell and Ratatui terminal studio, it delivers sub-second local transcription, real-time audio waveform feedback, structured voice composition, focused-selection Quick Actions, searchable SQLite + FTS5 history, personal vocabulary & spoken snippets, and semantic OS text injection across GUI applications and terminal multiplexers.

---

## Key Capabilities (v0.3)

- **100% Pure Rust Runtime (Zero Python Dependency)**: Single native daemon (`voicelayerd`), CLI/TUI (`vl`), and Tauri v2 desktop app (`vl-desktop`).
- **Real-Time Audio & 32 ms Streaming VAD**: Zero-allocation `cpal` capture feeding a lock-free `ringbuf`, anti-aliased `rubato` Sinc resampling to 16 kHz, 8-band 30 Hz Goertzel level telemetry, and frame-level Silero ONNX / Energy VAD with pre-roll buffering.
- **Multi-Engine Local ASR & Verified Model Manager**: Managed `whisper-server` (crash-isolated), OpenAI-compatible HTTP/SSE endpoints, and feature-gated native ONNX (`Parakeet TDT`, `SenseVoice`, `Moonshine`) & `whisper-rs` engines, backed by `vl models list|pull|use|rm` with SHA-256 verification.
- **End-to-End Host Injection & Selection Reading**:
  - **Ubuntu GNOME Wayland**: AT-SPI2 semantic `EditableText` insertion & selection reading, XDG `RemoteDesktop` Portal synthetic paste, `wtype`/`ydotool` fallback, and safe clipboard restoration.
  - **macOS Apple Silicon**: `AXUIElement` direct insertion & selection reading, multi-type `NSPasteboard` snapshot/restore with `org.nspasteboard.TransientType` markers, and `CGEvent` `Cmd+V`.
  - **Terminals**: Native `tmux` (`load-buffer` + `paste-buffer -d -p`), `WezTerm`, `Kitty`, and ANSI bracketed paste with strict `auto_submit = false` safety default.
- **Tauri v2 Multi-Window Desktop App**: Studio (`Dictation`, `Workflows`, `Models`, `Dictionary`, `History`, `Doctor`, `Settings`), frameless floating live-waveform HUD pill, Spotlight Selection Quick Action bar, native system tray, and XDG `GlobalShortcuts` Hold-to-Talk / Toggle hotkeys.
- **Code-First OpenAPI 3.1**: Generated directly from `voicelayerd` Axum routes via `utoipa-axum` and verified in CI against [`openapi/voicelayerd.v1.yaml`](openapi/voicelayerd.v1.yaml).

---

## Architecture

```text
crates/
├── voicelayer-core        # Domain types (ToSchema), unified config.toml, async UDS DaemonClient
├── voicelayer-audio       # cpal + ringbuf capture, rubato Sinc resampler, 8-band DSP, 32ms VAD, codecs
├── voicelayer-inference   # AsrEngine / LlmEngine traits, whisper-server, OpenAI SSE, ONNX/Whisper, ModelManager
├── voicelayer-host        # Linux AT-SPI2 + XDG Portals, macOS AX/NSPasteboard, tmux/WezTerm/Kitty
├── voicelayer-storage     # Owner-only (0600) SQLite WAL + FTS5 history, vocab, snippets, presets
├── voicelayerd            # Local /v1 Axum HTTP + SSE daemon over Unix domain socket + OpenAPI export
├── voicelayer-cli         # `vl` CLI and Ratatui 0.30 live dictation terminal studio
└── voicelayer-testkit     # Shared synthetic PCM fixtures and test utilities
apps/
└── desktop/               # Tauri v2 host (src-tauri) + React 19 / TypeScript / Vite 6 / Tailwind v4 UI
```

---

## Quick Start

### Prerequisites

- **Rust** `1.88+` (MSRV) & **pnpm** `10+` / **Node.js** `22+`
- **Ubuntu 24.04+** system libraries for audio, D-Bus, and Tauri WebKitGTK:
  ```bash
  sudo apt-get install -y pkg-config libasound2-dev libdbus-1-dev \
    libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev libssl-dev
  ```

### Build & Run from Source

```bash
# 1. Build the desktop UI bundle
pnpm --dir apps/desktop install
pnpm --dir apps/desktop build

# 2. Start the local daemon
cargo run -p voicelayerd

# 3. Inspect hardware, audio devices, host permissions, and providers
cargo run -p voicelayer-cli -- doctor

# 4. Launch the interactive terminal dictation studio
cargo run -p voicelayer-cli -- dictate ptt

# 5. Or launch the Tauri v2 desktop app
cargo run -p voicelayer-desktop
```

Or install all release binaries (`voicelayerd`, `vl`, `vl-desktop`) and user systemd service via:

```bash
./scripts/install.sh
```

---

## Common CLI Workflows (`vl`)

```bash
vl doctor                                         # Check hardware, portals, AT-SPI2, audio & providers
vl models list                                    # Browse local ASR/VAD model catalog
vl models pull whisper-large-v3-turbo-q5_0        # Download & SHA-256 verify a local model
vl models use whisper-large-v3-turbo-q5_0         # Activate model and hot-reload config.toml
vl dictate ptt --target terminal-tmux             # Interactive Ratatui live waveform dictation
vl transcribe recording.m4a                       # Offline multi-format audio transcription
vl compose --archetype email "thank the team..."  # Stream composed draft to stdout
vl rewrite --style more-technical < draft.txt     # Rewrite via local or cloud OpenAI-compatible LLM
vl quick-action "make shorter" --auto-inject      # Transform currently selected text in-place
vl history search "VoiceLayer"                    # Instant SQLite FTS5 transcript search
vl vocab add "AT-SPI2" --alias "at spi 2"         # Add custom term for prompt bias & normalization
vl snippets add "my sig" "-- Sent via VoiceLayer" # Add spoken phrase expansion
vl paste-last                                     # Re-inject the latest transcript
```

---

## Documentation

- [Documentation Hub](docs/index.html)
- [Architecture Overview](docs/architecture/overview.html)
- [Audio & Inference Pipeline](docs/architecture/inference-pipeline.html)
- [Host Injection & Portals](docs/architecture/host-injection.html)
- [ASR Providers & Models](docs/guides/asr-providers.html)
- [LLM Workflows](docs/guides/llm-provider.html)
- [Desktop App & Global Shortcuts](docs/guides/desktop.html)
- [Systemd & launchd Services](docs/guides/services.html)
- [Development & Verification](docs/guides/development.html)
- [Canonical OpenAPI 3.1 Schema](openapi/voicelayerd.v1.yaml)

---

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
