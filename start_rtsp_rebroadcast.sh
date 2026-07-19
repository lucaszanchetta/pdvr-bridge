#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN="${BIN:-$SCRIPT_DIR/pdvr-demux-rs}"
if [[ ! -x "$BIN" ]]; then
  BIN="$SCRIPT_DIR/target/release/pdvr-demux-rs"
fi
BIN_DIR="$SCRIPT_DIR/bin"
MEDIAMTX_BIN="$BIN_DIR/mediamtx"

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
API_ENABLED="${API_ENABLED:-0}" # 0|1
API_PORT="${API_PORT:-9997}"
HLS_PORT="${HLS_PORT:-8888}"
WEBRTC_ENABLED="${WEBRTC_ENABLED:-0}" # 0|1
WEBRTC_PORT="${WEBRTC_PORT:-8889}"
WEBRTC_UDP_PORT="${WEBRTC_UDP_PORT:-8189}"
HLS_ALWAYS_REMUX="${HLS_ALWAYS_REMUX:-1}" # 0|1
HLS_VARIANT="${HLS_VARIANT:-lowLatency}" # lowLatency|fmp4|mpegts
RUN_DIR="${RUN_DIR:-/tmp/pdvr_rtsp}"
LOG_DIR="${LOG_DIR:-$RUN_DIR/logs}"
ADVERTISE_HOST="${ADVERTISE_HOST:-}"
SNAPSHOTS_ENABLED="${SNAPSHOTS_ENABLED:-0}" # 0|1
SNAPSHOT_INTERVAL_SECONDS="${SNAPSHOT_INTERVAL_SECONDS:-2}"
SNAPSHOT_QUALITY="${SNAPSHOT_QUALITY:-2}"   # JPEG quality scale: 2(best)-31(worst)
SNAPSHOT_DIR="${SNAPSHOT_DIR:-$RUN_DIR/snapshots}"
FILE_HTTP_ENABLED="${FILE_HTTP_ENABLED:-0}" # 0|1
FILE_HTTP_PORT="${FILE_HTTP_PORT:-8890}"
FILE_HTTP_BIND="${FILE_HTTP_BIND:-0.0.0.0}"
FILE_HTTP_ROOT="${FILE_HTTP_ROOT:-$RUN_DIR}"
DASHBOARD_ENABLED="${DASHBOARD_ENABLED:-0}" # 0|1
SUPERVISE_CHILDREN="${SUPERVISE_CHILDREN:-0}" # 0|1
TELEMETRY_ENABLED="${TELEMETRY_ENABLED:-1}" # 0|1
TELEMETRY_DIR="${TELEMETRY_DIR:-$RUN_DIR/telemetry}"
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

mkdir -p "$BIN_DIR" "$FIFO_DIR" "$REC_DIR" "$LOG_DIR"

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
  local host_js
  mkdir -p "$FILE_HTTP_ROOT"

  cat > "$FILE_HTTP_ROOT/index.html" <<EOF
