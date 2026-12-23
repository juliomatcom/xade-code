//! The checks report models write in a ```checks fence, and the badges/rows that show it.

use egui::{Align, Layout, RichText, Sense, TextStyle, UiBuilder};
use time::OffsetDateTime;

use crate::settings::theme;
use crate::ui::{controls, icons};

pub use xade_core::checks::{
    parse_checks, ChecksBlock, ChecksReport, ReportedCheck, ReportedStatus,
};

/// A row's base status before freshness is applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckStatus {
    Passed,
    /// A pass only the model reported, with no Xade confirmation of the result.
    PassedReported,
    Failed,
    NotConfirmed,
    NotRun,
    Ran,
    OutOfDate,
}

/// The three badge tones: failed (red), grey (unknown/not run/out of date), passed (green).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CheckTone {
    Failed,
    Grey,
    Passed,
}

pub fn tone(status: CheckStatus) -> CheckTone {
    match status {
        CheckStatus::Failed => CheckTone::Failed,
        CheckStatus::Passed => CheckTone::Passed,
        CheckStatus::PassedReported
        | CheckStatus::NotRun
        | CheckStatus::NotConfirmed
        | CheckStatus::OutOfDate
        | CheckStatus::Ran => CheckTone::Grey,
    }
}

/// One check row/badge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckRow {
    pub status: CheckStatus,
    pub name: String,
    pub description: String,
    /// The command, or the skip reason.
    pub detail: String,
    pub detail_is_command: bool,
    /// When the observed run started, for staleness; `None` when never observed.
    pub started_at: Option<OffsetDateTime>,
}

impl CheckRow {
    /// Applies the freshness rule: an edit after the check, or a restored session, is out of date.
    pub fn shown_status(
        &self,
        workspace_last_edit: Option<OffsetDateTime>,
        app_started_at: OffsetDateTime,
    ) -> CheckStatus {
        if matches!(
            self.status,
            CheckStatus::Passed | CheckStatus::PassedReported
        ) {
            if let Some(at) = self.started_at {
                if at < app_started_at || workspace_last_edit.is_some_and(|t| t > at) {
                    return CheckStatus::OutOfDate;
                }
            }
        }
        self.status
    }
}

/// Failed, then grey, then passed; keeps model order within each group.
pub fn order_rows(rows: &mut [CheckRow]) {
    rows.sort_by_key(|row| tone(row.status));
}

/// Rows for a report drawn in a message without a result card: no Xade evidence is at hand, so
/// a reported pass is shown as reported by the model.
pub fn reported_rows(report: &[ReportedCheck]) -> Vec<CheckRow> {
    let mut rows: Vec<CheckRow> = report
        .iter()
        .map(|check| {
            let (status, detail_is_command) = match check.status {
                ReportedStatus::Pass => (CheckStatus::PassedReported, true),
                ReportedStatus::Fail => (CheckStatus::Failed, true),
                ReportedStatus::Skip => (CheckStatus::NotRun, false),
            };
            CheckRow {
                status,
                name: check.name.clone(),
                description: check.description.clone(),
                detail: check.detail.clone(),
                detail_is_command,
                started_at: None,
            }
        })
        .collect();
    order_rows(&mut rows);
    rows
}

/// A short form of a shell command, for an observed check with no model name.
pub fn short_command(command: &str) -> String {
    let command = command.split('|').next().unwrap_or(command).trim();
    let mut words = command
        .split_whitespace()
        .filter(|word| !word.contains('='));
    let Some(first) = words.next() else {
        return String::new();
    };
    let program = first.rsplit('/').next().unwrap_or(first);
    let mut parts = vec![first.to_string()];
    let next = words.next();
    match program {
        "npm" | "pnpm" | "yarn" | "bun" => match next {
            Some("run") => {
                parts.push("run".into());
                if let Some(script) = words.next() {
                    parts.push(script.to_string());
                }
            }
            Some(other) => parts.push(other.to_string()),
            None => {}
        },
        _ => {
            if let Some(word) = next.filter(|word| !word.starts_with('-')) {
                parts.push(word.to_string());
            }
        }
    }
    parts.join(" ")
}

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

/// Shared result-card checks state id.
pub fn card_state_id(id: uuid::Uuid) -> egui::Id {
    egui::Id::unique(("result_checks", id))
}

const ROW_HEIGHT: f32 = 24.0;
const EXPANDED_ROW_HEIGHT: f32 = 22.0;
/// Below this width the command is dropped so the description keeps the room.
const COMMAND_MIN_WIDTH: f32 = 460.0;

