use std::io::Read;
use std::net::UdpSocket;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::constants::{parse_colo_info, USER_AGENT_BROWSER, VPN_PREFIXES};
use crate::servers::{ProviderKind, ServerSpec};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestPhase {
    Idle,
    Ping,
    Download,
    Upload,
    Done,
    Error,
}

impl TestPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            TestPhase::Idle => "idle",
            TestPhase::Ping => "ping",
            TestPhase::Download => "download",
            TestPhase::Upload => "upload",
            TestPhase::Done => "done",
            TestPhase::Error => "error",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RunnerState {
    pub phase: TestPhase,
    pub progress: f64,
    pub status: String,
    pub ping_val: String,
    pub jitter_val: String,
    pub loss_val: String,
    pub loss_source: String,
    pub down_latency_val: String,
    pub up_latency_val: String,
    pub down_val: String,
    pub up_val: String,
    pub live_down_samples: Vec<f64>,
    pub live_up_samples: Vec<f64>,

    pub isp: String,
    pub asn: String,
    pub location: String,
    pub ip: String,
    pub colo_code: String,
    pub colo_display: String,
    pub edge_server: String,
    pub tls_version: String,
    pub iface_summary: String,
    pub iface_type: String,
    pub vpn_name: String,
    pub lan_ip: String,
}

impl Default for RunnerState {
    fn default() -> Self {
        Self {
            phase: TestPhase::Idle,
            progress: 0.0,
            status: "Ready — Press [r] to run speed test".to_string(),
            ping_val: "--".to_string(),
            jitter_val: "--".to_string(),
            loss_val: "--".to_string(),
            loss_source: String::new(),
            down_latency_val: "--".to_string(),
            up_latency_val: "--".to_string(),
            down_val: "--".to_string(),
            up_val: "--".to_string(),
            live_down_samples: Vec::new(),
            live_up_samples: Vec::new(),
            isp: "Detecting ISP...".to_string(),
            asn: String::new(),
            location: "Detecting location...".to_string(),
            ip: "...".to_string(),
            colo_code: "--".to_string(),
            colo_display: "Detecting...".to_string(),
            edge_server: "speed.cloudflare.com (Anycast)".to_string(),
            tls_version: "TLS 1.3".to_string(),
            iface_summary: "Detecting...".to_string(),
            iface_type: "Unknown".to_string(),
            vpn_name: String::new(),
            lan_ip: "...".to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct TestResult {
    pub ping_ms: f64,
    pub down_mbps: f64,
    pub up_mbps: f64,
    pub actual_down_mb: f64,
    pub actual_up_mb: f64,
    pub jitter_ms: Option<f64>,
    pub packet_loss_pct: Option<f64>,
    pub ping_min_ms: Option<f64>,
    pub ping_max_ms: Option<f64>,
    pub loss_source: Option<String>,
    pub down_latency_ms: Option<f64>,
    pub up_latency_ms: Option<f64>,
}

#[derive(Debug)]
pub enum TestError {
    Cancelled,
    Permission(String),
    Other(String),
}

impl std::fmt::Display for TestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TestError::Cancelled => write!(f, "Test cancelled"),
            TestError::Permission(s) | TestError::Other(s) => write!(f, "{s}"),
        }
    }
}

#[derive(Clone)]
pub struct SpeedTestRunner {
    pub state: Arc<Mutex<RunnerState>>,
    pub cancel_flag: Arc<AtomicBool>,
}

