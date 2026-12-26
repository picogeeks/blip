# `blip` Methodology, **`blip Score`**, & Formulas

**Current Methodology Version:** `M3` (`v0.11.0+`) — emitted as `"methodology_version": "M3"` in `blip --cli --json`.

This document explains exactly how `blip` measures throughput, latency, jitter, packet loss, **bufferbloat (`blip Score`)**, and **app readiness ratings** — with zero black boxes.

You can also view a compact summary directly in the terminal with `blip --explain` or by pressing **`?`** inside the TUI (or inside the Run Details modal). Public benchmark accuracy ledgers are published at [`docs/benchmarks/index.html`](benchmarks/index.html) and [picogeeks.com/tools/blip/benchmarks](https://picogeeks.com/tools/blip/benchmarks).

---

## 1. Plain-English Glossary

- **Idle Latency (Ping):** Median round-trip time (ms) across **16 paced HTTP probes** (`>= 50 ms` cadence on a warmed HTTP/1.1 keep-alive TLS connection) when the network is quiet. On Cloudflare endpoints, server processing time (`Server-Timing: cfRequestDuration`) is subtracted so the figure reflects network RTT.
- **Jitter:** Average bounce between consecutive ping samples (`mean(|RTT[i] - RTT[i-1]|)` — the same sequential deviation formula used by Cloudflare). Pacing 16 probes across `>= 800 ms` prevents a single brief Wi-Fi hiccup from dominating the reading.
- **Packet Loss (Idle & Loaded):** Percentage of probes that never returned.
  - On **Cloudflare** endpoints, `blip` runs pure-Rust **RFC 5389 UDP STUN** probes (`stun.cloudflare.com:3478`, **200 packets @ 20 ms** normally → `0.5%` precision; **400 packets @ 15 ms** in `--bufferbloat` soak → `0.25%` precision) concurrently with idle HTTP probes — measuring the real UDP data plane used by video calls and online gaming with zero external dependencies or root privileges. During Download and Upload phases on Cloudflare, a background UDP STUN prober (`40 pps`, synced to warmup with a `1000 ms` in-flight drain cutoff) also measures **loaded packet loss** (`down_loss_pct` / `up_loss_pct`).
  - If UDP 3478 is firewalled — or on non-Cloudflare servers — `blip` automatically falls back to **OS ICMP** (**native Win32 `IcmpSendEcho`** via `iphlpapi.dll` on Windows for `50`/`100` probes at `50 ms` pacing, or `ping` on macOS/Linux for `50`/`100` probes at `0.1s` with `0.2s` fallback → `1–2%` precision), and finally to **HTTP probe loss** if ICMP is 100% blocked.
- **Loaded Latency:** Round-trip time measured *while* download or upload is running at full saturation using a **fixed-cadence pool of 6 pre-warmed keep-alive probe workers** (`150 ms` cadence normally, `100 ms` in `--bufferbloat` soak, `5s` probe timeout, `Server-Timing` subtracted on Cloudflare). Launching probes on a fixed wall-clock tick even when an earlier probe is stalled inside a heavy lag spike eliminates length-biased under-sampling of bursty bufferbloat, and results are ordered chronologically by launch timestamp with warmup synced to transfer stream scaling. In `--bufferbloat` mode, the summary prints `med`, `mean`, `p95`, and `max` loaded latency for both directions.
- **Bufferbloat (`+Δ ms`):** Extra latency added by full router, modem, or ISP queues under load:
  ```text
  down_bloat_ms = max(0, down_loaded_median_ms - idle_ping_ms)
  up_bloat_ms   = max(0, up_loaded_median_ms   - idle_ping_ms)
  ```
- **`p95` (95th Percentile):** Sort steady-state loaded RTT samples ascending and take the linearly interpolated 95th percentile (`pos = 0.95 × (n - 1)`, Hyndman & Fan Type 7 — matching NumPy/R/Excel `PERCENTILE.INC`). Shows how bad real lag spikes feel while ignoring the single worst freak glitch.

---

## 2. Throughput Measurement

- **Adaptive Multi-Stream Concurrency (Multi-Gigabit Ready):** Starts download with `2` parallel TLS/HTTP streams and upload with `2` streams (`4` streams / `512 KB–1 MB` initial chunks when download just proved `>=500 Mbps` / `>=2 Gbps`, keeping slow `<500 Mbps` links at `2` streams / `128 KB`), scaling dynamically (`2` for `<8 Mbps`, `4` for `8–100`, `6` for `100–500`, `8` for `500–1500`, `12` for `1500–3000`, `16` for `>=3000 Mbps` on Cloudflare/LibreSpeed; capped at `4` for static HTTP mirrors) at `0.6s` + `1.6s` on download and `0.7s` + `1.8s` + `3.0s` (on `>=8s` runs) on upload. Override with `--streams N`.
- **Time-Bounded Phases & Smart Auto-Ceiling:** Runs `Quick (4s)`, `Standard (8s, default)`, or `Extended (12s)` per phase (override with `--duration SECS`), bounded by safety byte ceilings (`500 MB / 1 GB / 2 GB` down, `250 MB / 500 MB / 1 GB` up; override with `--max-bytes MB`). On `>= 1 Gbps` links where `--max-bytes` was not explicitly set, `blip` automatically stretches the byte ceiling up to `10 GB` so multi-gigabit runs complete their full steady-state duration without cutting off early. Bufferbloat soak mode (`--bufferbloat` / `[B]`) enforces at least `12s` and `Extended` byte ceilings unless `--max-bytes` is explicitly set.
- **Download:** Samples aggregate bytes every `100 ms` via lock-free atomic counters using `1 MB` I/O buffers (excluding connection/TTFB setup), dynamically scales Cloudflare chunks (`50 MB → 100 MB` at `>= 500 Mbps` → `250 MB` at `>= 1.5 Gbps`) to minimize multi-gigabit turnaround stalls, excludes the initial `1.2s` TCP slow-start warmup (extended to `1.6s` on Stage-0 scale-up or `2.2s` on Stage-1 scale-up), keeps `0.0` draining ticks, and computes a **10% symmetric trimmed mean**.
- **Upload (Server-ACK OLS Regression):** Sends incompressible `xorshift64` payloads (`1 MB` source buffer) with throughput-scaled HTTP POST chunks (`128 KB → 256 KB → 512 KB → 1 MB → 4 MB → 8 MB → 16 MB → 24 MB`, staggered across odd/even workers to avoid synchronized convoy waves). Every time the server confirms complete receipt of a chunk with **`HTTP 200 OK`**, `blip` records `(t_ack, cumulative_acked_bytes)`. Steady-state upload throughput is computed as the **Ordinary Least Squares (OLS) linear regression slope** across all steady-state server-acknowledged arrivals after warmup:
  ```text
  slope (bytes/s) = Σ (t_i - t̄)(B_i - B̄) / Σ (t_i - t̄)²
  upload_mbps     = (slope × 8) / 1,000,000
  ```
  Because only server-confirmed bytes enter the regression, local OS socket send-buffer (`SO_SNDBUF`) bursts and boundary drains cannot inflate or deflate the result. Short or ultra-slow runs with too few steady ACKs fall back cleanly to steady-state wire-drain delta, and reported `up_mb` is clamped to honest wire-transferred volume rather than aborted buffer reads.

---

## 3. **`blip Score`** (Bufferbloat Grade: `A+` to `F`)

`blip Score` uses **Waveform's bufferbloat grade cutoffs** applied to the **median** added latency (`+Δ ms`) in whichever direction is **worse** (whereas Waveform grades on mean added latency, `blip` grades on outlier-resistant median and separately flags `tail_spike` when `p95` added latency exceeds `max(2.5 × median_bloat, median_bloat + 40 ms)` and `>= 60 ms`):

```text
grade_basis_ms = max(down_bloat_ms, up_bloat_ms)
```

| **blip Score** | Added Latency (`+Δ ms`) | Meaning |
| :---: | :---: | :--- |
| **`A+`** | `< 5 ms` | Rock-solid under load — virtually zero queueing delay |
| **`A`** | `5 – 29 ms` | Excellent — smooth gaming, calls, and remote work |
| **`B`** | `30 – 59 ms` | Good — minor spikes possible under full saturation |
| **`C`** | `60 – 199 ms` | Fair — noticeable lag during big downloads/uploads |
| **`D`** | `200 – 399 ms` | Poor — calls and games likely stutter under load |
| **`F`** | `≥ 400 ms` | Severe bufferbloat — heavy queueing delay under load |

### Saturation Guard (`--plan` & Auto-Confidence)

A bufferbloat test can only expose ISP/router queueing if the link is genuinely saturated. If a weak Wi-Fi laptop bottlenecks at 80 Mbps on a 300 Mbps fiber plan, the ISP queue never fills and the grade can look falsely optimistic (`A+`). `blip` emits a `saturation` confidence report on every run (and prints a `Caution` banner in `BLIP SUMMARY` whenever `confident: false`):

- **Plan check (Waveform's ≥75% rule):** Pass `--plan <DOWN[/UP]>` (e.g., `--plan 300/100`) or set `plan_down_mbps` / `plan_up_mbps` in `~/.blip/config.json`. Reaching `< 75%` of your expected plan triggers a low-confidence saturation warning.
- **Steady-window check:** Flags runs whose post-warmup steady window is `< 2.5s` (e.g., very short `--duration`).
- **TCP plateau check:** Flags phases where the final 25% median throughput is still `> 1.40×` higher than the earlier steady window (TCP had not yet reached a flat plateau).

---

## 4. App Readiness Ratings

Each category is rated **Good (`●`)**, **Fair (`◐`)**, or **Poor (`○`)**, showing the **exact limiting metric** when below Good (and disclosing `bloat n/a` if loaded latency wasn't measured):

| Category | Good (`●`) | Fair (`◐`) | Poor (`○`) |
| :--- | :--- | :--- | :--- |
| **Web / 4K** | `down ≥ 25 Mbps`, `loss ≤ 1.0%` | `down ≥ 10 Mbps`, `loss ≤ 3.0%` | Otherwise |
| **Calls** | `down ≥ 5`, `up ≥ 3`, `idle < 150 ms`, `bloat < 60 ms`, `jitter < 25 ms`, `loss < 1%` | `down ≥ 2`, `up ≥ 1`, `idle < 250 ms`, `bloat < 150 ms`, `jitter < 50 ms`, `loss < 2.5%` | Otherwise |
| **Gaming** | `down ≥ 5`, `up ≥ 1`, `idle < 50 ms`, `bloat < 30 ms`, `p95_bloat < 60 ms`, `jitter < 15 ms`, `loss = 0%` | `down ≥ 2`, `up ≥ 0.5`, `idle < 90 ms`, `bloat < 60 ms`, `p95_bloat < 120 ms`, `jitter < 30 ms`, `loss < 1%` | Otherwise |
| **SSH / RDP** | `idle < 100 ms`, `bloat < 30 ms`, `p95_bloat < 60 ms`, `jitter < 20 ms`, `loss < 0.5%` | `idle < 200 ms`, `bloat < 80 ms`, `p95_bloat < 150 ms`, `jitter < 40 ms`, `loss < 1.5%` | Otherwise |

*(When `p95` is not available — e.g., legacy history rows — `Gaming` and `SSH / RDP` fall back to median `bloat`.)*

---

## 5. Gateway Diagnosis & What To Do If Your Grade Is `C`, `D`, or `F`

In bufferbloat soak mode (`--bufferbloat` or `[B]` in the TUI), `blip` streams a single long-lived local `ping` process to your default gateway during download and upload (excluding the same synchronized warmup window), comparing the gateway's steady-state bloat against the same direction's internet bloat to distinguish **Likely local** (Wi-Fi/router queue), **Likely upstream** (modem/ISP queue), and **Mixed** (both local and upstream adding significant delay). *(Note: some consumer routers deprioritize ICMP replies to their own CPU under heavy forwarding load, which can make local gateway pings appear higher than forwarded latency.)*

1. **Test over Ethernet** — Wi-Fi airtime contention frequently causes latency spikes that look like bufferbloat.
2. **Test without VPN** — encrypted tunnels add latency and can introduce queueing overhead.
3. **Enable SQM / CAKE** on your router (available on OpenWrt, UniFi, and many modern routers) to keep queues small under full load.

---

## 6. Versioned Methodology Changelog

Whenever `blip` changes how metrics are sampled or computed, the methodology generation increments and is logged below so historical trends remain transparent and apples-to-apples comparable.

| Methodology | First `blip` Version | Summary of Formula / Engine Changes | Expected Impact vs Previous Version |
| :---: | :---: | :--- | :--- |
| **`M3`** | `v0.11.0` | • **Upload Server-ACK OLS:** Replaced client-side reader delta with OLS regression over server-confirmed `HTTP 200 OK` chunk arrivals (`128 KB–24 MB` staggered ladder) and clamped `up_mb` to honest wire volume. *(Refined in `v0.11.1`: download-hinted upload start of `4` streams / `512 KB–1 MB` on `>=500 Mbps` / `>=2 Gbps` links, un-diluted post-Stage-1 `1.8s` scaling, `3.0s` Stage-2b scale check on `>=8s` runs, and `24 MB` tier at `>=3 Gbps`.)*<br>• **Overlapped Loaded Probing & Saturation Guard:** Switched `LoadedLatencyProbe` to a 6-worker fixed-cadence pool (`150 ms` / `100 ms`) synced to transfer `phase_t0` & `warmup_ms`; added `--plan` / `plan_down_mbps` / `plan_up_mbps` ≥75% Saturation Guard, steady-window & TCP plateau checks, and `mean` display in `--bufferbloat`.<br>• **UDP STUN + Loaded Loss + Native Windows ICMP:** Added RFC 5389 UDP STUN loss on Cloudflare (`200`/`400` packets → `0.5%`/`0.25%` precision) plus loaded UDP loss (`down_loss_pct`/`up_loss_pct`), native Win32 `IcmpSendEcho` (`50`/`100` probes) on Windows, `50`/`100` concurrent Unix ICMP probes (`0.1s` with `0.2s` fallback), and 16 paced (`>=50 ms`) idle HTTP probes.<br>• **Multi-Gigabit Stage A & `--fastest`:** Scaled auto streams up to `12–16` (`>=1.5 / >=3 Gbps`), `250 MB` Cloudflare chunks, `1 MB` I/O buffers, auto-stretched ceilings on `>=1 Gbps`, streaming gateway probe, and parallel `--fastest` server auto-picker. | • Slow/asymmetric uploads (`1–10 Mbps`) and mid-speed uploads (`25–80 Mbps`) become significantly more accurate (eliminating `SO_SNDBUF` ±8–14% drift and `up_mb` over-counting), while high-RTT multi-gigabit uploads (`v0.11.1`) scale cleanly to `16` streams (`+88.5%` upload on Azure CI, `4.52 → 8.52 Gbps`, with zero slow-DSL regression).<br>• Packet loss gains 4×–20× finer resolution (`0.5%`/`0.25%` on UDP STUN, `1–2%` on native Windows/Unix ICMP) and now detects congestion-induced loaded packet loss during download/upload.<br>• Bursty/spiky bufferbloat links that previously under-reported loaded latency now report **higher (more truthful) loaded latency & stricter grades** because spikes are no longer under-sampled, while under-saturated links surface an explicit saturation caution.<br>• Idle jitter on noisy Wi-Fi becomes markedly more stable. |
| **`M2`** | `v0.10.0` | • Warm HTTP/1.1 keep-alive reuse for idle warmup + 10 probes.<br>• Cloudflare `Server-Timing: cfRequestDuration` subtraction on idle and loaded RTTs.<br>• Pre-teardown throughput snapshot, incompressible `xorshift64` upload payload, wire-drain stream scaling.<br>• `5s` loaded latency timeout with timeout accounting, Hyndman & Fan Type 7 `p95`, true even-length medians, directional/mixed gateway diagnosis, and HTTP loss fallback when ICMP is 100% blocked. | • Eliminated TLS-handshake inflation on idle ping and edge-processing noise on Cloudflare.<br>• Eliminated upload burst inflation on slow links and survivor bias on Grade-F bufferbloat spikes. |
| **`M1`** | `v0.9.0` | • Introduced adaptive multi-stream engine (`2→4→6→8` streams), time-bounded phases (`4s`/`8s`/`12s`), `100 ms` atomic sampling, `1.2s` warmup exclusion, and `10%` trimmed mean. | • Replaced single-stream fixed-MB transfers (`<= v0.8.x`), unlocking accurate 100 Mbps–1+ Gbps throughput measurement. |
