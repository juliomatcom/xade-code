//! Shader cards: cached WGSL validation, one live sandbox worker at a time, inline viewport,
//! pointer focus/Esc and native slider controls.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Color32, ColorImage, RichText, Stroke, StrokeKind, TextureHandle, TextureOptions};
use egui_commonmark::CommonMarkCache;
use xade_core::{MultiSessionId, SessionId};
use xade_sandbox::{
    prepare_shader, FrameUpdate, Hello, SandboxError, SandboxWorker, ShaderProgram,
    WorkerErrorKind, WorkerEvent, WorkerFrame, MAX_FRAME_DT,
};

use crate::chat::rich::blocks::format_bytes;
use crate::chat::rich::tool_card::fenced;
use crate::settings::theme;
use crate::ui::controls;
use crate::ui::selection_menu::start_paragraph;

const CARD_MARGIN_X: f32 = 12.0;
const CARD_MARGIN_Y: f32 = 10.0;
/// Keeps a whole card (640x360 view, header, sliders) on screen in a laptop-size window.
const MAX_DISPLAY_W: f32 = 640.0;
const SLIDER_W: f32 = 96.0;
const MAX_RENDER_W: u32 = 1280;
const MAX_RENDER_H: u32 = 720;
const LOW_RENDER_W: u32 = 640;
const LOW_RENDER_H: u32 = 360;
const SLOW_FRAME_MS: f32 = 33.3;
const SLOW_STREAK: u32 = 5;
const LOW_SAMPLE_FRAMES: u32 = 5;
/// Frames ignored after a resolution change (driver compilation and new buffers).
const SIZE_CHANGE_WARMUP: u32 = 2;
/// Low resolution must be at least 15% faster than high to keep it.
const MEANINGFUL_GAIN: f32 = 0.85;
/// At most one frame request per this interval (60 Hz).
const FRAME_INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / 60);
const SOURCE_FENCE: &str = "~~~~~~~~";
/// Longest shader error a Fix draft quotes to the model.
const MAX_FIX_ERROR_CHARS: usize = 2000;
/// Longest source line a timeout's Fix draft quotes to tell the shader apart.
const MAX_FIX_LINE_CHARS: usize = 120;

/// Which window owns a shader card, so closing it stops the worker.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ShaderOwner {
    #[default]
    None,
    Session(SessionId),
    Multi(MultiSessionId),
}

/// A click on a shader card's Fix or Capture button, drained by the app after the frame.
#[derive(Clone, Debug)]
pub enum ShaderAction {
    /// Draft a fix request for a fixable shader error into the composer.
    Fix {
        owner: ShaderOwner,
        title: String,
        error: String,
    },
    /// Save the last rendered frame and attach it as a PNG mention.
    Capture {
        owner: ShaderOwner,
        image: Arc<ColorImage>,
    },
}

/// All shader runtime/UI state, owned by `App` (inside its shared `MediaCache`).
#[derive(Default)]
pub struct ShaderHost {
    inner: RefCell<HostInner>,
}

#[derive(Default)]
struct HostInner {
    /// `prepare_shader` results by block source hash; each hash is parsed at most once.
    programs: HashMap<u64, Result<Arc<ShaderProgram>, String>>,
    /// Live card state keyed by the message block (session + message id + block index).
    cards: HashMap<egui::Id, CardState>,
    /// The one card whose worker is live.
    active: Option<egui::Id>,
    /// The one focused viewport.
    focus: Option<egui::Id>,
    focus_rect: Option<egui::Rect>,
    /// Fix/Capture clicks from the latest frame, drained by the app.
    actions: Vec<ShaderAction>,
    /// Replaces `child_executable()` when set (tests point at the app binary).
    sandbox_exe: Option<PathBuf>,
    #[cfg(test)]
    test_spawn: Option<Box<dyn FnMut() -> Result<WorkerHandle, SandboxError>>>,
}

/// A worker failure stored only on the card (never in the transcript or store).
#[derive(Clone, Debug)]
enum CardError {
    /// Shader compile/runtime errors are shown in full, without a Details toggle.
    Shader(String),
    /// Other failures show one short sentence with the raw error behind Details.
    Worker {
        kind: WorkerErrorKind,
        message: String,
    },
}

enum WorkerHandle {
    Real(SandboxWorker),
    #[cfg(test)]
    Fake(FakeWorker),
}

impl WorkerHandle {
    fn events(&self) -> &Receiver<WorkerEvent> {
        match self {
            Self::Real(worker) => worker.events(),
            #[cfg(test)]
            Self::Fake(worker) => &worker.events,
        }
    }

    fn take_frame(&self) -> Option<WorkerFrame> {
        match self {
            Self::Real(worker) => worker.take_frame(),
            #[cfg(test)]
            Self::Fake(worker) => worker.take_frame(),
        }
    }

    fn request_frame(&self, update: FrameUpdate) {
        match self {
            Self::Real(worker) => worker.request_frame(update),
            #[cfg(test)]
            Self::Fake(worker) => worker.request_frame(update),
        }
    }

    fn stop(&self) {
        match self {
            Self::Real(worker) => worker.stop(),
            #[cfg(test)]
            Self::Fake(worker) => worker.stop(),
        }
    }
}

