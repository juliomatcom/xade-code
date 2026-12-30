//! Canvases: model-written HTML opened in the system browser inside a sandboxed frame, inline
//! snapshots rendered in isolated headless Chromium contexts, and the `.html` files chat links to.
//! Views record requests; `App` runs the `Job`s off the UI thread.

pub(crate) mod cdp;
pub(crate) mod chromium;
pub(crate) mod live;
pub(crate) mod live_input;
pub(crate) mod memory;
pub(crate) mod snapshot;
pub(crate) mod ui;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use egui::Color32;

use crate::chat::media::MediaState;
use crate::settings::theme;

const DIR: &str = "xade-canvas";
/// How long a written canvas stays on disk.
const KEEP: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// How long the card says the browser opened.
pub const OPENED_FOR: Duration = Duration::from_secs(2);
/// No `allow-same-origin`: the canvas gets an opaque origin, with no cookies, storage or access
/// to files.
const SANDBOX: &str =
    "allow-scripts allow-forms allow-popups allow-modals allow-popups-to-escape-sandbox";

/// Fixed logical snapshot layout; max physical pixels at scale 1.6 are 1280×800.
pub(crate) const SNAPSHOT_W: u32 = 800;
pub(crate) const SNAPSHOT_H: u32 = 500;
/// Most model HTML served to a snapshot tab.
pub(crate) const MAX_SOURCE_BYTES: usize = 512 * 1024;
/// Sources above this size need an explicit Show preview click before snapshotting.
pub const HEAVY_SOURCE_BYTES: usize = 64 * 1024;
/// Snapshot texture cache cap, counting CPU pixels and the GPU texture copy (`bytes * 2`).
pub(crate) const SNAPSHOT_CACHE_BYTES: usize = 64_000_000;

/// Cache identity of one rendered snapshot: the canvas source, the theme and the quantized
/// device scale.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SnapshotKey {
    pub source_hash: u64,
    pub theme_hash: u64,
    pub scale_q: u16,
}

/// Whether a chat link to `path` belongs in the browser.
pub fn is_html(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"))
}

/// Where a canvas stands, by the hash of its source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Opening,
    Opened(Instant),
}

/// One blocking open.
#[derive(Debug)]
pub enum Job {
    Canvas {
        hash: u64,
        title: String,
        source: String,
        theme_css: String,
        background: String,
    },
    /// Opened as it is, so its relative assets keep working.
    File(PathBuf),
}

/// A finished job; `hash` names a canvas, `None` a file.
#[derive(Debug)]
pub struct Done {
    pub hash: Option<u64>,
    pub result: Result<(), String>,
}

impl Job {
    /// Blocking: writes the page and starts the browser, without waiting for it.
    pub fn run(self) -> Done {
        match self {
            Job::Canvas {
                hash,
                title,
                source,
                theme_css,
                background,
            } => {
                let page = build_wrapper(&title, &source, &theme_css, &background);
                let result = xade_runtime::private_temp_dir(DIR)
                    .ok_or_else(|| crate::i18n::t().chat.canvas_not_private.to_string())
                    .and_then(|dir| {
                        write_canvas(&dir, hash, &page).map_err(|e| {
                            (crate::i18n::t().chat.canvas_write_failed)(&e.to_string())
                        })
                    })
                    .and_then(|path| open_in_browser(&path));
                Done {
                    hash: Some(hash),
                    result,
                }
            }
            Job::File(path) => {
                let result = if path.is_file() {
                    open_in_browser(&path)
                } else {
                    Err((crate::i18n::t().chat.canvas_not_a_file)(
                        &path.display().to_string(),
                    ))
                };
                Done { hash: None, result }
            }
        }
    }
}

#[derive(Default)]
struct Inner {
    status: HashMap<u64, Status>,
    jobs: Vec<Job>,
}

struct SnapshotEntry {
    state: MediaState,
    bytes: usize,
    used: u64,
}

/// Ready snapshot pixels shared with the Remote Relay, which asks only for what is already
/// cached on the UI thread and never waits for a render.
pub(crate) type SnapshotPixels = Arc<Mutex<HashMap<SnapshotKey, Arc<egui::ColorImage>>>>;

#[derive(Default)]
struct Snapshots {
    entries: HashMap<SnapshotKey, SnapshotEntry>,
    shared: SnapshotPixels,
    /// Last successfully rendered key for each canvas source, so a theme or scale change keeps
    /// the previous picture visible until the new snapshot is ready.
    last_good: HashMap<u64, SnapshotKey>,
    /// Heavy-classification per source hash, computed once.
    heavy: HashMap<u64, bool>,
    /// Source hashes whose Show preview button was clicked this run.
    preview_requested: HashSet<u64>,
    unavailable: bool,
}

impl Snapshots {
    fn state(&self, key: &SnapshotKey) -> Option<MediaState> {
        self.entries.get(key).map(|entry| entry.state.clone())
    }

