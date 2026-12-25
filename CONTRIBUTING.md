# Contributing to `blip`

Thank you for your interest in contributing to `blip`! Whether you are fixing a typo, testing on a new terminal or OS, improving documentation, or proposing a networking feature, contributions are welcome.

By participating in this project, you agree to abide by our [Code of Conduct](CODE_OF_CONDUCT.md).

---

## Before You Start

- **Small bug fixes, typos, and doc improvements:** Feel free to open a pull request directly.
- **New features, CLI flags, measurement changes, or new crate dependencies:** Please open a [GitHub Issue](https://github.com/picogeeks/blip/issues/new/choose) or [Discussion](https://github.com/picogeeks/blip/discussions) first so we can align on UX, scope, and design before you invest time writing code.
- **New to the codebase or networking terms?** Check out [`ARCHITECTURE.md`](ARCHITECTURE.md) for a module walkthrough and [`docs/glossary.md`](docs/glossary.md) + [`docs/methodology.md`](docs/methodology.md) for how `blip` defines and computes its metrics.

---

## Prerequisites

- **Rust toolchain** (`1.75+` with `cargo`, `rustfmt`, and `clippy`)
- **Python 3** (for running `scripts/verify_release.py` and the `blip-bench/` 3-Stage Benchmark Suite)
- **Optional:** [VHS](https://github.com/charmbracelet/vhs) (`vhs`, `ttyd`, `ffmpeg`) if you modify TUI/CLI visuals and need to regenerate the README demo GIFs

---

## Local Workflow

1. Fork the repository and create a descriptive branch from `main` (e.g., `fix/42-short-slug`, `feat/45-short-slug`, or `docs/48-short-slug`).
2. Make focused changes following the guidelines below.
3. Run the verification suite locally before opening a PR:
   ```bash
   cargo fmt --check
   cargo test
   cargo clippy --all-targets -- -D warnings
   cargo build --release
   ./target/release/blip --doctor --offline --no-color
   python3 scripts/verify_release.py
   ```
   If you changed the man page or installer scripts, also run:
   ```bash
   ./target/release/blip --man | mandoc -T lint   # if mandoc is installed
   bash -n install.sh && ./install.sh --dry-run
   ```
   If you changed throughput, latency, or bufferbloat logic in `src/engine.rs`, run `python3 blip-bench/stage1_synthetic.py --assert` and include before/after output from `python3 blip-bench/stage3_field.py` in your PR description.
4. If your change alters the TUI layout, keybindings, or CLI visuals, regenerate the demo GIFs:
   ```bash
   ./assets/record.sh
   ```

---

## Project Guidelines

- **Keep binaries self-contained:** `blip` ships with zero runtime system library dependencies beyond libc/OS primitives (`rustls` for TLS, bundled SQLite via `rusqlite`). Avoid adding system-linked dependencies or heavy crates without discussing first.
- **Cross-platform support:** Features should work across **Linux**, **macOS**, and **Windows** (or degrade gracefully where an OS capability differs).
- **TUI & CLI consistency:** When adding or modifying user-facing behavior, keep TUI and CLI modes (`--cli`, `--simple`, `--csv`, `--json`, `--privacy`, `--no-color`, `--no-unicode`) consistent where applicable.
- **Privacy Mode (`--privacy` / `[P]`):** Never leak PII (public IP, ISP, location, interface name, VPN, edge node) when privacy mode is active.
- **Offline tests only:** Unit and integration tests must never make live internet calls or read/write `~/.blip/`. Use `tempfile::TempDir` and local mock HTTP servers (`TcpListener`).
- **Keep docs & glossary in sync:** If a PR introduces or changes a metric, protocol concept, or user-facing term, update [`docs/methodology.md`](docs/methodology.md) and [`docs/glossary.md`](docs/glossary.md) in the same PR.

---

## Opening a Pull Request

- Keep PRs small and focused on one change (if bundling related issues, keep clean commits and list each `Closes #<number>` line in the PR description).
- Prefer [Conventional Commits](https://www.conventionalcommits.org/) style for commit messages and PR titles (`feat:`, `fix:`, `docs:`, `chore:`, `refactor:`, `test:` — e.g., `feat(cli): add threshold checks` or `fix(engine): handle IPv6 gateway parsing`).
- Link the related issue using `Closes #<number>`.
- Explain **what** changed, **why**, and **how you tested it**. For networking or algorithm changes, include a brief plain-English explanation of trade-offs.
- Leave `CHANGELOG.md` untouched — release notes are compiled during release preparation to avoid merge conflicts.
- Do not commit real `~/.blip/history.db` files or personal network metadata.
