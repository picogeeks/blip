```text
██╗     ██╗ ●        
██║     ██║██╗██████╗ 
██████╗ ██║██║██╔══██╗
██████╔╝██║██║██████╔╝
╚═════╝ ╚═╝╚═╝██╔═══╝ 
made with ♥ by piccogeek.com
```

# blip

**A zero-dependency terminal bandwidth & latency monitor.**

`blip` is a self-contained, single-file Python 3 Terminal User Interface (TUI) and CLI internet speed test & historical bandwidth monitor. It measures latency, download, and upload throughput, detects your active network interface and VPN tunnel, resolves your edge node, and stores run history in SQLite.

---

## Installation

### Run from Source (Available Now)

`blip` uses only the Python 3 standard library—no `pip install` required (macOS and Linux):

```bash
git clone https://github.com/piccogeek/blip.git
cd blip
python3 blip.py
```

### Prebuilt Binaries & Install Script (Planned)

An automated install script and standalone PyInstaller binaries are planned for:

| Platform | Architectures |
| :--- | :--- |
| **macOS** | `x86_64` (Intel), `arm64` (Apple Silicon) |
| **Linux** | `x86_64`, `arm64` (`aarch64`) |
| **Windows** | `x86_64`, `arm64` |

Once available, the install script will download the matching PyInstaller binary for your OS/architecture and place `blip` onto your system `PATH` with no Python runtime required.

---

## Usage

### Interactive TUI

```bash
python3 blip.py
```

### Headless CLI & JSON Mode

```bash
# Run a speed test in headless CLI mode (prints logo, logs, and summary)
python3 blip.py --run

# Run a 50 MB download / 20 MB upload test
python3 blip.py --run --size 50

# Run with Privacy Mode enabled (PII redacted)
python3 blip.py --run --privacy

# Output structured JSON without saving to history.db
python3 blip.py --run --json --no-save

# Print the 20 most recent saved runs from history.db
python3 blip.py --history

# Dump all saved runs as JSON with Privacy Mode enabled
python3 blip.py --history 0 --privacy --json
```

---

## Reference

### TUI Keybindings

| Key | Action |
| :--- | :--- |
| `R` | Start a new speed test |
| `S` | Cycle payload preset (`25 MB` → `50 MB` → `100 MB`) |
| `↑` / `↓` | Browse test history rows |
| `Enter` | Open run details modal (`Esc`, `Enter`, `Q`, or `C` to close; `←`/`→` or `↑`/`↓` to step runs) |
| `P` | Toggle Privacy Mode |
| `D` | Delete the selected run from SQLite history |
| `Q` | Quit `blip` |

### CLI Flags

| Flag | Default | Description |
| :--- | :--- | :--- |
| `-v`, `--version` | — | Show `blip` version and exit |
| `--run`, `--cli` | `False` | Run speed test in non-TUI CLI mode and print logs to `stdout` |
| `--history [N]` | `20` | Print saved test history from SQLite to `stdout` (`0` for all runs) |
| `-s`, `--size {25,50,100}` | `25` | Download payload preset in MB (`25`, `50`, or `100`) |
| `-p`, `--privacy` | `False` | Enable Privacy Mode (redact ISP, location, IPs, device, VPN, edge) |
| `--no-save` | `False` | Do not save CLI test result to SQLite history (CLI mode only) |
| `--db PATH` | `~/.blip/history.db` | Custom path to the SQLite history database |
| `--json` | `False` | Output CLI test result as JSON (implies `--run`) |
| `--no-color` | `False` | Disable ANSI colors in CLI mode |

### Payload Presets

| Preset | Download Payload | Upload Payload |
| :--- | :---: | :---: |
| `25 MB` *(default)* | 25 MB | 10 MB |
| `50 MB` | 50 MB | 20 MB |
| `100 MB` | 100 MB | 25 MB |

---

## Features & Details

- **Zero External Dependencies:** Built entirely on the Python 3 standard library (`curses`, `sqlite3`, `http.client`, `ssl`, `threading`, `json`, `argparse`).
- **Interactive TUI (`curses`):** Rounded Unicode box layout, 256-color semantic palette (with automatic 16-color fallback), live animated status dot and equalizer bars, sub-character eighth-block progress bar, `SPEED TRENDS` sparklines synced to your selected row, and an `82x27` minimum terminal layout guard.
- **Resilient Speed Test Engine:**
  - **Primary (`speed.cloudflare.com`):** Fetches metadata (`/meta`), measures median RTT over 4 timed requests after warmup, and streams download (`/__down`) and upload (`/__up`) payloads.
  - **Automatic Fallback:** Falls back to `ipinfo.io`, `nbg1-speed.hetzner.com`, and `postman-echo.com` if Cloudflare returns an HTTP 403 / WAF block.
- **Interface & VPN Decoupling:** Separates physical interfaces (`Wi-Fi`, `Ethernet`, etc.) from active VPN tunnels (`utun`, `wg`, `tailscale`, `tun`, `tap`, etc.) on macOS and Linux.
- **Local History (`~/.blip/history.db`):** Persists all test runs in SQLite with automatic schema migration.

### Privacy Mode

When Privacy Mode is enabled (`-p` / `--privacy` or `P` in the TUI), `blip` redacts sensitive metadata across all UI surfaces and CLI `stdout` logs:

- **ISP:** `ISP Hidden` / `ISP Hidden (AS•••••)`
- **Location:** `Location Hidden`
- **Public IP & LAN IP:** `•••.•••.•••.•••`
- **Interface:** Keeps media type (`Wi-Fi`, `Ethernet`), masks device name as `(•••)`
- **VPN:** `•••` when active (blank when inactive)
- **Edge Node:** `••• (Location Hidden)`
