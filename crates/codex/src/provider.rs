//! `CodexProvider`: binary resolution, short app-server preflight (`account/read` + `model/list`),
//! the lists of the other model providers in the user's Codex config, session spawn, and
//! `thread/delete`.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};
use xade_core::proc::LeadGroup;

use serde_json::{json, Value};
use tokio::sync::watch;
use xade_core::{
    AgentProvider, Effort, ImportedSession, ModelOption, ProviderError, ProviderId, QuotaGroup,
    SessionHandle, SpawnConfig, TokenCounting,
};

use crate::catalog::Catalog;
use crate::import::{parse_thread, should_import_thread};
use crate::models::{
    parse_account, parse_model_providers, parse_models, AccountStatus, ModelProviders,
    OPENAI_PROVIDER,
};
use crate::process::{catalog_override, spawn_session, spawn_when_listed};
use crate::rpc::{self, Incoming, RpcError};
use crate::usage::parse_rate_limits;

const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(10);
/// For the lists a preflight leaves for later. They are asked for at the same time, and Codex gives
/// up on a gateway that does not answer after 5 s.
const LISTS_TIMEOUT: Duration = Duration::from_secs(8);
/// For Codex to print its own catalog, which takes no network.
const OWN_CATALOG_TIMEOUT: Duration = Duration::from_secs(5);
const QUOTA_TIMEOUT: Duration = Duration::from_secs(10);
const IMPORT_TIMEOUT: Duration = Duration::from_secs(60);
const DELETE_TIMEOUT: Duration = Duration::from_secs(10);
const REAP_WAIT: Duration = Duration::from_secs(2);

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
    /// Sessions waiting for their model's list watch it.
    catalog: watch::Sender<Catalog>,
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
            catalog: watch::Sender::new(Catalog::default()),
            version: RwLock::new(None),
            no_quota: AtomicBool::new(false),
            imported: Mutex::new(HashMap::new()),
        }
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
        self.catalog.borrow().models()
    }

    pub fn default_model(&self) -> String {
        self.catalog.borrow().default_model()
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
        self.catalog.borrow().account_label.clone()
    }

    pub fn cli_version(&self) -> Option<String> {
        self.version
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Runs one short `codex app-server` process: `initialize`, `initialized`, `account/read`,
    /// `model/list`, `config/read`, then closes stdin. The lists of the other model providers in
    /// the config are left to `load_missing_models`.
    pub fn preflight(&self) -> Result<(), ProviderError> {
        self.no_quota.store(false, Ordering::Relaxed);
        *self.version.write().unwrap_or_else(|e| e.into_inner()) = None;
        let result = self.run_preflight();
        if result.is_err() {
            self.catalog.send_modify(|cat| cat.account_label = None);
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
        let config = match &account {
            Ok(AccountStatus::LoggedIn(_)) => read_config(&mut srv),
            _ => None,
        };
        srv.finish();

        let label = match account.map_err(|e| ProviderError::Protocol(e.message))? {
            AccountStatus::NotLoggedIn => return Err(ProviderError::NotLoggedIn),
            AccountStatus::LoggedIn(label) => label,
        };
        let (models, default_model) = match models_res {
            Ok(v) => parse_models(&v),
            Err(e) => {
                tracing::debug!(error = %e.message, "codex model/list failed; using fallback");
                (Vec::new(), None)
            }
        };
        self.catalog.send_modify(|cat| {
            cat.account_label = label;
            cat.checked(config, models, default_model);
        });
        Ok(())
    }

    pub fn models_missing(&self) -> bool {
        self.catalog.borrow().is_missing_lists()
    }

    /// Asks for the lists still to come, all at the same time and each taken as soon as it is
    /// here, so that a gateway that does not answer delays no other's.
    pub fn load_missing_models(&self) {
        let Some(binary) = self.binary() else {
            return;
        };
        let (mut others, one_catalog, openai_is_default) = {
            let cat = self.catalog.borrow();
            let openai_is_default = cat.is_default(OPENAI_PROVIDER);
            (cat.missing(), cat.one_catalog(), openai_is_default)
        };
        let deadline = Instant::now() + LISTS_TIMEOUT;
        let asked = others.len();
        if !openai_is_default {
            others.retain(|id| id != OPENAI_PROVIDER);
        }
        std::thread::scope(|scope| {
            if others.len() < asked {
                scope.spawn(|| self.load_openai(binary, one_catalog, deadline));
            }
            if !others.is_empty() {
                self.load_lists(binary, others, deadline);
            }
        });
    }

    /// Asks one process for the lists of `providers`.
    fn load_lists(&self, binary: &Path, providers: Vec<String>, deadline: Instant) {
        let mut asked = HashMap::new();
        let result = ShortServer::spawn_until(binary, &[], deadline).and_then(|mut srv| {
            for id in &providers {
                let request = srv.send("model/list", json!({ "modelProvider": id }))?;
                asked.insert(request, id.clone());
            }
            while !asked.is_empty() {
                let (request, list) = srv.next_response("model/list")?;
                if let Some(id) = asked.remove(&request) {
                    self.take_list(&id, Ok(list), deadline);
                }
            }
            srv.finish();
            Ok(())
        });
        if let Err(e) = result {
            // One that was answered is not news.
            for id in &providers {
                self.take_list(id, Err(e.clone()), deadline);
            }
        }
    }

    /// OpenAI's models when another model provider is the default, if the user is signed in.
    fn load_openai(&self, binary: &Path, one_catalog: bool, deadline: Instant) {
        let left = deadline.saturating_duration_since(Instant::now());
        let catalog = match one_catalog {
            true => match OwnCatalog::read(binary, left.min(OWN_CATALOG_TIMEOUT)) {
                Some(catalog) => Some(Arc::new(catalog)),
                None => {
                    return self.no_list(OPENAI_PROVIDER, "`codex debug models` gave no catalog")
                }
            },
            false => None,
        };
        match openai_models(binary, catalog.as_deref(), deadline) {
            Err(ProviderError::NotLoggedIn) => {
                self.catalog
                    .send_modify(|cat| cat.leave_out(OPENAI_PROVIDER));
            }
            list => {
                self.catalog
                    .send_modify(|cat| cat.set_openai_catalog(catalog));
                self.take_list(OPENAI_PROVIDER, list, deadline);
            }
        }
    }

    /// Takes the answer to a `model/list` for `provider`.
    fn take_list(
        &self,
        provider: &str,
        answer: Result<Result<Value, RpcError>, ProviderError>,
        deadline: Instant,
    ) {
        match answer {
            Ok(Ok(list)) => {
                let (models, default_model) = parse_models(&list);
                let mut taken = false;
                self.catalog
                    .send_modify(|cat| taken = cat.arrived(provider, models, default_model));
                if !taken {
                    self.no_list(provider, "it listed none, as when it cannot be reached");
                }
            }
            // The error texts may quote the config.
            Ok(Err(e)) => self.no_list(provider, &format!("error {}", e.code)),
            Err(ProviderError::Spawn(e)) => self.no_list(provider, &e),
            Err(_) if Instant::now() >= deadline => self.no_list(provider, "timed out"),
            Err(_) => self.no_list(provider, "codex stopped before answering"),
        }
    }

    fn no_list(&self, provider: &str, reason: &str) {
        let mut news = false;
        self.catalog.send_modify(|cat| news = cat.failed(provider));
        if news {
            tracing::warn!(
                provider,
                reason,
                "no models from a Codex model provider; asking again in the background"
            );
        }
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
        let lists = self.catalog.subscribe();
        let route = {
            let cat = lists.borrow();
            cat.is_settled(&cfg.model_id, false)
                .then(|| cat.route(&cfg.model_id, cfg.resume.is_some()))
        };
        match route {
            Some(route) => spawn_session(binary, cfg, route, lists),
            None => Ok(spawn_when_listed(binary, cfg, lists)),
        }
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

/// The model providers in the user's Codex config, `None` when it cannot be read. It can carry the
/// user's keys: never log it.
fn read_config(srv: &mut ShortServer) -> Option<ModelProviders> {
    match srv.request("config/read", json!({})) {
        Ok(Ok(config)) => Some(parse_model_providers(&config)),
        Ok(Err(e)) => {
            tracing::debug!(code = e.code, "codex config/read failed");
            None
        }
        Err(e) => {
            tracing::debug!(error = %e, "codex config/read stopped early");
            None
        }
    }
}

/// OpenAI's `model/list` when another model provider is the default; an error without an OpenAI
/// login. A process of its own, since `account/read` only tells about the default provider's
/// account and the catalog is fixed for a process.
fn openai_models(
    binary: &Path,
    catalog: Option<&OwnCatalog>,
    deadline: Instant,
) -> Result<Result<Value, RpcError>, ProviderError> {
    let mut args = vec![
        "-c".to_string(),
        format!("model_provider={}", json!(OPENAI_PROVIDER)),
    ];
    if let Some(catalog) = catalog {
        args.extend(["-c".to_string(), catalog_override(&catalog.file()?)]);
    }
    let mut srv = ShortServer::spawn_until(binary, &args, deadline)?;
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

/// The model catalog the `codex` binary ships, which its processes take as a file.
#[derive(Debug, PartialEq)]
pub struct OwnCatalog {
    /// After the content, so that a session never sees its file change.
    file_name: String,
    text: String,
}

impl OwnCatalog {
    pub(crate) fn new(text: String) -> Self {
        let mut hash = DefaultHasher::new();
        text.hash(&mut hash);
        Self {
            file_name: format!("models-{:016x}.json", hash.finish()),
            text,
        }
    }

    fn read(binary: &Path, limit: Duration) -> Option<Self> {
        const MAX: u64 = 32 << 20;
        let mut command = Command::new(binary);
        command.args(["debug", "models", "--bundled"]);
        xade_core::proc::output_up_to(command, MAX, limit).map(Self::new)
    }

    /// Its file, written again when the system has cleaned the temp folder.
    pub(crate) fn file(&self) -> Result<PathBuf, ProviderError> {
        let failed = |why: String| {
            ProviderError::Spawn(format!("could not write Codex's own model catalog: {why}"))
        };
        let dir = xade_core::proc::private_temp_dir("xade-codex")
            .ok_or_else(|| failed("no private temp folder".into()))?;
        let path = dir.join(&self.file_name);
        if !path.is_file() {
            xade_core::proc::write_private_file_atomic(&path, &self.text)
                .map_err(|e| failed(e.to_string()))?;
        }
        Ok(path)
    }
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

    fn models_missing(&self) -> bool {
        CodexProvider::models_missing(self)
    }

    fn load_missing_models(&self) {
        CodexProvider::load_missing_models(self);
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

/// Short-lived synchronous `codex app-server` client, for everything but the sessions.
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
        Self::spawn_until(binary, &[], Instant::now() + timeout)
    }

    /// `args` go after `app-server`.
    fn spawn_until(
        binary: &Path,
        args: &[String],
        deadline: Instant,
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
            deadline,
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
        let id = self.send(method, params)?;
        loop {
            let (answered, result) = self.next_response(method)?;
            if answered == id {
                return Ok(result);
            }
        }
    }

    /// Sends a request and returns its id, for `next_response`.
    fn send(&mut self, method: &str, params: Value) -> Result<u64, ProviderError> {
        let id = self.next_id;
        self.next_id += 1;
        self.write(&rpc::request(id, method, params))?;
        Ok(id)
    }

    /// Waits for an answer to any request; `method` names what is waited for in the errors.
    fn next_response(
        &mut self,
        method: &str,
    ) -> Result<(u64, Result<Value, RpcError>), ProviderError> {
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
                Some(Incoming::Response { id, result }) => {
                    if let Some(id) = id.as_u64() {
                        return Ok((id, result));
                    }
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
    use crate::models::FALLBACK_MODEL_ID;

    #[test]
    fn codexs_own_catalog_is_written_again_when_its_file_is_gone() {
        let own = OwnCatalog::new(format!("{{\"test\":{}}}", std::process::id()));
        let file = own.file().unwrap();
        std::fs::remove_file(&file).unwrap();
        assert_eq!(own.file(), Ok(file.clone()));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), own.text);
        std::fs::remove_file(&file).unwrap();
        // Something else in its place: no process may start without it.
        std::fs::create_dir(&file).unwrap();
        let error = own.file().unwrap_err().to_string();
        std::fs::remove_dir(&file).unwrap();
        assert!(error.contains("own model catalog"), "{error}");
    }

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
