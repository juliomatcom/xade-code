//! A theme painted from a `Palette`, never applied: a small swatch for a menu row and a larger
//! miniature of the app for a hover card. Plain rects only, so it is cheap to paint every frame
//! the menu is open and follows no global theme state.

use egui::{Color32, CornerRadius, Painter, Rect, Stroke, StrokeKind, TextureHandle, Vec2};

use crate::settings::background::{CANVAS_VEIL, READING_VEIL, SIDEBAR_VEIL};
use crate::settings::theme::Palette;

/// The size of a menu row's swatch.
pub const SWATCH_SIZE: Vec2 = Vec2::new(28.0, 16.0);
/// The size of the hover card's miniature.
pub const PREVIEW_SIZE: Vec2 = Vec2::new(240.0, 140.0);

/// How much of its own color a card keeps over a picture (as `theme::glass`).
const GLASS: f32 = 0.6;
/// The empty edge of the miniature and of the swatch, in points.
const PREVIEW_PAD: f32 = 6.0;
const SWATCH_PAD: f32 = 2.0;

/// The palette colors a swatch is made of: window, sidebar, text, accent, edge.
pub fn swatch_colors(p: &Palette) -> [Color32; 5] {
    [p.bg_window, p.bg_sidebar, p.text, p.accent, p.border_strong]
}

/// Where a swatch puts its shapes inside its rect.
struct SwatchLayout {
    sidebar: Rect,
    line: Rect,
    mark: Rect,
}

fn swatch_layout(rect: Rect) -> SwatchLayout {
    let inner = rect.shrink(1.0);
    let sidebar = Rect::from_min_max(
        inner.min,
        egui::pos2(inner.min.x + inner.width() * 0.3, inner.max.y),
    );
    let body = Rect::from_min_max(
        egui::pos2(sidebar.max.x + SWATCH_PAD, inner.min.y),
        inner.max,
    )
    .shrink2(egui::vec2(0.0, SWATCH_PAD));
    let line = Rect::from_min_size(
        body.min + egui::vec2(0.0, body.height() * 0.15),
        egui::vec2(body.width() * 0.8, 2.0),
    );
    let mark = Rect::from_min_size(
        egui::pos2(body.min.x, body.max.y - 4.0 - body.height() * 0.1),
        egui::vec2(body.width() * 0.45, 4.0),
    );
    SwatchLayout {
        sidebar,
        line,
        mark,
    }
}

/// Paints a little window in `p`'s colors into `rect`: its background, the sidebar, a line of
/// text and an accent mark.
pub fn paint_swatch(painter: &Painter, rect: Rect, p: &Palette) {
    let [window, sidebar, text, accent, edge] = swatch_colors(p);
    let layout = swatch_layout(rect);
    let square = CornerRadius::ZERO;
    painter.rect_filled(rect, square, window);
    painter.rect_filled(layout.sidebar, square, sidebar);
    painter.rect_filled(layout.line, square, text);
    painter.rect_filled(layout.mark, square, accent);
    painter.rect_stroke(rect, square, Stroke::new(1.0, edge), StrokeKind::Inside);
}

/// Where the miniature puts its shapes inside its rect.
struct PreviewLayout {
    sidebar: Rect,
    sidebar_lines: [Rect; 3],
    pane: Rect,
    bubble: Rect,
    bubble_line: Rect,
    lines: [Rect; 2],
    added: Rect,
    removed: Rect,
    button: Rect,
    button_label: Rect,
}

fn preview_layout(rect: Rect) -> PreviewLayout {
    let inner = rect.shrink(PREVIEW_PAD);
    let sidebar = Rect::from_min_size(inner.min, egui::vec2(inner.width() * 0.26, inner.height()));
    let sidebar_lines = [0, 1, 2].map(|i| {
        Rect::from_min_size(
            sidebar.min + egui::vec2(6.0, 8.0 + i as f32 * 12.0),
            egui::vec2(sidebar.width() * (if i == 0 { 0.7 } else { 0.5 }), 4.0),
        )
    });
    let pane = Rect::from_min_max(
        egui::pos2(sidebar.max.x + PREVIEW_PAD, inner.min.y),
        inner.max,
    );
    let body = pane.shrink(8.0);
    let bubble = Rect::from_min_size(
        egui::pos2(body.max.x - body.width() * 0.6, body.min.y),
        egui::vec2(body.width() * 0.6, 22.0),
    );
    let bubble_line = Rect::from_min_size(
        bubble.min + egui::vec2(6.0, 9.0),
        egui::vec2(bubble.width() - 12.0, 4.0),
    );
    let first = bubble.max.y + 8.0;
    let lines = [(0.85, 0.0), (0.55, 8.0)].map(|(share, dy)| {
        Rect::from_min_size(
            egui::pos2(body.min.x, first + dy),
            egui::vec2(body.width() * share, 4.0),
        )
    });
    let diff_top = first + 8.0 + 4.0 + 8.0;
    let added = Rect::from_min_size(
        egui::pos2(body.min.x, diff_top),
        egui::vec2(body.width(), 11.0),
    );
    let removed = added.translate(egui::vec2(0.0, 12.0));
    let button = Rect::from_min_size(
        egui::pos2(body.min.x, removed.max.y + 8.0),
        egui::vec2(48.0, 16.0),
    );
    let button_label = Rect::from_center_size(button.center(), egui::vec2(24.0, 3.0));
    PreviewLayout {
        sidebar,
        sidebar_lines,
        pane,
        bubble,
        bubble_line,
        lines,
        added,
        removed,
        button,
        button_label,
    }
}

