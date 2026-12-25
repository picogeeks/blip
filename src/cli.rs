use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use chrono::Local;
use clap::{ArgAction, Parser, ValueEnum};
use serde::Serialize;

use crate::bufferbloat::{compute_blip_score, compute_suitability, explain_glossary, Rating};
use crate::constants::{
    build_logo_lines, format_edge_node, format_mb_pair_cell, format_speed_cell, format_speed_parts,
    iface_media_type, mask_iface_ascii, render_thick_bar, split_legacy_iface_vpn, to_ascii,
    SpeedUnit, MASK_ASCII, METHODOLOGY_VERSION, SIZE_PRESETS, VERSION,
};
use crate::engine::{SpeedTestRunner, TestError, TestOptions, TestPhase};
use crate::export::{atomic_write_file, render_export, ExportFormat};
use crate::history::{DelayMetrics, HistoryStore};
use crate::servers::{filter_servers, normalize_country_input, ServerSpec};
use crate::theme::{get_theme, THEME_ORDER};
use crate::update::{
    auto_update_check_enabled, channel_label, check_for_update, copy_to_clipboard,
    current_version_changelog, default_update_cache_path, detect_install_channel,
    effective_release_notes_and_url, open_url, upgrade_command, EMBEDDED_CHANGELOG, RELEASES_URL,
};

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputFormat {
    Pretty,
    Simple,
    Json,
    Csv,
}

#[derive(Parser, Debug)]
#[command(
    name = "blip",
    version = VERSION,
    about = "blip — terminal bandwidth & latency monitor",
    disable_version_flag = true
)]
pub struct CliArgs {
    #[arg(short = 'v', long = "version", action = ArgAction::Version, help = "Print version")]
    pub version: (),

    #[arg(long = "man", help = "Print the roff manual page to stdout and exit")]
    pub man: bool,

    #[arg(
        long = "changelog",
        help = "Print the release changelog and exit"
    )]
    pub changelog: bool,

    #[arg(
        long = "check-update",
        help = "Check GitHub Releases for a newer version and exit"
    )]
    pub check_update: bool,

    #[arg(
        short = 'c',
        long = "copy",
        help = "Copy the upgrade command to the clipboard (implies --check-update)"
    )]
    pub copy: bool,

    #[arg(
        long = "open",
        help = "Open the release page in your default browser (implies --check-update)"
    )]
    pub open: bool,

    #[arg(
        long = "doctor",
        help = "Diagnose runtime, terminal, TLS, DNS, endpoint, SQLite, and config; exit"
    )]
    pub doctor: bool,

    #[arg(long = "offline", help = "Skip network checks in --doctor")]
    pub offline: bool,

    #[arg(
        long = "no-update-check",
        help = "Skip the passive update notice for this run"
    )]
    pub no_update_check: bool,

    #[arg(
        long = "cli",
        help = "Run speed test in non-TUI CLI mode and print output to stdout"
    )]
    pub cli: bool,

    #[arg(
        long = "simple",
        conflicts_with_all = ["csv", "json"],
        help = "Output CLI test result in simple format (implies --cli)"
    )]
    pub simple: bool,

    #[arg(
        long = "csv",
        conflicts_with_all = ["simple", "json"],
        help = "Output CLI test result as CSV (implies --cli)"
    )]
    pub csv: bool,

    #[arg(long = "history", num_args = 0..=1, default_missing_value = "20", value_name = "N", help = "Print saved test history from SQLite to stdout (default: 20 runs, 0 for all)")]
    pub history: Option<usize>,

    #[arg(
        long = "export",
        value_name = "PATH",
        help = "Export saved test history to PATH (.csv, .json, or .md; respects --history, --server, --privacy, --db)"
    )]
    pub export: Option<PathBuf>,

    #[arg(
        long = "md",
        conflicts_with_all = ["simple", "csv", "json"],
        help = "Output history as Markdown table (use with --history or --export)"
    )]
    pub md: bool,

    #[arg(short = 's', long = "size", value_parser = clap::value_parser!(u32).range(25..=100), help = "Test preset (legacy MB alias): 25 (Quick 4s), 50 (Standard 8s, default), or 100 (Extended 12s)")]
    pub size: Option<u32>,

    #[arg(long = "duration", value_parser = clap::value_parser!(u64).range(2..=60), value_name = "SECS", help = "Target duration per transfer phase in seconds (2-60, overrides preset)")]
    pub duration: Option<u64>,

    #[arg(long = "streams", value_parser = clap::value_parser!(u16).range(1..=16), value_name = "N", help = "Parallel TCP streams per phase (1-16; default: adaptive auto)")]
    pub streams: Option<u16>,

    #[arg(long = "max-bytes", value_parser = clap::value_parser!(u64).range(10..=10000), value_name = "MB", help = "Maximum transfer ceiling per phase in MB (safety cap)")]
    pub max_bytes: Option<u64>,

    #[arg(
        short = 'p',
        long = "privacy",
        overrides_with = "no_privacy",
        help = "Enable Privacy Mode (redact PII)"
    )]
    pub privacy: bool,

    #[arg(
        long = "no-privacy",
        overrides_with = "privacy",
        help = "Disable Privacy Mode even when the config file enables it"
    )]
    pub no_privacy: bool,

    #[arg(
        long = "no-save",
        help = "Do not save CLI test result to SQLite history (CLI mode only)"
    )]
    pub no_save: bool,

    #[arg(
        long = "db",
        value_name = "PATH",
        help = "Path to SQLite history database"
    )]
    pub db: Option<PathBuf>,

    #[arg(
        long = "json",
        conflicts_with_all = ["simple", "csv"],
        help = "Output CLI test result as JSON (implies --cli)"
    )]
    pub json: bool,

    #[arg(
        long = "format",
        value_enum,
        value_name = "FMT",
        help = "Output format for CLI mode (pretty, simple, json, or csv)"
    )]
    pub format: Option<OutputFormat>,

    #[arg(long = "theme", value_parser = THEME_ORDER, help = "Color theme")]
    pub theme: Option<String>,

    #[arg(
        long = "unit",
        value_parser = ["mbps", "auto"],
        value_name = "UNIT",
        help = "Speed display unit for --history (mbps or auto; overrides saved TUI preference)"
    )]
    pub unit: Option<String>,

    #[arg(
        long = "no-color",
        overrides_with = "color",
        help = "Disable ANSI colors in CLI mode"
    )]
    pub no_color: bool,

    #[arg(
        long = "color",
        overrides_with = "no_color",
        help = "Force ANSI colors even when the config file disables them"
    )]
    pub color: bool,

    #[arg(
        long = "unicode",
        overrides_with = "no_unicode",
        help = "Force Unicode box-drawing and glyphs"
    )]
    pub unicode: bool,

    #[arg(
        long = "no-unicode",
        overrides_with = "unicode",
        help = "Use ASCII-only boxes, bars, and glyphs"
    )]
    pub no_unicode: bool,

    #[arg(
        long = "install-desktop",
        conflicts_with = "uninstall_desktop",
        help = "Install a Linux .desktop application menu entry"
    )]
    pub install_desktop: bool,

    #[arg(
        long = "uninstall-desktop",
        conflicts_with = "install_desktop",
        help = "Remove the Linux .desktop application menu entry"
    )]
    pub uninstall_desktop: bool,

    #[arg(
        long = "server",
        value_name = "ID_OR_URL",
        help = "Test server ID, name, or HTTPS URL (default: cloudflare)"
    )]
    pub server: Option<String>,

    #[arg(
        long = "fastest",
        conflicts_with = "server",
        help = "Probe candidate servers in parallel and auto-select the lowest-RTT node"
    )]
    pub fastest: bool,

    #[arg(
        long = "country",
        value_name = "COUNTRY",
        help = "Select a test server by country code or name (e.g., BE, DE, Germany)"
    )]
    pub country: Option<String>,

    #[arg(
        long = "list-servers",
        help = "List available test servers (filter with --country, supports --json)"
    )]
    pub list_servers: bool,

    #[arg(
        long = "expect-edge",
        value_name = "IATA",
        help = "Warn on stderr and set edge_matched in JSON if edge node IATA differs (e.g., BOM)"
    )]
    pub expect_edge: Option<String>,

    #[arg(
        long = "plan",
        value_name = "DOWN[/UP]",
        help = "Expected ISP plan speed in Mbps (e.g., 300 or 300/100) for bufferbloat saturation verification"
    )]
    pub plan: Option<String>,

    #[arg(
        long = "explain",
        help = "Print plain-English glossary, blip Score thresholds, and formulas, then exit"
    )]
    pub explain: bool,

    #[arg(
        long = "bufferbloat",
        help = "Run extended bufferbloat soak (12s+/phase, 100ms loaded probes, full mean/p95/max stats)"
    )]
    pub bufferbloat: bool,
}

pub const MAN_PAGE_TEMPLATE: &str = include_str!("../man/blip.1");

pub fn render_man_page() -> String {
    MAN_PAGE_TEMPLATE.replace("@VERSION@", VERSION)
}

