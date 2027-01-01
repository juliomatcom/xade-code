//! `LocalProvider`: a Local AI session is an `opencode acp` child talking to a `llama-server`
//! this crate runs, so tool calls, permissions and the diff review all work as with OpenCode.
//!
//! Spawning returns at once: loading a large GGUF takes tens of seconds, so the model is started
//! by the session's own task while commands the user sends meanwhile wait in a queue.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::mpsc;
use xade_core::{
    AgentProvider, Effort, ModelOption, ProviderError, ProviderEvent, ProviderId, SessionCommand,
    SessionHandle, SpawnConfig, TextWeights, TokenCounting,
};
use xade_opencode::process::{spawn_session_with_config_and_instructions, QUIET_PERIOD};
use xade_opencode::OpenCodeProvider;

use crate::hardware::{detect_hardware, HardwareInfo};
use crate::hf::GgufVariant;
use crate::runtime_manifest::LLAMA_TAG;
use crate::server::{ServerLease, ServerPool};
use crate::store::{InstalledModel, LocalModelStore};
use crate::LocalError;

/// OpenCode's provider id for the local server.
const PROVIDER_KEY: &str = "local";
/// Tokens a reply may take.
const OUTPUT_LIMIT: u64 = 8192;

/// The default of the `local_ai.disabled_tools` setting: tools OpenCode would describe to the model on
/// every request, which are subagents, web access, skills and the Code Mode catalog (automation,
/// image and video generation, OpenCode's own session tools). A local model reads that prompt
/// itself, so each one costs time before the first token; denying them cuts the baseline prompt
/// by more than half. Entries are OpenCode permission actions (`*` matches any run of
/// characters). They go in front of the user's own OpenCode rules, so a user's `allow` still
/// brings one back.
pub const DEFAULT_DISABLED_TOOLS: [&str; 7] = [
    "subagent",
    "webfetch",
    "websearch",
    "skill",
    "automation*",
    "generate_*",
    "opencode*",
];

/// Lists a repo's GGUF variants: `(owner, repo, HF token)`. The live fetch, or a fake in tests.
pub type RepoFetcher =
    Arc<dyn Fn(&str, &str, Option<&str>) -> Result<Vec<GgufVariant>, LocalError> + Send + Sync>;

/// What is in place for Local AI, as of the last preflight.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LocalStatus {
    pub opencode: bool,
    pub runtime: bool,
    pub models: usize,
}

impl LocalStatus {
    pub fn ready(&self) -> bool {
        self.opencode && self.runtime && self.models > 0
    }
}

pub struct LocalProvider {
    store: Arc<LocalModelStore>,
    pool: ServerPool,
    hardware: OnceLock<HardwareInfo>,
    catalog: RwLock<Vec<ModelOption>>,
    status: RwLock<LocalStatus>,
    fetcher: RepoFetcher,
    /// Runs this instead of the Xade-managed `opencode` (tests).
    opencode_override: Option<PathBuf>,
    quiet: Duration,
    /// Tools denied to the next Local sessions; see [`DEFAULT_DISABLED_TOOLS`].
    disabled_tools: RwLock<Vec<String>>,
}

fn read<T: Clone>(lock: &RwLock<T>) -> T {
    lock.read().unwrap_or_else(|e| e.into_inner()).clone()
}

fn write<T>(lock: &RwLock<T>, value: T) {
    *lock.write().unwrap_or_else(|e| e.into_inner()) = value;
}

impl LocalProvider {
    /// Over `store` (`<data dir>/local`), with the real `llama-server` pool and HuggingFace.
    pub fn new(store: Arc<LocalModelStore>) -> Self {
        let pool = ServerPool::new(store.clone());
        Self::with_pool(store, pool)
    }

    pub fn with_pool(store: Arc<LocalModelStore>, pool: ServerPool) -> Self {
        let provider = Self {
            store,
            pool,
            hardware: OnceLock::new(),
            catalog: RwLock::new(Vec::new()),
            status: RwLock::new(LocalStatus::default()),
            fetcher: Arc::new(crate::hf::fetch_repo_variants),
            opencode_override: None,
            quiet: QUIET_PERIOD,
            disabled_tools: RwLock::new(
                DEFAULT_DISABLED_TOOLS
                    .iter()
                    .map(|t| t.to_string())
                    .collect(),
            ),
        };
        provider.refresh_models();
        provider
    }

    /// Fixes the hardware instead of probing it, so tests never run `sysctl`.
    pub fn with_hardware(self, hardware: HardwareInfo) -> Self {
        let _ = self.hardware.set(hardware);
        self
    }

    pub fn with_fetcher(mut self, fetcher: RepoFetcher) -> Self {
        self.fetcher = fetcher;
        self
    }

    /// Runs this `opencode` instead of the managed one.
    pub fn with_opencode(mut self, binary: PathBuf) -> Self {
        self.opencode_override = Some(binary);
        self
    }

    /// Shortens the silence that ends a turn with no prompt behind it, for tests.
    #[doc(hidden)]
    pub fn with_quiet_period(mut self, quiet: Duration) -> Self {
        self.quiet = quiet;
        self
    }

    /// The tools new Local sessions deny (the `local_ai.disabled_tools` setting); sessions already
    /// running keep theirs.
    pub fn set_disabled_tools(&self, tools: Vec<String>) {
        write(&self.disabled_tools, tools);
    }

    pub fn store(&self) -> &Arc<LocalModelStore> {
        &self.store
    }

    pub fn pool(&self) -> &ServerPool {
        &self.pool
    }

    /// The machine's hardware, probed on the first call. Blocking (`sysctl`, `nvidia-smi`): never
    /// call it from the UI thread before [`LocalProvider::hardware_if_known`] has an answer; the
    /// preflight probes it on a worker.
    pub fn hardware(&self) -> &HardwareInfo {
        self.hardware.get_or_init(detect_hardware)
    }

    /// The hardware if it has been probed; never blocks.
    pub fn hardware_if_known(&self) -> Option<&HardwareInfo> {
        self.hardware.get()
    }

    /// What was in place at the last preflight; never blocks.
    pub fn status(&self) -> LocalStatus {
        read(&self.status)
    }

    /// Reads the installed models from disk into `models()`; returns how many there are.
    /// Blocking (small file reads).
    pub fn refresh_models(&self) -> usize {
        let installed = self.store.list_installed();
        let options = installed.iter().map(model_option).collect::<Vec<_>>();
        let count = options.len();
        write(&self.catalog, options);
        count
    }

    /// The GGUF variants in a HuggingFace repo. Blocking.
    pub fn fetch_repo(
        &self,
        owner: &str,
        repo: &str,
        hf_token: Option<&str>,
    ) -> Result<Vec<GgufVariant>, LocalError> {
        (self.fetcher)(owner, repo, hf_token)
    }

    /// Stops every `llama-server`, grace or not. For app exit.
    pub fn shutdown(&self) {
        self.pool.shutdown_all();
    }

    fn opencode_binary(&self) -> Option<PathBuf> {
        self.opencode_override
            .clone()
            .or_else(|| self.store.installed_opencode())
    }
}

