//! The idle Remote Relay modal's picture of how pairing works: a computer, a phone, the direct
//! link between them, and the four steps.

use egui::{pos2, vec2, Align2, CornerRadius, FontId, Rect, Stroke, StrokeKind, Ui};

use crate::settings::theme;

const HEIGHT: f32 = 116.0;
const DASH: usize = 3;

fn point(a: egui::Pos2, c: egui::Pos2, b: egui::Pos2, t: f32) -> egui::Pos2 {
    let u = 1.0 - t;
    pos2(
        u * u * a.x + 2.0 * u * t * c.x + t * t * b.x,
        u * u * a.y + 2.0 * u * t * c.y + t * t * b.y,
    )
}

/// A laptop and a phone joined by a dashed link that flows from one to the other.
pub fn paint_link(ui: &mut Ui) {
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), egui::Sense::hover());
    let p = ui.painter_at(rect);
    let line = Stroke::new(1.5, theme::border_strong());
    let ink = Stroke::new(1.5, theme::accent());
    let w = rect.width();

    // Laptop: screen with a QR-like pattern, and a base.
    let screen = Rect::from_min_size(
        rect.min + vec2(w * 0.07, 12.0),
        vec2(w * 0.40, HEIGHT - 38.0),
    );
    p.rect_filled(screen, CornerRadius::ZERO, theme::bg_panel());
    p.rect_stroke(screen, CornerRadius::ZERO, line, StrokeKind::Inside);
    let base_y = screen.bottom() + 6.0;
    p.line_segment(
        [
            pos2(screen.left() - 10.0, base_y),
            pos2(screen.right() + 10.0, base_y),
        ],
        line,
    );
    let cell = 7.0;
    let origin = screen.center() - vec2(cell * 2.5, cell * 2.5);
    for (i, on) in [
        1, 1, 1, 0, 1, //
        1, 0, 1, 1, 0, //
        1, 1, 1, 0, 1, //
        0, 0, 0, 1, 1, //
        1, 0, 1, 1, 0u8,
    ]
    .iter()
    .enumerate()
    {
        if *on == 1 {
            let at = origin + vec2((i % 5) as f32 * cell, (i / 5) as f32 * cell);
            p.rect_filled(
                Rect::from_min_size(at, vec2(cell - 1.0, cell - 1.0)),
                CornerRadius::ZERO,
                theme::text_muted(),
            );
        }
    }

    // Phone: outline, session rows, and a status dot on the first.
    let phone = Rect::from_min_size(
        pos2(rect.right() - w * 0.07 - 46.0, rect.top() + 6.0),
        vec2(46.0, HEIGHT - 14.0),
    );
    p.rect_filled(phone, CornerRadius::ZERO, theme::bg_panel());
    p.rect_stroke(phone, CornerRadius::ZERO, line, StrokeKind::Inside);
    for i in 0..3 {
        let y = phone.top() + 20.0 + i as f32 * 20.0;
        let dot = if i == 0 {
            theme::indicator_ok()
        } else {
            theme::indicator_track()
        };
        p.circle_filled(pos2(phone.left() + 11.0, y), 2.5, dot);
        p.line_segment(
            [pos2(phone.left() + 19.0, y), pos2(phone.right() - 8.0, y)],
            Stroke::new(2.0, theme::border_strong()),
        );
    }

    // The link: a dashed arc, drifting from the computer to the phone.
    let from = pos2(screen.right() + 12.0, screen.center().y);
    let to = pos2(phone.left() - 6.0, phone.center().y);
    let via = pos2((from.x + to.x) / 2.0, from.y.min(to.y) - 34.0);
    let phase = (ui.input(|i| i.time) * 6.0) as usize % (DASH * 2);
    let steps = 36;
    for i in 0..steps {
        if ((i + 2 * DASH - phase) / DASH).is_multiple_of(2) {
            let (t0, t1) = (i as f32 / steps as f32, (i + 1) as f32 / steps as f32);
            p.line_segment([point(from, via, to, t0), point(from, via, to, t1)], ink);
        }
    }
    p.text(
        pos2(via.x, (from.y + to.y) / 4.0 + via.y / 2.0 + 14.0),
        Align2::CENTER_CENTER,
        "P2P",
        FontId::monospace(10.0),
        theme::text_muted(),
    );
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(90));
}

/// Numbered steps, each a square outlined number and its line.
pub fn steps(ui: &mut Ui, lines: [&str; 4]) {
    for (i, line) in lines.iter().enumerate() {
        ui.horizontal_top(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(20.0, 20.0), egui::Sense::hover());
            ui.painter().rect_stroke(
                rect,
                CornerRadius::ZERO,
                Stroke::new(1.0, theme::accent()),
                StrokeKind::Inside,
            );
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                (i + 1).to_string(),
                FontId::monospace(12.0),
                theme::accent(),
            );
            ui.add(egui::Label::new(*line).wrap());
        });
        ui.add_space(4.0);
    }
}
