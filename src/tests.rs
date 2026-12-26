use rusqlite::Connection;
use tempfile::TempDir;

use crate::config::{load_config, resolve_settings, CliOverrides};
use crate::constants::{
    build_logo_lines, format_edge_node, parse_colo_info, render_sparkline, render_thick_bar,
    set_unicode, split_legacy_iface_vpn, to_ascii,
};
use crate::doctor::run_doctor;
use crate::history::HistoryStore;
use crate::theme::{next_theme, normalize_theme_name};
use crate::update::{
    channel_label, is_newer, parse_update_interval, parse_version, remember_update_prompt,
    should_auto_prompt_update, update_badge_text, upgrade_command, UpdateInfo,
};

#[test]
fn test_parse_colo_info_variants() {
    let (code, disp) = parse_colo_info(None);
    assert_eq!(code, "--");
    assert_eq!(disp, "Detecting...");

    let json_val: serde_json::Value =
        serde_json::json!({"iata": "hyd", "city": "Hyderabad", "cca2": "in"});
    let (code, disp) = parse_colo_info(Some(&json_val));
    assert_eq!(code, "HYD");
    assert_eq!(disp, "HYD (Hyderabad, IN)");

    let s_val = serde_json::Value::String("SIN".to_string());
    let (code, disp) = parse_colo_info(Some(&s_val));
    assert_eq!(code, "SIN");
    assert_eq!(disp, "SIN (Singapore, SG)");

    assert_eq!(format_edge_node("HYD", true), "░░░ (░░░░░░░░░░)");
}

#[test]
fn test_split_legacy_iface_vpn() {
    let (iface, vpn) = split_legacy_iface_vpn("Wi-Fi (en0) + VPN(utun0)", "");
    assert_eq!(iface, "Wi-Fi (en0)");
    assert_eq!(vpn, "utun0");

    let (iface2, vpn2) = split_legacy_iface_vpn("Ethernet (eth0)", "wg0");
    assert_eq!(iface2, "Ethernet (eth0)");
    assert_eq!(vpn2, "wg0");
}

#[test]
fn test_unicode_and_ascii_rendering() {
    set_unicode(true);
    let bar_u = render_thick_bar(10, 0.5);
    assert_eq!(bar_u.chars().count(), 10);
    assert!(bar_u.contains('█'));

    let spark_u = render_sparkline(&[10.0, 20.0, 30.0, 40.0], Some(40.0), 0.0);
    assert_eq!(spark_u.chars().count(), 2);

    set_unicode(false);
    let bar_a = render_thick_bar(10, 0.5);
    assert_eq!(bar_a, "#####-----");
    assert_eq!(to_ascii("╭─●─♥─🔒─╮"), "+-*-<3-[LOCK]-+");
    let logo_a = build_logo_lines("●");
    assert_eq!(logo_a.len(), 5);
    assert!(logo_a[0].contains('*'));
    set_unicode(true);
}

#[test]
fn test_theme_helpers() {
    assert_eq!(normalize_theme_name("  DRACULA "), "dracula");
    assert_eq!(normalize_theme_name("nonexistent"), "default");
    assert_eq!(next_theme("default"), "catppuccin");
    assert_eq!(next_theme("solarized-light"), "default");
}

#[test]
fn test_config_load_and_resolve() {
    let dir = TempDir::new().unwrap();
    let cfg_path = dir.path().join("config.json");
    std::fs::write(
        &cfg_path,
        r#"{
            "size": 50,
            "privacy": true,
            "color": false,
            "unicode": false,
            "theme": "nord",
            "update_interval": "6h",
            "unknown_key": 123
        }"#,
    )
    .unwrap();

    let (cfg, issues) = load_config(Some(&cfg_path));
    assert_eq!(cfg.size, Some(50));
    assert_eq!(cfg.privacy, Some(true));
    assert_eq!(cfg.color, Some(false));
    assert_eq!(cfg.unicode, Some(false));
    assert_eq!(cfg.theme.as_deref(), Some("nord"));
    assert_eq!(cfg.update_interval.as_deref(), Some("6h"));
    assert_eq!(issues.len(), 1);

    let cli = CliOverrides {
        size: Some(100),
        privacy: Some(false),
        ..Default::default()
    };
    let resolved = resolve_settings(&cli, &cfg);
    assert_eq!(resolved.size, 100);
    assert!(!resolved.privacy);
    assert!(resolved.no_color);
    assert!(!resolved.unicode);
    assert_eq!(resolved.theme, "nord");
}

#[test]
fn test_history_store_crud_and_migration() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("history.db");

    // Create legacy minimal table first
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "CREATE TABLE results (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                tested_at TEXT NOT NULL,
                ping_ms REAL NOT NULL,
                download_mbps REAL NOT NULL,
                upload_mbps REAL NOT NULL
            )",
            [],
        )
        .unwrap();
    }

    let store = HistoryStore::open(&db_path).unwrap();
    store
        .save(
            12.34,
            150.567,
            45.123,
            "TestISP",
            "Bengaluru, IN",
            "1.2.3.4",
            "Wi-Fi (en0)",
            "",
            25.0,
            10.0,
            "BLR (Bengaluru, IN)",
            "hetzner-nbg1",
        )
        .unwrap();

    assert_eq!(store.count().unwrap(), 1);
    let rows = store.fetch_all().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].ping_ms, 12.3);
    assert_eq!(rows[0].download_mbps, 150.57);
    assert_eq!(rows[0].isp, "TestISP");
    assert_eq!(rows[0].server, "hetzner-nbg1");

    store.delete(rows[0].id).unwrap();
    assert_eq!(store.count().unwrap(), 0);

    // Preferences persistence across reopen
    assert_eq!(store.get_pref("theme"), None);
    store.set_pref("theme", "catppuccin").unwrap();
    store.set_pref("privacy", "true").unwrap();
    store.set_pref("theme", "nord").unwrap();
    drop(store);

    let reopened = HistoryStore::open(&db_path).unwrap();
    assert_eq!(reopened.get_pref("theme").as_deref(), Some("nord"));
    assert_eq!(reopened.get_pref("privacy").as_deref(), Some("true"));
}

#[test]
fn test_update_version_and_prompt_logic() {
    assert!(parse_version("v0.6.0") > parse_version("v0.6.0-rc1"));
    assert!(is_newer("v0.7.0", "0.6.0"));
    assert!(!is_newer("v0.6.0", "0.6.0"));
    assert_eq!(parse_update_interval(Some("15m")), 900);
    assert_eq!(parse_update_interval(Some("0")), 0);
    assert_eq!(parse_update_interval(Some("bad")), 86400);

    let dir = TempDir::new().unwrap();
    let cache_path = dir.path().join("update.json");
    remember_update_prompt("v0.7.0", false, &cache_path);

    let info = UpdateInfo {
        installed: "0.6.0".to_string(),
        latest: Some("v0.7.0".to_string()),
        url: Some("https://example.com".to_string()),
        notes: None,
        update_available: true,
        checked_at: Some(100),
        stale: false,
        cached: true,
        prompted: Some("v0.7.0".to_string()),
        remind: false,
        error: None,
    };
    assert_eq!(
        update_badge_text(Some(&info)),
        "↑ v0.7.0 available · [U] upgrade"
    );
    assert!(!should_auto_prompt_update(
        Some(&info),
        false,
        false,
        false,
        30,
        100
    ));

    let mut info_remind = info.clone();
    info_remind.remind = true;
    assert!(should_auto_prompt_update(
        Some(&info_remind),
        false,
        false,
        false,
        30,
        100
    ));
    assert!(!should_auto_prompt_update(
        Some(&info_remind),
        false,
        true,
        false,
        30,
        100
    ));
    assert_eq!(channel_label("npm"), "npm");
    assert_eq!(upgrade_command("npm"), "npm install -g @picogeeks/blip-speedtest@latest");
    assert_eq!(upgrade_command("cargo"), "cargo install blip-speedtest --force");
    assert_eq!(upgrade_command("homebrew"), "brew upgrade blip-speedtest");
    assert_eq!(upgrade_command("aur"), "yay -Syu blip-speedtest-bin");
}

#[test]
fn test_doctor_offline() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("history.db");
    let (cfg, issues) = load_config(Some(&dir.path().join("missing.json")));
    let code = run_doctor(&db_path, &cfg, &issues, true, true, true);
    assert_eq!(code, 0);
}

#[test]
fn test_man_page_renders_and_parses() {
    use crate::cli::{render_man_page, CliArgs};
    use crate::constants::VERSION;
    use clap::Parser;

    let args = CliArgs::try_parse_from(["blip", "--man"]).unwrap();
    assert!(args.man);

    let page = render_man_page();
    assert!(!page.contains("@VERSION@"));
    assert!(page.contains(&format!("blip {VERSION}")));
    assert!(page.contains(".SH NAME"));
    assert!(page.contains(".SH OPTIONS"));
    assert!(page.contains(".SH TUI KEYBINDINGS"));
    assert!(page.contains("\\-\\-man"));
    assert!(page.contains("\\-\\-doctor"));
    assert!(page.contains("\\-\\-privacy"));
    assert!(page.contains("\\-\\-cli"));
    assert!(page.contains("\\-\\-simple"));
    assert!(page.contains("\\-\\-csv"));
    assert!(page.contains("\\-\\-format"));
}

#[test]
fn test_cli_format_flags_and_formatters() {
    use crate::cli::{
        format_csv_result, format_simple_result, resolve_cli_format, CliArgs, OutputFormat,
        ProfileFields,
    };
    use clap::Parser;

    assert!(CliArgs::try_parse_from(["blip", "--run"]).is_err());

    let cli = CliArgs::try_parse_from(["blip", "--cli"]).unwrap();
    assert!(cli.cli);
    assert_eq!(resolve_cli_format(&cli), OutputFormat::Pretty);

    let simple = CliArgs::try_parse_from(["blip", "--simple"]).unwrap();
    assert_eq!(resolve_cli_format(&simple), OutputFormat::Simple);

    let csv = CliArgs::try_parse_from(["blip", "--csv"]).unwrap();
    assert_eq!(resolve_cli_format(&csv), OutputFormat::Csv);

    let json = CliArgs::try_parse_from(["blip", "--json"]).unwrap();
    assert_eq!(resolve_cli_format(&json), OutputFormat::Json);

    let fmt = CliArgs::try_parse_from(["blip", "--cli", "--format", "csv"]).unwrap();
    assert_eq!(resolve_cli_format(&fmt), OutputFormat::Csv);

    assert_eq!(
        format_simple_result(14.23, 245.678, 89.1),
        "Ping: 14.2 ms\nDownload: 245.68 Mbps\nUpload: 89.10 Mbps"
    );

    let profile = ProfileFields {
        isp: "Acme \"Fiber\" ISP".to_string(),
        location: "City, CC".to_string(),
        ip: "203.0.113.10".to_string(),
        lan_ip: "192.0.2.20".to_string(),
        iface: "Wi-Fi (en0)".to_string(),
        vpn: String::new(),
        edge: "DEL (New Delhi, IN)".to_string(),
        server: "speed.cloudflare.com".to_string(),
        protocol: "HTTP/1.1".to_string(),
    };
    let csv_out = format_csv_result("2026-12-16 02:20", 14.2, 245.67, 89.12, 25.0, 10.0, &profile);
    let lines: Vec<&str> = csv_out.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].starts_with("tested_at,ping_ms,download_mbps,upload_mbps"));
    assert!(lines[1].contains("\"Acme \"\"Fiber\"\" ISP\",\"City, CC\""));
}

#[test]
fn test_desktop_entry_install_and_uninstall() {
    use crate::cli::{
        desktop_icon_path, install_desktop_entry, render_desktop_entry, uninstall_desktop_entry,
        CliArgs,
    };
    use clap::Parser;
    use std::path::Path;

    let rendered = render_desktop_entry(Path::new("/usr/local/bin/blip"));
    assert!(rendered.contains("Type=Application"));
    assert!(rendered.contains("Terminal=true"));
    assert!(rendered.contains("Icon=blip"));
    assert!(rendered.contains("Exec=/usr/local/bin/blip"));

    let quoted = render_desktop_entry(Path::new("/tmp/my dir/blip"));
    assert!(quoted.contains("Exec=\"/tmp/my dir/blip\""));

    let special = render_desktop_entry(Path::new("/tmp/a$b`c%f/blip"));
    assert!(special.contains(r#"Exec="/tmp/a\$b\`c%%f/blip""#));

    let dir = TempDir::new().unwrap();
    let app_dir = dir.path().join("applications");
    assert!(install_desktop_entry(Some(&app_dir), Some(Path::new("/tmp/bad\nExec=id/blip"))).is_err());
    let installed =
        install_desktop_entry(Some(&app_dir), Some(Path::new("/usr/local/bin/blip"))).unwrap();
    assert_eq!(installed, app_dir.join("blip.desktop"));
    assert!(installed.exists());
    let icon_file = desktop_icon_path(Some(&app_dir));
    assert!(icon_file.exists());

    let removed = uninstall_desktop_entry(Some(&app_dir)).unwrap();
    assert_eq!(removed.as_deref(), Some(installed.as_path()));
    assert!(!installed.exists());
    assert!(!icon_file.exists());
    assert_eq!(uninstall_desktop_entry(Some(&app_dir)).unwrap(), None);

    let inst_cli = CliArgs::try_parse_from(["blip", "--install-desktop"]).unwrap();
    assert!(inst_cli.install_desktop);
    let uninst_cli = CliArgs::try_parse_from(["blip", "--uninstall-desktop"]).unwrap();
    assert!(uninst_cli.uninstall_desktop);
}

#[test]
fn test_server_catalog_and_resolution() {
    use crate::cli::CliArgs;
    use crate::servers::{
        builtin_servers, filter_servers, load_server_catalog, parse_librespeed_json,
        resolve_server, ProviderKind,
    };
    use clap::Parser;

    let sample = r#"[
        {
            "id": 42,
            "name": "Brussels, Belgium (BE)",
            "server": "//speed.example.be/backend/",
            "dlURL": "garbage.php",
            "ulURL": "empty.php",
            "pingURL": "empty.php"
        },
        {
            "id": 99,
            "name": "Plain HTTP",
            "server": "http://insecure.example.com/"
        }
    ]"#;
    let parsed = parse_librespeed_json(sample);
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].id, "ls-42");
    assert_eq!(parsed[0].country, "BE");
    assert_eq!(parsed[0].provider, ProviderKind::LibreSpeed);
    assert_eq!(
        parsed[0].down_url,
        "https://speed.example.be/backend/garbage.php"
    );

    let dir = TempDir::new().unwrap();
    let cache = dir.path().join("servers.json");
    std::fs::write(&cache, sample).unwrap();
    let catalog = load_server_catalog(&cache, false);
    assert!(catalog.len() > builtin_servers().len());

    let by_cc = resolve_server(None, Some("be"), &catalog).unwrap();
    assert_eq!(by_cc.id, "ls-42");

    let by_id = resolve_server(Some("hetzner-nbg1"), None, &catalog).unwrap();
    assert_eq!(by_id.country, "DE");

    let custom = resolve_server(Some("https://speed.example.org/100MB.bin"), None, &catalog)
        .unwrap();
    assert_eq!(custom.host, "speed.example.org");
    assert_eq!(custom.provider, ProviderKind::StaticHttp);

    assert!(resolve_server(None, Some("ZZ"), &catalog).is_err());
    assert_eq!(filter_servers(&catalog, "brussels").len(), 1);

    let cli = CliArgs::try_parse_from([
        "blip",
        "--list-servers",
        "--country",
        "BE",
        "--server",
        "ls-42",
    ])
    .unwrap();
    assert!(cli.list_servers);
    assert_eq!(cli.country.as_deref(), Some("BE"));
    assert_eq!(cli.server.as_deref(), Some("ls-42"));
}

