use std::collections::BTreeMap;
use std::path::Path;

use clap::{CommandFactory, ValueEnum};
use clap_complete::Shell;

use crate::cli::CliArgs;
use crate::config::ConfigData;
use crate::history::HistoryStore;
use crate::servers::{
    custom_entries_to_specs, default_servers_cache_path, load_server_catalog_with_custom,
    parse_pinned_servers,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CompletionShell {
    Bash,
    Zsh,
    Fish,
    Powershell,
}

impl CompletionShell {
    fn into_clap(self) -> Shell {
        match self {
            CompletionShell::Bash => Shell::Bash,
            CompletionShell::Zsh => Shell::Zsh,
            CompletionShell::Fish => Shell::Fish,
            CompletionShell::Powershell => Shell::PowerShell,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputStyle {
    Plain,
    TabDesc,
    ZshColon,
}

fn is_safe_completion_value(val: &str) -> bool {
    !val.is_empty()
        && val
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'))
}

fn sanitize_desc(raw: &str) -> String {
    let cleaned = crate::constants::strip_terminal_escapes(raw, false);
    let mut out = String::with_capacity(cleaned.len());
    for c in cleaned.chars() {
        match c {
            '\t' | '\r' | '\n' => out.push(' '),
            c if c.is_control() => {}
            other => out.push(other),
        }
    }
    out.trim().to_string()
}

fn format_candidates(entries: &[(String, String)], style: OutputStyle) -> String {
    let mut out = String::new();
    for (val, desc) in entries {
        let v = val.trim();
        if !is_safe_completion_value(v) {
            continue;
        }
        let d = sanitize_desc(desc);
        match style {
            OutputStyle::Plain => {
                out.push_str(v);
                out.push('\n');
            }
            OutputStyle::TabDesc => {
                if d.is_empty() {
                    out.push_str(v);
                } else {
                    out.push_str(v);
                    out.push('\t');
                    out.push_str(&d);
                }
                out.push('\n');
            }
            OutputStyle::ZshColon => {
                let esc_v = v.replace('\\', "\\\\").replace(':', "\\:");
                if d.is_empty() {
                    out.push_str(&esc_v);
                } else {
                    out.push_str(&esc_v);
                    out.push(':');
                    out.push_str(&d);
                }
                out.push('\n');
            }
        }
    }
    out
}

/// Fast, strictly offline completion candidate generator invoked by shell scripts
/// via the hidden `blip --complete <KIND>` flag.
/// Never performs network I/O and never creates a missing SQLite database.
pub fn run_complete(kind: &str, db_path: &Path, config: &ConfigData) -> String {
    let (base, style) = if let Some(b) = kind.strip_suffix("-desc") {
        (b, OutputStyle::TabDesc)
    } else if let Some(b) = kind.strip_suffix("-zsh") {
        (b, OutputStyle::ZshColon)
    } else {
        (kind, OutputStyle::Plain)
    };

    let entries: Vec<(String, String)> = match base {
        "server" => {
            let catalog = load_server_catalog_with_custom(
                &default_servers_cache_path(),
                false,
                &config.servers,
            );
            catalog
                .into_iter()
                .map(|s| {
                    let meta = match (s.country.trim(), s.capacity.as_deref()) {
                        ("", Some(cap)) => cap.to_string(),
                        (cc, Some(cap)) => format!("{cc} · {cap}"),
                        ("", None) => String::new(),
                        (cc, None) => cc.to_string(),
                    };
                    let desc = if meta.is_empty() {
                        s.name
                    } else {
                        format!("{} ({meta})", s.name)
                    };
                    (s.id, desc)
                })
                .collect()
        }
        "custom-server" => custom_entries_to_specs(&config.servers)
            .into_iter()
            .map(|s| (s.id, s.name))
            .collect(),
        "pinned-server" => {
            if !db_path.exists() {
                Vec::new()
            } else if let Ok(store) = HistoryStore::open(db_path) {
                let pinned = parse_pinned_servers(store.get_pref("pinned_servers").as_deref());
                pinned
                    .into_iter()
                    .map(|id| (id, "Pinned server".to_string()))
                    .collect()
            } else {
                Vec::new()
            }
        }
        "country" => {
            let catalog = load_server_catalog_with_custom(
                &default_servers_cache_path(),
                false,
                &config.servers,
            );
            let mut counts: BTreeMap<String, usize> = BTreeMap::new();
            for s in catalog {
                let cc = s.country.trim().to_uppercase();
                if cc.len() == 2 && cc.chars().all(|c| c.is_ascii_alphabetic()) {
                    *counts.entry(cc).or_insert(0) += 1;
                }
            }
            counts
                .into_iter()
                .map(|(cc, n)| {
                    let desc = if n == 1 {
                        "1 server".to_string()
                    } else {
                        format!("{n} servers")
                    };
                    (cc, desc)
                })
                .collect()
        }
        "run" | "run-id" => {
            let mut items: Vec<(String, String)> = Vec::new();
            if base == "run" {
                items.push(("latest".to_string(), "Most recent saved run".to_string()));
                items.push(("prev".to_string(), "Previous saved run".to_string()));
            }
            if db_path.exists() {
                if let Ok(store) = HistoryStore::open(db_path) {
                    if let Ok(rows) = store.fetch_all() {
                        for r in rows.into_iter().take(30) {
                            let mut desc = format!(
                                "{} | {:.0}/{:.0} Mbps",
                                r.tested_at, r.download_mbps, r.upload_mbps
                            );
                            let note = sanitize_desc(&r.note);
                            if !note.is_empty() {
                                let short: String = if note.chars().count() > 32 {
                                    let cut: String = note.chars().take(29).collect();
                                    format!("{cut}...")
                                } else {
                                    note
                                };
                                desc.push_str(" | ");
                                desc.push_str(&short);
                            }
                            items.push((r.id.to_string(), desc));
                        }
                    }
                }
            }
            items
        }
        _ => Vec::new(),
    };

    format_candidates(&entries, style)
}

/// Generate a shell completion script for `blip` from `CliArgs`, enhanced with
/// fast offline dynamic completion hooks for servers, countries, and saved runs.
pub fn generate_completions(shell: CompletionShell) -> String {
    // Strip hidden internal flags (such as `--complete`) before generating so
    // Bash, Zsh, Fish, and PowerShell never suggest internal plumbing flags.
    let src = CliArgs::command();
    let mut cmd = clap::Command::new("blip")
        .version(crate::constants::VERSION)
        .disable_version_flag(true);
    for arg in src.get_arguments() {
        if !arg.is_hide_set() {
            cmd = cmd.arg(arg.clone());
        }
    }
    let mut buf = Vec::new();
    clap_complete::generate(shell.into_clap(), &mut cmd, "blip", &mut buf);
    let raw = String::from_utf8(buf).unwrap_or_default();
    match shell {
        CompletionShell::Bash => enhance_bash(&raw),
        CompletionShell::Zsh => enhance_zsh(&raw),
        CompletionShell::Fish => enhance_fish(&raw),
        CompletionShell::Powershell => enhance_powershell(&raw),
    }
}

fn enhance_bash(script: &str) -> String {
    // Wrap clap_complete's generated `_blip` with a Bash 3.2-compatible dynamic
    // dispatcher so `--server`, `--country`, `--compare [A] [B]`, `--edit-note`,
    // and server management flags complete live offline values without spawning
    // awk, without `compgen -W` shell expansion, and supporting `--flag=value`.
    let hook = r#"
_blip_with_dynamic() {
    local cur prev prev2 kind vals item
    cur="${COMP_WORDS[COMP_CWORD]}"
    prev=""
    prev2=""
    if [ "${COMP_CWORD}" -ge 1 ]; then
        prev="${COMP_WORDS[COMP_CWORD-1]}"
    fi
    if [ "${COMP_CWORD}" -ge 2 ]; then
        prev2="${COMP_WORDS[COMP_CWORD-2]}"
    fi
    if [ "${prev}" = "=" ] && [ -n "${prev2}" ]; then
        prev="${prev2}"
        prev2=""
    fi

    if [[ "${cur}" != -* ]]; then
        kind=""
        case "${prev}" in
            --server|--server-pin)
                kind="server"
                ;;
            --server-unpin)
                kind="pinned-server"
                ;;
            --server-remove)
                kind="custom-server"
                ;;
            --country)
                kind="country"
                ;;
            --edit-note)
                kind="run-id"
                ;;
            --compare)
                kind="run"
                ;;
        esac
        if [ -z "${kind}" ] && [ "${prev2}" = "--compare" ] && [[ "${prev}" != -* ]]; then
            kind="run"
        fi
        if [ -n "${kind}" ]; then
            vals="$(blip --complete "${kind}" 2>/dev/null || true)"
            COMPREPLY=()
            if [ -n "${vals}" ]; then
                while IFS= read -r item; do
                    case "${item}" in
                        "${cur}"*) COMPREPLY[${#COMPREPLY[@]}]="${item}" ;;
                    esac
                done <<EOF
${vals}
EOF
            fi
            return 0
        fi
    fi

    _blip "$@"
}
"#;

    let mut out = script.replace(
        "complete -F _blip -o nosort -o bashdefault -o default blip",
        "complete -F _blip_with_dynamic -o nosort -o bashdefault -o default blip",
    );
    out = out.replace(
        "complete -F _blip -o bashdefault -o default blip",
        "complete -F _blip_with_dynamic -o bashdefault -o default blip",
    );
    if out == script {
        // Fallback if clap_complete changes its complete registration line.
        out.push_str(hook);
        out.push_str("complete -F _blip_with_dynamic -o bashdefault -o default blip\n");
        return out;
    }
    if let Some(pos) = out.rfind("if [[ \"${BASH_VERSINFO[0]}\"") {
        out.insert_str(pos, hook);
    } else {
        out.push_str(hook);
    }
    out
}