pub struct CliPrinter {
    pub use_color: bool,
    pub is_tty: bool,
    pub theme: String,
    has_inline: bool,
}

impl CliPrinter {
    pub fn new(use_color: bool, is_tty: bool, theme: &str) -> Self {
        Self {
            use_color,
            is_tty,
            theme: theme.to_string(),
            has_inline: false,
        }
    }

    pub fn style(&self, text: &str, tokens: &[&str]) -> String {
        let ascii = to_ascii(text);
        if !self.use_color || tokens.is_empty() {
            return ascii;
        }
        let palette = get_theme(&self.theme);
        let mut prefix = String::new();
        for &tok in tokens {
            match tok {
                "accent" => prefix.push_str(&format!("\x1b[38;5;{}m", palette.accent)),
                "down" => prefix.push_str(&format!("\x1b[38;5;{}m", palette.down)),
                "up" => prefix.push_str(&format!("\x1b[38;5;{}m", palette.up)),
                "warn" => prefix.push_str(&format!("\x1b[38;5;{}m", palette.warn)),
                "muted" => prefix.push_str(&format!("\x1b[38;5;{}m", palette.muted)),
                "white" => prefix.push_str(&format!("\x1b[38;5;{}m", palette.white)),
                "bold" => prefix.push_str("\x1b[1m"),
                _ => {}
            }
        }
        if prefix.is_empty() {
            ascii
        } else {
            format!("{prefix}{ascii}\x1b[0m")
        }
    }

    pub fn ts(&self) -> String {
        let now = Local::now().format("%H:%M:%S");
        self.style(&format!("[{now}]"), &["muted"])
    }

    pub fn clear_inline(&mut self) {
        if self.has_inline && self.is_tty {
            print!("\r\x1b[2K");
            let _ = std::io::stdout().flush();
            self.has_inline = false;
        }
    }

    pub fn log(&mut self, msg: &str) {
        self.clear_inline();
        println!("{} {}", self.ts(), msg);
    }

