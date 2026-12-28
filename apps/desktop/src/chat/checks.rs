//! The checks report models write in a ```checks fence, and the badges/rows that show it.

use std::path::{Path, PathBuf};

use egui::{Align, Layout, RichText, Sense, TextStyle, UiBuilder};
use time::OffsetDateTime;
use xade_proof::{tone, CheckDir, CheckRow, CheckStatus, CheckTone, LastEdit, StaleReason};

use crate::settings::theme;
use crate::ui::{controls, icons};

/// Badge names longer than about 18 characters are cut with an ellipsis.
pub fn badge_name(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= 18 {
        return name.to_string();
    }
    let mut out: String = chars.into_iter().take(17).collect();
    out.push('\u{2026}');
    out
}

fn state_id(ctx: &egui::Context, id: egui::Id) -> bool {
    ctx.data(|d| d.get_temp::<bool>(id.with("checks_open")).unwrap_or(false))
}

pub fn is_expanded(ctx: &egui::Context, id: egui::Id) -> bool {
    state_id(ctx, id)
}

fn set_expanded(ctx: &egui::Context, id: egui::Id, open: bool) {
    ctx.data_mut(|d| d.insert_temp(id.with("checks_open"), open));
}

const ROW_HEIGHT: f32 = 24.0;
const EXPANDED_ROW_HEIGHT: f32 = 22.0;
const ROW_SPINNER: f32 = 11.0;
const ROW_SPINNER_GAP: f32 = 5.0;
/// Below this width the command is dropped so the description keeps the room.
const COMMAND_MIN_WIDTH: f32 = 460.0;
/// The trailing per-check Run button and the gap before it.
const RUN_BUTTON_GAP: f32 = 4.0;
/// The spinner in the Run slot, matching the `Thinking…` spinner.
const RUN_SPINNER: f32 = 12.0;
/// Gap above the local check error and before its action button.
pub(crate) const LOCAL_ERROR_GAP: f32 = 4.0;
/// Height of a text action button ("Fix failed", "Ask agent to run it").
pub(crate) const ACTION_BUTTON_HEIGHT: f32 = 22.0;
/// Horizontal padding inside an action button, on each side.
const ACTION_BUTTON_PAD_X: f32 = 8.0;
/// Gap between side-by-side action buttons.
const ACTION_ROW_GAP: f32 = 6.0;

/// Height of the action row: its gap above and the gap below when a check row follows.
pub(crate) fn action_row_block_height(row_follows: bool) -> f32 {
    LOCAL_ERROR_GAP + ACTION_BUTTON_HEIGHT + if row_follows { LOCAL_ERROR_GAP } else { 0.0 }
}

pub(crate) fn status_word(status: CheckStatus) -> &'static str {
    let t = &crate::i18n::t().chat;
    match status {
        CheckStatus::Passed | CheckStatus::PassedReported => t.checks_passed,
        CheckStatus::Failed => t.checks_failed,
        CheckStatus::NotConfirmed => t.checks_not_confirmed,
        CheckStatus::NotRun => t.checks_not_run,
        CheckStatus::OutOfDate => t.checks_out_of_date,
        CheckStatus::Ran => t.checks_ran,
        CheckStatus::Running => t.checks_running,
        CheckStatus::Stopped => t.checks_stopped,
    }
}

fn badge_visual(tone: CheckTone) -> (&'static str, egui::Color32) {
    match tone {
        CheckTone::Passed => (icons::APPROVE, theme::ok()),
        CheckTone::Failed => (icons::CANCEL, theme::danger()),
        CheckTone::Grey => (icons::COLLAPSE, theme::text_muted()),
    }
}

pub(crate) fn status_line(status: CheckStatus) -> String {
    if status == CheckStatus::PassedReported {
        return crate::i18n::t().chat.checks_reported_by_model.to_string();
    }
    status_word(status).to_string()
}

/// The reason line for a row shown as out of date.
pub(crate) fn stale_reason_line(reason: StaleReason) -> &'static str {
    let t = &crate::i18n::t().chat;
    match reason {
        StaleReason::Files => t.checks_stale_files,
        StaleReason::Lockfiles => t.checks_stale_lockfiles,
        StaleReason::Unproven => t.checks_stale_unproven,
    }
}

fn with_stale_reason(tip: String, stale_reason: Option<StaleReason>) -> String {
    match stale_reason {
        Some(reason) => format!("{}\n{tip}", stale_reason_line(reason)),
        None => tip,
    }
}

fn relative_dir(from: &Path, to: &Path) -> Option<String> {
    let from_comps: Vec<_> = from.components().collect();
    let to_comps: Vec<_> = to.components().collect();
    if from_comps.is_empty() || to_comps.is_empty() {
        return None;
    }
    let mut common = 0;
    while common < from_comps.len()
        && common < to_comps.len()
        && from_comps[common] == to_comps[common]
    {
        common += 1;
    }
    if common == 0 {
        return None;
    }
    let mut out = PathBuf::new();
    for _ in common..from_comps.len() {
        out.push("..");
    }
    for component in &to_comps[common..] {
        out.push(component.as_os_str());
    }
    let text = out.display().to_string();
    if text.is_empty() || text == "." {
        Some(
            to.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or(text),
        )
    } else {
        Some(text)
    }
}

/// A path relative to `cwd` or `~/...`, whichever is shorter.
pub(crate) fn short_dir(path: &Path, cwd: Option<&Path>) -> String {
    let mut best = path.display().to_string();
    if let Some(relative) = cwd.and_then(|cwd| relative_dir(cwd, path)) {
        if relative.len() < best.len() {
            best = relative;
        }
    }
    if let Some(home) = xade_core::proc::home_dir() {
        if let Ok(rest) = path.strip_prefix(&home) {
            let home_text = if rest.as_os_str().is_empty() {
                "~".to_string()
            } else {
                format!("~/{}", rest.display())
            };
            if home_text.len() < best.len() {
                best = home_text;
            }
        }
    }
    best
}

pub(crate) fn foreign_tip(row: &CheckRow, cwd: Option<&Path>) -> Option<String> {
    if !row.foreign {
        return None;
    }
    let t = &crate::i18n::t().chat;
    Some(match &row.dir {
        Some(CheckDir::Known(path)) => (t.checks_foreign_dir_tip)(&short_dir(path, cwd)),
        _ => t.checks_unknown_dir_tip.to_string(),
    })
}

/// A wrong-checkout warning only replaces the icon of a pass; failures stay red.
pub(crate) fn wrong_checkout_warning(row: &CheckRow, status: CheckStatus) -> bool {
    row.wrong_checkout.is_some()
        && matches!(status, CheckStatus::Passed | CheckStatus::PassedReported)
}

pub(crate) fn wrong_checkout_tip(row: &CheckRow, cwd: Option<&Path>) -> Option<String> {
    let edits = row.wrong_checkout.as_ref()?;
    let ran = match &row.dir {
        Some(CheckDir::Known(path)) => short_dir(path, cwd),
        _ => String::new(),
    };
    Some((crate::i18n::t().chat.checks_wrong_checkout)(
        &short_dir(edits, cwd),
        &ran,
    ))
}

pub(crate) fn row_tips(row: &CheckRow, cwd: Option<&Path>) -> Vec<String> {
    let mut tips = Vec::new();
    if let Some(tip) = wrong_checkout_tip(row, cwd) {
        tips.push(tip);
    }
    if let Some(tip) = foreign_tip(row, cwd) {
        tips.push(tip);
    }
    tips
}

fn with_row_tips(mut tip: String, row: &CheckRow, cwd: Option<&Path>) -> String {
    for extra in row_tips(row, cwd) {
        tip.push('\n');
        tip.push_str(&extra);
    }
    tip
}

/// Hover text and accessible explanation of one check row.
pub(crate) fn row_tooltip_in(
    row: &CheckRow,
    status: CheckStatus,
    stale_reason: Option<StaleReason>,
    cwd: Option<&Path>,
) -> String {
    let mut lines = vec![status_line(status)];
    if status == CheckStatus::OutOfDate {
        if let Some(reason) = stale_reason {
            lines.push(stale_reason_line(reason).to_string());
        }
    }
    if row.was_failing && status == CheckStatus::Passed {
        lines.push(crate::i18n::t().chat.checks_was_failing.to_string());
    }
    if row.no_tests && matches!(status, CheckStatus::Ran | CheckStatus::PassedReported) {
        lines.push(crate::i18n::t().chat.checks_no_tests.to_string());
    }
    lines.extend(row_tips(row, cwd));
    if !row.description.is_empty() {
        lines.push(row.description.clone());
    }
    if !row.detail.is_empty() {
        lines.push(
            detail_chip_text(&row.detail, row.detail_is_command)
                .0
                .into_owned(),
        );
    }
    lines.join("\n")
}

#[cfg(test)]
pub(crate) fn row_tooltip(
    row: &CheckRow,
    status: CheckStatus,
    stale_reason: Option<StaleReason>,
) -> String {
    row_tooltip_in(row, status, stale_reason, None)
}

/// The command's duration as a tooltip line, when both times exist and it took at least a second.
pub(crate) fn duration_tooltip(row: &CheckRow) -> Option<String> {
    let started = row.started_at?;
    let ended = row.ended_at?;
    let secs = (ended - started).whole_seconds();
    if secs < 1 {
        return None;
    }
    let duration = if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    };
    Some((crate::i18n::t().chat.checks_command_took)(&duration))
}

fn with_duration(row: &CheckRow, text: String) -> String {
    match duration_tooltip(row) {
        Some(duration) => format!("{text}\n{duration}"),
        None => text,
    }
}

/// Tooltip of a row whose left label opens its observed output: detail, duration, then action.
fn output_tooltip(row: &CheckRow, chip_text: &str) -> String {
    let mut lines = Vec::new();
    if !row.detail.is_empty() {
        lines.push(chip_text.to_string());
    }
    if let Some(duration) = duration_tooltip(row) {
        lines.push(duration);
    }
    lines.push(crate::i18n::t().chat.checks_open_output.to_string());
    lines.join("\n")
}

fn text_width(ui: &egui::Ui, text: &str, font: &egui::FontId) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), font.clone(), theme::text())
        .size()
        .x
}

