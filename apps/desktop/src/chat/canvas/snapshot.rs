//! Isolated headless-Chromium snapshot jobs: navigation to `canvas.invalid`, Fetch rules,
//! CDN allowlist/fetch, the ping watchdog and the reusable idle worker.

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{json, Value};

use super::cdp::Cdp;
use super::chromium::{self, Profile};
use super::{SnapshotKey, SNAPSHOT_H, SNAPSHOT_W};

pub(crate) const CANVAS_URL: &str = "https://canvas.invalid/";
pub(crate) const ALLOWED_CDN_HOSTS: &[&str] = &[
    "cdn.jsdelivr.net",
    "unpkg.com",
    "cdnjs.cloudflare.com",
    "esm.sh",
    "fonts.googleapis.com",
    "fonts.gstatic.com",
];
pub(crate) const MAX_CDN_RESPONSE: usize = 5 * 1024 * 1024;
pub(crate) const MAX_CDN_REQUESTS: usize = 24;
pub(crate) const CDN_CACHE_CAP: usize = 32 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;
const SNAPSHOT_DEADLINE: Duration = Duration::from_secs(10);
const PING_AFTER: Duration = Duration::from_secs(2);
const SETTLE: Duration = Duration::from_millis(150);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_CONCURRENT_FETCHES: usize = 4;
const POLL_SLICE: Duration = Duration::from_millis(10);
const HEALTH_TIMEOUT: Duration = Duration::from_millis(300);
const CLEANUP_TIMEOUT: Duration = Duration::from_millis(300);
const IDLE_SHUTDOWN: Duration = Duration::from_millis(500);
const USER_AGENT: &str = "Xade";
const CANVAS_CSP: &str = "sandbox allow-scripts allow-same-origin; worker-src blob:";
const CANVAS_PERMISSIONS: &str = "camera=(), microphone=(), geolocation=()";

// ----- URL policy & redirects -----

fn https_authority(url: &str) -> Option<&str> {
    let scheme = url.get(..8)?;
    if !scheme.eq_ignore_ascii_case("https://") {
        return None;
    }
    let rest = &url[8..];
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') || authority.contains(':') {
        return None;
    }
    Some(authority)
}

pub(crate) fn allowed_cdn_url(url: &str) -> bool {
    https_authority(url).is_some_and(|host| {
        ALLOWED_CDN_HOSTS
            .iter()
            .any(|allowed| host.eq_ignore_ascii_case(allowed))
    })
}

fn resolve_redirect(base: &str, location: &str) -> Option<String> {
    let location = location.trim();
    if location.is_empty() {
        return None;
    }
    if location
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
    {
        return Some(location.to_string());
    }
    if location.contains("://") {
        return None;
    }
    if let Some(rest) = location.strip_prefix("//") {
        return Some(format!("https://{rest}"));
    }
    let rest = base.get(8..)?;
    if !base.get(..8)?.eq_ignore_ascii_case("https://") {
        return None;
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if location.starts_with('/') {
        return Some(format!("https://{authority}{location}"));
    }
    if location.starts_with('?') {
        let path_end = rest.find(['?', '#']).unwrap_or(rest.len());
        return Some(format!("https://{}{location}", &rest[..path_end]));
    }
    if location.starts_with('#') {
        return None;
    }
    let path = &rest[authority_end..];
    let path_no_query = path.split(['?', '#']).next().unwrap_or("");
    let dir = path_no_query.rsplit_once('/').map_or("/", |(dir, _)| dir);
    let dir = if dir.is_empty() { "/" } else { dir };
    let sep = if dir.ends_with('/') { "" } else { "/" };
    Some(format!("https://{authority}{dir}{sep}{location}"))
}

/// Resolves a CDN redirect and requires the target to still be an exact allowlisted HTTPS host.
pub(crate) fn checked_redirect(base: &str, location: &str) -> Result<String, String> {
    let next = resolve_redirect(base, location).ok_or_else(|| "blocked redirect".to_string())?;
    if !allowed_cdn_url(&next) {
        return Err("blocked redirect".to_string());
    }
    Ok(next)
}

// ----- Fetch policy -----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FetchDecision {
    /// The exact canvas document URL, once per tab.
    Document,
    /// An allowlisted CDN GET, to be fetched by the host.
    Cdn,
    Block,
}

#[derive(Default)]
pub(crate) struct FetchPolicy {
    document_served: bool,
    cdn_requests: usize,
}

impl FetchPolicy {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn decide(&mut self, url: &str, method: &str, resource_type: &str) -> FetchDecision {
        if resource_type == "Document" {
            if !self.document_served && url == CANVAS_URL {
                self.document_served = true;
                return FetchDecision::Document;
            }
            return FetchDecision::Block;
        }
        if method == "GET" && allowed_cdn_url(url) {
            if self.cdn_requests >= MAX_CDN_REQUESTS {
                return FetchDecision::Block;
            }
            self.cdn_requests += 1;
            return FetchDecision::Cdn;
        }
        FetchDecision::Block
    }
}

// ----- CDN fetch + bounded cache -----

#[derive(Clone)]
pub(crate) struct CdnResponse {
    pub(crate) body: Vec<u8>,
    pub(crate) content_type: Option<String>,
}

struct CdnEntry {
    response: CdnResponse,
    used: u64,
}

#[derive(Default)]
pub(crate) struct CdnCache {
    entries: HashMap<String, CdnEntry>,
    bytes: usize,
    tick: u64,
}

impl CdnCache {
    pub(crate) fn get(&mut self, url: &str) -> Option<CdnResponse> {
        self.tick += 1;
        let entry = self.entries.get_mut(url)?;
        entry.used = self.tick;
        Some(entry.response.clone())
    }

    pub(crate) fn insert(&mut self, url: String, response: CdnResponse) {
        let bytes = response.body.len();
        if bytes > CDN_CACHE_CAP {
            return;
        }
        self.tick += 1;
        if let Some(old) = self.entries.remove(&url) {
            self.bytes = self.bytes.saturating_sub(old.response.body.len());
        }
        self.entries.insert(
            url,
            CdnEntry {
                response,
                used: self.tick,
            },
        );
        self.bytes += bytes;
        while self.bytes > CDN_CACHE_CAP {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(url, _)| url.clone())
            else {
                break;
            };
            if let Some(old) = self.entries.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(old.response.body.len());
            }
        }
    }
}

