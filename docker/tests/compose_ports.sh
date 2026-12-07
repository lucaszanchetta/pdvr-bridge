#!/usr/bin/env bash
set -euo pipefail

repo_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
tmp_dir="$(mktemp -d)"
trap 'rm -rf "$tmp_dir"' EXIT

write_env() {
  local path="$1" rtsp_port="$2" rtsp_public="$3" hls_port="$4" hls_public="$5"
  shift 5
  cat > "$path" <<EOF
DVR_HOST=dvr
DVR_USER=user
DVR_PASS=pass
RTSP_PORT=$rtsp_port
RTSP_PUBLIC_PORT=$rtsp_public
HLS_PORT=$hls_port
HLS_PUBLIC_PORT=$hls_public
FILE_HTTP_PORT=18890
FILE_HTTP_PUBLIC_PORT=28890
API_PORT=19997
API_PUBLIC_PORT=29997
WEBRTC_PORT=18889
WEBRTC_PUBLIC_PORT=28889
WEBRTC_UDP_PORT=18189
WEBRTC_UDP_PUBLIC_PORT=28189
EOF
  for override in "$@"; do
    printf '%s\n' "$override" >> "$path"
  done
}

assert_config() {
  local env_path="$1" override="$2" expected_target="$3" expected_published="$4" env_key="$5"
  local expected_udp_target="${6:-}" expected_udp_published="${7:-}" config_json="$tmp_dir/config.json"
  local expected_udp_env="${8:-$expected_udp_target}"
  (cd "$repo_dir" && PDVR_ENV_FILE="$env_path" "$repo_dir/docker/compose.sh" -f docker-compose.yml -f "$override" config --format json > "$config_json")
  python3 - "$config_json" "$expected_target" "$expected_published" "$env_key" "$expected_udp_target" "$expected_udp_published" "$expected_udp_env" <<'PY'
import json
import sys

path, target, published, env_key, udp_target, udp_published, udp_env = sys.argv[1:]
service = json.load(open(path, encoding="utf-8"))["services"]["pdvr"]
ports = service["ports"]
assert any(str(p["target"]) == target and str(p["published"]) == published and p["protocol"] == "tcp" for p in ports)
assert str(service["environment"][env_key]) == target
if udp_target:
    assert any(str(p["target"]) == udp_target and str(p["published"]) == udp_published and p["protocol"] == "udp" for p in ports)
    assert str(service["environment"]["WEBRTC_UDP_PORT"]) == udp_env
PY
}

base_env="$tmp_dir/base.env"
write_env "$base_env" 18554 28554 18888 28888
base_json="$tmp_dir/base.json"
(cd "$repo_dir" && PDVR_ENV_FILE="$base_env" "$repo_dir/docker/compose.sh" -f docker-compose.yml config --format json > "$base_json")
python3 - "$base_json" <<'PY'
import json
import sys

service = json.load(open(sys.argv[1], encoding="utf-8"))["services"]["pdvr"]
ports = service["ports"]
assert any(str(p["target"]) == "18554" and str(p["published"]) == "28554" and p["protocol"] == "tcp" for p in ports)
assert any(str(p["target"]) == "18888" and str(p["published"]) == "28888" and p["protocol"] == "tcp" for p in ports)
assert service["environment"]["RTSP_PORT"] == "18554"
assert service["environment"]["HLS_PORT"] == "18888"
PY

api_env="$tmp_dir/api.env"
write_env "$api_env" 18554 28554 18888 28888 "API_PORT=19998" "API_PUBLIC_PORT=29998"
assert_config "$api_env" docker-compose.api.yml 19998 29998 API_PORT

viewer_env="$tmp_dir/viewer.env"
write_env "$viewer_env" 18554 28554 18888 28888 "FILE_HTTP_PORT=18891" "FILE_HTTP_PUBLIC_PORT=28891"
assert_config "$viewer_env" docker-compose.viewer.yml 18891 28891 FILE_HTTP_PORT

webrtc_env="$tmp_dir/webrtc.env"
write_env "$webrtc_env" 18554 28554 18888 28888 "WEBRTC_PORT=18890" "WEBRTC_PUBLIC_PORT=28890" "WEBRTC_UDP_PORT=18190" "WEBRTC_UDP_PUBLIC_PORT=28190"
assert_config "$webrtc_env" docker-compose.webrtc.yml 18890 28890 WEBRTC_PORT 28190 28190

echo "compose port overrides passed through the supported env-file selector"
