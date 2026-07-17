# Changelog

All notable changes to this project will be documented in this file.

## [0.1.0] - 2026-07-17

Initial public release candidate.

### Added

- Rust PDVR / `H26C` demuxer for `monitor.cgi` streams.
- MediaMTX-based rebroadcast flow for RTSP and HLS output.
- Optional browser dashboard, snapshots, telemetry JSON, and WebRTC overrides.
- Docker image, Compose deployment files, healthcheck, and entrypoint scripts.
- Runtime telemetry and health reporting for `status.cgi` and `info.cgi`.
- Repo CI workflow and tag-driven GHCR release workflow.

### Changed

- Default deployment surface is narrower for release use: RTSP and HLS by default, dashboard/API/WebRTC opt-in.
- Repository license changed to `PolyForm Noncommercial 1.0.0`.

### Known Limits

- Verified against a Digimerge / FLIR-family DVR using the observed `PDVR` / `H26C` framing.
- ONVIF, PTZ, playback search, archive export, and audio rebroadcast are not implemented.
