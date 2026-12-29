//! Shared styled controls: message box frame, buttons, toggle and badges.

use egui::class::HasClasses as _;
use egui::RichText;

use crate::settings::theme;

/// Room between a message box's border and what it holds, at the sides and at the top and
/// bottom. The row under the box and the skeleton over it follow these.
pub const MESSAGE_BOX_PAD_X: i8 = 16;
pub const MESSAGE_BOX_PAD_Y: i8 = 12;

/// The frame of a chat's message box, the same in single and multi-session windows: a faint
/// border at rest and a stronger neutral one while its input has focus (no accent: the caret
/// already shows focus). The width is the same either way, so focusing never moves the text.
pub fn message_box(focused: bool) -> egui::Frame {
    let border = if focused {
        theme::border_strong()
    } else {
        theme::border()
    };
    egui::Frame::new()
        .fill(theme::glass(theme::bg_raised()))
        .stroke(egui::Stroke::new(1.0, border))
        .corner_radius(theme::MESSAGE_BOX_RADIUS)
        .inner_margin(egui::Margin::symmetric(
            MESSAGE_BOX_PAD_X,
            MESSAGE_BOX_PAD_Y,
        ))
}

/// How far the halo behind a message box reaches sideways, as a share of the box's width.
const HALO_WIDTH: f32 = 0.75;
/// How far it reaches up and down, in points, and how much of the accent color its middle has:
/// before the first message, and once the chat has started.
const HALO_FRESH: (f32, f32) = (240.0, 0.3);
const HALO_STARTED: (f32, f32) = (130.0, 0.12);
/// Seconds the halo takes to go from one to the other.
const HALO_FADE: f32 = 0.6;

/// Draws a composer with the theme's wide, soft accent halo behind its message box, whose rect
/// `add` returns. The halo spreads over `area`, the chat, under the box and under whatever is
/// drawn later, so call it before the messages. It draws back once `chat` is no longer `fresh`,
/// without any message yet.
pub fn with_message_box_halo(
    ui: &mut egui::Ui,
    area: egui::Rect,
    chat: uuid::Uuid,
    fresh: bool,
    add: impl FnOnce(&mut egui::Ui) -> Option<egui::Rect>,
) {
    let slot = ui.painter().add(egui::Shape::Noop);
    let input = add(ui);
    if let Some(input) = input.filter(|_| theme::message_box_glow()) {
        let id = egui::Id::unique(("message_box_halo", chat));
        let presence = ui.ctx().animate_bool_with_time(id, fresh, HALO_FADE);
        // A painter of its own: the composer's panel would cut the halo off at its top edge.
        let painter = ui.ctx().layer_painter(ui.layer_id());
        painter
            .with_clip_rect(area)
            .set(slot, halo(input, presence));
    }
}

/// An ellipse of accent light around `input`, fading to nothing at its edge; `presence` goes
/// from 0, a started chat, to 1, a fresh one.
fn halo(input: egui::Rect, presence: f32) -> egui::Shape {
    const RINGS: u32 = 16;
    const SIDES: u32 = 72;
    let center = input.center();
    let height = egui::lerp(HALO_STARTED.0..=HALO_FRESH.0, presence);
    let strength = egui::lerp(HALO_STARTED.1..=HALO_FRESH.1, presence);
    let radius = egui::vec2(input.width() * HALO_WIDTH, height);
    let accent = theme::accent();
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(center, accent.gamma_multiply(strength));
    for ring in 1..=RINGS {
        let out = ring as f32 / RINGS as f32;
        // Flat at the middle and at the edge, so neither shows as a line.
        let color = accent.gamma_multiply(strength * (1.0 - out * out).powi(2));
        for side in 0..SIDES {
            let angle = side as f32 / SIDES as f32 * std::f32::consts::TAU;
            let at = egui::vec2(angle.cos() * radius.x, angle.sin() * radius.y) * out;
            mesh.colored_vertex(center + at, color);
        }
    }
    // The first ring is a fan around the middle; each later one a band over the ring inside it.
    for side in 0..SIDES {
        let next = (side + 1) % SIDES;
        mesh.add_triangle(0, 1 + side, 1 + next);
        for ring in 1..RINGS {
            let (inner, outer) = (1 + (ring - 1) * SIDES, 1 + ring * SIDES);
            mesh.add_triangle(inner + side, outer + side, outer + next);
            mesh.add_triangle(inner + side, outer + next, inner + next);
        }
    }
    egui::Shape::mesh(mesh)
}

/// A cheap deterministic mix of three integers into `0.0..1.0`.
fn hash01(a: u32, b: u32, c: u32) -> f32 {
    let mut h = a
        .wrapping_mul(0x9E37_79B1)
        .wrapping_add(b.wrapping_mul(0x85EB_CA6B))
        .wrapping_add(c.wrapping_mul(0xC2B2_AE35));
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    (h & 0xFFFF) as f32 / 65536.0
}

