use std::io::{BufRead, BufReader, Read};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::bufferbloat::{
    compute_blip_score, compute_loaded_stats, compute_loaded_stats_with_timeouts,
    diagnose_bufferbloat_directional, median_sorted, GatewayReport, LoadedLatencyStats,
};
use crate::constants::{
    parse_colo_info, read_bounded_string, strip_terminal_escapes, USER_AGENT_BROWSER, VERSION,
    VPN_PREFIXES,
};
use crate::servers::{ProviderKind, ServerSpec};

const MAX_META_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_UPLOAD_RESP_DRAIN_BYTES: u64 = 256 * 1024;
pub const CLOUDFLARE_STUN_ADDR: &str = "stun.cloudflare.com:3478";
const STUN_MAGIC_COOKIE: [u8; 4] = [0x21, 0x12, 0xA4, 0x42];
static STUN_SALT_SEQ: AtomicU32 = AtomicU32::new(1);

#[derive(Debug, Clone, Copy)]
pub struct TestOptions {
    pub duration_secs: u64,
    pub streams: Option<usize>,
    pub max_down_bytes: u64,
    pub max_up_bytes: u64,
    pub explicit_max_bytes: bool,
    pub bufferbloat_mode: bool,
    pub plan_down_mbps: Option<f64>,
    pub plan_up_mbps: Option<f64>,
}

impl Default for TestOptions {
    fn default() -> Self {
        Self {
            duration_secs: 8,
            streams: None,
            max_down_bytes: 1_000_000_000,
            max_up_bytes: 500_000_000,
            explicit_max_bytes: false,
            bufferbloat_mode: false,
            plan_down_mbps: None,
            plan_up_mbps: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SaturationReport {
    pub confident: bool,
    pub down_pct_of_plan: Option<f64>,
    pub up_pct_of_plan: Option<f64>,
    pub down_steady_secs: f64,
    pub up_steady_secs: f64,
    pub warnings: Vec<String>,
}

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
    pub cf_colo_code: String,
    pub cf_colo_display: String,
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
            cf_colo_code: "--".to_string(),
            cf_colo_display: "Detecting...".to_string(),
            edge_server: "speed.cloudflare.com (Anycast)".to_string(),
            tls_version: "TLS 1.3".to_string(),
            iface_summary: "Detecting...".to_string(),
            iface_type: "Unknown".to_string(),
            vpn_name: String::new(),
            lan_ip: "...".to_string(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct PhaseTimings {
    pub ping_http_ms: u64,
    pub icmp_ms: u64,
    pub down_ms: u64,
    pub up_ms: u64,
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
    pub down_loss_pct: Option<f64>,
    pub up_loss_pct: Option<f64>,
    pub ping_min_ms: Option<f64>,
    pub ping_max_ms: Option<f64>,
    pub loss_source: Option<String>,
    pub down_latency_ms: Option<f64>,
    pub up_latency_ms: Option<f64>,
    pub down_latency_stats: Option<LoadedLatencyStats>,
    pub up_latency_stats: Option<LoadedLatencyStats>,
    pub gateway: Option<GatewayReport>,
    pub saturation: SaturationReport,
    pub down_streams: Option<usize>,
    pub up_streams: Option<usize>,
    pub server_id: String,
    pub upload_server: Option<String>,
    pub timings: PhaseTimings,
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

    fn build_upload_agent() -> ureq::Agent {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(6))
            .timeout_write(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(15))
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

    fn push_live_sample(&self, is_upload: bool, mbps: f64) {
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
    }

    fn update_cf_ray_colo(&self, cf_ray: Option<&str>) {
        let Some(raw) = cf_ray else {
            return;
        };
        if let Some((code, disp)) = parse_cf_ray_colo(raw) {
            let mut st = self.state.lock().unwrap();
            st.cf_colo_code = code.clone();
            st.cf_colo_display = disp.clone();
            st.colo_code = code;
            st.colo_display = disp;
        }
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
                if let Some(raw) =
                    read_bounded_string(resp.into_reader(), MAX_META_RESPONSE_BYTES)
                {
                    if let Ok(data) = serde_json::from_str::<serde_json::Value>(&raw) {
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
                        st.isp = strip_terminal_escapes(&isp, false).trim().to_string();
                        st.asn = strip_terminal_escapes(&asn_str, false).trim().to_string();
                        st.location = strip_terminal_escapes(&location, false).trim().to_string();
                        st.ip = strip_terminal_escapes(&ip, false).trim().to_string();
                        let colo_code = strip_terminal_escapes(&colo_code, false).trim().to_string();
                        let colo_disp = strip_terminal_escapes(&colo_disp, false).trim().to_string();
                        st.cf_colo_code = colo_code.clone();
                        st.cf_colo_display = colo_disp.clone();
                        if st.edge_server.starts_with("speed.cloudflare.com") {
                            st.colo_code = colo_code;
                            st.colo_display = colo_disp;
                            st.edge_server = "speed.cloudflare.com (Anycast)".to_string();
                            st.tls_version = "TLS 1.3".to_string();
                        }
                        return;
                    }
                }
            }
        }

        if let Ok(resp) = agent.get("https://ipinfo.io/json").call() {
            if resp.status() == 200 {
                if let Some(raw) =
                    read_bounded_string(resp.into_reader(), MAX_META_RESPONSE_BYTES)
                {
                    if let Ok(data) = serde_json::from_str::<serde_json::Value>(&raw) {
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
                        let (colo_code, colo_disp) = parse_colo_info(Some(
                            &serde_json::Value::String("Fallback".to_string()),
                        ));
                        let ip = data
                            .get("ip")
                            .and_then(|v| v.as_str())
                            .unwrap_or("Unknown")
                            .to_string();

                        let mut st = self.state.lock().unwrap();
                        st.isp = strip_terminal_escapes(&isp, false).trim().to_string();
                        st.asn = strip_terminal_escapes(&asn_str, false).trim().to_string();
                        st.location = strip_terminal_escapes(&location, false).trim().to_string();
                        st.ip = strip_terminal_escapes(&ip, false).trim().to_string();
                        st.cf_colo_code = colo_code.clone();
                        st.cf_colo_display = colo_disp.clone();
                        if st.edge_server.starts_with("speed.cloudflare.com") {
                            st.colo_code = colo_code;
                            st.colo_display = colo_disp;
                            st.tls_version = "TLS 1.3".to_string();
                        }
                        return;
                    }
                }
            }
        }

        let mut st = self.state.lock().unwrap();
        if st.isp == "Detecting ISP..." {
            st.isp = "Unavailable".to_string();
            st.location = "Unknown".to_string();
        }
    }

    #[allow(dead_code)]
    pub fn run_test_with_server(
        &self,
        server: &ServerSpec,
        down_bytes: u64,
        up_bytes: u64,
    ) -> Result<TestResult, TestError> {
        let opts = TestOptions {
            duration_secs: 8,
            streams: None,
            max_down_bytes: down_bytes,
            max_up_bytes: up_bytes,
            explicit_max_bytes: true,
            bufferbloat_mode: false,
            plan_down_mbps: None,
            plan_up_mbps: None,
        };
        self.run_test_with_options(server, opts)
    }

    pub fn run_test_with_options(
        &self,
        server: &ServerSpec,
        opts: TestOptions,
    ) -> Result<TestResult, TestError> {
        match self.run_server_test(server, opts) {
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
                        ping_url: "https://nbg1-speed.hetzner.com/".to_string(),
                        down_url: "https://nbg1-speed.hetzner.com/1GB.bin".to_string(),
                        up_url: "https://postman-echo.com/post".to_string(),
                    };
                    self.run_server_test(&fallback, opts)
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
        opts: TestOptions,
    ) -> Result<TestResult, TestError> {
        let agent = Self::build_agent(8);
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
            st.tls_version = if server.down_url.starts_with("http://") {
                "Plaintext".to_string()
            } else if server.is_cloudflare() {
                "TLS 1.3".to_string()
            } else {
                "TLS (rustls)".to_string()
            };
            if !server.is_cloudflare() {
                st.colo_code = server.country.clone();
                st.colo_display = server.colo_label();
            }
        }

        let do_ping_req = |ag: &ureq::Agent,
                           req_timeout: Option<Duration>|
         -> Result<(Option<String>, Option<f64>), TestError> {
            let call_req = |use_head: bool| -> Result<ureq::Response, Box<ureq::Error>> {
                let mut req = match server.provider {
                    ProviderKind::Cloudflare => {
                        Self::apply_browser_headers(ag.get(&server.ping_url))
                    }
                    ProviderKind::LibreSpeed => ag
                        .get(&server.ping_url)
                        .set("User-Agent", USER_AGENT_BROWSER),
                    ProviderKind::StaticHttp if use_head => ag
                        .head(&server.ping_url)
                        .set("User-Agent", &format!("blip/{VERSION}")),
                    ProviderKind::StaticHttp => ag
                        .get(&server.ping_url)
                        .set("User-Agent", &format!("blip/{VERSION}"))
                        .set("Range", "bytes=0-0"),
                };
                if let Some(t) = req_timeout {
                    req = req.timeout(t);
                }
                req.call().map_err(Box::new)
            };
            let resp = match call_req(false) {
                Ok(r) => r,
                Err(e)
                    if server.provider == ProviderKind::StaticHttp
                        && matches!(*e, ureq::Error::Status(405 | 416 | 501, _)) =>
                {
                    call_req(true).map_err(|e| match *e {
                        ureq::Error::Status(403, _) => TestError::Permission("HTTP 403".to_string()),
                        ureq::Error::Status(code, _) => TestError::Other(format!("HTTP {code}")),
                        other => TestError::Other(other.to_string()),
                    })?
                }
                Err(e) => match *e {
                    ureq::Error::Status(403, _) => {
                        return Err(TestError::Permission("HTTP 403".to_string()));
                    }
                    ureq::Error::Status(code, _) => {
                        return Err(TestError::Other(format!("HTTP {code}")));
                    }
                    other => return Err(TestError::Other(other.to_string())),
                },
            };
            let cf_ray = resp.header("cf-ray").map(|s| s.to_string());
            let server_timing_ms = resp
                .header("server-timing")
                .and_then(parse_server_timing_ms);
            // Bound drain to 4 KB so Range-ignoring static mirrors never pull full files on ping.
            let _ = std::io::copy(&mut resp.into_reader().take(4096), &mut std::io::sink());
            Ok((cf_ray, server_timing_ms))
        };

        // Warmup on the SAME agent so probe 0 reuses the warm HTTP/1.1 keep-alive TLS socket
        // (and still propagates HTTP 403 for Hetzner fallback).
        let (warmup_ray, _) = do_ping_req(&agent, None)?;
        if let Some(ray) = warmup_ray {
            if server.is_cloudflare() {
                self.update_cf_ray_colo(Some(&ray));
            }
        }

        const HTTP_PING_PROBES: usize = 16;
        const IDLE_PING_PACE_MS: u64 = 50;

        // Start wire-level packet-loss probes concurrently with idle HTTP pings:
        // - Cloudflare: RFC 5389 UDP STUN (`stun.cloudflare.com:3478`, 200/400 packets for
        //   0.5%/0.25% precision on the real UDP data plane), falling back to OS ICMP then HTTP.
        // - Other servers: OS ICMP (`IcmpSendEcho` on Windows, `ping` on Unix, 50/100 probes)
        //   falling back to HTTP.
        let icmp_t0 = Instant::now();
        let icmp_count: u32 = if opts.bufferbloat_mode { 100 } else { 50 };
        let ping_host = extract_ping_host(&server.host)
            .or_else(|| extract_ping_host(&server.ping_url));
        let udp_handle = if server.is_cloudflare() && !self.is_cancelled() {
            let cancel = self.cancel_flag.clone();
            let count = if opts.bufferbloat_mode { 400 } else { 200 };
            let interval_ms = if opts.bufferbloat_mode { 15 } else { 20 };
            Some(std::thread::spawn(move || {
                measure_udp_stun_loss(CLOUDFLARE_STUN_ADDR, count, interval_ms, &cancel)
            }))
        } else {
            None
        };
        let icmp_handle = if !server.is_cloudflare() && !self.is_cancelled() {
            ping_host.clone().map(|host| {
                let cancel = self.cancel_flag.clone();
                std::thread::spawn(move || measure_icmp_loss(&host, icmp_count, &cancel))
            })
        } else {
            None
        };

        let ping_http_t0 = Instant::now();
        let mut pings: Vec<f64> = Vec::with_capacity(HTTP_PING_PROBES);
        let mut failed_probes: usize = 0;
        let mut last_ping_err: Option<TestError> = None;

        for i in 0..HTTP_PING_PROBES {
            if self.is_cancelled() {
                if let Some(h) = udp_handle {
                    let _ = h.join();
                }
                if let Some(h) = icmp_handle {
                    let _ = h.join();
                }
                return Err(TestError::Cancelled);
            }
            let t0 = Instant::now();
            match do_ping_req(&agent, Some(Duration::from_secs(2))) {
                Ok((_, server_ms)) => {
                    let raw_ms = t0.elapsed().as_secs_f64() * 1000.0;
                    let ms = match server_ms {
                        Some(srv) if srv >= 0.0 && srv < raw_ms => (raw_ms - srv).max(0.1),
                        _ => raw_ms,
                    };
                    pings.push(ms);
                    if let Some((med, _min, _max, jit, loss)) =
                        compute_latency_stats(&pings, failed_probes)
                    {
                        let mut st = self.state.lock().unwrap();
                        st.ping_val = format!("{med:.1}");
                        st.jitter_val = format!("{jit:.1}");
                        st.loss_val = format!("{loss:.1}");
                        st.loss_source = "http".to_string();
                        st.progress =
                            0.14 + (i as f64 + 1.0) * (0.14 / HTTP_PING_PROBES as f64);
                    }
                }
                Err(TestError::Permission(msg)) => {
                    if let Some(h) = udp_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = icmp_handle {
                        let _ = h.join();
                    }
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
                        st.progress =
                            0.14 + (i as f64 + 1.0) * (0.14 / HTTP_PING_PROBES as f64);
                    }
                }
            }
            // Pace probes to >= 50ms cadence on fast links so 16 probes sample ~800ms+ of
            // link behavior instead of collapsing into a 50ms burst (0ms extra wait when RTT >= 50ms).
            if i + 1 < HTTP_PING_PROBES {
                let probe_ms = t0.elapsed().as_millis() as u64;
                let mut rem = IDLE_PING_PACE_MS.saturating_sub(probe_ms);
                while rem > 0 {
                    if self.is_cancelled() {
                        break;
                    }
                    let step = rem.min(25);
                    std::thread::sleep(Duration::from_millis(step));
                    rem = rem.saturating_sub(step);
                }
            }
        }

        let Some((ping_ms, ping_min_ms, ping_max_ms, jitter_ms, http_loss_pct)) =
            compute_latency_stats(&pings, failed_probes)
        else {
            if let Some(h) = udp_handle {
                let _ = h.join();
            }
            if let Some(h) = icmp_handle {
                let _ = h.join();
            }
            return Err(last_ping_err
                .unwrap_or_else(|| TestError::Other("All latency probes failed".to_string())));
        };
        let ping_http_ms = ping_http_t0.elapsed().as_millis() as u64;

        // Collect wire-level packet loss with clean fallback: UDP STUN -> OS ICMP -> HTTP.
        let (packet_loss_pct, loss_source) = if self.is_cancelled() {
            if let Some(h) = udp_handle {
                let _ = h.join();
            }
            if let Some(h) = icmp_handle {
                let _ = h.join();
            }
            return Err(TestError::Cancelled);
        } else if let Some(h) = udp_handle {
            if !h.is_finished() {
                let mut st = self.state.lock().unwrap();
                st.status = "Measuring packet loss (UDP STUN)...".to_string();
                st.progress = 0.28;
            }
            let udp_loss = h.join().ok().flatten();
            if self.is_cancelled() {
                return Err(TestError::Cancelled);
            }
            let udp_usable = udp_loss.is_some_and(|l| !(l >= 99.9 && http_loss_pct < 100.0));
            if udp_usable {
                resolve_idle_packet_loss(udp_loss, None, http_loss_pct)
            } else {
                // UDP 3478 was blocked or unreachable — fall back to OS ICMP before HTTP.
                let icmp_loss = ping_host.as_deref().and_then(|host| {
                    {
                        let mut st = self.state.lock().unwrap();
                        st.status = "Measuring packet loss (ICMP fallback)...".to_string();
                    }
                    measure_icmp_loss(host, icmp_count, &self.cancel_flag)
                });
                if self.is_cancelled() {
                    return Err(TestError::Cancelled);
                }
                resolve_idle_packet_loss(udp_loss, icmp_loss, http_loss_pct)
            }
        } else if let Some(h) = icmp_handle {
            if !h.is_finished() {
                let mut st = self.state.lock().unwrap();
                st.status = "Measuring packet loss (ICMP)...".to_string();
                st.progress = 0.28;
            }
            let icmp_loss = h.join().ok().flatten();
            if self.is_cancelled() {
                return Err(TestError::Cancelled);
            }
            resolve_idle_packet_loss(None, icmp_loss, http_loss_pct)
        } else {
            (http_loss_pct, "http".to_string())
        };
        let icmp_ms = icmp_t0.elapsed().as_millis() as u64;
        let use_loaded_udp_loss = server.is_cloudflare() && loss_source == "udp";

        {
            let mut st = self.state.lock().unwrap();
            st.ping_val = format!("{ping_ms:.1}");
            st.jitter_val = format!("{jitter_ms:.1}");
            st.loss_val = format!("{packet_loss_pct:.1}");
            st.loss_source = loss_source.clone();
            st.progress = 0.30;
        }

        // Gateway baseline ping (bufferbloat mode only; multi-ping median avoids Wi-Fi wakeup skew)
        let gw_ip = if opts.bufferbloat_mode {
            detect_default_gateway()
        } else {
            None
        };
        let gw_idle_ms = gw_ip
            .as_deref()
            .and_then(|ip| measure_gateway_idle_ms(ip, &self.cancel_flag));
        if self.is_cancelled() {
            return Err(TestError::Cancelled);
        }

        // Download phase
        let duration_secs = opts.duration_secs.clamp(2, 60);
        let probe_interval_ms = if opts.bufferbloat_mode { 100 } else { 150 };
        {
            let mut st = self.state.lock().unwrap();
            st.phase = TestPhase::Download;
            st.status = if opts.bufferbloat_mode {
                format!("Bufferbloat download soak ({duration_secs}s)...")
            } else {
                format!("Testing download throughput ({duration_secs}s)...")
            };
        }

        let down_t0 = Instant::now();
        let down_phase_t0 = Arc::new(Mutex::new(None));
        let down_warmup_ms = Arc::new(AtomicU64::new(1200));
        let down_probe = LoadedLatencyProbe::start(
            server,
            self.clone(),
            true,
            probe_interval_ms,
            down_phase_t0.clone(),
            down_warmup_ms.clone(),
        );
        let down_loss_probe = if use_loaded_udp_loss {
            Some(LoadedLossProbe::start(
                CLOUDFLARE_STUN_ADDR,
                25,
                self.cancel_flag.clone(),
                down_phase_t0.clone(),
                down_warmup_ms.clone(),
            ))
        } else {
            None
        };
        let gw_down_probe = gw_ip.as_deref().map(|ip| {
            GatewayProbe::start(
                ip,
                self.clone(),
                down_phase_t0.clone(),
                down_warmup_ms.clone(),
            )
        });
        let down_res =
            self.run_download_phase(server, opts, down_phase_t0, down_warmup_ms);
        down_probe.signal_stop();
        if let Some(ref p) = down_loss_probe {
            p.signal_stop();
        }
        if let Some(ref p) = gw_down_probe {
            p.signal_stop();
        }
        let down_latency_stats = down_probe.stop_and_stats();
        let down_loss_pct = down_loss_probe.and_then(|p| p.stop_and_loss());
        let gw_down_ms = gw_down_probe.and_then(|p| p.stop_and_median());
        let down_latency_ms = down_latency_stats.as_ref().map(|s| s.median_ms);
        let down_ms = down_t0.elapsed().as_millis() as u64;
        let down_phase = down_res?;
        let (down_mbps, actual_down_mb, down_streams) = (
            down_phase.mbps,
            down_phase.actual_mb,
            down_phase.streams,
        );
        if let Some(ms) = down_latency_ms {
            let mut st = self.state.lock().unwrap();
            st.down_latency_val = format!("{ms:.1}");
        }

        // Upload phase
        if self.is_cancelled() {
            return Err(TestError::Cancelled);
        }
        {
            let mut st = self.state.lock().unwrap();
            st.phase = TestPhase::Upload;
            st.status = if opts.bufferbloat_mode {
                format!("Bufferbloat upload soak ({duration_secs}s)...")
            } else {
                format!("Testing upload throughput ({duration_secs}s)...")
            };
        }

        let up_t0 = Instant::now();
        let up_phase_t0 = Arc::new(Mutex::new(None));
        let up_warmup_ms = Arc::new(AtomicU64::new(1200));
        let up_probe = LoadedLatencyProbe::start(
            server,
            self.clone(),
            false,
            probe_interval_ms,
            up_phase_t0.clone(),
            up_warmup_ms.clone(),
        );
        let up_loss_probe = if use_loaded_udp_loss {
            Some(LoadedLossProbe::start(
                CLOUDFLARE_STUN_ADDR,
                25,
                self.cancel_flag.clone(),
                up_phase_t0.clone(),
                up_warmup_ms.clone(),
            ))
        } else {
            None
        };
        let gw_up_probe = gw_ip.as_deref().map(|ip| {
            GatewayProbe::start(
                ip,
                self.clone(),
                up_phase_t0.clone(),
                up_warmup_ms.clone(),
            )
        });
        let mut effective_up_url = server.up_url.clone();
        let up_res = match self.run_upload_phase(
            server,
            opts,
            down_mbps,
            up_phase_t0.clone(),
            up_warmup_ms.clone(),
        ) {
            Ok(ok) => Ok(ok),
            Err(TestError::Cancelled) => Err(TestError::Cancelled),
            Err(e)
                if server.provider == ProviderKind::StaticHttp
                    && server.up_url.contains("speed.cloudflare.com")
                    && (matches!(e, TestError::Permission(_)) || e.to_string().contains("403")) =>
            {
                let mut fb_srv = server.clone();
                fb_srv.up_url = "https://postman-echo.com/post".to_string();
                effective_up_url = fb_srv.up_url.clone();
                self.run_upload_phase(&fb_srv, opts, down_mbps, up_phase_t0, up_warmup_ms)
            }
            Err(e) => Err(e),
        };
        up_probe.signal_stop();
        if let Some(ref p) = up_loss_probe {
            p.signal_stop();
        }
        if let Some(ref p) = gw_up_probe {
            p.signal_stop();
        }
        let up_latency_stats = up_probe.stop_and_stats();
        let up_loss_pct = up_loss_probe.and_then(|p| p.stop_and_loss());
        let gw_up_ms = gw_up_probe.and_then(|p| p.stop_and_median());
        let up_latency_ms = up_latency_stats.as_ref().map(|s| s.median_ms);
        let up_ms = up_t0.elapsed().as_millis() as u64;
        let up_phase = up_res?;
        let (up_mbps, actual_up_mb, up_streams) =
            (up_phase.mbps, up_phase.actual_mb, up_phase.streams);
        if let Some(ms) = up_latency_ms {
            let mut st = self.state.lock().unwrap();
            st.up_latency_val = format!("{ms:.1}");
        }

        let gateway = if let Some(ip) = gw_ip {
            let is_wifi = self
                .state
                .lock()
                .unwrap()
                .iface_type
                .eq_ignore_ascii_case("wi-fi");
            let score = compute_blip_score(
                ping_ms,
                down_latency_ms,
                up_latency_ms,
                down_latency_stats.as_ref().map(|s| s.p95_ms),
                up_latency_stats.as_ref().map(|s| s.p95_ms),
            );
            let diagnosis = diagnose_bufferbloat_directional(
                gw_idle_ms,
                gw_down_ms,
                gw_up_ms,
                score.as_ref().and_then(|b| b.down_bloat_ms),
                score.as_ref().and_then(|b| b.up_bloat_ms),
                is_wifi,
            );
            Some(GatewayReport {
                ip,
                idle_ms: gw_idle_ms.map(|v| (v * 10.0).round() / 10.0),
                down_ms: gw_down_ms.map(|v| (v * 10.0).round() / 10.0),
                up_ms: gw_up_ms.map(|v| (v * 10.0).round() / 10.0),
                diagnosis,
            })
        } else {
            None
        };

        let saturation = evaluate_saturation(
            down_mbps,
            up_mbps,
            opts.plan_down_mbps,
            opts.plan_up_mbps,
            down_phase.steady_secs,
            up_phase.steady_secs,
            down_phase.ramp_ratio,
            up_phase.ramp_ratio,
        );

        let upload_server = {
            let dh = extract_ping_host(&server.down_url);
            let uh = extract_ping_host(&effective_up_url);
            if dh != uh { uh } else { None }
        };

        Ok(TestResult {
            ping_ms,
            down_mbps,
            up_mbps,
            actual_down_mb,
            actual_up_mb,
            jitter_ms: Some(jitter_ms),
            packet_loss_pct: Some(packet_loss_pct),
            down_loss_pct,
            up_loss_pct,
            ping_min_ms: Some(ping_min_ms),
            ping_max_ms: Some(ping_max_ms),
            loss_source: Some(loss_source),
            down_latency_ms,
            up_latency_ms,
            down_latency_stats,
            up_latency_stats,
            gateway,
            saturation,
            down_streams: Some(down_streams),
            up_streams: Some(up_streams),
            server_id: server.id.clone(),
            upload_server,
            timings: PhaseTimings {
                ping_http_ms,
                icmp_ms,
                down_ms,
                up_ms,
            },
        })
    }

