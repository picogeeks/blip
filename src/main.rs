mod bufferbloat;
mod cli;
mod compare;
mod completions;
mod config;
mod constants;
mod doctor;
mod engine;
mod export;
mod history;
mod serve;
mod servers;
mod theme;
mod tls;
mod tui;
mod update;

use clap::Parser;

use crate::cli::{
    render_man_page, resolve_cli_format, run_cli_changelog, run_cli_check_update, run_cli_compare,
    run_cli_edit_note, run_cli_explain, run_cli_export, run_cli_history,
    run_cli_history_export_stdout, run_cli_list_servers, run_cli_server_add, run_cli_server_pin,
    run_cli_server_remove, run_cli_test, run_install_desktop, run_uninstall_desktop, CliArgs,
    OutputFormat, ServerSortArg,
};
use crate::completions::{generate_completions, run_complete};
use crate::config::{load_config, resolve_settings, CliOverrides, SERVER_TOKEN_ENV, THEME_ENV};
use crate::constants::{set_unicode, size_preset_for_mb};
use crate::doctor::run_doctor;
use crate::engine::{parse_plan_speeds, SpeedTestRunner};
use crate::export::ExportFormat;
use crate::history::HistoryStore;
use crate::serve::{generate_pairing_code, resolve_serve_bind, run_serve, ServeConfig};
use crate::servers::{
    default_servers_cache_path, load_server_catalog_with_custom, parse_pinned_servers,
    pick_fastest_server_with_options, resolve_server_with_options, FastestOptions,
    ServerResolveOptions, ServerSpec,
};
use crate::theme::THEME_ORDER;
use crate::tui::{run_tui, ExplicitPrefs};
use crate::update::UPDATE_INTERVAL_ENV;

#[cfg(test)]
mod tests;

