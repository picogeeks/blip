# `blip` Industrial Benchmark & Regression Suite

`blip` uses a **two-tier benchmark architecture** so engine accuracy is verified both against **exact deterministic ground truth** (zero ISP variance) and against **real-world industry CLIs**:

1. **Tier 1 — Deterministic Synthetic Ground-Truth Lab (`scripts/lab_bench.py`)**
   Spins up a local multithreaded HTTP/1.1 keep-alive mock server enforcing exact aggregate bandwidth (`SharedTokenBucket`), exact RTT/jitter, and load-dependent bufferbloat (steady and spiky 50%-duty-cycle bursts). Runs in CI on every PR touching `src/engine.rs` / `src/bufferbloat.rs` with hard `--assert` pass/fail tolerances.
2. **Tier 2 — Real-World Multi-CLI Field Harness (`scripts/benchmark.py`)**
   Runs `blip` sequentially with randomized per-round ordering (`--shuffle`) against installed reference CLIs (`speedtest`, `cfspeedtest`, `speed-cloudflare-cli`, `ndt7-client`, `librespeed-cli`, `networkQuality`, `fast`), tracks speed, spread/ISP noise, jitter, packet loss, loaded latency, `blip Score`, CPU %, and Peak RAM, enforces `--assert-no-regression`, and publishes privacy-scrubbed release records to `benchmarks/public/releases.json` + `docs/benchmarks/index.html`.

---

## TL;DR

```bash
# 1. Build release binary
cargo build --release

# 2. Run Tier-1 deterministic ground-truth lab (fast, offline, zero ISP noise)
python3 scripts/lab_bench.py --assert --json-out /tmp/lab.json

# 3. Run Tier-2 shuffled 3-round comparison against all installed reference CLIs
python3 scripts/benchmark.py --rounds 3 --shuffle --lab-json /tmp/lab.json --tag "home-fiber"

# 4. A/B gate against a previous release binary (fails if accuracy regresses)
python3 scripts/benchmark.py --rounds 3 --shuffle \
  --baseline-bin /path/to/blip-v0.10.2 \
  --lab-json /tmp/lab.json \
  --assert-no-regression

# 5. Publish sanitized entry to public ledger + regenerate GitHub Pages dashboard
python3 scripts/benchmark.py --rounds 3 --shuffle --lab-json /tmp/lab.json \
  --publish --env-label "Home Wi-Fi 50M (IN)" \
  --methodology-version M3 \
  --notes "v0.11.0: paced idle ping, overlapped loaded probes, Server-ACK upload"
```

Local working outputs (`benchmarks/results.jsonl`, `benchmarks/latest.md`, `benchmarks/report.html`) are gitignored and stay private on your machine. Only privacy-scrubbed release records (`benchmarks/public/releases.json` and `docs/benchmarks/index.html`) are committed publicly.

---

## Installing Reference CLIs

Both scripts require **Python 3.10+** (standard library only, zero `pip` packages) and automatically skip any CLI that isn't installed.

### macOS
```zsh
# Apple networkQuality is built-in (/usr/bin/networkQuality)
brew tap teamookla/speedtest && brew install teamookla/speedtest/speedtest
cargo install cfspeedtest               # Cloudflare edge CLI (same edge as blip!)
go install github.com/m-lab/ndt7-client-go/cmd/ndt7-client@latest  # M-Lab ndt7
brew install librespeed/tap/librespeed-cli
npm install -g fast-cli                 # optional: Netflix Fast CLI
```

### Linux
```bash
# Ookla Speedtest CLI (https://www.speedtest.net/apps/cli)
cargo install cfspeedtest
go install github.com/m-lab/ndt7-client-go/cmd/ndt7-client@latest
npm install -g fast-cli
```

### Windows (PowerShell)
```powershell
winget install Ookla.Speedtest.CLI
cargo install cfspeedtest
npm install -g fast-cli
```

---

## Tier-1 Synthetic Ground-Truth Profiles (`scripts/lab_bench.py`)

| Profile | Ground Truth | What It Tests |
| :--- | :--- | :--- |
| `dsl-10m-2m` | `10 Mbps ↓ / 2 Mbps ↑`, `40 ms` RTT | Slow asymmetric upload `SO_SNDBUF` accuracy & 2-stream stability |
| `regional-50m-75ms` | `50/50 Mbps`, `75 ms` RTT | High-RTT Stage-0 scaling & upload RTT turnaround accuracy |
| `fiber-100m-20ms` | `100/100 Mbps`, `20 ms` RTT | 4→6 stream steady-state throughput |
| `bloat-steady-d` | `50/25 Mbps`, `20 ms` → `+250 ms` load | Warmup sync & Grade `D` bufferbloat calibration |
| `bloat-spiky` | `50/50 Mbps`, alternating `+320 ms` spikes (60% duty) | Exposes sequential single-socket length-biased under-sampling |
| `idle-spike-resilience` | `50/50 Mbps`, 2× `+180 ms` idle spikes + `+110 ms` bloat | Ensures transient Wi-Fi idle hiccups don't skew jitter or mask Grade `C` bloat |

---

## Key CLI Options (`scripts/benchmark.py`)

| Flag | Default | Description |
| :--- | :--- | :--- |
| `--tools` | all 8 | Subset of `blip,speedtest,cfspeedtest,speed-cloudflare-cli,ndt7-client,librespeed-cli,networkQuality,fast` |
| `--rounds` | `1` | Number of interleaved rounds |
| `--shuffle` / `--no-shuffle` | auto (`rounds>=2`) | Randomize tool execution order each round to remove ordering bias |
| `--baseline-bin` | — | Previous `blip` release binary for head-to-head A/B comparison |
| `--lab-json` | — | Attach Tier-1 `lab_bench.py` JSON report |
| `--assert-no-regression` | `false` | Exit non-zero if `blip` regresses vs `--baseline-bin` or fails Tier-1 lab |
| `--publish` | `false` | Upsert privacy-scrubbed record into `benchmarks/public/releases.json` & rebuild `docs/benchmarks/index.html` |
| `--env-label` | — | Privacy-safe environment label for public ledger (e.g. `Home Wi-Fi 50M (IN)`) |
| `--methodology-version` | auto | Methodology tag (e.g. `M2`, `M3`) |
| `--notes` | `""` | Plain-English issue / fix / result remarks |
| `--compare-versions` | `false` | Print version-by-version summary from `results.jsonl` |
| `--report` | `false` | Regenerate local & public HTML dashboards |
