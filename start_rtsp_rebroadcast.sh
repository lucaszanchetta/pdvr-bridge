#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN="${BIN:-$SCRIPT_DIR/pdvr-demux-rs}"
if [[ ! -x "$BIN" ]]; then
  BIN="$SCRIPT_DIR/target/release/pdvr-demux-rs"
fi
BIN_DIR="$SCRIPT_DIR/bin"
MEDIAMTX_BIN="${MEDIAMTX_BIN:-}"
MEDIAMTX_VERSION="${MEDIAMTX_VERSION:-v1.19.2}"
MEDIAMTX_DOWNLOAD="${MEDIAMTX_DOWNLOAD:-0}" # opt in to a pinned native download
MEDIAMTX_SHA256="${MEDIAMTX_SHA256:-}"
SAFE_STATIC_SERVER="${SAFE_STATIC_SERVER:-$SCRIPT_DIR/docker/safe_static_server.py}"

DVR_HOST="${DVR_HOST:-}"
DVR_USER="${DVR_USER:-}"
DVR_PASS="${DVR_PASS:-}"
CHANNEL_MASK="${CHANNEL_MASK:-003F}"   # channels 1-6
AUDIO_MASK="${AUDIO_MASK:-0000}"
MAX_CHANNELS="${MAX_CHANNELS:-6}"
DURATION="${DURATION:-0}"
VERBOSE="${VERBOSE:-1}"
AUTO_BUILD="${AUTO_BUILD:-0}"
NO_RECORDINGS="${NO_RECORDINGS:-1}" # 0|1
FFMPEG_MODE="${FFMPEG_MODE:-copy}"   # copy|transcode
RTSP_FPS="${RTSP_FPS:-15}"           # used when FFMPEG_MODE=transcode
IDR_INTERVAL_SECONDS="${IDR_INTERVAL_SECONDS:-2}" # used when FFMPEG_MODE=transcode

RTSP_PORT="${RTSP_PORT:-8554}"
RTSP_PUBLIC_PORT="${RTSP_PUBLIC_PORT:-$RTSP_PORT}"
API_ENABLED="${API_ENABLED:-0}" # 0|1
API_PORT="${API_PORT:-9997}"
API_PUBLIC_PORT="${API_PUBLIC_PORT:-$API_PORT}"
HLS_PORT="${HLS_PORT:-8888}"
HLS_PUBLIC_PORT="${HLS_PUBLIC_PORT:-$HLS_PORT}"
WEBRTC_ENABLED="${WEBRTC_ENABLED:-0}" # 0|1
WEBRTC_PORT="${WEBRTC_PORT:-8889}"
WEBRTC_PUBLIC_PORT="${WEBRTC_PUBLIC_PORT:-$WEBRTC_PORT}"
WEBRTC_UDP_PORT="${WEBRTC_UDP_PORT:-8189}"
WEBRTC_UDP_PUBLIC_PORT="${WEBRTC_UDP_PUBLIC_PORT:-$WEBRTC_UDP_PORT}"
HLS_ALWAYS_REMUX="${HLS_ALWAYS_REMUX:-1}" # 0|1
HLS_VARIANT="${HLS_VARIANT:-lowLatency}" # lowLatency|fmp4|mpegts
RUN_DIR="${RUN_DIR:-/tmp/pdvr_rtsp}"
LOG_DIR="${LOG_DIR:-$RUN_DIR/logs}"
ADVERTISE_HOST="${ADVERTISE_HOST:-}"
SNAPSHOTS_ENABLED="${SNAPSHOTS_ENABLED:-0}" # 0|1
SNAPSHOT_INTERVAL_SECONDS="${SNAPSHOT_INTERVAL_SECONDS:-2}"
SNAPSHOT_QUALITY="${SNAPSHOT_QUALITY:-2}"   # JPEG quality scale: 2(best)-31(worst)
PUBLIC_DIR="${PUBLIC_DIR:-$RUN_DIR/public}"
SNAPSHOT_DIR="${SNAPSHOT_DIR:-$PUBLIC_DIR/snapshots}"
FILE_HTTP_ENABLED="${FILE_HTTP_ENABLED:-0}" # 0|1
FILE_HTTP_PORT="${FILE_HTTP_PORT:-8890}"
FILE_HTTP_PUBLIC_PORT="${FILE_HTTP_PUBLIC_PORT:-$FILE_HTTP_PORT}"
FILE_HTTP_BIND="${FILE_HTTP_BIND:-0.0.0.0}"
FILE_HTTP_ROOT="${FILE_HTTP_ROOT:-$PUBLIC_DIR}"
DASHBOARD_ENABLED="${DASHBOARD_ENABLED:-0}" # 0|1
SUPERVISE_CHILDREN="${SUPERVISE_CHILDREN:-0}" # 0|1
TELEMETRY_ENABLED="${TELEMETRY_ENABLED:-1}" # 0|1
TELEMETRY_DIR="${TELEMETRY_DIR:-$PUBLIC_DIR/telemetry}"
TELEMETRY_STATUS_SECONDS="${TELEMETRY_STATUS_SECONDS:-3}"
TELEMETRY_INTERVAL_SECONDS="${TELEMETRY_INTERVAL_SECONDS:-5}"
TELEMETRY_INFO_INTERVAL_SECONDS="${TELEMETRY_INFO_INTERVAL_SECONDS:-600}"
HEALTH_ENABLED="${HEALTH_ENABLED:-1}" # 0|1
HEALTH_CHECK_INTERVAL_SECONDS="${HEALTH_CHECK_INTERVAL_SECONDS:-30}"
PACKET_STALL_SECONDS="${PACKET_STALL_SECONDS:-15}"
RESTART_ON_STALL="${RESTART_ON_STALL:-0}" # 0|1