impl Default for SpeedTestRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl SpeedTestRunner {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(RunnerState::default())),
            cancel_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::Relaxed);
    }

    pub fn reset_cancel(&self) {
        self.cancel_flag.store(false, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel_flag.load(Ordering::Relaxed)
    }

    pub fn snapshot(&self) -> RunnerState {
        self.state.lock().unwrap().clone()
    }

    fn build_agent(timeout_secs: u64) -> ureq::Agent {
        let t = Duration::from_secs(timeout_secs);
        ureq::AgentBuilder::new()
            .timeout_connect(t)
            .timeout_read(t)
            .timeout_write(t)
            .user_agent(USER_AGENT_BROWSER)
            .build()
    }

    fn apply_browser_headers(req: ureq::Request) -> ureq::Request {
        req.set("Accept", "*/*")
            .set("Accept-Language", "en-US,en;q=0.9")
            .set("Origin", "https://speed.cloudflare.com")
            .set("Referer", "https://speed.cloudflare.com/")
            .set("Cache-Control", "no-cache")
    }

    fn sample_live_rate(
        &self,
        is_upload: bool,
        last_t: Instant,
        last_bytes: u64,
        total_bytes: u64,
        now: Instant,
    ) -> (Instant, u64) {
        let dt = now.duration_since(last_t).as_secs_f64();
        if dt < 0.10 {
            return (last_t, last_bytes);
        }
        let mbps = ((total_bytes - last_bytes) as f64 * 8.0) / (dt * 1_000_000.0);
        let mut st = self.state.lock().unwrap();
        let samples = if is_upload {
            &mut st.live_up_samples
        } else {
            &mut st.live_down_samples
        };
        samples.push(mbps);
        if samples.len() > 64 {
            let drain = samples.len() - 64;
            samples.drain(0..drain);
        }
        (now, total_bytes)
    }

    pub fn fetch_network_meta(&self) {
        let (summary, iface_type, vpn_name, lan_ip) = detect_local_interface();
        {
            let mut st = self.state.lock().unwrap();
            st.iface_summary = summary;
            st.iface_type = iface_type;
            st.vpn_name = vpn_name;
            st.lan_ip = lan_ip;
        }

        let agent = Self::build_agent(8);
        if let Ok(resp) =
            Self::apply_browser_headers(agent.get("https://speed.cloudflare.com/meta")).call()
        {
            if resp.status() == 200 {
                if let Ok(data) = resp.into_json::<serde_json::Value>() {
                    let asn_str = data
                        .get("asn")
                        .and_then(|v| {
                            v.as_u64()
                                .map(|n| format!("AS{n}"))
                                .or_else(|| v.as_str().map(|s| format!("AS{s}")))
                        })
                        .unwrap_or_default();
                    let isp = data
                        .get("asOrganization")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| {
                            if asn_str.is_empty() {
                                "Unknown ISP".to_string()
                            } else {
                                asn_str.clone()
                            }
                        });
                    let loc_parts: Vec<&str> = ["city", "region", "country"]
                        .iter()
                        .filter_map(|k| data.get(*k).and_then(|v| v.as_str()))
                        .filter(|s| !s.is_empty())
                        .collect();
                    let location = if loc_parts.is_empty() {
                        "Unknown Location".to_string()
                    } else {
                        loc_parts.join(", ")
                    };
                    let (colo_code, colo_disp) = parse_colo_info(data.get("colo"));
                    let ip = data
                        .get("clientIp")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Unknown")
                        .to_string();

                    let mut st = self.state.lock().unwrap();
                    st.isp = isp;
                    st.asn = asn_str;
                    st.location = location;
                    st.ip = ip;
                    st.colo_code = colo_code;
                    st.colo_display = colo_disp;
                    st.edge_server = "speed.cloudflare.com (Anycast)".to_string();
                    st.tls_version = "TLS 1.3".to_string();
                    return;
                }
            }
        }

        if let Ok(resp) = agent.get("https://ipinfo.io/json").call() {
            if resp.status() == 200 {
                if let Ok(data) = resp.into_json::<serde_json::Value>() {
                    let org = data
                        .get("org")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Unknown ISP");
                    let (asn_str, isp) = if org.starts_with("AS") && org.contains(' ') {
                        let mut parts = org.splitn(2, ' ');
                        (
                            parts.next().unwrap_or("").to_string(),
                            parts.next().unwrap_or(org).to_string(),
                        )
                    } else {
                        (String::new(), org.to_string())
                    };
                    let loc_parts: Vec<&str> = ["city", "region", "country"]
                        .iter()
                        .filter_map(|k| data.get(*k).and_then(|v| v.as_str()))
                        .filter(|s| !s.is_empty())
                        .collect();
                    let location = if loc_parts.is_empty() {
                        "Unknown".to_string()
                    } else {
                        loc_parts.join(", ")
                    };
                    let (colo_code, colo_disp) =
                        parse_colo_info(Some(&serde_json::Value::String("Fallback".to_string())));
                    let ip = data
                        .get("ip")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Unknown")
                        .to_string();

                    let mut st = self.state.lock().unwrap();
                    st.isp = isp;
                    st.asn = asn_str;
                    st.location = location;
                    st.ip = ip;
                    st.colo_code = colo_code;
                    st.colo_display = colo_disp;
                    st.tls_version = "TLS 1.3".to_string();
                    return;
                }
            }
        }

        let mut st = self.state.lock().unwrap();
        if st.isp == "Detecting ISP..." {
            st.isp = "Unavailable".to_string();
            st.location = "Unknown".to_string();
        }
    }

    pub fn run_test_with_server(
        &self,
        server: &ServerSpec,
        down_bytes: u64,
        up_bytes: u64,
    ) -> Result<TestResult, TestError> {
        match self.run_server_test(server, down_bytes, up_bytes) {
            Ok(res) => Ok(res),
            Err(TestError::Cancelled) => Err(TestError::Cancelled),
            Err(e) if server.is_cloudflare() => {
                if matches!(e, TestError::Permission(_)) || e.to_string().contains("403") {
                    let fallback = ServerSpec {
                        id: "hetzner-nbg1".to_string(),
                        name: "Hetzner Nuremberg (Fallback)".to_string(),
                        country: "DE".to_string(),
                        location: "Nuremberg, DE".to_string(),
                        provider: ProviderKind::StaticHttp,
                        host: "nbg1-speed.hetzner.com".to_string(),
                        ping_url: "https://nbg1-speed.hetzner.com/100MB.bin".to_string(),
                        down_url: "https://nbg1-speed.hetzner.com/100MB.bin".to_string(),
                        up_url: "https://postman-echo.com/post".to_string(),
                    };
                    self.run_server_test(&fallback, down_bytes, up_bytes)
                } else {
                    Err(e)
                }
            }
            Err(e) => Err(e),
        }
    }

    fn run_server_test(
        &self,
        server: &ServerSpec,
        down_bytes: u64,
        up_bytes: u64,
    ) -> Result<TestResult, TestError> {
        let agent = Self::build_agent(35);
        {
            let mut st = self.state.lock().unwrap();
            st.phase = TestPhase::Ping;
            st.status = if server.is_cloudflare() {
                "Measuring latency (ping)...".to_string()
            } else {
                format!("{} — Measuring latency...", server.name)
            };
            st.progress = 0.12;
            st.edge_server = server.edge_label();
            if !server.is_cloudflare() {
                st.colo_code = server.country.clone();
                st.colo_display = server.colo_label();
            }
        }

        let ping_agent = Self::build_agent(2);
        let do_ping_req = |ag: &ureq::Agent| -> Result<(), TestError> {
            let req = match server.provider {
                ProviderKind::Cloudflare => Self::apply_browser_headers(ag.get(&server.ping_url)),
                ProviderKind::LibreSpeed => ag
                    .get(&server.ping_url)
                    .set("User-Agent", USER_AGENT_BROWSER),
                ProviderKind::StaticHttp => ag
                    .head(&server.ping_url)
                    .set("User-Agent", USER_AGENT_BROWSER),
            };
            let resp = req.call().map_err(|e| match e {
                ureq::Error::Status(403, _) => TestError::Permission("HTTP 403".to_string()),
                ureq::Error::Status(code, _) => TestError::Other(format!("HTTP {code}")),
                other => TestError::Other(other.to_string()),
            })?;
            let _ = std::io::copy(&mut resp.into_reader(), &mut std::io::sink());
            Ok(())
        };

        // Warmup (still propagates HTTP 403 for Hetzner fallback)
        do_ping_req(&agent)?;

        const HTTP_PING_PROBES: usize = 10;
        let mut pings: Vec<f64> = Vec::with_capacity(HTTP_PING_PROBES);
        let mut failed_probes: usize = 0;
        let mut last_ping_err: Option<TestError> = None;

        for i in 0..HTTP_PING_PROBES {
            if self.is_cancelled() {
                return Err(TestError::Cancelled);
            }
            let t0 = Instant::now();
            match do_ping_req(&ping_agent) {
                Ok(()) => {
                    let ms = t0.elapsed().as_secs_f64() * 1000.0;
                    pings.push(ms);
                    if let Some((med, _min, _max, jit, loss)) =
                        compute_latency_stats(&pings, failed_probes)
                    {
                        let mut st = self.state.lock().unwrap();
                        st.ping_val = format!("{med:.1}");
                        st.jitter_val = format!("{jit:.1}");
                        st.loss_val = format!("{loss:.1}");
                        st.loss_source = "http".to_string();
                        st.progress = 0.14 + (i as f64 + 1.0) * 0.014;
                    }
                }
                Err(TestError::Permission(msg)) => {
                    return Err(TestError::Permission(msg));
                }
                Err(e) => {
                    failed_probes += 1;
                    last_ping_err = Some(e);
                    if let Some((_med, _min, _max, _jit, loss)) =
                        compute_latency_stats(&pings, failed_probes)
                    {
                        let mut st = self.state.lock().unwrap();
                        st.loss_val = format!("{loss:.1}");
                        st.loss_source = "http".to_string();
                        st.progress = 0.14 + (i as f64 + 1.0) * 0.014;
                    }
                }
            }
        }

        let Some((ping_ms, ping_min_ms, ping_max_ms, jitter_ms, http_loss_pct)) =
            compute_latency_stats(&pings, failed_probes)
        else {
            return Err(last_ping_err
                .unwrap_or_else(|| TestError::Other("All latency probes failed".to_string())));
        };

        // Option C: Prefer OS `ping` ICMP packet loss (true wire-level loss), falling back to HTTP probe loss.
        let (packet_loss_pct, loss_source) = if self.is_cancelled() {
            return Err(TestError::Cancelled);
        } else if let Some(host) = extract_ping_host(&server.host)
            .or_else(|| extract_ping_host(&server.ping_url))
        {
            {
                let mut st = self.state.lock().unwrap();
                st.status = "Measuring packet loss (ICMP)...".to_string();
                st.progress = 0.28;
            }
            if let Some(icmp_loss) = measure_icmp_loss(&host, 10) {
                (icmp_loss, "icmp".to_string())
            } else {
                (http_loss_pct, "http".to_string())
            }
        } else {
            (http_loss_pct, "http".to_string())
        };

        {
            let mut st = self.state.lock().unwrap();
            st.ping_val = format!("{ping_ms:.1}");
            st.jitter_val = format!("{jitter_ms:.1}");
            st.loss_val = format!("{packet_loss_pct:.1}");
            st.loss_source = loss_source.clone();
            st.progress = 0.30;
        }

        // Download phase
        let (down_url, target_down, use_range) = match server.provider {
            ProviderKind::Cloudflare => (
                format!("{}?bytes={down_bytes}", server.down_url),
                down_bytes,
                false,
            ),
            ProviderKind::LibreSpeed => {
                let ck = (down_bytes / 1_000_000).clamp(1, 100);
                let sep = if server.down_url.contains('?') { '&' } else { '?' };
                (
                    format!("{}{}ckSize={ck}", server.down_url, sep),
                    down_bytes,
                    false,
                )
            }
            ProviderKind::StaticHttp => (server.down_url.clone(), down_bytes.min(100_000_000), true),
        };

        {
            let mut st = self.state.lock().unwrap();
            st.phase = TestPhase::Download;
            st.status = format!(
                "Testing download throughput ({:.0} MB)...",
                target_down as f64 / 1_000_000.0
            );
        }

        let mut down_req = match server.provider {
            ProviderKind::Cloudflare => Self::apply_browser_headers(agent.get(&down_url)),
            _ => agent.get(&down_url).set("User-Agent", USER_AGENT_BROWSER),
        };
        if use_range {
            down_req = down_req.set("Range", &format!("bytes=0-{}", target_down - 1));
        }
        let resp = down_req
            .call()
            .map_err(|e| TestError::Other(format!("Download failed: {e}")))?;

        let down_probe = LoadedLatencyProbe::start(server, self.clone(), true);
        let down_res = self.stream_download(resp.into_reader(), target_down);
        let down_latency_ms = down_probe.stop_and_median();
        let (down_mbps, actual_down_mb) = down_res?;
        if let Some(ms) = down_latency_ms {
            let mut st = self.state.lock().unwrap();
            st.down_latency_val = format!("{ms:.1}");
        }

        // Upload phase
        if self.is_cancelled() {
            return Err(TestError::Cancelled);
        }
        let target_up = if server.up_url.contains("postman-echo.com") {
            up_bytes.min(15_000_000)
        } else {
            up_bytes
        };
        {
            let mut st = self.state.lock().unwrap();
            st.phase = TestPhase::Upload;
            st.status = format!(
                "Testing upload throughput ({:.0} MB)...",
                target_up as f64 / 1_000_000.0
            );
        }

        let t0_up = Instant::now();
        let upload_reader = UploadStreamReader::new(target_up, self.clone(), t0_up, 0.65, 0.33);
        let mut up_req = match server.provider {
            ProviderKind::Cloudflare => Self::apply_browser_headers(agent.post(&server.up_url)),
            _ => agent
                .post(&server.up_url)
                .set("User-Agent", USER_AGENT_BROWSER),
        };
        up_req = up_req
            .set("Content-Type", "application/octet-stream")
            .set("Content-Length", &target_up.to_string());

        let up_probe = LoadedLatencyProbe::start(server, self.clone(), false);
        let up_send_res = up_req.send(upload_reader);
        let up_latency_ms = up_probe.stop_and_median();
        let up_resp = up_send_res.map_err(|e| {
            if self.is_cancelled() {
                TestError::Cancelled
            } else {
                TestError::Other(format!("Upload failed: {e}"))
            }
        })?;
        let _ = std::io::copy(&mut up_resp.into_reader(), &mut std::io::sink());
        let up_elapsed = t0_up.elapsed().as_secs_f64().max(0.001);
        let up_mbps = (target_up as f64 * 8.0) / (up_elapsed * 1_000_000.0);
        let actual_up_mb = target_up as f64 / 1_000_000.0;
        if let Some(ms) = up_latency_ms {
            let mut st = self.state.lock().unwrap();
            st.up_latency_val = format!("{ms:.1}");
        }

        Ok(TestResult {
            ping_ms,
            down_mbps,
            up_mbps,
            actual_down_mb,
            actual_up_mb,
            jitter_ms: Some(jitter_ms),
            packet_loss_pct: Some(packet_loss_pct),
            ping_min_ms: Some(ping_min_ms),
            ping_max_ms: Some(ping_max_ms),
            loss_source: Some(loss_source),
            down_latency_ms,
            up_latency_ms,
        })
    }

    fn stream_download(
        &self,
        mut reader: impl Read,
        target_down: u64,
    ) -> Result<(f64, f64), TestError> {
        let t0 = Instant::now();
        let mut buf = vec![0u8; 65536];
        let mut received: u64 = 0;
        let mut sample_t = t0;
        let mut sample_bytes: u64 = 0;

        loop {
            if self.is_cancelled() {
                return Err(TestError::Cancelled);
            }
            if received >= target_down {
                break;
            }
            let to_read = ((target_down - received) as usize).min(buf.len());
            let n = reader
                .read(&mut buf[..to_read])
                .map_err(|e| TestError::Other(e.to_string()))?;
            if n == 0 {
                break;
            }
            received += n as u64;
            let now = Instant::now();
            (sample_t, sample_bytes) =
                self.sample_live_rate(false, sample_t, sample_bytes, received, now);
            let elapsed = now.duration_since(t0).as_secs_f64().max(0.001);
            let live_mbps = (received as f64 * 8.0) / (elapsed * 1_000_000.0);
            let frac = (received as f64 / target_down.max(1) as f64).min(1.0);
            let mut st = self.state.lock().unwrap();
            st.down_val = format!("{live_mbps:.2}");
            st.progress = 0.30 + frac * 0.35;
        }
        let down_elapsed = t0.elapsed().as_secs_f64().max(0.001);
        let down_mbps = (received as f64 * 8.0) / (down_elapsed * 1_000_000.0);
        let actual_down_mb = received as f64 / 1_000_000.0;
        Ok((down_mbps, actual_down_mb))
    }
}