fn enhance_zsh(script: &str) -> String {
    // Define compact Zsh `_describe` helpers and point clap_complete's generated
    // `_arguments` specs for dynamic flags at those helpers.
    let helpers = r#"
_blip_dyn_complete() {
    local kind="$1"
    local label="$2"
    local -a items
    items=("${(@f)$(blip --complete "${kind}-zsh" 2>/dev/null)}")
    if (( ${#items[@]} > 0 )) && [[ -n "${items[1]}" ]]; then
        _describe -t "$kind" "$label" items
    fi
}
_blip_complete_server() { _blip_dyn_complete server 'server'; }
_blip_complete_custom_server() { _blip_dyn_complete custom-server 'custom server'; }
_blip_complete_pinned_server() { _blip_dyn_complete pinned-server 'pinned server'; }
_blip_complete_country() { _blip_dyn_complete country 'country'; }
_blip_complete_run() { _blip_dyn_complete run 'saved run'; }
_blip_complete_run_id() { _blip_dyn_complete run-id 'run ID'; }
"#;

    let mut out = script.to_string();
    let replacements = [
        (
            "]:ID_OR_URL:_default'",
            "]:ID_OR_URL:_blip_complete_server'",
        ),
        (
            "]:ID_OR_NAME:_default'",
            "]:ID_OR_NAME:_blip_complete_custom_server'",
        ),
        ("]:COUNTRY:_default'", "]:COUNTRY:_blip_complete_country'"),
        (
            "]::RUN:_default'",
            "]::RUN:_blip_complete_run::RUN:_blip_complete_run'",
        ),
        (
            "]:RUN:_default'",
            "]:RUN:_blip_complete_run::RUN:_blip_complete_run'",
        ),
    ];
    for (from, to) in replacements {
        out = out.replace(from, to);
    }
    // Disambiguate `--server-pin`, `--server-unpin`, and `--edit-note` which share `:ID:_default`.
    let line_patched: Vec<String> = out
        .lines()
        .map(|line| {
            if line.contains("--server-pin=") {
                line.replace("]:ID:_default'", "]:ID:_blip_complete_server'")
            } else if line.contains("--server-unpin=") {
                line.replace("]:ID:_default'", "]:ID:_blip_complete_pinned_server'")
            } else if line.contains("--edit-note=") {
                line.replace("]:ID:_default'", "]:ID:_blip_complete_run_id'")
            } else {
                line.to_string()
            }
        })
        .collect();
    out = line_patched.join("\n");
    out.push('\n');

    if let Some(pos) = out.rfind("if [ \"$funcstack[1]\" = \"_blip\" ]; then") {
        out.insert_str(pos, helpers);
    } else {
        out.push_str(helpers);
    }
    out
}

fn enhance_fish(script: &str) -> String {
    // Attach Fish dynamic command substitutions (`-r -f -a '(blip --complete ...)'`)
    // onto clap_complete's generated lines for dynamic options.
    let attach = |line: &str, kind: &str| -> String {
        let base = line.strip_suffix(" -r").unwrap_or(line);
        format!("{base} -r -f -a '(blip --complete {kind} 2>/dev/null)'")
    };
    let patched: Vec<String> = script
        .lines()
        .map(|line| {
            if (line.contains(" -l server ") || line.contains(" -l server-pin "))
                && !line.contains(" -a ")
            {
                attach(line, "server-desc")
            } else if line.contains(" -l server-unpin ") && !line.contains(" -a ") {
                attach(line, "pinned-server-desc")
            } else if line.contains(" -l server-remove ") && !line.contains(" -a ") {
                attach(line, "custom-server-desc")
            } else if line.contains(" -l country ") && !line.contains(" -a ") {
                attach(line, "country-desc")
            } else if line.contains(" -l edit-note ") && !line.contains(" -a ") {
                attach(line, "run-id-desc")
            } else if line.contains(" -l compare ") && !line.contains(" -a ") {
                attach(line, "run-desc")
            } else {
                line.to_string()
            }
        })
        .collect();
    let mut out = patched.join("\n");
    out.push('\n');
    // Also complete the second positional run ID in `blip --compare <A> <B>`
    // (skipping when the preceding token is another flag like `--md`).
    out.push_str(
        "complete -c blip -n 'set -l t (commandline -opc); test (count $t) -ge 2; and test \"$t[-2]\" = \"--compare\"; and not string match -q -- \"-*\" \"$t[-1]\"' -f -a '(blip --complete run-desc 2>/dev/null)'\n",
    );
    out
}

fn enhance_powershell(script: &str) -> String {
    // Insert a dynamic completion block right before `clap_complete`'s static
    // `$completions = switch ($command) {` so dynamic flags return live offline
    // `CompletionResult` values (including descriptions and second `--compare` arg).
    let hook = r#"    if (-not $wordToComplete.StartsWith('-')) {
        $prevTokens = @($commandElements | ForEach-Object { $_.Extent.Text })
        if ($wordToComplete -ne '' -and $prevTokens.Count -gt 0 -and $prevTokens[-1] -eq $wordToComplete) {
            if ($prevTokens.Count -gt 1) { $prevTokens = $prevTokens[0..($prevTokens.Count - 2)] } else { $prevTokens = @() }
        }
        $prev = if ($prevTokens.Count -ge 1) { $prevTokens[-1] } else { '' }
        $prev2 = if ($prevTokens.Count -ge 2) { $prevTokens[-2] } else { '' }
        $dynKind = switch ($prev) {
            '--server'        { 'server-desc'; break }
            '--server-pin'    { 'server-desc'; break }
            '--server-unpin'  { 'pinned-server-desc'; break }
            '--server-remove' { 'custom-server-desc'; break }
            '--country'       { 'country-desc'; break }
            '--edit-note'     { 'run-id-desc'; break }
            '--compare'       { 'run-desc'; break }
            default           { '' }
        }
        if ($dynKind -eq '' -and $prev2 -eq '--compare' -and -not $prev.StartsWith('-')) {
            $dynKind = 'run-desc'
        }
        if ($dynKind -ne '') {
            $raw = & blip --complete $dynKind 2>$null
            if ($raw) {
                return $raw | ForEach-Object {
                    $parts = $_ -split "`t", 2
                    $val = $parts[0]
                    $tip = if ($parts.Count -gt 1 -and $parts[1]) { $parts[1] } else { $val }
                    [CompletionResult]::new($val, $val, [CompletionResultType]::ParameterValue, $tip)
                } | Where-Object { $_.CompletionText -like "$wordToComplete*" }
            }
            return @()
        }
    }

"#;

    let markers = [
        "    $completions = @(switch ($command) {",
        "    $completions = switch ($command) {",
    ];
    for marker in markers {
        if let Some(pos) = script.find(marker) {
            let mut out = String::with_capacity(script.len() + hook.len());
            out.push_str(&script[..pos]);
            out.push_str(hook);
            out.push_str(&script[pos..]);
            return out;
        }
    }
    script.to_string()
}