    pub fn inline(&mut self, msg: &str) {
        if !self.is_tty {
            return;
        }
        print!("\r\x1b[2K{msg}");
        let _ = std::io::stdout().flush();
        self.has_inline = true;
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ProfileFields {
    pub isp: String,
    pub location: String,
    pub ip: String,
    pub lan_ip: String,
    pub iface: String,
    pub vpn: String,
    pub edge: String,
    pub server: String,
    pub protocol: String,
}

pub fn format_profile_fields(runner: &SpeedTestRunner, privacy: bool) -> ProfileFields {
    let st = runner.snapshot();
    if privacy {
        ProfileFields {
            isp: MASK_ASCII.to_string(),
            location: MASK_ASCII.to_string(),
            ip: MASK_ASCII.to_string(),
            lan_ip: MASK_ASCII.to_string(),
            iface: format!("{} ({MASK_ASCII})", st.iface_type),
            vpn: if st.vpn_name.is_empty() {
                String::new()
            } else {
                MASK_ASCII.to_string()
            },
            edge: MASK_ASCII.to_string(),
            server: st.edge_server,
            protocol: format!("HTTP/1.1  •  {}", st.tls_version),
        }
    } else {
        let isp = if !st.asn.is_empty() && !st.isp.contains(&st.asn) {
            format!("{} ({})", st.isp, st.asn)
        } else {
            st.isp
        };
        ProfileFields {
            isp,
            location: st.location,
            ip: st.ip,
            lan_ip: st.lan_ip,
            iface: st.iface_summary,
            vpn: st.vpn_name,
            edge: st.colo_display,
            server: st.edge_server,
            protocol: format!("HTTP/1.1  •  {}", st.tls_version),
        }
    }
}

pub fn resolve_cli_format(args: &CliArgs) -> OutputFormat {
    if args.json {
        OutputFormat::Json
    } else if args.simple {
        OutputFormat::Simple
    } else if args.csv {
        OutputFormat::Csv
    } else if let Some(fmt) = args.format {
        fmt
    } else {
        OutputFormat::Pretty
    }
}

pub fn format_simple_result(ping_ms: f64, down_mbps: f64, up_mbps: f64) -> String {
    format!(
        "Ping: {:.1} ms\nDownload: {:.2} Mbps\nUpload: {:.2} Mbps",
        ping_ms, down_mbps, up_mbps
    )
}

pub(crate) fn csv_escape(field: &str) -> String {
    let trimmed = field.trim_start_matches(' ');
    let needs_formula_guard = field.starts_with(['\t', '\r'])
        || trimmed.starts_with(['=', '+', '@'])
        || (trimmed.starts_with('-') && !trimmed.chars().all(|c| c == '-'));
    let safe = if needs_formula_guard {
        format!("'{field}")
    } else {
        field.to_string()
    };
    if safe.contains(',') || safe.contains('"') || safe.contains('\n') || safe.contains('\r') {
        format!("\"{}\"", safe.replace('"', "\"\""))
    } else {
        safe
    }
}

#[allow(clippy::too_many_arguments)]
pub fn format_csv_result(
    tested_at: &str,
    ping_ms: f64,
    down_mbps: f64,
    up_mbps: f64,
    down_mb: f64,
    up_mb: f64,
    profile: &ProfileFields,
) -> String {
    let header = "tested_at,ping_ms,download_mbps,upload_mbps,down_mb,up_mb,isp,location,ip,iface,vpn,edge";
    let row = [
        csv_escape(tested_at),
        format!("{:.1}", ping_ms),
        format!("{:.2}", down_mbps),
        format!("{:.2}", up_mbps),
        format!("{:.1}", down_mb),
        format!("{:.1}", up_mb),
        csv_escape(&profile.isp),
        csv_escape(&profile.location),
        csv_escape(&profile.ip),
        csv_escape(&profile.iface),
        csv_escape(&profile.vpn),
        csv_escape(&profile.edge),
    ]
    .join(",");
    format!("{header}\n{row}")
}

pub fn format_loaded_summary(
    down_ms: Option<f64>,
    down_jit: Option<f64>,
    up_ms: Option<f64>,
    up_jit: Option<f64>,
) -> String {
    let fmt_dir = |arrow: &str, lat: Option<f64>, jit: Option<f64>, unit: bool| match (lat, jit) {
        (Some(v), Some(j)) => {
            if unit {
                format!("{arrow} {v:.1} ms (jit {j:.1})")
            } else {
                format!("{arrow} {v:.1} (jit {j:.1})")
            }
        }
        (Some(v), None) => {
            if unit {
                format!("{arrow} {v:.1} ms")
            } else {
                format!("{arrow} {v:.1}")
            }
        }
        (None, _) => format!("{arrow} —"),
    };
    match (down_ms, up_ms) {
        (None, None) => to_ascii("—"),
        (Some(_), Some(_)) if down_jit.is_some() || up_jit.is_some() => to_ascii(&format!(
            "{}  {} ms",
            fmt_dir("↓", down_ms, down_jit, false),
            fmt_dir("↑", up_ms, up_jit, false)
        )),
        _ => to_ascii(&format!(
            "{}  {}",
            fmt_dir("↓", down_ms, down_jit, true),
            fmt_dir("↑", up_ms, up_jit, true)
        )),
    }
}

pub fn check_expected_edge(
    expected: Option<&str>,
    actual_colo: &str,
) -> (Option<String>, Option<bool>) {
    let Some(exp_raw) = expected else {
        return (None, None);
    };
    let exp = exp_raw.trim().to_uppercase();
    if exp.is_empty() {
        return (None, None);
    }
    let act = actual_colo.trim().to_uppercase();
    if act.is_empty() || act == "--" || act == "UNKNOWN" {
        return (Some(exp), Some(false));
    }
    (Some(exp.clone()), Some(act == exp))
}

pub fn filter_history_by_server<'a>(
    rows: &'a [crate::history::HistoryRow],
    server_filter: Option<&str>,
) -> Vec<&'a crate::history::HistoryRow> {
    let Some(raw) = server_filter else {
        return rows.iter().collect();
    };
    let needle = raw.trim().to_lowercase();
    if needle.is_empty() {
        return rows.iter().collect();
    }
    rows.iter()
        .filter(|r| {
            r.server.to_lowercase().contains(&needle) || r.edge.to_lowercase().contains(&needle)
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub fn run_cli_test(
    size_preset_idx: usize,
    duration_override: Option<u64>,
    streams_override: Option<usize>,
    max_bytes_override: Option<u64>,
    bufferbloat_mode: bool,
    plan_down_mbps: Option<f64>,
    plan_up_mbps: Option<f64>,
    privacy: bool,
    save_history: bool,
    db_path: &Path,
    format: OutputFormat,
    no_color: bool,
    theme: &str,
    check_updates: bool,
    server: &ServerSpec,
    expect_edge: Option<&str>,
    fastest_summary: Option<&str>,
) -> i32 {
    let is_pretty = format == OutputFormat::Pretty;
    let is_json = format == OutputFormat::Json;
    let is_tty = std::io::stdout().is_terminal();
    let use_color = is_tty && !no_color && std::env::var("NO_COLOR").is_err() && is_pretty;
    let mut out = CliPrinter::new(use_color, is_tty, theme);

    let preset = SIZE_PRESETS[size_preset_idx];
    let base_dur = duration_override.unwrap_or(preset.duration_secs);
    let dur = if bufferbloat_mode {
        base_dur.max(12)
    } else {
        base_dur
    };
    let default_down_bytes = if bufferbloat_mode {
        preset.down_bytes.max(SIZE_PRESETS[2].down_bytes)
    } else {
        preset.down_bytes
    };
    let default_up_bytes = if bufferbloat_mode {
        preset.up_bytes.max(SIZE_PRESETS[2].up_bytes)
    } else {
        preset.up_bytes
    };
    let opts = TestOptions {
        duration_secs: dur,
        streams: streams_override,
        max_down_bytes: max_bytes_override
            .map(|mb| mb * 1_000_000)
            .unwrap_or(default_down_bytes),
        max_up_bytes: max_bytes_override
            .map(|mb| mb * 1_000_000)
            .unwrap_or(default_up_bytes),
        explicit_max_bytes: max_bytes_override.is_some(),
        bufferbloat_mode,
        plan_down_mbps,
        plan_up_mbps,
    };
    let runner = SpeedTestRunner::new();

    if is_pretty {
        for line in build_logo_lines("●") {
            println!("{}", out.style(&line, &["white", "bold"]));
        }
        let dot = out.style("●", &["accent", "bold"]);
        let title = out.style(&format!("blip v{VERSION}"), &["white", "bold"]);
        let sub = out.style("terminal bandwidth & latency monitor", &["muted"]);
        println!("{}", to_ascii(&format!("{dot} {title} — {sub}")));
        if privacy {
            println!(
                "{}",
                out.style("🔒 PRIVACY MODE ACTIVE (PII redacted)", &["warn", "bold"])
            );
        }
        let streams_desc = match opts.streams {
            Some(n) => format!("{n} streams"),
            None => "auto streams".to_string(),
        };
        println!(
            "{}",
            out.style(
                &format!(
                    "   Mode: {} ({}s/phase, {streams_desc})",
                    preset.label, opts.duration_secs
                ),
                &["muted"],
            )
        );
        if let Some(fastest_msg) = fastest_summary {
            out.log(&out.style(fastest_msg, &["accent"]));
        }
        out.log(&out.style(
            "Detecting local interface & network metadata...",
            &["white"],
        ));
    }

    runner.fetch_network_meta();
    if !server.is_cloudflare() {
        let mut st = runner.state.lock().unwrap();
        st.edge_server = server.edge_label();
        st.colo_code = server.country.clone();
        st.colo_display = server.colo_label();
        st.tls_version = if server.down_url.starts_with("http://") {
            "Plaintext".to_string()
        } else {
            "TLS (rustls)".to_string()
        };
    }
    let meta = format_profile_fields(&runner, privacy);

    if is_pretty {
        out.log(&out.style("Connection Profile & Edge Route:", &["accent", "bold"]));
        let mut rows: Vec<(&str, String, &str)> = vec![
            ("ISP", meta.isp.clone(), "white"),
            ("Location", meta.location.clone(), "white"),
            (
                "Interface",
                format!("{}  •  LAN: {}", meta.iface, meta.lan_ip),
                "accent",
            ),
        ];
        if !meta.vpn.is_empty() {
            rows.push(("VPN", meta.vpn.clone(), "accent"));
        }
        let edge_col = if privacy { "warn" } else { "accent" };
        let ip_col = if privacy { "warn" } else { "white" };
        rows.push(("Edge Node", meta.edge.clone(), edge_col));
        rows.push(("Server", meta.server.clone(), "white"));
        rows.push(("Protocol", meta.protocol.clone(), "white"));
        rows.push(("Public IP", meta.ip.clone(), ip_col));
        for (lbl, val, col) in rows {
            println!(
                "           {} {}",
                out.style(&format!("{lbl:<10}:"), &["muted"]),
                out.style(&val, &[col])
            );
        }
    }

    let cancel_runner = runner.clone();
    let _ = ctrlc::set_handler(move || {
        cancel_runner.cancel();
    });

    let (tx, rx) = mpsc::channel();
    let worker_runner = runner.clone();
    let server_clone = server.clone();
    std::thread::spawn(move || {
        let res = worker_runner.run_test_with_options(&server_clone, opts);
        let _ = tx.send(res);
    });

    let mut last_phase = String::new();
    let test_result = loop {
        match rx.recv_timeout(Duration::from_millis(80)) {
            Ok(res) => break res,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if runner.is_cancelled() {
                    break Err(TestError::Cancelled);
                }
                let st = runner.snapshot();
                if is_pretty {
                    let phase_str = st.phase.as_str();
                    let phase_col = match st.phase {
                        TestPhase::Ping => Some("warn"),
                        TestPhase::Download => Some("down"),
                        TestPhase::Upload => Some("up"),
                        _ => None,
                    };
                    if let Some(col) = phase_col {
                        if phase_str != last_phase {
                            if last_phase == "ping" && st.ping_val != "--" && st.ping_val != "..." {
                                out.log(&format!(
                                    "{} {}",
                                    out.style("Latency  :", &["muted"]),
                                    out.style(&format!("{} ms", st.ping_val), &["warn", "bold"])
                                ));
                            } else if last_phase == "download"
                                && st.down_val != "--"
                                && st.down_val != "..."
                            {
                                out.log(&format!(
                                    "{} {}",
                                    out.style("Download :", &["muted"]),
                                    out.style(&format!("{} Mbps", st.down_val), &["down", "bold"])
                                ));
                            }
                            out.log(&out.style(&format!("▸ {}", st.status), &[col, "bold"]));
                            last_phase = phase_str.to_string();
                        }
                        if is_tty {
                            let bar = render_thick_bar(24, st.progress);
                            let pct = format!("{:>3}%", (st.progress * 100.0) as i32);
                            let live_metric = if st.phase == TestPhase::Download
                                && st.down_val != "--"
                                && st.down_val != "..."
                            {
                                format!("  {} Mbps", st.down_val)
                            } else if st.phase == TestPhase::Upload
                                && st.up_val != "--"
                                && st.up_val != "..."
                            {
                                format!("  {} Mbps", st.up_val)
                            } else {
                                String::new()
                            };
                            out.inline(&format!(
                                "           {} {}{}",
                                out.style(&bar, &[col]),
                                out.style(&pct, &[col, "bold"]),
                                out.style(&live_metric, &[col])
                            ));
                        }
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break Err(TestError::Other("worker thread disconnected".to_string()));
            }
        }
    };

    out.clear_inline();

    let res = match test_result {
        Ok(r) => r,
        Err(TestError::Cancelled) => {
            if is_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "ok": false,
                        "error": "cancelled"
                    }))
                    .unwrap()
                );
            } else {
                eprintln!(
                    "{} {}",
                    out.ts(),
                    out.style("Test cancelled — nothing saved", &["warn", "bold"])
                );
            }
            return 130;
        }
        Err(e) => {
            if is_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "ok": false,
                        "error": e.to_string()
                    }))
                    .unwrap()
                );
            } else {
                eprintln!(
                    "{} {}",
                    out.ts(),
                    out.style(&format!("✖ Test failed: {e}"), &["warn", "bold"])
                );
            }
            return 1;
        }
    };

    if is_pretty {
        match last_phase.as_str() {
            "ping" => out.log(&format!(
                "{} {}",
                out.style("Latency  :", &["muted"]),
                out.style(&format!("{:.1} ms", res.ping_ms), &["warn", "bold"])
            )),
            "download" => out.log(&format!(
                "{} {}",
                out.style("Download :", &["muted"]),
                out.style(&format!("{:.2} Mbps", res.down_mbps), &["down", "bold"])
            )),
            "upload" => out.log(&format!(
                "{} {}",
                out.style("Upload   :", &["muted"]),
                out.style(&format!("{:.2} Mbps", res.up_mbps), &["up", "bold"])
            )),
            _ => {}
        }
    }

    let round1 = |v: Option<f64>| v.map(|x| (x * 10.0).round() / 10.0);
    let blip_score = compute_blip_score(
        res.ping_ms,
        res.down_latency_ms,
        res.up_latency_ms,
        res.down_latency_stats.as_ref().map(|s| s.p95_ms),
        res.up_latency_stats.as_ref().map(|s| s.p95_ms),
    );
    let suitability = compute_suitability(
        res.down_mbps,
        res.up_mbps,
        res.ping_ms,
        blip_score.as_ref().and_then(|b| b.down_bloat_ms),
        blip_score.as_ref().and_then(|b| b.up_bloat_ms),
        blip_score.as_ref().and_then(|b| b.p95_basis_ms),
        res.jitter_ms,
        res.packet_loss_pct,
    );

    if save_history {
        let st = runner.snapshot();
        if let Ok(store) = HistoryStore::open(db_path) {
            let metrics = DelayMetrics {
                jitter_ms: res.jitter_ms,
                packet_loss_pct: res.packet_loss_pct,
                ping_min_ms: res.ping_min_ms,
                ping_max_ms: res.ping_max_ms,
                loss_source: res.loss_source.clone(),
                down_latency_ms: res.down_latency_ms,
                up_latency_ms: res.up_latency_ms,
                bufferbloat_grade: blip_score.as_ref().map(|b| b.grade.to_string()),
                down_lat_mean_ms: res.down_latency_stats.as_ref().map(|s| s.mean_ms),
                down_lat_p95_ms: res.down_latency_stats.as_ref().map(|s| s.p95_ms),
                down_lat_max_ms: res.down_latency_stats.as_ref().map(|s| s.max_ms),
                down_lat_jitter_ms: res.down_latency_stats.as_ref().map(|s| s.jitter_ms),
                up_lat_mean_ms: res.up_latency_stats.as_ref().map(|s| s.mean_ms),
                up_lat_p95_ms: res.up_latency_stats.as_ref().map(|s| s.p95_ms),
                up_lat_max_ms: res.up_latency_stats.as_ref().map(|s| s.max_ms),
                up_lat_jitter_ms: res.up_latency_stats.as_ref().map(|s| s.jitter_ms),
                gw_idle_ms: res.gateway.as_ref().and_then(|g| g.idle_ms),
                gw_down_ms: res.gateway.as_ref().and_then(|g| g.down_ms),
                gw_up_ms: res.gateway.as_ref().and_then(|g| g.up_ms),
                diagnosis: res.gateway.as_ref().map(|g| g.diagnosis.clone()),
            };
            let _ = store.save_with_metrics(
                res.ping_ms,
                res.down_mbps,
                res.up_mbps,
                &st.isp,
                &st.location,
                &st.ip,
                &st.iface_summary,
                &st.vpn_name,
                res.actual_down_mb,
                res.actual_up_mb,
                &st.colo_display,
                &res.server_id,
                &metrics,
            );
        }
    }

    let final_meta = format_profile_fields(&runner, privacy);
    let actual_colo = runner.snapshot().colo_code;
    let (expected_edge, edge_matched) = check_expected_edge(expect_edge, &actual_colo);
    if edge_matched == Some(false) {
        let exp = expected_edge.as_deref().unwrap_or("");
        let got = if privacy {
            MASK_ASCII
        } else if actual_colo.trim().is_empty() {
            "unknown"
        } else {
            actual_colo.trim()
        };
        eprintln!("blip: warning: expected edge {exp}, got {got}");
    }
    let tested_at = Local::now().format("%Y-%m-%d %H:%M").to_string();

    match format {
        OutputFormat::Json => {
            let json_profile = if privacy {
                let st = runner.snapshot();
                serde_json::json!({
                    "isp": serde_json::Value::Null,
                    "location": serde_json::Value::Null,
                    "ip": serde_json::Value::Null,
                    "lan_ip": serde_json::Value::Null,
                    "iface": if st.iface_type.is_empty() { serde_json::Value::Null } else { serde_json::json!(st.iface_type) },
                    "vpn": serde_json::Value::Null,
                    "edge": serde_json::Value::Null,
                    "server": serde_json::Value::Null,
                    "protocol": final_meta.protocol,
                })
            } else {
                serde_json::to_value(&final_meta).unwrap()
            };
            let json_gateway = res.gateway.as_ref().map(|g| {
                serde_json::json!({
                    "ip": if privacy { serde_json::Value::Null } else { serde_json::json!(g.ip) },
                    "idle_ms": g.idle_ms,
                    "down_ms": g.down_ms,
                    "up_ms": g.up_ms,
                    "diagnosis": g.diagnosis,
                })
            });
            let mut payload = serde_json::json!({
                "ok": true,
                "version": VERSION,
                "methodology_version": METHODOLOGY_VERSION,
                "tested_at": tested_at,
                "privacy_mode": privacy,
                "saved": save_history,
                "db_path": if save_history && !privacy { Some(db_path.to_string_lossy().to_string()) } else { None },
                "ping_ms": (res.ping_ms * 10.0).round() / 10.0,
                "ping_min_ms": round1(res.ping_min_ms),
                "ping_max_ms": round1(res.ping_max_ms),
                "jitter_ms": round1(res.jitter_ms),
                "packet_loss_pct": round1(res.packet_loss_pct),
                "down_loss_pct": round1(res.down_loss_pct),
                "up_loss_pct": round1(res.up_loss_pct),
                "loss_source": res.loss_source,
                "down_latency_ms": round1(res.down_latency_ms),
                "up_latency_ms": round1(res.up_latency_ms),
                "blip_score": blip_score.as_ref().map(|b| b.grade),
                "down_bloat_ms": blip_score.as_ref().and_then(|b| b.down_bloat_ms),
                "up_bloat_ms": blip_score.as_ref().and_then(|b| b.up_bloat_ms),
                "p95_bloat_ms": blip_score.as_ref().and_then(|b| b.p95_basis_ms),
                "tail_spike": blip_score.as_ref().map(|b| b.tail_spike),
                "down_latency_stats": res.down_latency_stats,
                "up_latency_stats": res.up_latency_stats,
                "saturation": res.saturation,
                "gateway": json_gateway,
                "suitability": suitability,
                "download_mbps": (res.down_mbps * 100.0).round() / 100.0,
                "upload_mbps": (res.up_mbps * 100.0).round() / 100.0,
                "down_mb": (res.actual_down_mb * 10.0).round() / 10.0,
                "up_mb": (res.actual_up_mb * 10.0).round() / 10.0,
                "down_streams": res.down_streams,
                "up_streams": res.up_streams,
                "timings": {
                    "ping_http_ms": res.timings.ping_http_ms,
                    "icmp_ms": res.timings.icmp_ms,
                    "down_ms": res.timings.down_ms,
                    "up_ms": res.timings.up_ms,
                },
                "expected_edge": expected_edge,
                "edge_matched": edge_matched,
                "profile": json_profile,
            });
            if let Some(ref up_srv) = res.upload_server {
                if let Some(obj) = payload.as_object_mut() {
                    let val = if privacy {
                        serde_json::Value::Null
                    } else {
                        serde_json::json!(up_srv)
                    };
                    obj.insert("upload_server".to_string(), val);
                }
            }
            println!("{}", serde_json::to_string_pretty(&payload).unwrap());
            return 0;
        }
        OutputFormat::Simple => {
            println!(
                "{}",
                format_simple_result(res.ping_ms, res.down_mbps, res.up_mbps)
            );
            return 0;
        }
        OutputFormat::Csv => {
            let csv_profile = if privacy {
                let st = runner.snapshot();
                ProfileFields {
                    isp: String::new(),
                    location: String::new(),
                    ip: String::new(),
                    lan_ip: String::new(),
                    iface: st.iface_type,
                    vpn: String::new(),
                    edge: String::new(),
                    server: String::new(),
                    protocol: final_meta.protocol.clone(),
                }
            } else {
                final_meta.clone()
            };
            println!(
                "{}",
                format_csv_result(
                    &tested_at,
                    res.ping_ms,
                    res.down_mbps,
                    res.up_mbps,
                    res.actual_down_mb,
                    res.actual_up_mb,
                    &csv_profile,
                )
            );
            return 0;
        }
        OutputFormat::Pretty => {}
    }

    let uni = crate::constants::use_unicode();
    let latency_summary = match (res.ping_min_ms, res.ping_max_ms, res.jitter_ms) {
        (Some(min), Some(max), Some(jit)) => {
            format!("{:.1} ms (min {min:.1} / max {max:.1} / jit {jit:.1})", res.ping_ms)
        }
        _ => format!("{:.1} ms", res.ping_ms),
    };
    let loss_base = match (res.packet_loss_pct, res.loss_source.as_deref()) {
        (Some(loss), Some(src)) => format!("{loss:.1}% ({})", src.to_uppercase()),
        (Some(loss), None) => format!("{loss:.1}%"),
        _ => "—".to_string(),
    };
    let loss_summary = match (res.down_loss_pct, res.up_loss_pct) {
        (Some(dl), Some(ul)) => to_ascii(&format!("{loss_base}  ↓ {dl:.1}%  ↑ {ul:.1}%")),
        (Some(dl), None) => to_ascii(&format!("{loss_base}  ↓ {dl:.1}%")),
        (None, Some(ul)) => to_ascii(&format!("{loss_base}  ↑ {ul:.1}%")),
        (None, None) => loss_base,
    };
    let loaded_summary = format_loaded_summary(
        res.down_latency_ms,
        res.down_latency_stats.as_ref().map(|s| s.jitter_ms),
        res.up_latency_ms,
        res.up_latency_stats.as_ref().map(|s| s.jitter_ms),
    );
    let mut summary_lines: Vec<(&str, String, &str)> = vec![
        ("Latency", latency_summary, "warn"),
        ("Loss", loss_summary, "warn"),
        ("Loaded", loaded_summary, "accent"),
    ];
    if bufferbloat_mode {
        if let Some(ref ds) = res.down_latency_stats {
            summary_lines.push((
                "Down Lat",
                format!(
                    "med {:.1} / mean {:.1} / p95 {:.1} / max {:.1} ms",
                    ds.median_ms, ds.mean_ms, ds.p95_ms, ds.max_ms
                ),
                "down",
            ));
        }
        if let Some(ref us) = res.up_latency_stats {
            summary_lines.push((
                "Up Lat",
                format!(
                    "med {:.1} / mean {:.1} / p95 {:.1} / max {:.1} ms",
                    us.median_ms, us.mean_ms, us.p95_ms, us.max_ms
                ),
                "up",
            ));
        }
    }
    summary_lines.extend([
        (
            "Download",
            format!("{:.2} Mbps ({:.0} MB)", res.down_mbps, res.actual_down_mb),
            "down",
        ),
        (
            "Upload",
            format!("{:.2} Mbps ({:.0} MB)", res.up_mbps, res.actual_up_mb),
            "up",
        ),
        (
            "Edge",
            format!("{} • {}", final_meta.edge, final_meta.server),
            "accent",
        ),
    ]);

    let score_parts = blip_score.as_ref().map(|bs| {
        let score_col = match bs.grade {
            "A+" | "A" => "down",
            "B" => "accent",
            _ => "warn",
        };
        let score_txt = format!("blip Score: {} (+{:.1} ms)", bs.grade, bs.basis_ms);
        let spike_suffix = if bs.tail_spike {
            match bs.p95_basis_ms {
                Some(p95) => format!(" · p95 spikes (+{p95:.0} ms)"),
                None => " · p95 tail spikes".to_string(),
            }
        } else {
            String::new()
        };
        (score_col, score_txt, bs.summary.to_string(), to_ascii(&spike_suffix))
    });

    let app_items = [
        &suitability.web_streaming,
        &suitability.calls,
        &suitability.gaming,
        &suitability.remote_shell,
    ];
    let app_plain = app_items
        .iter()
        .map(|a| format!("{} {}", a.rating.dot(uni), a.label))
        .collect::<Vec<_>>()
        .join("   ");
    let diag_plain = res
        .gateway
        .as_ref()
        .map(|gw| to_ascii(&gw.diagnosis));
    let note_plain = res.upload_server.as_ref().map(|up_srv| {
        if privacy {
            "Upload used a cross-host fallback endpoint".to_string()
        } else {
            format!("Upload used cross-host fallback ({up_srv})")
        }
    });
    let caution_plain = if !res.saturation.confident {
        res.saturation.warnings.first().map(|w| to_ascii(w))
    } else {
        None
    };

    // Dynamically size box_w (66..=78) so score, diagnosis, and loaded jitter fit cleanly.
    let mut content_max = 62usize;
    if let Some((_, ref s_txt, ref s_sum, ref s_spk)) = score_parts {
        content_max = content_max.max(
            1 + s_txt.chars().count() + 2 + s_sum.chars().count() + s_spk.chars().count() + 1,
        );
    }
    content_max = content_max.max(1 + app_plain.chars().count() + 1);
    if let Some(ref d) = diag_plain {
        content_max = content_max.max(1 + "Diagnosis: ".len() + d.chars().count() + 1);
    }
    if let Some(ref c) = caution_plain {
        content_max = content_max.max(1 + "Caution  : ".len() + c.chars().count() + 1);
    }
    if let Some(ref n) = note_plain {
        content_max = content_max.max(1 + "Note: ".len() + n.chars().count() + 1);
    }
    for (_, val, _) in &summary_lines {
        content_max = content_max.max(12 + to_ascii(val).chars().count() + 1);
    }
    let box_w = (content_max + 2).clamp(66, 78);
    let inner_w = box_w - 2;
    let title_txt = " BLIP SUMMARY ";
    let top_border = format!(
        "╭─{}{}╮",
        title_txt,
        "─".repeat(box_w.saturating_sub(3 + title_txt.len()))
    );
    let mid_border = format!("├{}┤", "─".repeat(inner_w));
    let bot_border = format!("╰{}╯", "─".repeat(inner_w));

    let trunc = |s: &str, max_w: usize| -> String {
        let s = to_ascii(s);
        if s.chars().count() <= max_w {
            s
        } else if max_w > 3 {
            let cut: String = s.chars().take(max_w - 3).collect();
            format!("{cut}...")
        } else {
            s.chars().take(max_w).collect()
        }
    };

    println!("{}", out.style(&top_border, &["accent"]));
    if let Some((score_col, score_txt, summary, spike_suffix)) = score_parts {
        let mut used = 1 + score_txt.chars().count();
        let mut body = format!(" {}", out.style(&score_txt, &[score_col, "bold"]));
        let rem_for_rest = inner_w.saturating_sub(used + 1);
        if !spike_suffix.is_empty() && spike_suffix.chars().count() <= rem_for_rest {
            let sum_budget = rem_for_rest.saturating_sub(spike_suffix.chars().count() + 2);
            if sum_budget >= 8 {
                let disp_sum = trunc(&summary, sum_budget);
                used += 2 + disp_sum.chars().count();
                body.push_str("  ");
                body.push_str(&out.style(&disp_sum, &["muted"]));
            }
            used += spike_suffix.chars().count();
            body.push_str(&out.style(&spike_suffix, &["warn", "bold"]));
        } else if rem_for_rest >= 6 {
            let disp_sum = trunc(&summary, rem_for_rest.saturating_sub(2));
            used += 2 + disp_sum.chars().count();
            body.push_str("  ");
            body.push_str(&out.style(&disp_sum, &["muted"]));
        }
        let pad = " ".repeat(inner_w.saturating_sub(used));
        println!(
            "{}{}{}{}",
            out.style("│", &["accent"]),
            body,
            pad,
            out.style("│", &["accent"])
        );
    }
    {
        let mut app_styled = String::from(" ");
        let mut app_used = 1usize;
        for (i, a) in app_items.iter().enumerate() {
            if i > 0 {
                app_styled.push_str("   ");
                app_used += 3;
            }
            let dot_col = match a.rating {
                Rating::Good => "down",
                Rating::Fair => "warn",
                Rating::Poor => "warn",
            };
            let dot = to_ascii(a.rating.dot(uni));
            app_styled.push_str(&out.style(&dot, &[dot_col, "bold"]));
            app_styled.push(' ');
            app_styled.push_str(&out.style(a.label, &["white"]));
            app_used += dot.chars().count() + 1 + a.label.chars().count();
        }
        let pad = " ".repeat(inner_w.saturating_sub(app_used));
        println!(
            "{}{}{}{}",
            out.style("│", &["accent"]),
            app_styled,
            pad,
            out.style("│", &["accent"])
        );
    }
    if let Some(ref diag) = diag_plain {
        let prefix = " Diagnosis: ";
        let disp = trunc(diag, inner_w.saturating_sub(prefix.len() + 1));
        let used = prefix.len() + disp.chars().count();
        let pad = " ".repeat(inner_w.saturating_sub(used));
        println!(
            "{}{}{}{}{}",
            out.style("│", &["accent"]),
            out.style(prefix, &["muted"]),
            out.style(&disp, &["accent"]),
            pad,
            out.style("│", &["accent"])
        );
    }
    if let Some(ref caution) = caution_plain {
        let prefix = " Caution  : ";
        let disp = trunc(caution, inner_w.saturating_sub(prefix.len() + 1));
        let used = prefix.len() + disp.chars().count();
        let pad = " ".repeat(inner_w.saturating_sub(used));
        println!(
            "{}{}{}{}{}",
            out.style("│", &["accent"]),
            out.style(prefix, &["warn", "bold"]),
            out.style(&disp, &["warn"]),
            pad,
            out.style("│", &["accent"])
        );
    }
    if let Some(ref note) = note_plain {
        let prefix = " Note     : ";
        let disp = trunc(note, inner_w.saturating_sub(prefix.len() + 1));
        let used = prefix.len() + disp.chars().count();
        let pad = " ".repeat(inner_w.saturating_sub(used));
        println!(
            "{}{}{}{}{}",
            out.style("│", &["accent"]),
            out.style(prefix, &["muted"]),
            out.style(&disp, &["muted"]),
            pad,
            out.style("│", &["accent"])
        );
    }
    println!("{}", out.style(&mid_border, &["muted"]));

    for (lbl, val, col) in summary_lines {
        let prefix = format!(" {lbl:<9}: ");
        let max_val_w = inner_w.saturating_sub(prefix.len() + 1);
        let disp_val = trunc(&val, max_val_w);
        let pad = " ".repeat(inner_w.saturating_sub(prefix.len() + disp_val.chars().count()));
        println!(
            "{}{}{}{}{}",
            out.style("│", &["accent"]),
            out.style(&prefix, &["muted"]),
            out.style(&disp_val, &[col, "bold"]),
            pad,
            out.style("│", &["accent"])
        );
    }
    println!("{}", out.style(&bot_border, &["accent"]));

    if save_history {
        out.log(&out.style(
            &format!("● Saved result to {}", db_path.display()),
            &["down"],
        ));
    } else {
        out.log(&out.style("● Skipped saving (--no-save)", &["muted"]));
    }

    println!("{}", out.style("by picogeeks", &["muted"]));

    if check_updates {
        print_update_hint();
    }

    0
}

