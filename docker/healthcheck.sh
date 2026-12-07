#!/usr/bin/env bash
set -euo pipefail

RUN_DIR="${RUN_DIR:-/var/lib/pdvr}"
if [[ -z "${TELEMETRY_FILE:-}" ]]; then
  if [[ -n "${TELEMETRY_DIR:-}" ]]; then
    TELEMETRY_FILE="${TELEMETRY_DIR}/current.json"
  elif [[ -n "${PUBLIC_DIR:-}" ]]; then
    TELEMETRY_FILE="${PUBLIC_DIR}/telemetry/current.json"
  else
    TELEMETRY_FILE="$RUN_DIR/public/telemetry/current.json"
  fi
fi
STARTUP_GRACE_SECONDS="${HEALTH_STARTUP_GRACE_SECONDS:-30}"
MAX_AGE_SECONDS="${HEALTH_MAX_AGE_SECONDS:-90}"
STARTUP_MARKER="${HEALTH_STARTUP_MARKER:-$RUN_DIR/.health-started}"

process_exists() {
  if command -v pgrep >/dev/null 2>&1; then
    pgrep -f "/usr/local/bin/pdvr-demux-rs" >/dev/null
    pgrep -x mediamtx >/dev/null
    return
  fi
  ps ax -o command= | awk 'index($0, "/usr/local/bin/pdvr-demux-rs") { found=1 } END { exit !found }'
  ps ax -o command= | awk '$1 == "mediamtx" || $1 ~ /\/mediamtx$/ { found=1 } END { exit !found }'
}

process_exists

if [[ "${TELEMETRY_ENABLED:-1}" == "1" ]]; then
  python3 "${HEALTH_STATUS_HELPER:-/usr/local/bin/pdvr-health-status}" \
    "$TELEMETRY_FILE" "$STARTUP_MARKER" "$STARTUP_GRACE_SECONDS" "$MAX_AGE_SECONDS"
fi
