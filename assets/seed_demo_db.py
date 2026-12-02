#!/usr/bin/env python3
"""Seed a throwaway SQLite database with plausible demo runs for README recordings.

This is a *recording helper only* — it is never imported by `blip.py`. It exists so the
VHS tapes in this folder can render a populated history table and speed-trend sparklines
without exposing the real user's `~/.blip/history.db`.

Usage:
    python3 assets/seed_demo_db.py assets/demo.db

Never point this at your real history database.
"""

from __future__ import annotations

import sqlite3
import sys
from pathlib import Path

SCHEMA = """
CREATE TABLE IF NOT EXISTS results (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    tested_at TEXT NOT NULL,
    ping_ms REAL NOT NULL,
    download_mbps REAL NOT NULL,
    upload_mbps REAL NOT NULL,
    isp TEXT DEFAULT 'Unknown',
    location TEXT DEFAULT 'Unknown',
    ip TEXT DEFAULT '',
    iface TEXT DEFAULT 'Unknown',
    vpn TEXT DEFAULT '',
    down_mb REAL DEFAULT 25.0,
    up_mb REAL DEFAULT 10.0,
    edge TEXT DEFAULT '--'
)
"""

# (tested_at, ping_ms, download_mbps, upload_mbps, down_mb, up_mb, vpn, edge)
ROWS = [
    ("2026-01-14 21:42", 12.4, 486.21, 92.14, 25.0, 10.0, "", "HYD"),
    ("2026-01-14 20:07", 14.1, 452.77, 88.30, 25.0, 10.0, "", "HYD"),
    ("2026-01-13 22:18", 11.8, 501.03, 95.62, 50.0, 20.0, "utun4", "BOM"),
    ("2026-01-13 19:33", 15.6, 398.44, 74.11, 25.0, 10.0, "", "HYD"),
    ("2026-01-12 23:05", 13.2, 470.55, 90.08, 100.0, 25.0, "utun4", "SIN"),
    ("2026-01-12 18:51", 16.9, 355.10, 68.44, 25.0, 10.0, "", "HYD"),
    ("2026-01-11 21:26", 12.7, 512.40, 97.85, 50.0, 20.0, "", "HYD"),
    ("2026-01-11 17:44", 18.3, 301.66, 55.20, 25.0, 10.0, "utun4", "BLR"),
    ("2026-01-10 22:59", 13.9, 428.91, 81.77, 25.0, 10.0, "", "HYD"),
]

ISP = "Airtel Xstream Fiber"
LOCATION = "Hyderabad, IN"
IP = "203.0.113.42"  # RFC 5737 TEST-NET-3 — reserved for documentation
IFACE = "Wi-Fi (en0)"


def main() -> int:
    db = Path(sys.argv[1] if len(sys.argv) > 1 else "assets/demo.db")
    if db.exists():
        db.unlink()
    db.parent.mkdir(parents=True, exist_ok=True)

    conn = sqlite3.connect(db)
    conn.execute(SCHEMA)
    conn.executemany(
        """
        INSERT INTO results (
            tested_at, ping_ms, download_mbps, upload_mbps,
            isp, location, ip, iface, vpn, down_mb, up_mb, edge
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        """,
        [
            (tested_at, ping, down, up, ISP, LOCATION, IP, IFACE, vpn, d_mb, u_mb, edge)
            for tested_at, ping, down, up, d_mb, u_mb, vpn, edge in ROWS
        ],
    )
    conn.commit()
    conn.close()
    print(f"Seeded {len(ROWS)} demo runs into {db}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
