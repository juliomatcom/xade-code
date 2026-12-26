//! The crystal vessel under a result card's check row: a straight faceted tube of glass that fills
//! with green blood when the check passed and red when it failed, and stays empty otherwise. It
//! fills as the card opens and then costs no frames, until the pointer over the rows moves it.

use std::cell::Cell;
use std::time::Duration;

use eframe::egui::{self, epaint, pos2, Color32, Rect, Shape};
use xade_proof::CheckStatus;

use crate::settings::theme;

const FRAME: Duration = Duration::from_millis(16);
/// The height a vessel takes under its row, the gap around it included.
const SPACE: f32 = 14.0;
const HALF: f32 = 5.0;
/// The length of each pointed end.
const TIP: f32 = 7.0;
/// Seconds before the first vessel starts to fill, between one and the next, and to fill one.
const DELAY: f64 = 0.12;
const STAGGER: f64 = 0.09;
const FILL: f64 = 0.85;

thread_local! {
    /// Per thread, which is the UI's: row height estimates have no context to read it from.
    static ENABLED: Cell<bool> = const { Cell::new(true) };
}

/// Sets whether check rows have their vessels (`checks_vessels`, on by default).
pub(crate) fn set_enabled(enabled: bool) {
    ENABLED.set(enabled);
}

pub(crate) fn enabled() -> bool {
    ENABLED.get()
}

/// The height the vessel under each row takes; none while they are off.
pub(crate) fn space() -> f32 {
    if enabled() {
        SPACE
    } else {
        0.0
    }
}

/// What the vessels of one card share in a frame.
#[derive(Clone, Copy)]
pub(crate) struct Motion {
    /// Seconds since the card opened.
    open_for: f64,
    /// How much the pointer moves the liquid, 0 to 1.
    lively: f32,
}

fn opened_id(card: egui::Id) -> egui::Id {
    card.with("vessels_opened")
}

/// Forgets that `card` was open, so its vessels fill again the next time.
pub(crate) fn close(ctx: &egui::Context, card: egui::Id) {
    ctx.data_mut(|d| d.remove_temp::<f64>(opened_id(card)));
}

/// The motion of the `count` vessels of `card`, drawn over `rows`; asks for frames while there
/// is some.
pub(crate) fn motion(ui: &egui::Ui, card: egui::Id, rows: Rect, count: usize) -> Motion {
    let now = ui.input(|i| i.time);
    let opened = ui.data_mut(|d| *d.get_temp_mut_or(opened_id(card), now));
    let open_for = now - opened;
    let hovered = ui.rect_contains_pointer(rows);
    let lively = ui
        .ctx()
        .animate_bool_with_time(card.with("vessels"), hovered, 0.25);
    if lively > 0.0 || open_for < DELAY + FILL + STAGGER * count as f64 {
        ui.ctx().request_repaint_after(FRAME);
    }
    Motion { open_for, lively }
}

/// How full the `index`th vessel is, 0 to 1: it rushes in and settles.
fn level(open_for: f64, index: usize) -> f32 {
    let t = ((open_for - DELAY - STAGGER * index as f64) / FILL).clamp(0.0, 1.0) as f32;
    1.0 - (1.0 - t).powi(3)
}

/// The faces of the crystal from its top edge to its bottom one, as `(height, shade)`: the height
/// from -1 to 1, the shade toward white above 0 and toward black below. Two stops at one height
/// make the crisp edge between two faces.
const FACES: [(f32, f32); 10] = [
    (-1.0, 0.55),
    (-0.72, 0.15),
    (-0.72, 0.75),
    (-0.42, 0.55),
    (-0.42, 0.05),
    (0.3, -0.12),
    (0.3, -0.45),
    (0.72, -0.62),
    (0.72, 0.1),
    (1.0, -0.3),
];

fn shaded(color: Color32, shade: f32) -> Color32 {
    if shade > 0.0 {
        color.lerp_to_gamma(Color32::WHITE, shade)
    } else {
        color.lerp_to_gamma(Color32::BLACK, -shade)
    }
}