#[test]
fn test_generic_country_urls_and_custom_config_servers() {
    use crate::config::load_config;
    use crate::servers::{
        load_server_catalog_with_custom, normalize_country_input, resolve_server, ProviderKind,
    };

    assert_eq!(normalize_country_input("Germany").as_deref(), Some("DE"));
    assert_eq!(normalize_country_input("India").as_deref(), Some("IN"));
    assert_eq!(normalize_country_input("Indonesia").as_deref(), Some("ID"));
    assert_eq!(normalize_country_input("be").as_deref(), Some("BE"));
    assert_eq!(normalize_country_input("Atlantis"), None);

    let dir = TempDir::new().unwrap();
    let cfg_path = dir.path().join("config.json");
    std::fs::write(
        &cfg_path,
        r#"{
            "server": "Office LibreSpeed",
            "country": "Germany",
            "servers": [
                { "name": "Office LibreSpeed", "country": "Germany", "url": "https://speed.office.local/" },
                { "name": "NAS File", "country": "US", "type": "http", "down_url": "https://nas.local/100MB.bin" },
                { "name": "Bad Entry", "url": "ftp://invalid" }
            ]
        }"#,
    )
    .unwrap();
    let (cfg, issues) = load_config(Some(&cfg_path));
    assert_eq!(cfg.servers.len(), 2);
    assert_eq!(issues.len(), 1);

    let cache = dir.path().join("servers.json");
    let catalog = load_server_catalog_with_custom(&cache, false, &cfg.servers);
    assert_eq!(catalog[0].name, "Office LibreSpeed");
    assert_eq!(catalog[0].country, "DE");
    assert_eq!(catalog[0].provider, ProviderKind::LibreSpeed);
    assert_eq!(catalog[1].name, "NAS File");
    assert_eq!(catalog[1].provider, ProviderKind::StaticHttp);

    // Resolve by country name prefers user's custom server first
    let by_name = resolve_server(None, Some("Germany"), &catalog).unwrap();
    assert_eq!(by_name.name, "Office LibreSpeed");

    // Resolve by bare host & LibreSpeed base URL
    let by_host = resolve_server(Some("nbg1-speed.hetzner.com"), None, &catalog).unwrap();
    assert_eq!(by_host.id, "hetzner-nbg1");

    let ls_url = resolve_server(Some("https://speed.example.org/"), None, &catalog).unwrap();
    assert_eq!(ls_url.provider, ProviderKind::LibreSpeed);
    assert_eq!(ls_url.down_url, "https://speed.example.org/garbage.php");
    assert_eq!(ls_url.id, "speed.example.org");
}

#[test]
fn test_compute_latency_stats() {
    use crate::engine::compute_latency_stats;

    assert!(compute_latency_stats(&[], 5).is_none());

    let (med, min, max, jit, loss) = compute_latency_stats(&[10.0], 0).unwrap();
    assert!((med - 10.0).abs() < 1e-6);
    assert!((min - 10.0).abs() < 1e-6);
    assert!((max - 10.0).abs() < 1e-6);
    assert!((jit - 0.0).abs() < 1e-6);
    assert!((loss - 0.0).abs() < 1e-6);

    // Consecutive diffs: |20-10|=10, |15-20|=5, |25-15|=10 -> avg = 25/3
    // Sorted: [10, 15, 20, 25] -> even-length median = (15 + 20) / 2 = 17.5
    let (med, min, max, jit, loss) =
        compute_latency_stats(&[10.0, 20.0, 15.0, 25.0], 1).unwrap();
    assert!((med - 17.5).abs() < 1e-6);
    assert!((min - 10.0).abs() < 1e-6);
    assert!((max - 25.0).abs() < 1e-6);
    assert!((jit - (25.0 / 3.0)).abs() < 1e-6);
    assert!((loss - 20.0).abs() < 1e-6);
}

#[test]
fn test_extract_ping_host_and_parse_icmp_loss() {
    use crate::engine::{extract_ping_host, parse_icmp_packet_loss};

    assert_eq!(
        extract_ping_host("speed.cloudflare.com").as_deref(),
        Some("speed.cloudflare.com")
    );
    assert_eq!(
        extract_ping_host("https://nbg1-speed.hetzner.com:443/100MB.bin").as_deref(),
        Some("nbg1-speed.hetzner.com")
    );
    assert_eq!(
        extract_ping_host("http://[::1]:8080/ping").as_deref(),
        Some("::1")
    );
    assert_eq!(extract_ping_host("   "), None);
    assert_eq!(extract_ping_host("-f"), None);
    assert_eq!(extract_ping_host("https://-i0/ping"), None);
    assert_eq!(extract_ping_host("https://user@127.0.0.1/ping"), None);
    assert_eq!(extract_ping_host(&"a".repeat(254)), None);
    assert!(extract_ping_host(&"a".repeat(253)).is_some());

    // macOS / FreeBSD format
    let mac_out = "10 packets transmitted, 9 packets received, 10.0% packet loss\n";
    assert_eq!(parse_icmp_packet_loss(mac_out), Some(10.0));

    // Linux iputils format
    let linux_out = "10 packets transmitted, 10 received, 0% packet loss, time 1805ms\n";
    assert_eq!(parse_icmp_packet_loss(linux_out), Some(0.0));

    // Total loss
    let total_loss = "10 packets transmitted, 0 received, 100% packet loss, time 2000ms\n";
    assert_eq!(parse_icmp_packet_loss(total_loss), Some(100.0));

    // Unparseable / empty
    assert_eq!(parse_icmp_packet_loss("ping: cannot resolve host"), None);
}

#[test]
fn test_history_store_migrates_legacy_db_without_delay_columns() {
    use crate::history::{DelayMetrics, HistoryStore};

    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("legacy.db");

    // Simulate pre-0.8.0 results table without the new delay/loss/loaded-jitter columns.
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE results (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                tested_at TEXT NOT NULL,
                ping_ms REAL NOT NULL,
                download_mbps REAL NOT NULL,
                upload_mbps REAL NOT NULL,
                isp TEXT DEFAULT 'Unknown',
                location TEXT DEFAULT 'Unknown',
                ip TEXT DEFAULT '',
                iface TEXT DEFAULT 'Unknown',
                vpn TEXT DEFAULT '',
                down_mb REAL DEFAULT 25.0,
                up_mb REAL DEFAULT 10.0,
                edge TEXT DEFAULT '--',
                server TEXT DEFAULT 'cloudflare'
            );
            INSERT INTO results (tested_at, ping_ms, download_mbps, upload_mbps, isp)
            VALUES ('2026-12-01 10:00', 18.5, 250.0, 50.0, 'Legacy ISP');",
        )
        .unwrap();
    }

    let store = HistoryStore::open(&db_path).unwrap();
    let legacy_rows = store.fetch_all().unwrap();
    assert_eq!(legacy_rows.len(), 1);
    assert_eq!(legacy_rows[0].isp, "Legacy ISP");
    assert_eq!(legacy_rows[0].jitter_ms, None);
    assert_eq!(legacy_rows[0].packet_loss_pct, None);
    assert_eq!(legacy_rows[0].ping_min_ms, None);
    assert_eq!(legacy_rows[0].ping_max_ms, None);
    assert_eq!(legacy_rows[0].loss_source, None);
    assert_eq!(legacy_rows[0].down_latency_ms, None);
    assert_eq!(legacy_rows[0].up_latency_ms, None);
    assert_eq!(legacy_rows[0].down_lat_jitter_ms, None);
    assert_eq!(legacy_rows[0].up_lat_jitter_ms, None);

    // Save a new row with full delay/loss/loaded metrics.
    let metrics = DelayMetrics {
        jitter_ms: Some(1.44),
        packet_loss_pct: Some(0.0),
        ping_min_ms: Some(16.12),
        ping_max_ms: Some(22.88),
        loss_source: Some("icmp".to_string()),
        down_latency_ms: Some(34.26),
        up_latency_ms: Some(49.71),
        down_lat_jitter_ms: Some(4.26),
        up_lat_jitter_ms: Some(6.81),
        ..Default::default()
    };
    store
        .save_with_metrics(
            18.2,
            300.0,
            60.0,
            "Test ISP",
            "City",
            "1.2.3.4",
            "Wi-Fi (en0)",
            "",
            50.0,
            20.0,
            "SIN (Singapore, SG)",
            "cloudflare",
            &metrics,
        )
        .unwrap();

    let all_rows = store.fetch_all().unwrap();
    assert_eq!(all_rows.len(), 2);
    assert_eq!(all_rows[0].jitter_ms, Some(1.4));
    assert_eq!(all_rows[0].packet_loss_pct, Some(0.0));
    assert_eq!(all_rows[0].ping_min_ms, Some(16.1));
    assert_eq!(all_rows[0].ping_max_ms, Some(22.9));
    assert_eq!(all_rows[0].loss_source.as_deref(), Some("icmp"));
    assert_eq!(all_rows[0].down_latency_ms, Some(34.3));
    assert_eq!(all_rows[0].up_latency_ms, Some(49.7));
    assert_eq!(all_rows[0].down_lat_jitter_ms, Some(4.3));
    assert_eq!(all_rows[0].up_lat_jitter_ms, Some(6.8));
}

#[test]
fn test_check_expected_edge_and_history_server_filter() {
    use crate::cli::{check_expected_edge, filter_history_by_server};
    use crate::history::HistoryRow;

    assert_eq!(check_expected_edge(None, "BOM"), (None, None));
    assert_eq!(check_expected_edge(Some("   "), "BOM"), (None, None));
    assert_eq!(
        check_expected_edge(Some("bom"), "BOM"),
        (Some("BOM".to_string()), Some(true))
    );
    assert_eq!(
        check_expected_edge(Some("BOM"), "DEL"),
        (Some("BOM".to_string()), Some(false))
    );
    assert_eq!(
        check_expected_edge(Some("BOM"), "--"),
        (Some("BOM".to_string()), Some(false))
    );

    let make_row = |id: i64, server: &str, edge: &str| HistoryRow {
        id,
        tested_at: "2026-12-20 03:00".to_string(),
        ping_ms: 20.0,
        download_mbps: 100.0,
        upload_mbps: 50.0,
        isp: "ISP".to_string(),
        location: "City".to_string(),
        ip: "1.2.3.4".to_string(),
        iface: "Wi-Fi (en0)".to_string(),
        vpn: String::new(),
        down_mb: 50.0,
        up_mb: 20.0,
        edge: edge.to_string(),
        server: server.to_string(),
        jitter_ms: None,
        packet_loss_pct: None,
        ping_min_ms: None,
        ping_max_ms: None,
        loss_source: None,
        down_latency_ms: None,
        up_latency_ms: None,
        bufferbloat_grade: None,
        down_lat_mean_ms: None,
        down_lat_p95_ms: None,
        down_lat_max_ms: None,
        down_lat_jitter_ms: None,
        up_lat_mean_ms: None,
        up_lat_p95_ms: None,
        up_lat_max_ms: None,
        up_lat_jitter_ms: None,
        gw_idle_ms: None,
        gw_down_ms: None,
        gw_up_ms: None,
        diagnosis: None,
    };

    let rows = vec![
        make_row(1, "cloudflare", "BOM (Mumbai, IN)"),
        make_row(2, "cloudflare", "DEL (New Delhi, IN)"),
        make_row(3, "hetzner-nbg1", "DE (Nuremberg, DE)"),
    ];

    assert_eq!(filter_history_by_server(&rows, None).len(), 3);
    assert_eq!(filter_history_by_server(&rows, Some("  ")).len(), 3);

    let by_server = filter_history_by_server(&rows, Some("hetzner"));
    assert_eq!(by_server.len(), 1);
    assert_eq!(by_server[0].id, 3);

    let by_edge = filter_history_by_server(&rows, Some("bom"));
    assert_eq!(by_edge.len(), 1);
    assert_eq!(by_edge[0].id, 1);

    let by_cf = filter_history_by_server(&rows, Some("CLOUDFLARE"));
    assert_eq!(by_cf.len(), 2);
}

#[test]
fn test_windows_ping_loss_and_netsh_interfaces() {
    use crate::engine::{
        classify_windows_iface, parse_icmp_packet_loss, parse_windows_netsh_interfaces,
    };

    let win_ok = "    Packets: Sent = 10, Received = 10, Lost = 0 (0% loss),\n";
    assert_eq!(parse_icmp_packet_loss(win_ok), Some(0.0));

    let win_partial = "    Packets: Sent = 10, Received = 8, Lost = 2 (20% loss),\n";
    assert_eq!(parse_icmp_packet_loss(win_partial), Some(20.0));

    let win_all = "    Packets: Sent = 10, Received = 0, Lost = 10 (100% loss),\n";
    assert_eq!(parse_icmp_packet_loss(win_all), Some(100.0));

    // Non-English Windows locales (German, French, Spanish, Portuguese, Japanese, Chinese, Russian)
    let win_de = "    Pakete: Gesendet = 10, Empfangen = 9, Verloren = 1 (10% Verlust),\n";
    assert_eq!(parse_icmp_packet_loss(win_de), Some(10.0));

    let win_fr = "    Paquets : envoyés = 10, reçus = 8, perdus = 2 (perte 20%),\n";
    assert_eq!(parse_icmp_packet_loss(win_fr), Some(20.0));

    let win_es = "    Paquetes: enviados = 10, recibidos = 10, perdidos = 0 (0% perdidos),\n";
    assert_eq!(parse_icmp_packet_loss(win_es), Some(0.0));

    let win_pt = "    Pacotes: Enviados = 10, Recebidos = 7, Perdidos = 3 (30% de perda),\n";
    assert_eq!(parse_icmp_packet_loss(win_pt), Some(30.0));

    let win_ja = "    パケット数: 送信 = 10、受信 = 9、損失 = 1 (10% の損失)、\n";
    assert_eq!(parse_icmp_packet_loss(win_ja), Some(10.0));

    let win_zh = "    数据包: 已发送 = 10，已接收 = 10，丢失 = 0 (0% 丢失)，\n";
    assert_eq!(parse_icmp_packet_loss(win_zh), Some(0.0));

    // UTF-8 multi-byte prefix immediately before digits (no space) must not panic
    let win_zh_tight = "    数据包: 已发送 = 10，已接收 = 9，丢失 = 1 (丢失10%)，\n";
    assert_eq!(parse_icmp_packet_loss(win_zh_tight), Some(10.0));

    let win_ru = "    Пакетов: отправлено = 10, получено = 5, потеряно = 5 (50% потерь)\n";
    assert_eq!(parse_icmp_packet_loss(win_ru), Some(50.0));

    // CLI loaded latency + jitter formatting (resilient to parallel set_unicode toggles)
    let both_jit = crate::cli::format_loaded_summary(Some(34.2), Some(4.3), Some(49.7), Some(6.8));
    assert!(
        both_jit == "↓ 34.2 (jit 4.3)  ↑ 49.7 (jit 6.8) ms"
            || both_jit == "v 34.2 (jit 4.3)  ^ 49.7 (jit 6.8) ms",
        "unexpected loaded summary: {both_jit}"
    );
    let both_plain = crate::cli::format_loaded_summary(Some(34.2), None, Some(49.7), None);
    assert!(both_plain == "↓ 34.2 ms  ↑ 49.7 ms" || both_plain == "v 34.2 ms  ^ 49.7 ms");
    let down_only = crate::cli::format_loaded_summary(Some(34.2), Some(4.3), None, None);
    assert!(
        down_only == "↓ 34.2 ms (jit 4.3)  ↑ —" || down_only == "v 34.2 ms (jit 4.3)  ^ --"
    );
    let empty = crate::cli::format_loaded_summary(None, None, None, None);
    assert!(empty == "—" || empty == "--");

    let netsh = "\
Admin State    State          Type             Interface Name
-------------------------------------------------------------------------
Enabled        Connected      Dedicated        Wi-Fi
Enabled        Disconnected   Dedicated        Ethernet
Enabled        Connected      Dedicated        WireGuard Tunnel
";
    let (phys, vpn) = parse_windows_netsh_interfaces(netsh);
    assert_eq!(phys, "Wi-Fi");
    assert_eq!(vpn.as_deref(), Some("WireGuard Tunnel"));

    assert_eq!(
        classify_windows_iface("Wi-Fi"),
        ("Wi-Fi (Wi-Fi)".to_string(), "Wi-Fi".to_string())
    );
    assert_eq!(
        classify_windows_iface("Ethernet 2"),
        ("Ethernet (Ethernet 2)".to_string(), "Ethernet".to_string())
    );
    assert_eq!(
        classify_windows_iface("Custom Adapter"),
        ("Custom Adapter".to_string(), "Network".to_string())
    );
}

#[test]
fn test_to_ascii_translates_theme_and_star() {
    use crate::constants::{set_unicode, to_ascii};

    set_unicode(false);
    let out = to_ascii("🎨 ★ 🔒 ♥");
    set_unicode(true);
    assert_eq!(out, "[THEME] * [LOCK] <3");
}

