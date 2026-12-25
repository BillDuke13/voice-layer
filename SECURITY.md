# Security Policy

VoiceLayer is a local-first, 100% pure-Rust voice composition layer for Ubuntu GNOME Wayland and macOS (Apple Silicon) desktops.
It runs as an unprivileged user-level daemon (`voicelayerd`) over an owner-only Unix domain socket and processes microphone audio using local or optional remote models.
There is no managed VoiceLayer service, multi-tenant deployment, or public network endpoint operated by the project.

## Supported Versions

| Version | Status |
| --- | --- |
| 0.3.x | Supported |
| < 0.3 | Unsupported |

Releases are tagged from `main`. Security fixes target the latest `0.3.x` release without backports to older builds.

## Threat Model

Because execution is local, the practical security surface is concentrated in:

- **Local IPC & Storage Isolation**: The daemon Unix domain socket (`0700` parent directory verified for current-UID ownership and non-symlink type, `0600` socket file), SQLite WAL database files (`.db`, `-wal`, `-shm` at `0600`), `config.toml` (`0600`, which may contain optional provider API keys), and optional kept `.wav` recordings (`0600`).
- **Audio & Model Inputs**: Malformed audio files reaching `symphonia`/`hound` decoders, prompt injection embedded in transcripts, or unverified model weights placed in local cache directories. `ModelManager` computes and records SHA-256 checksums on download and enforces digest verification whenever a model pins an expected SHA-256.
- **Host Injection & Terminal Boundaries**: Misconfigured host adapters injecting into an unintended window or terminal pane, bracketed-paste escape breakout sequences (`\x1b[200~` / `\x1b[201~`), or CLI flag injection in terminal target IDs. VoiceLayer strips embedded bracketed-paste markers, validates terminal target IDs, and keeps terminal `auto_submit = false` by default.
- **Managed Local Servers & Optional Remote Providers**: Automatic `llama-server` startup is restricted to strict loopback HTTP(S) endpoints (`127.0.0.1`, `localhost`, `[::1]`). Explicitly configured remote OpenAI-compatible endpoints transmit captured audio or text off-host.

Issues requiring local root access or denial of service on a single-user workstation are outside this scope.

## Reporting a Vulnerability

Report suspected vulnerabilities through GitHub Private Vulnerability Reporting:

1. Open <https://github.com/memenow/voice-layer/security>.
2. Choose **Report a vulnerability**.
3. Include a description, reproduction steps, affected version, and redacted logs.

Reports are acknowledged on a best-effort basis within seven days, with coordinated disclosure timelines agreed per report.
Do not open public issues or pull requests for unfixed vulnerabilities.

## Disclosure

Release notes for security fixes describe exposure and upgrade steps without publishing exploit steps against unpatched hosts.
