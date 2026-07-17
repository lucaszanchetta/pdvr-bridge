#!/usr/bin/env bash
set -euo pipefail

REMOTE_HOST="${REMOTE_HOST:-}"
REMOTE_USER="${REMOTE_USER:-$USER}"
REMOTE_DIR="${REMOTE_DIR:-/home/${REMOTE_USER}/pdvr-demux-rs}"
SSH_PORT="${SSH_PORT:-22}"
SERVICE_NAME="${SERVICE_NAME:-pdvr-demux-rs}"

# Deployment behavior on remote host.
INSTALL_DEPS="${INSTALL_DEPS:-1}"
BUILD_BINARY="${BUILD_BINARY:-1}"
CLEAN_FIRST="${CLEAN_FIRST:-1}"
OVERWRITE_ENV="${OVERWRITE_ENV:-1}"
ADVERTISE_HOST_DEFAULT="${ADVERTISE_HOST_DEFAULT:-$REMOTE_HOST}"

if [[ -z "$REMOTE_HOST" ]]; then
  echo "Missing required environment variable: REMOTE_HOST" >&2
  exit 1
fi

target="${REMOTE_USER}@${REMOTE_HOST}"

echo "Deploying ${SERVICE_NAME} to ${target}:${REMOTE_DIR}"
echo "Options: CLEAN_FIRST=${CLEAN_FIRST} OVERWRITE_ENV=${OVERWRITE_ENV} BUILD_BINARY=${BUILD_BINARY} INSTALL_DEPS=${INSTALL_DEPS} ADVERTISE_HOST_DEFAULT=${ADVERTISE_HOST_DEFAULT}"

ssh -p "$SSH_PORT" "$target" bash -s -- \
  "$REMOTE_DIR" \
  "$INSTALL_DEPS" \
  "$BUILD_BINARY" \
  "$CLEAN_FIRST" \
  "$OVERWRITE_ENV" \
  "$ADVERTISE_HOST_DEFAULT" \
  "$SERVICE_NAME" <<'EOF'
set -euo pipefail

remote_dir="$1"
install_deps="$2"
build_binary="$3"
clean_first="$4"
overwrite_env="$5"
advertise_host_default="$6"
service_name="$7"

deploy_script="${remote_dir}/deploy_systemd_service.sh"
if [[ ! -f "$deploy_script" ]]; then
  echo "Missing deploy script on remote host: $deploy_script" >&2
  exit 1
fi

cd "$remote_dir"
CLEAN_FIRST="$clean_first" \
OVERWRITE_ENV="$overwrite_env" \
INSTALL_DEPS="$install_deps" \
BUILD_BINARY="$build_binary" \
ADVERTISE_HOST_DEFAULT="$advertise_host_default" \
SERVICE_NAME="$service_name" \
bash "$deploy_script"

echo
echo "Remote service status:"
sudo systemctl --no-pager --full status "${service_name}.service" || true
EOF

echo
echo "Remote deploy complete."
