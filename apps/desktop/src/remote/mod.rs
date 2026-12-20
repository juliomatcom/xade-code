//! Remote Relay: LAN-only phone control of open and stored sessions. The app owns a `Remote`
//! (state for the modal and the event tee); the work runs on the tokio runtime in `session.rs`,
//! so a minimized window never stalls it.

mod dialog;
mod how;
mod launch;
mod relay;
mod session;
mod sleep;
mod upload;
pub(crate) mod voice;

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio::sync::watch;
use xade_remote::AnswerPayload;
use xade_runtime::AppEvent;

pub use dialog::show;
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
        voice: voice::VoiceLink,
    ) {
        self.stop();
        let (launch_tx, launch_rx) = watch::channel(Launch::default());
        self.launch = Some(launch_tx);
        let (tee_tx, tee_rx) = unbounded_channel();
        *self.tee.lock().unwrap_or_else(|e| e.into_inner()) = Some(tee_tx);
        let (ctl_tx, ctl_rx) = unbounded_channel();
        self.ctl = Some(ctl_tx);
        *self.phase.lock().unwrap_or_else(|e| e.into_inner()) = Some(Phase::Starting);
        self.manual.clear();
        rt.spawn(session::run(session::Args {
            phase: self.phase.clone(),
            ctx: ctx.clone(),
            ctl_rx,
            tee_rx,
            tee: self.tee.clone(),
            deps,
            seed,
            launch: launch_rx,
            bind: self.bind_override,
            net,
            settings,
            voice,
        }));
    }

    pub(crate) fn send(&self, c: Ctl) {
        if let Some(tx) = &self.ctl {
            let _ = tx.send(c);
        }
    }

    /// Publishes what the phone can start new sessions with; the relay sends it on when it
    /// changed. Cheap to call every frame.
    pub(crate) fn sync_launch(&self, app: &crate::app::App) {
        let Some(tx) = &self.launch else {
            return;
        };
        let now = Launch::from_app(app);
        tx.send_if_modified(|cur| {
            let changed = !cur.same(&now);
            if changed {
                *cur = now;
            }
            changed
        });
    }

    /// Ends sharing and releases everything it held.
    pub fn stop(&mut self) {
        self.send(Ctl::Stop);
        self.ctl = None;
        self.launch = None;
        *self.tee.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}
