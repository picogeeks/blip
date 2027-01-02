# Changelog

All notable changes to `blip` — including pre-releases — are documented in this file.

## [v0.13.0] - 2027-01-02

### Highlights
- **Side-by-side run comparison (`[Space]` / `[X]` / `--compare`):** Pin any run as a baseline with `[Space]` and pick a second run (or press `[X]` for instant compare against the previous run) to diff throughput, loaded latency, bufferbloat, `blip Score`, App Readiness, and environment changes. Also works from the CLI via `blip --compare [A] [B]` with Pretty, `--json`, `--md`, and `--privacy` output.
- **Shell auto-completion (`--completions bash|zsh|fish|powershell`):** Generated static + offline dynamic tab completion for flags, themes, local server IDs, countries, and saved run IDs, installed automatically by `install.sh` and Homebrew.
- **Official Windows Scoop bucket:** Install and update `blip` natively on Windows via `scoop bucket add picogeeks ...` and `scoop install picogeeks/blip` (with automated manifest updates on every stable release).
- **Wide-character / CJK / emoji note wrapping:** Fixed grapheme display-width wrapping in both the `[N]` note editor and `[Enter]` Run Details modal so wide characters never overflow or split mid-character.
- **Contributor shout-outs:** Thanks to `@vinzify` for fixing wide-grapheme note wrapping (#83) and catching 80-column compare delta clipping (#88), `@RVC2020` for requesting shell completions (#23), and `@kyoto-aircon` for requesting Scoop packaging (#82)!

### Added
- **Side-by-Side Run Comparison (`src/compare.rs`, [#86](https://github.com/picogeeks/blip/issues/86), [#87](https://github.com/picogeeks/blip/pull/87), [#88](https://github.com/picogeeks/blip/pull/88)):**
  - Added `--compare [A] [B]` CLI mode supporting numeric run IDs plus `prev` and `latest` aliases (defaulting to `prev` vs `latest`), with Pretty, `--json`, `--md`, and `--privacy` output parity.
  - Added two-tap `[Space]` baseline pinning and `[X]` quick compare in the TUI `HISTORY` table and `[Enter]` Run Details modal, opening a clean `COMPARE #A vs #B` modal with full-row `↑`/`↓` cursor scrolling, `←`/`→` Run B stepping, `[S]` A/B swap, `[Y]` Markdown copy, `[P]` Privacy Mode toggle, color-coded winner indicators, and width-aware delta fitting that drops clipped percentages cleanly at 80 columns (feedback from `@vinzify`).
  - Added `assets/demo-compare.gif` and `assets/demo-compare.tape`, and updated Spotlight (`Ctrl+K`), `[?]` Help, `README.md`, and `man/blip.1`.
- **CLI Shell Auto-Completion (`src/completions.rs`, [#23](https://github.com/picogeeks/blip/issues/23), [#92](https://github.com/picogeeks/blip/pull/92), requested by `@RVC2020`):**
  - Added `--completions bash|zsh|fish|powershell` via `clap_complete` with fast offline dynamic completions (`<10 ms`, reading local catalogs and SQLite without touching the network) for `--server`, `--server-pin`, `--server-unpin`, `--server-remove`, `--country`, `--compare` (both arguments), and `--edit-note`.
  - Hardened dynamic candidates against shell injection and terminal escape sequences, handled `--flag=value` forms on Bash 3.2+, and added SIGPIPE-safe output.
  - Wired automatic completion installation into `install.sh` (including `--uninstall` and `--dry-run`), `packaging/homebrew/render_formula.sh`, and `install.ps1` (`$PROFILE` tip).
- **Official Windows Scoop Bucket (`packaging/scoop/render_manifest.sh`, [#82](https://github.com/picogeeks/blip/issues/82), [#95](https://github.com/picogeeks/blip/pull/95), requested by `@kyoto-aircon`):**
  - Created [`picogeeks/scoop-bucket`](https://github.com/picogeeks/scoop-bucket) and added `packaging/scoop/render_manifest.sh` plus an automated `update-scoop-bucket` job in `.github/workflows/release.yml` (mirroring `update-homebrew-tap`) that validates SHA-256 checksums, attaches `blip.json` to releases, and pushes manifest updates on every stable release.
  - Added Scoop install/upgrade docs to `README.md` and `docs/RELEASING.md`, and added automated manifest renderer checks in `scripts/verify_release.py`.

### Fixed & Improved
- **Wide-Character & Emoji Note Wrapping ([#83](https://github.com/picogeeks/blip/pull/83), [#84](https://github.com/picogeeks/blip/issues/84), [#85](https://github.com/picogeeks/blip/pull/85)):**
  - Switched note editor wrapping to terminal display cell width (CJK, fullwidth, emoji graphemes) while preserving character cursor offsets and advancing safely past graphemes wider than the row (contributed by `@vinzify`).
  - Applied the same cell-width wrapping helper to `[Enter]` Run Details notes and enabled `cargo fmt --check` in CI.
- **Dependencies & CI Workflow Hygiene ([#93](https://github.com/picogeeks/blip/pull/93)):**
  - Upgraded `ratatui` (`0.30.2`), `crossterm` (`0.29.0`), `rusqlite` (`0.44.0`), `dirs` (`7.0.0`), and `webpki-roots` (`1.0.12`), and updated GitHub Actions workflows to the latest Node 24-ready releases (`checkout@v7`, `upload-artifact@v7`, `download-artifact@v8`, `upload-pages-artifact@v5`, `setup-node@v7`).
- **Changelog & Methodology Maintenance ([#81](https://github.com/picogeeks/blip/pull/81), [#94](https://github.com/picogeeks/blip/pull/94)):**
  - Added retroactive contributor credits, per-release `Contributions` and `Issues` sections, and an all-time `Contributors` section in `CHANGELOG.md` (with `extract_changelog_section` updated to stop at non-release `## ` headings).
  - Published the CI-verified `v0.12.0` 3-stage benchmark ledger and documented `v0.12.0` 20 ms early 250 MB chunk scaling in `docs/methodology.md`.

### Contributions
- [`@vinzify`](https://github.com/vinzify): Wrap run notes by terminal display cell width and handle wide graphemes safely ([#83](https://github.com/picogeeks/blip/pull/83))

### Issues
- [`@RVC2020`](https://github.com/RVC2020): Shell auto-completion for `blip` flags, servers, countries, and runs ([#23](https://github.com/picogeeks/blip/issues/23))
- [`@kyoto-aircon`](https://github.com/kyoto-aircon): Windows Scoop package availability ([#82](https://github.com/picogeeks/blip/issues/82))
- [`@vinzify`](https://github.com/vinzify): 80-column comparison delta clipping feedback ([#86](https://github.com/picogeeks/blip/issues/86), [#88](https://github.com/picogeeks/blip/pull/88))

## [v0.12.0] - 2026-12-29

### Highlights
- **Built-in `blip --serve` mode:** Run your own speed-test server for LAN, homelab, and Tailscale tests with a live TUI monitor or headless CLI.
- **Spotlight universal search (`Ctrl+K` / `Ctrl+P` / `Ctrl+/`):** Floating command palette to jump straight to any action, server, history run, Help entry, or setting (including live background preview across all 10 color themes).
- **Overhauled `[G]` Server Picker & signed registry:** Ed25519-verified global server list, live RTT sorting, `Link` capacity tiers, pinned favorites, and custom servers.
- **Run notes (`[N]` / `--note`):** Annotate runs with mid-line editing, `Ctrl+Y` copy, search, and export parity.
- **Dual-stack Public IPv4 & IPv6:** Automatic IPv4 and IPv6 detection with full Privacy Mode redaction.
- **Redesigned header & richer run metrics:** `LINK HEALTH` / sticky `LIVE QUALITY` panel, steady-state min-max speed ranges, and per-direction stream counts.
- **Multi-instance auto-refresh:** Open TUI sessions automatically sync when another `blip` window or CLI run updates history.
- **Corporate TLS support:** Native OS CA trust store plus `--ca-cert` for private PEM bundles.
- **Friendly `[U]` release notes, Rendered Markdown export & `[?]` tab filter:** Clean Highlights view in `[U]` with `[D]` Details toggle, visual rendered tables on the `[E]` Export Markdown tab with `[R]` Raw toggle, and `/` in-place fuzzy filtering in the refreshed `[?]` Help & Guide modal.
- **Community shout-outs:** Thanks `@vinzify` for fixing unsaved note handling on SQLite errors or deleted runs (#69), `@Mshmaitelly` for suggesting run notes (#62), and `@Dragonsong3k` for requesting dual-stack IPv4 reporting (#52)!

### Added
- **Spotlight Universal Search & Command Palette ([#77](https://github.com/picogeeks/blip/issues/77)):**
  - Added a floating `Ctrl+K` (`Ctrl+P` / `Ctrl+/`) Spotlight palette openable from the main TUI and non-text modals (`Detail`, `Help`, `Export`, `Servers`, `Update`; ignored inside text inputs and delete confirmation) with curated Quick Actions on empty query, `Tab`/`Shift+Tab` scope pills, and leading power prefixes (`>` Actions/Settings, `@` Servers, `#` Runs, `?` Help).
  - Supports fuzzy search across Actions, Direct Settings (all 10 themes with **live background preview** reverting on `Esc` and persisting on `Enter`, durations, header views, glyphs, font weight, speed units), Servers (pinned first with RTT/capacity), History Runs (respecting `[P]` Privacy Mode), and Help/Glossary entries. Configuration actions (settings, privacy, server switch) apply in place with confirmation while keeping Spotlight open for chained tweaks; launch and modal actions auto-close Spotlight.
- **Refreshed `[?]` Help & Guide with In-Place Tab-Scoped Fuzzy Filter ([#75](https://github.com/picogeeks/blip/issues/75)):**
  - Added `/` (`Ctrl+F`) in-place fuzzy filtering inside `[?]` Help & Guide that preserves each tab's exact sections and 2-column layout while showing only matching rows (with character match highlighting, live per-tab match counts on the tab bar, `Tab`/`1-3` tab switching keeping the query active, `Enter` lock-to-scroll, and `Esc` clear).
  - Updated all three `[?]` tabs to full `v0.12.0` parity (Modal & Serve shortcuts, `@type` filter field, Speed Range / Streams / Dual-Stack IP / Link Capacity metrics, fixed `--download-only` column spacing, and `--export` / `--max-bytes` / `--changelog` / `--serve` client / multi-instance sync tips).
- **Rendered Markdown Export Preview & Friendly `[U]` Release Notes ([#73](https://github.com/picogeeks/blip/issues/73), [#72](https://github.com/picogeeks/blip/pull/72)):**
  - Rendered the `Markdown` tab in `[E]` Export Preview visually by default (styled title, metadata summary bar, and column-aligned color-coded table fitted cleanly to modal width) with **`[R]`** toggling back to raw GFM Markdown while `[S]` Save and `[Y]` Copy always export exact `.md` text.
  - Added two-tier `### Highlights` release notes in `CHANGELOG.md` and `release.yml`, styled Markdown rendering and a `[D]` Details toggle in `[U]`, clean Highlights output in `--check-update`, and automated `verify_release.py` enforcement.
- **System CA Trust Store & Custom `--ca-cert` Support ([#54](https://github.com/picogeeks/blip/issues/54)):**
  - `blip` now loads OS native CA certificates (`rustls-native-certs` across macOS Keychain, Windows Certificate Store, and Linux `/etc/ssl/certs`) by default alongside bundled `webpki-roots` fallback (zero OpenSSL dependency), enabling corporate TLS proxies out of the box.
  - Added `--ca-cert <PATH>`, `BLIP_CA_CERT`, `SSL_CERT_FILE`, and `config.json` `ca_cert` to trust private PEM CA bundles while keeping strict certificate and hostname verification enabled, with trust-store details reported in `blip --doctor`.
- **Custom Server Reliability, Download-Only Mode, Data-Usage Notice & `[G]` Picker Overhaul ([#55](https://github.com/picogeeks/blip/issues/55)):**
  - Added smart `auto` protocol probing for ad-hoc `--server` URLs (`/__blip` -> `/empty.php` -> static HTTP `Range`/`HEAD`), expanded static file extension detection (`.whl`, `.tar`, `.gz`, `.dmg`, `.iso`, etc.), and explicit `--server-kind auto|http|librespeed|blip`, `--up-url`, `--ping-url`, `--download-only`, and `--server-token` (`BLIP_SERVER_TOKEN` / per-server `token`).
  - Static HTTP URLs without an explicit `up_url` now default cleanly to `download-only` (`upload_mbps: null` in JSON, blank in CSV, clear UI/CLI note, zero silent `postman-echo.com` traffic).
  - Added CLI custom-server and favorites management with full `--json` parity: `--server-add`, `--server-remove`, `--server-pin`, `--server-unpin`, `--list-servers [--trusted-only|--all] [--ping] [--sort default|rtt|country|name]`, and `--fastest` trust-tier scoping (`verified`-only by default; opt in via `--include-community` / `--include-custom`). Custom servers save atomically to `~/.blip/config.json` (preserving all other keys, `0600` perms) while auth tokens are never serialized in `--list-servers --json`.
  - Overhauled the TUI `[G]` Server Picker with live background RTT probing, trust badges (`verified`, `custom`, `community`), `/` filter mode, `[o]`/`[O]` sorting (starting with RTT ascending, then Country, Name, Default), `[F]` fastest auto-pick, `[*]`/`[P]` pinned favorites (SQLite `preferences`), `[V]` Trusted-Only vs All toggle, and `[A]`/`[E]`/`[D]` inline custom server form with `Ctrl+T` live connectivity probing.
  - Documented the `>= 1 Gbps` `10 GB` auto-stretch transfer ceiling in `--help`, `README.md`, and `man/blip.1`, and surfaced an inline notice in CLI and TUI whenever auto-stretch expands past the preset cap (pointing to `--max-bytes`).
- **Signed Trusted Server Registry, Anti-SSRF Guard, `Link` Capacity Column & Geo-Aware `--fastest` ([#56](https://github.com/picogeeks/blip/issues/56)):**
  - Added a curated 35-node global trusted server registry (`registry/sources.json`, `registry/README.md`) health-checked daily by GitHub Actions (`server-registry.yml` + `scripts/check_server_registry.py`) with 2-strike failure hysteresis and Ed25519 signing via GitHub Secret `BLIP_REGISTRY_SIGNING_KEY`, published to GitHub Pages with checked-in `docs/registry/servers.json` + `.sig` fallback.
  - Verified remote and cached `verified_servers.json` payloads in `blip` using bundled `ring::signature::ED25519` (zero new transitive crates) and removed the hardcoded Hetzner server array from the binary (keeping only `Cloudflare Anycast` as offline fallback).
  - Enforced DNS-level Anti-SSRF protection and HTTPS-only standard port validation across remote `verified` and `community` servers (blocking loopback, RFC 1918, CGNAT, link-local/cloud metadata, and IPv6 ULA while keeping user-defined `custom` servers unrestricted for LAN/homelab testing).
  - Added curated `Link` capacity tiers (`Anycast`, `10G`, `25G`, `--`, plus optional `--capacity` / `config.json` `capacity` for custom servers) across `[G]` Server Picker and `--list-servers` (`--json`), and upgraded `--fastest` / `[F]` to shortlist same-country and same-continent verified nodes using detected geolocation.
- **Built-in `blip --serve` Client-Server Mode ([#57](https://github.com/picogeeks/blip/issues/57)):**
  - Added pure-Rust HTTP/1.1 keep-alive server (`src/serve.rs`, zero new crates) exposing `GET /__blip`, `GET /__ping`, `GET /__down?bytes=N` (streaming from a shared `1 MB` incompressible `xorshift64` buffer), and `POST /__up` (full body drain for exact Server-ACK OLS uploads).
  - Defaults safely to `127.0.0.1:5210` with an auto-generated 4-character unambiguous alphanumeric pairing code (case-insensitive constant-time match + 150 ms `401` backoff); supports `--lan` (`0.0.0.0:<port>` with auto-detected LAN & Tailscale client commands), `--port <PORT>`, bare-IP `--bind`, case-sensitive `--token` / `BLIP_SERVER_TOKEN` (accepted on both `--serve` and `--server`), `--no-auth`, `--max-connections` (default `32`, `503` on cap), `--max-request-mb` (default `500`, `413` on oversize), and `15s` idle I/O timeouts.
  - Added an interactive `ratatui` server monitor (`blip --serve` with `100 ms` live serving/receiving throughput sparklines, `[P]` privacy masking for IP & pairing code, smart burst-grouped / `[V]` Raw scrollable request log with `↑↓`/`PgUp`/`PgDn`/`Home`/`End` scroll-lock and bounded 2,000-entry ring buffers) plus headless `--serve --cli [--json]` NDJSON mode for SSH, systemd, Docker, and CI.
  - Added client-side scope classification (`Loopback`, `Private LAN`, `Tailscale / VPN`, `Public`) that skips external Cloudflare `/meta` lookups for offline/private targets, faster `20 ms` sub-tick download auto-stretch for 10G+/loopback links, and automatic TUI history/trend scoping isolating `blip --serve` runs from regular internet history.
- **Multi-Instance SQLite Auto-Refresh & Note Modal Redesign ([#70](https://github.com/picogeeks/blip/issues/70), building on [#69](https://github.com/picogeeks/blip/pull/69), thanks `@vinzify`):**
  - Preserved unsaved run notes in the TUI editor when SQLite writes fail or another session deletes the run ([#69](https://github.com/picogeeks/blip/pull/69)), showing clear retry or copy guidance instead of discarding the draft.
  - Added lightweight `PRAGMA data_version` polling (~1.5s when idle on `HISTORY` or Run Details) so concurrent `blip` TUI, `--cli`, and `--edit-note` sessions stay synced automatically without interrupting active tests or edit/delete/export modals. Follows the newest run when parked at row 0 in default `ID DESC` view, stays anchored on the selected run ID otherwise, ignores `preferences`-only writes, and closes Run Details cleanly if the viewed run was deleted externally.
  - Updated `HistoryStore::delete` to report whether a row existed so `[D]` Delete Confirm accurately reports already-deleted runs or write errors.
  - Redesigned `NOTE FOR RUN #<ID>` (`74×13`) with top breathing room, color-coded run summary, a borderless 3-line editor with a left accent rail, two-separator status/error chrome, `Ctrl+Y` clipboard copy, and full mid-line cursor editing (`←`/`→`/`Home`/`End`/`Delete`).
- **`LINK HEALTH` / `LIVE QUALITY` Header Box & Steady-State Min/Max Speed Ranges ([#67](https://github.com/picogeeks/blip/issues/67)):**
  - Replaced duplicate live throughput sparklines in the top-right TUI header with **`LIVE QUALITY`** during active tests (real-time loaded-latency / bufferbloat sparkline fed directly from `LoadedLatencyProbe`, live `+Δ ms` and grade, active stream count, live loss, and phase transferred MB / remaining countdown). The completed run's `LIVE QUALITY · #<id>` summary stays sticky on that session's latest run as an extra `[T]` cycle (`Live` → `Health` → `Latency` → `Speed` → `Live`), automatically switching to your normal view when browsing older runs and returning to `Live` when navigating back unless explicitly changed with `[T]`.
  - Kept the two-column `[Enter]` Run Details modal at a fixed `100`-col width (and stable label alignment) across Privacy Mode toggles so pressing `[P]` never shifts or resizes the modal.
  - Upgraded the idle top-right box to default to **`LINK HEALTH · #<id>`** (selected run's `blip Score`, loss, loaded bloat / `p95`, and steady-state min–max speed range, synced live to filtered `HISTORY` selection), with **`[T]`** cycling **`Health` → `Latency (P/J)` → `Speed (↓/↑)`** (persisted in SQLite `preferences`; also lets you peek at historical `Latency` / `Speed` mid-test).
  - Added honest steady-state `500 ms` post-warmup speed bounds (`down_min_mbps`, `down_max_mbps`, `up_min_mbps`, `up_max_mbps`, computed from `500 ms` download slice buckets and `>= 500 ms` server-confirmed `HTTP 200 OK` upload ACK windows), persisted via idempotent SQLite migrations and surfaced inline in `[Enter]` Run Details, `LINK HEALTH`, pretty `--cli` `BLIP SUMMARY`, `--cli --json`, `--cli --csv`, `--history --json`, and CSV/JSON exports.
  - Persisted per-direction stream counts (`download_stream_count`, `upload_stream_count`) via idempotent SQLite migrations, rendered as a dedicated `Streams` row (`↓ N  ↑ M`) in `[Enter]` Run Details and pretty `--cli` `BLIP SUMMARY`, and included in `--cli --csv`, `--history --json`, and CSV/JSON exports (while preserving existing `down_streams` / `up_streams` keys in `--cli --json` for backwards compatibility).
- **Run Notes / Comments with Full TUI, CLI & Export Parity ([#62](https://github.com/picogeeks/blip/issues/62), suggested by `@Mshmaitelly`):**
  - Added an idempotent SQLite `note` column migration (`src/history.rs`) with terminal-escape sanitization, whitespace normalization, and a 240-character cap, plus `HistoryStore::update_note`.
  - Added `--note <TEXT>` (alias `--comment`) to annotate new runs across `--cli`, `--bufferbloat`, `--json`, `--csv`, `--simple`, and TUI launch (queued for the first saved run), and `--edit-note <ID> [--note <TEXT>]` to update or clear notes on existing runs (supports `--json`).
  - Rebound **`[N]`** to open the `NOTE FOR RUN #<ID>` modal (`Enter` Save, `Ctrl+U` Clear, `Esc` Cancel) from both the main `HISTORY` table and `[Enter]` Run Details, and moved **Glyph Mode** (`Unicode` / `Nerd Font` / `ASCII`) to **`[Y]`**.
  - Added a responsive left-gutter `✎` (`+` in ASCII) note indicator on noted `HISTORY` rows (`▸ ✎  10` on normal/wide terminals, tightening cleanly to `▸✎ 10` at `80`–`83` cols), `✎ "<note>"` first in the bottom `Selected:` preview bar, a dedicated full-width `Note` band + `[N] Note` footer in Run Details, plain-text and `@note:<query>` / `@note:*` scoped filtering (with `Tab` autocomplete), automatic `Note` columns in `--history` and Markdown exports when notes are present, `"note"` in JSON, and CSV formula-neutralized `note` columns. User-written notes stay visible in Privacy Mode for annotated screenshots and shared exports.
- **Dual-Stack Public IPv4 & IPv6 Reporting ([#52](https://github.com/picogeeks/blip/issues/52), suggested by `@Dragonsong3k`):**
  - Automatically detects and persists both **Public IPv4** and **Public IPv6** on dual-stack networks regardless of the active test server: records the primary IP from metadata, performs a zero-packet kernel route check for the complementary IP family, and probes Cloudflare's IP-literal trace endpoint (`1.1.1.1/cdn-cgi/trace` or `[2606:4700:4700::1111]/cdn-cgi/trace`, falling back to `api4.ipify.org` / `api6.ipify.org`, `1.5s` timeout). Skips all external probes on Loopback, Private LAN, and Tailscale `blip --serve` targets.
  - Added compact responsive dual-stack formatting in the 4-line TUI `EDGE & ROUTE` panel (`IPv4 • IPv6` on wide terminals, `IPv4 (+IPv6)` on narrow `80`-col terminals), full `Public IPv4` + `Public IPv6` rows in `[Enter]` Run Details and pretty `--cli`, idempotent SQLite `ip_v6` column migration (`src/history.rs`), `"ipv4"` / `"ipv6"` fields in `--cli --json`, `--history --json`, `--export`, and `--cli --csv`, and full Privacy Mode redaction across every surface.
- **Multi-Gigabit Stage 2 `iperf3` Verification, `netem` Preflight & Ledger Transparency ([#53](https://github.com/picogeeks/blip/issues/53)):**
  - Upgraded `blip-bench/stage2_netem.py` to serve HTTP/1.1 inside the `blip_srv` network namespace via native `blip --serve --cli --no-auth`, added the `kernel-2500m-20ms-fqcodel` (`2.5 Gbps` / `20 ms` RTT / `fq_codel`, `16 MB` TCP buffers, `netem limit 20000`) profile validated against `iperf3 -P 16` with an explicit zero-inflation guard, and added a clean `CAP_NET_ADMIN` / `ip netns` / `sch_htb` / `sch_fq_codel` / `sch_netem` preflight check (`--preflight-only`) with actionable error messages on restricted containers or WSL2.
  - Emitted per-phase active and steady-state durations (`down_elapsed_s`, `up_elapsed_s`, `down_steady_secs`, `up_steady_secs`) under `timings` in `blip --cli --json` and persisted `down_mb`, `up_mb`, per-phase durations, and `same_runner_baseline` A/B comparison metadata in `blip-bench/stage3_field.py` / `publish_ci_ledger.py` -> `benchmarks/public/releases.json` & `docs/benchmarks/index.html`.

### Contributions
- [`@vinzify`](https://github.com/vinzify): Keep unsaved run notes open when SQLite save fails or the run was deleted ([#69](https://github.com/picogeeks/blip/pull/69))

### Issues
- [`@Mshmaitelly`](https://github.com/Mshmaitelly): Run notes / comment field for speed and bufferbloat tests ([#62](https://github.com/picogeeks/blip/issues/62))
- [`@Dragonsong3k`](https://github.com/Dragonsong3k): Dual-stack public IPv4 reporting alongside IPv6 ([#52](https://github.com/picogeeks/blip/issues/52))

## [v0.11.1] - 2026-12-26

### Highlights
- **Faster multi-gigabit uploads:** Smarter upload stream/chunk seeding lifts high-RTT multi-gigabit upload speeds (+88% on Azure CI) without affecting slow-DSL accuracy.
- **CI benchmark ledger continuity:** Release benchmarks now preserve prior versions side-by-side (`v0.10.2` -> `v0.11.0` -> `v0.11.1`) on the same runner.
- **Linux loopback stability & release parity:** Fixed Linux `SO_RCVBUF` stalls on slow profiles and added automated version/doc parity checks.

### Fixed & Improved
- **Multi-Gigabit High-RTT Upload Ramp-Up ([#50](https://github.com/picogeeks/blip/issues/50)):**
  - Seeded upload starting streams/chunks safely from the just-completed download phase (`2` streams / `128 KB` for `<500 Mbps` links to preserve slow-DSL accuracy, `4` streams / `512 KB` at `>=500 Mbps`, `4` streams / `1 MB` at `>=2 Gbps`), eliminating HTTP/1.1 per-chunk RTT throttling during early upload ramp on high-RTT multi-gigabit paths.
  - Replaced cumulative `t=0` average at the `1.8s` upload scale check with the un-diluted post-Stage-1 wire-drain rate, added a `3.0s` Stage-2b scale check on `>=8s` runs, added a `24 MB` POST chunk tier at `>=3 Gbps`, and pre-stretched the upload safety byte ceiling on `>=1 Gbps` links (unless `--max-bytes` is explicitly set).
- **CI Release Ledger Continuity (`blip-bench/publish_ci_ledger.py`):** Added `--seed-ledger` support so GitHub Actions release benchmarks preserve prior shipped releases (`v0.10.2` → `v0.11.0` → `v0.11.1`) while comparing baseline vs. candidate on the same runner, and made the generated benchmark dashboard derive latest version and peak verified CI speeds dynamically from `releases.json`.
- **Stage 1 Linux Loopback Stability (`blip-bench/stage1_synthetic.py`):** Raised the synthetic server's `SO_RCVBUF` floor from `16 KB` to `128 KB` (`>= 2×` Linux's `65 KB` loopback MTU), eliminating spurious Linux TCP Zero-Window stalls on `dsl-10m-2m` (`-13.5%` → `+0.5%`).
- **Automated Version & Doc Parity (`scripts/verify_release.py`, `scripts/bump_version.py`):** Added CI-enforced release parity checks across `Cargo.toml`, `pyproject.toml`, `npm/blip/package.json`, `CHANGELOG.md`, `README.md`, `docs/methodology.md`, and `docs/benchmarks/index.html`, plus a single-command version bump helper.

## [v0.11.0] - 2026-12-25

### Added
- **UDP STUN Packet Loss & Loaded Packet Loss (`--cli --json` & `BLIP SUMMARY`):**
  - Added pure-Rust **RFC 5389 UDP STUN** packet-loss probing (`stun.cloudflare.com:3478`, zero external dependencies) on Cloudflare endpoints: **200 packets @ 20 ms** normally (`0.5%` precision) and **400 packets @ 15 ms** in `--bufferbloat` (`0.25%` precision) on the real UDP data plane, with automatic fallback (`UDP STUN → OS ICMP → HTTP`).
  - Added concurrent **loaded UDP packet loss** (`down_loss_pct`, `up_loss_pct`) during Download and Upload phases on Cloudflare (with warmup sync and a `1000 ms` in-flight drain cutoff to avoid false teardown loss under heavy bloat).
- **Bufferbloat Saturation Guard (`--plan <DOWN[/UP]>` & `config.json`):**
  - Added `--plan <DOWN[/UP]>` CLI flag and `plan_down_mbps` / `plan_up_mbps` `config.json` keys implementing Waveform's **≥75% saturation check**, `<2.5s` steady-window check, and `>1.40×` late-ramp plateau check (`saturation` JSON object + `Caution` line in `BLIP SUMMARY` when confidence is low).
  - Surfaced full `med / mean / p95 / max` loaded latency lines in `--bufferbloat` pretty CLI summaries.
- **Parallel `--fastest` Server Auto-Picker:** Added `--fastest` (compatible with `--country`, conflicts with `--server`) to probe up to 10 candidate servers in parallel (1 warmup + 1 timed request with `Server-Timing` subtraction) and automatically run against the lowest-RTT healthy node.
- **3-Stage Benchmark & Regression Suite (`blip-bench/`, [#47](https://github.com/picogeeks/blip/issues/47)):**
  - **Stage 1 · Synthetic Test (`blip-bench/stage1_synthetic.py`):** Cross-OS deterministic HTTP/1.1 simulator enforcing exact bandwidth, sub-millisecond RTT, jitter, and steady/spiky bufferbloat with zero ISP noise (automated PR gate).
  - **Stage 2 · Kernel Emulation (`blip-bench/stage2_netem.py`):** Real 3-namespace Linux kernel `tc netem` + `htb`/`fq_codel`/`bfifo` virtual router validating `blip` directly against `iperf3` and `irtt` on the same wire in CI.
  - **Stage 3 · Real-World Comparison (`blip-bench/stage3_field.py`):** Shuffled multi-round comparison across up to 10 reference CLIs (`speedtest`, `speedtest-go`, `cfspeedtest`, `cloudflare-speed-cli`, `speedtest-tui`, `speed-cloudflare-cli`, `ndt7-client`, `librespeed-cli`, `networkQuality`, `fast`), ISP-variance noise detection, `--assert-no-regression`, and CI-only public ledger publishing.
- **Versioned Methodology (`M3`) & Public Accuracy Dashboards:**
  - Added `"methodology_version": "M3"` to `blip --cli --json` output and a permanent **Versioned Methodology Changelog** (`M1` → `M2` → `M3`) in `docs/methodology.md`.
  - Published CI-only shipped-version comparison (`v0.10.2` vs `v0.11.0`) with fact-only methodology matrix to `benchmarks/public/releases.json`, GitHub Pages (`docs/benchmarks/index.html`), and `picogeeks.com/tools/blip/benchmarks`.

### Fixed & Improved
- **Server-ACK Upload Accuracy (OLS Regression):** Replaced client-side reader delta with Ordinary Least Squares (OLS) linear regression over server-confirmed (`HTTP 200 OK`) chunk arrivals using a smoother staggered chunk ladder (`128 KB`–`16 MB`), cutting synthetic upload error >10× (`6.0%` → `0.45%` avg, fixing `-15.5%` slow-DSL deflation and `up_mb` over-counting).
- **Unbiased Overlapped Loaded-Latency Probing:** Replaced the single sequential loaded-latency probe thread with a 6-worker fixed-cadence pool (`150 ms` normal / `100 ms` soak) synced to transfer `phase_t0` and dynamic `warmup_ms`, eliminating length-biased under-sampling of bursty bufferbloat spikes.
- **Native Windows `IcmpSendEcho` & Higher-Resolution Unix ICMP:** Added zero-dependency Win32 `IcmpSendEcho` (`iphlpapi.dll`) FFI for `50`/`100` probes at `50 ms` pacing on Windows (with `ping.exe` fallback for IPv6), upgraded Unix ICMP to `50`/`100` concurrent probes at `0.1s` (`1–2%` precision, automatic `0.2s` fallback), and expanded idle HTTP probing to 16 paced (`>=50 ms`) probes.
- **Multi-Gigabit Stage A Scaling & Streaming Gateway Probe:** Scaled auto streams to `12–16` (`>=1.5` / `>=3 Gbps`), increased I/O buffers to `1 MB`, scaled Cloudflare download chunks (`50 → 100 → 250 MB`), automatically stretched safety byte ceilings up to `10 GB` on `>=1 Gbps` links unless `--max-bytes` is explicitly set, extended Stage-0 download warmup (`1.6s`), and replaced repeated `ping -c 1` forks in `GatewayProbe` with a single streaming `ping` process per phase.

## [v0.10.2] - 2026-12-24

- **100 Gbps-ready history columns:** Widened `↓/↑ MB` (`9` chars, auto-scaling `G`/`T` at `>= 10,000 MB`) and `↓ Down` / `↑ Up` (`10` chars compact, `13` chars wide) across both the TUI `HISTORY` table and CLI `--history` so gigabit+ and 100 Gbps runs no longer skew columns.
- **Speed unit toggle (`[M]` / `--unit`):** Switch between fixed `Mbps` and `Auto` (`Kbps` / `Mbps` / `Gbps` / `Tbps`) in the TUI (persisted in SQLite `preferences`) or override CLI `--history` with `--unit mbps|auto`. Documented across the Help modal (`[?]`), `man blip`, and `README.md`.

## [v0.10.1] - 2026-12-24

### Fixed & Improved
- **PyPI `sdist` Packaging Fix:** Excluded `dist-wheels/` from `.gitignore` and `Cargo.toml` and built `sdist` archives outside the source tree (`runner.temp`) so `maturin` never packs its own temporary tarball recursively.
- **Documentation:** Refreshed `README.md` for `v0.10.x` accuracy, decluttered layout, added missing `--expect-edge` reference, and linked `docs/glossary.md`.

## [v0.10.0] - 2026-12-23

### Added
- **Bufferbloat Soak Mode (`[B]` / `--bufferbloat`) & `blip Score` (`A+`–`F`):** Waveform-aligned grading on loaded latency delta (`+Δ ms`) with `p95` tail-spike alerts, local gateway probing (`Likely local`, `Likely upstream`, `Mixed`, `Clean`), and transparent App Readiness ratings (`Web/4K`, `Calls`, `Gaming`, `SSH/RDP`).
- **Export & Privacy Redaction (`[E]` / `--export` / `--history --csv|--md`):** Export selected, visible, or all runs to CSV, JSON, or Markdown with atomic writes, clipboard copy, and standardized privacy masking (`null` in JSON, blank in CSV, `` `******` `` in Markdown).
- **Upgraded `HISTORY` Browser:** Responsive columns expanding on wide terminals ([#37](https://github.com/picogeeks/blip/issues/37), feedback from `@Mshmaitelly`), live in-memory test row with failed-state feedback, `[o]`/`[O]` sorting, `[f]`/`[/]`/`[Ctrl+F]` filtering with `@field:value` autocomplete (`@type:bloat`/`normal`) and `#id` jump.
- **Themes, Glyphs, & Help Overhaul:** 10 built-in themes (`[C]`), `[N]` glyph modes (`Unicode` / `Nerd Font` / `ASCII`), `[W]` text weight (`Crisp` / `Soft` / `Light`), and tabbed `[?]` Help & Guide (`Keys`, `Metrics`, `Tips & CLI`).
- **In-App Release Notes & Changelog (`[U]` / `--check-update --open` / `--changelog`):** View release notes directly in the update modal or CLI and open the GitHub Release page in one keypress.

### Fixed & Improved
- **Core Engine Accuracy & Reliability:**
  - Warm HTTP/1.1 keep-alive reuse for idle warmup + 10 latency probes and Cloudflare `Server-Timing` (`cfRequestDuration`) subtraction on idle and loaded RTTs (inspired by [#17](https://github.com/picogeeks/blip/pull/17), thanks `@james-stacklabs`).
  - Exact throughput timing snapshotted before worker teardown grace wait, incompressible upload payloads, throughput-scaled POST chunks (`512 KB`–`16 MB`), wire-drain stream scaling, and slow-start exclusion on early-capped multi-gigabit downloads.
  - Automatic HTTP packet-loss fallback when ICMP is 100% blocked, locale-agnostic Windows `ping` parsing, cancellable `LC_ALL=C` Unix `ping` (`20`/`25` probes), and lowest-metric Linux route selection.
  - `5s` loaded latency probe timeout with timeout tracking, Hyndman & Fan Type 7 linear-interpolated `p95`, true even-length medians, directional/mixed gateway diagnosis, and persisted/displayed loaded jitter.
- **Change Server Reliability:** Fixed Hetzner `StaticHttp` nodes (rate-limit-free `/` ping, `/1GB.bin` plain streaming download avoiding `416`/`429`, `speed.cloudflare.com/__up` upload with 64 KB `postman-echo.com` fallback), removed rate-limited `ovh-rbx`, fixed TUI server display race on startup and switching back to Cloudflare, persisted actual fallback `server_id`, and expanded country detection.
- **Cross-Platform Update Channels & CLI Polish:** Fixed Windows path detection and PowerShell upgrade command (`install.ps1`), added symlink canonicalization for Homebrew, added `pip` (virtualenv-safe), `uv`, `pnpm`, and `scoop` install channel detection, guarded headless Linux browser opens, and enclosed all `BLIP SUMMARY` rows inside auto-sized rounded borders.
- **Standalone Installer Hardening & Multi-Shell `PATH` Setup (`install.sh` / `install.ps1`):** Automatically and idempotently configures `PATH` across `bash`, `zsh`, `fish` (`conf.d/blip.fish`), and POSIX `sh` with `--no-modify-path` / `BLIP_NO_MODIFY_PATH` opt-out and clean `--uninstall` reversal ([#33](https://github.com/picogeeks/blip/issues/33), reported by `@UncleSpellbinder`), plus single-quoted dotfile guards, atomic in-use binary upgrades, and hardened `wget`/TLS 1.2/`SHA256SUMS` verification.
- **Storage, Export, & Input Reliability:**
  - Owner-only local state permissions (`0700` on `~/.blip/`, `0600` on `history.db`, `update.json`, and `servers.json` on Unix), unique `create_new` atomic temp files, and a `5s` SQLite busy timeout for safer concurrent CLI/TUI runs.
  - Validated public LibreSpeed catalog endpoints, ping/gateway targets, and release URLs; bounded HTTP response reads; direct OS link and folder launchers; sanitized external metadata and release notes; spreadsheet-safe CSV formatting; and complete `--privacy` redaction of gateway IP and database paths in JSON output.
  - Escaped Linux `.desktop` launcher entries and least-privilege CI/release workflow permissions.
- **TUI Polish:**
  - Added a Privacy Mode-aware delete confirmation modal on `[D]` (`Y`/`Enter` confirm, `N`/`Esc` cancel) to prevent accidental history removal.
  - Added a subtle fixed-width sweeping status ellipsis (`480 ms`/step), startup network profile detection indicator, and `warn` amber status coloring while cancelling tests.
  - Required a routable IPv4 address for active split-tunnel VPN detection across Linux, macOS, and Windows (preventing false positives from idle/logged-out Tailscale Wintun adapters) and fixed ASCII privacy masking (`***`) for VPN labels under `--no-unicode`.

### Contributions
- [`@james-stacklabs`](https://github.com/james-stacklabs): Proposed Cloudflare `Server-Timing` RTT subtraction and chunked uploads ([#17](https://github.com/picogeeks/blip/pull/17))

### Issues
- [`@UncleSpellbinder`](https://github.com/UncleSpellbinder): Reported `blip` not on `PATH` after `install.sh`, prompting automatic multi-shell `PATH` setup ([#33](https://github.com/picogeeks/blip/issues/33))
- [`@Mshmaitelly`](https://github.com/Mshmaitelly): Requested responsive `HISTORY` column expansion on wide terminals ([#37](https://github.com/picogeeks/blip/issues/37))

## [v0.9.0] - 2026-12-22

### Added
- **Adaptive Multi-Stream Engine ([#29](https://github.com/picogeeks/blip/issues/29), [#30](https://github.com/picogeeks/blip/pull/30)):** Time-bounded transfers (`Quick 4s` / `Standard 8s` / `Extended 12s`) with dynamic `2`–`8` parallel streams, 100ms atomic sampling, warmup exclusion, and 10% trimmed mean.
- **Static Linux `musl` Release Binaries ([#27](https://github.com/picogeeks/blip/issues/27), [#28](https://github.com/picogeeks/blip/pull/28)):** Zero runtime glibc dependencies on Linux `x86_64` and `aarch64`.
- **Cross-Platform Benchmark Harness (`scripts/benchmark.py`):** Added interleaved benchmark script and manual GitHub Actions gigabit benchmark workflow comparing `blip` against `speedtest`, `networkQuality`, `fast`, and `librespeed-cli`.

### Fixed & Improved
- Documented multi-gigabit safety cap behavior and `<v0.9.0` single-stream limitations in `README.md` ([#31](https://github.com/picogeeks/blip/pull/31)).

## [v0.9.0-alpha.2] - 2026-12-21 *(Pre-release)*

### Fixed
- Resolved a 100% CPU spin in the TUI after upload completion by returning `ConnectionAborted` instead of `Interrupted` when stopping upload workers.

## [v0.9.0-alpha.1] - 2026-12-21 *(Pre-release)*

### Added
- First pre-release of the adaptive multi-stream engine, duration-based presets (`4s`/`8s`/`12s`), and `scripts/benchmark.py` resource/accuracy harness.
- Fixed upload burst skew, bounded loaded-latency probe cleanup, and added phase timing instrumentation.

## [v0.8.2-rc.1] - 2026-12-21 *(Pre-release)*

### Fixed
- Switched Linux release binaries to static `musl` builds (`x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`) for compatibility with older glibc distributions ([#27](https://github.com/picogeeks/blip/issues/27)).

## [v0.8.1] - 2026-12-21

### Fixed
- Fixed Homebrew formula binary permissions (`chmod 0755`) and shipped static pre-rendered `blip.1` man pages in release archives ([#26](https://github.com/picogeeks/blip/pull/26), reported in [#25](https://github.com/picogeeks/blip/pull/25) by `@VasylRomanets`).
- Updated Quick Start documentation and demo GIFs for macOS, Linux, and Windows installers.

### Contributions
- [`@VasylRomanets`](https://github.com/VasylRomanets): Reported and proposed `chmod 0755` executable permission fix for the Homebrew formula binary ([#25](https://github.com/picogeeks/blip/pull/25))

## [v0.8.0] - 2026-12-20

### Added
- **Native Windows Support ([#22](https://github.com/picogeeks/blip/issues/22), [#24](https://github.com/picogeeks/blip/pull/24)):** Prebuilt `blip-windows-x86_64.exe` binaries, native `windows-latest` CI, PowerShell installer (`install.ps1`), and native Windows `ping`, `netsh` interface/VPN detection, `clip` clipboard copy, and browser launcher.
- **Connection Quality Metrics ([#18](https://github.com/picogeeks/blip/issues/18), [#19](https://github.com/picogeeks/blip/pull/19)):** Expanded idle HTTP latency probes to 10 (min/median/max RTT and intra-run jitter), hybrid ICMP/HTTP packet loss, and concurrent loaded latency probes during download and upload with automatic SQLite schema migration.
- **Cron & Edge-Node Consistency ([#20](https://github.com/picogeeks/blip/issues/20), [#21](https://github.com/picogeeks/blip/pull/21)):** Added `--expect-edge <IATA>` Anycast drift checks and `--history --server <id-or-IATA>` filtering, plus cron documentation and `blip(1)` man page updates.

### Fixed & Improved
- Embedded exact git tag versions into release binaries via `BLIP_BUILD_VERSION`.

## [v0.8.0-rc.3] - 2026-12-20 *(Pre-release)*

### Added
- Added native Windows support, Windows CI/release pipeline jobs, `install.ps1`, and ASCII translations for `🎨` and `★` ([#22](https://github.com/picogeeks/blip/issues/22)).

## [v0.8.0-rc.2] - 2026-12-20 *(Pre-release)*

### Added
- Added `--expect-edge`, `--history --server`, and cron/man page documentation ([#20](https://github.com/picogeeks/blip/issues/20), [#21](https://github.com/picogeeks/blip/pull/21)).

## [v0.8.0-rc.1] - 2026-12-20 *(Pre-release)*

### Added
- First pre-release of idle latency distribution, jitter, loaded latency, hybrid ICMP/HTTP packet loss, and exact tag version embedding ([#18](https://github.com/picogeeks/blip/issues/18)).

## [v0.7.5] - 2026-12-19

### Changed
- Configured dedicated GitHub Actions deployment environments for crates.io, npm, and Homebrew releases.

## [v0.7.4] - 2026-12-19

### Fixed
- Switched HTTP transfer timeouts to idle read/write timeouts so slower links can complete tests cleanly ([#14](https://github.com/picogeeks/blip/issues/14), [#15](https://github.com/picogeeks/blip/pull/15), thanks `@evert-arias`).
- Expanded package manager installation documentation in `README.md`.

### Contributions
- [`@evert-arias`](https://github.com/evert-arias): Switched HTTP transfer timeouts to idle read/write timeouts for slower connections ([#15](https://github.com/picogeeks/blip/pull/15))

### Issues
- [`@evert-arias`](https://github.com/evert-arias): Reported speed test timeout failures on slow connections ([#14](https://github.com/picogeeks/blip/issues/14))

## [v0.7.3] - 2026-12-19

### Fixed
- Included `assets/blip.svg` in the crates.io package manifest and fixed relative `./` package paths during npm publishing.

## [v0.7.2] - 2026-12-19

### Added
- Added multi-channel distribution packaging for crates.io (`cargo install blip-speedtest`), npm (`@picogeeks/blip-speedtest`), and Homebrew (`picogeeks/tap/blip-speedtest`).

## [v0.7.1] - 2026-12-19

### Added
- Added flexible country name/code matching (`--country`), custom server definitions in `~/.blip/config.json`, and direct `--server <url>` endpoint resolution.

## [v0.7.0] - 2026-12-18

### Added
- **Multi-Server & Country Selection:** Added built-in nodes, cached LibreSpeed catalog, `[G]` server picker modal, `--server`, `--country`, and `--list-servers` (requested in [#13](https://github.com/picogeeks/blip/issues/13) by `@Utaku08`).
- **Compact `80×24` Terminal Support:** Lowered minimum terminal guard to `80×24` with a `btop`-style undersized warning screen.
- **Linux Desktop Integration:** Added custom SVG icon and `--install-desktop` / `--uninstall-desktop` `.desktop` launcher support (suggested in [#13](https://github.com/picogeeks/blip/issues/13) by `@Utaku08`).

### Fixed
- Reserved equalizer column width in the TUI header to prevent horizontal layout shifts during tests.

### Issues
- [`@Utaku08`](https://github.com/Utaku08): Requested multi-server / country selection and Linux `.desktop` application menu entry ([#13](https://github.com/picogeeks/blip/issues/13))

## [v0.6.3] - 2026-12-17

### Added
- Persisted TUI preferences (payload size, theme, privacy mode, trends mode) in SQLite (`preferences` table).

### Changed
- Changed default payload preset to Medium (`50 MB`) and muted history timestamp styling.

## [v0.6.2] - 2026-12-17

### Added
- Added `CONTRIBUTING.md`, `SECURITY.md`, GitHub issue templates, and static TUI preview assets.

### Fixed & Improved
- General TUI visual polish and refreshed README demo GIFs.

## [v0.6.1] - 2026-12-16

### Fixed
- Made the GitHub Actions release workflow idempotent when re-running tags.

## [v0.6.0] - 2026-12-16

### Added
- **Complete Rust Rewrite:** Rewrote `blip` from Python to a fast, self-contained Rust binary (`ratatui` + `crossterm` + `ureq`/`rustls` + bundled `rusqlite`) with zero runtime system library dependencies.
- **CLI Formats & Man Page:** Replaced `--run` with `--cli`, `--simple`, `--csv`, `--json`, and `--format`, and added the `blip(1)` man page (`--man` and `install.sh` support).
- **Theme Presets & Braille Trends:** Added built-in color themes (`[C]` / `--theme`), `btop`-style braille trend sparklines, and centered theme-aware terminal-size guard.
- **Maturin PyPI Wheels:** Switched Python packaging to `maturin` binary wheels.

## [v0.5.4] - 2026-12-15

### Changed
- Replaced asterisks with shaded redaction bars (`░`) in TUI Privacy Mode (`[P]`).

## [v0.5.3] - 2026-12-15

### Added
- Upgraded `SPEED TRENDS` to `btop`-style 2-samples-per-cell braille sparklines, live trend updates while testing, and `[T]` Latency & Jitter view toggle with relative min-max scaling.

### Fixed
- Fixed TUI layout alignment and preserved `db_path` for post-test history reloads.

## [v0.5.2] - 2026-12-08

### Changed
- Refined the update popup to gate release notes cleanly and invert reminder opt-in behavior.

## [v0.5.1] - 2026-12-07

### Fixed
- Unified ANSI Shadow logo rendering and automatic Unicode capability detection across TUI and CLI modes.

## [v0.5.0] - 2026-12-06

### Added
- Added interactive TUI update popup (`[U]`) with one-key copy upgrade command and open release page actions.

## [v0.4.0] - 2026-12-04

### Added
- Added `--doctor` runtime, terminal, TLS, DNS, endpoint, SQLite, and config diagnostics ([#5](https://github.com/picogeeks/blip/pull/5)).
- Added `~/.blip/config.json` configuration support, `--no-unicode` ASCII mode, and in-flight test cancellation (`Esc` / `Ctrl+C`) ([#4](https://github.com/picogeeks/blip/pull/4)).

## [v0.3.0] - 2026-12-04

### Added
- Added background GitHub Releases update checker with 24h local cache (`~/.blip/update.json`), `--check-update`, and automatic skip for source checkouts ([#3](https://github.com/picogeeks/blip/pull/3)).

## [v0.2.0] - 2026-12-03

### Added
- Added automated PyPI publishing for stable releases and fenced README wordmark formatting.

## [v0.1.2] - 2026-12-03

### Improved
- Added branded `install.sh` output, post-install guidance, uninstall documentation, and a linked table of contents in `README.md`.

## [v0.1.1] - 2026-12-03

### Fixed
- Fixed TLS certificate bundle verification in frozen standalone binaries.

## [v0.1.0] - 2026-12-03

### Added
- Initial public release of `blip` (Python TUI + CLI internet speed test and SQLite history monitor with Cloudflare backend, Privacy Mode, standalone installer, and `--history` CLI mode).

## [v0.1.0-rc3] - 2026-12-03 *(Pre-release)*

### Changed
- Folded `install.sh` verification into the release verification pipeline.

## [v0.1.0-rc2] - 2026-12-03 *(Pre-release)*

### Fixed
- Fixed executable permission bit in the standalone installer and lowered Linux `aarch64` glibc baseline for frozen builds.

## [v0.1.0-rc1] - 2026-12-03 *(Pre-release)*

### Added
- Initial release candidate with interactive terminal dashboard, ANSI Shadow logo, CLI mode (`--run`, `--history`, `--version`, `--help`), VHS demo GIFs, MIT license, and automated release pipeline.

## Contributors

Thanks to everyone who has helped shape `blip` through pull requests, bug reports, testing, and feature ideas.

### Pull Requests
- [`@evert-arias`](https://github.com/evert-arias) ([#15](https://github.com/picogeeks/blip/pull/15))
- [`@james-stacklabs`](https://github.com/james-stacklabs) ([#17](https://github.com/picogeeks/blip/pull/17))
- [`@VasylRomanets`](https://github.com/VasylRomanets) ([#25](https://github.com/picogeeks/blip/pull/25))
- [`@vinzify`](https://github.com/vinzify) ([#69](https://github.com/picogeeks/blip/pull/69), [#83](https://github.com/picogeeks/blip/pull/83))

### Issues & Feedback
- [`@Utaku08`](https://github.com/Utaku08) ([#13](https://github.com/picogeeks/blip/issues/13))
- [`@evert-arias`](https://github.com/evert-arias) ([#14](https://github.com/picogeeks/blip/issues/14))
- [`@RVC2020`](https://github.com/RVC2020) ([#23](https://github.com/picogeeks/blip/issues/23))
- [`@UncleSpellbinder`](https://github.com/UncleSpellbinder) ([#33](https://github.com/picogeeks/blip/issues/33), [#36](https://github.com/picogeeks/blip/issues/36))
- [`@Mshmaitelly`](https://github.com/Mshmaitelly) ([#37](https://github.com/picogeeks/blip/issues/37), [#62](https://github.com/picogeeks/blip/issues/62))
- [`@hjelev`](https://github.com/hjelev) ([#46](https://github.com/picogeeks/blip/issues/46))
- [`@Dragonsong3k`](https://github.com/Dragonsong3k) ([#52](https://github.com/picogeeks/blip/issues/52))
- [`@kyoto-aircon`](https://github.com/kyoto-aircon) ([#82](https://github.com/picogeeks/blip/issues/82))
- [`@vinzify`](https://github.com/vinzify) ([#86](https://github.com/picogeeks/blip/issues/86))
