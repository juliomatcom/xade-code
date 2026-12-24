//! Voice input as a composer shows it. The app owns the recording and the transcription
//! (`app/voice.rs`); a composer only reads what the shared `VoiceHub` says about its own window and
//! leaves requests in it, which the app takes on the next frame. The hub lives in the egui
//! context, like shared memory, so no composer needs the app.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::settings::keymap::{self, Action};
use crate::settings::theme;
use crate::ui::icons;
use crate::workspace::WindowKind;

use super::BUTTON_SIZE;

/// Loudness samples kept for the wave: the most recent ones are drawn. Enough to span a very wide
/// window (512 bars of 5 px are 2,560 px), so the wave always fills the strip.
pub const HISTORY: usize = 512;
/// Width of a wave bar and the gap after it.
const BAR_WIDTH: f32 = 3.0;
const BAR_GAP: f32 = 2.0;
/// Shortest a bar is drawn, so a quiet moment still shows a line.
const BAR_MIN: f32 = 2.0;
/// Radius of the recording dot, and the room it and the timer take before the wave.
const DOT_RADIUS: f32 = 4.0;
const SIDE_MARGIN: f32 = 8.0;
/// Size of the glyphs of the small buttons.
const GLYPH_SIZE: f32 = 16.0;
const MIC_SIZE: f32 = 18.0;
/// How often a drawn wave asks for a new frame.
const FRAME: Duration = Duration::from_millis(33);

/// What the app is doing with the microphone, for the whole app: there is one.
#[derive(Clone, Default)]
pub enum Phase {
    #[default]
    Idle,
    /// The microphone is opening for this window.
    Starting(WindowKind),
    Recording {
        owner: WindowKind,
        /// Smoothed loudness now, `0.0..=1.0`.
        level: f32,
        elapsed: Duration,
        /// Recent loudness, oldest first.
        history: VecDeque<f32>,
    },
    /// The recording is being turned into text.
    Converting(WindowKind),
}

impl std::fmt::Debug for Phase {
    /// Without the wave, which would fill a log line.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Phase::Idle => f.write_str("Idle"),
            Phase::Starting(owner) => f.debug_tuple("Starting").field(owner).finish(),
            Phase::Recording { owner, elapsed, .. } => f
                .debug_struct("Recording")
                .field("owner", owner)
                .field("elapsed", elapsed)
                .finish_non_exhaustive(),
            Phase::Converting(owner) => f.debug_tuple("Converting").field(owner).finish(),
        }
    }
}

impl Phase {
    /// The window using the microphone, if any.
    pub fn owner(&self) -> Option<WindowKind> {
        match self {
            Phase::Idle => None,
            Phase::Starting(owner) | Phase::Converting(owner) => Some(*owner),
            Phase::Recording { owner, .. } => Some(*owner),
        }
    }
}

/// What a composer asks of the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Start recording for this window.
    Start(WindowKind),
    /// End the recording and transcribe it.
    Stop,
    /// Throw the recording away, or give up on the transcription.
    Cancel,
    /// Transcribe this window's last recording again.
    Retry(WindowKind),
    /// This window sent its message: its kept recording is no longer wanted.
    Forget(WindowKind),
}

#[derive(Default)]
pub struct HubState {
    pub phase: Phase,
    /// The window whose last recording is kept after a failed transcription.
    pub retry: Option<WindowKind>,
    /// The setup dialog's microphone test holds the microphone.
    pub testing: bool,
    requests: Vec<Request>,
}

impl HubState {
    pub fn take_requests(&mut self) -> Vec<Request> {
        std::mem::take(&mut self.requests)
    }
}

/// The state composers and the app share.
#[derive(Clone, Default)]
pub struct VoiceHub(Arc<Mutex<HubState>>);

fn context_id() -> egui::Id {
    egui::Id::NULL.with("voice_hub")
}

impl VoiceHub {
    /// Puts a hub in `ctx`: from then on composers show the microphone.
    pub fn install(ctx: &egui::Context) -> Self {
        let hub = Self::default();
        ctx.data_mut(|d| d.insert_temp(context_id(), hub.clone()));
        hub
    }

    /// The hub of `ctx`; none in a context without the app (a composer alone shows no microphone).
    pub fn active(ctx: &egui::Context) -> Option<Self> {
        ctx.data(|d| d.get_temp::<Self>(context_id()))
    }

