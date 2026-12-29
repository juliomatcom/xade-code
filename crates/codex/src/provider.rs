//! `CodexProvider`: binary resolution, short app-server preflight (`account/read` + `model/list`
//! for every model provider the user's Codex config has), session spawn, and `thread/delete`.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex, OnceLock, RwLock, RwLockReadGuard};
use std::time::{Duration, Instant};
use xade_core::proc::LeadGroup;

use serde_json::{json, Value};
use xade_core::{
    AgentProvider, Effort, ImportedSession, ModelOption, ProviderError, ProviderId, QuotaGroup,
    SessionHandle, SpawnConfig, TokenCounting,
};

use crate::import::{parse_thread, should_import_thread};
use crate::models::{
    fallback_models, join_providers, parse_account, parse_model_providers, parse_models,
    AccountStatus, FALLBACK_MODEL_ID, OPENAI_PROVIDER,
};
use crate::process::{catalog_override, spawn_session, ModelRoute};
use crate::rpc::{self, Incoming, RpcError};
use crate::usage::parse_rate_limits;

const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(10);
/// For the other model providers' lists together, within [`PREFLIGHT_TIMEOUT`]. About a second on
/// an idle machine; on a busy one, what is late is missing from the picker until the next check.
const OTHER_PROVIDERS_TIMEOUT: Duration = Duration::from_secs(8);
const QUOTA_TIMEOUT: Duration = Duration::from_secs(10);
const IMPORT_TIMEOUT: Duration = Duration::from_secs(60);
const DELETE_TIMEOUT: Duration = Duration::from_secs(10);
const REAP_WAIT: Duration = Duration::from_secs(2);

#[derive(Default)]
struct Catalog {
    models: Vec<ModelOption>,
    default_model: Option<String>,
    /// Which of Codex's model providers serves each model; empty when they all are the default's.
    model_providers: HashMap<String, String>,
    /// Codex's own catalog, which OpenAI's models need when the config replaces it with another.
    openai_catalog: Option<PathBuf>,
    /// Display-only account label from `account/read`; never logged or persisted.
    account_label: Option<String>,
}

/// What the user's Codex config has besides the default model provider's models.
struct OtherProviders {
    default: String,
    lists: Vec<(String, Vec<ModelOption>)>,
    openai_catalog: Option<PathBuf>,
}

/// The vendor's install script, which `update_cli` reruns.
const INSTALLER: xade_core::proc::Installer = xade_core::proc::Installer {
    url: "https://chatgpt.com/codex/install.sh",
    shell: "sh",
    ps1: Some("https://chatgpt.com/codex/install.ps1"),
    env: &[("CODEX_NON_INTERACTIVE", "1")],
};