fn status_word(status: CheckStatus) -> &'static str {
    let t = &crate::i18n::t().chat;
    match status {
        CheckStatus::Passed | CheckStatus::PassedReported => t.checks_passed,
        CheckStatus::Failed => t.checks_failed,
        CheckStatus::NotConfirmed => t.checks_not_confirmed,
        CheckStatus::NotRun => t.checks_not_run,
        CheckStatus::OutOfDate => t.checks_out_of_date,
        CheckStatus::Ran => t.checks_ran,
    }
}

fn badge_visual(tone: CheckTone) -> (&'static str, egui::Color32) {
    match tone {
        CheckTone::Passed => (icons::APPROVE, theme::ok()),
        CheckTone::Failed => (icons::CANCEL, theme::danger()),
        CheckTone::Grey => (icons::COLLAPSE, theme::text_muted()),
    }
}

fn status_line(status: CheckStatus) -> String {
    if status == CheckStatus::PassedReported {
        return crate::i18n::t().chat.checks_reported_by_model.to_string();
    }
    status_word(status).to_string()
}

fn badge_tooltip(row: &CheckRow, status: CheckStatus) -> String {
    let mut lines = vec![status_line(status)];
    if !row.description.is_empty() {
        lines.push(row.description.clone());
    }
    if !row.detail.is_empty() {
        lines.push(row.detail.clone());
    }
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
    let mut keep = chars.len();
    while keep > 1 {
        keep -= 1;
        let mut candidate: String = chars[..keep].iter().collect();
        candidate.push_str(ellipsis);
        if measure(&candidate) <= max_width {
            return candidate;
        }
    }
    ellipsis.to_string()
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

fn badge(ui: &mut egui::Ui, status: CheckStatus, name: &str) -> egui::Response {
    let (icon, color) = badge_visual(tone(status));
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

/// What the result card's checks section asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardChecksOut {
    None,
    ToggleExpanded,
    /// Run the checks once for this turn (the off badge was clicked).
    RunChecks,
    SetChecksEnabled(bool),
}

/// Everything the result card's checks section draws.
pub struct CardChecks<'a> {
    pub rows: &'a [CheckRow],
    pub cut: usize,
    /// Checks were off for this turn (or the session), so an empty row says `Checks off`.
    pub off: bool,
    pub checks_enabled: bool,
    /// The current card shows the shield switch.
    pub show_switch: bool,
    pub workspace_last_edit: Option<OffsetDateTime>,
    pub app_started_at: OffsetDateTime,
    pub id: egui::Id,
}

const SHIELD_W: f32 = 26.0;

/// Draws the checks section: a collapsed badge row with a chevron, expanding to one row per
/// check. Narrow widths drop the command before the description.
#[allow(dead_code)]
pub fn show_rows(
    ui: &mut egui::Ui,
    rows: &[CheckRow],
    workspace_last_edit: Option<OffsetDateTime>,
    app_started_at: OffsetDateTime,
    id: egui::Id,
) {
    show_rows_with_cut(ui, rows, 0, workspace_last_edit, app_started_at, id);
}

/// Draws the checks section with a muted count of reported rows cut by the parser cap.
pub fn show_rows_with_cut(
    ui: &mut egui::Ui,
    rows: &[CheckRow],
    cut: usize,
    workspace_last_edit: Option<OffsetDateTime>,
    app_started_at: OffsetDateTime,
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
    let (toggled, _) = badge_row(
        ui,
        rows,
        workspace_last_edit,
        app_started_at,
        open,
        id,
        None,
    );
    if toggled {
        open = !open;
        set_expanded(ui.ctx(), id, open);
    }
    show_cut_and_rows(ui, rows, cut, open, workspace_last_edit, app_started_at);
}

fn show_cut_and_rows(
    ui: &mut egui::Ui,
    rows: &[CheckRow],
    cut: usize,
    open: bool,
    workspace_last_edit: Option<OffsetDateTime>,
    app_started_at: OffsetDateTime,
) {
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
        for row in rows {
            expanded_row(ui, row, workspace_last_edit, app_started_at);
        }
    }
}

/// The result card's checks section: rows when present (failures still red when checks are off),
/// else a grey `Checks off` badge that runs checks once, or `No checks reported`; the current
/// card also carries the shield switch.
pub fn show_card(ui: &mut egui::Ui, card: CardChecks<'_>) -> CardChecksOut {
    if card.rows.is_empty() {
        return empty_card_row(ui, card.off, card.checks_enabled, card.show_switch, card.id);
    }
    let mut open = is_expanded(ui.ctx(), card.id);
    let (toggled, switch) = badge_row(
        ui,
        card.rows,
        card.workspace_last_edit,
        card.app_started_at,
        open,
        card.id,
        card.show_switch.then_some(card.checks_enabled),
    );
    if toggled {
        open = !open;
        set_expanded(ui.ctx(), card.id, open);
    }
    show_cut_and_rows(
        ui,
        card.rows,
        card.cut,
        open,
        card.workspace_last_edit,
        card.app_started_at,
    );
    match switch {
        Some(on) => CardChecksOut::SetChecksEnabled(on),
        None if toggled => CardChecksOut::ToggleExpanded,
        None => CardChecksOut::None,
    }
}