struct UploadStreamReader {
    total: u64,
    sent: u64,
    runner: SpeedTestRunner,
    t0: Instant,
    sample_t: Instant,
    sample_bytes: u64,
    progress_base: f64,
    progress_span: f64,
}

impl UploadStreamReader {
    fn new(
        total: u64,
        runner: SpeedTestRunner,
        t0: Instant,
        progress_base: f64,
        progress_span: f64,
    ) -> Self {
        Self {
            total,
            sent: 0,
            runner,
            t0,
            sample_t: t0,
            sample_bytes: 0,
            progress_base,
            progress_span,
        }
    }
}

impl Read for UploadStreamReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.runner.is_cancelled() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "cancelled",
            ));
        }
        let rem = self.total.saturating_sub(self.sent);
        if rem == 0 {
            return Ok(0);
        }
        let n = (buf.len() as u64).min(rem).min(131072) as usize;
        buf[..n].fill(b'0');
        self.sent += n as u64;

        let now = Instant::now();
        (self.sample_t, self.sample_bytes) =
            self.runner
                .sample_live_rate(true, self.sample_t, self.sample_bytes, self.sent, now);
        let elapsed = now.duration_since(self.t0).as_secs_f64().max(0.001);
        let live_up = (self.sent as f64 * 8.0) / (elapsed * 1_000_000.0);
        let frac = (self.sent as f64 / self.total as f64).min(1.0);
        let mut st = self.runner.state.lock().unwrap();
        st.up_val = format!("{live_up:.2}");
        st.progress = self.progress_base + frac * self.progress_span;
        Ok(n)
    }
}

