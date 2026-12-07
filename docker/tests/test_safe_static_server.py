import http.client
import os
import pathlib
import socket
import subprocess
import sys
import tempfile
import time
import unittest


ROOT = pathlib.Path(__file__).resolve().parents[2]
SERVER = ROOT / "docker" / "safe_static_server.py"


class SafeStaticServerTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.temp.name) / "public"
        self.root.mkdir()
        (self.root / "index.html").write_text("dashboard", encoding="utf-8")
        (self.root / "telemetry").mkdir()
        (self.root / "telemetry" / "current.json").write_text("{}", encoding="utf-8")
        (self.root / "nested").mkdir()
        (self.root / "nested" / "index.html").write_text("nested", encoding="utf-8")
        (self.root / "snapshots").mkdir()
        (self.root / "snapshots" / "ch1.jpg").write_bytes(b"jpeg")
        self.private = pathlib.Path(self.temp.name) / "private"
        self.private.mkdir()
        (self.private / "recordings.h264").write_bytes(b"private")
        (self.private / "config.yml").write_text("private", encoding="utf-8")
        os.symlink(self.private / "recordings.h264", self.root / "recordings.h264")
        os.symlink(self.private / "config.yml", self.root / "config.yml")
        os.symlink(self.private, self.root / "logs")
        os.symlink(self.private / "config.yml", self.root / "nested" / "index.htm")
        sock = socket.socket()
        sock.bind(("127.0.0.1", 0))
        self.port = sock.getsockname()[1]
        sock.close()
        self.proc = subprocess.Popen(
            [sys.executable, str(SERVER), "--directory", str(self.root), "--bind", "127.0.0.1", "--port", str(self.port)],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
        )
        for _ in range(50):
            try:
                self.request("/")
                break
            except (ConnectionRefusedError, http.client.RemoteDisconnected):
                time.sleep(0.02)
        else:
            self.fail("safe static server did not start")

    def tearDown(self):
        self.proc.terminate()
        self.proc.wait(timeout=2)
        self.proc.stderr.close()
        self.temp.cleanup()

    def request(self, path):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=2)
        conn.request("GET", path)
        response = conn.getresponse()
        body = response.read()
        conn.close()
        return response.status, body

    def test_public_files_work_and_private_targets_do_not(self):
        self.assertEqual(self.request("/")[0], 200)
        self.assertEqual(self.request("/telemetry/current.json"), (200, b"{}"))
        for path in (
            "/recordings.h264",
            "/config.yml",
            "/logs/recordings.h264",
            "/nested/",
            "/%2e%2e/private/recordings.h264",
            "/nested/%2e%2e/%2e%2e/private/config.yml",
        ):
            self.assertEqual(self.request(path)[0], 404, path)

    def test_regular_file_headers_and_disabled_directory_listing(self):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=2)
        self.addCleanup(conn.close)
        conn.request("HEAD", "/snapshots/ch1.jpg")
        response = conn.getresponse()
        self.assertEqual(response.status, 200)
        self.assertEqual(response.getheader("Content-Type"), "image/jpeg")
        self.assertEqual(response.getheader("Content-Length"), "4")
        self.assertEqual(response.read(), b"")
        modified = response.getheader("Last-Modified")
        conn.request("GET", "/snapshots/ch1.jpg", headers={"If-Modified-Since": modified})
        response = conn.getresponse()
        self.assertEqual(response.status, 304)
        response.read()
        self.assertEqual(self.request("/snapshots")[0], 301)
        self.assertEqual(self.request("/snapshots/")[0], 403)


if __name__ == "__main__":
    unittest.main()
