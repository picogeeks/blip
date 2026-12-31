# `assets/` — README demo recordings

These files exist **only** to generate the GIFs and preview screenshot embedded in the
top-level [`README.md`](../README.md). Nothing here is required to build or run `blip`.

| File | Tracked | Purpose |
| :--- | :---: | :--- |
| `demo-tui.gif` | yes | Hero TUI recording (live adaptive test, sticky `LIVE QUALITY` header, `[T]` cycle, `[Enter]` Run Details) |
| `demo-tui.png` | yes | Static `1320×790` hero screenshot of the `v0.12.0` interactive TUI |
| `demo-compare.gif` | yes | Side-by-side run comparison (two-tap `[Space]` check, `COMPARE #A vs #B` table, `↑`/`↓` row cursor, `[S]` swap, `[→]` step, `[Y]` copy MD) |
| `demo-spotlight.gif` | yes | `Ctrl+K` Spotlight universal search (live theme preview, chained stay-open tweaks, `#fiber` run jump) |
| `demo-servers.gif` | yes | `[G]` Server Picker (Ed25519 verified registry, `Link` capacity tiers, live RTT sort, `/` filter, `*` pin) |
| `demo-serve.gif` | yes | Side-by-side `tmux` split of `blip --serve` monitor and live loopback `blip --server` client |
| `demo-workflow.gif` | yes | `[N]` redesigned Note modal, `[E]` rendered Markdown export + `[R]` Raw toggle, `[?]` in-place tab filter |
| `demo-cli.gif` | yes | Combined headless CLI & output formats (`--cli --note`, `--history --md`, `--simple`, `--json`) |
| `demo-*.tape` | yes | [VHS](https://github.com/charmbracelet/vhs) scripts for all 7 recordings |
| `seed_demo_db.py` | yes | Seeds a throwaway SQLite DB with chronological `v0.12.0` demo runs |
| `record.sh` | yes | One-command regeneration wrapper (supports optional tape names) |
| `demo.db` | **no** | Throwaway seeded database; created by `record.sh`, covered by `*.db` in `.gitignore` |

## Regenerating the GIFs

```bash
./assets/record.sh                 # record all 7 GIFs + demo-tui.png
./assets/record.sh demo-spotlight  # record a single tape
```

Requires `vhs`, `ttyd`, `ffmpeg`, `tmux`, `gifsicle` (optional), `JetBrainsMono Nerd Font`, and `python3` on `PATH`:

```bash
# macOS
brew install vhs tmux gifsicle
brew install --cask font-jetbrains-mono-nerd-font
```

## Privacy

All internet-facing tapes pass `--privacy`, so published GIFs redact ISP, location,
public/LAN IP, interface device name, VPN, and edge node. `demo-serve.tape` runs strictly
against `127.0.0.1:5210` loopback (skipping external lookups). Seeded rows use RFC 5737
(`203.0.113.42`) and RFC 3849 (`2001:db8::42`) documentation-only IP addresses.

> **Never** point `seed_demo_db.py` at your real `~/.blip/history.db`, and never let a
> tape run against the default DB path.