#[test]
fn test_adaptive_target_streams_and_steady_state_mbps() {
    use crate::engine::{adaptive_target_streams, compute_steady_state_mbps};

    assert_eq!(adaptive_target_streams(1.5), 2);
    assert_eq!(adaptive_target_streams(7.9), 2);
    assert_eq!(adaptive_target_streams(10.0), 4);
    assert_eq!(adaptive_target_streams(20.0), 4);
    assert_eq!(adaptive_target_streams(150.0), 6);
    assert_eq!(adaptive_target_streams(750.0), 8);

    // Zero bytes always returns 0.0
    assert_eq!(compute_steady_state_mbps(&[], 0, 5.0), 0.0);

    // Warmup (<1.2s) + outlier spike/dip are trimmed out of steady-state mean
    let mut slices = vec![
        (0.2, 50.0),
        (0.5, 150.0),
        (0.9, 400.0),
        (1.1, 600.0),
    ];
    // 20 steady-state slices: 18 at 900.0 Mbps, 1 low outlier (100.0), 1 high outlier (1800.0)
    slices.push((1.3, 100.0));
    for i in 0..18 {
        slices.push((1.4 + i as f64 * 0.1, 900.0));
    }
    slices.push((3.5, 1800.0));

    let mbps = compute_steady_state_mbps(&slices, 300_000_000, 3.6);
    assert!((mbps - 900.0).abs() < 1e-6, "expected 900.0, got {mbps}");

    // Short/ultra-slow fallback when < 6 slices exist
    let short_slices = vec![(0.5, 1.0), (1.0, 2.0)];
    let fallback_mbps = compute_steady_state_mbps(&short_slices, 500_000, 2.0);
    assert!((fallback_mbps - 2.0).abs() < 1e-6, "expected 2.0, got {fallback_mbps}");

    // Zero-byte draining ticks between bursts must NOT be discarded
    let mut bursty = Vec::new();
    for i in 0..20 {
        let t = 1.3 + i as f64 * 0.1;
        // Alternating 100.0 Mbps and 0.0 Mbps -> true average is 50.0 Mbps
        bursty.push((t, if i % 2 == 0 { 100.0 } else { 0.0 }));
    }
    let bursty_mbps = compute_steady_state_mbps(&bursty, 12_500_000, 3.3);
    assert!((bursty_mbps - 50.0).abs() < 1e-6, "expected 50.0, got {bursty_mbps}");
}

#[test]
fn test_parse_cf_ray_colo() {
    use crate::engine::parse_cf_ray_colo;

    let (code, disp) = parse_cf_ray_colo("8f1234567890abcd-bom").unwrap();
    assert_eq!(code, "BOM");
    assert_eq!(disp, "BOM (Mumbai, IN)");

    let (code2, _) = parse_cf_ray_colo("abc123-SIN").unwrap();
    assert_eq!(code2, "SIN");

    assert!(parse_cf_ray_colo("invalid-1234").is_none());
    assert!(parse_cf_ray_colo("").is_none());
}

#[test]
fn test_duration_streams_max_bytes_config_and_cli() {
    use crate::cli::CliArgs;
    use crate::config::{load_config, resolve_settings, CliOverrides};
    use clap::Parser;
    use std::fs;

    let dir = tempfile::TempDir::new().unwrap();
    let cfg_path = dir.path().join("config.json");
    fs::write(
        &cfg_path,
        r#"{
            "duration": 10,
            "streams": 6,
            "max_bytes": 400
        }"#,
    )
    .unwrap();
    let (cfg, issues) = load_config(Some(&cfg_path));
    assert!(issues.is_empty(), "unexpected issues: {issues:?}");
    assert_eq!(cfg.duration, Some(10));
    assert_eq!(cfg.streams, Some(6));
    assert_eq!(cfg.max_bytes, Some(400));

    let resolved = resolve_settings(&CliOverrides::default(), &cfg);
    assert_eq!(resolved.duration, Some(10));
    assert_eq!(resolved.streams, Some(6));
    assert_eq!(resolved.max_bytes, Some(400));

    let args = CliArgs::try_parse_from([
        "blip",
        "--cli",
        "--duration",
        "5",
        "--streams",
        "4",
        "--max-bytes",
        "250",
    ])
    .unwrap();
    assert_eq!(args.duration, Some(5));
    assert_eq!(args.streams, Some(4));
    assert_eq!(args.max_bytes, Some(250));
}

#[test]
fn test_multistream_mock_server_and_cancel() {
    use crate::engine::{SpeedTestRunner, TestError, TestOptions};
    use crate::servers::{ProviderKind, ServerSpec};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop_srv = Arc::new(AtomicBool::new(false));
    let stop_srv_bg = stop_srv.clone();

    let srv_handle = std::thread::spawn(move || {
        let payload = Arc::new(vec![b'x'; 262_144]);
        while !stop_srv_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let payload = payload.clone();
                    std::thread::spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                        let mut hdr_buf = [0u8; 4096];
                        let n = match stream.read(&mut hdr_buf) {
                            Ok(n) if n > 0 => n,
                            _ => return,
                        };
                        let req_str = String::from_utf8_lossy(&hdr_buf[..n]);
                        let first_line = req_str.lines().next().unwrap_or("");
                        if first_line.starts_with("GET /empty") {
                            let _ = stream.write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                        } else if first_line.starts_with("GET /down") {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                payload.len()
                            );
                            if stream.write_all(hdr.as_bytes()).is_ok() {
                                let _ = stream.write_all(&payload);
                            }
                        } else if first_line.starts_with("POST /up") {
                            // Drain Content-Length body
                            let cl = req_str
                                .lines()
                                .find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    if k.eq_ignore_ascii_case("content-length") {
                                        v.trim().parse::<usize>().ok()
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or(0);
                            let body_start = req_str
                                .find("\r\n\r\n")
                                .map(|i| i + 4)
                                .unwrap_or(n);
                            let mut rem = cl.saturating_sub(n.saturating_sub(body_start));
                            let mut sink = [0u8; 16384];
                            while rem > 0 {
                                let to_read = rem.min(sink.len());
                                match stream.read(&mut sink[..to_read]) {
                                    Ok(0) | Err(_) => break,
                                    Ok(k) => rem -= k,
                                }
                            }
                            let _ = stream.write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                        }
                    });
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    let server = ServerSpec {
        id: "mock-local".to_string(),
        name: "Mock Local".to_string(),
        country: "US".to_string(),
        location: "Localhost".to_string(),
        provider: ProviderKind::LibreSpeed,
        host: format!("127.0.0.1:{}", addr.port()),
        ping_url: format!("http://127.0.0.1:{}/empty", addr.port()),
        down_url: format!("http://127.0.0.1:{}/down", addr.port()),
        up_url: format!("http://127.0.0.1:{}/up", addr.port()),
    };

    let runner = SpeedTestRunner::new();
    let opts = TestOptions {
        duration_secs: 2,
        streams: Some(3),
        max_down_bytes: 5_000_000,
        max_up_bytes: 5_000_000,
        ..TestOptions::default()
    };
    let res = runner.run_test_with_options(&server, opts).unwrap();
    assert!(res.down_mbps > 0.0);
    assert!(res.up_mbps > 0.0);
    assert!(res.actual_down_mb > 0.0);
    assert!(res.actual_up_mb > 0.0);

    // Verify cancellation aborts cleanly
    let cancel_runner = SpeedTestRunner::new();
    cancel_runner.cancel();
    let cancelled = cancel_runner.run_test_with_server(&server, 1_000_000, 1_000_000);
    assert!(matches!(cancelled, Err(TestError::Cancelled)));

    stop_srv.store(true, Ordering::Relaxed);
    let _ = srv_handle.join();
}

#[test]
fn test_upload_reader_stop_aborts_std_io_copy_immediately() {
    use crate::engine::{SpeedTestRunner, UploadStreamReader};
    use std::sync::atomic::{AtomicBool, AtomicU64};
    use std::sync::Arc;

    let runner = SpeedTestRunner::new();
    let total = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(true));
    let fb = Arc::new(AtomicBool::new(false));
    let fill = Arc::new(vec![b'0'; 4096]);

    let mut reader = UploadStreamReader::new(100_000, runner, total, stop, fb, fill);
    // std::io::copy retries ErrorKind::Interrupted forever; verify we exit immediately.
    let err = std::io::copy(&mut reader, &mut std::io::sink()).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::ConnectionAborted);
}

#[test]
fn test_blip_score_suitability_and_glossary() {
    use crate::bufferbloat::{compute_blip_score, compute_suitability, explain_glossary, Rating};

    // None when no loaded latency exists
    assert!(compute_blip_score(15.0, None, None, None, None).is_none());

    // A+ when both directions < 5 ms bloat
    let s1 = compute_blip_score(10.0, Some(12.0), Some(14.0), Some(13.0), Some(14.5)).unwrap();
    assert_eq!(s1.grade, "A+");
    assert!(!s1.tail_spike);

    // Worst direction sets grade + tail spike triggers when p95 is worse tier
    let s2 = compute_blip_score(15.0, Some(22.0), Some(38.0), Some(30.0), Some(180.0)).unwrap();
    assert_eq!(s2.grade, "A"); // up bloat = 23.0 ms (<30)
    assert_eq!(s2.down_bloat_ms, Some(7.0));
    assert_eq!(s2.up_bloat_ms, Some(23.0));
    assert!(s2.tail_spike); // p95 bloat = 165 ms (C)

    // Suitability checks
    let good = compute_suitability(500.0, 400.0, 12.0, Some(4.0), Some(8.0), Some(12.0), Some(2.0), Some(0.0));
    assert_eq!(good.web_streaming.rating, Rating::Good);
    assert_eq!(good.calls.rating, Rating::Good);
    assert_eq!(good.gaming.rating, Rating::Good);
    assert_eq!(good.remote_shell.rating, Rating::Good);

    let poor = compute_suitability(8.0, 2.0, 110.0, Some(250.0), Some(300.0), Some(420.0), Some(60.0), Some(3.5));
    assert_eq!(poor.web_streaming.rating, Rating::Poor);
    assert_eq!(poor.calls.rating, Rating::Poor);
    assert_eq!(poor.gaming.rating, Rating::Poor);
    assert_eq!(poor.remote_shell.rating, Rating::Poor);
    assert!(poor.gaming.reason.is_some());

    assert!(!explain_glossary().is_empty());
}

#[test]
fn test_compute_loaded_stats_warmup_and_p95() {
    use crate::bufferbloat::compute_loaded_stats;

    assert!(compute_loaded_stats(&[], 1.2).is_none());

    // 3 warmup samples (huge handshake spikes) + 20 steady-state samples
    let mut samples = vec![(0.1, 900.0), (0.4, 800.0), (0.9, 700.0)];
    for i in 0..19 {
        samples.push((1.3 + i as f64 * 0.1, 20.0));
    }
    samples.push((3.5, 200.0)); // 95th/max spike

    let st = compute_loaded_stats(&samples, 1.2).unwrap();
    assert_eq!(st.sample_count, 20);
    assert_eq!(st.timeout_count, 0);
    assert_eq!(st.min_ms, 20.0);
    assert_eq!(st.median_ms, 20.0);
    assert_eq!(st.max_ms, 200.0);
    assert_eq!(st.mean_ms, 29.0);
    // Hyndman & Fan Type 7 linear interpolation: pos = 0.95 * 19 = 18.05
    // -> 20.0 + 0.05 * (200.0 - 20.0) = 29.0
    assert_eq!(st.p95_ms, 29.0);

    // Bloated link with only 6 steady samples (>= 4) must NOT fall back to warmup!
    let bloated = vec![
        (0.2, 12.0),
        (0.6, 14.0),
        (1.5, 400.0),
        (2.0, 420.0),
        (2.5, 450.0),
        (3.0, 410.0),
        (3.5, 430.0),
        (4.0, 460.0),
    ];
    let st_bloated = compute_loaded_stats(&bloated, 1.2).unwrap();
    assert_eq!(st_bloated.sample_count, 6);
    assert!(st_bloated.median_ms >= 400.0);

    // Fallback when < 4 steady-state samples exist
    let small = vec![(0.2, 10.0), (0.5, 30.0), (0.8, 50.0)];
    let st_small = compute_loaded_stats(&small, 1.2).unwrap();
    assert_eq!(st_small.sample_count, 3);
    assert_eq!(st_small.mean_ms, 30.0);
}

#[test]
fn test_gateway_parsers_ping_rtt_and_diagnosis() {
    use crate::bufferbloat::diagnose_bufferbloat;
    use crate::engine::{
        parse_linux_proc_route_gateway, parse_macos_gateway, parse_ping_rtt_ms,
    };

    let mac_out = "   route to: default\ndestination: default\n    gateway: 192.168.1.1\n  interface: en0\n";
    assert_eq!(parse_macos_gateway(mac_out), Some("192.168.1.1".to_string()));

    // 0101A8C0 in little-endian hex = 192.168.1.1
    let linux_route = "Iface\tDestination\tGateway\tFlags\neth0\t00000000\t0101A8C0\t0003\n";
    assert_eq!(
        parse_linux_proc_route_gateway(linux_route),
        Some("192.168.1.1".to_string())
    );

    assert_eq!(parse_ping_rtt_ms("64 bytes from 192.168.1.1: icmp_seq=0 ttl=64 time=2.45 ms"), Some(2.45));
    assert_eq!(parse_ping_rtt_ms("Reply from 192.168.1.1: bytes=32 time<1ms TTL=64"), Some(1.0));

    assert!(diagnose_bufferbloat(Some(1.5), Some(2.0), Some(2.5), Some(12.0), true).contains("Clean"));
    assert!(diagnose_bufferbloat(Some(1.5), Some(80.0), Some(2.0), Some(90.0), true).contains("Wi-Fi/router"));
    assert!(diagnose_bufferbloat(Some(1.5), Some(80.0), Some(2.0), Some(90.0), false).contains("router queue"));
    assert!(diagnose_bufferbloat(Some(1.5), Some(3.0), Some(4.0), Some(120.0), false).contains("upstream"));
    assert!(diagnose_bufferbloat(None, None, None, Some(120.0), false).contains("didn't reply"));
}

#[test]
fn test_export_formats_privacy_and_atomic_write() {
    use crate::export::{
        atomic_write_file, default_export_filename, render_export, ExportFormat, ExportScope,
    };
    use crate::history::HistoryRow;
    use std::path::Path;

    let row = HistoryRow {
        id: 42,
        tested_at: "2026-12-23 01:50".to_string(),
        ping_ms: 18.4,
        download_mbps: 312.55,
        upload_mbps: 98.12,
        isp: "Acme Fiber, Inc.".to_string(),
        location: "Austin, TX, US".to_string(),
        ip: "203.0.113.42".to_string(),
        iface: "Wi-Fi (en0)".to_string(),
        vpn: "utun9".to_string(),
        down_mb: 250.0,
        up_mb: 80.0,
        edge: "DFW (Dallas, US)".to_string(),
        server: "cloudflare".to_string(),
        jitter_ms: Some(2.3),
        packet_loss_pct: Some(0.0),
        ping_min_ms: Some(15.0),
        ping_max_ms: Some(25.0),
        loss_source: Some("icmp".to_string()),
        down_latency_ms: Some(32.4),
        up_latency_ms: Some(68.4),
        bufferbloat_grade: Some("B".to_string()),
        down_lat_mean_ms: Some(34.0),
        down_lat_p95_ms: Some(50.0),
        down_lat_max_ms: Some(65.0),
        down_lat_jitter_ms: Some(4.5),
        up_lat_mean_ms: Some(70.0),
        up_lat_p95_ms: Some(95.0),
        up_lat_max_ms: Some(110.0),
        up_lat_jitter_ms: Some(9.2),
        gw_idle_ms: Some(2.1),
        gw_down_ms: Some(3.0),
        gw_up_ms: Some(4.5),
        diagnosis: Some("Likely upstream (modem/ISP; LAN +2 ms flat)".to_string()),
    };

    // CSV (unmasked) checks escaping of comma in ISP name & loaded jitter columns
    let csv = render_export(&[&row], ExportFormat::Csv, false);
    let mut lines = csv.lines();
    let hdr = lines.next().unwrap();
    assert!(hdr.starts_with("id,tested_at,ping_ms,"));
    assert!(hdr.contains(",down_lat_jitter_ms,"));
    assert!(hdr.contains(",up_lat_jitter_ms,"));
    let data_line = lines.next().unwrap();
    assert!(data_line.contains("\"Acme Fiber, Inc.\""));
    assert!(data_line.contains("203.0.113.42"));
    assert!(data_line.contains(",B,"));

    // JSON (privacy ON) uses null for redacted PII while keeping media type & metrics
    let json = render_export(&[&row], ExportFormat::Json, true);
    assert!(!json.contains("Acme Fiber"));
    assert!(!json.contains("203.0.113.42"));
    assert!(!json.contains("Austin"));
    assert!(!json.contains("utun9"));
    assert!(!json.contains("en0"));
    assert!(!json.contains("DFW"));
    assert!(json.contains("\"isp\": null"));
    assert!(json.contains("\"ip\": null"));
    assert!(json.contains("\"edge\": null"));
    assert!(json.contains("\"server\": null"));
    assert!(json.contains("\"iface\": \"Wi-Fi\""));
    assert!(json.contains("\"privacy_mode\": true"));
    assert!(json.contains("\"blip_score\": \"B\""));
    assert!(json.contains("\"down_lat_jitter_ms\": 4.5"));
    assert!(json.contains("\"up_lat_jitter_ms\": 9.2"));

    // CSV (privacy ON) leaves redacted PII fields blank
    let csv_priv = render_export(&[&row], ExportFormat::Csv, true);
    let data_priv = csv_priv.lines().nth(1).unwrap();
    assert!(!data_priv.contains("Acme Fiber"));
    assert!(!data_priv.contains("203.0.113.42"));
    assert!(!data_priv.contains("░"));
    assert!(data_priv.ends_with(",,,,Wi-Fi,,,"));

    // Markdown (privacy ON) renders valid table with ****** masking
    let md = render_export(&[&row], ExportFormat::Markdown, true);
    assert!(md.contains("# `blip` Speed Test Export"));
    assert!(md.contains("| 42 |"));
    assert!(md.contains("312.55 Mbps"));
    assert!(md.contains("Upstream"));
    assert!(md.contains("`******` · `******`"));
    assert!(!md.contains("░"));
    assert!(!md.contains("Acme Fiber"));

    // Filename & extension inference
    let fname = default_export_filename(ExportScope::Selected, Some(42), ExportFormat::Csv);
    assert!(fname.starts_with("blip-run-42-") && fname.ends_with(".csv"));
    let hname = default_export_filename(ExportScope::Visible, Some(42), ExportFormat::Markdown);
    assert!(hname.starts_with("blip-history-") && hname.ends_with(".md"));
    assert_eq!(ExportFormat::from_extension(Path::new("out.json")), Some(ExportFormat::Json));
    assert_eq!(ExportFormat::from_extension(Path::new("out.CSV")), Some(ExportFormat::Csv));
    assert_eq!(ExportFormat::from_extension(Path::new("out.md")), Some(ExportFormat::Markdown));
    assert_eq!(ExportFormat::from_extension(Path::new("out.txt")), None);

    // Atomic write in isolated temp directory
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("nested").join("export.csv");
    atomic_write_file(&dest, &csv).unwrap();
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), csv);
    assert!(!dest.with_file_name("export.csv.tmp").exists());
}

