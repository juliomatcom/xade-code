//! One `codex app-server` child per session: spawn, a stdout/stderr reader each, and one task
//! that owns the child and its stdin, speaks JSON-RPC 2.0 and turns what comes back into
//! `ProviderEvent`s.

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::process::ExitStatus;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::watch;
use tokio::time::{sleep_until, timeout, Instant};
use tracing::debug;
use xade_core::computer::SERVER_NAME;
use xade_core::proc::LeadGroup;
use xade_core::{
    Effort, McpSpec, ProviderError, ProviderEvent, SessionCommand, SessionHandle, SpawnConfig,
    UsageTotals,
};

use crate::catalog::{Catalog, ModelRoute};
use crate::provider::{own_catalog, OWN_CATALOG_TIMEOUT};
use crate::rpc::{self, Incoming, RpcError};
use crate::translate::Translator;

const STDERR_LINES: usize = 50;
const STDIN_CLOSE_WAIT: Duration = Duration::from_secs(3);
const SIGTERM_WAIT: Duration = Duration::from_secs(2);
/// How long a session with work to do waits for the list that may have its model.
const LIST_WAIT: Duration = Duration::from_secs(10);
const OTHER_MODEL_PROVIDER: &str = "Codex cannot move a started conversation to another model provider. Go back to a model of the one it started with, or start a new session with this model.";
const NOT_SIGNED_IN: &str = "Codex is not signed in. Run `codex login` in a terminal once.";

type StderrTail = Arc<Mutex<VecDeque<String>>>;
type Events = UnboundedSender<ProviderEvent>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `-c` value making `catalog` the process's model catalog (a JSON string is a valid TOML one).
pub(crate) fn catalog_override(catalog: &Path) -> String {
    format!("model_catalog_json={}", json!(catalog.to_string_lossy()))
}

/// Spawns `codex app-server` and its tasks. Must be called inside a tokio runtime.
/// For a fresh session (`cfg.resume.is_none()`), only `initialize` + `initialized` run until the
/// first prompt arrives (lazy `thread/start`). For a resume, `thread/resume` runs right away.
pub(crate) fn spawn_session(
    binary: &Path,
    cfg: SpawnConfig,
    route: ModelRoute,
) -> Result<SessionHandle, ProviderError> {
    let (process, stdin) = start(binary, &cfg, &route)?;
    let (commands, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, events) = mpsc::unbounded_channel();
    let instructions_delivered = cfg.instructions.is_some();
    let agent = Agent::new(cfg, route, Some(stdin), ev_tx);
    tokio::spawn(run(agent, process, cmd_rx));
    Ok(SessionHandle {
        commands,
        events,
        instructions_delivered,
    })
}

/// [`spawn_session`] for a model that no list has while some are still to come. A process cannot
/// change its catalog nor a thread its model provider, so this one starts once the model is
/// listed, or without that when it has work to do and the lists were asked for.
pub(crate) fn spawn_when_listed(
    binary: &Path,
    cfg: SpawnConfig,
    lists: watch::Receiver<Catalog>,
) -> SessionHandle {
    let (commands, mut cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, events) = mpsc::unbounded_channel();
    let instructions_delivered = cfg.instructions.is_some();
    let mut agent = Agent::new(cfg, ModelRoute::default(), None, ev_tx);
    let binary = binary.to_path_buf();
    tokio::spawn(async move {
        if !wait_until_listed(&mut agent, &mut cmd_rx, lists).await {
            agent.emit(ProviderEvent::Exited { code: Some(0) });
            return;
        }
        match start(&binary, &agent.cfg, &agent.route) {
            Ok((process, stdin)) => {
                agent.stdin = Some(stdin);
                run(agent, process, cmd_rx).await;
            }
            Err(e) => {
                agent.fail(e.to_string());
                agent.emit(ProviderEvent::Exited { code: None });
            }
        }
    });
    SessionHandle {
        commands,
        events,
        instructions_delivered,
    }
}

/// Sets the agent's route once it is settled; false when the session was closed first.
async fn wait_until_listed(
    agent: &mut Agent,
    commands: &mut UnboundedReceiver<SessionCommand>,
    mut lists: watch::Receiver<Catalog>,
) -> bool {
    let model = agent.cfg.model_id.clone();
    let resuming = agent.cfg.resume.is_some();
    let mut until: Option<Instant> = None;
    loop {
        let needed = resuming || !agent.queued.is_empty();
        until = match needed {
            true => until.or_else(|| Some(Instant::now() + LIST_WAIT)),
            false => None,
        };
        let settled = lists.borrow_and_update().is_settled(&model, needed);
        if settled || until.is_some_and(|t| t <= Instant::now()) {
            break;
        }
        tokio::select! {
            changed = lists.changed() => if changed.is_err() {
                break;
            },
            cmd = commands.recv() => match cmd {
                None | Some(SessionCommand::Shutdown) => return false,
                Some(c) => agent.on_command(c).await,
            },
            () = sleep_until(until.unwrap_or_else(Instant::now)), if needed => {}
        }
    }
    agent.route = lists.borrow().route(&model, resuming);
    true
}

