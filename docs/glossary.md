# `blip` Domain & Networking Glossary

A plain-English reference for the networking, measurement, and open-source terms used across `blip`, its documentation, and its roadmap.

For the exact mathematical formulas and algorithms `blip` runs, see [`docs/methodology.md`](methodology.md).

---

## 1. Core Speed & Latency Metrics

- **Throughput / Bandwidth (`Mbps` vs. `MB/s`):**
  How much data your connection transfers per second. Network speeds are measured in **megabits per second (`Mbps`)**, while file downloads are usually shown in **megabytes per second (`MB/s`)**. Because 1 byte = 8 bits, `100 Mbps ≈ 12.5 MB/s`.
- **Latency / RTT (Ping, `ms`):**
  *Round-Trip Time* — how many milliseconds it takes a tiny message to travel from your device to a server and back. Lower is snappier. Throughput is how wide the highway is; latency is how fast a single car gets there and back.
- **Idle Latency vs. Loaded Latency:**
  **Idle latency** is ping while your connection is quiet. **Loaded latency** is ping measured *while* your download or upload is running at full speed. A connection can have a great `10 ms` idle ping and still feel terrible if loaded latency jumps to `400 ms`.
- **Jitter (`ms`):**
  How much your ping bounces up and down from sample to sample. Steady `35 ms` ping feels much smoother on voice/video calls and games than ping jumping wildly between `15 ms` and `90 ms`.
- **Packet Loss (`%`):**
  The percentage of probe packets that never reached their destination or never came back. Even `1–2%` loss causes robotic audio, frozen video frames, and sluggish web browsing (because TCP has to stop and retransmit missing data).
- **`p95` (95th Percentile) & Tail Spikes:**
  If you sort 100 latency samples from fastest to slowest, **`p95`** is the 95th value — showing how bad real lag spikes feel while ignoring a single freak outlier. If `p95` is dramatically higher than the median, `blip` flags a **tail spike** (intermittent stutters).
- **Trimmed Mean:**
  An average taken after dropping the highest and lowest extreme samples (e.g., top and bottom 10%). `blip` uses a 10% trimmed mean on download throughput so momentary OS pauses or bursts don't skew your result.

---

## 2. Bufferbloat & Quality Ratings

- **Bufferbloat (`+Δ ms`):**
  Extra delay added when oversized queues inside a router, modem, Wi-Fi AP, or ISP fill up during heavy downloads/uploads. Packets sit waiting in line behind bulk traffic, causing lag spikes on video calls, SSH, and gaming.
- **`blip Score` (`A+` to `F`):**
  `blip`'s letter grade for responsiveness under load, based on the worst direction's median added latency (`max(down_bloat, up_bloat)`). `A+` (`< 5 ms` added) means virtually zero queueing delay; `F` (`≥ 400 ms`) means severe bufferbloat.
- **App Readiness:**
  `blip`'s plain-English rating (`Good` / `Fair` / `Poor`) for real-world workloads (**Web / 4K**, **Calls**, **Gaming**, **SSH / RDP**), highlighting the exact metric holding a category back.
- **Gateway Diagnosis (`Local` vs. `Upstream` vs. `Mixed`):**
  In bufferbloat soak mode (`--bufferbloat` / `[B]`), `blip` pings your local router (default gateway) at the same time as the internet test server. Comparing the two helps isolate whether lag is happening inside your Wi-Fi/router (**Local**) or past your router on the modem/ISP (**Upstream**).
- **Saturation Guard (`--plan DOWN[/UP]`):**
  A confidence check verifying that your transfer actually saturated the link (reaching `>= 75%` of your ISP plan speed with a `>= 2.5s` steady window and settled TCP plateau) so a Wi-Fi-bottlenecked test doesn't earn an artificially optimistic `A+` bufferbloat grade.
- **SQM / CAKE / `fq_codel`:**
  *Smart Queue Management* algorithms (available in OpenWrt, UniFi, OPNsense, and modern routers) that keep packet queues tiny and prioritize interactive traffic so bulk downloads don't cause bufferbloat.
- **RPM (Round-trips Per Minute — IETF Responsiveness):**
  An emerging IETF metric (`draft-ietf-ippm-responsiveness`, used by Apple `networkQuality` and Cloudflare) expressing responsiveness under load as how many complete round-trips finish in 60 seconds. Higher is better (`1,200+ RPM` feels instant; `< 200 RPM` feels sluggish). *(Planned on the `blip` roadmap.)*

---

## 3. Protocols & Connection Stages

- **DNS (Domain Name System):**
  The internet's phonebook — translates a hostname like `speed.cloudflare.com` into an IP address. **DoH** (DNS over HTTPS) and **DoT** (DNS over TLS) are encrypted versions of DNS. Slow DNS makes websites feel sluggish even on gigabit fiber.
- **TCP & TCP Slow Start:**
  *Transmission Control Protocol* — the reliable transport layer underneath most web traffic. New TCP connections start sending slowly and ramp up ("slow start") until they find the link's limit. That's why `blip` discards the initial warmup window before scoring steady-state throughput.
- **UDP & STUN (RFC 5389):**
  *User Datagram Protocol* — lightweight, connectionless packets with no built-in retransmission (used for voice/video calls, gaming, WireGuard VPNs, QUIC/HTTP3, and telecom capacity tests like IETF RFC 9097). On Cloudflare endpoints, `blip` sends pure-Rust RFC 5389 UDP STUN Binding probes (`200` / `400` idle packets plus background loaded UDP probes) to measure real data-plane packet loss.
