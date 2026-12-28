//! Owns the driver, the single lease and the safety rules, and turns `computer` calls into
//! driver calls.
//!
//! Hard rules: Xade Code's own windows are never a target; one session drives at a time; a stopped
//! session stays stopped until its turn ends; screen contents and typed text are never logged.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use xade_core::{McpSpec, SessionId};

use crate::client::{Client, Reply};
use crate::daemon::{run_bounded, Daemon};
use crate::install::{self, Driver};
use crate::server::Server;
use crate::spawn::{self, Platform};
use crate::tool::{locator, parse_combo, Action, Button, Locator};
use crate::{bridge, takeover, ComputerError};

const MAX_ELEMENTS: u64 = 150;
const SCREENSHOT_MAX_SIDE: u64 = 1280;
const WAIT_MAX_MS: u64 = 5000;
const OTHER_WINDOWS: usize = 8;
const LABEL_MAX: usize = 80;
const VALUE_MAX: usize = 40;
/// Input this recent means the user is at the mouse or keyboard now...
const ACTIVE_INPUT_SECS: f64 = 1.0;
/// ...if it also came this much after our last action or an approval they gave.
const INPUT_SLACK_SECS: f64 = 0.3;
/// WindowServer raises an app asynchronously after `bring_to_front`; poll briefly for it to settle.
const FRONT_SETTLE: Duration = Duration::from_millis(500);
const FRONT_POLL: Duration = Duration::from_millis(25);

const NEEDS_OBSERVE: &str = "no target window: call observe or focus_window first";
const OWN_WINDOW: &str = "refused: that is Xade Code's own window";
/// The only window Xade Code raises above others is the Stop strip.
const UNDER_STRIP: &str =
    "the point is under Xade Code's Stop strip: scroll, or pick another point";
const STOPPED: &str =
    "the user stopped computer control. Do not retry; tell them where you got to.";
const BUSY: &str = "busy: another session is controlling the computer. Try again later.";
const OFF: &str = "Computer Use is turned off for this session.";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ControlMode {
    /// Input goes to the target app without taking focus or the cursor.
    #[default]
    Background,
    /// The real cursor and keyboard, with the target window in front.
    Foreground,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub mode: ControlMode,
    pub allow_screenshots: bool,
}

/// Whether this computer is ready to be controlled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preflight {
    /// Wayland sessions are not supported.
    Wayland,
    NeedsDriver,
    /// The macOS permissions of the driver app; always granted elsewhere.
    Ready {
        accessibility: bool,
        screen_recording: bool,
    },
}

/// Who is driving the computer now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activity {
    pub session: SessionId,
    /// The app being controlled, once one is chosen.
    pub app: Option<String>,
    pub mode: ControlMode,
}

type Listener = Arc<dyn Fn() + Send + Sync>;

/// What the controller asks of the machine; tests replace it.
pub struct Host {
    pub platform: Platform,
    /// The processes whose windows are Xade Code's. Not what Xade Code starts: an app the agent runs from
    /// its shell is a fair target.
    pub own_pids: Box<dyn Fn() -> Vec<u32> + Send + Sync>,
    pub idle_seconds: Box<dyn Fn() -> Option<f64> + Send + Sync>,
}

impl Default for Host {
    fn default() -> Self {
        Host {
            platform: Platform::current(),
            own_pids: Box::new(|| vec![std::process::id()]),
            idle_seconds: Box::new(takeover::seconds_since_input),
        }
    }
}

#[derive(Debug, Clone)]
struct Window {
    pid: u32,
    id: u64,
    app: String,
    title: String,
    /// x, y, width, height in screen points.
    bounds: [f64; 4],
    layer: i64,
    z: i64,
    on_screen: bool,
}

impl Window {
    fn parse(v: &Value) -> Option<Window> {
        let bounds = &v["bounds"];
        let side = |name: &str| bounds[name].as_f64().unwrap_or(0.0);
        Some(Window {
            pid: u32::try_from(v["pid"].as_u64()?).ok()?,
            id: v["window_id"].as_u64()?,
            app: v["app_name"].as_str().unwrap_or_default().to_string(),
            title: v["title"].as_str().unwrap_or_default().to_string(),
            bounds: [side("x"), side("y"), side("width"), side("height")],
            layer: v["layer"].as_i64().unwrap_or(0),
            z: v["z_index"].as_i64().unwrap_or(0),
            on_screen: v["is_on_screen"].as_bool().unwrap_or(true),
        })
    }

    fn name(&self) -> String {
        if self.title.is_empty() {
            self.app.clone()
        } else {
            format!("{} — {}", self.app, clip(&self.title, LABEL_MAX))
        }
    }

    fn contains(&self, (px, py): (f64, f64)) -> bool {
        let [x, y, w, h] = self.bounds;
        px >= x && py >= y && px < x + w && py < y + h
    }
}

#[derive(Debug, Clone)]
struct Mark {
    token: String,
    secure: bool,
    /// Screen points.
    frame: Option<[f64; 4]>,
}

/// The pixel space of a window's screenshot.
#[derive(Debug, Clone, Copy)]
struct Capture {
    window: u64,
    width: f64,
    height: f64,
    /// The window on screen when captured, in points.
    bounds: [f64; 4],
}

