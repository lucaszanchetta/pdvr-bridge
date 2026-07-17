#!/usr/bin/env bash
set -euo pipefail

RUN_DIR="${RUN_DIR:-/var/lib/pdvr}"
TELEMETRY_FILE="${TELEMETRY_FILE:-$RUN_DIR/telemetry/current.json}"

pgrep -f "/usr/local/bin/pdvr-demux-rs" >/dev/null
pgrep -x mediamtx >/dev/null

if [[ "${TELEMETRY_ENABLED:-1}" == "1" && -f "$TELEMETRY_FILE" ]]; then
  python3 - "$TELEMETRY_FILE" <<'PY'
import json
import sys

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    payload = json.load(fh)

level = (
    payload.get("health", {}).get("level")
    or payload.get("current", {}).get("health", {}).get("level")
)

if level == "critical":
    raise SystemExit(1)
PY
fi