/// Where that script keeps the releases its `codex` link points into.
fn install_root() -> Option<std::path::PathBuf> {
    let codex = std::env::var_os("CODEX_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| Some(xade_core::proc::home_dir()?.join(".codex")))?;
    Some(codex.join("packages/standalone"))
}

pub struct CodexProvider {
    binary: OnceLock<PathBuf>,
    /// Finds a binary that was missing at startup; `None` for a fixed one.
    lookup: Option<fn() -> Option<PathBuf>>,
    catalog: RwLock<Catalog>,
    /// Installed CLI version from the last preflight.
    version: RwLock<Option<String>>,
    /// Set when `account/rateLimits/read` says the account is not a ChatGPT sign-in (API key):
    /// quota is not asked again until the next preflight.
    no_quota: AtomicBool,
    /// `updatedAt` of every thread already returned by `import_sessions` in this run; an
    /// unchanged thread is not read again (the manager skips not-newer sessions anyway).
    imported: Mutex<HashMap<String, i64>>,
}

impl Default for CodexProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl CodexProvider {
    /// Resolves the `codex` binary now: `$PATH`, then standard user/system install dirs.
    pub fn new() -> Self {
        Self {
            lookup: Some(resolve_binary),
            ..Self::with_optional_binary(resolve_binary())
        }
    }

    pub fn with_binary(path: PathBuf) -> Self {
        Self::with_optional_binary(Some(path))
    }

    fn with_optional_binary(binary: Option<PathBuf>) -> Self {
        Self {
            binary: binary.map(OnceLock::from).unwrap_or_default(),
            lookup: None,
            catalog: RwLock::new(Catalog::default()),
            version: RwLock::new(None),
            no_quota: AtomicBool::new(false),
            imported: Mutex::new(HashMap::new()),
        }
    }

    fn catalog(&self) -> RwLockReadGuard<'_, Catalog> {
        self.catalog.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn binary(&self) -> Option<&Path> {
        self.binary.get().map(PathBuf::as_path)
    }

    /// The binary, looked up again while it is missing, so a CLI installed after startup is
    /// found by the next preflight.
    fn find_binary(&self) -> Option<&Path> {
        if self.binary.get().is_none() {
            if let Some(found) = self.lookup.and_then(|lookup| lookup()) {
                // A concurrent preflight may have set it first; either path is good.
                let _ = self.binary.set(found);
            }
        }
        self.binary()
    }

    pub fn display_name(&self) -> &'static str {
        "Codex"
    }

    pub fn models(&self) -> Vec<ModelOption> {
        let cat = self.catalog();
        if cat.models.is_empty() {
            fallback_models()
        } else {
            cat.models.clone()
        }
    }

    pub fn default_model(&self) -> String {
        let cat = self.catalog();
        cat.default_model
            .clone()
            .or_else(|| cat.models.first().map(|m| m.id.clone()))
            .unwrap_or_else(|| FALLBACK_MODEL_ID.to_string())
    }

    pub fn effort_levels(&self) -> Vec<Effort> {
        vec![
            Effort::Low,
            Effort::Medium,
            Effort::High,
            Effort::XHigh,
            Effort::Max,
        ]
    }

    pub fn account_label(&self) -> Option<String> {
        self.catalog().account_label.clone()
    }

    pub fn cli_version(&self) -> Option<String> {
        self.version
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Runs one short `codex app-server` process: `initialize`, `initialized`, `account/read`,
    /// `model/list`, the other model providers' lists, then closes stdin.
    pub fn preflight(&self) -> Result<(), ProviderError> {
        self.no_quota.store(false, Ordering::Relaxed);
        *self.version.write().unwrap_or_else(|e| e.into_inner()) = None;
        let result = self.run_preflight();
        if result.is_err() {
            self.catalog
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .account_label = None;
        }
        result
    }

    fn run_preflight(&self) -> Result<(), ProviderError> {
        let binary = self.find_binary().ok_or(ProviderError::NotInstalled)?;
        *self.version.write().unwrap_or_else(|e| e.into_inner()) =
            xade_core::proc::cli_version(binary);
        let mut srv = ShortServer::spawn(binary, PREFLIGHT_TIMEOUT)?;
        let acct_res = srv.request("account/read", json!({}))?;
        let models_res = srv.request("model/list", json!({}))?;
        let account = acct_res.map(|acct| parse_account(&acct));
        let others = match (&account, &models_res) {
            (Ok(AccountStatus::LoggedIn(_)), Ok(_)) => other_providers(binary, &mut srv),
            _ => OtherProviders {
                default: OPENAI_PROVIDER.to_string(),
                lists: Vec::new(),
                openai_catalog: None,
            },
        };
        srv.finish();

        let label = match account.map_err(|e| ProviderError::Protocol(e.message))? {
            AccountStatus::NotLoggedIn => {
                self.catalog
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .account_label = None;
                return Err(ProviderError::NotLoggedIn);
            }
            AccountStatus::LoggedIn(label) => label,
        };
        let (models, default_model) = match models_res {
            Ok(v) => parse_models(&v),
            Err(e) => {
                tracing::debug!(error = %e.message, "codex model/list failed; using fallback");
                (Vec::new(), None)
            }
        };
        let mut lists = vec![(others.default, models)];
        lists.extend(others.lists);
        let (models, model_providers) = join_providers(lists);
        let mut cat = self.catalog.write().unwrap_or_else(|e| e.into_inner());
        cat.account_label = label;
        if !models.is_empty() {
            cat.models = models;
            cat.default_model = default_model;
            cat.model_providers = model_providers;
            cat.openai_catalog = others.openai_catalog;
        }
        Ok(())
    }

    /// Queries `account/rateLimits/read` in one short `codex app-server` process.
    /// Any error (API-key accounts returning `-32600`, timeout, not signed in) logs at `debug`
    /// and yields an empty list so API-key users never see a quota error banner.
    pub fn quota(&self) -> Result<Vec<QuotaGroup>, ProviderError> {
        let Some(binary) = self.binary() else {
            return Ok(Vec::new());
        };
        if self.no_quota.load(Ordering::Relaxed) {
            return Ok(Vec::new());
        }
        let mut srv = match ShortServer::spawn(binary, QUOTA_TIMEOUT) {
            Ok(s) => s,
            Err(e) => {
                tracing::debug!(error = %e, "codex quota spawn failed");
                return Ok(Vec::new());
            }
        };
        let res = srv.request("account/rateLimits/read", json!({}));
        srv.finish();
        match res {
            Ok(Ok(val)) => Ok(parse_rate_limits(&val)),
            Ok(Err(e)) => {
                tracing::debug!(code = e.code, error = %e.message, "codex rate limits unavailable");
                if e.message.contains("chatgpt authentication required") {
                    self.no_quota.store(true, Ordering::Relaxed);
                }
                Ok(Vec::new())
            }
            Err(e) => {
                tracing::debug!(error = %e, "codex quota request failed");
                Ok(Vec::new())
            }
        }
    }

    /// Imports past non-Xade Codex threads via `thread/list` + `thread/read` (`includeTurns: true`)
    /// in one short app-server process bounded by [`IMPORT_TIMEOUT`]. On timeout mid-import,
    /// returns the sessions already read.
    pub fn import_sessions(&self) -> Vec<ImportedSession> {
        let Some(binary) = self.binary() else {
            return Vec::new();
        };
        let mut srv = match ShortServer::spawn(binary, IMPORT_TIMEOUT) {
            Ok(s) => s,
            Err(e) => {
                tracing::debug!(error = %e, "codex import spawn failed");
                return Vec::new();
            }
        };

        let mut kept = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen_cursors = HashSet::new();
        loop {
            let mut params = json!({
                "limit": 100,
                "sourceKinds": ["cli", "vscode", "exec", "appServer"],
            });
            if let Some(c) = &cursor {
                params["cursor"] = json!(c);
            }
            match srv.request("thread/list", params) {
                Ok(Ok(val)) => {
                    if let Some(data) = val.get("data").and_then(Value::as_array) {
                        for thread in data {
                            if should_import_thread(thread) {
                                kept.push(thread.clone());
                            }
                        }
                    }
                    let next = val
                        .get("nextCursor")
                        .and_then(Value::as_str)
                        .filter(|c| !c.is_empty())
                        .map(String::from);
                    match next {
                        Some(c) if seen_cursors.insert(c.clone()) => cursor = Some(c),
                        _ => break,
                    }
                }
                Ok(Err(e)) => {
                    tracing::debug!(code = e.code, error = %e.message, "codex thread/list failed");
                    break;
                }
                Err(e) => {
                    tracing::debug!(error = %e, "codex thread/list stopped early");
                    break;
                }
            }
        }

        let mut sessions = Vec::new();
        let mut seen = self
            .imported
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for (n, summary) in kept.iter().enumerate() {
            let Some(id) = summary
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let updated = summary
                .get("updatedAt")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            if seen.get(id) == Some(&updated) {
                continue;
            }
            match srv.request("thread/read", json!({"threadId": id, "includeTurns": true})) {
                Ok(Ok(detail)) => {
                    if let Some(session) = parse_thread(summary, &detail) {
                        sessions.push(session);
                        seen.insert(id.to_string(), updated);
                    }
                }
                Ok(Err(e)) => {
                    tracing::debug!(
                        thread_id = id,
                        code = e.code,
                        error = %e.message,
                        "codex thread/read failed"
                    );
                }
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        unread = kept.len() - n,
                        "codex import stopped early; the rest is read on the next import"
                    );
                    break;
                }
            }
        }
        srv.finish();
        *self.imported.lock().unwrap_or_else(|e| e.into_inner()) = seen;
        sessions
    }

    pub fn spawn(&self, cfg: SpawnConfig) -> Result<SessionHandle, ProviderError> {
        let binary = self.binary().ok_or(ProviderError::NotInstalled)?;
        let (supported, provider, catalog) = {
            let cat = self.catalog();
            let supported = cat
                .models
                .iter()
                .find(|m| m.id == cfg.model_id)
                .map(|m| m.effort_levels.clone());
            let provider = cat.model_providers.get(&cfg.model_id).cloned();
            let openai = provider.as_deref() == Some(OPENAI_PROVIDER);
            let catalog = cat.openai_catalog.clone().filter(|_| openai);
            (supported, provider, catalog)
        };
        // The system may have cleaned the temp folder since the preflight.
        let catalog = catalog.and_then(|file| {
            if file.is_file() {
                Some(file)
            } else {
                own_catalog(binary)
            }
        });
        spawn_session(binary, cfg, supported, ModelRoute { provider, catalog })
    }

    /// Deletes a persisted Codex thread via `thread/delete`, waiting for the server response
    /// before closing stdin. Errors containing "no rollout" count as already deleted (`Ok`).
    pub fn delete_session(&self, provider_session_id: &str) -> Result<(), ProviderError> {
        let plain = !provider_session_id.is_empty()
            && provider_session_id.len() <= 128
            && provider_session_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !plain {
            return Err(ProviderError::Protocol(format!(
                "invalid thread id {provider_session_id:?}"
            )));
        }
        let binary = self.binary().ok_or(ProviderError::NotInstalled)?;
        let mut srv = ShortServer::spawn(binary, DELETE_TIMEOUT)?;
        let res = srv.request("thread/delete", json!({"threadId": provider_session_id}))?;
        srv.finish();
        match res {
            Ok(_) => Ok(()),
            Err(e) if e.message.to_lowercase().contains("no rollout") => Ok(()),
            Err(e) => Err(ProviderError::Protocol(e.message)),
        }
    }
}