fn model_option(model: &InstalledModel) -> ModelOption {
    ModelOption {
        id: model.id.clone(),
        // The name already carries the quant: `Inkling-2-Mini (UD-Q4_K_M)`.
        label: model.name.clone(),
        description: format!("{:.1} GB", model.total_bytes as f64 / 1e9),
        effort_levels: Vec::new(),
    }
}

/// What the child needs to reach the server: OpenCode's `provider.local` entry and the model to
/// start on. Everything else in the user's config is left as it is.
fn opencode_config(model: &InstalledModel, lease: &ServerLease, disabled: &[String]) -> Value {
    let mut config = json!({
        "model": format!("{PROVIDER_KEY}/{}", model.id),
        "provider": {
            PROVIDER_KEY: {
                "npm": "@ai-sdk/openai-compatible",
                "name": "Local AI",
                "options": {"baseURL": lease.base_url(), "apiKey": "local"},
                "models": {
                    model.id.clone(): {
                        "name": model.name.clone(),
                        "tool_call": true,
                        "limit": {"context": model.context_length, "output": OUTPUT_LIMIT},
                    },
                },
            },
        },
    });
    if !disabled.is_empty() {
        config["permissions"] = disabled
            .iter()
            .map(|a| json!({"action": a, "resource": "*", "effect": "deny"}))
            .collect();
    }
    config
}

impl AgentProvider for LocalProvider {
    fn id(&self) -> ProviderId {
        ProviderId::Local
    }

    fn display_name(&self) -> &'static str {
        "Local AI"
    }

    fn models(&self) -> Vec<ModelOption> {
        read(&self.catalog)
    }

    fn default_model(&self) -> String {
        read(&self.catalog)
            .first()
            .map(|m| m.id.clone())
            .unwrap_or_default()
    }

    fn effort_levels(&self) -> Vec<Effort> {
        Vec::new()
    }

    fn token_counting(&self, _model_id: &str) -> Option<TokenCounting> {
        Some(TokenCounting::ByText(TextWeights::GENERAL))
    }

    fn cli_version(&self) -> Option<String> {
        self.store
            .installed_runtime()
            .map(|_| LLAMA_TAG.to_string())
    }

    fn respawn_on_auto_change(&self) -> bool {
        true
    }

    /// Ready when OpenCode, `llama-server` and at least one model are installed; anything less
    /// is `NotInstalled`, which keeps Local out of the provider picker but in Status and the guide.
    /// Also probes the hardware, so the UI thread never has to.
    fn preflight(&self) -> Result<(), ProviderError> {
        self.hardware();
        let status = LocalStatus {
            opencode: self.opencode_binary().is_some(),
            runtime: self.store.installed_runtime().is_some(),
            models: self.refresh_models(),
        };
        write(&self.status, status);
        if status.ready() {
            Ok(())
        } else {
            Err(ProviderError::NotInstalled)
        }
    }

    fn supports_instructions(&self) -> bool {
        true
    }

    fn instructions_apply_on_resume(&self) -> bool {
        true
    }

    fn supports_computer_use(&self) -> bool {
        true
    }

    fn supports_tools(&self) -> bool {
        true
    }

    /// Returns at once; the model loads in the session's task. Must be called inside a tokio
    /// runtime.
    fn spawn(&self, mut cfg: SpawnConfig) -> Result<SessionHandle, ProviderError> {
        let opencode = self.opencode_binary().ok_or(ProviderError::NotInstalled)?;
        let (instructions_path, instructions_text) = match cfg.instructions.take() {
            Some(text) => match xade_acp::instructions::write_file(
                xade_acp::instructions::OPENCODE_FILE,
                &text,
            ) {
                Ok(path) => (Some(path), Some(text)),
                Err(e) => {
                    tracing::warn!(error = %e, "could not write Local instructions; starting without them");
                    (None, None)
                }
            },
            None => (None, None),
        };
        let instructions_delivered = instructions_path.is_some();
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        tokio::spawn(run_session(
            Launch {
                store: self.store.clone(),
                pool: self.pool.clone(),
                opencode,
                quiet: self.quiet,
                disabled_tools: read(&self.disabled_tools),
                instructions_path,
                instructions_text,
            },
            cfg,
            cmd_rx,
            ev_tx,
        ));
        Ok(SessionHandle {
            commands: cmd_tx,
            events: ev_rx,
            instructions_delivered,
        })
    }

    /// Local chats live in OpenCode's history, so OpenCode deletes them. Blocking.
    fn delete_session(&self, provider_session_id: &str) -> Result<(), ProviderError> {
        match self.opencode_binary() {
            Some(binary) => {
                OpenCodeProvider::with_binary(binary).delete_session(provider_session_id)
            }
            None => Ok(()),
        }
    }
}

struct Launch {
    store: Arc<LocalModelStore>,
    pool: ServerPool,
    opencode: PathBuf,
    quiet: Duration,
    disabled_tools: Vec<String>,
    /// The instruction file already written at spawn; passed to OpenCode once, never rewritten.
    instructions_path: Option<PathBuf>,
    /// Its text, kept only so a late config merge that drops the path still falls back to a
    /// prompt instead of losing the instructions.
    instructions_text: Option<String>,
}

/// Ends a session that never started: the error, then the exit the session waits for.
fn fail(ev_tx: &mpsc::UnboundedSender<ProviderEvent>, message: String) {
    let _ = ev_tx.send(ProviderEvent::Error(message));
    let _ = ev_tx.send(ProviderEvent::Exited { code: None });
}

/// The model as the session knows it: OpenCode reports it as `local/<id>`.
fn session_event(event: ProviderEvent) -> ProviderEvent {
    match event {
        ProviderEvent::Started {
            provider_session_id,
            model_id,
        } => ProviderEvent::Started {
            provider_session_id,
            model_id: model_id
                .strip_prefix("local/")
                .map_or(model_id.clone(), str::to_string),
        },
        other => other,
    }
}

