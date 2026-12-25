#!/usr/bin/env python3
"""
Stage 2 · Kernel Emulation (`tc netem` + Linux Network Namespaces) for `blip`.

Unlike user-space simulation, this harness builds a real 3-namespace virtual
network inside the Linux kernel:

    [blip_cli 10.201.1.2] <--(bottleneck qdisc)--> [blip_rtr] <--(WAN netem RTT/loss)--> [blip_srv 10.201.2.2]

All bandwidth caps, TCP congestion control (CUBIC/BBR), queueing delay (bloated
FIFO vs. fq_codel SQM), and packet drops happen 100% inside the Linux kernel
network stack (with TSO/GSO/GRO disabled so `tc` shapes real 1500B frames).

Inside `blip_srv`, a zero-throttling keep-alive HTTP/1.1 LibreSpeed server runs
alongside `iperf3 -s` (ground-truth raw TCP throughput) and optional `irtt server`
(ground-truth UDP RTT/loss). Inside `blip_cli`, `blip`, `iperf3`, `librespeed-cli`,
and `irtt` are benchmarked over the EXACT same virtual wire.

Requires: Linux with root/`sudo`, `ip` (iproute2), `tc`, and `iperf3`.
Optional: `ethtool`, `librespeed-cli`, `irtt`.
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import shutil
import socket
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_BLIP_BIN = REPO_ROOT / "target" / "release" / "blip"

NS_CLI = "blip_cli"
NS_RTR = "blip_rtr"
NS_SRV = "blip_srv"


@dataclass(frozen=True)
class KernelProfile:
    name: str
    description: str
    down_mbps: float
    up_mbps: float
    rtt_ms: float
    loss_pct: float = 0.0
    qdisc: str = "fq_codel"  # "fq_codel" (clean SQM) or "bfifo" (bloated buffer)
    bfifo_limit_kb: int = 1200  # ~200-400 ms of real kernel queue at 25-50 Mbps
    duration_s: int = 8
    bufferbloat_mode: bool = False
    expect_bloat_min_ms: float | None = None
    expect_bloat_max_ms: float | None = None
    expect_loss_min_pct: float | None = None
    expect_loss_max_pct: float | None = None
    throughput_tol_vs_iperf_pct: float = 18.0


PROFILES: list[KernelProfile] = [
    KernelProfile(
        name="kernel-50m-20ms-fqcodel",
        description="50/25 Mbps, 20 ms RTT, fq_codel SQM — clean router baseline vs iperf3",
        down_mbps=50.0,
        up_mbps=25.0,
        rtt_ms=20.0,
        qdisc="fq_codel",
        expect_bloat_max_ms=35.0,
    ),
    KernelProfile(
        name="kernel-100m-40ms-fqcodel",
        description="100/100 Mbps, 40 ms RTT, fq_codel SQM — higher-BDP fiber saturation vs iperf3",
        down_mbps=100.0,
        up_mbps=100.0,
        rtt_ms=40.0,
        qdisc="fq_codel",
        expect_bloat_max_ms=45.0,
    ),
    KernelProfile(
        name="kernel-50m-20ms-bloated-fifo",
        description="50/25 Mbps, 20 ms RTT, deep kernel FIFO queue — real TCP bufferbloat",
        down_mbps=50.0,
        up_mbps=25.0,
        rtt_ms=20.0,
        qdisc="bfifo",
        bfifo_limit_kb=1500,
        expect_bloat_min_ms=80.0,
    ),
    KernelProfile(
        name="kernel-50m-20ms-loss4pct",
        description="50/25 Mbps, 20 ms RTT, 4% real kernel netem packet loss — validates wire loss detection",
        down_mbps=50.0,
        up_mbps=25.0,
        rtt_ms=20.0,
        loss_pct=4.0,
        qdisc="fq_codel",
        bufferbloat_mode=True,  # 100 ICMP probes -> P(0 drops at 4% loss) = 1.7% (vs 36.4% at 2%/50)
        expect_loss_min_pct=0.5,
        expect_loss_max_pct=15.0,
        throughput_tol_vs_iperf_pct=35.0,  # TCP under 4% loss has higher natural variance
    ),
]


def sh(cmd: list[str], check: bool = True, timeout: int = 30) -> subprocess.CompletedProcess[str]:
    return subprocess.run(cmd, capture_output=True, text=True, check=check, timeout=timeout)


def cleanup_namespaces() -> None:
    for ns in (NS_CLI, NS_RTR, NS_SRV):
        subprocess.run(["ip", "netns", "delete", ns], capture_output=True)


def disable_offloads(ns: str, dev: str) -> None:
    if not shutil.which("ethtool"):
        return
    subprocess.run(
        ["ip", "netns", "exec", ns, "ethtool", "-K", dev, "tso", "off", "gso", "off", "gro", "off"],
        capture_output=True,
    )


def setup_topology() -> None:
    cleanup_namespaces()
    for ns in (NS_CLI, NS_RTR, NS_SRV):
        sh(["ip", "netns", "add", ns])
        sh(["ip", "netns", "exec", ns, "ip", "link", "set", "lo", "up"])

    # Client <-> Router link (bottleneck shaping happens here)
    sh(["ip", "link", "add", "veth-c0", "type", "veth", "peer", "name", "veth-rc"])
    sh(["ip", "link", "set", "veth-c0", "netns", NS_CLI])
    sh(["ip", "link", "set", "veth-rc", "netns", NS_RTR])

    # Router <-> Server link (WAN propagation delay & packet loss happen here)
    sh(["ip", "link", "add", "veth-rs", "type", "veth", "peer", "name", "veth-s0"])
    sh(["ip", "link", "set", "veth-rs", "netns", NS_RTR])
    sh(["ip", "link", "set", "veth-s0", "netns", NS_SRV])

    # Addressing & routing
    sh(["ip", "netns", "exec", NS_CLI, "ip", "addr", "add", "10.201.1.2/24", "dev", "veth-c0"])
    sh(["ip", "netns", "exec", NS_CLI, "ip", "link", "set", "veth-c0", "up"])
    sh(["ip", "netns", "exec", NS_CLI, "ip", "route", "add", "default", "via", "10.201.1.1"])

    sh(["ip", "netns", "exec", NS_RTR, "ip", "addr", "add", "10.201.1.1/24", "dev", "veth-rc"])
    sh(["ip", "netns", "exec", NS_RTR, "ip", "link", "set", "veth-rc", "up"])
    sh(["ip", "netns", "exec", NS_RTR, "ip", "addr", "add", "10.201.2.1/24", "dev", "veth-rs"])
    sh(["ip", "netns", "exec", NS_RTR, "ip", "link", "set", "veth-rs", "up"])
    sh(["ip", "netns", "exec", NS_RTR, "sysctl", "-q", "-w", "net.ipv4.ip_forward=1"])

    sh(["ip", "netns", "exec", NS_SRV, "ip", "addr", "add", "10.201.2.2/24", "dev", "veth-s0"])
    sh(["ip", "netns", "exec", NS_SRV, "ip", "link", "set", "veth-s0", "up"])
    sh(["ip", "netns", "exec", NS_SRV, "ip", "route", "add", "default", "via", "10.201.2.1"])

    for ns, dev in (
        (NS_CLI, "veth-c0"),
        (NS_RTR, "veth-rc"),
        (NS_RTR, "veth-rs"),
        (NS_SRV, "veth-s0"),
    ):
        disable_offloads(ns, dev)


def apply_qdiscs(p: KernelProfile) -> None:
    # Clear existing qdiscs
    for ns, dev in (
        (NS_CLI, "veth-c0"),
        (NS_RTR, "veth-rc"),
        (NS_RTR, "veth-rs"),
        (NS_SRV, "veth-s0"),
    ):
        subprocess.run(["ip", "netns", "exec", ns, "tc", "qdisc", "del", "dev", dev, "root"], capture_output=True)

    # 1. Bottleneck shaping on Client <-> Router link:
    #    - Router egress (veth-rc) = DOWNLOAD rate + router queue
    #    - Client egress (veth-c0) = UPLOAD rate + client/modem queue
    for ns, dev, rate_mbps in ((NS_RTR, "veth-rc", p.down_mbps), (NS_CLI, "veth-c0", p.up_mbps)):
        sh(["ip", "netns", "exec", ns, "tc", "qdisc", "add", "dev", dev, "root", "handle", "1:", "htb", "default", "10"])
        sh([
            "ip", "netns", "exec", ns, "tc", "class", "add", "dev", dev,
            "parent", "1:", "classid", "1:10", "htb",
            "rate", f"{rate_mbps}mbit", "ceil", f"{rate_mbps}mbit",
        ])
        if p.qdisc == "fq_codel":
            sh(["ip", "netns", "exec", ns, "tc", "qdisc", "add", "dev", dev, "parent", "1:10", "handle", "10:", "fq_codel"])
        else:
            # Deep unmanaged byte-FIFO queue simulates a bloated ISP/CPE buffer.
            limit_bytes = p.bfifo_limit_kb * 1024
            sh([
                "ip", "netns", "exec", ns, "tc", "qdisc", "add", "dev", dev,
                "parent", "1:10", "handle", "10:", "bfifo", "limit", str(limit_bytes),
            ])

    # 2. WAN propagation RTT (split evenly across both directions) & real packet drops on Router <-> Server
    one_way_ms = max(0.5, p.rtt_ms / 2.0)
    # Two-way loss probability: apply half on each direction so round-trip loss ~= loss_pct
    one_way_loss = max(0.0, (1.0 - (1.0 - p.loss_pct / 100.0) ** 0.5) * 100.0) if p.loss_pct > 0 else 0.0
    for ns, dev in ((NS_RTR, "veth-rs"), (NS_SRV, "veth-s0")):
        cmd = [
            "ip", "netns", "exec", ns, "tc", "qdisc", "add", "dev", dev,
            "root", "netem", "delay", f"{one_way_ms:.2f}ms",
        ]
        if one_way_loss > 0:
            cmd.extend(["loss", f"{one_way_loss:.3f}%"])
        sh(cmd)


# --- Minimal zero-throttling HTTP/1.1 keep-alive LibreSpeed backend (runs inside blip_srv) ---
HTTP_SERVER_CODE = r"""
import socket, socketserver, sys