/// Asks for the model providers in the user's Codex config and their models. Best effort: what
/// fails or is late is left out, never an error.
fn other_providers(binary: &Path, srv: &mut ShortServer) -> OtherProviders {
    srv.deadline = srv.deadline.min(Instant::now() + OTHER_PROVIDERS_TIMEOUT);
    // The frame can carry the user's keys: never log it.
    let config = match srv.request("config/read", json!({})) {
        Ok(Ok(config)) => config,
        Ok(Err(e)) => {
            tracing::debug!(code = e.code, "codex config/read failed");
            Value::Null
        }
        Err(e) => {
            tracing::debug!(error = %e, "codex config/read stopped early");
            Value::Null
        }
    };
    let config = parse_model_providers(&config);
    let mut lists = Vec::new();
    let mut openai_catalog = None;
    for id in &config.others {
        let list = if id == OPENAI_PROVIDER {
            if config.one_catalog {
                openai_catalog = own_catalog(binary);
                if openai_catalog.is_none() {
                    tracing::debug!("codex debug models gave no catalog; OpenAI left out");
                    continue;
                }
            }
            openai_models(binary, openai_catalog.as_deref(), srv.deadline)
        } else {
            srv.request("model/list", json!({ "modelProvider": id }))
        };
        match list {
            Ok(Ok(list)) => lists.push((id.clone(), parse_models(&list).0)),
            Ok(Err(e)) => {
                tracing::debug!(provider = %id, error = %e.message, "codex model/list failed");
            }
            Err(e) => {
                tracing::debug!(provider = %id, error = %e, "codex model/list stopped early");
            }
        }
    }
    OtherProviders {
        default: config.default,
        lists,
        openai_catalog,
    }
}

