use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{blip_dir, env_truthy};
use crate::constants::{read_bounded_string, strip_terminal_escapes, VERSION};

pub const REPO: &str = "picogeeks/blip";
pub const RELEASES_URL: &str = "https://github.com/picogeeks/blip/releases";
pub const DEFAULT_UPDATE_INTERVAL: u64 = 24 * 60 * 60;
pub const UPDATE_DISABLE_ENV: &str = "BLIP_NO_UPDATE_CHECK";
pub const UPDATE_INTERVAL_ENV: &str = "BLIP_UPDATE_INTERVAL";
pub const UPDATE_FAKE_LATEST_ENV: &str = "BLIP_UPDATE_FAKE_LATEST";
pub const UPDATE_FAKE_CHANNEL_ENV: &str = "BLIP_UPDATE_FAKE_CHANNEL";
pub const UPDATE_FAKE_NOTES_ENV: &str = "BLIP_UPDATE_FAKE_NOTES";
#[allow(dead_code)]
pub const RELEASE_NOTES_ENV: &str = "BLIP_RELEASE_NOTES";
#[allow(dead_code)]
pub const SHOW_RELEASE_NOTES: bool = true;
pub const EMBEDDED_CHANGELOG: &str = include_str!("../CHANGELOG.md");

const MAX_RELEASE_NOTES_BYTES: usize = 16 * 1024;
const MAX_RELEASE_ASSET_BYTES: usize = 256 * 1024;
const MAX_CHANGELOG_BYTES: usize = 512 * 1024;
const MAX_API_JSON_BYTES: usize = 256 * 1024;

pub fn default_update_cache_path() -> PathBuf {
    blip_dir().join("update.json")
}

/// Extract a single version section (without its `## [vX.Y.Z]` heading) from a
/// Keep-a-Changelog formatted document. Accepts `"0.10.0"`, `"v0.10.0"`, or `"v0.10.0-rc.1"`.
pub fn extract_changelog_section(changelog: &str, version_or_tag: &str) -> Option<String> {
    let raw = version_or_tag.trim().trim_start_matches('v');
    let base = raw.split('-').next().unwrap_or(raw).trim();
    if base.is_empty() {
        return None;
    }
    let mut capturing = false;
    let mut lines: Vec<&str> = Vec::new();
    for line in changelog.lines() {
        if capturing && line.starts_with("## ") {
            break;
        }
        if let Some(rest) = line.strip_prefix("## [") {
            if capturing {
                break;
            }
            let heading_ver = rest
                .split(']')
                .next()
                .unwrap_or("")
                .trim()
                .trim_start_matches('v');
            if heading_ver == raw || heading_ver == base {
                capturing = true;
            }
            continue;
        }
        if capturing {
            lines.push(line);
        }
    }
    let body = lines.join("\n").trim().to_string();
    if body.is_empty() {
        None
    } else {
        Some(body)
    }
}

/// Return the embedded changelog section for the currently installed `VERSION`, if present.
pub fn current_version_changelog() -> Option<String> {
    extract_changelog_section(EMBEDDED_CHANGELOG, VERSION)
}

/// Extract the `### Highlights` subsection from a release's changelog body, if present.
pub fn extract_highlights_section(section: &str) -> Option<String> {
    let mut capturing = false;
    let mut lines: Vec<&str> = Vec::new();
    for line in section.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("### ") || trimmed.starts_with("## ") {
            if capturing {
                break;
            }
            if trimmed.eq_ignore_ascii_case("### highlights") {
                capturing = true;
            }
            continue;
        }
        if capturing {
            lines.push(line);
        }
    }
    let body = lines.join("\n").trim().to_string();
    if body.is_empty() {
        None
    } else {
        Some(body)
    }
}

/// Returns `true` when `section` contains a `### Highlights` block plus at least
/// one additional `### ` subsection (so UIs can offer a Highlights/Details toggle).
pub fn has_details_beyond_highlights(section: &str) -> bool {
    if extract_highlights_section(section).is_none() {
        return false;
    }
    section.lines().any(|line| {
        let t = line.trim();
        t.starts_with("### ") && !t.eq_ignore_ascii_case("### highlights")
    })
}