impl Capture {
    fn parse(window: u64, structured: &Value) -> Option<Capture> {
        let bounds = &structured["window_bounds"];
        Some(Capture {
            window,
            width: structured["screenshot_width"].as_f64()?,
            height: structured["screenshot_height"].as_f64()?,
            bounds: [
                bounds["x"].as_f64()?,
                bounds["y"].as_f64()?,
                bounds["width"].as_f64()?,
                bounds["height"].as_f64()?,
            ],
        })
    }

    fn to_screen(self, (x, y): (f64, f64)) -> (f64, f64) {
        let [left, top, width, _] = self.bounds;
        let scale = width / self.width;
        (left + x * scale, top + y * scale)
    }

    fn to_pixels(self, (x, y): (f64, f64)) -> (f64, f64) {
        let [left, top, width, _] = self.bounds;
        let scale = self.width / width;
        (((x - left) * scale).round(), ((y - top) * scale).round())
    }
}

#[derive(Default)]
struct Session {
    token: String,
    settings: Option<Settings>,
    /// `(pid, window_id)`, kept across turns.
    target: Option<(u32, u64)>,
    target_app: Option<String>,
}

/// Held by one session from its first call until its turn ends.
struct Lease {
    session: SessionId,
    marks: HashMap<u64, Mark>,
    capture: Option<Capture>,
    cancel: Arc<AtomicBool>,
}

struct State {
    sessions: HashMap<SessionId, Session>,
    lease: Option<Lease>,
    stopped: HashSet<SessionId>,
    /// Our last foreground action, or input from the user that was meant for Xade Code.
    baseline: Instant,
}

struct Connection {
    // Dropped first: the client goes before its daemon.
    client: Client,
    _daemon: Daemon,
}

pub(crate) struct Shared {
    data_dir: PathBuf,
    driver: Option<Driver>,
    host: Host,
    state: Mutex<State>,
    connection: Mutex<Option<Connection>>,
    server: Mutex<Option<Server>>,
    /// One download at a time: they share their files.
    installing: Mutex<()>,
    /// Told when `activity` changes; never called with `state` locked.
    listener: Mutex<Option<Listener>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone)]
pub struct ComputerController(Arc<Shared>);

impl ComputerController {
    /// Starts nothing: the driver runs from the first `enable`.
    pub fn new(data_dir: &Path) -> Self {
        Self::with(data_dir, None, Host::default())
    }

    /// Like `new`, with a driver and a machine of the caller's choosing.
    pub fn with(data_dir: &Path, driver: Option<Driver>, host: Host) -> Self {
        ComputerController(Arc::new(Shared {
            data_dir: data_dir.to_path_buf(),
            driver,
            host,
            state: Mutex::new(State {
                sessions: HashMap::new(),
                lease: None,
                stopped: HashSet::new(),
                baseline: Instant::now(),
            }),
            connection: Mutex::new(None),
            server: Mutex::new(None),
            installing: Mutex::new(()),
            listener: Mutex::new(None),
        }))
    }

    pub fn driver(&self) -> Option<Driver> {
        self.0.driver()
    }

    /// Calls `listener`, from any thread, whenever `activity` may have changed.
    pub fn on_change(&self, listener: impl Fn() + Send + Sync + 'static) {
        *lock(&self.0.listener) = Some(Arc::new(listener));
    }

    pub fn activity(&self) -> Option<Activity> {
        let state = lock(&self.0.state);
        let session = state.lease.as_ref()?.session;
        let entry = state.sessions.get(&session)?;
        Some(Activity {
            session,
            app: entry.target_app.clone(),
            mode: entry.settings?.mode,
        })
    }

    /// Downloads the pinned driver. `progress` gets `(bytes so far, total)`.
    pub fn install(
        &self,
        progress: &mut dyn FnMut(u64, u64),
        cancel: &AtomicBool,
    ) -> Result<(), ComputerError> {
        if self.0.driver.is_none() {
            let _one = lock(&self.0.installing);
            install::install(&self.0.data_dir, progress, cancel)?;
        }
        Ok(())
    }

    pub fn preflight(&self) -> Result<Preflight, ComputerError> {
        let var = |name| std::env::var(name).unwrap_or_default();
        if self.0.host.platform == Platform::Linux
            && (!var("WAYLAND_DISPLAY").is_empty() || var("XDG_SESSION_TYPE") == "wayland")
        {
            return Ok(Preflight::Wayland);
        }
        let Some(driver) = self.0.driver() else {
            return Ok(Preflight::NeedsDriver);
        };
        let (accessibility, screen_recording) = match &driver.app {
            Some(app) => ask_permissions(app, false)?,
            None => (true, true),
        };
        // A running daemon remembers what it was refused: let the next call start a new one.
        let idle = lock(&self.0.state).lease.is_none();
        if idle {
            if let Ok(mut connection) = self.0.connection.try_lock() {
                connection.take();
            }
        }
        Ok(Preflight::Ready {
            accessibility,
            screen_recording,
        })
    }

    /// Raises the system prompt for a missing permission, so the driver app is listed in System
    /// Settings, and opens the matching pane.
    pub fn request_permissions(&self) -> Result<(), ComputerError> {
        let Some(app) = self.0.driver().and_then(|d| d.app) else {
            return Ok(());
        };
        let (accessibility, _) = ask_permissions(&app, true)?;
        let pane = if accessibility {
            "Privacy_ScreenCapture"
        } else {
            "Privacy_Accessibility"
        };
        std::process::Command::new("/usr/bin/open")
            .arg(format!(
                "x-apple.systempreferences:com.apple.preference.security?{pane}"
            ))
            .status()
            .map_err(|e| ComputerError::io("opening System Settings", e))?;
        Ok(())
    }

