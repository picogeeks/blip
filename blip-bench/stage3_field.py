#!/usr/bin/env python3
"""
Stage 3 · Real-World Multi-CLI Comparison, regression gate, and public
release-ledger harness for `blip` (`blip-bench`).

Runs `blip` sequentially (with randomized per-round ordering) against installed
reference CLIs (`speedtest`, `speedtest-go`, `cfspeedtest`, `cloudflare-speed-cli`,
`speedtest-tui`, `speed-cloudflare-cli`, `ndt7-client`, `librespeed-cli`,
`networkQuality`, `fast`), records version + methodology + git + network
metadata to JSONL, checks regressions against a baseline binary plus Stage 1
(Synthetic Test) and Stage 2 (Kernel Emulation) JSON reports, and exports
sanitized public release records & dashboards.
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import random
import shlex
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from datetime import datetime
from pathlib import Path
from typing import Any

try:
    import resource as _resource
except ImportError:
    _resource = None

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_OUT = REPO_ROOT / "benchmarks" / "results.jsonl"
DEFAULT_LATEST_MD = REPO_ROOT / "benchmarks" / "latest.md"
DEFAULT_REPORT_HTML = REPO_ROOT / "benchmarks" / "report.html"
DEFAULT_PUBLIC_JSON = REPO_ROOT / "benchmarks" / "public" / "releases.json"
DEFAULT_PUBLIC_HTML = REPO_ROOT / "docs" / "benchmarks" / "index.html"
IS_WINDOWS = platform.system() == "Windows"
DEFAULT_BLIP_BIN = REPO_ROOT / "target" / "release" / ("blip.exe" if IS_WINDOWS else "blip")

ALL_TOOLS = [
    "blip",
    "speedtest",
    "speedtest-go",
    "cfspeedtest",
    "cloudflare-speed-cli",
    "speedtest-tui",
    "speed-cloudflare-cli",
    "ndt7-client",
    "librespeed-cli",
    "networkQuality",
    "fast",
]

REF_PRIORITY = (
    "speedtest",
    "speedtest-go",
    "cfspeedtest",
    "cloudflare-speed-cli",
    "speed-cloudflare-cli",
    "ndt7-client",
    "networkQuality",
    "librespeed-cli",
    "speedtest-tui",
    "fast",
)


def configure_stdio_utf8() -> None:
    for stream in (sys.stdout, sys.stderr):
        reconfigure = getattr(stream, "reconfigure", None)
        if callable(reconfigure):
            try:
                reconfigure(encoding="utf-8", errors="replace")
            except Exception:
                pass


def format_local_ts(dt: datetime | None = None) -> str:
    local_dt = (dt or datetime.now().astimezone()).astimezone()
    tz_name = local_dt.tzname() or ""
    offset = local_dt.strftime("%z")
    offset_fmt = f"UTC{offset[:3]}:{offset[3:]}" if len(offset) == 5 else ""
    tz_part = f"{tz_name} ({offset_fmt})" if (tz_name and offset_fmt) else (tz_name or offset_fmt)
    return f"{local_dt.strftime('%d %b %Y, %H:%M:%S')} {tz_part}".strip()


def git_info() -> tuple[str, str]:
    sha = "unknown"
    branch = "unknown"
    try:
        sha = subprocess.check_output(
            ["git", "rev-parse", "--short", "HEAD"],
            cwd=REPO_ROOT,
            text=True,
            stderr=subprocess.DEVNULL,
        ).strip()
        branch = subprocess.check_output(
            ["git", "rev-parse", "--abbrev-ref", "HEAD"],
            cwd=REPO_ROOT,
            text=True,
            stderr=subprocess.DEVNULL,
        ).strip()
    except Exception:
        pass
    return sha, branch


def detect_tool_path(name: str, blip_bin: Path) -> str | None:
    if name == "networkQuality" and platform.system() != "Darwin":
        return None
    if name == "blip":
        if blip_bin.exists():
            return str(blip_bin)
        return shutil.which("blip.exe" if IS_WINDOWS else "blip")
    if IS_WINDOWS and name in ("fast", "speed-cloudflare-cli"):
        found = shutil.which(f"{name}.cmd") or shutil.which(name)
        if found:
            return found
    found = shutil.which(name)
    if found:
        return found
    # Also check standard Cargo & Go user bin dirs so freshly installed CLIs work out of the box.
    ext = ".exe" if IS_WINDOWS else ""
    for extra_dir in (Path.home() / ".cargo" / "bin", Path.home() / "go" / "bin"):
        cand = extra_dir / f"{name}{ext}"
        if cand.exists() and os.access(cand, os.X_OK):
            return str(cand)
    return None


def run_cmd(cmd: list[str], timeout: int = 120) -> tuple[int, str, str, float, dict[str, Any]]:
    t0 = time.monotonic()
    rusage_metrics: dict[str, Any] = {
        "cpu_time_s": None,
        "cpu_pct": None,
        "peak_rss_mb": None,
    }
    use_wait4 = hasattr(os, "wait4") and _resource is not None
    if use_wait4:
        # Redirect stdout/stderr to temp files rather than 64 KB pipes so verbose tools
        # (like ndt7-client NDJSON) can never deadlock `os.wait4`, and poll with WNOHANG
        # so `--timeout` is always enforced cleanly.
        with tempfile.TemporaryFile(mode="w+b") as out_f, tempfile.TemporaryFile(mode="w+b") as err_f:
            proc = subprocess.Popen(cmd, stdout=out_f, stderr=err_f)
            deadline = t0 + max(1, timeout)
            is_linux = platform.system() == "Linux"
            proc_hwm_kb: float | None = None
            while True:
                if is_linux:
                    # On Linux, os.wait4 ru_maxrss inherits the parent Python process's high-water RSS
                    # across fork(); /proc/<pid>/status VmHWM resets on execve() for true child RAM.
                    try:
                        for line in Path(f"/proc/{proc.pid}/status").read_text(encoding="ascii", errors="ignore").splitlines():
                            if line.startswith("VmHWM:"):
                                val_kb = float(line.split()[1])
                                if proc_hwm_kb is None or val_kb > proc_hwm_kb:
                                    proc_hwm_kb = val_kb
                                break
                    except (OSError, ValueError, IndexError):
                        pass
                pid, status, rusage = os.wait4(proc.pid, os.WNOHANG)
                if pid != 0:
                    break
                if time.monotonic() >= deadline:
                    proc.kill()
                    try:
                        os.wait4(proc.pid, 0)
                    except ChildProcessError:
                        pass
                    raise subprocess.TimeoutExpired(cmd, timeout)
                time.sleep(0.05)

            out_f.seek(0)
            err_f.seek(0)
            out = out_f.read().decode("utf-8", errors="replace")
            err = err_f.read().decode("utf-8", errors="replace")
            rc = os.waitstatus_to_exitcode(status)
            elapsed = max(time.monotonic() - t0, 0.001)
            cpu_time = float(rusage.ru_utime) + float(rusage.ru_stime)
            if is_linux and proc_hwm_kb is not None and proc_hwm_kb > 0:
                rss_mb = proc_hwm_kb / 1024.0
            else:
                max_rss = float(rusage.ru_maxrss)
                rss_mb = max_rss / (1024.0 * 1024.0) if platform.system() == "Darwin" else max_rss / 1024.0
            rusage_metrics = {
                "cpu_time_s": round(cpu_time, 2),
                "cpu_pct": round((cpu_time / elapsed) * 100.0, 1),
                "peak_rss_mb": round(rss_mb, 1),
            }
            return rc, out, err, elapsed, rusage_metrics
    else:
        proc = subprocess.run(
            cmd,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        elapsed = time.monotonic() - t0
        return proc.returncode, proc.stdout, proc.stderr, elapsed, rusage_metrics


def parse_blip(stdout: str, blip_args: list[str] | None = None) -> dict[str, Any]:
    data = json.loads(stdout)
    profile = data.get("profile") or {}
    streams: str | None = None
    if data.get("down_streams") is not None or data.get("up_streams") is not None:
        streams = f"{data.get('down_streams', '?')}↓/{data.get('up_streams', '?')}↑"
    elif blip_args:
        for i, tok in enumerate(blip_args):
            if tok == "--streams" and i + 1 < len(blip_args):
                streams = blip_args[i + 1]
                break
            if tok.startswith("--streams="):
                streams = tok.split("=", 1)[1]
                break
    if streams is None:
        streams = "auto (2–8)"
    return {
        "down_mbps": float(data.get("download_mbps", 0.0)),
        "up_mbps": float(data.get("upload_mbps", 0.0)),
        "ping_ms": data.get("ping_ms"),
        "jitter_ms": data.get("jitter_ms"),
        "packet_loss_pct": data.get("packet_loss_pct"),
        "loss_source": data.get("loss_source"),
        "down_latency_ms": data.get("down_latency_ms"),
        "up_latency_ms": data.get("up_latency_ms"),
        "down_bloat_ms": data.get("down_bloat_ms"),
        "up_bloat_ms": data.get("up_bloat_ms"),
        "p95_bloat_ms": data.get("p95_bloat_ms"),
        "blip_score": data.get("blip_score"),
        "gateway": data.get("gateway"),
        "timings": data.get("timings"),
        "streams": streams,
        "version": data.get("version"),
        "methodology_version": data.get("methodology_version"),
        "server": profile.get("server"),
        "edge": profile.get("edge"),
        "iface": profile.get("iface"),
        "vpn": profile.get("vpn"),
        "isp": profile.get("isp"),
        "location": profile.get("location"),
        "protocol": profile.get("protocol"),
        "down_mb": data.get("down_mb"),
        "up_mb": data.get("up_mb"),
    }


def parse_speedtest(stdout: str) -> dict[str, Any]:
    last_obj = None
    for line in stdout.strip().splitlines():
        line = line.strip()
        if line.startswith("{"):
            try:
                obj = json.loads(line)
                if obj.get("type") == "result" or "download" in obj:
                    last_obj = obj
            except json.JSONDecodeError:
                pass
    if last_obj is None:
        last_obj = json.loads(stdout)
    dl_obj = last_obj.get("download") or {}
    ul_obj = last_obj.get("upload") or {}
    dl_bps = float(dl_obj.get("bandwidth", 0.0)) * 8.0
    ul_bps = float(ul_obj.get("bandwidth", 0.0)) * 8.0
    dl_bytes = dl_obj.get("bytes")
    ul_bytes = ul_obj.get("bytes")
    ping = last_obj.get("ping") or {}
    srv = last_obj.get("server") or {}
    loc = srv.get("location") or ""
    name = srv.get("name") or ""
    server_str = f"{name} ({loc})" if (name and loc) else (name or loc)
    dl_lat = (dl_obj.get("latency") or {}).get("iqm")
    ul_lat = (ul_obj.get("latency") or {}).get("iqm")
    return {
        "down_mbps": round(dl_bps / 1_000_000.0, 2),
        "up_mbps": round(ul_bps / 1_000_000.0, 2),
        "down_mb": round(float(dl_bytes) / 1_000_000.0, 1) if dl_bytes is not None else None,
        "up_mb": round(float(ul_bytes) / 1_000_000.0, 1) if ul_bytes is not None else None,
        "ping_ms": ping.get("latency"),
        "jitter_ms": ping.get("jitter"),
        "packet_loss_pct": last_obj.get("packetLoss"),
        "down_latency_ms": round(float(dl_lat), 1) if dl_lat is not None else None,
        "up_latency_ms": round(float(ul_lat), 1) if ul_lat is not None else None,
        "server": server_str,
    }


def parse_cfspeedtest(stdout: str) -> dict[str, Any]:
    """Parse JSON from `cfspeedtest --output-format json`."""
    data = json.loads(stdout)

    # Current cfspeedtest crate schema: {"metadata": ..., "speed_measurements": [...], "latency_measurement": {...}}
    measurements = data.get("speed_measurements")
    if isinstance(measurements, list):
        def pick_best(kind: str) -> float:
            cands = [
                m for m in measurements
                if str(m.get("test_type", "")).lower() == kind
                and int(m.get("successes") or 0) > 0
            ]
            if not cands:
                return 0.0
            # Largest completed payload tier reflects sustained throughput (Cloudflare methodology)
            best = max(cands, key=lambda m: int(m.get("payload_size") or 0))
            val = best.get("median") if best.get("median") is not None else best.get("avg")
            return round(float(val or 0.0), 2)

        lat_m = data.get("latency_measurement") or {}
        samples = [float(x) for x in (lat_m.get("latency_measurements") or []) if x is not None]
        if samples:
            ping_ms = round(statistics.median(samples), 2)
            jitter_ms = (
                round(
                    sum(abs(samples[i] - samples[i - 1]) for i in range(1, len(samples)))
                    / (len(samples) - 1),
                    2,
                )
                if len(samples) >= 2
                else 0.0
            )
        else:
            avg_lat = lat_m.get("avg_latency_ms")
            ping_ms = round(float(avg_lat), 2) if avg_lat is not None else None
            jitter_ms = None
        meta = data.get("metadata") or {}
        colo = meta.get("colo") or ""
        return {
            "down_mbps": pick_best("download"),
            "up_mbps": pick_best("upload"),
            "down_mb": None,
            "up_mb": None,
            "ping_ms": ping_ms,
            "jitter_ms": jitter_ms,
            "server": f"Cloudflare {colo}".strip() if colo else "speed.cloudflare.com",
        }

    # Fallback for older cfspeedtest dict schema
    dl = data.get("download")
    ul = data.get("upload")

    def extract_mbps(val: Any, fallback_key: str) -> float:
        if isinstance(val, (int, float)):
            return round(float(val), 2)
        if isinstance(val, dict):
            for k in ("percentile_90_mbps", "median_mbps", "average_mbps", "mbps"):
                if val.get(k) is not None:
                    return round(float(val[k]), 2)
            for k in ("percentile_90_bps", "median_bps", "average_bps", "bps"):
                if val.get(k) is not None:
                    return round(float(val[k]) / 1_000_000.0, 2)
        if data.get(fallback_key) is not None:
            return round(float(data[fallback_key]), 2)
        return 0.0

    lat_obj = data.get("latency")
    if isinstance(lat_obj, dict):
        ping_ms = lat_obj.get("latency_ms") or lat_obj.get("median_ms") or lat_obj.get("avg_ms")
        jitter_ms = lat_obj.get("jitter_ms")
    else:
        ping_ms = lat_obj if isinstance(lat_obj, (int, float)) else data.get("latency_ms")
        jitter_ms = data.get("jitter") or data.get("jitter_ms")

    srv = data.get("server")
    if isinstance(srv, dict):
        srv_str = f"Cloudflare {srv.get('iata', '')} ({srv.get('city', '')})".strip()
    else:
        srv_str = str(srv) if srv else "speed.cloudflare.com"

    return {
        "down_mbps": extract_mbps(dl, "download_mbps"),
        "up_mbps": extract_mbps(ul, "upload_mbps"),
        "down_mb": None,
        "up_mb": None,
        "ping_ms": round(float(ping_ms), 2) if ping_ms is not None else None,
        "jitter_ms": round(float(jitter_ms), 2) if jitter_ms is not None else None,
        "server": srv_str,
    }


def parse_cloudflare_speed_cli(stdout: str) -> dict[str, Any]:
    """Parse JSON from Rust `cloudflare-speed-cli --json --auto-save false`."""
    data = json.loads(stdout)
    dl = data.get("download") or {}
    ul = data.get("upload") or {}
    idle = data.get("idle_latency") or {}
    dl_lat = data.get("loaded_latency_download") or {}
    ul_lat = data.get("loaded_latency_upload") or {}
    udp = (data.get("experimental_udp") or {}).get("latency") or {}
    loss_pct = None
    if udp.get("sent"):
        sent = float(udp["sent"])
        recv = float(udp.get("received", 0))
        if sent > 0:
            loss_pct = round(((sent - recv) / sent) * 100.0, 2)
    elif idle.get("sent"):
        sent = float(idle["sent"])
        recv = float(idle.get("received", 0))
        if sent > 0:
            loss_pct = round(((sent - recv) / sent) * 100.0, 2)

    colo = ((data.get("meta") or {}).get("colo")) or {}
    srv = f"Cloudflare {colo.get('iata', '')}".strip() if isinstance(colo, dict) and colo.get("iata") else "speed.cloudflare.com"
    dl_bytes = dl.get("bytes")
    ul_bytes = ul.get("bytes")
    return {
        "down_mbps": round(float(dl.get("mbps") or 0.0), 2),
        "up_mbps": round(float(ul.get("mbps") or 0.0), 2),
        "down_mb": round(float(dl_bytes) / 1_000_000.0, 1) if dl_bytes is not None else None,
        "up_mb": round(float(ul_bytes) / 1_000_000.0, 1) if ul_bytes is not None else None,
        "ping_ms": round(float(idle["median_ms"]), 2) if idle.get("median_ms") is not None else None,
        "jitter_ms": round(float(idle["jitter_ms"]), 2) if idle.get("jitter_ms") is not None else None,
        "packet_loss_pct": loss_pct,
        "down_latency_ms": round(float(dl_lat["median_ms"]), 1) if dl_lat.get("median_ms") is not None else None,
        "up_latency_ms": round(float(ul_lat["median_ms"]), 1) if ul_lat.get("median_ms") is not None else None,
        "streams": "6↓/6↑",
        "server": srv,
    }


def parse_speedtest_tui(stdout: str) -> dict[str, Any]:
    """Parse JSON from Rust `speedtest-tui --json`."""
    data = json.loads(stdout)
    ping = data.get("ping") or {}
    dl = data.get("download") or {}
    ul = data.get("upload") or {}
    dl_bytes = dl.get("bytes_transferred")
    ul_bytes = ul.get("bytes_transferred")
    prov = data.get("provider") or "cloudflare"
    return {
        "down_mbps": round(float(dl.get("speed_mbps") or 0.0), 2),
        "up_mbps": round(float(ul.get("speed_mbps") or 0.0), 2),
        "down_mb": round(float(dl_bytes) / 1_000_000.0, 1) if dl_bytes is not None else None,
        "up_mb": round(float(ul_bytes) / 1_000_000.0, 1) if ul_bytes is not None else None,
        "ping_ms": round(float(ping["latency_ms"]), 2) if ping.get("latency_ms") is not None else None,
        "jitter_ms": round(float(ping["jitter_ms"]), 2) if ping.get("jitter_ms") is not None else None,
        "packet_loss_pct": round(float(ping["packet_loss_percent"]), 2) if ping.get("packet_loss_percent") is not None else None,
        "server": f"speedtest-tui ({prov})",
    }


def parse_speedtest_go(stdout: str) -> dict[str, Any]:
    """Parse JSON from Go `speedtest-go --json` (dl_speed/ul_speed are bytes/sec, latency in ns)."""
    data = json.loads(stdout)
    servers = data.get("servers") or []
    srv = servers[0] if servers else {}
    dl_mbps = round((float(srv.get("dl_speed") or 0.0) * 8.0) / 1_000_000.0, 2)
    ul_mbps = round((float(srv.get("ul_speed") or 0.0) * 8.0) / 1_000_000.0, 2)
    lat_ns = srv.get("latency")
    jit_ns = srv.get("jitter")
    ping_ms = round(float(lat_ns) / 1_000_000.0, 2) if lat_ns is not None else None
    jitter_ms = round(float(jit_ns) / 1_000_000.0, 2) if jit_ns is not None else None
    pl = srv.get("packet_loss") or {}
    loss_pct = None
    if isinstance(pl, dict) and pl.get("max") is not None and pl.get("sent") is not None:
        total = int(pl["max"]) + 1
        sent = int(pl["sent"])
        if total > 0:
            loss_pct = round(max(0.0, (total - sent) / total) * 100.0, 2)
    sponsor = srv.get("sponsor") or ""
    loc = srv.get("name") or ""
    srv_name = f"{sponsor} ({loc})" if (sponsor and loc) else (sponsor or loc or "Ookla (speedtest-go)")
    return {
        "down_mbps": dl_mbps,
        "up_mbps": ul_mbps,
        "down_mb": None,
        "up_mb": None,
        "ping_ms": ping_ms,
        "jitter_ms": jitter_ms,
        "packet_loss_pct": loss_pct,
        "server": srv_name,
    }


def parse_speed_cloudflare_cli(stdout: str) -> dict[str, Any]:
    """Parse JSON from Node `speed-cloudflare-cli --json`."""
    data = json.loads(stdout)
    dl = data.get("download") or data.get("downloadSpeed") or 0.0
    ul = data.get("upload") or data.get("uploadSpeed") or 0.0
    # Some versions emit bps, others Mbps
    if isinstance(dl, (int, float)) and dl > 100_000:
        dl = dl / 1_000_000.0
    if isinstance(ul, (int, float)) and ul > 100_000:
        ul = ul / 1_000_000.0
    return {
        "down_mbps": round(float(dl), 2),
        "up_mbps": round(float(ul), 2),
        "down_mb": None,
        "up_mb": None,
        "ping_ms": data.get("latency") or data.get("ping"),
        "jitter_ms": data.get("jitter"),
        "server": data.get("serverLocation") or "speed.cloudflare.com",
    }


def parse_ndt7(stdout: str) -> dict[str, Any]:
    """Parse NDJSON or summary JSON emitted by `ndt7-client -format json`."""
    dl_mbps: float | None = None
    ul_mbps: float | None = None
    dl_bytes: float | None = None
    ul_bytes: float | None = None
    min_rtt_ms: float | None = None
    loss_pct: float | None = None
    server_fqdn = "M-Lab ndt7"

    for line in stdout.strip().splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue

        # Final summary object shape (ndt7-client-go emits summary JSON on stdout)
        if "Download" in obj or "Upload" in obj:
            srv = obj.get("ServerFQDN") or obj.get("server_fqdn")
            if srv:
                server_fqdn = f"M-Lab ({srv})"
            dl = obj.get("Download") or {}
            ul = obj.get("Upload") or {}
            if dl.get("Throughput", {}).get("Value") is not None:
                dl_mbps = round(float(dl["Throughput"]["Value"]), 2)
            if ul.get("Throughput", {}).get("Value") is not None:
                ul_mbps = round(float(ul["Throughput"]["Value"]), 2)
            if dl.get("Latency", {}).get("Value") is not None:
                min_rtt_ms = round(float(dl["Latency"]["Value"]), 2)
            if dl.get("Retransmission", {}).get("Value") is not None:
                loss_pct = round(float(dl["Retransmission"]["Value"]), 2)
            continue

        # Event envelope shape: {"Key": "...", "Value": {...}}
        key = (obj.get("Key") or "").lower()
        val = obj.get("Value") or {}
        if key == "connected" and isinstance(val, dict):
            if val.get("Server"):
                server_fqdn = f"M-Lab ({val['Server']})"
        elif key == "measurement" and isinstance(val, dict):
            test = (val.get("Test") or "").lower()
            app = val.get("AppInfo") or {}
            tcp = val.get("TCPInfo") or {}
            elapsed_us = float(app.get("ElapsedTime") or 0.0)
            num_bytes = float(app.get("NumBytes") or 0.0)
            if elapsed_us > 0 and num_bytes > 0:
                mbps = round((num_bytes * 8.0) / elapsed_us, 2)
                if test == "download":
                    dl_mbps = mbps
                    dl_bytes = num_bytes
                elif test == "upload":
                    ul_mbps = mbps
                    ul_bytes = num_bytes
            rtt_us = tcp.get("MinRTT")
            if rtt_us is not None and float(rtt_us) > 0:
                cand = float(rtt_us) / 1000.0
                min_rtt_ms = round(cand if min_rtt_ms is None else min(min_rtt_ms, cand), 2)
            segs_out = float(tcp.get("SegsOut") or 0.0)
            retrans = float(tcp.get("TotalRetrans") or tcp.get("BytesRetrans") or 0.0)
            if segs_out > 0 and tcp.get("TotalRetrans") is not None:
                loss_pct = round((retrans / segs_out) * 100.0, 2)

    return {
        "down_mbps": dl_mbps or 0.0,
        "up_mbps": ul_mbps or 0.0,
        "down_mb": round(dl_bytes / 1_000_000.0, 1) if dl_bytes is not None else None,
        "up_mb": round(ul_bytes / 1_000_000.0, 1) if ul_bytes is not None else None,
        "ping_ms": min_rtt_ms,
        "jitter_ms": None,
        "packet_loss_pct": loss_pct,
        "server": server_fqdn,
    }


def parse_network_quality(stdout: str) -> dict[str, Any]:
    data = json.loads(stdout)
    dl_bps = float(data.get("dl_throughput", 0.0))
    ul_bps = float(data.get("ul_throughput", 0.0))
    dl_bytes = data.get("dl_bytes_transferred") or data.get("dl_bytes")
    ul_bytes = data.get("ul_bytes_transferred") or data.get("ul_bytes")
    dl_flows = data.get("dl_flows")
    ul_flows = data.get("ul_flows")
    streams = f"{dl_flows}↓/{ul_flows}↑" if (dl_flows is not None or ul_flows is not None) else None
    dl_rpm = data.get("dl_responsiveness")
    ul_rpm = data.get("ul_responsiveness")
    dl_lat = (60_000.0 / float(dl_rpm)) if dl_rpm and float(dl_rpm) > 0 else None
    ul_lat = (60_000.0 / float(ul_rpm)) if ul_rpm and float(ul_rpm) > 0 else None
    return {
        "down_mbps": round(dl_bps / 1_000_000.0, 2),
        "up_mbps": round(ul_bps / 1_000_000.0, 2),
        "down_mb": round(float(dl_bytes) / 1_000_000.0, 1) if dl_bytes is not None else None,
        "up_mb": round(float(ul_bytes) / 1_000_000.0, 1) if ul_bytes is not None else None,
        "streams": streams,
        "ping_ms": data.get("base_rtt"),
        "jitter_ms": None,
        "down_latency_ms": round(dl_lat, 1) if dl_lat is not None else None,
        "up_latency_ms": round(ul_lat, 1) if ul_lat is not None else None,
        "server": "Apple networkQuality",
    }


def parse_fast(stdout: str) -> dict[str, Any]:
    data = json.loads(stdout)
    dl_mb = data.get("downloaded")
    ul_mb = data.get("uploaded")
    return {
        "down_mbps": float(data.get("downloadSpeed", 0.0)),
        "up_mbps": float(data.get("uploadSpeed", 0.0)),
        "down_mb": round(float(dl_mb), 1) if dl_mb is not None else None,
        "up_mb": round(float(ul_mb), 1) if ul_mb is not None else None,
        "ping_ms": data.get("latency"),
        "jitter_ms": None,
        "down_latency_ms": data.get("bufferBloat"),
        "server": "Netflix Fast (OCA)",
    }


def parse_librespeed(stdout: str) -> dict[str, Any]:
    data = json.loads(stdout)
    if isinstance(data, list):
        data = data[0] if data else {}
    srv = data.get("server") or {}
    dl_bytes = data.get("bytes_received")
    ul_bytes = data.get("bytes_sent")
    return {
        "down_mbps": float(data.get("download", 0.0)),
        "up_mbps": float(data.get("upload", 0.0)),
        "down_mb": round(float(dl_bytes) / 1_000_000.0, 1) if dl_bytes is not None else None,
        "up_mb": round(float(ul_bytes) / 1_000_000.0, 1) if ul_bytes is not None else None,
        "ping_ms": data.get("ping"),
        "jitter_ms": data.get("jitter"),
        "server": srv.get("name") or "LibreSpeed",
    }


def run_single_tool(
    tool: str,
    exe: str,
    blip_args: list[str],
    timeout: int,
) -> dict[str, Any]:
    if tool == "blip":
        cmd = [exe, "--cli", "--no-save", "--no-update-check", "--json", *blip_args]
        parser = lambda s: parse_blip(s, blip_args)
    elif tool == "baseline":
        cmd = [exe, "--cli", "--no-save", "--no-update-check", "--json"]
        parser = lambda s: parse_blip(s, None)
    elif tool == "speedtest":
        cmd = [exe, "--format=json", "--accept-license", "--accept-gdpr"]
        parser = parse_speedtest
    elif tool == "speedtest-go":
        cmd = [exe, "--json"]
        parser = parse_speedtest_go
    elif tool == "cfspeedtest":
        cmd = [exe, "--output-format", "json"]
        parser = parse_cfspeedtest
    elif tool == "cloudflare-speed-cli":
        cmd = [exe, "--json", "--auto-save", "false"]
        parser = parse_cloudflare_speed_cli
    elif tool == "speedtest-tui":
        cmd = [exe, "--json"]
        parser = parse_speedtest_tui
    elif tool == "speed-cloudflare-cli":
        cmd = [exe, "--json"]
        parser = parse_speed_cloudflare_cli
    elif tool == "ndt7-client":
        cmd = [exe, "-format", "json", "-quiet"]
        parser = parse_ndt7
    elif tool == "networkQuality":
        cmd = [exe, "-s", "-c"]
        parser = parse_network_quality
    elif tool == "fast":
        cmd = [exe, "--upload", "--json"]
        parser = parse_fast
    elif tool == "librespeed-cli":
        cmd = [exe, "--json"]
        parser = parse_librespeed
    else:
        raise ValueError(f"Unknown tool: {tool}")

    rc, out, err, elapsed, rusage = run_cmd(cmd, timeout=timeout)
    if rc != 0:
        raise RuntimeError(f"{tool} exited {rc}: {(err or out).strip()[:300]}")
    parsed = parser(out)
    parsed["elapsed_s"] = round(elapsed, 2)
    parsed["cpu_time_s"] = rusage["cpu_time_s"]
    parsed["cpu_pct"] = rusage["cpu_pct"]
    parsed["peak_rss_mb"] = rusage["peak_rss_mb"]
    return parsed


def median_or_none(vals: list[float | None]) -> float | None:
    clean = [float(v) for v in vals if v is not None]
    return round(statistics.median(clean), 2) if clean else None


def spread_pct_or_none(vals: list[float | None]) -> float | None:
    clean = [float(v) for v in vals if v is not None]
    if len(clean) < 2:
        return None
    med = statistics.median(clean)
    if med <= 0:
        return None
    return round(((max(clean) - min(clean)) / med) * 100.0, 1)


def fmt_val(v: float | None, suffix: str = "") -> str:
    return f"{v:.2f}{suffix}" if v is not None else "--"


def fmt_val1(v: float | None, suffix: str = "") -> str:
    return f"{v:.1f}{suffix}" if v is not None else "--"


def pct_delta(val: float | None, ref: float | None) -> str:
    if val is None or ref is None or ref <= 0:
        return "--"
    d = ((val - ref) / ref) * 100.0
    sign = "+" if d >= 0 else ""
    return f"{sign}{d:.1f}%"


def pct_delta_num(val: float | None, ref: float | None) -> float | None:
    if val is None or ref is None or ref <= 0:
        return None
    return round(((val - ref) / ref) * 100.0, 2)


def render_box_table(headers: list[str], rows: list[list[str]], right_align: set[int] | None = None) -> str:
    right_align = right_align or set()
    widths = [len(h) for h in headers]
    for row in rows:
        for i, cell in enumerate(row):
            widths[i] = max(widths[i], len(cell))

    def fmt_row(cols: list[str]) -> str:
        cells = []
        for i, c in enumerate(cols):
            cells.append(c.rjust(widths[i]) if i in right_align else c.ljust(widths[i]))
        return "│ " + " │ ".join(cells) + " │"

    top = "┌─" + "─┬─".join("─" * w for w in widths) + "─┐"
    mid = "├─" + "─┼─".join("─" * w for w in widths) + "─┤"
    bot = "└─" + "─┴─".join("─" * w for w in widths) + "─┘"
    out = [top, fmt_row(headers), mid]
    for r in rows:
        out.append(fmt_row(r))
    out.append(bot)
    return "\n".join(out)


def compute_total_data_mb(tool_runs: dict[str, list[dict[str, Any]]]) -> tuple[float, float, float]:
    tot_dl = 0.0
    tot_ul = 0.0
    for runs in tool_runs.values():
        for r in runs:
            if r.get("down_mb") is not None:
                tot_dl += float(r["down_mb"])
            if r.get("up_mb") is not None:
                tot_ul += float(r["up_mb"])
    tot_dl = round(tot_dl, 1)
    tot_ul = round(tot_ul, 1)
    return tot_dl, tot_ul, round(tot_dl + tot_ul, 1)


def build_summary_table(
    tool_runs: dict[str, list[dict[str, Any]]],
    ref_tool: str | None,
) -> tuple[list[dict[str, Any]], str, str, dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    ref_dl = None
    ref_ul = None
    ref_spread_dl = None
    ref_spread_ul = None
    if ref_tool and ref_tool in tool_runs and tool_runs[ref_tool]:
        ref_dl = median_or_none([r.get("down_mbps") for r in tool_runs[ref_tool]])
        ref_ul = median_or_none([r.get("up_mbps") for r in tool_runs[ref_tool]])
        ref_spread_dl = spread_pct_or_none([r.get("down_mbps") for r in tool_runs[ref_tool]])
        ref_spread_ul = spread_pct_or_none([r.get("up_mbps") for r in tool_runs[ref_tool]])

    max_ref_spread = max((s for s in (ref_spread_dl, ref_spread_ul) if s is not None), default=None)
    noise_info = {
        "ref_tool": ref_tool,
        "ref_spread_down_pct": ref_spread_dl,
        "ref_spread_up_pct": ref_spread_ul,
        "isp_noisy": max_ref_spread is not None and max_ref_spread > 20.0,
    }

    for tool, runs in tool_runs.items():
        if not runs:
            continue
        dl = median_or_none([r.get("down_mbps") for r in runs])
        ul = median_or_none([r.get("up_mbps") for r in runs])
        dl_spread = spread_pct_or_none([r.get("down_mbps") for r in runs])
        ul_spread = spread_pct_or_none([r.get("up_mbps") for r in runs])
        dl_mb = median_or_none([r.get("down_mb") for r in runs])
        ul_mb = median_or_none([r.get("up_mb") for r in runs])
        ping = median_or_none([r.get("ping_ms") for r in runs])
        jitter = median_or_none([r.get("jitter_ms") for r in runs])
        loss = median_or_none([r.get("packet_loss_pct") for r in runs])
        elapsed = median_or_none([r.get("elapsed_s") for r in runs])
        cpu_time_s = median_or_none([r.get("cpu_time_s") for r in runs])
        cpu_pct = median_or_none([r.get("cpu_pct") for r in runs])
        peak_rss_mb = median_or_none([r.get("peak_rss_mb") for r in runs])
        down_latency_ms = median_or_none([r.get("down_latency_ms") for r in runs])
        up_latency_ms = median_or_none([r.get("up_latency_ms") for r in runs])
        down_bloat_ms = median_or_none([r.get("down_bloat_ms") for r in runs])
        up_bloat_ms = median_or_none([r.get("up_bloat_ms") for r in runs])
        blip_score = next((r.get("blip_score") for r in reversed(runs) if r.get("blip_score")), None)
        streams = next((r.get("streams") for r in reversed(runs) if r.get("streams")), None)
        rows.append(
            {
                "tool": tool,
                "samples": len(runs),
                "down_mbps": dl,
                "down_spread_pct": dl_spread,
                "up_mbps": ul,
                "up_spread_pct": ul_spread,
                "down_mb": dl_mb,
                "up_mb": ul_mb,
                "ping_ms": ping,
                "jitter_ms": jitter,
                "packet_loss_pct": loss,
                "down_latency_ms": down_latency_ms,
                "up_latency_ms": up_latency_ms,
                "down_bloat_ms": down_bloat_ms,
                "up_bloat_ms": up_bloat_ms,
                "blip_score": blip_score,
                "elapsed_s": elapsed,
                "cpu_time_s": cpu_time_s,
                "cpu_pct": cpu_pct,
                "peak_rss_mb": peak_rss_mb,
                "streams": streams,
                "down_delta": pct_delta(dl, ref_dl) if tool != ref_tool else "ref",
                "up_delta": pct_delta(ul, ref_ul) if tool != ref_tool else "ref",
                "server": runs[-1].get("server") or "",
            }
        )

    lines = [
        "| Tool | Runs | Streams | Down (Mbps) | Δ Down | Up (Mbps) | Δ Up | Ping / Jit (ms) | Loaded ↓/↑ (ms) | Loss % | Score | Time (s) | CPU % | RAM (MB) | Server |",
        "| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :--- |",
    ]
    term_rows: list[list[str]] = []
    qual_rows: list[list[str]] = []
    res_rows: list[list[str]] = []
    for r in rows:
        streams_str = r["streams"] or "--"
        pj_str = f"{fmt_val1(r['ping_ms'])} / {fmt_val1(r['jitter_ms'])}"
        ld_str = f"{fmt_val1(r['down_latency_ms'])} / {fmt_val1(r['up_latency_ms'])}"
        loss_str = fmt_val1(r["packet_loss_pct"], "%") if r["packet_loss_pct"] is not None else "--"
        score_str = r["blip_score"] or "--"
        lines.append(
            f"| `{r['tool']}` | {r['samples']} | {streams_str} | {fmt_val(r['down_mbps'])} | {r['down_delta']} | "
            f"{fmt_val(r['up_mbps'])} | {r['up_delta']} | {pj_str} | {ld_str} | {loss_str} | {score_str} | "
            f"{fmt_val(r['elapsed_s'])} | {fmt_val1(r['cpu_pct'], '%')} | {fmt_val1(r['peak_rss_mb'])} | {r['server']} |"
        )
        term_rows.append(
            [
                r["tool"],
                str(r["samples"]),
                fmt_val(r["down_mbps"]),
                r["down_delta"],
                fmt_val1(r["down_spread_pct"], "%") if r["down_spread_pct"] is not None else "--",
                fmt_val(r["up_mbps"]),
                r["up_delta"],
                fmt_val1(r["up_spread_pct"], "%") if r["up_spread_pct"] is not None else "--",
                fmt_val1(r["ping_ms"]),
                r["server"][:28],
            ]
        )
        qual_rows.append(
            [
                r["tool"],
                fmt_val1(r["ping_ms"], " ms"),
                fmt_val1(r["jitter_ms"], " ms"),
                loss_str,
                ld_str,
                score_str,
            ]
        )
        res_rows.append(
            [
                r["tool"],
                streams_str,
                fmt_val1(r["cpu_pct"], "%"),
                fmt_val(r["cpu_time_s"], "s"),
                fmt_val1(r["peak_rss_mb"], " MB"),
                fmt_val(r["elapsed_s"], "s"),
                f"{fmt_val1(r['down_mb'])}/{fmt_val1(r['up_mb'])} MB",
            ]
        )
    speed_table = render_box_table(
        ["Tool", "Runs", "Down Mbps", "Δ Down", "Spread ↓", "Up Mbps", "Δ Up", "Spread ↑", "Ping ms", "Server"],
        term_rows,
        right_align={1, 2, 3, 4, 5, 6, 7, 8},
    )
    qual_table = render_box_table(
        ["Tool", "Idle Ping", "Jitter", "Loss", "Loaded ↓/↑ (ms)", "Score"],
        qual_rows,
        right_align={1, 2, 3, 4},
    )
    res_table = render_box_table(
        ["Tool", "Streams", "Avg CPU", "CPU Time", "Peak RAM", "Wall Time", "Data ↓/↑"],
        res_rows,
        right_align={2, 3, 4, 5, 6},
    )
    term_table = (
        speed_table
        + "\n\nLatency, Loss & Bufferbloat:\n"
        + qual_table
        + "\n\nSystem Load & Concurrency:\n"
        + res_table
    )
    return rows, "\n".join(lines), term_table, noise_info


def evaluate_regression_gate(
    summary_rows: list[dict[str, Any]],
    ref_tool: str | None,
    stage1_report: dict[str, Any] | None,
    max_regression_pct: float = 8.0,
    stage2_report: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Check blip against baseline binary (if present), Stage 1, and Stage 2 assertions."""
    by_tool = {r["tool"]: r for r in summary_rows}
    blip = by_tool.get("blip")
    base = by_tool.get("baseline")
    ref = by_tool.get(ref_tool) if ref_tool else None

    checks: list[dict[str, Any]] = []
    if stage1_report is not None:
        checks.append(
            {
                "name": "Stage 1 · Synthetic Test",
                "detail": f"{stage1_report.get('passed', 0)}/{stage1_report.get('total', 0)} profiles passed",
                "pass": bool(stage1_report.get("all_passed")),
            }
        )
    if stage2_report is not None:
        checks.append(
            {
                "name": "Stage 2 · Kernel Emulation",
                "detail": f"{stage2_report.get('passed', 0)}/{stage2_report.get('total', 0)} profiles passed",
                "pass": bool(stage2_report.get("all_passed")),
            }
        )

    if blip and base:
        verified_no_inflation = bool((stage1_report or {}).get("all_passed")) and (
            stage2_report is None or bool(stage2_report.get("all_passed"))
        )
        if ref and ref.get("down_mbps"):
            # Download vs reference (skip hard fail when reference itself is noisy >25% spread,
            # or when Stage 1+2 verified zero inflation and blip saturates faster than ref).
            b_dl = float(blip.get("down_mbps") or 0.0)
            o_dl = float(base.get("down_mbps") or 0.0)
            r_dl = float(ref.get("down_mbps") or 0.0)
            ref_dl_spread = ref.get("down_spread_pct")
            dl_chg = pct_delta_num(b_dl, o_dl) or 0.0
            if ref_dl_spread is not None and ref_dl_spread > 25.0:
                checks.append(
                    {
                        "name": "Download vs Baseline (noisy ref)",
                        "detail": f"ref spread {ref_dl_spread:.1f}% noisy; new {b_dl:.1f} vs base {o_dl:.1f} Mbps ({dl_chg:+.1f}%)",
                        "pass": dl_chg >= -max_regression_pct,
                    }
                )
            elif verified_no_inflation and b_dl >= r_dl:
                rel = pct_delta_num(b_dl, r_dl) or 0.0
                checks.append(
                    {
                        "name": "Download Saturation vs Reference",
                        "detail": f"{b_dl:.1f} vs ref {r_dl:.1f} Mbps ({rel:+.1f}%; Stage 1+2 verified zero inflation)",
                        "pass": dl_chg >= -max_regression_pct,
                    }
                )
            else:
                b_err = abs(pct_delta_num(b_dl, r_dl) or 0.0)
                o_err = abs(pct_delta_num(o_dl, r_dl) or 0.0)
                checks.append(
                    {
                        "name": "Download Accuracy vs Reference",
                        "detail": f"new |Δ|={b_err:.1f}% vs baseline |Δ|={o_err:.1f}%",
                        "pass": b_err <= max(o_err + max_regression_pct, 10.0),
                    }
                )

            b_ul = float(blip.get("up_mbps") or 0.0)
            o_ul = float(base.get("up_mbps") or 0.0)
            r_ul = float(ref.get("up_mbps") or 0.0)
            ref_ul_spread = ref.get("up_spread_pct")
            ul_chg = pct_delta_num(b_ul, o_ul) or 0.0
            if ref_ul_spread is not None and ref_ul_spread > 25.0:
                checks.append(
                    {
                        "name": "Upload vs Baseline (noisy ref)",
                        "detail": f"ref spread {ref_ul_spread:.1f}% noisy; new {b_ul:.1f} vs base {o_ul:.1f} Mbps ({ul_chg:+.1f}%)",
                        "pass": ul_chg >= -max_regression_pct,
                    }
                )
            elif verified_no_inflation and r_ul > 0 and b_ul >= r_ul:
                rel = pct_delta_num(b_ul, r_ul) or 0.0
                checks.append(
                    {
                        "name": "Upload Saturation vs Reference",
                        "detail": f"{b_ul:.1f} vs ref {r_ul:.1f} Mbps ({rel:+.1f}%; Stage 1+2 verified zero inflation)",
                        "pass": ul_chg >= -max_regression_pct,
                    }
                )
            else:
                b_uerr = abs(pct_delta_num(b_ul, r_ul) or 0.0)
                o_uerr = abs(pct_delta_num(o_ul, r_ul) or 0.0)
                checks.append(
                    {
                        "name": "Upload Accuracy vs Reference",
                        "detail": f"new |Δ|={b_uerr:.1f}% vs baseline |Δ|={o_uerr:.1f}%",
                        "pass": b_uerr <= max(o_uerr + max_regression_pct, 12.0),
                    }
                )
        else:
            dl_chg = pct_delta_num(blip.get("down_mbps"), base.get("down_mbps")) or 0.0
            ul_chg = pct_delta_num(blip.get("up_mbps"), base.get("up_mbps")) or 0.0
            checks.append(
                {
                    "name": "Download vs Baseline",
                    "detail": f"{dl_chg:+.1f}%",
                    "pass": dl_chg >= -max_regression_pct,
                }
            )
            checks.append(
                {
                    "name": "Upload vs Baseline",
                    "detail": f"{ul_chg:+.1f}%",
                    "pass": ul_chg >= -max_regression_pct,
                }
            )
        if blip.get("peak_rss_mb") and base.get("peak_rss_mb"):
            ram_chg = pct_delta_num(blip["peak_rss_mb"], base["peak_rss_mb"]) or 0.0
            checks.append(
                {
                    "name": "Peak Memory Overhead",
                    "detail": f"{blip['peak_rss_mb']:.1f} MB vs {base['peak_rss_mb']:.1f} MB ({ram_chg:+.1f}%)",
                    "pass": blip["peak_rss_mb"] <= 64.0 or ram_chg <= 35.0,
                }
            )

    return {
        "passed": all(c["pass"] for c in checks) if checks else True,
        "checks": checks,
    }


