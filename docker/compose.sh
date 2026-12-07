#!/usr/bin/env bash
set -euo pipefail

# Compose reads interpolation variables before it loads a service's env_file.
# Select one file here so interpolation, container environment, and published
# ports all use the same values.
env_file="${PDVR_ENV_FILE:-.env}"
if [[ "${1:-}" == "--env-file" ]]; then
  [[ $# -ge 2 ]] || { echo "--env-file requires a path" >&2; exit 2; }
  env_file="$2"
  shift 2
elif [[ "${1:-}" == --env-file=* ]]; then
  env_file="${1#--env-file=}"
  shift
fi

if [[ "$env_file" != /* ]]; then
  env_file="$(cd "$(dirname "$env_file")" && pwd)/$(basename "$env_file")"
fi
[[ -f "$env_file" ]] || { echo "Compose environment file not found: $env_file" >&2; exit 1; }

export PDVR_ENV_FILE="$env_file"
exec docker compose --env-file "$env_file" "$@"