/// Replace inline Markdown links `[label](https://...)` with just `label` so
/// raw GitHub URLs never clutter narrow terminal views.
pub fn strip_markdown_links(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(open_b) = rest.find('[') {
        out.push_str(&rest[..open_b]);
        let after_open = &rest[open_b + 1..];
        let Some(close_b) = after_open.find(']') else {
            out.push_str(&rest[open_b..]);
            return out;
        };
        let label = &after_open[..close_b];
        let after_close = &after_open[close_b + 1..];
        if let Some(after_paren) = after_close.strip_prefix('(') {
            if let Some(close_p) = after_paren.find(')') {
                let target = after_paren[..close_p].trim();
                if target.starts_with("http://") || target.starts_with("https://") {
                    out.push_str(label);
                    rest = &after_paren[close_p + 1..];
                    continue;
                }
            }
        }
        out.push('[');
        out.push_str(label);
        out.push(']');
        rest = after_close;
    }
    out.push_str(rest);
    out
}

/// Render a single Markdown release-note line cleanly for plain CLI output:
/// strips link URLs, bold `**` markers, and inline code backticks.
pub fn format_notes_plain_line(raw: &str) -> String {
    let linked = strip_markdown_links(raw.trim_end());
    let no_bold = linked.replace("**", "");
    let no_code = no_bold.replace('`', "");
    let trimmed_start = no_code.trim_start();
    let indent_len = no_code.len() - trimmed_start.len();
    if let Some(rest) = trimmed_start.strip_prefix("- ") {
        let bullet = if indent_len >= 2 { "  - " } else { "• " };
        crate::constants::to_ascii(&format!("{bullet}{rest}"))
    } else if let Some(rest) = trimmed_start.strip_prefix("### ") {
        crate::constants::to_ascii(rest.trim())
    } else {
        crate::constants::to_ascii(&no_code)
    }
}

fn sanitize_notes(raw: &str) -> Option<String> {
    let normalized = raw.replace("\r\n", "\n");
    let cleaned = strip_terminal_escapes(&normalized, true);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= MAX_RELEASE_NOTES_BYTES {
        return Some(trimmed.to_string());
    }
    let mut end = MAX_RELEASE_NOTES_BYTES;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    Some(format!("{}\n…", trimmed[..end].trim_end()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedVersion {
    pub parts: [u64; 4],
    pub stable: u8,
    pub prerelease: String,
}

impl Ord for ParsedVersion {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.parts
            .cmp(&other.parts)
            .then_with(|| self.stable.cmp(&other.stable))
            .then_with(|| self.prerelease.cmp(&other.prerelease))
    }
}

impl PartialOrd for ParsedVersion {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

pub fn parse_version(tag: &str) -> Option<ParsedVersion> {
    let s = tag.trim();
    if s.is_empty() {
        return None;
    }
    let s = s.strip_prefix('v').unwrap_or(s);
    // Strip build metadata (+...)
    let s = s.split('+').next().unwrap_or(s);
    let (ver_part, pre_part) = match s.split_once('-') {
        Some((v, p)) => (v, Some(p)),
        None => (s, None),
    };
    if let Some(p) = pre_part {
        if p.is_empty()
            || !p
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        {
            return None;
        }
    }
    let raw_parts: Vec<&str> = ver_part.split('.').collect();
    if raw_parts.is_empty()
        || raw_parts
            .iter()
            .any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()))
    {
        return None;
    }
    let mut parts = [0u64; 4];
    for (i, p) in raw_parts.iter().take(4).enumerate() {
        parts[i] = p.parse().ok()?;
    }
    let (stable, prerelease) = match pre_part {
        Some(p) => (0u8, p.to_string()),
        None => (1u8, String::new()),
    };
    Some(ParsedVersion {
        parts,
        stable,
        prerelease,
    })
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(n), Some(c)) => n > c,
        _ => false,
    }
}

pub fn is_same_version(a: &str, b: &str) -> bool {
    match (parse_version(a), parse_version(b)) {
        (Some(va), Some(vb)) => va == vb,
        _ => false,
    }
}

