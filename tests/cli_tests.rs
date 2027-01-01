use rusqlite::Connection;
use tempfile::TempDir;

#[test]
fn test_cli_subprocess_modes() {
    let bin = env!("CARGO_BIN_EXE_blip");
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("cli_test.db");

    {
        let conn = Connection::open(&db_path).unwrap();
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
                edge TEXT DEFAULT '--'
            );
            INSERT INTO results (tested_at, ping_ms, download_mbps, upload_mbps, isp, location, ip, iface, vpn, down_mb, up_mb, edge)
            VALUES ('2026-12-15 12:00', 15.0, 100.0, 50.0, 'AcmeISP', 'City, CC', '198.51.100.1', 'Wi-Fi (en0)', 'wg0', 25.0, 10.0, 'BLR (Bengaluru, IN)');",
        )
        .unwrap();
    }

    let out = std::process::Command::new(bin)
        .arg("--version")
        .output()
        .unwrap();
    assert!(out.status.success());
    let ver = String::from_utf8_lossy(&out.stdout);
    assert!(ver.contains("blip"));

    let out = std::process::Command::new(bin)
        .args(["--doctor", "--offline", "--json", "--db"])
        .arg(&db_path)
        .env_remove("BLIP_CONFIG")
        .output()
        .unwrap();
    assert!(out.status.success());
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["ok"], true);

    let out = std::process::Command::new(bin)
        .args(["--history", "0", "--json", "--privacy", "--db"])
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(out.status.success());
    let hist: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(hist["ok"], true);
    assert_eq!(hist["total_runs"], 1);
    assert_eq!(hist["privacy_mode"], true);
    assert_eq!(hist["db_path"], serde_json::Value::Null);
    assert_eq!(hist["runs"][0]["ip"], serde_json::Value::Null);
    assert_eq!(hist["runs"][0]["vpn"], serde_json::Value::Null);
    assert_eq!(hist["runs"][0]["server"], serde_json::Value::Null);
    assert_eq!(hist["runs"][0]["isp"], serde_json::Value::Null);
    assert_eq!(hist["runs"][0]["iface"], "Wi-Fi");

    let out = std::process::Command::new(bin)
        .args(["--history", "--no-unicode", "--no-color", "--db"])
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.is_ascii(), "expected pure ASCII output, got: {text}");

    // Verify --export (JSON privacy ON) and --history --md
    let json_export = dir.path().join("out.json");
    let out = std::process::Command::new(bin)
        .args(["--export"])
        .arg(&json_export)
        .args(["--privacy", "--db"])
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(out.status.success());
    let exported: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&json_export).unwrap()).unwrap();
    assert_eq!(exported["count"], 1);
    assert_eq!(exported["privacy_mode"], true);
    assert_eq!(exported["results"][0]["ip"], serde_json::Value::Null);

    let out = std::process::Command::new(bin)
        .args(["--history", "0", "--md", "--privacy", "--db"])
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(out.status.success());
    let md_text = String::from_utf8_lossy(&out.stdout);
    assert!(md_text.contains("# `blip` Speed Test Export"));
    assert!(md_text.contains("`******`"));

    // Insert a second run and verify --compare (ASCII, JSON privacy, Markdown privacy)
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "INSERT INTO results (tested_at, ping_ms, download_mbps, upload_mbps, isp, location, ip, iface, vpn, down_mb, up_mb, edge)
             VALUES ('2026-12-16 12:00', 10.0, 250.0, 80.0, 'AcmeISP', 'City, CC', '198.51.100.2', 'Ethernet (en7)', '', 50.0, 20.0, 'BOM (Mumbai, IN)')",
            [],
        )
        .unwrap();
    }
    let out = std::process::Command::new(bin)
        .args(["--compare", "--no-unicode", "--no-color", "--db"])
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(out.status.success());
    let cmp_ascii = String::from_utf8_lossy(&out.stdout);
    assert!(
        cmp_ascii.is_ascii(),
        "expected pure ASCII compare output, got: {cmp_ascii}"
    );
    assert!(cmp_ascii.contains("COMPARE"));

    let out = std::process::Command::new(bin)
        .args(["--compare", "--json", "--privacy", "--db"])
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(out.status.success());
    let cmp_json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(cmp_json["privacy_mode"], true);
    assert_eq!(cmp_json["deltas"]["download_mbps"]["delta"], 150.0);
    assert!(cmp_json["baseline"]["ip"].is_null());
    assert_eq!(cmp_json["baseline"]["iface"], "Wi-Fi");
    assert_eq!(cmp_json["target"]["iface"], "Ethernet");

    // --compare --md uses full labels and markdown table structure
    let out = std::process::Command::new(bin)
        .args(["--compare", "--md", "--db"])
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(out.status.success());
    let cmp_md = String::from_utf8_lossy(&out.stdout);
    assert!(cmp_md.contains("## blip Compare:"));
    assert!(cmp_md.contains("| Download |"));
    assert!(cmp_md.contains("| Idle Ping |"));
    assert!(cmp_md.contains("### Environment Changes"));

    // --compare --no-unicode --no-color has zero ANSI escapes and zero double signs
    let out = std::process::Command::new(bin)
        .args(["--compare", "--no-unicode", "--no-color", "--db"])
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(out.status.success());
    let cmp_ascii = String::from_utf8_lossy(&out.stdout);
    assert!(!cmp_ascii.contains('\x1b'));
    assert!(!cmp_ascii.contains("+ +") && !cmp_ascii.contains("- -"));
    assert!(cmp_ascii.contains("+150.00 Mbps"));

    // --compare error cases: same run ID and missing run ID exit non-zero
    let out = std::process::Command::new(bin)
        .args(["--compare", "latest", "latest", "--db"])
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let out = std::process::Command::new(bin)
        .args(["--compare", "9999", "--json", "--db"])
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let cmp_err: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(cmp_err["ok"], false);

    let blip_home = dir.path().join("blip_home");
    std::fs::create_dir_all(&blip_home).unwrap();

    // Uncached offline --list-servers returns only built-in Cloudflare Anycast
    let out = std::process::Command::new(bin)
        .env("BLIP_HOME", &blip_home)
        .args(["--list-servers", "--offline", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let uncached: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(uncached["count"].as_u64().unwrap(), 1);
    assert_eq!(uncached["servers"][0]["id"], "cloudflare");

    // Seed signed verified registry into isolated BLIP_HOME and query --country DE
    std::fs::write(
        blip_home.join("verified_servers.json"),
        include_bytes!("../docs/registry/servers.json"),
    )
    .unwrap();
    std::fs::write(
        blip_home.join("verified_servers.json.sig"),
        include_bytes!("../docs/registry/servers.json.sig"),
    )
    .unwrap();
    let out = std::process::Command::new(bin)
        .env("BLIP_HOME", &blip_home)
        .args(["--list-servers", "--offline", "--country", "DE", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let srvs: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(srvs["count"].as_u64().unwrap() >= 1);

    // Shell completion generation across all 4 shells + offline --complete callback
    for (sh, needle) in [
        ("bash", "_blip_with_dynamic"),
        ("zsh", "#compdef blip"),
        ("fish", "complete -c blip"),
        ("powershell", "Register-ArgumentCompleter"),
    ] {
        let out = std::process::Command::new(bin)
            .args(["--completions", sh])
            .output()
            .unwrap();
        assert!(out.status.success(), "--completions {sh} failed");
        let script = String::from_utf8_lossy(&out.stdout);
        assert!(
            script.contains(needle),
            "--completions {sh} missing {needle}"
        );
    }
    let out = std::process::Command::new(bin)
        .env("BLIP_HOME", &blip_home)
        .args(["--complete", "server"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let srv_comp = String::from_utf8_lossy(&out.stdout);
    assert!(srv_comp.contains("cloudflare\n") && srv_comp.contains("hetzner-nbg1\n"));

    let out = std::process::Command::new(bin)
        .env("BLIP_HOME", &blip_home)
        .args(["--complete", "country"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("DE\n"));

    let out = std::process::Command::new(bin)
        .args(["--complete", "run", "--db"])
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(out.status.success());
    let run_comp = String::from_utf8_lossy(&out.stdout);
    assert!(
        run_comp.contains("latest\n") && run_comp.contains("prev\n") && run_comp.contains("1\n")
    );

    let out = std::process::Command::new(bin)
        .arg("--install-desktop")
        .output()
        .unwrap();
    assert!(out.status.success());

    let out = std::process::Command::new(bin)
        .args(["--server", "no-such-server-xyz", "--cli"])
        .output()
        .unwrap();
    assert!(!out.status.success());
}
