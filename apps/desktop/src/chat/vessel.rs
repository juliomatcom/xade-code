//! The crystal vessel at the bottom of a result card's first row: a faceted tube of glass that
//! fills with green liquid when the card's checks passed and red when one failed, stays half full
//! while a check is in progress, and stays empty otherwise. It flows continuously while the card is
//! visible, open or closed; empty or hidden vessels cost no frames.

use std::cell::Cell;
use std::time::Duration;

use eframe::egui::{self, epaint, pos2, Color32, Rect, Shape};
use xade_proof::CheckStatus;

use crate::settings::theme;

/// While filling, draining, mixing or hovered: a brisk frame rate.
const FRAME_FAST: Duration = Duration::from_millis(16);
/// Steady nonstop flow at rest.
const FRAME_REST: Duration = Duration::from_millis(33);
/// The height the card's vessel takes under its first row, the gap around it included.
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
/// Seconds before the first fill starts, and the full fill duration.
const DELAY: f64 = 0.12;
const FILL: f64 = 0.85;
/// Shortest transition between fill levels.
const MIN_FILL: f64 = 0.35;
/// Seconds for one color to mix across the tube to another.
const MIX: f64 = 0.75;
/// Half-width of the feathered color mix front.
const MIX_HALF: f32 = 28.0;
const TAU: f64 = std::f64::consts::TAU;
/// The three wave components sum to at most this much.
const WAVE_SUM: f32 = 2.35;
/// A fixed wave phase seed (the single card vessel has no row index).
const WAVE_SEED: f32 = 0.0;

thread_local! {
    /// Per thread, which is the UI's: row height estimates have no context to read it from.
    static ENABLED: Cell<bool> = const { Cell::new(true) };
}

/// Sets whether result cards have their crystal vessel (`checks_vessels`, on by default).
pub(crate) fn set_enabled(enabled: bool) {
    ENABLED.set(enabled);
}

pub(crate) fn enabled() -> bool {
    ENABLED.get()
}

/// The height the card's vessel takes; none while it is off.
pub(crate) fn space() -> f32 {
    if enabled() {
        SPACE
    } else {
        0.0
    }
}

/// The stored animation of one card's vessel.
#[derive(Clone, Copy)]
struct FillState {
    /// The status whose color is currently on screen.
    status: CheckStatus,
    /// The previous color while a color mix is still sweeping across the tube.
    prev_status: Option<CheckStatus>,
    from: f32,
    target: f32,
    started_at: f64,
    duration: f64,
    delay: f64,
    /// When the current color first started filling, so waves stay alive through level changes.
    colored_since: f64,
    /// When the current color mix started.
    mix_since: f64,
}

/// What the card's vessel carries in a frame.
#[derive(Clone, Copy)]
pub(crate) struct Motion {
    /// On-screen status/color.
    status: CheckStatus,
    prev_status: Option<CheckStatus>,
    level: f32,
    target: f32,
    moving: bool,
    flow_in: f32,
    mix_t: f32,
    hover: f32,
    hovered: bool,
}

impl Motion {
    /// The current intensity factor: 0.6 at rest to 1.0 under the pointer.
    fn lively(self) -> f32 {
        0.6 + 0.4 * self.hover
    }

    fn color_at(&self, x: f32, rect: Rect, front: f32) -> Color32 {
        match (color_for(self.status), self.prev_status.and_then(color_for)) {
            (Some(new), Some(old)) => {
                let sweep = (front - rect.left()).max(0.0) + 2.0 * MIX_HALF;
                let mix_x = (rect.left() - MIX_HALF) + sweep * self.mix_t;
                let mut u = (((mix_x - x) / (2.0 * MIX_HALF)) + 0.5).clamp(0.0, 1.0);
                u = u * u * (3.0 - 2.0 * u);
                old.lerp_to_gamma(new, u)
            }
            (Some(new), None) => new,
            (None, Some(old)) => old,
            (None, None) => Color32::TRANSPARENT,
        }
    }

    fn top_color(&self) -> Color32 {
        match (color_for(self.status), self.prev_status.and_then(color_for)) {
            (Some(new), Some(old)) => old.lerp_to_gamma(new, self.mix_t),
            (Some(new), None) => new,
            (None, Some(old)) => old,
            (None, None) => Color32::TRANSPARENT,
        }
    }

    fn is_empty(&self) -> bool {
        color_for(self.status).is_none()
            && color_for(self.prev_status.unwrap_or(CheckStatus::NotRun)).is_none()
    }
}

