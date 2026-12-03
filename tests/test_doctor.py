"""Tests for --doctor diagnostics. Network checks are exercised with --offline."""

import io
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

import blip


class DoctorUnitTest(unittest.TestCase):
    def test_python_check(self) -> None:
        status, detail = blip._doctor_python()
        self.assertEqual(status, "ok")
        self.assertIn(".", detail)

    def test_unicode_check_reflects_mode(self) -> None:
        saved = blip.USE_UNICODE
        try:
            blip.set_unicode(False)
            status, detail = blip._doctor_unicode()
            self.assertEqual(status, "ok")
            self.assertIn("ASCII", detail)
        finally:
            blip.set_unicode(saved)

    def test_database_check_new_and_populated(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "h.db"
            status, detail = blip._doctor_database(path)
            self.assertEqual(status, "ok")
            self.assertIn("not created yet", detail)

            store = blip.HistoryStore(path)
            try:
                store.save(1.0, 2.0, 3.0, "ISP", "Loc", "", "Wi-Fi", "", 25, 10, "BLR")
            finally:
                store.conn.close()

            status, detail = blip._doctor_database(path)
            self.assertEqual(status, "ok")
            self.assertIn("1 run", detail)

    def test_config_issues_are_reported(self) -> None:
        status, detail = blip._doctor_config({}, ["size must be 25, 50, or 100"])
        self.assertEqual(status, "warn")
        self.assertIn("size", detail)

    def test_update_cache_reads_temp_file(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "update.json"
            blip._write_update_cache({"checked_at": int(blip.time.time()), "latest": "v9.9.9"}, path)
            status, detail = blip._doctor_update_cache(path)
        self.assertEqual(status, "ok")
        self.assertIn("v9.9.9", detail)


class DoctorRunTest(unittest.TestCase):
    def test_offline_json_report(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            buffer = io.StringIO()
            with mock.patch("sys.stdout", buffer):
                code = blip.run_doctor(
                    as_json=True,
                    no_color=True,
                    db_path=Path(tmp) / "h.db",
                    config={},
                    config_issues=[],
                    offline=True,
                )
            payload = json.loads(buffer.getvalue())

        self.assertEqual(code, 0)
        self.assertTrue(payload["ok"])
        statuses = {check["name"]: check["status"] for check in payload["checks"]}
        self.assertEqual(statuses["DNS"], "skip")
        self.assertEqual(statuses["Endpoint"], "skip")
        self.assertEqual(payload["config_issues"], [])

    def test_offline_text_report(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            buffer = io.StringIO()
            with mock.patch("sys.stdout", buffer):
                code = blip.run_doctor(
                    as_json=False,
                    no_color=True,
                    db_path=Path(tmp) / "h.db",
                    config={},
                    config_issues=[],
                    offline=True,
                )
            output = buffer.getvalue()

        self.assertEqual(code, 0)
        self.assertIn("doctor", output)
        self.assertIn("[skip]", output)
        self.assertIn("All checks passed.", output)


if __name__ == "__main__":
    unittest.main()