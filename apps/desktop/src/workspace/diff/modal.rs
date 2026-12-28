//! The diff review modal and the VS Code launcher.

use std::collections::HashMap;
use std::ops::Range;
use std::process::{Command, Stdio};

use egui::text::LayoutJob;
use egui::{Align, Color32, Layout, RichText, TextStyle};
use egui_extras::syntax_highlighting::{highlight_with, CodeTheme};
use xade_core::ProviderId;

use crate::settings::theme;
use crate::ui::controls;
use crate::ui::icons;
use crate::workspace::diff::model::{Cell, DiffData, Kind, Row};
use crate::workspace::editor::SYNTAX;

const GUTTER: f32 = 44.0;
/// Lines longer than this skip syntect highlighting, which can stall on long Markdown.
const MAX_HIGHLIGHT_BYTES: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ModalAction {
    None,
    Accept,
    AcceptAuto,
    Cancel,
    /// Hide the modal without deciding.
    Close,
    /// Hide the modal and open the file in Xade Code's editor.
    OpenInXade,
    /// Hide the modal and ask which model this provider reviews the uncommitted changes with.
    Review(ProviderId),
}

/// Starts `cmd` with no stdio and reaps it in the background.
pub fn spawn_detached(cmd: Command) {
    let program = cmd.get_program().to_owned();
    if let Err(e) = try_spawn_detached(cmd) {
        tracing::warn!(error = %e, "could not start {program:?}");
    }
}

/// Like `spawn_detached`, for a caller that reports a failure itself.
pub fn try_spawn_detached(mut cmd: Command) -> std::io::Result<()> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    xade_core::proc::LeadGroup::no_window(&mut cmd);
    let mut child = cmd.spawn()?;
    // Reap the launcher so it does not linger as a zombie.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Shows the modal. `can_decide` adds Accept / Accept & Enable Auto / Cancel; otherwise it is read-only.