    pub fn lock(&self) -> MutexGuard<'_, HubState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Leaves `request` for the app and wakes it.
pub fn request(ctx: &egui::Context, request: Request) {
    if let Some(hub) = VoiceHub::active(ctx) {
        hub.lock().requests.push(request);
        ctx.request_repaint();
    }
}

/// What voice input is doing in one window.
#[derive(Clone, PartialEq, Debug)]
pub enum State {
    Idle,
    /// Recording, or about to (`starting`: the microphone is still opening).
    Recording {
        starting: bool,
        level: f32,
        elapsed: Duration,
        history: Vec<f32>,
    },
    Converting,
}

/// One window's view of voice input.
#[derive(Clone, PartialEq, Debug)]
pub struct Slot {
    /// The app has voice input, so the microphone button is offered.
    pub installed: bool,
    pub state: State,
    /// A failed recording of this window is kept: Retry is offered.
    pub retry: bool,
    /// Another window is using the microphone.
    pub blocked: bool,
}

impl Slot {
    /// Recording or converting: the input and the buttons are the voice row's.
    pub fn active(&self) -> bool {
        self.state != State::Idle
    }

    /// Whether the voice row shows Stop (a recording that has begun).
    pub fn can_stop(&self) -> bool {
        matches!(
            self.state,
            State::Recording {
                starting: false,
                ..
            }
        )
    }
}

/// `owner`'s view, read from the hub.
pub fn slot(ctx: &egui::Context, owner: WindowKind) -> Slot {
    let Some(hub) = VoiceHub::active(ctx) else {
        return Slot {
            installed: false,
            state: State::Idle,
            retry: false,
            blocked: false,
        };
    };
    let hub = hub.lock();
    let mine = hub.phase.owner() == Some(owner);
    let state = match (&hub.phase, mine) {
        (Phase::Starting(_), true) => State::Recording {
            starting: true,
            level: 0.0,
            elapsed: Duration::ZERO,
            history: Vec::new(),
        },
        (
            Phase::Recording {
                level,
                elapsed,
                history,
                ..
            },
            true,
        ) => State::Recording {
            starting: false,
            level: *level,
            elapsed: *elapsed,
            history: history.iter().copied().collect(),
        },
        (Phase::Converting(_), true) => State::Converting,
        _ => State::Idle,
    };
    Slot {
        installed: true,
        state,
        retry: hub.retry == Some(owner) && hub.phase.owner().is_none(),
        blocked: (hub.phase.owner().is_some() && !mine) || hub.testing,
    }
}

/// Esc gives up on the recording or the transcription of an active slot.
pub fn take_escape(ui: &egui::Ui, slot: &Slot) -> bool {
    if !slot.active() {
        return false;
    }
    let pressed = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    if pressed {
        request(ui.ctx(), Request::Cancel);
    }
    pressed
}

/// `0:08`.
pub fn clock(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// The heights, `0.0..=1.0`, of the `n` bars a strip draws, oldest first: the last `n` samples,
/// right-aligned, with the quietest height before the first sample.
pub fn bar_levels(history: &[f32], n: usize) -> Vec<f32> {
    let recent = &history[history.len().saturating_sub(n)..];
    let mut levels = vec![0.0; n - recent.len()];
    levels.extend(recent.iter().map(|l| l.clamp(0.0, 1.0)));
    levels
}

/// How many bars fit in `width`.
pub fn bar_count(width: f32) -> usize {
    ((width + BAR_GAP) / (BAR_WIDTH + BAR_GAP)).floor().max(0.0) as usize
}

fn paint_bars(painter: &egui::Painter, rect: egui::Rect, levels: &[f32], color: egui::Color32) {
    let mut x = rect.left();
    for level in levels {
        let h = (level * rect.height()).clamp(BAR_MIN, rect.height());
        let bar = egui::Rect::from_center_size(
            egui::pos2(x + BAR_WIDTH / 2.0, rect.center().y),
            egui::vec2(BAR_WIDTH, h),
        );
        painter.rect_filled(bar, 0.0, color);
        x += BAR_WIDTH + BAR_GAP;
    }
}

/// Where the input box's text would be: while recording a red dot, the time and the live wave;
/// while converting a moving wave and what is happening. `size` is the room the input had.
pub fn panel(ui: &mut egui::Ui, size: egui::Vec2, slot: &Slot) {
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    ui.ctx().request_repaint_after(FRAME);
    let painter = ui.painter_at(rect);
    let font = egui::TextStyle::Body.resolve(ui.style());
    let mid = rect.center().y;
    let left = rect.left() + SIDE_MARGIN;
    let wave_height = (rect.height() - 8.0).max(BAR_MIN);
    let after = |x: f32| {
        egui::Rect::from_min_max(
            egui::pos2(x, mid - wave_height / 2.0),
            egui::pos2(rect.right() - SIDE_MARGIN, mid + wave_height / 2.0),
        )
    };
    match &slot.state {
        State::Recording { starting: true, .. } => {
            painter.text(
                egui::pos2(left, mid),
                egui::Align2::LEFT_CENTER,
                crate::i18n::t().voice.opening,
                font,
                theme::text_muted(),
            );
        }
        State::Recording {
            elapsed, history, ..
        } => {
            painter.circle_filled(
                egui::pos2(left + DOT_RADIUS, mid),
                DOT_RADIUS,
                theme::indicator_danger(),
            );
            let text = painter.text(
                egui::pos2(left + 2.0 * DOT_RADIUS + SIDE_MARGIN, mid),
                egui::Align2::LEFT_CENTER,
                clock(*elapsed),
                font,
                theme::text(),
            );
            let wave = after(text.right() + SIDE_MARGIN);
            let levels = bar_levels(history, bar_count(wave.width()));
            paint_bars(&painter, wave, &levels, theme::accent());
        }
        State::Converting => {
            let label = painter.text(
                egui::pos2(left, mid),
                egui::Align2::LEFT_CENTER,
                crate::i18n::t().voice.transcribing,
                font,
                theme::text_muted(),
            );
            let wave = after(label.right() + SIDE_MARGIN);
            let time = ui.input(|i| i.time) as f32;
            let levels: Vec<f32> = (0..bar_count(wave.width()))
                .map(|i| 0.18 + 0.12 * (time * 5.0 + i as f32 * 0.45).sin())
                .collect();
            paint_bars(&painter, wave, &levels, theme::text_muted());
        }
        State::Idle => {}
    }
}

fn with_shortcut(name: &str, action: Action) -> String {
    let key = keymap::shortcut_text(action);
    if key.is_empty() {
        name.to_string()
    } else {
        format!("{name} ({key})")
    }
}

/// A square control of the composer's button height with `glyph` painted in `color`.
fn glyph_button(
    ui: &mut egui::Ui,
    button: egui::Button<'_>,
    enabled: bool,
    glyph: &str,
    size: f32,
    color: impl FnOnce(&egui::Response, &egui::Ui) -> egui::Color32,
    name: &str,
) -> egui::Response {
    let resp = ui.add_enabled(enabled, button.min_size(egui::Vec2::splat(BUTTON_SIZE)));
    let color = color(&resp, ui);
    crate::ui::controls::paint_centered_glyph(ui, resp.rect, glyph, size, color);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    resp
}

/// The button an empty composer shows in Send's place.
pub fn mic_button(ui: &mut egui::Ui, enabled: bool) -> egui::Response {
    let name = crate::i18n::t().voice.mic_tip;
    glyph_button(
        ui,
        crate::ui::controls::primary_button("")
            .corner_radius(egui::CornerRadius::same(theme::BUTTON_RADIUS)),
        enabled,
        icons::MIC,
        MIC_SIZE,
        |_, _| theme::on_accent(),
        name,
    )
    .on_hover_text(with_shortcut(name, Action::ToggleVoice))
}

/// Ends the recording and transcribes it: a filled button with a check mark.
pub fn stop_recording_button(ui: &mut egui::Ui, enabled: bool) -> egui::Response {
    let name = crate::i18n::t().voice.stop_tip;
    glyph_button(
        ui,
        crate::ui::controls::primary_button(""),
        enabled,
        icons::APPROVE,
        GLYPH_SIZE,
        |_, _| theme::on_accent(),
        name,
    )
    .on_hover_text(with_shortcut(name, Action::ToggleVoice))
}

fn plain_color(resp: &egui::Response, ui: &egui::Ui) -> egui::Color32 {
    ui.style().interact(resp).fg_stroke.color
}

/// The × that discards a recording or gives up on a transcription; `name` says which.
pub fn close_button(ui: &mut egui::Ui, name: &str) -> egui::Response {
    glyph_button(
        ui,
        egui::Button::new(""),
        true,
        icons::CLOSE,
        GLYPH_SIZE,
        plain_color,
        name,
    )
    .on_hover_text(name)
}

/// Transcribes the last recording again.
pub fn retry_button(ui: &mut egui::Ui) -> egui::Response {
    let name = crate::i18n::t().voice.retry_tip;
    glyph_button(
        ui,
        egui::Button::new(""),
        true,
        icons::RETRY,
        GLYPH_SIZE,
        plain_color,
        name,
    )
    .on_hover_text(name)
}

/// The buttons of an active slot, added right to left: Stop (once the recording has begun) and ×.
pub fn active_buttons(ui: &mut egui::Ui, slot: &Slot) {
    let t = &crate::i18n::t().voice;
    match slot.state {
        State::Recording { .. } => {
            if stop_recording_button(ui, slot.can_stop()).clicked() {
                request(ui.ctx(), Request::Stop);
            }
            if close_button(ui, t.discard_tip).clicked() {
                request(ui.ctx(), Request::Cancel);
            }
        }
        State::Converting => {
            if close_button(ui, t.cancel_tip).clicked() {
                request(ui.ctx(), Request::Cancel);
            }
        }
        State::Idle => {}
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn owner(n: u128) -> WindowKind {
        WindowKind::Session(xade_core::SessionId(uuid::Uuid::from_u128(n)))
    }

    #[test]
    fn the_clock_reads_minutes_and_seconds() {
        assert_eq!(clock(Duration::from_millis(8_400)), "0:08");
        assert_eq!(clock(Duration::from_secs(61)), "1:01");
        assert_eq!(clock(Duration::from_secs(300)), "5:00");
    }

    #[test]
    fn bars_show_the_latest_samples_right_aligned() {
        assert_eq!(bar_levels(&[0.5, 0.9], 4), [0.0, 0.0, 0.5, 0.9]);
        assert_eq!(bar_levels(&[0.1, 0.2, 0.3, 0.4], 2), [0.3, 0.4]);
        assert_eq!(bar_levels(&[2.0, -1.0], 2), [1.0, 0.0]);
        assert!(bar_levels(&[0.5], 0).is_empty());
        // A full history fills even a very wide strip: no empty bars on the left.
        assert_eq!(HISTORY, 512);
        let wide = bar_levels(&[0.5; HISTORY], bar_count(1200.0));
        assert_eq!(wide.len(), bar_count(1200.0));
        assert!(wide.iter().all(|l| *l == 0.5), "leading zeros in {wide:?}");
        assert_eq!(bar_count(8.0), 2);
        assert_eq!(bar_count(0.0), 0);
        assert_eq!(bar_count(-5.0), 0);
    }

    #[test]
    fn without_a_hub_a_composer_has_no_microphone() {
        let ctx = egui::Context::default();
        let slot = slot(&ctx, owner(1));
        assert!(!slot.installed);
        assert!(!slot.active() && !slot.retry && !slot.blocked);
        // A request goes nowhere, and nothing panics.
        request(&ctx, Request::Stop);
    }

    #[test]
    fn a_slot_reads_only_its_own_windows_phase() {
        let ctx = egui::Context::default();
        let hub = VoiceHub::install(&ctx);
        let (mine, other) = (owner(1), owner(2));
        assert_eq!(slot(&ctx, mine).state, State::Idle);
        hub.lock().phase = Phase::Starting(mine);
        let starting = slot(&ctx, mine);
        assert!(
            starting.active() && !starting.can_stop(),
            "Stop waits for the microphone"
        );
        assert!(slot(&ctx, other).blocked && !slot(&ctx, other).active());
        hub.lock().phase = Phase::Recording {
            owner: mine,
            level: 0.4,
            elapsed: Duration::from_secs(3),
            history: VecDeque::from([0.1, 0.4]),
        };
        let recording = slot(&ctx, mine);
        assert!(recording.can_stop());
        assert_eq!(
            recording.state,
            State::Recording {
                starting: false,
                level: 0.4,
                elapsed: Duration::from_secs(3),
                history: vec![0.1, 0.4]
            }
        );
        hub.lock().phase = Phase::Converting(mine);
        assert_eq!(slot(&ctx, mine).state, State::Converting);
        assert_eq!(slot(&ctx, other).state, State::Idle);
        hub.lock().phase = Phase::Idle;
        hub.lock().retry = Some(mine);
        assert!(slot(&ctx, mine).retry && !slot(&ctx, other).retry);
        // A recording in progress hides Retry: it is replaced by the new one.
        hub.lock().phase = Phase::Converting(other);
        assert!(!slot(&ctx, mine).retry);
    }

    #[test]
    fn requests_are_queued_for_the_app_in_order() {
        let ctx = egui::Context::default();
        let hub = VoiceHub::install(&ctx);
        request(&ctx, Request::Start(owner(1)));
        request(&ctx, Request::Stop);
        assert_eq!(
            hub.lock().take_requests(),
            [Request::Start(owner(1)), Request::Stop]
        );
        assert!(hub.lock().take_requests().is_empty());
    }

    /// One settled frame of `add`, with the hub installed.
    fn frame(ctx: &egui::Context, events: Vec<egui::Event>, add: &mut dyn FnMut(&mut egui::Ui)) {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(500.0, 200.0),
            )),
            events,
            ..Default::default()
        };
        ctx.run_ui(raw, |ui| add(ui)).drop_without_applying_deltas();
    }

