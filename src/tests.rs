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
    assert_eq!(
        upgrade_command("npm"),
        "npm install -g @picogeeks/blip-speedtest@latest"
    );
    assert_eq!(
        upgrade_command("cargo"),
        "cargo install blip-speedtest --force"
    );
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
        ipv4: Some("203.0.113.10".to_string()),
        ipv6: Some("2001:db8::10".to_string()),
        lan_ip: "192.0.2.20".to_string(),
        iface: "Wi-Fi (en0)".to_string(),
        vpn: String::new(),
        edge: "DEL (New Delhi, IN)".to_string(),
        server: "speed.cloudflare.com".to_string(),
        protocol: "HTTP/1.1".to_string(),
    };
    let csv_out = format_csv_result(
        "2026-12-16 02:20",
        14.2,
        245.67,
        89.12,
        25.0,
        10.0,
        &profile,
    );
    let lines: Vec<&str> = csv_out.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].starts_with("tested_at,ping_ms,download_mbps,upload_mbps"));
    assert!(lines[0].contains(",ip,ipv4,ipv6,iface,"));
    assert!(lines[1].contains("\"Acme \"\"Fiber\"\" ISP\",\"City, CC\""));
    assert!(lines[1].contains(",203.0.113.10,203.0.113.10,2001:db8::10,"));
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
    assert!(
        install_desktop_entry(Some(&app_dir), Some(Path::new("/tmp/bad\nExec=id/blip"))).is_err()
    );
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
    // Seed signed verified registry cache so offline resolution finds verified nodes
    let verified_cache = dir.path().join("verified_servers.json");
    let verified_sig = dir.path().join("verified_servers.json.sig");
    std::fs::write(
        &verified_cache,
        include_str!("../docs/registry/servers.json"),
    )
    .unwrap();
    std::fs::write(
        &verified_sig,
        include_str!("../docs/registry/servers.json.sig"),
    )
    .unwrap();
    let catalog = load_server_catalog(&cache, false);
    assert!(catalog.len() > builtin_servers().len());

    let by_cc = resolve_server(None, Some("be"), &catalog).unwrap();
    assert_eq!(by_cc.id, "ls-42");

    let by_id = resolve_server(Some("hetzner-nbg1"), None, &catalog).unwrap();
    assert_eq!(by_id.country, "DE");

    let custom =
        resolve_server(Some("https://speed.example.org/100MB.bin"), None, &catalog).unwrap();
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
    std::fs::write(
        dir.path().join("verified_servers.json"),
        include_str!("../docs/registry/servers.json"),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("verified_servers.json.sig"),
        include_str!("../docs/registry/servers.json.sig"),
    )
    .unwrap();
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
    let (med, min, max, jit, loss) = compute_latency_stats(&[10.0, 20.0, 15.0, 25.0], 1).unwrap();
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
        ip_v6: String::new(),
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
        note: String::new(),
        down_min_mbps: None,
        down_max_mbps: None,
        up_min_mbps: None,
        up_max_mbps: None,
        download_stream_count: None,
        upload_stream_count: None,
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
    assert!(down_only == "↓ 34.2 ms (jit 4.3)  ↑ —" || down_only == "v 34.2 ms (jit 4.3)  ^ --");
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
    let mut slices = vec![(0.2, 50.0), (0.5, 150.0), (0.9, 400.0), (1.1, 600.0)];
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
    assert!(
        (fallback_mbps - 2.0).abs() < 1e-6,
        "expected 2.0, got {fallback_mbps}"
    );

    // Zero-byte draining ticks between bursts must NOT be discarded
    let mut bursty = Vec::new();
    for i in 0..20 {
        let t = 1.3 + i as f64 * 0.1;
        // Alternating 100.0 Mbps and 0.0 Mbps -> true average is 50.0 Mbps
        bursty.push((t, if i % 2 == 0 { 100.0 } else { 0.0 }));
    }
    let bursty_mbps = compute_steady_state_mbps(&bursty, 12_500_000, 3.3);
    assert!(
        (bursty_mbps - 50.0).abs() < 1e-6,
        "expected 50.0, got {bursty_mbps}"
    );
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
                            let body_start = req_str.find("\r\n\r\n").map(|i| i + 4).unwrap_or(n);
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
        continent: None,
        location: "Localhost".to_string(),
        provider: ProviderKind::LibreSpeed,
        trust: crate::servers::TrustTier::Custom,
        host: format!("127.0.0.1:{}", addr.port()),
        ping_url: format!("http://127.0.0.1:{}/empty", addr.port()),
        down_url: format!("http://127.0.0.1:{}/down", addr.port()),
        up_url: format!("http://127.0.0.1:{}/up", addr.port()),
        capacity: None,
        token: None,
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
    let good = compute_suitability(
        500.0,
        400.0,
        12.0,
        Some(4.0),
        Some(8.0),
        Some(12.0),
        Some(2.0),
        Some(0.0),
    );
    assert_eq!(good.web_streaming.rating, Rating::Good);
    assert_eq!(good.calls.rating, Rating::Good);
    assert_eq!(good.gaming.rating, Rating::Good);
    assert_eq!(good.remote_shell.rating, Rating::Good);

    let poor = compute_suitability(
        8.0,
        2.0,
        110.0,
        Some(250.0),
        Some(300.0),
        Some(420.0),
        Some(60.0),
        Some(3.5),
    );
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
    use crate::engine::{parse_linux_proc_route_gateway, parse_macos_gateway, parse_ping_rtt_ms};

    let mac_out =
        "   route to: default\ndestination: default\n    gateway: 192.168.1.1\n  interface: en0\n";
    assert_eq!(
        parse_macos_gateway(mac_out),
        Some("192.168.1.1".to_string())
    );

    // 0101A8C0 in little-endian hex = 192.168.1.1
    let linux_route = "Iface\tDestination\tGateway\tFlags\neth0\t00000000\t0101A8C0\t0003\n";
    assert_eq!(
        parse_linux_proc_route_gateway(linux_route),
        Some("192.168.1.1".to_string())
    );

    assert_eq!(
        parse_ping_rtt_ms("64 bytes from 192.168.1.1: icmp_seq=0 ttl=64 time=2.45 ms"),
        Some(2.45)
    );
    assert_eq!(
        parse_ping_rtt_ms("Reply from 192.168.1.1: bytes=32 time<1ms TTL=64"),
        Some(1.0)
    );

    assert!(
        diagnose_bufferbloat(Some(1.5), Some(2.0), Some(2.5), Some(12.0), true).contains("Clean")
    );
    assert!(
        diagnose_bufferbloat(Some(1.5), Some(80.0), Some(2.0), Some(90.0), true)
            .contains("Wi-Fi/router")
    );
    assert!(
        diagnose_bufferbloat(Some(1.5), Some(80.0), Some(2.0), Some(90.0), false)
            .contains("router queue")
    );
    assert!(
        diagnose_bufferbloat(Some(1.5), Some(3.0), Some(4.0), Some(120.0), false)
            .contains("upstream")
    );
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
        ip_v6: "2001:db8::42".to_string(),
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
        note: String::new(),
        down_min_mbps: Some(290.5),
        down_max_mbps: Some(332.1),
        up_min_mbps: Some(91.0),
        up_max_mbps: Some(104.8),
        download_stream_count: Some(8),
        upload_stream_count: Some(6),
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
    assert!(data_line.contains("2001:db8::42"));
    assert!(data_line.contains(",B,"));

    // JSON (privacy ON) uses null for redacted PII while keeping media type & metrics
    let json = render_export(&[&row], ExportFormat::Json, true);
    assert!(!json.contains("Acme Fiber"));
    assert!(!json.contains("203.0.113.42"));
    assert!(!json.contains("2001:db8::42"));
    assert!(!json.contains("Austin"));
    assert!(!json.contains("utun9"));
    assert!(!json.contains("en0"));
    assert!(!json.contains("DFW"));
    assert!(json.contains("\"isp\": null"));
    assert!(json.contains("\"ip\": null"));
    assert!(json.contains("\"ipv4\": null"));
    assert!(json.contains("\"ipv6\": null"));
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
    assert!(!data_priv.contains("2001:db8::42"));
    assert!(!data_priv.contains("░"));
    assert!(data_priv.ends_with(",,,,,,Wi-Fi,,,,"));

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
    assert_eq!(
        ExportFormat::from_extension(Path::new("out.json")),
        Some(ExportFormat::Json)
    );
    assert_eq!(
        ExportFormat::from_extension(Path::new("out.CSV")),
        Some(ExportFormat::Csv)
    );
    assert_eq!(
        ExportFormat::from_extension(Path::new("out.md")),
        Some(ExportFormat::Markdown)
    );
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
    assert_eq!(
        parse_server_timing_ms("cfRequestDuration;dur=4.75"),
        Some(4.75)
    );
    assert_eq!(
        parse_server_timing_ms("cfL4;desc=proto, cfRequestDuration;dur=12.5, edge;dur=1"),
        Some(12.5)
    );
    assert_eq!(
        parse_server_timing_ms("CFREQUESTDURATION;DUR=0.8"),
        Some(0.8)
    );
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
        continent: None,
        location: "Localhost".to_string(),
        provider: ProviderKind::LibreSpeed,
        trust: crate::servers::TrustTier::Custom,
        host: format!("127.0.0.1:{}", addr.port()),
        ping_url: format!("http://127.0.0.1:{}/empty", addr.port()),
        down_url: format!("http://127.0.0.1:{}/down", addr.port()),
        up_url: format!("http://127.0.0.1:{}/up", addr.port()),
        capacity: None,
        token: None,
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
    assert_eq!(
        resolve_packet_loss(Some(100.0), 0.0),
        (0.0, "http".to_string())
    );
    assert_eq!(
        resolve_packet_loss(Some(100.0), 10.0),
        (10.0, "http".to_string())
    );
    // Real total outage (both ICMP and HTTP 100% loss) -> keep ICMP
    assert_eq!(
        resolve_packet_loss(Some(100.0), 100.0),
        (100.0, "icmp".to_string())
    );
    // Reachable ICMP with partial loss -> trust wire-level ICMP
    assert_eq!(
        resolve_packet_loss(Some(5.0), 0.0),
        (5.0, "icmp".to_string())
    );
    assert_eq!(
        resolve_packet_loss(Some(0.0), 0.0),
        (0.0, "icmp".to_string())
    );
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
    let sat = compute_suitability(
        150.0,
        25.0,
        650.0,
        Some(5.0),
        Some(5.0),
        Some(10.0),
        Some(3.0),
        Some(0.0),
    );
    assert_eq!(sat.web_streaming.rating, Rating::Good);
    assert_eq!(sat.calls.rating, Rating::Poor);
    assert!(sat.calls.reason.as_deref().unwrap_or("").contains("idle"));
    assert_eq!(sat.gaming.rating, Rating::Poor);
    assert_eq!(sat.remote_shell.rating, Rating::Poor);
    assert!(sat
        .remote_shell
        .reason
        .as_deref()
        .unwrap_or("")
        .contains("idle"));

    // Gaming requires minimum bandwidth (>= 5/1 Mbps) and low p95 bloat (< 60 ms)
    let slow_game = compute_suitability(
        1.0,
        0.3,
        15.0,
        Some(5.0),
        Some(5.0),
        Some(10.0),
        Some(1.0),
        Some(0.0),
    );
    assert_eq!(slow_game.gaming.rating, Rating::Poor);
    let spiky_game = compute_suitability(
        200.0,
        50.0,
        15.0,
        Some(10.0),
        Some(12.0),
        Some(85.0),
        Some(2.0),
        Some(0.0),
    );
    assert_eq!(spiky_game.gaming.rating, Rating::Fair);
    assert!(spiky_game
        .gaming
        .reason
        .as_deref()
        .unwrap_or("")
        .contains("p95"));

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
    use crate::update::{channel_label, detect_install_channel_from_path, upgrade_command_for_os};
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
        detect_install_channel_from_path(
            Path::new(r"C:\Users\alice\.cargo\bin\blip.exe"),
            true,
            false
        ),
        "cargo"
    );
    assert_eq!(
        detect_install_channel_from_path(Path::new("/home/alice/.cargo/bin/blip"), false, false),
        "cargo"
    );
    assert_eq!(
        detect_install_channel_from_path(
            Path::new(r"C:\dev\blip\target\release\blip.exe"),
            true,
            false
        ),
        "source"
    );

    // npm, pnpm, pipx, uv, scoop, AUR
    assert_eq!(
        detect_install_channel_from_path(
            Path::new(
                r"C:\Users\alice\AppData\Roaming\npm\node_modules\@picogeeks\blip-speedtest-linux-x64\bin\blip"
            ),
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
    assert_eq!(
        upgrade_command_for_os("uv", false),
        "uv tool upgrade blip-speedtest"
    );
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
        continent: None,
        location: "Nuremberg, DE".to_string(),
        provider: ProviderKind::StaticHttp,
        trust: crate::servers::TrustTier::Custom,
        host: format!("127.0.0.1:{}", addr.port()),
        ping_url: format!("http://127.0.0.1:{}/100MB.bin", addr.port()),
        down_url: format!("http://127.0.0.1:{}/100MB.bin", addr.port()),
        up_url: format!("http://127.0.0.1:{}/up", addr.port()),
        capacity: None,
        token: None,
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
    use crate::servers::{
        builtin_servers, parse_librespeed_json, parse_signed_verified_registry, REGISTRY_PUBLIC_KEY,
    };

    // Only Cloudflare Anycast remains built into the binary as offline fallback
    let builtins = builtin_servers();
    assert_eq!(builtins.len(), 1);
    assert_eq!(builtins[0].id, "cloudflare");

    // Signed verified registry carries Hetzner Singapore (and zero ovh-rbx)
    let verified = parse_signed_verified_registry(
        include_str!("../docs/registry/servers.json"),
        include_str!("../docs/registry/servers.json.sig"),
        &REGISTRY_PUBLIC_KEY,
    )
    .expect("checked-in signed registry must verify cleanly");
    assert!(!verified.iter().any(|s| s.id == "ovh-rbx"));
    assert!(verified.iter().any(|s| s.id == "hetzner-sin"));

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
    assert_eq!(
        fb_notes.as_deref(),
        Some("### Added\n- API latest fallback")
    );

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
        url: Some(format!(
            "https://github.com/picogeeks/blip/releases/tag/v{VERSION}"
        )),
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
    use crate::servers::{
        custom_entries_to_specs, parse_signed_verified_registry, REGISTRY_PUBLIC_KEY,
    };

    let verified = parse_signed_verified_registry(
        include_str!("../docs/registry/servers.json"),
        include_str!("../docs/registry/servers.json.sig"),
        &REGISTRY_PUBLIC_KEY,
    )
    .expect("checked-in signed registry must verify cleanly");
    let hetzners: Vec<_> = verified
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
        assert_eq!(h.capacity.as_deref(), Some("10G"));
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
        token: None,
        capacity: Some("10G".to_string()),
    }]);
    assert_eq!(custom.len(), 1);
    assert!(!custom[0].id.is_empty());
    assert_eq!(custom[0].id, "mirror-example-org");
    assert_eq!(custom[0].capacity.as_deref(), Some("10G"));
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
        continent: None,
        location: "Nuremberg, DE".to_string(),
        provider: ProviderKind::StaticHttp,
        trust: crate::servers::TrustTier::Custom,
        host: format!("127.0.0.1:{}", addr.port()),
        ping_url: format!("http://127.0.0.1:{}/", addr.port()),
        down_url: format!("http://127.0.0.1:{}/1GB.bin", addr.port()),
        up_url: format!("http://127.0.0.1:{}/up", addr.port()),
        capacity: None,
        token: None,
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
        ip_v6: String::new(),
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
        note: String::new(),
        down_min_mbps: None,
        down_max_mbps: None,
        up_min_mbps: None,
        up_max_mbps: None,
        download_stream_count: None,
        upload_stream_count: None,
    };
    let csv = render_export(&[&row], ExportFormat::Csv, false);
    assert!(csv.contains("\"'=HYPERLINK(\"\"https://evil.example\"\")\""));
    assert!(csv.contains(",'+evil,\n"));
    assert!(csv.contains(",A+,"));
    assert!(csv.contains("\"FRA (Frankfurt, DE)\""));
    assert!(csv.contains("7,2026-12-23 12:00,12.3,1.5,0.0,icmp,100.50,50.25,,,,,50.0,25.0,"));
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
                    let _ = stream.set_nonblocking(false);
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
    assert_eq!(
        url_host("https://speed.example.com?a=1"),
        "speed.example.com"
    );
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
    assert_eq!(
        std::fs::read_to_string(&report).unwrap(),
        "id,ping\n1,12.3\n"
    );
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
    assert!(
        stray_tmps.is_empty(),
        "stray temp files left behind: {stray_tmps:?}"
    );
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
        extract_ifconfig_inet_ipv4("\tinet 100.90.1.2 --> 100.90.1.2 netmask 0xffffffff")
            .as_deref(),
        Some("100.90.1.2")
    );
    assert_eq!(
        extract_ifconfig_inet_ipv4("\tinet 169.254.44.55 netmask 0xffff0000").as_deref(),
        Some("169.254.44.55")
    );
    assert_eq!(
        extract_ifconfig_inet_ipv4("\tinet6 fe80::1%utun0 prefixlen 64"),
        None
    );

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
        format_speed_cell(1_202.5, SpeedUnit::Mbps, false, 13)
            .chars()
            .count(),
        13
    );
    assert_eq!(
        format_speed_cell(1_202.5, SpeedUnit::Mbps, true, 10)
            .chars()
            .count(),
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
    assert_eq!(
        format_speed_parts(0.85, SpeedUnit::Auto, false),
        ("850.0".into(), "Kbps")
    );
    assert_eq!(
        format_speed_parts(42.5, SpeedUnit::Auto, false),
        ("42.50".into(), "Mbps")
    );
    assert_eq!(
        format_speed_parts(1_202.5, SpeedUnit::Auto, false),
        ("1.20".into(), "Gbps")
    );
    assert_eq!(
        format_speed_parts(100_000.0, SpeedUnit::Auto, false),
        ("100.0".into(), "Gbps")
    );
    assert_eq!(
        format_speed_parts(1_250_000.0, SpeedUnit::Auto, false),
        ("1.25".into(), "Tbps")
    );
    assert_eq!(
        format_speed_parts(100_000.0, SpeedUnit::Auto, true),
        ("100.0".into(), "G")
    );
    assert_eq!(
        format_speed_cell(100_000.0, SpeedUnit::Auto, true, 10),
        "   100.0 G"
    );
    assert_eq!(
        format_speed_cell(100_000.0, SpeedUnit::Auto, false, 13),
        "   100.0 Gbps"
    );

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
        srv.set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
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
    assert!(
        (loss10 - 10.0).abs() < 1e-6,
        "expected 10% loss, got {loss10}"
    );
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
    std::fs::write(&cfg_path, r#"{"plan_down_mbps": 500, "plan_up_mbps": 250}"#).unwrap();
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
    let ok = evaluate_saturation(
        280.0,
        92.0,
        Some(300.0),
        Some(100.0),
        6.5,
        6.2,
        Some(1.02),
        Some(0.99),
    );
    assert!(ok.confident);
    assert!(ok.warnings.is_empty());
    assert_eq!(ok.down_pct_of_plan, Some(93.3));
    assert_eq!(ok.up_pct_of_plan, Some(92.0));

    // Under-saturated Wi-Fi (<75% of plan) -> not confident with explicit warning
    let low = evaluate_saturation(
        120.0,
        95.0,
        Some(300.0),
        Some(100.0),
        6.5,
        6.2,
        Some(1.01),
        Some(1.00),
    );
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
                        let _ = sock.set_nonblocking(false);
                        let _ = sock.set_read_timeout(Some(Duration::from_millis(1000)));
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
            continent: Some("EU".to_string()),
            location: "Slow, DE".to_string(),
            provider: ProviderKind::LibreSpeed,
            trust: crate::servers::TrustTier::Verified,
            host: format!("127.0.0.1:{}", slow_addr.port()),
            ping_url: format!("http://127.0.0.1:{}/empty", slow_addr.port()),
            down_url: format!("http://127.0.0.1:{}/garbage", slow_addr.port()),
            up_url: format!("http://127.0.0.1:{}/empty", slow_addr.port()),
            capacity: None,
            token: None,
        },
        ServerSpec {
            id: "mock-fast".to_string(),
            name: "Mock Fast".to_string(),
            country: "DE".to_string(),
            continent: Some("EU".to_string()),
            location: "Fast, DE".to_string(),
            provider: ProviderKind::LibreSpeed,
            trust: crate::servers::TrustTier::Verified,
            host: format!("127.0.0.1:{}", fast_addr.port()),
            ping_url: format!("http://127.0.0.1:{}/empty", fast_addr.port()),
            down_url: format!("http://127.0.0.1:{}/garbage", fast_addr.port()),
            up_url: format!("http://127.0.0.1:{}/empty", fast_addr.port()),
            capacity: None,
            token: None,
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
        "blip",
        "--cli",
        "--fastest",
        "--country",
        "DE",
        "--plan",
        "300/100",
    ])
    .unwrap();
    assert!(args.fastest);
    assert_eq!(args.country.as_deref(), Some("DE"));
    assert_eq!(args.plan.as_deref(), Some("300/100"));

    // --fastest conflicts with explicit --server
    assert!(
        CliArgs::try_parse_from(["blip", "--cli", "--fastest", "--server", "cloudflare"]).is_err()
    );
}