/// Bars drawn as a mosaic of small square pixels, with a smooth wave of accent-colored, sparkling
/// pixels sweeping left to right across `[sweep_min_x, sweep_min_x + sweep_width]`, in step on every
/// bar. Keeps repainting for the sweep.
pub fn paint_shimmer_bars(ui: &egui::Ui, bars: &[egui::Rect], sweep_min_x: f32, sweep_width: f32) {
    if bars.is_empty() {
        return;
    }
    const CELL: f32 = 4.5;
    const GAP: f32 = 0.5;
    const STEP: f32 = CELL + GAP;
    let painter = ui.painter();
    let time = ui.input(|i| i.time) as f32;
    // The wave crosses the sweep every ~0.75 s; the sparkle changes ten times a second.
    let phase = (time * 1.35).fract();
    let band = (sweep_width * 0.28).clamp(48.0, 140.0);
    let wave_x = (sweep_min_x - band) + phase * (sweep_width + 2.0 * band);
    let tick = (time * 10.0).floor() as u32;
    for (bar_idx, bar) in bars.iter().enumerate() {
        let cols = ((bar.width() + GAP) / STEP).floor().max(1.0) as usize;
        let rows = ((bar.height() + GAP) / STEP).floor().max(1.0) as usize;
        let y0 = bar.min.y + ((bar.height() - (rows as f32 * STEP - GAP)) / 2.0).max(0.0);
        // A faint strip under the pixels softly bridges the seams between them.
        painter.rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(bar.min.x, y0),
                egui::vec2(cols as f32 * STEP - GAP, rows as f32 * STEP - GAP),
            ),
            egui::CornerRadius::ZERO,
            theme::text_muted().gamma_multiply(0.06),
        );
        for row in 0..rows {
            for col in 0..cols {
                let x = bar.min.x + col as f32 * STEP;
                let y = y0 + row as f32 * STEP;
                let (b, c, r) = (bar_idx as u32, col as u32, row as u32);
                let base = hash01(b, c, r);
                let sparkle = hash01(b ^ tick.rotate_left(16), c, r ^ tick);
                let dist = ((x + CELL / 2.0 - wave_x) / band).abs();
                let wave = if dist < 1.0 {
                    0.5 + 0.5 * (dist * std::f32::consts::PI).cos()
                } else {
                    0.0
                };
                // The ends of a bar fade a little.
                let edge = ((col + 1).min(cols - col) as f32 / 2.0).min(1.0);
                let edge_fade = 0.55 + 0.45 * edge;
                let resting = theme::text_muted().gamma_multiply((0.06 + base * 0.14) * edge_fade);
                let glow = theme::accent()
                    .gamma_multiply((0.18 + 0.22 * wave + 0.10 * sparkle) * wave * edge_fade);
                painter.rect_filled(
                    egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(CELL, CELL)),
                    egui::CornerRadius::ZERO,
                    resting.lerp_to_gamma(glow, wave),
                );
            }
        }
    }
    ui.ctx().request_repaint();
}