/// The glass as one mesh: a pointed end, the straight body, a pointed end.
fn glass(rect: Rect, color: Color32) -> epaint::Mesh {
    let mut mesh = epaint::Mesh::default();
    let middle = rect.center().y;
    // `(x, how tall, how much lighter)`: the left end catches the light, the right one turns away.
    let columns = [
        (rect.left(), 0.08, 0.5),
        (rect.left() + TIP, 1.0, 0.18),
        (rect.left() + TIP, 1.0, 0.0),
        (rect.right() - TIP, 1.0, 0.0),
        (rect.right() - TIP, 1.0, -0.2),
        (rect.right(), 0.08, -0.45),
    ];
    let rows = FACES.len() as u32 + 2;
    for (x, height, light) in columns {
        let half = HALF * height;
        // A transparent stop outside each edge smooths it.
        mesh.colored_vertex(pos2(x, middle - half - 0.6), Color32::TRANSPARENT);
        for (at, shade) in FACES {
            let face = shaded(shaded(color, shade), light);
            // Empty glass lets the card show through.
            let face = face.gamma_multiply(0.3);
            mesh.colored_vertex(pos2(x, middle + at * half), face);
        }
        mesh.colored_vertex(pos2(x, middle + half + 0.6), Color32::TRANSPARENT);
    }
    for column in 0..columns.len() as u32 - 1 {
        for row in 0..rows - 1 {
            let (a, b) = (column * rows + row, (column + 1) * rows + row);
            mesh.add_triangle(a, a + 1, b);
            mesh.add_triangle(a + 1, b + 1, b);
        }
    }
    mesh
}

/// The liquid's height at `x`: thinner inside the pointed ends.
fn inner(rect: Rect, x: f32) -> f32 {
    let into_tip = ((x - rect.left()).min(rect.right() - x) / TIP).clamp(0.08, 1.0);
    HALF * 0.82 * into_tip
}

/// The liquid from the left end up to `front`.
fn liquid(rect: Rect, color: Color32, front: f32) -> epaint::Mesh {
    let mut mesh = epaint::Mesh::default();
    let mut columns = vec![rect.left()];
    for x in [rect.left() + TIP, rect.right() - TIP] {
        if x < front {
            columns.push(x);
        }
    }
    columns.push(front);
    // Thick and glossy: a wet line on top, dark along the bottom.
    let stops = [
        (-1.0, shaded(color, 0.3)),
        (-0.6, shaded(color, 0.45)),
        (-0.3, color),
        (0.35, shaded(color, -0.28)),
        (1.0, shaded(color, -0.55)),
    ];
    let rows = stops.len() as u32;
    for &x in &columns {
        for (at, shade) in stops {
            mesh.colored_vertex(pos2(x, rect.center().y + at * inner(rect, x)), shade);
        }
    }
    for column in 0..columns.len() as u32 - 1 {
        for row in 0..rows - 1 {
            let (a, b) = (column * rows + row, (column + 1) * rows + row);
            mesh.add_triangle(a, a + 1, b);
            mesh.add_triangle(a + 1, b + 1, b);
        }
    }
    mesh
}

/// The rounded, glowing head of liquid still on its way, with drops thrown ahead of it.
fn head(painter: &egui::Painter, rect: Rect, color: Color32, front: f32, time: f32, rush: f32) {
    let at = pos2(front, rect.center().y);
    let half = inner(rect, front);
    for (radius, alpha) in [(2.6, 0.12), (1.7, 0.2)] {
        painter.circle_filled(at, half * radius, color.gamma_multiply(alpha * rush));
    }
    painter.add(Shape::ellipse_filled(
        at,
        egui::vec2(half * 1.3, half),
        color,
    ));
    painter.circle_filled(at, half * 0.45, shaded(color, 0.7).gamma_multiply(rush));
    for i in 0..3 {
        let n = i as f32;
        let ahead = (time * 2.3 + n * 0.37).fract();
        let x = (front + 3.0 + ahead * 14.0).min(rect.right() - TIP);
        let y = at.y + (n * 2.1 + time * 9.0).sin() * half * 0.6;
        let drop = color.gamma_multiply((1.0 - ahead) * rush);
        painter.circle_filled(pos2(x, y), 1.3 - n * 0.25, drop);
    }
}