fn read_capped(reader: impl Read, max: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    reader
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > max {
        return Err("response larger than 5 MB".into());
    }
    Ok(bytes)
}

fn cdn_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .user_agent(USER_AGENT)
            .build()
            .into()
    })
}

fn fetch_cdn(url: &str, deadline: Instant, stopping: &AtomicBool) -> Result<CdnResponse, String> {
    if stopping.load(Ordering::Relaxed) {
        return Err("stopped".into());
    }
    let mut current = url.to_string();
    if !allowed_cdn_url(&current) {
        return Err("blocked host".into());
    }
    for _ in 0..=MAX_REDIRECTS {
        if stopping.load(Ordering::Relaxed) {
            return Err("stopped".into());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("timed out".into());
        }
        let mut response = cdn_agent()
            .get(&current)
            .config()
            .timeout_global(Some(remaining))
            .build()
            .call()
            .map_err(|e| e.to_string())?;
        if stopping.load(Ordering::Relaxed) {
            return Err("stopped".into());
        }
        let status = response.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let location = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| "redirect without location".to_string())?;
            current = checked_redirect(&current, location)?;
            continue;
        }
        if !(200..300).contains(&status) {
            return Err(format!("CDN status {status}"));
        }
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let body = read_capped(response.body_mut().as_reader(), MAX_CDN_RESPONSE)?;
        if stopping.load(Ordering::Relaxed) {
            return Err("stopped".into());
        }
        return Ok(CdnResponse { body, content_type });
    }
    Err("too many redirects".into())
}

pub(crate) type Fetcher =
    Arc<dyn Fn(&str, Instant, &AtomicBool) -> Result<CdnResponse, String> + Send + Sync>;

pub(crate) fn default_fetcher() -> Fetcher {
    Arc::new(fetch_cdn)
}

// ----- Snapshot job -----

pub(crate) struct SnapshotJob {
    pub(crate) key: SnapshotKey,
    pub(crate) html: String,
    pub(crate) wake: egui::Context,
}

pub(crate) enum SnapshotOutcome {
    Ready(Arc<egui::ColorImage>),
    Failed(String),
    Unavailable,
}

pub(crate) struct SnapshotResult {
    pub(crate) key: SnapshotKey,
    pub(crate) outcome: SnapshotOutcome,
}

enum WorkerMsg {
    Job(SnapshotJob),
    Stop,
}

pub(crate) struct Worker {
    tx: Option<mpsc::Sender<WorkerMsg>>,
    results: Arc<Mutex<VecDeque<SnapshotResult>>>,
    active_pid: Arc<AtomicU32>,
    stopping: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    ack: Option<mpsc::Receiver<()>>,
}

impl Worker {
    pub(crate) fn spawn() -> Result<Self, String> {
        Self::spawn_with_fetcher(default_fetcher())
    }

    pub(crate) fn spawn_with_fetcher(fetcher: Fetcher) -> Result<Self, String> {
        let (tx, rx) = mpsc::channel();
        let (ack_tx, ack_rx) = mpsc::channel();
        let results = Arc::new(Mutex::new(VecDeque::new()));
        let active_pid = Arc::new(AtomicU32::new(0));
        let stopping = Arc::new(AtomicBool::new(false));
        let thread_results = Arc::clone(&results);
        let thread_pid = Arc::clone(&active_pid);
        let thread_stopping = Arc::clone(&stopping);
        let thread_fetcher = Arc::clone(&fetcher);
        let join = std::thread::Builder::new()
            .name("canvas-snapshot".into())
            .spawn(move || {
                worker_loop(
                    rx,
                    thread_results,
                    thread_pid,
                    thread_stopping,
                    thread_fetcher,
                    ack_tx,
                )
            })
            .map_err(|e| format!("spawn canvas snapshot worker: {e}"))?;
        Ok(Self {
            tx: Some(tx),
            results,
            active_pid,
            stopping,
            join: Some(join),
            ack: Some(ack_rx),
        })
    }

    pub(crate) fn queue(&self, job: SnapshotJob) {
        if let Some(tx) = &self.tx {
            if !self.stopping.load(Ordering::Relaxed) {
                let _ = tx.send(WorkerMsg::Job(job));
            }
        }
    }

    pub(crate) fn take_results(&self) -> Vec<SnapshotResult> {
        let mut queue = self
            .results
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.drain(..).collect()
    }

    #[cfg(test)]
    pub(crate) fn active_pid(&self) -> u32 {
        self.active_pid.load(Ordering::Relaxed)
    }

    pub(crate) fn stop(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        let Some(tx) = self.tx.take() else {
            return;
        };
        let _ = tx.send(WorkerMsg::Stop);
        let ack = self.ack.take();
        let acked = ack
            .as_ref()
            .is_some_and(|rx| rx.recv_timeout(Duration::from_millis(500)).is_ok());
        if !acked {
            let pid = self.active_pid.load(Ordering::Relaxed);
            if pid > 0 {
                xade_core::proc::kill_group(pid, true);
            }
            // Give the worker a short moment to reap what the kill released, without joining
            // a thread that may still be inside a blocking network call.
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

impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(WorkerMsg::Stop);
        }
    }
}

fn stop_browser(cdp: &mut Option<Cdp>, active_pid: &AtomicU32) {
    if let Some(mut cdp) = cdp.take() {
        cdp.shutdown();
    }
    active_pid.store(0, Ordering::Relaxed);
}