fn clip_text(text: &str, max_width: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(text) <= max_width {
        return text.to_string();
    }
    let ellipsis = "\u{2026}";
    if measure(ellipsis) >= max_width {
        return ellipsis.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut fits = 0;
    let mut over = chars.len();
    while over - fits > 1 {
        let keep = (fits + over) / 2;
        let mut candidate: String = chars[..keep].iter().collect();
        candidate.push_str(ellipsis);
        if measure(&candidate) <= max_width {
            fits = keep;
        } else {
            over = keep;
        }
    }
    if fits == 0 {
        return ellipsis.to_string();
    }
    let mut candidate: String = chars[..fits].iter().collect();
    candidate.push_str(ellipsis);
    candidate
}

/// At most `max_chars` chars of `text`, cut on a char boundary.
fn prefix_chars(text: &str, max_chars: usize) -> &str {
    match text.char_indices().nth(max_chars) {
        Some((at, _)) => &text[..at],
        None => text,
    }
}

fn redirection_len(bytes: &[u8], i: usize) -> Option<usize> {
    let b = *bytes.get(i)?;
    if b == b'&' && bytes.get(i + 1) == Some(&b'>') {
        return Some(if bytes.get(i + 2) == Some(&b'>') {
            3
        } else {
            2
        });
    }
    if b != b'<' && b != b'>' {
        return None;
    }
    let mut len = 1;
    let next = bytes.get(i + 1).copied();
    if matches!(next, Some(b'<' | b'>' | b'&' | b'|')) {
        len = 2;
        if b == b'<' && next == Some(b'<') && bytes.get(i + 2) == Some(&b'<') {
            len = 3;
        }
    }
    if bytes.get(i + len - 1) == Some(&b'&') {
        let mut end = i + len;
        if bytes.get(end) == Some(&b'-') {
            end += 1;
        } else {
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
        }
        len = end - i;
    }
    Some(len)
}

/// Byte length of an unquoted shell operator at `i`: `|`, `||`, `&&`, `;`, `&` or a
/// redirection (`>`, `>>`, `<`, `2>&1`, ...).
fn operator_len(text: &str, i: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let b = *bytes.get(i)?;
    if b.is_ascii_digit() {
        let mut end = i;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        let redir = redirection_len(bytes, end)?;
        return Some(end - i + redir);
    }
    match b {
        b'|' => Some(if bytes.get(i + 1) == Some(&b'|') {
            2
        } else {
            1
        }),
        b'&' if bytes.get(i + 1) == Some(&b'&') => Some(2),
        b'&' if bytes.get(i + 1) == Some(&b'>') => redirection_len(bytes, i),
        b'&' | b';' => Some(1),
        b'<' | b'>' => redirection_len(bytes, i),
        _ => None,
    }
}

/// A one-pass, quote-aware shell command job for a check chip.
fn command_job(command: &str, font: &egui::FontId) -> egui::text::LayoutJob {
    let text = prefix_chars(command, 300);
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('\u{2026}');
    let mut append = |piece: &str, color: egui::Color32| {
        if piece.is_empty() {
            return;
        }
        job.append(
            piece,
            0.0,
            egui::TextFormat {
                font_id: font.clone(),
                color,
                ..Default::default()
            },
        );
    };
    let mut i = 0;
    let mut command_start = true;
    while i < text.len() {
        let c = text[i..].chars().next().unwrap_or_default();
        if c.is_whitespace() {
            let start = i;
            while i < text.len() {
                let next = text[i..].chars().next().unwrap_or_default();
                if !next.is_whitespace() {
                    break;
                }
                i += next.len_utf8();
            }
            append(&text[start..i], theme::text_muted());
            continue;
        }
        if let Some(len) = operator_len(text, i) {
            let operator = &text[i..i + len];
            append(operator, theme::text_muted());
            i += len;
            if matches!(operator, "|" | "||" | "&&" | ";" | "&") {
                command_start = true;
            }
            continue;
        }
        // One word, split into unquoted and quoted segments.
        let start = i;
        let mut segments: Vec<(usize, usize, bool)> = Vec::new();
        let mut segment_start = i;
        while i < text.len() {
            let c = text[i..].chars().next().unwrap_or_default();
            if c == '\'' || c == '"' {
                if segment_start < i {
                    segments.push((segment_start, i, false));
                }
                let quote = c;
                let quote_start = i;
                i += quote.len_utf8();
                while i < text.len() {
                    let qc = text[i..].chars().next().unwrap_or_default();
                    if qc == '\\' && quote == '"' {
                        i += 1;
                        if i < text.len() {
                            let escaped = text[i..].chars().next().unwrap_or_default();
                            i += escaped.len_utf8();
                        }
                        continue;
                    }
                    i += qc.len_utf8();
                    if qc == quote {
                        break;
                    }
                }
                segments.push((quote_start, i, true));
                segment_start = i;
                continue;
            }
            if c == '\\' {
                i += c.len_utf8();
                if i < text.len() {
                    let escaped = text[i..].chars().next().unwrap_or_default();
                    i += escaped.len_utf8();
                }
                continue;
            }
            if c.is_whitespace() || operator_len(text, i).is_some() {
                break;
            }
            i += c.len_utf8();
        }
        if segment_start < i {
            segments.push((segment_start, i, false));
        }
        let word = &text[start..i];
        let env = xade_proof::is_env_assignment(word);
        let base = if command_start && env {
            theme::text_muted()
        } else if command_start {
            command_start = false;
            theme::text()
        } else if word.starts_with('-') {
            theme::accent()
        } else {
            theme::text_muted()
        };
        for (s, e, quoted) in segments {
            append(&text[s..e], if quoted { theme::text() } else { base });
        }
    }
    job
}

fn badge_width(ui: &egui::Ui, icon: &str, name: &str) -> f32 {
    let font = TextStyle::Body.resolve(ui.style());
    12.0 + text_width(ui, icon, &font) + 3.0 + text_width(ui, name, &font)
}

fn plus_badge_width(ui: &egui::Ui, hidden: usize) -> f32 {
    let font = TextStyle::Body.resolve(ui.style());
    12.0 + text_width(ui, &format!("+{hidden}"), &font)
}

/// How many leading badges fit, leaving room for a `+N` badge when rows are hidden.
fn fit_badges(widths: &[f32], avail: f32, gap: f32, plus_width: impl Fn(usize) -> f32) -> usize {
    for k in (0..=widths.len()).rev() {
        let shown: f32 =
            widths[..k].iter().sum::<f32>() + if k > 0 { gap * (k - 1) as f32 } else { 0.0 };
        let hidden = widths.len() - k;
        let plus = if hidden > 0 {
            gap + plus_width(hidden)
        } else {
            0.0
        };
        if shown + plus <= avail {
            return k;
        }
    }
    0
}

fn badge(ui: &mut egui::Ui, status: CheckStatus, name: &str, warning: bool) -> egui::Response {
    let (icon, color) = if warning {
        (icons::WARNING, theme::indicator_warn())
    } else {
        badge_visual(tone(status))
    };
    egui::Frame::new()
        .fill(color.gamma_multiply(0.14))
        .corner_radius(egui::CornerRadius::same(theme::CHIP_RADIUS))
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            ui.horizontal(|ui| {
                ui.label(RichText::new(icon).color(color));
                ui.add(egui::Label::new(RichText::new(name).color(color)).truncate());
            });
        })
        .response
}

fn plus_color(failed: bool) -> egui::Color32 {
    if failed {
        theme::danger()
    } else {
        theme::text_muted()
    }
}

fn plus_badge(ui: &mut egui::Ui, hidden: usize, failed: bool) -> egui::Response {
    let color = plus_color(failed);
    egui::Frame::new()
        .fill(color.gamma_multiply(0.14))
        .corner_radius(egui::CornerRadius::same(theme::CHIP_RADIUS))
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(format!("+{hidden}")).color(color));
        })
        .response
}

/// Draws the checks section: a collapsed badge row with a chevron, expanding to one row per
/// check. Narrow widths drop the command before the description.
#[allow(dead_code)]
pub fn show_rows(
    ui: &mut egui::Ui,
    rows: &[CheckRow],
    workspace_last_edit: Option<LastEdit>,
    app_started_at: OffsetDateTime,
    cwd: Option<&Path>,
    id: egui::Id,
) {
    show_rows_with_cut(ui, rows, 0, workspace_last_edit, app_started_at, cwd, id);
}

/// Draws the checks section with a muted count of reported rows cut by the parser cap.
pub fn show_rows_with_cut(
    ui: &mut egui::Ui,
    rows: &[CheckRow],
    cut: usize,
    workspace_last_edit: Option<LastEdit>,
    app_started_at: OffsetDateTime,
    cwd: Option<&Path>,
    id: egui::Id,
) {
    let t = &crate::i18n::t().chat;
    if rows.is_empty() {
        ui.label(
            RichText::new(t.checks_none)
                .small()
                .color(theme::text_muted()),
        );
        return;
    }
    let mut open = is_expanded(ui.ctx(), id);
    let toggled = badge_row(ui, rows, workspace_last_edit, app_started_at, cwd, open, id);
    if toggled {
        open = !open;
        set_expanded(ui.ctx(), id, open);
    }
    let _ = show_cut_and_rows(
        ui,
        rows,
        cut,
        open,
        workspace_last_edit,
        app_started_at,
        cwd,
        false,
        false,
        &[],
        None,
        None,
        false,
        false,
        id,
    );
}

/// What a click in the expanded checks asked for.
pub(crate) enum ExpandedClick {
    /// The "Fix failed" button.
    FixFailed,
    /// The left label of a row with observed output.
    OpenOutput(String),
    /// The per-check Play button: run the command locally.
    RunLocal {
        name: String,
        command: String,
        was_failed: bool,
    },
    /// Clicking the spinner of the local check's row cancels it.
    CancelLocalCheck,
    /// Ask the agent to run the check that could not run locally.
    AskAgent { prompt: String, name: String },
}

/// Expanded checks of a card: the cut count (when reported rows were cut) and one row per
/// check. The collapsed row, arrow and combined files drawer are drawn by the caller.
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_expanded_rows(
    ui: &mut egui::Ui,
    rows: &[CheckRow],
    cut: usize,
    workspace_last_edit: Option<LastEdit>,
    app_started_at: OffsetDateTime,
    cwd: Option<&Path>,
    current: bool,
    busy: bool,
    can_ask_agent: bool,
    local_check_error: Option<&crate::app::local_check::LocalCheckError>,
    checks_loading: bool,
    running_checks: &[String],
    local_check_name: Option<&str>,
    run_all: bool,
    id: egui::Id,
) -> Option<ExpandedClick> {
    let allow_run = current && !busy && running_checks.is_empty() && local_check_name.is_none();
    show_cut_and_rows(
        ui,
        rows,
        cut,
        true,
        workspace_last_edit,
        app_started_at,
        cwd,
        checks_loading,
        allow_run,
        running_checks,
        local_check_name,
        local_check_error,
        can_ask_agent,
        run_all,
        id,
    )
}

/// Draws the error message (wrapped to at most two lines, full text on hover).
fn show_local_check_error_message(
    ui: &mut egui::Ui,
    error: &crate::app::local_check::LocalCheckError,
) {
    ui.add_space(LOCAL_ERROR_GAP);
    let width = ui.available_width().max(1.0);
    let font = TextStyle::Small.resolve(ui.style());
    let job = local_check_error_layout_job(&error.message, font, width);
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    let response = ui.add(egui::Label::new(galley).selectable(false));
    let _ = response.on_hover_text(&error.message);
}

/// Draws the action row directly under an error or after the last failed row: Ask agent,
/// then Fix failed, side by side. Returns the click.
fn show_action_row(
    ui: &mut egui::Ui,
    ask: Option<&crate::app::local_check::LocalCheckError>,
    show_fix: bool,
    row_follows: bool,
) -> Option<ExpandedClick> {
    let ask = ask.filter(|error| error.prompt.is_some());
    if ask.is_none() && !show_fix {
        return None;
    }
    let t = &crate::i18n::t().chat;
    ui.add_space(LOCAL_ERROR_GAP);
    let clicked = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = ACTION_ROW_GAP;
            let mut clicked = None;
            if let Some(error) = ask {
                if action_button(ui, t.checks_ask_agent, icons::WHATS_NEW) {
                    if let Some(prompt) = &error.prompt {
                        clicked = Some(ExpandedClick::AskAgent {
                            prompt: prompt.clone(),
                            name: error.name.clone(),
                        });
                    }
                }
            }
            if show_fix && action_button(ui, t.checks_fix_failed, icons::WHATS_NEW) {
                clicked = clicked.or(Some(ExpandedClick::FixFailed));
            }
            clicked
        })
        .inner;
    if row_follows {
        ui.add_space(LOCAL_ERROR_GAP);
    }
    clicked
}

fn local_check_error_layout_job(
    message: &str,
    font: egui::FontId,
    width: f32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = width.max(1.0);
    job.wrap.max_rows = 2;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('\u{2026}');
    job.append(
        message,
        0.0,
        egui::TextFormat {
            font_id: font,
            color: theme::text(),
            ..Default::default()
        },
    );
    job
}

/// Height of a wrapped local check error message at `width`.
pub(crate) fn local_check_error_message_height(
    ctx: &egui::Context,
    message: &str,
    width: f32,
) -> f32 {
    let style = ctx.global_style();
    let font = TextStyle::Small.resolve(&style);
    let job = local_check_error_layout_job(message, font, width);
    ctx.fonts_mut(|fonts| fonts.layout_job(job)).size().y
}

/// Height added under the expanded rows by a local check error and the action row it owns.
pub(crate) fn local_check_error_block_height(
    ctx: &egui::Context,
    error: &crate::app::local_check::LocalCheckError,
    can_ask_agent: bool,
    has_fix_failed: bool,
    row_follows: bool,
    width: f32,
) -> f32 {
    let mut height = LOCAL_ERROR_GAP + local_check_error_message_height(ctx, &error.message, width);
    if (can_ask_agent && error.prompt.is_some()) || has_fix_failed {
        height += action_row_block_height(row_follows);
    }
    height
}

/// An action row button: the shared bordered secondary button with an icon, compact height,
/// plain-text accessibility label and focus ring.
#[allow(clippy::disallowed_methods)] // It has a height of its own.
fn action_button(ui: &mut egui::Ui, label: &str, icon: &str) -> bool {
    let padding = ui.spacing().button_padding;
    let response = ui
        .scope(|ui| {
            ui.spacing_mut().button_padding = egui::vec2(ACTION_BUTTON_PAD_X, padding.y);
            ui.add(
                egui::Button::new(icons::with(icon, label))
                    .small()
                    .min_size(egui::vec2(0.0, ACTION_BUTTON_HEIGHT)),
            )
        })
        .inner;
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect,
            egui::CornerRadius::same(theme::BUTTON_RADIUS),
            egui::Stroke::new(1.0, theme::accent()),
            egui::StrokeKind::Inside,
        );
    }
    let clicked = response.clicked();
    let _ = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    clicked
}