#[test]
fn test_idle_ping_reuses_warm_keepalive_and_server_timing() {
    use crate::engine::{parse_server_timing_ms, SpeedTestRunner, TestOptions, TestPhase};
    use crate::servers::{ProviderKind, ServerSpec};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    // Unit checks on Server-Timing parser
    assert_eq!(parse_server_timing_ms("cfRequestDuration;dur=4.75"), Some(4.75));
    assert_eq!(
        parse_server_timing_ms("cfL4;desc=proto, cfRequestDuration;dur=12.5, edge;dur=1"),
        Some(12.5)
    );
    assert_eq!(parse_server_timing_ms("CFREQUESTDURATION;DUR=0.8"), Some(0.8));
    assert_eq!(parse_server_timing_ms("other;dur=9.9"), None);
    assert_eq!(parse_server_timing_ms("cfRequestDuration;dur=-3.0"), None);
    assert_eq!(parse_server_timing_ms("cfRequestDuration;dur=bad"), None);

    // Local keep-alive HTTP/1.1 mock server verifying idle warmup + 10 probes share 1 TCP socket
    // and subtract cfRequestDuration from measured RTT.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();

    let runner = SpeedTestRunner::new();
    let stop_srv = Arc::new(AtomicBool::new(false));
    let idle_ping_tcp_conns = Arc::new(AtomicUsize::new(0));
    let idle_ping_reqs = Arc::new(AtomicUsize::new(0));
    let idle_srv_sleeps_ms = Arc::new(std::sync::Mutex::new(Vec::<f64>::new()));

    let stop_bg = stop_srv.clone();
    let state_bg = runner.state.clone();
    let conns_bg = idle_ping_tcp_conns.clone();
    let reqs_bg = idle_ping_reqs.clone();
    let sleeps_bg = idle_srv_sleeps_ms.clone();

    let srv_handle = std::thread::spawn(move || {
        let payload = Arc::new(vec![b'a'; 131_072]);
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let payload = payload.clone();
                    let state_bg = state_bg.clone();
                    let conns_bg = conns_bg.clone();
                    let reqs_bg = reqs_bg.clone();
                    let sleeps_bg = sleeps_bg.clone();
                    std::thread::spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_nodelay(true);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut first_on_conn = true;
                        let mut hdr_buf = [0u8; 4096];
                        loop {
                            let n = match stream.read(&mut hdr_buf) {
                                Ok(n) if n > 0 => n,
                                _ => break,
                            };
                            let req_str = String::from_utf8_lossy(&hdr_buf[..n]);
                            let first_line = req_str.lines().next().unwrap_or("");
                            if first_line.starts_with("GET /empty") {
                                let in_idle_ping =
                                    state_bg.lock().unwrap().phase == TestPhase::Ping;
                                let reported_srv_ms = if in_idle_ping {
                                    if first_on_conn {
                                        conns_bg.fetch_add(1, Ordering::Relaxed);
                                    }
                                    reqs_bg.fetch_add(1, Ordering::Relaxed);
                                    // Simulate >=60ms server processing and report the actual
                                    // elapsed duration (minus 2ms) via Server-Timing so CI
                                    // thread::sleep oversleep does not inflate subtracted RTT.
                                    let t_srv = std::time::Instant::now();
                                    std::thread::sleep(Duration::from_millis(60));
                                    let actual_ms = t_srv.elapsed().as_secs_f64() * 1000.0;
                                    sleeps_bg.lock().unwrap().push(actual_ms);
                                    (actual_ms - 2.0).max(0.0)
                                } else {
                                    0.0
                                };
                                first_on_conn = false;
                                let resp = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nServer-Timing: cfRequestDuration;dur={reported_srv_ms:.2}\r\nConnection: keep-alive\r\n\r\n"
                                );
                                if stream.write_all(resp.as_bytes()).is_err() {
                                    break;
                                }
                            } else if first_line.starts_with("GET /down") {
                                let hdr = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    payload.len()
                                );
                                if stream.write_all(hdr.as_bytes()).is_ok() {
                                    let _ = stream.write_all(&payload);
                                }
                                break;
                            } else if first_line.starts_with("POST /up") {
                                let cl = req_str
                                    .lines()
                                    .find_map(|l| {
                                        let (k, v) = l.split_once(':')?;
                                        if k.eq_ignore_ascii_case("content-length") {
                                            v.trim().parse::<usize>().ok()
                                        } else {
                                            None
                                        }
                                    })
                                    .unwrap_or(0);
                                let body_start =
                                    req_str.find("\r\n\r\n").map(|i| i + 4).unwrap_or(n);
                                let mut rem = cl.saturating_sub(n.saturating_sub(body_start));
                                let mut sink = [0u8; 16384];
                                while rem > 0 {
                                    let to_read = rem.min(sink.len());
                                    match stream.read(&mut sink[..to_read]) {
                                        Ok(0) | Err(_) => break,
                                        Ok(k) => rem -= k,
                                    }
                                }
                                let _ = stream.write_all(
                                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                );
                                break;
                            } else {
                                break;
                            }
                        }
                    });
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let server = ServerSpec {
        id: "mock-keepalive".to_string(),
        name: "Mock KeepAlive".to_string(),
        country: "US".to_string(),
        location: "Localhost".to_string(),
        provider: ProviderKind::LibreSpeed,
        host: format!("127.0.0.1:{}", addr.port()),
        ping_url: format!("http://127.0.0.1:{}/empty", addr.port()),
        down_url: format!("http://127.0.0.1:{}/down", addr.port()),
        up_url: format!("http://127.0.0.1:{}/up", addr.port()),
    };

    let opts = TestOptions {
        duration_secs: 2,
        streams: Some(2),
        max_down_bytes: 2_000_000,
        max_up_bytes: 2_000_000,
        ..TestOptions::default()
    };
    let res = runner.run_test_with_options(&server, opts).unwrap();

    // Warmup + 16 paced timed probes = 17 requests all reusing a single warm keep-alive socket!
    assert_eq!(idle_ping_reqs.load(Ordering::Relaxed), 17);
    assert_eq!(idle_ping_tcp_conns.load(Ordering::Relaxed), 1);
    let min_srv_ms = idle_srv_sleeps_ms
        .lock()
        .unwrap()
        .iter()
        .copied()
        .fold(f64::INFINITY, f64::min);
    assert!(
        min_srv_ms >= 50.0,
        "expected >=50ms simulated server delay, got {min_srv_ms}"
    );
    // Subtracted RTT should be ~2ms + loopback overhead, far below half of the >=60ms server sleep.
    assert!(
        res.ping_ms < min_srv_ms * 0.5,
        "expected Server-Timing subtraction to keep ping_ms < {:.1}ms (min_srv={:.1}ms), got {:.2}ms",
        min_srv_ms * 0.5,
        min_srv_ms,
        res.ping_ms
    );
    // Honest TLS reporting for plain http://
    assert_eq!(runner.snapshot().tls_version, "Plaintext");
    assert!(res.upload_server.is_none());

    stop_srv.store(true, Ordering::Relaxed);
    let _ = srv_handle.join();
}

#[test]
fn test_resolve_packet_loss_blocked_icmp_fallback() {
    use crate::engine::resolve_packet_loss;

    // 100% ICMP loss while HTTP probes succeeded -> firewall blocked ICMP, fall back to HTTP
    assert_eq!(resolve_packet_loss(Some(100.0), 0.0), (0.0, "http".to_string()));
    assert_eq!(resolve_packet_loss(Some(100.0), 10.0), (10.0, "http".to_string()));
    // Real total outage (both ICMP and HTTP 100% loss) -> keep ICMP
    assert_eq!(resolve_packet_loss(Some(100.0), 100.0), (100.0, "icmp".to_string()));
    // Reachable ICMP with partial loss -> trust wire-level ICMP
    assert_eq!(resolve_packet_loss(Some(5.0), 0.0), (5.0, "icmp".to_string()));
    assert_eq!(resolve_packet_loss(Some(0.0), 0.0), (0.0, "icmp".to_string()));
    // No ICMP available -> fall back to HTTP
    assert_eq!(resolve_packet_loss(None, 20.0), (20.0, "http".to_string()));
}

#[test]
fn test_early_cap_steady_state_excludes_warmup() {
    use crate::engine::compute_steady_state_mbps_with_warmup;

    // Simulate a multi-gigabit link hitting safety cap at t = 1.9s:
    // 10 slow-start slices (t < 1.2s at 200 Mbps) + 7 steady slices (t >= 1.2s at 2000 Mbps).
    let mut slices = Vec::new();
    for i in 1..=10 {
        slices.push((i as f64 * 0.1, 200.0));
    }
    for i in 0..7 {
        slices.push((1.2 + i as f64 * 0.1, 2000.0));
    }
    let mbps = compute_steady_state_mbps_with_warmup(&slices, 200_000_000, 1.9, 1.2);
    assert!(
        (mbps - 2000.0).abs() < 1e-6,
        "expected steady-state 2000 Mbps without slow-start dilution, got {mbps}"
    );

    // Very short capped run (< 1.2s total): skip initial 30% slow-start ramp-up
    let short_slices = vec![
        (0.1, 100.0),
        (0.2, 200.0),
        (0.3, 1000.0),
        (0.4, 1000.0),
        (0.5, 1000.0),
        (0.6, 1000.0),
        (0.7, 1000.0),
        (0.8, 1000.0),
    ];
    let short_mbps = compute_steady_state_mbps_with_warmup(&short_slices, 80_000_000, 0.8, 1.2);
    assert!(
        (short_mbps - 1000.0).abs() < 1e-6,
        "expected 30% ramp-up skip to yield 1000 Mbps, got {short_mbps}"
    );
}

#[test]
fn test_upload_helpers_incompressible_and_chunk_sizing() {
    use crate::engine::{
        adaptive_upload_chunk_bytes, compute_upload_acked_mbps, generate_incompressible_buf,
    };
    use std::collections::HashSet;

    let buf = generate_incompressible_buf(65_536);
    assert_eq!(buf.len(), 65_536);
    let distinct: HashSet<u8> = buf.iter().copied().collect();
    assert!(
        distinct.len() > 240,
        "expected near-uniform byte distribution, got {} distinct bytes",
        distinct.len()
    );
    // Ensure not trivially repeating every 256 bytes
    assert_ne!(&buf[0..32], &buf[256..288]);

    // Throughput-scaled upload chunk sizes (decimal SI bytes, M3 ladder)
    assert_eq!(adaptive_upload_chunk_bytes(2.0, false), 128_000);
    assert_eq!(adaptive_upload_chunk_bytes(10.0, false), 256_000);
    assert_eq!(adaptive_upload_chunk_bytes(35.0, false), 512_000);
    assert_eq!(adaptive_upload_chunk_bytes(100.0, false), 1_000_000);
    assert_eq!(adaptive_upload_chunk_bytes(300.0, false), 4_000_000);
    assert_eq!(adaptive_upload_chunk_bytes(800.0, false), 8_000_000);
    assert_eq!(adaptive_upload_chunk_bytes(2000.0, false), 16_000_000);
    assert_eq!(adaptive_upload_chunk_bytes(4000.0, false), 24_000_000);
    // Postman Echo caps at 64 KB
    assert_eq!(adaptive_upload_chunk_bytes(1000.0, true), 65_536);

    // OLS Server-ACK upload slope: constant 50 Mbps (6.25 MB/s) after 1.2s warmup,
    // ignoring noisy slow-start points prior to 1.2s.
    let acks = vec![
        (0.2, 128_000),
        (0.6, 512_000),
        (1.5, 5_000_000),
        (2.3, 10_000_000),
        (3.1, 15_000_000),
        (3.9, 20_000_000),
        (4.7, 25_000_000),
    ];
    let mbps = compute_upload_acked_mbps(&acks, 1.2).expect("OLS slope should succeed");
    assert!(
        (mbps - 50.0).abs() < 1e-6,
        "expected exact 50.0 Mbps OLS slope, got {mbps}"
    );
    // Too few steady ACKs -> None (triggers steady-state fallback)
    assert!(compute_upload_acked_mbps(&[(0.5, 100_000), (1.5, 200_000)], 1.2).is_none());
}

#[test]
fn test_percentile_interpolation_and_timeout_accounting() {
    use crate::bufferbloat::{
        compute_loaded_stats_with_timeouts, median_sorted, percentile_sorted,
    };

    assert!((median_sorted(&[10.0, 20.0, 30.0]) - 20.0).abs() < 1e-6);
    assert!((median_sorted(&[10.0, 20.0, 30.0, 40.0]) - 25.0).abs() < 1e-6);

    // For n = 10, Type 7 linear interpolation p95 is strictly below max (never collapses to max)
    let ten = [10.0, 10.0, 10.0, 10.0, 10.0, 10.0, 10.0, 10.0, 10.0, 110.0];
    let p95_ten = percentile_sorted(&ten, 0.95);
    // pos = 0.95 * 9 = 8.55 -> 10 + 0.55 * 100 = 65.0
    assert!((p95_ten - 65.0).abs() < 1e-6);

    let samples = vec![
        (1.5, 40.0),
        (2.0, 50.0),
        (2.5, 60.0),
        (3.0, 5000.0), // recorded timeout spike
    ];
    let st = compute_loaded_stats_with_timeouts(&samples, 1.2, 1).unwrap();
    assert_eq!(st.timeout_count, 1);
    assert_eq!(st.sample_count, 4);
    assert_eq!(st.max_ms, 5000.0);
}

#[test]
fn test_diagnose_bufferbloat_mixed_and_directional() {
    use crate::bufferbloat::{diagnose_bufferbloat, diagnose_bufferbloat_directional};

    // Mixed: router added +35 ms, ISP added +265 ms (total +300 ms) -> MUST say Mixed, NOT "ISP looks fine"
    let mixed = diagnose_bufferbloat(Some(2.0), Some(37.0), Some(3.0), Some(300.0), true);
    assert!(
        mixed.contains("Mixed"),
        "expected Mixed diagnosis when both router and ISP lag, got: {mixed}"
    );
    assert!(!mixed.contains("ISP looks fine"));

    // Local dominant: router added +80 ms out of +90 ms total -> Likely local (ISP looks fine)
    let local = diagnose_bufferbloat(Some(2.0), Some(82.0), Some(3.0), Some(90.0), false);
    assert!(local.contains("Likely local"));
    assert!(local.contains("ISP looks fine"));

    // Directional accuracy: download had +10ms internet bloat & +43ms Wi-Fi gw hiccup,
    // while upload had +150ms internet bloat & +1ms gw -> worst direction is upload -> Likely upstream!
    let dir_up = diagnose_bufferbloat_directional(
        Some(2.0),
        Some(45.0),
        Some(3.0),
        Some(10.0),
        Some(150.0),
        true,
    );
    assert!(
        dir_up.contains("Likely upstream"),
        "expected directional diagnosis to inspect gw_up for upload bloat, got: {dir_up}"
    );
}

