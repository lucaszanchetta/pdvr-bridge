FROM rust:bookworm AS builder

WORKDIR /build

COPY Cargo.toml Cargo.lock ./
COPY src ./src

RUN cargo build --release

FROM debian:bookworm-slim

ARG MEDIAMTX_VERSION=v1.19.2
ARG TARGETARCH

RUN apt-get update && \
    apt-get install -y --no-install-recommends bash ca-certificates coreutils curl ffmpeg python3 procps tini && \
    rm -rf /var/lib/apt/lists/*

RUN case "${TARGETARCH}" in \
      amd64) media_arch="amd64" ;; \
      arm64) media_arch="arm64" ;; \
      *) echo "Unsupported TARGETARCH: ${TARGETARCH}" >&2; exit 1 ;; \
    esac && \
    media_file="mediamtx_${MEDIAMTX_VERSION}_linux_${media_arch}.tar.gz" && \
    curl -fsSL "https://github.com/bluenviron/mediamtx/releases/download/${MEDIAMTX_VERSION}/${media_file}" -o "/tmp/${media_file}" && \
    curl -fsSL "https://github.com/bluenviron/mediamtx/releases/download/${MEDIAMTX_VERSION}/checksums.sha256" -o /tmp/checksums.sha256 && \
    grep "${media_file}\$" /tmp/checksums.sha256 > /tmp/checksum.txt && \
    (cd /tmp && sha256sum -c checksum.txt) && \
    tar -xzf "/tmp/${media_file}" -C /tmp && \
    install -m 755 /tmp/mediamtx /usr/local/bin/mediamtx && \
    rm -rf /tmp/mediamtx "/tmp/${media_file}" /tmp/checksums.sha256 /tmp/checksum.txt

WORKDIR /opt/pdvr

COPY --from=builder /build/target/release/pdvr-demux-rs /usr/local/bin/pdvr-demux-rs
COPY start_rtsp_rebroadcast.sh /opt/pdvr/start_rtsp_rebroadcast.sh
COPY docker/entrypoint.sh /usr/local/bin/pdvr-entrypoint
COPY docker/healthcheck.sh /usr/local/bin/pdvr-healthcheck
COPY docker/health_status.py /usr/local/bin/pdvr-health-status
COPY docker/safe_static_server.py /opt/pdvr/docker/safe_static_server.py
COPY assets/dashboard /opt/pdvr/assets/dashboard

RUN chmod +x /opt/pdvr/start_rtsp_rebroadcast.sh /usr/local/bin/pdvr-entrypoint /usr/local/bin/pdvr-healthcheck /usr/local/bin/pdvr-health-status /opt/pdvr/docker/safe_static_server.py

ENV BIN=/usr/local/bin/pdvr-demux-rs \
    RUN_DIR=/var/lib/pdvr \
    FILE_HTTP_ENABLED=0 \
    FILE_HTTP_PORT=8890 \
    HEALTH_STARTUP_GRACE_SECONDS=30 \
    HEALTH_MAX_AGE_SECONDS=90 \
    DASHBOARD_ENABLED=0 \
    SUPERVISE_CHILDREN=1 \
    TELEMETRY_ENABLED=1 \
    NO_RECORDINGS=1 \
    API_ENABLED=0 \
    WEBRTC_ENABLED=0

VOLUME ["/var/lib/pdvr"]

EXPOSE 8554 8888 8889 8890 9997 8189/udp

HEALTHCHECK --interval=30s --timeout=5s --start-period=25s --retries=3 CMD ["/usr/local/bin/pdvr-healthcheck"]

ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/pdvr-entrypoint"]
