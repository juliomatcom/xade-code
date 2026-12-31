//! One throwaway provider turn (no actor, no stored rows): how a fork gets its snapshot and a
//! diff review gets its answer. The conversation it creates is tracked while it exists and deleted
//! at the end, whatever the outcome.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;
use tokio::time::timeout;
use xade_core::{
    AgentProvider, Effort, ProviderEvent, ProviderId, SessionCommand, SessionHandle, SessionId,
    SpawnConfig, UsageTotals,
};

use crate::handoff::{remove_marker, write_marker};
use crate::{AppEvent, AppEventKind};

/// The whole turn, start to finish.
pub(crate) const EXTRACT_TIMEOUT: Duration = Duration::from_secs(300);

/// Provider session ids of throwaway turns that may still exist: an import must not take them.
pub(crate) type Throwaways = Arc<Mutex<HashSet<String>>>;

/// What a throwaway turn gave: the assistant's text and what the turn spent (all zero when the
/// provider reports no usage).
#[derive(Debug, Clone)]
pub struct ExtractOutput {
    pub text: String,
    pub usage: UsageTotals,
}

/// Why a throwaway turn gave no answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ExtractError {
    #[error("the provider could not be started: {0}")]
    Start(String),
    #[error("it was cancelled")]
    Cancelled,
    /// A permission request was denied: the answer would not be from the prompt alone.
    #[error("the provider asked for a permission, which is not allowed here")]
    Denied,
    #[error("it took too long")]
    TimedOut,
    /// The turn errored, was interrupted, or the provider exited or stopped answering.
    #[error("the provider stopped before answering")]
    Stopped,
    #[error("the provider answered nothing")]
    Empty,
}

/// The throwaway turn's conversation: tracked from `Started` until the provider deleted it.
pub(crate) struct Throwaway {
    pub provider: ProviderId,
    /// What the turn serves (a fork's new session, or a review's own id): names its marker file.
    pub owner: SessionId,
    /// Where the marker file goes; `None` leaves no marker, so a crash can leave the chat behind.
    pub dir: Option<PathBuf>,
    pub throwaways: Throwaways,
    pub events: UnboundedSender<AppEvent>,
}

impl Throwaway {
    fn set(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.throwaways
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn notify(&self, psid: &str, active: bool) {
        let _ = self.events.send(AppEvent {
            session_id: None,
            kind: AppEventKind::Throwaway {
                provider_session_id: psid.to_string(),
                active,
            },
        });
    }

    /// Hides the conversation from imports and leaves a marker for a later start to clean up.
    async fn started(&self, psid: &str) {
        self.set().insert(psid.to_string());
        if let Some(dir) = self.dir.clone() {
            let (id, provider, owned) = (self.owner, self.provider, psid.to_string());
            match tokio::task::spawn_blocking(move || write_marker(&dir, id, provider, &owned))
                .await
            {
                Ok(Ok(())) => {}
                Ok(Err(e)) => tracing::warn!(error = %e, "could not write the throwaway marker"),
                Err(e) => tracing::warn!(error = %e, "throwaway marker task failed"),
            }
        }
        self.notify(psid, true);
    }

    /// The provider deleted the conversation.
    async fn deleted(&self, psid: &str) {
        if let Some(dir) = self.dir.clone() {
            let id = self.owner;
            if let Err(e) = tokio::task::spawn_blocking(move || remove_marker(&dir, id)).await {
                tracing::warn!(error = %e, "throwaway marker task failed");
            }
        }
        self.set().remove(psid);
        self.notify(psid, false);
    }
}

/// Which permission requests a throwaway turn may auto-approve.
#[derive(Debug, Clone)]
pub(crate) enum PermissionPolicy {
    /// Deny every permission request and fail the turn (used by fork snapshots).
    DenyAll,
    /// Allow only read-only file-inspection tools targeting paths inside this folder (used by diff
    /// reviews); deny writes, commands, secrets and anything outside the folder. A denial is only
    /// answered: the reviewer may carry on, and the turn fails only if it ends with no answer.
    ReadOnlyIn(PathBuf),
}

/// Runs one throwaway turn on `provider`: asks `prompt`, handles permission requests according to
/// `policy` (`DenyAll` fails the turn on any request) and returns the assistant's text and usage. The
/// conversation it created is deleted at the end, whatever the outcome.
pub(crate) async fn extract(
    provider: Arc<dyn AgentProvider>,
    cfg: SpawnConfig,
    prompt: String,
    policy: PermissionPolicy,
    cancel: watch::Receiver<bool>,
    throwaway: Throwaway,
) -> Result<ExtractOutput, ExtractError> {
    extract_capped(
        provider,
        cfg,
        prompt,
        policy,
        cancel,
        throwaway,
        EXTRACT_TIMEOUT,
    )
    .await
}

/// Like [`extract`], with a custom whole-turn timeout.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn extract_capped(
    provider: Arc<dyn AgentProvider>,
    cfg: SpawnConfig,
    prompt: String,
    policy: PermissionPolicy,
    mut cancel: watch::Receiver<bool>,
    throwaway: Throwaway,
    limit: Duration,
) -> Result<ExtractOutput, ExtractError> {
    let mut handle = match provider.spawn(cfg) {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!(error = %e, "throwaway turn: could not start the provider");
            return Err(ExtractError::Start(e.to_string()));
        }
    };
    let (mut psid, mut exited) = (None, false);
    let answer = if handle
        .commands
        .send(SessionCommand::SendPrompt(prompt))
        .is_ok()
    {
        let run = collect(
            &mut handle,
            &policy,
            &mut psid,
            &mut exited,
            &mut cancel,
            &throwaway,
        );
        match timeout(limit, run).await {
            Ok(a) => a,
            Err(_) => {
                tracing::warn!("throwaway turn: timed out");
                Err(ExtractError::TimedOut)
            }
        }
    } else {
        Err(ExtractError::Stopped)
    };
    let _ = handle.commands.send(SessionCommand::Shutdown);
    if !exited {
        let events = &mut handle.events;
        let _ = timeout(Duration::from_secs(8), async {
            while let Some(ev) = events.recv().await {
                if matches!(ev, ProviderEvent::Exited { .. }) {
                    break;
                }
            }
        })
        .await;
    }
    if let Some(psid) = psid {
        let id = psid.clone();
        match tokio::task::spawn_blocking(move || provider.delete_session(&id)).await {
            Ok(Ok(())) => throwaway.deleted(&psid).await,
            // The marker stays: the next start retries.
            Ok(Err(e)) => tracing::warn!(error = %e, "throwaway turn: could not delete its chat"),
            Err(e) => tracing::warn!(error = %e, "throwaway turn: delete task failed"),
        }
    }
    answer
}

