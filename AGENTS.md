# AGENTS.md — `blip` (Rust) Terminal Bandwidth & Latency Monitor

## 1. Project Overview & Core Constraints
`blip` is a fast, self-contained Terminal User Interface (TUI) and CLI internet speed test and historical bandwidth monitor written in Rust (rewritten from the original Python implementation).

- **Crate Stack & Minimal Footprint:**
  - CLI: `clap` (derive) + `clap_complete` (shell completions with offline dynamic values)
  - TUI: `ratatui` + `crossterm`
  - Network/TLS: `ureq` + `rustls` (`rustls-native-certs` OS trust store + `webpki-roots` fallback + custom `--ca-cert` PEM + `ring` Ed25519 registry signature verification, zero OpenSSL)
  - Storage: `rusqlite` with `bundled` SQLite (no system `libsqlite3` dependency)
  - Serialization & Time: `serde`, `serde_json`, `chrono`, `dirs`, `ctrlc`
  - Keep binaries self-contained with zero runtime system library dependencies beyond libc/OS primitives.
- **Modular `src/` Architecture:**
  - `src/main.rs` — CLI entrypoint, config resolution, mode dispatch
  - `src/constants.rs` — Logos, glyphs, Unicode/ASCII translation, `SIZE_PRESETS`, `IATA_CITIES`, sparkline/progress bar renderers, `colo`/interface helpers
  - `src/theme.rs` — 10 built-in 256-color palettes + `no_color` fallback
  - `src/tls.rs` — Centralized `rustls` trust store (OS native CAs + `webpki-roots` fallback + `--ca-cert`/`BLIP_CA_CERT`/`SSL_CERT_FILE` PEM loader) and `ureq::AgentBuilder` helper
  - `src/bufferbloat.rs` — `blip Score`, suitability ratings, gateway diagnosis, and glossary
  - `src/export.rs` — CSV/JSON/Markdown export formatters, privacy masking, and atomic writes
  - `src/compare.rs` — Side-by-side run comparison (`--compare [A] [B]` & TUI `[X]`), `prev`/`latest`/ID resolution, throughput/latency/bloat/score/App Readiness/environment diffs, and Pretty/JSON/Markdown formatters with Privacy Mode parity
  - `src/completions.rs` — Shell completion generator (`--completions bash|zsh|fish|powershell` via `clap_complete`) and fast offline hidden `--complete <KIND>` callback for servers, countries, and saved runs
  - `src/config.rs` — `~/.blip/config.json` (`BLIP_CONFIG`) loader, atomic `save_custom_servers` / `upsert_custom_server` / `remove_custom_server`, and `CLI > env > config > default` precedence
  - `src/history.rs` — Thread-safe SQLite `HistoryStore` with idempotent migrations (stores `pinned_servers` and UI prefs)
  - `src/serve.rs` — Built-in pure-Rust HTTP/1.1 keep-alive `--serve` server (default `127.0.0.1:5210`, `--lan`, `--port`, auto 4-char pairing code / `--token` / `--no-auth`, connection/size caps, `100 ms` TUI monitor, and headless `--cli`/`--json`)
  - `src/servers.rs` — Offline Cloudflare fallback, Ed25519-signed verified registry (`~/.blip/verified_servers.json` + `.sig` via `ring`), cached community LibreSpeed catalog (`~/.blip/servers.json`), custom `config.json` servers, DNS Anti-SSRF guard, curated `Link` capacity tiers, smart `auto` URL probing, parallel RTT probes, and geo-aware `--fastest`
  - `src/engine.rs` — `SpeedTestRunner`, Cloudflare/LibreSpeed/StaticHttp/Blip speed test pipeline, clean `download-only` mode, auto-stretch data-usage tracking, RFC 5389 UDP STUN + loaded packet loss, native Windows `IcmpSendEcho`, saturation guard, macOS/Linux/Windows interface & VPN detection
  - `src/update.rs` — GitHub Releases update checker, release notes/embedded `CHANGELOG.md` extraction, `~/.blip/update.json` cache, cross-platform install channel detection, clipboard/browser helpers
  - `src/doctor.rs` — `--doctor` runtime, terminal, TLS, DNS, endpoint, SQLite, config, and update cache diagnostics
  - `src/cli.rs` — Headless `--cli` (`--simple`, `--csv`, `--json`, `--format`, `--bufferbloat`, `--download-only`), `--history`, `--compare`, `--export`, `--list-servers` (`--trusted-only`, `--all`, `--ping`), `--server-add`/`--server-remove`/`--server-pin`/`--server-unpin`, `--changelog`, `--explain`, and `--check-update` (`--copy`, `--open`) output
  - `src/tui.rs` — `BlipTuiApp` (`ratatui` + `crossterm` dashboard, live-RTT `[G]` Server Picker + inline custom server editor, modals, and event loop)
  - `src/tests.rs` — Unit & offline mock-HTTP tests (`#[cfg(test)]`)
  - `registry/` — Curated verified server seed list (`sources.json`) and registry/signing documentation (`README.md`), published daily to GitHub Pages by `scripts/check_server_registry.py` + `.github/workflows/server-registry.yml`
  - `blip-bench/` — Self-contained 3-Stage Benchmark Suite (`stage1_synthetic.py`, `stage2_netem.py` with `blip --serve` + `2.5 Gbps` `iperf3 -P 16` & `netem` preflight, `stage3_field.py`, `publish_ci_ledger.py` with per-phase timings & `same_runner_baseline`, `README.md`)
  - `scripts/verify_release.py` — Offline + optional `--live` end-to-end verifier for version/doc parity, all 10 update channels, changelog, and server switching (runs in CI on macOS, Linux, and Windows)
  - `scripts/bump_version.py` — Single-command release version bumper across `Cargo.toml`, `pyproject.toml`, `npm/blip/package.json`, and `README.md`