def sanitize_public_entry(
    record: dict[str, Any],
    env_label: str,
    remarks: str,
    methodology_version: str,
    stage1_report: dict[str, Any] | None,
    stage2_report: dict[str, Any] | None = None,
    ci_run_url: str | None = None,
) -> dict[str, Any]:
    """Strip personal ISP/location/IP/VPN identifiers so the ledger is safe to publish."""
    conn = record.get("connection") or {}
    raw_iface = conn.get("iface") or record.get("iface") or "Unknown"
    media = raw_iface.split("(", 1)[0].strip() if "(" in raw_iface else raw_iface

    sanitized_summary: list[dict[str, Any]] = []
    for row in record.get("summary", []):
        srv = row.get("server") or ""
        # Keep generic provider name, drop local ISP/town/edge names
        if row["tool"] == "speedtest":
            srv = "Ookla Nearest Server"
        elif row["tool"] == "speedtest-go":
            srv = "Ookla Server (speedtest-go)"
        elif row["tool"] in ("cfspeedtest", "cloudflare-speed-cli", "speed-cloudflare-cli"):
            srv = "speed.cloudflare.com (Anycast)"
        elif row["tool"] == "speedtest-tui":
            srv = "speedtest-tui (Cloudflare)"
        elif row["tool"] == "ndt7-client":
            srv = "M-Lab ndt7 Server"
        elif row["tool"] == "librespeed-cli":
            srv = "LibreSpeed Public Node"
        sanitized_summary.append(
            {
                "tool": row["tool"],
                "samples": row["samples"],
                "streams": row.get("streams"),
                "down_mbps": row.get("down_mbps"),
                "down_delta": row.get("down_delta"),
                "down_spread_pct": row.get("down_spread_pct"),
                "up_mbps": row.get("up_mbps"),
                "up_delta": row.get("up_delta"),
                "up_spread_pct": row.get("up_spread_pct"),
                "ping_ms": row.get("ping_ms"),
                "jitter_ms": row.get("jitter_ms"),
                "packet_loss_pct": row.get("packet_loss_pct"),
                "down_latency_ms": row.get("down_latency_ms"),
                "up_latency_ms": row.get("up_latency_ms"),
                "down_bloat_ms": row.get("down_bloat_ms"),
                "up_bloat_ms": row.get("up_bloat_ms"),
                "blip_score": row.get("blip_score"),
                "elapsed_s": row.get("elapsed_s"),
                "cpu_pct": row.get("cpu_pct"),
                "peak_rss_mb": row.get("peak_rss_mb"),
                "server": srv,
            }
        )

    stage1_summary = None
    if stage1_report:
        stage1_summary = {
            "passed": stage1_report.get("passed"),
            "total": stage1_report.get("total"),
            "all_passed": stage1_report.get("all_passed"),
            "profiles": [
                {
                    "profile": r["profile"],
                    "description": r["description"],
                    "expected": r["expected"],
                    "measured": r["measured"],
                    "errors": r["errors"],
                    "pass": r["pass"],
                }
                for r in stage1_report.get("results", [])
            ],
        }

    stage2_summary = None
    if stage2_report:
        stage2_summary = {
            "kernel": stage2_report.get("kernel"),
            "passed": stage2_report.get("passed"),
            "total": stage2_report.get("total"),
            "all_passed": stage2_report.get("all_passed"),
            "profiles": [
                {
                    "profile": r["profile"],
                    "description": r["description"],
                    "kernel_config": r.get("kernel_config"),
                    "ground_truth": r.get("ground_truth"),
                    "librespeed_cli": r.get("librespeed_cli"),
                    "blip": r.get("blip"),
                    "pass": r["pass"],
                }
                for r in stage2_report.get("results", [])
            ],
        }

    return {
        "id": f"v{record.get('blip_version', 'unknown')}-{record.get('git_sha', 'unknown')}-{env_label.lower().replace(' ', '-')}",
        "date": (record.get("timestamp") or "")[:10],
        "timestamp": record.get("timestamp"),
        "blip_version": record.get("blip_version"),
        "methodology_version": methodology_version,
        "git_sha": record.get("git_sha"),
        "os": record.get("os"),
        "env_label": env_label,
        "media_type": media,
        "rounds": record.get("rounds"),
        "shuffled": record.get("shuffled", False),
        "ref_tool": record.get("ref_tool"),
        "noise": record.get("noise"),
        "remarks": remarks,
        "ci_run_url": ci_run_url,
        "regression_gate": record.get("regression_gate"),
        "stage1": stage1_summary,
        "stage2": stage2_summary,
        "stage3": sanitized_summary,
    }