pub fn parse_update_interval(raw: Option<&str>) -> u64 {
    let Some(raw) = raw else {
        return DEFAULT_UPDATE_INTERVAL;
    };
    let s = raw.trim().to_lowercase();
    if s.is_empty() {
        return DEFAULT_UPDATE_INTERVAL;
    }
    let (digits, mult) = if let Some(d) = s.strip_suffix('s') {
        (d.trim(), 1u64)
    } else if let Some(d) = s.strip_suffix('m') {
        (d.trim(), 60u64)
    } else if let Some(d) = s.strip_suffix('h') {
        (d.trim(), 3600u64)
    } else if let Some(d) = s.strip_suffix('d') {
        (d.trim(), 86400u64)
    } else {
        (s.as_str(), 1u64)
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return DEFAULT_UPDATE_INTERVAL;
    }
    let n: u64 = digits.parse().unwrap_or(DEFAULT_UPDATE_INTERVAL);
    n.saturating_mul(mult).min(30 * 86400)
}

pub fn updates_disabled() -> bool {
    env_truthy(UPDATE_DISABLE_ENV)
}

pub fn auto_update_check_enabled() -> bool {
    if updates_disabled() {
        return false;
    }
    if std::env::var(UPDATE_FAKE_LATEST_ENV)
        .ok()
        .is_some_and(|v| !v.trim().is_empty())
    {
        return true;
    }
    detect_install_channel() != "source"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCache {
    pub checked_at: u64,
    pub latest: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub prompted: Option<String>,
    #[serde(default)]
    pub dismissed: Option<String>,
    #[serde(default)]
    pub remind: Option<bool>,
}

pub fn read_update_cache(path: &Path) -> Option<UpdateCache> {
    let raw = std::fs::read_to_string(path).ok()?;
    let mut cache: UpdateCache = serde_json::from_str(&raw).ok()?;
    cache.latest = strip_terminal_escapes(&cache.latest, false)
        .trim()
        .to_string();
    if cache.latest.is_empty() {
        return None;
    }
    cache.notes = cache.notes.as_deref().and_then(sanitize_notes);
    Some(cache)
}

pub fn write_update_cache(cache: &UpdateCache, path: &Path) {
    if let Ok(json) = serde_json::to_string_pretty(cache) {
        let _ = crate::export::atomic_write_private_file(path, &format!("{json}\n"));
    }
}

/// Fetch release notes for `tag` without burning GitHub REST API quota first:
/// 1) Attached `RELEASE_NOTES.md` asset on the GitHub Release (no API rate limit),
/// 2) `CHANGELOG.md` at that git tag on `raw.githubusercontent.com` (no API rate limit),
/// 3) GitHub Releases REST API `body` fallback (for older releases without `CHANGELOG.md`).
pub fn fetch_release_notes(tag: &str, timeout_secs: u64) -> Option<String> {
    if let Ok(fake) = std::env::var(UPDATE_FAKE_NOTES_ENV) {
        return sanitize_notes(&fake);
    }
    fetch_release_notes_from(
        RELEASES_URL,
        &format!("https://raw.githubusercontent.com/{REPO}"),
        &format!("https://api.github.com/repos/{REPO}"),
        tag,
        timeout_secs,
    )
}

pub fn fetch_release_notes_from(
    releases_base: &str,
    raw_repo_base: &str,
    api_repo_base: &str,
    tag: &str,
    timeout_secs: u64,
) -> Option<String> {
    let tag = tag.trim();
    if tag.is_empty() {
        return None;
    }
    let releases_base = releases_base.trim_end_matches('/');
    let raw_repo_base = raw_repo_base.trim_end_matches('/');
    let api_repo_base = api_repo_base.trim_end_matches('/');

    let agent = crate::tls::agent_builder()
        .timeout(Duration::from_secs(timeout_secs))
        .redirects(5)
        .user_agent(&format!("blip/{VERSION}"))
        .build();

    let asset_url = format!("{releases_base}/download/{tag}/RELEASE_NOTES.md");
    if let Ok(resp) = agent.get(&asset_url).call() {
        if resp.status() == 200 {
            if let Some(body) = read_bounded_string(resp.into_reader(), MAX_RELEASE_ASSET_BYTES) {
                if let Some(clean) = sanitize_notes(&body) {
                    return Some(clean);
                }
            }
        }
    }

    let raw_cl_url = format!("{raw_repo_base}/{tag}/CHANGELOG.md");
    if let Ok(resp) = agent.get(&raw_cl_url).call() {
        if resp.status() == 200 {
            if let Some(body) = read_bounded_string(resp.into_reader(), MAX_CHANGELOG_BYTES) {
                if let Some(sec) = extract_changelog_section(&body, tag) {
                    if let Some(clean) = sanitize_notes(&sec) {
                        return Some(clean);
                    }
                }
            }
        }
    }

    let api_url = format!("{api_repo_base}/releases/tags/{tag}");
    if let Ok(resp) = agent
        .get(&api_url)
        .set("Accept", "application/vnd.github+json")
        .call()
    {
        if resp.status() == 200 {
            if let Some(raw) = read_bounded_string(resp.into_reader(), MAX_API_JSON_BYTES) {
                if let Ok(data) = serde_json::from_str::<Value>(&raw) {
                    if let Some(body) = data.get("body").and_then(|v| v.as_str()) {
                        if let Some(clean) = sanitize_notes(body) {
                            return Some(clean);
                        }
                    }
                }
            }
        }
    }

    None
}

pub fn fetch_latest_release(timeout_secs: u64) -> Option<(String, String, Option<String>)> {
    if let Ok(fake) = std::env::var(UPDATE_FAKE_LATEST_ENV) {
        let fake = fake.trim();
        if !fake.is_empty() {
            let fake_notes = std::env::var(UPDATE_FAKE_NOTES_ENV)
                .ok()
                .and_then(|s| sanitize_notes(&s));
            return Some((
                fake.to_string(),
                format!("{RELEASES_URL}/tag/{fake}"),
                fake_notes,
            ));
        }
    }

    fetch_latest_release_from(
        RELEASES_URL,
        &format!("https://api.github.com/repos/{REPO}"),
        timeout_secs,
    )
}

pub fn fetch_latest_release_from(
    releases_base: &str,
    api_repo_base: &str,
    timeout_secs: u64,
) -> Option<(String, String, Option<String>)> {
    let releases_base = releases_base.trim_end_matches('/');
    let api_repo_base = api_repo_base.trim_end_matches('/');

    let agent = crate::tls::agent_builder()
        .timeout(Duration::from_secs(timeout_secs))
        .redirects(0)
        .user_agent(&format!("blip/{VERSION}"))
        .build();

    if let Ok(resp) = agent
        .get(&format!("{releases_base}/latest"))
        .set("Accept", "text/html")
        .call()
    {
        let status = resp.status();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if let Some(location) = resp.header("Location") {
                if location.contains("/releases/tag/") {
                    if let Some(raw_tag) = location.trim_end_matches('/').rsplit('/').next() {
                        let tag = raw_tag.split(['?', '#']).next().unwrap_or(raw_tag);
                        if parse_version(tag).is_some() {
                            return Some((
                                tag.to_string(),
                                format!("{releases_base}/tag/{tag}"),
                                None,
                            ));
                        }
                    }
                }
            }
        }
    }

    if let Ok(resp) = agent
        .get(&format!("{api_repo_base}/releases/latest"))
        .set("Accept", "application/vnd.github+json")
        .call()
    {
        if resp.status() == 200 {
            if let Some(raw) = read_bounded_string(resp.into_reader(), MAX_API_JSON_BYTES) {
                if let Ok(data) = serde_json::from_str::<Value>(&raw) {
                    if let Some(tag) = data.get("tag_name").and_then(|v| v.as_str()) {
                        if parse_version(tag).is_some() {
                            let fallback_url = format!("{releases_base}/tag/{tag}");
                            let expected_prefix = format!("{releases_base}/");
                            let official_prefix = format!("{RELEASES_URL}/");
                            let url = data
                                .get("html_url")
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|u| {
                                    (u.starts_with(&official_prefix) && is_safe_https_url(u))
                                        || (u.starts_with(&expected_prefix) && is_safe_url_chars(u))
                                })
                                .map(str::to_string)
                                .unwrap_or(fallback_url);
                            let notes = data
                                .get("body")
                                .and_then(|v| v.as_str())
                                .and_then(sanitize_notes);
                            return Some((tag.to_string(), url, notes));
                        }
                    }
                }
            }
        }
    }

    None
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateInfo {
    pub installed: String,
    pub latest: Option<String>,
    pub url: Option<String>,
    pub notes: Option<String>,
    pub update_available: bool,
    pub checked_at: Option<u64>,
    pub stale: bool,
    pub cached: bool,
    pub prompted: Option<String>,
    pub remind: bool,
    pub error: Option<String>,
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn check_for_update(
    force: bool,
    network: bool,
    cache_path: &Path,
    interval_override: Option<u64>,
) -> UpdateInfo {
    let now = now_epoch();
    if let Ok(fake) = std::env::var(UPDATE_FAKE_LATEST_ENV) {
        let fake = fake.trim();
        if !fake.is_empty() {
            let fake_notes = std::env::var(UPDATE_FAKE_NOTES_ENV)
                .ok()
                .and_then(|s| sanitize_notes(&s));
            return UpdateInfo {
                installed: VERSION.to_string(),
                latest: Some(fake.to_string()),
                url: Some(format!("{RELEASES_URL}/tag/{fake}")),
                notes: fake_notes,
                update_available: is_newer(fake, VERSION),
                checked_at: Some(now),
                stale: false,
                cached: false,
                prompted: None,
                remind: false,
                error: None,
            };
        }
    }

    let ttl = interval_override.unwrap_or_else(|| {
        let env_val = std::env::var(UPDATE_INTERVAL_ENV).ok();
        parse_update_interval(env_val.as_deref())
    });

    let mut cached = read_update_cache(cache_path);
    let fresh = cached
        .as_ref()
        .map(|c| now >= c.checked_at && (now - c.checked_at) < ttl)
        .unwrap_or(false);
    let mut fetched = false;

    if network && (force || !fresh) {
        if let Some((tag, url, api_notes)) = fetch_latest_release(5) {
            let prev_prompted = cached
                .as_ref()
                .and_then(|c| c.prompted.clone().or_else(|| c.dismissed.clone()));
            let prev_remind = cached.as_ref().and_then(|c| c.remind).unwrap_or(false);
            let same_tag = prev_prompted.as_deref() == Some(tag.as_str());
            let prev_notes = cached
                .as_ref()
                .filter(|c| c.latest == tag)
                .and_then(|c| c.notes.clone());
            // Fetch release notes for a newer or matching tag (never waste requests for older tags).
            let relevant_tag = is_newer(&tag, VERSION) || is_same_version(&tag, VERSION);
            let notes = if !relevant_tag {
                None
            } else if api_notes.is_some() {
                api_notes
            } else if prev_notes.is_some() && !force {
                prev_notes
            } else {
                fetch_release_notes(&tag, 4).or(prev_notes)
            };
            let new_cache = UpdateCache {
                checked_at: now,
                latest: tag.clone(),
                url: Some(url),
                notes,
                prompted: if same_tag { prev_prompted } else { None },
                dismissed: None,
                remind: if same_tag && prev_remind {
                    Some(true)
                } else {
                    None
                },
            };
            write_update_cache(&new_cache, cache_path);
            cached = Some(new_cache);
            fetched = true;
        }
    }

    let mut info = UpdateInfo {
        installed: VERSION.to_string(),
        latest: None,
        url: None,
        notes: None,
        update_available: false,
        checked_at: None,
        stale: false,
        cached: false,
        prompted: None,
        remind: false,
        error: None,
    };

    if let Some(ref c) = cached {
        let fallback_url = if parse_version(&c.latest).is_some() {
            format!("{RELEASES_URL}/tag/{}", c.latest.trim())
        } else {
            format!("{RELEASES_URL}/latest")
        };
        info.latest = Some(c.latest.clone());
        info.url = Some(sanitize_release_url(c.url.as_deref(), &fallback_url));
        info.notes = c.notes.clone();
        info.checked_at = Some(c.checked_at);
        info.update_available = is_newer(&c.latest, VERSION);
        info.cached = !fetched;
        info.stale = !fetched && !fresh;
        info.prompted = c.prompted.clone().or_else(|| c.dismissed.clone());
        info.remind = c.remind.unwrap_or(false);
    }

    if network && !fetched && (force || !fresh) {
        info.error = Some("could not reach github.com".to_string());
    }
    info
}

/// Resolve the release notes and release URL to display for an `UpdateInfo`,
/// ensuring we never display an older release's notes under the installed version heading.
pub fn effective_release_notes_and_url(info: &UpdateInfo) -> (Option<String>, String) {
    if info.update_available {
        let fallback = info
            .latest
            .as_deref()
            .filter(|t| parse_version(t).is_some())
            .map(|t| format!("{RELEASES_URL}/tag/{}", t.trim()))
            .unwrap_or_else(|| format!("{RELEASES_URL}/latest"));
        let url = sanitize_release_url(info.url.as_deref(), &fallback);
        return (info.notes.clone(), url);
    }
    let same_as_installed = info
        .latest
        .as_deref()
        .is_some_and(|l| is_same_version(l, &info.installed));
    if same_as_installed {
        let fallback = format!("{RELEASES_URL}/tag/v{}", info.installed);
        let url = sanitize_release_url(info.url.as_deref(), &fallback);
        return (info.notes.clone().or_else(current_version_changelog), url);
    }
    let fallback = format!("{RELEASES_URL}/latest");
    let url = if info.latest.is_some() {
        sanitize_release_url(info.url.as_deref(), &fallback)
    } else {
        fallback
    };
    (current_version_changelog(), url)
}

pub fn channel_label(channel: &str) -> &'static str {
    match channel {
        "standalone" => "standalone binary",
        "homebrew" => "Homebrew",
        "pipx" => "pipx",
        "uv" => "uv tool",
        "aur" => "Arch (AUR)",
        "pip" => "pip / PyPI",
        "npm" => "npm",
        "scoop" => "Scoop",
        "cargo" => "Cargo",
        "source" => "source checkout",
        _ => "standalone binary",
    }
}