/// OpenAI's `model/list` when another model provider is the default; an error without an OpenAI
/// login. A process of its own, since `account/read` only tells about the default provider's
/// account and the catalog is fixed for a process.
fn openai_models(
    binary: &Path,
    catalog: Option<&Path>,
    deadline: Instant,
) -> Result<Result<Value, RpcError>, ProviderError> {
    let mut args = vec![
        "-c".to_string(),
        format!("model_provider={}", json!(OPENAI_PROVIDER)),
    ];
    if let Some(catalog) = catalog {
        args.extend(["-c".to_string(), catalog_override(catalog)]);
    }
    let left = deadline.saturating_duration_since(Instant::now());
    let mut srv = ShortServer::spawn_with(binary, &args, left)?;
    let list = match srv.request("account/read", json!({}))? {
        Ok(account) if parse_account(&account) == AccountStatus::NotLoggedIn => {
            Err(ProviderError::NotLoggedIn)
        }
        Ok(_) => srv.request("model/list", json!({})),
        Err(e) => Ok(Err(e)),
    };
    srv.finish();
    list
}

/// A file with the catalog the `codex` binary ships, named after its content so that a session
/// never sees it change.
fn own_catalog(binary: &Path) -> Option<PathBuf> {
    const MAX: u64 = 32 << 20;
    let mut command = Command::new(binary);
    command.args(["debug", "models", "--bundled"]);
    let text = xade_core::proc::output_up_to(command, MAX, Duration::from_secs(5))?;
    let mut hash = DefaultHasher::new();
    text.hash(&mut hash);
    let dir = xade_core::proc::private_temp_dir("xade-codex")?;
    let path = dir.join(format!("models-{:016x}.json", hash.finish()));
    if !path.is_file() {
        if let Err(e) = xade_core::proc::write_private_file_atomic(&path, &text) {
            tracing::warn!(error = %e, "could not write codex's own model catalog");
            return None;
        }
    }
    Some(path)
}

