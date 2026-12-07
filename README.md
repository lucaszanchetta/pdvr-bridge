# pdvr-demux-rs

`pdvr-demux-rs` turns the old Digimerge / FLIR `monitor.cgi` stream into something modern clients can actually use.

License status: source-available under `PolyForm Noncommercial 1.0.0`. Commercial use is not permitted without separate permission from the project maintainers.

It ingests the DVR's PDVR / `H26C` byte stream, splits it into per-channel H.264, and republishes the channels through MediaMTX so you can watch them over:

- RTSP for NVR clients, Home Assistant, VLC, ffplay, Frigate, or Scrypted
- HLS for browser viewing
- optional WebRTC for lower-latency browser viewing
- optional snapshots and JSON telemetry over plain HTTP

The project is aimed at Digimerge, FLIR, and similar DVRs that expose the same `monitor.cgi`, `status.cgi`, and `info.cgi` behavior.

See [docs/protocol.md](docs/protocol.md) for the source-grounded DVR protocol and transport contract.

See [docs/runtime-health.md](docs/runtime-health.md) for runtime counters, public-root boundaries, ports, and health behavior.

Suggested short repo description:
Source-available noncommercial PDVR / monitor.cgi demuxer for Digimerge and FLIR DVRs with RTSP, HLS, and optional WebRTC rebroadcast.

## Compatibility And Limits

Tested and documented against a Digimerge / FLIR-family DVR that exposes:

- `monitor.cgi` with `PDVR` / `H26C` framed video packets
- `status.cgi` and `info.cgi` over HTTP digest auth
- the currently observed channel-number layout inside the stream packets

Current limits:

- This is not open-source software in the OSI sense. It is source-available and noncommercial.
- This does not implement ONVIF or turn the DVR into a full standards-native NVR.
- The demux path is based on the observed `H26C` framing layout; closely related models may still differ.
- PTZ, playback search, archive export, and motion-event semantics are not implemented.
- Audio is not yet republished as a modern multi-track output.
- WebRTC remains optional and requires correct `ADVERTISE_HOST` plus reachable networking.
- Packet captures and local DVR addresses are intentionally not included in the public repository.

## Docker Quick Start

1. Create a config file:

```bash
cp .env.example .env
```

2. Edit `.env` and set at least:

- `DVR_HOST`
- `DVR_USER`
- `DVR_PASS`
- `MAX_CHANNELS`

3. Start the base stack:

```bash
./docker/compose.sh up -d --build
```

4. Open the default outputs from another device on your LAN:

- HLS player page: `http://<host>:8888/ch1/`
- RTSP stream: `rtsp://<host>:8554/ch1`

5. If you also want the plain HTTP dashboard, snapshots, and telemetry surface:

```bash
./docker/compose.sh -f docker-compose.yml -f docker-compose.viewer.yml up -d
```

Then use:

- Browser dashboard: `http://<host>:8890/`
- HLS player page: `http://<host>:8888/ch1/`
- RTSP stream: `rtsp://<host>:8554/ch1`
- Telemetry JSON: `http://<host>:8890/telemetry/current.json`

If you want WebRTC browser pages too, set:

```bash
ADVERTISE_HOST=<your-lan-ip-or-dns-name>
```

and start with:

```bash
./docker/compose.sh -f docker-compose.yml -f docker-compose.webrtc.yml up -d
```

Then open:

```text
http://<host>:8889/ch1
```

`ADVERTISE_HOST` matters most in Docker because WebRTC clients need a host-reachable address, not the container IP.

### What The Container Exposes

- `8554/tcp`: RTSP
- `8888/tcp`: HLS pages and playlists from MediaMTX
- `8890/tcp`: optional dashboard, snapshots, telemetry JSON, and playlist file
- `9997/tcp`: optional MediaMTX API
- `8889/tcp` and `8189/udp`: optional WebRTC

Persistent data is stored in `./data` through the compose volume mount.

### Compose Notes

The checked-in compose file reads environment variables from `.env` by default.

Optional override files:

- `docker-compose.viewer.yml`: enables the file HTTP surface and dashboard on `8890`
- `docker-compose.api.yml`: enables and publishes the MediaMTX API on `9997`
- `docker-compose.webrtc.yml`: enables and publishes WebRTC on `8889/tcp` and `8189/udp`

Use `docker/compose.sh` whenever you select a non-default environment file. It
passes the same file to Compose for interpolation and to the container's
`env_file`, so listener and published-port overrides cannot drift. The default
selector remains `.env`:

```bash
PDVR_ENV_FILE=.env.example ./docker/compose.sh config
# Equivalent explicit selector:
./docker/compose.sh --env-file .env.example config
```

## Important Environment Knobs

