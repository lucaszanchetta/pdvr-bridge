#!/usr/bin/env bash
set -euo pipefail

# Deploy pdvr-demux-rs RTSP rebroadcast as a systemd service on Ubuntu.
# Default target: channels 1-6 only.

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SERVICE_NAME="${SERVICE_NAME:-pdvr-demux-rs}"
INSTALL_DIR="${INSTALL_DIR:-/opt/pdvr-demux-rs}"
UNIT_PATH="/etc/systemd/system/${SERVICE_NAME}.service"
ENV_PATH="/etc/default/${SERVICE_NAME}"
LOGROTATE_PATH="/etc/logrotate.d/${SERVICE_NAME}"
RUNTIME_DIR="/var/lib/${SERVICE_NAME}"
LOG_DIR="/var/log/${SERVICE_NAME}"
SERVICE_USER="${SERVICE_USER:-${SUDO_USER:-$USER}}"
SERVICE_GROUP="${SERVICE_GROUP:-$SERVICE_USER}"
BUILD_BINARY="${BUILD_BINARY:-1}"
INSTALL_DEPS="${INSTALL_DEPS:-1}"
OVERWRITE_ENV="${OVERWRITE_ENV:-0}"
CLEAN_FIRST="${CLEAN_FIRST:-0}"
ADVERTISE_HOST_DEFAULT="${ADVERTISE_HOST_DEFAULT:-}"
ENABLE_SERVICE="${ENABLE_SERVICE:-0}"
START_SERVICE="${START_SERVICE:-0}"

BIN_SRC="$REPO_DIR/target/release/pdvr-demux-rs"
LAUNCHER_SRC="$REPO_DIR/start_rtsp_rebroadcast.sh"

as_root() {
  if [[ "$(id -u)" -eq 0 ]]; then
    "$@"
  else
    sudo "$@"
  fi
}

need_cmd() {
  command -v "$1" >/dev/null 2>&1 || {
    echo "Missing required command: $1" >&2
    exit 1
  }
}

clean_existing_install() {
  echo "Removing any existing ${SERVICE_NAME} service/install..."
  as_root systemctl disable --now "${SERVICE_NAME}.service" >/dev/null 2>&1 || true
  as_root rm -f "$UNIT_PATH"
  as_root rm -f "$ENV_PATH"
  as_root rm -f "$LOGROTATE_PATH"
  as_root rm -rf "$INSTALL_DIR"
  as_root rm -rf "$RUNTIME_DIR"
  as_root rm -rf "$LOG_DIR"
  as_root systemctl daemon-reload
  as_root systemctl reset-failed >/dev/null 2>&1 || true
}

if [[ ! -f /etc/os-release ]]; then
  echo "Cannot detect OS (missing /etc/os-release)." >&2
  exit 1
fi

# shellcheck disable=SC1091
source /etc/os-release
if [[ "${ID:-}" != "ubuntu" ]]; then
  echo "Warning: this deploy script targets Ubuntu; detected ID=${ID:-unknown}. Continuing."
fi

need_cmd systemctl
need_cmd install
need_cmd tee
need_cmd awk

if [[ "$CLEAN_FIRST" == "1" ]]; then
  clean_existing_install
fi

if [[ "$INSTALL_DEPS" == "1" ]]; then
  echo "Installing runtime dependencies (curl, ffmpeg, tar, ca-certificates)..."
  as_root apt-get update -y >/dev/null
  as_root apt-get install -y curl ffmpeg tar ca-certificates >/dev/null
fi

if [[ ! -f "$LAUNCHER_SRC" ]]; then
  echo "Missing launcher script: $LAUNCHER_SRC" >&2
  exit 1
fi

if [[ "$BUILD_BINARY" == "1" ]]; then
  need_cmd cargo
  echo "Building release binary..."
  cargo build --release --manifest-path "$REPO_DIR/Cargo.toml" >/dev/null
fi

if [[ ! -x "$BIN_SRC" ]]; then
  echo "Binary not found: $BIN_SRC" >&2
  echo "Build first with: cargo build --release" >&2
  exit 1
