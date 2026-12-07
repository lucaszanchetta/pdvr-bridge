#!/usr/bin/env bash
set -euo pipefail

RUN_DIR="${RUN_DIR:-/var/lib/pdvr}"
FILE_HTTP_ROOT="${FILE_HTTP_ROOT:-$RUN_DIR/public}"

mkdir -p "$RUN_DIR" "$FILE_HTTP_ROOT"
printf '%s\n' "$(date +%s)" > "${HEALTH_STARTUP_MARKER:-$RUN_DIR/.health-started}"

export BIN="${BIN:-/usr/local/bin/pdvr-demux-rs}"
export FILE_HTTP_ENABLED="${FILE_HTTP_ENABLED:-0}"
export FILE_HTTP_BIND="${FILE_HTTP_BIND:-0.0.0.0}"
export FILE_HTTP_ROOT
export DASHBOARD_ENABLED="${DASHBOARD_ENABLED:-0}"
export SUPERVISE_CHILDREN="${SUPERVISE_CHILDREN:-1}"
export TELEMETRY_ENABLED="${TELEMETRY_ENABLED:-1}"
export NO_RECORDINGS="${NO_RECORDINGS:-1}"
export API_ENABLED="${API_ENABLED:-0}"
export WEBRTC_ENABLED="${WEBRTC_ENABLED:-0}"

if (( $# > 0 )); then
  exec "$@"
fi
exec /opt/pdvr/start_rtsp_rebroadcast.sh
