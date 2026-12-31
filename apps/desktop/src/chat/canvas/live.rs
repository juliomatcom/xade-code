//! Live interactive `canvas` tabs: one shared headless-Chromium process, one tab per
//! `ShaderOwner`, a multiplexed CDP event loop, screencast frames, off-screen pause/close,
//! input forwarding, per-tab hang watchdogs and the off-thread memory guard.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use base64::Engine as _;
use egui::{ColorImage, Rect, TextureHandle, TextureOptions, Vec2};
use serde_json::{json, Value};

use super::cdp::{Cdp, Incoming};
use super::chromium::{self, Profile};
use super::live_input::{cdp_input, translate_events, KeySpec, LiveInput, MouseButton};
use super::memory::{self, MemoryReading};
use super::snapshot::{
    self, CdnCache, CdnResponse, FetchDecision, FetchPolicy, Fetcher, CANVAS_URL,
};
use super::{SnapshotKey, SNAPSHOT_H, SNAPSHOT_W};
use crate::chat::point::{self, ElementPick, ElementReply, ElementResult};
use crate::chat::shader::ShaderOwner;

pub(crate) const LIVE_CSP: &str =
    "sandbox allow-scripts allow-same-origin allow-forms; worker-src blob:";
pub(crate) const LIVE_PERMISSIONS: &str = "camera=(), microphone=(), geolocation=(), \
    clipboard-read=(), clipboard-write=(), display-capture=(), usb=(), serial=(), hid=(), midi=()";

const MAX_CONCURRENT_FETCHES: usize = 4;
const FETCH_DEADLINE: Duration = Duration::from_secs(10);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(8);
const HEALTH_TIMEOUT: Duration = Duration::from_secs(5);
const UI_HEARTBEAT_EVERY: Duration = Duration::from_millis(500);
const MAX_LIVE_TABS: usize = 16;

/// Runs in the tab's isolated world, where the page cannot replace `elementFromPoint`. `area` is in
/// visible page coordinates (`DOM.getNodeForLocation` would count from the top of a scrolled page).
/// It climbs to the useful element and returns raw role/tag/name; Rust sanitizes the fields before
/// they reach the UI.
const ELEMENT_JS: &str = r#"function(area) {
  const px = area.x + area.w / 2, py = area.y + area.h / 2;
  let el = document.elementFromPoint(px, py);
  while (el && el.shadowRoot) {
    const inner = el.shadowRoot.elementFromPoint(px, py);
    if (!inner || inner === el) break;
    el = inner;
  }
  if (!el) return null;
  const tagOf = (e) => (e.tagName || '').toLowerCase();
  const attr = (e, name) => (e.getAttribute(name) || '').trim();
  const target = (e) => {
    const t = tagOf(e);
    return t === 'a' || t === 'button' || t === 'img' || t === 'input' || t === 'select' || t === 'textarea' || /^h[1-6]$/.test(t) || attr(e, 'role') !== '';
  };
  const skipText = (e) => {
    const t = tagOf(e);
    if (t === 'script' || t === 'style' || t === 'noscript' || t === 'textarea' || t === 'select') return true;
    if (t === 'input' && attr(e, 'type').toLowerCase() === 'password') return true;
    return e.isContentEditable === true;
  };
  const box = (e) => { const r = e.getBoundingClientRect(); return { left: r.left, top: r.top, right: r.right, bottom: r.bottom }; };
  let chosen = null;
  if (area && !area.isPin) {
    let cur = el;
    for (let i = 0; cur && i < 100; i++, cur = cur.parentElement) {
      const t = tagOf(cur);
      if (t === 'body' || t === 'html') break;
      const r = box(cur);
      if (r.left <= area.x + 0.5 && r.top <= area.y + 0.5 && r.right >= area.x + area.w - 0.5 && r.bottom >= area.y + area.h - 0.5) {
        chosen = cur;
        break;
      }
    }
    if (!chosen) return null;
  } else {
    let cur = el;
    for (let i = 0; cur && i <= 5; i++, cur = cur.parentElement) {
      if (target(cur)) { chosen = cur; break; }
    }
    if (!chosen) chosen = el;
  }
  const restricted = (e) => {
    const t = tagOf(e);
    if (t === 'textarea' || t === 'select') return true;
    if (t === 'input' && attr(e, 'type').toLowerCase() === 'password') return true;
    return e.isContentEditable === true;
  };
  const clip = (s) => {
    const out = [];
    for (const c of Array.from(String(s || ''))) {
      out.push(c);
      if (out.length >= 240) break;
    }
    return out.join('');
  };
  let name = '';
  if (restricted(chosen)) {
    name = attr(chosen, 'aria-label') || attr(chosen, 'title') || attr(chosen, 'placeholder');
  } else {
    name = attr(chosen, 'aria-label') || attr(chosen, 'alt') || attr(chosen, 'title') || attr(chosen, 'placeholder');
    if (!name) {
      const parts = [];
      let total = 0;
      const walk = (node) => {
        if (total >= 240 || !node) return;
        if (node.nodeType === 3) {
          const parent = node.parentElement;
          if (parent && !skipText(parent)) {
            const text = String(node.nodeValue || '');
            parts.push(text);
            total += text.length;
          }
          return;
        }
        if (node.nodeType !== 1 || skipText(node)) return;
        for (const child of node.childNodes) walk(child);
      };
      for (const child of chosen.childNodes) walk(child);
      name = parts.join(' ');
    }
  }
  return { role: attr(chosen, 'role').toLowerCase(), tag: tagOf(chosen), name: clip(name) };
}"#;

#[derive(Clone, Copy, Debug)]
pub(crate) struct LiveTimings {
    pub(crate) offscreen_close: Duration,
    pub(crate) idle_timeout: Duration,
    pub(crate) ping_every: Duration,
    pub(crate) ping_timeout: Duration,
    pub(crate) memory_poll: Duration,
    pub(crate) heartbeat_timeout: Duration,
    pub(crate) browser_health: Duration,
}

impl Default for LiveTimings {
    fn default() -> Self {
        Self {
            offscreen_close: Duration::from_secs(30),
            idle_timeout: Duration::from_secs(5 * 60),
            ping_every: Duration::from_secs(2),
            ping_timeout: Duration::from_secs(2),
            memory_poll: Duration::from_secs(2),
            heartbeat_timeout: Duration::from_secs(2),
            browser_health: Duration::from_secs(2),
        }
    }
}

#[derive(Clone)]
struct LiveConfig {
    timings: LiveTimings,
    fetcher: Fetcher,
    #[cfg(test)]
    launch_delay: Duration,
}