    fn fallback(&self, source_hash: u64, key: &SnapshotKey) -> Option<(SnapshotKey, MediaState)> {
        let previous = *self.last_good.get(&source_hash)?;
        if previous == *key {
            return None;
        }
        let entry = self.entries.get(&previous)?;
        matches!(entry.state, MediaState::Ready { .. }).then(|| (previous, entry.state.clone()))
    }

    fn needs_request(&mut self, key: SnapshotKey, pass: u64) -> bool {
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.used = pass;
            false
        } else {
            self.entries.insert(
                key,
                SnapshotEntry {
                    state: MediaState::Loading,
                    bytes: 0,
                    used: pass,
                },
            );
            true
        }
    }

    fn needs_preview(&mut self, hash: u64, source: &str) -> bool {
        let heavy = *self.heavy.entry(hash).or_insert_with(|| is_heavy(source));
        heavy && !self.preview_requested.contains(&hash)
    }

    fn touch(&mut self, key: &SnapshotKey, pass: u64) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.used = pass;
        }
    }

    fn retry(&mut self, key: &SnapshotKey) {
        if self
            .entries
            .get(key)
            .is_some_and(|entry| matches!(entry.state, MediaState::Failed(_)))
        {
            self.entries.remove(key);
            self.shared
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(key);
        }
    }

    fn insert_ready(
        &mut self,
        ctx: &egui::Context,
        key: SnapshotKey,
        image: Arc<egui::ColorImage>,
    ) {
        let pass = ctx.cumulative_pass_nr();
        let bytes = image.pixels().len().saturating_mul(4).saturating_mul(2);
        let texture = ctx.load_texture(
            "canvas_snapshot",
            Arc::clone(&image),
            egui::TextureOptions::LINEAR,
        );
        self.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, Arc::clone(&image));
        let state = MediaState::Ready {
            image,
            texture,
            size: egui::vec2(SNAPSHOT_W as f32, SNAPSHOT_H as f32),
            vector: false,
        };
        self.entries.insert(
            key,
            SnapshotEntry {
                state,
                bytes,
                used: pass,
            },
        );
        self.last_good.insert(key.source_hash, key);
        self.evict(key, pass);
    }

    fn insert_failed(&mut self, key: SnapshotKey, reason: String) {
        let used = self.entries.get(&key).map_or(0, |entry| entry.used);
        self.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        self.entries.insert(
            key,
            SnapshotEntry {
                state: MediaState::Failed(reason.into()),
                bytes: 0,
                used,
            },
        );
    }

    fn mark_unavailable(&mut self) {
        self.unavailable = true;
        self.entries
            .retain(|_, entry| !matches!(entry.state, MediaState::Loading));
        let keys: std::collections::HashSet<SnapshotKey> = self.entries.keys().copied().collect();
        self.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|key, _| keys.contains(key));
    }

    fn evict(&mut self, keep: SnapshotKey, pass: u64) {
        loop {
            let total: usize = self.entries.values().map(|entry| entry.bytes).sum();
            if total <= SNAPSHOT_CACHE_BYTES {
                break;
            }
            // Entries drawn this frame or the previous one are on screen; never evict them.
            // Visible cards may overflow the cap rather than thrash request/evict loops.
            let victim = self
                .entries
                .iter()
                .filter(|(key, entry)| {
                    **key != keep && entry.bytes > 0 && entry.used.saturating_add(1) < pass
                })
                .min_by_key(|(_, entry)| entry.used)
                .map(|(key, _)| *key);
            let Some(victim) = victim else {
                break;
            };
            self.entries.remove(&victim);
            self.shared
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&victim);
            self.last_good.retain(|_, key| *key != victim);
        }
    }
}

/// Open requests and their progress, shared by every chat window.
#[derive(Default)]
pub struct Canvases {
    inner: RefCell<Inner>,
    snapshots: RefCell<Snapshots>,
    worker: RefCell<Option<snapshot::Worker>>,
    pub(crate) live: live::LiveHost,
    /// Leaves requested snapshots loading instead of starting a browser.
    #[cfg(test)]
    no_browser: std::cell::Cell<bool>,
}

/// A cache whose canvases never start a browser, for tests that install their own pictures: a
/// machine without Chromium would otherwise mark snapshots unavailable while the test runs.
#[cfg(test)]
pub(crate) fn media_without_browser_for_test() -> crate::chat::media::MediaCache {
    let media = crate::chat::media::MediaCache::default();
    media.canvases.no_browser.set(true);
    media
}

impl Canvases {
    /// `None` when nothing is under way, including once "opened" has been shown long enough.
    pub fn status(&self, hash: u64) -> Option<Status> {
        let status = self.inner.borrow().status.get(&hash).copied()?;
        match status {
            Status::Opened(at) if at.elapsed() >= OPENED_FOR => None,
            status => Some(status),
        }
    }

