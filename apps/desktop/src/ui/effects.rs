//! Theme effects: one shader per theme that draws on the UI's main surfaces, in a layer of its
//! own between a surface's background and its content.
//!
//! The UI says where its surfaces are with [`mark`], and lends a place to draw with [`begin`] and
//! [`end`]. While no effect is running (none set, off, between two runs, or the app in the
//! background) all of them return at once and no frame is asked for.

use std::cell::{Cell, RefCell};
use std::mem::ManuallyDrop;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Rect};
use eframe::egui_wgpu::{wgpu, RenderState};

use crate::settings::theme;

mod budget;
mod circuit;
mod feed;
mod gpu;
mod program;

use feed::Feed;
pub use feed::{Provider, ORDER, PROVIDERS};
pub use program::{keep, BLOOD, BUILTIN_BLOOD, BUILTIN_CIRCUIT};
use program::{Clock, Host, Pace};

/// The frame pacing of an effect that runs now and then (60 fps), and of one that never stops.
const FRAME: Duration = Duration::from_millis(15);
const STEADY_FRAME: Duration = Duration::from_millis(33);
/// As many surfaces as `harness.wgsl` holds; the rest are left out.
const MAX_SURFACES: usize = 32;
/// The clock of an effect that never stops starts over after this, to stay precise.
const CLOCK_WRAP: f64 = 3600.0;
/// Most often the background is drawn again, per second.
const BEHIND_RATE: f32 = 60.0;
/// How fast what is behind the app follows the sidebar when it opens, closes or is resized.
const GLIDE: f32 = 10.0;
/// How long the background takes to take the place of the picture, in seconds.
const FADE_IN: f32 = 0.6;
/// As far as that clock moves in one frame, so it goes on where it was after a pause.
const LONGEST_STEP: f64 = 0.25;

/// A part of the UI an effect can find, named as in its `@on` and `@needs` lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Sidebar,
    Project,
    Window,
    Tab,
    MessageBox,
    Message,
    Session,
    StatusBar,
    Background,
    Quota,
}

impl Kind {
    fn named(name: &str) -> Option<Kind> {
        Some(match name {
            "sidebar" => Kind::Sidebar,
            "project" => Kind::Project,
            "window" => Kind::Window,
            "tab" => Kind::Tab,
            "message_box" => Kind::MessageBox,
            "message" => Kind::Message,
            "session" => Kind::Session,
            "status_bar" => Kind::StatusBar,
            "background" => Kind::Background,
            "quota" => Kind::Quota,
            _ => return None,
        })
    }

    /// Whether effects draw on it; the others are found on one of these.
    fn is_host(self) -> bool {
        matches!(
            self,
            Kind::Sidebar | Kind::Window | Kind::Background | Kind::Quota
        )
    }

