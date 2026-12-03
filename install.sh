#!/usr/bin/env bash
# blip installer for macOS and Linux.
#
#   curl -fsSL https://github.com/picogeeks/blip/releases/latest/download/install.sh | bash
#
# Environment:
#   BLIP_VERSION       latest (default) or a release tag such as v0.1.0
#   BLIP_INSTALL_DIR   installation directory (default: ~/.local/bin)
#   BLIP_REPO          GitHub repository (default: picogeeks/blip)
#
# This script is intentionally bash 3.2 compatible because macOS ships bash 3.2.

set -euo pipefail

REPO="${BLIP_REPO:-picogeeks/blip}"
VERSION="${BLIP_VERSION:-latest}"
INSTALL_DIR="${BLIP_INSTALL_DIR:-${XDG_BIN_HOME:-${HOME:-}/.local/bin}}"
PROG="blip"
DRY_RUN=0
UNINSTALL=0

say() {
    printf '%s\n' "$*"
}

err() {
    printf 'error: %s\n' "$*" >&2
}

die() {
    err "$*"
    exit 1
}

usage() {
    cat <<'USAGE'
Usage: install.sh [options]

Options:
  -h, --help     Show this help and exit
  --dry-run      Print the detected platform and download URLs
  --uninstall    Remove the installed blip binary

Environment:
  BLIP_VERSION       latest (default) or a release tag such as v0.1.0
  BLIP_INSTALL_DIR   installation directory (default: ~/.local/bin)
  BLIP_REPO          GitHub repository (default: picogeeks/blip)
USAGE
}

for arg in "$@"; do
    case "$arg" in
        -h|--help)
            usage
            exit 0
            ;;
        --dry-run)
            DRY_RUN=1
            ;;
        --uninstall)
            UNINSTALL=1
            ;;
        *)
            die "unknown argument: $arg (try --help)"
            ;;
    esac
done

if [ -z "${HOME:-}" ]; then
    die "HOME is not set"
fi

