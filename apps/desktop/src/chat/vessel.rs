//! The crystal vessel under a result card's check row: a faceted tube of glass that fills ~90%
//! with green liquid when the check passed and red when it failed, and stays empty otherwise.
//! While the card is open and visible the liquid keeps flowing; empty or hidden vessels cost no
//! frames.

use std::cell::Cell;
use std::time::Duration;

use eframe::egui::{self, epaint, pos2, Color32, Rect, Shape};
use xade_proof::CheckStatus;

use crate::settings::theme;

/// While filling or hovered: a brisk frame rate.
const FRAME_FAST: Duration = Duration::from_millis(16);
/// Steady nonstop flow at rest.
const FRAME_REST: Duration = Duration::from_millis(33);
/// The height a vessel takes under its row, the gap around it included.
const SPACE: f32 = 14.0;
const HALF: f32 = 5.0;
/// The length of each pointed end.
const TIP: f32 = 7.0;
/// Spacing between the liquid mesh's columns.
const STEP: f32 = 6.0;
/// Fixed bubble spacing and travel speed (px, px/s), independent of the pipe's width.
const CENTER_SPACING: f32 = 60.0;
const CENTER_SPEED: f32 = 190.0;
const WALL_SPACING: f32 = 45.0;
const WALL_SPEED: f32 = 115.0;
/// Fixed spacing and period of the surface micro-splashes.
const SPLASH_SPACING: f32 = 64.0;
const SPLASH_PERIOD: f64 = 0.95;
/// Seconds before the first vessel starts to fill, between one and the next, and to fill one.
const DELAY: f64 = 0.12;
const STAGGER: f64 = 0.09;
const FILL: f64 = 0.85;
const TAU: f64 = std::f64::consts::TAU;
/// The three wave components sum to at most this much.
const WAVE_SUM: f32 = 2.35;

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
    /// How much the pointer is over the rows, 0 to 1.
    hover: f32,
    /// Whether the pointer is over the rows this frame.
    hovered: bool,
}

impl Motion {
    /// The current intensity factor: 0.6 at rest to 1.0 under the pointer.
    fn lively(self) -> f32 {
        0.6 + 0.4 * self.hover
    }
}

fn opened_id(card: egui::Id) -> egui::Id {
    card.with("vessels_opened")
}

/// Forgets that `card` was open, so its vessels fill again the next time.
pub(crate) fn close(ctx: &egui::Context, card: egui::Id) {
    ctx.data_mut(|d| d.remove_temp::<f64>(opened_id(card)));
}

/// The motion of `card`'s vessels, drawn over `rows`; painting asks for frames.
pub(crate) fn motion(ui: &egui::Ui, card: egui::Id, rows: Rect) -> Motion {
    let now = ui.input(|i| i.time);
    let opened = ui.data_mut(|d| *d.get_temp_mut_or(opened_id(card), now));
    let open_for = now - opened;
    let hovered = ui.rect_contains_pointer(rows);
    let hover = ui
        .ctx()
        .animate_bool_with_time(card.with("vessels"), hovered, 0.25);
    Motion {
        open_for,
        hover,
        hovered,
    }
}

/// How full the `index`th vessel is, 0 to 1: it rushes in and settles.
fn level(open_for: f64, index: usize) -> f32 {
    let t = ((open_for - DELAY - STAGGER * index as f64) / FILL).clamp(0.0, 1.0) as f32;
    1.0 - (1.0 - t).powi(3)
}