#[test]
fn test_tls_ca_cert_errors_and_config_precedence() {
    use crate::cli::CliArgs;
    use crate::config::{load_config, resolve_settings, CliOverrides};
    use crate::tls::{build_client_config, load_pem_certs};
    use clap::Parser;
    use std::path::PathBuf;

    let tmp = tempfile::TempDir::new().unwrap();

    // Missing CA file fails clearly
    let missing = tmp.path().join("does-not-exist.pem");
    assert!(load_pem_certs(&missing).is_err());
    assert!(build_client_config(Some(&missing), false).is_err());

    // Non-PEM file fails clearly
    let garbage = tmp.path().join("not-a-cert.pem");
    std::fs::write(&garbage, b"hello world, not pem").unwrap();
    let err = build_client_config(Some(&garbage), false).unwrap_err();
    assert!(
        err.contains("no valid PEM certificates"),
        "unexpected err: {err}"
    );

    // Default trust store loads bundled roots (+ OS roots when present)
    let (_cfg, summary) = build_client_config(None, true).unwrap();
    assert!(summary.bundled_roots >= 100);
    assert!(summary.describe().contains("bundled:"));

    // Config file ca_cert + CLI --ca-cert precedence
    let cfg_path = tmp.path().join("config.json");
    std::fs::write(&cfg_path, r#"{"ca_cert": "/etc/custom-ca.pem"}"#).unwrap();
    let (cfg, issues) = load_config(Some(&cfg_path));
    assert!(issues.is_empty(), "unexpected config issues: {issues:?}");
    assert_eq!(cfg.ca_cert.as_deref(), Some("/etc/custom-ca.pem"));

    let resolved_cli = resolve_settings(
        &CliOverrides {
            ca_cert: Some(PathBuf::from("/cli/override-ca.pem")),
            ..Default::default()
        },
        &cfg,
    );
    assert_eq!(
        resolved_cli.ca_cert,
        Some(PathBuf::from("/cli/override-ca.pem"))
    );

    let args =
        CliArgs::try_parse_from(["blip", "--doctor", "--offline", "--ca-cert", "/tmp/ca.pem"])
            .unwrap();
    assert_eq!(args.ca_cert, Some(PathBuf::from("/tmp/ca.pem")));
}

#[test]
fn test_tls_custom_ca_accepts_trusted_and_rejects_untrusted_and_bad_host() {
    use crate::tls::{agent_builder_with_tls, build_client_config};
    use rustls::ServerConfig;
    use rustls_pki_types::pem::PemObject;
    use rustls_pki_types::{CertificateDer, PrivateKeyDer};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::time::Duration;

    // Static ECDSA P-256 test fixtures (valid through 2095; test-only, never used in production).
    const CA_A_PEM: &str = "\
-----BEGIN CERTIFICATE-----\n\
MIIBeDCCAR6gAwIBAgIUOjKuFypjikWmi6MPu09qJ/sOgrkwCgYIKoZIzj0EAwIw\n\
GTEXMBUGA1UEAwwOYmxpcC10ZXN0LWNhLWEwIBcNMjYxMjI3MTEwNjAxWhgPMjA5\n\
NTA2MDgxMTA2MDFaMBkxFzAVBgNVBAMMDmJsaXAtdGVzdC1jYS1hMFkwEwYHKoZI\n\
zj0CAQYIKoZIzj0DAQcDQgAEtjFVXbzBEO2kqyy00CYa6r4V3T1AZEkp+IUCf4EN\n\
4aso1okDeWDPb9u87H7bDq6C7O+iG7/C7MpyTkftHXlNIqNCMEAwHQYDVR0OBBYE\n\
FLzV6vXsSiI3hKBvOO5DYjr3/gshMA8GA1UdEwEB/wQFMAMBAf8wDgYDVR0PAQH/\n\
BAQDAgEGMAoGCCqGSM49BAMCA0gAMEUCID1j8YwQrWoPvcV29qBfOuZnzXWh0fkg\n\
0uKzy/E7kUe1AiEAk98xsgI08ObYKGYKYet3ZJ+Whih2CrTmhxZtMfJMqY8=\n\
-----END CERTIFICATE-----\n";

    const SRV_OK_PEM: &str = "\
-----BEGIN CERTIFICATE-----\n\
MIIBfDCCASKgAwIBAgIUYKNA+UZyxLHclRB92k09R63ooxAwCgYIKoZIzj0EAwIw\n\
GTEXMBUGA1UEAwwOYmxpcC10ZXN0LWNhLWEwIBcNMjYxMjI3MTEwNjAxWhgPMjA5\n\
NTA2MDgxMTA2MDFaMBQxEjAQBgNVBAMMCWxvY2FsaG9zdDBZMBMGByqGSM49AgEG\n\
CCqGSM49AwEHA0IABPxBz9wH0m5DqMuxXqQB+5OBZPijsLprKgG4PP2PiEVTOZOj\n\
Qmd0RRVrRIAwDXzpuuf9TT7ErZD6WC9p56KxJkujSzBJMAkGA1UdEwQCMAAwCwYD\n\
VR0PBAQDAgeAMBMGA1UdJQQMMAoGCCsGAQUFBwMBMBoGA1UdEQQTMBGCCWxvY2Fs\n\
aG9zdIcEfwAAATAKBggqhkjOPQQDAgNIADBFAiEA78+9dfn8N3RvfZCu7mUWVQS3\n\
ysrGYBNSlUBZGn8wmH0CIERTqnv6sHC1mrPyZBSoXjOz37+i4zbJffTzgKqEUjwo\n\
-----END CERTIFICATE-----\n";

    const SRV_OK_KEY: &str = "\
-----BEGIN EC PRIVATE KEY-----\n\
MHcCAQEEIJWoeHohFXYR8HSFs5b5qMIl/dLx5bLwvE7nyr1kVFiMoAoGCCqGSM49\n\
AwEHoUQDQgAE/EHP3AfSbkOoy7FepAH7k4Fk+KOwumsqAbg8/Y+IRVM5k6NCZ3RF\n\
FWtEgDANfOm65/1NPsStkPpYL2nnorEmSw==\n\
-----END EC PRIVATE KEY-----\n";

    const SRV_BADHOST_PEM: &str = "\
-----BEGIN CERTIFICATE-----\n\
MIIBhzCCAS6gAwIBAgIUYKNA+UZyxLHclRB92k09R63ooxEwCgYIKoZIzj0EAwIw\n\
GTEXMBUGA1UEAwwOYmxpcC10ZXN0LWNhLWEwIBcNMjYxMjI3MTEwNjAxWhgPMjA5\n\
NTA2MDgxMTA2MDFaMB0xGzAZBgNVBAMMEndyb25nLWhvc3QuZXhhbXBsZTBZMBMG\n\
ByqGSM49AgEGCCqGSM49AwEHA0IABHahYBZweBnuzRVVd1FldBndH91wdnBqRWmV\n\
uw34fs4wLaiYXBE1/C3HY/4wc8Tcu/mTFlIhJaligDwP5Vd1SLCjTjBMMAkGA1Ud\n\
EwQCMAAwCwYDVR0PBAQDAgeAMBMGA1UdJQQMMAoGCCsGAQUFBwMBMB0GA1UdEQQW\n\
MBSCEndyb25nLWhvc3QuZXhhbXBsZTAKBggqhkjOPQQDAgNHADBEAiAAucnJo61e\n\
YlBqXnFXw7qdnQDTUxgs+l2DgSgSc0YnQQIgRTVOw0t2p/Kph4tC+6gnu5Qg8wLH\n\
/gSsTrOoY94672Q=\n\
-----END CERTIFICATE-----\n";

    const SRV_BADHOST_KEY: &str = "\
-----BEGIN EC PRIVATE KEY-----\n\
MHcCAQEEIMSLXtX1ickdrIv6Xx6T6puvFsejD5vo68vczREt17Q2oAoGCCqGSM49\n\
AwEHoUQDQgAEdqFgFnB4Ge7NFVV3UWV0Gd0f3XB2cGpFaZW7Dfh+zjAtqJhcETX8\n\
Lcdj/jBzxNy7+ZMWUiElqWKAPA/lV3VIsA==\n\
-----END EC PRIVATE KEY-----\n";

    const SRV_UNTRUSTED_PEM: &str = "\
-----BEGIN CERTIFICATE-----\n\
MIIBfDCCASKgAwIBAgIUQr3fNPFHcT2KSeuXFKFFoSoF/MkwCgYIKoZIzj0EAwIw\n\
GTEXMBUGA1UEAwwOYmxpcC10ZXN0LWNhLWIwIBcNMjYxMjI3MTEwNjAxWhgPMjA5\n\
NTA2MDgxMTA2MDFaMBQxEjAQBgNVBAMMCWxvY2FsaG9zdDBZMBMGByqGSM49AgEG\n\
CCqGSM49AwEHA0IABA/5su/Qdo5EazqpOqWPzp6NABPz878AG96Heg0sm0DH6ewF\n\
lJjODZ0/y3wqnD8qm+RQEHOgAsSHmJBIvt8EnxSjSzBJMAkGA1UdEwQCMAAwCwYD\n\
VR0PBAQDAgeAMBMGA1UdJQQMMAoGCCsGAQUFBwMBMBoGA1UdEQQTMBGCCWxvY2Fs\n\
aG9zdIcEfwAAATAKBggqhkjOPQQDAgNIADBFAiEAjMutZCnCwSkqkIaEu3v5/uGA\n\
Uf8CCGnhp3HMAnWliHYCICdJivOUSBnz17VOL4BJXxT5lT1y4bZmTRkVUm5Beqt4\n\
-----END CERTIFICATE-----\n";

    const SRV_UNTRUSTED_KEY: &str = "\
-----BEGIN EC PRIVATE KEY-----\n\
MHcCAQEEILUaB2E+wAjycou7V12eb+3K0byUBT7kCO0P3FK7pkbGoAoGCCqGSM49\n\
AwEHoUQDQgAED/my79B2jkRrOqk6pY/Ono0AE/PzvwAb3od6DSybQMfp7AWUmM4N\n\
nT/LfCqcPyqb5FAQc6ACxIeYkEi+3wSfFA==\n\
-----END EC PRIVATE KEY-----\n";

    fn spawn_once_tls(cert_pem: &str, key_pem: &str) -> (u16, std::thread::JoinHandle<()>) {
        let certs: Vec<CertificateDer<'static>> =
            CertificateDer::pem_slice_iter(cert_pem.as_bytes())
                .map(|r| r.unwrap())
                .collect();
        let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes()).unwrap();
        let server_cfg = Arc::new(
            ServerConfig::builder_with_provider(crate::tls::ring_provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(certs, key)
                .unwrap(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            if let Ok((mut tcp, _)) = listener.accept() {
                let _ = tcp.set_read_timeout(Some(Duration::from_secs(3)));
                let _ = tcp.set_write_timeout(Some(Duration::from_secs(3)));
                if let Ok(mut conn) = rustls::ServerConnection::new(server_cfg) {
                    let mut tls = rustls::Stream::new(&mut conn, &mut tcp);
                    let mut buf = [0u8; 1024];
                    if tls.read(&mut buf).is_ok() {
                        let _ = tls.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        );
                        let _ = tls.flush();
                    }
                }
            }
        });
        (port, handle)
    }

    let tmp = tempfile::TempDir::new().unwrap();
    let ca_a_path = tmp.path().join("ca_a.pem");
    std::fs::write(&ca_a_path, CA_A_PEM).unwrap();

    let (trusted_cfg, summary) = build_client_config(Some(&ca_a_path), false).unwrap();
    assert_eq!(summary.custom_certs, 1);
    assert!(summary.describe().contains("custom: 1"));

    // 1. Valid server cert signed by CA_A with matching IP SAN succeeds
    let (p_ok, h_ok) = spawn_once_tls(SRV_OK_PEM, SRV_OK_KEY);
    let agent_ok = agent_builder_with_tls(trusted_cfg.clone())
        .timeout(Duration::from_secs(3))
        .build();
    let resp = agent_ok
        .get(&format!("https://127.0.0.1:{p_ok}/"))
        .call()
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.into_string().unwrap(), "ok");
    let _ = h_ok.join();

    // 2. Hostname/IP mismatch signed by the SAME trusted CA_A is strictly rejected
    let (p_badhost, h_badhost) = spawn_once_tls(SRV_BADHOST_PEM, SRV_BADHOST_KEY);
    let err_host = agent_ok
        .get(&format!("https://127.0.0.1:{p_badhost}/"))
        .call()
        .unwrap_err();
    assert!(
        matches!(err_host, ureq::Error::Transport(_)),
        "expected TLS transport error on bad host, got {err_host:?}"
    );
    let _ = h_badhost.join();

    // 3. Server cert signed by an untrusted CA_B is strictly rejected
    let (p_untrusted, h_untrusted) = spawn_once_tls(SRV_UNTRUSTED_PEM, SRV_UNTRUSTED_KEY);
    let err_ca = agent_ok
        .get(&format!("https://127.0.0.1:{p_untrusted}/"))
        .call()
        .unwrap_err();
    assert!(
        matches!(err_ca, ureq::Error::Transport(_)),
        "expected TLS transport error on untrusted CA, got {err_ca:?}"
    );
    let _ = h_untrusted.join();

    // 4. Default client without CA_A strictly rejects private CA_A server cert
    let (default_cfg, _) = build_client_config(None, false).unwrap();
    let agent_def = agent_builder_with_tls(default_cfg)
        .timeout(Duration::from_secs(3))
        .build();
    let (p_def, h_def) = spawn_once_tls(SRV_OK_PEM, SRV_OK_KEY);
    let err_def = agent_def
        .get(&format!("https://127.0.0.1:{p_def}/"))
        .call()
        .unwrap_err();
    assert!(
        matches!(err_def, ureq::Error::Transport(_)),
        "expected default client to reject private CA, got {err_def:?}"
    );
    let _ = h_def.join();
}

#[test]
fn test_static_file_url_detection_and_download_only_default() {
    use crate::servers::{
        is_static_file_url, resolve_server_with_options, ProviderKind, ServerKindHint,
        ServerResolveOptions, TrustTier,
    };

    for url in [
        "https://files.pythonhosted.org/packages/foo-1.0-py3-none-any.whl",
        "https://releases.example.com/archive.tar.gz?dl=1",
        "https://mirror.example.org/ubuntu.iso",
        "https://cdn.example.net/installer.dmg#hash",
        "https://nas.local/100MB.bin",
    ] {
        assert!(is_static_file_url(url), "expected static file URL: {url}");
        let srv =
            resolve_server_with_options(Some(url), None, &[], &ServerResolveOptions::default())
                .unwrap();
        assert_eq!(srv.provider, ProviderKind::StaticHttp);
        assert_eq!(srv.trust, TrustTier::Custom);
        assert!(
            srv.is_download_only(),
            "static URL without --up-url must default to download-only (no postman-echo)"
        );
        assert!(srv.up_url.is_empty());
        assert!(srv.cross_host_upload_host().is_none());
    }

    assert!(!is_static_file_url("https://speed.example.org/"));
    assert!(!is_static_file_url(
        "https://speed.example.org/backend/garbage.php"
    ));

    // Explicit --up-url disables download-only on static HTTP URL
    let with_up = resolve_server_with_options(
        Some("https://mirror.example.org/test.whl"),
        None,
        &[],
        &ServerResolveOptions {
            kind: ServerKindHint::Auto,
            up_url: Some("https://upload.example.org/sink".to_string()),
            ping_url: Some("https://mirror.example.org/ping".to_string()),
            token: Some("secret-123".to_string()),
            allow_network_probe: false,
        },
    )
    .unwrap();
    assert!(!with_up.is_download_only());
    assert_eq!(with_up.up_url, "https://upload.example.org/sink");
    assert_eq!(with_up.ping_url, "https://mirror.example.org/ping");
    assert_eq!(with_up.token.as_deref(), Some("secret-123"));

    // Explicit --server-kind blip builds /__ping, /__down, /__up
    let blip_srv = resolve_server_with_options(
        Some("http://10.0.0.5:8080/"),
        None,
        &[],
        &ServerResolveOptions {
            kind: ServerKindHint::Blip,
            ..ServerResolveOptions::default()
        },
    )
    .unwrap();
    assert_eq!(blip_srv.provider, ProviderKind::Blip);
    assert_eq!(blip_srv.ping_url, "http://10.0.0.5:8080/__ping");
    assert_eq!(blip_srv.down_url, "http://10.0.0.5:8080/__down");
    assert_eq!(blip_srv.up_url, "http://10.0.0.5:8080/__up");
}