    /// Its constant in `harness.wgsl`.
    fn code(self) -> f32 {
        match self {
            Kind::Sidebar => 1.0,
            Kind::Project => 2.0,
            Kind::Window => 3.0,
            Kind::Tab => 4.0,
            Kind::MessageBox => 5.0,
            Kind::Message => 6.0,
            Kind::Session => 7.0,
            Kind::StatusBar => 8.0,
            Kind::Background => 9.0,
            Kind::Quota => 10.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Surface {
    kind: Kind,
    rect: Rect,
    radius: f32,
    active: bool,
}

/// A place in a layer, kept while more is painted over it.
#[derive(Clone, Copy)]
struct Place {
    layer: egui::LayerId,
    at: egui::layers::ShapeIdx,
    clip: Rect,
}

impl Place {
    fn keep(ui: &egui::Ui, rect: Rect) -> Place {
        Place {
            layer: ui.layer_id(),
            at: ui.painter().add(egui::Shape::Noop),
            clip: rect.intersect(ui.clip_rect()),
        }
    }
}

/// An open window that what falls from the quota charts may land in, or fall behind.
struct Pane {
    place: Place,
    /// Its message box and messages.
    parts: Vec<Surface>,
}

impl Pane {
    fn message_box(&self) -> Option<Surface> {
        let mut parts = self.parts.iter();
        parts.find(|s| s.kind == Kind::MessageBox).copied()
    }
}

struct Program {
    pipeline: Arc<gpu::Pipeline>,
    on: Vec<Host>,
    replaces_picture: bool,
    reads_load: bool,
    reads_providers: bool,
}

/// What reading and compiling an effect off the UI thread gave.
struct Loaded {
    code: Option<String>,
    /// `None` when it was only checked, as nothing is to be shown.
    program: Result<Option<Program>, String>,
}

/// The theme's effect, for who wants to change it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Current {
    /// The value of the theme's `effect` key.
    pub name: String,
    /// Its code, when it could be read.
    pub code: Option<String>,
    /// Why it cannot be used.
    pub problem: Option<String>,
    /// False while 3D animations are off.
    pub shown: bool,
}

type Gpu = (wgpu::Adapter, wgpu::Device, wgpu::TextureFormat);

/// How far an effect is in its run on one surface.
#[derive(Clone, Copy, Debug)]
struct Run {
    time: f32,
    cycle: f32,
    /// When it wants the next frame; `None` while it stands still.
    next: Option<Duration>,
}

#[derive(Default)]
struct Engine {
    /// Never dropped: this ends with its thread, when a queue can no longer be closed and panics.
    gpu: Option<ManuallyDrop<Gpu>>,
    /// The effect asked for, and its result once compiled off the UI thread.
    current: Option<Current>,
    pending: Option<Receiver<Loaded>>,
    program: Option<Program>,
    /// The runs of this frame, by the surface drawn on and, for a quota chart, its number.
    runs: Vec<(Kind, u8, Run)>,
    /// Other random moments every time the app starts.
    seed: u64,
    /// The clock of an effect that never stops: it stands still while the app is in the background.
    clock: f64,
    ticked: Option<f64>,
    /// What the effect knows about the computer and the providers.
    feed: Feed,
    providers: [Provider; PROVIDERS],
    /// The frame of the background it last moved on for, and the time gone by since.
    fed: f32,
    unfed: f32,
    /// What the surface being drawn holds.
    surfaces: Vec<Surface>,
    /// Where the background takes the sidebar to be, the same for every part of a frame.
    sidebar: Option<Surface>,
    next_sidebar: Option<Surface>,
    /// How far the background has faded in over the picture it replaces.
    fade: f32,
    /// The app's bottom bar, drawn before the surfaces and outside them.
    status_bar: Option<Surface>,
    /// The places in the top bar that `mark_quota` named, with the number each has, and those of the last frame,
    /// whose clocks go on in this one.
    charts: Vec<(u8, Surface)>,
    ticking: Vec<u8>,
    /// Where what hangs from them is drawn: on the canvas, and in each window of this frame.
    canvas: Option<Place>,
    panes: Vec<Pane>,
}

thread_local! {
    /// Per thread, which is the UI's, as the parts that mark surfaces have no app to ask.
    static ENGINE: RefCell<Engine> = RefCell::default();
    /// Whether an effect is drawn this frame.
    static DRAWING: Cell<bool> = const { Cell::new(false) };
    /// Whether that effect is drawn behind the whole app.
    static BEHIND: Cell<bool> = const { Cell::new(false) };
}

/// Remembers the GPU effects are compiled for; without one there are none.
pub fn init(render_state: &RenderState) {
    ENGINE.with_borrow_mut(|e| {
        // What was compiled for another device cannot be drawn with this one.
        *e = Engine {
            gpu: Some(ManuallyDrop::new((
                render_state.adapter.clone(),
                render_state.device.clone(),
                render_state.target_format,
            ))),
            seed: seed(),
            ..Engine::default()
        };
    });
}

thread_local! {
    /// Whether effects show without being timed: in tests, whose computers may be busy or have no
    /// graphics card.
    static ALLOW_SLOW: Cell<bool> = const { Cell::new(cfg!(test)) };
}

/// For the app of this thread.
#[doc(hidden)]
pub fn allow_slow() {
    ALLOW_SLOW.set(true);
}

/// The most points the app may fill, its screen's or the window's while that is not known, and
/// the pixels in each.
fn screen(ctx: &egui::Context) -> (egui::Vec2, f32) {
    let points = ctx
        .input(|i| i.viewport().monitor_size)
        .unwrap_or_else(|| ctx.viewport_rect().size());
    let most = egui::Vec2::splat(16_384.0);
    (
        points.clamp(egui::Vec2::splat(1.0), most),
        ctx.pixels_per_point(),
    )
}

thread_local! {
    /// What effects are told instead of what this computer does, for a steady picture in tests.
    static PRETENDED: RefCell<Option<(crate::metrics::Reading, [Provider; PROVIDERS])>> =
        const { RefCell::new(None) };
}

/// For the app of this thread: `cores`, then memory, graphics card and its memory from 0 to 1, and
/// for each provider whether it works and its quota, `None` for one that is not connected.
#[doc(hidden)]
pub fn pretend(cores: Vec<f32>, rest: [f32; 3], providers: [Option<(bool, Option<f32>)>; 6]) {
    let [memory, gpu, gpu_memory] = rest.map(Some);
    let reading = crate::metrics::Reading {
        cores,
        memory,
        gpu,
        gpu_memory,
    };
    let providers = providers.map(|provider| {
        provider.map_or_else(Provider::default, |(busy, quota)| Provider {
            connected: true,
            busy,
            quota,
        })
    });
    PRETENDED.set(Some((reading, providers)));
}

fn seed() -> u64 {
    if cfg!(test) {
        return 0;
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |now| now.as_micros() as u64)
}

/// Blocking: the providers' logos, when the effect `source` reads about them, and what a scene of
/// ours has besides.
fn pictures(source: &str, reads_providers: bool) -> Result<[gpu::Pixels; 3], String> {
    let logos = reads_providers.then(feed::logos).unwrap_or_default();
    let [board, light] = if source == BUILTIN_CIRCUIT {
        circuit::pictures()?
    } else {
        Default::default()
    };
    Ok([logos, board, light])
}

/// Switches to the effect named `source` (`None` for none), read and compiled off the UI thread.
/// One not `shown` is only read, so it can still be changed. A file is read again every time, so
/// saving the settings picks up its changes.
pub fn set(ctx: &egui::Context, source: Option<&str>, shown: bool, data_dir: PathBuf) {
    ENGINE.with_borrow_mut(|e| {
        let same = e.current.as_ref().map(|c| (c.name.as_str(), c.shown))
            == source.map(|name| (name, shown));
        if same && source.is_none_or(|s| s.starts_with("builtin:")) {
            return;
        }
        e.current = source.map(|name| Current {
            name: name.to_owned(),
            shown,
            ..Current::default()
        });
        e.pending = None;
        e.program = None;
        DRAWING.set(false);
        BEHIND.set(false);
        let Some(source) = source.map(str::to_owned) else {
            return;
        };
        let gpu: Option<Gpu> = e.gpu.as_deref().filter(|_| shown).cloned();
        let screen = screen(ctx);
        let limited = !ALLOW_SLOW.get();
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        let load = move || {
            let read = program::read(&source, &data_dir);
            let code = read.as_ref().ok().cloned();
            let program = read.and_then(|code| {
                let checked = program::check_named(&source, &code)?;
                let Some((adapter, device, format)) = gpu else {
                    return Ok(None);
                };
                // First, as it also tells whether effects can be used here at all.
                let own = limited
                    .then(|| gpu::own_device(&adapter, &device))
                    .transpose()?;
                let pictures = pictures(&source, checked.reads_providers)?;
                let on = checked.on;
                // The try ends, and gives its memory back, before the app's own device gets any.
                let tried = own.map(|(own, queue)| {
                    let trial = gpu::compile(&own, format, &checked.wgsl, pictures.clone())?;
                    budget::try_on(&own, &queue, format, &trial, &on, screen)
                });
                let tried = tried.transpose()?;
                let mut pipeline = gpu::compile(&device, format, &checked.wgsl, pictures)?;
                if let Some(pixels) = tried {
                    pipeline.behind_pixels = pixels;
                }
                Ok(Some(Program {
                    pipeline: Arc::new(pipeline),
                    on,
                    replaces_picture: checked.replaces_picture,
                    reads_load: checked.reads_load,
                    reads_providers: checked.reads_providers,
                }))
            });
            // Fails only when another effect was chosen meanwhile.
            if tx.send(Loaded { code, program }).is_ok() {
                ctx.request_repaint();
            }
        };
        match std::thread::Builder::new()
            .name("theme-effect".into())
            .spawn(load)
        {
            Ok(_) => e.pending = Some(rx),
            Err(error) => tracing::warn!(%error, "could not compile the theme effect"),
        }
    });
}

/// Starts a frame: whether an effect runs in it. Returns why a new one could not be used.
pub fn begin_frame(ctx: &egui::Context) -> Option<String> {
    ENGINE.with_borrow_mut(|e| {
        let loaded = e
            .pending
            .as_ref()
            .and_then(|pending| match pending.try_recv() {
                Ok(loaded) => Some(loaded),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Loaded {
                    code: None,
                    program: Err("it could not be compiled".into()),
                }),
            });
        let mut failed = None;
        if let Some(Loaded { code, program }) = loaded {
            e.pending = None;
            let problem = program.as_ref().err().cloned();
            e.program = program.ok().flatten();
            e.fade = 0.0;
            if let Some(current) = &mut e.current {
                current.code = code;
                current.problem.clone_from(&problem);
                // Nobody misses one that would not be shown anyway.
                failed = problem.filter(|_| current.shown && e.gpu.is_some());
            }
        }
        e.status_bar = None;
        e.canvas = None;
        e.panes.clear();
        let moved = e.next_sidebar.take();
        e.sidebar = match (e.sidebar, moved) {
            (Some(from), Some(to)) => {
                let still = ctx.input(|i| (-i.stable_dt.min(0.05) * GLIDE).exp());
                let rect = to.rect.lerp_towards(&from.rect, still);
                let there = (rect.max - to.rect.max).abs().max_elem() < 0.5;
                if !there {
                    ctx.request_repaint();
                }
                Some(if there { to } else { Surface { rect, ..to } })
            }
            _ => moved,
        };
        e.ticking = e.charts.drain(..).map(|(number, _)| number).collect();
        let drawing = e.tick(ctx);
        DRAWING.set(drawing);
        BEHIND.set(e.run(Kind::Background).is_some());
        if BEHIND.get() && e.fade < 1.0 {
            // By frames, not the clock, so a slow first one does not swallow it.
            e.fade = (e.fade + ctx.input(|i| i.stable_dt).min(0.05) / FADE_IN).min(1.0);
            ctx.request_repaint();
        }
        failed
    })
}

impl Engine {
    /// The run on the surfaces of `kind`, if there is one now.
    fn run(&self, kind: Kind) -> Option<Run> {
        let run = self.runs.iter().find(|r| r.0 == kind)?;
        Some(run.2)
    }

