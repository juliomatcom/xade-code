//! One sharing run: pair a phone, wait for the user's Allow, then relay until it ends.

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use xade_remote::{
    ClientMsg, HostEvent, HostMsg, NetOptions, PendingHost, RemoteError, RemoteHost, SavedPairing,
    PAIR_TTL,
};
use xade_runtime::AppEvent;

use super::relay::{Deps, Relay, Seed};
use super::sleep::SleepGuard;
use super::{Ctl, Failure, Phase, StaleTimes, Tee};

pub(super) struct Args {
    pub phase: Arc<Mutex<Option<Phase>>>,
    pub ctx: egui::Context,
    pub ctl_rx: UnboundedReceiver<Ctl>,
    pub tee_rx: UnboundedReceiver<AppEvent>,
    pub tee: Tee,
    /// This run's sender in `tee`, so finishing only clears its own entry.
    pub tee_self: UnboundedSender<AppEvent>,
    pub deps: Deps,
    pub seed: Seed,
    pub launch: tokio::sync::watch::Receiver<super::Launch>,
    pub stale: tokio::sync::watch::Receiver<StaleTimes>,
    pub bind: Option<Ipv4Addr>,
    pub net: NetOptions,
    /// Where a first picked UDP port is saved, so it stays the same from then on.
    pub settings: Option<std::path::PathBuf>,
    /// Where the saved pairing lives, so closing Xade keeps the phone paired.
    pub pairing_path: Option<PathBuf>,
    /// The desktop's voice input, which transcribes the phone's recordings.
    pub voice: super::voice::VoiceLink,
    /// Resume listening for a saved-paired phone instead of pairing a new one.
    pub resume: bool,
}

struct Run {
    phase: Arc<Mutex<Option<Phase>>>,
    ctx: egui::Context,
    ctl_rx: UnboundedReceiver<Ctl>,
    tee_rx: UnboundedReceiver<AppEvent>,
    relay: Relay,
    /// Wakes the link when what the phone can start sessions with changed.
    launch: tokio::sync::watch::Receiver<super::Launch>,
    /// Wakes the link when the start/last-edit times changed.
    stale: tokio::sync::watch::Receiver<StaleTimes>,
    net: NetOptions,
    settings: Option<std::path::PathBuf>,
    pairing_path: Option<PathBuf>,
    /// The phone's transcriptions as they finish.
    voice_rx: UnboundedReceiver<HostMsg>,
    /// Pictures loaded for the phone, one at a time.
    image_rx: UnboundedReceiver<super::image::ImageDelivery>,
    /// Wakes the link when voice input became ready or stopped being.
    voice_state: tokio::sync::watch::Receiver<super::voice::VoiceState>,
}

impl Run {
    fn set(&self, p: Phase) {
        *self.phase.lock().unwrap_or_else(|e| e.into_inner()) = Some(p);
        self.ctx.request_repaint();
    }
}

pub(super) async fn run(a: Args) {
    let (voice_tx, voice_rx) = tokio::sync::mpsc::unbounded_channel();
    let voice_state = a.voice.state.clone();
    let dictations = super::voice::Dictations::new(a.voice, voice_tx);
    let mut relay = Relay::new(a.deps, a.seed, a.launch.clone())
        .with_voice(dictations)
        .with_stale(a.stale.clone());
    let Some(image_rx) = relay.take_image_rx() else {
        return;
    };
    let mut r = Run {
        phase: a.phase,
        ctx: a.ctx,
        ctl_rx: a.ctl_rx,
        tee_rx: a.tee_rx,
        relay,
        launch: a.launch,
        stale: a.stale,
        net: a.net,
        settings: a.settings,
        pairing_path: a.pairing_path,
        voice_rx,
        image_rx,
        voice_state,
    };
    let end = go(&mut r, a.bind, a.resume).await;
    {
        let mut tee = a.tee.lock().unwrap_or_else(|e| e.into_inner());
        if tee
            .as_ref()
            .is_some_and(|cur| cur.same_channel(&a.tee_self))
        {
            *tee = None;
        }
    }
    r.set(end);
}

async fn save_pairing(path: &Option<PathBuf>, pairing: Option<SavedPairing>) {
    let (Some(path), Some(pairing)) = (path.clone(), pairing) else {
        return;
    };
    let _ = tokio::task::spawn_blocking(move || {
        if let Err(e) = super::pairing::save(&path, &pairing) {
            tracing::warn!(error = %e, "remote: could not save pairing");
        }
    })
    .await;
}

