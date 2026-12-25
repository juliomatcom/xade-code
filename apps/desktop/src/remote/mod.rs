//! Remote Relay: LAN-only phone control of open and stored sessions. The app owns a `Remote`
//! (state for the modal and the event tee); the work runs on the tokio runtime in `session.rs`,
//! so a minimized window never stalls it.

mod dialog;
mod how;
mod image;
mod launch;
mod pairing;
mod relay;
mod session;
mod sleep;
mod upload;
pub(crate) mod voice;

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio::sync::watch;
use xade_core::SessionId;
use xade_remote::AnswerPayload;
use xade_runtime::AppEvent;

pub use dialog::{resume_if_saved, show};
use launch::Launch;
use relay::{Deps, Seed};

/// Where the app tees every `AppEvent` while sharing; `None` otherwise, so an idle relay costs
/// one uncontended lock per event.
pub type Tee = Arc<Mutex<Option<UnboundedSender<AppEvent>>>>;

#[derive(Debug, Clone, PartialEq)]
pub enum Phase {
    Idle,
    Starting,
    Waiting {
        qr_url: String,
        /// When the QR's one-tap link expires.
        expires_at: Instant,
        /// When a pasted answer stops being accepted (later than `expires_at`).
        paste_until: Instant,
        net: xade_remote::NetInfo,
    },
    /// A phone answered; the secure link is being set up.
    Connecting {
        since: Instant,
        /// When the attempt gives up.
        deadline: Instant,
        stage: xade_remote::LinkStage,
    },
    Awaiting {
        code: u16,
    },
    Connected {
        since: Instant,
        sessions: usize,
        code: u16,
        metrics: Option<xade_remote::LinkMetrics>,
        net: xade_remote::NetInfo,
    },
    /// The phone dropped or was suspended; waiting for it to reconnect without a new QR.
    Reconnecting,
    /// The phone left, or was lost, after pairing.
    Disconnected,
    Expired,
    Failed(Failure),
}

impl Phase {
    /// Whether a run is in progress (the top-bar button is lit).
    pub fn is_sharing(&self) -> bool {
        matches!(
            self,
            Phase::Starting
                | Phase::Waiting { .. }
                | Phase::Connecting { .. }
                | Phase::Awaiting { .. }
                | Phase::Connected { .. }
                | Phase::Reconnecting
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    /// No local network address to serve on.
    NoLan,
    /// The phone answered but its secure link never came up.
    Unreachable,
    Other(String),
}

pub(crate) enum Ctl {
    Stop,
    Regenerate,
    Approve,
    Reject,
    Manual(AnswerPayload),
    /// The app is exiting: stop cleanly but keep the saved pairing.
    Exit,
    /// A turn ended (with its prompt id, if any); the relay sends its card if subscribed.
    TurnRecorded {
        session: SessionId,
        prompt_id: Option<uuid::Uuid>,
    },
}

/// Unix milliseconds of an `OffsetDateTime`.
pub(crate) fn millis(t: time::OffsetDateTime) -> i64 {
    (t.unix_timestamp_nanos() / 1_000_000) as i64
}

/// What makes a passing check out of date: the desktop start and each workspace's last edit,
/// both in unix milliseconds, published by the UI thread to the relay.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StaleTimes {
    pub app_started_at: i64,
    pub edits: HashMap<PathBuf, i64>,
    pub files: HashMap<PathBuf, i64>,
}

impl StaleTimes {
    pub(crate) fn from_app(app: &crate::app::App) -> Self {
        StaleTimes {
            app_started_at: millis(app.app_started_at),
            edits: app
                .workspace_last_edit
                .iter()
                .filter_map(|(root, at)| at.newest().map(|at| (root.clone(), millis(at))))
                .collect(),
            files: app
                .workspace_last_edit
                .iter()
                .filter_map(|(root, at)| at.files.map(|at| (root.clone(), millis(at))))
                .collect(),
        }
    }