impl Default for LiveConfig {
    fn default() -> Self {
        Self {
            timings: LiveTimings::default(),
            fetcher: snapshot::default_fetcher(),
            #[cfg(test)]
            launch_delay: Duration::ZERO,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct LiveCardKey {
    pub(crate) owner: ShaderOwner,
    pub(crate) source_hash: u64,
}

impl LiveCardKey {
    pub(crate) fn new(owner: ShaderOwner, source_hash: u64) -> Self {
        Self { owner, source_hash }
    }
}

pub(crate) fn every_nth_frame(active_tabs: usize) -> u32 {
    if active_tabs >= 3 {
        2
    } else {
        1
    }
}

/// Tracks `everyNthFrame` transitions and reports only the 2 ↔ 3 crossing.
#[derive(Clone, Copy, Debug)]
struct ScreencastRate {
    current: u32,
}

impl ScreencastRate {
    fn new() -> Self {
        Self { current: 1 }
    }

    /// Returns the new rate when the tab count crossed between 2 and 3+.
    fn update(&mut self, active_tabs: usize) -> Option<u32> {
        let next = every_nth_frame(active_tabs);
        if next == self.current {
            return None;
        }
        let crossing = (self.current == 1 && next == 2) || (self.current == 2 && next == 1);
        self.current = next;
        crossing.then_some(next)
    }
}

#[derive(Clone, Debug)]
struct Lifecycle {
    visible: bool,
    offscreen_since: Option<Instant>,
    last_input: Instant,
    last_heartbeat: Instant,
    /// Set when a frame is delivered to the UI and cleared by the card's `Visible` draw.
    undrawn_since: Option<Instant>,
}

impl Lifecycle {
    fn new(now: Instant) -> Self {
        Self {
            visible: true,
            offscreen_since: None,
            last_input: now,
            last_heartbeat: now,
            undrawn_since: None,
        }
    }

    fn hide(&mut self, now: Instant) -> bool {
        self.last_heartbeat = now;
        self.undrawn_since = None;
        if !self.visible {
            return false;
        }
        self.visible = false;
        self.offscreen_since = Some(now);
        true
    }

    fn show(&mut self, now: Instant) -> bool {
        self.last_heartbeat = now;
        self.undrawn_since = None;
        if self.visible {
            return false;
        }
        self.visible = true;
        self.offscreen_since = None;
        true
    }

    fn note_frame_delivered(&mut self, now: Instant) {
        if self.visible && self.undrawn_since.is_none() {
            self.undrawn_since = Some(now);
        }
    }

    fn undrawn_expired(&self, now: Instant, timeout: Duration) -> bool {
        self.undrawn_since
            .is_some_and(|since| now.saturating_duration_since(since) >= timeout)
    }

    fn offscreen_expired(&self, now: Instant, timeout: Duration) -> bool {
        self.offscreen_since
            .is_some_and(|since| now.saturating_duration_since(since) >= timeout)
    }

    fn idle_expired(&self, now: Instant, timeout: Duration) -> bool {
        now.saturating_duration_since(self.last_input) >= timeout
    }
}

// ----- Worker protocol -----

struct OpenRequest {
    request: u64,
    card: LiveCardKey,
    snapshot_key: SnapshotKey,
    html: String,
    scale: f64,
    wake: egui::Context,
}

enum Command {
    Open(OpenRequest),
    Restart(OpenRequest),
    Freeze {
        card: LiveCardKey,
    },
    Visible {
        card: LiveCardKey,
        wake: egui::Context,
    },
    Hidden {
        card: LiveCardKey,
    },
    Input {
        card: LiveCardKey,
        inputs: Vec<LiveInput>,
    },
    Release {
        card: LiveCardKey,
    },
    Element {
        card: LiveCardKey,
        pick: ElementPick,
        reply: Sender<ElementResult>,
        wake: egui::Context,
    },
    #[cfg(test)]
    QueryTargets(Sender<Vec<Value>>),
    #[cfg(test)]
    QueryContexts(Sender<Vec<String>>),
    Stop,
}

struct FetchDone {
    tab_id: u64,
    request_id: String,
    url: String,
    resource_type: String,
    result: Result<CdnResponse, String>,
}

struct DecodedFrame {
    tab_id: u64,
    seq: u64,
    result: Result<Arc<ColorImage>, String>,
}

enum Event {
    Ui(Command),
    Cdp { generation: u64, incoming: Incoming },
    Fetch(FetchDone),
    Decoded(DecodedFrame),
}

pub(crate) enum LiveUpdate {
    Started {
        card: LiveCardKey,
        request: u64,
        tab_id: u64,
    },
    Frame {
        card: LiveCardKey,
        image: Arc<ColorImage>,
    },
    Closed {
        card: LiveCardKey,
        request: u64,
        snapshot_key: SnapshotKey,
        image: Option<Arc<ColorImage>>,
        error: Option<String>,
    },
    Memory(Option<MemoryReading>),
}

/// Appends one update, keeping only the newest queued frame per card. A frame only replaces
/// another frame after the last `Started`/`Closed` for that card, so lifecycle ordering is kept.
fn push_update(queue: &mut VecDeque<LiveUpdate>, update: LiveUpdate) {
    if let LiveUpdate::Frame { card, ref image } = update {
        let boundary = queue.iter().rposition(|queued| match queued {
            LiveUpdate::Started {
                card: queued_card, ..
            }
            | LiveUpdate::Closed {
                card: queued_card, ..
            } => *queued_card == card,
            _ => false,
        });
        let start = boundary.map_or(0, |index| index + 1);
        if let Some(offset) = queue.iter().skip(start).position(|queued| {
            matches!(queued, LiveUpdate::Frame { card: queued_card, .. } if *queued_card == card)
        }) {
            if let Some(LiveUpdate::Frame {
                image: existing, ..
            }) = queue.get_mut(start + offset)
            {
                *existing = Arc::clone(image);
                return;
            }
        }
    }
    queue.push_back(update);
}

#[derive(Clone)]
struct PendingJpeg {
    seq: u64,
    bytes: Vec<u8>,
}

struct DecoderShared {
    pending: HashMap<u64, PendingJpeg>,
    stop: bool,
}

struct Decoder {
    shared: Arc<(Mutex<DecoderShared>, Condvar)>,
    join: Option<JoinHandle<()>>,
}

impl Decoder {
    fn spawn(tx: Sender<Event>) -> Self {
        let shared = Arc::new((
            Mutex::new(DecoderShared {
                pending: HashMap::new(),
                stop: false,
            }),
            Condvar::new(),
        ));
        let thread_shared = Arc::clone(&shared);
        let join = std::thread::Builder::new()
            .name("canvas-live-decode".into())
            .spawn(move || decoder_loop(thread_shared, tx))
            .ok();
        Self { shared, join }
    }

    fn submit(&self, tab_id: u64, seq: u64, bytes: Vec<u8>) {
        let (lock, cvar) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.pending.insert(tab_id, PendingJpeg { seq, bytes });
        cvar.notify_one();
    }

    fn stop(&mut self) {
        let (lock, cvar) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.stop = true;
        cvar.notify_all();
        drop(state);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn decoder_loop(shared: Arc<(Mutex<DecoderShared>, Condvar)>, tx: Sender<Event>) {
    let (lock, cvar) = &*shared;
    loop {
        let batch: Vec<(u64, PendingJpeg)> = {
            let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            while state.pending.is_empty() && !state.stop {
                state = cvar
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
            if state.stop && state.pending.is_empty() {
                return;
            }
            state.pending.drain().collect()
        };
        for (tab_id, frame) in batch {
            let result = decode_jpeg(&frame.bytes);
            if tx
                .send(Event::Decoded(DecodedFrame {
                    tab_id,
                    seq: frame.seq,
                    result,
                }))
                .is_err()
            {
                return;
            }
        }
    }
}

fn decode_jpeg(bytes: &[u8]) -> Result<Arc<ColorImage>, String> {
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg)
        .map_err(|e| format!("decode jpeg: {e}"))?;
    let rgba = image.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    if size[0] == 0 || size[1] == 0 {
        return Err("empty frame".into());
    }
    Ok(Arc::new(ColorImage::from_rgba_unmultiplied(
        size,
        rgba.as_raw(),
    )))
}

// ----- UI host -----

struct LiveCardUi {
    request: u64,
    snapshot_key: SnapshotKey,
    tab_id: Option<u64>,
    started: bool,
    texture: Option<TextureHandle>,
    last_good: Option<Arc<ColorImage>>,
    last_seen_frame: u64,
    visible_sent: bool,
    new_frame: bool,
    last_heartbeat: Option<Instant>,
}

struct HostHandle {
    tx: Sender<Event>,
    results: Arc<Mutex<VecDeque<LiveUpdate>>>,
    active_pid: Arc<AtomicU32>,
    stopping: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    ack: Option<Receiver<()>>,
}

impl HostHandle {
    fn stop(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        let _ = self.tx.send(Event::Ui(Command::Stop));
        let ack = self.ack.take();
        let acked = ack
            .as_ref()
            .is_some_and(|rx| rx.recv_timeout(Duration::from_millis(500)).is_ok());
        if !acked {
            let pid = self.active_pid.load(Ordering::Relaxed);
            if pid > 0 {
                xade_core::proc::kill_group(pid, true);
            }
            let deadline = Instant::now() + Duration::from_millis(500);
            while Instant::now() < deadline && self.active_pid.load(Ordering::Relaxed) != 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
            if !ack.as_ref().is_some_and(|rx| rx.try_recv().is_ok()) {
                self.join.take();
                return;
            }
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

pub(crate) struct LiveHost {
    inner: RefCell<HostUi>,
}

impl Default for LiveHost {
    fn default() -> Self {
        Self {
            inner: RefCell::new(HostUi {
                handle: None,
                cards: HashMap::new(),
                ended: HashMap::new(),
                preview_open: HashSet::new(),
                focus: None,
                focus_rect: None,
                memory: None,
                next_request: 1,
                config: LiveConfig::default(),
                #[cfg(test)]
                test_element: None,
            }),
        }
    }
}

struct HostUi {
    handle: Option<HostHandle>,
    cards: HashMap<LiveCardKey, LiveCardUi>,
    ended: HashMap<LiveCardKey, String>,
    /// Canvases shown in a preview window: the chat card must not draw or feed them.
    preview_open: HashSet<LiveCardKey>,
    focus: Option<LiveCardKey>,
    focus_rect: Option<Rect>,
    memory: Option<MemoryReading>,
    next_request: u64,
    config: LiveConfig,
    #[cfg(test)]
    test_element: Option<ElementReply>,
}

impl HostUi {
    fn ensure_worker(&mut self) -> bool {
        if self.handle.is_some() {
            return true;
        }
        let (tx, rx) = mpsc::channel::<Event>();
        let (ack_tx, ack_rx) = mpsc::channel::<()>();
        let results = Arc::new(Mutex::new(VecDeque::new()));
        let active_pid = Arc::new(AtomicU32::new(0));
        let stopping = Arc::new(AtomicBool::new(false));
        let config = self.config.clone();
        let thread_tx = tx.clone();
        let thread_results = Arc::clone(&results);
        let thread_pid = Arc::clone(&active_pid);
        let thread_stopping = Arc::clone(&stopping);
        let join = match std::thread::Builder::new()
            .name("canvas-live".into())
            .spawn(move || {
                worker_loop(
                    rx,
                    thread_tx,
                    thread_results,
                    thread_pid,
                    thread_stopping,
                    config,
                    ack_tx,
                )
            }) {
            Ok(join) => join,
            Err(e) => {
                tracing::warn!(error = %e, "canvas live worker could not start");
                return false;
            }
        };
        self.handle = Some(HostHandle {
            tx,
            results,
            active_pid,
            stopping,
            join: Some(join),
            ack: Some(ack_rx),
        });
        true
    }
}

impl LiveHost {
    #[cfg(test)]
    pub(crate) fn set_config_for_test(&self, timings: LiveTimings, launch_delay: Duration) {
        let mut inner = self.inner.borrow_mut();
        inner.config.timings = timings;
        inner.config.launch_delay = launch_delay;
    }

    pub(crate) fn is_live(&self, card: LiveCardKey) -> bool {
        self.inner.borrow().cards.contains_key(&card)
    }

    pub(crate) fn set_preview_open(&self, card: LiveCardKey, open: bool) {
        let mut inner = self.inner.borrow_mut();
        if open {
            inner.preview_open.insert(card);
        } else {
            inner.preview_open.remove(&card);
        }
    }

    pub(crate) fn preview_open(&self, card: LiveCardKey) -> bool {
        self.inner.borrow().preview_open.contains(&card)
    }

    /// Asks the live tab for the page element under a pick. Non-blocking: the result arrives on
    /// the returned channel; `None` when no worker is running.
    pub(crate) fn element_at(
        &self,
        card: LiveCardKey,
        pick: ElementPick,
        wake: egui::Context,
    ) -> Option<Receiver<ElementResult>> {
        #[cfg(test)]
        if let Some(reply) = self.inner.borrow_mut().test_element.take() {
            let (reply_tx, rx) = mpsc::channel();
            let _ = reply_tx.send(ElementResult {
                reply,
                at: Instant::now(),
            });
            return Some(rx);
        }
        let inner = self.inner.borrow();
        let handle = inner.handle.as_ref()?;
        let (reply, rx) = mpsc::channel();
        handle
            .tx
            .send(Event::Ui(Command::Element {
                card,
                pick,
                reply,
                wake,
            }))
            .ok()?;
        Some(rx)
    }

    /// Closes every live tab of `owner`; called when its chat window closes.
    pub(crate) fn stop_owner(&self, owner: ShaderOwner) {
        let mut inner = self.inner.borrow_mut();
        let cards: Vec<LiveCardKey> = inner
            .cards
            .keys()
            .copied()
            .filter(|card| card.owner == owner)
            .collect();
        for card in cards {
            inner.preview_open.remove(&card);
            if inner.focus == Some(card) {
                inner.focus = None;
                inner.focus_rect = None;
            }
            if let Some(handle) = &inner.handle {
                let _ = handle.tx.send(Event::Ui(Command::Freeze { card }));
            }
        }
    }

    pub(crate) fn texture_id(&self, card: LiveCardKey) -> Option<egui::TextureId> {
        self.inner
            .borrow()
            .cards
            .get(&card)
            .and_then(|ui| ui.texture.as_ref().map(TextureHandle::id))
    }

    pub(crate) fn last_good(&self, card: LiveCardKey) -> Option<Arc<ColorImage>> {
        self.inner
            .borrow()
            .cards
            .get(&card)
            .and_then(|ui| ui.last_good.clone())
    }

    pub(crate) fn ended_error(&self, card: LiveCardKey) -> Option<String> {
        self.inner.borrow().ended.get(&card).cloned()
    }

    pub(crate) fn low_memory(&self) -> Option<MemoryReading> {
        let inner = self.inner.borrow();
        inner.memory.filter(|m| m.is_low())
    }

    pub(crate) fn is_focused(&self, card: LiveCardKey) -> bool {
        self.inner.borrow().focus == Some(card)
    }

    /// Wakes or focuses one canvas live; builds the themed page and starts the worker on demand.
    pub(crate) fn interact(
        &self,
        ctx: &egui::Context,
        owner: ShaderOwner,
        snapshot_key: SnapshotKey,
        source: &str,
    ) -> bool {
        let card = LiveCardKey::new(owner, snapshot_key.source_hash);
        let html = match super::snapshot_html(source, &super::theme_css()) {
            Ok(html) => html,
            Err(reason) => {
                tracing::debug!(error = %reason, "canvas live source rejected");
                self.inner.borrow_mut().ended.insert(
                    card,
                    crate::i18n::t().chat.rich_canvas_failed_generic.to_string(),
                );
                return false;
            }
        };
        self.open_live(ctx, card, snapshot_key, html, false)
    }

    pub(crate) fn restart(
        &self,
        ctx: &egui::Context,
        owner: ShaderOwner,
        snapshot_key: SnapshotKey,
        source: &str,
    ) -> bool {
        let card = LiveCardKey::new(owner, snapshot_key.source_hash);
        let html = match super::snapshot_html(source, &super::theme_css()) {
            Ok(html) => html,
            Err(reason) => {
                tracing::debug!(error = %reason, "canvas live source rejected");
                self.inner.borrow_mut().ended.insert(
                    card,
                    crate::i18n::t().chat.rich_canvas_failed_generic.to_string(),
                );
                return false;
            }
        };
        self.open_live(ctx, card, snapshot_key, html, true)
    }

    fn open_live(
        &self,
        ctx: &egui::Context,
        card: LiveCardKey,
        snapshot_key: SnapshotKey,
        html: String,
        restart: bool,
    ) -> bool {
        let mut inner = self.inner.borrow_mut();
        if !inner.ensure_worker() {
            inner.ended.insert(
                card,
                crate::i18n::t().chat.rich_canvas_failed_generic.to_string(),
            );
            return false;
        }
        let request = inner.next_request;
        inner.next_request = inner.next_request.wrapping_add(1);
        let existing = inner.cards.get(&card).map(|ui| ui.request);
        if !restart && existing.is_some() {
            // Already live: just make sure the worker knows it is visible/focused.
            if let Some(handle) = &inner.handle {
                let _ = handle.tx.send(Event::Ui(Command::Visible {
                    card,
                    wake: ctx.clone(),
                }));
            }
            let old = inner.focus.replace(card);
            if let Some(old) = old.filter(|old| *old != card) {
                if let Some(handle) = &inner.handle {
                    let _ = handle.tx.send(Event::Ui(Command::Release { card: old }));
                }
            }
            return true;
        }
        inner.ended.remove(&card);
        let frame = ctx.cumulative_frame_nr();
        match inner.cards.get_mut(&card) {
            Some(ui) => {
                ui.request = request;
                ui.snapshot_key = snapshot_key;
                ui.tab_id = None;
                ui.started = false;
                ui.visible_sent = true;
                ui.last_heartbeat = Some(Instant::now());
                ui.last_seen_frame = frame;
            }
            None => {
                inner.cards.insert(
                    card,
                    LiveCardUi {
                        request,
                        snapshot_key,
                        tab_id: None,
                        started: false,
                        texture: None,
                        last_good: None,
                        last_seen_frame: frame,
                        visible_sent: true,
                        new_frame: false,
                        last_heartbeat: Some(Instant::now()),
                    },
                );
            }
        }
        let old = inner.focus.replace(card);
        if let Some(old) = old.filter(|old| *old != card) {
            if let Some(handle) = &inner.handle {
                let _ = handle.tx.send(Event::Ui(Command::Release { card: old }));
            }
        }
        inner.focus_rect = None;
        let scale = super::device_scale(snapshot_key.scale_q);
        let open = OpenRequest {
            request,
            card,
            snapshot_key,
            html,
            scale,
            wake: ctx.clone(),
        };
        let cmd = if restart {
            Command::Restart(open)
        } else {
            Command::Open(open)
        };
        if let Some(handle) = &inner.handle {
            let _ = handle.tx.send(Event::Ui(cmd));
            ctx.request_repaint();
            true
        } else {
            false
        }
    }

    pub(crate) fn freeze(&self, ctx: &egui::Context, owner: ShaderOwner, source_hash: u64) {
        let card = LiveCardKey::new(owner, source_hash);
        let mut inner = self.inner.borrow_mut();
        if inner.focus == Some(card) {
            inner.focus = None;
            inner.focus_rect = None;
        }
        if let Some(handle) = &inner.handle {
            let _ = handle.tx.send(Event::Ui(Command::Freeze { card }));
            ctx.request_repaint();
        }
    }

    /// Marks a card drawn this frame and sends its heartbeat (at most twice a second).
    pub(crate) fn card_drawn(&self, ctx: &egui::Context, card: LiveCardKey) {
        let mut inner = self.inner.borrow_mut();
        let frame = ctx.cumulative_frame_nr();
        let HostUi { handle, cards, .. } = &mut *inner;
        let Some(ui) = cards.get_mut(&card) else {
            return;
        };
        ui.last_seen_frame = frame;
        let now = Instant::now();
        let heartbeat = !ui.visible_sent
            || ui.new_frame
            || ui
                .last_heartbeat
                .is_none_or(|last| now.saturating_duration_since(last) >= UI_HEARTBEAT_EVERY);
        if heartbeat {
            ui.visible_sent = true;
            ui.new_frame = false;
            ui.last_heartbeat = Some(now);
            if let Some(handle) = handle {
                let _ = handle.tx.send(Event::Ui(Command::Visible {
                    card,
                    wake: ctx.clone(),
                }));
            }
        }
    }

    /// Sends Hidden for cards that missed frames; also releases focus when a card goes away.
    pub(crate) fn end_frame(&self, ctx: &egui::Context) {
        let frame = ctx.cumulative_frame_nr();
        let mut inner = self.inner.borrow_mut();
        let mut hidden = Vec::new();
        for (card, ui) in inner.cards.iter_mut() {
            if ui.last_seen_frame == frame {
                continue;
            }
            if ui.visible_sent {
                if frame <= ui.last_seen_frame.saturating_add(2) {
                    ctx.request_repaint();
                }
                if ui.last_seen_frame.saturating_add(2) < frame {
                    ui.visible_sent = false;
                    hidden.push(*card);
                }
            }
        }
        for card in hidden {
            if inner.focus == Some(card) {
                inner.focus = None;
                inner.focus_rect = None;
                if let Some(handle) = &inner.handle {
                    let _ = handle.tx.send(Event::Ui(Command::Release { card }));
                }
            }
            if let Some(handle) = &inner.handle {
                let _ = handle.tx.send(Event::Ui(Command::Hidden { card }));
            }
        }
    }

    pub(crate) fn focus(&self, card: LiveCardKey, rect: Rect) {
        let mut inner = self.inner.borrow_mut();
        if inner.focus != Some(card) {
            let old = inner.focus.replace(card);
            if let Some(old) = old {
                if let Some(handle) = &inner.handle {
                    let _ = handle.tx.send(Event::Ui(Command::Release { card: old }));
                }
            }
        }
        inner.focus_rect = Some(rect);
    }

    pub(crate) fn release_focus(&self) {
        let mut inner = self.inner.borrow_mut();
        inner.focus_rect = None;
        if let Some(card) = inner.focus.take() {
            if let Some(handle) = &inner.handle {
                let _ = handle.tx.send(Event::Ui(Command::Release { card }));
            }
        }
    }

    /// Esc releases focus only; closing is left to Freeze.
    pub(crate) fn handle_escape(&self, ctx: &egui::Context) {
        let has_focus = self.inner.borrow().focus.is_some();
        if !has_focus {
            return;
        }
        if ctx.memory(|m| m.top_modal_layer().is_some()) {
            self.release_focus();
            return;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.release_focus();
        }
    }

    pub(crate) fn release_on_click_outside(&self, ctx: &egui::Context) {
        let (pressed, pos) = ctx.input(|i| (i.pointer.primary_pressed(), i.pointer.interact_pos()));
        if !pressed {
            return;
        }
        let inner = self.inner.borrow();
        if inner.focus.is_none() {
            return;
        }
        let inside = pos.is_some_and(|pos| inner.focus_rect.is_some_and(|rect| rect.contains(pos)));
        drop(inner);
        if !inside {
            self.release_focus();
        }
    }

    pub(crate) fn release_if_unfocused(&self, ctx: &egui::Context) {
        if self.inner.borrow().focus.is_some() && !ctx.input(|i| i.focused) {
            self.release_focus();
        }
    }

    pub(crate) fn take_updates(&self) -> Vec<LiveUpdate> {
        let inner = self.inner.borrow();
        let Some(handle) = &inner.handle else {
            return Vec::new();
        };
        let mut results = handle
            .results
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        results.drain(..).collect()
    }

    pub(crate) fn apply_started(&self, card: LiveCardKey, request: u64, tab_id: u64) {
        let mut inner = self.inner.borrow_mut();
        if let Some(ui) = inner.cards.get_mut(&card) {
            if ui.request == request {
                ui.tab_id = Some(tab_id);
                ui.started = true;
            }
        }
    }

    pub(crate) fn apply_frame(
        &self,
        ctx: &egui::Context,
        card: LiveCardKey,
        image: Arc<ColorImage>,
    ) {
        let mut inner = self.inner.borrow_mut();
        let Some(ui) = inner.cards.get_mut(&card) else {
            return;
        };
        match &mut ui.texture {
            Some(texture) => texture.set(Arc::clone(&image), TextureOptions::LINEAR),
            None => {
                ui.texture = Some(ctx.load_texture(
                    "canvas_live",
                    Arc::clone(&image),
                    TextureOptions::LINEAR,
                ));
            }
        }
        ui.last_good = Some(image);
        ui.new_frame = true;
    }

    pub(crate) fn apply_closed(&self, card: LiveCardKey, request: u64, error: Option<String>) {
        let mut inner = self.inner.borrow_mut();
        let matches = inner
            .cards
            .get(&card)
            .is_some_and(|ui| ui.request == request);
        if !matches {
            return;
        }
        inner.cards.remove(&card);
        if let Some(error) = error {
            inner.ended.insert(card, error);
        } else {
            inner.ended.remove(&card);
        }
        if inner.focus == Some(card) {
            inner.focus = None;
            inner.focus_rect = None;
        }
    }

    pub(crate) fn apply_memory(&self, reading: Option<MemoryReading>) {
        self.inner.borrow_mut().memory = reading;
    }

    /// Draws the live screenshot into the card; returns `false` when no frame is ready yet.
    pub(crate) fn show_live_picture(
        &self,
        ui: &mut egui::Ui,
        card: LiveCardKey,
        title: &str,
        picking: bool,
    ) -> bool {
        let room = egui::vec2(ui.available_width().min(560.0), CANVAS_SNAPSHOT_HEIGHT);
        self.show_live_picture_in(ui, card, title, room, picking)
    }

    /// Draws the live screenshot fitted into `room`; the one place that paints and feeds input.
    pub(crate) fn show_live_picture_in(
        &self,
        ui: &mut egui::Ui,
        card: LiveCardKey,
        title: &str,
        room: Vec2,
        picking: bool,
    ) -> bool {
        let Some(texture_id) = self.texture_id(card) else {
            return false;
        };
        let fitted = fit(egui::vec2(SNAPSHOT_W as f32, SNAPSHOT_H as f32), room);
        let response = ui.add(
            egui::Image::new((texture_id, fitted))
                .fit_to_exact_size(fitted)
                .alt_text(title)
                .sense(egui::Sense::click_and_drag()),
        );
        let rect = response.rect;
        if !picking && (response.is_pointer_button_down_on() || response.clicked()) {
            self.focus(card, rect);
            ui.ctx().request_repaint();
        }
        if self.is_focused(card) {
            self.inner.borrow_mut().focus_rect = Some(rect);
            if !picking && response.is_pointer_button_down_on() {
                ui.ctx().set_dragged_id(response.id);
            }
            if !picking {
                self.forward_input(ui, card, rect);
            }
            ui.painter().rect_stroke(
                rect,
                egui::CornerRadius::same(theme_chip_radius()),
                egui::Stroke::new(1.0, crate::settings::theme::accent()),
                egui::StrokeKind::Inside,
            );
        }
        true
    }

    fn forward_input(&self, ui: &mut egui::Ui, card: LiveCardKey, rect: Rect) {
        let events = ui.input(|i| i.events.clone());
        let pointer = ui.input(|i| {
            i.pointer
                .hover_pos()
                .or_else(|| i.pointer.interact_pos())
                .or(i.pointer.latest_pos())
        });
        let pointer_inside = pointer.is_some_and(|pos| rect.contains(pos));
        let inputs = translate_events(&events, rect, true, pointer);
        if pointer_inside {
            // Capture the scroll wheel only while this canvas is focused.
            ui.input_mut(|i| {
                i.smooth_scroll_delta = Vec2::ZERO;
            });
        }
        let handle = self.inner.borrow().handle.as_ref().map(|h| h.tx.clone());
        if let Some(tx) = handle {
            if !inputs.is_empty() {
                let _ = tx.send(Event::Ui(Command::Input { card, inputs }));
            }
        }
        if pointer_inside || self.try_focused(card) {
            ui.input_mut(|i| {
                i.events.retain(|event| match event {
                    egui::Event::Text(_)
                    | egui::Event::Paste(_)
                    | egui::Event::Ime(egui::ImeEvent::Commit(_)) => false,
                    egui::Event::Key { key, .. } => *key == egui::Key::Escape,
                    _ => true,
                });
            });
        }
    }

    fn try_focused(&self, card: LiveCardKey) -> bool {
        self.inner.borrow().focus == Some(card)
    }

    pub(crate) fn stop(&self) {
        let handle = self.inner.borrow_mut().handle.take();
        if let Some(mut handle) = handle {
            handle.stop();
        }
        self.inner.borrow_mut().cards.clear();
        self.inner.borrow_mut().ended.clear();
        self.inner.borrow_mut().preview_open.clear();
        self.inner.borrow_mut().focus = None;
        self.inner.borrow_mut().focus_rect = None;
        self.inner.borrow_mut().memory = None;
    }

    #[cfg(test)]
    pub(crate) fn active_pid(&self) -> u32 {
        self.inner
            .borrow()
            .handle
            .as_ref()
            .map_or(0, |h| h.active_pid.load(Ordering::Relaxed))
    }

    #[cfg(test)]
    pub(crate) fn set_fetcher_for_test(&self, fetcher: Fetcher) {
        self.inner.borrow_mut().config.fetcher = fetcher;
    }

    #[cfg(test)]
    pub(crate) fn live_count_from_ui(&self) -> usize {
        self.inner.borrow().cards.len()
    }

    #[cfg(test)]
    pub(crate) fn target_infos_for_test(&self, timeout: Duration) -> Vec<Value> {
        let Some(tx) = self.inner.borrow().handle.as_ref().map(|h| h.tx.clone()) else {
            return Vec::new();
        };
        let (reply, rx) = mpsc::channel();
        if tx.send(Event::Ui(Command::QueryTargets(reply))).is_err() {
            return Vec::new();
        }
        rx.recv_timeout(timeout).unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn browser_contexts_for_test(&self, timeout: Duration) -> Vec<String> {
        let Some(tx) = self.inner.borrow().handle.as_ref().map(|h| h.tx.clone()) else {
            return Vec::new();
        };
        let (reply, rx) = mpsc::channel();
        if tx.send(Event::Ui(Command::QueryContexts(reply))).is_err() {
            return Vec::new();
        }
        rx.recv_timeout(timeout).unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn simulate_live_for_test(
        &self,
        ctx: &egui::Context,
        owner: ShaderOwner,
        snapshot_key: SnapshotKey,
        image: Arc<ColorImage>,
    ) {
        let card = LiveCardKey::new(owner, snapshot_key.source_hash);
        let texture = ctx.load_texture(
            "canvas_live_test",
            Arc::clone(&image),
            TextureOptions::LINEAR,
        );
        let mut inner = self.inner.borrow_mut();
        inner.cards.insert(
            card,
            LiveCardUi {
                request: 1,
                snapshot_key,
                tab_id: Some(1),
                started: true,
                texture: Some(texture),
                last_good: Some(image),
                last_seen_frame: ctx.cumulative_frame_nr(),
                visible_sent: true,
                new_frame: false,
                last_heartbeat: Some(Instant::now()),
            },
        );
    }

    #[cfg(test)]
    pub(crate) fn simulate_element_reply_for_test(&self, reply: ElementReply) {
        self.inner.borrow_mut().test_element = Some(reply);
    }

    #[cfg(test)]
    pub(crate) fn simulate_memory_for_test(&self, reading: Option<MemoryReading>) {
        self.inner.borrow_mut().memory = reading;
    }

    #[cfg(test)]
    pub(crate) fn simulate_ended_for_test(
        &self,
        owner: ShaderOwner,
        source_hash: u64,
        error: &str,
    ) {
        self.inner
            .borrow_mut()
            .ended
            .insert(LiveCardKey::new(owner, source_hash), error.to_string());
    }

    #[cfg(test)]
    pub(crate) fn send_input_for_test(&self, card: LiveCardKey, inputs: Vec<LiveInput>) {
        if let Some(handle) = &self.inner.borrow().handle {
            let _ = handle.tx.send(Event::Ui(Command::Input { card, inputs }));
        }
    }

    #[cfg(test)]
    pub(crate) fn hide_for_test(&self, card: LiveCardKey) {
        if let Some(handle) = &self.inner.borrow().handle {
            let _ = handle.tx.send(Event::Ui(Command::Hidden { card }));
        }
    }

    #[cfg(test)]
    pub(crate) fn show_for_test(&self, ctx: &egui::Context, card: LiveCardKey) {
        if let Some(handle) = &self.inner.borrow().handle {
            let _ = handle.tx.send(Event::Ui(Command::Visible {
                card,
                wake: ctx.clone(),
            }));
        }
    }
}

impl Drop for LiveHost {
    fn drop(&mut self) {
        if let Ok(inner) = self.inner.try_borrow() {
            if inner.handle.is_none() {
                return;
            }
        }
        self.stop();
    }
}

fn theme_chip_radius() -> u8 {
    crate::settings::theme::CHIP_RADIUS
}

const CANVAS_SNAPSHOT_HEIGHT: f32 = 280.0;

fn fit(size: Vec2, room: Vec2) -> Vec2 {
    let size = size.max(Vec2::splat(1.0));
    let room = room.max(Vec2::splat(1.0));
    size * (room.x / size.x).min(room.y / size.y)
}

// ----- Worker -----

struct PendingReq {
    method: String,
    kind: PendingKind,
}

struct ElementQuery {
    tab_id: u64,
    pick: ElementPick,
    reply: Sender<ElementResult>,
    wake: egui::Context,
}

#[derive(Clone, Copy)]
enum PendingKind {
    Ignore,
    Handshake,
    BrowserHealth,
    CreateContext {
        tab_id: u64,
    },
    CreateTarget {
        tab_id: u64,
    },
    Attach {
        tab_id: u64,
    },
    EnableFetch {
        tab_id: u64,
    },
    Navigate {
        tab_id: u64,
    },
    Ping {
        tab_id: u64,
    },
    StartScreencast {
        tab_id: u64,
    },
    ElementFrame {
        tab_id: u64,
        query_id: u64,
    },
    ElementWorld {
        tab_id: u64,
        query_id: u64,
    },
    ElementName {
        tab_id: u64,
        query_id: u64,
    },
    #[cfg(test)]
    QueryTargets,
    #[cfg(test)]
    QueryContexts,
}

struct ClickTrack {
    button: MouseButton,
    at: Instant,
    x: f64,
    y: f64,
    count: u32,
}

struct InputState {
    last_x: f64,
    last_y: f64,
    buttons: u32,
    held_buttons: Vec<(MouseButton, f64, f64, u32)>,
    held_keys: Vec<(KeySpec, u32)>,
    last_click: Option<ClickTrack>,
    press_click_count: Option<(MouseButton, u32)>,
}

impl Default for InputState {
    fn default() -> Self {
        Self {
            last_x: 0.0,
            last_y: 0.0,
            buttons: 0,
            held_buttons: Vec::new(),
            held_keys: Vec::new(),
            last_click: None,
            press_click_count: None,
        }
    }
}

struct Tab {
    request: u64,
    card: LiveCardKey,
    snapshot_key: SnapshotKey,
    html: String,
    scale: f64,
    context_id: String,
    target_id: String,
    session_id: String,
    policy: FetchPolicy,
    running: bool,
    lifecycle: Lifecycle,
    wake: egui::Context,
    screencast_active: bool,
    screencast_retry_at: Option<Instant>,
    every_nth: u32,
    ping_due: Instant,
    ping_sent: Option<Instant>,
    decode_seq: u64,
    delivered_seq: u64,
    last_image: Option<Arc<ColorImage>>,
    input: InputState,
}

impl Tab {
    fn session(&self) -> Option<&str> {
        (!self.session_id.is_empty()).then_some(self.session_id.as_str())
    }
}

struct Worker {
    cdp: Option<Cdp>,
    active_pid: Arc<AtomicU32>,
    stopping: Arc<AtomicBool>,
    results: Arc<Mutex<VecDeque<LiveUpdate>>>,
    tx: Sender<Event>,
    fetcher: Fetcher,
    timings: LiveTimings,
    #[cfg(test)]
    launch_delay: Duration,
    tabs: HashMap<u64, Tab>,
    owner_tab: HashMap<ShaderOwner, u64>,
    session_tab: HashMap<String, u64>,
    target_tab: HashMap<String, u64>,
    pending: HashMap<u64, PendingReq>,
    element_queries: HashMap<u64, ElementQuery>,
    next_element_query: u64,
    queued_opens: VecDeque<OpenRequest>,
    browser_ready: bool,
    browser_generation: u64,
    handshake_started: Option<Instant>,
    next_tab_id: u64,
    cache: CdnCache,
    active_fetches: usize,
    pending_fetches: VecDeque<(u64, String, String, String)>,
    decoder: Decoder,
    rate: ScreencastRate,
    next_memory_poll: Instant,
    next_health: Instant,
    health_pending: Option<Instant>,
    #[cfg(test)]
    query_reply: Option<Sender<Vec<Value>>>,
    #[cfg(test)]
    query_contexts_reply: Option<Sender<Vec<String>>>,
    shutting_down: bool,
}

fn worker_loop(
    rx: Receiver<Event>,
    tx: Sender<Event>,
    results: Arc<Mutex<VecDeque<LiveUpdate>>>,
    active_pid: Arc<AtomicU32>,
    stopping: Arc<AtomicBool>,
    config: LiveConfig,
    ack: Sender<()>,
) {
    let decoder = Decoder::spawn(tx.clone());
    let now = Instant::now();
    let mut worker = Worker {
        cdp: None,
        active_pid,
        stopping,
        results,
        tx,
        fetcher: config.fetcher,
        timings: config.timings,
        #[cfg(test)]
        launch_delay: config.launch_delay,
        tabs: HashMap::new(),
        owner_tab: HashMap::new(),
        session_tab: HashMap::new(),
        target_tab: HashMap::new(),
        pending: HashMap::new(),
        element_queries: HashMap::new(),
        next_element_query: 1,
        queued_opens: VecDeque::new(),
        browser_ready: false,
        browser_generation: 0,
        handshake_started: None,
        next_tab_id: 1,
        cache: CdnCache::default(),
        active_fetches: 0,
        pending_fetches: VecDeque::new(),
        decoder,
        rate: ScreencastRate::new(),
        next_memory_poll: now,
        next_health: now + config.timings.browser_health,
        health_pending: None,
        #[cfg(test)]
        query_reply: None,
        #[cfg(test)]
        query_contexts_reply: None,
        shutting_down: false,
    };
    loop {
        if worker.stopping.load(Ordering::Relaxed) {
            worker.cleanup();
            let _ = ack.send(());
            return;
        }
        let timeout = worker.next_timeout(Instant::now());
        let event = match rx.recv_timeout(timeout) {
            Ok(event) => Some(event),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => {
                worker.cleanup();
                return;
            }
        };
        if let Some(event) = event {
            match event {
                Event::Ui(Command::Stop) => {
                    worker.cleanup();
                    let _ = ack.send(());
                    return;
                }
                Event::Ui(command) => worker.on_command(command),
                Event::Cdp {
                    generation,
                    incoming,
                } => worker.on_cdp(generation, incoming),
                Event::Fetch(done) => worker.on_fetch_done(done),
                Event::Decoded(decoded) => worker.on_decoded(decoded),
            }
        }
        worker.tick(Instant::now());
    }
}

impl Worker {
    fn push(&self, update: LiveUpdate) {
        let mut results = self
            .results
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        push_update(&mut results, update);
    }

    fn cleanup(&mut self) {
        if self.shutting_down {
            return;
        }
        self.shutting_down = true;
        self.cancel_all_element_queries();
        self.tabs.clear();
        self.owner_tab.clear();
        self.session_tab.clear();
        self.target_tab.clear();
        self.pending.clear();
        self.pending_fetches.clear();
        self.queued_opens.clear();
        if let Some(mut cdp) = self.cdp.take() {
            cdp.shutdown();
        }
        self.active_pid.store(0, Ordering::Relaxed);
        self.browser_ready = false;
        self.decoder.stop();
    }

    fn stop_browser(&mut self) {
        self.cancel_all_element_queries();
        self.pending.clear();
        self.session_tab.clear();
        self.target_tab.clear();
        self.browser_ready = false;
        self.handshake_started = None;
        self.health_pending = None;
        if let Some(mut cdp) = self.cdp.take() {
            cdp.shutdown();
        }
        self.active_pid.store(0, Ordering::Relaxed);
    }

    fn on_command(&mut self, command: Command) {
        let now = Instant::now();
        match command {
            Command::Open(open) => self.open_tab(open, false),
            Command::Restart(open) => self.open_tab(open, true),
            Command::Freeze { card } => {
                if let Some(id) = self.tab_for_card(card) {
                    self.close_tab(id, None, now, true, true);
                }
            }
            Command::Visible { card, wake } => {
                if let Some(id) = self.tab_for_card(card) {
                    if let Some(tab) = self.tabs.get_mut(&id) {
                        tab.wake = wake;
                        tab.lifecycle.last_heartbeat = now;
                        let resumed = tab.lifecycle.show(now);
                        if resumed {
                            self.start_screencast(id, now);
                        }
                    }
                }
            }
            Command::Hidden { card } => {
                if let Some(id) = self.tab_for_card(card) {
                    self.hide_tab(id, now);
                }
            }
            Command::Input { card, inputs } => {
                if let Some(id) = self.tab_for_card(card) {
                    if self.tabs.get(&id).is_some_and(|tab| tab.lifecycle.visible) {
                        self.send_inputs(id, inputs, now);
                    }
                }
            }
            Command::Release { card } => {
                if let Some(id) = self.tab_for_card(card) {
                    self.release_all(id);
                }
            }
            Command::Element {
                card,
                pick,
                reply,
                wake,
            } => self.start_element_query(card, pick, reply, wake),
            #[cfg(test)]
            Command::QueryTargets(reply) => {
                self.query_reply = Some(reply);
                if let Err(e) = self.send_tracked(
                    "Target.getTargets",
                    json!({}),
                    None,
                    PendingKind::QueryTargets,
                ) {
                    tracing::debug!(error = %e, "canvas live target query failed");
                    if let Some(reply) = self.query_reply.take() {
                        let _ = reply.send(Vec::new());
                    }
                }
            }
            #[cfg(test)]
            Command::QueryContexts(reply) => {
                self.query_contexts_reply = Some(reply);
                if let Err(e) = self.send_tracked(
                    "Target.getBrowserContexts",
                    json!({}),
                    None,
                    PendingKind::QueryContexts,
                ) {
                    tracing::debug!(error = %e, "canvas live context query failed");
                    if let Some(reply) = self.query_contexts_reply.take() {
                        let _ = reply.send(Vec::new());
                    }
                }
            }
            Command::Stop => {}
        }
    }

    fn send_element_result(
        reply: &Sender<ElementResult>,
        wake: &egui::Context,
        kind: ElementReply,
    ) {
        let _ = reply.send(ElementResult {
            reply: kind,
            at: Instant::now(),
        });
        wake.request_repaint();
    }

    fn start_element_query(
        &mut self,
        card: LiveCardKey,
        pick: ElementPick,
        reply: Sender<ElementResult>,
        wake: egui::Context,
    ) {
        let Some(tab_id) = self.tab_for_card(card) else {
            Self::send_element_result(&reply, &wake, ElementReply::None);
            return;
        };
        let Some(session) = self
            .tabs
            .get(&tab_id)
            .and_then(Tab::session)
            .map(str::to_string)
        else {
            Self::send_element_result(&reply, &wake, ElementReply::None);
            return;
        };
        let query_id = self.next_element_query;
        self.next_element_query = self.next_element_query.wrapping_add(1);
        self.element_queries.insert(
            query_id,
            ElementQuery {
                tab_id,
                pick,
                reply,
                wake,
            },
        );
        if let Err(e) = self.send_tracked(
            "Page.getFrameTree",
            json!({}),
            Some(&session),
            PendingKind::ElementFrame { tab_id, query_id },
        ) {
            tracing::debug!(error = %e, "canvas element frame tree failed");
            self.fail_element_query(query_id);
        }
    }

    fn finish_element_query(&mut self, query_id: u64, reply: ElementReply) {
        if let Some(query) = self.element_queries.remove(&query_id) {
            Self::send_element_result(&query.reply, &query.wake, reply);
        }
    }

    fn fail_element_query(&mut self, query_id: u64) {
        self.finish_element_query(query_id, ElementReply::None);
    }

    fn cancel_element_queries_for_tab(&mut self, tab_id: u64) {
        let ids: Vec<u64> = self
            .element_queries
            .iter()
            .filter(|(_, query)| query.tab_id == tab_id)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.finish_element_query(id, ElementReply::None);
        }
    }

    fn cancel_all_element_queries(&mut self) {
        let ids: Vec<u64> = self.element_queries.keys().copied().collect();
        for id in ids {
            self.finish_element_query(id, ElementReply::None);
        }
    }

    fn tab_for_card(&self, card: LiveCardKey) -> Option<u64> {
        self.owner_tab
            .get(&card.owner)
            .copied()
            .filter(|id| self.tabs.get(id).is_some_and(|tab| tab.card == card))
    }

    fn open_tab(&mut self, open: OpenRequest, restart: bool) {
        let now = Instant::now();
        let card = open.card;
        if let Some(old_id) = self.tab_for_card(card) {
            if !restart {
                if let Some(tab) = self.tabs.get_mut(&old_id) {
                    tab.wake = open.wake;
                    tab.lifecycle.last_heartbeat = now;
                    let resumed = tab.lifecycle.show(now);
                    if resumed {
                        self.start_screencast(old_id, now);
                    }
                }
                return;
            }
            self.close_tab(old_id, None, now, false, false);
        } else if let Some(old_id) = self.owner_tab.get(&card.owner).copied() {
            if self.tabs.contains_key(&old_id) {
                self.close_tab(old_id, None, now, false, false);
            }
        }
        if self.tabs.len() >= MAX_LIVE_TABS {
            self.fail_open(open, "too many live canvases");
            return;
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let tab = Tab {
            request: open.request,
            card,
            snapshot_key: open.snapshot_key,
            html: open.html.clone(),
            scale: open.scale,
            context_id: String::new(),
            target_id: String::new(),
            session_id: String::new(),
            policy: FetchPolicy::new(),
            running: false,
            lifecycle: Lifecycle::new(now),
            wake: open.wake.clone(),
            screencast_active: false,
            screencast_retry_at: None,
            every_nth: self.rate.current,
            ping_due: now + self.timings.ping_every,
            ping_sent: None,
            decode_seq: 0,
            delivered_seq: 0,
            last_image: None,
            input: InputState::default(),
        };
        let wake = tab.wake.clone();
        self.tabs.insert(id, tab);
        self.owner_tab.insert(card.owner, id);
        self.recompute_every_nth();
        if self.cdp.is_none() {
            self.start_browser(open);
        } else if self.browser_ready {
            self.start_tab_requests(id);
        } else {
            self.queued_opens.push_back(open);
        }
        wake.request_repaint();
    }

    fn start_browser(&mut self, open: OpenRequest) {
        if self.stopping.load(Ordering::Relaxed) {
            self.fail_open(open, "stopped");
            return;
        }
        let Some(binary) = chromium::binary() else {
            self.fail_open(open, "no chromium");
            return;
        };
        let profile = match Profile::create() {
            Ok(profile) => profile,
            Err(e) => {
                tracing::debug!(error = %e, "canvas live profile unavailable");
                self.fail_open(open, "profile unavailable");
                return;
            }
        };
        let tx = self.tx.clone();
        self.browser_generation = self.browser_generation.wrapping_add(1);
        let generation = self.browser_generation;
        let cdp = match Cdp::launch_with_sink(&binary, profile, move |incoming| {
            let _ = tx.send(Event::Cdp {
                generation,
                incoming,
            });
        }) {
            Ok(cdp) => cdp,
            Err(e) => {
                tracing::debug!(error = %e, "canvas live chromium could not start");
                self.fail_open(open, "spawn chromium");
                return;
            }
        };
        let pid = cdp.pid();
        self.active_pid.store(pid, Ordering::Relaxed);
        self.cdp = Some(cdp);
        #[cfg(test)]
        if !self.launch_delay.is_zero() {
            let deadline = Instant::now() + self.launch_delay;
            while Instant::now() < deadline {
                if self.stopping.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        if self.stopping.load(Ordering::Relaxed) {
            self.stop_browser();
            return;
        }
        self.queued_opens.push_back(open);
        self.send_handshake();
    }

    fn fail_open(&mut self, open: OpenRequest, reason: &str) {
        tracing::debug!(reason, "canvas live could not open");
        if let Some(id) = self.tab_for_open(&open) {
            self.tabs.remove(&id);
            self.owner_tab.remove(&open.card.owner);
            self.pending.retain(|_, req| !pending_mentions_tab(req, id));
            self.recompute_every_nth();
        }
        self.push(LiveUpdate::Closed {
            card: open.card,
            request: open.request,
            snapshot_key: open.snapshot_key,
            image: None,
            error: Some(crate::i18n::t().chat.rich_canvas_failed_generic.to_string()),
        });
        open.wake.request_repaint();
    }

    fn tab_for_open(&self, open: &OpenRequest) -> Option<u64> {
        self.owner_tab.get(&open.card.owner).copied().filter(|id| {
            self.tabs
                .get(id)
                .is_some_and(|tab| tab.request == open.request)
        })
    }

    fn send_handshake(&mut self) {
        let Some(cdp) = self.cdp.as_mut() else {
            return;
        };
        match cdp.send("Browser.getVersion", json!({}), None) {
            Ok(id) => {
                self.pending.insert(
                    id,
                    PendingReq {
                        method: "Browser.getVersion".into(),
                        kind: PendingKind::Handshake,
                    },
                );
                self.handshake_started = Some(Instant::now());
            }
            Err(e) => {
                tracing::debug!(error = %e, "canvas live handshake send failed");
                self.browser_failure("pipe closed");
            }
        }
    }

    fn drain_queued_opens(&mut self) {
        while let Some(open) = self.queued_opens.pop_front() {
            if let Some(id) = self.owner_tab.get(&open.card.owner).copied().filter(|id| {
                self.tabs
                    .get(id)
                    .is_some_and(|tab| tab.request == open.request)
            }) {
                self.start_tab_requests(id);
            } else {
                // The owner switched while waiting for the browser to come up.
                self.push(LiveUpdate::Closed {
                    card: open.card,
                    request: open.request,
                    snapshot_key: open.snapshot_key,
                    image: None,
                    error: None,
                });
                open.wake.request_repaint();
            }
        }
    }

    fn start_tab_requests(&mut self, tab_id: u64) {
        if self.cdp.is_none() {
            return;
        }
        let Some(tab) = self.tabs.get(&tab_id) else {
            return;
        };
        let wake = tab.wake.clone();
        let id = match self.send_tracked(
            "Target.createBrowserContext",
            json!({"disposeOnDetach": true}),
            None,
            PendingKind::CreateContext { tab_id },
        ) {
            Ok(id) => id,
            Err(e) => {
                tracing::debug!(error = %e, "canvas live create context send failed");
                self.fail_tab_browser(tab_id, e);
                return;
            }
        };
        let _ = id;
        wake.request_repaint();
    }

    fn send_tracked(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
        kind: PendingKind,
    ) -> Result<u64, String> {
        let Some(cdp) = self.cdp.as_mut() else {
            return Err("no browser".into());
        };
        let id = cdp.send(method, params, session)?;
        self.pending.insert(
            id,
            PendingReq {
                method: method.to_string(),
                kind,
            },
        );
        Ok(id)
    }

    fn send_ignore(&mut self, method: &str, params: Value, session: Option<&str>) {
        if let Err(e) = self.send_tracked(method, params, session, PendingKind::Ignore) {
            tracing::debug!(error = %e, method, "canvas live command failed");
        }
    }

    fn on_cdp(&mut self, generation: u64, incoming: Incoming) {
        if generation != self.browser_generation || self.cdp.is_none() {
            return;
        }
        match incoming {
            Incoming::Closed(reason) => {
                if self.cdp.is_none() {
                    return;
                }
                tracing::debug!(reason, "canvas live pipe closed");
                self.browser_failure(&reason);
            }
            Incoming::Message(msg) => self.on_cdp_message(msg),
        }
    }

    fn on_cdp_message(&mut self, msg: Value) {
        if let Some(id) = msg.get("id").and_then(Value::as_u64) {
            let Some(req) = self.pending.remove(&id) else {
                return;
            };
            if let Some(error) = msg.get("error") {
                let text = format!("CDP {}: {error}", req.method);
                self.on_pending_error(req, text);
                return;
            }
            let result = msg.get("result").cloned().unwrap_or(Value::Null);
            self.on_pending_result(req, result);
            return;
        }
        let Some(method) = msg.get("method").and_then(Value::as_str) else {
            return;
        };
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let session = msg.get("sessionId").and_then(Value::as_str);
        let tab_id = session
            .and_then(|session| self.session_tab.get(session).copied())
            .or_else(|| {
                params
                    .get("targetId")
                    .and_then(Value::as_str)
                    .and_then(|target| self.target_tab.get(target).copied())
            });
        match method {
            "Fetch.requestPaused" => {
                if let Some(tab_id) = tab_id {
                    self.on_fetch_paused(tab_id, &params);
                }
            }
            "Page.screencastFrame" => {
                if let Some(tab_id) = tab_id {
                    self.on_screencast_frame(tab_id, session, &params);
                }
            }
            "Page.javascriptDialogOpening" => {
                let session = session.and_then(|session| {
                    self.session_tab
                        .get(session)
                        .and_then(|id| self.tabs.get(id))
                        .and_then(|tab| tab.session())
                        .map(str::to_string)
                });
                if let Some(session) = session {
                    self.send_ignore(
                        "Page.handleJavaScriptDialog",
                        json!({"accept": false}),
                        Some(&session),
                    );
                }
            }
            "Inspector.targetCrashed" => {
                if let Some(tab_id) = tab_id {
                    self.fail_tab(tab_id, Some(crashed_reason()), Instant::now());
                }
            }
            "Target.targetCrashed" => {
                if let Some(tab_id) = tab_id {
                    self.fail_tab(tab_id, Some(crashed_reason()), Instant::now());
                }
            }
            "Target.detachedFromTarget" => {
                if let Some(tab_id) = tab_id {
                    if self.tabs.contains_key(&tab_id) {
                        self.fail_tab(
                            tab_id,
                            Some(crate::i18n::t().chat.rich_canvas_failed_generic.to_string()),
                            Instant::now(),
                        );
                    }
                }
            }
            _ => {}
        }
    }

    fn on_pending_error(&mut self, req: PendingReq, error: String) {
        tracing::debug!(error = %error, method = %req.method, "canvas live CDP error");
        match req.kind {
            PendingKind::Handshake | PendingKind::BrowserHealth => self.browser_failure(&error),
            PendingKind::CreateContext { tab_id }
            | PendingKind::CreateTarget { tab_id }
            | PendingKind::Attach { tab_id }
            | PendingKind::EnableFetch { tab_id }
            | PendingKind::Navigate { tab_id } => {
                self.fail_tab(
                    tab_id,
                    Some(crate::i18n::t().chat.rich_canvas_failed_generic.to_string()),
                    Instant::now(),
                );
            }
            PendingKind::StartScreencast { tab_id } => {
                if let Some(tab) = self.tabs.get_mut(&tab_id) {
                    tab.screencast_active = false;
                    if tab.running && tab.lifecycle.visible {
                        tab.screencast_retry_at = Some(Instant::now() + Duration::from_millis(40));
                    }
                }
            }
            PendingKind::Ping { tab_id } => {
                self.fail_tab(tab_id, Some(not_responding_reason()), Instant::now());
            }
            PendingKind::ElementFrame { query_id, .. }
            | PendingKind::ElementWorld { query_id, .. }
            | PendingKind::ElementName { query_id, .. } => self.fail_element_query(query_id),
            #[cfg(test)]
            PendingKind::QueryTargets => {
                if let Some(reply) = self.query_reply.take() {
                    let _ = reply.send(Vec::new());
                }
            }
            #[cfg(test)]
            PendingKind::QueryContexts => {
                if let Some(reply) = self.query_contexts_reply.take() {
                    let _ = reply.send(Vec::new());
                }
            }
            PendingKind::Ignore => {}
        }
    }

    fn on_pending_result(&mut self, req: PendingReq, result: Value) {
        let now = Instant::now();
        match req.kind {
            PendingKind::Ignore => {}
            PendingKind::Handshake => {
                self.browser_ready = true;
                self.handshake_started = None;
                self.next_health = now + self.timings.browser_health;
                self.send_ignore("Target.setDiscoverTargets", json!({"discover": true}), None);
                self.drain_queued_opens();
            }
            PendingKind::BrowserHealth => {
                self.health_pending = None;
                self.next_health = now + self.timings.browser_health;
            }
            PendingKind::CreateContext { tab_id } => {
                let context_id = result
                    .get("browserContextId")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if !self.tabs.contains_key(&tab_id) {
                    if let Some(context_id) = context_id {
                        self.send_ignore(
                            "Target.disposeBrowserContext",
                            json!({"browserContextId": context_id}),
                            None,
                        );
                    }
                    return;
                }
                let Some(context_id) = context_id else {
                    self.fail_tab(
                        tab_id,
                        Some(crate::i18n::t().chat.rich_canvas_failed_generic.to_string()),
                        now,
                    );
                    return;
                };
                if let Some(tab) = self.tabs.get_mut(&tab_id) {
                    tab.context_id = context_id.clone();
                }
                if let Err(e) = self.send_tracked(
                    "Target.createTarget",
                    json!({"url": "about:blank", "browserContextId": context_id}),
                    None,
                    PendingKind::CreateTarget { tab_id },
                ) {
                    tracing::debug!(error = %e, "canvas live create target send failed");
                    self.fail_tab_browser(tab_id, e);
                }
            }
            PendingKind::CreateTarget { tab_id } => {
                let target_id = result
                    .get("targetId")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if !self.tabs.contains_key(&tab_id) {
                    if let Some(target_id) = target_id {
                        self.send_ignore(
                            "Target.closeTarget",
                            json!({"targetId": target_id}),
                            None,
                        );
                    }
                    return;
                }
                let Some(target_id) = target_id else {
                    self.fail_tab(
                        tab_id,
                        Some(crate::i18n::t().chat.rich_canvas_failed_generic.to_string()),
                        now,
                    );
                    return;
                };
                if let Some(tab) = self.tabs.get_mut(&tab_id) {
                    tab.target_id = target_id.clone();
                }
                self.target_tab.insert(target_id.clone(), tab_id);
                self.send_ignore(
                    "Target.activateTarget",
                    json!({"targetId": target_id}),
                    None,
                );
                if let Err(e) = self.send_tracked(
                    "Target.attachToTarget",
                    json!({"targetId": target_id, "flatten": true}),
                    None,
                    PendingKind::Attach { tab_id },
                ) {
                    tracing::debug!(error = %e, "canvas live attach send failed");
                    self.fail_tab_browser(tab_id, e);
                }
            }
            PendingKind::Attach { tab_id } => {
                let Some(session_id) = result
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                else {
                    self.fail_tab(
                        tab_id,
                        Some(crate::i18n::t().chat.rich_canvas_failed_generic.to_string()),
                        now,
                    );
                    return;
                };
                if let Some(tab) = self.tabs.get_mut(&tab_id) {
                    tab.session_id = session_id.clone();
                }
                self.session_tab.insert(session_id.clone(), tab_id);
                let (scale, context_id) = match self.tabs.get(&tab_id) {
                    Some(tab) => (tab.scale, tab.context_id.clone()),
                    None => return,
                };
                let session = session_id.as_str();
                self.send_ignore("Page.enable", json!({}), Some(session));
                self.send_ignore("Page.bringToFront", json!({}), Some(session));
                self.send_ignore("Inspector.enable", json!({}), Some(session));
                self.send_ignore(
                    "Page.setInterceptFileChooserDialog",
                    json!({"enabled": true}),
                    Some(session),
                );
                self.send_ignore(
                    "Emulation.setDeviceMetricsOverride",
                    json!({
                        "width": SNAPSHOT_W,
                        "height": SNAPSHOT_H,
                        "deviceScaleFactor": scale,
                        "mobile": false,
                    }),
                    Some(session),
                );
                self.send_ignore(
                    "Browser.setDownloadBehavior",
                    json!({"behavior": "deny", "browserContextId": context_id}),
                    None,
                );
                if let Err(e) = self.send_tracked(
                    "Fetch.enable",
                    json!({"patterns": [{"urlPattern": "*"}]}),
                    Some(session),
                    PendingKind::EnableFetch { tab_id },
                ) {
                    tracing::debug!(error = %e, "canvas live fetch enable send failed");
                    self.fail_tab_browser(tab_id, e);
                }
            }
            PendingKind::EnableFetch { tab_id } => {
                let Some(session) = self
                    .tabs
                    .get(&tab_id)
                    .and_then(Tab::session)
                    .map(str::to_string)
                else {
                    return;
                };
                if let Err(e) = self.send_tracked(
                    "Page.navigate",
                    json!({"url": CANVAS_URL}),
                    Some(&session),
                    PendingKind::Navigate { tab_id },
                ) {
                    tracing::debug!(error = %e, "canvas live navigate send failed");
                    self.fail_tab_browser(tab_id, e);
                }
            }
            PendingKind::Navigate { tab_id } => {
                if let Some(error) = result
                    .get("errorText")
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                {
                    tracing::debug!(error, "canvas live navigation failed");
                    self.fail_tab(
                        tab_id,
                        Some(crate::i18n::t().chat.rich_canvas_failed_generic.to_string()),
                        now,
                    );
                    return;
                }
                let Some((visible, wake)) = self.tabs.get_mut(&tab_id).map(|tab| {
                    tab.running = true;
                    tab.ping_due = now + self.timings.ping_every;
                    (tab.lifecycle.visible, tab.wake.clone())
                }) else {
                    return;
                };
                if let Some(tab) = self.tabs.get(&tab_id) {
                    self.push(LiveUpdate::Started {
                        card: tab.card,
                        request: tab.request,
                        tab_id,
                    });
                }
                if visible {
                    self.start_screencast(tab_id, now);
                }
                wake.request_repaint();
            }
            PendingKind::StartScreencast { tab_id } => {
                if let Some(tab) = self.tabs.get_mut(&tab_id) {
                    tab.screencast_retry_at = None;
                }
            }
            PendingKind::Ping { tab_id } => {
                if let Some(tab) = self.tabs.get_mut(&tab_id) {
                    tab.ping_sent = None;
                    tab.ping_due = now + self.timings.ping_every;
                }
            }
            PendingKind::ElementFrame { tab_id, query_id } => {
                let frame_id = result
                    .pointer("/frameTree/frame/id")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let session = self
                    .tabs
                    .get(&tab_id)
                    .and_then(Tab::session)
                    .map(str::to_string);
                let (Some(frame_id), Some(session)) = (frame_id, session) else {
                    self.fail_element_query(query_id);
                    return;
                };
                if !self.element_queries.contains_key(&query_id) {
                    return;
                }
                if let Err(e) = self.send_tracked(
                    "Page.createIsolatedWorld",
                    json!({"frameId": frame_id, "worldName": "xade-point"}),
                    Some(&session),
                    PendingKind::ElementWorld { tab_id, query_id },
                ) {
                    tracing::debug!(error = %e, "canvas element isolated world failed");
                    self.fail_element_query(query_id);
                }
            }
            PendingKind::ElementWorld { tab_id, query_id } => {
                let Some(context_id) = result.get("executionContextId").and_then(Value::as_u64)
                else {
                    self.fail_element_query(query_id);
                    return;
                };
                let Some(pick) = self.element_queries.get(&query_id).map(|query| query.pick) else {
                    return;
                };
                let Some(session) = self
                    .tabs
                    .get(&tab_id)
                    .and_then(Tab::session)
                    .map(str::to_string)
                else {
                    self.fail_element_query(query_id);
                    return;
                };
                let (w, h) = if pick.is_pin {
                    (0.0, 0.0)
                } else {
                    (pick.w, pick.h)
                };
                let area = json!({
                    "x": f64::from(pick.x) * f64::from(SNAPSHOT_W),
                    "y": f64::from(pick.y) * f64::from(SNAPSHOT_H),
                    "w": f64::from(w) * f64::from(SNAPSHOT_W),
                    "h": f64::from(h) * f64::from(SNAPSHOT_H),
                    "isPin": pick.is_pin,
                });
                if let Err(e) = self.send_tracked(
                    "Runtime.callFunctionOn",
                    json!({
                        "executionContextId": context_id,
                        "functionDeclaration": ELEMENT_JS,
                        "returnByValue": true,
                        "arguments": [{"value": area}],
                    }),
                    Some(&session),
                    PendingKind::ElementName { tab_id, query_id },
                ) {
                    tracing::debug!(error = %e, "canvas element name extraction failed");
                    self.fail_element_query(query_id);
                }
            }
            PendingKind::ElementName { query_id, .. } => {
                let reply = result.pointer("/result/value").and_then(|value| {
                    let role = value.get("role").and_then(Value::as_str).unwrap_or("");
                    let tag = value.get("tag").and_then(Value::as_str).unwrap_or("");
                    let name = value.get("name").and_then(Value::as_str).unwrap_or("");
                    point::clean_element(role, tag, name).map(ElementReply::Found)
                });
                self.finish_element_query(query_id, reply.unwrap_or(ElementReply::None));
            }
            #[cfg(test)]
            PendingKind::QueryTargets => {
                if let Some(reply) = self.query_reply.take() {
                    let infos = result
                        .get("targetInfos")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let _ = reply.send(infos);
                }
            }
            #[cfg(test)]
            PendingKind::QueryContexts => {
                if let Some(reply) = self.query_contexts_reply.take() {
                    let ids = result
                        .get("browserContextIds")
                        .and_then(Value::as_array)
                        .map(|ids| {
                            ids.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default();
                    let _ = reply.send(ids);
                }
            }
        }
    }

    fn start_screencast(&mut self, tab_id: u64, now: Instant) {
        let Some(tab) = self.tabs.get(&tab_id) else {
            return;
        };
        if !tab.running || !tab.lifecycle.visible || tab.screencast_active {
            return;
        }
        let session = tab.session().map(str::to_string);
        let scale = tab.scale;
        let phys_w = ((f64::from(SNAPSHOT_W) * scale).round() as u32).min(1280);
        let phys_h = ((f64::from(SNAPSHOT_H) * scale).round() as u32).min(800);
        let nth = self.rate.current;
        if let Some(session) = session {
            if let Err(e) = self.send_tracked(
                "Page.startScreencast",
                json!({
                    "format": "jpeg",
                    "quality": 80,
                    "maxWidth": phys_w,
                    "maxHeight": phys_h,
                    "everyNthFrame": nth,
                }),
                Some(&session),
                PendingKind::StartScreencast { tab_id },
            ) {
                tracing::debug!(error = %e, "canvas live start screencast send failed");
                return;
            }
            if let Some(tab) = self.tabs.get_mut(&tab_id) {
                tab.screencast_active = true;
                tab.screencast_retry_at = None;
                tab.every_nth = nth;
                tab.lifecycle.last_heartbeat = now;
            }
        }
    }

    fn stop_screencast(&mut self, tab_id: u64) {
        let Some(session) = self
            .tabs
            .get(&tab_id)
            .and_then(Tab::session)
            .map(str::to_string)
        else {
            return;
        };
        if self
            .tabs
            .get(&tab_id)
            .is_some_and(|tab| tab.screencast_active)
        {
            self.send_ignore("Page.stopScreencast", json!({}), Some(&session));
            if let Some(tab) = self.tabs.get_mut(&tab_id) {
                tab.screencast_active = false;
                tab.screencast_retry_at = None;
            }
        }
    }

    fn recompute_every_nth(&mut self) {
        let Some(next) = self.rate.update(self.tabs.len()) else {
            return;
        };
        for tab_id in self.tabs.keys().copied().collect::<Vec<_>>() {
            let (active, session, scale) = match self.tabs.get(&tab_id) {
                Some(tab) => (
                    tab.screencast_active,
                    tab.session().map(str::to_string),
                    tab.scale,
                ),
                None => continue,
            };
            if !active {
                if let Some(tab) = self.tabs.get_mut(&tab_id) {
                    tab.every_nth = next;
                }
                continue;
            }
            if let Some(session) = session {
                self.send_ignore("Page.stopScreencast", json!({}), Some(&session));
                let phys_w = ((f64::from(SNAPSHOT_W) * scale).round() as u32).min(1280);
                let phys_h = ((f64::from(SNAPSHOT_H) * scale).round() as u32).min(800);
                self.send_ignore(
                    "Page.startScreencast",
                    json!({
                        "format": "jpeg",
                        "quality": 80,
                        "maxWidth": phys_w,
                        "maxHeight": phys_h,
                        "everyNthFrame": next,
                    }),
                    Some(&session),
                );
                if let Some(tab) = self.tabs.get_mut(&tab_id) {
                    tab.every_nth = next;
                }
            }
        }
    }

    fn on_screencast_frame(&mut self, tab_id: u64, session: Option<&str>, params: &Value) {
        let frame_ack = params.get("sessionId").and_then(Value::as_u64);
        if let (Some(session), Some(frame_ack)) = (session, frame_ack) {
            self.send_ignore(
                "Page.screencastFrameAck",
                json!({"sessionId": frame_ack}),
                Some(session),
            );
        }
        let Some(data) = params.get("data").and_then(Value::as_str) else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(&tab_id) else {
            return;
        };
        if !tab.lifecycle.visible {
            return;
        }
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
            tracing::debug!("canvas live frame base64 decode failed");
            return;
        };
        let Some(tab) = self.tabs.get_mut(&tab_id) else {
            return;
        };
        tab.decode_seq += 1;
        let seq = tab.decode_seq;
        self.decoder.submit(tab_id, seq, bytes);
    }

    fn on_decoded(&mut self, decoded: DecodedFrame) {
        let Some(tab) = self.tabs.get_mut(&decoded.tab_id) else {
            return;
        };
        if decoded.seq < tab.delivered_seq {
            return;
        }
        match decoded.result {
            Ok(image) => {
                if !tab.lifecycle.visible {
                    return;
                }
                tab.delivered_seq = decoded.seq;
                tab.last_image = Some(Arc::clone(&image));
                tab.lifecycle.note_frame_delivered(Instant::now());
                let card = tab.card;
                let wake = tab.wake.clone();
                self.push(LiveUpdate::Frame { card, image });
                wake.request_repaint();
            }
            Err(e) => tracing::debug!(error = %e, "canvas live frame decode failed"),
        }
    }

    fn on_fetch_paused(&mut self, tab_id: u64, params: &Value) {
        let Some(request_id) = params.get("requestId").and_then(Value::as_str) else {
            return;
        };
        let request = params.get("request").unwrap_or(&Value::Null);
        let url = request.get("url").and_then(Value::as_str).unwrap_or("");
        let method = request.get("method").and_then(Value::as_str).unwrap_or("");
        let resource_type = params
            .get("resourceType")
            .and_then(Value::as_str)
            .unwrap_or("");
        let (decision, session, html) = match self.tabs.get_mut(&tab_id) {
            Some(tab) => (
                tab.policy.decide(url, method, resource_type),
                tab.session().map(str::to_string),
                tab.html.clone(),
            ),
            None => return,
        };
        match decision {
            FetchDecision::Document => {
                let body = base64::engine::general_purpose::STANDARD.encode(html.as_bytes());
                if let Some(session) = session {
                    self.send_ignore(
                        "Fetch.fulfillRequest",
                        json!({
                            "requestId": request_id,
                            "responseCode": 200,
                            "responseHeaders": [
                                {"name": "Content-Type", "value": "text/html; charset=utf-8"},
                                {"name": "Content-Security-Policy", "value": LIVE_CSP},
                                {"name": "Permissions-Policy", "value": LIVE_PERMISSIONS},
                            ],
                            "body": body,
                        }),
                        Some(&session),
                    );
                }
            }
            FetchDecision::Cdn => {
                if let Some(hit) = self.cache.get(url) {
                    if let Some(session) = session {
                        self.fulfill_cdn(&session, request_id, hit);
                    }
                } else {
                    self.pending_fetches.push_back((
                        tab_id,
                        request_id.to_string(),
                        url.to_string(),
                        resource_type.to_string(),
                    ));
                    self.start_pending_fetches();
                }
            }
            FetchDecision::Block => {
                let reason = if resource_type == "Document" {
                    "Aborted"
                } else {
                    "BlockedByClient"
                };
                if let Some(session) = session {
                    self.send_ignore(
                        "Fetch.failRequest",
                        json!({"requestId": request_id, "errorReason": reason}),
                        Some(&session),
                    );
                }
            }
        }
    }

    fn start_pending_fetches(&mut self) {
        while self.active_fetches < MAX_CONCURRENT_FETCHES {
            let Some((tab_id, request_id, url, resource_type)) = self.pending_fetches.pop_front()
            else {
                break;
            };
            if !self.tabs.contains_key(&tab_id) {
                continue;
            }
            let fetcher = Arc::clone(&self.fetcher);
            let tx = self.tx.clone();
            let stopping = Arc::clone(&self.stopping);
            let url_for_fetch = url.clone();
            let deadline = Instant::now() + FETCH_DEADLINE;
            let request_for_thread = request_id.clone();
            let spawned = std::thread::Builder::new()
                .name("canvas-live-cdn".into())
                .spawn(move || {
                    let result = fetcher(&url_for_fetch, deadline, &stopping);
                    let _ = tx.send(Event::Fetch(FetchDone {
                        tab_id,
                        request_id: request_for_thread,
                        url,
                        resource_type,
                        result,
                    }));
                });
            if spawned.is_ok() {
                self.active_fetches += 1;
            } else if let Some(session) = self
                .tabs
                .get(&tab_id)
                .and_then(Tab::session)
                .map(str::to_string)
            {
                self.send_ignore(
                    "Fetch.failRequest",
                    json!({"requestId": request_id, "errorReason": "BlockedByClient"}),
                    Some(&session),
                );
            }
        }
    }

    fn on_fetch_done(&mut self, done: FetchDone) {
        self.active_fetches = self.active_fetches.saturating_sub(1);
        let Some(session) = self
            .tabs
            .get(&done.tab_id)
            .and_then(Tab::session)
            .map(str::to_string)
        else {
            self.start_pending_fetches();
            return;
        };
        match done.result {
            Ok(response) => {
                self.cache.insert(done.url, response.clone());
                self.fulfill_cdn(&session, &done.request_id, response);
            }
            Err(e) => {
                tracing::debug!(error = %e, "canvas live CDN fetch failed");
                let reason = if done.resource_type == "Document" {
                    "Aborted"
                } else {
                    "BlockedByClient"
                };
                self.send_ignore(
                    "Fetch.failRequest",
                    json!({"requestId": done.request_id, "errorReason": reason}),
                    Some(&session),
                );
            }
        }
        self.start_pending_fetches();
    }

    fn fulfill_cdn(&mut self, session: &str, request_id: &str, response: CdnResponse) {
        let mut headers = Vec::new();
        if let Some(content_type) = response.content_type {
            headers.push(json!({"name": "Content-Type", "value": content_type}));
        }
        headers.push(json!({"name": "Access-Control-Allow-Origin", "value": "*"}));
        let body = base64::engine::general_purpose::STANDARD.encode(&response.body);
        self.send_ignore(
            "Fetch.fulfillRequest",
            json!({
                "requestId": request_id,
                "responseCode": 200,
                "responseHeaders": headers,
                "body": body,
            }),
            Some(session),
        );
    }

    fn hide_tab(&mut self, tab_id: u64, now: Instant) {
        let Some(tab) = self.tabs.get_mut(&tab_id) else {
            return;
        };
        if !tab.lifecycle.hide(now) {
            return;
        }
        self.release_all(tab_id);
        self.stop_screencast(tab_id);
    }

    fn release_all(&mut self, tab_id: u64) {
        let Some(tab) = self.tabs.get_mut(&tab_id) else {
            return;
        };
        let Some(session) = tab.session().map(str::to_string) else {
            return;
        };
        let buttons = tab.input.buttons;
        let x = tab.input.last_x;
        let y = tab.input.last_y;
        let held_buttons = std::mem::take(&mut tab.input.held_buttons);
        let held_keys = std::mem::take(&mut tab.input.held_keys);
        tab.input.buttons = 0;
        for (button, bx, by, click_count) in held_buttons {
            let mask = buttons & !button.mask();
            self.send_ignore(
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mouseReleased",
                    "x": bx,
                    "y": by,
                    "button": button.cdp_name(),
                    "buttons": mask,
                    "clickCount": click_count,
                }),
                Some(&session),
            );
        }
        for (spec, modifiers) in held_keys {
            self.send_ignore(
                "Input.dispatchKeyEvent",
                json!({
                    "type": "keyUp",
                    "key": spec.key,
                    "code": spec.code,
                    "windowsVirtualKeyCode": spec.windows_vk,
                    "nativeVirtualKeyCode": spec.windows_vk,
                    "modifiers": modifiers,
                }),
                Some(&session),
            );
        }
        let _ = (x, y);
    }

    fn send_inputs(&mut self, tab_id: u64, inputs: Vec<LiveInput>, now: Instant) {
        let mut sends: Vec<(&'static str, Value, String)> = Vec::new();
        {
            let Some(tab) = self.tabs.get_mut(&tab_id) else {
                return;
            };
            let Some(session) = tab.session().map(str::to_string) else {
                return;
            };
            tab.lifecycle.last_input = now;
            tab.lifecycle.last_heartbeat = now;
            for mut input in inputs {
                match &input {
                    LiveInput::MouseMove { x, y } => {
                        tab.input.last_x = *x;
                        tab.input.last_y = *y;
                    }
                    LiveInput::MouseButton {
                        x,
                        y,
                        button,
                        pressed,
                        ..
                    } => {
                        tab.input.last_x = *x;
                        tab.input.last_y = *y;
                        let count = if *pressed {
                            let repeat = tab.input.last_click.as_ref().is_some_and(|last| {
                                last.button == *button
                                    && now.saturating_duration_since(last.at)
                                        <= Duration::from_millis(400)
                                    && (last.x - *x).abs() <= 4.0
                                    && (last.y - *y).abs() <= 4.0
                            });
                            let count = if repeat {
                                tab.input
                                    .last_click
                                    .as_ref()
                                    .map_or(1, |last| last.count + 1)
                            } else {
                                1
                            };
                            tab.input.last_click = Some(ClickTrack {
                                button: *button,
                                at: now,
                                x: *x,
                                y: *y,
                                count,
                            });
                            tab.input.press_click_count = Some((*button, count));
                            tab.input.buttons |= button.mask();
                            if !tab
                                .input
                                .held_buttons
                                .iter()
                                .any(|(held, ..)| held == button)
                            {
                                tab.input.held_buttons.push((*button, *x, *y, count));
                            }
                            count
                        } else {
                            let count = match tab.input.press_click_count.take() {
                                Some((pressed_button, count)) if pressed_button == *button => count,
                                _ => 1,
                            };
                            tab.input.buttons &= !button.mask();
                            tab.input.held_buttons.retain(|(held, ..)| held != button);
                            count
                        };
                        if let LiveInput::MouseButton { click_count, .. } = &mut input {
                            *click_count = count;
                        }
                    }
                    LiveInput::Key {
                        spec,
                        pressed,
                        modifiers,
                    } => {
                        if *pressed {
                            if !tab
                                .input
                                .held_keys
                                .iter()
                                .any(|(held, _)| held.key == spec.key)
                            {
                                tab.input.held_keys.push((spec.clone(), *modifiers));
                            }
                        } else {
                            tab.input.held_keys.retain(|(held, _)| held.key != spec.key);
                        }
                    }
                    LiveInput::Text(_) | LiveInput::Wheel { .. } => {}
                }
                let buttons = tab.input.buttons;
                if let Some((method, params)) = cdp_input(&input, buttons) {
                    sends.push((method, params, session.clone()));
                }
            }
        }
        for (method, params, session) in sends {
            self.send_ignore(method, params, Some(&session));
        }
    }

    fn tick(&mut self, now: Instant) {
        if self.stopping.load(Ordering::Relaxed) {
            return;
        }
        if let Some(started) = self.handshake_started {
            if now.saturating_duration_since(started) >= HANDSHAKE_TIMEOUT {
                self.browser_failure("handshake timed out");
                return;
            }
        }
        if let Some(sent) = self.health_pending {
            if now.saturating_duration_since(sent) >= HEALTH_TIMEOUT {
                self.browser_failure("browser health timed out");
                return;
            }
        }
        let tab_ids: Vec<u64> = self.tabs.keys().copied().collect();
        for tab_id in tab_ids {
            let Some(tab) = self.tabs.get_mut(&tab_id) else {
                continue;
            };
            if let Some(sent) = tab.ping_sent {
                if now.saturating_duration_since(sent) >= self.timings.ping_timeout {
                    self.fail_tab(tab_id, Some(not_responding_reason()), now);
                    continue;
                }
            } else if tab.running && now >= tab.ping_due {
                let session = tab.session().map(str::to_string);
                if let Some(session) = session {
                    tab.ping_sent = Some(now);
                    if let Err(e) = self.send_tracked(
                        "Runtime.evaluate",
                        json!({"expression": "1"}),
                        Some(&session),
                        PendingKind::Ping { tab_id },
                    ) {
                        tracing::debug!(error = %e, "canvas live ping send failed");
                        self.fail_tab_browser(tab_id, e);
                        continue;
                    }
                }
            }
            let retry = self.tabs.get(&tab_id).is_some_and(|tab| {
                tab.running
                    && tab.lifecycle.visible
                    && !tab.screencast_active
                    && tab.screencast_retry_at.is_some_and(|at| now >= at)
            });
            if retry {
                self.start_screencast(tab_id, now);
            }
            let undrawn = self.tabs.get(&tab_id).is_some_and(|tab| {
                tab.lifecycle
                    .undrawn_expired(now, self.timings.heartbeat_timeout)
            });
            if undrawn {
                self.hide_tab(tab_id, now);
                continue;
            }
            let Some(tab) = self.tabs.get(&tab_id) else {
                continue;
            };
            if !tab.lifecycle.visible
                && tab
                    .lifecycle
                    .offscreen_expired(now, self.timings.offscreen_close)
            {
                self.close_tab(tab_id, None, now, true, true);
                continue;
            }
            if tab.lifecycle.idle_expired(now, self.timings.idle_timeout) {
                self.close_tab(tab_id, None, now, true, true);
            }
        }
        if self.cdp.is_some()
            && self.browser_ready
            && self.health_pending.is_none()
            && now >= self.next_health
        {
            match self.send_tracked(
                "Browser.getVersion",
                json!({}),
                None,
                PendingKind::BrowserHealth,
            ) {
                Ok(_) => self.health_pending = Some(now),
                Err(e) => {
                    tracing::debug!(error = %e, "canvas live health send failed");
                    self.browser_failure(&e);
                    return;
                }
            }
        }
        if !self.tabs.is_empty() && now >= self.next_memory_poll {
            let pid = self.active_pid.load(Ordering::Relaxed);
            let reading = memory::read((pid > 0).then_some(pid));
            self.push(LiveUpdate::Memory(reading));
            self.next_memory_poll = now + self.timings.memory_poll;
        }
    }

    fn next_timeout(&self, now: Instant) -> Duration {
        if self.tabs.is_empty() && self.cdp.is_none() {
            return Duration::from_secs(60);
        }
        let mut deadline: Option<Instant> = None;
        let mut consider = |candidate: Instant| {
            deadline = Some(match deadline {
                Some(current) => current.min(candidate),
                None => candidate,
            });
        };
        if let Some(started) = self.handshake_started {
            consider(started + HANDSHAKE_TIMEOUT);
        }
        if let Some(sent) = self.health_pending {
            consider(sent + HEALTH_TIMEOUT);
        }
        for tab in self.tabs.values() {
            if let Some(sent) = tab.ping_sent {
                consider(sent + self.timings.ping_timeout);
            } else if tab.running {
                consider(tab.ping_due);
            }
            if let Some(since) = tab.lifecycle.offscreen_since {
                consider(since + self.timings.offscreen_close);
            }
            if let Some(since) = tab.lifecycle.undrawn_since {
                consider(since + self.timings.heartbeat_timeout);
            }
            if let Some(at) = tab.screencast_retry_at {
                consider(at);
            }
            consider(tab.lifecycle.last_input + self.timings.idle_timeout);
        }
        if !self.tabs.is_empty() {
            consider(self.next_memory_poll);
        }
        if self.cdp.is_some() && self.browser_ready && self.health_pending.is_none() {
            consider(self.next_health);
        }
        match deadline {
            Some(deadline) => deadline
                .saturating_duration_since(now)
                .max(Duration::from_millis(1)),
            None => Duration::from_secs(1),
        }
    }

    fn fail_tab_browser(&mut self, tab_id: u64, reason: String) {
        tracing::debug!(error = %reason, "canvas live browser failure");
        self.browser_failure(&reason);
        let _ = tab_id;
    }

    fn fail_tab(&mut self, tab_id: u64, error: Option<String>, now: Instant) {
        self.close_tab(tab_id, error, now, true, true);
    }

    fn close_tab(
        &mut self,
        tab_id: u64,
        error: Option<String>,
        now: Instant,
        shutdown_if_empty: bool,
        recompute: bool,
    ) {
        let Some(tab) = self.tabs.remove(&tab_id) else {
            return;
        };
        self.cancel_element_queries_for_tab(tab_id);
        self.owner_tab.remove(&tab.card.owner);
        if !tab.session_id.is_empty() {
            self.session_tab.remove(&tab.session_id);
        }
        if !tab.target_id.is_empty() {
            self.target_tab.remove(&tab.target_id);
        }
        self.pending.retain(|_, req| match req.kind {
            PendingKind::CreateContext {
                tab_id: pending_tab,
            }
            | PendingKind::CreateTarget {
                tab_id: pending_tab,
            } if pending_tab == tab_id => true,
            _ => !pending_mentions_tab(req, tab_id),
        });
        let wake = tab.wake.clone();
        if tab.screencast_active {
            if let Some(session) = tab.session() {
                self.send_ignore("Page.stopScreencast", json!({}), Some(session));
            }
        }
        if !tab.target_id.is_empty() {
            self.send_ignore(
                "Target.closeTarget",
                json!({"targetId": tab.target_id}),
                None,
            );
        }
        if !tab.context_id.is_empty() {
            self.send_ignore(
                "Target.disposeBrowserContext",
                json!({"browserContextId": tab.context_id}),
                None,
            );
        }
        if recompute {
            self.recompute_every_nth();
        }
        if self.tabs.is_empty() {
            if shutdown_if_empty && self.cdp.is_some() {
                // Give the close/dispose messages a chance to go out before Browser.close.
                self.stop_browser();
            }
            if shutdown_if_empty {
                self.push(LiveUpdate::Memory(None));
            }
        }
        self.push(LiveUpdate::Closed {
            card: tab.card,
            request: tab.request,
            snapshot_key: tab.snapshot_key,
            image: tab.last_image,
            error,
        });
        wake.request_repaint();
        let _ = now;
    }

    fn browser_failure(&mut self, reason: &str) {
        tracing::debug!(reason, "canvas live browser stopped");
        let queued: Vec<OpenRequest> = self.queued_opens.drain(..).collect();
        self.stop_browser();
        let tabs: Vec<Tab> = self.tabs.drain().map(|(_, tab)| tab).collect();
        self.owner_tab.clear();
        self.session_tab.clear();
        self.target_tab.clear();
        self.pending.clear();
        self.pending_fetches.clear();
        let error = short_live_reason(reason);
        for tab in tabs {
            let wake = tab.wake.clone();
            self.push(LiveUpdate::Closed {
                card: tab.card,
                request: tab.request,
                snapshot_key: tab.snapshot_key,
                image: tab.last_image,
                error: Some(error.clone()),
            });
            wake.request_repaint();
        }
        for open in queued {
            self.push(LiveUpdate::Closed {
                card: open.card,
                request: open.request,
                snapshot_key: open.snapshot_key,
                image: None,
                error: Some(error.clone()),
            });
            open.wake.request_repaint();
        }
        self.push(LiveUpdate::Memory(None));
        self.recompute_every_nth();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn pending_mentions_tab(req: &PendingReq, tab_id: u64) -> bool {
    match req.kind {
        PendingKind::Ignore => false,
        PendingKind::Handshake | PendingKind::BrowserHealth => false,
        #[cfg(test)]
        PendingKind::QueryTargets | PendingKind::QueryContexts => false,
        PendingKind::CreateContext { tab_id: id }
        | PendingKind::CreateTarget { tab_id: id }
        | PendingKind::Attach { tab_id: id }
        | PendingKind::EnableFetch { tab_id: id }
        | PendingKind::Navigate { tab_id: id }
        | PendingKind::Ping { tab_id: id }
        | PendingKind::StartScreencast { tab_id: id }
        | PendingKind::ElementFrame { tab_id: id, .. }
        | PendingKind::ElementWorld { tab_id: id, .. }
        | PendingKind::ElementName { tab_id: id, .. } => id == tab_id,
    }
}

fn crashed_reason() -> String {
    crate::i18n::t().chat.rich_canvas_crashed.to_string()
}

fn not_responding_reason() -> String {
    crate::i18n::t().chat.rich_canvas_not_responding.to_string()
}

fn short_live_reason(reason: &str) -> String {
    if reason.contains("crashed") {
        crashed_reason()
    } else if reason.contains("timeout") || reason.contains("timed out") {
        crate::i18n::t().chat.rich_canvas_timeout.to_string()
    } else if reason.contains("pipe closed")
        || reason.contains("CDP read")
        || reason.contains("CDP pipe")
    {
        crashed_reason()
    } else {
        snapshot::short_failure_reason(reason.to_string())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::chat::canvas::Canvases;
    use crate::chat::media::MediaState;
    use xade_core::SessionId;

    fn live_test_lock() -> std::sync::MutexGuard<'static, ()> {
        super::super::live_test_lock()
    }

    fn has_chromium() -> bool {
        std::path::Path::new("/usr/lib/chromium/chromium").is_file()
    }

    fn key(hash: u64) -> SnapshotKey {
        SnapshotKey {
            source_hash: hash,
            theme_hash: 1,
            scale_q: 100,
        }
    }

    fn owner(_id: u8) -> ShaderOwner {
        ShaderOwner::Session(SessionId::new())
    }

    fn fast_timings() -> LiveTimings {
        LiveTimings {
            offscreen_close: Duration::from_millis(350),
            idle_timeout: Duration::from_secs(30),
            ping_every: Duration::from_millis(120),
            ping_timeout: Duration::from_millis(120),
            memory_poll: Duration::from_millis(200),
            heartbeat_timeout: Duration::from_secs(5),
            browser_health: Duration::from_millis(300),
        }
    }

    fn pixel(image: &ColorImage, x: usize, y: usize) -> [u8; 4] {
        let width = image.resolution()[0];
        image.pixels()[y * width + x].to_srgba_unmultiplied()
    }

    fn pump(canvases: &Canvases, ctx: &egui::Context, card: LiveCardKey) {
        canvases.drain_live(ctx);
        canvases.live.card_drawn(ctx, card);
    }

    fn wait_frame(
        canvases: &Canvases,
        ctx: &egui::Context,
        card: LiveCardKey,
        timeout: Duration,
        mut predicate: impl FnMut(&ColorImage) -> bool,
    ) -> Option<Arc<ColorImage>> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            pump(canvases, ctx, card);
            if let Some(image) = canvases.live.last_good(card) {
                if predicate(image.as_ref()) {
                    return Some(image);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }

    fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if predicate() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        predicate()
    }

    #[test]
    fn live_wake_tab_receives_frames_and_click_changes_pixel() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let canvases = Canvases::default();
        let ctx = egui::Context::default();
        canvases
            .live
            .set_config_for_test(fast_timings(), Duration::ZERO);
        let owner = owner(1);
        let key = key(101);
        let card = LiveCardKey::new(owner, key.source_hash);
        let source = r#"<!doctype html><html><body style="margin:0;background:#ff0000">
<button id="b" style="position:fixed;inset:0;width:100%;height:100%;border:0;background:#ff0000" onclick="document.body.style.background='#00ff00';this.style.background='#00ff00'"></button>
</body></html>"#;
        assert!(canvases.live.interact(&ctx, owner, key, source));
        assert!(canvases.live.is_live(card));
        let image = wait_frame(&canvases, &ctx, card, Duration::from_secs(10), |img| {
            let [r, g, b, _] = pixel(img, 100, 100);
            r > 180 && g < 80 && b < 80
        })
        .expect("initial red frame");
        assert_eq!(image.resolution(), [800, 500]);

        canvases.live.send_input_for_test(
            card,
            vec![
                LiveInput::MouseMove { x: 400.0, y: 250.0 },
                LiveInput::MouseButton {
                    x: 400.0,
                    y: 250.0,
                    button: MouseButton::Left,
                    pressed: true,
                    click_count: 1,
                },
                LiveInput::MouseButton {
                    x: 400.0,
                    y: 250.0,
                    button: MouseButton::Left,
                    pressed: false,
                    click_count: 1,
                },
            ],
        );
        wait_frame(&canvases, &ctx, card, Duration::from_secs(5), |img| {
            let [r, g, b, _] = pixel(img, 100, 100);
            g > 180 && r < 80 && b < 80
        })
        .expect("green frame after click");

        let pid = canvases.live.active_pid();
        assert!(pid > 0);
        canvases.live.freeze(&ctx, owner, key.source_hash);
        assert!(wait_until(Duration::from_secs(5), || {
            canvases.drain_live(&ctx);
            !canvases.live.is_live(card)
        }));
        assert!(
            wait_until(Duration::from_secs(2), || {
                canvases.live.active_pid() == 0 && !xade_core::proc::pid_alive(pid)
            }),
            "last tab closes Chromium"
        );
        let state = canvases.snapshot_state(&key);
        assert!(
            matches!(state, Some(MediaState::Ready { .. })),
            "frozen last frame is in the snapshot cache"
        );
        canvases.shutdown();
    }

    #[test]
    fn end_frame_hides_a_live_card_only_when_its_drawing_view_stops() {
        let ctx = egui::Context::default();
        let live = LiveHost::default();
        let owner = owner(1);
        let key = key(188);
        let card = LiveCardKey::new(owner, key.source_hash);
        let image = Arc::new(ColorImage::filled([4, 4], egui::Color32::RED));
        live.simulate_live_for_test(&ctx, owner, key, image);
        // The window draws it and calls card_drawn every frame, as when the chat is scrolled away.
        for _ in 0..4 {
            ctx.run_pass(egui::RawInput::default(), |_| {})
                .drop_without_applying_deltas();
            live.card_drawn(&ctx, card);
            live.end_frame(&ctx);
            assert!(live.inner.borrow().cards[&card].visible_sent);
        }
        // The preview window is collapsed or on another tab: nothing draws it -> hidden.
        for _ in 0..4 {
            ctx.run_pass(egui::RawInput::default(), |_| {})
                .drop_without_applying_deltas();
            live.end_frame(&ctx);
        }
        assert!(!live.inner.borrow().cards[&card].visible_sent);
    }

    #[test]
    fn live_tab_keeps_state_moving_between_card_and_preview_window() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let canvases = Canvases::default();
        let ctx = egui::Context::default();
        canvases
            .live
            .set_config_for_test(fast_timings(), Duration::ZERO);
        let owner = owner(1);
        let key = key(292);
        let card = LiveCardKey::new(owner, key.source_hash);
        let source = simple_click_source();
        assert!(canvases.live.interact(&ctx, owner, key, source));
        wait_frame(&canvases, &ctx, card, Duration::from_secs(10), is_red).expect("initial red");
        let pid = canvases.live.active_pid();
        // The preview window opens and takes over drawing/input for the same card key.
        canvases.live.set_preview_open(card, true);
        assert!(canvases.live.preview_open(card));
        click(&canvases, card, 400.0, 250.0);
        wait_frame(&canvases, &ctx, card, Duration::from_secs(5), is_green)
            .expect("green after window click");
        assert_eq!(canvases.live.active_pid(), pid, "same live tab");
        // Closing the window hands the same live page back to the card without a reload.
        canvases.live.set_preview_open(card, false);
        assert!(!canvases.live.preview_open(card));
        click(&canvases, card, 400.0, 250.0);
        wait_frame(&canvases, &ctx, card, Duration::from_secs(5), is_blue)
            .expect("blue after second click: page state kept");
        assert_eq!(canvases.live.active_pid(), pid);
        canvases.live.freeze(&ctx, owner, key.source_hash);
        assert!(wait_until(Duration::from_secs(5), || {
            canvases.drain_live(&ctx);
            !canvases.live.is_live(card)
        }));
        canvases.shutdown();
    }

    #[test]
    fn closing_owner_and_preview_reaps_the_browser_and_profile() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let base = xade_runtime::private_temp_dir("xade-canvas-cdp").unwrap();
        let prefix = format!("{}-", std::process::id());
        let profiles = || -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(&base)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with(&prefix))
                .collect();
            names.sort();
            names
        };
        let before = profiles();
        let canvases = Canvases::default();
        let ctx = egui::Context::default();
        canvases
            .live
            .set_config_for_test(fast_timings(), Duration::ZERO);
        let owner = owner(1);
        let key = key(293);
        let card = LiveCardKey::new(owner, key.source_hash);
        assert!(canvases
            .live
            .interact(&ctx, owner, key, simple_click_source()));
        wait_frame(&canvases, &ctx, card, Duration::from_secs(10), is_red).expect("initial red");
        let pid = canvases.live.active_pid();
        assert!(pid > 0);
        let created: Vec<String> = profiles()
            .into_iter()
            .filter(|name| !before.contains(name))
            .collect();
        assert!(!created.is_empty(), "this test's live profile was created");
        canvases.live.set_preview_open(card, true);
        assert!(canvases.live.preview_open(card));
        canvases.live.stop_owner(owner);
        assert!(!canvases.live.preview_open(card));
        assert!(wait_until(Duration::from_secs(5), || {
            canvases.drain_live(&ctx);
            !canvases.live.is_live(card)
        }));
        assert!(wait_until(Duration::from_secs(3), || {
            canvases.live.active_pid() == 0 && !xade_core::proc::pid_alive(pid)
        }));
        assert!(
            wait_until(Duration::from_secs(3), || {
                let left = profiles();
                created.iter().all(|name| !left.contains(name))
            }),
            "the browser process and its profile are gone: {created:?} / {:?}",
            profiles()
        );
        canvases.shutdown();
    }

    #[test]
    fn every_nth_frame_changes_only_when_crossing_two_and_three() {
        assert_eq!(every_nth_frame(1), 1);
        assert_eq!(every_nth_frame(2), 1);
        assert_eq!(every_nth_frame(3), 2);
        assert_eq!(every_nth_frame(8), 2);
        let mut rate = ScreencastRate::new();
        assert_eq!(rate.update(1), None);
        assert_eq!(rate.update(2), None);
        assert_eq!(rate.update(3), Some(2));
        assert_eq!(rate.update(4), None);
        assert_eq!(rate.update(5), None);
        assert_eq!(rate.update(2), Some(1));
        assert_eq!(rate.update(1), None);
    }

    #[test]
    fn offscreen_resume_window_and_idle_close_use_injected_durations() {
        let start = Instant::now();
        let mut life = Lifecycle::new(start);
        assert!(life.hide(start + Duration::from_secs(1)));
        assert!(
            !life.hide(start + Duration::from_secs(2)),
            "hide is idempotent"
        );
        assert!(!life.offscreen_expired(start + Duration::from_secs(30), Duration::from_secs(30)));
        assert!(!life.offscreen_expired(start + Duration::from_secs(30), Duration::from_secs(30)));
        assert!(life.offscreen_expired(start + Duration::from_secs(31), Duration::from_secs(30)));
        assert!(life.show(start + Duration::from_secs(29)));
        assert!(life.offscreen_since.is_none());
        assert!(!life.offscreen_expired(start + Duration::from_secs(100), Duration::from_secs(30)));
        assert!(!life.idle_expired(start + Duration::from_secs(299), Duration::from_secs(300)));
        assert!(life.idle_expired(start + Duration::from_secs(300), Duration::from_secs(300)));
    }

    fn click(canvases: &Canvases, card: LiveCardKey, x: f64, y: f64) {
        canvases.live.send_input_for_test(
            card,
            vec![
                LiveInput::MouseMove { x, y },
                LiveInput::MouseButton {
                    x,
                    y,
                    button: MouseButton::Left,
                    pressed: true,
                    click_count: 1,
                },
                LiveInput::MouseButton {
                    x,
                    y,
                    button: MouseButton::Left,
                    pressed: false,
                    click_count: 1,
                },
            ],
        );
    }

    fn wait_new_frame(
        canvases: &Canvases,
        ctx: &egui::Context,
        card: LiveCardKey,
        previous: Option<usize>,
        timeout: Duration,
    ) -> Option<Arc<ColorImage>> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            pump(canvases, ctx, card);
            if let Some(image) = canvases.live.last_good(card) {
                let ptr = Arc::as_ptr(&image) as usize;
                if previous != Some(ptr) {
                    return Some(image);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }

    fn is_red(img: &ColorImage) -> bool {
        let [r, g, b, _] = pixel(img, 100, 100);
        r > 180 && g < 80 && b < 80
    }

    fn is_green(img: &ColorImage) -> bool {
        let [r, g, b, _] = pixel(img, 100, 100);
        g > 180 && r < 80 && b < 80
    }

    fn is_blue(img: &ColorImage) -> bool {
        let [r, g, b, _] = pixel(img, 100, 100);
        b > 180 && r < 80 && g < 80
    }

    fn simple_click_source() -> &'static str {
        r#"<!doctype html><html><body style="margin:0;background:#ff0000">
<button id="b" style="position:fixed;inset:0;width:100%;height:100%;border:0;background:transparent;appearance:none" onclick="window.__n=(window.__n||0)+1;const c=window.__n===1?'#00ff00':'#0000ff';document.body.style.background=c;this.style.background=c"></button>
</body></html>"#
    }

    fn animated_source(a: &'static str, b: &'static str) -> String {
        format!(
            r#"<!doctype html><html><body style="margin:0;background:{a}">
</body><script>let n=0;setInterval(()=>{{n++;document.body.style.background=(n%2)?'{b}':'{a}';}},30);</script></html>"#
        )
    }

    #[test]
    fn live_switching_card_in_one_owner_keeps_the_same_chromium() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let canvases = Canvases::default();
        let ctx = egui::Context::default();
        canvases
            .live
            .set_config_for_test(fast_timings(), Duration::ZERO);
        let owner = owner(1);
        let key_a = key(201);
        let card_a = LiveCardKey::new(owner, key_a.source_hash);
        let key_b = key(202);
        let card_b = LiveCardKey::new(owner, key_b.source_hash);
        let red = "<!doctype html><html><body style=\"margin:0;background:#ff0000\"></body></html>";
        let blue =
            "<!doctype html><html><body style=\"margin:0;background:#0000ff\"></body></html>";

        assert!(canvases.live.interact(&ctx, owner, key_a, red));
        wait_frame(&canvases, &ctx, card_a, Duration::from_secs(10), is_red).expect("first card");
        let pid = canvases.live.active_pid();
        assert!(pid > 0);

        assert!(canvases.live.interact(&ctx, owner, key_b, blue));
        wait_frame(&canvases, &ctx, card_b, Duration::from_secs(10), is_blue).expect("second card");
        assert_eq!(
            canvases.live.active_pid(),
            pid,
            "switching the owner's card reuses the browser"
        );
        assert!(
            wait_until(Duration::from_secs(2), || {
                canvases.drain_live(&ctx);
                !canvases.live.is_live(card_a)
            }),
            "old card froze"
        );
        assert!(matches!(
            canvases.snapshot_state(&key_a),
            Some(MediaState::Ready { .. })
        ));

        canvases.live.freeze(&ctx, owner, key_b.source_hash);
        assert!(wait_until(Duration::from_secs(5), || {
            canvases.drain_live(&ctx);
            !canvases.live.is_live(card_b)
        }));
        assert!(wait_until(Duration::from_secs(2), || {
            canvases.live.active_pid() == 0 && !xade_core::proc::pid_alive(pid)
        }));
        canvases.shutdown();
    }

    #[test]
    fn live_form_prevent_default_and_blocked_link_keep_page_state() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let canvases = Canvases::default();
        let ctx = egui::Context::default();
        canvases
            .live
            .set_config_for_test(fast_timings(), Duration::ZERO);

        let owner1 = owner(1);
        let key1 = key(211);
        let card1 = LiveCardKey::new(owner1, key1.source_hash);
        let form = r#"<!doctype html><html><body style="margin:0;background:#ff0000">
<form style="margin:0" onsubmit="event.preventDefault();document.body.style.background='#00ff00'">
<button type="submit" style="position:fixed;inset:0;width:100%;height:100%;border:0;background:transparent;appearance:none"></button>
</form></body></html>"#;
        assert!(canvases.live.interact(&ctx, owner1, key1, form));
        wait_frame(&canvases, &ctx, card1, Duration::from_secs(10), is_red).expect("form page");
        click(&canvases, card1, 400.0, 250.0);
        wait_frame(&canvases, &ctx, card1, Duration::from_secs(5), is_green)
            .expect("preventDefault form submit turned the page green");
        canvases.live.freeze(&ctx, owner1, key1.source_hash);
        assert!(wait_until(Duration::from_secs(5), || {
            canvases.drain_live(&ctx);
            !canvases.live.is_live(card1)
        }));

        let owner2 = owner(2);
        let key2 = key(212);
        let card2 = LiveCardKey::new(owner2, key2.source_hash);
        let link = r#"<!doctype html><html><body style="margin:0;background:#ff0000">
<a href="https://example.invalid/" style="position:fixed;left:0;top:0;width:100%;height:50%;display:block;background:transparent" onclick="window.__n=(window.__n||0)+1;document.body.style.background=window.__n===1?'#00ff00':'#0000ff'">link</a>
</body></html>"#;
        assert!(canvases.live.interact(&ctx, owner2, key2, link));
        wait_frame(&canvases, &ctx, card2, Duration::from_secs(10), is_red).expect("link page");
        click(&canvases, card2, 400.0, 125.0);
        wait_frame(&canvases, &ctx, card2, Duration::from_secs(5), is_green)
            .expect("first blocked link click kept the page");
        click(&canvases, card2, 400.0, 125.0);
        wait_frame(&canvases, &ctx, card2, Duration::from_secs(5), is_blue)
            .expect("second blocked link click kept JS state");
        canvases.live.freeze(&ctx, owner2, key2.source_hash);
        assert!(wait_until(Duration::from_secs(5), || {
            canvases.drain_live(&ctx);
            !canvases.live.is_live(card2)
        }));
        canvases.shutdown();
    }

    #[test]
    fn live_offscreen_under_30s_resumes_state_and_over_30s_closes() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let canvases = Canvases::default();
        let ctx = egui::Context::default();
        canvases
            .live
            .set_config_for_test(fast_timings(), Duration::ZERO);
        let owner = owner(1);
        let key = key(221);
        let card = LiveCardKey::new(owner, key.source_hash);
        assert!(canvases
            .live
            .interact(&ctx, owner, key, simple_click_source()));
        wait_frame(&canvases, &ctx, card, Duration::from_secs(10), is_red).expect("red page");
        click(&canvases, card, 400.0, 250.0);
        wait_frame(&canvases, &ctx, card, Duration::from_secs(5), is_green).expect("green");
        let pid = canvases.live.active_pid();

        canvases.live.hide_for_test(card);
        std::thread::sleep(Duration::from_millis(120));
        canvases.live.show_for_test(&ctx, card);
        // A fresh frame after resuming must still show the clicked state.
        wait_frame(&canvases, &ctx, card, Duration::from_secs(5), is_green)
            .expect("resumed frame kept the green state");
        click(&canvases, card, 400.0, 250.0);
        wait_frame(&canvases, &ctx, card, Duration::from_secs(5), is_blue)
            .expect("click after resume advanced JS state");

        canvases.live.hide_for_test(card);
        assert!(
            wait_until(Duration::from_secs(4), || {
                canvases.drain_live(&ctx);
                !canvases.live.is_live(card)
            }),
            "offscreen tab closes after the injected timeout"
        );
        assert!(canvases.live.ended_error(card).is_none());
        assert!(matches!(
            canvases.snapshot_state(&key),
            Some(MediaState::Ready { .. })
        ));
        assert!(wait_until(Duration::from_secs(2), || {
            canvases.live.active_pid() == 0 && !xade_core::proc::pid_alive(pid)
        }));
        canvases.shutdown();
    }

    #[test]
    fn hidden_live_tab_closes_without_further_ui_frames() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let canvases = Canvases::default();
        let ctx = egui::Context::default();
        let mut timings = fast_timings();
        timings.heartbeat_timeout = Duration::from_millis(250);
        timings.offscreen_close = Duration::from_millis(250);
        canvases.live.set_config_for_test(timings, Duration::ZERO);
        let owner = owner(1);
        let key = key(222);
        let card = LiveCardKey::new(owner, key.source_hash);
        let slow = r#"<!doctype html><html><body style="margin:0;background:#ff0000">
<script>let n=0;setInterval(()=>{n++;document.body.style.background=(n%2)?'#00ff00':'#0000ff';},1000);</script>
</body></html>"#;
        assert!(canvases.live.interact(&ctx, owner, key, slow));
        let pid = canvases.live.active_pid();
        // No further card_drawn/heartbeat: only drain decoded updates while the window is hidden.
        assert!(
            wait_until(Duration::from_secs(6), || {
                canvases.drain_live(&ctx);
                !canvases.live.is_live(card)
            }),
            "worker heartbeat timeout pauses, then offscreen timeout closes"
        );
        assert!(canvases.live.ended_error(card).is_none());
        assert!(matches!(
            canvases.snapshot_state(&key),
            Some(MediaState::Ready { .. })
        ));
        assert!(wait_until(Duration::from_secs(2), || {
            canvases.live.active_pid() == 0 && (pid == 0 || !xade_core::proc::pid_alive(pid))
        }));
        canvases.shutdown();
    }

    #[test]
    fn two_live_sessions_do_not_stall_when_one_opens_or_closes() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let canvases = Canvases::default();
        let ctx = egui::Context::default();
        canvases
            .live
            .set_config_for_test(fast_timings(), Duration::ZERO);
        let owner_a = owner(1);
        let key_a = key(231);
        let card_a = LiveCardKey::new(owner_a, key_a.source_hash);
        let owner_b = owner(2);
        let key_b = key(232);
        let card_b = LiveCardKey::new(owner_b, key_b.source_hash);
        let source_a = animated_source("#ff0000", "#0000ff");
        let source_b = animated_source("#00ff00", "#ffff00");
        assert!(canvases.live.interact(&ctx, owner_a, key_a, &source_a));
        let a0 = wait_frame(&canvases, &ctx, card_a, Duration::from_secs(10), |_| true)
            .expect("A frame");
        let ptr_a = Some(Arc::as_ptr(&a0) as usize);
        let pid = canvases.live.active_pid();
        assert!(pid > 0);

        assert!(canvases.live.interact(&ctx, owner_b, key_b, &source_b));
        wait_frame(&canvases, &ctx, card_b, Duration::from_secs(10), |_| true).expect("B frame");
        wait_new_frame(&canvases, &ctx, card_a, ptr_a, Duration::from_secs(3))
            .expect("A kept streaming after B opened");
        assert_eq!(canvases.live.active_pid(), pid);

        canvases.live.freeze(&ctx, owner_b, key_b.source_hash);
        assert!(wait_until(Duration::from_secs(5), || {
            canvases.drain_live(&ctx);
            !canvases.live.is_live(card_b)
        }));
        assert!(canvases.live.is_live(card_a));
        assert_eq!(canvases.live.active_pid(), pid);
        let ptr_a = canvases
            .live
            .last_good(card_a)
            .map(|img| Arc::as_ptr(&img) as usize);
        wait_new_frame(&canvases, &ctx, card_a, ptr_a, Duration::from_secs(3))
            .expect("A kept streaming after B closed");

        canvases.live.freeze(&ctx, owner_a, key_a.source_hash);
        assert!(wait_until(Duration::from_secs(5), || {
            canvases.drain_live(&ctx);
            !canvases.live.is_live(card_a)
        }));
        assert!(wait_until(Duration::from_secs(2), || {
            canvases.live.active_pid() == 0 && !xade_core::proc::pid_alive(pid)
        }));
        canvases.shutdown();
    }

    #[test]
    fn hung_tab_freezes_only_itself_while_other_session_keeps_streaming() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let canvases = Canvases::default();
        let ctx = egui::Context::default();
        canvases
            .live
            .set_config_for_test(fast_timings(), Duration::ZERO);
        let owner_a = owner(1);
        let key_a = key(241);
        let card_a = LiveCardKey::new(owner_a, key_a.source_hash);
        let owner_b = owner(2);
        let key_b = key(242);
        let card_b = LiveCardKey::new(owner_b, key_b.source_hash);
        let hung = r#"<!doctype html><html><body style="margin:0;background:#ff0000">
<button style="position:fixed;inset:0;width:100%;height:100%;border:0;background:transparent;appearance:none" onclick="while(true){}"></button>
</body></html>"#;
        assert!(canvases.live.interact(&ctx, owner_a, key_a, hung));
        wait_frame(&canvases, &ctx, card_a, Duration::from_secs(10), is_red)
            .expect("A initial frame");
        assert!(canvases.live.interact(
            &ctx,
            owner_b,
            key_b,
            &animated_source("#00ff00", "#ffff00")
        ));
        wait_frame(&canvases, &ctx, card_b, Duration::from_secs(10), |_| true)
            .expect("B initial frame");
        click(&canvases, card_a, 400.0, 250.0);
        assert!(
            wait_until(Duration::from_secs(5), || {
                canvases.drain_live(&ctx);
                !canvases.live.is_live(card_a)
            }),
            "hung tab is closed by its ping watchdog"
        );
        assert!(
            canvases.live.ended_error(card_a).is_some(),
            "hung tab shows the error banner"
        );
        assert!(matches!(
            canvases.snapshot_state(&key_a),
            Some(MediaState::Ready { .. })
        ));
        assert!(canvases.live.is_live(card_b));
        let ptr_b = canvases
            .live
            .last_good(card_b)
            .map(|img| Arc::as_ptr(&img) as usize);
        wait_new_frame(&canvases, &ctx, card_b, ptr_b, Duration::from_secs(3))
            .expect("B kept streaming after A hung");

        canvases.live.freeze(&ctx, owner_b, key_b.source_hash);
        assert!(wait_until(Duration::from_secs(5), || {
            canvases.drain_live(&ctx);
            !canvases.live.is_live(card_b)
        }));
        let pid = canvases.live.active_pid();
        assert_eq!(pid, 0);
        canvases.shutdown();
    }

    fn gpu_child_pid(root: u32) -> Option<u32> {
        use std::collections::HashMap;
        let mut parents: HashMap<u32, Vec<u32>> = HashMap::new();
        for entry in std::fs::read_dir("/proc").ok()?.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            let Some(close) = stat.rfind(')') else {
                continue;
            };
            let mut fields = stat[close + 1..].split_whitespace();
            let _state = fields.next();
            let Some(ppid) = fields.next().and_then(|v| v.parse::<u32>().ok()) else {
                continue;
            };
            parents.entry(ppid).or_default().push(pid);
        }
        let mut queue = VecDeque::from([root]);
        while let Some(pid) = queue.pop_front() {
            let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            let args: Vec<String> = cmdline
                .split(|b| *b == 0)
                .filter_map(|part| std::str::from_utf8(part).ok())
                .map(str::to_string)
                .collect();
            if args.iter().any(|arg| arg.contains("gpu-process")) {
                return Some(pid);
            }
            if let Some(kids) = parents.get(&pid) {
                queue.extend(kids.iter().copied());
            }
        }
        None
    }

    #[test]
    fn gpu_process_kill_keeps_2d_streaming_and_restart_restores_webgl() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let canvases = Canvases::default();
        let ctx = egui::Context::default();
        canvases
            .live
            .set_config_for_test(fast_timings(), Duration::ZERO);
        let owner_a = owner(1);
        let key_a = key(251);
        let card_a = LiveCardKey::new(owner_a, key_a.source_hash);
        let owner_b = owner(2);
        let key_b = key(252);
        let card_b = LiveCardKey::new(owner_b, key_b.source_hash);
        assert!(canvases.live.interact(
            &ctx,
            owner_a,
            key_a,
            &animated_source("#ff0000", "#0000ff")
        ));
        wait_frame(&canvases, &ctx, card_a, Duration::from_secs(10), |_| true).expect("2D frame");
        let webgl = r#"<!doctype html><html><body style="margin:0;background:#000000">
<canvas id="c" width="800" height="500" style="width:800px;height:500px;display:block"></canvas>
<script>const c=document.getElementById('c');const gl=c.getContext('webgl');
function draw(){if(gl){gl.clearColor(0,1,0,1);gl.clear(gl.COLOR_BUFFER_BIT);}requestAnimationFrame(draw);}draw();</script>
</body></html>"#;
        assert!(canvases.live.interact(&ctx, owner_b, key_b, webgl));
        wait_frame(&canvases, &ctx, card_b, Duration::from_secs(10), is_green)
            .expect("WebGL frame");
        let browser = canvases.live.active_pid();
        let gpu = gpu_child_pid(browser).expect("Chromium GPU process");
        let status = std::process::Command::new("kill")
            .args(["-9", &gpu.to_string()])
            .status()
            .expect("kill gpu process");
        assert!(status.success());

        let ptr_a = canvases
            .live
            .last_good(card_a)
            .map(|img| Arc::as_ptr(&img) as usize);
        wait_new_frame(&canvases, &ctx, card_a, ptr_a, Duration::from_secs(5))
            .expect("2D tab kept streaming after GPU process death");
        assert_eq!(
            canvases.live.active_pid(),
            browser,
            "browser was not reaped"
        );
        assert!(canvases.live.is_live(card_b));

        let ptr_b = canvases
            .live
            .last_good(card_b)
            .map(|img| Arc::as_ptr(&img) as usize);
        assert!(canvases.live.restart(&ctx, owner_b, key_b, webgl));
        let restored = wait_new_frame(&canvases, &ctx, card_b, ptr_b, Duration::from_secs(6))
            .expect("restarted WebGL tab streams again");
        assert!(is_green(&restored), "restarted WebGL frame is green");
        assert_eq!(
            canvases.live.active_pid(),
            browser,
            "restart reused the browser"
        );

        canvases.live.freeze(&ctx, owner_b, key_b.source_hash);
        canvases.live.freeze(&ctx, owner_a, key_a.source_hash);
        assert!(wait_until(Duration::from_secs(6), || {
            canvases.drain_live(&ctx);
            !canvases.live.is_live(card_a) && !canvases.live.is_live(card_b)
        }));
        assert!(wait_until(Duration::from_secs(2), || {
            canvases.live.active_pid() == 0 && !xade_core::proc::pid_alive(browser)
        }));
        canvases.shutdown();
    }

    #[test]
    fn stop_during_slow_launch_leaves_no_chromium_process() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let canvases = Canvases::default();
        let ctx = egui::Context::default();
        canvases
            .live
            .set_config_for_test(fast_timings(), Duration::from_secs(3));
        let owner = owner(1);
        let key = key(261);
        let card = LiveCardKey::new(owner, key.source_hash);
        assert!(canvases.live.interact(
            &ctx,
            owner,
            key,
            "<!doctype html><html><body>slow</body></html>"
        ));
        wait_until(Duration::from_secs(2), || canvases.live.active_pid() > 0);
        let pid = canvases.live.active_pid();
        assert!(pid > 0, "pid is published immediately after spawn");
        let start = Instant::now();
        canvases.live.stop();
        let elapsed = start.elapsed();
        assert!(elapsed < Duration::from_secs(2), "stop took {elapsed:?}");
        assert!(
            wait_until(Duration::from_secs(2), || !xade_core::proc::pid_alive(pid)),
            "Chromium {pid} left after stop"
        );
        assert!(wait_until(Duration::from_secs(2), || canvases
            .live
            .active_pid()
            == 0));
        assert!(!canvases.live.is_live(card));
        assert_eq!(canvases.live.live_count_from_ui(), 0);
        canvases.shutdown();
    }