fn main() {
    let args = CliArgs::parse();

    if args.man {
        let _ = std::io::Write::write_all(&mut std::io::stdout(), render_man_page().as_bytes());
        std::process::exit(0);
    }

    if let Some(shell) = args.completions {
        let _ = std::io::Write::write_all(
            &mut std::io::stdout(),
            generate_completions(shell).as_bytes(),
        );
        std::process::exit(0);
    }

    if let Some(ref kind) = args.complete {
        let (config, _) = load_config(None);
        let db_path = args
            .db
            .clone()
            .or_else(|| config.db.as_deref().map(std::path::PathBuf::from))
            .unwrap_or_else(crate::config::default_db_path);
        let _ = std::io::Write::write_all(
            &mut std::io::stdout(),
            run_complete(kind, &db_path, &config).as_bytes(),
        );
        std::process::exit(0);
    }

    if args.install_desktop {
        std::process::exit(run_install_desktop());
    }

    if args.uninstall_desktop {
        std::process::exit(run_uninstall_desktop());
    }

    let (config, config_issues) = load_config(None);
    for issue in &config_issues {
        eprintln!("blip: config: {issue}");
    }
    if let Some(ref interval) = config.update_interval {
        if std::env::var_os(UPDATE_INTERVAL_ENV).is_none() {
            std::env::set_var(UPDATE_INTERVAL_ENV, interval);
        }
    }

    let (plan_down_mbps, plan_up_mbps) = match args.plan.as_deref() {
        Some(raw) => match parse_plan_speeds(raw) {
            Ok((d, u)) => (Some(d), u),
            Err(err) => {
                eprintln!("blip: invalid --plan: {err}");
                std::process::exit(2);
            }
        },
        None => (None, None),
    };

    let overrides = CliOverrides {
        size: args.size,
        duration: args.duration,
        streams: args.streams.map(|v| v as usize),
        max_bytes: args.max_bytes,
        plan_down_mbps,
        plan_up_mbps,
        db: args.db.clone(),
        ca_cert: args.ca_cert.clone(),
        privacy: if args.privacy {
            Some(true)
        } else if args.no_privacy {
            Some(false)
        } else {
            None
        },
        no_color: if args.no_color {
            Some(true)
        } else if args.color {
            Some(false)
        } else {
            None
        },
        unicode: if args.unicode {
            Some(true)
        } else if args.no_unicode {
            Some(false)
        } else {
            None
        },
        theme: args.theme.clone(),
        server: args.server.clone(),
        country: args.country.clone(),
    };

    let settings = resolve_settings(&overrides, &config);
    set_unicode(settings.unicode);

    if let Err(err) = crate::tls::init_tls(settings.ca_cert.as_deref()) {
        if !args.doctor {
            eprintln!("blip: invalid CA certificate: {err}");
            std::process::exit(2);
        }
    }

    let preset_idx = size_preset_for_mb(settings.size);

    let as_json = args.json || args.format == Some(OutputFormat::Json);

    if args.explain {
        std::process::exit(run_cli_explain(settings.no_color, &settings.theme));
    }

    if args.changelog {
        std::process::exit(run_cli_changelog(
            as_json,
            settings.no_color,
            &settings.theme,
        ));
    }

    if args.doctor {
        let code = run_doctor(
            &settings.db,
            &config,
            &config_issues,
            args.offline,
            as_json,
            settings.no_color,
        );
        std::process::exit(code);
    }

    if args.check_update || args.copy || args.open {
        let code = run_cli_check_update(
            as_json,
            settings.no_color,
            &settings.theme,
            args.copy,
            args.open,
        );
        std::process::exit(code);
    }

    if let Some(row_id) = args.edit_note {
        let code = run_cli_edit_note(
            row_id,
            args.note.as_deref(),
            settings.privacy,
            &settings.db,
            as_json,
            settings.no_color,
            &settings.theme,
        );
        std::process::exit(code);
    }

    if let Some(ref compare_specs) = args.compare {
        let code = run_cli_compare(
            compare_specs,
            settings.privacy,
            &settings.db,
            as_json,
            args.md,
            settings.no_color,
            &settings.theme,
            args.server.as_deref(),
            args.unit.as_deref(),
        );
        std::process::exit(code);
    }

    if let Some(ref export_path) = args.export {
        let format_hint = if args.csv || args.format == Some(OutputFormat::Csv) {
            Some(ExportFormat::Csv)
        } else if args.md {
            Some(ExportFormat::Markdown)
        } else if as_json {
            Some(ExportFormat::Json)
        } else {
            None
        };
        let code = run_cli_export(
            export_path,
            args.history.unwrap_or(0),
            settings.privacy,
            &settings.db,
            format_hint,
            as_json,
            args.server.as_deref(),
        );
        std::process::exit(code);
    }

    if let Some(limit) = args.history {
        if args.csv || args.format == Some(OutputFormat::Csv) {
            std::process::exit(run_cli_history_export_stdout(
                limit,
                settings.privacy,
                &settings.db,
                ExportFormat::Csv,
                args.server.as_deref(),
            ));
        }
        if args.md {
            std::process::exit(run_cli_history_export_stdout(
                limit,
                settings.privacy,
                &settings.db,
                ExportFormat::Markdown,
                args.server.as_deref(),
            ));
        }
        let code = run_cli_history(
            limit,
            settings.privacy,
            &settings.db,
            as_json,
            settings.no_color,
            &settings.theme,
            args.server.as_deref(),
            args.unit.as_deref(),
        );
        std::process::exit(code);
    }

    let effective_server_token = args
        .server_token
        .as_deref()
        .or(if args.serve {
            None
        } else {
            args.serve_token.as_deref()
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            std::env::var(SERVER_TOKEN_ENV)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        });

    if args.serve {
        let bind = match resolve_serve_bind(args.bind.as_deref(), args.lan, args.port) {
            Ok(b) => b,
            Err(e) => {
                if as_json {
                    println!(
                        "{}",
                        serde_json::json!({ "event": "error", "ok": false, "error": e })
                    );
                } else {
                    eprintln!("blip: --serve: {e}");
                }
                std::process::exit(1);
            }
        };
        let (serve_token, token_case_insensitive, auto_generated_token) = if args.no_auth {
            (None, false, false)
        } else if let Some(explicit_tok) = args
            .serve_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                std::env::var(SERVER_TOKEN_ENV)
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
        {
            (Some(explicit_tok), false, false)
        } else {
            (Some(generate_pairing_code()), true, true)
        };
        let cfg = ServeConfig {
            bind,
            token: serve_token,
            token_case_insensitive,
            auto_generated_token,
            max_connections: args.max_connections as usize,
            max_request_mb: args.max_request_mb,
            privacy: settings.privacy,
            no_color: settings.no_color,
            theme: settings.theme.clone(),
            as_json,
            ..Default::default()
        };
        let headless = args.cli || as_json;
        std::process::exit(run_serve(cfg, headless));
    }

    if args.server_add {
        let url_src = args.server_url.as_deref().or(args.server.as_deref());
        let code = run_cli_server_add(
            args.server_name.as_deref(),
            url_src,
            args.server_id.as_deref(),
            args.country.as_deref(),
            args.server_kind.into(),
            args.up_url.as_deref(),
            args.ping_url.as_deref(),
            effective_server_token.as_deref(),
            args.server_capacity.as_deref(),
            !args.offline,
            as_json,
            settings.no_color,
            &settings.theme,
        );
        std::process::exit(code);
    }

    if let Some(ref remove_id) = args.server_remove {
        let code = run_cli_server_remove(remove_id, as_json, settings.no_color, &settings.theme);
        std::process::exit(code);
    }

    if let Some(ref pin_id) = args.server_pin {
        let catalog = load_server_catalog_with_custom(
            &default_servers_cache_path(),
            !args.offline,
            &config.servers,
        );
        let code = run_cli_server_pin(
            pin_id,
            true,
            &catalog,
            &settings.db,
            as_json,
            settings.no_color,
            &settings.theme,
        );
        std::process::exit(code);
    }

    if let Some(ref unpin_id) = args.server_unpin {
        let catalog =
            load_server_catalog_with_custom(&default_servers_cache_path(), false, &config.servers);
        let code = run_cli_server_pin(
            unpin_id,
            false,
            &catalog,
            &settings.db,
            as_json,
            settings.no_color,
            &settings.theme,
        );
        std::process::exit(code);
    }

    let load_pinned_ids = || -> Vec<String> {
        HistoryStore::open(&settings.db)
            .ok()
            .and_then(|s| s.get_pref("pinned_servers"))
            .map(|raw| parse_pinned_servers(Some(&raw)))
            .unwrap_or_default()
    };

    if args.list_servers {
        let catalog = load_server_catalog_with_custom(
            &default_servers_cache_path(),
            !args.offline,
            &config.servers,
        );
        let pinned_ids = load_pinned_ids();
        let probe_rtt =
            (args.ping_servers || args.server_sort == ServerSortArg::Rtt) && !args.offline;
        let code = run_cli_list_servers(
            &catalog,
            settings.country.as_deref(),
            &pinned_ids,
            args.trusted_only,
            probe_rtt,
            args.server_sort,
            as_json,
            settings.no_color,
            &settings.theme,
        );
        std::process::exit(code);
    }

    let resolve_selected_server = || -> (ServerSpec, Option<String>) {
        if args.fastest {
            let cache = default_servers_cache_path();
            let catalog = load_server_catalog_with_custom(&cache, !args.offline, &config.servers);
            let pinned_ids = load_pinned_ids();
            let user_country = if settings.country.is_none() && !args.offline {
                SpeedTestRunner::fetch_user_country_code()
            } else {
                None
            };
            let opts = FastestOptions {
                include_community: args.include_community,
                include_custom: args.include_custom,
                pinned_ids,
                user_country,
            };
            let (winner, ranked) =
                pick_fastest_server_with_options(&catalog, settings.country.as_deref(), &opts);
            let note = if let Some((_, rtt)) = ranked.first() {
                format!(
                    "Auto-selected fastest server: {} ({:.1} ms across {} reachable nodes)",
                    winner.name,
                    rtt,
                    ranked.len()
                )
            } else {
                format!("Auto-selected server: {} (probes unavailable)", winner.name)
            };
            return (winner, Some(note));
        }
        let resolve_opts = ServerResolveOptions {
            kind: args.server_kind.into(),
            up_url: args.up_url.clone(),
            ping_url: args.ping_url.clone(),
            token: effective_server_token.clone(),
            allow_network_probe: !args.offline,
        };
        if settings.server.is_none() && settings.country.is_none() {
            let cf = resolve_server_with_options(None, None, &[], &resolve_opts)
                .unwrap_or_else(|_| ServerSpec::cloudflare());
            return (cf, None);
        }
        let cache = default_servers_cache_path();
        let catalog = load_server_catalog_with_custom(&cache, false, &config.servers);
        match resolve_server_with_options(
            settings.server.as_deref(),
            settings.country.as_deref(),
            &catalog,
            &resolve_opts,
        ) {
            Ok(s) => (s, None),
            Err(_) => {
                let refreshed =
                    load_server_catalog_with_custom(&cache, !args.offline, &config.servers);
                match resolve_server_with_options(
                    settings.server.as_deref(),
                    settings.country.as_deref(),
                    &refreshed,
                    &resolve_opts,
                ) {
                    Ok(s) => (s, None),
                    Err(err) => {
                        eprintln!("blip: {err}");
                        std::process::exit(1);
                    }
                }
            }
        }
    };

    if args.cli || args.simple || args.csv || args.json || args.format.is_some() || args.bufferbloat
    {
        let (selected_server, fastest_note) = resolve_selected_server();
        let format = resolve_cli_format(&args);
        let code = run_cli_test(
            preset_idx,
            settings.duration,
            settings.streams,
            settings.max_bytes,
            args.download_only,
            args.bufferbloat,
            settings.plan_down_mbps,
            settings.plan_up_mbps,
            settings.privacy,
            !args.no_save,
            &settings.db,
            format,
            settings.no_color,
            &settings.theme,
            !args.no_update_check,
            &selected_server,
            args.expect_edge.as_deref(),
            fastest_note.as_deref(),
            args.note.as_deref(),
        );
        std::process::exit(code);
    }

    let (selected_server, _) = resolve_selected_server();
    let env_theme = std::env::var(THEME_ENV)
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    let explicit = ExplicitPrefs {
        size: overrides.size.is_some() || config.size.is_some(),
        privacy: overrides.privacy.is_some() || config.privacy.is_some(),
        theme: overrides.theme.is_some()
            || THEME_ORDER.contains(&env_theme.as_str())
            || config.theme.is_some(),
        server: args.fastest
            || overrides.server.is_some()
            || overrides.country.is_some()
            || config.server.is_some()
            || config.country.is_some(),
    };

    match run_tui(
        settings.db,
        preset_idx,
        settings.duration,
        settings.streams,
        settings.max_bytes,
        args.download_only,
        settings.privacy,
        settings.no_color,
        settings.theme,
        !args.no_update_check,
        explicit,
        selected_server,
        config.servers,
        args.note,
    ) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("blip: TUI error: {e}");
            std::process::exit(1);
        }
    }
}