/// The assistant text and usage of the turn, or why there is none.
async fn collect(
    handle: &mut SessionHandle,
    policy: &PermissionPolicy,
    psid: &mut Option<String>,
    exited: &mut bool,
    cancel: &mut watch::Receiver<bool>,
    throwaway: &Throwaway,
) -> Result<ExtractOutput, ExtractError> {
    let mut blocks: Vec<String> = Vec::new();
    let mut denied = false;
    loop {
        if *cancel.borrow() {
            return Err(ExtractError::Cancelled);
        }
        let ev = tokio::select! {
            ev = handle.events.recv() => ev,
            _ = cancel.changed() => return Err(ExtractError::Cancelled),
        };
        match ev.ok_or(ExtractError::Stopped)? {
            ProviderEvent::Started {
                provider_session_id,
                ..
            } => {
                *psid = Some(provider_session_id.clone());
                throwaway.started(&provider_session_id).await;
            }
            ProviderEvent::PermissionRequest {
                request_id,
                tool_name,
                input_json,
                ..
            } => {
                let allow = match policy {
                    PermissionPolicy::DenyAll => {
                        denied = true;
                        false
                    }
                    PermissionPolicy::ReadOnlyIn(cwd) => {
                        let allow = is_allowed_read_only(cwd, &tool_name, &input_json);
                        if !allow {
                            tracing::warn!(tool = %tool_name, "throwaway turn: denied a tool request");
                        }
                        allow
                    }
                };
                let _ = handle.commands.send(SessionCommand::RespondPermission {
                    request_id,
                    allow,
                    updated_input: None,
                });
            }
            ProviderEvent::AssistantText { text } => blocks.push(text),
            ProviderEvent::TurnComplete {
                usage,
                is_error,
                interrupted,
            } => {
                if denied {
                    return Err(ExtractError::Denied);
                }
                if is_error || interrupted {
                    return Err(ExtractError::Stopped);
                }
                let text = blocks.join("\n\n");
                return if text.trim().is_empty() {
                    Err(ExtractError::Empty)
                } else {
                    Ok(ExtractOutput { text, usage })
                };
            }
            ProviderEvent::Exited { .. } => {
                *exited = true;
                return Err(ExtractError::Stopped);
            }
            _ => {}
        }
    }
}

/// Tools that only read or list files (names as the providers report them, lowercased).
const READ_ONLY_TOOLS: &[&str] = &[
    "read",
    "read_file",
    "read_text_file",
    "read_many_files",
    "view",
    "view_file",
    "glob",
    "glob_file_search",
    "grep",
    "grep_search",
    "search_file_content",
    "file_search",
    "codebase_search",
    "ls",
    "list_dir",
    "list_directory",
    "list_files",
    "find_by_name",
    "find_files",
    "search_files",
];