fn has_pip_dist_info(exe: &Path) -> bool {
    let Some(bin_dir) = exe.parent() else {
        return false;
    };
    let Some(prefix) = bin_dir.parent() else {
        return false;
    };
    // Python virtual environments always place pyvenv.cfg at the env root
    if prefix.join("pyvenv.cfg").is_file() {
        return true;
    }
    // Windows pip installs: <prefix>/Scripts/blip.exe + <prefix>/Lib/site-packages or <prefix>/site-packages
    if dir_has_blip_dist_info(&prefix.join("Lib").join("site-packages"))
        || dir_has_blip_dist_info(&prefix.join("site-packages"))
    {
        return true;
    }
    // Unix pip user/global install: <prefix>/bin/blip + <prefix>/lib/python3.*/site-packages/blip_speedtest-*.dist-info
    let unix_lib = prefix.join("lib");
    if let Ok(entries) = std::fs::read_dir(&unix_lib) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("python")
                && (dir_has_blip_dist_info(&entry.path().join("site-packages"))
                    || dir_has_blip_dist_info(&entry.path().join("dist-packages")))
            {
                return true;
            }
        }
    }
    false
}

fn dir_has_blip_dist_info(site_dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(site_dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name.starts_with("blip_speedtest-") && name.ends_with(".dist-info") {
            return true;
        }
    }
    false
}