    #[test]
    fn the_panel_draws_a_recording_and_a_conversion() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let recording = Slot {
            installed: true,
            state: State::Recording {
                starting: false,
                level: 0.5,
                elapsed: Duration::from_secs(8),
                history: vec![0.2; 20],
            },
            retry: false,
            blocked: false,
        };
        let converting = Slot {
            state: State::Converting,
            ..recording.clone()
        };
        let opening = Slot {
            state: State::Recording {
                starting: true,
                level: 0.0,
                elapsed: Duration::ZERO,
                history: vec![],
            },
            ..recording.clone()
        };
        for slot in [&recording, &converting, &opening] {
            for _ in 0..2 {
                frame(&ctx, vec![], &mut |ui| {
                    panel(ui, egui::vec2(400.0, 40.0), slot);
                    assert!((ui.min_rect().height() - 40.0).abs() < 1.0);
                });
            }
        }
    }

    #[test]
    fn the_buttons_have_accessible_names_and_post_requests() {
        use egui_kittest::kittest::Queryable;
        let recording = Slot {
            installed: true,
            state: State::Recording {
                starting: false,
                level: 0.0,
                elapsed: Duration::ZERO,
                history: vec![],
            },
            retry: false,
            blocked: false,
        };
        let converting = Slot {
            state: State::Converting,
            ..recording.clone()
        };
        let t = &crate::i18n::t().voice;
        let mut harness = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| {
                crate::settings::theme::apply(ctx);
                VoiceHub::install(ctx);
            })
            .build_ui(|ui| {
                active_buttons(ui, &recording);
                active_buttons(ui, &converting);
                mic_button(ui, true);
                retry_button(ui);
            });
        let hub = VoiceHub::active(&harness.ctx).unwrap();
        harness.step();
        for name in [
            t.stop_tip,
            t.discard_tip,
            t.cancel_tip,
            t.mic_tip,
            t.retry_tip,
        ] {
            assert!(harness.query_by_label(name).is_some(), "{name}");
        }
        assert!(hub.lock().take_requests().is_empty(), "nothing was clicked");
        harness.get_by_label(t.stop_tip).click();
        harness.step();
        harness.get_by_label(t.cancel_tip).click();
        harness.step();
        assert_eq!(hub.lock().take_requests(), [Request::Stop, Request::Cancel]);
        // The × of a recording discards it.
        harness.get_by_label(t.discard_tip).click();
        harness.step();
        assert_eq!(hub.lock().take_requests(), [Request::Cancel]);
    }

    #[test]
    fn escape_cancels_only_an_active_slot() {
        let ctx = egui::Context::default();
        let hub = VoiceHub::install(&ctx);
        let esc = || {
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]
        };
        let mut slot = slot(&ctx, owner(1));
        let mut taken = false;
        frame(&ctx, esc(), &mut |ui| taken = take_escape(ui, &slot));
        assert!(!taken && hub.lock().take_requests().is_empty());
        slot.state = State::Converting;
        frame(&ctx, esc(), &mut |ui| taken = take_escape(ui, &slot));
        assert!(taken);
        assert_eq!(hub.lock().take_requests(), [Request::Cancel]);
    }
}
