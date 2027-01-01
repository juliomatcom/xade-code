//! One `copilot --acp` child per session: spawn, a stdout/stderr reader each, and one task that
//! owns the child and its stdin, speaks JSON-RPC and turns what comes back into `ProviderEvent`s.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, RwLock};

use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::time::timeout;
use tracing::debug;
use xade_core::proc::LeadGroup;
use xade_core::{
    Effort, McpSpec, ProviderError, ProviderEvent, SessionCommand, SessionHandle, SpawnConfig,
    UsageTotals,
};

use crate::models::{effort_option, model_option, option_id, select_values, Catalog, AUTO};
use crate::translate::Translator;
use xade_acp::config::config_option;
use xade_acp::io::{killpg, lock, read_stderr, read_stdout, shutdown, StderrTail, SIGTERM_WAIT};
use xade_acp::permission::{cancelled, parse_options, permission_reply, PermOption};
use xade_acp::rpc::{self, Incoming, RpcError};

const NOT_SIGNED_IN: &str = "Copilot is not signed in. Run `copilot login` in a terminal.";
/// Environment variables that make Copilot run tools without asking, even after `allow_all=off`.
/// Removed from the child so Xade Code's own Auto setting is the only gate.
pub(crate) const APPROVAL_ENV: [&str; 2] = ["COPILOT_ALLOW_ALL", "COPILOT_ASSISTED_APPROVAL"];
/// The `allow_all` value that asks for every tool call (`auto` is Assisted, `on` is Allow All).
const ALLOW_ALL_OFF: &str = "off";
/// The `mode` value of the plain agent (not plan or autopilot).
const MODE_AGENT: &str = "https://agentclientprotocol.com/protocol/session-modes#agent";

type Events = UnboundedSender<ProviderEvent>;

/// Spawns the child and its tasks. Must be called inside a tokio runtime. Nothing is sent to copilot
/// but `initialize` until the first prompt: `session/new` already creates a session folder on disk,
/// so the conversation is created lazily. The `configOptions` the session sees refresh `catalog`.
pub fn spawn_session(
    binary: &Path,
    cfg: SpawnConfig,
    catalog: Arc<RwLock<Catalog>>,
) -> Result<SessionHandle, ProviderError> {
    // The environment is left as it is, except the variables that skip permission requests.
    let mut command = Command::new(binary);
    command
        .arg("--acp")
        .current_dir(&cfg.cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(wiring) = &cfg.shell_wiring {
        command.envs(wiring.env_for(xade_core::ProviderId::Copilot));
    }
    for var in APPROVAL_ENV {
        command.env_remove(var);
    }
    let specs: Vec<&McpSpec> = [cfg.computer_use.as_ref(), cfg.tools.as_ref()]
        .into_iter()
        .flatten()
        .collect();
    if !specs.is_empty() {
        command
            .arg("--additional-mcp-config")
            .arg(mcp_config(&specs));
        for spec in &specs {
            command.envs(spec.env.iter().map(|(k, v)| (k, v)));
        }
    }
    let mut child = command
        .lead_group()
        .spawn()
        .map_err(|e| ProviderError::Spawn(e.to_string()))?;
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(ProviderError::Spawn("child stdio unavailable".into()));
    };
    let pid = child.id();

    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (line_tx, line_rx) = mpsc::unbounded_channel();
    let stderr_tail: StderrTail = Arc::default();

    let reader = tokio::spawn(read_stdout(stdout, line_tx, "copilot"));
    let err_reader = tokio::spawn(read_stderr(stderr, stderr_tail.clone(), "copilot"));
    tokio::spawn(run(
        Agent::new(cfg, stdin, ev_tx, catalog),
        Process {
            child,
            pid,
            cmd_rx,
            line_rx,
            stderr_tail,
            reader,
            err_reader,
        },
    ));
    Ok(SessionHandle {
        commands: cmd_tx,
        events: ev_rx,
        instructions_delivered: false,
    })
}

// ---- pure helpers -------------------------------------------------------------------------

/// Xade Code's MCP servers for `--additional-mcp-config`: Copilot refuses stdio servers sent over
/// ACP. The environment values are references it expands, so tokens are not arguments.
fn mcp_config(specs: &[&McpSpec]) -> String {
    let mut servers = serde_json::Map::new();
    for spec in specs {
        let env: serde_json::Map<String, Value> = spec
            .env
            .iter()
            .map(|(name, _)| (name.clone(), Value::String(format!("${{{name}}}"))))
            .collect();
        servers.insert(
            spec.name.clone(),
            json!({
                "type": "local",
                "command": spec.command.to_string_lossy(),
                "args": spec.args,
                "env": env,
                "tools": ["*"],
            }),
        );
    }
    json!({ "mcpServers": servers }).to_string()
}

