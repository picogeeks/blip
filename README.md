```text
██╗     ██╗ ●        
██║     ██║██╗██████╗ 
██████╗ ██║██║██╔══██╗
██████╔╝██║██║██████╔╝
╚═════╝ ╚═╝╚═╝██╔═══╝ 
made with ♥ by picogeeks.com
```

# blip

**A fast, zero-dependency internet speed test CLI + TUI for your terminal.**

`blip` is an internet speed test CLI and interactive TUI for **macOS and Linux** (`x86_64` & `arm64`)—with nothing to install beyond Python 3. Launch the **interactive terminal dashboard** for live speed graphs and run history, or use **CLI & JSON mode** for quick checks, logs, and automation—complete with automatic VPN/interface detection, edge server info, and built-in Privacy Mode.

---

## Demo

### Interactive TUI

![blip interactive TUI demo](assets/demo-tui.gif)

### Headless CLI & JSON Mode

![blip headless CLI demo](assets/demo-cli.gif)

> Both recordings run in **Privacy Mode** (`--privacy`), so ISP, location, IPs, interface, VPN, and edge node are redacted. Regenerate them locally with [`./assets/record.sh`](assets/record.sh) (requires [VHS](https://github.com/charmbracelet/vhs)).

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
- **Interactive Terminal Dashboard:** Watch latency, download, and upload speeds update in real time with smooth progress animations, historical speed-trend sparklines, color-coded metric cards, and a browsable run history with full detail inspection.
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

---

## License

[MIT](LICENSE) © 2026 Soumitri Pattnaik • [picogeeks.com](https://picogeeks.com)
