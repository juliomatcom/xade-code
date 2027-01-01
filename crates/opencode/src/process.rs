//! One `opencode acp` child per session: spawn, a stdout/stderr reader each, and one task that owns
//! the child and its stdin, speaks JSON-RPC and turns what comes back into `ProviderEvent`s.
//!
//! One `session/prompt` runs at a time; a prompt sent meanwhile steers it. OpenCode can also work
//! with no prompt running (a background subagent reporting back), and nothing marks the end of
//! that: such a "synthetic" turn is ended after a quiet period.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;
use tokio::time::{sleep, sleep_until, timeout, Instant};
use tracing::debug;
use xade_core::computer::SERVER_NAME;
use xade_core::proc::LeadGroup;
use xade_core::{
    Effort, McpSpec, ProviderError, ProviderEvent, SessionCommand, SessionHandle, SpawnConfig,
    UsageTotals,
};

use crate::translate::Translator;
use xade_acp::config::config_option;
use xade_acp::io::{
    killpg, lock, read_stderr, read_stdout, shutdown, shutdown_with, StderrTail, SIGTERM_WAIT,
};
use xade_acp::permission::{cancelled, parse_options, permission_reply, PermOption};
use xade_acp::rpc::{self, Incoming, RpcError};

/// Shorter grace when Stop recycles the child to kill a background subagent.
const RECYCLE_WAIT: Duration = Duration::from_millis(500);
/// How long a turn with no prompt behind it must stay silent to count as over.
pub const QUIET_PERIOD: Duration = Duration::from_secs(5);
/// How long the mid-turn `debug agents --standalone` probe may run.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

const CONFIG_ENV: &str = "OPENCODE_CONFIG_CONTENT";
/// What Auto OFF makes OpenCode ask about. Reading (and `external_directory`, which a fork's
/// hand-off needs) stays as the user configured it.
const ASK_ACTIONS: [&str; 8] = [
    "shell",
    "edit",
    "write",
    "patch",
    "webfetch",
    "websearch",
    "execute",
    "generate_image",
];
/// The permission action of the `computer` tool, `<server>_<tool>`.
const COMPUTER_ACTION: &str = "xade_computer_computer";
/// Built-in agents whose own rules would otherwise come after ours.
const ASK_AGENTS: [&str; 3] = ["build", "explore", "general"];

const UPDATE_REQUIRED: &str = "OpenCode 2.0 or newer is required; please update OpenCode.";
const NOT_SIGNED_IN: &str =
    "OpenCode is not signed in. Run `opencode auth login` in a terminal to sign in.";

type Events = UnboundedSender<ProviderEvent>;

struct Spawned {
    child: Child,
    pid: Option<u32>,
    stdin: ChildStdin,
    line_rx: UnboundedReceiver<String>,
    stderr_tail: StderrTail,
    reader: tokio::task::JoinHandle<()>,
    err_reader: tokio::task::JoinHandle<()>,
}

fn spawn_child(
    binary: &Path,
    cwd: &Path,
    config_env: Option<&str>,
    shell_wiring: Option<&xade_core::ShellWiring>,
) -> Result<Spawned, ProviderError> {
    let mut command = Command::new(binary);
    command
        .arg("acp")
        .current_dir(cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .lead_group();
    if let Some(config) = config_env {
        command.env(CONFIG_ENV, config);
    }
    if let Some(wiring) = shell_wiring {
        command.envs(wiring.env_for(xade_core::ProviderId::OpenCode));
    }
    let mut child = {
        let _guard = xade_core::proc::spawn_guard();
        command.spawn()
    }
    .map_err(|e| ProviderError::Spawn(e.to_string()))?;
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(ProviderError::Spawn("child stdio unavailable".into()));
    };
    let pid = child.id();
    let (line_tx, line_rx) = mpsc::unbounded_channel();
    let stderr_tail: StderrTail = Arc::default();
    let reader = tokio::spawn(read_stdout(stdout, line_tx, "opencode"));
    let err_reader = tokio::spawn(read_stderr(stderr, stderr_tail.clone(), "opencode"));
    Ok(Spawned {
        child,
        pid,
        stdin,
        line_rx,
        stderr_tail,
        reader,
        err_reader,
    })
}

/// Spawns the child and its tasks. Must be called inside a tokio runtime. Nothing is sent to
/// OpenCode but `initialize` until the first prompt: the session is created lazily.
///
/// With Auto OFF the child also gets permission rules in `OPENCODE_CONFIG_CONTENT`; with Auto ON
/// its environment is left as it is, so the user's own rules (a `deny` above all) apply.
pub fn spawn_session(
    binary: &Path,
    cfg: SpawnConfig,
    quiet: Duration,
) -> Result<SessionHandle, ProviderError> {
    spawn_session_with_config(binary, cfg, quiet, None)
}

/// [`spawn_session`] with `extra_config` (a JSON object, such as a `provider` entry) merged into
/// the child's `OPENCODE_CONFIG_CONTENT` in both Auto modes; see [`merge_config_json`]. The merged
/// text is kept so a Stop-recycle respawn runs with the same config.
pub fn spawn_session_with_config(
    binary: &Path,
    cfg: SpawnConfig,
    quiet: Duration,
    extra_config: Option<Value>,
) -> Result<SessionHandle, ProviderError> {
    spawn_session_with_config_and_instructions(binary, cfg, quiet, extra_config, None)
}

/// [`spawn_session_with_config`] with an instruction file already written by the caller (Local),
/// even when `cfg.instructions` is `None`; the returned handle reports whether the merged config
/// really kept that path.
pub fn spawn_session_with_config_and_instructions(
    binary: &Path,
    cfg: SpawnConfig,
    quiet: Duration,
    extra_config: Option<Value>,
    instruction_file: Option<&Path>,
) -> Result<SessionHandle, ProviderError> {
    let existing = std::env::var_os(CONFIG_ENV)
        .map(|v| {
            v.into_string()
                .map_err(|_| config_error(what(!cfg.auto_mode), "it is not UTF-8"))
        })
        .transpose()?;
    let extra_config = with_servers(extra_config, cfg.computer_use.as_ref(), cfg.tools.as_ref());
    let (mut extra_config, written_instruction_path) =
        with_instructions(extra_config, cfg.instructions.as_deref());
    let instruction_path = written_instruction_path
        .or_else(|| instruction_file.map(|path| path.to_string_lossy().into_owned()));
    if let Some(path) = &instruction_path {
        let mut extra = extra_config.unwrap_or_else(|| json!({}));
        deep_merge(&mut extra, &json!({"instructions": [path]}));
        extra_config = Some(extra);
    }
    let config_env = merge_config_json(existing.as_deref(), extra_config.as_ref(), !cfg.auto_mode)?;
    let clean_config_env = if cfg.auto_mode {
        None
    } else {
        merge_config_json(existing.as_deref(), extra_config.as_ref(), false)?
    };
    let instructions_delivered = instruction_path.as_deref().is_some_and(|path| {
        config_env
            .as_deref()
            .and_then(|env| serde_json::from_str::<Value>(env).ok())
            .and_then(|v| v.get("instructions")?.as_array().cloned())
            .is_some_and(|list| list.iter().any(|item| item.as_str() == Some(path)))
    });
    let spawned = spawn_child(
        binary,
        &cfg.cwd,
        config_env.as_deref(),
        cfg.shell_wiring.as_ref(),
    )?;

    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (probe_tx, probe_rx) = mpsc::unbounded_channel();
    tokio::spawn(run(
        Agent::new(cfg, quiet, spawned.stdin, ev_tx),
        Process {
            binary: binary.to_path_buf(),
            config_env,
            clean_config_env,
            child: spawned.child,
            pid: spawned.pid,
            cmd_rx,
            line_rx: spawned.line_rx,
            probe_tx,
            probe_rx,
            probe_cancel: None,
            probe_task: None,
            stderr_tail: spawned.stderr_tail,
            reader: spawned.reader,
            err_reader: spawned.err_reader,
        },
    ));
    Ok(SessionHandle {
        commands: cmd_tx,
        events: ev_rx,
        instructions_delivered,
    })
}

// ---- pure helpers -------------------------------------------------------------------------

fn config_error(what: &str, why: &str) -> ProviderError {
    ProviderError::Protocol(format!("cannot {what}: {CONFIG_ENV} is set and {why}"))
}

fn bad_config(why: &str) -> ProviderError {
    config_error(what(true), why)
}