    /// Asks to open a canvas in the current theme; ignored while it is already opening.
    pub fn open(&self, title: &str, source: &str, hash: u64) {
        let mut inner = self.inner.borrow_mut();
        if inner.status.get(&hash) == Some(&Status::Opening) {
            return;
        }
        inner.status.insert(hash, Status::Opening);
        inner.jobs.push(Job::Canvas {
            hash,
            title: title.to_string(),
            source: source.to_string(),
            theme_css: theme_css(),
            // Light, as a browser's own: a page that sets no colors has black text.
            background: hex(theme::media_bg()),
        });
    }

    pub fn open_file(&self, path: PathBuf) {
        self.inner.borrow_mut().jobs.push(Job::File(path));
    }

    pub fn take_jobs(&self) -> Vec<Job> {
        std::mem::take(&mut self.inner.borrow_mut().jobs)
    }

    /// Records how a canvas's open went.
    pub fn finished(&self, hash: u64, opened: bool) {
        let status = &mut self.inner.borrow_mut().status;
        if opened {
            status.insert(hash, Status::Opened(Instant::now()));
        } else {
            status.remove(&hash);
        }
    }

    /// Moves finished snapshot results into the cache and uploads their textures.
    pub(crate) fn drain_snapshot_results(&self, ctx: &egui::Context) {
        let results = match self.worker.borrow().as_ref() {
            Some(worker) => worker.take_results(),
            None => return,
        };
        if results.is_empty() {
            return;
        }
        let mut snapshots = self.snapshots.borrow_mut();
        for result in results {
            match result.outcome {
                snapshot::SnapshotOutcome::Ready(image) => {
                    snapshots.insert_ready(ctx, result.key, image);
                }
                snapshot::SnapshotOutcome::Failed(reason) => {
                    snapshots.insert_failed(result.key, reason);
                }
                snapshot::SnapshotOutcome::Unavailable => snapshots.mark_unavailable(),
            }
        }
    }

    /// Moves finished live-tab updates into the UI/snapshot cache.
    pub(crate) fn drain_live(&self, ctx: &egui::Context) {
        let updates = self.live.take_updates();
        if updates.is_empty() {
            return;
        }
        for update in updates {
            match update {
                live::LiveUpdate::Started {
                    card,
                    request,
                    tab_id,
                } => self.live.apply_started(card, request, tab_id),
                live::LiveUpdate::Frame { card, image } => {
                    self.live.apply_frame(ctx, card, image);
                }
                live::LiveUpdate::Closed {
                    card,
                    request,
                    snapshot_key,
                    image,
                    error,
                } => {
                    if let Some(image) = image {
                        self.snapshots
                            .borrow_mut()
                            .insert_ready(ctx, snapshot_key, image);
                    }
                    self.live.apply_closed(card, request, error);
                }
                live::LiveUpdate::Memory(reading) => self.live.apply_memory(reading),
            }
        }
        ctx.request_repaint();
    }

    pub(crate) fn store_live_frame(
        &self,
        ctx: &egui::Context,
        key: SnapshotKey,
        image: Arc<egui::ColorImage>,
    ) {
        self.snapshots.borrow_mut().insert_ready(ctx, key, image);
    }

    pub(crate) fn snapshot_state(&self, key: &SnapshotKey) -> Option<MediaState> {
        self.snapshots.borrow().state(key)
    }

    pub(crate) fn snapshot_pixels(&self) -> SnapshotPixels {
        Arc::clone(&self.snapshots.borrow().shared)
    }

    pub(crate) fn snapshot_fallback(
        &self,
        source_hash: u64,
        key: &SnapshotKey,
    ) -> Option<(SnapshotKey, MediaState)> {
        self.snapshots.borrow().fallback(source_hash, key)
    }

    pub(crate) fn snapshot_unavailable(&self) -> bool {
        self.snapshots.borrow().unavailable
    }

    pub(crate) fn touch_snapshot(&self, key: &SnapshotKey, pass: u64) {
        self.snapshots.borrow_mut().touch(key, pass);
    }

    pub(crate) fn retry_snapshot(&self, key: &SnapshotKey) {
        self.snapshots.borrow_mut().retry(key);
    }

    /// Whether a heavy source still needs its one-time Show preview click.
    pub(crate) fn snapshot_needs_preview(&self, hash: u64, source: &str) -> bool {
        self.snapshots.borrow_mut().needs_preview(hash, source)
    }

    /// Remembers that the user asked for this source's preview; theme and scale changes will
    /// then re-render without asking again.
    pub(crate) fn allow_snapshot_preview(&self, hash: u64) {
        self.snapshots.borrow_mut().preview_requested.insert(hash);
    }

