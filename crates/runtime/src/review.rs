//! Diff review: another provider reads a session's uncommitted changes in a throwaway turn and its
//! answer is posted into the session. Runs in its own task so the manager loop never waits on a
//! provider; the manager stores the answer when the task reports back.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use time::OffsetDateTime;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{oneshot, watch};
use uuid::Uuid;
use xade_core::{
    AgentProvider, Effort, Message, ProviderId, Role, SessionId, SpawnConfig, UsageTotals,
};
use xade_store::{StoreReader, WriterHandle};

use crate::git::{git_working_tree_diff_for, DiffError};
use crate::throwaway::{
    extract, supported_effort, ExtractError, ExtractOutput, PermissionPolicy, Throwaway, Throwaways,
};
use crate::{flush, AppEvent, AppEventKind, ReviewScope};

/// `Message::tool_name` of a review posted into a session by a guest provider.
pub const DIFF_REVIEW_TOOL: &str = "diff_review";

/// What the reviewer is told to do (shipped in the app; the desktop app lets the user replace it
/// with a file). The requests and the diff follow it.
pub const BUNDLED_DIFF_REVIEW_PROMPT: &str = include_str!("../../../assets/prompts/diff-review.md");

/// Most of the diff the reviewer is shown.
const MAX_DIFF_BYTES: usize = 100_000;
/// The latest user prompts included, and their total size, so the reviewer knows the intent.
const MAX_PROMPTS: usize = 6;
const MAX_PROMPT_BYTES: usize = 4096;
/// A session that touched more files than this is reviewed as the whole working tree: a pathspec
/// list that long would not fit the command line or the diff.
const MAX_SCOPED_FILES: usize = 200;

/// A finished review on its way into a session: stored as an assistant message, and given to the
/// session's own provider with the user's next message.
#[derive(Debug, Clone)]
pub(crate) struct GuestReview {
    pub reviewer: ProviderId,
    /// The reviewer's display name, for the block its provider is given.
    pub reviewer_name: String,
    /// The review without its suggested prompt.
    pub text: String,
    pub suggested_prompt: Option<String>,
    /// What the reviewing turn spent.
    pub usage: UsageTotals,
}

/// What a review message keeps in its `tool_payload_json`: what the review spent and the prompt
/// its reviewer suggests. Every field is optional, so older payloads (tokens only) still read.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct ReviewPayload {
    #[serde(flatten)]
    usage: ReviewUsage,
    #[serde(skip_serializing_if = "Option::is_none")]
    suggested_prompt: Option<String>,
}

/// What a review spent, part of the review message's `tool_payload_json`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ReviewUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
}

impl ReviewUsage {
    /// All the tokens the turn handled.
    pub fn total(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.output_tokens)
            .saturating_add(self.cache_read_tokens)
    }

    /// `None` when the provider reported nothing.
    fn from_totals(usage: &UsageTotals) -> Option<Self> {
        let u = Self {
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cache_read_tokens: usage.cache_read_tokens,
        };
        (u.total() > 0).then_some(u)
    }
}

/// The usage a review message carries; `None` for a missing, unreadable or all-zero payload (old
/// reviews, providers that report no usage).
pub fn parse_review_usage(payload: Option<&str>) -> Option<ReviewUsage> {
    let usage: ReviewUsage = serde_json::from_str(payload?).ok()?;
    (usage.total() > 0).then_some(usage)
}

/// The prompt the reviewer suggested, kept with the review message; `None` for a missing,
/// unreadable or blank one.
pub fn parse_review_suggested_prompt(payload: Option<&str>) -> Option<String> {
    let payload: ReviewPayload = serde_json::from_str(payload?).ok()?;
    payload.suggested_prompt.filter(|p| !p.trim().is_empty())
}

/// Why a review ended without output; `is_warning` marks expected non-errors (such as no
/// uncommitted changes) that should surface as a quiet warning rather than an error report.
pub(crate) struct ReviewError {
    pub message: String,
    pub is_warning: bool,
}

impl ReviewError {
    fn error(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            is_warning: false,
        }
    }

    fn warning(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            is_warning: true,
        }
    }
}

/// What a review task reports to the manager: `run` is the manager's id for this review, so the
/// report of a cancelled one is never taken for a newer one's.
pub(crate) struct ReviewDone {
    pub session_id: SessionId,
    pub run: u64,
    pub reviewer: ProviderId,
    /// The review text, or why there is none.
    pub result: Result<ExtractOutput, ReviewError>,
}

pub(crate) struct ReviewJob {
    pub providers: Vec<Arc<dyn AgentProvider>>,
    pub writer: WriterHandle,
    pub reader: StoreReader,
    /// Where the throwaway's marker goes; `None` leaves none.
    pub dir: Option<PathBuf>,
    pub events: UnboundedSender<AppEvent>,
    pub throwaways: Throwaways,
    /// The session's folder: what is reviewed, and where the reviewer runs.
    pub cwd: PathBuf,
    /// The reviewer's model and effort as the user picked them; `None` falls back to the
    /// reviewer's last choice, then its default.
    pub model_id: Option<String>,
    pub effort: Option<Effort>,
    /// The reviewer's instructions; `None` is `BUNDLED_DIFF_REVIEW_PROMPT`.
    pub instructions: Option<String>,
    /// Which changes are reviewed.
    pub scope: ReviewScope,
    /// Turns true when this review is cancelled or the app shuts down.
    pub cancel: watch::Receiver<bool>,
    pub done: UnboundedSender<ReviewDone>,
}

/// Reports `Err` for its review on drop unless the review's own result was sent: a panicking or
/// aborted task must still end the window's "reviewing" state.
struct EndGuard {
    session_id: SessionId,
    run: u64,
    reviewer: ProviderId,
    done: UnboundedSender<ReviewDone>,
    sent: bool,
}

