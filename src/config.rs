use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::constants::terminal_supports_unicode;
use crate::theme::{normalize_theme_name, THEME_ORDER};

pub const CONFIG_ENV: &str = "BLIP_CONFIG";
pub const THEME_ENV: &str = "BLIP_THEME";
pub const CONFIG_KEYS: [&str; 15] = [
    "size",
    "duration",
    "streams",
    "max_bytes",
    "plan_down_mbps",
    "plan_up_mbps",
    "privacy",
    "color",
    "unicode",
    "db",
    "update_interval",
    "theme",
    "server",
    "country",
    "servers",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomServerEntry {
    pub id: Option<String>,
    pub name: String,
    pub country: String,
    pub location: Option<String>,
    pub kind: Option<String>,
    pub url: Option<String>,
    pub ping_url: Option<String>,
    pub down_url: Option<String>,
    pub up_url: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ConfigData {
    pub size: Option<u32>,
    pub duration: Option<u64>,
    pub streams: Option<usize>,
    pub max_bytes: Option<u64>,
    pub plan_down_mbps: Option<f64>,
    pub plan_up_mbps: Option<f64>,
    pub privacy: Option<bool>,
    pub color: Option<bool>,
    pub unicode: Option<bool>,
    pub db: Option<String>,
    pub update_interval: Option<String>,
    pub theme: Option<String>,
    pub server: Option<String>,
    pub country: Option<String>,
    pub servers: Vec<CustomServerEntry>,
}

#[derive(Debug, Clone)]
pub struct ResolvedSettings {
    pub size: u32,
    pub duration: Option<u64>,
    pub streams: Option<usize>,
    pub max_bytes: Option<u64>,
    pub plan_down_mbps: Option<f64>,
    pub plan_up_mbps: Option<f64>,
    pub db: PathBuf,
    pub privacy: bool,
    pub no_color: bool,
    pub unicode: bool,
    pub theme: String,
    pub server: Option<String>,
    pub country: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct CliOverrides {
    pub size: Option<u32>,
    pub duration: Option<u64>,
    pub streams: Option<usize>,
    pub max_bytes: Option<u64>,
    pub plan_down_mbps: Option<f64>,
    pub plan_up_mbps: Option<f64>,
    pub db: Option<PathBuf>,
    pub privacy: Option<bool>,
    pub no_color: Option<bool>,
    pub unicode: Option<bool>,
    pub theme: Option<String>,
    pub server: Option<String>,
    pub country: Option<String>,
}

pub fn blip_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".blip")
}

pub fn default_db_path() -> PathBuf {
    blip_dir().join("history.db")
}

pub fn config_path() -> PathBuf {
    if let Ok(raw) = std::env::var(CONFIG_ENV) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return expand_tilde(trimmed);
        }
    }
    blip_dir().join("config.json")
}

pub fn expand_tilde(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    } else if raw == "~" {
        if let Some(home) = dirs::home_dir() {
            return home;
        }
    }
    PathBuf::from(raw)
}