#[test]
fn test_suitability_idle_gaming_p95_and_missing_bloat() {
    use crate::bufferbloat::{compute_blip_score, compute_suitability, Rating};

    // GEO satellite: fast bandwidth, 0% loss, 0 bloat, but 650 ms idle ping -> Calls & SSH/RDP Poor
    let sat = compute_suitability(150.0, 25.0, 650.0, Some(5.0), Some(5.0), Some(10.0), Some(3.0), Some(0.0));
    assert_eq!(sat.web_streaming.rating, Rating::Good);
    assert_eq!(sat.calls.rating, Rating::Poor);
    assert!(sat.calls.reason.as_deref().unwrap_or("").contains("idle"));
    assert_eq!(sat.gaming.rating, Rating::Poor);
    assert_eq!(sat.remote_shell.rating, Rating::Poor);
    assert!(sat.remote_shell.reason.as_deref().unwrap_or("").contains("idle"));

    // Gaming requires minimum bandwidth (>= 5/1 Mbps) and low p95 bloat (< 60 ms)
    let slow_game = compute_suitability(1.0, 0.3, 15.0, Some(5.0), Some(5.0), Some(10.0), Some(1.0), Some(0.0));
    assert_eq!(slow_game.gaming.rating, Rating::Poor);
    let spiky_game = compute_suitability(200.0, 50.0, 15.0, Some(10.0), Some(12.0), Some(85.0), Some(2.0), Some(0.0));
    assert_eq!(spiky_game.gaming.rating, Rating::Fair);
    assert!(spiky_game.gaming.reason.as_deref().unwrap_or("").contains("p95"));

    // Missing loaded latency discloses "bloat n/a" on latency-sensitive apps instead of silent Good
    let no_bloat = compute_suitability(300.0, 100.0, 15.0, None, None, None, Some(2.0), Some(0.0));
    assert_eq!(no_bloat.calls.rating, Rating::Good);
    assert_eq!(no_bloat.calls.reason.as_deref(), Some("bloat n/a"));
    assert_eq!(no_bloat.gaming.reason.as_deref(), Some("bloat n/a"));
    assert_eq!(no_bloat.remote_shell.reason.as_deref(), Some("bloat n/a"));

    // Rounding consistency between live unrounded floats and DB-reloaded 1-decimal floats at cutoff
    let live = compute_blip_score(10.04, Some(15.01), None, None, None).unwrap();
    let db = compute_blip_score(10.0, Some(15.0), None, None, None).unwrap();
    assert_eq!(live.grade, db.grade);
    assert_eq!(live.basis_ms, db.basis_ms);
}

#[test]
fn test_linux_proc_route_lowest_metric_and_parse_all_ping_rtts() {
    use crate::engine::{parse_all_ping_rtts, parse_linux_proc_route_gateway};

    // Wi-Fi (metric 600, 192.168.2.1 = 0102A8C0) listed BEFORE Ethernet (metric 100, 192.168.1.1 = 0101A8C0)
    let proc_route = "\
Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask
wlan0\t00000000\t0102A8C0\t0003\t0\t0\t600\t00000000
eth0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000
";
    assert_eq!(
        parse_linux_proc_route_gateway(proc_route),
        Some("192.168.1.1".to_string())
    );

    let multi_ping = "\
64 bytes from 192.168.1.1: icmp_seq=1 ttl=64 time=1.82 ms
64 bytes from 192.168.1.1: icmp_seq=2 ttl=64 time=2.15 ms
64 bytes from 192.168.1.1: icmp_seq=3 ttl=64 time=1.95 ms
--- 192.168.1.1 ping statistics ---
3 packets transmitted, 3 received, 0% packet loss
";
    assert_eq!(parse_all_ping_rtts(multi_ping), vec![1.82, 2.15, 1.95]);
}

#[test]
fn test_install_channel_detection_and_os_upgrade_commands() {
    use crate::update::{
        channel_label, detect_install_channel_from_path, upgrade_command_for_os,
    };
    use std::path::Path;

    // Homebrew (macOS & Linuxbrew)
    assert_eq!(
        detect_install_channel_from_path(
            Path::new("/opt/homebrew/Cellar/blip-speedtest/0.10.0/bin/blip"),
            false,
            false
        ),
        "homebrew"
    );
    assert_eq!(
        detect_install_channel_from_path(
            Path::new("/home/linuxbrew/.linuxbrew/Cellar/blip-speedtest/0.10.0/bin/blip"),
            false,
            false
        ),
        "homebrew"
    );

    // Cargo & source checkout with Windows backslashes and Unix forward slashes
    assert_eq!(
        detect_install_channel_from_path(Path::new(r"C:\Users\alice\.cargo\bin\blip.exe"), true, false),
        "cargo"
    );
    assert_eq!(
        detect_install_channel_from_path(Path::new("/home/alice/.cargo/bin/blip"), false, false),
        "cargo"
    );
    assert_eq!(
        detect_install_channel_from_path(Path::new(r"C:\dev\blip\target\release\blip.exe"), true, false),
        "source"
    );

    // npm, pnpm, pipx, uv, scoop, AUR
    assert_eq!(
        detect_install_channel_from_path(
            Path::new(r"C:\Users\alice\AppData\Roaming\npm\node_modules\@picogeeks\blip-speedtest-linux-x64\bin\blip"),
            true,
            false
        ),
        "npm"
    );
    assert_eq!(
        detect_install_channel_from_path(
            Path::new("/home/alice/.local/share/pnpm/global/5/.pnpm/@picogeeks+blip-speedtest-linux-x64@0.10.0/node_modules/@picogeeks/blip-speedtest-linux-x64/bin/blip"),
            false,
            false
        ),
        "npm"
    );
    assert_eq!(
        detect_install_channel_from_path(
            Path::new(r"C:\Users\alice\.local\pipx\venvs\blip-speedtest\Scripts\blip.exe"),
            true,
            false
        ),
        "pipx"
    );
    assert_eq!(
        detect_install_channel_from_path(
            Path::new("/home/alice/.local/share/uv/tools/blip-speedtest/bin/blip"),
            false,
            false
        ),
        "uv"
    );
    assert_eq!(
        detect_install_channel_from_path(
            Path::new(r"C:\Users\alice\scoop\apps\blip\current\blip.exe"),
            true,
            false
        ),
        "scoop"
    );
    assert_eq!(
        detect_install_channel_from_path(Path::new("/usr/bin/blip"), false, true),
        "aur"
    );
    assert_eq!(
        detect_install_channel_from_path(Path::new("/usr/bin/blip"), false, false),
        "standalone"
    );

    // pip detection via macOS/Windows Python user paths AND real venv/dist-info directory layout
    assert_eq!(
        detect_install_channel_from_path(
            Path::new("/Users/alice/Library/Python/3.12/bin/blip"),
            false,
            false
        ),
        "pip"
    );
    assert_eq!(
        detect_install_channel_from_path(
            Path::new(r"C:\Users\alice\AppData\Roaming\Python\Python312\Scripts\blip.exe"),
            true,
            false
        ),
        "pip"
    );
    let tmp_venv = TempDir::new().unwrap();
    std::fs::write(tmp_venv.path().join("pyvenv.cfg"), "home = /usr/bin\n").unwrap();
    let venv_bin = tmp_venv.path().join("bin");
    std::fs::create_dir_all(&venv_bin).unwrap();
    let venv_exe = venv_bin.join("blip");
    assert_eq!(
        detect_install_channel_from_path(&venv_exe, false, false),
        "pip"
    );

    // OS-aware upgrade commands
    assert!(upgrade_command_for_os("standalone", true).contains("install.ps1"));
    assert!(upgrade_command_for_os("standalone", false).contains("install.sh"));
    assert_eq!(upgrade_command_for_os("uv", false), "uv tool upgrade blip-speedtest");
    assert_eq!(upgrade_command_for_os("scoop", true), "scoop update blip");
    assert_eq!(channel_label("uv"), "uv tool");
    assert_eq!(channel_label("scoop"), "Scoop");
}

#[test]
fn test_changelog_extraction_and_cli_flags() {
    use crate::cli::CliArgs;
    use crate::update::{
        current_version_changelog, extract_changelog_section, release_notes_enabled,
        EMBEDDED_CHANGELOG,
    };
    use clap::Parser;

    assert!(release_notes_enabled());
    let cur = current_version_changelog().expect("current version should exist in CHANGELOG.md");
    assert!(!cur.is_empty());

    let sample = "\
# Changelog

## [v0.10.0]

### Added
- Bufferbloat soak mode

## [v0.9.0]

### Added
- Multi-stream engine
";
    assert_eq!(
        extract_changelog_section(sample, "v0.10.0").as_deref(),
        Some("### Added\n- Bufferbloat soak mode")
    );
    assert_eq!(
        extract_changelog_section(sample, "0.10.0-rc.1").as_deref(),
        Some("### Added\n- Bufferbloat soak mode")
    );
    assert_eq!(
        extract_changelog_section(sample, "v0.9.0").as_deref(),
        Some("### Added\n- Multi-stream engine")
    );
    assert_eq!(extract_changelog_section(sample, "v9.9.9"), None);
    assert!(EMBEDDED_CHANGELOG.contains("## [v0.10.0]"));

    let cl_args = CliArgs::try_parse_from(["blip", "--changelog"]).unwrap();
    assert!(cl_args.changelog);
    let open_args = CliArgs::try_parse_from(["blip", "--check-update", "--open"]).unwrap();
    assert!(open_args.check_update && open_args.open);
}

#[test]
fn test_static_http_ping_handles_servers_that_drop_head() {
    use crate::engine::{SpeedTestRunner, TestOptions};
    use crate::servers::{ProviderKind, ServerSpec};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    // Mock server mimicking Hetzner nginx: immediately drops HEAD connections (empty reply),
    // while serving GET Range: bytes=0-0 -> 206 Partial Content and full Range downloads.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();

    let stop_srv = Arc::new(AtomicBool::new(false));
    let head_hits = Arc::new(AtomicUsize::new(0));
    let range_zero_hits = Arc::new(AtomicUsize::new(0));

    let stop_bg = stop_srv.clone();
    let head_bg = head_hits.clone();
    let range_bg = range_zero_hits.clone();

    let srv_handle = std::thread::spawn(move || {
        let payload = Arc::new(vec![b'z'; 131_072]);
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let payload = payload.clone();
                    let head_bg = head_bg.clone();
                    let range_bg = range_bg.clone();
                    std::thread::spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut hdr_buf = [0u8; 4096];
                        loop {
                            let n = match stream.read(&mut hdr_buf) {
                                Ok(n) if n > 0 => n,
                                _ => break,
                            };
                            let req_str = String::from_utf8_lossy(&hdr_buf[..n]);
                            let first_line = req_str.lines().next().unwrap_or("");
                            if first_line.starts_with("HEAD ") {
                                head_bg.fetch_add(1, Ordering::Relaxed);
                                // Drop connection without replying (Hetzner nginx 444 behavior)
                                break;
                            } else if first_line.starts_with("GET /100MB.bin") {
                                let is_ping_range = req_str
                                    .lines()
                                    .any(|l| l.eq_ignore_ascii_case("range: bytes=0-0"));
                                if is_ping_range {
                                    range_bg.fetch_add(1, Ordering::Relaxed);
                                    let hdr = b"HTTP/1.1 206 Partial Content\r\nContent-Length: 1\r\nContent-Range: bytes 0-0/131072\r\nConnection: keep-alive\r\n\r\nz";
                                    if stream.write_all(hdr).is_err() {
                                        break;
                                    }
                                } else {
                                    let hdr = format!(
                                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                        payload.len()
                                    );
                                    if stream.write_all(hdr.as_bytes()).is_ok() {
                                        let _ = stream.write_all(&payload);
                                    }
                                    break;
                                }
                            } else if first_line.starts_with("POST /up") {
                                let cl = req_str
                                    .lines()
                                    .find_map(|l| {
                                        let (k, v) = l.split_once(':')?;
                                        if k.eq_ignore_ascii_case("content-length") {
                                            v.trim().parse::<usize>().ok()
                                        } else {
                                            None
                                        }
                                    })
                                    .unwrap_or(0);
                                let body_start =
                                    req_str.find("\r\n\r\n").map(|i| i + 4).unwrap_or(n);
                                let mut rem = cl.saturating_sub(n.saturating_sub(body_start));
                                let mut sink = [0u8; 16384];
                                while rem > 0 {
                                    let to_read = rem.min(sink.len());
                                    match stream.read(&mut sink[..to_read]) {
                                        Ok(0) | Err(_) => break,
                                        Ok(k) => rem -= k,
                                    }
                                }
                                let _ = stream.write_all(
                                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                );
                                break;
                            } else {
                                break;
                            }
                        }
                    });
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let server = ServerSpec {
        id: "mock-hetzner".to_string(),
        name: "Mock Hetzner".to_string(),
        country: "DE".to_string(),
        location: "Nuremberg, DE".to_string(),
        provider: ProviderKind::StaticHttp,
        host: format!("127.0.0.1:{}", addr.port()),
        ping_url: format!("http://127.0.0.1:{}/100MB.bin", addr.port()),
        down_url: format!("http://127.0.0.1:{}/100MB.bin", addr.port()),
        up_url: format!("http://127.0.0.1:{}/up", addr.port()),
    };

    let runner = SpeedTestRunner::new();
    let opts = TestOptions {
        duration_secs: 2,
        streams: Some(2),
        max_down_bytes: 2_000_000,
        max_up_bytes: 2_000_000,
        ..TestOptions::default()
    };
    let res = runner.run_test_with_options(&server, opts).unwrap();
    assert_eq!(head_hits.load(Ordering::Relaxed), 0);
    assert!(range_zero_hits.load(Ordering::Relaxed) >= 11);
    assert!(res.ping_ms > 0.0);
    assert!(res.down_mbps > 0.0);
    assert!(res.up_mbps > 0.0);

    stop_srv.store(true, Ordering::Relaxed);
    let _ = srv_handle.join();
}

#[test]
fn test_expanded_server_country_inference_and_no_ovh() {
    use crate::servers::{builtin_servers, parse_librespeed_json};

    let builtins = builtin_servers();
    assert!(!builtins.iter().any(|s| s.id == "ovh-rbx"));
    assert!(builtins.iter().any(|s| s.id == "hetzner-sin"));

    let sample = r#"[
        {"id": 104, "name": "Argalasti, Magnesia, Greece", "server": "https://argalasti.example/"},
        {"id": 106, "name": "Belgrade, Serbia (SOX)", "server": "https://sox.example/"},
        {"id": 79,  "name": "Prague, Czech Republic (CESNET)", "server": "https://cesnet.example/"},
        {"id": 109, "name": "Detroit, Michigan (RackGenius)", "server": "https://dtw.example/"},
        {"id": 49,  "name": "London, England (Clouvider)", "server": "https://lon.example/"}
    ]"#;
    let parsed = parse_librespeed_json(sample);
    let cc = |id: &str| parsed.iter().find(|s| s.id == id).unwrap().country.as_str();
    assert_eq!(cc("ls-104"), "GR");
    assert_eq!(cc("ls-106"), "RS");
    assert_eq!(cc("ls-79"), "CZ");
    assert_eq!(cc("ls-109"), "US");
    assert_eq!(cc("ls-49"), "GB");
}