async fn delete_pairing(path: &Option<PathBuf>) {
    let Some(path) = path.clone() else {
        return;
    };
    let _ = tokio::task::spawn_blocking(move || super::pairing::delete(&path)).await;
}

async fn load_pairing(path: &Option<PathBuf>) -> Option<SavedPairing> {
    let path = path.clone()?;
    tokio::task::spawn_blocking(move || super::pairing::load(&path))
        .await
        .ok()
        .flatten()
}

/// How long the secure link may take to come up once a phone has answered. Generous: the usual
/// delay is the phone's browser sitting in the background. With UDP blocked (a firewall, AP
/// isolation) it never comes up.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(120);
/// How often the connecting stage is re-read for the dialog.
const CONNECT_PROGRESS: Duration = Duration::from_millis(250);

fn failure(e: RemoteError) -> Phase {
    Phase::Failed(match e {
        RemoteError::NoLan => Failure::NoLan,
        e => Failure::Other(e.to_string()),
    })
}

async fn go(r: &mut Run, bind: Option<Ipv4Addr>, resume: bool) -> Phase {
    if resume {
        return go_resume(r, bind).await;
    }
    let ip = match bind {
        Some(ip) => ip,
        None => match xade_remote::primary_lan_ipv4() {
            Ok(ip) => ip,
            Err(e) => return failure(e),
        },
    };
    let mut host = match pair(r, ip).await {
        Ok(Paired::Host(h)) => *h,
        Ok(Paired::Stopped) => return Phase::Idle,
        Ok(Paired::Exit) => return Phase::Idle,
        Err(RemoteError::Expired) => return Phase::Expired,
        Err(e) => return failure(e),
    };
    match approval(r, &mut host).await {
        Approval::Allowed => {}
        Approval::Stopped => {
            host.shutdown();
            return Phase::Idle;
        }
        Approval::Exit => {
            host.shutdown();
            return Phase::Idle;
        }
        Approval::Lost => {
            host.shutdown();
            return Phase::Disconnected;
        }
        Approval::TimedOut => {
            host.shutdown();
            return Phase::Failed(Failure::Unreachable);
        }
    }
    host.approve();
    let reconnect_token = host.enable_reconnect();
    let end = connected(r, &mut host, Some(&reconnect_token)).await;
    finish_end(r, &mut host, end).await
}

/// Resumes listening for a saved-paired phone across a desktop restart.
async fn go_resume(r: &mut Run, bind: Option<Ipv4Addr>) -> Phase {
    let Some(saved) = load_pairing(&r.pairing_path).await else {
        return Phase::Idle;
    };
    r.set(Phase::Reconnecting);
    let mut resume_attempts = 1u8;
    loop {
        let ip = match bind {
            Some(ip) => ip,
            None => match xade_remote::primary_lan_ipv4() {
                Ok(ip) => ip,
                Err(RemoteError::NoLan) => {
                    if let Some(phase) = retry_wait(r).await {
                        return phase;
                    }
                    continue;
                }
                Err(e) => {
                    tracing::warn!(error = %e, "remote: could not resume sharing");
                    return Phase::Idle;
                }
            },
        };
        let resume = RemoteHost::resume(ip, vec![ip], r.net.clone(), saved.clone());
        tokio::pin!(resume);
        let result = loop {
            tokio::select! {
                res = &mut resume => break res,
                Some(ev) = r.tee_rx.recv() => { r.relay.on_event(ev); }
                c = r.ctl_rx.recv() => match c {
                    Some(Ctl::Stop) | Some(Ctl::Reject) => {
                        delete_pairing(&r.pairing_path).await;
                        return Phase::Idle;
                    }
                    Some(Ctl::Exit) | None => return Phase::Idle,
                    Some(_) => {}
                },
            }
        };
        match result {
            Ok(mut host) => {
                let end = connected(r, &mut host, None).await;
                return finish_end(r, &mut host, end).await;
            }
            Err(RemoteError::NoLan) => {
                if let Some(phase) = retry_wait(r).await {
                    return phase;
                }
            }
            Err(RemoteError::PortInUse(port)) if resume_attempts < 3 => {
                resume_attempts += 1;
                tracing::warn!(
                    port,
                    attempt = resume_attempts,
                    "remote: UDP port busy while resuming; retrying"
                );
                if let Some(phase) = retry_wait(r).await {
                    return phase;
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "remote: could not resume sharing");
                return Phase::Idle;
            }
        }
    }
}

