//! The crystal vessel at the bottom of a result card's first row: a faceted tube of glass that
//! fills with green liquid when the card's checks passed and red when one failed, stays half full
//! while a check is in progress, and stays empty otherwise. It flows continuously while the card is
//! visible, open or closed; empty or hidden vessels cost no frames.

use std::cell::Cell;
use std::time::Duration;

use eframe::egui::{self, Color32, Rect};
use xade_proof::CheckStatus;

use crate::settings::theme;

mod gpu;

/// Target frame pacing for a visible flowing vessel while the window is focused (60 fps).
const FRAME: Duration = Duration::from_millis(15);
/// Target frame pacing while the window is unfocused (about 30 fps).
const IDLE_FRAME: Duration = Duration::from_millis(33);
/// The height the card's vessel takes under its first row, the gap around it included.
const SPACE: f32 = 14.0;
/// The narrowest vessel that asks for frames; below it the tube has no body to animate.
const MIN_WIDTH: f32 = 14.0;
/// Seconds before the first fill starts, and the full fill duration.
const DELAY: f64 = 0.12;
const FILL: f64 = 0.85;
/// Shortest transition between fill levels.
const MIN_FILL: f64 = 0.35;
/// Seconds for one color to mix across the tube to another.
const MIX: f64 = 1.2;

thread_local! {
    /// Per thread, which is the UI's: row height estimates have no context to read it from.
    static ENABLED: Cell<bool> = const { Cell::new(true) };
    /// Whether this window can run the vessel's GPU shader.
    static GPU_AVAILABLE: Cell<bool> = const { Cell::new(true) };
}

/// Sets whether result cards have their crystal vessel (`checks_vessels`, on by default).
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
}