    /// The later of the desktop start and the workspace folder's last edit.
    pub(crate) fn before(&self, cwd: &Path) -> i64 {
        self.app_started_at
            .max(self.edits.get(cwd).copied().unwrap_or(i64::MIN))
    }

    /// The later of the desktop start and the workspace folder's last non-lockfile edit.
    pub(crate) fn files_before(&self, cwd: &Path) -> i64 {
        self.app_started_at
            .max(self.files.get(cwd).copied().unwrap_or(i64::MIN))
    }
}

/// Tells a running relay that a turn was recorded; cheap and safe to move to a background task.
#[derive(Clone)]
pub(crate) struct TurnRecorder(Option<UnboundedSender<Ctl>>);

impl TurnRecorder {
    pub(crate) fn send(self, session: SessionId, prompt_id: Option<uuid::Uuid>) {
        if let Some(tx) = self.0 {
            let _ = tx.send(Ctl::TurnRecorded { session, prompt_id });
        }
    }
}

#[derive(Default)]
pub struct Remote {
    /// The modal is showing.
    pub open: bool,
    /// The pasted answer in the modal's fallback field.
    pub manual: String,
    /// The pasted answer did not parse.
    pub manual_invalid: bool,
    /// Bind to this address instead of the LAN one (tests use loopback).
    pub bind_override: Option<Ipv4Addr>,
    phase: Arc<Mutex<Option<Phase>>>,
    ctl: Option<UnboundedSender<Ctl>>,
    pub tee: Tee,
    /// The confirmation was showing last frame, to open the modal once when it appears.
    was_awaiting: bool,
    qr: Option<(String, dialog::QrMatrix)>,
    /// The QR link "New code" replaces and when it was asked, until a new link shows.
    regenerating: Option<(String, std::time::Instant)>,
    /// What the phone can start new sessions with, while sharing.
    launch: Option<watch::Sender<Launch>>,
    /// Start and last-edit times that decide which checks are out of date.
    stale: Option<watch::Sender<StaleTimes>>,
    /// The running session task, so exit can wait for it to clean up.
    task: Option<tokio::task::JoinHandle<()>>,
}

impl Remote {
    pub fn phase(&self) -> Phase {
        self.phase
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or(Phase::Idle)
    }

    pub fn is_connected(&self) -> bool {
        matches!(self.phase(), Phase::Connected { .. })
    }

    /// How many devices are connected now; a relay pairs one at a time today.
    pub fn connected_devices(&self) -> usize {
        usize::from(self.is_connected())
    }

    /// Starts sharing: pairs one phone, then relays until it leaves or `stop`.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        &mut self,
        rt: &tokio::runtime::Handle,
        ctx: &egui::Context,
        deps: Deps,
        seed: Seed,
        net: xade_remote::NetOptions,
        settings: Option<std::path::PathBuf>,
        pairing_path: Option<std::path::PathBuf>,
        voice: voice::VoiceLink,
    ) {
        self.begin(
            rt,
            ctx,
            deps,
            seed,
            net,
            settings,
            pairing_path,
            voice,
            false,
        );
    }