    fn run_of(&self, kind: Kind, number: u8) -> Option<Run> {
        let run = self.runs.iter().find(|r| (r.0, r.1) == (kind, number))?;
        Some(run.2)
    }

    /// Moves the clocks on; false while the effect rests everywhere. A rest ends with one frame
    /// asked for.
    fn tick(&mut self, ctx: &egui::Context) -> bool {
        self.runs.clear();
        let Some(program) = &self.program else {
            return false;
        };
        if ctx.global_style().animation_time <= 0.0 {
            return false;
        }
        // In the background nothing moves; getting the focus back draws a frame anyway.
        let (now, focused) = ctx.input(|i| (i.time, i.focused));
        let last = self.ticked.replace(now).filter(|_| focused);
        let step = last.map_or(0.0, |last| (now - last).clamp(0.0, LONGEST_STEP));
        self.clock = (self.clock + step) % CLOCK_WRAP;
        let clocks = program.on.iter().flat_map(|host| {
            let numbers = match host.kind {
                Kind::Quota => &self.ticking[..],
                _ => &[0],
            };
            numbers.iter().map(move |n| (host, *n))
        });
        for (host, number) in clocks {
            let own = Clock::new(host.kind, number, self.seed);
            let run = match host.pace {
                // It stays in place in the background: gone, the whole look would change.
                Pace::Always => Run {
                    time: ((self.clock + own.ahead() * CLOCK_WRAP) % CLOCK_WRAP) as f32,
                    cycle: 0.0,
                    next: focused.then_some(STEADY_FRAME),
                },
                Pace::Every { .. } if !focused => continue,
                Pace::Every { every, lasts } => {
                    let turn = own.turn(now, every);
                    let start = |turn| own.start(turn, every, lasts);
                    let time = now - start(turn);
                    if !(0.0..lasts).contains(&time) {
                        let next = if time < 0.0 { turn } else { turn + 1 };
                        let wait = (start(next) - now).max(0.0);
                        ctx.request_repaint_after(Duration::from_secs_f64(wait));
                        continue;
                    }
                    Run {
                        time: time as f32,
                        cycle: own.cycle(turn),
                        next: Some(FRAME),
                    }
                }
            };
            self.runs.push((host.kind, number, run));
        }
        self.feed(step as f32);
        !self.runs.is_empty()
    }