impl EndGuard {
    fn send(&mut self, result: Result<ExtractOutput, ReviewError>) {
        self.sent = true;
        let _ = self.done.send(ReviewDone {
            session_id: self.session_id,
            run: self.run,
            reviewer: self.reviewer,
            result,
        });
    }
}

impl Drop for EndGuard {
    fn drop(&mut self) {
        if !self.sent {
            self.send(Err(ReviewError::error(
                "Could not review the changes: the review stopped unexpectedly",
            )));
        }
    }
}

impl ReviewJob {
    /// Runs the review and reports exactly once through `done`.
    pub(crate) async fn run_and_report(
        self,
        session_id: SessionId,
        run: u64,
        reviewer: ProviderId,
    ) {
        let mut end = EndGuard {
            session_id,
            run,
            reviewer,
            done: self.done.clone(),
            sent: false,
        };
        let result = self.run(session_id, reviewer).await;
        end.send(result);
    }

    async fn run(
        self,
        session_id: SessionId,
        reviewer: ProviderId,
    ) -> Result<ExtractOutput, ReviewError> {
        let provider = self
            .providers
            .iter()
            .find(|p| p.id() == reviewer)
            .cloned()
            .ok_or_else(|| ReviewError::error("That provider is not available."))?;
        // A live actor's latest messages may still be queued in the writer.
        flush(&self.writer).await;
        let messages = match self.reader.load_session(session_id).await {
            Ok((_, messages)) => messages,
            // A session with no message yet has no row: the working tree alone is reviewed.
            Err(e) => {
                tracing::debug!(error = %e, "diff review: no stored history");
                Vec::new()
            }
        };
        let prompts = user_prompts(&messages);
        let edited = scoped_files(&self.scope, &messages, &self.cwd);
        // Before any provider starts: nothing to review is not worth a conversation.
        let diff = git_working_tree_diff_for(&self.cwd, &edited, MAX_DIFF_BYTES)
            .await
            .map_err(|e| match e {
                DiffError::Empty | DiffError::NotARepo => {
                    ReviewError::warning(format!("Could not review the changes: {e}."))
                }
                e => ReviewError::error(format!("Could not review the changes: {e}.")),
            })?;
        // Only announce that the review started once there is a diff to send to the provider.
        let _ = self.events.send(AppEvent {
            session_id: Some(session_id),
            kind: AppEventKind::DiffReviewStarted { reviewer },
        });
        let (model_id, effort) = resolve_model(
            &self.reader,
            provider.as_ref(),
            reviewer,
            self.model_id.clone(),
            self.effort,
        )
        .await;
        let cfg = SpawnConfig {
            cwd: self.cwd.clone(),
            effort: supported_effort(provider.as_ref(), &model_id, effort),
            model_id,
            auto_mode: false,
            resume: None,
            computer_use: None,
            instructions: None,
        };
        let throwaway = Throwaway {
            provider: reviewer,
            owner: SessionId::new(),
            dir: self.dir.clone(),
            throwaways: self.throwaways.clone(),
            events: self.events.clone(),
        };
        let instructions = self
            .instructions
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(BUNDLED_DIFF_REVIEW_PROMPT);
        let prompt = review_prompt(instructions, &prompts, &diff);
        extract(
            provider,
            cfg,
            prompt,
            PermissionPolicy::ReadOnlyIn(self.cwd.clone()),
            self.cancel.clone(),
            throwaway,
        )
        .await
        .map_err(|e| match e {
            ExtractError::Cancelled => ReviewError::error("The review was cancelled."),
            e => ReviewError::error(format!("Could not review the changes: {e}.")),
        })
    }
}

/// The model and effort a throwaway turn of `provider` runs with: what the user picked, else the
/// provider's last choice, else its default model.
pub(crate) async fn resolve_model(
    reader: &StoreReader,
    provider: &dyn AgentProvider,
    id: ProviderId,
    model_id: Option<String>,
    effort: Option<Effort>,
) -> (String, Effort) {
    if let Some(model) = model_id {
        return (model, effort.unwrap_or(Effort::Default));
    }
    match reader.last_model_choice(id).await {
        Ok(Some((model, last, _))) => (model, effort.unwrap_or(last)),
        Ok(None) => (provider.default_model(), effort.unwrap_or(Effort::Default)),
        Err(e) => {
            tracing::warn!(error = %e, "throwaway turn: could not read the model choice");
            (provider.default_model(), effort.unwrap_or(Effort::Default))
        }
    }
}

/// `ManagerCmd::AskReadOnly`: one read-only turn whose answer only goes to `reply`.
pub(crate) struct AskJob {
    pub provider: Arc<dyn AgentProvider>,
    pub reader: StoreReader,
    pub dir: Option<PathBuf>,
    pub events: UnboundedSender<AppEvent>,
    pub throwaways: Throwaways,
    pub model_id: Option<String>,
    pub effort: Option<Effort>,
    pub cwd: PathBuf,
    pub prompt: String,
    pub cancel: watch::Receiver<bool>,
    /// Turns true when the app shuts down.
    pub shutdown: watch::Receiver<bool>,
    pub reply: oneshot::Sender<Result<ExtractOutput, String>>,
}

