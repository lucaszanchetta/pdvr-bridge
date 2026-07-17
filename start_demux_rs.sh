#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN="${BIN:-$SCRIPT_DIR/pdvr-demux-rs}"
if [[ ! -x "$BIN" ]]; then
  BIN="$SCRIPT_DIR/target/release/pdvr-demux-rs"
fi

DVR_HOST="${DVR_HOST:-}"
DVR_USER="${DVR_USER:-}"
DVR_PASS="${DVR_PASS:-}"
CHANNEL_MASK="${CHANNEL_MASK:-003F}"
AUDIO_MASK="${AUDIO_MASK:-0000}"
MAX_CHANNELS="${MAX_CHANNELS:-6}"
OUT_DIR="${OUT_DIR:-/tmp/pdvr_live_rs}"
DURATION="${DURATION:-0}"
VERBOSE="${VERBOSE:-1}"
AUTO_BUILD="${AUTO_BUILD:-0}"

URL="http://${DVR_HOST}/monitor.cgi?Channel=${CHANNEL_MASK}&Audio=${AUDIO_MASK}&Live=1"

mkdir -p "$OUT_DIR"

require_env() {
  local name="$1"
  if [[ -z "${!name:-}" ]]; then
    echo "Missing required environment variable: $name" >&2
    exit 1
  fi
}

require_env DVR_HOST
require_env DVR_USER
require_env DVR_PASS

if [[ "$AUTO_BUILD" == "1" ]]; then
  if [[ -f "$SCRIPT_DIR/Cargo.toml" ]] && command -v cargo >/dev/null 2>&1; then
    echo "Building release binary..."
    cargo build --release --manifest-path "$SCRIPT_DIR/Cargo.toml" >/dev/null
    BIN="$SCRIPT_DIR/target/release/pdvr-demux-rs"
  else
    echo "AUTO_BUILD=1 set but cargo/Cargo.toml not available" >&2
    exit 1
  fi
fi

if [[ ! -x "$BIN" ]]; then
  echo "Missing executable binary at $BIN" >&2
  echo "Set BIN=/path/to/pdvr-demux-rs or build with cargo first." >&2
  exit 1
fi

ARGS=(
  --url "$URL"
  --user "$DVR_USER"
  --password "$DVR_PASS"
  --out-dir "$OUT_DIR"
  --max-channels "$MAX_CHANNELS"
  --duration "$DURATION"
)

if [[ "$VERBOSE" == "1" ]]; then
  ARGS+=(--verbose)
fi

echo "Starting pdvr-demux-rs"
echo "URL: $URL"
echo "OUT_DIR: $OUT_DIR"
echo

exec "$BIN" "${ARGS[@]}"