/// The oldest release (`major.minor`) Computer Use was verified with. Pre-releases of it count:
/// the build verified was one.
const COMPUTER_USE_SINCE: (u64, u64) = (0, 171);

fn has_computer_use(version: &str) -> bool {
    let mut parts = version.split(['.', '-']).map(str::parse::<u64>);
    match (parts.next(), parts.next()) {
        (Some(Ok(major)), Some(Ok(minor))) => (major, minor) >= COMPUTER_USE_SINCE,
        _ => false,
    }
}

impl AgentProvider for CodexProvider {
    fn id(&self) -> ProviderId {
        ProviderId::Codex
    }

    fn display_name(&self) -> &'static str {
        CodexProvider::display_name(self)
    }

    fn token_counting(&self, _model_id: &str) -> Option<TokenCounting> {
        Some(TokenCounting::per_piece())
    }

    fn models(&self) -> Vec<ModelOption> {
        CodexProvider::models(self)
    }

    fn default_model(&self) -> String {
        CodexProvider::default_model(self)
    }

    fn effort_levels(&self) -> Vec<Effort> {
        CodexProvider::effort_levels(self)
    }

    fn preflight(&self) -> Result<(), ProviderError> {
        CodexProvider::preflight(self)
    }

    fn account_label(&self) -> Option<String> {
        CodexProvider::account_label(self)
    }

    fn supports_cli_update(&self) -> bool {
        true
    }

    fn update_cli(&self) -> Result<(), ProviderError> {
        let binary = self.find_binary().ok_or(ProviderError::NotInstalled)?;
        xade_core::proc::update_cli(binary, &["update"], &INSTALLER, install_root())
            .map_err(ProviderError::Spawn)
    }

    fn cli_version(&self) -> Option<String> {
        CodexProvider::cli_version(self)
    }

    fn supports_instructions(&self) -> bool {
        true
    }

    fn supports_computer_use(&self) -> bool {
        // An older CLI may reject the server's settings, which would fail the whole session.
        CodexProvider::cli_version(self).is_some_and(|v| has_computer_use(&v))
    }

    fn supports_tools(&self) -> bool {
        // The read-only `xade_tools` server needs the same verified CLI release.
        CodexProvider::cli_version(self).is_some_and(|v| has_computer_use(&v))
    }

    fn computer_use_follows_auto(&self) -> bool {
        true
    }

    fn spawn(&self, cfg: SpawnConfig) -> Result<SessionHandle, ProviderError> {
        CodexProvider::spawn(self, cfg)
    }

    fn quota(&self) -> Result<Vec<QuotaGroup>, ProviderError> {
        CodexProvider::quota(self)
    }

    fn import_sessions(&self) -> Vec<ImportedSession> {
        CodexProvider::import_sessions(self)
    }

    fn delete_session(&self, provider_session_id: &str) -> Result<(), ProviderError> {
        CodexProvider::delete_session(self, provider_session_id)
    }
}

/// Short-lived synchronous `codex app-server` client used by `preflight` and `delete_session`.
/// Enforces a hard wall-clock deadline and always reaps the child's process group.
struct ShortServer {
    child: Child,
    stdin: Option<std::process::ChildStdin>,
    lines: mpsc::Receiver<String>,
    stderr: Option<std::thread::JoinHandle<String>>,
    next_id: u64,
    deadline: Instant,
}

impl ShortServer {
    fn spawn(binary: &Path, timeout: Duration) -> Result<Self, ProviderError> {
        Self::spawn_with::<&str>(binary, &[], timeout)
    }

