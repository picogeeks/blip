# `blip-bench` — 3-Stage Benchmark & Accuracy Suite

`blip-bench` is a self-contained, zero-dependency (Python 3.10+ stdlib only) benchmark and regression suite for `blip`, structured into **three progressive verification stages**:

| Stage | Name | What It Tests | Script |
| :---: | :--- | :--- | :--- |
| **Stage 1** | **Synthetic Test** | Local HTTP/1.1 keep-alive simulator enforcing exact aggregate bandwidth (`SharedTokenBucket`), sub-millisecond `precise_sleep` RTT/jitter, and steady/spiky bufferbloat. Cross-OS (macOS/Linux/Windows), zero ISP noise — runs on every PR. | `blip-bench/stage1_synthetic.py` |
| **Stage 2** | **Kernel Emulation** | Real 3-namespace Linux virtual network (`blip_cli ↔ blip_rtr ↔ blip_srv`) with TSO/GSO/GRO disabled, real kernel `htb` shaping, `fq_codel` SQM vs. bloated `bfifo` queues, and real `netem` delay + `2%` packet drops. Validates `blip` directly against `iperf3`, `irtt`, and `librespeed-cli` on the exact same virtual wire in Linux CI. | `blip-bench/stage2_netem.py` |
| **Stage 3** | **Real-World Comparison** | Shuffled multi-round runs on live networks comparing `blip` side-by-side against up to 10 independent speed-test CLIs (`speedtest`, `speedtest-go`, `cfspeedtest`, `cloudflare-speed-cli`, `speedtest-tui`, `speed-cloudflare-cli`, `ndt7-client`, `librespeed-cli`, `networkQuality`, `fast`), with regression gating and public ledger publishing. | `blip-bench/stage3_field.py` |

> **Public Ledger Policy:** Only **GitHub Actions CI (`ubuntu-latest`)** results comparing **shipped versions** (e.g., `v0.10.2` vs `v0.11.0`) are published to `benchmarks/public/releases.json`, `docs/benchmarks/index.html`, and `picogeeks.com/tools/blip/benchmarks`. Local home/Wi-Fi runs stay private in gitignored `benchmarks/results.jsonl`.

---

## Quick Start

```bash
# 1. Build release binary
cargo build --release

# 2. Stage 1 · Synthetic Test (cross-OS, offline, zero ISP noise)
python3 blip-bench/stage1_synthetic.py --assert --json-out /tmp/stage1.json

# 3. Stage 2 · Kernel Emulation (Linux with sudo + iproute2/iperf3)
sudo python3 blip-bench/stage2_netem.py --assert --json-out /tmp/stage2.json

# 4. Stage 3 · Real-World Comparison (shuffled rounds across installed CLIs)
python3 blip-bench/stage3_field.py --rounds 3 --shuffle \
  --stage1-json /tmp/stage1.json \
  --tag "local-check"

# 5. A/B regression gate against a previous shipped binary
python3 blip-bench/stage3_field.py --rounds 3 --shuffle \
  --baseline-bin /path/to/blip-v0.10.2 \
  --stage1-json /tmp/stage1.json \
  --assert-no-regression
```

---

## Stage 1 · Synthetic Test Profiles (`blip-bench/stage1_synthetic.py`)

| Profile | Simulated Ground Truth | What It Validates |
| :--- | :--- | :--- |
| `dsl-10m-2m` | `10 Mbps ↓ / 2 Mbps ↑`, `40 ms` RTT | Slow asymmetric upload `SO_SNDBUF` accuracy & 2-stream stability |
| `regional-50m-75ms` | `50/50 Mbps`, `75 ms` RTT | High-RTT Stage-0 scaling & upload turnaround accuracy |
| `fiber-100m-20ms` | `100/100 Mbps`, `20 ms` RTT | 4→6 stream steady-state throughput |
| `bloat-steady-d` | `50/25 Mbps`, `20 ms` → `+250 ms` load | Warmup sync & Grade `D` bufferbloat calibration |
| `bloat-spiky` | `50/50 Mbps`, alternating `+320 ms` spikes (60% duty) | Exposes sequential single-socket length-biased under-sampling |
| `idle-spike-resilience` | `50/50 Mbps`, 2× `+180 ms` idle spikes + `+110 ms` bloat | Ensures transient Wi-Fi idle hiccups don't skew jitter or mask Grade `C` bloat |