    fn run_download_phase(
        &self,
        server: &ServerSpec,
        opts: TestOptions,
        phase_t0_slot: Arc<Mutex<Option<Instant>>>,
        shared_warmup_ms: Arc<AtomicU64>,
    ) -> Result<PhaseTransferResult, TestError> {
        let duration = Duration::from_secs(opts.duration_secs.clamp(2, 60));
        let max_bytes = opts.max_down_bytes.max(1_000_000);
        let effective_max_bytes = Arc::new(AtomicU64::new(max_bytes));
        let initial_streams = opts.streams.unwrap_or(2).clamp(1, 16);

        let total_bytes = Arc::new(AtomicU64::new(0));
        let down_chunk_bytes = Arc::new(AtomicU64::new(50_000_000));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let first_byte = Arc::new(AtomicBool::new(false));
        let active_workers = Arc::new(AtomicUsize::new(0));
        let first_err: Arc<Mutex<Option<TestError>>> = Arc::new(Mutex::new(None));

        let spawn_worker = |handles: &mut Vec<std::thread::JoinHandle<()>>| {
            let runner = self.clone();
            let srv = server.clone();
            let total = total_bytes.clone();
            let eff_max = effective_max_bytes.clone();
            let chunk_cfg = down_chunk_bytes.clone();
            let stop = stop_flag.clone();
            let fb = first_byte.clone();
            let active = active_workers.clone();
            let err_slot = first_err.clone();
            active.fetch_add(1, Ordering::Relaxed);
            handles.push(std::thread::spawn(move || {
                let ag = SpeedTestRunner::build_agent(6);
                let mut buf = vec![0u8; 1_048_576];

                while !stop.load(Ordering::Relaxed) && !runner.is_cancelled() {
                    let cur = total.load(Ordering::Relaxed);
                    if cur >= eff_max.load(Ordering::Relaxed) {
                        break;
                    }
                    let cf_bytes = chunk_cfg.load(Ordering::Relaxed);
                    let req = match srv.provider {
                        ProviderKind::Cloudflare => SpeedTestRunner::apply_browser_headers(
                            ag.get(&format!("{}?bytes={cf_bytes}", srv.down_url)),
                        ),
                        ProviderKind::LibreSpeed => {
                            let sep = if srv.down_url.contains('?') { '&' } else { '?' };
                            ag.get(&format!("{}{}ckSize=50", srv.down_url, sep))
                                .set("User-Agent", USER_AGENT_BROWSER)
                        }
                        // Plain streaming GET avoids both HTTP 416 range overflows on high stream
                        // counts / smaller files and HTTP 429 limit_req bursts from small slices.
                        ProviderKind::StaticHttp => ag
                            .get(&srv.down_url)
                            .set("User-Agent", &format!("blip/{VERSION}")),
                    };

                    match req.call() {
                        Ok(resp) => {
                            if srv.is_cloudflare() {
                                runner.update_cf_ray_colo(resp.header("cf-ray"));
                            }
                            let mut reader = resp.into_reader();
                            loop {
                                if stop.load(Ordering::Relaxed)
                                    || runner.is_cancelled()
                                    || total.load(Ordering::Relaxed)
                                        >= eff_max.load(Ordering::Relaxed)
                                {
                                    break;
                                }
                                match reader.read(&mut buf) {
                                    Ok(0) => break,
                                    Ok(n) => {
                                        fb.store(true, Ordering::Relaxed);
                                        total.fetch_add(n as u64, Ordering::Relaxed);
                                    }
                                    Err(e) => {
                                        if total.load(Ordering::Relaxed) == 0 {
                                            let mut slot = err_slot.lock().unwrap();
                                            if slot.is_none() {
                                                *slot = Some(TestError::Other(e.to_string()));
                                            }
                                        }
                                        break;
                                    }
                                }
                            }
                        }
                        Err(ureq::Error::Status(403, _)) => {
                            let mut slot = err_slot.lock().unwrap();
                            if slot.is_none() {
                                *slot = Some(TestError::Permission("HTTP 403".to_string()));
                            }
                            break;
                        }
                        Err(e) => {
                            if total.load(Ordering::Relaxed) == 0 {
                                let mut slot = err_slot.lock().unwrap();
                                if slot.is_none() {
                                    *slot = Some(TestError::Other(format!("Download failed: {e}")));
                                }
                            }
                            break;
                        }
                    }
                }
                active.fetch_sub(1, Ordering::Relaxed);
            }));
        };

        let mut handles = Vec::new();
        for _ in 0..initial_streams {
            spawn_worker(&mut handles);
        }

        // Wait briefly for first payload byte (up to 8s) so handshake isn't counted.
        let wait_t0 = Instant::now();
        while !first_byte.load(Ordering::Relaxed) {
            if self.is_cancelled() {
                stop_flag.store(true, Ordering::Relaxed);
                for h in handles {
                    let _ = h.join();
                }
                return Err(TestError::Cancelled);
            }
            if active_workers.load(Ordering::Relaxed) == 0
                || wait_t0.elapsed() >= Duration::from_secs(8)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        let phase_t0 = Instant::now();
        *phase_t0_slot.lock().unwrap() = Some(phase_t0);
        let start_bytes = total_bytes.load(Ordering::Relaxed);
        let mut last_tick = phase_t0;
        let mut last_bytes: u64 = start_bytes;
        let mut slices: Vec<(f64, f64)> = Vec::new();
        let mut warmup_secs: f64 = 1.2;
        shared_warmup_ms.store((warmup_secs * 1000.0) as u64, Ordering::Relaxed);
        let mut scale_stage: u8 = if opts.streams.is_some() { 2 } else { 0 };
        // Static HTTP file mirrors (e.g. Hetzner nginx) often enforce per-IP connection/request
        // bursts; cap auto-scaled download streams at 4 (2 + 2) unless user passed --streams.
        let auto_max_streams: usize = if server.provider == ProviderKind::StaticHttp {
            4
        } else {
            16
        };

        loop {
            if self.is_cancelled() {
                stop_flag.store(true, Ordering::Relaxed);
                for h in handles {
                    let _ = h.join();
                }
                return Err(TestError::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(100));
            let now = Instant::now();
            let elapsed = now.duration_since(phase_t0);
            let elapsed_secs = elapsed.as_secs_f64();
            let dt = now.duration_since(last_tick).as_secs_f64().max(0.001);
            let cur_bytes = total_bytes.load(Ordering::Relaxed);
            let delta = cur_bytes.saturating_sub(last_bytes);
            let inst_mbps = (delta as f64 * 8.0) / (dt * 1_000_000.0);
            last_tick = now;
            last_bytes = cur_bytes;

            slices.push((elapsed_secs, inst_mbps));
            self.push_live_sample(false, inst_mbps);

            let active_so_far = cur_bytes.saturating_sub(start_bytes);
            let live_mbps = compute_steady_state_mbps_with_warmup(
                &slices,
                if active_so_far > 0 { active_so_far } else { cur_bytes },
                elapsed_secs,
                warmup_secs,
            );
            let frac = (elapsed_secs / duration.as_secs_f64()).min(1.0);
            {
                let mut st = self.state.lock().unwrap();
                st.down_val = format!("{live_mbps:.2}");
                st.progress = 0.30 + frac * 0.35;
            }

            if live_mbps >= 1500.0 {
                down_chunk_bytes.store(250_000_000, Ordering::Relaxed);
            } else if live_mbps >= 500.0 {
                down_chunk_bytes.store(100_000_000, Ordering::Relaxed);
            }
            if !opts.explicit_max_bytes && live_mbps >= 1000.0 {
                let needed_mb = ((live_mbps * duration.as_secs_f64() * 1.5) / 8.0)
                    .ceil()
                    .clamp(1000.0, 10_000.0) as u64;
                effective_max_bytes.fetch_max(needed_mb * 1_000_000, Ordering::Relaxed);
            }

            if scale_stage == 0 && elapsed_secs >= 0.6 {
                scale_stage = 1;
                let target = adaptive_target_streams(live_mbps).min(auto_max_streams);
                if target > handles.len() {
                    for _ in handles.len()..target {
                        spawn_worker(&mut handles);
                    }
                    // Give newly spawned streams time for TCP+TLS+slow-start before steady window.
                    warmup_secs = (elapsed_secs + 1.0)
                        .min(duration.as_secs_f64() * 0.45)
                        .max(1.2);
                    shared_warmup_ms.store((warmup_secs * 1000.0) as u64, Ordering::Relaxed);
                }
            } else if scale_stage == 1 && elapsed_secs >= 1.6 {
                scale_stage = 2;
                if duration >= Duration::from_secs(6) {
                    let target = adaptive_target_streams(live_mbps).min(auto_max_streams);
                    if target > handles.len() {
                        for _ in handles.len()..target {
                            spawn_worker(&mut handles);
                        }
                        warmup_secs = 2.2;
                        shared_warmup_ms.store(2200, Ordering::Relaxed);
                    }
                }
            }

            if elapsed >= duration
                || cur_bytes >= effective_max_bytes.load(Ordering::Relaxed)
                || active_workers.load(Ordering::Relaxed) == 0
            {
                break;
            }
        }

        // Snapshot elapsed time and transferred bytes BEFORE stop_flag + grace wait so dead
        // teardown time never depresses fallback throughput.
        let active_secs = phase_t0.elapsed().as_secs_f64().max(0.001);
        let pre_stop_bytes = total_bytes.load(Ordering::Relaxed);
        let active_bytes = pre_stop_bytes.saturating_sub(start_bytes);

        stop_flag.store(true, Ordering::Relaxed);
        let used_streams = handles.len();
        join_with_grace(&active_workers, handles, 350);

        if self.is_cancelled() {
            return Err(TestError::Cancelled);
        }

        let final_bytes = total_bytes.load(Ordering::Relaxed);
        if final_bytes == 0 {
            let err = first_err
                .lock()
                .unwrap()
                .take()
                .unwrap_or_else(|| TestError::Other("Download failed: 0 bytes received".to_string()));
            return Err(err);
        }

        let down_mbps = compute_steady_state_mbps_with_warmup(
            &slices,
            if active_bytes > 0 { active_bytes } else { pre_stop_bytes },
            active_secs,
            warmup_secs,
        );
        let actual_down_mb = final_bytes as f64 / 1_000_000.0;
        let steady_secs = (active_secs - warmup_secs).max(0.0);
        let ramp_ratio = compute_ramp_ratio(&slices, warmup_secs);
        Ok(PhaseTransferResult {
            mbps: down_mbps,
            actual_mb: actual_down_mb,
            streams: used_streams,
            steady_secs,
            ramp_ratio,
        })
    }

    fn run_upload_phase(
        &self,
        server: &ServerSpec,
        opts: TestOptions,
        down_mbps_hint: f64,
        phase_t0_slot: Arc<Mutex<Option<Instant>>>,
        shared_warmup_ms: Arc<AtomicU64>,
    ) -> Result<PhaseTransferResult, TestError> {
        let is_postman = server.up_url.contains("postman-echo.com");
        let duration = Duration::from_secs(opts.duration_secs.clamp(2, 60));
        let max_bytes = if is_postman {
            opts.max_up_bytes.min(15_000_000)
        } else {
            opts.max_up_bytes.max(1_000_000)
        };
        let initial_max_bytes = if !is_postman && !opts.explicit_max_bytes && down_mbps_hint >= 1000.0
        {
            max_bytes.max(2_000_000_000)
        } else {
            max_bytes
        };
        let effective_max_bytes = Arc::new(AtomicU64::new(initial_max_bytes));
        let (hint_streams, initial_chunk) = initial_upload_hint(down_mbps_hint, is_postman);
        let initial_streams = if is_postman {
            1
        } else {
            opts.streams.unwrap_or(hint_streams).clamp(1, 16)
        };

        let total_bytes = Arc::new(AtomicU64::new(0));
        let acked_bytes = Arc::new(AtomicU64::new(0));
        // Monotonic cumulative server-ACKed bytes & (t_ack_secs, cum_acked) history on HTTP 200 OK.
        type AckLog = Arc<Mutex<(u64, Vec<(f64, u64)>)>>;
        let ack_log: AckLog = Arc::new(Mutex::new((0, Vec::with_capacity(128))));
        let min_chunk: u64 = if is_postman { 65_536 } else { 128_000 };
        let shared_chunk_bytes = Arc::new(AtomicU64::new(initial_chunk));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let first_byte = Arc::new(AtomicBool::new(false));
        let active_workers = Arc::new(AtomicUsize::new(0));
        let first_err: Arc<Mutex<Option<TestError>>> = Arc::new(Mutex::new(None));
        let fill_buf = Arc::new(generate_incompressible_buf(1_048_576));

        let spawn_worker = |handles: &mut Vec<std::thread::JoinHandle<()>>| {
            let worker_idx = handles.len();
            let runner = self.clone();
            let srv = server.clone();
            let total = total_bytes.clone();
            let eff_max = effective_max_bytes.clone();
            let acked = acked_bytes.clone();
            let ack_log_w = ack_log.clone();
            let t0_slot_w = phase_t0_slot.clone();
            let chunk_cfg = shared_chunk_bytes.clone();
            let stop = stop_flag.clone();
            let fb = first_byte.clone();
            let active = active_workers.clone();
            let err_slot = first_err.clone();
            let fbuf = fill_buf.clone();
            active.fetch_add(1, Ordering::Relaxed);
            handles.push(std::thread::spawn(move || {
                let ag = SpeedTestRunner::build_upload_agent();
                let mut first_req = true;
                while !stop.load(Ordering::Relaxed) && !runner.is_cancelled() {
                    let cur = total.load(Ordering::Relaxed);
                    let limit = eff_max.load(Ordering::Relaxed);
                    if cur >= limit {
                        break;
                    }
                    let mut target_chunk = chunk_cfg.load(Ordering::Relaxed).max(min_chunk);
                    // Stagger odd workers' very first chunk by half (down to 64 KB on slow links)
                    // so parallel streams interleave smoothly instead of convoy waves.
                    if first_req && worker_idx % 2 == 1 && target_chunk >= 128_000 {
                        target_chunk /= 2;
                    }
                    first_req = false;
                    let this_chunk = target_chunk.min(limit - cur);
                    if this_chunk == 0 {
                        break;
                    }
                    let reader = UploadStreamReader::new(
                        this_chunk,
                        runner.clone(),
                        total.clone(),
                        stop.clone(),
                        fb.clone(),
                        fbuf.clone(),
                    );
                    let mut req = if srv.provider == ProviderKind::Cloudflare
                        || srv.up_url.contains("speed.cloudflare.com")
                    {
                        SpeedTestRunner::apply_browser_headers(ag.post(&srv.up_url))
                    } else {
                        ag.post(&srv.up_url)
                            .set("User-Agent", USER_AGENT_BROWSER)
                    };
                    req = req
                        .set("Content-Type", "application/octet-stream")
                        .set("Content-Length", &this_chunk.to_string());

                    match req.send(reader) {
                        Ok(resp) => {
                            if srv.is_cloudflare() {
                                runner.update_cf_ray_colo(resp.header("cf-ray"));
                            }
                            let _ = std::io::copy(
                                &mut resp.into_reader().take(MAX_UPLOAD_RESP_DRAIN_BYTES),
                                &mut std::io::sink(),
                            );
                            acked.fetch_add(this_chunk, Ordering::Relaxed);
                            let t_now = Instant::now();
                            let t_secs = t0_slot_w
                                .lock()
                                .unwrap()
                                .map(|t0| t_now.saturating_duration_since(t0).as_secs_f64())
                                .unwrap_or(0.0);
                            let mut log = ack_log_w.lock().unwrap();
                            log.0 += this_chunk;
                            let cum = log.0;
                            log.1.push((t_secs, cum));
                        }
                        Err(e) => {
                            if total.load(Ordering::Relaxed) == 0 && !stop.load(Ordering::Relaxed) {
                                let mut slot = err_slot.lock().unwrap();
                                if slot.is_none() {
                                    *slot = Some(TestError::Other(format!("Upload failed: {e}")));
                                }
                            }
                            break;
                        }
                    }
                }
                active.fetch_sub(1, Ordering::Relaxed);
            }));
        };

        let mut handles = Vec::new();
        for _ in 0..initial_streams {
            spawn_worker(&mut handles);
        }

        let wait_t0 = Instant::now();
        while !first_byte.load(Ordering::Relaxed) {
            if self.is_cancelled() {
                stop_flag.store(true, Ordering::Relaxed);
                for h in handles {
                    let _ = h.join();
                }
                return Err(TestError::Cancelled);
            }
            if active_workers.load(Ordering::Relaxed) == 0
                || wait_t0.elapsed() >= Duration::from_secs(8)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        let phase_t0 = Instant::now();
        *phase_t0_slot.lock().unwrap() = Some(phase_t0);
        let start_bytes = total_bytes.load(Ordering::Relaxed);
        let mut last_tick = phase_t0;
        let mut last_bytes: u64 = start_bytes;
        let mut slices: Vec<(f64, f64)> = Vec::new();
        let mut scale_base: Option<(f64, u64)> = None;
        let mut stage1_mark: Option<(f64, u64)> = None;
        let mut stage2_mark: Option<(f64, u64)> = None;
        let mut warmup_target_secs: f64 = 1.2;
        shared_warmup_ms.store((warmup_target_secs * 1000.0) as u64, Ordering::Relaxed);
        let mut warmup_mark: Option<(f64, u64)> = None;
        let fixed_streams = opts.streams.is_some() || is_postman;
        let mut scale_stage: u8 = 0;

        loop {
            if self.is_cancelled() {
                stop_flag.store(true, Ordering::Relaxed);
                for h in handles {
                    let _ = h.join();
                }
                return Err(TestError::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(100));
            let now = Instant::now();
            let elapsed = now.duration_since(phase_t0);
            let elapsed_secs = elapsed.as_secs_f64();
            let dt = now.duration_since(last_tick).as_secs_f64().max(0.001);
            let cur_bytes = total_bytes.load(Ordering::Relaxed);
            let delta = cur_bytes.saturating_sub(last_bytes);
            let inst_mbps = (delta as f64 * 8.0) / (dt * 1_000_000.0);
            last_tick = now;
            last_bytes = cur_bytes;

            slices.push((elapsed_secs, inst_mbps));
            self.push_live_sample(true, inst_mbps);

            if scale_base.is_none() && elapsed_secs >= 0.2 {
                scale_base = Some((elapsed_secs, cur_bytes));
            }
            if warmup_mark.is_none() && elapsed_secs >= warmup_target_secs {
                warmup_mark = Some((elapsed_secs, cur_bytes));
            }
            let acked_live = {
                let log = ack_log.lock().unwrap();
                compute_upload_acked_mbps(&log.1, warmup_target_secs)
            };
            let live_mbps = match acked_live {
                Some(m) => m,
                None => match warmup_mark {
                    Some((wt, wb)) if elapsed_secs - wt >= 0.5 => {
                        let s_bytes = cur_bytes.saturating_sub(wb);
                        let s_secs = (elapsed_secs - wt).max(0.001);
                        (s_bytes as f64 * 8.0) / (s_secs * 1_000_000.0)
                    }
                    _ => {
                        let active_so_far = cur_bytes.saturating_sub(start_bytes);
                        let used = if active_so_far > 0 { active_so_far } else { cur_bytes };
                        (used as f64 * 8.0) / (elapsed_secs.max(0.001) * 1_000_000.0)
                    }
                },
            };
            let frac = (elapsed_secs / duration.as_secs_f64()).min(1.0);
            {
                let mut st = self.state.lock().unwrap();
                st.up_val = format!("{live_mbps:.2}");
                st.progress = 0.65 + frac * 0.33;
            }
            let recent_drain_mbps = stage2_mark
                .or(stage1_mark)
                .or(scale_base)
                .and_then(|(mt, mb)| {
                    let span = elapsed_secs - mt;
                    if span >= 0.3 {
                        let d_bytes = cur_bytes.saturating_sub(mb);
                        Some((d_bytes as f64 * 8.0) / (span * 1_000_000.0))
                    } else {
                        None
                    }
                })
                .unwrap_or(live_mbps);
            let stretch_mbps = live_mbps.max(recent_drain_mbps);
            if !is_postman && !opts.explicit_max_bytes && stretch_mbps >= 500.0 {
                let needed_mb = ((stretch_mbps * duration.as_secs_f64() * 1.5) / 8.0)
                    .ceil()
                    .clamp(500.0, 10_000.0) as u64;
                effective_max_bytes.fetch_max(needed_mb * 1_000_000, Ordering::Relaxed);
            }

            // Evaluate true server-ACK or wire-drain rate after initial 0.2s SO_SNDBUF burst.
            if scale_stage == 0 && elapsed_secs >= 0.7 {
                scale_stage = 1;
                let acked_early = {
                    let log = ack_log.lock().unwrap();
                    compute_upload_acked_mbps(&log.1, 0.15)
                };
                let drain_mbps = acked_early.unwrap_or_else(|| match scale_base {
                    Some((st, sb)) if elapsed_secs > st + 0.1 => {
                        let d_bytes = cur_bytes.saturating_sub(sb);
                        (d_bytes as f64 * 8.0) / ((elapsed_secs - st) * 1_000_000.0)
                    }
                    _ => live_mbps,
                });
                shared_chunk_bytes.store(
                    adaptive_upload_chunk_bytes(drain_mbps, is_postman),
                    Ordering::Relaxed,
                );
                if !fixed_streams {
                    let target = adaptive_target_streams(drain_mbps);
                    if target > handles.len() {
                        for _ in handles.len()..target {
                            spawn_worker(&mut handles);
                        }
                        warmup_target_secs = (elapsed_secs + 0.8)
                            .min(duration.as_secs_f64() * 0.45)
                            .max(1.2);
                        shared_warmup_ms
                            .store((warmup_target_secs * 1000.0) as u64, Ordering::Relaxed);
                    }
                }
                stage1_mark = Some((elapsed_secs, cur_bytes));
            } else if scale_stage == 1 && elapsed_secs >= 1.8 {
                scale_stage = 2;
                // Use steady ACK rate if already available; otherwise use un-diluted wire-drain
                // since stage 1 (t=0.7..1.8s) rather than the slow t=0 cumulative average.
                let stage1_rate = acked_live.unwrap_or_else(|| match stage1_mark {
                    Some((st, sb)) if elapsed_secs > st + 0.2 => {
                        let d_bytes = cur_bytes.saturating_sub(sb);
                        (d_bytes as f64 * 8.0) / ((elapsed_secs - st) * 1_000_000.0)
                    }
                    _ => live_mbps,
                });
                shared_chunk_bytes.store(
                    adaptive_upload_chunk_bytes(stage1_rate, is_postman),
                    Ordering::Relaxed,
                );
                if !fixed_streams && duration >= Duration::from_secs(6) {
                    let target = adaptive_target_streams(stage1_rate);
                    if target > handles.len() {
                        for _ in handles.len()..target {
                            spawn_worker(&mut handles);
                        }
                        warmup_mark = None;
                        warmup_target_secs = (elapsed_secs + 0.7)
                            .min(duration.as_secs_f64() * 0.45)
                            .max(1.2);
                        shared_warmup_ms
                            .store((warmup_target_secs * 1000.0) as u64, Ordering::Relaxed);
                    }
                }
                stage2_mark = Some((elapsed_secs, cur_bytes));
            } else if scale_stage == 2 && elapsed_secs >= 3.0 {
                scale_stage = 3;
                if duration >= Duration::from_secs(8) {
                    let stage2_rate = acked_live.unwrap_or_else(|| match stage2_mark {
                        Some((st, sb)) if elapsed_secs > st + 0.2 => {
                            let d_bytes = cur_bytes.saturating_sub(sb);
                            (d_bytes as f64 * 8.0) / ((elapsed_secs - st) * 1_000_000.0)
                        }
                        _ => live_mbps,
                    });
                    shared_chunk_bytes.store(
                        adaptive_upload_chunk_bytes(stage2_rate, is_postman),
                        Ordering::Relaxed,
                    );
                    if !fixed_streams {
                        let target = adaptive_target_streams(stage2_rate);
                        if target > handles.len() {
                            for _ in handles.len()..target {
                                spawn_worker(&mut handles);
                            }
                            warmup_mark = None;
                            warmup_target_secs = (elapsed_secs + 0.6)
                                .min(duration.as_secs_f64() * 0.45)
                                .max(1.2);
                            shared_warmup_ms
                                .store((warmup_target_secs * 1000.0) as u64, Ordering::Relaxed);
                        }
                    }
                }
            }

            if elapsed >= duration
                || cur_bytes >= effective_max_bytes.load(Ordering::Relaxed)
                || active_workers.load(Ordering::Relaxed) == 0
            {
                break;
            }
        }

        // Snapshot active duration, bytes, and server-ACK log BEFORE stop_flag + grace wait!
        let active_secs = phase_t0.elapsed().as_secs_f64().max(0.001);
        let active_bytes = total_bytes.load(Ordering::Relaxed);
        let active_acked = acked_bytes.load(Ordering::Relaxed);
        let ack_events_snapshot = ack_log.lock().unwrap().1.clone();

        stop_flag.store(true, Ordering::Relaxed);
        {
            let mut st = self.state.lock().unwrap();
            st.progress = 0.99;
        }
        let used_streams = handles.len();
        join_with_grace(&active_workers, handles, 350);

        if self.is_cancelled() {
            return Err(TestError::Cancelled);
        }

        let final_bytes = total_bytes.load(Ordering::Relaxed);
        if final_bytes == 0 {
            let err = first_err
                .lock()
                .unwrap()
                .take()
                .unwrap_or_else(|| TestError::Other("Upload failed: 0 bytes sent".to_string()));
            return Err(err);
        }

        // Prefer OLS linear regression on server-confirmed (HTTP 200 OK) cumulative bytes
        // after warmup: eliminates kernel SO_SNDBUF phantom-byte inflation & deflation!
        let up_mbps = compute_upload_acked_mbps(&ack_events_snapshot, warmup_target_secs)
            .or_else(|| {
                // Retry with a slightly shorter warmup cutoff if streams scaled late on short runs
                compute_upload_acked_mbps(&ack_events_snapshot, 0.8)
            })
            .unwrap_or_else(|| match warmup_mark {
                Some((wt, wb)) if active_secs - wt >= 1.5 && active_bytes > wb => {
                    let s_bytes = active_bytes - wb;
                    let s_secs = (active_secs - wt).max(0.001);
                    (s_bytes as f64 * 8.0) / (s_secs * 1_000_000.0)
                }
                _ if active_acked > 0 => (active_acked as f64 * 8.0) / (active_secs * 1_000_000.0),
                _ => {
                    let delta = active_bytes.saturating_sub(start_bytes);
                    let used = if delta > 0 { delta } else { active_bytes };
                    (used as f64 * 8.0) / (active_secs * 1_000_000.0)
                }
            });

        // Report honest wire-transferred MB rather than raw reader bytes stranded in SO_SNDBUF.
        let est_wire_bytes = ((up_mbps.max(0.0) * active_secs * 1_000_000.0) / 8.0) as u64;
        let reported_up_bytes = if active_acked > 0 {
            active_acked.max(est_wire_bytes).min(final_bytes)
        } else {
            est_wire_bytes.min(final_bytes)
        };
        let actual_up_mb = reported_up_bytes as f64 / 1_000_000.0;
        let steady_secs = (active_secs - warmup_target_secs).max(0.0);
        let ramp_ratio = compute_upload_ramp_ratio(&ack_events_snapshot, warmup_target_secs)
            .or_else(|| compute_ramp_ratio(&slices, warmup_target_secs));
        Ok(PhaseTransferResult {
            mbps: up_mbps,
            actual_mb: actual_up_mb,
            streams: used_streams,
            steady_secs,
            ramp_ratio,
        })
    }
}

struct PhaseTransferResult {
    mbps: f64,
    actual_mb: f64,
    streams: usize,
    steady_secs: f64,
    ramp_ratio: Option<f64>,
}

/// Wait briefly for worker threads to exit after `stop_flag` is set, then detach any
/// workers still blocked on synchronous kernel I/O so the UI never freezes at 98%.
fn join_with_grace(
    active_workers: &AtomicUsize,
    handles: Vec<std::thread::JoinHandle<()>>,
    grace_ms: u64,
) {
    let deadline = Instant::now() + Duration::from_millis(grace_ms);
    while active_workers.load(Ordering::Relaxed) > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(15));
    }
    for h in handles {
        if h.is_finished() {
            let _ = h.join();
        }
    }
}

/// Choose target parallel stream count based on observed throughput (Mbps).
pub fn adaptive_target_streams(mbps: f64) -> usize {
    if mbps >= 3000.0 {
        16
    } else if mbps >= 1500.0 {
        12
    } else if mbps >= 500.0 {
        8
    } else if mbps >= 100.0 {
        6
    } else if mbps >= 8.0 {
        4
    } else {
        2
    }
}

/// Parse `--plan` speed specification (`DOWN` or `DOWN/UP` in Mbps, e.g. `300` or `300/100`).
pub fn parse_plan_speeds(raw: &str) -> Result<(f64, Option<f64>), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("plan speed cannot be empty (expected DOWN or DOWN/UP in Mbps)".to_string());
    }
    let parse_one = |s: &str, label: &str| -> Result<f64, String> {
        let v = s
            .trim()
            .parse::<f64>()
            .map_err(|_| format!("invalid {label} plan speed '{s}' (expected Mbps number)"))?;
        if !v.is_finite() || !(0.5..=100_000.0).contains(&v) {
            return Err(format!(
                "{label} plan speed must be between 0.5 and 100000 Mbps"
            ));
        }
        Ok(v)
    };
    if let Some((d, u)) = trimmed.split_once('/') {
        if u.contains('/') {
            return Err(
                "plan speeds must be DOWN or DOWN/UP in Mbps (e.g., 300 or 300/100)".to_string(),
            );
        }
        Ok((parse_one(d, "download")?, Some(parse_one(u, "upload")?)))
    } else {
        Ok((parse_one(trimmed, "download")?, None))
    }
}

