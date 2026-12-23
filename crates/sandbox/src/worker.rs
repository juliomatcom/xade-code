//! Non-blocking worker thread host for one sandbox child view.
//!
//! The UI thread never calls [`SandboxClient`] directly. A dedicated OS thread owns the child for
//! its entire lifetime (important on Linux because `die_with_parent` follows the spawning thread).
//!
//! Frames are kept in a single shared slot: the worker will not start another render until the UI
//! takes the previous frame with [`SandboxWorker::take_frame`]. Lifecycle events use the ordinary
//! event channel.

use std::ffi::OsString;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use crate::client::SandboxClient;
use crate::protocol::{FrameReq, Hello, InitShader};
use crate::{SandboxError, SandboxTimeouts, WorkerErrorKind};

/// Latest-wins frame and parameter update submitted by the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameUpdate {
    pub width: u32,
    pub height: u32,
    pub dt: f32,
    pub time: f32,
    pub mouse_x: f32,
    pub mouse_y: f32,
    pub mouse_down: bool,
    pub sliders: Vec<f32>,
}

impl FrameUpdate {
    pub fn new(width: u32, height: u32, dt: f32, time: f32) -> Self {
        Self {
            width,
            height,
            dt,
            time,
            mouse_x: 0.0,
            mouse_y: 0.0,
            mouse_down: false,
            sliders: Vec::new(),
        }
    }
}

/// One rendered frame held in the worker's single shared slot.
#[derive(Debug, Clone)]
pub struct WorkerFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub frame_ms: f32,
}

#[derive(Debug, Clone)]
pub enum WorkerEvent {
    Ready(Hello),
    /// A frame is available in the shared slot; call [`SandboxWorker::take_frame`].
    Frame {
        width: u32,
        height: u32,
        frame_ms: f32,
    },
    Error {
        kind: WorkerErrorKind,
        message: String,
    },
    Exited,
}

struct SharedState {
    pending: Option<FrameUpdate>,
    stop: bool,
    frame: Option<WorkerFrame>,
}

type Shared = Arc<(Mutex<SharedState>, Condvar)>;

pub struct SandboxWorker {
    state: Shared,
    events: Receiver<WorkerEvent>,
}

impl SandboxWorker {
    /// Starts the dedicated worker thread and returns immediately.
    ///
    /// The worker spawns the child, sends `Ready(Hello)` after the shader initializes, and renders
    /// one frame per UI request. A rendered frame stays in the single shared slot until
    /// [`Self::take_frame`] takes it; the worker will not render ahead while it is unread.
    /// `on_event` is called after each event (for example to call
    /// `egui::Context::request_repaint`).
    pub fn spawn(
        program: OsString,
        args: Vec<OsString>,
        init: InitShader,
        on_event: Option<Box<dyn Fn() + Send>>,
    ) -> Result<Self, SandboxError> {
        Self::spawn_with_timeouts(program, args, init, on_event, SandboxTimeouts::default())
    }

    /// Like [`Self::spawn`], with explicit parent timeout values.
    pub fn spawn_with_timeouts(
        program: OsString,
        args: Vec<OsString>,
        init: InitShader,
        on_event: Option<Box<dyn Fn() + Send>>,
        timeouts: SandboxTimeouts,
    ) -> Result<Self, SandboxError> {
        let state: Shared = Arc::new((
            Mutex::new(SharedState {
                pending: None,
                stop: false,
                frame: None,
            }),
            Condvar::new(),
        ));
        let (event_tx, event_rx) = mpsc::channel();
        let thread_state = state.clone();
        std::thread::Builder::new()
            .name("xade-sandbox-worker".into())
            .spawn(move || {
                worker_main(
                    program,
                    args,
                    init,
                    on_event,
                    timeouts,
                    thread_state,
                    event_tx,
                );
            })
            .map_err(SandboxError::Io)?;
        Ok(Self {
            state,
            events: event_rx,
        })
    }

    /// Submits the latest frame/parameter update; returns immediately and replaces any pending update.
    pub fn request_frame(&self, update: FrameUpdate) {
        let (lock, wake) = &*self.state;
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.stop {
            return;
        }
        let previous = state.pending.take();
        state.pending = Some(merge_update(previous, update));
        wake.notify_all();
    }

    /// Takes the newest rendered frame from the shared slot, freeing the worker to render again.
    pub fn take_frame(&self) -> Option<WorkerFrame> {
        let (lock, wake) = &*self.state;
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let frame = state.frame.take();
        if frame.is_some() {
            wake.notify_all();
        }
        frame
    }

    /// Signals the worker thread to stop and returns immediately without joining it.
    pub fn stop(&self) {
        let (lock, wake) = &*self.state;
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.stop = true;
        state.pending = None;
        wake.notify_all();
    }