fn is_vpn_iface(name: &str) -> bool {
    let low = name.to_lowercase();
    VPN_PREFIXES.iter().any(|p| low.starts_with(p))
}

fn classify_physical_iface(iface: &str) -> (String, String) {
    if iface.is_empty() {
        return ("Default Route".to_string(), "Network".to_string());
    }
    let low = iface.to_lowercase();
    if cfg!(target_os = "linux") {
        let wireless_path = format!("/sys/class/net/{iface}/wireless");
        if Path::new(&wireless_path).exists() || low.starts_with("wl") {
            return (format!("Wi-Fi ({iface})"), "Wi-Fi".to_string());
        }
    }
    if cfg!(target_os = "macos") {
        let mut iface_type = if iface == "en0" {
            "Wi-Fi".to_string()
        } else if iface.starts_with("en") {
            "Ethernet".to_string()
        } else {
            "Network".to_string()
        };
        if let Ok(out) = Command::new("networksetup")
            .arg("-listallhardwareports")
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                let lines: Vec<&str> = text.lines().collect();
                for window in lines.windows(2) {
                    if let Some(port) = window[0].strip_prefix("Hardware Port:") {
                        if let Some(dev) = window[1].strip_prefix("Device:") {
                            if dev.trim() == iface {
                                let p = port.trim();
                                iface_type = if p.contains("Wi-Fi") {
                                    "Wi-Fi".to_string()
                                } else if p.contains("Ethernet") || p.contains("LAN") {
                                    "Ethernet".to_string()
                                } else {
                                    p.to_string()
                                };
                                break;
                            }
                        }
                    }
                }
            }
        }
        return (format!("{iface_type} ({iface})"), iface_type);
    }
    if cfg!(target_os = "freebsd") {
        return classify_freebsd_iface(iface);
    }
    if low.starts_with("en") || low.starts_with("eth") {
        return (format!("Ethernet ({iface})"), "Ethernet".to_string());
    }
    if low.starts_with("wwan") || low.starts_with("rmnet") || low.starts_with("usb") {
        return (format!("Cellular ({iface})"), "Cellular".to_string());
    }
    (iface.to_string(), "Network".to_string())
}