---

## Stage 2 · Kernel Emulation Profiles (`blip-bench/stage2_netem.py`)

| Profile | Kernel `tc` Configuration | What It Validates |
| :--- | :--- | :--- |
| `kernel-50m-20ms-fqcodel` | `50/25 Mbps` `htb` + `fq_codel`, `20 ms` `netem` | Clean SQM router throughput vs. `iperf3` & low bufferbloat |
| `kernel-100m-40ms-fqcodel` | `100/100 Mbps` `htb` + `fq_codel`, `40 ms` `netem` | Higher-BDP multi-stream TCP saturation vs. `iperf3` |
| `kernel-50m-20ms-bloated-fifo` | `50/25 Mbps` `htb` + `1500 KB bfifo`, `20 ms` `netem` | Real Linux TCP CUBIC queue filling & bufferbloat detection |
| `kernel-50m-20ms-loss4pct` | `50/25 Mbps` `htb` + `fq_codel`, `20 ms` + `4%` `netem` loss (`100` ICMP probes) | Real kernel packet drop detection vs. `irtt` |

---

## Installing Reference CLIs for Stage 3

`stage3_field.py` automatically checks `PATH`, `~/.cargo/bin`, and `~/go/bin`, skipping any CLI that isn't installed.

### macOS
```zsh
# Apple networkQuality is built-in (/usr/bin/networkQuality)
brew tap teamookla/speedtest && brew install teamookla/speedtest/speedtest
cargo install cfspeedtest cloudflare-speed-cli speedtest-tui
go install github.com/m-lab/ndt7-client-go/cmd/ndt7-client@latest
go install github.com/showwin/speedtest-go@latest
go install github.com/librespeed/speedtest-cli@latest && ln -sf "$HOME/go/bin/speedtest-cli" "$HOME/go/bin/librespeed-cli"
npm install -g fast-cli
```

### Linux (Debian / Ubuntu)
```bash
sudo apt-get install -y iproute2 iperf3 ethtool irtt   # Stage 2 Kernel Emulation
cargo install cfspeedtest cloudflare-speed-cli
go install github.com/m-lab/ndt7-client-go/cmd/ndt7-client@latest
go install github.com/showwin/speedtest-go@latest
go install github.com/librespeed/speedtest-cli@latest && ln -sf "$HOME/go/bin/speedtest-cli" "$HOME/go/bin/librespeed-cli"
```

---

## Key CLI Options (`blip-bench/stage3_field.py`)

| Flag | Default | Description |
| :--- | :--- | :--- |
| `--tools` | all 11 | Subset of `blip,speedtest,speedtest-go,cfspeedtest,cloudflare-speed-cli,speedtest-tui,speed-cloudflare-cli,ndt7-client,librespeed-cli,networkQuality,fast` |
| `--rounds` | `1` | Number of interleaved rounds |
| `--shuffle` / `--no-shuffle` | auto (`rounds>=2`) | Randomize tool order each round to remove ordering bias |
| `--baseline-bin` | — | Previous shipped `blip` binary for head-to-head A/B comparison |
| `--stage1-json` (`--lab-json`) | — | Attach Stage 1 Synthetic Test JSON report |
| `--stage2-json` | — | Attach Stage 2 Kernel Emulation JSON report |
| `--assert-no-regression` | `false` | Exit non-zero if `blip` regresses vs. `--baseline-bin` or fails Stage 1/Stage 2 |
| `--publish` | `false` | Upsert sanitized record into `benchmarks/public/releases.json` & rebuild `docs/benchmarks/index.html` |
| `--ci-run-url` | — | Link to the GitHub Actions run that produced this benchmark entry |
| `--env-label` | — | Environment label (e.g. `GitHub Actions · Ubuntu x86_64`) |
| `--methodology-version` | auto | Methodology version tag (e.g. `M2`, `M3`) |
| `--notes` | `""` | Plain-English release notes / remarks |
| `--compare-versions` | `false` | Print version-by-version summary from local `results.jsonl` |
| `--report` | `false` | Regenerate local & public HTML dashboards |
