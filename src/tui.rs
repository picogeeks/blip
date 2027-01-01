use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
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
use crate::cli::format_speed_range_compact;
use crate::compare::{
    build_comparison, format_env_value_tui, format_loss_delta, format_loss_val,
    format_ms_delta_fit, format_ms_val, format_range_str, format_speed_delta_fit, format_speed_val,
    format_streams_pair, format_time_span_delta, render_compare_markdown, DeltaSentiment,
};
use crate::config::{remove_custom_server, upsert_custom_server, CustomServerEntry};
use crate::constants::{
    build_logo_lines, cycle_glyph_mode, ellipsis_active_dot, format_edge_node, format_mb_pair_cell,
    format_speed_cell, format_speed_parts, glyph, logo_dots, mask_iface, pulse_bars,
    render_sparkline, render_sparkline_live, render_thick_bar, set_nerd_font, set_unicode,
    size_preset_for_mb, spinner_frame, split_legacy_iface_vpn, to_ascii, use_unicode, SpeedUnit,
    MASK_VISUAL, MASK_VISUAL_ASN, MASK_VISUAL_EDGE, MASK_VISUAL_IP, MASK_VISUAL_SHORT,
    SIZE_PRESETS, VERSION,
};
use crate::engine::{
    format_public_ip_for_width, split_stored_public_ips, SpeedTestRunner, TestError, TestOptions,
    TestPhase, TestResult,
};
use crate::export::{
    atomic_write_file, default_export_path, render_export, ExportFormat, ExportScope,
};
use crate::history::{sanitize_run_note, DelayMetrics, HistoryRow, HistoryStore, MAX_RUN_NOTE_LEN};
use crate::servers::{
    custom_entries_to_specs, default_servers_cache_path, detect_url_provider,
    filter_and_sort_servers, force_refresh_server_catalog_with_custom,
    is_local_ip_or_localhost_host, is_server_pinned, is_static_file_url,
    load_server_catalog_with_custom, normalize_country_input, parse_pinned_servers,
    pick_fastest_server_with_options, probe_server_rtt_ms, resolve_server,
    serialize_pinned_servers, spawn_server_rtt_probes, FastestOptions, ProviderKind, ServerSpec,
    TrustTier,
};
use crate::theme::{next_theme, normalize_theme_name, TuiColors, THEME_ORDER};
use crate::update::{
    auto_update_check_enabled, channel_label, check_for_update, copy_to_clipboard,
    current_version_changelog, default_update_cache_path, detect_install_channel,
    effective_release_notes_and_url, extract_highlights_section, has_details_beyond_highlights,
    open_path, open_url, remember_update_prompt, should_auto_prompt_update, strip_markdown_links,
    update_badge_text, upgrade_command, UpdateInfo, RELEASES_URL,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModalKind {
    None,
    Detail,
    Compare,
    EditNote,
    Update,
    Servers,
    ServerForm,
    Explain,
    Export,
    ConfirmDelete,
    Spotlight,
}

type FastestProbeResult = (ServerSpec, Vec<(String, f64)>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ServerSort {
    #[default]
    Default,
    Rtt,
    Country,
    Name,
}

impl ServerSort {
    fn next(self) -> Self {
        match self {
            ServerSort::Default => ServerSort::Rtt,
            ServerSort::Rtt => ServerSort::Country,
            ServerSort::Country => ServerSort::Name,
            ServerSort::Name => ServerSort::Default,
        }
    }

    fn label(self) -> &'static str {
        match self {
            ServerSort::Default => "Default",
            ServerSort::Rtt => "RTT",
            ServerSort::Country => "Country",
            ServerSort::Name => "Name",
        }
    }
}

const SERVER_FORM_KINDS: [&str; 4] = ["auto", "http", "librespeed", "blip"];

#[derive(Default)]
struct ServerFormState {
    editing_id: Option<String>,
    editing_capacity: Option<String>,
    field_idx: usize,
    name: String,
    url: String,
    kind_idx: usize,
    country: String,
    up_url: String,
    token: String,
    probe_status: Option<(String, bool)>,
    probe_rx: Option<mpsc::Receiver<(ProviderKind, Option<f64>)>>,
    error: Option<String>,
}

impl ServerFormState {
    fn reset_new(&mut self) {
        *self = Self::default();
    }

    fn load_entry(&mut self, entry: &CustomServerEntry, resolved_id: String) {
        self.reset_new();
        self.editing_id = Some(resolved_id);
        self.editing_capacity = entry.capacity.clone();
        self.name = entry.name.clone();
        self.url = entry
            .down_url
            .clone()
            .or_else(|| entry.url.clone())
            .unwrap_or_default();
        self.kind_idx = match entry.kind.as_deref() {
            Some("http") | Some("statichttp") => 1,
            Some("librespeed") => 2,
            Some("blip") => 3,
            _ => 0,
        };
        self.country = entry.country.clone();
        self.up_url = entry.up_url.clone().unwrap_or_default();
        self.token = entry.token.clone().unwrap_or_default();
    }

    fn active_text_mut(&mut self) -> Option<&mut String> {
        match self.field_idx {
            0 => Some(&mut self.name),
            1 => Some(&mut self.url),
            3 => Some(&mut self.country),
            4 => Some(&mut self.up_url),
            5 => Some(&mut self.token),
            _ => None,
        }
    }

    fn kind_str(&self) -> &'static str {
        SERVER_FORM_KINDS[self.kind_idx % SERVER_FORM_KINDS.len()]
    }

    fn build_entry(&self, detected: Option<ProviderKind>) -> Result<CustomServerEntry, String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("Name is required".to_string());
        }
        let url = self.url.trim();
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return Err("URL must start with https:// or http://".to_string());
        }
        let up = self.up_url.trim();
        if !up.is_empty() && !(up.starts_with("https://") || up.starts_with("http://")) {
            return Err("Upload URL must start with https:// or http://".to_string());
        }
        let provider = match self.kind_str() {
            "http" => ProviderKind::StaticHttp,
            "librespeed" => ProviderKind::LibreSpeed,
            "blip" => ProviderKind::Blip,
            _ => {
                if let Some(p) = detected {
                    p
                } else if is_static_file_url(url) {
                    ProviderKind::StaticHttp
                } else {
                    ProviderKind::LibreSpeed
                }
            }
        };
        let country = normalize_country_input(&self.country)
            .or_else(|| {
                let c = self.country.trim();
                if c.is_empty() {
                    None
                } else {
                    Some(c.to_ascii_uppercase())
                }
            })
            .unwrap_or_else(|| "CUSTOM".to_string());
        let token = {
            let t = self.token.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        };
        Ok(CustomServerEntry {
            id: self.editing_id.clone(),
            name: name.to_string(),
            country,
            location: None,
            kind: Some(provider.label().to_string()),
            url: if provider == ProviderKind::StaticHttp {
                None
            } else {
                Some(url.to_string())
            },
            down_url: if provider == ProviderKind::StaticHttp {
                Some(url.to_string())
            } else {
                None
            },
            up_url: if up.is_empty() {
                None
            } else {
                Some(up.to_string())
            },
            ping_url: None,
            token,
            capacity: self.editing_capacity.clone(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoteSaveError {
    MissingRun,
    WriteFailed,
}

pub(crate) fn save_note_draft(
    store: &HistoryStore,
    run_id: i64,
    draft: &str,
) -> Result<String, NoteSaveError> {
    let clean = sanitize_run_note(draft);
    match store.update_note(run_id, &clean) {
        Ok(true) if clean.is_empty() => Ok(format!("Cleared note on run #{run_id}.")),
        Ok(true) => Ok(format!("Saved note on run #{run_id}.")),
        Ok(false) => Err(NoteSaveError::MissingRun),
        Err(_) => Err(NoteSaveError::WriteFailed),
    }
}

fn note_char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

pub(crate) fn note_editor_insert(buf: &mut String, cursor: &mut usize, ch: char) -> bool {
    let len = buf.chars().count();
    if len >= MAX_RUN_NOTE_LEN {
        return false;
    }
    let pos = (*cursor).min(len);
    let byte_idx = note_char_to_byte_idx(buf, pos);
    buf.insert(byte_idx, ch);
    *cursor = pos + 1;
    true
}

pub(crate) fn note_editor_backspace(buf: &mut String, cursor: &mut usize) -> bool {
    let len = buf.chars().count();
    let pos = (*cursor).min(len);
    if pos == 0 {
        return false;
    }
    let start = note_char_to_byte_idx(buf, pos - 1);
    let end = note_char_to_byte_idx(buf, pos);
    buf.drain(start..end);
    *cursor = pos - 1;
    true
}

pub(crate) fn note_editor_delete(buf: &mut String, cursor: usize) -> bool {
    let len = buf.chars().count();
    if cursor >= len {
        return false;
    }
    let start = note_char_to_byte_idx(buf, cursor);
    let end = note_char_to_byte_idx(buf, cursor + 1);
    buf.drain(start..end);
    true
}

/// Soft-wrap note text preserving every character 1:1 so mid-line cursor
/// navigation across spaces and wrapped lines stays exact.
/// Returns `(wrapped_lines, cursor_line, cursor_col)`.
pub(crate) fn layout_note_editor_lines(
    buf: &str,
    cursor: usize,
    max_w: usize,
) -> (Vec<Vec<char>>, usize, usize) {
    let w = max_w.max(8);
    let cur = cursor.min(buf.chars().count());
    let mut lines: Vec<Vec<char>> = Vec::new();
    // Ratatui skips newlines. Treat any in imported notes as a space so
    // grapheme byte lengths still match the single-line editor buffer.
    let single_line = buf.replace('\n', " ");
    let mut rest = single_line.as_str();
    let mut last_width = 0;
    while !rest.is_empty() {
        // Measure the graphemes Ratatui draws, but keep editing offsets in chars.
        let mut cells = 0;
        let mut end = 0;
        for glyph in Span::raw(rest).styled_graphemes(Style::default()) {
            let width = Span::raw(glyph.symbol).width();
            // Always consume the first grapheme, even if it exceeds the row width.
            if cells + width > w && end > 0 {
                break;
            }
            cells += width;
            end += glyph.symbol.len();
        }
        if end == rest.len() {
            last_width = cells;
        } else if let Some(space) = rest[..end].rfind(' ') {
            end = space + 1;
        }
        lines.push(rest[..end].chars().collect());
        rest = &rest[end..];
    }
    if lines.is_empty() {
        lines.push(Vec::new());
    }

    let mut offset = 0usize;
    for (line_idx, line) in lines.iter().enumerate() {
        if cur < offset + line.len() {
            return (lines, line_idx, cur - offset);
        }
        offset += line.len();
    }
    let last_idx = lines.len() - 1;
    let last_len = lines[last_idx].len();
    if last_width < w {
        (lines, last_idx, last_len)
    } else {
        lines.push(Vec::new());
        (lines, last_idx + 1, 0)
    }
}

/// Resolve the updated `selected_idx` and whether an open `Run Details` modal
/// should close after an external SQLite history modification.
pub(crate) fn resolve_external_sync_selection(
    new_visible_ids: &[i64],
    prev_selected_id: Option<i64>,
    prev_selected_idx: usize,
    in_detail_modal: bool,
    default_id_desc: bool,
) -> (usize, bool) {
    if new_visible_ids.is_empty() {
        return (0, in_detail_modal && prev_selected_id.is_some());
    }
    if !in_detail_modal && prev_selected_idx == 0 && default_id_desc {
        if let Some(prev_id) = prev_selected_id {
            if new_visible_ids[0] > prev_id {
                return (0, false);
            }
        }
    }
    if let Some(prev_id) = prev_selected_id {
        if let Some(pos) = new_visible_ids.iter().position(|&id| id == prev_id) {
            return (pos, false);
        }
        return (
            prev_selected_idx.min(new_visible_ids.len() - 1),
            in_detail_modal,
        );
    }
    (0, false)
}

/// Pure state transition for pressing `[Space]` on `selected_id` in `HISTORY`
/// or `Run Details`:
/// - No baseline selected -> selects `selected_id` as baseline.
/// - Same row selected -> cancels the selection (`None`).
/// - Different row selected -> keeps baseline A and returns `OpenCompare(a, b)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompareSpaceAction {
    Selected(i64),
    Cleared(i64),
    OpenCompare(i64, i64),
}

pub(crate) fn apply_compare_space(
    baseline_id: &mut Option<i64>,
    selected_id: i64,
) -> CompareSpaceAction {
    match *baseline_id {
        None => {
            *baseline_id = Some(selected_id);
            CompareSpaceAction::Selected(selected_id)
        }
        Some(base) if base == selected_id => {
            *baseline_id = None;
            CompareSpaceAction::Cleared(selected_id)
        }
        Some(base) => CompareSpaceAction::OpenCompare(base, selected_id),
    }
}

/// Resolve `(baseline_a_id, target_b_id)` for opening the TUI `[X]` Compare modal.
/// Uses `pinned_baseline_id` when it is visible and distinct from the selected run;
/// otherwise pairs the immediately adjacent run in `visible_ids` (previous run as A,
/// selected run as B in default newest-first order).
pub(crate) fn resolve_tui_compare_ids(
    visible_ids: &[i64],
    selected_idx: usize,
    pinned_baseline_id: Option<i64>,
) -> Option<(i64, i64)> {
    if visible_ids.len() < 2 {
        return None;
    }
    let idx = selected_idx.min(visible_ids.len() - 1);
    let sel_id = visible_ids[idx];
    if let Some(base_id) = pinned_baseline_id {
        if base_id != sel_id && visible_ids.contains(&base_id) {
            return Some((base_id, sel_id));
        }
    }
    if idx + 1 < visible_ids.len() {
        Some((visible_ids[idx + 1], sel_id))
    } else {
        Some((sel_id, visible_ids[idx - 1]))
    }
}

/// Step the Target B run ID forward or backward through `visible_ids`,
/// skipping `base_id` so A and B stay distinct.
pub(crate) fn step_compare_target(
    visible_ids: &[i64],
    base_id: i64,
    cur_b_id: i64,
    forward: bool,
) -> Option<i64> {
    let candidates: Vec<i64> = visible_ids
        .iter()
        .copied()
        .filter(|&id| id != base_id)
        .collect();
    if candidates.is_empty() {
        return None;
    }
    let pos = candidates
        .iter()
        .position(|&id| id == cur_b_id)
        .unwrap_or(0);
    let next = if forward {
        (pos + 1) % candidates.len()
    } else if pos == 0 {
        candidates.len() - 1
    } else {
        pos - 1
    };
    Some(candidates[next])
}

/// Clamp the Compare modal's row cursor and adjust its scroll offset so the
/// highlighted row (plus its section heading when stepping upward) stays in view.
/// Each entry in `selectable_lines` is `(line_idx, has_section_header_above)`.
pub(crate) fn compute_compare_viewport(
    cursor: usize,
    current_scroll: usize,
    selectable_lines: &[(usize, bool)],
    total_lines: usize,
    body_h: usize,
) -> (usize, usize) {
    if selectable_lines.is_empty() {
        return (0, 0);
    }
    let last_sel = selectable_lines.len() - 1;
    let clamped_cursor = cursor.min(last_sel);
    let max_scroll = total_lines.saturating_sub(body_h);
    if body_h == 0 || max_scroll == 0 {
        return (clamped_cursor, 0);
    }
    let (line_idx, has_header_above) = selectable_lines[clamped_cursor];
    let mut scroll = current_scroll.min(max_scroll);

    if clamped_cursor == 0 {
        // Reveal notes + table header at the top whenever the first row still fits.
        scroll = if line_idx < body_h {
            0
        } else {
            line_idx + 1 - body_h
        };
    } else if clamped_cursor == last_sel {
        // Reveal the full bottom of the modal while keeping the last row visible.
        scroll = max_scroll.min(line_idx);
    } else {
        let top_anchor = if has_header_above {
            line_idx.saturating_sub(1)
        } else {
            line_idx
        };
        if line_idx < scroll
            || (has_header_above && top_anchor < scroll && line_idx == scroll && body_h >= 2)
        {
            scroll = top_anchor;
        } else if line_idx >= scroll + body_h {
            scroll = line_idx + 1 - body_h;
        }
    }

    (clamped_cursor, scroll.min(max_scroll))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MdSegKind {
    Plain,
    Bold,
    Code,
}

fn parse_inline_markdown_segments(text: &str) -> Vec<(String, MdSegKind)> {
    let linked = to_ascii(&strip_markdown_links(text));
    let mut out: Vec<(String, MdSegKind)> = Vec::new();
    let mut rest = linked.as_str();
    while !rest.is_empty() {
        let next_bold = rest.find("**");
        let next_code = rest.find('`');
        let next_pos = match (next_bold, next_code) {
            (Some(b), Some(c)) => Some((b.min(c), b <= c)),
            (Some(b), None) => Some((b, true)),
            (None, Some(c)) => Some((c, false)),
            (None, None) => None,
        };
        let Some((pos, is_bold)) = next_pos else {
            out.push((rest.to_string(), MdSegKind::Plain));
            break;
        };
        if pos > 0 {
            out.push((rest[..pos].to_string(), MdSegKind::Plain));
        }
        if is_bold {
            let after = &rest[pos + 2..];
            if let Some(end) = after.find("**") {
                if end > 0 {
                    out.push((after[..end].to_string(), MdSegKind::Bold));
                }
                rest = &after[end + 2..];
            } else {
                out.push(("**".to_string(), MdSegKind::Plain));
                rest = after;
            }
        } else {
            let after = &rest[pos + 1..];
            if let Some(end) = after.find('`') {
                if end > 0 {
                    out.push((after[..end].to_string(), MdSegKind::Code));
                }
                rest = &after[end + 1..];
            } else {
                out.push(("`".to_string(), MdSegKind::Plain));
                rest = after;
            }
        }
    }
    out
}

/// Format release notes / changelog Markdown into clean, wrapped ratatui lines:
/// strips raw Markdown URLs, styles `**bold**` and `` `code` ``, and aligns
/// hanging indents cleanly for bullets.
fn format_update_notes_lines(
    notes: &str,
    wrap_w: usize,
    colors: &TuiColors,
    highlight_mode: bool,
) -> Vec<Line<'static>> {
    let w = wrap_w.max(16);
    let mut out: Vec<Line<'static>> = Vec::new();
    let uni = use_unicode();

    for raw_line in notes.lines() {
        let trimmed_end = raw_line.trim_end();
        let trimmed = trimmed_end.trim();
        if trimmed.is_empty() {
            if out.last().is_some_and(|l| !l.spans.is_empty()) {
                out.push(Line::from(Vec::<Span<'static>>::new()));
            }
            continue;
        }
        if trimmed.starts_with('#') {
            let hdr_txt = trimmed.trim_start_matches('#').trim();
            if highlight_mode && hdr_txt.eq_ignore_ascii_case("highlights") {
                continue;
            }
            if out.last().is_some_and(|l| !l.spans.is_empty()) {
                out.push(Line::from(Vec::<Span<'static>>::new()));
            }
            out.push(Line::from(Span::styled(
                to_ascii(hdr_txt),
                Style::default()
                    .fg(colors.down)
                    .add_modifier(Modifier::BOLD),
            )));
            continue;
        }

        let leading_spaces = trimmed_end.len() - trimmed_end.trim_start().len();
        let (first_prefix, cont_prefix, prefix_style, body_text, plain_style) = if let Some(rest) =
            trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
        {
            if leading_spaces >= 2 {
                (
                    "  - ".to_string(),
                    "    ".to_string(),
                    Style::default().fg(colors.muted),
                    rest,
                    Style::default().fg(colors.muted),
                )
            } else {
                let b = if uni { "• " } else { "- " };
                (
                    b.to_string(),
                    "  ".to_string(),
                    Style::default().fg(colors.accent),
                    rest,
                    Style::default().fg(if highlight_mode {
                        colors.white
                    } else {
                        colors.muted
                    }),
                )
            }
        } else {
            (
                String::new(),
                String::new(),
                Style::default().fg(colors.muted),
                trimmed,
                Style::default().fg(colors.muted),
            )
        };

        let segs = parse_inline_markdown_segments(body_text);
        let mut words: Vec<(String, Style)> = Vec::new();
        for (txt, kind) in segs {
            let st = match kind {
                MdSegKind::Plain => plain_style,
                MdSegKind::Bold => Style::default()
                    .fg(colors.white)
                    .add_modifier(Modifier::BOLD),
                MdSegKind::Code => Style::default().fg(colors.accent),
            };
            let mut buf = String::new();
            let mut in_space = false;
            for ch in txt.chars() {
                if ch.is_whitespace() {
                    if !buf.is_empty() {
                        words.push((std::mem::take(&mut buf), st));
                    }
                    if !in_space && !words.is_empty() {
                        words.push((" ".to_string(), plain_style));
                        in_space = true;
                    }
                } else {
                    in_space = false;
                    buf.push(ch);
                }
            }
            if !buf.is_empty() {
                words.push((buf, st));
            }
        }

        let mut cur_spans: Vec<Span<'static>> = Vec::new();
        let mut cur_len = 0usize;
        if !first_prefix.is_empty() {
            cur_len = first_prefix.chars().count();
            cur_spans.push(Span::styled(first_prefix, prefix_style));
        }
        let cont_len = cont_prefix.chars().count();

        for (tok, st) in words {
            let tok_len = tok.chars().count();
            if tok == " " {
                if cur_len > cont_len && cur_len < w {
                    cur_spans.push(Span::styled(" ", st));
                    cur_len += 1;
                }
                continue;
            }
            if cur_len > cont_len && cur_len + tok_len > w {
                if cur_spans.last().is_some_and(|s| s.content == " ") {
                    cur_spans.pop();
                }
                out.push(Line::from(cur_spans));
                cur_spans = Vec::new();
                cur_len = cont_len;
                if !cont_prefix.is_empty() {
                    cur_spans.push(Span::styled(cont_prefix.clone(), prefix_style));
                }
            }
            cur_spans.push(Span::styled(tok, st));
            cur_len += tok_len;
        }
        if !cur_spans.is_empty() {
            out.push(Line::from(cur_spans));
        }
    }
    while out.last().is_some_and(|l| l.spans.is_empty()) {
        out.pop();
    }
    out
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

#[derive(Debug, Clone)]
struct LastLiveSummary {
    run_id: i64,
    loaded_samples: Vec<f64>,
    bloat_ms: Option<f64>,
    grade: Option<&'static str>,
    loss_pct: Option<f64>,
    loss_source: Option<String>,
    down_streams: Option<usize>,
    up_streams: Option<usize>,
    down_mb: f64,
    up_mb: f64,
    download_only: bool,
    total_secs: f64,
}

pub(crate) fn step_header_view(
    on_latest_live: bool,
    prefer_live: &mut bool,
    mode: &mut TrendsMode,
) {
    if on_latest_live {
        if *prefer_live {
            *prefer_live = false;
            *mode = TrendsMode::Health;
        } else if *mode == TrendsMode::Speed {
            *prefer_live = true;
            *mode = TrendsMode::Health;
        } else {
            *mode = mode.next();
        }
    } else {
        *mode = mode.next();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrendsMode {
    Health,
    Latency,
    Speed,
}

impl TrendsMode {
    pub(crate) fn next(self) -> Self {
        match self {
            TrendsMode::Health => TrendsMode::Latency,
            TrendsMode::Latency => TrendsMode::Speed,
            TrendsMode::Speed => TrendsMode::Health,
        }
    }

    pub(crate) fn as_pref(self) -> &'static str {
        match self {
            TrendsMode::Health => "health",
            TrendsMode::Latency => "latency",
            TrendsMode::Speed => "speed",
        }
    }

    pub(crate) fn from_pref(s: Option<&str>) -> Self {
        match s {
            Some("latency") => TrendsMode::Latency,
            Some("speed") => TrendsMode::Speed,
            _ => TrendsMode::Health,
        }
    }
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
    download_only: bool,
    privacy: bool,
    no_color: bool,
    theme: String,
    trends_mode: TrendsMode,
    live_peek_mode: Option<TrendsMode>,
    last_live_run: Option<LastLiveSummary>,
    prefer_live_on_latest: bool,
    modal: ModalKind,
    testing: bool,
    tick: usize,
    test_rx: Option<mpsc::Receiver<Result<TestResult, TestError>>>,
    update_rx: Option<mpsc::Receiver<UpdateInfo>>,
    update_info: Option<UpdateInfo>,
    update_prompted: bool,
    update_scroll: usize,
    update_show_details: bool,
    clipboard_msg: Option<(String, Instant)>,
    test_started_at: Option<Instant>,
    check_updates: bool,
    server: ServerSpec,
    custom_servers: Vec<CustomServerEntry>,
    pinned_servers: Vec<String>,
    pending_saved_server_id: Option<String>,
    servers_catalog: Vec<ServerSpec>,
    servers_rx: Option<mpsc::Receiver<Vec<ServerSpec>>>,
    server_filter: String,
    server_filtering: bool,
    server_trusted_only: bool,
    server_sort: ServerSort,
    server_sort_desc: bool,
    server_selected_idx: usize,
    server_scroll: usize,
    server_rtts: HashMap<String, Option<f64>>,
    server_rtt_rx: Option<mpsc::Receiver<(String, Option<f64>)>>,
    server_rtt_cancel: Option<Arc<AtomicBool>>,
    server_fastest_rx: Option<mpsc::Receiver<FastestProbeResult>>,
    server_modal_msg: Option<(String, bool, Instant)>,
    server_form: ServerFormState,
    hist_sort: HistorySort,
    hist_desc: bool,
    hist_filter: String,
    hist_filtering: bool,
    hist_tab_base: Option<String>,
    hist_tab_idx: usize,
    export_format: ExportFormat,
    export_scope: ExportScope,
    export_scroll: usize,
    export_md_raw: bool,
    export_result: Option<ExportFeedback>,
    help_tab: u8,
    help_scroll: usize,
    help_query: String,
    help_searching: bool,
    spotlight_query: String,
    spotlight_scope: SpotlightScope,
    spotlight_selected: usize,
    spotlight_scroll: usize,
    spotlight_preview_theme: Option<String>,
    spotlight_feedback: Option<(String, bool)>,
    glyph_mode: &'static str,
    text_weight: u8,
    speed_unit: SpeedUnit,
    live_row: Option<LiveRunRow>,
    last_db_data_version: Option<i64>,
    last_db_sync_check: Instant,
    pending_delete_id: Option<i64>,
    pending_note: Option<String>,
    note_edit_run_id: Option<i64>,
    note_edit_buf: String,
    note_edit_cursor: usize,
    note_edit_error: Option<NoteSaveError>,
    note_edit_feedback: Option<(String, bool)>,
    note_edit_return_to_detail: bool,
    compare_baseline_id: Option<i64>,
    compare_a_id: Option<i64>,
    compare_b_id: Option<i64>,
    compare_return_to_detail: bool,
    compare_cursor: usize,
    compare_scroll: usize,
    compare_feedback: Option<(String, bool, Instant)>,
}

const SCOPED_FILTER_FIELDS: &[&str] = &[
    "id", "date", "type", "ping", "jitter", "down", "up", "mb", "bloat", "p95", "loss", "score",
    "hint", "isp", "loc", "server", "edge", "iface", "vpn", "note",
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
            | "note"
            | "comment"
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

/// Word-wrap `text` into lines of at most `max_w` terminal display cells.
/// Breaks overly long unbroken tokens on grapheme boundaries so text never
/// clips out of bounds. When `truncate_last` is true and lines exceed
/// `max_lines`, the last line is ellipsized within `max_w` display cells.
pub(crate) fn wrap_text_lines(
    text: &str,
    max_w: usize,
    max_lines: usize,
    truncate_last: bool,
) -> Vec<String> {
    let w = max_w.max(4);
    let single_line = text.replace('\n', " ");
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut cur_w = 0usize;

    let push_long_word =
        |word: &str, lines: &mut Vec<String>, current: &mut String, cur_w: &mut usize| {
            for glyph in Span::raw(word).styled_graphemes(Style::default()) {
                let gw = Span::raw(glyph.symbol).width();
                if *cur_w + gw > w && !current.is_empty() {
                    lines.push(std::mem::take(current));
                    *cur_w = 0;
                }
                current.push_str(glyph.symbol);
                *cur_w += gw;
            }
        };

    for word in single_line.split(' ') {
        let word_w: usize = Span::raw(word)
            .styled_graphemes(Style::default())
            .map(|g| Span::raw(g.symbol).width())
            .sum();
        if current.is_empty() {
            if word_w <= w {
                current.push_str(word);
                cur_w = word_w;
            } else {
                push_long_word(word, &mut lines, &mut current, &mut cur_w);
            }
        } else if cur_w + 1 + word_w <= w {
            current.push(' ');
            current.push_str(word);
            cur_w += 1 + word_w;
        } else {
            lines.push(std::mem::take(&mut current));
            cur_w = 0;
            if word_w <= w {
                current.push_str(word);
                cur_w = word_w;
            } else {
                push_long_word(word, &mut lines, &mut current, &mut cur_w);
            }
        }
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }

    if lines.len() > max_lines && max_lines > 0 {
        lines.truncate(max_lines);
        if truncate_last {
            if let Some(last) = lines.last_mut() {
                let keep = w.saturating_sub(3);
                let mut cut = String::new();
                let mut cut_w = 0usize;
                for glyph in Span::raw(last.as_str()).styled_graphemes(Style::default()) {
                    let gw = Span::raw(glyph.symbol).width();
                    if cut_w + gw > keep {
                        break;
                    }
                    cut.push_str(glyph.symbol);
                    cut_w += gw;
                }
                *last = format!("{}...", cut.trim_end());
            }
        }
    }
    lines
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
            } else if line.starts_with("| ---")
                || line.starts_with("| :---")
                || line.starts_with("| :---:")
            {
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
                        spans.push(Span::styled(
                            seg.to_string(),
                            Style::default().fg(colors.white),
                        ));
                    }
                }
                Line::from(spans)
            } else {
                Line::from(Span::styled(
                    line.to_string(),
                    Style::default().fg(colors.white),
                ))
            }
        }
    }
}

/// Split a GFM table row (`| a | b \| c |`) into trimmed cell values, unescaping `\|`
/// and stripping surrounding inline-code backticks (e.g. `` `******` `` -> `******`).
pub(crate) fn split_md_table_cells(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    let inner = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut escaped = false;
    for ch in inner.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '|' {
            let t = cur.trim();
            let clean = t
                .strip_prefix('`')
                .and_then(|s| s.strip_suffix('`'))
                .unwrap_or(t);
            cells.push(clean.to_string());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    if escaped {
        cur.push('\\');
    }
    let t = cur.trim();
    let clean = t
        .strip_prefix('`')
        .and_then(|s| s.strip_suffix('`'))
        .unwrap_or(t);
    cells.push(clean.to_string());
    cells
}

fn is_md_separator_row(cells: &[String]) -> bool {
    !cells.is_empty()
        && cells.iter().all(|c| {
            let t = c.trim();
            t.contains('-') && t.chars().all(|ch| matches!(ch, '-' | ':' | ' '))
        })
}

/// Shrink column widths smoothly to fit `max_w` (preferring flexible text columns
/// like `ISP & Edge` and `Note` first so numeric speed/latency columns stay intact).
pub(crate) fn fit_md_table_widths(
    natural: &[usize],
    headers: &[String],
    max_w: usize,
    sep_w: usize,
) -> Vec<usize> {
    let mut widths = natural.to_vec();
    if widths.is_empty() {
        return widths;
    }
    let total =
        |w: &[usize]| -> usize { w.iter().sum::<usize>() + sep_w * w.len().saturating_sub(1) };

    // Pass 1: shrink wide text columns (`ISP & Edge`, `Note`) down to 8 chars
    while total(&widths) > max_w {
        let best = widths
            .iter()
            .enumerate()
            .filter(|&(i, &w)| {
                let h = headers.get(i).map(String::as_str).unwrap_or("");
                (h.contains("ISP") || h.contains("Note")) && w > 8
            })
            .max_by_key(|&(_, &w)| w)
            .map(|(i, _)| i);
        let Some(idx) = best else {
            break;
        };
        widths[idx] -= 1;
    }

    // Pass 2: shrink any remaining wide column down to 4 chars on narrow terminals
    while total(&widths) > max_w {
        let best = widths
            .iter()
            .enumerate()
            .filter(|&(_, &w)| w > 4)
            .max_by_key(|&(_, &w)| w)
            .map(|(i, _)| i);
        let Some(idx) = best else {
            break;
        };
        widths[idx] -= 1;
    }
    widths
}

fn fit_md_cell(s: &str, width: usize, right_align: bool) -> String {
    let ascii = to_ascii(s);
    let len = ascii.chars().count();
    let fitted = if len <= width {
        ascii
    } else if width >= 2 {
        let ell = if use_unicode() { "…" } else { "." };
        let cut: String = ascii.chars().take(width - 1).collect();
        format!("{cut}{ell}")
    } else {
        ascii.chars().take(width).collect()
    };
    let f_len = fitted.chars().count();
    let pad = width.saturating_sub(f_len);
    if right_align {
        format!("{}{fitted}", " ".repeat(pad))
    } else {
        format!("{fitted}{}", " ".repeat(pad))
    }
}

/// Render GFM export Markdown (`render_export(..., Markdown, ...)`) into a clean,
/// column-aligned visual terminal preview.
pub(crate) fn render_markdown_export_preview(
    raw_md: &str,
    max_w: usize,
    row_cap: usize,
    colors: &TuiColors,
) -> Vec<Line<'static>> {
    let w = max_w.max(40);
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut table_headers: Option<Vec<String>> = None;
    let mut table_rows: Vec<Vec<String>> = Vec::new();
    let mut total_data_rows = 0usize;

    for raw_line in raw_md.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(title) = trimmed.strip_prefix("# ") {
            let clean = to_ascii(&title.replace('`', ""));
            out.push(Line::from(Span::styled(
                clean,
                Style::default()
                    .fg(colors.accent)
                    .add_modifier(Modifier::BOLD),
            )));
            continue;
        }
        if let Some(meta) = trimmed.strip_prefix("- ") {
            let sep = to_ascii("  ·  ");
            let mut spans: Vec<Span<'static>> = Vec::new();
            for (idx, part) in meta.split(" | ").enumerate() {
                if idx > 0 {
                    spans.push(Span::styled(sep.clone(), Style::default().fg(colors.muted)));
                }
                let clean_part = part.replace("**", "").replace('`', "");
                if let Some((k, v)) = clean_part.split_once(": ") {
                    let k_trim = k.trim_end_matches(':');
                    let v_trim = v.trim();
                    let val_style = if k_trim.eq_ignore_ascii_case("privacy")
                        && v_trim.eq_ignore_ascii_case("on")
                    {
                        Style::default()
                            .fg(colors.warn)
                            .add_modifier(Modifier::BOLD)
                    } else if k_trim.eq_ignore_ascii_case("runs") {
                        Style::default()
                            .fg(colors.accent)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(colors.white)
                    };
                    spans.push(Span::styled(
                        format!("{k_trim} "),
                        Style::default().fg(colors.muted),
                    ));
                    spans.push(Span::styled(to_ascii(v_trim), val_style));
                } else {
                    spans.push(Span::styled(
                        to_ascii(&clean_part),
                        Style::default().fg(colors.white),
                    ));
                }
            }
            out.push(Line::from(spans));
            out.push(Line::from(""));
            continue;
        }
        if trimmed.starts_with('|') {
            let cells = split_md_table_cells(trimmed);
            if is_md_separator_row(&cells) {
                continue;
            }
            if table_headers.is_none() {
                table_headers = Some(cells);
            } else {
                total_data_rows += 1;
                if table_rows.len() < row_cap {
                    table_rows.push(cells);
                }
            }
        }
    }

    if let Some(headers) = table_headers {
        let ncols = headers.len();
        let mut natural: Vec<usize> = headers
            .iter()
            .map(|h| to_ascii(h).chars().count().max(1))
            .collect();
        for row in &table_rows {
            for (i, cell) in row.iter().enumerate().take(ncols) {
                let len = to_ascii(cell).chars().count();
                if len > natural[i] {
                    natural[i] = len;
                }
            }
        }

        let nat_sum: usize = natural.iter().sum();
        let sep_w = if nat_sum + 2 * ncols.saturating_sub(1) <= w {
            2
        } else {
            1
        };
        let sep_str = " ".repeat(sep_w);
        let widths = fit_md_table_widths(&natural, &headers, w, sep_w);
        let right_align = |h: &str| -> bool {
            matches!(h, "#" | "Ping" | "Jitter" | "Down" | "Up" | "Loss") || h.starts_with("Bloat")
        };

        // Header row
        let mut hdr_spans: Vec<Span<'static>> = Vec::new();
        for (i, h) in headers.iter().enumerate() {
            if i > 0 {
                hdr_spans.push(Span::raw(sep_str.clone()));
            }
            let txt = fit_md_cell(h, widths[i], right_align(h));
            hdr_spans.push(Span::styled(
                txt,
                Style::default()
                    .fg(colors.accent)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        out.push(Line::from(hdr_spans));

        let table_w = widths.iter().sum::<usize>() + sep_w * ncols.saturating_sub(1);
        let rule_w = table_w.min(w);
        out.push(Line::from(Span::styled(
            to_ascii(&"─".repeat(rule_w)),
            Style::default().fg(colors.muted),
        )));

        // Data rows
        for row in &table_rows {
            let mut spans: Vec<Span<'static>> = Vec::new();
            for (i, h) in headers.iter().enumerate() {
                if i > 0 {
                    spans.push(Span::raw(sep_str.clone()));
                }
                let raw_val = row.get(i).map(String::as_str).unwrap_or("");
                let fitted = fit_md_cell(raw_val, widths[i], right_align(h));
                let st = match h.as_str() {
                    "#" | "Jitter" => Style::default().fg(colors.muted),
                    "Ping" => Style::default().fg(colors.warn),
                    "Down" => Style::default().fg(colors.down),
                    "Up" => Style::default().fg(colors.up),
                    "Loss" => {
                        let non_zero = raw_val
                            .trim_end_matches('%')
                            .parse::<f64>()
                            .is_ok_and(|v| v > 0.0);
                        Style::default().fg(if non_zero { colors.warn } else { colors.muted })
                    }
                    s if s.starts_with("Bloat") => Style::default().fg(colors.accent),
                    "Score" => match raw_val.trim() {
                        "A+" | "A" => Style::default()
                            .fg(colors.down)
                            .add_modifier(Modifier::BOLD),
                        "B" => Style::default()
                            .fg(colors.accent)
                            .add_modifier(Modifier::BOLD),
                        "C" | "D" => Style::default()
                            .fg(colors.warn)
                            .add_modifier(Modifier::BOLD),
                        "F" => Style::default()
                            .fg(ratatui::style::Color::Indexed(174))
                            .add_modifier(Modifier::BOLD),
                        _ => Style::default().fg(colors.muted),
                    },
                    "Hint" => match raw_val.trim() {
                        "Clean" => Style::default().fg(colors.down),
                        "Local" | "Upstream" | "Mixed" => Style::default().fg(colors.warn),
                        _ => Style::default().fg(colors.muted),
                    },
                    "Note" => {
                        if raw_val.trim() == "—" || raw_val.trim() == "-" {
                            Style::default().fg(colors.muted)
                        } else {
                            Style::default().fg(colors.accent)
                        }
                    }
                    "ISP & Edge" => {
                        if raw_val.contains("******") {
                            Style::default().fg(colors.muted)
                        } else {
                            Style::default().fg(colors.white)
                        }
                    }
                    _ => Style::default().fg(colors.white),
                };
                spans.push(Span::styled(fitted, st));
            }
            out.push(Line::from(spans));
        }

        if total_data_rows > row_cap {
            out.push(Line::from(Span::styled(
                format!(
                    "... (+{} more rows in full export)",
                    total_data_rows - row_cap
                ),
                Style::default().fg(colors.muted),
            )));
        }
    }
    out
}

#[derive(Debug, Clone, Copy)]
struct HelpRowSpec {
    col1: &'static str,
    col2: &'static str,
    keywords: &'static str,
}

const HELP_LEFT_KEYS: &[HelpRowSpec] = &[
    HelpRowSpec {
        col1: "R",
        col2: "Run speed test",
        keywords: "start benchmark download upload ping",
    },
    HelpRowSpec {
        col1: "B",
        col2: "Bufferbloat soak test",
        keywords: "bloat gateway loaded latency soak",
    },
    HelpRowSpec {
        col1: "S",
        col2: "Cycle duration (4/8/12s)",
        keywords: "size time phase seconds preset",
    },
    HelpRowSpec {
        col1: "G",
        col2: "Server picker (RTT/pin/add)",
        keywords: "servers node cloudflare hetzner librespeed",
    },
    HelpRowSpec {
        col1: "T",
        col2: "Header (Live/Hlth/Lat/Spd)",
        keywords: "trends sparkline live quality health",
    },
    HelpRowSpec {
        col1: "C",
        col2: "Cycle color theme",
        keywords: "colors palette dark light",
    },
    HelpRowSpec {
        col1: "Y",
        col2: "Glyphs (Uni/Nerd/ASCII)",
        keywords: "icons font symbols ascii",
    },
    HelpRowSpec {
        col1: "W",
        col2: "Font weight (Crisp/Soft/Light)",
        keywords: "weight contrast bold",
    },
    HelpRowSpec {
        col1: "M",
        col2: "Units (Mbps / Auto)",
        keywords: "gbps kbps unit format",
    },
    HelpRowSpec {
        col1: "P",
        col2: "Toggle Privacy Mode",
        keywords: "mask hide redact screenshot pii",
    },
    HelpRowSpec {
        col1: "U",
        col2: "Updates & release notes",
        keywords: "upgrade version changelog highlights",
    },
    HelpRowSpec {
        col1: "Esc",
        col2: "Cancel test / close modal",
        keywords: "stop abort back clear",
    },
];

const HELP_RIGHT_KEYS: &[HelpRowSpec] = &[
    HelpRowSpec {
        col1: "↑ / ↓",
        col2: "Select run",
        keywords: "up down browse navigate history",
    },
    HelpRowSpec {
        col1: "Enter",
        col2: "Open run details",
        keywords: "inspect info breakdown modal",
    },
    HelpRowSpec {
        col1: "o / O",
        col2: "Sort / reverse column",
        keywords: "order ascending descending",
    },
    HelpRowSpec {
        col1: "f / / / ^F",
        col2: "Filter history",
        keywords: "search find query scoped",
    },
    HelpRowSpec {
        col1: "N",
        col2: "Add / edit run note",
        keywords: "comment annotate label memo",
    },
    HelpRowSpec {
        col1: "Space / X",
        col2: "Select 2 runs to compare / quick compare",
        keywords: "compare diff side by side baseline pin delta space",
    },
    HelpRowSpec {
        col1: "E",
        col2: "Export preview modal",
        keywords: "save copy export csv json markdown",
    },
    HelpRowSpec {
        col1: "D",
        col2: "Delete run (confirm)",
        keywords: "remove trash",
    },
    HelpRowSpec {
        col1: "Ctrl+K",
        col2: "Spotlight search (^P / ^/)",
        keywords: "spotlight command palette quick jump universal search",
    },
    HelpRowSpec {
        col1: "?",
        col2: "Open / close this help",
        keywords: "help shortcuts manual guide",
    },
    HelpRowSpec {
        col1: "Q",
        col2: "Quit blip",
        keywords: "exit close",
    },
];

const HELP_MODAL_KEYS: &[HelpRowSpec] = &[
    HelpRowSpec {
        col1: "[Enter] Detail",
        col2: "←/→ Prev/Next  X Compare  Space Sel  N Note  E Export  P Priv",
        keywords: "run details modal left right browse compare select pin",
    },
    HelpRowSpec {
        col1: "[X] Compare",
        col2: "←/→ Step B  ↑/↓ Row  S Swap A↔B  Y Copy MD  P Privacy  Esc Close",
        keywords: "compare diff baseline target swap markdown copy row scroll",
    },
    HelpRowSpec {
        col1: "[N] Note",
        col2: "←/→/Home/End/Del Edit  Ctrl+Y Copy  Ctrl+U Clear  Enter Save",
        keywords: "note comment cursor clipboard copy",
    },
    HelpRowSpec {
        col1: "[G] Servers",
        col2: "/ Filter  o/O RTT  F Fastest  */P Pin  V Trusted  A/E/D Custom  ^R Refresh",
        keywords: "server picker sort rtt pin favorite custom registry",
    },
    HelpRowSpec {
        col1: "[E] Export",
        col2: "Tab/C/J/M Format  1-3 Scope  R Raw/Rendered MD  S Save  Y Copy  P Privacy",
        keywords: "export preview markdown raw rendered copy save",
    },
    HelpRowSpec {
        col1: "[U] Update",
        col2: "C Copy upgrade  O Open release  D Highlights/Details  R Remind",
        keywords: "update changelog highlights details copy",
    },
    HelpRowSpec {
        col1: "[Ctrl+K] Spot.",
        col2: "↑/↓ Select  Tab Scope  >Act @Srv #Run ?Hlp  Enter Run  Esc Close",
        keywords: "spotlight palette command search universal theme preview",
    },
    HelpRowSpec {
        col1: "blip --serve",
        col2: "V Grouped/Raw log  P Mask IP/code  ↑↓/PgUp/PgDn/Home/End Scroll",
        keywords: "serve monitor server log scroll lan",
    },
];

const HELP_FILTER_ROWS: &[HelpRowSpec] = &[
    HelpRowSpec { col1: "text", col2: "Instant search across id, date, ISP, loc, server, edge, score, note", keywords: "filter search free text" },
    HelpRowSpec { col1: "#168", col2: "Jump/filter by run ID (exact floated first, then contains)", keywords: "id run number jump" },
    HelpRowSpec { col1: "@col:val", col2: "Scoped filter (Tab autocompletes; @type:bloat, @note:* for noted runs)", keywords: "scoped autocomplete type bloat note" },
    HelpRowSpec { col1: "fields", col2: "id date type ping jitter down up mb bloat p95 loss score hint isp loc server edge iface vpn note", keywords: "columns filter fields bloat" },
];

const HELP_METRIC_ROWS: &[HelpRowSpec] = &[
    HelpRowSpec {
        col1: "Idle Ping",
        col2: "Median RTT (ms) when quiet. Lower = snappier calls & gaming.",
        keywords: "latency rtt ms",
    },
    HelpRowSpec {
        col1: "Bufferbloat +Δ",
        col2: "Loaded Latency minus Idle Ping; lag added when link is busy.",
        keywords: "bloat delay queue",
    },
    HelpRowSpec {
        col1: "Jitter",
        col2: "Bounce between consecutive pings. High = choppy voice/video.",
        keywords: "stability variance",
    },
    HelpRowSpec {
        col1: "Packet Loss",
        col2: "% of probes lost (UDP STUN, ICMP/HTTP fallback). Causes freezes.",
        keywords: "loss stun icmp udp drop",
    },
    HelpRowSpec {
        col1: "p95 (95th %ile)",
        col2: "Linear-interpolated loaded ping; catches tail spikes.",
        keywords: "percentile spike tail",
    },
    HelpRowSpec {
        col1: "Hint (Local?)",
        col2: "LAN gateway probe separates router/Wi-Fi lag vs ISP queue.",
        keywords: "diagnosis router wifi upstream",
    },
    HelpRowSpec {
        col1: "Speed Range",
        col2: "500 ms post-warmup min-max steady bounds (excludes TCP slow-start).",
        keywords: "min max stability steady",
    },
    HelpRowSpec {
        col1: "Streams (↓/↑)",
        col2: "Adaptive parallel TCP streams used per direction (2 up to 16).",
        keywords: "parallel connections tcp stream count",
    },
    HelpRowSpec {
        col1: "Dual-Stack IP",
        col2: "Reports both Public IPv4 & IPv6 automatically (masked in [P]).",
        keywords: "ipv4 ipv6 public ip address",
    },
    HelpRowSpec {
        col1: "Link Capacity",
        col2: "Published server tier (Anycast, 10G, 25G) shown in [G] picker.",
        keywords: "10g 25g tier bandwidth server",
    },
];

const HELP_SUITABILITY_ROWS: &[HelpRowSpec] = &[
    HelpRowSpec {
        col1: "Web / 4K",
        col2: ">=25 Mbps down, <=1% loss.",
        keywords: "suitability streaming video",
    },
    HelpRowSpec {
        col1: "Calls",
        col2: ">=5/3 Mbps, idle <150, bloat <60, jit <25, loss <1%.",
        keywords: "suitability zoom voice video",
    },
    HelpRowSpec {
        col1: "Gaming",
        col2: ">=5/1 Mbps, idle <50, bloat <30, p95 <60, jit <15, 0%.",
        keywords: "suitability fps online",
    },
    HelpRowSpec {
        col1: "SSH / RDP",
        col2: "Idle <100, bloat <30, p95 <60, jit <20, loss <0.5%.",
        keywords: "suitability terminal remote desktop",
    },
];

const HELP_CLI_ROWS: &[HelpRowSpec] = &[
    HelpRowSpec {
        col1: "blip --bufferbloat",
        col2: "Full bloat soak + gateway diagnosis (add --plan DOWN/UP)",
        keywords: "bloat soak diagnosis saturation",
    },
    HelpRowSpec {
        col1: "blip --fastest",
        col2: "Geo-aware lowest-RTT verified server (opt-in --include-community)",
        keywords: "auto server ping rtt",
    },
    HelpRowSpec {
        col1: "blip --list-servers",
        col2: "List servers (--trusted-only, --ping, --server-add/--pin)",
        keywords: "registry servers catalog",
    },
    HelpRowSpec {
        col1: "blip --download-only",
        col2: "Skip upload phase (auto on static HTTP without --up-url)",
        keywords: "static http mirror dl",
    },
    HelpRowSpec {
        col1: "blip --serve",
        col2: "Start server (port 5210, auto code; --lan, --cli --json)",
        keywords: "server lan homelab tailscale iperf",
    },
    HelpRowSpec {
        col1: "blip --server URL",
        col2: "Run against custom/LAN server (add --token CODE)",
        keywords: "client token custom",
    },
    HelpRowSpec {
        col1: "blip --note TEXT",
        col2: "Attach note (alias --comment); --edit-note ID updates/clears",
        keywords: "comment annotate history",
    },
    HelpRowSpec {
        col1: "blip --history",
        col2: "Print history (--json, --md, --privacy, --server, --db)",
        keywords: "sqlite table log",
    },
    HelpRowSpec {
        col1: "blip --compare",
        col2: "Compare runs (prev vs latest, or IDs; --json, --md, --privacy)",
        keywords: "compare diff baseline delta side by side",
    },
    HelpRowSpec {
        col1: "blip --export PATH",
        col2: "Export history atomically to .csv, .json, or .md",
        keywords: "save csv json markdown",
    },
    HelpRowSpec {
        col1: "blip --max-bytes MB",
        col2: "Lock transfer ceiling (1G+ auto-stretches up to 10 GB)",
        keywords: "cap data usage limit bandwidth",
    },
    HelpRowSpec {
        col1: "blip --ca-cert PATH",
        col2: "Trust custom PEM CA bundle (OS CAs trusted by default)",
        keywords: "tls ssl corporate proxy certificate",
    },
    HelpRowSpec {
        col1: "blip --completions",
        col2: "Print bash/zsh/fish/powershell tab-completion script",
        keywords: "completions autocomplete tab bash zsh fish powershell shell",
    },
    HelpRowSpec {
        col1: "blip --changelog",
        col2: "Print bundled release changelog (--check-update for latest)",
        keywords: "release notes version update",
    },
    HelpRowSpec {
        col1: "blip --doctor",
        col2: "Check TLS, DNS, endpoints, SQLite, config & cache",
        keywords: "troubleshoot check health",
    },
    HelpRowSpec {
        col1: "blip --explain",
        col2: "Print glossary & formulas in terminal",
        keywords: "methodology formulas metrics",
    },
];

const HELP_PRIVACY_ROWS: &[HelpRowSpec] = &[
    HelpRowSpec {
        col1: "Auto-refresh",
        col2: "Open TUI sessions auto-sync history.db changes every ~1.5s",
        keywords: "multi instance sqlite sync refresh",
    },
    HelpRowSpec {
        col1: "TUI / Details",
        col2: "Visual mask using block glyphs (****** in ASCII mode)",
        keywords: "privacy mask hide redact",
    },
    HelpRowSpec {
        col1: "JSON / CSV / MD",
        col2: "null in JSON, blank in CSV, `******` in Markdown",
        keywords: "privacy export mask",
    },
    HelpRowSpec {
        col1: "Run notes",
        col2: "User-written notes stay visible in Privacy Mode for screenshots",
        keywords: "privacy note comment",
    },
];

const HELP_TROUBLESHOOT_STEPS: &[(&str, &str)] = &[
    (
        "1. Open Details [Enter] on [B] bloat run: Hint 'Local' = router/Wi-Fi, 'Upstream' = ISP.",
        "poor grade c d f bloat local upstream router wifi isp hint",
    ),
    (
        "2. Plug in an Ethernet cable and retest to rule out Wi-Fi lag.",
        "poor grade ethernet cable wifi lag",
    ),
    (
        "3. Restart your router/modem, then enable SQM (CAKE / fq_codel) if available.",
        "poor grade restart router modem sqm cake fq_codel",
    ),
];

fn is_word_boundary(chars: &[char], idx: usize) -> bool {
    idx == 0
        || matches!(
            chars[idx - 1],
            ' ' | '-' | '_' | '/' | '[' | '(' | ':' | '.' | '+' | ',' | '"' | '\''
        )
}

/// Match a single lowercase token against `text`, returning `(score, matched_char_indices)`.
/// When `allow_subseq` is true (used for labels and curated keywords), also allows single-word
/// prefix fuzzy subsequences (e.g. `srv` -> `server`, `blt` -> `bloat`) without crossing words.
fn fuzzy_match_token(text: &str, token: &str, allow_subseq: bool) -> Option<(i32, Vec<usize>)> {
    let hay: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    let ned: Vec<char> = token.chars().flat_map(char::to_lowercase).collect();
    if ned.is_empty() || hay.len() < ned.len() {
        return None;
    }

    // Tier 1: Contiguous substring match (prefer exact / word-boundary start)
    let mut best_sub: Option<(i32, usize)> = None;
    for start in 0..=hay.len() - ned.len() {
        if hay[start..start + ned.len()] == ned[..] {
            let mut sc = 90;
            if start == 0 && hay.len() == ned.len() {
                sc = 250;
            } else if is_word_boundary(&hay, start) {
                sc = 140;
            }
            if best_sub.is_none_or(|(b, _)| sc > b) {
                best_sub = Some((sc, start));
            }
        }
    }
    if let Some((sc, start)) = best_sub {
        return Some((sc, (start..start + ned.len()).collect()));
    }

    // Tier 2: Word-prefix fuzzy subsequence match within a single alphanumeric word
    // (e.g. `srv` -> `server`/`serve`, `blt` -> `bloat`, `flt` -> `filter`) without
    // jumping across unrelated words or matching noisy prose words like `copy` -> `choppy`.
    if !allow_subseq || ned.len() < 2 {
        return None;
    }
    let mut best_word: Option<(i32, Vec<usize>)> = None;
    let mut i = 0usize;
    while i < hay.len() {
        if !hay[i].is_alphanumeric() {
            i += 1;
            continue;
        }
        let ws = i;
        while i < hay.len() && hay[i].is_alphanumeric() {
            i += 1;
        }
        let we = i;
        if we - ws < ned.len() || hay[ws] != ned[0] {
            continue;
        }
        let mut positions = Vec::with_capacity(ned.len());
        positions.push(ws);
        let mut hi = ws + 1;
        let mut matched = true;
        for &nc in &ned[1..] {
            if let Some(rel) = hay[hi..we].iter().position(|&hc| hc == nc) {
                let pos = hi + rel;
                positions.push(pos);
                hi = pos + 1;
            } else {
                matched = false;
                break;
            }
        }
        if !matched {
            continue;
        }
        let span = positions[positions.len() - 1] - positions[0] + 1;
        if span > ned.len() * 2 + 2 {
            continue;
        }
        let mut score = 60i32;
        for k in 1..positions.len() {
            let gap = positions[k] - positions[k - 1] - 1;
            if gap == 0 {
                score += 15;
            } else {
                score -= (gap as i32) * 3;
            }
        }
        let sc = score.max(1);
        if best_word.as_ref().is_none_or(|(b, _)| sc > *b) {
            best_word = Some((sc, positions));
        }
    }
    best_word
}

/// Match a multi-word query against a Help row `(col1, col2, keywords)`.
/// Returns `Some((col1_highlight_positions, col2_highlight_positions))` if every token matches.
pub(crate) fn match_help_row(
    query: &str,
    col1: &str,
    col2: &str,
    keywords: &str,
) -> Option<(Vec<usize>, Vec<usize>)> {
    let tokens: Vec<&str> = query.split_whitespace().collect();
    if tokens.is_empty() {
        return Some((Vec::new(), Vec::new()));
    }
    let c1 = to_ascii(col1);
    let c2 = to_ascii(col2);
    let mut p1: Vec<usize> = Vec::new();
    let mut p2: Vec<usize> = Vec::new();
    for tok in &tokens {
        let m1 = fuzzy_match_token(&c1, tok, true);
        let m2 = fuzzy_match_token(&c2, tok, false);
        let mkw = fuzzy_match_token(keywords, tok, true);
        if m1.is_none() && m2.is_none() && mkw.is_none() {
            return None;
        }
        if let Some((_, pos)) = m1 {
            p1.extend(pos);
        }
        if let Some((_, pos)) = m2 {
            p2.extend(pos);
        }
    }
    p1.sort_unstable();
    p1.dedup();
    p2.sort_unstable();
    p2.dedup();
    Some((p1, p2))
}

/// Count matching rows per Help tab (`[Keys, Metrics, Tips & CLI]`) for live tab-bar badges.
pub(crate) fn help_tab_match_counts(query: &str) -> [usize; 3] {
    let q = query.trim();
    if q.is_empty() {
        return [0, 0, 0];
    }
    let count_slice = |rows: &[HelpRowSpec]| -> usize {
        rows.iter()
            .filter(|r| match_help_row(q, r.col1, r.col2, r.keywords).is_some())
            .count()
    };
    let keys_n = count_slice(HELP_LEFT_KEYS)
        + count_slice(HELP_RIGHT_KEYS)
        + count_slice(HELP_MODAL_KEYS)
        + count_slice(HELP_FILTER_ROWS);
    let score_pill_hit = usize::from(
        match_help_row(
            q,
            "BLIP SCORE",
            "Added latency under load A+ A B C D F",
            "grade score rating bloat bufferbloat",
        )
        .is_some(),
    );
    let metrics_n =
        score_pill_hit + count_slice(HELP_METRIC_ROWS) + count_slice(HELP_SUITABILITY_ROWS);
    let trouble_n = HELP_TROUBLESHOOT_STEPS
        .iter()
        .filter(|(txt, kw)| match_help_row(q, "", txt, kw).is_some())
        .count();
    let tips_n = trouble_n + count_slice(HELP_CLI_ROWS) + count_slice(HELP_PRIVACY_ROWS);
    [keys_n, metrics_n, tips_n]
}

fn highlight_matched_spans(
    text: &str,
    positions: &[usize],
    base_style: Style,
    hi_style: Style,
) -> Vec<Span<'static>> {
    if positions.is_empty() {
        return vec![Span::styled(text.to_string(), base_style)];
    }
    let mut spans = Vec::new();
    let mut buf = String::new();
    let mut cur_hi = false;
    for (idx, ch) in text.chars().enumerate() {
        let is_hi = positions.binary_search(&idx).is_ok();
        if !buf.is_empty() && is_hi != cur_hi {
            spans.push(Span::styled(
                std::mem::take(&mut buf),
                if cur_hi { hi_style } else { base_style },
            ));
        }
        cur_hi = is_hi;
        buf.push(ch);
    }
    if !buf.is_empty() {
        spans.push(Span::styled(
            buf,
            if cur_hi { hi_style } else { base_style },
        ));
    }
    spans
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SpotlightKind {
    Action,
    Setting,
    Server,
    Run,
    Help,
}

impl SpotlightKind {
    fn badge(self) -> &'static str {
        match self {
            SpotlightKind::Action => "ACT",
            SpotlightKind::Setting => "SET",
            SpotlightKind::Server => "SRV",
            SpotlightKind::Run => "RUN",
            SpotlightKind::Help => "HLP",
        }
    }

    fn order(self) -> u8 {
        match self {
            SpotlightKind::Action => 0,
            SpotlightKind::Setting => 1,
            SpotlightKind::Server => 2,
            SpotlightKind::Run => 3,
            SpotlightKind::Help => 4,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SpotlightScope {
    #[default]
    All,
    Action,
    Setting,
    Server,
    Run,
    Help,
}

impl SpotlightScope {
    pub(crate) fn next(self) -> Self {
        match self {
            SpotlightScope::All => SpotlightScope::Action,
            SpotlightScope::Action => SpotlightScope::Setting,
            SpotlightScope::Setting => SpotlightScope::Server,
            SpotlightScope::Server => SpotlightScope::Run,
            SpotlightScope::Run => SpotlightScope::Help,
            SpotlightScope::Help => SpotlightScope::All,
        }
    }

    pub(crate) fn prev(self) -> Self {
        match self {
            SpotlightScope::All => SpotlightScope::Help,
            SpotlightScope::Action => SpotlightScope::All,
            SpotlightScope::Setting => SpotlightScope::Action,
            SpotlightScope::Server => SpotlightScope::Setting,
            SpotlightScope::Run => SpotlightScope::Server,
            SpotlightScope::Help => SpotlightScope::Run,
        }
    }

    fn pill_label(self) -> &'static str {
        match self {
            SpotlightScope::All => "All",
            SpotlightScope::Action => ">Act",
            SpotlightScope::Setting => "Set",
            SpotlightScope::Server => "@Srv",
            SpotlightScope::Run => "#Run",
            SpotlightScope::Help => "?Hlp",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SpotlightAction {
    RunSpeedTest,
    RunBufferbloat,
    CancelTest,
    OpenServers,
    PickFastestServer,
    OpenExport(Option<ExportFormat>),
    TogglePrivacy,
    EditSelectedNote,
    CompareRuns,
    PinCompareBaseline,
    OpenUpdate,
    OpenHelp { tab: u8, query: Option<String> },
    Quit,
    SetTheme(&'static str),
    SetDuration(usize),
    SetHeaderView(TrendsMode),
    SetLiveHeader,
    SetGlyphs(&'static str),
    SetWeight(u8),
    SetUnit(SpeedUnit),
    SelectServer(String),
    OpenRunDetail(i64),
}

impl SpotlightAction {
    /// Configuration/tuning actions apply immediately while keeping Spotlight open
    /// so users can chain multiple tweaks (e.g. theme + weight + privacy + server)
    /// without reopening Spotlight. Navigation, launch, and modal actions close it.
    pub(crate) fn keeps_spotlight_open(&self) -> bool {
        matches!(
            self,
            SpotlightAction::TogglePrivacy
                | SpotlightAction::PinCompareBaseline
                | SpotlightAction::SetTheme(_)
                | SpotlightAction::SetDuration(_)
                | SpotlightAction::SetHeaderView(_)
                | SpotlightAction::SetLiveHeader
                | SpotlightAction::SetGlyphs(_)
                | SpotlightAction::SetWeight(_)
                | SpotlightAction::SetUnit(_)
                | SpotlightAction::SelectServer(_)
                | SpotlightAction::PickFastestServer
        )
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SpotlightEntry {
    pub(crate) kind: SpotlightKind,
    pub(crate) title: String,
    pub(crate) right: String,
    pub(crate) preview: String,
    pub(crate) keywords: String,
    pub(crate) action: SpotlightAction,
    pub(crate) quick_action: bool,
    pub(crate) disabled_reason: Option<&'static str>,
    pub(crate) is_active: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct SpotlightHit {
    pub(crate) entry: SpotlightEntry,
    pub(crate) score: i32,
    pub(crate) title_hl: Vec<usize>,
}

/// Detect Spotlight toggle triggers: `Ctrl+K`, `Ctrl+P`, or `Ctrl+/` (including Unix `0x1f`
/// which crossterm maps to `Ctrl+7`, plus `Ctrl+_` and raw `\x1f`).
pub(crate) fn is_spotlight_trigger(code: KeyCode, modifiers: KeyModifiers) -> bool {
    let ctrl = modifiers.contains(KeyModifiers::CONTROL);
    match code {
        KeyCode::Char('k' | 'K' | 'p' | 'P' | '/' | '_' | '7') if ctrl => true,
        KeyCode::Char('\x1f') => true,
        _ => false,
    }
}

/// Filter and rank Spotlight entries against `query` (supporting `>`, `@`, `#`, `?` prefixes).
pub(crate) fn filter_spotlight_entries(
    entries: Vec<SpotlightEntry>,
    query: &str,
    scope: SpotlightScope,
) -> (SpotlightScope, Vec<SpotlightHit>) {
    let trimmed = query.trim();
    let (effective_scope, include_settings_with_action, clean_q) =
        if let Some(rest) = trimmed.strip_prefix('>') {
            (SpotlightScope::Action, true, rest.trim())
        } else if let Some(rest) = trimmed.strip_prefix('@') {
            (SpotlightScope::Server, false, rest.trim())
        } else if let Some(rest) = trimmed.strip_prefix('#') {
            (SpotlightScope::Run, false, rest.trim())
        } else if let Some(rest) = trimmed.strip_prefix('?') {
            (SpotlightScope::Help, false, rest.trim())
        } else {
            (scope, false, trimmed)
        };

    let matches_scope = |kind: SpotlightKind| -> bool {
        match effective_scope {
            SpotlightScope::All => true,
            SpotlightScope::Action => {
                kind == SpotlightKind::Action
                    || (include_settings_with_action && kind == SpotlightKind::Setting)
            }
            SpotlightScope::Setting => kind == SpotlightKind::Setting,
            SpotlightScope::Server => kind == SpotlightKind::Server,
            SpotlightScope::Run => kind == SpotlightKind::Run,
            SpotlightScope::Help => kind == SpotlightKind::Help,
        }
    };

    if clean_q.is_empty() {
        let mut hits: Vec<SpotlightHit> = entries
            .into_iter()
            .filter(|e| matches_scope(e.kind))
            .filter(|e| effective_scope != SpotlightScope::All || e.quick_action)
            .take(50)
            .map(|entry| SpotlightHit {
                entry,
                score: 0,
                title_hl: Vec::new(),
            })
            .collect();
        if effective_scope == SpotlightScope::All && hits.is_empty() {
            hits.clear();
        }
        return (effective_scope, hits);
    }

    let tokens: Vec<&str> = clean_q.split_whitespace().collect();
    let mut hits: Vec<SpotlightHit> = Vec::new();
    for entry in entries {
        if !matches_scope(entry.kind) {
            continue;
        }
        let disp_title = to_ascii(&entry.title);
        let disp_prev = to_ascii(&entry.preview);
        let mut total_score = 0i32;
        let mut hl_pos: Vec<usize> = Vec::new();
        let mut all_ok = true;
        for tok in &tokens {
            let mt = fuzzy_match_token(&disp_title, tok, true);
            let mp = fuzzy_match_token(&disp_prev, tok, false);
            let mk = fuzzy_match_token(&entry.keywords, tok, true);
            if mt.is_none() && mp.is_none() && mk.is_none() {
                all_ok = false;
                break;
            }
            let best = mt
                .as_ref()
                .map(|(s, _)| s + 40)
                .unwrap_or(0)
                .max(mp.as_ref().map(|(s, _)| *s).unwrap_or(0))
                .max(mk.as_ref().map(|(s, _)| *s + 5).unwrap_or(0));
            total_score += best;
            if let Some((_, pos)) = mt {
                hl_pos.extend(pos);
            }
        }
        if all_ok {
            if entry.is_active {
                total_score += 8;
            }
            if entry.disabled_reason.is_some() {
                total_score -= 30;
            }
            hl_pos.sort_unstable();
            hl_pos.dedup();
            hits.push(SpotlightHit {
                entry,
                score: total_score,
                title_hl: hl_pos,
            });
        }
    }

    hits.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.entry.kind.order().cmp(&b.entry.kind.order()))
    });
    hits.truncate(60);
    (effective_scope, hits)
}

fn truncate_ellipsis(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let ell = if use_unicode() { "…" } else { "..." };
    let ell_len = ell.chars().count();
    if max_chars <= ell_len {
        return s.chars().take(max_chars).collect();
    }
    let prefix: String = s.chars().take(max_chars - ell_len).collect();
    format!("{prefix}{ell}")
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

    f.render_widget(
        Paragraph::new(Line::from(label_spans)),
        Rect::new(x, y, width, 1),
    );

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

/// True when a saved history row came from a `blip --serve` run (or a local/LAN/Tailscale target)
/// so regular internet TUI mode excludes private/loopback speeds from internet charts and averages.
pub(crate) fn is_serve_history_row(row: &HistoryRow, blip_server_ids: &[String]) -> bool {
    row.edge.to_ascii_lowercase().contains("blip --serve")
        || row.isp.to_ascii_lowercase().contains("blip --serve")
        || blip_server_ids
            .iter()
            .any(|id| id.eq_ignore_ascii_case(&row.server))
        || is_local_ip_or_localhost_host(&row.server)
}

/// Scope TUI history rows to the active mode:
/// - In `blip --serve` mode: show only runs for the active server.
/// - In regular internet mode: exclude `blip --serve` / loopback / LAN / VPN-peer runs.
pub(crate) fn filter_history_rows_for_server(
    all_rows: Vec<HistoryRow>,
    active_server: &ServerSpec,
    blip_server_ids: &[String],
) -> Vec<HistoryRow> {
    if active_server.provider == ProviderKind::Blip {
        all_rows
            .into_iter()
            .filter(|r| r.server.eq_ignore_ascii_case(&active_server.id))
            .collect()
    } else {
        all_rows
            .into_iter()
            .filter(|r| !is_serve_history_row(r, blip_server_ids))
            .collect()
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
        download_only: bool,
        privacy: bool,
        no_color: bool,
        theme: String,
        check_updates: bool,
        explicit: ExplicitPrefs,
        server: ServerSpec,
        custom_servers: Vec<CustomServerEntry>,
        initial_note: Option<String>,
    ) -> rusqlite::Result<Self> {
        let pending_note = initial_note
            .as_deref()
            .map(sanitize_run_note)
            .filter(|s| !s.is_empty());
        let store = HistoryStore::open(&db_path)?;
        let all_rows = store.fetch_all().unwrap_or_default();
        let runner = SpeedTestRunner::new();
        let pinned_servers = parse_pinned_servers(store.get_pref("pinned_servers").as_deref());
        let servers_catalog =
            load_server_catalog_with_custom(&default_servers_cache_path(), false, &custom_servers);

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
        let trends_mode = TrendsMode::from_pref(store.get_pref("trends_mode").as_deref());
        let mut glyph_mode: &'static str = if use_unicode() { "unicode" } else { "ascii" };
        if use_unicode() {
            match store.get_pref("glyphs").as_deref() {
                Some("nerd") => {
                    set_unicode(true);
                    set_nerd_font(true);
                    glyph_mode = "nerd";
                }
                Some("ascii") => {
                    set_unicode(false);
                    set_nerd_font(false);
                    glyph_mode = "ascii";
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
        let mut blip_ids: Vec<String> = servers_catalog
            .iter()
            .filter(|s| s.provider == ProviderKind::Blip)
            .map(|s| s.id.clone())
            .collect();
        if server.provider == ProviderKind::Blip
            && !blip_ids
                .iter()
                .any(|id| id.eq_ignore_ascii_case(&server.id))
        {
            blip_ids.push(server.id.clone());
        }
        let rows = filter_history_rows_for_server(all_rows, &server, &blip_ids);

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
        let _ = runner.apply_local_scope_meta(&server);

        // Refresh LibreSpeed server catalog in background
        let (srv_tx, srv_rx) = mpsc::channel();
        let custom_bg = custom_servers.clone();
        std::thread::spawn(move || {
            let list =
                load_server_catalog_with_custom(&default_servers_cache_path(), true, &custom_bg);
            let _ = srv_tx.send(list);
        });

        // Spawn background metadata fetch (skips external /meta for local/LAN/VPN targets)
        let meta_runner = runner.clone();
        let meta_server = server.clone();
        std::thread::spawn(move || {
            meta_runner.fetch_network_meta_for_server(&meta_server);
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

        if let Some(ref note_txt) = pending_note {
            if let Ok(mut st) = runner.state.lock() {
                let preview = if note_txt.chars().count() > 42 {
                    let cut: String = note_txt.chars().take(39).collect();
                    format!("{cut}...")
                } else {
                    note_txt.clone()
                };
                st.status = format!("Ready — note queued for next run: \"{preview}\"");
            }
        }

        let last_db_data_version = store.data_version();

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
            download_only,
            privacy,
            no_color,
            theme,
            trends_mode,
            live_peek_mode: None,
            last_live_run: None,
            prefer_live_on_latest: false,
            modal: ModalKind::None,
            testing: false,
            tick: 0,
            test_rx: None,
            update_rx,
            update_info: None,
            update_prompted: false,
            update_scroll: 0,
            update_show_details: false,
            clipboard_msg: None,
            test_started_at: None,
            check_updates,
            server,
            custom_servers,
            pinned_servers,
            pending_saved_server_id,
            servers_catalog,
            servers_rx: Some(srv_rx),
            server_filter: String::new(),
            server_filtering: false,
            server_trusted_only: false,
            server_sort: ServerSort::Default,
            server_sort_desc: false,
            server_selected_idx: 0,
            server_scroll: 0,
            server_rtts: HashMap::new(),
            server_rtt_rx: None,
            server_rtt_cancel: None,
            server_fastest_rx: None,
            server_modal_msg: None,
            server_form: ServerFormState::default(),
            hist_sort: HistorySort::Id,
            hist_desc: true,
            hist_filter: String::new(),
            hist_filtering: false,
            hist_tab_base: None,
            hist_tab_idx: 0,
            export_format: ExportFormat::Csv,
            export_scope: ExportScope::Visible,
            export_scroll: 0,
            export_md_raw: false,
            export_result: None,
            help_tab: 0,
            help_scroll: 0,
            help_query: String::new(),
            help_searching: false,
            spotlight_query: String::new(),
            spotlight_scope: SpotlightScope::All,
            spotlight_selected: 0,
            spotlight_scroll: 0,
            spotlight_preview_theme: None,
            spotlight_feedback: None,
            glyph_mode,
            text_weight,
            speed_unit,
            live_row: None,
            last_db_data_version,
            last_db_sync_check: Instant::now(),
            pending_delete_id: None,
            pending_note,
            note_edit_run_id: None,
            note_edit_buf: String::new(),
            note_edit_cursor: 0,
            note_edit_error: None,
            note_edit_feedback: None,
            note_edit_return_to_detail: false,
            compare_baseline_id: None,
            compare_a_id: None,
            compare_b_id: None,
            compare_return_to_detail: false,
            compare_cursor: 0,
            compare_scroll: 0,
            compare_feedback: None,
        })
    }

    fn blip_server_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .servers_catalog
            .iter()
            .filter(|s| s.provider == ProviderKind::Blip)
            .map(|s| s.id.clone())
            .collect();
        if self.server.provider == ProviderKind::Blip
            && !ids
                .iter()
                .any(|id| id.eq_ignore_ascii_case(&self.server.id))
        {
            ids.push(self.server.id.clone());
        }
        ids
    }

    fn reload_scoped_rows(&mut self) {
        let all = self.store.fetch_all().unwrap_or_default();
        let ids = self.blip_server_ids();
        self.rows = filter_history_rows_for_server(all, &self.server, &ids);
        self.last_db_data_version = self.store.data_version();
    }

    fn sync_external_history_changes(&mut self) {
        let prev_sig: Vec<(i64, String)> =
            self.rows.iter().map(|r| (r.id, r.note.clone())).collect();
        let prev_vis = self.visible_row_indices();
        let prev_selected_id = prev_vis
            .get(self.selected_idx)
            .and_then(|&idx| self.rows.get(idx))
            .map(|r| r.id);

        self.reload_scoped_rows();

        let new_sig: Vec<(i64, String)> =
            self.rows.iter().map(|r| (r.id, r.note.clone())).collect();
        if new_sig == prev_sig {
            return;
        }

        if let Some(ref last) = self.last_live_run {
            if !self.rows.iter().any(|r| r.id == last.run_id) {
                self.last_live_run = None;
                self.prefer_live_on_latest = false;
            }
        }
        if let Some(base_id) = self.compare_baseline_id {
            if !self.rows.iter().any(|r| r.id == base_id) {
                self.compare_baseline_id = None;
            }
        }
        if self.modal == ModalKind::Compare {
            let a_ok = self
                .compare_a_id
                .is_some_and(|id| self.rows.iter().any(|r| r.id == id));
            let b_ok = self
                .compare_b_id
                .is_some_and(|id| self.rows.iter().any(|r| r.id == id));
            if !a_ok || !b_ok {
                self.compare_a_id = None;
                self.compare_b_id = None;
                self.modal = ModalKind::None;
                if !self.testing {
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = "Compared run was deleted in another session.".to_string();
                    }
                }
            }
        }

        let new_vis_ids: Vec<i64> = self
            .visible_row_indices()
            .into_iter()
            .map(|idx| self.rows[idx].id)
            .collect();
        let (new_idx, detail_deleted) = resolve_external_sync_selection(
            &new_vis_ids,
            prev_selected_id,
            self.selected_idx,
            self.modal == ModalKind::Detail,
            self.hist_sort == HistorySort::Id && self.hist_desc,
        );
        self.selected_idx = new_idx;

        if detail_deleted {
            self.modal = ModalKind::None;
            if !self.testing {
                if let Ok(mut st) = self.runner.state.lock() {
                    if let Some(id) = prev_selected_id {
                        st.status = format!("Run #{id} was deleted in another session.");
                    } else {
                        st.status = "History synced from another session.".to_string();
                    }
                }
            }
        } else if !self.testing {
            if let Ok(mut st) = self.runner.state.lock() {
                st.status = "History synced from another session.".to_string();
            }
        }
    }

    fn apply_selected_server(&mut self, srv: ServerSpec, save_pref: bool) {
        self.server = srv;
        self.pending_saved_server_id = None;
        if save_pref {
            let _ = self.store.set_pref("server", &self.server.id);
        }
        let is_local = self.runner.apply_local_scope_meta(&self.server);
        let need_public_fetch = !is_local
            && self
                .runner
                .state
                .lock()
                .map(|st| st.public_isp.is_empty())
                .unwrap_or(false);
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
                let dl_hint = if self.download_only || self.server.is_download_only() {
                    " [download-only]"
                } else {
                    ""
                };
                st.status = format!(
                    "Server: {} ({}){dl_hint}",
                    self.server.name, self.server.country
                );
            }
        }
        if need_public_fetch {
            let meta_runner = self.runner.clone();
            let meta_server = self.server.clone();
            std::thread::spawn(move || {
                meta_runner.fetch_network_meta_for_server(&meta_server);
            });
        }
        self.reload_scoped_rows();
        self.selected_idx = 0;
        self.scroll_offset = 0;
    }

    fn filtered_servers_owned(&self) -> Vec<ServerSpec> {
        let mut list: Vec<ServerSpec> = filter_and_sort_servers(
            &self.servers_catalog,
            &self.server_filter,
            &self.pinned_servers,
            self.server_trusted_only,
        )
        .into_iter()
        .cloned()
        .collect();
        match self.server_sort {
            ServerSort::Default => {}
            ServerSort::Rtt => {
                let desc = self.server_sort_desc;
                list.sort_by(|a, b| {
                    let key = |s: &ServerSpec| -> (u8, f64) {
                        match self.server_rtts.get(&s.id) {
                            Some(Some(ms)) => (0, if desc { -*ms } else { *ms }),
                            None => (1, 0.0),
                            Some(None) => (2, 0.0),
                        }
                    };
                    let ka = key(a);
                    let kb = key(b);
                    ka.0.cmp(&kb.0)
                        .then_with(|| ka.1.partial_cmp(&kb.1).unwrap_or(std::cmp::Ordering::Equal))
                });
            }
            ServerSort::Country => {
                let desc = self.server_sort_desc;
                list.sort_by(|a, b| {
                    let ord = a
                        .country
                        .to_ascii_lowercase()
                        .cmp(&b.country.to_ascii_lowercase())
                        .then_with(|| {
                            a.name
                                .to_ascii_lowercase()
                                .cmp(&b.name.to_ascii_lowercase())
                        });
                    if desc {
                        ord.reverse()
                    } else {
                        ord
                    }
                });
            }
            ServerSort::Name => {
                let desc = self.server_sort_desc;
                list.sort_by(|a, b| {
                    let ord = a
                        .name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase());
                    if desc {
                        ord.reverse()
                    } else {
                        ord
                    }
                });
            }
        }
        list
    }

    fn stop_server_rtt_probes(&mut self) {
        if let Some(cancel) = self.server_rtt_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.server_rtt_rx = None;
    }

    fn start_server_rtt_probes(&mut self, clear_existing: bool) {
        self.stop_server_rtt_probes();
        if clear_existing {
            self.server_rtts.clear();
        }
        let batch: Vec<ServerSpec> = self
            .filtered_servers_owned()
            .into_iter()
            .take(30)
            .filter(|s| clear_existing || !self.server_rtts.contains_key(&s.id))
            .collect();
        if batch.is_empty() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let rx = spawn_server_rtt_probes(batch, Duration::from_millis(1500), 6, cancel.clone());
        self.server_rtt_cancel = Some(cancel);
        self.server_rtt_rx = Some(rx);
    }

    fn set_server_modal_msg(&mut self, msg: impl Into<String>, is_err: bool) {
        self.server_modal_msg = Some((msg.into(), is_err, Instant::now()));
    }

    fn rebuild_catalog_from_custom(&mut self) {
        let mut rebuilt = custom_entries_to_specs(&self.custom_servers);
        for existing in &self.servers_catalog {
            if existing.trust != TrustTier::Custom && !rebuilt.iter().any(|s| s.id == existing.id) {
                rebuilt.push(existing.clone());
            }
        }
        self.servers_catalog = rebuilt;
    }

    fn find_custom_entry_for_id(&self, id: &str) -> Option<CustomServerEntry> {
        for entry in &self.custom_servers {
            let specs = custom_entries_to_specs(std::slice::from_ref(entry));
            if specs.first().is_some_and(|s| s.id.eq_ignore_ascii_case(id)) {
                return Some(entry.clone());
            }
        }
        None
    }

    fn open_help_modal(&mut self) {
        self.help_scroll = 0;
        self.help_searching = false;
        self.help_query.clear();
        self.modal = ModalKind::Explain;
    }

    fn open_export_modal(&mut self, scope: ExportScope) {
        if self.rows.is_empty() {
            return;
        }
        self.export_scope = scope;
        self.export_scroll = 0;
        self.export_md_raw = false;
        self.export_result = None;
        self.clipboard_msg = None;
        self.modal = ModalKind::Export;
    }

    fn start_fastest_server_probe(&mut self) {
        if self.server_fastest_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let catalog = self.servers_catalog.clone();
        let pinned = self.pinned_servers.clone();
        let user_cc = {
            let c = self.runner.snapshot().user_country;
            if c.is_empty() {
                None
            } else {
                Some(c)
            }
        };
        self.server_fastest_rx = Some(rx);
        self.set_server_modal_msg("Probing fastest verified servers...", false);
        if !self.testing {
            if let Ok(mut st) = self.runner.state.lock() {
                st.status = "Probing fastest verified servers...".to_string();
            }
        }
        std::thread::spawn(move || {
            let opts = FastestOptions {
                include_community: false,
                include_custom: false,
                pinned_ids: pinned,
                user_country: user_cc,
            };
            let res = pick_fastest_server_with_options(&catalog, None, &opts);
            let _ = tx.send(res);
        });
    }

    fn open_spotlight(&mut self) {
        if self.modal == ModalKind::Servers {
            self.stop_server_rtt_probes();
        }
        self.spotlight_query.clear();
        self.spotlight_scope = SpotlightScope::All;
        self.spotlight_selected = 0;
        self.spotlight_scroll = 0;
        self.spotlight_preview_theme = None;
        self.spotlight_feedback = None;
        self.modal = ModalKind::Spotlight;
    }

    fn close_spotlight(&mut self) {
        self.spotlight_preview_theme = None;
        self.spotlight_feedback = None;
        self.modal = ModalKind::None;
    }

    fn build_spotlight_entries(&self) -> Vec<SpotlightEntry> {
        let mut items = Vec::with_capacity(96);
        let test_lock = if self.testing {
            Some("test running")
        } else {
            None
        };
        let empty_hist = if self.rows.is_empty() {
            Some("no history")
        } else {
            None
        };
        let vis_empty = self.visible_row_indices().is_empty();

        // 1. Actions
        if self.testing {
            items.push(SpotlightEntry {
                kind: SpotlightKind::Action,
                title: "Cancel Running Test".to_string(),
                right: "[Esc]".to_string(),
                preview: "Abort the currently running speed or bufferbloat test".to_string(),
                keywords: "stop abort cancel test".to_string(),
                action: SpotlightAction::CancelTest,
                quick_action: true,
                disabled_reason: None,
                is_active: false,
            });
        }
        items.push(SpotlightEntry {
            kind: SpotlightKind::Action,
            title: "Run Speed Test".to_string(),
            right: "[R]".to_string(),
            preview: "Start an adaptive multi-stream download, upload & latency test".to_string(),
            keywords: "start test measure speed benchmark run".to_string(),
            action: SpotlightAction::RunSpeedTest,
            quick_action: !self.testing,
            disabled_reason: test_lock,
            is_active: false,
        });
        items.push(SpotlightEntry {
            kind: SpotlightKind::Action,
            title: "Run Bufferbloat Soak Test".to_string(),
            right: "[B]".to_string(),
            preview: "Run extended loaded-latency soak + LAN gateway diagnosis".to_string(),
            keywords: "bloat soak latency lag gateway diagnosis".to_string(),
            action: SpotlightAction::RunBufferbloat,
            quick_action: !self.testing,
            disabled_reason: test_lock,
            is_active: false,
        });
        items.push(SpotlightEntry {
            kind: SpotlightKind::Action,
            title: "Open Server Picker".to_string(),
            right: "[G]".to_string(),
            preview: "Browse verified 10G/25G registry, probe RTT, pin or add custom URLs"
                .to_string(),
            keywords: "servers registry rtt pin custom node switch".to_string(),
            action: SpotlightAction::OpenServers,
            quick_action: !self.testing,
            disabled_reason: test_lock,
            is_active: false,
        });
        items.push(SpotlightEntry {
            kind: SpotlightKind::Action,
            title: "Pick Fastest Verified Server".to_string(),
            right: "[G] -> F".to_string(),
            preview: "Geo-aware RTT probe across verified servers and switch to lowest latency"
                .to_string(),
            keywords: "fastest auto server rtt probe lowest ping".to_string(),
            action: SpotlightAction::PickFastestServer,
            quick_action: false,
            disabled_reason: test_lock,
            is_active: false,
        });
        items.push(SpotlightEntry {
            kind: SpotlightKind::Action,
            title: "Export History Preview".to_string(),
            right: "[E]".to_string(),
            preview: "Preview CSV, JSON, or rendered Markdown and save or copy to clipboard"
                .to_string(),
            keywords: "export save copy csv json markdown preview".to_string(),
            action: SpotlightAction::OpenExport(None),
            quick_action: !self.rows.is_empty(),
            disabled_reason: empty_hist,
            is_active: false,
        });
        items.push(SpotlightEntry {
            kind: SpotlightKind::Action,
            title: "Export as Markdown (Rendered)".to_string(),
            right: "[E] -> M".to_string(),
            preview: "Open Export Preview directly on the styled Markdown table ([R] for raw)"
                .to_string(),
            keywords: "export markdown md table rendered raw copy".to_string(),
            action: SpotlightAction::OpenExport(Some(ExportFormat::Markdown)),
            quick_action: false,
            disabled_reason: empty_hist,
            is_active: false,
        });
        items.push(SpotlightEntry {
            kind: SpotlightKind::Action,
            title: "Export as CSV".to_string(),
            right: "[E] -> C".to_string(),
            preview: "Open Export Preview directly on CSV format (Excel/Sheets safe)".to_string(),
            keywords: "export csv spreadsheet save copy".to_string(),
            action: SpotlightAction::OpenExport(Some(ExportFormat::Csv)),
            quick_action: false,
            disabled_reason: empty_hist,
            is_active: false,
        });
        items.push(SpotlightEntry {
            kind: SpotlightKind::Action,
            title: "Export as JSON".to_string(),
            right: "[E] -> J".to_string(),
            preview: "Open Export Preview directly on structured JSON format".to_string(),
            keywords: "export json structured api save copy".to_string(),
            action: SpotlightAction::OpenExport(Some(ExportFormat::Json)),
            quick_action: false,
            disabled_reason: empty_hist,
            is_active: false,
        });
        items.push(SpotlightEntry {
            kind: SpotlightKind::Action,
            title: if self.privacy {
                "Disable Privacy Mode".to_string()
            } else {
                "Enable Privacy Mode".to_string()
            },
            right: "[P]".to_string(),
            preview: "Mask public IPv4/IPv6, ISP, location & edge in TUI and exports".to_string(),
            keywords: "privacy mask hide redact screenshot pii".to_string(),
            action: SpotlightAction::TogglePrivacy,
            quick_action: true,
            disabled_reason: None,
            is_active: self.privacy,
        });
        items.push(SpotlightEntry {
            kind: SpotlightKind::Action,
            title: "Add / Edit Note on Selected Run".to_string(),
            right: "[N]".to_string(),
            preview: "Attach or edit a note on the currently highlighted history row".to_string(),
            keywords: "note comment annotate label memo".to_string(),
            action: SpotlightAction::EditSelectedNote,
            quick_action: false,
            disabled_reason: if vis_empty { Some("no run") } else { None },
            is_active: false,
        });
        items.push(SpotlightEntry {
            kind: SpotlightKind::Action,
            title: "Compare Runs (Side-by-Side)".to_string(),
            right: "[X]".to_string(),
            preview: "Compare pinned baseline (or previous run) against the highlighted run"
                .to_string(),
            keywords: "compare diff baseline delta side by side before after".to_string(),
            action: SpotlightAction::CompareRuns,
            quick_action: self.visible_row_indices().len() >= 2,
            disabled_reason: if self.visible_row_indices().len() < 2 {
                Some("need 2+ runs")
            } else {
                None
            },
            is_active: false,
        });
        items.push(SpotlightEntry {
            kind: SpotlightKind::Action,
            title: if self.compare_baseline_id.is_some() {
                "Select / Clear Compare Baseline".to_string()
            } else {
                "Select Run for Side-by-Side Compare".to_string()
            },
            right: "[Space]".to_string(),
            preview: match self.compare_baseline_id {
                Some(id) => format!(
                    "Selected: #{id} — press Space on same row to clear, or on another row to compare"
                ),
                None => "Check the highlighted run as Baseline A, then press Space on another row"
                    .to_string(),
            },
            keywords: "pin baseline compare mark anchor select space".to_string(),
            action: SpotlightAction::PinCompareBaseline,
            quick_action: false,
            disabled_reason: if vis_empty { Some("no run") } else { None },
            is_active: self.compare_baseline_id.is_some(),
        });
        items.push(SpotlightEntry {
            kind: SpotlightKind::Action,
            title: "Updates & Release Highlights".to_string(),
            right: "[U]".to_string(),
            preview: "View friendly release highlights, changelog details, and upgrade command"
                .to_string(),
            keywords: "update upgrade version changelog release notes".to_string(),
            action: SpotlightAction::OpenUpdate,
            quick_action: false,
            disabled_reason: None,
            is_active: false,
        });
        items.push(SpotlightEntry {
            kind: SpotlightKind::Action,
            title: "Open Help & Guide".to_string(),
            right: "[?]".to_string(),
            preview: "Browse Keys, Metrics, and Tips & CLI with in-place tab filtering".to_string(),
            keywords: "help manual shortcuts glossary guide".to_string(),
            action: SpotlightAction::OpenHelp {
                tab: 0,
                query: None,
            },
            quick_action: true,
            disabled_reason: None,
            is_active: false,
        });
        items.push(SpotlightEntry {
            kind: SpotlightKind::Action,
            title: "Quit blip".to_string(),
            right: "[Q]".to_string(),
            preview: "Exit the blip terminal UI".to_string(),
            keywords: "quit exit close".to_string(),
            action: SpotlightAction::Quit,
            quick_action: false,
            disabled_reason: None,
            is_active: false,
        });

        // 2. Settings (all 10 themes, durations, header views, glyphs, weight, units)
        for &name in &THEME_ORDER {
            let active = self.theme == name;
            items.push(SpotlightEntry {
                kind: SpotlightKind::Setting,
                title: format!("Theme: {name}"),
                right: if active {
                    to_ascii("● active")
                } else {
                    "[C] cycle".to_string()
                },
                preview: "Live-preview palette behind Spotlight · Enter saves, Esc reverts"
                    .to_string(),
                keywords: format!("theme color palette appearance {name}"),
                action: SpotlightAction::SetTheme(name),
                quick_action: false,
                disabled_reason: None,
                is_active: active,
            });
        }
        for (idx, preset) in SIZE_PRESETS.iter().enumerate() {
            let active = self.size_idx == idx && self.duration_override.is_none();
            items.push(SpotlightEntry {
                kind: SpotlightKind::Setting,
                title: format!("Test Duration: {}", preset.label),
                right: if active {
                    to_ascii("● active")
                } else {
                    "[S] cycle".to_string()
                },
                preview: "Set per-phase download/upload duration preset (saved to preferences)"
                    .to_string(),
                keywords: format!("duration size seconds phase preset {}", preset.short_label),
                action: SpotlightAction::SetDuration(idx),
                quick_action: false,
                disabled_reason: test_lock,
                is_active: active,
            });
        }
        for (mode, label, kw) in [
            (
                TrendsMode::Health,
                "Link Health",
                "health score grade loss bloat",
            ),
            (
                TrendsMode::Latency,
                "Latency & Jitter",
                "latency ping jitter sparkline",
            ),
            (
                TrendsMode::Speed,
                "Download & Upload",
                "speed throughput sparkline",
            ),
        ] {
            let active = !self.prefer_live_on_latest && self.trends_mode == mode;
            items.push(SpotlightEntry {
                kind: SpotlightKind::Setting,
                title: format!("Header View: {label}"),
                right: if active {
                    to_ascii("● active")
                } else {
                    "[T] cycle".to_string()
                },
                preview: "Switch the top-right header summary box immediately".to_string(),
                keywords: format!("header trend view card {kw}"),
                action: SpotlightAction::SetHeaderView(mode),
                quick_action: false,
                disabled_reason: None,
                is_active: active,
            });
        }
        if self.last_live_run.is_some() || self.testing {
            let active =
                self.prefer_live_on_latest || (self.testing && self.live_peek_mode.is_none());
            items.push(SpotlightEntry {
                kind: SpotlightKind::Setting,
                title: "Header View: Live Quality".to_string(),
                right: if active {
                    to_ascii("● active")
                } else {
                    "[T] cycle".to_string()
                },
                preview: "Show live or latest-run quality summary in the top-right header card"
                    .to_string(),
                keywords: "header trend view card live quality latest".to_string(),
                action: SpotlightAction::SetLiveHeader,
                quick_action: false,
                disabled_reason: None,
                is_active: active,
            });
        }
        for (mode, label, kw) in [
            ("unicode", "Unicode", "unicode default icons"),
            ("nerd", "Nerd Font", "nerd font powerline icons"),
            ("ascii", "ASCII", "ascii plain terminal"),
        ] {
            let active = self.glyph_mode == mode;
            items.push(SpotlightEntry {
                kind: SpotlightKind::Setting,
                title: format!("Glyphs: {label}"),
                right: if active {
                    to_ascii("● active")
                } else {
                    "[Y] cycle".to_string()
                },
                preview: "Switch symbol & border glyph set immediately".to_string(),
                keywords: format!("glyphs symbols icons {kw}"),
                action: SpotlightAction::SetGlyphs(mode),
                quick_action: false,
                disabled_reason: None,
                is_active: active,
            });
        }
        for (w, label, kw) in [
            (0u8, "Crisp (bold)", "crisp bold default"),
            (1u8, "Soft (no bold)", "soft regular"),
            (2u8, "Light (dim muted)", "light dim thin"),
        ] {
            let active = self.text_weight == w;
            items.push(SpotlightEntry {
                kind: SpotlightKind::Setting,
                title: format!("Font Weight: {label}"),
                right: if active {
                    to_ascii("● active")
                } else {
                    "[W] cycle".to_string()
                },
                preview: "Adjust terminal text boldness and contrast".to_string(),
                keywords: format!("font weight text contrast {kw}"),
                action: SpotlightAction::SetWeight(w),
                quick_action: false,
                disabled_reason: None,
                is_active: active,
            });
        }
        for (unit, label, kw) in [
            (
                SpeedUnit::Auto,
                "Auto (Kbps / Mbps / Gbps)",
                "auto gbps kbps scaling",
            ),
            (SpeedUnit::Mbps, "Mbps (fixed)", "mbps fixed"),
        ] {
            let active = self.speed_unit == unit;
            items.push(SpotlightEntry {
                kind: SpotlightKind::Setting,
                title: format!("Speed Units: {label}"),
                right: if active {
                    to_ascii("● active")
                } else {
                    "[M] toggle".to_string()
                },
                preview: "Toggle between adaptive Auto units and fixed Mbps display".to_string(),
                keywords: format!("units speed format {kw}"),
                action: SpotlightAction::SetUnit(unit),
                quick_action: false,
                disabled_reason: None,
                is_active: active,
            });
        }

        // 3. Servers (pinned first, then catalog order)
        let mut srv_indices: Vec<usize> = (0..self.servers_catalog.len()).collect();
        srv_indices.sort_by_key(|&i| {
            let s = &self.servers_catalog[i];
            let active_rank = u8::from(s.id != self.server.id);
            let pin_rank = u8::from(!is_server_pinned(&self.pinned_servers, &s.id));
            (active_rank, pin_rank, i)
        });
        for i in srv_indices {
            let s = &self.servers_catalog[i];
            let active = s.id == self.server.id;
            let pinned = is_server_pinned(&self.pinned_servers, &s.id);
            let pin_pfx = if pinned {
                if use_unicode() {
                    "★ "
                } else {
                    "* "
                }
            } else {
                ""
            };
            let cap = s.capacity.as_deref().unwrap_or(match s.trust {
                TrustTier::Verified => "Verified",
                TrustTier::Custom => "Custom",
                TrustTier::Community => "Community",
            });
            let rtt_str = self
                .server_rtts
                .get(&s.id)
                .and_then(|v| *v)
                .map(|ms| format!("{ms:.0} ms"));
            let right = match (active, rtt_str.as_deref()) {
                (true, Some(r)) => to_ascii(&format!("● active · {r}")),
                (true, None) => to_ascii("● active"),
                (false, Some(r)) => to_ascii(&format!("{cap} · {r}")),
                (false, None) => cap.to_string(),
            };
            let trust_lbl = match s.trust {
                TrustTier::Verified => "Verified registry",
                TrustTier::Custom => "Custom server",
                TrustTier::Community => "Community mirror",
            };
            let loc = if s.location.is_empty() {
                s.country.as_str()
            } else {
                s.location.as_str()
            };
            items.push(SpotlightEntry {
                kind: SpotlightKind::Server,
                title: format!("{pin_pfx}{}", s.name),
                right,
                preview: to_ascii(&format!("{loc} · {trust_lbl} · Enter switches server")),
                keywords: format!(
                    "server node {} {} {} {} {}",
                    s.id, s.name, s.location, s.country, cap
                ),
                action: SpotlightAction::SelectServer(s.id.clone()),
                quick_action: false,
                disabled_reason: test_lock,
                is_active: active,
            });
        }

        // 4. History Runs (newest first, capped to 200 most recent for instant typing)
        let mut run_indices: Vec<usize> = (0..self.rows.len()).collect();
        run_indices.sort_by(|&a, &b| self.rows[b].id.cmp(&self.rows[a].id));
        for idx in run_indices.into_iter().take(200) {
            let r = &self.rows[idx];
            let (dn, du) = format_speed_parts(r.download_mbps, self.speed_unit, true);
            let (un, uu) = format_speed_parts(r.upload_mbps, self.speed_unit, true);
            let grade = r.bufferbloat_grade.as_deref().unwrap_or("-");
            let note_part = if r.note.is_empty() {
                String::new()
            } else {
                format!(" · \"{}\"", r.note)
            };
            let title = to_ascii(&format!(
                "#{} · {dn}{du}↓ {un}{uu}↑ · {grade}{note_part}",
                r.id
            ));
            let date_short: String = r.tested_at.chars().take(16).collect();
            let (preview, keywords) = if self.privacy {
                (
                    to_ascii(&format!(
                        "Server: {MASK_VISUAL_SHORT} · Ping: {:.1} ms · Enter opens Run Details",
                        r.ping_ms
                    )),
                    format!("run history #{} {} {} {}", r.id, r.id, grade, r.note),
                )
            } else {
                let srv = if r.server.is_empty() {
                    "Cloudflare"
                } else {
                    r.server.as_str()
                };
                (
                    to_ascii(&format!(
                        "Server: {srv} · ISP: {} · Ping: {:.1} ms · Enter opens Run Details",
                        r.isp, r.ping_ms
                    )),
                    format!(
                        "run history #{} {} {} {} {} {} {} {}",
                        r.id, r.id, grade, r.note, srv, r.isp, r.location, r.edge
                    ),
                )
            };
            items.push(SpotlightEntry {
                kind: SpotlightKind::Run,
                title,
                right: date_short,
                preview,
                keywords,
                action: SpotlightAction::OpenRunDetail(r.id),
                quick_action: false,
                disabled_reason: None,
                is_active: false,
            });
        }

        // 5. Help & Glossary (reuses structured HELP_* specs directly)
        for h in HELP_METRIC_ROWS.iter().chain(HELP_SUITABILITY_ROWS.iter()) {
            items.push(SpotlightEntry {
                kind: SpotlightKind::Help,
                title: h.col1.to_string(),
                right: "Metrics [?]".to_string(),
                preview: to_ascii(h.col2),
                keywords: format!("help glossary metric {} {}", h.col1, h.keywords),
                action: SpotlightAction::OpenHelp {
                    tab: 1,
                    query: Some(h.col1.to_string()),
                },
                quick_action: false,
                disabled_reason: None,
                is_active: false,
            });
        }
        for h in HELP_CLI_ROWS.iter().chain(HELP_PRIVACY_ROWS.iter()) {
            items.push(SpotlightEntry {
                kind: SpotlightKind::Help,
                title: h.col1.to_string(),
                right: "Tips & CLI [?]".to_string(),
                preview: to_ascii(h.col2),
                keywords: format!("help cli flag tips {} {}", h.col1, h.keywords),
                action: SpotlightAction::OpenHelp {
                    tab: 2,
                    query: Some(h.col1.to_string()),
                },
                quick_action: false,
                disabled_reason: None,
                is_active: false,
            });
        }

        items
    }

    fn spotlight_results(&self) -> (SpotlightScope, Vec<SpotlightHit>) {
        filter_spotlight_entries(
            self.build_spotlight_entries(),
            &self.spotlight_query,
            self.spotlight_scope,
        )
    }

    fn sync_spotlight_preview_theme(&mut self) {
        if self.modal != ModalKind::Spotlight {
            self.spotlight_preview_theme = None;
            return;
        }
        let (_, hits) = self.spotlight_results();
        if hits.is_empty() {
            self.spotlight_selected = 0;
            self.spotlight_scroll = 0;
            self.spotlight_preview_theme = None;
            return;
        }
        if self.spotlight_selected >= hits.len() {
            self.spotlight_selected = hits.len() - 1;
        }
        if let Some(hit) = hits.get(self.spotlight_selected) {
            if let SpotlightAction::SetTheme(name) = hit.entry.action {
                self.spotlight_preview_theme = Some(name.to_string());
                return;
            }
        }
        self.spotlight_preview_theme = None;
    }

    fn execute_spotlight_action(&mut self, action: SpotlightAction) -> bool {
        let stay_open = action.keeps_spotlight_open();
        let follow_action = if stay_open {
            Some(action.clone())
        } else {
            None
        };
        self.spotlight_preview_theme = None;
        if !stay_open {
            self.spotlight_feedback = None;
            self.modal = ModalKind::None;
        }
        match action {
            SpotlightAction::RunSpeedTest => {
                self.start_test();
            }
            SpotlightAction::RunBufferbloat => {
                self.start_test_mode(true);
            }
            SpotlightAction::CancelTest => {
                if self.testing {
                    self.runner.cancel();
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = "Cancelling test...".to_string();
                    }
                }
            }
            SpotlightAction::OpenServers => {
                if !self.testing {
                    self.server_filter.clear();
                    self.server_filtering = false;
                    self.server_scroll = 0;
                    let visible = self.filtered_servers_owned();
                    self.server_selected_idx = visible
                        .iter()
                        .position(|s| s.id == self.server.id)
                        .unwrap_or(0);
                    self.modal = ModalKind::Servers;
                    self.start_server_rtt_probes(false);
                }
            }
            SpotlightAction::PickFastestServer => {
                if !self.testing {
                    self.start_fastest_server_probe();
                    self.spotlight_feedback =
                        Some(("Probing fastest verified servers...".to_string(), true));
                }
            }
            SpotlightAction::OpenExport(fmt) => {
                self.open_export_modal(ExportScope::Visible);
                if let Some(f) = fmt {
                    self.export_format = f;
                }
            }
            SpotlightAction::TogglePrivacy => {
                self.privacy = !self.privacy;
                let _ = self
                    .store
                    .set_pref("privacy", if self.privacy { "true" } else { "false" });
                let msg = if self.privacy {
                    "Privacy Mode ON (PII masked)"
                } else {
                    "Privacy Mode OFF"
                };
                self.spotlight_feedback = Some((msg.to_string(), true));
                if !self.testing {
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = msg.to_string();
                    }
                }
            }
            SpotlightAction::EditSelectedNote => {
                self.open_note_modal(false);
            }
            SpotlightAction::CompareRuns => {
                self.open_compare_modal(false);
            }
            SpotlightAction::PinCompareBaseline => {
                if let Some(msg) = self.handle_compare_space(false) {
                    if self.modal == ModalKind::Compare {
                        self.spotlight_feedback = None;
                    } else {
                        self.spotlight_feedback = Some((msg, true));
                    }
                }
            }
            SpotlightAction::OpenUpdate => {
                let needs_fetch = self.update_info.as_ref().is_none_or(|i| i.latest.is_none());
                if self.check_updates && needs_fetch && self.update_rx.is_none() {
                    let (tx, rx) = mpsc::channel();
                    std::thread::spawn(move || {
                        let info = check_for_update(true, true, &default_update_cache_path(), None);
                        let _ = tx.send(info);
                    });
                    self.update_rx = Some(rx);
                }
                self.update_scroll = 0;
                self.update_show_details = false;
                self.clipboard_msg = None;
                self.modal = ModalKind::Update;
            }
            SpotlightAction::OpenHelp { tab, query } => {
                self.help_tab = tab;
                self.help_scroll = 0;
                self.help_searching = false;
                self.help_query = query.unwrap_or_default();
                self.modal = ModalKind::Explain;
            }
            SpotlightAction::Quit => return true,
            SpotlightAction::SetTheme(name) => {
                self.theme = name.to_string();
                let _ = self.store.set_pref("theme", &self.theme);
                self.spotlight_feedback = Some((format!("Saved theme: {}", self.theme), true));
                if !self.testing {
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = format!("Theme: {}", self.theme);
                    }
                }
            }
            SpotlightAction::SetDuration(idx) => {
                if !self.testing && idx < SIZE_PRESETS.len() {
                    self.size_idx = idx;
                    self.duration_override = None;
                    let p = SIZE_PRESETS[idx];
                    let _ = self.store.set_pref("size", &p.compat_mb.to_string());
                    let msg = to_ascii(&format!("Test duration set to {}", p.label));
                    self.spotlight_feedback = Some((msg.clone(), true));
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = msg;
                    }
                }
            }
            SpotlightAction::SetHeaderView(mode) => {
                let lbl = match mode {
                    TrendsMode::Health => "Link Health",
                    TrendsMode::Latency => "Latency & Jitter",
                    TrendsMode::Speed => "Download & Upload",
                };
                if self.testing {
                    self.live_peek_mode = Some(mode);
                } else {
                    self.prefer_live_on_latest = false;
                    self.trends_mode = mode;
                    let _ = self.store.set_pref("trends_mode", mode.as_pref());
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = format!("Header view: {lbl}");
                    }
                }
                self.spotlight_feedback = Some((format!("Header view: {lbl}"), true));
            }
            SpotlightAction::SetLiveHeader => {
                if self.testing {
                    self.live_peek_mode = None;
                } else {
                    self.prefer_live_on_latest = true;
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = "Header view: Live Quality (latest run)".to_string();
                    }
                }
                self.spotlight_feedback = Some(("Header view: Live Quality".to_string(), true));
            }
            SpotlightAction::SetGlyphs(mode) => {
                match mode {
                    "nerd" => {
                        set_unicode(true);
                        set_nerd_font(true);
                    }
                    "ascii" => {
                        set_unicode(false);
                        set_nerd_font(false);
                    }
                    _ => {
                        set_unicode(true);
                        set_nerd_font(false);
                    }
                }
                self.glyph_mode = mode;
                let _ = self.store.set_pref("glyphs", mode);
                let msg = match mode {
                    "nerd" => "Glyphs: Nerd Font",
                    "ascii" => "Glyphs: ASCII",
                    _ => "Glyphs: Unicode",
                };
                self.spotlight_feedback = Some((msg.to_string(), true));
                if !self.testing {
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = msg.to_string();
                    }
                }
            }
            SpotlightAction::SetWeight(w) => {
                self.text_weight = w.min(2);
                let pref = match self.text_weight {
                    1 => "soft",
                    2 => "light",
                    _ => "crisp",
                };
                let _ = self.store.set_pref("text_weight", pref);
                let msg = match self.text_weight {
                    1 => "Font weight: Soft (no bold)",
                    2 => "Font weight: Light (dim muted)",
                    _ => "Font weight: Crisp (bold)",
                };
                self.spotlight_feedback = Some((msg.to_string(), true));
                if !self.testing {
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = msg.to_string();
                    }
                }
            }
            SpotlightAction::SetUnit(unit) => {
                self.speed_unit = unit;
                let _ = self.store.set_pref("speed_unit", unit.as_str());
                let msg = match unit {
                    SpeedUnit::Auto => "Speed units: Auto (Kbps / Mbps / Gbps)",
                    SpeedUnit::Mbps => "Speed units: Mbps (fixed)",
                };
                self.spotlight_feedback = Some((msg.to_string(), true));
                if !self.testing {
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = msg.to_string();
                    }
                }
            }
            SpotlightAction::SelectServer(id) => {
                if !self.testing {
                    if let Some(srv) = self.servers_catalog.iter().find(|s| s.id == id).cloned() {
                        let name = srv.name.clone();
                        self.apply_selected_server(srv, true);
                        self.spotlight_feedback = Some((format!("Active server: {name}"), true));
                    }
                }
            }
            SpotlightAction::OpenRunDetail(run_id) => {
                let mut vis = self.visible_row_indices();
                if !vis.iter().any(|&idx| self.rows[idx].id == run_id) {
                    self.hist_filter.clear();
                    self.hist_filtering = false;
                    vis = self.visible_row_indices();
                }
                if let Some(pos) = vis.iter().position(|&idx| self.rows[idx].id == run_id) {
                    self.selected_idx = pos;
                    self.modal = ModalKind::Detail;
                }
            }
        }
        if let Some(target_action) = follow_action {
            let (_, hits) = self.spotlight_results();
            if let Some(pos) = hits.iter().position(|h| h.entry.action == target_action) {
                self.spotlight_selected = pos;
            }
            self.sync_spotlight_preview_theme();
        }
        false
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
                        "mb" | "size" => format!("{:.0}/{:.0}", r.down_mb, r.up_mb).contains(val),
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
                        "note" | "comment" => {
                            if val == "*" {
                                !r.note.trim().is_empty()
                            } else {
                                r.note.to_lowercase().contains(val)
                            }
                        }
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
                    || r.note.to_lowercase().contains(&q)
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
        self.live_peek_mode = None;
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
            st.live_ping_samples.clear();
            st.live_loaded_lat_samples.clear();
            st.live_run_loaded_samples.clear();
            st.live_idle_ping_ms = None;
            st.live_loaded_bloat_ms = None;
            st.live_active_streams = 0;
            st.live_phase_mb = 0.0;
            st.live_phase_remaining_secs = 0.0;
            st.live_ping_done = 0;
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
            download_only: self.download_only || self.server.is_download_only(),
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
                self.live_peek_mode = None;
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
                            ip_v6: (!st_snap.ipv6.is_empty()).then(|| st_snap.ipv6.clone()),
                            note: self.pending_note.take(),
                            down_min_mbps: r.down_min_mbps,
                            down_max_mbps: r.down_max_mbps,
                            up_min_mbps: if r.download_only { None } else { r.up_min_mbps },
                            up_max_mbps: if r.download_only { None } else { r.up_max_mbps },
                            download_stream_count: r.down_streams,
                            upload_stream_count: if r.download_only { None } else { r.up_streams },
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
                        self.reload_scoped_rows();
                        self.live_row = None;
                        self.hist_sort = HistorySort::Id;
                        self.hist_desc = true;
                        self.selected_idx = 0;
                        self.scroll_offset = 0;
                        if let Some(saved_id) = self.rows.first().map(|row| row.id) {
                            let samples = if !st_snap.live_run_loaded_samples.is_empty() {
                                st_snap.live_run_loaded_samples.clone()
                            } else {
                                st_snap.live_loaded_lat_samples.clone()
                            };
                            self.last_live_run = Some(LastLiveSummary {
                                run_id: saved_id,
                                loaded_samples: samples,
                                bloat_ms: score.as_ref().map(|b| b.basis_ms),
                                grade: score.as_ref().map(|b| b.grade),
                                loss_pct: r.packet_loss_pct,
                                loss_source: r.loss_source.clone(),
                                down_streams: r.down_streams,
                                up_streams: r.up_streams,
                                down_mb: r.actual_down_mb,
                                up_mb: r.actual_up_mb,
                                download_only: r.download_only,
                                total_secs: r.timings.down_elapsed_s + r.timings.up_elapsed_s,
                            });
                            self.prefer_live_on_latest = true;
                        }

                        let mut done_status = if let Some(ref sc) = score {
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
                        if r.download_only {
                            done_status.push_str(&to_ascii(" · DL-only"));
                        }
                        if let Some(cap_mb) = r.auto_stretched_cap_mb {
                            done_status
                                .push_str(&to_ascii(&format!(" · Cap {cap_mb} MB (--max-bytes)")));
                        }

                        let mut st = self.runner.state.lock().unwrap();
                        st.phase = TestPhase::Done;
                        st.progress = 1.0;
                        st.ping_val = format!("{:.1}", r.ping_ms);
                        st.down_val = format!("{:.2}", r.down_mbps);
                        st.up_val = if r.download_only {
                            "--".to_string()
                        } else {
                            format!("{:.2}", r.up_mbps)
                        };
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
                if self.modal == ModalKind::Servers {
                    self.start_server_rtt_probes(true);
                }
            }
        }

        if let Some(ref rx) = self.server_rtt_rx {
            let mut disconnected = false;
            loop {
                match rx.try_recv() {
                    Ok((id, rtt)) => {
                        self.server_rtts.insert(id, rtt);
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
            if disconnected {
                self.server_rtt_rx = None;
                self.server_rtt_cancel = None;
            }
        }

        if let Some(ref rx) = self.server_fastest_rx {
            if let Ok((winner, ranked)) = rx.try_recv() {
                self.server_fastest_rx = None;
                for (id, ms) in &ranked {
                    self.server_rtts.insert(id.clone(), Some(*ms));
                }
                let msg = if let Some((_, ms)) = ranked.first() {
                    format!(
                        "Fastest: {} ({ms:.1} ms across {} nodes)",
                        winner.name,
                        ranked.len()
                    )
                } else {
                    format!("Fastest fallback: {} (probes unavailable)", winner.name)
                };
                self.apply_selected_server(winner.clone(), true);
                let visible = self.filtered_servers_owned();
                if let Some(pos) = visible.iter().position(|s| s.id == winner.id) {
                    self.server_selected_idx = pos;
                }
                self.set_server_modal_msg(msg.clone(), false);
                if self.modal == ModalKind::Spotlight {
                    self.spotlight_feedback = Some((msg.clone(), true));
                }
                if !self.testing {
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = to_ascii(&msg);
                    }
                }
            }
        }

        if let Some(ref rx) = self.server_form.probe_rx {
            if let Ok((detected, rtt)) = rx.try_recv() {
                self.server_form.probe_rx = None;
                if self.server_form.kind_idx == 0 {
                    self.server_form.kind_idx = match detected {
                        ProviderKind::StaticHttp | ProviderKind::Cloudflare => 1,
                        ProviderKind::LibreSpeed => 2,
                        ProviderKind::Blip => 3,
                    };
                }
                match rtt {
                    Some(ms) => {
                        self.server_form.probe_status = Some((
                            format!("Reachable ({ms:.1} ms · {})", detected.label()),
                            true,
                        ));
                    }
                    None => {
                        self.server_form.probe_status = Some((
                            format!("Unreachable (detected kind: {})", detected.label()),
                            false,
                        ));
                    }
                }
            }
        }

        if let Some((_, _, at)) = self.server_modal_msg {
            if at.elapsed() > Duration::from_secs(4) {
                self.server_modal_msg = None;
            }
        }

        if !self.testing
            && matches!(self.modal, ModalKind::None | ModalKind::Detail)
            && self.last_db_sync_check.elapsed() >= Duration::from_millis(1500)
        {
            self.last_db_sync_check = Instant::now();
            if let Some(ver) = self.store.data_version() {
                if self.last_db_data_version != Some(ver) {
                    self.sync_external_history_changes();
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
        if is_spotlight_trigger(code, modifiers) {
            if self.modal == ModalKind::Spotlight {
                self.close_spotlight();
                return false;
            }
            let in_text_or_confirm = self.hist_filtering
                || matches!(
                    self.modal,
                    ModalKind::EditNote | ModalKind::ServerForm | ModalKind::ConfirmDelete
                )
                || (self.modal == ModalKind::Explain && self.help_searching)
                || (self.modal == ModalKind::Servers && self.server_filtering);
            if !in_text_or_confirm {
                self.open_spotlight();
                return false;
            }
        }

        if self.modal == ModalKind::Spotlight {
            match code {
                KeyCode::Esc => {
                    self.close_spotlight();
                }
                KeyCode::Enter => {
                    let (_, hits) = self.spotlight_results();
                    if let Some(hit) = hits.get(self.spotlight_selected) {
                        if hit.entry.disabled_reason.is_none() {
                            return self.execute_spotlight_action(hit.entry.action.clone());
                        }
                    }
                }
                KeyCode::Up => {
                    let (_, hits) = self.spotlight_results();
                    if !hits.is_empty() {
                        self.spotlight_selected = if self.spotlight_selected == 0 {
                            hits.len() - 1
                        } else {
                            self.spotlight_selected - 1
                        };
                    }
                    self.spotlight_feedback = None;
                    self.sync_spotlight_preview_theme();
                }
                KeyCode::Down => {
                    let (_, hits) = self.spotlight_results();
                    if !hits.is_empty() {
                        self.spotlight_selected = (self.spotlight_selected + 1) % hits.len();
                    }
                    self.spotlight_feedback = None;
                    self.sync_spotlight_preview_theme();
                }
                KeyCode::PageUp => {
                    self.spotlight_selected = self.spotlight_selected.saturating_sub(6);
                    self.spotlight_feedback = None;
                    self.sync_spotlight_preview_theme();
                }
                KeyCode::PageDown => {
                    let (_, hits) = self.spotlight_results();
                    if !hits.is_empty() {
                        self.spotlight_selected = (self.spotlight_selected + 6).min(hits.len() - 1);
                    }
                    self.spotlight_feedback = None;
                    self.sync_spotlight_preview_theme();
                }
                KeyCode::Home => {
                    self.spotlight_selected = 0;
                    self.spotlight_scroll = 0;
                    self.spotlight_feedback = None;
                    self.sync_spotlight_preview_theme();
                }
                KeyCode::End => {
                    let (_, hits) = self.spotlight_results();
                    if !hits.is_empty() {
                        self.spotlight_selected = hits.len() - 1;
                    }
                    self.spotlight_feedback = None;
                    self.sync_spotlight_preview_theme();
                }
                KeyCode::Tab => {
                    self.spotlight_scope = self.spotlight_scope.next();
                    if self
                        .spotlight_query
                        .trim_start()
                        .starts_with(['>', '@', '#', '?'])
                    {
                        let rest = self.spotlight_query.trim_start()[1..]
                            .trim_start()
                            .to_string();
                        self.spotlight_query = rest;
                    }
                    self.spotlight_selected = 0;
                    self.spotlight_scroll = 0;
                    self.spotlight_feedback = None;
                    self.sync_spotlight_preview_theme();
                }
                KeyCode::BackTab => {
                    self.spotlight_scope = self.spotlight_scope.prev();
                    if self
                        .spotlight_query
                        .trim_start()
                        .starts_with(['>', '@', '#', '?'])
                    {
                        let rest = self.spotlight_query.trim_start()[1..]
                            .trim_start()
                            .to_string();
                        self.spotlight_query = rest;
                    }
                    self.spotlight_selected = 0;
                    self.spotlight_scroll = 0;
                    self.spotlight_feedback = None;
                    self.sync_spotlight_preview_theme();
                }
                KeyCode::Char('u' | 'U') if modifiers.contains(KeyModifiers::CONTROL) => {
                    self.spotlight_query.clear();
                    self.spotlight_selected = 0;
                    self.spotlight_scroll = 0;
                    self.spotlight_feedback = None;
                    self.sync_spotlight_preview_theme();
                }
                KeyCode::Backspace => {
                    self.spotlight_query.pop();
                    self.spotlight_selected = 0;
                    self.spotlight_scroll = 0;
                    self.spotlight_feedback = None;
                    self.sync_spotlight_preview_theme();
                }
                KeyCode::Char(c)
                    if !c.is_control()
                        && !modifiers.contains(KeyModifiers::CONTROL)
                        && self.spotlight_query.chars().count() < 64 =>
                {
                    self.spotlight_query.push(c);
                    self.spotlight_selected = 0;
                    self.spotlight_scroll = 0;
                    self.spotlight_feedback = None;
                    self.sync_spotlight_preview_theme();
                }
                _ => {}
            }
            return false;
        }

        let is_ctrl_f =
            modifiers.contains(KeyModifiers::CONTROL) && matches!(code, KeyCode::Char('f' | 'F'));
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
                        let status = match self.store.delete(id) {
                            Ok(true) => format!("Deleted run #{id} from history."),
                            Ok(false) => format!("Run #{id} was already deleted."),
                            Err(_) => format!("Could not delete run #{id}."),
                        };
                        if self.last_live_run.as_ref().is_some_and(|l| l.run_id == id) {
                            self.last_live_run = None;
                            self.prefer_live_on_latest = false;
                        }
                        if self.compare_baseline_id == Some(id) {
                            self.compare_baseline_id = None;
                        }
                        self.reload_scoped_rows();
                        let new_len = self.visible_row_indices().len();
                        if self.selected_idx >= new_len {
                            self.selected_idx = new_len.saturating_sub(1);
                        }
                        if !self.testing {
                            if let Ok(mut st) = self.runner.state.lock() {
                                st.status = status;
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
                    self.open_help_modal();
                }
                KeyCode::Char('e' | 'E') => {
                    self.open_export_modal(ExportScope::Selected);
                }
                KeyCode::Char('n' | 'N') => {
                    self.open_note_modal(true);
                }
                KeyCode::Char('x' | 'X') => {
                    self.open_compare_modal(true);
                }
                KeyCode::Char(' ') => {
                    self.handle_compare_space(true);
                }
                _ => {}
            }
            return false;
        }

        if self.modal == ModalKind::Compare {
            match code {
                KeyCode::Esc | KeyCode::Char('q' | 'Q' | 'x' | 'X') => {
                    self.close_compare_modal();
                }
                KeyCode::Left => {
                    if let (Some(a_id), Some(b_id)) = (self.compare_a_id, self.compare_b_id) {
                        let vis_ids: Vec<i64> = self
                            .visible_row_indices()
                            .into_iter()
                            .map(|i| self.rows[i].id)
                            .collect();
                        if let Some(next_b) = step_compare_target(&vis_ids, a_id, b_id, false) {
                            if next_b != b_id {
                                self.compare_b_id = Some(next_b);
                                self.compare_cursor = 0;
                                self.compare_scroll = 0;
                                self.compare_feedback = None;
                            }
                        }
                    }
                }
                KeyCode::Right => {
                    if let (Some(a_id), Some(b_id)) = (self.compare_a_id, self.compare_b_id) {
                        let vis_ids: Vec<i64> = self
                            .visible_row_indices()
                            .into_iter()
                            .map(|i| self.rows[i].id)
                            .collect();
                        if let Some(next_b) = step_compare_target(&vis_ids, a_id, b_id, true) {
                            if next_b != b_id {
                                self.compare_b_id = Some(next_b);
                                self.compare_cursor = 0;
                                self.compare_scroll = 0;
                                self.compare_feedback = None;
                            }
                        }
                    }
                }
                KeyCode::Up | KeyCode::Char('k' | 'K') => {
                    self.compare_cursor = self.compare_cursor.saturating_sub(1);
                }
                KeyCode::Down | KeyCode::Char('j' | 'J') => {
                    self.compare_cursor = self.compare_cursor.saturating_add(1);
                }
                KeyCode::PageUp => {
                    self.compare_cursor = self.compare_cursor.saturating_sub(6);
                }
                KeyCode::PageDown => {
                    self.compare_cursor = self.compare_cursor.saturating_add(6);
                }
                KeyCode::Home => {
                    self.compare_cursor = 0;
                    self.compare_scroll = 0;
                }
                KeyCode::End => {
                    self.compare_cursor = usize::MAX;
                }
                KeyCode::Char('s' | 'S') => {
                    std::mem::swap(&mut self.compare_a_id, &mut self.compare_b_id);
                    self.compare_cursor = 0;
                    self.compare_scroll = 0;
                    self.compare_feedback = None;
                }
                KeyCode::Char('p' | 'P') => {
                    self.privacy = !self.privacy;
                    let _ = self
                        .store
                        .set_pref("privacy", if self.privacy { "true" } else { "false" });
                    self.compare_feedback = None;
                }
                KeyCode::Char('y' | 'Y' | 'c' | 'C') => {
                    if let (Some(a), Some(b)) = (
                        self.compare_a_id
                            .and_then(|id| self.rows.iter().find(|r| r.id == id)),
                        self.compare_b_id
                            .and_then(|id| self.rows.iter().find(|r| r.id == id)),
                    ) {
                        let report = build_comparison(a, b, self.privacy, self.speed_unit);
                        let md = render_compare_markdown(&report);
                        let ok = copy_to_clipboard(&md);
                        let msg = if ok {
                            "Copied Markdown comparison to clipboard".to_string()
                        } else {
                            "Clipboard unavailable (use `blip --compare --md`)".to_string()
                        };
                        self.compare_feedback = Some((msg, ok, Instant::now()));
                    }
                }
                KeyCode::Char('?') => {
                    self.open_help_modal();
                }
                _ => {}
            }
            return false;
        }

        if self.modal == ModalKind::EditNote {
            match code {
                KeyCode::Esc => {
                    let was_missing = self.note_edit_error == Some(NoteSaveError::MissingRun);
                    self.note_edit_run_id = None;
                    self.note_edit_buf.clear();
                    self.note_edit_cursor = 0;
                    self.note_edit_error = None;
                    self.note_edit_feedback = None;
                    self.modal = if was_missing {
                        self.reload_scoped_rows();
                        let count = self.visible_row_indices().len();
                        self.selected_idx = self.selected_idx.min(count.saturating_sub(1));
                        ModalKind::None
                    } else if self.note_edit_return_to_detail {
                        ModalKind::Detail
                    } else {
                        ModalKind::None
                    };
                }
                KeyCode::Enter => {
                    if let Some(run_id) = self.note_edit_run_id {
                        let status = match save_note_draft(&self.store, run_id, &self.note_edit_buf)
                        {
                            Ok(status) => status,
                            Err(error) => {
                                self.note_edit_error = Some(error);
                                self.note_edit_feedback = None;
                                return false;
                            }
                        };
                        self.note_edit_run_id = None;
                        self.note_edit_error = None;
                        self.note_edit_feedback = None;
                        self.reload_scoped_rows();
                        let vis = self.visible_row_indices();
                        if let Some(pos) = vis.iter().position(|&idx| self.rows[idx].id == run_id) {
                            self.selected_idx = pos;
                        } else if self.selected_idx >= vis.len() && !vis.is_empty() {
                            self.selected_idx = vis.len() - 1;
                        }
                        if !self.testing {
                            if let Ok(mut st) = self.runner.state.lock() {
                                st.status = status;
                            }
                        }
                    }
                    self.note_edit_buf.clear();
                    self.note_edit_cursor = 0;
                    self.modal = if self.note_edit_return_to_detail {
                        ModalKind::Detail
                    } else {
                        ModalKind::None
                    };
                }
                KeyCode::Char('y' | 'Y') if modifiers.contains(KeyModifiers::CONTROL) => {
                    if self.note_edit_buf.is_empty() {
                        self.note_edit_feedback = Some(("Nothing to copy".to_string(), false));
                    } else if copy_to_clipboard(&self.note_edit_buf) {
                        let msg = if self.note_edit_error == Some(NoteSaveError::MissingRun) {
                            "Copied note. Press Esc to close"
                        } else {
                            "Copied note to clipboard"
                        };
                        self.note_edit_feedback = Some((msg.to_string(), true));
                    } else {
                        self.note_edit_feedback = Some((
                            "Clipboard unavailable. Select text to copy".to_string(),
                            false,
                        ));
                    }
                }
                KeyCode::Char('u' | 'U') if modifiers.contains(KeyModifiers::CONTROL) => {
                    self.note_edit_buf.clear();
                    self.note_edit_cursor = 0;
                    self.note_edit_feedback = None;
                }
                KeyCode::Left => {
                    self.note_edit_cursor = self.note_edit_cursor.saturating_sub(1);
                }
                KeyCode::Right => {
                    let max_pos = self.note_edit_buf.chars().count();
                    self.note_edit_cursor = (self.note_edit_cursor + 1).min(max_pos);
                }
                KeyCode::Home => {
                    self.note_edit_cursor = 0;
                }
                KeyCode::End => {
                    self.note_edit_cursor = self.note_edit_buf.chars().count();
                }
                KeyCode::Backspace => {
                    if note_editor_backspace(&mut self.note_edit_buf, &mut self.note_edit_cursor) {
                        self.note_edit_feedback = None;
                    }
                }
                KeyCode::Delete => {
                    if note_editor_delete(&mut self.note_edit_buf, self.note_edit_cursor) {
                        self.note_edit_feedback = None;
                    }
                }
                KeyCode::Char(c)
                    if !c.is_control()
                        && !modifiers.contains(KeyModifiers::CONTROL)
                        && note_editor_insert(
                            &mut self.note_edit_buf,
                            &mut self.note_edit_cursor,
                            c,
                        ) =>
                {
                    self.note_edit_feedback = None;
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
                        ExportFeedback::Saved {
                            ref path, count, ..
                        },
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
                KeyCode::Char('r' | 'R') if self.export_format == ExportFormat::Markdown => {
                    self.export_md_raw = !self.export_md_raw;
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
                    let path =
                        default_export_path(self.export_scope, selected_id, self.export_format);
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
            if self.help_searching {
                match code {
                    KeyCode::Esc => {
                        self.help_query.clear();
                        self.help_searching = false;
                        self.help_scroll = 0;
                    }
                    KeyCode::Enter => {
                        self.help_searching = false;
                    }
                    KeyCode::Tab => {
                        self.help_tab = (self.help_tab + 1) % 3;
                        self.help_scroll = 0;
                    }
                    KeyCode::BackTab => {
                        self.help_tab = if self.help_tab == 0 {
                            2
                        } else {
                            self.help_tab - 1
                        };
                        self.help_scroll = 0;
                    }
                    KeyCode::Char('u' | 'U') if modifiers.contains(KeyModifiers::CONTROL) => {
                        self.help_query.clear();
                        self.help_scroll = 0;
                    }
                    KeyCode::Backspace => {
                        self.help_query.pop();
                        self.help_scroll = 0;
                    }
                    KeyCode::Up => {
                        self.help_scroll = self.help_scroll.saturating_sub(1);
                    }
                    KeyCode::Down => {
                        self.help_scroll = self.help_scroll.saturating_add(1);
                    }
                    KeyCode::PageUp => {
                        self.help_scroll = self.help_scroll.saturating_sub(6);
                    }
                    KeyCode::PageDown => {
                        self.help_scroll = self.help_scroll.saturating_add(6);
                    }
                    KeyCode::Char(c)
                        if !c.is_control()
                            && !modifiers.contains(KeyModifiers::CONTROL)
                            && self.help_query.chars().count() < 48 =>
                    {
                        self.help_query.push(c);
                        self.help_scroll = 0;
                    }
                    _ => {}
                }
                return false;
            }

            match code {
                KeyCode::Char('/') => {
                    self.help_searching = true;
                    self.help_scroll = 0;
                }
                KeyCode::Char('f' | 'F') if modifiers.contains(KeyModifiers::CONTROL) => {
                    self.help_searching = true;
                    self.help_scroll = 0;
                }
                KeyCode::Esc => {
                    if !self.help_query.is_empty() {
                        self.help_query.clear();
                        self.help_scroll = 0;
                    } else {
                        self.modal = ModalKind::None;
                    }
                }
                KeyCode::Enter | KeyCode::Char('q' | 'Q' | '?') => {
                    self.help_query.clear();
                    self.help_searching = false;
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
                KeyCode::PageUp => {
                    self.help_scroll = self.help_scroll.saturating_sub(6);
                }
                KeyCode::PageDown => {
                    self.help_scroll = self.help_scroll.saturating_add(6);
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
                KeyCode::Char('d' | 'D') => {
                    let raw = self
                        .update_info
                        .as_ref()
                        .and_then(|u| effective_release_notes_and_url(u).0)
                        .or_else(current_version_changelog);
                    if raw.as_deref().is_some_and(has_details_beyond_highlights) {
                        self.update_show_details = !self.update_show_details;
                        self.update_scroll = 0;
                    }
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

        if self.modal == ModalKind::ServerForm {
            let is_ctrl = modifiers.contains(KeyModifiers::CONTROL);
            match code {
                KeyCode::Esc => {
                    self.server_form.probe_rx = None;
                    self.modal = ModalKind::Servers;
                }
                KeyCode::Tab | KeyCode::Down => {
                    self.server_form.field_idx = (self.server_form.field_idx + 1) % 6;
                }
                KeyCode::BackTab | KeyCode::Up => {
                    self.server_form.field_idx = (self.server_form.field_idx + 5) % 6;
                }
                KeyCode::Left if self.server_form.field_idx == 2 => {
                    self.server_form.kind_idx =
                        (self.server_form.kind_idx + SERVER_FORM_KINDS.len() - 1)
                            % SERVER_FORM_KINDS.len();
                }
                KeyCode::Right | KeyCode::Char(' ') if self.server_form.field_idx == 2 => {
                    self.server_form.kind_idx =
                        (self.server_form.kind_idx + 1) % SERVER_FORM_KINDS.len();
                }
                KeyCode::Char('t' | 'T') if is_ctrl => {
                    let url = self.server_form.url.trim().to_string();
                    if !(url.starts_with("https://") || url.starts_with("http://")) {
                        self.server_form.error =
                            Some("Enter an http:// or https:// URL before probing".to_string());
                    } else if self.server_form.probe_rx.is_none() {
                        self.server_form.error = None;
                        self.server_form.probe_status =
                            Some(("Probing server...".to_string(), true));
                        let kind_str = self.server_form.kind_str().to_string();
                        let token = {
                            let t = self.server_form.token.trim();
                            if t.is_empty() {
                                None
                            } else {
                                Some(t.to_string())
                            }
                        };
                        let up_url = {
                            let u = self.server_form.up_url.trim();
                            if u.is_empty() {
                                None
                            } else {
                                Some(u.to_string())
                            }
                        };
                        let (tx, rx) = mpsc::channel();
                        self.server_form.probe_rx = Some(rx);
                        std::thread::spawn(move || {
                            let detected = match kind_str.as_str() {
                                "http" => ProviderKind::StaticHttp,
                                "librespeed" => ProviderKind::LibreSpeed,
                                "blip" => ProviderKind::Blip,
                                _ => detect_url_provider(
                                    &url,
                                    token.as_deref(),
                                    Duration::from_secs(2),
                                ),
                            };
                            let temp = CustomServerEntry {
                                id: Some("probe".to_string()),
                                name: "Probe".to_string(),
                                country: "CUSTOM".to_string(),
                                location: None,
                                kind: Some(detected.label().to_string()),
                                url: if detected == ProviderKind::StaticHttp {
                                    None
                                } else {
                                    Some(url.clone())
                                },
                                down_url: if detected == ProviderKind::StaticHttp {
                                    Some(url.clone())
                                } else {
                                    None
                                },
                                up_url,
                                ping_url: None,
                                token,
                                capacity: None,
                            };
                            let rtt = custom_entries_to_specs(&[temp])
                                .first()
                                .and_then(|s| probe_server_rtt_ms(s, Duration::from_secs(2)));
                            let _ = tx.send((detected, rtt));
                        });
                    }
                }
                KeyCode::Char('s' | 'S') if is_ctrl => {
                    self.save_server_form();
                }
                KeyCode::Enter => {
                    self.save_server_form();
                }
                KeyCode::Char('u' | 'U') if is_ctrl => {
                    if let Some(buf) = self.server_form.active_text_mut() {
                        buf.clear();
                    }
                }
                KeyCode::Backspace => {
                    if let Some(buf) = self.server_form.active_text_mut() {
                        buf.pop();
                    }
                }
                KeyCode::Char(c) if !c.is_control() && !is_ctrl => {
                    if let Some(buf) = self.server_form.active_text_mut() {
                        buf.push(c);
                        self.server_form.error = None;
                    }
                }
                _ => {}
            }
            return false;
        }

        if self.modal == ModalKind::Servers {
            let filtered = self.filtered_servers_owned();
            let filtered_len = filtered.len();
            let is_ctrl = modifiers.contains(KeyModifiers::CONTROL);

            if self.server_filtering {
                match code {
                    KeyCode::Esc => {
                        self.server_filter.clear();
                        self.server_filtering = false;
                        self.server_selected_idx = 0;
                        self.server_scroll = 0;
                    }
                    KeyCode::Enter => {
                        self.server_filtering = false;
                    }
                    KeyCode::Char('u' | 'U') if is_ctrl => {
                        self.server_filter.clear();
                        self.server_selected_idx = 0;
                        self.server_scroll = 0;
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
                    KeyCode::Backspace => {
                        self.server_filter.pop();
                        self.server_selected_idx = 0;
                        self.server_scroll = 0;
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
                KeyCode::Esc => {
                    self.stop_server_rtt_probes();
                    self.modal = ModalKind::None;
                }
                KeyCode::Char('/') => {
                    self.server_filtering = true;
                }
                KeyCode::Char('u' | 'U') if is_ctrl => {
                    self.server_filter.clear();
                    self.server_selected_idx = 0;
                    self.server_scroll = 0;
                }
                KeyCode::Char('r' | 'R') => {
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
                        self.set_server_modal_msg("Refreshing catalog & RTT probes...", false);
                    } else {
                        self.start_server_rtt_probes(true);
                    }
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    if self.server_selected_idx > 0 {
                        self.server_selected_idx -= 1;
                    }
                }
                KeyCode::Down | KeyCode::Char('j') => {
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
                KeyCode::Char('o') => {
                    self.server_sort = self.server_sort.next();
                    self.server_sort_desc = false;
                    self.server_selected_idx = 0;
                    self.server_scroll = 0;
                    let msg = match self.server_sort {
                        ServerSort::Default => "Sort: Default (pinned & trust)".to_string(),
                        s => format!("Sort: {} (asc)", s.label()),
                    };
                    self.set_server_modal_msg(msg, false);
                    if self.server_sort == ServerSort::Rtt {
                        self.start_server_rtt_probes(false);
                    }
                }
                KeyCode::Char('O') => {
                    if self.server_sort == ServerSort::Default {
                        self.server_sort = ServerSort::Rtt;
                        self.server_sort_desc = true;
                        self.start_server_rtt_probes(false);
                    } else {
                        self.server_sort_desc = !self.server_sort_desc;
                    }
                    self.server_selected_idx = 0;
                    self.server_scroll = 0;
                    let dir = if self.server_sort_desc { "desc" } else { "asc" };
                    self.set_server_modal_msg(
                        format!("Sort: {} ({dir})", self.server_sort.label()),
                        false,
                    );
                }
                KeyCode::Char('p' | 'P' | '*') => {
                    if let Some(srv) = filtered.get(self.server_selected_idx) {
                        let id = srv.id.clone();
                        let name = srv.name.clone();
                        let was_pinned = is_server_pinned(&self.pinned_servers, &id);
                        if was_pinned {
                            self.pinned_servers.retain(|p| !p.eq_ignore_ascii_case(&id));
                        } else {
                            self.pinned_servers.push(id.to_ascii_lowercase());
                        }
                        let _ = self.store.set_pref(
                            "pinned_servers",
                            &serialize_pinned_servers(&self.pinned_servers),
                        );
                        let new_list = self.filtered_servers_owned();
                        if let Some(pos) = new_list.iter().position(|s| s.id == id) {
                            self.server_selected_idx = pos;
                        }
                        let verb = if was_pinned { "Unpinned" } else { "Pinned" };
                        self.set_server_modal_msg(format!("{verb} {name}"), false);
                    }
                }
                KeyCode::Char('v' | 'V') => {
                    self.server_trusted_only = !self.server_trusted_only;
                    self.server_selected_idx = 0;
                    self.server_scroll = 0;
                    let label = if self.server_trusted_only {
                        "View: Trusted only (verified + custom)"
                    } else {
                        "View: All servers (verified + custom + community)"
                    };
                    self.set_server_modal_msg(label, false);
                    self.start_server_rtt_probes(false);
                }
                KeyCode::Char('f' | 'F') => {
                    self.start_fastest_server_probe();
                }
                KeyCode::Char('a' | 'A') => {
                    self.server_form.reset_new();
                    self.modal = ModalKind::ServerForm;
                }
                KeyCode::Char('e' | 'E') => {
                    if let Some(srv) = filtered.get(self.server_selected_idx) {
                        if srv.trust == TrustTier::Custom {
                            if let Some(entry) = self.find_custom_entry_for_id(&srv.id) {
                                self.server_form.load_entry(&entry, srv.id.clone());
                                self.modal = ModalKind::ServerForm;
                            }
                        } else {
                            self.set_server_modal_msg(
                                "Only custom servers can be edited (press [A] to add)",
                                true,
                            );
                        }
                    }
                }
                KeyCode::Char('d' | 'D') => {
                    if let Some(srv) = filtered.get(self.server_selected_idx) {
                        if srv.trust == TrustTier::Custom {
                            let target_id = srv.id.clone();
                            let target_name = srv.name.clone();
                            match remove_custom_server(None, &target_id) {
                                Ok((_, updated, true)) => {
                                    self.custom_servers = updated;
                                    self.rebuild_catalog_from_custom();
                                    self.pinned_servers
                                        .retain(|p| !p.eq_ignore_ascii_case(&target_id));
                                    let _ = self.store.set_pref(
                                        "pinned_servers",
                                        &serialize_pinned_servers(&self.pinned_servers),
                                    );
                                    if self.server.id == target_id {
                                        self.apply_selected_server(ServerSpec::cloudflare(), true);
                                    }
                                    self.server_selected_idx =
                                        self.server_selected_idx.saturating_sub(1);
                                    self.set_server_modal_msg(
                                        format!("Removed custom server '{target_name}'"),
                                        false,
                                    );
                                }
                                Ok((_, _, false)) => {
                                    self.set_server_modal_msg(
                                        "Server not found in config.json",
                                        true,
                                    );
                                }
                                Err(e) => {
                                    self.set_server_modal_msg(format!("Delete failed: {e}"), true);
                                }
                            }
                        } else {
                            self.set_server_modal_msg("Only custom servers can be deleted", true);
                        }
                    }
                }
                KeyCode::Backspace => {
                    if !self.server_filter.is_empty() {
                        self.server_filter.pop();
                        self.server_selected_idx = 0;
                        self.server_scroll = 0;
                    }
                }
                KeyCode::Enter => {
                    if let Some(srv) = filtered.get(self.server_selected_idx).cloned() {
                        self.apply_selected_server(srv, true);
                        self.stop_server_rtt_probes();
                        self.modal = ModalKind::None;
                    }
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
                } else if let Some(base_id) = self.compare_baseline_id.take() {
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = format!("Cleared compare selection (#{base_id}).");
                    }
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
                self.open_note_modal(false);
            }
            KeyCode::Char('x' | 'X') => {
                self.open_compare_modal(false);
            }
            KeyCode::Char(' ') => {
                self.handle_compare_space(false);
            }
            KeyCode::Char('y' | 'Y') => {
                let mode = cycle_glyph_mode();
                self.glyph_mode = mode;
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
                if self.testing {
                    self.live_peek_mode = match self.live_peek_mode {
                        None => Some(TrendsMode::Latency),
                        Some(TrendsMode::Latency) => Some(TrendsMode::Speed),
                        Some(TrendsMode::Speed | TrendsMode::Health) => None,
                    };
                } else {
                    let vis = self.visible_row_indices();
                    let sel_id = vis
                        .get(self.selected_idx)
                        .and_then(|&i| self.rows.get(i))
                        .map(|r| r.id);
                    let on_latest = self
                        .last_live_run
                        .as_ref()
                        .is_some_and(|l| sel_id == Some(l.run_id));
                    step_header_view(
                        on_latest,
                        &mut self.prefer_live_on_latest,
                        &mut self.trends_mode,
                    );
                    let _ = self
                        .store
                        .set_pref("trends_mode", self.trends_mode.as_pref());
                    let lbl = if on_latest && self.prefer_live_on_latest {
                        "Live Quality (latest run)"
                    } else {
                        match self.trends_mode {
                            TrendsMode::Health => "Link Health",
                            TrendsMode::Latency => "Latency & Jitter",
                            TrendsMode::Speed => "Download & Upload",
                        }
                    };
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = format!("Header view: {lbl}");
                    }
                }
            }
            KeyCode::Char('g' | 'G') => {
                if !self.testing {
                    self.server_filter.clear();
                    self.server_filtering = false;
                    self.server_scroll = 0;
                    let visible = self.filtered_servers_owned();
                    self.server_selected_idx = visible
                        .iter()
                        .position(|s| s.id == self.server.id)
                        .unwrap_or(0);
                    self.modal = ModalKind::Servers;
                    self.start_server_rtt_probes(false);
                }
            }
            KeyCode::Char('u' | 'U') => {
                // Non-blocking: spawn background check if enabled and not yet loaded (or prior check failed),
                // and always open the Update / Release Notes modal so users can read changelog notes
                // or open the GitHub Release page anytime.
                let needs_fetch = self.update_info.as_ref().is_none_or(|i| i.latest.is_none());
                if self.check_updates && needs_fetch && self.update_rx.is_none() {
                    let (tx, rx) = mpsc::channel();
                    std::thread::spawn(move || {
                        let info = check_for_update(true, true, &default_update_cache_path(), None);
                        let _ = tx.send(info);
                    });
                    self.update_rx = Some(rx);
                }
                self.update_scroll = 0;
                self.update_show_details = false;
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
                self.open_help_modal();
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
        let active_theme = self
            .spotlight_preview_theme
            .as_deref()
            .unwrap_or(&self.theme);
        let colors = TuiColors::from_theme(active_theme, self.no_color);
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
            ModalKind::Compare => self.render_compare_modal(f, area, &colors, border_type),
            ModalKind::EditNote => self.render_note_modal(f, area, &colors, border_type),
            ModalKind::Update => self.render_update_modal(f, area, &colors, border_type),
            ModalKind::Servers => self.render_servers_modal(f, area, &colors, border_type),
            ModalKind::ServerForm => self.render_server_form_modal(f, area, &colors, border_type),
            ModalKind::Explain => self.render_explain_modal(f, area, &colors, border_type),
            ModalKind::Export => self.render_export_modal(f, area, &colors, border_type),
            ModalKind::ConfirmDelete => {
                self.render_delete_confirm_modal(f, area, &colors, border_type)
            }
            ModalKind::Spotlight => self.render_spotlight_modal(f, area, &colors, border_type),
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
            (area.width as usize / 3).clamp(28, 38) as u16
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
                let disp_theme = self
                    .spotlight_preview_theme
                    .as_deref()
                    .unwrap_or(&self.theme);
                let is_preview = self
                    .spotlight_preview_theme
                    .as_deref()
                    .is_some_and(|p| p != self.theme);
                let theme_label = if is_preview {
                    format!("{} {disp_theme} (preview)", glyph("theme"))
                } else {
                    format!("{} {disp_theme}", glyph("theme"))
                };
                f.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(format!("v{VERSION}"), Style::default().fg(colors.muted)),
                        Span::styled(to_ascii("  • "), Style::default().fg(colors.muted)),
                        Span::styled(
                            theme_label,
                            Style::default().fg(if is_preview {
                                colors.warn
                            } else {
                                colors.accent
                            }),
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

        // Right: 5-line LINK HEALTH / LIVE QUALITY / LATENCY / SPEED box
        if show_trends {
            let trends_rect = Rect::new(trends_x, area.y, trends_w, 5);
            let show_live_quality = self.testing && self.live_peek_mode.is_none();
            let active_idle_mode = if self.testing {
                self.live_peek_mode.unwrap_or(TrendsMode::Health)
            } else {
                self.trends_mode
            };
            let visible_indices = self.visible_row_indices();
            let selected_row = visible_indices
                .get(self.selected_idx)
                .and_then(|&i| self.rows.get(i));
            let sticky_live = if !self.testing && self.prefer_live_on_latest {
                self.last_live_run
                    .as_ref()
                    .filter(|l| selected_row.is_some_and(|r| r.id == l.run_id))
            } else {
                None
            };

            let title = if show_live_quality {
                " LIVE QUALITY ".to_string()
            } else if let Some(last) = sticky_live {
                to_ascii(&format!(" LIVE QUALITY · #{} ", last.run_id))
            } else {
                match active_idle_mode {
                    TrendsMode::Health => match selected_row {
                        Some(r) => to_ascii(&format!(" LINK HEALTH · #{} ", r.id)),
                        None => " LINK HEALTH ".to_string(),
                    },
                    TrendsMode::Latency => " LATENCY TRENDS ".to_string(),
                    TrendsMode::Speed => " SPEED TRENDS ".to_string(),
                }
            };
            let trends_border = if show_live_quality {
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

            let inner_w = inner_t.width as usize;
            let spark_w = inner_w.saturating_sub(12).max(6);
            let samples_per_cell = if use_unicode() { 2 } else { 1 };
            let max_samples = spark_w * samples_per_cell;
            let uni = use_unicode();

            if show_live_quality {
                let mut lines: Vec<Line<'static>> = Vec::with_capacity(3);
                if st.phase == TestPhase::Ping {
                    let p_samples: Vec<f64> = st
                        .live_ping_samples
                        .iter()
                        .rev()
                        .take(max_samples)
                        .copied()
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                    let p_spark = if p_samples.is_empty() {
                        "probing...".to_string()
                    } else {
                        let p_max = p_samples.iter().copied().fold(1.0_f64, f64::max);
                        let p_min = p_samples.iter().copied().fold(f64::INFINITY, f64::min);
                        let floor = if p_max > p_min { p_min * 0.85 } else { 0.0 };
                        render_sparkline_live(&p_samples, Some(p_max), floor)
                    };
                    let ping_tag = if st.ping_val == "--" {
                        "--".to_string()
                    } else {
                        format!("{}ms", st.ping_val)
                    };
                    let avail_spark = inner_w
                        .saturating_sub(5 + ping_tag.chars().count() + 1)
                        .max(6);
                    let spark_disp: String = p_spark.chars().take(avail_spark).collect();
                    lines.push(Line::from(vec![
                        Span::styled("Ping ", Style::default().fg(colors.muted)),
                        Span::styled(
                            format!("{:<w$}", spark_disp, w = avail_spark),
                            Style::default().fg(colors.warn),
                        ),
                        Span::styled(
                            format!(" {ping_tag}"),
                            Style::default()
                                .fg(colors.warn)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ]));
                    let loss_lbl = if st.loss_val == "--" {
                        "--".to_string()
                    } else {
                        format!("{}%", st.loss_val)
                    };
                    lines.push(Line::from(vec![
                        Span::styled("Prb  ", Style::default().fg(colors.muted)),
                        Span::styled(
                            format!("{}/{}", st.live_ping_done, st.live_ping_total),
                            Style::default().fg(colors.white),
                        ),
                        Span::styled(to_ascii(" · Loss "), Style::default().fg(colors.muted)),
                        Span::styled(loss_lbl, Style::default().fg(colors.accent)),
                    ]));
                    let jit_lbl = if st.jitter_val == "--" {
                        "warming keep-alive".to_string()
                    } else {
                        format!("jitter {} ms", st.jitter_val)
                    };
                    lines.push(Line::from(vec![
                        Span::styled("Idle ", Style::default().fg(colors.muted)),
                        Span::styled(jit_lbl, Style::default().fg(colors.muted)),
                    ]));
                } else {
                    // Download or Upload live quality: loaded latency sparkline + bloat + grade
                    let l_samples: Vec<f64> = st
                        .live_loaded_lat_samples
                        .iter()
                        .rev()
                        .take(max_samples)
                        .copied()
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                    let (bloat_tag, grade_tag, grade_col) = match st.live_loaded_bloat_ms {
                        Some(b) => {
                            let (g, c) = if b < 5.0 {
                                ("A+", colors.down)
                            } else if b < 30.0 {
                                ("A", colors.down)
                            } else if b < 60.0 {
                                ("B", colors.accent)
                            } else if b < 200.0 {
                                ("C", colors.warn)
                            } else if b < 400.0 {
                                ("D", colors.warn)
                            } else {
                                ("F", ratatui::style::Color::Indexed(174))
                            };
                            (format!("+{b:.0}ms"), g, c)
                        }
                        None => ("--".to_string(), "", colors.muted),
                    };
                    let right_len = bloat_tag.len()
                        + if grade_tag.is_empty() {
                            0
                        } else {
                            1 + grade_tag.len()
                        };
                    let avail_spark = inner_w.saturating_sub(5 + right_len + 1).max(6);
                    let l_spark = if l_samples.is_empty() {
                        "probing...".to_string()
                    } else {
                        let l_max = l_samples.iter().copied().fold(1.0_f64, f64::max);
                        let l_min = l_samples.iter().copied().fold(f64::INFINITY, f64::min);
                        let floor = if l_max > l_min { l_min * 0.8 } else { 0.0 };
                        let raw = render_sparkline_live(&l_samples, Some(l_max), floor);
                        let count = raw.chars().count();
                        if count > avail_spark {
                            raw.chars().skip(count - avail_spark).collect()
                        } else {
                            raw
                        }
                    };
                    let mut row1 = vec![
                        Span::styled("Load ", Style::default().fg(colors.muted)),
                        Span::styled(
                            format!("{:<w$}", l_spark, w = avail_spark),
                            Style::default().fg(grade_col),
                        ),
                        Span::styled(format!(" {bloat_tag}"), Style::default().fg(grade_col)),
                    ];
                    if !grade_tag.is_empty() {
                        row1.push(Span::styled(
                            format!(" {grade_tag}"),
                            Style::default().fg(grade_col).add_modifier(Modifier::BOLD),
                        ));
                    }
                    lines.push(Line::from(row1));

                    let loss_src = match st.loss_source.as_str() {
                        "udp" => " STUN",
                        "icmp" => " ICMP",
                        "http" => " HTTP",
                        _ => "",
                    };
                    let loss_disp = if st.loss_val == "--" {
                        "--".to_string()
                    } else {
                        format!("{}%{loss_src}", st.loss_val)
                    };
                    let loss_col = if st.loss_val.parse::<f64>().unwrap_or(0.0) > 0.0 {
                        colors.warn
                    } else {
                        colors.white
                    };
                    let strm_word = if inner_w >= 28 { "streams" } else { "strm" };
                    lines.push(Line::from(vec![
                        Span::styled("Loss ", Style::default().fg(colors.muted)),
                        Span::styled(loss_disp, Style::default().fg(loss_col)),
                        Span::styled(to_ascii(" · "), Style::default().fg(colors.muted)),
                        Span::styled(
                            format!("{} {strm_word}", st.live_active_streams),
                            Style::default().fg(colors.accent),
                        ),
                    ]));

                    let (dir_arrow, dir_col) = if st.phase == TestPhase::Upload {
                        (to_ascii("↑"), colors.up)
                    } else {
                        (to_ascii("↓"), colors.down)
                    };
                    let mb_str = if st.live_phase_mb >= 1000.0 {
                        format!("{:.2} GB", st.live_phase_mb / 1000.0)
                    } else {
                        format!("{:.0} MB", st.live_phase_mb)
                    };
                    lines.push(Line::from(vec![
                        Span::styled("Xfer ", Style::default().fg(colors.muted)),
                        Span::styled(
                            format!("{dir_arrow} {mb_str}"),
                            Style::default().fg(dir_col).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            to_ascii(&format!(" · {:.1}s left", st.live_phase_remaining_secs)),
                            Style::default().fg(colors.muted),
                        ),
                    ]));
                }
                f.render_widget(Paragraph::new(lines), inner_t);
            } else if let Some(last) = sticky_live {
                let mut lines: Vec<Line<'static>> = Vec::with_capacity(3);
                let (bloat_tag, grade_tag, grade_col) = match (last.bloat_ms, last.grade) {
                    (Some(b), Some(g)) => {
                        let c = match g {
                            "A+" | "A" => colors.down,
                            "B" => colors.accent,
                            "F" => ratatui::style::Color::Indexed(174),
                            _ => colors.warn,
                        };
                        (format!("+{b:.0}ms"), g, c)
                    }
                    _ => ("--".to_string(), "", colors.muted),
                };
                let right_len = bloat_tag.len()
                    + if grade_tag.is_empty() {
                        0
                    } else {
                        1 + grade_tag.len()
                    };
                let avail_spark = inner_w.saturating_sub(5 + right_len + 1).max(6);
                let l_samples: Vec<f64> = last
                    .loaded_samples
                    .iter()
                    .rev()
                    .take(avail_spark * samples_per_cell)
                    .copied()
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                let l_spark = if l_samples.is_empty() {
                    to_ascii("—")
                } else {
                    let l_max = l_samples.iter().copied().fold(1.0_f64, f64::max);
                    let l_min = l_samples.iter().copied().fold(f64::INFINITY, f64::min);
                    let floor = if l_max > l_min { l_min * 0.8 } else { 0.0 };
                    let raw = render_sparkline_live(&l_samples, Some(l_max), floor);
                    let count = raw.chars().count();
                    if count > avail_spark {
                        raw.chars().skip(count - avail_spark).collect()
                    } else {
                        raw
                    }
                };
                let mut row1 = vec![
                    Span::styled("Load ", Style::default().fg(colors.muted)),
                    Span::styled(
                        format!("{:<w$}", l_spark, w = avail_spark),
                        Style::default().fg(grade_col),
                    ),
                    Span::styled(format!(" {bloat_tag}"), Style::default().fg(grade_col)),
                ];
                if !grade_tag.is_empty() {
                    row1.push(Span::styled(
                        format!(" {grade_tag}"),
                        Style::default().fg(grade_col).add_modifier(Modifier::BOLD),
                    ));
                }
                lines.push(Line::from(row1));

                let loss_src = match last.loss_source.as_deref() {
                    Some("udp") => " STUN",
                    Some("icmp") => " ICMP",
                    Some("http") => " HTTP",
                    _ => "",
                };
                let loss_disp = last
                    .loss_pct
                    .map(|l| format!("{l:.1}%{loss_src}"))
                    .unwrap_or_else(|| to_ascii("—"));
                let loss_col = if last.loss_pct.unwrap_or(0.0) > 0.0 {
                    colors.warn
                } else {
                    colors.white
                };
                let strm_disp = match (last.down_streams, last.up_streams) {
                    (Some(d), Some(u)) if d == u => format!("{d} strm"),
                    (Some(d), Some(u)) => to_ascii(&format!("↓{d}/↑{u} strm")),
                    (Some(d), None) => format!("{d} strm"),
                    _ => String::new(),
                };
                let mut row2 = vec![
                    Span::styled("Loss ", Style::default().fg(colors.muted)),
                    Span::styled(loss_disp, Style::default().fg(loss_col)),
                ];
                if !strm_disp.is_empty() {
                    row2.push(Span::styled(
                        to_ascii(" · "),
                        Style::default().fg(colors.muted),
                    ));
                    row2.push(Span::styled(strm_disp, Style::default().fg(colors.accent)));
                }
                lines.push(Line::from(row2));

                let fmt_mb = |mb: f64| -> String {
                    if mb >= 1000.0 {
                        format!("{:.1}G", mb / 1000.0)
                    } else {
                        format!("{:.0}M", mb)
                    }
                };
                let mut row3 = vec![
                    Span::styled("Xfer ", Style::default().fg(colors.muted)),
                    Span::styled(
                        to_ascii(&format!("↓{}", fmt_mb(last.down_mb))),
                        Style::default().fg(colors.down),
                    ),
                ];
                if !last.download_only {
                    row3.push(Span::raw(" "));
                    row3.push(Span::styled(
                        to_ascii(&format!("↑{}", fmt_mb(last.up_mb))),
                        Style::default().fg(colors.up),
                    ));
                }
                if last.total_secs > 0.0 {
                    row3.push(Span::styled(
                        to_ascii(&format!(" · {:.1}s", last.total_secs)),
                        Style::default().fg(colors.muted),
                    ));
                }
                lines.push(Line::from(row3));
                f.render_widget(Paragraph::new(lines), inner_t);
            } else if active_idle_mode == TrendsMode::Health {
                if let Some(sel) = selected_row {
                    let score_obj = compute_blip_score(
                        sel.ping_ms,
                        sel.down_latency_ms,
                        sel.up_latency_ms,
                        sel.down_lat_p95_ms,
                        sel.up_lat_p95_ms,
                    );
                    let grade_str = sel
                        .bufferbloat_grade
                        .as_deref()
                        .or_else(|| score_obj.as_ref().map(|b| b.grade));
                    let (g_icon, g_verdict, g_col) = match grade_str {
                        Some("A+") => (if uni { "★" } else { "*" }, "Smooth", colors.down),
                        Some("A") => (if uni { "●" } else { "o" }, "Great", colors.down),
                        Some("B") => (if uni { "◐" } else { "~" }, "Good", colors.accent),
                        Some("C") => (if uni { "▲" } else { "!" }, "Fair", colors.warn),
                        Some("D") => (if uni { "▲" } else { "!" }, "Lag", colors.warn),
                        Some("F") => (
                            if uni { "✖" } else { "x" },
                            "Severe",
                            ratatui::style::Color::Indexed(174),
                        ),
                        _ => (if uni { "·" } else { "-" }, "Unrated", colors.muted),
                    };
                    let loss_src_tag = match sel.loss_source.as_deref() {
                        Some("udp") if inner_w >= 28 => " STUN",
                        Some("icmp") if inner_w >= 28 => " ICMP",
                        _ => "",
                    };
                    let loss_txt = sel
                        .packet_loss_pct
                        .map(|l| format!("{l:.1}%{loss_src_tag}"))
                        .unwrap_or_else(|| to_ascii("—"));
                    let loss_col = if sel.packet_loss_pct.unwrap_or(0.0) > 0.0 {
                        colors.warn
                    } else {
                        colors.white
                    };
                    let mut row1 = Vec::new();
                    if let Some(g) = grade_str {
                        row1.push(Span::styled(
                            format!("{g_icon} {g}"),
                            Style::default().fg(g_col).add_modifier(Modifier::BOLD),
                        ));
                        row1.push(Span::styled(
                            format!(" {g_verdict}"),
                            Style::default().fg(colors.white),
                        ));
                    } else {
                        row1.push(Span::styled(
                            format!("{g_icon} {g_verdict}"),
                            Style::default().fg(colors.muted),
                        ));
                    }
                    row1.push(Span::styled(
                        to_ascii(" · "),
                        Style::default().fg(colors.muted),
                    ));
                    row1.push(Span::styled(loss_txt, Style::default().fg(loss_col)));

                    let row2 = match (
                        score_obj.as_ref().and_then(|b| b.down_bloat_ms),
                        score_obj.as_ref().and_then(|b| b.up_bloat_ms),
                    ) {
                        (None, None) => {
                            let idle_txt = match (sel.ping_min_ms, sel.ping_max_ms) {
                                (Some(lo), Some(hi)) => to_ascii(&format!("{lo:.0}–{hi:.0}ms")),
                                _ => format!("{:.1}ms", sel.ping_ms),
                            };
                            let jit_txt = sel
                                .jitter_ms
                                .map(|j| format!("{j:.1}ms"))
                                .unwrap_or_else(|| to_ascii("—"));
                            Line::from(vec![
                                Span::styled("Idle ", Style::default().fg(colors.muted)),
                                Span::styled(idle_txt, Style::default().fg(colors.warn)),
                                Span::styled(
                                    to_ascii(" · Jit "),
                                    Style::default().fg(colors.muted),
                                ),
                                Span::styled(jit_txt, Style::default().fg(colors.accent)),
                            ])
                        }
                        (db, ub) => {
                            let bloat_pair = match (db, ub) {
                                (Some(d), Some(u)) => format!("+{d:.0}/+{u:.0}ms"),
                                (Some(d), None) => format!("+{d:.0}ms"),
                                (None, Some(u)) => format!("+{u:.0}ms"),
                                (None, None) => to_ascii("—"),
                            };
                            let tail = score_obj.as_ref().is_some_and(|b| b.tail_spike);
                            let mut spans = vec![
                                Span::styled("Load ", Style::default().fg(colors.muted)),
                                Span::styled(
                                    bloat_pair,
                                    Style::default().fg(if tail {
                                        colors.warn
                                    } else {
                                        colors.accent
                                    }),
                                ),
                            ];
                            let p95_part = match (sel.down_lat_p95_ms, sel.up_lat_p95_ms) {
                                (Some(dp), Some(up)) => Some(format!("{dp:.0}/{up:.0}")),
                                (Some(dp), None) => Some(format!("{dp:.0}")),
                                (None, Some(up)) => Some(format!("{up:.0}")),
                                (None, None) => None,
                            };
                            if let Some(p95s) = p95_part {
                                spans.push(Span::styled(
                                    to_ascii(" · p95 "),
                                    Style::default().fg(colors.muted),
                                ));
                                spans.push(Span::styled(
                                    p95s,
                                    Style::default().fg(if tail {
                                        colors.warn
                                    } else {
                                        colors.white
                                    }),
                                ));
                            }
                            Line::from(spans)
                        }
                    };

                    let d_rng = format_speed_range_compact(
                        sel.down_min_mbps,
                        sel.down_max_mbps,
                        self.speed_unit,
                    );
                    let u_rng = format_speed_range_compact(
                        sel.up_min_mbps,
                        sel.up_max_mbps,
                        self.speed_unit,
                    );
                    let row3 = if d_rng.is_some() || u_rng.is_some() {
                        let mut spans =
                            vec![Span::styled("Rng  ", Style::default().fg(colors.muted))];
                        let mut used = 5usize;
                        if let Some(ref dr) = d_rng {
                            let tok = to_ascii(&format!("↓{dr}"));
                            used += tok.chars().count();
                            spans.push(Span::styled(tok, Style::default().fg(colors.down)));
                        }
                        if let Some(ref ur) = u_rng {
                            if d_rng.is_some() {
                                let sep = to_ascii(" · ");
                                used += sep.chars().count();
                                spans.push(Span::styled(sep, Style::default().fg(colors.muted)));
                            }
                            let tok = to_ascii(&format!("↑{ur}"));
                            used += tok.chars().count();
                            spans.push(Span::styled(tok, Style::default().fg(colors.up)));
                        }
                        if self.speed_unit == SpeedUnit::Mbps && used + 5 <= inner_w {
                            spans.push(Span::styled(" Mbps", Style::default().fg(colors.muted)));
                        }
                        Line::from(spans)
                    } else if let Some(ref diag) = sel.diagnosis {
                        let (short_d, d_col) = if diag.contains("Clean") {
                            ("Clean (router flat)", colors.down)
                        } else if diag.contains("local") {
                            ("Local Wi-Fi / router", colors.warn)
                        } else if diag.contains("upstream") {
                            ("Upstream modem / ISP", colors.warn)
                        } else if diag.contains("Mixed") {
                            ("Mixed router + ISP", colors.warn)
                        } else {
                            (diag.as_str(), colors.muted)
                        };
                        Line::from(vec![
                            Span::styled("Diag ", Style::default().fg(colors.muted)),
                            Span::styled(short_d.to_string(), Style::default().fg(d_col)),
                        ])
                    } else {
                        let idle_txt = match (sel.ping_min_ms, sel.ping_max_ms) {
                            (Some(lo), Some(hi)) => to_ascii(&format!("{lo:.1}–{hi:.1}ms")),
                            _ => format!("{:.1}ms", sel.ping_ms),
                        };
                        let jit_txt = sel
                            .jitter_ms
                            .map(|j| format!("{j:.1}ms"))
                            .unwrap_or_else(|| to_ascii("—"));
                        Line::from(vec![
                            Span::styled("Ping ", Style::default().fg(colors.muted)),
                            Span::styled(idle_txt, Style::default().fg(colors.warn)),
                            Span::styled(to_ascii(" · Jit "), Style::default().fg(colors.muted)),
                            Span::styled(jit_txt, Style::default().fg(colors.accent)),
                        ])
                    };

                    f.render_widget(Paragraph::new(vec![Line::from(row1), row2, row3]), inner_t);
                } else {
                    let empty_y = inner_t.y + inner_t.height / 2;
                    f.render_widget(
                        Paragraph::new(Span::styled(
                            "No runs yet · press [R]",
                            Style::default().fg(colors.muted),
                        ))
                        .alignment(Alignment::Center),
                        Rect::new(inner_t.x, empty_y, inner_t.width, 1),
                    );
                }
            } else if !visible_indices.is_empty() {
                let sample_count = visible_indices.len().min(max_samples);
                let sel_vis_idx = self.selected_idx.min(visible_indices.len() - 1);
                let win_start = if sel_vis_idx >= sample_count {
                    (sel_vis_idx + 1 - sample_count)
                        .min(visible_indices.len().saturating_sub(sample_count))
                } else {
                    0
                };
                let chron: Vec<&HistoryRow> = visible_indices[win_start..win_start + sample_count]
                    .iter()
                    .rev()
                    .map(|&i| &self.rows[i])
                    .collect();
                let rel_idx = sel_vis_idx.saturating_sub(win_start);
                let offset = sample_count % samples_per_cell;
                let cell_count = sample_count.div_ceil(samples_per_cell);
                let sel_cell_idx = ((sample_count - 1 - rel_idx) + offset) / samples_per_cell;
                let pad_left = spark_w.saturating_sub(cell_count);
                let sel = &self.rows[visible_indices[sel_vis_idx]];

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

                let mut lines = if active_idle_mode == TrendsMode::Speed {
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
                let readout = if active_idle_mode == TrendsMode::Latency {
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
                if active_idle_mode == TrendsMode::Latency {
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
        let ip_avail_w = (cols[2].width as usize).saturating_sub(4 + "Public IP: ".len());
        let disp_ip = if self.privacy {
            MASK_VISUAL_IP.to_string()
        } else {
            format_public_ip_for_width(&st.ipv4, &st.ipv6, &st.ip, ip_avail_w)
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
                let max_cells = (cols[idx * 2].width as usize)
                    .saturating_sub(6)
                    .clamp(6, 18);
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
                Style::default().fg(status_col).add_modifier(Modifier::BOLD),
            )];
            if let Some(base) = raw_status.strip_suffix("...") {
                spans.push(Span::styled(base, Style::default().fg(colors.white)));
                let active_dot = ellipsis_active_dot(self.tick);
                let bright = Style::default().fg(status_col).add_modifier(Modifier::BOLD);
                let dim = Style::default()
                    .fg(colors.muted)
                    .add_modifier(Modifier::DIM);
                for i in 0..3 {
                    spans.push(Span::styled(
                        ".",
                        if i == active_dot { bright } else { dim },
                    ));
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
            if use_unicode() {
                "▼"
            } else {
                "v"
            }
        } else if use_unicode() {
            "▲"
        } else {
            "^"
        };
        let q_trim = self.hist_filter.trim().to_lowercase();
        let unknown_scoped_field = parse_scoped_filter(&q_trim)
            .map(|(f, _)| !is_known_filter_field(f))
            .unwrap_or(false);
        let tab_hint = if self.hist_filtering
            && q_trim.starts_with('@')
            && parse_scoped_filter(&q_trim).is_none()
        {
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
        let hist_heading = if self.server.provider == ProviderKind::Blip {
            let lbl = if self.server.name.starts_with("Custom (") {
                self.server.host.clone()
            } else {
                self.server.name.clone()
            };
            let short: String = lbl.chars().take(24).collect();
            format!(" HISTORY{title_sep}{short} ")
        } else {
            " HISTORY ".to_string()
        };
        let mut title_spans = vec![
            Span::styled(
                to_ascii(&hist_heading),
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
        let has_any_notes = self.rows.iter().any(|r| !r.note.is_empty());
        let wide_note_gutter = has_any_notes && avail_w >= 80;
        let note_gutter_extra = if wide_note_gutter { 2 } else { 0 };
        let compact = avail_w < 126 + note_gutter_extra;
        let show_bloat = !compact || avail_w >= 91 + note_gutter_extra;
        let show_hint = !compact || avail_w >= 102 + note_gutter_extra;
        let show_mb = !compact || avail_w >= 113 + note_gutter_extra;
        let show_p95 = !compact && avail_w >= 137 + note_gutter_extra;
        let show_server = !compact && avail_w >= 155 + note_gutter_extra;
        let show_edge = !compact && avail_w >= 163 + note_gutter_extra;
        let show_iface = !compact && avail_w >= 179 + note_gutter_extra;
        let show_isp = !compact && avail_w >= 200 + note_gutter_extra;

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
            // prefix(2 [+2 note]) + #(3) + Date(11) + Ping(8) + Jitter(8) + Down(10) + Up(10) + Loss(6) + Score(6)
            let mut w = 64 + note_gutter_extra + gap_count * 2;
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
            // prefix(2 [+2 note])+#(3)+Date(16)+Ping(8)+Jitter(8)+Down(13)+Up(13)+MB(9)+Bloat(11)+Loss(6)+Hint(9)+Score(6) = 104
            let mut w = 104 + note_gutter_extra + 11 * 2; // base wide columns + 11 gaps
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

        let hdr_prefix = if wide_note_gutter { "    " } else { "  " };
        let mut hdr_spans: Vec<Span<'static>> = vec![
            Span::styled(hdr_prefix, hdr_base_style),
            Span::styled(format!("{:>3}", "#"), col_style(HistorySort::Id)),
            Span::styled(gap_str.clone(), hdr_base_style),
        ];
        if compact {
            hdr_spans.push(Span::styled(format!("{:<11}", "Date"), hdr_base_style));
            hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
            hdr_spans.push(Span::styled(
                format!("{:>8}", "Ping"),
                col_style(HistorySort::Ping),
            ));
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
            hdr_spans.push(Span::styled(
                format!("{:<16}", "Date & Time"),
                hdr_base_style,
            ));
            hdr_spans.push(Span::styled(gap_str.clone(), hdr_base_style));
            hdr_spans.push(Span::styled(
                format!("{:>8}", "Ping"),
                col_style(HistorySort::Ping),
            ));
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
                let fmt_live_num = |raw: &str,
                                    unit: &str,
                                    width: usize,
                                    active_fg: ratatui::style::Color|
                 -> (String, Style) {
                    if raw == "--" || raw.is_empty() {
                        let placeholder = if is_failed { "—" } else { "…" };
                        (
                            format!("{placeholder:>width$}"),
                            Style::default().fg(base_fg),
                        )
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
                let fmt_live_speed = |raw: &str,
                                      width: usize,
                                      active_fg: ratatui::style::Color|
                 -> (String, Style) {
                    if raw == "--" || raw.is_empty() {
                        let placeholder = if is_failed { "—" } else { "…" };
                        (
                            format!("{placeholder:>width$}"),
                            Style::default().fg(base_fg),
                        )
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

                let live_prefix = if wide_note_gutter {
                    format!("{prefix}  ")
                } else {
                    prefix
                };
                let mut live_cols: Vec<(String, Style)> = vec![
                    (live_prefix, Style::default().fg(prefix_col)),
                    (
                        format!("{id_txt:>3}{gap_str}"),
                        Style::default().fg(base_fg),
                    ),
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
                        live_cols
                            .push((format!("{ph:>11}{gap_str}"), Style::default().fg(base_fg)));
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
                        live_cols.push((
                            format!("{gap_str}{h:<9}"),
                            Style::default().fg(if is_failed { rose } else { prefix_col }),
                        ));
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
            let is_checked = self.compare_baseline_id == Some(row.id)
                || (self.modal == ModalKind::Compare
                    && (self.compare_a_id == Some(row.id) || self.compare_b_id == Some(row.id)));
            let is_peak = peak_id == Some(row.id) && self.rows.len() > 1;
            let row_rect = Rect::new(
                inner.x,
                inner.y + 1 + usize::from(has_live_row) as u16 + vis_idx as u16,
                inner.width,
                1,
            );
            let checked_bg = if self.theme == "solarized-light" {
                ratatui::style::Color::Indexed(194)
            } else {
                ratatui::style::Color::Indexed(23)
            };
            let (prefix_ch, prefix_col) = if is_checked {
                (
                    if use_unicode() { "✓" } else { "v" }.to_string(),
                    colors.down,
                )
            } else if selected {
                (to_ascii("▸"), colors.accent)
            } else if is_peak {
                (
                    if use_unicode() { "★" } else { "*" }.to_string(),
                    colors.warn,
                )
            } else if is_bloat_run(row) {
                (
                    if use_unicode() { "◆" } else { "B" }.to_string(),
                    colors.warn,
                )
            } else {
                (" ".to_string(), colors.muted)
            };

            let style_cell = |fg: ratatui::style::Color, bold: bool| -> Style {
                let mut s = if selected {
                    let eff_fg = if self.no_color { colors.select_fg } else { fg };
                    Style::default().fg(eff_fg).bg(colors.select_bg)
                } else if is_checked {
                    if self.no_color {
                        Style::default().fg(fg).add_modifier(Modifier::UNDERLINED)
                    } else {
                        Style::default().fg(fg).bg(checked_bg)
                    }
                } else {
                    Style::default().fg(fg)
                };
                if bold || (is_checked && fg == colors.down) {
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

            let note_glyph = if uni { "✎" } else { "+" };
            let mut cols_data: Vec<(String, Style)> = if wide_note_gutter {
                let note_cell = if !row.note.is_empty() {
                    (format!("{note_glyph} "), style_cell(colors.accent, false))
                } else {
                    ("  ".to_string(), style_cell(colors.muted, false))
                };
                vec![
                    (format!("{prefix_ch} "), style_cell(prefix_col, selected)),
                    note_cell,
                    (
                        format!("{:>3}{gap_str}", row.id),
                        style_cell(colors.muted, false),
                    ),
                ]
            } else if !row.note.is_empty() {
                vec![
                    (prefix_ch, style_cell(prefix_col, selected)),
                    (note_glyph.to_string(), style_cell(colors.accent, false)),
                    (
                        format!("{:>3}{gap_str}", row.id),
                        style_cell(colors.muted, false),
                    ),
                ]
            } else {
                vec![
                    (format!("{prefix_ch} "), style_cell(prefix_col, selected)),
                    (
                        format!("{:>3}{gap_str}", row.id),
                        style_cell(colors.muted, false),
                    ),
                ]
            };

            let disp_dt = if let Some((d, t)) = row.tested_at.split_once(' ') {
                let short_d = if compact && d.len() >= 10 { &d[5..] } else { d };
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
                    cols_data.push((
                        format!("{bloat_pair}{gap_str}"),
                        style_cell(colors.muted, false),
                    ));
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
                    (Some(d), Some(u)) => {
                        format!("{:>5}/{:<5}", format!("+{d:.0}"), format!("+{u:.0}"))
                    }
                    (Some(d), None) => format!("{:>5}/{:<5}", format!("+{d:.0}"), "—"),
                    (None, Some(u)) => format!("{:>5}/{:<5}", "—", format!("+{u:.0}")),
                    (None, None) => format!("{:>11}", "—"),
                };
                cols_data.push((
                    format!("{bloat_pair}{gap_str}"),
                    style_cell(colors.muted, false),
                ));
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
                    cols_data.push((
                        format!("{gap_str}{p95_pair}"),
                        style_cell(colors.muted, false),
                    ));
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
            if (inner.width as usize) > used_w {
                if selected {
                    spans.push(Span::styled(
                        " ".repeat((inner.width as usize) - used_w),
                        Style::default().bg(colors.select_bg),
                    ));
                } else if is_checked && !self.no_color {
                    spans.push(Span::styled(
                        " ".repeat((inner.width as usize) - used_w),
                        Style::default().bg(checked_bg),
                    ));
                }
            }
            f.render_widget(Paragraph::new(Line::from(spans)), row_rect);
        }

        if visible.is_empty() && !has_live_row && list_h > 0 {
            let empty_y = inner.y + 1 + (list_h as u16 / 2);
            let empty_msg = if self.rows.is_empty() {
                if self.server.provider == ProviderKind::Blip {
                    "No runs recorded for this blip --serve server yet — press [R] to start"
                } else {
                    "No speed tests recorded yet — press [R] to start"
                }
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
                let mut preview_spans: Vec<Span<'static>> = Vec::new();
                if let Some(base_id) = self.compare_baseline_id {
                    let pin_sym = if use_unicode() { "✓ " } else { "v " };
                    preview_spans.push(Span::styled(
                        format!("{pin_sym}Compare #{base_id}"),
                        Style::default()
                            .fg(colors.down)
                            .add_modifier(Modifier::BOLD),
                    ));
                    preview_spans.push(Span::styled(
                        " (Space on another row to compare)",
                        Style::default().fg(colors.muted),
                    ));
                    preview_spans.push(sep.clone());
                }
                preview_spans.push(Span::styled(
                    "Selected: ",
                    Style::default().fg(colors.muted),
                ));
                if !sel.note.is_empty() {
                    let note_max = ((inner.width as usize) / 2).clamp(24, 60);
                    let disp_note = if sel.note.chars().count() > note_max {
                        let cut: String =
                            sel.note.chars().take(note_max.saturating_sub(3)).collect();
                        format!("{cut}...")
                    } else {
                        sel.note.clone()
                    };
                    let icon = if use_unicode() { "✎ " } else { "+ " };
                    preview_spans.push(Span::styled(icon, Style::default().fg(colors.accent)));
                    preview_spans.push(Span::styled(
                        format!("\"{disp_note}\""),
                        Style::default().fg(colors.white),
                    ));
                    preview_spans.push(sep.clone());
                }
                if self.privacy {
                    preview_spans.push(Span::styled(MASK_VISUAL, Style::default().fg(colors.warn)));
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
                        preview_spans
                            .push(Span::styled("VPN: ", Style::default().fg(colors.muted)));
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
                        preview_spans
                            .push(Span::styled("VPN: ", Style::default().fg(colors.muted)));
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
            let on_sticky_live = if !self.testing && self.prefer_live_on_latest {
                let vis = self.visible_row_indices();
                let sel_id = vis
                    .get(self.selected_idx)
                    .and_then(|&i| self.rows.get(i))
                    .map(|r| r.id);
                self.last_live_run
                    .as_ref()
                    .is_some_and(|l| sel_id == Some(l.run_id))
            } else {
                false
            };
            let (t_lbl, t_col) =
                if (self.testing && self.live_peek_mode.is_none()) || on_sticky_live {
                    ("Live", colors.accent)
                } else {
                    let eff = if self.testing {
                        self.live_peek_mode.unwrap_or(TrendsMode::Health)
                    } else {
                        self.trends_mode
                    };
                    match eff {
                        TrendsMode::Health => ("Health", colors.down),
                        TrendsMode::Latency => {
                            (if inner_w < 116 { "Ping" } else { "Latency" }, colors.warn)
                        }
                        TrendsMode::Speed => ("Speed", colors.accent),
                    }
                };
            keys.push(("[T]", t_lbl.to_string(), t_col));
            keys.push(("[C]", "Theme".to_string(), colors.accent));
            if !self.testing {
                keys.push(("[G]", "Server".to_string(), colors.accent));
            }
            if inner_w >= 158 {
                keys.push(("[^K]", "Search".to_string(), colors.accent));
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
        let (row_ipv4, row_ipv6) = split_stored_public_ips(&row.ip, &row.ip_v6);
        let has_dual_ip = row_ipv4.is_some() && row_ipv6.is_some();
        let show_dual_ip = !self.privacy && has_dual_ip;
        let two_col = area.width >= 88;
        let w = if two_col {
            100u16.min(area.width.saturating_sub(4))
        } else {
            70u16.min(area.width.saturating_sub(4))
        };
        let kv_w = 11usize;
        let note_budget = (w as usize).saturating_sub(6 + kv_w + 1 + 2).max(16);
        let wrapped_note: Vec<String> = if row.note.trim().is_empty() {
            Vec::new()
        } else {
            wrap_text_lines(&row.note, note_budget, 2, true)
        };
        let streams_detail: Option<String> =
            match (row.download_stream_count, row.upload_stream_count) {
                (Some(d), Some(u)) => Some(to_ascii(&format!("↓ {d}  ↑ {u}"))),
                (Some(d), None) => Some(to_ascii(&format!("↓ {d}"))),
                (None, Some(u)) => Some(to_ascii(&format!("↑ {u}"))),
                (None, None) => None,
            };
        let note_rows_h = wrapped_note.len() as u16;
        let h = if two_col {
            (21u16 + note_rows_h).min(area.height.saturating_sub(2))
        } else {
            (22u16 + u16::from(has_dual_ip) + u16::from(streams_detail.is_some()) + note_rows_h)
                .min(area.height.saturating_sub(2))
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
        let disp_isp = if self.privacy { MASK_VISUAL } else { &row.isp };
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
                Span::styled(
                    format!("{label:<kv_w$} "),
                    Style::default().fg(colors.muted),
                ),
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
        let hint_text: Option<(String, ratatui::style::Color)> = if let Some(ref diag) =
            row.diagnosis
        {
            let uni = use_unicode();
            let (icon, col) = if diag.contains("Clean") {
                (if uni { "● " } else { "* " }, colors.down)
            } else if diag.contains("local") || diag.contains("upstream") || diag.contains("Mixed")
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
        let show_note_band = !wrapped_note.is_empty() && inner.height >= 8 + note_rows_h;
        let effective_note_h = if show_note_band { note_rows_h } else { 0 };
        let content_h = inner
            .height
            .saturating_sub((if has_hint { 5 } else { 3 }) + effective_note_h);
        let content_y = inner.y + 1;

        if two_col && inner.width >= 76 {
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Min(38),
                    Constraint::Length(3),
                    Constraint::Length(37),
                ])
                .split(Rect::new(
                    inner.x + 2,
                    content_y,
                    inner.width.saturating_sub(4),
                    content_h,
                ));
            let left_val_budget = (cols[0].width as usize).saturating_sub(kv_w + 1);
            let fit_left = |val: String| -> String {
                if val.chars().count() <= left_val_budget {
                    val
                } else if left_val_budget > 3 {
                    let cut: String = val.chars().take(left_val_budget - 3).collect();
                    format!("{cut}...")
                } else {
                    val.chars().take(left_val_budget).collect()
                }
            };
            let (down_n, down_u) = format_speed_parts(row.download_mbps, self.speed_unit, false);
            let (up_n, up_u) = format_speed_parts(row.upload_mbps, self.speed_unit, false);
            let down_val_txt = match format_speed_range_compact(
                row.down_min_mbps,
                row.down_max_mbps,
                self.speed_unit,
            ) {
                Some(rng) => to_ascii(&format!(
                    "{down_n} {down_u} ({rng} · {:.0} MB)",
                    row.down_mb
                )),
                None => format!("{down_n} {down_u} ({:.1} MB)", row.down_mb),
            };
            let up_val_txt =
                match format_speed_range_compact(row.up_min_mbps, row.up_max_mbps, self.speed_unit)
                {
                    Some(rng) => to_ascii(&format!("{up_n} {up_u} ({rng} · {:.0} MB)", row.up_mb)),
                    None => format!("{up_n} {up_u} ({:.1} MB)", row.up_mb),
                };
            let mut left_lines = vec![
                kv("Tested At", fit_left(row.tested_at.clone()), colors.white),
                Line::from(vec![
                    Span::styled(
                        format!("{:<kv_w$} ", "Download"),
                        Style::default().fg(colors.muted),
                    ),
                    Span::styled(
                        fit_left(down_val_txt),
                        Style::default()
                            .fg(colors.down)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(vec![
                    Span::styled(
                        format!("{:<kv_w$} ", "Upload"),
                        Style::default().fg(colors.muted),
                    ),
                    Span::styled(
                        fit_left(up_val_txt),
                        Style::default().fg(colors.up).add_modifier(Modifier::BOLD),
                    ),
                ]),
            ];
            if let Some(ref strm) = streams_detail {
                left_lines.push(kv("Streams", fit_left(strm.clone()), colors.accent));
            }
            left_lines.extend([
                Line::from(""),
                kv("ISP", fit_left(disp_isp.to_string()), colors.white),
                kv("Location", fit_left(disp_loc.to_string()), colors.white),
                kv("Server", fit_left(srv_disp), colors.accent),
                kv("Edge Node", fit_left(disp_edge), colors.accent),
                kv("Interface", fit_left(disp_iface), colors.accent),
                kv("VPN", fit_left(disp_vpn), colors.accent),
            ]);
            if show_dual_ip {
                if let (Some(ref v4), Some(ref v6)) = (&row_ipv4, &row_ipv6) {
                    left_lines.push(kv("Public IPv4", fit_left(v4.clone()), colors.white));
                    left_lines.push(kv("Public IPv6", fit_left(v6.clone()), colors.white));
                }
            } else {
                left_lines.push(kv("Public IP", fit_left(disp_ip.to_string()), colors.white));
            }
            let right_lines = vec![
                Line::from(vec![
                    Span::styled(
                        format!("{:<kv_w$} ", "Idle Ping"),
                        Style::default().fg(colors.muted),
                    ),
                    Span::styled(
                        lat_detail,
                        Style::default()
                            .fg(colors.warn)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]),
                kv("Jitter", jit_detail, colors.accent),
                kv(
                    "Loss",
                    loss_detail,
                    if row.packet_loss_pct.unwrap_or(0.0) > 0.0 {
                        colors.warn
                    } else {
                        colors.white
                    },
                ),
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
            f.render_widget(Paragraph::new(right_lines), cols[2]);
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
            let (down_n, down_u) = format_speed_parts(row.download_mbps, self.speed_unit, false);
            let (up_n, up_u) = format_speed_parts(row.upload_mbps, self.speed_unit, false);
            let down_compact_txt = match format_speed_range_compact(
                row.down_min_mbps,
                row.down_max_mbps,
                self.speed_unit,
            ) {
                Some(rng) => to_ascii(&format!(
                    "{down_n} {down_u} ({rng} · {:.0} MB)",
                    row.down_mb
                )),
                None => format!("{down_n} {down_u} ({:.1} MB)", row.down_mb),
            };
            let up_compact_txt =
                match format_speed_range_compact(row.up_min_mbps, row.up_max_mbps, self.speed_unit)
                {
                    Some(rng) => to_ascii(&format!("{up_n} {up_u} ({rng} · {:.0} MB)", row.up_mb)),
                    None => format!("{up_n} {up_u} ({:.1} MB)", row.up_mb),
                };
            let mut lines = vec![
                kv("Tested At", row.tested_at.clone(), colors.white),
                kv("Idle Ping", lat_detail, colors.warn),
                kv("Jitter", jit_detail, colors.accent),
                kv("Loss", loss_detail, colors.white),
                kv("Loaded", loaded_compact, colors.accent),
                kv("Download", down_compact_txt, colors.down),
                kv("Upload", up_compact_txt, colors.up),
            ];
            if let Some(ref strm) = streams_detail {
                lines.push(kv("Streams", strm.clone(), colors.accent));
            }
            lines.extend([
                kv("ISP", disp_isp.to_string(), colors.white),
                kv("Location", disp_loc.to_string(), colors.white),
                kv("Server", srv_disp, colors.accent),
                kv("Edge Node", disp_edge, colors.accent),
                kv("Interface", disp_iface, colors.accent),
                kv("VPN", disp_vpn, colors.accent),
            ]);
            if show_dual_ip {
                if let (Some(ref v4), Some(ref v6)) = (&row_ipv4, &row_ipv6) {
                    lines.push(kv("Public IPv4", v4.clone(), colors.white));
                    lines.push(kv("Public IPv6", v6.clone(), colors.white));
                }
            } else {
                lines.push(kv("Public IP", disp_ip.to_string(), colors.white));
            }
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

        if show_note_band {
            let note_y = inner.y
                + inner
                    .height
                    .saturating_sub((if has_hint { 4 } else { 2 }) + effective_note_h);
            let icon = if use_unicode() { "✎ " } else { "+ " };
            let mut note_lines: Vec<Line<'static>> = Vec::with_capacity(wrapped_note.len());
            for (idx, chunk) in wrapped_note.iter().enumerate() {
                if idx == 0 {
                    note_lines.push(Line::from(vec![
                        Span::styled(
                            format!("{:<kv_w$} ", "Note"),
                            Style::default().fg(colors.muted),
                        ),
                        Span::styled(icon, Style::default().fg(colors.accent)),
                        Span::styled(chunk.clone(), Style::default().fg(colors.white)),
                    ]));
                } else {
                    note_lines.push(Line::from(vec![
                        Span::raw(" ".repeat(kv_w + 3)),
                        Span::styled(chunk.clone(), Style::default().fg(colors.white)),
                    ]));
                }
            }
            f.render_widget(
                Paragraph::new(note_lines),
                Rect::new(
                    inner.x + 2,
                    note_y,
                    inner.width.saturating_sub(4),
                    effective_note_h,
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
            let detail_footer = if inner.width >= 76 {
                "←/→ Nav   X Compare   Space Sel   N Note   E Export   P Privacy   Esc Close"
            } else {
                "←/→ Nav  X Cmp  N Note  E Exp  P Priv  Esc Close"
            };
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    to_ascii(detail_footer),
                    Style::default().fg(colors.muted),
                )))
                .centered(),
                footer_area,
            );
        }
    }

    fn handle_compare_space(&mut self, from_detail: bool) -> Option<String> {
        let vis = self.visible_row_indices();
        let &real_idx = vis.get(self.selected_idx)?;
        let id = self.rows[real_idx].id;
        match apply_compare_space(&mut self.compare_baseline_id, id) {
            CompareSpaceAction::Selected(sel_id) => {
                let msg = format!(
                    "Selected run #{sel_id} — move to another run and press [Space] to compare."
                );
                if !self.testing {
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = to_ascii(&msg);
                    }
                }
                Some(msg)
            }
            CompareSpaceAction::Cleared(sel_id) => {
                let msg = format!("Cleared compare selection (#{sel_id}).");
                if !self.testing {
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = msg.clone();
                    }
                }
                Some(msg)
            }
            CompareSpaceAction::OpenCompare(a_id, b_id) => {
                self.compare_a_id = Some(a_id);
                self.compare_b_id = Some(b_id);
                self.compare_return_to_detail = from_detail;
                self.compare_cursor = 0;
                self.compare_scroll = 0;
                self.compare_feedback = None;
                self.modal = ModalKind::Compare;
                let msg = format!("Comparing run #{a_id} vs #{b_id}.");
                if !self.testing {
                    if let Ok(mut st) = self.runner.state.lock() {
                        st.status = msg.clone();
                    }
                }
                Some(msg)
            }
        }
    }

    fn close_compare_modal(&mut self) {
        // Keep the first selection (`compare_baseline_id`) checked, unselect the
        // second run (`compare_a_id`/`compare_b_id` cleared), and park the cursor
        // on the second run so the user can move elsewhere and hit [Space] again.
        let second_id = self.compare_b_id;
        self.compare_a_id = None;
        self.compare_b_id = None;
        self.compare_cursor = 0;
        self.compare_scroll = 0;
        self.compare_feedback = None;
        if let Some(target_id) = second_id {
            let vis = self.visible_row_indices();
            if let Some(pos) = vis.iter().position(|&idx| self.rows[idx].id == target_id) {
                self.selected_idx = pos;
            }
        }
        self.modal = if self.compare_return_to_detail {
            ModalKind::Detail
        } else {
            ModalKind::None
        };
    }

    fn open_compare_modal(&mut self, from_detail: bool) {
        let vis_ids: Vec<i64> = self
            .visible_row_indices()
            .into_iter()
            .map(|i| self.rows[i].id)
            .collect();
        let Some((a_id, b_id)) =
            resolve_tui_compare_ids(&vis_ids, self.selected_idx, self.compare_baseline_id)
        else {
            if !self.testing {
                if let Ok(mut st) = self.runner.state.lock() {
                    st.status = "Need at least 2 visible runs to compare.".to_string();
                }
            }
            return;
        };
        self.compare_a_id = Some(a_id);
        self.compare_b_id = Some(b_id);
        self.compare_return_to_detail = from_detail;
        self.compare_cursor = 0;
        self.compare_scroll = 0;
        self.compare_feedback = None;
        self.modal = ModalKind::Compare;
    }

    fn render_compare_modal(
        &mut self,
        f: &mut Frame,
        area: Rect,
        colors: &TuiColors,
        border_type: BorderType,
    ) {
        let (Some(a_row), Some(b_row)) = (
            self.compare_a_id
                .and_then(|id| self.rows.iter().find(|r| r.id == id)),
            self.compare_b_id
                .and_then(|id| self.rows.iter().find(|r| r.id == id)),
        ) else {
            return;
        };
        let report = build_comparison(a_row, b_row, self.privacy, self.speed_unit);
        let uni = use_unicode();
        let w = 98u16.min(area.width.saturating_sub(4));
        let h = 26u16.min(area.height.saturating_sub(2));
        let rect = Rect::new(
            area.width.saturating_sub(w) / 2,
            area.height.saturating_sub(h) / 2,
            w,
            h,
        );
        f.render_widget(Clear, rect);

        let d = &report.deltas;
        // Tally across every comparable metric row that displays a winner dot
        // in the table so the top-right badge always matches the visible `●` dots 1:1.
        let all_sentiments = [
            d.download_mbps.sentiment,
            d.upload_mbps.sentiment,
            d.ping_ms.sentiment,
            d.jitter_ms.sentiment,
            d.packet_loss_pct.sentiment,
            d.down_loaded_med_ms.sentiment,
            d.down_loaded_p95_ms.sentiment,
            d.up_loaded_med_ms.sentiment,
            d.up_loaded_p95_ms.sentiment,
            d.down_bloat_ms.sentiment,
            d.up_bloat_ms.sentiment,
            d.score_sentiment,
        ];
        let b_wins = all_sentiments
            .iter()
            .filter(|&&s| s == DeltaSentiment::Better)
            .count();
        let a_wins = all_sentiments
            .iter()
            .filter(|&&s| s == DeltaSentiment::Worse)
            .count();
        let dash = if uni { "–" } else { "-" };
        let (verdict_txt, verdict_col) = if b_wins > a_wins {
            (format!("B wins {b_wins}{dash}{a_wins}"), colors.down)
        } else if a_wins > b_wins {
            (format!("A wins {a_wins}{dash}{b_wins}"), colors.accent)
        } else if a_wins > 0 {
            (format!("Split {a_wins}{dash}{b_wins}"), colors.warn)
        } else {
            ("Even".to_string(), colors.muted)
        };

        let title_icon = if uni { "⇄ " } else { "<> " };
        let mut right_spans = vec![Span::styled(
            format!(" {verdict_txt} "),
            Style::default()
                .fg(verdict_col)
                .add_modifier(Modifier::BOLD),
        )];
        if self.privacy {
            right_spans.push(Span::styled(
                to_ascii("· "),
                Style::default().fg(colors.muted),
            ));
            right_spans.push(Span::styled(
                format!("{} PRIVACY ", glyph("lock")),
                Style::default()
                    .fg(colors.warn)
                    .add_modifier(Modifier::BOLD),
            ));
        }

        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(border_type)
            .border_style(Style::default().fg(colors.accent))
            .title(Span::styled(
                format!(
                    " {title_icon}COMPARE #{} vs #{} ",
                    report.baseline_id, report.target_id
                ),
                Style::default()
                    .fg(colors.accent)
                    .add_modifier(Modifier::BOLD),
            ))
            .title(Line::from(right_spans).right_aligned());
        let inner = block.inner(rect);
        f.render_widget(block, rect);
        if inner.height < 6 || inner.width < 36 {
            return;
        }

        let content_w = inner.width.saturating_sub(4) as usize;
        let sep_y = inner.y + inner.height.saturating_sub(2);
        let footer_y = inner.y + inner.height.saturating_sub(1);
        let body_h = sep_y.saturating_sub(inner.y) as usize;

        let is_light = self.theme == "solarized-light";
        let hdr_bg = if self.no_color {
            ratatui::style::Color::Reset
        } else if is_light {
            ratatui::style::Color::Indexed(253)
        } else {
            ratatui::style::Color::Indexed(235)
        };

        let trunc_cell = |s: &str, max_w: usize, uni: bool| -> String {
            let total_w = Span::raw(s).width();
            if total_w <= max_w {
                return s.to_string();
            }
            let ell = if uni { "…" } else { "." };
            let keep = max_w.saturating_sub(1);
            let mut out = String::new();
            let mut used = 0usize;
            for g in Span::raw(s).styled_graphemes(Style::default()) {
                let gw = Span::raw(g.symbol).width();
                if used + gw > keep {
                    break;
                }
                out.push_str(g.symbol);
                used += gw;
            }
            out.push_str(ell);
            out
        };
        let pad_left_cells = |s: &str, width: usize| -> String {
            let w = Span::raw(s).width();
            if w >= width {
                s.to_string()
            } else {
                format!("{}{s}", " ".repeat(width - w))
            }
        };
        let pad_right_cells = |s: &str, width: usize| -> String {
            let w = Span::raw(s).width();
            if w >= width {
                s.to_string()
            } else {
                format!("{s}{}", " ".repeat(width - w))
            }
        };
        let sentiment_col = |s: DeltaSentiment| -> ratatui::style::Color {
            match s {
                DeltaSentiment::Better => colors.down,
                DeltaSentiment::Worse => colors.warn,
                DeltaSentiment::Same | DeltaSentiment::Unknown => colors.muted,
            }
        };

        let vbar = if uni { " │ " } else { " | " };
        let hch = if uni { "─" } else { "-" };
        let jch = if uni { "─┼─" } else { "-+-" };

        // Each entry is `(line, is_selectable, has_section_header_above)`.
        let mut lines: Vec<(Line<'static>, bool, bool)> = Vec::with_capacity(32);

        // 1. Optional side-by-side Notes band (shown only when either run has a note)
        if !report.baseline_note.is_empty() || !report.target_note.is_empty() {
            let half_l = content_w.saturating_sub(3) / 2;
            let half_r = content_w.saturating_sub(3 + half_l);
            let note_icon = if uni { "✎ " } else { "+ " };
            let note_l_w = half_l.saturating_sub(5).max(10);
            let note_r_w = half_r.saturating_sub(5).max(10);
            let a_notes = if report.baseline_note.is_empty() {
                Vec::new()
            } else {
                wrap_text_lines(&report.baseline_note, note_l_w, 2, true)
            };
            let b_notes = if report.target_note.is_empty() {
                Vec::new()
            } else {
                wrap_text_lines(&report.target_note, note_r_w, 2, true)
            };
            let note_rows = a_notes.len().max(b_notes.len());
            for i in 0..note_rows {
                let mut row_spans = Vec::with_capacity(8);
                if let Some(chunk) = a_notes.get(i) {
                    if i == 0 {
                        row_spans.push(Span::styled(note_icon, Style::default().fg(colors.accent)));
                        row_spans.push(Span::styled("A: ", Style::default().fg(colors.muted)));
                    } else {
                        row_spans.push(Span::raw("     "));
                    }
                    row_spans.push(Span::styled(
                        pad_right_cells(chunk, note_l_w),
                        Style::default().fg(colors.white),
                    ));
                } else {
                    row_spans.push(Span::raw(" ".repeat(half_l)));
                }
                row_spans.push(Span::styled(vbar, Style::default().fg(colors.muted)));
                if let Some(chunk) = b_notes.get(i) {
                    if i == 0 {
                        row_spans.push(Span::styled(note_icon, Style::default().fg(colors.down)));
                        row_spans.push(Span::styled("B: ", Style::default().fg(colors.muted)));
                    } else {
                        row_spans.push(Span::raw("     "));
                    }
                    row_spans.push(Span::styled(
                        pad_right_cells(chunk, note_r_w),
                        Style::default().fg(colors.white),
                    ));
                } else {
                    row_spans.push(Span::raw(" ".repeat(half_r)));
                }
                lines.push((Line::from(row_spans), false, false));
            }
        }

        // 2. Responsive structured table columns: Metric │ Baseline #A │ Target #B │ Delta
        let label_w = if content_w >= 82 { 15usize } else { 14usize };
        let val_w = if content_w >= 82 { 17usize } else { 16usize };
        let delta_w = content_w.saturating_sub(label_w + val_w * 2 + 9).max(12);
        let junc_rule = format!(
            "{}{jch}{}{jch}{}{jch}{}",
            hch.repeat(label_w),
            hch.repeat(val_w),
            hch.repeat(val_w),
            hch.repeat(delta_w)
        );
        let full_rule = hch.repeat(content_w);

        if !lines.is_empty() {
            lines.push((
                Line::from(Span::styled(
                    full_rule.clone(),
                    Style::default().fg(colors.muted),
                )),
                false,
                false,
            ));
        }
        // Shaded table header row
        let h_metric = pad_right_cells("Metric", label_w);
        let h_a = pad_left_cells(
            &trunc_cell(&format!("Baseline #{}", report.baseline_id), val_w, uni),
            val_w,
        );
        let h_b = pad_left_cells(
            &trunc_cell(&format!("Target #{}", report.target_id), val_w, uni),
            val_w,
        );
        let h_d = pad_right_cells("Delta", delta_w);
        let hdr_sep = Style::default().fg(colors.muted).bg(hdr_bg);
        lines.push((
            Line::from(vec![
                Span::styled(
                    h_metric,
                    Style::default()
                        .fg(colors.muted)
                        .bg(hdr_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(vbar, hdr_sep),
                Span::styled(
                    h_a,
                    Style::default()
                        .fg(colors.accent)
                        .bg(hdr_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(vbar, hdr_sep),
                Span::styled(
                    h_b,
                    Style::default()
                        .fg(colors.white)
                        .bg(hdr_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(vbar, hdr_sep),
                Span::styled(
                    h_d,
                    Style::default()
                        .fg(colors.muted)
                        .bg(hdr_bg)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            false,
            false,
        ));
        lines.push((
            Line::from(Span::styled(
                junc_rule.clone(),
                Style::default().fg(colors.muted),
            )),
            false,
            false,
        ));

        let push_section =
            |lines: &mut Vec<(Line<'static>, bool, bool)>, title: &str, with_spacer: bool| {
                if with_spacer {
                    lines.push((
                        Line::from(vec![
                            Span::raw(" ".repeat(label_w)),
                            Span::styled(vbar, Style::default().fg(colors.muted)),
                            Span::raw(" ".repeat(val_w)),
                            Span::styled(vbar, Style::default().fg(colors.muted)),
                            Span::raw(" ".repeat(val_w)),
                            Span::styled(vbar, Style::default().fg(colors.muted)),
                            Span::raw(" ".repeat(delta_w)),
                        ]),
                        false,
                        false,
                    ));
                }
                lines.push((
                    Line::from(vec![
                        Span::styled(
                            pad_right_cells(&trunc_cell(title, label_w, uni), label_w),
                            Style::default()
                                .fg(colors.accent)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(vbar, Style::default().fg(colors.muted)),
                        Span::raw(" ".repeat(val_w)),
                        Span::styled(vbar, Style::default().fg(colors.muted)),
                        Span::raw(" ".repeat(val_w)),
                        Span::styled(vbar, Style::default().fg(colors.muted)),
                        Span::raw(" ".repeat(delta_w)),
                    ]),
                    false,
                    false,
                ));
            };

        let push_metric = |lines: &mut Vec<(Line<'static>, bool, bool)>,
                           label: &str,
                           va: String,
                           vb: String,
                           delta_raw: String,
                           numeric_delta: Option<f64>,
                           sent: DeltaSentiment,
                           is_score: bool,
                           has_header_above: bool| {
            let row_bg = ratatui::style::Color::Reset;
            let sep_st = Style::default().fg(colors.muted);

            let win_mark = if uni { "● " } else { "* " };
            let lbl = pad_right_cells(&trunc_cell(&to_ascii(label), label_w, uni), label_w);

            let score_color = |g: &str| -> ratatui::style::Color {
                match g {
                    "A+" | "A" => colors.down,
                    "B" => colors.accent,
                    "C" | "D" => colors.warn,
                    "F" => ratatui::style::Color::Indexed(174),
                    _ => colors.muted,
                }
            };

            let (a_span, b_span) = if is_score {
                // Keep transparent background and avoid stacking two icons;
                // use the standard `●` winner mark on the winning grade and
                // color grades cleanly by sentiment / grade tier.
                let sa_raw = if sent == DeltaSentiment::Worse {
                    format!("{win_mark}{}", to_ascii(&va))
                } else {
                    to_ascii(&va)
                };
                let sb_raw = if sent == DeltaSentiment::Better {
                    format!("{win_mark}{}", to_ascii(&vb))
                } else {
                    to_ascii(&vb)
                };
                let sa_pad = pad_left_cells(&trunc_cell(&sa_raw, val_w, uni), val_w);
                let sb_pad = pad_left_cells(&trunc_cell(&sb_raw, val_w, uni), val_w);
                // Match every other metric row's winner/loser semantics when a
                // winner exists (so e.g. F -> C never colors winner C amber,
                // and A+ -> A never colors regressed A green); preserve the
                // grade's tier color on ties or single-sided scores.
                let (st_a, st_b) = match sent {
                    DeltaSentiment::Better => (
                        Style::default().fg(colors.muted),
                        Style::default()
                            .fg(colors.down)
                            .add_modifier(Modifier::BOLD),
                    ),
                    DeltaSentiment::Worse => (
                        Style::default()
                            .fg(colors.down)
                            .add_modifier(Modifier::BOLD),
                        Style::default().fg(colors.warn),
                    ),
                    DeltaSentiment::Same | DeltaSentiment::Unknown => (
                        Style::default()
                            .fg(score_color(&va))
                            .add_modifier(Modifier::BOLD),
                        Style::default()
                            .fg(score_color(&vb))
                            .add_modifier(Modifier::BOLD),
                    ),
                };
                (Span::styled(sa_pad, st_a), Span::styled(sb_pad, st_b))
            } else {
                let sa_raw = if sent == DeltaSentiment::Worse {
                    format!("{win_mark}{va}")
                } else {
                    va
                };
                let sb_raw = if sent == DeltaSentiment::Better {
                    format!("{win_mark}{vb}")
                } else {
                    vb
                };
                let sa = pad_left_cells(&trunc_cell(&sa_raw, val_w, uni), val_w);
                let sb = pad_left_cells(&trunc_cell(&sb_raw, val_w, uni), val_w);
                let (a_st, b_st) = match sent {
                    DeltaSentiment::Better => (
                        Style::default().fg(colors.muted).bg(row_bg),
                        Style::default()
                            .fg(colors.down)
                            .bg(row_bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    DeltaSentiment::Worse => (
                        Style::default()
                            .fg(colors.down)
                            .bg(row_bg)
                            .add_modifier(Modifier::BOLD),
                        Style::default().fg(colors.warn).bg(row_bg),
                    ),
                    DeltaSentiment::Same | DeltaSentiment::Unknown => (
                        Style::default()
                            .fg(if sa.trim() == "—" || sa.trim() == "-" {
                                colors.muted
                            } else {
                                colors.white
                            })
                            .bg(row_bg),
                        Style::default()
                            .fg(if sb.trim() == "—" || sb.trim() == "-" {
                                colors.muted
                            } else {
                                colors.white
                            })
                            .bg(row_bg),
                    ),
                };
                (Span::styled(sa, a_st), Span::styled(sb, b_st))
            };

            let delta_disp = match (sent, numeric_delta) {
                (DeltaSentiment::Better | DeltaSentiment::Worse, Some(v)) if uni => {
                    let dir = if v > 0.0 {
                        "▲ "
                    } else if v < 0.0 {
                        "▼ "
                    } else {
                        ""
                    };
                    format!("{dir}{delta_raw}")
                }
                (DeltaSentiment::Same, _) if delta_raw == "same" => {
                    if uni {
                        "· same".to_string()
                    } else {
                        ". same".to_string()
                    }
                }
                _ => delta_raw,
            };
            let sd = pad_right_cells(&trunc_cell(&delta_disp, delta_w, uni), delta_w);
            let d_style = if matches!(sent, DeltaSentiment::Better | DeltaSentiment::Worse) {
                Style::default()
                    .fg(sentiment_col(sent))
                    .bg(row_bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(colors.muted).bg(row_bg)
            };

            lines.push((
                Line::from(vec![
                    Span::styled(lbl, Style::default().fg(colors.muted).bg(row_bg)),
                    Span::styled(vbar, sep_st),
                    a_span,
                    Span::styled(vbar, sep_st),
                    b_span,
                    Span::styled(vbar, sep_st),
                    Span::styled(sd, d_style),
                ]),
                true,
                has_header_above,
            ));
        };

        let unit = report.speed_unit;
        // Reserve 2 cells for the `▲ ` / `▼ ` prefix in Unicode mode so a percentage
        // is only shown when the entire `(+N%)` suffix fits cleanly without clipping.
        let delta_budget = if uni {
            delta_w.saturating_sub(2)
        } else {
            delta_w
        };
        let fmt_spd_d = |m: &crate::compare::MetricDelta| -> String {
            format_speed_delta_fit(m, unit, delta_budget)
        };
        let fmt_ms_d =
            |m: &crate::compare::MetricDelta| -> String { format_ms_delta_fit(m, delta_budget) };
        // Tested At row right inside the table, above THROUGHPUT
        push_metric(
            &mut lines,
            "Tested At",
            report.baseline_at.clone(),
            report.target_at.clone(),
            format_time_span_delta(&report.baseline_at, &report.target_at),
            None,
            DeltaSentiment::Same,
            false,
            false,
        );
        push_section(&mut lines, "THROUGHPUT", true);
        push_metric(
            &mut lines,
            "Download",
            format_speed_val(d.download_mbps.baseline, unit),
            format_speed_val(d.download_mbps.target, unit),
            fmt_spd_d(&d.download_mbps),
            d.download_mbps.delta,
            d.download_mbps.sentiment,
            false,
            true,
        );
        if report.down_range_a.is_some() || report.down_range_b.is_some() {
            push_metric(
                &mut lines,
                "Download Range",
                format_range_str(report.down_range_a, unit),
                format_range_str(report.down_range_b, unit),
                to_ascii("·"),
                None,
                DeltaSentiment::Same,
                false,
                false,
            );
        }
        push_metric(
            &mut lines,
            "Upload",
            format_speed_val(d.upload_mbps.baseline, unit),
            format_speed_val(d.upload_mbps.target, unit),
            fmt_spd_d(&d.upload_mbps),
            d.upload_mbps.delta,
            d.upload_mbps.sentiment,
            false,
            false,
        );
        if report.up_range_a.is_some() || report.up_range_b.is_some() {
            push_metric(
                &mut lines,
                "Upload Range",
                format_range_str(report.up_range_a, unit),
                format_range_str(report.up_range_b, unit),
                to_ascii("·"),
                None,
                DeltaSentiment::Same,
                false,
                false,
            );
        }
        if report.down_streams_a.is_some()
            || report.down_streams_b.is_some()
            || report.up_streams_a.is_some()
            || report.up_streams_b.is_some()
        {
            push_metric(
                &mut lines,
                "Streams",
                format_streams_pair(report.down_streams_a, report.up_streams_a),
                format_streams_pair(report.down_streams_b, report.up_streams_b),
                to_ascii("·"),
                None,
                DeltaSentiment::Same,
                false,
                false,
            );
        }

        push_section(&mut lines, "LATENCY & BLOAT", true);
        push_metric(
            &mut lines,
            "Idle Ping",
            format_ms_val(d.ping_ms.baseline),
            format_ms_val(d.ping_ms.target),
            fmt_ms_d(&d.ping_ms),
            d.ping_ms.delta,
            d.ping_ms.sentiment,
            false,
            true,
        );
        push_metric(
            &mut lines,
            "Jitter",
            format_ms_val(d.jitter_ms.baseline),
            format_ms_val(d.jitter_ms.target),
            fmt_ms_d(&d.jitter_ms),
            d.jitter_ms.delta,
            d.jitter_ms.sentiment,
            false,
            false,
        );
        push_metric(
            &mut lines,
            "Packet Loss",
            format_loss_val(d.packet_loss_pct.baseline),
            format_loss_val(d.packet_loss_pct.target),
            format_loss_delta(&d.packet_loss_pct),
            d.packet_loss_pct.delta,
            d.packet_loss_pct.sentiment,
            false,
            false,
        );
        if d.down_loaded_med_ms.baseline.is_some() || d.down_loaded_med_ms.target.is_some() {
            push_metric(
                &mut lines,
                "Down Loaded",
                format_ms_val(d.down_loaded_med_ms.baseline),
                format_ms_val(d.down_loaded_med_ms.target),
                fmt_ms_d(&d.down_loaded_med_ms),
                d.down_loaded_med_ms.delta,
                d.down_loaded_med_ms.sentiment,
                false,
                false,
            );
        }
        if d.down_loaded_p95_ms.baseline.is_some() || d.down_loaded_p95_ms.target.is_some() {
            push_metric(
                &mut lines,
                "Down p95",
                format_ms_val(d.down_loaded_p95_ms.baseline),
                format_ms_val(d.down_loaded_p95_ms.target),
                fmt_ms_d(&d.down_loaded_p95_ms),
                d.down_loaded_p95_ms.delta,
                d.down_loaded_p95_ms.sentiment,
                false,
                false,
            );
        }
        if d.up_loaded_med_ms.baseline.is_some() || d.up_loaded_med_ms.target.is_some() {
            push_metric(
                &mut lines,
                "Up Loaded",
                format_ms_val(d.up_loaded_med_ms.baseline),
                format_ms_val(d.up_loaded_med_ms.target),
                fmt_ms_d(&d.up_loaded_med_ms),
                d.up_loaded_med_ms.delta,
                d.up_loaded_med_ms.sentiment,
                false,
                false,
            );
        }
        if d.up_loaded_p95_ms.baseline.is_some() || d.up_loaded_p95_ms.target.is_some() {
            push_metric(
                &mut lines,
                "Up p95",
                format_ms_val(d.up_loaded_p95_ms.baseline),
                format_ms_val(d.up_loaded_p95_ms.target),
                fmt_ms_d(&d.up_loaded_p95_ms),
                d.up_loaded_p95_ms.delta,
                d.up_loaded_p95_ms.sentiment,
                false,
                false,
            );
        }
        if d.down_bloat_ms.baseline.is_some() || d.down_bloat_ms.target.is_some() {
            push_metric(
                &mut lines,
                "Down Bloat",
                format_ms_val(d.down_bloat_ms.baseline),
                format_ms_val(d.down_bloat_ms.target),
                fmt_ms_d(&d.down_bloat_ms),
                d.down_bloat_ms.delta,
                d.down_bloat_ms.sentiment,
                false,
                false,
            );
        }
        if d.up_bloat_ms.baseline.is_some() || d.up_bloat_ms.target.is_some() {
            push_metric(
                &mut lines,
                "Up Bloat",
                format_ms_val(d.up_bloat_ms.baseline),
                format_ms_val(d.up_bloat_ms.target),
                fmt_ms_d(&d.up_bloat_ms),
                d.up_bloat_ms.delta,
                d.up_bloat_ms.sentiment,
                false,
                false,
            );
        }
        if d.score_baseline.is_some() || d.score_target.is_some() {
            let sa = d.score_baseline.as_deref().unwrap_or("—");
            let sb = d.score_target.as_deref().unwrap_or("—");
            let fit_score_delta = |tag: &str| {
                let full = to_ascii(&format!("{sa} → {sb} ({tag})"));
                if Span::raw(full.as_str()).width() <= delta_w {
                    full
                } else {
                    to_ascii(&format!("{sa} → {sb}"))
                }
            };
            let score_delta = match d.score_sentiment {
                DeltaSentiment::Better => fit_score_delta("better"),
                DeltaSentiment::Worse => fit_score_delta("worse"),
                DeltaSentiment::Same => "same".to_string(),
                DeltaSentiment::Unknown => to_ascii("—"),
            };
            push_metric(
                &mut lines,
                "blip Score",
                sa.to_string(),
                sb.to_string(),
                score_delta,
                None,
                d.score_sentiment,
                true,
                false,
            );
        }

        // 3. CHANGES section (App Readiness, Gateway Diagnosis, Environment Diff)
        lines.push((
            Line::from(Span::styled(full_rule, Style::default().fg(colors.muted))),
            false,
            false,
        ));
        lines.push((
            Line::from(Span::styled(
                "CHANGES",
                Style::default()
                    .fg(colors.accent)
                    .add_modifier(Modifier::BOLD),
            )),
            false,
            false,
        ));

        let change_budget = content_w.saturating_sub(label_w + 3);
        let arrow_sep = to_ascii(" → ");
        let arrow_w = Span::raw(arrow_sep.as_str()).width();
        let half_change = change_budget.saturating_sub(arrow_w) / 2;
        let rem_change = change_budget.saturating_sub(arrow_w + half_change);

        let mut any_change_row = false;
        let mut first_change_row = true;
        let changed_suit: Vec<_> = report.suitability.iter().filter(|s| s.changed).collect();
        if !changed_suit.is_empty() {
            any_change_row = true;
            let mut spans = vec![
                Span::styled(
                    pad_right_cells("Readiness", label_w),
                    Style::default().fg(colors.muted),
                ),
                Span::styled(vbar, Style::default().fg(colors.muted)),
            ];
            for (idx, s) in changed_suit.iter().enumerate() {
                if idx > 0 {
                    spans.push(Span::styled(
                        to_ascii(" · "),
                        Style::default().fg(colors.muted),
                    ));
                }
                spans.push(Span::styled(
                    format!("{}: ", s.label),
                    Style::default().fg(colors.muted),
                ));
                spans.push(Span::styled(
                    s.baseline.label(),
                    Style::default().fg(colors.accent),
                ));
                spans.push(Span::styled(
                    to_ascii("→"),
                    Style::default().fg(colors.muted),
                ));
                spans.push(Span::styled(
                    s.target.label(),
                    Style::default()
                        .fg(sentiment_col(s.sentiment))
                        .add_modifier(Modifier::BOLD),
                ));
            }
            lines.push((
                Line::from(spans),
                true,
                std::mem::take(&mut first_change_row),
            ));
        }

        if report.diagnosis_a.is_some() || report.diagnosis_b.is_some() {
            any_change_row = true;
            let da = to_ascii(report.diagnosis_a.as_deref().unwrap_or("—"));
            let db = to_ascii(report.diagnosis_b.as_deref().unwrap_or("—"));
            let da_fit = trunc_cell(&da, half_change.max(8), uni);
            let db_fit = trunc_cell(&db, rem_change.max(8), uni);
            lines.push((
                Line::from(vec![
                    Span::styled(
                        pad_right_cells("Diagnosis", label_w),
                        Style::default().fg(colors.muted),
                    ),
                    Span::styled(vbar, Style::default().fg(colors.muted)),
                    Span::styled(da_fit, Style::default().fg(colors.accent)),
                    Span::styled(arrow_sep.clone(), Style::default().fg(colors.muted)),
                    Span::styled(db_fit, Style::default().fg(colors.white)),
                ]),
                true,
                std::mem::take(&mut first_change_row),
            ));
        }

        for e in &report.env_diffs {
            any_change_row = true;
            let va = format_env_value_tui(e.field, &e.baseline, e.baseline_non_empty, self.privacy);
            let vb = format_env_value_tui(e.field, &e.target, e.target_non_empty, self.privacy);
            let va_w = Span::raw(va.as_str()).width();
            let vb_w = Span::raw(vb.as_str()).width();
            let (va_fit, vb_fit) = if va_w + arrow_w + vb_w <= change_budget {
                (va, vb)
            } else {
                (
                    trunc_cell(&va, half_change.max(8), uni),
                    trunc_cell(&vb, rem_change.max(8), uni),
                )
            };
            let target_col = if self.privacy && e.field != "Interface" && e.target_non_empty {
                colors.warn
            } else {
                colors.white
            };
            lines.push((
                Line::from(vec![
                    Span::styled(
                        pad_right_cells(e.field, label_w),
                        Style::default().fg(colors.muted),
                    ),
                    Span::styled(vbar, Style::default().fg(colors.muted)),
                    Span::styled(va_fit, Style::default().fg(colors.accent)),
                    Span::styled(arrow_sep.clone(), Style::default().fg(colors.muted)),
                    Span::styled(vb_fit, Style::default().fg(target_col)),
                ]),
                true,
                std::mem::take(&mut first_change_row),
            ));
        }

        if !any_change_row {
            lines.push((
                Line::from(Span::styled(
                    trunc_cell(
                        "Same server, edge, interface, VPN, public IP, and readiness",
                        content_w,
                        uni,
                    ),
                    Style::default().fg(colors.muted),
                )),
                true,
                std::mem::take(&mut first_change_row),
            ));
        }

        let total_lines = lines.len();
        let selectable_lines: Vec<(usize, bool)> = lines
            .iter()
            .enumerate()
            .filter_map(|(idx, (_, sel, hdr))| sel.then_some((idx, *hdr)))
            .collect();
        let (cursor, scroll) = compute_compare_viewport(
            self.compare_cursor,
            self.compare_scroll,
            &selectable_lines,
            total_lines,
            body_h,
        );
        self.compare_cursor = cursor;
        self.compare_scroll = scroll;

        let sel_line_idx = selectable_lines.get(cursor).map(|&(idx, _)| idx);
        let max_scroll = total_lines.saturating_sub(body_h);
        let visible_lines: Vec<Line<'static>> = lines
            .into_iter()
            .enumerate()
            .skip(scroll)
            .take(body_h)
            .map(|(idx, (line, _, _))| {
                if Some(idx) != sel_line_idx {
                    return line;
                }
                let span_count = line.spans.len();
                let mut sel_spans: Vec<Span<'static>> = Vec::with_capacity(span_count + 1);
                let mut used_w = 0usize;
                for (si, sp) in line.spans.into_iter().enumerate() {
                    used_w += sp.width();
                    let new_style = if self.no_color {
                        let mut st = Style::default().fg(colors.select_fg).bg(colors.select_bg);
                        if (si == 0 && span_count > 1)
                            || sp.style.add_modifier.contains(Modifier::BOLD)
                        {
                            st = st.add_modifier(Modifier::BOLD);
                        }
                        st
                    } else if si == 0 {
                        let mut st = sp.style.fg(colors.select_fg).bg(colors.select_bg);
                        if span_count > 1 {
                            st = st.add_modifier(Modifier::BOLD);
                        }
                        st
                    } else {
                        sp.style.bg(colors.select_bg)
                    };
                    sel_spans.push(Span::styled(sp.content, new_style));
                }
                if used_w < content_w {
                    sel_spans.push(Span::styled(
                        " ".repeat(content_w - used_w),
                        Style::default().bg(colors.select_bg),
                    ));
                }
                Line::from(sel_spans)
            })
            .collect();
        f.render_widget(
            Paragraph::new(visible_lines),
            Rect::new(
                inner.x + 2,
                inner.y,
                inner.width.saturating_sub(4),
                body_h as u16,
            ),
        );
        if let Some(s_idx) = sel_line_idx {
            if s_idx >= scroll && s_idx < scroll + body_h {
                let gutter_y = inner.y + (s_idx - scroll) as u16;
                let cursor_ch = if uni { "▸" } else { ">" };
                let cursor_st = if self.no_color {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                        .fg(colors.accent)
                        .add_modifier(Modifier::BOLD)
                };
                f.render_widget(
                    Paragraph::new(Span::styled(cursor_ch, cursor_st)),
                    Rect::new(inner.x + 1, gutter_y, 1, 1),
                );
            }
        }

        // Separator + optional row/scroll indicator + feedback or footer shortcuts
        f.render_widget(
            Paragraph::new(to_ascii(&"─".repeat(inner.width as usize)))
                .style(Style::default().fg(colors.muted)),
            Rect::new(inner.x, sep_y, inner.width, 1),
        );
        if max_scroll > 0 && !selectable_lines.is_empty() {
            let mut arrows = String::new();
            if scroll > 0 {
                arrows.push_str(&to_ascii("↑"));
            }
            if scroll < max_scroll {
                arrows.push_str(&to_ascii("↓"));
            }
            let ind = if arrows.is_empty() {
                format!(" {}/{} ", cursor + 1, selectable_lines.len())
            } else {
                format!(" {arrows} {}/{} ", cursor + 1, selectable_lines.len())
            };
            let ind_w = Span::raw(ind.as_str()).width() as u16;
            if inner.width > ind_w + 4 {
                f.render_widget(
                    Paragraph::new(Span::styled(ind, Style::default().fg(colors.accent))),
                    Rect::new(inner.x + inner.width - ind_w - 2, sep_y, ind_w, 1),
                );
            }
        }

        let active_fb = self
            .compare_feedback
            .as_ref()
            .filter(|(_, _, ts)| ts.elapsed().as_secs() < 4);
        if let Some((msg, ok, _)) = active_fb {
            let icon = if *ok {
                if uni {
                    "● "
                } else {
                    "* "
                }
            } else if uni {
                "▲ "
            } else {
                "! "
            };
            let col = if *ok { colors.down } else { colors.warn };
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    format!("{icon}{msg}"),
                    Style::default().fg(col).add_modifier(Modifier::BOLD),
                )))
                .centered(),
                Rect::new(inner.x + 2, footer_y, inner.width.saturating_sub(4), 1),
            );
        } else {
            let footer_txt = if inner.width >= 76 {
                "←/→ Step B   ↑/↓ Row   S Swap   Y Copy MD   P Privacy   Esc Close"
            } else {
                "←/→ Step  ↑/↓ Row  S Swap  Y Copy  P Priv  Esc Close"
            };
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    to_ascii(footer_txt),
                    Style::default().fg(colors.muted),
                )))
                .centered(),
                Rect::new(inner.x + 2, footer_y, inner.width.saturating_sub(4), 1),
            );
        }
    }

    fn open_note_modal(&mut self, from_detail: bool) {
        let vis = self.visible_row_indices();
        let Some(&real_idx) = vis.get(self.selected_idx) else {
            return;
        };
        let row = &self.rows[real_idx];
        self.note_edit_run_id = Some(row.id);
        self.note_edit_buf = row.note.clone();
        self.note_edit_cursor = self.note_edit_buf.chars().count();
        self.note_edit_error = None;
        self.note_edit_feedback = None;
        self.note_edit_return_to_detail = from_detail;
        self.modal = ModalKind::EditNote;
    }

    fn render_note_modal(
        &self,
        f: &mut Frame,
        area: Rect,
        colors: &TuiColors,
        border_type: BorderType,
    ) {
        let Some(run_id) = self.note_edit_run_id else {
            return;
        };
        let row = self.rows.iter().find(|r| r.id == run_id);
        let w = 74u16.min(area.width.saturating_sub(4));
        let h = 13u16.min(area.height.saturating_sub(2));
        let rect = Rect::new(
            area.width.saturating_sub(w) / 2,
            area.height.saturating_sub(h) / 2,
            w,
            h,
        );
        f.render_widget(Clear, rect);

        let cur_len = self.note_edit_buf.chars().count();
        let count_col = if cur_len >= 220 {
            colors.warn
        } else {
            colors.muted
        };
        let uni = use_unicode();
        let title_icon = if uni { "✎ " } else { "+ " };
        let border_col = if self.note_edit_error.is_some() {
            colors.warn
        } else {
            colors.accent
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(border_type)
            .border_style(Style::default().fg(border_col))
            .title(Span::styled(
                format!(" {title_icon}NOTE FOR RUN #{run_id} "),
                Style::default().fg(border_col).add_modifier(Modifier::BOLD),
            ))
            .title(
                Line::from(Span::styled(
                    format!(" {cur_len}/{MAX_RUN_NOTE_LEN} "),
                    Style::default().fg(count_col),
                ))
                .right_aligned(),
            );
        let inner = block.inner(rect);
        f.render_widget(block, rect);
        if inner.height < 7 {
            return;
        }

        let sep1_y = inner.y + inner.height.saturating_sub(4);
        let status_y = inner.y + inner.height.saturating_sub(3);
        let sep2_y = inner.y + inner.height.saturating_sub(2);
        let footer_y = inner.y + inner.height.saturating_sub(1);

        let top_pad: u16 = if inner.height >= 11 { 1 } else { 0 };
        let ctx_y = inner.y + top_pad;
        if let Some(r) = row {
            let (dn, du) = format_speed_parts(r.download_mbps, self.speed_unit, false);
            let (un, uu) = format_speed_parts(r.upload_mbps, self.speed_unit, false);
            let sep = to_ascii("  ·  ");
            let ctx_line = Line::from(vec![
                Span::styled(r.tested_at.clone(), Style::default().fg(colors.white)),
                Span::styled(sep.clone(), Style::default().fg(colors.muted)),
                Span::styled(
                    to_ascii(&format!("↓ {dn} {du}")),
                    Style::default().fg(colors.down),
                ),
                Span::styled(sep.clone(), Style::default().fg(colors.muted)),
                Span::styled(
                    to_ascii(&format!("↑ {un} {uu}")),
                    Style::default().fg(colors.up),
                ),
                Span::styled(sep, Style::default().fg(colors.muted)),
                Span::styled(
                    format!("{:.1} ms", r.ping_ms),
                    Style::default().fg(colors.warn),
                ),
            ]);
            f.render_widget(
                Paragraph::new(ctx_line),
                Rect::new(inner.x + 2, ctx_y, inner.width.saturating_sub(4), 1),
            );
        }

        let editor_y = ctx_y + if inner.height >= 10 { 2 } else { 1 };
        let vis_h = sep1_y.saturating_sub(editor_y).clamp(1, 3) as usize;
        let rail = if uni { "▎ " } else { "| " };
        let rail_col = if self.note_edit_error.is_some() {
            colors.warn
        } else {
            colors.accent
        };
        let editor_x = inner.x + 2;
        let editor_w = inner.width.saturating_sub(4);
        let text_w = (editor_w as usize).saturating_sub(2).max(12);
        let caret = if uni { "█" } else { "_" };

        let styled_lines: Vec<Line<'static>> = if self.note_edit_buf.is_empty() {
            let mut out = Vec::with_capacity(vis_h);
            out.push(Line::from(vec![
                Span::styled(rail, Style::default().fg(rail_col)),
                Span::styled(caret, Style::default().fg(colors.accent)),
                Span::styled(
                    " e.g. After router firmware update (leave blank to clear)",
                    Style::default().fg(colors.muted),
                ),
            ]));
            for _ in 1..vis_h {
                out.push(Line::from(Span::styled(
                    rail,
                    Style::default().fg(colors.muted),
                )));
            }
            out
        } else {
            let (wrapped, cur_line, cur_col) =
                layout_note_editor_lines(&self.note_edit_buf, self.note_edit_cursor, text_w);
            let scroll = if cur_line >= vis_h {
                cur_line + 1 - vis_h
            } else {
                0
            };
            let cursor_style = if self.no_color {
                Style::default().add_modifier(Modifier::REVERSED)
            } else {
                Style::default()
                    .fg(ratatui::style::Color::Black)
                    .bg(colors.accent)
                    .add_modifier(Modifier::BOLD)
            };
            let mut out = Vec::with_capacity(vis_h);
            for slot in 0..vis_h {
                let line_idx = scroll + slot;
                let has_text = line_idx < wrapped.len() && !wrapped[line_idx].is_empty();
                let is_cur = line_idx == cur_line;
                let this_rail_col = if is_cur || has_text {
                    rail_col
                } else {
                    colors.muted
                };
                if is_cur {
                    let chars = wrapped.get(line_idx).map(Vec::as_slice).unwrap_or(&[]);
                    let before: String = chars[..cur_col.min(chars.len())].iter().collect();
                    let mut spans = vec![Span::styled(rail, Style::default().fg(this_rail_col))];
                    if !before.is_empty() {
                        spans.push(Span::styled(before, Style::default().fg(colors.white)));
                    }
                    if cur_col < chars.len() {
                        let ch_str: String = std::iter::once(chars[cur_col]).collect();
                        spans.push(Span::styled(ch_str, cursor_style));
                        let after: String = chars[cur_col + 1..].iter().collect();
                        if !after.is_empty() {
                            spans.push(Span::styled(after, Style::default().fg(colors.white)));
                        }
                    } else {
                        spans.push(Span::styled(caret, Style::default().fg(colors.accent)));
                    }
                    out.push(Line::from(spans));
                } else if let Some(chars) = wrapped.get(line_idx) {
                    let s: String = chars.iter().collect();
                    out.push(Line::from(vec![
                        Span::styled(rail, Style::default().fg(this_rail_col)),
                        Span::styled(s, Style::default().fg(colors.white)),
                    ]));
                } else {
                    out.push(Line::from(Span::styled(
                        rail,
                        Style::default().fg(colors.muted),
                    )));
                }
            }
            out
        };
        f.render_widget(
            Paragraph::new(styled_lines),
            Rect::new(editor_x, editor_y, editor_w, vis_h as u16),
        );

        let rule = to_ascii(&"─".repeat(inner.width as usize));
        f.render_widget(
            Paragraph::new(rule.as_str()).style(Style::default().fg(colors.muted)),
            Rect::new(inner.x, sep1_y, inner.width, 1),
        );

        let (status_txt, status_style) = if let Some((ref msg, ok)) = self.note_edit_feedback {
            let prefix = if ok {
                if uni {
                    "● "
                } else {
                    "* "
                }
            } else if uni {
                "▲ "
            } else {
                "! "
            };
            let col = if ok { colors.down } else { colors.warn };
            (
                format!("{prefix}{msg}"),
                Style::default().fg(col).add_modifier(Modifier::BOLD),
            )
        } else if let Some(error) = self.note_edit_error {
            let warn_icon = if uni { "▲ " } else { "! " };
            let msg = match error {
                NoteSaveError::MissingRun => {
                    format!(
                        "{warn_icon}Run #{run_id} was deleted. Press Ctrl+Y to copy before closing"
                    )
                }
                NoteSaveError::WriteFailed => {
                    format!("{warn_icon}Could not save note. Press Enter to retry")
                }
            };
            (
                msg,
                Style::default()
                    .fg(colors.warn)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            (
                "Notes stay visible in Privacy Mode & exports".to_string(),
                Style::default().fg(colors.muted),
            )
        };
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(status_txt, status_style))).centered(),
            Rect::new(inner.x + 1, status_y, inner.width.saturating_sub(2), 1),
        );

        f.render_widget(
            Paragraph::new(rule).style(Style::default().fg(colors.muted)),
            Rect::new(inner.x, sep2_y, inner.width, 1),
        );

        let footer_txt = if self.note_edit_error == Some(NoteSaveError::MissingRun) {
            "Ctrl+Y Copy   Esc Discard draft"
        } else {
            "Enter Save   Ctrl+Y Copy   Ctrl+U Clear   Esc Cancel"
        };
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                footer_txt,
                Style::default().fg(colors.muted),
            )))
            .centered(),
            Rect::new(inner.x + 1, footer_y, inner.width.saturating_sub(2), 1),
        );
    }

    fn render_explain_modal(
        &self,
        f: &mut Frame,
        area: Rect,
        colors: &TuiColors,
        border_type: BorderType,
    ) {
        let w = (area.width.saturating_sub(4)).clamp(74, 100);
        let h = (area.height.saturating_sub(2)).clamp(20, 26);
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

        let uni = use_unicode();
        let q = self.help_query.trim();
        let filtering = !q.is_empty();
        let tab_counts = help_tab_match_counts(q);

        let tab_labels_owned: [String; 3] = if filtering {
            [
                format!("Keys ({})", tab_counts[0]),
                format!("Metrics ({})", tab_counts[1]),
                format!("Tips & CLI ({})", tab_counts[2]),
            ]
        } else {
            [
                "Keys".to_string(),
                "Metrics".to_string(),
                "Tips & CLI".to_string(),
            ]
        };
        let tab_refs: [&str; 3] = [
            tab_labels_owned[0].as_str(),
            tab_labels_owned[1].as_str(),
            tab_labels_owned[2].as_str(),
        ];

        let right_controls: Vec<Span<'static>> = if self.help_searching || filtering {
            let caret = if self.help_searching {
                if uni {
                    "█"
                } else {
                    "_"
                }
            } else {
                ""
            };
            let mut spans = vec![
                Span::styled(
                    "/ ",
                    Style::default()
                        .fg(colors.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    self.help_query.clone(),
                    Style::default()
                        .fg(colors.white)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(caret, Style::default().fg(colors.accent)),
            ];
            if !filtering {
                spans.push(Span::styled(
                    " (type to filter)",
                    Style::default().fg(colors.muted),
                ));
            }
            spans.push(Span::raw(" "));
            spans
        } else {
            vec![Span::styled(
                "[/] Filter ",
                Style::default().fg(colors.muted),
            )]
        };

        render_tab_bar(
            f,
            Rect::new(inner.x, inner.y, inner.width, 2),
            &tab_refs,
            self.help_tab as usize,
            right_controls,
            colors,
        );

        let key_st = Style::default()
            .fg(colors.accent)
            .add_modifier(Modifier::BOLD);
        let desc_st = Style::default().fg(colors.white);
        let muted_st = Style::default().fg(colors.muted);
        let head_st = Style::default()
            .fg(colors.white)
            .add_modifier(Modifier::BOLD);
        let hi_st = if self.no_color {
            Style::default()
                .add_modifier(Modifier::BOLD)
                .add_modifier(Modifier::UNDERLINED)
        } else {
            Style::default()
                .fg(colors.warn)
                .add_modifier(Modifier::BOLD)
        };

        let pad_spans =
            |text: &str, pos: &[usize], base: Style, width: usize| -> Vec<Span<'static>> {
                let disp = to_ascii(text);
                let len = disp.chars().count();
                let mut out = highlight_matched_spans(&disp, pos, base, hi_st);
                if len < width {
                    out.push(Span::raw(" ".repeat(width - len)));
                }
                out
            };

        let filter_specs =
            |specs: &'static [HelpRowSpec]| -> Vec<(&'static HelpRowSpec, Vec<usize>, Vec<usize>)> {
                specs
                    .iter()
                    .filter_map(|s| {
                        match_help_row(q, s.col1, s.col2, s.keywords).map(|(p1, p2)| (s, p1, p2))
                    })
                    .collect()
            };

        let mut content_lines: Vec<Line<'static>> = match self.help_tab {
            0 => {
                let mut lines: Vec<Line<'static>> = Vec::new();
                let left_m = filter_specs(HELP_LEFT_KEYS);
                let right_m = filter_specs(HELP_RIGHT_KEYS);
                if !left_m.is_empty() || !right_m.is_empty() {
                    lines.push(Line::from(vec![
                        Span::styled(
                            "  TESTS & VIEW",
                            if left_m.is_empty() { muted_st } else { head_st },
                        ),
                        Span::raw("                            "),
                        Span::styled(
                            "HISTORY & ACTIONS",
                            if right_m.is_empty() {
                                muted_st
                            } else {
                                head_st
                            },
                        ),
                    ]));
                    let row_n = left_m.len().max(right_m.len());
                    for i in 0..row_n {
                        let mut spans = vec![Span::raw("  ")];
                        if let Some((ls, lp1, lp2)) = left_m.get(i) {
                            spans.extend(pad_spans(ls.col1, lp1, key_st, 6));
                            spans.extend(pad_spans(ls.col2, lp2, desc_st, 31));
                        } else {
                            spans.push(Span::raw(" ".repeat(37)));
                        }
                        spans.push(Span::raw("   "));
                        if let Some((rs, rp1, rp2)) = right_m.get(i) {
                            spans.extend(pad_spans(rs.col1, rp1, key_st, 12));
                            spans.extend(highlight_matched_spans(
                                &to_ascii(rs.col2),
                                rp2,
                                desc_st,
                                hi_st,
                            ));
                        }
                        lines.push(Line::from(spans));
                    }
                }

                let modal_m = filter_specs(HELP_MODAL_KEYS);
                if !modal_m.is_empty() {
                    if !lines.is_empty() {
                        lines.push(Line::from(""));
                    }
                    lines.push(Line::from(Span::styled(
                        "  MODAL & SERVE SHORTCUTS",
                        head_st,
                    )));
                    for (ms, mp1, mp2) in modal_m {
                        let mut spans = vec![Span::raw("  ")];
                        spans.extend(pad_spans(
                            ms.col1,
                            &mp1,
                            Style::default().fg(colors.down),
                            16,
                        ));
                        spans.extend(highlight_matched_spans(
                            &to_ascii(ms.col2),
                            &mp2,
                            muted_st,
                            hi_st,
                        ));
                        lines.push(Line::from(spans));
                    }
                }

                let filt_m = filter_specs(HELP_FILTER_ROWS);
                if !filt_m.is_empty() {
                    if !lines.is_empty() {
                        lines.push(Line::from(""));
                    }
                    lines.push(Line::from(Span::styled("  FILTER SYNTAX", head_st)));
                    for (fs, fp1, fp2) in filt_m {
                        let c1_st = if fs.col1 == "fields" {
                            Style::default().fg(colors.warn)
                        } else {
                            key_st
                        };
                        if fs.col1 == "fields" {
                            const SPLIT_AT: usize = 61;
                            let line1 = &fs.col2[..SPLIT_AT];
                            let line2 = &fs.col2[SPLIT_AT + 1..];
                            let pos1: Vec<usize> =
                                fp2.iter().copied().filter(|&i| i < SPLIT_AT).collect();
                            let pos2: Vec<usize> = fp2
                                .iter()
                                .copied()
                                .filter(|&i| i > SPLIT_AT)
                                .map(|i| i - (SPLIT_AT + 1))
                                .collect();
                            let mut s1 = vec![Span::raw("  ")];
                            s1.extend(pad_spans(fs.col1, &fp1, c1_st, 11));
                            s1.extend(highlight_matched_spans(line1, &pos1, muted_st, hi_st));
                            lines.push(Line::from(s1));
                            let mut s2 = vec![Span::raw("             ")];
                            s2.extend(highlight_matched_spans(line2, &pos2, muted_st, hi_st));
                            lines.push(Line::from(s2));
                        } else {
                            let mut spans = vec![Span::raw("  ")];
                            spans.extend(pad_spans(fs.col1, &fp1, c1_st, 11));
                            spans.extend(highlight_matched_spans(
                                &to_ascii(fs.col2),
                                &fp2,
                                muted_st,
                                hi_st,
                            ));
                            lines.push(Line::from(spans));
                        }
                    }
                }
                lines
            }
            1 => {
                let mut lines: Vec<Line<'static>> = Vec::new();
                let show_pills = !filtering
                    || match_help_row(
                        q,
                        "BLIP SCORE",
                        "Added latency under load A+ A B C D F",
                        "grade score rating bloat bufferbloat",
                    )
                    .is_some();
                if show_pills {
                    let pill = |txt: &str,
                                fg: ratatui::style::Color,
                                bg: ratatui::style::Color|
                     -> Span<'static> {
                        if self.no_color {
                            Span::styled(
                                txt.to_string(),
                                Style::default().add_modifier(Modifier::BOLD),
                            )
                        } else {
                            Span::styled(
                                txt.to_string(),
                                Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD),
                            )
                        }
                    };
                    lines.push(Line::from(Span::styled(
                        "  BLIP SCORE  (Added latency under load · A+ best, F worst)",
                        head_st,
                    )));
                    lines.push(Line::from(vec![
                        Span::raw("  "),
                        pill(
                            if uni { " ★ A+ " } else { " * A+ " },
                            colors.down,
                            ratatui::style::Color::Indexed(235),
                        ),
                        Span::styled(" <5ms  ", muted_st),
                        pill(
                            if uni { " ● A  " } else { " o A  " },
                            colors.down,
                            ratatui::style::Color::Indexed(235),
                        ),
                        Span::styled(" <30ms  ", muted_st),
                        pill(
                            if uni { " ◐ B  " } else { " ~ B  " },
                            colors.accent,
                            ratatui::style::Color::Indexed(235),
                        ),
                        Span::styled(" <60ms  ", muted_st),
                        pill(
                            if uni { " ▲ C  " } else { " ! C  " },
                            colors.warn,
                            ratatui::style::Color::Indexed(235),
                        ),
                        Span::styled(" <200ms  ", muted_st),
                        pill(
                            if uni { " ▲ D  " } else { " ! D  " },
                            colors.warn,
                            ratatui::style::Color::Indexed(235),
                        ),
                        Span::styled(" <400ms  ", muted_st),
                        pill(
                            if uni { " ✖ F  " } else { " x F  " },
                            ratatui::style::Color::Indexed(174),
                            ratatui::style::Color::Indexed(235),
                        ),
                        Span::styled(" >=400", muted_st),
                    ]));
                }

                let met_m = filter_specs(HELP_METRIC_ROWS);
                if !met_m.is_empty() {
                    if !lines.is_empty() {
                        lines.push(Line::from(""));
                    }
                    for (ms, mp1, mp2) in met_m {
                        let mut spans = vec![Span::raw("  ")];
                        spans.extend(pad_spans(ms.col1, &mp1, head_st, 17));
                        spans.extend(highlight_matched_spans(
                            &to_ascii(ms.col2),
                            &mp2,
                            muted_st,
                            hi_st,
                        ));
                        lines.push(Line::from(spans));
                    }
                }

                let suit_m = filter_specs(HELP_SUITABILITY_ROWS);
                if !suit_m.is_empty() {
                    if !lines.is_empty() {
                        lines.push(Line::from(""));
                    }
                    lines.push(Line::from(Span::styled(
                        "  SUITABILITY THRESHOLDS",
                        head_st,
                    )));
                    for (ss, sp1, sp2) in suit_m {
                        let mut spans = vec![Span::raw("  ")];
                        spans.extend(pad_spans(ss.col1, &sp1, head_st, 17));
                        spans.extend(highlight_matched_spans(
                            &to_ascii(ss.col2),
                            &sp2,
                            muted_st,
                            hi_st,
                        ));
                        lines.push(Line::from(spans));
                    }
                }
                lines
            }
            _ => {
                let mut lines: Vec<Line<'static>> = Vec::new();
                let tr_m: Vec<(&str, Vec<usize>)> = HELP_TROUBLESHOOT_STEPS
                    .iter()
                    .filter_map(|&(txt, kw)| {
                        match_help_row(q, "", txt, kw).map(|(_, p2)| (txt, p2))
                    })
                    .collect();
                if !tr_m.is_empty() {
                    lines.push(Line::from(Span::styled(
                        "  POOR GRADE (C / D / F) — WHAT TO DO",
                        head_st,
                    )));
                    for (txt, p2) in tr_m {
                        let mut spans = vec![Span::raw("  ")];
                        spans.extend(highlight_matched_spans(
                            &to_ascii(txt),
                            &p2,
                            muted_st,
                            hi_st,
                        ));
                        lines.push(Line::from(spans));
                    }
                }

                let cli_m = filter_specs(HELP_CLI_ROWS);
                if !cli_m.is_empty() {
                    if !lines.is_empty() {
                        lines.push(Line::from(""));
                    }
                    lines.push(Line::from(Span::styled("  CLI EQUIVALENTS", head_st)));
                    for (cs, cp1, cp2) in cli_m {
                        let mut spans = vec![Span::raw("  ")];
                        spans.extend(pad_spans(cs.col1, &cp1, key_st, 22));
                        spans.extend(highlight_matched_spans(
                            &to_ascii(cs.col2),
                            &cp2,
                            muted_st,
                            hi_st,
                        ));
                        lines.push(Line::from(spans));
                    }
                }

                let priv_m = filter_specs(HELP_PRIVACY_ROWS);
                if !priv_m.is_empty() {
                    if !lines.is_empty() {
                        lines.push(Line::from(""));
                    }
                    lines.push(Line::from(Span::styled(
                        "  MULTI-INSTANCE & PRIVACY ([P])",
                        head_st,
                    )));
                    for (ps, pp1, pp2) in priv_m {
                        let mut spans = vec![Span::raw("  ")];
                        spans.extend(pad_spans(ps.col1, &pp1, key_st, 22));
                        spans.extend(highlight_matched_spans(
                            &to_ascii(ps.col2),
                            &pp2,
                            muted_st,
                            hi_st,
                        ));
                        lines.push(Line::from(spans));
                    }
                }

                if !filtering {
                    lines.push(Line::from(""));
                    lines.push(Line::from(vec![
                        Span::styled("  Docs: ", muted_st),
                        Span::styled("docs/methodology.md", Style::default().fg(colors.accent)),
                        Span::styled("   ·   by picogeeks", muted_st),
                    ]));
                }
                lines
            }
        };

        if filtering && content_lines.is_empty() {
            let tab_names = ["Keys", "Metrics", "Tips & CLI"];
            let active_name = tab_names[self.help_tab as usize];
            let other_hits: Vec<String> = (0..3)
                .filter(|&i| i != self.help_tab as usize && tab_counts[i] > 0)
                .map(|i| format!("{} ({})", tab_names[i], tab_counts[i]))
                .collect();
            content_lines.push(Line::from(""));
            content_lines.push(Line::from(Span::styled(
                format!("  No matches for \"{q}\" in {active_name}."),
                Style::default().fg(colors.warn),
            )));
            if !other_hits.is_empty() {
                content_lines.push(Line::from(Span::styled(
                    format!(
                        "  Matches found in: {}  ·  press Tab to switch tabs, or Esc to clear.",
                        other_hits.join(", ")
                    ),
                    muted_st,
                )));
            } else {
                content_lines.push(Line::from(Span::styled(
                    "  Try another word (e.g. copy, bloat, rtt, serve, note, raw, cert) or press Esc to clear.",
                    muted_st,
                )));
            }
        }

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
        let footer_txt = if self.help_searching {
            "Type to filter tab   Tab Switch tab   ↑/↓ Scroll   Enter Lock   Ctrl+U Clear   Esc Cancel"
        } else if filtering {
            "/ Edit filter   Tab / 1-3 Switch tab   ↑/↓ Scroll   Esc Clear filter"
        } else {
            "Tab / 1-3 Switch   / Filter   ↑/↓ Scroll   Esc / ? Close"
        };
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                to_ascii(footer_txt),
                Style::default().fg(colors.muted),
            )))
            .centered(),
            Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
        );
    }

    fn render_spotlight_modal(
        &mut self,
        f: &mut Frame,
        area: Rect,
        colors: &TuiColors,
        border_type: BorderType,
    ) {
        let w = 80u16.min(area.width.saturating_sub(4));
        let h = 22u16.min(area.height.saturating_sub(2));
        if w < 44 || h < 13 {
            return;
        }
        let x = area.width.saturating_sub(w) / 2;
        let y = area.height.saturating_sub(h) / 3;
        let rect = Rect::new(x, y, w, h);
        f.render_widget(Clear, rect);

        let uni = use_unicode();
        let rail_ch = if uni { "─" } else { "-" };
        let sel_rail = if uni { "▎" } else { "|" };
        let cursor_ch = if uni { "█" } else { "_" };

        let (effective_scope, hits) = self.spotlight_results();
        if hits.is_empty() {
            self.spotlight_selected = 0;
            self.spotlight_scroll = 0;
        } else if self.spotlight_selected >= hits.len() {
            self.spotlight_selected = hits.len() - 1;
        }

        let is_previewing_theme = self
            .spotlight_preview_theme
            .as_deref()
            .is_some_and(|p| p != self.theme);

        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(border_type)
            .padding(Padding::horizontal(1))
            .border_style(Style::default().fg(colors.accent))
            .title(Span::styled(
                " SPOTLIGHT ",
                Style::default()
                    .fg(colors.accent)
                    .add_modifier(Modifier::BOLD),
            ));
        let inner = block.inner(rect);
        f.render_widget(block, rect);
        let iw = inner.width as usize;

        // Row 0: Scope pills + optional LIVE PREVIEW badge
        let mut scope_spans: Vec<Span<'static>> = vec![Span::raw(" ")];
        let mut used_w = 1usize;
        for sc in [
            SpotlightScope::All,
            SpotlightScope::Action,
            SpotlightScope::Setting,
            SpotlightScope::Server,
            SpotlightScope::Run,
            SpotlightScope::Help,
        ] {
            let lbl = sc.pill_label();
            let active = sc == effective_scope;
            let st = if active {
                if self.no_color {
                    Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED)
                } else {
                    Style::default()
                        .fg(colors.select_fg)
                        .bg(colors.select_bg)
                        .add_modifier(Modifier::BOLD)
                }
            } else {
                Style::default().fg(colors.muted)
            };
            let pill = format!(" {lbl} ");
            used_w += pill.chars().count() + 1;
            scope_spans.push(Span::styled(pill, st));
            scope_spans.push(Span::raw(" "));
        }
        if is_previewing_theme {
            let badge = " LIVE PREVIEW ";
            let bw = badge.chars().count();
            if iw > used_w + bw + 1 {
                scope_spans.push(Span::raw(" ".repeat(iw - used_w - bw - 1)));
                let b_st = if self.no_color {
                    Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED)
                } else {
                    Style::default()
                        .fg(colors.select_fg)
                        .bg(colors.warn)
                        .add_modifier(Modifier::BOLD)
                };
                scope_spans.push(Span::styled(badge, b_st));
            }
        }
        f.render_widget(
            Paragraph::new(Line::from(scope_spans)),
            Rect::new(inner.x, inner.y, inner.width, 1),
        );

        // Row 1: Search input line + right-aligned match counter
        let count_lbl =
            if self.spotlight_query.trim().is_empty() && effective_scope == SpotlightScope::All {
                "Quick Actions ".to_string()
            } else if hits.len() == 1 {
                "1 match ".to_string()
            } else {
                format!("{} matches ", hits.len())
            };
        let count_w = count_lbl.chars().count();
        let max_q_w = iw.saturating_sub(count_w + 6);
        let mut input_spans: Vec<Span<'static>> = vec![
            Span::raw("  "),
            Span::styled(
                "> ",
                Style::default()
                    .fg(colors.accent)
                    .add_modifier(Modifier::BOLD),
            ),
        ];
        let input_used = if self.spotlight_query.is_empty() {
            let ph = truncate_ellipsis("Search actions, themes, servers, runs, help...", max_q_w);
            let len = ph.chars().count();
            input_spans.push(Span::styled(cursor_ch, Style::default().fg(colors.accent)));
            input_spans.push(Span::styled(ph, Style::default().fg(colors.muted)));
            4 + 1 + len
        } else {
            let shown_q = if self.spotlight_query.chars().count() > max_q_w.saturating_sub(1) {
                let skip = self
                    .spotlight_query
                    .chars()
                    .count()
                    .saturating_sub(max_q_w.saturating_sub(1));
                self.spotlight_query.chars().skip(skip).collect::<String>()
            } else {
                self.spotlight_query.clone()
            };
            let len = shown_q.chars().count();
            input_spans.push(Span::styled(
                shown_q,
                Style::default()
                    .fg(colors.white)
                    .add_modifier(Modifier::BOLD),
            ));
            input_spans.push(Span::styled(cursor_ch, Style::default().fg(colors.accent)));
            4 + len + 1
        };
        if iw > input_used + count_w {
            input_spans.push(Span::raw(" ".repeat(iw - input_used - count_w)));
            input_spans.push(Span::styled(count_lbl, Style::default().fg(colors.muted)));
        }
        f.render_widget(
            Paragraph::new(Line::from(input_spans)),
            Rect::new(inner.x, inner.y + 1, inner.width, 1),
        );

        // Row 2: Top separator
        f.render_widget(
            Paragraph::new(Span::styled(
                rail_ch.repeat(iw),
                Style::default().fg(colors.muted),
            )),
            Rect::new(inner.x, inner.y + 2, inner.width, 1),
        );

        // Rows 3 .. inner.height - 4: Results list
        let list_h = inner.height.saturating_sub(7) as usize;
        if list_h > 0 {
            if self.spotlight_selected < self.spotlight_scroll {
                self.spotlight_scroll = self.spotlight_selected;
            } else if self.spotlight_selected >= self.spotlight_scroll + list_h {
                self.spotlight_scroll = self.spotlight_selected + 1 - list_h;
            }
            let max_scroll = hits.len().saturating_sub(list_h);
            self.spotlight_scroll = self.spotlight_scroll.min(max_scroll);

            let mut list_lines: Vec<Line<'static>> = Vec::with_capacity(list_h);
            if hits.is_empty() {
                list_lines.push(Line::from(""));
                list_lines.push(Line::from(Span::styled(
                    format!(
                        "  No matches for \"{}\" — try Tab to change scope, or Esc to close.",
                        truncate_ellipsis(self.spotlight_query.trim(), iw.saturating_sub(56))
                    ),
                    Style::default().fg(colors.warn),
                )));
            } else {
                for (offset, hit) in hits
                    .iter()
                    .skip(self.spotlight_scroll)
                    .take(list_h)
                    .enumerate()
                {
                    let abs_idx = self.spotlight_scroll + offset;
                    let is_sel = abs_idx == self.spotlight_selected;
                    let disabled = hit.entry.disabled_reason.is_some();

                    let row_bg = if is_sel && !self.no_color {
                        Some(colors.select_bg)
                    } else {
                        None
                    };
                    let apply_bg = |mut st: Style| -> Style {
                        if let Some(bg) = row_bg {
                            st = st.bg(bg);
                        } else if is_sel && self.no_color {
                            st = st.add_modifier(Modifier::REVERSED);
                        }
                        st
                    };

                    let kind_col = match hit.entry.kind {
                        SpotlightKind::Action => colors.accent,
                        SpotlightKind::Setting => colors.up,
                        SpotlightKind::Server => colors.down,
                        SpotlightKind::Run => colors.warn,
                        SpotlightKind::Help => colors.muted,
                    };
                    let right_raw = if let Some(reason) = hit.entry.disabled_reason {
                        format!("({reason})")
                    } else {
                        hit.entry.right.clone()
                    };
                    let right_w = right_raw.chars().count();
                    // Layout: " " (1) + rail (1) + " " (1) + badge (3) + "  " (2) + title + gap + right + " " (1)
                    let title_budget = iw.saturating_sub(9 + right_w + 2);
                    let disp_title_full = to_ascii(&hit.entry.title);
                    let disp_title = truncate_ellipsis(&disp_title_full, title_budget);
                    let title_w = disp_title.chars().count();
                    let clipped_hl: Vec<usize> = hit
                        .title_hl
                        .iter()
                        .copied()
                        .filter(|&p| p < title_w)
                        .collect();

                    let title_base = if disabled {
                        apply_bg(Style::default().fg(colors.muted))
                    } else if is_sel {
                        apply_bg(
                            Style::default()
                                .fg(colors.select_fg)
                                .add_modifier(Modifier::BOLD),
                        )
                    } else {
                        apply_bg(Style::default().fg(colors.white))
                    };
                    let hi_st = apply_bg(
                        Style::default()
                            .fg(colors.accent)
                            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
                    );
                    let right_st = if disabled {
                        apply_bg(Style::default().fg(colors.warn))
                    } else if hit.entry.is_active {
                        apply_bg(
                            Style::default()
                                .fg(colors.down)
                                .add_modifier(Modifier::BOLD),
                        )
                    } else {
                        apply_bg(Style::default().fg(colors.muted))
                    };

                    let mut spans = vec![
                        Span::styled(" ", apply_bg(Style::default())),
                        Span::styled(
                            if is_sel { sel_rail } else { " " },
                            apply_bg(
                                Style::default()
                                    .fg(colors.accent)
                                    .add_modifier(Modifier::BOLD),
                            ),
                        ),
                        Span::styled(" ", apply_bg(Style::default())),
                        Span::styled(
                            hit.entry.kind.badge(),
                            apply_bg(
                                Style::default()
                                    .fg(if disabled { colors.muted } else { kind_col })
                                    .add_modifier(Modifier::BOLD),
                            ),
                        ),
                        Span::styled("  ", apply_bg(Style::default())),
                    ];
                    spans.extend(highlight_matched_spans(
                        &disp_title,
                        &clipped_hl,
                        title_base,
                        hi_st,
                    ));
                    let left_used = 8 + title_w;
                    let pad = iw.saturating_sub(left_used + right_w + 1);
                    if pad > 0 {
                        spans.push(Span::styled(" ".repeat(pad), apply_bg(Style::default())));
                    }
                    spans.push(Span::styled(right_raw, right_st));
                    spans.push(Span::styled(" ", apply_bg(Style::default())));
                    list_lines.push(Line::from(spans));
                }
            }
            f.render_widget(
                Paragraph::new(list_lines),
                Rect::new(inner.x, inner.y + 3, inner.width, list_h as u16),
            );
        }

        // Two-separator bottom band matching Servers, Note, and Run Details modals:
        // sep1 (with scroll indicator) -> centered status/preview band -> sep2 -> centered footer
        let sep1_y = inner.y + inner.height - 4;
        render_bottom_sep_with_scroll(
            f,
            inner.x,
            sep1_y,
            inner.width,
            self.spotlight_scroll,
            list_h,
            hits.len(),
            colors,
        );

        let status_y = inner.y + inner.height - 3;
        let (status_txt, status_style) = if let Some((ref msg, ok)) = self.spotlight_feedback {
            let icon = if ok {
                if uni {
                    "✓ "
                } else {
                    "* "
                }
            } else if uni {
                "▲ "
            } else {
                "! "
            };
            (
                format!("{icon}{msg}"),
                Style::default()
                    .fg(if ok { colors.down } else { colors.warn })
                    .add_modifier(Modifier::BOLD),
            )
        } else if let Some(hit) = hits.get(self.spotlight_selected) {
            if let Some(reason) = hit.entry.disabled_reason {
                (
                    format!("Unavailable while {reason} · {}", hit.entry.preview),
                    Style::default().fg(colors.warn),
                )
            } else {
                (hit.entry.preview.clone(), Style::default().fg(colors.muted))
            }
        } else {
            (
                "Prefixes: > actions/settings  @ servers  # runs  ? help".to_string(),
                Style::default().fg(colors.muted),
            )
        };
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                truncate_ellipsis(&to_ascii(&status_txt), iw.saturating_sub(2)),
                status_style,
            )))
            .centered(),
            Rect::new(inner.x + 1, status_y, inner.width.saturating_sub(2), 1),
        );

        let sep2_y = inner.y + inner.height - 2;
        f.render_widget(
            Paragraph::new(rail_ch.repeat(iw)).style(Style::default().fg(colors.muted)),
            Rect::new(inner.x, sep2_y, inner.width, 1),
        );

        let sel_stays_open = hits
            .get(self.spotlight_selected)
            .is_some_and(|h| h.entry.action.keeps_spotlight_open());
        let footer_txt = if is_previewing_theme {
            "↑/↓ Preview   Enter Save   Tab Scope   Ctrl+U Clear   Esc Revert"
        } else if sel_stays_open {
            "↑/↓ Select   Enter Apply   Tab Scope   Ctrl+U Clear   Esc Done"
        } else {
            "↑/↓ Select   Enter Open   Tab Scope   Ctrl+U Clear   Esc Close"
        };
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                to_ascii(footer_txt),
                Style::default().fg(colors.muted),
            )))
            .centered(),
            Rect::new(
                inner.x + 1,
                inner.y + inner.height - 1,
                inner.width.saturating_sub(2),
                1,
            ),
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
                            to_ascii(&format!("✓ Saved {count} row(s) as {}", format.label())),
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
                    Style::default().fg(border_col).add_modifier(Modifier::BOLD),
                ));

            f.render_widget(
                Paragraph::new(lines)
                    .wrap(ratatui::widgets::Wrap { trim: false })
                    .block(block),
                rect,
            );
            return;
        }

        let w = (area.width.saturating_sub(4)).clamp(60, 120);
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
        let fmt_label = if self.export_format == ExportFormat::Markdown {
            if self.export_md_raw {
                "Markdown (Raw)"
            } else {
                "Markdown (Rendered)"
            }
        } else {
            self.export_format.label()
        };
        let title = format!(
            " EXPORT PREVIEW · {fmt_label} · {} ({}) · Privacy: {priv_txt} ",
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
        let cap = 400usize;
        let (total_preview_lines, scroll, slice_lines) = if self.export_format
            == ExportFormat::Markdown
            && !self.export_md_raw
        {
            let mut rendered =
                render_markdown_export_preview(&full_content, inner.width as usize, cap, colors);
            let total = rendered.len();
            let max_scroll = total.saturating_sub(preview_h);
            let sc = self.export_scroll.min(max_scroll);
            let slice: Vec<Line<'static>> = rendered.drain(..).skip(sc).take(preview_h).collect();
            (total, sc, slice)
        } else {
            let all_lines: Vec<&str> = full_content.lines().collect();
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
            let total = display_lines.len();
            let max_scroll = total.saturating_sub(preview_h);
            let sc = self.export_scroll.min(max_scroll);
            let slice: Vec<Line<'static>> = display_lines
                .into_iter()
                .enumerate()
                .skip(sc)
                .take(preview_h)
                .map(|(idx, l)| {
                    if all_lines.len() > cap && idx == cap {
                        Line::from(Span::styled(l, Style::default().fg(colors.muted)))
                    } else {
                        style_export_preview_line(&l, idx, self.export_format, colors)
                    }
                })
                .collect();
            (total, sc, slice)
        };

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
        let footer_txt = if self.export_format == ExportFormat::Markdown {
            if self.export_md_raw {
                "[S] Save   [Y] Copy   Tab Format   [R] Rendered   [P] Privacy   ↑/↓ Scroll   Esc Close"
            } else {
                "[S] Save   [Y] Copy   Tab Format   [R] Raw   [P] Privacy   ↑/↓ Scroll   Esc Close"
            }
        } else {
            "[S] Save   [Y] Copy   Tab Format   [P] Privacy   ↑/↓ Scroll   Esc Close"
        };
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                to_ascii(footer_txt),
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
        let (is_update_avail, release_url, version_label, raw_notes) = match &self.update_info {
            Some(info) if info.update_available => {
                let tag = info.latest.as_deref().unwrap_or("latest").to_string();
                let (notes, url) = effective_release_notes_and_url(info);
                (true, url, tag, notes)
            }
            Some(info) => {
                let (notes, url) = effective_release_notes_and_url(info);
                (false, url, format!("v{VERSION}"), notes)
            }
            None => (
                false,
                format!("{RELEASES_URL}/latest"),
                format!("v{VERSION}"),
                current_notes,
            ),
        };

        let has_more_details = raw_notes
            .as_deref()
            .is_some_and(has_details_beyond_highlights);
        let showing_details = has_more_details && self.update_show_details;
        let display_notes: Option<String> = raw_notes.as_deref().map(|n| {
            if has_more_details && !showing_details {
                extract_highlights_section(n).unwrap_or_else(|| n.to_string())
            } else {
                n.to_string()
            }
        });
        let notes_heading = if is_update_avail {
            if showing_details {
                format!("Full Details ({version_label})")
            } else {
                format!("What's New in {version_label}")
            }
        } else if showing_details {
            format!("Full Changelog ({version_label})")
        } else if has_more_details {
            format!("Highlights ({version_label})")
        } else {
            format!("Changelog ({version_label})")
        };

        let has_notes = display_notes.as_ref().is_some_and(|s| !s.trim().is_empty());
        let w = 76u16.min(area.width.saturating_sub(4));
        let desired_h: u16 = if has_notes { 22 } else { 13 };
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
            .padding(Padding::horizontal(1))
            .border_style(Style::default().fg(border_col))
            .title(Span::styled(
                if is_update_avail {
                    " BLIP UPDATE "
                } else {
                    " BLIP RELEASE & CHANGELOG "
                },
                Style::default().fg(border_col).add_modifier(Modifier::BOLD),
            ));
        let inner = block.inner(rect);
        f.render_widget(block, rect);
        if inner.height < 6 || inner.width < 20 {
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
        let content_x = inner.x + 1;
        let content_w = inner.width.saturating_sub(2);
        f.render_widget(
            Paragraph::new(header_lines),
            Rect::new(
                content_x,
                inner.y + 1,
                content_w,
                header_h.min(inner.height),
            ),
        );

        let footer_y = inner.y + inner.height.saturating_sub(1);
        let sep_y = footer_y.saturating_sub(1);
        let has_feedback = self.clipboard_msg.is_some();
        let msg_y = sep_y.saturating_sub(u16::from(has_feedback));
        let notes_y = inner.y + 1 + header_h + 1;

        let mut can_scroll = false;
        let mut total_lines = 0usize;
        let mut view_h = 0usize;

        if let Some(ref notes) = display_notes {
            if msg_y > notes_y + 1 {
                let wrap_w = (content_w as usize).max(16);
                let styled_all = format_update_notes_lines(notes, wrap_w, colors, !showing_details);
                total_lines = styled_all.len();
                view_h = (msg_y - notes_y - 1) as usize;
                can_scroll = total_lines > view_h;
                let max_scroll = total_lines.saturating_sub(view_h);
                if self.update_scroll > max_scroll {
                    self.update_scroll = max_scroll;
                }
                f.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        notes_heading,
                        Style::default()
                            .fg(colors.white)
                            .add_modifier(Modifier::BOLD),
                    ))),
                    Rect::new(content_x, notes_y, content_w, 1),
                );
                let visible_lines: Vec<Line<'static>> = styled_all
                    .into_iter()
                    .skip(self.update_scroll)
                    .take(view_h)
                    .collect();
                f.render_widget(
                    Paragraph::new(visible_lines),
                    Rect::new(content_x, notes_y + 1, content_w, view_h as u16),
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
                Paragraph::new(Span::styled(msg.as_str(), Style::default().fg(col))).centered(),
                Rect::new(content_x, msg_y, content_w, 1),
            );
        }

        render_bottom_sep_with_scroll(
            f,
            inner.x,
            sep_y,
            inner.width,
            self.update_scroll,
            view_h,
            total_lines,
            colors,
        );

        let mut footer_parts = vec!["[C] Copy", "[O] Open"];
        if has_more_details {
            footer_parts.push(if showing_details {
                "[D] Highlights"
            } else {
                "[D] Details"
            });
        }
        if is_update_avail {
            footer_parts.push("[R] Remind");
        }
        if can_scroll {
            footer_parts.push("↑/↓ Scroll");
        }
        footer_parts.push("Esc Close");
        f.render_widget(
            Paragraph::new(Span::styled(
                to_ascii(&footer_parts.join("   ")),
                Style::default().fg(colors.muted),
            ))
            .centered(),
            Rect::new(inner.x, footer_y, inner.width, 1),
        );
    }

    fn save_server_form(&mut self) {
        match self.server_form.build_entry(None) {
            Ok(entry) => {
                let saved_spec = custom_entries_to_specs(std::slice::from_ref(&entry))
                    .into_iter()
                    .next();
                match upsert_custom_server(None, entry) {
                    Ok((_, updated)) => {
                        self.custom_servers = updated;
                        self.rebuild_catalog_from_custom();
                        self.server_form.probe_rx = None;
                        self.modal = ModalKind::Servers;
                        if let Some(spec) = saved_spec {
                            let visible = self.filtered_servers_owned();
                            if let Some(pos) = visible.iter().position(|s| s.id == spec.id) {
                                self.server_selected_idx = pos;
                            }
                            self.server_rtts.remove(&spec.id);
                            self.set_server_modal_msg(
                                format!(
                                    "Saved '{}' ({}) to ~/.blip/config.json",
                                    spec.name,
                                    spec.provider.label()
                                ),
                                false,
                            );
                        }
                        self.start_server_rtt_probes(false);
                    }
                    Err(e) => {
                        self.server_form.error = Some(e);
                    }
                }
            }
            Err(e) => {
                self.server_form.error = Some(e);
            }
        }
    }

    fn render_server_form_modal(
        &self,
        f: &mut Frame,
        area: Rect,
        colors: &TuiColors,
        border_type: BorderType,
    ) {
        let w = 74u16.min(area.width.saturating_sub(4));
        let h = 15u16.min(area.height.saturating_sub(2));
        let rect = Rect::new(
            area.width.saturating_sub(w) / 2,
            area.height.saturating_sub(h) / 2,
            w,
            h,
        );
        f.render_widget(Clear, rect);

        let title = if self.server_form.editing_id.is_some() {
            " EDIT CUSTOM SERVER "
        } else {
            " ADD CUSTOM SERVER "
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(border_type)
            .padding(Padding::horizontal(1))
            .border_style(Style::default().fg(colors.accent))
            .title(Span::styled(
                title,
                Style::default()
                    .fg(colors.accent)
                    .add_modifier(Modifier::BOLD),
            ));
        let inner = block.inner(rect);
        f.render_widget(block, rect);
        if inner.height < 9 {
            return;
        }

        let token_disp = if self.server_form.field_idx == 5 {
            self.server_form.token.clone()
        } else if self.server_form.token.is_empty() {
            String::new()
        } else {
            "*".repeat(self.server_form.token.chars().count().min(16))
        };

        let fields: [(&str, String, &str); 6] = [
            ("Name", self.server_form.name.clone(), "e.g. Home NAS"),
            (
                "URL",
                self.server_form.url.clone(),
                "https://... or http://10.0.0.5:5210",
            ),
            (
                "Kind",
                format!("< {} >", self.server_form.kind_str()),
                "Space / Left / Right to cycle",
            ),
            (
                "Country",
                self.server_form.country.clone(),
                "2-letter code or CUSTOM",
            ),
            (
                "Upload URL",
                self.server_form.up_url.clone(),
                "optional (blank = download-only for http)",
            ),
            ("Auth Token", token_disp, "optional (Bearer / X-Blip-Token)"),
        ];

        let sep1_y = inner.y + inner.height - 4;
        for (idx, (label, val, hint)) in fields.iter().enumerate() {
            let y = inner.y + 1 + idx as u16;
            if y >= sep1_y {
                break;
            }
            let focused = idx == self.server_form.field_idx;
            let prefix = if focused {
                to_ascii("▸ ")
            } else {
                "  ".to_string()
            };
            let label_st = if focused {
                Style::default()
                    .fg(colors.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(colors.muted)
            };
            let val_span = if val.is_empty() && !focused {
                Span::styled(hint.to_string(), Style::default().fg(colors.muted))
            } else if focused && idx != 2 {
                Span::styled(
                    format!("{val}_"),
                    Style::default()
                        .fg(colors.white)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                Span::styled(
                    val.clone(),
                    Style::default().fg(if idx == 2 { colors.warn } else { colors.white }),
                )
            };
            let mut spans = vec![
                Span::styled(prefix, label_st),
                Span::styled(format!("{label:<11}: "), label_st),
                val_span,
            ];
            if focused && idx == 2 {
                spans.push(Span::styled(
                    format!("  ({hint})"),
                    Style::default().fg(colors.muted),
                ));
            }
            f.render_widget(
                Paragraph::new(Line::from(spans)),
                Rect::new(inner.x + 1, y, inner.width.saturating_sub(2), 1),
            );
        }

        let rule = to_ascii(&"─".repeat(inner.width as usize));
        f.render_widget(
            Paragraph::new(rule.as_str()).style(Style::default().fg(colors.muted)),
            Rect::new(inner.x, sep1_y, inner.width, 1),
        );

        let ellipsize = |txt: &str, max_w: usize| -> String {
            let ascii = to_ascii(txt);
            if ascii.chars().count() <= max_w {
                ascii
            } else if max_w > 1 {
                let ell = if use_unicode() { "…" } else { "." };
                let cut: String = ascii.chars().take(max_w - 1).collect();
                format!("{cut}{ell}")
            } else {
                ascii.chars().take(max_w).collect()
            }
        };

        let status_y = inner.y + inner.height - 3;
        let max_w = inner.width.saturating_sub(2) as usize;
        let (status_txt, status_st) = if let Some(ref err) = self.server_form.error {
            (
                ellipsize(&format!("Error: {err}"), max_w),
                Style::default()
                    .fg(colors.warn)
                    .add_modifier(Modifier::BOLD),
            )
        } else if let Some((ref msg, ok)) = self.server_form.probe_status {
            (
                ellipsize(&format!("Probe: {msg}"), max_w),
                Style::default().fg(if ok { colors.down } else { colors.warn }),
            )
        } else {
            (
                ellipsize(
                    "Saved atomically to ~/.blip/config.json (0600 perms)",
                    max_w,
                ),
                Style::default().fg(colors.muted),
            )
        };
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(status_txt, status_st))).centered(),
            Rect::new(inner.x + 1, status_y, inner.width.saturating_sub(2), 1),
        );

        let sep2_y = inner.y + inner.height - 2;
        f.render_widget(
            Paragraph::new(rule).style(Style::default().fg(colors.muted)),
            Rect::new(inner.x, sep2_y, inner.width, 1),
        );

        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                to_ascii("Tab/↑↓ Field   Ctrl+T Test Probe   Enter Save   Esc Back"),
                Style::default().fg(colors.muted),
            )))
            .centered(),
            Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
        );
    }

    fn render_servers_modal(
        &mut self,
        f: &mut Frame,
        area: Rect,
        colors: &TuiColors,
        border_type: BorderType,
    ) {
        let w = 92u16.min(area.width.saturating_sub(4));
        let h = 24u16.min(area.height.saturating_sub(2));
        let rect = Rect::new(
            area.width.saturating_sub(w) / 2,
            area.height.saturating_sub(h) / 2,
            w,
            h,
        );
        f.render_widget(Clear, rect);

        let view_title = if self.server_trusted_only {
            " SERVER PICKER · TRUSTED "
        } else {
            " SERVER PICKER · ALL "
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(border_type)
            .padding(Padding::horizontal(1))
            .border_style(Style::default().fg(colors.accent))
            .title(Span::styled(
                to_ascii(view_title),
                Style::default()
                    .fg(colors.accent)
                    .add_modifier(Modifier::BOLD),
            ));
        let inner = block.inner(rect);
        f.render_widget(block, rect);

        if inner.height < 10 {
            return;
        }

        let filtered = self.filtered_servers_owned();
        if self.server_selected_idx >= filtered.len() && !filtered.is_empty() {
            self.server_selected_idx = filtered.len() - 1;
        }

        let activity = if self.server_fastest_rx.is_some() {
            " · picking fastest..."
        } else if self.servers_rx.is_some() {
            " · refreshing..."
        } else if self.server_rtt_rx.is_some() {
            " · probing RTT..."
        } else {
            ""
        };
        let filter_disp = if self.server_filtering {
            format!("{}_", self.server_filter)
        } else if self.server_filter.is_empty() {
            "press / to filter".to_string()
        } else {
            self.server_filter.clone()
        };
        let sort_tag = if self.server_sort != ServerSort::Default {
            let arrow = if self.server_sort_desc { "↓" } else { "↑" };
            format!(" · sort: {} {arrow}", self.server_sort.label())
        } else {
            String::new()
        };
        let filter_line = Line::from(vec![
            Span::styled(" Filter: ", Style::default().fg(colors.muted)),
            Span::styled(
                filter_disp,
                if self.server_filtering || !self.server_filter.is_empty() {
                    Style::default()
                        .fg(colors.white)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(colors.muted)
                },
            ),
            Span::styled(
                to_ascii(&format!(
                    "   ({} shown{sort_tag}{activity})",
                    filtered.len()
                )),
                Style::default().fg(colors.muted),
            ),
        ]);
        f.render_widget(
            Paragraph::new(filter_line),
            Rect::new(inner.x, inner.y, inner.width, 1),
        );

        let hdr_muted = Style::default()
            .fg(colors.muted)
            .add_modifier(Modifier::BOLD);
        let hdr_active = Style::default()
            .fg(colors.accent)
            .add_modifier(Modifier::BOLD);
        let sort_arrow = if self.server_sort_desc { "↓" } else { "↑" };
        let cc_hdr = if self.server_sort == ServerSort::Country {
            (
                to_ascii(&format!("{:<6}  ", format!("CC {sort_arrow}"))),
                hdr_active,
            )
        } else {
            (format!("{:<6}  ", "CC"), hdr_muted)
        };
        let rtt_hdr = if self.server_sort == ServerSort::Rtt {
            (
                to_ascii(&format!("{:>8}  ", format!("RTT {sort_arrow}"))),
                hdr_active,
            )
        } else {
            (format!("{:>8}  ", "RTT"), hdr_muted)
        };
        let name_hdr = if self.server_sort == ServerSort::Name {
            (to_ascii(&format!("Server {sort_arrow}")), hdr_active)
        } else {
            ("Server".to_string(), hdr_muted)
        };
        let col_hdr_line = Line::from(vec![
            Span::styled("  * ", hdr_muted),
            Span::styled(cc_hdr.0, cc_hdr.1),
            Span::styled(format!("{:<9}  ", "Trust"), hdr_muted),
            Span::styled(format!("{:<8}  ", "Provider"), hdr_muted),
            Span::styled(format!("{:<7}  ", "Link"), hdr_muted),
            Span::styled(rtt_hdr.0, rtt_hdr.1),
            Span::styled(name_hdr.0, name_hdr.1),
        ]);
        f.render_widget(
            Paragraph::new(col_hdr_line),
            Rect::new(inner.x, inner.y + 1, inner.width, 1),
        );

        let rule = to_ascii(&"─".repeat(inner.width as usize));
        f.render_widget(
            Paragraph::new(rule.as_str()).style(Style::default().fg(colors.muted)),
            Rect::new(inner.x, inner.y + 2, inner.width, 1),
        );

        let bottom_rows: u16 = if self.server_filtering { 4 } else { 5 };
        let list_h = inner.height.saturating_sub(3 + bottom_rows) as usize;
        if self.server_selected_idx < self.server_scroll {
            self.server_scroll = self.server_selected_idx;
        } else if list_h > 0 && self.server_selected_idx >= self.server_scroll + list_h {
            self.server_scroll = self.server_selected_idx + 1 - list_h;
        }

        if filtered.is_empty() && list_h > 0 {
            f.render_widget(
                Paragraph::new(Span::styled(
                    " No servers match that filter (press V to toggle view or Ctrl+U to clear)",
                    Style::default().fg(colors.muted),
                )),
                Rect::new(inner.x, inner.y + 4, inner.width, 1),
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
                let pinned = is_server_pinned(&self.pinned_servers, &srv.id);
                let prefix = if selected {
                    to_ascii("▸ ")
                } else if active {
                    to_ascii("● ")
                } else {
                    "  ".to_string()
                };
                let pin_col = if pinned { "* " } else { "  " };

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

                let trust_col = match srv.trust {
                    TrustTier::Verified => colors.down,
                    TrustTier::Custom => colors.accent,
                    TrustTier::Community => colors.muted,
                };

                let (rtt_txt, rtt_fg) = match self.server_rtts.get(&srv.id) {
                    Some(Some(ms)) => {
                        let col = if *ms < 45.0 {
                            colors.down
                        } else if *ms < 150.0 {
                            colors.warn
                        } else {
                            colors.muted
                        };
                        (format!("{ms:>5.1} ms  "), col)
                    }
                    Some(None) => (" offline  ".to_string(), colors.warn),
                    None if self.server_rtt_rx.is_some() => {
                        ("     ...  ".to_string(), colors.muted)
                    }
                    None => ("      --  ".to_string(), colors.muted),
                };

                let link_raw: String = srv.link_label().chars().take(7).collect();
                let link_fg = if link_raw == "--" {
                    colors.muted
                } else if link_raw.eq_ignore_ascii_case("anycast") {
                    colors.accent
                } else {
                    colors.down
                };

                let fixed_w = 2 + 2 + 8 + 11 + 10 + 9 + 10;
                let avail_w = (inner.width as usize).saturating_sub(fixed_w).max(12);
                let raw_name = if srv.is_download_only() {
                    format!("{} [DL]", srv.name)
                } else {
                    srv.name.clone()
                };
                let name_col = if raw_name.chars().count() > avail_w {
                    let ell = if use_unicode() { "…" } else { "." };
                    let cut: String = raw_name.chars().take(avail_w.saturating_sub(1)).collect();
                    format!("{cut}{ell}")
                } else {
                    raw_name
                };

                let spans_data = [
                    (
                        prefix,
                        style_cell(if active { colors.down } else { colors.accent }, selected),
                    ),
                    (pin_col.to_string(), style_cell(colors.warn, true)),
                    (
                        format!("{:<6}  ", srv.country),
                        style_cell(colors.warn, true),
                    ),
                    (
                        format!("{:<9}  ", srv.trust.label()),
                        style_cell(trust_col, srv.trust == TrustTier::Custom),
                    ),
                    (
                        format!(
                            "{:<8}  ",
                            srv.provider.label().chars().take(8).collect::<String>()
                        ),
                        style_cell(colors.muted, false),
                    ),
                    (format!("{link_raw:<7}  "), style_cell(link_fg, false)),
                    (rtt_txt, style_cell(rtt_fg, false)),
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
                    Rect::new(inner.x, inner.y + 3 + vis_idx as u16, inner.width, 1),
                );
            }
        }

        let sep1_y = inner.y + inner.height - bottom_rows;
        render_bottom_sep_with_scroll(
            f,
            inner.x,
            sep1_y,
            inner.width,
            self.server_scroll,
            list_h,
            filtered.len(),
            colors,
        );

        let ellipsize = |txt: &str, max_w: usize| -> String {
            let ascii = to_ascii(txt);
            if ascii.chars().count() <= max_w {
                ascii
            } else if max_w > 1 {
                let ell = if use_unicode() { "…" } else { "." };
                let cut: String = ascii.chars().take(max_w - 1).collect();
                format!("{cut}{ell}")
            } else {
                ascii.chars().take(max_w).collect()
            }
        };

        let sel_srv = filtered.get(self.server_selected_idx);
        let sel_is_custom = sel_srv.is_some_and(|s| s.trust == TrustTier::Custom);
        let note_y = sep1_y + 1;
        let max_w = inner.width.saturating_sub(2) as usize;

        if let Some((ref msg, is_err, _)) = self.server_modal_msg {
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    ellipsize(msg, max_w),
                    Style::default().fg(if is_err { colors.warn } else { colors.down }),
                )))
                .centered(),
                Rect::new(inner.x + 1, note_y, inner.width.saturating_sub(2), 1),
            );
        } else if let Some(sel) = sel_srv {
            let (note_txt, note_col) = if sel.is_download_only() {
                (
                    format!(
                        "{} · {} · download-only (no upload URL configured)",
                        sel.id, sel.host
                    ),
                    colors.warn,
                )
            } else if let Some(up_host) = sel.cross_host_upload_host() {
                (
                    format!("{} · {} · upload via {up_host}", sel.id, sel.host),
                    colors.warn,
                )
            } else {
                (
                    format!("{} · {} ({})", sel.id, sel.host, sel.location),
                    colors.muted,
                )
            };
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    ellipsize(&note_txt, max_w),
                    Style::default().fg(note_col),
                )))
                .centered(),
                Rect::new(inner.x + 1, note_y, inner.width.saturating_sub(2), 1),
            );
        }

        let sep2_y = sep1_y + 2;
        f.render_widget(
            Paragraph::new(rule).style(Style::default().fg(colors.muted)),
            Rect::new(inner.x, sep2_y, inner.width, 1),
        );

        let muted_st = Style::default().fg(colors.muted);
        let dim_st = Style::default()
            .fg(colors.muted)
            .add_modifier(Modifier::DIM);

        if self.server_filtering {
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    to_ascii("Enter Done   ↑/↓ Move   Ctrl+U Clear   Esc Reset"),
                    muted_st,
                )))
                .centered(),
                Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
            );
        } else {
            let view_lbl = if self.server_trusted_only {
                "V All"
            } else {
                "V Trusted"
            };
            let row1 = format!("Enter Select   / Filter   o Sort   F Fastest   * Pin   {view_lbl}");
            let edit_st = if sel_is_custom { muted_st } else { dim_st };
            let row2 = Line::from(vec![
                Span::styled("A Add   ", muted_st),
                Span::styled("E Edit   D Delete", edit_st),
                Span::styled("   R Refresh   Esc Close", muted_st),
            ]);
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(row1, muted_st))).centered(),
                Rect::new(inner.x, inner.y + inner.height - 2, inner.width, 1),
            );
            f.render_widget(
                Paragraph::new(row2).centered(),
                Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run_tui(
    db_path: PathBuf,
    size_idx: usize,
    duration_override: Option<u64>,
    streams_override: Option<usize>,
    max_bytes_override: Option<u64>,
    download_only: bool,
    privacy: bool,
    no_color: bool,
    theme: String,
    check_updates: bool,
    explicit: ExplicitPrefs,
    server: ServerSpec,
    custom_servers: Vec<CustomServerEntry>,
    initial_note: Option<String>,
) -> io::Result<i32> {
    let mut app = BlipTuiApp::new(
        db_path,
        size_idx,
        duration_override,
        streams_override,
        max_bytes_override,
        download_only,
        privacy,
        no_color,
        theme,
        check_updates,
        explicit,
        server,
        custom_servers,
        initial_note,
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

#[cfg(test)]
impl BlipTuiApp {
    /// Construct an offline, zero-network-thread `BlipTuiApp` backed by `db_path`
    /// for deterministic rendered-buffer and key-handling tests.
    pub(crate) fn new_for_test(
        db_path: PathBuf,
        privacy: bool,
        no_color: bool,
        theme: &str,
    ) -> rusqlite::Result<Self> {
        let store = HistoryStore::open(&db_path)?;
        let rows = store.fetch_all().unwrap_or_default();
        let last_db_data_version = store.data_version();
        let server = ServerSpec::cloudflare();
        Ok(Self {
            runner: SpeedTestRunner::new(),
            store,
            rows,
            selected_idx: 0,
            scroll_offset: 0,
            size_idx: 1,
            duration_override: None,
            streams_override: None,
            max_bytes_override: None,
            download_only: false,
            privacy,
            no_color,
            theme: normalize_theme_name(theme).to_string(),
            trends_mode: TrendsMode::Health,
            live_peek_mode: None,
            last_live_run: None,
            prefer_live_on_latest: false,
            modal: ModalKind::None,
            testing: false,
            tick: 0,
            test_rx: None,
            update_rx: None,
            update_info: None,
            update_prompted: false,
            update_scroll: 0,
            update_show_details: false,
            clipboard_msg: None,
            test_started_at: None,
            check_updates: false,
            server: server.clone(),
            custom_servers: Vec::new(),
            pinned_servers: Vec::new(),
            pending_saved_server_id: None,
            servers_catalog: vec![server],
            servers_rx: None,
            server_filter: String::new(),
            server_filtering: false,
            server_trusted_only: false,
            server_sort: ServerSort::Default,
            server_sort_desc: false,
            server_selected_idx: 0,
            server_scroll: 0,
            server_rtts: HashMap::new(),
            server_rtt_rx: None,
            server_rtt_cancel: None,
            server_fastest_rx: None,
            server_modal_msg: None,
            server_form: ServerFormState::default(),
            hist_sort: HistorySort::Id,
            hist_desc: true,
            hist_filter: String::new(),
            hist_filtering: false,
            hist_tab_base: None,
            hist_tab_idx: 0,
            export_format: ExportFormat::Csv,
            export_scope: ExportScope::Visible,
            export_scroll: 0,
            export_md_raw: false,
            export_result: None,
            help_tab: 0,
            help_scroll: 0,
            help_query: String::new(),
            help_searching: false,
            spotlight_query: String::new(),
            spotlight_scope: SpotlightScope::All,
            spotlight_selected: 0,
            spotlight_scroll: 0,
            spotlight_preview_theme: None,
            spotlight_feedback: None,
            glyph_mode: "unicode",
            text_weight: 0,
            speed_unit: SpeedUnit::Mbps,
            live_row: None,
            last_db_data_version,
            last_db_sync_check: Instant::now(),
            pending_delete_id: None,
            pending_note: None,
            note_edit_run_id: None,
            note_edit_buf: String::new(),
            note_edit_cursor: 0,
            note_edit_error: None,
            note_edit_feedback: None,
            note_edit_return_to_detail: false,
            compare_baseline_id: None,
            compare_a_id: None,
            compare_b_id: None,
            compare_return_to_detail: false,
            compare_cursor: 0,
            compare_scroll: 0,
            compare_feedback: None,
        })
    }

    pub(crate) fn press_key_for_test(&mut self, code: KeyCode) {
        let _ = self.handle_key(code, KeyModifiers::NONE);
    }

    pub(crate) fn render_to_buffer_for_test(&mut self, w: u16, h: u16) -> ratatui::buffer::Buffer {
        let backend = ratatui::backend::TestBackend::new(w, h);
        let mut term = Terminal::new(backend).expect("test terminal");
        term.draw(|f| self.render(f)).expect("draw frame");
        term.backend().buffer().clone()
    }

    pub(crate) fn compare_state_for_test(
        &self,
    ) -> (
        bool,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        usize,
        usize,
        usize,
    ) {
        (
            self.modal == ModalKind::Compare,
            self.compare_baseline_id,
            self.compare_a_id,
            self.compare_b_id,
            self.selected_idx,
            self.compare_cursor,
            self.compare_scroll,
        )
    }

    pub(crate) fn set_no_color_for_test(&mut self, no_color: bool) {
        self.no_color = no_color;
    }
}