#[test]
fn test_detect_url_provider_mock_http_offline() {
    use crate::servers::{detect_url_provider, ProviderKind};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    fn spawn_responder(
        handler: impl Fn(&str) -> &'static [u8] + Send + Sync + 'static,
    ) -> (u16, Arc<AtomicBool>, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let handler = Arc::new(handler);
        let handle = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let h = handler.clone();
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 2048];
                        if let Ok(n) = stream.read(&mut buf) {
                            let req = String::from_utf8_lossy(&buf[..n]);
                            let first = req.lines().next().unwrap_or("");
                            let _ = stream.write_all(h(first));
                            let _ = stream.flush();
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        (port, stop, handle)
    }

    // 1. Native blip --serve responds on /__blip
    let (p_blip, s_blip, h_blip) = spawn_responder(|req| {
        if req.starts_with("GET /__blip") {
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 37\r\nConnection: close\r\n\r\n{\"service\":\"blip\",\"version\":\"0.12.0\"}"
        } else {
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        }
    });
    let kind_blip = detect_url_provider(
        &format!("http://127.0.0.1:{p_blip}"),
        None,
        Duration::from_secs(2),
    );
    s_blip.store(true, Ordering::Relaxed);
    let _ = h_blip.join();
    assert_eq!(kind_blip, ProviderKind::Blip);

    // 2. LibreSpeed responds 200 empty on /empty.php
    let (p_ls, s_ls, h_ls) = spawn_responder(|req| {
        if req.starts_with("GET /empty.php") {
            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        } else {
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        }
    });
    let kind_ls = detect_url_provider(
        &format!("http://127.0.0.1:{p_ls}"),
        None,
        Duration::from_secs(2),
    );
    s_ls.store(true, Ordering::Relaxed);
    let _ = h_ls.join();
    assert_eq!(kind_ls, ProviderKind::LibreSpeed);

    // 3. Static binary endpoint with no extension responds 206 Partial Content
    let (p_http, s_http, h_http) = spawn_responder(|req| {
        if req.starts_with("GET /download/blob") {
            b"HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\nContent-Length: 1\r\nConnection: close\r\n\r\nX"
        } else {
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        }
    });
    let kind_http = detect_url_provider(
        &format!("http://127.0.0.1:{p_http}/download/blob"),
        None,
        Duration::from_secs(2),
    );
    s_http.store(true, Ordering::Relaxed);
    let _ = h_http.join();
    assert_eq!(kind_http, ProviderKind::StaticHttp);
}

#[test]
fn test_download_only_engine_run_skips_upload_offline() {
    use crate::cli::{format_csv_result_ext, format_simple_result_ext, ProfileFields};
    use crate::engine::{SpeedTestRunner, TestOptions};
    use crate::servers::{ProviderKind, ServerSpec, TrustTier};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = stop.clone();
    let post_hits = Arc::new(AtomicUsize::new(0));
    let post_bg = post_hits.clone();
    let token_seen = Arc::new(AtomicBool::new(false));
    let token_bg = token_seen.clone();

    let handle = std::thread::spawn(move || {
        let payload = vec![0x5Au8; 256 * 1024];
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let posts = post_bg.clone();
                    let tok = token_bg.clone();
                    let data = payload.clone();
                    std::thread::spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 4096];
                        if let Ok(n) = stream.read(&mut buf) {
                            let req = String::from_utf8_lossy(&buf[..n]);
                            if req.contains("X-Blip-Token: test-secret")
                                && req.contains("Authorization: Bearer test-secret")
                            {
                                tok.store(true, Ordering::Relaxed);
                            }
                            if req.starts_with("POST ") {
                                posts.fetch_add(1, Ordering::Relaxed);
                            }
                            if req.contains("Range: bytes=0-0") {
                                let _ = stream.write_all(
                                    b"HTTP/1.1 206 Partial Content\r\nContent-Length: 1\r\nConnection: close\r\n\r\nZ",
                                );
                            } else {
                                let hdr = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    data.len()
                                );
                                let _ = stream.write_all(hdr.as_bytes());
                                let _ = stream.write_all(&data);
                            }
                            let _ = stream.flush();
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

    let server = ServerSpec {
        id: "mock-dl-only".to_string(),
        name: "Mock Wheel".to_string(),
        country: "CUSTOM".to_string(),
        continent: None,
        location: "127.0.0.1".to_string(),
        provider: ProviderKind::StaticHttp,
        trust: TrustTier::Custom,
        host: format!("127.0.0.1:{port}"),
        ping_url: format!("http://127.0.0.1:{port}/pkg.whl"),
        down_url: format!("http://127.0.0.1:{port}/pkg.whl"),
        up_url: String::new(),
        capacity: None,
        token: Some("test-secret".to_string()),
    };
    assert!(server.is_download_only());

    let runner = SpeedTestRunner::new();
    let opts = TestOptions {
        duration_secs: 2,
        streams: Some(2),
        max_down_bytes: 2_000_000,
        max_up_bytes: 2_000_000,
        explicit_max_bytes: true,
        download_only: false, // server.is_download_only() alone triggers download-only
        ..TestOptions::default()
    };
    let res = runner.run_test_with_options(&server, opts).unwrap();
    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();

    assert!(res.download_only);
    assert!(res.down_mbps > 0.0);
    assert_eq!(res.up_mbps, 0.0);
    assert_eq!(res.actual_up_mb, 0.0);
    assert!(res.upload_skipped_reason.is_some());
    assert_eq!(post_hits.load(Ordering::Relaxed), 0);
    assert!(
        token_seen.load(Ordering::Relaxed),
        "expected Bearer & X-Blip-Token auth headers on custom server requests"
    );

    let simple = format_simple_result_ext(res.ping_ms, res.down_mbps, res.up_mbps, true);
    assert!(simple.contains("Upload: skipped (download-only)"));

    let profile = ProfileFields {
        isp: "Local".into(),
        location: "Lab".into(),
        ip: "127.0.0.1".into(),
        ipv4: Some("127.0.0.1".into()),
        ipv6: None,
        lan_ip: "127.0.0.1".into(),
        iface: "lo0".into(),
        vpn: String::new(),
        edge: "CUSTOM".into(),
        server: server.host.clone(),
        protocol: "HTTP/1.1".into(),
    };
    let csv = format_csv_result_ext(
        "2026-12-27 10:00",
        1.2,
        500.0,
        0.0,
        2.0,
        0.0,
        &profile,
        true,
        None,
        (Some(480.0), Some(520.0), None, None),
        (Some(4), Some(2)),
    );
    let hdr_cols: Vec<&str> = csv.lines().next().unwrap().split(',').collect();
    let data_row = csv.lines().nth(1).unwrap();
    let cols: Vec<&str> = data_row.split(',').collect();
    assert_eq!(
        cols[3], "",
        "upload_mbps CSV cell should be blank when skipped"
    );
    assert_eq!(cols[5], "", "up_mb CSV cell should be blank when skipped");
    let d_strm_idx = hdr_cols
        .iter()
        .position(|&c| c == "download_stream_count")
        .unwrap();
    let u_strm_idx = hdr_cols
        .iter()
        .position(|&c| c == "upload_stream_count")
        .unwrap();
    assert_eq!(cols[d_strm_idx], "4");
    assert_eq!(
        cols[u_strm_idx], "",
        "upload_stream_count CSV cell should be blank when download-only"
    );
}

#[test]
fn test_atomic_custom_servers_config_preservation_and_token_redaction() {
    use crate::config::{
        load_config, remove_custom_server, upsert_custom_server, CustomServerEntry,
    };
    use crate::servers::custom_entries_to_specs;

    let tmp = TempDir::new().unwrap();
    let cfg_path = tmp.path().join("config.json");
    std::fs::write(
        &cfg_path,
        r#"{
  "theme": "nord",
  "privacy": true,
  "duration": 10,
  "ca_cert": "/tmp/corp-ca.pem"
}"#,
    )
    .unwrap();

    let entry1 = CustomServerEntry {
        id: Some("home-nas".to_string()),
        name: "Home NAS".to_string(),
        country: "US".to_string(),
        location: Some("LAN".to_string()),
        kind: Some("blip".to_string()),
        url: Some("http://192.168.1.50:8080".to_string()),
        ping_url: None,
        down_url: None,
        up_url: None,
        token: Some("super-secret-token".to_string()),
        capacity: Some("10G".to_string()),
    };
    let (_, list1) = upsert_custom_server(Some(&cfg_path), entry1).unwrap();
    assert_eq!(list1.len(), 1);

    // Update existing entry by same ID and verify non-server keys remain intact
    let entry1_updated = CustomServerEntry {
        id: Some("home-nas".to_string()),
        name: "Home NAS 10G".to_string(),
        country: "US".to_string(),
        location: Some("LAN".to_string()),
        kind: Some("blip".to_string()),
        url: Some("http://192.168.1.50:9090".to_string()),
        ping_url: None,
        down_url: None,
        up_url: None,
        token: Some("rotated-token".to_string()),
        capacity: Some("10G".to_string()),
    };
    let (_, list2) = upsert_custom_server(Some(&cfg_path), entry1_updated).unwrap();
    assert_eq!(list2.len(), 1);

    let (loaded, issues) = load_config(Some(&cfg_path));
    assert!(issues.is_empty(), "unexpected config issues: {issues:?}");
    assert_eq!(loaded.theme.as_deref(), Some("nord"));
    assert_eq!(loaded.privacy, Some(true));
    assert_eq!(loaded.duration, Some(10));
    assert_eq!(loaded.ca_cert.as_deref(), Some("/tmp/corp-ca.pem"));
    assert_eq!(loaded.servers.len(), 1);
    assert_eq!(loaded.servers[0].name, "Home NAS 10G");
    assert_eq!(loaded.servers[0].token.as_deref(), Some("rotated-token"));

    // ServerSpec JSON serialization must never leak token secrets
    let specs = custom_entries_to_specs(&loaded.servers);
    assert_eq!(specs[0].token.as_deref(), Some("rotated-token"));
    let serialized = serde_json::to_string(&specs[0]).unwrap();
    assert!(
        !serialized.contains("rotated-token"),
        "ServerSpec JSON must never serialize auth tokens"
    );

    // Removing the server keeps all other config keys intact
    let (_, after_rm, removed) = remove_custom_server(Some(&cfg_path), "home-nas").unwrap();
    assert!(removed);
    assert!(after_rm.is_empty());
    let (loaded_after, _) = load_config(Some(&cfg_path));
    assert_eq!(loaded_after.theme.as_deref(), Some("nord"));
    assert_eq!(loaded_after.privacy, Some(true));
    assert!(loaded_after.servers.is_empty());
}

#[test]
fn test_pinned_servers_trusted_filter_and_fastest_trust_scope() {
    use crate::servers::{
        filter_and_sort_servers, parse_pinned_servers, pick_fastest_server_unchecked_for_test,
        serialize_pinned_servers, FastestOptions, ProviderKind, ServerSpec, TrustTier,
    };
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    let pins = parse_pinned_servers(Some(" Hetzner-NBG1, ls-42 , hetzner-nbg1 ,, "));
    assert_eq!(pins, vec!["hetzner-nbg1", "ls-42"]);
    assert_eq!(serialize_pinned_servers(&pins), "hetzner-nbg1,ls-42");

    let mk = |id: &str, trust: TrustTier, port: u16| ServerSpec {
        id: id.to_string(),
        name: id.to_string(),
        country: "DE".to_string(),
        continent: Some("EU".to_string()),
        location: "DE".to_string(),
        provider: ProviderKind::LibreSpeed,
        trust,
        host: format!("127.0.0.1:{port}"),
        ping_url: format!("http://127.0.0.1:{port}/empty"),
        down_url: format!("http://127.0.0.1:{port}/garbage"),
        up_url: format!("http://127.0.0.1:{port}/empty"),
        capacity: None,
        token: None,
    };

    let catalog_sort = vec![
        mk("ver-a", TrustTier::Verified, 1),
        mk("comm-b", TrustTier::Community, 2),
        mk("cust-c", TrustTier::Custom, 3),
    ];
    let sorted = filter_and_sort_servers(&catalog_sort, "", &["comm-b".to_string()], false);
    let ids: Vec<&str> = sorted.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["comm-b", "cust-c", "ver-a"]);

    let trusted_only = filter_and_sort_servers(&catalog_sort, "", &[], true);
    let trusted_ids: Vec<&str> = trusted_only.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(trusted_ids, vec!["cust-c", "ver-a"]);

    // Verify --fastest defaults strictly to verified even if a community server has lower RTT
    let spawn_delay = |delay_ms: u64| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let handle = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut s, _)) => {
                        std::thread::spawn(move || {
                            let _ = s.set_nonblocking(false);
                            let mut buf = [0u8; 512];
                            let _ = s.set_read_timeout(Some(Duration::from_secs(1)));
                            while let Ok(n) = s.read(&mut buf) {
                                if n == 0 {
                                    break;
                                }
                                if delay_ms > 0 {
                                    std::thread::sleep(Duration::from_millis(delay_ms));
                                }
                                if s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                                    .is_err()
                                {
                                    break;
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
        (port, stop, handle)
    };

    let (p_ver, s_ver, h_ver) = spawn_delay(60);
    let (p_comm, s_comm, h_comm) = spawn_delay(2);
    let live_cat = vec![
        mk("ver-de", TrustTier::Verified, p_ver),
        mk("comm-de", TrustTier::Community, p_comm),
    ];

    let (default_win, _) =
        pick_fastest_server_unchecked_for_test(&live_cat, Some("DE"), &FastestOptions::default());
    assert_eq!(default_win.id, "ver-de");

    let (opt_in_win, _) = pick_fastest_server_unchecked_for_test(
        &live_cat,
        Some("DE"),
        &FastestOptions {
            include_community: true,
            include_custom: false,
            pinned_ids: Vec::new(),
            user_country: None,
        },
    );
    assert_eq!(opt_in_win.id, "comm-de");

    s_ver.store(true, Ordering::Relaxed);
    s_comm.store(true, Ordering::Relaxed);
    let _ = h_ver.join();
    let _ = h_comm.join();
}

#[test]
fn test_cli_v0120_server_management_flags_parse() {
    use crate::cli::{CliArgs, ServerKindArg};
    use clap::Parser;

    let add_args = CliArgs::try_parse_from([
        "blip",
        "--server-add",
        "--name",
        "Home NAS",
        "--url",
        "http://192.168.1.50:8080",
        "--id",
        "home-nas",
        "--country",
        "US",
        "--server-kind",
        "blip",
        "--server-token",
        "tok123",
        "--json",
    ])
    .unwrap();
    assert!(add_args.server_add);
    assert_eq!(add_args.server_name.as_deref(), Some("Home NAS"));
    assert_eq!(
        add_args.server_url.as_deref(),
        Some("http://192.168.1.50:8080")
    );
    assert_eq!(add_args.server_id.as_deref(), Some("home-nas"));
    assert_eq!(add_args.server_kind, ServerKindArg::Blip);
    assert_eq!(add_args.server_token.as_deref(), Some("tok123"));

    let list_args = CliArgs::try_parse_from([
        "blip",
        "--list-servers",
        "--trusted-only",
        "--ping",
        "--sort",
        "rtt",
        "--json",
    ])
    .unwrap();
    assert!(list_args.list_servers);
    assert!(list_args.trusted_only);
    assert!(list_args.ping_servers);
    assert_eq!(list_args.server_sort, crate::cli::ServerSortArg::Rtt);

    let dl_args = CliArgs::try_parse_from([
        "blip",
        "--cli",
        "--server",
        "https://mirror.example.org/file.whl",
        "--server-kind",
        "http",
        "--download-only",
    ])
    .unwrap();
    assert!(dl_args.download_only);
    assert_eq!(dl_args.server_kind, ServerKindArg::Http);

    let fastest_args = CliArgs::try_parse_from([
        "blip",
        "--cli",
        "--fastest",
        "--include-community",
        "--include-custom",
    ])
    .unwrap();
    assert!(fastest_args.fastest);
    assert!(fastest_args.include_community);
    assert!(fastest_args.include_custom);

    let pin_args = CliArgs::try_parse_from(["blip", "--server-pin", "hetzner-nbg1"]).unwrap();
    assert_eq!(pin_args.server_pin.as_deref(), Some("hetzner-nbg1"));
}

#[test]
fn test_verified_registry_ed25519_valid_and_tampered_rejection() {
    use crate::servers::{
        load_server_catalog, parse_signed_verified_registry, verify_registry_signature,
        REGISTRY_PUBLIC_KEY,
    };

    let payload = include_str!("../docs/registry/servers.json");
    let sig = include_str!("../docs/registry/servers.json.sig");

    // 1. Valid Ed25519 signature over checked-in baseline succeeds
    assert!(verify_registry_signature(
        payload.as_bytes(),
        sig,
        &REGISTRY_PUBLIC_KEY
    ));
    let verified = parse_signed_verified_registry(payload, sig, &REGISTRY_PUBLIC_KEY)
        .expect("checked-in signed registry must parse and verify");
    assert!(verified.len() >= 30);
    assert!(verified
        .iter()
        .any(|s| s.id == "cloudflare" && s.link_label() == "Anycast"));
    assert!(verified
        .iter()
        .any(|s| s.id == "init7-zrh" && s.link_label() == "25G"));
    assert!(verified
        .iter()
        .any(|s| s.id == "vultr-bom" && s.country == "IN" && s.link_label() == "10G"));

    // 2. Flipping 1 byte of payload strictly rejects the signature
    let tampered_payload = payload.replacen("Hetzner Nuremberg", "Hetzner Nuremburg", 1);
    assert_ne!(payload, tampered_payload);
    assert!(parse_signed_verified_registry(&tampered_payload, sig, &REGISTRY_PUBLIC_KEY).is_none());

    // 3. Corrupting the signature or using a wrong key strictly rejects
    let mut bad_sig = sig.trim().to_string();
    let replacement = if bad_sig.starts_with('A') { 'B' } else { 'A' };
    bad_sig.replace_range(0..1, &replacement.to_string());
    assert!(parse_signed_verified_registry(payload, &bad_sig, &REGISTRY_PUBLIC_KEY).is_none());

    let mut wrong_key = REGISTRY_PUBLIC_KEY;
    wrong_key[0] ^= 0xff;
    assert!(parse_signed_verified_registry(payload, sig, &wrong_key).is_none());

    // 4. Local cache tampering is detected and falls back safely to Cloudflare-only built-in
    let dir = TempDir::new().unwrap();
    let cache = dir.path().join("servers.json");
    let v_cache = dir.path().join("verified_servers.json");
    let v_sig = dir.path().join("verified_servers.json.sig");
    std::fs::write(&v_cache, payload).unwrap();
    std::fs::write(&v_sig, sig).unwrap();
    let ok_cat = load_server_catalog(&cache, false);
    assert!(ok_cat.len() >= 30);

    std::fs::write(&v_cache, &tampered_payload).unwrap();
    let fallback_cat = load_server_catalog(&cache, false);
    assert_eq!(fallback_cat.len(), 1);
    assert_eq!(fallback_cat[0].id, "cloudflare");
}

#[test]
fn test_anti_ssrf_ip_and_remote_server_guard() {
    use crate::engine::{SpeedTestRunner, TestOptions};
    use crate::servers::{
        validate_public_ip_addrs, validate_remote_server_ssrf, ProviderKind, ServerSpec, TrustTier,
    };
    use std::net::IpAddr;
    use std::str::FromStr;

    // Non-public IPv4 and IPv6 ranges must all be rejected
    for blocked in [
        "127.0.0.1",
        "10.0.0.1",
        "172.16.0.1",
        "192.168.1.10",
        "100.64.0.1",
        "169.254.169.254",
        "0.0.0.0",
        "224.0.0.1",
        "::1",
        "fe80::1",
        "fc00::1",
        "fd12:3456:789a::1",
        "::ffff:127.0.0.1",
        "::ffff:169.254.169.254",
    ] {
        let ip = IpAddr::from_str(blocked).unwrap();
        assert!(
            validate_public_ip_addrs(&[ip]).is_err(),
            "expected SSRF guard to block {blocked}"
        );
    }
    for allowed in ["1.1.1.1", "8.8.8.8", "2606:4700:4700::1111"] {
        let ip = IpAddr::from_str(allowed).unwrap();
        assert!(
            validate_public_ip_addrs(&[ip]).is_ok(),
            "expected public IP {allowed} to pass"
        );
    }

    let mk_srv = |trust: TrustTier, url: &str| ServerSpec {
        id: "test".to_string(),
        name: "Test".to_string(),
        country: "US".to_string(),
        continent: None,
        location: "Test".to_string(),
        provider: ProviderKind::StaticHttp,
        trust,
        host: "test".to_string(),
        ping_url: url.to_string(),
        down_url: url.to_string(),
        up_url: String::new(),
        capacity: None,
        token: None,
    };

    // Remote community/verified servers targeting localhost, metadata, HTTP, or weird ports are blocked
    for bad_url in [
        "http://127.0.0.1:8080/100MB.bin",
        "https://127.0.0.1/100MB.bin",
        "https://169.254.169.254/latest/meta-data/",
        "https://localhost/100MB.bin",
        "https://redis.internal/100MB.bin",
        "https://1.1.1.1:6379/100MB.bin",
    ] {
        assert!(
            validate_remote_server_ssrf(&mk_srv(TrustTier::Community, bad_url)).is_err(),
            "expected community SSRF block for {bad_url}"
        );
        assert!(
            validate_remote_server_ssrf(&mk_srv(TrustTier::Verified, bad_url)).is_err(),
            "expected verified SSRF block for {bad_url}"
        );
    }

    // Engine enforces Anti-SSRF before opening any connection on remote tiers
    let runner = SpeedTestRunner::new();
    let err = runner
        .run_test_with_options(
            &mk_srv(TrustTier::Community, "http://127.0.0.1:1/test"),
            TestOptions::default(),
        )
        .unwrap_err();
    assert!(
        err.to_string().contains("https://") || err.to_string().contains("SSRF"),
        "expected SSRF error, got: {err}"
    );

    // Custom LAN/localhost servers remain allowed
    assert!(validate_remote_server_ssrf(&mk_srv(
        TrustTier::Custom,
        "http://192.168.1.50:8080/__down"
    ))
    .is_ok());
    assert!(validate_remote_server_ssrf(&mk_srv(
        TrustTier::Custom,
        "http://127.0.0.1:8080/__down"
    ))
    .is_ok());
}

#[test]
fn test_geo_aware_fastest_candidate_shortlist() {
    use crate::servers::{
        parse_signed_verified_registry, select_fastest_candidates, FastestOptions, ProviderKind,
        ServerSpec, TrustTier, REGISTRY_PUBLIC_KEY,
    };

    let mut catalog = parse_signed_verified_registry(
        include_str!("../docs/registry/servers.json"),
        include_str!("../docs/registry/servers.json.sig"),
        &REGISTRY_PUBLIC_KEY,
    )
    .unwrap();
    // Append a Community node in IN to verify default excludes Community
    catalog.push(ServerSpec {
        id: "ls-community-in".to_string(),
        name: "Community IN".to_string(),
        country: "IN".to_string(),
        continent: Some("AS".to_string()),
        location: "India".to_string(),
        provider: ProviderKind::LibreSpeed,
        trust: TrustTier::Community,
        host: "community.example.in".to_string(),
        ping_url: "https://community.example.in/empty.php".to_string(),
        down_url: "https://community.example.in/garbage.php".to_string(),
        up_url: "https://community.example.in/empty.php".to_string(),
        capacity: None,
        token: None,
    });

    // User in India: Cloudflare -> 3 IN nodes -> AS continent nodes, zero community nodes
    let in_shortlist = select_fastest_candidates(
        &catalog,
        None,
        &FastestOptions {
            include_community: false,
            include_custom: false,
            pinned_ids: Vec::new(),
            user_country: Some("IN".to_string()),
        },
    );
    assert_eq!(in_shortlist.len(), 12);
    assert_eq!(in_shortlist[0].id, "cloudflare");
    let top4: Vec<&str> = in_shortlist[1..4].iter().map(|s| s.id.as_str()).collect();
    assert!(top4.contains(&"vultr-bom"));
    assert!(top4.contains(&"vultr-blr"));
    assert!(top4.contains(&"vultr-del"));
    assert!(in_shortlist.iter().all(|s| s.trust == TrustTier::Verified));
    assert!(in_shortlist.iter().any(|s| s.id == "hetzner-sin"));

    // User in DE with a pinned AU node: Cloudflare -> pinned AU -> DE nodes -> EU nodes
    let de_shortlist = select_fastest_candidates(
        &catalog,
        None,
        &FastestOptions {
            include_community: false,
            include_custom: false,
            pinned_ids: vec!["vultr-syd".to_string()],
            user_country: Some("DE".to_string()),
        },
    );
    assert_eq!(de_shortlist[0].id, "cloudflare");
    assert_eq!(de_shortlist[1].id, "vultr-syd");
    assert_eq!(de_shortlist[2].country, "DE");

    // Explicit --country AU scopes strictly to AU verified servers
    let au_shortlist = select_fastest_candidates(&catalog, Some("AU"), &FastestOptions::default());
    assert_eq!(au_shortlist.len(), 2);
    assert!(au_shortlist.iter().all(|s| s.country == "AU"));
}

#[test]
fn test_blip_serve_end_to_end_client_and_autodetect() {
    use crate::engine::{SpeedTestRunner, TestOptions};
    use crate::serve::{BlipServer, ServeConfig};
    use crate::servers::{
        resolve_server_with_options, ProviderKind, ServerKindHint, ServerResolveOptions,
    };

    let cfg = ServeConfig {
        bind: "127.0.0.1:0".to_string(),
        token: None,
        max_connections: 32,
        max_request_mb: 500,
        ..ServeConfig::default()
    };
    let mut server = BlipServer::start(cfg).expect("blip --serve must bind loopback");
    assert!(!server.is_exposed());
    let base_url = format!("http://{}", server.addr());

    // Auto-detection must identify ProviderKind::Blip via /__blip
    let resolved = resolve_server_with_options(
        Some(&base_url),
        None,
        &[],
        &ServerResolveOptions {
            kind: ServerKindHint::Auto,
            allow_network_probe: true,
            ..ServerResolveOptions::default()
        },
    )
    .expect("auto-resolve against blip --serve must succeed");
    assert_eq!(resolved.provider, ProviderKind::Blip);
    assert_eq!(resolved.ping_url, format!("{base_url}/__ping"));
    assert_eq!(resolved.down_url, format!("{base_url}/__down"));
    assert_eq!(resolved.up_url, format!("{base_url}/__up"));

    // Run full end-to-end speed test (idle ping + multi-stream down + Server-ACK OLS up + loaded probes)
    let runner = SpeedTestRunner::new();
    let opts = TestOptions {
        duration_secs: 2,
        streams: Some(2),
        max_down_bytes: 500_000_000,
        max_up_bytes: 200_000_000,
        explicit_max_bytes: true,
        ..TestOptions::default()
    };
    let res = runner
        .run_test_with_options(&resolved, opts)
        .expect("end-to-end blip client <-> blip --serve test must pass");
    assert!(res.ping_ms >= 0.0 && res.ping_ms < 500.0);
    assert!(res.down_mbps > 0.0, "expected positive down_mbps");
    assert!(res.up_mbps > 0.0, "expected positive up_mbps");
    assert!(!res.download_only);
    assert!(res.down_latency_ms.is_some() || res.actual_down_mb >= 100.0);
    assert!(res.up_latency_ms.is_some() || res.actual_up_mb >= 50.0);

    let stats = server.stats();
    assert!(stats.bytes_sent.load(std::sync::atomic::Ordering::Relaxed) > 0);
    assert!(
        stats
            .bytes_received
            .load(std::sync::atomic::Ordering::Relaxed)
            > 0
    );
    assert!(
        stats
            .total_requests
            .load(std::sync::atomic::Ordering::Relaxed)
            >= 16
    );

    server.stop();
}

#[test]
fn test_blip_serve_token_auth_limits_and_connection_cap() {
    use crate::engine::{SpeedTestRunner, TestError, TestOptions};
    use crate::serve::{constant_time_eq, BlipServer, ServeConfig};
    use crate::servers::{
        resolve_server_with_options, ProviderKind, ServerKindHint, ServerResolveOptions,
    };
    use std::net::TcpStream;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    assert!(constant_time_eq(b"secret", b"secret"));
    assert!(!constant_time_eq(b"secret", b"secreT"));
    assert!(!constant_time_eq(b"secret", b"secret2"));
    assert!(!constant_time_eq(b"", b"a"));

    let cfg = ServeConfig {
        bind: "127.0.0.1:0".to_string(),
        token: Some("lab-token-42".to_string()),
        max_connections: 2,
        max_request_mb: 10,
        ..ServeConfig::default()
    };
    let mut server = BlipServer::start(cfg).unwrap();
    let addr = server.addr();
    let base_url = format!("http://{addr}");
    let agent = crate::tls::agent_builder()
        .timeout(Duration::from_secs(3))
        .build();

    // 1. Missing or wrong token returns 401 Unauthorized
    let no_tok = agent.get(&format!("{base_url}/__blip")).call().unwrap_err();
    assert!(matches!(no_tok, ureq::Error::Status(401, _)));
    let wrong_tok = agent
        .get(&format!("{base_url}/__ping"))
        .set("Authorization", "Bearer wrong")
        .call()
        .unwrap_err();
    assert!(matches!(wrong_tok, ureq::Error::Status(401, _)));
    assert!(server.stats().rejected_auth.load(Ordering::Relaxed) >= 2);

    // 2. Unauthenticated auto-detect still recognizes Blip realm and returns actionable 401 error
    let unauth_srv = resolve_server_with_options(
        Some(&base_url),
        None,
        &[],
        &ServerResolveOptions {
            kind: ServerKindHint::Auto,
            allow_network_probe: true,
            ..ServerResolveOptions::default()
        },
    )
    .unwrap();
    assert_eq!(unauth_srv.provider, ProviderKind::Blip);
    let unauth_err = SpeedTestRunner::new()
        .run_test_with_options(&unauth_srv, TestOptions::default())
        .unwrap_err();
    assert!(
        matches!(unauth_err, TestError::Permission(ref m) if m.contains("401")),
        "expected Permission(401), got {unauth_err:?}"
    );

    // 3. Valid Bearer and X-Blip-Token auth succeed on /__blip and /__ping
    let ok_bearer = agent
        .get(&format!("{base_url}/__blip"))
        .set("Authorization", "Bearer lab-token-42")
        .call()
        .unwrap();
    assert_eq!(ok_bearer.status(), 200);
    let ok_hdr = agent
        .get(&format!("{base_url}/__ping"))
        .set("X-Blip-Token", "lab-token-42")
        .call()
        .unwrap();
    assert_eq!(ok_hdr.status(), 200);

    // 4. Oversized download (> max_request_mb = 10 MB) returns 413 Payload Too Large
    let over_dl = agent
        .get(&format!("{base_url}/__down?bytes=20000000"))
        .set("X-Blip-Token", "lab-token-42")
        .call()
        .unwrap_err();
    assert!(matches!(over_dl, ureq::Error::Status(413, _)));

    // 5. Connection cap (max_connections = 2): hold 2 idle TCP sockets, 3rd gets 503
    let hold1 = TcpStream::connect(addr).unwrap();
    let hold2 = TcpStream::connect(addr).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while server.stats().active_connections.load(Ordering::Relaxed) < 2
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    let busy = agent
        .get(&format!("{base_url}/__ping"))
        .set("X-Blip-Token", "lab-token-42")
        .call()
        .unwrap_err();
    assert!(
        matches!(busy, ureq::Error::Status(503, _)),
        "expected 503 when max_connections reached, got {busy:?}"
    );
    assert!(server.stats().rejected_limit.load(Ordering::Relaxed) >= 1);
    drop(hold1);
    drop(hold2);
    server.stop();

    // 6. Authenticated end-to-end client run against a token-protected server with normal pool size
    let mut auth_server = BlipServer::start(ServeConfig {
        bind: "127.0.0.1:0".to_string(),
        token: Some("lab-token-42".to_string()),
        max_connections: 32,
        max_request_mb: 100,
        ..ServeConfig::default()
    })
    .unwrap();
    let auth_url = format!("http://{}", auth_server.addr());
    let authed_srv = resolve_server_with_options(
        Some(&auth_url),
        None,
        &[],
        &ServerResolveOptions {
            kind: ServerKindHint::Auto,
            token: Some("lab-token-42".to_string()),
            allow_network_probe: true,
            ..ServerResolveOptions::default()
        },
    )
    .unwrap();
    assert_eq!(authed_srv.provider, ProviderKind::Blip);
    let res = SpeedTestRunner::new()
        .run_test_with_options(
            &authed_srv,
            TestOptions {
                duration_secs: 2,
                streams: Some(1),
                max_down_bytes: 10_000_000,
                max_up_bytes: 4_000_000,
                explicit_max_bytes: true,
                ..TestOptions::default()
            },
        )
        .expect("authenticated client test must pass");
    assert!(res.down_mbps > 0.0 && res.up_mbps > 0.0);

    auth_server.stop();
}

#[test]
fn test_cli_serve_flags_parse() {
    use crate::cli::CliArgs;
    use clap::Parser;

    let args = CliArgs::try_parse_from([
        "blip",
        "--serve",
        "--bind",
        "0.0.0.0:9090",
        "--token",
        "mysecret",
        "--max-connections",
        "64",
        "--max-request-mb",
        "1000",
        "--cli",
        "--json",
    ])
    .unwrap();
    assert!(args.serve);
    assert_eq!(args.bind.as_deref(), Some("0.0.0.0:9090"));
    assert_eq!(args.serve_token.as_deref(), Some("mysecret"));
    assert_eq!(args.max_connections, 64);
    assert_eq!(args.max_request_mb, 1000);
    assert!(args.cli);
    assert!(args.json);

    let lan_args =
        CliArgs::try_parse_from(["blip", "--serve", "--lan", "--port", "6210", "--no-auth"])
            .unwrap();
    assert!(lan_args.serve);
    assert!(lan_args.lan);
    assert_eq!(lan_args.port, Some(6210));
    assert!(lan_args.no_auth);
    assert!(lan_args.bind.is_none());

    // --lan conflicts with --bind; --no-auth conflicts with --token
    assert!(CliArgs::try_parse_from(["blip", "--serve", "--lan", "--bind", "0.0.0.0"]).is_err());
    assert!(CliArgs::try_parse_from(["blip", "--serve", "--no-auth", "--token", "abc"]).is_err());
}

#[test]
fn test_resolve_serve_bind_variants() {
    use crate::serve::resolve_serve_bind;

    assert_eq!(
        resolve_serve_bind(None, false, None).unwrap(),
        "127.0.0.1:5210"
    );
    assert_eq!(
        resolve_serve_bind(None, false, Some(9000)).unwrap(),
        "127.0.0.1:9000"
    );
    assert_eq!(
        resolve_serve_bind(None, true, None).unwrap(),
        "0.0.0.0:5210"
    );
    assert_eq!(
        resolve_serve_bind(None, true, Some(9000)).unwrap(),
        "0.0.0.0:9000"
    );
    assert_eq!(
        resolve_serve_bind(Some("0.0.0.0"), false, None).unwrap(),
        "0.0.0.0:5210"
    );
    assert_eq!(
        resolve_serve_bind(Some("100.84.12.5"), false, None).unwrap(),
        "100.84.12.5:5210"
    );
    assert_eq!(
        resolve_serve_bind(Some("100.84.12.5"), false, Some(6000)).unwrap(),
        "100.84.12.5:6000"
    );
    assert_eq!(
        resolve_serve_bind(Some("::1"), false, None).unwrap(),
        "[::1]:5210"
    );
    assert_eq!(
        resolve_serve_bind(Some("0.0.0.0:8080"), false, Some(9000)).unwrap(),
        "0.0.0.0:9000"
    );
    assert!(resolve_serve_bind(Some("127.0.0.1"), true, None).is_err());
    assert!(resolve_serve_bind(None, false, Some(0)).is_err());
}

#[test]
fn test_pairing_code_generation_and_case_insensitive_auth() {
    use crate::serve::{
        constant_time_eq_ascii_icase, generate_pairing_code, BlipServer, ServeConfig,
        PAIRING_CODE_CHARSET,
    };
    use std::time::Duration;

    for _ in 0..32 {
        let code = generate_pairing_code();
        assert_eq!(code.len(), 4);
        for b in code.bytes() {
            assert!(
                PAIRING_CODE_CHARSET.contains(&b),
                "unexpected char {} in pairing code {code}",
                b as char
            );
            assert!(!b"0O1I".contains(&b));
        }
    }
    assert!(constant_time_eq_ascii_icase(b"k7m4", b"K7M4"));
    assert!(!constant_time_eq_ascii_icase(b"k7m4", b"K7M5"));
    assert!(!constant_time_eq_ascii_icase(b"k7m", b"K7M4"));

    // Auto-generated pairing code accepts lowercase client tokens; wrong tokens fail with 401
    let code = generate_pairing_code();
    let mut srv = BlipServer::start(ServeConfig {
        bind: "127.0.0.1:0".to_string(),
        token: Some(code.clone()),
        token_case_insensitive: true,
        auto_generated_token: true,
        auth_fail_delay_ms: 0,
        ..ServeConfig::default()
    })
    .unwrap();
    let base = format!("http://{}", srv.addr());
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(3))
        .build();

    let ok_lower = agent
        .get(&format!("{base}/__blip"))
        .set("X-Blip-Token", &code.to_ascii_lowercase())
        .call()
        .expect("lowercase pairing code should succeed");
    assert_eq!(ok_lower.status(), 200);
    let body = ok_lower.into_string().unwrap();
    assert!(body.contains("\"auth_mode\":\"auto\""));

    let bad = agent
        .get(&format!("{base}/__ping"))
        .set("X-Blip-Token", "ZZZZ")
        .call()
        .unwrap_err();
    assert!(matches!(bad, ureq::Error::Status(401, _)));
    srv.stop();

    // Explicit --token remains case-sensitive
    let mut strict_srv = BlipServer::start(ServeConfig {
        bind: "127.0.0.1:0".to_string(),
        token: Some("SecretPass".to_string()),
        token_case_insensitive: false,
        auto_generated_token: false,
        auth_fail_delay_ms: 0,
        ..ServeConfig::default()
    })
    .unwrap();
    let strict_base = format!("http://{}", strict_srv.addr());
    let wrong_case = agent
        .get(&format!("{strict_base}/__ping"))
        .set("X-Blip-Token", "secretpass")
        .call()
        .unwrap_err();
    assert!(matches!(wrong_case, ureq::Error::Status(401, _)));
    let exact_case = agent
        .get(&format!("{strict_base}/__ping"))
        .set("X-Blip-Token", "SecretPass")
        .call()
        .unwrap();
    assert_eq!(exact_case.status(), 200);
    strict_srv.stop();
}

#[test]
fn test_classify_server_scope_and_local_meta_restore() {
    use crate::engine::SpeedTestRunner;
    use crate::servers::{
        classify_host_scope, is_local_ip_or_localhost_host, ProviderKind, ServerScope, ServerSpec,
        TrustTier,
    };

    assert_eq!(
        classify_host_scope("127.0.0.1:5210", true),
        ServerScope::Loopback
    );
    assert_eq!(
        classify_host_scope("localhost:5210", true),
        ServerScope::Loopback
    );
    assert_eq!(
        classify_host_scope("[::1]:5210", true),
        ServerScope::Loopback
    );
    assert_eq!(
        classify_host_scope("192.168.1.42:5210", true),
        ServerScope::PrivateLan
    );
    assert_eq!(
        classify_host_scope("10.0.0.5:5210", true),
        ServerScope::PrivateLan
    );
    assert_eq!(
        classify_host_scope("172.16.4.8:5210", true),
        ServerScope::PrivateLan
    );
    assert_eq!(
        classify_host_scope("mac-mini.local:5210", true),
        ServerScope::PrivateLan
    );
    assert_eq!(
        classify_host_scope("100.84.12.5:5210", true),
        ServerScope::VpnOverlay
    );
    assert_eq!(
        classify_host_scope("[fd7a:115c:a1e0::1]:5210", true),
        ServerScope::VpnOverlay
    );
    assert_eq!(
        classify_host_scope("homelab.tailnet-abc.ts.net:5210", true),
        ServerScope::VpnOverlay
    );
    assert_eq!(
        classify_host_scope("speed.example.com:5210", true),
        ServerScope::Public
    );
    assert_eq!(
        classify_host_scope("203.0.113.9:5210", true),
        ServerScope::Public
    );

    // Strict history helper must NOT misclassify plain server IDs like "cloudflare"
    assert!(!is_local_ip_or_localhost_host("cloudflare"));
    assert!(!is_local_ip_or_localhost_host("hetzner-nbg1"));
    assert!(is_local_ip_or_localhost_host("127.0.0.1:8080"));
    assert!(is_local_ip_or_localhost_host("192.168.1.42:5210"));
    assert!(is_local_ip_or_localhost_host("100.84.12.5:5210"));
    assert!(is_local_ip_or_localhost_host("homelab.ts.net:5210"));

    // Runner applies offline local/LAN/Tailscale labels and restores cached public meta on switch-back
    let runner = SpeedTestRunner::new();
    {
        let mut st = runner.state.lock().unwrap();
        st.public_isp = "Example Fiber".to_string();
        st.public_asn = "AS64500".to_string();
        st.public_location = "Bengaluru, IN".to_string();
        st.public_ip = "203.0.113.10".to_string();
    }

    let make_blip = |host: &str| ServerSpec {
        id: host.to_string(),
        name: format!("Custom ({host})"),
        continent: None,
        country: "CUSTOM".to_string(),
        location: host.to_string(),
        provider: ProviderKind::Blip,
        trust: TrustTier::Custom,
        host: host.to_string(),
        ping_url: format!("http://{host}/__ping"),
        down_url: format!("http://{host}/__down"),
        up_url: format!("http://{host}/__up"),
        capacity: None,
        token: None,
    };

    assert!(runner.apply_local_scope_meta(&make_blip("127.0.0.1:5210")));
    {
        let st = runner.state.lock().unwrap();
        assert_eq!(st.isp, "Loopback (blip --serve)");
        assert_eq!(st.location, "Localhost");
        assert_eq!(st.ip, "N/A (local)");
    }

    assert!(runner.apply_local_scope_meta(&make_blip("192.168.1.42:5210")));
    {
        let st = runner.state.lock().unwrap();
        assert_eq!(st.isp, "Private LAN (blip --serve)");
        assert_eq!(st.location, "Local Network");
        assert_eq!(st.ip, "N/A (LAN)");
    }

    assert!(runner.apply_local_scope_meta(&make_blip("homelab.tail123.ts.net:5210")));
    {
        let st = runner.state.lock().unwrap();
        assert_eq!(st.isp, "Tailscale / VPN (blip --serve)");
        assert_eq!(st.location, "VPN Peer");
        assert_eq!(st.ip, "N/A (VPN)");
    }

    assert!(runner.apply_local_scope_meta(&make_blip("100.84.12.5:5210")));
    {
        let st = runner.state.lock().unwrap();
        assert_eq!(st.isp, "VPN Tunnel (blip --serve)");
        assert_eq!(st.location, "VPN Peer");
        assert_eq!(st.ip, "N/A (VPN)");
    }

    // Public VPS blip --serve keeps real ISP/Location/Public IP
    assert!(!runner.apply_local_scope_meta(&make_blip("vps.example.com:5210")));
    {
        let st = runner.state.lock().unwrap();
        assert_eq!(st.isp, "Example Fiber");
        assert_eq!(st.location, "Bengaluru, IN");
        assert_eq!(st.ip, "203.0.113.10");
    }
}

#[test]
fn test_tui_history_scoping_serve_vs_regular() {
    use crate::history::HistoryRow;
    use crate::servers::{ProviderKind, ServerSpec, TrustTier};
    use crate::tui::{filter_history_rows_for_server, is_serve_history_row};

    let make_row = |id: i64, server: &str, edge: &str, isp: &str| HistoryRow {
        id,
        tested_at: "2026-12-28 01:00".to_string(),
        ping_ms: 10.0,
        download_mbps: 500.0,
        upload_mbps: 200.0,
        isp: isp.to_string(),
        location: "Local".to_string(),
        ip: "N/A".to_string(),
        ip_v6: String::new(),
        iface: "Wi-Fi".to_string(),
        vpn: String::new(),
        down_mb: 50.0,
        up_mb: 25.0,
        edge: edge.to_string(),
        server: server.to_string(),
        jitter_ms: Some(1.0),
        packet_loss_pct: Some(0.0),
        ping_min_ms: Some(9.0),
        ping_max_ms: Some(12.0),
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
        note: String::new(),
        down_min_mbps: None,
        down_max_mbps: None,
        up_min_mbps: None,
        up_max_mbps: None,
        download_stream_count: None,
        upload_stream_count: None,
    };

    let rows = vec![
        make_row(1, "cloudflare", "BLR (Bengaluru)", "Example ISP"),
        make_row(2, "hetzner-nbg1", "DE (Nuremberg)", "Example ISP"),
        make_row(
            3,
            "127.0.0.1:5210",
            "Loopback (blip --serve)",
            "Loopback (blip --serve)",
        ),
        make_row(
            4,
            "192.168.1.42:5210",
            "Private LAN (blip --serve)",
            "Private LAN (blip --serve)",
        ),
        make_row(5, "127.0.0.1:8080", "CUSTOM (127.0.0.1:8080)", "Old ISP"),
        make_row(6, "my-vps", "DE (Frankfurt, blip --serve)", "Example ISP"),
    ];
    let blip_ids = vec!["my-vps".to_string()];

    assert!(!is_serve_history_row(&rows[0], &blip_ids));
    assert!(!is_serve_history_row(&rows[1], &blip_ids));
    assert!(is_serve_history_row(&rows[2], &blip_ids));
    assert!(is_serve_history_row(&rows[3], &blip_ids));
    assert!(is_serve_history_row(&rows[4], &blip_ids));
    assert!(is_serve_history_row(&rows[5], &blip_ids));

    // Regular internet mode keeps only Cloudflare + Hetzner runs
    let reg = filter_history_rows_for_server(rows.clone(), &ServerSpec::cloudflare(), &blip_ids);
    let reg_ids: Vec<i64> = reg.iter().map(|r| r.id).collect();
    assert_eq!(reg_ids, vec![1, 2]);

    // blip --serve mode keeps ONLY runs for that specific server
    let lan_srv = ServerSpec {
        id: "192.168.1.42:5210".to_string(),
        name: "Custom (192.168.1.42:5210)".to_string(),
        continent: None,
        country: "CUSTOM".to_string(),
        location: "192.168.1.42:5210".to_string(),
        provider: ProviderKind::Blip,
        trust: TrustTier::Custom,
        host: "192.168.1.42:5210".to_string(),
        ping_url: "http://192.168.1.42:5210/__ping".to_string(),
        down_url: "http://192.168.1.42:5210/__down".to_string(),
        up_url: "http://192.168.1.42:5210/__up".to_string(),
        capacity: None,
        token: None,
    };
    let scoped = filter_history_rows_for_server(rows, &lan_srv, &blip_ids);
    let scoped_ids: Vec<i64> = scoped.iter().map(|r| r.id).collect();
    assert_eq!(scoped_ids, vec![4]);
}

#[test]
fn test_serve_advertised_ip_parsers() {
    use crate::engine::{
        parse_linux_ip_addr_entries, parse_macos_ifconfig_ipv4_entries,
        parse_windows_netsh_ipv4_entries,
    };

    let mac_out = "en0: flags=8863<UP>\n\tinet 192.168.1.42 netmask 0xffffff00\nutun4: flags=8051<UP>\n\tinet 100.84.12.5 --> 100.84.12.5 netmask 0xffffffff\n";
    let mac = parse_macos_ifconfig_ipv4_entries(mac_out);
    assert_eq!(mac.len(), 2);
    assert_eq!(mac[0].0, "en0");
    assert_eq!(mac[0].1.to_string(), "192.168.1.42");
    assert_eq!(mac[1].0, "utun4");
    assert_eq!(mac[1].1.to_string(), "100.84.12.5");

    let lin_out =
        "2: eth0    inet 10.0.0.15/24 brd 10.0.0.255 scope global eth0\n4: tailscale0    inet 100.90.1.7/32 scope global tailscale0\n";
    let lin = parse_linux_ip_addr_entries(lin_out);
    assert_eq!(lin.len(), 2);
    assert_eq!(lin[1].0, "tailscale0");
    assert_eq!(lin[1].1.to_string(), "100.90.1.7");

    let win_out = "Configuration for interface \"Wi-Fi\"\n    IP Address: 192.168.1.20\n\nConfiguration for interface \"Tailscale\"\n    IP Address: 100.101.5.9\n";
    let win = parse_windows_netsh_ipv4_entries(win_out);
    assert_eq!(win.len(), 2);
    assert_eq!(win[1].0, "Tailscale");
    assert_eq!(win[1].1.to_string(), "100.101.5.9");
}

#[test]
fn test_serve_grouped_request_log_coalescing_and_cap() {
    use crate::serve::{coalesce_grouped_event, ServeEvent, ServeGroupedEvent};
    use std::collections::VecDeque;
    use std::time::{Duration, Instant};

    let mut q: VecDeque<ServeGroupedEvent> = VecDeque::new();
    let t0 = Instant::now();

    let mk =
        |client: &str, method: &str, path: &str, bytes: u64, status: u16, dur_ms: f64| ServeEvent {
            ts: "02:40:00".to_string(),
            client: client.to_string(),
            method: method.to_string(),
            path: path.to_string(),
            bytes,
            status,
            duration_ms: dur_ms,
        };

    // 1. Handshake /__blip creates its own row
    assert!(coalesce_grouped_event(
        &mut q,
        &mk("192.168.1.10", "GET", "/__blip", 180, 200, 0.4),
        t0,
        10
    ));
    assert_eq!(q.len(), 1);

    // 2. Concurrent /__down from Client A and /__up from Client B coalesce into 2 distinct rows
    assert!(coalesce_grouped_event(
        &mut q,
        &mk("192.168.1.10", "GET", "/__down", 50_000_000, 200, 120.0),
        t0 + Duration::from_millis(200),
        10
    ));
    assert!(coalesce_grouped_event(
        &mut q,
        &mk("100.84.12.5", "POST", "/__up", 16_000_000, 200, 80.0),
        t0 + Duration::from_millis(250),
        10
    ));
    // Subsequent chunks from both clients merge in-place (returns false)
    assert!(!coalesce_grouped_event(
        &mut q,
        &mk("192.168.1.10", "GET", "/__down", 250_000_000, 200, 200.0),
        t0 + Duration::from_millis(900),
        10
    ));
    assert!(!coalesce_grouped_event(
        &mut q,
        &mk("100.84.12.5", "POST", "/__up", 16_000_000, 200, 90.0),
        t0 + Duration::from_millis(950),
        10
    ));
    assert_eq!(q.len(), 3);
    assert_eq!(q[0].client, "100.84.12.5");
    assert_eq!(q[0].count, 2);
    assert_eq!(q[0].bytes, 32_000_000);
    assert_eq!(q[1].client, "192.168.1.10");
    assert_eq!(q[1].count, 2);
    assert_eq!(q[1].bytes, 300_000_000);
    assert!(q[1].wall_duration_ms() >= 700.0);

    // 3. Errors (401/413/503) are NEVER merged into 200 rows or each other
    assert!(coalesce_grouped_event(
        &mut q,
        &mk("192.168.1.10", "GET", "/__down", 0, 401, 150.0),
        t0 + Duration::from_millis(1000),
        10
    ));
    assert!(coalesce_grouped_event(
        &mut q,
        &mk("192.168.1.10", "GET", "/__down", 0, 401, 150.0),
        t0 + Duration::from_millis(1200),
        10
    ));
    assert_eq!(q.len(), 5);

    // 4. Same client after > 5s merge window starts a fresh grouped row
    assert!(coalesce_grouped_event(
        &mut q,
        &mk("192.168.1.10", "GET", "/__down", 50_000_000, 200, 100.0),
        t0 + Duration::from_secs(10),
        10
    ));
    assert_eq!(q.len(), 6);

    // 5. Ring-buffer cap enforces strict O(1) bounded memory
    for i in 0..25 {
        coalesce_grouped_event(
            &mut q,
            &mk("192.168.1.99", "GET", "/__blip", 180, 200, 0.5),
            t0 + Duration::from_secs(20 + i),
            10,
        );
    }
    assert_eq!(q.len(), 10);
}

#[test]
fn test_per_phase_timings_full_and_download_only() {
    use crate::engine::{SpeedTestRunner, TestOptions};
    use crate::serve::{BlipServer, ServeConfig};
    use crate::servers::{resolve_server_with_options, ServerKindHint, ServerResolveOptions};

    let mut srv = BlipServer::start(ServeConfig {
        bind: "127.0.0.1:0".to_string(),
        token: None,
        max_connections: 32,
        max_request_mb: 100,
        ..ServeConfig::default()
    })
    .unwrap();
    let url = format!("http://{}", srv.addr());
    let spec = resolve_server_with_options(
        Some(&url),
        None,
        &[],
        &ServerResolveOptions {
            kind: ServerKindHint::Blip,
            allow_network_probe: false,
            ..ServerResolveOptions::default()
        },
    )
    .unwrap();

    let full = SpeedTestRunner::new()
        .run_test_with_options(
            &spec,
            TestOptions {
                duration_secs: 2,
                streams: Some(1),
                max_down_bytes: 20_000_000,
                max_up_bytes: 8_000_000,
                explicit_max_bytes: true,
                ..TestOptions::default()
            },
        )
        .expect("full loopback run should pass");
    assert!(full.timings.down_elapsed_s > 0.0);
    assert!(full.timings.up_elapsed_s > 0.0);
    assert!(full.timings.down_steady_secs >= 0.0);
    assert!(full.timings.up_steady_secs >= 0.0);

    let dl_only = SpeedTestRunner::new()
        .run_test_with_options(
            &spec,
            TestOptions {
                duration_secs: 2,
                streams: Some(1),
                max_down_bytes: 10_000_000,
                explicit_max_bytes: true,
                download_only: true,
                ..TestOptions::default()
            },
        )
        .expect("download-only loopback run should pass");
    assert!(dl_only.timings.down_elapsed_s > 0.0);
    assert_eq!(dl_only.timings.up_elapsed_s, 0.0);
    assert_eq!(dl_only.timings.up_steady_secs, 0.0);

    srv.stop();
}

#[test]
fn test_dual_stack_ip_parsing_and_splitting() {
    use crate::engine::{parse_cloudflare_trace_ip, parse_plain_ip_text, split_stored_public_ips};
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    let cf_v4 = "fl=29f123\nh=1.1.1.1\nip=203.0.113.42\nts=1735300000.123\n";
    assert_eq!(
        parse_cloudflare_trace_ip(cf_v4),
        Some(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 42)))
    );
    let cf_v6 = "fl=29f123\nh=[2606:4700:4700::1111]\nip=2001:db8::42\nloc=IN\n";
    assert_eq!(
        parse_cloudflare_trace_ip(cf_v6),
        Some(IpAddr::V6("2001:db8::42".parse::<Ipv6Addr>().unwrap()))
    );
    assert_eq!(parse_cloudflare_trace_ip("fl=1\nip=not-an-ip\n"), None);
    assert_eq!(parse_cloudflare_trace_ip("no ip line here"), None);

    assert_eq!(
        parse_plain_ip_text("  198.51.100.7\n"),
        Some(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 7)))
    );
    assert_eq!(
        parse_plain_ip_text("2001:db8:85a3::8a2e:370:7334\r\n"),
        Some(IpAddr::V6(
            "2001:db8:85a3::8a2e:370:7334".parse::<Ipv6Addr>().unwrap()
        ))
    );
    assert_eq!(parse_plain_ip_text("<html>blocked</html>"), None);

    // Dual-stack stored row
    assert_eq!(
        split_stored_public_ips("203.0.113.42", "2001:db8::42"),
        (
            Some("203.0.113.42".to_string()),
            Some("2001:db8::42".to_string())
        )
    );
    // Legacy IPv4-only row
    assert_eq!(
        split_stored_public_ips("203.0.113.42", ""),
        (Some("203.0.113.42".to_string()), None)
    );
    // Legacy IPv6-only row (stored in `ip` column before `ip_v6` existed)
    assert_eq!(
        split_stored_public_ips("2001:db8::99", ""),
        (None, Some("2001:db8::99".to_string()))
    );
    // New IPv6-only row (stored in both `ip` and `ip_v6`)
    assert_eq!(
        split_stored_public_ips("2001:db8::99", "2001:db8::99"),
        (None, Some("2001:db8::99".to_string()))
    );
    // Local/LAN/VPN sentinel strings produce (None, None)
    assert_eq!(split_stored_public_ips("N/A (LAN)", ""), (None, None));
    assert_eq!(split_stored_public_ips("Unavailable", ""), (None, None));
}

