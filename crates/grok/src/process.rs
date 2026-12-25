//! One `grok agent --no-leader stdio` child per session: spawn, a stdout/stderr reader each, and
//! one task that owns the child and its stdin, speaks JSON-RPC and turns what comes back into
//! `ProviderEvent`s.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::time::timeout;
use tracing::debug;
use xade_core::proc::LeadGroup;
use xade_core::{
    ProviderError, ProviderEvent, SessionCommand, SessionHandle, SpawnConfig, UsageTotals,
};

use crate::translate::Translator;
use xade_acp::config::config_option;
use xade_acp::io::{killpg, lock, read_stderr, read_stdout, shutdown, StderrTail, SIGTERM_WAIT};
use xade_acp::mcp::mcp_servers;
use xade_acp::permission::{cancelled, parse_options, permission_reply, PermOption};
use xade_acp::rpc::{self, Incoming, RpcError};

const NOT_SIGNED_IN: &str = "Grok is not signed in. Run `grok` in a terminal and sign in.";
/// Per-session ACP `_meta` that pins ask mode whatever `permission_mode` the user's config says
/// (always-approve and auto would otherwise skip every `session/request_permission`). Xade Code's own
/// Auto setting is applied by answering requests, so this is sent whether Auto is on or off.
fn ask_mode_meta() -> Value {
    json!({"yoloMode": false, "autoMode": false})
}

type Events = UnboundedSender<ProviderEvent>;

