use std::fs;
use std::io::Read;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use crate::config::{blip_dir, CustomServerEntry};
use crate::constants::{read_bounded_string, strip_terminal_escapes, USER_AGENT_BROWSER, VERSION};
use crate::engine::parse_server_timing_ms;

const LIBRESPEED_SERVERS_URL: &str = "https://librespeed.org/backend-servers/servers.php";
const SERVERS_CACHE_TTL: Duration = Duration::from_secs(24 * 3600);
const MAX_LIBRESPEED_CATALOG_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    Cloudflare,
    LibreSpeed,
    StaticHttp,
}

impl ProviderKind {
    pub fn label(self) -> &'static str {
        match self {
            ProviderKind::Cloudflare => "cloudflare",
            ProviderKind::LibreSpeed => "librespeed",
            ProviderKind::StaticHttp => "http",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerSpec {
    pub id: String,
    pub name: String,
    pub country: String,
    pub location: String,
    pub provider: ProviderKind,
    pub host: String,
    pub ping_url: String,
    pub down_url: String,
    pub up_url: String,
}

impl ServerSpec {
    pub fn cloudflare() -> Self {
        Self {
            id: "cloudflare".to_string(),
            name: "Cloudflare Anycast".to_string(),
            country: "AUTO".to_string(),
            location: "Nearest Edge (Anycast)".to_string(),
            provider: ProviderKind::Cloudflare,
            host: "speed.cloudflare.com".to_string(),
            ping_url: "https://speed.cloudflare.com/__down?bytes=0".to_string(),
            down_url: "https://speed.cloudflare.com/__down".to_string(),
            up_url: "https://speed.cloudflare.com/__up".to_string(),
        }
    }

    pub fn is_cloudflare(&self) -> bool {
        self.provider == ProviderKind::Cloudflare
    }

    pub fn edge_label(&self) -> String {
        if self.is_cloudflare() {
            "speed.cloudflare.com (Anycast)".to_string()
        } else {
            format!("{} ({})", self.host, self.country)
        }
    }

    pub fn colo_label(&self) -> String {
        if self.is_cloudflare() {
            "Detecting...".to_string()
        } else {
            format!("{} ({})", self.country, self.location)
        }
    }

    pub fn cross_host_upload_host(&self) -> Option<String> {
        let down_host = url_host(&self.down_url);
        let up_host = url_host(&self.up_url);
        if !down_host.is_empty() && !up_host.is_empty() && !down_host.eq_ignore_ascii_case(&up_host)
        {
            Some(up_host)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LibreSpeedRaw {
    id: Option<serde_json::Value>,
    name: Option<String>,
    server: Option<String>,
    #[serde(rename = "dlURL")]
    dl_url: Option<String>,
    #[serde(rename = "ulURL")]
    ul_url: Option<String>,
    #[serde(rename = "pingURL")]
    ping_url: Option<String>,
    country: Option<String>,
}

pub fn default_servers_cache_path() -> PathBuf {
    blip_dir().join("servers.json")
}

pub fn builtin_servers() -> Vec<ServerSpec> {
    let static_nodes = [
        (
            "hetzner-nbg1",
            "Hetzner Nuremberg",
            "DE",
            "Nuremberg, DE",
            "nbg1-speed.hetzner.com",
        ),
        (
            "hetzner-fsn1",
            "Hetzner Falkenstein",
            "DE",
            "Falkenstein, DE",
            "fsn1-speed.hetzner.com",
        ),
        (
            "hetzner-hel1",
            "Hetzner Helsinki",
            "FI",
            "Helsinki, FI",
            "hel1-speed.hetzner.com",
        ),
        (
            "hetzner-ash",
            "Hetzner Ashburn",
            "US",
            "Ashburn, VA, US",
            "ash-speed.hetzner.com",
        ),
        (
            "hetzner-hil",
            "Hetzner Hillsboro",
            "US",
            "Hillsboro, OR, US",
            "hil-speed.hetzner.com",
        ),
        (
            "hetzner-sin",
            "Hetzner Singapore",
            "SG",
            "Singapore, SG",
            "sin-speed.hetzner.com",
        ),
    ];

    let mut out = vec![ServerSpec::cloudflare()];
    for (id, name, country, location, host) in static_nodes {
        out.push(ServerSpec {
            id: id.to_string(),
            name: name.to_string(),
            country: country.to_string(),
            location: location.to_string(),
            provider: ProviderKind::StaticHttp,
            host: host.to_string(),
            // Root index has no nginx limit_req (unlike *.bin), keeping idle & loaded probes clean.
            ping_url: format!("https://{host}/"),
            down_url: format!("https://{host}/1GB.bin"),
            up_url: "https://speed.cloudflare.com/__up".to_string(),
        });
    }
    out
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    let is_cgnat = octets[0] == 100 && (octets[1] & 0b1100_0000) == 64;
    let is_benchmark = octets[0] == 198 && (octets[1] == 18 || octets[1] == 19);
    let is_reserved = octets[0] == 0 || octets[0] >= 240;
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_cgnat
        || is_benchmark
        || is_reserved)
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_ipv4(v4);
    }
    let segs = ip.segments();
    let is_link_local = (segs[0] & 0xffc0) == 0xfe80;
    let is_site_local = (segs[0] & 0xffc0) == 0xfec0;
    let is_unique_local = (segs[0] & 0xfe00) == 0xfc00;
    let is_doc = segs[0] == 0x2001 && segs[1] == 0x0db8;
    let is_v4_compat = segs[0..6] == [0, 0, 0, 0, 0, 0];
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_link_local
        || is_site_local
        || is_unique_local
        || is_doc
        || is_v4_compat)
}

fn validate_public_librespeed_base(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return None;
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '\\' | '?' | '#' | '@'))
    {
        return None;
    }

