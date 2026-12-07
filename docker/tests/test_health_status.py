import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parents[1]))
from health_status import check


class HealthStatusTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        self.marker = root / "started"
        self.telemetry = root / "current.json"
        self.now = 1_700_000_000
        self.marker.write_text(str(self.now - 10), encoding="utf-8")

    def tearDown(self):
        self.tmp.cleanup()

    def write(self, value):
        self.telemetry.write_text(json.dumps(value), encoding="utf-8")

    def test_fresh_ok_and_disabled_are_ready(self):
        self.write({"health": {"status": "ok", "checked_at": self.now, "reasons": []}})
        self.assertTrue(check(self.telemetry, self.marker, 30, 90, self.now))
        self.write({"health": {"status": "disabled", "checked_at": self.now, "reasons": []}})
        self.assertTrue(check(self.telemetry, self.marker, 30, 90, self.now))

    def test_critical_unknown_and_stale_fail(self):
        for status in ("critical", "unknown"):
            self.write({"health": {"status": status, "checked_at": self.now}})
            self.assertFalse(check(self.telemetry, self.marker, 30, 90, self.now))
        self.marker.write_text(str(self.now - 31), encoding="utf-8")
        self.write({"health": {"status": "ok", "checked_at": self.now - 91}})
        self.assertFalse(check(self.telemetry, self.marker, 30, 90, self.now))
        self.write({"health": {"status": "warning", "checked_at": self.now, "reasons": ["telemetry_stale:100s"]}})
        self.assertFalse(check(self.telemetry, self.marker, 30, 90, self.now))

    def test_info_unavailable_warning_is_ready_but_status_error_is_not(self):
        self.write(
            {
                "health": {
                    "status": "warning",
                    "checked_at": self.now,
                    "reasons": [
                        "dvr_info_unavailable:info.cgi: connection refused"
                    ],
                }
            }
        )
        self.assertTrue(check(self.telemetry, self.marker, 30, 90, self.now))
        self.write(
            {
                "health": {
                    "status": "warning",
                    "checked_at": self.now,
                    "reasons": ["telemetry_error:status.cgi: connection refused"],
                }
            }
        )
        self.assertFalse(check(self.telemetry, self.marker, 30, 90, self.now))

    def test_missing_and_malformed_only_pass_fixed_startup_grace(self):
        self.assertTrue(check(self.telemetry, self.marker, 30, 90, self.now))
        self.marker.write_text(str(self.now - 31), encoding="utf-8")
        self.assertFalse(check(self.telemetry, self.marker, 30, 90, self.now))
        self.telemetry.write_text("{", encoding="utf-8")
        self.assertFalse(check(self.telemetry, self.marker, 30, 90, self.now))

    def test_invalid_startup_marker_never_grants_grace(self):
        self.marker.write_text("not-an-epoch", encoding="utf-8")
        self.assertFalse(check(self.telemetry, self.marker, 30, 90, self.now))
        self.marker.unlink()
        self.assertFalse(check(self.telemetry, self.marker, 30, 90, self.now))

    def test_fresh_invalid_health_schema_fails(self):
        for reasons in ("none", [None], [{}], ["ordinary_warning", 1]):
            with self.subTest(reasons=reasons):
                self.write({"health": {"status": "ok", "checked_at": self.now, "reasons": reasons}})
                self.assertFalse(check(self.telemetry, self.marker, 30, 90, self.now))


if __name__ == "__main__":
    unittest.main()