/// Waits a little for the network to come up while still servicing app events and controls.
/// `Some(phase)` ends the run.
async fn retry_wait(r: &mut Run) -> Option<Phase> {
    let wait = tokio::time::sleep(Duration::from_secs(5));
    tokio::pin!(wait);
    loop {
        tokio::select! {
            _ = &mut wait => return None,
            Some(ev) = r.tee_rx.recv() => { r.relay.on_event(ev); }
            c = r.ctl_rx.recv() => match c {
                Some(Ctl::Stop) | Some(Ctl::Reject) => {
                    delete_pairing(&r.pairing_path).await;
                    return Some(Phase::Idle);
                }
                Some(Ctl::Exit) | None => return Some(Phase::Idle),
                Some(_) => {}
            },
        }
    }
}

async fn finish_end(r: &mut Run, host: &mut RemoteHost, end: End) -> Phase {
    match end {
        End::UserStopped => {
            delete_pairing(&r.pairing_path).await;
            farewell(host).await;
            Phase::Idle
        }
        End::PhoneLeft => {
            delete_pairing(&r.pairing_path).await;
            host.shutdown();
            Phase::Disconnected
        }
        End::Lost => {
            host.shutdown();
            Phase::Disconnected
        }
        End::Exit => {
            host.shutdown();
            Phase::Idle
        }
    }
}

enum Paired {
    Host(Box<RemoteHost>),
    /// The user stopped or rejected pairing.
    Stopped,
    /// The app is exiting.
    Exit,
}

enum Approval {
    Allowed,
    /// The user rejected or stopped.
    Stopped,
    /// The app is exiting.
    Exit,
    /// The phone went away first.
    Lost,
    /// The secure link did not come up in time.
    TimedOut,
}

/// Keeps a picked UDP port once a phone has connected over it: saved as `remote.udp_port`, so the router's forward (or the
/// user's own rule) and the phone's saved address stay valid across shares and restarts.
fn remember_port(r: &mut Run, port: u16) {
    if r.net.udp_port != 0 {
        return;
    }
    r.net.udp_port = port;
    if let Some(path) = r.settings.clone() {
        tokio::task::spawn_blocking(move || {
            match crate::settings::config::save_remote_udp_port(&path, port) {
                Ok(()) => tracing::info!("remote: udp port {port} saved as remote.udp_port"),
                Err(e) => tracing::warn!("remote: could not save udp port {port}: {e}"),
            }
        });
    }
}

/// Publishes offers until a phone answers.
async fn pair(r: &mut Run, ip: Ipv4Addr) -> Result<Paired, RemoteError> {
    'offer: loop {
        let pending = PendingHost::start_with(ip, vec![ip], PAIR_TTL, r.net.clone()).await?;
        r.set(Phase::Waiting {
            qr_url: pending.qr_url().to_string(),
            expires_at: Instant::now() + PAIR_TTL,
            paste_until: pending.manual_deadline(),
            net: pending.net_info(),
        });
        let sender = pending.answer_sender();
        let wait = pending.wait_for_answer();
        tokio::pin!(wait);
        loop {
            tokio::select! {
                res = &mut wait => return res.map(|h| Paired::Host(Box::new(h))),
                Some(ev) = r.tee_rx.recv() => { r.relay.on_event(ev); }
                c = r.ctl_rx.recv() => match c {
                    None | Some(Ctl::Exit) => return Ok(Paired::Exit),
                    Some(Ctl::Stop) | Some(Ctl::Reject) => return Ok(Paired::Stopped),
                    Some(Ctl::Regenerate) => continue 'offer,
                    Some(Ctl::Manual(a)) => {
                        if sender.submit(a).is_err() {
                            tracing::debug!("remote: answer arrived after pairing ended");
                        }
                    }
                    Some(_) => {}
                },
            }
        }
    }
}

