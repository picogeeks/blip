# Releasing `blip` (Rust, `v0.6.0+`)

> Releases up to `v0.5.4` were Python-based (archived on `archive/python`). Starting with `v0.6.0`, releases ship standalone Rust binaries on GitHub Releases and `maturin` binary wheels on PyPI (`blip-speedtest`). All package registries standardize on **`blip-speedtest`** (while the installed CLI binary remains **`blip`**).

## Branching & Issue Workflow

`blip` uses **GitHub Flow** (short-lived branches off `main`) with tag-based pre-releases (`vX.Y.Z-rc.N`):

- **Issue intake:** Track bugs and feature requests from all platforms in GitHub Issues. Use `.github/ISSUE_TEMPLATE/external_request.yml` for requests coming from Reddit, Discord, X, etc., and tag them with `source:*` labels (`source:github`, `source:reddit`), `bug` / `enhancement`, and `needs-verification` when waiting on a tester.
- **Single-issue branch:** `<type>/<issue-number>-<short-slug>` off up-to-date `main`:
  - `fix/42-slow-link-timeout`
  - `feat/45-json-jitter-field`
  - `chore/48-bump-0.7.6`
  - `docs/49-branching-guide`
- **Bundling multiple small issues on one branch:** Name the branch after the release or theme (e.g., `release/v0.7.6` or `fix/tui-polish`), keep **one commit per issue** (`fix: ... (#42)`), and list each issue on its own `Closes #<num>` line in the PR description so GitHub auto-closes all of them on merge.

## Pre-Release (`RC` → `Stable`)

1. **Bump the version once** via `scripts/bump_version.py` and promote `## [Unreleased]` to `## [vX.Y.Z] - YYYY-MM-DD` in `CHANGELOG.md` (keeping a short user-friendly `### Highlights` section with zero raw URLs on top, followed by detailed `### Added` / `### Fixed` sections):
   ```bash
   python3 scripts/bump_version.py X.Y.Z
   cargo check   # refreshes Cargo.lock
   ```
   - Updates `Cargo.toml`, `pyproject.toml`, `npm/blip/package.json`, and pinned version snippets in `README.md`.
   - `scripts/verify_release.py` enforces parity across manifests, `README.md`, `CHANGELOG.md` (`### Highlights`), `docs/methodology.md`, and `docs/benchmarks/index.html`.
2. **Verify locally:**
   ```bash
   cargo test
   cargo clippy --all-targets -- -D warnings
   cargo build --release
   cargo publish --dry-run --locked
   python3 blip-bench/stage1_synthetic.py --assert
   python3 scripts/verify_release.py --live
   ./target/release/blip --doctor --offline --no-color
   ./target/release/blip --json --no-save
   bash -n install.sh && ./install.sh --dry-run
   bash -n packaging/npm/stage_packages.sh
   bash -n packaging/homebrew/render_formula.sh
   bash -n packaging/scoop/render_manifest.sh
   ```
3. **Tag a release candidate (`-rc.1`):**
   *(You can optionally use `-alpha.N` earlier on a feature branch if needed for risky changes.)*
   ```bash
   git add -A
   git commit -m "chore: prepare vX.Y.Z"
   git tag vX.Y.Z-rc.1
   git push origin main vX.Y.Z-rc.1
   ```
   - `release.yml` validates the base version (`X.Y.Z`), embeds the exact git tag (`X.Y.Z-rc.1`) into the binary via `BLIP_BUILD_VERSION`, publishes a GitHub **Pre-release**, and **skips** PyPI, crates.io, npm, Homebrew, and Scoop.
   - `blip`'s auto-updater queries `/releases/latest` (which ignores pre-releases), and RC testers are automatically notified once stable `vX.Y.Z` ships.
4. **Share the RC with requestors:**
   ```sh
   BLIP_VERSION=vX.Y.Z-rc.1 curl -fsSL https://github.com/picogeeks/blip/releases/download/vX.Y.Z-rc.1/install.sh | bash
   ```
   If fixes are needed after testing, push them, tag `vX.Y.Z-rc.2`, and re-test.