/// Compute the ratio between the final 25% median throughput and the earlier 75% steady-state
/// median throughput. Values noticeably above 1.40 indicate TCP was still ramping up and had
/// not yet settled onto a saturated plateau.
pub fn compute_ramp_ratio(slices: &[(f64, f64)], warmup_secs: f64) -> Option<f64> {
    let vals: Vec<f64> = slices
        .iter()
        .filter(|&&(t, m)| t >= warmup_secs && m.is_finite() && m > 0.0)
        .map(|&(_, m)| m)
        .collect();
    if vals.len() < 8 {
        return None;
    }
    let split = (vals.len() * 3) / 4;
    if split == 0 || split >= vals.len() {
        return None;
    }
    let mut early = vals[..split].to_vec();
    let mut late = vals[split..].to_vec();
    early.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    late.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let early_med = median_sorted(&early);
    if early_med < 1.0 {
        return None;
    }
    let late_med = median_sorted(&late);
    Some(late_med / early_med)
}

/// Compute upload ramp ratio from server-confirmed ACK milestones by comparing the OLS rate
/// of the first 60% of the steady window to the final 40% (avoids local `SO_SNDBUF` noise).
fn compute_upload_ramp_ratio(events: &[(f64, u64)], warmup_secs: f64) -> Option<f64> {
    let steady: Vec<(f64, u64)> = events
        .iter()
        .copied()
        .filter(|&(t, b)| t.is_finite() && t >= warmup_secs && b > 0)
        .collect();
    if steady.len() < 8 {
        return None;
    }
    let t_first = steady.first()?.0;
    let t_last = steady.last()?.0;
    let span = t_last - t_first;
    if span < 3.0 {
        return None;
    }
    let mid_t = t_first + span * 0.6;
    let early: Vec<(f64, u64)> = steady.iter().copied().filter(|&(t, _)| t <= mid_t).collect();
    let late: Vec<(f64, u64)> = steady.iter().copied().filter(|&(t, _)| t >= mid_t).collect();
    let early_mbps = compute_upload_acked_mbps(&early, t_first)?;
    let late_mbps = compute_upload_acked_mbps(&late, mid_t)?;
    if early_mbps < 1.0 {
        return None;
    }
    Some(late_mbps / early_mbps)
}

