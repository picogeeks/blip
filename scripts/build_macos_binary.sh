#!/usr/bin/env bash
# Build the standalone macOS binary for the current machine.
#
# Usage:
#   ./scripts/build_macos_binary.sh [arm64|x86_64]
#
# Requires PyInstaller to be installed in the active Python environment:
#   python3 -m venv .venv
#   .venv/bin/pip install -r requirements-dev.txt

set -euo pipefail

usage() {
    cat <<'USAGE'
Usage: ./scripts/build_macos_binary.sh [arm64|x86_64]

Builds dist/blip-macos-<arch> with PyInstaller.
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
    arm64|x86_64)
        ;;
    *)
        echo "build_macos_binary.sh: unsupported arch '$ARCH' (expected arm64 or x86_64)" >&2
        exit 2
        ;;
esac

if [ "$ARCH" != "$HOST_ARCH" ]; then
    echo "build_macos_binary.sh: host is $HOST_ARCH but target is $ARCH" >&2
    echo "PyInstaller cannot cross-build macOS binaries. Run this on a $ARCH machine." >&2
    exit 2
fi

PYTHON="${PYTHON:-python3}"
if ! "$PYTHON" -c "import PyInstaller" >/dev/null 2>&1; then
    echo "build_macos_binary.sh: PyInstaller is not installed for $PYTHON" >&2
    echo "Install it with: $PYTHON -m pip install -r requirements-dev.txt" >&2
    exit 1
fi

rm -rf build dist
"$PYTHON" -m PyInstaller \
    --onefile \
    --clean \
    --noconfirm \
    --name blip \
    blip.py

ASSET="dist/blip-macos-${ARCH}"
mv dist/blip "$ASSET"
chmod +x "$ASSET"

codesign --verify --verbose=2 "$ASSET"
"$ASSET" --version

echo "Built $ASSET"