    /// Resumes listening for a saved-paired phone without pairing again.
    #[allow(clippy::too_many_arguments)]
    pub fn resume(
        &mut self,
        rt: &tokio::runtime::Handle,
        ctx: &egui::Context,
        deps: Deps,
        seed: Seed,
        net: xade_remote::NetOptions,
        settings: Option<std::path::PathBuf>,
        pairing_path: Option<std::path::PathBuf>,
        voice: voice::VoiceLink,
    ) {
        self.begin(
            rt,
            ctx,
            deps,
            seed,
            net,
            settings,
            pairing_path,
            voice,
            true,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn begin(
        &mut self,
        rt: &tokio::runtime::Handle,
        ctx: &egui::Context,
        deps: Deps,
        seed: Seed,
        net: xade_remote::NetOptions,
        settings: Option<std::path::PathBuf>,
        pairing_path: Option<std::path::PathBuf>,
        voice: voice::VoiceLink,
        resume: bool,
    ) {
        self.stop();
        let (launch_tx, launch_rx) = watch::channel(Launch::default());
        self.launch = Some(launch_tx);
        let (stale_tx, stale_rx) = watch::channel(StaleTimes::default());
        self.stale = Some(stale_tx);
        let (tee_tx, tee_rx) = unbounded_channel();
        let tee_self = tee_tx.clone();
        *self.tee.lock().unwrap_or_else(|e| e.into_inner()) = Some(tee_tx);
        let (ctl_tx, ctl_rx) = unbounded_channel();
        self.ctl = Some(ctl_tx);
        // A fresh phase slot per run, so a stopping run cannot overwrite the next run's phase.
        let phase = Arc::new(Mutex::new(Some(if resume {
            Phase::Idle
        } else {
            Phase::Starting
        })));
        self.phase = phase.clone();
        self.manual.clear();
        self.task = Some(rt.spawn(session::run(session::Args {
            phase,
            ctx: ctx.clone(),
            ctl_rx,
            tee_rx,
            tee: self.tee.clone(),
            tee_self,
            deps,
            seed,
            launch: launch_rx,
            stale: stale_rx,
            bind: self.bind_override,
            net,
            settings,
            pairing_path,
            voice,
            resume,
        })));
    }

    pub(crate) fn send(&self, c: Ctl) {
        if let Some(tx) = &self.ctl {
            let _ = tx.send(c);
        }
    }

    /// A sender a background task can use after writing a turn's record.
    pub(crate) fn turn_recorder(&self) -> TurnRecorder {
        TurnRecorder(self.ctl.clone())
    }

    /// Test hook: installs a control channel and returns its receiver so tests can see turn
    /// notifications without starting the relay task.
    #[cfg(test)]
    pub(crate) fn capture_turn_notifications(
        &mut self,
    ) -> tokio::sync::mpsc::UnboundedReceiver<Ctl> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        self.ctl = Some(tx);
        rx
    }

    /// Publishes what the phone can start new sessions with; the relay sends it on when it
    /// changed. Cheap to call every frame.
    pub(crate) fn sync_launch(&self, app: &crate::app::App) {
        self.sync_stale(app);
        let Some(tx) = &self.launch else {
            return;
        };
        if tx.is_closed() {
            return;
        }
        let now = Launch::from_app(app);
        tx.send_if_modified(|cur| {
            let changed = !cur.same(&now);
            if changed {
                *cur = now;
            }
            changed
        });
    }

    /// Publishes the times that make checks out of date; sent only when they change.
    pub(crate) fn sync_stale(&self, app: &crate::app::App) {
        let Some(tx) = &self.stale else {
            return;
        };
        if tx.is_closed() {
            return;
        }
        let now = StaleTimes::from_app(app);
        tx.send_if_modified(|cur| {
            if *cur == now {
                return false;
            }
            *cur = now;
            true
        });
    }

    /// Ends sharing and releases everything it held.
    pub fn stop(&mut self) {
        self.send(Ctl::Stop);
        self.ctl = None;
        self.launch = None;
        self.stale = None;
        *self.tee.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Ends sharing for app exit: tells the run to stop cleanly (keeping the saved pairing),
    /// waits briefly for it to finish so a preceding `stop` can still delete the file, and is
    /// safe to call more than once.
    pub fn exit(&mut self, rt: &tokio::runtime::Handle) {
        if self.ctl.is_some() {
            self.send(Ctl::Exit);
            self.ctl = None;
            self.launch = None;
            self.stale = None;
            *self.tee.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        if let Some(handle) = self.task.take() {
            // The timer must be built inside the runtime; callers on the UI thread have none.
            let _ =
                rt.block_on(async { tokio::time::timeout(Duration::from_secs(1), handle).await });
        }
    }
}