pub fn detect_local_interface() -> (String, String, String, String) {
    let mut lan_ip = "Unavailable".to_string();
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("1.1.1.1:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                lan_ip = addr.ip().to_string();
            }
        }
    }

    let mut default_iface = String::new();
    let mut physical_fallback = String::new();
    let mut active_tunnels: Vec<String> = Vec::new();

    if cfg!(target_os = "linux") {
        if let Ok(content) = std::fs::read_to_string("/proc/net/route") {
            for line in content.lines().skip(1) {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() >= 4 && parts[1] == "00000000" {
                    if let Ok(flags) = u32::from_str_radix(parts[3], 16) {
                        if flags & 2 != 0 {
                            let cand = parts[0];
                            if default_iface.is_empty() {
                                default_iface = cand.to_string();
                            }
                            if !is_vpn_iface(cand) && physical_fallback.is_empty() {
                                physical_fallback = cand.to_string();
                            }
                        }
                    }
                }
            }
        }
        if default_iface.is_empty() {
            if let Ok(out) = Command::new("ip")
                .args(["route", "get", "1.1.1.1"])
                .output()
            {
                let text = String::from_utf8_lossy(&out.stdout);
                let words: Vec<&str> = text.split_whitespace().collect();
                for w in words.windows(2) {
                    if w[0] == "dev" {
                        default_iface = w[1].to_string();
                        break;
                    }
                }
            }
        }
        if let Ok(entries) = std::fs::read_dir("/sys/class/net") {
            let mut names: Vec<String> = entries
                .flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .collect();
            names.sort();
            for net_if in names {
                if net_if == "lo" {
                    continue;
                }
                let state_path = format!("/sys/class/net/{net_if}/operstate");
                let state = std::fs::read_to_string(state_path)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_else(|_| "unknown".to_string());
                if is_vpn_iface(&net_if) {
                    if state == "up" || state == "unknown" {
                        active_tunnels.push(net_if);
                    }
                } else if physical_fallback.is_empty() && state == "up" {
                    physical_fallback = net_if;
                }
            }
        }
    } else if cfg!(target_os = "macos") || cfg!(target_os = "freebsd") {
        if let Ok(out) = Command::new("route")
            .args(["-n", "get", "1.1.1.1"])
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            default_iface = parse_bsd_default_route(&text);
        }
        if let Ok(out) = Command::new("ifconfig").output() {
            let text = String::from_utf8_lossy(&out.stdout);
            let (fb, tunnels) = parse_bsd_ifconfig(&text, cfg!(target_os = "macos"));
            if !fb.is_empty() {
                physical_fallback = fb;
            }
            active_tunnels = tunnels;
        }
    }

    let mut vpn_name = String::new();
    let mut phys_iface = default_iface.clone();
    if is_vpn_iface(&default_iface) {
        vpn_name = default_iface;
        phys_iface = physical_fallback;
    } else if !active_tunnels.is_empty() {
        vpn_name = active_tunnels[0].clone();
    }

    let (iface_summary, iface_type) = if !phys_iface.is_empty() {
        classify_physical_iface(&phys_iface)
    } else if !vpn_name.is_empty() {
        ("Tunnel Route".to_string(), "Tunnel".to_string())
    } else {
        ("Default Route".to_string(), "Network".to_string())
    };

    (iface_summary, iface_type, vpn_name, lan_ip)
}