    let rest = if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("//") {
        r
    } else if trimmed.contains("://") {
        return None;
    } else {
        trimmed
    };

    let (authority, path_raw) = match rest.split_once('/') {
        Some((a, p)) => (a, Some(p)),
        None => (rest, None),
    };
    if authority.is_empty() {
        return None;
    }

    let (host_part, port_opt) = if let Some(after_open) = authority.strip_prefix('[') {
        let (addr_str, tail) = after_open.split_once(']')?;
        let ip = Ipv6Addr::from_str(addr_str).ok()?;
        if !is_public_ipv6(ip) {
            return None;
        }
        let port = if tail.is_empty() {
            None
        } else {
            Some(tail.strip_prefix(':')?)
        };
        (format!("[{addr_str}]"), port)
    } else {
        let (host_only, port) = match authority.split_once(':') {
            Some((h, p)) => {
                if p.contains(':') {
                    return None;
                }
                (h, Some(p))
            }
            None => (authority, None),
        };
        let host_clean = host_only.trim_end_matches('.');
        if host_clean.is_empty() || host_clean.len() > 253 {
            return None;
        }
        let host_lower = host_clean.to_ascii_lowercase();
        if let Ok(ip) = Ipv4Addr::from_str(&host_lower) {
            if !is_public_ipv4(ip) {
                return None;
            }
        } else {
            if host_lower == "localhost"
                || host_lower.ends_with(".localhost")
                || host_lower.ends_with(".local")
                || host_lower.ends_with(".internal")
            {
                return None;
            }
            let labels: Vec<&str> = host_lower.split('.').collect();
            if labels.len() < 2 {
                return None;
            }
            for label in &labels {
                if label.is_empty()
                    || label.len() > 63
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || !label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                {
                    return None;
                }
            }
            let tld = *labels.last().unwrap_or(&"");
            let valid_tld = (tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()))
                || (tld.starts_with("xn--") && tld.len() > 4);
            if !valid_tld {
                return None;
            }
        }
        (host_only.to_string(), port)
    };

    let authority_norm = if let Some(p) = port_opt {
        if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let port_num: u16 = p.parse().ok()?;
        if port_num == 0 {
            return None;
        }
        format!("{host_part}:{port_num}")
    } else {
        host_part
    };

    let path_norm = if let Some(p) = path_raw {
        let p_trimmed = p.trim_end_matches('/');
        if p_trimmed.is_empty() {
            String::new()
        } else {
            for seg in p_trimmed.split('/') {
                if seg.is_empty()
                    || seg == "."
                    || seg == ".."
                    || !seg
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~'))
                {
                    return None;
                }
            }
            format!("/{p_trimmed}")
        }
    } else {
        String::new()
    };

    let base_url = format!("https://{authority_norm}{path_norm}");
    Some((base_url, authority_norm))
}