    /// Queues one snapshot for `key` when it is missing; failures stay cached until Retry.
    pub(crate) fn request_snapshot(
        &self,
        ctx: &egui::Context,
        key: SnapshotKey,
        source: &str,
    ) -> bool {
        self.drain_snapshot_results(ctx);
        if self
            .snapshots
            .borrow_mut()
            .needs_preview(key.source_hash, source)
        {
            return false;
        }
        let pass = ctx.cumulative_pass_nr();
        let needs = {
            let mut snapshots = self.snapshots.borrow_mut();
            if snapshots.unavailable {
                return false;
            }
            snapshots.needs_request(key, pass)
        };
        if !needs {
            return false;
        }
        let html = match snapshot_html(source, &theme_css()) {
            Ok(html) => html,
            Err(reason) => {
                self.snapshots.borrow_mut().insert_failed(key, reason);
                return false;
            }
        };
        #[cfg(test)]
        if self.no_browser.get() {
            return true;
        }
        let mut worker = self.worker.borrow_mut();
        if worker.is_none() {
            match snapshot::Worker::spawn() {
                Ok(fresh) => *worker = Some(fresh),
                Err(e) => {
                    tracing::warn!(error = %e, "canvas snapshot worker could not start");
                    drop(worker);
                    self.snapshots.borrow_mut().mark_unavailable();
                    return false;
                }
            }
        }
        if let Some(worker) = worker.as_ref() {
            worker.queue(snapshot::SnapshotJob {
                key,
                html,
                wake: ctx.clone(),
            });
            true
        } else {
            false
        }
    }

    /// Stops the snapshot and live workers and their Chromium processes; used on app exit and drop.
    pub(crate) fn shutdown(&self) {
        if let Some(mut worker) = self.worker.borrow_mut().take() {
            worker.stop();
        }
        self.live.stop();
    }

    #[cfg(test)]
    pub(crate) fn install_snapshot_for_test(
        &self,
        ctx: &egui::Context,
        key: SnapshotKey,
        image: Arc<egui::ColorImage>,
    ) {
        self.snapshots.borrow_mut().insert_ready(ctx, key, image);
    }

    #[cfg(test)]
    pub(crate) fn fail_snapshot_for_test(&self, key: SnapshotKey, reason: &str) {
        let mut snapshots = self.snapshots.borrow_mut();
        snapshots.needs_request(key, 0);
        snapshots.insert_failed(key, reason.to_string());
    }

    #[cfg(test)]
    pub(crate) fn mark_snapshots_unavailable_for_test(&self) {
        self.snapshots.borrow_mut().mark_unavailable();
    }

    #[cfg(test)]
    pub(crate) fn snapshot_worker_started(&self) -> bool {
        self.worker.borrow().is_some()
    }
}

impl Drop for Canvases {
    fn drop(&mut self) {
        if let Some(mut worker) = self.worker.borrow_mut().take() {
            worker.stop();
        }
        self.live.stop();
    }
}

/// Quantizes the clamped device scale to hundredths; 1.75 and 2.0 displays share `1.60`.
pub(crate) fn scale_q(pixels_per_point: f32) -> u16 {
    let scale = if pixels_per_point.is_finite() {
        pixels_per_point.clamp(1.0, 1.6)
    } else {
        1.0
    };
    (scale * 100.0).round() as u16
}

pub(crate) fn device_scale(scale_q: u16) -> f64 {
    (f64::from(scale_q) / 100.0).clamp(1.0, 1.6)
}

/// The cache key of a canvas snapshot for the current theme and scale.
pub(crate) fn snapshot_key(source_hash: u64, pixels_per_point: f32) -> SnapshotKey {
    let css = theme_css();
    let background = hex(theme::media_bg());
    SnapshotKey {
        source_hash,
        theme_hash: hash_parts(&[css.as_bytes(), background.as_bytes()]),
        scale_q: scale_q(pixels_per_point),
    }
}