    /// `args` go after `app-server`.
    fn spawn_with<S: AsRef<OsStr>>(
        binary: &Path,
        args: &[S],
        timeout: Duration,
    ) -> Result<Self, ProviderError> {
        let mut child = Command::new(binary)
            .arg("app-server")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .lead_group()
            .spawn()
            .map_err(|e| ProviderError::Spawn(e.to_string()))?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            kill_and_reap(&mut child);
            return Err(ProviderError::Spawn("child stdio unavailable".into()));
        };
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if let Ok(line) = std::str::from_utf8(&buf) {
                            if !line.trim().is_empty() && tx.send(line.to_string()).is_err() {
                                break;
                            }
                        }
                    }
                }
            }
        });
        let err_handle = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut r = stderr;
            let _ = r.read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).into_owned()
        });
        let mut srv = Self {
            child,
            stdin: Some(stdin),
            lines: rx,
            stderr: Some(err_handle),
            next_id: 1,
            deadline: Instant::now() + timeout,
        };
        let init_params = json!({
            "clientInfo": {
                "name": "xade",
                "title": "Xade",
                "version": env!("CARGO_PKG_VERSION"),
            }
        });
        match srv.request("initialize", init_params)? {
            Ok(_) => {
                srv.write(&rpc::notification("initialized", None))?;
                Ok(srv)
            }
            Err(e) => Err(ProviderError::Protocol(format!(
                "codex initialize failed: {}",
                e.message
            ))),
        }
    }

    fn write(&mut self, line: &str) -> Result<(), ProviderError> {
        let Some(w) = self.stdin.as_mut() else {
            return Err(ProviderError::Protocol("codex stdin closed".into()));
        };
        w.write_all(line.as_bytes())
            .and_then(|()| w.flush())
            .map_err(|e| ProviderError::Protocol(format!("write to codex failed: {e}")))
    }

    fn request(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<Result<Value, RpcError>, ProviderError> {
        let id = self.next_id;
        self.next_id += 1;
        self.write(&rpc::request(id, method, params))?;
        loop {
            let Some(rem) = self.deadline.checked_duration_since(Instant::now()) else {
                return Err(ProviderError::Protocol(format!("codex {method} timed out")));
            };
            let line = match self.lines.recv_timeout(rem) {
                Ok(l) => l,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    return Err(ProviderError::Protocol(format!("codex {method} timed out")));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let tail = self.take_stderr_snippet();
                    let msg = if tail.is_empty() {
                        format!("codex exited before answering {method}")
                    } else {
                        format!("codex {method} failed: {tail}")
                    };
                    return Err(ProviderError::Protocol(msg));
                }
            };
            match rpc::parse_line(&line) {
                Some(Incoming::Response { id: rid, result }) if rid.as_u64() == Some(id) => {
                    return Ok(result);
                }
                Some(Incoming::Request { id: rid, .. }) => {
                    let _ = self.write(&rpc::method_not_found(&rid));
                }
                _ => {}
            }
        }
    }

    fn take_stderr_snippet(&mut self) -> String {
        self.stdin.take();
        kill_and_reap(&mut self.child);
        let text = self
            .stderr
            .take()
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        let line = text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("");
        line.chars().take(120).collect()
    }

    fn finish(mut self) {
        self.stdin.take();
        let limit = Instant::now() + REAP_WAIT;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < limit => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Ok(None) | Err(_) => {
                    kill_and_reap(&mut self.child);
                    break;
                }
            }
        }
        // Always ensure nothing in the child's process group survives.
        xade_core::proc::kill_group(self.child.id(), true);
        if let Some(h) = self.stderr.take() {
            let _ = h.join();
        }
    }
}

impl Drop for ShortServer {
    fn drop(&mut self) {
        self.stdin.take();
        kill_and_reap(&mut self.child);
    }
}

fn kill_and_reap(child: &mut Child) {
    xade_core::proc::kill_group(child.id(), true);
    let _ = child.kill();
    let _ = child.wait();
}

fn resolve_binary() -> Option<PathBuf> {
    first_binary(&candidate_dirs(
        std::env::var_os("PATH"),
        xade_core::proc::home_dir(),
    ))
}