    #[test]
    fn live_cdn_script_uses_the_shared_fetcher_and_runs() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let canvases = Canvases::default();
        let ctx = egui::Context::default();
        canvases
            .live
            .set_config_for_test(fast_timings(), Duration::ZERO);
        let fetcher: Fetcher = Arc::new(|url, _deadline, stopping| {
            assert!(url.starts_with("https://cdn.jsdelivr.net/"), "{url}");
            if stopping.load(Ordering::Relaxed) {
                return Err("stopped".into());
            }
            Ok(CdnResponse {
                body: b"document.body.style.background='#00ff00';".to_vec(),
                content_type: Some("application/javascript".into()),
            })
        });
        canvases.live.set_fetcher_for_test(fetcher);
        let owner = owner(1);
        let key = key(271);
        let card = LiveCardKey::new(owner, key.source_hash);
        let source = r#"<!doctype html><html><body style="margin:0;background:#ff0000">
<script src="https://cdn.jsdelivr.net/live.js"></script></body></html>"#;
        assert!(canvases.live.interact(&ctx, owner, key, source));
        wait_frame(&canvases, &ctx, card, Duration::from_secs(10), is_green)
            .expect("CDN script ran through the live fetcher");
        canvases.live.freeze(&ctx, owner, key.source_hash);
        assert!(wait_until(Duration::from_secs(5), || {
            canvases.drain_live(&ctx);
            !canvases.live.is_live(card)
        }));
        canvases.shutdown();
    }

    #[test]
    fn queued_frames_coalesce_to_one_per_card_and_keep_lifecycle_order() {
        let card = LiveCardKey::new(owner(1), 1);
        let image = |value: u8| {
            Arc::new(ColorImage::filled(
                [1, 1],
                egui::Color32::from_rgb(value, 0, 0),
            ))
        };
        let mut queue = VecDeque::new();
        for i in 0..100u8 {
            push_update(
                &mut queue,
                LiveUpdate::Frame {
                    card,
                    image: image(i),
                },
            );
        }
        assert_eq!(
            queue.len(),
            1,
            "100 frames without draining leave one Frame"
        );
        let LiveUpdate::Frame { image: latest, .. } = &queue[0] else {
            panic!("a Frame");
        };
        assert_eq!(latest.pixels()[0].r(), 99);

        let mut ordered = VecDeque::new();
        push_update(
            &mut ordered,
            LiveUpdate::Started {
                card,
                request: 1,
                tab_id: 1,
            },
        );
        push_update(
            &mut ordered,
            LiveUpdate::Frame {
                card,
                image: image(1),
            },
        );
        push_update(
            &mut ordered,
            LiveUpdate::Frame {
                card,
                image: image(2),
            },
        );
        push_update(
            &mut ordered,
            LiveUpdate::Closed {
                card,
                request: 1,
                snapshot_key: key(1),
                image: None,
                error: None,
            },
        );
        push_update(
            &mut ordered,
            LiveUpdate::Frame {
                card,
                image: image(3),
            },
        );
        assert!(matches!(ordered[0], LiveUpdate::Started { .. }));
        assert!(matches!(ordered[1], LiveUpdate::Frame { .. }));
        assert!(matches!(ordered[2], LiveUpdate::Closed { .. }));
        assert!(matches!(ordered[3], LiveUpdate::Frame { .. }));
        let LiveUpdate::Frame { image: kept, .. } = &ordered[1] else {
            panic!("frame after start");
        };
        assert_eq!(kept.pixels()[0].r(), 2);
    }

    fn element_reply(
        canvases: &Canvases,
        ctx: &egui::Context,
        card: LiveCardKey,
        pick: ElementPick,
    ) -> ElementReply {
        let rx = canvases
            .live
            .element_at(card, pick, ctx.clone())
            .expect("element query started");
        rx.recv_timeout(Duration::from_secs(5))
            .expect("element reply")
            .reply
    }

    fn pin_px(x: f32, y: f32) -> ElementPick {
        ElementPick {
            x: x / SNAPSHOT_W as f32,
            y: y / SNAPSHOT_H as f32,
            w: 0.0,
            h: 0.0,
            is_pin: true,
        }
    }

    #[test]
    fn point_pick_suppresses_live_pointer_focus() {
        let ctx = egui::Context::default();
        let live = LiveHost::default();
        let owner = owner(1);
        let key = key(302);
        let card = LiveCardKey::new(owner, key.source_hash);
        let image = Arc::new(ColorImage::filled([4, 4], egui::Color32::RED));
        live.simulate_live_for_test(&ctx, owner, key, image);
        let pos = egui::pos2(200.0, 125.0);
        let click = |picking| {
            let input = egui::RawInput {
                events: vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            };
            let out = ctx.run_ui(input, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(400.0, 250.0),
                    egui::Layout::centered_and_justified(egui::Direction::TopDown),
                    |ui| {
                        live.show_live_picture_in(
                            ui,
                            card,
                            "page",
                            egui::vec2(400.0, 250.0),
                            picking,
                        );
                    },
                );
            });
            out.drop_without_applying_deltas();
            live.is_focused(card)
        };
        assert!(!click(true), "a pick click must not focus the live tab");
        assert!(click(false), "ordinary live clicks still focus it");
    }

    #[test]
    fn live_elements_follow_what_a_scrolled_page_shows() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        use crate::chat::point::PageElement;

        let canvases = Canvases::default();
        let ctx = egui::Context::default();
        canvases
            .live
            .set_config_for_test(fast_timings(), Duration::ZERO);
        let owner = owner(1);
        let key = key(303);
        let card = LiveCardKey::new(owner, key.source_hash);
        let source = r#"<!doctype html><html><body style="margin:0;background:#0000ff">
