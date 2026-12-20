#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "Usage: $0 <version> <sha256sums_file> <output_rb>" >&2
  exit 1
fi

VERSION="${1#v}"
SHA_FILE="$2"
OUT_FILE="$3"

if [ ! -f "$SHA_FILE" ]; then
  echo "Missing SHA256SUMS file: $SHA_FILE" >&2
  exit 1
fi

lookup_sha() {
  local asset="$1"
  local sha
  sha="$(awk -v target="$asset" '$2 == target || $2 == "*" target { print $1; exit }' "$SHA_FILE")"
  if [ -z "$sha" ]; then
    echo "Missing checksum for $asset in $SHA_FILE" >&2
    exit 1
  fi
  printf '%s' "$sha"
}

SHA_MAC_ARM64="$(lookup_sha blip-macos-arm64)"
SHA_MAC_X64="$(lookup_sha blip-macos-x86_64)"
SHA_LINUX_X64="$(lookup_sha blip-linux-x86_64)"
SHA_LINUX_ARM64="$(lookup_sha blip-linux-aarch64)"

mkdir -p "$(dirname "$OUT_FILE")"

cat > "$OUT_FILE" <<EOF
class BlipSpeedtest < Formula
  desc "Fast, self-contained internet speed test TUI + CLI for your terminal"
  homepage "https://github.com/picogeeks/blip"
  version "${VERSION}"
  license "MIT"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/picogeeks/blip/releases/download/v#{version}/blip-macos-arm64"
      sha256 "${SHA_MAC_ARM64}"
    else
      url "https://github.com/picogeeks/blip/releases/download/v#{version}/blip-macos-x86_64"
      sha256 "${SHA_MAC_X64}"
    end
  end

  on_linux do
    if Hardware::CPU.arm? && Hardware::CPU.is_64_bit?
      url "https://github.com/picogeeks/blip/releases/download/v#{version}/blip-linux-aarch64"
      sha256 "${SHA_LINUX_ARM64}"
    else
      url "https://github.com/picogeeks/blip/releases/download/v#{version}/blip-linux-x86_64"
      sha256 "${SHA_LINUX_X64}"
    end
  end

  def install
    binary = Dir["blip-*"].first
    bin.install binary => "blip"
    chmod 0555, bin/"blip"
    (man1/"blip.1").write Utils.safe_popen_read(bin/"blip", "--man")
  end

  test do
    assert_match "blip", shell_output("#{bin}/blip --version")
    system "#{bin}/blip", "--doctor", "--offline", "--no-color"
  end
end
EOF

echo "Generated Homebrew formula at ${OUT_FILE} for v${VERSION}"