/// Returns true only for known read-only file-inspection tools whose every string argument
/// stays inside `cwd` and names no secret. Any write, shell, unknown tool, malformed JSON,
/// out-of-workspace path or secret is denied.
fn is_allowed_read_only(cwd: &Path, tool_name: &str, input_json: &str) -> bool {
    let name = tool_name.trim().to_ascii_lowercase();
    if !READ_ONLY_TOOLS.contains(&name.as_str()) {
        return false;
    }
    let trimmed = input_json.trim();
    if trimmed.is_empty() {
        return true;
    }
    let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
        return false;
    };
    if !val.is_object() {
        return false;
    }
    let Ok(root) = std::fs::canonicalize(cwd) else {
        return false;
    };
    strings_stay_inside(&root, &val)
}

/// Every string in `val`, at any depth and under any key, may be a path: each must stay inside
/// `root` and name no secret.
fn strings_stay_inside(root: &Path, val: &serde_json::Value) -> bool {
    match val {
        serde_json::Value::String(s) => s.is_empty() || path_inside(root, s),
        serde_json::Value::Array(items) => items.iter().all(|v| strings_stay_inside(root, v)),
        serde_json::Value::Object(map) => map.values().all(|v| strings_stay_inside(root, v)),
        _ => true,
    }
}

/// True for the files and folders a review must never read: environment files, keys, git
/// internals and ssh state. Matches any component, so globs (`**/*.pem`) are caught too.
fn is_secret_path(path: &Path) -> bool {
    path.components().any(|c| {
        let Component::Normal(name) = c else {
            return false;
        };
        let name = name.to_string_lossy().to_ascii_lowercase();
        name.starts_with(".env")
            || name == ".git"
            || name == ".ssh"
            || name.ends_with(".pem")
            || name.ends_with(".key")
            || name.starts_with("id_rsa")
            || name.starts_with("id_ed25519")
    })
}

/// True when `raw` (relative to `root` or absolute) resolves inside `root` without escaping via
/// `..`, `~` or symlinks, and neither it nor what it resolves to is a secret.
fn path_inside(root: &Path, raw: &str) -> bool {
    if raw.contains('\0') || raw.starts_with('~') {
        return false;
    }
    let candidate = Path::new(raw);
    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return false;
    }
    let full = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    };
    // What the text names, relative to the folder, and where it really leads.
    let named = full.strip_prefix(root).unwrap_or(&full);
    if is_secret_path(named) {
        return false;
    }
    let mut probe = full.as_path();
    loop {
        if let Ok(canon) = std::fs::canonicalize(probe) {
            return match canon.strip_prefix(root) {
                Ok(inside) => !is_secret_path(inside),
                Err(_) => false,
            };
        }
        let Some(parent) = probe.parent() else {
            return false;
        };
        if parent == probe {
            return false;
        }
        probe = parent;
    }
}