pub fn show(
    ctx: &egui::Context,
    id: egui::Id,
    data: &DiffData,
    rel_path: &str,
    can_decide: bool,
    reviewers: &[(ProviderId, &'static str)],
) -> ModalAction {
    let t = &crate::i18n::t().workspace;
    let mut action = ModalAction::None;
    // The padding sits outside this size, so the whole modal stays within 80%.
    let size = ctx.content_rect().size() * 0.8
        - egui::Vec2::splat(2.0 * f32::from(crate::ui::MODAL_MARGIN));
    let resp = crate::ui::modal(ctx, id).show(ctx, |ui| {
        ui.set_min_size(size);
        ui.set_max_size(size);
        ui.horizontal(|ui| {
            ui.label(RichText::new((t.diff_review_title)(rel_path)).strong());
            if ui
                .button(icons::with(icons::FILE, t.diff_open_in_xade))
                .clicked()
            {
                action = ModalAction::OpenInXade;
            }
            if !reviewers.is_empty() {
                if let Some(by) = crate::windows::session::review_menu_button(ui, reviewers) {
                    action = ModalAction::Review(by);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if can_decide {
                    if ui
                        .button(icons::with(icons::CANCEL, t.diff_cancel))
                        .clicked()
                    {
                        action = ModalAction::Cancel;
                    }
                    let accept = |t: String| controls::primary_button(t);
                    if ui
                        .add(accept(icons::with(icons::ACCEPT, t.diff_accept)))
                        .clicked()
                    {
                        action = ModalAction::Accept;
                    }
                    if ui
                        .add(accept(icons::with(icons::ACCEPT, t.diff_accept_auto)))
                        .clicked()
                    {
                        action = ModalAction::AcceptAuto;
                    }
                } else if controls::window_button(ui, icons::CLOSE, t.diff_close, "").clicked() {
                    action = ModalAction::Close;
                }
            });
        });
        ui.separator();
        if data.too_large {
            ui.label(RichText::new(t.diff_too_large).color(theme::text_muted()));
        } else {
            body(ui, data);
        }
    });
    if action == ModalAction::None && resp.should_close() {
        action = ModalAction::Close;
    }
    action
}

/// Height of the horizontal scrollbar under the rows.
const H_BAR: f32 = 12.0;
/// The thumb never gets narrower than this.
const MIN_THUMB: f32 = 24.0;
/// Room after the longest line, so its last glyph is not flush with the edge.
const END_PAD: f32 = 16.0;

/// Where the code of the diff for `path` is scrolled sideways (both columns together).
fn h_scroll_id(path: &std::path::Path) -> egui::Id {
    egui::Id::unique(("diff_hscroll", path))
}

/// Width, in monospace characters, of the longest line of the diff (a tab counts as four).
fn longest_line(data: &DiffData) -> usize {
    let width = |c: &Option<Cell>| {
        c.as_ref().map_or(0, |c| {
            c.text
                .chars()
                .map(|ch| if ch == '\t' { 4 } else { 1 })
                .sum::<usize>()
        })
    };
    data.rows
        .iter()
        .filter_map(|r| match r {
            Row::Pair(l, r) => Some(width(l).max(width(r))),
            Row::Sep(_) => None,
        })
        .max()
        .unwrap_or(0)
}

/// The two columns side by side. The line numbers stay put while the code of both columns
/// scrolls sideways together (wheel, swipe or the bar under the rows) when a line is wider than
/// its column.
pub fn body(ui: &mut egui::Ui, data: &DiffData) {
    let row_h = ui.text_style_height(&TextStyle::Monospace) + 4.0;
    let code_theme = CodeTheme::from_style(ui.style());
    // Syntect matches a syntax by extension (or file name), not by language name.
    let token = data
        .path
        .extension()
        .or_else(|| data.path.file_name())
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned());

    let id = h_scroll_id(&data.path);
    let font = TextStyle::Monospace.resolve(ui.style());
    let char_w = ui.fonts_mut(|f| f.glyph_width(&font, 'M'));
    let longest_id = egui::Id::unique(("diff_longest", &data.path, data.rows.len()));
    let longest =
        ui.data_mut(|d| *d.get_temp_mut_or_insert_with(longest_id, || longest_line(data)));
    let code_w = longest as f32 * char_w + END_PAD;
    // What the rows will have, less the vertical bar they may get.
    let full_w = ui.available_width();
    let half_est = (full_w - ui.spacing().scroll.allocated_width() - 8.0) / 2.0;
    let view_w = (half_est - GUTTER).max(1.0);
    let max_scroll = (code_w - view_w).max(0.0);
    let bar_h = if max_scroll > 0.0 { H_BAR } else { 0.0 };
    let area_h = (ui.available_height() - bar_h).max(row_h);
    let mut h_scroll: f32 = ui.data(|d| d.get_temp(id)).unwrap_or(0.0);

    // A sideways wheel or swipe over the rows moves the code (egui leaves x to us: the rows'
    // scroll area only takes y).
    let body_rect = egui::Rect::from_min_size(
        ui.available_rect_before_wrap().min,
        egui::vec2(full_w, area_h),
    );
    if max_scroll > 0.0 && ui.rect_contains_pointer(body_rect) {
        let dx = ui.input(|i| i.smooth_scroll_delta.x);
        if dx != 0.0 {
            h_scroll -= dx;
            ui.ctx().request_repaint();
        }
    }
    h_scroll = h_scroll.clamp(0.0, max_scroll);

    // `show_rows` sizes its viewport with this spacing, and the rows are drawn without any.
    ui.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::vertical()
        .id_salt(("diff_rows", &data.path))
        .auto_shrink([false, false])
        .max_height(area_h)
        .show_rows(ui, row_h, data.rows.len(), |ui, range| {
            let width = ui.available_width();
            let half = (width - 8.0) / 2.0;
            for row in &data.rows[range] {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(width, row_h), egui::Sense::hover());
                match row {
                    Row::Sep(label) => {
                        ui.painter().text(
                            rect.left_center(),
                            egui::Align2::LEFT_CENTER,
                            label,
                            TextStyle::Small.resolve(ui.style()),
                            theme::text_muted(),
                        );
                    }
                    Row::Pair(l, r) => {
                        let left = egui::Rect::from_min_size(rect.min, egui::vec2(half, row_h));
                        let right = egui::Rect::from_min_size(
                            egui::pos2(rect.min.x + half + 8.0, rect.min.y),
                            egui::vec2(half, row_h),
                        );
                        paint_cell(ui, left, l.as_ref(), &token, &code_theme, h_scroll);
                        paint_cell(ui, right, r.as_ref(), &token, &code_theme, h_scroll);
                    }
                }
            }
        });

    if max_scroll > 0.0 {
        let (track, _) = ui.allocate_exact_size(egui::vec2(full_w, H_BAR), egui::Sense::hover());
        h_scroll = h_scroll_bar(ui, id, track, h_scroll, max_scroll, view_w / code_w);
    }
    ui.data_mut(|d| d.insert_temp(id, h_scroll));
}

/// One line of a unified diff: a section label or a cell.
enum Unified<'a> {
    Sep(&'a str),
    Code(&'a Cell),
}

/// The rows as one column, a `-` line then a `+` line where a pair differs.
fn unified_lines(data: &DiffData) -> Vec<Unified<'_>> {
    let mut out = Vec::with_capacity(data.rows.len());
    for row in &data.rows {
        match row {
            Row::Sep(label) => out.push(Unified::Sep(label)),
            Row::Pair(Some(l), Some(r)) if l.kind == Kind::Same && r.kind == Kind::Same => {
                out.push(Unified::Code(r));
            }
            Row::Pair(l, r) => {
                if let Some(l) = l.as_ref().filter(|l| l.kind != Kind::Same || r.is_none()) {
                    out.push(Unified::Code(l));
                }
                if let Some(r) = r {
                    out.push(Unified::Code(r));
                }
            }
        }
    }
    out
}

/// A small numbered marker on the row of a line of the new file, with that row tinted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineMark {
    pub line: usize,
    pub number: u8,
    pub color: Color32,
}