    /// Turns Computer Use on for a session and returns what its provider process needs. The same
    /// session gets the same answer, so enabling it again needs no new process.
    pub fn enable(&self, session: SessionId, settings: Settings) -> Result<McpSpec, ComputerError> {
        let port = self.0.server_port()?;
        self.0.connect(&mut lock(&self.0.connection))?;
        let command =
            std::env::current_exe().map_err(|e| ComputerError::io("finding Xade Code", e))?;
        let mut state = lock(&self.0.state);
        let entry = state.sessions.entry(session).or_default();
        if entry.token.is_empty() {
            entry.token = uuid::Uuid::new_v4().simple().to_string();
        }
        entry.settings = Some(settings);
        Ok(McpSpec {
            name: xade_core::computer::SERVER_NAME.to_string(),
            command,
            args: vec![bridge::FLAG.to_string()],
            env: vec![
                (bridge::PORT_VAR.to_string(), port.to_string()),
                (bridge::TOKEN_VAR.to_string(), entry.token.clone()),
                (bridge::SESSION_VAR.to_string(), session.0.to_string()),
            ],
        })
    }

    pub fn settings(&self, session: SessionId) -> Option<Settings> {
        lock(&self.0.state).sessions.get(&session)?.settings
    }

    /// Changes an enabled session's settings, from its next call.
    pub fn update(&self, session: SessionId, settings: Settings) {
        if let Some(entry) = lock(&self.0.state).sessions.get_mut(&session) {
            if entry.settings.is_some() {
                entry.settings = Some(settings);
            }
        }
    }

    /// Takes effect at once: the process keeps the tool, which now refuses.
    pub fn disable(&self, session: SessionId) {
        {
            let mut state = lock(&self.0.state);
            if let Some(entry) = state.sessions.get_mut(&session) {
                entry.settings = None;
            }
            release(&mut state, session);
        }
        self.0.changed();
    }

    /// The session closed.
    pub fn forget(&self, session: SessionId) {
        {
            let mut state = lock(&self.0.state);
            release(&mut state, session);
            state.sessions.remove(&session);
            state.stopped.remove(&session);
        }
        self.0.changed();
    }

    /// The session's turn ended: the lease is free, and a stop no longer applies.
    pub fn turn_ended(&self, session: SessionId) {
        {
            let mut state = lock(&self.0.state);
            release(&mut state, session);
            state.stopped.remove(&session);
        }
        self.0.changed();
    }

    pub fn holder(&self) -> Option<SessionId> {
        lock(&self.0.state).lease.as_ref().map(|l| l.session)
    }

    /// The emergency stop. Returns the session to interrupt.
    pub fn stop(&self) -> Option<SessionId> {
        let session = {
            let mut state = lock(&self.0.state);
            let session = state.lease.as_ref()?.session;
            release(&mut state, session);
            state.stopped.insert(session);
            session
        };
        self.0.changed();
        Some(session)
    }

    /// The user used Xade Code itself (answered an approval): that input is not a takeover.
    pub fn expect_input(&self) {
        lock(&self.0.state).baseline = Instant::now();
    }

    /// Stops the driver and the listener.
    pub fn shutdown(&self) {
        self.stop();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match self.0.connection.try_lock() {
                Ok(mut connection) => {
                    connection.take();
                    break;
                }
                Err(TryLockError::Poisoned(e)) => {
                    e.into_inner().take();
                    break;
                }
                // A daemon still starting ends with this process anyway.
                Err(TryLockError::WouldBlock) if Instant::now() >= deadline => break,
                Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        lock(&self.0.server).take();
    }

    /// One `computer` call, as an MCP tool result: what a bridge forwards.
    pub fn call(&self, session: SessionId, arguments: &Value) -> Value {
        self.0.call(session, arguments)
    }
}

fn release(state: &mut State, session: SessionId) {
    if state.lease.as_ref().is_some_and(|l| l.session == session) {
        if let Some(lease) = state.lease.take() {
            lease.cancel.store(true, Ordering::SeqCst);
        }
    }
}

/// Asks a fresh instance of the driver app for `(accessibility, screen recording)`.
fn ask_permissions(app: &Path, prompt: bool) -> Result<(bool, bool), ComputerError> {
    install::verify_signature(app)?;
    let io = |e| ComputerError::io("checking permissions", e);
    // The app only accepts a result file of this name in the temp folder, already there.
    let result = std::env::temp_dir().join(format!(
        "cua-driver-permissions-{}.json",
        uuid::Uuid::new_v4().simple()
    ));
    let mut create = std::fs::OpenOptions::new();
    create.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        create.mode(0o600);
    }
    create.open(&result).map_err(io)?;
    let ran = run_bounded(
        &spawn::permissions(app, &result, prompt),
        Duration::from_secs(30),
    );
    let report = std::fs::read(&result);
    let _ = std::fs::remove_file(&result);
    if !ran {
        return Err(ComputerError::Driver(
            "the driver app did not report its permissions".into(),
        ));
    }
    let report: Value = serde_json::from_slice(&report.map_err(io)?)
        .map_err(|e| ComputerError::Driver(e.to_string()))?;
    let granted = |name: &str| report["structuredContent"][name].as_bool().unwrap_or(false);
    Ok((granted("accessibility"), granted("screen_recording")))
}