fn worker_loop(
    rx: mpsc::Receiver<WorkerMsg>,
    results: Arc<Mutex<VecDeque<SnapshotResult>>>,
    active_pid: Arc<AtomicU32>,
    stopping: Arc<AtomicBool>,
    fetcher: Fetcher,
    ack: mpsc::Sender<()>,
) {
    let mut cdp: Option<Cdp> = None;
    let mut cache = CdnCache::default();
    loop {
        if stopping.load(Ordering::Relaxed) {
            stop_browser(&mut cdp, &active_pid);
            let _ = ack.send(());
            break;
        }
        let msg = if cdp.is_some() {
            match rx.recv_timeout(IDLE_SHUTDOWN) {
                Ok(msg) => Some(msg),
                Err(RecvTimeoutError::Timeout) => {
                    if !stopping.load(Ordering::Relaxed) {
                        stop_browser(&mut cdp, &active_pid);
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => None,
            }
        } else {
            rx.recv().ok()
        };
        match msg {
            Some(WorkerMsg::Job(job)) => {
                if stopping.load(Ordering::Relaxed) {
                    continue;
                }
                let outcome = run_job(&mut cdp, &mut cache, &job, &active_pid, &stopping, &fetcher);
                if stopping.load(Ordering::Relaxed) {
                    continue;
                }
                results
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push_back(SnapshotResult {
                        key: job.key,
                        outcome,
                    });
                job.wake.request_repaint();
            }
            Some(WorkerMsg::Stop) | None => {
                stop_browser(&mut cdp, &active_pid);
                let _ = ack.send(());
                break;
            }
        }
    }
}

fn run_job(
    cdp: &mut Option<Cdp>,
    cache: &mut CdnCache,
    job: &SnapshotJob,
    active_pid: &AtomicU32,
    stopping: &Arc<AtomicBool>,
    fetcher: &Fetcher,
) -> SnapshotOutcome {
    if stopping.load(Ordering::Relaxed) {
        return SnapshotOutcome::Failed("stopped".into());
    }
    let deadline = Instant::now() + SNAPSHOT_DEADLINE;
    if cdp.is_none() {
        let Some(binary) = chromium::binary() else {
            return SnapshotOutcome::Unavailable;
        };
        if stopping.load(Ordering::Relaxed) {
            return SnapshotOutcome::Failed("stopped".into());
        }
        let profile = match Profile::create() {
            Ok(profile) => profile,
            Err(e) => {
                tracing::debug!(error = %e, "canvas profile unavailable");
                return SnapshotOutcome::Unavailable;
            }
        };
        if stopping.load(Ordering::Relaxed) {
            profile.remove();
            return SnapshotOutcome::Failed("stopped".into());
        }
        let mut fresh = match Cdp::launch(&binary, profile) {
            Ok(cdp) => cdp,
            Err(e) => {
                tracing::debug!(error = %e, "canvas chromium could not start");
                return SnapshotOutcome::Unavailable;
            }
        };
        if stopping.load(Ordering::Relaxed) {
            fresh.kill();
            return SnapshotOutcome::Failed("stopped".into());
        }
        let left = deadline.saturating_duration_since(Instant::now());
        let timeout = left.min(LAUNCH_TIMEOUT).max(Duration::from_millis(1));
        let ready = fresh
            .call("Browser.getVersion", json!({}), None, timeout)
            .and_then(|_| {
                fresh.call(
                    "Target.setDiscoverTargets",
                    json!({"discover": true}),
                    None,
                    timeout,
                )
            });
        if let Err(error) = ready {
            if stopping.load(Ordering::Relaxed) {
                fresh.kill();
                return SnapshotOutcome::Failed("stopped".into());
            }
            if !fresh.alive() {
                fresh.shutdown();
                return SnapshotOutcome::Unavailable;
            }
            fresh.kill();
            let reason = if error.contains("timeout") {
                crate::i18n::t().chat.rich_canvas_timeout.to_string()
            } else {
                short_failure_reason(error)
            };
            return SnapshotOutcome::Failed(reason);
        }
        active_pid.store(fresh.pid(), Ordering::Relaxed);
        *cdp = Some(fresh);
    }
    if stopping.load(Ordering::Relaxed) {
        return SnapshotOutcome::Failed("stopped".into());
    }
    let outcome = {
        let Some(browser) = cdp.as_mut() else {
            return SnapshotOutcome::Unavailable;
        };
        run_snapshot_job(
            browser, cache, &job.html, job.key, deadline, stopping, fetcher,
        )
    };
    if stopping.load(Ordering::Relaxed) {
        if let Some(mut browser) = cdp.take() {
            browser.kill();
        }
        active_pid.store(0, Ordering::Relaxed);
        return SnapshotOutcome::Failed("stopped".into());
    }
    let healthy = cdp.as_mut().is_some_and(|browser| {
        browser
            .call("Browser.getVersion", json!({}), None, HEALTH_TIMEOUT)
            .is_ok()
    });
    if !healthy {
        if let Some(mut browser) = cdp.take() {
            browser.kill();
        }
        active_pid.store(0, Ordering::Relaxed);
    }
    outcome
}

pub(crate) fn short_failure_reason(reason: String) -> String {
    let t = &crate::i18n::t().chat;
    let known = [
        t.rich_canvas_timeout,
        t.rich_canvas_not_responding,
        t.rich_canvas_crashed,
        t.rich_canvas_failed_generic,
    ];
    if reason == "stopped" || known.contains(&reason.as_str()) {
        return reason;
    }
    tracing::debug!(error = %reason, "canvas snapshot failed");
    t.rich_canvas_failed_generic.to_string()
}

struct FetchDone {
    request_id: String,
    url: String,
    resource_type: String,
    result: Result<CdnResponse, String>,
}

fn run_snapshot_job(
    cdp: &mut Cdp,
    cache: &mut CdnCache,
    html: &str,
    key: SnapshotKey,
    deadline: Instant,
    stopping: &Arc<AtomicBool>,
    fetcher: &Fetcher,
) -> SnapshotOutcome {
    let (fetch_tx, fetch_rx) = mpsc::channel();
    let mut driver = Driver {
        cdp,
        cache,
        html,
        deadline,
        next_ping: Instant::now() + PING_AFTER,
        ping_sent: None,
        responses: HashMap::new(),
        loaded: false,
        failure: None,
        policy: FetchPolicy::new(),
        session_id: None,
        target_id: None,
        browser_context_id: None,
        scale: super::device_scale(key.scale_q),
        stopping: Arc::clone(stopping),
        fetcher: Arc::clone(fetcher),
        fetch_tx,
        fetch_rx,
        active_fetches: 0,
        pending_fetches: VecDeque::new(),
    };
    let outcome = driver.run();
    driver.cleanup();
    match outcome {
        Ok(image) => SnapshotOutcome::Ready(image),
        Err(reason) => SnapshotOutcome::Failed(short_failure_reason(reason)),
    }
}

struct Driver<'a> {
    cdp: &'a mut Cdp,
    cache: &'a mut CdnCache,
    html: &'a str,
    deadline: Instant,
    next_ping: Instant,
    ping_sent: Option<(u64, Instant)>,
    responses: HashMap<u64, Value>,
    loaded: bool,
    failure: Option<String>,
    policy: FetchPolicy,
    session_id: Option<String>,
    target_id: Option<String>,
    browser_context_id: Option<String>,
    scale: f64,
    stopping: Arc<AtomicBool>,
    fetcher: Fetcher,
    fetch_tx: Sender<FetchDone>,
    fetch_rx: Receiver<FetchDone>,
    active_fetches: usize,
    pending_fetches: VecDeque<(String, String, String)>,
}

impl Driver<'_> {
    fn run(&mut self) -> Result<Arc<egui::ColorImage>, String> {
        let context = self.call(
            "Target.createBrowserContext",
            json!({"disposeOnDetach": true}),
            None,
        )?;
        let context_id = context
            .get("browserContextId")
            .and_then(Value::as_str)
            .ok_or_else(|| "no browser context id".to_string())?
            .to_string();
        self.browser_context_id = Some(context_id.clone());

        let target = self.call(
            "Target.createTarget",
            json!({"url": "about:blank", "browserContextId": context_id}),
            None,
        )?;
        let target_id = target
            .get("targetId")
            .and_then(Value::as_str)
            .ok_or_else(|| "no target id".to_string())?
            .to_string();
        self.target_id = Some(target_id.clone());

        let attached = self.call(
            "Target.attachToTarget",
            json!({"targetId": target_id, "flatten": true}),
            None,
        )?;
        let session_id = attached
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| "no session id".to_string())?
            .to_string();
        self.session_id = Some(session_id.clone());
        self.next_ping = Instant::now() + PING_AFTER;

        self.call_page(
            "Browser.setDownloadBehavior",
            json!({"behavior": "deny", "browserContextId": context_id}),
            None,
        )?;
        self.call_page("Page.enable", json!({}), Some(&session_id))?;
        self.call_page(
            "Fetch.enable",
            json!({"patterns": [{"urlPattern": "*"}]}),
            Some(&session_id),
        )?;
        self.call_page(
            "Page.setInterceptFileChooserDialog",
            json!({"enabled": true}),
            Some(&session_id),
        )?;
        self.call_page(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": SNAPSHOT_W,
                "height": SNAPSHOT_H,
                "deviceScaleFactor": self.scale,
                "mobile": false,
            }),
            Some(&session_id),
        )?;

        self.loaded = false;
        let nav = self.call_page(
            "Page.navigate",
            json!({"url": CANVAS_URL}),
            Some(&session_id),
        )?;
        if let Some(error) = nav
            .get("errorText")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            return Err(format!("navigation failed: {error}"));
        }

        while !self.loaded {
            self.tick()?;
            if self.loaded {
                break;
            }
            let wait = self.next_wait();
            self.pump_once(wait)?;
        }

        let settle_end = Instant::now() + SETTLE;
        loop {
            self.tick()?;
            let now = Instant::now();
            if now >= settle_end {
                break;
            }
            let wait = self
                .next_wait()
                .min(settle_end.saturating_duration_since(now))
                .max(Duration::from_millis(1));
            self.pump_once(wait)?;
        }

        let shot = self.call_page(
            "Page.captureScreenshot",
            json!({"format": "png", "fromSurface": true, "captureBeyondViewport": false}),
            Some(&session_id),
        )?;
        let data = shot
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| "screenshot had no data".to_string())?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| format!("screenshot base64: {e}"))?;
        let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
            .map_err(|e| format!("decode screenshot: {e}"))?;
        let rgba = image.to_rgba8();
        let size = [rgba.width() as usize, rgba.height() as usize];
        if size[0] == 0 || size[1] == 0 {
            return Err("empty screenshot".into());
        }
        Ok(Arc::new(egui::ColorImage::from_rgba_unmultiplied(
            size,
            rgba.as_raw(),
        )))
    }

    fn call_page(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<Value, String> {
        self.call(method, params, session)
    }

    fn call(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<Value, String> {
        let id = self.cdp.send(method, params, session)?;
        loop {
            if let Some(response) = self.responses.remove(&id) {
                return parse_response(method, response);
            }
            self.tick()?;
            let wait = self.next_wait();
            self.pump_once(wait)?;
        }
    }

    fn tick(&mut self) -> Result<(), String> {
        if self.stopping.load(Ordering::Relaxed) {
            return Err("stopped".into());
        }
        if let Some(reason) = self.failure.take() {
            return Err(reason);
        }
        let now = Instant::now();
        if now >= self.deadline {
            return Err(crate::i18n::t().chat.rich_canvas_timeout.to_string());
        }
        self.drain_fetches()?;
        if let Some((_, sent)) = self.ping_sent {
            if now.saturating_duration_since(sent) >= PING_AFTER {
                return Err(crate::i18n::t().chat.rich_canvas_not_responding.to_string());
            }
        } else if self.session_id.is_some() && now >= self.next_ping {
            let session = self
                .session_id
                .clone()
                .ok_or_else(|| "no session".to_string())?;
            let id = self.cdp.send(
                "Runtime.evaluate",
                json!({"expression": "1"}),
                Some(&session),
            )?;
            self.ping_sent = Some((id, now));
        }
        Ok(())
    }

    fn next_wait(&self) -> Duration {
        let now = Instant::now();
        let mut wait = self.deadline.saturating_duration_since(now);
        if let Some((_, sent)) = self.ping_sent {
            wait = wait.min(PING_AFTER.saturating_sub(now.saturating_duration_since(sent)));
        } else if self.session_id.is_some() {
            wait = wait.min(self.next_ping.saturating_duration_since(now));
        }
        wait.max(Duration::from_millis(1))
    }

    fn pump_once(&mut self, wait: Duration) -> Result<(), String> {
        let wait = wait.min(POLL_SLICE);
        match self.cdp.poll(wait)? {
            Some(msg) => self.on_message(msg),
            None => Ok(()),
        }
    }

    fn drain_fetches(&mut self) -> Result<(), String> {
        while let Ok(done) = self.fetch_rx.try_recv() {
            self.active_fetches = self.active_fetches.saturating_sub(1);
            if self.stopping.load(Ordering::Relaxed) {
                return Err("stopped".into());
            }
            match done.result {
                Ok(response) => {
                    self.cache.insert(done.url, response.clone());
                    self.fulfill_cdn(&done.request_id, response)?;
                }
                Err(_) => self.fail_request(&done.request_id, &done.resource_type)?,
            }
        }
        self.start_pending_fetches()
    }

    fn start_pending_fetches(&mut self) -> Result<(), String> {
        while self.active_fetches < MAX_CONCURRENT_FETCHES {
            let Some((request_id, url, resource_type)) = self.pending_fetches.pop_front() else {
                break;
            };
            if self.stopping.load(Ordering::Relaxed) {
                return Err("stopped".into());
            }
            if let Some(hit) = self.cache.get(&url) {
                self.fulfill_cdn(&request_id, hit)?;
                continue;
            }
            let fetcher = Arc::clone(&self.fetcher);
            let tx = self.fetch_tx.clone();
            let deadline = self.deadline;
            let stopping = Arc::clone(&self.stopping);
            let url_for_fetch = url.clone();
            let url_for_done = url;
            let request_for_done = request_id.clone();
            let resource_for_done = resource_type.clone();
            let spawned = std::thread::Builder::new()
                .name("canvas-cdn".into())
                .spawn(move || {
                    let result = fetcher(&url_for_fetch, deadline, &stopping);
                    let _ = tx.send(FetchDone {
                        request_id: request_for_done,
                        url: url_for_done,
                        resource_type: resource_for_done,
                        result,
                    });
                });
            match spawned {
                Ok(_) => self.active_fetches += 1,
                Err(_) => self.fail_request(&request_id, &resource_type)?,
            }
        }
        Ok(())
    }

    fn on_message(&mut self, msg: Value) -> Result<(), String> {
        if let Some(id) = msg.get("id").and_then(Value::as_u64) {
            if self.ping_sent.is_some_and(|(ping, _)| ping == id) {
                self.ping_sent = None;
                self.next_ping = Instant::now() + PING_AFTER;
                if msg.get("error").is_some() {
                    self.failure =
                        Some(crate::i18n::t().chat.rich_canvas_not_responding.to_string());
                }
            } else {
                self.responses.insert(id, msg);
            }
            return Ok(());
        }
        let Some(method) = msg.get("method").and_then(Value::as_str) else {
            return Ok(());
        };
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let event_session = msg.get("sessionId").and_then(Value::as_str);
        let page_event = event_session.is_some() && event_session == self.session_id.as_deref();
        match method {
            "Page.loadEventFired" if page_event => self.loaded = true,
            "Page.javascriptDialogOpening" if page_event => {
                if let Some(session) = self.session_id.as_deref() {
                    self.cdp.send(
                        "Page.handleJavaScriptDialog",
                        json!({"accept": false}),
                        Some(session),
                    )?;
                }
            }
            "Fetch.requestPaused" if page_event => self.on_fetch_paused(&params)?,
            "Inspector.targetCrashed" if page_event => {
                self.failure = Some(crate::i18n::t().chat.rich_canvas_crashed.to_string());
            }
            "Target.targetCrashed" => {
                let target = params.get("targetId").and_then(Value::as_str);
                if target.is_some() && target == self.target_id.as_deref() {
                    self.failure = Some(crate::i18n::t().chat.rich_canvas_crashed.to_string());
                }
            }
            "Target.detachedFromTarget" => {
                let session = params.get("sessionId").and_then(Value::as_str);
                let target = params.get("targetId").and_then(Value::as_str);
                let ours = (session.is_some() && session == self.session_id.as_deref())
                    || (target.is_some() && target == self.target_id.as_deref());
                if ours {
                    self.failure = Some("target detached".into());
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn on_fetch_paused(&mut self, params: &Value) -> Result<(), String> {
        let Some(request_id) = params.get("requestId").and_then(Value::as_str) else {
            return Ok(());
        };
        let request = params.get("request").unwrap_or(&Value::Null);
        let url = request.get("url").and_then(Value::as_str).unwrap_or("");
        let method = request.get("method").and_then(Value::as_str).unwrap_or("");
        let resource_type = params
            .get("resourceType")
            .and_then(Value::as_str)
            .unwrap_or("");
        match self.policy.decide(url, method, resource_type) {
            FetchDecision::Document => {
                let body = base64::engine::general_purpose::STANDARD.encode(self.html.as_bytes());
                self.fulfill(
                    request_id,
                    vec![
                        ("Content-Type", "text/html; charset=utf-8".to_string()),
                        ("Content-Security-Policy", CANVAS_CSP.to_string()),
                        ("Permissions-Policy", CANVAS_PERMISSIONS.to_string()),
                    ],
                    body,
                )?;
            }
            FetchDecision::Cdn => {
                if self.stopping.load(Ordering::Relaxed) {
                    return Err("stopped".into());
                }
                if let Some(hit) = self.cache.get(url) {
                    self.fulfill_cdn(request_id, hit)?;
                } else {
                    self.pending_fetches.push_back((
                        request_id.to_string(),
                        url.to_string(),
                        resource_type.to_string(),
                    ));
                    self.start_pending_fetches()?;
                }
            }
            FetchDecision::Block => self.fail_request(request_id, resource_type)?,
        }
        Ok(())
    }

    fn fulfill_cdn(&mut self, request_id: &str, response: CdnResponse) -> Result<(), String> {
        let mut headers = Vec::new();
        if let Some(content_type) = response.content_type {
            headers.push(("Content-Type", content_type));
        }
        headers.push(("Access-Control-Allow-Origin", "*".to_string()));
        let body = base64::engine::general_purpose::STANDARD.encode(&response.body);
        self.fulfill(request_id, headers, body)
    }

    fn fulfill(
        &mut self,
        request_id: &str,
        headers: Vec<(&str, String)>,
        body: String,
    ) -> Result<(), String> {
        let session = self.session_id.as_deref().ok_or("no session")?;
        let headers: Vec<Value> = headers
            .into_iter()
            .map(|(name, value)| json!({"name": name, "value": value}))
            .collect();
        self.cdp.send(
            "Fetch.fulfillRequest",
            json!({
                "requestId": request_id,
                "responseCode": 200,
                "responseHeaders": headers,
                "body": body,
            }),
            Some(session),
        )?;
        Ok(())
    }

    fn fail_request(&mut self, request_id: &str, resource_type: &str) -> Result<(), String> {
        let session = self.session_id.as_deref().ok_or("no session")?;
        let reason = if resource_type == "Document" {
            "Aborted"
        } else {
            "BlockedByClient"
        };
        self.cdp.send(
            "Fetch.failRequest",
            json!({"requestId": request_id, "errorReason": reason}),
            Some(session),
        )?;
        Ok(())
    }

    fn cleanup(&mut self) {
        if let Some(target) = self.target_id.take() {
            let _ = self.cdp.call(
                "Target.closeTarget",
                json!({"targetId": target}),
                None,
                CLEANUP_TIMEOUT,
            );
        }
        if let Some(context) = self.browser_context_id.take() {
            let _ = self.cdp.call(
                "Target.disposeBrowserContext",
                json!({"browserContextId": context}),
                None,
                CLEANUP_TIMEOUT,
            );
        }
    }
}

fn parse_response(method: &str, response: Value) -> Result<Value, String> {
    if let Some(error) = response.get("error") {
        return Err(format!("CDP {method}: {error}"));
    }
    Ok(response.get("result").cloned().unwrap_or(Value::Null))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn cdn_allowlist_is_exact_https_hosts_only() {
        for host in ALLOWED_CDN_HOSTS {
            assert!(allowed_cdn_url(&format!("https://{host}/pkg/module.js")));
        }
        assert!(allowed_cdn_url("https://CDN.JSDELIVR.NET/x.js"));
        for url in [
            "http://cdn.jsdelivr.net/x.js",
            "https://evil.cdn.jsdelivr.net/x.js",
            "https://cdn.jsdelivr.net.evil.com/x.js",
            "https://cdn.jsdelivr.net@evil.com/x.js",
            "https://cdn.jsdelivr.net:444/x.js",
            "https://cdn.jsdelivr.net./x.js",
        ] {
            assert!(!allowed_cdn_url(url), "{url}");
        }
    }

    #[test]
    fn cdn_redirects_are_rechecked_against_the_allowlist() {
        let base = "https://cdn.jsdelivr.net/npm/a/b.js";
        assert_eq!(
            checked_redirect(base, "/npm/c.js").unwrap(),
            "https://cdn.jsdelivr.net/npm/c.js"
        );
        assert_eq!(
            checked_redirect(base, "https://unpkg.com/d.js").unwrap(),
            "https://unpkg.com/d.js"
        );
        assert!(checked_redirect(base, "https://evil.example/d.js").is_err());
        assert!(checked_redirect(base, "http://unpkg.com/d.js").is_err());
        assert!(checked_redirect(base, "//evil.example/d.js").is_err());
    }

    #[test]
    fn fetch_policy_serves_the_document_once_and_blocks_other_documents() {
        let mut policy = FetchPolicy::new();
        assert_eq!(
            policy.decide(CANVAS_URL, "GET", "Document"),
            FetchDecision::Document
        );
        assert_eq!(
            policy.decide(CANVAS_URL, "GET", "Document"),
            FetchDecision::Block,
            "second load of the same URL is blocked"
        );
        assert_eq!(
            policy.decide("https://other.example/", "GET", "Document"),
            FetchDecision::Block
        );
        assert_eq!(
            policy.decide("https://cdn.jsdelivr.net/x.js", "GET", "Document"),
            FetchDecision::Block,
            "an allowlisted host is not a document"
        );
        assert_eq!(
            policy.decide("https://cdn.jsdelivr.net/x.js", "GET", "Script"),
            FetchDecision::Cdn
        );
        assert_eq!(
            policy.decide("https://cdn.jsdelivr.net/x.js", "POST", "XHR"),
            FetchDecision::Block
        );
        assert_eq!(
            policy.decide("https://evil.example/x.js", "GET", "Script"),
            FetchDecision::Block
        );

        let mut capped = FetchPolicy::new();
        for _ in 0..MAX_CDN_REQUESTS {
            assert_eq!(
                capped.decide("https://unpkg.com/a.js", "GET", "Script"),
                FetchDecision::Cdn
            );
        }
        assert_eq!(
            capped.decide("https://unpkg.com/a.js", "GET", "Script"),
            FetchDecision::Block,
            "requests per page are capped"
        );
    }

    #[test]
    fn raw_protocol_errors_become_a_short_generic_reason() {
        let t = &crate::i18n::EN.chat;
        assert_eq!(
            short_failure_reason(format!(
                "CDP Page.navigate: {}",
                serde_json::json!({"code": -1})
            )),
            t.rich_canvas_failed_generic
        );
        assert_eq!(
            short_failure_reason(t.rich_canvas_timeout.to_string()),
            t.rich_canvas_timeout
        );
        assert_eq!(
            short_failure_reason(t.rich_canvas_not_responding.to_string()),
            t.rich_canvas_not_responding
        );
    }

    // ----- Live Chromium integration tests (skipped when Chromium is absent) -----

    fn live_test_lock() -> std::sync::MutexGuard<'static, ()> {
        super::super::live_test_lock()
    }

    fn has_chromium() -> bool {
        std::path::Path::new("/usr/lib/chromium/chromium").is_file()
    }

    fn snapshot_source(
        worker: &Worker,
        source: &str,
        key: SnapshotKey,
    ) -> (SnapshotResult, Duration) {
        let html = super::super::snapshot_html(source, ":root{--xade-bg:#ffffff;}")
            .expect("snapshot html");
        let start = Instant::now();
        worker.queue(SnapshotJob {
            key,
            html,
            wake: egui::Context::default(),
        });
        loop {
            if let Some(result) = worker.take_results().into_iter().next() {
                return (result, start.elapsed());
            }
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "snapshot job did not finish"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn key(source_hash: u64) -> SnapshotKey {
        SnapshotKey {
            source_hash,
            theme_hash: 1,
            scale_q: 100,
        }
    }

    fn pixel_at(image: &egui::ColorImage, x: usize, y: usize) -> [u8; 4] {
        let width = image.resolution()[0];
        let [r, g, b, a] = image.pixels()[y * width + x].to_srgba_unmultiplied();
        [r, g, b, a]
    }

    #[test]
    fn live_popup_and_alert_pages_produce_snapshots() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let mut worker = Worker::spawn().unwrap();
        for (i, source) in [
            r#"<!doctype html><html><body style="background:#123456"><script>window.open('https://example.invalid/');</script></body></html>"#,
            r#"<!doctype html><html><body style="background:#123456"><script>alert('hi');</script><p>ok</p></body></html>"#,
        ]
        .into_iter()
        .enumerate()
        {
            let (result, elapsed) = snapshot_source(&worker, source, key(i as u64 + 1));
            assert!(
                matches!(result.outcome, SnapshotOutcome::Ready(_)),
                "page {i} failed after {elapsed:?}: {}",
                match result.outcome {
                    SnapshotOutcome::Failed(reason) => reason,
                    SnapshotOutcome::Unavailable => "unavailable".into(),
                    SnapshotOutcome::Ready(_) => String::new(),
                }
            );
            let SnapshotOutcome::Ready(image) = result.outcome else {
                unreachable!();
            };
            assert!(image.resolution()[0] >= 640 && image.resolution()[1] >= 400, "{:?}", image.resolution());
            let [r, g, b, _] = pixel_at(&image, 10, 10);
            assert!(
                (i32::from(r) - 0x12).abs() <= 8
                    && (i32::from(g) - 0x34).abs() <= 8
                    && (i32::from(b) - 0x56).abs() <= 8,
                "expected background, got {:?}",
                [r, g, b]
            );
        }
        worker.stop();
    }

    #[test]
    fn live_hung_and_never_finishing_pages_fail_within_deadline() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let mut worker = Worker::spawn().unwrap();
        let (hung, elapsed) = snapshot_source(
            &worker,
            r#"<!doctype html><html><body style="background:#123456"><script>while(true){}</script></body></html>"#,
            key(10),
        );
        assert!(
            matches!(hung.outcome, SnapshotOutcome::Failed(_)),
            "hung page must fail"
        );
        assert!(elapsed < Duration::from_secs(9), "hung took {elapsed:?}");

        let (never, elapsed) = snapshot_source(
            &worker,
            r#"<!doctype html><html><body style="background:#123456"><script>window.stop()</script></body></html>"#,
            key(11),
        );
        assert!(
            matches!(never.outcome, SnapshotOutcome::Failed(_)),
            "never-finishing page must fail: {}",
            match never.outcome {
                SnapshotOutcome::Failed(reason) => reason,
                SnapshotOutcome::Ready(_) => "ready".into(),
                SnapshotOutcome::Unavailable => "unavailable".into(),
            }
        );
        assert!(
            elapsed < Duration::from_secs(12),
            "never-finishing took {elapsed:?}"
        );
        worker.stop();
    }

    #[test]
    fn live_blocked_host_gets_zero_hits_from_every_loader() {
        use std::net::{TcpListener, TcpStream};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as AtomicOrdering};

        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let hit_count = Arc::clone(&hits);
        let stop_flag = Arc::clone(&stop);
        let server = std::thread::spawn(move || {
            while !stop_flag.load(AtomicOrdering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        hit_count.fetch_add(1, AtomicOrdering::SeqCst);
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
                        let mut buf = [0u8; 256];
                        let _ = stream.read(&mut buf);
                        drop::<TcpStream>(stream);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let source = format!(
            r#"<!doctype html><html><body style="background:#123456">
<script>
fetch('http://127.0.0.1:{port}/fetch').catch(()=>0);
const blob = new Blob(["fetch('http://127.0.0.1:{port}/worker').catch(()=>0)"], {{type: 'text/javascript'}});
new Worker(URL.createObjectURL(blob));
</script>
<iframe src="http://127.0.0.1:{port}/iframe"></iframe>
<iframe sandbox="allow-scripts" srcdoc="<script>fetch('http://127.0.0.1:{port}/srcdoc').catch(()=>0);location='http://127.0.0.1:{port}/location'</script>"></iframe>
</body></html>"#
        );
        let mut worker = Worker::spawn().unwrap();
        let (result, _) = snapshot_source(&worker, &source, key(20));
        assert!(
            matches!(result.outcome, SnapshotOutcome::Ready(_)),
            "blocked-page snapshot should still render: {}",
            match result.outcome {
                SnapshotOutcome::Failed(reason) => reason,
                SnapshotOutcome::Ready(_) => "ready".into(),
                SnapshotOutcome::Unavailable => "unavailable".into(),
            }
        );
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(
            hits.load(AtomicOrdering::SeqCst),
            0,
            "blocked host received a connection"
        );
        worker.stop();
        stop.store(true, AtomicOrdering::Relaxed);
        let _ = server.join();
    }

    #[test]
    fn live_slow_cdn_fetch_keeps_the_page_ready() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let fetcher: Fetcher = Arc::new(|url, _deadline, stopping| {
            assert!(allowed_cdn_url(url), "slow fetcher only serves CDN URLs");
            std::thread::sleep(Duration::from_secs(3));
            if stopping.load(Ordering::Relaxed) {
                return Err("stopped".into());
            }
            Ok(CdnResponse {
                body: b"window.__slow = 1;".to_vec(),
                content_type: Some("application/javascript".into()),
            })
        });
        let mut worker = Worker::spawn_with_fetcher(fetcher).unwrap();
        let source = r#"<!doctype html><html><body style="background:#ff0000"><script src="https://cdn.jsdelivr.net/slow.js"></script><script>if (window.__slow === 1) { document.body.style.background = '#00ff00'; }</script></body></html>"#;
        let (result, elapsed) = snapshot_source(&worker, source, key(25));
        assert!(
            elapsed >= Duration::from_secs(3),
            "the slow fetch should have been awaited: {elapsed:?}"
        );
        let SnapshotOutcome::Ready(image) = result.outcome else {
            panic!(
                "slow fetch page should still be ready: {}",
                match result.outcome {
                    SnapshotOutcome::Failed(reason) => reason,
                    SnapshotOutcome::Unavailable => "unavailable".into(),
                    SnapshotOutcome::Ready(_) => unreachable!(),
                }
            );
        };
        let [r, g, b, _] = pixel_at(&image, 10, 10);
        assert!(
            r < 80 && g > 180 && b < 80,
            "slow script did not run after fetch: {:?}",
            [r, g, b]
        );
        worker.stop();
    }

    #[test]
    fn live_stop_returns_promptly_with_queued_hung_jobs() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let mut worker = Worker::spawn().unwrap();
        let html = super::super::snapshot_html(
            r#"<!doctype html><html><body style="background:#123456"><script>while(true){}</script></body></html>"#,
            ":root{}",
        )
        .unwrap();
        for i in 0..5u64 {
            worker.queue(SnapshotJob {
                key: key(70 + i),
                html: html.clone(),
                wake: egui::Context::default(),
            });
        }
        let wait = Instant::now() + Duration::from_secs(3);
        let mut pid = 0;
        while Instant::now() < wait {
            let active = worker.active_pid();
            if active != 0 {
                pid = active;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(pid != 0, "worker started Chromium");
        let start = Instant::now();
        worker.stop();
        let elapsed = start.elapsed();
        assert!(elapsed < Duration::from_secs(4), "stop took {elapsed:?}");
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline && xade_core::proc::pid_alive(pid) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !xade_core::proc::pid_alive(pid),
            "Chromium {pid} left after stop"
        );
    }

    #[test]
    #[ignore = "network: live jsdelivr + esm.sh CDN page"]
    fn live_cdn_three_js_and_esm_sh_page_renders() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let mut worker = Worker::spawn().unwrap();
        let source = r#"<!doctype html><html><head><style>html,body{margin:0;height:100%;background:#ffffff}</style></head><body>
<script src="https://cdn.jsdelivr.net/npm/three@0.160.0/build/three.min.js"></script>
<script type="module">
import clsx from 'https://esm.sh/clsx@2.1.1';
window.__clsx_ok = clsx('cdn', 'ok') === 'cdn ok';
document.body.style.background = window.__clsx_ok ? '#00ff00' : '#ff0000';
const renderer = new THREE.WebGLRenderer({ antialias: false });
renderer.setSize(400, 250);
document.body.appendChild(renderer.domElement);
const scene = new THREE.Scene();
const camera = new THREE.OrthographicCamera(-1, 1, 1, -1, 0.1, 10);
camera.position.z = 1;
const mesh = new THREE.Mesh(new THREE.PlaneGeometry(2, 2), new THREE.MeshBasicMaterial({ color: 0xff0000 }));
scene.add(mesh);
renderer.render(scene, camera);
</script></body></html>"#;
        let (result, elapsed) = snapshot_source(&worker, source, key(90));
        println!("live CDN snapshot took {elapsed:?}");
        let SnapshotOutcome::Ready(image) = result.outcome else {
            panic!(
                "CDN page failed: {}",
                match result.outcome {
                    SnapshotOutcome::Failed(reason) => reason,
                    SnapshotOutcome::Unavailable => "unavailable".into(),
                    SnapshotOutcome::Ready(_) => unreachable!(),
                }
            );
        };
        let [r1, g1, b1, _] = pixel_at(&image, 50, 50);
        assert!(
            r1 > 180 && g1 < 80 && b1 < 80,
            "three.js red frame missing: {:?}",
            [r1, g1, b1]
        );
        let [r2, g2, b2, _] = pixel_at(&image, 700, 450);
        assert!(
            r2 < 80 && g2 > 180 && b2 < 80,
            "esm.sh module missing: {:?}",
            [r2, g2, b2]
        );
        worker.stop();
    }

    #[test]
    fn live_worker_closes_chromium_after_idle() {
        let _guard = live_test_lock();
        if !has_chromium() {
            return;
        }
        let mut worker = Worker::spawn().unwrap();
        let html = super::super::snapshot_html(
            r#"<!doctype html><body style="background:#123456">ok</body>"#,
            ":root{}",
        )
        .unwrap();
        worker.queue(SnapshotJob {
            key: key(30),
            html,
            wake: egui::Context::default(),
        });
        let mut pid = 0;
        let start = Instant::now();
        let mut ready = false;
        while start.elapsed() < Duration::from_secs(15) {
            let active = worker.active_pid();
            if active != 0 {
                pid = active;
            }
            if let Some(result) = worker.take_results().into_iter().next() {
                assert!(matches!(result.outcome, SnapshotOutcome::Ready(_)));
                ready = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ready && pid != 0, "snapshot job ran");
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && worker.active_pid() != 0 {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(worker.active_pid(), 0, "idle Chromium was shut down");
        assert!(
            !xade_core::proc::pid_alive(pid),
            "Chromium {pid} was not reaped"
        );
        worker.stop();
    }
}