def upsert_public_ledger(public_path: Path, entry: dict[str, Any]) -> list[dict[str, Any]]:
    ledger: dict[str, Any] = {
        "schema_version": 2,
        "source": "github-actions",
        "updated_at": datetime.now().astimezone().isoformat(),
        "releases": [],
    }
    if public_path.exists():
        try:
            loaded = json.loads(public_path.read_text(encoding="utf-8"))
            if isinstance(loaded, dict) and isinstance(loaded.get("releases"), list):
                ledger = loaded
        except json.JSONDecodeError:
            pass
    releases: list[dict[str, Any]] = ledger["releases"]
    idx = next((i for i, r in enumerate(releases) if r.get("id") == entry["id"]), None)
    if idx is not None:
        releases[idx] = entry
    else:
        releases.append(entry)
    ledger["updated_at"] = datetime.now().astimezone().isoformat()
    public_path.parent.mkdir(parents=True, exist_ok=True)
    public_path.write_text(json.dumps(ledger, indent=2) + "\n", encoding="utf-8")
    return releases


def compare_versions(jsonl_path: Path) -> int:
    if not jsonl_path.exists():
        print(f"No benchmark history found at {jsonl_path}", file=sys.stderr)
        return 1

    by_ver: dict[tuple[str, str], dict[str, list[float]]] = {}
    for line in jsonl_path.read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        rec = json.loads(line)
        ver = rec.get("blip_version") or "unknown"
        sha = rec.get("git_sha") or "?"
        conn = rec.get("connection") or {}
        isp = conn.get("isp") or rec.get("isp") or "unknown ISP"
        iface = conn.get("iface") or rec.get("iface") or "?"
        vpn = conn.get("vpn") or rec.get("vpn")
        conn_label = f"{isp} ({iface}" + (f" + {vpn}" if vpn else "") + ")"
        key = (f"{ver} ({sha})", conn_label)
        bucket = by_ver.setdefault(key, {"blip_dl": [], "blip_ul": [], "ref_dl": [], "ref_ul": []})
        summary = {row["tool"]: row for row in rec.get("summary", [])}
        if "blip" in summary:
            if summary["blip"].get("down_mbps") is not None:
                bucket["blip_dl"].append(summary["blip"]["down_mbps"])
            if summary["blip"].get("up_mbps") is not None:
                bucket["blip_ul"].append(summary["blip"]["up_mbps"])
        ref = next((summary[t] for t in REF_PRIORITY if t in summary), None)
        if ref:
            if ref.get("down_mbps") is not None:
                bucket["ref_dl"].append(ref["down_mbps"])
            if ref.get("up_mbps") is not None:
                bucket["ref_ul"].append(ref["up_mbps"])

    print("\n=== blip Version & Connection Comparison ===")
    cmp_rows: list[list[str]] = []
    for (ver_key, conn_label), b in by_ver.items():
        bd = median_or_none(b["blip_dl"])
        bu = median_or_none(b["blip_ul"])
        rd = median_or_none(b["ref_dl"])
        ru = median_or_none(b["ref_ul"])
        cmp_rows.append(
            [
                ver_key,
                conn_label,
                str(len(b["blip_dl"])),
                fmt_val(bd),
                fmt_val(bu),
                fmt_val(rd),
                fmt_val(ru),
                pct_delta(bd, rd),
                pct_delta(bu, ru),
            ]
        )
    print(
        render_box_table(
            ["Version (Git)", "Connection", "Runs", "blip ↓", "blip ↑", "Ref ↓", "Ref ↑", "Δ ↓", "Δ ↑"],
            cmp_rows,
            right_align={2, 3, 4, 5, 6, 7, 8},
        )
    )
    return 0