- `CHANNEL_MASK=003F`: DVR bitmask for the channels to request
- `MAX_CHANNELS=6`: how many output channels to publish as `ch1`, `ch2`, and so on
- `FFMPEG_MODE=copy`: lowest CPU, passes DVR H.264 through as-is
- `FFMPEG_MODE=transcode`: better compatibility for stricter clients
- `NO_RECORDINGS=1`: disables writing raw `.h264` recordings to disk
- `SNAPSHOTS_ENABLED=1`: writes `snapshots/ch*.jpg`
- `TELEMETRY_ENABLED=1`: writes telemetry under `telemetry/`
- `HEALTH_ENABLED=0`: emits a fresh `disabled` health state; the probe still validates telemetry JSON
- `HEALTH_STARTUP_GRACE_SECONDS=30`, `HEALTH_MAX_AGE_SECONDS=90`: container readiness policy
- `API_ENABLED=1`: enables the MediaMTX API listener
- `RESTART_ON_STALL=1`: restarts the DVR ingest transport if packets stop flowing
- `HLS_VARIANT=lowLatency`: MediaMTX HLS mode
- `RTSP_PUBLIC_PORT`, `HLS_PUBLIC_PORT`, `FILE_HTTP_PUBLIC_PORT`, `API_PUBLIC_PORT`, and `WEBRTC_PUBLIC_PORT` set optional host ports independently of their container listeners.
- `WEBRTC_UDP_PUBLIC_PORT` sets both the published UDP port and the MediaMTX UDP listener in the Compose WebRTC profile so ICE candidates advertise a reachable port. It defaults to `WEBRTC_UDP_PORT`.
- `FILE_HTTP_ROOT`: must resolve to the dedicated `PUBLIC_DIR` and never the private runtime directory

### Native Runtime Overrides

The native systemd deployment can load a service-user-owned override file after
`/etc/default/pdvr-demux-rs`. This is useful for optional features when the
system environment file is root-owned. The default location is
`$RUN_DIR/operator.env` (on the shipped systemd deployment:
`/var/lib/pdvr-demux-rs/operator.env`).

For example, to enable JPEG snapshots without editing `/etc/default`:

```bash
SNAPSHOTS_ENABLED=1
SNAPSHOT_INTERVAL_SECONDS=2
SNAPSHOT_QUALITY=2
```

Set `OPERATOR_ENV_FILE` to use a different path. Only place trusted,
service-user-writable configuration in this file.

## Build And Test Locally

```bash
cargo test
bash -n start_demux_rs.sh
bash -n start_rtsp_rebroadcast.sh
bash -n docker/entrypoint.sh
bash -n docker/healthcheck.sh
bash -n docker/tests/container_smoke.sh
python3 -m unittest discover -s docker/tests -v
shellcheck start_demux_rs.sh start_rtsp_rebroadcast.sh get_dvr_diagnostics.sh deploy_systemd_service.sh deploy_remote_full.sh docker/compose.sh docker/entrypoint.sh docker/healthcheck.sh docker/tests/compose_ports.sh docker/tests/container_smoke.sh
env PDVR_SMOKE_IMAGE=pdvr-demux-rs:ci bash docker/tests/container_smoke.sh
```

Docker image build:

```bash
docker build -t pdvr-demux-rs .
```

## Native Binary Usage

Build:

```bash
cargo build --release
```

Run directly against a DVR:

```bash
./target/release/pdvr-demux-rs \
  --url 'http://dvr.example.lan/monitor.cgi?Channel=003F&Audio=0000&Live=1' \
  --user '<dvr-user>' \
  --password '<dvr-password>' \
  --out-dir /tmp/pdvr_live_rs \
  --max-channels 6 \
  --duration 20 \
  --verbose
```

Run from a saved multiplexed stream file:

```bash
./target/release/pdvr-demux-rs \
  --input-file /tmp/ch_0005_mux.bin \
  --out-dir /tmp/pdvr_split_rs \
  --max-channels 6 \
  --verbose
```

## Rebroadcast Script

`start_rtsp_rebroadcast.sh` launches:

- `pdvr-demux-rs`
- MediaMTX
- one `ffmpeg` publisher per channel
- optional snapshots, browser dashboard, and file server

Example:

```bash
FILE_HTTP_ENABLED=1 DASHBOARD_ENABLED=1 ./start_rtsp_rebroadcast.sh
```

For stricter RTSP clients:

```bash
FFMPEG_MODE=transcode RTSP_FPS=15 IDR_INTERVAL_SECONDS=2 ./start_rtsp_rebroadcast.sh
```

The script now scales to `MAX_CHANNELS` instead of assuming exactly 6 outputs.

The default release-oriented runtime is narrower on purpose:

- dashboard off unless explicitly enabled
- MediaMTX API off unless explicitly enabled
- WebRTC off unless explicitly enabled

## License

This repository is licensed under `PolyForm Noncommercial 1.0.0`.

- Personal, hobby, research, and other noncommercial use is allowed under that license.
- Commercial use, commercial redistribution, and commercial modification are not allowed under the default repo license.
- If someone wants to use this commercially, they need separate permission from the project maintainers.

See [LICENSE](LICENSE) for the exact terms.

## DVR Diagnostics Helper

Use `get_dvr_diagnostics.sh` to fetch plain-text `status.cgi` and `info.cgi` responses:

```bash
./get_dvr_diagnostics.sh both
./get_dvr_diagnostics.sh status > /tmp/dvr-status.txt
```

Environment overrides:

- `DVR_HOST`, `DVR_USER`, `DVR_PASS`
- `STATUS_SECONDS=3`
- `INCLUDE_HEADERS=0`

## Legacy systemd Deployment

The older host-native deployment path is still available:

```bash
./deploy_systemd_service.sh
./deploy_remote_full.sh
```

This installs `pdvr-demux-rs.service` and writes environment config to:

```text
/etc/default/pdvr-demux-rs
```

The service is not enabled or started by default because DVR host and credential values are operator-specific. After editing the environment file, start it manually or deploy with `ENABLE_SERVICE=1 START_SERVICE=1`.

If you enable `FILE_HTTP_ENABLED=1` for the host-native service, keep `DASHBOARD_ENABLED=1` as well unless you intentionally want a raw file listing instead of the browser viewer.