/// The row of line `n`: the new side of the line when the diff has one, else its old side.
fn row_of(lines: &[Unified<'_>], n: usize) -> Option<usize> {
    let of = |kinds: &[Kind]| {
        lines.iter().position(
            |l| matches!(l, Unified::Code(c) if c.line_no == n && kinds.contains(&c.kind)),
        )
    };
    of(&[Kind::Add, Kind::Same]).or_else(|| of(&[Kind::Del]))
}

/// The marks of each row they land on, in the order given; a mark on a line the diff does not
/// show is left out.
fn marks_by_row(lines: &[Unified<'_>], marks: &[LineMark]) -> HashMap<usize, Vec<LineMark>> {
    let mut by_row: HashMap<usize, Vec<LineMark>> = HashMap::new();
    for m in marks {
        if let Some(row) = row_of(lines, m.line) {
            by_row.entry(row).or_default().push(*m);
        }
    }
    by_row
}

/// The diff as a single column on the terminal background: line numbers, a `-` / `+` / space
/// sign and syntax-highlighted code, scrolling both ways. For narrow spaces such as a side panel.
/// Each of `marks` tints its row and puts its number in a gutter left of the row, reserved only
/// when there are marks; the row of line `focus` is highlighted, and `scroll` brings it into view.
pub fn unified_body_with_marks(
    ui: &mut egui::Ui,
    data: &DiffData,
    marks: &[LineMark],
    focus: Option<usize>,
    scroll: bool,
    background_radius: egui::CornerRadius,
) {
    let row_h = ui.text_style_height(&TextStyle::Monospace) + 4.0;
    let code_theme = CodeTheme::from_style(ui.style());
    let token = data
        .path
        .extension()
        .or_else(|| data.path.file_name())
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
    let font = TextStyle::Monospace.resolve(ui.style());
    let char_w = ui.fonts_mut(|f| f.glyph_width(&font, 'M'));
    let lines = unified_lines(data);
    let longest = lines
        .iter()
        .map(|l| match l {
            Unified::Code(c) => c
                .text
                .chars()
                .map(|ch| if ch == '\t' { 4 } else { 1 })
                .sum::<usize>(),
            Unified::Sep(_) => 0,
        })
        .max()
        .unwrap_or(0);
    let by_row = marks_by_row(&lines, marks);
    let mark_w = mark_gutter(row_h, by_row.values().map(Vec::len).max().unwrap_or(0));
    let width = (mark_w + GUTTER + longest as f32 * char_w + END_PAD).max(ui.available_width());
    ui.painter().rect_filled(
        ui.available_rect_before_wrap(),
        background_radius,
        theme::bg_terminal(),
    );
    ui.spacing_mut().item_spacing.y = 0.0;
    let marked = focus.and_then(|n| row_of(&lines, n));
    let mut area = egui::ScrollArea::both()
        .id_salt(("unified_rows", &data.path))
        .auto_shrink([false, false]);
    if let (true, Some(i)) = (scroll, marked) {
        area = area.vertical_scroll_offset((i as f32 - 2.0).max(0.0) * row_h);
    }
    area.show_rows(ui, row_h, lines.len(), |ui, range| {
        let first = range.start;
        for (offset, line) in lines[range].iter().enumerate() {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(width, row_h), egui::Sense::hover());
            let row = first + offset;
            let row_marks = by_row.get(&row);
            if let Some(first_mark) = row_marks.and_then(|m| m.first()) {
                ui.painter()
                    .rect_filled(rect, 0.0, first_mark.color.gamma_multiply(0.14));
            }
            if marked == Some(row) {
                ui.painter()
                    .rect_filled(rect, 0.0, theme::bg_row_selected());
                ui.painter().rect_stroke(
                    rect,
                    0.0,
                    egui::Stroke::new(1.0, theme::text()),
                    egui::StrokeKind::Inside,
                );
            }
            // The code keeps to the right of the marks' gutter.
            let code =
                egui::Rect::from_min_max(egui::pos2(rect.left() + mark_w, rect.top()), rect.max);
            match line {
                Unified::Sep(label) => {
                    ui.painter().text(
                        code.left_center(),
                        egui::Align2::LEFT_CENTER,
                        label,
                        TextStyle::Small.resolve(ui.style()),
                        theme::text_muted(),
                    );
                }
                Unified::Code(cell) => {
                    paint_cell(ui, code, Some(cell), &token, &code_theme, 0.0);
                    let (sign, color) = match cell.kind {
                        Kind::Add => ("+", theme::ok()),
                        Kind::Del => ("-", theme::danger()),
                        Kind::Same => (" ", theme::text_muted()),
                    };
                    ui.painter().text(
                        egui::pos2(code.left() + 6.0, code.center().y),
                        egui::Align2::LEFT_CENTER,
                        sign,
                        font.clone(),
                        color,
                    );
                }
            }
            if let Some(row_marks) = row_marks {
                paint_marks(ui, rect, row_marks);
            }
        }
    });
}

/// The side of a mark's square, and the gap between two.
fn mark_side(row_h: f32) -> f32 {
    (row_h - 4.0).max(8.0)
}

const MARK_GAP: f32 = 2.0;

/// The width of the gutter that holds up to `most` marks on one row; none without marks.
fn mark_gutter(row_h: f32, most: usize) -> f32 {
    if most == 0 {
        return 0.0;
    }
    most as f32 * (mark_side(row_h) + MARK_GAP) + 4.0
}

/// Where the `count` marks of `row` go: squares in a run from the row's left edge.
fn mark_rects(row: egui::Rect, count: usize) -> Vec<egui::Rect> {
    let side = mark_side(row.height());
    (0..count)
        .map(|i| {
            egui::Rect::from_min_size(
                egui::pos2(
                    row.left() + 2.0 + i as f32 * (side + MARK_GAP),
                    row.center().y - side / 2.0,
                ),
                egui::vec2(side, side),
            )
        })
        .collect()
}

/// The numbers of a row's marks in small squares in the gutter at its left.
fn paint_marks(ui: &egui::Ui, row: egui::Rect, marks: &[LineMark]) {
    let side = mark_side(row.height());
    for (m, r) in marks.iter().zip(mark_rects(row, marks.len())) {
        ui.painter().rect_filled(r, 0.0, m.color);
        ui.painter().text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            m.number.to_string(),
            egui::FontId::proportional((side - 3.0).max(7.0)),
            theme::bg_terminal(),
        );
    }
}

