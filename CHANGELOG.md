# Changelog

All notable changes to `blip` — including pre-releases — are documented in this file.

## [v0.11.1] - 2026-12-26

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
- **Upgraded `HISTORY` Browser:** Responsive columns, live in-memory test row with failed-state feedback, `[o]`/`[O]` sorting, `[f]`/`[/]`/`[Ctrl+F]` filtering with `@field:value` autocomplete (`@type:bloat`/`normal`) and `#id` jump.
- **Themes, Glyphs, & Help Overhaul:** 10 built-in themes (`[C]`), `[N]` glyph modes (`Unicode` / `Nerd Font` / `ASCII`), `[W]` text weight (`Crisp` / `Soft` / `Light`), and tabbed `[?]` Help & Guide (`Keys`, `Metrics`, `Tips & CLI`).
- **In-App Release Notes & Changelog (`[U]` / `--check-update --open` / `--changelog`):** View release notes directly in the update modal or CLI and open the GitHub Release page in one keypress.

### Fixed & Improved
- **Core Engine Accuracy & Reliability:**
  - Warm HTTP/1.1 keep-alive reuse for idle warmup + 10 latency probes and Cloudflare `Server-Timing` (`cfRequestDuration`) subtraction on idle and loaded RTTs.
  - Exact throughput timing snapshotted before worker teardown grace wait, incompressible upload payloads, throughput-scaled POST chunks (`512 KB`–`16 MB`), wire-drain stream scaling, and slow-start exclusion on early-capped multi-gigabit downloads.
  - Automatic HTTP packet-loss fallback when ICMP is 100% blocked, locale-agnostic Windows `ping` parsing, cancellable `LC_ALL=C` Unix `ping` (`20`/`25` probes), and lowest-metric Linux route selection.
  - `5s` loaded latency probe timeout with timeout tracking, Hyndman & Fan Type 7 linear-interpolated `p95`, true even-length medians, directional/mixed gateway diagnosis, and persisted/displayed loaded jitter.
- **Change Server Reliability:** Fixed Hetzner `StaticHttp` nodes (rate-limit-free `/` ping, `/1GB.bin` plain streaming download avoiding `416`/`429`, `speed.cloudflare.com/__up` upload with 64 KB `postman-echo.com` fallback), removed rate-limited `ovh-rbx`, fixed TUI server display race on startup and switching back to Cloudflare, persisted actual fallback `server_id`, and expanded country detection.
- **Cross-Platform Update Channels & CLI Polish:** Fixed Windows path detection and PowerShell upgrade command (`install.ps1`), added symlink canonicalization for Homebrew, added `pip` (virtualenv-safe), `uv`, `pnpm`, and `scoop` install channel detection, guarded headless Linux browser opens, and enclosed all `BLIP SUMMARY` rows inside auto-sized rounded borders.
- **Standalone Installer Hardening & Multi-Shell `PATH` Setup (`install.sh` / `install.ps1`):** Automatically and idempotently configures `PATH` across `bash`, `zsh`, `fish` (`conf.d/blip.fish`), and POSIX `sh` with `--no-modify-path` / `BLIP_NO_MODIFY_PATH` opt-out and clean `--uninstall` reversal ([#33](https://github.com/picogeeks/blip/issues/33)), plus single-quoted dotfile guards, atomic in-use binary upgrades, and hardened `wget`/TLS 1.2/`SHA256SUMS` verification.
- **Storage, Export, & Input Reliability:**
  - Owner-only local state permissions (`0700` on `~/.blip/`, `0600` on `history.db`, `update.json`, and `servers.json` on Unix), unique `create_new` atomic temp files, and a `5s` SQLite busy timeout for safer concurrent CLI/TUI runs.
  - Validated public LibreSpeed catalog endpoints, ping/gateway targets, and release URLs; bounded HTTP response reads; direct OS link and folder launchers; sanitized external metadata and release notes; spreadsheet-safe CSV formatting; and complete `--privacy` redaction of gateway IP and database paths in JSON output.
  - Escaped Linux `.desktop` launcher entries and least-privilege CI/release workflow permissions.
- **TUI Polish:**
  - Added a Privacy Mode-aware delete confirmation modal on `[D]` (`Y`/`Enter` confirm, `N`/`Esc` cancel) to prevent accidental history removal.
  - Added a subtle fixed-width sweeping status ellipsis (`480 ms`/step), startup network profile detection indicator, and `warn` amber status coloring while cancelling tests.
  - Required a routable IPv4 address for active split-tunnel VPN detection across Linux, macOS, and Windows (preventing false positives from idle/logged-out Tailscale Wintun adapters) and fixed ASCII privacy masking (`***`) for VPN labels under `--no-unicode`.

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
- Fixed Homebrew formula binary permissions (`chmod 0755`) and shipped static pre-rendered `blip.1` man pages in release archives ([#26](https://github.com/picogeeks/blip/pull/26)).
- Updated Quick Start documentation and demo GIFs for macOS, Linux, and Windows installers.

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
- Switched HTTP transfer timeouts to idle read/write timeouts so slower links can complete tests cleanly ([#15](https://github.com/picogeeks/blip/pull/15), thanks `@evert-arias`).
- Expanded package manager installation documentation in `README.md`.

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
- **Multi-Server & Country Selection:** Added built-in nodes, cached LibreSpeed catalog, `[G]` server picker modal, `--server`, `--country`, and `--list-servers`.
- **Compact `80×24` Terminal Support:** Lowered minimum terminal guard to `80×24` with a `btop`-style undersized warning screen.
- **Linux Desktop Integration:** Added custom SVG icon and `--install-desktop` / `--uninstall-desktop` `.desktop` launcher support.

### Fixed
- Reserved equalizer column width in the TUI header to prevent horizontal layout shifts during tests.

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