/// A one-line command safe to quote in a prompt, if the row holds one.
pub(crate) fn safe_single_line_command(row: &CheckRow) -> Option<&str> {
    let detail = row.detail.trim();
    (row.detail_is_command
        && !detail.is_empty()
        && !detail.contains('\n')
        && detail.chars().count() <= 200
        && !detail.contains('`'))
    .then_some(detail)
}

/// The prompt the "Fix failed" button drafts into the composer.
pub(crate) fn fix_failed_prompt(rows: &[&CheckRow]) -> String {
    let t = &crate::i18n::t().chat;
    let mut out = String::from(t.checks_fix_failed_header);
    for row in rows.iter().take(5) {
        out.push_str("\n- ");
        out.push_str(&row.name);
        if let Some(command) = safe_single_line_command(row) {
            out.push_str(": `");
            out.push_str(command);
            out.push('`');
        }
    }
    if rows.len() > 5 {
        out.push('\n');
        out.push_str(&(t.checks_fix_failed_more)(rows.len() - 5));
    }
    out.push_str("\n\n");
    out.push_str(t.checks_fix_failed_tail);
    out
}

/// The visible message a failed local check's "Ask agent to run it" button sends.
pub(crate) fn run_check_prompt(name: &str, command: &str) -> String {
    let t = &crate::i18n::t().chat;
    let mut out = String::from(t.checks_run_single_header);
    out.push_str("\n- ");
    out.push_str(name);
    let command = command.trim();
    if !command.is_empty() && !command.contains('\n') && !command.contains('`') {
        out.push_str(": `");
        out.push_str(command);
        out.push('`');
    }
    out.push_str("\n\n");
    out.push_str(t.checks_run_single_tail);
    out
}

#[allow(clippy::too_many_arguments)]
fn show_cut_and_rows(
    ui: &mut egui::Ui,
    rows: &[CheckRow],
    cut: usize,
    open: bool,
    workspace_last_edit: Option<LastEdit>,
    app_started_at: OffsetDateTime,
    cwd: Option<&Path>,
    checks_loading: bool,
    allow_run: bool,
    running_checks: &[String],
    local_check_name: Option<&str>,
    local_check_error: Option<&crate::app::local_check::LocalCheckError>,
    can_ask_agent: bool,
    run_all: bool,
    id: egui::Id,
) -> Option<ExpandedClick> {
    if cut > 0 {
        ui.add_space(2.0);
        ui.label(
            RichText::new((crate::i18n::t().chat.checks_cut)(cut))
                .small()
                .color(theme::text_muted()),
        );
    }
    if open {
        ui.add_space(4.0);
        let run_slot = !running_checks.is_empty()
            || local_check_name.is_some()
            || (allow_run
                && rows.iter().any(|row| {
                    !check_loading(row, checks_loading, app_started_at)
                        && play_available(row)
                        && run_button_eligible(
                            row.shown_status(workspace_last_edit, app_started_at),
                        )
                        && safe_single_line_command(row).is_some()
                }));
        let error_row =
            local_check_error.and_then(|error| rows.iter().position(|row| row.name == error.name));
        let last_failed = rows.iter().rposition(|row| {
            row.shown_status(workspace_last_edit, app_started_at) == CheckStatus::Failed
        });
        let ask_error = if can_ask_agent {
            local_check_error
        } else {
            None
        };
        let show_fix = can_ask_agent && last_failed.is_some();
        let mut error_drawn = false;
        let mut clicked = None;
        for (index, row) in rows.iter().enumerate() {
            let row_clicked = expanded_row(
                ui,
                row,
                workspace_last_edit,
                app_started_at,
                cwd,
                checks_loading,
                allow_run,
                run_slot,
                running_checks,
                local_check_name,
                run_all,
                id,
                index,
            );
            clicked = clicked.or(row_clicked);
            if let Some(error) = local_check_error {
                if error_row == Some(index) {
                    show_local_check_error_message(ui, error);
                    error_drawn = true;
                    let action_clicked =
                        show_action_row(ui, ask_error, show_fix, index + 1 < rows.len());
                    clicked = clicked.or(action_clicked);
                }
            } else if show_fix && last_failed == Some(index) {
                let action_clicked = show_action_row(ui, None, show_fix, index + 1 < rows.len());
                clicked = clicked.or(action_clicked);
            }
        }
        if let Some(error) = local_check_error {
            if !error_drawn {
                show_local_check_error_message(ui, error);
                let action_clicked = show_action_row(ui, ask_error, show_fix, false);
                clicked = clicked.or(action_clicked);
            }
        }
        return clicked;
    }
    None
}

/// The local run a row offers: not green, not running, its folder known and its command one safe
/// line.
fn run_request(
    row: &CheckRow,
    workspace_last_edit: Option<LastEdit>,
    app_started_at: OffsetDateTime,
    checks_loading: bool,
) -> Option<crate::app::local_check::LocalCheckRequest> {
    let status = row.shown_status(workspace_last_edit, app_started_at);
    if check_loading(row, checks_loading, app_started_at)
        || !play_available(row)
        || !run_button_eligible(status)
    {
        return None;
    }
    let command = safe_single_line_command(row)?;
    Some(crate::app::local_check::LocalCheckRequest {
        name: row.name.clone(),
        command: command.to_string(),
        was_failed: status == CheckStatus::Failed,
    })
}

/// What "run all" runs: every row's own local run, each command once, in card order.
pub(crate) fn run_all_requests(
    rows: &[CheckRow],
    workspace_last_edit: Option<LastEdit>,
    app_started_at: OffsetDateTime,
    checks_loading: bool,
) -> Vec<crate::app::local_check::LocalCheckRequest> {
    let mut requests: Vec<crate::app::local_check::LocalCheckRequest> = Vec::new();
    for row in rows {
        let request = run_request(row, workspace_last_edit, app_started_at, checks_loading);
        if let Some(request) = request {
            if !requests.iter().any(|old| old.command == request.command) {
                requests.push(request);
            }
        }
    }
    requests
}

/// A spinner in a Run button's slot; returns whether a clickable one was clicked.
fn spinner_slot(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    id: egui::Id,
    tip: &str,
    clickable: bool,
) -> bool {
    if ui.is_rect_visible(rect) {
        crate::ui::paint_spinner(
            ui.painter(),
            egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(RUN_SPINNER)),
        );
    }
    let sense = if clickable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, id, sense).on_hover_text(tip);
    response.widget_info(|| {
        let role = if clickable {
            egui::Role::Button
        } else {
            egui::Role::Label
        };
        egui::WidgetInfo::labeled(role, true, tip)
    });
    clickable
        && response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
}

/// A Run button: muted, in the primary color under the pointer.
fn play_slot(ui: &mut egui::Ui, rect: egui::Rect, id: egui::Id, tip: &str) -> bool {
    let color = if ui.rect_contains_pointer(rect) {
        theme::ok()
    } else {
        theme::text_muted()
    };
    controls::card_icon_button(ui, rect, id, icons::PLAY, tip, color)
}

/// The closed row's button: plays every check that has its own Run button, then spins until they
/// are done; a click on the spinner cancels them. Returns whether it was clicked.
pub(crate) fn run_all_button(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    id: egui::Id,
    running: bool,
) -> bool {
    let t = &crate::i18n::t().chat;
    if running {
        spinner_slot(ui, rect, id, t.checks_cancel_all_tip, true)
    } else {
        play_slot(ui, rect, id, t.checks_run_all_tip)
    }
}

/// The width and height of [`run_all_button`].
pub(crate) const RUN_BUTTON_SIZE: f32 = 22.0;

/// Whether a row gets the per-check Run button: not green and not already running.
fn run_button_eligible(status: CheckStatus) -> bool {
    tone(status) != CheckTone::Passed && status != CheckStatus::Running
}

/// Play is hidden when the row's folder could not be resolved.
fn play_available(row: &CheckRow) -> bool {
    row.dir != Some(CheckDir::Unknown)
}

/// Whether a check row is still running or waiting on a triggered rerun.
pub(crate) fn check_in_progress(
    row: &CheckRow,
    status: CheckStatus,
    running_checks: &[String],
) -> bool {
    status == CheckStatus::Running
        || (running_checks.iter().any(|name| name == &row.name)
            && tone(status) != CheckTone::Passed)
}

/// Whether a restored printed pass is waiting on the first tree print.
pub(crate) fn check_loading(
    row: &CheckRow,
    checks_loading: bool,
    app_started_at: OffsetDateTime,
) -> bool {
    checks_loading
        && matches!(
            row.status,
            CheckStatus::Passed | CheckStatus::PassedReported
        )
        && row.tree.is_some()
        && row.started_at.is_some_and(|at| at < app_started_at)
}

/// The checks shield, outlined in black like a CLI's mark; struck through while off.
/// Filled with a high-contrast rounded checkmark so it stays crisp and readable at 16–18 pt on
/// both light and dark themes and over any wallpaper.
pub(crate) fn paint_shield(ui: &egui::Ui, rect: egui::Rect, size: f32, on: bool) {
    let color = if on {
        theme::indicator_ok()
    } else {
        theme::indicator_idle()
    };
    let s = size / 18.0;
    let c = rect.center();
    let pt = |x: f32, y: f32| c + egui::vec2(x * s, y * s);
    let cubic = |p0: [f32; 2], p1: [f32; 2], p2: [f32; 2], p3: [f32; 2], t: f32| {
        let u = 1.0 - t;
        let x = u * u * u * p0[0]
            + 3.0 * u * u * t * p1[0]
            + 3.0 * u * t * t * p2[0]
            + t * t * t * p3[0];
        let y = u * u * u * p0[1]
            + 3.0 * u * u * t * p1[1]
            + 3.0 * u * t * t * p2[1]
            + t * t * t * p3[1];
        pt(x, y)
    };

    // Slightly rounded top corners + smooth convex curves to the bottom tip.
    let mut shield = vec![
        pt(-5.6, -7.2),
        pt(5.6, -7.2),
        pt(6.4, -6.9),
        pt(6.7, -6.1),
        pt(6.7, -1.2),
    ];
    const CURVE_STEPS: usize = 8;
    for i in 1..=CURVE_STEPS {
        let t = i as f32 / CURVE_STEPS as f32;
        shield.push(cubic([6.7, -1.2], [6.7, 3.0], [3.4, 6.2], [0.0, 7.6], t));
    }
    for i in 1..=CURVE_STEPS {
        let t = i as f32 / CURVE_STEPS as f32;
        shield.push(cubic([0.0, 7.6], [-3.4, 6.2], [-6.7, 3.0], [-6.7, -1.2], t));
    }
    shield.push(pt(-6.7, -6.1));
    shield.push(pt(-6.4, -6.9));

    let painter = ui.painter();
    let outline_w = 2.0 * controls::GLYPH_OUTLINE;
    painter.add(egui::Shape::closed_line(
        shield.clone(),
        egui::Stroke::new(outline_w, egui::Color32::BLACK),
    ));
    painter.add(egui::Shape::convex_polygon(
        shield,
        color,
        egui::Stroke::NONE,
    ));

    // Pick dark or white ink based on the fill's perceived luminance so the check pops on both
    // deep light-theme greens and bright dark-theme greens.
    let luma =
        0.299 * f32::from(color.r()) + 0.587 * f32::from(color.g()) + 0.114 * f32::from(color.b());
    let check_color = if luma > 155.0 {
        egui::Color32::from_rgb(0x0b, 0x24, 0x19)
    } else {
        egui::Color32::WHITE
    };

    let check = [pt(-3.1, 0.2), pt(-0.8, 2.5), pt(3.4, -2.3)];
    let check_w = 2.1 * s;
    let check_stroke = egui::Stroke::new(check_w, check_color);
    painter.line_segment([check[0], check[1]], check_stroke);
    painter.line_segment([check[1], check[2]], check_stroke);
    for p in check {
        painter.circle_filled(p, check_w * 0.5, check_color);
    }

    if !on {
        let scale = size / 13.0;
        let half = egui::Vec2::splat(6.0 * scale);
        let slash = [c - half, c + half];
        let width = 1.5 * scale;
        let outline = width + 2.0 * controls::GLYPH_OUTLINE;
        for (w, stroke_color) in [(outline, egui::Color32::BLACK), (width, color)] {
            painter.line_segment(slash, egui::Stroke::new(w, stroke_color));
            painter.circle_filled(slash[0], w * 0.5, stroke_color);
            painter.circle_filled(slash[1], w * 0.5, stroke_color);
        }
    }
}