impl Motion {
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

fn shaded(color: Color32, shade: f32) -> Color32 {
    if shade > 0.0 {
        color.lerp_to_gamma(Color32::WHITE, shade)
    } else {
        color.lerp_to_gamma(Color32::BLACK, -shade)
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

fn snapshot(state: FillState, now: f64, hover: f32) -> Motion {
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
    snapshot(state, now, hover)
}

/// Draws the card's vessel in `slot`.
pub(crate) fn paint(ui: &egui::Ui, slot: Rect, motion: Motion) {
    if !ui.is_rect_visible(slot) {
        return;
    }
    gpu::paint(ui, slot, motion);
    if slot.width() <= MIN_WIDTH || motion.is_empty() {
        return;
    }
    let frame = if ui.input(|i| i.focused) {
        FRAME
    } else {
        IDLE_FRAME
    };
    ui.ctx().request_repaint_after(frame);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_motion(status: CheckStatus, level: f32, hover: f32) -> Motion {
        Motion {
            status,
            prev_status: None,
            level,
            target: level,
            moving: false,
            flow_in: 1.0,
            mix_t: 0.0,
            hover,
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

    fn rgba(color: Color32) -> [f32; 4] {
        let [r, g, b, a] = color.to_srgba_unmultiplied();
        [
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
            f32::from(a) / 255.0,
        ]
    }

    fn mix_color(from: [f32; 4], to: [f32; 4], t: f32) -> [f32; 4] {
        std::array::from_fn(|i| from[i] + (to[i] - from[i]) * t)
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
            let motion = snapshot(to_half, at, 0.0);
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
        let slot = Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(300.0, SPACE));
        for time in [1.0, 2.0, 3.0, 4.0] {
            frame(&ctx, card, time, None, CheckStatus::Passed, false, slot);
        }
        let (level, delay) = frame(&ctx, card, 5.0, None, CheckStatus::Passed, false, slot);
        assert!(level > 0.99);
        assert_eq!(delay, FRAME, "filled visible vessel runs at 60 fps");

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
            hover_delay <= FRAME,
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
        assert_eq!(half_delay, FRAME, "a settled half tube runs at 60 fps");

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
        let hidden = Rect::from_min_size(egui::pos2(10.0, 500.0), egui::vec2(300.0, SPACE));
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
            fresh_delay <= FRAME,
            "a fresh vessel asks for a frame: {fresh_delay:?}"
        );
    }

    #[test]
    fn an_unfocused_window_asks_for_slower_frames() {
        let ctx = egui::Context::default();
        let card = egui::Id::unique("vessel_unfocused");
        let slot = Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(300.0, SPACE));
        let mut delay = Duration::MAX;
        for time in [1.0, 2.0, 3.0, 4.0, 5.0] {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(400.0, 400.0),
                )),
                time: Some(time),
                focused: false,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let motion = motion(ui, card, slot, CheckStatus::Passed, false);
                paint(ui, slot, motion);
            });
            output.textures_delta.clear();
            delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        }
        assert_eq!(
            delay, IDLE_FRAME,
            "unfocused settled vessel runs at ~30 fps"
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
            paint(ui, slot, test_motion(CheckStatus::Passed, 1.0, 0.0));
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
            paint(ui, hidden, test_motion(CheckStatus::Passed, 1.0, 0.0));
        });
        output.textures_delta.clear();
        assert_eq!(callback_count(&output), 0, "hidden vessel queues nothing");
    }

    #[test]
    fn an_empty_vessel_adds_a_callback_and_requests_no_repaint() {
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
                paint(ui, slot, test_motion(CheckStatus::NotRun, 0.0, 0.0));
            });
            output.textures_delta.clear();
            assert_eq!(callback_count(&output), 1, "empty glass still draws");
            last = Some(output);
        }
        let output = last.expect("ran frames");
        assert_eq!(
            output.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
            Duration::MAX,
            "an empty vessel asks for no frames"
        );
    }

    #[test]
    fn a_color_mix_moves_from_the_old_color_to_the_new() {
        let red_full = steady(CheckStatus::Failed, false, 3.0);
        let t0 = 3.0;
        let mixing = advance(Some(red_full), CheckStatus::Passed, false, t0);
        assert_eq!(mixing.status, CheckStatus::Passed);
        assert_eq!(mixing.prev_status, Some(CheckStatus::Failed));
        assert!((current_level(&mixing, t0) - 1.0).abs() < 1e-4);
        let red = rgba(color_for(CheckStatus::Failed).unwrap());
        let green = rgba(color_for(CheckStatus::Passed).unwrap());
        let motion = snapshot(mixing, t0, 0.0);
        assert!(motion.mix_t.abs() < 1e-6);
        assert_eq!(gpu::color_pair(&motion), (red, green));
        let mid = snapshot(mixing, t0 + MIX * 0.5, 0.0);
        assert!((mid.mix_t - 0.5).abs() < 1e-3);
        assert_eq!(gpu::color_pair(&mid), (red, green));
        let done = advance(Some(mixing), CheckStatus::Passed, false, t0 + MIX + 0.01);
        assert_eq!(done.prev_status, None);
        assert_eq!(done.status, CheckStatus::Passed);
        let settled = snapshot(done, t0 + MIX + 0.01, 0.0);
        assert_eq!(settled.mix_t, 0.0);
        assert_eq!(gpu::color_pair(&settled), (green, green));
    }

    #[test]
    fn red_full_to_green_half_changes_level_and_color_without_a_jump() {
        let red_full = steady(CheckStatus::Failed, false, 3.0);
        let t0 = 4.0;
        let before = current_level(&red_full, t0);
        let mixing = advance(Some(red_full), CheckStatus::Passed, true, t0);
        assert!((current_level(&mixing, t0) - before).abs() < 1e-4);
        let motion0 = snapshot(mixing, t0, 0.0);
        assert_eq!(motion0.status, CheckStatus::Passed);
        assert_eq!(motion0.prev_status, Some(CheckStatus::Failed));
        let red = rgba(color_for(CheckStatus::Failed).unwrap());
        let green = rgba(color_for(CheckStatus::Passed).unwrap());
        assert_eq!(gpu::color_pair(&motion0), (red, green));
        let end_at = t0 + MIX + 0.01;
        let end = advance(Some(mixing), CheckStatus::Passed, true, end_at);
        assert!((current_level(&end, end_at) - 0.5).abs() < 1e-4);
        let motion1 = snapshot(end, end_at, 0.0);
        assert_eq!(motion1.prev_status, None);
        assert_eq!(gpu::color_pair(&motion1), (green, green));
    }

    #[test]
    fn a_flip_back_during_a_mix_stays_continuous_and_ends_in_the_last_color() {
        let red_full = steady(CheckStatus::Failed, false, 3.0);
        let t0 = 3.0;
        let first = advance(Some(red_full), CheckStatus::Passed, false, t0);
        let flip_at = t0 + MIX * 0.4;
        let held = advance(Some(first), CheckStatus::Failed, false, flip_at);
        assert_eq!(held.status, CheckStatus::Passed);
        assert_eq!(held.prev_status, Some(CheckStatus::Failed));
        let before_end = snapshot(held, t0 + MIX, 0.0);
        let end = advance(Some(held), CheckStatus::Failed, false, t0 + MIX);
        assert_eq!(end.status, CheckStatus::Failed);
        assert_eq!(end.prev_status, Some(CheckStatus::Passed));
        let after = snapshot(end, t0 + MIX, 0.0);
        let (from_before, to_before) = gpu::color_pair(&before_end);
        let (from_after, to_after) = gpu::color_pair(&after);
        let screen_before = mix_color(from_before, to_before, before_end.mix_t);
        let screen_after = mix_color(from_after, to_after, after.mix_t);
        for i in 0..4 {
            assert!(
                (screen_before[i] - screen_after[i]).abs() < 1e-6,
                "color jumped at the flip: {screen_before:?} -> {screen_after:?}"
            );
        }
        assert_eq!((to_before, from_before), (from_after, to_after));
        let finished = advance(Some(end), CheckStatus::Failed, false, t0 + MIX * 2.0 + 0.01);
        assert_eq!(finished.status, CheckStatus::Failed);
        assert_eq!(finished.prev_status, None);
        let motion = snapshot(finished, t0 + MIX * 2.0 + 0.01, 0.0);
        let red = rgba(color_for(CheckStatus::Failed).unwrap());
        assert_eq!(gpu::color_pair(&motion), (red, red));
    }

    #[test]
    fn red_to_empty_during_a_mix_drains_then_requests_no_frames() {
        let ctx = egui::Context::default();
        let card = egui::Id::unique("vessel_drain");
        let slot = Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(300.0, SPACE));
        for time in [0.0, 2.0] {
            frame(&ctx, card, time, None, CheckStatus::Failed, false, slot);
        }
        // Start a red -> green mix.
        let (level, delay) = frame(&ctx, card, 2.1, None, CheckStatus::Passed, false, slot);
        assert!(level > 0.99);
        assert!(delay <= FRAME);
        // Wanted empty during the mix: starts draining immediately.
        let (level, delay) = frame(&ctx, card, 2.2, None, CheckStatus::NotRun, false, slot);
        assert!(level > 0.9);
        assert!(delay <= FRAME);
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
        let slot = Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(300.0, SPACE));
        for time in [0.0, 2.0, 3.0] {
            frame(&ctx, card, time, None, CheckStatus::Failed, false, slot);
        }
        let (_, delay) = frame(&ctx, card, 3.1, None, CheckStatus::Passed, false, slot);
        assert!(
            delay <= FRAME,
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
        assert!(delay <= FRAME, "mid-mix asks for fast frames: {delay:?}");
        let (_, delay) = frame(
            &ctx,
            card,
            3.1 + MIX + 0.2,
            None,
            CheckStatus::Passed,
            false,
            slot,
        );
        assert_eq!(
            delay, FRAME,
            "after the mix the visible tube stays at 60 fps"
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
                let slot = Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(width, SPACE));
                for status in [CheckStatus::Failed, CheckStatus::Passed] {
                    let motion = snapshot(advance(None, status, false, 0.0), 10.0, 1.0);
                    paint(ui, slot, motion);
                }
            });
            output.textures_delta.clear();
        }
    }
}