5. **Promote to stable (`vX.Y.Z`):**
   ```bash
   git tag vX.Y.Z
   git push origin vX.Y.Z
   ```
6. **GitHub Actions (`release.yml`):**
   - Verifies the tag matches `Cargo.toml`, `pyproject.toml`, and `npm/blip/package.json`.
   - Exports `BLIP_BUILD_VERSION` (tag without leading `v`) so `blip --version`, the TUI header, `--doctor`, `--json`, and the update checker all match the exact git tag.
   - Builds `blip-macos-arm64`, `blip-macos-x86_64`, `blip-linux-x86_64`, `blip-linux-aarch64`, and `blip-windows-x86_64.exe`.
   - Extracts the matching section from `CHANGELOG.md` into `RELEASE_NOTES.md` (full details attached as a release asset and parsed by `[U]`) and `RELEASE_BODY.md` (friendly `### Highlights` + install snippet used as the GitHub Release body), generates `SHA256SUMS`, `blip-speedtest.rb` (Homebrew formula), and `blip.json` (Scoop manifest), attaches `install.sh`, `install.ps1`, `blip.json`, and `RELEASE_NOTES.md`, and publishes the GitHub Release (marking `-rc` / `-alpha` / `-beta` tags as prereleases).
   - *(Note on CI speed: pull-request CI runs `ubuntu-latest` and `windows-latest` for fast ~2 min turnaround, while every `push` to `main` and release tag runs all three OSes including `macos-latest`.)*
   - On stable tags (no `-` suffix):
     - **PyPI (`publish-pypi`):** Builds `maturin` binary wheels for all four targets plus an `sdist`, and publishes `blip-speedtest` via Trusted Publishing (`pypi` GitHub environment).
     - **crates.io (`publish-crates`):** Runs `cargo publish --locked` when `CARGO_REGISTRY_TOKEN` is set.
     - **npm (`publish-npm`):** Stages `@picogeeks/blip-speedtest` + the four platform packages (`@picogeeks/blip-speedtest-{darwin-arm64,darwin-x64,linux-x64,linux-arm64}`) via `packaging/npm/stage_packages.sh`, and publishes them with `--access public` when `NPM_TOKEN` is set.
     - **Homebrew tap (`update-homebrew-tap`):** Commits `Formula/blip-speedtest.rb` to `picogeeks/homebrew-tap` when `HOMEBREW_TAP_TOKEN` is set.
     - **Scoop bucket (`update-scoop-bucket`):** Commits `bucket/blip.json` to `picogeeks/scoop-bucket` when `SCOOP_BUCKET_TOKEN` is set.

## One-time registry setup (GitHub Actions secrets)

| Channel | Secret / Setup | Notes |
| :--- | :--- | :--- |
| **PyPI** | Trusted Publishing (`pypi` environment) | Already configured for `blip-speedtest` |
| **crates.io** | `CARGO_REGISTRY_TOKEN` | Create an API token at `crates.io/settings/tokens` with `publish-new` + `publish-update` scope |
| **npm** | `NPM_TOKEN` | Create a Granular Access Token on `npmjs.com` under `picogeeks` with Read & Write for `@picogeeks/blip-speedtest` and `@picogeeks/blip-speedtest-{darwin,linux}-{arm64,x64}` |
| **Homebrew** | `HOMEBREW_TAP_TOKEN` | Create the `picogeeks/homebrew-tap` repo and add a fine-grained PAT with `Contents: Read and write` on that repo |
| **Scoop** | `SCOOP_BUCKET_TOKEN` | Create the `picogeeks/scoop-bucket` repo and add a fine-grained PAT with `Contents: Read and write` on that repo (under the `scoop` environment) |

> Jobs whose secret is not yet configured skip cleanly without failing the release. Before the first publish, verify availability with `cargo search blip-speedtest` and `npm view @picogeeks/blip-speedtest`.