- **Non-Blocking UI & Thread Safety:**
  - All network I/O (`fetch_network_meta`, `run_test`, `check_for_update`, server catalog refresh) must run in background `std::thread::spawn` threads and communicate via `Arc<Mutex<...>>` or `std::sync::mpsc` channels.
  - Guard all shared UI/telemetry state in `SpeedTestRunner` with `Arc<Mutex<RunnerState>>` and cancellation with `Arc<AtomicBool>`.
  - Guard all SQLite operations in `HistoryStore` with `Arc<Mutex<Connection>>`.
- **Supported Platforms:** All features must work across **macOS and Linux** (`x86_64` and `aarch64` / `arm64`) and **Windows** (`x86_64`).
- **TUI & CLI Mode Awareness:** `blip` supports both an interactive TUI and non-TUI CLI modes (`--cli`, `--simple`, `--csv`, `--json`, `--format`, `--bufferbloat`, `--history`, `--compare`, `--export`, `--list-servers`, `--doctor`, `--check-update`, `--changelog`, `--explain`). When adding or modifying a TUI feature, evaluate whether a corresponding CLI option should also be added or updated (keeping `--json`, `--privacy`, `--no-color`, `--no-unicode`, and `--db` consistent where applicable).
- **Doc & Surface Sync Checklists:**
  - **TUI / CLI / Preference / Engine Changes:** Update every affected surface in the same PR: `[?]` Help modal (`src/tui.rs`), `man/blip.1`, `README.md`, `docs/methodology.md` (body + Section 6 if engine math changed), `CHANGELOG.md`, and `AGENTS.md`.
  - **Releases & `picogeeks` Sync:** Use `scripts/bump_version.py <X.Y.Z>`, pass `scripts/verify_release.py` (enforced in CI), regenerate `docs/benchmarks/index.html` when CI benchmarks change, and follow the global `picogeeks-release` skill (including the mandatory `picogeeks` release note after the GitHub tag publishes).

---

## 2. Visual Identity & Color System
`blip` uses a high-contrast semantic color palette (256-color indices with `--no-color` / `NO_COLOR` reset fallbacks in `TuiColors::from_theme()`):

| Role | Default 256-Color | Semantic Role |
| :--- | :---: | :--- |
| `accent` | `74` (Slate Sky) | Interface, VPN, Edge Node, borders, active UI accents, signature URL |
| `down` | `114` (Soft Mint) | Download card, download throughput, download sparkline, active download phase |
| `up` | `140` (Dusty Violet) | Upload card, upload throughput, upload sparkline, active upload phase |
| `warn` | `179` (Muted Amber) | Latency/Ping card, active ping phase, Privacy Mode alerts, `[B] ◆ Bloat` badges |
| `muted` | `246` (Slate Gray) | Field labels, inactive bars, secondary metadata, borders/headers |
| `select_fg` / `select_bg` | `254` on `237` | Selected row highlight in `HISTORY` |
| `white` | `252` (Soft White) | Idle logo, `CONNECTION PROFILE` box border, ISP/Location text |

