"""Tests for SQLite history storage and migrations."""

import sqlite3
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

import blip


class HistoryStoreTest(unittest.TestCase):
    def test_save_fetch_delete(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            store = blip.HistoryStore(Path(tmp) / "history.db")
            try:
                store.save(
                    12.3,
                    100.1,
                    20.2,
                    "Example ISP",
                    "Hyderabad, IN",
                    "203.0.113.10",
                    "Wi-Fi (en0)",
                    "",
                    25,
                    10,
                    "HYD (Hyderabad, IN)",
                )
                rows = store.fetch_all()
                self.assertEqual(len(rows), 1)
                row = rows[0]
                self.assertAlmostEqual(row[2], 12.3)
                self.assertAlmostEqual(row[3], 100.1)
                self.assertAlmostEqual(row[4], 20.2)
                self.assertEqual(row[5], "Example ISP")
                self.assertEqual(row[8], "Wi-Fi (en0)")
                self.assertEqual(row[12], "HYD (Hyderabad, IN)")

                store.delete(row[0])
                self.assertEqual(store.fetch_all(), [])
            finally:
                store.conn.close()

    def test_migrates_old_schema(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "old.db"
            conn = sqlite3.connect(path)
            conn.execute(
                """
                CREATE TABLE results (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    tested_at TEXT NOT NULL,
                    ping_ms REAL NOT NULL,
                    download_mbps REAL NOT NULL,
                    upload_mbps REAL NOT NULL
                )
                """
            )
            conn.execute(
                "INSERT INTO results (tested_at, ping_ms, download_mbps, upload_mbps) "
                "VALUES ('2026-01-01 00:00', 1.0, 2.0, 3.0)"
            )
            conn.commit()
            conn.close()

            store = blip.HistoryStore(path)
            try:
                cols = {row[1] for row in store.conn.execute("PRAGMA table_info(results)")}
                for column in ("isp", "location", "ip", "iface", "vpn", "down_mb", "up_mb", "edge"):
                    self.assertIn(column, cols)

                rows = store.fetch_all()
                self.assertEqual(rows[0][5], "Unknown")
                self.assertEqual(rows[0][7], "")
                self.assertEqual(rows[0][10], 25.0)
                self.assertEqual(rows[0][12], "--")
            finally:
                store.conn.close()


if __name__ == "__main__":
    unittest.main()