/// Evaluate whether the download and upload phases sufficiently saturated the link to trust
/// the resulting bufferbloat grade (inspired by Waveform's >=75% saturation guard).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_saturation(
    down_mbps: f64,
    up_mbps: f64,
    plan_down_mbps: Option<f64>,
    plan_up_mbps: Option<f64>,
    down_steady_secs: f64,
    up_steady_secs: f64,
    down_ramp_ratio: Option<f64>,
    up_ramp_ratio: Option<f64>,
) -> SaturationReport {
    let round1 = |v: f64| (v * 10.0).round() / 10.0;
    let mut warnings = Vec::new();

    let down_pct_of_plan = plan_down_mbps.filter(|&p| p > 0.0).map(|plan| {
        let pct = (down_mbps / plan) * 100.0;
        if pct < 75.0 {
            warnings.push(format!(
                "Download reached {:.0}% of {:.0} Mbps plan (<75% — link may not be saturated; bufferbloat grade may be optimistic)",
                pct, plan
            ));
        }
        round1(pct)
    });

    let up_pct_of_plan = plan_up_mbps.filter(|&p| p > 0.0).map(|plan| {
        let pct = (up_mbps / plan) * 100.0;
        if pct < 75.0 {
            warnings.push(format!(
                "Upload reached {:.0}% of {:.0} Mbps plan (<75% — link may not be saturated; bufferbloat grade may be optimistic)",
                pct, plan
            ));
        }
        round1(pct)
    });

    if down_steady_secs < 2.5 {
        warnings.push(format!(
            "Download steady window was {:.1}s (<2.5s — increase --duration for higher bufferbloat confidence)",
            down_steady_secs
        ));
    }
    if up_steady_secs < 2.5 {
        warnings.push(format!(
            "Upload steady window was {:.1}s (<2.5s — increase --duration for higher bufferbloat confidence)",
            up_steady_secs
        ));
    }
    if down_ramp_ratio.is_some_and(|r| r > 1.40) {
        warnings.push(
            "Download throughput was still ramping late in the phase (TCP plateau not fully reached)"
                .to_string(),
        );
    }
    if up_ramp_ratio.is_some_and(|r| r > 1.40) {
        warnings.push(
            "Upload throughput was still ramping late in the phase (TCP plateau not fully reached)"
                .to_string(),
        );
    }

    SaturationReport {
        confident: warnings.is_empty(),
        down_pct_of_plan,
        up_pct_of_plan,
        down_steady_secs: round1(down_steady_secs),
        up_steady_secs: round1(up_steady_secs),
        warnings,
    }
}