#[test]
fn test_format_public_ip_for_width_responsive() {
    use crate::engine::format_public_ip_for_width;

    let v4 = "203.0.113.42";
    let v6 = "2001:db8:85a3:1234:5678:8a2e:370:7334";

    // Wide terminal fits full IPv4 + IPv6
    let wide = format_public_ip_for_width(v4, v6, v4, 60);
    assert!(wide.contains(v4));
    assert!(wide.contains(v6));
    assert!(!wide.contains("(+IPv6)"));

    // Mid-width terminal fits IPv4 + ellipsized IPv6 prefix
    let mid = format_public_ip_for_width(v4, v6, v4, 34);
    assert!(mid.starts_with(v4));
    assert!(mid.contains("2001:db8"));
    assert!(mid.ends_with("..."));
    assert!(mid.chars().count() <= 34);

    // Narrow (~80-col) terminal falls back to compact (+IPv6) badge
    let narrow = format_public_ip_for_width(v4, v6, v4, 24);
    assert_eq!(narrow, "203.0.113.42 (+IPv6)");

    // Ultra-narrow falls back to bare IPv4
    let tiny = format_public_ip_for_width(v4, v6, v4, 15);
    assert_eq!(tiny, v4);

    // Single-stack IPv4, single-stack IPv6, and non-IP labels look identical to single-IP display
    assert_eq!(format_public_ip_for_width(v4, "", v4, 24), v4);
    assert_eq!(format_public_ip_for_width("", v6, v6, 24), v6);
    assert_eq!(
        format_public_ip_for_width("", "", "N/A (local)", 24),
        "N/A (local)"
    );
}

