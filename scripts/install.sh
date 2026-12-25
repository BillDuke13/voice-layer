#!/usr/bin/env bash
# Build and install VoiceLayer v0.3 pure-Rust binaries (voicelayerd, vl, vl-desktop)
# into ~/.local/bin and initialize platform config and user service files.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
prefix="${VOICELAYER_PREFIX:-${HOME}/.local/bin}"
os_name="$(uname -s)"

if [[ "${os_name}" == "Darwin" ]]; then
  config_dir="${HOME}/Library/Application Support/com.memenow.voicelayer"
  data_dir="${HOME}/Library/Application Support/com.memenow.voicelayer"
else
  config_dir="${XDG_CONFIG_HOME:-${HOME}/.config}/voicelayer"
  data_dir="${XDG_DATA_HOME:-${HOME}/.local/share}/voicelayer"
fi

echo "==> Building desktop frontend bundle..."
pnpm --dir "${repo_root}/apps/desktop" install --frozen-lockfile || pnpm --dir "${repo_root}/apps/desktop" install
pnpm --dir "${repo_root}/apps/desktop" build

echo "==> Building VoiceLayer Rust release binaries..."
cargo build --manifest-path "${repo_root}/Cargo.toml" --release \
  -p voicelayerd -p voicelayer-cli -p voicelayer-desktop

mkdir -p "${prefix}" "${config_dir}" "${data_dir}"
chmod 0700 "${config_dir}" "${data_dir}"

install -m 0755 "${repo_root}/target/release/voicelayerd" "${prefix}/voicelayerd"
install -m 0755 "${repo_root}/target/release/vl" "${prefix}/vl"
install -m 0755 "${repo_root}/target/release/vl-desktop" "${prefix}/vl-desktop"
install -m 0755 "${repo_root}/scripts/voicelayer-whisper-server-run.sh" "${prefix}/voicelayer-whisper-server-run.sh"

if [[ ! -f "${config_dir}/config.toml" ]]; then
  install -m 0600 "${repo_root}/config/config.toml.example" "${config_dir}/config.toml"
  echo "==> Initialized ${config_dir}/config.toml"
fi

if [[ "${os_name}" == "Linux" ]] && command -v systemctl >/dev/null 2>&1; then
  systemd_dir="${XDG_CONFIG_HOME:-${HOME}/.config}/systemd/user"
  mkdir -p "${systemd_dir}"
  install -m 0644 "${repo_root}/systemd/voicelayerd.service" "${systemd_dir}/voicelayerd.service"
  install -m 0644 "${repo_root}/systemd/voicelayer-whisper-server.service" "${systemd_dir}/voicelayer-whisper-server.service"
  echo "==> Installed systemd user units to ${systemd_dir}"
  echo "    Enable with: systemctl --user daemon-reload && systemctl --user enable --now voicelayerd.service"
elif [[ "${os_name}" == "Darwin" ]]; then
  launch_dir="${HOME}/Library/LaunchAgents"
  logs_dir="${HOME}/Library/Logs/VoiceLayer"
  mkdir -p "${launch_dir}" "${logs_dir}"
  chmod 0700 "${logs_dir}"
  sed -e "s|__PREFIX__|${prefix}|g" -e "s|__HOME__|${HOME}|g" \
    "${repo_root}/launchd/com.memenow.voicelayerd.plist" \
    > "${launch_dir}/com.memenow.voicelayerd.plist"
  chmod 0644 "${launch_dir}/com.memenow.voicelayerd.plist"
  echo "==> Installed LaunchAgent to ${launch_dir}/com.memenow.voicelayerd.plist"
  echo "    Load with: launchctl bootstrap gui/\$(id -u) ${launch_dir}/com.memenow.voicelayerd.plist"
fi

echo "==> VoiceLayer v0.3 installed into ${prefix}"
echo "    Verify with: ${prefix}/vl doctor"