fn print_update_hint() {
    if !auto_update_check_enabled() {
        return;
    }
    let info = check_for_update(false, false, &default_update_cache_path(), None);
    if info.update_available {
        if let Some(latest) = info.latest {
            let channel = detect_install_channel();
            eprintln!(
                "{}",
                to_ascii(&format!(
                    "↑ {latest} is available (installed v{VERSION}) — upgrade: {}",
                    upgrade_command(&channel)
                ))
            );
        }
    }
}

pub fn run_cli_changelog(as_json: bool, no_color: bool, theme: &str) -> i32 {
    if as_json {
        let payload = serde_json::json!({
            "version": VERSION,
            "url": format!("{RELEASES_URL}/tag/v{VERSION}"),
            "current_notes": current_version_changelog(),
            "changelog": EMBEDDED_CHANGELOG,
        });
        println!("{}", serde_json::to_string_pretty(&payload).unwrap());
        return 0;
    }

    let is_tty = std::io::stdout().is_terminal();
    let use_color = is_tty && !no_color && std::env::var("NO_COLOR").is_err();
    let out = CliPrinter::new(use_color, is_tty, theme);

    for line in EMBEDDED_CHANGELOG.lines() {
        let styled = if line.starts_with("# ") {
            out.style(line, &["white", "bold"])
        } else if line.starts_with("## ") {
            out.style(line, &["accent", "bold"])
        } else if line.starts_with("### ") {
            out.style(line, &["down", "bold"])
        } else {
            out.style(&to_ascii(line), &["white"])
        };
        println!("{styled}");
    }
    0
}