    /// Moves what the effect knows on, in step with the background: that is drawn again only when
    /// something it is given changed.
    fn feed(&mut self, step: f32) {
        let Some(program) = &self.program else { return };
        if !program.reads_load && !program.reads_providers {
            return;
        }
        self.unfed += step;
        let time = self
            .run(Kind::Background)
            .map_or(self.clock as f32, |run| run.time);
        let frame = (time * BEHIND_RATE).round();
        if frame == self.fed {
            return;
        }
        self.fed = frame;
        let step = std::mem::take(&mut self.unfed);
        if let Some((reading, providers)) = PRETENDED.with_borrow(Clone::clone) {
            self.feed.advance(step, &reading, &providers);
            return;
        }
        let reading = program.reads_load.then(crate::metrics::latest).flatten();
        self.feed
            .advance(step, &reading.unwrap_or_default(), &self.providers);
    }
}

/// Whether the running effect shows the providers, so [`set_providers`] is worth calling.
pub fn wants_providers() -> bool {
    ENGINE.with_borrow(|e| e.program.as_ref().is_some_and(|p| p.reads_providers))
}

/// Tells the effect what each provider of [`ORDER`] is doing.
pub fn set_providers(providers: [Provider; PROVIDERS]) {
    ENGINE.with_borrow_mut(|e| e.providers = providers);
}

fn ask_for_next(ctx: &egui::Context, run: Run) {
    if let Some(next) = run.next {
        ctx.request_repaint_after(next);
    }
}

/// The theme's effect, shown or not.
pub fn current() -> Option<Current> {
    ENGINE.with_borrow(|e| e.current.clone())
}

/// The theme colors an effect gets: accent, danger, text and background.
fn colors() -> [egui::Color32; 4] {
    // The palette is the whole process's, so other tests change it at any time.
    #[cfg(test)]
    if let Some(colors) = tests::COLORS.get() {
        return colors;
    }
    [
        theme::accent(),
        theme::danger(),
        theme::text(),
        theme::bg_window(),
    ]
}

/// Whether an effect is drawn this frame.
pub fn drawing() -> bool {
    DRAWING.get()
}

/// Tells the running effect where a part of the surface being drawn is.
pub fn mark(ui: &egui::Ui, kind: Kind, rect: Rect, radius: u8, active: bool) {
    if !drawing() {
        return;
    }
    let rect = rect.intersect(ui.clip_rect());
    if !rect.is_positive() {
        return;
    }
    let surface = Surface {
        kind,
        rect,
        radius: f32::from(radius),
        active,
    };
    ENGINE.with_borrow_mut(|e| {
        if kind == Kind::StatusBar {
            e.status_bar = Some(surface);
            return;
        }
        if matches!(kind, Kind::MessageBox | Kind::Message) {
            let pane = e.panes.last_mut();
            if let Some(pane) = pane.filter(|p| p.place.layer == ui.layer_id()) {
                pane.parts.push(surface);
            }
        }
        // The one in use always has a place, however many there are.
        if e.surfaces.len() == MAX_SURFACES && active {
            e.surfaces.pop();
        }
        if e.surfaces.len() < MAX_SURFACES {
            e.surfaces.push(surface);
        }
    });
}

/// Tells the effect where `number` of the places in the top bar is that things fall from. An effect
/// calls it `quota`: the quota charts were there before they moved to the bottom bar. Each chart is a surface of its own to draw
/// on, with its own clock; the number is what that clock belongs to.
pub fn mark_quota(ui: &egui::Ui, number: u8, rect: Rect, radius: u8) {
    ENGINE.with_borrow_mut(|e| {
        let hosts = e.program.iter().flat_map(|p| &p.on);
        if !hosts.into_iter().any(|h| h.kind == Kind::Quota) {
            return;
        }
        let chart = Surface {
            kind: Kind::Quota,
            rect,
            radius: f32::from(radius),
            active: true,
        };
        e.charts.push((number, chart));
        // A new one has a clock from the next frame on.
        if !e.ticking.contains(&number) {
            ui.ctx().request_repaint();
        }
    });
}

/// Keeps a place on the canvas for what falls from the quota charts, when an effect hangs there
/// now.
pub fn keep_canvas(ui: &egui::Ui) {
    if !drawing() {
        return;
    }
    ENGINE.with_borrow_mut(|e| {
        if e.run(Kind::Quota).is_some() {
            e.canvas = Some(Place::keep(ui, ui.max_rect()));
        }
    });
}

/// Keeps a place in a window for the same, before its content is drawn.
pub fn keep_pane(ui: &egui::Ui) {
    if !drawing() {
        return;
    }
    ENGINE.with_borrow_mut(|e| {
        if e.canvas.is_some() {
            e.panes.push(Pane {
                place: Place::keep(ui, ui.max_rect()),
                parts: Vec::new(),
            });
        }
    });
}

/// Whether the canvas shows an effect, so what lies on it must not paint over it.
pub fn on_canvas() -> bool {
    behind() || (drawing() && ENGINE.with_borrow(|e| e.canvas.is_some()))
}

/// What falls from a chart is drawn in a column this much wider than it on each side, which opens
/// this high over where it lands. The rest would only cost pixels.
const BESIDE: f32 = 80.0;
const SPLASH: f32 = 180.0;
/// How far a splash on the bottom bar goes to each side of the chart.
const ON_BAR: f32 = 320.0;

/// The column under `chart` and the wide part it ends in, of all `host` it may draw on.
fn column(chart: Rect, host: Rect, landing: f32) -> [Rect; 2] {
    let (mut fall, mut land) = (chart.expand2(egui::vec2(BESIDE, 0.0)), host);
    land.min.y = (landing - SPLASH).max(host.min.y);
    fall.max.y = land.min.y;
    [fall, land]
}

/// The least of a message box that must be under the charts for something to fall on it.
const LEAST_UNDER: f32 = 48.0;

/// The one of `panes`, the front one first, whose message box shows straight under `quota`.
fn lands_in(quota: Rect, panes: &[&Pane]) -> Option<usize> {
    panes.iter().enumerate().position(|(n, pane)| {
        let Some(input) = pane.message_box() else {
            return false;
        };
        let under = quota.x_range().intersection(input.rect.x_range());
        let at = egui::pos2(under.center(), input.rect.min.y);
        under.span() >= LEAST_UNDER
            && at.y > quota.max.y + LEAST_UNDER
            && !panes[..n].iter().any(|front| front.place.clip.contains(at))
    })
}

/// Draws what hangs and falls from the quota charts, once every window is drawn: down to the
/// message box under them, or else to the bottom bar. It passes behind whatever is in between.
pub fn end_canvas(ctx: &egui::Context) {
    if !drawing() {
        return;
    }
    ENGINE.with_borrow_mut(|e| {
        let Some(canvas) = e.canvas.take() else {
            return;
        };
        let panes = std::mem::take(&mut e.panes);
        let (Some(program), Some(bar)) = (&e.program, e.status_bar) else {
            return;
        };
        let order: Vec<egui::LayerId> = ctx.memory(|m| m.layer_ids().collect());
        let height = |p: &&Pane| order.iter().position(|l| *l == p.place.layer);
        let mut front: Vec<&Pane> = panes.iter().collect();
        front.sort_by_key(|p| std::cmp::Reverse(height(p)));
        let (mut on_canvas, mut in_panes) = (Vec::new(), vec![Vec::new(); front.len()]);
        for (number, chart) in &e.charts {
            let Some(run) = e.run_of(Kind::Quota, *number) else {
                continue;
            };
            let pane = lands_in(chart.rect, &front);
            let mut surfaces = vec![*chart, bar];
            let mut rect = chart.rect.expand2(egui::vec2(ON_BAR, 0.0));
            rect.max.y = bar.rect.min.y;
            let mut above = rect;
            let mut landing = rect.max.y;
            if let Some(n) = pane {
                let clip = front[n].place.clip;
                rect = rect.union(clip);
                // Under its rounded corners too.
                above.max.y = clip.min.y + f32::from(theme::PANE_RADIUS);
                let input = front[n].message_box();
                landing = input.map_or(landing, |s| s.rect.min.y);
                surfaces.extend(input);
                let messages = front[n].parts.iter().filter(|s| s.kind == Kind::Message);
                surfaces.extend(messages);
                surfaces.truncate(MAX_SURFACES);
            }
            let has = |kind: &Kind| surfaces.iter().any(|s| s.kind == *kind);
            let mut on = program.on.iter().filter(|h| h.kind == Kind::Quota);
            if !on.all(|h| h.needs.iter().all(has)) {
                continue;
            }
            let host = Surface {
                rect,
                radius: 0.0,
                ..*chart
            };
            let floats = gpu::uniforms(run.time, run.cycle, colors(), &host, &surfaces, &e.feed);
            let parts = column(chart.rect, rect, landing);
            let shapes = |clip: Rect| {
                let parts = parts.map(|part| part.intersect(clip));
                let drawn = parts.into_iter().filter(|part| part.is_positive());
                drawn.map(|part| gpu::shape(&program.pipeline, part, floats))
            };
            on_canvas.extend(shapes(above.intersect(canvas.clip)));
            if let Some(n) = pane {
                in_panes[n].extend(shapes(front[n].place.clip));
            }
            ask_for_next(ctx, run);
        }
        let in_panes = front.iter().map(|p| p.place).zip(in_panes);
        for (place, shapes) in [(canvas, on_canvas)].into_iter().chain(in_panes) {
            if !shapes.is_empty() {
                ctx.layer_painter(place.layer)
                    .with_clip_rect(place.clip)
                    .set(place.at, egui::Shape::Vec(shapes));
            }
        }
    });
}

/// Whether an effect is drawn behind the whole app this frame.
pub fn behind() -> bool {
    BEHIND.get()
}

/// How much of the background picture gives way to the effect behind the app, from 0 to 1.
pub fn replaced_picture() -> f32 {
    if !behind() {
        return 0.0;
    }
    ENGINE.with_borrow(|e| match &e.program {
        Some(program) if program.replaces_picture => e.fade,
        _ => 0.0,
    })
}

/// Tells the effect behind the app where the sidebar, open or collapsed, is.
pub fn mark_sidebar(rect: Rect, radius: u8) {
    if behind() {
        ENGINE.with_borrow_mut(|e| {
            e.next_sidebar = Some(Surface {
                kind: Kind::Sidebar,
                rect,
                radius: f32::from(radius),
                active: true,
            });
        });
    }
}

/// Draws the part of the effect behind the whole app that falls on `rect`, over what is painted so
/// far. Every region draws its own, as they cover each other; the parts join up.
pub fn paint_behind(ui: &egui::Ui, rect: Rect, radius: u8) {
    if !behind() || !ui.is_rect_visible(rect) {
        return;
    }
    let app = Surface {
        kind: Kind::Background,
        rect: ui.ctx().viewport_rect(),
        radius: 0.0,
        active: true,
    };
    ENGINE.with_borrow(|e| {
        let (Some(program), Some(run)) = (&e.program, e.run(Kind::Background)) else {
            return;
        };
        let surfaces: Vec<Surface> = [app].into_iter().chain(e.sidebar).collect();
        let fade = if program.replaces_picture {
            e.fade
        } else {
            1.0
        };
        // The same for a moment, so frames asked for by typing or scrolling do not draw it again.
        let time = (run.time * BEHIND_RATE).round() / BEHIND_RATE;
        let floats = gpu::uniforms(time, run.cycle, colors(), &app, &surfaces, &e.feed);
        ui.painter().add(gpu::shape_behind(
            &program.pipeline,
            app.rect.size(),
            rect,
            f32::from(radius),
            fade,
            floats,
        ));
        ask_for_next(ui.ctx(), run);
    });
}

/// The place an effect has on a surface, kept while its content is drawn over it.
pub struct Layer {
    place: egui::layers::ShapeIdx,
    host: Surface,
    run: Run,
}

/// Keeps a place on the surface `rect`, over what is painted so far. Give it back to [`end`] once
/// the content is drawn and its parts are marked. `None` when no effect draws here.
pub fn begin(ui: &egui::Ui, kind: Kind, rect: Rect, radius: u8) -> Option<Layer> {
    if !drawing() {
        return None;
    }
    ENGINE.with_borrow_mut(|e| {
        e.surfaces.clear();
        let run = e.run(kind)?;
        let program = e.program.as_ref()?;
        let on = program.on.iter().find(|h| h.kind == kind)?;
        let mut host = Surface {
            kind,
            rect,
            radius: f32::from(radius),
            active: true,
        };
        // The sidebar stands just above the bar: an effect that needs it draws down to it.
        if kind == Kind::Sidebar && on.needs.contains(&Kind::StatusBar) {
            let bar = e.status_bar?;
            host.rect.max.y = host.rect.max.y.max(bar.rect.min.y);
            e.surfaces.push(bar);
        }
        e.surfaces.push(host);
        Some(Layer {
            place: ui.painter().add(egui::Shape::Noop),
            host,
            run,
        })
    })
}

/// Draws the effect in the place [`begin`] kept, and asks for its next frame.
pub fn end(ui: &egui::Ui, layer: Option<Layer>) {
    let Some(Layer { place, host, run }) = layer else {
        return;
    };
    ENGINE.with_borrow_mut(|e| {
        let Some(program) = &e.program else { return };
        let has = |kind: &Kind| e.surfaces.iter().any(|s| s.kind == *kind);
        let needs = program.on.iter().filter(|h| h.kind == host.kind);
        if !needs.flat_map(|h| &h.needs).all(has) || !ui.is_rect_visible(host.rect) {
            return;
        }
        let floats = gpu::uniforms(run.time, run.cycle, colors(), &host, &e.surfaces, &e.feed);
        let shape = gpu::shape(&program.pipeline, host.rect, floats);
        let mut clip = ui.clip_rect();
        if host.kind == Kind::Sidebar {
            clip.max.y = clip.max.y.max(host.rect.max.y);
        }
        ui.painter().with_clip_rect(clip).set(place, shape);
        ask_for_next(ui.ctx(), run);
    });
}

#[cfg(test)]
mod tests;