#[cfg(test)]
struct FakeWorker {
    events: Receiver<WorkerEvent>,
    frame: std::sync::Mutex<Option<WorkerFrame>>,
    requests: std::sync::Mutex<Vec<FrameUpdate>>,
    stopped: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl FakeWorker {
    fn new(events: Receiver<WorkerEvent>) -> Self {
        Self {
            events,
            frame: std::sync::Mutex::new(None),
            requests: std::sync::Mutex::new(Vec::new()),
            stopped: std::sync::atomic::AtomicBool::new(false),
        }
    }

    fn take_frame(&self) -> Option<WorkerFrame> {
        self.frame
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    fn request_frame(&self, update: FrameUpdate) {
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(update);
    }

    fn stop(&self) {
        self.stopped
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

struct CardState {
    source_hash: u64,
    owner: ShaderOwner,
    slider_values: Vec<f32>,
    running: bool,
    worker: Option<WorkerHandle>,
    hello: Option<Hello>,
    texture: Option<TextureHandle>,
    /// The last frame rendered, kept for Capture while paused or stopped.
    last_image: Option<Arc<ColorImage>>,
    resolution: Option<AdaptiveResolution>,
    frame_size: (u32, u32),
    shader_time: f32,
    last_request_at: Option<Instant>,
    reset_dt: bool,
    last_visible_frame: Option<u64>,
    error: Option<CardError>,
    /// Last pointer position sent to the shader, kept while unfocused or paused.
    last_mouse: (f32, f32),
    /// Whether the current press began inside the viewport.
    press_inside: bool,
    /// Whether the pointer was inside the viewport on the previous visible frame.
    pointer_in_view: bool,
    #[cfg(test)]
    sent_updates: Vec<FrameUpdate>,
}

impl CardState {
    fn new(source_hash: u64, owner: ShaderOwner) -> Self {
        Self {
            source_hash,
            owner,
            slider_values: Vec::new(),
            running: false,
            worker: None,
            hello: None,
            texture: None,
            last_image: None,
            resolution: None,
            frame_size: (1, 1),
            shader_time: 0.0,
            last_request_at: None,
            reset_dt: true,
            last_visible_frame: None,
            error: None,
            last_mouse: (0.0, 0.0),
            press_inside: false,
            pointer_in_view: false,
            #[cfg(test)]
            sent_updates: Vec::new(),
        }
    }

    /// Adds the time since the previous sent request to `shader_time`; returns the `dt` to send.
    /// Paused/resumed runs start at `dt = 0`, so time only counts while actually running.
    fn advance_time(&mut self, now: Instant) -> f32 {
        let dt = if self.reset_dt {
            0.0
        } else if let Some(last) = self.last_request_at {
            now.saturating_duration_since(last)
                .as_secs_f32()
                .min(MAX_FRAME_DT)
        } else {
            0.0
        };
        self.reset_dt = false;
        self.last_request_at = Some(now);
        self.shader_time += dt;
        dt
    }

    fn pause(&mut self) {
        self.reset_dt = true;
        self.last_request_at = None;
        self.last_visible_frame = None;
        self.press_inside = false;
        self.pointer_in_view = false;
    }

    fn reset_pointer(&mut self) {
        self.press_inside = false;
        self.pointer_in_view = false;
    }

    fn release_update(&self) -> FrameUpdate {
        FrameUpdate {
            width: self.frame_size.0,
            height: self.frame_size.1,
            dt: 0.0,
            time: self.shader_time,
            mouse_x: self.last_mouse.0,
            mouse_y: self.last_mouse.1,
            mouse_down: false,
            sliders: self.slider_values.clone(),
        }
    }

    /// Sends one frame with the pointer released, so `mouse_down` cannot stick.
    fn send_release(&mut self) {
        if !self.running {
            return;
        }
        let update = self.release_update();
        self.last_request_at = Some(Instant::now());
        #[cfg(test)]
        {
            self.sent_updates.push(update.clone());
        }
        if let Some(worker) = &self.worker {
            worker.request_frame(update);
        }
    }

    fn send_update(&mut self, update: FrameUpdate) {
        #[cfg(test)]
        {
            self.sent_updates.push(update.clone());
        }
        if let Some(worker) = &self.worker {
            worker.request_frame(update);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ResolutionMode {
    High {
        slow: u32,
        slow_sum: f32,
    },
    Low {
        high_avg_ms: f32,
        sum_ms: f32,
        frames: u32,
    },
    FixedHigh,
    FixedLow,
}

/// Chooses the render size from measured frame time: 5 slow frames drop to the low target once;
/// if low is less than 15% faster, it reverts to high and stays there for the run.
#[derive(Debug, Clone, Copy, PartialEq)]
struct AdaptiveResolution {
    high: (u32, u32),
    low: (u32, u32),
    mode: ResolutionMode,
    /// Frames still to ignore (first frame and warm-up after a size change).
    ignore: u32,
    /// Each run tries the low size at most once.
    tried_low: bool,
}

impl AdaptiveResolution {
    fn new(viewport_px: (f32, f32)) -> Self {
        let high = fit_within(viewport_px, (MAX_RENDER_W, MAX_RENDER_H));
        let low = fit_within((high.0 as f32, high.1 as f32), (LOW_RENDER_W, LOW_RENDER_H));
        Self {
            high,
            low,
            mode: ResolutionMode::High {
                slow: 0,
                slow_sum: 0.0,
            },
            ignore: 1,
            tried_low: false,
        }
    }

    fn current(&self) -> (u32, u32) {
        match self.mode {
            ResolutionMode::Low { .. } | ResolutionMode::FixedLow => self.low,
            ResolutionMode::High { .. } | ResolutionMode::FixedHigh => self.high,
        }
    }

    fn observe(&mut self, frame_ms: f32) {
        if !frame_ms.is_finite() {
            return;
        }
        if self.ignore > 0 {
            self.ignore -= 1;
            return;
        }
        self.mode = match self.mode {
            ResolutionMode::High { slow, slow_sum } => {
                if frame_ms > SLOW_FRAME_MS {
                    let slow = slow + 1;
                    let slow_sum = slow_sum + frame_ms;
                    if slow >= SLOW_STREAK {
                        if self.low == self.high || self.tried_low {
                            ResolutionMode::FixedHigh
                        } else {
                            self.tried_low = true;
                            self.ignore = SIZE_CHANGE_WARMUP;
                            ResolutionMode::Low {
                                high_avg_ms: slow_sum / slow as f32,
                                sum_ms: 0.0,
                                frames: 0,
                            }
                        }
                    } else {
                        ResolutionMode::High { slow, slow_sum }
                    }
                } else {
                    ResolutionMode::High {
                        slow: 0,
                        slow_sum: 0.0,
                    }
                }
            }
            ResolutionMode::Low {
                high_avg_ms,
                sum_ms,
                frames,
            } => {
                let frames = frames + 1;
                let sum_ms = sum_ms + frame_ms;
                if frames >= LOW_SAMPLE_FRAMES {
                    let low_avg = sum_ms / frames as f32;
                    if low_avg < high_avg_ms * MEANINGFUL_GAIN {
                        ResolutionMode::FixedLow
                    } else {
                        ResolutionMode::FixedHigh
                    }
                } else {
                    ResolutionMode::Low {
                        high_avg_ms,
                        sum_ms,
                        frames,
                    }
                }
            }
            fixed => fixed,
        };
    }
}

/// Scales a display size in points/pixels down to fit `max`, preserving aspect.
fn fit_within(size: (f32, f32), max: (u32, u32)) -> (u32, u32) {
    let w = size.0.max(1.0);
    let h = size.1.max(1.0);
    let scale = (max.0 as f32 / w).min(max.1 as f32 / h).min(1.0);
    let width = (w * scale).round().clamp(1.0, max.0 as f32) as u32;
    let height = (h * scale).round().clamp(1.0, max.1 as f32) as u32;
    (width, height)
}

/// Maps a pointer position in egui points to render pixels inside `rect`, clamped to `0..=size-1`.
fn pointer_to_render(pos: egui::Pos2, rect: egui::Rect, render_size: (u32, u32)) -> (f32, f32) {
    let width = rect.width().max(f32::EPSILON);
    let height = rect.height().max(f32::EPSILON);
    let max_x = render_size.0.saturating_sub(1) as f32;
    let max_y = render_size.1.saturating_sub(1) as f32;
    let x = ((pos.x - rect.min.x) / width * render_size.0 as f32).clamp(0.0, max_x);
    let y = ((pos.y - rect.min.y) / height * render_size.1 as f32).clamp(0.0, max_y);
    (x, y)
}

fn viewport_display_size(available_width: f32) -> egui::Vec2 {
    let width = available_width.clamp(1.0, MAX_DISPLAY_W);
    egui::vec2(width, width * 9.0 / 16.0)
}

/// Draws the sliders in rows of equal cells. A `Slider` never wraps by itself: it lays out in a row
/// of its own, and one past the edge would widen the chat for every message after it.
fn slider_rows(ui: &mut egui::Ui, sliders: &[xade_sandbox::Slider], values: &mut [f32]) {
    let text_width = |ui: &egui::Ui, text: String, style: egui::TextStyle| {
        let font = style.resolve(ui.style());
        let galley = ui.painter().layout_no_wrap(text, font, theme::text());
        galley.size().x
    };
    let mut value_width = ui.spacing().interact_size.x;
    let mut name_width = 0.0_f32;
    for slider in sliders {
        for end in [slider.min, slider.max] {
            let text = text_width(ui, format!("{end:.2}"), egui::TextStyle::Button);
            value_width = value_width.max(text + ui.spacing().button_padding.x * 2.0);
        }
        name_width = name_width.max(text_width(ui, slider.name.clone(), egui::TextStyle::Body));
    }
    let gap = ui.spacing().item_spacing.x;
    let cell = egui::vec2(
        (SLIDER_W + value_width + name_width + gap * 2.0)
            .ceil()
            .min(ui.available_width()),
        ui.spacing().interact_size.y,
    );
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().slider_width = SLIDER_W;
        for (slider, value) in sliders.iter().zip(values.iter_mut()) {
            let layout = egui::Layout::left_to_right(egui::Align::Center);
            ui.allocate_ui_with_layout(cell, layout, |ui| {
                ui.set_min_width(cell.x);
                let control = ui.add(egui::Slider::new(value, slider.min..=slider.max));
                let name = ui.add(egui::Label::new(&slider.name).truncate());
                control.labelled_by(name.id);
            });
        }
    });
}

fn secondary_button(label: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).color(theme::text()))
        .corner_radius(egui::CornerRadius::same(theme::CHIP_RADIUS))
}

/// Whether `source` declares `fn image`, which every shader view needs. Other shader code
/// (GLSL, HLSL, a WGSL excerpt) is shown as a plain code block.
pub fn has_image_function(source: &str) -> bool {
    source.match_indices("image").any(|(at, name)| {
        let before = &source[..at];
        let keyword = before.trim_end();
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        keyword.len() < before.len()
            && keyword
                .strip_suffix("fn")
                .is_some_and(|rest| !rest.ends_with(is_word))
            && !source[at + name.len()..].starts_with(is_word)
    })
}

/// Logs a worker failure. Shader errors quote the source, so only their kind is logged.
fn log_worker_error(kind: WorkerErrorKind, message: &str) {
    if kind == WorkerErrorKind::Shader {
        tracing::warn!(?kind, "shader worker error");
    } else {
        tracing::warn!(?kind, error = %message, "shader worker error");
    }
}

fn worker_error_message(kind: WorkerErrorKind) -> &'static str {
    let t = &crate::i18n::t().chat;
    match kind {
        WorkerErrorKind::NoGpu => t.rich_shader_error_no_gpu,
        WorkerErrorKind::Timeout => t.rich_shader_error_timeout,
        WorkerErrorKind::Start => t.rich_shader_error_start,
        WorkerErrorKind::Crashed | WorkerErrorKind::Shader => t.rich_shader_error_crashed,
    }
}

/// The executable that re-runs this binary as the sandbox child. On Linux `/proc/self/exe`
/// keeps pointing at the running image even after an update replaced or deleted the path.
fn child_executable() -> std::io::Result<OsString> {
    #[cfg(target_os = "linux")]
    {
        Ok(OsString::from("/proc/self/exe"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        std::env::current_exe().map(|path| path.into_os_string())
    }
}

fn spawn_worker(
    program: &ShaderProgram,
    ctx: &egui::Context,
    sandbox_exe: Option<&Path>,
) -> Result<WorkerHandle, SandboxError> {
    let exe = match sandbox_exe {
        Some(path) => path.as_os_str().to_os_string(),
        None => child_executable().map_err(SandboxError::Io)?,
    };
    let args = vec![OsString::from("--sandbox")];
    let repaint = ctx.clone();
    let worker = SandboxWorker::spawn(
        exe,
        args,
        program.init_shader(),
        Some(Box::new(move || repaint.request_repaint())),
    )?;
    Ok(WorkerHandle::Real(worker))
}

/// Converts a worker frame to an opaque RGB image: shader alpha is ignored.
fn frame_to_image(frame: &WorkerFrame) -> Result<ColorImage, String> {
    let width = frame.width as usize;
    let height = frame.height as usize;
    let expected = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| crate::i18n::t().chat.rich_shader_bad_frame.to_owned())?;
    if frame.rgba.len() != expected {
        return Err(crate::i18n::t().chat.rich_shader_bad_frame.to_owned());
    }
    let mut rgb = Vec::with_capacity(width * height * 3);
    for pixel in frame.rgba.as_chunks::<4>().0 {
        rgb.extend_from_slice(&pixel[..3]);
    }
    Ok(ColorImage::from_rgb([width, height], &rgb))
}

fn apply_frame(
    card: &mut CardState,
    ctx: &egui::Context,
    frame: WorkerFrame,
) -> Result<(), String> {
    let image = Arc::new(frame_to_image(&frame)?);
    if let Some(texture) = card.texture.as_mut() {
        texture.set(Arc::clone(&image), TextureOptions::LINEAR);
    } else {
        card.texture = Some(ctx.load_texture(
            "xade-shader-view",
            Arc::clone(&image),
            TextureOptions::LINEAR,
        ));
    }
    card.last_image = Some(image);
    if let Some(resolution) = card.resolution.as_mut() {
        resolution.observe(frame.frame_ms);
        card.frame_size = resolution.current();
    }
    Ok(())
}

/// `text` trimmed and cut to `max` characters, the last one an ellipsis when cut.
fn capped(text: &str, max: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_owned();
    }
    let mut capped: String = trimmed.chars().take(max.saturating_sub(1)).collect();
    capped.push('…');
    capped
}

/// What a timeout's Fix draft says: nothing in the error names the shader, so its first source
/// line does.
fn timeout_fix_error(source: &str) -> String {
    let error = worker_error_message(WorkerErrorKind::Timeout);
    match source.lines().find(|line| !line.trim().is_empty()) {
        Some(line) => (crate::i18n::t().chat.rich_shader_fix_first_line)(
            error,
            &capped(line, MAX_FIX_LINE_CHARS),
        ),
        None => error.to_owned(),
    }
}

/// Appends a request to fix a shader error to `input`, as its own paragraph. The error is fenced:
/// compiler errors quote source and point at columns. A blank line ends it, so text or a mention
/// added next does not land on the closing fence.
pub fn append_fix_draft(input: &mut String, title: &str, error: &str) {
    let error = fenced("", &capped(error, MAX_FIX_ERROR_CHARS));
    start_paragraph(input);
    input.push_str(&(crate::i18n::t().chat.rich_shader_fix_draft)(
        title, &error,
    ));
    start_paragraph(input);
}

#[derive(Clone, Copy)]
struct PointerInput {
    pos: Option<egui::Pos2>,
    rect: egui::Rect,
    down: bool,
    pressed: bool,
}

impl ShaderHost {
    /// Points shader views at the binary re-run as the sandbox child (tests).
    pub fn set_sandbox_exe(&self, exe: PathBuf) {
        self.inner.borrow_mut().sandbox_exe = Some(exe);
    }

    /// Takes the Fix/Capture clicks made since the last call.
    pub fn take_actions(&self) -> Vec<ShaderAction> {
        std::mem::take(&mut self.inner.borrow_mut().actions)
    }

    /// Releases focus when Esc is pressed this frame, consuming the key before modals/composer.
    /// While a modal is open it gets Esc first, and the viewport simply loses focus.
    pub fn handle_escape(&self, ctx: &egui::Context) {
        let mut inner = self.inner.borrow_mut();
        if inner.focus.is_none() {
            return;
        }
        if ctx.memory(|m| m.top_modal_layer().is_some()) {
            inner.release_focus();
            return;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            inner.release_focus();
        }
    }

    /// Releases the focused viewport and sends one pointer release.
    pub fn release_focus(&self) {
        self.inner.borrow_mut().release_focus();
    }

    /// Releases focus when the primary button goes down outside the focused viewport.
    pub fn release_on_click_outside(&self, ctx: &egui::Context) {
        let (pressed, pos) = ctx.input(|i| (i.pointer.primary_pressed(), i.pointer.interact_pos()));
        if !pressed {
            return;
        }
        let mut inner = self.inner.borrow_mut();
        if inner.focus.is_none() {
            return;
        }
        let inside = pos.is_some_and(|pos| inner.focus_rect.is_some_and(|rect| rect.contains(pos)));
        if !inside {
            inner.release_focus();
        }
    }

    /// Stops the live worker owned by `owner` and removes its cards.
    pub fn stop_owner(&self, owner: ShaderOwner) {
        if owner == ShaderOwner::None {
            return;
        }
        let mut inner = self.inner.borrow_mut();
        let ids: Vec<egui::Id> = inner
            .cards
            .iter()
            .filter(|(_, card)| card.owner == owner)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            inner.stop_worker(id, true);
        }
    }

    /// Stops every worker and drops them (app exit).
    pub fn stop_all(&self) {
        let Ok(mut inner) = self.inner.try_borrow_mut() else {
            return;
        };
        let ids: Vec<egui::Id> = inner.cards.keys().copied().collect();
        for id in ids {
            inner.stop_worker(id, false);
        }
        inner.cards.clear();
        inner.active = None;
        inner.focus = None;
        inner.focus_rect = None;
    }

    /// Polls worker events and frames, uploads the newest frame, and stops failed workers while
    /// keeping their last picture and showing the error.
    pub fn poll_workers(&self, ctx: &egui::Context) {
        self.inner.borrow_mut().poll_workers(ctx);
    }

    /// Pauses any running card that was not drawn this frame, sending one pointer release.
    pub fn end_frame(&self, ctx: &egui::Context) {
        self.inner.borrow_mut().end_frame(ctx);
    }

    /// Draws one finalized shader card.
    #[allow(clippy::too_many_arguments)]
    pub fn show_card(
        &self,
        ui: &mut egui::Ui,
        cache: &mut CommonMarkCache,
        title: &str,
        source: &str,
        hash: u64,
        owner: ShaderOwner,
        id: egui::Id,
    ) {
        let ctx = ui.ctx().clone();
        let t = &crate::i18n::t().chat;
        let width = (ui.available_width() - 2.0 * CARD_MARGIN_X).max(1.0);
        let viewport_size = viewport_display_size(width);
        let approx_rect = egui::Rect::from_min_size(
            ui.cursor().min,
            egui::vec2(width + 2.0 * CARD_MARGIN_X, viewport_size.y + 48.0),
        );
        let card_visible = ui.is_rect_visible(approx_rect);
        let mut inner = self.inner.borrow_mut();
        let program = if let Some(cached) = inner.programs.get(&hash) {
            Some(cached.clone())
        } else if card_visible {
            let result = prepare_shader(source)
                .map(Arc::new)
                .map_err(|error| error.to_string().trim_end().to_owned());
            inner.programs.insert(hash, result.clone());
            Some(result)
        } else {
            None
        };
        if let Some(result) = &program {
            inner.ensure_card(id, hash, owner, result.as_ref().ok().map(|p| &**p));
        } else if let Some(card) = inner.cards.get_mut(&id) {
            card.owner = owner;
        }
        let open_id = id.with("source");
        let program_err = program.as_ref().is_some_and(|result| result.is_err());
        let was_open = ui
            .data(|data| data.get_temp::<bool>(open_id))
            .unwrap_or(program_err);
        let mut open = was_open;

        egui::Frame::new()
            .fill(theme::glass(theme::bg_raised()))
            .corner_radius(egui::CornerRadius::same(theme::CARD_RADIUS))
            .inner_margin(egui::Margin::symmetric(
                CARD_MARGIN_X as i8,
                CARD_MARGIN_Y as i8,
            ))
            .show(ui, |ui| {
                // As wide as the view, so the buttons sit right above it.
                ui.set_width(viewport_size.x);
                ui.push_id(id, |ui| {
                    let mut run_clicked = false;
                    let mut stop_clicked = false;
                    let mut capture_clicked = false;
                    let capture_available = owner != ShaderOwner::None
                        && inner
                            .cards
                            .get(&id)
                            .is_some_and(|card| card.last_image.is_some());
                    egui::Sides::new().shrink_left().truncate().show(
                        ui,
                        |ui| {
                            controls::badge(ui, t.rich_shader_badge, theme::accent());
                            ui.label(RichText::new(title).strong());
                            ui.colored_label(theme::text_muted(), format_bytes(source.len()));
                            let software = inner
                                .cards
                                .get(&id)
                                .and_then(|card| card.hello.as_ref())
                                .is_some_and(|hello| hello.device_type == "Cpu");
                            if software {
                                ui.scope(|ui| {
                                    controls::badge(
                                        ui,
                                        t.rich_shader_software,
                                        theme::text_muted(),
                                    );
                                })
                                .response
                                .on_hover_text(t.rich_shader_software_tip);
                            }
                        },
                        |ui| {
                            let label = if open {
                                t.rich_hide_source
                            } else {
                                t.rich_show_source
                            };
                            if ui.add(secondary_button(label)).clicked() {
                                open = !open;
                            }
                            if capture_available
                                && ui.add(secondary_button(t.rich_shader_capture)).clicked()
                            {
                                capture_clicked = true;
                            }
                            if program.as_ref().is_some_and(|result| result.is_ok()) {
                                let running = inner.cards.get(&id).is_some_and(|card| card.running);
                                if running {
                                    if ui.add(controls::stop_button(t.rich_shader_stop)).clicked() {
                                        stop_clicked = true;
                                    }
                                } else if ui
                                    .add(controls::primary_button(t.rich_shader_run))
                                    .clicked()
                                {
                                    run_clicked = true;
                                }
                            }
                        },
                    );
                    if stop_clicked {
                        inner.stop_worker(id, false);
                    }
                    if capture_clicked {
                        let image = inner
                            .cards
                            .get(&id)
                            .and_then(|card| card.last_image.clone());
                        if let Some(image) = image {
                            inner.actions.push(ShaderAction::Capture { owner, image });
                        }
                    }
                    let program_error = program
                        .as_ref()
                        .and_then(|result| result.as_ref().err().cloned());
                    let card_error = inner.cards.get(&id).and_then(|card| card.error.clone());
                    if let Some(error) = program_error {
                        ui.add_space(4.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(error.as_str())
                                    .monospace()
                                    .color(theme::danger()),
                            )
                            .wrap(),
                        );
                        if owner != ShaderOwner::None
                            && ui.add(secondary_button(t.rich_shader_fix)).clicked()
                        {
                            inner.actions.push(ShaderAction::Fix {
                                owner,
                                title: title.to_owned(),
                                error,
                            });
                        }
                    }

                    match program.as_ref() {
                        Some(Ok(program)) => {
                            let (rect, response) = ui
                                .allocate_exact_size(viewport_size, egui::Sense::click_and_drag());
                            let visible = ui.is_rect_visible(rect);
                            let idle = !inner.cards.get(&id).is_some_and(|card| card.running);
                            if run_clicked || (idle && response.clicked()) {
                                inner.start_worker(
                                    id,
                                    owner,
                                    program.clone(),
                                    (
                                        viewport_size.x * ui.pixels_per_point(),
                                        viewport_size.y * ui.pixels_per_point(),
                                    ),
                                    &ctx,
                                );
                                if inner.cards.get(&id).is_some_and(|card| card.running) {
                                    inner.set_focus(id, rect);
                                }
                                ctx.request_repaint();
                            }
                            let running = inner.cards.get(&id).is_some_and(|card| card.running);
                            let response = if running {
                                response
                            } else {
                                response.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        egui::Role::Button,
                                        true,
                                        t.rich_shader_idle,
                                    )
                                });
                                response.on_hover_cursor(egui::CursorIcon::PointingHand)
                            };
                            if running
                                && (response.clicked()
                                    || response.is_pointer_button_down_on()
                                    || ui.input(|i| {
                                        i.pointer.primary_pressed()
                                            && i.pointer
                                                .interact_pos()
                                                .is_some_and(|pos| rect.contains(pos))
                                    }))
                            {
                                inner.set_focus(id, rect);
                                ctx.request_repaint();
                            }
                            let focused = inner.focus == Some(id);
                            if focused {
                                inner.focus_rect = Some(rect);
                                if ui.input(|i| {
                                    i.pointer.primary_down()
                                        && i.pointer
                                            .interact_pos()
                                            .is_some_and(|pos| rect.contains(pos))
                                }) {
                                    // Claim the drag so the chat does not scroll or select text.
                                    ctx.set_dragged_id(response.id);
                                }
                            }
                            let texture = inner
                                .cards
                                .get(&id)
                                .and_then(|card| card.texture.as_ref().map(TextureHandle::id));
                            ui.painter().rect_filled(
                                rect,
                                egui::CornerRadius::same(theme::CHIP_RADIUS),
                                theme::bg_terminal(),
                            );
                            if let Some(texture) = texture {
                                ui.painter().image(
                                    texture,
                                    rect,
                                    egui::Rect::from_min_max(
                                        egui::pos2(0.0, 0.0),
                                        egui::pos2(1.0, 1.0),
                                    ),
                                    Color32::WHITE,
                                );
                            }
                            if !running && (texture.is_none() || response.hovered()) {
                                let hint = ui.painter().layout_no_wrap(
                                    t.rich_shader_idle.to_owned(),
                                    egui::FontId::proportional(13.0),
                                    theme::text(),
                                );
                                let hint_rect =
                                    egui::Rect::from_center_size(rect.center(), hint.size());
                                // Readable over the last picture too.
                                ui.painter().rect_filled(
                                    hint_rect.expand2(egui::vec2(10.0, 6.0)),
                                    egui::CornerRadius::same(theme::CHIP_RADIUS),
                                    theme::bg_raised(),
                                );
                                ui.painter().galley(hint_rect.min, hint, theme::text());
                            }
                            if focused {
                                ui.painter().rect_stroke(
                                    rect,
                                    egui::CornerRadius::same(theme::CHIP_RADIUS),
                                    Stroke::new(1.0, theme::accent()),
                                    StrokeKind::Inside,
                                );
                            }

                            if !program.sliders.is_empty() {
                                let mut values = inner
                                    .cards
                                    .get_mut(&id)
                                    .map(|card| std::mem::take(&mut card.slider_values))
                                    .unwrap_or_default();
                                if values.len() != program.sliders.len() {
                                    values = program
                                        .sliders
                                        .iter()
                                        .map(|slider| slider.default)
                                        .collect();
                                }
                                slider_rows(ui, &program.sliders, &mut values);
                                if let Some(card) = inner.cards.get_mut(&id) {
                                    card.slider_values = values;
                                }
                            }

                            if running {
                                let frame_nr = ctx.cumulative_frame_nr();
                                let pointer = ui.input(|input| PointerInput {
                                    pos: input.pointer.hover_pos().or(input.pointer.interact_pos()),
                                    rect,
                                    down: input.pointer.primary_down(),
                                    pressed: input.pointer.primary_pressed(),
                                });
                                inner.request_frame(id, visible, frame_nr, pointer, &ctx);
                            }
                        }
                        Some(Err(_)) => {}
                        None => {
                            ui.allocate_exact_size(viewport_size, egui::Sense::hover());
                        }
                    }

                    // Below the view: a chat pinned to its end would push a line above it off screen.
                    if let Some(error) = card_error {
                        show_card_error(ui, id, error, owner, (title, source), &mut inner.actions);
                    }
                    if open {
                        show_source(ui, cache, id, source);
                    }
                });
            });

        if open != was_open {
            ui.data_mut(|data| data.insert_temp(open_id, open));
        }
    }
}

