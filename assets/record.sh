#!/usr/bin/env bash
# Regenerate all v0.12.0 README demo GIFs and hero PNG with VHS (https://github.com/charmbracelet/vhs).
#
#   ./assets/record.sh
#
# Requires: vhs, ttyd, ffmpeg, tmux, gifsicle (optional), cargo, python3.
# All recordings use a throwaway seeded DB (assets/demo.db) and --privacy (or loopback --serve)
# so your real ~/.blip/history.db and real ISP/IP are never touched or exposed.

set -euo pipefail

usage() {
    cat <<'USAGE'
Usage: ./assets/record.sh [tape...]

Builds the release binary, re-seeds assets/demo.db cleanly before each tape, and
records the README demo GIFs and assets/demo-tui.png with VHS.
Pass optional tape names (e.g. demo-spotlight) to record only specific tapes.
USAGE
}

TAPES=()
for arg in "$@"; do
    case "$arg" in
        -h|--help)
            usage
            exit 0
            ;;
        *)
            TAPES+=("$arg")
            ;;
    esac
done

cd "$(dirname "$0")/.."

export PATH="$HOME/.local/bin:$HOME/go/bin:/opt/homebrew/bin:$PATH"

# Keep recordings deterministic: never read the developer's ~/.blip/config.json.
DEMO_CONFIG_DIR="$(mktemp -d)"
trap 'rm -rf "$DEMO_CONFIG_DIR"' EXIT
export BLIP_CONFIG="$DEMO_CONFIG_DIR/config.json"

if ! command -v vhs >/dev/null 2>&1; then
    echo "vhs not found on PATH — install it from https://github.com/charmbracelet/vhs" >&2
    exit 1
fi

if [ ${#TAPES[@]} -eq 0 ]; then
    TAPES=(
        demo-tui
        demo-compare
        demo-spotlight
        demo-servers
        demo-serve
        demo-workflow
        demo-cli
    )
fi

echo "==> Building release binary"
cargo build --release

RECORDED_GIFS=()
for name in "${TAPES[@]}"; do
    tape="assets/${name%.tape}.tape"
    gif="assets/${name%.tape}.gif"
    echo "==> Re-seeding assets/demo.db for ${tape}"
    python3 assets/seed_demo_db.py assets/demo.db
    echo "==> Recording ${gif}"
    vhs "$tape"
    RECORDED_GIFS+=("$gif")
done

if command -v gifsicle >/dev/null 2>&1; then
    echo "==> Optimizing GIFs with gifsicle"
    for f in "${RECORDED_GIFS[@]}"; do
        gifsicle -O3 --lossy=25 --colors 128 "$f" -o "${f}.opt" && mv "${f}.opt" "$f"
    done
fi

echo "==> Done"
ls -lh "${RECORDED_GIFS[@]}" assets/demo-tui.png 2>/dev/null || ls -lh "${RECORDED_GIFS[@]}"