/// Spawns the child and its tasks. Must be called inside a tokio runtime. Nothing is sent to grok
/// but `initialize` until the first prompt: the conversation is created lazily.
pub fn spawn_session(binary: &Path, cfg: SpawnConfig) -> Result<SessionHandle, ProviderError> {
    // The environment is left exactly as it is.
    let mut child = Command::new(binary)
        .args(["agent", "--no-leader", "stdio"])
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
    let pid = child.id();

    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (line_tx, line_rx) = mpsc::unbounded_channel();
    let stderr_tail: StderrTail = Arc::default();

    let reader = tokio::spawn(read_stdout(stdout, line_tx, "grok"));
    let err_reader = tokio::spawn(read_stderr(stderr, stderr_tail.clone(), "grok"));
    tokio::spawn(run(
        Agent::new(cfg, stdin, ev_tx),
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

/// User-facing text for a failed `session/new` or `session/resume`.
fn session_error(err: &RpcError, resuming: bool) -> String {
    if err.code == -32000 || err.message.to_lowercase().contains("auth") {
        NOT_SIGNED_IN.to_string()
    } else if resuming {
        format!("Could not resume the Grok conversation: {}", err.message)
    } else {
        format!("Grok could not start a session: {}", err.message)
    }
}

// ---- protocol state -----------------------------------------------------------------------

enum Pending {
    Initialize,
    Session,
    SetConfig { value: String },
    Prompt,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Handshaking,
    /// Initialized; no conversation yet (created on the first prompt).
    NeedSession,
    /// `session/new` or `session/resume` sent, or its config options being set.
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
    /// Permission requests shown to the user: key -> (original JSON id, options).
    permissions: HashMap<String, (Value, Vec<PermOption>)>,
    translator: Translator,
    /// Latest `configOptions` from grok.
    options: Value,
    /// `models.availableModels` of the session result: each model's `totalContextTokens`.
    models: Value,
    /// The model was already sent once, so a rejected one is not asked for again.
    model_requested: bool,
}

impl Agent {
    fn new(cfg: SpawnConfig, stdin: ChildStdin, events: Events) -> Self {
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
            permissions: HashMap::new(),
            translator: Translator::new(),
            options: Value::Null,
            models: Value::Null,
            model_requested: false,
        }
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
            debug!("grok stdin is closed; dropping a frame");
            return;
        };
        let res = match w.write_all(line.as_bytes()).await {
            Ok(()) => w.flush().await,
            Err(e) => Err(e),
        };
        if let Err(e) = res {
            self.stdin = None;
            self.emit(ProviderEvent::Error(format!("write to grok failed: {e}")));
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
        let mcp = mcp_servers(self.cfg.computer_use.as_ref(), self.cfg.tools.as_ref());
        match self.cfg.resume.clone() {
            Some(sid) => {
                let params = json!({"sessionId": sid, "cwd": cwd, "mcpServers": mcp, "_meta": ask_mode_meta()});
                self.request("session/resume", params, Pending::Session)
                    .await;
            }
            None => {
                let params = json!({"cwd": cwd, "mcpServers": mcp, "_meta": ask_mode_meta()});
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
                if method != "session/update" {
                    return;
                }
                let Some(sid) = self.session_id.as_deref() else {
                    return;
                };
                if let Some(update) = rpc::update_for(&params, sid) {
                    let evs = self.translator.on_update(update);
                    self.emit_all(evs);
                }
            }
            Some(Incoming::Request { id, method, params }) => {
                if method == "session/request_permission" {
                    self.on_permission(id, &params).await;
                } else {
                    // Never leave a request unanswered: grok would block on it.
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
        } else if self.auto {
            self.write(permission_reply(&id, &options, true, true))
                .await;
        } else {
            let key = rpc::id_key(&id);
            let evs = self.translator.on_permission_request(key.clone(), params);
            self.permissions.insert(key, (id, options));
            self.emit_all(evs);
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
                Ok(_) => self.fail("Unsupported Grok ACP version".into()),
                Err(e) => {
                    let msg = if session_error(&e, false) == NOT_SIGNED_IN {
                        NOT_SIGNED_IN.to_string()
                    } else {
                        format!("Grok failed to initialize: {}", e.message)
                    };
                    self.fail(msg);
                }
            },
            Pending::Session => match result {
                Ok(r) => self.on_session_ready(&r).await,
                Err(e) => {
                    let msg = session_error(&e, self.cfg.resume.is_some());
                    self.fail(msg);
                }
            },
            Pending::SetConfig { value } => {
                match result {
                    Ok(r) => {
                        if let Some(opts) = r.get("configOptions").filter(|o| o.is_array()) {
                            self.options = opts.clone();
                            self.sync_context_window();
                        }
                    }
                    Err(e) => {
                        self.emit(ProviderEvent::Error(format!(
                            "Grok rejected model {value}: {}",
                            e.message
                        )));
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
                }
                self.emit_all(evs);
            }
        }
    }

    async fn on_session_ready(&mut self, result: &Value) {
        let sid = result
            .get("sessionId")
            .and_then(Value::as_str)
            .map(String::from)
            .or_else(|| self.cfg.resume.clone());
        let Some(sid) = sid else {
            self.fail("Grok returned no session id".into());
            return;
        };
        self.options = result.get("configOptions").cloned().unwrap_or(Value::Null);
        self.models = result
            .pointer("/models/availableModels")
            .cloned()
            .unwrap_or(Value::Null);
        self.sync_context_window();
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
        self.next_config().await;
    }

    /// Tells the translator the context window (`totalContextTokens`) of the model now in use.
    fn sync_context_window(&mut self) {
        let current = config_option(&self.options, "model").0;
        let size = self
            .models
            .as_array()
            .and_then(|a| {
                a.iter()
                    .find(|m| m.get("modelId").and_then(Value::as_str) == current)
            })
            .and_then(|m| m.pointer("/_meta/totalContextTokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        self.translator.set_context_window(size);
    }

    /// Sets the model if it differs from the one the session has, then finishes setup. Grok
    /// 2.x offers no thinking-level option, so the model is the only thing to set.
    async fn next_config(&mut self) {
        let want = self.cfg.model_id.as_str();
        let current = config_option(&self.options, "model").0;
        if !want.is_empty() && current != Some(want) && !self.model_requested {
            if let Some(sid) = self.session_id.clone() {
                self.model_requested = true;
                let params = json!({"sessionId": sid, "configId": "model", "value": want});
                let pending = Pending::SetConfig {
                    value: want.to_string(),
                };
                self.request("session/set_config_option", params, pending)
                    .await;
                return;
            }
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
            Ok(Err(e)) => tracing::warn!(error = %e, "grok reader task failed"),
            Err(_) => tracing::warn!("grok reader task did not finish"),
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
            "grok", status, &tail,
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
        // Recorded `session/request_permission` options and id (edit fixture).
        let p = json!({"options": [
            {"optionId": "allow-edits-session", "name": "Yes, allow edits", "kind": "allow_always"},
            {"optionId": "allow-once", "name": "Yes", "kind": "allow_once"},
            {"optionId": "reject-once", "name": "No", "kind": "reject_once"},
        ]});
        let o = parse_options(&p);
        let allow: Value =
            serde_json::from_str(&permission_reply(&json!(0), &o, true, true)).expect("json");
        assert_eq!(allow["id"], json!(0));
        assert_eq!(allow["result"]["outcome"]["optionId"], "allow-once");
        let deny: Value =
            serde_json::from_str(&permission_reply(&json!(0), &o, false, true)).expect("json");
        assert_eq!(deny["result"]["outcome"]["optionId"], "reject-once");
    }

    #[test]
    fn ask_mode_is_pinned_per_session() {
        assert_eq!(
            ask_mode_meta(),
            json!({"yoloMode": false, "autoMode": false})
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
            session_error(&e(-32603, "token auth expired"), true),
            NOT_SIGNED_IN
        );
        assert_eq!(
            session_error(&e(-32603, "Failed to read session x"), true),
            "Could not resume the Grok conversation: Failed to read session x"
        );
        assert_eq!(
            session_error(&e(-32603, "boom"), false),
            "Grok could not start a session: boom"
        );
    }
}