pub fn run_cli_check_update(
    as_json: bool,
    no_color: bool,
    theme: &str,
    copy: bool,
    open: bool,
) -> i32 {
    let info = check_for_update(true, true, &default_update_cache_path(), None);
    let channel = detect_install_channel();
    let command = upgrade_command(&channel);
    let latest = info.latest.clone();
    let (effective_notes, release_url) = effective_release_notes_and_url(&info);
    let copied = if copy && latest.is_some() {
        copy_to_clipboard(&command)
    } else {
        false
    };
    let opened = if open { open_url(&release_url) } else { false };

    if as_json {
        let mut payload = serde_json::json!({
            "installed": info.installed,
            "latest": latest,
            "update_available": info.update_available,
            "url": info.url,
            "release_notes": effective_notes,
            "channel": channel,
            "upgrade_command": command,
            "stale": info.stale,
            "error": info.error,
        });
        if copy {
            payload["copied"] = serde_json::json!(copied);
        }
        if open {
            payload["opened"] = serde_json::json!(opened);
        }
        println!("{}", serde_json::to_string_pretty(&payload).unwrap());
        return if latest.is_some() { 0 } else { 1 };
    }

    let is_tty = std::io::stdout().is_terminal();
    let use_color = is_tty && !no_color && std::env::var("NO_COLOR").is_err();
    let out = CliPrinter::new(use_color, is_tty, theme);

    let Some(latest_ver) = latest else {
        println!(
            "{}",
            out.style("Could not check for updates.", &["warn", "bold"])
        );
        println!(
            "{}",
            out.style(&format!("  See {RELEASES_URL}/latest"), &["muted"])
        );
        if open {
            if opened {
                println!(
                    "{}",
                    out.style("  Opened releases page in your browser.", &["down"])
                );
            } else {
                println!(
                    "{}",
                    out.style("  Could not launch browser; open the URL above manually.", &["warn"])
                );
            }
        }
        return 1;
    };

    if info.update_available {
        println!(
            "{}",
            out.style(
                &to_ascii(&format!("Update available: v{VERSION} → {latest_ver}")),
                &["warn", "bold"]
            )
        );
        println!(
            "{}",
            out.style(&format!("  Release : {release_url}"), &["accent"])
        );
        println!(
            "{}",
            out.style(
                &format!("  Channel : {}", channel_label(&channel)),
                &["muted"]
            )
        );
        println!(
            "{}",
            out.style(&format!("  Upgrade : {command}"), &["white", "bold"])
        );
    } else {
        println!(
            "{}",
            out.style(
                &format!("blip v{VERSION} is up to date (latest {latest_ver})"),
                &["down", "bold"]
            )
        );
        println!(
            "{}",
            out.style(&format!("  Release : {release_url}"), &["accent"])
        );
        println!(
            "{}",
            out.style(
                &format!("  Channel : {}", channel_label(&channel)),
                &["muted"]
            )
        );
    }
    if let Some(ref notes) = effective_notes {
        let heading = if info.update_available {
            format!("What's new in {latest_ver}:")
        } else {
            format!("Release notes (v{VERSION}):")
        };
        println!();
        println!("{}", out.style(&format!("  {heading}"), &["white", "bold"]));
        let note_lines: Vec<&str> = notes.lines().collect();
        let max_lines = 16usize;
        for line in note_lines.iter().take(max_lines) {
            println!("{}", out.style(&format!("  {}", to_ascii(line)), &["muted"]));
        }
        if note_lines.len() > max_lines {
            println!(
                "{}",
                out.style(
                    &format!("  ... full changelog: {release_url}"),
                    &["accent"]
                )
            );
        }
    }
    if copy {
        if copied {
            println!(
                "{}",
                out.style("  Copied upgrade command to clipboard.", &["down"])
            );
        } else {
            println!(
                "{}",
                out.style(
                    "  Clipboard unavailable; copy the command above.",
                    &["warn"]
                )
            );
        }
    }
    if open {
        if opened {
            println!(
                "{}",
                out.style("  Opened release page in your browser.", &["down"])
            );
        } else {
            println!(
                "{}",
                out.style(
                    "  Could not launch browser; open the Release URL above manually.",
                    &["warn"]
                )
            );
        }
    }
    if info.stale {
        println!(
            "{}",
            out.style("  (cached result; github.com was unreachable)", &["muted"])
        );
    }
    0
}

