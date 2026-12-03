#!/usr/bin/env python3
"""Fail if blip.py imports anything outside the Python standard library."""

from __future__ import annotations

import ast
import sys
from pathlib import Path

SOURCE = Path(__file__).resolve().parent.parent / "blip.py"


def imported_top_level_modules(source: Path) -> set[str]:
    tree = ast.parse(source.read_text(encoding="utf-8"), filename=str(source))
    modules: set[str] = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for alias in node.names:
                modules.add(alias.name.split(".", 1)[0])
        elif isinstance(node, ast.ImportFrom):
            if node.level == 0 and node.module:
                modules.add(node.module.split(".", 1)[0])
    return modules


def main() -> int:
    modules = imported_top_level_modules(SOURCE)
    stdlib = set(sys.stdlib_module_names)
    non_stdlib = sorted(modules - stdlib)
    if non_stdlib:
        print(
            "error: blip.py imports non-stdlib modules: " + ", ".join(non_stdlib),
            file=sys.stderr,
        )
        return 1
    print(f"OK: blip.py imports only stdlib modules ({len(modules)} top-level imports)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
