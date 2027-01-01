use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use chrono::Local;
use clap::{ArgAction, Parser, ValueEnum, ValueHint};
use serde::Serialize;

use crate::bufferbloat::{compute_blip_score, compute_suitability, explain_glossary, Rating};
use crate::compare::{
    build_comparison, render_compare_json, render_compare_markdown, render_compare_pretty,
    resolve_compare_pair,
};
use crate::completions::CompletionShell;
use crate::config::{remove_custom_server, upsert_custom_server, CustomServerEntry};
use crate::constants::{
    build_logo_lines, format_edge_node, format_mb_pair_cell, format_speed_cell, format_speed_parts,
    iface_media_type, mask_iface_ascii, render_thick_bar, split_legacy_iface_vpn, to_ascii,
    SpeedUnit, MASK_ASCII, METHODOLOGY_VERSION, SIZE_PRESETS, VERSION,
};
use crate::engine::{split_stored_public_ips, SpeedTestRunner, TestError, TestOptions, TestPhase};
use crate::export::{atomic_write_file, render_export, ExportFormat};
use crate::history::{sanitize_run_note, DelayMetrics, HistoryStore};
use crate::servers::{
    custom_entries_to_specs, detect_url_provider, filter_and_sort_servers, is_server_pinned,
    is_static_file_url, normalize_country_input, parse_pinned_servers, probe_server_rtt_ms,
    probe_servers_rtt_batch, serialize_pinned_servers, ProviderKind, ServerKindHint, ServerSpec,
    TrustTier,
};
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

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerKindArg {
    Auto,
    Http,
    Librespeed,
    Blip,
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ServerSortArg {
    #[default]
    Default,
    Rtt,
    Country,
    Name,
}

impl From<ServerKindArg> for ServerKindHint {
    fn from(val: ServerKindArg) -> Self {
        match val {
            ServerKindArg::Auto => ServerKindHint::Auto,
            ServerKindArg::Http => ServerKindHint::Http,
            ServerKindArg::Librespeed => ServerKindHint::LibreSpeed,
            ServerKindArg::Blip => ServerKindHint::Blip,
        }
    }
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
        long = "completions",
        value_enum,
        value_name = "SHELL",
        help = "Print shell completion script (bash, zsh, fish, powershell) to stdout and exit"
    )]
    pub completions: Option<CompletionShell>,

    #[arg(long = "complete", hide = true, value_name = "KIND")]
    pub complete: Option<String>,

    #[arg(long = "changelog", help = "Print the release changelog and exit")]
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
        long = "compare",
        num_args = 0..=2,
        value_name = "RUN",
        help = "Compare two saved runs side-by-side (default: prev vs latest; accepts run IDs, 'prev', or 'latest')"
    )]
    pub compare: Option<Vec<String>>,

    #[arg(
        long = "export",
        value_name = "PATH",
        value_hint = ValueHint::FilePath,
        help = "Export saved test history to PATH (.csv, .json, or .md; respects --history, --server, --privacy, --db)"
    )]
    pub export: Option<PathBuf>,

    #[arg(
        long = "md",
        conflicts_with_all = ["simple", "csv", "json"],
        help = "Output --history, --compare, or --export as Markdown"
    )]
    pub md: bool,

    #[arg(short = 's', long = "size", value_parser = clap::value_parser!(u32).range(25..=100), help = "Test preset (legacy MB alias): 25 (Quick 4s), 50 (Standard 8s, default), or 100 (Extended 12s)")]
    pub size: Option<u32>,

    #[arg(long = "duration", value_parser = clap::value_parser!(u64).range(2..=60), value_name = "SECS", help = "Target duration per transfer phase in seconds (2-60, overrides preset)")]
    pub duration: Option<u64>,

    #[arg(long = "streams", value_parser = clap::value_parser!(u16).range(1..=16), value_name = "N", help = "Parallel TCP streams per phase (1-16; default: adaptive auto)")]
    pub streams: Option<u16>,

    #[arg(
        long = "max-bytes",
        value_parser = clap::value_parser!(u64).range(10..=10000),
        value_name = "MB",
        help = "Hard transfer ceiling per phase in MB (locks cap; without it, >=1 Gbps links auto-stretch up to 10000 MB)"
    )]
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
        value_hint = ValueHint::FilePath,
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
        help = "Speed display unit for --history and --compare (mbps or auto; overrides saved TUI preference)"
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
        help = "Test server ID, name, or HTTP(S) URL (default: cloudflare)"
    )]
    pub server: Option<String>,

    #[arg(
        long = "server-kind",
        value_enum,
        default_value_t = ServerKindArg::Auto,
        value_name = "KIND",
        help = "Protocol for custom/ad-hoc --server URLs (auto, http, librespeed, blip)"
    )]
    pub server_kind: ServerKindArg,

    #[arg(
        long = "up-url",
        value_name = "URL",
        value_hint = ValueHint::Url,
        help = "Explicit upload endpoint URL for custom/static HTTP servers"
    )]
    pub up_url: Option<String>,

    #[arg(
        long = "ping-url",
        value_name = "URL",
        value_hint = ValueHint::Url,
        help = "Explicit ping/latency probe URL for custom servers"
    )]
    pub ping_url: Option<String>,

    #[arg(
        long = "download-only",
        help = "Skip the upload phase (automatic for static HTTP URLs without --up-url)"
    )]
    pub download_only: bool,

    #[arg(
        long = "server-token",
        value_name = "TOKEN",
        help = "Auth token for protected custom or blip --serve endpoints (alias: --token, or BLIP_SERVER_TOKEN)"
    )]
    pub server_token: Option<String>,

    #[arg(
        long = "fastest",
        conflicts_with = "server",
        help = "Probe verified candidate servers in parallel and auto-select the lowest-RTT node"
    )]
    pub fastest: bool,

    #[arg(
        long = "include-community",
        help = "Include community LibreSpeed nodes in --fastest auto-selection"
    )]
    pub include_community: bool,

    #[arg(
        long = "include-custom",
        help = "Include user-defined custom servers in --fastest auto-selection"
    )]
    pub include_custom: bool,

    #[arg(
        long = "country",
        value_name = "COUNTRY",
        help = "Select a test server by country code or name (e.g., BE, DE, Germany)"
    )]
    pub country: Option<String>,

    #[arg(
        long = "list-servers",
        help = "List available test servers (supports --trusted-only, --all, --ping, --country, --json)"
    )]
    pub list_servers: bool,

    #[arg(
        long = "trusted-only",
        conflicts_with = "all_servers",
        help = "Show only verified and custom servers in --list-servers (hide community nodes)"
    )]
    pub trusted_only: bool,

    #[arg(
        long = "all",
        conflicts_with = "trusted_only",
        help = "Show all servers including community LibreSpeed nodes in --list-servers"
    )]
    pub all_servers: bool,

    #[arg(
        long = "ping",
        help = "Probe live RTT latency for listed servers in --list-servers"
    )]
    pub ping_servers: bool,

    #[arg(
        long = "sort",
        value_enum,
        default_value_t = ServerSortArg::Default,
        value_name = "FIELD",
        help = "Sort order for --list-servers (default, rtt, country, name; rtt implies --ping)"
    )]
    pub server_sort: ServerSortArg,

    #[arg(
        long = "server-add",
        help = "Add or update a custom server in ~/.blip/config.json (use with --name and --url)"
    )]
    pub server_add: bool,

    #[arg(
        long = "name",
        value_name = "NAME",
        help = "Display name for --server-add"
    )]
    pub server_name: Option<String>,

    #[arg(
        long = "url",
        value_name = "URL",
        value_hint = ValueHint::Url,
        help = "Server URL (base URL or static file URL) for --server-add"
    )]
    pub server_url: Option<String>,

    #[arg(
        long = "id",
        value_name = "ID",
        help = "Optional custom server ID slug for --server-add"
    )]
    pub server_id: Option<String>,

    #[arg(
        long = "capacity",
        value_name = "TIER",
        help = "Optional published link capacity label for --server-add (e.g., 1G, 10G, 25G)"
    )]
    pub server_capacity: Option<String>,

    #[arg(
        long = "server-remove",
        value_name = "ID_OR_NAME",
        help = "Remove a custom server from ~/.blip/config.json by ID or name"
    )]
    pub server_remove: Option<String>,

    #[arg(
        long = "server-pin",
        value_name = "ID",
        conflicts_with = "server_unpin",
        help = "Pin a favorite server ID to the top of the server picker and --list-servers"
    )]
    pub server_pin: Option<String>,

    #[arg(
        long = "server-unpin",
        value_name = "ID",
        conflicts_with = "server_pin",
        help = "Unpin a server ID from favorites"
    )]
    pub server_unpin: Option<String>,

    #[arg(
        long = "ca-cert",
        value_name = "PATH",
        value_hint = ValueHint::FilePath,
        help = "Path to a custom PEM CA certificate bundle (overrides BLIP_CA_CERT / SSL_CERT_FILE)"
    )]
    pub ca_cert: Option<PathBuf>,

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
        long = "note",
        visible_alias = "comment",
        value_name = "TEXT",
        help = "Attach a short note/comment to this run (max 240 chars; also sets text for --edit-note)"
    )]
    pub note: Option<String>,

    #[arg(
        long = "edit-note",
        value_name = "ID",
        help = "Update or clear the note on saved run #ID (use with --note TEXT; empty or omitted clears)"
    )]
    pub edit_note: Option<i64>,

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

    #[arg(
        long = "serve",
        help = "Run built-in HTTP/1.1 speed-test server (TUI monitor by default; add --cli or --json for headless)"
    )]
    pub serve: bool,

    #[arg(
        long = "bind",
        value_name = "ADDR[:PORT]",
        help = "Bind address for --serve (default: 127.0.0.1:5210; bare IP uses --port/5210)"
    )]
    pub bind: Option<String>,

    #[arg(
        long = "port",
        value_parser = clap::value_parser!(u16).range(1..=65535),
        value_name = "PORT",
        help = "Override listen port for --serve (default: 5210)"
    )]
    pub port: Option<u16>,

    #[arg(
        long = "lan",
        conflicts_with = "bind",
        help = "Bind --serve to 0.0.0.0:<port> for LAN and Tailscale/VPN access"
    )]
    pub lan: bool,

    #[arg(
        long = "token",
        value_name = "SECRET",
        help = "Auth token for --serve (overrides auto 4-char code & BLIP_SERVER_TOKEN) or custom --server"
    )]
    pub serve_token: Option<String>,

    #[arg(
        long = "no-auth",
        conflicts_with = "serve_token",
        help = "Disable token authentication for --serve (for scripts or isolated CI)"
    )]
    pub no_auth: bool,

    #[arg(
        long = "max-connections",
        value_parser = clap::value_parser!(u16).range(1..=256),
        default_value_t = 32,
        value_name = "N",
        help = "Maximum concurrent client connections for --serve (1-256, default: 32)"
    )]
    pub max_connections: u16,

    #[arg(
        long = "max-request-mb",
        value_parser = clap::value_parser!(u64).range(10..=2000),
        default_value_t = 500,
        value_name = "MB",
        help = "Maximum payload per GET /__down or POST /__up request in --serve (10-2000, default: 500)"
    )]
    pub max_request_mb: u64,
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
    pub ipv4: Option<String>,
    pub ipv6: Option<String>,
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
            ipv4: None,
            ipv6: None,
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
            ipv4: (!st.ipv4.is_empty()).then_some(st.ipv4),
            ipv6: (!st.ipv6.is_empty()).then_some(st.ipv6),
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

