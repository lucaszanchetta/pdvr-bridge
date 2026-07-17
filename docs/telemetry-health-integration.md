# Telemetry And Health Integration

This document describes the DVR diagnostics and health-policy integration added to `pdvr-demux-rs`.

## Runtime Behavior

The video path still ingests `monitor.cgi` and demuxes `H26C` packets into per-channel H.264 outputs. The new telemetry path runs alongside it in URL mode:

- Fetches `info.cgi` on startup and periodically after that.
- Fetches `status.cgi` as a bounded short stream and merges incremental key/value updates.
- Tracks demux totals and per-channel packet counters in memory.
- Evaluates a health report from DVR telemetry plus demux packet flow.
- Writes telemetry snapshots atomically under the configured telemetry directory.

Telemetry failures are non-fatal. The video ingest path continues when diagnostics fail.

## Output Files

When `--telemetry-dir <path>` is set, the app writes:

- `status.json`: latest merged DVR `status.cgi` fields and `fetched_at`.
- `info.json`: latest parsed DVR `info.cgi` fields and `fetched_at`.
- `current.json`: combined DVR diagnostics, demux stats, telemetry fetch state, and health state.

The launcher defaults to `${RUN_DIR}/telemetry`, so with `FILE_HTTP_ENABLED=1` and the default `FILE_HTTP_ROOT=${RUN_DIR}`, the combined status is available at:

```text
http://<rebroadcast-host>:8890/telemetry/current.json
```

## Health Policy

Health is passive by default. It updates `current.json.health` and logs throttled warnings, but it does not restart or stop anything unless active recovery is explicitly enabled.

Health levels:

- `ok`: recent telemetry and packet flow look healthy.
- `warning`: degraded condition that does not necessarily break live video.
- `critical`: disk failure or sustained packet stall condition.
- `disabled`: health evaluation was explicitly disabled.

Current health reasons:

- `telemetry_never_fetched`: no successful `status.cgi` fetch yet.
- `telemetry_stale:<seconds>s`: last successful `status.cgi` fetch is older than the stale threshold.
- `telemetry_error:<message>`: latest diagnostics fetch or write error.
- `disk:<value>`: `HardDiskOK` exists and is not `Ok`.
- `recording:<value>`: `RecordOn` exists and is not `Yes`.
- `video_packets_not_seen`: no demuxed video packets have been written yet.
- `ch<N>_packet_stall:<seconds>s`: channel `N` has not seen a packet within the packet-stall threshold.

The DVR channel masks such as `VideoConnectedChannel` and `VideoRecordChannel` are preserved as raw strings. They are not decoded into per-channel policy yet because the bit mapping has not been validated.

## Active Recovery

Active recovery is opt-in.

When `--restart-on-stall` is enabled, the app starts the `monitor.cgi` curl transport with:

```text
--speed-limit 1 --speed-time <packet-stall-seconds>
```

If curl exits, the app restarts the `monitor.cgi` stream after a short delay. This catches sustained no-byte stalls from the DVR transport. It may also restart after any other curl EOF while the option is enabled.

Default deployment behavior keeps recovery disabled:

```text
HEALTH_ENABLED=1
RESTART_ON_STALL=0
```

Enable active recovery from the launcher or systemd environment with:

```bash
RESTART_ON_STALL=1 PACKET_STALL_SECONDS=15 ./start_rtsp_rebroadcast.sh
```

## CLI And Environment Controls

Binary options:

- `--telemetry-dir <path>`
- `--telemetry-status-seconds <n>`: default `3`
- `--telemetry-interval-seconds <n>`: default `5`
- `--telemetry-info-interval-seconds <n>`: default `600`
- `--health-enabled`: default
- `--health-disabled`
- `--health-check-interval-seconds <n>`: default `30`
- `--packet-stall-seconds <n>`: default `15`
- `--restart-on-stall`: opt-in active stream restart

Launcher and systemd environment:

- `TELEMETRY_ENABLED=1`
- `TELEMETRY_DIR=${RUN_DIR}/telemetry`
- `TELEMETRY_STATUS_SECONDS=3`
- `TELEMETRY_INTERVAL_SECONDS=5`
- `TELEMETRY_INFO_INTERVAL_SECONDS=600`
- `HEALTH_ENABLED=1`
- `HEALTH_CHECK_INTERVAL_SECONDS=30`
- `PACKET_STALL_SECONDS=15`
- `RESTART_ON_STALL=0`

## Validation

Use the standard local checks after changes:

```bash
cargo fmt --check
cargo test
bash -n start_rtsp_rebroadcast.sh
bash -n deploy_systemd_service.sh
```

Current coverage includes parser tests for `status.cgi` and `info.cgi`, CLI parsing tests for telemetry and health options, demux shared-stat tests, health evaluator tests, and a JSON output test that verifies `current.json` includes health state.