# A service-user-owned override is useful when the systemd EnvironmentFile is
# root-owned. It is intentionally applied after the system environment so
# operators can enable optional runtime features without changing /etc/default.
OPERATOR_ENV_FILE="${OPERATOR_ENV_FILE:-$RUN_DIR/operator.env}"
if [[ -r "$OPERATOR_ENV_FILE" ]]; then
  set -a
  # shellcheck disable=SC1090
  source "$OPERATOR_ENV_FILE"
  set +a
fi

FIFO_DIR="$RUN_DIR/fifos"
REC_DIR="$RUN_DIR/recordings"
MTX_CONF="$RUN_DIR/mediamtx.yml"

URL="http://${DVR_HOST}/monitor.cgi?Channel=${CHANNEL_MASK}&Audio=${AUDIO_MASK}&Live=1"

mkdir -p "$BIN_DIR" "$FIFO_DIR" "$REC_DIR" "$LOG_DIR" "$PUBLIC_DIR"
HEALTH_STARTUP_MARKER="${HEALTH_STARTUP_MARKER:-$RUN_DIR/.health-started}"
mkdir -p "$(dirname "$HEALTH_STARTUP_MARKER")"
printf '%s\n' "$(date +%s)" > "$HEALTH_STARTUP_MARKER"

validate_public_root() {
  local run_real public_real root_real
  [[ ! -L "$PUBLIC_DIR" && ! -L "$FILE_HTTP_ROOT" ]] || {
    echo "PUBLIC_DIR and FILE_HTTP_ROOT cannot be symlinks" >&2
    exit 1
  }
  run_real="$(realpath -m "$RUN_DIR")"
  public_real="$(realpath -m "$PUBLIC_DIR")"
  root_real="$(realpath -m "$FILE_HTTP_ROOT")"
  if [[ "$public_real" != "$run_real/public" ]]; then
    echo "PUBLIC_DIR must be the dedicated runtime public directory: $run_real/public" >&2
    exit 1
  fi
  if [[ "$root_real" != "$public_real" ]]; then
    echo "FILE_HTTP_ROOT must be the dedicated public directory: $public_real" >&2
    exit 1
  fi
  local current="$root_real"
  while [[ "$current" == "$run_real"/* ]]; do
    [[ ! -L "$current" ]] || { echo "FILE_HTTP_ROOT cannot traverse symlinks" >&2; exit 1; }
    current="$(dirname "$current")"
  done
}

validate_public_root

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

channel_numbers() {
  seq 1 "$MAX_CHANNELS"
}

write_dashboard_assets() {
  [[ -f "$SCRIPT_DIR/assets/dashboard/index.html" ]] || {
    echo "Missing dashboard asset: $SCRIPT_DIR/assets/dashboard/index.html" >&2
    exit 1
  }
  mkdir -p "$FILE_HTTP_ROOT"
  install -m 0644 "$SCRIPT_DIR/assets/dashboard/index.html" "$FILE_HTTP_ROOT/index.html"
  install -m 0644 "$SCRIPT_DIR/assets/dashboard/style.css" "$FILE_HTTP_ROOT/style.css"
  install -m 0644 "$SCRIPT_DIR/assets/dashboard/dashboard.js" "$FILE_HTTP_ROOT/dashboard.js"
  cat > "$FILE_HTTP_ROOT/dashboard-config.js" <<EOF
window.PDVR_CONFIG = { maxChannels: ${MAX_CHANNELS}, rtspPort: ${RTSP_PUBLIC_PORT}, hlsPort: ${HLS_PUBLIC_PORT}, webRtcEnabled: ${WEBRTC_ENABLED}, webRtcPort: ${WEBRTC_PUBLIC_PORT} };
EOF
  {
    echo "#EXTM3U"
    for ch in $(channel_numbers); do
      echo "#EXTINF:-1,Channel ${ch}"
      echo "rtsp://${HOST_IP}:${RTSP_PUBLIC_PORT}/ch${ch}"
    done
  } > "$FILE_HTTP_ROOT/playlist.m3u"
}

write_mediamtx_config() {
  cat > "$MTX_CONF" <<EOF
logLevel: warn
rtspAddress: :${RTSP_PORT}
hls: yes
hlsAddress: :${HLS_PORT}
hlsAllowOrigins: ["*"]
hlsAlwaysRemux: $( [[ "$HLS_ALWAYS_REMUX" == "1" ]] && echo "true" || echo "false" )
hlsVariant: ${HLS_VARIANT}
EOF

  if [[ "$API_ENABLED" == "1" ]]; then
    cat >> "$MTX_CONF" <<EOF
api: true
apiAddress: :${API_PORT}
apiAllowOrigins: ["*"]
EOF
  else
    cat >> "$MTX_CONF" <<EOF
api: false
EOF
  fi

  if [[ "$WEBRTC_ENABLED" == "1" ]]; then
    cat >> "$MTX_CONF" <<EOF
webrtc: true
webrtcAddress: :${WEBRTC_PORT}
webrtcAllowOrigins: ["*"]
webrtcLocalUDPAddress: :${WEBRTC_UDP_PORT}
EOF
    if [[ -n "$ADVERTISE_HOST" ]]; then
      cat >> "$MTX_CONF" <<EOF
webrtcIPsFromInterfaces: false
webrtcAdditionalHosts: [${ADVERTISE_HOST}]
EOF
    fi
  else
    cat >> "$MTX_CONF" <<EOF
webrtc: false
EOF
  fi

  echo "paths:" >> "$MTX_CONF"
  for ch in $(channel_numbers); do
    echo "  ch${ch}:" >> "$MTX_CONF"
  done
}

declare -a pids=()
declare -a core_pids=()

register_pid() {
  local pid="$1"
  local core="${2:-0}"
  pids+=("$pid")
  if [[ "$core" == "1" ]]; then
    core_pids+=("$pid")
  fi
}

if [[ "$AUTO_BUILD" == "1" ]]; then
  if [[ -f "$SCRIPT_DIR/Cargo.toml" ]] && command -v cargo >/dev/null 2>&1; then
    echo "Building pdvr-demux-rs..."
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

command -v ffmpeg >/dev/null 2>&1 || {
  echo "ffmpeg is required" >&2
  exit 1
}

if [[ "$FFMPEG_MODE" != "copy" && "$FFMPEG_MODE" != "transcode" ]]; then
  echo "Invalid FFMPEG_MODE=$FFMPEG_MODE (expected: copy or transcode)" >&2
  exit 1
fi

if [[ "$NO_RECORDINGS" != "0" && "$NO_RECORDINGS" != "1" ]]; then
  echo "NO_RECORDINGS must be 0 or 1" >&2
  exit 1
fi

if ! [[ "$RTSP_FPS" =~ ^[0-9]+$ ]] || ! [[ "$IDR_INTERVAL_SECONDS" =~ ^[0-9]+$ ]]; then
  echo "RTSP_FPS and IDR_INTERVAL_SECONDS must be integers" >&2
  exit 1
fi

if [[ "$SNAPSHOTS_ENABLED" != "0" && "$SNAPSHOTS_ENABLED" != "1" ]]; then
  echo "SNAPSHOTS_ENABLED must be 0 or 1" >&2
  exit 1
fi

if [[ "$FILE_HTTP_ENABLED" != "0" && "$FILE_HTTP_ENABLED" != "1" ]]; then
  echo "FILE_HTTP_ENABLED must be 0 or 1" >&2
  exit 1
fi
if [[ "$FILE_HTTP_ENABLED" == "1" && ! -f "$SAFE_STATIC_SERVER" ]]; then
  echo "Missing safe static server: $SAFE_STATIC_SERVER" >&2
  exit 1
fi
if [[ "$API_ENABLED" != "0" && "$API_ENABLED" != "1" ]]; then
  echo "API_ENABLED must be 0 or 1" >&2
  exit 1
fi
if [[ "$DASHBOARD_ENABLED" != "0" && "$DASHBOARD_ENABLED" != "1" ]]; then
  echo "DASHBOARD_ENABLED must be 0 or 1" >&2
  exit 1
fi
if [[ "$TELEMETRY_ENABLED" != "0" && "$TELEMETRY_ENABLED" != "1" ]]; then
  echo "TELEMETRY_ENABLED must be 0 or 1" >&2
  exit 1
fi
if [[ "$HEALTH_ENABLED" != "0" && "$HEALTH_ENABLED" != "1" ]]; then
  echo "HEALTH_ENABLED must be 0 or 1" >&2
  exit 1
fi
if [[ "$RESTART_ON_STALL" != "0" && "$RESTART_ON_STALL" != "1" ]]; then
  echo "RESTART_ON_STALL must be 0 or 1" >&2
  exit 1
fi
if [[ "$WEBRTC_ENABLED" != "0" && "$WEBRTC_ENABLED" != "1" ]]; then
  echo "WEBRTC_ENABLED must be 0 or 1" >&2
  exit 1
fi
if [[ "$HLS_ALWAYS_REMUX" != "0" && "$HLS_ALWAYS_REMUX" != "1" ]]; then
  echo "HLS_ALWAYS_REMUX must be 0 or 1" >&2
  exit 1
fi
if [[ "$SUPERVISE_CHILDREN" != "0" && "$SUPERVISE_CHILDREN" != "1" ]]; then
  echo "SUPERVISE_CHILDREN must be 0 or 1" >&2
  exit 1
fi

if ! [[ "$SNAPSHOT_INTERVAL_SECONDS" =~ ^[0-9]+$ ]] || \
   ! [[ "$SNAPSHOT_QUALITY" =~ ^[0-9]+$ ]] || \
   ! [[ "$MAX_CHANNELS" =~ ^[0-9]+$ ]] || \
   ! [[ "$RTSP_PORT" =~ ^[0-9]+$ ]] || \
   ! [[ "$RTSP_PUBLIC_PORT" =~ ^[0-9]+$ ]] || \
   ! [[ "$API_PORT" =~ ^[0-9]+$ ]] || \
   ! [[ "$API_PUBLIC_PORT" =~ ^[0-9]+$ ]] || \
   ! [[ "$HLS_PORT" =~ ^[0-9]+$ ]] || \
   ! [[ "$HLS_PUBLIC_PORT" =~ ^[0-9]+$ ]] || \
   ! [[ "$WEBRTC_PORT" =~ ^[0-9]+$ ]] || \
   ! [[ "$WEBRTC_PUBLIC_PORT" =~ ^[0-9]+$ ]] || \
   ! [[ "$WEBRTC_UDP_PORT" =~ ^[0-9]+$ ]] || \
   ! [[ "$WEBRTC_UDP_PUBLIC_PORT" =~ ^[0-9]+$ ]] || \
   ! [[ "$FILE_HTTP_PORT" =~ ^[0-9]+$ ]] || \
   ! [[ "$FILE_HTTP_PUBLIC_PORT" =~ ^[0-9]+$ ]] || \
   ! [[ "$TELEMETRY_STATUS_SECONDS" =~ ^[0-9]+$ ]] || \
   ! [[ "$TELEMETRY_INTERVAL_SECONDS" =~ ^[0-9]+$ ]] || \
   ! [[ "$TELEMETRY_INFO_INTERVAL_SECONDS" =~ ^[0-9]+$ ]] || \
   ! [[ "$HEALTH_CHECK_INTERVAL_SECONDS" =~ ^[0-9]+$ ]] || \
   ! [[ "$PACKET_STALL_SECONDS" =~ ^[0-9]+$ ]]; then
  echo "Snapshot, file HTTP, telemetry, and health timing values must be integers" >&2
  exit 1
fi
if [[ "$HLS_VARIANT" != "lowLatency" && "$HLS_VARIANT" != "fmp4" && "$HLS_VARIANT" != "mpegts" ]]; then
  echo "HLS_VARIANT must be one of: lowLatency, fmp4, mpegts" >&2
  exit 1
fi
if (( MAX_CHANNELS < 1 || MAX_CHANNELS > 64 )); then
  echo "MAX_CHANNELS must be between 1 and 64" >&2
  exit 1
fi
if (( RTSP_PORT < 1 || RTSP_PORT > 65535 || RTSP_PUBLIC_PORT < 1 || RTSP_PUBLIC_PORT > 65535 || API_PORT < 1 || API_PORT > 65535 || API_PUBLIC_PORT < 1 || API_PUBLIC_PORT > 65535 || HLS_PORT < 1 || HLS_PORT > 65535 || HLS_PUBLIC_PORT < 1 || HLS_PUBLIC_PORT > 65535 || WEBRTC_PORT < 1 || WEBRTC_PORT > 65535 || WEBRTC_PUBLIC_PORT < 1 || WEBRTC_PUBLIC_PORT > 65535 || WEBRTC_UDP_PORT < 1 || WEBRTC_UDP_PORT > 65535 || WEBRTC_UDP_PUBLIC_PORT < 1 || WEBRTC_UDP_PUBLIC_PORT > 65535 )); then
  echo "RTSP, API, HLS, and WebRTC ports must be between 1 and 65535" >&2
  exit 1
fi

if (( SNAPSHOT_INTERVAL_SECONDS < 1 )); then
  echo "SNAPSHOT_INTERVAL_SECONDS must be >= 1" >&2
  exit 1
fi

if (( SNAPSHOT_QUALITY < 2 || SNAPSHOT_QUALITY > 31 )); then
  echo "SNAPSHOT_QUALITY must be between 2 and 31" >&2
  exit 1
fi

if (( FILE_HTTP_PORT < 1 || FILE_HTTP_PORT > 65535 || FILE_HTTP_PUBLIC_PORT < 1 || FILE_HTTP_PUBLIC_PORT > 65535 )); then
  echo "FILE_HTTP_PORT must be between 1 and 65535" >&2
  exit 1
fi
if (( TELEMETRY_STATUS_SECONDS < 1 || TELEMETRY_INTERVAL_SECONDS < 1 || TELEMETRY_INFO_INTERVAL_SECONDS < 1 )); then
  echo "Telemetry timing values must be >= 1" >&2
  exit 1
fi
if (( HEALTH_CHECK_INTERVAL_SECONDS < 1 || PACKET_STALL_SECONDS < 1 )); then
  echo "Health timing values must be >= 1" >&2
  exit 1
fi

GOP_FRAMES=$(( RTSP_FPS * IDR_INTERVAL_SECONDS ))
if (( GOP_FRAMES < 1 )); then
  GOP_FRAMES=30
fi

if [[ "$SNAPSHOTS_ENABLED" == "1" ]]; then
  mkdir -p "$SNAPSHOT_DIR"
fi
if [[ "$FILE_HTTP_ENABLED" == "1" ]]; then
  command -v python3 >/dev/null 2>&1 || {
    echo "FILE_HTTP_ENABLED=1 requires python3" >&2
    exit 1
  }
  mkdir -p "$FILE_HTTP_ROOT"
fi
if [[ "$TELEMETRY_ENABLED" == "1" ]]; then
  mkdir -p "$TELEMETRY_DIR"
fi

ensure_mediamtx() {
  if [[ -n "$MEDIAMTX_BIN" ]]; then
    [[ -x "$MEDIAMTX_BIN" ]] || { echo "MEDIAMTX_BIN is not executable: $MEDIAMTX_BIN" >&2; exit 1; }
    return
  fi
  if command -v mediamtx >/dev/null 2>&1; then
    MEDIAMTX_BIN="$(command -v mediamtx)"
    return
  fi
  if [[ -x "$BIN_DIR/mediamtx" ]]; then
    MEDIAMTX_BIN="$BIN_DIR/mediamtx"
    return
  fi
  if [[ "$MEDIAMTX_DOWNLOAD" != "1" ]]; then
    echo "MediaMTX binary not found. Set MEDIAMTX_BIN, install mediamtx, or set MEDIAMTX_DOWNLOAD=1." >&2
    exit 1
  fi

  local arch tarball url tmpdir checksum_line
  case "$(uname -m)" in
    x86_64) arch="amd64" ;;
    aarch64|arm64) arch="arm64" ;;
    *)
      echo "Unsupported architecture: $(uname -m)" >&2
      exit 1
      ;;
  esac

  tarball="mediamtx_${MEDIAMTX_VERSION}_linux_${arch}.tar.gz"
  url="https://github.com/bluenviron/mediamtx/releases/download/${MEDIAMTX_VERSION}/${tarball}"

  echo "Downloading MediaMTX ${MEDIAMTX_VERSION} (${arch})..."
  tmpdir="$(mktemp -d)"
  trap 'rm -rf "$tmpdir"' RETURN
  curl -fsSL "$url" -o "$tmpdir/mediamtx.tar.gz"
  if [[ -n "$MEDIAMTX_SHA256" ]]; then
    printf '%s  %s\n' "$MEDIAMTX_SHA256" "$tmpdir/mediamtx.tar.gz" | sha256sum -c -
  else
    curl -fsSL "https://github.com/bluenviron/mediamtx/releases/download/${MEDIAMTX_VERSION}/checksums.sha256" -o "$tmpdir/checksums.sha256"
    checksum_line="$(grep "${tarball//./\\.}\$" "$tmpdir/checksums.sha256" | head -n1)"
    [[ -n "$checksum_line" ]] || { echo "No checksum found for $tarball" >&2; exit 1; }
    checksum="$(awk '{print $1}' <<< "$checksum_line")"
    printf '%s  %s\n' "$checksum" "$tmpdir/mediamtx.tar.gz" | sha256sum -c -
  fi
  tar -xzf "$tmpdir/mediamtx.tar.gz" -C "$tmpdir"
  MEDIAMTX_BIN="$BIN_DIR/mediamtx"
  install -m 755 "$tmpdir/mediamtx" "$MEDIAMTX_BIN"
  trap - RETURN
  rm -rf "$tmpdir"
}

ensure_mediamtx

for ch in $(channel_numbers); do
  fifo="$FIFO_DIR/ch${ch}.h264"
  if [[ -p "$fifo" ]]; then
    continue
  fi
  rm -f "$fifo"
  mkfifo "$fifo"
done

write_mediamtx_config

# shellcheck disable=SC2329
cleanup() {
  local exit_code="${1:-0}"
  trap - EXIT INT TERM
  terminate_pid() {
    local pid="$1" child
    while read -r child; do
      [[ -n "$child" ]] || continue
      terminate_pid "$child"
    done < <(pgrep -P "$pid" 2>/dev/null || true)
    kill "$pid" >/dev/null 2>&1 || true
  }
  for pid in "${pids[@]:-}"; do
    terminate_pid "$pid"
  done
  wait >/dev/null 2>&1 || true
  if (( exit_code != 0 )); then
    exit "$exit_code"
  fi
}
trap 'cleanup 0' EXIT
trap 'cleanup 143' TERM
trap 'cleanup 130' INT

"$MEDIAMTX_BIN" "$MTX_CONF" >"$LOG_DIR/mediamtx.log" 2>&1 &
register_pid "$!" 1

for ch in $(channel_numbers); do
  (
    while true; do
      if [[ "$FFMPEG_MODE" == "copy" ]]; then
        ffmpeg -hide_banner -loglevel error \
          -fflags +nobuffer -flags low_delay \
          -use_wallclock_as_timestamps 1 \
          -f h264 -i "$FIFO_DIR/ch${ch}.h264" \
          -an -c:v copy -bsf:v dump_extra \
          -muxdelay 0.1 -muxpreload 0 \
          -f rtsp -rtsp_transport tcp \
          "rtsp://127.0.0.1:${RTSP_PORT}/ch${ch}" || true
      else
        ffmpeg -hide_banner -loglevel error \
          -fflags +genpts+nobuffer -flags low_delay \
          -use_wallclock_as_timestamps 1 \
          -f h264 -i "$FIFO_DIR/ch${ch}.h264" \
          -an -c:v libx264 -preset veryfast -tune zerolatency \
          -pix_fmt yuv420p -profile:v baseline -level:v 4.0 \
          -r "$RTSP_FPS" \
          -g "$GOP_FRAMES" -keyint_min "$GOP_FRAMES" -sc_threshold 0 \
          -x264-params "repeat-headers=1:aud=1" \
          -f rtsp -rtsp_transport tcp \
          "rtsp://127.0.0.1:${RTSP_PORT}/ch${ch}" || true
      fi
      sleep 1
    done
  ) >"$LOG_DIR/ffmpeg_ch${ch}.log" 2>&1 &
  register_pid "$!" 1
done

if [[ "$SNAPSHOTS_ENABLED" == "1" ]]; then
  for ch in $(channel_numbers); do
    (
      while true; do
        ffmpeg -hide_banner -loglevel error \
          -rtsp_transport tcp \
          -fflags +genpts+nobuffer -flags low_delay \
          -i "rtsp://127.0.0.1:${RTSP_PORT}/ch${ch}" \
          -an -vf "fps=1/${SNAPSHOT_INTERVAL_SECONDS}" \
          -q:v "$SNAPSHOT_QUALITY" -update 1 -y \
          "$SNAPSHOT_DIR/ch${ch}.jpg" || true
        sleep 1
      done
    ) >"$LOG_DIR/snapshot_ch${ch}.log" 2>&1 &
    register_pid "$!"
  done
fi

if [[ -z "$ADVERTISE_HOST" ]]; then
  HOST_IP="$(hostname -I 2>/dev/null | awk '{print $1}')"
  HOST_IP="${HOST_IP:-127.0.0.1}"
else
  HOST_IP="$ADVERTISE_HOST"
fi

if [[ "$FILE_HTTP_ENABLED" == "1" && "$DASHBOARD_ENABLED" == "1" ]]; then
  write_dashboard_assets
fi

if [[ "$FILE_HTTP_ENABLED" == "1" ]]; then
  (
    while true; do
      python3 "$SAFE_STATIC_SERVER" \
        --directory "$FILE_HTTP_ROOT" \
        --port "$FILE_HTTP_PORT" \
        --bind "$FILE_HTTP_BIND" || true
      sleep 1
    done
  ) >"$LOG_DIR/file_http.log" 2>&1 &
  register_pid "$!"
fi

echo "RTSP rebroadcast ready (channels 1-${MAX_CHANNELS})"
echo "Main URL source: $URL"
echo "FFmpeg publish mode: $FFMPEG_MODE"
if [[ "$NO_RECORDINGS" == "1" ]]; then
  echo "Recording files: disabled"
fi
if [[ "$FFMPEG_MODE" == "transcode" ]]; then
  echo "Transcode tune: fps=$RTSP_FPS idr_interval=${IDR_INTERVAL_SECONDS}s gop=$GOP_FRAMES"
fi
if [[ "$SNAPSHOTS_ENABLED" == "1" ]]; then
  echo "Snapshots enabled: every ${SNAPSHOT_INTERVAL_SECONDS}s -> $SNAPSHOT_DIR/ch*.jpg"
fi
if [[ "$FILE_HTTP_ENABLED" == "1" ]]; then
  echo "File HTTP endpoint: http://${HOST_IP}:${FILE_HTTP_PUBLIC_PORT}/"
  echo "Snapshot URL example: http://${HOST_IP}:${FILE_HTTP_PUBLIC_PORT}/snapshots/ch1.jpg"
  if [[ "$DASHBOARD_ENABLED" == "1" ]]; then
    echo "Browser dashboard: http://${HOST_IP}:${FILE_HTTP_PUBLIC_PORT}/"
  else
    echo "Dashboard disabled: enable DASHBOARD_ENABLED=1 for a viewer landing page on ${FILE_HTTP_PORT}"
  fi
fi
if [[ "$API_ENABLED" == "1" ]]; then
  echo "MediaMTX API: http://${HOST_IP}:${API_PUBLIC_PORT}/"
fi
if [[ "$TELEMETRY_ENABLED" == "1" ]]; then
  echo "Telemetry JSON: $TELEMETRY_DIR/current.json"
  echo "Health policy: enabled=$HEALTH_ENABLED packet_stall=${PACKET_STALL_SECONDS}s restart_on_stall=$RESTART_ON_STALL"
  if [[ "$FILE_HTTP_ENABLED" == "1" && "$FILE_HTTP_ROOT" == "$PUBLIC_DIR" ]]; then
    echo "Telemetry URL example: http://${HOST_IP}:${FILE_HTTP_PUBLIC_PORT}/telemetry/current.json"
  fi
fi
if [[ "$WEBRTC_ENABLED" == "1" ]]; then
  echo "WebRTC page example: http://${HOST_IP}:${WEBRTC_PUBLIC_PORT}/ch1"
fi
echo "RTSP examples:"
echo "  rtsp://${HOST_IP}:${RTSP_PUBLIC_PORT}/ch1"
echo "  rtsp://${HOST_IP}:${RTSP_PUBLIC_PORT}/ch${MAX_CHANNELS}"
echo "HLS page example: http://${HOST_IP}:${HLS_PUBLIC_PORT}/ch1/"
echo "HLS playlist example: http://${HOST_IP}:${HLS_PUBLIC_PORT}/ch1/index.m3u8"
echo

args=(
  --url "$URL"
  --user "$DVR_USER"
  --password "$DVR_PASS"
  --out-dir "$REC_DIR"
  --pipe-dir "$FIFO_DIR"
  --max-channels "$MAX_CHANNELS"
  --duration "$DURATION"
)

if [[ "$NO_RECORDINGS" == "1" ]]; then
  args+=(--no-recordings)
  rm -f "$REC_DIR"/ch*.h264 2>/dev/null || true
fi

if [[ "$VERBOSE" == "1" ]]; then
  args+=(--verbose)
fi

if [[ "$TELEMETRY_ENABLED" == "1" ]]; then
  args+=(
    --telemetry-dir "$TELEMETRY_DIR"
    --telemetry-status-seconds "$TELEMETRY_STATUS_SECONDS"
    --telemetry-interval-seconds "$TELEMETRY_INTERVAL_SECONDS"
    --telemetry-info-interval-seconds "$TELEMETRY_INFO_INTERVAL_SECONDS"
    --health-check-interval-seconds "$HEALTH_CHECK_INTERVAL_SECONDS"
  )
  if [[ "$HEALTH_ENABLED" == "1" ]]; then
    args+=(--health-enabled)
  else
    args+=(--health-disabled)
  fi
fi

args+=(
  --packet-stall-seconds "$PACKET_STALL_SECONDS"
)

if [[ "$RESTART_ON_STALL" == "1" ]]; then
  args+=(--restart-on-stall)
fi

"$BIN" "${args[@]}" &
demux_pid="$!"
register_pid "$demux_pid" 1

if [[ "$SUPERVISE_CHILDREN" == "1" ]]; then
  while true; do
    for pid in "${core_pids[@]}"; do
      if ! kill -0 "$pid" >/dev/null 2>&1; then
        if wait "$pid"; then status=0; else status=$?; fi
        echo "Core process exited: pid=$pid status=$status" >&2
        exit "$status"
      fi
    done
    sleep 1
  done
fi

wait "$demux_pid"
