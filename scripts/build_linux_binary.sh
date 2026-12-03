#!/usr/bin/env bash
# Build a portable Linux binary with python-build-standalone + PyInstaller.
#
# Usage:
#   ./scripts/build_linux_binary.sh [x86_64|aarch64]
#
# python-build-standalone is built against glibc 2.17, which keeps the
# resulting binary usable on RHEL 8/9, Amazon Linux 2/2023, Ubuntu 20.04+,
# Debian 11+, and other glibc-based distributions.
#
# Environment overrides:
#   PBS_RELEASE           python-build-standalone release tag (default: 20261201)
#   PBS_VERSION           CPython version to use (default: 3.12.16)
#   PYINSTALLER_VERSION   PyInstaller version (default: 6.22.3)

set -euo pipefail

usage() {
    cat <<'USAGE'
Usage: ./scripts/build_linux_binary.sh [x86_64|aarch64]

Builds dist/blip-linux-<arch> with python-build-standalone + PyInstaller.
USAGE
}

case "${1:-}" in
    -h|--help)
        usage
        exit 0
        ;;
esac

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

HOST_ARCH="$(uname -m)"
ARCH="${1:-$HOST_ARCH}"
case "$ARCH" in
    x86_64|aarch64)
        ;;
    *)
        echo "build_linux_binary.sh: unsupported arch '$ARCH' (expected x86_64 or aarch64)" >&2
        exit 2
        ;;
esac

PBS_RELEASE="${PBS_RELEASE:-20261201}"
PBS_VERSION="${PBS_VERSION:-3.12.16}"
PYINSTALLER_VERSION="${PYINSTALLER_VERSION:-6.22.3}"

PBS_FILE="cpython-${PBS_VERSION}+${PBS_RELEASE}-${ARCH}-unknown-linux-gnu-install_only_stripped.tar.gz"
PBS_BASE="https://github.com/astral-sh/python-build-standalone/releases/download/${PBS_RELEASE}"
PBS_URL="${PBS_BASE}/${PBS_FILE}"
PBS_SUMS_URL="${PBS_BASE}/SHA256SUMS"

TMPDIR="$(mktemp -d "${TMPDIR:-/tmp}/blip-linux-build.XXXXXX")"
cleanup() {
    rm -rf "$TMPDIR"
    rm -f "$ROOT/blip.spec"
}
trap cleanup EXIT INT TERM

echo "==> Downloading ${PBS_FILE}"
curl -fsSL --retry 3 --retry-delay 2 "$PBS_URL" -o "$TMPDIR/python.tar.gz"
curl -fsSL --retry 3 --retry-delay 2 "$PBS_SUMS_URL" -o "$TMPDIR/SHA256SUMS"

EXPECTED="$(awk -v name="$PBS_FILE" '$2 == name { print $1 }' "$TMPDIR/SHA256SUMS")"
if [ -z "$EXPECTED" ]; then
    echo "build_linux_binary.sh: no checksum found for $PBS_FILE" >&2
    exit 1
fi
ACTUAL="$(sha256sum "$TMPDIR/python.tar.gz" | awk '{ print $1 }')"
if [ "$ACTUAL" != "$EXPECTED" ]; then
    echo "build_linux_binary.sh: checksum mismatch for $PBS_FILE" >&2
    exit 1
fi

echo "==> Extracting python-build-standalone"
tar -xzf "$TMPDIR/python.tar.gz" -C "$TMPDIR"
PYTHON="$TMPDIR/python/bin/python3"
if [ ! -x "$PYTHON" ]; then
    echo "build_linux_binary.sh: python-build-standalone did not contain bin/python3" >&2
    exit 1
fi

echo "==> Python preflight"
"$PYTHON" - <<'PY'
import curses  # noqa: F401
import sqlite3  # noqa: F401
import ssl  # noqa: F401
import sysconfig

if sysconfig.get_config_var("Py_ENABLE_SHARED") != 1:
    raise SystemExit("python-build-standalone must provide a shared libpython")
print("curses, sqlite3, ssl, and shared libpython are available")
PY

echo "==> Installing PyInstaller ${PYINSTALLER_VERSION}"
"$PYTHON" -m pip install --quiet --disable-pip-version-check --no-cache-dir \
    "pyinstaller==${PYINSTALLER_VERSION}"

echo "==> Building blip"
rm -rf build dist
cat > blip.spec <<'SPEC'
# -*- mode: python ; coding: utf-8 -*-

a = Analysis(
    ['blip.py'],
    pathex=[],
    binaries=[],
    datas=[],
    hiddenimports=[],
    hookspath=[],
    hooksconfig={},
    runtime_hooks=[],
    excludes=[],
    noarchive=False,
    optimize=0,
)
# Do not bundle the build host's libgcc_s.so.1. It is a system library, and the
# Ubuntu build host's copy can require a newer glibc than the target floor.
a.binaries = [b for b in a.binaries if not b[0].endswith('libgcc_s.so.1')]
pyz = PYZ(a.pure)

exe = EXE(
    pyz,
    a.scripts,
    a.binaries,
    a.datas,
    [],
    name='blip',
    debug=False,
    bootloader_ignore_signals=False,
    strip=False,
    upx=True,
    upx_exclude=[],
    runtime_tmpdir=None,
    console=True,
    disable_windowed_traceback=False,
    argv_emulation=False,
    target_arch=None,
    codesign_identity=None,
    entitlements_file=None,
)
SPEC
"$PYTHON" -m PyInstaller --clean --noconfirm blip.spec
rm -f blip.spec

ASSET="dist/blip-linux-${ARCH}"
mv dist/blip "$ASSET"
chmod +x "$ASSET"

if [ "$ARCH" = "$HOST_ARCH" ]; then
    "$ASSET" --version
fi

echo "Built $ASSET"
file "$ASSET"