<button style="position:absolute;left:0;top:0;width:300px;height:400px">Top</button>
<div style="position:absolute;left:0;top:600px;width:100%;height:2000px;background:#ff0000">
<button style="position:absolute;left:0;top:0;width:300px;height:200px">Shown</button></div>
<script>onload = () => scrollTo(0, 600);</script></body></html>"#;
        assert!(canvases.live.interact(&ctx, owner, key, source));
        wait_frame(&canvases, &ctx, card, Duration::from_secs(10), |img| {
            let [r, g, b, _] = pixel(img, 700, 450);
            r > 180 && g < 80 && b < 80
        })
        .expect("scrolled page frame");
        assert_eq!(
            element_reply(&canvases, &ctx, card, pin_px(100.0, 100.0)),
            ElementReply::Found(PageElement {
                role: "button".into(),
                name: "Shown".into()
            })
        );
    }

    #[test]
    fn live_elements_climb_for_point_and_area_and_skip_field_contents() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        use crate::chat::point::PageElement;

        let canvases = Canvases::default();
        let ctx = egui::Context::default();
        canvases
            .live
            .set_config_for_test(fast_timings(), Duration::ZERO);
        let owner = owner(1);
        let key = key(301);
        let card = LiveCardKey::new(owner, key.source_hash);
        let source = r##"<!doctype html><html><body style="margin:0;background:#ff0000">
