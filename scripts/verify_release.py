#!/usr/bin/env python3
"""
Automated end-to-end verifier for blip's Update/Changelog and Change Server systems.

Tests the compiled `blip` binary in isolated temp directories without needing to
install older versions or touch ~/.blip.

Usage:
    python3 scripts/verify_release.py                 # offline checks + local mock servers (~5s)
    python3 scripts/verify_release.py --live          # also run live Cloudflare/Hetzner/LibreSpeed checks
    python3 scripts/verify_release.py --bin ./target/release/blip
"""

from __future__ import annotations

import argparse
import hashlib
import http.server
import json
import os
import re
import shutil
import socketserver
import stat
import subprocess
import sys
import tempfile
import threading
from pathlib import Path
from typing import Any


REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_BIN = REPO_ROOT / "target" / "release" / ("blip.exe" if os.name == "nt" else "blip")


class ThreadingHTTPServer(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    allow_reuse_address = True


class MockSpeedHandler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    PAYLOAD = bytes((i * 31 + 17) & 0xFF for i in range(131_072))

    def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
        return

    def do_HEAD(self) -> None:  # noqa: N802
        # Mimic Hetzner nginx behavior: refuse HEAD on static files.
        self.send_response(405)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_GET(self) -> None:  # noqa: N802
        path = self.path.split("?", 1)[0]
        if path in ("/", "/empty.php"):
            body = b"ok"
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Connection", "keep-alive")
            self.end_headers()
            self.wfile.write(body)
            return
        if path in ("/garbage.php", "/100MB.bin", "/1GB.bin"):
            if path in ("/100MB.bin", "/1GB.bin") and self.headers.get("Range"):
                # Verify plain streaming GET is used for StaticHttp downloads (no Range 416).
                if self.headers.get("Range", "").lower() == "bytes=0-0":
                    self.send_response(206)
                    self.send_header("Content-Length", "1")
                    self.send_header("Content-Range", f"bytes 0-0/{len(self.PAYLOAD)}")
                    self.send_header("Connection", "keep-alive")
                    self.end_headers()
                    self.wfile.write(b"x")
                    return
                self.send_response(416)
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Content-Length", str(len(self.PAYLOAD)))
            self.send_header("Connection", "close")
            self.end_headers()
            try:
                self.wfile.write(self.PAYLOAD)
            except BrokenPipeError:
                pass
            return
        self.send_response(404)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_POST(self) -> None:  # noqa: N802
        length = int(self.headers.get("Content-Length", "0"))
        remaining = length
        while remaining > 0:
            chunk = self.rfile.read(min(remaining, 65_536))
            if not chunk:
                break
            remaining -= len(chunk)
        self.send_response(200)
        self.send_header("Content-Length", "0")
        self.send_header("Connection", "close")
        self.end_headers()


def run_blip(
    blip_bin: Path,
    args: list[str],
    home_dir: Path,
    extra_env: dict[str, str] | None = None,
    timeout: int = 45,
) -> subprocess.CompletedProcess[str]:
    env = os.environ.copy()
    env["HOME"] = str(home_dir)
    env["BLIP_HOME"] = str(home_dir / ".blip")
    env["XDG_CONFIG_HOME"] = str(home_dir / ".config")
    # Clean any ambient fake env vars unless explicitly set for this check.
    for key in (
        "BLIP_NO_UPDATE_CHECK",
        "BLIP_UPDATE_INTERVAL",
        "BLIP_UPDATE_FAKE_LATEST",
        "BLIP_UPDATE_FAKE_CHANNEL",
        "BLIP_UPDATE_FAKE_NOTES",
        "BLIP_CONFIG",
        "DISPLAY",
        "WAYLAND_DISPLAY",
    ):
        env.pop(key, None)
    if extra_env:
        env.update(extra_env)
    return subprocess.run(
        [str(blip_bin), *args],
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )


class Verifier:
    def __init__(self, blip_bin: Path) -> None:
        self.blip_bin = blip_bin
        self.passed = 0
        self.failed = 0

    def check(self, name: str, cond: bool, detail: str = "") -> None:
        if cond:
            self.passed += 1
            print(f"  [PASS] {name}")
        else:
            self.failed += 1
            msg = f" — {detail}" if detail else ""
            print(f"  [FAIL] {name}{msg}", file=sys.stderr)

    def check_version_and_doc_parity(self, installed_ver: str) -> None:
        """Ensure manifests, README examples, methodology version, and benchmark dashboard stay in sync."""
        cargo_toml = REPO_ROOT / "Cargo.toml"
        if not cargo_toml.exists():
            return
        print("\n=== 0. Version & Doc Parity ===")
        cargo_text = cargo_toml.read_text(encoding="utf-8")
        m_cargo = re.search(r'(?m)^version\s*=\s*"([^"]+)"', cargo_text)
        cargo_ver = m_cargo.group(1) if m_cargo else ""
        self.check(
            f"Cargo.toml version ({cargo_ver}) matches binary --version ({installed_ver})",
            bool(cargo_ver) and cargo_ver == installed_ver,
            f"Cargo.toml={cargo_ver!r}, binary={installed_ver!r}",
        )

        pyproject = REPO_ROOT / "pyproject.toml"
        if pyproject.exists():
            m_py = re.search(r'(?m)^version\s*=\s*"([^"]+)"', pyproject.read_text(encoding="utf-8"))
            py_ver = m_py.group(1) if m_py else ""
            self.check(
                f"pyproject.toml version matches {cargo_ver}",
                py_ver == cargo_ver,
                f"got {py_ver!r}",
            )

        npm_pkg = REPO_ROOT / "npm" / "blip" / "package.json"
        if npm_pkg.exists():
            pkg = json.loads(npm_pkg.read_text(encoding="utf-8"))
            opt_deps = pkg.get("optionalDependencies") or {}
            bad_opts = {k: v for k, v in opt_deps.items() if v != cargo_ver}
            self.check(
                f"npm/blip/package.json version & optionalDependencies match {cargo_ver}",
                pkg.get("version") == cargo_ver and not bad_opts,
                f"version={pkg.get('version')!r}, mismatched optionalDeps={bad_opts}",
            )

        changelog = REPO_ROOT / "CHANGELOG.md"
        if changelog.exists():
            cl_text = changelog.read_text(encoding="utf-8")
            m_cl = re.search(r"(?m)^## \[v([^\]]+)\]", cl_text)
            cl_ver = m_cl.group(1) if m_cl else ""
            self.check(
                f"CHANGELOG.md top release heading matches v{cargo_ver}",
                cl_ver == cargo_ver,
                f"top heading is v{cl_ver!r}",
            )
            if m_cl:
                after_top = cl_text[m_cl.end() :]
                next_rel = re.search(r"(?m)^## \[", after_top)
                top_body = after_top[: next_rel.start()] if next_rel else after_top
                m_hi = re.search(
                    r"(?ims)^###\s+Highlights\s*$(.*?)(?=^###\s+|\Z)",
                    top_body,
                )
                hi_body = m_hi.group(1).strip() if m_hi else ""
                hi_bullets = [
                    ln for ln in hi_body.splitlines() if ln.strip().startswith("- ")
                ]
                has_raw_url = "http://" in hi_body or "https://" in hi_body
                self.check(
                    f"CHANGELOG.md v{cargo_ver} has friendly ### Highlights bullets (no raw URLs)",
                    bool(hi_bullets) and not has_raw_url,
                    f"bullets={len(hi_bullets)}, has_raw_url={has_raw_url}",
                )

        readme = REPO_ROOT / "README.md"
        if readme.exists():
            readme_text = readme.read_text(encoding="utf-8")
            sh_pins = re.findall(r"BLIP_VERSION=v([0-9]+\.[0-9]+\.[0-9]+)", readme_text)
            ps_pins = re.findall(r'\$env:BLIP_VERSION\s*=\s*"v([0-9]+\.[0-9]+\.[0-9]+)"', readme_text)
            json_vers = re.findall(r'"version":\s*"([0-9]+\.[0-9]+\.[0-9]+)"', readme_text)
            all_pins = sh_pins + ps_pins + json_vers
            mismatched = [v for v in all_pins if v != cargo_ver]
            self.check(
                f"README.md pinned install & JSON version examples match {cargo_ver}",
                bool(sh_pins) and bool(ps_pins) and bool(json_vers) and not mismatched,
                f"sh={sh_pins}, ps={ps_pins}, json={json_vers}",
            )

        constants_rs = REPO_ROOT / "src" / "constants.rs"
        methodology_md = REPO_ROOT / "docs" / "methodology.md"
        if constants_rs.exists() and methodology_md.exists():
            m_const = re.search(r'METHODOLOGY_VERSION:\s*&str\s*=\s*"([^"]+)"', constants_rs.read_text(encoding="utf-8"))
            m_doc = re.search(r"Current Methodology Version:\*\*\s*`([^`]+)`", methodology_md.read_text(encoding="utf-8"))
            const_meth = m_const.group(1) if m_const else ""
            doc_meth = m_doc.group(1) if m_doc else ""
            self.check(
                f"docs/methodology.md matches METHODOLOGY_VERSION ({const_meth})",
                bool(const_meth) and const_meth == doc_meth,
                f"constants.rs={const_meth!r}, docs/methodology.md={doc_meth!r}",
            )

        releases_json = REPO_ROOT / "benchmarks" / "public" / "releases.json"
        bench_html = REPO_ROOT / "docs" / "benchmarks" / "index.html"
        if releases_json.exists() and bench_html.exists():
            ledger = json.loads(releases_json.read_text(encoding="utf-8"))
            html_text = bench_html.read_text(encoding="utf-8")
            m_embed = re.search(r"(?m)^const LEDGER = (\{.*\});\s*$", html_text)
            embedded = json.loads(m_embed.group(1)) if m_embed else {}
            ledger_ids = [r.get("blip_version") for r in ledger.get("releases", [])]
            embed_ids = [r.get("blip_version") for r in embedded.get("releases", [])]
            self.check(
                f"docs/benchmarks/index.html is synced with benchmarks/public/releases.json ({ledger_ids})",
                embedded == ledger,
                f"ledger={ledger_ids}, html={embed_ids} (regenerate via stage3_field.generate_public_dashboard)",
            )

    def run_offline_suite(self) -> None:
        with tempfile.TemporaryDirectory(prefix="blip-verify-") as tmp:
            home = Path(tmp)
            print("=== 1. Version, Changelog & Offline Doctor ===")
            res = run_blip(self.blip_bin, ["--version"], home)
            self.check("--version exits 0", res.returncode == 0, res.stderr)
            installed_ver = res.stdout.strip().split()[-1] if res.stdout.strip() else ""
            self.check("--version prints semver", bool(installed_ver), res.stdout)
            self.check_version_and_doc_parity(installed_ver)

            cl_json = run_blip(self.blip_bin, ["--changelog", "--json"], home)
            self.check("--changelog --json exits 0", cl_json.returncode == 0, cl_json.stderr)
            cl_data = json.loads(cl_json.stdout)
            self.check(
                "--changelog --json embeds current_notes",
                bool(cl_data.get("current_notes")) and cl_data.get("version") == installed_ver,
                str(cl_data.keys()),
            )

            doc = run_blip(self.blip_bin, ["--doctor", "--offline", "--json"], home)
            self.check("--doctor --offline --json exits 0", doc.returncode == 0, doc.stderr)
            doc_data = json.loads(doc.stdout)
            self.check("--doctor reports ok=true", doc_data.get("ok") is True, doc.stdout)

            print("\n=== 2. Update Notification Across All 10 Install Channels ===")
            expected_snippets = {
                "standalone": "install.ps1" if os.name == "nt" else "install.sh",
                "homebrew": "brew upgrade blip-speedtest",
                "pipx": "pipx upgrade blip-speedtest",
                "uv": "uv tool upgrade blip-speedtest",
                "aur": "yay -Syu blip-speedtest-bin",
                "pip": "pip install --upgrade blip-speedtest",
                "npm": "npm install -g @picogeeks/blip-speedtest@latest",
                "scoop": "scoop update blip",
                "cargo": "cargo install blip-speedtest --force",
                "source": "git pull && cargo build --release",
            }
            for chan, snippet in expected_snippets.items():
                up = run_blip(
                    self.blip_bin,
                    ["--check-update", "--json"],
                    home,
                    extra_env={
                        "BLIP_UPDATE_FAKE_LATEST": "v99.0.0",
                        "BLIP_UPDATE_FAKE_CHANNEL": chan,
                        "BLIP_UPDATE_FAKE_NOTES": "### Added\n- Automated test release",
                    },
                )
                data = json.loads(up.stdout) if up.returncode == 0 else {}
                ok = (
                    up.returncode == 0
                    and data.get("update_available") is True
                    and data.get("channel") == chan
                    and snippet in str(data.get("upgrade_command", ""))
                    and "--user" not in str(data.get("upgrade_command", ""))
                    and "Automated test release" in str(data.get("release_notes", ""))
                    and str(data.get("url", "")).endswith("/tag/v99.0.0")
                )
                self.check(f"channel '{chan}' newer update JSON", ok, up.stdout or up.stderr)

            # Older tag than installed must NOT show the older tag's notes as current
            older = run_blip(
                self.blip_bin,
                ["--check-update", "--json"],
                home,
                extra_env={
                    "BLIP_UPDATE_FAKE_LATEST": "v0.1.0",
                    "BLIP_UPDATE_FAKE_CHANNEL": "homebrew",
                    "BLIP_UPDATE_FAKE_NOTES": "OLD_NOTES_SHOULD_NOT_SHOW",
                },
            )
            older_data = json.loads(older.stdout)
            self.check(
                "installed > latest uses embedded changelog instead of old notes",
                older.returncode == 0
                and older_data.get("update_available") is False
                and "OLD_NOTES_SHOULD_NOT_SHOW" not in str(older_data.get("release_notes", ""))
                and bool(older_data.get("release_notes")),
                older.stdout,
            )

            # Headless Linux --open must report opened=false instead of false positive
            if sys.platform.startswith("linux") and "WSL_DISTRO_NAME" not in os.environ:
                opened = run_blip(
                    self.blip_bin,
                    ["--check-update", "--open", "--json"],
                    home,
                    extra_env={"BLIP_UPDATE_FAKE_LATEST": "v99.0.0"},
                )
                opened_data = json.loads(opened.stdout)
                self.check(
                    "headless Linux --open reports opened=false (no DISPLAY/WAYLAND)",
                    opened.returncode == 0 and opened_data.get("opened") is False,
                    opened.stdout,
                )

            print("\n=== 3. Signed Verified Registry, Offline Fallback & Local Mock Server Switching ===")
            # 3.0 Offline with NO cache must fall back to Cloudflare-only (no hardcoded Hetzner list)
            ls_res = run_blip(self.blip_bin, ["--list-servers", "--offline", "--json"], home)
            self.check("--list-servers --offline --json exits 0", ls_res.returncode == 0, ls_res.stderr)
            ls_data = json.loads(ls_res.stdout)
            servers = ls_data.get("servers", [])
            ids = {s["id"] for s in servers}
            self.check(
                "uncached offline built-in list contains only cloudflare (no hardcoded Hetzner/ovh)",
                ids == {"cloudflare"},
                str(sorted(ids)),
            )

            # 3.1 Verify checked-in Ed25519 signed baseline & 2-strike hysteresis helper
            reg_json = REPO_ROOT / "docs" / "registry" / "servers.json"
            reg_sig = REPO_ROOT / "docs" / "registry" / "servers.json.sig"
            verify_cmd = subprocess.run(
                [sys.executable, str(REPO_ROOT / "scripts" / "check_server_registry.py"), "--verify", str(reg_json), "--sig", str(reg_sig)],
                capture_output=True,
                text=True,
                timeout=15,
            )
            self.check(
                "docs/registry/servers.json passes Ed25519 signature verification",
                verify_cmd.returncode == 0,
                verify_cmd.stderr or verify_cmd.stdout,
            )
            # Test 2-strike failure hysteresis offline
            import importlib.util
            spec = importlib.util.spec_from_file_location("check_server_registry", REPO_ROOT / "scripts" / "check_server_registry.py")
            reg_mod = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(reg_mod)
            sample_sources = [
                {"id": "ok-1", "name": "OK", "country": "DE", "continent": "EU", "location": "DE", "provider": "http", "host": "ok.example", "ping_url": "https://ok.example/", "down_url": "https://ok.example/1G.bin", "up_url": "", "capacity": "10G"},
                {"id": "flake-1", "name": "Flake", "country": "DE", "continent": "EU", "location": "DE", "provider": "http", "host": "f.example", "ping_url": "https://f.example/", "down_url": "https://f.example/1G.bin", "up_url": "", "capacity": "10G"},
                {"id": "dead-2", "name": "Dead", "country": "DE", "continent": "EU", "location": "DE", "provider": "http", "host": "d.example", "ping_url": "https://d.example/", "down_url": "https://d.example/1G.bin", "up_url": "", "capacity": "10G"},
            ]
            probes = {
                "ok-1": (True, 10.0, None),
                "flake-1": (False, None, "timeout"),
                "dead-2": (False, None, "timeout"),
            }
            act, drp = reg_mod.apply_hysteresis(sample_sources, probes, {"flake-1": 0, "dead-2": 1}, max_strikes=2)
            self.check(
                "2-strike hysteresis keeps 1st-failure node (degraded) and drops 2nd-failure node",
                [s["id"] for s in act] == ["ok-1", "flake-1"]
                and act[1]["strikes"] == 1
                and [d["id"] for d in drp] == ["dead-2"],
                f"active={[s['id'] for s in act]} dropped={drp}",
            )

            # Seed signed registry cache in isolated HOME and verify blip loads all verified nodes offline
            blip_home = home / ".blip"
            blip_home.mkdir(parents=True, exist_ok=True)
            shutil.copy2(reg_json, blip_home / "verified_servers.json")
            shutil.copy2(reg_sig, blip_home / "verified_servers.json.sig")
            ls_signed = run_blip(self.blip_bin, ["--list-servers", "--offline", "--trusted-only", "--json"], home)
            signed_servers = json.loads(ls_signed.stdout).get("servers", [])
            signed_ids = {s["id"] for s in signed_servers}
            hetzners = [s for s in signed_servers if s["id"].startswith("hetzner-")]
            self.check(
                "signed verified registry loads >=30 nodes (cloudflare + 6 hetzner + global 10G/25G, no ovh-rbx)",
                ls_signed.returncode == 0
                and len(signed_servers) >= 30
                and "cloudflare" in signed_ids
                and "init7-zrh" in signed_ids
                and "vultr-bom" in signed_ids
                and "ovh-rbx" not in signed_ids
                and len(hetzners) == 6,
                f"count={len(signed_servers)}",
            )
            self.check(
                "Hetzner nodes in signed registry use root / ping, /1GB.bin down, 10G capacity & cloudflare upload",
                all(
                    s["ping_url"].endswith("/")
                    and s["down_url"].endswith("/1GB.bin")
                    and s["up_url"] == "https://speed.cloudflare.com/__up"
                    and s.get("capacity") == "10G"
                    for s in hetzners
                ),
                json.dumps(hetzners[:1]),
            )

            # Start local mock server implementing LibreSpeed + StaticHttp
            srv = ThreadingHTTPServer(("127.0.0.1", 0), MockSpeedHandler)
            port = srv.server_address[1]
            t = threading.Thread(target=srv.serve_forever, daemon=True)
            t.start()
            try:
                # 3a. Custom LibreSpeed URL (--json mode)
                ls_url = f"http://127.0.0.1:{port}/"
                db_path = home / "test-history.db"
                run_ls = run_blip(
                    self.blip_bin,
                    [
                        "--cli",
                        "--server",
                        ls_url,
                        "--duration",
                        "2",
                        "--max-bytes",
                        "10",
                        "--db",
                        str(db_path),
                        "--json",
                    ],
                    home,
                )
                self.check("mock LibreSpeed CLI --json run exits 0", run_ls.returncode == 0, run_ls.stderr)
                ls_out = json.loads(run_ls.stdout)
                self.check(
                    "mock LibreSpeed measures ping, download, upload & Plaintext",
                    ls_out.get("ok") is True
                    and ls_out.get("ping_ms", 0) > 0
                    and ls_out.get("download_mbps", 0) > 0
                    and ls_out.get("upload_mbps", 0) > 0
                    and "Plaintext" in str(ls_out.get("profile", {}).get("protocol", "")),
                    run_ls.stdout,
                )

                # 3b. Pretty --cli mode prints passive update hint on stderr with BLIP_UPDATE_FAKE_LATEST
                run_pretty = run_blip(
                    self.blip_bin,
                    [
                        "--cli",
                        "--server",
                        ls_url,
                        "--duration",
                        "2",
                        "--max-bytes",
                        "10",
                        "--no-save",
                        "--no-color",
                    ],
                    home,
                    extra_env={"BLIP_UPDATE_FAKE_LATEST": "v99.0.0"},
                )
                self.check(
                    "pretty --cli prints Plaintext protocol & passive update hint on stderr",
                    run_pretty.returncode == 0
                    and "Plaintext" in run_pretty.stdout
                    and "v99.0.0" in run_pretty.stderr,
                    f"rc={run_pretty.returncode} stderr={run_pretty.stderr!r}",
                )

                run_quiet = run_blip(
                    self.blip_bin,
                    [
                        "--cli",
                        "--server",
                        ls_url,
                        "--duration",
                        "2",
                        "--max-bytes",
                        "10",
                        "--no-save",
                        "--no-color",
                        "--no-update-check",
                    ],
                    home,
                    extra_env={"BLIP_UPDATE_FAKE_LATEST": "v99.0.0"},
                )
                self.check(
                    "--no-update-check suppresses passive update hint on stderr",
                    run_quiet.returncode == 0 and "v99.0.0" not in run_quiet.stderr,
                    f"rc={run_quiet.returncode} stderr={run_quiet.stderr!r}",
                )

                # 3c. Custom StaticHttp server via BLIP_CONFIG with 6 streams (verifies no Range 416)
                cfg_path = home / "config.json"
                cfg_path.write_text(
                    json.dumps(
                        {
                            "servers": [
                                {
                                    "id": "mock-static",
                                    "name": "Mock Static 6-Stream",
                                    "country": "DE",
                                    "type": "http",
                                    "ping_url": f"http://127.0.0.1:{port}/",
                                    "down_url": f"http://127.0.0.1:{port}/1GB.bin",
                                    "up_url": f"http://127.0.0.1:{port}/up",
                                }
                            ]
                        }
                    )
                )
                run_st = run_blip(
                    self.blip_bin,
                    [
                        "--cli",
                        "--server",
                        "mock-static",
                        "--duration",
                        "2",
                        "--streams",
                        "6",
                        "--max-bytes",
                        "10",
                        "--db",
                        str(db_path),
                        "--json",
                    ],
                    home,
                    extra_env={"BLIP_CONFIG": str(cfg_path)},
                )
                self.check("mock StaticHttp 6-stream CLI run exits 0", run_st.returncode == 0, run_st.stderr)
                st_out = json.loads(run_st.stdout)
                self.check(
                    "mock StaticHttp 6-stream succeeds with 6 streams and positive throughput",
                    st_out.get("ok") is True
                    and st_out.get("down_streams") == 6
                    and st_out.get("download_mbps", 0) > 0
                    and st_out.get("upload_mbps", 0) > 0,
                    run_st.stdout,
                )

                # Verify history persistence & --history --server filter
                hist = run_blip(
                    self.blip_bin,
                    ["--history", "10", "--server", "mock-static", "--db", str(db_path), "--json"],
                    home,
                )
                hist_data = json.loads(hist.stdout)
                self.check(
                    "--history --server filters saved custom server run",
                    hist.returncode == 0
                    and hist_data.get("shown_runs") == 1
                    and hist_data["runs"][0]["server"] == "mock-static",
                    hist.stdout,
                )
            finally:
                srv.shutdown()
                srv.server_close()

        if os.name != "nt":
            self.run_installer_suite()
            self.run_packaging_suite()

    def run_installer_suite(self) -> None:
        install_sh = REPO_ROOT / "install.sh"
        if not install_sh.exists():
            return
        print("\n=== 4. Standalone Installer Lifecycle, Multi-Shell PATH & Security (install.sh) ===")
        with tempfile.TemporaryDirectory(prefix="blip-installer-verify-") as tmp:
            root = Path(tmp)
            dist_dir = root / "dist"
            mock_bin = root / "mock-bin"
            dist_dir.mkdir()
            mock_bin.mkdir()

            bin_bytes = self.blip_bin.read_bytes()
            digest = hashlib.sha256(bin_bytes).hexdigest()
            sums_lines = []
            for asset in (
                "blip-linux-x86_64",
                "blip-linux-aarch64",
                "blip-macos-arm64",
                "blip-macos-x86_64",
            ):
                (dist_dir / asset).write_bytes(bin_bytes)
                # Use binary-mode '*' prefix on half the entries to verify '*' normalization.
                prefix = "*" if "x86_64" in asset else ""
                sums_lines.append(f"{digest}  {prefix}{asset}")
            (dist_dir / "SHA256SUMS").write_text("\n".join(sums_lines) + "\n")

            # Offline mock curl enforcing that install.sh passes --proto =https and --tlsv1.2.
            mock_curl = mock_bin / "curl"
            mock_curl.write_text(
                "#!/usr/bin/env bash\n"
                "set -euo pipefail\n"
                'has_proto=0; has_tls=0; out=""; url=""\n'
                'while [ "$#" -gt 0 ]; do\n'
                '  case "$1" in\n'
                '    --proto) [ "${2:-}" = "=https" ] && has_proto=1; shift 2 ;;\n'
                '    --tlsv1.2) has_tls=1; shift ;;\n'
                '    -o) out="$2"; shift 2 ;;\n'
                '    --connect-timeout|--retry|--retry-delay) shift 2 ;;\n'
                '    -*) shift ;;\n'
                '    *) url="$1"; shift ;;\n'
                '  esac\n'
                'done\n'
                '[ "$has_proto" -eq 1 ] && [ "$has_tls" -eq 1 ] || exit 91\n'
                'name="${url##*/}"\n'
                f'cp "{dist_dir}/$name" "$out"\n'
            )
            mock_curl.chmod(mock_curl.stat().st_mode | stat.S_IEXEC)

            # Base system PATH that intentionally omits ~/.local/bin (reproduces EndeavourOS/Arch Issue #33).
            sys_dirs = [
                p
                for p in os.environ.get("PATH", "/usr/bin:/bin").split(":")
                if p and ".local/bin" not in p and ".cargo/bin" not in p
            ]
            clean_sys_path = ":".join([str(mock_bin), *sys_dirs])

            # --- 4a. EndeavourOS/Arch reproduction: Fish + Bash + symlinked Zsh + existing ~/.blip data ---
            home1 = root / "home-endeavour"
            home1.mkdir()
            # Existing ~/.bashrc WITHOUT trailing newline (verifies missing-newline guard)
            (home1 / ".bashrc").write_bytes(b"alias ll='ls -la'")
            (home1 / ".profile").write_text("# user profile\n")
            # Symlinked ~/.zshrc -> ~/dotfiles/zshrc (verifies dotfile symlink preservation)
            (home1 / "dotfiles").mkdir()
            (home1 / "dotfiles" / "zshrc").write_text("# user zshrc\n")
            (home1 / ".zshrc").symlink_to(home1 / "dotfiles" / "zshrc")
            (home1 / ".config" / "fish").mkdir(parents=True)
            # Existing ~/.blip user DB & config.json (must stay 100% untouched across install/upgrade/uninstall)
            (home1 / ".blip").mkdir()
            sentinel_db = b"SQLite-user-history-sentinel"
            sentinel_cfg = '{"theme": "nord"}\n'
            (home1 / ".blip" / "history.db").write_bytes(sentinel_db)
            (home1 / ".blip" / "config.json").write_text(sentinel_cfg)

            env1 = os.environ.copy()
            env1.update(
                {
                    "HOME": str(home1),
                    "PATH": clean_sys_path,
                    "SHELL": "/usr/bin/fish",
                    "NO_COLOR": "1",
                }
            )
            for k in ("BLIP_INSTALL_DIR", "BLIP_NO_MODIFY_PATH", "BLIP_NO_DESKTOP", "XDG_BIN_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "ZDOTDIR"):
                env1.pop(k, None)

            inst1 = subprocess.run(
                ["bash", str(install_sh)],
                env=env1,
                capture_output=True,
                text=True,
                timeout=30,
            )
            self.check("install.sh succeeds in isolated Fish+Bash HOME", inst1.returncode == 0, inst1.stderr or inst1.stdout)
            installed_bin = home1 / ".local" / "bin" / "blip"
            fish_conf = home1 / ".config" / "fish" / "conf.d" / "blip.fish"
            bash_comp = home1 / ".local" / "share" / "bash-completion" / "completions" / "blip"
            zsh_comp = home1 / ".local" / "share" / "zsh" / "site-functions" / "_blip"
            fish_comp = home1 / ".config" / "fish" / "completions" / "blip.fish"
            self.check(
                "installs binary, man page, shell completions, Fish conf.d, Bash/Zsh/POSIX blocks, and bottom Fish reload hint",
                installed_bin.is_file()
                and (home1 / ".local" / "share" / "man" / "man1" / "blip.1").is_file()
                and bash_comp.is_file()
                and zsh_comp.is_file()
                and fish_comp.is_file()
                and fish_conf.is_file()
                and "# >>> blip initialize >>>" in (home1 / ".bashrc").read_text()
                and "# >>> blip initialize >>>" in (home1 / ".profile").read_text()
                and "alias ll='ls -la'\n" in (home1 / ".bashrc").read_text()
                and (home1 / ".zshrc").is_symlink()
                and "# >>> blip initialize >>>" in (home1 / "dotfiles" / "zshrc").read_text()
                and "source ~/.config/fish/conf.d/blip.fish" in inst1.stdout,
                inst1.stdout,
            )
            if sys.platform.startswith("linux"):
                desktop_file = home1 / ".local" / "share" / "applications" / "blip.desktop"
                self.check(
                    "Linux .desktop launcher points to installed ~/.local/bin/blip",
                    desktop_file.is_file() and str(installed_bin) in desktop_file.read_text(),
                    desktop_file.read_text() if desktop_file.is_file() else "missing",
                )

            # Verify Update modal/CLI channel detection on installed ~/.local/bin/blip
            up_chk = run_blip(
                installed_bin,
                ["--check-update", "--json"],
                home1,
                extra_env={"BLIP_UPDATE_FAKE_LATEST": "v99.0.0"},
            )
            up_json = json.loads(up_chk.stdout) if up_chk.returncode == 0 else {}
            self.check(
                "installed ~/.local/bin/blip detects 'standalone' channel & install.sh upgrade command",
                up_chk.returncode == 0
                and up_json.get("channel") == "standalone"
                and "install.sh" in str(up_json.get("upgrade_command", "")),
                up_chk.stdout or up_chk.stderr,
            )

            # Execute REAL shells (bash, sh/dash, zsh, fish) to prove `blip` resolves on PATH and doesn't duplicate
            shell_env = {"HOME": str(home1), "PATH": "/usr/bin:/bin"}
            sh_bin = shutil.which("dash") or shutil.which("sh") or "sh"
            sh_probe = subprocess.run(
                [
                    sh_bin,
                    "-c",
                    '. "$HOME/.profile" && . "$HOME/.profile" && command -v blip && blip --version',
                ],
                env=shell_env,
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.check(
                f"real POSIX sh ({Path(sh_bin).name}) resolves `blip` via .profile",
                sh_probe.returncode == 0 and str(installed_bin) in sh_probe.stdout,
                sh_probe.stdout or sh_probe.stderr,
            )

            bash_probe = subprocess.run(
                [
                    "bash",
                    "-c",
                    'source "$HOME/.bashrc" && source "$HOME/.bashrc" && command -v blip && blip --version && printf "COUNT=%s\\n" "$(tr ":" "\\n" <<< "$PATH" | grep -Fc "$HOME/.local/bin")"',
                ],
                env=shell_env,
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.check(
                "real Bash resolves `blip` via .bashrc with zero duplicate PATH entries",
                bash_probe.returncode == 0
                and str(installed_bin) in bash_probe.stdout
                and "COUNT=1" in bash_probe.stdout,
                bash_probe.stdout or bash_probe.stderr,
            )

            if shutil.which("zsh"):
                zsh_probe = subprocess.run(
                    [
                        "zsh",
                        "-c",
                        'source "$HOME/.zshrc" && source "$HOME/.zshrc" && command -v blip && blip --version',
                    ],
                    env=shell_env,
                    capture_output=True,
                    text=True,
                    timeout=10,
                )
                self.check(
                    "real Zsh resolves `blip` via symlinked .zshrc",
                    zsh_probe.returncode == 0 and str(installed_bin) in zsh_probe.stdout,
                    zsh_probe.stdout or zsh_probe.stderr,
                )

            if shutil.which("fish"):
                fish_auto = subprocess.run(
                    ["fish", "-c", "command -v blip; and blip --version"],
                    env=shell_env,
                    capture_output=True,
                    text=True,
                    timeout=10,
                )
                fish_source = subprocess.run(
                    [
                        "fish",
                        "-c",
                        'source "$HOME/.config/fish/conf.d/blip.fish"; and command -v blip; and blip --version',
                    ],
                    env=shell_env,
                    capture_output=True,
                    text=True,
                    timeout=10,
                )
                self.check(
                    "real Fish auto-loads conf.d/blip.fish on startup AND manual source exits 0",
                    fish_auto.returncode == 0
                    and str(installed_bin) in fish_auto.stdout
                    and fish_source.returncode == 0
                    and str(installed_bin) in fish_source.stdout,
                    fish_auto.stderr or fish_source.stderr or fish_source.stdout,
                )

            # --- 4b. Upgrade idempotency (re-running install.sh never duplicates blocks or touches ~/.blip) ---
            inst2 = subprocess.run(
                ["bash", str(install_sh)],
                env=env1,
                capture_output=True,
                text=True,
                timeout=30,
            )
            self.check(
                "re-running install.sh is idempotent (single marker block, ~/.blip untouched)",
                inst2.returncode == 0
                and (home1 / ".bashrc").read_text().count("# >>> blip initialize >>>") == 1
                and (home1 / ".profile").read_text().count("# >>> blip initialize >>>") == 1
                and (home1 / "dotfiles" / "zshrc").read_text().count("# >>> blip initialize >>>") == 1
                and (home1 / ".blip" / "history.db").read_bytes() == sentinel_db
                and (home1 / ".blip" / "config.json").read_text() == sentinel_cfg,
                inst2.stdout or inst2.stderr,
            )

            # --- 4c. Clean --uninstall preserves user lines, symlinks, and ~/.blip data ---
            uninst = subprocess.run(
                ["bash", str(install_sh), "--uninstall"],
                env=env1,
                capture_output=True,
                text=True,
                timeout=15,
            )
            self.check(
                "--uninstall removes binary, shell completions, Fish conf.d, and PATH blocks while preserving symlink & ~/.blip",
                uninst.returncode == 0
                and not installed_bin.exists()
                and not bash_comp.exists()
                and not zsh_comp.exists()
                and not fish_comp.exists()
                and not fish_conf.exists()
                and (home1 / ".bashrc").read_text() == "alias ll='ls -la'\n"
                and (home1 / ".profile").read_text() == "# user profile\n"
                and (home1 / ".zshrc").is_symlink()
                and (home1 / "dotfiles" / "zshrc").read_text() == "# user zshrc\n"
                and (home1 / ".blip" / "history.db").read_bytes() == sentinel_db
                and (home1 / ".blip" / "config.json").read_text() == sentinel_cfg,
                uninst.stdout or uninst.stderr,
            )

            # --- 4d. Existing user with ~/.local/bin ALREADY on PATH: zero POSIX dotfile edits ---
            home2 = root / "home-already-on-path"
            home2.mkdir()
            (home2 / ".bashrc").write_text("# clean bashrc\n")
            env2 = dict(env1)
            env2["HOME"] = str(home2)
            env2["SHELL"] = "/bin/bash"
            env2["PATH"] = f"{home2 / '.local' / 'bin'}/:{clean_sys_path}"
            inst_already = subprocess.run(
                ["bash", str(install_sh), "--no-desktop"],
                env=env2,
                capture_output=True,
                text=True,
                timeout=30,
            )
            self.check(
                "skips modifying .bashrc when ~/.local/bin is already on PATH (even with trailing slash)",
                inst_already.returncode == 0
                and (home2 / ".bashrc").read_text() == "# clean bashrc\n"
                and "Next step" not in inst_already.stdout,
                inst_already.stdout or inst_already.stderr,
            )

            # --- 4e. Security: dotfile injection resistance on BLIP_INSTALL_DIR with spaces, quotes & $() ---
            home3 = root / "home-sec"
            home3.mkdir()
            (home3 / ".bashrc").write_text("# sec bashrc\n")
            pwn_file = root / "pwned_marker"
            weird_dir = home3 / f"my 'custom' $({shutil.which('touch') or 'touch'} {pwn_file}) bin"
            env3 = dict(env1)
            env3["HOME"] = str(home3)
            env3["SHELL"] = "/bin/bash"
            env3["BLIP_INSTALL_DIR"] = str(weird_dir)
            inst_sec = subprocess.run(
                ["bash", str(install_sh), "--no-desktop"],
                env=env3,
                capture_output=True,
                text=True,
                timeout=30,
            )
            sec_bash = subprocess.run(
                ["bash", "-c", 'source "$HOME/.bashrc" && command -v blip'],
                env={"HOME": str(home3), "PATH": "/usr/bin:/bin"},
                capture_output=True,
                text=True,
                timeout=10,
            )
            sec_fish_ok = True
            if shutil.which("fish") and (home3 / ".config" / "fish" / "conf.d" / "blip.fish").is_file():
                sec_fish = subprocess.run(
                    ["fish", "-c", 'source "$HOME/.config/fish/conf.d/blip.fish"; and command -v blip'],
                    env={"HOME": str(home3), "PATH": "/usr/bin:/bin"},
                    capture_output=True,
                    text=True,
                    timeout=10,
                )
                sec_fish_ok = sec_fish.returncode == 0 and str(weird_dir / "blip") in sec_fish.stdout
            self.check(
                "single-quoted PATH blocks prevent command injection on spaces, quotes, and $()",
                inst_sec.returncode == 0
                and sec_bash.returncode == 0
                and str(weird_dir / "blip") in sec_bash.stdout
                and sec_fish_ok
                and not pwn_file.exists(),
                sec_bash.stdout or sec_bash.stderr or inst_sec.stderr,
            )

            # --- 4f. Security: --no-modify-path, tampered SHA256SUMS, and invalid BLIP_VERSION / BLIP_REPO ---
            home4 = root / "home-nomod"
            home4.mkdir()
            (home4 / ".bashrc").write_text("# untouched\n")
            env4 = dict(env1)
            env4["HOME"] = str(home4)
            env4["SHELL"] = "/bin/bash"
            inst_nomod = subprocess.run(
                ["bash", str(install_sh), "--no-desktop", "--no-modify-path"],
                env=env4,
                capture_output=True,
                text=True,
                timeout=30,
            )
            self.check(
                "--no-modify-path leaves dotfiles untouched",
                inst_nomod.returncode == 0
                and (home4 / ".bashrc").read_text() == "# untouched\n"
                and not (home4 / ".config" / "fish" / "conf.d" / "blip.fish").exists(),
                inst_nomod.stdout or inst_nomod.stderr,
            )

            env_bad_ver = dict(env4)
            env_bad_ver["BLIP_VERSION"] = "v1.0/../../evil"
            bad_ver = subprocess.run(["bash", str(install_sh), "--dry-run"], env=env_bad_ver, capture_output=True, text=True)
            env_bad_repo = dict(env4)
            env_bad_repo["BLIP_REPO"] = "evil/repo;id"
            bad_repo = subprocess.run(["bash", str(install_sh), "--dry-run"], env=env_bad_repo, capture_output=True, text=True)
            self.check(
                "rejects path-traversal BLIP_VERSION and metacharacter BLIP_REPO",
                bad_ver.returncode != 0 and bad_repo.returncode != 0,
                f"ver_rc={bad_ver.returncode} repo_rc={bad_repo.returncode}",
            )

            # Tamper SHA256SUMS and confirm installer refuses to install, then restore valid SHA256SUMS
            valid_sums = (dist_dir / "SHA256SUMS").read_text()
            (dist_dir / "SHA256SUMS").write_text("0" * 64 + "  blip-linux-x86_64\n" + "0" * 64 + "  blip-macos-arm64\n")
            home5 = root / "home-badsum"
            home5.mkdir()
            env5 = dict(env4)
            env5["HOME"] = str(home5)
            bad_sum = subprocess.run(["bash", str(install_sh), "--no-desktop"], env=env5, capture_output=True, text=True)
            self.check(
                "aborts on SHA-256 checksum mismatch without installing binary",
                bad_sum.returncode != 0 and not (home5 / ".local" / "bin" / "blip").exists(),
                bad_sum.stderr or bad_sum.stdout,
            )
            (dist_dir / "SHA256SUMS").write_text(valid_sums)

            # --- 4g. Kitty/Konsole $PPID detection: SHELL=/bin/bash in /etc/passwd while piped inside Fish & Zsh ---
            if shutil.which("fish"):
                home_ppid_fish = root / "home-ppid-fish"
                home_ppid_fish.mkdir()
                (home_ppid_fish / ".bashrc").write_text("# bashrc\n")
                env_pf = dict(env4)
                env_pf["HOME"] = str(home_ppid_fish)
                env_pf["SHELL"] = "/bin/bash"
                pf_res = subprocess.run(
                    ["fish", "-c", f"cat {install_sh} | bash -s -- --no-desktop"],
                    env=env_pf,
                    capture_output=True,
                    text=True,
                    timeout=30,
                )
                self.check(
                    "detects parent Fish via $PPID even when SHELL=/bin/bash (configures both & shows Fish reload hint)",
                    pf_res.returncode == 0
                    and "# >>> blip initialize >>>" in (home_ppid_fish / ".bashrc").read_text()
                    and (home_ppid_fish / ".config" / "fish" / "conf.d" / "blip.fish").is_file()
                    and "source ~/.config/fish/conf.d/blip.fish" in pf_res.stdout,
                    pf_res.stdout or pf_res.stderr,
                )

            if shutil.which("zsh"):
                home_ppid_zsh = root / "home-ppid-zsh"
                home_ppid_zsh.mkdir()
                (home_ppid_zsh / ".bashrc").write_text("# bashrc\n")
                env_pz = dict(env4)
                env_pz["HOME"] = str(home_ppid_zsh)
                env_pz["SHELL"] = "/bin/bash"
                pz_res = subprocess.run(
                    ["zsh", "-c", f"cat {install_sh} | bash -s -- --no-desktop"],
                    env=env_pz,
                    capture_output=True,
                    text=True,
                    timeout=30,
                )
                self.check(
                    "detects parent Zsh via $PPID even when SHELL=/bin/bash and no prior .zshrc existed",
                    pz_res.returncode == 0
                    and "# >>> blip initialize >>>" in (home_ppid_zsh / ".bashrc").read_text()
                    and (home_ppid_zsh / ".zshrc").is_file()
                    and "# >>> blip initialize >>>" in (home_ppid_zsh / ".zshrc").read_text()
                    and "source ~/.zshrc" in pz_res.stdout,
                    pz_res.stdout or pz_res.stderr,
                )

            # --- 4h. Atomic in-use upgrade while blip itself is actively running (ETXTBSY / Mach-O lock test) ---
            import socket

            hold_sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            hold_sock.bind(("127.0.0.1", 0))
            hold_sock.listen(8)
            hold_port = hold_sock.getsockname()[1]
            accepted_conns: list[socket.socket] = []
            stop_hold = threading.Event()

            def _hold_accept_loop() -> None:
                hold_sock.settimeout(0.2)
                while not stop_hold.is_set():
                    try:
                        conn, _ = hold_sock.accept()
                        accepted_conns.append(conn)
                    except OSError:
                        pass

            hold_thread = threading.Thread(target=_hold_accept_loop, daemon=True)
            hold_thread.start()

            home_inuse = root / "home-inuse"
            (home_inuse / ".local" / "bin").mkdir(parents=True)
            target_inuse = home_inuse / ".local" / "bin" / "blip"
            target_inuse.write_bytes(bin_bytes)
            target_inuse.chmod(0o755)
            env_inuse = dict(env4)
            env_inuse["HOME"] = str(home_inuse)
            env_inuse["BLIP_NO_UPDATE_CHECK"] = "1"
            running_proc = subprocess.Popen(
                [
                    str(target_inuse),
                    "--cli",
                    "--server",
                    f"http://127.0.0.1:{hold_port}/",
                    "--duration",
                    "10",
                    "--no-save",
                    "--json",
                ],
                env=env_inuse,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            try:
                inuse_res = subprocess.run(
                    ["bash", str(install_sh), "--no-desktop", "--no-modify-path"],
                    env=env_inuse,
                    capture_output=True,
                    text=True,
                    timeout=30,
                )
                ver_after = subprocess.run(
                    [str(target_inuse), "--version"],
                    capture_output=True,
                    text=True,
                    timeout=10,
                )
                self.check(
                    "atomic upgrade succeeds while blip binary is actively running (zero ETXTBSY)",
                    inuse_res.returncode == 0
                    and running_proc.poll() is None
                    and ver_after.returncode == 0
                    and "blip" in ver_after.stdout,
                    inuse_res.stderr or ver_after.stderr,
                )
            finally:
                stop_hold.set()
                running_proc.kill()
                running_proc.wait(timeout=5)
                for c in accepted_conns:
                    try:
                        c.close()
                    except OSError:
                        pass
                hold_sock.close()

            # --- 4i. wget fallbacks (GNU wget with >128KB --help under pipefail, and BusyBox wget exiting 1 on --help) ---
            for mode in ("gnu", "busybox"):
                wget_dir = root / f"wget-{mode}-bin"
                wget_dir.mkdir()
                # Populate essential POSIX utilities WITHOUT curl so install.sh exercises fetch() via wget.
                for tool in (
                    "awk", "bash", "basename", "cat", "chmod", "cmp", "codesign", "cp", "dirname",
                    "env", "grep", "head", "install", "mkdir", "mktemp", "mv", "openssl", "perl",
                    "ps", "rm", "sha256sum", "shasum", "sysctl", "tail", "tr", "uname", "wc",
                    "xattr", "yes",
                ):
                    real_tool = shutil.which(tool)
                    if real_tool:
                        (wget_dir / tool).symlink_to(real_tool)
                mock_wget = wget_dir / "wget"
                if mode == "gnu":
                    mock_wget.write_text(
                        "#!/usr/bin/env bash\n"
                        'if [ "${1:-}" = "--help" ]; then\n'
                        '  echo "GNU Wget --https-only supported"\n'
                        '  yes "padding line for 128KB SIGPIPE stress test" | head -n 4000\n'
                        "  exit 0\n"
                        "fi\n"
                        'has_https=0; out=""; url=""\n'
                        'while [ "$#" -gt 0 ]; do\n'
                        '  case "$1" in\n'
                        '    --https-only) has_https=1; shift ;;\n'
                        '    -O) out="$2"; shift 2 ;;\n'
                        '    --timeout=*|--tries=*|-q) shift ;;\n'
                        '    *) url="$1"; shift ;;\n'
                        "  esac\n"
                        "done\n"
                        '[ "$has_https" -eq 1 ] || exit 92\n'
                        'name="${url##*/}"\n'
                        f'cp "{dist_dir}/$name" "$out"\n'
                    )
                else:
                    mock_wget.write_text(
                        "#!/usr/bin/env bash\n"
                        'if [ "${1:-}" = "--help" ]; then\n'
                        '  echo "BusyBox multi-call binary" >&2\n'
                        "  exit 1\n"
                        "fi\n"
                        'out=""; url=""\n'
                        'while [ "$#" -gt 0 ]; do\n'
                        '  case "$1" in\n'
                        '    --https-only) exit 93 ;;\n'
                        '    -O) out="$2"; shift 2 ;;\n'
                        '    -T) shift 2 ;;\n'
                        '    -q) shift ;;\n'
                        '    *) url="$1"; shift ;;\n'
                        "  esac\n"
                        "done\n"
                        'name="${url##*/}"\n'
                        f'cp "{dist_dir}/$name" "$out"\n'
                    )
                mock_wget.chmod(0o755)
                home_w = root / f"home-wget-{mode}"
                home_w.mkdir()
                env_w = {
                    "HOME": str(home_w),
                    "PATH": str(wget_dir),
                    "SHELL": "",
                    "NO_COLOR": "1",
                }
                w_res = subprocess.run(
                    ["bash", str(install_sh), "--no-desktop"],
                    env=env_w,
                    capture_output=True,
                    text=True,
                    timeout=30,
                )
                self.check(
                    f"wget ({mode}) fallback & minimal empty-SHELL container creates .profile and installs cleanly",
                    w_res.returncode == 0
                    and (home_w / ".local" / "bin" / "blip").is_file()
                    and (home_w / ".profile").is_file()
                    and "# >>> blip initialize >>>" in (home_w / ".profile").read_text(),
                    w_res.stderr or w_res.stdout,
                )

            # --- 4j. Shadowed binary detection, ~/ tilde BLIP_INSTALL_DIR migration, and read-only NixOS dotfile ---
            home_misc = root / "home-misc"
            shadow_dir = root / "shadow-bin"
            home_misc.mkdir()
            shadow_dir.mkdir()
            (home_misc / ".bashrc").write_text("# misc bashrc\n")
            fake_shadow = shadow_dir / "blip"
            fake_shadow.write_text("#!/bin/sh\necho blip 0.1.0\n")
            fake_shadow.chmod(0o755)

            env_misc = dict(env4)
            env_misc["HOME"] = str(home_misc)
            env_misc["PATH"] = f"{shadow_dir}:{clean_sys_path}"
            res_misc1 = subprocess.run(
                ["bash", str(install_sh), "--no-desktop"],
                env=env_misc,
                capture_output=True,
                text=True,
                timeout=30,
            )
            # Re-install with literal "~/custom-bin/" (tilde + trailing slash) to verify block migration
            env_misc2 = dict(env_misc)
            env_misc2["BLIP_INSTALL_DIR"] = "~/custom-bin/"
            res_misc2 = subprocess.run(
                ["bash", str(install_sh), "--no-desktop"],
                env=env_misc2,
                capture_output=True,
                text=True,
                timeout=30,
            )
            bashrc_misc = (home_misc / ".bashrc").read_text()
            self.check(
                "warns on shadowed binary and migrates PATH block cleanly when BLIP_INSTALL_DIR changes (~/custom-bin/)",
                res_misc1.returncode == 0
                and "Shadowed" in res_misc1.stdout
                and str(fake_shadow) in res_misc1.stdout
                and res_misc2.returncode == 0
                and (home_misc / "custom-bin" / "blip").is_file()
                and bashrc_misc.count("# >>> blip initialize >>>") == 1
                and f"'{home_misc / 'custom-bin'}'" in bashrc_misc
                and ".local/bin" not in bashrc_misc,
                res_misc2.stdout or res_misc2.stderr,
            )

            # Read-only dotfile (e.g. NixOS Home Manager symlink) must degrade gracefully without failing install
            if hasattr(os, "geteuid") and os.geteuid() != 0:
                home_ro = root / "home-readonly"
                home_ro.mkdir()
                ro_rc = home_ro / ".bashrc"
                ro_rc.write_text("# nix-managed read-only bashrc\n")
                ro_rc.chmod(0o444)
                try:
                    env_ro = dict(env4)
                    env_ro["HOME"] = str(home_ro)
                    env_ro["PATH"] = str(root / "wget-gnu-bin")  # no fish in PATH so .bashrc is sole target
                    env_ro["SHELL"] = "/bin/bash"
                    res_ro = subprocess.run(
                        ["bash", str(install_sh), "--no-desktop"],
                        env=env_ro,
                        capture_output=True,
                        text=True,
                        timeout=30,
                    )
                    self.check(
                        "read-only .bashrc (NixOS/Home Manager) fails soft without aborting binary install",
                        res_ro.returncode == 0
                        and (home_ro / ".local" / "bin" / "blip").is_file()
                        and ro_rc.read_text() == "# nix-managed read-only bashrc\n",
                        res_ro.stdout or res_ro.stderr,
                    )
                finally:
                    ro_rc.chmod(0o644)

            # --- 4k. macOS (Darwin) simulation: Rosetta arm64 preference, codesign, fresh Mac Zsh & Mac Bash ---
            mac_bin = root / "macos-mock-bin"
            mac_bin.mkdir()
            (mac_bin / "uname").write_text(
                '#!/bin/sh\nif [ "${1:-}" = "-s" ]; then echo Darwin; else echo x86_64; fi\n'
            )
            (mac_bin / "sysctl").write_text('#!/bin/sh\necho 1\n')
            (mac_bin / "xattr").write_text('#!/bin/sh\nexit 0\n')
            (mac_bin / "codesign").write_text('#!/bin/sh\n[ "${MOCK_CODESIGN_FAIL:-0}" != "1" ]\n')
            for f in ("uname", "sysctl", "xattr", "codesign"):
                (mac_bin / f).chmod(0o755)
            mac_path = f"{mac_bin}:{clean_sys_path}"

            # Fresh Mac default user (SHELL=/bin/zsh, no ~/.zshrc yet, running under Rosetta x86_64 -> prefers arm64)
            home_mac_zsh = root / "home-mac-zsh"
            home_mac_zsh.mkdir()
            env_mz = dict(env4)
            env_mz["HOME"] = str(home_mac_zsh)
            env_mz["PATH"] = mac_path
            env_mz["SHELL"] = "/bin/zsh"
            res_mz = subprocess.run(["bash", str(install_sh)], env=env_mz, capture_output=True, text=True, timeout=30)
            self.check(
                "macOS simulation: prefers arm64 under Rosetta, verifies codesign, creates ~/.zshrc, skips Linux .desktop",
                res_mz.returncode == 0
                and "blip-macos-arm64" in res_mz.stdout
                and "Signature" in res_mz.stdout
                and (home_mac_zsh / ".zshrc").is_file()
                and "# >>> blip initialize >>>" in (home_mac_zsh / ".zshrc").read_text()
                and "source ~/.zshrc" in res_mz.stdout
                and not (home_mac_zsh / ".local" / "share" / "applications" / "blip.desktop").exists(),
                res_mz.stdout or res_mz.stderr,
            )

            # Mac Bash user (SHELL=/bin/bash, no prior dotfiles -> creates ~/.bash_profile for Terminal.app login shells)
            home_mac_bash = root / "home-mac-bash"
            home_mac_bash.mkdir()
            env_mb = dict(env_mz)
            env_mb["HOME"] = str(home_mac_bash)
            env_mb["SHELL"] = "/bin/bash"
            res_mb = subprocess.run(["bash", str(install_sh)], env=env_mb, capture_output=True, text=True, timeout=30)
            # Failed codesign must abort before installing
            home_mac_badcs = root / "home-mac-badcs"
            home_mac_badcs.mkdir()
            env_mcs = dict(env_mz)
            env_mcs["HOME"] = str(home_mac_badcs)
            env_mcs["MOCK_CODESIGN_FAIL"] = "1"
            res_mcs = subprocess.run(["bash", str(install_sh)], env=env_mcs, capture_output=True, text=True, timeout=30)
            self.check(
                "macOS simulation: Bash creates ~/.bash_profile and invalid codesign aborts installation",
                res_mb.returncode == 0
                and (home_mac_bash / ".bash_profile").is_file()
                and "source ~/.bash_profile" in res_mb.stdout
                and res_mcs.returncode != 0
                and not (home_mac_badcs / ".local" / "bin" / "blip").exists(),
                res_mb.stdout or res_mcs.stderr,
            )

    def run_packaging_suite(self) -> None:
        scoop_script = REPO_ROOT / "packaging" / "scoop" / "render_manifest.sh"
        if not scoop_script.exists():
            return
        print("\n=== 4b. Packaging Renderers (Scoop Manifest) ===")
        syn = subprocess.run(
            ["bash", "-n", str(scoop_script)],
            capture_output=True,
            text=True,
            timeout=10,
        )
        self.check("packaging/scoop/render_manifest.sh passes bash -n", syn.returncode == 0, syn.stderr)

        with tempfile.TemporaryDirectory(prefix="blip-scoop-verify-") as tmp:
            root = Path(tmp)
            upper_sha = "A" * 64
            lower_sha = "a" * 64
            sums = root / "SHA256SUMS"
            sums.write_text(
                f"{'b' * 64}  blip-linux-x86_64\n"
                f"{upper_sha}  *blip-windows-x86_64.exe\n",
                encoding="utf-8",
            )
            out_json = root / "nested" / "blip.json"
            res = subprocess.run(
                ["bash", str(scoop_script), "v0.13.0", str(sums), str(out_json)],
                capture_output=True,
                text=True,
                timeout=10,
            )
            manifest: dict[str, Any] = {}
            parse_ok = False
            if res.returncode == 0 and out_json.is_file():
                try:
                    manifest = json.loads(out_json.read_text(encoding="utf-8"))
                    parse_ok = True
                except json.JSONDecodeError:
                    parse_ok = False
            arch64 = (manifest.get("architecture") or {}).get("64bit") or {}
            auto = manifest.get("autoupdate") or {}
            auto_url = ((auto.get("architecture") or {}).get("64bit") or {}).get("url")
            auto_hash = auto.get("hash") or {}
            regex_str = str(auto_hash.get("regex") or "")
            py_pat = regex_str.replace("$sha256", "([0-9a-fA-F]{64})")
            regex_matches = bool(
                py_pat
                and re.search(py_pat, f"{lower_sha}  blip-windows-x86_64.exe")
                and re.search(py_pat, f"{upper_sha}  *blip-windows-x86_64.exe")
            )
            notes = manifest.get("notes") or []
            self.check(
                "render_manifest.sh emits valid Scoop JSON with normalized hash, autoupdate regex, and PS completion notes",
                res.returncode == 0
                and parse_ok
                and manifest.get("version") == "0.13.0"
                and manifest.get("license") == "MIT"
                and manifest.get("bin") == "blip.exe"
                and arch64.get("url") == "https://github.com/picogeeks/blip/releases/download/v0.13.0/blip-windows-x86_64.exe#/blip.exe"
                and arch64.get("hash") == lower_sha
                and (manifest.get("checkver") or {}).get("github") == "https://github.com/picogeeks/blip"
                and auto_url == "https://github.com/picogeeks/blip/releases/download/v$version/blip-windows-x86_64.exe#/blip.exe"
                and auto_hash.get("url") == "$baseurl/SHA256SUMS"
                and regex_matches
                and any("--completions powershell" in str(n) for n in notes),
                res.stderr or json.dumps(manifest),
            )

            # Negative checks: missing asset and malformed hash must fail
            missing_sums = root / "SHA256SUMS.missing"
            missing_sums.write_text(f"{'b' * 64}  blip-linux-x86_64\n", encoding="utf-8")
            res_miss = subprocess.run(
                ["bash", str(scoop_script), "v0.13.0", str(missing_sums), str(root / "miss.json")],
                capture_output=True,
                text=True,
                timeout=10,
            )
            bad_sums = root / "SHA256SUMS.bad"
            bad_sums.write_text("not-a-sha256  blip-windows-x86_64.exe\n", encoding="utf-8")
            res_bad = subprocess.run(
                ["bash", str(scoop_script), "v0.13.0", str(bad_sums), str(root / "bad.json")],
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.check(
                "render_manifest.sh rejects missing Windows checksum and malformed SHA-256",
                res_miss.returncode != 0 and res_bad.returncode != 0,
                f"miss={res_miss.returncode}, bad={res_bad.returncode}",
            )

    def run_live_suite(self) -> None:
        with tempfile.TemporaryDirectory(prefix="blip-verify-live-") as tmp:
            home = Path(tmp)
            print("\n=== 5. Live Network Server Checks (--live) ===")
            ls_live = run_blip(self.blip_bin, ["--list-servers", "--json"], home, timeout=30)
            self.check("live --list-servers exits 0", ls_live.returncode == 0, ls_live.stderr)
            ls_data = json.loads(ls_live.stdout)
            intl = [s for s in ls_data.get("servers", []) if s.get("country") == "INTL"]
            self.check(
                f"live catalog has >10 servers and 0 INTL (got {ls_data.get('count')}, INTL={len(intl)})",
                ls_data.get("count", 0) > 10 and len(intl) == 0,
                str(intl),
            )

            # Live Hetzner check: verifies root ping, loaded latency, blip Score, and CF upload
            hz = run_blip(
                self.blip_bin,
                ["--cli", "--server", "hetzner-sin", "--duration", "4", "--no-save", "--json"],
                home,
                timeout=60,
            )
            self.check("live hetzner-sin run exits 0", hz.returncode == 0, hz.stderr or hz.stdout)
            if hz.returncode == 0:
                hz_data = json.loads(hz.stdout)
                self.check(
                    "hetzner-sin reports loaded latency, blip_score, fast upload & upload_server disclosure",
                    hz_data.get("ok") is True
                    and hz_data.get("download_mbps", 0) > 1
                    and hz_data.get("upload_mbps", 0) > 1
                    and hz_data.get("down_latency_ms") is not None
                    and hz_data.get("blip_score") is not None
                    and hz_data.get("upload_server") == "speed.cloudflare.com",
                    hz.stdout,
                )

            # Live Cloudflare check
            cf = run_blip(
                self.blip_bin,
                ["--cli", "--server", "cloudflare", "--duration", "4", "--no-save", "--json"],
                home,
                timeout=60,
            )
            self.check("live cloudflare run exits 0", cf.returncode == 0, cf.stderr or cf.stdout)
            if cf.returncode == 0:
                cf_data = json.loads(cf.stdout)
                self.check(
                    "cloudflare reports down/up, loaded latency, and blip_score",
                    cf_data.get("ok") is True
                    and cf_data.get("download_mbps", 0) > 1
                    and cf_data.get("upload_mbps", 0) > 1
                    and cf_data.get("blip_score") is not None,
                    cf.stdout,
                )


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify blip update & server-switching systems.")
    parser.add_argument(
        "--bin",
        type=Path,
        default=DEFAULT_BIN,
        help="Path to compiled blip binary (default: ./target/release/blip)",
    )
    parser.add_argument(
        "--live",
        action="store_true",
        help="Also run live network checks against Cloudflare, Hetzner, and LibreSpeed catalog",
    )
    args = parser.parse_args()

    blip_bin = args.bin.resolve()
    if not blip_bin.exists():
        found = shutil.which("blip")
        if found:
            blip_bin = Path(found)
        else:
            print(f"error: blip binary not found at {blip_bin} (run `cargo build --release` first)", file=sys.stderr)
            return 2

    print(f"Verifying binary: {blip_bin}\n")
    v = Verifier(blip_bin)
    v.run_offline_suite()
    if args.live:
        v.run_live_suite()

    print(f"\nSummary: {v.passed} passed, {v.failed} failed")
    return 0 if v.failed == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