async fn run_session(
    launch: Launch,
    mut cfg: SpawnConfig,
    mut commands: mpsc::UnboundedReceiver<SessionCommand>,
    events: mpsc::UnboundedSender<ProviderEvent>,
) {
    let Launch {
        store,
        pool,
        opencode,
        quiet,
        disabled_tools,
        instructions_path,
        instructions_text,
    } = launch;
    let id = cfg.model_id.clone();
    let model = {
        let store = store.clone();
        tokio::task::spawn_blocking(move || store.find_installed(&id))
            .await
            .ok()
            .flatten()
    };
    let Some(model) = model else {
        fail(
            &events,
            format!(
                "Local model {} is not installed \u{2014} open Local models to reinstall",
                cfg.model_id
            ),
        );
        return;
    };

    // Load the model, keeping what the user sends meanwhile.
    let _ = events.send(ProviderEvent::Status(format!(
        "Loading {}\u{2026}",
        model.name
    )));
    let mut queued: VecDeque<SessionCommand> = VecDeque::new();
    let lease = {
        let acquire = pool.acquire(&model);
        tokio::pin!(acquire);
        loop {
            tokio::select! {
                result = &mut acquire => break result,
                command = commands.recv() => match command {
                    // Closed while loading: dropping `acquire` stops the load.
                    None | Some(SessionCommand::Shutdown) => {
                        let _ = events.send(ProviderEvent::Exited { code: None });
                        return;
                    }
                    Some(command) => queued.push_back(command),
                },
            }
        }
    };
    let lease = match lease {
        Ok(lease) => lease,
        Err(e) => {
            fail(&events, provider_message(&e));
            return;
        }
    };

    // Loaded: an empty status clears "Loading…".
    let _ = events.send(ProviderEvent::Status(String::new()));
    cfg.model_id = format!("{PROVIDER_KEY}/{}", model.id);
    let extra = opencode_config(&model, &lease, &disabled_tools);
    let mut inner = match spawn_session_with_config_and_instructions(
        &opencode,
        cfg,
        quiet,
        Some(extra),
        instructions_path.as_deref(),
    ) {
        Ok(inner) => inner,
        Err(e) => {
            fail(&events, provider_message(&e));
            return;
        }
    };
    let mut fallback_instructions = instructions_text.filter(|_| !inner.instructions_delivered);
    if fallback_instructions.is_some() {
        tracing::warn!("OpenCode dropped the Local instructions; sending them in prompts instead");
    }
    let mut fallback_in_prompt = false;
    let mut progress = Progress::default();
    for command in queued {
        progress.sent(&command);
        let (command, used) = prepare_command(command, &fallback_instructions);
        fallback_in_prompt |= used;
        let _ = inner.commands.send(command);
    }

    // Forward until OpenCode is gone. The lease is held to here, so the server outlives the child.
    let mut commands_open = true;
    let mut ticker = tokio::time::interval(SLOTS_POLL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            command = commands.recv(), if commands_open => match command {
                Some(command) => {
                    progress.sent(&command);
                    let (command, used) = prepare_command(command, &fallback_instructions);
                    fallback_in_prompt |= used;
                    let _ = inner.commands.send(command);
                }
                None => {
                    commands_open = false;
                    let _ = inner.commands.send(SessionCommand::Shutdown);
                }
            },
            // While a prompt is being read, ask the server how far it is (one request at a time).
            _ = ticker.tick(), if progress.awaiting && progress.poll.is_none() => {
                let port = lease.port();
                progress.poll = Some(tokio::task::spawn_blocking(move || fetch_prompt_status(port)));
            }
            polled = async {
                match progress.poll.as_mut() {
                    Some(task) => task.await,
                    None => std::future::pending().await,
                }
            }, if progress.poll.is_some() => {
                progress.poll = None;
                if let (true, Ok(Some(text))) = (progress.awaiting, polled) {
                    if progress.last.as_deref() != Some(text.as_str()) {
                        progress.last = Some(text.clone());
                        let _ = events.send(ProviderEvent::Status(text));
                    }
                }
            }
            event = inner.events.recv() => match event {
                Some(event) => {
                    if ends_waiting(&event) {
                        progress.stop();
                    }
                    if is_output_event(&event) && fallback_in_prompt {
                        fallback_in_prompt = false;
                        fallback_instructions = None;
                    }
                    let exited = matches!(event, ProviderEvent::Exited { .. });
                    if events.send(session_event(event)).is_err() && commands_open {
                        commands_open = false;
                        let _ = inner.commands.send(SessionCommand::Shutdown);
                    }
                    if exited {
                        break;
                    }
                }
                None => break,
            },
        }
    }
    drop(lease);
}

/// How often the server is asked how far it is in reading a prompt.
const SLOTS_POLL: Duration = Duration::from_millis(500);

/// Whether a prompt is waiting for its first output, and what the server last said about it.
#[derive(Default)]
struct Progress {
    awaiting: bool,
    last: Option<String>,
    poll: Option<tokio::task::JoinHandle<Option<String>>>,
}

impl Progress {
    /// A command went to OpenCode: a prompt starts the wait, Stop ends it.
    fn sent(&mut self, command: &SessionCommand) {
        match command {
            SessionCommand::SendPrompt(_) => {
                self.awaiting = true;
                self.last = None;
            }
            SessionCommand::Interrupt => self.stop(),
            _ => {}
        }
    }

    fn stop(&mut self) {
        self.awaiting = false;
        // A request in flight finishes on its own and its answer is ignored.
        self.poll = None;
    }
}

/// Whether an event means the model answered, so the fallback text already reached it.
fn is_output_event(event: &ProviderEvent) -> bool {
    match event {
        ProviderEvent::TextDelta(text) | ProviderEvent::ToolInputDelta(text) => !text.is_empty(),
        ProviderEvent::AssistantText { text } => !text.is_empty(),
        ProviderEvent::ThinkingProgress { .. }
        | ProviderEvent::ToolUse { .. }
        | ProviderEvent::PermissionRequest { .. } => true,
        _ => false,
    }
}

/// `/name` or `/plugin:name` first, as opposed to a message that starts with a path.
fn is_slash_command(text: &str) -> bool {
    text.strip_prefix('/')
        .and_then(|rest| rest.split(char::is_whitespace).next())
        .is_some_and(|name| !name.is_empty() && !name.contains('/'))
}

/// Adds the prewritten instructions to a prompt when the late config merge dropped their file;
/// slash commands go alone and return false until a real prompt carries the text.
fn prepare_command(
    command: SessionCommand,
    instructions: &Option<String>,
) -> (SessionCommand, bool) {
    let SessionCommand::SendPrompt(prompt) = command else {
        return (command, false);
    };
    let Some(top) = instructions.as_deref() else {
        return (SessionCommand::SendPrompt(prompt), false);
    };
    if is_slash_command(&prompt) {
        return (SessionCommand::SendPrompt(prompt), false);
    }
    if prompt.starts_with(top) {
        (SessionCommand::SendPrompt(prompt), true)
    } else {
        (SessionCommand::SendPrompt(format!("{top}\n{prompt}")), true)
    }
}

/// Output that ends the wait; the session clears the status text on each of these.
fn ends_waiting(event: &ProviderEvent) -> bool {
    matches!(
        event,
        ProviderEvent::TextDelta(_)
            | ProviderEvent::ThinkingProgress { .. }
            | ProviderEvent::ToolUse { .. }
            | ProviderEvent::AssistantText { .. }
            | ProviderEvent::PermissionRequest { .. }
            | ProviderEvent::TurnComplete { .. }
            | ProviderEvent::Exited { .. }
    )
}

/// `GET /slots` of the server on `port`, as status text. Blocking; any failure is `None`.
fn fetch_prompt_status(port: u16) -> Option<String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(1)))
        .build()
        .into();
    let mut response = agent
        .get(format!("http://127.0.0.1:{port}/slots"))
        .call()
        .ok()?;
    let body = response.body_mut().read_to_string().ok()?;
    prompt_status(&body)
}