/// The checks switch of the composers; returns the state it asks for when clicked.
pub(crate) fn shield_button(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    id: egui::Id,
    on: bool,
    icon_size: f32,
) -> Option<bool> {
    let t = &crate::i18n::t().chat;
    let tip = if on {
        t.checks_switch_on_tip
    } else {
        t.checks_switch_off_tip
    };
    let response = ui.interact(rect, id.with("checks_switch"), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    let inner = rect.shrink(2.0);
    let radius = egui::CornerRadius::same(theme::BUTTON_RADIUS);
    if response.is_pointer_button_down_on() {
        ui.painter()
            .rect_filled(inner, radius, theme::active_fill());
    } else if response.hovered() {
        ui.painter()
            .rect_filled(inner, radius, theme::glass(theme::bg_hover()));
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            inner,
            radius,
            egui::Stroke::new(1.0, theme::accent()),
            egui::StrokeKind::Inside,
        );
    }
    paint_shield(ui, rect, icon_size, on);
    let keyboard = response.has_focus()
        && ui.input_mut(|i| {
            i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                || i.consume_key(egui::Modifiers::NONE, egui::Key::Space)
        });
    let clicked = response.clicked() || keyboard;
    if clicked {
        response.request_focus();
    }
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tip);
    let _ = response;
    clicked.then_some(!on)
}

fn badge_row(
    ui: &mut egui::Ui,
    rows: &[CheckRow],
    workspace_last_edit: Option<LastEdit>,
    app_started_at: OffsetDateTime,
    cwd: Option<&Path>,
    open: bool,
    id: egui::Id,
) -> bool {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, ROW_HEIGHT), Sense::hover());
    let radius = egui::CornerRadius::same(theme::CHIP_RADIUS);
    let row_rect = rect;
    let hovered = ui.rect_contains_pointer(row_rect);
    let pressed = hovered && ui.input(|i| i.pointer.primary_down());
    if hovered {
        let fill = if pressed {
            theme::active_fill()
        } else {
            theme::glass(theme::bg_hover())
        };
        ui.painter().rect_filled(row_rect, radius, fill);
    }
    let chevron_w = 18.0;
    let content = egui::Rect::from_min_max(
        row_rect.min,
        egui::pos2(
            (row_rect.right() - chevron_w).max(row_rect.left()),
            row_rect.bottom(),
        ),
    );
    let avail = content.width().max(1.0);
    let names: Vec<String> = rows.iter().map(|row| badge_name(&row.name)).collect();
    let widths: Vec<f32> = rows
        .iter()
        .zip(&names)
        .map(|(row, name)| {
            let status = row.shown_status(workspace_last_edit, app_started_at);
            let warning = wrong_checkout_warning(row, status);
            let (icon, _) = if warning {
                (icons::WARNING, theme::indicator_warn())
            } else {
                badge_visual(tone(status))
            };
            badge_width(ui, icon, name)
        })
        .collect();
    let folder_tip = rows.iter().find_map(|row| wrong_checkout_tip(row, cwd));
    let folder_tip = folder_tip.or_else(|| rows.iter().find_map(|row| foreign_tip(row, cwd)));
    let gap = 4.0;
    let badge_avail = (avail
        - if folder_tip.is_some() {
            16.0 + gap
        } else {
            0.0
        })
    .max(1.0);
    let shown = fit_badges(&widths, badge_avail, gap, |hidden| {
        plus_badge_width(ui, hidden)
    });
    let mut badge_rects: Vec<(egui::Rect, String)> = Vec::new();
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(content)
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.shrink_clip_rect(row_rect);
    child.spacing_mut().item_spacing.x = gap;
    for (i, row) in rows.iter().take(shown).enumerate() {
        let status = row.shown_status(workspace_last_edit, app_started_at);
        let stale_reason = row.stale_reason(workspace_last_edit, app_started_at);
        let warning = wrong_checkout_warning(row, status);
        let response = badge(&mut child, status, &names[i], warning);
        badge_rects.push((
            response.rect,
            row_tooltip_in(row, status, stale_reason, cwd),
        ));
    }
    let hidden = rows.len() - shown;
    if hidden > 0 {
        let failed = rows[shown..].iter().any(|row| {
            tone(row.shown_status(workspace_last_edit, app_started_at)) == CheckTone::Failed
        });
        let _ = plus_badge(&mut child, hidden, failed);
    }
    if let Some(tip) = folder_tip {
        child
            .add(
                egui::Label::new(RichText::new(icons::FOLDER).color(theme::indicator_warn()))
                    .sense(Sense::hover()),
            )
            .on_hover_text(tip);
    }
    let chevron_rect = egui::Rect::from_center_size(
        egui::pos2(
            row_rect.right() - chevron_w / 2.0 - 2.0,
            row_rect.center().y,
        ),
        egui::vec2(12.0, 12.0),
    );
    controls::paint_centered_glyph(
        ui,
        chevron_rect,
        if open {
            icons::EXPANDED
        } else {
            icons::COLLAPSED
        },
        12.0,
        theme::text_muted(),
    );
    let response = ui.interact(row_rect, id.with("checks_row"), Sense::click());
    if response.has_focus() {
        ui.painter().rect_stroke(
            row_rect,
            radius,
            egui::Stroke::new(1.0, theme::accent()),
            egui::StrokeKind::Inside,
        );
    }
    let keyboard = response.has_focus()
        && ui.input_mut(|i| {
            i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                || i.consume_key(egui::Modifiers::NONE, egui::Key::Space)
        });
    let activated = response.clicked() || keyboard;
    if activated {
        response.request_focus();
    }
    let pointer = ui.input(|i| i.pointer.hover_pos());
    let tip = pointer.and_then(|pos| {
        badge_rects
            .iter()
            .find(|(badge_rect, _)| badge_rect.contains(pos))
            .map(|(_, tip)| tip.clone())
    });
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if let Some(tip) = tip {
        response.on_hover_text(tip);
    }
    activated
}

/// The chip label for a check's detail: multi-line commands summarize as `script (N lines)`
/// instead of clipping an unrelated first line (the chip opens the full script in a new window).
fn detail_chip_text(detail: &str, detail_is_command: bool) -> (std::borrow::Cow<'_, str>, bool) {
    if detail_is_command {
        let lines = detail.trim().lines().count();
        if lines > 1 {
            return (
                std::borrow::Cow::Owned((crate::i18n::t().chat.checks_script_lines)(lines)),
                true,
            );
        }
    }
    (std::borrow::Cow::Borrowed(detail), false)
}

fn open_script_id() -> egui::Id {
    egui::Id::unique(("xade_checks", "open_script"))
}

pub(crate) fn request_open_script(ctx: &egui::Context, name: String, script: String) {
    let id = open_script_id();
    ctx.data_mut(|d| {
        let mut queue = d.get_temp::<Vec<(String, String)>>(id).unwrap_or_default();
        queue.push((name, script));
        d.insert_temp(id, queue);
    });
    ctx.request_repaint();
}

