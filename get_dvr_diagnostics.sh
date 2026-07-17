#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'EOF'
Usage: ./get_dvr_diagnostics.sh [status|info|both]

Fetch plain-text DVR diagnostics and write them to stdout.

Environment overrides:
  DVR_HOST=replace-with-dvr-host-or-ip
  DVR_USER=replace-with-dvr-username
  DVR_PASS=replace-with-dvr-password
  STATUS_SECONDS=3      # max seconds to read status.cgi, 0 disables the limit
  INCLUDE_HEADERS=1     # 1 prints section headers, 0 prints raw endpoint bodies only

Examples:
  ./get_dvr_diagnostics.sh both
  ./get_dvr_diagnostics.sh status > /tmp/dvr-status.txt
  DVR_HOST=dvr.example.lan DVR_USER=my-user DVR_PASS=my-password ./get_dvr_diagnostics.sh info
EOF
}

MODE="${1:-both}"
case "$MODE" in
  status|info|both) ;;
  -h|--help|help)
    usage
    exit 0
    ;;
  *)
    echo "Unknown mode: $MODE" >&2
    usage >&2
    exit 1
    ;;
esac

if ! command -v curl >/dev/null 2>&1; then
  echo "curl is required" >&2
  exit 1
fi

DVR_HOST="${DVR_HOST:-}"
DVR_USER="${DVR_USER:-}"
DVR_PASS="${DVR_PASS:-}"
STATUS_SECONDS="${STATUS_SECONDS:-3}"
INCLUDE_HEADERS="${INCLUDE_HEADERS:-1}"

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

if [[ "$INCLUDE_HEADERS" != "0" && "$INCLUDE_HEADERS" != "1" ]]; then
  echo "INCLUDE_HEADERS must be 0 or 1" >&2
  exit 1
fi

if ! [[ "$STATUS_SECONDS" =~ ^[0-9]+$ ]]; then
  echo "STATUS_SECONDS must be a non-negative integer" >&2
  exit 1
fi

BASE_URL="http://${DVR_HOST}"

print_header() {
  local name="$1"
  if [[ "$INCLUDE_HEADERS" == "1" ]]; then
    printf '### %s\n' "$name"
  fi
}

print_separator() {
  if [[ "$INCLUDE_HEADERS" == "1" ]]; then
    printf '\n'
  fi
}

curl_common=(
  --silent
  --show-error
  --fail
  --digest
  --user "${DVR_USER}:${DVR_PASS}"
)

fetch_status() {
  local cmd=(curl "${curl_common[@]}")
  local rc=0
  if (( STATUS_SECONDS > 0 )); then
    cmd+=(--max-time "$STATUS_SECONDS")
  fi
  cmd+=("${BASE_URL}/status.cgi")
  set +e
  "${cmd[@]}"
  rc=$?
  set -e

  if (( STATUS_SECONDS > 0 )) && [[ "$rc" == "28" ]]; then
    return 0
  fi
  return "$rc"
}

fetch_info() {
  curl "${curl_common[@]}" "${BASE_URL}/info.cgi"
}

case "$MODE" in
  status)
    print_header "status.cgi"
    fetch_status
    ;;
  info)
    print_header "info.cgi"
    fetch_info
    ;;
  both)
    print_header "status.cgi"
    fetch_status
    print_separator
    print_header "info.cgi"
    fetch_info
    ;;
esac