/// Waits for the secure link, shows the code, then waits for Allow.
async fn approval(r: &mut Run, host: &mut RemoteHost) -> Approval {
    let mut ready = false;
    let since = Instant::now();
    let deadline = since + CONNECT_TIMEOUT;
    let connect = tokio::time::sleep(CONNECT_TIMEOUT);
    tokio::pin!(connect);
    // The dialog shows how far the link has come and the time left; refresh it.
    let mut progress = tokio::time::interval(CONNECT_PROGRESS);
    let mut shown = None;
    loop {
        tokio::select! {
            _ = progress.tick(), if !ready => {
                let stage = host.link_stage();
                if shown != Some(stage) {
                    shown = Some(stage);
                    r.set(Phase::Connecting { since, deadline, stage });
                }
            }
            ev = host.next_event() => match ev {
                Some(HostEvent::AwaitingApproval { sas_code }) => {
                    ready = true;
                    // The handshake worked over this port: keep it.
                    remember_port(r, host.net_info().udp_port);
                    r.set(Phase::Awaiting { code: sas_code });
                }
                Some(HostEvent::Disconnected(_)) | None => return Approval::Lost,
                Some(HostEvent::Reconnecting | HostEvent::Reconnected { .. }) => {}
                Some(HostEvent::ClientMessage(_)) => {}
            },
            _ = &mut connect, if !ready => return Approval::TimedOut,
            Some(ev) = r.tee_rx.recv() => { r.relay.on_event(ev); }
            c = r.ctl_rx.recv() => match c {
                None | Some(Ctl::Exit) => return Approval::Exit,
                Some(Ctl::Stop) | Some(Ctl::Reject) => return Approval::Stopped,
                Some(Ctl::Approve) if ready => return Approval::Allowed,
                Some(_) => {}
            },
        }
    }
}

/// How long the goodbye gets to reach the phone before the link is torn down.
const FAREWELL_FLUSH: Duration = Duration::from_millis(100);
const FAREWELL_WAIT: Duration = Duration::from_millis(200);
/// Quiet links are pinged this often so the page can tell silence from a dead link.
const PING_EVERY: Duration = Duration::from_secs(10);
/// How often live transport metrics are copied into `Phase::Connected` for the modal.
const METRICS_POLL: Duration = Duration::from_secs(2);

/// Tells the phone the user ended the link, lets that frame reach the wire, then closes.
async fn farewell(host: &mut RemoteHost) {
    let _ = host.send(&HostMsg::Disconnect {
        reason: "disconnected".into(),
    });
    tokio::time::sleep(FAREWELL_FLUSH).await;
    host.shutdown();
    let _ = tokio::time::timeout(FAREWELL_WAIT, async {
        while let Some(ev) = host.next_event().await {
            if matches!(ev, HostEvent::Disconnected(_)) {
                break;
            }
        }
    })
    .await;
}

enum End {
    /// The user stopped sharing explicitly.
    UserStopped,
    /// The phone clicked Disconnect.
    PhoneLeft,
    /// The connection dropped unexpectedly; the pairing stays saved.
    Lost,
    /// The app is exiting; keep the pairing.
    Exit,
}

