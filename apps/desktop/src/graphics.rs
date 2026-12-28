//! Keeps the app open whatever the graphics card does.
//!
//! Without a handler wgpu ends the process on any error it reports, and a panic inside a window
//! event always does, as the system's event code cannot unwind. So [`Health::watch`] takes the
//! errors, and [`Guarded`] stands between the system and eframe to stop panics there.

use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui_wgpu::{wgpu, SurfaceConfig};
use eframe::{egui, EframeWinitApplication, UserEvent};
use winit::application::ApplicationHandler;
use winit::event_loop::ActiveEventLoop;

/// The same error is logged once in this time.
const LOG_AGAIN: Duration = Duration::from_secs(5);
/// How soon a failed frame is drawn again, and how soon once that keeps failing.
const RETRY: Duration = Duration::from_millis(50);
const SLOW_RETRY: Duration = Duration::from_secs(1);
const MANY_FAILURES: u32 = 10;
/// So many panics in a row, with no whole frame in between, and the window is beyond repair.
const TOO_MANY_PANICS: u32 = 20;
/// A copy that fails sooner than this after being reopened is not reopened again.
const LASTED: Duration = Duration::from_secs(60);

/// What went wrong with the graphics so far, shared by whoever finds out.
#[derive(Clone, Default)]
pub struct Health(Arc<State>);

#[derive(Default)]
struct State {
    /// An error since the last frame.
    failed: AtomicBool,
    /// Frames in a row that had one.
    failures: AtomicU32,
    /// The surface is to go back to its usual settings.
    restore: AtomicBool,
    panics: AtomicU32,
    /// One since the last frame began.
    panicked: AtomicBool,
    lost: AtomicBool,
    logged: Mutex<Option<(String, Instant)>>,
    /// Unsaved files are copied once, however often the app is told to exit.
    keeping: AtomicBool,
    kept: AtomicU32,
}

impl Health {
    /// Takes the errors of `device`, the one the window is drawn with.
    pub fn watch(&self, device: &wgpu::Device, ctx: &egui::Context) {
        let (health, repaint) = (self.clone(), ctx.clone());
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
            health.fail(&error.to_string(), &repaint);
        }));
        let (health, repaint) = (self.clone(), ctx.clone());
        device.set_device_lost_callback(move |reason, message| {
            // Closing the window ends the device too.
            if reason != wgpu::DeviceLostReason::Destroyed {
                tracing::error!(%message, "the graphics card was lost");
                health.0.lost.store(true, Ordering::Release);
                repaint.request_repaint();
            }
        });
    }

    fn fail(&self, error: &str, ctx: &egui::Context) {
        let mut logged = self.0.logged.lock().unwrap_or_else(PoisonError::into_inner);
        let again = logged
            .as_ref()
            .is_some_and(|(last, at)| last == error && at.elapsed() < LOG_AGAIN);
        if !again {
            tracing::error!(%error, "graphics error; drawing again");
            *logged = Some((error.to_owned(), Instant::now()));
        }
        drop(logged);
        self.0.failed.store(true, Ordering::Release);
        let many = self.0.failures.load(Ordering::Acquire) >= MANY_FAILURES;
        ctx.request_repaint_after(if many { SLOW_RETRY } else { RETRY });
    }

    /// At the start of a frame: the settings the window's surface needs. After an error they
    /// differ for one frame, as only a change makes egui set the surface up again, at the size the
    /// window has now.
    pub fn surface(&self, usual: SurfaceConfig, ctx: &egui::Context) -> SurfaceConfig {
        if !self.0.panicked.swap(false, Ordering::AcqRel) {
            self.0.panics.store(0, Ordering::Release);
        }
        if self.0.failed.swap(false, Ordering::AcqRel) {
            self.0.failures.fetch_add(1, Ordering::AcqRel);
            // Every other one, so each differs from the one before.
            if !self.0.restore.swap(true, Ordering::AcqRel) {
                ctx.request_repaint();
                let latency = usual.desired_maximum_frame_latency.unwrap_or(2);
                return SurfaceConfig {
                    desired_maximum_frame_latency: Some(if latency == 2 { 1 } else { 2 }),
                    ..usual
                };
            }
        } else if !self.0.restore.load(Ordering::Acquire) {
            self.0.failures.store(0, Ordering::Release);
        }
        self.0.restore.store(false, Ordering::Release);
        usual
    }

    /// Whether the window can no longer be drawn, and only a new one helps.
    pub fn is_gone(&self) -> bool {
        self.0.lost.load(Ordering::Acquire)
            || self.0.panics.load(Ordering::Acquire) >= TOO_MANY_PANICS
    }

    /// Whether the unsaved files are to be copied now: once, when the window is gone.
    pub fn keep_now(&self) -> bool {
        self.is_gone() && !self.0.keeping.swap(true, Ordering::AcqRel)
    }

    pub fn note_kept(&self) {
        self.0.kept.fetch_add(1, Ordering::AcqRel);
    }

    /// How many were copied.
    pub fn kept(&self) -> u32 {
        self.0.kept.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub fn lose(&self) {
        self.0.lost.store(true, Ordering::Release);
    }

    fn note_panic(&self) {
        self.0.panicked.store(true, Ordering::Release);
        self.0.panics.fetch_add(1, Ordering::AcqRel);
    }
}

/// The egui context of the window, once it is open.
pub type Opened = Rc<RefCell<Option<egui::Context>>>;

/// eframe's window, whose panics end only the event they happen in.
pub struct Guarded<'a> {
    pub window: EframeWinitApplication<'a>,
    pub health: Health,
    pub opened: Opened,
}