/// A repeating phase in 0..1 for `time` in seconds; raw time never wraps at 1000 s.
fn cycle(time: f64, period: f64) -> f32 {
    ((time / period).rem_euclid(1.0)) as f32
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

/// The liquid's half-height at `x`: thinner inside the pointed ends.
fn inner(rect: Rect, x: f32) -> f32 {
    let into_tip = ((x - rect.left()).min(rect.right() - x) / TIP).clamp(0.08, 1.0);
    HALF * 0.82 * into_tip
}

/// How much wave amplitude `x` allows: tapers to zero at the crystal tips.
fn tip_taper(rect: Rect, x: f32) -> f32 {
    ((x - rect.left()).min(rect.right() - x) / TIP).clamp(0.0, 1.0)
}

struct Wave {
    fwd1: f32,
    reb: f32,
    value: f32,
}

fn waves(x: f32, rect: Rect, now: f64, seed: f32) -> Wave {
    let dx = x - rect.left();
    let right_zone = (dx / rect.width().max(1.0) - 0.35).clamp(0.0, 0.65) / 0.65;
    let fwd1 = (dx * 0.052 - cycle(now, 0.75) * TAU as f32 + seed).sin();
    let fwd2 = 0.42 * (dx * 0.098 - cycle(now, 0.52) * TAU as f32 + seed * 1.7).sin();
    let reb = (0.38 + 0.55 * right_zone)
        * (dx * 0.074 + cycle(now, 0.92) * TAU as f32 - seed * 2.3).sin();
    Wave {
        fwd1,
        reb,
        // Normalize the sum to -1..1.
        value: (fwd1 + fwd2 + reb) / WAVE_SUM,
    }
}

/// The liquid surface (`y` relative to the rect's center), the inner half-height and the waves at
/// `x`. Waves stay inside the inner crystal height and strictly inside `slot`.
fn surface(
    rect: Rect,
    x: f32,
    now: f64,
    motion: Motion,
    seed: f32,
    flow_in: f32,
) -> (f32, f32, Wave) {
    let ih = inner(rect, x);
    let wave = waves(x, rect, now, seed);
    let amp = (0.18 + 0.07 * motion.hover) * ih * tip_taper(rect, x) * flow_in;
    let surf_base = -ih * 0.74;
    let surf = (surf_base + wave.value * amp).clamp(-ih, ih * 0.5);
    (surf, ih, wave)
}

/// The columns of the liquid mesh from the left end up to `front`, `STEP` apart plus the tip
/// columns and the head itself.
fn liquid_columns(rect: Rect, front: f32) -> Vec<f32> {
    let front = front.clamp(rect.left(), rect.right());
    let mut xs = vec![rect.left()];
    let mut x = rect.left() + STEP;
    while x < front - 0.01 {
        xs.push(x);
        x += STEP;
    }
    for tip in [rect.left() + TIP, rect.right() - TIP] {
        if tip > rect.left() + 0.01 && tip < front - 0.01 {
            xs.push(tip);
        }
    }
    if front > rect.left() + 0.01 {
        xs.push(front);
    }
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    xs.dedup_by(|a, b| (*a - *b).abs() < 0.05);
    xs
}

/// The liquid from the left end up to `front`, as one multi-column mesh with a waving surface.
fn liquid(
    rect: Rect,
    color: Color32,
    front: f32,
    now: f64,
    motion: Motion,
    seed: f32,
    flow_in: f32,
) -> epaint::Mesh {
    let mut mesh = epaint::Mesh::default();
    let xs = liquid_columns(rect, front);
    if xs.len() < 2 {
        return mesh;
    }
    // From the meniscus down to the bottom wall. The bounce stop sits near the bottom inner wall.
    const STOPS: [f32; 10] = [0.0, 0.07, 0.20, 0.38, 0.56, 0.74, 0.88, 0.92, 0.96, 1.0];
    let lively = motion.lively();
    for &x in &xs {
        let (surf, ih, wave) = surface(rect, x, now, motion, seed, flow_in);
        let top = rect.center().y + surf;
        let bottom = rect.center().y + ih;
        let crest = (0.5 - 0.5 * wave.value * WAVE_SUM).clamp(0.0, 1.0);
        for &t in &STOPS {
            let current = (t * 7.0 + wave.fwd1 * 1.1 + wave.reb * 0.8 + seed).sin();
            let core = (1.0 - ((t - 0.32) / 0.26).abs()).max(0.0);
            let mut shade = 0.30 - 0.95 * t
                + core * (0.16 + 0.10 * current * lively)
                + current * 0.06 * (0.35 + 0.65 * lively) * (1.0 - 0.5 * t);
            if t == 0.0 {
                // Crisp tinted meniscus, brighter on wave crests.
                shade = 0.52 + 0.22 * crest + 0.06 * current;
            }
            if (t - 0.92).abs() < 1e-4 {
                // Subtle tinted bottom bounce light.
                shade += 0.20 * (0.65 + 0.35 * lively);
            }
            let y = top + (bottom - top) * t;
            let face = shaded(color, shade.clamp(-0.86, 0.72));
            mesh.colored_vertex(pos2(x, y), face);
        }
    }
    let rows = STOPS.len() as u32;
    for column in 0..xs.len() as u32 - 1 {
        for row in 0..rows - 1 {
            let (a, b) = (column * rows + row, (column + 1) * rows + row);
            mesh.add_triangle(a, a + 1, b);
            mesh.add_triangle(a + 1, b + 1, b);
        }
    }
    mesh
}

/// The rounded, glowing head of liquid still on its way, with drops thrown ahead of it.
fn head(painter: &egui::Painter, rect: Rect, color: Color32, front: f32, now: f64, rush: f32) {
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
        let ahead = cycle(now + i as f64 * 0.13, 0.45);
        let x = (front + 3.0 + ahead * 14.0)
            .min(rect.right() - TIP)
            .max(rect.left() + 0.5);
        let y = (at.y + (n * 2.1 + (now * 9.0) as f32).sin() * half * 0.6)
            .clamp(rect.top() + 0.5, rect.bottom() - 0.5);
        let drop = color.gamma_multiply((1.0 - ahead) * rush);
        painter.circle_filled(pos2(x, y), 1.3 - n * 0.25, drop);
    }
}