#[cfg(test)]
pub fn format_simple_result(ping_ms: f64, down_mbps: f64, up_mbps: f64) -> String {
    format_simple_result_ext(ping_ms, down_mbps, up_mbps, false)
}

pub fn format_simple_result_ext(
    ping_ms: f64,
    down_mbps: f64,
    up_mbps: f64,
    download_only: bool,
) -> String {
    if download_only {
        format!(
            "Ping: {:.1} ms\nDownload: {:.2} Mbps\nUpload: skipped (download-only)",
            ping_ms, down_mbps
        )
    } else {
        format!(
            "Ping: {:.1} ms\nDownload: {:.2} Mbps\nUpload: {:.2} Mbps",
            ping_ms, down_mbps, up_mbps
        )
    }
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

#[cfg(test)]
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
    format_csv_result_ext(
        tested_at,
        ping_ms,
        down_mbps,
        up_mbps,
        down_mb,
        up_mb,
        profile,
        false,
        None,
        (None, None, None, None),
        (None, None),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn format_csv_result_ext(
    tested_at: &str,
    ping_ms: f64,
    down_mbps: f64,
    up_mbps: f64,
    down_mb: f64,
    up_mb: f64,
    profile: &ProfileFields,
    download_only: bool,
    note: Option<&str>,
    speed_bounds: (Option<f64>, Option<f64>, Option<f64>, Option<f64>),
    stream_counts: (Option<usize>, Option<usize>),
) -> String {
    let header =
        "tested_at,ping_ms,download_mbps,upload_mbps,down_mb,up_mb,isp,location,ip,ipv4,ipv6,iface,vpn,edge,down_min_mbps,down_max_mbps,up_min_mbps,up_max_mbps,download_stream_count,upload_stream_count,note";
    let up_mbps_cell = if download_only {
        String::new()
    } else {
        format!("{:.2}", up_mbps)
    };
    let up_mb_cell = if download_only {
        String::new()
    } else {
        format!("{:.1}", up_mb)
    };
    let fmt_opt2 = |v: Option<f64>| v.map(|x| format!("{x:.2}")).unwrap_or_default();
    let fmt_opt_u = |v: Option<usize>| v.map(|x| x.to_string()).unwrap_or_default();
    let (d_min, d_max, u_min, u_max) = speed_bounds;
    let (d_streams, u_streams) = stream_counts;
    let row = [
        csv_escape(tested_at),
        format!("{:.1}", ping_ms),
        format!("{:.2}", down_mbps),
        up_mbps_cell,
        format!("{:.1}", down_mb),
        up_mb_cell,
        csv_escape(&profile.isp),
        csv_escape(&profile.location),
        csv_escape(&profile.ip),
        csv_escape(profile.ipv4.as_deref().unwrap_or("")),
        csv_escape(profile.ipv6.as_deref().unwrap_or("")),
        csv_escape(&profile.iface),
        csv_escape(&profile.vpn),
        csv_escape(&profile.edge),
        fmt_opt2(d_min),
        fmt_opt2(d_max),
        if download_only {
            String::new()
        } else {
            fmt_opt2(u_min)
        },
        if download_only {
            String::new()
        } else {
            fmt_opt2(u_max)
        },
        fmt_opt_u(d_streams),
        if download_only {
            String::new()
        } else {
            fmt_opt_u(u_streams)
        },
        csv_escape(note.unwrap_or("")),
    ]
    .join(",");
    format!("{header}\n{row}")
}

/// Format a compact steady-state speed min–max range (e.g., `284–338` or `11.2–13.4G`),
/// respecting the user's `SpeedUnit` (`Mbps` vs `Auto`).
pub fn format_speed_range_compact(
    min_mbps: Option<f64>,
    max_mbps: Option<f64>,
    unit: SpeedUnit,
) -> Option<String> {
    let (lo, hi) = (min_mbps?, max_mbps?);
    if !lo.is_finite() || !hi.is_finite() || hi <= 0.0 {
        return None;
    }
    let sep = if crate::constants::use_unicode() {
        "–"
    } else {
        "-"
    };
    let s = match unit {
        SpeedUnit::Auto if hi >= 1_000_000.0 => {
            format!("{:.1}{sep}{:.1}T", lo / 1_000_000.0, hi / 1_000_000.0)
        }
        SpeedUnit::Auto if hi >= 1_000.0 => {
            format!("{:.1}{sep}{:.1}G", lo / 1_000.0, hi / 1_000.0)
        }
        SpeedUnit::Auto if hi < 1.0 => {
            format!("{:.0}{sep}{:.0}K", lo * 1_000.0, hi * 1_000.0)
        }
        _ if hi >= 100.0 => format!("{lo:.0}{sep}{hi:.0}"),
        _ => format!("{lo:.1}{sep}{hi:.1}"),
    };
    Some(s)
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
    download_only: bool,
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
    note: Option<&str>,
) -> i32 {
    let clean_note = note.map(sanitize_run_note).filter(|s| !s.is_empty());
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
        download_only: download_only || server.is_download_only(),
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

    runner.fetch_network_meta_for_server(server);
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
        if !privacy {
            if let (Some(v4), Some(v6)) = (&meta.ipv4, &meta.ipv6) {
                rows.push(("Public IPv4", v4.clone(), ip_col));
                rows.push(("Public IPv6", v6.clone(), ip_col));
            } else {
                rows.push(("Public IP", meta.ip.clone(), ip_col));
            }
        } else {
            rows.push(("Public IP", meta.ip.clone(), ip_col));
        }
        let lbl_w = if rows.iter().any(|(l, _, _)| l.len() > 10) {
            11
        } else {
            10
        };
        for (lbl, val, col) in rows {
            println!(
                "           {} {}",
                out.style(&format!("{lbl:<lbl_w$}:"), &["muted"]),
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
                ip_v6: (!st.ipv6.is_empty()).then(|| st.ipv6.clone()),
                note: clean_note.clone(),
                down_min_mbps: res.down_min_mbps,
                down_max_mbps: res.down_max_mbps,
                up_min_mbps: if res.download_only {
                    None
                } else {
                    res.up_min_mbps
                },
                up_max_mbps: if res.download_only {
                    None
                } else {
                    res.up_max_mbps
                },
                download_stream_count: res.down_streams,
                upload_stream_count: if res.download_only {
                    None
                } else {
                    res.up_streams
                },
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
                    "ipv4": serde_json::Value::Null,
                    "ipv6": serde_json::Value::Null,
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
            let json_timings = serde_json::json!({
                "ping_http_ms": res.timings.ping_http_ms,
                "icmp_ms": res.timings.icmp_ms,
                "down_ms": res.timings.down_ms,
                "up_ms": res.timings.up_ms,
                "down_elapsed_s": res.timings.down_elapsed_s,
                "up_elapsed_s": res.timings.up_elapsed_s,
                "down_steady_secs": res.timings.down_steady_secs,
                "up_steady_secs": res.timings.up_steady_secs,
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
                "upload_mbps": if res.download_only {
                    serde_json::Value::Null
                } else {
                    serde_json::json!((res.up_mbps * 100.0).round() / 100.0)
                },
                "down_mb": (res.actual_down_mb * 10.0).round() / 10.0,
                "up_mb": if res.download_only {
                    serde_json::Value::Null
                } else {
                    serde_json::json!((res.actual_up_mb * 10.0).round() / 10.0)
                },
                "download_only": res.download_only,
                "upload_skipped_reason": res.upload_skipped_reason,
                "auto_stretched_cap_mb": res.auto_stretched_cap_mb,
                "down_streams": res.down_streams,
                "up_streams": res.up_streams,
                "timings": json_timings,
                "expected_edge": expected_edge,
                "edge_matched": edge_matched,
                "profile": json_profile,
            });
            if let Some(obj) = payload.as_object_mut() {
                let r2 = |v: Option<f64>| v.map(|x| (x * 100.0).round() / 100.0);
                obj.insert("note".to_string(), serde_json::json!(clean_note));
                obj.insert(
                    "down_min_mbps".to_string(),
                    serde_json::json!(r2(res.down_min_mbps)),
                );
                obj.insert(
                    "down_max_mbps".to_string(),
                    serde_json::json!(r2(res.down_max_mbps)),
                );
                obj.insert(
                    "up_min_mbps".to_string(),
                    if res.download_only {
                        serde_json::Value::Null
                    } else {
                        serde_json::json!(r2(res.up_min_mbps))
                    },
                );
                obj.insert(
                    "up_max_mbps".to_string(),
                    if res.download_only {
                        serde_json::Value::Null
                    } else {
                        serde_json::json!(r2(res.up_max_mbps))
                    },
                );
                if let Some(ref up_srv) = res.upload_server {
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
                format_simple_result_ext(
                    res.ping_ms,
                    res.down_mbps,
                    res.up_mbps,
                    res.download_only
                )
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
                    ipv4: None,
                    ipv6: None,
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
                format_csv_result_ext(
                    &tested_at,
                    res.ping_ms,
                    res.down_mbps,
                    res.up_mbps,
                    res.actual_down_mb,
                    res.actual_up_mb,
                    &csv_profile,
                    res.download_only,
                    clean_note.as_deref(),
                    (
                        res.down_min_mbps,
                        res.down_max_mbps,
                        res.up_min_mbps,
                        res.up_max_mbps,
                    ),
                    (
                        res.down_streams,
                        if res.download_only {
                            None
                        } else {
                            res.up_streams
                        },
                    ),
                )
            );
            return 0;
        }
        OutputFormat::Pretty => {}
    }

    let uni = crate::constants::use_unicode();
    let latency_summary = match (res.ping_min_ms, res.ping_max_ms, res.jitter_ms) {
        (Some(min), Some(max), Some(jit)) => {
            format!(
                "{:.1} ms (min {min:.1} / max {max:.1} / jit {jit:.1})",
                res.ping_ms
            )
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
    let down_disp =
        match format_speed_range_compact(res.down_min_mbps, res.down_max_mbps, SpeedUnit::Mbps) {
            Some(rng) => to_ascii(&format!(
                "{:.2} Mbps ({rng} · {:.0} MB)",
                res.down_mbps, res.actual_down_mb
            )),
            None => format!("{:.2} Mbps ({:.0} MB)", res.down_mbps, res.actual_down_mb),
        };
    let up_disp = if res.download_only {
        "skipped (download-only)".to_string()
    } else {
        match format_speed_range_compact(res.up_min_mbps, res.up_max_mbps, SpeedUnit::Mbps) {
            Some(rng) => to_ascii(&format!(
                "{:.2} Mbps ({rng} · {:.0} MB)",
                res.up_mbps, res.actual_up_mb
            )),
            None => format!("{:.2} Mbps ({:.0} MB)", res.up_mbps, res.actual_up_mb),
        }
    };
    summary_lines.extend([
        ("Download", down_disp, "down"),
        (
            "Upload",
            up_disp,
            if res.download_only { "muted" } else { "up" },
        ),
    ]);
    let streams_summary = match (
        res.down_streams,
        if res.download_only {
            None
        } else {
            res.up_streams
        },
    ) {
        (Some(d), Some(u)) => Some(to_ascii(&format!("↓ {d}  ↑ {u}"))),
        (Some(d), None) => Some(to_ascii(&format!("↓ {d}"))),
        (None, Some(u)) => Some(to_ascii(&format!("↑ {u}"))),
        (None, None) => None,
    };
    if let Some(s) = streams_summary {
        summary_lines.push(("Streams", s, "accent"));
    }
    summary_lines.push((
        "Edge",
        format!("{} • {}", final_meta.edge, final_meta.server),
        "accent",
    ));
    if let Some(ref n) = clean_note {
        summary_lines.push(("Note", n.clone(), "white"));
    }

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
        (
            score_col,
            score_txt,
            bs.summary.to_string(),
            to_ascii(&spike_suffix),
        )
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
    let diag_plain = res.gateway.as_ref().map(|gw| to_ascii(&gw.diagnosis));
    let mut notes_plain: Vec<String> = Vec::new();
    if let Some(ref reason) = res.upload_skipped_reason {
        notes_plain.push(to_ascii(reason));
    }
    if let Some(ref up_srv) = res.upload_server {
        notes_plain.push(if privacy {
            "Upload used a cross-host fallback endpoint".to_string()
        } else {
            format!("Upload used cross-host fallback ({up_srv})")
        });
    }
    if let Some(cap_mb) = res.auto_stretched_cap_mb {
        notes_plain.push(format!(
            "High-speed link: auto-stretched cap to {cap_mb} MB (use --max-bytes to limit)"
        ));
    }
    let caution_plain = if !res.saturation.confident {
        res.saturation.warnings.first().map(|w| to_ascii(w))
    } else {
        None
    };

    // Dynamically size box_w (66..=78) so score, diagnosis, and loaded jitter fit cleanly.
    let mut content_max = 62usize;
    if let Some((_, ref s_txt, ref s_sum, ref s_spk)) = score_parts {
        content_max = content_max
            .max(1 + s_txt.chars().count() + 2 + s_sum.chars().count() + s_spk.chars().count() + 1);
    }
    content_max = content_max.max(1 + app_plain.chars().count() + 1);
    if let Some(ref d) = diag_plain {
        content_max = content_max.max(1 + "Diagnosis: ".len() + d.chars().count() + 1);
    }
    if let Some(ref c) = caution_plain {
        content_max = content_max.max(1 + "Caution  : ".len() + c.chars().count() + 1);
    }
    for n in &notes_plain {
        content_max = content_max.max(1 + "Note     : ".len() + n.chars().count() + 1);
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
    for note in &notes_plain {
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
                    out.style(
                        "  Could not launch browser; open the URL above manually.",
                        &["warn"]
                    )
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
        let has_more = crate::update::has_details_beyond_highlights(notes);
        let shown = if has_more {
            crate::update::extract_highlights_section(notes).unwrap_or_else(|| notes.clone())
        } else {
            notes.clone()
        };
        let heading = if info.update_available {
            format!("What's new in {latest_ver}:")
        } else {
            format!("Highlights (v{VERSION}):")
        };
        println!();
        println!("{}", out.style(&format!("  {heading}"), &["white", "bold"]));
        let note_lines: Vec<String> = shown
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(crate::update::format_notes_plain_line)
            .collect();
        let max_lines = 16usize;
        for line in note_lines.iter().take(max_lines) {
            println!("{}", out.style(&format!("  {line}"), &["muted"]));
        }
        if has_more || note_lines.len() > max_lines {
            println!(
                "{}",
                out.style(&format!("  Full changelog: {release_url}"), &["accent"])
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

pub fn run_cli_edit_note(
    row_id: i64,
    note: Option<&str>,
    privacy: bool,
    db_path: &Path,
    as_json: bool,
    no_color: bool,
    theme: &str,
) -> i32 {
    let is_tty = std::io::stdout().is_terminal();
    let use_color = is_tty && !no_color && std::env::var("NO_COLOR").is_err() && !as_json;
    let out = CliPrinter::new(use_color, is_tty, theme);
    let clean = sanitize_run_note(note.unwrap_or(""));
    let clean_opt = (!clean.is_empty()).then(|| clean.clone());

    let store = match HistoryStore::open(db_path) {
        Ok(s) => s,
        Err(e) => {
            if as_json {
                let payload = serde_json::json!({
                    "ok": false,
                    "id": row_id,
                    "error": e.to_string(),
                });
                println!("{}", serde_json::to_string_pretty(&payload).unwrap());
            } else {
                eprintln!(
                    "blip: could not open history DB ({}): {e}",
                    db_path.display()
                );
            }
            return 1;
        }
    };

    match store.update_note(row_id, &clean) {
        Ok(true) => {
            if as_json {
                let payload = serde_json::json!({
                    "ok": true,
                    "id": row_id,
                    "note": clean_opt,
                    "db_path": if privacy { serde_json::Value::Null } else { serde_json::json!(db_path.to_string_lossy()) },
                });
                println!("{}", serde_json::to_string_pretty(&payload).unwrap());
            } else if let Some(ref txt) = clean_opt {
                println!(
                    "{}",
                    out.style(
                        &format!("Updated note on run #{row_id}: \"{txt}\""),
                        &["down"]
                    )
                );
            } else {
                println!(
                    "{}",
                    out.style(&format!("Cleared note on run #{row_id}."), &["accent"])
                );
            }
            0
        }
        Ok(false) => {
            if as_json {
                let payload = serde_json::json!({
                    "ok": false,
                    "id": row_id,
                    "error": format!("run #{row_id} not found"),
                });
                println!("{}", serde_json::to_string_pretty(&payload).unwrap());
            } else {
                eprintln!("blip: run #{row_id} not found in {}", db_path.display());
            }
            1
        }
        Err(e) => {
            if as_json {
                let payload = serde_json::json!({
                    "ok": false,
                    "id": row_id,
                    "error": e.to_string(),
                });
                println!("{}", serde_json::to_string_pretty(&payload).unwrap());
            } else {
                eprintln!("blip: failed to update note on run #{row_id}: {e}");
            }
            1
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run_cli_compare(
    specs: &[String],
    privacy: bool,
    db_path: &Path,
    as_json: bool,
    as_md: bool,
    no_color: bool,
    theme: &str,
    server_filter: Option<&str>,
    unit_override: Option<&str>,
) -> i32 {
    let is_tty = std::io::stdout().is_terminal();
    let use_color = is_tty && !no_color && std::env::var("NO_COLOR").is_err() && !as_json && !as_md;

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
        Err(e) => {
            if as_json {
                let payload = serde_json::json!({
                    "ok": false,
                    "error": format!("Failed to open history database: {e}"),
                });
                println!("{}", serde_json::to_string_pretty(&payload).unwrap());
            } else {
                eprintln!("blip: --compare: failed to open history database: {e}");
            }
            return 1;
        }
    };
    let unit = unit_override
        .and_then(SpeedUnit::parse)
        .unwrap_or(saved_unit);
    let all_rows = filter_history_by_server(&raw_rows, server_filter);
    let (a, b) = match resolve_compare_pair(&all_rows, specs) {
        Ok(pair) => pair,
        Err(err) => {
            if as_json {
                let payload = serde_json::json!({
                    "ok": false,
                    "error": err,
                });
                println!("{}", serde_json::to_string_pretty(&payload).unwrap());
            } else {
                eprintln!("blip: --compare: {err}");
            }
            return 1;
        }
    };
    let report = build_comparison(a, b, privacy, unit);
    if as_json {
        println!("{}", render_compare_json(&report));
    } else if as_md {
        print!("{}", render_compare_markdown(&report));
    } else {
        print!("{}", render_compare_pretty(&report, !use_color, theme));
    }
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
        down_min_mbps: Option<f64>,
        down_max_mbps: Option<f64>,
        up_min_mbps: Option<f64>,
        up_max_mbps: Option<f64>,
        down_mb: f64,
        up_mb: f64,
        download_stream_count: Option<usize>,
        upload_stream_count: Option<usize>,
        iface: Option<String>,
        vpn: Option<String>,
        edge: Option<String>,
        server: Option<String>,
        isp: Option<String>,
        location: Option<String>,
        ip: Option<String>,
        ipv4: Option<String>,
        ipv6: Option<String>,
        note: Option<String>,
    }

    let round1 = |v: Option<f64>| v.map(|x| (x * 10.0).round() / 10.0);
    let formatted: Vec<FormattedRow> = shown_rows
        .iter()
        .map(|r| {
            let (clean_iface, clean_vpn) = split_legacy_iface_vpn(&r.iface, &r.vpn);
            let (v4, v6) = split_stored_public_ips(&r.ip, &r.ip_v6);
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
            let (iface, vpn, edge, server, isp, location, ip, ipv4, ipv6) = if privacy {
                let media = iface_media_type(&clean_iface);
                (
                    if media.is_empty() { None } else { Some(media) },
                    None,
                    None,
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
                    v4,
                    v6,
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
                down_min_mbps: r.down_min_mbps.map(|x| (x * 100.0).round() / 100.0),
                down_max_mbps: r.down_max_mbps.map(|x| (x * 100.0).round() / 100.0),
                up_min_mbps: r.up_min_mbps.map(|x| (x * 100.0).round() / 100.0),
                up_max_mbps: r.up_max_mbps.map(|x| (x * 100.0).round() / 100.0),
                down_mb: (r.down_mb * 10.0).round() / 10.0,
                up_mb: (r.up_mb * 10.0).round() / 10.0,
                download_stream_count: r.download_stream_count,
                upload_stream_count: r.upload_stream_count,
                iface,
                vpn,
                edge,
                server,
                isp,
                location,
                ip,
                ipv4,
                ipv6,
                note: (!r.note.trim().is_empty()).then(|| r.note.clone()),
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
    let has_notes = formatted.iter().any(|r| r.note.is_some());
    let rule_w = if has_notes { 136 } else { 108 };
    println!("{stats_line}");
    println!("{}", out.style(&"─".repeat(rule_w), &["muted"]));

    let header = if has_notes {
        format!(
            "{:>4}  {:<16}  {:>8}  {:>13}  {:>13}  {:>9}  {:<14}  {:<8}  {:<30}  {}",
            "#",
            "Date & Time",
            "Ping",
            "Down",
            "Up",
            "Size(MB)",
            "Interface",
            "VPN",
            "ISP & Location",
            "Note"
        )
    } else {
        format!(
            "{:>4}  {:<16}  {:>8}  {:>13}  {:>13}  {:>9}  {:<14}  {:<8}  {}",
            "#",
            "Date & Time",
            "Ping",
            "Down",
            "Up",
            "Size(MB)",
            "Interface",
            "VPN",
            "ISP & Location"
        )
    };
    println!("{}", out.style(&header, &["muted", "bold"]));
    println!("{}", out.style(&"─".repeat(rule_w), &["muted"]));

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
        if has_notes {
            let mut note_str = item.note.clone().unwrap_or_default();
            if note_str.chars().count() > 26 {
                let cut: String = note_str.chars().take(23).collect();
                note_str = format!("{cut}...");
            }
            println!(
                "{}  {}  {}  {}  {}  {}  {}  {}  {}  {}",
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
                out.style(&format!("{isp_loc:<30}"), &["white"]),
                out.style(&note_str, &["accent"]),
            );
        } else {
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
    }

    println!("{}", out.style(&"─".repeat(rule_w), &["muted"]));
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
    if exec_path.to_string_lossy().chars().any(|c| c.is_control()) {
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
    std::fs::remove_file(&dest).map_err(|e| format!("could not remove {}: {e}", dest.display()))?;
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

#[allow(clippy::too_many_arguments)]
pub fn run_cli_list_servers(
    catalog: &[ServerSpec],
    country: Option<&str>,
    pinned_ids: &[String],
    trusted_only: bool,
    probe_rtt: bool,
    sort: ServerSortArg,
    as_json: bool,
    no_color: bool,
    theme: &str,
) -> i32 {
    let mut filtered = filter_and_sort_servers(catalog, "", pinned_ids, trusted_only);
    if let Some(cc) = country {
        let target = normalize_country_input(cc).unwrap_or_else(|| cc.trim().to_ascii_uppercase());
        filtered.retain(|s| s.country.eq_ignore_ascii_case(&target));
    }

    let rtts = if probe_rtt && !filtered.is_empty() {
        let probe_slice: Vec<ServerSpec> = filtered.iter().take(36).map(|s| (*s).clone()).collect();
        probe_servers_rtt_batch(&probe_slice, Duration::from_millis(1500), 12)
    } else {
        std::collections::HashMap::new()
    };

    match sort {
        ServerSortArg::Default => {}
        ServerSortArg::Rtt => {
            filtered.sort_by(|a, b| {
                let key = |s: &ServerSpec| -> (u8, f64) {
                    match rtts.get(&s.id) {
                        Some(Some(ms)) => (0, *ms),
                        None => (1, 0.0),
                        Some(None) => (2, 0.0),
                    }
                };
                let ka = key(a);
                let kb = key(b);
                ka.0.cmp(&kb.0)
                    .then_with(|| ka.1.partial_cmp(&kb.1).unwrap_or(std::cmp::Ordering::Equal))
            });
        }
        ServerSortArg::Country => {
            filtered.sort_by(|a, b| {
                a.country
                    .to_ascii_lowercase()
                    .cmp(&b.country.to_ascii_lowercase())
                    .then_with(|| {
                        a.name
                            .to_ascii_lowercase()
                            .cmp(&b.name.to_ascii_lowercase())
                    })
            });
        }
        ServerSortArg::Name => {
            filtered.sort_by(|a, b| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            });
        }
    }

    if as_json {
        let items: Vec<serde_json::Value> = filtered
            .iter()
            .map(|s| {
                let mut obj = serde_json::json!({
                    "id": s.id,
                    "name": s.name,
                    "country": s.country,
                    "continent": s.continent,
                    "location": s.location,
                    "provider": s.provider.label(),
                    "trust": s.trust.label(),
                    "capacity": s.capacity,
                    "host": s.host,
                    "ping_url": s.ping_url,
                    "down_url": s.down_url,
                    "up_url": s.up_url,
                    "pinned": is_server_pinned(pinned_ids, &s.id),
                    "download_only": s.is_download_only(),
                });
                if probe_rtt {
                    obj["rtt_ms"] = match rtts.get(&s.id).copied().flatten() {
                        Some(ms) => serde_json::json!(ms),
                        None => serde_json::Value::Null,
                    };
                }
                obj
            })
            .collect();
        let payload = serde_json::json!({
            "version": VERSION,
            "trusted_only": trusted_only,
            "count": items.len(),
            "servers": items,
        });
        println!("{}", serde_json::to_string_pretty(&payload).unwrap());
        return 0;
    }

    let is_tty = std::io::stdout().is_terminal();
    let use_color = is_tty && !no_color && std::env::var("NO_COLOR").is_err();
    let out = CliPrinter::new(use_color, is_tty, theme);

    if filtered.is_empty() {
        println!("{}", out.style("No matching servers found.", &["muted"]));
        return 0;
    }

    if probe_rtt {
        let header = format!(
            "{:<3}  {:<18}  {:<6}  {:<9}  {:<10}  {:<7}  {:>9}  {:<22}  {}",
            "Pin", "ID", "CC", "Trust", "Provider", "Link", "RTT", "Name", "Host"
        );
        println!("{}", out.style(&header, &["muted", "bold"]));
        println!("{}", out.style(&"─".repeat(118), &["muted"]));
    } else {
        let header = format!(
            "{:<3}  {:<18}  {:<6}  {:<9}  {:<10}  {:<7}  {:<24}  {}",
            "Pin", "ID", "CC", "Trust", "Provider", "Link", "Name", "Host"
        );
        println!("{}", out.style(&header, &["muted", "bold"]));
        println!("{}", out.style(&"─".repeat(108), &["muted"]));
    }

    for s in &filtered {
        let pin_mark = if is_server_pinned(pinned_ids, &s.id) {
            "*"
        } else {
            ""
        };
        let trust_col = match s.trust {
            TrustTier::Verified => "down",
            TrustTier::Custom => "accent",
            TrustTier::Community => "muted",
        };
        let link_str: String = s.link_label().chars().take(7).collect();
        let link_col = if link_str == "--" {
            "muted"
        } else if link_str.eq_ignore_ascii_case("anycast") {
            "accent"
        } else {
            "down"
        };
        let mut name_disp: String = s
            .name
            .chars()
            .take(if probe_rtt { 22 } else { 24 })
            .collect();
        if s.is_download_only() && name_disp.chars().count() <= 17 {
            name_disp.push_str(" [DL]");
        }
        if probe_rtt {
            let (rtt_cell, rtt_col) = match rtts.get(&s.id) {
                Some(Some(ms)) => (format!("{ms:>6.1} ms"), "down"),
                Some(None) => (format!("{:>9}", "offline"), "warn"),
                None => (format!("{:>9}", "--"), "muted"),
            };
            println!(
                "{}  {}  {}  {}  {}  {}  {}  {}  {}",
                out.style(&format!("{pin_mark:<3}"), &["warn", "bold"]),
                out.style(
                    &format!("{:<18}", s.id.chars().take(18).collect::<String>()),
                    &["accent", "bold"]
                ),
                out.style(&format!("{:<6}", s.country), &["warn"]),
                out.style(&format!("{:<9}", s.trust.label()), &[trust_col]),
                out.style(&format!("{:<10}", s.provider.label()), &["muted"]),
                out.style(&format!("{link_str:<7}"), &[link_col]),
                out.style(&rtt_cell, &[rtt_col]),
                out.style(&format!("{name_disp:<22}"), &["white"]),
                out.style(&s.host, &["muted"]),
            );
        } else {
            println!(
                "{}  {}  {}  {}  {}  {}  {}  {}",
                out.style(&format!("{pin_mark:<3}"), &["warn", "bold"]),
                out.style(
                    &format!("{:<18}", s.id.chars().take(18).collect::<String>()),
                    &["accent", "bold"]
                ),
                out.style(&format!("{:<6}", s.country), &["warn"]),
                out.style(&format!("{:<9}", s.trust.label()), &[trust_col]),
                out.style(&format!("{:<10}", s.provider.label()), &["muted"]),
                out.style(&format!("{link_str:<7}"), &[link_col]),
                out.style(&format!("{name_disp:<24}"), &["white"]),
                out.style(&s.host, &["muted"]),
            );
        }
    }
    0
}

#[allow(clippy::too_many_arguments)]
pub fn run_cli_server_add(
    name: Option<&str>,
    url: Option<&str>,
    id: Option<&str>,
    country: Option<&str>,
    kind_hint: ServerKindHint,
    up_url: Option<&str>,
    ping_url: Option<&str>,
    token: Option<&str>,
    capacity: Option<&str>,
    allow_network_probe: bool,
    as_json: bool,
    no_color: bool,
    theme: &str,
) -> i32 {
    let fail = |msg: &str| -> i32 {
        if as_json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "ok": false,
                    "error": msg,
                }))
                .unwrap()
            );
        } else {
            eprintln!("blip: --server-add: {msg}");
        }
        2
    };

    let Some(name_str) = name.map(str::trim).filter(|s| !s.is_empty()) else {
        return fail("--name <NAME> is required");
    };
    let Some(url_str) = url.map(str::trim).filter(|s| !s.is_empty()) else {
        return fail("--url <URL> is required (must start with https:// or http://)");
    };

    let resolved_provider = match kind_hint {
        ServerKindHint::Http => ProviderKind::StaticHttp,
        ServerKindHint::LibreSpeed => ProviderKind::LibreSpeed,
        ServerKindHint::Blip => ProviderKind::Blip,
        ServerKindHint::Auto => {
            if is_static_file_url(url_str) {
                ProviderKind::StaticHttp
            } else if allow_network_probe {
                detect_url_provider(url_str, token, Duration::from_secs(2))
            } else {
                ProviderKind::LibreSpeed
            }
        }
    };

    let entry = CustomServerEntry {
        id: id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        name: name_str.to_string(),
        country: country
            .and_then(normalize_country_input)
            .or_else(|| {
                country
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_ascii_uppercase())
            })
            .unwrap_or_else(|| "CUSTOM".to_string()),
        location: None,
        kind: Some(resolved_provider.label().to_string()),
        url: if resolved_provider == ProviderKind::StaticHttp {
            None
        } else {
            Some(url_str.to_string())
        },
        down_url: if resolved_provider == ProviderKind::StaticHttp {
            Some(url_str.to_string())
        } else {
            None
        },
        up_url: up_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        ping_url: ping_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        token: token
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        capacity: capacity
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
    };

    let spec = custom_entries_to_specs(std::slice::from_ref(&entry))
        .into_iter()
        .next()
        .expect("single custom entry converts to ServerSpec");
    let rtt_ms = if allow_network_probe {
        probe_server_rtt_ms(&spec, Duration::from_secs(2))
    } else {
        None
    };

    match upsert_custom_server(None, entry) {
        Ok((dest, _)) => {
            if as_json {
                let payload = serde_json::json!({
                    "ok": true,
                    "action": "add",
                    "path": dest.to_string_lossy(),
                    "server": {
                        "id": spec.id,
                        "name": spec.name,
                        "country": spec.country,
                        "provider": spec.provider.label(),
                        "trust": spec.trust.label(),
                        "host": spec.host,
                        "ping_url": spec.ping_url,
                        "down_url": spec.down_url,
                        "up_url": spec.up_url,
                        "download_only": spec.is_download_only(),
                    },
                    "rtt_ms": rtt_ms,
                });
                println!("{}", serde_json::to_string_pretty(&payload).unwrap());
            } else {
                let is_tty = std::io::stdout().is_terminal();
                let use_color = is_tty && !no_color && std::env::var("NO_COLOR").is_err();
                let out = CliPrinter::new(use_color, is_tty, theme);
                let rtt_note = match rtt_ms {
                    Some(ms) => format!(" ({ms:.1} ms)"),
                    None if allow_network_probe => " (probe unreachable)".to_string(),
                    None => String::new(),
                };
                let dl_note = if spec.is_download_only() {
                    " [download-only]"
                } else {
                    ""
                };
                println!(
                    "{}",
                    out.style(
                        &format!(
                            "Saved custom server '{}' (id: {}, kind: {}){}{} -> {}",
                            spec.name,
                            spec.id,
                            spec.provider.label(),
                            dl_note,
                            rtt_note,
                            dest.display()
                        ),
                        &["down", "bold"]
                    )
                );
            }
            0
        }
        Err(e) => fail(&e),
    }
}

pub fn run_cli_server_remove(id_or_name: &str, as_json: bool, no_color: bool, theme: &str) -> i32 {
    match remove_custom_server(None, id_or_name) {
        Ok((dest, _, true)) => {
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "ok": true,
                        "action": "remove",
                        "id": id_or_name.trim(),
                        "path": dest.to_string_lossy(),
                    }))
                    .unwrap()
                );
            } else {
                let is_tty = std::io::stdout().is_terminal();
                let use_color = is_tty && !no_color && std::env::var("NO_COLOR").is_err();
                let out = CliPrinter::new(use_color, is_tty, theme);
                println!(
                    "{}",
                    out.style(
                        &format!(
                            "Removed custom server '{}' from {}",
                            id_or_name.trim(),
                            dest.display()
                        ),
                        &["down", "bold"]
                    )
                );
            }
            0
        }
        Ok((_, _, false)) => {
            let msg = format!("custom server '{}' not found in config", id_or_name.trim());
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "ok": false,
                        "error": msg,
                    }))
                    .unwrap()
                );
            } else {
                eprintln!("blip: {msg}");
            }
            1
        }
        Err(e) => {
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "ok": false,
                        "error": e,
                    }))
                    .unwrap()
                );
            } else {
                eprintln!("blip: --server-remove: {e}");
            }
            1
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run_cli_server_pin(
    id_or_name: &str,
    pin: bool,
    catalog: &[ServerSpec],
    db_path: &Path,
    as_json: bool,
    no_color: bool,
    theme: &str,
) -> i32 {
    let q = id_or_name.trim();
    if q.is_empty() {
        eprintln!("blip: server ID must not be empty");
        return 2;
    }
    let resolved_id = if pin {
        match crate::servers::resolve_server(Some(q), None, catalog) {
            Ok(srv) => srv.id,
            Err(err) => {
                if as_json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "ok": false,
                            "error": err,
                        }))
                        .unwrap()
                    );
                } else {
                    eprintln!("blip: {err}");
                }
                return 1;
            }
        }
    } else {
        catalog
            .iter()
            .find(|s| {
                s.id.eq_ignore_ascii_case(q)
                    || s.name.eq_ignore_ascii_case(q)
                    || s.host.eq_ignore_ascii_case(q)
            })
            .map(|s| s.id.clone())
            .unwrap_or_else(|| q.to_ascii_lowercase())
    };

    let store = match HistoryStore::open(db_path) {
        Ok(s) => s,
        Err(e) => {
            let msg = format!("could not open preferences DB {}: {e}", db_path.display());
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "ok": false,
                        "error": msg,
                    }))
                    .unwrap()
                );
            } else {
                eprintln!("blip: {msg}");
            }
            return 1;
        }
    };

    let mut pins = parse_pinned_servers(store.get_pref("pinned_servers").as_deref());
    if pin {
        if !is_server_pinned(&pins, &resolved_id) {
            pins.push(resolved_id.to_ascii_lowercase());
        }
    } else {
        pins.retain(|p| !p.eq_ignore_ascii_case(&resolved_id));
    }
    let _ = store.set_pref("pinned_servers", &serialize_pinned_servers(&pins));

    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "ok": true,
                "action": if pin { "pin" } else { "unpin" },
                "id": resolved_id,
                "pinned_servers": pins,
            }))
            .unwrap()
        );
    } else {
        let is_tty = std::io::stdout().is_terminal();
        let use_color = is_tty && !no_color && std::env::var("NO_COLOR").is_err();
        let out = CliPrinter::new(use_color, is_tty, theme);
        let verb = if pin { "Pinned" } else { "Unpinned" };
        println!(
            "{}",
            out.style(&format!("{verb} server '{resolved_id}'"), &["down", "bold"])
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