fn hash_parts(parts: &[&[u8]]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for part in parts {
        for &byte in *part {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

fn after_html(html: &str) -> Option<usize> {
    let lower = html.to_ascii_lowercase();
    let (at, _) = lower.match_indices("<html").find(|(at, tag)| {
        lower[at + tag.len()..].starts_with(|c: char| c == '>' || c == '/' || c.is_whitespace())
    })?;
    lower[at..].find('>').map(|end| at + end + 1)
}

/// The themed HTML served to the snapshot tab: source capped, `--xade-*` CSS variables
/// injected into the head (or start of a fragment).
pub(crate) fn snapshot_html(source: &str, theme_css: &str) -> Result<String, String> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err((crate::i18n::t().chat.rich_canvas_too_large)(
            MAX_SOURCE_BYTES / 1024,
        ));
    }
    let style = format!("<style>{theme_css}</style>");
    let at = after_head(source)
        .or_else(|| after_html(source))
        .unwrap_or(0);
    let mut page = String::with_capacity(source.len() + style.len());
    page.push_str(&source[..at]);
    page.push_str(&style);
    page.push_str(&source[at..]);
    Ok(page)
}

/// Whether a canvas is likely too heavy to snapshot without the user asking for a preview.
pub fn is_heavy(source: &str) -> bool {
    if source.len() > HEAVY_SOURCE_BYTES {
        return true;
    }
    let lower = source.to_ascii_lowercase();
    if lower.contains("webgl") || lower.contains("webgpu") {
        return true;
    }
    has_cdn_script_or_module(source, &lower)
}

/// A CDN URL in script or module markup; protocol-relative `//host/...` counts as HTTPS.
fn heavy_cdn_url(url: &str) -> bool {
    let url = url.trim();
    if url.starts_with("//") {
        snapshot::allowed_cdn_url(&format!("https:{url}"))
    } else {
        snapshot::allowed_cdn_url(url)
    }
}

fn has_cdn_script_or_module(source: &str, lower: &str) -> bool {
    let mut at = 0;
    while let Some(rel) = lower[at..].find("<script") {
        let start = at + rel;
        let after = start + "<script".len();
        if lower[after..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            at = after;
            continue;
        }
        let Some(tag_end) = find_tag_end(source, after) else {
            break;
        };
        let tag = &source[after..tag_end];
        if attribute_value(tag, "src").is_some_and(heavy_cdn_url) {
            return true;
        }
        let body_start = tag_end + 1;
        let (body_end, next) = match lower[body_start..].find("</script") {
            Some(rel) => (body_start + rel, body_start + rel + "</script".len()),
            None => (source.len(), source.len()),
        };
        if script_body_has_cdn_url(&source[body_start..body_end]) {
            return true;
        }
        if next == source.len() {
            break;
        }
        at = next;
    }
    let mut at = 0;
    while let Some(rel) = lower[at..].find("<link") {
        let start = at + rel;
        let after = start + "<link".len();
        if lower[after..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            at = after;
            continue;
        }
        let Some(tag_end) = find_tag_end(source, after) else {
            break;
        };
        let tag = &source[after..tag_end];
        let rel_value = attribute_value(tag, "rel")
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_module = rel_value
            .split_whitespace()
            .any(|rel| rel == "modulepreload");
        let is_script_preload = attribute_value(tag, "as").is_some_and(|kind| {
            matches!(
                kind.trim().to_ascii_lowercase().as_str(),
                "script" | "worker" | "sharedworker"
            )
        });
        if (is_module || is_script_preload)
            && attribute_value(tag, "href").is_some_and(heavy_cdn_url)
        {
            return true;
        }
        at = tag_end + 1;
    }
    false
}

fn find_tag_end(source: &str, from: usize) -> Option<usize> {
    let mut quote = None;
    for (offset, c) in source[from..].char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None => match c {
                '"' | '\'' => quote = Some(c),
                '>' => return Some(from + offset),
                _ => {}
            },
        }
    }
    None
}

fn attribute_value<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase();
    let mut at = 0;
    while let Some(rel) = lower[at..].find(name) {
        let pos = at + rel;
        let after = pos + name.len();
        let boundary_before = pos == 0
            || lower
                .as_bytes()
                .get(pos - 1)
                .is_some_and(u8::is_ascii_whitespace);
        if boundary_before {
            let rest = &tag[after..];
            let trimmed = rest.trim_start();
            if let Some(after_eq) = trimmed.strip_prefix('=') {
                let after_eq = after_eq.trim_start();
                let value_start = after + (rest.len() - after_eq.len());
                if let Some(quote) = after_eq.chars().next().filter(|c| *c == '"' || *c == '\'') {
                    let value_rest = &tag[value_start + quote.len_utf8()..];
                    let end = value_rest.find(quote)?;
                    return Some(&value_rest[..end]);
                }
                let end = after_eq
                    .find(|c: char| c.is_whitespace() || c == '>')
                    .unwrap_or(after_eq.len());
                return Some(&tag[value_start..value_start + end]);
            }
        }
        at = after;
    }
    None
}

fn script_body_has_cdn_url(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    let end_of = |rest: &str| {
        rest.find(|c: char| {
            c.is_whitespace() || matches!(c, '"' | '\'' | '`' | ')' | '>' | '<' | ',' | ';')
        })
        .unwrap_or(rest.len())
    };
    let mut at = 0;
    while let Some(rel) = lower[at..].find("https://") {
        let start = at + rel;
        let rest = &body[start..];
        if heavy_cdn_url(&rest[..end_of(rest)]) {
            return true;
        }
        at = start + "https://".len();
    }
    let mut at = 0;
    while let Some(rel) = lower[at..].find("//") {
        let start = at + rel;
        let previous = start.checked_sub(1).and_then(|i| lower.as_bytes().get(i));
        if previous == Some(&b':') {
            at = start + 2;
            continue;
        }
        let rest = &body[start..];
        if heavy_cdn_url(&rest[..end_of(rest)]) {
            return true;
        }
        at = start + 2;
    }
    false
}