pub fn run_cli_export(
    path: &Path,
    limit: usize,
    privacy: bool,
    db_path: &Path,
    format_hint: Option<ExportFormat>,
    as_json: bool,
    server_filter: Option<&str>,
) -> i32 {
    let format = ExportFormat::from_extension(path)
        .or(format_hint)
        .unwrap_or(ExportFormat::Csv);
    let raw_rows = HistoryStore::open(db_path)
        .and_then(|s| s.fetch_all())
        .unwrap_or_default();
    let all_rows = filter_history_by_server(&raw_rows, server_filter);
    let shown_rows = if limit > 0 {
        &all_rows[..all_rows.len().min(limit)]
    } else {
        &all_rows[..]
    };
    let content = render_export(shown_rows, format, privacy);
    match atomic_write_file(path, &content) {
        Ok(()) => {
            if as_json {
                let payload = serde_json::json!({
                    "ok": true,
                    "path": path.to_string_lossy(),
                    "format": format.label().to_lowercase(),
                    "count": shown_rows.len(),
                    "privacy_mode": privacy,
                });
                println!("{}", serde_json::to_string_pretty(&payload).unwrap());
            } else {
                println!(
                    "Exported {} run(s) as {} -> {}",
                    shown_rows.len(),
                    format.label(),
                    path.display()
                );
            }
            0
        }
        Err(e) => {
            if as_json {
                let payload = serde_json::json!({
                    "ok": false,
                    "error": e.to_string(),
                    "path": path.to_string_lossy(),
                });
                println!("{}", serde_json::to_string_pretty(&payload).unwrap());
            } else {
                eprintln!("blip: export failed ({}): {e}", path.display());
            }
            1
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run_cli_history_export_stdout(
    limit: usize,
    privacy: bool,
    db_path: &Path,
    format: ExportFormat,
    server_filter: Option<&str>,
) -> i32 {
    let raw_rows = HistoryStore::open(db_path)
        .and_then(|s| s.fetch_all())
        .unwrap_or_default();
    let all_rows = filter_history_by_server(&raw_rows, server_filter);
    let shown_rows = if limit > 0 {
        &all_rows[..all_rows.len().min(limit)]
    } else {
        &all_rows[..]
    };
    print!("{}", render_export(shown_rows, format, privacy));
    0
}

#[allow(clippy::too_many_arguments)]
pub fn run_cli_history(
    limit: usize,
    privacy: bool,
    db_path: &Path,
    as_json: bool,
    no_color: bool,
    theme: &str,
    server_filter: Option<&str>,
    unit_override: Option<&str>,
) -> i32 {
    let is_tty = std::io::stdout().is_terminal();
    let use_color = is_tty && !no_color && std::env::var("NO_COLOR").is_err() && !as_json;
    let out = CliPrinter::new(use_color, is_tty, theme);

    let (raw_rows, saved_unit) = match HistoryStore::open(db_path) {
        Ok(s) => {
            let rows = s.fetch_all().unwrap_or_default();
            let u = s
                .get_pref("speed_unit")
                .as_deref()
                .and_then(SpeedUnit::parse)
                .unwrap_or_default();
            (rows, u)
        }
        Err(_) => (Vec::new(), SpeedUnit::default()),
    };
    let unit = unit_override
        .and_then(SpeedUnit::parse)
        .unwrap_or(saved_unit);
    let all_rows = filter_history_by_server(&raw_rows, server_filter);
    let shown_rows = if limit > 0 {
        &all_rows[..all_rows.len().min(limit)]
    } else {
        &all_rows[..]
    };

    let avg_d = if all_rows.is_empty() {
        0.0
    } else {
        all_rows.iter().map(|r| r.download_mbps).sum::<f64>() / all_rows.len() as f64
    };
    let avg_u = if all_rows.is_empty() {
        0.0
    } else {
        all_rows.iter().map(|r| r.upload_mbps).sum::<f64>() / all_rows.len() as f64
    };
    let peak_d = all_rows
        .iter()
        .map(|r| r.download_mbps)
        .fold(0.0_f64, f64::max);

    #[derive(Serialize)]
    struct FormattedRow {
        id: i64,
        tested_at: String,
        ping_ms: f64,
        ping_min_ms: Option<f64>,
        ping_max_ms: Option<f64>,
        jitter_ms: Option<f64>,
        packet_loss_pct: Option<f64>,
        loss_source: Option<String>,
        blip_score: Option<String>,
        down_bloat_ms: Option<f64>,
        up_bloat_ms: Option<f64>,
        p95_bloat_ms: Option<f64>,
        tail_spike: Option<bool>,
        down_latency_ms: Option<f64>,
        down_lat_mean_ms: Option<f64>,
        down_lat_p95_ms: Option<f64>,
        down_lat_max_ms: Option<f64>,
        down_lat_jitter_ms: Option<f64>,
        up_latency_ms: Option<f64>,
        up_lat_mean_ms: Option<f64>,
        up_lat_p95_ms: Option<f64>,
        up_lat_max_ms: Option<f64>,
        up_lat_jitter_ms: Option<f64>,
        gw_idle_ms: Option<f64>,
        gw_down_ms: Option<f64>,
        gw_up_ms: Option<f64>,
        diagnosis: Option<String>,
        download_mbps: f64,
        upload_mbps: f64,
        down_mb: f64,
        up_mb: f64,
        iface: Option<String>,
        vpn: Option<String>,
        edge: Option<String>,
        server: Option<String>,
        isp: Option<String>,
        location: Option<String>,
        ip: Option<String>,
    }

    let round1 = |v: Option<f64>| v.map(|x| (x * 10.0).round() / 10.0);
    let formatted: Vec<FormattedRow> = shown_rows
        .iter()
        .map(|r| {
            let (clean_iface, clean_vpn) = split_legacy_iface_vpn(&r.iface, &r.vpn);
            let score_obj = compute_blip_score(
                r.ping_ms,
                r.down_latency_ms,
                r.up_latency_ms,
                r.down_lat_p95_ms,
                r.up_lat_p95_ms,
            );
            let blip_score = r
                .bufferbloat_grade
                .clone()
                .or_else(|| score_obj.as_ref().map(|b| b.grade.to_string()));
            let (iface, vpn, edge, server, isp, location, ip) = if privacy {
                let media = iface_media_type(&clean_iface);
                (
                    if media.is_empty() { None } else { Some(media) },
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                )
            } else {
                (
                    Some(clean_iface),
                    if clean_vpn.is_empty() {
                        None
                    } else {
                        Some(clean_vpn)
                    },
                    Some(format_edge_node(&r.edge, false)),
                    Some(r.server.clone()),
                    Some(r.isp.clone()),
                    Some(r.location.clone()),
                    Some(r.ip.clone()),
                )
            };
            FormattedRow {
                id: r.id,
                tested_at: r.tested_at.clone(),
                ping_ms: (r.ping_ms * 10.0).round() / 10.0,
                ping_min_ms: round1(r.ping_min_ms),
                ping_max_ms: round1(r.ping_max_ms),
                jitter_ms: round1(r.jitter_ms),
                packet_loss_pct: round1(r.packet_loss_pct),
                loss_source: r.loss_source.clone(),
                blip_score,
                down_bloat_ms: score_obj.as_ref().and_then(|b| b.down_bloat_ms),
                up_bloat_ms: score_obj.as_ref().and_then(|b| b.up_bloat_ms),
                p95_bloat_ms: score_obj.as_ref().and_then(|b| b.p95_basis_ms),
                tail_spike: score_obj.as_ref().map(|b| b.tail_spike),
                down_latency_ms: round1(r.down_latency_ms),
                down_lat_mean_ms: round1(r.down_lat_mean_ms),
                down_lat_p95_ms: round1(r.down_lat_p95_ms),
                down_lat_max_ms: round1(r.down_lat_max_ms),
                down_lat_jitter_ms: round1(r.down_lat_jitter_ms),
                up_latency_ms: round1(r.up_latency_ms),
                up_lat_mean_ms: round1(r.up_lat_mean_ms),
                up_lat_p95_ms: round1(r.up_lat_p95_ms),
                up_lat_max_ms: round1(r.up_lat_max_ms),
                up_lat_jitter_ms: round1(r.up_lat_jitter_ms),
                gw_idle_ms: round1(r.gw_idle_ms),
                gw_down_ms: round1(r.gw_down_ms),
                gw_up_ms: round1(r.gw_up_ms),
                diagnosis: r.diagnosis.clone(),
                download_mbps: (r.download_mbps * 100.0).round() / 100.0,
                upload_mbps: (r.upload_mbps * 100.0).round() / 100.0,
                down_mb: (r.down_mb * 10.0).round() / 10.0,
                up_mb: (r.up_mb * 10.0).round() / 10.0,
                iface,
                vpn,
                edge,
                server,
                isp,
                location,
                ip,
            }
        })
        .collect();

    if as_json {
        let payload = serde_json::json!({
            "ok": true,
            "version": VERSION,
            "db_path": if privacy { serde_json::Value::Null } else { serde_json::json!(db_path.to_string_lossy()) },
            "privacy_mode": privacy,
            "server_filter": server_filter,
            "total_runs": all_rows.len(),
            "shown_runs": formatted.len(),
            "stats": {
                "avg_download_mbps": (avg_d * 100.0).round() / 100.0,
                "avg_upload_mbps": (avg_u * 100.0).round() / 100.0,
                "peak_download_mbps": (peak_d * 100.0).round() / 100.0,
            },
            "runs": formatted,
        });
        println!("{}", serde_json::to_string_pretty(&payload).unwrap());
        return 0;
    }

    for line in build_logo_lines("●") {
        println!("{}", out.style(&line, &["white", "bold"]));
    }
    let dot = out.style("●", &["accent", "bold"]);
    let title = out.style(&format!("blip v{VERSION}"), &["white", "bold"]);
    let sub = out.style("test history", &["muted"]);
    println!("{}", to_ascii(&format!("{dot} {title} — {sub}")));
    if privacy {
        println!(
            "{}",
            out.style("🔒 PRIVACY MODE ACTIVE (PII redacted)", &["warn", "bold"])
        );
    }

    if all_rows.is_empty() {
        println!(
            "{}",
            out.style(
                &format!("No test history found in {}.", db_path.display()),
                &["muted"]
            )
        );
        return 0;
    }

    let (avg_dn, avg_du) = format_speed_parts(avg_d, unit, false);
    let (avg_un, avg_uu) = format_speed_parts(avg_u, unit, false);
    let (peak_n, peak_u) = format_speed_parts(peak_d, unit, false);
    let stats_line = format!(
        "{}{}{}{}{}{}{}{}{}",
        out.style(&format!("Runs: {}", all_rows.len()), &["white", "bold"]),
        out.style("  •  ", &["muted"]),
        out.style(&format!("Showing: {}", formatted.len()), &["muted"]),
        out.style("  •  ", &["muted"]),
        out.style(&format!("Avg ↓: {avg_dn} {avg_du}"), &["down", "bold"]),
        out.style("  •  ", &["muted"]),
        out.style(&format!("Avg ↑: {avg_un} {avg_uu}"), &["up", "bold"]),
        out.style("  •  ", &["muted"]),
        out.style(&format!("Peak ↓: {peak_n} {peak_u}"), &["down"]),
    );
    println!("{stats_line}");
    println!("{}", out.style(&"─".repeat(108), &["muted"]));

    let header = format!(
        "{:>4}  {:<16}  {:>8}  {:>13}  {:>13}  {:>9}  {:<14}  {:<8}  {}",
        "#", "Date & Time", "Ping", "Down", "Up", "Size(MB)", "Interface", "VPN", "ISP & Location"
    );
    println!("{}", out.style(&header, &["muted", "bold"]));
    println!("{}", out.style(&"─".repeat(108), &["muted"]));

    for item in &formatted {
        let size_str = format_mb_pair_cell(item.down_mb, item.up_mb);
        let iface_raw = if privacy {
            item.iface
                .as_deref()
                .map(|m| format!("{m} ({MASK_ASCII})"))
                .unwrap_or_else(|| mask_iface_ascii(""))
        } else {
            item.iface.clone().unwrap_or_default()
        };
        let iface_str: String = iface_raw.chars().take(14).collect();
        let vpn_str: String = item.vpn.as_deref().unwrap_or("").chars().take(8).collect();
        let mut isp_loc = if privacy {
            format!("{MASK_ASCII} ({MASK_ASCII})")
        } else {
            format!(
                "{} ({})",
                item.isp.as_deref().unwrap_or(""),
                item.location.as_deref().unwrap_or("")
            )
        };
        if isp_loc.chars().count() > 30 {
            let cut: String = isp_loc.chars().take(27).collect();
            isp_loc = format!("{cut}...");
        }
        println!(
            "{}  {}  {}  {}  {}  {}  {}  {}  {}",
            out.style(&format!("{:>4}", item.id), &["muted"]),
            out.style(&format!("{:<16}", item.tested_at), &["white"]),
            out.style(&format!("{:>5.1} ms", item.ping_ms), &["warn"]),
            out.style(
                &format_speed_cell(item.download_mbps, unit, false, 13),
                &["down", "bold"]
            ),
            out.style(
                &format_speed_cell(item.upload_mbps, unit, false, 13),
                &["up", "bold"]
            ),
            out.style(&size_str, &["muted"]),
            out.style(&format!("{iface_str:<14}"), &["accent"]),
            out.style(&format!("{vpn_str:<8}"), &["accent"]),
            out.style(&isp_loc, &["white"]),
        );
    }

    println!("{}", out.style(&"─".repeat(108), &["muted"]));
    println!("{}", out.style("by picogeeks", &["muted"]));
    0
}

pub const DESKTOP_ICON_SVG: &str = include_str!("../assets/blip.svg");

pub fn desktop_entry_path(dir_override: Option<&Path>) -> PathBuf {
    if let Some(dir) = dir_override {
        return dir.join("blip.desktop");
    }
    xdg_data_home().join("applications").join("blip.desktop")
}

fn xdg_data_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".local/share")
        })
}