#[test]
fn test_update_http_redirect_and_notes_fallback_mock_server() {
    use crate::update::{fetch_latest_release_from, fetch_release_notes_from};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = stop.clone();

    let handle = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    std::thread::spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 4096];
                        let n = match stream.read(&mut buf) {
                            Ok(n) if n > 0 => n,
                            _ => return,
                        };
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let path = req
                            .lines()
                            .next()
                            .and_then(|l| l.split_whitespace().nth(1))
                            .unwrap_or("/");
                        let resp = match path {
                            "/releases/latest" => {
                                "HTTP/1.1 302 Found\r\nLocation: https://github.com/picogeeks/blip/releases/tag/v0.11.0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                            }
                            "/releases/download/v0.11.0/RELEASE_NOTES.md" => {
                                let body = "### Added\n- Asset notes for v0.11.0\n";
                                format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                    body.len()
                                )
                            }
                            "/raw/v0.12.0/CHANGELOG.md" => {
                                let body = "# Changelog\n\n## [v0.12.0]\n\n### Fixed\n- Raw changelog fallback\n";
                                format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                    body.len()
                                )
                            }
                            "/api/releases/tags/v0.13.0" => {
                                let body = r####"{"body":"### Notes\n- API body fallback"}"####;
                                format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                    body.len()
                                )
                            }
                            "/api/releases/latest" => {
                                // Simulate unauthenticated GitHub REST API rate limit on primary path
                                "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                            }
                            "/api_ok/releases/latest" => {
                                let body = r####"{"tag_name":"v0.15.0","html_url":"https://github.com/picogeeks/blip/releases/tag/v0.15.0","body":"### Added\n- API latest fallback"}"####;
                                format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                    body.len()
                                )
                            }
                            _ => {
                                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                            }
                        };
                        let _ = stream.write_all(resp.as_bytes());
                    });
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let base = format!("http://127.0.0.1:{}", addr.port());
    let releases_base = format!("{base}/releases");
    let raw_base = format!("{base}/raw");
    let api_base = format!("{base}/api");
    let api_ok_base = format!("{base}/api_ok");

    // 1. 302 redirect succeeds even though REST API returns 403
    let (tag, url, api_notes) = fetch_latest_release_from(&releases_base, &api_base, 3)
        .expect("302 redirect should resolve latest tag");
    assert_eq!(tag, "v0.11.0");
    assert_eq!(url, format!("{releases_base}/tag/v0.11.0"));
    assert!(api_notes.is_none());

    // 1b. When /releases/latest returns 404, REST API /releases/latest fallback works
    let (fb_tag, fb_url, fb_notes) =
        fetch_latest_release_from(&format!("{base}/broken_releases"), &api_ok_base, 3)
            .expect("REST API fallback should resolve latest tag");
    assert_eq!(fb_tag, "v0.15.0");
    assert_eq!(
        fb_url,
        "https://github.com/picogeeks/blip/releases/tag/v0.15.0"
    );
    assert_eq!(fb_notes.as_deref(), Some("### Added\n- API latest fallback"));

    // 2. Priority 1: RELEASE_NOTES.md asset
    let n1 = fetch_release_notes_from(&releases_base, &raw_base, &api_base, "v0.11.0", 3);
    assert_eq!(n1.as_deref(), Some("### Added\n- Asset notes for v0.11.0"));

    // 3. Priority 2: raw CHANGELOG.md section when asset is 404
    let n2 = fetch_release_notes_from(&releases_base, &raw_base, &api_base, "v0.12.0", 3);
    assert_eq!(n2.as_deref(), Some("### Fixed\n- Raw changelog fallback"));

    // 4. Priority 3: GitHub REST API body when asset & raw CHANGELOG are 404
    let n3 = fetch_release_notes_from(&releases_base, &raw_base, &api_base, "v0.13.0", 3);
    assert_eq!(n3.as_deref(), Some("### Notes\n- API body fallback"));

    // 5. Missing everywhere -> None
    let n4 = fetch_release_notes_from(&releases_base, &raw_base, &api_base, "v0.14.0", 3);
    assert!(n4.is_none());

    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
}

#[test]
fn test_effective_release_notes_and_pip_venv_support() {
    use crate::constants::VERSION;
    use crate::update::{
        current_version_changelog, detect_install_channel_from_path,
        effective_release_notes_and_url, upgrade_command_for_os, UpdateInfo,
    };

    // Installed version ahead of GitHub latest must NOT show older release's notes as current
    let ahead = UpdateInfo {
        installed: VERSION.to_string(),
        latest: Some("v0.9.0".to_string()),
        url: Some("https://github.com/picogeeks/blip/releases/tag/v0.9.0".to_string()),
        notes: Some("OLD v0.9.0 notes".to_string()),
        update_available: false,
        checked_at: Some(1),
        stale: false,
        cached: false,
        prompted: None,
        remind: false,
        error: None,
    };
    let (notes_ahead, _) = effective_release_notes_and_url(&ahead);
    assert_eq!(notes_ahead, current_version_changelog());
    assert_ne!(notes_ahead.as_deref(), Some("OLD v0.9.0 notes"));

    // Same version as latest prefers fetched notes (falling back to embedded)
    let same = UpdateInfo {
        latest: Some(format!("v{VERSION}")),
        url: Some(format!("https://github.com/picogeeks/blip/releases/tag/v{VERSION}")),
        notes: Some("Remote same-version notes".to_string()),
        ..ahead.clone()
    };
    let (notes_same, url_same) = effective_release_notes_and_url(&same);
    assert_eq!(notes_same.as_deref(), Some("Remote same-version notes"));
    assert!(url_same.ends_with(&format!("/tag/v{VERSION}")));

    // Newer version available shows new version's notes
    let newer = UpdateInfo {
        latest: Some("v9.9.9".to_string()),
        url: Some("https://github.com/picogeeks/blip/releases/tag/v9.9.9".to_string()),
        notes: Some("Shiny v9.9.9 features".to_string()),
        update_available: true,
        ..ahead
    };
    let (notes_new, url_new) = effective_release_notes_and_url(&newer);
    assert_eq!(notes_new.as_deref(), Some("Shiny v9.9.9 features"));
    assert!(url_new.ends_with("/tag/v9.9.9"));

    // pip upgrade command must not pass --user (which fails in virtualenvs)
    assert!(!upgrade_command_for_os("pip", false).contains("--user"));
    assert!(!upgrade_command_for_os("pip", true).contains("--user"));

    // Windows Store / user Python direct site-packages layout
    let tmp = TempDir::new().unwrap();
    let scripts_dir = tmp.path().join("Scripts");
    let direct_site = tmp
        .path()
        .join("site-packages")
        .join("blip_speedtest-0.10.0.dist-info");
    std::fs::create_dir_all(&scripts_dir).unwrap();
    std::fs::create_dir_all(&direct_site).unwrap();
    let win_exe = scripts_dir.join("blip.exe");
    std::fs::write(&win_exe, b"").unwrap();
    assert_eq!(
        detect_install_channel_from_path(&win_exe, true, false),
        "pip"
    );
}

#[test]
fn test_hetzner_builtin_endpoints_and_custom_id_fallback() {
    use crate::config::CustomServerEntry;
    use crate::servers::{builtin_servers, custom_entries_to_specs};

    let builtins = builtin_servers();
    let hetzners: Vec<_> = builtins
        .iter()
        .filter(|s| s.id.starts_with("hetzner-"))
        .collect();
    assert_eq!(hetzners.len(), 6);
    for h in hetzners {
        assert!(h.ping_url.ends_with('/'), "Hetzner ping should use root /");
        assert!(
            h.down_url.ends_with("/1GB.bin"),
            "Hetzner download should use /1GB.bin"
        );
        assert_eq!(h.up_url, "https://speed.cloudflare.com/__up");
        assert_eq!(
            h.cross_host_upload_host().as_deref(),
            Some("speed.cloudflare.com")
        );
    }

    // Punctuation-only custom server name without explicit id must never yield an empty id
    let custom = custom_entries_to_specs(&[CustomServerEntry {
        id: None,
        name: "!!!".to_string(),
        country: "DE".to_string(),
        location: None,
        kind: Some("http".to_string()),
        url: None,
        down_url: Some("https://mirror.example.org/100MB.bin".to_string()),
        up_url: None,
        ping_url: None,
    }]);
    assert_eq!(custom.len(), 1);
    assert!(!custom[0].id.is_empty());
    assert_eq!(custom[0].id, "mirror-example-org");
}

#[test]
fn test_static_http_six_stream_download_avoids_range_416() {
    use crate::engine::{SpeedTestRunner, TestOptions};
    use crate::servers::{ProviderKind, ServerSpec};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let download_range_hits = Arc::new(AtomicUsize::new(0));
    let stop_bg = stop.clone();
    let range_bg = download_range_hits.clone();

    let srv_handle = std::thread::spawn(move || {
        let payload = Arc::new(vec![b'a'; 131_072]);
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let payload = payload.clone();
                    let range_bg = range_bg.clone();
                    std::thread::spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut hdr_buf = [0u8; 4096];
                        loop {
                            let n = match stream.read(&mut hdr_buf) {
                                Ok(n) if n > 0 => n,
                                _ => break,
                            };
                            let req_str = String::from_utf8_lossy(&hdr_buf[..n]);
                            let first_line = req_str.lines().next().unwrap_or("");
                            if first_line.starts_with("GET / ") {
                                let _ = stream.write_all(
                                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: keep-alive\r\n\r\nok",
                                );
                            } else if first_line.starts_with("GET /1GB.bin") {
                                let has_range = req_str
                                    .lines()
                                    .any(|l| l.to_ascii_lowercase().starts_with("range:"));
                                if has_range {
                                    range_bg.fetch_add(1, Ordering::Relaxed);
                                    let _ = stream.write_all(
                                        b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                    );
                                    break;
                                }
                                let hdr = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    payload.len()
                                );
                                if stream.write_all(hdr.as_bytes()).is_ok() {
                                    let _ = stream.write_all(&payload);
                                }
                                break;
                            } else if first_line.starts_with("POST /up") {
                                let cl = req_str
                                    .lines()
                                    .find_map(|l| {
                                        let (k, v) = l.split_once(':')?;
                                        if k.eq_ignore_ascii_case("content-length") {
                                            v.trim().parse::<usize>().ok()
                                        } else {
                                            None
                                        }
                                    })
                                    .unwrap_or(0);
                                let body_start =
                                    req_str.find("\r\n\r\n").map(|i| i + 4).unwrap_or(n);
                                let mut rem = cl.saturating_sub(n.saturating_sub(body_start));
                                let mut sink = [0u8; 16384];
                                while rem > 0 {
                                    let to_read = rem.min(sink.len());
                                    match stream.read(&mut sink[..to_read]) {
                                        Ok(0) | Err(_) => break,
                                        Ok(k) => rem -= k,
                                    }
                                }
                                let _ = stream.write_all(
                                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                );
                                break;
                            } else {
                                break;
                            }
                        }
                    });
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let server = ServerSpec {
        id: "mock-static-6".to_string(),
        name: "Mock Static 6-stream".to_string(),
        country: "DE".to_string(),
        location: "Nuremberg, DE".to_string(),
        provider: ProviderKind::StaticHttp,
        host: format!("127.0.0.1:{}", addr.port()),
        ping_url: format!("http://127.0.0.1:{}/", addr.port()),
        down_url: format!("http://127.0.0.1:{}/1GB.bin", addr.port()),
        up_url: format!("http://127.0.0.1:{}/up", addr.port()),
    };

    let runner = SpeedTestRunner::new();
    let opts = TestOptions {
        duration_secs: 2,
        streams: Some(6),
        max_down_bytes: 4_000_000,
        max_up_bytes: 2_000_000,
        ..TestOptions::default()
    };
    let res = runner.run_test_with_options(&server, opts).unwrap();
    assert_eq!(download_range_hits.load(Ordering::Relaxed), 0);
    assert_eq!(res.server_id, "mock-static-6");
    assert_eq!(res.down_streams, Some(6));
    assert!(res.down_mbps > 0.0);
    assert!(res.up_mbps > 0.0);

    stop.store(true, Ordering::Relaxed);
    let _ = srv_handle.join();
}

#[test]
fn test_release_url_validation_and_safe_openers() {
    use crate::update::{
        effective_release_notes_and_url, is_safe_https_url, open_path, open_url,
        sanitize_release_url, UpdateInfo, RELEASES_URL,
    };
    use std::path::Path;

    // Valid stable and pre-release GitHub release URLs pass
    let stable = format!("{RELEASES_URL}/tag/v0.10.0");
    let rc = format!("{RELEASES_URL}/tag/v0.10.0-rc.1");
    let alpha = format!("{RELEASES_URL}/tag/v0.10.0-alpha.2");
    assert!(is_safe_https_url(&stable));
    assert!(is_safe_https_url(&rc));
    assert!(is_safe_https_url(&alpha));
    assert_eq!(sanitize_release_url(Some(&rc), &stable), rc);
    assert_eq!(sanitize_release_url(Some(&alpha), &stable), alpha);

    // Unsafe schemes, foreign hosts, shell metacharacters, and control chars are rejected
    for bad in [
        "http://github.com/picogeeks/blip/releases/tag/v0.10.0",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "\\\\evil.example\\share\\payload.exe",
        "https://evil.example/picogeeks/blip/releases/tag/v0.10.0",
        "https://github.com/picogeeks/blip/releases/tag/v0.10.0&calc",
        "https://github.com/picogeeks/blip/releases/tag/v0.10.0|id",
        "https://github.com/picogeeks/blip/releases/tag/v0.10.0%COMSPEC%",
        "https://github.com/picogeeks/blip/releases/tag/v0.10.0\n",
        "https://user@github.com/picogeeks/blip/releases/tag/v0.10.0",
    ] {
        assert_eq!(
            sanitize_release_url(Some(bad), &stable),
            stable,
            "expected fallback for unsafe URL: {bad}"
        );
    }

    // open_url refuses non-HTTPS and metacharacter URLs before spawning any OS command
    assert!(!open_url("file:///tmp"));
    assert!(!open_url("http://example.com"));
    assert!(!open_url("https://example.com/?a=1&b=2"));
    assert!(!open_url("https://example.com/a|b"));
    assert!(!open_url("https://example.com/a%20b"));

    // open_path refuses empty, non-existent, and control-char paths
    assert!(!open_path(Path::new("")));
    assert!(!open_path(Path::new("/nonexistent-blip-path-xyz")));
    assert!(!open_path(Path::new("/tmp/bad\npath")));

    // Tampered cached URL in UpdateInfo falls back cleanly to GitHub Releases tag URL
    let tampered = UpdateInfo {
        installed: "0.9.0".to_string(),
        latest: Some("v0.10.0".to_string()),
        url: Some("https://evil.example/phish&cmd".to_string()),
        notes: Some("Release notes".to_string()),
        update_available: true,
        checked_at: Some(1_700_000_000),
        stale: false,
        cached: true,
        prompted: None,
        remind: false,
        error: None,
    };
    let (_, resolved_url) = effective_release_notes_and_url(&tampered);
    assert_eq!(resolved_url, format!("{RELEASES_URL}/tag/v0.10.0"));
}

#[test]
fn test_strip_terminal_escapes_and_remote_sanitization() {
    use crate::constants::strip_terminal_escapes;
    use crate::servers::parse_librespeed_json;
    use crate::update::read_update_cache;

    // CSI colors/clear screen, OSC 52 (BEL and ST), DCS, 2-byte ESC, C1 CSI, BiDi, and NUL/CR/BS
    assert_eq!(
        strip_terminal_escapes("\x1b[31mEvil\x1b[0m \x1b[2JISP", false),
        "Evil ISP"
    );
    assert_eq!(
        strip_terminal_escapes("Ok\x1b]52;c;cHduZWQ=\x07Node", false),
        "OkNode"
    );
    assert_eq!(
        strip_terminal_escapes("Ok\x1b]0;Fake Title\x1b\\Node", false),
        "OkNode"
    );
    assert_eq!(
        strip_terminal_escapes("A\x1bPdcs-payload\x1b\\B\x1bcC\u{009B}31mD", false),
        "ABCD"
    );
    assert_eq!(
        strip_terminal_escapes("Hello\u{202E}dlroW\x00\x08\r\nLine2", false),
        "HellodlroW Line2"
    );
    assert_eq!(
        strip_terminal_escapes("Line1\r\n\x1b[32mLine2\x1b[0m", true),
        "Line1\nLine2"
    );
    // Normal international UTF-8 and typography preserved
    assert_eq!(
        strip_terminal_escapes("São Paulo — München • v0.9.0 → v0.10.0", false),
        "São Paulo — München • v0.9.0 → v0.10.0"
    );

    // LibreSpeed catalog entry with embedded OSC 52 + CSI in server name
    let raw_catalog = r#"[{
        "id": 42,
        "name": "\u001b]52;c;YmFk\u0007\u001b[31mBerlin\u001b[0m, DE",
        "server": "https://speed.example.de/",
        "dlURL": "garbage.php",
        "ulURL": "empty.php",
        "pingURL": "empty.php"
    }]"#;
    let parsed = parse_librespeed_json(raw_catalog);
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].name, "Berlin, DE");
    assert!(!parsed[0].name.contains('\x1b'));

    // Cached update.json with ANSI/OSC escapes in release notes is sanitized on read
    let dir = TempDir::new().unwrap();
    let cache_path = dir.path().join("update.json");
    std::fs::write(
        &cache_path,
        r####"{"checked_at":1700000000,"latest":"v0.10.0","notes":"### Added\n- \u001b]52;c;YmFk\u0007Clean feature\u001b[31m!\u001b[0m"}"####,
    )
    .unwrap();
    let cache = read_update_cache(&cache_path).unwrap();
    assert_eq!(cache.notes.as_deref(), Some("### Added\n- Clean feature!"));
}