<script>document.elementFromPoint = () => document.body;</script>
<a id="link" href="#x" style="position:absolute;left:20px;top:20px;width:160px;height:40px;display:block">
  <span style="display:block;width:100%;height:100%;background:#eef">Read more</span>
</a>
<form id="form" aria-label="Sign up" style="position:absolute;left:20px;top:100px;width:320px;height:240px;background:#f8f8f8">
  <button style="position:absolute;left:10px;top:10px;width:150px;height:40px"><span>Save changes</span></button>
  <input type="text" value="TOP_SECRET_VALUE" style="position:absolute;left:10px;top:60px;width:200px;height:30px">
  <input type="password" value="HUNTER2_SECRET" style="position:absolute;left:10px;top:100px;width:200px;height:30px">
  <textarea style="position:absolute;left:10px;top:140px;width:200px;height:30px">TEXTAREA_SECRET</textarea>
  <div contenteditable="true" style="position:absolute;left:10px;top:180px;width:200px;height:30px">EDITABLE_SECRET</div>
  <select style="position:absolute;left:10px;top:220px;width:100px;height:20px"><option>SELECT_SECRET</option></select>
</form></body></html>"##;
        assert!(canvases.live.interact(&ctx, owner, key, source));
        wait_frame(&canvases, &ctx, card, Duration::from_secs(10), |img| {
            let [r, g, b, _] = pixel(img, 700, 450);
            r > 180 && g < 80 && b < 80
        })
        .expect("red page frame");

        assert_eq!(
            element_reply(&canvases, &ctx, card, pin_px(100.0, 40.0)),
            ElementReply::Found(PageElement {
                role: "link".into(),
                name: "Read more".into()
            })
        );
        assert_eq!(
            element_reply(&canvases, &ctx, card, pin_px(50.0, 130.0)),
            ElementReply::Found(PageElement {
                role: "button".into(),
                name: "Save changes".into()
            })
        );
        let area = ElementPick {
            x: 40.0 / SNAPSHOT_W as f32,
            y: 120.0 / SNAPSHOT_H as f32,
            w: 200.0 / SNAPSHOT_W as f32,
            h: 100.0 / SNAPSHOT_H as f32,
            is_pin: false,
        };
        assert_eq!(
            element_reply(&canvases, &ctx, card, area),
            ElementReply::Found(PageElement {
                role: "form".into(),
                name: "Sign up".into()
            })
        );
        let field = |x, y| element_reply(&canvases, &ctx, card, pin_px(x, y));
        for (x, y, role) in [
            (130.0, 175.0, "input"),
            (130.0, 215.0, "input"),
            (130.0, 255.0, "textarea"),
            (130.0, 295.0, "div"),
            (60.0, 330.0, "select"),
        ] {
            let reply = field(x, y);
            assert_eq!(
                reply,
                ElementReply::Found(PageElement {
                    role: role.into(),
                    name: String::new()
                }),
                "field at ({x}, {y})"
            );
            if let ElementReply::Found(element) = reply {
                for secret in [
                    "TOP_SECRET_VALUE",
                    "HUNTER2_SECRET",
                    "TEXTAREA_SECRET",
                    "EDITABLE_SECRET",
                    "SELECT_SECRET",
                ] {
                    assert!(!element.name.contains(secret), "{element:?}");
                }
            }
        }
        let whole = ElementPick {
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
            is_pin: false,
        };
        assert_eq!(
            element_reply(&canvases, &ctx, card, whole),
            ElementReply::None,
            "an area reaching body/html has no element"
        );
        canvases.live.freeze(&ctx, owner, key.source_hash);
        assert!(wait_until(Duration::from_secs(5), || {
            canvases.drain_live(&ctx);
            !canvases.live.is_live(card)
        }));
        canvases.shutdown();
    }

    #[test]
    fn visible_static_page_drawing_one_frame_stays_visible() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let canvases = Canvases::default();
        let ctx = egui::Context::default();
        let mut timings = fast_timings();
        timings.heartbeat_timeout = Duration::from_millis(200);
        timings.offscreen_close = Duration::from_millis(300);
        canvases.live.set_config_for_test(timings, Duration::ZERO);
        let owner = owner(1);
        let key = key(281);
        let card = LiveCardKey::new(owner, key.source_hash);
        let static_page =
            r#"<!doctype html><html><body style="margin:0;background:#ff0000"></body></html>"#;
        assert!(canvases.live.interact(&ctx, owner, key, static_page));
        wait_frame(&canvases, &ctx, card, Duration::from_secs(10), is_red)
            .expect("one static frame drawn");
        // Longer than the heartbeat timeout, shorter than the 500 ms UI throttle: the draw of
        // the newly applied frame must have sent Visible immediately.
        std::thread::sleep(Duration::from_millis(350));
        canvases.drain_live(&ctx);
        assert!(
            canvases.live.is_live(card),
            "static visible page stays live"
        );
        assert!(canvases.live.ended_error(card).is_none());
        canvases.live.freeze(&ctx, owner, key.source_hash);
        assert!(wait_until(Duration::from_secs(5), || {
            canvases.drain_live(&ctx);
            !canvases.live.is_live(card)
        }));
        canvases.shutdown();
    }

    #[test]
    fn live_page_without_load_event_still_streams() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let canvases = Canvases::default();
        let ctx = egui::Context::default();
        canvases
            .live
            .set_config_for_test(fast_timings(), Duration::ZERO);
        let owner = owner(1);
        let key = key(282);
        let card = LiveCardKey::new(owner, key.source_hash);
        let source = r#"<!doctype html><html><body style="margin:0;background:#ff0000">