/// Where `codex` may live, in lookup order: `$PATH`, `~/.local/bin`, `/opt/homebrew/bin`,
/// `/usr/local/bin` (GUI apps on macOS lack the shell `$PATH`).
fn candidate_dirs(path_var: Option<OsString>, home: Option<PathBuf>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = path_var
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if let Some(home) = &home {
        dirs.push(home.join(".local/bin"));
    }
    dirs.push(PathBuf::from("/opt/homebrew/bin"));
    dirs.push(PathBuf::from("/usr/local/bin"));
    dirs
}

fn first_binary(dirs: &[PathBuf]) -> Option<PathBuf> {
    xade_core::proc::find_program(dirs, "codex")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn binary_lookup_order_is_path_then_install_dirs() {
        let dirs = candidate_dirs(
            Some(OsString::from("/a:/b")),
            Some(PathBuf::from("/home/u")),
        );
        let want: Vec<PathBuf> = [
            "/a",
            "/b",
            "/home/u/.local/bin",
            "/opt/homebrew/bin",
            "/usr/local/bin",
        ]
        .map(PathBuf::from)
        .to_vec();
        assert_eq!(dirs, want);
        assert_eq!(
            candidate_dirs(None, None),
            [
                PathBuf::from("/opt/homebrew/bin"),
                PathBuf::from("/usr/local/bin"),
            ]
        );
    }

    #[test]
    fn first_dir_holding_codex_file_wins() {
        let root = tempfile::tempdir().unwrap();
        let (a, b, c) = (
            root.path().join("a"),
            root.path().join("b"),
            root.path().join("c"),
        );
        for d in [&a, &b, &c] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::create_dir_all(a.join("codex")).unwrap();
        std::fs::write(b.join("codex"), "").unwrap();
        std::fs::write(c.join("codex"), "").unwrap();
        assert_eq!(
            first_binary(&[a.clone(), b.clone(), c]),
            Some(b.join("codex"))
        );
        assert_eq!(first_binary(&[a, root.path().join("missing")]), None);
    }

    #[test]
    fn missing_binary_is_not_installed_with_static_fallback_model() {
        let p = CodexProvider::with_optional_binary(None);
        assert_eq!(p.id(), ProviderId::Codex);
        assert_eq!(p.preflight(), Err(ProviderError::NotInstalled));
        assert_eq!(p.default_model(), FALLBACK_MODEL_ID);
        assert_eq!(p.models().len(), 1);
        assert_eq!(p.models()[0].id, FALLBACK_MODEL_ID);
        assert_eq!(p.account_label(), None);
        assert!(matches!(
            p.spawn(SpawnConfig {
                cwd: ".".into(),
                model_id: String::new(),
                effort: Effort::Default,
                auto_mode: false,
                resume: None,
                computer_use: None,
                tools: None,
                instructions: None,
            }),
            Err(ProviderError::NotInstalled)
        ));
    }

    #[test]
    fn a_binary_installed_after_startup_is_found_by_the_next_lookup() {
        static INSTALLED: AtomicBool = AtomicBool::new(false);
        fn lookup() -> Option<PathBuf> {
            INSTALLED
                .load(Ordering::Relaxed)
                .then(|| PathBuf::from("/opt/codex"))
        }
        let p = CodexProvider {
            lookup: Some(lookup),
            ..CodexProvider::with_optional_binary(None)
        };
        assert_eq!(p.find_binary(), None);
        INSTALLED.store(true, Ordering::Relaxed);
        assert_eq!(p.binary(), None, "only a lookup finds it");
        assert_eq!(p.find_binary(), Some(Path::new("/opt/codex")));
        assert_eq!(p.binary(), Some(Path::new("/opt/codex")));
    }

    #[test]
    fn delete_rejects_invalid_thread_ids() {
        let p = CodexProvider::with_optional_binary(None);
        for bad in ["", "../x", "a/b", "x y", &"a".repeat(129)] {
            assert!(
                matches!(p.delete_session(bad), Err(ProviderError::Protocol(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn computer_use_needs_the_verified_codex_release_or_newer() {
        for ok in ["0.171.0-alpha.13.2", "0.171.0", "0.172.3", "1.0.0"] {
            assert!(has_computer_use(ok), "{ok}");
        }
        for old in ["0.170.9", "0.9.0", "", "nightly"] {
            assert!(!has_computer_use(old), "{old}");
        }
        // Unknown until a preflight read it.
        assert!(!CodexProvider::with_binary("codex".into()).supports_computer_use());
        assert!(!CodexProvider::with_binary("codex".into()).supports_tools());
    }
}