/// The horizontal bar: a square track with a thumb to drag, and a click on the track puts the
/// thumb under the pointer. Returns the new offset.
fn h_scroll_bar(
    ui: &mut egui::Ui,
    id: egui::Id,
    track: egui::Rect,
    mut offset: f32,
    max_scroll: f32,
    visible: f32,
) -> f32 {
    let resp = ui.interact(track, id.with("bar"), egui::Sense::click_and_drag());
    let thumb_w = (track.width() * visible).clamp(MIN_THUMB.min(track.width()), track.width());
    let travel = (track.width() - thumb_w).max(1.0);
    if let Some(pos) = resp.interact_pointer_pos() {
        let thumb_left = track.left() + offset / max_scroll * travel;
        let on_thumb = pos.x >= thumb_left && pos.x <= thumb_left + thumb_w;
        if resp.dragged() && on_thumb {
            offset += resp.drag_delta().x * max_scroll / travel;
        } else if resp.is_pointer_button_down_on() && !on_thumb {
            offset = (pos.x - track.left() - thumb_w / 2.0) / travel * max_scroll;
        }
        offset = offset.clamp(0.0, max_scroll);
    }
    let thumb_left = track.left() + offset / max_scroll * travel;
    let thumb = egui::Rect::from_min_size(
        egui::pos2(thumb_left, track.top()),
        egui::vec2(thumb_w, track.height()),
    );
    let active = resp.hovered() || resp.dragged();
    let zero = egui::CornerRadius::ZERO;
    let painter = ui.painter();
    painter.rect_filled(track, zero, theme::bg_sidebar());
    painter.rect_stroke(
        track,
        zero,
        egui::Stroke::new(1.0, theme::border()),
        egui::StrokeKind::Inside,
    );
    let color = if active {
        theme::text()
    } else {
        theme::text_muted()
    };
    painter.rect_filled(thumb.shrink2(egui::vec2(0.0, 2.0)), zero, color);
    offset
}