<script>window.stop();</script></body></html>"#;
        assert!(canvases.live.interact(&ctx, owner, key, source));
        wait_frame(&canvases, &ctx, card, Duration::from_secs(10), is_red)
            .expect("screencast starts from the navigate reply");
        canvases.live.freeze(&ctx, owner, key.source_hash);
        assert!(wait_until(Duration::from_secs(5), || {
            canvases.drain_live(&ctx);
            !canvases.live.is_live(card)
        }));
        canvases.shutdown();
    }

    #[test]
    fn live_double_click_counts_nearby_presses() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let canvases = Canvases::default();
        let ctx = egui::Context::default();
        canvases
            .live
            .set_config_for_test(fast_timings(), Duration::ZERO);
        let owner = owner(1);
        let key = key(283);
        let card = LiveCardKey::new(owner, key.source_hash);
        let source = r#"<!doctype html><html><body style="margin:0;background:#ff0000">
<button style="position:fixed;inset:0;width:100%;height:100%;border:0;background:transparent;appearance:none" ondblclick="document.body.style.background='#00ff00'"></button>
</body></html>"#;
        assert!(canvases.live.interact(&ctx, owner, key, source));
        wait_frame(&canvases, &ctx, card, Duration::from_secs(10), is_red)
            .expect("double click page");
        click(&canvases, card, 400.0, 250.0);
        click(&canvases, card, 402.0, 251.0);
        wait_frame(&canvases, &ctx, card, Duration::from_secs(5), is_green)
            .expect("second nearby press within 400 ms fired dblclick");
        canvases.live.freeze(&ctx, owner, key.source_hash);
        assert!(wait_until(Duration::from_secs(5), || {
            canvases.drain_live(&ctx);
            !canvases.live.is_live(card)
        }));
        canvases.shutdown();
    }

    #[test]
    fn fast_switching_cards_leaves_only_one_page_target() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let canvases = Canvases::default();
        let ctx = egui::Context::default();
        canvases
            .live
            .set_config_for_test(fast_timings(), Duration::ZERO);
        let owner = owner(1);
        let red = "<!doctype html><html><body style=\"margin:0;background:#ff0000\"></body></html>";
        let blue =
            "<!doctype html><html><body style=\"margin:0;background:#0000ff\"></body></html>";
        let first_key = key(290);
        let first_card = LiveCardKey::new(owner, first_key.source_hash);
        assert!(canvases.live.interact(&ctx, owner, first_key, red));
        wait_frame(&canvases, &ctx, first_card, Duration::from_secs(10), is_red)
            .expect("first card before rapid switches");
        let mut final_key = first_key;
        let mut final_card = first_card;
        for i in 1..5u64 {
            final_key = key(290 + i);
            final_card = LiveCardKey::new(owner, final_key.source_hash);
            let source = if i % 2 == 0 { red } else { blue };
            assert!(canvases.live.interact(&ctx, owner, final_key, source));
        }
        wait_frame(&canvases, &ctx, final_card, Duration::from_secs(10), is_red)
            .expect("final card after rapid switches");
        std::thread::sleep(Duration::from_millis(150));
        canvases.drain_live(&ctx);
        let targets = canvases.live.target_infos_for_test(Duration::from_secs(3));
        let contexts = canvases
            .live
            .browser_contexts_for_test(Duration::from_secs(3));
        assert_eq!(
            contexts.len(),
            1,
            "only the final context remains: {contexts:?}"
        );
        let pages: Vec<&Value> = targets
            .iter()
            .filter(|target| {
                target.get("type").and_then(Value::as_str) == Some("page")
                    && target
                        .get("browserContextId")
                        .and_then(Value::as_str)
                        .is_some_and(|id| contexts.iter().any(|context| context == id))
            })
            .collect();
        assert!(
            pages.len() == 1,
            "five rapid switches leave one page target, got: {pages:?}"
        );
        assert_eq!(
            pages[0].get("url").and_then(Value::as_str),
            Some("https://canvas.invalid/")
        );
        canvases.live.freeze(&ctx, owner, final_key.source_hash);
        assert!(wait_until(Duration::from_secs(5), || {
            canvases.drain_live(&ctx);
            !canvases.live.is_live(final_card)
        }));
        canvases.shutdown();
    }
}