/// What a config error refused to do: the auto-off rules, or only the merge of `extra`.
fn what(auto_off: bool) -> &'static str {
    if auto_off {
        "turn Auto off"
    } else {
        "add the provider config"
    }
}

/// `extra` plus Xade Code's MCP servers. They go in the config, not in ACP's `mcpServers`:
/// there OpenCode only offers MCP tools inside Code Mode scripts, which would also store what
/// the model types. User-configured servers in `extra` and the environment are kept.
fn with_servers(
    extra: Option<Value>,
    computer_use: Option<&McpSpec>,
    tools: Option<&McpSpec>,
) -> Option<Value> {
    let mut servers = Map::new();
    for spec in [computer_use, tools].into_iter().flatten() {
        let mut command = vec![spec.command.to_string_lossy().into_owned()];
        command.extend(spec.args.iter().cloned());
        let environment: Map<String, Value> = spec
            .env
            .iter()
            .map(|(name, value)| (name.clone(), Value::String(value.clone())))
            .collect();
        servers.insert(
            spec.name.clone(),
            json!({"type": "local", "command": command, "environment": environment, "codemode": false}),
        );
    }
    if servers.is_empty() {
        return extra;
    }
    let mut extra = extra.unwrap_or_else(|| json!({}));
    deep_merge(&mut extra, &json!({"mcp": {"servers": servers}}));
    Some(extra)
}

/// Adds the instruction file for `text` to the child's inline config, or leaves the config as
/// it was when the file could not be written. The merge appends it to any top-level
/// `instructions` array the user already has.
fn with_instructions(extra: Option<Value>, text: Option<&str>) -> (Option<Value>, Option<String>) {
    let Some(text) = text else {
        return (extra, None);
    };
    let path = match xade_acp::instructions::write_file(xade_acp::instructions::OPENCODE_FILE, text)
    {
        Ok(path) => path,
        Err(e) => {
            tracing::warn!(error = %e, "could not write OpenCode instructions; starting without them");
            return (extra, None);
        }
    };
    let rendered = path.to_string_lossy().into_owned();
    let mut extra = extra.unwrap_or_else(|| json!({}));
    deep_merge(&mut extra, &json!({"instructions": [rendered.clone()]}));
    (Some(extra), Some(rendered))
}

/// The `OPENCODE_CONFIG_CONTENT` for a child: `existing` (the user's own) deep-merged with
/// `extra` (objects merge key by key; anything else in `extra` replaces, except top-level
/// `instructions` which appends), and with `auto_off` the `ask` rules of [`add_ask_rules`] on
/// top. `None` when there is nothing to add, so the child keeps the user's environment untouched.
pub fn merge_config_json(
    existing: Option<&str>,
    extra: Option<&Value>,
    auto_off: bool,
) -> Result<Option<String>, ProviderError> {
    if extra.is_none() && !auto_off {
        return Ok(None);
    }
    let mut config = parse_existing(existing, what(auto_off))?;
    if let Some(extra) = extra {
        let mut extra = extra.clone();
        // Top-level `instructions` is a list Xade appends to the user's own list, never replaces.
        let instructions = extra
            .as_object_mut()
            .and_then(|o| o.remove("instructions"))
            .and_then(|value| match value {
                Value::Array(list) => Some(list),
                _ => {
                    tracing::warn!(
                        "top-level `instructions` is not a list; skipping Xade's instructions"
                    );
                    None
                }
            });
        // `permissions` is a rule list where the last match wins: `extra`'s rules go in front so
        // the user's own rules still override them, instead of being replaced like other arrays.
        let rules = extra
            .as_object_mut()
            .and_then(|o| o.remove("permissions"))
            .and_then(|r| match r {
                Value::Array(list) => Some(list),
                _ => None,
            });
        deep_merge(&mut config, &extra);
        if let Some(rules) = rules {
            let root = config
                .as_object_mut()
                .ok_or_else(|| config_error(what(auto_off), "it is not a JSON object"))?;
            let slot = root.entry("permissions").or_insert_with(|| json!([]));
            let mut list = slot.as_array().cloned().ok_or_else(|| {
                config_error(what(auto_off), "a `permissions` in it is not a list")
            })?;
            list.splice(0..0, rules);
            *slot = Value::Array(list);
        }
        if let Some(instructions) = instructions {
            let root = config
                .as_object_mut()
                .ok_or_else(|| config_error(what(auto_off), "it is not a JSON object"))?;
            match root.get_mut("instructions") {
                None | Some(Value::Null) => {
                    root.insert("instructions".into(), Value::Array(instructions));
                }
                Some(Value::Array(list)) => list.extend(instructions),
                Some(_) => {
                    tracing::warn!("top-level `instructions` is not a list; leaving it unchanged");
                }
            }
        }
    }
    if auto_off {
        // Our MCP tool runs unasked unless it has a rule of its own.
        let computer = extra
            .and_then(|e| e.pointer("/mcp/servers"))
            .is_some_and(|s| s.get(SERVER_NAME).is_some());
        let mut actions = ASK_ACTIONS.to_vec();
        actions.extend(computer.then_some(COMPUTER_ACTION));
        add_ask_rules(&mut config, &actions)?;
    }
    Ok(Some(config.to_string()))
}

fn parse_existing(existing: Option<&str>, what: &str) -> Result<Value, ProviderError> {
    match existing.map(str::trim).filter(|s| !s.is_empty()) {
        Some(text) => {
            let value: Value = serde_json::from_str(text)
                .map_err(|_| config_error(what, "it is not valid JSON"))?;
            if value.is_object() {
                Ok(value)
            } else {
                Err(config_error(what, "it is not a JSON object"))
            }
        }
        None => Ok(json!({})),
    }
}