/// Classify a FreeBSD physical network interface into (display_summary, media_type).
pub fn classify_freebsd_iface(iface: &str) -> (String, String) {
    let low = iface.to_lowercase();
    let wifi_prefixes = ["wlan", "ath", "iwn", "iwm", "iwlwifi", "rtw", "urtwn", "rsu"];
    let eth_prefixes = [
        "em", "igb", "igc", "ix", "ixl", "ixv", "re", "bge", "vtnet", "vmx", "bce", "alc", "msk",
        "en", "eth",
    ];
    let usb_prefixes = ["ue", "cdce", "urndis"];
    if wifi_prefixes.iter().any(|p| low.starts_with(p)) {
        (format!("Wi-Fi ({iface})"), "Wi-Fi".to_string())
    } else if eth_prefixes.iter().any(|p| low.starts_with(p)) {
        (format!("Ethernet ({iface})"), "Ethernet".to_string())
    } else if usb_prefixes.iter().any(|p| low.starts_with(p)) {
        (format!("Cellular ({iface})"), "Cellular".to_string())
    } else {
        (iface.to_string(), "Network".to_string())
    }
}

/// Parse the default-route interface name from macOS or FreeBSD `route -n get 1.1.1.1`.
pub fn parse_bsd_default_route(output: &str) -> String {
    for line in output.lines() {
        if let Some(rest) = line.trim().strip_prefix("interface:") {
            return rest.trim().to_string();
        }
    }
    String::new()
}