fn validate_librespeed_rel_path(raw: Option<&str>, default: &str) -> Option<String> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Some(default.to_string());
    };
    if s.len() > 256
        || s.starts_with("//")
        || s.contains("://")
        || s.chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '\\' | '@' | '#'))
    {
        return None;
    }
    let (path_raw, query_opt) = match s.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (s, None),
    };
    let path = path_raw.strip_prefix('/').unwrap_or(path_raw);
    if path.is_empty() {
        return None;
    }
    for seg in path.split('/') {
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || !seg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~'))
        {
            return None;
        }
    }
    if let Some(q) = query_opt {
        if !q.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~' | '=' | '&' | '+' | '%')
        }) {
            return None;
        }
        Some(format!("{path}?{q}"))
    } else {
        Some(path.to_string())
    }
}

pub fn parse_librespeed_json(raw: &str) -> Vec<ServerSpec> {
    let Ok(items) = serde_json::from_str::<Vec<LibreSpeedRaw>>(raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (idx, item) in items.into_iter().enumerate() {
        let Some(base_raw) = item.server else {
            continue;
        };
        let Some((base_trimmed, host)) = validate_public_librespeed_base(&base_raw) else {
            continue;
        };
        let Some(dl_rel) = validate_librespeed_rel_path(item.dl_url.as_deref(), "garbage.php")
        else {
            continue;
        };
        let Some(ul_rel) = validate_librespeed_rel_path(item.ul_url.as_deref(), "empty.php") else {
            continue;
        };
        let Some(ping_rel) = validate_librespeed_rel_path(item.ping_url.as_deref(), "empty.php")
        else {
            continue;
        };

        let name = strip_terminal_escapes(item.name.as_deref().unwrap_or(&host), false)
            .trim()
            .to_string();
        let name = if name.is_empty() { host.clone() } else { name };
        let country = item
            .country
            .as_deref()
            .and_then(extract_country_code)
            .or_else(|| infer_country_from_name(&name))
            .unwrap_or_else(|| "INTL".to_string());

        let raw_id = match item.id {
            Some(serde_json::Value::Number(n)) => format!("ls-{n}"),
            Some(serde_json::Value::String(s)) if !s.trim().is_empty() => {
                format!("ls-{}", slugify(s.trim()))
            }
            _ => format!("ls-{}", idx + 1),
        };

        out.push(ServerSpec {
            id: raw_id,
            name: name.clone(),
            country,
            location: name,
            provider: ProviderKind::LibreSpeed,
            host,
            ping_url: format!("{base_trimmed}/{ping_rel}"),
            down_url: format!("{base_trimmed}/{dl_rel}"),
            up_url: format!("{base_trimmed}/{ul_rel}"),
        });
    }
    out
}

fn slugify(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

fn extract_country_code(raw: &str) -> Option<String> {
    let t = raw.trim().to_ascii_uppercase();
    if t.len() == 2 && t.chars().all(|c| c.is_ascii_alphabetic()) {
        return Some(t);
    }
    None
}

const COUNTRY_NAMES: &[(&str, &str)] = &[
    ("indonesia", "ID"),
    ("belgium", "BE"),
    ("germany", "DE"),
    ("france", "FR"),
    ("netherlands", "NL"),
    ("united kingdom", "GB"),
    ("england", "GB"),
    ("scotland", "GB"),
    ("uk", "GB"),
    ("switzerland", "CH"),
    ("finland", "FI"),
    ("sweden", "SE"),
    ("norway", "NO"),
    ("denmark", "DK"),
    ("poland", "PL"),
    ("italy", "IT"),
    ("spain", "ES"),
    ("portugal", "PT"),
    ("austria", "AT"),
    ("ireland", "IE"),
    ("greece", "GR"),
    ("serbia", "RS"),
    ("czech republic", "CZ"),
    ("czechia", "CZ"),
    ("romania", "RO"),
    ("hungary", "HU"),
    ("slovakia", "SK"),
    ("croatia", "HR"),
    ("bulgaria", "BG"),
    ("ukraine", "UA"),
    ("turkey", "TR"),
    ("israel", "IL"),
    ("united states", "US"),
    ("usa", "US"),
    ("canada", "CA"),
    ("brazil", "BR"),
    ("mexico", "MX"),
    ("chile", "CL"),
    ("argentina", "AR"),
    ("colombia", "CO"),
    ("singapore", "SG"),
    ("japan", "JP"),
    ("south korea", "KR"),
    ("hong kong", "HK"),
    ("taiwan", "TW"),
    ("thailand", "TH"),
    ("vietnam", "VN"),
    ("philippines", "PH"),
    ("malaysia", "MY"),
    ("india", "IN"),
    ("australia", "AU"),
    ("new zealand", "NZ"),
    ("south africa", "ZA"),
    ("united arab emirates", "AE"),
    ("uae", "AE"),
];

pub fn normalize_country_input(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() == 2 && trimmed.chars().all(|c| c.is_ascii_alphabetic()) {
        return Some(trimmed.to_ascii_uppercase());
    }
    let lower = trimmed.to_ascii_lowercase();
    for &(name, cc) in COUNTRY_NAMES {
        if lower == name {
            return Some(cc.to_string());
        }
    }
    None
}

fn infer_country_from_name(name: &str) -> Option<String> {
    if let Some((_, tail)) = name.rsplit_once(',') {
        let trimmed = tail.trim().trim_end_matches(')');
        if trimmed.len() == 2 && trimmed.chars().all(|c| c.is_ascii_alphabetic()) {
            return Some(trimmed.to_ascii_uppercase());
        }
    }
    if let Some(start) = name.rfind('(') {
        let inner = name[start + 1..].trim_end_matches(')').trim();
        if inner.len() == 2 && inner.chars().all(|c| c.is_ascii_alphabetic()) {
            return Some(inner.to_ascii_uppercase());
        }
    }
    let lower = name.to_ascii_lowercase();
    for &(kw, cc) in COUNTRY_NAMES {
        if lower.contains(kw) {
            return Some(cc.to_string());
        }
    }
    let city_hints = [
        ("brussels", "BE"),
        ("frankfurt", "DE"),
        ("nuremberg", "DE"),
        ("munich", "DE"),
        ("paris", "FR"),
        ("amsterdam", "NL"),
        ("london", "GB"),
        ("zurich", "CH"),
        ("helsinki", "FI"),
        ("stockholm", "SE"),
        ("warsaw", "PL"),
        ("poznan", "PL"),
        ("prague", "CZ"),
        ("belgrade", "RS"),
        ("novi sad", "RS"),
        ("athens", "GR"),
        ("milan", "IT"),
        ("roma", "IT"),
        ("madrid", "ES"),
        ("new york", "US"),
        ("chicago", "US"),
        ("dallas", "US"),
        ("los angeles", "US"),
        ("detroit", "US"),
        ("grand rapids", "US"),
        ("michigan", "US"),
        ("atlanta", "US"),
        ("denver", "US"),
        ("las vegas", "US"),
        ("seattle", "US"),
        ("miami", "US"),
        ("ashburn", "US"),
        ("hillsboro", "US"),
        ("san jose", "US"),
        ("phoenix", "US"),
        ("boston", "US"),
        ("toronto", "CA"),
        ("montreal", "CA"),
        ("tokyo", "JP"),
        ("mumbai", "IN"),
        ("sydney", "AU"),
    ];
    for (kw, cc) in city_hints {
        if lower.contains(kw) {
            return Some(cc.to_string());
        }
    }
    None
}

pub(crate) fn url_host(url: &str) -> String {
    let authority = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or(authority);
    if host.is_empty() {
        "custom".to_string()
    } else {
        host.to_string()
    }
}

fn is_static_file_url(url: &str) -> bool {
    let path = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url)
        .split_once('/')
        .map(|(_, p)| p)
        .unwrap_or("");
    let clean = path.split('?').next().unwrap_or(path).to_ascii_lowercase();
    [".bin", ".dat", ".img", ".iso", ".zip"]
        .iter()
        .any(|ext| clean.ends_with(ext))
}

pub fn custom_entries_to_specs(entries: &[CustomServerEntry]) -> Vec<ServerSpec> {
    let mut out = Vec::new();
    for (idx, entry) in entries.iter().enumerate() {
        let primary_url = entry
            .down_url
            .as_deref()
            .or(entry.url.as_deref())
            .unwrap_or("");
        let host = url_host(primary_url);
        let raw_id = entry
            .id
            .clone()
            .unwrap_or_else(|| slugify(&entry.name))
            .to_ascii_lowercase();
        let id = if raw_id.is_empty() {
            let host_slug = slugify(&host);
            if host_slug.is_empty() {
                format!("custom-{}", idx + 1)
            } else {
                host_slug
            }
        } else {
            raw_id
        };
        let country = normalize_country_input(&entry.country)
            .unwrap_or_else(|| entry.country.trim().to_ascii_uppercase());
        let location = entry.location.clone().unwrap_or_else(|| host.clone());

        let provider = match entry.kind.as_deref() {
            Some("http") | Some("statichttp") => ProviderKind::StaticHttp,
            Some("librespeed") => ProviderKind::LibreSpeed,
            _ if entry.down_url.is_some() => ProviderKind::StaticHttp,
            _ if is_static_file_url(primary_url) => ProviderKind::StaticHttp,
            _ => ProviderKind::LibreSpeed,
        };

        let (ping_url, down_url, up_url) = if provider == ProviderKind::LibreSpeed {
            let base = entry
                .url
                .as_deref()
                .or(entry.down_url.as_deref())
                .unwrap_or("")
                .trim_end_matches('/');
            (
                entry
                    .ping_url
                    .clone()
                    .unwrap_or_else(|| format!("{base}/empty.php")),
                entry
                    .down_url
                    .clone()
                    .unwrap_or_else(|| format!("{base}/garbage.php")),
                entry
                    .up_url
                    .clone()
                    .unwrap_or_else(|| format!("{base}/empty.php")),
            )
        } else {
            let dl = entry
                .down_url
                .as_deref()
                .or(entry.url.as_deref())
                .unwrap_or("")
                .to_string();
            (
                entry.ping_url.clone().unwrap_or_else(|| dl.clone()),
                dl,
                entry
                    .up_url
                    .clone()
                    .unwrap_or_else(|| "https://postman-echo.com/post".to_string()),
            )
        };

        out.push(ServerSpec {
            id,
            name: entry.name.clone(),
            country,
            location,
            provider,
            host,
            ping_url,
            down_url,
            up_url,
        });
    }
    out
}

#[cfg(test)]
pub fn load_server_catalog(cache_path: &Path, allow_network: bool) -> Vec<ServerSpec> {
    load_server_catalog_with_custom(cache_path, allow_network, &[])
}

pub fn load_server_catalog_with_custom(
    cache_path: &Path,
    allow_network: bool,
    custom: &[CustomServerEntry],
) -> Vec<ServerSpec> {
    load_server_catalog_inner(cache_path, allow_network, false, custom)
}

pub fn force_refresh_server_catalog_with_custom(
    cache_path: &Path,
    custom: &[CustomServerEntry],
) -> Vec<ServerSpec> {
    load_server_catalog_inner(cache_path, true, true, custom)
}

fn load_server_catalog_inner(
    cache_path: &Path,
    allow_network: bool,
    force_refresh: bool,
    custom: &[CustomServerEntry],
) -> Vec<ServerSpec> {
    let mut servers = custom_entries_to_specs(custom);
    for builtin in builtin_servers() {
        if !servers.iter().any(|existing| existing.id == builtin.id) {
            servers.push(builtin);
        }
    }

    let cache_fresh = !force_refresh
        && fs::metadata(cache_path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|mt| SystemTime::now().duration_since(mt).ok())
            .is_some_and(|age| age < SERVERS_CACHE_TTL);

    let cached_raw = if cache_path.exists() && (cache_fresh || !allow_network) {
        fs::read_to_string(cache_path).ok()
    } else if allow_network {
        if let Some(fetched) = fetch_librespeed_servers() {
            let _ = crate::export::atomic_write_private_file(cache_path, &fetched);
            Some(fetched)
        } else {
            fs::read_to_string(cache_path).ok()
        }
    } else {
        None
    };

    if let Some(raw) = cached_raw {
        for srv in parse_librespeed_json(&raw) {
            if !servers.iter().any(|existing| existing.id == srv.id) {
                servers.push(srv);
            }
        }
    }

    servers
}

fn fetch_librespeed_servers() -> Option<String> {
    fetch_librespeed_servers_from(LIBRESPEED_SERVERS_URL)
}

pub(crate) fn fetch_librespeed_servers_from(url: &str) -> Option<String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(6))
        .build();
    let resp = agent
        .get(url)
        .set("User-Agent", USER_AGENT_BROWSER)
        .call()
        .ok()?;
    if resp.status() != 200 {
        return None;
    }
    read_bounded_string(resp.into_reader(), MAX_LIBRESPEED_CATALOG_BYTES)
}

