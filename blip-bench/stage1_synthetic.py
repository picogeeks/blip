#!/usr/bin/env python3
"""
Stage 1 · Synthetic Test for `blip`.

Spins up a local multithreaded HTTP/1.1 keep-alive simulator (LibreSpeed
protocol: /empty.php, /garbage.php, POST /empty.php) with shared token-bucket
bandwidth shaping, sub-millisecond RTT/jitter injection, and load-dependent
bufferbloat.

Because the true simulated parameters (Mbps, idle RTT, loaded bloat) are known
exactly, Stage 1 eliminates ISP/Wi-Fi variance and acts as a fast cross-OS PR
regression gate for engine changes.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import platform
import socket
import socketserver
import subprocess
import sys
import threading
import time
from dataclasses import dataclass, asdict
from datetime import datetime
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
IS_WINDOWS = platform.system() == "Windows"
DEFAULT_BLIP_BIN = REPO_ROOT / "target" / "release" / ("blip.exe" if IS_WINDOWS else "blip")


def configure_stdio_utf8() -> None:
    for stream in (sys.stdout, sys.stderr):
        reconfigure = getattr(stream, "reconfigure", None)
        if callable(reconfigure):
            try:
                reconfigure(encoding="utf-8", errors="replace")
            except Exception:
                pass


def precise_sleep(seconds: float) -> None:
    """Sleep accurately without starving other server threads on the Python GIL.

    Linux hrtimers already wake with sub-millisecond precision via `time.sleep`.
    macOS/Windows coalesce short sleeps, so we sleep coarsely and yield the GIL
    (`time.sleep(0)`) during the final few milliseconds instead of busy-spinning.
    """
    if seconds <= 0.0:
        return
    if platform.system() == "Linux":
        time.sleep(seconds)
        return
    deadline = time.perf_counter() + seconds
    coarse = seconds - 0.012
    if coarse > 0.0:
        time.sleep(coarse)
    while time.perf_counter() < deadline:
        time.sleep(0)


@dataclass(frozen=True)
class LabProfile:
    name: str
    description: str
    down_mbps: float
    up_mbps: float
    idle_rtt_ms: float
    jitter_pattern_ms: tuple[float, ...]
    down_bloat_ms: float = 0.0
    up_bloat_ms: float = 0.0
    spiky_bloat: bool = False
    spiky_period_s: float = 1.2
    spiky_duty_cycle: float = 0.5
    idle_spike_indices: tuple[int, ...] = ()
    idle_spike_ms: float = 0.0
    expected_grade: str | None = None
    duration_s: int = 6
    bufferbloat_mode: bool = False
    # Pass/fail tolerances (used by --assert)
    down_tol_pct: float = 6.0
    up_tol_pct: float = 6.0
    ping_tol_ms: float = 8.0
    max_jitter_ms: float | None = None
    bloat_tol_ms: float | None = None
    min_loaded_bloat_ms: float | None = None


PROFILES: dict[str, LabProfile] = {
    "dsl-10m-2m": LabProfile(
        name="dsl-10m-2m",
        description="Slow asymmetric DSL (10 Mbps down / 2 Mbps up, 40 ms RTT) — stresses SO_SNDBUF upload accuracy",
        down_mbps=10.0,
        up_mbps=2.0,
        idle_rtt_ms=40.0,
        jitter_pattern_ms=(0.0, 4.0, 0.0, -3.0, 2.0, 0.0),
        down_bloat_ms=0.0,
        up_bloat_ms=0.0,
        expected_grade="A+",
        duration_s=6,
        down_tol_pct=6.0,
        up_tol_pct=8.0,
        ping_tol_ms=8.0,
    ),
    "regional-50m-75ms": LabProfile(
        name="regional-50m-75ms",
        description="High-RTT regional link (50/50 Mbps, 75 ms RTT) — stresses Stage-0 scaling & RTT upload overhead",
        down_mbps=50.0,
        up_mbps=50.0,
        idle_rtt_ms=75.0,
        jitter_pattern_ms=(0.0, 6.0, -4.0, 5.0, -3.0, 2.0),
        down_bloat_ms=0.0,
        up_bloat_ms=0.0,
        expected_grade="A+",
        duration_s=6,
        down_tol_pct=6.0,
        up_tol_pct=6.0,
        ping_tol_ms=10.0,
    ),
    "fiber-100m-20ms": LabProfile(
        name="fiber-100m-20ms",
        description="Symmetric fiber (100/100 Mbps, 20 ms RTT) — stresses 4->6 stream steady-state accuracy",
        down_mbps=100.0,
        up_mbps=100.0,
        idle_rtt_ms=20.0,
        jitter_pattern_ms=(0.0, 2.0, -1.0, 2.0, -2.0, 1.0),
        down_bloat_ms=0.0,
        up_bloat_ms=0.0,
        expected_grade="A+",
        duration_s=6,
        down_tol_pct=6.0,
        up_tol_pct=6.0,
        ping_tol_ms=8.0,
    ),
    "bloat-steady-d": LabProfile(
        name="bloat-steady-d",
        description="Steady Grade-D bufferbloat (50/25 Mbps, 20 ms idle -> +250 ms loaded)",
        down_mbps=50.0,
        up_mbps=25.0,
        idle_rtt_ms=20.0,
        jitter_pattern_ms=(0.0, 2.0, -1.0, 1.0),
        down_bloat_ms=250.0,
        up_bloat_ms=250.0,
        expected_grade="D",
        duration_s=6,
        down_tol_pct=6.0,
        up_tol_pct=8.0,
        ping_tol_ms=8.0,
        bloat_tol_ms=40.0,
    ),
    "bloat-spiky": LabProfile(
        name="bloat-spiky",
        description="Alternating +320 ms lag spikes (60% duty cycle) — exposes sequential length-biased under-sampling",
        down_mbps=50.0,
        up_mbps=50.0,
        idle_rtt_ms=20.0,
        jitter_pattern_ms=(0.0, 1.0, -1.0, 2.0),
        down_bloat_ms=320.0,
        up_bloat_ms=320.0,
        spiky_bloat=True,
        spiky_period_s=1.2,
        spiky_duty_cycle=0.6,
        expected_grade="D",
        duration_s=8,
        down_tol_pct=8.0,
        up_tol_pct=8.0,
        ping_tol_ms=8.0,
        # Link is bloated 60% of the time (+320 ms spikes): unbiased fixed-cadence probing
        # catches the true majority spike (>= 150 ms in BOTH directions), whereas length-biased
        # sequential probing under-samples spikes (<50%) and collapses near 0 ms!
        min_loaded_bloat_ms=150.0,
    ),
    "idle-spike-resilience": LabProfile(
        name="idle-spike-resilience",
        description="Transient idle Wi-Fi hiccups (+180 ms on 2 idle probes) + steady +110 ms loaded bloat",
        down_mbps=50.0,
        up_mbps=50.0,
        idle_rtt_ms=25.0,
        jitter_pattern_ms=(0.0, 2.0, -2.0, 1.0),
        down_bloat_ms=110.0,
        up_bloat_ms=110.0,
        idle_spike_indices=(3, 4),
        idle_spike_ms=180.0,
        expected_grade="C",
        duration_s=6,
        down_tol_pct=6.0,
        up_tol_pct=6.0,
        ping_tol_ms=10.0,
        max_jitter_ms=28.0,
        bloat_tol_ms=35.0,
    ),
}

DEFAULT_ORDER = [
    "dsl-10m-2m",
    "regional-50m-75ms",
    "fiber-100m-20ms",
    "bloat-steady-d",
    "bloat-spiky",
    "idle-spike-resilience",
]


class SharedTokenBucket:
    """Thread-safe aggregate token bucket shared across all parallel connections."""

    def __init__(self, mbps: float) -> None:
        self.rate_bps = max(mbps, 0.1) * 1_000_000.0 / 8.0
        # Keep burst small (~20ms of wire data, min 16 KB) so pacing is tight without starving
        self.capacity = max(16_384.0, min(self.rate_bps * 0.02, 262_144.0))
        self.tokens = self.capacity
        self.last_refill = time.perf_counter()
        self.lock = threading.Lock()
        self.last_active_ts = 0.0
        self.active_streams = 0
        self.total_bytes = 0

    def enter_stream(self) -> None:
        with self.lock:
            self.active_streams += 1
            self.last_active_ts = time.perf_counter()

    def leave_stream(self) -> None:
        with self.lock:
            self.active_streams = max(0, self.active_streams - 1)

    def is_loaded(self) -> bool:
        now = time.perf_counter()
        with self.lock:
            return self.last_active_ts > 0.0 and (now - self.last_active_ts) < 0.40

    def consume(self, nbytes: int, stop_event: threading.Event) -> bool:
        need = float(nbytes)
        while not stop_event.is_set():
            with self.lock:
                now = time.perf_counter()
                dt = max(0.0, now - self.last_refill)
                self.tokens = min(self.capacity, self.tokens + dt * self.rate_bps)
                self.last_refill = now
                if self.tokens >= need:
                    self.tokens -= need
                    self.last_active_ts = now
                    self.total_bytes += nbytes
                    return True
                wait_s = (need - self.tokens) / self.rate_bps
            # Cap sleep chunk so stop_event exits promptly
            time.sleep(min(max(wait_s, 0.0005), 0.025))
        return False


class LabServerState:
    def __init__(self, profile: LabProfile) -> None:
        self.profile = profile
        self.dl_bucket = SharedTokenBucket(profile.down_mbps)
        self.ul_bucket = SharedTokenBucket(profile.up_mbps)
        self.stop_event = threading.Event()
        self.ping_lock = threading.Lock()
        self.idle_ping_seq = 0
        self.load_phase_t0: float | None = None
        # Deterministic incompressible-ish payload block (64 KB)
        x = 0x9E3779B97F4A7C15
        buf = bytearray(65_536)
        for i in range(0, len(buf), 8):
            x ^= (x << 13) & 0xFFFFFFFFFFFFFFFF
            x ^= (x >> 7) & 0xFFFFFFFFFFFFFFFF
            x ^= (x << 17) & 0xFFFFFFFFFFFFFFFF
            buf[i : i + 8] = x.to_bytes(8, "little")
        self.payload_block = bytes(buf)

    def compute_ping_delay_s(self) -> float:
        p = self.profile
        dl_loaded = self.dl_bucket.is_loaded()
        ul_loaded = self.ul_bucket.is_loaded()
        now = time.perf_counter()

        with self.ping_lock:
            if not dl_loaded and not ul_loaded:
                seq = self.idle_ping_seq
                self.idle_ping_seq += 1
                self.load_phase_t0 = None
                jitter = p.jitter_pattern_ms[seq % len(p.jitter_pattern_ms)] if p.jitter_pattern_ms else 0.0
                # seq 0 is warmup; timed probes are seq >= 1
                spike = p.idle_spike_ms if seq in p.idle_spike_indices else 0.0
                ms = max(1.0, p.idle_rtt_ms + jitter + spike)
                return ms / 1000.0

            if self.load_phase_t0 is None:
                self.load_phase_t0 = now
            t_in_load = now - self.load_phase_t0

        bloat = p.down_bloat_ms if dl_loaded else p.up_bloat_ms
        if p.spiky_bloat and bloat > 0.0:
            # Square wave of bloat spikes after initial 0.8s ramp
            phase = (t_in_load % p.spiky_period_s) / p.spiky_period_s
            in_spike = phase < p.spiky_duty_cycle
            extra = bloat if in_spike else 0.0
        else:
            extra = bloat
        ms = max(1.0, p.idle_rtt_ms + extra)
        return ms / 1000.0


class ReusableThreadingTCPServer(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


def make_handler(state: LabServerState):
    class LabHTTPHandler(socketserver.BaseRequestHandler):
        def handle(self) -> None:
            sock: socket.socket = self.request
            try:
                sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                sock.settimeout(10.0)
            except OSError:
                return

            leftover = b""
            while not state.stop_event.is_set():
                # Read HTTP request headers
                raw = leftover
                while b"\r\n\r\n" not in raw:
                    try:
                        chunk = sock.recv(4096)
                    except (socket.timeout, OSError):
                        return
                    if not chunk:
                        return
                    raw += chunk
                    if len(raw) > 65_536:
                        return

                sep = raw.index(b"\r\n\r\n")
                hdr_bytes = raw[:sep]
                leftover = raw[sep + 4 :]

                lines = hdr_bytes.decode("latin-1", errors="replace").split("\r\n")
                if not lines:
                    return
                req_parts = lines[0].split()
                if len(req_parts) < 2:
                    return
                method, path = req_parts[0].upper(), req_parts[1]

                headers: dict[str, str] = {}
                for line in lines[1:]:
                    if ":" in line:
                        k, v = line.split(":", 1)
                        headers[k.strip().lower()] = v.strip()

                conn_hdr = headers.get("connection", "").lower()
                keep_alive = conn_hdr != "close"

                if method == "GET" and path.startswith("/empty"):
                    delay_s = state.compute_ping_delay_s()
                    precise_sleep(delay_s)
                    conn_val = "keep-alive" if keep_alive else "close"
                    resp = (
                        f"HTTP/1.1 200 OK\r\n"
                        f"Content-Length: 0\r\n"
                        f"Connection: {conn_val}\r\n\r\n"
                    ).encode("ascii")
                    try:
                        sock.sendall(resp)
                    except OSError:
                        return
                    if not keep_alive:
                        return

                elif method == "GET" and path.startswith("/garbage"):
                    # Parse ckSize (in MB) if supplied, default 50 MB
                    total_bytes = 50_000_000
                    if "ckSize=" in path:
                        try:
                            ck = int(path.split("ckSize=", 1)[1].split("&", 1)[0])
                            total_bytes = max(1_000_000, min(ck, 200) * 1_000_000)
                        except ValueError:
                            pass

                    # Simulate initial RTT (TTFB) before first payload byte
                    precise_sleep(state.profile.idle_rtt_ms / 1000.0)
                    hdr = (
                        f"HTTP/1.1 200 OK\r\n"
                        f"Content-Type: application/octet-stream\r\n"
                        f"Content-Length: {total_bytes}\r\n"
                        f"Connection: keep-alive\r\n\r\n"
                    ).encode("ascii")
                    try:
                        sock.sendall(hdr)
                    except OSError:
                        return

                    # Choose pacing chunk proportional to rate (~10-20ms per slice)
                    slice_size = int(max(4096, min(65_536, state.dl_bucket.rate_bps * 0.01)))
                    block = state.payload_block
                    sent = 0
                    state.dl_bucket.enter_stream()
                    try:
                        while sent < total_bytes and not state.stop_event.is_set():
                            n = min(slice_size, total_bytes - sent)
                            if not state.dl_bucket.consume(n, state.stop_event):
                                return
                            sock.sendall(block[:n])
                            sent += n
                    except OSError:
                        return
                    finally:
                        state.dl_bucket.leave_stream()

                elif method == "POST":
                    content_length = int(headers.get("content-length", "0") or "0")
                    # Keep server SO_RCVBUF >= 128 KB (>= 2x Linux 65 KB loopback MTU) so the
                    # kernel never advertises a Zero-Window / Silly Window Syndrome 200 ms stall
                    # on slow 2 Mbps links while still capping huge loopback buffering.
                    try:
                        rcv_buf = int(max(131_072, min(262_144, state.ul_bucket.rate_bps * 0.05)))
                        sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, rcv_buf)
                    except OSError:
                        pass

                    slice_size = int(max(4096, min(65_536, state.ul_bucket.rate_bps * 0.01)))
                    received = 0
                    state.ul_bucket.enter_stream()
                    try:
                        # Consume already-buffered body bytes from header read first
                        if leftover:
                            take = min(len(leftover), content_length)
                            leftover = leftover[take:]
                            received += take
                            if take > 0:
                                state.ul_bucket.consume(take, state.stop_event)

                        while received < content_length and not state.stop_event.is_set():
                            want = min(slice_size, content_length - received)
                            try:
                                data = sock.recv(want)
                            except (socket.timeout, OSError):
                                return
                            if not data:
                                return
                            if not state.ul_bucket.consume(len(data), state.stop_event):
                                return
                            received += len(data)
                    finally:
                        state.ul_bucket.leave_stream()

                    # Simulate 1 RTT response propagation before returning 200 OK
                    precise_sleep(state.profile.idle_rtt_ms / 1000.0)
                    conn_val = "keep-alive" if keep_alive else "close"
                    resp = (
                        f"HTTP/1.1 200 OK\r\n"
                        f"Content-Length: 2\r\n"
                        f"Connection: {conn_val}\r\n\r\nok"
                    ).encode("ascii")
                    try:
                        sock.sendall(resp)
                    except OSError:
                        return
                    if not keep_alive:
                        return
                else:
                    try:
                        sock.sendall(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    except OSError:
                        pass
                    return

    return LabHTTPHandler


def pct_err(measured: float | None, expected: float) -> float | None:
    if measured is None or expected <= 0:
        return None
    return round(((measured - expected) / expected) * 100.0, 2)


def run_profile(
    blip_bin: Path,
    profile: LabProfile,
    duration_override: int | None = None,
    extra_args: list[str] | None = None,
) -> dict[str, Any]:
    state = LabServerState(profile)
    server = ReusableThreadingTCPServer(("127.0.0.1", 0), make_handler(state))
    port = server.server_address[1]
    srv_thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
    srv_thread.start()

    dur = duration_override or profile.duration_s
    cmd = [
        str(blip_bin),
        "--cli",
        "--no-save",
        "--no-update-check",
        "--json",
        "--server",
        f"http://127.0.0.1:{port}/",
        "--duration",
        str(dur),
    ]
    if profile.bufferbloat_mode:
        cmd.append("--bufferbloat")
    if extra_args:
        cmd.extend(extra_args)

    t0 = time.monotonic()
    try:
        proc = subprocess.run(cmd, capture_output=True, text=True, timeout=max(60, dur * 6 + 30))
    finally:
        state.stop_event.set()
        server.shutdown()
        server.server_close()
        srv_thread.join(timeout=2.0)

    elapsed_s = round(time.monotonic() - t0, 2)
    if proc.returncode != 0:
        raise RuntimeError(f"blip failed on {profile.name} (rc={proc.returncode}): {proc.stderr or proc.stdout}")

    data = json.loads(proc.stdout)
    down_m = float(data.get("download_mbps", 0.0))
    up_m = float(data.get("upload_mbps", 0.0))
    ping_m = float(data.get("ping_ms", 0.0))
    jitter_m = data.get("jitter_ms")
    down_bloat = data.get("down_bloat_ms")
    up_bloat = data.get("up_bloat_ms")
    p95_bloat = data.get("p95_bloat_ms")
    blip_score = data.get("blip_score")
    down_err = pct_err(down_m, profile.down_mbps)
    up_err = pct_err(up_m, profile.up_mbps)
    ping_err = round(ping_m - profile.idle_rtt_ms, 2)

    checks: list[dict[str, Any]] = []
    checks.append(
        {
            "metric": "download_mbps",
            "expected": profile.down_mbps,
            "measured": down_m,
            "error": f"{down_err:+.1f}%",
            "pass": down_err is not None and abs(down_err) <= profile.down_tol_pct,
        }
    )
    checks.append(
        {
            "metric": "upload_mbps",
            "expected": profile.up_mbps,
            "measured": up_m,
            "error": f"{up_err:+.1f}%",
            "pass": up_err is not None and abs(up_err) <= profile.up_tol_pct,
        }
    )
    checks.append(
        {
            "metric": "ping_ms",
            "expected": profile.idle_rtt_ms,
            "measured": ping_m,
            "error": f"{ping_err:+.1f} ms",
            "pass": abs(ping_err) <= profile.ping_tol_ms,
        }
    )
    if profile.max_jitter_ms is not None and jitter_m is not None:
        jit_f = float(jitter_m)
        checks.append(
            {
                "metric": "idle_jitter_ms",
                "expected": f"<={profile.max_jitter_ms:.0f}",
                "measured": round(jit_f, 1),
                "error": f"{jit_f - profile.max_jitter_ms:+.1f} ms",
                "pass": jit_f <= profile.max_jitter_ms,
            }
        )
    if profile.bloat_tol_ms is not None:
        worst_exp = max(profile.down_bloat_ms, profile.up_bloat_ms)
        measured_worst = max(
            float(down_bloat) if down_bloat is not None else 0.0,
            float(up_bloat) if up_bloat is not None else 0.0,
        )
        b_err = round(measured_worst - worst_exp, 1)
        checks.append(
            {
                "metric": "bloat_ms",
                "expected": worst_exp,
                "measured": round(measured_worst, 1),
                "error": f"{b_err:+.1f} ms",
                "pass": abs(b_err) <= profile.bloat_tol_ms,
            }
        )
    if profile.min_loaded_bloat_ms is not None:
        db_val = float(down_bloat) if down_bloat is not None else 0.0
        ub_val = float(up_bloat) if up_bloat is not None else 0.0
        checks.append(
            {
                "metric": "spiky_down_bloat_ms",
                "expected": f">={profile.min_loaded_bloat_ms:.0f}",
                "measured": round(db_val, 1),
                "error": f"{db_val - profile.min_loaded_bloat_ms:+.1f} ms",
                "pass": db_val >= profile.min_loaded_bloat_ms,
            }
        )
        checks.append(
            {
                "metric": "spiky_up_bloat_ms",
                "expected": f">={profile.min_loaded_bloat_ms:.0f}",
                "measured": round(ub_val, 1),
                "error": f"{ub_val - profile.min_loaded_bloat_ms:+.1f} ms",
                "pass": ub_val >= profile.min_loaded_bloat_ms,
            }
        )

    passed = all(c["pass"] for c in checks)
    return {
        "profile": profile.name,
        "description": profile.description,
        "blip_version": data.get("version"),
        "elapsed_s": elapsed_s,
        "expected": {
            "down_mbps": profile.down_mbps,
            "up_mbps": profile.up_mbps,
            "idle_rtt_ms": profile.idle_rtt_ms,
            "down_bloat_ms": profile.down_bloat_ms,
            "up_bloat_ms": profile.up_bloat_ms,
            "expected_grade": profile.expected_grade,
        },
        "measured": {
            "down_mbps": down_m,
            "up_mbps": up_m,
            "down_mb": data.get("down_mb"),
            "up_mb": data.get("up_mb"),
            "server_received_up_mb": round(state.ul_bucket.total_bytes / 1_000_000.0, 2),
            "ping_ms": ping_m,
            "jitter_ms": jitter_m,
            "down_latency_ms": data.get("down_latency_ms"),
            "up_latency_ms": data.get("up_latency_ms"),
            "down_bloat_ms": down_bloat,
            "up_bloat_ms": up_bloat,
            "p95_bloat_ms": p95_bloat,
            "tail_spike": data.get("tail_spike"),
            "blip_score": blip_score,
            "down_streams": data.get("down_streams"),
            "up_streams": data.get("up_streams"),
            "down_loss_pct": data.get("down_loss_pct"),
            "up_loss_pct": data.get("up_loss_pct"),
            "saturation": data.get("saturation"),
        },
        "errors": {
            "down_pct": down_err,
            "up_pct": up_err,
            "ping_ms": ping_err,
        },
        "checks": checks,
        "pass": passed,
    }


def render_table(results: list[dict[str, Any]]) -> str:
    headers = [
        "Profile",
        "Down (Exp -> Got / Δ)",
        "Up (Exp -> Got / Δ)",
        "Ping (Exp -> Got)",
        "Bloat ↓/↑ (p95)",
        "Score",
        "Status",
    ]
    rows: list[list[str]] = []
    for r in results:
        e = r["expected"]
        m = r["measured"]
        err = r["errors"]
        dl_s = f"{e['down_mbps']:.0f} -> {m['down_mbps']:.1f} ({err['down_pct']:+.1f}%)"
        ul_s = f"{e['up_mbps']:.0f} -> {m['up_mbps']:.1f} ({err['up_pct']:+.1f}%)"
        pg_s = f"{e['idle_rtt_ms']:.0f} -> {m['ping_ms']:.1f} ({err['ping_ms']:+.1f}ms)"
        db = f"+{m['down_bloat_ms']:.0f}" if m["down_bloat_ms"] is not None else "--"
        ub = f"+{m['up_bloat_ms']:.0f}" if m["up_bloat_ms"] is not None else "--"
        p95 = f"+{m['p95_bloat_ms']:.0f}" if m["p95_bloat_ms"] is not None else "--"
        bloat_s = f"{db}/{ub} ({p95})"
        score_s = f"{m['blip_score'] or '--'}" + (f" (exp {e['expected_grade']})" if e["expected_grade"] else "")
        status = "PASS" if r["pass"] else "FAIL"
        rows.append([r["profile"], dl_s, ul_s, pg_s, bloat_s, score_s, status])

    widths = [len(h) for h in headers]
    for row in rows:
        for i, cell in enumerate(row):
            widths[i] = max(widths[i], len(cell))

    def fmt_row(cols: list[str]) -> str:
        return "│ " + " │ ".join(c.ljust(widths[i]) for i, c in enumerate(cols)) + " │"

    top = "┌─" + "─┬─".join("─" * w for w in widths) + "─┐"
    mid = "├─" + "─┼─".join("─" * w for w in widths) + "─┤"
    bot = "└─" + "─┴─".join("─" * w for w in widths) + "─┘"
    return "\n".join([top, fmt_row(headers), mid, *(fmt_row(r) for r in rows), bot])


def main() -> int:
    configure_stdio_utf8()
    parser = argparse.ArgumentParser(description="Stage 1 · Synthetic Test for blip (deterministic local simulator).")
    parser.add_argument("--blip-bin", type=Path, default=DEFAULT_BLIP_BIN, help="Path to blip binary")
    parser.add_argument(
        "--profiles",
        default=",".join(DEFAULT_ORDER),
        help=f"Comma-separated profiles (available: {','.join(DEFAULT_ORDER)})",
    )
    parser.add_argument("--duration", type=int, default=None, help="Override phase duration seconds")
    parser.add_argument("--quick", action="store_true", help="Shorter 4s phase duration for fast CI checks")
    parser.add_argument("--assert", dest="assert_pass", action="store_true", help="Exit non-zero if any profile fails")
    parser.add_argument("--json-out", type=Path, default=None, help="Write detailed Stage 1 JSON report to path")
    args = parser.parse_args()

    if not args.blip_bin.exists():
        print(f"blip binary not found: {args.blip_bin} (run `cargo build --release` first)", file=sys.stderr)
        return 2

    selected = [p.strip() for p in args.profiles.split(",") if p.strip()]
    for name in selected:
        if name not in PROFILES:
            print(f"Unknown Stage 1 profile: {name} (available: {', '.join(PROFILES)})", file=sys.stderr)
            return 2

    dur_override = 4 if args.quick and args.duration is None else args.duration
    results: list[dict[str, Any]] = []
    print(f"Running Stage 1 · Synthetic Test against {args.blip_bin}...")
    for name in selected:
        prof = PROFILES[name]
        print(f"  [{name}] {prof.description}...", flush=True)
        res = run_profile(args.blip_bin, prof, duration_override=dur_override)
        results.append(res)
        m = res["measured"]
        e = res["errors"]
        verdict = "PASS" if res["pass"] else "FAIL"
        print(
            f"  [{name}] {verdict}  down={m['down_mbps']:.2f} ({e['down_pct']:+.1f}%)  "
            f"up={m['up_mbps']:.2f} ({e['up_pct']:+.1f}%)  ping={m['ping_ms']:.1f}ms ({e['ping_ms']:+.1f}ms)  "
            f"bloat=+{m['down_bloat_ms']}/+{m['up_bloat_ms']}ms  score={m['blip_score']}  ({res['elapsed_s']}s)"
        )

    passed_count = sum(1 for r in results if r["pass"])
    print("\n" + render_table(results))
    print(f"\nStage 1 Synthetic Test Summary: {passed_count}/{len(results)} profiles passed.")

    report = {
        "timestamp": datetime.now().astimezone().isoformat(),
        "os": f"{platform.system()} {platform.machine()}",
        "blip_bin": str(args.blip_bin),
        "blip_version": results[0]["blip_version"] if results else "unknown",
        "passed": passed_count,
        "total": len(results),
        "all_passed": passed_count == len(results),
        "results": results,
    }
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(f"Saved Stage 1 JSON -> {args.json_out}")

    if args.assert_pass and not report["all_passed"]:
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