/// Parse `(physical_fallback, active_tunnels)` from macOS or FreeBSD `ifconfig` output.
pub fn parse_bsd_ifconfig(output: &str, macos_en_only: bool) -> (String, Vec<String>) {
    let mut physical_fallback = String::new();
    let mut active_tunnels: Vec<String> = Vec::new();
    let mut cur_if = String::new();
    for line in output.lines() {
        if !line.is_empty() && !line.starts_with(char::is_whitespace) {
            if let Some((name, _)) = line.split_once(':') {
                cur_if = name.to_string();
            }
        } else if !cur_if.is_empty() && line.contains("inet ") && !line.contains("127.0.0.1") {
            if cur_if == "lo0" || cur_if == "lo" {
                continue;
            }
            if is_vpn_iface(&cur_if) {
                if !active_tunnels.contains(&cur_if) {
                    active_tunnels.push(cur_if.clone());
                }
            } else if physical_fallback.is_empty() && (!macos_en_only || cur_if.starts_with("en")) {
                physical_fallback = cur_if.clone();
            }
        }
    }
    (physical_fallback, active_tunnels)
}

/// Compute (median_ms, min_ms, max_ms, jitter_ms, loss_pct) from ordered successful RTTs
/// and the count of failed/timed-out probes. Returns `None` if no probes succeeded.
pub fn compute_latency_stats(samples: &[f64], failed: usize) -> Option<(f64, f64, f64, f64, f64)> {
    if samples.is_empty() {
        return None;
    }
    let total = samples.len() + failed;
    let loss_pct = (failed as f64 / total as f64) * 100.0;
    let jitter = if samples.len() >= 2 {
        let sum: f64 = samples.windows(2).map(|w| (w[1] - w[0]).abs()).sum();
        sum / (samples.len() - 1) as f64
    } else {
        0.0
    };
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = sorted[sorted.len() / 2];
    let min = sorted[0];
    let max = sorted[sorted.len() - 1];
    Some((median, min, max, jitter, loss_pct))
}