/// Draws a worker failure: shader errors in full, others as one sentence with Details.
fn show_card_error(
    ui: &mut egui::Ui,
    id: egui::Id,
    error: CardError,
    owner: ShaderOwner,
    (title, source): (&str, &str),
    actions: &mut Vec<ShaderAction>,
) {
    let t = &crate::i18n::t().chat;
    ui.add_space(4.0);
    match error {
        CardError::Shader(message) => {
            ui.add(
                egui::Label::new(
                    RichText::new(message.as_str())
                        .monospace()
                        .color(theme::danger()),
                )
                .wrap(),
            );
            if owner != ShaderOwner::None && ui.add(secondary_button(t.rich_shader_fix)).clicked() {
                actions.push(ShaderAction::Fix {
                    owner,
                    title: title.to_owned(),
                    error: message,
                });
            }
        }
        CardError::Worker { kind, message } => {
            ui.add(
                egui::Label::new(RichText::new(worker_error_message(kind)).color(theme::danger()))
                    .wrap(),
            );
            if kind == WorkerErrorKind::Timeout
                && owner != ShaderOwner::None
                && ui.add(secondary_button(t.rich_shader_fix)).clicked()
            {
                actions.push(ShaderAction::Fix {
                    owner,
                    title: title.to_owned(),
                    error: timeout_fix_error(source),
                });
            }
            let details_id = id.with("error_details");
            let mut details = ui
                .data(|data| data.get_temp::<bool>(details_id))
                .unwrap_or(false);
            let label = if details {
                t.rich_shader_hide_details
            } else {
                t.rich_shader_details
            };
            if ui.add(secondary_button(label)).clicked() {
                details = !details;
                ui.data_mut(|data| data.insert_temp(details_id, details));
            }
            if details {
                ui.add(
                    egui::Label::new(
                        RichText::new(message)
                            .monospace()
                            .color(theme::text_muted()),
                    )
                    .wrap(),
                );
            }
        }
    }
}