/// Starts the process and its readers.
fn start(
    binary: &Path,
    cfg: &SpawnConfig,
    route: &ModelRoute,
) -> Result<(Process, ChildStdin), ProviderError> {
    let mut command = Command::new(binary);
    command.arg("app-server");
    // The system may have cleaned the temp folder since the file was written.
    let catalog = route.catalog.clone().and_then(|file| match file.is_file() {
        true => Some(file),
        false => own_catalog(binary, OWN_CATALOG_TIMEOUT),
    });
    let catalog = catalog.as_deref().map(catalog_override);
    for value in mcp_overrides(cfg).into_iter().chain(catalog) {
        command.arg("-c").arg(value);
    }
    for spec in [cfg.computer_use.as_ref(), cfg.tools.as_ref()]
        .into_iter()
        .flatten()
    {
        command.envs(spec.env.iter().map(|(k, v)| (k, v)));
    }
    let mut child = command
        .current_dir(&cfg.cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .lead_group()
        .spawn()
        .map_err(|e| ProviderError::Spawn(e.to_string()))?;
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(ProviderError::Spawn("child stdio unavailable".into()));
    };
    let (line_tx, line_rx) = mpsc::unbounded_channel();
    let stderr_tail: StderrTail = Arc::default();
    let process = Process {
        pid: child.id(),
        child,
        line_rx,
        reader: tokio::spawn(read_stdout(stdout, line_tx)),
        err_reader: tokio::spawn(read_stderr(stderr, stderr_tail.clone())),
        stderr_tail,
    };
    Ok((process, stdin))
}

/// Forwards each stdout line. No length cap (tool outputs and diffs can be large); non-UTF-8 lines
/// are skipped.
async fn read_stdout(stdout: ChildStdout, lines: UnboundedSender<String>) {
    let mut reader = BufReader::new(stdout);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) => break,
            Ok(_) => match std::str::from_utf8(&buf) {
                Ok(line) if !line.trim().is_empty() => {
                    if lines.send(line.to_string()).is_err() {
                        break;
                    }
                }
                Ok(_) => {}
                Err(_) => debug!("skipping a non-UTF-8 stdout line"),
            },
            Err(e) => {
                tracing::warn!(error = %e, "reading codex stdout failed");
                break;
            }
        }
    }
}

async fn read_stderr(stderr: ChildStderr, tail: StderrTail) {
    let mut lines = BufReader::new(stderr).lines();
    loop {
        let line = match lines.next_line().await {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(e) => {
                tracing::warn!(error = %e, "reading codex stderr failed");
                break;
            }
        };
        let mut t = lock(&tail);
        if t.len() == STDERR_LINES {
            t.pop_front();
        }
        t.push_back(line);
    }
}

// ---- pure helpers -------------------------------------------------------------------------

/// An MCP server as a Codex config override (the value is TOML; JSON strings and arrays are valid
/// TOML). `env_vars` forwards the variables, so tokens are not arguments.
fn mcp_override(spec: &McpSpec, approval_mode: &str) -> String {
    let names: Vec<&str> = spec.env.iter().map(|(name, _)| name.as_str()).collect();
    format!(
        "mcp_servers.{}={{command={},args={},env_vars={},default_tools_approval_mode={}}}",
        spec.name,
        json!(spec.command.to_string_lossy()),
        json!(spec.args),
        json!(names),
        json!(approval_mode),
    )
}

/// The `-c` overrides this process starts with: Computer Use follows Auto (with
/// `approvalPolicy: "never"` Codex refuses a tool that needs approval, so it is only prompted for
/// with Auto off), while the read-only `xade_tools` server is always approved.
fn mcp_overrides(cfg: &SpawnConfig) -> Vec<String> {
    let mut overrides = Vec::new();
    if let Some(spec) = &cfg.computer_use {
        overrides.push(mcp_override(
            spec,
            if cfg.auto_mode { "approve" } else { "prompt" },
        ));
    }
    if let Some(spec) = &cfg.tools {
        overrides.push(mcp_override(spec, "approve"));
    }
    overrides
}

fn approval_policy(auto: bool) -> &'static str {
    if auto {
        "never"
    } else {
        "untrusted"
    }
}

fn effective_effort(effort: Effort, supported: Option<&[Effort]>) -> Option<&'static str> {
    let value = effort.cli_value()?;
    if let Some(list) = supported {
        if !list.contains(&effort) {
            return None;
        }
    }
    Some(value)
}

/// An approval request waiting for an answer: its JSON `id` and which shape of answer it takes.
#[derive(Debug, Clone)]
struct Approval {
    id: Value,
    /// An MCP tool call is approved by answering an elicitation.
    elicitation: bool,
}

fn approval_reply(approval: &Approval, allow: bool) -> String {
    let answer = if allow { "accept" } else { "decline" };
    let result = if approval.elicitation {
        json!({"action": answer, "content": null})
    } else {
        json!({"decision": answer})
    };
    rpc::response_ok(&approval.id, result)
}