/// Extract a bare hostname/IP suitable for `ping` from a host string or URL.
pub fn extract_ping_host(host_or_url: &str) -> Option<String> {
    let s = host_or_url.trim();
    if s.is_empty() {
        return None;
    }
    let s = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .unwrap_or(s);
    let authority = s.split('/').next().unwrap_or(s);
    let host = if authority.starts_with('[') {
        authority
            .split(']')
            .next()
            .map(|h| h.trim_start_matches('['))
            .unwrap_or(authority)
    } else {
        authority.split(':').next().unwrap_or(authority)
    };
    let host = host.trim();
    if host.is_empty()
        || !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == ':')
    {
        return None;
    }
    Some(host.to_string())
}

/// Parse packet loss percentage from standard macOS, Linux, or FreeBSD `ping` output.
pub fn parse_icmp_packet_loss(output: &str) -> Option<f64> {
    for line in output.lines() {
        let low = line.to_lowercase();
        if let Some(idx) = low.find("% packet loss") {
            let prefix = &low[..idx];
            let token = prefix
                .split(|c: char| c.is_whitespace() || c == ',')
                .next_back()?
                .trim();
            if let Ok(val) = token.parse::<f64>() {
                if val.is_finite() && (0.0..=100.0).contains(&val) {
                    return Some(val);
                }
            }
        }
    }
    None
}

fn measure_icmp_loss(host: &str, count: u32) -> Option<f64> {
    let count_str = count.to_string();
    let wait_val = if cfg!(target_os = "macos") || cfg!(target_os = "freebsd") {
        "1000"
    } else {
        "1"
    };
    let out = Command::new("ping")
        .args(["-n", "-c", &count_str, "-i", "0.2", "-W", wait_val, host])
        .output()
        .ok()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    parse_icmp_packet_loss(&stdout).or_else(|| parse_icmp_packet_loss(&stderr))
}

struct LoadedLatencyProbe {
    stop_flag: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<Vec<f64>>>,
}

impl LoadedLatencyProbe {
    fn start(server: &ServerSpec, runner: SpeedTestRunner, is_download: bool) -> Self {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = stop_flag.clone();
        let ping_url = server.ping_url.clone();
        let provider = server.provider;
        let handle = std::thread::spawn(move || {
            let ag = SpeedTestRunner::build_agent(2);
            let mut samples = Vec::new();
            while !stop_bg.load(Ordering::Relaxed) && !runner.is_cancelled() {
                let t0 = Instant::now();
                let req = match provider {
                    ProviderKind::Cloudflare => SpeedTestRunner::apply_browser_headers(ag.get(&ping_url)),
                    ProviderKind::LibreSpeed => ag.get(&ping_url).set("User-Agent", USER_AGENT_BROWSER),
                    ProviderKind::StaticHttp => ag.head(&ping_url).set("User-Agent", USER_AGENT_BROWSER),
                };
                if let Ok(resp) = req.call() {
                    let _ = std::io::copy(&mut resp.into_reader(), &mut std::io::sink());
                    let ms = t0.elapsed().as_secs_f64() * 1000.0;
                    samples.push(ms);
                    let mut sorted = samples.clone();
                    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                    let med = sorted[sorted.len() / 2];
                    let mut st = runner.state.lock().unwrap();
                    if is_download {
                        st.down_latency_val = format!("{med:.1}");
                    } else {
                        st.up_latency_val = format!("{med:.1}");
                    }
                }
                // Sleep in short slices so stop_flag reacts promptly when transfer ends.
                for _ in 0..7 {
                    if stop_bg.load(Ordering::Relaxed) || runner.is_cancelled() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            samples
        });
        Self {
            stop_flag,
            handle: Some(handle),
        }
    }

    fn stop_and_median(mut self) -> Option<f64> {
        self.stop_flag.store(true, Ordering::Relaxed);
        let mut samples = self.handle.take()?.join().ok()?;
        if samples.is_empty() {
            return None;
        }
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        Some(samples[samples.len() / 2])
    }
}