fn empty_card_row(
    ui: &mut egui::Ui,
    off: bool,
    checks_enabled: bool,
    show_switch: bool,
    id: egui::Id,
) -> CardChecksOut {
    let t = &crate::i18n::t().chat;
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, ROW_HEIGHT), Sense::hover());
    let switch_w = if show_switch { SHIELD_W } else { 0.0 };
    let content = egui::Rect::from_min_max(
        rect.min,
        egui::pos2((rect.right() - switch_w).max(rect.left()), rect.bottom()),
    );
    let mut out = CardChecksOut::None;
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(content)
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.set_clip_rect(rect);
    if off {
        let button = egui::Button::new(RichText::new(t.checks_off).color(theme::text_muted()))
            .fill(theme::text_muted().gamma_multiply(0.14))
            .stroke(egui::Stroke::NONE)
            .corner_radius(egui::CornerRadius::same(theme::CHIP_RADIUS));
        if child
            .add(button)
            .on_hover_text(t.checks_run_once_tip)
            .clicked()
        {
            out = CardChecksOut::RunChecks;
        }
    } else {
        child.label(
            RichText::new(t.checks_none)
                .small()
                .color(theme::text_muted()),
        );
    }
    if show_switch {
        let shield_rect = egui::Rect::from_min_max(
            egui::pos2(rect.right() - switch_w, rect.top()),
            rect.right_bottom(),
        );
        if let Some(on) = shield_button(ui, shield_rect, id, checks_enabled) {
            out = CardChecksOut::SetChecksEnabled(on);
        }
    }
    out
}

/// The shield switch in the card's checks row; returns the state it asks for when clicked.
fn shield_button(ui: &mut egui::Ui, rect: egui::Rect, id: egui::Id, on: bool) -> Option<bool> {
    let t = &crate::i18n::t().chat;
    let tip = if on {
        t.checks_switch_on_tip
    } else {
        t.checks_switch_off_tip
    };
    let response = ui.interact(rect, id.with("checks_switch"), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    let color = if on { theme::ok() } else { theme::text_muted() };
    let inner = rect.shrink(2.0);
    let radius = egui::CornerRadius::same(theme::BUTTON_RADIUS);
    if on {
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
    controls::paint_centered_glyph(ui, rect, icons::SECURE, 13.0, color);
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tip);
    response.clicked().then_some(!on)
}

fn badge_row(
    ui: &mut egui::Ui,
    rows: &[CheckRow],
    workspace_last_edit: Option<OffsetDateTime>,
    app_started_at: OffsetDateTime,
    open: bool,
    id: egui::Id,
    switch: Option<bool>,
) -> (bool, Option<bool>) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, ROW_HEIGHT), Sense::hover());
    let radius = egui::CornerRadius::same(theme::CHIP_RADIUS);
    let switch_w = if switch.is_some() { SHIELD_W } else { 0.0 };
    let row_rect = egui::Rect::from_min_max(
        rect.min,
        egui::pos2((rect.right() - switch_w).max(rect.left()), rect.bottom()),
    );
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
            let (icon, _) =
                badge_visual(tone(row.shown_status(workspace_last_edit, app_started_at)));
            badge_width(ui, icon, name)
        })
        .collect();
    let gap = 4.0;
    let shown = fit_badges(&widths, avail, gap, |hidden| plus_badge_width(ui, hidden));
    let mut badge_rects: Vec<(egui::Rect, String)> = Vec::new();
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(content)
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.set_clip_rect(row_rect);
    child.spacing_mut().item_spacing.x = gap;
    for (i, row) in rows.iter().take(shown).enumerate() {
        let status = row.shown_status(workspace_last_edit, app_started_at);
        let response = badge(&mut child, status, &names[i]);
        badge_rects.push((response.rect, badge_tooltip(row, status)));
    }
    let hidden = rows.len() - shown;
    if hidden > 0 {
        let failed = rows[shown..].iter().any(|row| {
            tone(row.shown_status(workspace_last_edit, app_started_at)) == CheckTone::Failed
        });
        let _ = plus_badge(&mut child, hidden, failed);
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
    let switch_clicked = switch.and_then(|on| {
        let shield_rect = egui::Rect::from_min_max(
            egui::pos2(rect.right() - switch_w, rect.top()),
            rect.right_bottom(),
        );
        shield_button(ui, shield_rect, id, on)
    });
    (activated, switch_clicked)
}