pub fn load_config(path: Option<&Path>) -> (ConfigData, Vec<String>) {
    let target = path.map(|p| p.to_path_buf()).unwrap_or_else(config_path);

    let raw = match std::fs::read_to_string(&target) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return (ConfigData::default(), vec![])
        }
        Err(e) => {
            return (
                ConfigData::default(),
                vec![format!("could not read {}: {e}", target.display())],
            )
        }
    };

    let data: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => {
            return (
                ConfigData::default(),
                vec![format!("{} is not valid JSON: {e}", target.display())],
            )
        }
    };

    let Some(obj) = data.as_object() else {
        return (
            ConfigData::default(),
            vec![format!("{} must contain a JSON object", target.display())],
        );
    };

    let mut settings = ConfigData::default();
    let mut issues = Vec::new();

    for (key, value) in obj {
        if !CONFIG_KEYS.contains(&key.as_str()) {
            issues.push(format!("unknown key '{key}'"));
            continue;
        }
        match key.as_str() {
            "size" => {
                if let Some(n) = value.as_u64() {
                    if matches!(n, 25 | 50 | 100) {
                        settings.size = Some(n as u32);
                    } else {
                        issues.push("size must be 25, 50, or 100".to_string());
                    }
                } else {
                    issues.push("size must be 25, 50, or 100".to_string());
                }
            }
            "duration" => {
                if let Some(n) = value.as_u64() {
                    if (2..=60).contains(&n) {
                        settings.duration = Some(n);
                    } else {
                        issues.push("duration must be an integer between 2 and 60".to_string());
                    }
                } else {
                    issues.push("duration must be an integer between 2 and 60".to_string());
                }
            }
            "streams" => {
                if let Some(n) = value.as_u64() {
                    if (1..=16).contains(&n) {
                        settings.streams = Some(n as usize);
                    } else {
                        issues.push("streams must be an integer between 1 and 16".to_string());
                    }
                } else if value.as_str().is_some_and(|s| s.trim().eq_ignore_ascii_case("auto")) {
                    settings.streams = None;
                } else {
                    issues.push("streams must be 'auto' or an integer between 1 and 16".to_string());
                }
            }
            "max_bytes" => {
                if let Some(n) = value.as_u64() {
                    if (10..=10_000).contains(&n) {
                        settings.max_bytes = Some(n);
                    } else {
                        issues.push("max_bytes (MB) must be between 10 and 10000".to_string());
                    }
                } else {
                    issues.push("max_bytes (MB) must be an integer between 10 and 10000".to_string());
                }
            }
            "plan_down_mbps" => {
                if let Some(n) = value.as_f64() {
                    if n.is_finite() && (0.5..=100_000.0).contains(&n) {
                        settings.plan_down_mbps = Some(n);
                    } else {
                        issues.push("plan_down_mbps must be between 0.5 and 100000".to_string());
                    }
                } else {
                    issues.push("plan_down_mbps must be a number between 0.5 and 100000".to_string());
                }
            }
            "plan_up_mbps" => {
                if let Some(n) = value.as_f64() {
                    if n.is_finite() && (0.5..=100_000.0).contains(&n) {
                        settings.plan_up_mbps = Some(n);
                    } else {
                        issues.push("plan_up_mbps must be between 0.5 and 100000".to_string());
                    }
                } else {
                    issues.push("plan_up_mbps must be a number between 0.5 and 100000".to_string());
                }
            }
            "privacy" => match value.as_bool() {
                Some(b) => settings.privacy = Some(b),
                None => issues.push("privacy must be true or false".to_string()),
            },
            "color" => match value.as_bool() {
                Some(b) => settings.color = Some(b),
                None => issues.push("color must be true or false".to_string()),
            },
            "unicode" => match value.as_bool() {
                Some(b) => settings.unicode = Some(b),
                None => issues.push("unicode must be true or false".to_string()),
            },
            "db" => match value.as_str() {
                Some(s) if !s.trim().is_empty() => settings.db = Some(s.trim().to_string()),
                _ => issues.push("db must be a non-empty path string".to_string()),
            },
            "server" => match value.as_str() {
                Some(s) if !s.trim().is_empty() => settings.server = Some(s.trim().to_string()),
                _ => issues.push("server must be a non-empty string".to_string()),
            },
            "country" => match value.as_str() {
                Some(s) if !s.trim().is_empty() => settings.country = Some(s.trim().to_string()),
                _ => issues.push("country must be a non-empty country code or name".to_string()),
            },
            "servers" => match value.as_array() {
                Some(arr) => {
                    for (idx, item) in arr.iter().enumerate() {
                        match parse_custom_server_entry(item, idx) {
                            Ok(entry) => settings.servers.push(entry),
                            Err(msg) => issues.push(msg),
                        }
                    }
                }
                None => issues.push("servers must be a JSON array".to_string()),
            },
            "update_interval" => {
                if let Some(n) = value.as_i64() {
                    if n >= 0 {
                        settings.update_interval = Some(n.to_string());
                    } else {
                        issues
                            .push("update_interval must be seconds or 30s/15m/24h/7d".to_string());
                    }
                } else if let Some(s) = value.as_str() {
                    let norm = s.trim().to_lowercase();
                    if is_valid_interval_str(&norm) {
                        settings.update_interval = Some(norm);
                    } else {
                        issues
                            .push("update_interval must be seconds or 30s/15m/24h/7d".to_string());
                    }
                } else {
                    issues.push("update_interval must be seconds or 30s/15m/24h/7d".to_string());
                }
            }
            "theme" => match value.as_str() {
                Some(s) if THEME_ORDER.contains(&s.trim().to_lowercase().as_str()) => {
                    settings.theme = Some(s.trim().to_lowercase());
                }
                _ => issues.push(format!("theme must be one of {}", THEME_ORDER.join(", "))),
            },
            _ => {}
        }
    }

    (settings, issues)
}

fn is_valid_interval_str(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let bytes = s.as_bytes();
    let last = *bytes.last().unwrap();
    let digits = if matches!(last, b's' | b'm' | b'h' | b'd') {
        s[..s.len() - 1].trim()
    } else {
        s
    };
    !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
}