/// Pure, cross-platform install channel classifier from a resolved executable path.
pub fn detect_install_channel_from_path(exe: &Path, is_windows: bool, has_pacman: bool) -> String {
    let raw = exe.to_string_lossy().replace('\\', "/");
    let low = raw.to_ascii_lowercase();

    if low.contains("/cellar/") || low.contains("/homebrew/") || low.contains("/linuxbrew/") {
        return "homebrew".to_string();
    }
    if low.contains("/pipx/venvs/") {
        return "pipx".to_string();
    }
    if low.contains("/uv/tools/") {
        return "uv".to_string();
    }
    if low.contains("/node_modules/@picogeeks/blip-speedtest-")
        || low.contains("/.pnpm/@picogeeks+blip-speedtest")
    {
        return "npm".to_string();
    }
    if low.contains("/scoop/apps/blip") || low.contains("/scoop/shims/") {
        return "scoop".to_string();
    }
    if !is_windows && raw == "/usr/bin/blip" && has_pacman {
        return "aur".to_string();
    }
    if low.contains("/.cargo/bin/") {
        return "cargo".to_string();
    }
    if low.contains("/target/debug/") || low.contains("/target/release/") {
        return "source".to_string();
    }
    if low.contains("/library/python/")
        || low.contains("/appdata/roaming/python/")
        || low.contains("/site-packages/")
        || has_pip_dist_info(exe)
    {
        return "pip".to_string();
    }
    "standalone".to_string()
}