# Deterministic 256 KB incompressible payload (xorshift64)
x = 0x9E3779B97F4A7C15
buf = bytearray(262144)
for i in range(0, len(buf), 8):
    x ^= (x << 13) & 0xFFFFFFFFFFFFFFFF
    x ^= (x >> 7) & 0xFFFFFFFFFFFFFFFF
    x ^= (x << 17) & 0xFFFFFFFFFFFFFFFF
    buf[i:i+8] = x.to_bytes(8, "little")
PAYLOAD = bytes(buf)

class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True

class Handler(socketserver.BaseRequestHandler):
    def handle(self):
        sock = self.request
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        sock.settimeout(15.0)
        leftover = b""
        while True:
            raw = leftover
            while b"\r\n\r\n" not in raw:
                try:
                    c = sock.recv(8192)
                except OSError:
                    return
                if not c:
                    return
                raw += c
                if len(raw) > 65536:
                    return
            sep = raw.index(b"\r\n\r\n")
            hdr = raw[:sep].decode("latin-1", errors="replace").split("\r\n")
            leftover = raw[sep+4:]
            parts = hdr[0].split()
            if len(parts) < 2:
                return
            method, path = parts[0].upper(), parts[1]
            headers = {}
            for line in hdr[1:]:
                if ":" in line:
                    k, v = line.split(":", 1)
                    headers[k.strip().lower()] = v.strip()
            keep_alive = headers.get("connection", "").lower() != "close"
            conn = "keep-alive" if keep_alive else "close"

            if method == "GET" and path.startswith("/empty"):
                try:
                    sock.sendall(f"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: {conn}\r\n\r\n".encode())
                except OSError:
                    return
                if not keep_alive:
                    return
            elif method == "GET" and path.startswith("/garbage"):
                total = 50_000_000
                if "ckSize=" in path:
                    try:
                        ck = int(path.split("ckSize=", 1)[1].split("&", 1)[0])
                        total = max(1_000_000, min(ck, 200) * 1_000_000)
                    except ValueError:
                        pass
                try:
                    sock.sendall(
                        f"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {total}\r\nConnection: keep-alive\r\n\r\n".encode()
                    )
                    sent = 0
                    while sent < total:
                        n = min(len(PAYLOAD), total - sent)
                        sock.sendall(PAYLOAD[:n])
                        sent += n
                except OSError:
                    return
            elif method == "POST":
                cl = int(headers.get("content-length", "0") or "0")
                got = min(len(leftover), cl)
                leftover = leftover[got:]
                while got < cl:
                    try:
                        d = sock.recv(min(262144, cl - got))
                    except OSError:
                        return
                    if not d:
                        return
                    got += len(d)
                try:
                    sock.sendall(f"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: {conn}\r\n\r\nok".encode())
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