/// A stable pseudo-random value in 0..1 for a bubble id, so size and height do not jitter.
fn noise(id: i64) -> f32 {
    let mut x = id as u64;
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51afd7ed558ccd);
    x ^= x >> 33;
    x = x.wrapping_mul(0xc4ceb9fe1a85ec53);
    x ^= x >> 33;
    (x & 0xffff) as f32 / 65_535.0
}

/// The straight body between the two crystal tips; `None` when the tips overlap (very narrow).
fn body(rect: Rect) -> Option<Rect> {
    let left = rect.left() + TIP;
    let right = rect.right() - TIP;
    (right > left + 1.0)
        .then(|| Rect::from_min_max(pos2(left, rect.top()), pos2(right, rect.bottom())))
}

/// The bubbles of one stream at `now`: `(stable id, x)` for each that lies inside `body`.
/// Positions use fixed spacing and speed; at a cycle wrap, bubble `k` hands its place to `k + 1`
/// with the same id.
fn bubbles(body: Rect, now: f64, spacing: f32, speed: f32) -> Vec<(i64, f32)> {
    let period = f64::from(spacing) / f64::from(speed);
    let phase = cycle(now, period);
    let wrap = (now / period).floor() as i64;
    let mut out = Vec::new();
    let mut k = -1i64;
    loop {
        let x = body.left() + (k as f32 + phase) * spacing;
        if x > body.right() {
            break;
        }
        if x >= body.left() {
            out.push((k - wrap, x));
        }
        k += 1;
    }
    out
}

/// Bubbles fade in/out over 20 px from the nearer end of the body.
fn edge_fade(body: Rect, x: f32) -> f32 {
    let edge = (x - body.left()).min(body.right() - x);
    (edge / 20.0).clamp(0.0, 1.0)
}