pub fn desktop_icon_path(dir_override: Option<&Path>) -> PathBuf {
    let base = match dir_override {
        Some(dir) => dir.parent().unwrap_or(dir).to_path_buf(),
        None => xdg_data_home(),
    };
    base.join("icons/hicolor/scalable/apps/blip.svg")
}

pub fn render_desktop_entry(exec_path: &Path) -> String {
    let clean: String = exec_path
        .to_string_lossy()
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    // FreeDesktop Desktop Entry Specification: escape '%' as '%%', and quote/escape
    // reserved characters when any special token is present in the Exec path.
    let pct_escaped = clean.replace('%', "%%");
    let needs_quoting = pct_escaped.chars().any(|c| {
        matches!(
            c,
            ' ' | '\t'
                | '"'
                | '\''
                | '\\'
                | '>'
                | '<'
                | '~'
                | '|'
                | '&'
                | ';'
                | '$'
                | '*'
                | '?'
                | '#'
                | '('
                | ')'
                | '`'
        )
    });
    let exec_line = if needs_quoting {
        let mut out = String::with_capacity(pct_escaped.len() + 2);
        out.push('"');
        for ch in pct_escaped.chars() {
            if matches!(ch, '"' | '`' | '$' | '\\') {
                out.push('\\');
            }
            out.push(ch);
        }
        out.push('"');
        out
    } else {
        pct_escaped
    };
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Version=1.0\n\
         Name=blip\n\
         GenericName=Internet Speed Test\n\
         Comment=Terminal bandwidth & latency monitor\n\
         Exec={exec_line}\n\
         Icon=blip\n\
         Terminal=true\n\
         Categories=Network;Monitor;ConsoleOnly;\n\
         Keywords=speedtest;bandwidth;latency;network;\n"
    )
}

