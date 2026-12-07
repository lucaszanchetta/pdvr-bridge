# Runtime, output, and health contract

When telemetry is enabled, `TELEMETRY_DIR/current.json` is written atomically.
The top-level `health` object uses `status` (`ok`, `warning`, `critical`, or
`disabled`), `checked_at` (Unix seconds), and `reasons`. The old `health.level`
name is not part of the contract. A disabled health policy still emits a
fresh, schema-valid `disabled` object; the container probe does not accept
missing or malformed telemetry as healthy after startup grace.

The optional `info.cgi` endpoint can be unavailable while required `status.cgi`
telemetry remains healthy. That condition emits a warning reason with the
`dvr_info_unavailable:` prefix and remains ready for the container probe.
Status telemetry failures use the `telemetry_error:` prefix and block readiness.
FIFO delivery drops emit a warning reason such as `fifo_packets_dropped:7`,
using the cumulative drop counter.

The demux object retains `packets_total`, `packets_valid`, `packets_written`,
`bytes_in`, and `bytes_video`. It also reports `packets_parsed`,
`packets_recorded`, `packets_fifo_delivered`, `packets_fifo_dropped`, and
corresponding last-event timestamps, with the same counters per channel.
`packets_valid` counts complete H.264 packets. `packets_recorded` counts
packets written to recording files. FIFO delivery counts every fully written
packet, including packets that complete after a partial write. The drop counter
includes packets discarded because of a missing reader, a broken pipe, queue
overflow, or a backlog that cannot drain at shutdown.

The container health probe requires valid, readable JSON after
`HEALTH_STARTUP_GRACE_SECONDS` (default 30 seconds), rejects stale `checked_at`
values after `HEALTH_MAX_AGE_SECONDS` (default 90 seconds), and fails for
critical or unknown states. Startup grace is based on the numeric process-start
epoch stored in the marker file, never on telemetry or marker mtime; a missing
or malformed marker grants no grace.

The probe resolves its telemetry file from `TELEMETRY_FILE`, then
`TELEMETRY_DIR`, then `PUBLIC_DIR/telemetry`, and otherwise follows the
launcher default at `RUN_DIR/public/telemetry/current.json`.

The HTTP viewer serves only the dedicated `RUN_DIR/public` root, containing the
dashboard, playlist, snapshots, and selected telemetry. Logs, FIFOs,
recordings, and the MediaMTX configuration remain outside that root. The
dashboard prefers native HLS (including both HLS MIME probes), falls back to
the MediaMTX HLS page with controls/muted/autoplay/playsinline query options,
and links to HLS pages/playlists, RTSP, WebRTC, and telemetry.

`*_PORT` values are listener ports inside the container. Optional matching
`*_PUBLIC_PORT` values control host publication in Compose and browser links.
For WebRTC UDP, the Compose profile also binds MediaMTX to the published port
so its advertised ICE candidates use that same port.
MediaMTX is pinned to v1.19.2; Docker verifies its release checksum, while the
native launcher downloads only when `MEDIAMTX_DOWNLOAD=1` and verifies the
release checksum before installation.