/// Choose initial upload `(streams, chunk_bytes)` hinted safely by the just-completed
/// download phase. Slow/moderate links (`<500 Mbps`) stay at `2` streams / `128 KB` chunks;
/// multi-gigabit links start at `4` streams / `512 KB–1 MB` to avoid HTTP/1.1 per-chunk RTT
/// throttling during early ramp while remaining safe for asymmetric cable (`1000/20 Mbps`).
pub fn initial_upload_hint(down_mbps: f64, is_postman: bool) -> (usize, u64) {
    if is_postman {
        return (1, 65_536);
    }
    if down_mbps >= 2000.0 {
        (4, 1_000_000)
    } else if down_mbps >= 500.0 {
        (4, 512_000)
    } else {
        (2, 128_000)
    }
}

/// Choose adaptive HTTP POST chunk size (bytes) based on observed upload throughput
/// targeting ~0.4–0.8s per chunk per stream so parallel workers yield dense, evenly
/// interleaved server ACKs (`HTTP 200 OK`) without convoy waves or RTT stalls.
pub fn adaptive_upload_chunk_bytes(mbps: f64, is_postman: bool) -> u64 {
    if is_postman {
        return 65_536;
    }
    if mbps >= 3000.0 {
        24_000_000
    } else if mbps >= 1500.0 {
        16_000_000
    } else if mbps >= 600.0 {
        8_000_000
    } else if mbps >= 200.0 {
        4_000_000
    } else if mbps >= 60.0 {
        1_000_000
    } else if mbps >= 20.0 {
        512_000
    } else if mbps >= 5.0 {
        256_000
    } else {
        128_000
    }
}

/// Compute steady-state upload throughput (Mbps) via Ordinary Least Squares (OLS)
/// slope over server-confirmed (`HTTP 200 OK`) cumulative `(t_ack_secs, acked_bytes)`
/// arrivals at or after `warmup_secs`.
///
/// Using only server-acknowledged bytes cancels out local kernel `SO_SNDBUF` buffering
/// bias, and fitting an OLS slope across all steady ACKs suppresses chunk-boundary jitter.
pub fn compute_upload_acked_mbps(events: &[(f64, u64)], warmup_secs: f64) -> Option<f64> {
    let steady: Vec<(f64, f64)> = events
        .iter()
        .filter(|&&(t, b)| t.is_finite() && t >= warmup_secs && b > 0)
        .map(|&(t, b)| (t, b as f64))
        .collect();
    if steady.len() < 2 {
        return None;
    }
    let t_first = steady.first()?.0;
    let t_last = steady.last()?.0;
    let span = t_last - t_first;
    // Need >= 3 ACKs over >= 1.2s (or 2 ACKs spanning >= 1.8s on slow links) for a stable slope.
    let enough = (steady.len() >= 3 && span >= 1.2) || (steady.len() == 2 && span >= 1.8);
    if !enough {
        return None;
    }
    let n = steady.len() as f64;
    let mean_t = steady.iter().map(|(t, _)| *t).sum::<f64>() / n;
    let mean_b = steady.iter().map(|(_, b)| *b).sum::<f64>() / n;
    let mut num = 0.0;
    let mut den = 0.0;
    for &(t, b) in &steady {
        let dt = t - mean_t;
        num += dt * (b - mean_b);
        den += dt * dt;
    }
    if den <= 1e-9 || num <= 0.0 {
        return None;
    }
    let bytes_per_sec = num / den;
    Some((bytes_per_sec * 8.0) / 1_000_000.0)
}

/// Fill a buffer with deterministic pseudo-random incompressible bytes (xorshift64)
/// so plain-HTTP proxies or compressed VPN tunnels cannot inflate upload speeds.
pub fn generate_incompressible_buf(len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut i = 0;
    while i < len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let bytes = state.to_le_bytes();
        let take = (len - i).min(8);
        out[i..i + take].copy_from_slice(&bytes[..take]);
        i += take;
    }
    out
}

/// Parse Cloudflare `Server-Timing` header (e.g. `cfRequestDuration;dur=1.42`)
/// and return the edge processing time in milliseconds.
pub fn parse_server_timing_ms(header: &str) -> Option<f64> {
    for entry in header.split(',') {
        let mut parts = entry.split(';').map(str::trim);
        let Some(name) = parts.next() else {
            continue;
        };
        if !name.eq_ignore_ascii_case("cfRequestDuration") {
            continue;
        }
        for param in parts {
            let Some((k, v)) = param.split_once('=') else {
                continue;
            };
            if k.trim().eq_ignore_ascii_case("dur") {
                let cleaned = v.trim().trim_matches('"');
                if let Ok(ms) = cleaned.parse::<f64>() {
                    if ms.is_finite() && ms >= 0.0 {
                        return Some(ms);
                    }
                }
            }
        }
    }
    None
}

/// Combine ICMP packet loss with HTTP probe fallback.
/// If ICMP returns 100% loss while HTTP probes reached the host (`http_loss_pct < 100%`),
/// ICMP Echo is firewalled/blocked by policy, so fall back to HTTP probe loss.
pub fn resolve_packet_loss(icmp_loss: Option<f64>, http_loss_pct: f64) -> (f64, String) {
    match icmp_loss {
        Some(loss) if !(loss >= 99.9 && http_loss_pct < 100.0) => (loss, "icmp".to_string()),
        _ => (http_loss_pct, "http".to_string()),
    }
}

/// Combine UDP STUN, OS ICMP, and HTTP idle packet-loss probes in priority order:
/// `UDP STUN -> OS ICMP -> HTTP`.
/// Any wire-level probe reporting >=99.9% loss while HTTP probes reached the server
/// (`http_loss_pct < 100%`) is treated as firewalled/blocked and falls through cleanly.
pub fn resolve_idle_packet_loss(
    udp_loss: Option<f64>,
    icmp_loss: Option<f64>,
    http_loss_pct: f64,
) -> (f64, String) {
    if let Some(loss) = udp_loss {
        if !(loss >= 99.9 && http_loss_pct < 100.0) {
            return (loss, "udp".to_string());
        }
    }
    resolve_packet_loss(icmp_loss, http_loss_pct)
}

/// Compute sustained steady-state Mbps from 100ms `(elapsed_secs, mbps)` slices.
/// Excludes the initial `1.2s` TCP slow-start warmup when >= 5 steady-state slices
/// exist, then applies a 10% trimmed mean (dropping top/bottom 10%).
/// Falls back gracefully for short or ultra-slow runs while still excluding ramp-up.
#[allow(dead_code)]
pub fn compute_steady_state_mbps(
    slices: &[(f64, f64)],
    total_bytes: u64,
    total_secs: f64,
) -> f64 {
    compute_steady_state_mbps_with_warmup(slices, total_bytes, total_secs, 1.2)
}

pub fn compute_steady_state_mbps_with_warmup(
    slices: &[(f64, f64)],
    total_bytes: u64,
    total_secs: f64,
    warmup_secs: f64,
) -> f64 {
    if total_bytes == 0 || total_secs <= 0.0 {
        return 0.0;
    }
    let steady: Vec<f64> = slices
        .iter()
        .filter(|&&(t, m)| t >= warmup_secs && m.is_finite() && m >= 0.0)
        .map(|&(_, m)| m)
        .collect();
    let mut vals = if steady.len() >= 5 {
        steady
    } else {
        let all_valid: Vec<f64> = slices
            .iter()
            .filter(|&&(_, m)| m.is_finite() && m >= 0.0)
            .map(|&(_, m)| m)
            .collect();
        if all_valid.len() >= 6 {
            let skip = (all_valid.len() * 3) / 10;
            all_valid[skip..].to_vec()
        } else {
            return (total_bytes as f64 * 8.0) / (total_secs.max(0.001) * 1_000_000.0);
        }
    };
    vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let trim = vals.len() / 10;
    let slice = &vals[trim..vals.len() - trim];
    if slice.is_empty() {
        return (total_bytes as f64 * 8.0) / (total_secs.max(0.001) * 1_000_000.0);
    }
    slice.iter().sum::<f64>() / slice.len() as f64
}

/// Extract Cloudflare edge IATA code and display string from a `cf-ray` header.
pub fn parse_cf_ray_colo(header: &str) -> Option<(String, String)> {
    let suffix = header.trim().rsplit('-').next()?.trim();
    if suffix.len() == 3 && suffix.chars().all(|c| c.is_ascii_alphabetic()) {
        let code = suffix.to_uppercase();
        Some(parse_colo_info(Some(&serde_json::Value::String(code))))
    } else {
        None
    }
}

pub(crate) struct UploadStreamReader {
    total: u64,
    sent: u64,
    runner: SpeedTestRunner,
    shared_bytes: Arc<AtomicU64>,
    stop_flag: Arc<AtomicBool>,
    first_byte: Arc<AtomicBool>,
    fill_buf: Arc<Vec<u8>>,
}

impl UploadStreamReader {
    pub(crate) fn new(
        total: u64,
        runner: SpeedTestRunner,
        shared_bytes: Arc<AtomicU64>,
        stop_flag: Arc<AtomicBool>,
        first_byte: Arc<AtomicBool>,
        fill_buf: Arc<Vec<u8>>,
    ) -> Self {
        Self {
            total,
            sent: 0,
            runner,
            shared_bytes,
            stop_flag,
            first_byte,
            fill_buf,
        }
    }
}

impl Read for UploadStreamReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.runner.is_cancelled() || self.stop_flag.load(Ordering::Relaxed) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionAborted,
                "stopped",
            ));
        }
        let rem = self.total.saturating_sub(self.sent);
        if rem == 0 {
            return Ok(0);
        }
        let n = (buf.len() as u64)
            .min(rem)
            .min(self.fill_buf.len() as u64) as usize;
        buf[..n].copy_from_slice(&self.fill_buf[..n]);
        self.sent += n as u64;
        self.first_byte.store(true, Ordering::Relaxed);
        self.shared_bytes.fetch_add(n as u64, Ordering::Relaxed);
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
            let mut best_default: Option<(u32, String)> = None;
            let mut best_phys: Option<(u32, String)> = None;
            for line in content.lines().skip(1) {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() >= 4 && parts[1] == "00000000" {
                    if let Ok(flags) = u32::from_str_radix(parts[3], 16) {
                        if flags & 2 != 0 {
                            let cand = parts[0];
                            let metric = parts
                                .get(6)
                                .and_then(|m| m.parse::<u32>().ok())
                                .unwrap_or(u32::MAX);
                            if best_default.as_ref().is_none_or(|(m, _)| metric < *m) {
                                best_default = Some((metric, cand.to_string()));
                            }
                            if !is_vpn_iface(cand)
                                && best_phys.as_ref().is_none_or(|(m, _)| metric < *m)
                            {
                                best_phys = Some((metric, cand.to_string()));
                            }
                        }
                    }
                }
            }
            if let Some((_, iface)) = best_default {
                default_iface = iface;
            }
            if let Some((_, iface)) = best_phys {
                physical_fallback = iface;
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
            let linux_ipv4_ifaces = Command::new("ip")
                .args(["-4", "-o", "addr", "show"])
                .output()
                .ok()
                .map(|out| parse_linux_ip_addr_ipv4(&String::from_utf8_lossy(&out.stdout)))
                .unwrap_or_default();
            for net_if in names {
                if net_if == "lo" {
                    continue;
                }
                let state_path = format!("/sys/class/net/{net_if}/operstate");
                let state = std::fs::read_to_string(state_path)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_else(|_| "unknown".to_string());
                if is_vpn_iface(&net_if) {
                    if (state == "up" || state == "unknown") && linux_ipv4_ifaces.contains(&net_if)
                    {
                        active_tunnels.push(net_if);
                    }
                } else if physical_fallback.is_empty() && state == "up" {
                    physical_fallback = net_if;
                }
            }
        }
    } else if cfg!(target_os = "macos") {
        if let Ok(out) = Command::new("route")
            .args(["-n", "get", "1.1.1.1"])
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                if let Some(rest) = line.trim().strip_prefix("interface:") {
                    default_iface = rest.trim().to_string();
                    break;
                }
            }
        }
        if let Ok(out) = Command::new("ifconfig").output() {
            let text = String::from_utf8_lossy(&out.stdout);
            let mut cur_if = String::new();
            for line in text.lines() {
                if !line.is_empty() && !line.starts_with(char::is_whitespace) {
                    if let Some((name, _)) = line.split_once(':') {
                        cur_if = name.to_string();
                    }
                } else if !cur_if.is_empty() {
                    if let Some(ip) = extract_ifconfig_inet_ipv4(line) {
                        if is_routable_tunnel_ipv4(&ip) {
                            if is_vpn_iface(&cur_if) {
                                if !active_tunnels.contains(&cur_if) {
                                    active_tunnels.push(cur_if.clone());
                                }
                            } else if physical_fallback.is_empty() && cur_if.starts_with("en") {
                                physical_fallback = cur_if.clone();
                            }
                        }
                    }
                }
            }
        }
    } else if cfg!(target_os = "windows") {
        if let Ok(out) = Command::new("netsh")
            .args(["interface", "show", "interface"])
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            let (win_iface, win_vpn) = parse_windows_netsh_interfaces(&text);
            if !win_iface.is_empty() {
                physical_fallback = win_iface.clone();
                default_iface = win_iface;
            }
            if let Some(vpn) = win_vpn {
                let has_ipv4 = Command::new("netsh")
                    .args(["interface", "ipv4", "show", "addresses"])
                    .output()
                    .ok()
                    .map(|addr_out| {
                        parse_windows_netsh_ipv4_ifaces(&String::from_utf8_lossy(&addr_out.stdout))
                    })
                    .is_some_and(|set| set.iter().any(|name| name.eq_ignore_ascii_case(&vpn)));
                if has_ipv4 {
                    active_tunnels.push(vpn);
                }
            }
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

    let (iface_summary, iface_type) = if cfg!(target_os = "windows") && !phys_iface.is_empty() {
        classify_windows_iface(&phys_iface)
    } else if !phys_iface.is_empty() {
        classify_physical_iface(&phys_iface)
    } else if !vpn_name.is_empty() {
        ("Tunnel Route".to_string(), "Tunnel".to_string())
    } else {
        ("Default Route".to_string(), "Network".to_string())
    };

    (iface_summary, iface_type, vpn_name, lan_ip)
}