/// The start of `text` a skeleton can show: at most `SKELETON_LINES` lines and
/// `SKELETON_BYTES` bytes, so a huge prompt is not laid out again every frame.
fn visible_prefix(text: &str) -> &str {
    const SKELETON_LINES: usize = 20;
    const SKELETON_BYTES: usize = 2000;
    let mut end = text.len().min(SKELETON_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let text = &text[..end];
    text.match_indices('\n')
        .nth(SKELETON_LINES - 1)
        .map_or(text, |(i, _)| &text[..i])
}

/// A shimmering placeholder for `text` inside `area`: one bar per line, as long as the line;
/// two stand-in bars when `text` is blank. Blank lines leave a gap and lines past the bottom
/// of `area` are dropped.
pub fn paint_text_skeleton(ui: &egui::Ui, area: egui::Rect, text: &str) {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let mut bars = Vec::new();
    let bar = |y: f32, width: f32, height: f32| {
        egui::Rect::from_min_size(egui::pos2(area.min.x, y), egui::vec2(width, height))
    };
    if text.trim().is_empty() {
        let row_h = ui.text_style_height(&egui::TextStyle::Body);
        let bar_h = (row_h * 0.62).clamp(8.0, 14.0);
        for (i, share) in [0.55, 0.35].into_iter().enumerate() {
            let y = area.min.y + i as f32 * row_h + (row_h - bar_h) / 2.0;
            bars.push(bar(y, area.width() * share, bar_h));
        }
    } else {
        let job = egui::text::LayoutJob::simple(
            visible_prefix(text).to_owned(),
            font,
            egui::Color32::TRANSPARENT,
            area.width(),
        );
        let galley = ui.fonts_mut(|f| f.layout_job(job));
        for placed in &galley.rows {
            let row = placed.rect();
            if area.min.y + row.max.y > area.max.y {
                break;
            }
            if row.width() < 2.0 {
                continue;
            }
            let bar_h = (row.height() * 0.62).clamp(8.0, 14.0);
            let y = area.min.y + row.min.y + (row.height() - bar_h) / 2.0;
            bars.push(bar(y, row.width().clamp(24.0, area.width()), bar_h));
        }
    }
    paint_shimmer_bars(ui, &bars, area.min.x, area.width());
}

/// Covers a message box while a pasted image is being saved: a veil over the box and a
/// pixelated shimmering skeleton of `text`, clear of the send button.
pub fn paint_message_box_skeleton(ui: &egui::Ui, rect: egui::Rect, text: &str) {
    ui.painter().rect_filled(
        rect,
        theme::MESSAGE_BOX_RADIUS,
        theme::bg_raised().gamma_multiply(0.92),
    );
    // Where the box's text sits: inside its padding.
    let pad = egui::vec2(f32::from(MESSAGE_BOX_PAD_X), f32::from(MESSAGE_BOX_PAD_Y));
    let area = egui::Rect::from_min_max(
        rect.min + pad,
        egui::pos2(
            rect.min.x + pad.x + (rect.width() - 72.0).max(0.0),
            rect.max.y - pad.y,
        ),
    );
    paint_text_skeleton(ui, area, text);
}

/// A button for the main action: filled, with `on_accent` text.
pub fn primary_button<'a>(text: impl Into<RichText>) -> egui::Button<'a> {
    egui::Button::new(text.into().color(theme::on_accent()))
        .fill(theme::accent_fill())
        .with_class(theme::TINTED_CLASS)
}

/// Paints `glyph` at `size` points centered in `rect` by its drawn ink, not its advance box
/// (arrows, carets and crosses sit off-center in their font box), on a whole physical pixel.
pub fn paint_centered_glyph(
    ui: &egui::Ui,
    rect: egui::Rect,
    glyph: &str,
    size: f32,
    color: egui::Color32,
) {
    use egui::emath::GuiRounding as _;
    let galley =
        ui.painter()
            .layout_no_wrap(glyph.to_owned(), egui::FontId::proportional(size), color);
    let ink = galley.mesh_bounds;
    let pos = (rect.center() - ink.center().to_vec2()).round_to_pixels(ui.pixels_per_point());
    ui.painter().galley(pos, galley, color);
}

/// How far the black outline of [`paint_shield`](crate::chat::checks::paint_shield) reaches, as
/// thick as a CLI mark's.
pub const GLYPH_OUTLINE: f32 = 0.9;

/// A ghost window-control button: no fill at rest, a hover fill under the pointer, the accent
/// outline for keyboard focus. Glyphs are centered by their ink.
pub fn window_button(ui: &mut egui::Ui, glyph: &str, tip: &str, shortcut: &str) -> egui::Response {
    window_button_active(ui, glyph, tip, shortcut, false)
}

/// A `window_button` that keeps the active fill while its mode is on (`active`).
pub fn window_button_active(
    ui: &mut egui::Ui,
    glyph: &str,
    tip: &str,
    shortcut: &str,
    active: bool,
) -> egui::Response {
    const SIDE: f32 = 22.0;
    let (rect, resp) = ui.allocate_exact_size(egui::Vec2::splat(SIDE), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let radius = egui::CornerRadius::same(theme::BUTTON_RADIUS);
        let down = resp.is_pointer_button_down_on();
        let fill = if down || active {
            theme::active_fill()
        } else if resp.hovered() {
            theme::bg_hover()
        } else {
            egui::Color32::TRANSPARENT
        };
        let painter = ui.painter();
        painter.rect_filled(rect, radius, fill);
        if resp.has_focus() {
            painter.rect_stroke(
                rect,
                radius,
                egui::Stroke::new(1.0, theme::accent()),
                egui::StrokeKind::Inside,
            );
        }
        let fg = if resp.hovered() || down || active || resp.has_focus() {
            theme::text()
        } else {
            theme::text_muted()
        };
        paint_centered_glyph(
            ui,
            rect,
            glyph,
            crate::settings::config::DEFAULT_FONT_SIZE,
            fg,
        );
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    resp.on_hover_text(hover_text(tip, shortcut))
}

/// The tooltip of a window button: `tip`, then its `shortcut` when it has one.
fn hover_text(tip: &str, shortcut: &str) -> String {
    if shortcut.is_empty() {
        tip.to_owned()
    } else {
        format!("{tip} ({shortcut})")
    }
}

/// A secondary action button: a jade tint and outline with `ok` text.
pub fn secondary_button<'a>(text: impl Into<RichText>) -> egui::Button<'a> {
    egui::Button::new(text.into().color(theme::ok())).with_class(theme::SECONDARY_CLASS)
}

/// The size of a ghost icon button holding `glyph`: its advance plus the theme's button padding,
/// and one control tall.
pub fn icon_button_size(ui: &egui::Ui, glyph: &str) -> egui::Vec2 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let advance = ui
        .painter()
        .layout_no_wrap(glyph.to_owned(), font, theme::ok())
        .size()
        .x;
    egui::vec2(
        advance + 2.0 * ui.spacing().button_padding.x,
        ui.spacing().interact_size.y,
    )
}

/// A small square ghost icon button for compact rows (the result card row).
pub const COMPACT_ICON: f32 = 26.0;

/// A compact square ghost icon button, sized `COMPACT_ICON` in both directions.
pub fn compact_icon_button<'a>(ui: &egui::Ui, _glyph: &str) -> egui::Button<'a> {
    icon_button(ui, _glyph).min_size(egui::Vec2::splat(COMPACT_ICON))
}

/// A ghost button for `glyph` alone, as wide as a text button holding it (the padding of the
/// theme around the glyph's advance) and one control tall. Its text is empty: draw the glyph on
/// the response with `paint_button_glyph`, centered by its ink (the glyphs sit off center in
/// their font boxes, so a text button leans to one side).
pub fn icon_button<'a>(ui: &egui::Ui, glyph: &str) -> egui::Button<'a> {
    egui::Button::new("")
        .min_size(icon_button_size(ui, glyph))
        .with_class(theme::GHOST_CLASS)
}

/// Draws `glyph` in a default button's text color, centered on `resp`.
pub fn paint_button_glyph(ui: &egui::Ui, resp: &egui::Response, glyph: &str) {
    let size = egui::TextStyle::Button.resolve(ui.style()).size;
    let color = ui.style().interact(resp).text_color();
    paint_centered_glyph(ui, resp.rect, glyph, size, color);
}

/// A compact row icon button at an exact rect: ghost hover fill, centered glyph, keyboard
/// activation with Enter/Space, accessible name and hover text `label`. Returns whether it was
/// activated this frame.
#[allow(clippy::too_many_arguments)]
pub fn card_icon_button(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    id: egui::Id,
    glyph: &str,
    label: &str,
    color: egui::Color32,
) -> bool {
    let response = ui.interact(rect, id, egui::Sense::click());
    let radius = egui::CornerRadius::same(theme::BUTTON_RADIUS);
    if response.is_pointer_button_down_on() {
        ui.painter().rect_filled(rect, radius, theme::active_fill());
    } else if response.hovered() {
        ui.painter()
            .rect_filled(rect, radius, theme::glass(theme::bg_hover()));
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius,
            egui::Stroke::new(1.0, theme::accent()),
            egui::StrokeKind::Inside,
        );
    }
    let size = egui::TextStyle::Button.resolve(ui.style()).size;
    paint_centered_glyph(ui, rect, glyph, size, color);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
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
        .on_hover_text(label);
    let _ = response;
    clicked
}