fi

echo "Installing files into $INSTALL_DIR ..."
as_root install -d -m 0755 "$INSTALL_DIR"
as_root install -d -m 0755 "$INSTALL_DIR/bin"
as_root install -m 0755 "$BIN_SRC" "$INSTALL_DIR/pdvr-demux-rs"
as_root install -m 0755 "$LAUNCHER_SRC" "$INSTALL_DIR/start_rtsp_rebroadcast.sh"

# Ensure runtime user/group exist if explicitly provided and non-default may need pre-creation.
if ! getent passwd "$SERVICE_USER" >/dev/null 2>&1; then
  echo "Service user '$SERVICE_USER' does not exist." >&2
  echo "Create it first or set SERVICE_USER to an existing account." >&2
  exit 1
fi
if ! getent group "$SERVICE_GROUP" >/dev/null 2>&1; then
  echo "Service group '$SERVICE_GROUP' does not exist." >&2
  echo "Create it first or set SERVICE_GROUP to an existing group." >&2
  exit 1
fi

as_root chown -R "$SERVICE_USER:$SERVICE_GROUP" "$INSTALL_DIR"

as_root install -d -m 0755 "$RUNTIME_DIR"
as_root chown -R "$SERVICE_USER:$SERVICE_GROUP" "$RUNTIME_DIR"

as_root install -d -m 0755 "$LOG_DIR"
as_root chown -R "$SERVICE_USER:$SERVICE_GROUP" "$LOG_DIR"

if [[ ! -f "$ENV_PATH" || "$OVERWRITE_ENV" == "1" ]]; then
  echo "Writing environment file: $ENV_PATH"
  as_root tee "$ENV_PATH" >/dev/null <<EOF
# ${SERVICE_NAME} environment
# Edit these values to match your DVR.
DVR_HOST=
DVR_USER=
DVR_PASS=

# Channels 1-6 only
CHANNEL_MASK=003F
MAX_CHANNELS=6
AUDIO_MASK=0000

# 0 = run forever
DURATION=0
VERBOSE=0
AUTO_BUILD=0
NO_RECORDINGS=1

# RTSP/HLS endpoints exposed by rebroadcast host
RTSP_PORT=8554
API_PORT=9997
HLS_PORT=8888
# Set to the host or DNS name clients should use.
# Leave empty to auto-detect with hostname -I.
ADVERTISE_HOST=${ADVERTISE_HOST_DEFAULT}

# Optional: periodic per-channel JPEG snapshots
SNAPSHOTS_ENABLED=0
SNAPSHOT_INTERVAL_SECONDS=2
SNAPSHOT_QUALITY=2

# Optional: simple HTTP file server for snapshots and the browser dashboard
FILE_HTTP_ENABLED=0
FILE_HTTP_PORT=8890
FILE_HTTP_BIND=0.0.0.0
DASHBOARD_ENABLED=1
# FILE_HTTP_ROOT defaults to RUN_DIR when unset.

# DVR diagnostics JSON under RUN_DIR/telemetry
TELEMETRY_ENABLED=1
TELEMETRY_STATUS_SECONDS=3
TELEMETRY_INTERVAL_SECONDS=5
TELEMETRY_INFO_INTERVAL_SECONDS=600
HEALTH_ENABLED=1
HEALTH_CHECK_INTERVAL_SECONDS=30
PACKET_STALL_SECONDS=15
RESTART_ON_STALL=0

# Runtime state
RUN_DIR=${RUNTIME_DIR}
LOG_DIR=${LOG_DIR}
EOF
else
  echo "Keeping existing environment file: $ENV_PATH"
fi

if ! as_root grep -q '^LOG_DIR=' "$ENV_PATH"; then
  echo "Appending LOG_DIR to existing env file: $ENV_PATH"
  as_root tee -a "$ENV_PATH" >/dev/null <<EOF
LOG_DIR=${LOG_DIR}
EOF
fi

if ! as_root grep -q '^ADVERTISE_HOST=' "$ENV_PATH"; then
  echo "Appending ADVERTISE_HOST to existing env file: $ENV_PATH"
  as_root tee -a "$ENV_PATH" >/dev/null <<EOF