pub fn detect_install_channel() -> String {
    if let Ok(fake) = std::env::var(UPDATE_FAKE_CHANNEL_ENV) {
        let norm = fake.trim().to_lowercase();
        if matches!(
            norm.as_str(),
            "standalone"
                | "homebrew"
                | "pipx"
                | "uv"
                | "aur"
                | "pip"
                | "npm"
                | "scoop"
                | "cargo"
                | "source"
        ) {
            return norm;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let resolved = std::fs::canonicalize(&exe).unwrap_or(exe);
        return detect_install_channel_from_path(
            &resolved,
            cfg!(target_os = "windows"),
            Path::new("/var/lib/pacman").is_dir(),
        );
    }
    "standalone".to_string()
}

pub fn upgrade_command_for_os(channel: &str, is_windows: bool) -> String {
    match channel {
        "standalone" => {
            if is_windows {
                format!("irm {RELEASES_URL}/latest/download/install.ps1 | iex")
            } else {
                format!("curl -fsSL {RELEASES_URL}/latest/download/install.sh | bash")
            }
        }
        "homebrew" => "brew upgrade blip-speedtest".to_string(),
        "pipx" => "pipx upgrade blip-speedtest".to_string(),
        "uv" => "uv tool upgrade blip-speedtest".to_string(),
        "aur" => "yay -Syu blip-speedtest-bin".to_string(),
        "pip" => {
            if is_windows {
                "py -m pip install --upgrade blip-speedtest".to_string()
            } else {
                "python3 -m pip install --upgrade blip-speedtest".to_string()
            }
        }
        "npm" => "npm install -g @picogeeks/blip-speedtest@latest".to_string(),
        "scoop" => "scoop update blip".to_string(),
        "cargo" => "cargo install blip-speedtest --force".to_string(),
        "source" => "git pull && cargo build --release".to_string(),
        _ => format!("See {RELEASES_URL}/latest"),
    }
}

pub fn upgrade_command(channel: &str) -> String {
    upgrade_command_for_os(channel, cfg!(target_os = "windows"))
}

pub fn update_badge_text(info: Option<&UpdateInfo>) -> String {
    if let Some(i) = info {
        if i.update_available {
            if let Some(ref latest) = i.latest {
                return format!("↑ {latest} available · [U] upgrade");
            }
        }
    }
    String::new()
}

pub fn should_auto_prompt_update(
    info: Option<&UpdateInfo>,
    prompted: bool,
    testing: bool,
    modal_open: bool,
    max_y: u16,
    max_x: u16,
) -> bool {
    if prompted || testing || modal_open {
        return false;
    }
    let Some(i) = info else {
        return false;
    };
    if !i.update_available {
        return false;
    }
    let Some(ref latest) = i.latest else {
        return false;
    };
    if i.prompted.as_deref() == Some(latest.as_str()) && !i.remind {
        return false;
    }
    if max_y < 16 || (max_x as i32 - 6).min(76) < 48 {
        return false;
    }
    true
}

#[allow(dead_code)]
pub fn release_notes_enabled() -> bool {
    SHOW_RELEASE_NOTES || env_truthy(RELEASE_NOTES_ENV)
}

pub fn copy_to_clipboard(text: &str) -> bool {
    let cmds: &[(&str, &[&str])] = if cfg!(target_os = "windows") {
        &[("clip", &[])]
    } else {
        &[
            ("pbcopy", &[]),
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ]
    };
    for (bin, args) in cmds {
        if let Ok(mut child) = Command::new(bin)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            if let Ok(status) = child.wait() {
                if status.success() {
                    return true;
                }
            }
        }
    }
    false
}