#[test]
fn test_csv_formula_neutralization() {
    use crate::cli::csv_escape;
    use crate::export::{render_export, ExportFormat};
    use crate::history::HistoryRow;

    assert_eq!(csv_escape("=1+1"), "'=1+1");
    assert_eq!(csv_escape(" =1+1"), "' =1+1");
    assert_eq!(csv_escape("+SUM(A1:A2)"), "'+SUM(A1:A2)");
    assert_eq!(csv_escape("-2+3"), "'-2+3");
    assert_eq!(csv_escape("@SUM(1,2)"), "\"'@SUM(1,2)\"");
    assert_eq!(csv_escape("\t=1+1"), "'\t=1+1");
    assert_eq!(csv_escape("\r=1+1"), "\"'\r=1+1\"");

    // Normal text, A+ grades, and '--' placeholders remain unchanged
    assert_eq!(csv_escape("Comcast, Inc."), "\"Comcast, Inc.\"");
    assert_eq!(csv_escape("São Paulo"), "São Paulo");
    assert_eq!(csv_escape("A+"), "A+");
    assert_eq!(csv_escape("--"), "--");

    // End-to-end CSV export neutralizes untrusted ISP while keeping numeric columns numeric
    let row = HistoryRow {
        id: 7,
        tested_at: "2026-12-23 12:00".to_string(),
        ping_ms: 12.3,
        download_mbps: 100.5,
        upload_mbps: 50.25,
        isp: "=HYPERLINK(\"https://evil.example\")".to_string(),
        location: "Berlin, DE".to_string(),
        ip: "198.51.100.1".to_string(),
        iface: "Wi-Fi (en0)".to_string(),
        vpn: String::new(),
        down_mb: 50.0,
        up_mb: 25.0,
        edge: "FRA".to_string(),
        server: "+evil".to_string(),
        jitter_ms: Some(1.5),
        packet_loss_pct: Some(0.0),
        ping_min_ms: None,
        ping_max_ms: None,
        loss_source: Some("icmp".to_string()),
        down_latency_ms: Some(15.0),
        up_latency_ms: Some(16.0),
        bufferbloat_grade: Some("A+".to_string()),
        down_lat_mean_ms: None,
        down_lat_p95_ms: None,
        down_lat_max_ms: None,
        down_lat_jitter_ms: None,
        up_lat_mean_ms: None,
        up_lat_p95_ms: None,
        up_lat_max_ms: None,
        up_lat_jitter_ms: None,
        gw_idle_ms: None,
        gw_down_ms: None,
        gw_up_ms: None,
        diagnosis: None,
    };
    let csv = render_export(&[&row], ExportFormat::Csv, false);
    assert!(csv.contains("\"'=HYPERLINK(\"\"https://evil.example\"\")\""));
    assert!(csv.contains(",'+evil\n"));
    assert!(csv.contains(",A+,"));
    assert!(csv.contains("\"FRA (Frankfurt, DE)\""));
    assert!(csv.contains("7,2026-12-23 12:00,12.3,1.5,0.0,icmp,100.50,50.25,"));
}