/// Codex asking to run our tool. Other elicitations (a user's own MCP server) stay unsupported.
pub(crate) fn is_computer_approval(method: &str, params: &Value) -> bool {
    method == "mcpServer/elicitation/request"
        && params["serverName"] == SERVER_NAME
        && params["_meta"]["codex_approval_kind"] == "mcp_tool_call"
}

fn is_approval_method(method: &str) -> bool {
    matches!(
        method,
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval"
    )
}

fn thread_error(err: &RpcError, resuming: bool) -> String {
    let lower = err.message.to_lowercase();
    if lower.contains("auth") || lower.contains("login") || lower.contains("sign in") {
        NOT_SIGNED_IN.to_string()
    } else if resuming && lower.contains("already has an active writer") {
        xade_core::CONVERSATION_IN_USE.to_string()
    } else if resuming {
        format!("Could not resume the Codex thread: {}", err.message)
    } else {
        format!("Codex could not start a thread: {}", err.message)
    }
}

// ---- protocol state -----------------------------------------------------------------------

enum Pending {
    Initialize,
    ConfigRead { ours: String },
    Thread { with_instructions: bool },
    StartTurn,
    Steer { text: String },
    Interrupt,
}

/// Whether a Codex fact means the model answered, so fallback instructions already landed.
fn is_output_event(ev: &ProviderEvent) -> bool {
    match ev {
        ProviderEvent::TextDelta(text) | ProviderEvent::ToolInputDelta(text) => !text.is_empty(),
        ProviderEvent::AssistantText { text } => !text.is_empty(),
        ProviderEvent::ThinkingProgress { .. } | ProviderEvent::ToolUse { .. } => true,
        _ => false,
    }
}

/// `/name` or `/plugin:name` first, as opposed to a message that starts with a path.
fn is_slash_command(text: &str) -> bool {
    text.strip_prefix('/')
        .and_then(|rest| rest.split(char::is_whitespace).next())
        .is_some_and(|name| !name.is_empty() && !name.contains('/'))
}

/// User developer instructions after `config/read` with ours (never replacing theirs). An error
/// or unusable shape returns the reason, meaning ours must fall back to the first turn prompt.
fn developer_instructions_from_config(
    result: &Result<Value, RpcError>,
    ours: &str,
) -> Result<String, String> {
    let value = result.as_ref().map_err(|e| e.message.clone())?;
    let root = value
        .as_object()
        .ok_or_else(|| "config/read result is not an object".to_string())?;
    let config = root
        .get("config")
        .ok_or_else(|| "config/read result has no config".to_string())?
        .as_object()
        .ok_or_else(|| "config is not an object".to_string())?;
    match config.get("developer_instructions") {
        None | Some(Value::Null) => Ok(ours.to_string()),
        Some(Value::String(user)) if user.trim().is_empty() => Ok(ours.to_string()),
        Some(Value::String(user)) => Ok(format!("{user}\n\n{ours}")),
        Some(_) => Err("developer_instructions is not a string".to_string()),
    }
}

fn rejects_developer_instructions(err: &RpcError) -> bool {
    let lower = err.message.to_lowercase();
    err.code == -32602
        || lower.contains("developerinstructions")
        || lower.contains("developer_instructions")
        || lower.contains("developer instructions")
        || lower.contains("unknown field")
        || lower.contains("invalid params")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Handshaking,
    /// Initialized; no thread yet (created lazily on the first prompt).
    NeedThread,
    /// `thread/start` or `thread/resume` in flight.
    StartingThread,
    Ready,
    Closing,
}

struct Agent {
    cfg: SpawnConfig,
    route: ModelRoute,
    /// The resumed thread stays on a model provider that does not list the session's model.
    misplaced: bool,
    stdin: Option<ChildStdin>,
    events: Events,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    /// Prompts waiting for the thread to be ready or for `turn/start` to yield a `turn_id`.
    queued: VecDeque<String>,
    phase: Phase,
    thread_id: Option<String>,
    /// `turn/start` sent; awaiting its response (or `turn/started`) for `active_turn_id`.
    turn_starting: bool,
    active_turn_id: Option<String>,
    auto: bool,
    /// Set on `Interrupt` while a turn is active; cleared on `turn/completed`.
    interrupted: bool,
    /// `Interrupt` arrived while `turn_starting` was true; fire `turn/interrupt` once `turn_id` lands.
    interrupt_pending: bool,
    /// Approval requests shown to the user, by `id_key(&id)`.
    permissions: HashMap<String, Approval>,
    translator: Translator,
    /// The native Channel failed; prepend our text to the first real turn prompt.
    fallback_delivery: bool,
    /// A prompt carrying the fallback text was sent.
    fallback_in_prompt: Cell<bool>,
    /// The model has emitted output, so the fallback text reached it.
    instructions_answered: Cell<bool>,
    /// The thread request was already retried once without `developerInstructions`.
    thread_retry_used: bool,
}