    /// Receives lifecycle and frame-available events on the caller's thread.
    pub fn events(&self) -> &Receiver<WorkerEvent> {
        &self.events
    }
}

impl Drop for SandboxWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

fn merge_update(previous: Option<FrameUpdate>, update: FrameUpdate) -> FrameUpdate {
    let Some(previous) = previous else {
        return update;
    };
    // Latest numeric/parameter values win, but keep elapsed time and a press before release.
    let pressed = previous.mouse_down || update.mouse_down;
    let mut merged = update;
    merged.dt += previous.dt;
    merged.mouse_down = pressed;
    merged
}

fn worker_main(
    program: OsString,
    args: Vec<OsString>,
    init: InitShader,
    on_event: Option<Box<dyn Fn() + Send>>,
    timeouts: SandboxTimeouts,
    state: Shared,
    event_tx: Sender<WorkerEvent>,
) {
    let mut client = match SandboxClient::spawn_with_timeouts(&program, &args, timeouts) {
        Ok(client) => client,
        Err(error) => {
            emit(
                &event_tx,
                &on_event,
                WorkerEvent::Error {
                    kind: error.kind(),
                    message: error.to_string(),
                },
            );
            emit(&event_tx, &on_event, WorkerEvent::Exited);
            return;
        }
    };
    let hello = client.hello().clone();
    if let Err(error) = client.init_shader(&init) {
        emit(
            &event_tx,
            &on_event,
            WorkerEvent::Error {
                kind: error.kind(),
                message: error.to_string(),
            },
        );
        drop(client);
        emit(&event_tx, &on_event, WorkerEvent::Exited);
        return;
    }
    emit(&event_tx, &on_event, WorkerEvent::Ready(hello));

    loop {
        let update = {
            let (lock, wake) = &*state;
            let mut shared = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            loop {
                if shared.stop {
                    break None;
                }
                if shared.frame.is_none() {
                    if let Some(update) = shared.pending.take() {
                        break Some(update);
                    }
                }
                shared = wake
                    .wait(shared)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        };
        let Some(update) = update else {
            // Release the state lock before blocking cleanup (kill/wait/join).
            drop(client);
            emit(&event_tx, &on_event, WorkerEvent::Exited);
            return;
        };
        let req = FrameReq {
            width: update.width,
            height: update.height,
            dt: update.dt,
            time: update.time,
            mouse_x: update.mouse_x,
            mouse_y: update.mouse_y,
            mouse_down: update.mouse_down,
            sliders: update.sliders,
        };
        let started = Instant::now();
        match client.request_frame(req) {
            Ok(rgba) => {
                let frame_ms = started.elapsed().as_secs_f32() * 1000.0;
                let stored = {
                    let (lock, wake) = &*state;
                    let mut shared = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    if shared.stop {
                        false
                    } else {
                        shared.frame = Some(WorkerFrame {
                            width: update.width,
                            height: update.height,
                            rgba,
                            frame_ms,
                        });
                        wake.notify_all();
                        true
                    }
                };
                if !stored {
                    break;
                }
                emit(
                    &event_tx,
                    &on_event,
                    WorkerEvent::Frame {
                        width: update.width,
                        height: update.height,
                        frame_ms,
                    },
                );
            }
            Err(error) => {
                emit(
                    &event_tx,
                    &on_event,
                    WorkerEvent::Error {
                        kind: error.kind(),
                        message: error.to_string(),
                    },
                );
                break;
            }
        }
    }
    drop(client);
    emit(&event_tx, &on_event, WorkerEvent::Exited);
}

fn emit(tx: &Sender<WorkerEvent>, on_event: &Option<Box<dyn Fn() + Send>>, event: WorkerEvent) {
    let _ = tx.send(event);
    if let Some(callback) = on_event {
        callback();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_keeps_mouse_press_and_sums_dt() {
        let mut press = FrameUpdate::new(320, 180, 0.01, 1.0);
        press.mouse_x = 10.0;
        press.mouse_down = true;
        press.sliders = vec![0.25];
        let mut release = FrameUpdate::new(640, 360, 0.02, 2.0);
        release.mouse_x = 20.0;
        release.mouse_down = false;
        release.sliders = vec![0.75];
        let merged = merge_update(Some(press), release);
        assert_eq!(merged.width, 640);
        assert_eq!(merged.time, 2.0);
        assert_eq!(merged.sliders, vec![0.75]);
        assert_eq!(merged.mouse_x, 20.0);
        assert!(merged.mouse_down);
        assert!((merged.dt - 0.03).abs() < 1e-6);
    }
}