/// Draws `source` as a highlighted code block.
pub fn show_source(ui: &mut egui::Ui, cache: &mut CommonMarkCache, id: egui::Id, source: &str) {
    let fenced = format!("{SOURCE_FENCE}wgsl\n{source}\n{SOURCE_FENCE}");
    crate::chat::rich::markdown::markdown(ui, cache, id.with("code"), &fenced);
}

impl HostInner {
    fn ensure_card(
        &mut self,
        id: egui::Id,
        hash: u64,
        owner: ShaderOwner,
        program: Option<&ShaderProgram>,
    ) {
        let replaced = self
            .cards
            .get(&id)
            .is_some_and(|card| card.source_hash != hash);
        if replaced {
            self.stop_worker(id, false);
            if let Some(card) = self.cards.get_mut(&id) {
                card.source_hash = hash;
                card.hello = None;
                card.texture = None;
                card.last_image = None;
                card.error = None;
                card.slider_values.clear();
                card.resolution = None;
                card.frame_size = (1, 1);
                card.shader_time = 0.0;
                card.reset_dt = true;
                card.last_request_at = None;
                card.last_visible_frame = None;
                card.last_mouse = (0.0, 0.0);
                card.reset_pointer();
            }
        }
        let card = self
            .cards
            .entry(id)
            .or_insert_with(|| CardState::new(hash, owner));
        card.owner = owner;
        if let Some(program) = program {
            if card.slider_values.len() != program.sliders.len() {
                card.slider_values = program
                    .sliders
                    .iter()
                    .map(|slider| slider.default)
                    .collect();
            }
        }
    }

    fn set_focus(&mut self, id: egui::Id, rect: egui::Rect) {
        if self.focus != Some(id) {
            self.release_focus();
            self.focus = Some(id);
        }
        self.focus_rect = Some(rect);
    }

    fn release_focus(&mut self) {
        if let Some(id) = self.focus.take() {
            self.focus_rect = None;
            if let Some(card) = self.cards.get_mut(&id) {
                card.reset_pointer();
                if card.running {
                    card.send_release();
                }
            }
        }
    }