/// A ghost icon button with `label` as its hover text and accessible name.
pub fn labeled_icon_button(ui: &mut egui::Ui, glyph: &str, label: &str) -> egui::Response {
    labeled_icon_button_active(ui, glyph, label, false)
}

/// A ghost icon button that also shows the active fill when `active`.
pub fn labeled_icon_button_active(
    ui: &mut egui::Ui,
    glyph: &str,
    label: &str,
    active: bool,
) -> egui::Response {
    let resp = ui.add(icon_button(ui, glyph));
    if active {
        ui.painter().rect_filled(
            resp.rect,
            egui::CornerRadius::same(theme::BUTTON_RADIUS),
            theme::active_fill(),
        );
    }
    paint_button_glyph(ui, &resp, glyph);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    resp.on_hover_text(label)
}

/// A vertical `⋮` centered on `center`: the glyph of every "more" menu.
pub fn paint_menu_dots(painter: &egui::Painter, center: egui::Pos2) {
    for dy in [-4.5, 0.0, 4.5] {
        painter.circle_filled(center + egui::vec2(0.0, dy), 1.4, theme::text_muted());
    }
}

/// A composer's Stop button (`text` includes its glyph).
pub fn stop_button<'a>(text: impl Into<RichText>) -> egui::Button<'a> {
    egui::Button::new(text.into().color(theme::danger())).with_class(theme::STOP_CLASS)
}

/// A composer's Stop button for a running guest diff review (in `warn`).
pub fn warn_stop_button<'a>(text: impl Into<RichText>) -> egui::Button<'a> {
    egui::Button::new(text.into().color(theme::warn())).with_class(theme::WARN_STOP_CLASS)
}

/// An on/off button on a header. On, it takes the primary fill, so the state stands out.
pub fn toggle(ui: &mut egui::Ui, on: bool, label: &str) -> egui::Response {
    let button = if on {
        primary_button(label)
    } else {
        egui::Button::new(label)
    };
    ui.add(button)
}