fn text(text: impl Into<String>) -> Value {
    json!({"type": "text", "text": text.into()})
}

fn clip(s: &str, max: usize) -> String {
    let one_line = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= max {
        return one_line;
    }
    let mut cut: String = one_line.chars().take(max - 1).collect();
    cut.push('…');
    cut
}

/// Human-readable name for a macOS/UIA accessibility subrole (e.g. `AXCloseButton` -> `close`,
/// `AXFullScreenButton` -> `full screen`).
fn subrole_name(subrole: &str) -> String {
    let trimmed = subrole.strip_prefix("AX").unwrap_or(subrole);
    let trimmed = trimmed.strip_suffix("Button").unwrap_or(trimmed);
    let mut out = String::new();
    for ch in trimmed.chars() {
        if ch.is_uppercase() && !out.is_empty() {
            out.push(' ');
        }
        out.extend(ch.to_lowercase());
    }
    out
}

/// An element row (`[12] button "Save"`) and its mark.
fn element(v: &Value) -> Option<(u64, Mark, String)> {
    let index = v["element_index"].as_u64()?;
    let field = |name: &str| v[name].as_str().unwrap_or_default();
    let (role, subrole) = (field("role"), field("subrole"));
    // macOS, Windows and Linux names of a password field.
    let secure = [role, subrole].iter().any(|r| {
        let r = r.to_ascii_lowercase();
        r.contains("securetextfield") || r.contains("password")
    });
    let role = if secure {
        "password field".to_string()
    } else {
        role.strip_prefix("AX").unwrap_or(role).to_lowercase()
    };
    // A password's label must not fall back to its value.
    let label = if secure {
        ["title", "description", "placeholder"]
            .into_iter()
            .map(field)
            .find(|s| !s.is_empty())
            .unwrap_or_default()
    } else {
        field("label")
    };
    if !secure && label.starts_with("_NS:") {
        return None;
    }
    let mut row = if !secure && label.is_empty() && !subrole.is_empty() {
        format!("[{index}] {role} ({})", subrole_name(subrole))
    } else {
        format!("[{index}] {role} \"{}\"", clip(label, LABEL_MAX))
    };
    let value = field("value");
    if !secure && !value.is_empty() && value != label {
        row.push_str(&format!(" = \"{}\"", clip(value, VALUE_MAX)));
    }
    if v["enabled"] == false {
        row.push_str(" (disabled)");
    }
    let frame = &v["frame"];
    let side = |name: &str| frame[name].as_f64();
    let mark = Mark {
        token: field("element_token").to_string(),
        secure,
        frame: (|| Some([side("x")?, side("y")?, side("w")?, side("h")?]))(),
    };
    Some((index, mark, row))
}

/// The driver refused before sending anything, so trying another way cannot repeat input.
fn nothing_dispatched(reply: &Reply) -> bool {
    let s = &reply.structured;
    let code = s["code"].as_str().or_else(|| s["refusal"]["code"].as_str());
    match code {
        Some("stale_element_token") => false,
        Some("background_unavailable") => true,
        _ => s["effect"] == "refused",
    }
}

impl Shared {
    fn driver(&self) -> Option<Driver> {
        self.driver
            .clone()
            .or_else(|| install::installed(&self.data_dir))
    }

    fn server_port(self: &Arc<Self>) -> Result<u16, ComputerError> {
        let mut server = lock(&self.server);
        if let Some(server) = server.as_ref() {
            return Ok(server.port);
        }
        let started = Server::start(Arc::downgrade(self))?;
        let port = started.port;
        *server = Some(started);
        Ok(port)
    }

    fn changed(&self) {
        let listener = lock(&self.listener).clone();
        if let Some(listener) = listener {
            listener();
        }
    }

    pub(crate) fn authorized(&self, session: SessionId, token: &str) -> bool {
        lock(&self.state)
            .sessions
            .get(&session)
            .is_some_and(|s| !s.token.is_empty() && s.token == token)
    }

    fn connect<'a>(
        &self,
        slot: &'a mut Option<Connection>,
    ) -> Result<&'a mut Connection, ComputerError> {
        if slot.as_ref().is_some_and(|c| c.client.is_dead()) {
            slot.take();
        }
        if let Some(connection) = slot {
            return Ok(connection);
        }
        let driver = self.driver().ok_or(ComputerError::NotInstalled)?;
        let platform = self.host.platform;
        let daemon = Daemon::start(platform, &driver)?;
        let client = Client::start(&spawn::mcp(platform, &driver, &daemon.socket))?;
        Ok(slot.insert(Connection {
            client,
            _daemon: daemon,
        }))
    }

    /// Takes (or keeps) the lease for a call.
    fn claim(&self, session: SessionId) -> Result<(Settings, Arc<AtomicBool>), String> {
        let mut state = lock(&self.state);
        let settings = state.sessions.get(&session).and_then(|s| s.settings);
        let settings = settings.ok_or(OFF)?;
        if state.stopped.contains(&session) {
            return Err(STOPPED.into());
        }
        match &state.lease {
            Some(lease) if lease.session != session => Err(BUSY.into()),
            Some(lease) => Ok((settings, lease.cancel.clone())),
            None => {
                let cancel = Arc::new(AtomicBool::new(false));
                state.baseline = Instant::now();
                state.lease = Some(Lease {
                    session,
                    marks: HashMap::new(),
                    capture: None,
                    cancel: cancel.clone(),
                });
                Ok((settings, cancel))
            }
        }
    }

    pub(crate) fn call(&self, session: SessionId, arguments: &Value) -> Value {
        match self.try_call(session, arguments) {
            Ok(content) => json!({"content": content}),
            Err(message) => json!({"content": [text(message)], "isError": true}),
        }
    }

    fn try_call(&self, session: SessionId, arguments: &Value) -> Result<Vec<Value>, String> {
        // The parse error can quote the arguments, which may hold typed text.
        let action: Action = serde_json::from_value(arguments.clone())
            .map_err(|_| "invalid arguments for the computer tool".to_string())?;
        let (settings, cancel) = self.claim(session)?;
        self.changed();
        if let Action::Wait { ms } = action {
            return wait(ms, &cancel);
        }
        let mut slot = lock(&self.connection);
        // Stopped while waiting for the driver.
        if cancel.load(Ordering::SeqCst) {
            return Err(STOPPED.into());
        }
        let connection = self.connect(&mut slot).map_err(|e| e.to_string())?;
        let mut own: HashSet<u32> = (self.host.own_pids)().into_iter().collect();
        own.insert(std::process::id());
        Run {
            shared: self,
            client: &mut connection.client,
            session,
            settings,
            cancel,
            own,
        }
        .run(action)
    }
}