    fn start_worker(
        &mut self,
        id: egui::Id,
        owner: ShaderOwner,
        program: Arc<ShaderProgram>,
        viewport_px: (f32, f32),
        ctx: &egui::Context,
    ) {
        if !self.cards.contains_key(&id) {
            return;
        }
        if let Some(previous) = self.active.take() {
            self.stop_worker(previous, false);
        }
        self.stop_worker(id, false);
        let spawned = {
            #[cfg(test)]
            {
                if let Some(spawn) = self.test_spawn.as_mut() {
                    spawn()
                } else {
                    spawn_worker(&program, ctx, self.sandbox_exe.as_deref())
                }
            }
            #[cfg(not(test))]
            {
                spawn_worker(&program, ctx, self.sandbox_exe.as_deref())
            }
        };
        let worker = match spawned {
            Ok(worker) => worker,
            Err(error) => {
                let kind = error.kind();
                let message = error.to_string();
                log_worker_error(kind, &message);
                if let Some(card) = self.cards.get_mut(&id) {
                    card.error = Some(CardError::Worker { kind, message });
                    card.running = false;
                }
                return;
            }
        };
        let resolution = AdaptiveResolution::new(viewport_px);
        let frame_size = resolution.current();
        if let Some(card) = self.cards.get_mut(&id) {
            card.owner = owner;
            card.worker = Some(worker);
            card.running = true;
            card.hello = None;
            card.error = None;
            card.resolution = Some(resolution);
            card.frame_size = frame_size;
            card.shader_time = 0.0;
            card.reset_dt = true;
            card.last_request_at = None;
            card.last_visible_frame = None;
            card.last_mouse = (0.0, 0.0);
            card.reset_pointer();
        }
        self.active = Some(id);
    }

    fn stop_worker(&mut self, id: egui::Id, remove: bool) {
        if let Some(card) = self.cards.get_mut(&id) {
            if let Some(worker) = card.worker.take() {
                worker.stop();
            }
            card.running = false;
            card.reset_dt = true;
            card.last_request_at = None;
            card.last_visible_frame = None;
            card.reset_pointer();
        }
        if self.active == Some(id) {
            self.active = None;
        }
        if self.focus == Some(id) {
            self.focus = None;
            self.focus_rect = None;
        }
        if remove {
            self.cards.remove(&id);
        }
    }

    fn poll_workers(&mut self, ctx: &egui::Context) {
        let ids: Vec<egui::Id> = self.cards.keys().copied().collect();
        for id in ids {
            let (events, frame, disconnected) =
                match self.cards.get(&id).and_then(|card| card.worker.as_ref()) {
                    Some(worker) => {
                        let mut events = Vec::new();
                        let mut disconnected = false;
                        loop {
                            match worker.events().try_recv() {
                                Ok(event) => events.push(event),
                                Err(TryRecvError::Empty) => break,
                                Err(TryRecvError::Disconnected) => {
                                    disconnected = true;
                                    break;
                                }
                            }
                        }
                        (events, worker.take_frame(), disconnected)
                    }
                    None => continue,
                };
            let mut failed = false;
            let mut error_msg: Option<(WorkerErrorKind, String)> = None;
            let mut saw_exited = false;
            if let Some(frame) = frame {
                if let Some(card) = self.cards.get_mut(&id) {
                    if let Err(error) = apply_frame(card, ctx, frame) {
                        tracing::warn!(error = %error, "shader worker returned an invalid frame");
                        error_msg = Some((WorkerErrorKind::Crashed, error));
                        failed = true;
                    }
                }
            }
            for event in events {
                match event {
                    WorkerEvent::Ready(hello) => {
                        if let Some(card) = self.cards.get_mut(&id) {
                            card.hello = Some(hello);
                        }
                    }
                    WorkerEvent::Frame { .. } => {}
                    WorkerEvent::Error { kind, message } => {
                        log_worker_error(kind, &message);
                        error_msg = Some((kind, message));
                        failed = true;
                    }
                    WorkerEvent::Exited => {
                        saw_exited = true;
                        failed = true;
                    }
                }
            }
            if disconnected {
                failed = true;
            }
            if failed {
                if let Some(card) = self.cards.get_mut(&id) {
                    if let Some(worker) = card.worker.take() {
                        worker.stop();
                    }
                    card.running = false;
                    card.reset_dt = true;
                    card.last_request_at = None;
                    card.last_visible_frame = None;
                    card.reset_pointer();
                    if let Some((kind, message)) = error_msg {
                        card.error = Some(match kind {
                            WorkerErrorKind::Shader => {
                                CardError::Shader(message.trim_end().to_owned())
                            }
                            _ => CardError::Worker { kind, message },
                        });
                    } else if card.error.is_none() {
                        let message = if saw_exited {
                            crate::i18n::t().chat.rich_shader_exited.to_owned()
                        } else {
                            crate::i18n::t()
                                .chat
                                .rich_shader_worker_disconnected
                                .to_owned()
                        };
                        tracing::warn!(error = %message, "shader worker stopped");
                        card.error = Some(CardError::Worker {
                            kind: WorkerErrorKind::Crashed,
                            message,
                        });
                    }
                }
                if self.active == Some(id) {
                    self.active = None;
                }
                if self.focus == Some(id) {
                    self.focus = None;
                    self.focus_rect = None;
                }
            }
        }
    }

    fn end_frame(&mut self, ctx: &egui::Context) {
        let frame_nr = ctx.cumulative_frame_nr();
        for card in self.cards.values_mut() {
            if card.running
                && card.last_visible_frame.is_some()
                && card.last_visible_frame != Some(frame_nr)
            {
                card.pause();
                card.send_release();
                card.pause();
            }
        }
    }

    fn request_frame(
        &mut self,
        id: egui::Id,
        visible: bool,
        frame_nr: u64,
        pointer: PointerInput,
        ctx: &egui::Context,
    ) {
        let focused = self.focus == Some(id);
        let Some(card) = self.cards.get_mut(&id) else {
            return;
        };
        if !card.running {
            return;
        }
        if !visible {
            let was_visible = card.last_visible_frame.take().is_some();
            card.pause();
            if was_visible {
                card.send_release();
                card.pause();
            }
            return;
        }
        let gap = card
            .last_visible_frame
            .is_none_or(|previous| frame_nr > previous.saturating_add(1));
        if gap {
            card.reset_dt = true;
        }
        card.last_visible_frame = Some(frame_nr);
        let inside = pointer.pos.is_some_and(|pos| pointer.rect.contains(pos));
        let rendered_pointer = if focused {
            pointer
                .pos
                .map(|pos| pointer_to_render(pos, pointer.rect, card.frame_size))
        } else {
            None
        };
        if let Some((x, y)) = rendered_pointer {
            card.last_mouse = (x, y);
        }
        if pointer.pressed {
            card.press_inside = inside;
        }
        if !pointer.down {
            card.press_inside = false;
        }
        if focused && card.pointer_in_view && !inside {
            card.send_release();
            card.press_inside = false;
        }
        card.pointer_in_view = focused && inside;
        let (mouse_x, mouse_y, mouse_down) = if focused {
            match rendered_pointer {
                Some((x, y)) => (x, y, pointer.down && card.press_inside && inside),
                None => (card.last_mouse.0, card.last_mouse.1, false),
            }
        } else {
            (card.last_mouse.0, card.last_mouse.1, false)
        };
        let now = Instant::now();
        if let Some(last) = card.last_request_at {
            let elapsed = now.saturating_duration_since(last);
            if elapsed < FRAME_INTERVAL {
                ctx.request_repaint_after(FRAME_INTERVAL - elapsed);
                return;
            }
        }
        let dt = card.advance_time(now);
        let update = FrameUpdate {
            width: card.frame_size.0,
            height: card.frame_size.1,
            dt,
            time: card.shader_time,
            mouse_x,
            mouse_y,
            mouse_down,
            sliders: card.slider_values.clone(),
        };
        card.send_update(update);
    }
}