/// `effort` when the model lists it (or the provider does, for an unknown model), else `Default`.
pub(crate) fn supported_effort(
    provider: &dyn AgentProvider,
    model_id: &str,
    effort: Effort,
) -> Effort {
    let levels = match provider.models().into_iter().find(|m| m.id == model_id) {
        Some(m) => m.effort_levels,
        None => provider.effort_levels(),
    };
    if effort == Effort::Default || levels.contains(&effort) {
        effort
    } else {
        Effort::Default
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn read_only_policy_allows_in_workspace_reads_and_denies_writes_or_escapes() {
        let dir = tempfile::tempdir().unwrap();
        let inside = dir.path().join("src");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::write(inside.join("lib.rs"), "pub fn f() {}").unwrap();

        assert!(is_allowed_read_only(
            dir.path(),
            "Read",
            r#"{"file_path":"src/lib.rs"}"#
        ));
        assert!(is_allowed_read_only(
            dir.path(),
            "grep_search",
            &format!(r#"{{"path":"{}"}}"#, inside.display())
        ));
        // Writes, commands, and unknown tools are always denied.
        assert!(!is_allowed_read_only(
            dir.path(),
            "Edit",
            r#"{"file_path":"src/lib.rs"}"#
        ));
        assert!(!is_allowed_read_only(
            dir.path(),
            "Bash",
            r#"{"command":"ls"}"#
        ));
        assert!(!is_allowed_read_only(dir.path(), "CustomTool", "{}"));
        // Traversal, absolute outside paths, and invalid JSON are denied.
        assert!(!is_allowed_read_only(
            dir.path(),
            "Read",
            r#"{"file_path":"../secret.txt"}"#
        ));
        assert!(!is_allowed_read_only(
            dir.path(),
            "Read",
            r#"{"file_path":"/etc/passwd"}"#
        ));
        assert!(!is_allowed_read_only(dir.path(), "Read", "not json"));
    }

    #[test]
    fn read_only_policy_denies_secrets_and_escapes_under_any_key() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".env"), "KEY=1").unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join(".git/config"), "[core]").unwrap();
        std::fs::write(dir.path().join("ok.rs"), "fn f() {}").unwrap();
        let allowed = |tool: &str, json: &str| is_allowed_read_only(dir.path(), tool, json);

        // Secrets, by exact path and by glob.
        for json in [
            r#"{"file_path":".env"}"#,
            r#"{"file_path":".env.production"}"#,
            r#"{"file_path":".git/config"}"#,
            r#"{"path":"certs/server.pem"}"#,
            r#"{"path":"deploy.key"}"#,
            r#"{"path":".ssh/id_ed25519"}"#,
            r#"{"path":"keys/id_rsa.pub"}"#,
            r#"{"pattern":"**/*.pem"}"#,
        ] {
            assert!(!allowed("Read", json), "{json}");
        }
        // A link to a secret is as bad as the secret.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path().join(".env"), dir.path().join("notes.txt"))
                .unwrap();
            std::os::unix::fs::symlink("/etc", dir.path().join("etc_link")).unwrap();
            assert!(!allowed("Read", r#"{"file_path":"notes.txt"}"#));
            assert!(!allowed("Read", r#"{"file_path":"etc_link/passwd"}"#));
        }
        // Any key and any depth is checked, not just the usual path keys.
        assert!(!allowed("Read", r#"{"filename":"../secret"}"#));
        assert!(!allowed(
            "read_many_files",
            r#"{"paths":["ok.rs","/etc/passwd"]}"#
        ));
        assert!(!allowed("Grep", r#"{"opts":{"root":{"dir":"/etc"}}}"#));
        assert!(!allowed("Read", r#"{"file_path":"~/.aws/credentials"}"#));
        // Plain reads in the folder pass, under the names other providers use.
        assert!(allowed("read_text_file", r#"{"path":"ok.rs"}"#));
        assert!(allowed(
            "Grep",
            r#"{"pattern":"fn f","path":".","glob":"*.rs"}"#
        ));
        assert!(allowed("list_directory", r#"{"path":"."}"#));
        assert!(allowed(
            "Read",
            r#"{"file_path":"ok.rs","offset":1,"limit":20}"#
        ));
    }

    struct HangingProvider {
        deleted: Mutex<Vec<String>>,
    }

    impl AgentProvider for HangingProvider {
        fn id(&self) -> ProviderId {
            ProviderId::Claude
        }
        fn display_name(&self) -> &'static str {
            "Hang"
        }
        fn models(&self) -> Vec<xade_core::ModelOption> {
            Vec::new()
        }
        fn default_model(&self) -> String {
            "hang".into()
        }
        fn effort_levels(&self) -> Vec<Effort> {
            vec![Effort::Default]
        }
        fn preflight(&self) -> Result<(), xade_core::ProviderError> {
            Ok(())
        }
        fn spawn(&self, _cfg: SpawnConfig) -> Result<SessionHandle, xade_core::ProviderError> {
            let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
            let (ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
            tokio::spawn(async move {
                while let Some(cmd) = cmd_rx.recv().await {
                    match cmd {
                        SessionCommand::SendPrompt(_) => {
                            let _ = ev_tx.send(ProviderEvent::Started {
                                provider_session_id: "hang-1".into(),
                                model_id: "hang".into(),
                            });
                        }
                        SessionCommand::Shutdown => {
                            let _ = ev_tx.send(ProviderEvent::Exited { code: Some(0) });
                            return;
                        }
                        _ => {}
                    }
                }
            });
            Ok(SessionHandle {
                commands: cmd_tx,
                events: ev_rx,
                instructions_delivered: false,
            })
        }
        fn delete_session(&self, psid: &str) -> Result<(), xade_core::ProviderError> {
            self.deleted.lock().unwrap().push(psid.to_string());
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_capped_throwaway_turn_times_out_and_still_deletes_its_conversation() {
        let provider = Arc::new(HangingProvider {
            deleted: Mutex::new(Vec::new()),
        });
        let (events, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let throwaway = Throwaway {
            provider: ProviderId::Claude,
            owner: SessionId::new(),
            dir: None,
            throwaways: Throwaways::default(),
            events,
        };
        let cfg = SpawnConfig {
            shell_wiring: None,
            cwd: std::env::temp_dir(),
            model_id: "hang".into(),
            effort: Effort::Default,
            auto_mode: false,
            resume: None,
            computer_use: None,
            tools: None,
            instructions: None,
        };
        let result = extract_capped(
            provider.clone(),
            cfg,
            "summarize".into(),
            PermissionPolicy::DenyAll,
            cancel_rx,
            throwaway,
            Duration::from_millis(30),
        )
        .await;
        assert_eq!(result.unwrap_err(), ExtractError::TimedOut);
        assert_eq!(
            provider.deleted.lock().unwrap().as_slice(),
            ["hang-1".to_string()]
        );
    }
}
