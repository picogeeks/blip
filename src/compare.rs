use chrono::NaiveDateTime;
use serde::Serialize;

use crate::bufferbloat::{compute_blip_score, compute_suitability, Rating};
use crate::constants::{
    format_edge_node, format_speed_parts, iface_media_type, mask_iface, mask_iface_ascii,
    split_legacy_iface_vpn, to_ascii, use_unicode, SpeedUnit, MASK_ASCII, MASK_VISUAL,
    MASK_VISUAL_EDGE, MASK_VISUAL_IP, MASK_VISUAL_SHORT,
};
use crate::engine::split_stored_public_ips;
use crate::export::{normalize_export_row, ExportRow};
use crate::history::HistoryRow;
use crate::theme::get_theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DeltaSentiment {
    Better,
    Worse,
    Same,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeltaPolarity {
    HigherIsBetter,
    LowerIsBetter,
}

#[derive(Debug, Clone, Serialize)]
pub struct MetricDelta {
    pub baseline: Option<f64>,
    pub target: Option<f64>,
    pub delta: Option<f64>,
    pub pct: Option<f64>,
    pub sentiment: DeltaSentiment,
}

impl MetricDelta {
    /// Compute delta and sentiment from values rounded to `decimals` (1 for ms/%,
    /// 2 for Mbps) so `displayed(B) - displayed(A) == displayed(Delta)` and any
    /// non-zero displayed delta always has a matching Better/Worse sentiment.
    fn compute(a: Option<f64>, b: Option<f64>, polarity: DeltaPolarity, decimals: u32) -> Self {
        let round_n = |v: f64| -> f64 {
            let factor = 10_f64.powi(decimals as i32);
            (v * factor).round() / factor
        };
        let eps = 0.5 / 10_f64.powi(decimals as i32);
        match (a, b) {
            (Some(raw_a), Some(raw_b)) => {
                let va = round_n(raw_a);
                let vb = round_n(raw_b);
                let raw = vb - va;
                let delta = round_n(raw);
                let is_same = raw.abs() < eps;
                let pct = if is_same {
                    Some(0.0)
                } else if va.abs() >= 0.1 {
                    let p = round1((raw / va) * 100.0);
                    if p.abs() <= 999.9 {
                        Some(p)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let sentiment = if is_same {
                    DeltaSentiment::Same
                } else {
                    match polarity {
                        DeltaPolarity::HigherIsBetter => {
                            if raw > 0.0 {
                                DeltaSentiment::Better
                            } else {
                                DeltaSentiment::Worse
                            }
                        }
                        DeltaPolarity::LowerIsBetter => {
                            if raw < 0.0 {
                                DeltaSentiment::Better
                            } else {
                                DeltaSentiment::Worse
                            }
                        }
                    }
                };
                Self {
                    baseline: Some(va),
                    target: Some(vb),
                    delta: Some(if is_same { 0.0 } else { delta }),
                    pct,
                    sentiment,
                }
            }
            _ => Self {
                baseline: a.map(round_n),
                target: b.map(round_n),
                delta: None,
                pct: None,
                sentiment: DeltaSentiment::Unknown,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SuitabilityDiff {
    pub label: &'static str,
    pub baseline: Rating,
    pub target: Rating,
    pub changed: bool,
    pub sentiment: DeltaSentiment,
}

#[derive(Debug, Clone, Serialize)]
pub struct EnvDiff {
    pub field: &'static str,
    pub baseline: String,
    pub target: String,
    #[serde(skip_serializing)]
    pub baseline_non_empty: bool,
    #[serde(skip_serializing)]
    pub target_non_empty: bool,
}

#[derive(Debug, Clone, Serialize)]
struct EnvDiffJson {
    field: &'static str,
    baseline: Option<String>,
    target: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CompareDeltas {
    pub download_mbps: MetricDelta,
    pub upload_mbps: MetricDelta,
    pub ping_ms: MetricDelta,
    pub jitter_ms: MetricDelta,
    pub packet_loss_pct: MetricDelta,
    pub down_loaded_med_ms: MetricDelta,
    pub down_loaded_p95_ms: MetricDelta,
    pub up_loaded_med_ms: MetricDelta,
    pub up_loaded_p95_ms: MetricDelta,
    pub down_bloat_ms: MetricDelta,
    pub up_bloat_ms: MetricDelta,
    pub score_baseline: Option<String>,
    pub score_target: Option<String>,
    pub score_sentiment: DeltaSentiment,
}

#[derive(Debug, Clone)]
pub struct CompareReport {
    pub baseline_id: i64,
    pub target_id: i64,
    pub baseline_at: String,
    pub target_at: String,
    pub baseline_note: String,
    pub target_note: String,
    pub baseline_row: HistoryRow,
    pub target_row: HistoryRow,
    pub privacy: bool,
    pub speed_unit: SpeedUnit,
    pub deltas: CompareDeltas,
    pub down_range_a: Option<(f64, f64)>,
    pub down_range_b: Option<(f64, f64)>,
    pub up_range_a: Option<(f64, f64)>,
    pub up_range_b: Option<(f64, f64)>,
    pub down_streams_a: Option<usize>,
    pub down_streams_b: Option<usize>,
    pub up_streams_a: Option<usize>,
    pub up_streams_b: Option<usize>,
    pub diagnosis_a: Option<String>,
    pub diagnosis_b: Option<String>,
    pub suitability: Vec<SuitabilityDiff>,
    pub env_diffs: Vec<EnvDiff>,
}

#[derive(Debug, Clone, Serialize)]
struct CompareJsonPayload {
    schema_version: u32,
    privacy_mode: bool,
    unit: &'static str,
    baseline: ExportRow,
    target: ExportRow,
    deltas: CompareDeltas,
    suitability: Vec<SuitabilityDiff>,
    environment_diff: Vec<EnvDiffJson>,
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn grade_rank(grade: &str) -> Option<u8> {
    match grade.trim() {
        "A+" => Some(0),
        "A" => Some(1),
        "B" => Some(2),
        "C" => Some(3),
        "D" => Some(4),
        "F" => Some(5),
        _ => None,
    }
}

fn clean_grade(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|g| grade_rank(g).is_some())
        .map(ToString::to_string)
}

fn rating_rank(r: Rating) -> u8 {
    match r {
        Rating::Good => 2,
        Rating::Fair => 1,
        Rating::Poor => 0,
    }
}

fn row_is_download_only(row: &HistoryRow) -> bool {
    row.upload_mbps <= 0.0 && row.up_mb <= 0.0 && row.up_latency_ms.is_none()
}

fn resolve_single_spec<'a>(rows: &[&'a HistoryRow], raw: &str) -> Result<&'a HistoryRow, String> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("latest") {
        return rows
            .first()
            .copied()
            .ok_or_else(|| "No saved test runs found in history.".to_string());
    }
    if trimmed.eq_ignore_ascii_case("prev") || trimmed.eq_ignore_ascii_case("previous") {
        return rows.get(1).copied().ok_or_else(|| {
            "Need at least 2 saved runs to resolve 'prev' (only 1 run found).".to_string()
        });
    }
    let digits = trimmed.strip_prefix('#').unwrap_or(trimmed);
    let id: i64 = digits.parse().map_err(|_| {
        format!(
            "Invalid run reference '{trimmed}'. Expected a run ID (e.g. 42), 'prev', or 'latest'."
        )
    })?;
    if id <= 0 {
        return Err(format!("Run ID must be positive (got {id})."));
    }
    rows.iter()
        .copied()
        .find(|r| r.id == id)
        .ok_or_else(|| format!("Run #{id} was not found in history."))
}

/// Resolve CLI `--compare [A] [B]` arguments against newest-first `rows`.
/// - `[]` -> `prev` vs `latest`
/// - `[A]` -> `A` vs `latest`
/// - `[A, B]` -> `A` vs `B`
pub fn resolve_compare_pair<'a>(
    rows: &[&'a HistoryRow],
    specs: &[String],
) -> Result<(&'a HistoryRow, &'a HistoryRow), String> {
    if rows.len() < 2 {
        return Err(format!(
            "Need at least 2 saved runs to compare (found {}). Run more tests first.",
            rows.len()
        ));
    }
    let (a, b) = match specs {
        [] => (rows[1], rows[0]),
        [single] => {
            let a = resolve_single_spec(rows, single)?;
            let b = rows[0];
            (a, b)
        }
        [first, second] => {
            let a = resolve_single_spec(rows, first)?;
            let b = resolve_single_spec(rows, second)?;
            (a, b)
        }
        _ => {
            return Err(
                "Too many arguments to --compare (expected at most 2 run IDs).".to_string(),
            );
        }
    };
    if a.id == b.id {
        return Err(format!(
            "Cannot compare run #{} with itself. Pass two distinct run IDs (or use `--compare` for prev vs latest).",
            a.id
        ));
    }
    Ok((a, b))
}

fn format_public_ip_summary(row: &HistoryRow) -> String {
    let (v4, v6) = split_stored_public_ips(&row.ip, &row.ip_v6);
    match (v4, v6) {
        (Some(a), Some(b)) => format!("{a} / {b}"),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => String::new(),
    }
}

pub fn build_comparison(
    a: &HistoryRow,
    b: &HistoryRow,
    privacy: bool,
    speed_unit: SpeedUnit,
) -> CompareReport {
    let score_obj_a = compute_blip_score(
        a.ping_ms,
        a.down_latency_ms,
        a.up_latency_ms,
        a.down_lat_p95_ms,
        a.up_lat_p95_ms,
    );
    let score_obj_b = compute_blip_score(
        b.ping_ms,
        b.down_latency_ms,
        b.up_latency_ms,
        b.down_lat_p95_ms,
        b.up_lat_p95_ms,
    );
    let score_a = clean_grade(a.bufferbloat_grade.as_deref())
        .or_else(|| score_obj_a.as_ref().map(|s| s.grade.to_string()));
    let score_b = clean_grade(b.bufferbloat_grade.as_deref())
        .or_else(|| score_obj_b.as_ref().map(|s| s.grade.to_string()));
    let score_sentiment = match (
        score_a.as_deref().and_then(grade_rank),
        score_b.as_deref().and_then(grade_rank),
    ) {
        (Some(ra), Some(rb)) => {
            if rb < ra {
                DeltaSentiment::Better
            } else if rb > ra {
                DeltaSentiment::Worse
            } else {
                DeltaSentiment::Same
            }
        }
        _ => DeltaSentiment::Unknown,
    };

    let up_a = if row_is_download_only(a) {
        None
    } else {
        Some(a.upload_mbps)
    };
    let up_b = if row_is_download_only(b) {
        None
    } else {
        Some(b.upload_mbps)
    };

    let deltas = CompareDeltas {
        download_mbps: MetricDelta::compute(
            Some(a.download_mbps),
            Some(b.download_mbps),
            DeltaPolarity::HigherIsBetter,
            2,
        ),
        upload_mbps: MetricDelta::compute(up_a, up_b, DeltaPolarity::HigherIsBetter, 2),
        ping_ms: MetricDelta::compute(
            Some(a.ping_ms),
            Some(b.ping_ms),
            DeltaPolarity::LowerIsBetter,
            1,
        ),
        jitter_ms: MetricDelta::compute(a.jitter_ms, b.jitter_ms, DeltaPolarity::LowerIsBetter, 1),
        packet_loss_pct: MetricDelta::compute(
            a.packet_loss_pct,
            b.packet_loss_pct,
            DeltaPolarity::LowerIsBetter,
            1,
        ),
        down_loaded_med_ms: MetricDelta::compute(
            a.down_latency_ms,
            b.down_latency_ms,
            DeltaPolarity::LowerIsBetter,
            1,
        ),
        down_loaded_p95_ms: MetricDelta::compute(
            a.down_lat_p95_ms,
            b.down_lat_p95_ms,
            DeltaPolarity::LowerIsBetter,
            1,
        ),
        up_loaded_med_ms: MetricDelta::compute(
            a.up_latency_ms,
            b.up_latency_ms,
            DeltaPolarity::LowerIsBetter,
            1,
        ),
        up_loaded_p95_ms: MetricDelta::compute(
            a.up_lat_p95_ms,
            b.up_lat_p95_ms,
            DeltaPolarity::LowerIsBetter,
            1,
        ),
        down_bloat_ms: MetricDelta::compute(
            score_obj_a.as_ref().and_then(|s| s.down_bloat_ms),
            score_obj_b.as_ref().and_then(|s| s.down_bloat_ms),
            DeltaPolarity::LowerIsBetter,
            1,
        ),
        up_bloat_ms: MetricDelta::compute(
            score_obj_a.as_ref().and_then(|s| s.up_bloat_ms),
            score_obj_b.as_ref().and_then(|s| s.up_bloat_ms),
            DeltaPolarity::LowerIsBetter,
            1,
        ),
        score_baseline: score_a,
        score_target: score_b,
        score_sentiment,
    };

    let suit_a = compute_suitability(
        a.download_mbps,
        a.upload_mbps,
        a.ping_ms,
        score_obj_a.as_ref().and_then(|s| s.down_bloat_ms),
        score_obj_a.as_ref().and_then(|s| s.up_bloat_ms),
        score_obj_a.as_ref().and_then(|s| s.p95_basis_ms),
        a.jitter_ms,
        a.packet_loss_pct,
    );
    let suit_b = compute_suitability(
        b.download_mbps,
        b.upload_mbps,
        b.ping_ms,
        score_obj_b.as_ref().and_then(|s| s.down_bloat_ms),
        score_obj_b.as_ref().and_then(|s| s.up_bloat_ms),
        score_obj_b.as_ref().and_then(|s| s.p95_basis_ms),
        b.jitter_ms,
        b.packet_loss_pct,
    );
    let pairs = [
        (&suit_a.web_streaming, &suit_b.web_streaming),
        (&suit_a.calls, &suit_b.calls),
        (&suit_a.gaming, &suit_b.gaming),
        (&suit_a.remote_shell, &suit_b.remote_shell),
    ];
    let suitability: Vec<SuitabilityDiff> = pairs
        .into_iter()
        .map(|(ra, rb)| {
            let changed = ra.rating != rb.rating;
            let sentiment = if !changed {
                DeltaSentiment::Same
            } else if rating_rank(rb.rating) > rating_rank(ra.rating) {
                DeltaSentiment::Better
            } else {
                DeltaSentiment::Worse
            };
            SuitabilityDiff {
                label: ra.label,
                baseline: ra.rating,
                target: rb.rating,
                changed,
                sentiment,
            }
        })
        .collect();

    let mut env_diffs = Vec::new();
    let (iface_a, vpn_a) = split_legacy_iface_vpn(&a.iface, &a.vpn);
    let (iface_b, vpn_b) = split_legacy_iface_vpn(&b.iface, &b.vpn);

    // Always detect environment changes from real values so the CHANGES section
    // stays structurally consistent between normal and Privacy Mode; renderers
    // redact sensitive values when `report.privacy` is true.
    let mut push_if_diff = |field: &'static str, va: String, vb: String| {
        let na = va.trim();
        let nb = vb.trim();
        if na != nb && (!na.is_empty() || !nb.is_empty()) {
            env_diffs.push(EnvDiff {
                field,
                baseline: if na.is_empty() {
                    "—".to_string()
                } else {
                    na.to_string()
                },
                target: if nb.is_empty() {
                    "—".to_string()
                } else {
                    nb.to_string()
                },
                baseline_non_empty: !na.is_empty(),
                target_non_empty: !nb.is_empty(),
            });
        }
    };
    push_if_diff("Server", a.server.clone(), b.server.clone());
    push_if_diff(
        "Edge",
        format_edge_node(&a.edge, false),
        format_edge_node(&b.edge, false),
    );
    push_if_diff("Interface", iface_a, iface_b);
    push_if_diff("VPN", vpn_a, vpn_b);
    push_if_diff("ISP", a.isp.clone(), b.isp.clone());
    push_if_diff(
        "Public IP",
        format_public_ip_summary(a),
        format_public_ip_summary(b),
    );

    let down_range_a = match (a.down_min_mbps, a.down_max_mbps) {
        (Some(lo), Some(hi)) => Some((lo, hi)),
        _ => None,
    };
    let down_range_b = match (b.down_min_mbps, b.down_max_mbps) {
        (Some(lo), Some(hi)) => Some((lo, hi)),
        _ => None,
    };
    let up_range_a = match (a.up_min_mbps, a.up_max_mbps) {
        (Some(lo), Some(hi)) if !row_is_download_only(a) => Some((lo, hi)),
        _ => None,
    };
    let up_range_b = match (b.up_min_mbps, b.up_max_mbps) {
        (Some(lo), Some(hi)) if !row_is_download_only(b) => Some((lo, hi)),
        _ => None,
    };

    CompareReport {
        baseline_id: a.id,
        target_id: b.id,
        baseline_at: a.tested_at.clone(),
        target_at: b.tested_at.clone(),
        baseline_note: a.note.clone(),
        target_note: b.note.clone(),
        baseline_row: a.clone(),
        target_row: b.clone(),
        privacy,
        speed_unit,
        deltas,
        down_range_a,
        down_range_b,
        up_range_a,
        up_range_b,
        down_streams_a: a.download_stream_count,
        down_streams_b: b.download_stream_count,
        up_streams_a: if row_is_download_only(a) {
            None
        } else {
            a.upload_stream_count
        },
        up_streams_b: if row_is_download_only(b) {
            None
        } else {
            b.upload_stream_count
        },
        diagnosis_a: a.diagnosis.clone(),
        diagnosis_b: b.diagnosis.clone(),
        suitability,
        env_diffs,
    }
}

pub fn format_speed_val(mbps: Option<f64>, unit: SpeedUnit) -> String {
    match mbps {
        Some(v) => {
            let (n, u) = format_speed_parts(v, unit, false);
            format!("{n} {u}")
        }
        None => to_ascii("—"),
    }
}

pub fn format_speed_delta(d: &MetricDelta, unit: SpeedUnit) -> String {
    let Some(diff) = d.delta else {
        return to_ascii("—");
    };
    if d.sentiment == DeltaSentiment::Same {
        return "same".to_string();
    }
    let sign = if diff > 0.0 { "+" } else { "-" };
    let (n, u) = format_speed_parts(diff.abs(), unit, false);
    match d.pct {
        Some(p) if p.abs() >= 0.05 => format!("{sign}{n} {u} ({p:+.1}%)"),
        _ => format!("{sign}{n} {u}"),
    }
}

/// Format a throughput delta to fit within `max_width` terminal cells.
/// Prefers full precision with `%`, then compact with `%`, and drops the
/// percentage completely rather than ever displaying a clipped percentage.
pub fn format_speed_delta_fit(d: &MetricDelta, unit: SpeedUnit, max_width: usize) -> String {
    let Some(diff) = d.delta else {
        return to_ascii("—");
    };
    if d.sentiment == DeltaSentiment::Same {
        return "same".to_string();
    }
    let full = format_speed_delta(d, unit);
    if full.chars().count() <= max_width {
        return full;
    }
    let sign = if diff > 0.0 { "+" } else { "-" };
    let (cn, cu) = format_speed_parts(diff.abs(), unit, true);
    if let Some(p) = d.pct.filter(|p| p.abs() >= 0.5) {
        let compact = format!("{sign}{cn}{cu} ({p:+.0}%)");
        if compact.chars().count() <= max_width {
            return compact;
        }
    }
    let (fn_s, fu) = format_speed_parts(diff.abs(), unit, false);
    let no_pct_full = format!("{sign}{fn_s} {fu}");
    if no_pct_full.chars().count() <= max_width {
        return no_pct_full;
    }
    format!("{sign}{cn}{cu}")
}

pub fn format_ms_val(v: Option<f64>) -> String {
    match v {
        Some(ms) => format!("{ms:.1} ms"),
        None => to_ascii("—"),
    }
}

pub fn format_ms_delta(d: &MetricDelta) -> String {
    let Some(diff) = d.delta else {
        return to_ascii("—");
    };
    if d.sentiment == DeltaSentiment::Same {
        return "same".to_string();
    }
    match d.pct {
        Some(p) if p.abs() >= 0.05 => format!("{diff:+.1} ms ({p:+.1}%)"),
        _ => format!("{diff:+.1} ms"),
    }
}

/// Format a millisecond delta to fit within `max_width` terminal cells.
/// Drops the percentage completely when it cannot fit in full so a clipped
/// figure (e.g. `(+19…` for `+190.9%`) can never be misread.
pub fn format_ms_delta_fit(d: &MetricDelta, max_width: usize) -> String {
    let Some(diff) = d.delta else {
        return to_ascii("—");
    };
    if d.sentiment == DeltaSentiment::Same {
        return "same".to_string();
    }
    let full = format_ms_delta(d);
    if full.chars().count() <= max_width {
        return full;
    }
    if let Some(p) = d.pct.filter(|p| p.abs() >= 0.5) {
        let compact = format!("{diff:+.1}ms ({p:+.0}%)");
        if compact.chars().count() <= max_width {
            return compact;
        }
    }
    let no_pct_full = format!("{diff:+.1} ms");
    if no_pct_full.chars().count() <= max_width {
        return no_pct_full;
    }
    format!("{diff:+.1}ms")
}

pub fn format_loss_val(v: Option<f64>) -> String {
    match v {
        Some(pct) => format!("{pct:.1}%"),
        None => to_ascii("—"),
    }
}

pub fn format_loss_delta(d: &MetricDelta) -> String {
    let Some(diff) = d.delta else {
        return to_ascii("—");
    };
    if d.sentiment == DeltaSentiment::Same {
        return "same".to_string();
    }
    format!("{diff:+.1}%")
}

pub fn format_range_str(range: Option<(f64, f64)>, unit: SpeedUnit) -> String {
    match range {
        Some((lo, hi)) if lo.is_finite() && hi.is_finite() => {
            let dash = if use_unicode() { "–" } else { "-" };
            match unit {
                SpeedUnit::Auto if hi >= 1_000_000.0 => {
                    format!("{:.1}{dash}{:.1} Tbps", lo / 1_000_000.0, hi / 1_000_000.0)
                }
                SpeedUnit::Auto if hi >= 1_000.0 => {
                    format!("{:.1}{dash}{:.1} Gbps", lo / 1_000.0, hi / 1_000.0)
                }
                SpeedUnit::Auto if hi < 1.0 && hi > 0.0 => {
                    format!("{:.0}{dash}{:.0} Kbps", lo * 1_000.0, hi * 1_000.0)
                }
                _ if hi >= 100.0 => format!("{lo:.0}{dash}{hi:.0} Mbps"),
                _ => format!("{lo:.1}{dash}{hi:.1} Mbps"),
            }
        }
        _ => to_ascii("—"),
    }
}

pub fn format_streams_pair(down: Option<usize>, up: Option<usize>) -> String {
    match (down, up) {
        (Some(d), Some(u)) => to_ascii(&format!("↓ {d} / ↑ {u}")),
        (Some(d), None) => to_ascii(&format!("↓ {d}")),
        (None, Some(u)) => to_ascii(&format!("↑ {u}")),
        (None, None) => to_ascii("—"),
    }
}

pub fn format_time_span_delta(a_ts: &str, b_ts: &str) -> String {
    let parse = |s: &str| {
        NaiveDateTime::parse_from_str(s.trim(), "%Y-%m-%d %H:%M")
            .or_else(|_| NaiveDateTime::parse_from_str(s.trim(), "%Y-%m-%d %H:%M:%S"))
            .ok()
    };
    let (Some(ta), Some(tb)) = (parse(a_ts), parse(b_ts)) else {
        return to_ascii("·");
    };
    let mins = (tb - ta).num_minutes();
    if mins == 0 {
        return "0m".to_string();
    }
    let sign = if mins > 0 { "+" } else { "-" };
    let abs_m = mins.unsigned_abs();
    let days = abs_m / (24 * 60);
    let hours = (abs_m % (24 * 60)) / 60;
    let rem_m = abs_m % 60;
    if days > 0 {
        if hours > 0 {
            format!("{sign}{days}d {hours}h")
        } else {
            format!("{sign}{days}d")
        }
    } else if hours > 0 {
        if rem_m > 0 {
            format!("{sign}{hours}h {rem_m}m")
        } else {
            format!("{sign}{hours}h")
        }
    } else {
        format!("{sign}{rem_m}m")
    }
}

pub fn format_env_value_tui(field: &str, raw: &str, non_empty: bool, privacy: bool) -> String {
    if !non_empty {
        return to_ascii("—");
    }
    if !privacy {
        return to_ascii(raw);
    }
    let masked = match field {
        "Interface" => mask_iface(raw),
        "Edge" => MASK_VISUAL_EDGE.to_string(),
        "VPN" => MASK_VISUAL_SHORT.to_string(),
        "Public IP" => MASK_VISUAL_IP.to_string(),
        _ => MASK_VISUAL.to_string(),
    };
    to_ascii(&masked)
}

fn format_env_value_pretty(field: &str, raw: &str, non_empty: bool, privacy: bool) -> String {
    if !non_empty {
        return to_ascii("—");
    }
    if !privacy {
        return to_ascii(raw);
    }
    match field {
        "Interface" => mask_iface_ascii(raw),
        _ => MASK_ASCII.to_string(),
    }
}

fn format_env_value_md(field: &str, raw: &str, non_empty: bool, privacy: bool) -> String {
    if !non_empty {
        return "—".to_string();
    }
    if !privacy {
        return format!("`{}`", md_escape(raw));
    }
    match field {
        "Interface" => {
            let media = iface_media_type(raw);
            if media.is_empty() {
                "`******`".to_string()
            } else {
                format!("{media} (`******`)")
            }
        }
        _ => "`******`".to_string(),
    }
}

pub fn render_compare_json(report: &CompareReport) -> String {
    let environment_diff: Vec<EnvDiffJson> = report
        .env_diffs
        .iter()
        .map(|e| {
            let redact = |raw: &str, non_empty: bool| -> Option<String> {
                if !non_empty {
                    return None;
                }
                if !report.privacy {
                    return Some(raw.to_string());
                }
                if e.field == "Interface" {
                    let media = iface_media_type(raw);
                    if media.is_empty() {
                        None
                    } else {
                        Some(media)
                    }
                } else {
                    None
                }
            };
            EnvDiffJson {
                field: e.field,
                baseline: redact(&e.baseline, e.baseline_non_empty),
                target: redact(&e.target, e.target_non_empty),
            }
        })
        .collect();
    let payload = CompareJsonPayload {
        schema_version: 1,
        privacy_mode: report.privacy,
        unit: report.speed_unit.as_str(),
        baseline: normalize_export_row(&report.baseline_row, report.privacy),
        target: normalize_export_row(&report.target_row, report.privacy),
        deltas: report.deltas.clone(),
        suitability: report.suitability.clone(),
        environment_diff,
    };
    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string())
}

fn md_escape(s: &str) -> String {
    s.replace('|', "\\|").replace(['\r', '\n'], " ")
}

pub fn render_compare_markdown(report: &CompareReport) -> String {
    let mut out = String::new();
    let unit = report.speed_unit;
    out.push_str(&format!(
        "## blip Compare: Run #{} vs Run #{}\n\n",
        report.baseline_id, report.target_id
    ));
    out.push_str(&format!(
        "- **Baseline (#{}):** `{}`{}\n",
        report.baseline_id,
        report.baseline_at,
        if report.baseline_note.is_empty() {
            String::new()
        } else {
            format!(" — {}", md_escape(&report.baseline_note))
        }
    ));
    out.push_str(&format!(
        "- **Target (#{}):** `{}`{}\n",
        report.target_id,
        report.target_at,
        if report.target_note.is_empty() {
            String::new()
        } else {
            format!(" — {}", md_escape(&report.target_note))
        }
    ));
    if report.privacy {
        out.push_str("- **Privacy Mode:** active (ISP/IP/Edge/VPN/Server redacted)\n");
    }
    out.push('\n');

    out.push_str(&format!(
        "| Metric | Baseline (#{}) | Target (#{}) | Delta |\n",
        report.baseline_id, report.target_id
    ));
    out.push_str("| :--- | ---: | ---: | ---: |\n");

    let d = &report.deltas;
    out.push_str(&format!(
        "| Download | {} | {} | {} |\n",
        format_speed_val(d.download_mbps.baseline, unit),
        format_speed_val(d.download_mbps.target, unit),
        format_speed_delta(&d.download_mbps, unit)
    ));
    if report.down_range_a.is_some() || report.down_range_b.is_some() {
        out.push_str(&format!(
            "| Download Range | {} | {} | — |\n",
            format_range_str(report.down_range_a, unit),
            format_range_str(report.down_range_b, unit)
        ));
    }
    out.push_str(&format!(
        "| Upload | {} | {} | {} |\n",
        format_speed_val(d.upload_mbps.baseline, unit),
        format_speed_val(d.upload_mbps.target, unit),
        format_speed_delta(&d.upload_mbps, unit)
    ));
    if report.up_range_a.is_some() || report.up_range_b.is_some() {
        out.push_str(&format!(
            "| Upload Range | {} | {} | — |\n",
            format_range_str(report.up_range_a, unit),
            format_range_str(report.up_range_b, unit)
        ));
    }
    if report.down_streams_a.is_some()
        || report.down_streams_b.is_some()
        || report.up_streams_a.is_some()
        || report.up_streams_b.is_some()
    {
        out.push_str(&format!(
            "| Streams | {} | {} | — |\n",
            format_streams_pair(report.down_streams_a, report.up_streams_a),
            format_streams_pair(report.down_streams_b, report.up_streams_b)
        ));
    }
    out.push_str(&format!(
        "| Idle Ping | {} | {} | {} |\n",
        format_ms_val(d.ping_ms.baseline),
        format_ms_val(d.ping_ms.target),
        format_ms_delta(&d.ping_ms)
    ));
    out.push_str(&format!(
        "| Jitter | {} | {} | {} |\n",
        format_ms_val(d.jitter_ms.baseline),
        format_ms_val(d.jitter_ms.target),
        format_ms_delta(&d.jitter_ms)
    ));
    out.push_str(&format!(
        "| Packet Loss | {} | {} | {} |\n",
        format_loss_val(d.packet_loss_pct.baseline),
        format_loss_val(d.packet_loss_pct.target),
        format_loss_delta(&d.packet_loss_pct)
    ));
    if d.down_loaded_med_ms.baseline.is_some() || d.down_loaded_med_ms.target.is_some() {
        out.push_str(&format!(
            "| Down Loaded (med) | {} | {} | {} |\n",
            format_ms_val(d.down_loaded_med_ms.baseline),
            format_ms_val(d.down_loaded_med_ms.target),
            format_ms_delta(&d.down_loaded_med_ms)
        ));
    }
    if d.down_loaded_p95_ms.baseline.is_some() || d.down_loaded_p95_ms.target.is_some() {
        out.push_str(&format!(
            "| Down Loaded (p95) | {} | {} | {} |\n",
            format_ms_val(d.down_loaded_p95_ms.baseline),
            format_ms_val(d.down_loaded_p95_ms.target),
            format_ms_delta(&d.down_loaded_p95_ms)
        ));
    }
    if d.up_loaded_med_ms.baseline.is_some() || d.up_loaded_med_ms.target.is_some() {
        out.push_str(&format!(
            "| Up Loaded (med) | {} | {} | {} |\n",
            format_ms_val(d.up_loaded_med_ms.baseline),
            format_ms_val(d.up_loaded_med_ms.target),
            format_ms_delta(&d.up_loaded_med_ms)
        ));
    }
    if d.up_loaded_p95_ms.baseline.is_some() || d.up_loaded_p95_ms.target.is_some() {
        out.push_str(&format!(
            "| Up Loaded (p95) | {} | {} | {} |\n",
            format_ms_val(d.up_loaded_p95_ms.baseline),
            format_ms_val(d.up_loaded_p95_ms.target),
            format_ms_delta(&d.up_loaded_p95_ms)
        ));
    }
    if d.down_bloat_ms.baseline.is_some() || d.down_bloat_ms.target.is_some() {
        out.push_str(&format!(
            "| Down Bloat (+Δ) | {} | {} | {} |\n",
            format_ms_val(d.down_bloat_ms.baseline),
            format_ms_val(d.down_bloat_ms.target),
            format_ms_delta(&d.down_bloat_ms)
        ));
    }
    if d.up_bloat_ms.baseline.is_some() || d.up_bloat_ms.target.is_some() {
        out.push_str(&format!(
            "| Up Bloat (+Δ) | {} | {} | {} |\n",
            format_ms_val(d.up_bloat_ms.baseline),
            format_ms_val(d.up_bloat_ms.target),
            format_ms_delta(&d.up_bloat_ms)
        ));
    }
    if d.score_baseline.is_some() || d.score_target.is_some() {
        let sa = d.score_baseline.as_deref().unwrap_or("—");
        let sb = d.score_target.as_deref().unwrap_or("—");
        let delta_txt = match d.score_sentiment {
            DeltaSentiment::Better => format!("{sa} -> {sb} (improved)"),
            DeltaSentiment::Worse => format!("{sa} -> {sb} (regressed)"),
            DeltaSentiment::Same => "unchanged".to_string(),
            DeltaSentiment::Unknown => "—".to_string(),
        };
        out.push_str(&format!("| blip Score | {sa} | {sb} | {delta_txt} |\n"));
    }
    if report.diagnosis_a.is_some() || report.diagnosis_b.is_some() {
        out.push_str(&format!(
            "| Gateway Diagnosis | {} | {} | — |\n",
            md_escape(report.diagnosis_a.as_deref().unwrap_or("—")),
            md_escape(report.diagnosis_b.as_deref().unwrap_or("—")),
        ));
    }

    let changed_suit: Vec<&SuitabilityDiff> =
        report.suitability.iter().filter(|s| s.changed).collect();
    if !changed_suit.is_empty() {
        out.push_str("\n### App Readiness Changes\n");
        for s in changed_suit {
            out.push_str(&format!(
                "- **{}:** {} -> {}\n",
                s.label,
                s.baseline.label(),
                s.target.label()
            ));
        }
    }

    if !report.env_diffs.is_empty() {
        out.push_str("\n### Environment Changes\n");
        for e in &report.env_diffs {
            out.push_str(&format!(
                "- **{}:** {} -> {}\n",
                e.field,
                format_env_value_md(e.field, &e.baseline, e.baseline_non_empty, report.privacy),
                format_env_value_md(e.field, &e.target, e.target_non_empty, report.privacy),
            ));
        }
    }
    out
}

pub fn render_compare_pretty(report: &CompareReport, no_color: bool, theme_name: &str) -> String {
    let theme = get_theme(theme_name);
    let paint = |code: u8, bold: bool, text: &str| -> String {
        if no_color {
            text.to_string()
        } else if bold {
            format!("\x1b[1;38;5;{code}m{text}\x1b[0m")
        } else {
            format!("\x1b[38;5;{code}m{text}\x1b[0m")
        }
    };
    let paint_sentiment = |s: DeltaSentiment, text: &str| -> String {
        match s {
            DeltaSentiment::Better => paint(theme.down, true, text),
            DeltaSentiment::Worse => paint(theme.warn, true, text),
            DeltaSentiment::Same | DeltaSentiment::Unknown => paint(theme.muted, false, text),
        }
    };

    let unit = report.speed_unit;
    let d = &report.deltas;
    let mut out = String::new();
    let header = to_ascii(&format!(
        "COMPARE  Run #{} ({})  →  Run #{} ({})",
        report.baseline_id, report.baseline_at, report.target_id, report.target_at
    ));
    out.push_str(&paint(theme.accent, true, &header));
    out.push('\n');
    if report.privacy {
        out.push_str(&paint(
            theme.warn,
            false,
            "Privacy Mode active (ISP, IP, Edge, VPN, and Server redacted)",
        ));
        out.push('\n');
    }
    if !report.baseline_note.is_empty() || !report.target_note.is_empty() {
        let na = if report.baseline_note.is_empty() {
            to_ascii("—")
        } else {
            report.baseline_note.clone()
        };
        let nb = if report.target_note.is_empty() {
            to_ascii("—")
        } else {
            report.target_note.clone()
        };
        out.push_str(&format!(
            "  {} {}\n",
            paint(
                theme.muted,
                false,
                &format!("Note #{:<3}", report.baseline_id)
            ),
            paint(theme.white, false, &na)
        ));
        out.push_str(&format!(
            "  {} {}\n",
            paint(
                theme.muted,
                false,
                &format!("Note #{:<3}", report.target_id)
            ),
            paint(theme.white, false, &nb)
        ));
    }

    let rule = to_ascii(&"─".repeat(74));
    out.push_str(&paint(theme.muted, false, &rule));
    out.push('\n');
    out.push_str(&paint(
        theme.muted,
        true,
        &format!(
            "{:<18} {:>16} {:>16}   {}",
            "Metric",
            format!("Baseline #{}", report.baseline_id),
            format!("Target #{}", report.target_id),
            "Delta"
        ),
    ));
    out.push('\n');
    out.push_str(&paint(theme.muted, false, &rule));
    out.push('\n');

    let mut add_row =
        |label: &str, va: String, vb: String, delta_s: String, sent: DeltaSentiment| {
            let lbl = to_ascii(label);
            out.push_str(&format!(
                "{} {} {}   {}\n",
                paint(theme.white, false, &format!("{lbl:<18}")),
                paint(theme.muted, false, &format!("{va:>16}")),
                paint(theme.white, false, &format!("{vb:>16}")),
                paint_sentiment(sent, &delta_s)
            ));
        };

    add_row(
        "Download",
        format_speed_val(d.download_mbps.baseline, unit),
        format_speed_val(d.download_mbps.target, unit),
        format_speed_delta(&d.download_mbps, unit),
        d.download_mbps.sentiment,
    );
    if report.down_range_a.is_some() || report.down_range_b.is_some() {
        add_row(
            "Download Range",
            format_range_str(report.down_range_a, unit),
            format_range_str(report.down_range_b, unit),
            to_ascii("—"),
            DeltaSentiment::Same,
        );
    }
    add_row(
        "Upload",
        format_speed_val(d.upload_mbps.baseline, unit),
        format_speed_val(d.upload_mbps.target, unit),
        format_speed_delta(&d.upload_mbps, unit),
        d.upload_mbps.sentiment,
    );
    if report.up_range_a.is_some() || report.up_range_b.is_some() {
        add_row(
            "Upload Range",
            format_range_str(report.up_range_a, unit),
            format_range_str(report.up_range_b, unit),
            to_ascii("—"),
            DeltaSentiment::Same,
        );
    }
    if report.down_streams_a.is_some()
        || report.down_streams_b.is_some()
        || report.up_streams_a.is_some()
        || report.up_streams_b.is_some()
    {
        add_row(
            "Streams",
            format_streams_pair(report.down_streams_a, report.up_streams_a),
            format_streams_pair(report.down_streams_b, report.up_streams_b),
            to_ascii("—"),
            DeltaSentiment::Same,
        );
    }
    add_row(
        "Idle Ping",
        format_ms_val(d.ping_ms.baseline),
        format_ms_val(d.ping_ms.target),
        format_ms_delta(&d.ping_ms),
        d.ping_ms.sentiment,
    );
    add_row(
        "Jitter",
        format_ms_val(d.jitter_ms.baseline),
        format_ms_val(d.jitter_ms.target),
        format_ms_delta(&d.jitter_ms),
        d.jitter_ms.sentiment,
    );
    add_row(
        "Packet Loss",
        format_loss_val(d.packet_loss_pct.baseline),
        format_loss_val(d.packet_loss_pct.target),
        format_loss_delta(&d.packet_loss_pct),
        d.packet_loss_pct.sentiment,
    );
    if d.down_loaded_med_ms.baseline.is_some() || d.down_loaded_med_ms.target.is_some() {
        add_row(
            "Down Loaded med",
            format_ms_val(d.down_loaded_med_ms.baseline),
            format_ms_val(d.down_loaded_med_ms.target),
            format_ms_delta(&d.down_loaded_med_ms),
            d.down_loaded_med_ms.sentiment,
        );
    }
    if d.down_loaded_p95_ms.baseline.is_some() || d.down_loaded_p95_ms.target.is_some() {
        add_row(
            "Down Loaded p95",
            format_ms_val(d.down_loaded_p95_ms.baseline),
            format_ms_val(d.down_loaded_p95_ms.target),
            format_ms_delta(&d.down_loaded_p95_ms),
            d.down_loaded_p95_ms.sentiment,
        );
    }
    if d.up_loaded_med_ms.baseline.is_some() || d.up_loaded_med_ms.target.is_some() {
        add_row(
            "Up Loaded med",
            format_ms_val(d.up_loaded_med_ms.baseline),
            format_ms_val(d.up_loaded_med_ms.target),
            format_ms_delta(&d.up_loaded_med_ms),
            d.up_loaded_med_ms.sentiment,
        );
    }
    if d.up_loaded_p95_ms.baseline.is_some() || d.up_loaded_p95_ms.target.is_some() {
        add_row(
            "Up Loaded p95",
            format_ms_val(d.up_loaded_p95_ms.baseline),
            format_ms_val(d.up_loaded_p95_ms.target),
            format_ms_delta(&d.up_loaded_p95_ms),
            d.up_loaded_p95_ms.sentiment,
        );
    }
    if d.down_bloat_ms.baseline.is_some() || d.down_bloat_ms.target.is_some() {
        let lbl = if use_unicode() {
            "Down Bloat (+Δ)"
        } else {
            "Down Bloat (+ms)"
        };
        add_row(
            lbl,
            format_ms_val(d.down_bloat_ms.baseline),
            format_ms_val(d.down_bloat_ms.target),
            format_ms_delta(&d.down_bloat_ms),
            d.down_bloat_ms.sentiment,
        );
    }
    if d.up_bloat_ms.baseline.is_some() || d.up_bloat_ms.target.is_some() {
        let lbl = if use_unicode() {
            "Up Bloat (+Δ)"
        } else {
            "Up Bloat (+ms)"
        };
        add_row(
            lbl,
            format_ms_val(d.up_bloat_ms.baseline),
            format_ms_val(d.up_bloat_ms.target),
            format_ms_delta(&d.up_bloat_ms),
            d.up_bloat_ms.sentiment,
        );
    }
    if d.score_baseline.is_some() || d.score_target.is_some() {
        let sa = d.score_baseline.as_deref().unwrap_or("—");
        let sb = d.score_target.as_deref().unwrap_or("—");
        let delta_txt = match d.score_sentiment {
            DeltaSentiment::Better => to_ascii(&format!("{sa} → {sb} (improved)")),
            DeltaSentiment::Worse => to_ascii(&format!("{sa} → {sb} (regressed)")),
            DeltaSentiment::Same => "unchanged".to_string(),
            DeltaSentiment::Unknown => to_ascii("—"),
        };
        add_row(
            "blip Score",
            to_ascii(sa),
            to_ascii(sb),
            delta_txt,
            d.score_sentiment,
        );
    }
    if report.diagnosis_a.is_some() || report.diagnosis_b.is_some() {
        out.push_str(&format!(
            "{} {} {} {}\n",
            paint(theme.white, false, &format!("{:<18}", "Diagnosis")),
            paint(
                theme.muted,
                false,
                &to_ascii(report.diagnosis_a.as_deref().unwrap_or("—"))
            ),
            paint(theme.muted, false, &to_ascii("→")),
            paint(
                theme.white,
                false,
                &to_ascii(report.diagnosis_b.as_deref().unwrap_or("—"))
            ),
        ));
    }

    let changed_suit: Vec<&SuitabilityDiff> =
        report.suitability.iter().filter(|s| s.changed).collect();
    if !changed_suit.is_empty() {
        out.push_str(&paint(theme.muted, false, &rule));
        out.push('\n');
        out.push_str(&paint(theme.accent, true, "App Readiness Changes"));
        out.push('\n');
        for s in changed_suit {
            let line = to_ascii(&format!(
                "  {:<15} {} → {}",
                s.label,
                s.baseline.label(),
                s.target.label()
            ));
            out.push_str(&paint_sentiment(s.sentiment, &line));
            out.push('\n');
        }
    }

    out.push_str(&paint(theme.muted, false, &rule));
    out.push('\n');
    if report.env_diffs.is_empty() {
        out.push_str(&paint(
            theme.muted,
            false,
            "Environment: identical server, edge, interface, VPN, and public IP",
        ));
        out.push('\n');
    } else {
        out.push_str(&paint(theme.accent, true, "Environment Changes"));
        out.push('\n');
        for e in &report.env_diffs {
            let va =
                format_env_value_pretty(e.field, &e.baseline, e.baseline_non_empty, report.privacy);
            let vb =
                format_env_value_pretty(e.field, &e.target, e.target_non_empty, report.privacy);
            out.push_str(&format!(
                "  {} {} {} {}\n",
                paint(theme.muted, false, &format!("{:<11}", e.field)),
                paint(theme.muted, false, &va),
                paint(theme.accent, false, &to_ascii("→")),
                paint(theme.white, false, &vb)
            ));
        }
    }

    out
}
