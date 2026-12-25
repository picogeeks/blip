# `blip` Architecture

This document provides a high-level map of the `blip` codebase so contributors can quickly understand how the application is structured, how data flows between threads, and where to make changes.

---

## High-Level Data Flow

```text
  CLI Args / Env Vars / ~/.blip/config.json
                     │
                     ▼
              src/main.rs
        (config resolution & mode dispatch)
                     │
        ┌────────────┴────────────┐
        ▼                         ▼
   Interactive TUI            Headless CLI
    (src/tui.rs)              (src/cli.rs)
        │                         │
        └────────────┬────────────┘
                     ▼
          SpeedTestRunner (src/engine.rs)
    [background threads + Arc<Mutex<RunnerState>>]
       │             │             │
       ▼             ▼             ▼
  src/servers.rs  src/bufferbloat.rs  src/history.rs
  (node catalog)  (scoring & ratings) (SQLite ~/.blip/history.db)
```

---

## Design Principles & Constraints

- **Self-contained binary:** Zero runtime system library dependencies beyond libc/OS primitives. TLS uses `rustls` + `webpki-roots` (no OpenSSL), and SQLite is compiled in via `rusqlite` (`bundled`).
- **Non-blocking UI:** Every network call (speed test, metadata lookup, server catalog refresh, update check) runs on a background `std::thread::spawn` thread so the TUI event loop stays responsive at all times.
- **Cross-platform:** All modules support **Linux**, **macOS**, and **Windows** (`x86_64` and `aarch64`/`arm64`).
- **Privacy by default across every surface:** All PII masking logic is centralized in `src/constants.rs` and respected uniformly across TUI, pretty CLI, JSON, CSV, and Markdown exports.

---

## Module Map (`src/`)

| Module | Responsibility |
| :--- | :--- |
| `src/main.rs` | CLI parsing (`clap`), `CLI > env > config > default` resolution, Unicode setup, and dispatch into TUI or CLI modes. |
| `src/config.rs` | Loads `~/.blip/config.json` (`BLIP_CONFIG`) defensively; invalid/unknown keys become non-fatal warnings surfaced on `stderr` and in `--doctor`. |
| `src/engine.rs` | Core `SpeedTestRunner`, adaptive multi-stream download/upload pipeline, Cloudflare/LibreSpeed/StaticHttp backends, ICMP/HTTP latency & packet loss, parallel loaded-latency & gateway probes, and OS interface/VPN detection. |
| `src/servers.rs` | Built-in Cloudflare & Hetzner nodes, cached LibreSpeed catalog (`~/.blip/servers.json`), custom `config.json` servers, and ID/country resolution. |
| `src/bufferbloat.rs` | `blip Score` (`A+`–`F`), `p95` tail-spike detection, App Readiness ratings, local-vs-upstream gateway diagnosis, and `--explain` glossary text. |
| `src/history.rs` | Thread-safe SQLite `HistoryStore` (`~/.blip/history.db`), idempotent schema migrations, and persisted TUI preferences. |
| `src/export.rs` | CSV, JSON, and Markdown formatters, privacy redaction for exports, and atomic file writes (`.tmp` + rename). |
| `src/tui.rs` | `BlipTuiApp` (`ratatui` + `crossterm`): main dashboard, sparklines, history browser/filter/sort, modals (Run Details, Export Preview, Server Picker, Update/Changelog, Help, Delete Confirm), and keyboard loop. |
| `src/cli.rs` | Headless modes (`--cli`, `--simple`, `--csv`, `--json`, `--format`, `--bufferbloat`, `--history`, `--export`, `--list-servers`, `--changelog`, `--explain`, `--check-update`). |
| `src/doctor.rs` | `--doctor` diagnostics (terminal, TLS, DNS, endpoints, SQLite, config issues, update cache) with `--offline` support. |
| `src/update.rs` | Non-intrusive GitHub Releases update checker, cached `~/.blip/update.json`, embedded `CHANGELOG.md` fallback, install-channel detection, and clipboard/browser helpers. |
| `src/theme.rs` | 10 built-in 256-color palettes and `--no-color` / `NO_COLOR` fallback. |
| `src/constants.rs` | Logos (Unicode & ASCII), glyph modes (Unicode / Nerd Font / ASCII), duration presets (`SIZE_PRESETS`), IATA city lookup, sparkline/bar renderers, and privacy redaction helpers. |
| `src/tests.rs` | Unit tests and offline mock-HTTP (`TcpListener`) tests. |

### Supporting Directories
- `tests/cli_tests.rs` — End-to-end binary integration tests.
- `scripts/verify_release.py` — Offline (and optional `--live`) end-to-end verifier covering update channels, changelog, and server switching.
- `blip-bench/` — Self-contained 3-Stage Benchmark Suite (`stage1_synthetic.py`, `stage2_netem.py`, `stage3_field.py`) comparing `blip` against synthetic truth, Linux kernel `tc netem` + `iperf3`, and reference CLIs.
- `packaging/`, `npm/`, `install.sh`, `install.ps1` — Distribution manifests and installers.
- `docs/` — Methodology (`methodology.md`), domain glossary (`glossary.md`), and release playbook (`RELEASING.md`).

---

## Concurrency, Cancellation & Storage Invariants

1. **Shared telemetry state:** `SpeedTestRunner` guards live progress/metrics behind `Arc<Mutex<RunnerState>>`. The TUI polls snapshots on its render tick without blocking on network I/O.
2. **Cooperative cancellation:** `Arc<AtomicBool>` (`cancel_flag`) is checked between network reads/chunks and forwarded to ICMP subprocesses. A cancelled run **must never** write a partial row to SQLite, and headless `--cli` exits with code `130`.
3. **Thread-safe SQLite & migrations:** `HistoryStore` wraps `rusqlite::Connection` in `Arc<Mutex<Connection>>`. Any new columns added to `results` must use idempotent `ALTER TABLE` migrations inside `HistoryStore::init_and_migrate()` so existing user databases upgrade seamlessly.
4. **Atomic file writes:** State/cache/export files (`~/.blip/update.json`, `~/.blip/servers.json`, exported reports) are written to a sibling `.tmp` file and atomically renamed to prevent corruption.

---

## Common Change Guide ("Where Do I Go To...")

- **Add a new metric:**
  1. Compute/collect in `src/engine.rs` (and `src/bufferbloat.rs` if derived/scored).
  2. Add an idempotent migration & column in `src/history.rs`.
  3. Surface in `src/tui.rs`, `src/cli.rs`, and `src/export.rs` (respecting `--privacy` and `--no-unicode`).
  4. Document formulas in `docs/methodology.md` and terminology in `docs/glossary.md`.
- **Add a new server provider or node:** Start in `src/servers.rs` and backend handling in `src/engine.rs`.
- **Add a CLI flag or config option:** Wire in `src/config.rs` (`resolve_settings`) and `src/main.rs` so precedence stays `CLI > env > config > default`.
- **Add a theme or glyph:** Edit `src/theme.rs` or `src/constants.rs`.

---

## Testing Boundaries

- Every automated test (`cargo test`) **must run completely offline** and never touch real user files (`~/.blip/history.db`, `~/.blip/config.json`, `~/.blip/update.json`).
- Network tests spin up ephemeral local `TcpListener` mocks; storage/config tests use `tempfile::TempDir`.
- Never launch the interactive TUI without flags in automated or headless CI shells.