srv = Server(("10.201.2.2", 8080), Handler)
srv.serve_forever()
"""


def run_iperf3_ground_truth(duration_s: int, reverse: bool) -> float:
    cmd = ["ip", "netns", "exec", NS_CLI, "iperf3", "-c", "10.201.2.2", "-P", "4", "-t", str(duration_s), "-O", "1", "-J"]
    if reverse:
        cmd.append("-R")
    proc = sh(cmd, check=True, timeout=duration_s + 25)
    data = json.loads(proc.stdout)
    end = data.get("end") or {}
    key = "sum_received" if reverse else "sum_sent"
    bps = float((end.get(key) or end.get("sum_received") or {}).get("bits_per_second", 0.0))
    return round(bps / 1_000_000.0, 2)


def run_irtt_ground_truth() -> dict[str, Any] | None:
    if not shutil.which("irtt"):
        return None
    proc = subprocess.run(
        ["ip", "netns", "exec", NS_CLI, "irtt", "client", "-i", "20ms", "-d", "2s", "-o", "-", "10.201.2.2"],
        capture_output=True,
        text=True,
        timeout=15,
    )
    if proc.returncode != 0:
        return None
    try:
        data = json.loads(proc.stdout)
        stats = data.get("stats") or {}
        rtt_ns = (stats.get("rtt") or {}).get("median")
        return {
            "rtt_median_ms": round(float(rtt_ns) / 1e6, 2) if rtt_ns is not None else None,
            "packet_loss_pct": round(float(stats.get("packet_loss_percent", 0.0)), 2),
        }
    except Exception:
        return None


def run_librespeed_in_netns(local_json: Path) -> dict[str, Any] | None:
    exe = shutil.which("librespeed-cli")
    if not exe:
        return None
    proc = subprocess.run(
        ["ip", "netns", "exec", NS_CLI, exe, "--local-json", str(local_json), "--json"],
        capture_output=True,
        text=True,
        timeout=60,
    )
    if proc.returncode != 0:
        return None
    try:
        data = json.loads(proc.stdout)
        if isinstance(data, list) and data:
            data = data[0]
        return {
            "down_mbps": round(float(data.get("download", 0.0)), 2),
            "up_mbps": round(float(data.get("upload", 0.0)), 2),
            "ping_ms": round(float(data.get("ping", 0.0)), 2),
            "jitter_ms": round(float(data.get("jitter", 0.0)), 2),
        }
    except Exception:
        return None


def run_blip_in_netns(blip_bin: Path, duration_s: int, bufferbloat_mode: bool = False) -> dict[str, Any]:
    cmd = [
        "ip", "netns", "exec", NS_CLI, str(blip_bin),
        "--cli", "--no-save", "--no-update-check", "--json",
        "--server", "http://10.201.2.2:8080/",
        "--duration", str(duration_s),
    ]
    if bufferbloat_mode:
        cmd.append("--bufferbloat")
    proc = sh(
        cmd,
        check=True,
        timeout=duration_s * 6 + 45,
    )
    return json.loads(proc.stdout)


def pct_err(val: float, ref: float) -> float | None:
    if ref <= 0:
        return None
    return round(((val - ref) / ref) * 100.0, 2)


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Stage 2 · Linux Kernel `tc netem` Emulation comparing blip against iperf3, irtt, and librespeed-cli."
    )
    parser.add_argument("--blip-bin", type=Path, default=DEFAULT_BLIP_BIN, help="Path to blip binary")
    parser.add_argument("--profiles", default="", help="Comma-separated subset of kernel profiles")
    parser.add_argument("--json-out", type=Path, default=None, help="Write full Stage 2 kernel JSON report")
    parser.add_argument("--assert", dest="do_assert", action="store_true", help="Exit non-zero if any profile fails")
    args = parser.parse_args()

    if platform.system() != "Linux":
        print(
            "stage2_netem.py requires Linux with kernel `tc netem` and `ip netns` (macOS/Windows do not support Linux tc).\n"
            "Run this inside Linux CI (GitHub Actions ubuntu-latest) or a Linux VM with sudo.",
            file=sys.stderr,
        )
        return 2
    if os.geteuid() != 0:
        print("stage2_netem.py requires root privileges (run with sudo).", file=sys.stderr)
        return 2
    for req in ("ip", "tc", "iperf3"):
        if not shutil.which(req):
            print(f"Missing required tool: {req}", file=sys.stderr)
            return 2
    if not args.blip_bin.exists():
        print(f"blip binary not found: {args.blip_bin}", file=sys.stderr)
        return 2

    selected = PROFILES
    if args.profiles.strip():
        want = {p.strip() for p in args.profiles.split(",") if p.strip()}
        selected = [p for p in PROFILES if p.name in want]
        if not selected:
            print(f"No matching profiles. Available: {', '.join(p.name for p in PROFILES)}", file=sys.stderr)
            return 2

    bg_procs: list[subprocess.Popen[Any]] = []
    tmpdir = Path(tempfile.mkdtemp(prefix="blip-netem-"))
    ls_json = tmpdir / "librespeed-local.json"
    ls_json.write_text(
        json.dumps([
            {
                "id": 1,
                "name": "Kernel Netem Lab",
                "server": "http://10.201.2.2:8080/",
                "dlURL": "garbage.php",
                "ulURL": "empty.php",
                "pingURL": "empty.php",
                "getIpURL": "empty.php",
            }
        ]),
        encoding="utf-8",
    )

    results: list[dict[str, Any]] = []
    try:
        print("Setting up 3-namespace Linux kernel topology (blip_cli <-> blip_rtr <-> blip_srv)...")
        setup_topology()

        # Start zero-throttling HTTP backend, iperf3 server, and optional irtt server in blip_srv
        bg_procs.append(
            subprocess.Popen(
                ["ip", "netns", "exec", NS_SRV, sys.executable, "-c", HTTP_SERVER_CODE],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        )
        bg_procs.append(
            subprocess.Popen(
                ["ip", "netns", "exec", NS_SRV, "iperf3", "-s"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        )
        if shutil.which("irtt"):
            bg_procs.append(
                subprocess.Popen(
                    ["ip", "netns", "exec", NS_SRV, "irtt", "server"],
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                )
            )
        time.sleep(0.8)

        for p in selected:
            print(f"\n=== [{p.name}] {p.description} ===")
            apply_qdiscs(p)
            time.sleep(0.3)

            iperf_dl = run_iperf3_ground_truth(p.duration_s, reverse=True)
            iperf_ul = run_iperf3_ground_truth(p.duration_s, reverse=False)
            irtt_res = run_irtt_ground_truth()
            ls_res = run_librespeed_in_netns(ls_json)
            blip_data = run_blip_in_netns(args.blip_bin, p.duration_s, p.bufferbloat_mode)

            b_dl = float(blip_data.get("download_mbps", 0.0))
            b_ul = float(blip_data.get("upload_mbps", 0.0))
            b_ping = float(blip_data.get("ping_ms", 0.0))
            b_loss = float(blip_data.get("packet_loss_pct") or 0.0)
            b_down_bloat = float(blip_data.get("down_bloat_ms") or 0.0)
            b_up_bloat = float(blip_data.get("up_bloat_ms") or 0.0)
            worst_bloat = max(b_down_bloat, b_up_bloat)

            dl_delta = pct_err(b_dl, iperf_dl)
            ul_delta = pct_err(b_ul, iperf_ul)
            ping_err = round(b_ping - p.rtt_ms, 2)

            checks: list[dict[str, Any]] = [
                {
                    "metric": "down_vs_iperf3",
                    "expected": f"{iperf_dl} Mbps (±{p.throughput_tol_vs_iperf_pct:.0f}%)",
                    "measured": b_dl,
                    "delta_pct": dl_delta,
                    "pass": dl_delta is not None and abs(dl_delta) <= p.throughput_tol_vs_iperf_pct,
                },
                {
                    "metric": "up_vs_iperf3",
                    "expected": f"{iperf_ul} Mbps (±{p.throughput_tol_vs_iperf_pct:.0f}%)",
                    "measured": b_ul,
                    "delta_pct": ul_delta,
                    "pass": ul_delta is not None and abs(ul_delta) <= p.throughput_tol_vs_iperf_pct,
                },
                {
                    "metric": "ping_vs_netem_rtt",
                    "expected": f"{p.rtt_ms} ms (±8 ms)",
                    "measured": b_ping,
                    "error_ms": ping_err,
                    "pass": abs(ping_err) <= 8.0,
                },
            ]
            if p.expect_bloat_max_ms is not None:
                checks.append({
                    "metric": "bloat_clean_fqcodel",
                    "expected": f"<={p.expect_bloat_max_ms} ms",
                    "measured": round(worst_bloat, 1),
                    "pass": worst_bloat <= p.expect_bloat_max_ms,
                })
            if p.expect_bloat_min_ms is not None:
                checks.append({
                    "metric": "bloat_detected_fifo",
                    "expected": f">={p.expect_bloat_min_ms} ms",
                    "measured": round(worst_bloat, 1),
                    "pass": worst_bloat >= p.expect_bloat_min_ms,
                })
            if p.expect_loss_min_pct is not None and p.expect_loss_max_pct is not None:
                checks.append({
                    "metric": "kernel_loss_detected",
                    "expected": f"{p.expect_loss_min_pct}%..{p.expect_loss_max_pct}%",
                    "measured": b_loss,
                    "pass": p.expect_loss_min_pct <= b_loss <= p.expect_loss_max_pct,
                })

            passed = all(c["pass"] for c in checks)
            status = "PASS" if passed else "FAIL"
            print(
                f"  [{status}] iperf3={iperf_dl}/{iperf_ul} Mbps | "
                f"blip={b_dl} ({dl_delta:+.1f}%) / {b_ul} ({ul_delta:+.1f}%) Mbps | "
                f"ping={b_ping}ms (exp {p.rtt_ms}ms) | bloat=+{b_down_bloat:.0f}/+{b_up_bloat:.0f}ms ({blip_data.get('blip_score')}) | "
                f"loss={b_loss:.1f}% ({blip_data.get('loss_source')})"
            )
            if ls_res:
                print(f"         librespeed-cli={ls_res['down_mbps']}/{ls_res['up_mbps']} Mbps | ping={ls_res['ping_ms']}ms")
            if irtt_res:
                print(f"         irtt={irtt_res['rtt_median_ms']}ms | udp_loss={irtt_res['packet_loss_pct']}%")

            results.append({
                "profile": p.name,
                "description": p.description,
                "kernel_config": {
                    "down_mbps": p.down_mbps,
                    "up_mbps": p.up_mbps,
                    "rtt_ms": p.rtt_ms,
                    "loss_pct": p.loss_pct,
                    "qdisc": p.qdisc,
                },
                "ground_truth": {
                    "iperf3_down_mbps": iperf_dl,
                    "iperf3_up_mbps": iperf_ul,
                    "irtt": irtt_res,
                },
                "librespeed_cli": ls_res,
                "blip": {
                    "version": blip_data.get("version"),
                    "methodology_version": blip_data.get("methodology_version"),
                    "down_mbps": b_dl,
                    "up_mbps": b_ul,
                    "ping_ms": b_ping,
                    "jitter_ms": blip_data.get("jitter_ms"),
                    "packet_loss_pct": b_loss,
                    "loss_source": blip_data.get("loss_source"),
                    "down_bloat_ms": b_down_bloat,
                    "up_bloat_ms": b_up_bloat,
                    "p95_bloat_ms": blip_data.get("p95_bloat_ms"),
                    "blip_score": blip_data.get("blip_score"),
                },
                "checks": checks,
                "pass": passed,
            })
    finally:
        for proc in bg_procs:
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()
        cleanup_namespaces()
        shutil.rmtree(tmpdir, ignore_errors=True)

    passed_count = sum(1 for r in results if r["pass"])
    report = {
        "timestamp": datetime.now().astimezone().isoformat(),
        "kernel": platform.release(),
        "os": f"{platform.system()} {platform.machine()}",
        "passed": passed_count,
        "total": len(results),
        "all_passed": passed_count == len(results),
        "results": results,
    }
    print(f"\nStage 2 Kernel Emulation Summary: {passed_count}/{len(results)} profiles passed.")
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(f"Saved Stage 2 kernel JSON -> {args.json_out}")
    if args.do_assert and not report["all_passed"]:
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
