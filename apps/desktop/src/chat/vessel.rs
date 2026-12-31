//! The crystal vessel at the bottom of a result card's first row: a faceted tube of glass that
//! fills left to right with green for confirmed passes and red for failures, each colour sized by
//! its share of the card's checks, and clear liquid fills the rest. The thinking slider of the model
//! picker is one too, green up to its handle. It flows while a fill moves or a full
//! single colour rests, and sways and simmers gently at rest; hidden vessels cost no frames.

use std::cell::Cell;
use std::time::Duration;

use eframe::egui::{self, Color32, Rect};

use crate::settings::theme;

mod gpu;

pub(crate) use gpu::scope_failure;

/// Target frame pacing for a visible vessel while the window is focused (60 fps).
const FRAME: Duration = Duration::from_millis(15);
/// Target frame pacing for an unfocused window or a vessel holding only clear liquid (about 30 fps).
const IDLE_FRAME: Duration = Duration::from_millis(33);
/// The height the card's vessel takes under its first row, the gap around it included.
const SPACE: f32 = 14.0;
/// The narrowest vessel that asks for frames; below it the tube has no body to animate.
const MIN_WIDTH: f32 = 14.0;
/// Seconds before the first fill starts, and the full fill duration.
const DELAY: f64 = 0.12;
const FILL: f64 = 0.85;
/// Shortest transition between liquid levels.
const MIN_FILL: f64 = 0.35;

thread_local! {
    /// Per thread, which is the UI's: row height estimates have no context to read it from.
    static ENABLED: Cell<bool> = const { Cell::new(true) };
    /// Whether this window can run the vessel's GPU shader.
    static GPU_AVAILABLE: Cell<bool> = const { Cell::new(true) };
}

/// Sets whether result cards have their crystal vessel (`animations_3d`, on by default).
pub(crate) fn set_enabled(enabled: bool) {
    ENABLED.set(enabled);
}

/// Sets whether this window can draw vessels through wgpu.
pub(crate) fn set_gpu_available(available: bool) {
    GPU_AVAILABLE.set(available);
}

/// Whether this window can draw vessels through wgpu.
pub(crate) fn gpu_available() -> bool {
    GPU_AVAILABLE.get()
}

/// Installs the GPU vessel pipeline for `render_state`; false disables vessels.
pub(crate) fn init_gpu(render_state: &eframe::egui_wgpu::RenderState) -> bool {
    gpu::init_gpu(render_state)
}

pub(crate) fn enabled() -> bool {
    gpu_available() && ENABLED.get()
}

/// The height the card's vessel takes; none while it is off.
pub(crate) fn space() -> f32 {
    if enabled() {
        SPACE
    } else {
        0.0
    }
}

/// The share of the tube that should be green (confirmed passes) and filled (passes + failures).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct VesselTargets {
    pub green_end: f32,
    pub fill_end: f32,
}

impl VesselTargets {
    /// Green liquid up to `level` and nothing else.
    pub(crate) fn green(level: f32) -> Self {
        VesselTargets {
            green_end: level,
            fill_end: level,
        }
    }
}

/// The level whose liquid ends at `x` in a tube drawn in `slot`. The shader leaves a point of glass
/// at each end.
pub(crate) fn level_at(slot: Rect, x: f32) -> f32 {
    let inside = slot.shrink2(egui::vec2(1.0, 0.0)).x_range();
    egui::emath::inverse_lerp(inside.min..=inside.max, x).map_or(0.0, |level| level.clamp(0.0, 1.0))
}

/// The stored animation of one card's vessel.
#[derive(Clone, Copy)]
struct FillState {
    from_green: f32,
    target_green: f32,
    from_fill: f32,
    target_fill: f32,
    started_at: f64,
    duration: f64,
    delay: f64,
    /// Direction of the current flow: +1 left to right, -1 right to left.
    dir: f32,
}

