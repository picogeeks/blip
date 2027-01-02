```text
██╗     ██╗ ●
██║     ██║██╗██████╗
██████╗ ██║██║██╔══██╗
██████╔╝██║██║██████╔╝
╚═════╝ ╚═╝╚═╝██╔═══╝
made with ♥ by picogeeks
```

# blip

**A lightweight internet speed test utility (TUI & command), written in Rust.**

[![CI](https://github.com/picogeeks/blip/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/picogeeks/blip/actions/workflows/ci.yml) [![Latest release](https://img.shields.io/github/v/release/picogeeks/blip?color=00afff&label=release)](https://github.com/picogeeks/blip/releases/latest) [![crates.io](https://img.shields.io/crates/v/blip-speedtest?color=00d787&label=crates.io)](https://crates.io/crates/blip-speedtest) [![PyPI](https://img.shields.io/pypi/v/blip-speedtest?color=af87ff&label=PyPI)](https://pypi.org/project/blip-speedtest/) [![npm](https://img.shields.io/npm/v/%40picogeeks%2Fblip-speedtest?color=ffaf00&label=npm)](https://www.npmjs.com/package/@picogeeks/blip-speedtest) [![MIT license](https://img.shields.io/badge/license-MIT-00d787)](https://github.com/picogeeks/blip/blob/main/LICENSE) ![macOS, Linux, and Windows](https://img.shields.io/badge/platform-macOS%20%7C%20Linux%20%7C%20Windows-00afff) ![Rust](https://img.shields.io/badge/rust-2021-af87ff) [![blip on The Terminal Index](https://cli.masoko.net/badge/blip.svg)](https://cli.masoko.net/tools/blip/)

![blip interactive TUI demo](assets/demo-tui.gif)

## Quick Start

Install with the standalone installer (or see [package managers](#package-managers) for Homebrew, Scoop, Cargo, npm, and PyPI):

**macOS & Linux**

```bash
curl -fsSL https://github.com/picogeeks/blip/releases/latest/download/install.sh | bash
```

**Windows (PowerShell)**

```powershell
irm https://github.com/picogeeks/blip/releases/latest/download/install.ps1 | iex
```

Launch the interactive TUI, or run a one-shot CLI test:

```bash
blip
```

```bash
blip --cli
```

> **Tip:** On **`>= 1 Gbps`** links, `blip` automatically scales up to `16` streams and stretches its safety byte ceiling up to `10 GB` (override anytime with `--max-bytes` or `--streams`). See [How It Works](#how-it-works). Versions before **`v0.9.0`** used a single stream; upgrade for the adaptive multi-stream engine ([#29](https://github.com/picogeeks/blip/issues/29)).

<details>
<summary>Table of Contents</summary>

- [Quick Start](#quick-start)
- [Demo](#demo)
- [Features](#features)
- [Installation](#installation)
- [Usage](#usage)
- [Servers & Configuration](#servers--configuration)
- [How It Works](#how-it-works)
- [Maintenance & Troubleshooting](#maintenance--troubleshooting)
- [Development](#development)
- [License](#license)

</details>

---

## Demo

### Side-by-Side Run Comparison (`[Space]` / `[X]` / `--compare`)

![blip side-by-side run comparison demo](assets/demo-compare.gif)

### Spotlight Universal Search (`Ctrl+K`)

![blip Spotlight universal search demo](assets/demo-spotlight.gif)

### Global 10G/25G Server Picker (`[G]`)

![blip Server Picker demo](assets/demo-servers.gif)

### Self-Hosted `blip --serve` (Side-by-Side Client & Server)

![blip --serve client-server demo](assets/demo-serve.gif)

### Run Notes, Rendered Markdown Export & Tab-Filtered Help (`[N]` / `[E]` / `[?]`)

![blip Notes, Export and Help workflow demo](assets/demo-workflow.gif)

### Headless CLI, Shell Completions & Output Formats (`--completions`, `--compare`, `--cli`, `--simple`, `--json`)

![blip CLI, live shell auto-completion, and output formats demo](assets/demo-cli.gif)

> Internet-facing recordings run in **Privacy Mode** (`--privacy`), so ISP, location, IPs, interface, VPN, and edge node are redacted; `demo-serve.gif` runs strictly against `127.0.0.1:5210` loopback. Regenerate them locally with [`./assets/record.sh`](assets/record.sh) (requires [VHS](https://github.com/charmbracelet/vhs) and `tmux`).

---

## Features

- **Lightweight & native.** Single self-contained Rust binary (`ratatui`, `crossterm`, `clap`, `ureq`/`rustls` with OS native CA trust store + `--ca-cert`, bundled `rusqlite`) with zero runtime system library dependencies.
- **Real-time dashboard.** Live latency, download, and upload cards with inline throughput sparklines, eighth-block progress bars, a dedicated top-right `LINK HEALTH` / `LIVE QUALITY` panel (`[T]` cycles `Health` -> `Latency` -> `Speed`; switches to live loaded-latency sparkline, active streams, and transfer countdown during tests), steady-state min–max speed ranges, persisted per-direction stream counts in Run Details / CLI / exports, and a subtle status-line sweep.
- **Bufferbloat & quality ratings.** `[B]` / `--bufferbloat` soak test with Waveform-aligned `blip Score` (`A+`–`F`), `p95` tail-spike alerts, `--plan` ≥75% saturation guard, local gateway diagnosis, and App Readiness (`Web/4K`, `Calls`, `Gaming`, `SSH/RDP`).
- **Servers, signed registry & self-hosted `--serve`.** 35+ global verified 10G/25G/Anycast mirrors from an Ed25519-signed daily-checked registry (`[G]` Server Picker with live RTT, `Link` capacity, pinning, and custom servers), geo-aware `--fastest`, clean `download-only` static HTTP support, and built-in `blip --serve` for private LAN, Tailscale/VPN, or VPS client-server testing.
- **Spotlight universal search (`Ctrl+K` / `Ctrl+P` / `Ctrl+/`).** Floating command palette openable from the main TUI or modals to jump straight to any action, server, history run, Help entry, or setting — including live background preview across all 10 color themes and stay-open chaining for configuration tweaks.
- **Themes & display options.** 10 built-in themes (`default`, `catppuccin`, `dracula`, `tokyo-night`, `nord`, `rose-pine`, `kanagawa`, `gruvbox`, `solarized-dark`, `solarized-light`) via `--theme`, `BLIP_THEME`, `config.json`, `[C]`, or Spotlight, plus `[Y]` glyph modes, `[W]` font weight, and `[M]` speed units (`Mbps` / `Auto`).
- **Browsable, annotated & synced history.** Local SQLite storage with automatic multi-instance refresh (`PRAGMA data_version`), run notes (`[N]` / `--note` / `--edit-note` with `Ctrl+Y` copy), side-by-side run comparison (`[Space]`/`[X]` / `--compare`), sorting (`[o]`/`[O]`), filtering (`[f]`/`[/]`/`Ctrl+F`, including `@note:`), run details (`Enter`), delete confirmation (`[D]`), CSV/JSON/rendered Markdown exports (`[E]`/`--export`), in-place tab-filtered `[?]` Help, and Privacy Mode (`[P]`/`--privacy`).
- **Connection awareness.** Reports ISP and ASN, location, dual-stack public IPv4/IPv6 and LAN IP, edge node, TLS version, physical interface, and active VPN (skipping external lookups offline on local/LAN/VPN `blip --serve` targets).
- **Automation & diagnostics.** `--cli`, `--history`, and `--compare` emit themed logs or `--simple` / `--csv` / `--json` / `--md` output, `--no-save` skips writing, `--doctor` diagnoses runtime/TLS/DNS/SQLite, and background update checks notify without auto-replacing.

---

## Installation

### Quick Install

```bash
curl -fsSL https://github.com/picogeeks/blip/releases/latest/download/install.sh | bash
```

Detects your OS/CPU, verifies SHA-256, clears macOS quarantine, installs the `blip(1)` manual page (`man blip`) and shell completions (Bash, Zsh, Fish), configures `PATH` idempotently across `bash`, `zsh`, `fish`, and POSIX `sh` when needed, and on Linux adds a `.desktop` menu entry (`~/.local/share/applications/blip.desktop`).

<details>
<summary>Advanced installer options (custom dir, pinned version, dry run, skip PATH/desktop, ASCII mode)</summary>

```bash
# Custom install directory and a pinned release
curl -fsSL https://github.com/picogeeks/blip/releases/latest/download/install.sh \
  | BLIP_INSTALL_DIR="$HOME/bin" BLIP_VERSION=v0.13.0 bash

# Preview the detected platform, URLs, and shell PATH targets
curl -fsSL https://github.com/picogeeks/blip/releases/latest/download/install.sh | bash -s -- --dry-run

# Skip modifying shell PATH profiles (or set BLIP_NO_MODIFY_PATH=1)
curl -fsSL https://github.com/picogeeks/blip/releases/latest/download/install.sh | bash -s -- --no-modify-path

# Skip installing the Linux .desktop application menu entry
curl -fsSL https://github.com/picogeeks/blip/releases/latest/download/install.sh | bash -s -- --no-desktop

# Force the ASCII fallback banner (or --unicode to force the block banner)
curl -fsSL https://github.com/picogeeks/blip/releases/latest/download/install.sh | bash -s -- --no-unicode
```

The installer uses the block logo by default and only falls back to ASCII with `--no-unicode`, `BLIP_NO_UNICODE=1`, or `TERM=dumb`.

</details>

| Platform | Architectures | Requirements |
| :--- | :--- | :--- |
| **macOS** | `arm64` (Apple Silicon), `x86_64` (Intel) | macOS (native binary) |
| **Linux** | `aarch64` (`arm64`), `x86_64` | Static binary (glibc & musl) |
| **Windows** | `x86_64` | Windows 10/11 (PowerShell installer / native binary) |

#### Windows (PowerShell)

```powershell
irm https://github.com/picogeeks/blip/releases/latest/download/install.ps1 | iex
```

To pin a specific release:

```powershell
$env:BLIP_VERSION = "v0.13.0"
irm "https://github.com/picogeeks/blip/releases/download/$env:BLIP_VERSION/install.ps1" | iex
```

> **Windows 10 note:** Windows 11 renders full Unicode out of the box. On older Windows 10 consoles without Windows Terminal, pass `--no-unicode` (or set `BLIP_NO_UNICODE=1`) if icons or sparklines appear as boxes.
>
> **macOS note:** Binaries are ad-hoc signed but not notarized. The installer clears the quarantine attribute automatically; for manual downloads, run `xattr -d com.apple.quarantine /path/to/blip`.
>
> **Not covered:** 32-bit Linux and `armv7` — build [from source](#from-source).

### Package managers

#### Homebrew *(macOS & Linux)*

```bash
brew install picogeeks/tap/blip-speedtest
```

#### Scoop *(Windows)*

```powershell
scoop bucket add picogeeks https://github.com/picogeeks/scoop-bucket
scoop install picogeeks/blip
```

#### Cargo *(crates.io & git)*

```bash
cargo install blip-speedtest
```

Or directly from GitHub:

```bash
cargo install --git https://github.com/picogeeks/blip
```

#### npm *(prebuilt binaries)*

No `postinstall` script — installs the matching native binary for macOS or Linux via optional dependencies:

```bash
npm install -g @picogeeks/blip-speedtest
```

Or run without installing globally:

```bash
npx @picogeeks/blip-speedtest
```

#### PyPI *(`pipx` / `pip`)*

Packaged via [`maturin`](https://www.maturin.rs/) as a native binary wheel:

```bash
pipx install blip-speedtest
```

Or with `pip`:

```bash
python3 -m pip install --user blip-speedtest
```

#### AUR *(planned — unofficial community package available)*

Official `blip-speedtest-bin` packaging is planned. Until then, Arch users can use the community-maintained [`blip-bin`](https://aur.archlinux.org/packages/blip-bin) package or install via Homebrew, Cargo, or `install.sh`.

<details>
<summary>Release transition (<code>v0.6.0+</code>) &amp; manual page (<code>man blip</code>)</summary>

> **Release transition (`v0.6.0+`):** Releases through `v0.5.4` were Python-based (archived on `archive/python`). Starting with **`v0.6.0`**, `blip` is a native Rust binary on GitHub Releases, PyPI (`maturin` wheels), crates.io, npm, and Homebrew. Existing `~/.blip/history.db` and `~/.blip/config.json` files upgrade seamlessly.
>
> **Manual page (`Cargo` / `PyPI` / `npm`):** `install.sh` and Homebrew install `blip(1)` automatically. Otherwise run:
> ```bash
> mkdir -p ~/.local/share/man/man1 && blip --man > ~/.local/share/man/man1/blip.1
> ```
> Then run `man blip`.

</details>

### From source

Requires **Rust 1.75+** / `cargo`:

```bash
git clone https://github.com/picogeeks/blip.git
cd blip
cargo build --release
./target/release/blip
```

Or install into `~/.cargo/bin`:

```bash
cargo install --path .
```

---

## Usage

> Examples use `blip`; when running [from source](#from-source), substitute `./target/release/blip`.

### Interactive TUI

```bash
blip
```

Requires a terminal of at least **80×24** characters (smaller windows display a compact resize prompt). Press `R` to test, `B` for a bufferbloat soak test, `↑`/`↓` to browse history, `Enter` for run details, and `?` for the tabbed Help & Guide.

<details>
<summary>TUI keybindings</summary>

| Key | Action |
| :--- | :--- |
| `R` | Start a new speed test |
| `B` | Start bufferbloat soak test (`◆` icon + local router vs. ISP diagnosis) |
| `S` | Cycle duration preset (`Quick (4s)` → `Standard (8s)` → `Extended (12s)`) |
| `↑` / `↓` | Browse test history rows |
| `Enter` | Open run details modal (`Esc`, `Enter`, `Q`, or `C` to close; `←`/`→` or `↑`/`↓` to step runs; `X` to compare; `Space` to pin baseline; `N` to edit note; `E` to export) |
| `N` | Add or edit a note on the selected run from `HISTORY` or Run Details (`←`/`→`/`Home`/`End`/`Del` cursor editing, `Ctrl+Y` copy, `Ctrl+U` clear; keeps draft open if saving fails) |
| `Space` / `X` | Check/highlight a baseline run with `Space` (again on same row to clear; on another row to open `COMPARE #A vs #B` immediately; closing keeps the first selection and leaves the cursor on the second row unselected). `X` opens quick compare from `HISTORY` or Run Details (`←`/`→` step B, `↑`/`↓` highlight & scroll rows, `S` swap A↔B, `Y` copy Markdown, `P` privacy) |
| `o` / `O` | Cycle sort column / reverse sort direction in `HISTORY` |
| `f` / `/` / `Ctrl+F` | Filter `HISTORY` (free text, `#id` jump, `@field:value` with `Tab` autocomplete, `@type:bloat`/`normal`, `@note:<text>` / `@note:*`) |
| `E` | Open two-step Export Preview modal (`CSV`, `JSON`, `Markdown` tabs; Markdown renders visually by default with `[R]` Raw toggle, save/copy) |
| `D` | Delete the selected run from SQLite history (opens confirmation modal) |
| `G` | Open Server / Country picker modal |
| `T` | Cycle top-right header panel: `Link Health` (Score, bloat/`p95`, steady-state min–max speed range) → `Latency (P/J)` → `Speed (↓/↑)`; sticks on `Live Quality` as an extra cycle for the current session's latest run and peeks at history mid-test |
| `C` | Cycle color theme |
| `Y` | Cycle glyph mode (`Unicode` / `Nerd Font` / `ASCII`) |
| `W` | Cycle text weight (`Crisp` / `Soft` / `Light`) |
| `M` | Toggle speed units (`Mbps` / `Auto`: `Kbps` / `Mbps` / `Gbps` / `Tbps`) |
| `P` | Toggle Privacy Mode |
| `U` | Open Update / Release Notes & Changelog modal (`[C]` copy command, `[O]` open release page, `[D]` toggle Highlights / Full Details, `[R]` remind) |
| `Ctrl+K` / `Ctrl+P` / `Ctrl+/` | Open **Spotlight** universal search & command palette from main TUI or modals (fuzzy-search actions, direct settings & 10 themes with live preview, servers, history runs, and help; `Tab` or `>` / `@` / `#` / `?` scopes) |
| `Esc` | Cancel a running test (also closes modals) |
| `?` | Open tabbed Help & Guide modal (`Keys`, `Metrics`, `Tips & CLI`; press `/` to filter the active tab in place with live match counts per tab) |
| `Q` | Quit `blip` |

</details>

### CLI Mode & Output Formats

Pass `--cli`, or use `--simple`, `--csv`, `--json`, or `--format <pretty|simple|json|csv>` (each implies `--cli`). Exits `0` on success, `1` on failure (`{"ok": false, "error": "..."}` in `--json`), and `130` when cancelled.

```bash
blip --cli                      # Pretty logs + rounded summary box
blip --cli --size 100           # Extended (12s) preset (2,000 MB / 1,000 MB safety cap)
blip --cli --note "After router reboot"   # Attach a note/comment to the run (alias: --comment)
blip --cli --privacy --no-save  # Redact PII and skip writing to history
blip --simple --no-save         # Plain Ping / Download / Upload lines
blip --csv --no-save            # Single-row CSV (header + values)
blip --json --no-save           # Structured JSON object on stdout
```

```text
Ping: 14.2 ms
Download: 245.67 Mbps
Upload: 89.12 Mbps
```

<details>
<summary>Example JSON output</summary>

```json
{
  "ok": true,
  "version": "0.13.0",
  "methodology_version": "M3",
  "tested_at": "2026-12-25 11:20",
  "privacy_mode": false,
  "saved": false,
  "db_path": null,
  "ping_ms": 14.2,
  "ping_min_ms": 12.8,
  "ping_max_ms": 16.4,
  "jitter_ms": 1.1,
  "packet_loss_pct": 0.0,
  "down_loss_pct": 0.0,
  "up_loss_pct": 0.0,
  "loss_source": "udp",
  "down_latency_ms": 19.6,
  "up_latency_ms": 22.1,
  "blip_score": "A",
  "down_bloat_ms": 5.4,
  "up_bloat_ms": 7.9,
  "p95_bloat_ms": 11.2,
  "tail_spike": false,
  "saturation": {
    "confident": true,
    "down_pct_of_plan": 81.9,
    "up_pct_of_plan": 89.1,
    "down_steady_secs": 6.4,
    "up_steady_secs": 6.5,
    "warnings": []
  },
  "download_mbps": 245.67,
  "upload_mbps": 89.12,
  "down_min_mbps": 231.4,
  "down_max_mbps": 258.9,
  "up_min_mbps": 84.2,
  "up_max_mbps": 93.5,
  "down_mb": 241.5,
  "up_mb": 87.3,
  "down_streams": 6,
  "up_streams": 4,
  "expected_edge": null,
  "edge_matched": null,
  "note": null,
  "profile": {
    "isp": "Example ISP (AS64500)",
    "location": "City, Region, CC",
    "ip": "203.0.113.10",
    "ipv4": "203.0.113.10",
    "ipv6": "2001:db8::10",
    "lan_ip": "192.0.2.20",
    "iface": "Wi-Fi (en0)",
    "vpn": "",
    "edge": "DEL (New Delhi, IN)",
    "server": "speed.cloudflare.com (Anycast)",
    "protocol": "HTTP/1.1  •  TLS 1.3"
  }
}
```

</details>

### History & Exports

```bash
blip --history                      # Show the 20 most recent runs
blip --history 0                    # Show every saved run
blip --history 0 --privacy --json   # JSON with Privacy Mode enabled
blip --edit-note 42 --note "Enabled SQM CAKE"   # Update a note on run #42 (--note "" clears)
blip --history --md                 # Markdown table on stdout
blip --compare                      # Side-by-side diff of prev vs latest run
blip --compare 41 42 --md           # Markdown diff of runs #41 vs #42 (supports --json, --privacy)
blip --export ~/runs.csv            # Atomic export (.csv, .json, or .md)
blip --history --db /path/to.db     # Use a custom SQLite database
```

### Duration presets

| Preset | Duration / phase | Legacy `--size` alias | Safety byte ceiling (↓ / ↑) |
| :--- | :---: | :---: | :---: |
| `Quick (4s)` | 4 s | `25` | 500 MB / 250 MB |
| `Standard (8s)` *(default)* | 8 s | `50` | 1,000 MB / 500 MB |
| `Extended (12s)` | 12 s | `100` | 2,000 MB / 1,000 MB |

<details>
<summary>Full CLI flags reference</summary>

| Flag | Default | Description |
| :--- | :--- | :--- |
| `-v`, `--version` | — | Show `blip` version and exit |
| `--man` | `false` | Print the roff manual page (`blip(1)`) to `stdout` and exit |
| `--completions SHELL` | — | Print shell completion script (`bash`, `zsh`, `fish`, `powershell`) with offline dynamic servers, countries, and run IDs, then exit |
| `--changelog` | `false` | Print the bundled release changelog (supports `--json`) and exit |
| `--check-update` | `false` | Check GitHub Releases for a newer version (with release notes) and exit |
| `-c`, `--copy` | `false` | Copy the upgrade command to the clipboard (implies `--check-update`) |
| `--open` | `false` | Open the GitHub Release page in your browser (implies `--check-update`) |
| `--no-update-check` | `false` | Skip the passive update notice for this run |
| `--doctor` | `false` | Diagnose runtime, terminal, TLS, DNS, endpoint, SQLite, and config; exit |
| `--offline` | `false` | Skip network checks in `--doctor` |
| `--cli` | `false` | Run a speed test in non-TUI CLI mode and print logs to `stdout` |
| `--simple` | `false` | Output the CLI test result in simple `Ping / Download / Upload` format (implies `--cli`) |
| `--csv` | `false` | Output the CLI test result as CSV (implies `--cli`) |
| `--json` | `false` | Output the CLI test result as JSON (implies `--cli`) |
| `--format FMT` | `pretty` | Output format for CLI mode (`pretty`, `simple`, `json`, or `csv`) |
| `--history [N]` | `20` | Print saved test history from SQLite to `stdout` (`0` for all runs) |
| `--compare [A] [B]` | `prev latest` | Compare two saved runs side-by-side (accepts run IDs, `prev`, `latest`; supports `--json`, `--md`, `--privacy`, `--unit`, `--server`, `--db`) |
| `--export PATH` | — | Export saved history atomically to `PATH` (`.csv`, `.json`, or `.md`; respects `--history`, `--server`, `--privacy`, `--db`) |
| `--md` | `false` | Output `--history`, `--compare`, or `--export` as a Markdown table |
| `--bufferbloat` | `false` | Run full bufferbloat soak test (`12s+`, `med/mean/p95/max` stats, gateway diagnosis) |
| `--plan DOWN[/UP]` | — | Expected ISP plan speed in Mbps (e.g. `300` or `300/100`) for ≥75% bufferbloat saturation verification |
| `--note TEXT` | — | Attach a short note/comment to this run (max 240 chars; alias `--comment`; stays visible in Privacy Mode; queues for first run in TUI) |
| `--edit-note ID` | — | Update or clear the note on saved run `#ID` (use with `--note TEXT`; empty or omitted clears; supports `--json`) |
| `--explain` | `false` | Print metrics, `blip Score`, and formula glossary to `stdout` and exit |
| `-s`, `--size {25,50,100}` | `50` | Test preset (legacy MB alias: `25` = Quick 4s, `50` = Standard 8s, `100` = Extended 12s) |
| `--duration SECS` | preset | Target duration per transfer phase in seconds (`2`–`60`) |
| `--streams N` | `auto` | Parallel TCP streams per phase (`1`–`16`; default: adaptive auto up to 16 streams) |
| `--max-bytes MB` | preset | Hard transfer ceiling per phase in MB (`10`–`10000`; without it, `>=1 Gbps` links auto-stretch up to `10000 MB` with an inline notice) |
| `-p`, `--privacy` | `false` | Enable Privacy Mode (redact ISP, location, IPs, device, VPN, edge) |
| `--no-privacy` | — | Disable Privacy Mode even when the config file enables it |
| `--no-save` | `false` | Do not save the CLI test result to SQLite history (CLI mode only) |
| `--db PATH` | `~/.blip/history.db` | Custom path to the SQLite history database |
| `--theme NAME` | `default` | Color theme (`default`, `catppuccin`, `dracula`, `tokyo-night`, `nord`, `rose-pine`, `kanagawa`, `gruvbox`, `solarized-dark`, `solarized-light`) |
| `--unit mbps\|auto` | saved pref / `mbps` | Speed display unit for `--history` and `--compare` (overrides the saved TUI `[M]` preference) |
| `--no-color` / `--color` | auto | Force ANSI colors off or on |
| `--no-unicode` / `--unicode` | auto | Force ASCII or Unicode boxes, bars, and glyphs |
| `--server VALUE` | `cloudflare` | Test server name, hostname, ID, or HTTP(S) URL |
| `--server-kind KIND` | `auto` | Protocol for ad-hoc/custom `--server` URLs (`auto`, `http`, `librespeed`, `blip`; `auto` probes `/__blip`, `/empty.php`, then static HTTP) |
| `--up-url URL` | — | Explicit upload endpoint URL for custom or static HTTP servers |
| `--ping-url URL` | — | Explicit latency probe URL for custom servers |
| `--download-only` | `false` | Skip the upload phase (automatic for static HTTP URLs without `--up-url`, emitting `upload_mbps: null` in JSON) |
| `--server-token TOKEN` | — | Bearer / `X-Blip-Token` auth token for protected custom or `blip --serve` endpoints (alias: `--token`, or `BLIP_SERVER_TOKEN`) |
| `--fastest` | `false` | Probe verified candidate servers in parallel and pick the lowest-RTT healthy node (conflicts with `--server`) |
| `--include-community` | `false` | Include community LibreSpeed nodes in `--fastest` auto-selection |
| `--include-custom` | `false` | Include user-defined custom servers in `--fastest` auto-selection |
| `--country COUNTRY` | — | Select a test server by country code or name (e.g., `BE`, `DE`, `Germany`) |
| `--list-servers` | `false` | List available test servers (supports `--trusted-only`, `--all`, `--ping`, `--sort`, `--country`, `--json`) and exit |
| `--trusted-only` / `--all` | `--all` | Show only `verified` + `custom` servers or all servers (including `community`) in `--list-servers` |
| `--ping` | `false` | Probe live RTT latency for listed servers in `--list-servers` |
| `--sort FIELD` | `default` | Sort order for `--list-servers` (`default`, `rtt`, `country`, `name`; `rtt` implies `--ping`) |
| `--server-add` | `false` | Atomically add or update a custom server in `~/.blip/config.json` (use with `--name`, `--url`, optional `--id`, `--country`, `--capacity`, `--server-kind`, `--up-url`, `--ping-url`, `--server-token`) |
| `--server-remove ID` | — | Remove a custom server from `~/.blip/config.json` by ID or name |
| `--server-pin ID` / `--server-unpin ID` | — | Pin or unpin a favorite server ID to the top of `[G]` and `--list-servers` (stored in SQLite preferences) |
| `--ca-cert PATH` | — | Path to a custom PEM CA certificate bundle (overrides `BLIP_CA_CERT` / `SSL_CERT_FILE`; OS system CAs are trusted by default) |
| `--serve` | `false` | Run built-in HTTP/1.1 speed-test server (live TUI monitor by default; add `--cli` or `--json` for headless) |
| `--bind ADDR[:PORT]` | `127.0.0.1:5210` | Bind address for `--serve` (bare IP uses `--port`/`5210`; e.g., `--bind 100.84.12.5` for Tailscale-only) |
| `--port PORT` | `5210` | Override the `--serve` listen port (`1`–`65535`) |
| `--lan` | `false` | Shorthand for `--bind 0.0.0.0:<port>` (prints ready-to-copy LAN & Tailscale client commands) |
| `--token SECRET` | auto 4-char code | Auth token for `--serve` (overrides auto-generated case-insensitive 4-char pairing code & `BLIP_SERVER_TOKEN`) or custom `--server` |
| `--no-auth` | `false` | Disable token authentication for `--serve` (for scripts, Docker, or isolated CI) |
| `--max-connections N` | `32` | Maximum concurrent client connections for `--serve` (`1`–`256`) |
| `--max-request-mb MB` | `500` | Maximum payload size per `GET /__down` or `POST /__up` request in `--serve` (`10`–`2000`) |
| `--expect-edge IATA` | — | Warn on `stderr` and set `"edge_matched"` in JSON if Cloudflare edge IATA differs (e.g., `BOM`) |
| `--install-desktop` | `false` | Install a Linux `.desktop` launcher (`~/.local/share/applications/blip.desktop`) and exit |
| `--uninstall-desktop` | `false` | Remove the Linux `.desktop` launcher and exit |

</details>

### Shell auto-completion

Homebrew (`brew install`) and `install.sh` install completions automatically. For Cargo, npm, PyPI, or manual setups (Bash, Zsh, Fish, PowerShell), `blip --completions <shell>` generates completion scripts directly from the CLI definition with fast offline tab-completion for `--server`, `--country`, `--compare`, `--edit-note`, and server management flags:

```bash
# Bash (~/.bashrc, compatible with macOS Bash 3.2 and Bash 4/5)
eval "$(blip --completions bash)"

# Zsh (~/.zshrc, after compinit / oh-my-zsh)
eval "$(blip --completions zsh)"
# Or autoload via fpath: blip --completions zsh > ~/.local/share/zsh/site-functions/_blip

# Fish
blip --completions fish > ~/.config/fish/completions/blip.fish

# PowerShell ($PROFILE)
blip --completions powershell | Out-String | Invoke-Expression
```

---

## Servers & Configuration

### Server & country selection

By default, `blip` tests against `speed.cloudflare.com` (Anycast). Additional verified global nodes (35+ 10G/25G/Anycast HTTPS mirrors across 20 countries) are loaded from `blip`'s **Ed25519-signed Trusted Server Registry** (health-checked daily with 2-strike failure hysteresis and cached in `~/.blip/verified_servers.json` + `.sig`), alongside the optional community LibreSpeed directory (`~/.blip/servers.json`, 24h TTL) and your own custom endpoints. Only Cloudflare Anycast is hardcoded in the binary as offline fallback, and all remote `verified`/`community` servers are protected by a DNS-level Anti-SSRF guard (custom LAN/homelab servers remain unrestricted). See [`registry/README.md`](registry/README.md) to add or audit verified mirrors.

```bash
blip --list-servers --trusted-only --ping # Live RTT & Link tier across verified + custom nodes
blip --list-servers --country Germany
blip --fastest                            # Geo-aware probe of nearest verified nodes (Cloudflare + pinned + country/continent)
blip --fastest --include-community        # Also include community LibreSpeed nodes
blip --fastest --country DE               # Fastest verified node in Germany
blip --bufferbloat --plan 300/100         # Bufferbloat soak + >=75% plan saturation guard
blip --country BE
blip --server nuremberg
blip --server https://speed.example.org/              # Auto-probed (/ __blip -> /empty.php -> static HTTP)
blip --server https://mirror.example.org/100MB.bin    # Static HTTP file (clean download-only unless --up-url set)
blip --server https://files.example.org/pkg.whl --server-kind http --download-only
blip --server-add --name "Home NAS" --url http://192.168.1.50:5210 --server-kind blip --capacity 10G
blip --server-pin hetzner-nbg1
```

### Self-hosted LAN / Tailscale / VPS Mode (`blip --serve`)

Run the same `blip` binary on both ends for `iperf3`-style private LAN, Wi-Fi, Tailscale/WireGuard VPN, or VPS throughput & bufferbloat testing (plain HTTP/1.1 keep-alive, zero external dependencies). By default `--serve` binds safely to `127.0.0.1:5210` and prints a random 4-character alphanumeric pairing code (case-insensitive, skipping `0/O/1/I`); pass `--lan` to listen on `0.0.0.0:5210` with ready-to-copy LAN and Tailscale commands, `--bind <ip>` (e.g. your Tailscale `100.x.y.z` IP), `--port <PORT>` to change the port, `--token <SECRET>` for a fixed case-sensitive secret, or `--no-auth` for automated scripts/CI:

```bash
# On your NAS, homelab box, or laptop
blip --serve --lan                                # live TUI monitor on 0.0.0.0:5210 + auto 4-char code
blip --serve --bind 100.84.12.5                   # Tailscale-only (encrypted WireGuard overlay)
blip --serve --cli --lan --token mysecret --json  # headless NDJSON mode for systemd / Docker / SSH
blip --serve --cli --lan --no-auth                # headless server without auth (isolated LAN / CI)

# Interactive TUI client (auto-detects /__blip; full TUI, bufferbloat & Server-ACK upload)
blip --server http://192.168.1.50:5210 --token K7M4

# Headless CLI client (scripts, SSH, cron, CI — any --cli/--json/--simple/--csv/--bufferbloat works)
blip --cli --server http://192.168.1.50:5210 --token K7M4
blip --json --no-save --server http://192.168.1.50:5210 --token K7M4
blip --simple --server http://100.84.12.5:5210 --token K7M4
blip --bufferbloat --server http://192.168.1.50:5210 --token K7M4
BLIP_SERVER_TOKEN=mysecret blip --cli --server http://192.168.1.50:5210   # keep secrets out of shell args

# Save once as a custom server, then reference by name in CLI or TUI
blip --server-add --name "Home NAS" --url http://192.168.1.50:5210 --server-kind blip --server-token mysecret --capacity 10G
blip --cli --server home-nas
```

> **Note:** On non-TTY shells (pipes, cron, systemd, Docker), `blip --serve` automatically falls back to headless CLI mode without requiring `--cli`.

When targeting a local, LAN, or Tailscale/VPN `blip --serve` endpoint, the client skips external Cloudflare `/meta` lookups (works 100% offline/air-gapped), labels the profile accurately (`Loopback`, `Private LAN`, or `Tailscale / VPN`), and scopes the TUI history/trends cleanly to that server so multi-gigabit LAN/loopback tests never skew your regular internet history. In the Server TUI, consecutive transfer bursts are grouped automatically (`[V]` toggles `Grouped` vs `Raw`, `↑↓`/`PgUp`/`PgDn`/`Home`/`End` scroll with auto-follow pause, bounded to `2,000` entries in memory, and `[P]` masks IPs and pairing codes).

In the TUI, press `G` to open the **Server Picker**: view live background RTTs, published `Link` capacity tiers (`Anycast`, `10G`, `25G`, `--`), and trust badges (`verified`, `custom`, `community`), press `/` to filter, `o`/`O` to sort (starting with RTT asc, then Country, Name, Default), `F` to auto-pick the fastest verified node near you, `*` or `P` to pin favorites, `V` to toggle Trusted-Only vs All, and `A` / `E` / `D` to add, edit (with `Ctrl+T` live probe), or delete custom servers saved atomically to `~/.blip/config.json`.

**Cron & Anycast consistency:** Because Cloudflare Anycast routes via BGP, pin a non-Anycast server (`--server nuremberg`) or pass `--expect-edge BOM` to warn on `stderr` and set `"edge_matched": false` in `--json` if the edge shifts. Filter history with `blip --history --server nuremberg` (or `BOM`).

### Configuration (`~/.blip/config.json`)

Override the path with `BLIP_CONFIG`. Precedence is **CLI flag > env var > config file > saved TUI preferences > terminal auto-detection > built-in default**.

```json
{
  "size": 50,
  "duration": 8,
  "streams": "auto",
  "max_bytes": 1000,
  "plan_down_mbps": 300,
  "plan_up_mbps": 100,
  "privacy": false,
  "color": true,
  "unicode": true,
  "db": "~/.blip/history.db",
  "ca_cert": "~/.blip/custom-ca.pem",
  "update_interval": "24h",
  "theme": "default",
  "server": "cloudflare",
  "country": "DE",
  "servers": [
    {
      "name": "Office LibreSpeed",
      "country": "Germany",
      "url": "https://speed.mycompany.com/"
    },
    {
      "name": "Home NAS",
      "country": "US",
      "type": "http",
      "ping_url": "https://nas.local/ping",
      "down_url": "https://nas.local/100MB.bin",
      "up_url": "https://nas.local/upload"
    }
  ]
}
```

- `size`: `25`, `50`, or `100` • `duration`: `2`–`60`s • `streams`: `"auto"` or `1`–`16` • `max_bytes`: `10`–`10000` MB • `plan_down_mbps` / `plan_up_mbps`: `0.5`–`100000` Mbps (optional ISP plan speeds for saturation guard) • `ca_cert`: path to a custom PEM CA bundle (OS system CAs are trusted by default alongside bundled `webpki-roots`, plus `BLIP_CA_CERT` / `SSL_CERT_FILE`) • `update_interval`: seconds or `30s`/`15m`/`24h`/`7d` • `theme`: any built-in name (or `BLIP_THEME`).
- Unknown or invalid keys are reported on `stderr` and skipped so a bad config never blocks `blip`.
- Omitting `unicode` auto-detects (`TERM=dumb` → ASCII); `BLIP_NO_UNICODE=1` forces ASCII. `--no-privacy`, `--color`, and `--unicode` override config for a single run.

### Privacy Mode & local storage

- **Privacy Mode (`-p` / `--privacy` / `[P]`):** Redacts ISP/ASN, location, public IPv4/IPv6 and LAN IP, device name (keeping media type like `Wi-Fi`), active VPN, and edge node across every surface: `░` bars in Unicode TUI, `***` in ASCII (`--no-unicode`), `******` in pretty CLI, `null` in JSON (`ip`, `ipv4`, `ipv6`), blank (`""`) in CSV, and `` `******` `` in Markdown. User-written run notes (`--note` / `[N]`) remain visible so annotated screenshots and shared exports keep their context.
- **Storage:** Runs and TUI preferences (`theme`, `privacy`, `size`, `trends_mode`, `server`, `pinned_servers`, `glyphs`, `text_weight`, `speed_unit`) live locally in `~/.blip/history.db` (override with `--db`), the Ed25519-signed verified server registry in `~/.blip/verified_servers.json` (+ `.sig`), cached community servers in `~/.blip/servers.json`, and update cache in `~/.blip/update.json`. On Unix, `~/.blip/` is `0700` and state files are `0600`.
- **Zero telemetry:** No analytics or accounts. Network calls are limited to speed test endpoints and the optional GitHub Releases check (`BLIP_NO_UPDATE_CHECK=1` to disable). Schema migrations are idempotent and non-destructive.

---

## How It Works

1. **Metadata & Dual-Stack Public IP** — `GET /meta` on `speed.cloudflare.com` fetches ISP/ASN, location, primary public IP, and edge `colo` (falling back to `ipinfo.io` if blocked). On hosts with a kernel route for the complementary IP family, a quick secondary probe (`https://1.1.1.1/cdn-cgi/trace` or `https://[2606:4700:4700::1111]/cdn-cgi/trace`, falling back to `api4.ipify.org` / `api6.ipify.org` with a `1.5s` timeout) captures both **Public IPv4** and **Public IPv6** regardless of which test server you selected; single-stack hosts skip unreachable families in `<1 ms` with zero timeout stall. Loopback, private LAN, and Tailscale/VPN `blip --serve` endpoints skip all external metadata and IP probes automatically and work 100% offline.
2. **Latency & Jitter** — 1 warmup + 16 paced HTTP probes (`>=50 ms` cadence) on a warm keep-alive TLS socket (subtracting Cloudflare `Server-Timing` overhead) report median, min, max RTT, and jitter.
3. **Packet Loss (Idle & Loaded)** — On Cloudflare, runs pure-Rust **RFC 5389 UDP STUN** probes (`stun.cloudflare.com:3478`, `200` / `400` packets for `0.5%` / `0.25%` precision) concurrently with idle probes plus background **loaded UDP loss** (`down_loss_pct` / `up_loss_pct`) during transfers. Automatically falls back to **OS ICMP** (native Win32 `IcmpSendEcho` on Windows, `ping` on Unix for `50` / `100` probes at `0.1s` / `0.2s`) and then HTTP probe loss if blocked.
4. **Adaptive Multi-Stream Transfer** — Download starts with `2` parallel TLS/HTTP streams and upload starts with `2` streams on `<500 Mbps` links (preserving slow-DSL accuracy) or `4` streams / `512 KB–1 MB` chunks when download just proved `>=500 Mbps` / `>=2 Gbps`, scaling up to `4` (8–100 Mbps), `6` (100–500 Mbps), `8` (500–1500 Mbps), `12` (1.5–3 Gbps), or `16` streams (`>=3 Gbps`) over a time-bounded window (`4s`/`8s`/`12s`, or `--duration`) with `1 MB` I/O buffers and an auto-stretched safety ceiling on `>=1 Gbps` links (unless `--max-bytes` is explicitly set). Downloads sample every `100 ms` via lock-free atomic counters (excluding handshake and slow-start warmup, scaling Cloudflare chunks `50 → 100 → 250 MB`, and computing a 10% trimmed mean); uploads send incompressible `xorshift64` payloads (`128 KB`–`24 MB` staggered chunks) and compute steady-state throughput via OLS regression over server-confirmed (`HTTP 200 OK`) chunk arrivals.
5. **Loaded Latency, Saturation Guard, & `blip Score`** — A 6-worker fixed-cadence pool of pre-warmed keep-alive probes (`150 ms` normal / `100 ms` soak, `5s` timeout, warmup synced with stream scaling) measures RTT under load without length-biased under-sampling of spikes to compute Waveform-aligned `A+`–`F` grades, `p95` tail-spike alerts, `--plan` ≥75% saturation confidence checks, streaming local gateway diagnosis, and App Readiness ratings.
6. **Fallback** — On Cloudflare HTTP 403 / WAF block, metadata switches to `ipinfo.io`, download to `nbg1-speed.hetzner.com`, and upload to `postman-echo.com`.
7. **Interface & VPN Detection** — Physical links (`en*`, `eth*`, `wl*`, `wwan*`) and tunnel interfaces (`utun`, `tun`, `tap`, `wg`, `tailscale`, `ppp`, `ipsec`, `zt`, `nordlynx`, `proton`, `mullvad`) are reported separately; split-tunnel VPNs are shown only when they are the default route or hold a routable IPv4 address.

See full formulas & versioned changelog in [docs/methodology.md](docs/methodology.md), public accuracy benchmarks at [picogeeks.com/tools/blip/benchmarks](https://picogeeks.com/tools/blip/benchmarks) ([GitHub Pages](https://picogeeks.github.io/blip/benchmarks/)), and metric definitions in [docs/glossary.md](docs/glossary.md), or run `blip --explain` / press `?` in the TUI.

---

## Maintenance & Troubleshooting

### Updating

`blip` checks GitHub Releases every 24h in the background (source checkouts skip auto-checks) and **never downloads or replaces binaries itself**. Use `[U]` in the TUI or the CLI:

```bash
blip --check-update           # Check GitHub Releases (with release notes)
blip --check-update --copy    # Copy your channel's upgrade command
blip --check-update --open    # Open the GitHub Release page
blip --changelog              # Print bundled changelog (supports --json)
blip --no-update-check        # Suppress passive notice for one run
```

| Installed with | Upgrade command |
| :--- | :--- |
| Quick Install (macOS / Linux) | `curl -fsSL https://github.com/picogeeks/blip/releases/latest/download/install.sh \| bash` |
| Quick Install (Windows) | `irm https://github.com/picogeeks/blip/releases/latest/download/install.ps1 \| iex` |
| Cargo (crates.io) | `cargo install blip-speedtest --force` |
| Cargo (git) | `cargo install --git https://github.com/picogeeks/blip --force` |
| Source checkout | `git pull && cargo build --release` |
| PyPI (`pip`) | `python3 -m pip install --upgrade blip-speedtest` |
| pipx | `pipx upgrade blip-speedtest` |
| uv tool | `uv tool upgrade blip-speedtest` |
| npm | `npm install -g @picogeeks/blip-speedtest@latest` |
| Homebrew | `brew upgrade blip-speedtest` |
| Scoop (Windows) | `scoop update blip` |
| AUR (planned) | `yay -Syu blip-speedtest-bin` |

Env vars: `BLIP_NO_UPDATE_CHECK=1` (disable), `BLIP_UPDATE_INTERVAL=24h` (`30s`, `15m`, `24h`, `7d`, seconds, or `0` to force).

### Uninstall

```bash
curl -fsSL https://github.com/picogeeks/blip/releases/latest/download/install.sh \
  | bash -s -- --uninstall
```

Removes the binary, man page, Linux `.desktop` entry, and any `PATH` block added by `install.sh` (pass the same `BLIP_INSTALL_DIR` if overridden). `~/.blip/` is kept; run `rm -rf ~/.blip` to delete history and config.

### Diagnostics & troubleshooting

```bash
blip --doctor            # human-readable checks
blip --doctor --json     # machine-readable
blip --doctor --offline  # skip DNS and endpoint probes
```

| Symptom | Fix |
| :--- | :--- |
| `blip: command not found` | Open a new terminal tab, or add `~/.local/bin` (`~/.cargo/bin` for Cargo) to `PATH`. |
| `Terminal window too small` | Resize to at least **80×24** characters, or zoom out. |
| Boxes/bars render as `?` | Use `blip --no-unicode`, `install.sh --no-unicode`, or `BLIP_NO_UNICODE=1`. |
| macOS blocks the binary | `xattr -d com.apple.quarantine "$(command -v blip)"` |
| `unsupported ... architecture` | Build [from source](#from-source): `cargo install --git https://github.com/picogeeks/blip`. |
| Test fails behind corporate proxy / private HTTPS CA | `blip` trusts OS system CAs by default; pass `--ca-cert /path/to/ca.pem` (or `SSL_CERT_FILE`) and run `blip --doctor` to verify TLS trust. |
| History looks empty | Verify you're reading the same `--db` path you tested with. |

---

## Development

```bash
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
```

Regenerate README demos with [`./assets/record.sh`](assets/record.sh) after UI/CLI output changes. Release workflow and asset layout are documented in [`docs/RELEASING.md`](docs/RELEASING.md).

Contributions are welcome! See [`CONTRIBUTING.md`](CONTRIBUTING.md) and [`SECURITY.md`](SECURITY.md).

---

## License

[MIT](LICENSE) © 2026 Soumitri Pattnaik • [picogeeks.com](https://picogeeks.com)