fn wait(ms: u64, cancel: &AtomicBool) -> Result<Vec<Value>, String> {
    let ms = ms.min(WAIT_MAX_MS);
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        if cancel.load(Ordering::SeqCst) {
            return Err(STOPPED.into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(vec![text(format!("ok; waited {ms} ms"))])
}

/// One call being carried out.
struct Run<'a> {
    shared: &'a Shared,
    client: &'a mut Client,
    session: SessionId,
    settings: Settings,
    cancel: Arc<AtomicBool>,
    own: HashSet<u32>,
}

impl Run<'_> {
    fn run(mut self, action: Action) -> Result<Vec<Value>, String> {
        match action {
            Action::Observe { screenshot, app } => self.observe(screenshot, app.as_deref()),
            Action::FocusWindow { app, title } => self.focus(app.as_deref(), title.as_deref()),
            Action::Click {
                mark,
                x,
                y,
                button,
                double,
            } => {
                let at = locator(mark, x, y)?.ok_or("click needs a mark, or x and y")?;
                self.click(at, button, double)
            }
            Action::Drag {
                from_mark,
                from_x,
                from_y,
                to_mark,
                to_x,
                to_y,
            } => {
                let from = locator(from_mark, from_x, from_y)?.ok_or("drag needs a start")?;
                let to = locator(to_mark, to_x, to_y)?.ok_or("drag needs an end")?;
                self.drag(from, to)
            }
            Action::Scroll { mark, x, y, dx, dy } => self.scroll(locator(mark, x, y)?, dx, dy),
            Action::Type { text, mark } => self.type_text(&text, mark),
            Action::Key { combo } => self.key(&combo),
            Action::Wait { ms } => wait(ms, &self.cancel),
        }
    }

    fn driver(&mut self, tool: &str, arguments: Value) -> Result<Reply, String> {
        if self.cancel.load(Ordering::SeqCst) {
            return Err(STOPPED.into());
        }
        self.client
            .call(tool, arguments, &self.cancel)
            .map_err(|e| match e {
                ComputerError::Cancelled => STOPPED.into(),
                e => e.to_string(),
            })
    }

    /// The lease, unless it was taken away while this call ran.
    fn lease<T>(&self, f: impl FnOnce(&mut Lease) -> T) -> Result<T, String> {
        match lock(&self.shared.state).lease.as_mut() {
            Some(lease) if lease.session == self.session => Ok(f(lease)),
            _ => Err(STOPPED.into()),
        }
    }

    fn is_own(&self, w: &Window) -> bool {
        // A second Xade Code is just as off limits.
        self.own.contains(&w.pid) || w.app.eq_ignore_ascii_case("xade")
    }

    fn list(&mut self, arguments: Value) -> Result<Vec<Window>, String> {
        let reply = self.driver("list_windows", arguments)?;
        if reply.is_error {
            return Err(format!("could not list windows: {}", reply.text));
        }
        let windows = reply.structured["windows"]
            .as_array()
            .ok_or("the driver listed no windows")?;
        Ok(windows.iter().filter_map(Window::parse).collect())
    }

    /// Ordinary windows of other apps, front first.
    fn others(&mut self) -> Result<Vec<Window>, String> {
        let mut windows = self.list(json!({}))?;
        windows.retain(|w| w.layer == 0 && !self.is_own(w));
        windows.sort_by_key(|w| (!w.on_screen, -w.z));
        Ok(windows)
    }

    fn stored_target(&self) -> Option<(u32, u64)> {
        lock(&self.shared.state).sessions.get(&self.session)?.target
    }

    fn set_target(&self, window: &Window) -> Result<(), String> {
        let key = (window.pid, window.id);
        let changed = self.stored_target() != Some(key);
        if let Some(session) = lock(&self.shared.state).sessions.get_mut(&self.session) {
            session.target = Some(key);
            session.target_app = Some(window.app.clone());
        }
        self.shared.changed();
        self.lease(|lease| {
            if changed {
                lease.marks.clear();
                lease.capture = None;
            }
        })
    }

    /// The target window as it is now, never one of Xade Code's.
    fn target(&mut self) -> Result<Window, String> {
        let (pid, id) = self.stored_target().ok_or(NEEDS_OBSERVE)?;
        let window = self
            .list(json!({}))?
            .into_iter()
            .find(|w| w.pid == pid && w.id == id)
            .ok_or("the target window is gone: call observe")?;
        if self.is_own(&window) {
            return Err(OWN_WINDOW.into());
        }
        Ok(window)
    }

    fn observe(&mut self, screenshot: bool, app: Option<&str>) -> Result<Vec<Value>, String> {
        let windows = self.others()?;
        let matches = |w: &Window, app: &str| w.app.to_lowercase().contains(&app.to_lowercase());
        let current = self.stored_target();
        let target = match app {
            Some(app) => windows.iter().find(|w| matches(w, app)),
            None => windows
                .iter()
                .find(|w| current == Some((w.pid, w.id)))
                .or_else(|| windows.iter().find(|w| w.on_screen)),
        };
        let target = target.cloned().ok_or_else(|| match app {
            Some(app) => format!("no window of an app matching \"{app}\""),
            None => "no window to observe".to_string(),
        })?;
        self.set_target(&target)?;

        let with_image = screenshot && self.settings.allow_screenshots;
        let mut arguments = json!({
            "pid": target.pid,
            "window_id": target.id,
            "tree_format": "elements",
            "max_elements": MAX_ELEMENTS,
            "timeout_ms": 3000,
            "include_screenshot": with_image,
        });
        if with_image {
            arguments["max_image_dimension"] = json!(SCREENSHOT_MAX_SIDE);
        }
        let reply = self.driver("get_window_state", arguments)?;
        if reply.is_error {
            return Err(format!("could not read the window: {}", reply.text));
        }
        let s = &reply.structured;

        let mut out = format!("Target: {}\n", target.name());
        let rest: Vec<String> = windows
            .iter()
            .filter(|w| w.on_screen && w.id != target.id)
            .take(OTHER_WINDOWS)
            .map(Window::name)
            .collect();
        if !rest.is_empty() {
            out.push_str(&format!("Other windows: {}\n", rest.join("; ")));
        }
        let mut marks = HashMap::new();
        for (index, mark, row) in s["elements"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(element)
        {
            marks.insert(index, mark);
            out.push_str(&row);
            out.push('\n');
        }
        if marks.is_empty() {
            out.push_str("(no elements: use a screenshot)\n");
        }
        if s["truncated"] == true {
            out.push_str("(list truncated: only part of the window was read)\n");
        }
        if let Some(reason) = s["degraded_reason"].as_str() {
            out.push_str(&format!("(degraded: {reason})\n"));
        }

        let capture = Capture::parse(target.id, s).filter(|_| reply.image.is_some() && with_image);
        let mut image = None;
        if let Some(capture) = capture {
            out.push_str(&format!(
                "[screenshot {}x{}]\n",
                capture.width, capture.height
            ));
            image = reply.image;
        } else if with_image {
            out.push_str("(the screenshot could not be taken)\n");
        } else if screenshot {
            out.push_str("(screenshots are off for this session: use marks)\n");
        }
        self.lease(|lease| {
            lease.marks = marks;
            if capture.is_some() {
                lease.capture = capture;
            }
        })?;
        let mut content = vec![text(out.trim_end())];
        content.extend(image);
        Ok(content)
    }

    fn focus(&mut self, app: Option<&str>, title: Option<&str>) -> Result<Vec<Value>, String> {
        if app.is_none() && title.is_none() {
            return Err("focus_window needs an app or a title".into());
        }
        let has = |value: &str, part: Option<&str>| {
            part.is_none_or(|p| value.to_lowercase().contains(&p.to_lowercase()))
        };
        let window = self
            .others()?
            .into_iter()
            .find(|w| has(&w.app, app) && has(&w.title, title))
            .ok_or("no matching window (Xade Code's own windows cannot be controlled)")?;
        self.set_target(&window)?;
        if self.settings.mode == ControlMode::Foreground {
            self.bring_to_front(&window)?;
        }
        Ok(vec![text(format!("ok; target={}", window.name()))])
    }

    fn bring_to_front(&mut self, window: &Window) -> Result<(), String> {
        let reply = self.driver(
            "bring_to_front",
            json!({"pid": window.pid, "window_id": window.id}),
        )?;
        if reply.is_error {
            return Err(format!(
                "could not bring the window forward: {}",
                reply.text
            ));
        }
        Ok(())
    }

    fn front(&mut self) -> Result<Option<Window>, String> {
        let windows = self.list(json!({}))?;
        Ok(windows
            .into_iter()
            .filter(|w| w.layer == 0 && w.on_screen)
            .max_by_key(|w| w.z))
    }

    /// Before real input: the keyboard must not be Xade Code's, nor the point under a Xade Code window.
    fn guard_foreground(&mut self, window: &Window, at: &[(f64, f64)]) -> Result<(), String> {
        if self.front()?.is_some_and(|w| self.is_own(&w)) {
            // The user is looking at Xade Code (an approval, say): put the target forward and wait
            // briefly for the window manager to finish raising it before checking again.
            self.bring_to_front(window)?;
            let deadline = Instant::now() + FRONT_SETTLE;
            while self.front()?.is_some_and(|w| self.is_own(&w)) {
                if Instant::now() >= deadline {
                    return Err("refused: Xade Code is the front window".into());
                }
                std::thread::sleep(FRONT_POLL);
            }
        }
        if at.is_empty() {
            return Ok(());
        }
        // Only raised windows (above the ordinary ones) can cover the target once it is forward.
        let xade = std::process::id();
        let covered = self
            .list(json!({"pid": xade}))?
            .iter()
            .filter(|w| w.layer > window.layer && w.on_screen)
            .any(|w| at.iter().any(|point| w.contains(*point)));
        if covered {
            return Err(UNDER_STRIP.into());
        }
        Ok(())
    }

    fn user_is_active(&self) -> bool {
        let since = lock(&self.shared.state).baseline.elapsed().as_secs_f64();
        (self.shared.host.idle_seconds)()
            .is_some_and(|idle| idle < ACTIVE_INPUT_SECS && since > idle + INPUT_SLACK_SECS)
    }

    /// Sends one input action: in the session's mode, and on macOS once more with the real
    /// cursor when the driver could not do it in the background. True after that fallback.
    fn dispatch(
        &mut self,
        tool: &str,
        window: &Window,
        at: &[(f64, f64)],
        arguments: &dyn Fn(bool) -> Value,
    ) -> Result<bool, String> {
        let foreground = self.settings.mode == ControlMode::Foreground;
        if foreground {
            if self.user_is_active() {
                // Their mouse and keyboard: this session is done until its turn ends.
                {
                    let mut state = lock(&self.shared.state);
                    release(&mut state, self.session);
                    state.stopped.insert(self.session);
                }
                self.shared.changed();
                return Err(STOPPED.into());
            }
            self.guard_foreground(window, at)?;
        }
        let with_mode = |foreground: bool| {
            let mut a = arguments(foreground);
            a["delivery_mode"] = json!(if foreground {
                "foreground"
            } else {
                "background"
            });
            a
        };
        let mut reply = self.driver(tool, with_mode(foreground))?;
        let mut fell_back = false;
        if reply.is_error
            && !foreground
            && self.shared.host.platform == Platform::MacOs
            && nothing_dispatched(&reply)
        {
            if self.user_is_active() {
                return Err(
                    "this needs the real cursor and the user is using it: try again shortly".into(),
                );
            }
            self.guard_foreground(window, at)?;
            reply = self.driver(tool, with_mode(true))?;
            fell_back = true;
        }
        if reply.is_error {
            let code = reply.structured["code"]
                .as_str()
                .or_else(|| reply.structured["refusal"]["code"].as_str());
            // A typing error may quote the text.
            let detail = match (tool, code) {
                ("type_text", code) => code.unwrap_or("refused").to_string(),
                _ => reply.text,
            };
            return Err(format!("{tool} failed: {detail}"));
        }
        if foreground || fell_back {
            self.input_sent();
        }
        Ok(fell_back)
    }

    fn input_sent(&self) {
        lock(&self.shared.state).baseline = Instant::now();
    }

    /// The one-line answer to an input action. Marks are stale from here on.
    fn done(
        &mut self,
        window: &Window,
        fell_back: bool,
        detail: &str,
    ) -> Result<Vec<Value>, String> {
        self.lease(|lease| lease.marks.clear())?;
        // The action may have renamed or closed the window.
        let focus = self.list(json!({})).ok().and_then(|windows| {
            let same = windows.iter().find(|w| w.id == window.id);
            same.map(Window::name)
        });
        let focus = focus.unwrap_or_else(|| window.app.clone());
        let mut line = format!("ok; {detail}focus={focus}; marks stale");
        if fell_back {
            line.push_str("; background delivery failed, used the real cursor");
        }
        Ok(vec![text(line)])
    }

    fn mark(&self, index: u64) -> Result<Mark, String> {
        self.lease(|lease| lease.marks.get(&index).cloned())?
            .ok_or_else(|| format!("unknown or stale mark {index}: call observe"))
    }

    /// The screenshot the model's `x,y` refer to.
    fn capture_for(&self, window: &Window, point: (f64, f64)) -> Result<Capture, String> {
        if !self.settings.allow_screenshots {
            return Err("screenshots are off for this session: use a mark".into());
        }
        let capture = self
            .lease(|lease| lease.capture)?
            .filter(|c| c.window == window.id)
            .ok_or("no screenshot of this window yet: observe with screenshot true")?;
        let (x, y) = point;
        if !(0.0..capture.width).contains(&x) || !(0.0..capture.height).contains(&y) {
            return Err(format!(
                "x,y is outside the {}x{} screenshot",
                capture.width, capture.height
            ));
        }
        Ok(capture)
    }

    /// A locator as driver arguments, and its screen point when it has one.
    fn aim(&self, window: &Window, at: Locator) -> Result<(Value, Option<(f64, f64)>), String> {
        match at {
            Locator::Mark(index) => Ok((json!({"element_token": self.mark(index)?.token}), None)),
            Locator::Point(x, y) => {
                let capture = self.capture_for(window, (x, y))?;
                Ok((json!({"x": x, "y": y}), Some(capture.to_screen((x, y)))))
            }
        }
    }

    fn click(&mut self, at: Locator, button: Button, double: bool) -> Result<Vec<Value>, String> {
        if double && button != Button::Left {
            return Err("only the left button double-clicks".into());
        }
        let window = self.target()?;
        let (aim, point) = self.aim(&window, at)?;
        let tool = if double { "double_click" } else { "click" };
        let (pid, id) = (window.pid, window.id);
        let fell_back = self.dispatch(tool, &window, point.as_slice(), &|foreground| {
            let mut a = addressed(&aim, pid, id, foreground);
            match button {
                Button::Left => {}
                Button::Right => a["button"] = json!("right"),
                Button::Middle => a["button"] = json!("middle"),
            }
            a
        })?;
        self.done(&window, fell_back, "")
    }

    /// A drag end in screenshot pixels, the only way the driver takes one.
    fn pixels(&self, window: &Window, at: Locator, capture: Capture) -> Result<(f64, f64), String> {
        match at {
            Locator::Point(x, y) => {
                self.capture_for(window, (x, y))?;
                Ok((x, y))
            }
            Locator::Mark(index) => {
                let [x, y, w, h] = self
                    .mark(index)?
                    .frame
                    .ok_or_else(|| format!("mark {index} has no position"))?;
                Ok(capture.to_pixels((x + w / 2.0, y + h / 2.0)))
            }
        }
    }

    fn drag(&mut self, from: Locator, to: Locator) -> Result<Vec<Value>, String> {
        let window = self.target()?;
        let known = self
            .lease(|lease| lease.capture)?
            .filter(|c| c.window == window.id);
        let capture = match known {
            Some(capture) => capture,
            // Marks alone: measure the pixel space; the image stays here.
            None => {
                let reply = self.driver(
                    "get_window_state",
                    json!({
                        "pid": window.pid,
                        "window_id": window.id,
                        "include_accessibility_tree": false,
                        "include_screenshot": true,
                        "max_image_dimension": SCREENSHOT_MAX_SIDE,
                    }),
                )?;
                Capture::parse(window.id, &reply.structured)
                    .ok_or("could not measure the window for a drag")?
            }
        };
        let (from_x, from_y) = self.pixels(&window, from, capture)?;
        let (to_x, to_y) = self.pixels(&window, to, capture)?;
        let at = [
            capture.to_screen((from_x, from_y)),
            capture.to_screen((to_x, to_y)),
        ];
        let (pid, id) = (window.pid, window.id);
        let fell_back = self.dispatch("drag", &window, &at, &|_| {
            json!({
                "pid": pid, "window_id": id,
                "from_x": from_x, "from_y": from_y, "to_x": to_x, "to_y": to_y,
            })
        })?;
        self.done(&window, fell_back, "")
    }

    fn scroll(&mut self, at: Option<Locator>, dx: i64, dy: i64) -> Result<Vec<Value>, String> {
        let mut turns = Vec::new();
        if dy != 0 {
            turns.push((if dy > 0 { "down" } else { "up" }, dy));
        }
        if dx != 0 {
            turns.push((if dx > 0 { "right" } else { "left" }, dx));
        }
        if turns.is_empty() {
            return Err("scroll needs dx or dy".into());
        }
        let window = self.target()?;
        let (aim, point) = match at {
            Some(at) => self.aim(&window, at)?,
            None => (json!({}), None),
        };
        let (pid, id) = (window.pid, window.id);
        let mut fell_back = false;
        for (direction, notches) in turns {
            let amount = notches.unsigned_abs().min(50);
            fell_back |= self.dispatch("scroll", &window, point.as_slice(), &|foreground| {
                let mut a = addressed(&aim, pid, id, foreground);
                a["direction"] = json!(direction);
                a["amount"] = json!(amount);
                a
            })?;
        }
        self.done(&window, fell_back, "")
    }

    fn type_text(&mut self, typed: &str, mark: Option<u64>) -> Result<Vec<Value>, String> {
        let window = self.target()?;
        let mark = mark.map(|m| self.mark(m)).transpose()?;
        let secure = mark.as_ref().is_some_and(|m| m.secure);
        let aim = mark.map_or_else(|| json!({}), |m| json!({"element_token": m.token}));
        let (pid, id) = (window.pid, window.id);
        let fell_back = self.dispatch("type_text", &window, &[], &|foreground| {
            let mut a = addressed(&aim, pid, id, foreground);
            a["text"] = json!(typed);
            a
        })?;
        // The text itself is never echoed.
        let detail = if secure {
            "typed [hidden]; ".to_string()
        } else {
            format!("typed {} chars; ", typed.chars().count())
        };
        self.done(&window, fell_back, &detail)
    }

    fn key(&mut self, combo: &str) -> Result<Vec<Value>, String> {
        let (modifiers, key) = parse_combo(combo)?;
        let window = self.target()?;
        let (pid, id) = (window.pid, window.id);
        let fell_back = if modifiers.is_empty() {
            self.dispatch(
                "press_key",
                &window,
                &[],
                &|_| json!({"pid": pid, "window_id": id, "key": key}),
            )?
        } else {
            let mut keys = modifiers;
            keys.push(key);
            self.dispatch(
                "hotkey",
                &window,
                &[],
                &|_| json!({"pid": pid, "window_id": id, "keys": keys}),
            )?
        };
        self.done(&window, fell_back, "")
    }
}

/// `aim` plus who it is for. An element token names its own window, except for real input.
fn addressed(aim: &Value, pid: u32, window_id: u64, foreground: bool) -> Value {
    let mut a = aim.clone();
    a["pid"] = json!(pid);
    if foreground || a.get("element_token").is_none() {
        a["window_id"] = json!(window_id);
    }
    a
}