/// A checkbox that matches the secondary buttons: an outlined, light box (never a solid accent
/// fill, which `theme.rs` gives every widget for scrollbars and sliders) with the check in `ok`.
pub fn checkbox(ui: &mut egui::Ui, on: &mut bool, label: &str) -> egui::Response {
    ui.scope(|ui| {
        let w = &mut ui.visuals_mut().widgets;
        w.inactive.bg_fill = theme::bg_panel();
        w.inactive.bg_stroke = egui::Stroke::new(1.0, theme::ok().gamma_multiply(0.45));
        w.inactive.fg_stroke.color = theme::ok();
        w.hovered.bg_fill = theme::bg_hover();
        w.hovered.bg_stroke = egui::Stroke::new(1.0, theme::accent());
        w.hovered.fg_stroke.color = theme::ok();
        w.active.bg_fill = theme::bg_selected();
        w.active.bg_stroke = egui::Stroke::new(1.0, theme::accent());
        w.active.fg_stroke.color = theme::ok();
        ui.checkbox(on, label)
    })
    .inner
}

/// A row of segments inside one pill: the selected segment is lifted on `bg_active`, the others
/// are ghost segments that fill with `bg_hover` under the pointer. Returns the clicked index.
pub fn segmented(ui: &mut egui::Ui, labels: &[&str], selected: usize) -> Option<usize> {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let segment_pad_x = 10.0;
    let gap = 2.0;
    let outer_pad = 3.0;
    let outer_height = ui.spacing().interact_size.y + 2.0 * ui.spacing().button_padding.y;
    let height = outer_height - 2.0 * outer_pad;
    let widths: Vec<f32> = labels
        .iter()
        .map(|label| {
            ui.painter()
                .layout_no_wrap((*label).to_owned(), font.clone(), theme::text_muted())
                .size()
                .x
                + 2.0 * segment_pad_x
        })
        .collect();
    let width =
        widths.iter().sum::<f32>() + gap * labels.len().saturating_sub(1) as f32 + 2.0 * outer_pad;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, outer_height), egui::Sense::hover());
    let painter = ui.painter().clone();
    painter.rect_filled(
        rect,
        egui::CornerRadius::same(theme::BUTTON_RADIUS),
        theme::button_fill(),
    );
    let segment_radius = egui::CornerRadius::same(theme::BUTTON_RADIUS);
    let base_id = ui.next_auto_id();
    let mut x = rect.left() + outer_pad;
    let mut clicked = None;
    for (i, label) in labels.iter().enumerate() {
        let segment = egui::Rect::from_min_size(
            egui::pos2(x, rect.top() + outer_pad),
            egui::vec2(widths[i], height),
        );
        x += widths[i] + gap;
        let id = base_id.with(i);
        let resp = ui.interact(segment, id, egui::Sense::click());
        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, true, i == selected, *label)
        });
        let is_selected = i == selected;
        let (selected_fill, outline) =
            theme::selected_button(theme::glass(theme::bg_hover()), theme::border_strong());
        let fill = if is_selected {
            selected_fill
        } else if resp.hovered() {
            theme::bg_hover()
        } else {
            egui::Color32::TRANSPARENT
        };
        if fill != egui::Color32::TRANSPARENT {
            painter.rect_filled(segment, segment_radius, fill);
        }
        if is_selected {
            painter.rect_stroke(segment, segment_radius, outline, egui::StrokeKind::Inside);
        }
        if resp.has_focus() {
            painter.rect_stroke(
                segment,
                segment_radius,
                egui::Stroke::new(1.0, theme::accent()),
                egui::StrokeKind::Inside,
            );
        }
        let color = if is_selected {
            theme::text()
        } else {
            theme::text_muted()
        };
        let galley = painter.layout_no_wrap((*label).to_owned(), font.clone(), color);
        let pos = segment.center() - galley.size() / 2.0;
        painter.galley(pos, galley, color);
        if resp.clicked() {
            clicked = Some(i);
        }
    }
    if ui.is_enabled() {
        painter.rect_stroke(
            rect,
            egui::CornerRadius::same(theme::BUTTON_RADIUS),
            egui::Stroke::new(1.0, theme::border()),
            egui::StrokeKind::Inside,
        );
    }
    clicked
}

/// Corner radius of every badge.
pub const BADGE_RADIUS: u8 = theme::CHIP_RADIUS;

/// The one look of every badge: a small tinted pill, with an `outline` or none. Its size is that of
/// a [`pill_button`].
fn pill(ui: &mut egui::Ui, text: RichText, color: egui::Color32, outline: bool) {
    let (fill, line) = if outline { (0.16, 0.45) } else { (0.14, 0.0) };
    egui::Frame::new()
        .fill(color.gamma_multiply(fill))
        .stroke(egui::Stroke::new(1.0, color.gamma_multiply(line)))
        .corner_radius(BADGE_RADIUS)
        .inner_margin(theme::PILL_PADDING)
        .show(ui, |ui| {
            ui.label(text.small().color(color));
        });
}