impl AskJob {
    /// Runs the turn and answers through `reply` exactly once. A dropped receiver, `cancel` and
    /// shutdown all stop the turn the same way: through `extract`'s own cancel, so its throwaway
    /// conversation is deleted.
    pub(crate) async fn run(self) {
        let Self {
            provider,
            reader,
            dir,
            events,
            throwaways,
            model_id,
            effort,
            cwd,
            prompt,
            mut cancel,
            mut shutdown,
            mut reply,
        } = self;
        let id = provider.id();
        let checked = tokio::task::spawn_blocking(move || {
            std::fs::canonicalize(&cwd).ok().filter(|c| c.is_dir())
        })
        .await;
        let cwd = match checked {
            Ok(Some(c)) => c,
            _ => {
                let _ = reply.send(Err("The folder is not available.".into()));
                return;
            }
        };
        let (model_id, effort) =
            resolve_model(&reader, provider.as_ref(), id, model_id, effort).await;
        let cfg = SpawnConfig {
            cwd: cwd.clone(),
            effort: supported_effort(provider.as_ref(), &model_id, effort),
            model_id,
            auto_mode: false,
            resume: None,
            computer_use: None,
            instructions: None,
        };
        let throwaway = Throwaway {
            provider: id,
            owner: SessionId::new(),
            dir,
            throwaways,
            events,
        };
        let (stop, stopped) = watch::channel(*cancel.borrow() || *shutdown.borrow());
        let work = extract(
            provider,
            cfg,
            prompt,
            PermissionPolicy::ReadOnlyIn(cwd),
            stopped,
            throwaway,
        );
        tokio::pin!(work);
        let (mut watching_cancel, mut watching_shutdown) = (true, true);
        let result = loop {
            tokio::select! {
                r = &mut work => break r,
                () = reply.closed() => {
                    let _ = stop.send(true);
                    // The receiver is gone; only the turn's cleanup is left to wait for.
                    break work.await;
                }
                changed = cancel.changed(), if watching_cancel => {
                    if changed.is_err() {
                        watching_cancel = false;
                    } else if *cancel.borrow() {
                        let _ = stop.send(true);
                    }
                }
                changed = shutdown.changed(), if watching_shutdown => {
                    if changed.is_err() {
                        watching_shutdown = false;
                    } else if *shutdown.borrow() {
                        let _ = stop.send(true);
                    }
                }
            }
        };
        let _ = reply.send(result.map_err(|e| match e {
            ExtractError::Cancelled => "It was cancelled.".to_string(),
            e => e.to_string(),
        }));
    }
}

/// The review as a message of `session_id`, written by `reviewer`.
pub(crate) fn guest_message(
    session_id: SessionId,
    seq: i64,
    reviewer: ProviderId,
    text: String,
    usage: &UsageTotals,
    suggested_prompt: Option<&str>,
) -> Message {
    let payload = ReviewPayload {
        usage: ReviewUsage::from_totals(usage).unwrap_or_default(),
        suggested_prompt: suggested_prompt
            .filter(|p| !p.trim().is_empty())
            .map(String::from),
    };
    let keep = payload.usage.total() > 0 || payload.suggested_prompt.is_some();
    Message {
        id: Uuid::new_v4(),
        session_id,
        seq,
        role: Role::Assistant,
        content_text: text,
        thinking_text: None,
        tool_name: Some(DIFF_REVIEW_TOOL.into()),
        tool_use_id: None,
        tool_payload_json: keep.then(|| serde_json::to_string(&payload).ok()).flatten(),
        is_error: false,
        created_at: OffsetDateTime::now_utc(),
        provider_id: Some(reviewer),
        sender_handle: None,
    }
}

const PROMPT_OPEN: &str = "<suggested_prompt>";
const PROMPT_CLOSE: &str = "</suggested_prompt>";

/// Splits the last `<suggested_prompt>` block off a review: the review without it, and the prompt
/// (`None` when there is no complete block or it is empty). A reply that is nothing but the block
/// stays whole, so there is always something to show.
pub(crate) fn split_suggested_prompt(raw: &str) -> (String, Option<String>) {
    let whole = || (raw.trim().to_string(), None);
    let Some(close) = raw.rfind(PROMPT_CLOSE) else {
        return whole();
    };
    let Some(open) = raw[..close].rfind(PROMPT_OPEN) else {
        return whole();
    };
    let prompt = raw[open + PROMPT_OPEN.len()..close].trim();
    let review = format!("{}{}", &raw[..open], &raw[close + PROMPT_CLOSE.len()..]);
    let review = review.trim();
    if review.is_empty() {
        return whole();
    }
    (
        review.to_string(),
        (!prompt.is_empty()).then(|| prompt.to_string()),
    )
}

/// The reviews the session's provider is given in front of the user's next message, as
/// `(reviewer name, review text)`; `None` when there are none.
pub(crate) fn guest_review_context(reviews: &[(String, String)]) -> Option<String> {
    if reviews.is_empty() {
        return None;
    }
    let blocks: Vec<String> = reviews
        .iter()
        .map(|(name, text)| {
            format!("<guest_diff_review reviewer=\"{name}\">\n{text}\n</guest_diff_review>")
        })
        .collect();
    Some(blocks.join("\n"))
}

/// The files to diff, relative to `cwd`: the ones the UI tracked (`turn_files`, which sees Bash
/// edits too) plus those of successful edit tool calls in `messages`, sorted and deduplicated.
/// Empty means the whole working tree: asked for, nothing known, or too many to list.
fn scoped_files(scope: &ReviewScope, messages: &[Message], cwd: &Path) -> Vec<PathBuf> {
    let ReviewScope::Session(tracked) = scope else {
        return Vec::new();
    };
    let canon_cwd = std::fs::canonicalize(cwd).ok();
    let mut found: HashSet<PathBuf> = tracked
        .iter()
        .filter_map(|raw| relative_to_cwd(&raw.to_string_lossy(), cwd, canon_cwd.as_deref()))
        .collect();
    found.extend(session_edited_files(messages, cwd));
    if found.len() > MAX_SCOPED_FILES {
        return Vec::new();
    }
    let mut out: Vec<PathBuf> = found.into_iter().collect();
    out.sort();
    out
}