/// `#rrggbb`; the page has nothing to blend an alpha with.
fn hex(color: Color32) -> String {
    let [r, g, b, _] = color.to_srgba_unmultiplied();
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// The theme as CSS variables for the page to use.
fn theme_css() -> String {
    let vars = [
        ("bg", theme::bg_window()),
        ("bg-raised", theme::bg_raised()),
        ("fg", theme::text()),
        ("fg-muted", theme::text_muted()),
        ("accent", theme::accent()),
        ("border", theme::border()),
    ];
    let vars: String = vars
        .into_iter()
        .map(|(name, color)| format!("--xade-{name}:{};", hex(color)))
        .collect();
    format!(":root{{{vars}}}")
}

/// The byte offset just after the `<head …>` tag.
fn after_head(html: &str) -> Option<usize> {
    let lower = html.to_ascii_lowercase();
    let (at, _) = lower.match_indices("<head").find(|(at, tag)| {
        lower[at + tag.len()..].starts_with(|c: char| c == '>' || c == '/' || c.is_whitespace())
    })?;
    lower[at..].find('>').map(|end| at + end + 1)
}

fn escape_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The page the browser opens: `inner` in a sandboxed frame, with `theme_css` in its head.
fn build_wrapper(title: &str, inner: &str, theme_css: &str, background: &str) -> String {
    let style = format!("<style>{theme_css}</style>");
    let mut themed = String::with_capacity(inner.len() + style.len());
    let at = after_head(inner).unwrap_or(0);
    themed.push_str(&inner[..at]);
    themed.push_str(&style);
    themed.push_str(&inner[at..]);
    // Inside a quoted attribute only these two can end or change the value.
    let srcdoc = themed.replace('&', "&amp;").replace('"', "&quot;");
    let title = escape_text(title);
    format!(
        "<!DOCTYPE html>\n\
         <html lang=\"en\">\n\
         <head>\n\
         <meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n\
         <title>Xade Code — {title}</title>\n\
         <style>html,body,iframe{{margin:0;padding:0;width:100%;height:100%;border:0;\
         overflow:hidden;background:{background};}}</style>\n\
         </head>\n\
         <body>\n\
         <iframe sandbox=\"{SANDBOX}\" srcdoc=\"{srcdoc}\"></iframe>\n\
         </body>\n\
         </html>\n"
    )
}

/// Writes `<dir>/<hash>.html`, private to the user on unix, dropping old canvases first.
fn write_canvas(dir: &Path, hash: u64, page: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    prune(dir);
    let path = dir.join(format!("{hash:016x}.html"));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&path)?.write_all(page.as_bytes())?;
    Ok(path)
}

/// Deletes canvases older than `KEEP`.
fn prune(dir: &Path) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => return tracing::warn!(error = %e, "could not prune old canvases"),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age > KEEP);
        if old && is_html(&path) {
            if let Err(e) = std::fs::remove_file(&path) {
                tracing::warn!(error = %e, "could not remove an old canvas");
            }
        }
    }
}

/// Hands `path` to the system's handler for it.
fn open_in_browser(path: &Path) -> Result<(), String> {
    // Never through `cmd /C start`: a file name with `&` would run as a command.
    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    let mut cmd = Command::new(program);
    cmd.arg(path);
    crate::workspace::diff::modal::try_spawn_detached(cmd)
        .map_err(|e| (crate::i18n::t().chat.canvas_start_failed)(program, &e.to_string()))
}

