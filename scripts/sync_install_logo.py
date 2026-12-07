#!/usr/bin/env python3
"""Sync the installer logo block from the canonical definitions in blip.py.

The app renders both logo variants through blip.build_logo_lines(). The
standalone bash installer cannot import Python, so its banner lines are
generated here instead of being maintained as a second hand-written copy.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))

import blip

INSTALL_SH = ROOT / "install.sh"
BEGIN = "# BEGIN GENERATED LOGO (source: blip.py; run scripts/sync_install_logo.py)"
END = "# END GENERATED LOGO"


def sh_quote(value: str) -> str:
    """Return a single-quoted bash string, including embedded newlines."""
    return "'" + value.replace("'", "'\\''") + "'"


def split_template(template: tuple[str, ...]) -> tuple[str, str]:
    """Split the first line at {dot} and join the remaining lines."""
    if len(template) != 5:
        raise ValueError(f"logo template must have 5 lines, got {len(template)}")
    head, marker, _tail = template[0].partition("{dot}")
    if not marker:
        raise ValueError("logo template must contain {dot} on its first line")
    # Trailing spaces are invisible; drop them so generated shell files stay
    # clean for git diff --check.
    return head, "\n".join(line.rstrip() for line in template[1:])


def render_block() -> str:
    unicode_head, unicode_rest = split_template(blip.LOGO_UNICODE)
    ascii_head, ascii_rest = split_template(blip.LOGO_ASCII)
    return "\n".join(
        (
            BEGIN,
            f"BLIP_LOGO_UNICODE_HEAD={sh_quote(unicode_head)}",
            f"BLIP_LOGO_UNICODE_REST={sh_quote(unicode_rest)}",
            f"BLIP_LOGO_ASCII_HEAD={sh_quote(ascii_head)}",
            f"BLIP_LOGO_ASCII_REST={sh_quote(ascii_rest)}",
            END,
        )
    )


def replace_block(text: str, block: str) -> str:
    start = text.find(BEGIN)
    end = text.find(END, start + len(BEGIN)) if start != -1 else -1
    if start == -1 or end == -1:
        raise SystemExit(f"error: could not find generated logo markers in {INSTALL_SH}")
    return text[:start] + block + text[end + len(END) :]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check",
        action="store_true",
        help="exit non-zero if install.sh is out of sync instead of rewriting it",
    )
    args = parser.parse_args()

    current = INSTALL_SH.read_text(encoding="utf-8")
    desired = replace_block(current, render_block())
    if current == desired:
        print("OK: install.sh logo block is in sync")
        return 0
    if args.check:
        print(
            "error: install.sh logo block is out of sync; "
            "run scripts/sync_install_logo.py",
            file=sys.stderr,
        )
        return 1
    INSTALL_SH.write_text(desired, encoding="utf-8")
    print("Updated install.sh logo block")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
