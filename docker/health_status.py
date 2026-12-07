#!/usr/bin/env python3
"""Validate the public telemetry health contract for the container probe."""

import json
import os
import sys
import time
from pathlib import Path


def check(path, marker, grace, max_age, now=None):
    path = Path(path)
    marker = Path(marker)
    now = int(time.time() if now is None else now)

    def within_grace():
        # The marker contains the process start epoch. Do not use its mtime: a
        # copied/restored file could otherwise grant readiness indefinitely.
        try:
            started = int(marker.read_text(encoding="utf-8").strip())
        except (FileNotFoundError, OSError, ValueError):
            return False
        return 0 < started <= now + 5 and now - started <= grace

    if not os.path.exists(path):
        return within_grace()
    try:
        with open(path, "r", encoding="utf-8") as fh:
            payload = json.load(fh)
    except (OSError, ValueError, TypeError):
        return False

    health = payload.get("health") if isinstance(payload, dict) else None
    if not isinstance(health, dict):
        return False
    status = health.get("status")
    checked_at = health.get("checked_at")
    if not isinstance(status, str) or status not in {"ok", "warning", "critical", "disabled"}:
        return False
    if status in {"critical", "unknown"}:
        return False
    reasons = health.get("reasons")
    if not isinstance(reasons, list) or any(
        not isinstance(reason, str)
        or reason == "telemetry_never_fetched"
        or reason.startswith(("telemetry_stale", "status_missing", "telemetry_error"))
        for reason in reasons
    ):
        return False
    if (
        not isinstance(checked_at, int)
        or checked_at <= 0
        or checked_at > now + 5
        or now - checked_at > max_age
    ):
        return False
    return True


if __name__ == "__main__":
    if len(sys.argv) != 5:
        raise SystemExit("usage: health_status.py FILE MARKER GRACE MAX_AGE")
    raise SystemExit(
        0
        if check(sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4]))
        else 1
    )