/// A glint and bubbles running along the liquid.
fn flow(painter: &egui::Painter, rect: Rect, color: Color32, time: f32, lively: f32, seed: f32) {
    let body = rect.shrink2(egui::vec2(TIP, 0.0));
    let light = shaded(color, 0.8).gamma_multiply(lively);
    let painter = painter.with_clip_rect(body.intersect(painter.clip_rect()));
    let centre = body.left() + (time * 0.45 + seed * 0.17).fract() * (body.width() + 120.0) - 60.0;
    let mut glint = epaint::Mesh::default();
    for (dx, alpha) in [(-60.0, 0.0), (0.0, 0.55), (14.0, 0.0)] {
        let c = light.gamma_multiply(alpha);
        glint.colored_vertex(pos2(centre + dx, body.center().y - HALF * 0.72), c);
        glint.colored_vertex(pos2(centre + dx, body.center().y + HALF * 0.72), c);
    }
    for i in [0, 2] {
        glint.add_triangle(i, i + 1, i + 2);
        glint.add_triangle(i + 1, i + 3, i + 2);
    }
    painter.add(Shape::mesh(glint));
    let count = (body.width() / 60.0) as usize;
    for i in 0..count {
        let n = i as f32 + seed * 7.3;
        let x = body.left() + (time * 0.06 + n * 0.618).fract() * body.width();
        let y = body.center().y + (n * 2.4 + time * 2.0).sin() * HALF * 0.45;
        painter.circle_filled(pos2(x, y), 0.6 + (n * 1.3).sin().abs() * 0.6, light);
    }
}

/// Draws the vessel of the `index`th check in `slot`.
pub(crate) fn paint(ui: &egui::Ui, slot: Rect, status: CheckStatus, motion: Motion, index: usize) {
    let color = match status {
        CheckStatus::Passed => Some(theme::indicator_ok()),
        // Blood is deeper than the warning red of the text.
        CheckStatus::Failed => Some(shaded(theme::indicator_danger(), -0.25)),
        _ => None,
    };
    let rect = Rect::from_center_size(slot.center(), egui::vec2(slot.width(), 2.0 * HALF));
    let painter = ui.painter();
    painter.add(Shape::mesh(glass(rect, theme::indicator_idle())));
    let Some(color) = color else {
        return;
    };
    let level = level(motion.open_for, index);
    if level <= 0.0 {
        return;
    }
    let time = (ui.input(|i| i.time) % 1000.0) as f32;
    let front = rect.left() + rect.width() * level;
    painter.add(Shape::mesh(liquid(rect, color, front)));
    if level < 1.0 {
        // The head fades out as the liquid settles.
        let rush = ((1.0 - level) * 4.0).min(1.0);
        head(
            painter,
            rect,
            color,
            front.min(rect.right() - TIP),
            time,
            rush,
        );
    } else if motion.lively > 0.0 {
        flow(painter, rect, color, time, motion.lively, index as f32);
    }
    // The glass shines over what it holds.
    painter.hline(
        rect.shrink(TIP).x_range(),
        rect.top() + HALF * 0.38,
        egui::Stroke::new(0.7, Color32::WHITE.gamma_multiply(0.35)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vessel_stays_inside_its_slot() {
        let slot = Rect::from_min_size(pos2(10.0, 10.0), egui::vec2(300.0, SPACE));
        let rect = Rect::from_center_size(slot.center(), egui::vec2(300.0, 2.0 * HALF));
        for mesh in [
            glass(rect, Color32::GRAY),
            liquid(rect, Color32::GREEN, rect.left() + 3.0),
            liquid(rect, Color32::GREEN, rect.right()),
        ] {
            assert!(mesh.is_valid());
            assert!(mesh.vertices.iter().all(|v| slot.contains(v.pos)));
        }
    }

    #[test]
    fn vessels_take_no_room_while_off() {
        assert_eq!(space(), SPACE);
        set_enabled(false);
        assert_eq!(space(), 0.0);
        set_enabled(true);
    }

    #[test]
    fn a_vessel_fills_from_empty_one_after_another() {
        assert_eq!(level(0.0, 0), 0.0);
        assert!(level(0.5, 0) > level(0.5, 1));
        assert_eq!(level(5.0, 3), 1.0);
    }

    #[test]
    fn filled_vessels_ask_for_no_frames_and_refill_after_closing() {
        let ctx = egui::Context::default();
        let card = egui::Id::unique("vessel_card");
        let run = |time: f64| {
            let mut open_for = 0.0;
            let input = egui::RawInput {
                time: Some(time),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let rows = Rect::from_min_size(pos2(10.0, 10.0), egui::vec2(300.0, 34.0));
                let motion = motion(ui, card, rows, 1);
                open_for = motion.open_for;
                paint(ui, rows, CheckStatus::Passed, motion, 0);
            });
            output.textures_delta.clear();
            let delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            (open_for, delay)
        };
        for time in [1.0, 4.0, 5.0] {
            run(time);
        }
        let (open_for, delay) = run(6.0);
        assert_eq!((open_for, delay), (5.0, Duration::MAX));
        close(&ctx, card);
        assert_eq!(run(7.0).0, 0.0);
    }
}