### Branding & Header Signature
- **Logo:** Compact 5-row ANSI Shadow wordmark (`██╗`, `██║`, `██████╗`, `╚═════╝`) at top-left.
  - Animated status dot (`UNICODE_LOGO_DOTS = ["·", "▪", "■", "▪"]`) replaces `●` while testing.
  - 3-row animated equalizer (`pulse_bars()`) renders beside the logo during active tests (`info_x = margin + 24`, shifting `meta_x` to `info_x + 5`).
- **Creator Signature:** Rendered directly beneath the logo on row 6:
  - `by picogeeks` in `muted`.
  - Do not remove, alter, or relocate this signature unless explicitly instructed.
- **Update Badge:** When a newer release is known, a right-aligned `↑ vX.Y.Z available · [U] upgrade` badge renders on row 6 in `warn | BOLD`. It is skipped when the terminal is too narrow (`width > 30 + badge_len`).

### ASCII Fallback
- **Two logo designs only:** `LOGO_UNICODE` and `LOGO_ASCII` in `src/constants.rs`; `build_logo_lines()` renders both for the TUI and CLI.
- `--no-unicode` (or `BLIP_NO_UNICODE=1`) switches boxes, bars, sparklines, arrows, the wordmark, and decorative glyphs to ASCII. `--unicode` forces Unicode back on.
- `terminal_supports_unicode()` returns `false` when `TERM=dumb`, otherwise `true`.
- `set_unicode()` must run once in `main()` before drawing. `to_ascii()` translates decorative characters when Unicode mode is off.
- Use `glyph("heart")` / `glyph("lock")` / `glyph("theme")` so layout offsets match the active ASCII or Unicode string.

---

## 3. Layout Architecture & Terminal Resizing
All box borders use `BorderType::Rounded` (`╭─╮│╰─╯`) in Unicode mode and `BorderType::Plain` in ASCII mode.

1. **Terminal Dimension Guard (`min_w = 80`, `min_h = 24`):**
   - If `width < 80` or `height < 24`, render a `btop`-style centered rounded box respecting the active theme:
     - `Terminal size too small:` (`warn | BOLD`)
     - `Width = {w}  Height = {h}` (undersized dimension in `warn | BOLD`, valid dimension in `down | BOLD`)
     - `Needed for current config:` / `Width = 80    Height = 24` (`white | BOLD`)
   - Compact fallback for tiny terminals (`width < 42 || height < 9` or `height < 3`).