#[test]
fn test_sqlite_ip_v6_migration_privacy_and_local_scope() {
    use crate::cli::format_profile_fields;
    use crate::engine::SpeedTestRunner;
    use crate::history::{DelayMetrics, HistoryStore};
    use crate::servers::{ProviderKind, ServerSpec, TrustTier};
    use rusqlite::Connection;
    use std::time::{SystemTime, UNIX_EPOCH};

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let db_path = std::env::temp_dir().join(format!("blip_ipv6_test_{nonce}.db"));

    // Seed a legacy database without the `ip_v6` column.
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "CREATE TABLE results (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                tested_at TEXT NOT NULL,
                ping_ms REAL NOT NULL,
                download_mbps REAL NOT NULL,
                upload_mbps REAL NOT NULL,
                isp TEXT DEFAULT 'Unknown',
                location TEXT DEFAULT 'Unknown',
                ip TEXT DEFAULT ''
            )",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO results (tested_at, ping_ms, download_mbps, upload_mbps, isp, location, ip)
             VALUES ('2026-12-01 10:00', 12.0, 200.0, 100.0, 'Legacy ISP', 'NYC', '198.51.100.5')",
            [],
        )
        .unwrap();
    }

    let store = HistoryStore::open(&db_path).unwrap();
    let legacy = store.fetch_all().unwrap();
    assert_eq!(legacy.len(), 1);
    assert_eq!(legacy[0].ip, "198.51.100.5");
    assert_eq!(legacy[0].ip_v6, "");

    let metrics = DelayMetrics {
        ip_v6: Some("2001:db8::abcd".to_string()),
        ..Default::default()
    };
    store
        .save_with_metrics(
            10.5,
            500.0,
            250.0,
            "DualStack ISP",
            "Bengaluru, IN",
            "203.0.113.77",
            "Wi-Fi (en0)",
            "",
            100.0,
            50.0,
            "BLR (Bengaluru, IN)",
            "cloudflare",
            &metrics,
        )
        .unwrap();

    let rows = store.fetch_all().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].ip, "203.0.113.77");
    assert_eq!(rows[0].ip_v6, "2001:db8::abcd");

    // Verify ProfileFields privacy redaction nulls both ipv4 & ipv6, while unmasked preserves both.
    let runner = SpeedTestRunner::new();
    {
        let mut st = runner.state.lock().unwrap();
        st.public_isp = "DualStack ISP".to_string();
        st.public_location = "Bengaluru, IN".to_string();
        st.public_ip = "203.0.113.77".to_string();
        st.public_ipv4 = "203.0.113.77".to_string();
        st.public_ipv6 = "2001:db8::abcd".to_string();
        st.isp = st.public_isp.clone();
        st.location = st.public_location.clone();
        st.ip = st.public_ip.clone();
        st.ipv4 = st.public_ipv4.clone();
        st.ipv6 = st.public_ipv6.clone();
    }
    let pub_meta = format_profile_fields(&runner, false);
    assert_eq!(pub_meta.ip, "203.0.113.77");
    assert_eq!(pub_meta.ipv4.as_deref(), Some("203.0.113.77"));
    assert_eq!(pub_meta.ipv6.as_deref(), Some("2001:db8::abcd"));

    let priv_meta = format_profile_fields(&runner, true);
    assert_eq!(priv_meta.ipv4, None);
    assert_eq!(priv_meta.ipv6, None);
    assert!(!priv_meta.ip.contains("203.0.113.77"));

    // Switching to loopback `blip --serve` clears active ipv4/ipv6 without losing cached public IPs.
    let local_spec = ServerSpec {
        id: "local".into(),
        name: "Local".into(),
        host: "127.0.0.1:5210".into(),
        country: "LOCAL".into(),
        continent: None,
        location: "Loopback".into(),
        provider: ProviderKind::Blip,
        trust: TrustTier::Custom,
        capacity: None,
        down_url: "http://127.0.0.1:5210/__down".into(),
        up_url: "http://127.0.0.1:5210/__up".into(),
        ping_url: "http://127.0.0.1:5210/__ping".into(),
        token: None,
    };
    assert!(runner.apply_local_scope_meta(&local_spec));
    let local_snap = runner.snapshot();
    assert_eq!(local_snap.ip, "N/A (local)");
    assert!(local_snap.ipv4.is_empty());
    assert!(local_snap.ipv6.is_empty());

    // Switching back to a public server restores cached public ipv4 + ipv6.
    let cf_spec = crate::servers::builtin_servers()
        .into_iter()
        .next()
        .unwrap();
    assert!(!runner.apply_local_scope_meta(&cf_spec));
    let restored = runner.snapshot();
    assert_eq!(restored.ip, "203.0.113.77");
    assert_eq!(restored.ipv4, "203.0.113.77");
    assert_eq!(restored.ipv6, "2001:db8::abcd");

    let _ = std::fs::remove_file(&db_path);
}

#[test]
fn test_tui_note_save_failure_retry_and_missing_run() {
    use crate::tui::{save_note_draft, NoteSaveError};

    let dir = TempDir::new().unwrap();
    let path = dir.path().join("history.db");
    let store = HistoryStore::open(&path).unwrap();
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "INSERT INTO results (tested_at, ping_ms, download_mbps, upload_mbps)
         VALUES ('2026-12-28 12:00', 8, 201, 60);
         CREATE TRIGGER reject_note BEFORE UPDATE OF note ON results
         BEGIN SELECT RAISE(FAIL, 'write failed'); END;",
    )
    .unwrap();
    let id = conn.last_insert_rowid();
    let draft = "After router reboot";
    assert_eq!(
        save_note_draft(&store, id, draft),
        Err(NoteSaveError::WriteFailed)
    );
    assert_eq!(store.fetch_all().unwrap()[0].note, "");

    conn.execute_batch("DROP TRIGGER reject_note").unwrap();
    save_note_draft(&store, id, draft).unwrap();
    assert_eq!(store.fetch_all().unwrap()[0].note, draft);
    save_note_draft(&store, id, "  ").unwrap();
    assert_eq!(store.fetch_all().unwrap()[0].note, "");

    store.delete(id).unwrap();
    assert_eq!(
        save_note_draft(&store, id, draft),
        Err(NoteSaveError::MissingRun)
    );
}

#[test]
fn test_run_notes_migration_sanitization_cli_and_exports() {
    use crate::cli::{format_csv_result_ext, run_cli_edit_note, CliArgs, ProfileFields};
    use crate::export::{render_export, ExportFormat};
    use crate::history::{sanitize_run_note, DelayMetrics, HistoryStore, MAX_RUN_NOTE_LEN};
    use crate::tui::wrap_text_lines;
    use clap::Parser;
    use rusqlite::Connection;
    use std::time::{SystemTime, UNIX_EPOCH};

    // 1. Sanitization: ANSI stripping, newline/tab flattening, trimming, and 240-char cap
    assert_eq!(
        sanitize_run_note("  \x1b[31mAfter\x1b[0m\n\trouter\r\nreboot  "),
        "After router reboot"
    );
    let long = "é".repeat(300);
    let capped = sanitize_run_note(&long);
    assert_eq!(capped.chars().count(), MAX_RUN_NOTE_LEN);

    // 2. CLI flags: --note, --comment alias, and --edit-note
    let a = CliArgs::parse_from(["blip", "--cli", "--note", "After BGW-320 reboot"]);
    assert_eq!(a.note.as_deref(), Some("After BGW-320 reboot"));
    let b = CliArgs::parse_from(["blip", "--cli", "--comment", "Using alias"]);
    assert_eq!(b.note.as_deref(), Some("Using alias"));
    let c = CliArgs::parse_from(["blip", "--edit-note", "42", "--note", "Updated note"]);
    assert_eq!(c.edit_note, Some(42));
    assert_eq!(c.note.as_deref(), Some("Updated note"));

    // 3. Legacy SQLite migration without `note` column + update_note + run_cli_edit_note
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let db_path = std::env::temp_dir().join(format!("blip_notes_test_{nonce}.db"));
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "CREATE TABLE results (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                tested_at TEXT NOT NULL,
                ping_ms REAL NOT NULL,
                download_mbps REAL NOT NULL,
                upload_mbps REAL NOT NULL,
                isp TEXT DEFAULT 'Unknown',
                location TEXT DEFAULT 'Unknown',
                ip TEXT DEFAULT ''
            )",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO results (tested_at, ping_ms, download_mbps, upload_mbps, isp, location, ip)
             VALUES ('2026-12-01 10:00', 12.0, 200.0, 100.0, 'Legacy ISP', 'NYC', '198.51.100.5')",
            [],
        )
        .unwrap();
    }

    let store = HistoryStore::open(&db_path).unwrap();
    let legacy = store.fetch_all().unwrap();
    assert_eq!(legacy.len(), 1);
    assert_eq!(legacy[0].note, "");

    let metrics = DelayMetrics {
        note: Some("=SUM(A1:A5) | router check".to_string()),
        ..Default::default()
    };
    store
        .save_with_metrics(
            14.0,
            400.0,
            200.0,
            "Fiber ISP",
            "Austin, TX",
            "203.0.113.55",
            "Wi-Fi (en0)",
            "",
            100.0,
            50.0,
            "DFW (Dallas, US)",
            "cloudflare",
            &metrics,
        )
        .unwrap();

    let rows = store.fetch_all().unwrap();
    assert_eq!(rows.len(), 2);
    let newest = &rows[0];
    assert_eq!(newest.note, "=SUM(A1:A5) | router check");

    // 4. Exports preserve user-written notes in Privacy Mode and neutralize CSV formulas
    let csv_priv = render_export(&[newest], ExportFormat::Csv, true);
    assert!(csv_priv.lines().next().unwrap().ends_with(",server,note"));
    assert!(csv_priv.contains("'=SUM(A1:A5) | router check"));
    assert!(!csv_priv.contains("Fiber ISP"));
    assert!(!csv_priv.contains("203.0.113.55"));

    let json_priv = render_export(&[newest], ExportFormat::Json, true);
    assert!(json_priv.contains("\"note\": \"=SUM(A1:A5) | router check\""));
    assert!(json_priv.contains("\"isp\": null"));

    let md_priv = render_export(&[newest], ExportFormat::Markdown, true);
    assert!(md_priv.contains("| ISP & Edge | Note |"));
    assert!(md_priv.contains("=SUM(A1:A5) \\| router check"));
    assert!(!md_priv.contains("Fiber ISP"));

    // Single-run CLI CSV also neutralizes formula notes and keeps header aligned
    let profile = ProfileFields {
        isp: String::new(),
        location: String::new(),
        ip: String::new(),
        ipv4: None,
        ipv6: None,
        lan_ip: String::new(),
        iface: "Wi-Fi".into(),
        vpn: String::new(),
        edge: String::new(),
        server: String::new(),
        protocol: "HTTP/1.1".into(),
    };
    let cli_csv = format_csv_result_ext(
        "2026-12-28 20:00",
        10.0,
        300.0,
        150.0,
        50.0,
        25.0,
        &profile,
        false,
        Some("+100 note"),
        (Some(284.5), Some(318.2), Some(140.0), Some(162.5)),
        (Some(8), Some(6)),
    );
    assert!(cli_csv.lines().next().unwrap().ends_with(
        ",edge,down_min_mbps,down_max_mbps,up_min_mbps,up_max_mbps,download_stream_count,upload_stream_count,note"
    ));
    assert!(cli_csv
        .lines()
        .nth(1)
        .unwrap()
        .ends_with(",284.50,318.20,140.00,162.50,8,6,'+100 note"));

    // 5. update_note & run_cli_edit_note (update, clear, missing ID)
    assert_eq!(
        run_cli_edit_note(
            newest.id,
            Some("After SQM CAKE enabled"),
            false,
            &db_path,
            true,
            true,
            "default"
        ),
        0
    );
    assert_eq!(store.fetch_all().unwrap()[0].note, "After SQM CAKE enabled");

    assert_eq!(
        run_cli_edit_note(newest.id, None, false, &db_path, true, true, "default"),
        0
    );
    assert_eq!(store.fetch_all().unwrap()[0].note, "");

    assert_eq!(
        run_cli_edit_note(999999, Some("nope"), false, &db_path, true, true, "default"),
        1
    );

    // 6. Word-wrapping helper for detail/edit modals
    let wrapped = wrap_text_lines("After BGW-320 router firmware upgrade on 5GHz", 20, 2, true);
    assert_eq!(wrapped.len(), 2);
    assert!(wrapped[1].ends_with("..."));
    assert!(wrapped.iter().all(|l| l.chars().count() <= 20));

    let _ = std::fs::remove_file(&db_path);
}

#[test]
fn test_speed_range_windows_trends_cycle_and_sqlite_migration() {
    use crate::cli::format_speed_range_compact;
    use crate::constants::SpeedUnit;
    use crate::engine::{compute_down_speed_range, compute_up_speed_range};
    use crate::export::{render_export, ExportFormat};
    use crate::history::{DelayMetrics, HistoryStore};
    use crate::tui::{step_header_view, TrendsMode};
    use rusqlite::Connection;
    use std::time::{SystemTime, UNIX_EPOCH};

    // 1. TrendsMode cycles strictly Health -> Latency -> Speed -> Health, defaulting to Health;
    //    latest run in the current session has an extra sticky Live cycle (Live -> Health -> Latency -> Speed -> Live).
    assert_eq!(TrendsMode::from_pref(None), TrendsMode::Health);
    assert_eq!(TrendsMode::from_pref(Some("health")), TrendsMode::Health);
    assert_eq!(TrendsMode::from_pref(Some("latency")), TrendsMode::Latency);
    assert_eq!(TrendsMode::from_pref(Some("speed")), TrendsMode::Speed);
    assert_eq!(TrendsMode::Health.next(), TrendsMode::Latency);
    assert_eq!(TrendsMode::Latency.next(), TrendsMode::Speed);
    assert_eq!(TrendsMode::Speed.next(), TrendsMode::Health);

    let mut prefer_live = true;
    let mut mode = TrendsMode::Health;
    // Moving to an older run and cycling [T] preserves sticky Live for when user returns to latest run.
    step_header_view(false, &mut prefer_live, &mut mode);
    assert_eq!((prefer_live, mode), (true, TrendsMode::Latency));
    // Returning to latest run and pressing [T] moves Live -> Health -> Latency -> Speed -> Live.
    step_header_view(true, &mut prefer_live, &mut mode);
    assert_eq!((prefer_live, mode), (false, TrendsMode::Health));
    step_header_view(true, &mut prefer_live, &mut mode);
    assert_eq!((prefer_live, mode), (false, TrendsMode::Latency));
    step_header_view(true, &mut prefer_live, &mut mode);
    assert_eq!((prefer_live, mode), (false, TrendsMode::Speed));
    step_header_view(true, &mut prefer_live, &mut mode);
    assert_eq!((prefer_live, mode), (true, TrendsMode::Health));

    // 2. Download steady-state 500ms window range excludes warmup (<1.2s) and 100ms noise
    let mut dl_slices: Vec<(f64, f64)> = vec![
        (0.2, 12.0), // slow-start warmup (must be excluded!)
        (0.6, 80.0),
        (1.0, 190.0),
    ];
    // Window 1 (1.2..1.7s): avg ~280 Mbps
    for i in 0..5 {
        dl_slices.push((1.2 + i as f64 * 0.1, 280.0));
    }
    // Window 2 (1.7..2.2s): avg ~340 Mbps
    for i in 0..5 {
        dl_slices.push((1.7 + i as f64 * 0.1, 340.0));
    }
    // Window 3 (2.2..2.7s): avg ~310 Mbps
    for i in 0..5 {
        dl_slices.push((2.2 + i as f64 * 0.1, 310.0));
    }
    let (d_lo, d_hi) = compute_down_speed_range(&dl_slices, 1.2, 310.0).unwrap();
    assert!(
        (275.0..=285.0).contains(&d_lo),
        "expected warmup excluded, got lo={d_lo}"
    );
    assert!((335.0..=345.0).contains(&d_hi), "got hi={d_hi}");
    assert_eq!(
        compute_down_speed_range(&[(1.3, 100.0), (1.4, 105.0)], 1.2, 100.0),
        None
    );

    // 3. Upload steady-state >=500ms server-ACK windows
    // Warmup ACK at 0.5s (ignored), then steady windows:
    // 1.2 -> 1.8s (+6 MB = 80 Mbps), 1.8 -> 2.4s (+9 MB = 120 Mbps), 2.4 -> 3.0s (+7.5 MB = 100 Mbps)
    let ack_events = vec![
        (0.5, 2_000_000u64),
        (1.2, 10_000_000),
        (1.8, 16_000_000),
        (2.4, 25_000_000),
        (3.0, 32_500_000),
    ];
    let (u_lo, u_hi) = compute_up_speed_range(&ack_events, 1.2, 100.0).unwrap();
    assert!((u_lo - 80.0).abs() < 0.5, "got u_lo={u_lo}");
    assert!((u_hi - 120.0).abs() < 0.5, "got u_hi={u_hi}");
    // Fewer than 2 steady windows returns None cleanly
    assert_eq!(
        compute_up_speed_range(&[(1.2, 1_000_000), (1.8, 5_000_000)], 1.2, 50.0),
        None
    );

    // 4. Compact range formatter respects SpeedUnit
    let r_mbps = format_speed_range_compact(Some(284.1), Some(338.4), SpeedUnit::Mbps).unwrap();
    assert!(r_mbps.starts_with("284") && r_mbps.ends_with("338"));
    let r_auto_g =
        format_speed_range_compact(Some(11200.0), Some(13400.0), SpeedUnit::Auto).unwrap();
    assert!(r_auto_g.starts_with("11.2") && r_auto_g.ends_with("13.4G"));
    assert_eq!(
        format_speed_range_compact(None, Some(100.0), SpeedUnit::Mbps),
        None
    );

    // 5. SQLite legacy migration + round-trip + CSV/JSON exports
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let db_path = std::env::temp_dir().join(format!("blip_speed_range_{nonce}.db"));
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
        conn.execute(
            "INSERT INTO results (tested_at, ping_ms, download_mbps, upload_mbps)
             VALUES ('2026-12-01 10:00', 12.0, 200.0, 100.0)",
            [],
        )
        .unwrap();
    }

    let store = HistoryStore::open(&db_path).unwrap();
    let legacy = store.fetch_all().unwrap();
    assert_eq!(legacy[0].down_min_mbps, None);
    assert_eq!(legacy[0].up_max_mbps, None);
    assert_eq!(legacy[0].download_stream_count, None);
    assert_eq!(legacy[0].upload_stream_count, None);

    let metrics = DelayMetrics {
        down_min_mbps: Some(284.12),
        down_max_mbps: Some(338.45),
        up_min_mbps: Some(91.25),
        up_max_mbps: Some(104.88),
        download_stream_count: Some(8),
        upload_stream_count: Some(6),
        ..Default::default()
    };
    store
        .save_with_metrics(
            14.2,
            312.55,
            98.12,
            "Fiber ISP",
            "Austin, TX",
            "203.0.113.55",
            "Wi-Fi (en0)",
            "",
            250.0,
            80.0,
            "DFW (Dallas, US)",
            "cloudflare",
            &metrics,
        )
        .unwrap();

    let rows = store.fetch_all().unwrap();
    assert_eq!(rows[0].down_min_mbps, Some(284.12));
    assert_eq!(rows[0].down_max_mbps, Some(338.45));
    assert_eq!(rows[0].up_min_mbps, Some(91.25));
    assert_eq!(rows[0].up_max_mbps, Some(104.88));
    assert_eq!(rows[0].download_stream_count, Some(8));
    assert_eq!(rows[0].upload_stream_count, Some(6));

    let csv = render_export(&[&rows[0]], ExportFormat::Csv, false);
    assert!(csv
        .lines()
        .next()
        .unwrap()
        .contains(",upload_mbps,down_min_mbps,down_max_mbps,up_min_mbps,up_max_mbps,down_mb,up_mb,download_stream_count,upload_stream_count,"));
    assert!(csv.contains(",312.55,98.12,284.12,338.45,91.25,104.88,250.0,80.0,8,6,"));

    let json = render_export(&[&rows[0]], ExportFormat::Json, false);
    assert!(json.contains("\"down_min_mbps\": 284.12"));
    assert!(json.contains("\"up_max_mbps\": 104.88"));
    assert!(json.contains("\"download_stream_count\": 8"));
    assert!(json.contains("\"upload_stream_count\": 6"));

    let _ = std::fs::remove_file(&db_path);
}