/// Takes the script-opening requests queued this frame.
pub(crate) fn take_open_scripts(ctx: &egui::Context) -> Vec<(String, String)> {
    ctx.data_mut(|d| d.remove_temp::<Vec<(String, String)>>(open_script_id()))
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
fn expanded_row(
    ui: &mut egui::Ui,
    row: &CheckRow,
    workspace_last_edit: Option<LastEdit>,
    app_started_at: OffsetDateTime,
    cwd: Option<&Path>,
    checks_loading: bool,
    allow_run: bool,
    run_slot: bool,
    running_checks: &[String],
    local_check_name: Option<&str>,
    run_all: bool,
    id: egui::Id,
    index: usize,
) -> Option<ExpandedClick> {
    let status = row.shown_status(workspace_last_edit, app_started_at);
    let loading = check_loading(row, checks_loading, app_started_at);
    let stale_reason = (!loading)
        .then(|| row.stale_reason(workspace_last_edit, app_started_at))
        .flatten();
    let (icon, color) = if wrong_checkout_warning(row, status) {
        (icons::WARNING, theme::indicator_warn())
    } else {
        badge_visual(tone(status))
    };
    let width = ui.available_width();
    let slot = if run_slot {
        RUN_BUTTON_SIZE + RUN_BUTTON_GAP
    } else {
        0.0
    };
    let content_width = (width - slot).max(1.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, EXPANDED_ROW_HEIGHT), Sense::hover());
    let mono = TextStyle::Monospace.resolve(ui.style());
    let body = TextStyle::Body.resolve(ui.style());
    let detail = row.detail.as_str();
    let (chip_text, is_script) = detail_chip_text(detail, row.detail_is_command);
    let script_chip = is_script && row.detail_is_command;
    let detail_font = if row.detail_is_command {
        mono.clone()
    } else {
        body.clone()
    };
    let show_command = width >= COMMAND_MIN_WIDTH && !detail.is_empty();
    // Every detail keeps the chip's inset, so commands and reasons end on one edge.
    let cmd_pad_x = 6.0;
    let cmd_pad_y = 2.0;
    let script_suffix = format!(" {}", icons::EXTERNAL_LINK);
    let script_suffix_width = if script_chip {
        text_width(ui, &script_suffix, &detail_font)
    } else {
        0.0
    };
    let command_chip = show_command && row.detail_is_command && !script_chip;
    // The chip's padding and trailing icon come out of the room, not out of a command
    // that fits it.
    let room = ((width * 0.35).max(100.0) - 2.0 * cmd_pad_x - script_suffix_width).max(0.0);
    let command_max = if show_command && !command_chip {
        let natural = text_width(ui, &chip_text, &detail_font);
        natural.min(room)
    } else {
        0.0
    };
    let clipped_command = if show_command && !command_chip {
        clip_text(&chip_text, command_max, |s| text_width(ui, s, &detail_font))
    } else {
        String::new()
    };
    let chip_display = if script_chip {
        format!("{clipped_command}{script_suffix}")
    } else {
        clipped_command.clone()
    };
    let command_galley = if command_chip {
        // The text can only be cut between characters, so a width in whole characters keeps the
        // layout cached while the card resizes; text far past the room is never laid out.
        let char_width = ui.fonts_mut(|f| f.glyph_width(&detail_font, '0')).max(1.0);
        let columns = (room / char_width).floor();
        let shown = prefix_chars(detail, (2.0 * columns + 1.0).max(0.0) as usize);
        let mut job = command_job(shown, &detail_font);
        job.wrap.max_width = columns * char_width + 0.5;
        Some(ui.fonts_mut(|f| f.layout_job(job)))
    } else {
        None
    };
    let command_width = if show_command {
        if let Some(galley) = &command_galley {
            galley.size().x
        } else {
            text_width(ui, &chip_display, &detail_font)
        }
    } else {
        0.0
    };
    let command_box_width = command_width + 2.0 * cmd_pad_x;
    let gap = 8.0;
    let running = status == CheckStatus::Running;
    let spinner_left = running || loading;
    // A running or loading row's spinner stands in for its icon.
    let spinner_width = if spinner_left {
        ROW_SPINNER + ROW_SPINNER_GAP
    } else {
        0.0
    };
    let left_width = if show_command {
        (content_width - command_box_width - gap - spinner_width).max(1.0)
    } else {
        (content_width - spinner_width).max(1.0)
    };
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('\u{2026}');
    job.wrap.max_width = left_width;
    let append =
        |job: &mut egui::text::LayoutJob, text: &str, font: egui::FontId, color: egui::Color32| {
            job.append(
                text,
                0.0,
                egui::TextFormat {
                    font_id: font,
                    color,
                    ..Default::default()
                },
            );
        };
    if !spinner_left {
        append(&mut job, icon, body.clone(), color);
        append(&mut job, " ", body.clone(), color);
    }
    if loading {
        append(
            &mut job,
            crate::i18n::t().chat.checks_loading_word,
            body.clone(),
            theme::text_muted(),
        );
    } else {
        append(&mut job, status_word(status), body.clone(), color);
    }
    if row.foreign {
        append(
            &mut job,
            &format!("  {}", icons::FOLDER),
            body.clone(),
            theme::indicator_warn(),
        );
    }
    if row.was_failing && status == CheckStatus::Passed {
        append(
            &mut job,
            &format!("  {}", crate::i18n::t().chat.checks_was_failing),
            body.clone(),
            theme::text_muted(),
        );
    }
    if row.status == CheckStatus::PassedReported && status != CheckStatus::OutOfDate {
        append(
            &mut job,
            &format!("  {}", crate::i18n::t().chat.checks_reported_by_model),
            body.clone(),
            theme::text_muted(),
        );
    }
    // The foreign folder mark takes one of the two spaces before the name so its gaps
    // balance while the row's total width stays the same.
    append(
        &mut job,
        if row.foreign { " " } else { "  " },
        body.clone(),
        theme::text(),
    );
    append(&mut job, &row.name, body.clone(), theme::text());
    if !row.description.is_empty() {
        append(&mut job, "  ", body.clone(), theme::text());
        append(
            &mut job,
            &row.description,
            body.clone(),
            theme::text_muted(),
        );
    }
    let content_rect =
        egui::Rect::from_min_max(rect.min, egui::pos2(rect.right() - slot, rect.bottom()));
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(content_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.shrink_clip_rect(content_rect);
    child.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
    if spinner_left {
        crate::ui::spinner(&mut child, ROW_SPINNER);
        child.add_space(ROW_SPINNER_GAP);
    }
    let clickable_script = is_script && !show_command;
    let clickable_output = !clickable_script && row.output_call.is_some();
    let sense = if clickable_script || clickable_output {
        Sense::click()
    } else {
        Sense::hover()
    };
    let left_has_tip = clickable_script
        || clickable_output
        || (!detail.is_empty() && !is_script)
        || stale_reason.is_some()
        || row.foreign
        || row.wrong_checkout.is_some();
    let left = child.add(
        egui::Label::new(job)
            .sense(sense)
            .show_tooltip_when_elided(!left_has_tip),
    );
    let mut clicked_output = None;
    let left = if clickable_script {
        if left.clicked() {
            request_open_script(child.ctx(), "script.sh".to_string(), detail.to_string());
        }
        let tip = with_row_tips(
            with_stale_reason(
                with_duration(row, crate::i18n::t().chat.checks_open_script.to_string()),
                stale_reason,
            ),
            row,
            cwd,
        );
        left.on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tip)
    } else if clickable_output {
        if left.clicked() {
            clicked_output = row.output_call.clone();
        }
        let tip = with_row_tips(
            with_stale_reason(output_tooltip(row, chip_text.as_ref()), stale_reason),
            row,
            cwd,
        );
        left.on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tip)
    } else if detail.is_empty() || is_script {
        let base = stale_reason.map(|reason| stale_reason_line(reason).to_string());
        if base.is_some() || row.foreign || row.wrong_checkout.is_some() {
            left.on_hover_text(with_row_tips(base.unwrap_or_default(), row, cwd))
        } else {
            left
        }
    } else {
        left.on_hover_text(with_row_tips(
            with_stale_reason(with_duration(row, detail.to_string()), stale_reason),
            row,
            cwd,
        ))
    };
    let remaining = (left_width - left.rect.width()).max(0.0);
    child.add_space(remaining);
    if show_command {
        child.add_space(gap);
        if row.detail_is_command {
            let bg_slot = child.painter().add(egui::Shape::Noop);
            child.add_space(cmd_pad_x);
            let resp = if let Some(galley) = command_galley {
                Some(
                    child
                        .add(
                            egui::Label::new(galley)
                                .sense(Sense::hover())
                                .show_tooltip_when_elided(false),
                        )
                        .on_hover_text(with_duration(row, detail.to_string())),
                )
            } else if script_chip {
                let resp = child.add(
                    egui::Label::new(
                        RichText::new(&chip_display)
                            .font(detail_font)
                            .color(theme::text_muted()),
                    )
                    .sense(Sense::click())
                    .truncate()
                    .show_tooltip_when_elided(false),
                );
                if resp.clicked() {
                    request_open_script(child.ctx(), "script.sh".to_string(), detail.to_string());
                }
                Some(
                    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(with_duration(
                            row,
                            crate::i18n::t().chat.checks_open_script.to_string(),
                        )),
                )
            } else {
                None
            };
            if let Some(resp) = resp {
                child.add_space(cmd_pad_x);
                let pill = egui::Rect::from_min_max(
                    egui::pos2(resp.rect.left() - cmd_pad_x, resp.rect.top() - cmd_pad_y),
                    egui::pos2(
                        resp.rect.right() + cmd_pad_x,
                        resp.rect.bottom() + cmd_pad_y,
                    ),
                );
                child.painter().set(
                    bg_slot,
                    egui::epaint::RectShape::new(
                        pill,
                        egui::CornerRadius::same(theme::BUTTON_RADIUS),
                        theme::glass(theme::bg_terminal()),
                        egui::Stroke::NONE,
                        egui::StrokeKind::Outside,
                    ),
                );
            }
        } else {
            child.add_space(cmd_pad_x);
            child
                .add(
                    egui::Label::new(
                        RichText::new(&clipped_command)
                            .font(detail_font)
                            .color(theme::text_muted()),
                    )
                    .sense(Sense::hover())
                    .truncate()
                    .show_tooltip_when_elided(false),
                )
                .on_hover_text(with_duration(row, detail.to_string()));
        }
    }
    let mut clicked = clicked_output.map(ExpandedClick::OpenOutput);
    let spinning = !loading
        && check_in_progress(row, status, running_checks)
        && status != CheckStatus::Running;
    let button_rect = egui::Rect::from_center_size(
        egui::pos2(rect.right() - RUN_BUTTON_SIZE / 2.0, rect.center().y),
        egui::Vec2::splat(RUN_BUTTON_SIZE),
    );
    if run_slot && spinning {
        let local = local_check_name.is_some_and(|name| name == row.name);
        let tip = if local {
            (crate::i18n::t().chat.checks_cancel_local_tip)(&row.name)
        } else {
            crate::i18n::t().chat.checks_running.to_string()
        };
        if spinner_slot(ui, button_rect, id.with(("check_spin", index)), &tip, local) {
            clicked = Some(ExpandedClick::CancelLocalCheck);
        }
    } else if run_slot && (allow_run || run_all) {
        let request = run_request(row, workspace_last_edit, app_started_at, checks_loading);
        if let Some(request) = request {
            let tip = (crate::i18n::t().chat.checks_run_local_tip)(&row.name, &request.command);
            if run_all {
                // Queued behind "run all": shown, but not to be started by hand.
                let size = egui::TextStyle::Button.resolve(ui.style()).size;
                let color = theme::text_muted().gamma_multiply(0.4);
                controls::paint_centered_glyph(ui, button_rect, icons::PLAY, size, color);
                ui.interact(button_rect, id.with(("check_run", index)), Sense::hover())
                    .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, false, &tip));
            } else if play_slot(ui, button_rect, id.with(("check_run", index)), &tip) {
                clicked = Some(ExpandedClick::RunLocal {
                    name: request.name,
                    command: request.command,
                    was_failed: request.was_failed,
                });
            }
        }
    }
    clicked
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use xade_proof::{
        order_rows, parse_checks, reported_rows, short_command, ChecksBlock, ReportedStatus,
    };

    #[test]
    fn parses_four_fields_with_pipes_in_the_command() {
        let source = "PASS | linter | No style problems | cargo fmt --check\n\
            fail | e2e | Opens a session | npm run e2e | tee log\n\
            Skip | full suite | All tests | left for before release\n";
        let Some(ChecksBlock::Report(report)) = parse_checks(source) else {
            panic!("not a report");
        };
        assert_eq!(report.len(), 3);
        assert_eq!(report[0].status, ReportedStatus::Fail);
        assert_eq!(report[0].name, "e2e");
        assert_eq!(report[0].detail, "npm run e2e | tee log");
        assert_eq!(report[1].status, ReportedStatus::Pass);
        assert_eq!(report[1].name, "linter");
        assert_eq!(report[1].description, "No style problems");
        assert_eq!(report[1].detail, "cargo fmt --check");
        assert_eq!(report[2].status, ReportedStatus::Skip);
        assert_eq!(report[2].detail, "left for before release");
    }

    #[test]
    fn parses_the_view_marker_alone_and_ignores_it_when_mixed_with_checks() {
        assert_eq!(parse_checks("view"), Some(ChecksBlock::View));
        assert_eq!(parse_checks("  VIEW \n"), Some(ChecksBlock::View));
        assert_eq!(parse_checks("off"), Some(ChecksBlock::Off));
        assert_eq!(parse_checks(" `OFF` \n"), Some(ChecksBlock::Off));
        let mixed = "view\npass | linter | Style | cargo fmt --check";
        let Some(ChecksBlock::Report(report)) = parse_checks(mixed) else {
            panic!("mixed block should use checks");
        };
        assert_eq!(report.len(), 1);
        assert_eq!(
            parse_checks("view\nnot a check"),
            None,
            "no valid check line and not the marker alone"
        );
    }

    #[test]
    fn ignores_malformed_lines_and_empty_blocks() {
        assert!(parse_checks("").is_none());
        assert!(parse_checks("\n   \n").is_none());
        assert!(parse_checks("maybe | name | Description | command").is_none());
        assert!(parse_checks("pass | name | only three fields").is_none());
        assert!(parse_checks("pass | | Description | command").is_none());
        assert!(parse_checks("pass | name | Description |").is_none());
        let Some(ChecksBlock::Report(report)) =
            parse_checks("wat | Bad | x | y\npass | good | Good | cargo test\nbad | Still bad")
        else {
            panic!("one valid line");
        };
        assert_eq!(report.len(), 1);
        assert_eq!(report[0].name, "good");
    }

    #[test]
    fn short_commands_and_long_badge_names_are_shortened() {
        assert_eq!(short_command("cargo test -p xade --lib"), "cargo test");
        assert_eq!(short_command("npm run build -- --watch"), "npm run build");
        assert_eq!(short_command("npm test"), "npm test");
        assert_eq!(short_command("pytest -q"), "pytest");
        assert_eq!(
            short_command(
                "PATH=/usr/bin:$PATH systemd-run --user --scope -q -- cargo test -p xade"
            ),
            "cargo test"
        );
        assert_eq!(
            short_command("env FOO=1 timeout 60 cargo test -p xade"),
            "cargo test"
        );
        assert_eq!(
            short_command("cd app && cargo build --release"),
            "cargo build"
        );
        assert_eq!(short_command("time npm test"), "npm test");
        assert_eq!(short_command("npx vitest run"), "vitest run");
        assert_eq!(short_command("./check.sh --fast"), "./check.sh");
        assert_eq!(short_command("python3 -m pytest -q"), "pytest");
        assert_eq!(badge_name("card tests"), "card tests");
        assert_eq!(badge_name("123456789012345678"), "123456789012345678");
        assert_eq!(
            badge_name("1234567890123456789"),
            "12345678901234567\u{2026}"
        );
    }

    #[test]
    fn badge_fitting_hides_tail_badges_and_reports_hidden_failures() {
        let widths = [50.0, 50.0, 50.0];
        let plus = |n: usize| if n < 10 { 30.0 } else { 40.0 };
        assert_eq!(fit_badges(&widths, 200.0, 4.0, plus), 3);
        assert_eq!(fit_badges(&widths, 150.0, 4.0, plus), 2);
        assert_eq!(fit_badges(&widths, 80.0, 4.0, plus), 0);
        let hidden_failed = |rows: &[CheckRow], shown: usize| {
            rows[shown..]
                .iter()
                .any(|row| tone(row.status) == CheckTone::Failed)
        };
        let rows = vec![
            CheckRow {
                status: CheckStatus::Passed,
                name: "a".into(),
                description: String::new(),
                detail: String::new(),
                detail_is_command: false,
                started_at: None,
                ended_at: None,
                no_tests: false,
                was_failing: false,
                output_call: None,
                tree: None,
                dir: None,
                foreign: false,
                foreign_edited_after: false,
                wrong_checkout: None,
                branch: None,
            },
            CheckRow {
                status: CheckStatus::Failed,
                name: "b".into(),
                description: String::new(),
                detail: String::new(),
                detail_is_command: false,
                started_at: None,
                ended_at: None,
                no_tests: false,
                was_failing: false,
                output_call: None,
                tree: None,
                dir: None,
                foreign: false,
                foreign_edited_after: false,
                wrong_checkout: None,
                branch: None,
            },
        ];
        let mut ordered = rows;
        order_rows(&mut ordered);
        assert_eq!(ordered[0].name, "b", "failed rows come first");
        assert!(
            !hidden_failed(&ordered, 1),
            "failed badge is kept before passed"
        );
    }

    #[test]
    fn badge_visuals_use_icon_and_color_by_tone() {
        assert_eq!(
            badge_visual(tone(CheckStatus::Passed)),
            (icons::APPROVE, theme::ok())
        );
        assert_eq!(
            badge_visual(tone(CheckStatus::Failed)),
            (icons::CANCEL, theme::danger())
        );
        for status in [
            CheckStatus::PassedReported,
            CheckStatus::NotRun,
            CheckStatus::NotConfirmed,
            CheckStatus::OutOfDate,
            CheckStatus::Ran,
        ] {
            assert_eq!(
                badge_visual(tone(status)),
                (icons::COLLAPSE, theme::text_muted()),
                "{status:?} is grey, never green"
            );
        }
    }

    #[test]
    fn model_reported_pass_is_grey_and_not_confirmed() {
        let row = CheckRow {
            status: CheckStatus::PassedReported,
            name: "tests".into(),
            description: "Tests pass".into(),
            detail: "cargo test".into(),
            detail_is_command: true,
            started_at: None,
            ended_at: None,
            no_tests: false,
            was_failing: false,
            output_call: None,
            tree: None,
            dir: None,
            foreign: false,
            foreign_edited_after: false,
            wrong_checkout: None,
            branch: None,
        };
        assert_eq!(tone(row.status), CheckTone::Grey);
        assert_eq!(
            row_tooltip(&row, CheckStatus::PassedReported, None),
            "Reported by the model, not confirmed\nTests pass\ncargo test"
        );
        let Some(ChecksBlock::Report(report)) =
            parse_checks("pass | tests | Tests pass | cargo test")
        else {
            panic!("report");
        };
        let rows = reported_rows(&report);
        assert_eq!(rows[0].status, CheckStatus::PassedReported);
        assert_eq!(tone(rows[0].status), CheckTone::Grey);
    }

    #[test]
    fn parses_loose_statuses_bullets_backticks_and_outer_pipes() {
        let source = "- passed | one | First | `cargo test`\n\
            * ok | two | Second | cargo build | tee log\n\
            | **not-a-status**\n\
            | `failed` | three | Third | `cargo clippy` |\n\
            | skipped | four | Fourth | later |";
        let Some(ChecksBlock::Report(report)) = parse_checks(source) else {
            panic!("report");
        };
        assert_eq!(report.len(), 4);
        let names: Vec<_> = report.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["three", "one", "two", "four"]);
        assert_eq!(report[0].status, ReportedStatus::Fail);
        assert_eq!(report[1].detail, "cargo test");
        assert_eq!(report[2].detail, "cargo build | tee log");
        assert_eq!(report[3].status, ReportedStatus::Skip);
        let Some(ChecksBlock::Report(report)) = parse_checks("`ok | five | Fifth | cargo check`")
        else {
            panic!("wrapped report");
        };
        assert_eq!(report[0].status, ReportedStatus::Pass);
        let Some(ChecksBlock::Report(report)) =
            parse_checks("| `ok` | six | Sixth | `cargo check` |")
        else {
            panic!("pipe-wrapped fields");
        };
        assert_eq!(report[0].name, "six");
        assert_eq!(report[0].detail, "cargo check");
    }

    #[test]
    fn caps_reported_rows_at_twenty_with_failures_first_and_counts_cut() {
        let mut source = String::new();
        for i in 0..499 {
            source.push_str(&format!("pass | p{i} | Pass {i} | cmd {i}\n"));
        }
        source.push_str("fail | broken | Broken | cargo test\n");
        let Some(ChecksBlock::Report(report)) = parse_checks(&source) else {
            panic!("report");
        };
        assert_eq!(report.len(), 20);
        assert_eq!(report.cut, 480);
        assert_eq!(report[0].name, "broken");
        assert_eq!(report[0].status, ReportedStatus::Fail);
        assert_eq!(report[1].name, "p0");
        assert_eq!(report[19].name, "p18");
    }

    #[test]
    fn a_plus_badge_hiding_a_failure_is_red() {
        assert_eq!(plus_color(false), theme::text_muted());
        assert_eq!(plus_color(true), theme::danger());
    }

    #[test]
    fn tooltip_names_status_description_and_command() {
        let row = CheckRow {
            status: CheckStatus::Passed,
            name: "linter".into(),
            description: "No style problems".into(),
            detail: "cargo fmt --check".into(),
            detail_is_command: true,
            started_at: None,
            ended_at: None,
            no_tests: false,
            was_failing: false,
            output_call: None,
            tree: None,
            dir: None,
            foreign: false,
            foreign_edited_after: false,
            wrong_checkout: None,
            branch: None,
        };
        let tip = row_tooltip(&row, CheckStatus::Passed, None);
        assert_eq!(tip, "Passed\nNo style problems\ncargo fmt --check");
        let with_failure = row_tooltip(&row, CheckStatus::Failed, None);
        assert!(with_failure.starts_with("Failed\n"));
    }

    #[test]
    fn row_tooltip_summarizes_multiline_commands_without_the_script_body() {
        let row = CheckRow {
            status: CheckStatus::Passed,
            name: "tests".into(),
            description: "All tests".into(),
            detail: "cat > /tmp/a <<'EOF'\nhi\nEOF\ncargo test".into(),
            detail_is_command: true,
            started_at: None,
            ended_at: None,
            no_tests: false,
            was_failing: false,
            output_call: None,
            tree: None,
            dir: None,
            foreign: false,
            foreign_edited_after: false,
            wrong_checkout: None,
            branch: None,
        };
        let tip = row_tooltip(&row, CheckStatus::Passed, None);
        assert_eq!(tip, "Passed\nAll tests\nscript (4 lines)");
        assert!(!tip.contains("cargo test") && !tip.contains("EOF"));
    }

    #[test]
    fn open_script_requests_queue_and_drain_cleanly() {
        let ctx = egui::Context::default();
        assert!(take_open_scripts(&ctx).is_empty());
        request_open_script(&ctx, "script.sh".into(), "echo one\necho two".into());
        request_open_script(&ctx, "other.sh".into(), "true".into());
        assert_eq!(
            take_open_scripts(&ctx),
            vec![
                ("script.sh".to_string(), "echo one\necho two".to_string()),
                ("other.sh".to_string(), "true".to_string()),
            ]
        );
        assert!(take_open_scripts(&ctx).is_empty(), "drained");
    }

    #[test]
    fn multiline_commands_summarize_as_script_line_count() {
        assert_eq!(
            detail_chip_text("cargo test", true),
            (std::borrow::Cow::Borrowed("cargo test"), false)
        );
        assert_eq!(
            detail_chip_text("cargo test\n", true),
            (std::borrow::Cow::Borrowed("cargo test\n"), false)
        );
        assert_eq!(
            detail_chip_text("cat > /tmp/a <<'EOF'\nhi\nEOF\ncargo test", true),
            (std::borrow::Cow::Owned("script (4 lines)".into()), true)
        );
        assert_eq!(
            detail_chip_text("line 1\nline 2", false),
            (std::borrow::Cow::Borrowed("line 1\nline 2"), false)
        );
    }

    #[test]
    fn clip_text_finds_the_longest_fit_by_binary_search() {
        use std::cell::Cell;

        let text: String = (0..200)
            .map(|i| char::from(b'a' + (i % 26) as u8))
            .collect();
        let calls = Cell::new(0);
        let measure = |s: &str| {
            calls.set(calls.get() + 1);
            s.chars().count() as f32
        };
        let out = clip_text(&text, 12.0, measure);
        let chars: Vec<char> = text.chars().collect();
        let mut expected: String = chars[..11].iter().collect();
        expected.push('\u{2026}');
        assert_eq!(out, expected);
        assert!(out.chars().count() <= 12);
        assert!(calls.get() <= 12, "{} measure calls", calls.get());
    }

    #[test]
    fn command_chip_ellipsizes_long_commands_and_shows_short_ones_whole() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let long = "cargo test -p xade --lib chat::result_card::some_really_long_test_name -- --exact --nocapture";
        let row = |name: &str, detail: &str| CheckRow {
            status: CheckStatus::Passed,
            name: name.into(),
            description: String::new(),
            detail: detail.into(),
            detail_is_command: true,
            started_at: None,
            ended_at: None,
            no_tests: false,
            was_failing: false,
            output_call: None,
            tree: None,
            dir: None,
            foreign: false,
            foreign_edited_after: false,
            wrong_checkout: None,
            branch: None,
        };
        let long_row = row("long", long);
        let short_row = row("short", "cargo test");
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(760.0, 300.0),
            )),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            expanded_row(
                ui,
                &long_row,
                None,
                OffsetDateTime::UNIX_EPOCH,
                None,
                false,
                false,
                false,
                &[],
                None,
                false,
                egui::Id::unique("row_test"),
                0,
            );
            expanded_row(
                ui,
                &short_row,
                None,
                OffsetDateTime::UNIX_EPOCH,
                None,
                false,
                false,
                false,
                &[],
                None,
                false,
                egui::Id::unique("row_test"),
                1,
            );
        });
        out.textures_delta.clear();
        fn collect(shape: &egui::Shape, out: &mut Vec<std::sync::Arc<egui::Galley>>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.clone()),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, out);
                    }
                }
                _ => {}
            }
        }
        let mut galleys = Vec::new();
        for clipped in &out.shapes {
            collect(&clipped.shape, &mut galleys);
        }
        let drawn = |galley: &egui::Galley| -> String {
            galley
                .rows
                .iter()
                .flat_map(|row| row.row.glyphs.iter().map(|glyph| glyph.chr))
                .collect()
        };
        let chips: Vec<String> = galleys
            .iter()
            .filter(|galley| galley.text().starts_with("cargo test"))
            .map(|galley| drawn(galley))
            .collect();
        assert_eq!(chips.len(), 2, "{chips:?}");
        assert!(
            chips.iter().any(|text| text == "cargo test"),
            "short command shown whole: {chips:?}"
        );
        assert!(
            chips
                .iter()
                .any(|text| text.starts_with("cargo test") && text.ends_with('…')),
            "long command ends in an ellipsis: {chips:?}"
        );
    }

    fn job_color_at(job: &egui::text::LayoutJob, byte: usize) -> egui::Color32 {
        job.sections
            .iter()
            .find(|section| section.byte_range.start.0 <= byte && byte < section.byte_range.end.0)
            .unwrap()
            .format
            .color
    }

    #[test]
    fn command_job_round_trips_text_and_colors_tokens() {
        let font = egui::FontId::monospace(12.0);
        let command = r#"FOO=1 cargo test --lib "a|b" 2>&1 | tail -3"#;
        let job = command_job(command, &font);
        assert_eq!(job.text, command);
        let quoted_pipe = job.text.find("\"a|b\"").unwrap() + 2;
        assert_eq!(
            job_color_at(&job, quoted_pipe),
            theme::text(),
            "the quoted pipe is a string"
        );
        let operator_pipe = job.text.rfind('|').unwrap();
        assert_eq!(
            job_color_at(&job, operator_pipe),
            theme::text_muted(),
            "the last pipe is an operator"
        );
        assert_eq!(
            job_color_at(&job, job.text.find("FOO=1").unwrap()),
            theme::text_muted()
        );
        assert_eq!(
            job_color_at(&job, job.text.find("cargo").unwrap()),
            theme::text()
        );
        assert_eq!(
            job_color_at(&job, job.text.find("--lib").unwrap()),
            theme::accent()
        );
        assert_eq!(
            job_color_at(&job, job.text.find("2>&1").unwrap()),
            theme::text_muted()
        );
        assert_eq!(
            job_color_at(&job, job.text.find("tail").unwrap()),
            theme::text()
        );
        assert_eq!(
            job_color_at(&job, job.text.find("-3").unwrap()),
            theme::accent()
        );
        let background = command_job("sleep 1 & cargo test", &font);
        assert_eq!(
            job_color_at(&background, background.text.find("cargo").unwrap()),
            theme::text(),
            "a lone ampersand starts a new command"
        );
    }

    #[test]
    fn command_job_cuts_at_300_chars_and_handles_unclosed_quotes_and_multibyte() {
        let font = egui::FontId::monospace(12.0);
        let unclosed = "cargo test \"unterminated";
        let job = command_job(unclosed, &font);
        assert_eq!(job.text, unclosed);
        let quote = unclosed.find('"').unwrap();
        assert_eq!(job_color_at(&job, quote), theme::text());

        let long = format!("echo {}", "é".repeat(400));
        let job = command_job(&long, &font);
        let expected: String = long.chars().take(300).collect();
        assert_eq!(job.text, expected);
        assert_eq!(job.text.chars().count(), 300);

        let ascii_long = "a".repeat(400);
        let job = command_job(&ascii_long, &font);
        assert_eq!(job.text, "a".repeat(300));
    }

    fn failed_row(name: &str, detail: &str, detail_is_command: bool) -> CheckRow {
        CheckRow {
            status: CheckStatus::Failed,
            name: name.into(),
            description: String::new(),
            detail: detail.into(),
            detail_is_command,
            started_at: None,
            ended_at: None,
            no_tests: false,
            was_failing: false,
            output_call: None,
            tree: None,
            dir: None,
            foreign: false,
            foreign_edited_after: false,
            wrong_checkout: None,
            branch: None,
        }
    }

    #[test]
    fn fix_failed_prompt_lists_five_checks_and_summarizes_the_rest() {
        let one = failed_row("tests", "cargo test -p xade", true);
        assert_eq!(
            fix_failed_prompt(&[&one]),
            "Fix these failed checks:\n\
             - tests: `cargo test -p xade`\n\
             \n\
             Run each one again first. For each, say whether the failure comes from the current changes, was there before, or is uncertain, and why. Fix only the ones the current changes caused. Do not weaken, skip or delete a test to make it pass.\n\
             Then run them again and report the result."
        );
        let rows: Vec<CheckRow> = (0..7)
            .map(|i| failed_row(&format!("check {i}"), &format!("cargo test {i}"), true))
            .collect();
        let refs: Vec<&CheckRow> = rows.iter().collect();
        let prompt = fix_failed_prompt(&refs);
        for i in 0..5 {
            assert!(prompt.contains(&format!("- check {i}: `cargo test {i}`")));
        }
        assert!(!prompt.contains("check 5") && !prompt.contains("check 6"));
        assert!(prompt.contains("- and 2 more"));
    }

    #[test]
    fn fix_failed_prompt_shows_only_one_short_backtick_free_command() {
        let multiline = failed_row("script", "echo one\necho two", true);
        let long = failed_row("long", &format!("cargo test {}", "x".repeat(190)), true);
        let backtick = failed_row("ticks", "cargo test `x`", true);
        let not_command = failed_row("skip", "not a command", false);
        let exactly_200 = failed_row("fit", &format!("cargo test {}", "x".repeat(189)), true);
        for row in [&multiline, &long, &backtick, &not_command] {
            let prompt = fix_failed_prompt(&[row]);
            assert!(prompt.contains(&format!("- {}\n", row.name)), "{prompt}");
            assert!(!prompt.contains(&format!("- {}:", row.name)), "{prompt}");
        }
        let prompt = fix_failed_prompt(&[&exactly_200]);
        assert!(prompt.contains(&format!("- fit: `{}`", exactly_200.detail)));
        let empty = failed_row("empty", "", true);
        let prompt = fix_failed_prompt(&[&empty]);
        assert!(prompt.contains("- empty\n"), "{prompt}");
    }

    #[test]
    fn duration_tooltip_requires_both_times_and_at_least_one_second() {
        let start = OffsetDateTime::UNIX_EPOCH + time::Duration::seconds(1_000);
        let row = |ended_at| CheckRow {
            status: CheckStatus::Passed,
            name: "tests".into(),
            description: String::new(),
            detail: "cargo test".into(),
            detail_is_command: true,
            started_at: Some(start),
            ended_at,
            no_tests: false,
            was_failing: false,
            output_call: None,
            tree: None,
            dir: None,
            foreign: false,
            foreign_edited_after: false,
            wrong_checkout: None,
            branch: None,
        };
        assert_eq!(
            duration_tooltip(&row(Some(start + time::Duration::milliseconds(999)))),
            None
        );
        assert_eq!(duration_tooltip(&row(None)), None);
        assert_eq!(
            duration_tooltip(&row(Some(start + time::Duration::seconds(42)))),
            Some("Command took 42s, including any approval wait".into())
        );
        assert_eq!(
            duration_tooltip(&row(Some(start + time::Duration::seconds(125)))),
            Some("Command took 2m 05s, including any approval wait".into())
        );
        assert_eq!(
            duration_tooltip(&row(Some(start + time::Duration::seconds(3_725)))),
            Some("Command took 1h 02m, including any approval wait".into())
        );
    }

    #[test]
    fn row_tooltip_says_was_failing_only_while_shown_passed() {
        let row = CheckRow {
            status: CheckStatus::Passed,
            name: "tests".into(),
            description: String::new(),
            detail: "cargo test".into(),
            detail_is_command: true,
            started_at: None,
            ended_at: None,
            no_tests: false,
            was_failing: true,
            output_call: None,
            tree: None,
            dir: None,
            foreign: false,
            foreign_edited_after: false,
            wrong_checkout: None,
            branch: None,
        };
        assert_eq!(
            row_tooltip(&row, CheckStatus::Passed, None),
            "Passed\nwas failing\ncargo test"
        );
        assert_eq!(
            row_tooltip(&row, CheckStatus::OutOfDate, None),
            "Out of date\ncargo test"
        );
    }

    #[test]
    fn output_tooltip_puts_detail_duration_and_action_on_separate_lines() {
        let start = OffsetDateTime::UNIX_EPOCH + time::Duration::seconds(1_000);
        let mut row = CheckRow {
            status: CheckStatus::Passed,
            name: "tests".into(),
            description: String::new(),
            detail: "cargo test -p xade --lib".into(),
            detail_is_command: true,
            started_at: Some(start),
            ended_at: Some(start + time::Duration::seconds(42)),
            no_tests: false,
            was_failing: false,
            output_call: Some("c0".into()),
            tree: None,
            dir: None,
            foreign: false,
            foreign_edited_after: false,
            wrong_checkout: None,
            branch: None,
        };
        let (chip_text, _) = detail_chip_text(&row.detail, row.detail_is_command);
        assert_eq!(
            output_tooltip(&row, chip_text.as_ref()),
            "cargo test -p xade --lib\nCommand took 42s, including any approval wait\nOpen output"
        );

        row.detail = "cat > /tmp/a <<'EOF'\nhi\nEOF\ncargo test".into();
        let (chip_text, _) = detail_chip_text(&row.detail, row.detail_is_command);
        let tip = output_tooltip(&row, chip_text.as_ref());
        assert_eq!(
            tip,
            "script (4 lines)\nCommand took 42s, including any approval wait\nOpen output"
        );
        assert!(!tip.contains("EOF") && !tip.contains("hi"));
    }

    #[test]
    fn stale_reason_tooltip_lines_name_the_reason() {
        let row = CheckRow {
            status: CheckStatus::Passed,
            name: "tests".into(),
            description: String::new(),
            detail: "cargo test".into(),
            detail_is_command: true,
            started_at: None,
            ended_at: None,
            no_tests: false,
            was_failing: false,
            output_call: None,
            tree: None,
            dir: None,
            foreign: false,
            foreign_edited_after: false,
            wrong_checkout: None,
            branch: None,
        };
        let cases = [
            (StaleReason::Files, "Files changed since this check ran"),
            (
                StaleReason::Lockfiles,
                "Only lockfiles changed since this check ran",
            ),
            (
                StaleReason::Unproven,
                "Xade can't confirm this result after a restart",
            ),
        ];
        for (reason, line) in cases {
            assert_eq!(
                row_tooltip(&row, CheckStatus::OutOfDate, Some(reason)),
                format!("Out of date\n{line}\ncargo test")
            );
            assert_eq!(
                row_tooltip(&row, CheckStatus::Passed, Some(reason)),
                "Passed\ncargo test",
                "only an out-of-date row shows the reason"
            );
            assert_eq!(
                with_stale_reason("Open output".to_string(), Some(reason)),
                format!("{line}\nOpen output")
            );
        }
        assert_eq!(
            row_tooltip(&row, CheckStatus::OutOfDate, None),
            "Out of date\ncargo test"
        );
        assert_eq!(
            with_stale_reason("Open output".to_string(), None),
            "Open output"
        );
    }

    #[test]
    fn run_check_prompt_names_the_check_and_command_without_error_text() {
        let t = crate::i18n::EN.chat;
        let prompt = run_check_prompt("tests", "cargo test");
        assert_eq!(
            prompt,
            format!(
                "{}\n- tests: `cargo test`\n\n{}",
                t.checks_run_single_header, t.checks_run_single_tail
            )
        );
        assert_eq!(
            prompt,
            "Run this check:\n- tests: `cargo test`\n\nRun only this check, do not change any files, and report the result."
        );
        let unsafe_command = run_check_prompt("script", "echo `x`\nexit 1");
        assert!(unsafe_command.starts_with("Run this check:\n- script\n\n"));
        assert!(!unsafe_command.contains("echo"));
        assert!(unsafe_command.ends_with(t.checks_run_single_tail));
    }

    fn walk_shapes(shape: &egui::Shape, visit: &mut dyn FnMut(&egui::Shape)) {
        visit(shape);
        if let egui::Shape::Vec(shapes) = shape {
            for shape in shapes {
                walk_shapes(shape, visit);
            }
        }
    }

    #[test]
    fn action_button_is_a_resting_pill_with_padding_hover_and_focus() {
        use egui_kittest::kittest::Queryable;
        struct ButtonState {
            left: f32,
            clicked: bool,
        }
        let harness = || {
            let state = ButtonState {
                left: 0.0,
                clicked: false,
            };
            let mut h = egui_kittest::Harness::builder()
                .with_size([300.0, 100.0])
                .with_context_setup(theme::apply)
                .build_ui_state(
                    |ui, state: &mut ButtonState| {
                        ui.add_space(10.0);
                        state.left = ui.cursor().left();
                        state.clicked |= action_button(ui, "Fix failed", icons::TERMINAL);
                    },
                    state,
                );
            h.run_steps(2);
            h
        };
        type ButtonRects = Vec<(egui::Color32, egui::Stroke, egui::CornerRadius)>;
        type ButtonText = Option<(egui::Pos2, egui::Vec2, egui::Color32)>;
        let rect_info = |h: &egui_kittest::Harness<'static, ButtonState>,
                         rect: egui::Rect|
         -> (ButtonRects, ButtonText) {
            let mut rects = Vec::new();
            let mut text = None;
            for clipped in &h.output().shapes {
                walk_shapes(&clipped.shape, &mut |shape| match shape {
                    egui::Shape::Rect(r)
                        if (r.rect.min - rect.min).length() < 0.1
                            && (r.rect.max - rect.max).length() < 0.1 =>
                    {
                        rects.push((r.fill, r.stroke, r.corner_radius));
                    }
                    egui::Shape::Text(t) if t.galley.text().ends_with("Fix failed") => {
                        let color = t.galley.job.sections[0].format.color;
                        text = Some((t.pos, t.galley.size(), color));
                    }
                    _ => {}
                });
            }
            (rects, text)
        };

        let mut h = harness();
        let rect = h.get_by_label("Fix failed").rect();
        assert!(
            h.query_by_label(&icons::with(icons::TERMINAL, "Fix failed"))
                .is_none(),
            "the accessibility label has no icon glyph"
        );
        assert!((rect.height() - ACTION_BUTTON_HEIGHT).abs() < 0.01);
        assert!((rect.left() - h.state().left).abs() < 0.01);
        let (rects, text) = rect_info(&h, rect);
        assert!(
            rects
                .iter()
                .any(|(fill, _, radius)| *fill == theme::button_fill()
                    && *radius == egui::CornerRadius::same(theme::BUTTON_RADIUS)),
            "resting fill and pill radius: {rects:?}"
        );
        assert!(
            rects
                .iter()
                .any(|(_, stroke, _)| { *stroke == egui::Stroke::new(1.0, theme::border()) }),
            "resting 1 px border: {rects:?}"
        );
        let (pos, size, color) = text.expect("label text");
        assert!((pos.x - rect.left() - 8.0).abs() < 0.01, "left padding");
        assert!(
            (rect.width() - size.x - 16.0).abs() < 0.01,
            "right padding: {} vs {}",
            rect.width(),
            size.x
        );
        assert!(
            (pos.y + size.y / 2.0 - rect.center().y).abs() < 0.5,
            "label is vertically centered"
        );
        assert_eq!(color, theme::text());

        h.hover_at(rect.center());
        h.run_steps(3);
        let (rects, text) = rect_info(&h, rect);
        assert!(
            rects.iter().any(|(fill, _, _)| *fill == theme::bg_hover()),
            "hover fill: {rects:?}"
        );
        assert!(
            rects
                .iter()
                .any(|(_, stroke, _)| *stroke == egui::Stroke::new(1.0, theme::border_strong())),
            "hover border: {rects:?}"
        );
        assert_eq!(text.expect("hover label text").2, theme::text());

        let mut focus = harness();
        focus.key_press(egui::Key::Tab);
        focus.run_steps(2);
        let (rects, _) = rect_info(&focus, focus.get_by_label("Fix failed").rect());
        assert!(
            rects
                .iter()
                .any(|(_, stroke, _)| { *stroke == egui::Stroke::new(1.0, theme::accent()) }),
            "keyboard focus ring: {rects:?}"
        );
        focus.key_press(egui::Key::Space);
        focus.run_steps(2);
        assert!(focus.state().clicked, "keyboard activates the button");
    }

    #[test]
    fn local_check_error_message_uses_regular_text_color() {
        let job = local_check_error_layout_job(
            "Could not run unit: boom",
            egui::FontId::proportional(12.0),
            300.0,
        );
        assert_eq!(job.sections[0].format.color, theme::text());
    }

    #[test]
    fn expanded_rows_place_actions_inline_after_their_rows() {
        use egui_kittest::kittest::Queryable;
        struct InlineState {
            rows: Vec<CheckRow>,
            error: Option<crate::app::local_check::LocalCheckError>,
        }
        let passed = |name: &str| CheckRow {
            status: CheckStatus::Passed,
            name: name.into(),
            description: String::new(),
            detail: "cargo test".into(),
            detail_is_command: true,
            started_at: None,
            ended_at: None,
            no_tests: false,
            was_failing: false,
            output_call: None,
            tree: None,
            dir: None,
            foreign: false,
            foreign_edited_after: false,
            wrong_checkout: None,
            branch: None,
        };
        let error = |name: &str, prompt: bool| crate::app::local_check::LocalCheckError {
            name: name.into(),
            message: format!("Could not run {name}: nope"),
            prompt: prompt.then(|| format!("Run {name}")),
        };
        type InlineCase = (
            &'static str,
            Vec<CheckRow>,
            Option<crate::app::local_check::LocalCheckError>,
            Vec<&'static str>,
            bool,
        );
        let cases: Vec<InlineCase> = vec![
            (
                "error on the first failed row before the next failed row and Fix failed",
                vec![
                    failed_row("unit", "cargo test", true),
                    failed_row("e2e", "cargo test", true),
                    passed("style"),
                ],
                Some(error("unit", true)),
                vec![
                    "unit",
                    "Could not run unit",
                    "Ask agent to run it",
                    "Fix failed",
                    "e2e",
                    "style",
                ],
                true,
            ),
            (
                "Fix failed under the fallback error after all rows",
                vec![
                    failed_row("unit", "cargo test", true),
                    failed_row("e2e", "cargo test", true),
                    passed("style"),
                ],
                Some(error("missing", false)),
                vec![
                    "unit",
                    "e2e",
                    "style",
                    "Could not run missing",
                    "Fix failed",
                ],
                false,
            ),
            (
                "both actions under an error on a passed row before later rows",
                vec![
                    failed_row("unit", "cargo test", true),
                    passed("style"),
                    passed("lint"),
                ],
                Some(error("style", true)),
                vec![
                    "unit",
                    "style",
                    "Could not run style",
                    "Ask agent to run it",
                    "Fix failed",
                    "lint",
                ],
                true,
            ),
            (
                "error on the last failed row comes before Fix failed",
                vec![
                    failed_row("unit", "cargo test", true),
                    failed_row("e2e", "cargo test", true),
                    passed("style"),
                ],
                Some(error("e2e", true)),
                vec![
                    "unit",
                    "e2e",
                    "Could not run e2e",
                    "Ask agent to run it",
                    "Fix failed",
                    "style",
                ],
                true,
            ),
        ];
        for (name, rows, error, expected_order, ask) in cases {
            let state = InlineState { rows, error };
            let mut h = egui_kittest::Harness::builder()
                .with_size([560.0, 400.0])
                .with_context_setup(theme::apply)
                .build_ui_state(
                    |ui, state: &mut InlineState| {
                        let _ = show_expanded_rows(
                            ui,
                            &state.rows,
                            0,
                            None,
                            OffsetDateTime::UNIX_EPOCH,
                            None,
                            true,
                            false,
                            true,
                            state.error.as_ref(),
                            false,
                            &[],
                            None,
                            false,
                            egui::Id::unique("inline_rows"),
                        );
                    },
                    state,
                );
            h.run_steps(3);
            assert_eq!(
                h.query_by_label(crate::i18n::EN.chat.checks_ask_agent)
                    .is_some(),
                ask,
                "{name}"
            );
            let mut texts: Vec<(String, f32)> = Vec::new();
            let mut button_heights = Vec::new();
            for clipped in &h.output().shapes {
                walk_shapes(&clipped.shape, &mut |shape| match shape {
                    egui::Shape::Text(t) => {
                        let text = t.galley.text().to_string();
                        let center = t.pos.y + t.galley.size().y / 2.0;
                        texts.push((text, center));
                    }
                    egui::Shape::Rect(r) if r.fill == theme::button_fill() => {
                        button_heights.push(r.rect.height());
                    }
                    _ => {}
                });
            }
            let y_of = |needle: &str| -> f32 {
                let row = |text: &str, needle: &str| -> bool {
                    if matches!(needle, "unit" | "e2e" | "style" | "lint") {
                        text.ends_with(needle)
                    } else {
                        text.contains(needle)
                    }
                };
                texts
                    .iter()
                    .find(|(text, _)| row(text, needle))
                    .unwrap_or_else(|| panic!("{name}: missing {needle} in {texts:?}"))
                    .1
            };
            let ys: Vec<f32> = expected_order.iter().map(|needle| y_of(needle)).collect();
            for (pair, names) in ys.windows(2).zip(expected_order.windows(2)) {
                let both_action_row = matches!(
                    (names[0], names[1]),
                    ("Ask agent to run it", "Fix failed") | ("Fix failed", "Ask agent to run it")
                );
                if both_action_row {
                    assert!(
                        (pair[0] - pair[1]).abs() < 0.5,
                        "{name}: both buttons share one row"
                    );
                } else {
                    assert!(
                        pair[0] < pair[1],
                        "{name}: {} ({}) should sit above {} ({})",
                        names[0],
                        pair[0],
                        names[1],
                        pair[1]
                    );
                }
            }
            assert!(!button_heights.is_empty(), "{name}: action button drawn");
            assert!(
                button_heights
                    .iter()
                    .all(|height| (*height - ACTION_BUTTON_HEIGHT).abs() < 0.01),
                "{name}: button heights {button_heights:?}"
            );
        }
    }

    #[test]
    fn expanded_rows_show_the_error_once_under_the_first_duplicate_name() {
        struct DuplicateState {
            rows: Vec<CheckRow>,
            error: Option<crate::app::local_check::LocalCheckError>,
        }
        let row = |name: &str| CheckRow {
            status: CheckStatus::Passed,
            name: name.into(),
            description: String::new(),
            detail: "cargo test".into(),
            detail_is_command: true,
            started_at: None,
            ended_at: None,
            no_tests: false,
            was_failing: false,
            output_call: None,
            tree: None,
            dir: None,
            foreign: false,
            foreign_edited_after: false,
            wrong_checkout: None,
            branch: None,
        };
        let state = DuplicateState {
            rows: vec![row("dup"), row("other"), row("dup")],
            error: Some(crate::app::local_check::LocalCheckError {
                name: "dup".into(),
                message: "Could not run dup: boom".into(),
                prompt: Some("Run dup".into()),
            }),
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size([560.0, 400.0])
            .with_context_setup(theme::apply)
            .build_ui_state(
                |ui, state: &mut DuplicateState| {
                    let _ = show_expanded_rows(
                        ui,
                        &state.rows,
                        0,
                        None,
                        OffsetDateTime::UNIX_EPOCH,
                        None,
                        true,
                        false,
                        true,
                        state.error.as_ref(),
                        false,
                        &[],
                        None,
                        false,
                        egui::Id::unique("duplicate_rows"),
                    );
                },
                state,
            );
        h.run_steps(3);
        let mut texts: Vec<(String, f32)> = Vec::new();
        for clipped in &h.output().shapes {
            walk_shapes(&clipped.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    let center = t.pos.y + t.galley.size().y / 2.0;
                    texts.push((t.galley.text().to_string(), center));
                }
            });
        }
        let errors: Vec<f32> = texts
            .iter()
            .filter(|(text, _)| text.contains("Could not run dup"))
            .map(|(_, y)| *y)
            .collect();
        assert_eq!(errors.len(), 1, "the error is shown once: {texts:?}");
        let dup_rows: Vec<f32> = texts
            .iter()
            .filter(|(text, _)| text.ends_with("dup"))
            .map(|(_, y)| *y)
            .collect();
        assert_eq!(dup_rows.len(), 2, "{texts:?}");
        let other = texts
            .iter()
            .find(|(text, _)| text.ends_with("other"))
            .unwrap()
            .1;
        assert!(dup_rows[0] < errors[0], "error under the first row");
        assert!(errors[0] < other, "error before the other row");
        assert!(other < dup_rows[1], "second duplicate follows");
    }

    #[test]
    fn foreign_and_wrong_checkout_tooltips_name_folders() {
        let t = crate::i18n::EN.chat;
        let base = CheckRow {
            status: CheckStatus::Passed,
            name: "tests".into(),
            description: String::new(),
            detail: "cargo test".into(),
            detail_is_command: true,
            started_at: None,
            ended_at: None,
            no_tests: false,
            was_failing: false,
            output_call: None,
            tree: None,
            dir: None,
            foreign: false,
            foreign_edited_after: false,
            wrong_checkout: None,
            branch: None,
        };
        let foreign = CheckRow {
            dir: Some(CheckDir::Known(PathBuf::from("/w/wt"))),
            foreign: true,
            ..base.clone()
        };
        let tip = row_tooltip_in(&foreign, CheckStatus::Passed, None, Some(Path::new("/w")));
        assert!(tip.contains(&(t.checks_foreign_dir_tip)("wt")), "{tip}");
        let unknown = CheckRow {
            dir: Some(CheckDir::Unknown),
            foreign: true,
            ..base.clone()
        };
        let tip = row_tooltip_in(&unknown, CheckStatus::Passed, None, Some(Path::new("/w")));
        assert!(tip.contains(t.checks_unknown_dir_tip), "{tip}");
        let wrong = CheckRow {
            dir: Some(CheckDir::Known(PathBuf::from("/w"))),
            wrong_checkout: Some(PathBuf::from("/w/wt")),
            branch: None,
            ..base.clone()
        };
        let tip = row_tooltip_in(&wrong, CheckStatus::Passed, None, Some(Path::new("/w")));
        assert!(tip.contains(&(t.checks_wrong_checkout)("wt", "w")), "{tip}");
        let failed = CheckRow {
            status: CheckStatus::Failed,
            ..wrong
        };
        let tip = row_tooltip_in(&failed, CheckStatus::Failed, None, Some(Path::new("/w")));
        assert!(tip.contains(&(t.checks_wrong_checkout)("wt", "w")), "{tip}");
    }

    #[test]
    fn wrong_checkout_warning_only_applies_to_passed_rows() {
        let base = CheckRow {
            status: CheckStatus::Passed,
            name: "tests".into(),
            description: String::new(),
            detail: "cargo test".into(),
            detail_is_command: true,
            started_at: None,
            ended_at: None,
            no_tests: false,
            was_failing: false,
            output_call: None,
            tree: None,
            dir: Some(CheckDir::Known(PathBuf::from("/w"))),
            foreign: false,
            foreign_edited_after: false,
            wrong_checkout: Some(PathBuf::from("/w/wt")),
            branch: None,
        };
        assert!(wrong_checkout_warning(&base, CheckStatus::Passed));
        assert!(wrong_checkout_warning(&base, CheckStatus::PassedReported));
        assert!(!wrong_checkout_warning(&base, CheckStatus::Failed));
        assert!(!wrong_checkout_warning(&base, CheckStatus::NotRun));
        let no_wrong = CheckRow {
            wrong_checkout: None,
            branch: None,
            ..base
        };
        assert!(!wrong_checkout_warning(&no_wrong, CheckStatus::Passed));
    }
}