2. **Header (6 rows):**
   - Left: 5-row logo + row 6 signature.
   - Center: Optional `🔒 PRIVACY MODE ACTIVE` banner or `v{VERSION} • 🎨 {theme}`, subtitle, `Interface`, `VPN`, `Duration`.
   - Right (when `width >= 94`): 5-line top-right header box (`28`–`38` cols): defaults idle to `LINK HEALTH · #<id>` (selected run's Score/loss, loaded bloat/`p95`, steady-state min–max speed range), cycles `Health -> Latency (P/J) -> Speed (↓/↑)` via `[T]`, and switches during active tests to `LIVE QUALITY` (real-time loaded-latency sparkline, streams, loss, transferred MB/countdown; `[T]` peeks at history mid-test).
3. **Two-Column Profile Split (`h=6`):**
   - Left (`CONNECTION PROFILE`, `white` border): `ISP` (with ASN), `Location`, `Interface` + `LAN` IP, `VPN`.
   - Right (`EDGE & ROUTE`, `accent` border): `Node` (`IATA (City, CC)`), `Server`, `Protocol` (`HTTP/1.1 • TLS 1.3`), `Public IP` (compact responsive dual-stack `IPv4 • IPv6` on wide terminals or `IPv4 (+IPv6)` on narrow `80`-col terminals; identical single-IP display on single-stack links).
   - **Rule:** Never display `"None"` or `"N/A"` for `VPN` when inactive — leave the value blank.
4. **Metric Cards (`h=4`):**
   - Three equal-width cards: `LATENCY` (`warn`), `DOWNLOAD (Xs)` (`down`), `UPLOAD (Xs)` (`up`).
   - During testing, prefix the active phase's card title with `▸ ` and bold its border.
5. **Progress Bar & Status:**
   - Sub-character precision horizontal bar using eighth-blocks (`H_EIGHTHS`) + `░` track via `render_thick_bar()`.
   - Renders 2 rows tall (`thick_rows = 2`) when `height >= 30`, and 1 row tall when `27 <= height < 30`.
   - Render the percentage (`pct`) only on the bottom row (`r + 1 == thick_rows`).
   - Live status line immediately below with `◉` (testing) or `●` (idle/done).
6. **History Browser:**
   - Summary stats bar (`Runs`, `Avg ↓`, `Avg ↑`, `Peak ↓`).
   - Responsive color-coded columns including `#`, `Date & Time`, `Ping`, `Jitter`, `↓ Down`, `↑ Up`, `↓/↑ MB`, `↓/↑ Bloat`, `Loss`, `Hint`, and `Score`.
   - Bottom preview bar showing selected run's ISP, Edge Node, Interface, and active VPN.
7. **Detail Modal (`render_detail_modal`):**
   - Triggered via `[Enter]`, centered overlay (`Clear` + `Block`) showing full metadata including Public IP (or `Public IPv4` + `Public IPv6` on dual-stack), optional wrapped `Note` band, payload sizes, loaded latency distribution, `App Readiness`, gateway diagnosis, `[←/→]` stepping, `[N]` Note, `[E]` Export, and `[P]` Privacy.

---

## 4. Network Engine & Data Schema

### Speed Test Pipeline
- **Duration Presets (`SIZE_PRESETS`):**
  1. `Quick (4s)`: 4s/phase (safety cap 500 MB down / 250 MB up; legacy `--size 25`)
  2. `Standard (8s)` (Default): 8s/phase (safety cap 1,000 MB down / 500 MB up; legacy `--size 50`)
  3. `Extended (12s)`: 12s/phase (safety cap 2,000 MB down / 1,000 MB up; legacy `--size 100`)
- **Primary Target (`speed.cloudflare.com`):**
  - Metadata: `GET /meta` (extracts `asn`, `asOrganization`, `city`, `region`, `country`, `clientIp`, `colo`), plus a zero-packet kernel route check and `1.5s` complementary-family probe (`1.1.1.1/cdn-cgi/trace` or `[2606:4700:4700::1111]/cdn-cgi/trace`, falling back to `api4/api6.ipify.org`) to capture dual-stack `ipv4` + `ipv6` (skipped on local/LAN/VPN `blip --serve` targets). Also parses `cf-ray` response headers during tests to keep `colo_code` exact.
  - Latency & Loss: Warm keep-alive `GET /__down?bytes=0` warmup + 16 paced (`>=50 ms`) timed requests with Cloudflare `Server-Timing` (`cfRequestDuration`) subtraction, plus concurrent RFC 5389 UDP STUN packet loss (`stun.cloudflare.com:3478`, `200`/`400` packets → `0.5%`/`0.25%` precision) + loaded UDP loss (`down_loss_pct`/`up_loss_pct`), falling back cleanly to OS ICMP (native Win32 `IcmpSendEcho` on Windows, `LC_ALL=C` `ping` on Unix for `50`/`100` probes at `0.1s` with `0.2s` fallback) and HTTP probe loss.
  - Download & Upload: Adaptive multi-stream (`2 -> 4 -> 6 -> 8 -> 12 -> 16` streams, or fixed `--streams N`) time-bounded transfers (`Methodology M3`) with `1 MB` I/O buffers, Stage-0/Stage-1 synced warmup, `50 -> 100 -> 250 MB` Cloudflare download chunks, download-hinted upload start (`2` streams / `128 KB` on `<500 Mbps`, `4` streams / `512 KB–1 MB` on `>=500 Mbps` / `>=2 Gbps`, plus un-diluted `1.8s` + `3.0s` upload scale checks), auto-stretched ceilings on `>=1 Gbps` links unless `--max-bytes` is explicit, 10% trimmed mean on download, incompressible `xorshift64` upload payloads (`128 KB–24 MB` staggered chunks) scored via OLS regression on server-confirmed (`HTTP 200 OK`) chunk arrivals, a 6-worker fixed-cadence overlapped loaded-latency probe pool (`150 ms`/`100 ms`, `5s` timeout, Hyndman & Fan Type 7 `p95`), `--plan` ≥75% bufferbloat saturation guard, and single-process streaming gateway pings.
- **Built-in `StaticHttp` Nodes & Automatic Fallback (on HTTP 403 / WAF block):**
  - Built-in Hetzner nodes (`hetzner-*`) ping `https://{host}/` (avoiding `*.bin` `limit_req` 429s), download `https://{host}/1GB.bin` via plain streaming `GET` (auto-capped to 4 streams, `blip/{VERSION}` UA), and upload via `https://speed.cloudflare.com/__up` (disclosed via `upload_server`, falling back to 64 KB `postman-echo.com/post` chunks on HTTP 403).
  - Automatic Cloudflare-403 fallback uses `ipinfo.io/json`, `nbg1-speed.hetzner.com/` ping, `nbg1-speed.hetzner.com/1GB.bin` streaming download, and 64 KB `postman-echo.com/post` upload, recording actual `TestResult::server_id` (`"hetzner-nbg1"`).

### Interface, VPN & Edge Normalization
- **Interface vs. VPN Decoupling (`detect_local_interface`):**
  - Inspect `/proc/net/route` (lowest-metric default route) & `/sys/class/net` (Linux) or `route -n get 1.1.1.1` & `ifconfig` (macOS) or `netsh`/`ipconfig` (Windows).
  - Separate physical interfaces (`en*`, `eth*`, `wl*`, `wwan*`) from tunnel interfaces (`VPN_PREFIXES`).
  - Maintain backwards compatibility with older DB rows formatted as `"Wi-Fi (en0) + VPN(utun0)"` via `split_legacy_iface_vpn()`.
- **Edge Node Coercion (`parse_colo_info`):**
  - Cloudflare's `colo` field may arrive as a JSON object, JSON/Python-dict string, or a 3-letter IATA string. Always normalize into `(iata_code, "IATA (City, CC)")` using `iata_city()` as a fallback lookup table.

### SQLite Storage (`~/.blip/history.db`)
- Table `results`: `id`, `tested_at`, `ping_ms`, `download_mbps`, `upload_mbps`, `isp`, `location`, `ip`, `ip_v6`, `iface`, `vpn`, `down_mb`, `up_mb`, `edge`, `server`, `jitter_ms`, `packet_loss_pct`, `ping_min_ms`, `ping_max_ms`, `loss_source`, `down_latency_ms`, `up_latency_ms`, `bufferbloat_grade`, `down_lat_mean_ms`, `down_lat_p95_ms`, `down_lat_max_ms`, `down_lat_jitter_ms`, `up_lat_mean_ms`, `up_lat_p95_ms`, `up_lat_max_ms`, `up_lat_jitter_ms`, `gw_idle_ms`, `gw_down_ms`, `gw_up_ms`, `diagnosis`, `note`, `down_min_mbps`, `down_max_mbps`, `up_min_mbps`, `up_max_mbps`, `download_stream_count`, `upload_stream_count`.
- Table `preferences`: `key`, `value` (persists TUI `size`, `privacy`, `theme`, `trends_mode`, `server`, `glyphs`, `text_weight`, `speed_unit`).
- Any new columns must be added via idempotent `ALTER TABLE` checks in `HistoryStore::init_and_migrate()` so existing user databases upgrade seamlessly. The TUI polls `PRAGMA data_version` every ~1.5s when idle (`HISTORY` / Details) to sync concurrent sessions without disturbing active tests or edit/delete/export modals.

### Update Check & Changelog (`~/.blip/update.json`, `CHANGELOG.md`)
- Checks GitHub Releases for the latest stable tag via `/releases/latest` redirect (`.redirects(0)`), falling back to the REST API.
- Fetches release notes rate-limit-safely in priority order: `RELEASE_NOTES.md` GitHub Release asset → `raw.githubusercontent.com/.../CHANGELOG.md` → GitHub REST API `body`, with `CHANGELOG.md` embedded via `include_str!("../CHANGELOG.md")` for `--changelog` and up-to-date views (`effective_release_notes_and_url()` never mislabels an older tag's notes as the installed version).
- Detects install channel via canonicalized executable path across `homebrew`, `pipx`, `uv`, `npm`/`pnpm`, `scoop`, `aur`, `cargo`, `pip` (venv + user + Windows Store), `source`, and `standalone` (OS-aware `install.sh` / `install.ps1`).
- Result is cached atomically (`.tmp` + `fs::rename`); default TTL is 24h (`BLIP_UPDATE_INTERVAL`, `BLIP_NO_UPDATE_CHECK=1`, `--no-update-check`; dev overrides `BLIP_UPDATE_FAKE_LATEST`, `BLIP_UPDATE_FAKE_CHANNEL`, `BLIP_UPDATE_FAKE_NOTES`).
- The app **notifies only** — never downloads or replaces itself. Clipboard/browser helpers (`copy_to_clipboard()`, `open_url()`) fail soft (and `open_url()` guards headless Linux without `DISPLAY`/`WAYLAND_DISPLAY`).
- Passive CLI notices read cache only (`network = false`) and write to `stderr` in `--cli` pretty mode so `--json`/`--csv`/`--simple` stay clean.

### Configuration (`~/.blip/config.json`)
- Optional defaults: `size`, `duration`, `streams`, `max_bytes`, `plan_down_mbps`, `plan_up_mbps`, `privacy`, `color`, `unicode`, `db`, `ca_cert`, `update_interval`, `theme`, `server`, `country`, `servers`. `BLIP_CONFIG` overrides the path.
- Precedence: **CLI flag > environment variable > config file > built-in default** (`resolve_settings()`).
- `load_config()` must never panic/error out: unknown or invalid keys are returned as issues, printed on `stderr` by `main()`, and skipped. The same issues feed `--doctor`.
- Tests must never read the live config; pass an explicit temp path.

### Diagnostics (`--doctor`)
- `run_doctor()` prints `[ ok ]` / `[warn]` / `[fail]` / `[skip]` checks (or JSON `{"ok", "checks", "config_issues"}`) and exits `1` if any check fails.
- `--offline` skips DNS and endpoint probes. Doctor must never fetch ISP or public-IP metadata.

---

## 5. Privacy Mode & Keybindings
- **Privacy Mode (`[P]`):** Must redact PII across **all** surfaces (centralized in `src/constants.rs`):
  - TUI visual: `░░░░░░░░░░░░` / `░░░░░░░░░░░░ (AS░░░░░)` / `░░░.░░░.░░░.░░░` / `Wi-Fi (░░░)` / `░░░` (active VPN only) / `░░░ (░░░░░░░░░░)` (ASCII fallback maps `░` → `*`).
  - JSON (`--json`, `.json`): `null` for redacted PII fields; keeps media type in `iface` (e.g. `"Wi-Fi"`).
  - CSV (`--csv`, `.csv`): blank `""` for redacted PII fields; keeps media type in `iface`.
  - Markdown (`.md`): `` `******` `` (backtick-wrapped to avoid CommonMark emphasis issues).
  - Pretty CLI text: `******` (and `Wi-Fi (******)`).
- **Keybindings:**
  - `R`: Start speed test (ignored if already running)
  - `B`: Start bufferbloat soak test (`◆` icon + gateway diagnosis)
  - `S`: Cycle duration preset (`Quick (4s)` → `Standard (8s)` → `Extended (12s)`)
  - `Enter`: Open run details modal (`Esc`/`Enter`/`Q`/`C` close; `X` compare; `Space` pin baseline; `N` note; `E` export)
  - `N`: Add / edit note on selected run (`HISTORY` & Details; `←`/`→`/`Home`/`End`/`Del`, `Ctrl+Y` copy, `Ctrl+U` clear; keeps draft open if saving fails)
  - `Space` / `X`: Check/highlight baseline run (`Space`; same row clears, second row opens `COMPARE #A vs #B` immediately; closing keeps first selection and parks cursor on second row unselected); `X` opens quick compare from `HISTORY` or Details (`←`/`→` step B, `↑`/`↓` highlight & scroll rows, `S` swap A↔B, `Y` copy MD, `P` privacy)
  - `↑` / `↓`: Browse history rows (`←` / `→` also step runs inside modal)
  - `o` / `O`: Cycle sort column / reverse sort direction in `HISTORY`
  - `f` / `F` / `/` / `Ctrl+F`: Filter `HISTORY` (free text, `#id`, `@field:value` with `Tab` autocomplete, `@type:bloat`/`normal`, `@note:<q>`/`@note:*`)
  - `E`: Open Export Preview modal (`CSV`/`JSON`/`Markdown`, Markdown rendered visually with `[R]` Raw toggle, scope `1-3`, `[S]` save, `[Y]` copy, `[P]` privacy)
  - `G`: Open Server / Country picker modal (live filter, `Ctrl+R` refresh, `Ctrl+U` clear)
  - `Esc`: Cancel running test; close modals; dismiss failed live row
  - `U`: Open Update / Release Notes modal (`[C]` copy, `[O]`/`Enter` open, `[D]` Highlights/Details, `[R]` remind)
  - `T`: Cycle top-right header (`Health` → `Latency` → `Speed`; peeks history during `LIVE QUALITY`)
  - `C`: Cycle color theme (`THEME_ORDER`, 10 themes)
  - `Y`: Cycle glyph mode (`Unicode` / `Nerd Font` / `ASCII`, persisted in `preferences`)
  - `W`: Cycle text weight (`Crisp` / `Soft` / `Light`, persisted in `preferences`)
  - `M`: Toggle speed units (`Mbps` / `Auto`, persisted in `preferences` as `speed_unit`)
  - `P`: Toggle Privacy Mode
  - `D`: Delete selected run from SQLite (opens confirmation modal; `Y`/`Enter` confirm, `N`/`Esc` cancel)
  - `Ctrl+K` / `Ctrl+P` / `Ctrl+/`: Open Spotlight universal search & command palette (actions, 10 themes w/ live preview, settings, servers, runs, help; `Tab` / `>`/`@`/`#`/`?` scopes)
  - `?`: Open tabbed Help & Guide (`Keys`/`Metrics`/`Tips & CLI`; `/` or `Ctrl+F` fuzzy-filters active tab in place with per-tab counts)
  - `Q`: Quit application

---

## 6. Verification & Testing Guardrails (For Coding Agents)
- **Never Launch Full TUI in Non-Interactive Shells:** Do **not** execute `cargo run` or `./target/release/blip` without flags in a headless/non-TTY agent subshell—raw mode / alternate screen setup will fail or block waiting on terminal input.
- **Mandatory Build & Test Verification:**
  - Run `cargo test` and `cargo clippy --all-targets -- -D warnings` after any code change and verify zero warnings.
  - Run `cargo build --release` when verifying release artifacts.
  - Run `python3 scripts/verify_release.py` (offline mock-server + all 10 update channels; pass `--live` for live Cloudflare/Hetzner/LibreSpeed checks).
  - Smoke-test CLI modes safely using `./target/release/blip --doctor --offline --no-color` and `./target/release/blip --history --json --db /tmp/blip-test.db`.
  - Benchmark engine accuracy via `python3 blip-bench/stage1_synthetic.py --assert` (Stage 1 synthetic gate), `sudo python3 blip-bench/stage2_netem.py --assert` (Stage 2 Linux kernel `tc netem` vs `iperf3`/`irtt`), and `python3 blip-bench/stage3_field.py` (Stage 3 multi-CLI comparison; local outputs in `benchmarks/` are gitignored).
- **Update Checker & Doctor Tests Must Be Offline:**
  - Unit tests must never hit the network or touch `~/.blip/history.db`, `~/.blip/config.json`, or `~/.blip/update.json`. Always use `tempfile::TempDir`, local `TcpListener` mocks, and `--offline` for `run_doctor()`.
- **Cancellation Guardrail:**
  - Cancellation via `cancel_flag` must abort between chunks/reads, never save a partial run, and exit `--cli` with code `130`.
- **Row-Budget Check (`80x24` Minimum):**
  - At `height = 24` (`top_pad = 0`, `thick_rows = 1`, `show_preview = false`), the vertical layout (`6` header + `6` profile + `4` cards + `2` progress/status + `1` footer = `19` rows) leaves `5` rows for `HISTORY` (`2` visible history rows).