/// How wide a pill with `text` in it is.
pub fn pill_width(ui: &egui::Ui, text: &str) -> f32 {
    let font = egui::TextStyle::Small.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, theme::text_muted());
    galley.size().x + 2.0 * (theme::PILL_PADDING.x + 1.0)
}

/// How tall every pill is.
pub fn pill_height(ui: &egui::Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Small) + 2.0 * (theme::PILL_PADDING.y + 1.0)
}

/// A small tinted, borderless pill, like the session origin badge.
pub fn badge(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    pill(ui, RichText::new(text), color, false);
}

/// The same with an outline, for what stands out among badges.
pub fn outlined_badge(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    pill(ui, RichText::new(text), color, true);
}

/// The one small button that goes along with text: neutral, and as tall as a badge.
pub fn pill_button<'a>(text: impl Into<String>) -> egui::Button<'a> {
    // Its own color, or that of the text around it would win.
    egui::Button::new(RichText::new(text).color(theme::text_muted())).with_class(theme::PILL_CLASS)
}

/// A padded pill showing how a prompt reached a busy member.
pub fn delivery_badge(ui: &mut egui::Ui, delivery: xade_core::Delivery) {
    let tc = &crate::i18n::t().chat;
    let (label, color) = match delivery {
        xade_core::Delivery::Queued => (tc.bubble_queued, theme::text_muted()),
        xade_core::Delivery::Steered => (tc.bubble_steering, theme::warn()),
    };
    pill(ui, RichText::new(label).strong(), color, true);
}

/// About how wide a [`delivery_badge`] or a [`queued_steer_pill`] is.
pub fn delivery_badge_width(ui: &egui::Ui) -> f32 {
    let tc = &crate::i18n::t().chat;
    let labels = [tc.bubble_queued, tc.bubble_steering, tc.composer_steer];
    labels
        .map(|l| pill_width(ui, l))
        .into_iter()
        .fold(0.0, f32::max)
}

/// A padded pill for a waiting Team feed message: it reads "Queued" at rest like
/// [`delivery_badge`] and offers "Steer" in `warn` on hover, keeping its width so the bubble
/// header does not move. Returns whether it was clicked.
pub fn queued_steer_pill(ui: &mut egui::Ui) -> bool {
    let tc = &crate::i18n::t().chat;
    let font = egui::TextStyle::Small.resolve(ui.style());
    let rest_color = theme::text_muted();
    let hover_color = theme::warn();
    let rest_galley =
        ui.painter()
            .layout_no_wrap(tc.bubble_queued.to_owned(), font.clone(), rest_color);
    let hover_galley = ui
        .painter()
        .layout_no_wrap(tc.composer_steer.to_owned(), font, hover_color);
    let text_size = rest_galley.size().max(hover_galley.size());
    let margin = theme::PILL_PADDING;
    let border = 1.0;
    let size = text_size + 2.0 * (margin + egui::vec2(border, border));
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let (label, color, galley) = if response.hovered() {
        (tc.composer_steer, hover_color, hover_galley)
    } else {
        (tc.bubble_queued, rest_color, rest_galley)
    };
    ui.painter().rect(
        rect,
        egui::CornerRadius::same(theme::CHIP_RADIUS),
        color.gamma_multiply(0.16),
        egui::Stroke::new(border, color.gamma_multiply(0.45)),
        egui::StrokeKind::Inside,
    );
    let pos = rect.center() - galley.size() / 2.0;
    ui.painter().galley(pos, galley, color);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tc.composer_steer_tip)
        .clicked()
}

/// The neutral badge editor windows carry where sessions show their origin.
pub fn file_badge(ui: &mut egui::Ui) {
    badge(ui, crate::i18n::t().ui.badge_file, theme::text_muted());
}