/// `Reading prompt 8.2k / 9.6k tokens…` from a `/slots` answer: the slot that is processing with
/// the longest prompt, while it is still reading it (or has not produced a token yet). Anything
/// else, such as a missing field or a slot already decoding, says nothing.
pub(crate) fn prompt_status(slots: &str) -> Option<String> {
    let slots: Value = serde_json::from_str(slots).ok()?;
    let (done, total) = slots
        .as_array()?
        .iter()
        .filter(|slot| slot.get("is_processing").and_then(Value::as_bool) == Some(true))
        .filter_map(|slot| {
            let total = slot.get("n_prompt_tokens")?.as_u64().filter(|n| *n > 0)?;
            let done = slot.get("n_prompt_tokens_processed")?.as_u64()?;
            let decoded = slot
                .pointer("/next_token/0/n_decoded")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            (done < total || decoded == 0).then_some((done.min(total), total))
        })
        .max_by_key(|(_, total)| *total)?;
    Some(format!(
        "Reading prompt {:.1}k / {:.1}k tokens\u{2026}",
        done as f64 / 1000.0,
        total as f64 / 1000.0
    ))
}

fn provider_message(error: &ProviderError) -> String {
    match error {
        ProviderError::Spawn(m) | ProviderError::Protocol(m) => m.clone(),
        other => other.to_string(),
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::server::PoolOptions;
    use crate::testing::{crashing_binary, fake_binary, seed};
    use std::time::Instant;

    const WAIT: Duration = Duration::from_secs(20);
    const SID: &str = "ses_local";

    // ---- scripts for the fake `opencode` (the one the opencode crate's tests use) ------------

    fn request(method: &str, label: &str) -> Value {
        json!({"dir": "in", "frame": {"method": method, "id": label}})
    }

    fn out(frame: Value) -> Value {
        json!({"dir": "out", "frame": frame})
    }

    fn answer(label: &str, result: Value) -> Value {
        out(json!({"jsonrpc": "2.0", "id": label, "result": result}))
    }

    fn options(model: &str) -> Value {
        let list = |v: &[&str]| v.iter().map(|v| json!({"value": v})).collect::<Vec<_>>();
        json!([
            {"id": "model", "currentValue": model, "options": list(&[model])},
            {"id": "effort", "currentValue": "default", "options": list(&["default"])},
            {"id": "mode", "currentValue": "build", "options": list(&["build", "plan"])},
        ])
    }

    /// Handshake, a session on model `m`, the switch to the local model, then one prompt.
    fn script() -> Vec<Value> {
        vec![
            request("initialize", "init"),
            answer(
                "init",
                json!({"protocolVersion": 1, "agentInfo": {"name": "OpenCode", "version": "2.4.5"}}),
            ),
            request("session/new", "new"),
            answer(
                "new",
                json!({"sessionId": SID, "configOptions": options("m")}),
            ),
            request("session/set_config_option", "model"),
            answer("model", json!({"configOptions": options("m")})),
            request("session/prompt", "p"),
            out(
                json!({"jsonrpc": "2.0", "method": "session/update", "params": {
                "sessionId": SID,
                "update": {"sessionUpdate": "agent_message_chunk",
                           "content": {"type": "text", "text": "hi from local"}}}}),
            ),
            answer(
                "p",
                json!({"stopReason": "end_turn", "usage": {"inputTokens": 1, "outputTokens": 1}}),
            ),
        ]
    }

    /// [`script`] with the model taking its time to answer, so the prompt is "being read".
    fn slow_script() -> Vec<Value> {
        let mut s = script();
        let at = s
            .iter()
            .position(|e| e["frame"]["method"] == "session/prompt")
            .unwrap()
            + 1;
        s.insert(at, json!({"dir": "meta", "frame": {"sleep": 1.3}}));
        s
    }

    struct Rig {
        tmp: tempfile::TempDir,
        store: Arc<LocalModelStore>,
        opencode: PathBuf,
    }

    impl Rig {
        fn new(script: &[Value]) -> Rig {
            let tmp = tempfile::tempdir().unwrap();
            let store = Arc::new(LocalModelStore::new(tmp.path().join("local")));
            let home = tmp.path().join("opencode-home");
            std::fs::create_dir_all(&home).unwrap();
            let lines: Vec<String> = script.iter().map(Value::to_string).collect();
            std::fs::write(home.join("script.ndjson"), lines.join("\n")).unwrap();
            std::fs::write(
                home.join("fixture"),
                home.join("script.ndjson").to_string_lossy().as_bytes(),
            )
            .unwrap();
            // Never write an executable at test time ("text file busy"): link the committed stub.
            let opencode = home.join("opencode");
            std::os::unix::fs::symlink(
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../opencode/tests/fake_opencode.py"
                ),
                &opencode,
            )
            .unwrap();
            Rig {
                tmp,
                store,
                opencode,
            }
        }

        fn log(&self, name: &str) -> Vec<Value> {
            std::fs::read_to_string(self.tmp.path().join("opencode-home").join(name))
                .unwrap_or_default()
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect()
        }

        fn provider(&self, llama: PathBuf, grace_ms: u64) -> LocalProvider {
            let pool = ServerPool::with_options(
                self.store.clone(),
                PoolOptions {
                    idle_grace: Duration::from_millis(grace_ms),
                    startup_timeout: Duration::from_secs(20),
                    health_poll: Duration::from_millis(20),
                    binary: Some(llama),
                },
            );
            LocalProvider::with_pool(self.store.clone(), pool)
                .with_opencode(self.opencode.clone())
                .with_quiet_period(Duration::from_millis(300))
        }
    }

    fn cfg(model: &str, auto: bool) -> SpawnConfig {
        SpawnConfig {
            shell_wiring: None,
            cwd: std::env::temp_dir(),
            model_id: model.into(),
            effort: Effort::Default,
            auto_mode: auto,
            resume: None,
            computer_use: None,
            tools: None,
            instructions: None,
        }
    }

    async fn until(
        handle: &mut SessionHandle,
        stop: impl Fn(&ProviderEvent) -> bool,
    ) -> Vec<ProviderEvent> {
        let mut seen = Vec::new();
        tokio::time::timeout(WAIT, async {
            while let Some(event) = handle.events.recv().await {
                let done = stop(&event);
                seen.push(event);
                if done {
                    return;
                }
            }
            panic!("event channel closed; got {seen:?}");
        })
        .await
        .unwrap_or_else(|_| panic!("timed out; got {seen:?}"));
        seen
    }

    fn is_turn(e: &ProviderEvent) -> bool {
        matches!(e, ProviderEvent::TurnComplete { .. })
    }

    fn is_exit(e: &ProviderEvent) -> bool {
        matches!(e, ProviderEvent::Exited { .. })
    }

    /// The pids recorded in the pool's `run/` folder.
    fn pids(store: &LocalModelStore) -> Vec<u32> {
        std::fs::read_dir(store.root().join("run"))
            .map(|d| {
                d.filter_map(Result::ok)
                    .filter_map(|e| e.file_name().to_str()?.strip_suffix(".pid")?.parse().ok())
                    .collect()
            })
            .unwrap_or_default()
    }

    async fn eventually(what: &str, mut ok: impl FnMut() -> bool) {
        let start = Instant::now();
        while !ok() {
            assert!(start.elapsed() < WAIT, "{what}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn spawn_returns_at_once_and_what_is_sent_while_the_model_loads_is_kept() {
        let rig = Rig::new(&script());
        let model = seed(&rig.store, "unsloth", "Inkling-2-Mini-GGUF", "UD-Q4_K_M");
        let slow = fake_binary(rig.tmp.path(), "slow", 500);
        let provider = rig.provider(slow, 60_000);
        let started = Instant::now();
        let mut handle = provider.spawn(cfg(&model.id, false)).unwrap();
        assert!(
            started.elapsed() < Duration::from_millis(250),
            "spawn did not wait for the load"
        );
        handle
            .commands
            .send(SessionCommand::SendPrompt("hello".into()))
            .unwrap();
        let events = until(&mut handle, is_turn).await;
        assert!(
            started.elapsed() >= Duration::from_millis(450),
            "the prompt waited for the model"
        );
        assert!(events.iter().any(|e| matches!(e,
            ProviderEvent::Started { provider_session_id, model_id }
                if provider_session_id == SID && *model_id == model.id)));
        assert!(events.contains(&ProviderEvent::TextDelta("hi from local".into())));
        let prompts: Vec<_> = rig
            .log("in.log")
            .into_iter()
            .filter(|f| f["method"] == "session/prompt")
            .map(|f| {
                f["params"]["prompt"][0]["text"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(prompts, ["hello"]);
        handle.commands.send(SessionCommand::Shutdown).unwrap();
        until(&mut handle, is_exit).await;
        provider.shutdown();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unwritable_instruction_root_starts_without_instructions_in_config() {
        let rig = Rig::new(&script());
        let model = seed(&rig.store, "o", "A-GGUF", "Q4_K_M");
        let sandbox = tempfile::tempdir().unwrap();
        let blocked = sandbox.path().join("instructions-root");
        std::fs::write(&blocked, "a file where the root folder belongs").unwrap();
        let provider = rig.provider(fake_binary(rig.tmp.path(), "llama", 0), 60_000);
        let mut config = cfg(&model.id, false);
        config.instructions = Some("[Xade Checks]".into());
        let mut handle = xade_core::instructions::with_root(&blocked, || provider.spawn(config))
            .expect("spawn still starts");
        assert!(
            !handle.instructions_delivered,
            "a failed write must send the text in the prompt"
        );
        handle
            .commands
            .send(SessionCommand::SendPrompt("hello".into()))
            .unwrap();
        let evs = until(&mut handle, is_turn).await;
        assert!(evs.contains(&ProviderEvent::TextDelta("hi from local".into())));
        handle.commands.send(SessionCommand::Shutdown).unwrap();
        until(&mut handle, is_exit).await;
        let text: String = serde_json::from_value(rig.log_env()).unwrap();
        let config: Value = serde_json::from_str(&text).unwrap();
        assert!(config.get("instructions").is_none(), "{config}");
        provider.shutdown();
    }

    #[test]
    fn local_fallback_prepends_instructions_to_prompts_until_an_answer() {
        let top = Some("[Xade Checks]".to_string());
        let prompt = |text: &str, top: &Option<String>| {
            prepare_command(SessionCommand::SendPrompt(text.into()), top)
        };
        assert_eq!(
            prompt("hello", &top),
            (
                SessionCommand::SendPrompt("[Xade Checks]\nhello".into()),
                true
            )
        );
        assert_eq!(
            prompt("/compact", &top),
            (SessionCommand::SendPrompt("/compact".into()), false),
            "a slash command goes alone and does not count as sent"
        );
        assert_eq!(
            prompt("hello", &None),
            (SessionCommand::SendPrompt("hello".into()), false),
            "an answer ends the fallback"
        );
        assert_eq!(
            prompt("[Xade Checks]\nhello", &top),
            (
                SessionCommand::SendPrompt("[Xade Checks]\nhello".into()),
                true
            ),
            "never twice"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn local_instructions_are_written_once_and_passed_to_the_child() {
        let rig = Rig::new(&script());
        let model = seed(&rig.store, "o", "A-GGUF", "Q4_K_M");
        let root = rig.tmp.path().join("own-instructions-root");
        let provider = rig.provider(fake_binary(rig.tmp.path(), "llama", 0), 60_000);
        let mut config = cfg(&model.id, false);
        config.instructions = Some("[Xade Checks]".into());
        let mut handle =
            xade_core::instructions::with_root(&root, || provider.spawn(config)).expect("spawn");
        assert!(handle.instructions_delivered);
        handle
            .commands
            .send(SessionCommand::SendPrompt("hello".into()))
            .unwrap();
        until(&mut handle, is_turn).await;
        handle.commands.send(SessionCommand::Shutdown).unwrap();
        until(&mut handle, is_exit).await;
        let text: String = serde_json::from_value(rig.log_env()).unwrap();
        let config: Value = serde_json::from_str(&text).unwrap();
        let list = config["instructions"].as_array().expect("instructions");
        assert_eq!(list.len(), 1);
        let path = PathBuf::from(list[0].as_str().expect("path"));
        assert!(path.starts_with(&root), "{}", path.display());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "[Xade Checks]");
        let prompts: Vec<_> = rig
            .log("in.log")
            .into_iter()
            .filter(|f| f["method"] == "session/prompt")
            .map(|f| {
                f["params"]["prompt"][0]["text"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(
            prompts,
            ["hello"],
            "the channel carried the text, not the prompt"
        );
        provider.shutdown();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_child_gets_the_local_provider_the_prefixed_model_and_the_right_permissions() {
        let model_id = "unsloth/Inkling-2-Mini-GGUF:UD-Q4_K_M";
        for auto in [false, true] {
            let rig = Rig::new(&script());
            seed(&rig.store, "unsloth", "Inkling-2-Mini-GGUF", "UD-Q4_K_M");
            let provider = rig.provider(fake_binary(rig.tmp.path(), "llama", 0), 60_000);
            let mut config = cfg(model_id, auto);
            config.computer_use = Some(xade_core::McpSpec {
                name: xade_core::computer::SERVER_NAME.to_string(),
                command: "/apps/xade".into(),
                args: vec!["--mcp-computer".into()],
                env: Vec::new(),
            });
            let mut handle = provider.spawn(config).unwrap();
            handle
                .commands
                .send(SessionCommand::SendPrompt("go".into()))
                .unwrap();
            until(&mut handle, is_turn).await;
            // OpenCode gets the server from its config; ACP's list stays empty.
            let new = rig.log("in.log");
            let new = new.iter().find(|f| f["method"] == "session/new").unwrap();
            assert_eq!(new["params"]["mcpServers"], json!([]));

            let text: String = serde_json::from_value(rig.log_env()).unwrap();
            let config: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(config["model"], format!("local/{model_id}"));
            let server = &config["mcp"]["servers"]["xade_computer"];
            assert_eq!(server["codemode"], false);
            assert_eq!(server["command"], json!(["/apps/xade", "--mcp-computer"]));
            let local = &config["provider"]["local"];
            assert_eq!(local["npm"], "@ai-sdk/openai-compatible");
            assert_eq!(local["options"]["apiKey"], "local");
            let base = local["options"]["baseURL"].as_str().unwrap();
            assert!(
                base.starts_with("http://127.0.0.1:") && base.ends_with("/v1"),
                "{base}"
            );
            let entry = &local["models"][model_id];
            assert_eq!(entry["tool_call"], true);
            assert_eq!(entry["limit"], json!({"context": 32768, "output": 8192}));
            // The lean deny rules are always there; Auto OFF adds Xade Code's ask rules after them.
            let rules = config["permissions"].as_array().unwrap();
            let effect = |e: &str| rules.iter().filter(|r| r["effect"] == e).count();
            assert_eq!(effect("deny"), DEFAULT_DISABLED_TOOLS.len(), "auto={auto}");
            assert_eq!(effect("ask") > 0, !auto, "auto={auto}");
            assert_eq!(rules[0]["effect"], "deny", "denies come first");

            // OpenCode is asked for the prefixed model, never the bare one.
            let chosen: Vec<_> = rig
                .log("in.log")
                .into_iter()
                .filter(|f| f["method"] == "session/set_config_option")
                .map(|f| f["params"]["value"].as_str().unwrap().to_string())
                .collect();
            assert_eq!(chosen, [format!("local/{model_id}")]);
            handle.commands.send(SessionCommand::Shutdown).unwrap();
            until(&mut handle, is_exit).await;
            provider.shutdown();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn local_config_carries_zero_one_or_both_mcp_servers() {
        let computer = xade_core::McpSpec {
            name: xade_core::computer::SERVER_NAME.to_string(),
            command: "/apps/xade".into(),
            args: vec!["--mcp-computer".into()],
            env: Vec::new(),
        };
        let tools = xade_core::McpSpec {
            name: xade_core::TOOLS_MCP_SERVER_NAME.to_string(),
            command: "/apps/xade".into(),
            args: vec!["--mcp-tools".into(), "/w".into()],
            env: Vec::new(),
        };
        for (has_computer, has_tools) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            let rig = Rig::new(&script());
            let model = seed(&rig.store, "o", "A-GGUF", "Q4_K_M");
            let provider = rig.provider(fake_binary(rig.tmp.path(), "llama", 0), 60_000);
            let mut config = cfg(&model.id, false);
            if has_computer {
                config.computer_use = Some(computer.clone());
            }
            if has_tools {
                config.tools = Some(tools.clone());
            }
            let mut handle = provider.spawn(config).unwrap();
            let env_path = rig.tmp.path().join("opencode-home/env.json");
            let mut parsed = None;
            let start = Instant::now();
            while parsed.is_none() {
                assert!(start.elapsed() < WAIT, "env not written");
                if let Ok(text) = std::fs::read_to_string(&env_path) {
                    parsed =
                        serde_json::from_str::<Value>(&text)
                            .ok()
                            .and_then(|value| match value {
                                Value::String(inner) => serde_json::from_str(&inner).ok(),
                                value if value.is_object() => Some(value),
                                _ => None,
                            });
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let config = parsed.expect("json");
            let servers = config
                .get("mcp")
                .and_then(|m| m.get("servers"))
                .and_then(Value::as_object);
            let expected = usize::from(has_computer) + usize::from(has_tools);
            assert_eq!(servers.map_or(0, |s| s.len()), expected);
            if has_computer {
                assert!(servers.unwrap().contains_key("xade_computer"));
            }
            if has_tools {
                assert!(servers.unwrap().contains_key("xade_tools"));
            }
            handle.commands.send(SessionCommand::Shutdown).unwrap();
            until(&mut handle, is_exit).await;
            provider.shutdown();
        }
    }

    impl Rig {
        fn log_env(&self) -> Value {
            let text =
                std::fs::read_to_string(self.tmp.path().join("opencode-home/env.json")).unwrap();
            serde_json::from_str(&text).unwrap()
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_server_lease_is_released_when_the_session_ends() {
        let rig = Rig::new(&script());
        let model = seed(&rig.store, "o", "A-GGUF", "Q4_K_M");
        let provider = rig.provider(fake_binary(rig.tmp.path(), "llama", 0), 100);
        let mut handle = provider.spawn(cfg(&model.id, false)).unwrap();
        handle
            .commands
            .send(SessionCommand::SendPrompt("x".into()))
            .unwrap();
        until(&mut handle, is_turn).await;
        assert!(provider.pool().has_active_lease(&model.id));
        let pid = pids(&rig.store)[0];
        handle.commands.send(SessionCommand::Shutdown).unwrap();
        until(&mut handle, is_exit).await;
        eventually("lease released", || {
            !provider.pool().has_active_lease(&model.id)
        })
        .await;
        // And with it the server and its pid file, once the grace passes.
        eventually("server stopped", || {
            !xade_core::proc::pid_alive(pid) && pids(&rig.store).is_empty()
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn closing_while_the_model_loads_stops_the_load() {
        let rig = Rig::new(&script());
        let model = seed(&rig.store, "o", "A-GGUF", "Q4_K_M");
        let provider = rig.provider(fake_binary(rig.tmp.path(), "llama", 60_000), 60_000);
        let mut handle = provider.spawn(cfg(&model.id, false)).unwrap();
        eventually("loading started", || !pids(&rig.store).is_empty()).await;
        let pid = pids(&rig.store)[0];
        handle.commands.send(SessionCommand::Shutdown).unwrap();
        let events = until(&mut handle, is_exit).await;
        // It said it was loading, then ended without ever starting OpenCode.
        assert!(
            matches!(&events[..], [ProviderEvent::Status(s), ProviderEvent::Exited { code: None }]
                if s.starts_with("Loading ")),
            "{events:?}"
        );
        eventually("server killed", || !xade_core::proc::pid_alive(pid)).await;
        assert!(pids(&rig.store).is_empty());
        assert!(!provider.pool().has_active_lease(&model.id));
        assert!(rig.log("runs.log").is_empty(), "opencode never started");

        // A dropped command channel is the same as a Shutdown.
        let handle = provider.spawn(cfg(&model.id, false)).unwrap();
        let SessionHandle {
            commands,
            mut events,
            ..
        } = handle;
        eventually("loading started again", || !pids(&rig.store).is_empty()).await;
        drop(commands);
        let loading = tokio::time::timeout(WAIT, events.recv()).await.unwrap();
        assert!(
            matches!(loading, Some(ProviderEvent::Status(_))),
            "{loading:?}"
        );
        let exited = tokio::time::timeout(WAIT, events.recv()).await.unwrap();
        assert_eq!(exited, Some(ProviderEvent::Exited { code: None }));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_missing_model_or_a_server_that_crashes_is_an_error_then_an_exit() {
        let rig = Rig::new(&script());
        let provider = rig.provider(fake_binary(rig.tmp.path(), "llama", 0), 60_000);
        let mut handle = provider.spawn(cfg("o/gone:Q4", false)).unwrap();
        let events = until(&mut handle, is_exit).await;
        assert!(
            matches!(&events[0], ProviderEvent::Error(m)
                if m.contains("o/gone:Q4") && m.contains("open Local models to reinstall")),
            "{events:?}"
        );

        let model = seed(&rig.store, "o", "A-GGUF", "Q4_K_M");
        let crash = rig.provider(crashing_binary(rig.tmp.path()), 60_000);
        let mut handle = crash.spawn(cfg(&model.id, false)).unwrap();
        let events = until(&mut handle, is_exit).await;
        assert!(
            matches!(&events[1], ProviderEvent::Error(m) if m.contains("boom: cannot load model")),
            "{events:?}"
        );
        assert!(rig.log("runs.log").is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_busy_model_refuses_a_second_one_with_a_clear_error() {
        let rig = Rig::new(&script());
        let a = seed(&rig.store, "o", "A-GGUF", "Q4_K_M");
        let b = seed(&rig.store, "o", "B-GGUF", "Q4_K_M");
        let provider = rig.provider(fake_binary(rig.tmp.path(), "llama", 0), 60_000);
        let mut first = provider.spawn(cfg(&a.id, false)).unwrap();
        first
            .commands
            .send(SessionCommand::SendPrompt("x".into()))
            .unwrap();
        until(&mut first, is_turn).await;
        let mut second = provider.spawn(cfg(&b.id, false)).unwrap();
        let events = until(&mut second, is_exit).await;
        assert!(
            matches!(&events[1], ProviderEvent::Error(m) if m.contains("in use by another session")),
            "{events:?}"
        );
        first.commands.send(SessionCommand::Shutdown).unwrap();
        until(&mut first, is_exit).await;
        provider.shutdown();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn spawn_without_opencode_is_not_installed() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(LocalModelStore::new(tmp.path().join("local")));
        let provider = LocalProvider::new(store);
        assert!(matches!(
            provider.spawn(cfg("x", false)),
            Err(ProviderError::NotInstalled)
        ));
        assert_eq!(provider.delete_session("ses_1"), Ok(()));
    }

    #[test]
    fn token_counting_uses_general_weights_for_every_local_model() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(LocalModelStore::new(tmp.path().join("local")));
        let provider = LocalProvider::new(store);
        for model_id in ["Qwen/Qwen3-8B:Q4_K_M", "claude-local/Qwen3-8B:Q4_K_M"] {
            assert_eq!(
                provider.token_counting(model_id),
                Some(TokenCounting::ByText(TextWeights::GENERAL)),
                "{model_id}"
            );
        }
    }

    #[test]
    fn preflight_wants_opencode_the_runtime_and_a_model() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(LocalModelStore::new(tmp.path().join("local")));
        let hw = HardwareInfo::apple_silicon("Apple M5 Pro", 48 << 30);
        let provider = LocalProvider::new(store.clone())
            .with_hardware(hw.clone())
            .with_opencode(PathBuf::from("/bin/sh"));
        assert_eq!(provider.id(), ProviderId::Local);
        assert_eq!(provider.display_name(), "Local AI");
        assert!(provider.effort_levels().is_empty());
        assert!(provider.respawn_on_auto_change());
        assert!(provider.supports_tools());
        assert_eq!(provider.account_label(), None);
        assert_eq!(provider.hardware_if_known(), Some(&hw));

        assert_eq!(provider.preflight(), Err(ProviderError::NotInstalled));
        assert_eq!(
            provider.status(),
            LocalStatus {
                opencode: true,
                runtime: false,
                models: 0
            }
        );
        assert_eq!(provider.default_model(), "");
        assert!(provider.models().is_empty());
        assert_eq!(provider.cli_version(), None);

        // The runtime and a model arrive; the next preflight sees them and fills `models()`.
        let runtime = store.root().join("runtime").join(LLAMA_TAG);
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::write(runtime.join("llama-server"), b"x").unwrap();
        std::fs::write(runtime.join("runtime.json"), b"{}").unwrap();
        assert_eq!(provider.preflight(), Err(ProviderError::NotInstalled));
        let model = seed(&store, "unsloth", "Inkling-2-Mini-GGUF", "UD-Q4_K_M");
        assert_eq!(provider.preflight(), Ok(()));
        assert!(provider.status().ready());
        assert_eq!(provider.cli_version().as_deref(), Some(LLAMA_TAG));
        assert_eq!(provider.default_model(), model.id);
        let models = provider.models();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, model.id);
        assert_eq!(models[0].label, "Inkling-2-Mini-GGUF (UD-Q4_K_M)");
        assert!(models[0].effort_levels.is_empty());

        // Deleting it empties the list again at the next refresh.
        store.delete_model(&model.id, provider.pool()).unwrap();
        assert_eq!(provider.refresh_models(), 0);
        assert!(provider.models().is_empty());
    }

    #[test]
    fn the_repo_fetcher_is_injectable() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(LocalModelStore::new(tmp.path().join("local")));
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        let provider = LocalProvider::new(store).with_fetcher(Arc::new(move |o, r, t| {
            log.lock()
                .unwrap()
                .push((o.to_string(), r.to_string(), t.map(String::from)));
            Ok(Vec::new())
        }));
        assert!(provider
            .fetch_repo("unsloth", "Qwen3-8B-GGUF", Some("tok"))
            .unwrap()
            .is_empty());
        assert_eq!(
            *seen.lock().unwrap(),
            [(
                "unsloth".to_string(),
                "Qwen3-8B-GGUF".to_string(),
                Some("tok".to_string())
            )]
        );
    }

    #[test]
    fn delete_session_runs_opencodes_own_delete() {
        let rig = Rig::new(&[]);
        let provider = LocalProvider::new(rig.store.clone()).with_opencode(rig.opencode.clone());
        provider.delete_session("ses_1").unwrap();
        let runs = rig.log("runs.log");
        assert_eq!(
            runs[0]["argv"],
            json!(["session", "delete", "--standalone", "ses_1"])
        );
        assert!(matches!(
            provider.delete_session("../x"),
            Err(ProviderError::Protocol(_))
        ));
    }

    /// Manual check with the real `opencode`, `llama-server` and a model: a prompt that needs a
    /// tool call goes through the whole stack.
    /// `XADE_LIVE_OPENCODE=<opencode> XADE_LIVE_LLAMA=<llama-server> XADE_LIVE_GGUF=<model.gguf>
    /// cargo test -p xade-local live_session -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "needs real binaries and a model"]
    async fn live_session_runs_a_tool_call_through_the_whole_stack() {
        let var = |k: &str| PathBuf::from(std::env::var(k).unwrap());
        let (opencode, llama, gguf) = (
            var("XADE_LIVE_OPENCODE"),
            var("XADE_LIVE_LLAMA"),
            var("XADE_LIVE_GGUF"),
        );
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(LocalModelStore::new(tmp.path().join("local")));
        let dir = store
            .model_dir("unsloth", "Inkling-2-Mini-GGUF", "UD-Q4_K_M")
            .unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let name = gguf.file_name().unwrap().to_string_lossy().into_owned();
        std::os::unix::fs::symlink(&gguf, dir.join(&name)).unwrap();
        let size = std::fs::metadata(&gguf).unwrap().len();
        store
            .write_manifest(&InstalledModel {
                id: "unsloth/Inkling-2-Mini-GGUF:UD-Q4_K_M".into(),
                name: "Inkling-2-Mini (UD-Q4_K_M)".into(),
                repo: "unsloth/Inkling-2-Mini-GGUF".into(),
                quant: "UD-Q4_K_M".into(),
                files: vec![crate::store::InstalledFile {
                    filename: name,
                    size_bytes: size,
                    sha256: None,
                }],
                total_bytes: size,
                context_length: 32768,
                installed_at: 0,
                dir,
            })
            .unwrap();
        let provider = LocalProvider::with_pool(
            store.clone(),
            ServerPool::with_options(
                store.clone(),
                PoolOptions {
                    binary: Some(llama),
                    idle_grace: Duration::from_millis(200),
                    ..PoolOptions::default()
                },
            ),
        )
        .with_opencode(opencode);
        let work = tempfile::tempdir().unwrap();
        std::fs::write(work.path().join("hello.txt"), "xade-l3-sentinel-7\n").unwrap();
        let mut config = cfg("unsloth/Inkling-2-Mini-GGUF:UD-Q4_K_M", true);
        config.cwd = work.path().to_path_buf();
        let mut handle = provider.spawn(config).unwrap();
        handle
            .commands
            .send(SessionCommand::SendPrompt(
                "Read the file hello.txt with your read tool and tell me what it says.".into(),
            ))
            .unwrap();
        let events = tokio::time::timeout(Duration::from_secs(300), async {
            let mut seen = Vec::new();
            while let Some(event) = handle.events.recv().await {
                println!("{event:?}");
                let done = is_turn(&event);
                seen.push(event);
                if done {
                    break;
                }
            }
            seen
        })
        .await
        .unwrap();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, ProviderEvent::ToolUse { .. })),
            "no tool call"
        );
        let said: String = events
            .iter()
            .filter_map(|e| match e {
                ProviderEvent::TextDelta(t) | ProviderEvent::AssistantText { text: t } => {
                    Some(t.as_str())
                }
                _ => None,
            })
            .collect();
        assert!(said.contains("xade-l3-sentinel-7"), "{said}");
        handle.commands.send(SessionCommand::Shutdown).unwrap();
        until(&mut handle, is_exit).await;
        provider.shutdown();
    }

    #[test]
    fn a_slots_answer_becomes_prompt_progress_text() {
        // The real payload, a prompt 8.2k of 9.6k tokens read.
        assert_eq!(
            prompt_status(crate::testing::SLOTS).as_deref(),
            Some("Reading prompt 8.2k / 9.6k tokens\u{2026}")
        );
        let slot = |processing: bool, total: u64, done: u64, decoded: u64| {
            json!({"is_processing": processing, "n_prompt_tokens": total,
                   "n_prompt_tokens_processed": done,
                   "next_token": [{"n_decoded": decoded}]})
        };
        let status = |slots: Value| prompt_status(&slots.to_string());
        // Idle, or already writing the answer: nothing to say.
        assert_eq!(status(json!([slot(false, 9643, 0, 0)])), None);
        assert_eq!(status(json!([slot(true, 9643, 9643, 12)])), None);
        // Read everything but not a token out yet: still the prompt.
        assert_eq!(
            status(json!([slot(true, 9643, 9643, 0)])).as_deref(),
            Some("Reading prompt 9.6k / 9.6k tokens\u{2026}")
        );
        // The chat's long prompt wins over a title request's short one.
        assert_eq!(
            status(json!([slot(true, 80, 10, 0), slot(true, 9643, 4000, 0)])).as_deref(),
            Some("Reading prompt 4.0k / 9.6k tokens\u{2026}")
        );
        // A slot that lacks a field is skipped, not guessed at.
        assert_eq!(
            status(json!([{"is_processing": true, "n_prompt_tokens": 100}])),
            None
        );
        assert_eq!(status(json!([slot(true, 0, 0, 0)])), None);
        for bad in ["", "not json", "{}", "[]", "[1, 2]", "null"] {
            assert_eq!(prompt_status(bad), None, "{bad}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_session_says_when_a_model_loads_and_how_far_it_has_read_the_prompt() {
        let rig = Rig::new(&slow_script());
        let model = seed(&rig.store, "o", "A-GGUF", "Q4_K_M");
        let provider = rig.provider(fake_binary(rig.tmp.path(), "llama", 300), 60_000);
        let mut handle = provider.spawn(cfg(&model.id, false)).unwrap();
        handle
            .commands
            .send(SessionCommand::SendPrompt("hello".into()))
            .unwrap();
        let events = until(&mut handle, is_turn).await;
        let statuses: Vec<(usize, &str)> = events
            .iter()
            .enumerate()
            .filter_map(|(i, e)| match e {
                ProviderEvent::Status(s) => Some((i, s.as_str())),
                _ => None,
            })
            .collect();
        let texts: Vec<&str> = statuses.iter().map(|(_, s)| *s).collect();
        // Loading, then cleared once loaded, then the prompt's progress (said once).
        assert_eq!(
            texts,
            [
                "Loading A-GGUF (Q4_K_M)\u{2026}",
                "",
                "Reading prompt 8.2k / 9.6k tokens\u{2026}"
            ]
        );
        assert_eq!(statuses[0].0, 0, "the first thing a session says");
        // The progress comes before the answer starts.
        let first_text = events
            .iter()
            .position(|e| matches!(e, ProviderEvent::TextDelta(_)))
            .unwrap();
        assert!(statuses[2].0 < first_text, "{events:?}");
        handle.commands.send(SessionCommand::Shutdown).unwrap();
        until(&mut handle, is_exit).await;
        provider.shutdown();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn loading_is_cleared_when_the_model_is_up_even_with_no_prompt() {
        let rig = Rig::new(&script());
        let model = seed(&rig.store, "o", "A-GGUF", "Q4_K_M");
        let provider = rig.provider(fake_binary(rig.tmp.path(), "llama", 200), 60_000);
        let mut handle = provider.spawn(cfg(&model.id, false)).unwrap();
        let mut said = Vec::new();
        while said.len() < 2 {
            match tokio::time::timeout(WAIT, handle.events.recv())
                .await
                .unwrap()
            {
                Some(ProviderEvent::Status(s)) => said.push(s),
                other => panic!("only status events before any prompt, got {other:?}"),
            }
        }
        // No prompt was sent: it says it is loading, then clears that, and nothing else.
        assert_eq!(said, ["Loading A-GGUF (Q4_K_M)\u{2026}", ""]);
        assert!(
            tokio::time::timeout(Duration::from_millis(800), handle.events.recv())
                .await
                .is_err(),
            "no polling and no further status while idle"
        );
        handle.commands.send(SessionCommand::Shutdown).unwrap();
        until(&mut handle, is_exit).await;
        provider.shutdown();
    }

    #[test]
    fn opencode_reports_the_model_as_local_slash_id_and_the_session_sees_the_bare_id() {
        let started = ProviderEvent::Started {
            provider_session_id: "s".into(),
            model_id: "local/o/r:Q4".into(),
        };
        assert_eq!(
            session_event(started),
            ProviderEvent::Started {
                provider_session_id: "s".into(),
                model_id: "o/r:Q4".into()
            }
        );
        let other = ProviderEvent::TextDelta("x".into());
        assert_eq!(session_event(other.clone()), other);
    }
}