/// Remember the name of the first `tool_call` seen for an id. `tool_call_update` titles and
/// later renames are ignored: a shell call's title can be its command text.
fn remember_tool_name(update: &Value, names: &mut HashMap<String, String>) {
    if update.get("sessionUpdate").and_then(Value::as_str) != Some("tool_call") {
        return;
    }
    let Some(id) = update
        .get("toolCallId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return;
    };
    if names.contains_key(id) {
        return;
    }
    let Some(title) = update
        .get("title")
        .and_then(Value::as_str)
        .filter(|title| !title.is_empty())
    else {
        return;
    };
    names.insert(id.to_string(), title.to_string());
}

/// Whether a `session/request_permission` is for the exact read-only check tool, using the name
/// remembered from the first `tool_call` and the call's own read-only shape.
fn is_read_only_check_tool(remembered: Option<&str>, call: &Value) -> bool {
    let Some(name) = remembered else {
        return false;
    };
    if name
        != format!(
            "{}-{}",
            xade_core::TOOLS_MCP_SERVER_NAME,
            xade_core::CHECK_TOOL_NAME
        )
    {
        return false;
    }
    let shape_ok = call.get("kind").and_then(Value::as_str) == Some("other")
        && call
            .get("rawInput")
            .and_then(Value::as_object)
            .is_some_and(|raw| {
                raw.len() == 1
                    && raw
                        .get("paths")
                        .and_then(Value::as_array)
                        .is_some_and(|paths| paths.iter().all(Value::is_string))
            });
    shape_ok
}

/// Whether a permission request is answered without asking: everything in Auto, or only the
/// exact `xade_tools-xade_check` call when `xade_tools` is attached and Auto is off.
fn auto_allows(auto: bool, tools_attached: bool, remembered: Option<&str>, call: &Value) -> bool {
    auto || tools_attached && is_read_only_check_tool(remembered, call)
}

/// The next `session/set_config_option` a fresh or loaded session needs, as `(configId, value)`:
/// first the two permission pins (`allow_all` off, plain agent `mode`), then the model, then the
/// effort (its levels depend on the model). Model and effort are only set when Copilot advertises
/// them and the wish differs from the current value (a Free plan advertises neither, and `auto` is
/// then the CLI's own routing). An id already in `sent` is never asked twice.
fn wanted_option(
    options: &Value,
    model: &str,
    effort: Effort,
    sent: &HashSet<String>,
) -> Option<(String, String)> {
    let (allow_all, _) = config_option(options, "allow_all");
    if allow_all.is_some_and(|v| v != ALLOW_ALL_OFF) && !sent.contains("allow_all") {
        return Some(("allow_all".into(), ALLOW_ALL_OFF.into()));
    }
    let (mode, _) = config_option(options, "mode");
    if mode.is_some_and(|v| v != MODE_AGENT) && !sent.contains("mode") {
        return Some(("mode".into(), MODE_AGENT.into()));
    }
    let wanted = [
        (model_option(options), (!model.is_empty()).then_some(model)),
        (effort_option(options), effort.cli_value()),
    ];
    for (opt, value) in wanted {
        let (Some(opt), Some(value)) = (opt, value) else {
            continue;
        };
        let Some(id) = option_id(opt) else { continue };
        let current = opt.get("currentValue").and_then(Value::as_str);
        if current != Some(value)
            && select_values(opt).iter().any(|v| v.0 == value)
            && !sent.contains(id)
        {
            return Some((id.to_string(), value.to_string()));
        }
    }
    None
}

/// Whether `config` is the model or effort select, whose refusal is not a permission problem.
fn is_choice(options: &Value, config: &str) -> Option<&'static str> {
    if model_option(options).and_then(option_id) == Some(config) {
        Some("model")
    } else if effort_option(options).and_then(option_id) == Some(config) {
        Some("effort")
    } else {
        None
    }
}