#[test]
fn test_bounded_http_response_reads() {
    use crate::constants::read_bounded_string;
    use crate::servers::fetch_librespeed_servers_from;
    use crate::update::{fetch_latest_release_from, fetch_release_notes_from};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    // Direct helper checks: exact boundary, overflow by 1 byte, and invalid UTF-8
    assert_eq!(
        read_bounded_string("hello".as_bytes(), 5).as_deref(),
        Some("hello")
    );
    assert_eq!(read_bounded_string("hello!".as_bytes(), 5), None);
    assert_eq!(read_bounded_string([0xff, 0xfe].as_slice(), 8), None);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = stop.clone();

    let srv = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut req_buf = [0u8; 2048];
                    let n = stream.read(&mut req_buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&req_buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");

                    let (status, ctype, body): (&str, &str, Vec<u8>) = match path {
                        "/releases/latest" => ("404 Not Found", "text/plain", b"not found".to_vec()),
                        "/api/releases/latest" => {
                            let pad = "a".repeat(260 * 1024);
                            let json = format!(r#"{{"tag_name":"v9.9.9","body":"{pad}"}}"#);
                            ("200 OK", "application/json", json.into_bytes())
                        }
                        "/releases/download/v1.0.0/RELEASE_NOTES.md" => {
                            ("200 OK", "text/plain", vec![b'x'; 260 * 1024])
                        }
                        "/raw/v1.0.0/CHANGELOG.md" => {
                            let mut bytes = b"## [v1.0.0]\n- note\n".to_vec();
                            bytes.resize(520 * 1024, b'y');
                            ("200 OK", "text/plain", bytes)
                        }
                        "/api/releases/tags/v1.0.0" => {
                            let pad = "z".repeat(260 * 1024);
                            let json = format!(r#"{{"body":"{pad}"}}"#);
                            ("200 OK", "application/json", json.into_bytes())
                        }
                        "/servers-small.json" => (
                            "200 OK",
                            "application/json",
                            br#"[{"id":1,"name":"Paris, FR","server":"https://speed.example.fr/"}]"#
                                .to_vec(),
                        ),
                        "/servers-huge.json" => (
                            "200 OK",
                            "application/json",
                            vec![b' '; 2 * 1024 * 1024 + 64],
                        ),
                        _ => ("404 Not Found", "text/plain", Vec::new()),
                    };
                    let header = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(&body);
                    let _ = stream.flush();
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    let base = format!("http://{addr}");
    assert!(
        fetch_latest_release_from(&format!("{base}/releases"), &format!("{base}/api"), 3).is_none()
    );
    assert!(fetch_release_notes_from(
        &format!("{base}/releases"),
        &format!("{base}/raw"),
        &format!("{base}/api"),
        "v1.0.0",
        3,
    )
    .is_none());

    let small = fetch_librespeed_servers_from(&format!("{base}/servers-small.json")).unwrap();
    assert!(small.contains("speed.example.fr"));
    assert!(fetch_librespeed_servers_from(&format!("{base}/servers-huge.json")).is_none());

    stop.store(true, Ordering::Relaxed);
    let _ = srv.join();
}

#[test]
fn test_librespeed_catalog_url_validation_and_url_host() {
    use crate::servers::{parse_librespeed_json, resolve_server, url_host};

    let catalog_json = r#"[
        {"id": 1, "name": "Valid Relative", "server": "//speed.example.be/backend/", "dlURL": "garbage.php", "ulURL": "empty.php", "pingURL": "empty.php"},
        {"id": 2, "name": "Valid Port+Query", "server": "https://speed.example.org:8443/", "dlURL": "/backend/garbage.php?cors=true", "ulURL": "empty.php", "pingURL": "empty.php"},
        {"id": 3, "name": "Valid Public IPv4", "server": "https://1.1.1.1/"},
        {"id": 4, "name": "Valid Public IPv6", "server": "https://[2606:4700:4700::1111]/"},
        {"id": 10, "name": "Plain HTTP", "server": "http://speed.example.com/"},
        {"id": 11, "name": "FTP", "server": "ftp://speed.example.com/"},
        {"id": 12, "name": "Loopback v4", "server": "https://127.0.0.1/"},
        {"id": 13, "name": "Cloud Metadata", "server": "https://169.254.169.254/"},
        {"id": 14, "name": "RFC1918 10", "server": "https://10.0.0.1/"},
        {"id": 15, "name": "RFC1918 192", "server": "https://192.168.1.1/"},
        {"id": 16, "name": "CGNAT", "server": "https://100.64.0.1/"},
        {"id": 17, "name": "Unspecified", "server": "https://0.0.0.0/"},
        {"id": 18, "name": "Loopback v6", "server": "https://[::1]/"},
        {"id": 19, "name": "Link-local v6", "server": "https://[fe80::1]/"},
        {"id": 20, "name": "ULA v6", "server": "https://[fc00::1]/"},
        {"id": 21, "name": "v4-mapped loopback", "server": "https://[::ffff:127.0.0.1]/"},
        {"id": 22, "name": "localhost", "server": "https://localhost/"},
        {"id": 23, "name": "sub localhost", "server": "https://api.localhost/"},
        {"id": 24, "name": "mDNS local", "server": "https://printer.local/"},
        {"id": 25, "name": "GCP internal", "server": "https://metadata.google.internal/"},
        {"id": 26, "name": "Single label", "server": "https://intranet/"},
        {"id": 27, "name": "Octal loopback", "server": "https://0177.0.0.1/"},
        {"id": 28, "name": "Hex loopback", "server": "https://0x7f.0.0.1/"},
        {"id": 29, "name": "Userinfo @", "server": "https://user:pass@speed.example.com/"},
        {"id": 30, "name": "Base traversal", "server": "https://speed.example.com/a/../b"},
        {"id": 31, "name": "Base query", "server": "https://speed.example.com/?x=1"},
        {"id": 32, "name": "Poisoned dlURL //", "server": "https://speed.example.com/", "dlURL": "//evil.example/g.php"},
        {"id": 33, "name": "Poisoned dlURL scheme", "server": "https://speed.example.com/", "dlURL": "https://evil.example/g.php"},
        {"id": 34, "name": "Poisoned dlURL traversal", "server": "https://speed.example.com/", "dlURL": "../../etc/passwd"},
        {"id": 35, "name": "Poisoned ulURL @", "server": "https://speed.example.com/", "ulURL": "@evil.example/empty.php"},
        {"id": 36, "name": "Poisoned pingURL CRLF", "server": "https://speed.example.com/", "pingURL": "empty.php\r\nX-Inject: 1"}
    ]"#;

    let parsed = parse_librespeed_json(catalog_json);
    let ids: Vec<&str> = parsed.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["ls-1", "ls-2", "ls-3", "ls-4"]);
    assert_eq!(
        parsed[1].down_url,
        "https://speed.example.org:8443/backend/garbage.php?cors=true"
    );

    // Explicit user-supplied local --server URL still works for self-hosted / mock testing
    let local = resolve_server(Some("http://127.0.0.1:8080/"), None, &parsed).unwrap();
    assert_eq!(local.host, "127.0.0.1:8080");
    assert_eq!(local.down_url, "http://127.0.0.1:8080/garbage.php");

    // url_host strips userinfo@ and query/fragment
    assert_eq!(
        url_host("https://user:pass@speed.example.com:8443/path?a=1#frag"),
        "speed.example.com:8443"
    );
    assert_eq!(url_host("https://speed.example.com?a=1"), "speed.example.com");
}

#[test]
fn test_local_permissions_atomic_temp_writes_and_concurrency() {
    use crate::export::atomic_write_file;
    use crate::history::HistoryStore;
    use crate::update::{read_update_cache, write_update_cache, UpdateCache};

    let dir = TempDir::new().unwrap();
    let blip_home = dir.path().join(".blip");
    std::fs::create_dir_all(&blip_home).unwrap();
    let db_path = blip_home.join("history.db");

    // Simulate an existing 0.9.x installation with default 0755/0644 permissions and saved data
    {
        let store = HistoryStore::open(&db_path).unwrap();
        store
            .save(
                10.0,
                100.0,
                50.0,
                "ISP",
                "City",
                "198.51.100.1",
                "Wi-Fi",
                "",
                50.0,
                25.0,
                "FRA",
                "cloudflare",
            )
            .unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&blip_home, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o644)).unwrap();
    }

    // Opening with v0.10.0 preserves rows and tightens .blip -> 0700 and history.db -> 0600
    let reopened = HistoryStore::open(&db_path).unwrap();
    assert_eq!(reopened.fetch_all().unwrap().len(), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir_mode = std::fs::metadata(&blip_home).unwrap().permissions().mode() & 0o777;
        let db_mode = std::fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(db_mode, 0o600);
    }

    // Custom non-.blip parent directory permissions are NOT altered, while the DB file itself is 0600
    let shared_dir = dir.path().join("shared_dir");
    std::fs::create_dir_all(&shared_dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&shared_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let custom_db = shared_dir.join("custom.db");
    let _custom_store = HistoryStore::open(&custom_db).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let parent_mode = std::fs::metadata(&shared_dir).unwrap().permissions().mode() & 0o777;
        let file_mode = std::fs::metadata(&custom_db).unwrap().permissions().mode() & 0o777;
        assert_eq!(parent_mode, 0o755);
        assert_eq!(file_mode, 0o600);
    }

    // Pre-planted symlink at <dest>.tmp is never followed or clobbered
    let report = dir.path().join("report.csv");
    #[cfg(unix)]
    let victim = {
        use std::os::unix::fs::symlink;
        let victim = dir.path().join("victim.txt");
        std::fs::write(&victim, "do-not-touch").unwrap();
        let planted_tmp = dir.path().join("report.csv.tmp");
        symlink(&victim, &planted_tmp).unwrap();
        victim
    };
    atomic_write_file(&report, "id,ping\n1,12.3\n").unwrap();
    assert_eq!(std::fs::read_to_string(&report).unwrap(), "id,ping\n1,12.3\n");
    #[cfg(unix)]
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "do-not-touch");

    // Concurrent atomic writes to update.json produce valid JSON, 0600 perms, and zero stray .tmp files
    let cache_path = blip_home.join("update.json");
    let mut handles = Vec::new();
    for worker in 0..8u64 {
        let p = cache_path.clone();
        handles.push(std::thread::spawn(move || {
            for iter in 0..5u64 {
                let cache = UpdateCache {
                    checked_at: 1_700_000_000 + worker * 10 + iter,
                    latest: format!("v0.10.{worker}"),
                    url: Some(format!(
                        "https://github.com/picogeeks/blip/releases/tag/v0.10.{worker}"
                    )),
                    notes: Some(format!("Notes from worker {worker} iter {iter}")),
                    prompted: None,
                    dismissed: None,
                    remind: None,
                };
                write_update_cache(&cache, &p);
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let parsed = read_update_cache(&cache_path).expect("concurrent update.json must stay valid");
    assert!(parsed.latest.starts_with("v0.10."));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&cache_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let stray_tmps: Vec<_> = std::fs::read_dir(&blip_home)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
        .collect();
    assert!(stray_tmps.is_empty(), "stray temp files left behind: {stray_tmps:?}");
}

#[test]
fn test_status_line_animation_and_ellipsis() {
    use crate::constants::{ellipsis_active_dot, spinner_frame_for};

    assert_eq!(spinner_frame_for(0, true), "⠋");
    assert_eq!(spinner_frame_for(1, true), "⠙");
    assert_eq!(spinner_frame_for(7, true), "⠧");
    assert_eq!(spinner_frame_for(8, true), "⠋");

    assert_eq!(spinner_frame_for(0, false), "|");
    assert_eq!(spinner_frame_for(1, false), "/");
    assert_eq!(spinner_frame_for(2, false), "-");
    assert_eq!(spinner_frame_for(3, false), "\\");
    assert_eq!(spinner_frame_for(4, false), "|");

    assert_eq!(ellipsis_active_dot(0), 0);
    assert_eq!(ellipsis_active_dot(5), 0);
    assert_eq!(ellipsis_active_dot(6), 1);
    assert_eq!(ellipsis_active_dot(12), 2);
    assert_eq!(ellipsis_active_dot(18), 0);
}

#[test]
fn test_cross_platform_vpn_ipv4_detection() {
    use crate::engine::{
        extract_ifconfig_inet_ipv4, is_routable_tunnel_ipv4, parse_linux_ip_addr_ipv4,
        parse_windows_netsh_ipv4_ifaces,
    };

    assert!(is_routable_tunnel_ipv4("100.100.50.10"));
    assert!(is_routable_tunnel_ipv4("10.8.0.2"));
    assert!(is_routable_tunnel_ipv4("192.168.1.42"));
    assert!(!is_routable_tunnel_ipv4("127.0.0.1"));
    assert!(!is_routable_tunnel_ipv4("169.254.12.34"));
    assert!(!is_routable_tunnel_ipv4("0.0.0.0"));
    assert!(!is_routable_tunnel_ipv4("not-an-ip"));

    let linux_out = "\
1: lo    inet 127.0.0.1/8 scope host lo\\       valid_lft forever preferred_lft forever
2: wlan0 inet 192.168.1.25/24 brd 192.168.1.255 scope global wlan0
3: tailscale0 inet 100.88.12.3/32 scope global tailscale0
4: wg0   inet 169.254.1.2/16 scope link wg0
5: tun0@if7 inet 10.8.0.6/24 scope global tun0
";
    let linux_set = parse_linux_ip_addr_ipv4(linux_out);
    assert!(linux_set.contains("wlan0"));
    assert!(linux_set.contains("tailscale0"));
    assert!(linux_set.contains("tun0"));
    assert!(!linux_set.contains("lo"));
    assert!(!linux_set.contains("wg0"));

    assert_eq!(
        extract_ifconfig_inet_ipv4("\tinet 100.90.1.2 --> 100.90.1.2 netmask 0xffffffff").as_deref(),
        Some("100.90.1.2")
    );
    assert_eq!(
        extract_ifconfig_inet_ipv4("\tinet 169.254.44.55 netmask 0xffff0000").as_deref(),
        Some("169.254.44.55")
    );
    assert_eq!(extract_ifconfig_inet_ipv4("\tinet6 fe80::1%utun0 prefixlen 64"), None);

    let win_out = r#"
Configuration for interface "Wi-Fi"
    DHCP enabled:                         Yes
    IP Address:                           192.168.1.42
    Subnet Prefix:                        192.168.1.0/24 (mask 255.255.255.0)
    Default Gateway:                      192.168.1.1

Configuration for interface "Tailscale"
    DHCP enabled:                         No
    Autoconfiguration IP Address:         169.254.10.20

Configuration for interface "WireGuard"
    DHCP enabled:                         No
    IP Address:                           10.0.0.2
    Subnet Prefix:                        10.0.0.0/24 (mask 255.255.255.0)

Konfiguration der Schnittstelle "Tailscale-DE"
    DHCP aktiviert:                       Nein
    IP-Adresse:                           100.100.50.10
"#;
    let win_set = parse_windows_netsh_ipv4_ifaces(win_out);
    assert!(win_set.contains("Wi-Fi"));
    assert!(!win_set.contains("Tailscale"));
    assert!(win_set.contains("WireGuard"));
    assert!(win_set.contains("Tailscale-DE"));
}

#[test]
fn test_speed_unit_and_100gbps_cell_alignment() {
    use crate::constants::{
        format_mb_pair_cell, format_mb_short, format_speed_cell, format_speed_parts, SpeedUnit,
    };

    assert_eq!(SpeedUnit::default(), SpeedUnit::Mbps);
    assert_eq!(SpeedUnit::parse("auto"), Some(SpeedUnit::Auto));
    assert_eq!(SpeedUnit::parse("Mbps"), Some(SpeedUnit::Mbps));
    assert_eq!(SpeedUnit::parse("invalid"), None);
    assert_eq!(SpeedUnit::Mbps.toggle(), SpeedUnit::Auto);
    assert_eq!(SpeedUnit::Auto.toggle(), SpeedUnit::Mbps);

    // Fixed Mbps mode supports up to 100 Gbps (100000.0) without overflowing either width.
    assert_eq!(
        format_speed_cell(100_000.0, SpeedUnit::Mbps, true, 10),
        "100000.0 M"
    );
    assert_eq!(
        format_speed_cell(100_000.0, SpeedUnit::Mbps, false, 13),
        "100000.0 Mbps"
    );
    assert_eq!(
        format_speed_cell(1_202.5, SpeedUnit::Mbps, false, 13).chars().count(),
        13
    );
    assert_eq!(
        format_speed_cell(1_202.5, SpeedUnit::Mbps, true, 10).chars().count(),
        10
    );
    // Extreme >100 Gbps in fixed Mbps still stays inside the column width.
    assert!(
        format_speed_cell(1_500_000.0, SpeedUnit::Mbps, true, 10)
            .chars()
            .count()
            <= 10
    );
    assert!(
        format_speed_cell(1_500_000.0, SpeedUnit::Mbps, false, 13)
            .chars()
            .count()
            <= 13
    );

    // Auto unit mode scales cleanly across Kbps / Mbps / Gbps / Tbps.
    assert_eq!(format_speed_parts(0.85, SpeedUnit::Auto, false), ("850.0".into(), "Kbps"));
    assert_eq!(format_speed_parts(42.5, SpeedUnit::Auto, false), ("42.50".into(), "Mbps"));
    assert_eq!(format_speed_parts(1_202.5, SpeedUnit::Auto, false), ("1.20".into(), "Gbps"));
    assert_eq!(format_speed_parts(100_000.0, SpeedUnit::Auto, false), ("100.0".into(), "Gbps"));
    assert_eq!(format_speed_parts(1_250_000.0, SpeedUnit::Auto, false), ("1.25".into(), "Tbps"));
    assert_eq!(format_speed_parts(100_000.0, SpeedUnit::Auto, true), ("100.0".into(), "G"));
    assert_eq!(format_speed_cell(100_000.0, SpeedUnit::Auto, true, 10), "   100.0 G");
    assert_eq!(format_speed_cell(100_000.0, SpeedUnit::Auto, false, 13), "   100.0 Gbps");

    // Transfer-size MB pair column is always exactly 9 chars (fixes gigabit+ skew).
    for (down, up, expected) in [
        (500.0, 254.0, " 500/254 "),
        (1000.0, 504.0, "1000/504 "),
        (1796.0, 1008.0, "1796/1008"),
        (125_000.0, 98_000.0, "125G/98G "),
        (1_200_000.0, 800_000.0, "1.2T/800G"),
        (f64::NAN, -5.0, "   0/0   "),
    ] {
        let cell = format_mb_pair_cell(down, up);
        assert_eq!(cell, expected);
        assert_eq!(cell.chars().count(), 9);
    }
    assert_eq!(format_mb_short(9999.0), "9999");
    assert_eq!(format_mb_short(10_000.0), "10G");

    // CLI --unit flag parsing.
    use crate::cli::CliArgs;
    use clap::Parser;
    let auto_args = CliArgs::try_parse_from(["blip", "--history", "--unit", "auto"]).unwrap();
    assert_eq!(auto_args.unit.as_deref(), Some("auto"));
    let mbps_args = CliArgs::try_parse_from(["blip", "--history", "--unit", "mbps"]).unwrap();
    assert_eq!(mbps_args.unit.as_deref(), Some("mbps"));
    assert!(CliArgs::try_parse_from(["blip", "--history", "--unit", "bps"]).is_err());
}

#[test]
fn test_udp_stun_packet_loss_mock_zero_and_ten_percent() {
    use crate::engine::measure_udp_stun_loss_addr;
    use std::net::UdpSocket;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    let spawn_mock_stun = |drop_every_nth: Option<usize>| {
        let srv = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = srv.local_addr().unwrap();
        srv.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let handle = std::thread::spawn(move || {
            let mut buf = [0u8; 256];
            let mut seen = 0usize;
            while !stop_bg.load(Ordering::Relaxed) {
                match srv.recv_from(&mut buf) {
                    Ok((n, peer)) if n >= 20 && buf[0] == 0x00 && buf[1] == 0x01 => {
                        seen += 1;
                        if drop_every_nth.is_some_and(|k| seen.is_multiple_of(k)) {
                            continue;
                        }
                        // Send a valid RFC 5389 Binding Success Response echoing cookie + TxID.
                        let mut resp = [0u8; 20];
                        resp[0] = 0x01;
                        resp[1] = 0x01;
                        resp[4..20].copy_from_slice(&buf[4..20]);
                        let _ = srv.send_to(&resp, peer);
                    }
                    _ => {}
                }
            }
        });
        (addr, stop, handle)
    };

    let cancel = AtomicBool::new(false);

    // 0% loss mock
    let (addr0, stop0, h0) = spawn_mock_stun(None);
    let (loss0, sent0, recv0) = measure_udp_stun_loss_addr(addr0, 20, 2, &cancel, None).unwrap();
    stop0.store(true, Ordering::Relaxed);
    let _ = h0.join();
    assert_eq!(sent0, 20);
    assert_eq!(recv0, 20);
    assert!((loss0 - 0.0).abs() < 1e-6, "expected 0% loss, got {loss0}");

    // Exact 10% simulated packet drop (drops 2 out of 20 packets)
    let (addr10, stop10, h10) = spawn_mock_stun(Some(10));
    let (loss10, sent10, recv10) =
        measure_udp_stun_loss_addr(addr10, 20, 2, &cancel, None).unwrap();
    stop10.store(true, Ordering::Relaxed);
    let _ = h10.join();
    assert_eq!(sent10, 20);
    assert_eq!(recv10, 18);
    assert!((loss10 - 10.0).abs() < 1e-6, "expected 10% loss, got {loss10}");
}

#[test]
fn test_resolve_idle_packet_loss_chain() {
    use crate::engine::resolve_idle_packet_loss;

    // Healthy UDP takes top priority
    assert_eq!(
        resolve_idle_packet_loss(Some(0.5), Some(2.0), 0.0),
        (0.5, "udp".to_string())
    );
    // Firewalled UDP (100% loss while HTTP succeeded) falls through to ICMP
    assert_eq!(
        resolve_idle_packet_loss(Some(100.0), Some(2.0), 0.0),
        (2.0, "icmp".to_string())
    );
    // Both UDP and ICMP firewalled -> falls through to HTTP
    assert_eq!(
        resolve_idle_packet_loss(Some(100.0), Some(100.0), 0.0),
        (0.0, "http".to_string())
    );
    // No UDP -> ICMP -> HTTP
    assert_eq!(
        resolve_idle_packet_loss(None, Some(4.0), 0.0),
        (4.0, "icmp".to_string())
    );
    assert_eq!(
        resolve_idle_packet_loss(None, None, 6.25),
        (6.25, "http".to_string())
    );
    // Genuine total outage (UDP + HTTP both 100%) preserves UDP
    assert_eq!(
        resolve_idle_packet_loss(Some(100.0), Some(100.0), 100.0),
        (100.0, "udp".to_string())
    );
}

#[test]
fn test_multigigabit_stream_scaling() {
    use crate::engine::{adaptive_target_streams, initial_upload_hint};

    assert_eq!(adaptive_target_streams(5.0), 2);
    assert_eq!(adaptive_target_streams(50.0), 4);
    assert_eq!(adaptive_target_streams(250.0), 6);
    assert_eq!(adaptive_target_streams(900.0), 8);
    assert_eq!(adaptive_target_streams(2000.0), 12);
    assert_eq!(adaptive_target_streams(4500.0), 16);

    // Download-hinted initial upload sizing protects slow DSL while lifting high-RTT multi-gig ramp
    assert_eq!(initial_upload_hint(10.0, false), (2, 128_000));
    assert_eq!(initial_upload_hint(250.0, false), (2, 128_000));
    assert_eq!(initial_upload_hint(900.0, false), (4, 512_000));
    assert_eq!(initial_upload_hint(5000.0, false), (4, 1_000_000));
    assert_eq!(initial_upload_hint(5000.0, true), (1, 65_536));
}

#[test]
fn test_plan_parsing_config_and_saturation_guard() {
    use crate::engine::{compute_ramp_ratio, evaluate_saturation, parse_plan_speeds};

    assert_eq!(parse_plan_speeds("300").unwrap(), (300.0, None));
    assert_eq!(parse_plan_speeds("300/100").unwrap(), (300.0, Some(100.0)));
    assert_eq!(
        parse_plan_speeds(" 1000 / 500.5 ").unwrap(),
        (1000.0, Some(500.5))
    );
    assert!(parse_plan_speeds("").is_err());
    assert!(parse_plan_speeds("0").is_err());
    assert!(parse_plan_speeds("-50").is_err());
    assert!(parse_plan_speeds("300/100/50").is_err());
    assert!(parse_plan_speeds("abc").is_err());

    // Config persistence + CLI override for plan_down_mbps / plan_up_mbps
    let dir = TempDir::new().unwrap();
    let cfg_path = dir.path().join("config.json");
    std::fs::write(
        &cfg_path,
        r#"{"plan_down_mbps": 500, "plan_up_mbps": 250}"#,
    )
    .unwrap();
    let (cfg, issues) = load_config(Some(&cfg_path));
    assert!(issues.is_empty(), "unexpected config issues: {issues:?}");
    assert_eq!(cfg.plan_down_mbps, Some(500.0));
    assert_eq!(cfg.plan_up_mbps, Some(250.0));

    let cli = CliOverrides {
        plan_down_mbps: Some(300.0),
        ..Default::default()
    };
    let resolved = resolve_settings(&cli, &cfg);
    assert_eq!(resolved.plan_down_mbps, Some(300.0));
    assert_eq!(resolved.plan_up_mbps, Some(250.0));

    // Saturated link (>=75% of plan, >=2.5s steady, flat ramp) -> confident
    let ok = evaluate_saturation(280.0, 92.0, Some(300.0), Some(100.0), 6.5, 6.2, Some(1.02), Some(0.99));
    assert!(ok.confident);
    assert!(ok.warnings.is_empty());
    assert_eq!(ok.down_pct_of_plan, Some(93.3));
    assert_eq!(ok.up_pct_of_plan, Some(92.0));

    // Under-saturated Wi-Fi (<75% of plan) -> not confident with explicit warning
    let low = evaluate_saturation(120.0, 95.0, Some(300.0), Some(100.0), 6.5, 6.2, Some(1.01), Some(1.00));
    assert!(!low.confident);
    assert_eq!(low.down_pct_of_plan, Some(40.0));
    assert!(low.warnings.iter().any(|w| w.contains("<75%")));

    // Short steady window + late TCP ramp -> not confident
    let short = evaluate_saturation(100.0, 50.0, None, None, 1.5, 5.0, Some(1.65), Some(1.05));
    assert!(!short.confident);
    assert_eq!(short.warnings.len(), 2);

    // Ramp ratio helper on flat vs ramping slices
    let flat: Vec<(f64, f64)> = (12..=32).map(|i| (i as f64 * 0.1, 100.0)).collect();
    assert!((compute_ramp_ratio(&flat, 1.2).unwrap() - 1.0).abs() < 1e-6);
    let mut ramping: Vec<(f64, f64)> = (12..=27).map(|i| (i as f64 * 0.1, 50.0)).collect();
    ramping.extend((28..=32).map(|i| (i as f64 * 0.1, 100.0)));
    assert!(compute_ramp_ratio(&ramping, 1.2).unwrap() > 1.8);
}

#[test]
fn test_pick_fastest_server_mock_offline() {
    use crate::servers::{pick_fastest_server, ProviderKind, ServerSpec};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    let spawn_ping_server = |delay_ms: u64| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let handle = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut sock, _)) => {
                        let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));
                        std::thread::spawn(move || {
                            let mut buf = [0u8; 2048];
                            // Handle warmup + timed request on keep-alive connection.
                            for _ in 0..4 {
                                match sock.read(&mut buf) {
                                    Ok(0) | Err(_) => break,
                                    Ok(_) => {
                                        if delay_ms > 0 {
                                            std::thread::sleep(Duration::from_millis(delay_ms));
                                        }
                                        let resp = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: keep-alive\r\n\r\n";
                                        if sock.write_all(resp.as_bytes()).is_err() {
                                            break;
                                        }
                                    }
                                }
                            }
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        (addr, stop, handle)
    };

    let (slow_addr, stop_slow, h_slow) = spawn_ping_server(95);
    let (fast_addr, stop_fast, h_fast) = spawn_ping_server(5);

    let catalog = vec![
        ServerSpec {
            id: "mock-slow".to_string(),
            name: "Mock Slow".to_string(),
            country: "DE".to_string(),
            location: "Slow, DE".to_string(),
            provider: ProviderKind::LibreSpeed,
            host: format!("127.0.0.1:{}", slow_addr.port()),
            ping_url: format!("http://127.0.0.1:{}/empty", slow_addr.port()),
            down_url: format!("http://127.0.0.1:{}/garbage", slow_addr.port()),
            up_url: format!("http://127.0.0.1:{}/empty", slow_addr.port()),
        },
        ServerSpec {
            id: "mock-fast".to_string(),
            name: "Mock Fast".to_string(),
            country: "DE".to_string(),
            location: "Fast, DE".to_string(),
            provider: ProviderKind::LibreSpeed,
            host: format!("127.0.0.1:{}", fast_addr.port()),
            ping_url: format!("http://127.0.0.1:{}/empty", fast_addr.port()),
            down_url: format!("http://127.0.0.1:{}/garbage", fast_addr.port()),
            up_url: format!("http://127.0.0.1:{}/empty", fast_addr.port()),
        },
    ];

    let (winner, ranked) = pick_fastest_server(&catalog, Some("DE"));
    stop_slow.store(true, Ordering::Relaxed);
    stop_fast.store(true, Ordering::Relaxed);
    let _ = h_slow.join();
    let _ = h_fast.join();

    assert_eq!(winner.id, "mock-fast");
    assert_eq!(ranked.len(), 2);
    assert_eq!(ranked[0].0, "mock-fast");
    assert!(ranked[0].1 < ranked[1].1);
}

#[test]
fn test_cli_fastest_and_plan_flags() {
    use crate::cli::CliArgs;
    use clap::Parser;

    let args = CliArgs::try_parse_from([
        "blip", "--cli", "--fastest", "--country", "DE", "--plan", "300/100",
    ])
    .unwrap();
    assert!(args.fastest);
    assert_eq!(args.country.as_deref(), Some("DE"));
    assert_eq!(args.plan.as_deref(), Some("300/100"));

    // --fastest conflicts with explicit --server
    assert!(CliArgs::try_parse_from(["blip", "--cli", "--fastest", "--server", "cloudflare"]).is_err());
}