pub fn filter_servers<'a>(catalog: &'a [ServerSpec], query: &str) -> Vec<&'a ServerSpec> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return catalog.iter().collect();
    }
    let norm_cc = normalize_country_input(&q);
    catalog
        .iter()
        .filter(|s| {
            s.id.to_ascii_lowercase().contains(&q)
                || s.name.to_ascii_lowercase().contains(&q)
                || s.country.to_ascii_lowercase().contains(&q)
                || norm_cc
                    .as_deref()
                    .is_some_and(|cc| s.country.eq_ignore_ascii_case(cc))
                || s.location.to_ascii_lowercase().contains(&q)
                || s.host.to_ascii_lowercase().contains(&q)
        })
        .collect()
}

pub fn resolve_server(
    server_arg: Option<&str>,
    country_arg: Option<&str>,
    catalog: &[ServerSpec],
) -> Result<ServerSpec, String> {
    if let Some(raw) = server_arg {
        let q = raw.trim();
        if q.starts_with("https://") || q.starts_with("http://") {
            let host = url_host(q);
            let country = country_arg
                .and_then(normalize_country_input)
                .or_else(|| country_arg.map(|c| c.trim().to_ascii_uppercase()))
                .unwrap_or_else(|| "CUSTOM".to_string());
            if is_static_file_url(q) {
                return Ok(ServerSpec {
                    id: host.clone(),
                    name: format!("Custom ({host})"),
                    country,
                    location: host.clone(),
                    provider: ProviderKind::StaticHttp,
                    host,
                    ping_url: q.to_string(),
                    down_url: q.to_string(),
                    up_url: "https://postman-echo.com/post".to_string(),
                });
            }
            let base = q.trim_end_matches('/');
            return Ok(ServerSpec {
                id: host.clone(),
                name: format!("Custom ({host})"),
                country,
                location: host.clone(),
                provider: ProviderKind::LibreSpeed,
                host,
                ping_url: format!("{base}/empty.php"),
                down_url: format!("{base}/garbage.php"),
                up_url: format!("{base}/empty.php"),
            });
        }

        let q_lower = q.to_ascii_lowercase();
        let ls_id = format!("ls-{q_lower}");
        if let Some(exact) = catalog.iter().find(|s| {
            let sid = s.id.to_ascii_lowercase();
            sid == q_lower
                || sid == ls_id
                || s.host.to_ascii_lowercase() == q_lower
                || s.name.to_ascii_lowercase() == q_lower
        }) {
            return Ok(exact.clone());
        }
        if let Some(partial) = catalog.iter().find(|s| {
            s.name.to_ascii_lowercase().contains(&q_lower)
                || s.host.to_ascii_lowercase().contains(&q_lower)
        }) {
            return Ok(partial.clone());
        }
        return Err(format!(
            "unknown server '{q}' (run `blip --list-servers` to see available servers)"
        ));
    }

    if let Some(cc) = country_arg {
        let target = normalize_country_input(cc).unwrap_or_else(|| cc.trim().to_ascii_uppercase());
        if let Some(matched) = catalog
            .iter()
            .find(|s| s.country.eq_ignore_ascii_case(&target))
        {
            return Ok(matched.clone());
        }
        return Err(format!(
            "no server found for country '{cc}' (run `blip --list-servers` to see available countries)"
        ));
    }

    Ok(ServerSpec::cloudflare())
}