impl Guarded<'_> {
    fn run(&mut self, events: &ActiveEventLoop, step: impl FnOnce(&mut EframeWinitApplication)) {
        let window = &mut self.window;
        let opened = self.opened.borrow().clone();
        // The panic hook has logged what is caught here.
        if catch_unwind(AssertUnwindSafe(|| step(window))).is_err() {
            match opened {
                Some(ctx) => {
                    self.health.note_panic();
                    ctx.request_repaint_after(RETRY);
                }
                // With no window yet there is nothing to keep open: `run` ends with an error.
                None => events.exit(),
            }
        }
        if self.health.is_gone() && !events.exiting() {
            events.exit();
        }
    }
}

impl ApplicationHandler<UserEvent> for Guarded<'_> {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        self.run(events, |w| w.resumed(events));
    }

    fn window_event(
        &mut self,
        events: &ActiveEventLoop,
        id: winit::window::WindowId,
        event: winit::event::WindowEvent,
    ) {
        self.run(events, |w| w.window_event(events, id, event));
    }

    fn new_events(&mut self, events: &ActiveEventLoop, cause: winit::event::StartCause) {
        self.run(events, |w| w.new_events(events, cause));
    }

    fn user_event(&mut self, events: &ActiveEventLoop, event: UserEvent) {
        self.run(events, |w| w.user_event(events, event));
    }

    fn device_event(
        &mut self,
        events: &ActiveEventLoop,
        id: winit::event::DeviceId,
        event: winit::event::DeviceEvent,
    ) {
        self.run(events, |w| w.device_event(events, id, event));
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        self.run(events, |w| w.about_to_wait(events));
    }

    fn suspended(&mut self, events: &ActiveEventLoop) {
        self.run(events, |w| w.suspended(events));
    }

    fn exiting(&mut self, events: &ActiveEventLoop) {
        self.run(events, |w| w.exiting(events));
    }

    fn memory_warning(&mut self, events: &ActiveEventLoop) {
        self.run(events, |w| w.memory_warning(events));
    }
}

/// Left in the data folder for the copy of the app that takes over.
const NOTE: &str = "reopened";

/// Where unsaved text goes when the app has to reopen.
pub fn kept_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("unsaved")
}

/// When the copy before this one had to be reopened, how many unsaved files it copied. Told once.
pub fn was_reopened(data_dir: &Path) -> Option<u32> {
    let path = data_dir.join(NOTE);
    let note = std::fs::read_to_string(&path).ok()?;
    std::fs::remove_file(path).ok()?;
    Some(note.trim().parse().unwrap_or(0))
}

/// Whether to start another copy, for one that ran for `lasted`: not when it took over from one
/// that failed, and failed at once itself.
pub fn may_reopen(reopened: bool, lasted: Duration) -> bool {
    !reopened || lasted >= LASTED
}

/// Tells the next copy that it takes over from this one, which copied `kept` unsaved files.
pub fn leave_note(data_dir: &Path, kept: u32) {
    if let Err(error) = std::fs::write(data_dir.join(NOTE), kept.to_string()) {
        tracing::warn!(%error, "could not leave a note for the reopened app");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn device() -> (wgpu::Device, wgpu::Queue) {
        let rs = egui_kittest::wgpu::create_render_state(
            egui_kittest::wgpu::default_wgpu_setup(),
            eframe::egui_wgpu::RendererOptions::PREDICTABLE,
        );
        (rs.device.clone(), rs.queue.clone())
    }

    fn break_something(device: &wgpu::Device) {
        let _ = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::MAX,
            usage: wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: false,
        });
    }

    #[test]
    fn a_graphics_error_sets_the_surface_up_again_and_nothing_more() {
        let (device, _queue) = device();
        let (health, ctx) = (Health::default(), egui::Context::default());
        health.watch(&device, &ctx);
        let usual = SurfaceConfig::LOW_LATENCY;
        assert_eq!(health.surface(usual, &ctx), usual);
        break_something(&device);
        let other = health.surface(usual, &ctx);
        assert_ne!(other, usual);
        assert_eq!(health.surface(usual, &ctx), usual);
        assert_eq!(health.surface(usual, &ctx), usual);
        // While it keeps failing, every frame differs from the one before.
        let mut last = usual;
        for _ in 0..30 {
            break_something(&device);
            let now = health.surface(usual, &ctx);
            assert_ne!(now, last);
            last = now;
        }
        assert!(!health.is_gone());
    }

    #[test]
    fn only_panics_with_no_whole_frame_in_between_give_the_window_up() {
        let (health, ctx) = (Health::default(), egui::Context::default());
        for _ in 0..3 {
            (1..TOO_MANY_PANICS).for_each(|_| health.note_panic());
            assert!(!health.is_gone());
            health.surface(SurfaceConfig::LOW_LATENCY, &ctx);
            health.surface(SurfaceConfig::LOW_LATENCY, &ctx);
        }
        // Each frame begins well and then fails to be drawn.
        for _ in 0..TOO_MANY_PANICS {
            health.surface(SurfaceConfig::LOW_LATENCY, &ctx);
            health.note_panic();
        }
        assert!(health.is_gone());
    }

    #[test]
    fn a_copy_that_fails_at_once_is_not_reopened_forever() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(was_reopened(dir.path()), None);
        leave_note(dir.path(), 2);
        assert_eq!(was_reopened(dir.path()), Some(2));
        assert_eq!(was_reopened(dir.path()), None, "told once");
        let soon = Duration::from_secs(5);
        assert!(may_reopen(false, soon));
        assert!(!may_reopen(true, soon));
        assert!(may_reopen(true, LASTED));
    }
}
