#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "Usage: $0 <version> <sha256sums_file> <output_json>" >&2
  exit 1
fi

VERSION="${1#v}"
SHA_FILE="$2"
OUT_FILE="$3"

if [ -z "$VERSION" ] || ! printf '%s' "$VERSION" | grep -Eq '^[0-9A-Za-z._+-]+$'; then
  echo "Invalid version string: $1" >&2
  exit 1
fi

if [ ! -f "$SHA_FILE" ]; then
  echo "Missing SHA256SUMS file: $SHA_FILE" >&2
  exit 1
fi

lookup_sha() {
  local asset="$1"
  local sha
  sha="$(awk -v target="$asset" '$2 == target || $2 == "*" target { print tolower($1); exit }' "$SHA_FILE")"
  if [ -z "$sha" ]; then
    echo "Missing checksum for $asset in $SHA_FILE" >&2
    exit 1
  fi
  if ! printf '%s' "$sha" | grep -Eq '^[0-9a-f]{64}$'; then
    echo "Invalid SHA-256 checksum for $asset: $sha" >&2
    exit 1
  fi
  printf '%s' "$sha"
}

SHA_WIN_X64="$(lookup_sha blip-windows-x86_64.exe)"

mkdir -p "$(dirname "$OUT_FILE")"

{
  cat <<EOF
{
    "version": "${VERSION}",
    "description": "Fast, self-contained internet speed test TUI + CLI for your terminal",
    "homepage": "https://github.com/picogeeks/blip",
    "license": "MIT",
    "architecture": {
        "64bit": {
            "url": "https://github.com/picogeeks/blip/releases/download/v${VERSION}/blip-windows-x86_64.exe#/blip.exe",
            "hash": "${SHA_WIN_X64}"
        }
    },
EOF
  cat <<'EOF'
    "bin": "blip.exe",
    "notes": [
        "Enable PowerShell tab completion in your $PROFILE:",
        "  blip --completions powershell | Out-String | Invoke-Expression"
    ],
    "checkver": {
        "github": "https://github.com/picogeeks/blip"
    },
    "autoupdate": {
        "architecture": {
            "64bit": {
                "url": "https://github.com/picogeeks/blip/releases/download/v$version/blip-windows-x86_64.exe#/blip.exe"
            }
        },
        "hash": {
            "url": "$baseurl/SHA256SUMS",
            "regex": "$sha256\\s+\\*?blip-windows-x86_64\\.exe"
        }
    }
}
EOF
} > "$OUT_FILE"

echo "Generated Scoop manifest at ${OUT_FILE} for v${VERSION}"