/// What the card's vessel carries in a frame.
#[derive(Clone, Copy)]
pub(crate) struct Motion {
    green_end: f32,
    fill_end: f32,
    target_fill: f32,
    moving: bool,
    flow_mode: f32,
    hover: f32,
}

impl Motion {
    fn is_empty(&self) -> bool {
        self.fill_end <= 0.001 && self.target_fill <= 0.001
    }
}

fn green_color() -> Color32 {
    theme::indicator_ok()
}

fn red_color() -> Color32 {
    // Blood is deeper than the warning red of the text.
    shaded(theme::indicator_danger(), -0.25)
}

fn shaded(color: Color32, shade: f32) -> Color32 {
    if shade > 0.0 {
        color.lerp_to_gamma(Color32::WHITE, shade)
    } else {
        color.lerp_to_gamma(Color32::BLACK, -shade)
    }
}

fn ease(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

fn fill_duration(from_green: f32, target_green: f32, from_fill: f32, target_fill: f32) -> f64 {
    let delta = (target_green - from_green)
        .abs()
        .max((target_fill - from_fill).abs());
    (FILL * f64::from(delta)).max(MIN_FILL)
}

/// The eased `(green_end, fill_end)` at `now`, always keeping green within the liquid.
fn ends_at(state: &FillState, now: f64) -> (f32, f32) {
    let t =
        ((now - state.started_at - state.delay) / state.duration.max(0.001)).clamp(0.0, 1.0) as f32;
    let e = ease(t);
    let green = state.from_green + (state.target_green - state.from_green) * e;
    let fill = state.from_fill + (state.target_fill - state.from_fill) * e;
    (green.min(fill), fill)
}

fn advance(prev: Option<FillState>, targets: VesselTargets, now: f64) -> FillState {
    let VesselTargets {
        green_end: target_green,
        fill_end: target_fill,
    } = targets;
    let Some(mut state) = prev else {
        return FillState {
            from_green: 0.0,
            target_green,
            from_fill: 0.0,
            target_fill,
            started_at: now,
            duration: fill_duration(0.0, target_green, 0.0, target_fill),
            delay: if target_fill > 0.001 { DELAY } else { 0.0 },
            dir: 1.0,
        };
    };
    let changed = (target_green - state.target_green).abs() > 0.001
        || (target_fill - state.target_fill).abs() > 0.001;
    if !changed {
        return state;
    }
    let (green_now, fill_now) = ends_at(&state, now);
    let dg = target_green - green_now;
    let df = target_fill - fill_now;
    if dg.abs() > 0.001 {
        state.dir = dg.signum();
    } else if df.abs() > 0.001 {
        state.dir = df.signum();
    }
    state.from_green = green_now;
    state.target_green = target_green;
    state.from_fill = fill_now;
    state.target_fill = target_fill;
    state.started_at = now;
    state.delay = 0.0;
    state.duration = fill_duration(green_now, target_green, fill_now, target_fill);
    state
}

/// The flow target: `dir` while a transition moves or a full single colour rests, else still.
fn flow_target(state: &FillState, fill_end: f32, moving: bool) -> f32 {
    let single_full =
        state.target_fill >= 0.999 && (state.target_green <= 0.001 || state.target_green >= 0.999);
    if fill_end <= 0.001 && state.target_fill <= 0.001 {
        0.0
    } else if moving || single_full {
        state.dir
    } else {
        0.0
    }
}

fn snapshot(state: FillState, now: f64, hover: f32) -> Motion {
    let (green_end, fill_end) = ends_at(&state, now);
    let moving = (green_end - state.target_green).abs() > 0.001
        || (fill_end - state.target_fill).abs() > 0.001;
    let flow_mode = flow_target(&state, fill_end, moving);
    Motion {
        green_end,
        fill_end,
        target_fill: state.target_fill,
        moving,
        flow_mode,
        hover,
    }
}

/// The motion of `card`'s vessel, drawn over `rows`; painting asks for frames.
pub(crate) fn motion(ui: &egui::Ui, card: egui::Id, rows: Rect, targets: VesselTargets) -> Motion {
    let now = ui.input(|i| i.time);
    let stored = ui.data(|d| d.get_temp::<FillState>(card.with("vessel_fill")));
    let state = advance(stored, targets, now);
    ui.data_mut(|d| d.insert_temp(card.with("vessel_fill"), state));
    let hovered = ui.rect_contains_pointer(rows);
    let hover = ui
        .ctx()
        .animate_bool_with_time(card.with("vessel"), hovered, 0.25);
    let mut motion = snapshot(state, now, hover);
    let flow_id = card.with("vessel_flow");
    motion.flow_mode = if motion.is_empty() {
        // Snap the flow animation to rest: clear liquid alone has no flow to ease out.
        ui.ctx().animate_value_with_time(flow_id, 0.0, 0.0)
    } else {
        ui.ctx()
            .animate_value_with_time(flow_id, motion.flow_mode, 0.6)
    };
    motion
}

/// Draws the card's vessel in `slot`.
pub(crate) fn paint(ui: &egui::Ui, slot: Rect, motion: Motion) {
    if !ui.is_rect_visible(slot) {
        return;
    }
    gpu::paint(ui, slot, motion);
    if slot.width() <= MIN_WIDTH {
        return;
    }
    let frame = if ui.input(|i| i.focused) && !motion.is_empty() {
        FRAME
    } else {
        IDLE_FRAME
    };
    ui.ctx().request_repaint_after(frame);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn targets(green: f32, fill: f32) -> VesselTargets {
        VesselTargets {
            green_end: green,
            fill_end: fill,
        }
    }

    fn test_motion(green_end: f32, fill_end: f32, flow_mode: f32) -> Motion {
        Motion {
            green_end,
            fill_end,
            target_fill: fill_end,
            moving: false,
            flow_mode,
            hover: 0.0,
        }
    }

    fn frame(
        ctx: &egui::Context,
        card: egui::Id,
        time: f64,
        pointer: Option<egui::Pos2>,
        targets: VesselTargets,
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
        let mut fill_end = 0.0;
        let mut output = ctx.run_ui(input, |ui| {
            let motion = motion(ui, card, slot, targets);
            fill_end = motion.fill_end;
            paint(ui, slot, motion);
        });
        output.textures_delta.clear();
        let delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        (fill_end, delay)
    }

    fn callback_count(output: &egui::FullOutput) -> usize {
        fn count(shape: &egui::Shape) -> usize {
            match shape {
                egui::Shape::Callback(_) => 1,
                egui::Shape::Vec(shapes) => shapes.iter().map(count).sum(),
                _ => 0,
            }
        }
        output
            .shapes
            .iter()
            .map(|clipped| count(&clipped.shape))
            .sum()
    }

    #[test]
    fn vessels_take_no_room_while_off() {
        set_gpu_available(true);
        set_enabled(true);
        assert_eq!(space(), SPACE);
        set_enabled(false);
        assert_eq!(space(), 0.0);
        set_enabled(true);
    }

    #[test]
    fn a_computer_without_vessel_gpu_hides_every_vessel() {
        set_enabled(true);
        set_gpu_available(false);
        assert!(!enabled());
        assert_eq!(space(), 0.0);
        set_gpu_available(true);
        assert!(enabled());
        assert_eq!(space(), SPACE);
    }

    #[test]
    fn a_vessel_fills_from_empty_to_green_and_red() {
        let state = advance(None, targets(0.0, 1.0), 0.0);
        let (green, fill) = ends_at(&state, 0.0);
        assert_eq!((green, fill), (0.0, 0.0));
        let mid_at = DELAY + FILL * 0.5;
        let (green, fill) = ends_at(&state, mid_at);
        assert!(fill > 0.0 && fill < 1.0);
        assert!(green.abs() < 1e-4);
        let full = advance(Some(state), targets(0.0, 1.0), 2.0);
        let (green, fill) = ends_at(&full, 2.0);
        assert!((green).abs() < 1e-4);
        assert!((fill - 1.0).abs() < 1e-4);

        let green_state = advance(None, targets(1.0, 1.0), 0.0);
        let (green, fill) = ends_at(&green_state, 2.0);
        assert!((green - 1.0).abs() < 1e-4 && (fill - 1.0).abs() < 1e-4);
    }

    #[test]
    fn green_never_exceeds_fill_through_interrupted_transitions() {
        let mut state = advance(None, targets(0.0, 0.0), 0.0);
        let script = [
            (targets(1.0, 1.0), 0.1),
            (targets(0.0, 1.0), 0.3),
            (targets(0.5, 0.5), 0.55),
            (targets(1.0, 1.0), 0.7),
            (targets(0.25, 0.75), 0.9),
            (targets(0.75, 0.75), 1.1),
            (targets(0.0, 0.0), 1.3),
            (targets(0.33, 0.66), 1.5),
            (targets(1.0, 1.0), 1.7),
        ];
        for (target, at) in script {
            state = advance(Some(state), target, at);
            for step in 0..40 {
                let now = at + f64::from(step) * 0.025;
                let (green, fill) = ends_at(&state, now);
                assert!(
                    green <= fill + 1e-5,
                    "green {green} > fill {fill} at {now} for {target:?}"
                );
            }
        }
    }

    #[test]
    fn dir_follows_the_changed_segment() {
        // Empty -> green: +1.
        let mut state = advance(None, targets(1.0, 1.0), 0.0);
        assert_eq!(state.dir, 1.0);
        state = advance(Some(state), targets(1.0, 1.0), 3.0);
        assert_eq!(state.dir, 1.0, "empty -> green stays +1 on settle");

        // Empty -> red: stays +1 even once settled.
        let mut red = advance(None, targets(0.0, 1.0), 0.0);
        assert_eq!(red.dir, 1.0);
        red = advance(Some(red), targets(0.0, 1.0), 3.0);
        assert_eq!(red.dir, 1.0, "empty -> red stays +1 on settle");

        // Green -> red: -1 and stays -1 on settle.
        let mut to_red = advance(Some(state), targets(0.0, 1.0), 4.0);
        assert_eq!(to_red.dir, -1.0);
        to_red = advance(Some(to_red), targets(0.0, 1.0), 6.0);
        assert_eq!(to_red.dir, -1.0, "green -> red stays -1 on settle");

        // Red -> green: +1.
        let to_green = advance(Some(to_red), targets(1.0, 1.0), 7.0);
        assert_eq!(to_green.dir, 1.0, "red -> green is +1");

        // 1 green + 1 empty -> 2 red: -1.
        let half_green = advance(None, targets(0.5, 0.5), 10.0);
        let to_two_red = advance(Some(half_green), targets(0.0, 1.0), 11.0);
        assert_eq!(to_two_red.dir, -1.0, "1g+1e -> 2r is -1");

        // 1 green + 2 red -> 2 green + 1 empty: +1.
        let one_green_two_red = advance(None, targets(1.0 / 3.0, 1.0), 20.0);
        let to_two_green = advance(Some(one_green_two_red), targets(2.0 / 3.0, 2.0 / 3.0), 21.0);
        assert_eq!(to_two_green.dir, 1.0, "1g+2r -> 2g+1e is +1");

        // Failed row re-run: red drains (-1), then green fills (+1).
        let failed = advance(None, targets(0.0, 1.0), 30.0);
        let rerun = advance(Some(failed), targets(0.0, 0.0), 31.0);
        assert_eq!(rerun.dir, -1.0, "failed re-run draining is -1");
        let rerun_passed = advance(Some(rerun), targets(1.0, 1.0), 31.5);
        assert_eq!(rerun_passed.dir, 1.0, "failed re-run passing is +1");

        // Midway reversal: dir follows the new target.
        let filling = advance(None, targets(1.0, 1.0), 40.0);
        let draining_at = 40.0 + DELAY + FILL * 0.4;
        let reversed = advance(Some(filling), targets(0.2, 0.2), draining_at);
        let (green_now, _) = ends_at(&filling, draining_at);
        assert_eq!(
            reversed.dir,
            (0.2_f32 - green_now).signum(),
            "midway reversal follows the new target"
        );
        let refilled = advance(Some(reversed), targets(1.0, 1.0), draining_at + 0.1);
        assert_eq!(refilled.dir, 1.0, "reversing back up is +1");
    }

    #[test]
    fn flow_runs_while_moving_and_on_a_full_single_color() {
        let full_green = advance(None, targets(1.0, 1.0), 0.0);
        let moving = snapshot(full_green, 0.2, 0.0);
        assert!(moving.moving);
        assert_eq!(moving.flow_mode, 1.0, "filling full green flows +1");

        let settled_green = snapshot(full_green, 3.0, 0.0);
        assert!(!settled_green.moving);
        assert_eq!(settled_green.flow_mode, 1.0, "full green keeps flowing");

        let full_red = advance(None, targets(0.0, 1.0), 0.0);
        let settled_red = snapshot(full_red, 3.0, 0.0);
        assert!(!settled_red.moving);
        assert_eq!(settled_red.flow_mode, 1.0, "full red flows +1");

        let green_to_red = advance(Some(full_green), targets(0.0, 1.0), 4.0);
        let settled_green_to_red = snapshot(green_to_red, 6.0, 0.0);
        assert!(!settled_green_to_red.moving);
        assert_eq!(
            settled_green_to_red.flow_mode, -1.0,
            "full red reached from green flows -1"
        );

        let partial = advance(None, targets(1.0 / 3.0, 2.0 / 3.0), 0.0);
        let settled_partial = snapshot(partial, 3.0, 0.0);
        assert!(!settled_partial.moving);
        assert_eq!(
            settled_partial.flow_mode, 0.0,
            "settled green and red segments sway and simmer in place"
        );

        let partial_mid = snapshot(partial, 0.3, 0.0);
        assert!(partial_mid.moving);
        assert_eq!(partial_mid.flow_mode, 1.0, "moving partial fill flows +1");

        let draining = advance(Some(full_green), targets(0.0, 0.0), 4.0);
        let draining_mid = snapshot(draining, 4.2, 0.0);
        assert!(draining_mid.moving);
        assert_eq!(draining_mid.flow_mode, -1.0, "draining flows -1");
        let empty = snapshot(draining, 8.0, 0.0);
        assert_eq!(empty.flow_mode, 0.0, "an empty vessel is still");
        assert!(empty.is_empty());

        let empty_initial = advance(None, targets(0.0, 0.0), 0.0);
        assert_eq!(snapshot(empty_initial, 0.0, 0.0).flow_mode, 0.0);
    }

    #[test]
    fn a_same_color_level_move_never_jumps() {
        let full = advance(None, targets(1.0, 1.0), 0.0);
        let t0 = 3.0;
        assert!((ends_at(&full, t0).1 - 1.0).abs() < 1e-4);
        let to_half = advance(Some(full), targets(0.5, 0.5), t0);
        assert!((ends_at(&to_half, t0).1 - 1.0).abs() < 1e-4);
        let mut last = 1.0;
        for step in 1..=12 {
            let at = t0 + f64::from(step) * 0.05;
            let (green, fill) = ends_at(&to_half, at);
            assert!(fill <= last + 1e-5 && fill >= 0.5 - 1e-4, "{fill} at {at}");
            assert!(green <= fill + 1e-5);
            last = fill;
        }
        // Midway reversal continues from where it was.
        let mid_at = t0 + 0.3;
        let rejoined = advance(Some(to_half), targets(1.0, 1.0), mid_at);
        let before = ends_at(&to_half, mid_at);
        let after = ends_at(&rejoined, mid_at);
        assert!((before.0 - after.0).abs() < 1e-4);
        assert!((before.1 - after.1).abs() < 1e-4);
        assert_eq!(rejoined.dir, 1.0);
        let settled = ends_at(&rejoined, mid_at + 1.0);
        assert!((settled.0 - 1.0).abs() < 1e-4 && (settled.1 - 1.0).abs() < 1e-4);
    }

    #[test]
    fn frame_pacing_is_fast_with_liquid_slow_with_clear_liquid_alone_or_unfocused() {
        let slot = Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(300.0, SPACE));

        // Focused flowing vessel: FRAME.
        let flow_ctx = egui::Context::default();
        let flow_card = egui::Id::unique("vessel_flow_frames");
        for time in [1.0, 2.0, 3.0, 4.0, 5.0] {
            frame(&flow_ctx, flow_card, time, None, targets(1.0, 1.0), slot);
        }
        let (fill, delay) = frame(&flow_ctx, flow_card, 6.0, None, targets(1.0, 1.0), slot);
        assert!(fill > 0.99);
        assert_eq!(delay, FRAME, "focused full vessel flows at 60 fps");

        // Focused settled partial: sways and simmers -> FRAME.
        let calm_ctx = egui::Context::default();
        let calm_card = egui::Id::unique("vessel_calm_frames");
        for time in [1.0, 2.0, 3.0, 4.0, 5.0] {
            frame(
                &calm_ctx,
                calm_card,
                time,
                None,
                targets(1.0 / 3.0, 2.0 / 3.0),
                slot,
            );
        }
        let (fill, delay) = frame(
            &calm_ctx,
            calm_card,
            6.0,
            None,
            targets(1.0 / 3.0, 2.0 / 3.0),
            slot,
        );
        assert!((fill - 2.0 / 3.0).abs() < 1e-3);
        assert_eq!(
            delay, FRAME,
            "a focused settled segmented vessel sways and simmers at 60 fps"
        );

        // Unfocused flowing vessel: IDLE_FRAME.
        let unfocused_ctx = egui::Context::default();
        let unfocused_card = egui::Id::unique("vessel_unfocused");
        for time in [1.0, 2.0, 3.0, 4.0, 5.0] {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 400.0),
                )),
                time: Some(time),
                focused: false,
                ..Default::default()
            };
            let mut output = unfocused_ctx.run_ui(input, |ui| {
                let motion = motion(ui, unfocused_card, slot, targets(1.0, 1.0));
                paint(ui, slot, motion);
            });
            output.textures_delta.clear();
            if time == 5.0 {
                assert_eq!(
                    output.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
                    IDLE_FRAME,
                    "unfocused flowing vessel runs at ~30 fps"
                );
            }
        }

        // Clear liquid alone: IDLE_FRAME.
        let empty_ctx = egui::Context::default();
        let empty_card = egui::Id::unique("vessel_empty");
        for time in [1.0, 5.0] {
            frame(&empty_ctx, empty_card, time, None, targets(0.0, 0.0), slot);
        }
        assert_eq!(
            frame(&empty_ctx, empty_card, 6.0, None, targets(0.0, 0.0), slot).1,
            IDLE_FRAME
        );

        // Hidden: no frames.
        let hidden_ctx = egui::Context::default();
        let hidden_card = egui::Id::unique("vessel_hidden");
        let hidden = Rect::from_min_size(egui::pos2(10.0, 500.0), egui::vec2(300.0, SPACE));
        for time in [1.0, 5.0] {
            frame(
                &hidden_ctx,
                hidden_card,
                time,
                None,
                targets(1.0, 1.0),
                hidden,
            );
        }
        assert_eq!(
            frame(
                &hidden_ctx,
                hidden_card,
                6.0,
                None,
                targets(1.0, 1.0),
                hidden
            )
            .1,
            Duration::MAX
        );

        // Fresh: asks for a frame while it starts filling.
        let fresh_ctx = egui::Context::default();
        let fresh_card = egui::Id::unique("vessel_waiting");
        let (fresh_fill, fresh_delay) =
            frame(&fresh_ctx, fresh_card, 1.0, None, targets(1.0, 1.0), slot);
        assert_eq!(fresh_fill, 0.0);
        assert!(
            fresh_delay <= FRAME,
            "a fresh vessel asks for a frame: {fresh_delay:?}"
        );
    }

    #[test]
    fn paint_adds_one_callback_for_a_visible_vessel_and_none_when_hidden() {
        let slot = Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(300.0, SPACE));
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 400.0),
            )),
            time: Some(5.0),
            ..Default::default()
        };
        let visible_ctx = egui::Context::default();
        let mut output = visible_ctx.run_ui(input.clone(), |ui| {
            paint(ui, slot, test_motion(1.0, 1.0, 1.0));
        });
        output.textures_delta.clear();
        assert_eq!(
            callback_count(&output),
            1,
            "visible vessel queues a callback"
        );

        let hidden_ctx = egui::Context::default();
        let hidden = Rect::from_min_size(egui::pos2(10.0, 500.0), egui::vec2(300.0, SPACE));
        let mut output = hidden_ctx.run_ui(input, |ui| {
            paint(ui, hidden, test_motion(1.0, 1.0, 1.0));
        });
        output.textures_delta.clear();
        assert_eq!(callback_count(&output), 0, "hidden vessel queues nothing");
    }

    #[test]
    fn an_empty_vessel_draws_and_simmers_at_the_slow_pace() {
        let ctx = egui::Context::default();
        let slot = Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(300.0, SPACE));
        let mut last = None;
        for time in [1.0, 5.0, 6.0] {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 400.0),
                )),
                time: Some(time),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                paint(ui, slot, test_motion(0.0, 0.0, 0.0));
            });
            output.textures_delta.clear();
            assert_eq!(callback_count(&output), 1, "empty glass still draws");
            last = Some(output);
        }
        let output = last.expect("ran frames");
        assert_eq!(
            output.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
            IDLE_FRAME,
            "clear liquid alone moves at ~30 fps"
        );
    }

    #[test]
    fn red_to_empty_drains_then_leaves_only_clear_liquid() {
        let ctx = egui::Context::default();
        let card = egui::Id::unique("vessel_drain");
        let slot = Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(300.0, SPACE));
        for time in [0.0, 2.0] {
            frame(&ctx, card, time, None, targets(0.0, 1.0), slot);
        }
        let (fill, delay) = frame(&ctx, card, 2.1, None, targets(0.0, 0.0), slot);
        assert!(fill > 0.99);
        assert!(delay <= FRAME);
        let mut empty = false;
        for time in [2.3, 2.5, 2.8, 3.0, 3.2, 3.5, 4.0, 5.0] {
            let (fill, delay) = frame(&ctx, card, time, None, targets(0.0, 0.0), slot);
            if fill <= 0.001 {
                assert_eq!(
                    delay, IDLE_FRAME,
                    "a drained tube keeps only its clear liquid moving at {time}"
                );
                empty = true;
            }
        }
        assert!(empty, "the draining tube never became empty");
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
                let slot = Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(width, SPACE));
                for motion in [
                    test_motion(1.0, 1.0, 1.0),
                    test_motion(0.5, 1.0, -1.0),
                    test_motion(0.0, 0.0, 0.0),
                ] {
                    paint(ui, slot, motion);
                }
            });
            output.textures_delta.clear();
        }
    }
}