ADVERTISE_HOST=${ADVERTISE_HOST_DEFAULT}
EOF
fi

if ! as_root grep -q '^FILE_HTTP_ENABLED=' "$ENV_PATH"; then
  echo "Appending file HTTP defaults to existing env file: $ENV_PATH"
  as_root tee -a "$ENV_PATH" >/dev/null <<EOF
FILE_HTTP_ENABLED=0
FILE_HTTP_PORT=8890
FILE_HTTP_BIND=0.0.0.0
EOF
fi

if ! as_root grep -q '^DASHBOARD_ENABLED=' "$ENV_PATH"; then
  echo "Appending dashboard default to existing env file: $ENV_PATH"
  as_root tee -a "$ENV_PATH" >/dev/null <<EOF
DASHBOARD_ENABLED=1
EOF
fi

if ! as_root grep -q '^TELEMETRY_ENABLED=' "$ENV_PATH"; then
  echo "Appending telemetry defaults to existing env file: $ENV_PATH"
  as_root tee -a "$ENV_PATH" >/dev/null <<EOF
TELEMETRY_ENABLED=1
TELEMETRY_STATUS_SECONDS=3
TELEMETRY_INTERVAL_SECONDS=5
TELEMETRY_INFO_INTERVAL_SECONDS=600
EOF
fi

if ! as_root grep -q '^HEALTH_ENABLED=' "$ENV_PATH"; then
  echo "Appending health defaults to existing env file: $ENV_PATH"
  as_root tee -a "$ENV_PATH" >/dev/null <<EOF
HEALTH_ENABLED=1
HEALTH_CHECK_INTERVAL_SECONDS=30
PACKET_STALL_SECONDS=15
RESTART_ON_STALL=0
EOF
fi

echo "Writing systemd unit: $UNIT_PATH"
as_root tee "$UNIT_PATH" >/dev/null <<EOF
[Unit]
Description=PDVR Demux + RTSP Rebroadcast (channels 1-6)
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=${SERVICE_USER}
Group=${SERVICE_GROUP}
WorkingDirectory=${INSTALL_DIR}
Environment=BIN=${INSTALL_DIR}/pdvr-demux-rs
EnvironmentFile=-${ENV_PATH}
ExecStart=${INSTALL_DIR}/start_rtsp_rebroadcast.sh
Restart=always
RestartSec=3
TimeoutStopSec=20
KillMode=control-group
SyslogIdentifier=${SERVICE_NAME}
StandardOutput=journal
StandardError=journal

[Install]
WantedBy=multi-user.target
EOF

echo "Writing logrotate policy: $LOGROTATE_PATH"
as_root tee "$LOGROTATE_PATH" >/dev/null <<EOF
${LOG_DIR}/*.log {
    daily
    rotate 14
    compress
    delaycompress
    missingok
    notifempty
    copytruncate
    su ${SERVICE_USER} ${SERVICE_GROUP}
}
EOF

echo "Reloading service metadata..."
as_root systemctl daemon-reload

if [[ "$ENABLE_SERVICE" == "1" ]]; then
  echo "Enabling service..."
  as_root systemctl enable "${SERVICE_NAME}.service"
else
  echo "Service not enabled. Set ENABLE_SERVICE=1 to enable it during deploy."
fi

if [[ "$START_SERVICE" == "1" ]]; then
  echo "Starting service..."
  as_root systemctl start "${SERVICE_NAME}.service"
  echo
  as_root systemctl --no-pager --full status "${SERVICE_NAME}.service" || true
else
  echo "Service not started. Configure $ENV_PATH, then start it manually or deploy with START_SERVICE=1."
fi

echo
echo "Deployment complete."
echo "Configure DVR values in: $ENV_PATH"
echo "Service control:"
echo "  sudo systemctl restart ${SERVICE_NAME}.service"
echo "  sudo systemctl status ${SERVICE_NAME}.service"
echo "  sudo journalctl -u ${SERVICE_NAME}.service -f"