/// Two-speed pipe bubbles and micro-splashes, clipped to the crystal body.
fn flow(
    painter: &egui::Painter,
    rect: Rect,
    color: Color32,
    now: f64,
    motion: Motion,
    seed: f32,
    flow_in: f32,
) {
    if flow_in <= 0.0 {
        return;
    }
    let Some(body) = body(rect) else {
        return;
    };
    let clip = rect.intersect(painter.clip_rect());
    if clip.width() <= 0.0 || clip.height() <= 0.0 {
        return;
    }
    let painter = painter.with_clip_rect(clip);
    let centre = rect.center();
    let ymin = rect.top() + 1.0;
    let ymax = rect.bottom() - 1.0;

    // Center fast bubble stream, about 190 px/s, with sizes and heights from stable ids.
    let fast_tint = shaded(color, 0.62);
    for (id, x) in bubbles(body, now, CENTER_SPACING, CENTER_SPEED) {
        let size = 0.8 + 0.35 * noise(id);
        let lane = (noise(id.wrapping_mul(3).wrapping_add(11)) - 0.5) * 1.1;
        let (_, _, wave) = surface(rect, x, now, motion, seed, flow_in);
        let y = (centre.y + wave.value * 0.35 * WAVE_SUM + lane).clamp(ymin, ymax);
        let fade = edge_fade(body, x);
        let alpha = (0.55 + 0.35 * motion.hover) * flow_in * fade;
        painter.add(Shape::ellipse_filled(
            pos2(x, y),
            egui::vec2(1.4 * size, 0.8 * size),
            fast_tint.gamma_multiply(alpha),
        ));
    }

    // Slower wall-layer micro-bubbles, about 115 px/s, on the upper or lower inner wall.
    let wall_tint = shaded(color, 0.38);
    for (id, x) in bubbles(body, now, WALL_SPACING, WALL_SPEED) {
        let radius = 0.6 + 0.3 * noise(id.wrapping_mul(7).wrapping_add(5));
        let (_, ih, _) = surface(rect, x, now, motion, seed, flow_in);
        let lane = noise(id.wrapping_mul(5).wrapping_add(17));
        let upper = id.rem_euclid(2) == 0;
        let y = if upper {
            centre.y - ih * (0.42 + 0.28 * lane)
        } else {
            centre.y + ih * (0.62 + 0.30 * lane)
        }
        .clamp(ymin, ymax);
        let fade = edge_fade(body, x);
        let alpha = (0.34 + 0.16 * motion.hover) * flow_in * fade;
        painter.circle_filled(pos2(x, y), radius, wall_tint.gamma_multiply(alpha));
    }

    // Micro-splashes in the thin air sliver above the surface, on fixed spacing and period.
    let mut k = 0i64;
    loop {
        let anchor = body.left() + 14.0 + k as f32 * SPLASH_SPACING;
        if anchor >= body.right() - 1.0 {
            break;
        }
        let p = cycle(now + k as f64 * 0.31, SPLASH_PERIOD);
        let fade = (p * std::f32::consts::PI).sin().max(0.0);
        if fade > 0.0 {
            let x = (anchor + p * 4.0).clamp(body.left() + 0.5, body.right() - 0.5);
            let (surf, ih, _) = surface(rect, x, now, motion, seed, flow_in);
            let base = centre.y + surf;
            let rise = 4.0 * p * (1.0 - p) * (ih * 0.65).min(1.8);
            let y = (base - rise).clamp(ymin, ymax);
            painter.circle_filled(
                pos2(x, y),
                0.55,
                shaded(color, 0.58).gamma_multiply(fade * flow_in * 0.8),
            );
        }
        k += 1;
    }

    // A droplet rebounds off the right crystal tip and kicks back.
    let p = cycle(now + 0.37, 0.7);
    let fade = (p * std::f32::consts::PI).sin().max(0.0);
    let x = (body.right() - p * 5.0).clamp(body.left() + 0.5, body.right() - 0.5);
    let (surf, ih, _) = surface(rect, x, now, motion, seed, flow_in);
    let rise = 4.0 * p * (1.0 - p) * (ih * 0.6).min(1.6) + p * 0.5;
    let y = (centre.y + surf - rise).clamp(ymin, ymax);
    painter.circle_filled(
        pos2(x, y),
        0.65,
        shaded(color, 0.52).gamma_multiply(fade * flow_in * 0.85),
    );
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
    if rect.width() <= 2.0 * TIP {
        return;
    }
    let Some(color) = color else {
        return;
    };
    let level = level(motion.open_for, index);
    if ui.is_rect_visible(slot) {
        let frame = if level < 1.0 || motion.hovered {
            FRAME_FAST
        } else {
            FRAME_REST
        };
        ui.ctx().request_repaint_after(frame);
    }
    if level <= 0.0 {
        return;
    }
    let now = ui.input(|i| i.time);
    let flow_in =
        ((motion.open_for - DELAY - STAGGER * index as f64 - FILL) / 0.4).clamp(0.0, 1.0) as f32;
    let front = rect.left() + rect.width() * level;
    painter.add(Shape::mesh(liquid(
        rect,
        color,
        front,
        now,
        motion,
        index as f32,
        flow_in,
    )));
    if level < 1.0 {
        // The head fades out as the liquid settles.
        let rush = ((1.0 - level) * 4.0).min(1.0);
        head(
            painter,
            rect,
            color,
            front.min(rect.right() - TIP),
            now,
            rush,
        );
    } else if flow_in > 0.0 {
        flow(painter, rect, color, now, motion, index as f32, flow_in);
    }
    // The glass shines over what it holds, tinted with the liquid.
    let specular = shaded(color, 0.5).gamma_multiply(0.14);
    painter.hline(
        rect.shrink(TIP).x_range(),
        rect.top() + HALF * 0.38,
        egui::Stroke::new(0.7, specular),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(
        ctx: &egui::Context,
        card: egui::Id,
        time: f64,
        pointer: Option<egui::Pos2>,
        status: CheckStatus,
        slot: Rect,
    ) -> (f64, Duration) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 400.0),
            )),
            time: Some(time),
            events: pointer.map_or_else(Vec::new, |pos| vec![egui::Event::PointerMoved(pos)]),
            ..Default::default()
        };
        let mut open_for = 0.0;
        let mut output = ctx.run_ui(input, |ui| {
            let motion = motion(ui, card, slot);
            open_for = motion.open_for;
            paint(ui, slot, status, motion, 0);
        });
        output.textures_delta.clear();
        let delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        (open_for, delay)
    }

    #[test]
    fn a_vessel_stays_inside_its_slot() {
        let motion = Motion {
            open_for: 10.0,
            hover: 1.0,
            hovered: true,
        };
        for time in [0.0, 0.7, 1.3, 4.7, 1_000.2, 12_345.6] {
            for width in [300.0, 12.0] {
                let slot = Rect::from_min_size(pos2(10.0, 10.0), egui::vec2(width, SPACE));
                let rect = Rect::from_center_size(slot.center(), egui::vec2(width, 2.0 * HALF));
                let check = |mesh: epaint::Mesh, what: &str| {
                    assert!(mesh.is_valid(), "{what} at {time} ns={width}");
                    assert!(
                        mesh.vertices.iter().all(|v| slot.contains(v.pos)),
                        "{what} leaves slot at {time} width={width}: {:?}",
                        mesh.vertices.iter().map(|v| v.pos).collect::<Vec<_>>()
                    );
                };
                check(glass(rect, Color32::GRAY), "glass");
                let full = liquid(rect, Color32::GREEN, rect.right(), time, motion, 0.0, 1.0);
                assert!(full.vertices.len() > 20, "full mesh at width={width}");
                check(full, "full liquid");
                let partial = liquid(
                    rect,
                    Color32::GREEN,
                    rect.left() + width * 0.4,
                    time,
                    motion,
                    1.0,
                    0.5,
                );
                check(partial, "partial liquid");
            }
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
    fn visible_vessels_ask_for_frames_at_rest_and_fast_when_hovered() {
        let ctx = egui::Context::default();
        let card = egui::Id::unique("vessel_card");
        let slot = Rect::from_min_size(pos2(10.0, 10.0), egui::vec2(300.0, SPACE));
        for time in [1.0, 2.0, 4.0, 5.0] {
            frame(&ctx, card, time, None, CheckStatus::Passed, slot);
        }
        let (open_for, delay) = frame(&ctx, card, 6.0, None, CheckStatus::Passed, slot);
        assert!(open_for > DELAY + FILL + 0.4);
        assert_eq!(delay, FRAME_REST, "filled visible vessel rests at 33 ms");

        frame(
            &ctx,
            card,
            6.5,
            Some(slot.center()),
            CheckStatus::Passed,
            slot,
        );
        let (_, hover_delay) = frame(
            &ctx,
            card,
            7.0,
            Some(slot.center()),
            CheckStatus::Passed,
            slot,
        );
        assert!(
            hover_delay <= FRAME_FAST,
            "hovered vessel asks for fast frames: {hover_delay:?}"
        );
    }

    #[test]
    fn empty_hidden_and_waiting_vessels_request_the_right_frames() {
        let slot = Rect::from_min_size(pos2(10.0, 10.0), egui::vec2(300.0, SPACE));

        // Empty (NotRun) vessels cost no frames.
        let ctx = egui::Context::default();
        let card = egui::Id::unique("vessel_empty");
        for time in [1.0, 5.0] {
            frame(&ctx, card, time, None, CheckStatus::NotRun, slot);
        }
        assert_eq!(
            frame(&ctx, card, 6.0, None, CheckStatus::NotRun, slot).1,
            Duration::MAX
        );

        // Clipped-out vessels cost no frames.
        let ctx = egui::Context::default();
        let card = egui::Id::unique("vessel_hidden");
        let hidden = Rect::from_min_size(pos2(10.0, 500.0), egui::vec2(300.0, SPACE));
        for time in [1.0, 5.0] {
            frame(&ctx, card, time, None, CheckStatus::Passed, hidden);
        }
        assert_eq!(
            frame(&ctx, card, 6.0, None, CheckStatus::Passed, hidden).1,
            Duration::MAX
        );

        // A staggered vessel still waiting to start filling wakes up.
        let ctx = egui::Context::default();
        let card = egui::Id::unique("vessel_waiting");
        let (open_for, delay) = frame(&ctx, card, 1.0, None, CheckStatus::Passed, slot);
        assert_eq!(level(open_for, 0), 0.0);
        assert!(
            delay <= FRAME_FAST,
            "a waiting vessel asks for a frame: {delay:?}"
        );
    }

    #[test]
    fn closing_resets_the_open_time_so_vessels_refill() {
        let ctx = egui::Context::default();
        let card = egui::Id::unique("vessel_close");
        let slot = Rect::from_min_size(pos2(10.0, 10.0), egui::vec2(300.0, SPACE));
        for time in [1.0, 4.0, 5.0] {
            frame(&ctx, card, time, None, CheckStatus::Passed, slot);
        }
        let (open_for, _) = frame(&ctx, card, 6.0, None, CheckStatus::Passed, slot);
        assert_eq!(open_for, 5.0);
        close(&ctx, card);
        assert_eq!(
            frame(&ctx, card, 7.0, None, CheckStatus::Passed, slot).0,
            0.0
        );
    }

    #[test]
    fn painting_very_narrow_vessels_does_not_panic() {
        for width in [1.0_f32, 3.0, 12.0, 14.5, 16.0] {
            let ctx = egui::Context::default();
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 400.0),
                )),
                time: Some(10.0),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let slot = Rect::from_min_size(pos2(10.0, 10.0), egui::vec2(width, SPACE));
                let motion = Motion {
                    open_for: 10.0,
                    hover: 1.0,
                    hovered: true,
                };
                paint(ui, slot, CheckStatus::Failed, motion, 0);
                paint(ui, slot, CheckStatus::Passed, motion, 0);
            });
            output.textures_delta.clear();
        }
    }

    #[test]
    fn bubble_positions_and_ids_are_continuous_across_a_period_wrap() {
        let body = Rect::from_min_size(pos2(20.0, 10.0), egui::vec2(260.0, 2.0 * HALF));
        for (spacing, speed) in [(CENTER_SPACING, CENTER_SPEED), (WALL_SPACING, WALL_SPEED)] {
            let period = f64::from(spacing) / f64::from(speed);
            let t = period * 200.0;
            let before = bubbles(body, t - period * 1e-4, spacing, speed);
            let after = bubbles(body, t + period * 1e-4, spacing, speed);
            assert!(!before.is_empty());
            for (id, x) in &before {
                if let Some((_, next)) = after.iter().find(|(other, _)| other == id) {
                    assert!(
                        (x - next).abs() < 0.1,
                        "bubble {id} jumped across wrap at {spacing}/{speed}: {x} -> {next}"
                    );
                } else {
                    assert!(
                        *x < body.left() + spacing || *x > body.right() - spacing,
                        "interior bubble {id} vanished at wrap: {x}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_summed_wave_never_reaches_the_clamp_at_full_hover() {
        let motion = Motion {
            open_for: 10.0,
            hover: 1.0,
            hovered: true,
        };
        let rect = Rect::from_min_size(pos2(10.0, 10.0), egui::vec2(300.0, 2.0 * HALF));
        for time in [0.0, 0.13, 0.52, 1.0, 7.3, 1_000.2, 12_345.6] {
            let mut x = rect.left();
            while x <= rect.right() {
                let (surf, ih, wave) = surface(rect, x, time, motion, 0.0, 1.0);
                assert!(
                    wave.value.abs() <= 1.0 + 1e-4,
                    "summed wave > 1: {}",
                    wave.value
                );
                assert!(
                    surf > -ih && surf < ih * 0.5,
                    "wave hit the safety clamp at {time} x={x}: {surf} of {ih}"
                );
                x += 1.0;
            }
        }
    }

    #[test]
    fn cycle_is_continuous_across_one_thousand_seconds() {
        let eps = 1e-4;
        for period in [0.52_f64, 0.75, 0.92] {
            let before = cycle(1_000.0 - eps, period);
            let at = cycle(1_000.0, period);
            let after = cycle(1_000.0 + eps, period);
            let circular = |a: f32, b: f32| {
                let d = (a - b).abs();
                d.min(1.0 - d)
            };
            let step = (2.0 * eps / period) as f32 + 1e-4;
            assert!(circular(before, at) <= step, "jump into 1000s at {period}");
            assert!(circular(at, after) <= step, "jump out of 1000s at {period}");
        }
    }
}