fn paint_cell(
    ui: &egui::Ui,
    rect: egui::Rect,
    cell: Option<&Cell>,
    language: &str,
    code_theme: &CodeTheme,
    h_scroll: f32,
) {
    let Some(cell) = cell else {
        ui.painter().rect_filled(rect, 0.0, theme::bg_app());
        return;
    };
    let bg = match cell.kind {
        Kind::Same => Color32::TRANSPARENT,
        Kind::Del => theme::diff_del_bg(),
        Kind::Add => theme::diff_add_bg(),
    };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, bg);
    let font = TextStyle::Monospace.resolve(ui.style());
    // The numbers stay where they are; only the code beside them moves.
    painter.text(
        egui::pos2(rect.left() + GUTTER - 6.0, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        cell.line_no.to_string(),
        font.clone(),
        theme::text_muted(),
    );
    let job = cell_job(ui.ctx(), ui.style(), cell, bg, language, code_theme, &font);
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let code_rect =
        egui::Rect::from_min_max(egui::pos2(rect.left() + GUTTER, rect.top()), rect.max);
    let pos = egui::pos2(
        code_rect.left() - h_scroll,
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter_at(code_rect).galley(pos, galley, theme::text());
}

/// The layout of one cell: syntax-highlighted for ordinary lines, plain for very long ones so
/// syntect never stalls the frame, with inline word highlights kept in both cases.
fn cell_job(
    ctx: &egui::Context,
    style: &egui::Style,
    cell: &Cell,
    bg: Color32,
    language: &str,
    code_theme: &CodeTheme,
    font: &egui::FontId,
) -> LayoutJob {
    let mut job = if cell.text.len() <= MAX_HIGHLIGHT_BYTES {
        let mut job = highlight_with(ctx, style, code_theme, &cell.text, language, &SYNTAX);
        if cell.kind != Kind::Same {
            legible_on_diff(&mut job, bg, cell.kind);
        }
        job
    } else {
        LayoutJob::single_section(
            cell.text.clone(),
            egui::TextFormat::simple(font.clone(), theme::text()),
        )
    };
    if !cell.highlights.is_empty() && cell.kind != Kind::Same {
        let emphasis = match cell.kind {
            Kind::Add => blend_over(theme::diff_add_bg(), theme::ok(), 0.28),
            Kind::Del => blend_over(theme::diff_del_bg(), theme::danger(), 0.30),
            Kind::Same => Color32::TRANSPARENT,
        };
        job = apply_highlights(job, &cell.highlights, emphasis, theme::text_muted());
    }
    job
}

/// Syntax colors are picked for a neutral background: on a red or green diff row a red or green
/// token (e.g. markdown list markers) vanishes into the fill. Such tokens, and any too faint for
/// the row, fall back to the plain text color.
fn legible_on_diff(job: &mut LayoutJob, bg: Color32, kind: Kind) {
    let plain = theme::text();
    let (clash_hue, emphasis) = match kind {
        Kind::Add => (120.0, blend_over(bg, theme::ok(), 0.28)),
        _ => (0.0, blend_over(bg, theme::danger(), 0.30)),
    };
    for sec in &mut job.sections {
        let c = sec.format.color;
        if clashes_with_row(c, clash_hue) || contrast(c, bg) < 4.5 || contrast(c, emphasis) < 3.0 {
            sec.format.color = plain;
        }
    }
}

/// True when `c` is a saturated color within 50 degrees of `hue` (the row's fill hue).
fn clashes_with_row(c: Color32, hue: f32) -> bool {
    let (r, g, b) = (
        f32::from(c.r()) / 255.0,
        f32::from(c.g()) / 255.0,
        f32::from(c.b()) / 255.0,
    );
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    if max <= 0.0 || delta / max < 0.3 {
        return false;
    }
    let h = if max == r {
        60.0 * (((g - b) / delta).rem_euclid(6.0))
    } else if max == g {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    let d = (h - hue).abs();
    d.min(360.0 - d) <= 50.0
}

/// WCAG contrast ratio between two opaque colors.
fn contrast(a: Color32, b: Color32) -> f32 {
    let lum = |c: Color32| {
        let lin = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
    };
    let (la, lb) = (lum(a), lum(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

fn blend_over(base: Color32, tint: Color32, alpha: f32) -> Color32 {
    let mix = |b: u8, t: u8| ((b as f32) * (1.0 - alpha) + (t as f32) * alpha).round() as u8;
    Color32::from_rgb(
        mix(base.r(), tint.r()),
        mix(base.g(), tint.g()),
        mix(base.b(), tint.b()),
    )
}

fn is_invisible(c: char) -> bool {
    matches!(
        c,
        ' ' | '\t' | '\r' | '\u{00A0}' | '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}'
    )
}

fn push_invisible_marker(out: &mut String, c: char) {
    match c {
        ' ' => out.push('\u{00B7}'),        // middle dot
        '\t' => out.push('\u{2192}'),       // right arrow
        '\r' => out.push('\u{21B5}'),       // return symbol
        '\u{00A0}' => out.push('\u{237D}'), // NBSP
        '\u{200B}' => out.push_str("[ZWSP]"),
        '\u{200C}' => out.push_str("[ZWNJ]"),
        '\u{200D}' => out.push_str("[ZWJ]"),
        '\u{2060}' => out.push_str("[WJ]"),
        '\u{FEFF}' => out.push_str("[BOM]"),
        other => out.push(other),
    }
}

/// Applies inline highlight backgrounds to `job` and renders invisible characters (` `, `\t`, `\r`)
/// inside highlighted spans as visible glyphs (`·`, `→`, `↵`) so whitespace-only edits stand out.
fn apply_highlights(
    job: LayoutJob,
    highlights: &[Range<usize>],
    emphasis_bg: Color32,
    ws_fg: Color32,
) -> LayoutJob {
    let mut out = LayoutJob {
        wrap: job.wrap,
        first_row_min_height: job.first_row_min_height,
        break_on_newline: job.break_on_newline,
        halign: job.halign,
        justify: job.justify,
        round_output_to_gui: job.round_output_to_gui,
        ..Default::default()
    };
    let mut hi_idx = 0usize;
    for sec in job.sections {
        let mut cursor: usize = sec.byte_range.start.into();
        let sec_end: usize = sec.byte_range.end.into();
        while cursor < sec_end {
            while hi_idx < highlights.len() && highlights[hi_idx].end <= cursor {
                hi_idx += 1;
            }
            let (next_end, highlighted) = if let Some(h) = highlights.get(hi_idx) {
                if h.start <= cursor {
                    (sec_end.min(h.end), true)
                } else {
                    (sec_end.min(h.start), false)
                }
            } else {
                (sec_end, false)
            };
            let slice = &job.text[cursor..next_end];
            if !highlighted {
                out.append(slice, 0.0, sec.format.clone());
            } else {
                let mut pos = 0usize;
                while pos < slice.len() {
                    let Some(first) = slice[pos..].chars().next() else {
                        break;
                    };
                    let inv = is_invisible(first);
                    let run_end = slice[pos..]
                        .char_indices()
                        .find(|&(_, c)| is_invisible(c) != inv)
                        .map_or(slice.len(), |(i, _)| pos + i);
                    let run = &slice[pos..run_end];
                    let mut fmt = sec.format.clone();
                    fmt.background = emphasis_bg;
                    if inv {
                        fmt.color = ws_fg;
                        let mut rendered = String::new();
                        for c in run.chars() {
                            push_invisible_marker(&mut rendered, c);
                        }
                        out.append(&rendered, 0.0, fmt);
                    } else {
                        out.append(run, 0.0, fmt);
                    }
                    pos = run_end;
                }
            }
            cursor = next_end;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::TextFormat;

    fn cell(text: &str, kind: Kind, highlights: Vec<Range<usize>>) -> Cell {
        Cell {
            line_no: 1,
            text: text.to_string(),
            kind,
            highlights,
        }
    }

    fn test_job(
        text: &str,
        kind: Kind,
        highlights: Vec<Range<usize>>,
        bg: Color32,
    ) -> (LayoutJob, egui::FontId) {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut job = None;
        let mut font = None;
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let style = ui.style();
            let code_theme = CodeTheme::from_style(style);
            let monospace = TextStyle::Monospace.resolve(style);
            job = Some(cell_job(
                ui.ctx(),
                style,
                &cell(text, kind, highlights.clone()),
                bg,
                "md",
                &code_theme,
                &monospace,
            ));
            font = Some(monospace);
        });
        out.drop_without_applying_deltas();
        (job.expect("job"), font.expect("font"))
    }

    fn markdown_job(text: &str) -> (LayoutJob, egui::FontId) {
        test_job(text, Kind::Same, Vec::new(), Color32::TRANSPARENT)
    }

    #[test]
    fn a_256_byte_markdown_line_is_syntax_highlighted() {
        let base = "## Heading with **bold** and `code` [link](https://example.com) ";
        let text = format!("{base}{}", "a".repeat(256 - base.len()));
        assert_eq!(text.len(), MAX_HIGHLIGHT_BYTES);
        let (job, _) = markdown_job(&text);
        assert_eq!(job.text, text);
        assert!(
            job.sections.len() > 1,
            "syntect splits the line into colored sections: {:?}",
            job.sections
        );
        let colors: std::collections::HashSet<_> =
            job.sections.iter().map(|s| s.format.color).collect();
        assert!(colors.len() > 1, "tokens get syntax colors: {colors:?}");
    }

    #[test]
    fn a_257_byte_markdown_line_stays_plain_without_syntect() {
        let base = "## Heading with **bold** and `code` [link](https://example.com) ";
        let text = format!("{base}{}", "a".repeat(257 - base.len()));
        assert_eq!(text.len(), MAX_HIGHLIGHT_BYTES + 1);
        let (job, font) = markdown_job(&text);
        assert_eq!(job.text, text);
        assert_eq!(job.sections.len(), 1, "no syntax sections past the cap");
        assert_eq!(job.sections[0].format.color, theme::text());
        assert_eq!(job.sections[0].format.font_id, font);
    }

    #[test]
    fn a_long_changed_line_keeps_exact_inline_highlights_after_multibyte_text() {
        let changed = "CHANGED_WORD";
        let prefix = format!("{}é {}", "a".repeat(150), "b".repeat(80));
        let text = format!("{prefix}{changed} tail {}", "c".repeat(100));
        assert!(text.len() > MAX_HIGHLIGHT_BYTES);
        let start = text.find(changed).expect("changed word");
        let range = start..start + changed.len();
        let bg = theme::diff_add_bg();
        let (job, _) = test_job(&text, Kind::Add, vec![range.clone()], bg);
        assert_eq!(job.text, text);
        let emphasis = blend_over(bg, theme::ok(), 0.28);
        let highlighted: Vec<_> = job
            .sections
            .iter()
            .filter(|s| s.format.background == emphasis)
            .collect();
        assert_eq!(
            highlighted.len(),
            1,
            "one emphasized span: {:?}",
            job.sections
        );
        let selected = highlighted[0].byte_range.start.0..highlighted[0].byte_range.end.0;
        assert_eq!(selected, range);
        assert_eq!(&job.text[selected], changed);
        assert!(
            start > "é".len(),
            "the highlight lies past the multibyte character"
        );
    }

    #[test]
    fn the_marks_gutter_never_meets_the_code() {
        let row_h = 18.0;
        assert_eq!(mark_gutter(row_h, 0), 0.0);
        for most in 1..=4 {
            let row = egui::Rect::from_min_size(egui::pos2(10.0, 0.0), egui::vec2(400.0, row_h));
            let code = egui::Rect::from_min_max(
                egui::pos2(row.left() + mark_gutter(row_h, most), row.top()),
                row.max,
            );
            for count in 1..=most {
                let rects = mark_rects(row, count);
                assert_eq!(rects.len(), count);
                assert!(rects
                    .iter()
                    .all(|r| !r.intersects(code) && row.contains_rect(*r)));
                assert!(rects.windows(2).all(|w| !w[0].intersects(w[1])));
            }
        }
    }

    #[test]
    fn marks_land_on_the_new_side_row_of_their_line() {
        let data = DiffData::from_texts(
            std::path::Path::new("a.rs"),
            "one\ntwo\nthree\n",
            "one\nTWO\nthree\nfour\n",
        );
        let lines = unified_lines(&data);
        let c = Color32::RED;
        let marks = [
            LineMark {
                line: 2,
                number: 1,
                color: c,
            },
            LineMark {
                line: 2,
                number: 2,
                color: c,
            },
            LineMark {
                line: 4,
                number: 3,
                color: c,
            },
            LineMark {
                line: 99,
                number: 4,
                color: c,
            },
        ];
        let by_row = marks_by_row(&lines, &marks);
        let row_of_text = |text: &str| {
            lines.iter().position(
                |l| matches!(l, Unified::Code(cell) if cell.text == text && cell.kind == Kind::Add),
            )
        };
        let two = row_of_text("TWO").expect("TWO row");
        assert_eq!(
            by_row[&two].iter().map(|m| m.number).collect::<Vec<_>>(),
            [1, 2]
        );
        let four = row_of_text("four").expect("four row");
        assert_eq!(by_row[&four][0].number, 3);
        assert_eq!(by_row.len(), 2, "a line the diff does not show has no row");
        assert_eq!(row_of(&lines, 99), None);
    }

    #[test]
    fn red_and_green_tokens_fall_back_on_diff_rows() {
        let mut job = LayoutJob::default();
        let fmt = |color| egui::TextFormat {
            color,
            ..Default::default()
        };
        job.append("-", 0.0, fmt(Color32::from_rgb(229, 86, 107)));
        job.append("x", 0.0, fmt(Color32::from_rgb(120, 200, 120)));
        job.append("y", 0.0, fmt(Color32::from_rgb(120, 170, 255)));
        legible_on_diff(&mut job, theme::diff_del_bg(), Kind::Del);
        assert_eq!(job.sections[0].format.color, theme::text());
        assert_eq!(
            job.sections[2].format.color,
            Color32::from_rgb(120, 170, 255)
        );
        legible_on_diff(&mut job, theme::diff_add_bg(), Kind::Add);
        assert_eq!(job.sections[1].format.color, theme::text());
    }

    #[test]
    fn apply_highlights_renders_invisible_chars_only_inside_changed_spans() {
        let mut job = LayoutJob::default();
        job.append("  foo  \t\r", 0.0, TextFormat::default());
        let bg = Color32::from_rgb(40, 90, 60);
        let ws = Color32::from_rgb(150, 150, 150);
        // Highlight only the trailing "  \t\r" (bytes 5..9), leaving leading "  " untouched.
        let out = apply_highlights(job, std::slice::from_ref(&(5..9)), bg, ws);
        assert_eq!(out.text, "  foo\u{00B7}\u{00B7}\u{2192}\u{21B5}");
        assert_eq!(out.sections.len(), 2);
        assert_eq!(out.sections[0].format.background, Color32::TRANSPARENT);
        assert_eq!(out.sections[1].format.background, bg);
        assert_eq!(out.sections[1].format.color, ws);

        // Zero-width BOM and NBSP also render visibly when highlighted.
        let mut bom_job = LayoutJob::default();
        bom_job.append("\u{FEFF}foo\u{00A0}", 0.0, TextFormat::default());
        let bom_out = apply_highlights(bom_job, &[0..3, 6..8], bg, ws);
        assert_eq!(bom_out.text, "[BOM]foo\u{237D}");
    }

    /// One frame of `body` in a 1000 px wide panel; the painted texts with their clip rects.
    fn frame(
        ctx: &egui::Context,
        data: &DiffData,
        events: Vec<egui::Event>,
    ) -> Vec<(String, egui::Rect, egui::Rect)> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 400.0),
            )),
            events,
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| body(ui, data));
        });
        fn walk(s: &egui::Shape, clip: egui::Rect, v: &mut Vec<(String, egui::Rect, egui::Rect)>) {
            match s {
                egui::Shape::Text(t) => v.push((
                    t.galley.text().to_string(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                    clip,
                )),
                egui::Shape::Vec(l) => l.iter().for_each(|s| walk(s, clip, v)),
                _ => {}
            }
        }
        let mut texts = Vec::new();
        out.shapes
            .iter()
            .for_each(|c| walk(&c.shape, c.clip_rect, &mut texts));
        out.drop_without_applying_deltas();
        texts
    }

    #[test]
    fn a_long_line_scrolls_sideways_while_the_line_numbers_stay_put() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let long = format!("START_TOKEN{}END_TOKEN", "x".repeat(200));
        let data = DiffData::from_texts(
            std::path::Path::new("/w/long.txt"),
            "short\n",
            &format!("{long}\n"),
        );
        let id = h_scroll_id(&data.path);
        let scroll = |ctx: &egui::Context| ctx.data(|d| d.get_temp::<f32>(id)).unwrap_or(0.0);
        let find = |texts: &[(String, egui::Rect, egui::Rect)], what: &str| {
            texts
                .iter()
                .find(|(t, _, _)| t.contains(what))
                .map(|(_, r, c)| (*r, *c))
        };
        frame(&ctx, &data, vec![]);
        let texts = frame(&ctx, &data, vec![]);
        assert_eq!(scroll(&ctx), 0.0);
        let (line, clip) = find(&texts, "START_TOKEN").expect("the long line is drawn");
        assert!(
            line.right() > clip.right() + 100.0,
            "the end of the line is cut off: {line:?} in {clip:?}"
        );
        let number = |texts: &[(String, egui::Rect, egui::Rect)]| {
            texts
                .iter()
                .filter(|(t, _, _)| t == "1")
                .map(|(_, r, _)| r.left())
                .collect::<Vec<_>>()
        };
        let numbers = number(&texts);
        assert_eq!(numbers.len(), 2, "one per column: {texts:?}");

        // A sideways swipe over the rows moves the code, not the numbers.
        let swipe = |dx: f32| {
            vec![
                egui::Event::PointerMoved(egui::pos2(300.0, 100.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    source: egui::MouseWheelSource::Wheel,
                    delta: egui::vec2(dx, 0.0),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        frame(&ctx, &data, swipe(-2000.0));
        let mut texts = Vec::new();
        for _ in 0..30 {
            texts = frame(&ctx, &data, vec![]);
        }
        assert!(scroll(&ctx) > 0.0, "the offset moved");
        let (line, clip) = find(&texts, "START_TOKEN").expect("still drawn");
        assert!(
            line.right() <= clip.right() + 0.5,
            "END_TOKEN is in view at the end of the scroll: {line:?} in {clip:?}"
        );
        assert!(
            line.left() < clip.left(),
            "the start scrolled out on the left"
        );
        assert_eq!(number(&texts), numbers, "line numbers stay in the gutter");
        // Never past the end: a second swipe leaves it where it is.
        let end = scroll(&ctx);
        frame(&ctx, &data, swipe(-2000.0));
        frame(&ctx, &data, vec![]);
        assert_eq!(scroll(&ctx), end);

        // And back with a swipe the other way, all the way to the start.
        frame(&ctx, &data, swipe(4000.0));
        for _ in 0..30 {
            frame(&ctx, &data, vec![]);
        }
        assert_eq!(scroll(&ctx), 0.0);
    }

    #[test]
    fn dragging_the_bar_scrolls_and_a_short_diff_has_none() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let long = format!("START_TOKEN{}END_TOKEN", "x".repeat(200));
        let data = DiffData::from_texts(
            std::path::Path::new("/w/bar.txt"),
            "short\n",
            &format!("{long}\n"),
        );
        let id = h_scroll_id(&data.path);
        let scroll = |ctx: &egui::Context| ctx.data(|d| d.get_temp::<f32>(id)).unwrap_or(0.0);
        frame(&ctx, &data, vec![]);
        frame(&ctx, &data, vec![]);
        // The bar sits at the bottom of the panel (screen 400 px high, 8 px margin, 12 px bar).
        let y = 400.0 - 8.0 - H_BAR / 2.0;
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        // Clicking the far end of the track puts the thumb there.
        let end = egui::pos2(985.0, y);
        frame(&ctx, &data, vec![egui::Event::PointerMoved(end)]);
        frame(&ctx, &data, vec![press(end, true)]);
        frame(&ctx, &data, vec![press(end, false)]);
        let at_end = scroll(&ctx);
        assert!(at_end > 0.0, "a click on the track scrolls: {at_end}");

        // Dragging the thumb back moves the offset down again.
        let thumb = egui::pos2(980.0, y);
        frame(&ctx, &data, vec![egui::Event::PointerMoved(thumb)]);
        frame(&ctx, &data, vec![press(thumb, true)]);
        let to = egui::pos2(500.0, y);
        frame(&ctx, &data, vec![egui::Event::PointerMoved(to)]);
        frame(&ctx, &data, vec![egui::Event::PointerMoved(to)]);
        frame(&ctx, &data, vec![press(to, false)]);
        assert!(
            scroll(&ctx) < at_end,
            "dragging the thumb left scrolls back"
        );

        // Short lines need no bar and no offset.
        let short = DiffData::from_texts(std::path::Path::new("/w/s.txt"), "a\n", "b\n");
        frame(&ctx, &short, vec![]);
        frame(&ctx, &short, vec![]);
        assert_eq!(
            ctx.data(|d| d.get_temp::<f32>(h_scroll_id(&short.path))),
            Some(0.0)
        );
    }
}
