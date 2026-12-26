#!/usr/bin/env python3
"""
Single-command version bumper for `blip` releases.

Updates the version string consistently across:
  - Cargo.toml
  - pyproject.toml
  - npm/blip/package.json (root version + all platform optionalDependencies)
  - README.md (pinned installer examples + example JSON output)

Usage:
    python3 scripts/bump_version.py 0.11.2
    python3 scripts/bump_version.py 0.11.2 --dry-run
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
SEMVER_RE = re.compile(r"^[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?$")


def replace_once(text: str, pattern: str, replacement: str, label: str) -> str:
    updated, count = re.subn(pattern, replacement, text, count=1, flags=re.MULTILINE)
    if count != 1:
        raise RuntimeError(f"Expected 1 match for {label}, found {count}")
    return updated


def replace_all(text: str, pattern: str, replacement: str, label: str) -> str:
    updated, count = re.subn(pattern, replacement, text, flags=re.MULTILINE)
    if count == 0:
        raise RuntimeError(f"Expected >=1 match for {label}, found 0")
    return updated


def main() -> int:
    parser = argparse.ArgumentParser(description="Bump blip version across manifests and README examples.")
    parser.add_argument("version", help="New semver version without leading 'v' (e.g. 0.11.2)")
    parser.add_argument("--dry-run", action="store_true", help="Preview changes without modifying files")
    args = parser.parse_args()

    new_ver = args.version.lstrip("v")
    if not SEMVER_RE.match(new_ver):
        print(f"error: invalid semver version {args.version!r}", file=sys.stderr)
        return 2

    updates: list[tuple[Path, str, str]] = []

    # 1. Cargo.toml
    cargo_path = REPO_ROOT / "Cargo.toml"
    cargo_old = cargo_path.read_text(encoding="utf-8")
    cargo_new = replace_once(cargo_old, r'^version\s*=\s*"[^"]+"', f'version = "{new_ver}"', "Cargo.toml version")
    updates.append((cargo_path, cargo_old, cargo_new))

    # 2. pyproject.toml
    py_path = REPO_ROOT / "pyproject.toml"
    py_old = py_path.read_text(encoding="utf-8")
    py_new = replace_once(py_old, r'^version\s*=\s*"[^"]+"', f'version = "{new_ver}"', "pyproject.toml version")
    updates.append((py_path, py_old, py_new))

    # 3. npm/blip/package.json
    npm_path = REPO_ROOT / "npm" / "blip" / "package.json"
    npm_old = npm_path.read_text(encoding="utf-8")
    pkg = json.loads(npm_old)
    pkg["version"] = new_ver
    for dep in list((pkg.get("optionalDependencies") or {}).keys()):
        pkg["optionalDependencies"][dep] = new_ver
    npm_new = json.dumps(pkg, indent=2) + "\n"
    updates.append((npm_path, npm_old, npm_new))

    # 4. README.md pinned install & JSON output examples
    readme_path = REPO_ROOT / "README.md"
    readme_old = readme_path.read_text(encoding="utf-8")
    readme_new = replace_all(
        readme_old,
        r"BLIP_VERSION=v[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?",
        f"BLIP_VERSION=v{new_ver}",
        "README.md bash BLIP_VERSION",
    )
    readme_new = replace_all(
        readme_new,
        r'\$env:BLIP_VERSION = "v[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?"',
        f'$env:BLIP_VERSION = "v{new_ver}"',
        "README.md PowerShell BLIP_VERSION",
    )
    readme_new = replace_all(
        readme_new,
        r'"version": "[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?"',
        f'"version": "{new_ver}"',
        "README.md example JSON version",
    )
    updates.append((readme_path, readme_old, readme_new))

    for path, old, new in updates:
        rel = path.relative_to(REPO_ROOT)
        status = "unchanged" if old == new else ("would update" if args.dry_run else "updated")
        if not args.dry_run and old != new:
            path.write_text(new, encoding="utf-8")
        print(f"  [{status}] {rel}")

    print(
        f"""
Next steps for v{new_ver}:
  1. Add `## [v{new_ver}] - YYYY-MM-DD` release notes at the top of CHANGELOG.md.
  2. If engine/measurement behavior changed: update docs/methodology.md (body + Section 6),
     README.md (How It Works), and AGENTS.md (Section 4).
  3. Run `cargo check` (updates Cargo.lock), `cargo build --release`, and `python3 scripts/verify_release.py`.
  4. If engine changed: run the 3-Stage CI Release Benchmark and sync benchmarks/public/releases.json
     + regenerated docs/benchmarks/index.html.
  5. After tagging & publishing v{new_ver}, update the picogeeks website:
     - Add a release note: src/content/notes/YYYY-MM-DD-blip-v{new_ver.replace('.', '')}.md
     - Bump fallback `version: {new_ver}` in src/content/tools/blip.mdx
     - Sync src/data/blip-benchmarks.json (if benchmarks changed) & run `npm run build`
"""
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