#[test]
fn test_multi_instance_data_version_delete_and_note_editor() {
    use crate::tui::{
        layout_note_editor_lines, note_editor_backspace, note_editor_delete, note_editor_insert,
        resolve_external_sync_selection,
    };

    // 1. PRAGMA data_version increments on external connection writes & delete returns bool
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("sync.db");
    let store_a = HistoryStore::open(&path).unwrap();
    let store_b = HistoryStore::open(&path).unwrap();

    let v0 = store_a.data_version().unwrap();
    store_a
        .save(
            10.0,
            100.0,
            50.0,
            "ISP",
            "City",
            "203.0.113.1",
            "en0",
            "",
            50.0,
            25.0,
            "SJC",
            "cloudflare",
        )
        .unwrap();
    // Own writes do not bump PRAGMA data_version on the same connection
    assert_eq!(store_a.data_version().unwrap(), v0);

    // External connection write bumps store_a's data_version
    store_b
        .save(
            11.0,
            200.0,
            80.0,
            "ISP",
            "City",
            "203.0.113.1",
            "en0",
            "",
            80.0,
            30.0,
            "SJC",
            "cloudflare",
        )
        .unwrap();
    let v1 = store_a.data_version().unwrap();
    assert_ne!(v1, v0);

    let rows = store_a.fetch_all().unwrap();
    assert_eq!(rows.len(), 2);
    let newest_id = rows[0].id;
    assert!(store_b.delete(newest_id).unwrap());
    // Deleting an already-deleted row returns Ok(false)
    assert!(!store_a.delete(newest_id).unwrap());
    assert_ne!(store_a.data_version().unwrap(), v1);

    // 2. External sync selection policy
    // Parked at row 0 in default ID-desc view follows newly arrived run (#12 > #11)
    assert_eq!(
        resolve_external_sync_selection(&[12, 11, 10], Some(11), 0, false, true),
        (0, false)
    );
    // Scrolled down to #10 stays anchored on #10 when #12 arrives at the top
    assert_eq!(
        resolve_external_sync_selection(&[12, 11, 10], Some(10), 1, false, true),
        (2, false)
    );
    // Inside Run Details viewing #11 stays anchored on #11 even when #12 arrives
    assert_eq!(
        resolve_external_sync_selection(&[12, 11, 10], Some(11), 0, true, true),
        (1, false)
    );
    // Inside Run Details viewing #11 closes modal if #11 was deleted externally
    assert_eq!(
        resolve_external_sync_selection(&[12, 10], Some(11), 0, true, true),
        (0, true)
    );
    // Empty history after deletion closes Detail safely at index 0
    assert_eq!(
        resolve_external_sync_selection(&[], Some(11), 0, true, true),
        (0, true)
    );

    // 3. Mid-line cursor editing & Unicode-safe soft-wrap layout
    let mut buf = String::from("After firmwre update");
    let mut cur = 11usize; // between 'w' and 'r' in "firmwre"
    assert!(note_editor_insert(&mut buf, &mut cur, 'a'));
    assert_eq!(buf, "After firmware update");
    assert_eq!(cur, 12);

    // Delete forward removes 'r', Backspace removes 'a'
    assert!(note_editor_delete(&mut buf, cur));
    assert_eq!(buf, "After firmwae update");
    assert!(note_editor_backspace(&mut buf, &mut cur));
    assert_eq!(buf, "After firmwe update");
    assert_eq!(cur, 11);

    // Unicode multibyte insert + backspace at mid-line cursor
    let mut ubuf = String::from("CAKE ✎ on");
    let mut ucur = 6usize; // right after '✎'
    assert!(note_editor_insert(&mut ubuf, &mut ucur, '!'));
    assert_eq!(ubuf, "CAKE ✎! on");
    assert!(note_editor_backspace(&mut ubuf, &mut ucur));
    assert_eq!(ubuf, "CAKE ✎ on");

    // Soft-wrap preserves exact char indexing & wraps trailing caret onto a fresh line when full
    let (lines, cl, cc) = layout_note_editor_lines("abcdefgh", 8, 8);
    assert_eq!(lines.len(), 2);
    assert_eq!((cl, cc), (1, 0));
    let (lines2, cl2, cc2) = layout_note_editor_lines("hello world test", 7, 10);
    assert_eq!(lines2.len(), 2);
    assert_eq!(lines2[0].iter().collect::<String>(), "hello ");
    assert_eq!(lines2[1].iter().collect::<String>(), "world test");
    assert_eq!((cl2, cc2), (1, 1)); // 'o' in "world"
}

#[test]
fn note_editor_wraps_by_terminal_cells_but_keeps_character_offsets() {
    use crate::tui::layout_note_editor_lines;

    let note = format!("{}END", "界".repeat(34));
    let (lines, row, col) = layout_note_editor_lines(&note, 37, 66);
    assert_eq!(lines[0].len(), 33);
    assert_eq!(lines[1].iter().collect::<String>(), "界END");
    assert_eq!((row, col), (1, 4));

    let (lines, row, col) = layout_note_editor_lines("1234567e\u{301}界", 9, 8);
    assert_eq!(lines[0].iter().collect::<String>(), "1234567e\u{301}");
    assert_eq!((row, col), (1, 0));

    let (_, row, col) = layout_note_editor_lines("界界界界", 4, 8);
    assert_eq!((row, col), (1, 0));

    // The last cell cannot hold a wide glyph. Keep the space on the first row.
    let (lines, row, col) = layout_note_editor_lines("ab 界界界", 4, 8);
    assert_eq!(lines[0].iter().collect::<String>(), "ab ");
    assert_eq!(lines[1].iter().collect::<String>(), "界界界");
    assert_eq!((row, col), (1, 1));
    let (_, row, col) = layout_note_editor_lines("ab 界界界", 4, 9);
    assert_eq!((row, col), (0, 4));
}

#[test]
fn note_editor_wraps_a_grapheme_wider_than_the_row() {
    use crate::tui::layout_note_editor_lines;

    // The viramas join 11 consonants into a single grapheme.
    let note = format!("{}क", "क\u{094d}".repeat(10));
    let (lines, row, col) = layout_note_editor_lines(&note, note.chars().count(), 8);
    assert_eq!(lines, [note.chars().collect::<Vec<_>>(), vec![]]);
    assert_eq!((row, col), (1, 0));
}

#[test]
fn wrap_text_lines_wraps_and_ellipsizes_by_terminal_cells() {
    use crate::tui::wrap_text_lines;
    use ratatui::text::Span;

    // 34 wide CJK chars (68 cells) + "END" (3 cells) at Run Details 80x24 budget (50 cells).
    let note = format!("{}END", "界".repeat(34));
    let wrapped = wrap_text_lines(&note, 50, 2, true);
    assert_eq!(wrapped.len(), 2);
    assert_eq!(wrapped[0], "界".repeat(25));
    assert_eq!(wrapped[1], format!("{}END", "界".repeat(9)));
    assert!(wrapped.iter().all(|l| Span::raw(l.as_str()).width() <= 50));

    // Combining accent stays attached to its base char and counts as 1 cell.
    let accent = wrap_text_lines("1234567e\u{301}界", 8, 2, false);
    assert_eq!(accent, vec!["1234567e\u{301}", "界"]);

    // Truncated wide line keeps ellipsis strictly inside max_w terminal cells.
    let long_cjk = "界".repeat(30);
    let truncated = wrap_text_lines(&long_cjk, 10, 2, true);
    assert_eq!(truncated.len(), 2);
    assert_eq!(truncated[0], "界".repeat(5));
    assert_eq!(truncated[1], format!("{}...", "界".repeat(3)));
    assert!(truncated
        .iter()
        .all(|l| Span::raw(l.as_str()).width() <= 10));

    // Oversized single grapheme (Indic virama conjunct) advances without hanging,
    // and trailing words still land on the next line.
    let conjunct = format!("{}क END", "क\u{094d}".repeat(10));
    let indic = wrap_text_lines(&conjunct, 8, 3, false);
    assert_eq!(indic.len(), 2);
    assert_eq!(indic[0], format!("{}क", "क\u{094d}".repeat(10)));
    assert_eq!(indic[1], "END");

    // Word boundary wrapping respects display cells.
    let mixed = wrap_text_lines("ab 界界界", 8, 2, false);
    assert_eq!(mixed, vec!["ab", "界界界"]);
}

#[test]
fn test_compare_resolution_deltas_privacy_and_formats() {
    use crate::cli::{run_cli_compare, CliArgs};
    use crate::compare::{
        build_comparison, render_compare_json, render_compare_markdown, render_compare_pretty,
        resolve_compare_pair, DeltaSentiment,
    };
    use crate::constants::SpeedUnit;
    use crate::history::{DelayMetrics, HistoryStore};
    use clap::Parser;

    // 1. CLI argument parsing variants
    let c0 = CliArgs::try_parse_from(["blip", "--compare"]).unwrap();
    assert_eq!(c0.compare, Some(vec![]));
    let c1 = CliArgs::try_parse_from(["blip", "--compare", "42"]).unwrap();
    assert_eq!(c1.compare, Some(vec!["42".to_string()]));
    let c2 = CliArgs::try_parse_from(["blip", "--compare", "prev", "latest", "--md"]).unwrap();
    assert_eq!(
        c2.compare,
        Some(vec!["prev".to_string(), "latest".to_string()])
    );
    assert!(c2.md);

    // 2. Build temp SQLite history with two contrasting runs
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("compare.db");
    let store = HistoryStore::open(&db_path).unwrap();

    store
        .save_with_metrics(
            24.0,
            120.0,
            40.0,
            "Acme Fiber (AS64500)",
            "Austin, US",
            "198.51.100.10",
            "Wi-Fi (en0)",
            "wg0",
            120.0,
            40.0,
            "DFW (Dallas, US)",
            "cloudflare",
            &DelayMetrics {
                jitter_ms: Some(6.0),
                packet_loss_pct: Some(1.0),
                down_latency_ms: Some(144.0),
                up_latency_ms: Some(104.0),
                down_lat_p95_ms: Some(180.0),
                up_lat_p95_ms: Some(130.0),
                diagnosis: Some("Likely local (Wi-Fi/router)".to_string()),
                note: Some("desk Wi-Fi before CAKE".to_string()),
                down_min_mbps: Some(105.0),
                down_max_mbps: Some(135.0),
                up_min_mbps: Some(34.0),
                up_max_mbps: Some(44.0),
                download_stream_count: Some(4),
                upload_stream_count: Some(2),
                ..Default::default()
            },
        )
        .unwrap();

    store
        .save_with_metrics(
            12.0,
            480.0,
            96.0,
            "Acme Fiber (AS64500)",
            "Austin, US",
            "198.51.100.20",
            "Ethernet (en7)",
            "",
            480.0,
            96.0,
            "IAH (Houston, US)",
            "hetzner-nbg1",
            &DelayMetrics {
                jitter_ms: Some(1.2),
                packet_loss_pct: Some(0.0),
                down_latency_ms: Some(14.0),
                up_latency_ms: Some(15.0),
                down_lat_p95_ms: Some(18.0),
                up_lat_p95_ms: Some(19.0),
                diagnosis: Some("Clean".to_string()),
                note: Some("Ethernet + CAKE 480/95".to_string()),
                down_min_mbps: Some(465.0),
                down_max_mbps: Some(492.0),
                up_min_mbps: Some(92.0),
                up_max_mbps: Some(99.0),
                download_stream_count: Some(8),
                upload_stream_count: Some(4),
                ..Default::default()
            },
        )
        .unwrap();

    let rows = store.fetch_all().unwrap();
    let id_b = rows[0].id;
    let id_a = rows[1].id;
    let refs: Vec<_> = rows.iter().collect();

    // 3. Pair resolution: empty -> prev vs latest, single -> A vs latest, explicit -> A vs B
    let (ra, rb) = resolve_compare_pair(&refs, &[]).unwrap();
    assert_eq!((ra.id, rb.id), (id_a, id_b));

    let (ra1, rb1) = resolve_compare_pair(&refs, &[format!("#{id_a}")]).unwrap();
    assert_eq!((ra1.id, rb1.id), (id_a, id_b));

    let (ra2, rb2) =
        resolve_compare_pair(&refs, &["latest".to_string(), "prev".to_string()]).unwrap();
    assert_eq!((ra2.id, rb2.id), (id_b, id_a));

    assert!(resolve_compare_pair(&refs, &[id_b.to_string(), id_b.to_string()]).is_err());
    assert!(resolve_compare_pair(&refs, &["99999".to_string()]).is_err());
    assert!(resolve_compare_pair(&refs[..1], &[]).is_err());

    // 4. Deltas, sentiments, App Readiness & environment diff
    let report = build_comparison(ra, rb, false, SpeedUnit::Mbps);
    assert_eq!(report.deltas.download_mbps.delta, Some(360.0));
    assert_eq!(report.deltas.download_mbps.pct, Some(300.0));
    assert_eq!(
        report.deltas.download_mbps.sentiment,
        DeltaSentiment::Better
    );
    assert_eq!(report.deltas.ping_ms.delta, Some(-12.0));
    assert_eq!(report.deltas.ping_ms.sentiment, DeltaSentiment::Better);
    assert_eq!(report.deltas.score_baseline.as_deref(), Some("C"));
    assert_eq!(report.deltas.score_target.as_deref(), Some("A+"));
    assert_eq!(report.deltas.score_sentiment, DeltaSentiment::Better);
    assert!(report.suitability.iter().any(|s| s.changed));
    assert!(report.env_diffs.iter().any(|e| e.field == "Interface"));
    assert!(report.env_diffs.iter().any(|e| e.field == "Server"));

    let md = render_compare_markdown(&report);
    assert!(md.contains("desk Wi-Fi before CAKE"));
    assert!(md.contains("Ethernet + CAKE 480/95"));
    assert!(md.contains("+360.00 Mbps (+300.0%)"));
    assert!(md.contains("C -> A+ (improved)"));

    let pretty = render_compare_pretty(&report, true, "default");
    assert!(pretty.contains("COMPARE"));
    assert!(pretty.contains("Environment Changes"));

    // 5. Privacy Mode keeps the same changed environment fields present as non-privacy mode,
    //    redacting ISP, IP, Edge, VPN, and Server values across JSON/MD/Pretty/TUI while
    //    keeping notes and interface media type (Wi-Fi -> Ethernet) visible.
    let priv_report = build_comparison(ra, rb, true, SpeedUnit::Mbps);
    assert_eq!(priv_report.env_diffs.len(), report.env_diffs.len());
    assert!(priv_report.env_diffs.iter().any(|e| e.field == "Interface"));
    assert!(priv_report.env_diffs.iter().any(|e| e.field == "VPN"));

    let priv_json = render_compare_json(&priv_report);
    let parsed: serde_json::Value = serde_json::from_str(&priv_json).unwrap();
    assert_eq!(parsed["privacy_mode"], true);
    assert!(parsed["baseline"]["ip"].is_null());
    assert!(parsed["baseline"]["isp"].is_null());
    assert!(parsed["baseline"]["edge"].is_null());
    assert!(parsed["baseline"]["vpn"].is_null());
    assert!(parsed["baseline"]["server"].is_null());
    assert_eq!(parsed["baseline"]["iface"], "Wi-Fi");
    assert_eq!(parsed["target"]["iface"], "Ethernet");
    assert_eq!(parsed["baseline"]["note"], "desk Wi-Fi before CAKE");
    let env_json = parsed["environment_diff"].as_array().unwrap();
    assert_eq!(env_json.len(), report.env_diffs.len());
    let iface_entry = env_json.iter().find(|e| e["field"] == "Interface").unwrap();
    assert_eq!(iface_entry["baseline"], "Wi-Fi");
    assert_eq!(iface_entry["target"], "Ethernet");
    let vpn_entry = env_json.iter().find(|e| e["field"] == "VPN").unwrap();
    assert!(vpn_entry["baseline"].is_null());
    assert!(vpn_entry["target"].is_null());

    let priv_md = render_compare_markdown(&priv_report);
    let priv_pretty = render_compare_pretty(&priv_report, true, "default");
    for secret in [
        "198.51.100.10",
        "198.51.100.20",
        "Acme Fiber",
        "wg0",
        "DFW",
        "hetzner-nbg1",
    ] {
        assert!(!priv_json.contains(secret), "JSON leaked {secret}");
        assert!(!priv_md.contains(secret), "Markdown leaked {secret}");
        assert!(
            !priv_pretty.contains(secret),
            "Pretty output leaked {secret}"
        );
    }
    assert!(priv_md.contains("`******`"));
    assert!(priv_md.contains("Wi-Fi (`******`)"));
    assert!(priv_md.contains("desk Wi-Fi before CAKE"));
    assert!(priv_md.contains("Ethernet + CAKE 480/95"));

    // 6. CLI runner exit codes
    assert_eq!(
        run_cli_compare(
            &[],
            false,
            &db_path,
            true,
            false,
            true,
            "default",
            None,
            None
        ),
        0
    );
    assert_eq!(
        run_cli_compare(
            &[],
            true,
            &db_path,
            false,
            true,
            true,
            "default",
            None,
            None
        ),
        0
    );
    assert_eq!(
        run_cli_compare(
            &["99999".to_string()],
            false,
            &db_path,
            true,
            false,
            true,
            "default",
            None,
            None
        ),
        1
    );
}

#[test]
fn test_tui_compare_pair_and_step_helpers() {
    use crate::tui::{
        apply_compare_space, compute_compare_viewport, resolve_tui_compare_ids,
        step_compare_target, CompareSpaceAction,
    };

    // 0. Compare modal row cursor + viewport auto-scroll helper:
    //    Lines: 0=hdr, 1=rule, 2=TestedAt, 3=spacer, 4=THROUGHPUT, 5=Down, 6=Up,
    //           7=spacer, 8=LATENCY, 9=Ping, 10=rule, 11=CHANGES, 12=Edge
    let sel_lines = [(2, false), (5, true), (6, false), (9, true), (12, true)];
    // Body height 6 => max_scroll = 7
    assert_eq!(compute_compare_viewport(0, 0, &sel_lines, 13, 6), (0, 0));
    // Moving down to cursor 2 (line 6) scrolls just enough to reveal line 6
    assert_eq!(compute_compare_viewport(2, 0, &sel_lines, 13, 6), (2, 1));
    // Moving down to cursor 3 (line 9) scrolls to 4
    assert_eq!(compute_compare_viewport(3, 1, &sel_lines, 13, 6), (3, 4));
    // Moving down to last row (cursor 4, line 12) or clamping End (usize::MAX) hits max_scroll=7
    assert_eq!(
        compute_compare_viewport(usize::MAX, 4, &sel_lines, 13, 6),
        (4, 7)
    );
    // Moving up to cursor 1 (line 5, has_header_above=true) pulls scroll to 4 so THROUGHPUT shows
    assert_eq!(compute_compare_viewport(1, 7, &sel_lines, 13, 6), (1, 4));
    // Moving back up to cursor 0 returns scroll to 0 (header visible)
    assert_eq!(compute_compare_viewport(0, 4, &sel_lines, 13, 6), (0, 0));

    // 1. Two-tap [Space] selection flow:
    //    - First Space selects baseline A
    //    - Space on same row clears selection
    //    - Space on another row opens compare(A, B) while keeping baseline A selected
    let mut base: Option<i64> = None;
    assert_eq!(
        apply_compare_space(&mut base, 41),
        CompareSpaceAction::Selected(41)
    );
    assert_eq!(base, Some(41));
    assert_eq!(
        apply_compare_space(&mut base, 41),
        CompareSpaceAction::Cleared(41)
    );
    assert_eq!(base, None);
    assert_eq!(
        apply_compare_space(&mut base, 41),
        CompareSpaceAction::Selected(41)
    );
    assert_eq!(
        apply_compare_space(&mut base, 42),
        CompareSpaceAction::OpenCompare(41, 42)
    );
    assert_eq!(base, Some(41));

    // Newest-first visible IDs: [42, 41, 40]
    let vis = [42, 41, 40];

    // Unpinned at latest (#42): defaults to previous (#41) vs selected (#42)
    assert_eq!(resolve_tui_compare_ids(&vis, 0, None), Some((41, 42)));
    // Unpinned at oldest (#40): pairs (#40, #41)
    assert_eq!(resolve_tui_compare_ids(&vis, 2, None), Some((40, 41)));
    // Pinned baseline #40 while viewing #42: compares #40 vs #42
    assert_eq!(resolve_tui_compare_ids(&vis, 0, Some(40)), Some((40, 42)));
    // Pinned baseline equals selected (#42): falls back to adjacent run
    assert_eq!(resolve_tui_compare_ids(&vis, 0, Some(42)), Some((41, 42)));
    // Fewer than 2 runs -> None
    assert_eq!(resolve_tui_compare_ids(&[42], 0, None), None);

    // Stepping Target B cycles through visible IDs while skipping Baseline A (#40)
    assert_eq!(step_compare_target(&vis, 40, 42, true), Some(41));
    assert_eq!(step_compare_target(&vis, 40, 41, true), Some(42));
    assert_eq!(step_compare_target(&vis, 40, 42, false), Some(41));
    assert_eq!(step_compare_target(&[40], 40, 40, true), None);

    // Calculation consistency edge cases:
    // - Rounding consistency (displayed B - displayed A == displayed Delta)
    // - Non-zero 0.2 ms bloat difference is never marked Same while printing +0.2 ms
    // - Empty stored bufferbloat_grade falls back to computed score instead of rank F
    // - Time span formatting
    use crate::compare::{
        build_comparison, format_ms_delta, format_time_span_delta, DeltaSentiment,
    };
    use crate::constants::SpeedUnit;
    use crate::history::HistoryRow;
    let make_row =
        |id: i64, tested_at: &str, ping: f64, down_lat: f64, grade: Option<&str>| HistoryRow {
            id,
            tested_at: tested_at.to_string(),
            ping_ms: ping,
            download_mbps: 100.0,
            upload_mbps: 50.0,
            isp: String::new(),
            location: String::new(),
            ip: String::new(),
            ip_v6: String::new(),
            iface: String::new(),
            vpn: String::new(),
            down_mb: 50.0,
            up_mb: 25.0,
            edge: String::new(),
            server: "cloudflare".to_string(),
            jitter_ms: Some(1.0),
            packet_loss_pct: Some(0.0),
            ping_min_ms: None,
            ping_max_ms: None,
            loss_source: None,
            down_latency_ms: Some(down_lat),
            up_latency_ms: Some(down_lat),
            bufferbloat_grade: grade.map(ToString::to_string),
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
            note: String::new(),
            down_min_mbps: None,
            down_max_mbps: None,
            up_min_mbps: None,
            up_max_mbps: None,
            download_stream_count: None,
            upload_stream_count: None,
        };
    let r1 = make_row(1, "2026-12-30 14:00", 14.14, 16.0, Some(""));
    let r2 = make_row(2, "2026-12-30 16:15", 14.26, 16.4, None);
    let cmp = build_comparison(&r1, &r2, false, SpeedUnit::Mbps);
    // Displayed ping is 14.1 vs 14.3 -> delta MUST be +0.2 (not +0.1 from raw 0.12)
    assert_eq!(cmp.deltas.ping_ms.baseline, Some(14.1));
    assert_eq!(cmp.deltas.ping_ms.target, Some(14.3));
    assert_eq!(cmp.deltas.ping_ms.delta, Some(0.2));
    assert_eq!(cmp.deltas.ping_ms.sentiment, DeltaSentiment::Worse);
    // 0.4 ms loaded latency increase is Worse (matches displayed +0.4 ms)
    assert_eq!(
        cmp.deltas.down_loaded_med_ms.sentiment,
        DeltaSentiment::Worse
    );
    assert!(format_ms_delta(&cmp.deltas.down_loaded_med_ms).starts_with("+0.4 ms"));
    // Empty bufferbloat_grade fell back to computed A+ (not F)
    assert_eq!(cmp.deltas.score_baseline.as_deref(), Some("A+"));
    assert_eq!(cmp.deltas.score_target.as_deref(), Some("A+"));
    assert_eq!(cmp.deltas.score_sentiment, DeltaSentiment::Same);
    assert_eq!(
        format_time_span_delta("2026-12-30 14:00", "2026-12-30 16:15"),
        "+2h 15m"
    );
    assert_eq!(
        format_time_span_delta("2026-12-30 16:15", "2026-12-30 14:00"),
        "-2h 15m"
    );
}