/// The part of a picture of `texture` size that `rect` shows when the picture covers it, centered
/// and cropped to its shape, as texture coordinates.
fn cover_uv(rect: Vec2, texture: Vec2) -> Rect {
    let scale = (rect.x / texture.x).max(rect.y / texture.y);
    let shown = rect / (texture * scale);
    Rect::from_center_size(egui::pos2(0.5, 0.5), shown)
}

/// Paints a miniature of the app in `p`'s colors into `rect`: sidebar, a chat bubble, text, the
/// diff colors and an accent button; over `picture` when the theme has one, as the app paints it.
pub fn paint_preview(painter: &Painter, rect: Rect, p: &Palette, picture: Option<&TextureHandle>) {
    let layout = preview_layout(rect);
    let square = CornerRadius::ZERO;
    let fill = |rect: Rect, color: Color32| painter.rect_filled(rect, square, color);
    // Cards and panels let the picture through, as `theme::glass` does in a window.
    let card = |color: Color32| {
        if picture.is_some() {
            color.gamma_multiply(GLASS)
        } else {
            color
        }
    };
    match picture {
        Some(texture) => {
            painter.image(
                texture.id(),
                rect,
                cover_uv(rect.size(), texture.resolution_vec2()),
                Color32::WHITE,
            );
            fill(rect, p.bg_app.gamma_multiply(CANVAS_VEIL));
            fill(layout.sidebar, p.bg_sidebar.gamma_multiply(SIDEBAR_VEIL));
            fill(layout.pane, p.bg_window.gamma_multiply(READING_VEIL));
        }
        None => {
            fill(rect, p.bg_app);
            fill(layout.sidebar, p.bg_sidebar);
            fill(layout.pane, p.bg_window);
        }
    }
    painter.rect_stroke(
        layout.pane,
        square,
        Stroke::new(1.0, p.border),
        StrokeKind::Inside,
    );

    for (i, line) in layout.sidebar_lines.into_iter().enumerate() {
        if i == 0 {
            fill(line.expand2(egui::vec2(4.0, 3.0)), p.bg_row_selected);
        }
        fill(line, if i == 0 { p.text } else { p.text_muted });
    }

    if p.message_containers {
        fill(layout.bubble, card(p.bg_raised));
    }
    fill(layout.bubble_line, p.text_user);
    fill(layout.lines[0], p.text);
    fill(layout.lines[1], p.text_muted);

    for (row, background, mark) in [
        (layout.added, p.diff_add_bg, p.ok),
        (layout.removed, p.diff_del_bg, p.danger),
    ] {
        fill(row, background);
        fill(
            Rect::from_min_size(row.min, egui::vec2(2.0, row.height())),
            mark,
        );
        fill(
            Rect::from_min_size(
                row.min + egui::vec2(8.0, 4.0),
                egui::vec2(row.width() * 0.5, 3.0),
            ),
            p.text_muted,
        );
    }

    fill(layout.button, p.accent_fill);
    fill(layout.button_label, p.on_accent);
    painter.rect_stroke(
        rect,
        square,
        Stroke::new(1.0, p.border_strong),
        StrokeKind::Inside,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::theme::Mode;

    #[test]
    fn swatch_colors_come_from_the_palette() {
        let mut p = Palette::preset(Mode::Dark);
        p.bg_window = Color32::from_rgb(1, 2, 3);
        p.accent = Color32::from_rgb(4, 5, 6);
        let colors = swatch_colors(&p);
        assert_eq!(colors[0], Color32::from_rgb(1, 2, 3));
        assert_eq!(colors[3], Color32::from_rgb(4, 5, 6));
        assert_eq!(colors[1], p.bg_sidebar);
        assert_eq!(colors[2], p.text);
    }

    #[test]
    fn dark_and_light_swatches_differ_everywhere() {
        let dark = swatch_colors(&Palette::preset(Mode::Dark));
        let light = swatch_colors(&Palette::preset(Mode::Light));
        for (d, l) in dark.iter().zip(&light) {
            assert_ne!(d, l);
        }
    }

    #[test]
    fn every_shape_stays_inside_its_rect() {
        let swatch = Rect::from_min_size(egui::pos2(10.0, 20.0), SWATCH_SIZE);
        let layout = swatch_layout(swatch);
        for part in [layout.sidebar, layout.line, layout.mark] {
            assert!(swatch.contains_rect(part), "{part:?} leaves {swatch:?}");
        }
        let preview = Rect::from_min_size(egui::pos2(10.0, 20.0), PREVIEW_SIZE);
        let layout = preview_layout(preview);
        let mut parts = vec![
            layout.sidebar,
            layout.pane,
            layout.bubble,
            layout.bubble_line,
            layout.added,
            layout.removed,
            layout.button,
            layout.button_label,
        ];
        parts.extend(layout.sidebar_lines);
        parts.extend(layout.lines);
        for part in parts {
            assert!(preview.contains_rect(part), "{part:?} leaves {preview:?}");
        }
        assert!(layout.pane.contains_rect(layout.button));
        assert!(layout.sidebar.contains_rect(layout.sidebar_lines[2]));
    }

    #[test]
    fn a_picture_covers_the_rect_without_stretching() {
        // A wide rect over a square picture shows a band of it.
        let uv = cover_uv(egui::vec2(200.0, 100.0), egui::vec2(100.0, 100.0));
        assert!((uv.width() - 1.0).abs() < 1e-6);
        assert!((uv.height() - 0.5).abs() < 1e-6);
        assert_eq!(uv.center(), egui::pos2(0.5, 0.5));
    }
}