impl Drop for ShaderHost {
    fn drop(&mut self) {
        self.stop_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;

    const BASIC_IMAGE: &str =
        "fn image(pixel: vec2f) -> vec4f { return vec4f(pixel / u.size, 0.0, 1.0); }";
    const BROKEN_IMAGE: &str = "fn image(pixel: vec2f) -> vec4f { return missing_symbol; }";

    fn card_id(n: u64) -> egui::Id {
        egui::Id::unique(("rich_block", ShaderOwner::None, n, 0usize))
    }

    fn rect() -> egui::Rect {
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 100.0))
    }

    struct CardTest {
        host: ShaderHost,
        cache: CommonMarkCache,
        title: &'static str,
        source: &'static str,
        hash: u64,
        owner: ShaderOwner,
        id: egui::Id,
    }

    fn card_test(
        source: &'static str,
        hash: u64,
        owner: ShaderOwner,
        seed: impl FnOnce(&mut HostInner, egui::Id),
    ) -> CardTest {
        let id = egui::Id::unique(("shader_test_card", hash));
        let host = ShaderHost::default();
        seed(&mut host.inner.borrow_mut(), id);
        CardTest {
            host,
            cache: CommonMarkCache::default(),
            title: "Waves",
            source,
            hash,
            owner,
            id,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn seed_card(
        inner: &mut HostInner,
        id: egui::Id,
        source: &str,
        hash: u64,
        owner: ShaderOwner,
        running: bool,
        error: Option<CardError>,
        image: Option<Arc<ColorImage>>,
    ) {
        let program = prepare_shader(source).expect("valid test shader");
        inner.ensure_card(id, hash, owner, Some(&program));
        let card = inner.cards.get_mut(&id).expect("card");
        card.running = running;
        card.error = error;
        card.last_image = image;
    }

    fn open_card(test: CardTest) -> Harness<'static, CardTest> {
        let mut harness = Harness::builder()
            .with_size([900.0, 1200.0])
            .build_ui_state(
                |ui, test: &mut CardTest| {
                    test.host.show_card(
                        ui,
                        &mut test.cache,
                        test.title,
                        test.source,
                        test.hash,
                        test.owner,
                        test.id,
                    );
                },
                test,
            );
        harness.run_steps(2);
        harness
    }

    #[test]
    fn fits_render_size_to_cap_preserving_aspect() {
        assert_eq!(fit_within((1280.0, 720.0), (1280, 720)), (1280, 720));
        assert_eq!(fit_within((2000.0, 1000.0), (1280, 720)), (1280, 640));
        assert_eq!(fit_within((640.0, 360.0), (1280, 720)), (640, 360));
        let adaptive = AdaptiveResolution::new((2560.0, 1440.0));
        assert_eq!(adaptive.current(), (1280, 720));
        assert_eq!(adaptive.low, (640, 360));
    }

    #[test]
    fn viewport_display_size_caps_width_and_keeps_16_9() {
        assert_eq!(viewport_display_size(2000.0), egui::vec2(640.0, 360.0));
        assert_eq!(viewport_display_size(400.0), egui::vec2(400.0, 225.0));
    }

    #[test]
    fn only_a_declared_image_function_makes_a_shader_view() {
        for source in [
            BASIC_IMAGE,
            "// waves\nfn\n  image (pixel: vec2f) -> vec4f {}",
            "fn image_size() {}\nfn image(pixel: vec2f) -> vec4f {}",
        ] {
            assert!(has_image_function(source), "{source}");
        }
        for source in [
            "",
            "fn image_size() {}",
            "myfn image(",
            "fnimage()",
            "let image = 1;",
            "void mainImage(out vec4 color, in vec2 pos) {}",
        ] {
            assert!(!has_image_function(source), "{source}");
        }
    }

    #[test]
    fn first_frame_is_ignored_by_resolution_logic() {
        let mut adaptive = AdaptiveResolution::new((2560.0, 1440.0));
        adaptive.observe(1000.0);
        assert_eq!(adaptive.current(), (1280, 720));
        for _ in 0..SLOW_STREAK - 1 {
            adaptive.observe(40.0);
            assert_eq!(adaptive.current(), (1280, 720));
        }
        adaptive.observe(40.0);
        assert_eq!(adaptive.current(), (640, 360));
    }

    #[test]
    fn sustained_slow_frames_drop_then_stay_when_much_faster() {
        let mut adaptive = AdaptiveResolution::new((2560.0, 1440.0));
        adaptive.observe(100.0);
        for _ in 0..SLOW_STREAK - 1 {
            adaptive.observe(40.0);
            assert_eq!(adaptive.current(), (1280, 720));
        }
        adaptive.observe(40.0);
        assert_eq!(adaptive.current(), (640, 360));
        // Frames right after the size change are ignored.
        for _ in 0..SIZE_CHANGE_WARMUP {
            adaptive.observe(1000.0);
        }
        // 10 ms is much faster than 40 ms: keep low.
        for _ in 0..LOW_SAMPLE_FRAMES {
            adaptive.observe(10.0);
        }
        assert_eq!(adaptive.current(), (640, 360));
    }

    #[test]
    fn low_without_meaningful_gain_reverts_once_to_high() {
        let mut adaptive = AdaptiveResolution::new((2560.0, 1440.0));
        adaptive.observe(100.0);
        for _ in 0..SLOW_STREAK {
            adaptive.observe(40.0);
        }
        assert_eq!(adaptive.current(), (640, 360));
        for _ in 0..SIZE_CHANGE_WARMUP {
            adaptive.observe(1000.0);
        }
        // 38 ms is only 5% faster than 40 ms: revert to high and stay there.
        for _ in 0..LOW_SAMPLE_FRAMES {
            adaptive.observe(38.0);
        }
        assert_eq!(adaptive.current(), (1280, 720));
        for _ in 0..20 {
            adaptive.observe(60.0);
        }
        assert_eq!(adaptive.current(), (1280, 720));
    }

    #[test]
    fn adaptive_resolution_tries_low_only_once_per_run() {
        let mut adaptive = AdaptiveResolution::new((2560.0, 1440.0));
        adaptive.observe(100.0);
        let mut previous = adaptive.current();
        let mut entered_low = 0;
        for cycle in 0..3 {
            for _ in 0..SLOW_STREAK {
                adaptive.observe(40.0);
                let current = adaptive.current();
                if current != previous {
                    if current == (640, 360) {
                        entered_low += 1;
                    }
                    previous = current;
                }
            }
            let sample = if cycle == 0 { 39.0 } else { 40.0 };
            for _ in 0..SIZE_CHANGE_WARMUP + LOW_SAMPLE_FRAMES {
                adaptive.observe(sample);
                let current = adaptive.current();
                if current != previous {
                    if current == (640, 360) {
                        entered_low += 1;
                    }
                    previous = current;
                }
            }
        }
        assert_eq!(entered_low, 1);
        assert_eq!(adaptive.current(), (1280, 720));
        assert!(adaptive.tried_low);
    }

    #[test]
    fn pointer_scales_and_clamps_to_size_minus_one() {
        let rect = egui::Rect::from_min_size(egui::pos2(100.0, 50.0), egui::vec2(400.0, 200.0));
        assert_eq!(
            pointer_to_render(egui::pos2(100.0, 50.0), rect, (1280, 720)),
            (0.0, 0.0)
        );
        assert_eq!(
            pointer_to_render(egui::pos2(200.0, 100.0), rect, (1280, 720)),
            (320.0, 180.0)
        );
        assert_eq!(
            pointer_to_render(egui::pos2(500.0, 250.0), rect, (1280, 720)),
            (1279.0, 719.0)
        );
        assert_eq!(
            pointer_to_render(egui::pos2(-100.0, 400.0), rect, (1280, 720)),
            (0.0, 719.0)
        );
        assert_eq!(
            pointer_to_render(egui::pos2(1000.0, -50.0), rect, (1280, 720)),
            (1279.0, 0.0)
        );
    }

    #[test]
    fn frame_image_forces_opaque_alpha_from_rgb() {
        let frame = WorkerFrame {
            width: 2,
            height: 1,
            rgba: vec![10, 20, 30, 0, 40, 50, 60, 7],
            frame_ms: 1.0,
        };
        let image = frame_to_image(&frame).expect("valid frame");
        assert_eq!(image.resolution(), [2, 1]);
        assert_eq!(image.pixels()[0].a(), 255);
        assert_eq!(image.pixels()[1].a(), 255);
        assert_eq!(image.pixels()[0], Color32::from_rgb(10, 20, 30));
        assert_eq!(image.pixels()[1], Color32::from_rgb(40, 50, 60));
    }

    #[test]
    fn time_does_not_advance_while_paused() {
        let start = Instant::now();
        let mut card = CardState::new(1, ShaderOwner::None);
        assert_eq!(card.advance_time(start), 0.0);
        let dt = card.advance_time(start + Duration::from_millis(16));
        assert!((dt - 0.016).abs() < 0.001);
        assert!((card.shader_time - dt).abs() < 1e-6);
        let before = card.shader_time;
        card.pause();
        assert_eq!(card.shader_time, before);
        let resumed = card.advance_time(start + Duration::from_secs(30));
        assert_eq!(resumed, 0.0);
        assert_eq!(card.shader_time, before);
    }

    #[test]
    fn request_cap_skips_frames_and_keeps_dt() {
        let ctx = egui::Context::default();
        let program = prepare_shader(BASIC_IMAGE).expect("shader");
        let mut inner = HostInner::default();
        let id = card_id(1);
        inner.ensure_card(id, 1, ShaderOwner::None, Some(&program));
        let card = inner.cards.get_mut(&id).expect("card");
        card.running = true;
        card.frame_size = (100, 100);
        card.reset_dt = false;
        card.shader_time = 5.0;
        card.last_visible_frame = Some(0);
        card.last_request_at = Some(Instant::now());
        let pointer = PointerInput {
            pos: None,
            rect: rect(),
            down: false,
            pressed: false,
        };
        inner.request_frame(id, true, 1, pointer, &ctx);
        let card = &inner.cards[&id];
        assert!(card.sent_updates.is_empty());
        assert_eq!(card.shader_time, 5.0);
        assert!(!card.reset_dt);
        let old_last = card.last_request_at;
        inner.cards.get_mut(&id).expect("card").last_request_at =
            Some(Instant::now() - FRAME_INTERVAL - Duration::from_millis(1));
        inner.request_frame(id, true, 2, pointer, &ctx);
        let card = &inner.cards[&id];
        assert_eq!(card.sent_updates.len(), 1);
        assert!(card.shader_time > 5.0);
        assert_ne!(card.last_request_at, old_last);
    }

    #[test]
    fn pointer_exit_clamps_and_sends_one_release() {
        let ctx = egui::Context::default();
        let program = prepare_shader(BASIC_IMAGE).expect("shader");
        let mut inner = HostInner::default();
        let id = card_id(1);
        inner.ensure_card(id, 1, ShaderOwner::None, Some(&program));
        let card = inner.cards.get_mut(&id).expect("card");
        card.running = true;
        card.frame_size = (100, 100);
        inner.focus = Some(id);
        inner.focus_rect = Some(rect());
        inner.request_frame(
            id,
            true,
            1,
            PointerInput {
                pos: Some(egui::pos2(10.0, 10.0)),
                rect: rect(),
                down: true,
                pressed: true,
            },
            &ctx,
        );
        let card = &inner.cards[&id];
        let first = card.sent_updates.last().expect("press update");
        assert!(first.mouse_down);
        assert_eq!((first.mouse_x, first.mouse_y), (10.0, 10.0));
        let before_exit = card.sent_updates.len();
        inner.request_frame(
            id,
            true,
            2,
            PointerInput {
                pos: Some(egui::pos2(200.0, 200.0)),
                rect: rect(),
                down: true,
                pressed: false,
            },
            &ctx,
        );
        let card = &inner.cards[&id];
        assert_eq!(card.sent_updates.len(), before_exit + 1);
        let release = card.sent_updates.last().expect("release update");
        assert!(!release.mouse_down);
        assert_eq!((release.mouse_x, release.mouse_y), (99.0, 99.0));
        // Another frame while still outside does not send a second release.
        inner.cards.get_mut(&id).expect("card").last_request_at = Some(Instant::now());
        inner.request_frame(
            id,
            true,
            3,
            PointerInput {
                pos: Some(egui::pos2(200.0, 200.0)),
                rect: rect(),
                down: true,
                pressed: false,
            },
            &ctx,
        );
        assert_eq!(inner.cards[&id].sent_updates.len(), before_exit + 1);
    }

    #[test]
    fn press_must_begin_inside_the_view() {
        let ctx = egui::Context::default();
        let program = prepare_shader(BASIC_IMAGE).expect("shader");
        let mut inner = HostInner::default();
        let id = card_id(1);
        inner.ensure_card(id, 1, ShaderOwner::None, Some(&program));
        let card = inner.cards.get_mut(&id).expect("card");
        card.running = true;
        card.frame_size = (100, 100);
        inner.focus = Some(id);
        inner.focus_rect = Some(rect());
        inner.request_frame(
            id,
            true,
            1,
            PointerInput {
                pos: Some(egui::pos2(200.0, 200.0)),
                rect: rect(),
                down: true,
                pressed: true,
            },
            &ctx,
        );
        inner.cards.get_mut(&id).expect("card").last_request_at = None;
        inner.request_frame(
            id,
            true,
            2,
            PointerInput {
                pos: Some(egui::pos2(10.0, 10.0)),
                rect: rect(),
                down: true,
                pressed: false,
            },
            &ctx,
        );
        let update = inner.cards[&id].sent_updates.last().expect("update inside");
        assert!(!update.mouse_down);
    }

    #[test]
    fn identical_shaders_keep_separate_sliders() {
        let source = format!("// @slider gain 0.0 1.0 0.5\n{BASIC_IMAGE}");
        let program = prepare_shader(&source).expect("shader");
        let mut inner = HostInner::default();
        let a = card_id(1);
        let b = card_id(2);
        inner.ensure_card(a, 42, ShaderOwner::None, Some(&program));
        inner.ensure_card(b, 42, ShaderOwner::None, Some(&program));
        assert_eq!(inner.cards.len(), 2);
        assert_eq!(inner.cards[&a].slider_values, vec![0.5]);
        assert_eq!(inner.cards[&b].slider_values, vec![0.5]);
        inner.cards.get_mut(&a).expect("card a").slider_values[0] = 0.25;
        inner.cards.get_mut(&b).expect("card b").slider_values[0] = 0.75;
        inner.set_focus(a, rect());
        assert_eq!(inner.focus, Some(a));
        assert_eq!(inner.cards[&a].slider_values, vec![0.25]);
        assert_eq!(inner.cards[&b].slider_values, vec![0.75]);
    }

    #[test]
    fn losing_focus_sends_a_release_and_keeps_last_mouse() {
        let program = prepare_shader(BASIC_IMAGE).expect("shader");
        let mut inner = HostInner::default();
        let id = card_id(1);
        inner.ensure_card(id, 1, ShaderOwner::None, Some(&program));
        let card = inner.cards.get_mut(&id).expect("card");
        card.running = true;
        card.frame_size = (320, 180);
        card.last_mouse = (12.0, 34.0);
        inner.focus = Some(id);
        inner.focus_rect = Some(rect());
        inner.release_focus();
        assert!(inner.focus.is_none());
        let card = &inner.cards[&id];
        let update = card.sent_updates.last().expect("release update");
        assert!(!update.mouse_down);
        assert_eq!((update.mouse_x, update.mouse_y), (12.0, 34.0));
        assert_eq!((update.width, update.height), (320, 180));
        // While unfocused, normal frames still carry the last mouse position.
        let ctx = egui::Context::default();
        inner.cards.get_mut(&id).expect("card").last_request_at = None;
        inner.request_frame(
            id,
            true,
            1,
            PointerInput {
                pos: Some(egui::pos2(50.0, 50.0)),
                rect: rect(),
                down: false,
                pressed: false,
            },
            &ctx,
        );
        let update = inner.cards[&id]
            .sent_updates
            .last()
            .expect("unfocused update");
        assert_eq!((update.mouse_x, update.mouse_y), (12.0, 34.0));
        assert!(!update.mouse_down);
    }

    #[test]
    fn disconnected_channel_ends_running_state_and_run_starts_fresh_worker() {
        let ctx = egui::Context::default();
        let program = Arc::new(prepare_shader(BASIC_IMAGE).expect("shader"));
        let mut inner = HostInner::default();
        let id = card_id(1);
        inner.ensure_card(id, 1, ShaderOwner::None, Some(&program));
        let tx_slot: std::rc::Rc<std::cell::RefCell<Option<std::sync::mpsc::Sender<WorkerEvent>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let slot = tx_slot.clone();
        inner.test_spawn = Some(Box::new(move || {
            let (tx, rx) = std::sync::mpsc::channel();
            *slot.borrow_mut() = Some(tx);
            Ok(WorkerHandle::Fake(FakeWorker::new(rx)))
        }));
        inner.start_worker(
            id,
            ShaderOwner::None,
            program.clone(),
            (1280.0, 720.0),
            &ctx,
        );
        assert!(inner.cards[&id].running);
        assert!(inner.cards[&id].error.is_none());
        inner.focus = Some(id);
        inner.focus_rect = Some(rect());
        // Drop the sender without Exited: the channel disconnects.
        *tx_slot.borrow_mut() = None;
        inner.poll_workers(&ctx);
        let card = &inner.cards[&id];
        assert!(!card.running);
        assert!(card.worker.is_none());
        assert!(inner.focus.is_none());
        assert!(matches!(
            &card.error,
            Some(CardError::Worker {
                kind: WorkerErrorKind::Crashed,
                ..
            })
        ));
        // Run again: a fresh worker starts and accepts frame requests.
        inner.start_worker(
            id,
            ShaderOwner::None,
            program.clone(),
            (1280.0, 720.0),
            &ctx,
        );
        assert!(inner.cards[&id].running);
        assert!(inner.cards[&id].error.is_none());
        assert!(inner.cards[&id].worker.is_some());
        inner.cards.get_mut(&id).expect("card").last_visible_frame = Some(0);
        inner.request_frame(
            id,
            true,
            1,
            PointerInput {
                pos: None,
                rect: rect(),
                down: false,
                pressed: false,
            },
            &ctx,
        );
        match inner.cards[&id].worker.as_ref().expect("worker") {
            WorkerHandle::Fake(fake) => {
                assert_eq!(
                    fake.requests
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .len(),
                    1
                );
            }
            _ => panic!("expected fake worker"),
        }
    }

    fn test_image() -> Arc<ColorImage> {
        Arc::new(ColorImage::filled([2, 2], Color32::from_rgb(10, 20, 30)))
    }

    #[test]
    fn fix_is_shown_for_prepare_errors_and_drafts_the_action() {
        let t = &crate::i18n::EN.chat;
        let owner = ShaderOwner::Session(SessionId::new());
        let mut harness = open_card(card_test(BROKEN_IMAGE, 11, owner, |_, _| {}));
        assert!(harness.query_by_label(t.rich_shader_run).is_none());
        assert!(harness.query_by_label(t.rich_shader_fix).is_some());
        harness.get_by_label(t.rich_shader_fix).click();
        harness.run_steps(2);
        let actions = harness.state().host.take_actions();
        match actions.as_slice() {
            [ShaderAction::Fix {
                owner: got_owner,
                title,
                error,
            }] => {
                assert_eq!(*got_owner, owner);
                assert_eq!(title, "Waves");
                assert!(error.contains("missing_symbol"), "{error}");
            }
            other => panic!("expected one Fix action, got {other:?}"),
        }
    }

    #[test]
    fn fix_is_shown_for_shader_and_timeout_errors_only() {
        let t = &crate::i18n::EN.chat;
        let owner = ShaderOwner::Session(SessionId::new());
        let mut harness = open_card(card_test(BASIC_IMAGE, 21, owner, |inner, id| {
            seed_card(
                inner,
                id,
                BASIC_IMAGE,
                21,
                owner,
                false,
                Some(CardError::Shader("line 1: broken".into())),
                None,
            );
        }));
        assert!(harness.query_by_label(t.rich_shader_fix).is_some());
        harness.get_by_label(t.rich_shader_fix).click();
        harness.run_steps(2);
        let actions = harness.state().host.take_actions();
        match actions.as_slice() {
            [ShaderAction::Fix { error, .. }] => assert_eq!(error, "line 1: broken"),
            other => panic!("expected one Fix action, got {other:?}"),
        }

        let mut harness = open_card(card_test(BASIC_IMAGE, 22, owner, |inner, id| {
            seed_card(
                inner,
                id,
                BASIC_IMAGE,
                22,
                owner,
                false,
                Some(CardError::Worker {
                    kind: WorkerErrorKind::Timeout,
                    message: "sandbox frame timed out".into(),
                }),
                None,
            );
        }));
        assert!(harness.query_by_label(t.rich_shader_fix).is_some());
        harness.get_by_label(t.rich_shader_fix).click();
        harness.run_steps(2);
        let actions = harness.state().host.take_actions();
        match actions.as_slice() {
            [ShaderAction::Fix { error, .. }] => {
                assert!(error.starts_with(worker_error_message(WorkerErrorKind::Timeout)));
                assert!(error.contains(BASIC_IMAGE), "{error}");
                assert!(!error.contains("sandbox"), "{error}");
            }
            other => panic!("expected one Fix action, got {other:?}"),
        }

        for (n, kind) in [
            WorkerErrorKind::NoGpu,
            WorkerErrorKind::Start,
            WorkerErrorKind::Crashed,
        ]
        .into_iter()
        .enumerate()
        {
            let hash = 30 + n as u64;
            let harness = open_card(card_test(BASIC_IMAGE, hash, owner, |inner, id| {
                seed_card(
                    inner,
                    id,
                    BASIC_IMAGE,
                    hash,
                    owner,
                    false,
                    Some(CardError::Worker {
                        kind,
                        message: "raw".into(),
                    }),
                    None,
                );
            }));
            assert!(
                harness.query_by_label(t.rich_shader_fix).is_none(),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn fix_and_capture_are_hidden_without_an_owner() {
        let t = &crate::i18n::EN.chat;
        let harness = open_card(card_test(BROKEN_IMAGE, 40, ShaderOwner::None, |_, _| {}));
        assert!(harness.query_by_label(t.rich_shader_fix).is_none());

        let image = test_image();
        let harness = open_card(card_test(
            BASIC_IMAGE,
            41,
            ShaderOwner::None,
            move |inner, id| {
                seed_card(
                    inner,
                    id,
                    BASIC_IMAGE,
                    41,
                    ShaderOwner::None,
                    false,
                    None,
                    Some(image),
                );
            },
        ));
        assert!(harness.query_by_label(t.rich_shader_capture).is_none());
    }

    #[test]
    fn capture_is_available_while_running_and_after_stop() {
        let t = &crate::i18n::EN.chat;
        let owner = ShaderOwner::Session(SessionId::new());
        let image = test_image();
        let mut harness = open_card(card_test(BASIC_IMAGE, 51, owner, move |inner, id| {
            seed_card(inner, id, BASIC_IMAGE, 51, owner, true, None, Some(image));
        }));
        assert!(harness.query_by_label(t.rich_shader_capture).is_some());
        assert!(harness.query_by_label(t.rich_shader_stop).is_some());
        harness.get_by_label(t.rich_shader_capture).click();
        harness.run_steps(2);
        let actions = harness.state().host.take_actions();
        match actions.as_slice() {
            [ShaderAction::Capture {
                owner: got_owner,
                image,
            }] => {
                assert_eq!(*got_owner, owner);
                assert_eq!(image.resolution(), [2, 2]);
                assert_eq!(image.pixels()[0], Color32::from_rgb(10, 20, 30));
            }
            other => panic!("expected one Capture action, got {other:?}"),
        }

        // Stopping the worker keeps the last frame and Capture.
        let id = harness.state().id;
        harness
            .state()
            .host
            .inner
            .borrow_mut()
            .stop_worker(id, false);
        harness.run_steps(2);
        assert!(harness.query_by_label(t.rich_shader_run).is_some());
        assert!(harness.query_by_label(t.rich_shader_stop).is_none());
        assert!(harness.query_by_label(t.rich_shader_capture).is_some());

        harness.get_by_label(t.rich_shader_capture).click();
        harness.run_steps(2);
        let actions = harness.state().host.take_actions();
        assert!(matches!(actions.as_slice(), [ShaderAction::Capture { .. }]));
    }

    #[test]
    fn clicking_the_view_runs_it_and_the_buttons_sit_above_it() {
        let t = &crate::i18n::EN.chat;
        let owner = ShaderOwner::Session(SessionId::new());
        let senders = std::rc::Rc::new(RefCell::new(Vec::new()));
        let kept = senders.clone();
        let mut harness = open_card(card_test(BASIC_IMAGE, 71, owner, move |inner, _| {
            inner.test_spawn = Some(Box::new(move || {
                let (tx, rx) = std::sync::mpsc::channel();
                kept.borrow_mut().push(tx);
                Ok(WorkerHandle::Fake(FakeWorker::new(rx)))
            }));
        }));
        let view = harness.get_by_label(t.rich_shader_idle).rect();
        assert_eq!(view.width(), MAX_DISPLAY_W);
        let source = harness.get_by_label(t.rich_show_source).rect();
        assert!(
            (source.right() - view.right()).abs() < 1.0,
            "{source} {view}"
        );

        for runs in 1..=2 {
            harness.get_by_label(t.rich_shader_idle).click();
            harness.run_steps(2);
            assert_eq!(senders.borrow().len(), runs);
            assert!(harness.query_by_label(t.rich_shader_idle).is_none());
            let id = harness.state().id;
            assert_eq!(harness.state().host.inner.borrow().focus, Some(id));
            // Clicking the running view is input for the shader, not another run.
            harness.event(egui::Event::PointerMoved(view.center()));
            for pressed in [true, false] {
                harness.event(egui::Event::PointerButton {
                    pos: view.center(),
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
                harness.run_steps(1);
            }
            assert_eq!(senders.borrow().len(), runs);
            harness.get_by_label(t.rich_shader_stop).click();
            harness.run_steps(2);
        }
        assert!(harness.query_by_label(t.rich_shader_run).is_some());
    }

    #[test]
    fn replacing_the_source_or_removing_the_card_drops_the_last_frame() {
        let t = &crate::i18n::EN.chat;
        let owner = ShaderOwner::Session(SessionId::new());
        let image = test_image();
        let mut harness = open_card(card_test(BASIC_IMAGE, 61, owner, move |inner, id| {
            seed_card(inner, id, BASIC_IMAGE, 61, owner, false, None, Some(image));
        }));
        assert!(harness.query_by_label(t.rich_shader_capture).is_some());

        let id = harness.state().id;
        harness.state().host.stop_owner(owner);
        harness.run_steps(2);
        assert!(harness.query_by_label(t.rich_shader_capture).is_none());

        let program = prepare_shader(BASIC_IMAGE).expect("shader");
        let mut inner = harness.state().host.inner.borrow_mut();
        inner.ensure_card(id, 61, owner, Some(&program));
        inner.cards.get_mut(&id).expect("card").last_image = Some(test_image());
        inner.ensure_card(id, 62, owner, Some(&program));
        assert!(inner.cards.get_mut(&id).expect("card").last_image.is_none());
    }

    #[test]
    fn the_example_in_the_model_note_is_a_valid_shader() {
        let note = crate::settings::config::BUNDLED_RICH_OUTPUT_PROMPT;
        let (_, rest) = note.split_once("\n```shader ").expect("example");
        let (_, rest) = rest.split_once('\n').expect("title line");
        let (source, _) = rest.split_once("\n```\n").expect("closing fence");
        assert!(has_image_function(source));
        let program = prepare_shader(source).expect("valid example");
        assert!(program.has_simulate);
        assert_eq!(program.sliders.len(), 1);
    }

    #[test]
    fn a_fix_draft_is_its_own_paragraph_with_the_error_fenced() {
        let draft = |before: &str, error: &str| {
            let mut input = before.to_owned();
            append_fix_draft(&mut input, "Waves", error);
            input
        };
        let expected = "Fix the shader \"Waves\".\n\n```\nline 2: bad\n```\n\n";
        assert_eq!(draft("", "  \nline 2: bad\n  "), expected);
        assert_eq!(draft("keep", "line 2: bad"), format!("keep\n\n{expected}"));
        assert_eq!(
            draft("keep\n", "line 2: bad"),
            format!("keep\n\n{expected}")
        );
        assert!(draft("", "a ``` b").ends_with("````\na ``` b\n````\n\n"));
    }

    #[test]
    fn a_fix_draft_is_cut_by_characters() {
        let exact = "é".repeat(MAX_FIX_ERROR_CHARS);
        assert_eq!(capped(&exact, MAX_FIX_ERROR_CHARS), exact);
        let cut = capped(&format!("{exact}é"), MAX_FIX_ERROR_CHARS);
        assert_eq!(cut.chars().count(), MAX_FIX_ERROR_CHARS);
        assert!(cut.ends_with('…'));

        let long_line = format!("\n  \n// {}\nfn image() {{}}", "é".repeat(300));
        let error = timeout_fix_error(&long_line);
        assert!(error.contains("// é") && error.ends_with('…'), "{error}");
        assert!(!error.contains("fn image"), "{error}");
        assert_eq!(
            timeout_fix_error(" \n"),
            worker_error_message(WorkerErrorKind::Timeout)
        );
    }

    #[test]
    fn a_frame_is_shared_with_capture_not_copied() {
        let ctx = egui::Context::default();
        let mut card = CardState::new(1, ShaderOwner::None);
        let frame = WorkerFrame {
            width: 1,
            height: 1,
            rgba: vec![1, 2, 3, 4],
            frame_ms: 1.0,
        };
        apply_frame(&mut card, &ctx, frame).expect("frame");
        let image = card.last_image.as_ref().expect("last image");
        // The pending texture upload holds the same pixels.
        assert_eq!(Arc::strong_count(image), 2);
    }
}