- **TLS (`TLS 1.3`, `rustls`, CA Certificates):**
  *Transport Layer Security* — encrypts traffic between client and server (`HTTPS`). `blip` bundles `rustls` + root **CA** (Certificate Authority) certificates directly inside the binary so it works identically across OSes without system OpenSSL.
- **HTTP Keep-Alive & TTFB (Time to First Byte):**
  **Keep-Alive** reuses an already-open TCP/TLS connection across requests so ping measurements reflect pure network round-trip time instead of setup overhead. **TTFB** is how long a server takes to send back the very first byte after receiving a request.
- **Connection Waterfall:**
  Breaking a fresh connection's total setup time into its 4 sequential stages: **DNS Lookup → TCP Handshake → TLS Handshake → TTFB**. Helps pinpoint whether slowness is DNS, routing, encryption/proxy, or server processing. *(Planned on the `blip` roadmap.)*
- **ICMP (`ping` / Win32 `IcmpSendEcho`):**
  *Internet Control Message Protocol* — the low-level diagnostic protocol used by `ping`. `blip` automatically falls back to OS ICMP (native Win32 `IcmpSendEcho` on Windows, `ping` on Unix for `50`/`100` probes) when UDP STUN isn't available or blocked, and finally to HTTP probe loss.
- **Multi-Stream Concurrency:**
  Opening several parallel HTTP/TLS streams (e.g., `2` to `16`) to saturate fast connections (`100 Mbps`–`10+ Gbps`) that a single TCP window cannot fill on its own.

---

## 4. Network Topology, Routing & Identity

- **IPv4 / IPv6 & Dual-Stack:**
  **IPv4** (`203.0.113.10`) is the legacy 32-bit address format; **IPv6** (`2001:db8::1`) is the modern 128-bit replacement. **Dual-Stack** networks support both — and often have very different speeds or routing quality on IPv4 vs. IPv6.
- **CGNAT (Carrier-Grade NAT):**
  When an ISP shares one public IPv4 address across many customers (common on cellular, Starlink, and newer fiber ISPs). Can add latency or break inbound self-hosting, whereas IPv6 usually bypasses CGNAT.
- **LAN IP vs. Public IP:**
  Your **LAN IP** (e.g., `192.168.1.42`) identifies your device on your private home/office network. Your **Public IP** is the address external internet servers see for your router/ISP (or VPN exit node).
- **Default Gateway:**
  Your local router's IP address — the first hop every packet leaves your device through to reach the internet.
- **ASN (Autonomous System Number) & ISP:**
  Every ISP, cloud provider, or large enterprise network on the internet has a unique **ASN** (e.g., `AS13335` for Cloudflare). `blip` shows your ISP name and ASN in `CONNECTION PROFILE`.
- **Edge Node / Colo (IATA Code):**
  The nearest data center ("colocation" facility) handling your test, identified by a 3-letter airport **IATA code** (e.g., `BOM` = Mumbai, `SJC` = San Jose, `FRA` = Frankfurt).
- **VPN / Tunnel Interface:**
  A virtual network interface (such as `utun0`, `wg0`, `tun0`, or Tailscale) that encrypts and routes your traffic through a remote server. `blip` separates your physical interface (`Wi-Fi`/`Ethernet`) from active VPN tunnels.
- **Hop / Traceroute / MTR:**
  Each router your packets pass through between your device and the destination is a **hop**. Tools like `traceroute` and `MTR` measure latency and loss at every hop to find *where* along the path a problem starts.

---

## 5. Homelab, Enterprise & Open-Source Terms

- **SLA (Service Level Agreement):**
  A formal uptime, speed, or latency guarantee (e.g., an ISP promising ≥ 80% of plan speed or an enterprise IT team requiring `< 50 ms` latency across branch offices).
- **Prometheus / OpenMetrics:**
  The industry-standard plain-text metrics format scraped by monitoring servers and graphed in tools like **Grafana** (widely used in both homelabs and enterprise SRE teams).
- **Webhook:**
  An automated HTTP `POST` notification sent to another service (Discord, Slack, ntfy, Gotify, PagerDuty) when an event occurs (such as a speed drop or outage).
- **SSRF (Server-Side Request Forgery):**
  A security vulnerability where an application is tricked into sending HTTP requests to unintended internal addresses (like `169.254.169.254` cloud metadata or private admin panels). Important to guard against when adding webhook or custom-server features.
- **SemVer (Semantic Versioning — `MAJOR.MINOR.PATCH`):**
  Versioning convention where `PATCH` (`0.10.1`) is backwards-compatible bug fixes, `MINOR` (`0.11.0`) adds backwards-compatible features, and `MAJOR` (`1.0.0` → `2.0.0`) signals breaking changes to CLI flags or JSON schemas.
- **SBOM & SLSA:**
  An **SBOM** (*Software Bill of Materials*) is a machine-readable inventory of every dependency compiled into a release binary. **SLSA** (*Supply-chain Levels for Software Artifacts*) provides verifiable build provenance so enterprises can prove a binary came unmodified from official CI.
- **RFC (Request for Comments):**
  Used in two contexts: (1) **IETF RFCs** are formal internet engineering standards (like RFC 8446 for TLS 1.3 or RFC 9097 for IP capacity); (2) in open-source projects, an **RFC** is a design proposal opened for discussion before implementing a major feature.
