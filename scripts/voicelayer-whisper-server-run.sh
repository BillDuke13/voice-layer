#!/usr/bin/env bash
# Wrapper for launching whisper.cpp's whisper-server under systemd (pure bash, zero Python).
set -euo pipefail

: "${VOICELAYER_WHISPER_SERVER_BIN:?VOICELAYER_WHISPER_SERVER_BIN must point to whisper-server}"
: "${VOICELAYER_WHISPER_MODEL_PATH:?VOICELAYER_WHISPER_MODEL_PATH must point to a ggml model}"

host="${VOICELAYER_WHISPER_SERVER_HOST:-127.0.0.1}"
port="${VOICELAYER_WHISPER_SERVER_PORT:-8188}"

extra_args=()
if [[ -n "${VOICELAYER_WHISPER_SERVER_ARGS:-}" ]]; then
  read -r -a extra_args <<< "${VOICELAYER_WHISPER_SERVER_ARGS}"
fi

exec "${VOICELAYER_WHISPER_SERVER_BIN}" \
  -m "${VOICELAYER_WHISPER_MODEL_PATH}" \
  --host "${host}" \
  --port "${port}" \
  ${extra_args[@]+"${extra_args[@]}"}