fn deep_merge(base: &mut Value, extra: &Value) {
    match (base, extra) {
        (Value::Object(base), Value::Object(extra)) => {
            for (key, value) in extra {
                match base.get_mut(key) {
                    Some(slot) => deep_merge(slot, value),
                    None => {
                        base.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        (slot, value) => *slot = value.clone(),
    }
}

/// `existing` (the user's own `OPENCODE_CONFIG_CONTENT`) with an `ask` rule appended for every
/// guarded action, at the top level and for each built-in agent. The inline config is merged last
/// and the last matching rule wins, so only `ask` is ever added (never `allow`). With Auto OFF a
/// user's `deny` rule for a guarded action therefore becomes an `ask` prompt rather than a silent
/// block. Turning Auto ON mid-turn probes the clean `build` rules before auto-allowing, so hidden
/// `deny` rules keep asking; the idle respawn still starts a clean process where user `deny`
/// rules apply directly. Anything that cannot be extended safely is an error, never silently
/// dropped.
fn add_ask_rules(config: &mut Value, actions: &[&str]) -> Result<(), ProviderError> {
    let rules: Vec<Value> = actions
        .iter()
        .map(|a| json!({"action": a, "resource": "*", "effect": "ask"}))
        .collect();
    let append = |scope: &mut Map<String, Value>| {
        scope
            .entry("permissions")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .map(|list| list.extend(rules.iter().cloned()))
            .ok_or_else(|| bad_config("a `permissions` in it is not a list"))
    };
    let root = config
        .as_object_mut()
        .ok_or_else(|| bad_config("it is not a JSON object"))?;
    append(root)?;
    let agents = root
        .entry("agents")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| bad_config("`agents` in it is not an object"))?;
    for name in ASK_AGENTS {
        let agent = agents
            .entry(name)
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or_else(|| bad_config("an agent in it is not an object"))?;
        append(agent)?;
    }
    Ok(())
}

/// Whether `debug agents --standalone` shows no hidden `deny` on `build` for an action Auto
/// could auto-allow. Unrelated denies such as `browser` or `skill` do not block.
fn probe_output_is_safe(stdout: &str, computer_use: bool) -> bool {
    let Ok(Value::Array(agents)) = serde_json::from_str::<Value>(stdout) else {
        return false;
    };
    let Some(build) = agents
        .iter()
        .find(|agent| agent.get("id").and_then(Value::as_str) == Some("build"))
    else {
        return false;
    };
    let Some(permissions) = build.get("permissions").and_then(Value::as_array) else {
        return false;
    };
    !permissions.iter().any(|rule| {
        rule.get("effect").and_then(Value::as_str) == Some("deny")
            && rule
                .get("action")
                .and_then(Value::as_str)
                .is_some_and(|action| {
                    action.contains('*')
                        || action.contains('?')
                        || ASK_ACTIONS.contains(&action)
                        || (computer_use && action == COMPUTER_ACTION)
                })
    })
}

/// The `effort` option value. `Default` is a value too: a resumed session keeps its last effort.
fn effort_value(effort: Effort) -> &'static str {
    effort.cli_value().unwrap_or("default")
}

/// The major number of `agentInfo.version`.
fn major_version(version: &str) -> Option<u64> {
    version
        .trim_start_matches('v')
        .split('.')
        .next()?
        .parse()
        .ok()
}

/// Why an `initialize` result cannot be used. Version 1 reads another permission key, so it would
/// run ungated with Auto OFF: an unknown version is refused too.
fn unsupported(init: &Value) -> Option<&'static str> {
    if init.get("protocolVersion").and_then(Value::as_u64) != Some(1) {
        return Some("Unsupported OpenCode ACP version");
    }
    let major = init
        .pointer("/agentInfo/version")
        .and_then(Value::as_str)
        .and_then(major_version);
    (!major.is_some_and(|m| m >= 2)).then_some(UPDATE_REQUIRED)
}

/// User-facing text for a failed `initialize`, `session/new` or `session/resume`.
fn session_error(err: &RpcError, resuming: bool) -> String {
    if err.code == -32000 || err.message.to_lowercase().contains("auth") {
        NOT_SIGNED_IN.to_string()
    } else if resuming {
        format!(
            "Could not resume the OpenCode conversation: {}",
            err.message
        )
    } else {
        format!("OpenCode could not start a session: {}", err.message)
    }
}

// ---- protocol state -----------------------------------------------------------------------

enum Pending {
    Initialize,
    Session,
    SetConfig { id: &'static str, value: String },
    Prompt,
    Steer { text: String, epoch: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProbeState {
    Idle,
    Probing,
    Done(bool),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Handshaking,
    /// Initialized; no session yet (created on the first prompt).
    NeedSession,
    /// `session/new` or `session/resume` sent, or its config options being set.
    CreatingSession,
    Ready,
    Closing,
}

struct HeldPermission {
    key: String,
    id: Value,
    options: Vec<PermOption>,
    params: Value,
}

struct Agent {
    cfg: SpawnConfig,
    stdin: Option<ChildStdin>,
    events: Events,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    phase: Phase,
    session_id: Option<String>,
    auto: bool,
    /// The Auto state the user last asked for; a probe result applies only while still true.
    auto_requested: bool,
    /// The mid-turn clean-config probe state for an Auto OFF process, cached once per process.
    probe: ProbeState,
    translator: Translator,
    /// Latest `configOptions` from OpenCode.
    options: Value,
    /// Config options still to set, in order: the model first (it decides the effort levels).
    stages: VecDeque<&'static str>,

    /// The `session/prompt` request that is running.
    prompt: Option<u64>,
    /// Its answer, kept until every steer sent into it was answered: a refused steer must follow
    /// as the next prompt of the same turn.
    answer: Option<Result<Value, RpcError>>,
    steers: usize,
    /// Bumped by Stop, so a steer answered later never starts anything.
    steer_epoch: u64,
    /// Refused steers waiting to run ahead of any later-queued prompts, in their own order.
    refused_steers: VecDeque<String>,
    /// Prompts waiting: for the session, or for the running prompt to end.
    queued: VecDeque<String>,
    /// Stop was asked of the running prompt.
    interrupted: bool,
    /// Stop was asked since the last prompt was sent: permission requests that still arrive with
    /// no prompt running are cancelled.
    stopped: bool,
    /// Permission requests shown to the user: key -> (original JSON id, options, from child).
    permissions: HashMap<String, (Value, Vec<PermOption>, bool)>,
    /// Main-session requests held while the Auto probe runs, in arrival order.
    held_permissions: VecDeque<HeldPermission>,

    /// A turn with no prompt behind it is in progress.
    synthetic: bool,
    /// Whether this child process has seen a subagent call or child-session frame: `session/cancel`
    /// cannot stop background subagents, so Stop kills and recycles the child when set.
    saw_subagent: bool,
    /// Set by Stop when the child must be killed and replaced with a fresh `acp` child resuming the
    /// same session.
    needs_recycle: bool,
    /// Tool calls that updates reported as unfinished. A permission request adds none: its call
    /// may never get an update.
    running: HashSet<String>,
    quiet: Duration,
    /// When the synthetic turn ends if nothing else arrives.
    deadline: Option<Instant>,
}

impl Agent {
    fn new(cfg: SpawnConfig, quiet: Duration, stdin: ChildStdin, events: Events) -> Self {
        Self {
            auto: cfg.auto_mode,
            auto_requested: cfg.auto_mode,
            probe: ProbeState::Idle,
            cfg,
            stdin: Some(stdin),
            events,
            next_id: 1,
            pending: HashMap::new(),
            phase: Phase::Handshaking,
            session_id: None,
            translator: Translator::new(),
            options: Value::Null,
            stages: VecDeque::new(),
            prompt: None,
            answer: None,
            steers: 0,
            steer_epoch: 0,
            refused_steers: VecDeque::new(),
            queued: VecDeque::new(),
            interrupted: false,
            stopped: false,
            permissions: HashMap::new(),
            held_permissions: VecDeque::new(),
            synthetic: false,
            saw_subagent: false,
            needs_recycle: false,
            running: HashSet::new(),
            quiet,
            deadline: None,
        }
    }

    fn reset_for_recycle(&mut self, resume_id: Option<String>, stdin: ChildStdin) {
        self.cfg.resume = resume_id;
        self.stdin = Some(stdin);
        self.next_id = 1;
        self.pending.clear();
        self.phase = Phase::Handshaking;
        self.session_id = None;
        self.options = Value::Null;
        self.stages.clear();
        self.prompt = None;
        self.answer = None;
        self.steers = 0;
        self.steer_epoch += 1;
        self.interrupted = false;
        self.stopped = false;
        self.permissions.clear();
        self.held_permissions.clear();
        self.end_synthetic();
        self.saw_subagent = false;
        // `auto`, `auto_requested` and `probe` stay: the recycled child uses the same
        // `config_env` and `cfg.auto_mode`.
    }

    fn has_queued(&self) -> bool {
        !self.refused_steers.is_empty() || !self.queued.is_empty()
    }

    fn pop_queued(&mut self) -> Option<String> {
        self.refused_steers
            .pop_front()
            .or_else(|| self.queued.pop_front())
    }

    fn clear_queued(&mut self) {
        self.refused_steers.clear();
        self.queued.clear();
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

    /// Whether the UI is waiting for a `TurnComplete`.
    fn mid_turn(&self) -> bool {
        self.prompt.is_some() || self.synthetic || self.has_queued()
    }

    async fn write(&mut self, line: String) {
        let Some(w) = self.stdin.as_mut() else {
            debug!("opencode stdin is closed; dropping a frame");
            return;
        };
        let res = match w.write_all(line.as_bytes()).await {
            Ok(()) => w.flush().await,
            Err(e) => Err(e),
        };
        if let Err(e) = res {
            self.stdin = None;
            self.emit(ProviderEvent::Error(format!(
                "write to opencode failed: {e}"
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
        let params = json!({
            "protocolVersion": 1,
            "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
            "clientInfo": {"name": "xade", "version": env!("CARGO_PKG_VERSION")},
        });
        self.request("initialize", params, Pending::Initialize)
            .await;
    }

    /// Reports an error that ends the session: waiting prompts fail as one turn, then the task
    /// shuts the child down and emits `Exited`.
    fn fail(&mut self, msg: String) {
        self.emit(ProviderEvent::Error(msg));
        if self.mid_turn() {
            self.clear_queued();
            self.prompt = None;
            self.synthetic = false;
            self.emit(ProviderEvent::TurnComplete {
                usage: UsageTotals::default(),
                is_error: true,
                interrupted: false,
            });
        }
        self.phase = Phase::Closing;
    }

    async fn on_command(&mut self, cmd: SessionCommand) -> bool {
        if self.closing() {
            return false;
        }
        let mut start_probe = false;
        match cmd {
            SessionCommand::SendPrompt(text) => {
                if self.phase == Phase::Ready {
                    self.send(text).await;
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
                if let Some((id, options, _)) = self.permissions.remove(&request_id) {
                    self.write(permission_reply(&id, &options, allow, false))
                        .await;
                }
            }
            SessionCommand::SetAutoMode(on) => {
                // A process spawned with Auto OFF carries injected `ask` rules that turned user
                // `deny` rules into prompts. Auto ON is safe only after a deny-safe probe of the
                // clean `build` rules; main-session requests then auto-allow, while child-session
                // requests keep asking. The actor still respawns this process clean once idle.
                self.auto_requested = on;
                if !on {
                    self.auto = false;
                    self.flush_held_permissions();
                } else if self.cfg.auto_mode {
                    self.auto = true;
                    self.allow_pending(true).await;
                } else {
                    match self.probe {
                        ProbeState::Done(true) => {
                            self.auto = true;
                            self.allow_pending(false).await;
                        }
                        ProbeState::Done(false) | ProbeState::Probing => {}
                        ProbeState::Idle => {
                            self.probe = ProbeState::Probing;
                            start_probe = true;
                        }
                    }
                }
            }
            SessionCommand::Shutdown => {}
        }
        start_probe
    }

    /// Answers every shown permission with `allow` (once), optionally including child sessions.
    async fn allow_pending(&mut self, include_child: bool) {
        let keys: Vec<String> = self
            .permissions
            .iter()
            .filter(|(_, (_, _, is_child))| include_child || !*is_child)
            .map(|(key, _)| key.clone())
            .collect();
        for key in keys {
            if let Some((id, options, _)) = self.permissions.remove(&key) {
                self.write(permission_reply(&id, &options, true, false))
                    .await;
            }
        }
    }

    /// Shows held main-session permission requests to the user in arrival order.
    fn flush_held_permissions(&mut self) {
        let held: Vec<HeldPermission> = self.held_permissions.drain(..).collect();
        for permission in held {
            let evs = self
                .translator
                .on_permission_request(permission.key.clone(), &permission.params);
            self.permissions
                .insert(permission.key, (permission.id, permission.options, false));
            self.emit_turn(evs);
        }
    }

    /// Answers held main-session requests with `allow` once.
    async fn allow_held_permissions(&mut self) {
        let held: Vec<HeldPermission> = self.held_permissions.drain(..).collect();
        for permission in held {
            self.write(permission_reply(
                &permission.id,
                &permission.options,
                true,
                false,
            ))
            .await;
        }
    }

    async fn on_probe_result(&mut self, safe: bool) {
        self.probe = ProbeState::Done(safe);
        if safe && self.auto_requested && !self.closing() {
            self.auto = true;
            self.allow_held_permissions().await;
            self.allow_pending(false).await;
        } else if !self.closing() {
            self.flush_held_permissions();
        }
    }

    /// A prompt for the ready session: starts one, steers the running one, or waits behind a
    /// Stop or an earlier waiting prompt.
    async fn send(&mut self, text: String) {
        if self.prompt.is_none() {
            self.start_prompt(text).await;
        } else if self.interrupted || self.answer.is_some() || self.has_queued() {
            self.queued.push_back(text);
        } else {
            let Some(sid) = self.session_id.clone() else {
                return;
            };
            let evs = self.translator.flush_text();
            self.emit_all(evs);
            let params = json!({"sessionId": sid, "prompt": [{"type": "text", "text": text}]});
            self.steers += 1;
            let epoch = self.steer_epoch;
            self.request("_session/steering", params, Pending::Steer { text, epoch })
                .await;
        }
    }

    async fn start_prompt(&mut self, text: String) {
        if self.closing() {
            return;
        }
        let Some(sid) = self.session_id.clone() else {
            return;
        };
        if self.synthetic {
            // The new prompt takes the turn over; what was said so far stays its own block.
            self.end_synthetic();
            let evs = self.translator.flush_text();
            self.emit_all(evs);
        }
        self.interrupted = false;
        self.stopped = false;
        let params = json!({"sessionId": sid, "prompt": [{"type": "text", "text": text}]});
        let id = self
            .request("session/prompt", params, Pending::Prompt)
            .await;
        self.prompt = Some(id);
    }

    async fn cancel_permissions(&mut self) {
        let pending: Vec<_> = self.permissions.drain().collect();
        for (_, (id, _, _)) in pending {
            self.write(rpc::response_ok(&id, cancelled())).await;
        }
        let held: Vec<_> = self.held_permissions.drain(..).collect();
        for permission in held {
            self.write(rpc::response_ok(&permission.id, cancelled()))
                .await;
        }
    }

    async fn interrupt(&mut self) {
        if self.phase != Phase::Ready {
            if self.has_queued() {
                // Nothing was sent yet; without this the UI would stay "Streaming".
                self.clear_queued();
                self.emit(ProviderEvent::TurnComplete {
                    usage: UsageTotals::default(),
                    is_error: false,
                    interrupted: true,
                });
            }
            return;
        }
        if self.prompt.is_none() && !self.synthetic {
            return;
        }
        self.clear_queued();
        self.steer_epoch += 1;
        self.steers = 0;
        self.stopped = true;
        // `session/cancel` only cancels the active ACP prompt fiber: it cannot stop a background
        // subagent or a no-prompt follow-up. Kill and recycle the child instead, keeping this
        // `SessionHandle` alive and resuming the same session on the next prompt.
        if self.synthetic || self.saw_subagent {
            self.permissions.clear();
            self.held_permissions.clear();
            self.prompt = None;
            self.answer = None;
            self.interrupted = false;
            self.end_synthetic();
            self.saw_subagent = false;
            let evs = self.translator.finish_turn(true);
            self.emit_all(evs);
            self.needs_recycle = true;
            return;
        }
        // ACP: the client answers every pending request when it cancels.
        self.cancel_permissions().await;
        if let Some(sid) = self.session_id.clone() {
            self.write(rpc::notification(
                "session/cancel",
                json!({"sessionId": sid}),
            ))
            .await;
        }
        self.interrupted = true;
        // The prompt had already answered and was only waiting for a steer.
        if let Some(answer) = self.answer.take() {
            self.finish_prompt(answer).await;
        }
    }

    /// The running prompt answered and no steer is outstanding.
    async fn finish_prompt(&mut self, result: Result<Value, RpcError>) {
        self.prompt = None;
        let interrupted = std::mem::take(&mut self.interrupted);
        let clean = !interrupted
            && result.as_ref().is_ok_and(|r| {
                matches!(
                    r.get("stopReason").and_then(Value::as_str),
                    None | Some("end_turn")
                )
            });
        let chain = self.has_queued() && !self.closing();
        // After a clean end only a background subagent can still be waiting for an answer;
        // otherwise OpenCode has given up on whatever it asked.
        if !clean {
            self.cancel_permissions().await;
        }
        let waiting = (!self.permissions.is_empty() || !self.held_permissions.is_empty()) && !chain;
        let last = !chain && !waiting;
        let evs = match result {
            Ok(r) => self.translator.on_prompt_result(&r, last, interrupted),
            Err(e) => self.translator.on_prompt_error(&e.message, last),
        };
        self.running.clear();
        self.emit_all(evs);
        if chain {
            if let Some(next) = self.pop_queued() {
                self.start_prompt(next).await;
            }
        } else if waiting {
            // The turn stays open: ending it would drop the request from the UI.
            self.synthetic = true;
        }
    }

    fn end_synthetic(&mut self) {
        self.synthetic = false;
        self.deadline = None;
        self.running.clear();
    }

    /// Restarts the quiet period of a synthetic turn; it does not run while OpenCode waits for
    /// us or a tool is known to be working.
    fn rearm(&mut self) {
        self.deadline = (self.synthetic
            && self.permissions.is_empty()
            && self.held_permissions.is_empty()
            && self.running.is_empty())
        .then(|| Instant::now() + self.quiet);
    }

    fn on_quiet(&mut self) {
        self.end_synthetic();
        let evs = self.translator.finish_turn(false);
        self.emit_all(evs);
    }

    /// Emits translated events; output with no prompt running opens a synthetic turn.
    fn emit_turn(&mut self, evs: Vec<ProviderEvent>) {
        let output = evs.iter().any(|e| {
            matches!(
                e,
                ProviderEvent::TextDelta(_)
                    | ProviderEvent::ThinkingProgress { .. }
                    | ProviderEvent::AssistantText { .. }
                    | ProviderEvent::ToolUse { .. }
                    | ProviderEvent::PermissionRequest { .. }
            )
        });
        if output && self.phase == Phase::Ready && self.prompt.is_none() {
            self.synthetic = true;
        }
        self.emit_all(evs);
    }

    fn track(&mut self, update: &Value) {
        if !matches!(
            update.get("sessionUpdate").and_then(Value::as_str),
            Some("tool_call" | "tool_call_update")
        ) {
            return;
        }
        let Some(id) = update.get("toolCallId").and_then(Value::as_str) else {
            return;
        };
        match update.get("status").and_then(Value::as_str) {
            Some("pending" | "in_progress") => {
                self.running.insert(id.to_string());
            }
            Some(_) => {
                self.running.remove(id);
            }
            None => {}
        }
    }

    async fn begin_session(&mut self) {
        self.phase = Phase::CreatingSession;
        let cwd = std::path::absolute(&self.cfg.cwd).unwrap_or_else(|_| self.cfg.cwd.clone());
        let cwd = cwd.to_string_lossy().into_owned();
        match self.cfg.resume.clone() {
            Some(sid) => {
                let params = json!({"sessionId": sid, "cwd": cwd, "mcpServers": []});
                self.request("session/resume", params, Pending::Session)
                    .await;
            }
            None => {
                let params = json!({"cwd": cwd, "mcpServers": []});
                self.request("session/new", params, Pending::Session).await;
            }
        }
    }

    async fn on_line(&mut self, line: &str) {
        match rpc::parse_line(line) {
            Some(Incoming::Response { id, result }) => {
                if let Some((id, pending)) = id
                    .as_u64()
                    .and_then(|id| self.pending.remove(&id).map(|p| (id, p)))
                {
                    self.on_response(id, pending, result).await;
                }
            }
            Some(Incoming::Notification { method, params }) => {
                if method != "session/update" {
                    return;
                }
                let Some(sid) = self.session_id.as_deref() else {
                    return;
                };
                if let Some(update) = rpc::update_for(&params, sid) {
                    if is_subagent_update(update) {
                        self.saw_subagent = true;
                    }
                    let evs = self.translator.on_update(update);
                    self.emit_turn(evs);
                    // After `emit_turn`, which may open a turn. An update trailing one is not
                    // tracked: nothing may ever finish it, and it would hold the next turn open.
                    if self.prompt.is_some() || self.synthetic {
                        self.track(update);
                    }
                }
            }
            Some(Incoming::Request { id, method, params }) => {
                if method == "session/request_permission" {
                    self.on_permission(id, &params).await;
                } else {
                    // Never leave a request unanswered: OpenCode would block on it.
                    self.write(rpc::method_not_found(&id)).await;
                }
            }
            None => debug!("skipping an unparsable stdout line"),
        }
    }

    async fn on_permission(&mut self, id: Value, params: &Value) {
        if self.closing() {
            return;
        }
        let options = parse_options(params);
        let ours = params.get("sessionId").and_then(Value::as_str) == self.session_id.as_deref();
        let is_child = params
            .pointer("/toolCall/_meta/opencode~1child-session")
            .is_some();
        if ours && is_child {
            self.saw_subagent = true;
        }
        let after_stop = if self.prompt.is_some() {
            self.interrupted
        } else {
            self.stopped
        };
        if !ours || after_stop {
            // Not ours, or raised after Stop: never shown, and never auto-allowed.
            self.write(rpc::response_ok(&id, cancelled())).await;
        } else if self.auto && (self.cfg.auto_mode || !is_child) {
            self.write(permission_reply(&id, &options, true, false))
                .await;
        } else if self.probe == ProbeState::Probing && self.auto_requested && !is_child {
            self.held_permissions.push_back(HeldPermission {
                key: rpc::id_key(&id),
                id,
                options,
                params: params.clone(),
            });
        } else {
            let key = rpc::id_key(&id);
            let evs = self.translator.on_permission_request(key.clone(), params);
            self.permissions.insert(key, (id, options, is_child));
            self.emit_turn(evs);
        }
    }

    async fn on_response(&mut self, id: u64, pending: Pending, result: Result<Value, RpcError>) {
        match pending {
            Pending::Initialize => match result {
                Ok(r) => match unsupported(&r) {
                    Some(why) => self.fail(why.into()),
                    None => {
                        self.phase = Phase::NeedSession;
                        if self.has_queued() {
                            self.begin_session().await;
                        }
                    }
                },
                Err(e) => self.fail(session_error(&e, false)),
            },
            Pending::Session => match result {
                Ok(r) => self.on_session_ready(&r).await,
                Err(e) => {
                    let msg = session_error(&e, self.cfg.resume.is_some());
                    self.fail(msg);
                }
            },
            Pending::SetConfig { id: config, value } => {
                match result {
                    Ok(r) => {
                        if let Some(opts) = r.get("configOptions").filter(|o| o.is_array()) {
                            self.options = opts.clone();
                        }
                    }
                    Err(e) => {
                        let msg = format!("OpenCode rejected {config} {value}: {}", e.message);
                        if config == "mode" {
                            // Another agent's own rules could run tools without asking.
                            return self.fail(msg);
                        }
                        self.emit(ProviderEvent::Error(msg));
                    }
                }
                self.next_config().await;
            }
            Pending::Prompt => {
                if self.prompt != Some(id) {
                    return;
                }
                if self.steers > 0 {
                    self.answer = Some(result);
                } else {
                    self.finish_prompt(result).await;
                }
            }
            Pending::Steer { text, epoch } => {
                if epoch != self.steer_epoch {
                    return;
                }
                self.steers = self.steers.saturating_sub(1);
                let injected = result
                    .as_ref()
                    .is_ok_and(|r| r.get("outcome").and_then(Value::as_str) == Some("injected"));
                if !injected {
                    debug!("steering refused; sending it as the next prompt");
                    if self.prompt.is_some() {
                        // Keep refused steers ahead of any prompts queued after them, preserving
                        // their own arrival order.
                        self.refused_steers.push_back(text);
                    } else {
                        self.start_prompt(text).await;
                    }
                }
                if self.steers == 0 {
                    if let Some(answer) = self.answer.take() {
                        self.finish_prompt(answer).await;
                    }
                }
            }
        }
    }

    async fn on_session_ready(&mut self, result: &Value) {
        // `session/resume` answers without the id.
        let sid = result
            .get("sessionId")
            .and_then(Value::as_str)
            .map(String::from)
            .or_else(|| self.cfg.resume.clone());
        let Some(sid) = sid else {
            self.fail("OpenCode returned no session id".into());
            return;
        };
        self.options = result.get("configOptions").cloned().unwrap_or(Value::Null);
        let model_id = if self.cfg.model_id.is_empty() {
            config_option(&self.options, "model")
                .0
                .unwrap_or_default()
                .to_string()
        } else {
            self.cfg.model_id.clone()
        };
        self.session_id = Some(sid.clone());
        self.emit(ProviderEvent::Started {
            provider_session_id: sid,
            model_id,
        });
        self.stages = VecDeque::from(["model", "effort", "mode"]);
        self.next_config().await;
    }

    /// Sends the next config change that is needed, or finishes setup. The model goes first: the
    /// valid efforts depend on it.
    async fn next_config(&mut self) {
        while let Some(stage) = self.stages.pop_front() {
            let want = match stage {
                "model" => Some(self.cfg.model_id.as_str()).filter(|m| !m.is_empty()),
                "effort" => Some(effort_value(self.cfg.effort)),
                // With Auto OFF only the `build` agent is known to ask: a custom default agent
                // may carry its own `allow` rules.
                _ => (!self.cfg.auto_mode).then_some("build"),
            };
            let Some(want) = want else { continue };
            let (current, values) = config_option(&self.options, stage);
            let known = stage == "model" || values.contains(&want);
            if stage == "mode" && current != Some(want) && !known {
                self.fail(format!(
                    "OpenCode did not offer `{want}` mode; refusing to run ungated with Auto OFF"
                ));
                return;
            }
            if current == Some(want) || !known {
                continue;
            }
            let Some(sid) = self.session_id.clone() else {
                return;
            };
            let params = json!({"sessionId": sid, "configId": stage, "value": want});
            let pending = Pending::SetConfig {
                id: stage,
                value: want.to_string(),
            };
            self.request("session/set_config_option", params, pending)
                .await;
            return;
        }
        self.phase = Phase::Ready;
        if let Some(first) = self.pop_queued() {
            self.start_prompt(first).await;
        }
    }
}

fn is_subagent_update(update: &Value) -> bool {
    if update.pointer("/_meta/opencode~1child-session").is_some() {
        return true;
    }
    matches!(
        update.get("sessionUpdate").and_then(Value::as_str),
        Some("tool_call" | "tool_call_update")
    ) && matches!(
        update.get("name").and_then(Value::as_str),
        Some("subagent" | "task")
    )
}

// ---- task ---------------------------------------------------------------------------------

enum ProbeWait {
    Exited(bool),
    Cancelled,
    TimedOut,
}

fn probe_command(binary: &Path, cwd: &Path, clean_config_env: Option<&str>) -> Command {
    let mut command = Command::new(binary);
    command
        .args(["debug", "agents", "--standalone"])
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .lead_group()
        .die_with_parent();
    if let Some(config) = clean_config_env {
        command.env(CONFIG_ENV, config);
    }
    command
}

/// Runs `debug agents --standalone` off the command loop and sends its safety result once.
async fn run_probe(
    binary: PathBuf,
    cwd: PathBuf,
    clean_config_env: Option<String>,
    computer_use: bool,
    tx: UnboundedSender<bool>,
    cancel: oneshot::Receiver<()>,
) {
    let mut command = probe_command(&binary, &cwd, clean_config_env.as_deref());
    let spawned = {
        let _guard = xade_core::proc::spawn_guard();
        command.spawn()
    };
    let mut child = match spawned {
        Ok(child) => child,
        Err(e) => {
            debug!(error = %e, "opencode debug agents could not start");
            let _ = tx.send(false);
            return;
        }
    };
    let pid = child.id();
    let mut stdout = child.stdout.take();
    let mut reader = tokio::spawn(async move {
        let mut text = String::new();
        if let Some(out) = stdout.as_mut() {
            let _ = out.read_to_string(&mut text).await;
        }
        text
    });
    let mut cancel = cancel;
    let deadline = sleep(PROBE_TIMEOUT);
    tokio::pin!(deadline);
    let wait = tokio::select! {
        status = child.wait() => ProbeWait::Exited(status.is_ok_and(|status| status.success())),
        _ = &mut cancel => ProbeWait::Cancelled,
        () = &mut deadline => ProbeWait::TimedOut,
    };
    match wait {
        ProbeWait::Exited(true) => {
            let text = match timeout(SIGTERM_WAIT, &mut reader).await {
                Ok(Ok(text)) => text,
                _ => {
                    reader.abort();
                    killpg(pid, true);
                    let _ = tx.send(false);
                    return;
                }
            };
            killpg(pid, true);
            let _ = tx.send(probe_output_is_safe(&text, computer_use));
        }
        ProbeWait::Exited(false) => {
            killpg(pid, true);
            reader.abort();
            let _ = tx.send(false);
        }
        ProbeWait::TimedOut => {
            killpg(pid, true);
            let _ = child.kill().await;
            let _ = child.wait().await;
            reader.abort();
            let _ = tx.send(false);
        }
        ProbeWait::Cancelled => {
            killpg(pid, true);
            let _ = child.kill().await;
            let _ = child.wait().await;
            reader.abort();
        }
    }
}

fn start_probe_task(p: &mut Process, cwd: &Path, computer_use: bool) {
    let (cancel_tx, cancel_rx) = oneshot::channel();
    let tx = p.probe_tx.clone();
    let binary = p.binary.clone();
    let clean_config_env = p.clean_config_env.clone();
    let cwd = cwd.to_path_buf();
    p.probe_cancel = Some(cancel_tx);
    p.probe_task = Some(tokio::spawn(run_probe(
        binary,
        cwd,
        clean_config_env,
        computer_use,
        tx,
        cancel_rx,
    )));
}

async fn stop_probe(p: &mut Process) {
    if let Some(cancel) = p.probe_cancel.take() {
        let _ = cancel.send(());
    }
    if let Some(task) = p.probe_task.take() {
        let _ = task.await;
    }
}

struct Process {
    binary: PathBuf,
    config_env: Option<String>,
    /// The clean inline config for the probe (no injected `ask` rules), built in Auto OFF.
    clean_config_env: Option<String>,
    child: Child,
    pid: Option<u32>,
    cmd_rx: UnboundedReceiver<SessionCommand>,
    line_rx: UnboundedReceiver<String>,
    probe_tx: UnboundedSender<bool>,
    probe_rx: UnboundedReceiver<bool>,
    probe_cancel: Option<oneshot::Sender<()>>,
    probe_task: Option<tokio::task::JoinHandle<()>>,
    stderr_tail: StderrTail,
    reader: tokio::task::JoinHandle<()>,
    err_reader: tokio::task::JoinHandle<()>,
}

/// Command loop; owns the child until `Exited` is emitted.
async fn run(mut agent: Agent, mut p: Process) {
    agent.initialize().await;
    let mut requested = false;
    let mut stdout_open = true;
    let mut start_probe = false;
    let status = loop {
        if agent.closing() {
            requested = true;
            break shutdown(&mut p.child, &mut agent.stdin, p.pid).await;
        }
        if agent.needs_recycle {
            agent.needs_recycle = false;
            shutdown_with(
                &mut p.child,
                &mut agent.stdin,
                p.pid,
                RECYCLE_WAIT,
                RECYCLE_WAIT,
            )
            .await;
            killpg(p.pid, true);
            p.reader.abort();
            p.err_reader.abort();
            let resume_id = agent
                .session_id
                .clone()
                .or_else(|| agent.cfg.resume.clone());
            match spawn_child(
                &p.binary,
                &agent.cfg.cwd,
                p.config_env.as_deref(),
                agent.cfg.shell_wiring.as_ref(),
            ) {
                Ok(next) => {
                    p.child = next.child;
                    p.pid = next.pid;
                    p.line_rx = next.line_rx;
                    p.stderr_tail = next.stderr_tail;
                    p.reader = next.reader;
                    p.err_reader = next.err_reader;
                    stdout_open = true;
                    agent.reset_for_recycle(resume_id, next.stdin);
                    agent.initialize().await;
                }
                Err(e) => {
                    stop_probe(&mut p).await;
                    agent.emit(ProviderEvent::Error(format!(
                        "OpenCode could not restart after stop: {e}"
                    )));
                    agent.emit(ProviderEvent::Exited { code: None });
                    return;
                }
            }
        }
        let deadline = agent.deadline;
        tokio::select! {
            cmd = p.cmd_rx.recv() => match cmd {
                None | Some(SessionCommand::Shutdown) => {
                    requested = true;
                    break shutdown(&mut p.child, &mut agent.stdin, p.pid).await;
                }
                Some(c) => {
                    start_probe |= agent.on_command(c).await;
                    agent.rearm();
                }
            },
            line = p.line_rx.recv(), if stdout_open => match line {
                Some(l) => {
                    agent.on_line(&l).await;
                    agent.rearm();
                }
                None => stdout_open = false,
            },
            probe = p.probe_rx.recv() => {
                if let Some(safe) = probe {
                    agent.on_probe_result(safe).await;
                    agent.rearm();
                }
            }
            () = sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => {
                agent.deadline = None;
                agent.on_quiet();
            }
            st = p.child.wait() => break st.ok(),
        }
        if start_probe {
            start_probe = false;
            start_probe_task(&mut p, &agent.cfg.cwd, agent.cfg.computer_use.is_some());
        }
    };
    stop_probe(&mut p).await;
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
            Ok(Err(e)) => tracing::warn!(error = %e, "opencode reader task failed"),
            Err(_) => tracing::warn!("opencode reader task did not finish"),
            Ok(Ok(())) => {}
        }
    }

    let code = status.and_then(|st| st.code());
    let cut_off = !requested && agent.mid_turn();
    // Whatever text the user saw streaming is kept.
    let rest = agent.translator.flush_text();
    agent.emit_all(rest);
    if !requested && (cut_off || code != Some(0)) {
        let tail: Vec<String> = lock(&p.stderr_tail).iter().cloned().collect();
        let msg = xade_core::unexpected_exit_message("opencode", status, &tail);
        if cut_off {
            // Without a `TurnComplete` the UI would stay "Streaming".
            let evs = agent.translator.on_prompt_error(&msg, true);
            agent.emit_all(evs);
        } else {
            agent.emit(ProviderEvent::Error(msg));
        }
    }
    agent.emit(ProviderEvent::Exited { code });
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    fn config(existing: Option<&str>) -> Value {
        let text = merge_config_json(existing, None, true).expect("config");
        serde_json::from_str(&text.expect("some")).expect("json")
    }

    fn effects(rules: &Value) -> Vec<(String, String, String)> {
        rules
            .as_array()
            .expect("rules")
            .iter()
            .map(|r| {
                let s = |k: &str| r[k].as_str().expect(k).to_string();
                (s("action"), s("resource"), s("effect"))
            })
            .collect()
    }

    #[test]
    fn auto_off_asks_about_every_guarded_action_everywhere_and_allows_nothing() {
        for existing in [None, Some(""), Some("  ")] {
            let c = config(existing);
            let want: Vec<_> = ASK_ACTIONS
                .map(|a| (a.to_string(), "*".to_string(), "ask".to_string()))
                .into();
            assert_eq!(effects(&c["permissions"]), want);
            for agent in ASK_AGENTS {
                assert_eq!(effects(&c["agents"][agent]["permissions"]), want, "{agent}");
            }
            assert!(!c.to_string().contains("allow"));
            // The OpenCode provider passes no `extra`: only Local's tool denies come from one.
            assert!(!c.to_string().contains("deny"));
        }
        assert_eq!(merge_config_json(None, None, false).expect("merge"), None);
        let c = config(None);
        let actions: Vec<String> = effects(&c["permissions"])
            .into_iter()
            .map(|r| r.0)
            .collect();
        // Reading stays free, and a fork must read its hand-off outside the project.
        assert!(!actions
            .iter()
            .any(|a| a == "read" || a == "external_directory"));
    }

    #[test]
    fn auto_off_appends_to_the_users_config_after_their_rules() {
        let mine = json!({
            "theme": "x",
            "permissions": [{"action": "shell", "resource": "rm *", "effect": "deny"}],
            "agents": {
                "build": {"model": "m", "permissions": [{"action": "edit", "resource": "*", "effect": "allow"}]},
                "mine": {"description": "d"},
            },
        });
        let c = config(Some(&mine.to_string()));
        assert_eq!(c["theme"], "x");
        assert_eq!(c["agents"]["mine"], json!({"description": "d"}));
        assert_eq!(c["agents"]["build"]["model"], "m");
        for rules in [&c["permissions"], &c["agents"]["build"]["permissions"]] {
            let rules = effects(rules);
            assert_eq!(rules.len(), 1 + ASK_ACTIONS.len());
            assert_ne!(rules[0].2, "ask", "the user's rule stays first");
            assert!(rules[1..].iter().all(|r| r.2 == "ask"));
        }
    }

    fn merged(existing: Option<&str>, extra: Option<&Value>, auto_off: bool) -> Option<Value> {
        merge_config_json(existing, extra, auto_off)
            .expect("merge")
            .map(|s| serde_json::from_str(&s).expect("json"))
    }

    fn local_provider() -> Value {
        json!({"provider": {"local": {
            "npm": "@ai-sdk/openai-compatible",
            "options": {"baseURL": "http://127.0.0.1:1/v1"},
        }}})
    }

    #[test]
    fn auto_off_merges_the_provider_with_the_users_config_and_the_ask_rules() {
        let mine = json!({
            "theme": "x",
            "provider": {"other": {"name": "O"}, "local": {"name": "Mine", "npm": "old"}},
            "permissions": [{"action": "shell", "resource": "rm *", "effect": "deny"}],
        });
        let extra = local_provider();
        let c = merged(Some(&mine.to_string()), Some(&extra), true).expect("config");
        assert_eq!(c["theme"], "x");
        assert_eq!(c["provider"]["other"], json!({"name": "O"}));
        // The extra wins on a scalar the user also set; keys only the user set survive.
        assert_eq!(c["provider"]["local"]["npm"], "@ai-sdk/openai-compatible");
        assert_eq!(c["provider"]["local"]["name"], "Mine");
        assert_eq!(
            c["provider"]["local"]["options"]["baseURL"],
            "http://127.0.0.1:1/v1"
        );
        let rules = effects(&c["permissions"]);
        assert_eq!(rules.len(), 1 + ASK_ACTIONS.len());
        assert_ne!(rules[0].2, "ask", "the user's rule stays first");
        assert!(rules[1..].iter().all(|r| r.2 == "ask"));
        assert!(c["agents"]["build"]["permissions"].is_array());
    }

    #[test]
    fn extra_permission_rules_go_before_the_users_and_the_ask_rules() {
        let mine =
            json!({"permissions": [{"action": "webfetch", "resource": "*", "effect": "allow"}]});
        let mut extra = local_provider();
        extra["permissions"] = json!([{"action": "webfetch", "resource": "*", "effect": "deny"}]);
        for auto_off in [false, true] {
            let c = merged(Some(&mine.to_string()), Some(&extra), auto_off).expect("config");
            let rules = effects(&c["permissions"]);
            assert_eq!(rules[0].2, "deny", "extra first");
            assert_eq!(rules[1].2, "allow", "the user's rule wins as the later one");
            assert_eq!(
                rules.len(),
                2 + if auto_off { ASK_ACTIONS.len() } else { 0 }
            );
        }
        let c = merged(None, Some(&extra), false).expect("config");
        assert_eq!(effects(&c["permissions"]).len(), 1);
    }

    #[test]
    fn auto_on_merges_the_provider_without_any_ask_rule() {
        let extra = local_provider();
        let c = merged(Some(r#"{"theme": "x"}"#), Some(&extra), false).expect("config");
        assert_eq!(c["theme"], "x");
        assert_eq!(c["provider"]["local"]["npm"], "@ai-sdk/openai-compatible");
        assert!(c.get("permissions").is_none());
        assert!(c.get("agents").is_none());
        let c = merged(None, Some(&extra), false).expect("config");
        assert_eq!(c, extra);
    }

    #[test]
    fn extra_arrays_replace_and_nothing_to_add_leaves_the_environment_alone() {
        let c = merged(
            Some(r#"{"enabled_providers": ["a", "b"]}"#),
            Some(&json!({"enabled_providers": ["local"]})),
            false,
        )
        .expect("config");
        assert_eq!(c["enabled_providers"], json!(["local"]));
        // Even a user config this module could not extend is left to the child as it is.
        assert_eq!(merge_config_json(None, None, false).expect("merge"), None);
        assert_eq!(
            merge_config_json(Some("// not json"), None, false).expect("merge"),
            None
        );
    }

    #[test]
    fn user_instructions_are_kept_before_the_xade_instruction_file() {
        let mine = json!({"instructions": ["/mine/a.md"]});
        let extra = json!({"instructions": ["/xade/instructions.md"]});
        for auto_off in [false, true] {
            let c = merged(Some(&mine.to_string()), Some(&extra), auto_off).expect("config");
            assert_eq!(
                c["instructions"],
                json!(["/mine/a.md", "/xade/instructions.md"])
            );
        }
    }

    #[test]
    fn a_non_list_user_instructions_value_is_left_alone_and_ours_skipped() {
        let mine = json!({"instructions": "not-a-list", "theme": "x"});
        let extra = json!({"instructions": ["/xade/instructions.md"], "keybind": "mine"});
        for auto_off in [false, true] {
            let c = merged(Some(&mine.to_string()), Some(&extra), auto_off).expect("config");
            assert_eq!(c["instructions"], "not-a-list");
            assert_eq!(c["theme"], "x");
            assert_eq!(c["keybind"], "mine");
        }
    }

    #[test]
    fn a_merge_that_cannot_extend_the_users_config_is_refused_in_both_modes() {
        let extra = local_provider();
        for auto_off in [true, false] {
            for bad in ["{", "[]", "1"] {
                let err = merge_config_json(Some(bad), Some(&extra), auto_off);
                assert!(
                    matches!(&err, Err(ProviderError::Protocol(m)) if m.contains(CONFIG_ENV)),
                    "{bad}: {err:?}"
                );
            }
        }
    }

    #[test]
    fn a_config_that_cannot_be_extended_is_refused() {
        for bad in [
            "{",
            "// comment\n{}",
            "[]",
            "1",
            r#"{"permissions": {}}"#,
            r#"{"agents": []}"#,
            r#"{"agents": {"build": 1}}"#,
            r#"{"agents": {"explore": {"permissions": "ask"}}}"#,
        ] {
            let err = merge_config_json(Some(bad), None, true);
            assert!(
                matches!(&err, Err(ProviderError::Protocol(m)) if m.contains(CONFIG_ENV)),
                "{bad}: {err:?}"
            );
        }
    }

    #[test]
    fn every_effort_has_a_value() {
        let values = [
            Effort::Default,
            Effort::Low,
            Effort::Medium,
            Effort::High,
            Effort::XHigh,
            Effort::Max,
        ]
        .map(effort_value);
        assert_eq!(values, ["default", "low", "medium", "high", "xhigh", "max"]);
    }

    #[test]
    fn only_protocol_1_from_opencode_2_or_newer_is_used() {
        let init = |protocol: u64, version: Value| {
            unsupported(&json!({"protocolVersion": protocol, "agentInfo": {"version": version}}))
        };
        for ok in ["2.0.0", "2.4.2", "v3.1", "10.0.0-beta.1"] {
            assert_eq!(init(1, ok.into()), None, "{ok}");
        }
        for old in ["1.14.2", "0.9.0", "local", ""] {
            assert_eq!(init(1, old.into()), Some(UPDATE_REQUIRED), "{old}");
        }
        assert_eq!(init(1, Value::Null), Some(UPDATE_REQUIRED));
        assert_eq!(
            unsupported(&json!({"protocolVersion": 1})),
            Some(UPDATE_REQUIRED)
        );
        assert_eq!(
            init(2, "2.4.2".into()),
            Some("Unsupported OpenCode ACP version")
        );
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
            session_error(&e(-32602, "Invalid params: session not found: x"), true),
            "Could not resume the OpenCode conversation: Invalid params: session not found: x"
        );
        assert_eq!(
            session_error(&e(-32603, "boom"), false),
            "OpenCode could not start a session: boom"
        );
    }

    #[test]
    fn computer_use_is_a_config_server_outside_code_mode_with_its_own_ask_rule() {
        let spec = McpSpec {
            name: xade_core::computer::SERVER_NAME.to_string(),
            command: "/apps/xade".into(),
            args: vec!["--mcp-computer".into()],
            env: vec![("XADE_COMPUTER_PORT".into(), "1".into())],
        };
        assert_eq!(with_servers(None, None, None), None);
        let extra = with_servers(Some(json!({"model": "m"})), Some(&spec), None).expect("extra");
        for auto_off in [false, true] {
            let theirs = r#"{"mcp":{"servers":{"mine":{"type":"local","command":["x"]}}}}"#;
            let text = merge_config_json(Some(theirs), Some(&extra), auto_off)
                .expect("merge")
                .expect("config");
            let config: Value = serde_json::from_str(&text).expect("json");
            assert_eq!(
                config["mcp"]["servers"]["xade_computer"],
                json!({
                    "type": "local",
                    "command": ["/apps/xade", "--mcp-computer"],
                    "environment": {"XADE_COMPUTER_PORT": "1"},
                    "codemode": false,
                })
            );
            assert!(config["mcp"]["servers"]["mine"].is_object(), "theirs stays");
            let asks = |rules: &Value| {
                rules.as_array().is_some_and(|r| {
                    r.iter()
                        .any(|r| r["action"] == COMPUTER_ACTION && r["effect"] == "ask")
                })
            };
            assert_eq!(asks(&config["permissions"]), auto_off);
            assert_eq!(asks(&config["agents"]["build"]["permissions"]), auto_off);
        }
        // Without the tool there is no rule for it.
        let plain = merge_config_json(None, None, true)
            .expect("merge")
            .expect("config");
        assert!(!plain.contains(COMPUTER_ACTION));
    }

    #[test]
    fn tools_server_is_added_beside_computer_and_user_servers_without_an_ask_rule() {
        let computer = McpSpec {
            name: xade_core::computer::SERVER_NAME.to_string(),
            command: "/apps/xade".into(),
            args: vec!["--mcp-computer".into()],
            env: vec![("XADE_COMPUTER_PORT".into(), "1".into())],
        };
        let tools = McpSpec {
            name: xade_core::TOOLS_MCP_SERVER_NAME.to_string(),
            command: "/apps/xade".into(),
            args: vec!["--mcp-tools".into(), "/w".into()],
            env: Vec::new(),
        };
        assert_eq!(with_servers(None, None, None), None);
        for (computer_use, tools, expect) in [
            (None, Some(&tools), 1),
            (Some(&computer), None, 1),
            (Some(&computer), Some(&tools), 2),
        ] {
            let extra =
                with_servers(Some(json!({"model": "m"})), computer_use, tools).expect("extra");
            let theirs = r#"{"mcp":{"servers":{"mine":{"type":"local","command":["x"]}}}}"#;
            for auto_off in [false, true] {
                let text = merge_config_json(Some(theirs), Some(&extra), auto_off)
                    .expect("merge")
                    .expect("config");
                let config: Value = serde_json::from_str(&text).expect("json");
                let servers = config["mcp"]["servers"].as_object().expect("servers");
                assert_eq!(servers.len(), expect + 1, "{servers:?}");
                assert!(servers.contains_key("mine"), "the user's server stays");
                if computer_use.is_some() {
                    assert_eq!(
                        servers["xade_computer"]["command"],
                        json!(["/apps/xade", "--mcp-computer"])
                    );
                }
                if tools.is_some() {
                    assert_eq!(
                        servers["xade_tools"],
                        json!({
                            "type": "local",
                            "command": ["/apps/xade", "--mcp-tools", "/w"],
                            "environment": {},
                            "codemode": false,
                        })
                    );
                }
                let rules = config
                    .get("permissions")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let tools_ask = rules.iter().any(|r| {
                    r["action"]
                        .as_str()
                        .is_some_and(|a| a.contains("xade_tools"))
                        && r["effect"] == "ask"
                });
                assert!(!tools_ask, "no ask rule for xade_tools: {rules:?}");
                let computer_ask = rules
                    .iter()
                    .any(|r| r["action"] == COMPUTER_ACTION && r["effect"] == "ask");
                assert_eq!(computer_ask, auto_off && computer_use.is_some());
                let guarded_ask = rules
                    .iter()
                    .filter(|r| {
                        r["effect"] == "ask"
                            && r["action"]
                                .as_str()
                                .is_some_and(|a| ASK_ACTIONS.contains(&a))
                    })
                    .count();
                assert_eq!(guarded_ask, if auto_off { ASK_ACTIONS.len() } else { 0 });
            }
        }
    }

    #[test]
    fn probe_allows_unrelated_denies_and_blocks_guarded_ones() {
        let output = |permissions: Value| {
            json!([
                {"id": "explore", "permissions": []},
                {"id": "build", "permissions": permissions}
            ])
            .to_string()
        };
        assert!(probe_output_is_safe(
            &output(json!([
                {"action": "browser", "resource": "*", "effect": "deny"},
                {"action": "skill", "resource": "*", "effect": "deny"}
            ])),
            false
        ));
        assert!(!probe_output_is_safe(
            &output(json!([{"action": "shell", "resource": "*", "effect": "deny"}])),
            false
        ));
        assert!(!probe_output_is_safe(
            &output(json!([{"action": "*", "resource": "*", "effect": "deny"}])),
            false
        ));
        for wildcard in ["sh*", "web*", "?"] {
            assert!(
                !probe_output_is_safe(
                    &output(json!([{"action": wildcard, "resource": "*", "effect": "deny"}])),
                    false
                ),
                "{wildcard}"
            );
        }
        let computer = output(json!([
            {"action": COMPUTER_ACTION, "resource": "*", "effect": "deny"}
        ]));
        assert!(probe_output_is_safe(&computer, false));
        assert!(!probe_output_is_safe(&computer, true));
        assert!(!probe_output_is_safe(
            r#"[{"id": "explore", "permissions": []}]"#,
            false
        ));
        assert!(!probe_output_is_safe(
            r#"[{"id": "build", "permissions": null}]"#,
            false
        ));
        assert!(!probe_output_is_safe("not json", false));
        assert!(!probe_output_is_safe("[]", false));
    }

    #[test]
    fn probe_command_inherits_the_config_unless_a_clean_value_is_given() {
        use std::ffi::OsStr;
        let command = probe_command(Path::new("/bin/opencode"), Path::new("/w"), None);
        assert!(
            !command
                .as_std()
                .get_envs()
                .any(|(name, _)| name == OsStr::new(CONFIG_ENV)),
            "None leaves the inherited environment value alone"
        );
        let clean = r#"{"permissions":[]}"#;
        let command = probe_command(Path::new("/bin/opencode"), Path::new("/w"), Some(clean));
        assert!(command.as_std().get_envs().any(
            |(name, value)| name == OsStr::new(CONFIG_ENV) && value == Some(OsStr::new(clean))
        ));
    }

    #[test]
    fn stock_debug_agents_fixture_has_no_hidden_deny() {
        let output = include_str!("../fixtures/debug_agents.json");
        assert!(probe_output_is_safe(output, false));
        assert!(probe_output_is_safe(output, true));
    }
}
