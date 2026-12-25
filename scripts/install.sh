#!/usr/bin/env bash
# Build and install VoiceLayer v0.3 pure-Rust binaries (voicelayerd, vl, vl-desktop)
# into ~/.local/bin and initialize ~/.config/voicelayer/config.toml.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
prefix="${VOICELAYER_PREFIX:-${HOME}/.local/bin}"
config_dir="${XDG_CONFIG_HOME:-${HOME}/.config}/voicelayer"

echo "==> Building desktop frontend bundle..."
pnpm --dir "${repo_root}/apps/desktop" install --frozen-lockfile || pnpm --dir "${repo_root}/apps/desktop" install
pnpm --dir "${repo_root}/apps/desktop" build

echo "==> Building VoiceLayer Rust release binaries..."
cargo build --manifest-path "${repo_root}/Cargo.toml" --release \
  -p voicelayerd -p voicelayer-cli -p voicelayer-desktop

mkdir -p "${prefix}" "${config_dir}"
install -m 0755 "${repo_root}/target/release/voicelayerd" "${prefix}/voicelayerd"
install -m 0755 "${repo_root}/target/release/vl" "${prefix}/vl"
install -m 0755 "${repo_root}/target/release/vl-desktop" "${prefix}/vl-desktop"

if [[ ! -f "${config_dir}/config.toml" ]]; then
  install -m 0600 "${repo_root}/config/config.toml.example" "${config_dir}/config.toml"
  echo "==> Initialized ${config_dir}/config.toml"
fi

if [[ "$(uname -s)" == "Linux" ]] && command -v systemctl >/dev/null 2>&1; then
  systemd_dir="${XDG_CONFIG_HOME:-${HOME}/.config}/systemd/user"
  mkdir -p "${systemd_dir}"
  install -m 0644 "${repo_root}/systemd/voicelayerd.service" "${systemd_dir}/voicelayerd.service"
  echo "==> Installed systemd user unit to ${systemd_dir}/voicelayerd.service"
  echo "    Enable with: systemctl --user daemon-reload && systemctl --user enable --now voicelayerd.service"
fi

echo "==> VoiceLayer v0.3 installed into ${prefix}"
echo "    Verify with: ${prefix}/vl doctor"