case "$REPO" in
    */*)
        ;;
    *)
        die "BLIP_REPO must be in owner/repo form"
        ;;
esac

case "$VERSION" in
    latest|v[0-9]*)
        ;;
    *)
        die "BLIP_VERSION must be 'latest' or a release tag such as v0.1.0"
        ;;
esac

if [ "$UNINSTALL" -eq 1 ]; then
    if [ -e "$INSTALL_DIR/$PROG" ]; then
        rm -f "$INSTALL_DIR/$PROG"
        say "Removed $INSTALL_DIR/$PROG"
    else
        say "blip is not installed in $INSTALL_DIR"
    fi
    say "History database (if any) was left untouched: $HOME/.blip/history.db"
    exit 0
fi

OS_NAME="$(uname -s)"
case "$OS_NAME" in
    Darwin)
        OS_NAME="macos"
        ;;
    Linux)
        OS_NAME="linux"
        ;;
    *)
        die "unsupported operating system: $OS_NAME (blip supports macOS and Linux)"
        ;;
esac

MACHINE="$(uname -m)"
if [ "$OS_NAME" = "macos" ]; then
    # Prefer the native arm64 build even when this script runs under Rosetta.
    if [ "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" = "1" ]; then
        ARCH="arm64"
    else
        case "$MACHINE" in
            arm64)
                ARCH="arm64"
                ;;
            x86_64)
                ARCH="x86_64"
                ;;
            *)
                die "unsupported macOS architecture: $MACHINE"
                ;;
        esac
    fi
else
    if [ -f /etc/alpine-release ] || { command -v ldd >/dev/null 2>&1 && ldd --version 2>&1 | grep -qi musl; }; then
        die "musl-based Linux detected. Native blip binaries target glibc. Install with: pipx install blip-speedtest"
    fi
    case "$MACHINE" in
        x86_64|amd64)
            ARCH="x86_64"
            ;;
        aarch64|arm64)
            ARCH="aarch64"
            ;;
        *)
            die "unsupported Linux architecture: $MACHINE. Install with: pipx install blip-speedtest"
            ;;
    esac
fi

ASSET="blip-${OS_NAME}-${ARCH}"
if [ "$VERSION" = "latest" ]; then
    BASE_URL="https://github.com/${REPO}/releases/latest/download"
else
    BASE_URL="https://github.com/${REPO}/releases/download/${VERSION}"
fi
ASSET_URL="${BASE_URL}/${ASSET}"
SUMS_URL="${BASE_URL}/SHA256SUMS"

if [ "$DRY_RUN" -eq 1 ]; then
    say "OS:          $OS_NAME"
    say "Arch:        $ARCH"
    say "Asset:       $ASSET"
    say "URL:         $ASSET_URL"
    say "Checksums:   $SUMS_URL"
    say "Install dir: $INSTALL_DIR"
    exit 0
fi

TMPDIR="$(mktemp -d "${TMPDIR:-/tmp}/blip-install.XXXXXX")"
cleanup() {
    rm -rf "$TMPDIR"
}
trap cleanup EXIT INT TERM

fetch() {
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL --proto '=https' --tlsv1.2 --retry 3 --retry-delay 2 \
            --connect-timeout 10 "$1" -o "$2"
    elif command -v wget >/dev/null 2>&1; then
        wget -qO "$2" "$1"
    else
        die "curl or wget is required"
    fi
}

sha256_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{ print $1 }'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{ print $1 }'
    else
        python3 - "$1" <<'PY'
import hashlib
import sys

digest = hashlib.sha256()
with open(sys.argv[1], "rb") as handle:
    for chunk in iter(lambda: handle.read(1024 * 1024), b""):
        digest.update(chunk)
print(digest.hexdigest())
PY
    fi
}

say "Downloading ${ASSET}..."
fetch "$ASSET_URL" "$TMPDIR/$ASSET"
fetch "$SUMS_URL" "$TMPDIR/SHA256SUMS"

EXPECTED="$(awk -v name="$ASSET" '$2 == name { print $1 }' "$TMPDIR/SHA256SUMS")"
if [ -z "$EXPECTED" ]; then
    die "checksum for $ASSET was not found in SHA256SUMS"
fi
ACTUAL="$(sha256_file "$TMPDIR/$ASSET")"
if [ "$ACTUAL" != "$EXPECTED" ]; then
    die "checksum mismatch for $ASSET (expected $EXPECTED, got $ACTUAL)"
fi

chmod +x "$TMPDIR/$ASSET"

if [ "$OS_NAME" = "macos" ]; then
    xattr -d com.apple.quarantine "$TMPDIR/$ASSET" 2>/dev/null || true
    if command -v codesign >/dev/null 2>&1; then
        codesign --verify "$TMPDIR/$ASSET" >/dev/null 2>&1 \
            || die "downloaded macOS binary failed code signature verification"
    fi
fi

if ! RUN_ERROR="$("$TMPDIR/$ASSET" --version 2>&1)"; then
    die "downloaded $ASSET failed to run on this system: ${RUN_ERROR:-unknown error}. Install from PyPI instead: pipx install blip-speedtest"
fi

mkdir -p "$INSTALL_DIR"
if ! install -m 0755 "$TMPDIR/$ASSET" "$INSTALL_DIR/$PROG"; then
    die "could not install to $INSTALL_DIR (set BLIP_INSTALL_DIR to a writable directory)"
fi

printf '\nInstalled %s\n' "$INSTALL_DIR/$PROG"
"$INSTALL_DIR/$PROG" --version || true

case ":${PATH:-}:" in
    *":$INSTALL_DIR:"*)
        ;;
    *)
        printf '\n%s is not on your PATH. Add it with:\n' "$INSTALL_DIR"
        # shellcheck disable=SC2016  # $PATH is intentionally literal here.
        printf '  export PATH="%s:$PATH"\n' "$INSTALL_DIR"
        printf 'Then restart your shell or add that line to your shell profile.\n'
        ;;
esac
