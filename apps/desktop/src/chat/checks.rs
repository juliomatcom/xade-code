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
    /// Its background command has not ended.
    Running,
    /// Its background command ended with no result.
    Stopped,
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
        | CheckStatus::Ran
        | CheckStatus::Running
        | CheckStatus::Stopped => CheckTone::Grey,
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

/// A short form of a shell command, for an observed check with no model name: the detected
/// check segment, past env assignments and wrappers.
pub fn short_command(command: &str) -> String {
    use crate::chat::result_card::{
        command_start, detected_check_segment, is_env_assignment, shell_words,
    };
    let segment = detected_check_segment(command)
        .unwrap_or_else(|| command.split('|').next().unwrap_or(command))
        .trim();
    let words = shell_words(segment);
    let start = command_start(&words).unwrap_or(0);
    let mut words = words[start..]
        .iter()
        .filter(|word| !is_env_assignment(word));
    let Some(first) = words.next() else {
        return String::new();
    };
    let program = first.rsplit('/').next().unwrap_or(first);
    let mut parts = vec![first.to_string()];
    let next = words.next();
    match program {
        "npm" | "pnpm" | "yarn" | "bun" => match next.map(String::as_str) {
            Some("run") => {
                parts.push("run".into());
                if let Some(script) = words.next() {
                    parts.push(script.to_string());
                }
            }
            Some(other) => parts.push(other.to_string()),
            None => {}
        },
        "python" | "python3" if next.map(String::as_str) == Some("-m") => {
            if let Some(module) = words.next() {
                return module.to_string();
            }
        }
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

const ROW_HEIGHT: f32 = 24.0;
const EXPANDED_ROW_HEIGHT: f32 = 22.0;
const ROW_SPINNER: f32 = 11.0;
const ROW_SPINNER_GAP: f32 = 5.0;
/// Below this width the command is dropped so the description keeps the room.
const COMMAND_MIN_WIDTH: f32 = 460.0;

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

/// Hover text and accessible explanation of one check row.
pub(crate) fn row_tooltip(row: &CheckRow, status: CheckStatus) -> String {
    let mut lines = vec![status_line(status)];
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
    let toggled = badge_row(ui, rows, workspace_last_edit, app_started_at, open, id);
    if toggled {
        open = !open;
        set_expanded(ui.ctx(), id, open);
    }
    show_cut_and_rows(ui, rows, cut, open, workspace_last_edit, app_started_at);
}

/// Expanded checks of a card: the cut count (when reported rows were cut) and one row per
/// check. The collapsed row, arrow and combined files drawer are drawn by the caller.
pub(crate) fn show_expanded_rows(
    ui: &mut egui::Ui,
    rows: &[CheckRow],
    cut: usize,
    workspace_last_edit: Option<OffsetDateTime>,
    app_started_at: OffsetDateTime,
) {
    show_cut_and_rows(ui, rows, cut, true, workspace_last_edit, app_started_at);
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
    workspace_last_edit: Option<OffsetDateTime>,
    app_started_at: OffsetDateTime,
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
    child.shrink_clip_rect(row_rect);
    child.spacing_mut().item_spacing.x = gap;
    for (i, row) in rows.iter().take(shown).enumerate() {
        let status = row.shown_status(workspace_last_edit, app_started_at);
        let response = badge(&mut child, status, &names[i]);
        badge_rects.push((response.rect, row_tooltip(row, status)));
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

fn request_open_script(ctx: &egui::Context, name: String, script: String) {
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
    let command_max = if show_command {
        let natural = text_width(ui, &chip_text, &detail_font);
        // The chip's padding and trailing icon come out of the room, not out of a command
        // that fits it.
        let room = ((width * 0.35).max(100.0) - 2.0 * cmd_pad_x - script_suffix_width).max(0.0);
        natural.min(room)
    } else {
        0.0
    };
    let clipped_command = if show_command {
        clip_text(&chip_text, command_max, |s| text_width(ui, s, &detail_font))
    } else {
        String::new()
    };
    let chip_display = if script_chip {
        format!("{clipped_command}{script_suffix}")
    } else {
        clipped_command.clone()
    };
    let command_width = if show_command {
        text_width(ui, &chip_display, &detail_font)
    } else {
        0.0
    };
    let command_box_width = command_width + 2.0 * cmd_pad_x;
    let gap = 8.0;
    let running = status == CheckStatus::Running;
    // A running row's spinner stands in for its icon.
    let spinner_width = if running {
        ROW_SPINNER + ROW_SPINNER_GAP
    } else {
        0.0
    };
    let left_width = if show_command {
        (width - command_box_width - gap - spinner_width).max(1.0)
    } else {
        (width - spinner_width).max(1.0)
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
    if !running {
        append(&mut job, icon, body.clone(), color);
        append(&mut job, " ", body.clone(), color);
    }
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
    child.shrink_clip_rect(rect);
    child.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
    if running {
        crate::ui::spinner(&mut child, ROW_SPINNER);
        child.add_space(ROW_SPINNER_GAP);
    }
    let clickable_script = is_script && !show_command;
    let sense = if clickable_script {
        Sense::click()
    } else {
        Sense::hover()
    };
    let left = child.add(egui::Label::new(job).sense(sense));
    let left = if clickable_script {
        if left.clicked() {
            request_open_script(child.ctx(), "script.sh".to_string(), detail.to_string());
        }
        left.on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(crate::i18n::t().chat.checks_open_script)
    } else if detail.is_empty() || is_script {
        left
    } else {
        left.on_hover_text(detail)
    };
    let remaining = (left_width - left.rect.width()).max(0.0);
    child.add_space(remaining);
    if show_command {
        child.add_space(gap);
        if row.detail_is_command {
            let bg_slot = child.painter().add(egui::Shape::Noop);
            child.add_space(cmd_pad_x);
            let resp = if script_chip {
                let resp = child.add(
                    egui::Label::new(
                        RichText::new(&chip_display)
                            .font(detail_font)
                            .color(theme::text_muted()),
                    )
                    .sense(Sense::click())
                    .truncate(),
                );
                if resp.clicked() {
                    request_open_script(child.ctx(), "script.sh".to_string(), detail.to_string());
                }
                resp.on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(crate::i18n::t().chat.checks_open_script)
            } else {
                let mut job = (*crate::chat::rich::markdown::highlight_code(
                    ui,
                    &detail_font,
                    theme::text_muted(),
                    "sh",
                    &clipped_command,
                ))
                .clone();
                job.wrap.max_rows = 1;
                job.wrap.max_width = command_width;
                job.wrap.overflow_character = Some('\u{2026}');
                child
                    .add(egui::Label::new(job).sense(Sense::hover()).truncate())
                    .on_hover_text(detail)
            };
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
                    .truncate(),
                )
                .on_hover_text(detail);
        }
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
            row_tooltip(&row, CheckStatus::PassedReported),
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
        let tip = row_tooltip(&row, CheckStatus::Passed);
        assert_eq!(tip, "Passed\nNo style problems\ncargo fmt --check");
        let with_failure = row_tooltip(&row, CheckStatus::Failed);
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
        };
        let tip = row_tooltip(&row, CheckStatus::Passed);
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
}
