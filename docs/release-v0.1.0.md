# pdvr-demux-rs v0.1.0

First public release candidate for turning older Digimerge / FLIR DVRs that expose the `monitor.cgi` PDVR stream into modern RTSP / HLS outputs.

## Highlights

- Docker-first deployment path with persistent runtime storage.
- RTSP and HLS enabled by default.
- Optional viewer dashboard, telemetry HTTP surface, MediaMTX API, and WebRTC overrides.
- Integrated `status.cgi` and `info.cgi` telemetry snapshots plus health reporting.
- Noncommercial source-available licensing under `PolyForm Noncommercial 1.0.0`.

## Tested Scope

- Validated against a Digimerge / FLIR-family DVR using the observed `PDVR` / `H26C` framing and digest-auth HTTP control endpoints.

## Known Limits

- Not an ONVIF bridge.
- No PTZ, playback search, archive export, or audio rebroadcast yet.
- Closely related DVR models may still vary at the packet level.
