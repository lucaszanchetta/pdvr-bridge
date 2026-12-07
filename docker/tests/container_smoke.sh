#!/usr/bin/env bash
set -euo pipefail

repo_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
image="${PDVR_SMOKE_IMAGE:-pdvr-demux-rs:ci}"
container="pdvr-demux-smoke-$$"
container_run_dir="/var/lib/pdvr-smoke"
tmp_dir="$(mktemp -d)"
server_pid=""
cleanup() {
  if [[ -n "$server_pid" ]]; then
    kill "$server_pid" >/dev/null 2>&1 || true
    wait "$server_pid" >/dev/null 2>&1 || true
  fi
  docker rm -f "$container" >/dev/null 2>&1 || true
  rm -rf "$tmp_dir"
}
trap cleanup EXIT

docker run --rm -v "$tmp_dir:/smoke" "$image" ffmpeg -hide_banner -loglevel error \
  -f lavfi -i testsrc=size=160x120:rate=5 -t 8 -an -c:v libx264 \
  -preset ultrafast -tune zerolatency -bf 0 -g 10 -keyint_min 10 -sc_threshold 0 \
  -pix_fmt yuv420p \
  -f h264 /smoke/synthetic.h264

python3 "$repo_dir/docker/tests/fake_dvr.py" --port 18080 \
  --stream "$tmp_dir/synthetic.h264" --request-file "$tmp_dir/requests" \
  --initial-delay 2 \
  >"$tmp_dir/fake-dvr.log" 2>&1 &
server_pid="$!"
for _ in {1..30}; do
  if curl -fsS --max-time 2 http://127.0.0.1:18080/status.cgi >/dev/null 2>/dev/null; then
    break
  fi
  sleep 0.2
done

docker run -d --name "$container" --add-host host.docker.internal:host-gateway \
  -p 28554:18554 -p 28888:18888 -p 28890:18890 \
  -e RUN_DIR="$container_run_dir" \
  -e DVR_HOST=host.docker.internal:18080 -e DVR_USER=fixture -e DVR_PASS=fixture \
  -e CHANNEL_MASK=0001 -e MAX_CHANNELS=1 -e NO_RECORDINGS=0 \
  -e RTSP_PORT=18554 -e RTSP_PUBLIC_PORT=28554 \
  -e HLS_PORT=18888 -e HLS_PUBLIC_PORT=28888 \
  -e FILE_HTTP_ENABLED=1 -e FILE_HTTP_PORT=18890 -e FILE_HTTP_PUBLIC_PORT=28890 \
  -e DASHBOARD_ENABLED=1 -e TELEMETRY_ENABLED=1 -e TELEMETRY_INTERVAL_SECONDS=1 \
  -e TELEMETRY_STATUS_SECONDS=1 -e TELEMETRY_INFO_INTERVAL_SECONDS=1 \
  -e HEALTH_ENABLED=1 -e HEALTH_STARTUP_GRACE_SECONDS=0 -e HEALTH_MAX_AGE_SECONDS=20 \
  -e PACKET_STALL_SECONDS=3 -e RESTART_ON_STALL=1 \
  "$image" >/dev/null

wait_for_url() {
  local url="$1"
  for _ in {1..60}; do
    if curl -fsS --max-time 2 "$url" >/dev/null 2>/dev/null; then
      return 0
    fi
    sleep 0.5
  done
  echo "timed out waiting for $url" >&2
  docker logs "$container" >&2 || true
  return 1
}

wait_for_url http://127.0.0.1:28890/
for _ in {1..60}; do
  if curl -fsSL --max-time 2 http://127.0.0.1:28888/ch1/index.m3u8 >"$tmp_dir/index.m3u8" 2>/dev/null \
    && grep -q '^#EXTM3U' "$tmp_dir/index.m3u8"; then
    break
  fi
  sleep 0.5
done
wait_for_url http://127.0.0.1:28890/telemetry/current.json

curl -fsSL http://127.0.0.1:28888/ch1/index.m3u8 >"$tmp_dir/index.m3u8"
if ! grep -q '^#EXTM3U' "$tmp_dir/index.m3u8"; then
  echo "unexpected HLS manifest:" >&2
  cat "$tmp_dir/index.m3u8" >&2
  cat "$tmp_dir/fake-dvr.log" >&2 || true
  docker logs "$container" >&2 || true
  exit 1
fi
telemetry_ready=0
for _ in {1..60}; do
  if curl -fsS --max-time 2 http://127.0.0.1:28890/telemetry/current.json >"$tmp_dir/current.json" 2>/dev/null; then
    if python3 - "$tmp_dir/current.json" 2>/dev/null <<'PY'
import json
import sys

payload = json.load(open(sys.argv[1], encoding="utf-8"))
demux = payload["demux"]
assert demux["packets_valid"] > 0, demux
assert demux["packets_fifo_delivered"] > 0, demux
assert payload["health"]["status"] in {"ok", "warning"}, payload
PY
    then
      if docker exec "$container" /usr/local/bin/pdvr-healthcheck >/dev/null 2>/dev/null; then
        telemetry_ready=1
        break
      fi
    fi
  fi
  sleep 0.5
done
if [[ "$telemetry_ready" -ne 1 ]]; then
  echo "timed out waiting for populated telemetry" >&2
  cat "$tmp_dir/current.json" >&2 || true
  cat "$tmp_dir/fake-dvr.log" >&2 || true
  docker logs "$container" >&2 || true
  exit 1
fi

docker exec "$container" test -s "$container_run_dir/recordings/ch1.h264"
for private_path in /logs/mediamtx.log /mediamtx.yml /recordings/ch1.h264; do
  if curl -fsS --max-time 2 "http://127.0.0.1:28890${private_path}" >/dev/null 2>/dev/null; then
    echo "private path was publicly served: $private_path" >&2
    exit 1
  fi
done

for _ in {1..30}; do
  if [[ "$(cat "$tmp_dir/requests")" -ge 2 ]]; then
    break
  fi
  sleep 0.2
done
[[ "$(cat "$tmp_dir/requests")" -ge 2 ]]

docker stop --time=10 "$container" >/dev/null
[[ "$(docker inspect -f '{{.State.Status}}' "$container")" == "exited" ]]

launcher_status=0
docker run --rm \
  -e DVR_HOST=fixture.invalid -e DVR_USER=fixture -e DVR_PASS=fixture \
  -e CHANNEL_MASK=0001 -e MAX_CHANNELS=1 \
  -e SUPERVISE_CHILDREN=0 -e TELEMETRY_ENABLED=0 \
  "$image" bash -ec '
    printf "#!/bin/sh\nexit 37\n" > /tmp/fake-demux
    chmod +x /tmp/fake-demux
    export BIN=/tmp/fake-demux
    exec timeout 10s /opt/pdvr/start_rtsp_rebroadcast.sh
  ' >"$tmp_dir/native-launcher.log" 2>&1 || launcher_status=$?
if [[ "$launcher_status" -ne 37 ]]; then
  echo "native launcher returned $launcher_status, expected demux exit status 37" >&2
  cat "$tmp_dir/native-launcher.log" >&2
  exit 1
fi

echo "container smoke passed"