impl Agent {
    fn new(cfg: SpawnConfig, route: ModelRoute, stdin: Option<ChildStdin>, events: Events) -> Self {
        Self {
            auto: cfg.auto_mode,
            cfg,
            route,
            misplaced: false,
            stdin,
            events,
            next_id: 1,
            pending: HashMap::new(),
            queued: VecDeque::new(),
            phase: Phase::Handshaking,
            thread_id: None,
            turn_starting: false,
            active_turn_id: None,
            interrupted: false,
            interrupt_pending: false,
            permissions: HashMap::new(),
            translator: Translator::new(),
            fallback_delivery: false,
            fallback_in_prompt: Cell::new(false),
            instructions_answered: Cell::new(false),
            thread_retry_used: false,
        }
    }

    fn emit(&self, ev: ProviderEvent) {
        if is_output_event(&ev) && self.fallback_in_prompt.get() {
            self.instructions_answered.set(true);
        }
        let _ = self.events.send(ev);
    }

    /// The native channel could not carry the text; keep it for the first turn prompt.
    fn activate_fallback(&mut self) {
        self.fallback_delivery = self.cfg.instructions.is_some();
    }

    /// Prepends the top text to a new turn prompt when the native channel failed, unless the
    /// prompt already carries it.
    fn fallback_prompt(&self, text: String) -> String {
        if !self.fallback_delivery || self.instructions_answered.get() {
            return text;
        }
        let Some(ours) = self.cfg.instructions.as_deref() else {
            return text;
        };
        if is_slash_command(&text) {
            return text;
        }
        self.fallback_in_prompt.set(true);
        if text.starts_with(ours) {
            text
        } else {
            format!("{ours}\n{text}")
        }
    }

    fn emit_all(&self, evs: Vec<ProviderEvent>) {
        for ev in evs {
            self.emit(ev);
        }
    }

    fn closing(&self) -> bool {
        self.phase == Phase::Closing
    }

    fn turn_in_flight(&self) -> bool {
        self.turn_starting || self.active_turn_id.is_some()
    }

    async fn write(&mut self, line: String) {
        let Some(w) = self.stdin.as_mut() else {
            debug!("codex stdin is closed; dropping a frame");
            return;
        };
        let res = match w.write_all(line.as_bytes()).await {
            Ok(()) => w.flush().await,
            Err(e) => Err(e),
        };
        if let Err(e) = res {
            self.stdin = None;
            self.emit(ProviderEvent::Error(format!("write to codex failed: {e}")));
        }
    }

