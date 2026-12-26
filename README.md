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

Install with the standalone installer (or see [package managers](#package-managers) for Homebrew, Cargo, npm, and PyPI):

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

### CLI Mode

![blip CLI mode demo](assets/demo-cli.gif)

### Output Formats (`--simple`, `--csv`, `--json`)

![blip output formats demo](assets/demo-formats.gif)

> Recordings run in **Privacy Mode** (`--privacy`) with the **`default`** theme, so ISP, location, IPs, interface, VPN, and edge node are redacted. Regenerate them locally with [`./assets/record.sh`](assets/record.sh) (requires [VHS](https://github.com/charmbracelet/vhs)).

---

## Features

- **Lightweight & native.** Single self-contained Rust binary (`ratatui`, `crossterm`, `clap`, `ureq`/`rustls`, bundled `rusqlite`) with zero runtime system library dependencies.
- **Real-time dashboard.** Live latency, download, and upload cards, eighth-block progress bars, `btop`-style braille trends (`[T]` toggles Speed vs. Latency & Jitter), and a subtle status-line sweep.
- **Bufferbloat & quality ratings.** `[B]` / `--bufferbloat` soak test with Waveform-aligned `blip Score` (`A+`–`F`), `p95` tail-spike alerts, local gateway diagnosis, and App Readiness (`Web/4K`, `Calls`, `Gaming`, `SSH/RDP`).
- **Themes & display options.** 10 built-in themes (`default`, `catppuccin`, `dracula`, `tokyo-night`, `nord`, `rose-pine`, `kanagawa`, `gruvbox`, `solarized-dark`, `solarized-light`) via `--theme`, `BLIP_THEME`, `config.json`, or `[C]`, plus `[N]` glyph modes, `[W]` text weight, and `[M]` speed units (`Mbps` / `Auto`).
- **Browsable & private history.** Local SQLite storage with sorting (`[o]`/`[O]`), filtering (`[f]`/`[/]`/`Ctrl+F`), run details (`Enter`), delete confirmation (`[D]`), CSV/JSON/Markdown exports (`[E]`/`--export`), and Privacy Mode (`[P]`/`--privacy`).
- **Connection awareness.** Reports ISP and ASN, location, public and LAN IP, edge node, TLS version, physical interface, and active VPN.
- **Automation & diagnostics.** `--cli` and `--history` emit themed logs or `--simple` / `--csv` / `--json` / `--md` output, `--no-save` skips writing, `--doctor` diagnoses runtime/TLS/DNS/SQLite, and background update checks notify without auto-replacing.

---

## Installation

### Quick Install

```bash
curl -fsSL https://github.com/picogeeks/blip/releases/latest/download/install.sh | bash
```

Detects your OS/CPU, verifies SHA-256, clears macOS quarantine, installs the `blip(1)` manual page (`man blip`), configures `PATH` idempotently across `bash`, `zsh`, `fish`, and POSIX `sh` when needed, and on Linux adds a `.desktop` menu entry (`~/.local/share/applications/blip.desktop`).

<details>
<summary>Advanced installer options (custom dir, pinned version, dry run, skip PATH/desktop, ASCII mode)</summary>

```bash
# Custom install directory and a pinned release
curl -fsSL https://github.com/picogeeks/blip/releases/latest/download/install.sh \
  | BLIP_INSTALL_DIR="$HOME/bin" BLIP_VERSION=v0.11.1 bash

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
$env:BLIP_VERSION = "v0.11.1"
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
| `Enter` | Open run details modal (`Esc`, `Enter`, `Q`, or `C` to close; `←`/`→` or `↑`/`↓` to step runs; `E` to export) |
| `o` / `O` | Cycle sort column / reverse sort direction in `HISTORY` |
| `f` / `/` / `Ctrl+F` | Filter `HISTORY` (free text, `#id` jump, `@field:value` with `Tab` autocomplete, `@type:bloat`/`normal`) |
| `E` | Open two-step Export Preview modal (`CSV`, `JSON`, `Markdown` tabs, live preview, save/copy) |
| `D` | Delete the selected run from SQLite history (opens confirmation modal) |
| `G` | Open Server / Country picker modal |
| `T` | Toggle Trends box between Speed (`↓`/`↑`) and Latency & Jitter (`P`/`J`) |
| `C` | Cycle color theme |
| `N` | Cycle glyph mode (`Unicode` / `Nerd Font` / `ASCII`) |
| `W` | Cycle text weight (`Crisp` / `Soft` / `Light`) |
| `M` | Toggle speed units (`Mbps` / `Auto`: `Kbps` / `Mbps` / `Gbps` / `Tbps`) |
| `P` | Toggle Privacy Mode |
| `U` | Open Update / Release Notes & Changelog modal (`[C]` copy command, `[O]` open release page, `[R]` remind) |
| `Esc` | Cancel a running test (also closes modals) |
| `?` | Open tabbed Help & Guide modal (`Keys`, `Metrics`, `Tips & CLI`) |
| `Q` | Quit `blip` |

</details>

### CLI Mode & Output Formats

Pass `--cli`, or use `--simple`, `--csv`, `--json`, or `--format <pretty|simple|json|csv>` (each implies `--cli`). Exits `0` on success, `1` on failure (`{"ok": false, "error": "..."}` in `--json`), and `130` when cancelled.

```bash
blip --cli                      # Pretty logs + rounded summary box
blip --cli --size 100           # Extended (12s) preset (2,000 MB / 1,000 MB safety cap)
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
  "version": "0.11.1",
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
  "down_mb": 241.5,
  "up_mb": 87.3,
  "down_streams": 6,
  "up_streams": 4,
  "expected_edge": null,
  "edge_matched": null,
  "profile": {
    "isp": "Example ISP (AS64500)",
    "location": "City, Region, CC",
    "ip": "203.0.113.10",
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
blip --history --md                 # Markdown table on stdout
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
| `--export PATH` | — | Export saved history atomically to `PATH` (`.csv`, `.json`, or `.md`; respects `--history`, `--server`, `--privacy`, `--db`) |
| `--md` | `false` | Output history as a Markdown table (use with `--history` or `--export`) |
| `--bufferbloat` | `false` | Run full bufferbloat soak test (`12s+`, `med/mean/p95/max` stats, gateway diagnosis) |
| `--plan DOWN[/UP]` | — | Expected ISP plan speed in Mbps (e.g. `300` or `300/100`) for ≥75% bufferbloat saturation verification |
| `--explain` | `false` | Print metrics, `blip Score`, and formula glossary to `stdout` and exit |
| `-s`, `--size {25,50,100}` | `50` | Test preset (legacy MB alias: `25` = Quick 4s, `50` = Standard 8s, `100` = Extended 12s) |
| `--duration SECS` | preset | Target duration per transfer phase in seconds (`2`–`60`) |
| `--streams N` | `auto` | Parallel TCP streams per phase (`1`–`16`; default: adaptive auto up to 16 streams) |
| `--max-bytes MB` | preset | Maximum transfer ceiling per phase in MB (`10`–`10000`; auto-stretches on `>=1 Gbps` unless explicit) |
| `-p`, `--privacy` | `false` | Enable Privacy Mode (redact ISP, location, IPs, device, VPN, edge) |
| `--no-privacy` | — | Disable Privacy Mode even when the config file enables it |
| `--no-save` | `false` | Do not save the CLI test result to SQLite history (CLI mode only) |
| `--db PATH` | `~/.blip/history.db` | Custom path to the SQLite history database |
| `--theme NAME` | `default` | Color theme (`default`, `catppuccin`, `dracula`, `tokyo-night`, `nord`, `rose-pine`, `kanagawa`, `gruvbox`, `solarized-dark`, `solarized-light`) |
| `--unit mbps\|auto` | saved pref / `mbps` | Speed display unit for `--history` (overrides the saved TUI `[M]` preference) |
| `--no-color` / `--color` | auto | Force ANSI colors off or on |
| `--no-unicode` / `--unicode` | auto | Force ASCII or Unicode boxes, bars, and glyphs |
| `--server VALUE` | `cloudflare` | Test server name, hostname, ID, or URL (`https://...`) |
| `--fastest` | `false` | Probe up to 10 candidate servers in parallel and pick the lowest-RTT healthy node (conflicts with `--server`) |
| `--country COUNTRY` | — | Select a test server by country code or name (e.g., `BE`, `DE`, `Germany`) |
| `--list-servers` | `false` | List available test servers (filter with `--country`, supports `--json`) and exit |
| `--expect-edge IATA` | — | Warn on `stderr` and set `"edge_matched"` in JSON if Cloudflare edge IATA differs (e.g., `BOM`) |
| `--install-desktop` | `false` | Install a Linux `.desktop` launcher (`~/.local/share/applications/blip.desktop`) and exit |
| `--uninstall-desktop` | `false` | Remove the Linux `.desktop` launcher and exit |

</details>

---

## Servers & Configuration

### Server & country selection

By default, `blip` tests against `speed.cloudflare.com` (Anycast). You can also pick built-in regional nodes, the cached LibreSpeed directory (`~/.blip/servers.json`, 24h TTL), or self-hosted endpoints:

```bash
blip --list-servers --country Germany
blip --fastest                         # Probe up to 10 nodes in parallel and pick lowest RTT
blip --fastest --country DE            # Fastest node in Germany
blip --bufferbloat --plan 300/100      # Bufferbloat soak + >=75% plan saturation guard
blip --country BE
blip --server nuremberg
blip --server https://speed.example.org/           # LibreSpeed base URL
blip --server https://mirror.example.org/100MB.bin # Static file (streaming GET)
```

In the TUI, press `G` to open the **Server / Country Picker**.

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

- `size`: `25`, `50`, or `100` • `duration`: `2`–`60`s • `streams`: `"auto"` or `1`–`16` • `max_bytes`: `10`–`10000` MB • `plan_down_mbps` / `plan_up_mbps`: `0.5`–`100000` Mbps (optional ISP plan speeds for saturation guard) • `update_interval`: seconds or `30s`/`15m`/`24h`/`7d` • `theme`: any built-in name (or `BLIP_THEME`).
- Unknown or invalid keys are reported on `stderr` and skipped so a bad config never blocks `blip`.
- Omitting `unicode` auto-detects (`TERM=dumb` → ASCII); `BLIP_NO_UNICODE=1` forces ASCII. `--no-privacy`, `--color`, and `--unicode` override config for a single run.

### Privacy Mode & local storage

- **Privacy Mode (`-p` / `--privacy` / `[P]`):** Redacts ISP/ASN, location, public/LAN IP, device name (keeping media type like `Wi-Fi`), active VPN, and edge node across every surface: `░` bars in Unicode TUI, `***` in ASCII (`--no-unicode`), `******` in pretty CLI, `null` in JSON, blank (`""`) in CSV, and `` `******` `` in Markdown.
- **Storage:** Runs and TUI preferences (`theme`, `privacy`, `size`, `trends_mode`, `server`, `glyphs`, `text_weight`, `speed_unit`) live locally in `~/.blip/history.db` (override with `--db`), cached servers in `~/.blip/servers.json`, and update cache in `~/.blip/update.json`. On Unix, `~/.blip/` is `0700` and state files are `0600`.
- **Zero telemetry:** No analytics or accounts. Network calls are limited to speed test endpoints and the optional GitHub Releases check (`BLIP_NO_UPDATE_CHECK=1` to disable). Schema migrations are idempotent and non-destructive.

---

## How It Works

1. **Metadata** — `GET /meta` on `speed.cloudflare.com` fetches ISP/ASN, location, public IP, and edge `colo` (falling back to `ipinfo.io` if blocked).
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
| Test fails behind firewall/proxy | `blip` falls back automatically; try another `--server` or run `blip --doctor`. |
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