/// User-facing text for a failed `session/new` or `session/load`.
fn session_error(err: &RpcError, loading: bool) -> String {
    if err.code == -32000 || err.message.to_lowercase().contains("auth") {
        NOT_SIGNED_IN.to_string()
    } else if loading {
        format!("Could not resume the Copilot conversation: {}", err.message)
    } else {
        format!("Copilot could not start a session: {}", err.message)
    }
}

// ---- protocol state -----------------------------------------------------------------------

enum Pending {
    Initialize,
    Session,
    SetConfig { id: String, value: String },
    Prompt,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Handshaking,
    /// Initialized; no conversation yet (created on the first prompt).
    NeedSession,
    /// `session/new` or `session/load` sent, or its config options being set.
    CreatingSession,
    Ready,
    Closing,
}

struct Agent {
    cfg: SpawnConfig,
    stdin: Option<ChildStdin>,
    events: Events,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    outstanding: BTreeSet<u64>,
    /// Prompts received before the session is ready.
    queued: VecDeque<String>,
    phase: Phase,
    session_id: Option<String>,
    auto: bool,
    interrupted: bool,
    /// `session/load` is in flight: Copilot replays the whole history as `session/update`s before
    /// it answers (there is no `session/resume`), and none of that may reach the user.
    replaying: bool,
    /// Permission requests shown to the user: key -> (original JSON id, options).
    permissions: HashMap<String, (Value, Vec<PermOption>)>,
    /// MCP/tool names seen in `tool_call` updates, by tool call id, for exact permission checks.
    tool_names: HashMap<String, String>,
    translator: Translator,
    /// Latest `configOptions` from copilot.
    options: Value,
    /// Config options already sent, so a rejected one is not asked for again.
    sent: HashSet<String>,
    /// The provider's catalog, refreshed from what this session is offered.
    catalog: Arc<RwLock<Catalog>>,
}

impl Agent {
    fn new(
        cfg: SpawnConfig,
        stdin: ChildStdin,
        events: Events,
        catalog: Arc<RwLock<Catalog>>,
    ) -> Self {
        Self {
            auto: cfg.auto_mode,
            cfg,
            stdin: Some(stdin),
            events,
            next_id: 1,
            pending: HashMap::new(),
            outstanding: BTreeSet::new(),
            queued: VecDeque::new(),
            phase: Phase::Handshaking,
            session_id: None,
            interrupted: false,
            replaying: false,
            permissions: HashMap::new(),
            tool_names: HashMap::new(),
            translator: Translator::new(),
            options: Value::Null,
            sent: HashSet::new(),
            catalog,
        }
    }

    /// Takes the latest `configOptions` and lets the provider catalog learn from them.
    fn set_options(&mut self, options: Value) {
        self.catalog
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .absorb(&options);
        self.options = options;
    }

    fn emit(&self, ev: ProviderEvent) {
        let _ = self.events.send(ev);
    }

    fn emit_all(&self, evs: Vec<ProviderEvent>) {
        for ev in evs {
            self.emit(ev);
        }
    }

    fn closing(&self) -> bool {
        self.phase == Phase::Closing
    }