    async fn request(&mut self, method: &str, params: Value, pending: Pending) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, pending);
        self.write(rpc::request(id, method, params)).await;
        id
    }

    async fn initialize(&mut self) {
        let params = json!({
            "clientInfo": {
                "name": "xade",
                "title": "Xade",
                "version": env!("CARGO_PKG_VERSION"),
            }
        });
        self.request("initialize", params, Pending::Initialize)
            .await;
    }

    fn fail(&mut self, msg: String) {
        self.emit(ProviderEvent::Error(msg));
        if !self.queued.is_empty() || self.turn_in_flight() {
            self.queued.clear();
            self.turn_starting = false;
            self.active_turn_id = None;
            self.emit(ProviderEvent::TurnComplete {
                usage: UsageTotals::default(),
                is_error: true,
                interrupted: false,
            });
        }
        self.phase = Phase::Closing;
    }

    async fn on_command(&mut self, cmd: SessionCommand) {
        if self.closing() {
            return;
        }
        match cmd {
            SessionCommand::SendPrompt(text) => {
                if self.phase == Phase::Ready {
                    self.send_prompt(text).await;
                } else {
                    self.queued.push_back(text);
                    if self.phase == Phase::NeedThread {
                        self.begin_thread().await;
                    }
                }
            }
            SessionCommand::Interrupt => self.interrupt().await,
            SessionCommand::RespondPermission {
                request_id, allow, ..
            } => {
                if let Some(approval) = self.permissions.remove(&request_id) {
                    self.write(approval_reply(&approval, allow)).await;
                }
            }
            SessionCommand::SetAutoMode(on) => {
                self.auto = on;
                if on {
                    let pending: Vec<_> = self.permissions.drain().collect();
                    for (_, approval) in pending {
                        self.write(approval_reply(&approval, true)).await;
                    }
                }
            }
            SessionCommand::Shutdown => {}
        }
    }

    async fn interrupt(&mut self) {
        if self.phase != Phase::Ready {
            if !self.queued.is_empty() {
                self.queued.clear();
                self.emit(ProviderEvent::TurnComplete {
                    usage: UsageTotals::default(),
                    is_error: false,
                    interrupted: true,
                });
            }
            return;
        }
        if let Some(turn_id) = self.active_turn_id.clone() {
            self.queued.clear();
            self.interrupted = true;
            self.interrupt_pending = false;
            self.permissions.clear();
            if let Some(tid) = self.thread_id.clone() {
                self.request(
                    "turn/interrupt",
                    json!({"threadId": tid, "turnId": turn_id}),
                    Pending::Interrupt,
                )
                .await;
            }
        } else if self.turn_starting {
            // Wait for `turn/start` response (or `turn/started`) to give us `turn_id`, then
            // immediately send `turn/interrupt`.
            self.queued.clear();
            self.interrupted = true;
            self.interrupt_pending = true;
            self.permissions.clear();
        } else if !self.queued.is_empty() {
            self.queued.clear();
            self.emit(ProviderEvent::TurnComplete {
                usage: UsageTotals::default(),
                is_error: false,
                interrupted: true,
            });
        }
    }

    async fn begin_thread(&mut self) {
        self.phase = Phase::StartingThread;
        if let Some(ours) = self.cfg.instructions.clone() {
            let cwd = std::path::absolute(&self.cfg.cwd).unwrap_or_else(|_| self.cfg.cwd.clone());
            let cwd = cwd.to_string_lossy().into_owned();
            self.request(
                "config/read",
                json!({"cwd": cwd}),
                Pending::ConfigRead { ours },
            )
            .await;
            return;
        }
        self.send_thread_request(None).await;
    }

    async fn send_thread_request(&mut self, developer_instructions: Option<String>) {
        let cwd = std::path::absolute(&self.cfg.cwd).unwrap_or_else(|_| self.cfg.cwd.clone());
        let cwd = cwd.to_string_lossy().into_owned();
        let mut params = json!({
            "cwd": cwd,
            "approvalPolicy": approval_policy(self.auto),
            "sandbox": "workspace-write",
        });
        if !self.cfg.model_id.is_empty() {
            params["model"] = json!(self.cfg.model_id);
        }
        if let Some(provider) = &self.route.provider {
            params["modelProvider"] = json!(provider);
        }
        let with_instructions = developer_instructions.is_some();
        if let Some(instructions) = developer_instructions {
            params["developerInstructions"] = json!(instructions);
        }
        let pending = Pending::Thread { with_instructions };
        match self.cfg.resume.clone() {
            Some(tid) => {
                params["threadId"] = json!(tid);
                params["excludeTurns"] = json!(true);
                self.request("thread/resume", params, pending).await;
            }
            None => {
                self.request("thread/start", params, pending).await;
            }
        }
    }

    async fn send_prompt(&mut self, text: String) {
        if self.interrupted && self.turn_in_flight() {
            // Never steer into a turn being stopped; `turn/completed` starts it.
            self.queued.push_back(text);
        } else if let Some(turn_id) = self.active_turn_id.clone() {
            let Some(tid) = self.thread_id.clone() else {
                return;
            };
            let evs = self.translator.flush_text();
            self.emit_all(evs);
            let params = json!({
                "threadId": tid,
                "expectedTurnId": turn_id,
                "input": [{"type": "text", "text": text}],
            });
            self.request("turn/steer", params, Pending::Steer { text })
                .await;
        } else if self.turn_starting {
            // Hold until `turn/start` gives us `turn_id`, then steer.
            self.queued.push_back(text);
        } else {
            self.start_turn(text).await;
        }
    }

    async fn start_turn(&mut self, text: String) {
        if self.closing() {
            return;
        }
        let Some(tid) = self.thread_id.clone() else {
            return;
        };
        let text = self.fallback_prompt(text);
        self.turn_starting = true;
        self.interrupted = false;
        self.interrupt_pending = false;
        let mut params = json!({
            "threadId": tid,
            "input": [{"type": "text", "text": text}],
            "approvalPolicy": approval_policy(self.auto),
            "summary": "concise",
        });
        if !self.cfg.model_id.is_empty() {
            params["model"] = json!(self.cfg.model_id);
        }
        if let Some(effort) = effective_effort(self.cfg.effort, self.route.efforts.as_deref()) {
            params["effort"] = json!(effort);
        }
        self.request("turn/start", params, Pending::StartTurn).await;
    }

    async fn on_line(&mut self, line: &str) {
        match rpc::parse_line(line) {
            Some(Incoming::Response { id, result }) => {
                if let Some(pending) = id
                    .as_u64()
                    .and_then(|id| self.pending.remove(&id).map(|p| (id, p)))
                {
                    self.on_response(pending.1, result).await;
                }
            }
            Some(Incoming::Notification { method, params }) => {
                let Some(tid) = self.thread_id.as_deref() else {
                    return;
                };
                if !rpc::for_thread(&params, tid) {
                    return;
                }
                if method == "turn/started" {
                    if let Some(turn_id) = params.pointer("/turn/id").and_then(Value::as_str) {
                        self.on_turn_id(turn_id.to_string()).await;
                    }
                }
                let evs = self.translator.on_notification(&method, &params);
                let failed = evs.iter().any(|e| matches!(e, ProviderEvent::Error(_)));
                self.emit_all(evs);
                if failed && self.misplaced {
                    self.emit(ProviderEvent::Error(OTHER_MODEL_PROVIDER.to_string()));
                }
                if method == "turn/completed" {
                    self.active_turn_id = None;
                    self.turn_starting = false;
                    self.interrupted = false;
                    self.interrupt_pending = false;
                    self.permissions.clear();
                    if let Some(next) = self.queued.pop_front() {
                        self.start_turn(next).await;
                    }
                }
            }
            Some(Incoming::Request { id, method, params }) => {
                if is_approval_method(&method) || is_computer_approval(&method, &params) {
                    self.on_approval(id, &method, &params).await;
                } else {
                    self.write(rpc::method_not_found(&id)).await;
                }
            }
            None => debug!("skipping an unparsable stdout line"),
        }
    }

    async fn on_approval(&mut self, id: Value, method: &str, params: &Value) {
        if self.closing() {
            return;
        }
        let ours = self
            .thread_id
            .as_deref()
            .is_some_and(|tid| rpc::for_thread(params, tid));
        let approval = Approval {
            id: id.clone(),
            elicitation: is_computer_approval(method, params),
        };
        if !ours || self.interrupted {
            self.write(approval_reply(&approval, false)).await;
        } else if self.auto {
            self.write(approval_reply(&approval, true)).await;
        } else {
            let key = rpc::id_key(&id);
            let evs = self
                .translator
                .on_approval_request(key.clone(), method, params);
            self.permissions.insert(key, approval);
            self.emit_all(evs);
        }
    }

    async fn on_turn_id(&mut self, turn_id: String) {
        self.turn_starting = false;
        if self.active_turn_id.as_deref() == Some(turn_id.as_str()) {
            return;
        }
        self.active_turn_id = Some(turn_id.clone());
        if self.interrupt_pending {
            self.interrupt_pending = false;
            if let Some(tid) = self.thread_id.clone() {
                self.request(
                    "turn/interrupt",
                    json!({"threadId": tid, "turnId": turn_id}),
                    Pending::Interrupt,
                )
                .await;
            }
            return;
        }
        while let Some(text) = self.queued.pop_front() {
            self.send_prompt(text).await;
        }
    }

    async fn on_response(&mut self, pending: Pending, result: Result<Value, RpcError>) {
        match pending {
            Pending::Initialize => match result {
                Ok(_) => {
                    self.write(rpc::notification("initialized", None)).await;
                    if self.cfg.resume.is_some() {
                        self.begin_thread().await;
                    } else {
                        self.phase = Phase::NeedThread;
                        if !self.queued.is_empty() {
                            self.begin_thread().await;
                        }
                    }
                }
                Err(e) => {
                    let msg = format!("Codex failed to initialize: {}", e.message);
                    self.fail(msg);
                }
            },
            Pending::ConfigRead { ours } => {
                let developer = match developer_instructions_from_config(&result, &ours) {
                    Ok(merged) => Some(merged),
                    Err(why) => {
                        tracing::warn!(
                            error = %why,
                            "Codex config/read unusable; sending Xade instructions in the prompt instead"
                        );
                        self.activate_fallback();
                        None
                    }
                };
                self.send_thread_request(developer).await;
            }
            Pending::Thread { with_instructions } => match result {
                Ok(r) => self.on_thread_ready(&r).await,
                Err(e) => {
                    if with_instructions
                        && !self.thread_retry_used
                        && rejects_developer_instructions(&e)
                    {
                        self.thread_retry_used = true;
                        self.activate_fallback();
                        tracing::warn!(
                            error = %e.message,
                            "Codex rejected developerInstructions; retrying the thread once without them"
                        );
                        self.send_thread_request(None).await;
                    } else {
                        let msg = thread_error(&e, self.cfg.resume.is_some());
                        self.fail(msg);
                    }
                }
            },
            Pending::StartTurn => match result {
                Ok(r) => {
                    if let Some(turn_id) = r.pointer("/turn/id").and_then(Value::as_str) {
                        self.on_turn_id(turn_id.to_string()).await;
                    } else {
                        self.turn_starting = false;
                    }
                }
                Err(e) => {
                    self.turn_starting = false;
                    self.active_turn_id = None;
                    let interrupted = self.interrupt_pending || self.interrupted;
                    self.interrupted = false;
                    self.interrupt_pending = false;
                    if !interrupted {
                        self.emit(ProviderEvent::Error(e.message));
                    }
                    self.emit(ProviderEvent::TurnComplete {
                        usage: UsageTotals::default(),
                        is_error: !interrupted,
                        interrupted,
                    });
                    if let Some(next) = self.queued.pop_front() {
                        self.start_turn(next).await;
                    }
                }
            },
            Pending::Steer { text } => {
                if let Err(e) = result {
                    debug!(error = %e.message, "turn/steer rejected; falling back to turn/start");
                    if self.active_turn_id.is_none() && !self.turn_starting {
                        self.start_turn(text).await;
                    } else {
                        self.queued.push_back(text);
                    }
                }
            }
            Pending::Interrupt => {
                if let Err(e) = result {
                    debug!(error = %e.message, "turn/interrupt returned an error");
                }
            }
        }
    }

    async fn on_thread_ready(&mut self, result: &Value) {
        let tid = result
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .map(String::from)
            .or_else(|| self.cfg.resume.clone());
        let Some(tid) = tid else {
            self.fail("Codex returned no thread id".into());
            return;
        };
        let model_id = result
            .get("model")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| self.cfg.model_id.clone());
        let provider = result.get("modelProvider").and_then(Value::as_str);
        self.misplaced = self.cfg.resume.is_some()
            && provider.is_some_and(|on| self.route.not_on.iter().any(|p| p == on));
        self.thread_id = Some(tid.clone());
        self.phase = Phase::Ready;
        self.emit(ProviderEvent::Started {
            provider_session_id: tid,
            model_id,
        });
        if let Some(first) = self.queued.pop_front() {
            self.start_turn(first).await;
        }
    }
}