/// True when `raw` is a valid IPv4 address that is not loopback (`127.0.0.0/8`),
/// link-local / APIPA (`169.254.0.0/16`), or unspecified (`0.0.0.0`).
pub(crate) fn is_routable_tunnel_ipv4(raw: &str) -> bool {
    let Ok(ip) = raw.trim().parse::<std::net::Ipv4Addr>() else {
        return false;
    };
    !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified()
}

/// Parse interface names that have a routable IPv4 address from `ip -4 -o addr show`.
pub(crate) fn parse_linux_ip_addr_ipv4(output: &str) -> std::collections::HashSet<String> {
    let mut active = std::collections::HashSet::new();
    for line in output.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 4 || parts[2] != "inet" {
            continue;
        }
        let iface = parts[1].split('@').next().unwrap_or(parts[1]);
        let ip = parts[3].split('/').next().unwrap_or(parts[3]);
        if is_routable_tunnel_ipv4(ip) {
            active.insert(iface.to_string());
        }
    }
    active
}

/// Extract the IPv4 address from a macOS `ifconfig` `inet ...` line.
pub(crate) fn extract_ifconfig_inet_ipv4(line: &str) -> Option<String> {
    let trimmed = line.trim();
    let rest = trimmed.strip_prefix("inet ")?;
    let ip = rest.split_whitespace().next()?;
    if ip.parse::<std::net::Ipv4Addr>().is_ok() {
        Some(ip.to_string())
    } else {
        None
    }
}

/// Parse interface names that have a routable IPv4 address from
/// `netsh interface ipv4 show addresses` output on Windows (English and localized).
pub(crate) fn parse_windows_netsh_ipv4_ifaces(output: &str) -> std::collections::HashSet<String> {
    let mut active = std::collections::HashSet::new();
    let mut cur_iface: Option<String> = None;

    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !line.starts_with(char::is_whitespace) {
            cur_iface = trimmed
                .find('"')
                .and_then(|start| {
                    let rest = &trimmed[start + 1..];
                    rest.find('"').map(|end| rest[..end].to_string())
                })
                .filter(|name| !name.is_empty());
            continue;
        }
        let Some(ref iface) = cur_iface else {
            continue;
        };
        let Some((key, val)) = trimmed.split_once(':') else {
            continue;
        };
        let low_key = key.to_lowercase();
        let is_ip_field = low_key.contains("ip")
            && !low_key.contains("subnet")
            && !low_key.contains("prefix")
            && !low_key.contains("mask")
            && !low_key.contains("gateway")
            && !low_key.contains("dns")
            && !low_key.contains("wins");
        if !is_ip_field {
            continue;
        }
        let val_trimmed = val.trim();
        if val_trimmed.contains('/') {
            continue;
        }
        let ip = val_trimmed.split_whitespace().next().unwrap_or("");
        if is_routable_tunnel_ipv4(ip) {
            active.insert(iface.clone());
        }
    }
    active
}

fn is_windows_vpn_name(name: &str) -> bool {
    let low = name.to_lowercase();
    [
        "wireguard",
        "wintun",
        "tap",
        "tun",
        "tailscale",
        "vpn",
        "proton",
        "nord",
        "mullvad",
        "zerotier",
        "warp",
        "cloudflare",
        "openvpn",
    ]
    .iter()
    .any(|k| low.contains(k))
}

/// Parse connected physical adapter and optional active VPN adapter from
/// `netsh interface show interface` output on Windows.
pub fn parse_windows_netsh_interfaces(output: &str) -> (String, Option<String>) {
    let mut wifi = String::new();
    let mut eth = String::new();
    let mut other = String::new();
    let mut vpn: Option<String> = None;

    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("Admin State")
            || trimmed.starts_with("---")
        {
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        if cols.len() < 4 {
            continue;
        }
        let state = cols[1].to_lowercase();
        if state != "connected" {
            continue;
        }
        // Interface name can contain spaces (e.g., "Wi-Fi", "Ethernet 2", "Local Area Connection").
        let name = cols[3..].join(" ");
        if is_windows_vpn_name(&name) {
            if vpn.is_none() {
                vpn = Some(name);
            }
            continue;
        }
        let low = name.to_lowercase();
        if (low.contains("wi-fi") || low.contains("wifi") || low.contains("wireless"))
            && wifi.is_empty()
        {
            wifi = name;
        } else if (low.contains("ethernet") || low.contains("lan")) && eth.is_empty() {
            eth = name;
        } else if other.is_empty() {
            other = name;
        }
    }

    let phys = if !eth.is_empty() {
        eth
    } else if !wifi.is_empty() {
        wifi
    } else {
        other
    };
    (phys, vpn)
}

/// Classify a Windows network adapter name into `(display_summary, media_type)`.
pub fn classify_windows_iface(name: &str) -> (String, String) {
    let low = name.to_lowercase();
    if low.contains("wi-fi") || low.contains("wifi") || low.contains("wireless") {
        (format!("Wi-Fi ({name})"), "Wi-Fi".to_string())
    } else if low.contains("ethernet") || low.contains("lan") {
        (format!("Ethernet ({name})"), "Ethernet".to_string())
    } else if low.contains("cellular") || low.contains("mobile") || low.contains("lte") {
        (format!("Cellular ({name})"), "Cellular".to_string())
    } else {
        (name.to_string(), "Network".to_string())
    }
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
    let median = median_sorted(&sorted);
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
    if authority.contains('@') {
        return None;
    }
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
        || host.len() > 253
        || host.starts_with('-')
        || host.ends_with('-')
        || !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == ':')
    {
        return None;
    }
    Some(host.to_string())
}