/// Probe a single server's HTTP RTT (ms) with 1 warmup request (reusing keep-alive TLS)
/// followed by 1 timed request, subtracting Cloudflare `Server-Timing` processing time if present.
pub fn probe_server_rtt_ms(server: &ServerSpec, timeout: Duration) -> Option<f64> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(timeout)
        .timeout_read(timeout)
        .timeout_write(timeout)
        .user_agent(USER_AGENT_BROWSER)
        .build();

    let call_once = |use_head: bool| -> Result<ureq::Response, Box<ureq::Error>> {
        let req = match server.provider {
            ProviderKind::Cloudflare => agent
                .get(&server.ping_url)
                .set("Accept", "*/*")
                .set("Origin", "https://speed.cloudflare.com")
                .set("Referer", "https://speed.cloudflare.com/")
                .set("Cache-Control", "no-cache"),
            ProviderKind::LibreSpeed => agent
                .get(&server.ping_url)
                .set("User-Agent", USER_AGENT_BROWSER),
            ProviderKind::StaticHttp if use_head => agent
                .head(&server.ping_url)
                .set("User-Agent", &format!("blip/{VERSION}")),
            ProviderKind::StaticHttp => agent
                .get(&server.ping_url)
                .set("User-Agent", &format!("blip/{VERSION}"))
                .set("Range", "bytes=0-0"),
        };
        req.call().map_err(Box::new)
    };

    let mut use_head = false;
    let warm = match call_once(false) {
        Ok(r) => r,
        Err(e)
            if server.provider == ProviderKind::StaticHttp
                && matches!(*e, ureq::Error::Status(405 | 416 | 501, _)) =>
        {
            use_head = true;
            call_once(true).ok()?
        }
        Err(_) => return None,
    };
    let _ = std::io::copy(&mut warm.into_reader().take(4096), &mut std::io::sink());

    let t0 = Instant::now();
    let resp = call_once(use_head).ok()?;
    let server_ms = resp
        .header("server-timing")
        .and_then(parse_server_timing_ms);
    let _ = std::io::copy(&mut resp.into_reader().take(4096), &mut std::io::sink());
    let raw_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let ms = match server_ms {
        Some(srv) if srv >= 0.0 && srv < raw_ms => (raw_ms - srv).max(0.1),
        _ => raw_ms,
    };
    Some(ms)
}