// ---- task ---------------------------------------------------------------------------------

struct Process {
    child: Child,
    pid: Option<u32>,
    line_rx: UnboundedReceiver<String>,
    stderr_tail: StderrTail,
    reader: tokio::task::JoinHandle<()>,
    err_reader: tokio::task::JoinHandle<()>,
}

async fn run(mut agent: Agent, mut p: Process, mut cmd_rx: UnboundedReceiver<SessionCommand>) {
    agent.initialize().await;
    let mut requested = false;
    let mut stdout_open = true;
    let status = loop {
        if agent.closing() {
            requested = true;
            break shutdown(&mut p.child, &mut agent.stdin, p.pid).await;
        }
        tokio::select! {
            cmd = cmd_rx.recv() => match cmd {
                None | Some(SessionCommand::Shutdown) => {
                    requested = true;
                    break shutdown(&mut p.child, &mut agent.stdin, p.pid).await;
                }
                Some(c) => agent.on_command(c).await,
            },
            line = p.line_rx.recv(), if stdout_open => match line {
                Some(l) => agent.on_line(&l).await,
                None => stdout_open = false,
            },
            st = p.child.wait() => break st.ok(),
        }
    };
    agent.stdin = None;
    agent.phase = Phase::Closing;
    killpg(p.pid, true);

    while let Ok(Some(line)) = timeout(SIGTERM_WAIT, p.line_rx.recv()).await {
        agent.on_line(&line).await;
    }
    for reader in [&mut p.reader, &mut p.err_reader] {
        match timeout(SIGTERM_WAIT, reader).await {
            Ok(Err(e)) => tracing::warn!(error = %e, "codex reader task failed"),
            Err(_) => tracing::warn!("codex reader task did not finish"),
            Ok(Ok(())) => {}
        }
    }

    let rest = agent.translator.flush_text();
    agent.emit_all(rest);
    let code = status.and_then(|st| st.code());
    let mid_turn = agent.turn_in_flight() || !agent.queued.is_empty();
    if !requested && (code != Some(0) || mid_turn) {
        let tail: Vec<String> = lock(&p.stderr_tail).iter().cloned().collect();
        let msg = xade_core::unexpected_exit_message("codex", status, &tail);
        agent.emit(ProviderEvent::Error(msg));
        if mid_turn {
            agent.emit(ProviderEvent::TurnComplete {
                usage: UsageTotals::default(),
                is_error: true,
                interrupted: false,
            });
        }
    }
    agent.emit(ProviderEvent::Exited { code });
}