/// Parse packet loss percentage from standard macOS, Linux, FreeBSD, or Windows `ping` output
/// (including non-English Windows locales such as German, French, Spanish, Japanese, Chinese).
pub fn parse_icmp_packet_loss(output: &str) -> Option<f64> {
    for line in output.lines() {
        let low = line.to_lowercase();
        // Unix (macOS / Linux / FreeBSD, run under LC_ALL=C): "... 10.0% packet loss"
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
        // Windows (all locales):
        //   EN: "Packets: Sent = 10, Received = 9, Lost = 1 (10% loss),"
        //   DE: "Pakete: Gesendet = 10, Empfangen = 9, Verloren = 1 (10% Verlust),"
        //   FR: "Paquets : envoyés = 10, reçus = 9, perdus = 1 (perte 10%),"
        //   JA: "パケット数: 送信 = 10、受信 = 9、損失 = 1 (10% の損失)、"
        //   ZH: "数据包: 已发送 = 10，已接收 = 9，丢失 = 1 (10% 丢失)，"
        if line.matches('=').count() >= 3 {
            if let Some(open) = line.rfind('(') {
                if let Some(close_rel) = line[open + 1..].find(')') {
                    let inside = &line[open + 1..open + 1 + close_rel];
                    if let Some(pct_idx) = inside.find('%') {
                        let before = inside[..pct_idx].trim_end();
                        let num_start = before
                            .char_indices()
                            .rev()
                            .find(|&(_, c)| !(c.is_ascii_digit() || c == '.'))
                            .map(|(i, c)| i + c.len_utf8())
                            .unwrap_or(0);
                        if let Ok(val) = before[num_start..].parse::<f64>() {
                            if val.is_finite() && (0.0..=100.0).contains(&val) {
                                return Some(val);
                            }
                        }
                    }
                }
            }
        }
        // English Windows fallback if only a partial snippet is passed without `Sent = ...`
        if let Some(idx) = low.find("% loss)") {
            let prefix = &low[..idx];
            let token = prefix
                .split(|c: char| c.is_whitespace() || c == '(')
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

fn run_command_cancellable(
    cmd: &mut Command,
    cancel: &AtomicBool,
    stop: Option<&AtomicBool>,
) -> Option<(String, String)> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    loop {
        if cancel.load(Ordering::Relaxed)
            || stop.is_some_and(|s| s.load(Ordering::Relaxed))
        {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        match child.try_wait() {
            Ok(Some(_)) => {
                let out = child.wait_with_output().ok()?;
                return Some((
                    String::from_utf8_lossy(&out.stdout).into_owned(),
                    String::from_utf8_lossy(&out.stderr).into_owned(),
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn is_safe_ping_target(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && !host.starts_with('-')
        && !host.starts_with('/')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == ':' || c == '%')
}

#[cfg(not(target_os = "windows"))]
fn run_unix_icmp_ping(host: &str, count: u32, interval: &str, cancel: &AtomicBool) -> Option<f64> {
    let count_str = count.to_string();
    let wait_val = if cfg!(target_os = "macos") || cfg!(target_os = "freebsd") {
        "1000"
    } else {
        "1"
    };
    let mut cmd = Command::new("ping");
    cmd.env("LC_ALL", "C")
        .args(["-n", "-c", &count_str, "-i", interval, "-W", wait_val, "--", host]);
    let (stdout, stderr) = run_command_cancellable(&mut cmd, cancel, None)?;
    parse_icmp_packet_loss(&stdout).or_else(|| parse_icmp_packet_loss(&stderr))
}

fn next_stun_salt() -> u32 {
    let seq = STUN_SALT_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0xA5A5_5A5A);
    (nanos ^ seq.wrapping_mul(0x9E37_79B9)).max(1)
}

fn build_stun_binding_request(salt: u32, seq: u32) -> [u8; 20] {
    let mut pkt = [0u8; 20];
    pkt[0] = 0x00;
    pkt[1] = 0x01; // Binding Request
    pkt[2] = 0x00;
    pkt[3] = 0x00; // Message Length = 0
    pkt[4..8].copy_from_slice(&STUN_MAGIC_COOKIE);
    pkt[8..12].copy_from_slice(b"BLIP");
    pkt[12..16].copy_from_slice(&salt.to_be_bytes());
    pkt[16..20].copy_from_slice(&seq.to_be_bytes());
    pkt
}

fn parse_stun_binding_response(buf: &[u8], expected_salt: u32) -> Option<u32> {
    if buf.len() < 20 {
        return None;
    }
    // 0x0101 = Binding Success Response, magic cookie = 0x2112A442, marker = "BLIP"
    if buf[0] != 0x01
        || buf[1] != 0x01
        || buf[4..8] != STUN_MAGIC_COOKIE
        || buf[8..12] != *b"BLIP"
    {
        return None;
    }
    let salt = u32::from_be_bytes([buf[12], buf[13], buf[14], buf[15]]);
    if salt != expected_salt {
        return None;
    }
    Some(u32::from_be_bytes([buf[16], buf[17], buf[18], buf[19]]))
}

fn resolve_udp_addr(host_port: &str) -> Option<SocketAddr> {
    let addrs: Vec<SocketAddr> = host_port.to_socket_addrs().ok()?.collect();
    if let Some(v4) = addrs.iter().find(|a| matches!(a.ip(), IpAddr::V4(_))) {
        return Some(*v4);
    }
    addrs.into_iter().next()
}

fn bind_connected_udp(addr: SocketAddr) -> Option<UdpSocket> {
    let bind_addr = match addr {
        SocketAddr::V4(_) => "0.0.0.0:0",
        SocketAddr::V6(_) => "[::]:0",
    };
    let sock = UdpSocket::bind(bind_addr).ok()?;
    sock.connect(addr).ok()?;
    sock.set_nonblocking(true).ok()?;
    Some(sock)
}

/// Send `count` paced RFC 5389 UDP STUN Binding Requests to `addr` at `interval_ms` spacing
/// and return `(loss_pct, sent, received)`. Zero external dependencies, cross-platform.
pub fn measure_udp_stun_loss_addr(
    addr: SocketAddr,
    count: usize,
    interval_ms: u64,
    cancel: &AtomicBool,
    stop: Option<&AtomicBool>,
) -> Option<(f64, usize, usize)> {
    if count == 0 {
        return None;
    }
    let sock = bind_connected_udp(addr)?;
    let salt = next_stun_salt();
    let mut acked = vec![false; count];
    let mut sent: usize = 0;
    let mut received: usize = 0;
    let mut rbuf = [0u8; 512];
    let cadence = Duration::from_millis(interval_ms.max(1));
    let start = Instant::now();

    let drain_replies = |sock: &UdpSocket,
                         acked: &mut [bool],
                         received: &mut usize,
                         rbuf: &mut [u8]| {
        loop {
            match sock.recv(rbuf) {
                Ok(n) => {
                    if let Some(seq) = parse_stun_binding_response(&rbuf[..n], salt) {
                        let idx = seq as usize;
                        if idx < acked.len() && !acked[idx] {
                            acked[idx] = true;
                            *received += 1;
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
    };

    for seq in 0..count {
        if cancel.load(Ordering::Relaxed)
            || stop.is_some_and(|s| s.load(Ordering::Relaxed))
        {
            break;
        }
        let pkt = build_stun_binding_request(salt, seq as u32);
        if sock.send(&pkt).is_ok() {
            sent += 1;
        }
        drain_replies(&sock, &mut acked, &mut received, &mut rbuf);

        if seq + 1 < count {
            let next_target = start + cadence * (seq as u32 + 1);
            loop {
                if cancel.load(Ordering::Relaxed)
                    || stop.is_some_and(|s| s.load(Ordering::Relaxed))
                {
                    break;
                }
                drain_replies(&sock, &mut acked, &mut received, &mut rbuf);
                let now = Instant::now();
                if now >= next_target {
                    break;
                }
                let wait = next_target.duration_since(now).min(Duration::from_millis(10));
                std::thread::sleep(wait);
            }
        }
    }

    // Drain in-flight replies for up to 1000ms (exiting immediately once all replies arrive).
    let drain_deadline = Instant::now() + Duration::from_millis(1000);
    while received < sent && Instant::now() < drain_deadline && !cancel.load(Ordering::Relaxed) {
        drain_replies(&sock, &mut acked, &mut received, &mut rbuf);
        if received >= sent {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    if cancel.load(Ordering::Relaxed) || sent == 0 {
        return None;
    }
    let loss_pct = ((sent.saturating_sub(received)) as f64 / sent as f64) * 100.0;
    Some((loss_pct, sent, received))
}

/// Resolve `host_port` (e.g. `"stun.cloudflare.com:3478"`) and measure UDP STUN packet loss.
pub fn measure_udp_stun_loss(
    host_port: &str,
    count: usize,
    interval_ms: u64,
    cancel: &AtomicBool,
) -> Option<f64> {
    let addr = resolve_udp_addr(host_port)?;
    measure_udp_stun_loss_addr(addr, count, interval_ms, cancel, None).map(|(loss, _, _)| loss)
}

/// Lightweight background UDP STUN prober measuring loaded packet loss during an active
/// Download or Upload phase, synchronized to `phase_t0` and `warmup_ms`.
struct LoadedLossProbe {
    stop_flag: Arc<AtomicBool>,
    done_flag: Arc<AtomicBool>,
    sent_times: Arc<Mutex<Vec<Instant>>>,
    acked_flags: Arc<Mutex<Vec<bool>>>,
    phase_t0_slot: Arc<Mutex<Option<Instant>>>,
    fallback_t0: Instant,
    warmup_ms: Arc<AtomicU64>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl LoadedLossProbe {
    fn start(
        host_port: &str,
        interval_ms: u64,
        cancel: Arc<AtomicBool>,
        phase_t0_slot: Arc<Mutex<Option<Instant>>>,
        warmup_ms: Arc<AtomicU64>,
    ) -> Self {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let done_flag = Arc::new(AtomicBool::new(false));
        let sent_times = Arc::new(Mutex::new(Vec::with_capacity(512)));
        let acked_flags = Arc::new(Mutex::new(Vec::with_capacity(512)));
        let fallback_t0 = Instant::now();

        let stop_bg = stop_flag.clone();
        let done_bg = done_flag.clone();
        let sent_bg = sent_times.clone();
        let acked_bg = acked_flags.clone();
        let target = host_port.to_string();
        let cadence = Duration::from_millis(interval_ms.max(10));

        let handle = std::thread::spawn(move || {
            if let Some(addr) = resolve_udp_addr(&target) {
                if let Some(sock) = bind_connected_udp(addr) {
                    let salt = next_stun_salt();
                    let mut rbuf = [0u8; 512];
                    let mut next_tick = Instant::now();
                    let mut seq: u32 = 0;

                    let drain = |sock: &UdpSocket, acked_bg: &Arc<Mutex<Vec<bool>>>, rbuf: &mut [u8]| {
                        loop {
                            match sock.recv(rbuf) {
                                Ok(n) => {
                                    if let Some(s) = parse_stun_binding_response(&rbuf[..n], salt) {
                                        let mut guard = acked_bg.lock().unwrap();
                                        if let Some(slot) = guard.get_mut(s as usize) {
                                            *slot = true;
                                        }
                                    }
                                }
                                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                                Err(_) => break,
                            }
                        }
                    };

                    while !stop_bg.load(Ordering::Relaxed) && !cancel.load(Ordering::Relaxed) {
                        let now = Instant::now();
                        if now >= next_tick {
                            let pkt = build_stun_binding_request(salt, seq);
                            if sock.send(&pkt).is_ok() {
                                sent_bg.lock().unwrap().push(now);
                                acked_bg.lock().unwrap().push(false);
                                seq = seq.wrapping_add(1);
                            }
                            next_tick += cadence;
                            if next_tick < now {
                                next_tick = now + cadence;
                            }
                        }
                        drain(&sock, &acked_bg, &mut rbuf);
                        let sleep_dur = next_tick
                            .saturating_duration_since(Instant::now())
                            .min(Duration::from_millis(10));
                        if !sleep_dur.is_zero() {
                            std::thread::sleep(sleep_dur);
                        }
                    }

                    // Drain replies for in-flight packets sent near the end of the phase.
                    let deadline = Instant::now() + Duration::from_millis(500);
                    while Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
                        drain(&sock, &acked_bg, &mut rbuf);
                        let all_acked = acked_bg.lock().unwrap().iter().all(|&a| a);
                        if all_acked {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
            }
            done_bg.store(true, Ordering::Relaxed);
        });

        Self {
            stop_flag,
            done_flag,
            sent_times,
            acked_flags,
            phase_t0_slot,
            fallback_t0,
            warmup_ms,
            handle: Some(handle),
        }
    }

    fn signal_stop(&self) {
        self.stop_flag.store(true, Ordering::Relaxed);
    }

    fn stop_and_loss(mut self) -> Option<f64> {
        self.stop_flag.store(true, Ordering::Relaxed);
        let deadline = Instant::now() + Duration::from_millis(550);
        while !self.done_flag.load(Ordering::Relaxed) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        if let Some(h) = self.handle.take() {
            if h.is_finished() {
                let _ = h.join();
            }
        }
        let drain_end = Instant::now();
        // Only score packets that had >= 1000ms to complete a round-trip before drain ended,
        // so packets still in flight under severe (500-900ms) bufferbloat aren't miscounted as lost.
        let safe_cutoff = drain_end.checked_sub(Duration::from_millis(1000));

        let base_t0 = self.phase_t0_slot.lock().unwrap().unwrap_or(self.fallback_t0);
        let warmup_secs = self.warmup_ms.load(Ordering::Relaxed) as f64 / 1000.0;
        let times = self.sent_times.lock().unwrap();
        let acked = self.acked_flags.lock().unwrap();
        let n = times.len().min(acked.len());
        if n == 0 {
            return None;
        }

        let mut steady_sent = 0usize;
        let mut steady_recv = 0usize;
        let mut phase_sent = 0usize;
        let mut phase_recv = 0usize;

        for i in 0..n {
            if let Some(cutoff) = safe_cutoff {
                if times[i] > cutoff {
                    continue;
                }
            }
            if times[i] >= base_t0 {
                phase_sent += 1;
                if acked[i] {
                    phase_recv += 1;
                }
                if times[i].duration_since(base_t0).as_secs_f64() >= warmup_secs {
                    steady_sent += 1;
                    if acked[i] {
                        steady_recv += 1;
                    }
                }
            }
        }

        let (sent, recv) = if steady_sent >= 10 {
            (steady_sent, steady_recv)
        } else if phase_sent >= 10 {
            (phase_sent, phase_recv)
        } else {
            return None;
        };
        Some(((sent - recv) as f64 / sent as f64) * 100.0)
    }
}

#[cfg(target_os = "windows")]
mod win_icmp {
    use std::ffi::c_void;
    use std::net::{IpAddr, ToSocketAddrs};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    const INVALID_HANDLE_VALUE: *mut c_void = !0usize as *mut c_void;

    #[link(name = "iphlpapi")]
    extern "system" {
        fn IcmpCreateFile() -> *mut c_void;
        fn IcmpCloseHandle(icmp_handle: *mut c_void) -> i32;
        fn IcmpSendEcho(
            icmp_handle: *mut c_void,
            destination_address: u32,
            request_data: *const c_void,
            request_size: u16,
            request_options: *const c_void,
            reply_buffer: *mut c_void,
            reply_size: u32,
            timeout: u32,
        ) -> u32;
    }

    /// Native Windows ICMP Echo prober using Win32 `IcmpSendEcho` (zero privileges,
    /// zero dependencies, ~20 pps for 1-2% packet-loss precision instead of `ping.exe`'s 1 pps).
    pub fn measure_loss(host: &str, count: u32, cancel: &AtomicBool) -> Option<f64> {
        let ipv4 = (host, 0u16)
            .to_socket_addrs()
            .ok()?
            .find_map(|sa| match sa.ip() {
                IpAddr::V4(v4) => Some(v4),
                IpAddr::V6(_) => None,
            })?;
        let dest_addr = u32::from_ne_bytes(ipv4.octets());
        // SAFETY: `IcmpCreateFile` takes no parameters and returns INVALID_HANDLE_VALUE on error.
        let handle = unsafe { IcmpCreateFile() };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return None;
        }

        let payload = [b'b'; 32];
        // Holds ICMP_ECHO_REPLY (28/40B) + payload (32B) + ICMP error (8B) with generous headroom.
        let mut reply_buf = [0u8; 256];
        let mut sent: u32 = 0;
        let mut received: u32 = 0;

        for i in 0..count {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let t0 = Instant::now();
            // SAFETY: `handle` is valid; `payload` and `reply_buf` are valid buffers with exact lengths.
            let replies = unsafe {
                IcmpSendEcho(
                    handle,
                    dest_addr,
                    payload.as_ptr() as *const c_void,
                    payload.len() as u16,
                    std::ptr::null(),
                    reply_buf.as_mut_ptr() as *mut c_void,
                    reply_buf.len() as u32,
                    1000,
                )
            };
            sent += 1;
            if replies > 0 {
                // `Status` sits at byte offset 4 in both 32-bit and 64-bit ICMP_ECHO_REPLY (0 = IP_SUCCESS).
                let status = u32::from_ne_bytes([
                    reply_buf[4],
                    reply_buf[5],
                    reply_buf[6],
                    reply_buf[7],
                ]);
                if status == 0 {
                    received += 1;
                }
            }
            if i + 1 < count {
                let elapsed = t0.elapsed().as_millis() as u64;
                let rem = 50u64.saturating_sub(elapsed);
                if rem > 0 && !cancel.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(rem));
                }
            }
        }

        // SAFETY: `handle` was created by `IcmpCreateFile` and is closed once here.
        unsafe {
            IcmpCloseHandle(handle);
        }

        if cancel.load(Ordering::Relaxed) || sent == 0 {
            return None;
        }
        Some(((sent - received) as f64 / sent as f64) * 100.0)
    }
}

fn measure_icmp_loss(host: &str, count: u32, cancel: &AtomicBool) -> Option<f64> {
    if !is_safe_ping_target(host) {
        return None;
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(loss) = win_icmp::measure_loss(host, count, cancel) {
            return Some(loss);
        }
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        // Fallback to `ping.exe` (e.g., IPv6-only target); cap count since Windows ping is 1 pps.
        let fallback_count = if count >= 100 { 15 } else { 8 };
        let count_str = fallback_count.to_string();
        let mut cmd = Command::new("ping");
        cmd.args(["-n", &count_str, "-w", "1000", host]);
        let (stdout, stderr) = run_command_cancellable(&mut cmd, cancel, None)?;
        parse_icmp_packet_loss(&stdout).or_else(|| parse_icmp_packet_loss(&stderr))
    }
    #[cfg(not(target_os = "windows"))]
    {
        // Prefer 0.1s interval on Unix for 1-2% loss resolution (50/100 probes); automatically
        // fall back to 0.2s on older Linux iputils installations that disallow < 0.2s for non-root.
        if let Some(loss) = run_unix_icmp_ping(host, count, "0.1", cancel) {
            return Some(loss);
        }
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let fallback_count = (count / 2).clamp(20, 40);
        run_unix_icmp_ping(host, fallback_count, "0.2", cancel)
    }
}

/// Fixed-cadence overlapped loaded-latency prober.
///
/// Uses a pool of 6 pre-warmed keep-alive HTTP workers dispatched on a strict wall-clock
/// cadence (`interval_ms`). Unlike a single sequential loop, probes continue launching on
/// schedule even while an earlier probe is stalled inside a heavy bufferbloat spike —
/// eliminating length-biased under-sampling of spikes — and results are ordered by launch
/// timestamp against the transfer phase's synchronized `phase_t0` and `warmup_ms`.
struct LoadedLatencyProbe {
    stop_flag: Arc<AtomicBool>,
    active_threads: Arc<AtomicUsize>,
    samples: Arc<Mutex<Vec<(Instant, f64)>>>,
    timeout_count: Arc<AtomicUsize>,
    phase_t0_slot: Arc<Mutex<Option<Instant>>>,
    fallback_t0: Instant,
    warmup_ms: Arc<AtomicU64>,
    handles: Vec<std::thread::JoinHandle<()>>,
}

impl LoadedLatencyProbe {
    fn start(
        server: &ServerSpec,
        runner: SpeedTestRunner,
        is_download: bool,
        interval_ms: u64,
        phase_t0_slot: Arc<Mutex<Option<Instant>>>,
        warmup_ms: Arc<AtomicU64>,
    ) -> Self {
        const PROBE_WORKERS: usize = 6;

        let stop_flag = Arc::new(AtomicBool::new(false));
        let active_threads = Arc::new(AtomicUsize::new(0));
        let samples = Arc::new(Mutex::new(Vec::new()));
        let timeout_count = Arc::new(AtomicUsize::new(0));
        let fallback_t0 = Instant::now();

        // Zero-capacity rendezvous channel: `try_send` delivers a tick immediately ONLY when an
        // idle worker is waiting, so ticks never queue up during spikes to fire later in calm lulls.
        let (tx, rx) = mpsc::sync_channel::<Instant>(0);
        let shared_rx = Arc::new(Mutex::new(rx));
        let mut handles = Vec::with_capacity(PROBE_WORKERS + 1);

        // Spawn fixed-cadence pool of pre-warmed keep-alive probe workers.
        for _ in 0..PROBE_WORKERS {
            let stop_bg = stop_flag.clone();
            let active_bg = active_threads.clone();
            let samples_bg = samples.clone();
            let timeouts_bg = timeout_count.clone();
            let t0_slot_bg = phase_t0_slot.clone();
            let warmup_bg = warmup_ms.clone();
            let rx_bg = shared_rx.clone();
            let runner_bg = runner.clone();
            let ping_url = server.ping_url.clone();
            let provider = server.provider;

            active_bg.fetch_add(1, Ordering::Relaxed);
            handles.push(std::thread::spawn(move || {
                // 5s timeout captures severe Grade-F spikes (2-4.5s) instead of silently dropping them.
                let ag = SpeedTestRunner::build_agent(5);
                let call_probe = |use_head: bool| -> Result<ureq::Response, Box<ureq::Error>> {
                    match provider {
                        ProviderKind::Cloudflare => {
                            SpeedTestRunner::apply_browser_headers(ag.get(&ping_url)).call()
                        }
                        ProviderKind::LibreSpeed => ag
                            .get(&ping_url)
                            .set("User-Agent", USER_AGENT_BROWSER)
                            .call(),
                        ProviderKind::StaticHttp if use_head => ag
                            .head(&ping_url)
                            .set("User-Agent", &format!("blip/{VERSION}"))
                            .call(),
                        ProviderKind::StaticHttp => ag
                            .get(&ping_url)
                            .set("User-Agent", &format!("blip/{VERSION}"))
                            .set("Range", "bytes=0-0")
                            .call(),
                    }
                    .map_err(Box::new)
                };
                let mut static_use_head = false;
                let warmed = match call_probe(false) {
                    Ok(resp) => {
                        let _ =
                            std::io::copy(&mut resp.into_reader().take(4096), &mut std::io::sink());
                        true
                    }
                    Err(e)
                        if provider == ProviderKind::StaticHttp
                            && matches!(*e, ureq::Error::Status(405 | 416 | 501, _)) =>
                    {
                        static_use_head = true;
                        match call_probe(true) {
                            Ok(resp) => {
                                let _ = std::io::copy(
                                    &mut resp.into_reader().take(4096),
                                    &mut std::io::sink(),
                                );
                                true
                            }
                            Err(_) => false,
                        }
                    }
                    Err(_) => false,
                };

                loop {
                    let launch_inst = {
                        let guard = rx_bg.lock().unwrap();
                        match guard.recv() {
                            Ok(ts) => ts,
                            Err(_) => break,
                        }
                    };
                    if stop_bg.load(Ordering::Relaxed) || runner_bg.is_cancelled() {
                        break;
                    }
                    let t0 = Instant::now();
                    let sample_ms = match call_probe(static_use_head) {
                        Ok(resp) => {
                            let server_ms = resp
                                .header("server-timing")
                                .and_then(parse_server_timing_ms);
                            let _ = std::io::copy(
                                &mut resp.into_reader().take(4096),
                                &mut std::io::sink(),
                            );
                            let raw_ms = t0.elapsed().as_secs_f64() * 1000.0;
                            let ms = match server_ms {
                                Some(srv) if srv >= 0.0 && srv < raw_ms => (raw_ms - srv).max(0.1),
                                _ => raw_ms,
                            };
                            Some(ms)
                        }
                        Err(_) => {
                            let probe_dur = t0.elapsed();
                            if warmed
                                && probe_dur >= Duration::from_millis(4500)
                                && !stop_bg.load(Ordering::Relaxed)
                                && !runner_bg.is_cancelled()
                            {
                                timeouts_bg.fetch_add(1, Ordering::Relaxed);
                                Some(probe_dur.as_secs_f64() * 1000.0)
                            } else {
                                None
                            }
                        }
                    };

                    if let Some(ms) = sample_ms {
                        let base_t0 = t0_slot_bg.lock().unwrap().unwrap_or(fallback_t0);
                        let warmup_secs = warmup_bg.load(Ordering::Relaxed) as f64 / 1000.0;
                        let med = {
                            let mut guard = samples_bg.lock().unwrap();
                            guard.push((launch_inst, ms));
                            let mut rel: Vec<(f64, f64)> = guard
                                .iter()
                                .filter(|&&(inst, _)| inst >= base_t0)
                                .map(|&(inst, v)| (inst.duration_since(base_t0).as_secs_f64(), v))
                                .collect();
                            rel.sort_by(|a, b| {
                                a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal)
                            });
                            compute_loaded_stats(&rel, warmup_secs)
                                .map(|s| s.median_ms)
                                .unwrap_or(ms)
                        };
                        let mut st = runner_bg.state.lock().unwrap();
                        if is_download {
                            st.down_latency_val = format!("{med:.1}");
                        } else {
                            st.up_latency_val = format!("{med:.1}");
                        }
                    }
                }
                active_bg.fetch_sub(1, Ordering::Relaxed);
            }));
        }

        // Fixed-cadence ticker thread dispatches a probe launch strictly every `interval_ms`.
        let stop_tick = stop_flag.clone();
        let active_tick = active_threads.clone();
        let runner_tick = runner;
        let cadence = Duration::from_millis(interval_ms.max(50));
        active_tick.fetch_add(1, Ordering::Relaxed);
        handles.push(std::thread::spawn(move || {
            let mut next_tick = Instant::now();
            while !stop_tick.load(Ordering::Relaxed) && !runner_tick.is_cancelled() {
                let now = Instant::now();
                if now >= next_tick {
                    if let Err(mpsc::TrySendError::Disconnected(_)) = tx.try_send(now) {
                        break;
                    }
                    next_tick += cadence;
                    if next_tick < now {
                        next_tick = now + cadence;
                    }
                } else {
                    let wait = next_tick.duration_since(now).min(Duration::from_millis(20));
                    std::thread::sleep(wait);
                }
            }
            drop(tx);
            active_tick.fetch_sub(1, Ordering::Relaxed);
        }));

        Self {
            stop_flag,
            active_threads,
            samples,
            timeout_count,
            phase_t0_slot,
            fallback_t0,
            warmup_ms,
            handles,
        }
    }

    fn signal_stop(&self) {
        self.stop_flag.store(true, Ordering::Relaxed);
    }

    fn stop_and_stats(mut self) -> Option<LoadedLatencyStats> {
        self.stop_flag.store(true, Ordering::Relaxed);
        let handles = std::mem::take(&mut self.handles);
        join_with_grace(&self.active_threads, handles, 350);

        let base_t0 = self.phase_t0_slot.lock().unwrap().unwrap_or(self.fallback_t0);
        let warmup_secs = self.warmup_ms.load(Ordering::Relaxed) as f64 / 1000.0;
        let guard = self.samples.lock().unwrap();
        let mut ordered: Vec<(f64, f64)> = guard
            .iter()
            .filter(|&&(inst, _)| inst >= base_t0)
            .map(|&(inst, ms)| (inst.duration_since(base_t0).as_secs_f64(), ms))
            .collect();
        if ordered.is_empty() {
            ordered = guard
                .iter()
                .map(|&(inst, ms)| (inst.saturating_duration_since(self.fallback_t0).as_secs_f64(), ms))
                .collect();
        }
        ordered.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        compute_loaded_stats_with_timeouts(
            &ordered,
            warmup_secs,
            self.timeout_count.load(Ordering::Relaxed),
        )
    }
}

/// Parse default gateway IP from macOS `route -n get default` output.
pub fn parse_macos_gateway(output: &str) -> Option<String> {
    for line in output.lines() {
        if let Some(rest) = line.trim().strip_prefix("gateway:") {
            let gw = rest.trim();
            let ip_part = gw.split('%').next().unwrap_or("");
            if !gw.is_empty()
                && ip_part.parse::<std::net::IpAddr>().is_ok()
                && is_safe_ping_target(gw)
            {
                return Some(gw.to_string());
            }
        }
    }
    None
}

/// Parse default IPv4 gateway from Linux `/proc/net/route` content, choosing the
/// default route with the lowest route Metric (column 7) when multiple defaults exist.
pub fn parse_linux_proc_route_gateway(content: &str) -> Option<String> {
    let mut best: Option<(u32, String)> = None;
    for line in content.lines().skip(1) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 4 && parts[1] == "00000000" {
            if let (Ok(flags), Ok(gw_hex)) = (
                u32::from_str_radix(parts[3], 16),
                u32::from_str_radix(parts[2], 16),
            ) {
                if flags & 2 != 0 && gw_hex != 0 {
                    let metric = parts
                        .get(6)
                        .and_then(|m| m.parse::<u32>().ok())
                        .unwrap_or(u32::MAX);
                    if best.as_ref().is_none_or(|(m, _)| metric < *m) {
                        let b = gw_hex.to_le_bytes();
                        best = Some((metric, format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3])));
                    }
                }
            }
        }
    }
    best.map(|(_, gw)| gw)
}

/// Parse a single RTT (ms) from macOS, Linux, or Windows `ping` output.
pub fn parse_ping_rtt_ms(output: &str) -> Option<f64> {
    let low = output.to_lowercase();
    for marker in ["time=", "time<"] {
        if let Some(idx) = low.find(marker) {
            let rest = &low[idx + marker.len()..];
            let num_str: String = rest
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            if let Ok(val) = num_str.parse::<f64>() {
                if val.is_finite() && val >= 0.0 {
                    return Some(val);
                }
            }
        }
    }
    None
}

/// Parse all per-reply RTT values (ms) from multi-packet `ping` output.
pub fn parse_all_ping_rtts(output: &str) -> Vec<f64> {
    output.lines().filter_map(parse_ping_rtt_ms).collect()
}

fn detect_default_gateway() -> Option<String> {
    if cfg!(target_os = "macos") || cfg!(target_os = "freebsd") {
        let out = Command::new("route")
            .args(["-n", "get", "default"])
            .output()
            .ok()?;
        parse_macos_gateway(&String::from_utf8_lossy(&out.stdout))
    } else if cfg!(target_os = "linux") {
        let content = std::fs::read_to_string("/proc/net/route").ok()?;
        parse_linux_proc_route_gateway(&content)
    } else if cfg!(target_os = "windows") {
        let out = Command::new("route")
            .args(["print", "0.0.0.0"])
            .output()
            .ok()?;
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() >= 3 && cols[0] == "0.0.0.0" && cols[1] == "0.0.0.0" {
                let gw = cols[2];
                if gw.parse::<std::net::IpAddr>().is_ok() {
                    return Some(gw.to_string());
                }
            }
        }
        None
    } else {
        None
    }
}

fn ping_single_rtt_ms(
    host: &str,
    timeout_ms: u32,
    cancel: &AtomicBool,
    stop: Option<&AtomicBool>,
) -> Option<f64> {
    if !is_safe_ping_target(host) {
        return None;
    }
    let mut cmd = Command::new("ping");
    if cfg!(target_os = "windows") {
        cmd.args(["-n", "1", "-w", &timeout_ms.to_string(), host]);
    } else {
        let wait_val = if cfg!(target_os = "macos") || cfg!(target_os = "freebsd") {
            timeout_ms.to_string()
        } else {
            ((timeout_ms / 1000).max(1)).to_string()
        };
        cmd.env("LC_ALL", "C")
            .args(["-n", "-c", "1", "-W", &wait_val, "--", host]);
    }
    let (stdout, _) = run_command_cancellable(&mut cmd, cancel, stop)?;
    parse_ping_rtt_ms(&stdout)
}

/// Measure idle RTT to the local default gateway using the median of 5 rapid pings
/// (4 on Windows), avoiding single-ping ARP or Wi-Fi power-save wakeup skew.
fn measure_gateway_idle_ms(host: &str, cancel: &AtomicBool) -> Option<f64> {
    if !is_safe_ping_target(host) {
        return None;
    }
    let mut cmd = Command::new("ping");
    if cfg!(target_os = "windows") {
        cmd.args(["-n", "4", "-w", "500", host]);
    } else {
        let wait_val = if cfg!(target_os = "macos") || cfg!(target_os = "freebsd") {
            "500"
        } else {
            "1"
        };
        cmd.env("LC_ALL", "C")
            .args(["-n", "-c", "5", "-i", "0.2", "-W", wait_val, "--", host]);
    }
    if let Some((stdout, _)) = run_command_cancellable(&mut cmd, cancel, None) {
        let mut rtts = parse_all_ping_rtts(&stdout);
        if !rtts.is_empty() {
            rtts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            return Some(median_sorted(&rtts));
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    ping_single_rtt_ms(host, 500, cancel, None)
}

/// Streaming local default-gateway prober.
///
/// Spawns a single long-lived `ping` child process per phase (`ping -n -i 0.2 <gw>` on Unix,
/// `ping -t <gw>` on Windows) instead of forking 60+ `ping -c 1` processes, and cleanly
/// kills the child on stop/drop so stdout EOF unblocks the reader immediately.
struct GatewayProbe {
    stop_flag: Arc<AtomicBool>,
    done_flag: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    samples: Arc<Mutex<Vec<(Instant, f64)>>>,
    phase_t0_slot: Arc<Mutex<Option<Instant>>>,
    fallback_t0: Instant,
    warmup_ms: Arc<AtomicU64>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl GatewayProbe {
    fn start(
        gateway_ip: &str,
        runner: SpeedTestRunner,
        phase_t0_slot: Arc<Mutex<Option<Instant>>>,
        warmup_ms: Arc<AtomicU64>,
    ) -> Self {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let done_flag = Arc::new(AtomicBool::new(false));
        let child_slot: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
        let samples = Arc::new(Mutex::new(Vec::new()));
        let fallback_t0 = Instant::now();

        let stop_bg = stop_flag.clone();
        let done_bg = done_flag.clone();
        let child_bg = child_slot.clone();
        let samples_bg = samples.clone();
        let gw = gateway_ip.to_string();

        let handle = std::thread::spawn(move || {
            if is_safe_ping_target(&gw) {
                let mut cmd = Command::new("ping");
                if cfg!(target_os = "windows") {
                    cmd.args(["-t", "-w", "500", &gw]);
                } else {
                    cmd.env("LC_ALL", "C")
                        .args(["-n", "-i", "0.2", "--", &gw]);
                }
                if let Ok(mut spawned) = cmd
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    let stdout = spawned.stdout.take();
                    *child_bg.lock().unwrap() = Some(spawned);
                    if let Some(out) = stdout {
                        let mut reader = BufReader::new(out);
                        let mut line = String::new();
                        while !stop_bg.load(Ordering::Relaxed) && !runner.is_cancelled() {
                            line.clear();
                            match reader.read_line(&mut line) {
                                Ok(0) | Err(_) => break,
                                Ok(_) => {
                                    if let Some(ms) = parse_ping_rtt_ms(&line) {
                                        samples_bg.lock().unwrap().push((Instant::now(), ms));
                                    }
                                }
                            }
                        }
                    }
                    if let Some(mut c) = child_bg.lock().unwrap().take() {
                        let _ = c.kill();
                        let _ = c.wait();
                    }
                }
            }
            done_bg.store(true, Ordering::Relaxed);
        });

        Self {
            stop_flag,
            done_flag,
            child: child_slot,
            samples,
            phase_t0_slot,
            fallback_t0,
            warmup_ms,
            handle: Some(handle),
        }
    }

    fn kill_child(&self) {
        if let Some(mut c) = self.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    fn signal_stop(&self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        self.kill_child();
    }

    fn stop_and_median(mut self) -> Option<f64> {
        self.stop_flag.store(true, Ordering::Relaxed);
        self.kill_child();
        let deadline = Instant::now() + Duration::from_millis(350);
        while !self.done_flag.load(Ordering::Relaxed) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(15));
        }
        if let Some(h) = self.handle.take() {
            if h.is_finished() {
                let _ = h.join();
            }
        }
        let base_t0 = self.phase_t0_slot.lock().unwrap().unwrap_or(self.fallback_t0);
        let warmup_secs = self.warmup_ms.load(Ordering::Relaxed) as f64 / 1000.0;
        let guard = self.samples.lock().unwrap();
        if guard.is_empty() {
            return None;
        }
        // Exclude initial warmup when >= 4 steady-state gateway pings exist, synced with LoadedLatencyProbe.
        let steady: Vec<f64> = guard
            .iter()
            .filter(|&&(inst, ms)| {
                inst >= base_t0
                    && inst.duration_since(base_t0).as_secs_f64() >= warmup_secs
                    && ms.is_finite()
                    && ms >= 0.0
            })
            .map(|&(_, ms)| ms)
            .collect();
        let mut vals = if steady.len() >= 4 {
            steady
        } else {
            guard
                .iter()
                .filter(|&&(_, ms)| ms.is_finite() && ms >= 0.0)
                .map(|&(_, ms)| ms)
                .collect()
        };
        if vals.is_empty() {
            return None;
        }
        vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        Some(median_sorted(&vals))
    }
}

impl Drop for GatewayProbe {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        self.kill_child();
    }
}