/// Probe up to 10 candidate servers in parallel (optionally filtered by country)
/// and return the lowest-RTT healthy server along with ranked `(id, rtt_ms)` probes.
pub fn pick_fastest_server(
    catalog: &[ServerSpec],
    country_filter: Option<&str>,
) -> (ServerSpec, Vec<(String, f64)>) {
    const MAX_CANDIDATES: usize = 10;

    let mut candidates: Vec<ServerSpec> = Vec::new();
    if let Some(cc) = country_filter {
        let target = normalize_country_input(cc).unwrap_or_else(|| cc.trim().to_ascii_uppercase());
        for s in catalog {
            if s.country.eq_ignore_ascii_case(&target) {
                candidates.push(s.clone());
                if candidates.len() >= MAX_CANDIDATES {
                    break;
                }
            }
        }
    }
    if candidates.is_empty() {
        // Always include Cloudflare first when present, then diverse built-ins and LibreSpeed nodes.
        if let Some(cf) = catalog.iter().find(|s| s.is_cloudflare()) {
            candidates.push(cf.clone());
        }
        for s in catalog {
            if candidates.len() >= MAX_CANDIDATES {
                break;
            }
            if !candidates.iter().any(|c| c.id == s.id) {
                candidates.push(s.clone());
            }
        }
    }
    if candidates.is_empty() {
        return (ServerSpec::cloudflare(), Vec::new());
    }

    let handles: Vec<_> = candidates
        .iter()
        .cloned()
        .map(|srv| {
            std::thread::spawn(move || {
                let rtt = probe_server_rtt_ms(&srv, Duration::from_secs(2));
                (srv, rtt)
            })
        })
        .collect();

    let mut results: Vec<(ServerSpec, f64)> = Vec::new();
    for h in handles {
        if let Ok((srv, Some(rtt))) = h.join() {
            if rtt.is_finite() && rtt >= 0.0 {
                results.push((srv, rtt));
            }
        }
    }
    results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));

    if let Some((winner, _)) = results.first().cloned() {
        let ranked = results
            .into_iter()
            .map(|(s, rtt)| (s.id, (rtt * 10.0).round() / 10.0))
            .collect();
        (winner, ranked)
    } else {
        (candidates[0].clone(), Vec::new())
    }
}