    async fn write(&mut self, line: String) {
        let Some(w) = self.stdin.as_mut() else {
            debug!("copilot stdin is closed; dropping a frame");
            return;
        };
        let res = match w.write_all(line.as_bytes()).await {
            Ok(()) => w.flush().await,
            Err(e) => Err(e),
        };
        if let Err(e) = res {
            self.stdin = None;
            self.emit(ProviderEvent::Error(format!(
                "write to copilot failed: {e}"
            )));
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
        // `interactive` tells Copilot a person drives the session, not an automation.
        let params = json!({
            "protocolVersion": 1,
            "clientCapabilities": {
                "fs": {"readTextFile": false, "writeTextFile": false},
                "terminal": false,
                "_meta": {"github.com/copilot": {"interactive": true}},
            },
            "clientInfo": {"name": "xade", "version": env!("CARGO_PKG_VERSION")},
        });
        self.request("initialize", params, Pending::Initialize)
            .await;
    }

    /// Reports an error that ends the session: queued prompts fail as one turn, then the task shuts
    /// the child down and emits `Exited`.
    fn fail(&mut self, msg: String) {
        self.emit(ProviderEvent::Error(msg));
        if !self.queued.is_empty() {
            self.queued.clear();
            self.emit(ProviderEvent::TurnComplete {
                usage: UsageTotals::default(),
                is_error: true,
                interrupted: false,
            });
        }
        self.permissions.clear();
        self.tool_names.clear();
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
                    if self.phase == Phase::NeedSession {
                        self.begin_session().await;
                    }
                }
            }
            SessionCommand::Interrupt => self.interrupt().await,
            SessionCommand::RespondPermission {
                request_id, allow, ..
            } => {
                // Unknown: already answered or cancelled.
                if let Some((id, options)) = self.permissions.remove(&request_id) {
                    self.write(permission_reply(&id, &options, allow, true))
                        .await;
                }
            }
            SessionCommand::SetAutoMode(on) => {
                self.auto = on;
                if on {
                    let pending: Vec<_> = self.permissions.drain().collect();
                    for (_, (id, options)) in pending {
                        self.write(permission_reply(&id, &options, true, true))
                            .await;
                    }
                }
            }
            SessionCommand::Shutdown => {}
        }
    }

    async fn interrupt(&mut self) {
        if self.phase != Phase::Ready && !self.queued.is_empty() {
            // Nothing was sent yet; without this the UI would stay "Streaming".
            self.queued.clear();
            self.emit(ProviderEvent::TurnComplete {
                usage: UsageTotals::default(),
                is_error: false,
                interrupted: true,
            });
        } else if !self.outstanding.is_empty() {
            self.interrupted = true;
            // ACP: the client answers every pending request when it cancels.
            let pending: Vec<_> = self.permissions.drain().collect();
            for (_, (id, _)) in pending {
                self.write(rpc::response_ok(&id, cancelled())).await;
            }
            if let Some(sid) = self.session_id.clone() {
                self.write(rpc::notification(
                    "session/cancel",
                    json!({"sessionId": sid}),
                ))
                .await;
            }
        }
    }

    async fn begin_session(&mut self) {
        self.phase = Phase::CreatingSession;
        let cwd = std::path::absolute(&self.cfg.cwd).unwrap_or_else(|_| self.cfg.cwd.clone());
        let cwd = cwd.to_string_lossy().into_owned();
        match self.cfg.resume.clone() {
            Some(sid) => {
                self.replaying = true;
                let params = json!({"sessionId": sid, "cwd": cwd, "mcpServers": []});
                self.request("session/load", params, Pending::Session).await;
            }
            None => {
                let params = json!({"cwd": cwd, "mcpServers": []});
                self.request("session/new", params, Pending::Session).await;
            }
        }
    }

    async fn send_prompt(&mut self, text: String) {
        let Some(sid) = self.session_id.clone() else {
            return;
        };
        if self.outstanding.is_empty() {
            self.interrupted = false;
        } else {
            // Steering mid-turn: finalize any text streamed so far before the steered prompt so
            // pre-steer and post-steer text never merge into one block.
            let evs = self.translator.flush_text();
            self.emit_all(evs);
        }
        let params = json!({"sessionId": sid, "prompt": [{"type": "text", "text": text}]});
        let id = self
            .request("session/prompt", params, Pending::Prompt)
            .await;
        self.outstanding.insert(id);
    }

    async fn on_line(&mut self, line: &str) {
        match rpc::parse_line(line) {
            Some(Incoming::Response { id, result }) => {
                if let Some(pending) = id
                    .as_u64()
                    .and_then(|id| self.pending.remove(&id).map(|p| (id, p)))
                {
                    self.on_response(pending.0, pending.1, result).await;
                }
            }
            Some(Incoming::Notification { method, params }) => {
                if method != "session/update" || self.replaying {
                    return;
                }
                let Some(sid) = self.session_id.as_deref() else {
                    return;
                };
                if let Some(update) = rpc::update_for(&params, sid) {
                    remember_tool_name(update, &mut self.tool_names);
                    let evs = self.translator.on_update(update);
                    self.emit_all(evs);
                }
            }
            Some(Incoming::Request { id, method, params }) => {
                if method == "session/request_permission" {
                    self.on_permission(id, &params).await;
                } else {
                    // Never leave a request unanswered: copilot would block on it.
                    self.write(rpc::method_not_found(&id)).await;
                }
            }
            None => debug!("skipping an unparsable stdout line"),
        }
    }

    async fn on_permission(&mut self, id: Value, params: &Value) {
        let options = parse_options(params);
        let ours = params.get("sessionId").and_then(Value::as_str) == self.session_id.as_deref();
        if !ours || (self.interrupted && !self.outstanding.is_empty()) {
            // Not ours, or raised after Stop (the cancel is already on its way): never shown, and
            // never auto-allowed.
            self.write(rpc::response_ok(&id, cancelled())).await;
        } else {
            let call = params.get("toolCall").unwrap_or(&Value::Null);
            let remembered = call
                .get("toolCallId")
                .and_then(Value::as_str)
                .and_then(|id| self.tool_names.get(id))
                .map(String::as_str);
            if auto_allows(self.auto, self.cfg.tools.is_some(), remembered, call) {
                self.write(permission_reply(&id, &options, true, true))
                    .await;
            } else {
                let key = rpc::id_key(&id);
                let evs = self.translator.on_permission_request(key.clone(), params);
                self.permissions.insert(key, (id, options));
                self.emit_all(evs);
            }
        }
    }

    async fn on_response(&mut self, id: u64, pending: Pending, result: Result<Value, RpcError>) {
        match pending {
            Pending::Initialize => match result {
                Ok(r) if r.get("protocolVersion").and_then(Value::as_u64) == Some(1) => {
                    self.phase = Phase::NeedSession;
                    if !self.queued.is_empty() {
                        self.begin_session().await;
                    }
                }
                Ok(_) => self.fail("Unsupported Copilot ACP version".into()),
                Err(e) => {
                    let msg = if session_error(&e, false) == NOT_SIGNED_IN {
                        NOT_SIGNED_IN.to_string()
                    } else {
                        format!("Copilot failed to initialize: {}", e.message)
                    };
                    self.fail(msg);
                }
            },
            Pending::Session => {
                // The answer ends the replay, success or not.
                self.replaying = false;
                match result {
                    Ok(r) => self.on_session_ready(&r).await,
                    Err(e) => {
                        let msg = session_error(&e, self.cfg.resume.is_some());
                        self.fail(msg);
                    }
                }
            }
            Pending::SetConfig { id: config, value } => {
                let choice = is_choice(&self.options, &config);
                match result {
                    Ok(r) => {
                        if let Some(opts) = r.get("configOptions").filter(|o| o.is_array()) {
                            self.set_options(opts.clone());
                        }
                    }
                    // A permission pin that did not stick would let tools run unasked while Xade Code
                    // shows Manual: only Auto ON may go on without it.
                    Err(e) if choice.is_none() && !self.auto => {
                        self.fail(format!(
                            "Copilot would not set {config} to {value}, so its tool calls could not be gated: {}",
                            e.message
                        ));
                        return;
                    }
                    Err(e) if choice.is_some() => {
                        self.emit(ProviderEvent::Error(format!(
                            "Copilot rejected {} {value}: {}",
                            choice.unwrap_or("model"),
                            e.message
                        )));
                    }
                    Err(e) => {
                        tracing::warn!(config, error = %e.message, "copilot rejected a config option")
                    }
                }
                self.next_config().await;
            }
            Pending::Prompt => {
                self.outstanding.remove(&id);
                let last = self.outstanding.is_empty();
                let evs = match result {
                    Ok(r) => self.translator.on_prompt_result(&r, last, self.interrupted),
                    Err(e) => self.translator.on_prompt_error(&e.message, last),
                };
                if last {
                    self.permissions.clear();
                    self.tool_names.clear();
                }
                self.emit_all(evs);
            }
        }
    }

    async fn on_session_ready(&mut self, result: &Value) {
        // `session/load` answers without a `sessionId`: it is the one we asked for.
        let sid = result
            .get("sessionId")
            .and_then(Value::as_str)
            .map(String::from)
            .or_else(|| self.cfg.resume.clone());
        let Some(sid) = sid else {
            self.fail("Copilot returned no session id".into());
            return;
        };
        self.set_options(result.get("configOptions").cloned().unwrap_or(Value::Null));
        let model_id = if !self.cfg.model_id.is_empty() {
            self.cfg.model_id.clone()
        } else {
            model_option(&self.options)
                .and_then(|o| o.get("currentValue"))
                .and_then(Value::as_str)
                .unwrap_or(AUTO)
                .to_string()
        };
        self.session_id = Some(sid.clone());
        self.emit(ProviderEvent::Started {
            provider_session_id: sid,
            model_id,
        });
        self.next_config().await;
    }

    /// Sends the next config option the session needs, then finishes setup: the queued prompts
    /// go out only once the permission pins are in place.
    async fn next_config(&mut self) {
        let wanted = wanted_option(
            &self.options,
            &self.cfg.model_id,
            self.cfg.effort,
            &self.sent,
        );
        if let (Some((config, value)), Some(sid)) = (wanted, self.session_id.clone()) {
            self.sent.insert(config.clone());
            let params = json!({"sessionId": sid, "configId": config, "value": value});
            self.request(
                "session/set_config_option",
                params,
                Pending::SetConfig { id: config, value },
            )
            .await;
            return;
        }
        self.phase = Phase::Ready;
        while let Some(text) = self.queued.pop_front() {
            self.send_prompt(text).await;
        }
    }
}