/// Workspace-relative paths of files edited by successful code-change tool calls in `messages`.
/// Empty when the session made no recorded edit calls (e.g. a fresh session or bash-only edits).
fn session_edited_files(messages: &[Message], cwd: &Path) -> Vec<PathBuf> {
    let failed: HashSet<&str> = messages
        .iter()
        .filter(|m| m.role == Role::ToolResult && m.is_error)
        .filter_map(|m| m.tool_use_id.as_deref())
        .collect();
    let canon_cwd = std::fs::canonicalize(cwd).ok();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut out = Vec::new();
    for m in messages.iter().filter(|m| m.role == Role::ToolCall) {
        let Some(tool) = m.tool_name.as_deref() else {
            continue;
        };
        if !is_edit_tool(tool) {
            continue;
        }
        if m.tool_use_id
            .as_deref()
            .is_some_and(|id| failed.contains(id))
        {
            continue;
        }
        let Some(payload) = m.tool_payload_json.as_deref() else {
            continue;
        };
        for raw in payload_paths(payload) {
            if let Some(rel) = relative_to_cwd(&raw, cwd, canon_cwd.as_deref()) {
                if seen.insert(rel.clone()) {
                    out.push(rel);
                }
            }
        }
    }
    out
}

/// Workspace-relative paths a successful edit tool call's payload names.
pub(crate) fn edit_call_paths(tool: &str, payload: &str, cwd: &Path) -> Vec<PathBuf> {
    if !is_edit_tool(tool) {
        return Vec::new();
    }
    let canon_cwd = std::fs::canonicalize(cwd).ok();
    payload_paths(payload)
        .iter()
        .filter_map(|raw| relative_to_cwd(raw, cwd, canon_cwd.as_deref()))
        .collect()
}

/// For each of `paths` (absolute, or relative to `cwd`), files known to have changed: whether a
/// successful edit tool call or any shell command in `messages` names it. A failed shell command
/// counts too: it can edit a file and then fail on a later step.
pub fn named_by_calls(messages: &[Message], cwd: &Path, paths: &[PathBuf]) -> Vec<bool> {
    let canon = |p: &Path| {
        let abs = if p.is_absolute() {
            p.to_path_buf()
        } else {
            cwd.join(p)
        };
        canonicalize_lenient(&abs).unwrap_or(abs)
    };
    let edited: HashSet<PathBuf> = session_edited_files(messages, cwd)
        .iter()
        .map(|rel| canon(rel))
        .collect();
    let commands: Vec<String> = messages
        .iter()
        .filter(|m| m.role == Role::ToolCall)
        .filter(|m| m.tool_name.as_deref().is_some_and(is_shell_tool))
        .filter_map(|m| serde_json::from_str(m.tool_payload_json.as_deref()?).ok())
        .filter_map(|payload: serde_json::Value| {
            let command = shell_command(&payload)?;
            Some(if cfg!(windows) {
                command.replace('\\', "/")
            } else {
                command.to_string()
            })
        })
        .collect();
    let canon_cwd = canon(Path::new(""));
    let in_command = |path: &Path| {
        let text = |p: &Path| p.to_string_lossy().replace('\\', "/");
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let relative = canon(path).strip_prefix(&canon_cwd).map(text).ok();
        commands.iter().any(|command| {
            mentions(command, &text(path), false)
                || relative
                    .as_deref()
                    .is_some_and(|p| mentions(command, p, !p.contains('/')))
                || name.as_deref().is_some_and(|n| mentions(command, n, true))
        })
    };
    paths
        .iter()
        .map(|p| edited.contains(&canon(p)) || in_command(p))
        .collect()
}

/// Whether a tool runs shell commands, in any provider's naming.
pub fn is_shell_tool(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "bash"
            | "shell"
            | "sh"
            | "zsh"
            | "powershell"
            | "pwsh"
            | "cmd"
            | "run_command"
            | "run_shell_command"
            | "shell_command"
            | "execute_command"
            | "executecommand"
            | "terminal"
            | "command"
            | "exec"
            | "execute"
    )
}

/// The command in a shell tool call's payload.
pub fn shell_command(payload: &serde_json::Value) -> Option<&str> {
    ["command", "cmd", "CommandLine"]
        .into_iter()
        .find_map(|key| payload.get(key).and_then(serde_json::Value::as_str))
        .map(str::trim)
        .filter(|c| !c.is_empty())
}

/// Whether `command` mentions `path` as a whole word.
fn mentions(command: &str, path: &str, bare_name: bool) -> bool {
    let part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
    command.match_indices(path).any(|(at, _)| {
        let before = &command[..at];
        let after = &command[at + path.len()..];
        let starts = match before.chars().next_back() {
            // `other/a.css` is not `a.css`; `./a.css` is.
            Some('/') if bare_name => {
                let dir = before.trim_end_matches("./");
                dir.len() < before.len() && !dir.ends_with(|c| part(c) || matches!(c, '.' | '/'))
            }
            Some(c) => !part(c) && c != '.',
            None => true,
        };
        let mut rest = after.chars();
        let ends = match rest.next() {
            Some('.') => !rest.next().is_some_and(part),
            Some(c) => !part(c) && c != '/',
            None => true,
        };
        starts && ends
    })
}

pub(crate) fn is_edit_tool(tool: &str) -> bool {
    matches!(
        tool.trim().to_ascii_lowercase().as_str(),
        "edit"
            | "multiedit"
            | "write"
            | "notebookedit"
            | "edit_file"
            | "write_file"
            | "apply_patch"
    )
}