fn is_safe_url_chars(url: &str) -> bool {
    !url.is_empty()
        && !url.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || matches!(
                    c,
                    '&' | '|' | '^' | '%' | '<' | '>' | '"' | '\'' | '\\' | '`' | ';'
                )
        })
}

/// Strictly validate that a URL is a well-formed `https://` URL free of control chars,
/// whitespace, or shell metacharacters before passing it to an OS browser launcher.
pub fn is_safe_https_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.starts_with('.') {
        return false;
    }
    is_safe_url_chars(url)
}

/// Constrain release page URLs to `https://github.com/picogeeks/blip/releases/...`,
/// falling back to a known-good GitHub Releases URL if tampered or malformed.
pub fn sanitize_release_url(candidate: Option<&str>, fallback: &str) -> String {
    let prefix = format!("{RELEASES_URL}/");
    if let Some(raw) = candidate {
        let trimmed = raw.trim();
        if trimmed.starts_with(&prefix) && is_safe_https_url(trimmed) {
            return trimmed.to_string();
        }
    }
    fallback.to_string()
}

pub fn open_url(url: &str) -> bool {
    if !is_safe_https_url(url) {
        return false;
    }
    if cfg!(target_os = "windows") {
        // Invoke ShellExecute via rundll32 directly rather than `cmd /C start` so no
        // shell metacharacter parsing can ever occur.
        return Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", url])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok();
    }
    if cfg!(target_os = "macos") {
        return Command::new("open")
            .arg(url)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok();
    }
    // Linux / WSL: handle WSL openers first, and avoid false-positive success over headless SSH.
    if std::env::var_os("WSL_DISTRO_NAME").is_some() {
        if Command::new("wslview")
            .arg(url)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
        {
            return true;
        }
        return Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", url])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok();
    }
    let has_gui = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    if !has_gui {
        return false;
    }
    Command::new("xdg-open")
        .arg(url)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

/// Open an existing local file or directory in the OS file manager without invoking a shell.
pub fn open_path(path: &Path) -> bool {
    if path.as_os_str().is_empty()
        || !path.exists()
        || path.to_string_lossy().chars().any(|c| c.is_control())
    {
        return false;
    }
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if cfg!(target_os = "windows") {
        return Command::new("explorer.exe")
            .arg(&resolved)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok();
    }
    if cfg!(target_os = "macos") {
        return Command::new("open")
            .arg(&resolved)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok();
    }
    if std::env::var_os("WSL_DISTRO_NAME").is_some() {
        if Command::new("wslview")
            .arg(&resolved)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
        {
            return true;
        }
        if let Ok(out) = Command::new("wslpath").arg("-w").arg(&resolved).output() {
            if out.status.success() {
                let win_path = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !win_path.is_empty() && !win_path.chars().any(|c| c.is_control()) {
                    return Command::new("explorer.exe")
                        .arg(&win_path)
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                        .is_ok();
                }
            }
        }
        return false;
    }
    let has_gui = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    if !has_gui {
        return false;
    }
    Command::new("xdg-open")
        .arg(&resolved)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

pub fn remember_update_prompt(version: &str, remind: bool, cache_path: &Path) {
    if version.is_empty() {
        return;
    }
    let mut cache = read_update_cache(cache_path).unwrap_or(UpdateCache {
        checked_at: now_epoch(),
        latest: version.to_string(),
        url: None,
        notes: None,
        prompted: None,
        dismissed: None,
        remind: None,
    });
    cache.prompted = Some(version.to_string());
    cache.remind = if remind { Some(true) } else { None };
    write_update_cache(&cache, cache_path);
}