pub fn resolve_settings(cli: &CliOverrides, config: &ConfigData) -> ResolvedSettings {
    let use_unicode = if let Some(u) = cli.unicode {
        u
    } else if env_truthy("BLIP_NO_UNICODE") {
        false
    } else if let Some(u) = config.unicode {
        u
    } else {
        terminal_supports_unicode()
    };

    let env_theme = std::env::var(THEME_ENV)
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    let theme = if let Some(ref t) = cli.theme {
        normalize_theme_name(t).to_string()
    } else if THEME_ORDER.contains(&env_theme.as_str()) {
        env_theme
    } else if let Some(ref t) = config.theme {
        normalize_theme_name(t).to_string()
    } else {
        "default".to_string()
    };

    let size = cli.size.or(config.size).unwrap_or(50);
    let duration = cli
        .duration
        .or_else(|| env_u64("BLIP_DURATION", 2, 60))
        .or(config.duration);
    let streams = cli
        .streams
        .or_else(|| env_u64("BLIP_STREAMS", 1, 16).map(|v| v as usize))
        .or(config.streams);
    let max_bytes = cli
        .max_bytes
        .or_else(|| env_u64("BLIP_MAX_BYTES", 10, 10_000))
        .or(config.max_bytes);
    let plan_down_mbps = cli.plan_down_mbps.or(config.plan_down_mbps);
    let plan_up_mbps = cli.plan_up_mbps.or(config.plan_up_mbps);
    let db = cli
        .db
        .clone()
        .or_else(|| config.db.as_deref().map(expand_tilde))
        .unwrap_or_else(default_db_path);
    let privacy = cli.privacy.or(config.privacy).unwrap_or(false);
    let no_color = cli
        .no_color
        .unwrap_or_else(|| !config.color.unwrap_or(true));

    let server = cli.server.clone().or_else(|| config.server.clone());
    let country = cli.country.clone().or_else(|| config.country.clone());

    ResolvedSettings {
        size,
        duration,
        streams,
        max_bytes,
        plan_down_mbps,
        plan_up_mbps,
        db,
        privacy,
        no_color,
        unicode: use_unicode,
        theme,
        server,
        country,
    }
}

fn env_u64(key: &str, min: u64, max: u64) -> Option<u64> {
    std::env::var(key)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&v| (min..=max).contains(&v))
}

pub fn env_truthy(key: &str) -> bool {
    matches!(
        std::env::var(key)
            .unwrap_or_default()
            .trim()
            .to_lowercase()
            .as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn is_http_url(s: &str) -> bool {
    s.starts_with("https://") || s.starts_with("http://")
}

fn opt_non_empty_str(obj: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn parse_custom_server_entry(value: &Value, idx: usize) -> Result<CustomServerEntry, String> {
    let Some(obj) = value.as_object() else {
        return Err(format!("servers[{idx}] must be a JSON object"));
    };
    let name = opt_non_empty_str(obj, "name")
        .ok_or_else(|| format!("servers[{idx}].name must be a non-empty string"))?;
    let country = opt_non_empty_str(obj, "country").unwrap_or_else(|| "CUSTOM".to_string());
    let id = opt_non_empty_str(obj, "id");
    let location = opt_non_empty_str(obj, "location");
    let kind = opt_non_empty_str(obj, "type").map(|t| t.to_ascii_lowercase());
    if let Some(ref k) = kind {
        if !matches!(k.as_str(), "http" | "statichttp" | "librespeed") {
            return Err(format!(
                "servers[{idx}].type must be 'librespeed' or 'http'"
            ));
        }
    }

    let url = opt_non_empty_str(obj, "url");
    let ping_url = opt_non_empty_str(obj, "ping_url");
    let down_url = opt_non_empty_str(obj, "down_url");
    let up_url = opt_non_empty_str(obj, "up_url");

    for (field, val) in [
        ("url", &url),
        ("ping_url", &ping_url),
        ("down_url", &down_url),
        ("up_url", &up_url),
    ] {
        if let Some(u) = val {
            if !is_http_url(u) {
                return Err(format!(
                    "servers[{idx}].{field} must start with https:// or http://"
                ));
            }
        }
    }

    if url.is_none() && down_url.is_none() {
        return Err(format!(
            "servers[{idx}] requires either 'url' or 'down_url'"
        ));
    }

    Ok(CustomServerEntry {
        id,
        name,
        country,
        location,
        kind,
        url,
        ping_url,
        down_url,
        up_url,
    })
}