#[test]
fn test_release_notes_highlights_and_markdown_cleanup() {
    use crate::update::{
        extract_highlights_section, format_notes_plain_line, has_details_beyond_highlights,
        strip_markdown_links,
    };

    let sample = "\
### Highlights
- **Fast uploads:** Better multi-gigabit ramp.
- **Run notes (`[N]`):** Edit and copy notes cleanly.

### Added
- Detailed bullet ([#54](https://github.com/picogeeks/blip/issues/54)).
";

    let hi = extract_highlights_section(sample).expect("highlights found");
    assert!(hi.contains("**Fast uploads:**"));
    assert!(!hi.contains("Detailed bullet"));
    assert!(has_details_beyond_highlights(sample));

    let hi_only = "### Highlights\n- Just one highlight\n";
    assert_eq!(
        extract_highlights_section(hi_only).as_deref(),
        Some("- Just one highlight")
    );
    assert!(!has_details_beyond_highlights(hi_only));

    let no_hi = "### Added\n- Legacy release without highlights\n";
    assert_eq!(extract_highlights_section(no_hi), None);
    assert!(!has_details_beyond_highlights(no_hi));

    // Preserves TUI key hints like [G]/[N] while stripping full http(s) markdown links
    assert_eq!(
        strip_markdown_links(
            "Overhauled [G] Picker ([#55](https://github.com/picogeeks/blip/issues/55)) and [N] notes"
        ),
        "Overhauled [G] Picker (#55) and [N] notes"
    );

    let plain = format_notes_plain_line(
        "- **Built-in `blip --serve`:** Added server ([#57](https://github.com/picogeeks/blip/issues/57))",
    );
    assert!(!plain.contains("**"));
    assert!(!plain.contains('`'));
    assert!(!plain.contains("https://"));
    assert!(plain.contains("Built-in blip --serve: Added server (#57)"));
}

#[test]
fn test_export_rendered_markdown_preview_and_column_fitting() {
    use crate::export::{render_export, ExportFormat};
    use crate::history::HistoryRow;
    use crate::theme::TuiColors;
    use crate::tui::{fit_md_table_widths, render_markdown_export_preview, split_md_table_cells};

    // 1. Escaped pipes and privacy backticks parse cleanly
    let cells = split_md_table_cells("| 7 | `******` | a \\| b | Clean |");
    assert_eq!(cells, vec!["7", "******", "a | b", "Clean"]);

    // 2. Column fitting shrinks wide text columns first to stay within max_w
    let headers: Vec<String> = vec!["#", "Down", "ISP & Edge", "Note"]
        .into_iter()
        .map(String::from)
        .collect();
    let widths = fit_md_table_widths(&[2, 11, 30, 30], &headers, 45, 1);
    let total: usize = widths.iter().sum::<usize>() + 3;
    assert!(total <= 45, "total={total} exceeded max_w=45: {widths:?}");
    assert_eq!(widths[0], 2);
    assert_eq!(widths[1], 11);

    // 3. Rendered preview strips raw Markdown syntax while preserving aligned data rows
    let row = HistoryRow {
        id: 12,
        tested_at: "2026-12-28 20:00".to_string(),
        ping_ms: 11.4,
        download_mbps: 312.55,
        upload_mbps: 148.20,
        isp: "Sonic Fiber".to_string(),
        location: "San Francisco, US".to_string(),
        ip: "203.0.113.42".to_string(),
        ip_v6: String::new(),
        iface: "en0".to_string(),
        vpn: String::new(),
        down_mb: 250.0,
        up_mb: 118.0,
        edge: "SJC".to_string(),
        server: "cloudflare".to_string(),
        jitter_ms: Some(1.8),
        packet_loss_pct: Some(0.0),
        ping_min_ms: None,
        ping_max_ms: None,
        loss_source: Some("udp".to_string()),
        down_latency_ms: Some(15.2),
        up_latency_ms: Some(18.6),
        bufferbloat_grade: Some("A".to_string()),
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
        diagnosis: Some("Clean — no lag".to_string()),
        note: "Fiber baseline".to_string(),
        down_min_mbps: None,
        down_max_mbps: None,
        up_min_mbps: None,
        up_max_mbps: None,
        download_stream_count: Some(8),
        upload_stream_count: Some(6),
    };
    let raw_md = render_export(&[&row], ExportFormat::Markdown, false);
    let colors = TuiColors::from_theme("default", false);
    let rendered = render_markdown_export_preview(&raw_md, 112, 400, &colors);
    let rendered_text: String = rendered
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered_text.contains("blip Speed Test Export"));
    assert!(rendered_text.contains("312.55 Mbps"));
    assert!(rendered_text.contains("Fiber basel"));
    assert!(!rendered_text.contains("| :---: |"));
    assert!(!rendered_text.contains("**Exported:**"));
    for line in rendered_text.lines() {
        assert!(
            line.chars().count() <= 112,
            "Rendered line overflowed 112 cols ({}): {line}",
            line.chars().count()
        );
    }

    let rendered_wide = render_markdown_export_preview(&raw_md, 128, 400, &colors);
    let wide_text: String = rendered_wide
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(wide_text.contains("Fiber baseline"));
}

#[test]
fn test_help_modal_tab_scoped_fuzzy_search() {
    use crate::tui::{help_tab_match_counts, match_help_row};

    // "copy" matches Keys rows (Export, Note, Update) with 0 false-positive Tips hits
    let [k_copy, m_copy, t_copy] = help_tab_match_counts("copy");
    assert!(
        k_copy >= 4,
        "expected >=4 Keys matches for copy, got {k_copy}"
    );
    assert_eq!(m_copy, 0);
    assert_eq!(t_copy, 0);

    // "blt" (fuzzy subsequence -> bloat/Bufferbloat) matches across Keys, Metrics, and Tips & CLI
    // without falsely jumping across unrelated words ("stability", "probes lost", "troubleshoot").
    let [k_blt, m_blt, t_blt] = help_tab_match_counts("blt");
    assert!(
        k_blt >= 3,
        "expected >=3 Keys matches (B, @col:val, fields) for blt, got {k_blt}"
    );
    assert!(m_blt >= 2);
    assert_eq!(t_blt, 2);
    assert!(match_help_row(
        "blt",
        "B",
        "Bufferbloat soak test",
        "bloat gateway loaded latency soak"
    )
    .is_some());
    assert!(match_help_row(
        "blt",
        "Jitter",
        "Bounce between pings.",
        "stability variance"
    )
    .is_none());
    assert!(match_help_row(
        "note",
        "[G] Servers",
        "/ Filter  o/O RTT  F Fastest  */P Pin  V Trusted  A/E/D Custom  ^R Refresh",
        "server picker sort rtt pin favorite custom registry"
    )
    .is_none());

    // "ca cert" matches Tips & CLI (--ca-cert) cleanly
    let [k_ca, m_ca, t_ca] = help_tab_match_counts("ca cert");
    assert_eq!(k_ca, 0);
    assert_eq!(m_ca, 0);
    assert_eq!(t_ca, 1);

    // "speed range" matches Metrics cleanly
    let [_, m_rng, _] = help_tab_match_counts("speed range");
    assert_eq!(m_rng, 1);

    // Highlight positions match exact character offsets
    let (p1, p2) =
        match_help_row("copy", "[N] Note", "Ctrl+Y Copy  Enter Save", "clipboard").unwrap();
    assert!(p1.is_empty());
    assert_eq!(p2, vec![7, 8, 9, 10]);

    // Gibberish returns 0 across all tabs
    assert_eq!(help_tab_match_counts("qzxzq"), [0, 0, 0]);
}

#[test]
fn test_spotlight_triggers_scopes_and_fuzzy_ranking() {
    use crate::tui::{
        filter_spotlight_entries, is_spotlight_trigger, SpotlightAction, SpotlightEntry,
        SpotlightKind, SpotlightScope,
    };
    use crossterm::event::{KeyCode, KeyModifiers};

    // Triggers: Ctrl+K, Ctrl+P, Ctrl+/ (including xterm Ctrl+_ and raw \x1f)
    assert!(is_spotlight_trigger(
        KeyCode::Char('k'),
        KeyModifiers::CONTROL
    ));
    assert!(is_spotlight_trigger(
        KeyCode::Char('K'),
        KeyModifiers::CONTROL
    ));
    assert!(is_spotlight_trigger(
        KeyCode::Char('p'),
        KeyModifiers::CONTROL
    ));
    assert!(is_spotlight_trigger(
        KeyCode::Char('/'),
        KeyModifiers::CONTROL
    ));
    assert!(is_spotlight_trigger(
        KeyCode::Char('7'),
        KeyModifiers::CONTROL
    ));
    assert!(is_spotlight_trigger(
        KeyCode::Char('_'),
        KeyModifiers::CONTROL
    ));
    assert!(is_spotlight_trigger(
        KeyCode::Char('\x1f'),
        KeyModifiers::NONE
    ));
    // Non-triggers
    assert!(!is_spotlight_trigger(
        KeyCode::Char('k'),
        KeyModifiers::NONE
    ));
    assert!(!is_spotlight_trigger(
        KeyCode::Char('p'),
        KeyModifiers::NONE
    ));
    assert!(!is_spotlight_trigger(
        KeyCode::Char('/'),
        KeyModifiers::NONE
    ));
    assert!(!is_spotlight_trigger(
        KeyCode::Char('f'),
        KeyModifiers::CONTROL
    ));
    assert!(!is_spotlight_trigger(
        KeyCode::Char('u'),
        KeyModifiers::CONTROL
    ));

    // Scope round-trip cycling
    let mut sc = SpotlightScope::All;
    for _ in 0..6 {
        sc = sc.next();
    }
    assert_eq!(sc, SpotlightScope::All);
    assert_eq!(SpotlightScope::All.prev(), SpotlightScope::Help);

    let sample_entries = || {
        vec![
            SpotlightEntry {
                kind: SpotlightKind::Action,
                title: "Run Speed Test".to_string(),
                right: "[R]".to_string(),
                preview: "Start multi-stream speed test".to_string(),
                keywords: "start test benchmark".to_string(),
                action: SpotlightAction::RunSpeedTest,
                quick_action: true,
                disabled_reason: None,
                is_active: false,
            },
            SpotlightEntry {
                kind: SpotlightKind::Action,
                title: "Export as Markdown (Rendered)".to_string(),
                right: "[E] -> M".to_string(),
                preview: "Open styled Markdown table".to_string(),
                keywords: "export markdown md rendered".to_string(),
                action: SpotlightAction::OpenExport(Some(crate::export::ExportFormat::Markdown)),
                quick_action: false,
                disabled_reason: None,
                is_active: false,
            },
            SpotlightEntry {
                kind: SpotlightKind::Setting,
                title: "Theme: gruvbox".to_string(),
                right: "[C] cycle".to_string(),
                preview: "Live-preview palette".to_string(),
                keywords: "theme color palette gruvbox".to_string(),
                action: SpotlightAction::SetTheme("gruvbox"),
                quick_action: false,
                disabled_reason: None,
                is_active: false,
            },
            SpotlightEntry {
                kind: SpotlightKind::Server,
                title: "Hetzner Helsinki".to_string(),
                right: "10G · 38 ms".to_string(),
                preview: "Helsinki, FI · Verified".to_string(),
                keywords: "server hetzner helsinki fi 10g".to_string(),
                action: SpotlightAction::SelectServer("hetzner-hel".to_string()),
                quick_action: false,
                disabled_reason: None,
                is_active: false,
            },
            SpotlightEntry {
                kind: SpotlightKind::Run,
                title: "#168 · 914M↓ 462M↑ · A+ · \"Fiber baseline\"".to_string(),
                right: "2026-12-28 21:40".to_string(),
                preview: "Server: Cloudflare · Ping: 11.2 ms".to_string(),
                keywords: "run #168 168 a+ fiber baseline cloudflare".to_string(),
                action: SpotlightAction::OpenRunDetail(168),
                quick_action: false,
                disabled_reason: None,
                is_active: false,
            },
            SpotlightEntry {
                kind: SpotlightKind::Help,
                title: "Bufferbloat +Δ".to_string(),
                right: "Metrics [?]".to_string(),
                preview: "Loaded Latency minus Idle Ping".to_string(),
                keywords: "help bloat latency grade".to_string(),
                action: SpotlightAction::OpenHelp {
                    tab: 1,
                    query: Some("Bufferbloat +Δ".to_string()),
                },
                quick_action: false,
                disabled_reason: None,
                is_active: false,
            },
        ]
    };

    // Empty query in All scope shows curated Quick Actions only
    let (eff, quick) = filter_spotlight_entries(sample_entries(), "", SpotlightScope::All);
    assert_eq!(eff, SpotlightScope::All);
    assert_eq!(quick.len(), 1);
    assert_eq!(quick[0].entry.title, "Run Speed Test");

    // Prefix ">" includes Actions + Settings only
    let (eff_act, act_hits) = filter_spotlight_entries(sample_entries(), ">", SpotlightScope::All);
    assert_eq!(eff_act, SpotlightScope::Action);
    assert_eq!(act_hits.len(), 3);

    // Prefix "@" scopes to Servers only
    let (eff_srv, srv_hits) =
        filter_spotlight_entries(sample_entries(), "@hetz", SpotlightScope::All);
    assert_eq!(eff_srv, SpotlightScope::Server);
    assert_eq!(srv_hits.len(), 1);
    assert_eq!(srv_hits[0].entry.title, "Hetzner Helsinki");
    assert_eq!(srv_hits[0].title_hl, vec![0, 1, 2, 3]);

    // Prefix "#" scopes to Runs only
    let (eff_run, run_hits) =
        filter_spotlight_entries(sample_entries(), "#fiber", SpotlightScope::All);
    assert_eq!(eff_run, SpotlightScope::Run);
    assert_eq!(run_hits.len(), 1);
    assert_eq!(
        run_hits[0].entry.action,
        SpotlightAction::OpenRunDetail(168)
    );

    // Prefix "?" scopes to Help only and supports fuzzy subsequence "blt" -> bloat
    let (eff_hlp, hlp_hits) =
        filter_spotlight_entries(sample_entries(), "?blt", SpotlightScope::All);
    assert_eq!(eff_hlp, SpotlightScope::Help);
    assert_eq!(hlp_hits.len(), 1);
    assert_eq!(hlp_hits[0].entry.title, "Bufferbloat +Δ");

    // Multi-word AND across title + keywords: "theme gruv" -> Theme: gruvbox
    let (_, theme_hits) =
        filter_spotlight_entries(sample_entries(), "theme gruv", SpotlightScope::All);
    assert_eq!(theme_hits.len(), 1);
    assert_eq!(
        theme_hits[0].entry.action,
        SpotlightAction::SetTheme("gruvbox")
    );

    // Multi-word AND: "export md" -> Export as Markdown
    let (_, md_hits) = filter_spotlight_entries(sample_entries(), "export md", SpotlightScope::All);
    assert_eq!(md_hits.len(), 1);
    assert_eq!(md_hits[0].entry.title, "Export as Markdown (Rendered)");

    // Gibberish returns zero matches
    let (_, none) = filter_spotlight_entries(sample_entries(), "qzxzq", SpotlightScope::All);
    assert!(none.is_empty());

    // Stay-open vs auto-close classification: tuning/config actions stay open; launch/navigation close
    assert!(SpotlightAction::SetTheme("dracula").keeps_spotlight_open());
    assert!(SpotlightAction::TogglePrivacy.keeps_spotlight_open());
    assert!(SpotlightAction::SelectServer("hetzner-hel".to_string()).keeps_spotlight_open());
    assert!(SpotlightAction::SetWeight(1).keeps_spotlight_open());
    assert!(SpotlightAction::SetGlyphs("nerd").keeps_spotlight_open());
    assert!(!SpotlightAction::RunSpeedTest.keeps_spotlight_open());
    assert!(!SpotlightAction::OpenRunDetail(168).keeps_spotlight_open());
    assert!(!SpotlightAction::OpenExport(None).keeps_spotlight_open());
    assert!(!SpotlightAction::Quit.keeps_spotlight_open());
}

#[test]
fn test_compare_modal_rendered_matrix_and_interactions() {
    use crate::history::{DelayMetrics, HistoryStore};
    use crate::theme::TuiColors;
    use crate::tui::BlipTuiApp;
    use crossterm::event::KeyCode;
    use ratatui::buffer::Buffer;
    use ratatui::style::{Color, Modifier};

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("compare_tui.db");
    let store = HistoryStore::open(&db).unwrap();

    // Helper: extract full text of row `y` from a ratatui Buffer.
    let row_text = |buf: &Buffer, y: u16| -> String {
        let mut s = String::new();
        for x in 0..buf.area.width {
            s.push_str(buf[(x, y)].symbol());
        }
        s
    };
    let find_row_y = |buf: &Buffer, needle: &str| -> Option<u16> {
        (0..buf.area.height).find(|&y| row_text(buf, y).contains(needle))
    };
    let find_cell_x = |buf: &Buffer, y: u16, needle: &str| -> Option<u16> {
        let line = row_text(buf, y);
        let byte_idx = line.find(needle)?;
        // Convert byte offset to cell column by scanning rendered cells
        let mut acc = 0usize;
        for x in 0..buf.area.width {
            if acc == byte_idx {
                return Some(x);
            }
            acc += buf[(x, y)].symbol().len();
        }
        None
    };

    // Seed 4 runs in SQLite (stored in order id=1, 2, 3, 4; TUI shows newest-first [4, 3, 2, 1]):
    // Run #1: Baseline — slow Down (100), faster Up (90), higher Ping (30), lower Jitter (1.5),
    //         2.0% loss, severe bloat -> grade F, Wi-Fi (en0), VPN wg0, IP 198.51.100.10, BOM edge
    store
        .save_with_metrics(
            30.0,
            100.0,
            90.0,
            "AlphaISP (AS64501)",
            "Mumbai, IN",
            "198.51.100.10",
            "Wi-Fi (en0)",
            "wg0",
            50.0,
            25.0,
            "BOM",
            "cloudflare",
            &DelayMetrics {
                jitter_ms: Some(1.5),
                packet_loss_pct: Some(2.0),
                down_latency_ms: Some(450.0),
                up_latency_ms: Some(480.0),
                bufferbloat_grade: Some("F".to_string()),
                down_lat_p95_ms: Some(500.0),
                up_lat_p95_ms: Some(520.0),
                diagnosis: Some("Severe router bufferbloat".to_string()),
                note: Some("before SQM".to_string()),
                down_min_mbps: Some(90.0),
                down_max_mbps: Some(110.0),
                up_min_mbps: Some(85.0),
                up_max_mbps: Some(95.0),
                download_stream_count: Some(4),
                upload_stream_count: Some(4),
                ..Default::default()
            },
        )
        .unwrap();

    // Run #2: Middle — grade C (improves F -> C vs #1), faster Down (250), slower Up (60),
    //         better Ping (15), worse Jitter (4.0), 0.0% loss (better),
    //         Ethernet (en1), no VPN, IP 203.0.113.20, SIN edge
    store
        .save_with_metrics(
            15.0,
            250.0,
            60.0,
            "BetaFiber (AS64502)",
            "Singapore, SG",
            "203.0.113.20",
            "Ethernet (en1)",
            "",
            120.0,
            40.0,
            "SIN",
            "cloudflare",
            &DelayMetrics {
                jitter_ms: Some(4.0),
                packet_loss_pct: Some(0.0),
                down_latency_ms: Some(95.0), // bloat 80ms -> C
                up_latency_ms: Some(95.0),
                bufferbloat_grade: Some("C".to_string()),
                down_lat_p95_ms: Some(110.0),
                up_lat_p95_ms: Some(115.0),
                diagnosis: Some("Moderate queue bloat".to_string()),
                note: Some("after CAKE".to_string()),
                down_min_mbps: Some(240.0),
                down_max_mbps: Some(260.0),
                up_min_mbps: Some(55.0),
                up_max_mbps: Some(65.0),
                download_stream_count: Some(8),
                upload_stream_count: Some(6),
                ..Default::default()
            },
        )
        .unwrap();

    // Run #3: Clean run — grade A+ (vs #4 grade A later)
    store
        .save_with_metrics(
            10.0,
            500.0,
            200.0,
            "BetaFiber (AS64502)",
            "Singapore, SG",
            "203.0.113.20",
            "Ethernet (en1)",
            "",
            200.0,
            100.0,
            "SIN",
            "cloudflare",
            &DelayMetrics {
                jitter_ms: Some(1.5),
                packet_loss_pct: Some(0.0),
                down_latency_ms: Some(12.0), // bloat 2ms -> A+
                up_latency_ms: Some(13.0),
                bufferbloat_grade: Some("A+".to_string()),
                down_lat_p95_ms: Some(15.0),
                up_lat_p95_ms: Some(16.0),
                ..Default::default()
            },
        )
        .unwrap();

    // Run #4: Grade A + download-only (upload=0, up_mb=0, up_latency=None) to test A+ -> A regression & Unknown upload
    store
        .save_with_metrics(
            10.0,
            500.0, // tie on download vs #3!
            0.0,
            "BetaFiber (AS64502)",
            "Singapore, SG",
            "203.0.113.20",
            "Ethernet (en1)",
            "",
            200.0,
            0.0,
            "SIN",
            "cloudflare",
            &DelayMetrics {
                jitter_ms: Some(1.5),       // tie vs #3!
                packet_loss_pct: Some(0.0), // tie vs #3!
                down_latency_ms: Some(20.0),
                up_latency_ms: None,
                bufferbloat_grade: Some("A".to_string()),
                down_lat_p95_ms: Some(25.0),
                ..Default::default()
            },
        )
        .unwrap();
    let (id1, id2, id3, id4) = (1_i64, 2_i64, 3_i64, 4_i64);

    let colors = TuiColors::from_theme("default", false);
    let mut app = BlipTuiApp::new_for_test(db.clone(), false, false, "default").unwrap();
    // Visible rows newest-first: idx 0 = #4, idx 1 = #3, idx 2 = #2, idx 3 = #1

    // --- 1. Two-tap [Space] selection & HISTORY visual feedback ---
    // Move to #1 (idx 3) and press Space -> selects #1 without opening modal
    app.press_key_for_test(KeyCode::Down);
    app.press_key_for_test(KeyCode::Down);
    app.press_key_for_test(KeyCode::Down);
    app.press_key_for_test(KeyCode::Char(' '));
    let (open, base, _, _, sel_idx, _, _) = app.compare_state_for_test();
    assert!(!open);
    assert_eq!(base, Some(id1));
    assert_eq!(sel_idx, 3);

    // Space again on same row cancels selection
    app.press_key_for_test(KeyCode::Char(' '));
    assert_eq!(app.compare_state_for_test().1, None);

    // Select #1 again, move up to #2 (idx 2) and press Space -> opens COMPARE #1 vs #2 immediately!
    app.press_key_for_test(KeyCode::Char(' '));
    app.press_key_for_test(KeyCode::Up);
    let hist_buf = app.render_to_buffer_for_test(110, 32);
    // Verify #1 row shows checkmark ✓ with dark-teal checked background (Indexed(23))
    let y_checked = find_row_y(&hist_buf, "✓").expect("checked row checkmark");
    let x_chk = find_cell_x(&hist_buf, y_checked, "✓").unwrap();
    assert_eq!(hist_buf[(x_chk, y_checked)].fg, colors.down);
    assert_eq!(hist_buf[(x_chk, y_checked)].bg, Color::Indexed(23));

    // Second Space opens Compare #1 vs #2
    app.press_key_for_test(KeyCode::Char(' '));
    let (open, base, a_id, b_id, _, cur, scr) = app.compare_state_for_test();
    assert!(open);
    assert_eq!(base, Some(id1));
    assert_eq!((a_id, b_id), (Some(id1), Some(id2)));
    assert_eq!((cur, scr), (0, 0));

    // --- 2. Scenario A: Full rendered buffer check for #1 (F) vs #2 (C) at 104x34 ---
    // #2 wins: Download, Ping, Loss, Down Loaded, Down p95, Up Loaded, Up p95, Down Bloat, Up Bloat, blip Score (10)
    // #1 wins: Upload (90 > 60), Jitter (1.5 < 4.0) (2)
    let buf = app.render_to_buffer_for_test(104, 34);
    let top_y = find_row_y(&buf, &format!("COMPARE #{id1} vs #{id2}")).expect("modal title");
    let top_line = row_text(&buf, top_y);
    assert!(
        top_line.contains("B wins 10–2"),
        "expected exact 10-2 scoreboard, got: {top_line}"
    );
    // Verify winner badge uses colors.down
    let badge_x = find_cell_x(&buf, top_y, "B wins 10–2").unwrap();
    assert_eq!(buf[(badge_x, top_y)].fg, colors.down);

    // Verify row 0 (Tested At) is visually selected with left gutter ▸ and select_bg!
    let y_tested = find_row_y(&buf, "Tested At").expect("Tested At row");
    let x_gutter = find_cell_x(&buf, y_tested, "▸").expect("cursor gutter ▸ on Tested At");
    assert_eq!(buf[(x_gutter, y_tested)].fg, colors.accent);
    let x_lbl = find_cell_x(&buf, y_tested, "Tested At").unwrap();
    assert_eq!(buf[(x_lbl, y_tested)].bg, colors.select_bg);
    assert_eq!(buf[(x_lbl, y_tested)].fg, colors.select_fg);

    // Download (Better: 100 -> 250, +150 Mbps, ▲ green): Target has ● green bold, Baseline muted, Delta green bold ▲
    let y_down = find_row_y(&buf, "Download").expect("Download row");
    let down_line = row_text(&buf, y_down);
    assert!(down_line.contains("● 250.00 Mbps"), "down: {down_line}");
    assert!(
        down_line.contains("▲ +150.00 Mbps (+150.0%)"),
        "down delta: {down_line}"
    );
    let x_da = find_cell_x(&buf, y_down, "100.00 Mbps").unwrap();
    let x_db = find_cell_x(&buf, y_down, "● 250.00 Mbps").unwrap();
    let x_dd = find_cell_x(&buf, y_down, "▲ +150.00").unwrap();
    assert_eq!(buf[(x_da, y_down)].fg, colors.muted);
    assert_eq!(buf[(x_db, y_down)].fg, colors.down);
    assert!(buf[(x_db, y_down)].modifier.contains(Modifier::BOLD));
    assert_eq!(buf[(x_dd, y_down)].fg, colors.down);
    assert!(buf[(x_dd, y_down)].modifier.contains(Modifier::BOLD));

    // Upload (Worse: 90 -> 60, -30 Mbps, ▼ amber): Baseline has ● green bold, Target amber, Delta amber bold ▼
    let y_up = find_row_y(&buf, "Upload").expect("Upload row");
    let up_line = row_text(&buf, y_up);
    assert!(up_line.contains("● 90.00 Mbps"), "up: {up_line}");
    assert!(
        up_line.contains("▼ -30.00 Mbps (-33.3%)"),
        "up delta: {up_line}"
    );
    let x_ua = find_cell_x(&buf, y_up, "● 90.00 Mbps").unwrap();
    let x_ub = find_cell_x(&buf, y_up, "60.00 Mbps").unwrap();
    let x_ud = find_cell_x(&buf, y_up, "▼ -30.00").unwrap();
    assert_eq!(buf[(x_ua, y_up)].fg, colors.down);
    assert!(buf[(x_ua, y_up)].modifier.contains(Modifier::BOLD));
    assert_eq!(buf[(x_ub, y_up)].fg, colors.warn);
    assert_eq!(buf[(x_ud, y_up)].fg, colors.warn);

    // Idle Ping (Better: 30.0 -> 15.0, -15.0 ms, ▼ green): Lower is better!
    let y_ping = find_row_y(&buf, "Idle Ping").expect("Idle Ping row");
    let ping_line = row_text(&buf, y_ping);
    assert!(ping_line.contains("● 15.0 ms"), "ping: {ping_line}");
    assert!(
        ping_line.contains("▼ -15.0 ms (-50.0%)"),
        "ping delta: {ping_line}"
    );
    let x_pd = find_cell_x(&buf, y_ping, "▼ -15.0 ms").unwrap();
    assert_eq!(buf[(x_pd, y_ping)].fg, colors.down);

    // Jitter (Worse: 1.5 -> 4.0, +2.5 ms, ▲ amber): Higher jitter is worse!
    let y_jit = find_row_y(&buf, "Jitter").expect("Jitter row");
    let jit_line = row_text(&buf, y_jit);
    assert!(jit_line.contains("● 1.5 ms"), "jit: {jit_line}");
    assert!(
        jit_line.contains("▲ +2.5 ms (+166.7%)"),
        "jit delta: {jit_line}"
    );
    let x_ja = find_cell_x(&buf, y_jit, "● 1.5 ms").unwrap();
    let x_jb = find_cell_x(&buf, y_jit, "4.0 ms").unwrap();
    let x_jd = find_cell_x(&buf, y_jit, "▲ +2.5 ms").unwrap();
    assert_eq!(buf[(x_ja, y_jit)].fg, colors.down);
    assert_eq!(buf[(x_jb, y_jit)].fg, colors.warn);
    assert_eq!(buf[(x_jd, y_jit)].fg, colors.warn);

    // Collect unique metric rows containing `●` across top + scrolled views to verify 1:1 scoreboard (10+2=12)
    // Modal at 104x34 has w=98, h=26 -> x=3..101, y=4..30; slice strictly to modal interior (4..100).
    let modal_interior = |b: &Buffer, y: u16| -> String {
        let mut s = String::new();
        for x in 4..100 {
            s.push_str(b[(x, y)].symbol());
        }
        s
    };
    let mut dot_rows = std::collections::BTreeSet::new();
    let collect_dots = |b: &Buffer, set: &mut std::collections::BTreeSet<String>| {
        for y in 5..29 {
            let line = modal_interior(b, y);
            let parts: Vec<&str> = line.split('│').collect();
            if parts.len() == 4 && (parts[1].contains('●') || parts[2].contains('●')) {
                let key = parts[0].trim_matches(|c: char| c == '▸' || c.is_whitespace());
                if !key.is_empty() {
                    set.insert(key.to_string());
                }
            }
        }
    };
    collect_dots(&buf, &mut dot_rows);

    // Scroll down to bring `blip Score` (row 15) into view (modal height is capped at 26 rows)
    app.press_key_for_test(KeyCode::PageDown);
    app.press_key_for_test(KeyCode::PageDown);
    app.press_key_for_test(KeyCode::PageDown);
    let buf_mid = app.render_to_buffer_for_test(104, 34);
    collect_dots(&buf_mid, &mut dot_rows);

    // blip Score (F -> C is Better!): Winner `● C` MUST be colors.down (NOT amber!), Baseline F muted, Delta green!
    let y_sc = find_row_y(&buf_mid, "blip Score").expect("blip Score row after scroll");
    let sc_line = row_text(&buf_mid, y_sc);
    assert!(sc_line.contains("● C"), "score: {sc_line}");
    assert!(sc_line.contains("F → C (better)"), "score delta: {sc_line}");
    let x_sb = find_cell_x(&buf_mid, y_sc, "● C").unwrap();
    let x_sd = find_cell_x(&buf_mid, y_sc, "F → C").unwrap();
    assert_eq!(buf_mid[(x_sb, y_sc)].fg, colors.down);
    assert!(buf_mid[(x_sb, y_sc)].modifier.contains(Modifier::BOLD));
    assert_eq!(buf_mid[(x_sd, y_sc)].fg, colors.down);

    // Verify 1:1 count of visible `●` markers across the whole table matches scoreboard (10 + 2 = 12)!
    assert_eq!(
        dot_rows.len(),
        12,
        "table ● rows must match 10+2=12 exactly, got: {dot_rows:?}"
    );

    // --- 3. Move to CHANGES via [End] and verify baseline accent color + Privacy Mode [P] ---
    app.press_key_for_test(KeyCode::End);
    let buf_end = app.render_to_buffer_for_test(104, 26);
    let y_edge = find_row_y(&buf_end, "Edge").expect("Edge change row visible after End");
    let x_edge_a = find_cell_x(&buf_end, y_edge, "BOM").expect("baseline BOM");
    let x_edge_b = find_cell_x(&buf_end, y_edge, "SIN").expect("target SIN");
    assert_eq!(buf_end[(x_edge_a, y_edge)].fg, colors.accent);
    assert_eq!(buf_end[(x_edge_b, y_edge)].fg, colors.white);

    // Toggle Privacy Mode [P]: CHANGES rows stay visible, zero raw PII leaks, baseline accent, target warn
    app.press_key_for_test(KeyCode::Char('p'));
    let buf_priv = app.render_to_buffer_for_test(104, 26);
    let full_priv: String = (0..buf_priv.area.height)
        .map(|y| row_text(&buf_priv, y))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(full_priv.contains("PRIVACY"));
    assert!(!full_priv.contains("198.51.100.10"));
    assert!(!full_priv.contains("203.0.113.20"));
    assert!(!full_priv.contains("AlphaISP"));
    assert!(!full_priv.contains("BetaFiber"));
    assert!(!full_priv.contains("wg0"));
    assert!(full_priv.contains("Edge"));
    assert!(full_priv.contains("Public IP"));
    assert!(full_priv.contains("Wi-Fi"));
    let y_ip = find_row_y(&buf_priv, "Public IP").expect("redacted Public IP row");
    let ip_line = row_text(&buf_priv, y_ip);
    let arrow_pos = ip_line.find('→').expect("arrow in redacted Public IP");
    // Baseline redacted mask before → is accent; target redacted mask after → is warn
    let x_mask_a = find_cell_x(&buf_priv, y_ip, "░░░.░░░").unwrap();
    assert_eq!(buf_priv[(x_mask_a, y_ip)].fg, colors.accent);
    let after_arrow_x = (0..buf_priv.area.width)
        .find(|&x| {
            let mut acc = 0usize;
            for cx in 0..x {
                acc += buf_priv[(cx, y_ip)].symbol().len();
            }
            acc > arrow_pos && buf_priv[(x, y_ip)].symbol() == "░"
        })
        .expect("redacted target IP cell");
    assert_eq!(buf_priv[(after_arrow_x, y_ip)].fg, colors.warn);
    // Turn Privacy Mode back off
    app.press_key_for_test(KeyCode::Char('p'));

    // --- 4. Swap [S]: #2 vs #1 flips scoreboard to `A wins 10–2` (accent) ---
    app.press_key_for_test(KeyCode::Char('s'));
    let (_, _, sa, sb, _, cur_after_swap, scr_after_swap) = app.compare_state_for_test();
    assert_eq!((sa, sb), (Some(id2), Some(id1)));
    assert_eq!((cur_after_swap, scr_after_swap), (0, 0));
    let buf_swap = app.render_to_buffer_for_test(104, 34);
    let swap_top = row_text(&buf_swap, top_y);
    assert!(
        swap_top.contains("A wins 10–2"),
        "expected flipped A wins 10-2, got: {swap_top}"
    );
    let swap_badge_x = find_cell_x(&buf_swap, top_y, "A wins 10–2").unwrap();
    assert_eq!(buf_swap[(swap_badge_x, top_y)].fg, colors.accent);

    // --- 5. Close Compare [Esc]: keeps baseline #1 checked & parks cursor on #1 (second run after swap) ---
    app.press_key_for_test(KeyCode::Esc);
    let (open, base, a_id, b_id, _, _, _) = app.compare_state_for_test();
    assert!(!open);
    assert_eq!(base, Some(id1));
    assert_eq!((a_id, b_id), (None, None));

    // --- 6. Scenario B: Compare #3 (A+) vs #4 (A, download-only, ties on Down/Ping/Jitter/Loss) ---
    // Clear baseline #1 with Esc in HISTORY, then select #3 (idx 1) and Space on #4 (idx 0)
    app.press_key_for_test(KeyCode::Esc);
    assert_eq!(app.compare_state_for_test().1, None);
    // Move to idx 1 (#3)
    while app.compare_state_for_test().4 > 1 {
        app.press_key_for_test(KeyCode::Up);
    }
    while app.compare_state_for_test().4 < 1 {
        app.press_key_for_test(KeyCode::Down);
    }
    app.press_key_for_test(KeyCode::Char(' ')); // select #3
    app.press_key_for_test(KeyCode::Up); // idx 0 (#4)
    app.press_key_for_test(KeyCode::Char(' ')); // open COMPARE #3 vs #4
    assert_eq!(
        (
            app.compare_state_for_test().2,
            app.compare_state_for_test().3
        ),
        (Some(id3), Some(id4))
    );

    let buf_34 = app.render_to_buffer_for_test(104, 34);
    // Download ties at 500.00 Mbps -> no ●, both white, delta `· same` muted
    let y_d34 = find_row_y(&buf_34, "Download").unwrap();
    let d34_line = row_text(&buf_34, y_d34);
    assert!(!d34_line.contains('●'), "tie must have no ●: {d34_line}");
    assert!(d34_line.contains("· same"), "tie delta: {d34_line}");
    // Upload is download-only on #4 -> `—` and no ●
    let y_u34 = find_row_y(&buf_34, "Upload").unwrap();
    let u34_line = row_text(&buf_34, y_u34);
    assert!(!u34_line.contains('●'), "unknown upload must have no ●");
    assert!(u34_line.contains("200.00 Mbps") && u34_line.contains('—'));
    // blip Score A+ -> A (Worse!): Baseline `● A+` MUST be green bold, Target `A` MUST be amber (NOT green!), Delta amber!
    let y_s34 = find_row_y(&buf_34, "blip Score").unwrap();
    let s34_line = row_text(&buf_34, y_s34);
    assert!(s34_line.contains("● A+"), "score 34: {s34_line}");
    assert!(s34_line.contains("A+ → A (worse)"), "score 34: {s34_line}");
    let x_s34_a = find_cell_x(&buf_34, y_s34, "● A+").unwrap();
    assert_eq!(buf_34[(x_s34_a, y_s34)].fg, colors.down);
    assert!(buf_34[(x_s34_a, y_s34)].modifier.contains(Modifier::BOLD));
    // Find Target B's `A` cell inside modal interior (between second `│` and third `│`)
    let vbar_cols: Vec<u16> = (4..100)
        .filter(|&x| buf_34[(x, y_s34)].symbol() == "│")
        .collect();
    assert_eq!(vbar_cols.len(), 3);
    let x_s34_b = ((vbar_cols[1] + 1)..vbar_cols[2])
        .find(|&x| buf_34[(x, y_s34)].symbol() == "A")
        .expect("Target B grade A cell");
    assert_eq!(
        buf_34[(x_s34_b, y_s34)].fg,
        colors.warn,
        "regressed target grade A in A+ -> A must be amber, not green"
    );

    // --- 7. Narrow 80x24 terminal: never clip a percentage (e.g. +190.9% -> drop % instead of `(+19…`) ---
    // Compare #3 (10 ms) vs #1 (30 ms): +20.0 ms (+200.0%) at 80 cols must drop `%` cleanly!
    app.press_key_for_test(KeyCode::Esc); // close #3 vs #4
    app.press_key_for_test(KeyCode::Esc); // clear baseline
                                          // Move to idx 1 (#3), Space to select, move to idx 3 (#1), Space to open #3 vs #1
    while app.compare_state_for_test().4 < 1 {
        app.press_key_for_test(KeyCode::Down);
    }
    app.press_key_for_test(KeyCode::Char(' '));
    app.press_key_for_test(KeyCode::Down);
    app.press_key_for_test(KeyCode::Down);
    app.press_key_for_test(KeyCode::Char(' '));
    let buf_80_color = app.render_to_buffer_for_test(80, 24);
    let y_ping_80 = find_row_y(&buf_80_color, "Idle Ping").expect("Idle Ping at 80x24");
    let ping_80_line = row_text(&buf_80_color, y_ping_80);
    assert!(
        ping_80_line.contains("▲ +20.0 ms"),
        "expected clean unclipped delta without partial %, got: {ping_80_line}"
    );
    assert!(
        !ping_80_line.contains("(+20…") && !ping_80_line.contains("(+2…"),
        "must never clip a percentage mid-number at 80 cols: {ping_80_line}"
    );
    // Download Range at 80x24 must also fit without clipping `Mbps` to `Mb…`
    let y_dr_80 = find_row_y(&buf_80_color, "Download Range").expect("Download Range at 80x24");
    let dr_80_line = row_text(&buf_80_color, y_dr_80);
    assert!(
        dr_80_line.contains("90–110 Mbps") && !dr_80_line.contains("Mb…"),
        "expected clean range without Mb… clip, got: {dr_80_line}"
    );

    // Narrow 80x24 terminal: Down/Home/End scrolling + no_color highlight
    app.set_no_color_for_test(true);
    app.press_key_for_test(KeyCode::Down);
    app.press_key_for_test(KeyCode::Down);
    let buf_80 = app.render_to_buffer_for_test(80, 24);
    let nc = TuiColors::from_theme("default", true);
    let y_cur = find_row_y(&buf_80, "▸").expect("cursor gutter ▸ in 80x24");
    let x_g = find_cell_x(&buf_80, y_cur, "▸").unwrap();
    // Active row cells right after gutter have no_color select_bg (White) and select_fg (Black)
    assert_eq!(buf_80[(x_g + 1, y_cur)].bg, nc.select_bg);
    assert_eq!(buf_80[(x_g + 1, y_cur)].fg, nc.select_fg);
}

#[test]
fn test_shell_completions_and_offline_dynamic_candidates() {
    use crate::completions::{generate_completions, run_complete, CompletionShell};
    use crate::config::{ConfigData, CustomServerEntry};
    use crate::history::{DelayMetrics, HistoryStore};

    // 1. All 4 shells generate cleanly, include key flags, wire dynamic hooks,
    //    and never leak the hidden internal `--complete` option as a completion flag.
    let bash = generate_completions(CompletionShell::Bash);
    assert!(
        bash.contains("--compare") && bash.contains("--completions") && bash.contains("--theme")
    );
    assert!(bash.contains("_blip_with_dynamic"));
    assert!(bash.contains("complete -F _blip_with_dynamic"));
    assert!(!bash
        .lines()
        .any(|l| l.contains("opts=") && l.contains(" --complete ")));
    assert!(!bash.contains("\n                --complete)"));

    let zsh = generate_completions(CompletionShell::Zsh);
    assert!(zsh.contains("#compdef blip"));
    assert!(zsh.contains("_blip_complete_server"));
    assert!(zsh.contains("_blip_complete_country"));
    assert!(zsh.contains("_blip_complete_run"));
    assert!(zsh.contains("_blip_complete_run_id"));
    assert!(zsh.contains("_blip_complete_custom_server"));
    assert!(zsh.contains("_blip_complete_pinned_server"));
    assert!(!zsh.contains("'--complete="));

    let fish = generate_completions(CompletionShell::Fish);
    assert!(fish.contains("complete -c blip"));
    assert!(fish.contains("(blip --complete server-desc 2>/dev/null)"));
    assert!(fish.contains("(blip --complete country-desc 2>/dev/null)"));
    assert!(fish.contains("(blip --complete run-desc 2>/dev/null)"));
    assert!(fish.contains("(blip --complete run-id-desc 2>/dev/null)"));
    assert!(fish.contains("(blip --complete custom-server-desc 2>/dev/null)"));
    assert!(fish.contains("(blip --complete pinned-server-desc 2>/dev/null)"));
    assert!(!fish.contains(" -l complete "));

    let ps = generate_completions(CompletionShell::Powershell);
    assert!(ps.contains("Register-ArgumentCompleter"));
    assert!(ps.contains("$dynKind"));
    assert!(ps.contains("& blip --complete $dynKind"));
    assert!(!ps.contains("'--complete'"));

    // 2. Offline dynamic completion never creates a missing SQLite DB file.
    let dir = tempfile::tempdir().unwrap();
    let missing_db = dir.path().join("does_not_exist.db");
    let cfg_empty = ConfigData::default();
    let missing_runs = run_complete("run", &missing_db, &cfg_empty);
    assert!(
        !missing_db.exists(),
        "--complete must never create missing DB"
    );
    assert!(missing_runs.contains("latest\n") && missing_runs.contains("prev\n"));
    assert!(run_complete("run-id", &missing_db, &cfg_empty).is_empty());
    assert!(run_complete("pinned-server", &missing_db, &cfg_empty).is_empty());

    // 3. Populated DB + custom config entries produce accurate plain, Fish tab-desc, and Zsh colon outputs.
    let db_path = dir.path().join("comp.db");
    let store = HistoryStore::open(&db_path).unwrap();
    store
        .save_with_metrics(
            12.0,
            450.0,
            210.0,
            "SecretISP",
            "SecretCity",
            "198.51.100.77",
            "Wi-Fi (en0)",
            "",
            50.0,
            25.0,
            "BOM",
            "cloudflare",
            &DelayMetrics {
                note: Some("after SQM: tune".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    store
        .set_pref("pinned_servers", "cloudflare,home-nas")
        .unwrap();

    let cfg = ConfigData {
        servers: vec![CustomServerEntry {
            id: None, // auto-slugified from name -> "home-nas"
            name: "Home NAS".to_string(),
            url: Some("http://192.168.1.50:5210".to_string()),
            down_url: None,
            up_url: None,
            ping_url: None,
            country: "DE".to_string(),
            location: None,
            capacity: Some("10G".to_string()),
            kind: Some("blip".to_string()),
            token: None,
        }],
        ..Default::default()
    };

    let srv_plain = run_complete("server", &db_path, &cfg);
    assert!(srv_plain.contains("cloudflare\n"));
    assert!(srv_plain.contains("home-nas\n"));

    let srv_desc = run_complete("server-desc", &db_path, &cfg);
    assert!(srv_desc.contains("home-nas\tHome NAS (DE · 10G)\n"));

    let custom = run_complete("custom-server", &db_path, &cfg);
    assert_eq!(custom.trim(), "home-nas");

    let pinned = run_complete("pinned-server", &db_path, &cfg);
    assert!(pinned.contains("cloudflare\n") && pinned.contains("home-nas\n"));

    let countries = run_complete("country-desc", &db_path, &cfg);
    assert!(countries.contains("DE\t"));

    let runs_desc = run_complete("run-desc", &db_path, &cfg);
    assert!(runs_desc.contains("latest\tMost recent saved run\n"));
    assert!(runs_desc.contains("prev\tPrevious saved run\n"));
    assert!(
        runs_desc.contains("1\t")
            && runs_desc.contains("450/210 Mbps")
            && runs_desc.contains("after SQM: tune")
    );
    // Privacy safety: completion hints must never include ISP or public IP
    assert!(!runs_desc.contains("SecretISP") && !runs_desc.contains("198.51.100.77"));

    let run_ids = run_complete("run-id", &db_path, &cfg);
    assert_eq!(run_ids.trim(), "1");
    assert!(!run_ids.contains("latest"));

    // Unknown kind returns empty cleanly
    assert!(run_complete("unknown-kind", &db_path, &cfg).is_empty());

    // Security: shell metacharacters / command substitution in server IDs must be rejected,
    // and control/ANSI sequences in descriptions must be stripped.
    let nasty_cfg = ConfigData {
        servers: vec![
            CustomServerEntry {
                id: Some("$(touch /tmp/pwned)".to_string()),
                name: "Bad ID".to_string(),
                url: Some("http://127.0.0.1:5210".to_string()),
                down_url: None,
                up_url: None,
                ping_url: None,
                country: "DE".to_string(),
                location: None,
                capacity: None,
                kind: Some("blip".to_string()),
                token: None,
            },
            CustomServerEntry {
                id: Some("safe-node_1".to_string()),
                name: "Clean\x1b[31m\tNode\nLine".to_string(),
                url: Some("http://127.0.0.1:5210".to_string()),
                down_url: None,
                up_url: None,
                ping_url: None,
                country: "DE".to_string(),
                location: None,
                capacity: None,
                kind: Some("blip".to_string()),
                token: None,
            },
        ],
        ..Default::default()
    };
    let safe_custom = run_complete("custom-server-desc", &db_path, &nasty_cfg);
    assert!(!safe_custom.contains("touch"));
    assert!(!safe_custom.contains("$("));
    assert!(!safe_custom.contains('\x1b'));
    assert!(safe_custom.contains("safe-node_1\tClean Node Line\n"));
    // Bash script must not use `compgen -W` (which evaluates shell expansion on candidates)
    assert!(!bash.contains("compgen -W \"${vals}\""));
}