/// The files an edit call's payload names: the usual path keys, the keys of a `changes` map or
/// the `path`s of its entries (Codex), and the file headers of any patch text inside it
/// (`apply_patch`, `diff --git`). A payload that is not JSON is read as patch text.
fn payload_paths(payload: &str) -> Vec<String> {
    let mut out = Vec::new();
    match serde_json::from_str::<serde_json::Value>(payload) {
        Ok(val) => {
            if let Some(obj) = val.as_object() {
                const KEYS: &[&str] = &["file_path", "notebook_path", "path", "target_file"];
                for key in KEYS {
                    if let Some(s) = obj.get(*key).and_then(serde_json::Value::as_str) {
                        out.push(s.to_string());
                    }
                }
                match obj.get("changes") {
                    Some(serde_json::Value::Object(changes)) => out.extend(changes.keys().cloned()),
                    Some(serde_json::Value::Array(changes)) => {
                        out.extend(changes.iter().filter_map(|c| {
                            match c {
                                serde_json::Value::String(s) => Some(s.clone()),
                                c => c
                                    .get("path")
                                    .or_else(|| c.get("file_path"))
                                    .and_then(serde_json::Value::as_str)
                                    .map(String::from),
                            }
                        }));
                    }
                    _ => {}
                }
            }
            patch_paths_in(&val, &mut out);
        }
        Err(_) => patch_header_paths(payload, &mut out),
    }
    out.retain(|p| !p.trim().is_empty());
    out
}

/// Patch headers in every string of `val`.
fn patch_paths_in(val: &serde_json::Value, out: &mut Vec<String>) {
    match val {
        serde_json::Value::String(s) => patch_header_paths(s, out),
        serde_json::Value::Array(items) => items.iter().for_each(|v| patch_paths_in(v, out)),
        serde_json::Value::Object(map) => map.values().for_each(|v| patch_paths_in(v, out)),
        _ => {}
    }
}