<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>PDVR Viewer</title>
  <style>
    :root {
      color-scheme: dark;
      --bg: #0c1117;
      --panel: #121a23;
      --panel-border: #223244;
      --text: #edf3f8;
      --muted: #97a8b8;
      --accent: #4ad7a6;
      --accent-soft: rgba(74, 215, 166, 0.14);
    }
    * { box-sizing: border-box; }
    body {
      margin: 0;
      font-family: "Segoe UI", Tahoma, Geneva, Verdana, sans-serif;
      background:
        radial-gradient(circle at top, rgba(74, 215, 166, 0.14), transparent 32rem),
        linear-gradient(180deg, #0c1117 0%, #06090d 100%);
      color: var(--text);
    }
    main {
      max-width: 1500px;
      margin: 0 auto;
      padding: 1.5rem;
    }
    .hero {
      display: grid;
      gap: 1rem;
      padding: 1.5rem;
      border: 1px solid var(--panel-border);
      background: rgba(18, 26, 35, 0.88);
      border-radius: 1rem;
      box-shadow: 0 24px 80px rgba(0, 0, 0, 0.28);
    }
    h1 {
      margin: 0;
      font-size: clamp(1.8rem, 4vw, 2.8rem);
      letter-spacing: 0.04em;
    }
    p, li, a {
      color: var(--muted);
    }
    a {
      text-decoration: none;
    }
    a:hover {
      color: var(--text);
    }
    .meta {
      display: flex;
      flex-wrap: wrap;
      gap: 0.75rem;
    }
    .pill {
      border: 1px solid var(--panel-border);
      background: var(--accent-soft);
      color: var(--text);
      border-radius: 999px;
      padding: 0.35rem 0.8rem;
      font-size: 0.95rem;
    }
    .links {
      display: flex;
      flex-wrap: wrap;
      gap: 0.75rem;
    }
    .links a {
      display: inline-flex;
      align-items: center;
      padding: 0.75rem 1rem;
      border-radius: 0.85rem;
      border: 1px solid var(--panel-border);
      background: rgba(255, 255, 255, 0.04);
    }
    .grid {
      display: grid;
      gap: 1rem;
      margin-top: 1.5rem;
      grid-template-columns: repeat(auto-fit, minmax(320px, 1fr));
    }
    .card {
      display: grid;
      gap: 0.85rem;
      border: 1px solid var(--panel-border);
      background: rgba(18, 26, 35, 0.92);
      border-radius: 1rem;
      padding: 1rem;
    }
    .card-header {
      display: flex;
      justify-content: space-between;
      align-items: baseline;
      gap: 1rem;
    }
    .card h2 {
      margin: 0;
      font-size: 1.1rem;
      color: var(--text);
    }
    .player {
      position: relative;
      width: 100%;
      aspect-ratio: 16 / 9;
      border-radius: 0.8rem;
      overflow: hidden;
      background: #000;
    }
    .player video,
    iframe {
      width: 100%;
      height: 100%;
      border: 0;
      background: #000;
    }
    .player-status {
      position: absolute;
      inset: auto 0 0 0;
      padding: 0.65rem 0.8rem;
      background: linear-gradient(180deg, transparent 0%, rgba(0, 0, 0, 0.78) 100%);
      color: #f6fbff;
      font-size: 0.85rem;
      pointer-events: none;
    }
    .player-status[data-state="hidden"] {
      display: none;
    }
    .card-links {
      display: flex;
      flex-wrap: wrap;
      gap: 0.7rem;
      font-size: 0.92rem;
    }
    code {
      font-family: "SFMono-Regular", ui-monospace, monospace;
      color: var(--text);
    }
    .hint {
      margin-top: 1rem;
      font-size: 0.95rem;
    }
  </style>
</head>
<body>
  <main>
    <section class="hero">
      <div>
        <h1>PDVR Browser Dashboard</h1>
        <p>Live browser viewing for older Digimerge, FLIR, and similar DVRs that expose the same <code>monitor.cgi</code> stream format.</p>
      </div>
      <div class="meta">
        <span class="pill">Channels: ${MAX_CHANNELS}</span>
        <span class="pill">RTSP port: ${RTSP_PORT}</span>
        <span class="pill">HLS port: ${HLS_PORT}</span>
        <span class="pill">Telemetry: /telemetry/current.json</span>
      </div>
      <div class="links">
        <a href="/telemetry/current.json" target="_blank" rel="noreferrer">Telemetry JSON</a>
        <a href="/playlist.m3u" target="_blank" rel="noreferrer">RTSP Playlist</a>
      </div>
      <p class="hint">Each tile below prefers direct HLS playback on browsers with native support and falls back to the MediaMTX HLS page elsewhere. For NVR apps, Home Assistant, VLC, or ffplay, use the RTSP links shown inside each card.</p>
    </section>
    <section class="grid" id="grid"></section>
  </main>
  <script>
    const maxChannels = ${MAX_CHANNELS};
    const host = window.location.hostname || "127.0.0.1";
    const hlsPort = ${HLS_PORT};
    const rtspPort = ${RTSP_PORT};
    const webRtcEnabled = ${WEBRTC_ENABLED};
    const webRtcPort = ${WEBRTC_PORT};
    const grid = document.getElementById("grid");
    const supportsNativeHls = (() => {
      const video = document.createElement("video");
      return Boolean(
        video.canPlayType("application/vnd.apple.mpegurl") ||
        video.canPlayType("application/x-mpegURL"),
      );
    })();

    const setStatus = (node, message) => {
      if (!message) {
        node.textContent = "";
        node.dataset.state = "hidden";
        return;
      }
      node.textContent = message;
      node.dataset.state = "visible";
    };

    const createNativeHlsPlayer = (container, playlistUrl, channelLabel) => {
      const video = document.createElement("video");
      const status = document.createElement("div");
      status.className = "player-status";
      status.dataset.state = "hidden";

      video.controls = true;
      video.autoplay = true;
      video.muted = true;
      video.playsInline = true;
      video.setAttribute("aria-label", channelLabel + " live stream");

      video.addEventListener("loadeddata", () => {
        setStatus(status, "");
      });

      video.addEventListener("error", () => {
        setStatus(status, "Playback error. Open the HLS page for this channel.");
      });

      video.addEventListener("stalled", () => {
        setStatus(status, "Stream stalled. Retrying…");
      });

      video.addEventListener("waiting", () => {
        setStatus(status, "Waiting for live video…");
      });

      video.addEventListener("playing", () => {
        setStatus(status, "");
      });

      video.src = playlistUrl;
      const playPromise = video.play();
      if (playPromise && typeof playPromise.catch === "function") {
        playPromise.catch(() => {
          setStatus(status, "Autoplay blocked. Use controls to start playback.");
        });
      }

      container.appendChild(video);
      container.appendChild(status);
    };

    const createIframePlayer = (container, hlsUrl, channelLabel) => {
      const iframe = document.createElement("iframe");
      iframe.loading = "lazy";
      iframe.src = hlsUrl + "?controls=1&muted=1&autoplay=1&playsinline=1";
      iframe.title = channelLabel;
      container.appendChild(iframe);
    };

    for (let ch = 1; ch <= maxChannels; ch += 1) {
      const hlsUrl = "http://" + host + ":" + hlsPort + "/ch" + ch;
      const playlistUrl = hlsUrl + "/index.m3u8";
      const rtspUrl = "rtsp://" + host + ":" + rtspPort + "/ch" + ch;
      const webRtcUrl = "http://" + host + ":" + webRtcPort + "/ch" + ch;
      const card = document.createElement("article");
      const player = document.createElement("div");
      const channelLabel = "Channel " + ch;
      card.className = "card";
      player.className = "player";
      card.innerHTML =
        '<div class="card-header"><h2>' + channelLabel + '</h2><code>' + rtspUrl + '</code></div>' +
        '<div class="card-links">' +
        '<a href="' + hlsUrl + '" target="_blank" rel="noreferrer">Open HLS page</a>' +
        '<a href="' + playlistUrl + '" target="_blank" rel="noreferrer">Open HLS playlist</a>' +
        (webRtcEnabled ? '<a href="' + webRtcUrl + '" target="_blank" rel="noreferrer">Open WebRTC page</a>' : '') +
        "</div>";
      if (supportsNativeHls) {
        createNativeHlsPlayer(player, playlistUrl, channelLabel);
      } else {
        createIframePlayer(player, hlsUrl, channelLabel);
      }
      card.insertBefore(player, card.querySelector(".card-links"));
      grid.appendChild(card);
    }
  </script>
</body>
</html>
EOF

  {
    echo "#EXTM3U"
    for ch in $(channel_numbers); do
      echo "#EXTINF:-1,Channel ${ch}"
      echo "rtsp://${HOST_IP}:${RTSP_PORT}/ch${ch}"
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
   ! [[ "$API_PORT" =~ ^[0-9]+$ ]] || \
   ! [[ "$HLS_PORT" =~ ^[0-9]+$ ]] || \
   ! [[ "$WEBRTC_PORT" =~ ^[0-9]+$ ]] || \
   ! [[ "$WEBRTC_UDP_PORT" =~ ^[0-9]+$ ]] || \
   ! [[ "$FILE_HTTP_PORT" =~ ^[0-9]+$ ]] || \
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
if (( RTSP_PORT < 1 || RTSP_PORT > 65535 || API_PORT < 1 || API_PORT > 65535 || HLS_PORT < 1 || HLS_PORT > 65535 || WEBRTC_PORT < 1 || WEBRTC_PORT > 65535 || WEBRTC_UDP_PORT < 1 || WEBRTC_UDP_PORT > 65535 )); then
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

if (( FILE_HTTP_PORT < 1 || FILE_HTTP_PORT > 65535 )); then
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
  if [[ -x "$MEDIAMTX_BIN" ]]; then
    return
  fi

  local os arch tag version tarball url tmpdir
  os="linux"
  case "$(uname -m)" in
    x86_64) arch="amd64" ;;
    aarch64|arm64) arch="arm64" ;;
    *)
      echo "Unsupported architecture: $(uname -m)" >&2
      exit 1
      ;;
  esac

  tag="${MEDIAMTX_VERSION:-}"
  if [[ -z "$tag" ]]; then
    tag="$(curl -fsSL https://api.github.com/repos/bluenviron/mediamtx/releases/latest | sed -n 's/.*"tag_name": "\([^"]*\)".*/\1/p' | head -n1)"
  fi
  if [[ -z "$tag" ]]; then
    echo "Failed to resolve MediaMTX version" >&2
    exit 1
  fi

  version="${tag#v}"
  tarball="mediamtx_${tag}_${os}_${arch}.tar.gz"
  url="https://github.com/bluenviron/mediamtx/releases/download/${tag}/${tarball}"

  echo "Downloading MediaMTX ${tag} (${arch})..."
  tmpdir="$(mktemp -d)"
  curl -fsSL "$url" -o "$tmpdir/mediamtx.tar.gz"
  tar -xzf "$tmpdir/mediamtx.tar.gz" -C "$tmpdir"
  install -m 755 "$tmpdir/mediamtx" "$MEDIAMTX_BIN"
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

cleanup() {
  trap - EXIT INT TERM
  for pid in "${pids[@]:-}"; do
    kill "$pid" >/dev/null 2>&1 || true
  done
  wait >/dev/null 2>&1 || true
}
trap cleanup EXIT INT TERM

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
      cd "$FILE_HTTP_ROOT"
      python3 -m http.server "$FILE_HTTP_PORT" --bind "$FILE_HTTP_BIND" || true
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
  echo "File HTTP endpoint: http://${HOST_IP}:${FILE_HTTP_PORT}/"
  echo "Snapshot URL example: http://${HOST_IP}:${FILE_HTTP_PORT}/snapshots/ch1.jpg"
  if [[ "$DASHBOARD_ENABLED" == "1" ]]; then
    echo "Browser dashboard: http://${HOST_IP}:${FILE_HTTP_PORT}/"
  else
    echo "Dashboard disabled: enable DASHBOARD_ENABLED=1 for a viewer landing page on ${FILE_HTTP_PORT}"
  fi
fi
if [[ "$API_ENABLED" == "1" ]]; then
  echo "MediaMTX API: http://${HOST_IP}:${API_PORT}/"
fi
if [[ "$TELEMETRY_ENABLED" == "1" ]]; then
  echo "Telemetry JSON: $TELEMETRY_DIR/current.json"
  echo "Health policy: enabled=$HEALTH_ENABLED packet_stall=${PACKET_STALL_SECONDS}s restart_on_stall=$RESTART_ON_STALL"
  if [[ "$FILE_HTTP_ENABLED" == "1" && "$FILE_HTTP_ROOT" == "$RUN_DIR" ]]; then
    echo "Telemetry URL example: http://${HOST_IP}:${FILE_HTTP_PORT}/telemetry/current.json"
  fi
fi
if [[ "$WEBRTC_ENABLED" == "1" ]]; then
  echo "WebRTC page example: http://${HOST_IP}:${WEBRTC_PORT}/ch1"
fi
echo "RTSP examples:"
echo "  rtsp://${HOST_IP}:${RTSP_PORT}/ch1"
echo "  rtsp://${HOST_IP}:${RTSP_PORT}/ch${MAX_CHANNELS}"
echo "HLS page example: http://${HOST_IP}:${HLS_PORT}/ch1/"
echo "HLS playlist example: http://${HOST_IP}:${HLS_PORT}/ch1/index.m3u8"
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

if [[ "$SUPERVISE_CHILDREN" == "1" ]]; then
  "$BIN" "${args[@]}" &
  register_pid "$!" 1

  while true; do
    for pid in "${core_pids[@]}"; do
      if ! kill -0 "$pid" >/dev/null 2>&1; then
        wait "$pid"
        status=$?
        echo "Core process exited: pid=$pid status=$status" >&2
        exit "$status"
      fi
    done
    sleep 1
  done
fi

exec "$BIN" "${args[@]}"
