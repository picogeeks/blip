use std::io;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph};
use ratatui::{Frame, Terminal};

use crate::bufferbloat::{compute_blip_score, compute_suitability, Rating};
use crate::config::CustomServerEntry;
use crate::constants::{
    build_logo_lines, cycle_glyph_mode, ellipsis_active_dot, format_edge_node, format_mb_pair_cell,
    format_speed_cell, format_speed_parts, glyph, logo_dots, mask_iface, pulse_bars,
    render_sparkline, render_sparkline_live, render_thick_bar, set_nerd_font, set_unicode,
    size_preset_for_mb, split_legacy_iface_vpn, spinner_frame, to_ascii, use_unicode, SpeedUnit,
    MASK_VISUAL, MASK_VISUAL_ASN, MASK_VISUAL_EDGE, MASK_VISUAL_IP, MASK_VISUAL_SHORT,
    SIZE_PRESETS, VERSION,
};
use crate::engine::{SpeedTestRunner, TestError, TestOptions, TestPhase, TestResult};
use crate::export::{
    atomic_write_file, default_export_path, render_export, ExportFormat, ExportScope,
};
use crate::history::{DelayMetrics, HistoryRow, HistoryStore};
use crate::servers::{
    default_servers_cache_path, filter_servers, force_refresh_server_catalog_with_custom,
    load_server_catalog_with_custom, resolve_server, ServerSpec,
};
use crate::theme::{next_theme, normalize_theme_name, TuiColors};
use crate::update::{
    auto_update_check_enabled, channel_label, check_for_update, copy_to_clipboard,
    current_version_changelog, default_update_cache_path, detect_install_channel,
    effective_release_notes_and_url, open_path, open_url, remember_update_prompt,
    should_auto_prompt_update, update_badge_text, upgrade_command, UpdateInfo, RELEASES_URL,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModalKind {
    None,
    Detail,
    Update,
    Servers,
    Explain,
    Export,
    ConfirmDelete,
}

#[derive(Debug, Clone)]
enum ExportFeedback {
    Saved {
        path: PathBuf,
        count: usize,
        format: ExportFormat,
    },
    Copied {
        count: usize,
        format: ExportFormat,
    },
    Error(String),
}

#[derive(Debug, Clone)]
struct LiveRunRow {
    started_at: String,
    is_bloat: bool,
    failed: Option<(String, Instant)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrendsMode {
    Speed,
    Latency,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HistorySort {
    Id,
    Ping,
    Jitter,
    Down,
    Up,
    Loss,
    Score,
}

impl HistorySort {
    fn next(self) -> Self {
        match self {
            HistorySort::Id => HistorySort::Ping,
            HistorySort::Ping => HistorySort::Jitter,
            HistorySort::Jitter => HistorySort::Down,
            HistorySort::Down => HistorySort::Up,
            HistorySort::Up => HistorySort::Loss,
            HistorySort::Loss => HistorySort::Score,
            HistorySort::Score => HistorySort::Id,
        }
    }

    fn default_desc(self) -> bool {
        matches!(self, HistorySort::Id | HistorySort::Down | HistorySort::Up)
    }

    fn label(self) -> &'static str {
        match self {
            HistorySort::Id => "ID",
            HistorySort::Ping => "Ping",
            HistorySort::Jitter => "Jitter",
            HistorySort::Down => "Down",
            HistorySort::Up => "Up",
            HistorySort::Loss => "Loss",
            HistorySort::Score => "Score",
        }
    }
}

fn score_rank_opt(row: &HistoryRow) -> u8 {
    let grade = row.bufferbloat_grade.clone().or_else(|| {
        compute_blip_score(
            row.ping_ms,
            row.down_latency_ms,
            row.up_latency_ms,
            row.down_lat_p95_ms,
            row.up_lat_p95_ms,
        )
        .map(|b| b.grade.to_string())
    });
    match grade.as_deref() {
        Some("A+") => 0,
        Some("A") => 1,
        Some("B") => 2,
        Some("C") => 3,
        Some("D") => 4,
        Some("F") => 5,
        _ => 6,
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ExplicitPrefs {
    pub size: bool,
    pub privacy: bool,
    pub theme: bool,
    pub server: bool,
}

pub struct BlipTuiApp {
    runner: SpeedTestRunner,
    store: HistoryStore,
    rows: Vec<HistoryRow>,
    selected_idx: usize,
    scroll_offset: usize,
    size_idx: usize,
    duration_override: Option<u64>,
    streams_override: Option<usize>,
    max_bytes_override: Option<u64>,
    privacy: bool,
    no_color: bool,
    theme: String,
    trends_mode: TrendsMode,
    modal: ModalKind,
    testing: bool,
    tick: usize,
    test_rx: Option<mpsc::Receiver<Result<TestResult, TestError>>>,
    update_rx: Option<mpsc::Receiver<UpdateInfo>>,
    update_info: Option<UpdateInfo>,
    update_prompted: bool,
    update_scroll: usize,
    clipboard_msg: Option<(String, Instant)>,
    test_started_at: Option<Instant>,
    check_updates: bool,
    server: ServerSpec,
    custom_servers: Vec<CustomServerEntry>,
    pending_saved_server_id: Option<String>,
    servers_catalog: Vec<ServerSpec>,
    servers_rx: Option<mpsc::Receiver<Vec<ServerSpec>>>,
    server_filter: String,
    server_selected_idx: usize,
    server_scroll: usize,
    hist_sort: HistorySort,
    hist_desc: bool,
    hist_filter: String,
    hist_filtering: bool,
    hist_tab_base: Option<String>,
    hist_tab_idx: usize,
    export_format: ExportFormat,
    export_scope: ExportScope,
    export_scroll: usize,
    export_result: Option<ExportFeedback>,
    help_tab: u8,
    help_scroll: usize,
    text_weight: u8,
    speed_unit: SpeedUnit,
    live_row: Option<LiveRunRow>,
    pending_delete_id: Option<i64>,
}

const SCOPED_FILTER_FIELDS: &[&str] = &[
    "id", "date", "type", "ping", "jitter", "down", "up", "mb", "bloat", "p95", "loss", "score",
    "hint", "isp", "loc", "server", "edge", "iface", "vpn",
];

fn is_bloat_run(r: &HistoryRow) -> bool {
    r.diagnosis.is_some() || r.gw_idle_ms.is_some()
}

const SCOPED_SEPARATORS: &[char] = &[':', '=', ';', ' '];

fn parse_scoped_filter(q: &str) -> Option<(&str, &str)> {
    let rest = q.strip_prefix('@')?;
    let sep_idx = rest.find(|c: char| SCOPED_SEPARATORS.contains(&c))?;
    let (field, after) = rest.split_at(sep_idx);
    let val = after.trim_start_matches(|c: char| SCOPED_SEPARATORS.contains(&c));
    Some((field.trim(), val.trim()))
}

fn is_known_filter_field(field: &str) -> bool {
    matches!(
        field,
        "#" | "id"
            | "date"
            | "dt"
            | "time"
            | "type"
            | "mode"
            | "ping"
            | "jit"
            | "jitter"
            | "down"
            | "up"
            | "mb"
            | "size"
            | "bloat"
            | "p95"
            | "loss"
            | "score"
            | "grade"
            | "hint"
            | "diag"
            | "diagnosis"
            | "isp"
            | "loc"
            | "location"
            | "server"
            | "srv"
            | "edge"
            | "node"
            | "iface"
            | "if"
            | "vpn"
    )
}

fn matching_filter_fields(prefix: &str) -> Vec<&'static str> {
    let p = prefix.trim().to_lowercase();
    SCOPED_FILTER_FIELDS
        .iter()
        .copied()
        .filter(|f| p.is_empty() || f.starts_with(&p))
        .collect()
}

fn style_export_preview_line(
    line: &str,
    line_idx: usize,
    format: ExportFormat,
    colors: &TuiColors,
) -> Line<'static> {
    let muted = Style::default().fg(colors.muted);
    let accent_bold = Style::default()
        .fg(colors.accent)
        .add_modifier(Modifier::BOLD);

    match format {
        ExportFormat::Csv => {
            let mut spans: Vec<Span<'static>> = Vec::new();
            let mut cur = String::new();
            let mut in_quotes = false;
            let flush = |spans: &mut Vec<Span<'static>>, buf: &mut String, quoted: bool| {
                if buf.is_empty() {
                    return;
                }
                let text = std::mem::take(buf);
                let style = if line_idx == 0 {
                    accent_bold
                } else if quoted {
                    Style::default().fg(colors.down)
                } else if text.parse::<f64>().is_ok() {
                    Style::default().fg(colors.warn)
                } else {
                    Style::default().fg(colors.white)
                };
                spans.push(Span::styled(text, style));
            };
            let mut cell_quoted = false;
            for ch in line.chars() {
                if ch == '"' {
                    in_quotes = !in_quotes;
                    if in_quotes {
                        cell_quoted = true;
                    }
                    cur.push(ch);
                } else if ch == ',' && !in_quotes {
                    flush(&mut spans, &mut cur, cell_quoted);
                    cell_quoted = false;
                    spans.push(Span::styled(",", muted));
                } else {
                    cur.push(ch);
                }
            }
            flush(&mut spans, &mut cur, cell_quoted);
            Line::from(spans)
        }
        ExportFormat::Json => {
            let trimmed = line.trim_start();
            let indent = &line[..line.len() - trimmed.len()];
            if let Some((key_part, val_part)) = trimmed.split_once("\": ") {
                let (val_core, trailing) = if let Some(stripped) = val_part.strip_suffix(',') {
                    (stripped, ",")
                } else {
                    (val_part, "")
                };
                let val_style = if val_core.starts_with('"') {
                    Style::default().fg(colors.down)
                } else if matches!(val_core, "true" | "false" | "null")
                    || val_core.parse::<f64>().is_ok()
                {
                    Style::default().fg(colors.warn)
                } else {
                    muted
                };
                let mut spans = vec![
                    Span::raw(indent.to_string()),
                    Span::styled(format!("{key_part}\""), Style::default().fg(colors.accent)),
                    Span::styled(": ", muted),
                    Span::styled(val_core.to_string(), val_style),
                ];
                if !trailing.is_empty() {
                    spans.push(Span::styled(",", muted));
                }
                Line::from(spans)
            } else {
                let style = if matches!(trimmed, "{" | "}" | "[" | "]" | "}," | "],") {
                    muted
                } else {
                    Style::default().fg(colors.white)
                };
                Line::from(Span::styled(line.to_string(), style))
            }
        }
        ExportFormat::Markdown => {
            if line.starts_with('#') {
                Line::from(Span::styled(line.to_string(), accent_bold))
            } else if line.starts_with("| ---") || line.starts_with("| :---") || line.starts_with("| :---:") {
                Line::from(Span::styled(line.to_string(), muted))
            } else if line.starts_with('|') {
                let is_hdr = line.starts_with("| # |");
                let mut spans: Vec<Span<'static>> = Vec::new();
                for (i, part) in line.split('|').enumerate() {
                    if i > 0 {
                        spans.push(Span::styled("|", muted));
                    }
                    if !part.is_empty() {
                        let st = if is_hdr {
                            Style::default()
                                .fg(colors.white)
                                .add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(colors.white)
                        };
                        spans.push(Span::styled(part.to_string(), st));
                    }
                }
                Line::from(spans)
            } else if let Some(rest) = line.strip_prefix("- ") {
                let mut spans: Vec<Span<'static>> = vec![Span::styled("- ", muted)];
                for seg in rest.split(" | ") {
                    if spans.len() > 1 {
                        spans.push(Span::styled(" | ", muted));
                    }
                    if let Some((k, v)) = seg.split_once(": ") {
                        spans.push(Span::styled(k.to_string(), accent_bold));
                        spans.push(Span::styled(": ", muted));
                        spans.push(Span::styled(
                            v.to_string(),
                            Style::default().fg(colors.warn),
                        ));
                    } else {
                        spans.push(Span::styled(seg.to_string(), Style::default().fg(colors.white)));
                    }
                }
                Line::from(spans)
            } else {
                Line::from(Span::styled(line.to_string(), Style::default().fg(colors.white)))
            }
        }
    }
}

fn render_tab_bar(
    f: &mut Frame,
    area: Rect,
    tabs: &[&str],
    active: usize,
    right_spans: Vec<Span<'static>>,
    colors: &TuiColors,
) {
    let Rect { x, y, width, .. } = area;
    let uni = use_unicode();
    let active_bar_ch = if uni { "━" } else { "=" };
    let rail_ch = if uni { "─" } else { "-" };
    let w = width as usize;

    let mut label_spans: Vec<Span<'static>> = vec![Span::raw(" ")];
    let mut active_start = 1usize;
    let mut active_len = 0usize;
    let mut cursor = 1usize;

    for (i, label) in tabs.iter().enumerate() {
        let label_len = label.chars().count();
        if i == active {
            active_start = cursor;
            active_len = label_len;
            label_spans.push(Span::styled(
                (*label).to_string(),
                Style::default()
                    .fg(colors.white)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            label_spans.push(Span::styled(
                (*label).to_string(),
                Style::default().fg(colors.muted),
            ));
        }
        cursor += label_len;
        if i + 1 < tabs.len() {
            label_spans.push(Span::raw("    "));
            cursor += 4;
        }
    }

    let right_w: usize = right_spans.iter().map(|s| s.content.chars().count()).sum();
    if right_w > 0 && w > cursor + right_w + 1 {
        label_spans.push(Span::raw(" ".repeat(w - cursor - right_w)));
        label_spans.extend(right_spans);
    }

    f.render_widget(Paragraph::new(Line::from(label_spans)), Rect::new(x, y, width, 1));

    let before = active_start.min(w);
    let mid = active_len.min(w.saturating_sub(before));
    let after = w.saturating_sub(before + mid);
    let underline = Line::from(vec![
        Span::styled(rail_ch.repeat(before), Style::default().fg(colors.muted)),
        Span::styled(
            active_bar_ch.repeat(mid),
            Style::default().fg(colors.accent),
        ),
        Span::styled(rail_ch.repeat(after), Style::default().fg(colors.muted)),
    ]);
    f.render_widget(Paragraph::new(underline), Rect::new(x, y + 1, width, 1));
}

#[allow(clippy::too_many_arguments)]
fn render_bottom_sep_with_scroll(
    f: &mut Frame,
    x: u16,
    y: u16,
    width: u16,
    scroll: usize,
    visible_h: usize,
    total_lines: usize,
    colors: &TuiColors,
) {
    let rail_ch = if use_unicode() { "─" } else { "-" };
    let w = width as usize;
    if total_lines > visible_h && visible_h > 0 && w >= 16 {
        let start = (scroll + 1).min(total_lines);
        let end = (scroll + visible_h).min(total_lines);
        let tag = format!(" {start}-{end} / {total_lines} ");
        let tag_len = tag.chars().count();
        let left_len = w.saturating_sub(tag_len + 2);
        let line = Line::from(vec![
            Span::styled(rail_ch.repeat(left_len), Style::default().fg(colors.muted)),
            Span::styled(tag, Style::default().fg(colors.muted)),
            Span::styled(
                rail_ch.repeat(w.saturating_sub(left_len + tag_len)),
                Style::default().fg(colors.muted),
            ),
        ]);
        f.render_widget(Paragraph::new(line), Rect::new(x, y, width, 1));
    } else {
        f.render_widget(
            Paragraph::new(Span::styled(
                rail_ch.repeat(w),
                Style::default().fg(colors.muted),
            )),
            Rect::new(x, y, width, 1),
        );
    }
}

impl BlipTuiApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        db_path: PathBuf,
        size_idx: usize,
        duration_override: Option<u64>,
        streams_override: Option<usize>,
        max_bytes_override: Option<u64>,
        privacy: bool,
        no_color: bool,
        theme: String,
        check_updates: bool,
        explicit: ExplicitPrefs,
        server: ServerSpec,
        custom_servers: Vec<CustomServerEntry>,
    ) -> rusqlite::Result<Self> {
        let store = HistoryStore::open(&db_path)?;
        let rows = store.fetch_all().unwrap_or_default();
        let runner = SpeedTestRunner::new();
        let servers_catalog = load_server_catalog_with_custom(
            &default_servers_cache_path(),
            false,
            &custom_servers,
        );

        let size_idx = if !explicit.size {
            store
                .get_pref("size")
                .and_then(|v| v.parse::<u32>().ok())
                .map(size_preset_for_mb)
                .unwrap_or(size_idx)
        } else {
            size_idx
        };
        let privacy = if !explicit.privacy {
            store
                .get_pref("privacy")
                .map(|v| matches!(v.as_str(), "true" | "1"))
                .unwrap_or(privacy)
        } else {
            privacy
        };
        let theme = if !explicit.theme {
            store
                .get_pref("theme")
                .map(|v| normalize_theme_name(&v).to_string())
                .unwrap_or(theme)
        } else {
            theme
        };
        let trends_mode = match store.get_pref("trends_mode").as_deref() {
            Some("latency") => TrendsMode::Latency,
            _ => TrendsMode::Speed,
        };
        if use_unicode() {
            match store.get_pref("glyphs").as_deref() {
                Some("nerd") => {
                    set_unicode(true);
                    set_nerd_font(true);
                }
                Some("ascii") => {
                    set_unicode(false);
                    set_nerd_font(false);
                }
                _ => {}
            }
        }
        let text_weight = match store.get_pref("text_weight").as_deref() {
            Some("soft") => 1,
            Some("light") => 2,
            _ => 0,
        };
        let speed_unit = store
            .get_pref("speed_unit")
            .as_deref()
            .and_then(SpeedUnit::parse)
            .unwrap_or_default();
        let mut pending_saved_server_id: Option<String> = None;
        let server = if !explicit.server {
            if let Some(saved_id) = store.get_pref("server") {
                if let Ok(resolved) = resolve_server(Some(&saved_id), None, &servers_catalog) {
                    resolved
                } else {
                    pending_saved_server_id = Some(saved_id);
                    server
                }
            } else {
                server
            }
        } else {
            server
        };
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

        // Refresh LibreSpeed server catalog in background
        let (srv_tx, srv_rx) = mpsc::channel();
        let custom_bg = custom_servers.clone();
        std::thread::spawn(move || {
            let list = load_server_catalog_with_custom(
                &default_servers_cache_path(),
                true,
                &custom_bg,
            );
            let _ = srv_tx.send(list);
        });

        // Spawn background metadata fetch
        let meta_runner = runner.clone();
        std::thread::spawn(move || {
            meta_runner.fetch_network_meta();
        });

        // Spawn background update check if enabled
        let update_rx = if check_updates && auto_update_check_enabled() {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let info = check_for_update(false, true, &default_update_cache_path(), None);
                let _ = tx.send(info);
            });
            Some(rx)
        } else {
            None
        };

        Ok(Self {
            runner,
            store,
            rows,
            selected_idx: 0,
            scroll_offset: 0,
            size_idx,
            duration_override,
            streams_override,
            max_bytes_override,
            privacy,
            no_color,
            theme,
            trends_mode,
            modal: ModalKind::None,
            testing: false,
            tick: 0,
            test_rx: None,
            update_rx,
            update_info: None,
            update_prompted: false,
            update_scroll: 0,
            clipboard_msg: None,
            test_started_at: None,
            check_updates,
            server,
            custom_servers,
            pending_saved_server_id,
            servers_catalog,
            servers_rx: Some(srv_rx),
            server_filter: String::new(),
            server_selected_idx: 0,
            server_scroll: 0,
            hist_sort: HistorySort::Id,
            hist_desc: true,
            hist_filter: String::new(),
            hist_filtering: false,
            hist_tab_base: None,
            hist_tab_idx: 0,
            export_format: ExportFormat::Csv,
            export_scope: ExportScope::Visible,
            export_scroll: 0,
            export_result: None,
            help_tab: 0,
            help_scroll: 0,
            text_weight,
            speed_unit,
            live_row: None,
            pending_delete_id: None,
        })
    }

    fn apply_selected_server(&mut self, srv: ServerSpec, save_pref: bool) {
        self.server = srv;
        self.pending_saved_server_id = None;
        if save_pref {
            let _ = self.store.set_pref("server", &self.server.id);
        }
        if let Ok(mut st) = self.runner.state.lock() {
            st.edge_server = self.server.edge_label();
            if self.server.is_cloudflare() {
                st.colo_code = st.cf_colo_code.clone();
                st.colo_display = st.cf_colo_display.clone();
                st.tls_version = "TLS 1.3".to_string();
            } else {
                st.colo_code = self.server.country.clone();
                st.colo_display = self.server.colo_label();
                st.tls_version = if self.server.down_url.starts_with("http://") {
                    "Plaintext".to_string()
                } else {
                    "TLS (rustls)".to_string()
                };
            }
            if !self.testing {
                st.status = format!("Server: {} ({})", self.server.name, self.server.country);
            }
        }
    }

    fn open_export_modal(&mut self, scope: ExportScope) {
        if self.rows.is_empty() {
            return;
        }
        self.export_scope = scope;
        self.export_scroll = 0;
        self.export_result = None;
        self.clipboard_msg = None;
        self.modal = ModalKind::Export;
    }

    fn export_rows(&self) -> Vec<&HistoryRow> {
        let visible = self.visible_row_indices();
        match self.export_scope {
            ExportScope::Selected => visible
                .get(self.selected_idx)
                .and_then(|&i| self.rows.get(i))
                .into_iter()
                .collect(),
            ExportScope::Visible => visible.iter().filter_map(|&i| self.rows.get(i)).collect(),
            ExportScope::All => self.rows.iter().collect(),
        }
    }

    fn visible_row_indices(&self) -> Vec<usize> {
        let q = self.hist_filter.trim().to_lowercase();
        let scoped = parse_scoped_filter(&q);
        let id_query = q.strip_prefix('#').map(str::trim);
        let mut idxs: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                if q.is_empty() {
                    return true;
                }
                // Wait for ":value" while typing a scoped @field:value filter.
                if q.starts_with('@') && scoped.is_none() {
                    return true;
                }
                // Quick "#168" jump/filter by run ID (keep all rows while typing bare "#").
                if let Some(id_q) = id_query {
                    return id_q.is_empty() || r.id.to_string().contains(id_q);
                }
                let score_obj = compute_blip_score(
                    r.ping_ms,
                    r.down_latency_ms,
                    r.up_latency_ms,
                    r.down_lat_p95_ms,
                    r.up_lat_p95_ms,
                );
                let grade = r
                    .bufferbloat_grade
                    .clone()
                    .or_else(|| score_obj.as_ref().map(|b| b.grade.to_string()))
                    .unwrap_or_default();
                let hint = r.diagnosis.as_deref().unwrap_or("");

                if let Some((field, val)) = scoped {
                    if val.is_empty() {
                        return true;
                    }
                    return match field {
                        "#" | "id" => r.id.to_string().contains(val),
                        "date" | "dt" | "time" => r.tested_at.to_lowercase().contains(val),
                        "type" | "mode" => {
                            let label = if is_bloat_run(r) { "bloat" } else { "normal" };
                            label.contains(val)
                        }
                        "ping" => format!("{:.1}", r.ping_ms).contains(val),
                        "jit" | "jitter" => r
                            .jitter_ms
                            .map(|j| format!("{j:.1}").contains(val))
                            .unwrap_or(false),
                        "down" => format!("{:.2}", r.download_mbps).contains(val),
                        "up" => format!("{:.2}", r.upload_mbps).contains(val),
                        "mb" | "size" => {
                            format!("{:.0}/{:.0}", r.down_mb, r.up_mb).contains(val)
                        }
                        "bloat" => {
                            let d = score_obj
                                .as_ref()
                                .and_then(|b| b.down_bloat_ms)
                                .map(|x| format!("+{x:.0}"))
                                .unwrap_or_default();
                            let u = score_obj
                                .as_ref()
                                .and_then(|b| b.up_bloat_ms)
                                .map(|x| format!("+{x:.0}"))
                                .unwrap_or_default();
                            format!("{d}/{u}").to_lowercase().contains(val)
                        }
                        "p95" => {
                            let d = r
                                .down_lat_p95_ms
                                .map(|x| format!("{x:.0}"))
                                .unwrap_or_default();
                            let u = r
                                .up_lat_p95_ms
                                .map(|x| format!("{x:.0}"))
                                .unwrap_or_default();
                            format!("{d}/{u}").contains(val)
                        }
                        "loss" => r
                            .packet_loss_pct
                            .map(|l| format!("{l:.1}%").contains(val))
                            .unwrap_or(false),
                        "score" | "grade" => grade.to_lowercase().contains(val),
                        "hint" | "diag" | "diagnosis" => hint.to_lowercase().contains(val),
                        "isp" => r.isp.to_lowercase().contains(val),
                        "loc" | "location" => r.location.to_lowercase().contains(val),
                        "server" | "srv" => r.server.to_lowercase().contains(val),
                        "edge" | "node" => r.edge.to_lowercase().contains(val),
                        "iface" | "if" => r.iface.to_lowercase().contains(val),
                        "vpn" => r.vpn.to_lowercase().contains(val),
                        _ => false,
                    };
                }

                r.id.to_string().contains(&q)
                    || r.tested_at.to_lowercase().contains(&q)
                    || r.isp.to_lowercase().contains(&q)
                    || r.location.to_lowercase().contains(&q)
                    || r.server.to_lowercase().contains(&q)
                    || r.edge.to_lowercase().contains(&q)
                    || r.iface.to_lowercase().contains(&q)
                    || r.vpn.to_lowercase().contains(&q)
                    || grade.to_lowercase().contains(&q)
                    || hint.to_lowercase().contains(&q)
            })
            .map(|(i, _)| i)
            .collect();

        let desc = self.hist_desc;
        let id_rank = |id: i64| -> u8 {
            if let Some(iq) = id_query.filter(|s| !s.is_empty()) {
                let s = id.to_string();
                if s == iq {
                    0
                } else if s.starts_with(iq) {
                    1
                } else {
                    2
                }
            } else {
                0
            }
        };
        idxs.sort_by(|&a, &b| {
            let ra = &self.rows[a];
            let rb = &self.rows[b];
            if let Some(iq) = id_query.filter(|s| !s.is_empty()) {
                let _ = iq;
                let rank_ord = id_rank(ra.id).cmp(&id_rank(rb.id));
                if rank_ord != std::cmp::Ordering::Equal {
                    return rank_ord;
                }
            }
            let ord = match self.hist_sort {
                HistorySort::Id => ra.id.cmp(&rb.id),
                HistorySort::Ping => ra.ping_ms.total_cmp(&rb.ping_ms),
                HistorySort::Jitter => ra
                    .jitter_ms
                    .unwrap_or(f64::INFINITY)
                    .total_cmp(&rb.jitter_ms.unwrap_or(f64::INFINITY)),
                HistorySort::Down => ra.download_mbps.total_cmp(&rb.download_mbps),
                HistorySort::Up => ra.upload_mbps.total_cmp(&rb.upload_mbps),
                HistorySort::Loss => ra
                    .packet_loss_pct
                    .unwrap_or(f64::INFINITY)
                    .total_cmp(&rb.packet_loss_pct.unwrap_or(f64::INFINITY)),
                HistorySort::Score => score_rank_opt(ra).cmp(&score_rank_opt(rb)),
            };
            if desc {
                ord.reverse()
            } else {
                ord
            }
        });
        idxs
    }

    fn server_display_parts(&self, server_id: &str) -> (String, String) {
        if let Some(srv) = self.servers_catalog.iter().find(|s| s.id == server_id) {
            (srv.name.clone(), srv.id.clone())
        } else {
            (server_id.to_string(), String::new())
        }
    }

    fn start_test(&mut self) {
        self.start_test_mode(false);
    }

    fn start_test_mode(&mut self, bufferbloat_mode: bool) {
        if self.testing {
            return;
        }
        self.testing = true;
        self.test_started_at = Some(Instant::now());
        self.live_row = Some(LiveRunRow {
            started_at: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
            is_bloat: bufferbloat_mode,
            failed: None,
        });
        self.runner.reset_cancel();
        {
            let mut st = self.runner.state.lock().unwrap();
            st.phase = TestPhase::Ping;
            st.progress = 0.05;
            st.status = if bufferbloat_mode {
                "Starting bufferbloat soak test...".to_string()
            } else {
                "Starting speed test...".to_string()
            };
            st.ping_val = "--".to_string();
            st.jitter_val = "--".to_string();
            st.loss_val = "--".to_string();
            st.loss_source.clear();
            st.down_latency_val = "--".to_string();
            st.up_latency_val = "--".to_string();
            st.down_val = "--".to_string();
            st.up_val = "--".to_string();
            st.live_down_samples.clear();
            st.live_up_samples.clear();
        }
        let preset = SIZE_PRESETS[self.size_idx];
        let base_dur = self.duration_override.unwrap_or(preset.duration_secs);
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
            duration_secs: if bufferbloat_mode {
                base_dur.max(12)
            } else {
                base_dur
            },
            streams: self.streams_override,
            max_down_bytes: self
                .max_bytes_override
                .map(|mb| mb * 1_000_000)
                .unwrap_or(default_down_bytes),
            max_up_bytes: self
                .max_bytes_override
                .map(|mb| mb * 1_000_000)
                .unwrap_or(default_up_bytes),
            explicit_max_bytes: self.max_bytes_override.is_some(),
            bufferbloat_mode,
            plan_down_mbps: None,
            plan_up_mbps: None,
        };
        let worker_runner = self.runner.clone();
        let server_clone = self.server.clone();
        let (tx, rx) = mpsc::channel();
        self.test_rx = Some(rx);
        std::thread::spawn(move || {
            let res = worker_runner.run_test_with_options(&server_clone, opts);
            let _ = tx.send(res);
        });
    }

    fn poll_background(&mut self, term_w: u16, term_h: u16) {
        if let Some(ref rx) = self.test_rx {
            if let Ok(res) = rx.try_recv() {
                self.testing = false;
                self.test_started_at = None;
                self.test_rx = None;
                match res {
                    Ok(r) => {
                        let st_snap = self.runner.snapshot();
                        let score = compute_blip_score(
                            r.ping_ms,
                            r.down_latency_ms,
                            r.up_latency_ms,
                            r.down_latency_stats.as_ref().map(|s| s.p95_ms),
                            r.up_latency_stats.as_ref().map(|s| s.p95_ms),
                        );
                        let metrics = DelayMetrics {
                            jitter_ms: r.jitter_ms,
                            packet_loss_pct: r.packet_loss_pct,
                            ping_min_ms: r.ping_min_ms,
                            ping_max_ms: r.ping_max_ms,
                            loss_source: r.loss_source.clone(),
                            down_latency_ms: r.down_latency_ms,
                            up_latency_ms: r.up_latency_ms,
                            bufferbloat_grade: score.as_ref().map(|b| b.grade.to_string()),
                            down_lat_mean_ms: r.down_latency_stats.as_ref().map(|s| s.mean_ms),
                            down_lat_p95_ms: r.down_latency_stats.as_ref().map(|s| s.p95_ms),
                            down_lat_max_ms: r.down_latency_stats.as_ref().map(|s| s.max_ms),
                            down_lat_jitter_ms: r.down_latency_stats.as_ref().map(|s| s.jitter_ms),
                            up_lat_mean_ms: r.up_latency_stats.as_ref().map(|s| s.mean_ms),
                            up_lat_p95_ms: r.up_latency_stats.as_ref().map(|s| s.p95_ms),
                            up_lat_max_ms: r.up_latency_stats.as_ref().map(|s| s.max_ms),
                            up_lat_jitter_ms: r.up_latency_stats.as_ref().map(|s| s.jitter_ms),
                            gw_idle_ms: r.gateway.as_ref().and_then(|g| g.idle_ms),
                            gw_down_ms: r.gateway.as_ref().and_then(|g| g.down_ms),
                            gw_up_ms: r.gateway.as_ref().and_then(|g| g.up_ms),
                            diagnosis: r.gateway.as_ref().map(|g| g.diagnosis.clone()),
                        };
                        let _ = self.store.save_with_metrics(
                            r.ping_ms,
                            r.down_mbps,
                            r.up_mbps,
                            &st_snap.isp,
                            &st_snap.location,
                            &st_snap.ip,
                            &st_snap.iface_summary,
                            &st_snap.vpn_name,
                            r.actual_down_mb,
                            r.actual_up_mb,
                            &st_snap.colo_display,
                            &r.server_id,
                            &metrics,
                        );
                        self.rows = self.store.fetch_all().unwrap_or_default();
                        self.live_row = None;
                        self.hist_sort = HistorySort::Id;
                        self.hist_desc = true;
                        self.selected_idx = 0;
                        self.scroll_offset = 0;

                        let done_status = if let Some(ref sc) = score {
                            let bloat_pair = match (sc.down_bloat_ms, sc.up_bloat_ms) {
                                (Some(d), Some(u)) => format!(" (+{d:.0}/+{u:.0} ms)"),
                                (Some(d), None) => format!(" (+{d:.0} ms)"),
                                (None, Some(u)) => format!(" (+{u:.0} ms)"),
                                (None, None) => String::new(),
                            };
                            let diag_short = metrics
                                .diagnosis
                                .as_deref()
                                .map(|d| {
                                    if d.contains("Clean") {
                                        " · Clean"
                                    } else if d.contains("local") {
                                        " · Likely local"
                                    } else if d.contains("upstream") {
                                        " · Likely upstream"
                                    } else if d.contains("Mixed") {
                                        " · Mixed lag"
                                    } else {
                                        ""
                                    }
                                })
                                .unwrap_or("");
                            to_ascii(&format!(
                                "Done · Score {}{bloat_pair}{diag_short} · [Enter] Details",
                                sc.grade
                            ))
                        } else {
                            to_ascii("Test complete · [Enter] Details · [R] Run again")
                        };

                        let mut st = self.runner.state.lock().unwrap();
                        st.phase = TestPhase::Done;
                        st.progress = 1.0;
                        st.ping_val = format!("{:.1}", r.ping_ms);
                        st.down_val = format!("{:.2}", r.down_mbps);
                        st.up_val = format!("{:.2}", r.up_mbps);
                        st.status = done_status;
                    }
                    Err(TestError::Cancelled) => {
                        self.live_row = None;
                        let mut st = self.runner.state.lock().unwrap();
                        st.phase = TestPhase::Idle;
                        st.progress = 0.0;
                        st.status = "Test cancelled — Press [r] to run speed test".to_string();
                    }
                    Err(e) => {
                        let err_str = e.to_string();
                        if let Some(ref mut lr) = self.live_row {
                            lr.failed = Some((err_str.clone(), Instant::now()));
                        } else {
                            self.live_row = Some(LiveRunRow {
                                started_at: chrono::Local::now()
                                    .format("%Y-%m-%d %H:%M")
                                    .to_string(),
                                is_bloat: false,
                                failed: Some((err_str.clone(), Instant::now())),
                            });
                        }
                        let mut st = self.runner.state.lock().unwrap();
                        st.phase = TestPhase::Error;
                        st.progress = 0.0;
                        st.status = format!("Error: {err_str}");
                    }
                }
            }
        }

        if let Some(ref rx) = self.update_rx {
            if let Ok(info) = rx.try_recv() {
                self.update_info = Some(info);
                self.update_rx = None;
            }
        }

        if let Some(ref rx) = self.servers_rx {
            if let Ok(list) = rx.try_recv() {
                self.servers_catalog = list;
                self.servers_rx = None;
                if let Some(saved_id) = self.pending_saved_server_id.clone() {
                    if !self.testing {
                        if let Ok(resolved) =
                            resolve_server(Some(&saved_id), None, &self.servers_catalog)
                        {
                            self.apply_selected_server(resolved, false);
                        }
                    }
                    self.pending_saved_server_id = None;
                }
            }
        }

        if should_auto_prompt_update(
            self.update_info.as_ref(),
            self.update_prompted,
            self.testing,
            self.modal != ModalKind::None,
            term_h,
            term_w,
        ) {
            self.update_prompted = true;
            self.modal = ModalKind::Update;
            if let Some(latest) = self.update_info.as_ref().and_then(|u| u.latest.as_ref()) {
                remember_update_prompt(latest, false, &default_update_cache_path());
            }
        }

        if let Some((_, at)) = self.clipboard_msg {
            if at.elapsed() > Duration::from_secs(3) {
                self.clipboard_msg = None;
            }
        }
        if let Some(ref lr) = self.live_row {
            if let Some((_, at)) = lr.failed {
                if at.elapsed() > Duration::from_secs(12) {
                    self.live_row = None;
                }
            }
        }
    }

    fn handle_key(&mut self, code: KeyCode, modifiers: KeyModifiers) -> bool {
        let is_ctrl_f = modifiers.contains(KeyModifiers::CONTROL)
            && matches!(code, KeyCode::Char('f' | 'F'));
        if self.hist_filtering {
            if is_ctrl_f {
                self.hist_filtering = false;
                self.hist_tab_base = None;
                self.hist_tab_idx = 0;
                return false;
            }
            match code {
                KeyCode::Esc => {
                    self.hist_filter.clear();
                    self.hist_filtering = false;
                    self.hist_tab_base = None;
                    self.hist_tab_idx = 0;
                    self.selected_idx = 0;
                    self.scroll_offset = 0;
                }
                KeyCode::Enter => {
                    self.hist_filtering = false;
                    self.hist_tab_base = None;
                    self.hist_tab_idx = 0;
                    self.selected_idx = 0;
                    self.scroll_offset = 0;
                }
                KeyCode::Backspace => {
                    self.hist_filter.pop();
                    self.hist_tab_base = None;
                    self.hist_tab_idx = 0;
                    self.selected_idx = 0;
                    self.scroll_offset = 0;
                }
                KeyCode::Tab => {
                    if self.hist_filter.trim_start().starts_with('@') {
                        let raw_after_at = self.hist_filter.trim_start()[1..].to_string();
                        if !raw_after_at.contains(|c: char| SCOPED_SEPARATORS.contains(&c))
                            || self.hist_tab_base.is_some()
                        {
                            let base = self
                                .hist_tab_base
                                .clone()
                                .unwrap_or_else(|| raw_after_at.clone());
                            let matches = matching_filter_fields(&base);
                            if !matches.is_empty() {
                                let idx = self.hist_tab_idx % matches.len();
                                self.hist_filter = format!("@{}:", matches[idx]);
                                self.hist_tab_base = Some(base);
                                self.hist_tab_idx = (idx + 1) % matches.len();
                                self.selected_idx = 0;
                                self.scroll_offset = 0;
                            }
                        }
                    }
                }
                KeyCode::Char(c) if !c.is_control() => {
                    self.hist_filter.push(c);
                    self.hist_tab_base = None;
                    self.hist_tab_idx = 0;
                    self.selected_idx = 0;
                    self.scroll_offset = 0;
                }
                _ => {}
            }
            return false;
        }

        if self.modal == ModalKind::ConfirmDelete {
            match code {
                KeyCode::Esc | KeyCode::Char('n' | 'N' | 'q' | 'Q') => {
                    self.pending_delete_id = None;
                    self.modal = ModalKind::None;
                }
                KeyCode::Enter | KeyCode::Char('y' | 'Y') => {
                    if let Some(id) = self.pending_delete_id.take() {
                        let _ = self.store.delete(id);
                        self.rows = self.store.fetch_all().unwrap_or_default();
                        let new_len = self.visible_row_indices().len();
                        if self.selected_idx >= new_len && new_len > 0 {
                            self.selected_idx = new_len - 1;
                        }
                        if !self.testing {
                            if let Ok(mut st) = self.runner.state.lock() {
                                st.status = format!("Deleted run #{id} from history.");
                            }
                        }
                    }
                    self.modal = ModalKind::None;
                }
                _ => {}
            }
            return false;
        }

        if self.modal == ModalKind::Detail {
            match code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q' | 'Q' | 'c' | 'C') => {
                    self.modal = ModalKind::None;
                }
                KeyCode::Up | KeyCode::Left => {
                    let len = self.visible_row_indices().len();
                    if len > 0 {
                        self.selected_idx = if self.selected_idx == 0 {
                            len - 1
                        } else {
                            self.selected_idx - 1
                        };
                    }
                }
                KeyCode::Down | KeyCode::Right => {
                    let len = self.visible_row_indices().len();
                    if len > 0 {
                        self.selected_idx = (self.selected_idx + 1) % len;
                    }
                }
                KeyCode::Char('p' | 'P') => {
                    self.privacy = !self.privacy;
                    let _ = self
                        .store
                        .set_pref("privacy", if self.privacy { "true" } else { "false" });
                }
                KeyCode::Char('?') => {
                    self.modal = ModalKind::Explain;
                }
                KeyCode::Char('e' | 'E') => {
                    self.open_export_modal(ExportScope::Selected);
                }
                _ => {}
            }
            return false;
        }

        if self.modal == ModalKind::Export {
            if let Some(res) = self.export_result.clone() {
                match (res, code) {
                    (ExportFeedback::Saved { ref path, .. }, KeyCode::Char('y' | 'Y')) => {
                        let p = path.display().to_string();
                        let msg = if copy_to_clipboard(&p) {
                            format!("Copied path: {p}")
                        } else {
                            "Clipboard unavailable — copy path manually".to_string()
                        };
                        self.clipboard_msg = Some((msg, Instant::now()));
                    }
                    (ExportFeedback::Saved { ref path, .. }, KeyCode::Char('o' | 'O')) => {
                        if let Some(parent) = path.parent() {
                            let _ = open_path(parent);
                        }
                    }
                    (ExportFeedback::Error(_), KeyCode::Char('b' | 'B') | KeyCode::Backspace) => {
                        self.export_result = None;
                    }
                    (
                        ExportFeedback::Saved { ref path, count, .. },
                        KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q' | 'Q'),
                    ) => {
                        self.clipboard_msg = Some((
                            format!("Exported {count} row(s) → {}", path.display()),
                            Instant::now(),
                        ));
                        self.export_result = None;
                        self.modal = ModalKind::None;
                    }
                    (_, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q' | 'Q')) => {
                        self.export_result = None;
                        self.modal = ModalKind::None;
                    }
                    _ => {}
                }
                return false;
            }

            match code {
                KeyCode::Esc | KeyCode::Char('q' | 'Q') => {
                    self.modal = ModalKind::None;
                }
                KeyCode::Char('1') => {
                    self.export_scope = ExportScope::Selected;
                    self.export_scroll = 0;
                }
                KeyCode::Char('2') => {
                    self.export_scope = ExportScope::Visible;
                    self.export_scroll = 0;
                }
                KeyCode::Char('3') => {
                    self.export_scope = ExportScope::All;
                    self.export_scroll = 0;
                }
                KeyCode::Char('c' | 'C') => {
                    self.export_format = ExportFormat::Csv;
                    self.export_scroll = 0;
                }
                KeyCode::Char('j' | 'J') => {
                    self.export_format = ExportFormat::Json;
                    self.export_scroll = 0;
                }
                KeyCode::Char('m' | 'M') => {
                    self.export_format = ExportFormat::Markdown;
                    self.export_scroll = 0;
                }
                KeyCode::Tab | KeyCode::Right => {
                    self.export_format = match self.export_format {
                        ExportFormat::Csv => ExportFormat::Json,
                        ExportFormat::Json => ExportFormat::Markdown,
                        ExportFormat::Markdown => ExportFormat::Csv,
                    };
                    self.export_scroll = 0;
                }
                KeyCode::BackTab | KeyCode::Left => {
                    self.export_format = match self.export_format {
                        ExportFormat::Csv => ExportFormat::Markdown,
                        ExportFormat::Json => ExportFormat::Csv,
                        ExportFormat::Markdown => ExportFormat::Json,
                    };
                    self.export_scroll = 0;
                }
                KeyCode::Char('p' | 'P') => {
                    self.privacy = !self.privacy;
                    let _ = self
                        .store
                        .set_pref("privacy", if self.privacy { "true" } else { "false" });
                    self.export_scroll = 0;
                }
                KeyCode::Up => {
                    self.export_scroll = self.export_scroll.saturating_sub(1);
                }
                KeyCode::Down => {
                    self.export_scroll = self.export_scroll.saturating_add(1);
                }
                KeyCode::PageUp => {
                    self.export_scroll = self.export_scroll.saturating_sub(10);
                }
                KeyCode::PageDown => {
                    self.export_scroll = self.export_scroll.saturating_add(10);
                }
                KeyCode::Char('y' | 'Y') => {
                    let rows = self.export_rows();
                    let count = rows.len();
                    let content = render_export(&rows, self.export_format, self.privacy);
                    if copy_to_clipboard(&content) {
                        self.export_result = Some(ExportFeedback::Copied {
                            count,
                            format: self.export_format,
                        });
                    } else {
                        self.export_result = Some(ExportFeedback::Error(
                            "Clipboard unavailable — press [S] to save to a file instead."
                                .to_string(),
                        ));
                    }
                }
                KeyCode::Char('s' | 'S') => {
                    let rows = self.export_rows();
                    let count = rows.len();
                    let selected_id = rows.first().map(|r| r.id);
                    let content = render_export(&rows, self.export_format, self.privacy);
                    let path = default_export_path(self.export_scope, selected_id, self.export_format);
                    match atomic_write_file(&path, &content) {
                        Ok(()) => {
                            self.export_result = Some(ExportFeedback::Saved {
                                path,
                                count,
                                format: self.export_format,
                            });
                        }
                        Err(e) => {
                            self.export_result = Some(ExportFeedback::Error(format!(
                                "Could not write {}: {e}",
                                path.display()
                            )));
                        }
                    }
                }
                _ => {}
            }
            return false;
        }

        if self.modal == ModalKind::Explain {
            match code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q' | 'Q' | '?') => {
                    self.modal = ModalKind::None;
                }
                KeyCode::Char('1') => {
                    self.help_tab = 0;
                    self.help_scroll = 0;
                }
                KeyCode::Char('2') => {
                    self.help_tab = 1;
                    self.help_scroll = 0;
                }
                KeyCode::Char('3') => {
                    self.help_tab = 2;
                    self.help_scroll = 0;
                }
                KeyCode::Tab | KeyCode::Right | KeyCode::Char('l' | 'L') => {
                    self.help_tab = (self.help_tab + 1) % 3;
                    self.help_scroll = 0;
                }
                KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h' | 'H') => {
                    self.help_tab = if self.help_tab == 0 {
                        2
                    } else {
                        self.help_tab - 1
                    };
                    self.help_scroll = 0;
                }
                KeyCode::Up | KeyCode::Char('k' | 'K') => {
                    self.help_scroll = self.help_scroll.saturating_sub(1);
                }
                KeyCode::Down | KeyCode::Char('j' | 'J') => {
                    self.help_scroll = self.help_scroll.saturating_add(1);
                }
                _ => {}
            }
            return false;
        }

        if self.modal == ModalKind::Update {
            let open_release = |app: &mut Self| {
                let url = app
                    .update_info
                    .as_ref()
                    .map(|u| effective_release_notes_and_url(u).1)
                    .unwrap_or_else(|| format!("{RELEASES_URL}/latest"));
                let msg = if open_url(&url) {
                    "Opened release page in browser!".to_string()
                } else {
                    format!("Could not launch browser — see {url}")
                };
                app.clipboard_msg = Some((msg, Instant::now()));
            };
            match code {
                KeyCode::Esc | KeyCode::Char('q' | 'Q') => {
                    self.modal = ModalKind::None;
                }
                KeyCode::Char('c' | 'C') => {
                    let cmd = upgrade_command(&detect_install_channel());
                    let msg = if copy_to_clipboard(&cmd) {
                        "Copied upgrade command to clipboard!".to_string()
                    } else {
                        "Clipboard unavailable — copy command manually".to_string()
                    };
                    self.clipboard_msg = Some((msg, Instant::now()));
                }
                KeyCode::Char('o' | 'O') | KeyCode::Enter => {
                    open_release(self);
                }
                KeyCode::Char('r' | 'R') => {
                    if let Some(latest) = self.update_info.as_ref().and_then(|u| u.latest.as_ref())
                    {
                        remember_update_prompt(latest, true, &default_update_cache_path());
                    }
                    self.modal = ModalKind::None;
                }
                KeyCode::Up | KeyCode::Char('k' | 'K') => {
                    self.update_scroll = self.update_scroll.saturating_sub(1);
                }
                KeyCode::Down | KeyCode::Char('j' | 'J') => {
                    self.update_scroll = self.update_scroll.saturating_add(1);
                }
                KeyCode::PageUp => {
                    self.update_scroll = self.update_scroll.saturating_sub(5);
                }
                KeyCode::PageDown => {
                    self.update_scroll = self.update_scroll.saturating_add(5);
                }
                _ => {}
            }
            return false;
        }

        if self.modal == ModalKind::Servers {
            let filtered_len = filter_servers(&self.servers_catalog, &self.server_filter).len();
            let is_ctrl = modifiers.contains(KeyModifiers::CONTROL);
            match code {
                KeyCode::Esc => {
                    self.modal = ModalKind::None;
                }
                KeyCode::Char('u' | 'U') if is_ctrl => {
                    self.server_filter.clear();
                    self.server_selected_idx = 0;
                    self.server_scroll = 0;
                }
                KeyCode::Char('r' | 'R') if is_ctrl => {
                    if self.servers_rx.is_none() {
                        let (srv_tx, srv_rx) = mpsc::channel();
                        let custom_bg = self.custom_servers.clone();
                        std::thread::spawn(move || {
                            let list = force_refresh_server_catalog_with_custom(
                                &default_servers_cache_path(),
                                &custom_bg,
                            );
                            let _ = srv_tx.send(list);
                        });
                        self.servers_rx = Some(srv_rx);
                    }
                }
                KeyCode::Up => {
                    if self.server_selected_idx > 0 {
                        self.server_selected_idx -= 1;
                    }
                }
                KeyCode::Down => {
                    if self.server_selected_idx + 1 < filtered_len {
                        self.server_selected_idx += 1;
                    }
                }
                KeyCode::PageUp => {
                    self.server_selected_idx = self.server_selected_idx.saturating_sub(8);
                }
                KeyCode::PageDown => {
                    if filtered_len > 0 {
                        self.server_selected_idx =
                            (self.server_selected_idx + 8).min(filtered_len - 1);
                    }
                }
                KeyCode::Home => {
                    self.server_selected_idx = 0;
                    self.server_scroll = 0;
                }
                KeyCode::End => {
                    if filtered_len > 0 {
                        self.server_selected_idx = filtered_len - 1;
                    }
                }
                KeyCode::Backspace => {
                    self.server_filter.pop();
                    self.server_selected_idx = 0;
                    self.server_scroll = 0;
                }
                KeyCode::Enter => {
                    let picked = filter_servers(&self.servers_catalog, &self.server_filter)
                        .get(self.server_selected_idx)
                        .map(|s| (*s).clone());
                    if let Some(srv) = picked {
                        self.apply_selected_server(srv, true);
                        self.modal = ModalKind::None;
                    }
                }
                KeyCode::Char(c) if !c.is_control() && !is_ctrl => {
                    self.server_filter.push(c);
                    self.server_selected_idx = 0;
                    self.server_scroll = 0;
                }
                _ => {}
            }
            return false;
        }

        match code {
            KeyCode::Char('q' | 'Q') => return true,
            KeyCode::Esc => {
                if self.testing {
                    self.runner.cancel();
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = "Cancelling test...".to_string();
                    }
                } else if self.live_row.as_ref().is_some_and(|lr| lr.failed.is_some()) {
                    self.live_row = None;
                }
            }
            KeyCode::Char('r' | 'R') => {
                self.start_test();
            }
            KeyCode::Char('b' | 'B') => {
                self.start_test_mode(true);
            }
            KeyCode::Char('s' | 'S') => {
                if !self.testing {
                    self.size_idx = (self.size_idx + 1) % SIZE_PRESETS.len();
                    self.duration_override = None;
                    let p = SIZE_PRESETS[self.size_idx];
                    let _ = self.store.set_pref("size", &p.compat_mb.to_string());
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = to_ascii(&format!("Test duration set to {}", p.label));
                    }
                }
            }
            KeyCode::Char('p' | 'P') => {
                self.privacy = !self.privacy;
                let _ = self
                    .store
                    .set_pref("privacy", if self.privacy { "true" } else { "false" });
                if !self.testing {
                    let msg = if self.privacy {
                        "Privacy Mode enabled (PII masked)"
                    } else {
                        "Privacy Mode disabled"
                    };
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = msg.to_string();
                    }
                }
            }
            KeyCode::Char('c' | 'C') => {
                self.theme = next_theme(&self.theme).to_string();
                let _ = self.store.set_pref("theme", &self.theme);
                if !self.testing {
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = format!("Theme: {}", self.theme);
                    }
                }
            }
            KeyCode::Char('n' | 'N') => {
                let mode = cycle_glyph_mode();
                let _ = self.store.set_pref("glyphs", mode);
                if !self.testing {
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = match mode {
                            "nerd" => "Glyphs: Nerd Font (requires a Nerd Font)".to_string(),
                            "ascii" => "Glyphs: ASCII".to_string(),
                            _ => "Glyphs: Unicode".to_string(),
                        };
                    }
                }
            }
            KeyCode::Char('w' | 'W') => {
                self.text_weight = (self.text_weight + 1) % 3;
                let pref = match self.text_weight {
                    1 => "soft",
                    2 => "light",
                    _ => "crisp",
                };
                let _ = self.store.set_pref("text_weight", pref);
                if !self.testing {
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = match self.text_weight {
                            1 => "Text weight: Soft (no bold)".to_string(),
                            2 => "Text weight: Light (no bold + dim muted)".to_string(),
                            _ => "Text weight: Crisp (default bold)".to_string(),
                        };
                    }
                }
            }
            KeyCode::Char('m' | 'M') => {
                self.speed_unit = self.speed_unit.toggle();
                let _ = self.store.set_pref("speed_unit", self.speed_unit.as_str());
                if !self.testing {
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = match self.speed_unit {
                            SpeedUnit::Auto => {
                                "Speed units: Auto (Kbps / Mbps / Gbps / Tbps)".to_string()
                            }
                            SpeedUnit::Mbps => "Speed units: Mbps (fixed)".to_string(),
                        };
                    }
                }
            }
            KeyCode::Char('t' | 'T') => {
                self.trends_mode = match self.trends_mode {
                    TrendsMode::Speed => TrendsMode::Latency,
                    TrendsMode::Latency => TrendsMode::Speed,
                };
                let _ = self.store.set_pref(
                    "trends_mode",
                    if self.trends_mode == TrendsMode::Latency {
                        "latency"
                    } else {
                        "speed"
                    },
                );
                if !self.testing {
                    let lbl = match self.trends_mode {
                        TrendsMode::Latency => "Latency & Jitter",
                        TrendsMode::Speed => "Download & Upload",
                    };
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = format!("Trends view: {lbl}");
                    }
                }
            }
            KeyCode::Char('g' | 'G') => {
                if !self.testing {
                    self.server_filter.clear();
                    self.server_scroll = 0;
                    self.server_selected_idx = self
                        .servers_catalog
                        .iter()
                        .position(|s| s.id == self.server.id)
                        .unwrap_or(0);
                    self.modal = ModalKind::Servers;
                }
            }
            KeyCode::Char('u' | 'U') => {
                // Non-blocking: spawn background check if enabled and not yet loaded (or prior check failed),
                // and always open the Update / Release Notes modal so users can read changelog notes
                // or open the GitHub Release page anytime.
                let needs_fetch = self
                    .update_info
                    .as_ref()
                    .is_none_or(|i| i.latest.is_none());
                if self.check_updates && needs_fetch && self.update_rx.is_none() {
                    let (tx, rx) = mpsc::channel();
                    std::thread::spawn(move || {
                        let info =
                            check_for_update(true, true, &default_update_cache_path(), None);
                        let _ = tx.send(info);
                    });
                    self.update_rx = Some(rx);
                }
                self.update_scroll = 0;
                self.clipboard_msg = None;
                self.modal = ModalKind::Update;
            }
            KeyCode::Enter => {
                if !self.visible_row_indices().is_empty() {
                    self.modal = ModalKind::Detail;
                }
            }
            KeyCode::Char('o') => {
                self.hist_sort = self.hist_sort.next();
                self.hist_desc = self.hist_sort.default_desc();
                self.selected_idx = 0;
                self.scroll_offset = 0;
            }
            KeyCode::Char('O') => {
                self.hist_desc = !self.hist_desc;
                self.selected_idx = 0;
                self.scroll_offset = 0;
            }
            KeyCode::Char('f' | 'F' | '/') => {
                self.hist_filtering = true;
                self.hist_tab_base = None;
                self.hist_tab_idx = 0;
                self.selected_idx = 0;
                self.scroll_offset = 0;
            }
            KeyCode::Char('?') => {
                self.modal = ModalKind::Explain;
            }
            KeyCode::Char('e' | 'E') => {
                self.open_export_modal(ExportScope::Visible);
            }
            KeyCode::Char('d' | 'D') => {
                let vis = self.visible_row_indices();
                if let Some(&real_idx) = vis.get(self.selected_idx) {
                    self.pending_delete_id = Some(self.rows[real_idx].id);
                    self.modal = ModalKind::ConfirmDelete;
                }
            }
            KeyCode::Up => {
                if self.selected_idx > 0 {
                    self.selected_idx -= 1;
                }
            }
            KeyCode::Down if self.selected_idx + 1 < self.rows.len() => {
                self.selected_idx += 1;
            }
            _ => {}
        }
        false
    }

    fn render(&mut self, f: &mut Frame) {
        let area = f.area();
        let colors = TuiColors::from_theme(&self.theme, self.no_color);
        let border_type = if use_unicode() {
            BorderType::Rounded
        } else {
            BorderType::Plain
        };

        // Terminal dimension guard: 80x24
        if area.width < 80 || area.height < 24 {
            let w_col = if area.width < 80 {
                colors.warn
            } else {
                colors.down
            };
            let h_col = if area.height < 24 {
                colors.warn
            } else {
                colors.down
            };
            if area.height < 3 {
                let msg = format!(
                    "Terminal too small: {}x{} (min 80x24)",
                    area.width, area.height
                );
                f.render_widget(
                    Paragraph::new(msg)
                        .style(Style::default().fg(colors.warn))
                        .alignment(Alignment::Center),
                    area,
                );
            } else if area.width < 42 || area.height < 9 {
                let lines = vec![
                    Line::from(Span::styled(
                        "Terminal size too small",
                        Style::default()
                            .fg(colors.warn)
                            .add_modifier(Modifier::BOLD),
                    )),
                    Line::from(vec![
                        Span::styled("Width = ", Style::default().fg(colors.muted)),
                        Span::styled(
                            area.width.to_string(),
                            Style::default().fg(w_col).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled("  Height = ", Style::default().fg(colors.muted)),
                        Span::styled(
                            area.height.to_string(),
                            Style::default().fg(h_col).add_modifier(Modifier::BOLD),
                        ),
                    ]),
                    Line::from(Span::styled(
                        "Needed: Width = 80  Height = 24",
                        Style::default().fg(colors.white),
                    )),
                ];
                let y = area.height.saturating_sub(3) / 2;
                f.render_widget(
                    Paragraph::new(lines).alignment(Alignment::Center),
                    Rect::new(0, y, area.width, 3),
                );
            } else {
                let box_w = 42u16.min(area.width.saturating_sub(2));
                let box_h = 9u16.min(area.height.saturating_sub(2));
                let rect = Rect::new(
                    (area.width - box_w) / 2,
                    (area.height - box_h) / 2,
                    box_w,
                    box_h,
                );
                let block = Block::default()
                    .borders(Borders::ALL)
                    .border_type(border_type)
                    .padding(Padding::new(2, 2, 1, 1))
                    .border_style(Style::default().fg(colors.accent))
                    .title(Span::styled(
                        " blip ",
                        Style::default()
                            .fg(colors.accent)
                            .add_modifier(Modifier::BOLD),
                    ));
                let lines = vec![
                    Line::from(Span::styled(
                        "Terminal size too small:",
                        Style::default()
                            .fg(colors.warn)
                            .add_modifier(Modifier::BOLD),
                    )),
                    Line::from(vec![
                        Span::styled("Width = ", Style::default().fg(colors.muted)),
                        Span::styled(
                            format!("{:<4}", area.width),
                            Style::default().fg(w_col).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled("  Height = ", Style::default().fg(colors.muted)),
                        Span::styled(
                            area.height.to_string(),
                            Style::default().fg(h_col).add_modifier(Modifier::BOLD),
                        ),
                    ]),
                    Line::from(""),
                    Line::from(Span::styled(
                        "Needed for current config:",
                        Style::default().fg(colors.muted),
                    )),
                    Line::from(Span::styled(
                        "Width = 80    Height = 24",
                        Style::default()
                            .fg(colors.white)
                            .add_modifier(Modifier::BOLD),
                    )),
                ];
                f.render_widget(
                    Paragraph::new(lines)
                        .alignment(Alignment::Center)
                        .block(block),
                    rect,
                );
            }
            return;
        }

        let st = self.runner.snapshot();
        let margin = if area.width < 84 { 1u16 } else { 2u16 };
        let top_pad = if area.height < 26 { 0u16 } else { 1u16 };
        let inner = Rect::new(
            area.x + margin,
            area.y,
            area.width.saturating_sub(margin * 2),
            area.height,
        );

        let bar_height = if area.height >= 30 { 3 } else { 2 };
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(top_pad),    // top padding
                Constraint::Length(6),          // header
                Constraint::Length(6),          // profile split
                Constraint::Length(4),          // metric cards
                Constraint::Length(bar_height), // progress + status
                Constraint::Min(5),             // history browser
                Constraint::Length(1),          // footer keybinds
            ])
            .split(inner);

        self.render_header(f, chunks[1], &st, &colors, border_type);
        self.render_profile(f, chunks[2], &st, &colors, border_type);
        self.render_metrics(f, chunks[3], &st, &colors, border_type);
        self.render_progress(f, chunks[4], &st, &colors);
        self.render_history(f, chunks[5], &colors, border_type);
        self.render_footer(f, chunks[6], &colors);

        match self.modal {
            ModalKind::Detail => self.render_detail_modal(f, area, &colors, border_type),
            ModalKind::Update => self.render_update_modal(f, area, &colors, border_type),
            ModalKind::Servers => self.render_servers_modal(f, area, &colors, border_type),
            ModalKind::Explain => self.render_explain_modal(f, area, &colors, border_type),
            ModalKind::Export => self.render_export_modal(f, area, &colors, border_type),
            ModalKind::ConfirmDelete => {
                self.render_delete_confirm_modal(f, area, &colors, border_type)
            }
            ModalKind::None => {}
        }

        if self.text_weight > 0 {
            let buf = f.buffer_mut();
            for cell in buf.content.iter_mut() {
                cell.modifier.remove(Modifier::BOLD);
                if self.text_weight == 2 && cell.fg == colors.muted {
                    cell.modifier.insert(Modifier::DIM);
                }
            }
        }
    }

    fn render_header(
        &self,
        f: &mut Frame,
        area: Rect,
        st: &crate::engine::RunnerState,
        colors: &TuiColors,
        border_type: BorderType,
    ) {
        let dot = if self.testing {
            logo_dots()[self.tick % 4]
        } else {
            "●"
        };
        let logo_lines = build_logo_lines(dot);
        let logo_col = match st.phase {
            TestPhase::Ping | TestPhase::Error => colors.warn,
            TestPhase::Download | TestPhase::Done => colors.down,
            TestPhase::Upload => colors.up,
            TestPhase::Idle => colors.white,
        };

        // Left: 5-row logo + row 6 signature
        for (i, line) in logo_lines.iter().enumerate() {
            let rect = Rect::new(area.x, area.y + i as u16, 23.min(area.width), 1);
            f.render_widget(
                Paragraph::new(Span::styled(
                    line.as_str(),
                    Style::default().fg(logo_col).add_modifier(Modifier::BOLD),
                )),
                rect,
            );
        }

        // Animated equalizer beside logo when testing (reserve slot to prevent layout shift)
        let info_x = area.x + 24;
        let meta_x = if area.width >= 30 {
            if self.testing {
                let bars = pulse_bars()[self.tick % 4];
                for (i, bar) in bars.iter().enumerate() {
                    let rect = Rect::new(info_x, area.y + 1 + i as u16, 3, 1);
                    f.render_widget(
                        Paragraph::new(Span::styled(
                            *bar,
                            Style::default().fg(logo_col).add_modifier(Modifier::BOLD),
                        )),
                        rect,
                    );
                }
            }
            info_x + 5
        } else {
            info_x
        };

        // Row 6 signature
        let sig_line = Line::from(vec![Span::styled(
            "by picogeeks",
            Style::default().fg(colors.muted),
        )]);
        f.render_widget(
            Paragraph::new(sig_line),
            Rect::new(area.x, area.y + 5, 30.min(area.width), 1),
        );

        // Update badge right-aligned on y=area.y+5
        let badge = update_badge_text(self.update_info.as_ref());
        if !badge.is_empty() && area.width > 30 + badge.chars().count() as u16 {
            let b_ascii = to_ascii(&badge);
            let bw = b_ascii.chars().count() as u16;
            let bx = area.x + area.width.saturating_sub(bw);
            f.render_widget(
                Paragraph::new(Span::styled(
                    b_ascii,
                    Style::default()
                        .fg(colors.warn)
                        .add_modifier(Modifier::BOLD),
                )),
                Rect::new(bx, area.y + 5, bw, 1),
            );
        }

        // Center info block
        let show_trends = area.width >= 94;
        let trends_w = if show_trends {
            (area.width as usize / 3).clamp(26, 34) as u16
        } else {
            0
        };
        let trends_x = area.x + area.width.saturating_sub(trends_w);
        let meta_max_w = if show_trends {
            trends_x.saturating_sub(meta_x + 2)
        } else {
            (area.x + area.width).saturating_sub(meta_x)
        };
        if meta_max_w > 10 {
            let preset = SIZE_PRESETS[self.size_idx];
            if self.privacy {
                let priv_style = if self.no_color {
                    Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED)
                } else {
                    Style::default()
                        .fg(colors.select_fg)
                        .bg(colors.warn)
                        .add_modifier(Modifier::BOLD)
                };
                f.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(" PRIVACY ", priv_style),
                        Span::styled(
                            to_ascii(&format!(" • v{VERSION}")),
                            Style::default().fg(colors.muted),
                        ),
                    ])),
                    Rect::new(meta_x, area.y, meta_max_w, 1),
                );
            } else {
                f.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(format!("v{VERSION}"), Style::default().fg(colors.muted)),
                        Span::styled(to_ascii("  • "), Style::default().fg(colors.muted)),
                        Span::styled(
                            format!("{} {}", glyph("theme"), self.theme),
                            Style::default().fg(colors.accent),
                        ),
                    ])),
                    Rect::new(meta_x, area.y, meta_max_w, 1),
                );
            }
            f.render_widget(
                Paragraph::new(Span::styled(
                    "bandwidth & latency monitor",
                    Style::default().fg(colors.muted),
                )),
                Rect::new(meta_x, area.y + 1, meta_max_w, 1),
            );
            let disp_iface = if self.privacy {
                mask_iface(&st.iface_summary)
            } else {
                st.iface_summary.clone()
            };
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("Interface: ", Style::default().fg(colors.muted)),
                    Span::styled(to_ascii(&disp_iface), Style::default().fg(colors.accent)),
                ])),
                Rect::new(meta_x, area.y + 2, meta_max_w, 1),
            );
            let disp_vpn = if st.vpn_name.is_empty() {
                String::new()
            } else if self.privacy {
                to_ascii(MASK_VISUAL_SHORT)
            } else {
                st.vpn_name.clone()
            };
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("VPN      : ", Style::default().fg(colors.muted)),
                    Span::styled(disp_vpn, Style::default().fg(colors.accent)),
                ])),
                Rect::new(meta_x, area.y + 3, meta_max_w, 1),
            );
            let dur_label = match self.duration_override {
                Some(d) => format!("{d}s / phase"),
                None => preset.label.to_string(),
            };
            let streams_label = match self.streams_override {
                Some(n) => format!("{n} streams"),
                None => "auto".to_string(),
            };
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("Duration : ", Style::default().fg(colors.muted)),
                    Span::styled(
                        to_ascii(&format!("{dur_label} ({streams_label})")),
                        Style::default().fg(colors.white),
                    ),
                ])),
                Rect::new(meta_x, area.y + 4, meta_max_w, 1),
            );
        }

        // Right: 5-line SPEED TRENDS / LIVE TRENDS box
        if show_trends {
            let trends_rect = Rect::new(trends_x, area.y, trends_w, 5);
            let title = if self.testing {
                " LIVE TRENDS "
            } else if self.trends_mode == TrendsMode::Speed {
                " SPEED TRENDS "
            } else {
                " LATENCY TRENDS "
            };
            let trends_border = if self.testing {
                colors.accent
            } else {
                colors.muted
            };
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(border_type)
                .padding(Padding::horizontal(1))
                .border_style(Style::default().fg(trends_border))
                .title(Span::styled(
                    title,
                    Style::default()
                        .fg(colors.accent)
                        .add_modifier(Modifier::BOLD),
                ));
            let inner_t = block.inner(trends_rect);
            f.render_widget(block, trends_rect);

            let spark_w = (inner_t.width as usize).saturating_sub(12).max(6);
            let samples_per_cell = if use_unicode() { 2 } else { 1 };
            let max_samples = spark_w * samples_per_cell;

            if self.testing {
                let d_samples: Vec<f64> = st
                    .live_down_samples
                    .iter()
                    .rev()
                    .take(max_samples)
                    .copied()
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                let u_samples: Vec<f64> = st
                    .live_up_samples
                    .iter()
                    .rev()
                    .take(max_samples)
                    .copied()
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                let d_peak = d_samples.iter().copied().fold(0.0_f64, f64::max);
                let u_peak = u_samples.iter().copied().fold(0.0_f64, f64::max);
                let d_spark = if d_samples.is_empty() {
                    "waiting...".to_string()
                } else {
                    render_sparkline_live(&d_samples, Some(d_peak.max(1.0)), 0.0)
                };
                let u_spark = if u_samples.is_empty() {
                    "waiting...".to_string()
                } else {
                    render_sparkline_live(&u_samples, Some(u_peak.max(1.0)), 0.0)
                };
                let status_r = if st.phase == TestPhase::Ping {
                    Span::styled(
                        format!("ping {}ms", st.ping_val),
                        Style::default().fg(colors.warn),
                    )
                } else {
                    Span::styled(
                        to_ascii(&format!("↓{} ↑{}", st.down_val, st.up_val)),
                        Style::default().fg(colors.down),
                    )
                };
                let lines = vec![
                    Line::from(vec![
                        Span::styled(to_ascii("↓ "), Style::default().fg(colors.down)),
                        Span::styled(
                            format!("{:<w$}", d_spark, w = spark_w),
                            Style::default().fg(colors.down),
                        ),
                        Span::styled(
                            format!(" max {:>4.0}", d_peak),
                            Style::default().fg(colors.muted),
                        ),
                    ]),
                    Line::from(vec![
                        Span::styled(to_ascii("↑ "), Style::default().fg(colors.up)),
                        Span::styled(
                            format!("{:<w$}", u_spark, w = spark_w),
                            Style::default().fg(colors.up),
                        ),
                        Span::styled(
                            format!(" max {:>4.0}", u_peak),
                            Style::default().fg(colors.muted),
                        ),
                    ]),
                    Line::from(vec![
                        Span::styled(
                            "LIVE ",
                            Style::default()
                                .fg(colors.accent)
                                .add_modifier(Modifier::BOLD),
                        ),
                        status_r,
                    ]),
                ];
                f.render_widget(Paragraph::new(lines), inner_t);
            } else if !self.rows.is_empty() {
                let sample_count = self.rows.len().min(max_samples);
                let win_start = if self.selected_idx >= sample_count {
                    (self.selected_idx + 1 - sample_count)
                        .min(self.rows.len().saturating_sub(sample_count))
                } else {
                    0
                };
                let chron: Vec<&HistoryRow> = self.rows[win_start..win_start + sample_count]
                    .iter()
                    .rev()
                    .collect();
                let rel_idx = self.selected_idx.saturating_sub(win_start);
                let offset = sample_count % samples_per_cell;
                let cell_count = sample_count.div_ceil(samples_per_cell);
                let sel_cell_idx = ((sample_count - 1 - rel_idx) + offset) / samples_per_cell;
                let pad_left = spark_w.saturating_sub(cell_count);
                let sel = &self.rows[self.selected_idx];

                let render_row_spans = |lbl: &str,
                                        vals: &[f64],
                                        col: ratatui::style::Color,
                                        relative: bool|
                 -> Line<'static> {
                    let peak = vals.iter().copied().fold(0.0_f64, f64::max);
                    let min_v = vals.iter().copied().fold(f64::INFINITY, f64::min);
                    let floor = if relative && peak > min_v { min_v } else { 0.0 };
                    let spark = render_sparkline(vals, Some(peak.max(1.0)), floor);
                    let mut spans = vec![
                        Span::styled(
                            to_ascii(&format!("{lbl} ")),
                            Style::default().fg(col).add_modifier(Modifier::BOLD),
                        ),
                        Span::raw(" ".repeat(pad_left)),
                    ];
                    for (idx, ch) in spark.chars().enumerate() {
                        let style = if sel_cell_idx == idx {
                            Style::default()
                                .fg(col)
                                .add_modifier(Modifier::BOLD | Modifier::REVERSED)
                        } else {
                            Style::default().fg(col)
                        };
                        spans.push(Span::styled(ch.to_string(), style));
                    }
                    spans.push(Span::styled(
                        format!(" max {:>4.0}", peak),
                        Style::default().fg(colors.muted),
                    ));
                    Line::from(spans)
                };

                let mut lines = if self.trends_mode == TrendsMode::Speed {
                    let downs: Vec<f64> = chron.iter().map(|r| r.download_mbps).collect();
                    let ups: Vec<f64> = chron.iter().map(|r| r.upload_mbps).collect();
                    vec![
                        render_row_spans("↓", &downs, colors.down, false),
                        render_row_spans("↑", &ups, colors.up, false),
                    ]
                } else {
                    let pings: Vec<f64> = chron.iter().map(|r| r.ping_ms).collect();
                    let jitters: Vec<f64> = (0..pings.len())
                        .map(|i| {
                            if let Some(j) = chron[i].jitter_ms {
                                j
                            } else if i == 0 {
                                0.0
                            } else {
                                (pings[i] - pings[i - 1]).abs()
                            }
                        })
                        .collect();
                    vec![
                        render_row_spans("P", &pings, colors.warn, true),
                        render_row_spans("J", &jitters, colors.accent, false),
                    ]
                };

                let mut row3 = vec![' '; inner_t.width as usize];
                let cursor_col = 2 + pad_left + sel_cell_idx;
                let readout = if self.trends_mode == TrendsMode::Latency {
                    format!("#{} {:.1}ms", sel.id, sel.ping_ms)
                } else {
                    to_ascii(&format!(
                        "#{} ↓{:.0} ↑{:.0}",
                        sel.id, sel.download_mbps, sel.upload_mbps
                    ))
                };
                let r_chars: Vec<char> = readout.chars().collect();
                let r_start = (inner_t.width as usize).saturating_sub(r_chars.len());
                if cursor_col < r_start {
                    row3[cursor_col] = if use_unicode() { '▲' } else { '^' };
                }
                let mut cursor_spans = Vec::new();
                if cursor_col < r_start {
                    cursor_spans.push(Span::raw(" ".repeat(cursor_col)));
                    cursor_spans.push(Span::styled(
                        row3[cursor_col].to_string(),
                        Style::default()
                            .fg(colors.accent)
                            .add_modifier(Modifier::BOLD),
                    ));
                    let gap = r_start.saturating_sub(cursor_col + 1);
                    cursor_spans.push(Span::raw(" ".repeat(gap)));
                } else {
                    cursor_spans.push(Span::raw(" ".repeat(r_start)));
                }
                cursor_spans.push(Span::styled(
                    format!("#{} ", sel.id),
                    Style::default().fg(colors.accent),
                ));
                if self.trends_mode == TrendsMode::Latency {
                    cursor_spans.push(Span::styled(
                        format!("{:.1}ms", sel.ping_ms),
                        Style::default().fg(colors.warn),
                    ));
                } else {
                    cursor_spans.push(Span::styled(
                        to_ascii(&format!("↓{:.0} ", sel.download_mbps)),
                        Style::default().fg(colors.down),
                    ));
                    cursor_spans.push(Span::styled(
                        to_ascii(&format!("↑{:.0}", sel.upload_mbps)),
                        Style::default().fg(colors.up),
                    ));
                }
                lines.push(Line::from(cursor_spans));
                f.render_widget(Paragraph::new(lines), inner_t);
            } else {
                let empty_y = inner_t.y + inner_t.height / 2;
                f.render_widget(
                    Paragraph::new(Span::styled(
                        "No history yet",
                        Style::default().fg(colors.muted),
                    ))
                    .alignment(Alignment::Center),
                    Rect::new(inner_t.x, empty_y, inner_t.width, 1),
                );
            }
        }
    }

    fn render_profile(
        &self,
        f: &mut Frame,
        area: Rect,
        st: &crate::engine::RunnerState,
        colors: &TuiColors,
        border_type: BorderType,
    ) {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Fill(1),
                Constraint::Length(1),
                Constraint::Fill(1),
            ])
            .split(area);

        let disp_isp = if self.privacy {
            if st.asn.is_empty() {
                MASK_VISUAL.to_string()
            } else {
                MASK_VISUAL_ASN.to_string()
            }
        } else if !st.asn.is_empty() && !st.isp.contains(&st.asn) {
            format!("{} ({})", st.isp, st.asn)
        } else {
            st.isp.clone()
        };
        let disp_loc = if self.privacy {
            MASK_VISUAL
        } else {
            &st.location
        };
        let disp_iface = if self.privacy {
            mask_iface(&st.iface_summary)
        } else {
            st.iface_summary.clone()
        };
        let disp_lan = if self.privacy {
            MASK_VISUAL_IP
        } else {
            &st.lan_ip
        };
        let disp_vpn = if st.vpn_name.is_empty() {
            String::new()
        } else if self.privacy {
            to_ascii(MASK_VISUAL_SHORT)
        } else {
            st.vpn_name.clone()
        };

        let left_block = Block::default()
            .borders(Borders::ALL)
            .border_type(border_type)
            .padding(Padding::horizontal(1))
            .border_style(Style::default().fg(colors.muted))
            .title(Span::styled(
                " CONNECTION PROFILE ",
                Style::default()
                    .fg(colors.white)
                    .add_modifier(Modifier::BOLD),
            ));
        let left_lines = vec![
            Line::from(vec![
                Span::styled("ISP      : ", Style::default().fg(colors.muted)),
                Span::styled(disp_isp, Style::default().fg(colors.white)),
            ]),
            Line::from(vec![
                Span::styled("Location : ", Style::default().fg(colors.muted)),
                Span::styled(disp_loc, Style::default().fg(colors.white)),
            ]),
            Line::from(vec![
                Span::styled("Interface: ", Style::default().fg(colors.muted)),
                Span::styled(
                    to_ascii(&format!("{disp_iface}  •  LAN: {disp_lan}")),
                    Style::default().fg(colors.accent),
                ),
            ]),
            Line::from(vec![
                Span::styled("VPN      : ", Style::default().fg(colors.muted)),
                Span::styled(disp_vpn, Style::default().fg(colors.accent)),
            ]),
        ];
        f.render_widget(Paragraph::new(left_lines).block(left_block), cols[0]);

        let node_str = if self.server.is_cloudflare() {
            st.colo_display.clone()
        } else {
            self.server.colo_label()
        };
        let disp_node = if self.privacy {
            MASK_VISUAL_EDGE.to_string()
        } else {
            node_str
        };
        let disp_server = if self.server.is_cloudflare() {
            st.edge_server.clone()
        } else {
            self.server.edge_label()
        };
        let disp_ip = if self.privacy {
            MASK_VISUAL_IP
        } else {
            &st.ip
        };
        let right_block = Block::default()
            .borders(Borders::ALL)
            .border_type(border_type)
            .padding(Padding::horizontal(1))
            .border_style(Style::default().fg(colors.muted))
            .title(Span::styled(
                " EDGE & ROUTE ",
                Style::default()
                    .fg(colors.accent)
                    .add_modifier(Modifier::BOLD),
            ));
        let right_lines = vec![
            Line::from(vec![
                Span::styled("Node     : ", Style::default().fg(colors.muted)),
                Span::styled(
                    disp_node,
                    Style::default().fg(if self.privacy {
                        colors.warn
                    } else {
                        colors.accent
                    }),
                ),
            ]),
            Line::from(vec![
                Span::styled("Server   : ", Style::default().fg(colors.muted)),
                Span::styled(disp_server, Style::default().fg(colors.white)),
            ]),
            Line::from(vec![
                Span::styled("Protocol : ", Style::default().fg(colors.muted)),
                Span::styled(
                    to_ascii(&format!("HTTP/1.1  •  {}", st.tls_version)),
                    Style::default().fg(colors.white),
                ),
            ]),
            Line::from(vec![
                Span::styled("Public IP: ", Style::default().fg(colors.muted)),
                Span::styled(
                    disp_ip,
                    Style::default().fg(if self.privacy {
                        colors.warn
                    } else {
                        colors.white
                    }),
                ),
            ]),
        ];
        f.render_widget(Paragraph::new(right_lines).block(right_block), cols[2]);
    }

    fn render_metrics(
        &self,
        f: &mut Frame,
        area: Rect,
        st: &crate::engine::RunnerState,
        colors: &TuiColors,
        border_type: BorderType,
    ) {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Fill(1),
                Constraint::Length(1),
                Constraint::Fill(1),
                Constraint::Length(1),
                Constraint::Fill(1),
            ])
            .split(area);
        let preset = SIZE_PRESETS[self.size_idx];

        let matching: Vec<&HistoryRow> = self
            .rows
            .iter()
            .filter(|r| {
                let (ci, cv) = split_legacy_iface_vpn(&r.iface, &r.vpn);
                ci == st.iface_summary
                    && cv == st.vpn_name
                    && r.server == self.server.id
                    && (st.isp.is_empty() || r.isp == st.isp)
            })
            .collect();
        let has_hist = matching.len() >= 2 || (self.testing && !matching.is_empty());
        let (avg_p, avg_d, avg_u) = if has_hist {
            let n = matching.len() as f64;
            (
                matching.iter().map(|r| r.ping_ms).sum::<f64>() / n,
                matching.iter().map(|r| r.download_mbps).sum::<f64>() / n,
                matching.iter().map(|r| r.upload_mbps).sum::<f64>() / n,
            )
        } else {
            (0.0, 0.0, 0.0)
        };

        let phase_tag = match self.duration_override {
            Some(d) => format!("{d}s"),
            None => preset.short_label.to_string(),
        };
        let cards = [
            (
                "LATENCY",
                &st.ping_val,
                "ms",
                colors.warn,
                st.phase == TestPhase::Ping,
                avg_p,
                true,
            ),
            (
                &format!("DOWNLOAD ({phase_tag})"),
                &st.down_val,
                "Mbps",
                colors.down,
                st.phase == TestPhase::Download,
                avg_d,
                false,
            ),
            (
                &format!("UPLOAD ({phase_tag})"),
                &st.up_val,
                "Mbps",
                colors.up,
                st.phase == TestPhase::Upload,
                avg_u,
                false,
            ),
        ];

        for (idx, (title, val, unit, col, active, avg, is_latency)) in cards.iter().enumerate() {
            let is_placeholder = val.as_str() == "---" || val.as_str() == "--";
            let val_style = if is_placeholder {
                Style::default().fg(colors.muted)
            } else {
                Style::default().fg(*col).add_modifier(Modifier::BOLD)
            };

            let inner_w = (cols[idx * 2].width as usize).saturating_sub(2);
            let title_base = if *active {
                to_ascii(&format!(" ▸ {title} "))
            } else {
                format!(" {title} ")
            };
            let compact_title = title.replace(" MB)", "M)");
            let title_compact = if *active {
                to_ascii(&format!(" ▸ {compact_title} "))
            } else {
                format!(" {compact_title} ")
            };

            let badge: Option<(String, ratatui::style::Color)> =
                if has_hist && !is_placeholder && *avg > 0.0 {
                    val.parse::<f64>().ok().map(|cur| {
                        if *is_latency {
                            let full = format!(" avg {avg:.1}ms ");
                            let compact = format!(" avg {avg:.1} ");
                            let txt = if inner_w > title_base.chars().count() + full.len() {
                                full
                            } else {
                                compact
                            };
                            (txt, colors.muted)
                        } else {
                            let diff_pct = ((cur - *avg) / *avg) * 100.0;
                            let delta_col = if diff_pct >= 0.0 {
                                colors.down
                            } else {
                                colors.muted
                            };
                            let full = format!(" {diff_pct:+.0}% avg ");
                            let compact = format!(" {diff_pct:+.0}% ");
                            let txt = if inner_w > title_base.chars().count() + full.len() {
                                full
                            } else {
                                compact
                            };
                            (txt, delta_col)
                        }
                    })
                } else {
                    None
                };

            let title_txt = if let Some((ref badge_txt, _)) = badge {
                if inner_w > title_base.chars().count() + badge_txt.len() {
                    title_base
                } else {
                    title_compact
                }
            } else {
                title_base
            };

            let border_style = if *active {
                Style::default().fg(*col).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(colors.muted)
            };
            let mut title_style = Style::default().fg(*col);
            if *active {
                title_style = title_style.add_modifier(Modifier::BOLD);
            }
            let mut block = Block::default()
                .borders(Borders::ALL)
                .border_type(border_type)
                .border_style(border_style)
                .title_top(Line::from(Span::styled(title_txt.clone(), title_style)));

            if let Some((badge_txt, badge_col)) = badge {
                if inner_w >= title_txt.chars().count() + badge_txt.len() {
                    block = block.title_top(
                        Line::from(Span::styled(badge_txt, Style::default().fg(badge_col)))
                            .right_aligned(),
                    );
                }
            }

            let (disp_val, disp_unit) = if !*is_latency && !is_placeholder {
                if let Ok(mbps) = val.parse::<f64>() {
                    let (n, u) = format_speed_parts(mbps, self.speed_unit, false);
                    (n, u)
                } else {
                    ((*val).clone(), *unit)
                }
            } else {
                ((*val).clone(), *unit)
            };
            let val_line = Line::from(vec![
                Span::styled(disp_val, val_style),
                Span::styled(format!(" {disp_unit}"), Style::default().fg(colors.muted)),
            ]);

            let live_samples: Option<&[f64]> = if *active && !*is_latency {
                if st.phase == TestPhase::Download && !st.live_down_samples.is_empty() {
                    Some(&st.live_down_samples)
                } else if st.phase == TestPhase::Upload && !st.live_up_samples.is_empty() {
                    Some(&st.live_up_samples)
                } else {
                    None
                }
            } else {
                None
            };

            let sub_line = if *active && *is_latency {
                let mut parts = Vec::new();
                if st.jitter_val != "--" {
                    parts.push(format!("jit {}ms", st.jitter_val));
                }
                if st.loss_val != "--" {
                    parts.push(format!("loss {}%", st.loss_val));
                }
                let txt = if parts.is_empty() {
                    "measuring...".to_string()
                } else {
                    parts.join(" · ")
                };
                Line::from(Span::styled(
                    to_ascii(&txt),
                    Style::default().fg(colors.muted),
                ))
            } else if *is_latency && (st.jitter_val != "--" || st.loss_val != "--") {
                let jit_txt = if st.jitter_val != "--" {
                    format!("jit {}ms", st.jitter_val)
                } else {
                    "jit --".to_string()
                };
                let loss_num = st.loss_val.parse::<f64>().unwrap_or(0.0);
                let loss_col = if loss_num > 0.0 {
                    colors.warn
                } else {
                    colors.muted
                };
                let loss_txt = if st.loss_val != "--" {
                    format!("loss {}%", st.loss_val)
                } else {
                    "loss --".to_string()
                };
                Line::from(vec![
                    Span::styled(jit_txt, Style::default().fg(colors.muted)),
                    Span::styled(to_ascii(" · "), Style::default().fg(colors.muted)),
                    Span::styled(loss_txt, Style::default().fg(loss_col)),
                ])
            } else if let Some(samples) = live_samples {
                let max_cells = (cols[idx * 2].width as usize).saturating_sub(6).clamp(6, 18);
                let per_cell = if use_unicode() { 2 } else { 1 };
                let take_n = max_cells * per_cell;
                let slice = if samples.len() > take_n {
                    &samples[samples.len() - take_n..]
                } else {
                    samples
                };
                let peak = slice.iter().copied().fold(0.0_f64, f64::max).max(1.0);
                let spark = render_sparkline_live(slice, Some(peak), 0.0);
                Line::from(Span::styled(
                    format!("{spark:<max_cells$}"),
                    Style::default().fg(*col),
                ))
            } else if !*is_latency
                && ((idx == 1 && st.down_latency_val != "--")
                    || (idx == 2 && st.up_latency_val != "--"))
            {
                let lat = if idx == 1 {
                    &st.down_latency_val
                } else {
                    &st.up_latency_val
                };
                let idle_ms = st.ping_val.parse::<f64>().ok();
                let loaded_ms = lat.parse::<f64>().ok();
                let is_bloat = match (idle_ms, loaded_ms) {
                    (Some(i), Some(l)) => l > i + 50.0,
                    _ => false,
                };
                let lat_col = if is_bloat { colors.warn } else { colors.muted };
                Line::from(vec![
                    Span::styled("load ping ", Style::default().fg(colors.muted)),
                    Span::styled(format!("{lat} ms"), Style::default().fg(lat_col)),
                ])
            } else if has_hist && !is_placeholder && *avg > 0.0 {
                if let Ok(cur) = val.parse::<f64>() {
                    if *is_latency {
                        Line::from(Span::styled(
                            format!("avg {avg:.1} ms"),
                            Style::default().fg(colors.muted),
                        ))
                    } else {
                        let diff_pct = ((cur - *avg) / *avg) * 100.0;
                        let delta_col = if diff_pct >= 0.0 {
                            colors.down
                        } else {
                            colors.muted
                        };
                        Line::from(Span::styled(
                            format!("{diff_pct:+.0}% vs avg"),
                            Style::default().fg(delta_col),
                        ))
                    }
                } else {
                    Line::from("")
                }
            } else {
                Line::from("")
            };

            f.render_widget(
                Paragraph::new(vec![val_line, sub_line])
                    .alignment(Alignment::Center)
                    .block(block),
                cols[idx * 2],
            );
        }
    }

    fn render_progress(
        &self,
        f: &mut Frame,
        area: Rect,
        st: &crate::engine::RunnerState,
        colors: &TuiColors,
    ) {
        let thick_rows = if area.height >= 3 { 2 } else { 1 };
        let bar_col = match st.phase {
            TestPhase::Ping => colors.warn,
            TestPhase::Download => colors.down,
            TestPhase::Upload => colors.up,
            TestPhase::Done => colors.down,
            TestPhase::Error => colors.warn,
            TestPhase::Idle => colors.muted,
        };
        if st.phase == TestPhase::Idle && st.progress <= 0.0 {
            let rule = to_ascii(&"─".repeat(area.width as usize));
            f.render_widget(
                Paragraph::new(Span::styled(rule, Style::default().fg(colors.muted))),
                Rect::new(area.x, area.y + thick_rows - 1, area.width, 1),
            );
        } else {
            let bar_w = area.width.saturating_sub(6) as usize;
            let bar_str = render_thick_bar(bar_w, st.progress);
            let pct = format!(" {:>3}%", (st.progress * 100.0) as i32);
            for r in 0..thick_rows {
                let mut spans = vec![Span::styled(bar_str.clone(), Style::default().fg(bar_col))];
                if r + 1 == thick_rows {
                    spans.push(Span::styled(
                        pct.clone(),
                        Style::default().fg(bar_col).add_modifier(Modifier::BOLD),
                    ));
                }
                f.render_widget(
                    Paragraph::new(Line::from(spans)),
                    Rect::new(area.x, area.y + r, area.width, 1),
                );
            }
        }

        let detecting_meta =
            !self.testing && st.phase == TestPhase::Idle && st.isp == "Detecting ISP...";
        let is_animating = self.testing || detecting_meta;
        let elapsed_str = if self.testing {
            self.test_started_at
                .map(|t| format!("{:.1}s", t.elapsed().as_secs_f64()))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let status_y = area.y + thick_rows;
        let status_line = if is_animating {
            let is_cancelling = st.status.starts_with("Cancelling");
            let (status_col, raw_status) = if detecting_meta {
                (colors.accent, "Detecting network profile...")
            } else if is_cancelling {
                (colors.warn, st.status.as_str())
            } else {
                (bar_col, st.status.as_str())
            };
            let dot = if self.testing { "◉" } else { "●" };
            let mut spans = vec![Span::styled(
                to_ascii(&format!("{dot} ")),
                Style::default()
                    .fg(status_col)
                    .add_modifier(Modifier::BOLD),
            )];
            if let Some(base) = raw_status.strip_suffix("...") {
                spans.push(Span::styled(base, Style::default().fg(colors.white)));
                let active_dot = ellipsis_active_dot(self.tick);
                let bright = Style::default()
                    .fg(status_col)
                    .add_modifier(Modifier::BOLD);
                let dim = Style::default()
                    .fg(colors.muted)
                    .add_modifier(Modifier::DIM);
                for i in 0..3 {
                    spans.push(Span::styled(".", if i == active_dot { bright } else { dim }));
                }
            } else {
                spans.push(Span::styled(raw_status, Style::default().fg(colors.white)));
            }
            Line::from(spans)
        } else {
            Line::from(vec![
                Span::styled(
                    to_ascii("● "),
                    Style::default().fg(bar_col).add_modifier(Modifier::BOLD),
                ),
                Span::styled(&st.status, Style::default().fg(colors.white)),
            ])
        };
        f.render_widget(
            Paragraph::new(status_line),
            Rect::new(area.x, status_y, area.width, 1),
        );
        if !elapsed_str.is_empty() && area.width as usize > elapsed_str.len() + 2 {
            let ew = elapsed_str.len() as u16;
            f.render_widget(
                Paragraph::new(Span::styled(elapsed_str, Style::default().fg(colors.muted))),
                Rect::new(area.x + area.width.saturating_sub(ew), status_y, ew, 1),
            );
        }
    }

    fn render_history(
        &mut self,
        f: &mut Frame,
        area: Rect,
        colors: &TuiColors,
        border_type: BorderType,
    ) {
        let avg_d = if self.rows.is_empty() {
            0.0
        } else {
            self.rows.iter().map(|r| r.download_mbps).sum::<f64>() / self.rows.len() as f64
        };
        let avg_u = if self.rows.is_empty() {
            0.0
        } else {
            self.rows.iter().map(|r| r.upload_mbps).sum::<f64>() / self.rows.len() as f64
        };
        let peak_d = self
            .rows
            .iter()
            .map(|r| r.download_mbps)
            .fold(0.0_f64, f64::max);

        let stats_title = {
            let avg_d_txt = match self.speed_unit {
                SpeedUnit::Mbps => format!("avg ↓{avg_d:.1}"),
                SpeedUnit::Auto => {
                    let (n, u) = format_speed_parts(avg_d, SpeedUnit::Auto, false);
                    format!("avg ↓{n} {u}")
                }
            };
            let avg_u_txt = match self.speed_unit {
                SpeedUnit::Mbps => format!("↑{avg_u:.1}"),
                SpeedUnit::Auto => {
                    let (n, u) = format_speed_parts(avg_u, SpeedUnit::Auto, false);
                    format!("↑{n} {u}")
                }
            };
            let peak_txt = {
                let (n, u) = format_speed_parts(peak_d, self.speed_unit, false);
                format!("peak ↓{n} {u} ")
            };
            Line::from(vec![
                Span::styled(
                    format!(" {} runs", self.rows.len()),
                    Style::default()
                        .fg(colors.white)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(to_ascii(" • "), Style::default().fg(colors.muted)),
                Span::styled(to_ascii(&avg_d_txt), Style::default().fg(colors.down)),
                Span::styled(" ", Style::default()),
                Span::styled(to_ascii(&avg_u_txt), Style::default().fg(colors.up)),
                Span::styled(to_ascii(" • "), Style::default().fg(colors.muted)),
                Span::styled(to_ascii(&peak_txt), Style::default().fg(colors.down)),
            ])
            .alignment(Alignment::Right)
        };

        let visible = self.visible_row_indices();
        let arrow = if self.hist_desc {
            if use_unicode() { "▼" } else { "v" }
        } else if use_unicode() {
            "▲"
        } else {
            "^"
        };
        let q_trim = self.hist_filter.trim().to_lowercase();
        let unknown_scoped_field = parse_scoped_filter(&q_trim)
            .map(|(f, _)| !is_known_filter_field(f))
            .unwrap_or(false);
        let tab_hint = if self.hist_filtering && q_trim.starts_with('@') && parse_scoped_filter(&q_trim).is_none() {
            let matches = matching_filter_fields(&q_trim[1..]);
            if matches.is_empty() {
                Some("unknown".to_string())
            } else {
                let preview: Vec<&str> = matches.iter().copied().take(3).collect();
                let more = if matches.len() > 3 { "…" } else { "" };
                Some(format!("Tab→ {}{more}", preview.join(" ")))
            }
        } else {
            None
        };
        let title_sep = if use_unicode() { " · " } else { " | " };
        let mut title_spans = vec![
            Span::styled(
                " HISTORY ",
                Style::default()
                    .fg(colors.white)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(title_sep, Style::default().fg(colors.muted)),
            Span::styled(
                to_ascii(&format!("[o] {} {arrow}", self.hist_sort.label())),
                Style::default()
                    .fg(colors.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(title_sep, Style::default().fg(colors.muted)),
        ];
        if self.hist_filtering {
            let filter_col = if unknown_scoped_field
                || (tab_hint.as_deref() == Some("unknown"))
                || (!q_trim.is_empty() && visible.is_empty())
            {
                colors.warn
            } else {
                colors.white
            };
            title_spans.push(Span::styled(
                to_ascii(&format!("[Filter: {}_]", self.hist_filter)),
                Style::default().fg(filter_col).add_modifier(Modifier::BOLD),
            ));
            if let Some(hint) = &tab_hint {
                title_spans.push(Span::styled(
                    to_ascii(&format!(" {hint}")),
                    Style::default().fg(if hint == "unknown" {
                        colors.warn
                    } else {
                        colors.muted
                    }),
                ));
            } else if unknown_scoped_field {
                title_spans.push(Span::styled(
                    " (unknown field)",
                    Style::default().fg(colors.warn),
                ));
            }
            title_spans.push(Span::raw(" "));
        } else if !self.hist_filter.is_empty() {
            let filter_col = if unknown_scoped_field || visible.is_empty() {
                colors.warn
            } else {
                colors.accent
            };
            title_spans.push(Span::styled(
                to_ascii(&format!(
                    "[Filter: {} · {}/{}] ",
                    self.hist_filter,
                    visible.len(),
                    self.rows.len()
                )),
                Style::default().fg(filter_col).add_modifier(Modifier::BOLD),
            ));
        } else {
            let hint = if area.width >= 94 {
                "[/] Filter · [E] Export "
            } else {
                "[/] · [E] "
            };
            title_spans.push(Span::styled(
                to_ascii(hint),
                Style::default().fg(colors.muted),
            ));
        }

        let border_col = if self.hist_filtering {
            if unknown_scoped_field
                || tab_hint.as_deref() == Some("unknown")
                || (!q_trim.is_empty() && visible.is_empty())
            {
                colors.warn
            } else {
                colors.accent
            }
        } else if !self.hist_filter.is_empty() && (unknown_scoped_field || visible.is_empty()) {
            colors.warn
        } else {
            colors.muted
        };

        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(border_type)
            .padding(Padding::horizontal(1))
            .border_style(Style::default().fg(border_col))
            .title(Line::from(title_spans))
            .title_top(stats_title);

        let est_list_h = area.height.saturating_sub(4) as usize;
        if visible.len() > est_list_h && est_list_h > 0 {
            let start = (self.scroll_offset + 1).min(visible.len());
            let end = (self.scroll_offset + est_list_h).min(visible.len());
            block = block.title_bottom(
                Line::from(Span::styled(
                    to_ascii(&format!(" {start}–{end} / {} ", visible.len())),
                    Style::default().fg(colors.muted),
                ))
                .alignment(Alignment::Right),
            );
        }

        let inner = block.inner(area);
        f.render_widget(block, area);

        if inner.height < 2 {
            return;
        }

        let trunc_cell = |s: &str, max_w: usize, uni: bool| -> String {
            let count = s.chars().count();
            if count <= max_w {
                s.to_string()
            } else if max_w <= 1 {
                s.chars().take(max_w).collect()
            } else {
                let ell = if uni { "…" } else { "." };
                let cut: String = s.chars().take(max_w - 1).collect();
                format!("{cut}{ell}")
            }
        };

        let avail_w = inner.width as usize;
        let compact = avail_w < 126;
        let show_bloat = !compact || avail_w >= 91;
        let show_hint = !compact || avail_w >= 102;
        let show_mb = !compact || avail_w >= 113;
        let show_p95 = !compact && avail_w >= 137;
        let show_server = !compact && avail_w >= 155;
        let show_edge = !compact && avail_w >= 163;
        let show_iface = !compact && avail_w >= 179;
        let show_isp = !compact && avail_w >= 200;

        let mut server_w: usize = if show_server { 16 } else { 0 };
        let mut iface_w: usize = if show_iface { 14 } else { 0 };
        let mut isp_w: usize = if show_isp { 19 } else { 0 };
        let edge_w: usize = if show_edge { 6 } else { 0 };

        let gap_count = if compact {
            7 + usize::from(show_bloat) + usize::from(show_hint) + usize::from(show_mb)
        } else {
            11 + usize::from(show_p95)
                + usize::from(show_server)
                + usize::from(show_edge)
                + usize::from(show_iface)
                + usize::from(show_isp)
        };
        let mut base_w = if compact {
            // prefix(2) + #(3) + Date(11) + Ping(8) + Jitter(8) + Down(10) + Up(10) + Loss(6) + Score(6)
            let mut w = 64 + gap_count * 2;
            if show_mb {
                w += 9;
            }
            if show_bloat {
                w += 11;
            }
            if show_hint {
                w += 9;
            }
            w
        } else {
            // prefix(2)+#(3)+Date(16)+Ping(8)+Jitter(8)+Down(13)+Up(13)+MB(9)+Bloat(11)+Loss(6)+Hint(9)+Score(6) = 104
            let mut w = 104 + 11 * 2; // base wide columns + 11 gaps
            if show_p95 {
                w += 9 + 2;
            }
            if show_server {
                w += server_w + 2;
            }
            if show_edge {
                w += edge_w + 2;
            }
            if show_iface {
                w += iface_w + 2;
            }
            if show_isp {
                w += isp_w + 2;
            }
            w
        };

        let mut extra = avail_w.saturating_sub(base_w);
        if show_server && extra > 0 {
            let add = extra.min(12);
            server_w += add;
            base_w += add;
            extra -= add;
        }
        if show_iface && extra > 0 {
            let add = extra.min(6);
            iface_w += add;
            base_w += add;
            extra -= add;
        }
        if show_isp && extra > 0 {
            isp_w += extra;
            base_w += extra;
            extra = 0;
        }

        // Distribute modest extra breathing room across gaps and pin Score flush right.
        let gap_bonus = if !show_isp && gap_count > 0 {
            (extra / gap_count).min(2)
        } else {
            0
        };
        let gap_w = 2 + gap_bonus;
        let used_with_gaps = base_w + gap_bonus * gap_count;
        let score_pad = avail_w.saturating_sub(used_with_gaps);
        let gap_str = " ".repeat(gap_w);
        let score_gap_str = " ".repeat(gap_w + score_pad);

        let peak_id = self
            .rows
            .iter()
            .max_by(|a, b| a.download_mbps.total_cmp(&b.download_mbps))
            .map(|r| r.id);

        let hdr_base_style = Style::default()
            .fg(colors.muted)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
        let hdr_sort_style = Style::default()
            .fg(colors.accent)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
        let col_style = |sort: HistorySort| -> Style {
            if self.hist_sort == sort {
                hdr_sort_style
            } else {
                hdr_base_style
            }
        };

        let mut hdr_spans: Vec<Span<'static>> = vec![
            Span::styled("  ", hdr_base_style),
            Span::styled(format!("{:>3}", "#"), col_style(HistorySort::Id)),
            Span::styled(gap_str.clone(), hdr_base_style),
        ];
        if compact {
            hdr_spans.push(Span::styled(format!("{:<11}", "Date"), hdr_base_style));
            hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
            hdr_spans.push(Span::styled(format!("{:>8}", "Ping"), col_style(HistorySort::Ping)));
            hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
            hdr_spans.push(Span::styled(
                format!("{:>8}", "Jitter"),
                col_style(HistorySort::Jitter),
            ));
            hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
            hdr_spans.push(Span::styled(
                to_ascii(&format!("{:>10}", "↓ Down")),
                col_style(HistorySort::Down),
            ));
            hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
            hdr_spans.push(Span::styled(
                to_ascii(&format!("{:>10}", "↑ Up")),
                col_style(HistorySort::Up),
            ));
            if show_mb {
                hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
                hdr_spans.push(Span::styled(
                    to_ascii(&format!("{:>9}", "↓/↑ MB")),
                    hdr_base_style,
                ));
            }
            if show_bloat {
                hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
                hdr_spans.push(Span::styled(
                    to_ascii(&format!("{:>11}", "↓/↑ Bloat")),
                    hdr_base_style,
                ));
            }
            hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
            hdr_spans.push(Span::styled(
                format!("{:>6}", "Loss"),
                col_style(HistorySort::Loss),
            ));
            if show_hint {
                hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
                hdr_spans.push(Span::styled(format!("{:<9}", "Hint"), hdr_base_style));
            }
            hdr_spans.push(Span::styled(score_gap_str.clone(), hdr_base_style));
            hdr_spans.push(Span::styled(
                format!("{:^6}", "Score"),
                col_style(HistorySort::Score),
            ));
        } else {
            hdr_spans.push(Span::styled(format!("{:<16}", "Date & Time"), hdr_base_style));
            hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
            hdr_spans.push(Span::styled(format!("{:>8}", "Ping"), col_style(HistorySort::Ping)));
            hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
            hdr_spans.push(Span::styled(
                format!("{:>8}", "Jitter"),
                col_style(HistorySort::Jitter),
            ));
            hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
            hdr_spans.push(Span::styled(
                to_ascii(&format!("{:>13}", "↓ Down")),
                col_style(HistorySort::Down),
            ));
            hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
            hdr_spans.push(Span::styled(
                to_ascii(&format!("{:>13}", "↑ Up")),
                col_style(HistorySort::Up),
            ));
            hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
            hdr_spans.push(Span::styled(
                to_ascii(&format!("{:>9}", "↓/↑ MB")),
                hdr_base_style,
            ));
            hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
            hdr_spans.push(Span::styled(
                to_ascii(&format!("{:>11}", "↓/↑ Bloat")),
                hdr_base_style,
            ));
            hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
            hdr_spans.push(Span::styled(
                format!("{:>6}", "Loss"),
                col_style(HistorySort::Loss),
            ));
            hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
            hdr_spans.push(Span::styled(format!("{:<9}", "Hint"), hdr_base_style));
            if show_p95 {
                hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
                hdr_spans.push(Span::styled(
                    to_ascii(&format!("{:>9}", "↓/↑ p95")),
                    hdr_base_style,
                ));
            }
            if show_server {
                hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
                hdr_spans.push(Span::styled(
                    format!("{:<width$}", "Server", width = server_w),
                    hdr_base_style,
                ));
            }
            if show_edge {
                hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
                hdr_spans.push(Span::styled(
                    format!("{:<width$}", "Edge", width = edge_w),
                    hdr_base_style,
                ));
            }
            if show_iface {
                hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
                hdr_spans.push(Span::styled(
                    format!("{:<width$}", "Interface", width = iface_w),
                    hdr_base_style,
                ));
            }
            if show_isp {
                hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
                hdr_spans.push(Span::styled(
                    format!("{:<width$}", "ISP & Location", width = isp_w),
                    hdr_base_style,
                ));
            }
            hdr_spans.push(Span::styled(score_gap_str.clone(), hdr_base_style));
            hdr_spans.push(Span::styled(
                format!("{:^6}", "Score"),
                col_style(HistorySort::Score),
            ));
        }

        let hdr_len: usize = hdr_spans.iter().map(|s| s.content.chars().count()).sum();
        if avail_w > hdr_len {
            hdr_spans.push(Span::styled(" ".repeat(avail_w - hdr_len), hdr_base_style));
        }

        f.render_widget(
            Paragraph::new(Line::from(hdr_spans)),
            Rect::new(inner.x, inner.y, inner.width, 1),
        );

        let show_preview = inner.height >= 5;
        let list_h = inner
            .height
            .saturating_sub(if show_preview { 2 } else { 1 }) as usize;
        let has_live_row = self.live_row.is_some() && list_h > 0;
        let saved_list_h = list_h.saturating_sub(usize::from(has_live_row));
        if self.selected_idx < self.scroll_offset {
            self.scroll_offset = self.selected_idx;
        } else if saved_list_h > 0 && self.selected_idx >= self.scroll_offset + saved_list_h {
            self.scroll_offset = self.selected_idx + 1 - saved_list_h;
        }

        if let Some(ref lr) = self.live_row {
            if list_h > 0 {
                let uni = use_unicode();
                let st_snap = self.runner.snapshot();
                let is_failed = lr.failed.is_some();
                let rose = ratatui::style::Color::Indexed(174);
                let pill_bg = ratatui::style::Color::Indexed(235);
                let row_rect = Rect::new(inner.x, inner.y + 1, inner.width, 1);

                let (prefix, prefix_col) = if is_failed {
                    (if uni { "✖ " } else { "x " }.to_string(), rose)
                } else {
                    let col = if lr.is_bloat {
                        colors.warn
                    } else {
                        match st_snap.phase {
                            TestPhase::Download => colors.down,
                            TestPhase::Upload => colors.up,
                            _ => colors.accent,
                        }
                    };
                    (format!("{} ", spinner_frame(self.tick)), col)
                };

                let base_fg = if is_failed { rose } else { colors.muted };
                let fmt_live_num = |raw: &str, unit: &str, width: usize, active_fg: ratatui::style::Color| -> (String, Style) {
                    if raw == "--" || raw.is_empty() {
                        let placeholder = if is_failed { "—" } else { "…" };
                        (format!("{placeholder:>width$}"), Style::default().fg(base_fg))
                    } else {
                        let txt = format!("{raw}{unit}");
                        let fg = if is_failed { rose } else { active_fg };
                        (format!("{txt:>width$}"), Style::default().fg(fg))
                    }
                };
                let disp_dt = if let Some((d, t)) = lr.started_at.split_once(' ') {
                    let short_d = if compact && d.len() >= 10 { &d[5..] } else { d };
                    format!("{short_d} {t}")
                } else if compact {
                    format!("{:<11}", lr.started_at)
                } else {
                    format!("{:<16}", lr.started_at)
                };
                let id_txt = if uni { "···" } else { "..." };
                let (ping_s, ping_st) = fmt_live_num(&st_snap.ping_val, " ms", 8, colors.warn);
                let (jit_s, jit_st) = fmt_live_num(&st_snap.jitter_val, " ms", 8, colors.accent);
                let fmt_live_speed = |raw: &str, width: usize, active_fg: ratatui::style::Color| -> (String, Style) {
                    if raw == "--" || raw.is_empty() {
                        let placeholder = if is_failed { "—" } else { "…" };
                        (format!("{placeholder:>width$}"), Style::default().fg(base_fg))
                    } else if let Ok(mbps) = raw.parse::<f64>() {
                        let txt = format_speed_cell(mbps, self.speed_unit, compact, width);
                        let fg = if is_failed { rose } else { active_fg };
                        (txt, Style::default().fg(fg))
                    } else {
                        let unit = if compact { " M" } else { " Mbps" };
                        let txt = format!("{raw}{unit}");
                        let fg = if is_failed { rose } else { active_fg };
                        (format!("{txt:>width$}"), Style::default().fg(fg))
                    }
                };
                let (down_s, down_st) = if compact {
                    fmt_live_speed(&st_snap.down_val, 10, colors.down)
                } else {
                    fmt_live_speed(&st_snap.down_val, 13, colors.down)
                };
                let (up_s, up_st) = if compact {
                    fmt_live_speed(&st_snap.up_val, 10, colors.up)
                } else {
                    fmt_live_speed(&st_snap.up_val, 13, colors.up)
                };
                let (loss_s, loss_st) = fmt_live_num(&st_snap.loss_val, "%", 6, colors.warn);
                let badge = if is_failed {
                    let st = if self.no_color {
                        Style::default().add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                            .fg(rose)
                            .bg(pill_bg)
                            .add_modifier(Modifier::BOLD)
                    };
                    (" FAIL ".to_string(), st)
                } else {
                    let txt = if uni { "  …   " } else { " ...  " };
                    (txt.to_string(), Style::default().fg(colors.muted))
                };

                let mut live_cols: Vec<(String, Style)> = vec![
                    (prefix, Style::default().fg(prefix_col)),
                    (format!("{id_txt:>3}{gap_str}"), Style::default().fg(base_fg)),
                    (format!("{disp_dt}{gap_str}"), Style::default().fg(base_fg)),
                    (format!("{ping_s}{gap_str}"), ping_st),
                    (format!("{jit_s}{gap_str}"), jit_st),
                    (format!("{down_s}{gap_str}"), down_st),
                    (format!("{up_s}{gap_str}"), up_st),
                ];
                if compact {
                    if show_mb {
                        let ph = if is_failed { "—" } else { "…" };
                        live_cols.push((format!("{ph:>9}{gap_str}"), Style::default().fg(base_fg)));
                    }
                    if show_bloat {
                        let ph = if is_failed { "—" } else { "…" };
                        live_cols.push((format!("{ph:>11}{gap_str}"), Style::default().fg(base_fg)));
                    }
                    live_cols.push((loss_s, loss_st));
                    if show_hint {
                        let h = if is_failed {
                            "Failed"
                        } else if lr.is_bloat {
                            "Bloat…"
                        } else {
                            "Testing…"
                        };
                        live_cols.push((format!("{gap_str}{h:<9}"), Style::default().fg(if is_failed { rose } else { prefix_col })));
                    }
                } else {
                    let ph = if is_failed { "—" } else { "…" };
                    live_cols.push((format!("{ph:>9}{gap_str}"), Style::default().fg(base_fg)));
                    live_cols.push((format!("{ph:>11}{gap_str}"), Style::default().fg(base_fg)));
                    live_cols.push((format!("{loss_s}{gap_str}"), loss_st));
                    let h = if is_failed {
                        "Failed"
                    } else if lr.is_bloat {
                        "Bloat…"
                    } else {
                        "Testing…"
                    };
                    live_cols.push((
                        format!("{h:<9}"),
                        Style::default().fg(if is_failed { rose } else { prefix_col }),
                    ));
                    if show_p95 {
                        live_cols.push((format!("{gap_str}{ph:>9}"), Style::default().fg(base_fg)));
                    }
                    if show_server {
                        live_cols.push((
                            format!("{gap_str}{:<width$}", ph, width = server_w),
                            Style::default().fg(base_fg),
                        ));
                    }
                    if show_edge {
                        live_cols.push((
                            format!("{gap_str}{:<width$}", ph, width = edge_w),
                            Style::default().fg(base_fg),
                        ));
                    }
                    if show_iface {
                        live_cols.push((
                            format!("{gap_str}{:<width$}", ph, width = iface_w),
                            Style::default().fg(base_fg),
                        ));
                    }
                    if show_isp {
                        live_cols.push((
                            format!("{gap_str}{:<width$}", ph, width = isp_w),
                            Style::default().fg(base_fg),
                        ));
                    }
                }
                live_cols.push((score_gap_str.clone(), Style::default().fg(base_fg)));
                live_cols.push(badge);

                let spans: Vec<Span<'static>> = live_cols
                    .into_iter()
                    .map(|(s, st)| Span::styled(to_ascii(&s), st))
                    .collect();
                f.render_widget(Paragraph::new(Line::from(spans)), row_rect);
            }
        }

        for (vis_idx, &real_idx) in visible
            .iter()
            .skip(self.scroll_offset)
            .take(saved_list_h)
            .enumerate()
        {
            let row = &self.rows[real_idx];
            let actual_idx = self.scroll_offset + vis_idx;
            let selected = actual_idx == self.selected_idx;
            let is_peak = peak_id == Some(row.id) && self.rows.len() > 1;
            let row_rect = Rect::new(
                inner.x,
                inner.y + 1 + usize::from(has_live_row) as u16 + vis_idx as u16,
                inner.width,
                1,
            );
            let (prefix, prefix_col) = if selected {
                (to_ascii("▸ "), colors.accent)
            } else if is_peak {
                (
                    if use_unicode() { "★ " } else { "* " }.to_string(),
                    colors.warn,
                )
            } else if is_bloat_run(row) {
                (
                    if use_unicode() { "◆ " } else { "B " }.to_string(),
                    colors.warn,
                )
            } else {
                ("  ".to_string(), colors.muted)
            };

            let style_cell = |fg: ratatui::style::Color, bold: bool| -> Style {
                let mut s = if selected {
                    let eff_fg = if self.no_color { colors.select_fg } else { fg };
                    Style::default().fg(eff_fg).bg(colors.select_bg)
                } else {
                    Style::default().fg(fg)
                };
                if bold {
                    s = s.add_modifier(Modifier::BOLD);
                }
                s
            };

            let fmt_speed = |mbps: f64| -> String {
                let width = if compact { 10 } else { 13 };
                format_speed_cell(mbps, self.speed_unit, compact, width)
            };

            let score_obj = compute_blip_score(
                row.ping_ms,
                row.down_latency_ms,
                row.up_latency_ms,
                row.down_lat_p95_ms,
                row.up_lat_p95_ms,
            );
            let score_opt = row
                .bufferbloat_grade
                .clone()
                .or_else(|| score_obj.as_ref().map(|b| b.grade.to_string()));
            let uni = use_unicode();
            let (score_inner, score_fg, score_bg) = match score_opt.as_deref() {
                Some("A+") => (
                    if uni { "★ A+" } else { "* A+" },
                    colors.down,
                    ratatui::style::Color::Indexed(235),
                ),
                Some("A") => (
                    if uni { "● A " } else { "o A " },
                    colors.down,
                    ratatui::style::Color::Indexed(235),
                ),
                Some("B") => (
                    if uni { "◐ B " } else { "~ B " },
                    colors.accent,
                    ratatui::style::Color::Indexed(235),
                ),
                Some("C") => (
                    if uni { "▲ C " } else { "! C " },
                    colors.warn,
                    ratatui::style::Color::Indexed(235),
                ),
                Some("D") => (
                    if uni { "▲ D " } else { "! D " },
                    colors.warn,
                    ratatui::style::Color::Indexed(235),
                ),
                Some("F") => (
                    if uni { "✖ F " } else { "x F " },
                    ratatui::style::Color::Indexed(174),
                    ratatui::style::Color::Indexed(235),
                ),
                _ => (" —  ", colors.muted, ratatui::style::Color::Reset),
            };
            let score_style = if self.no_color {
                style_cell(colors.select_fg, score_opt.is_some())
            } else if score_opt.is_some() {
                Style::default()
                    .fg(score_fg)
                    .bg(score_bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                style_cell(colors.muted, false)
            };
            let score_spans: Vec<(String, Style)> = vec![(format!(" {score_inner} "), score_style)];

            let loss_str = row
                .packet_loss_pct
                .map(|l| format!("{l:>5.1}%"))
                .unwrap_or_else(|| format!("{:>6}", "—"));
            let loss_col = if row.packet_loss_pct.unwrap_or(0.0) > 0.0 {
                colors.warn
            } else {
                colors.muted
            };

            let mut cols_data: Vec<(String, Style)> = vec![
                (prefix, style_cell(prefix_col, selected)),
                (format!("{:>3}{gap_str}", row.id), style_cell(colors.muted, false)),
            ];

            let disp_dt = if let Some((d, t)) = row.tested_at.split_once(' ') {
                let short_d = if compact && d.len() >= 10 {
                    &d[5..]
                } else {
                    d
                };
                format!("{short_d} {t}{gap_str}")
            } else if compact {
                format!("{:<11}{gap_str}", row.tested_at)
            } else {
                format!("{:<16}{gap_str}", row.tested_at)
            };
            cols_data.push((disp_dt, style_cell(colors.muted, false)));

            cols_data.push((
                format!("{:>5.1} ms{gap_str}", row.ping_ms),
                style_cell(colors.warn, false),
            ));

            let jit_str = row
                .jitter_ms
                .map(|j| format!("{j:>5.1} ms{gap_str}"))
                .unwrap_or_else(|| format!("{:>8}{gap_str}", "—"));
            cols_data.push((jit_str, style_cell(colors.accent, false)));
            cols_data.push((
                format!("{}{gap_str}", fmt_speed(row.download_mbps)),
                style_cell(colors.down, true),
            ));
            cols_data.push((
                format!("{}{gap_str}", fmt_speed(row.upload_mbps)),
                style_cell(colors.up, true),
            ));

            if compact {
                if show_mb {
                    cols_data.push((
                        format!("{}{gap_str}", format_mb_pair_cell(row.down_mb, row.up_mb)),
                        style_cell(colors.muted, false),
                    ));
                }
                if show_bloat {
                    let bloat_pair = match (
                        score_obj.as_ref().and_then(|b| b.down_bloat_ms),
                        score_obj.as_ref().and_then(|b| b.up_bloat_ms),
                    ) {
                        (Some(d), Some(u)) => {
                            format!("{:>5}/{:<5}", format!("+{d:.0}"), format!("+{u:.0}"))
                        }
                        (Some(d), None) => format!("{:>5}/{:<5}", format!("+{d:.0}"), "—"),
                        (None, Some(u)) => format!("{:>5}/{:<5}", "—", format!("+{u:.0}")),
                        (None, None) => format!("{:>11}", "—"),
                    };
                    cols_data.push((format!("{bloat_pair}{gap_str}"), style_cell(colors.muted, false)));
                }
                cols_data.push((loss_str, style_cell(loss_col, false)));
                if show_hint {
                    let (hint_txt, hint_col) = match row.diagnosis.as_deref() {
                        Some(d) if d.contains("Clean") => ("Clean", colors.down),
                        Some(d) if d.contains("local") => ("Local", colors.warn),
                        Some(d) if d.contains("upstream") => ("Upstream", colors.warn),
                        Some(d) if d.contains("Mixed") => ("Mixed", colors.warn),
                        _ => ("—", colors.muted),
                    };
                    cols_data.push((
                        format!("{gap_str}{hint_txt:<9}"),
                        style_cell(hint_col, false),
                    ));
                }
                cols_data.push((score_gap_str.clone(), style_cell(colors.muted, false)));
                cols_data.extend(score_spans);
            } else {
                cols_data.push((
                    format!("{}{gap_str}", format_mb_pair_cell(row.down_mb, row.up_mb)),
                    style_cell(colors.muted, false),
                ));
                let bloat_pair = match (
                    score_obj.as_ref().and_then(|b| b.down_bloat_ms),
                    score_obj.as_ref().and_then(|b| b.up_bloat_ms),
                ) {
                    (Some(d), Some(u)) => format!("{:>5}/{:<5}", format!("+{d:.0}"), format!("+{u:.0}")),
                    (Some(d), None) => format!("{:>5}/{:<5}", format!("+{d:.0}"), "—"),
                    (None, Some(u)) => format!("{:>5}/{:<5}", "—", format!("+{u:.0}")),
                    (None, None) => format!("{:>11}", "—"),
                };
                cols_data.push((format!("{bloat_pair}{gap_str}"), style_cell(colors.muted, false)));
                cols_data.push((format!("{loss_str}{gap_str}"), style_cell(loss_col, false)));

                let (hint_txt, hint_col) = match row.diagnosis.as_deref() {
                    Some(d) if d.contains("Clean") => ("Clean", colors.down),
                    Some(d) if d.contains("local") => ("Local", colors.warn),
                    Some(d) if d.contains("upstream") => ("Upstream", colors.warn),
                    Some(d) if d.contains("Mixed") => ("Mixed", colors.warn),
                    _ => ("—", colors.muted),
                };
                cols_data.push((format!("{hint_txt:<9}"), style_cell(hint_col, false)));

                if show_p95 {
                    let p95_pair = match (row.down_lat_p95_ms, row.up_lat_p95_ms) {
                        (Some(d), Some(u)) => format!("{:>4.0}/{:<4.0}", d, u),
                        (Some(d), None) => format!("{:>4.0}/{:<4}", d, "—"),
                        (None, Some(u)) => format!("{:>4}/{:<4.0}", "—", u),
                        (None, None) => format!("{:>9}", "—"),
                    };
                    cols_data.push((format!("{gap_str}{p95_pair}"), style_cell(colors.muted, false)));
                }
                if show_server {
                    let srv_txt = if self.privacy {
                        trunc_cell(MASK_VISUAL, server_w, uni)
                    } else {
                        let (srv_name, _) = self.server_display_parts(&row.server);
                        trunc_cell(&srv_name, server_w, uni)
                    };
                    let srv_col = if self.privacy {
                        colors.warn
                    } else if row.server == "cloudflare" {
                        colors.muted
                    } else {
                        colors.accent
                    };
                    cols_data.push((
                        format!("{gap_str}{srv_txt:<width$}", width = server_w),
                        style_cell(srv_col, false),
                    ));
                }
                if show_edge {
                    let edge_txt = if self.privacy {
                        MASK_VISUAL_SHORT.to_string()
                    } else {
                        let e = format_edge_node(&row.edge, false);
                        let code = e.split_whitespace().next().unwrap_or("—");
                        trunc_cell(code, edge_w, uni)
                    };
                    let edge_col = if self.privacy {
                        colors.warn
                    } else {
                        colors.accent
                    };
                    cols_data.push((
                        format!("{gap_str}{edge_txt:<width$}", width = edge_w),
                        style_cell(edge_col, false),
                    ));
                }
                if show_iface {
                    let (ci, _cv) = split_legacy_iface_vpn(&row.iface, &row.vpn);
                    let iface_txt = if self.privacy {
                        trunc_cell(&to_ascii(&mask_iface(&ci)), iface_w, uni)
                    } else {
                        trunc_cell(&to_ascii(&ci), iface_w, uni)
                    };
                    cols_data.push((
                        format!("{gap_str}{iface_txt:<width$}", width = iface_w),
                        style_cell(colors.accent, false),
                    ));
                }
                if show_isp {
                    let isp_txt = if self.privacy {
                        trunc_cell(MASK_VISUAL, isp_w, uni)
                    } else {
                        let combined = if row.location.is_empty() {
                            row.isp.clone()
                        } else if row.isp.is_empty() {
                            row.location.clone()
                        } else {
                            format!("{} · {}", row.isp, row.location)
                        };
                        trunc_cell(&to_ascii(&combined), isp_w, uni)
                    };
                    let isp_col = if self.privacy {
                        colors.warn
                    } else {
                        colors.white
                    };
                    cols_data.push((
                        format!("{gap_str}{isp_txt:<width$}", width = isp_w),
                        style_cell(isp_col, false),
                    ));
                }
                cols_data.push((score_gap_str.clone(), style_cell(colors.muted, false)));
                cols_data.extend(score_spans);
            }

            let used_w: usize = cols_data.iter().map(|(s, _)| s.chars().count()).sum();
            let mut spans: Vec<Span<'static>> = cols_data
                .into_iter()
                .map(|(s, st)| Span::styled(s, st))
                .collect();
            if selected && (inner.width as usize) > used_w {
                spans.push(Span::styled(
                    " ".repeat((inner.width as usize) - used_w),
                    Style::default().bg(colors.select_bg),
                ));
            }
            f.render_widget(Paragraph::new(Line::from(spans)), row_rect);
        }

        if visible.is_empty() && !has_live_row && list_h > 0 {
            let empty_y = inner.y + 1 + (list_h as u16 / 2);
            let empty_msg = if self.rows.is_empty() {
                "No speed tests recorded yet — press [R] to start"
            } else {
                "No runs match filter — press [F] to edit or [Esc] to clear"
            };
            f.render_widget(
                Paragraph::new(Span::styled(empty_msg, Style::default().fg(colors.muted)))
                    .alignment(Alignment::Center),
                Rect::new(inner.x, empty_y, inner.width, 1),
            );
        }

        // Bottom preview bar inside history box
        if show_preview {
            if let Some(sel) = visible
                .get(self.selected_idx)
                .and_then(|&i| self.rows.get(i))
            {
            let (ci, cv) = split_legacy_iface_vpn(&sel.iface, &sel.vpn);
            let sep = Span::styled(to_ascii(" • "), Style::default().fg(colors.muted));
            let mut preview_spans = vec![Span::styled(
                "Selected: ",
                Style::default().fg(colors.muted),
            )];
            if self.privacy {
                preview_spans.push(Span::styled(
                    MASK_VISUAL,
                    Style::default().fg(colors.warn),
                ));
                preview_spans.push(sep.clone());
                preview_spans.push(Span::styled(
                    MASK_VISUAL_EDGE,
                    Style::default().fg(colors.warn),
                ));
                preview_spans.push(sep.clone());
                preview_spans.push(Span::styled(
                    to_ascii(&mask_iface(&ci)),
                    Style::default().fg(colors.accent),
                ));
                if !cv.is_empty() {
                    preview_spans.push(sep);
                    preview_spans.push(Span::styled("VPN: ", Style::default().fg(colors.muted)));
                    preview_spans.push(Span::styled(
                        to_ascii(MASK_VISUAL_SHORT),
                        Style::default().fg(colors.warn),
                    ));
                }
            } else {
                preview_spans.push(Span::styled(
                    sel.isp.clone(),
                    Style::default().fg(colors.white),
                ));
                preview_spans.push(sep.clone());
                preview_spans.push(Span::styled(
                    to_ascii(&format_edge_node(&sel.edge, false)),
                    Style::default().fg(colors.accent),
                ));
                preview_spans.push(sep.clone());
                preview_spans.push(Span::styled(
                    to_ascii(&ci),
                    Style::default().fg(colors.accent),
                ));
                if !cv.is_empty() {
                    preview_spans.push(sep);
                    preview_spans.push(Span::styled("VPN: ", Style::default().fg(colors.muted)));
                    preview_spans.push(Span::styled(cv, Style::default().fg(colors.accent)));
                }
            }
            f.render_widget(
                Paragraph::new(Line::from(preview_spans)),
                Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
            );
            }
        }
    }

    fn render_footer(&self, f: &mut Frame, area: Rect, colors: &TuiColors) {
        let preset = SIZE_PRESETS[self.size_idx];
        let inner_w = area.width;
        let mut keys: Vec<(&str, String, ratatui::style::Color)> = Vec::new();
        if self.testing {
            keys.push(("[Esc]", "Cancel".to_string(), colors.warn));
        } else {
            keys.push(("[R]", "Run".to_string(), colors.accent));
            keys.push((
                "[B]",
                if use_unicode() { "◆ Bloat" } else { "Bloat" }.to_string(),
                colors.warn,
            ));
            keys.push((
                "[S]",
                if inner_w < 116 {
                    preset.short_label.to_string()
                } else {
                    format!("Mode: {}", preset.short_label)
                },
                colors.down,
            ));
        }
        if inner_w < 116 {
            keys.extend([
                ("[Enter]", "Info".to_string(), colors.accent),
                (
                    "[P]",
                    if self.privacy { "Priv:ON" } else { "Privacy" }.to_string(),
                    if self.privacy {
                        colors.warn
                    } else {
                        colors.accent
                    },
                ),
                ("[D]", "Del".to_string(), colors.accent),
            ]);
        } else {
            keys.extend([
                ("[Enter]", "Details".to_string(), colors.accent),
                ("[↑/↓]", "Browse".to_string(), colors.accent),
                (
                    "[P]",
                    if self.privacy {
                        "Privacy: ON"
                    } else {
                        "Privacy"
                    }
                    .to_string(),
                    if self.privacy {
                        colors.warn
                    } else {
                        colors.accent
                    },
                ),
                ("[D]", "Delete".to_string(), colors.accent),
            ]);
        }
        if inner_w >= 94 {
            keys.push((
                "[T]",
                if self.trends_mode == TrendsMode::Latency {
                    "Ping"
                } else {
                    "Trend"
                }
                .to_string(),
                if self.trends_mode == TrendsMode::Latency {
                    colors.warn
                } else {
                    colors.accent
                },
            ));
            keys.push(("[C]", "Theme".to_string(), colors.accent));
            if !self.testing {
                keys.push(("[G]", "Server".to_string(), colors.accent));
            }
            keys.push(("[?]", "Help".to_string(), colors.accent));
        }
        keys.push(("[Q]", "Quit".to_string(), colors.accent));

        let mut spans = Vec::new();
        for (cap, desc, col) in keys {
            let key_label = cap.trim_start_matches('[').trim_end_matches(']');
            let key_fg = if self.no_color { colors.select_fg } else { col };
            spans.push(Span::styled(
                to_ascii(&format!(" {key_label} ")),
                Style::default()
                    .fg(key_fg)
                    .bg(colors.select_bg)
                    .add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::raw(" "));
            let desc_style = if cap == "[P]" && self.privacy {
                Style::default()
                    .fg(colors.warn)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(colors.muted)
            };
            spans.push(Span::styled(desc, desc_style));
            spans.push(Span::raw("  "));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), area);
    }

    fn render_delete_confirm_modal(
        &self,
        f: &mut Frame,
        area: Rect,
        colors: &TuiColors,
        border_type: BorderType,
    ) {
        let Some(target_id) = self.pending_delete_id else {
            return;
        };
        let row = self.rows.iter().find(|r| r.id == target_id);
        let w = 62u16.min(area.width.saturating_sub(4));
        let h = 10u16.min(area.height.saturating_sub(2));
        let rect = Rect::new(
            area.width.saturating_sub(w) / 2,
            area.height.saturating_sub(h) / 2,
            w,
            h,
        );
        f.render_widget(Clear, rect);

        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(border_type)
            .border_style(Style::default().fg(colors.warn))
            .title(Span::styled(
                format!(" DELETE RUN #{target_id} "),
                Style::default()
                    .fg(colors.warn)
                    .add_modifier(Modifier::BOLD),
            ))
            .padding(Padding::horizontal(2));
        let inner = block.inner(rect);
        f.render_widget(block, rect);

        let mut lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                "Delete this run from history?",
                Style::default()
                    .fg(colors.white)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                "This cannot be undone.",
                Style::default().fg(colors.muted),
            )),
            Line::from(""),
        ];

        if let Some(r) = row {
            let sep = to_ascii("  •  ");
            lines.push(Line::from(vec![
                Span::styled(&r.tested_at, Style::default().fg(colors.white)),
                Span::styled(sep.clone(), Style::default().fg(colors.muted)),
                Span::styled(
                    format!("{:.1} ms", r.ping_ms),
                    Style::default().fg(colors.warn),
                ),
                Span::styled(sep.clone(), Style::default().fg(colors.muted)),
                Span::styled(
                    to_ascii(&format!("↓ {:.1}", r.download_mbps)),
                    Style::default().fg(colors.down),
                ),
                Span::styled(sep.clone(), Style::default().fg(colors.muted)),
                Span::styled(
                    to_ascii(&format!("↑ {:.1}", r.upload_mbps)),
                    Style::default().fg(colors.up),
                ),
            ]));
            let edge_disp = if self.privacy {
                to_ascii(MASK_VISUAL_EDGE)
            } else {
                to_ascii(&format_edge_node(&r.edge, false))
            };
            let srv_label = if r.server.trim().is_empty() {
                "cloudflare"
            } else {
                r.server.as_str()
            };
            lines.push(Line::from(vec![
                Span::styled(srv_label, Style::default().fg(colors.accent)),
                Span::styled(sep, Style::default().fg(colors.muted)),
                Span::styled(edge_disp, Style::default().fg(colors.muted)),
            ]));
        }

        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::styled(
                "[Y / Enter]",
                Style::default()
                    .fg(colors.warn)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Delete    ", Style::default().fg(colors.white)),
            Span::styled(
                "[N / Esc]",
                Style::default()
                    .fg(colors.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Cancel", Style::default().fg(colors.muted)),
        ]));

        f.render_widget(Paragraph::new(lines), inner);
    }

    fn render_detail_modal(
        &self,
        f: &mut Frame,
        area: Rect,
        colors: &TuiColors,
        border_type: BorderType,
    ) {
        let vis = self.visible_row_indices();
        let Some(&real_idx) = vis.get(self.selected_idx) else {
            return;
        };
        let row = &self.rows[real_idx];
        let two_col = area.width >= 88;
        let w = if two_col {
            84u16.min(area.width.saturating_sub(4))
        } else {
            70u16.min(area.width.saturating_sub(4))
        };
        let h = if two_col {
            21u16.min(area.height.saturating_sub(2))
        } else {
            22u16.min(area.height.saturating_sub(2))
        };
        let rect = Rect::new(
            area.width.saturating_sub(w) / 2,
            area.height.saturating_sub(h) / 2,
            w,
            h,
        );
        f.render_widget(Clear, rect);

        let blip_score = compute_blip_score(
            row.ping_ms,
            row.down_latency_ms,
            row.up_latency_ms,
            row.down_lat_p95_ms,
            row.up_lat_p95_ms,
        );
        let suitability = compute_suitability(
            row.download_mbps,
            row.upload_mbps,
            row.ping_ms,
            blip_score.as_ref().and_then(|b| b.down_bloat_ms),
            blip_score.as_ref().and_then(|b| b.up_bloat_ms),
            blip_score.as_ref().and_then(|b| b.p95_basis_ms),
            row.jitter_ms,
            row.packet_loss_pct,
        );
        let score_title = match &blip_score {
            Some(bs) if bs.tail_spike => {
                if two_col || !is_bloat_run(row) {
                    to_ascii(&format!(
                        " blip Score: {} (+{:.1} ms · ▲p95) ",
                        bs.grade, bs.basis_ms
                    ))
                } else {
                    to_ascii(&format!(" {} (+{:.0}ms · ▲p95) ", bs.grade, bs.basis_ms))
                }
            }
            Some(bs) => format!(" blip Score: {} (+{:.1} ms) ", bs.grade, bs.basis_ms),
            None => String::new(),
        };
        let score_color = match blip_score.as_ref().map(|b| b.grade) {
            Some("A+" | "A") => colors.down,
            Some("B") => colors.accent,
            _ => colors.warn,
        };

        let mode_tag = if is_bloat_run(row) {
            if use_unicode() {
                " · ◆ Bloat Test"
            } else {
                " | B Bloat Test"
            }
        } else {
            ""
        };
        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(border_type)
            .border_style(Style::default().fg(colors.accent))
            .title(Span::styled(
                format!(
                    " RUN #{} DETAILS{mode_tag} ({}/{}) ",
                    row.id,
                    self.selected_idx + 1,
                    self.rows.len()
                ),
                Style::default()
                    .fg(colors.accent)
                    .add_modifier(Modifier::BOLD),
            ));
        if !score_title.is_empty() {
            block = block.title(
                Line::from(Span::styled(
                    score_title,
                    Style::default()
                        .fg(score_color)
                        .add_modifier(Modifier::BOLD),
                ))
                .right_aligned(),
            );
        }
        let inner = block.inner(rect);
        f.render_widget(block, rect);

        let (ci, cv) = split_legacy_iface_vpn(&row.iface, &row.vpn);
        let disp_isp = if self.privacy {
            MASK_VISUAL
        } else {
            &row.isp
        };
        let disp_loc = if self.privacy {
            MASK_VISUAL
        } else {
            &row.location
        };
        let disp_ip = if self.privacy {
            MASK_VISUAL_IP
        } else if row.ip.is_empty() {
            "Unavailable"
        } else {
            &row.ip
        };
        let disp_iface = if self.privacy { mask_iface(&ci) } else { ci };
        let disp_vpn = if cv.is_empty() {
            String::new()
        } else if self.privacy {
            to_ascii(MASK_VISUAL_SHORT)
        } else {
            cv
        };
        let disp_edge = format_edge_node(&row.edge, self.privacy);
        let srv_disp = if self.privacy {
            MASK_VISUAL.to_string()
        } else {
            self.server_display_parts(&row.server).0
        };

        let kv = |label: &'static str, val: String, col: ratatui::style::Color| -> Line<'static> {
            Line::from(vec![
                Span::styled(format!("{label:<10} "), Style::default().fg(colors.muted)),
                Span::styled(val, Style::default().fg(col)),
            ])
        };

        let lat_detail = match (row.ping_min_ms, row.ping_max_ms) {
            (Some(min), Some(max)) => format!("{:.1} ms ({min:.1}–{max:.1})", row.ping_ms),
            _ => format!("{:.1} ms", row.ping_ms),
        };
        let jit_detail = {
            let idle_str = row
                .jitter_ms
                .map(|j| format!("{j:.1} ms"))
                .unwrap_or_else(|| "—".to_string());
            let loaded_jit = match (row.down_lat_jitter_ms, row.up_lat_jitter_ms) {
                (Some(dj), Some(uj)) => Some(format!("(↓{dj:.1} ↑{uj:.1})")),
                (Some(dj), None) => Some(format!("(↓{dj:.1})")),
                (None, Some(uj)) => Some(format!("(↑{uj:.1})")),
                (None, None) => None,
            };
            match loaded_jit {
                Some(lj) => to_ascii(&format!("{idle_str} {lj}")),
                None => idle_str,
            }
        };
        let loss_detail = match (row.packet_loss_pct, row.loss_source.as_deref()) {
            (Some(l), Some(s)) => format!("{l:.1}% ({})", s.to_uppercase()),
            (Some(l), None) => format!("{l:.1}%"),
            _ => "—".to_string(),
        };
        let fmt_opt = |v: Option<f64>| {
            v.map(|x| {
                if x >= 100.0 {
                    format!("{x:>6.0}")
                } else {
                    format!("{x:>6.1}")
                }
            })
            .unwrap_or_else(|| format!("{:>6}", "—"))
        };
        let fmt_row = |arrow: &str,
                       med: Option<f64>,
                       mean: Option<f64>,
                       p95: Option<f64>,
                       max: Option<f64>,
                       bloat: Option<f64>| {
            let bloat_str = bloat
                .map(|b| format!("+{b:.0}"))
                .unwrap_or_else(|| "—".to_string());
            to_ascii(&format!(
                "{arrow}{}{}{}{}{bloat_str:>7}",
                fmt_opt(med),
                fmt_opt(mean),
                fmt_opt(p95),
                fmt_opt(max),
            ))
        };
        let down_row_str = fmt_row(
            "↓",
            row.down_latency_ms,
            row.down_lat_mean_ms,
            row.down_lat_p95_ms,
            row.down_lat_max_ms,
            blip_score.as_ref().and_then(|b| b.down_bloat_ms),
        );
        let up_row_str = fmt_row(
            "↑",
            row.up_latency_ms,
            row.up_lat_mean_ms,
            row.up_lat_p95_ms,
            row.up_lat_max_ms,
            blip_score.as_ref().and_then(|b| b.up_bloat_ms),
        );
        let uni = use_unicode();
        let rating_line = |a: &crate::bufferbloat::AppRating| -> Line<'static> {
            let col = match a.rating {
                Rating::Good => colors.down,
                Rating::Fair => colors.warn,
                Rating::Poor => colors.warn,
            };
            let suffix = match &a.reason {
                Some(r) => format!(" ({r})"),
                None => String::new(),
            };
            Line::from(vec![
                Span::styled(format!("{} ", a.rating.dot(uni)), Style::default().fg(col)),
                Span::styled(format!("{:<8}", a.label), Style::default().fg(colors.white)),
                Span::styled(
                    format!("{}{suffix}", a.rating.label()),
                    Style::default().fg(col),
                ),
            ])
        };

        let footer_area = Rect::new(
            inner.x + 1,
            inner.y + inner.height.saturating_sub(1),
            inner.width.saturating_sub(2),
            1,
        );
        let sep_area = Rect::new(
            inner.x,
            inner.y + inner.height.saturating_sub(2),
            inner.width,
            1,
        );
        let hint_text: Option<(String, ratatui::style::Color)> =
            if let Some(ref diag) = row.diagnosis {
                let uni = use_unicode();
                let (icon, col) = if diag.contains("Clean") {
                    (if uni { "● " } else { "* " }, colors.down)
                } else if diag.contains("local")
                    || diag.contains("upstream")
                    || diag.contains("Mixed")
                {
                    (if uni { "▲ " } else { "! " }, colors.warn)
                } else {
                    ("", colors.muted)
                };
                Some((format!("{icon}{diag}"), col))
            } else {
                blip_score.as_ref().map(|bs| {
                    if bs.tail_spike {
                        let p95_txt = bs
                            .p95_basis_ms
                            .map(|v| format!(" (+{v:.0} ms)"))
                            .unwrap_or_default();
                        let icon = if uni { "▲ " } else { "! " };
                        (
                            format!(
                                "{icon}p95 spikes{p95_txt} under load — run [B] to check router vs. ISP"
                            ),
                            colors.warn,
                        )
                    } else {
                        match bs.grade {
                            "A+" | "A" | "B" => (
                                "Smooth under load — no action needed".to_string(),
                                colors.down,
                            ),
                            _ => (
                                "Added lag under load — run [B] to check router/Wi-Fi vs. ISP"
                                    .to_string(),
                                colors.muted,
                            ),
                        }
                    }
                })
            };
        let has_hint = hint_text.is_some() && inner.height >= 6;
        let content_h = inner.height.saturating_sub(if has_hint { 5 } else { 3 });
        let content_y = inner.y + 1;

        if two_col && inner.width >= 76 {
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(52), Constraint::Percentage(48)])
                .split(Rect::new(
                    inner.x + 2,
                    content_y,
                    inner.width.saturating_sub(4),
                    content_h,
                ));
            let (down_n, down_u) = format_speed_parts(row.download_mbps, self.speed_unit, false);
            let (up_n, up_u) = format_speed_parts(row.upload_mbps, self.speed_unit, false);
            let left_lines = vec![
                kv("Tested At", row.tested_at.clone(), colors.white),
                Line::from(vec![
                    Span::styled("Download   ", Style::default().fg(colors.muted)),
                    Span::styled(
                        format!("{down_n} {down_u} ({:.1} MB)", row.down_mb),
                        Style::default()
                            .fg(colors.down)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("Upload     ", Style::default().fg(colors.muted)),
                    Span::styled(
                        format!("{up_n} {up_u} ({:.1} MB)", row.up_mb),
                        Style::default().fg(colors.up).add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(""),
                kv("ISP", disp_isp.to_string(), colors.white),
                kv("Location", disp_loc.to_string(), colors.white),
                kv("Server", srv_disp, colors.accent),
                kv("Edge Node", disp_edge, colors.accent),
                kv("Interface", disp_iface, colors.accent),
                kv("VPN", disp_vpn, colors.accent),
                kv("Public IP", disp_ip.to_string(), colors.white),
            ];
            let right_lines = vec![
                Line::from(vec![
                    Span::styled("Idle Ping  ", Style::default().fg(colors.muted)),
                    Span::styled(
                        lat_detail,
                        Style::default()
                            .fg(colors.warn)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]),
                kv("Jitter", jit_detail, colors.accent),
                kv("Loss", loss_detail, if row.packet_loss_pct.unwrap_or(0.0) > 0.0 { colors.warn } else { colors.white }),
                Line::from(""),
                Line::from(Span::styled(
                    format!(
                        " {:>6}{:>6}{:>6}{:>6}{:>7}",
                        "Med", "Mean", "p95", "Max", "+Bloat"
                    ),
                    Style::default()
                        .fg(colors.muted)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(Span::styled(down_row_str, Style::default().fg(colors.down))),
                Line::from(Span::styled(up_row_str, Style::default().fg(colors.up))),
                Line::from(""),
                Line::from(Span::styled(
                    "App Readiness",
                    Style::default()
                        .fg(colors.muted)
                        .add_modifier(Modifier::BOLD),
                )),
                rating_line(&suitability.web_streaming),
                rating_line(&suitability.calls),
                rating_line(&suitability.gaming),
                rating_line(&suitability.remote_shell),
            ];
            f.render_widget(Paragraph::new(left_lines), cols[0]);
            f.render_widget(Paragraph::new(right_lines), cols[1]);
        } else {
            let loaded_compact = format!(
                "{}  {}",
                to_ascii(&format!(
                    "↓ {}",
                    row.down_latency_ms
                        .map(|v| format!("{v:.1}ms"))
                        .unwrap_or_else(|| "—".to_string())
                )),
                to_ascii(&format!(
                    "↑ {}",
                    row.up_latency_ms
                        .map(|v| format!("{v:.1}ms"))
                        .unwrap_or_else(|| "—".to_string())
                ))
            );
            let lines = vec![
                kv("Tested At", row.tested_at.clone(), colors.white),
                kv("Idle Ping", lat_detail, colors.warn),
                kv("Jitter", jit_detail, colors.accent),
                kv("Loss", loss_detail, colors.white),
                kv("Loaded", loaded_compact, colors.accent),
                kv(
                    "Download",
                    format!("{:.2} Mbps ({:.1} MB)", row.download_mbps, row.down_mb),
                    colors.down,
                ),
                kv(
                    "Upload",
                    format!("{:.2} Mbps ({:.1} MB)", row.upload_mbps, row.up_mb),
                    colors.up,
                ),
                kv("ISP", disp_isp.to_string(), colors.white),
                kv("Location", disp_loc.to_string(), colors.white),
                kv("Server", srv_disp, colors.accent),
                kv("Edge Node", disp_edge, colors.accent),
                kv("Interface", disp_iface, colors.accent),
                kv("VPN", disp_vpn, colors.accent),
                kv("Public IP", disp_ip.to_string(), colors.white),
            ];
            f.render_widget(
                Paragraph::new(lines),
                Rect::new(
                    inner.x + 2,
                    content_y,
                    inner.width.saturating_sub(4),
                    content_h,
                ),
            );
        }

        if let Some((hbody, hcol)) = hint_text {
            if inner.height >= 6 {
                let hint_sep_area = Rect::new(
                    inner.x,
                    inner.y + inner.height.saturating_sub(4),
                    inner.width,
                    1,
                );
                let hint_area = Rect::new(
                    inner.x + 2,
                    inner.y + inner.height.saturating_sub(3),
                    inner.width.saturating_sub(4),
                    1,
                );
                f.render_widget(
                    Paragraph::new(to_ascii(&"─".repeat(inner.width as usize)))
                        .style(Style::default().fg(colors.muted)),
                    hint_sep_area,
                );
                f.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        to_ascii(&hbody),
                        Style::default().fg(hcol),
                    )))
                    .centered(),
                    hint_area,
                );
            }
        }

        if inner.height >= 4 {
            f.render_widget(
                Paragraph::new(to_ascii(&"─".repeat(inner.width as usize)))
                    .style(Style::default().fg(colors.muted)),
                sep_area,
            );
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    to_ascii("←/→ Prev/Next   E Export   ? Explain   P Privacy   Esc/Enter Close"),
                    Style::default().fg(colors.muted),
                )))
                .centered(),
                footer_area,
            );
        }
    }

    fn render_explain_modal(
        &self,
        f: &mut Frame,
        area: Rect,
        colors: &TuiColors,
        border_type: BorderType,
    ) {
        let w = (area.width.saturating_sub(4)).clamp(74, 96);
        let h = (area.height.saturating_sub(2)).clamp(20, 24);
        let rect = Rect::new(
            area.width.saturating_sub(w) / 2,
            area.height.saturating_sub(h) / 2,
            w,
            h,
        );
        f.render_widget(Clear, rect);

        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(border_type)
            .padding(Padding::horizontal(1))
            .border_style(Style::default().fg(colors.accent))
            .title(Span::styled(
                " HELP & GUIDE ",
                Style::default()
                    .fg(colors.accent)
                    .add_modifier(Modifier::BOLD),
            ));

        let inner = block.inner(rect);
        f.render_widget(block, rect);
        if inner.height < 6 {
            return;
        }

        render_tab_bar(
            f,
            Rect::new(inner.x, inner.y, inner.width, 2),
            &["Keys", "Metrics", "Tips & CLI"],
            self.help_tab as usize,
            Vec::new(),
            colors,
        );

        let uni = use_unicode();
        let key_st = Style::default()
            .fg(colors.accent)
            .add_modifier(Modifier::BOLD);
        let desc_st = Style::default().fg(colors.white);
        let muted_st = Style::default().fg(colors.muted);
        let head_st = Style::default()
            .fg(colors.white)
            .add_modifier(Modifier::BOLD);

        let content_lines: Vec<Line<'static>> = match self.help_tab {
            0 => {
                let pair = |lk: &str, ld: &str, rk: &str, rd: &str| -> Line<'static> {
                    Line::from(vec![
                        Span::styled(format!("  {lk:<6}"), key_st),
                        Span::styled(format!("{ld:<27}"), desc_st),
                        Span::raw("    "),
                        Span::styled(format!("{rk:<12}"), key_st),
                        Span::styled(rd.to_string(), desc_st),
                    ])
                };
                vec![
                    Line::from(vec![
                        Span::styled("  TESTS & VIEW", head_st),
                        Span::raw("                         "),
                        Span::styled("HISTORY & ACTIONS", head_st),
                    ]),
                    pair("R", "Run speed test", "↑ / ↓", "Select run"),
                    pair("B", "Bufferbloat soak test", "Enter", "Open run details"),
                    pair("S", "Cycle duration (4/8/12s)", "o / O", "Sort / reverse column"),
                    pair("G", "Choose test server", "f / / / ^F", "Filter history"),
                    pair("T", "Trends (Speed / Latency)", "E", "Export preview modal"),
                    pair("C", "Cycle color theme", "D", "Delete run (confirm)"),
                    pair("N", "Glyphs (Uni/Nerd/ASCII)", "?", "Open / close this help"),
                    pair("W", "Weight (Crisp/Soft/Light)", "Q", "Quit blip"),
                    pair("M", "Units (Mbps / Auto)", "", ""),
                    pair("P", "Toggle Privacy Mode", "", ""),
                    pair("U", "Check for updates", "", ""),
                    pair("Esc", "Cancel running test", "", ""),
                    Line::from(""),
                    Line::from(Span::styled("  FILTER SYNTAX", head_st)),
                    Line::from(vec![
                        Span::styled("  text       ", key_st),
                        Span::styled("Instant search across id, date, ISP, loc, server, edge, score", muted_st),
                    ]),
                    Line::from(vec![
                        Span::styled("  #168       ", key_st),
                        Span::styled("Jump/filter by run ID (exact floated first, then contains)", muted_st),
                    ]),
                    Line::from(vec![
                        Span::styled("  @col:val   ", key_st),
                        Span::styled("Scoped filter (Tab autocompletes; separators : = ; space)", muted_st),
                    ]),
                    Line::from(vec![
                        Span::styled("  fields     ", Style::default().fg(colors.warn)),
                        Span::styled("id date ping jitter down up mb bloat p95 loss score hint", muted_st),
                    ]),
                    Line::from(vec![
                        Span::raw("             "),
                        Span::styled("isp loc server edge iface vpn", muted_st),
                    ]),
                ]
            }
            1 => {
                let pill = |txt: &str, fg: ratatui::style::Color, bg: ratatui::style::Color| -> Span<'static> {
                    if self.no_color {
                        Span::styled(txt.to_string(), Style::default().add_modifier(Modifier::BOLD))
                    } else {
                        Span::styled(
                            txt.to_string(),
                            Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD),
                        )
                    }
                };
                let term = |name: &'static str, desc: &'static str| -> Line<'static> {
                    Line::from(vec![
                        Span::styled(format!("  {name:<16}"), head_st),
                        Span::styled(to_ascii(desc), muted_st),
                    ])
                };
                vec![
                    Line::from(Span::styled(
                        "  BLIP SCORE  (Added latency under load · A+ best, F worst)",
                        head_st,
                    )),
                    Line::from(vec![
                        Span::raw("  "),
                        pill(if uni { " ★ A+ " } else { " * A+ " }, colors.down, ratatui::style::Color::Indexed(235)),
                        Span::styled(" <5ms  ", muted_st),
                        pill(if uni { " ● A  " } else { " o A  " }, colors.down, ratatui::style::Color::Indexed(235)),
                        Span::styled(" <30ms  ", muted_st),
                        pill(if uni { " ◐ B  " } else { " ~ B  " }, colors.accent, ratatui::style::Color::Indexed(235)),
                        Span::styled(" <60ms  ", muted_st),
                        pill(if uni { " ▲ C  " } else { " ! C  " }, colors.warn, ratatui::style::Color::Indexed(235)),
                        Span::styled(" <200ms  ", muted_st),
                        pill(if uni { " ▲ D  " } else { " ! D  " }, colors.warn, ratatui::style::Color::Indexed(235)),
                        Span::styled(" <400ms  ", muted_st),
                        pill(if uni { " ✖ F  " } else { " x F  " }, ratatui::style::Color::Indexed(174), ratatui::style::Color::Indexed(235)),
                        Span::styled(" >=400", muted_st),
                    ]),
                    Line::from(""),
                    term("Idle Ping", "Median RTT (ms) when quiet. Lower = snappier calls & gaming."),
                    term("Bufferbloat +Δ", "Loaded Latency minus Idle Ping; lag added when link is busy."),
                    term("Jitter", "Bounce between consecutive pings. High = choppy voice/video."),
                    term("Packet Loss", "% of probes lost (UDP STUN, ICMP/HTTP fallback). Causes freezes."),
                    term("p95 (95th %ile)", "Linear-interpolated loaded ping; catches tail spikes."),
                    term("Hint (Local?)", "LAN gateway probe separates router/Wi-Fi lag vs ISP queue."),
                    Line::from(""),
                    Line::from(Span::styled("  SUITABILITY THRESHOLDS", head_st)),
                    term("Web / 4K", ">=25 Mbps down, <=1% loss."),
                    term("Calls", ">=5/3 Mbps, idle <150, bloat <60, jit <25, loss <1%."),
                    term("Gaming", ">=5/1 Mbps, idle <50, bloat <30, p95 <60, jit <15, 0%."),
                    term("SSH / RDP", "Idle <100, bloat <30, p95 <60, jit <20, loss <0.5%."),
                ]
            }
            _ => {
                let row = |k: &'static str, v: &'static str| -> Line<'static> {
                    Line::from(vec![
                        Span::styled(format!("  {k:<18}"), key_st),
                        Span::styled(to_ascii(v), muted_st),
                    ])
                };
                vec![
                    Line::from(Span::styled("  POOR GRADE (C / D / F) — WHAT TO DO", head_st)),
                    Line::from(Span::styled(
                        "  1. Open Details [Enter] on a [B] bloat run and check Hint:",
                        muted_st,
                    )),
                    Line::from(Span::styled(
                        "     'Local' = your router/Wi-Fi is lagging  ·  'Upstream' = your modem/ISP.",
                        muted_st,
                    )),
                    Line::from(Span::styled(
                        "  2. Plug in an Ethernet cable and retest to rule out Wi-Fi lag.",
                        muted_st,
                    )),
                    Line::from(Span::styled(
                        "  3. Restart your router/modem, then enable SQM (CAKE / fq_codel) if available.",
                        muted_st,
                    )),
                    Line::from(""),
                    Line::from(Span::styled("  CLI EQUIVALENTS", head_st)),
                    row("blip --bufferbloat", "Full bloat soak + gateway diagnosis (add --plan DOWN/UP)"),
                    row("blip --fastest", "Probe up to 10 servers in parallel and pick lowest RTT"),
                    row("blip --history", "Print history table (--json, --privacy, --db <path>)"),
                    row("blip --doctor", "Check TLS, DNS, endpoints, SQLite, config & cache"),
                    row("blip --explain", "Print glossary & formulas in terminal"),
                    Line::from(""),
                    Line::from(Span::styled("  PRIVACY MODE ([P])", head_st)),
                    row("TUI / Details", "Visual mask using block glyphs (****** in ASCII mode)"),
                    row("JSON / --json", "null for redacted PII; keeps media type (e.g. Wi-Fi)"),
                    row("CSV / --csv", "Blank cells for redacted PII; keeps media type"),
                    row("Markdown / CLI", "`******` in Markdown, ****** in pretty CLI text"),
                    Line::from(""),
                    Line::from(vec![
                        Span::styled("  Docs: ", muted_st),
                        Span::styled("docs/methodology.md", Style::default().fg(colors.accent)),
                        Span::styled("   ·   by picogeeks", muted_st),
                    ]),
                ]
            }
        };

        let body_h = inner.height.saturating_sub(4) as usize;
        let total_lines = content_lines.len();
        let max_scroll = total_lines.saturating_sub(body_h);
        let scroll = self.help_scroll.min(max_scroll);
        let visible_lines: Vec<Line<'static>> = content_lines
            .into_iter()
            .skip(scroll)
            .take(body_h)
            .collect();

        f.render_widget(
            Paragraph::new(visible_lines),
            Rect::new(inner.x, inner.y + 2, inner.width, body_h as u16),
        );

        render_bottom_sep_with_scroll(
            f,
            inner.x,
            inner.y + inner.height - 2,
            inner.width,
            scroll,
            body_h,
            total_lines,
            colors,
        );
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                to_ascii("Tab / 1-3 Switch   ↑/↓ Scroll   Esc / Enter / ? Close"),
                Style::default().fg(colors.muted),
            )))
            .centered(),
            Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
        );
    }

    fn render_export_modal(
        &self,
        f: &mut Frame,
        area: Rect,
        colors: &TuiColors,
        border_type: BorderType,
    ) {
        if let Some(ref res) = self.export_result {
            let w = 72u16.min(area.width.saturating_sub(4));
            let h = 10u16.min(area.height.saturating_sub(2));
            let rect = Rect::new(
                area.width.saturating_sub(w) / 2,
                area.height.saturating_sub(h) / 2,
                w,
                h,
            );
            f.render_widget(Clear, rect);

            let (title, border_col, lines) = match res {
                ExportFeedback::Saved {
                    path,
                    count,
                    format,
                } => {
                    let mut body = vec![
                        Line::from(Span::styled(
                            to_ascii(&format!(
                                "✓ Saved {count} row(s) as {}",
                                format.label()
                            )),
                            Style::default()
                                .fg(colors.down)
                                .add_modifier(Modifier::BOLD),
                        )),
                        Line::from(""),
                        Line::from(Span::styled(
                            path.display().to_string(),
                            Style::default().fg(colors.white),
                        )),
                    ];
                    if let Some((ref msg, _)) = self.clipboard_msg {
                        let col = if msg.starts_with("Copied") {
                            colors.down
                        } else {
                            colors.warn
                        };
                        let label = if msg.starts_with("Copied") {
                            to_ascii("✓ Path copied to clipboard!")
                        } else {
                            msg.clone()
                        };
                        body.push(Line::from(Span::styled(
                            label,
                            Style::default().fg(col).add_modifier(Modifier::BOLD),
                        )));
                    } else {
                        body.push(Line::from(""));
                    }
                    body.push(Line::from(Span::styled(
                        to_ascii("[Y] Copy path   [O] Open folder   [Enter]/[Esc] Done"),
                        Style::default().fg(colors.muted),
                    )));
                    (" EXPORT SAVED ", colors.down, body)
                }
                ExportFeedback::Copied { count, format } => (
                    " EXPORT COPIED ",
                    colors.down,
                    vec![
                        Line::from(Span::styled(
                            to_ascii(&format!(
                                "✓ Copied {} ({count} row(s)) to clipboard",
                                format.label()
                            )),
                            Style::default()
                                .fg(colors.down)
                                .add_modifier(Modifier::BOLD),
                        )),
                        Line::from(""),
                        Line::from(Span::styled(
                            to_ascii("[Enter]/[Esc] Done"),
                            Style::default().fg(colors.muted),
                        )),
                    ],
                ),
                ExportFeedback::Error(msg) => (
                    " EXPORT FAILED ",
                    colors.warn,
                    vec![
                        Line::from(Span::styled(
                            to_ascii("✖ Export failed"),
                            Style::default()
                                .fg(colors.warn)
                                .add_modifier(Modifier::BOLD),
                        )),
                        Line::from(""),
                        Line::from(Span::styled(msg.clone(), Style::default().fg(colors.white))),
                        Line::from(""),
                        Line::from(Span::styled(
                            to_ascii("[B] Back to preview   [Enter]/[Esc] Close"),
                            Style::default().fg(colors.muted),
                        )),
                    ],
                ),
            };

            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(border_type)
                .padding(Padding::new(2, 2, 1, 1))
                .border_style(Style::default().fg(border_col))
                .title(Span::styled(
                    title,
                    Style::default()
                        .fg(border_col)
                        .add_modifier(Modifier::BOLD),
                ));

            f.render_widget(
                Paragraph::new(lines)
                    .wrap(ratatui::widgets::Wrap { trim: false })
                    .block(block),
                rect,
            );
            return;
        }

        let w = (area.width.saturating_sub(6)).clamp(60, 108);
        let h = (area.height.saturating_sub(4)).clamp(14, 28);
        let rect = Rect::new(
            area.width.saturating_sub(w) / 2,
            area.height.saturating_sub(h) / 2,
            w,
            h,
        );
        f.render_widget(Clear, rect);

        let rows = self.export_rows();
        let vis_count = self.visible_row_indices().len();
        let all_count = self.rows.len();
        let priv_txt = if self.privacy { "ON" } else { "OFF" };
        let title = format!(
            " EXPORT PREVIEW · {} · {} ({}) · Privacy: {priv_txt} ",
            self.export_format.label(),
            self.export_scope.label(),
            rows.len(),
        );

        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(border_type)
            .padding(Padding::horizontal(1))
            .border_style(Style::default().fg(colors.accent))
            .title(Span::styled(
                to_ascii(&title),
                Style::default()
                    .fg(colors.accent)
                    .add_modifier(Modifier::BOLD),
            ));

        let inner = block.inner(rect);
        f.render_widget(block, rect);
        if inner.height < 5 {
            return;
        }

        let style_opt = |active: bool| -> Style {
            if active {
                Style::default()
                    .fg(colors.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(colors.muted)
            }
        };
        let active_fmt_idx = match self.export_format {
            ExportFormat::Csv => 0,
            ExportFormat::Json => 1,
            ExportFormat::Markdown => 2,
        };
        let right_controls = vec![
            Span::styled(
                "1 Sel",
                style_opt(self.export_scope == ExportScope::Selected),
            ),
            Span::raw("  "),
            Span::styled(
                format!("2 Vis({vis_count})"),
                style_opt(self.export_scope == ExportScope::Visible),
            ),
            Span::raw("  "),
            Span::styled(
                format!("3 All({all_count})"),
                style_opt(self.export_scope == ExportScope::All),
            ),
            Span::styled(to_ascii("  │  "), Style::default().fg(colors.muted)),
            Span::styled(
                format!("Priv: {priv_txt}"),
                if self.privacy {
                    Style::default()
                        .fg(colors.warn)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(colors.muted)
                },
            ),
            Span::raw(" "),
        ];
        render_tab_bar(
            f,
            Rect::new(inner.x, inner.y, inner.width, 2),
            &["CSV", "JSON", "Markdown"],
            active_fmt_idx,
            right_controls,
            colors,
        );

        let preview_h = inner.height.saturating_sub(4) as usize;
        let full_content = render_export(&rows, self.export_format, self.privacy);
        let all_lines: Vec<&str> = full_content.lines().collect();
        let cap = 400usize;
        let mut display_lines: Vec<String> = all_lines
            .iter()
            .take(cap)
            .map(|l| (*l).to_string())
            .collect();
        if all_lines.len() > cap {
            display_lines.push(format!(
                "... (+{} more lines in full export)",
                all_lines.len() - cap
            ));
        }

        let total_preview_lines = display_lines.len();
        let max_scroll = total_preview_lines.saturating_sub(preview_h);
        let scroll = self.export_scroll.min(max_scroll);
        let slice_lines: Vec<Line<'static>> = display_lines
            .into_iter()
            .enumerate()
            .skip(scroll)
            .take(preview_h)
            .map(|(idx, l)| {
                if all_lines.len() > cap && idx == cap {
                    Line::from(Span::styled(l, Style::default().fg(colors.muted)))
                } else {
                    style_export_preview_line(&l, idx, self.export_format, colors)
                }
            })
            .collect();

        f.render_widget(
            Paragraph::new(slice_lines),
            Rect::new(inner.x, inner.y + 2, inner.width, preview_h as u16),
        );

        render_bottom_sep_with_scroll(
            f,
            inner.x,
            inner.y + inner.height - 2,
            inner.width,
            scroll,
            preview_h,
            total_preview_lines,
            colors,
        );
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                to_ascii("[S] Save   [Y] Copy   Tab Format   [P] Privacy   ↑/↓ Scroll   Esc Close"),
                Style::default().fg(colors.muted),
            )))
            .centered(),
            Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
        );
    }

    fn render_update_modal(
        &mut self,
        f: &mut Frame,
        area: Rect,
        colors: &TuiColors,
        border_type: BorderType,
    ) {
        let current_notes = current_version_changelog();
        let (is_update_avail, release_url, notes_heading, raw_notes) = match &self.update_info {
            Some(info) if info.update_available => {
                let tag = info.latest.as_deref().unwrap_or("latest");
                let (notes, url) = effective_release_notes_and_url(info);
                (true, url, format!("What's New in {tag}"), notes)
            }
            Some(info) => {
                let (notes, url) = effective_release_notes_and_url(info);
                (false, url, format!("Changelog (v{VERSION})"), notes)
            }
            None => (
                false,
                format!("{RELEASES_URL}/latest"),
                format!("Changelog (v{VERSION})"),
                current_notes,
            ),
        };

        let has_notes = raw_notes.as_ref().is_some_and(|s| !s.trim().is_empty());
        let w = 72u16.min(area.width.saturating_sub(4));
        let desired_h: u16 = if has_notes { 19 } else { 13 };
        let h = desired_h.min(area.height.saturating_sub(4));
        let rect = Rect::new((area.width - w) / 2, (area.height - h) / 2, w, h);
        f.render_widget(Clear, rect);

        let border_col = if is_update_avail {
            colors.warn
        } else {
            colors.accent
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(border_type)
            .padding(Padding::new(2, 2, 1, 1))
            .border_style(Style::default().fg(border_col))
            .title(Span::styled(
                if is_update_avail {
                    " BLIP UPDATE "
                } else {
                    " BLIP RELEASE & CHANGELOG "
                },
                Style::default()
                    .fg(border_col)
                    .add_modifier(Modifier::BOLD),
            ));
        let inner = block.inner(rect);
        f.render_widget(block, rect);
        if inner.height < 5 || inner.width < 20 {
            return;
        }

        let channel = detect_install_channel();
        let cmd = upgrade_command(&channel);

        let mut header_lines = Vec::new();
        if self.update_rx.is_some() {
            header_lines.push(Line::from(Span::styled(
                "Checking GitHub Releases for updates...",
                Style::default().fg(colors.muted),
            )));
        } else if let Some(ref info) = self.update_info {
            if info.update_available {
                header_lines.push(Line::from(Span::styled(
                    to_ascii(&format!(
                        "Update available: v{VERSION} → {}",
                        info.latest.as_deref().unwrap_or("")
                    )),
                    Style::default()
                        .fg(colors.warn)
                        .add_modifier(Modifier::BOLD),
                )));
            } else if let Some(ref latest) = info.latest {
                header_lines.push(Line::from(Span::styled(
                    format!("blip v{VERSION} is up to date (latest {latest})"),
                    Style::default()
                        .fg(colors.down)
                        .add_modifier(Modifier::BOLD),
                )));
            } else {
                header_lines.push(Line::from(Span::styled(
                    "Update check unavailable right now.",
                    Style::default().fg(colors.warn),
                )));
            }
        } else {
            header_lines.push(Line::from(Span::styled(
                "Update checks disabled (--no-update-check).",
                Style::default().fg(colors.muted),
            )));
        }

        header_lines.push(Line::from(vec![
            Span::styled("Channel  ", Style::default().fg(colors.muted)),
            Span::styled(channel_label(&channel), Style::default().fg(colors.white)),
        ]));
        if is_update_avail || !has_notes {
            header_lines.push(Line::from(vec![
                Span::styled("Upgrade  ", Style::default().fg(colors.muted)),
                Span::styled(cmd, Style::default().fg(colors.accent)),
            ]));
        }
        header_lines.push(Line::from(vec![
            Span::styled("Release  ", Style::default().fg(colors.muted)),
            Span::styled(release_url, Style::default().fg(colors.accent)),
        ]));

        let header_h = header_lines.len() as u16;
        f.render_widget(
            Paragraph::new(header_lines),
            Rect::new(inner.x, inner.y, inner.width, header_h.min(inner.height)),
        );

        let mut can_scroll = false;
        // Reserve bottom 2 rows: feedback line + footer keybinds
        let notes_y = inner.y + header_h + 1;
        let footer_y = inner.y + inner.height.saturating_sub(1);
        let msg_y = footer_y.saturating_sub(1);

        if let Some(ref notes) = raw_notes {
            if msg_y > notes_y + 1 {
                let wrap_w = (inner.width as usize).saturating_sub(2).max(16);
                let mut wrapped: Vec<(String, bool)> = Vec::new();
                for raw_line in notes.lines() {
                    let clean = to_ascii(raw_line.trim_end());
                    let is_hdr = clean.starts_with('#');
                    let display = if is_hdr {
                        clean.trim_start_matches('#').trim().to_string()
                    } else {
                        clean
                    };
                    if display.is_empty() {
                        if wrapped.last().is_some_and(|(s, _)| !s.is_empty()) {
                            wrapped.push((String::new(), false));
                        }
                        continue;
                    }
                    // Simple word-wrap to fit modal width cleanly
                    let mut cur = String::new();
                    for word in display.split_whitespace() {
                        if cur.is_empty() {
                            cur.push_str(word);
                        } else if cur.chars().count() + 1 + word.chars().count() <= wrap_w {
                            cur.push(' ');
                            cur.push_str(word);
                        } else {
                            wrapped.push((cur, is_hdr));
                            cur = format!("  {word}");
                        }
                    }
                    if !cur.is_empty() {
                        wrapped.push((cur, is_hdr));
                    }
                }

                let view_h = (msg_y - notes_y - 1) as usize;
                can_scroll = wrapped.len() > view_h;
                let max_scroll = wrapped.len().saturating_sub(view_h);
                if self.update_scroll > max_scroll {
                    self.update_scroll = max_scroll;
                }
                let scroll_tag = if can_scroll {
                    format!(
                        " ({}-{}/{})",
                        self.update_scroll + 1,
                        (self.update_scroll + view_h).min(wrapped.len()),
                        wrapped.len()
                    )
                } else {
                    String::new()
                };
                f.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(
                            notes_heading,
                            Style::default()
                                .fg(colors.white)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(scroll_tag, Style::default().fg(colors.muted)),
                    ])),
                    Rect::new(inner.x, notes_y, inner.width, 1),
                );
                let visible_lines: Vec<Line<'static>> = wrapped
                    .into_iter()
                    .skip(self.update_scroll)
                    .take(view_h)
                    .map(|(txt, is_hdr)| {
                        let st = if is_hdr {
                            Style::default()
                                .fg(colors.down)
                                .add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(colors.muted)
                        };
                        Line::from(Span::styled(txt, st))
                    })
                    .collect();
                f.render_widget(
                    Paragraph::new(visible_lines),
                    Rect::new(inner.x, notes_y + 1, inner.width, view_h as u16),
                );
            }
        }

        if let Some((ref msg, _)) = self.clipboard_msg {
            let col = if msg.starts_with("Could not") || msg.starts_with("Clipboard unavailable") {
                colors.warn
            } else {
                colors.down
            };
            f.render_widget(
                Paragraph::new(Span::styled(msg.as_str(), Style::default().fg(col))),
                Rect::new(inner.x, msg_y, inner.width, 1),
            );
        }

        let mut footer_parts = vec!["[C] Copy", "[O] Open release"];
        if is_update_avail {
            footer_parts.push("[R] Remind");
        }
        if can_scroll {
            footer_parts.push("↑/↓ Scroll");
        }
        footer_parts.push("[Esc] Close");
        f.render_widget(
            Paragraph::new(Span::styled(
                to_ascii(&footer_parts.join("  ")),
                Style::default().fg(colors.muted),
            )),
            Rect::new(inner.x, footer_y, inner.width, 1),
        );
    }

    fn render_servers_modal(
        &mut self,
        f: &mut Frame,
        area: Rect,
        colors: &TuiColors,
        border_type: BorderType,
    ) {
        let w = 74u16.min(area.width.saturating_sub(4));
        let h = 20u16.min(area.height.saturating_sub(4));
        let rect = Rect::new((area.width - w) / 2, (area.height - h) / 2, w, h);
        f.render_widget(Clear, rect);

        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(border_type)
            .padding(Padding::new(2, 2, 1, 1))
            .border_style(Style::default().fg(colors.accent))
            .title(Span::styled(
                " SELECT SERVER / COUNTRY ",
                Style::default()
                    .fg(colors.accent)
                    .add_modifier(Modifier::BOLD),
            ));
        let inner = block.inner(rect);
        f.render_widget(block, rect);

        if inner.height < 4 {
            return;
        }

        let filtered: Vec<ServerSpec> = filter_servers(&self.servers_catalog, &self.server_filter)
            .into_iter()
            .cloned()
            .collect();
        if self.server_selected_idx >= filtered.len() && !filtered.is_empty() {
            self.server_selected_idx = filtered.len() - 1;
        }

        let count_label = if self.servers_rx.is_some() {
            format!("   ({} available · refreshing...)", filtered.len())
        } else {
            format!("   ({} available)", filtered.len())
        };
        let filter_line = Line::from(vec![
            Span::styled("Filter: ", Style::default().fg(colors.muted)),
            Span::styled(
                format!("{}_", self.server_filter),
                Style::default()
                    .fg(colors.white)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(to_ascii(&count_label), Style::default().fg(colors.muted)),
        ]);
        f.render_widget(
            Paragraph::new(filter_line),
            Rect::new(inner.x, inner.y, inner.width, 1),
        );

        let selected_cross_up = filtered
            .get(self.server_selected_idx)
            .and_then(|s| s.cross_host_upload_host());
        let reserved_bottom: u16 = if selected_cross_up.is_some() && inner.height >= 6 {
            3
        } else {
            2
        };
        let list_h = inner.height.saturating_sub(reserved_bottom + 1) as usize;
        if self.server_selected_idx < self.server_scroll {
            self.server_scroll = self.server_selected_idx;
        } else if list_h > 0 && self.server_selected_idx >= self.server_scroll + list_h {
            self.server_scroll = self.server_selected_idx + 1 - list_h;
        }

        if filtered.is_empty() && list_h > 0 {
            f.render_widget(
                Paragraph::new(Span::styled(
                    "No servers match that filter",
                    Style::default().fg(colors.muted),
                )),
                Rect::new(inner.x, inner.y + 2, inner.width, 1),
            );
        } else {
            for (vis_idx, srv) in filtered
                .iter()
                .skip(self.server_scroll)
                .take(list_h)
                .enumerate()
            {
                let actual_idx = self.server_scroll + vis_idx;
                let selected = actual_idx == self.server_selected_idx;
                let active = srv.id == self.server.id;
                let prefix = if selected {
                    to_ascii("▸ ")
                } else if active {
                    to_ascii("● ")
                } else {
                    "  ".to_string()
                };

                let style_cell = |fg: ratatui::style::Color, bold: bool| -> Style {
                    let mut s = if selected {
                        let eff_fg = if self.no_color { colors.select_fg } else { fg };
                        Style::default().fg(eff_fg).bg(colors.select_bg)
                    } else {
                        Style::default().fg(fg)
                    };
                    if bold {
                        s = s.add_modifier(Modifier::BOLD);
                    }
                    s
                };

                let avail_w = (inner.width as usize).saturating_sub(20).max(12);
                let name_col = if srv.name.chars().count() > avail_w {
                    let ell = if use_unicode() { "…" } else { "." };
                    let cut: String = srv.name.chars().take(avail_w.saturating_sub(1)).collect();
                    format!("{cut}{ell}")
                } else {
                    srv.name.clone()
                };
                let spans_data = [
                    (
                        prefix,
                        style_cell(if active { colors.down } else { colors.accent }, selected),
                    ),
                    (
                        format!("{:<4}  ", srv.country),
                        style_cell(colors.warn, true),
                    ),
                    (
                        format!("{:<10}  ", srv.provider.label()),
                        style_cell(colors.muted, false),
                    ),
                    (name_col, style_cell(colors.white, selected)),
                ];
                let used: usize = spans_data.iter().map(|(s, _)| s.chars().count()).sum();
                let mut spans: Vec<Span<'static>> = spans_data
                    .into_iter()
                    .map(|(s, st)| Span::styled(s, st))
                    .collect();
                if selected && (inner.width as usize) > used {
                    spans.push(Span::styled(
                        " ".repeat((inner.width as usize) - used),
                        Style::default().bg(colors.select_bg),
                    ));
                }
                f.render_widget(
                    Paragraph::new(Line::from(spans)),
                    Rect::new(inner.x, inner.y + 1 + vis_idx as u16, inner.width, 1),
                );
            }
        }

        if let Some(ref up_host) = selected_cross_up {
            if inner.height >= 6 {
                f.render_widget(
                    Paragraph::new(Span::styled(
                        to_ascii(&format!(
                            "Note: static HTTP node — upload uses {up_host}"
                        )),
                        Style::default().fg(colors.warn),
                    )),
                    Rect::new(inner.x, inner.y + inner.height - 2, inner.width, 1),
                );
            }
        }

        f.render_widget(
            Paragraph::new(Span::styled(
                to_ascii("Type filter • ↑/↓/PgUp/Dn • Enter Apply • Ctrl+R Refresh • Esc"),
                Style::default().fg(colors.muted),
            )),
            Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run_tui(
    db_path: PathBuf,
    size_idx: usize,
    duration_override: Option<u64>,
    streams_override: Option<usize>,
    max_bytes_override: Option<u64>,
    privacy: bool,
    no_color: bool,
    theme: String,
    check_updates: bool,
    explicit: ExplicitPrefs,
    server: ServerSpec,
    custom_servers: Vec<CustomServerEntry>,
) -> io::Result<i32> {
    let mut app = BlipTuiApp::new(
        db_path,
        size_idx,
        duration_override,
        streams_override,
        max_bytes_override,
        privacy,
        no_color,
        theme,
        check_updates,
        explicit,
        server,
        custom_servers,
    )
    .map_err(|e| io::Error::other(e.to_string()))?;

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let res = (|| -> io::Result<()> {
        loop {
            let size = terminal.size()?;
            app.poll_background(size.width, size.height);
            terminal.draw(|f| app.render(f))?;

            if event::poll(Duration::from_millis(80))? {
                if let Event::Key(key) = event::read()? {
                    if key.kind == KeyEventKind::Press && app.handle_key(key.code, key.modifiers) {
                        break;
                    }
                }
            }
            app.tick = app.tick.wrapping_add(1);
        }
        Ok(())
    })();

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;

    res?;
    Ok(0)
}