/// The paths named by the file headers of a patch: `*** Update/Add/Delete File:` and
/// `*** Move to:` (apply_patch), and both sides of `diff --git a/old b/new`.
fn patch_header_paths(text: &str, out: &mut Vec<String>) {
    const MARKERS: &[&str] = &[
        "*** Update File:",
        "*** Add File:",
        "*** Delete File:",
        "*** Move to:",
    ];
    for line in text.lines() {
        let line = line.trim();
        if let Some(path) = MARKERS.iter().find_map(|m| line.strip_prefix(m)) {
            out.push(path.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("diff --git a/") {
            if let Some((old, new)) = rest.rsplit_once(" b/") {
                out.push(old.to_string());
                out.push(new.to_string());
            }
        }
    }
}

/// `p` made absolute-canonical even when its tail no longer exists (a deleted file or folder):
/// the nearest existing ancestor is canonicalized and the rest is re-joined.
fn canonicalize_lenient(p: &Path) -> Option<PathBuf> {
    if let Ok(canon) = std::fs::canonicalize(p) {
        return Some(canon);
    }
    let mut tail = PathBuf::new();
    let mut probe = p;
    loop {
        let name = probe.file_name()?;
        tail = Path::new(name).join(tail);
        probe = probe.parent()?;
        if let Ok(canon) = std::fs::canonicalize(probe) {
            return Some(canon.join(tail));
        }
    }
}

fn relative_to_cwd(raw: &str, cwd: &Path, canon_cwd: Option<&Path>) -> Option<PathBuf> {
    let p = Path::new(raw.trim());
    let rel = if p.is_absolute() {
        p.strip_prefix(cwd)
            .ok()
            .or_else(|| canon_cwd.and_then(|c| p.strip_prefix(c).ok()))
            .map(Path::to_path_buf)
            .or_else(|| {
                let canon_p = canonicalize_lenient(p)?;
                canon_p.strip_prefix(canon_cwd?).ok().map(Path::to_path_buf)
            })?
    } else {
        if p.components().any(|c| matches!(c, Component::ParentDir)) {
            return None;
        }
        p.to_path_buf()
    };
    (!rel.as_os_str().is_empty()).then_some(rel)
}

/// The last few non-empty user prompts, oldest first, within a small total size: the intent of
/// the changes. The newest are kept when they do not all fit.
fn user_prompts(messages: &[Message]) -> Vec<String> {
    let mut room = MAX_PROMPT_BYTES;
    let mut out = Vec::new();
    for m in messages.iter().rev().filter(|m| m.role == Role::User) {
        let text = m.content_text.trim();
        if text.is_empty() {
            continue;
        }
        if out.len() == MAX_PROMPTS || room == 0 {
            break;
        }
        let mut end = text.len().min(room);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        room -= end;
        out.push(text[..end].to_string());
    }
    out.reverse();
    out
}

/// The reviewer's prompt: the instructions, the user's requests and the diff, all inline.
fn review_prompt(instructions: &str, prompts: &[String], diff: &str) -> String {
    let mut out = String::from(instructions.trim());
    out.push_str("\n\n");
    if !prompts.is_empty() {
        out.push_str("The user asked for (oldest first):\n<requests>\n");
        for (i, p) in prompts.iter().enumerate() {
            out.push_str(&format!("{}. {p}\n", i + 1));
        }
        out.push_str("</requests>\n\n");
    }
    out.push_str("The changes, as a unified diff:\n<diff>\n");
    out.push_str(diff);
    if !diff.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("</diff>");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(text: &str) -> Message {
        let mut m = guest_message(
            SessionId::new(),
            1,
            ProviderId::Claude,
            text.into(),
            &UsageTotals::default(),
            None,
        );
        m.role = Role::User;
        m.tool_name = None;
        m.provider_id = None;
        m
    }

    #[test]
    fn prompts_keep_the_newest_oldest_first_and_skip_blanks() {
        let mut messages: Vec<Message> = (1..=8).map(|i| user(&format!("ask {i}"))).collect();
        messages.insert(3, user("   "));
        let mut reply = user("an answer");
        reply.role = Role::Assistant;
        messages.push(reply);
        let prompts = user_prompts(&messages);
        let expected: Vec<String> = (3..=8).map(|i| format!("ask {i}")).collect();
        assert_eq!(prompts, expected);
    }

    #[test]
    fn prompts_are_capped_on_a_char_boundary() {
        let long = user(&"é".repeat(5000));
        let prompts = user_prompts(&[long]);
        assert_eq!(prompts.len(), 1);
        assert!(prompts[0].len() <= MAX_PROMPT_BYTES);
        assert!(prompts[0].chars().all(|c| c == 'é'));
        // Once the budget is spent, older prompts are dropped.
        let prompts = user_prompts(&[user("old"), long_prompt()]);
        assert_eq!(prompts.len(), 1);
    }

    fn long_prompt() -> Message {
        user(&"x".repeat(MAX_PROMPT_BYTES))
    }

    #[test]
    fn the_prompt_holds_the_requests_and_the_diff_and_no_file_mention() {
        let prompt = review_prompt(
            BUNDLED_DIFF_REVIEW_PROMPT,
            &["fix the bug".into()],
            "diff --git a/x b/x\n+y",
        );
        assert!(prompt.contains("1. fix the bug"));
        assert!(prompt.contains("<diff>\ndiff --git a/x b/x\n+y\n</diff>"));
        assert!(prompt.contains("Bugs and correctness") && prompt.contains("Verdict"));
        assert!(prompt.contains("<suggested_prompt>"));
        assert!(!prompt.contains('@'));
        // The instructions come first and can be replaced; the requests and the diff stay.
        assert!(prompt.starts_with("You are reviewing uncommitted code changes"));
        let custom = review_prompt("Only check naming.\n", &["x".into()], "d\n");
        assert!(custom.starts_with("Only check naming.\n\nThe user asked for"));
        assert!(custom.ends_with("<diff>\nd\n</diff>") && !custom.contains("Verdict"));
        // No prompts: no requests block.
        assert!(!review_prompt(BUNDLED_DIFF_REVIEW_PROMPT, &[], "d\n").contains("<requests>\n"));
    }

    #[test]
    fn what_a_review_spent_is_kept_in_its_message_and_read_back() {
        let spent = UsageTotals {
            input_tokens: 1000,
            output_tokens: 250,
            cache_read_tokens: 5000,
            ..Default::default()
        };
        let m = guest_message(
            SessionId::new(),
            1,
            ProviderId::Codex,
            "ok".into(),
            &spent,
            None,
        );
        let usage = parse_review_usage(m.tool_payload_json.as_deref()).unwrap();
        assert_eq!(
            (
                usage.input_tokens,
                usage.output_tokens,
                usage.cache_read_tokens
            ),
            (1000, 250, 5000)
        );
        assert_eq!(usage.total(), 6250);
        // Nothing reported: no payload at all.
        let none = guest_message(
            SessionId::new(),
            1,
            ProviderId::Codex,
            "ok".into(),
            &UsageTotals::default(),
            None,
        );
        assert_eq!(none.tool_payload_json, None);
        // Missing, unreadable and all-zero payloads read as no usage.
        for payload in [
            None,
            Some("not json"),
            Some("{}"),
            Some(r#"{"input_tokens":0,"output_tokens":0,"cache_read_tokens":0}"#),
        ] {
            assert_eq!(parse_review_usage(payload), None, "{payload:?}");
        }
    }

    #[test]
    fn the_suggested_prompt_is_kept_with_the_review_next_to_what_it_spent() {
        let spent = UsageTotals {
            output_tokens: 7,
            ..Default::default()
        };
        let both = guest_message(
            SessionId::new(),
            1,
            ProviderId::Codex,
            "ok".into(),
            &spent,
            Some("Fix a.rs."),
        );
        let payload = both.tool_payload_json.as_deref();
        assert_eq!(
            parse_review_suggested_prompt(payload).as_deref(),
            Some("Fix a.rs.")
        );
        assert_eq!(parse_review_usage(payload).unwrap().output_tokens, 7);
        // A prompt alone is kept, though nothing was spent; it reads as no usage.
        let prompt_only = guest_message(
            SessionId::new(),
            1,
            ProviderId::Codex,
            "ok".into(),
            &UsageTotals::default(),
            Some("Fix a.rs."),
        );
        let payload = prompt_only.tool_payload_json.as_deref();
        assert_eq!(
            parse_review_suggested_prompt(payload).as_deref(),
            Some("Fix a.rs.")
        );
        assert_eq!(parse_review_usage(payload), None);
        // Tokens alone, or a blank prompt, carry no prompt; older payloads (tokens only) still read.
        let usage_only = guest_message(
            SessionId::new(),
            1,
            ProviderId::Codex,
            "ok".into(),
            &spent,
            Some("  "),
        );
        assert_eq!(
            parse_review_suggested_prompt(usage_only.tool_payload_json.as_deref()),
            None
        );
        let old = r#"{"input_tokens":1,"output_tokens":2,"cache_read_tokens":0}"#;
        assert_eq!(parse_review_suggested_prompt(Some(old)), None);
        assert_eq!(parse_review_usage(Some(old)).unwrap().total(), 3);
        for payload in [
            None,
            Some("not json"),
            Some("{}"),
            Some(r#"{"suggested_prompt":""}"#),
        ] {
            assert_eq!(parse_review_suggested_prompt(payload), None, "{payload:?}");
        }
    }

    #[test]
    fn session_edited_files_keeps_only_successful_in_workspace_edits() {
        let dir = tempfile::tempdir().unwrap();
        let readme = dir.path().join("README.md");
        std::fs::write(&readme, "hi").unwrap();
        let tool_call = |id: &str, name: &str, payload: &str| {
            let mut m = user("");
            m.role = Role::ToolCall;
            m.tool_name = Some(name.into());
            m.tool_use_id = Some(id.into());
            m.tool_payload_json = Some(payload.into());
            m
        };
        let tool_err = |id: &str| {
            let mut m = user("");
            m.role = Role::ToolResult;
            m.tool_use_id = Some(id.into());
            m.is_error = true;
            m
        };
        let messages = vec![
            tool_call(
                "1",
                "Edit",
                &format!(r#"{{"file_path":"{}"}}"#, readme.display()),
            ),
            tool_call("2", "Write", r#"{"file_path":"src/new.rs"}"#),
            tool_call("3", "Edit", r#"{"file_path":"README.md"}"#),
            tool_call("4", "Edit", r#"{"file_path":"failed.rs"}"#),
            tool_err("4"),
            tool_call("5", "Read", r#"{"file_path":"ignored.rs"}"#),
            tool_call("6", "Edit", r#"{"file_path":"../outside.rs"}"#),
        ];
        assert_eq!(
            session_edited_files(&messages, dir.path()),
            vec![PathBuf::from("README.md"), PathBuf::from("src/new.rs")]
        );
    }

    #[test]
    fn shell_commands_name_whole_paths_only() {
        for (command, path, bare, want) in [
            ("cat > style.css <<'E'", "style.css", true, true),
            ("sed -i 's/a/b/' ./style.css", "style.css", true, true),
            ("sed -i s/a/b/ \"style.css\"; ls", "style.css", true, true),
            ("echo x>style.css", "style.css", true, true),
            ("Edited style.css.", "style.css", true, true),
            ("touch my-style.css", "style.css", true, false),
            ("touch style.css.bak", "style.css", true, false),
            ("touch other/style.css", "style.css", true, false),
            ("touch ../style.css", "style.css", true, false),
            ("sed -i s/a/b/ ../src/a.rs", "src/a.rs", false, true),
            ("sed -i s/a/b/ lib-src/a.rs", "src/a.rs", false, false),
            ("ls src/a.rs/b", "src/a.rs", false, false),
        ] {
            assert_eq!(mentions(command, path, bare), want, "{command} / {path}");
        }
    }

    #[test]
    fn a_shell_command_names_its_files_even_when_it_fails_later() {
        let dir = tempfile::tempdir().unwrap();
        let mut call = user("");
        call.role = Role::ToolCall;
        call.tool_name = Some("Bash".into());
        call.tool_use_id = Some("1".into());
        call.tool_payload_json =
            Some(r#"{"command":"cd src && sed -i s/a/b/ a.rs && npm test"}"#.into());
        let mut failed = user("");
        failed.role = Role::ToolResult;
        failed.tool_use_id = Some("1".into());
        failed.is_error = true;
        let paths = [dir.path().join("src/a.rs"), dir.path().join("src/b.rs")];
        assert_eq!(
            named_by_calls(&[call, failed], dir.path(), &paths),
            [true, false]
        );
    }

    #[test]
    fn successful_edits_and_shell_commands_name_their_files() {
        let dir = tempfile::tempdir().unwrap();
        let call = |id: &str, name: &str, payload: &str| {
            let mut m = user("");
            m.role = Role::ToolCall;
            m.tool_name = Some(name.into());
            m.tool_use_id = Some(id.into());
            m.tool_payload_json = Some(payload.into());
            m
        };
        let mut failed = user("");
        failed.role = Role::ToolResult;
        failed.tool_use_id = Some("2".into());
        failed.is_error = true;
        let messages = vec![
            call("1", "Edit", r#"{"file_path":"mine.rs"}"#),
            call("2", "Edit", r#"{"file_path":"failed.rs"}"#),
            call("3", "Read", r#"{"file_path":"read.rs"}"#),
            call("4", "Bash", r#"{"command":"echo x > bash.rs"}"#),
            failed,
        ];
        let paths = [
            dir.path().join("mine.rs"),
            dir.path().join("failed.rs"),
            dir.path().join("read.rs"),
            dir.path().join("bash.rs"),
            dir.path().join("other_session.rs"),
            PathBuf::from("mine.rs"),
        ];
        assert_eq!(
            named_by_calls(&messages, dir.path(), &paths),
            [true, false, false, true, false, true]
        );
    }

    #[test]
    fn apply_patch_and_change_maps_name_their_files() {
        let patch = "*** Begin Patch\n*** Update File: src/a.rs\n@@\n-x\n+y\n\
                     *** Add File: src/new.rs\n+n\n*** Delete File: old.rs\n\
                     *** Update File: before.rs\n*** Move to: after.rs\n*** End Patch";
        let payload = serde_json::json!({ "input": patch }).to_string();
        assert_eq!(
            payload_paths(&payload),
            ["src/a.rs", "src/new.rs", "old.rs", "before.rs", "after.rs"]
        );
        // The command form carries the patch inside an array; a bare patch is not JSON at all.
        let command = serde_json::json!({ "command": ["apply_patch", patch] }).to_string();
        assert_eq!(payload_paths(&command).len(), 5);
        assert_eq!(payload_paths(patch).len(), 5);
        // A git-style diff names both sides of a rename.
        let diff =
            serde_json::json!({ "patch": "diff --git a/old name.rs b/new name.rs\n--- a/x" })
                .to_string();
        assert_eq!(payload_paths(&diff), ["old name.rs", "new name.rs"]);
        // Codex's `changes` map: its keys are the paths.
        let changes = r#"{"changes":{"src/a.rs":{"kind":"update"},"b.rs":{"kind":"add"}}}"#;
        let mut got = payload_paths(changes);
        got.sort();
        assert_eq!(got, ["b.rs", "src/a.rs"]);
        let listed = r#"{"changes":[{"path":"c.rs"},"d.rs"]}"#;
        assert_eq!(payload_paths(listed), ["c.rs", "d.rs"]);
        assert!(payload_paths("{}").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_deleted_file_still_resolves_through_a_linked_folder() {
        let real = tempfile::tempdir().unwrap();
        let holder = tempfile::tempdir().unwrap();
        let link = holder.path().join("link");
        std::os::unix::fs::symlink(real.path(), &link).unwrap();
        std::fs::create_dir_all(real.path().join("src")).unwrap();
        let canon = std::fs::canonicalize(real.path()).unwrap();
        // The file (and a whole folder) is gone, and the path goes through the link.
        for gone in ["src/gone.rs", "removed_dir/deep/gone.rs"] {
            let raw = link.join(gone);
            assert_eq!(
                relative_to_cwd(&raw.to_string_lossy(), &canon, Some(&canon)),
                Some(PathBuf::from(gone)),
                "{gone}"
            );
        }
        // Outside the folder stays outside, deleted or not.
        let outside = holder.path().join("nope/x.rs");
        assert_eq!(
            relative_to_cwd(&outside.to_string_lossy(), &canon, Some(&canon)),
            None
        );
    }

    #[test]
    fn the_session_scope_is_sorted_deduplicated_and_capped() {
        let dir = tempfile::tempdir().unwrap();
        let tracked =
            |names: &[&str]| ReviewScope::Session(names.iter().map(PathBuf::from).collect());
        let got = scoped_files(
            &tracked(&["b.rs", "a.rs", "b.rs", "../x.rs"]),
            &[],
            dir.path(),
        );
        assert_eq!(got, [PathBuf::from("a.rs"), PathBuf::from("b.rs")]);
        // The whole tree, nothing known, and too many files all mean no pathspec.
        assert!(scoped_files(&ReviewScope::WorkingTree, &[], dir.path()).is_empty());
        assert!(scoped_files(&tracked(&[]), &[], dir.path()).is_empty());
        let many: Vec<String> = (0..=MAX_SCOPED_FILES).map(|i| format!("f{i}.rs")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert!(scoped_files(&tracked(&many), &[], dir.path()).is_empty());
        assert_eq!(
            scoped_files(&tracked(&many[..MAX_SCOPED_FILES]), &[], dir.path()).len(),
            MAX_SCOPED_FILES
        );
    }

    #[test]
    fn the_review_message_is_the_reviewers_with_the_tool_tag() {
        let m = guest_message(
            SessionId::new(),
            7,
            ProviderId::Codex,
            "ok".into(),
            &UsageTotals::default(),
            None,
        );
        assert_eq!(m.role, Role::Assistant);
        assert_eq!(m.tool_name.as_deref(), Some(DIFF_REVIEW_TOOL));
        assert_eq!(m.provider_id, Some(ProviderId::Codex));
        assert_eq!(m.seq, 7);
    }

    #[test]
    fn the_last_suggested_prompt_is_split_off_the_review() {
        let (review, prompt) = split_suggested_prompt(
            "Bug in a.rs:3.\n\nVerdict: fix it.\n\n<suggested_prompt>\n  Fix the off-by-one in a.rs.\n</suggested_prompt>\n",
        );
        assert_eq!(review, "Bug in a.rs:3.\n\nVerdict: fix it.");
        assert_eq!(prompt.as_deref(), Some("Fix the off-by-one in a.rs."));
    }

    #[test]
    fn only_the_last_complete_block_counts_and_text_after_it_stays() {
        let raw = "Say <suggested_prompt>a</suggested_prompt> then more.\n<suggested_prompt>b</suggested_prompt>\nPS.";
        let (review, prompt) = split_suggested_prompt(raw);
        assert_eq!(prompt.as_deref(), Some("b"));
        assert_eq!(
            review,
            "Say <suggested_prompt>a</suggested_prompt> then more.\n\nPS."
        );
    }

    #[test]
    fn no_block_an_open_block_or_an_empty_one_gives_no_prompt() {
        assert_eq!(
            split_suggested_prompt("  Looks good.\n"),
            ("Looks good.".to_string(), None)
        );
        let open = "Looks off. <suggested_prompt>never closed";
        assert_eq!(split_suggested_prompt(open), (open.to_string(), None));
        assert_eq!(
            split_suggested_prompt("Fine.\n<suggested_prompt>  \n</suggested_prompt>"),
            ("Fine.".to_string(), None)
        );
        // Closing tag before the opening one is not a block.
        let swapped = "x </suggested_prompt> y <suggested_prompt>";
        assert_eq!(split_suggested_prompt(swapped), (swapped.to_string(), None));
    }

    #[test]
    fn a_reply_that_is_only_the_block_is_kept_whole() {
        let raw = "<suggested_prompt>Do it.</suggested_prompt>";
        assert_eq!(split_suggested_prompt(raw), (raw.to_string(), None));
    }

    #[test]
    fn the_context_block_names_each_reviewer() {
        assert_eq!(guest_review_context(&[]), None);
        let ctx = guest_review_context(&[
            ("Codex".into(), "one".into()),
            ("Grok".into(), "two".into()),
        ])
        .unwrap();
        assert_eq!(
            ctx,
            "<guest_diff_review reviewer=\"Codex\">\none\n</guest_diff_review>\n<guest_diff_review reviewer=\"Grok\">\ntwo\n</guest_diff_review>"
        );
    }
}