fn expanded_row(
    ui: &mut egui::Ui,
    row: &CheckRow,
    workspace_last_edit: Option<OffsetDateTime>,
    app_started_at: OffsetDateTime,
) {
    let status = row.shown_status(workspace_last_edit, app_started_at);
    let (icon, color) = badge_visual(tone(status));
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, EXPANDED_ROW_HEIGHT), Sense::hover());
    let mono = TextStyle::Monospace.resolve(ui.style());
    let body = TextStyle::Body.resolve(ui.style());
    let detail = row.detail.as_str();
    let detail_font = if row.detail_is_command {
        mono.clone()
    } else {
        body.clone()
    };
    let show_command = width >= COMMAND_MIN_WIDTH && !detail.is_empty();
    let command_max = if show_command {
        let natural = text_width(ui, detail, &detail_font);
        natural.min((width * 0.35).max(100.0))
    } else {
        0.0
    };
    let clipped_command = if show_command {
        clip_text(detail, command_max, |s| text_width(ui, s, &detail_font))
    } else {
        String::new()
    };
    let command_width = if show_command {
        text_width(ui, &clipped_command, &detail_font)
    } else {
        0.0
    };
    let gap = 8.0;
    let left_width = if show_command {
        (width - command_width - gap).max(1.0)
    } else {
        width.max(1.0)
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
    append(&mut job, icon, body.clone(), color);
    append(&mut job, " ", body.clone(), color);
    append(&mut job, status_word(status), body.clone(), color);
    if row.status == CheckStatus::PassedReported && status != CheckStatus::OutOfDate {
        append(
            &mut job,
            &format!("  {}", crate::i18n::t().chat.checks_reported_by_model),
            body.clone(),
            theme::text_muted(),
        );
    }
    append(&mut job, "  ", body.clone(), theme::text());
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
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.set_clip_rect(rect);
    child.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
    let left = child.add(egui::Label::new(job).sense(Sense::hover()));
    let left = if detail.is_empty() {
        left
    } else {
        left.on_hover_text(detail)
    };
    let remaining = (left_width - left.rect.width()).max(0.0);
    child.add_space(remaining);
    if show_command {
        child.add_space(gap);
        child
            .add(
                egui::Label::new(
                    RichText::new(&clipped_command)
                        .font(detail_font)
                        .color(theme::text_muted()),
                )
                .sense(Sense::hover())
                .truncate(),
            )
            .on_hover_text(detail);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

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
    fn reported_rows_order_failed_then_grey_then_passed() {
        let Some(ChecksBlock::Report(report)) = parse_checks(
            "pass | tests | Tests pass | cargo test\n\
             skip | e2e | Not run yet | later\n\
             fail | build | Build fails | cargo build\n\
             pass | lint | Lint clean | cargo clippy",
        ) else {
            panic!("report");
        };
        let rows = reported_rows(&report);
        let tones: Vec<_> = rows.iter().map(|row| tone(row.status)).collect();
        assert_eq!(
            tones,
            [
                CheckTone::Failed,
                CheckTone::Grey,
                CheckTone::Grey,
                CheckTone::Grey
            ]
        );
        assert_eq!(rows[0].name, "build");
        assert_eq!(rows[1].status, CheckStatus::PassedReported);
        assert_eq!(rows[2].status, CheckStatus::NotRun);
        assert_eq!(rows[3].status, CheckStatus::PassedReported);
    }

    #[test]
    fn short_commands_and_long_badge_names_are_shortened() {
        assert_eq!(short_command("cargo test -p xade --lib"), "cargo test");
        assert_eq!(short_command("npm run build -- --watch"), "npm run build");
        assert_eq!(short_command("npm test"), "npm test");
        assert_eq!(short_command("pytest -q"), "pytest");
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
            },
            CheckRow {
                status: CheckStatus::Failed,
                name: "b".into(),
                description: String::new(),
                detail: String::new(),
                detail_is_command: false,
                started_at: None,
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
        };
        assert_eq!(tone(row.status), CheckTone::Grey);
        assert_eq!(
            badge_tooltip(&row, CheckStatus::PassedReported),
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
        };
        let tip = badge_tooltip(&row, CheckStatus::Passed);
        assert_eq!(tip, "Passed\nNo style problems\ncargo fmt --check");
        let with_failure = badge_tooltip(&row, CheckStatus::Failed);
        assert!(with_failure.starts_with("Failed\n"));
    }
}