/// Relays until the phone leaves, the user stops, or the app exits.
async fn connected(r: &mut Run, host: &mut RemoteHost, initial_token: Option<&str>) -> End {
    let code = host.sas_code();
    let net = host.net_info();
    let mut since: Option<Instant> = None;
    let mut link_up = false;
    // Held until this function returns: the computer stays awake while sharing is active.
    let mut awake: Option<SleepGuard> = None;
    let mut last_metrics = host.metrics();
    if let Some(token) = initial_token {
        // Fresh pairing: persist before telling the phone, so a restart right away keeps it.
        save_pairing(&r.pairing_path, host.pairing()).await;
        awake = SleepGuard::acquire();
        let at = Instant::now();
        since = Some(at);
        let first = vec![
            r.relay.hello(Some(token.to_string())),
            r.relay.sessions().await,
            r.relay.launchers(),
        ];
        if !push(host, first) {
            return End::Lost;
        }
        link_up = true;
        r.set(Phase::Connected {
            since: at,
            sessions: r.relay.open_count(),
            code,
            net,
            metrics: last_metrics,
        });
    } else {
        // Resumed pairing: nothing is sent and the computer may still sleep until the phone is back.
        r.set(Phase::Reconnecting);
    }
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + PING_EVERY, PING_EVERY);
    let mut metrics_tick =
        tokio::time::interval_at(tokio::time::Instant::now() + METRICS_POLL, METRICS_POLL);
    metrics_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            ev = host.next_event() => match ev {
                Some(HostEvent::ClientMessage(ClientMsg::Disconnect)) => {
                    return End::PhoneLeft;
                }
                Some(HostEvent::ClientMessage(m)) => {
                    let out = r.relay.on_client(m).await;
                    if link_up && !push(host, out) { return End::Lost; }
                }
                Some(HostEvent::Reconnecting) => {
                    link_up = false;
                    r.relay.clear_subscription();
                    r.set(Phase::Reconnecting);
                }
                Some(HostEvent::Reconnected { reconnect_token }) => {
                    save_pairing(&r.pairing_path, host.pairing()).await;
                    if awake.is_none() {
                        awake = SleepGuard::acquire();
                    }
                    let at = *since.get_or_insert_with(Instant::now);
                    r.relay.clear_subscription();
                    let first = vec![
                        r.relay.hello(Some(reconnect_token)),
                        r.relay.sessions().await,
                        r.relay.launchers(),
                    ];
                    if !push(host, first) { return End::Lost; }
                    link_up = true;
                    last_metrics = host.metrics();
                    r.set(Phase::Connected {
                        since: at,
                        sessions: r.relay.open_count(),
                        code,
                        net,
                        metrics: last_metrics,
                    });
                }
                Some(HostEvent::AwaitingApproval { .. }) => {}
                Some(HostEvent::Disconnected(_)) | None => return End::Lost,
            },
            Some(ev) = r.tee_rx.recv() => {
                let mut out = r.relay.on_event(ev);
                out.extend(r.relay.refresh_checks().await);
                if link_up && !push(host, out) { return End::Lost; }
            }
            Ok(()) = r.launch.changed() => {
                if link_up && !push(host, vec![r.relay.launchers()]) { return End::Lost; }
            }
            Ok(()) = r.stale.changed() => {
                r.stale.borrow_and_update();
                let out = r.relay.on_stale_changed();
                if link_up && !push(host, out) { return End::Lost; }
            }
            Some(done) = r.voice_rx.recv() => {
                if link_up && !push(host, vec![done]) { return End::Lost; }
            }
            Some(done) = r.image_rx.recv() => {
                if let Some(msg) = r.relay.accept_image(done) {
                    if link_up && !push(host, vec![msg]) { return End::Lost; }
                }
            }
            Ok(()) = r.voice_state.changed() => {
                r.voice_state.borrow_and_update();
                // `hello` carries `voice_ready`; the bundle is what every page version handles on a reconnect.
                if link_up {
                    let bundle = vec![
                        r.relay.hello(None),
                        r.relay.sessions().await,
                        r.relay.launchers(),
                    ];
                    if !push(host, bundle) { return End::Lost; }
                }
            }
            _ = ping.tick() => {
                if link_up && !push(host, vec![HostMsg::Ping]) { return End::Lost; }
            }
            _ = metrics_tick.tick() => {
                if link_up {
                    let m = host.metrics();
                    if m != last_metrics {
                        last_metrics = m;
                        let at = since.unwrap_or_else(Instant::now);
                        r.set(Phase::Connected {
                            since: at,
                            sessions: r.relay.open_count(),
                            code,
                            net,
                            metrics: m,
                        });
                    }
                }
            }
            _ = tick.tick() => {
                let failed = r.relay.expire_creates();
                if link_up && !push(host, failed) { return End::Lost; }
                if link_up && r.relay.take_dirty() {
                    let sessions = r.relay.sessions().await;
                    if !push(host, vec![sessions]) { return End::Lost; }
                    last_metrics = host.metrics();
                    let at = since.unwrap_or_else(Instant::now);
                    r.set(Phase::Connected {
                        since: at,
                        sessions: r.relay.open_count(),
                        code,
                        net,
                        metrics: last_metrics,
                    });
                }
            }
            c = r.ctl_rx.recv() => match c {
                Some(Ctl::TurnRecorded { session, prompt_id }) => {
                    let out = r.relay.on_turn_recorded(session, prompt_id).await;
                    if link_up && !push(host, out) { return End::Lost; }
                }
                Some(Ctl::Stop) | Some(Ctl::Reject) => return End::UserStopped,
                Some(Ctl::Exit) | None => return End::Exit,
                Some(_) => {}
            },
        }
    }
}

/// False when the connection can no longer carry frames.
fn push(host: &RemoteHost, msgs: Vec<HostMsg>) -> bool {
    for m in msgs {
        if let Err(e) = host.send(&m) {
            tracing::debug!("remote: send failed: {e}");
            return false;
        }
    }
    true
}