// ---- task ---------------------------------------------------------------------------------

struct Process {
    child: Child,
    pid: Option<u32>,
    cmd_rx: UnboundedReceiver<SessionCommand>,
    line_rx: UnboundedReceiver<String>,
    stderr_tail: StderrTail,
    reader: tokio::task::JoinHandle<()>,
    err_reader: tokio::task::JoinHandle<()>,
}

/// Command loop; owns the child until `Exited` is emitted.
async fn run(mut agent: Agent, mut p: Process) {
    agent.initialize().await;
    let mut requested = false;
    let mut stdout_open = true;
    let status = loop {
        if agent.closing() {
            requested = true;
            break shutdown(&mut p.child, &mut agent.stdin, p.pid).await;
        }
        tokio::select! {
            cmd = p.cmd_rx.recv() => match cmd {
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
    // The child is reaped, however it ended: whatever it started in its group must not outlive
    // the session.
    killpg(p.pid, true);

    // Let the readers drain what the child wrote before we report the exit.
    while let Ok(Some(line)) = timeout(SIGTERM_WAIT, p.line_rx.recv()).await {
        agent.on_line(&line).await;
    }
    for reader in [&mut p.reader, &mut p.err_reader] {
        match timeout(SIGTERM_WAIT, reader).await {
            Ok(Err(e)) => tracing::warn!(error = %e, "copilot reader task failed"),
            Err(_) => tracing::warn!("copilot reader task did not finish"),
            Ok(Ok(())) => {}
        }
    }

    // Whatever text the user saw streaming is kept.
    let rest = agent.translator.flush_text();
    agent.emit_all(rest);
    let code = status.and_then(|st| st.code());
    if !requested && code != Some(0) {
        let tail: Vec<String> = lock(&p.stderr_tail).iter().cloned().collect();
        agent.emit(ProviderEvent::Error(xade_core::unexpected_exit_message(
            "copilot", status, &tail,
        )));
    }
    agent.emit(ProviderEvent::Exited { code });
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn the_recorded_options_pick_by_kind_and_keep_the_integer_id() {
        // `session/request_permission` options and id as Copilot sends them.
        let p = json!({"options": [
            {"optionId": "allow_always", "name": "Allow always", "kind": "allow_always"},
            {"optionId": "allow_once", "name": "Allow once", "kind": "allow_once"},
            {"optionId": "reject_once", "name": "Reject", "kind": "reject_once"},
        ]});
        let o = parse_options(&p);
        let allow: Value =
            serde_json::from_str(&permission_reply(&json!(0), &o, true, true)).expect("json");
        assert_eq!(allow["id"], json!(0));
        assert_eq!(allow["result"]["outcome"]["optionId"], "allow_once");
        let deny: Value =
            serde_json::from_str(&permission_reply(&json!(0), &o, false, true)).expect("json");
        assert_eq!(deny["result"]["outcome"]["optionId"], "reject_once");
    }

    fn free_options(allow_all: &str, mode: &str) -> Value {
        json!([
            {"id": "mode", "currentValue": mode, "options": [
                {"value": MODE_AGENT}, {"value": "x#plan"}, {"value": "x#autopilot"}]},
            {"id": "allow_all", "currentValue": allow_all, "options": [
                {"value": "off"}, {"value": "auto"}, {"value": "on"}]},
        ])
    }

    fn want(o: &Value, model: &str, effort: Effort, sent: &[&str]) -> Option<(String, String)> {
        let sent: HashSet<String> = sent.iter().map(|s| s.to_string()).collect();
        wanted_option(o, model, effort, &sent)
    }

    fn pair(id: &str, value: &str) -> Option<(String, String)> {
        Some((id.into(), value.into()))
    }

    const D: Effort = Effort::Default;

    #[test]
    fn the_pins_come_first_in_order_and_each_is_asked_once() {
        let o = free_options("on", "x#autopilot");
        assert_eq!(want(&o, "auto", D, &[]), pair("allow_all", "off"));
        assert_eq!(
            want(&o, "auto", D, &["allow_all"]),
            pair("mode", MODE_AGENT)
        );
        assert_eq!(want(&o, "auto", D, &["allow_all", "mode"]), None);
    }

    #[test]
    fn an_already_pinned_session_needs_nothing() {
        let o = free_options("off", MODE_AGENT);
        assert_eq!(want(&o, "auto", D, &[]), None);
        // Assisted is not Manual either.
        assert_eq!(
            want(&free_options("auto", MODE_AGENT), "", D, &[]),
            pair("allow_all", "off")
        );
        assert_eq!(want(&Value::Null, "auto", Effort::High, &[]), None);
    }

    #[test]
    fn the_model_is_set_only_when_advertised_and_different() {
        let mut o = free_options("off", MODE_AGENT);
        // A Free plan advertises no model option: nothing to set, whatever the wish.
        assert_eq!(want(&o, "gpt-5", Effort::High, &[]), None);
        o.as_array_mut().expect("array").push(json!(
            {"id": "model", "currentValue": "m1", "options": [{"value": "m1"}, {"value": "m2"}]}
        ));
        assert_eq!(want(&o, "m2", D, &[]), pair("model", "m2"));
        assert_eq!(want(&o, "m1", D, &[]), None, "already current");
        assert_eq!(want(&o, "m9", D, &[]), None, "not advertised");
        assert_eq!(want(&o, "", D, &[]), None);
        assert_eq!(want(&o, "m2", D, &["model"]), None, "asked once");
    }

    #[test]
    fn a_grouped_model_found_by_category_is_set_by_its_own_id() {
        let mut o = free_options("off", MODE_AGENT);
        o.as_array_mut().expect("array").push(json!(
            {"id": "copilot_model", "category": "model", "currentValue": "a",
             "options": [{"group": "g", "name": "G", "options": [{"value": "a"}, {"value": "b"}]}]}
        ));
        assert_eq!(want(&o, "b", D, &[]), pair("copilot_model", "b"));
    }

    #[test]
    fn the_effort_follows_the_model_and_is_set_only_when_offered() {
        let mut o = free_options("off", MODE_AGENT);
        o.as_array_mut().expect("array").extend([
            json!({"id": "model", "currentValue": "m1", "options": [{"value": "m1"}, {"value": "m2"}]}),
            json!({"id": "reasoning_effort", "category": "thought_level", "currentValue": "medium",
                   "options": [{"value": "low"}, {"value": "medium"}, {"value": "high"}]}),
        ]);
        assert_eq!(
            want(&o, "m2", Effort::High, &[]),
            pair("model", "m2"),
            "model first"
        );
        assert_eq!(
            want(&o, "m2", Effort::High, &["model"]),
            pair("reasoning_effort", "high")
        );
        assert_eq!(want(&o, "m1", Effort::Medium, &[]), None, "already current");
        assert_eq!(want(&o, "m1", Effort::Max, &[]), None, "not offered");
        assert_eq!(want(&o, "m1", D, &[]), None, "Default keeps Copilot's own");
        assert_eq!(want(&o, "m1", Effort::Low, &["reasoning_effort"]), None);
        assert_eq!(is_choice(&o, "reasoning_effort"), Some("effort"));
        assert_eq!(is_choice(&o, "model"), Some("model"));
        assert_eq!(is_choice(&o, "allow_all"), None);
    }

    #[test]
    fn session_errors_read_for_the_user() {
        let e = |code, message: &str| RpcError {
            code,
            message: message.into(),
        };
        assert_eq!(
            session_error(&e(-32000, "Authentication required"), false),
            NOT_SIGNED_IN
        );
        assert_eq!(
            session_error(&e(-32603, "token auth expired"), true),
            NOT_SIGNED_IN
        );
        assert_eq!(
            session_error(&e(-32002, "Resource not found: Session x not found"), true),
            "Could not resume the Copilot conversation: Resource not found: Session x not found"
        );
        assert_eq!(
            session_error(&e(-32603, "boom"), false),
            "Copilot could not start a session: boom"
        );
    }

    #[test]
    fn the_approval_variables_are_the_two_that_skip_requests() {
        assert_eq!(
            APPROVAL_ENV,
            ["COPILOT_ALLOW_ALL", "COPILOT_ASSISTED_APPROVAL"]
        );
    }

    #[test]
    fn the_mcp_config_refers_to_the_variables_instead_of_holding_them() {
        let computer = McpSpec {
            name: xade_core::computer::SERVER_NAME.to_string(),
            command: "/apps/xade".into(),
            args: vec!["--mcp-computer".into()],
            env: vec![("XADE_COMPUTER_TOKEN".into(), "secret".into())],
        };
        let config = mcp_config(&[&computer]);
        assert!(!config.contains("secret"));
        assert_eq!(
            serde_json::from_str::<Value>(&config).expect("json"),
            json!({"mcpServers": {"xade_computer": {
                "type": "local",
                "command": "/apps/xade",
                "args": ["--mcp-computer"],
                "env": {"XADE_COMPUTER_TOKEN": "${XADE_COMPUTER_TOKEN}"},
                "tools": ["*"],
            }}})
        );
    }

    #[test]
    fn mcp_config_combines_zero_one_or_both_servers() {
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
        assert_eq!(mcp_config(&[]), r#"{"mcpServers":{}}"#);
        let tools_only: Value = serde_json::from_str(&mcp_config(&[&tools])).expect("json");
        assert_eq!(
            tools_only["mcpServers"].as_object().map(|m| m.len()),
            Some(1)
        );
        assert_eq!(
            tools_only["mcpServers"]["xade_tools"]["command"],
            "/apps/xade"
        );
        assert_eq!(
            tools_only["mcpServers"]["xade_tools"]["args"],
            json!(["--mcp-tools", "/w"])
        );
        let both: Value = serde_json::from_str(&mcp_config(&[&computer, &tools])).expect("json");
        let servers = both["mcpServers"].as_object().expect("servers");
        assert_eq!(servers.len(), 2);
        assert!(servers.contains_key("xade_computer"));
        assert!(servers.contains_key("xade_tools"));
    }

    #[test]
    fn auto_off_allows_only_the_exact_xade_check_tool_without_asking() {
        let exact = "xade_tools-xade_check";
        let call = json!({"toolCallId": "c1", "title": "xade_check", "kind": "other",
            "rawInput": {"paths": ["clean.md"]}});
        assert!(auto_allows(false, true, Some(exact), &call));
        assert!(
            !auto_allows(false, false, Some(exact), &call),
            "no tools server, no exemption"
        );
        assert!(
            !auto_allows(false, true, None, &call),
            "the permission title alone is not trusted"
        );
        let mut execute = call.clone();
        execute["kind"] = json!("execute");
        assert!(!auto_allows(false, true, Some(exact), &execute));
        let mut extra = call.clone();
        extra["rawInput"] = json!({"paths": ["clean.md"], "command": "xade_check"});
        assert!(!auto_allows(false, true, Some(exact), &extra));
        let mut non_string = call.clone();
        non_string["rawInput"] = json!({"paths": ["clean.md", 1]});
        assert!(!auto_allows(false, true, Some(exact), &non_string));
        assert!(!auto_allows(
            false,
            true,
            Some("xade_computer-computer"),
            &call
        ));
        assert!(!auto_allows(false, true, Some("Bash"), &call));
        assert!(
            auto_allows(true, false, None, &execute),
            "Auto allows every call"
        );
    }

    #[test]
    fn only_the_first_tool_call_names_a_call_and_updates_do_not_rename_it() {
        let mut names = HashMap::new();
        remember_tool_name(
            &json!({"sessionUpdate": "tool_call", "toolCallId": "c2",
                "title": "xade_computer-computer"}),
            &mut names,
        );
        remember_tool_name(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": "c2",
                "title": "xade_tools-xade_check"}),
            &mut names,
        );
        remember_tool_name(
            &json!({"sessionUpdate": "tool_call", "toolCallId": "c2",
                "title": "xade_tools-xade_check"}),
            &mut names,
        );
        assert_eq!(
            names.get("c2").map(String::as_str),
            Some("xade_computer-computer")
        );
        let call = json!({"toolCallId": "c2", "title": "xade_tools-xade_check",
            "kind": "other", "rawInput": {"paths": ["clean.md"]}});
        assert!(
            !auto_allows(false, true, names.get("c2").map(String::as_str), &call),
            "a later update cannot rename another call to our check tool"
        );
    }
}