fn color_for(status: CheckStatus) -> Option<Color32> {
    match status {
        CheckStatus::Passed => Some(theme::indicator_ok()),
        // Blood is deeper than the warning red of the text.
        CheckStatus::Failed => Some(shaded(theme::indicator_danger(), -0.25)),
        _ => None,
    }
}

fn target_for(status: CheckStatus, half: bool) -> f32 {
    if color_for(status).is_some() {
        if half {
            0.5
        } else {
            1.0
        }
    } else {
        0.0
    }
}

fn ease(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

fn fill_duration(from: f32, target: f32) -> f64 {
    (FILL * f64::from((target - from).abs())).max(MIN_FILL)
}

fn current_level(state: &FillState, now: f64) -> f32 {
    let t =
        ((now - state.started_at - state.delay) / state.duration.max(0.001)).clamp(0.0, 1.0) as f32;
    state.from + (state.target - state.from) * ease(t)
}

fn mix_progress(state: &FillState, now: f64) -> f32 {
    if state.prev_status.is_some() {
        ((now - state.mix_since) / MIX).clamp(0.0, 1.0) as f32
    } else {
        0.0
    }
}

fn advance(prev: Option<FillState>, wanted: CheckStatus, half: bool, now: f64) -> FillState {
    let wanted_color = color_for(wanted).is_some();
    let target = target_for(wanted, half);
    let Some(mut state) = prev else {
        return FillState {
            status: if wanted_color {
                wanted
            } else {
                CheckStatus::NotRun
            },
            prev_status: None,
            from: 0.0,
            target,
            started_at: now,
            duration: fill_duration(0.0, target),
            delay: if wanted_color { DELAY } else { 0.0 },
            colored_since: now,
            mix_since: now,
        };
    };
    let current = current_level(&state, now);
    if state.prev_status.is_some() && mix_progress(&state, now) >= 1.0 {
        state.prev_status = None;
    }
    // Fully drained: nobody draws the old color or continues a mix.
    if current <= 0.001 && state.target <= 0.001 {
        let needs_reset = state.status != CheckStatus::NotRun || state.prev_status.is_some();
        if needs_reset {
            state.status = CheckStatus::NotRun;
            state.prev_status = None;
            state.from = 0.0;
            state.target = 0.0;
            state.started_at = now;
            state.duration = MIN_FILL;
            state.delay = 0.0;
        }
        if !wanted_color {
            return state;
        }
    }
    // A color mix sweeps to the front while any target/level move starts at once.
    if state.prev_status.is_some() {
        if (state.target - target).abs() > 0.001 {
            state.from = current;
            state.target = target;
            state.started_at = now;
            state.delay = 0.0;
            state.duration = fill_duration(state.from, target);
        }
        return state;
    }
    if wanted_color {
        if state.status == wanted {
            if (state.target - target).abs() > 0.001 {
                state.from = current;
                state.target = target;
                state.started_at = now;
                state.delay = 0.0;
                state.duration = fill_duration(state.from, target);
            }
            return state;
        }
        if current > 0.001 && color_for(state.status).is_some() {
            // Color-to-color change: keep flowing from the current level while the new color
            // sweeps in from the left.
            state.prev_status = Some(state.status);
            state.status = wanted;
            state.mix_since = now;
            state.from = current;
            state.target = target;
            state.started_at = now;
            state.delay = 0.0;
            state.duration = fill_duration(state.from, target);
        } else {
            // Starting from empty: a plain fill without a mix.
            state.status = wanted;
            state.prev_status = None;
            state.from = 0.0;
            state.target = target;
            state.started_at = now;
            state.delay = 0.0;
            state.duration = fill_duration(0.0, target);
            state.colored_since = now;
            state.mix_since = now;
        }
        return state;
    }
    // Wanted empty.
    if state.status == CheckStatus::NotRun {
        state.prev_status = None;
        state.from = 0.0;
        state.target = 0.0;
        return state;
    }
    if state.target.abs() > 0.001 {
        state.from = current;
        state.target = 0.0;
        state.started_at = now;
        state.delay = 0.0;
        state.duration = fill_duration(state.from, 0.0);
    }
    state
}

fn snapshot(state: FillState, now: f64, hover: f32, hovered: bool) -> Motion {
    let level = current_level(&state, now);
    let moving = (level - state.target).abs() > 0.001;
    let mix_t = mix_progress(&state, now);
    let colored =
        color_for(state.status).is_some() || state.prev_status.and_then(color_for).is_some();
    let flow_in = if colored {
        ((now - state.colored_since - DELAY - FILL) / 0.4).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    Motion {
        status: state.status,
        prev_status: state.prev_status,
        level,
        target: state.target,
        moving,
        flow_in,
        mix_t,
        hover,
        hovered,
    }
}

/// The motion of `card`'s vessel, drawn over `rows`; painting asks for frames.
pub(crate) fn motion(
    ui: &egui::Ui,
    card: egui::Id,
    rows: Rect,
    status: CheckStatus,
    half: bool,
) -> Motion {
    let now = ui.input(|i| i.time);
    let stored = ui.data(|d| d.get_temp::<FillState>(card.with("vessel_fill")));
    let state = advance(stored, status, half, now);
    ui.data_mut(|d| d.insert_temp(card.with("vessel_fill"), state));
    let hovered = ui.rect_contains_pointer(rows);
    let hover = ui
        .ctx()
        .animate_bool_with_time(card.with("vessel"), hovered, 0.25);
    snapshot(state, now, hover, hovered)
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

fn waves(x: f32, rect: Rect, now: f64) -> Wave {
    let dx = x - rect.left();
    let right_zone = (dx / rect.width().max(1.0) - 0.35).clamp(0.0, 0.65) / 0.65;
    let fwd1 = (dx * 0.052 - cycle(now, 0.75) * TAU as f32 + WAVE_SEED).sin();
    let fwd2 = 0.42 * (dx * 0.098 - cycle(now, 0.52) * TAU as f32 + WAVE_SEED * 1.7).sin();
    let reb = (0.38 + 0.55 * right_zone)
        * (dx * 0.074 + cycle(now, 0.92) * TAU as f32 - WAVE_SEED * 2.3).sin();
    Wave {
        fwd1,
        reb,
        // Normalize the sum to -1..1.
        value: (fwd1 + fwd2 + reb) / WAVE_SUM,
    }
}

/// The liquid surface (`y` relative to the rect's center), the inner half-height and the waves at
/// `x`. Waves stay inside the inner crystal height and strictly inside `slot`.
fn surface(rect: Rect, x: f32, now: f64, motion: Motion, flow_in: f32) -> (f32, f32, Wave) {
    let ih = inner(rect, x);
    let wave = waves(x, rect, now);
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

/// The liquid from the left end up to the mesh front, as one multi-column mesh with a waving
/// surface and the color mix sweeping across `mix_front`.
fn liquid(rect: Rect, motion: Motion, front: f32, mix_front: f32, now: f64) -> epaint::Mesh {
    let mut mesh = epaint::Mesh::default();
    let xs = liquid_columns(rect, front);
    if xs.len() < 2 {
        return mesh;
    }
    // From the meniscus down to the bottom wall. The bounce stop sits near the bottom inner wall.
    const STOPS: [f32; 10] = [0.0, 0.07, 0.20, 0.38, 0.56, 0.74, 0.88, 0.92, 0.96, 1.0];
    let lively = motion.lively();
    for &x in &xs {
        let (surf, ih, wave) = surface(rect, x, now, motion, motion.flow_in);
        let base_color = motion.color_at(x, rect, mix_front);
        let top = rect.center().y + surf;
        let bottom = rect.center().y + ih;
        let crest = (0.5 - 0.5 * wave.value * WAVE_SUM).clamp(0.0, 1.0);
        for &t in &STOPS {
            let current = (t * 7.0 + wave.fwd1 * 1.1 + wave.reb * 0.8 + WAVE_SEED).sin();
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
            let face = shaded(base_color, shade.clamp(-0.86, 0.72));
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

/// The rounded, glowing head of a forward fill, with drops thrown ahead of it.
fn head(painter: &egui::Painter, rect: Rect, motion: Motion, front: f32, now: f64, rush: f32) {
    let at = pos2(front, rect.center().y);
    let half = inner(rect, front);
    let color = motion.color_at(front, rect, front);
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
        let drop = motion
            .color_at(x, rect, front)
            .gamma_multiply((1.0 - ahead) * rush);
        painter.circle_filled(pos2(x, y), 1.3 - n * 0.25, drop);
    }
}

/// A small rounded cap closing the liquid's front while settled at half or receding.
fn front_cap(painter: &egui::Painter, rect: Rect, motion: Motion, front: f32) {
    let ih = inner(rect, front);
    let rx = (ih * 0.35).max(0.3);
    let color = motion.color_at(front, rect, front);
    painter.add(Shape::ellipse_filled(
        pos2(front - rx, rect.center().y),
        egui::vec2(rx, ih),
        color,
    ));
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

/// The straight body between the left crystal tip and the liquid front; `None` when too narrow.
fn body(rect: Rect, front: f32) -> Option<Rect> {
    let left = rect.left() + TIP;
    let right = (rect.right() - TIP).min(front);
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

/// Two-speed pipe bubbles and micro-splashes, clipped to the crystal body up to the liquid front.
fn flow(painter: &egui::Painter, rect: Rect, motion: Motion, front: f32, now: f64) {
    if motion.flow_in <= 0.0 {
        return;
    }
    let Some(body) = body(rect, front) else {
        return;
    };
    let clip = body.intersect(painter.clip_rect());
    if clip.width() <= 0.0 || clip.height() <= 0.0 {
        return;
    }
    let painter = painter.with_clip_rect(clip);
    let centre = rect.center();
    let ymin = rect.top() + 1.0;
    let ymax = rect.bottom() - 1.0;

    // Center fast bubble stream, about 190 px/s, with sizes and heights from stable ids.
    for (id, x) in bubbles(body, now, CENTER_SPACING, CENTER_SPEED) {
        let size = 0.8 + 0.35 * noise(id);
        let lane = (noise(id.wrapping_mul(3).wrapping_add(11)) - 0.5) * 1.1;
        let (_, _, wave) = surface(rect, x, now, motion, motion.flow_in);
        let y = (centre.y + wave.value * 0.35 * WAVE_SUM + lane).clamp(ymin, ymax);
        let fade = edge_fade(body, x);
        let alpha = (0.55 + 0.35 * motion.hover) * motion.flow_in * fade;
        let tint = shaded(motion.color_at(x, rect, front), 0.62);
        painter.add(Shape::ellipse_filled(
            pos2(x, y),
            egui::vec2(1.4 * size, 0.8 * size),
            tint.gamma_multiply(alpha),
        ));
    }

    // Slower wall-layer micro-bubbles, about 115 px/s, on the upper or lower inner wall.
    for (id, x) in bubbles(body, now, WALL_SPACING, WALL_SPEED) {
        let radius = 0.6 + 0.3 * noise(id.wrapping_mul(7).wrapping_add(5));
        let (_, ih, _) = surface(rect, x, now, motion, motion.flow_in);
        let lane = noise(id.wrapping_mul(5).wrapping_add(17));
        let upper = id.rem_euclid(2) == 0;
        let y = if upper {
            centre.y - ih * (0.42 + 0.28 * lane)
        } else {
            centre.y + ih * (0.62 + 0.30 * lane)
        }
        .clamp(ymin, ymax);
        let fade = edge_fade(body, x);
        let alpha = (0.34 + 0.16 * motion.hover) * motion.flow_in * fade;
        let tint = shaded(motion.color_at(x, rect, front), 0.38);
        painter.circle_filled(pos2(x, y), radius, tint.gamma_multiply(alpha));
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
            let (surf, ih, _) = surface(rect, x, now, motion, motion.flow_in);
            let base = centre.y + surf;
            let rise = 4.0 * p * (1.0 - p) * (ih * 0.65).min(1.8);
            let y = (base - rise).clamp(ymin, ymax);
            let tint = shaded(motion.color_at(x, rect, front), 0.58);
            painter.circle_filled(
                pos2(x, y),
                0.55,
                tint.gamma_multiply(fade * motion.flow_in * 0.8),
            );
        }
        k += 1;
    }

    // A droplet rebounds off the right liquid end and kicks back.
    let p = cycle(now + 0.37, 0.7);
    let fade = (p * std::f32::consts::PI).sin().max(0.0);
    let x = (body.right() - p * 5.0).clamp(body.left() + 0.5, body.right() - 0.5);
    let (surf, ih, _) = surface(rect, x, now, motion, motion.flow_in);
    let rise = 4.0 * p * (1.0 - p) * (ih * 0.6).min(1.6) + p * 0.5;
    let y = (centre.y + surf - rise).clamp(ymin, ymax);
    let tint = shaded(motion.color_at(x, rect, front), 0.52);
    painter.circle_filled(
        pos2(x, y),
        0.65,
        tint.gamma_multiply(fade * motion.flow_in * 0.85),
    );
}

/// Draws the card's vessel in `slot`.
pub(crate) fn paint(ui: &egui::Ui, slot: Rect, motion: Motion) {
    let rect = Rect::from_center_size(slot.center(), egui::vec2(slot.width(), 2.0 * HALF));
    let painter = ui.painter();
    painter.add(Shape::mesh(glass(rect, theme::indicator_idle())));
    if rect.width() <= 2.0 * TIP {
        return;
    }
    if motion.is_empty() {
        return;
    }
    if ui.is_rect_visible(slot) {
        let frame = if motion.moving || motion.prev_status.is_some() || motion.hovered {
            FRAME_FAST
        } else {
            FRAME_REST
        };
        ui.ctx().request_repaint_after(frame);
    }
    if motion.level <= 0.001 {
        return;
    }
    let now = ui.input(|i| i.time);
    let front = rect.left() + rect.width() * motion.level;
    let forward = motion.moving && motion.target > motion.level;
    let cap = !forward && motion.level < 1.0 - 0.001;
    let cap_rx = if cap {
        (inner(rect, front) * 0.35).max(0.3)
    } else {
        0.0
    };
    let mesh_front = (front - cap_rx).max(rect.left());
    painter.add(Shape::mesh(liquid(rect, motion, mesh_front, front, now)));
    if forward {
        let rush = ((motion.target - motion.level) * 4.0).clamp(0.0, 1.0);
        head(painter, rect, motion, front, now, rush);
    } else if cap {
        front_cap(painter, rect, motion, front);
    }
    if motion.flow_in > 0.0 {
        flow(painter, rect, motion, front, now);
    }
    // The glass shines over what it holds, tinted with the top color.
    let specular = shaded(motion.top_color(), 0.5).gamma_multiply(0.14);
    painter.hline(
        rect.shrink(TIP).x_range(),
        rect.top() + HALF * 0.38,
        egui::Stroke::new(0.7, specular),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_motion(status: CheckStatus, level: f32, hover: f32, hovered: bool) -> Motion {
        Motion {
            status,
            prev_status: None,
            level,
            target: level,
            moving: false,
            flow_in: 1.0,
            mix_t: 0.0,
            hover,
            hovered,
        }
    }

    fn frame(
        ctx: &egui::Context,
        card: egui::Id,
        time: f64,
        pointer: Option<egui::Pos2>,
        status: CheckStatus,
        half: bool,
        slot: Rect,
    ) -> (f32, Duration) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 400.0),
            )),
            time: Some(time),
            events: pointer.map_or_else(Vec::new, |pos| vec![egui::Event::PointerMoved(pos)]),
            ..Default::default()
        };
        let mut level = 0.0;
        let mut output = ctx.run_ui(input, |ui| {
            let motion = motion(ui, card, slot, status, half);
            level = motion.level;
            paint(ui, slot, motion);
        });
        output.textures_delta.clear();
        let delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        (level, delay)
    }

    fn steady(wanted: CheckStatus, half: bool, at: f64) -> FillState {
        let state = advance(None, wanted, half, 0.0);
        let settle = at.max(DELAY + FILL * 2.0);
        advance(Some(state), wanted, half, settle)
    }

    #[test]
    fn a_vessel_stays_inside_its_slot() {
        let motion = test_motion(CheckStatus::Passed, 1.0, 1.0, true);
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
                let full = liquid(rect, motion, rect.right(), rect.right(), time);
                assert!(full.vertices.len() > 20, "full mesh at width={width}");
                check(full, "full liquid");
                let front = rect.left() + width * 0.4;
                let partial = liquid(rect, motion, front, front, time);
                assert!(
                    partial.vertices.iter().all(|v| v.pos.x <= front + 0.01),
                    "partial liquid passes the front"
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
    fn a_vessel_fills_from_empty_to_full() {
        let state = advance(None, CheckStatus::Passed, false, 0.0);
        assert_eq!(state.status, CheckStatus::Passed);
        assert_eq!(current_level(&state, 0.0), 0.0);
        let mid_at = DELAY + FILL * 0.5;
        let mid = advance(Some(state), CheckStatus::Passed, false, mid_at);
        let mid_level = current_level(&mid, mid_at);
        assert!(mid_level > 0.0 && mid_level < 1.0);
        let full = advance(Some(mid), CheckStatus::Passed, false, 2.0);
        assert!((current_level(&full, 2.0) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn a_same_color_level_move_never_jumps_and_keeps_flowing() {
        let full = steady(CheckStatus::Passed, false, 3.0);
        let t0 = 10.0;
        assert!((current_level(&full, t0) - 1.0).abs() < 1e-4);
        let to_half = advance(Some(full), CheckStatus::Passed, true, t0);
        assert!((current_level(&to_half, t0) - 1.0).abs() < 1e-4);
        let mut last = 1.0;
        for step in 1..=12 {
            let at = t0 + f64::from(step) * 0.05;
            let level = current_level(&to_half, at);
            assert!(
                level <= last + 1e-5 && level >= 0.5 - 1e-4,
                "{level} at {at}"
            );
            last = level;
            let motion = snapshot(to_half, at, 0.0, false);
            assert!(
                (motion.flow_in - 1.0).abs() < 1e-4,
                "flow stays alive during a same-color level change"
            );
        }
        let settled_half = advance(Some(to_half), CheckStatus::Passed, true, t0 + 1.0);
        assert!((current_level(&settled_half, t0 + 1.0) - 0.5).abs() < 1e-4);
        let reverse_at = t0 + 1.0;
        let to_full = advance(Some(settled_half), CheckStatus::Passed, false, reverse_at);
        assert_eq!(current_level(&to_full, reverse_at), 0.5);
        let mid_at = reverse_at + 0.15;
        let reversed = advance(Some(to_full), CheckStatus::Passed, true, mid_at);
        let before = current_level(&to_full, mid_at);
        let after = current_level(&reversed, mid_at);
        assert!((before - after).abs() < 1e-4, "midway reversal jumps");
        assert!(after > 0.5);
        let end = advance(Some(reversed), CheckStatus::Passed, true, mid_at + 1.0);
        assert!((current_level(&end, mid_at + 1.0) - 0.5).abs() < 1e-4);
    }

    #[test]
    fn visible_vessels_ask_for_frames_at_rest_fast_when_hovered_and_none_when_empty() {
        let ctx = egui::Context::default();
        let card = egui::Id::unique("vessel_frames");
        let slot = Rect::from_min_size(pos2(10.0, 10.0), egui::vec2(300.0, SPACE));
        for time in [1.0, 2.0, 3.0, 4.0] {
            frame(&ctx, card, time, None, CheckStatus::Passed, false, slot);
        }
        let (level, delay) = frame(&ctx, card, 5.0, None, CheckStatus::Passed, false, slot);
        assert!(level > 0.99);
        assert_eq!(delay, FRAME_REST, "filled visible vessel rests at 33 ms");

        frame(
            &ctx,
            card,
            5.5,
            Some(slot.center()),
            CheckStatus::Passed,
            false,
            slot,
        );
        let (_, hover_delay) = frame(
            &ctx,
            card,
            6.0,
            Some(slot.center()),
            CheckStatus::Passed,
            false,
            slot,
        );
        assert!(
            hover_delay <= FRAME_FAST,
            "hovered vessel asks for fast frames: {hover_delay:?}"
        );

        let half_ctx = egui::Context::default();
        let half_card = egui::Id::unique("vessel_half_frames");
        for time in [1.0, 3.0, 5.0] {
            frame(
                &half_ctx,
                half_card,
                time,
                None,
                CheckStatus::Passed,
                true,
                slot,
            );
        }
        let (half_level, half_delay) = frame(
            &half_ctx,
            half_card,
            6.0,
            None,
            CheckStatus::Passed,
            true,
            slot,
        );
        assert!((half_level - 0.5).abs() < 1e-3);
        assert_eq!(half_delay, FRAME_REST, "a settled half tube rests at 33 ms");

        let empty_ctx = egui::Context::default();
        let empty_card = egui::Id::unique("vessel_empty");
        for time in [1.0, 5.0] {
            frame(
                &empty_ctx,
                empty_card,
                time,
                None,
                CheckStatus::NotRun,
                false,
                slot,
            );
        }
        assert_eq!(
            frame(
                &empty_ctx,
                empty_card,
                6.0,
                None,
                CheckStatus::NotRun,
                false,
                slot
            )
            .1,
            Duration::MAX
        );

        let hidden_ctx = egui::Context::default();
        let hidden_card = egui::Id::unique("vessel_hidden");
        let hidden = Rect::from_min_size(pos2(10.0, 500.0), egui::vec2(300.0, SPACE));
        for time in [1.0, 5.0] {
            frame(
                &hidden_ctx,
                hidden_card,
                time,
                None,
                CheckStatus::Passed,
                false,
                hidden,
            );
        }
        assert_eq!(
            frame(
                &hidden_ctx,
                hidden_card,
                6.0,
                None,
                CheckStatus::Passed,
                false,
                hidden
            )
            .1,
            Duration::MAX
        );

        let fresh_ctx = egui::Context::default();
        let fresh_card = egui::Id::unique("vessel_waiting");
        let (fresh_level, fresh_delay) = frame(
            &fresh_ctx,
            fresh_card,
            1.0,
            None,
            CheckStatus::Passed,
            false,
            slot,
        );
        assert_eq!(fresh_level, 0.0);
        assert!(
            fresh_delay <= FRAME_FAST,
            "a fresh vessel asks for a frame: {fresh_delay:?}"
        );
    }

    #[test]
    fn a_color_mix_sweeps_new_over_old_from_left_to_right() {
        let red_full = steady(CheckStatus::Failed, false, 3.0);
        let rect = Rect::from_min_size(pos2(10.0, 10.0), egui::vec2(300.0, 2.0 * HALF));
        let t0 = 3.0;
        let mixing = advance(Some(red_full), CheckStatus::Passed, false, t0);
        assert_eq!(mixing.status, CheckStatus::Passed);
        assert_eq!(mixing.prev_status, Some(CheckStatus::Failed));
        assert!((current_level(&mixing, t0) - 1.0).abs() < 1e-4);
        let mid_time = t0 + MIX * 0.5;
        let motion = snapshot(mixing, mid_time, 0.0, false);
        assert!((motion.mix_t - 0.5).abs() < 1e-3);
        assert!(
            motion.level >= 1.0 - 1e-3,
            "a color change never drops the level below its start"
        );
        let front = rect.left() + rect.width() * motion.level;
        let green = color_for(CheckStatus::Passed).unwrap();
        let red = color_for(CheckStatus::Failed).unwrap();
        assert_eq!(motion.color_at(rect.left() + 2.0, rect, front), green);
        assert_eq!(motion.color_at(rect.right() - 2.0, rect, front), red);
        let middle = motion.color_at(rect.center().x, rect, front);
        assert!(middle != green && middle != red, "the middle is mixed");
        let done = advance(Some(mixing), CheckStatus::Passed, false, t0 + MIX + 0.01);
        assert_eq!(done.prev_status, None);
        assert_eq!(done.status, CheckStatus::Passed);
        let settled = snapshot(done, t0 + MIX + 0.01, 0.0, false);
        assert_eq!(settled.color_at(rect.right() - 2.0, rect, front), green);
    }

    #[test]
    fn red_full_to_green_half_changes_level_and_color_without_a_jump() {
        let red_full = steady(CheckStatus::Failed, false, 3.0);
        let t0 = 4.0;
        let before = current_level(&red_full, t0);
        let mixing = advance(Some(red_full), CheckStatus::Passed, true, t0);
        assert!((current_level(&mixing, t0) - before).abs() < 1e-4);
        let motion0 = snapshot(mixing, t0, 0.0, false);
        assert_eq!(motion0.status, CheckStatus::Passed);
        assert_eq!(motion0.prev_status, Some(CheckStatus::Failed));
        let end_at = t0 + 1.0;
        let end = advance(Some(mixing), CheckStatus::Passed, true, end_at);
        assert!((current_level(&end, end_at) - 0.5).abs() < 1e-4);
        let motion1 = snapshot(end, end_at, 0.0, false);
        assert_eq!(motion1.prev_status, None);
    }

    #[test]
    fn a_flip_back_during_a_mix_stays_continuous_and_ends_in_the_last_color() {
        let red_full = steady(CheckStatus::Failed, false, 3.0);
        let rect = Rect::from_min_size(pos2(10.0, 10.0), egui::vec2(300.0, 2.0 * HALF));
        let t0 = 3.0;
        let first = advance(Some(red_full), CheckStatus::Passed, false, t0);
        let flip_at = t0 + MIX * 0.4;
        let held = advance(Some(first), CheckStatus::Failed, false, flip_at);
        assert_eq!(held.status, CheckStatus::Passed);
        assert_eq!(held.prev_status, Some(CheckStatus::Failed));
        let before_end = snapshot(held, t0 + MIX - 1e-4, 0.0, false);
        let end = advance(Some(held), CheckStatus::Failed, false, t0 + MIX);
        assert_eq!(end.status, CheckStatus::Failed);
        assert_eq!(end.prev_status, Some(CheckStatus::Passed));
        let after = snapshot(end, t0 + MIX, 0.0, false);
        let front = rect.left() + rect.width() * before_end.level;
        for x in [rect.left() + 4.0, rect.center().x, rect.right() - 4.0] {
            let a = before_end.color_at(x, rect, front);
            let b = after.color_at(x, rect, front);
            assert!(
                (i16::from(a.r()) - i16::from(b.r())).abs() < 12
                    && (i16::from(a.g()) - i16::from(b.g())).abs() < 12
                    && (i16::from(a.b()) - i16::from(b.b())).abs() < 12,
                "color jumped at the flip at x={x}: {a:?} -> {b:?}"
            );
        }
        let finished = advance(Some(end), CheckStatus::Failed, false, t0 + MIX * 2.0 + 0.01);
        assert_eq!(finished.status, CheckStatus::Failed);
        assert_eq!(finished.prev_status, None);
        let motion = snapshot(finished, t0 + MIX * 2.0 + 0.01, 0.0, false);
        let front = rect.left() + rect.width() * motion.level;
        let red = color_for(CheckStatus::Failed).unwrap();
        assert_eq!(motion.color_at(rect.left() + 2.0, rect, front), red);
        assert_eq!(motion.color_at(rect.right() - 2.0, rect, front), red);
    }

    #[test]
    fn red_to_empty_during_a_mix_drains_then_requests_no_frames() {
        let ctx = egui::Context::default();
        let card = egui::Id::unique("vessel_drain");
        let slot = Rect::from_min_size(pos2(10.0, 10.0), egui::vec2(300.0, SPACE));
        for time in [0.0, 2.0] {
            frame(&ctx, card, time, None, CheckStatus::Failed, false, slot);
        }
        // Start a red -> green mix.
        let (level, delay) = frame(&ctx, card, 2.1, None, CheckStatus::Passed, false, slot);
        assert!(level > 0.99);
        assert!(delay <= FRAME_FAST);
        // Wanted empty during the mix: starts draining immediately.
        let (level, delay) = frame(&ctx, card, 2.2, None, CheckStatus::NotRun, false, slot);
        assert!(level > 0.9);
        assert!(delay <= FRAME_FAST);
        // Drain completely; once empty no frames are requested.
        let mut empty = false;
        for time in [2.3, 2.5, 2.8, 3.0, 3.2, 3.5, 4.0, 5.0] {
            let (level, delay) = frame(&ctx, card, time, None, CheckStatus::NotRun, false, slot);
            if level <= 0.001 {
                assert_eq!(
                    delay,
                    Duration::MAX,
                    "an empty tube requests no frames at {time}"
                );
                empty = true;
            }
        }
        assert!(empty, "the draining tube never became empty");
    }

    #[test]
    fn color_mixing_asks_for_fast_frames_then_rests() {
        let ctx = egui::Context::default();
        let card = egui::Id::unique("vessel_mix_frames");
        let slot = Rect::from_min_size(pos2(10.0, 10.0), egui::vec2(300.0, SPACE));
        for time in [0.0, 2.0, 3.0] {
            frame(&ctx, card, time, None, CheckStatus::Failed, false, slot);
        }
        let (_, delay) = frame(&ctx, card, 3.1, None, CheckStatus::Passed, false, slot);
        assert!(
            delay <= FRAME_FAST,
            "starting a mix asks for fast frames: {delay:?}"
        );
        let (_, delay) = frame(
            &ctx,
            card,
            3.1 + MIX * 0.5,
            None,
            CheckStatus::Passed,
            false,
            slot,
        );
        assert!(
            delay <= FRAME_FAST,
            "mid-mix asks for fast frames: {delay:?}"
        );
        let (_, delay) = frame(
            &ctx,
            card,
            3.1 + MIX + 0.2,
            None,
            CheckStatus::Passed,
            false,
            slot,
        );
        assert_eq!(delay, FRAME_REST, "after the mix the tube rests at 33 ms");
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
                for status in [CheckStatus::Failed, CheckStatus::Passed] {
                    let motion = snapshot(advance(None, status, false, 0.0), 10.0, 1.0, true);
                    paint(ui, slot, motion);
                }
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
    fn liquid_and_bubbles_stop_at_the_front() {
        let rect = Rect::from_min_size(pos2(10.0, 10.0), egui::vec2(300.0, 2.0 * HALF));
        let half_state = steady(CheckStatus::Passed, true, 10.0);
        let motion = snapshot(half_state, 12.0, 0.0, false);
        assert!((motion.level - 0.5).abs() < 1e-3);
        let front = rect.left() + rect.width() * motion.level;
        let b = body(rect, front).expect("half tube has a body");
        assert!(b.right() <= front + 1e-4);
        for (_, x) in bubbles(b, 12.0, CENTER_SPACING, CENTER_SPEED) {
            assert!(x <= front + 1e-4, "bubble passed the front: {x} > {front}");
        }
        let mesh = liquid(rect, motion, front, front, 12.0);
        assert!(mesh.vertices.iter().all(|v| v.pos.x <= front + 1e-4));
        assert!(
            body(rect, rect.left() + TIP + 0.5).is_none(),
            "too narrow a liquid body has no flow"
        );
    }

    #[test]
    fn the_summed_wave_never_reaches_the_clamp_at_full_hover() {
        let motion = test_motion(CheckStatus::Passed, 1.0, 1.0, true);
        let rect = Rect::from_min_size(pos2(10.0, 10.0), egui::vec2(300.0, 2.0 * HALF));
        for time in [0.0, 0.13, 0.52, 1.0, 7.3, 1_000.2, 12_345.6] {
            let mut x = rect.left();
            while x <= rect.right() {
                let (surf, ih, wave) = surface(rect, x, time, motion, 1.0);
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