/// A window header's badge: every kind shares one muted color, focused or not.
pub fn header_badge(ui: &mut egui::Ui, text: &str) {
    badge(ui, text, theme::text_muted());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_badge_and_pill_button_has_the_same_size() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut sizes = Vec::new();
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            sizes.clear();
            let color = theme::text_muted();
            let size = |ui: &mut egui::Ui, add: &dyn Fn(&mut egui::Ui)| {
                let drawn = ui.horizontal(|ui| {
                    ui.spacing_mut().interact_size.y = 0.0;
                    ui.scope(|ui| add(ui)).response.rect.size()
                });
                drawn.inner
            };
            sizes.push(size(ui, &|ui| badge(ui, "Queued", color)));
            sizes.push(size(ui, &|ui| outlined_badge(ui, "Queued", color)));
            sizes.push(size(ui, &|ui| {
                ui.add(pill_button("Queued"));
            }));
            sizes.push(egui::vec2(pill_width(ui, "Queued"), pill_height(ui)));
        });
        out.drop_without_applying_deltas();
        for size in &sizes {
            assert!((*size - sizes[0]).abs().max_elem() < 1.0, "{sizes:?}");
        }
    }

    #[test]
    fn the_message_box_border_shows_focus_without_changing_size() {
        let (rest, focused) = (message_box(false), message_box(true));
        assert_ne!(rest.stroke.color, focused.stroke.color);
        assert_eq!(rest.stroke.width, focused.stroke.width);
        assert_eq!(rest.total_margin(), focused.total_margin());
    }

    const CELL: f32 = 4.5;

    struct Frame {
        /// The mosaic's pixel cells with their colors, in paint order.
        cells: Vec<(egui::Rect, egui::Color32)>,
        /// Rect shapes of any size, the veil among them.
        rects: usize,
        repaint: bool,
    }

    impl Frame {
        /// Pixel columns and top and bottom of each line of pixels, top to bottom.
        fn lines(&self) -> Vec<(usize, f32, f32)> {
            let mut ys: Vec<f32> = self.cells.iter().map(|(r, _)| r.min.y).collect();
            ys.sort_by(f32::total_cmp);
            ys.dedup();
            let mut lines: Vec<Vec<f32>> = Vec::new();
            for y in ys {
                match lines.last_mut() {
                    // Pixel rows of one bar are one step apart.
                    Some(line) if y - line[line.len() - 1] < 7.5 => line.push(y),
                    _ => lines.push(vec![y]),
                }
            }
            lines
                .into_iter()
                .map(|line| {
                    let (top, bottom) = (line[0], line[line.len() - 1] + CELL);
                    let mut xs: Vec<f32> = self
                        .cells
                        .iter()
                        .filter(|(r, _)| r.min.y >= top && r.max.y <= bottom)
                        .map(|(r, _)| r.min.x)
                        .collect();
                    xs.sort_by(f32::total_cmp);
                    xs.dedup();
                    (xs.len(), top, bottom)
                })
                .collect()
        }
    }

    /// One frame at `time` with the skeleton over a 300x120 box (`None`: no skeleton).
    fn frame(ctx: &egui::Context, time: f64, text: Option<&str>) -> Frame {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 200.0),
            )),
            time: Some(time),
            ..Default::default()
        };
        let full = ctx.run_ui(raw, |ui| {
            if let Some(text) = text {
                let rect =
                    egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(300.0, 120.0));
                paint_message_box_skeleton(ui, rect, text);
            }
        });
        let repaint = full
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .is_some_and(|v| v.repaint_delay.is_zero());
        let mut cells = Vec::new();
        let mut rects = 0;
        for clipped in &full.shapes {
            if let egui::Shape::Rect(r) = &clipped.shape {
                rects += 1;
                if (r.rect.width() - CELL).abs() < 0.01 && (r.rect.height() - CELL).abs() < 0.01 {
                    cells.push((r.rect, r.fill));
                }
            }
        }
        full.drop_without_applying_deltas();
        Frame {
            cells,
            rects,
            repaint,
        }
    }

    fn settled() -> egui::Context {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        // The first passes may repaint for their own setup; let them settle.
        for _ in 0..3 {
            frame(&ctx, 0.0, None);
        }
        ctx
    }

    #[test]
    fn an_empty_box_shows_a_veil_and_two_rows_of_pixels_and_keeps_repainting() {
        let ctx = settled();
        let plain = frame(&ctx, 0.0, None);
        assert!(!plain.repaint && plain.cells.is_empty());
        let f = frame(&ctx, 0.0, Some(""));
        // The veil, a soft strip under each of the two bars, and the pixels.
        assert_eq!(f.rects, plain.rects + 1 + 2 + f.cells.len());
        let lines = f.lines();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].0 > lines[1].0, "the second stand-in is shorter");
        assert!(f.repaint);
    }

    #[test]
    fn each_text_line_gets_pixels_as_wide_as_the_line() {
        let ctx = settled();
        let f = frame(&ctx, 0.0, Some("a much longer first line of text\n\nshort"));
        let lines = f.lines();
        assert_eq!(lines.len(), 2, "the blank line draws nothing: {lines:?}");
        let ((long, _, long_bottom), (short, short_top, _)) = (lines[0], lines[1]);
        assert!(long > short * 2, "{long} vs {short} columns");
        assert!(
            short_top > long_bottom + 8.0,
            "the blank line keeps its space"
        );
        // Many lines stop at the bottom of the box.
        let many = "line\n".repeat(50);
        let f = frame(&ctx, 0.0, Some(&many));
        let lines = f.lines();
        assert!(lines.len() > 2 && lines.len() < 12, "{}", lines.len());
        assert!(f.cells.iter().all(|(r, _)| r.max.y <= 130.0));
    }

    #[test]
    fn a_huge_text_is_cut_to_what_the_box_can_show() {
        assert_eq!(visible_prefix("a\nb"), "a\nb");
        let lines = "x\n".repeat(100);
        assert_eq!(visible_prefix(&lines).lines().count(), 20);
        // Never inside a character.
        let wide = "é".repeat(5000);
        let cut = visible_prefix(&wide);
        assert!(cut.len() <= 2000 && cut.chars().all(|c| c == 'é'));
        let ctx = settled();
        let f = frame(&ctx, 0.0, Some(&"word ".repeat(10_000)));
        assert!(!f.cells.is_empty() && f.cells.iter().all(|(r, _)| r.max.y <= 130.0));
    }

    #[test]
    fn nothing_to_draw_asks_for_no_repaints() {
        let ctx = settled();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(100.0, 100.0),
            )),
            ..Default::default()
        };
        let full = ctx.run_ui(raw, |ui| paint_shimmer_bars(ui, &[], 0.0, 100.0));
        let repaint = full
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .is_some_and(|v| v.repaint_delay.is_zero());
        full.drop_without_applying_deltas();
        assert!(!repaint);
    }

    #[test]
    fn the_pixel_wave_moves_as_time_advances() {
        let ctx = settled();
        let colors = |time| {
            let f = frame(&ctx, time, Some("some text on a line"));
            f.cells.iter().map(|(_, c)| *c).collect::<Vec<_>>()
        };
        let (early, later) = (colors(0.1), colors(0.2));
        assert_eq!(early.len(), later.len());
        assert!(early != later, "the same pixels at both times");
    }

    #[test]
    fn a_window_button_tooltip_names_its_shortcut_when_it_has_one() {
        assert_eq!(hover_text("Close", "Ctrl+W"), "Close (Ctrl+W)");
        assert_eq!(hover_text("Collapse", ""), "Collapse");
    }

    #[test]
    fn window_buttons_are_square_with_the_glyph_ink_centered() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(200.0, 100.0),
            )),
            ..Default::default()
        };
        let mut rect = None;
        let mut out = ctx.run_ui(raw, |ui| {
            let resp = window_button(ui, crate::ui::icons::CLOSE, "Close", "");
            rect = Some(resp.rect);
        });
        let rect = rect.unwrap();
        assert_eq!(rect.size(), egui::Vec2::splat(22.0));
        let mut ink = None;
        fn walk(s: &egui::Shape, ink: &mut Option<egui::Rect>) {
            match s {
                egui::Shape::Text(t) => {
                    *ink = Some(t.galley.mesh_bounds.translate(t.pos.to_vec2()));
                }
                egui::Shape::Vec(l) => l.iter().for_each(|s| walk(s, ink)),
                _ => {}
            }
        }
        out.shapes.iter().for_each(|c| walk(&c.shape, &mut ink));
        out.textures_delta.clear();
        let off = ink.expect("glyph drawn").center() - rect.center();
        assert!(
            off.x.abs() <= 0.5 && off.y.abs() <= 0.5,
            "glyph off-center by {off:?}"
        );
    }

    #[test]
    fn a_labeled_icon_button_is_named_by_its_hover_text() {
        use egui_kittest::kittest::{NodeT as _, Queryable};
        let clicked = std::rc::Rc::new(std::cell::Cell::new(false));
        let record = std::rc::Rc::clone(&clicked);
        let mut harness = egui_kittest::Harness::builder()
            .with_context_setup(crate::settings::theme::apply)
            .build_ui(|ui| {
                if labeled_icon_button(ui, crate::ui::icons::CLOSE, "Close the panel").clicked() {
                    record.set(true);
                }
            });
        harness.step();
        let button = harness.get_by_label("Close the panel");
        assert_eq!(
            button.accesskit_node().role(),
            egui::accesskit::Role::Button
        );
        button.click();
        harness.step();
        assert!(clicked.get());
    }

    #[test]
    fn a_segmented_control_names_its_segments_and_returns_the_clicked_index() {
        use egui_kittest::kittest::Queryable;
        let labels = ["One", "Two", "Three"];
        let clicked = std::rc::Rc::new(std::cell::Cell::new(None));
        let record = std::rc::Rc::clone(&clicked);
        let mut harness = egui_kittest::Harness::builder()
            .with_context_setup(crate::settings::theme::apply)
            .build_ui(|ui| {
                if let Some(i) = segmented(ui, &labels, 1) {
                    record.set(Some(i));
                }
            });
        harness.step();
        for label in labels {
            assert!(harness.query_by_label(label).is_some(), "{label}");
        }
        harness.get_by_label("Three").click();
        harness.step();
        assert_eq!(clicked.get(), Some(2));
    }
}