/// Close stdin, wait 3 s, SIGTERM the group, wait 2 s, SIGKILL.
async fn shutdown(
    child: &mut Child,
    stdin: &mut Option<ChildStdin>,
    pid: Option<u32>,
) -> Option<ExitStatus> {
    stdin.take();
    if let Ok(st) = timeout(STDIN_CLOSE_WAIT, child.wait()).await {
        return st.ok();
    }
    killpg(pid, false);
    if let Ok(st) = timeout(SIGTERM_WAIT, child.wait()).await {
        return st.ok();
    }
    killpg(pid, true);
    child.wait().await.ok()
}

/// Signals the child's process group; an empty group is fine and ignored.
fn killpg(pid: Option<u32>, force: bool) {
    if let Some(pid) = pid {
        xade_core::proc::kill_group(pid, force);
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn approval_policy_maps_auto_mode() {
        assert_eq!(approval_policy(false), "untrusted");
        assert_eq!(approval_policy(true), "never");
    }

    #[test]
    fn effort_omitted_for_default_or_unsupported_model_level() {
        assert_eq!(effective_effort(Effort::Default, None), None);
        assert_eq!(effective_effort(Effort::High, None), Some("high"));
        let levels = [Effort::Low, Effort::Medium, Effort::High, Effort::XHigh];
        assert_eq!(effective_effort(Effort::High, Some(&levels)), Some("high"));
        assert_eq!(effective_effort(Effort::Max, Some(&levels)), None);
    }

    #[test]
    fn approval_reply_preserves_numeric_id() {
        let reply = |id: u64, elicitation, allow| -> Value {
            let approval = Approval {
                id: json!(id),
                elicitation,
            };
            serde_json::from_str(&approval_reply(&approval, allow)).expect("json")
        };
        let v = reply(0, false, true);
        assert_eq!(v["id"], json!(0));
        assert_eq!(v["result"]["decision"], json!("accept"));
        let v = reply(7, false, false);
        assert_eq!(v["id"], json!(7));
        assert_eq!(v["result"]["decision"], json!("decline"));
        assert_eq!(
            reply(1, true, true)["result"],
            json!({"action": "accept", "content": null})
        );
        assert_eq!(reply(1, true, false)["result"]["action"], json!("decline"));
    }

    #[test]
    fn computer_use_is_a_config_override_whose_approval_follows_auto() {
        let spec = McpSpec {
            name: xade_core::computer::SERVER_NAME.to_string(),
            command: r"C:\Program Files\Xade Code\xade.exe".into(),
            args: vec!["--mcp-computer".into()],
            env: vec![("XADE_COMPUTER_TOKEN".into(), "secret".into())],
        };
        assert_eq!(
            mcp_override(&spec, "prompt"),
            r#"mcp_servers.xade_computer={command="C:\\Program Files\\Xade Code\\xade.exe",args=["--mcp-computer"],env_vars=["XADE_COMPUTER_TOKEN"],default_tools_approval_mode="prompt"}"#
        );
        let auto = mcp_override(&spec, "approve");
        assert!(auto.ends_with(r#"default_tools_approval_mode="approve"}"#));
        assert!(!auto.contains("secret"));
        let theirs =
            json!({"serverName": "mine", "_meta": {"codex_approval_kind": "mcp_tool_call"}});
        assert!(!is_computer_approval(
            "mcpServer/elicitation/request",
            &theirs
        ));
    }

    #[test]
    fn mcp_overrides_cover_zero_one_or_both_servers_and_tools_is_always_approved() {
        let base = SpawnConfig {
            cwd: ".".into(),
            model_id: String::new(),
            effort: Effort::Default,
            auto_mode: false,
            resume: None,
            computer_use: None,
            tools: None,
            instructions: None,
        };
        assert!(mcp_overrides(&base).is_empty());

        let computer = McpSpec {
            name: xade_core::computer::SERVER_NAME.to_string(),
            command: "/apps/xade".into(),
            args: vec!["--mcp-computer".into()],
            env: vec![("XADE_COMPUTER_TOKEN".into(), "secret".into())],
        };
        let tools = McpSpec {
            name: xade_core::TOOLS_MCP_SERVER_NAME.to_string(),
            command: "/apps/xade".into(),
            args: vec!["--mcp-tools".into(), "/w".into()],
            env: Vec::new(),
        };

        let mut tools_only = base.clone();
        tools_only.tools = Some(tools.clone());
        for auto in [false, true] {
            tools_only.auto_mode = auto;
            let overrides = mcp_overrides(&tools_only);
            assert_eq!(overrides.len(), 1);
            assert!(overrides[0].starts_with("mcp_servers.xade_tools={"));
            assert!(overrides[0].ends_with("default_tools_approval_mode=\"approve\"}"));
        }

        let mut computer_only = base.clone();
        computer_only.computer_use = Some(computer.clone());
        assert!(mcp_overrides(&computer_only)[0].ends_with("approval_mode=\"prompt\"}"));
        computer_only.auto_mode = true;
        assert!(mcp_overrides(&computer_only)[0].ends_with("approval_mode=\"approve\"}"));

        let mut both = base;
        both.computer_use = Some(computer);
        both.tools = Some(tools);
        let overrides = mcp_overrides(&both);
        assert_eq!(overrides.len(), 2);
        assert!(overrides[0].starts_with("mcp_servers.xade_computer="));
        assert!(overrides[0].ends_with("approval_mode=\"prompt\"}"));
        assert!(overrides[1].starts_with("mcp_servers.xade_tools="));
        assert!(overrides[1].ends_with("approval_mode=\"approve\"}"));
        both.auto_mode = true;
        let overrides = mcp_overrides(&both);
        assert!(overrides
            .iter()
            .all(|o| o.ends_with("approval_mode=\"approve\"}")));
    }

    #[test]
    fn thread_error_classifies_auth_resume_and_start() {
        let auth = RpcError {
            code: -32600,
            message: "Authentication required".into(),
        };
        assert_eq!(thread_error(&auth, false), NOT_SIGNED_IN);
        let resume = RpcError {
            code: -32600,
            message: "no rollout found for thread id abc".into(),
        };
        assert!(thread_error(&resume, true).starts_with("Could not resume the Codex thread:"));
        assert!(thread_error(&resume, false).starts_with("Codex could not start a thread:"));
        let open_elsewhere = RpcError {
            code: -32600,
            message: "thread abc already has an active writer".into(),
        };
        assert_eq!(
            thread_error(&open_elsewhere, true),
            xade_core::CONVERSATION_IN_USE
        );
    }
}
