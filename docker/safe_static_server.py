#!/usr/bin/env python3
"""Serve a dedicated public directory without following symlink components."""

from __future__ import annotations

import argparse
import datetime
import email.utils
import http.server
import os
import stat
from functools import partial
from pathlib import Path
from urllib.parse import unquote, urlsplit, urlunsplit


OPEN_FLAGS = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
DIRECTORY_FLAGS = OPEN_FLAGS | os.O_DIRECTORY
INDEX_NAMES = ("index.html", "index.htm")


class SafeStaticHandler(http.server.SimpleHTTPRequestHandler):
    """Serve regular files opened relative to the server's pinned directory."""

    def __init__(self, *args, root_fd: int, **kwargs):
        self.root_fd = root_fd
        super().__init__(*args, **kwargs)

    def _open_path(self, parts):
        fd = os.dup(self.root_fd)
        try:
            for index, part in enumerate(parts):
                flags = OPEN_FLAGS if index == len(parts) - 1 else DIRECTORY_FLAGS
                child_fd = os.open(part, flags, dir_fd=fd)
                os.close(fd)
                fd = child_fd
            return fd
        except OSError:
            os.close(fd)
            raise

    def _open_index(self, directory_fd):
        index_name = None
        for name in INDEX_NAMES:
            try:
                info = os.stat(name, dir_fd=directory_fd, follow_symlinks=False)
            except FileNotFoundError:
                continue
            if stat.S_ISLNK(info.st_mode):
                raise OSError("index cannot be a symlink")
            if index_name is None:
                index_name = name
        if index_name is None:
            return None
        return index_name, os.open(index_name, OPEN_FLAGS, dir_fd=directory_fd)

    def send_head(self):
        fd = None
        try:
            url = urlsplit(self.path)
            decoded = unquote(url.path)
            parts = [part for part in decoded.split("/") if part not in ("", ".")]
            if url.scheme or url.netloc or "\x00" in decoded or ".." in parts:
                raise ValueError("invalid path")
            fd = self._open_path(parts)
            name = parts[-1] if parts else ""
            info = os.fstat(fd)
            if stat.S_ISDIR(info.st_mode):
                index = self._open_index(fd)
                if index is not None:
                    name, index_fd = index
                    os.close(fd)
                    fd = index_fd
                    info = os.fstat(fd)
                if not url.path.endswith("/"):
                    location = urlunsplit(("", "", url.path + "/", url.query, ""))
                    self.send_response(http.server.HTTPStatus.MOVED_PERMANENTLY)
                    self.send_header("Location", location)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return None
                if index is None:
                    self.send_error(http.server.HTTPStatus.FORBIDDEN, "directory listing disabled")
                    return None
            elif decoded.endswith("/"):
                raise ValueError("file path ends in slash")
            if not stat.S_ISREG(info.st_mode):
                raise OSError("not a regular file")
            if self._not_modified(info.st_mtime):
                self.send_response(http.server.HTTPStatus.NOT_MODIFIED)
                self.end_headers()
                return None
            stream = os.fdopen(fd, "rb")
            fd = None
        except (OSError, ValueError):
            self.send_error(http.server.HTTPStatus.NOT_FOUND)
            return None
        finally:
            if fd is not None:
                os.close(fd)

        try:
            self.send_response(http.server.HTTPStatus.OK)
            self.send_header("Content-Type", self.guess_type(name))
            self.send_header("Content-Length", str(info.st_size))
            self.send_header("Last-Modified", self.date_time_string(info.st_mtime))
            self.end_headers()
        except BaseException:
            stream.close()
            raise
        return stream

    def _not_modified(self, mtime):
        if "If-Modified-Since" not in self.headers or "If-None-Match" in self.headers:
            return False
        try:
            since = email.utils.parsedate_to_datetime(self.headers["If-Modified-Since"])
        except (TypeError, OverflowError, ValueError):
            return False
        if since.tzinfo is None:
            since = since.replace(tzinfo=datetime.timezone.utc)
        return since.utcoffset() == datetime.timedelta(0) and int(mtime) <= since.timestamp()


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--directory", type=Path, required=True)
    parser.add_argument("--bind", default="0.0.0.0")
    parser.add_argument("--port", type=int, required=True)
    args = parser.parse_args()

    root = args.directory
    root.mkdir(parents=True, exist_ok=True)
    try:
        root_fd = os.open(root, DIRECTORY_FLAGS)
    except OSError as error:
        raise SystemExit(f"cannot open document root: {error}") from error

    handler = partial(SafeStaticHandler, root_fd=root_fd)
    try:
        with http.server.ThreadingHTTPServer((args.bind, args.port), handler) as server:
            # Keep the shared root descriptor open until request threads finish.
            server.daemon_threads = False
            server.serve_forever()
    finally:
        os.close(root_fd)


if __name__ == "__main__":
    main()