/// Serializes every live-Chromium test in `chat::canvas` within one test process.
#[cfg(test)]
pub(crate) fn live_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// The frame's document, as the browser reads it back from the attribute.
    fn framed(page: &str) -> String {
        let start = page.find("srcdoc=\"").unwrap() + "srcdoc=\"".len();
        let len = page[start..].find('"').unwrap();
        page[start..start + len]
            .replace("&quot;", "\"")
            .replace("&amp;", "&")
    }

    #[test]
    fn the_wrapper_sandboxes_and_escapes_the_canvas() {
        let inner = "<p title=\"a&amp;b\">x < y & z</p>";
        let page = build_wrapper("A <b> & \"c\"", inner, ":root{}", "#101010");
        assert!(page.contains(&format!("sandbox=\"{SANDBOX}\"")));
        assert!(!page.contains("allow-same-origin"));
        assert!(!page
            .to_ascii_lowercase()
            .contains("content-security-policy"));
        assert!(page.contains("<title>Xade Code — A &lt;b&gt; &amp; &quot;c&quot;</title>"));
        assert!(page.contains("background:#101010;"));
        assert!(page.contains("x < y &amp; z"));
        assert_eq!(framed(&page), format!("<style>:root{{}}</style>{inner}"));
    }

    #[test]
    fn the_theme_goes_into_the_head_or_in_front_of_a_fragment() {
        let css = theme_css();
        for name in ["bg", "bg-raised", "fg", "fg-muted", "accent", "border"] {
            assert!(css.contains(&format!("--xade-{name}:#")), "{name}");
        }
        let themed = |inner: &str| framed(&build_wrapper("t", inner, "X", "#000000"));
        assert_eq!(
            themed("<html><head><title>a</title></head></html>"),
            "<html><head><style>X</style><title>a</title></head></html>"
        );
        assert_eq!(
            themed("<!doctype html><HEAD lang=\"en\"><body>"),
            "<!doctype html><HEAD lang=\"en\"><style>X</style><body>"
        );
        assert_eq!(
            themed("<header>é</header>"),
            "<style>X</style><header>é</header>"
        );
    }

    #[test]
    fn snapshot_cache_is_keyed_by_theme_and_scale_and_caches_failures() {
        let ctx = egui::Context::default();
        let mut snapshots = Snapshots::default();
        let a = SnapshotKey {
            source_hash: 9,
            theme_hash: 1,
            scale_q: 100,
        };
        let b = SnapshotKey {
            source_hash: 9,
            theme_hash: 100,
            scale_q: 100,
        };
        assert_ne!(a, b, "theme changes are a new cache entry");
        assert!(snapshots.needs_request(a, 1));
        assert!(!snapshots.needs_request(a, 2));
        snapshots.insert_ready(
            &ctx,
            a,
            Arc::new(egui::ColorImage::filled([2, 2], Color32::WHITE)),
        );
        assert!(matches!(
            snapshots.state(&a),
            Some(MediaState::Ready { .. })
        ));
        assert!(
            snapshots.fallback(9, &b).is_some(),
            "previous theme stays visible"
        );
        assert!(snapshots.fallback(9, &a).is_none());

        let failed = SnapshotKey {
            source_hash: 10,
            theme_hash: 1,
            scale_q: 100,
        };
        assert!(snapshots.needs_request(failed, 1));
        snapshots.insert_failed(failed, "bad".into());
        assert!(!snapshots.needs_request(failed, 2), "failure is cached");
        assert!(matches!(
            snapshots.state(&failed),
            Some(MediaState::Failed(_))
        ));
        snapshots.retry(&failed);
        assert!(snapshots.state(&failed).is_none());
        assert!(snapshots.needs_request(failed, 3), "Retry allows a new run");
    }

    #[test]
    fn snapshot_cache_evicts_oldest_offscreen_textures_over_the_cap() {
        let mut snapshots = Snapshots::default();
        let keys: Vec<SnapshotKey> = (0..3)
            .map(|i| SnapshotKey {
                source_hash: i,
                theme_hash: 0,
                scale_q: 100,
            })
            .collect();
        let big = SNAPSHOT_CACHE_BYTES * 2 / 5;
        for (i, key) in keys.iter().enumerate() {
            snapshots.entries.insert(
                *key,
                SnapshotEntry {
                    state: MediaState::Loading,
                    bytes: big,
                    used: i as u64 + 1,
                },
            );
        }
        snapshots.evict(keys[2], 4);
        assert!(!snapshots.entries.contains_key(&keys[0]), "oldest evicted");
        assert!(snapshots.entries.contains_key(&keys[1]));
        assert!(snapshots.entries.contains_key(&keys[2]), "current kept");
    }

    #[test]
    fn visible_snapshots_may_overflow_the_cap_without_eviction() {
        let mut snapshots = Snapshots::default();
        let pass = 10u64;
        let visible_size = 8_192_000usize;
        for i in 0..8u64 {
            let key = SnapshotKey {
                source_hash: i,
                theme_hash: 0,
                scale_q: 160,
            };
            snapshots.entries.insert(
                key,
                SnapshotEntry {
                    state: MediaState::Loading,
                    bytes: visible_size,
                    used: pass - (i % 2),
                },
            );
        }
        assert!(8 * visible_size > SNAPSHOT_CACHE_BYTES);
        let keep = SnapshotKey {
            source_hash: 7,
            theme_hash: 0,
            scale_q: 160,
        };
        snapshots.evict(keep, pass);
        assert_eq!(
            snapshots.entries.len(),
            8,
            "entries seen this or the previous frame stay"
        );
    }

    #[test]
    fn heavy_canvas_classification_uses_size_cdn_scripts_and_gpu_apis() {
        assert!(!is_heavy("<p>hello</p>"));
        assert!(
            !is_heavy(
                r#"<link rel="stylesheet" href="https://fonts.googleapis.com/css2?family=Inter">"#
            ),
            "a Google Fonts stylesheet alone is light"
        );
        assert!(!is_heavy(
            r#"<link rel="stylesheet" href="https://cdn.jsdelivr.net/npm/theme.css">"#
        ));
        assert!(is_heavy(
            r#"<link rel="modulepreload" href="https://cdn.jsdelivr.net/npm/three@0.160.0/build/three.module.js">"#
        ));
        assert!(is_heavy(
            r#"<script src="https://cdn.jsdelivr.net/npm/three@0.160.0/build/three.min.js"></script>"#
        ));
        assert!(
            is_heavy(r#"<script src="//cdn.jsdelivr.net/npm/three.min.js"></script>"#),
            "protocol-relative CDN script URLs count as HTTPS"
        );
        assert!(is_heavy(
            r#"<script type="module">import x from "//esm.sh/clsx@2.1.1";</script>"#
        ));
        assert!(is_heavy(
            r#"<script type="module">import x from "https://esm.sh/clsx@2.1.1";</script>"#
        ));
        assert!(is_heavy(
            "<canvas></canvas><script>c.getContext('webGL')</script>"
        ));
        assert!(is_heavy(
            "<script>if (navigator.gpu) { /* WebGPU */ }</script>"
        ));
        let at_limit = "x".repeat(HEAVY_SOURCE_BYTES);
        assert!(!is_heavy(&at_limit));
        let over_limit = "x".repeat(HEAVY_SOURCE_BYTES + 1);
        assert!(is_heavy(&over_limit));
    }

    #[test]
    fn preview_gate_is_cached_and_remembers_the_click_per_source() {
        let canvases = Canvases::default();
        let heavy = r#"<script src="https://cdn.jsdelivr.net/x.js"></script>"#;
        assert!(canvases.snapshot_needs_preview(7, heavy));
        assert!(
            canvases.snapshot_needs_preview(7, "<p>light</p>"),
            "classification is cached per source hash"
        );
        assert!(!canvases.snapshot_needs_preview(8, "<p>light</p>"));
        canvases.allow_snapshot_preview(7);
        assert!(!canvases.snapshot_needs_preview(7, heavy));
        assert!(
            !canvases.snapshot_needs_preview(7, "<p>other theme</p>"),
            "the click is remembered for all later renders of that source"
        );
    }

    #[test]
    fn snapshot_html_injects_theme_vars_and_caps_the_source() {
        let themed = snapshot_html(
            "<html><head><title>c</title></head><body>b</body></html>",
            "X",
        )
        .unwrap();
        assert!(themed.contains("<head><style>X</style><title>c</title>"));
        let no_head = snapshot_html("<!doctype html><html><body>b</body></html>", "X").unwrap();
        assert!(no_head.contains("<html><style>X</style><body>"));
        assert_eq!(
            snapshot_html("<p>é</p>", "X").unwrap(),
            "<style>X</style><p>é</p>"
        );
        let too_big = "x".repeat(MAX_SOURCE_BYTES + 1);
        assert!(snapshot_html(&too_big, "X").unwrap_err().contains("512 KB"));
    }

    #[test]
    fn snapshot_scale_is_clamped_and_quantized() {
        assert_eq!(scale_q(0.5), 100);
        assert_eq!(scale_q(1.25), 125);
        assert_eq!(scale_q(1.75), 160);
        assert_eq!(scale_q(2.0), scale_q(1.75));
        assert_eq!(scale_q(f32::NAN), 100);
        assert!((device_scale(160) - 1.6).abs() < 1e-9);
        let a = snapshot_key(7, 1.75);
        let b = snapshot_key(7, 2.0);
        assert_eq!(a, b);
    }

    #[test]
    fn canvases_are_named_by_hash_and_old_ones_pruned() {
        let dir = std::env::temp_dir().join(format!("xade-canvas-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let aged = |name: &str, days: u64| {
            let path = dir.join(name);
            let file = std::fs::File::create(&path).unwrap();
            let at = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
            file.set_modified(at).unwrap();
            path
        };
        let (stale, fresh, other) = (aged("a.html", 8), aged("b.html", 6), aged("c.txt", 8));
        let path = write_canvas(&dir, 0xab, "page").unwrap();
        assert_eq!(path, dir.join("00000000000000ab.html"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "page");
        assert!(!stale.exists() && fresh.exists() && other.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_canvas_opens_once_at_a_time_and_stops_saying_opened() {
        let canvases = Canvases::default();
        canvases.open("t", "<p>", 1);
        canvases.open("t", "<p>", 1);
        assert_eq!(canvases.status(1), Some(Status::Opening));
        assert_eq!(canvases.take_jobs().len(), 1);
        canvases.finished(1, true);
        assert!(matches!(canvases.status(1), Some(Status::Opened(_))));
        let long_ago = Instant::now().checked_sub(OPENED_FOR).unwrap();
        canvases
            .inner
            .borrow_mut()
            .status
            .insert(1, Status::Opened(long_ago));
        assert_eq!(canvases.status(1), None);
        canvases.open("t", "<p>", 1);
        canvases.finished(1, false);
        assert_eq!(canvases.status(1), None);
    }

    #[test]
    fn web_pages_are_told_by_their_extension_and_missing_ones_say_so() {
        assert!(is_html(Path::new("a.HTML")) && is_html(Path::new("/b.htm")));
        assert!(!is_html(Path::new("a.rs")) && !is_html(Path::new("html")));
        let done = Job::File("/no/such.html".into()).run();
        assert!(done.hash.is_none() && done.result.unwrap_err().contains("not a file"));
    }
}
