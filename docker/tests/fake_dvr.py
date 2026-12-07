#!/usr/bin/env python3
"""Small deterministic monitor.cgi/status.cgi/info.cgi fixture for container smoke tests."""

import argparse
import http.server
import pathlib
import time
from urllib.parse import urlsplit


def framed_payload(payload: bytes) -> bytes:
    length = 56 + len(payload)
    header = bytearray(56)
    header[:4] = b"H26C"
    header[4:8] = length.to_bytes(4, "little")
    header[16] = 0
    return bytes(header) + payload


class FixtureHandler(http.server.BaseHTTPRequestHandler):
    server_version = "pdvr-fake/1"

    def log_message(self, fmt, *args):
        return

    def do_GET(self):  # noqa: N802 - BaseHTTPRequestHandler API
        path = urlsplit(self.path).path
        if path == "/monitor.cgi":
            self.server.requests += 1
            self.server.request_file.write_text(str(self.server.requests), encoding="utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            time.sleep(self.server.initial_delay)
            for _ in range(self.server.packets_per_request):
                self.wfile.write(self.server.packet)
                self.wfile.flush()
                time.sleep(self.server.interval)
            return
        if path == "/status.cgi":
            body = b"HardDiskOK=Ok\nRecordOn=Yes\n"
            self.send_response(200)
            self.send_header("Content-Type", "text/plain")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if path == "/info.cgi":
            body = b"<HardDiskOK>Ok</HardDiskOK>\n<RecordOn>Yes</RecordOn>\n"
            self.send_response(200)
            self.send_header("Content-Type", "text/plain")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        self.send_error(404)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bind", default="0.0.0.0")
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--stream", type=pathlib.Path, required=True)
    parser.add_argument("--request-file", type=pathlib.Path, required=True)
    parser.add_argument("--packets-per-request", type=int, default=3)
    parser.add_argument("--interval", type=float, default=0.2)
    parser.add_argument("--initial-delay", type=float, default=0.0)
    args = parser.parse_args()
    payload = args.stream.read_bytes()
    if not payload:
        raise SystemExit("synthetic stream is empty")
    server = http.server.ThreadingHTTPServer((args.bind, args.port), FixtureHandler)
    server.packet = framed_payload(payload)
    server.request_file = args.request_file
    server.requests = 0
    server.packets_per_request = args.packets_per_request
    server.interval = args.interval
    server.initial_delay = args.initial_delay
    args.request_file.write_text("0", encoding="utf-8")
    server.serve_forever()


if __name__ == "__main__":
    main()