def generate_html_report(jsonl_path: Path, html_path: Path = DEFAULT_REPORT_HTML) -> Path:
    records: list[dict[str, Any]] = []
    if jsonl_path.exists():
        for line in jsonl_path.read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            try:
                rec = json.loads(line)
                if rec.get("summary"):
                    records.append(rec)
            except json.JSONDecodeError:
                pass

    data_json = json.dumps(records)
    html = f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>blip Local Benchmark Dashboard</title>
<style>
  :root {{
    --bg: #0d1117; --card: #161b22; --border: #30363d; --text: #e6edf3;
    --muted: #8b949e; --accent: #38bdf8; --down: #3fb950; --up: #a78bfa; --warn: #f59e0b; --bad: #f85149;
  }}
  * {{ box-sizing: border-box; }}
  body {{ margin: 0; padding: 24px; background: var(--bg); color: var(--text); font: 14px/1.5 -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; }}
  .wrap {{ max-width: 1180px; margin: 0 auto; }}
  header {{ display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 12px; margin-bottom: 20px; }}
  h1 {{ margin: 0; font-size: 20px; }}
  .filters {{ display: flex; gap: 10px; flex-wrap: wrap; }}
  select {{ background: var(--card); color: var(--text); border: 1px solid var(--border); border-radius: 6px; padding: 6px 10px; }}
  .banner {{ background: rgba(245,158,11,.12); border: 1px solid rgba(245,158,11,.4); color: var(--warn); padding: 10px 14px; border-radius: 8px; margin-bottom: 16px; display: none; }}
  .kpis {{ display: grid; grid-template-columns: repeat(auto-fit, minmax(210px, 1fr)); gap: 12px; margin-bottom: 20px; }}
  .card {{ background: var(--card); border: 1px solid var(--border); border-radius: 10px; padding: 14px 16px; }}
  .lbl {{ color: var(--muted); font-size: 12px; text-transform: uppercase; letter-spacing: .04em; }}
  .val {{ font-size: 24px; font-weight: 700; margin-top: 4px; }}
  .sub {{ font-size: 12px; color: var(--muted); margin-top: 4px; }}
  .badge {{ display: inline-block; padding: 2px 7px; border-radius: 999px; font-size: 11px; font-weight: 600; }}
  .ok {{ background: rgba(63,185,80,.15); color: var(--down); }}
  .mid {{ background: rgba(245,158,11,.15); color: var(--warn); }}
  .bad {{ background: rgba(248,81,73,.15); color: var(--bad); }}
  .grid {{ display: grid; grid-template-columns: 1fr 1fr; gap: 14px; margin-bottom: 20px; }}
  @media (max-width: 820px) {{ .grid {{ grid-template-columns: 1fr; }} }}
  .bar-row {{ margin: 10px 0; }}
  .bar-head {{ display: flex; justify-content: space-between; font-size: 13px; margin-bottom: 4px; }}
  .track {{ height: 10px; background: #21262d; border-radius: 999px; overflow: hidden; }}
  .fill-down {{ height: 100%; background: var(--down); border-radius: 999px; }}
  .fill-up {{ height: 100%; background: var(--up); border-radius: 999px; }}
  table {{ width: 100%; border-collapse: collapse; font-size: 13px; }}
  th, td {{ text-align: left; padding: 8px 10px; border-bottom: 1px solid var(--border); }}
  th {{ color: var(--muted); font-weight: 600; }}
  tr.clickable {{ cursor: pointer; }}
  tr.clickable:hover, tr.selected {{ background: #1f2937; }}
  td.trunc {{ max-width: 170px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }}
</style>
</head>
<body>
<div class="wrap">
  <header>
    <div>
      <h1>blip Local Benchmark Dashboard</h1>
      <div class="sub" id="meta">Loading...</div>
    </div>
    <div class="filters">
      <select id="connFilter"><option value="">All Connections</option></select>
      <select id="tagFilter"><option value="">All Tags</option></select>
    </div>
  </header>
  <div class="banner" id="noiseBanner"></div>
  <div class="kpis" id="kpis"></div>
  <div class="grid">
    <div class="card"><div class="lbl">Download (Mbps)</div><div id="dlBars"></div></div>
    <div class="card"><div class="lbl">Upload (Mbps)</div><div id="ulBars"></div></div>
  </div>
  <div class="card" style="margin-bottom:20px;overflow-x:auto">
    <div class="lbl" style="margin-bottom:8px">Selected Session Breakdown (Speed, Delay &amp; System Load)</div>
    <table><thead><tr><th>Tool</th><th>Streams</th><th>Down (Mbps)</th><th>Up (Mbps)</th><th>Ping / Jit</th><th>Loaded ↓/↑</th><th>Loss</th><th>Score</th><th>CPU %</th><th>RAM (MB)</th><th>Server</th></tr></thead><tbody id="detailBody"></tbody></table>
  </div>
  <div class="card" style="overflow-x:auto">
    <div class="lbl" style="margin-bottom:8px">Recorded Sessions (click a row to inspect)</div>
    <table><thead><tr><th>Time</th><th>blip Version</th><th>Connection</th><th>Tag</th><th>blip ↓</th><th>blip ↑</th><th>Ref ↓</th><th>Ref ↑</th><th>Notes</th></tr></thead><tbody id="histBody"></tbody></table>
  </div>
</div>
<script>
const RECORDS = {data_json};
const connSel = document.getElementById('connFilter');
const tagSel = document.getElementById('tagFilter');
let selectedIdx = RECORDS.length - 1;

function fmtTs(iso, withSec=false) {{
  if (!iso) return '--';
  const d = new Date(iso);
  if (isNaN(d)) return iso;
  const opts = {{ day: '2-digit', month: 'short', year: 'numeric', hour: '2-digit', minute: '2-digit', hour12: false, timeZoneName: 'short' }};
  if (withSec) opts.second = '2-digit';
  return new Intl.DateTimeFormat(undefined, opts).format(d);
}}
function connLabel(r) {{
  const c = r.connection || {{}};
  const isp = c.isp || 'unknown ISP';
  const iface = c.iface || r.iface || '?';
  const vpn = c.vpn || r.vpn;
  return `${{isp}} (${{iface}}${{vpn ? ' + ' + vpn : ''}})`;
}}
function badgeClass(delta) {{
  if (!delta || delta === 'ref' || delta === '--') return '';
  const n = Math.abs(parseFloat(delta));
  if (isNaN(n)) return '';
  return n <= 10 ? 'ok' : (n <= 25 ? 'mid' : 'bad');
}}
function fmt(v, s='') {{ return v == null ? '--' : `${{Number(v).toFixed(2)}}${{s}}`; }}
function fmt1(v, s='') {{ return v == null ? '--' : `${{Number(v).toFixed(1)}}${{s}}`; }}

[...new Set(RECORDS.map(connLabel))].forEach(c => connSel.add(new Option(c, c)));
[...new Set(RECORDS.map(r => r.tag).filter(Boolean))].forEach(t => tagSel.add(new Option(t, t)));

function filtered() {{
  return RECORDS.map((r, i) => ({{r, i}})).filter(({{r}}) =>
    (!connSel.value || connLabel(r) === connSel.value) &&
    (!tagSel.value || r.tag === tagSel.value)
  );
}}

function render() {{
  const list = filtered();
  if (!list.length) {{ document.getElementById('meta').textContent = 'No matching benchmark sessions.'; return; }}
  if (!list.some(x => x.i === selectedIdx)) selectedIdx = list[list.length - 1].i;
  const rec = RECORDS[selectedIdx];
  const byTool = Object.fromEntries((rec.summary || []).map(x => [x.tool, x]));
  const b = byTool.blip || {{}};
  const ref = byTool[rec.ref_tool] || byTool.speedtest || byTool.cfspeedtest || byTool.networkQuality || {{}};
  const c = rec.connection || {{}};
  document.getElementById('meta').textContent =
    `${{fmtTs(rec.timestamp, true)}} · v${{rec.blip_version}} (${{rec.branch || ''}} @ ${{rec.git_sha || ''}}) · ISP: ${{c.isp || 'Unknown ISP'}} · ${{c.iface || rec.iface || '--'}} · Edge: ${{c.edge || rec.edge || '--'}}`;

  const banner = document.getElementById('noiseBanner');
  if (rec.noise && rec.noise.isp_noisy) {{
    banner.style.display = 'block';
    banner.textContent = `⚠ High ISP variance detected during this session (reference ${{rec.noise.ref_tool}} spread: ↓${{rec.noise.ref_spread_down_pct ?? '--'}}% / ↑${{rec.noise.ref_spread_up_pct ?? '--'}}%). Treat small deltas with caution.`;
  }} else {{
    banner.style.display = 'none';
  }}

  document.getElementById('kpis').innerHTML = `
    <div class="card"><div class="lbl">blip Download</div><div class="val" style="color:var(--down)">${{fmt(b.down_mbps,' Mbps')}}</div><div class="sub">vs ${{rec.ref_tool||'ref'}}: <span class="badge ${{badgeClass(b.down_delta)}}">${{b.down_delta||'--'}}</span></div></div>
    <div class="card"><div class="lbl">blip Upload</div><div class="val" style="color:var(--up)">${{fmt(b.up_mbps,' Mbps')}}</div><div class="sub">vs ${{rec.ref_tool||'ref'}}: <span class="badge ${{badgeClass(b.up_delta)}}">${{b.up_delta||'--'}}</span></div></div>
    <div class="card"><div class="lbl">Latency &amp; Bloat</div><div class="val" style="color:var(--warn)">${{fmt1(b.ping_ms,' ms')}}</div><div class="sub">Loaded ↓${{fmt1(b.down_latency_ms)}} / ↑${{fmt1(b.up_latency_ms)}} ms · Score: <b>${{b.blip_score || '--'}}</b></div></div>
    <div class="card"><div class="lbl">Efficiency</div><div class="val" style="color:var(--accent)">${{fmt1(b.peak_rss_mb,' MB')}}</div><div class="sub">CPU ${{fmt1(b.cpu_pct,'%')}} · Rounds: ${{rec.rounds}} · ${{rec.shuffled ? 'Shuffled' : 'Fixed order'}}</div></div>
  `;

  const maxDl = Math.max(...(rec.summary||[]).map(x => x.down_mbps || 0), 1);
  const maxUl = Math.max(...(rec.summary||[]).map(x => x.up_mbps || 0), 1);
  document.getElementById('dlBars').innerHTML = (rec.summary||[]).map(x => `
    <div class="bar-row"><div class="bar-head"><span>${{x.tool}}</span><span>${{fmt(x.down_mbps,' Mbps')}}</span></div>
    <div class="track"><div class="fill-down" style="width:${{((x.down_mbps||0)/maxDl*100).toFixed(1)}}%"></div></div></div>`).join('');
  document.getElementById('ulBars').innerHTML = (rec.summary||[]).map(x => `
    <div class="bar-row"><div class="bar-head"><span>${{x.tool}}</span><span>${{fmt(x.up_mbps,' Mbps')}}</span></div>
    <div class="track"><div class="fill-up" style="width:${{((x.up_mbps||0)/maxUl*100).toFixed(1)}}%"></div></div></div>`).join('');

  document.getElementById('detailBody').innerHTML = (rec.summary || []).map(x => `
    <tr><td><b>${{x.tool}}</b></td><td>${{x.streams ?? '--'}}</td>
    <td>${{fmt(x.down_mbps)}} <span class="badge ${{badgeClass(x.down_delta)}}">${{x.down_delta}}</span></td>
    <td>${{fmt(x.up_mbps)}} <span class="badge ${{badgeClass(x.up_delta)}}">${{x.up_delta}}</span></td>
    <td>${{fmt1(x.ping_ms)}} / ${{fmt1(x.jitter_ms)}}</td>
    <td>${{fmt1(x.down_latency_ms)}} / ${{fmt1(x.up_latency_ms)}}</td>
    <td>${{fmt1(x.packet_loss_pct,'%')}}</td>
    <td><b>${{x.blip_score || '--'}}</b></td>
    <td>${{fmt1(x.cpu_pct,'%')}}</td>
    <td>${{fmt1(x.peak_rss_mb)}}</td>
    <td class="trunc" title="${{(x.server||'').replace(/"/g,'&quot;')}}">${{x.server||''}}</td></tr>`).join('');

  document.getElementById('histBody').innerHTML = list.slice().reverse().map(({{r, i}}) => {{
    const m = Object.fromEntries((r.summary||[]).map(x => [x.tool, x]));
    const rb = m.blip || {{}}, rr = m[r.ref_tool] || {{}};
    return `<tr class="clickable ${{i===selectedIdx?'selected':''}}" data-idx="${{i}}">
      <td>${{fmtTs(r.timestamp, false)}}</td><td>${{r.blip_version}} (${{r.git_sha}})</td>
      <td>${{connLabel(r)}}</td><td>${{r.tag||'--'}}</td><td>${{fmt(rb.down_mbps)}}</td><td>${{fmt(rb.up_mbps)}}</td>
      <td>${{fmt(rr.down_mbps)}}</td><td>${{fmt(rr.up_mbps)}}</td><td class="trunc">${{r.notes||''}}</td></tr>`;
  }}).join('');
}}
document.getElementById('histBody').addEventListener('click', (e) => {{
  const row = e.target.closest('tr[data-idx]');
  if (!row) return;
  selectedIdx = Number(row.dataset.idx);
  render();
}});
connSel.onchange = render;
tagSel.onchange = render;
render();
</script>
</body>
</html>"""
    html_path.parent.mkdir(parents=True, exist_ok=True)
    html_path.write_text(html, encoding="utf-8")
    return html_path


def generate_public_dashboard(public_json_path: Path, html_path: Path = DEFAULT_PUBLIC_HTML) -> Path:
    """Render standalone public transparency dashboard (for GitHub Pages) from releases.json."""
    ledger: dict[str, Any] = {"updated_at": "", "releases": []}
    if public_json_path.exists():
        ledger = json.loads(public_json_path.read_text(encoding="utf-8"))
    releases = ledger.get("releases") or []
    latest_rel = releases[-1] if releases else {}
    latest_ver = latest_rel.get("blip_version")
    latest_meth = latest_rel.get("methodology_version") or "M3"
    latest_blip_label = f"blip v{latest_ver} ({latest_meth})" if latest_ver else f"blip ({latest_meth})"

    verified_down_gbps = 0.0
    verified_up_gbps = 0.0
    latest_ram_mb = 11.1
    for rel in releases:
        s1 = rel.get("stage1") or {}
        if not s1.get("all_passed"):
            continue
        blip_row = next((x for x in (rel.get("stage3") or []) if x.get("tool") == "blip"), None)
        if not blip_row:
            continue
        if blip_row.get("down_mbps"):
            verified_down_gbps = max(verified_down_gbps, float(blip_row["down_mbps"]) / 1000.0)
        if blip_row.get("up_mbps"):
            verified_up_gbps = max(verified_up_gbps, float(blip_row["up_mbps"]) / 1000.0)
        if blip_row.get("peak_rss_mb"):
            latest_ram_mb = float(blip_row["peak_rss_mb"])
    if verified_down_gbps > 0 and verified_up_gbps > 0:
        ceiling_summary = (
            f"verified up to <b>{verified_down_gbps:.1f} Gbps</b> TLS 1.3 download and "
            f"<b>{verified_up_gbps:.1f} Gbps</b> server-ACKed upload at <b>~{latest_ram_mb:.1f} MB</b> RAM "
            f"on GitHub Actions Azure runners"
        )
    else:
        ceiling_summary = "designed for multi-gigabit TLS 1.3 download and server-ACKed upload at ~11 MB RAM"

    data_json = json.dumps(ledger)
    html = f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>blip — Public Speed Test Accuracy &amp; Benchmarks</title>
<style>
  :root {{
    --bg: #0b0f14; --card: #121821; --border: #263140; --text: #e8eef6;
    --muted: #8b9bb0; --accent: #38bdf8; --good: #22c55e; --warn: #f59e0b; --bad: #ef4444; --up: #a78bfa;
  }}
  * {{ box-sizing: border-box; }}
  body {{ margin: 0; padding: 28px 20px 64px; background: var(--bg); color: var(--text); font: 14px/1.6 -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; }}
  .wrap {{ max-width: 1120px; margin: 0 auto; }}
  header {{ display: flex; flex-wrap: wrap; justify-content: space-between; align-items: flex-start; gap: 16px; padding-bottom: 20px; border-bottom: 1px solid var(--border); margin-bottom: 24px; }}
  h1 {{ margin: 0 0 6px; font-size: 24px; font-family: ui-monospace, SFMono-Regular, Menlo, monospace; }}
  .sub {{ color: var(--muted); max-width: 720px; }}
  .cta {{ display: flex; gap: 10px; flex-wrap: wrap; }}
  .btn {{ text-decoration: none; padding: 8px 14px; border-radius: 8px; font-size: 13px; font-weight: 600; border: 1px solid var(--border); color: var(--text); background: var(--card); }}
  .btn-primary {{ background: var(--accent); color: #06131c; border-color: var(--accent); }}
  .section-title {{ font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 13px; text-transform: uppercase; letter-spacing: .06em; color: var(--muted); margin: 28px 0 12px; }}
  .cards {{ display: grid; grid-template-columns: repeat(auto-fit, minmax(220px, 1fr)); gap: 12px; }}
  .card {{ background: var(--card); border: 1px solid var(--border); border-radius: 10px; padding: 16px; }}
  .kpi-lbl {{ color: var(--muted); font-size: 12px; text-transform: uppercase; letter-spacing: .04em; }}
  .kpi-val {{ font-size: 26px; font-weight: 700; margin-top: 6px; font-family: ui-monospace, SFMono-Regular, Menlo, monospace; }}
  .kpi-sub {{ font-size: 12px; color: var(--muted); margin-top: 6px; }}
  .pill {{ display: inline-block; padding: 2px 8px; border-radius: 999px; font-size: 11px; font-weight: 700; }}
  .good {{ background: rgba(34,197,94,.16); color: var(--good); }}
  .warn {{ background: rgba(245,158,11,.16); color: var(--warn); }}
  .bad {{ background: rgba(239,68,68,.16); color: var(--bad); }}
  .info {{ background: rgba(56,189,248,.16); color: var(--accent); }}
  .neutral {{ background: rgba(148,163,184,.12); color: var(--muted); border: 1px solid var(--border); }}
  table {{ width: 100%; border-collapse: collapse; font-size: 13px; }}
  th, td {{ text-align: left; padding: 9px 10px; border-bottom: 1px solid var(--border); }}
  th {{ color: var(--muted); font-weight: 600; }}
  select {{ background: var(--card); color: var(--text); border: 1px solid var(--border); border-radius: 8px; padding: 7px 12px; font-size: 13px; }}
  .remark-box {{ background: #0f1620; border-left: 3px solid var(--accent); padding: 12px 14px; border-radius: 6px; margin-top: 12px; font-size: 13px; }}
  .table-wrap {{ overflow-x: auto; }}
  footer {{ margin-top: 40px; padding-top: 16px; border-top: 1px solid var(--border); color: var(--muted); font-size: 12px; display: flex; justify-content: space-between; flex-wrap: wrap; gap: 10px; }}
  a {{ color: var(--accent); }}
</style>
</head>
<body>
<div class="wrap">
  <header>
    <div>
      <h1>blip — 3-Stage Benchmark &amp; Accuracy Ledger</h1>
      <div class="sub">
        Public, reproducible accuracy tracking for shipped <code>blip</code> releases — run exclusively on
        <b>GitHub Actions CI (Ubuntu datacenter)</b> so results stay clean, repeatable, and free of home Wi-Fi variance.
      </div>
    </div>
    <div class="cta">
      <a class="btn btn-primary" href="https://github.com/picogeeks/blip/issues/47" target="_blank" rel="noopener">Critique Methodology ↗</a>
      <a class="btn" href="https://github.com/picogeeks/blip/blob/main/docs/methodology.md" target="_blank" rel="noopener">Formulas &amp; Changelog ↗</a>
      <a class="btn" href="https://github.com/picogeeks/blip/tree/main/blip-bench" target="_blank" rel="noopener">blip-bench Suite ↗</a>
      <a class="btn" href="https://picogeeks.com/tools/blip/benchmarks" target="_blank" rel="noopener">picogeeks.com View ↗</a>
    </div>
  </header>

  <div class="section-title" style="margin-top:0">How We Benchmark blip (3-Stage Suite)</div>
  <div class="cards" style="grid-template-columns:repeat(auto-fit,minmax(260px,1fr));margin-bottom:24px;">
    <div class="card">
      <div class="kpi-lbl">Stage 1 · Synthetic Test</div>
      <div style="font-size:13px;color:var(--text);margin-top:6px;line-height:1.5">
        Deterministic local HTTP/1.1 simulator enforcing exact fixed speeds, RTT, jitter, and steady/spiky bufferbloat. Cross-OS, zero ISP noise.
      </div>
      <div class="kpi-sub"><code>blip-bench/stage1_synthetic.py</code></div>
    </div>
    <div class="card">
      <div class="kpi-lbl">Stage 2 · Kernel Emulation</div>
      <div style="font-size:13px;color:var(--text);margin-top:6px;line-height:1.5">
        Real Linux kernel <code>tc netem</code> + <code>fq_codel</code>/<code>bfifo</code> virtual router validating <code>blip</code> directly against <code>iperf3</code> &amp; <code>irtt</code> on the same wire.
      </div>
      <div class="kpi-sub"><code>blip-bench/stage2_netem.py</code></div>
    </div>
    <div class="card">
      <div class="kpi-lbl">Stage 3 · Real-World Comparison</div>
      <div style="font-size:13px;color:var(--text);margin-top:6px;line-height:1.5">
        Shuffled multi-round runs on GitHub Actions Ubuntu datacenter comparing <code>blip</code> against Ookla, Cloudflare CLIs, M-Lab <code>ndt7</code>, and LibreSpeed.
      </div>
      <div class="kpi-sub"><code>blip-bench/stage3_field.py</code></div>
    </div>
  </div>

  <div style="display:flex;justify-content:space-between;align-items:center;flex-wrap:wrap;gap:12px;margin-bottom:14px;">
    <div style="font-size:13px;color:var(--muted)" id="releaseMeta">Loading benchmark ledger...</div>
    <select id="releaseSelect"></select>
  </div>

  <div class="cards" id="scorecard"></div>
  <div id="remarkWrap"></div>

  <div class="section-title">Stage 1 · Synthetic Test (Zero ISP Noise)</div>
  <div class="card table-wrap">
    <table>
      <thead><tr><th>Profile</th><th>Download (Exp → Got / Error)</th><th>Upload (Exp → Got / Error)</th><th>Ping (Exp → Got)</th><th>Bloat ↓/↑ (p95)</th><th>Grade</th><th>Verdict</th></tr></thead>
      <tbody id="stage1Body"></tbody>
    </table>
  </div>

  <div class="section-title">Stage 2 · Kernel Emulation (Linux <code>tc netem</code> vs. <code>iperf3</code> &amp; <code>irtt</code>)</div>
  <div class="card table-wrap">
    <table>
      <thead><tr><th>Kernel Profile</th><th>Queue / Loss</th><th>iperf3 Truth (↓/↑)</th><th>blip (↓/↑)</th><th>Ping / Bloat</th><th>Loss</th><th>Verdict</th></tr></thead>
      <tbody id="stage2Body"></tbody>
    </table>
  </div>

  <div class="section-title">Stage 3 · Real-World Multi-CLI Comparison (GitHub Actions CI)</div>
  <div class="card" style="font-size:12px;line-height:1.6;color:var(--muted);margin-bottom:10px;">
    <b style="color:var(--text)">How to read Stage 3 (different server networks):</b>
    Stage 1 (<code>±0.5%</code> synthetic) and Stage 2 (<code>~1%</code> vs. <code>iperf3</code> under Linux <code>tc netem</code>) verify <code>blip</code> does not inflate throughput.
    In datacenter CI, <code>blip</code>, <code>cloudflare-speed-cli</code>, and <code>cfspeedtest</code> all hit the <i>same Cloudflare Anycast edge</i> (100GbE+ PoP),
    while <code>speedtest</code> connects to a nearby ISP test server (often capped at a 10GbE port, ~1–2 ms away).
    Compare <code>blip</code> against the other Cloudflare CLIs for apples-to-apples engine efficiency; <code>vs Ref</code> reflects server-network differences as much as client speed.
  </div>
  <div class="card table-wrap">
    <table>
      <thead><tr><th>Tool &amp; Network</th><th>Streams</th><th>Down (Mbps)</th><th>vs Ref ↓</th><th>Up (Mbps)</th><th>vs Ref ↑</th><th>Ping / Jit</th><th>Loaded ↓/↑</th><th>Score</th><th>CPU / RAM</th></tr></thead>
      <tbody id="stage3Body"></tbody>
    </table>
  </div>

  <div class="section-title">Version-by-Version Shipped Release Ledger</div>
  <div class="card table-wrap">
    <table>
      <thead><tr><th>Version</th><th>Methodology</th><th>Environment</th><th>Stage 1</th><th>Stage 2</th><th>Stage 3 ↓/↑ (Mbps)</th><th>Gate</th><th>Remarks</th></tr></thead>
      <tbody id="ledgerBody"></tbody>
    </table>
  </div>

  <div class="section-title">Methodology &amp; Capabilities Comparison (Documented Facts Only)</div>
  <p style="font-size:12px;color:var(--muted);margin:-4px 0 12px 0;">
    We intentionally avoid publishing self-graded /10 scores. Below is a factual comparison of how each tool measures.
  </p>
  <div class="card table-wrap">
    <table>
      <thead><tr><th>Tool</th><th>Transport &amp; Network</th><th>Throughput Formula</th><th>Idle &amp; Loaded Latency</th><th>Packet Loss</th><th>Saturation Guard</th><th>License &amp; Client</th></tr></thead>
      <tbody>
        <tr style="background:rgba(56,189,248,.07)">
          <td><b>{latest_blip_label}</b></td>
          <td>Multi-stream HTTPS (up to 16 streams); Cloudflare Anycast + LibreSpeed / Hetzner / custom</td>
          <td>10% trimmed mean (down); Server-ACK OLS on <code>HTTP 200</code> (up)</td>
          <td>16 paced warm probes (<code>Server-Timing</code> subtracted); 6-worker fixed-cadence loaded pool (<code>A+</code>–<code>F</code> + gateway diag)</td>
          <td>RFC 5389 UDP STUN (200/400 pkts, 0.5%/0.25%) + loaded UDP loss; Win32 <code>IcmpSendEcho</code> / Unix ICMP → HTTP</td>
          <td><span class="pill good">Yes</span> (<code>--plan</code> ≥75% + steady/plateau checks)</td>
          <td>MIT · Native Rust CLI/TUI (~{latest_ram_mb:.0f} MB RAM)</td>
        </tr>
        <tr>
          <td><b>Ookla Speedtest</b></td>
          <td>Raw TCP/TLS multi-stream; 16,000+ ISP-local &amp; global servers</td>
          <td>Dynamic multi-stream trimmed bandwidth</td>
          <td>Low-latency probes to nearest ISP node; concurrent loaded latency (<code>iqm</code>/min/max)</td>
          <td>Proprietary UDP packet-loss test on supported servers</td>
          <td>No</td>
          <td>Proprietary · C++ CLI / Web / Apps (~29 MB RAM)</td>
        </tr>
        <tr>
          <td><b>Cloudflare Speed</b></td>
          <td>Stepped HTTPS (HTTP/2+3 in browser); Cloudflare Anycast</td>
          <td>Stepped payloads (100 KB–100 MB); 90th percentile</td>
          <td>~20 HTTP probes (<code>Server-Timing</code> subtracted); concurrent loaded percentiles</td>
          <td>WebRTC TURN/UDP (1,000 pkts, 0.1% precision) in browser</td>
          <td>No</td>
          <td>Open JS SDK · Browser (unofficial CLIs: <code>cfspeedtest</code>, <code>cloudflare-speed-cli</code>)</td>
        </tr>
        <tr>
          <td><b>Waveform Bufferbloat</b></td>
          <td>Multi-stream HTTPS; Cloudflare CDN</td>
          <td>Time-bounded multi-stream down &amp; up</td>
          <td>Fixed-rate concurrent probes; grades <code>A+</code>–<code>F</code> on mean added latency</td>
          <td>Not measured</td>
          <td><span class="pill good">Yes</span> (≥75% saturation warning)</td>
          <td>Proprietary · Browser only (no CLI)</td>
        </tr>
        <tr>
          <td><b>Apple networkQuality</b></td>
          <td>Multi-flow HTTP/2 &amp; HTTP/3; Apple CDN</td>
          <td>Auto-converging concurrent flows (or sequential <code>-s</code>)</td>
          <td>Base RTT + IETF RFC 9097 RPM under load</td>
          <td>Not reported</td>
          <td>Auto-convergence</td>
          <td>macOS built-in (open IETF spec) · ~125 MB RAM</td>
        </tr>
        <tr>
          <td><b>M-Lab ndt7-client</b></td>
          <td>Single-stream WebSocket/TLS; M-Lab research nodes</td>
          <td>10s single TCP flow via kernel <code>TCP_INFO</code> (server BBR)</td>
          <td>Kernel <code>MinRTT</code> &amp; <code>SmoothedRTT</code> under single-flow load</td>
          <td>TCP retransmission rate (<code>TotalRetrans / SegsOut</code>)</td>
          <td>No</td>
          <td>Apache-2.0 · Official Go CLI + BigQuery dataset</td>
        </tr>
        <tr>
          <td><b>LibreSpeed</b></td>
          <td>Multi-stream HTTP; community &amp; self-hosted nodes</td>
          <td>Time-bounded multi-stream with warmup discard</td>
          <td>Warm HTTP probes (no loaded latency in standard CLI)</td>
          <td>Not measured</td>
          <td>No</td>
          <td>LGPL-3.0 · Self-hostable Web + Go CLI</td>
        </tr>
        <tr>
          <td><b>Netflix Fast</b></td>
          <td>Parallel HTTPS; Netflix Open Connect (OCA) CDN</td>
          <td>Adaptive parallel chunks converging on stable window</td>
          <td>Unloaded &amp; loaded RTT to nearest OCA</td>
          <td>Not measured</td>
          <td>No</td>
          <td>Proprietary · Browser / headless Chromium CLI (~500 MB RAM)</td>
        </tr>
      </tbody>
    </table>
  </div>

  <div class="section-title">Known Limitations &amp; Independent Audit</div>
  <div class="card" style="font-size:13px;line-height:1.65;color:var(--muted);">
    <ul style="margin:0;padding-left:20px;">
      <li><b style="color:var(--text)">Server distance bias:</b> Ookla runs 16,000+ ISP-local servers (often 1–15 ms away), whereas <code>blip</code> defaults to Cloudflare Anycast. Comparing <code>blip</code> against <code>cfspeedtest</code> and <code>cloudflare-speed-cli</code> isolates pure engine behavior on the same Cloudflare edge.</li>
      <li><b style="color:var(--text)">Synthetic vs. kernel emulation:</b> Stage 1 (<code>blip-bench/stage1_synthetic.py</code>) uses a fast user-space simulator for cross-OS PR checks; Stage 2 (<code>blip-bench/stage2_netem.py</code>) validates <code>blip</code> directly against <code>iperf3</code> and <code>irtt</code> across real Linux kernel <code>tc netem</code> queues (<code>fq_codel</code>, bloated <code>bfifo</code>, real packet loss) in CI.</li>
      <li><b style="color:var(--text)">CI-only public numbers:</b> All published entries come from GitHub Actions <code>ubuntu-latest</code> datacenter runners comparing shipped releases (never home Wi-Fi or intermediate dev alphas).</li>
      <li><b style="color:var(--text)">Multi-gigabit &amp; packet-loss ceilings:</b> Blocking HTTP/1.1 (<code>ureq</code>, up to 16 streams, 250 MB download / 24 MB upload chunks, 1 MB buffers) is {ceiling_summary} (and 9.6 Gbps matching Ookla within 0.1% on 10 Gbps AWS runners); long-haul high-RTT uploads still depend on Cloudflare Anycast PoP distance vs. 1–2 ms local ISP servers. Cloudflare Web's 1,000-packet WebRTC probe achieves 0.1% loss resolution vs. <code>blip</code>'s 0.5%/0.25% UDP STUN.</li>
    </ul>
  </div>

  <footer>
    <span>Published from <code>benchmarks/public/releases.json</code> (privacy-scrubbed; zero PII).</span>
    <span><a href="https://github.com/picogeeks/blip">github.com/picogeeks/blip</a> · by picogeeks</span>
  </footer>
</div>
<script>
const LEDGER = {data_json};
const RELEASES = LEDGER.releases || [];
const sel = document.getElementById('releaseSelect');
let curIdx = RELEASES.length - 1;

RELEASES.forEach((r, i) => {{
  sel.add(new Option(`v${{r.blip_version}} (${{r.methodology_version || '--'}}) · ${{r.env_label}} · ${{r.date}}`, String(i)));
}});
if (curIdx >= 0) sel.value = String(curIdx);

function pill(text, cls) {{ return `<span class="pill ${{cls}}">${{text}}</span>`; }}
function fmt(v, d=2, s='') {{ return v == null ? '--' : `${{Number(v).toFixed(d)}}${{s}}`; }}
function fmtNum(v, d=1) {{ return v == null ? '--' : Number(v).toLocaleString('en-US', {{ minimumFractionDigits: d, maximumFractionDigits: d }}); }}
function deltaCls(delta, verifiedClean=false) {{
  if (!delta || delta === 'ref' || delta === '--') return 'info';
  const val = parseFloat(delta);
  if (isNaN(val)) return 'info';
  if (Math.abs(val) <= 10) return 'good';
  if (val > 10) return verifiedClean ? 'good' : 'info';
  return 'neutral';
}}

function render() {{
  if (!RELEASES.length) {{
    document.getElementById('releaseMeta').textContent = 'Awaiting next GitHub Actions CI release benchmark run.';
    document.getElementById('scorecard').innerHTML = '';
    document.getElementById('remarkWrap').innerHTML = '<div class="remark-box">Public benchmark records are populated exclusively from GitHub Actions CI release runs comparing shipped versions.</div>';
    document.getElementById('stage1Body').innerHTML = '<tr><td colspan="7" style="color:var(--muted)">Awaiting CI Stage 1 run.</td></tr>';
    document.getElementById('stage2Body').innerHTML = '<tr><td colspan="7" style="color:var(--muted)">Awaiting CI Stage 2 run.</td></tr>';
    document.getElementById('stage3Body').innerHTML = '<tr><td colspan="10" style="color:var(--muted)">Awaiting CI Stage 3 run.</td></tr>';
    document.getElementById('ledgerBody').innerHTML = '<tr><td colspan="8" style="color:var(--muted)">No CI release entries published yet.</td></tr>';
    return;
  }}
  const r = RELEASES[curIdx];
  const ciLink = r.ci_run_url ? ` · <a href="${{r.ci_run_url}}" target="_blank" rel="noopener">GitHub Actions Run ↗</a>` : '';
  document.getElementById('releaseMeta').innerHTML =
    `Release <b>v${{r.blip_version}}</b> (${{r.git_sha}}) · Methodology <b>${{r.methodology_version || '--'}}</b> · ${{r.env_label}} (${{r.os}}) · ${{r.date}}${{ciLink}}`;

  const s1 = r.stage1 || r.lab;
  const s2 = r.stage2;
  const s3 = r.stage3 || r.field_summary || [];
  const blip = s3.find(x => x.tool === 'blip') || {{}};
  const cfPeer = s3.find(x => x.tool === 'cloudflare-speed-cli');
  const verifiedClean = Boolean(s1 && s1.all_passed && (!s2 || s2.all_passed));
  const cfRatio = cfPeer && cfPeer.down_mbps > 0 && blip.down_mbps > 0
    ? `${{(blip.down_mbps / cfPeer.down_mbps).toFixed(1)}}× vs cloudflare-speed-cli`
    : null;
  const s1Pass = s1 ? `${{s1.passed}}/${{s1.total}}` : '--';
  const s1Cls = s1 ? (s1.all_passed ? 'good' : 'warn') : 'info';
  const s2Pass = s2 ? `${{s2.passed}}/${{s2.total}}` : '--';
  const s2Cls = s2 ? (s2.all_passed ? 'good' : 'warn') : 'info';
  const gatePass = r.regression_gate ? r.regression_gate.passed : (s1 ? s1.all_passed : true);

  document.getElementById('scorecard').innerHTML = `
    <div class="card"><div class="kpi-lbl">Stage 1 · Synthetic</div><div class="kpi-val">${{s1Pass}}</div><div class="kpi-sub">${{pill(s1 && s1.all_passed ? 'ALL PASS' : (s1 ? 'NEEDS WORK' : 'PENDING'), s1Cls)}} Simulator suite</div></div>
    <div class="card"><div class="kpi-lbl">Stage 2 · Kernel Netem</div><div class="kpi-val">${{s2Pass}}</div><div class="kpi-sub">${{pill(s2 && s2.all_passed ? 'ALL PASS' : (s2 ? 'NEEDS WORK' : 'PENDING'), s2Cls)}} vs iperf3 &amp; irtt</div></div>
    <div class="card"><div class="kpi-lbl">Stage 3 · CI Throughput</div><div class="kpi-val" style="color:var(--good)">${{fmtNum(blip.down_mbps, 0)}} / ${{fmtNum(blip.up_mbps, 0)}}</div><div class="kpi-sub">Mbps · ${{cfRatio ? pill(cfRatio, 'good') : pill(blip.down_delta || '--', deltaCls(blip.down_delta, verifiedClean))}}</div></div>
    <div class="card"><div class="kpi-lbl">Footprint &amp; Gate</div><div class="kpi-val" style="color:var(--accent)">${{fmt(blip.peak_rss_mb, 1, ' MB')}}</div><div class="kpi-sub">CPU ${{fmt(blip.cpu_pct, 1, '%')}} · ${{pill(gatePass ? 'NO REGRESSION' : 'REGRESSION', gatePass ? 'good' : 'bad')}}</div></div>
  `;

  document.getElementById('remarkWrap').innerHTML = r.remarks
    ? `<div class="remark-box"><b>Release Notes (v${{r.blip_version}}):</b> ${{r.remarks}}</div>`
    : '';

  document.getElementById('stage1Body').innerHTML = s1 && s1.profiles && s1.profiles.length
    ? s1.profiles.map(p => `
      <tr>
        <td><b>${{p.profile}}</b><div style="font-size:11px;color:var(--muted)">${{p.description}}</div></td>
        <td>${{p.expected.down_mbps}} → <b>${{fmt(p.measured.down_mbps, 1)}}</b> (${{p.errors.down_pct >= 0 ? '+' : ''}}${{p.errors.down_pct}}%)</td>
        <td>${{p.expected.up_mbps}} → <b>${{fmt(p.measured.up_mbps, 1)}}</b> (${{p.errors.up_pct >= 0 ? '+' : ''}}${{p.errors.up_pct}}%)</td>
        <td>${{p.expected.idle_rtt_ms}} → <b>${{fmt(p.measured.ping_ms, 1)}} ms</b></td>
        <td>+${{fmt(p.measured.down_bloat_ms, 0)}} / +${{fmt(p.measured.up_bloat_ms, 0)}} (p95 +${{fmt(p.measured.p95_bloat_ms, 0)}})</td>
        <td><b>${{p.measured.blip_score || '--'}}</b> <span style="color:var(--muted)">(exp ${{p.expected.expected_grade || '--'}})</span></td>
        <td>${{pill(p.pass ? 'PASS' : 'FAIL', p.pass ? 'good' : 'bad')}}</td>
      </tr>`).join('')
    : '<tr><td colspan="7" style="color:var(--muted)">No Stage 1 data attached to this release entry.</td></tr>';

  document.getElementById('stage2Body').innerHTML = s2 && s2.profiles && s2.profiles.length
    ? s2.profiles.map(p => {{
      const kc = p.kernel_config || {{}};
      const gt = p.ground_truth || {{}};
      const b = p.blip || {{}};
      return `
      <tr>
        <td><b>${{p.profile}}</b><div style="font-size:11px;color:var(--muted)">${{p.description}}</div></td>
        <td><code>${{kc.qdisc || '--'}}</code>${{kc.loss_pct ? ` · ${{kc.loss_pct}}% loss` : ''}}</td>
        <td>${{fmt(gt.iperf3_down_mbps, 1)}} / ${{fmt(gt.iperf3_up_mbps, 1)}} Mbps</td>
        <td><b>${{fmt(b.down_mbps, 1)}} / ${{fmt(b.up_mbps, 1)}} Mbps</b></td>
        <td>${{fmt(b.ping_ms, 1)}} ms · +${{fmt(b.down_bloat_ms, 0)}}/+${{fmt(b.up_bloat_ms, 0)}} ms (${{b.blip_score || '--'}})</td>
        <td>${{fmt(b.packet_loss_pct, 1, '%')}} (${{b.loss_source || '--'}})</td>
        <td>${{pill(p.pass ? 'PASS' : 'FAIL', p.pass ? 'good' : 'bad')}}</td>
      </tr>`;
    }}).join('')
    : '<tr><td colspan="7" style="color:var(--muted)">No Stage 2 Linux kernel emulation data attached to this release entry.</td></tr>';

  document.getElementById('stage3Body').innerHTML = s3.length
    ? s3.map(x => `
      <tr style="${{x.tool === 'blip' ? 'background:rgba(56,189,248,.06)' : ''}}">
        <td><b>${{x.tool}}</b><div style="font-size:11px;color:var(--muted)">${{x.server || '--'}}</div></td>
        <td>${{x.streams || '--'}}</td>
        <td><b>${{fmtNum(x.down_mbps, 1)}}</b></td>
        <td>${{pill(x.down_delta || '--', deltaCls(x.down_delta, x.tool === 'blip' && verifiedClean))}}</td>
        <td>${{fmtNum(x.up_mbps, 1)}}</td>
        <td>${{pill(x.up_delta || '--', deltaCls(x.up_delta, x.tool === 'blip' && verifiedClean))}}</td>
        <td>${{fmt(x.ping_ms, 1)}} / ${{fmt(x.jitter_ms, 1)}}</td>
        <td>${{fmt(x.down_latency_ms, 1)}} / ${{fmt(x.up_latency_ms, 1)}}</td>
        <td><b>${{x.blip_score || '--'}}</b></td>
        <td>${{fmt(x.cpu_pct, 1, '%')}} / ${{fmt(x.peak_rss_mb, 1, ' MB')}}</td>
      </tr>`).join('')
    : '<tr><td colspan="10" style="color:var(--muted)">No Stage 3 comparison runs attached to this release entry.</td></tr>';

  document.getElementById('ledgerBody').innerHTML = RELEASES.slice().reverse().map((row, revI) => {{
    const idx = RELEASES.length - 1 - revI;
    const rs3 = row.stage3 || row.field_summary || [];
    const fb = rs3.find(x => x.tool === 'blip') || {{}};
    const rs1 = row.stage1 || row.lab;
    const rs2 = row.stage2;
    const lp1 = rs1 ? `${{rs1.passed}}/${{rs1.total}}` : '--';
    const lp2 = rs2 ? `${{rs2.passed}}/${{rs2.total}}` : '--';
    const gp = row.regression_gate ? row.regression_gate.passed : (rs1 ? rs1.all_passed : true);
    return `<tr style="cursor:pointer;${{idx===curIdx?'background:#1a2332':''}}" data-i="${{idx}}">
      <td><b>v${{row.blip_version}}</b> <span style="color:var(--muted)">(${{row.git_sha}})</span></td>
      <td>${{row.methodology_version || '--'}}</td>
      <td>${{row.env_label}}</td>
      <td>${{pill(lp1, rs1 && rs1.all_passed ? 'good' : 'warn')}}</td>
      <td>${{pill(lp2, rs2 ? (rs2.all_passed ? 'good' : 'warn') : 'info')}}</td>
      <td>${{fmtNum(fb.down_mbps, 0)}} / ${{fmtNum(fb.up_mbps, 0)}}</td>
      <td>${{pill(gp ? 'PASS' : 'FAIL', gp ? 'good' : 'bad')}}</td>
      <td style="max-width:340px">${{row.remarks || '--'}}</td>
    </tr>`;
  }}).join('');
}}

sel.onchange = () => {{ curIdx = Number(sel.value); render(); }};
document.getElementById('ledgerBody').addEventListener('click', (e) => {{
  const tr = e.target.closest('tr[data-i]');
  if (!tr) return;
  curIdx = Number(tr.dataset.i);
  sel.value = String(curIdx);
  render();
  window.scrollTo({{ top: 0, behavior: 'smooth' }});
}});
render();
</script>
</body>
</html>"""
    html_path.parent.mkdir(parents=True, exist_ok=True)
    html_path.write_text(html, encoding="utf-8")
    return html_path


def main() -> int:
    configure_stdio_utf8()
    parser = argparse.ArgumentParser(
        description="Industrial benchmark, regression gate, and public release-ledger harness for `blip`."
    )
    parser.add_argument(
        "--tools",
        default=",".join(ALL_TOOLS),
        help=f"Comma-separated tools to run (default: {','.join(ALL_TOOLS)})",
    )
    parser.add_argument("--rounds", type=int, default=1, help="Interleaved rounds (default: 1)")
    parser.add_argument("--cooldown", type=int, default=3, help="Seconds between tools (default: 3)")
    parser.add_argument("--timeout", type=int, default=120, help="Per-tool timeout seconds (default: 120)")
    parser.add_argument("--blip-bin", type=Path, default=DEFAULT_BLIP_BIN, help="Path to blip binary")
    parser.add_argument("--baseline-bin", type=Path, default=None, help="Optional baseline blip binary for A/B")
    parser.add_argument("--blip-args", default="", help="Extra args for blip (e.g. '--duration 8')")
    parser.add_argument("--shuffle", action="store_true", default=None, help="Randomize tool order per round (default when rounds >= 2)")
    parser.add_argument("--no-shuffle", dest="shuffle", action="store_false", help="Keep fixed tool order across rounds")
    parser.add_argument("--seed", type=int, default=42, help="RNG seed for --shuffle (default: 42)")
    parser.add_argument("--stage1-json", "--lab-json", dest="stage1_json", type=Path, default=None, help="Attach Stage 1 stage1_synthetic.py JSON output")
    parser.add_argument("--stage2-json", type=Path, default=None, help="Attach Stage 2 stage2_netem.py JSON output")
    parser.add_argument("--ci-run-url", default=None, help="Optional GitHub Actions run URL for public ledger attribution")
    parser.add_argument("--assert-no-regression", action="store_true", help="Exit non-zero if blip regresses vs baseline/stage1/stage2")
    parser.add_argument("--max-regression-pct", type=float, default=8.0, help="Allowed regression tolerance pct (default: 8.0)")
    parser.add_argument("--tag", default="", help="Environment tag (e.g. 'home-fiber-1g', 'vpn')")
    parser.add_argument("--notes", default="", help="Free-form notes (issue/fix/result remarks)")
    parser.add_argument("--publish", action="store_true", help="Also upsert privacy-scrubbed entry into benchmarks/public/releases.json")
    parser.add_argument("--public-json", type=Path, default=DEFAULT_PUBLIC_JSON, help="Path to public releases.json")
    parser.add_argument("--public-html", type=Path, default=DEFAULT_PUBLIC_HTML, help="Path to public GitHub Pages HTML dashboard")
    parser.add_argument("--env-label", default="", help="Privacy-safe public environment label (e.g. 'Home Wi-Fi 50M (IN)')")
    parser.add_argument("--methodology-version", default="", help="Methodology version tag (e.g. 'M2', 'M3')")
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT, help="JSONL log path")
    parser.add_argument("--compare-versions", action="store_true", help="Summarize recorded versions and exit")
    parser.add_argument("--report", action="store_true", help="Regenerate HTML dashboards from logs and exit")
    args = parser.parse_args()

    if args.compare_versions:
        return compare_versions(args.out)
    if args.report:
        out_html = generate_html_report(args.out)
        print(f"Saved local HTML dashboard -> {out_html}")
        if args.public_json.exists():
            pub_html = generate_public_dashboard(args.public_json, args.public_html)
            print(f"Saved public HTML dashboard -> {pub_html}")
        return 0

    stage1_report: dict[str, Any] | None = None
    if args.stage1_json:
        if not args.stage1_json.exists():
            print(f"Stage 1 JSON not found: {args.stage1_json}", file=sys.stderr)
            return 2
        stage1_report = json.loads(args.stage1_json.read_text(encoding="utf-8"))
    stage2_report: dict[str, Any] | None = None
    if args.stage2_json:
        if not args.stage2_json.exists():
            print(f"Stage 2 JSON not found: {args.stage2_json}", file=sys.stderr)
            return 2
        stage2_report = json.loads(args.stage2_json.read_text(encoding="utf-8"))

    requested = [t.strip() for t in args.tools.split(",") if t.strip()]
    available: list[tuple[str, str]] = []
    if args.baseline_bin:
        if args.baseline_bin.exists():
            available.append(("baseline", str(args.baseline_bin)))
        else:
            print(f"[warn] baseline binary not found: {args.baseline_bin}", file=sys.stderr)

    for tool in requested:
        if tool == "networkQuality" and platform.system() != "Darwin":
            print("[skip] networkQuality (macOS only)", file=sys.stderr)
            continue
        exe = detect_tool_path(tool, args.blip_bin)
        if exe:
            available.append((tool, exe))
        else:
            print(f"[skip] {tool} not installed", file=sys.stderr)

    if not available:
        print("No benchmark tools available.", file=sys.stderr)
        return 1

    do_shuffle = args.shuffle if args.shuffle is not None else (args.rounds >= 2)
    rng = random.Random(args.seed)
    blip_args = shlex.split(args.blip_args)
    sha, branch = git_info()
    tool_runs: dict[str, list[dict[str, Any]]] = {name: [] for name, _ in available}

    order_desc = "shuffled per round" if do_shuffle else "fixed order"
    print(f"Running {args.rounds} round(s) ({order_desc}) across: {', '.join(n for n, _ in available)}")
    for r_idx in range(1, args.rounds + 1):
        round_tools = list(available)
        if do_shuffle:
            rng.shuffle(round_tools)
        print(f"\n--- Round {r_idx}/{args.rounds} ({' -> '.join(n for n, _ in round_tools)}) ---")
        for t_idx, (tool, exe) in enumerate(round_tools):
            print(f"  [{tool}] running...", flush=True)
            try:
                res = run_single_tool(tool, exe, blip_args, timeout=args.timeout)
                tool_runs[tool].append(res)
                print(
                    f"  [{tool}] down={res['down_mbps']:.2f} Mbps ({fmt_val1(res.get('down_mb'), ' MB')})  "
                    f"up={res['up_mbps']:.2f} Mbps ({fmt_val1(res.get('up_mb'), ' MB')})  "
                    f"ping={fmt_val1(res.get('ping_ms'), ' ms')}  "
                    f"cpu={fmt_val1(res.get('cpu_pct'), '%')}  ram={fmt_val1(res.get('peak_rss_mb'), ' MB')}  "
                    f"({res['elapsed_s']}s)"
                )
            except Exception as e:
                print(f"  [{tool}] ERROR: {e}", file=sys.stderr)

            is_last = r_idx == args.rounds and t_idx == len(round_tools) - 1
            if not is_last and args.cooldown > 0:
                time.sleep(args.cooldown)

    ref_tool = next((t for t in REF_PRIORITY if tool_runs.get(t)), None)
    summary_rows, md_table, term_table, noise_info = build_summary_table(tool_runs, ref_tool)
    total_down_mb, total_up_mb, total_mb = compute_total_data_mb(tool_runs)
    reg_gate = evaluate_regression_gate(
        summary_rows, ref_tool, stage1_report, args.max_regression_pct, stage2_report
    )

    blip_meta = tool_runs.get("blip", [{}])[-1] if tool_runs.get("blip") else {}
    methodology_ver = args.methodology_version or blip_meta.get("methodology_version") or "M2"
    connection = {
        "isp": blip_meta.get("isp"),
        "location": blip_meta.get("location"),
        "iface": blip_meta.get("iface"),
        "vpn": blip_meta.get("vpn"),
        "edge": blip_meta.get("edge"),
        "protocol": blip_meta.get("protocol"),
    }
    now_local = datetime.now().astimezone()
    record = {
        "timestamp": now_local.isoformat(),
        "timestamp_human": format_local_ts(now_local),
        "blip_version": blip_meta.get("version") or "unknown",
        "methodology_version": methodology_ver,
        "git_sha": sha,
        "branch": branch,
        "os": f"{platform.system()} {platform.machine()}",
        "tag": args.tag,
        "notes": args.notes,
        "rounds": args.rounds,
        "shuffled": do_shuffle,
        "total_down_mb": total_down_mb,
        "total_up_mb": total_up_mb,
        "total_mb": total_mb,
        "connection": connection,
        "iface": connection["iface"],
        "vpn": connection["vpn"],
        "edge": connection["edge"],
        "ref_tool": ref_tool,
        "noise": noise_info,
        "regression_gate": reg_gate,
        "stage1": stage1_report,
        "stage2": stage2_report,
        "summary": summary_rows,
        "raw": tool_runs,
    }

    args.out.parent.mkdir(parents=True, exist_ok=True)
    with args.out.open("a", encoding="utf-8") as f:
        f.write(json.dumps(record) + "\n")

    noise_md = ""
    if noise_info.get("isp_noisy"):
        noise_md = (
            f"\n> **ISP Variance Warning:** Reference tool `{ref_tool}` showed "
            f"`↓{noise_info['ref_spread_down_pct']}% / ↑{noise_info['ref_spread_up_pct']}%` spread across rounds.\n"
        )

    md_report = "\n".join(
        [
            "# `blip` Benchmark Report",
            "",
            f"- **Timestamp:** `{record['timestamp_human']}`",
            f"- **blip Version:** `{record['blip_version']}` (`{methodology_ver}`, `{branch}` @ `{sha}`)",
            f"- **OS:** `{record['os']}` | **ISP:** `{connection['isp'] or '--'}` | **Location:** `{connection['location'] or '--'}`",
            f"- **Interface:** `{connection['iface'] or '--'}` | **VPN:** `{connection['vpn'] or 'none'}` | **Edge:** `{connection['edge'] or '--'}`",
            f"- **Rounds:** `{args.rounds}` ({order_desc}) | **Total Data Used:** `{total_mb:.1f} MB` (`{total_down_mb:.1f} MB` ↓ / `{total_up_mb:.1f} MB` ↑) | **Reference:** `{ref_tool or 'none'}`"
            + (f" | **Tag:** `{args.tag}`" if args.tag else ""),
            *( [f"- **Remarks:** {args.notes}"] if args.notes else [] ),
            noise_md,
            md_table,
            "",
        ]
    )
    DEFAULT_LATEST_MD.write_text(md_report, encoding="utf-8")
    html_path = generate_html_report(args.out)

    print(
        f"\nConnection: {connection['isp'] or '--'} | {connection['location'] or '--'} | "
        f"{connection['iface'] or '--'}"
        + (f" + {connection['vpn']}" if connection["vpn"] else "")
        + f" | Edge: {connection['edge'] or '--'}"
    )
    if noise_info.get("isp_noisy"):
        print(
            f"[WARN] High ISP variance detected ({ref_tool} spread: "
            f"↓{noise_info['ref_spread_down_pct']}% / ↑{noise_info['ref_spread_up_pct']}%)"
        )
    print(f"Total Data Used ({args.rounds} round(s)): {total_mb:.1f} MB ({total_down_mb:.1f} MB ↓ + {total_up_mb:.1f} MB ↑)\n")
    print(term_table)

    if reg_gate["checks"]:
        print("\nRegression Gate:")
        for chk in reg_gate["checks"]:
            tag = "PASS" if chk["pass"] else "FAIL"
            print(f"  [{tag}] {chk['name']}: {chk['detail']}")

    if args.publish:
        env_label = args.env_label or args.tag or f"{platform.system()} Field"
        pub_entry = sanitize_public_entry(
            record,
            env_label,
            args.notes,
            methodology_ver,
            stage1_report,
            stage2_report=stage2_report,
            ci_run_url=args.ci_run_url,
        )
        upsert_public_ledger(args.public_json, pub_entry)
        pub_html = generate_public_dashboard(args.public_json, args.public_html)
        print(f"Published sanitized entry -> {args.public_json}")
        print(f"Updated public dashboard -> {pub_html}")

    print(f"\nSaved JSONL -> {args.out}")
    print(f"Saved report -> {DEFAULT_LATEST_MD}")
    print(f"Saved dashboard -> {html_path}")

    if args.assert_no_regression and not reg_gate["passed"]:
        print("\n[FAIL] Regression gate failed!", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