pub fn install_desktop_entry(
    dir_override: Option<&Path>,
    exec_override: Option<&Path>,
) -> Result<PathBuf, String> {
    let exec_path = match exec_override {
        Some(p) => p.to_path_buf(),
        None => std::env::current_exe()
            .map_err(|e| format!("could not resolve blip executable path: {e}"))?,
    };
    if exec_path
        .to_string_lossy()
        .chars()
        .any(|c| c.is_control())
    {
        return Err("blip executable path contains unsupported control characters".to_string());
    }
    let dest = desktop_entry_path(dir_override);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("could not create {}: {e}", parent.display()))?;
    }
    std::fs::write(&dest, render_desktop_entry(&exec_path))
        .map_err(|e| format!("could not write {}: {e}", dest.display()))?;
    let icon_dest = desktop_icon_path(dir_override);
    if let Some(parent) = icon_dest.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&icon_dest, DESKTOP_ICON_SVG);
    Ok(dest)
}

pub fn uninstall_desktop_entry(dir_override: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let icon_dest = desktop_icon_path(dir_override);
    if icon_dest.exists() {
        let _ = std::fs::remove_file(&icon_dest);
    }
    let dest = desktop_entry_path(dir_override);
    if !dest.exists() {
        return Ok(None);
    }
    std::fs::remove_file(&dest)
        .map_err(|e| format!("could not remove {}: {e}", dest.display()))?;
    Ok(Some(dest))
}

pub fn run_install_desktop() -> i32 {
    if !cfg!(target_os = "linux") {
        println!("blip: --install-desktop is only supported on Linux.");
        return 0;
    }
    match install_desktop_entry(None, None) {
        Ok(path) => {
            println!("Installed desktop entry: {}", path.display());
            0
        }
        Err(e) => {
            eprintln!("blip: {e}");
            1
        }
    }
}

pub fn run_uninstall_desktop() -> i32 {
    if !cfg!(target_os = "linux") {
        println!("blip: --uninstall-desktop is only supported on Linux.");
        return 0;
    }
    match uninstall_desktop_entry(None) {
        Ok(Some(path)) => {
            println!("Removed desktop entry: {}", path.display());
            0
        }
        Ok(None) => {
            println!(
                "Desktop entry not found: {}",
                desktop_entry_path(None).display()
            );
            0
        }
        Err(e) => {
            eprintln!("blip: {e}");
            1
        }
    }
}

pub fn run_cli_list_servers(
    catalog: &[ServerSpec],
    country: Option<&str>,
    as_json: bool,
    no_color: bool,
    theme: &str,
) -> i32 {
    let filtered: Vec<&ServerSpec> = if let Some(cc) = country {
        let target = normalize_country_input(cc).unwrap_or_else(|| cc.trim().to_ascii_uppercase());
        catalog
            .iter()
            .filter(|s| s.country.eq_ignore_ascii_case(&target))
            .collect()
    } else {
        filter_servers(catalog, "")
    };

    if as_json {
        let payload = serde_json::json!({
            "version": VERSION,
            "count": filtered.len(),
            "servers": filtered,
        });
        println!("{}", serde_json::to_string_pretty(&payload).unwrap());
        return 0;
    }

    let is_tty = std::io::stdout().is_terminal();
    let use_color = is_tty && !no_color && std::env::var("NO_COLOR").is_err();
    let out = CliPrinter::new(use_color, is_tty, theme);

    if filtered.is_empty() {
        println!(
            "{}",
            out.style("No matching servers found.", &["muted"])
        );
        return 0;
    }

    let header = format!(
        "{:<18}  {:<6}  {:<11}  {:<28}  {}",
        "ID", "CC", "Provider", "Name", "Host"
    );
    println!("{}", out.style(&header, &["muted", "bold"]));
    println!("{}", out.style(&"─".repeat(86), &["muted"]));
    for s in filtered {
        println!(
            "{}  {}  {}  {}  {}",
            out.style(&format!("{:<18}", s.id.chars().take(18).collect::<String>()), &["accent", "bold"]),
            out.style(&format!("{:<6}", s.country), &["warn"]),
            out.style(&format!("{:<11}", s.provider.label()), &["muted"]),
            out.style(&format!("{:<28}", s.name.chars().take(28).collect::<String>()), &["white"]),
            out.style(&s.host, &["muted"]),
        );
    }
    0
}

pub fn run_cli_explain(no_color: bool, theme: &str) -> i32 {
    let is_tty = std::io::stdout().is_terminal();
    let use_color = is_tty && !no_color && std::env::var("NO_COLOR").is_err();
    let out = CliPrinter::new(use_color, is_tty, theme);

    println!(
        "{}",
        out.style("blip Metrics, blip Score & Formulas", &["accent", "bold"])
    );
    println!("{}", out.style(&"─".repeat(60), &["muted"]));
    for (term, desc) in explain_glossary() {
        println!(
            "  {}  {}",
            out.style(&format!("{term:<20}"), &["white", "bold"]),
            out.style(desc, &["muted"])
        );
    }
    println!(
        "\n  {}",
        out.style(
            "Full formulas & thresholds: https://github.com/picogeeks/blip/blob/main/docs/methodology.md",
            &["accent"]
        )
    );
    0
}
