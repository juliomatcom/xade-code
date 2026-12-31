//! Routes `ManagerCmd`s to session actors; owns the map of live sessions.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use time::OffsetDateTime;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use uuid::Uuid;
use xade_core::computer::{is_computer_tool, stored_input, stored_output};
use xade_core::{
    assign_team_handles, cache_expired, extract_broadcasts, extract_land_tags, panic_message,
    parse_memory_slash_cmd, parse_user_target, resolve_style, resolve_targets, role_snapshot,
    route_broadcast, AgentProvider, Delivery, Effort, ImportedSession, McpSpec, MemberRole,
    MemorySlashCmd, Message, MultiMemberSpec, MultiSession, MultiSessionId, ProviderId, Role,
    Route, SavedTeam, Session, SessionId, SessionOrigin, SessionStatus, SpawnConfig,
    TargetResolution, TeamId, TeamMessage, TeamMessageKind, TeamSetup, TeamStyle, UsageTotals,
    WorkspaceId, LEAD_ROLE,
};
use xade_store::{throwaway, LoadedMultiSession, StoreError, StoreReader, WriteOp, WriterHandle};

mod scheduler;

use crate::fork::{ForkJob, RefreshJob};
use crate::handoff;
use crate::instructions::{self, Fixed, Top};
use crate::memory::{Memory, MemorySource, Place, TeamRef};
use crate::multi::{
    batch_from_lead, is_landing, land_busy_text, land_conflict_text, land_error_text,
    land_no_worktree_text, team_preamble, wave_snapshot, LandRequest, LandingHold, Landings,
    MemberSignal, MemberSnapshot, PendingBroadcast, PendingDispatch, PendingUserMsg, RefreshState,
    TeamMember, TeamState,
};
use crate::review::{
    guest_message, split_suggested_prompt, AskJob, GuestReview, ReviewDone, ReviewJob,
};
use crate::session_actor::{Actor, ActorCmd, Released, ScheduledSignal};
use crate::shell_proxy::ShellRuntime;
use crate::team::{TeamStore, TeamStoreError};
use crate::throwaway::Throwaways;
use crate::transcript::{transcript, transcript_sections};
use crate::{flush, AppEvent, AppEventKind, HandoffNote, ManagerCmd, ReviewScope};

pub struct SessionManager {
    providers: Vec<Arc<dyn AgentProvider>>,
    /// The `xade` executable for the built-in tools MCP server, captured once at startup.
    tools_exe: Option<PathBuf>,
    writer: WriterHandle,
    reader: StoreReader,
    events: UnboundedSender<AppEvent>,
    live: HashMap<SessionId, LiveActor>,
    /// Opened sessions whose provider process starts on their first `Send`.
    dormant: HashMap<SessionId, Dormant>,
    /// Open multi-session teams.
    teams: HashMap<MultiSessionId, TeamState>,
    /// Fast lookup from member `SessionId` to its owning `MultiSessionId`.
    member_to_team: HashMap<SessionId, MultiSessionId>,
    /// Member actors currently shutting down after `CloseMulti`; awaited if reopened quickly.
    closing_members: HashMap<SessionId, UnboundedSender<ActorCmd>>,
    /// Monotonic generation stamped onto every opened/created `TeamState` so stale signals from
    /// closing actors can never poison a newly reopened instance.
    next_team_gen: u64,
    /// Signals sent from multi-session member actors back into this manager loop.
    team_tx: UnboundedSender<MemberSignal>,
    tasks: Vec<JoinHandle<()>>,
    /// Parsed histories coming back from the blocking import tasks.
    import_tx: UnboundedSender<Vec<(ProviderId, Vec<ImportedSession>)>>,
    /// Providers whose history is being read; one scan per provider at a time.
    importing: HashSet<ProviderId>,
    /// Providers asked to import again while they were: they run once more after.
    import_again: HashSet<ProviderId>,
    /// Where fork hand-off files live; `None` when no safe folder exists (hand-offs go inline).
    forks_dir: Option<PathBuf>,
    /// Snapshot turns' provider conversations that may still exist; imports skip them.
    throwaways: Throwaways,
    /// Set to true on shutdown so a running fork snapshot stops and cleans up.
    fork_cancel: watch::Sender<bool>,
    /// Diff reviews running, by the session they review; an entry stays until its task reports.
    reviews: HashMap<SessionId, ActiveReview>,
    /// Where review tasks report back to the manager loop.
    review_tx: UnboundedSender<ReviewDone>,
    next_review_run: u64,
    /// See `ManagerCmd::SetPreamble`.
    preamble: Option<String>,
    /// See `ManagerCmd::SetChecksPrompt`.
    checks_prompt: Option<String>,
    /// Whether new sessions and teams start with checks on; see `SetChecksByDefault`.
    checks_by_default: bool,
    /// See `ManagerCmd::SetMaxBroadcastHops`; `None` is no limit.
    max_broadcast_hops: Option<u32>,
    /// Whether directed broadcasts may steer a working teammate (see `SetTeamSteer`).
    team_steer: bool,
    /// Shared memory; `None` when the manager was given no folder for it.
    memory: Option<Memory>,
    /// Where each opened or created session works, for its `/remember` and `/forget`.
    places: HashMap<SessionId, Place>,
    /// Saved teams, kept beside the memory folder; `None` without one.
    teams_on_disk: Option<TeamStore>,
    /// The scheduled tasks and their timer; `None` without a schedules file.
    scheduler: Option<scheduler::Scheduler>,
    /// Where scheduled sessions report their first turn.
    scheduled_tx: UnboundedSender<ScheduledSignal>,
    /// Scheduled runs still going, by their session.
    active_runs: HashMap<SessionId, scheduler::ActiveScheduledRun>,
    /// Monotonic id for manager-spawned lazy context refresh runs.
    next_refresh_run: u64,
    /// `<data dir>/worktrees`, where Builder worktrees are created; `None` without a data folder.
    worktrees_dir: Option<PathBuf>,
    /// Worktree git tasks running off the manager loop.
    worktree_tx: UnboundedSender<WorktreeDone>,
    pending_worktrees: HashMap<u64, PendingWorktree>,
    next_worktree_job: u64,
    /// Commands for a session whose CLI wake waits for its missing worktree folder.
    pending_wake_cmds: HashMap<SessionId, VecDeque<ActorCmd>>,
    /// Builders whose worktree is being landed right now; each `LandingHold` removes its own.
    landings: Landings,
    /// Builders whose worktree folder is being removed right now.
    pending_removals: HashSet<SessionId>,
    /// The one shared loopback shell-proxy receiver and per-session wiring.
    shell_runtime: Arc<ShellRuntime>,
}

/// Most steers one member may emit during a single turn before they are held as normal broadcasts.
const MAX_TURN_STEERS: u32 = 50;

/// Team feed message ids still waiting to be delivered: held broadcasts with a live target and
/// every live member's queued broadcasts and user prompts, unique in encounter order.
fn pending_message_ids(team: &TeamState) -> Vec<Uuid> {
    let lead = team.multi.leader();
    let is_lead = |m: &TeamMember| lead.is_some_and(|lead| lead.eq_ignore_ascii_case(&m.handle));
    let mut ids = Vec::new();
    let mut push = |id: Uuid| {
        if !ids.contains(&id) {
            ids.push(id);
        }
    };
    for sender in &team.members {
        for b in &sender.held {
            if b.notice {
                continue;
            }
            let has_live_target = team.members.iter().any(|m| {
                m.session_id != sender.session_id
                    && !matches!(m.status, SessionStatus::Closed)
                    && (!matches!(m.status, SessionStatus::Error(_)) || is_lead(m))
                    && (b.targets.is_empty() || b.targets.contains(&m.handle))
            });
            if has_live_target {
                push(b.team_message_id);
            }
        }
    }
    for m in &team.members {
        if matches!(m.status, SessionStatus::Closed)
            || (matches!(m.status, SessionStatus::Error(_)) && !is_lead(m))
        {
            continue;
        }
        for b in &m.queued_broadcasts {
            if !b.notice {
                push(b.team_message_id);
            }
        }
        if !matches!(m.status, SessionStatus::Error(_)) {
            for u in &m.queued_user {
                push(u.team_message_id);
            }
        }
    }
    ids
}

/// The hand-off for member `idx` when it has no provider conversation yet: its own messages, and
/// for later members the seeded history of a promoted chat from member 0.
fn member_handoff(
    members: &[(Session, Vec<Message>)],
    idx: usize,
    multi_created_at: OffsetDateTime,
) -> Option<String> {
    let (session, messages) = members.get(idx)?;
    if session.provider_session_id.is_some() {
        return None;
    }
    let own_label = session
        .agent_handle
        .as_deref()
        .filter(|handle| !handle.is_empty())
        .map(|handle| format!("@{handle}"))
        .unwrap_or_else(|| "assistant".into());
    let history = if idx == 0 {
        transcript_sections(&[(messages.as_slice(), &own_label)])
    } else {
        let seeded: Vec<Message> = members
            .first()
            .map(|(_, msgs)| {
                msgs.iter()
                    .filter(|m| m.created_at <= multi_created_at)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let member0_label = members
            .first()
            .and_then(|(session, _)| session.agent_handle.as_deref())
            .filter(|handle| !handle.is_empty())
            .map(|handle| format!("@{handle}"))
            .unwrap_or_else(|| "assistant".into());
        transcript_sections(&[
            (seeded.as_slice(), &member0_label),
            (messages.as_slice(), &own_label),
        ])
    };
    (!history.is_empty()).then_some(history)
}

/// Whether an `Idle` member's lazy context refresh guards and triggers all pass.
fn refresh_needed(member: &TeamMember, dir_ready: bool, now: OffsetDateTime) -> bool {
    if !dir_ready
        || member.refresh_failed
        || member.provider_id == ProviderId::Copilot
        || member.context_tokens_used < 50_000
    {
        return false;
    }
    if member.provider_session_id.is_none()
        || member.context_window_max == 0
        || member.background > 0
    {
        return false;
    }
    let high_fill =
        u128::from(member.context_tokens_used) * 100 >= u128::from(member.context_window_max) * 70;
    let expired_heavy = member
        .last_active
        .is_some_and(|last_active| cache_expired(last_active, now));
    high_fill || expired_heavy
}

fn apply_member_snapshot(member: &mut TeamMember, snapshot: MemberSnapshot) {
    member.provider_session_id = snapshot.provider_session_id;
    member.context_tokens_used = snapshot.usage.context_tokens_used;
    member.context_window_max = snapshot.usage.context_window_max;
    member.background = snapshot.background;
}

/// `(handle, worktree folder)` in roster order for the sessions that have a worktree.
fn session_worktrees<'a>(sessions: impl IntoIterator<Item = &'a Session>) -> Vec<(String, String)> {
    sessions
        .into_iter()
        .filter_map(|session| {
            let handle = session.agent_handle.clone()?;
            let path = session.worktree_path.as_ref()?;
            Some((handle, path.display().to_string()))
        })
        .collect()
}

/// First 8 characters of a chat id, naming its worktrees folder.
fn chat_worktree_dir(multi_id: MultiSessionId) -> String {
    multi_id.0.to_string().chars().take(8).collect()
}

/// Creates the worktree at `root` and answers its working folder for `main`.
async fn create_worktree_at(main: &Path, root: &Path) -> Result<PathBuf, String> {
    crate::worktree::create(main, root)
        .await
        .map_err(|e| e.to_string())?;
    let working = match crate::worktree::working_dir(root, main).await {
        // A workspace folder holding only ignored files is not in the worktree.
        Ok(dir) => std::fs::create_dir_all(&dir)
            .map(|()| dir)
            .map_err(|e| e.to_string()),
        Err(e) => Err(e.to_string()),
    };
    if working.is_err() {
        let _ = crate::worktree::remove(main, root).await;
    }
    working
}

/// Makes sure a Builder's worktree folder exists, recreating it at the same path when it is one
/// of this app's own worktrees. Shared by CLI wake and the start of a Builder's turn.
pub(crate) async fn ensure_worktree(
    main: &Path,
    working: &Path,
    root: Option<&Path>,
) -> Result<(), String> {
    if working.exists() {
        return Ok(());
    }
    let Some(root) = root else {
        return Err("its folder is missing and is not in Xade Code's data folder".into());
    };
    crate::worktree::ensure_root(main, root, working)
        .await
        .map_err(|e| e.to_string())?;
    if !working.exists() {
        return Err(format!(
            "could not recreate the worktree at {}",
            working.display()
        ));
    }
    Ok(())
}

fn any_landing(landings: &Landings) -> bool {
    !landings
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_empty()
}

async fn stop_actor(tx: Option<UnboundedSender<ActorCmd>>) -> (bool, bool) {
    let Some(tx) = tx else {
        return (false, false);
    };
    let (reply_tx, reply_rx) = oneshot::channel();
    if tx.send(ActorCmd::Release(reply_tx)).is_err() {
        return (false, true);
    }
    match reply_rx.await {
        Ok(Released::Busy) => (true, false),
        Ok(Released::Stored) | Ok(Released::Unstored(_)) | Err(_) => (false, true),
    }
}

async fn remove_worktree_outcome(main: &Path, root: &Path) -> (bool, Option<String>) {
    match crate::worktree::remove(main, root).await {
        Ok(()) => (true, None),
        Err(crate::worktree::WorktreeError::Unlanded(_)) => {
            (false, Some("work not landed".to_string()))
        }
        Err(e) => (false, Some(e.to_string())),
    }
}

async fn remove_orphan_outcome(root: &Path) -> (bool, Option<String>) {
    match crate::worktree::remove_orphan(root).await {
        Ok(()) => (true, None),
        Err(crate::worktree::WorktreeError::Unlanded(_)) => {
            (false, Some("work not landed".to_string()))
        }
        Err(e) => (false, Some(e.to_string())),
    }
}

async fn scan_clean_worktrees(
    base: PathBuf,
    reader: StoreReader,
    open: Vec<OpenCleanSession>,
) -> WorktreeJobResult {
    // Without the saved chats, a live one could be taken for an orphan.
    let sessions = match reader.worktree_sessions().await {
        Ok(sessions) => sessions,
        Err(e) => {
            return WorktreeJobResult::Cleaned {
                removed: 0,
                kept: vec![(base, format!("could not read the saved chats: {e}"))],
                finished: Vec::new(),
            }
        }
    };
    let mut known_roots: HashMap<PathBuf, (SessionId, PathBuf)> = HashMap::new();
    for session in sessions {
        if let Some(working) = &session.worktree_path {
            if let Some(root) = worktree_root(Some(&base), working) {
                known_roots.insert(root, (session.id, working.clone()));
            }
        }
    }
    let mut open_by_id: HashMap<SessionId, OpenCleanSession> =
        open.into_iter().map(|o| (o.session_id, o)).collect();
    for info in open_by_id.values() {
        known_roots
            .entry(info.root.clone())
            .or_insert((info.session_id, info.working.clone()));
    }
    for (root, (sid, working)) in &known_roots {
        if let Some(info) = open_by_id.get_mut(sid) {
            info.root.clone_from(root);
            info.working.clone_from(working);
        }
    }
    let mut removed = 0usize;
    let mut kept: Vec<(PathBuf, String)> = Vec::new();
    let mut finished: Vec<CleanFinished> = Vec::new();
    let entries = |dir: &Path| -> Vec<std::fs::DirEntry> {
        let Ok(read) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut list: Vec<_> = read.filter_map(Result::ok).collect();
        list.sort_by_key(|e| e.file_name());
        list
    };
    for chat in entries(&base) {
        let chat_path = chat.path();
        let Ok(meta) = std::fs::symlink_metadata(&chat_path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            continue;
        }
        for entry in entries(&chat_path) {
            let root = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&root) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                continue;
            }
            let known = known_roots.get(&root).cloned();
            if let Some((sid, working)) = &known {
                if let Some(info) = open_by_id.get(sid) {
                    if let Some(reason) = &info.busy {
                        kept.push((info.working.clone(), reason.clone()));
                        continue;
                    }
                    let (busy, released) = stop_actor(info.tx.clone()).await;
                    if busy {
                        kept.push((info.working.clone(), "in use".to_string()));
                        finished.push(CleanFinished {
                            session_id: *sid,
                            released: false,
                            busy: true,
                        });
                        continue;
                    }
                    let (ok, reason) = remove_worktree_outcome(&info.main_cwd, &info.root).await;
                    if ok {
                        removed += 1;
                    } else {
                        kept.push((
                            info.working.clone(),
                            reason.unwrap_or_else(|| "could not remove".to_string()),
                        ));
                    }
                    finished.push(CleanFinished {
                        session_id: *sid,
                        released,
                        busy: false,
                    });
                    continue;
                }
                let (ok, reason) = remove_orphan_outcome(&root).await;
                if ok {
                    removed += 1;
                } else {
                    kept.push((
                        working.clone(),
                        reason.unwrap_or_else(|| "could not remove".to_string()),
                    ));
                }
            } else {
                let (ok, reason) = remove_orphan_outcome(&root).await;
                if ok {
                    removed += 1;
                } else {
                    kept.push((
                        root.clone(),
                        reason.unwrap_or_else(|| "could not remove".to_string()),
                    ));
                }
            }
        }
        let _ = std::fs::remove_dir(&chat_path);
    }
    WorktreeJobResult::Cleaned {
        removed,
        kept,
        finished,
    }
}

/// Creates all Builder worktrees or none: a failure removes the ones already made.
async fn create_builder_worktrees(
    main: PathBuf,
    chat_dir: PathBuf,
    items: Vec<(SessionId, String)>,
) -> WorktreeJobResult {
    let mut paths = HashMap::new();
    let mut roots = Vec::new();
    for (sid, handle) in items {
        let root = chat_dir.join(&handle);
        match create_worktree_at(&main, &root).await {
            Ok(dir) => {
                roots.push(root);
                paths.insert(sid, dir);
            }
            Err(e) => {
                for root in roots {
                    if let Err(remove) = crate::worktree::remove(&main, &root).await {
                        tracing::warn!(error = %remove, path = %root.display(), "worktree cleanup failed");
                    }
                }
                return WorktreeJobResult::Failed(e);
            }
        }
    }
    WorktreeJobResult::Created(paths)
}

/// The worktree root of a Builder's working folder, which may be a subfolder of it:
/// `<worktrees_dir>/<chat>/<handle>`. `None` for a folder that is not one of this app's own, such
/// as one from a backup made on another computer.
fn worktree_root(worktrees_dir: Option<&Path>, working: &Path) -> Option<PathBuf> {
    let dir = worktrees_dir?;
    let mut parts = working.strip_prefix(dir).ok()?.components();
    let (Some(Component::Normal(chat)), Some(Component::Normal(handle))) =
        (parts.next(), parts.next())
    else {
        return None;
    };
    parts
        .all(|part| matches!(part, Component::Normal(_)))
        .then(|| dir.join(chat).join(handle))
}

/// `(session, handle)` of the members whose role is exactly Builder.
fn builders<'a>(
    sessions: impl IntoIterator<Item = &'a Session>,
    roles: &[MemberRole],
) -> Vec<(SessionId, String)> {
    sessions
        .into_iter()
        .filter_map(|session| {
            let handle = session.agent_handle.as_ref()?;
            roles
                .iter()
                .any(|r| r.handle == *handle && r.role == "Builder")
                .then(|| (session.id, handle.clone()))
        })
        .collect()
}

/// Removes a deleted chat's worktree, or says why it stays.
async fn remove_deleted_worktree(main: &Path, root: &Path) -> Option<String> {
    let path = root.display();
    match crate::worktree::remove(main, root).await {
        Ok(()) => None,
        Err(crate::worktree::WorktreeError::Unlanded(_)) => Some(format!(
            "Kept the Builder's worktree at {path} because it has unlanded work"
        )),
        Err(e) => Some(format!(
            "Could not remove the Builder's worktree at {path}: {e}"
        )),
    }
}

/// A live session actor's command channel and mirrored status watch.
struct LiveActor {
    tx: UnboundedSender<ActorCmd>,
    status: watch::Receiver<SessionStatus>,
}

/// A running diff review: which one (`run`), by whom, and how to stop it.
struct ActiveReview {
    run: u64,
    cancel: watch::Sender<bool>,
}

/// An opened session with no provider process yet: resuming one is how the CLI touches the
/// transcript, so it waits for the user to send something.
struct Dormant {
    session: Session,
    /// Where the provider works: the Builder's worktree folder or the main folder.
    cwd: std::path::PathBuf,
    /// The main workspace folder, for Shared Memory and team rules.
    main_cwd: std::path::PathBuf,
    provider: Arc<dyn AgentProvider>,
    next_seq: i64,
    /// Set while the provider has not stored a session id yet (a fork's history or a team member's
    /// history), or after a provider change.
    handoff: Option<String>,
    /// Set after a change back to a provider: the whole history, if its conversation is gone.
    restart_history: Option<String>,
    /// A session with no row yet: one nobody wrote in changed provider.
    unstored: bool,
    /// Team rules and roster for a team member's top instructions.
    team_rules: Option<String>,
    computer_use: Option<McpSpec>,
    /// Set for members of a multi-session so waking attaches coordinator signals + generation.
    team: Option<(UnboundedSender<MemberSignal>, u64)>,
    /// Diff reviews stored while it was dormant, `(reviewer name, text)`: given to the provider
    /// with the first prompt after waking.
    guest_reviews: Vec<(String, String)>,
}

/// What a session about to wake owes its provider.
#[derive(Default)]
struct PendingHandoff {
    handoff: Option<String>,
    restart_history: Option<String>,
    /// Set only after a provider change.
    note: Option<HandoffNote>,
}

struct WorktreeDone {
    job: u64,
    result: WorktreeJobResult,
}

enum WorktreeJobResult {
    /// All Builders created, else the task removed them and returned `Failed`.
    Created(HashMap<SessionId, PathBuf>),
    Failed(String),
    /// One answer per Builder that had a missing folder on reopen.
    Reopened(HashMap<SessionId, Result<PathBuf, String>>),
    /// A missing folder before waking a dormant session's CLI.
    Ensured(Result<(), String>),
    Removed {
        session_id: SessionId,
        path: PathBuf,
        removed: bool,
        reason: Option<String>,
        busy: bool,
        released: bool,
    },
    Cleaned {
        removed: usize,
        kept: Vec<(PathBuf, String)>,
        finished: Vec<CleanFinished>,
    },
}

struct CleanFinished {
    session_id: SessionId,
    released: bool,
    busy: bool,
}

struct OpenCleanSession {
    session_id: SessionId,
    working: PathBuf,
    root: PathBuf,
    main_cwd: PathBuf,
    busy: Option<String>,
    tx: Option<UnboundedSender<ActorCmd>>,
}

enum WakeOutcome {
    Ready,
    Pending,
    Failed,
}

struct CreateMultiPrep {
    workspace_id: WorkspaceId,
    cwd: PathBuf,
    multi: MultiSession,
    sessions: Vec<Session>,
    team_members: Vec<TeamMember>,
    providers: Vec<Arc<dyn AgentProvider>>,
    saved_team: Option<TeamRef>,
    roles: Vec<MemberRole>,
    style: Option<TeamStyle>,
    scratchpad: Option<PathBuf>,
    inline_instructions: Option<String>,
}

struct PromoteMultiPrep {
    source_session_id: SessionId,
    workspace_id: WorkspaceId,
    cwd: PathBuf,
    multi: MultiSession,
    member_pairs: Vec<(Session, Vec<Message>)>,
    team_members: Vec<TeamMember>,
    providers: Vec<Arc<dyn AgentProvider>>,
    saved_team: Option<TeamRef>,
    roles: Vec<MemberRole>,
    style: Option<TeamStyle>,
    scratchpad: Option<PathBuf>,
    team_messages: Vec<TeamMessage>,
    inline_instructions: Option<String>,
}

struct OpenMultiPrep {
    multi_id: MultiSessionId,
    loaded: LoadedMultiSession,
    cwd: PathBuf,
    next_team_seq: i64,
    saved_team: Option<TeamRef>,
}

enum PendingWorktree {
    CreateMulti(CreateMultiPrep),
    PromoteMulti(PromoteMultiPrep),
    OpenMulti(OpenMultiPrep),
    Wake {
        id: SessionId,
        dormant: Box<Dormant>,
    },
    Remove {
        session_id: SessionId,
    },
    Clean {
        pending_open: Vec<SessionId>,
    },
}

impl SessionManager {
    /// The built-in tools server for a session, when the provider supports it and startup
    /// captured an executable path.
    fn tools_spec(&self, provider: &Arc<dyn AgentProvider>, cwd: &Path) -> Option<McpSpec> {
        let exe = self.tools_exe.as_ref()?;
        if !provider.supports_tools() {
            return None;
        }
        Some(McpSpec {
            name: xade_core::TOOLS_MCP_SERVER_NAME.to_string(),
            command: exe.clone(),
            args: vec![
                xade_core::MCP_TOOLS_FLAG.to_string(),
                cwd.to_string_lossy().into_owned(),
            ],
            env: Vec::new(),
        })
    }

    fn emit_shell_status_for_dormant(&self, id: SessionId, provider: ProviderId) {
        if self.live.get(&id).is_some_and(|a| !a.tx.is_closed()) {
            return;
        }
        let status = self.shell_runtime.status_for(provider);
        self.emit(Some(id), AppEventKind::ShellProxyStatus(status));
    }

    /// Spawns the manager task; call inside a tokio runtime.
    pub fn start(
        providers: Vec<Arc<dyn AgentProvider>>,
        writer: WriterHandle,
        reader: StoreReader,
    ) -> (UnboundedSender<ManagerCmd>, UnboundedReceiver<AppEvent>) {
        Self::start_with(
            providers,
            writer,
            reader,
            handoff::default_dir(),
            None,
            None,
            None,
        )
    }

    /// Like `start`, with fork hand-off files in `forks_dir` instead of the temp folder.
    pub fn start_in(
        providers: Vec<Arc<dyn AgentProvider>>,
        writer: WriterHandle,
        reader: StoreReader,
        forks_dir: PathBuf,
    ) -> (UnboundedSender<ManagerCmd>, UnboundedReceiver<AppEvent>) {
        Self::start_with(providers, writer, reader, Some(forks_dir), None, None, None)
    }

    /// Like `start`, with shared memory kept in `memory_dir` and scheduled tasks in the file
    /// `schedules_path` (`None`: no scheduling).
    pub fn start_with_memory(
        providers: Vec<Arc<dyn AgentProvider>>,
        writer: WriterHandle,
        reader: StoreReader,
        memory_dir: PathBuf,
        schedules_path: Option<PathBuf>,
        tools_exe: Option<PathBuf>,
    ) -> (UnboundedSender<ManagerCmd>, UnboundedReceiver<AppEvent>) {
        Self::start_with(
            providers,
            writer,
            reader,
            handoff::default_dir(),
            Some(memory_dir),
            schedules_path,
            tools_exe,
        )
    }

    /// Everything chosen by the caller. Without `forks_dir` fork hand-offs go inline; without
    /// `memory_dir` there is no shared memory; without `schedules_path` nothing is scheduled.
    /// Without `tools_exe` the built-in tools MCP server is not attached.
    pub fn start_with(
        providers: Vec<Arc<dyn AgentProvider>>,
        writer: WriterHandle,
        reader: StoreReader,
        forks_dir: Option<PathBuf>,
        memory_dir: Option<PathBuf>,
        schedules_path: Option<PathBuf>,
        tools_exe: Option<PathBuf>,
    ) -> (UnboundedSender<ManagerCmd>, UnboundedReceiver<AppEvent>) {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (events, event_rx) = mpsc::unbounded_channel();
        let (import_tx, import_rx) = mpsc::unbounded_channel();
        let (team_tx, team_rx) = mpsc::unbounded_channel();
        let (review_tx, review_rx) = mpsc::unbounded_channel();
        let (scheduled_tx, scheduled_rx) = mpsc::unbounded_channel();
        let (worktree_tx, worktree_rx) = mpsc::unbounded_channel();
        let worktrees_dir = memory_dir
            .as_ref()
            .and_then(|m| m.parent())
            .map(|d| d.join("worktrees"));
        let supervisor_events = events.clone();
        let shell_runtime = Arc::new(ShellRuntime::new(tools_exe.as_deref()));
        // Snapshot conversations an earlier run left: hidden from imports until deleted.
        let leftovers = forks_dir.as_deref().map(handoff::read_markers);
        let throwaways = Throwaways::default();
        if let Some(found) = &leftovers {
            let mut set = throwaways.lock().unwrap_or_else(PoisonError::into_inner);
            set.extend(found.iter().map(|l| l.psid.clone()));
        }
        tokio::spawn(sweep(
            providers.clone(),
            leftovers.unwrap_or_default(),
            throwaways.clone(),
        ));
        let manager = SessionManager {
            providers,
            tools_exe,
            writer,
            reader,
            events,
            live: HashMap::new(),
            dormant: HashMap::new(),
            teams: HashMap::new(),
            member_to_team: HashMap::new(),
            closing_members: HashMap::new(),
            next_team_gen: 1,
            team_tx,
            tasks: Vec::new(),
            import_tx,
            importing: HashSet::new(),
            import_again: HashSet::new(),
            forks_dir,
            throwaways,
            fork_cancel: watch::channel(false).0,
            reviews: HashMap::new(),
            review_tx,
            next_review_run: 1,
            preamble: None,
            checks_prompt: None,
            checks_by_default: true,
            max_broadcast_hops: None,
            team_steer: false,
            teams_on_disk: memory_dir.clone().map(TeamStore::beside),
            memory: memory_dir.map(Memory::new),
            places: HashMap::new(),
            scheduler: None,
            scheduled_tx,
            active_runs: HashMap::new(),
            next_refresh_run: 1,
            worktrees_dir,
            worktree_tx,
            pending_worktrees: HashMap::new(),
            next_worktree_job: 1,
            pending_wake_cmds: HashMap::new(),
            landings: Landings::default(),
            pending_removals: HashSet::new(),
            shell_runtime,
        };
        let task = tokio::spawn(manager.run(
            cmd_rx,
            import_rx,
            team_rx,
            review_rx,
            scheduled_rx,
            worktree_rx,
            schedules_path,
        ));
        tokio::spawn(supervise(
            task,
            "The session manager",
            None,
            supervisor_events,
            None,
        ));
        (cmd_tx, event_rx)
    }

    #[allow(clippy::too_many_arguments)]
    async fn run(
        mut self,
        mut rx: UnboundedReceiver<ManagerCmd>,
        mut imports: UnboundedReceiver<Vec<(ProviderId, Vec<ImportedSession>)>>,
        mut team_signals: UnboundedReceiver<MemberSignal>,
        mut review_done: UnboundedReceiver<ReviewDone>,
        mut scheduled: UnboundedReceiver<ScheduledSignal>,
        mut worktree_done: UnboundedReceiver<WorktreeDone>,
        schedules_path: Option<PathBuf>,
    ) {
        if let Some(path) = schedules_path {
            self.start_scheduler(path).await;
        }
        loop {
            let wake = self.scheduler_wake();
            let cmd = tokio::select! {
                cmd = rx.recv() => match cmd {
                    Some(c) => c,
                    None => break,
                },
                // `self` holds senders for both channels, so neither yields `None`.
                Some(batches) = imports.recv() => {
                    self.apply_import(batches).await;
                    continue;
                }
                Some(sig) = team_signals.recv() => {
                    self.on_member_signal(sig).await;
                    self.sync_pending_messages();
                    continue;
                }
                Some(done) = review_done.recv() => {
                    self.finish_review(done).await;
                    continue;
                }
                Some(sig) = scheduled.recv() => {
                    self.on_scheduled_signal(sig).await;
                    continue;
                }
                Some(done) = worktree_done.recv() => {
                    self.on_worktree_done(done).await;
                    continue;
                }
                () = async {
                    match wake {
                        Some(after) => tokio::time::sleep(after).await,
                        None => std::future::pending().await,
                    }
                } => {
                    self.scheduler_tick().await;
                    continue;
                }
            };
            match cmd {
                ManagerCmd::Create {
                    workspace_id,
                    cwd,
                    provider,
                    model_id,
                    effort,
                    auto_mode,
                } => {
                    let now = OffsetDateTime::now_utc();
                    let session = Session {
                        id: SessionId::new(),
                        workspace_id,
                        provider_id: provider,
                        provider_session_id: None,
                        origin: SessionOrigin::Xade,
                        title: String::new(),
                        preview_snippet: String::new(),
                        sent_model_id: String::new(),
                        sent_effort: effort,
                        model_id,
                        effort,
                        auto_mode,
                        checks_enabled: self.checks_by_default,
                        checks_announced: true,
                        instructed_session: None,
                        usage: UsageTotals::default(),
                        created_at: now,
                        updated_at: now,
                        multi_session_id: None,
                        agent_handle: None,
                        schedule_status: None,
                        archived: false,
                        worktree_path: None,
                        worktree_landed_at: None,
                    };
                    self.create(session, cwd).await;
                }
                ManagerCmd::Open { session_id } => self.open(session_id).await,
                ManagerCmd::Send {
                    session_id,
                    text,
                    message_id,
                    delivery,
                    context,
                } => {
                    if self.member_to_team.contains_key(&session_id) {
                        self.emit(
                            Some(session_id),
                            AppEventKind::Error(
                                "Send messages to a multi-session via SendMulti.".into(),
                            ),
                        );
                        continue;
                    }
                    if let Some(cmd) = self.memory_command(&text) {
                        match self.places.get(&session_id).cloned() {
                            Some(place) => {
                                self.run_memory_command(Some(session_id), None, place, cmd)
                                    .await
                            }
                            None => self.emit(
                                Some(session_id),
                                AppEventKind::Error("session is not running".into()),
                            ),
                        }
                        continue;
                    }
                    self.forward(
                        session_id,
                        ActorCmd::Send(text, delivery, context, message_id),
                    )
                    .await;
                }
                ManagerCmd::RewindSession {
                    session_id,
                    from_message_id,
                } => self.rewind_session(session_id, from_message_id).await,
                ManagerCmd::SwitchProvider {
                    session_id,
                    provider,
                    model_id,
                    effort,
                } => {
                    if let Err(error) = self
                        .switch_provider(session_id, provider, model_id, effort)
                        .await
                    {
                        let kind = AppEventKind::ProviderSwitchFailed { session_id, error };
                        self.emit(Some(session_id), kind);
                    }
                }
                ManagerCmd::Interrupt { session_id } => {
                    let mut should_forward = true;
                    let mut cancelled_refresh = false;
                    if let Some(&multi_id) = self.member_to_team.get(&session_id) {
                        if let Some(team) = self.teams.get_mut(&multi_id) {
                            if let Some(m) = team.member_mut(session_id) {
                                m.queued_user.clear();
                                m.queued_broadcasts.clear();
                                m.held.clear();
                                m.pending_lands.clear();
                                m.awaiting_lead_report = false;
                                m.interrupt_epoch += 1;
                                if let Some(refresh) = m.refresh.take() {
                                    let _ = refresh.cancel.send(true);
                                    m.status = SessionStatus::Idle;
                                    m.suppress_broadcasts = false;
                                    cancelled_refresh = true;
                                    should_forward = false;
                                } else {
                                    let busy = matches!(
                                        m.status,
                                        SessionStatus::Streaming | SessionStatus::NeedsApproval
                                    );
                                    m.suppress_broadcasts = busy;
                                    should_forward = busy
                                        && self
                                            .live
                                            .get(&session_id)
                                            .is_some_and(|a| !a.tx.is_closed());
                                }
                            }
                        }
                    }
                    if cancelled_refresh {
                        self.emit(Some(session_id), AppEventKind::Status(SessionStatus::Idle));
                    }
                    if should_forward {
                        self.forward(session_id, ActorCmd::Interrupt).await;
                    }
                }
                ManagerCmd::RespondPermission {
                    session_id,
                    request_id,
                    allow,
                    enable_auto,
                    updated_input,
                } => {
                    self.forward(
                        session_id,
                        ActorCmd::Respond {
                            request_id: request_id.clone(),
                            allow,
                            enable_auto,
                            updated_input,
                        },
                    )
                    .await;
                    self.emit(
                        Some(session_id),
                        AppEventKind::PermissionResolved {
                            request_id,
                            auto_enabled: allow && enable_auto,
                        },
                    );
                }
                ManagerCmd::SetAutoMode { session_id, on } => {
                    self.forward(session_id, ActorCmd::SetAutoMode(on)).await;
                    self.emit(Some(session_id), AppEventKind::AutoModeChanged { on });
                }
                ManagerCmd::SetChecksEnabled { session_id, on } => {
                    self.forward(session_id, ActorCmd::SetChecksEnabled(on))
                        .await;
                }
                ManagerCmd::RunChecks { session_id } => {
                    self.forward(session_id, ActorCmd::RunChecks).await;
                }
                ManagerCmd::SetComputerUse { session_id, spec } => {
                    self.forward(session_id, ActorCmd::SetComputerUse(spec))
                        .await;
                }
                ManagerCmd::SetModel {
                    session_id,
                    model_id,
                } => self.forward(session_id, ActorCmd::SetModel(model_id)).await,
                ManagerCmd::SetEffort { session_id, effort } => {
                    self.forward(session_id, ActorCmd::SetEffort(effort)).await;
                }
                ManagerCmd::Rename { session_id, title } => {
                    if self.member_to_team.contains_key(&session_id) {
                        continue;
                    }
                    let title = title.trim().to_string();
                    if !title.is_empty() {
                        self.forward(session_id, ActorCmd::Rename(title)).await;
                    }
                }
                ManagerCmd::Close { session_id } => {
                    if self.member_to_team.contains_key(&session_id) {
                        continue;
                    }
                    self.pending_wake_cmds.remove(&session_id);
                    if self.dormant.remove(&session_id).is_some() {
                        self.emit(
                            Some(session_id),
                            AppEventKind::Status(SessionStatus::Closed),
                        );
                    }
                    self.close_live(session_id);
                }
                ManagerCmd::DeleteSession { session_id } => self.delete(session_id).await,
                ManagerCmd::LandWorktree { session_id } => self.land_worktree(session_id),
                ManagerCmd::RemoveWorktree { session_id } => self.remove_worktree(session_id).await,
                ManagerCmd::CleanWorktrees => self.clean_worktrees().await,
                ManagerCmd::Fork {
                    session_id,
                    provider,
                    handoff_prompt,
                    resume_prompt,
                } => self.fork(session_id, provider, handoff_prompt, resume_prompt),
                ManagerCmd::ReviewDiff {
                    session_id,
                    provider,
                    model_id,
                    effort,
                    instructions,
                    scope,
                } => self.review_diff(session_id, provider, model_id, effort, instructions, scope),
                ManagerCmd::AskReadOnly {
                    provider,
                    model_id,
                    effort,
                    cwd,
                    prompt,
                    cancel,
                    reply,
                } => self.ask_read_only(provider, model_id, effort, cwd, prompt, cancel, reply),
                ManagerCmd::CancelReviewDiff { session_id } => self.cancel_review(session_id),
                ManagerCmd::Import => self.start_import(None),
                ManagerCmd::ImportProvider(id) => self.start_import(Some(id)),
                ManagerCmd::SetPreamble(preamble) => self.preamble = preamble,
                ManagerCmd::SetChecksPrompt(prompt) => self.checks_prompt = prompt,
                ManagerCmd::SetChecksByDefault(on) => self.checks_by_default = on,
                ManagerCmd::SetShellProxyEnabled(on) => {
                    if self.shell_runtime.set_enabled(on) {
                        let dormant: Vec<(SessionId, ProviderId)> = self
                            .dormant
                            .iter()
                            .map(|(id, d)| (*id, d.session.provider_id))
                            .collect();
                        for (id, provider) in dormant {
                            self.emit_shell_status_for_dormant(id, provider);
                        }
                    }
                }
                ManagerCmd::SetMaxBroadcastHops(n) => self.max_broadcast_hops = n.map(|v| v.max(1)),
                ManagerCmd::SetTeamSteer(on) => self.team_steer = on,
                ManagerCmd::SetMemoryEnabled(on) => {
                    if let Some(memory) = &self.memory {
                        memory.set_enabled(on);
                    }
                }
                ManagerCmd::ApplyMemoryOp {
                    session_id,
                    scope,
                    place,
                    op,
                } => {
                    if let Some(memory) = &self.memory {
                        let multi_id =
                            session_id.and_then(|id| self.member_to_team.get(&id).copied());
                        let source = MemorySource::Request;
                        let kind = memory.apply(place, scope, op, source, multi_id).await;
                        self.emit(session_id, kind);
                    }
                }
                ManagerCmd::ReadMemorySnapshot { place } => self.push_memory_snapshot(place),
                ManagerCmd::ListTeams => self.list_teams().await,
                ManagerCmd::SaveTeam(team) => self.save_team(team).await,
                ManagerCmd::CopyTeam {
                    source_id,
                    members_override,
                } => {
                    let copy = move |teams: TeamStore| teams.copy(source_id, members_override);
                    if let Some(team) = self.team_task("copy the team", copy).await {
                        self.emit(None, AppEventKind::TeamCopied(team));
                    }
                }
                ManagerCmd::DeleteTeam(id) => self.delete_team(id).await,
                ManagerCmd::LinkMultiTeam { multi_id, team_id } => {
                    self.link_multi_team(multi_id, team_id).await
                }
                ManagerCmd::SaveTeamWithInstructions {
                    team,
                    text,
                    expected_hash,
                } => {
                    self.save_team_with_instructions(team, text, expected_hash)
                        .await
                }
                ManagerCmd::ReadTeamDetail(id) => self.read_team_detail(id).await,
                ManagerCmd::WriteTeamInstructions {
                    team_id,
                    text,
                    expected_hash,
                } => {
                    self.write_team_instructions(team_id, text, expected_hash)
                        .await
                }
                ManagerCmd::WriteTeamMemory {
                    team_id,
                    text,
                    expected_hash,
                } => self.write_team_memory(team_id, text, expected_hash).await,
                ManagerCmd::CreateMulti {
                    workspace_id,
                    cwd,
                    title,
                    members,
                    team_id,
                    setup,
                } => {
                    self.create_multi(workspace_id, cwd, title, members, team_id, setup)
                        .await
                }
                ManagerCmd::PromoteToMulti {
                    source_session_id,
                    workspace_id,
                    cwd,
                    title,
                    members,
                    team_id,
                    setup,
                } => {
                    self.promote_to_multi(
                        source_session_id,
                        workspace_id,
                        cwd,
                        title,
                        members,
                        team_id,
                        setup,
                    )
                    .await
                }
                ManagerCmd::OpenMulti { multi_id } => self.open_multi(multi_id).await,
                ManagerCmd::SendMulti {
                    multi_id,
                    text,
                    steer,
                    context,
                } => match self.team_memory_command(multi_id, &text) {
                    Some((place, cmd)) => {
                        self.run_memory_command(None, Some(multi_id), place, cmd)
                            .await
                    }
                    None => self.send_multi(multi_id, text, steer, context).await,
                },
                ManagerCmd::SteerTeamMessage {
                    multi_id,
                    message_id,
                } => {
                    self.steer_team_message(multi_id, message_id).await;
                }
                ManagerCmd::InterruptMultiAll { multi_id } => {
                    self.interrupt_multi_all(multi_id).await
                }
                ManagerCmd::ResumeMultiBroadcasts { multi_id } => {
                    self.resume_multi_broadcasts(multi_id).await
                }
                ManagerCmd::RenameMulti { multi_id, title } => self.rename_multi(multi_id, title),
                ManagerCmd::CloseMulti { multi_id } => self.close_multi(multi_id),
                ManagerCmd::DeleteMulti { multi_id } => self.delete_multi(multi_id).await,
                ManagerCmd::SaveSchedule(task) => self.save_schedule(task).await,
                ManagerCmd::DeleteSchedule(id) => self.delete_schedule(id).await,
                ManagerCmd::ReloadSchedules => self.reload_schedules().await,
                ManagerCmd::RunScheduleNow(id) => self.run_schedule_now(id).await,
                ManagerCmd::ShutdownAll(done) => {
                    let _ = self.fork_cancel.send(true);
                    for review in self.reviews.values() {
                        let _ = review.cancel.send(true);
                    }
                    for team in self.teams.values_mut() {
                        for member in &mut team.members {
                            if let Some(refresh) = member.refresh.take() {
                                let _ = refresh.cancel.send(true);
                            }
                        }
                    }
                    self.teams.clear();
                    self.member_to_team.clear();
                    self.dormant.clear();
                    self.pending_wake_cmds.clear();
                    for (_, actor) in self.live.drain() {
                        let _ = actor.tx.send(ActorCmd::Close);
                    }
                    for mut t in self.tasks.drain(..) {
                        // A landing is never cut short: that could leave the main folder half
                        // written.
                        let finished = loop {
                            match timeout(Duration::from_secs(10), &mut t).await {
                                Ok(done) => break done.is_ok(),
                                Err(_) if any_landing(&self.landings) => {}
                                Err(_) => break false,
                            }
                        };
                        if !finished {
                            tracing::warn!("a session did not finish before shutdown");
                        }
                    }
                    let _ = done.send(());
                }
            }
            self.sync_pending_messages();
        }
    }

    /// Stops a live session's process and forgets where it works; nothing for one not live.
    fn close_live(&mut self, session_id: SessionId) {
        if let Some(actor) = self.live.remove(&session_id) {
            let _ = actor.tx.send(ActorCmd::Close);
        }
        self.cancel_review(session_id);
        self.places.remove(&session_id);
    }

    fn emit(&self, session_id: Option<SessionId>, kind: AppEventKind) {
        let _ = self.events.send(AppEvent { session_id, kind });
    }

    /// Emits `MultiPendingMessages` for every open team whose waiting message ids changed.
    fn sync_pending_messages(&mut self) {
        let updates: Vec<(MultiSessionId, Vec<Uuid>)> = self
            .teams
            .iter()
            .filter_map(|(multi_id, team)| {
                let ids = pending_message_ids(team);
                (team.last_pending_ids.as_deref() != Some(ids.as_slice()))
                    .then_some((*multi_id, ids))
            })
            .collect();
        for (multi_id, ids) in updates {
            if let Some(team) = self.teams.get_mut(&multi_id) {
                team.last_pending_ids = Some(ids.clone());
            }
            self.emit(None, AppEventKind::MultiPendingMessages { multi_id, ids });
        }
    }

    fn write(&self, op: WriteOp) {
        if let Err(e) = self.writer.send(op) {
            tracing::error!(error = %e, "store write dropped");
        }
    }

    async fn forward(&mut self, id: SessionId, cmd: ActorCmd) {
        let starts_turn = matches!(
            &cmd,
            ActorCmd::Send(..)
                | ActorCmd::SendTeamUser { .. }
                | ActorCmd::SendBroadcast { .. }
                | ActorCmd::RunChecks
        );
        if self.pending_wake_cmds.contains_key(&id)
            || self.pending_removals.contains(&id)
            || (starts_turn && is_landing(&self.landings, id))
        {
            match cmd {
                ActorCmd::Close | ActorCmd::Shutdown => {
                    self.pending_wake_cmds.remove(&id);
                    self.pending_removals.remove(&id);
                }
                ActorCmd::Release(_) => {}
                // Settings too: they apply in the order they were made.
                cmd => self.pending_wake_cmds.entry(id).or_default().push_back(cmd),
            }
            return;
        }
        if self.dormant.contains_key(&id) {
            if starts_turn {
                match self.wake(id).await {
                    WakeOutcome::Ready => {}
                    WakeOutcome::Pending => {
                        self.pending_wake_cmds.entry(id).or_default().push_back(cmd);
                        return;
                    }
                    WakeOutcome::Failed => return,
                }
            } else {
                match cmd {
                    ActorCmd::SetAutoMode(_)
                    | ActorCmd::SetChecksEnabled(_)
                    | ActorCmd::SetComputerUse(_)
                    | ActorCmd::SetModel(_)
                    | ActorCmd::SetEffort(_)
                    | ActorCmd::Rename(_) => self.configure_dormant(id, cmd),
                    // Nothing runs, so there is nothing to interrupt or approve.
                    // A dormant session takes its team from `places` when it wakes.
                    ActorCmd::Interrupt
                    | ActorCmd::Respond { .. }
                    | ActorCmd::LinkTeam(_)
                    | ActorCmd::AppendGuestReview(_)
                    | ActorCmd::Close
                    | ActorCmd::Shutdown
                    | ActorCmd::Release(_) => {}
                    ActorCmd::Send(..)
                    | ActorCmd::SendTeamUser { .. }
                    | ActorCmd::SendBroadcast { .. }
                    | ActorCmd::RunChecks => {}
                }
                return;
            }
        }
        let sent = self.live.get(&id).map(|a| a.tx.send(cmd).is_ok());
        if sent != Some(true) {
            self.live.remove(&id);
            self.emit(
                Some(id),
                AppEventKind::Error("session is not running".into()),
            );
        }
    }

    /// Gathers every top-instruction block before a spawn, reporting read errors and skipping
    /// only the failed block.
    async fn gather_top_instructions(
        &self,
        session: &Session,
        main_cwd: &std::path::Path,
        team_rules: Option<String>,
        team_instructions: Option<String>,
        saved_team: Option<TeamRef>,
    ) -> (Option<String>, Fixed, Vec<String>) {
        let fixed = Fixed {
            team_rules,
            team_instructions,
            rich_output: self.preamble.clone(),
            checks: self.checks_prompt.clone(),
            worktree_path: session.worktree_path.clone(),
        };
        let place = Place {
            workspace_id: session.workspace_id,
            cwd: main_cwd.to_path_buf(),
            worktree: session.worktree_path.clone(),
            team: saved_team.clone(),
        };
        let (text, errors) = instructions::gather(
            fixed.clone(),
            self.memory.clone(),
            place,
            self.teams_on_disk.clone(),
            saved_team,
            session.agent_handle.clone(),
        )
        .await;
        for error in &errors {
            self.emit(Some(session.id), AppEventKind::Error(error.clone()));
        }
        (text, fixed, errors)
    }

    /// Starts the provider process of a dormant session, after recreating a missing worktree.
    async fn wake(&mut self, id: SessionId) -> WakeOutcome {
        let Some(d) = self.dormant.remove(&id) else {
            return WakeOutcome::Ready;
        };
        if let Some(working) = d.session.worktree_path.clone() {
            if !working.exists() {
                let root = worktree_root(self.worktrees_dir.as_deref(), &working);
                let main = d.main_cwd.clone();
                self.spawn_worktree_job(
                    PendingWorktree::Wake {
                        id,
                        dormant: Box::new(d),
                    },
                    async move {
                        WorktreeJobResult::Ensured(
                            ensure_worktree(&main, &working, root.as_deref()).await,
                        )
                    },
                );
                return WakeOutcome::Pending;
            }
        }
        let saved_team = self.places.get(&id).and_then(|p| p.team.clone());
        let team_instructions = self
            .member_to_team
            .get(&id)
            .and_then(|mid| self.teams.get(mid))
            .and_then(|t| t.inline_instructions.clone());
        let (text, fixed, reported_errors) = self
            .gather_top_instructions(
                &d.session,
                &d.main_cwd,
                d.team_rules,
                team_instructions,
                saved_team.clone(),
            )
            .await;
        let instructions = d
            .provider
            .supports_instructions()
            .then(|| text.clone())
            .flatten();
        let resume = d.session.provider_session_id.clone();
        let resumed = resume.is_some();
        let tools = self.tools_spec(&d.provider, &d.cwd);
        let (shell_wiring, shell_status, shell_registration) =
            self.shell_runtime.prepare(d.provider.id(), d.session.id);
        self.emit(Some(id), AppEventKind::ShellProxyStatus(shell_status));
        let spawned = d.provider.spawn(SpawnConfig {
            cwd: d.cwd.clone(),
            model_id: d.session.model_id.clone(),
            effort: d.session.effort,
            auto_mode: d.session.auto_mode,
            resume,
            computer_use: d.computer_use.clone(),
            tools: tools.clone(),
            instructions,
            shell_wiring,
        });
        match spawned {
            Ok(handle) => {
                let delivered = handle.instructions_delivered;
                let worktree_root = d
                    .session
                    .worktree_path
                    .as_deref()
                    .and_then(|path| worktree_root(self.worktrees_dir.as_deref(), path));
                let mut actor = Actor::new(
                    d.session,
                    d.cwd,
                    d.main_cwd,
                    d.provider,
                    self.writer.clone(),
                    self.events.clone(),
                    handle,
                    d.next_seq,
                )
                .with_handoff(d.handoff)
                .with_restart_history(d.restart_history)
                .with_top_instructions(Top {
                    text,
                    delivered,
                    resumed,
                    fixed,
                    reported_errors,
                })
                .with_computer_use(d.computer_use)
                .with_tools(tools)
                .with_guest_reviews(d.guest_reviews)
                .with_team(d.team)
                .with_memory(self.memory.clone())
                .with_worktree_root(worktree_root)
                .with_saved_team(self.teams_on_disk.clone(), saved_team)
                .with_shell_runtime(
                    self.shell_runtime.clone(),
                    shell_status,
                    shell_registration,
                );
                if d.unstored {
                    actor = actor.unstored();
                }
                self.start_actor(actor);
                WakeOutcome::Ready
            }
            Err(e) => {
                self.shell_runtime
                    .unregister_session(id, shell_registration);
                if d.unstored {
                    // No row to open it from again: the next send tries once more.
                    let team_rules = None;
                    self.dormant.insert(id, Dormant { team_rules, ..d });
                }
                let err = SessionStatus::Error(e.to_string());
                if let Some(&multi_id) = self.member_to_team.get(&id) {
                    if let Some(team) = self.teams.get_mut(&multi_id) {
                        if let Some(m) = team.member_mut(id) {
                            m.status = err.clone();
                        }
                    }
                }
                self.emit(Some(id), AppEventKind::Status(err));
                WakeOutcome::Failed
            }
        }
    }

    /// `text` as `/remember` or `/forget`, which Xade Code answers itself while memory is on.
    fn memory_command(&self, text: &str) -> Option<MemorySlashCmd> {
        self.memory.as_ref().filter(|m| m.is_enabled())?;
        parse_memory_slash_cmd(text)
    }

    /// A memory command typed in a team's message box, with or without an `@handle:` target.
    fn team_memory_command(
        &self,
        multi_id: MultiSessionId,
        text: &str,
    ) -> Option<(Place, MemorySlashCmd)> {
        let team = self.teams.get(&multi_id)?;
        let (_, body) = parse_user_target(text, &team.handles());
        let cmd = self.memory_command(body)?;
        let member = team.members.first()?;
        Some((self.places.get(&member.session_id)?.clone(), cmd))
    }

    /// Writes the command's change; the provider never hears of it.
    async fn run_memory_command(
        &self,
        session_id: Option<SessionId>,
        multi_id: Option<MultiSessionId>,
        place: Place,
        cmd: MemorySlashCmd,
    ) {
        if let Some(memory) = &self.memory {
            let source = MemorySource::Command;
            let kind = memory
                .apply(place, cmd.scope(), cmd.op(), source, multi_id)
                .await;
            self.emit(session_id, kind);
        }
    }

    /// Tells the UI what memory holds, read off the manager task.
    fn push_memory_snapshot(&self, place: Place) {
        let Some(memory) = self.memory.clone() else {
            return;
        };
        let events = self.events.clone();
        tokio::spawn(async move {
            let kind = match memory.snapshot(place).await {
                Ok(snapshot) => AppEventKind::MemorySnapshot(snapshot),
                Err(e) => AppEventKind::Error(e),
            };
            let _ = events.send(AppEvent {
                session_id: None,
                kind,
            });
        });
    }

    /// Records where a session works; `cwd` is always the main workspace folder.
    fn settle(
        &mut self,
        id: SessionId,
        workspace_id: WorkspaceId,
        cwd: &std::path::Path,
        worktree: Option<&std::path::Path>,
        team: Option<TeamRef>,
    ) {
        let place = Place {
            workspace_id,
            cwd: cwd.to_path_buf(),
            worktree: worktree.map(Path::to_path_buf),
            team,
        };
        self.places.insert(id, place);
    }

    /// Where the session works: its worktree folder when it has one, else the main folder.
    fn work_dir_for(&self, id: SessionId) -> Option<PathBuf> {
        self.places.get(&id).map(|p| p.work_dir().to_path_buf())
    }

    fn has_worktree(&self, id: SessionId) -> bool {
        self.places.get(&id).is_some_and(|p| p.worktree.is_some())
    }

    fn spawn_worktree_job(
        &mut self,
        pending: PendingWorktree,
        task: impl std::future::Future<Output = WorktreeJobResult> + Send + 'static,
    ) {
        let job = self.next_worktree_job;
        self.next_worktree_job += 1;
        self.pending_worktrees.insert(job, pending);
        let tx = self.worktree_tx.clone();
        let task = tokio::spawn(async move {
            let result = task.await;
            let _ = tx.send(WorktreeDone { job, result });
        });
        self.tasks.retain(|t| !t.is_finished());
        self.tasks.push(tokio::spawn(supervise(
            task,
            "A worktree",
            None,
            self.events.clone(),
            None,
        )));
    }

    /// Stores a model, effort, auto-mode or title change for the first spawn.
    fn configure_dormant(&mut self, id: SessionId, cmd: ActorCmd) {
        let Some(d) = self.dormant.get_mut(&id) else {
            return;
        };
        // Not stored: Computer Use is off again after a reopen.
        if let ActorCmd::SetComputerUse(spec) = cmd {
            d.computer_use = spec;
            return;
        }
        let mut op = WriteOp::UpdateSession {
            id,
            title: None,
            provider_session_id: None,
            model_id: None,
            effort: None,
            auto_mode: None,
            checks_enabled: None,
            checks_announced: None,
            instructed_session: None,
            preview_snippet: None,
            usage: None,
        };
        if let WriteOp::UpdateSession {
            title,
            model_id,
            effort,
            auto_mode,
            checks_enabled,
            ..
        } = &mut op
        {
            match cmd {
                ActorCmd::SetAutoMode(on) => {
                    d.session.auto_mode = on;
                    *auto_mode = Some(on);
                }
                ActorCmd::SetChecksEnabled(on) => {
                    d.session.checks_enabled = on;
                    *checks_enabled = Some(on);
                }
                ActorCmd::SetModel(m) => {
                    if d.session.multi_session_id.is_some() {
                        return;
                    }
                    d.session.model_id = m.clone();
                    *model_id = Some(m);
                }
                ActorCmd::SetEffort(e) => {
                    d.session.effort = e;
                    *effort = Some(e);
                }
                ActorCmd::Rename(t) => {
                    d.session.title.clone_from(&t);
                    *title = Some(t);
                }
                _ => return,
            }
        }
        if let Err(e) = self.writer.send(op) {
            tracing::error!(error = %e, "store write dropped");
        }
    }

    fn provider(&self, id: ProviderId) -> Option<Arc<dyn AgentProvider>> {
        self.providers.iter().find(|p| p.id() == id).cloned()
    }

    fn start_actor(&mut self, actor: Actor) {
        let id = actor.id();
        let team_panic = actor
            .team_meta()
            .map(|(mid, generation)| (mid, generation, self.team_tx.clone()));
        let (tx, rx) = mpsc::unbounded_channel();
        let (status_tx, status_rx) = watch::channel(SessionStatus::Idle);
        let actor = actor.with_status_watch(status_tx);
        self.live.insert(
            id,
            LiveActor {
                tx,
                status: status_rx,
            },
        );
        self.tasks.retain(|t| !t.is_finished());
        let task = tokio::spawn(actor.run(rx));
        self.tasks.push(tokio::spawn(supervise(
            task,
            "A session",
            Some(id),
            self.events.clone(),
            team_panic,
        )));
    }

    /// Parses each provider's history (or only `only`'s) off the manager task, in parallel;
    /// `apply_import` runs for each batch as it arrives, so a slow provider never holds back
    /// another's history. A provider already being read is read once more after, never twice at
    /// once.
    fn start_import(&mut self, only: Option<ProviderId>) {
        for p in self.providers.clone() {
            let id = p.id();
            if only.is_some_and(|o| o != id) {
                continue;
            }
            if !self.importing.insert(id) {
                self.import_again.insert(id);
                continue;
            }
            let tx = self.import_tx.clone();
            let events = self.events.clone();
            tokio::spawn(async move {
                match tokio::task::spawn_blocking(move || p.import_sessions()).await {
                    Ok(sessions) => {
                        let _ = tx.send(vec![(id, sessions)]);
                    }
                    Err(e) => {
                        tracing::error!(error = %e, "import task failed");
                        let kind = AppEventKind::Error(format!("Importing history failed: {e}"));
                        let _ = events.send(AppEvent {
                            session_id: None,
                            kind,
                        });
                        // Still finish the run, so `ImportDone` always arrives.
                        let _ = tx.send(vec![(id, Vec::new())]);
                    }
                }
            });
        }
    }

    /// Skips sessions Xade Code owns or runs, transcripts not newer than the stored row, and
    /// sessions from throwaway directories; first prunes what earlier runs left of those.
    async fn apply_import(&mut self, batches: Vec<(ProviderId, Vec<ImportedSession>)>) {
        let (mut imported, mut updated, mut skipped) = (0u32, 0u32, 0u32);
        let done: Vec<ProviderId> = batches.iter().map(|(id, _)| *id).collect();
        let any = batches.iter().any(|(_, sessions)| !sessions.is_empty());
        // An empty history has nothing to store, so the store is not asked either.
        let mut pruned = xade_store::PruneCounts::default();
        if any {
            let (prune_tx, prune_rx) = std::sync::mpsc::channel();
            let _ = self.writer.send(WriteOp::PruneThrowaway(prune_tx));
            flush(&self.writer).await;
            pruned = prune_rx.try_recv().unwrap_or_default();
        }
        for (provider_id, sessions) in batches {
            let Some(provider) = self.provider(provider_id) else {
                continue;
            };
            let index = match self.reader.import_index(provider_id).await {
                Ok(i) => i,
                Err(e) => {
                    self.emit(None, AppEventKind::Error(e.to_string()));
                    continue;
                }
            };
            let default_model = provider.default_model();
            for mut imp in sessions {
                imp.updated_at = store_precision(imp.updated_at);
                if throwaway::is_throwaway_dir(&imp.cwd) || self.is_snapshot_turn(&imp) {
                    skipped += 1;
                    continue;
                }
                let id = match index.get(&imp.provider_session_id) {
                    Some(r) if r.origin == SessionOrigin::Xade => continue,
                    // Open in Xade Code: what another process wrote comes in once it is closed (a
                    // reload), so the provider must offer it again.
                    Some(r)
                        if self.dormant.contains_key(&r.id)
                            || self.live.get(&r.id).is_some_and(|a| !a.tx.is_closed()) =>
                    {
                        provider.forget_imported(&imp.provider_session_id);
                        continue;
                    }
                    Some(r) if r.updated_at >= imp.updated_at => continue,
                    Some(r) => {
                        updated += 1;
                        r.id
                    }
                    None => {
                        imported += 1;
                        SessionId::new()
                    }
                };
                let (session, messages, root) = imported_rows(id, provider_id, &default_model, imp);
                let _ = self.writer.send(WriteOp::ImportSession {
                    session,
                    messages,
                    workspace_root: root,
                });
            }
        }
        if any {
            flush(&self.writer).await;
            tracing::info!(
                imported,
                updated,
                skipped_throwaway = skipped,
                pruned_sessions = pruned.sessions,
                pruned_workspaces = pruned.workspaces,
                "import applied"
            );
        }
        for id in done {
            self.importing.remove(&id);
            if self.import_again.remove(&id) {
                self.start_import(Some(id));
            }
        }
        let pending = self.importing.len() as u32;
        self.emit(
            None,
            AppEventKind::ImportDone {
                imported,
                updated,
                pending,
            },
        );
    }

    /// A fork's snapshot turn: a conversation in flight (or left behind), or one whose first
    /// prompt mentions a file of the forks folder.
    fn is_snapshot_turn(&self, imp: &ImportedSession) -> bool {
        let known = self
            .throwaways
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&imp.provider_session_id);
        known
            || self.forks_dir.as_deref().is_some_and(|dir| {
                imp.messages
                    .iter()
                    .find(|m| m.role == Role::User)
                    .is_some_and(|m| handoff::mentions_dir(dir, &m.content_text))
            })
    }

    async fn create(&mut self, session: Session, cwd: std::path::PathBuf) {
        if let Err(e) = self.try_create(session, cwd, false).await {
            self.emit(None, AppEventKind::Error(e));
        }
    }

    /// Starts a new live session. `scheduled` makes its first turn report to the scheduler.
    async fn try_create(
        &mut self,
        session: Session,
        cwd: std::path::PathBuf,
        scheduled: bool,
    ) -> Result<(), String> {
        let Some(provider) = self.provider(session.provider_id) else {
            return Err("unknown provider".into());
        };
        let (text, fixed, reported_errors) = self
            .gather_top_instructions(&session, &cwd, None, None, None)
            .await;
        let instructions = provider
            .supports_instructions()
            .then(|| text.clone())
            .flatten();
        let tools = self.tools_spec(&provider, &cwd);
        let id = session.id;
        let (shell_wiring, shell_status, shell_registration) =
            self.shell_runtime.prepare(provider.id(), id);
        let cfg = SpawnConfig {
            cwd: cwd.clone(),
            model_id: session.model_id.clone(),
            effort: session.effort,
            auto_mode: session.auto_mode,
            resume: None,
            computer_use: None,
            tools: tools.clone(),
            instructions,
            shell_wiring,
        };
        let handle = match provider.spawn(cfg) {
            Ok(handle) => handle,
            Err(e) => {
                self.shell_runtime
                    .unregister_session(id, shell_registration);
                return Err(e.to_string());
            }
        };
        let delivered = handle.instructions_delivered;
        let _ = self
            .writer
            .send(WriteOp::TouchWorkspace(session.workspace_id));
        flush(&self.writer).await;
        let (workspace_id, place_cwd) = (session.workspace_id, cwd.clone());
        self.emit(Some(id), AppEventKind::SessionCreated(session.clone()));
        self.emit(Some(id), AppEventKind::ShellProxyStatus(shell_status));
        let actor = Actor::new(
            session,
            cwd.clone(),
            cwd.clone(),
            provider,
            self.writer.clone(),
            self.events.clone(),
            handle,
            1,
        )
        .unstored()
        .with_top_instructions(Top {
            text,
            delivered,
            resumed: false,
            fixed,
            reported_errors,
        })
        .with_tools(tools)
        .with_memory(self.memory.clone())
        .with_scheduled(scheduled.then(|| self.scheduled_tx.clone()))
        .with_shell_runtime(self.shell_runtime.clone(), shell_status, shell_registration);
        self.settle(id, workspace_id, &place_cwd, None, None);
        self.push_memory_snapshot(Place {
            workspace_id,
            cwd: place_cwd,
            worktree: None,
            team: None,
        });
        self.start_actor(actor);
        self.emit(Some(id), AppEventKind::Status(SessionStatus::Idle));
        Ok(())
    }

    /// Xade-origin sessions only. The provider copy goes first: if that fails nothing is
    /// deleted, and if the row went first an import would bring the session back.
    async fn delete(&mut self, id: SessionId) {
        let fail = |this: &Self, msg: String| this.emit(Some(id), AppEventKind::Error(msg));
        let mut session = match self.reader.load_session(id).await {
            Ok((s, _)) => s,
            Err(e) => return fail(self, format!("Could not delete the session: {e}")),
        };
        if session.origin != SessionOrigin::Xade {
            return fail(
                self,
                "Only sessions created in Xade Code can be deleted here.".into(),
            );
        }
        if session.multi_session_id.is_some() {
            return fail(
                self,
                "Delete the multi-session instead of an individual team member.".into(),
            );
        }
        self.cancel_review(id);
        self.dormant.remove(&id);
        if let Some(actor) = self.live.remove(&id) {
            let _ = actor.tx.send(ActorCmd::Close);
            // The actor drops its receiver when it ends, after its child exited.
            if timeout(Duration::from_secs(10), actor.tx.closed())
                .await
                .is_err()
            {
                self.live.insert(id, actor);
                return fail(
                    self,
                    "Could not delete the session: it did not stop in time.".into(),
                );
            }
            // The actor may have stored the provider id while it ran.
            flush(&self.writer).await;
            session = match self.reader.load_session(id).await {
                Ok((s, _)) => s,
                Err(e) => return fail(self, format!("Could not delete the session: {e}")),
            };
        }
        if let Err(e) = self.delete_conversations(&session, 0).await {
            return fail(self, format!("Could not delete the transcript: {e}"));
        }
        if let Err(e) = self.writer.send(WriteOp::DeleteSession(id)) {
            return fail(self, format!("Could not delete the session: {e}"));
        }
        flush(&self.writer).await;
        if let Some(dir) = self.forks_dir.clone() {
            if let Err(e) = tokio::task::spawn_blocking(move || handoff::remove_all(&dir, id)).await
            {
                tracing::warn!(error = %e, "fork file cleanup failed");
            }
        }
        self.places.remove(&id);
        self.emit(Some(id), AppEventKind::SessionDeleted { session_id: id });
    }

    /// Deletes the providers' own copies of a session's messages from `from_seq` on: the parked
    /// conversations holding any of them, then the current one, so a failure halfway leaves the
    /// session able to go on.
    async fn delete_conversations(&self, session: &Session, from_seq: i64) -> Result<(), String> {
        let conversations = self.reader.conversations(session.id).await;
        let parked = conversations.map_err(|e| e.to_string())?.parked;
        let parked = parked
            .into_iter()
            .filter(|p| p.last_seq >= from_seq)
            .map(|p| (p.provider_id, p.provider_session_id));
        let current = session
            .provider_session_id
            .clone()
            .map(|psid| (session.provider_id, psid));
        for (provider, psid) in parked.chain(current) {
            let Some(provider) = self.provider(provider) else {
                continue;
            };
            match tokio::task::spawn_blocking(move || provider.delete_session(&psid)).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => return Err(e.to_string()),
                Err(e) => return Err(e.to_string()),
            }
        }
        Ok(())
    }

    /// Continues session `id` with provider `target`; `Err` says why nothing changed. The process
    /// ends first, then the store moves the session over, and it wakes dormant from there: only
    /// the next send starts the new provider.
    async fn switch_provider(
        &mut self,
        id: SessionId,
        target: ProviderId,
        model_id: String,
        effort: Effort,
    ) -> Result<(), String> {
        if self.member_to_team.contains_key(&id) {
            return Err("Team members cannot change provider.".into());
        }
        let Some(provider) = self.provider(target) else {
            return Err("That provider is not available.".into());
        };
        flush(&self.writer).await;
        let row = match self.reader.load_session(id).await {
            Ok((session, _)) => Some(session),
            // Nobody wrote in it yet: its actor, or `dormant`, holds all of it.
            Err(StoreError::NotFound) => None,
            Err(e) => return Err(format!("Could not change the provider: {e}")),
        };
        if let Some(s) = &row {
            if s.origin != SessionOrigin::Xade || s.multi_session_id.is_some() {
                return Err("Only sessions created in Xade Code can change provider.".into());
            }
            if s.provider_id == target {
                return Err("The session already uses that provider.".into());
            }
        }
        let mut unstored = None;
        if let Some(actor) = self.live.get(&id).filter(|a| !a.tx.is_closed()) {
            let (reply, answer) = oneshot::channel();
            let _ = actor.tx.send(ActorCmd::Release(reply));
            match timeout(Duration::from_secs(10), answer).await {
                Ok(Ok(Released::Busy)) => {
                    return Err("Wait for the session to finish before changing provider.".into())
                }
                Ok(Ok(Released::Stored)) => {}
                Ok(Ok(Released::Unstored(session))) => unstored = Some(*session),
                // It ended by itself, because its provider did.
                Ok(Err(_)) => {}
                Err(_) => {
                    return Err(
                        "Could not change the provider: the session did not stop in time.".into(),
                    )
                }
            }
            // Its last bookkeeping must not land on the next actor of this session.
            let _ = timeout(Duration::from_secs(10), actor.tx.closed()).await;
        } else if self.dormant.get(&id).is_some_and(|d| d.unstored) {
            unstored = self.dormant.remove(&id).map(|d| d.session);
        }
        self.live.remove(&id);
        self.cancel_review(id);

        if let Some(old) = unstored {
            let Some(place) = self.places.get(&id).cloned() else {
                return Err("The session is not open.".into());
            };
            let cwd = place.work_dir().to_path_buf();
            let main_cwd = place.cwd;
            let from = old.provider_id;
            let session = Session {
                provider_id: target,
                provider_session_id: None,
                instructed_session: None,
                checks_announced: true,
                sent_model_id: String::new(),
                sent_effort: effort,
                model_id,
                effort,
                usage: UsageTotals::default(),
                ..old
            };
            self.dormant.insert(
                id,
                Dormant {
                    session: session.clone(),
                    cwd,
                    main_cwd,
                    provider,
                    next_seq: 1,
                    handoff: None,
                    restart_history: None,
                    unstored: true,
                    team_rules: None,
                    computer_use: None,
                    team: None,
                    guest_reviews: Vec::new(),
                },
            );
            self.emit_shell_status_for_dormant(id, target);
            self.emit(
                Some(id),
                AppEventKind::ProviderSwitched {
                    session,
                    from,
                    handoff: None,
                },
            );
            return Ok(());
        }
        let Some(from) = row.map(|s| s.provider_id) else {
            return Err("The session is not open.".into());
        };
        self.dormant.remove(&id);
        let sent = self.writer.send(WriteOp::SwitchProvider {
            session_id: id,
            provider_id: target,
            model_id,
            effort,
        });
        // Whatever the store did, the session wakes from it.
        let handoff = self.open_inner(id, false, true).await;
        sent.map_err(|e| format!("Could not change the provider: {e}"))?;
        match self.dormant.get(&id).map(|d| d.session.clone()) {
            Some(session) if session.provider_id == target => {
                self.emit(
                    Some(id),
                    AppEventKind::ProviderSwitched {
                        session,
                        from,
                        handoff,
                    },
                );
                Ok(())
            }
            _ => Err("Could not change the provider: the change was not saved.".into()),
        }
    }

    /// Erases message `from_message_id` and all after it, like `delete` for the part of the
    /// session after it: the provider's transcript goes first (if that fails nothing is erased,
    /// and an import could otherwise bring the turns back), then the rows, then the session wakes
    /// dormant from what remains. Replies `SessionRewound` or `RewindFailed`.
    async fn rewind_session(&mut self, id: SessionId, from_message_id: Uuid) {
        let fail = |this: &Self, error: String| {
            this.emit(
                Some(id),
                AppEventKind::RewindFailed {
                    session_id: id,
                    error,
                },
            )
        };
        if self.member_to_team.contains_key(&id) {
            return fail(self, "Team members cannot be rewound.".into());
        }
        if self.live.get(&id).is_some_and(|a| {
            !a.tx.is_closed() && !matches!(*a.status.borrow(), SessionStatus::Idle)
        }) {
            return fail(
                self,
                "Wait for the session to finish before rewinding.".into(),
            );
        }
        flush(&self.writer).await;
        let (mut session, messages) = match self.reader.load_session(id).await {
            Ok(x) => x,
            Err(e) => return fail(self, format!("Could not rewind the session: {e}")),
        };
        if session.origin != SessionOrigin::Xade || session.multi_session_id.is_some() {
            return fail(
                self,
                "Only sessions created in Xade Code can be rewound.".into(),
            );
        }
        let Some(from_seq) = messages
            .iter()
            .find(|m| m.id == from_message_id && m.role == Role::User)
            .map(|m| m.seq)
        else {
            return fail(self, "That message is no longer in the session.".into());
        };
        self.cancel_review(id);
        self.dormant.remove(&id);
        if let Some(actor) = self.live.remove(&id) {
            let _ = actor.tx.send(ActorCmd::Close);
            if timeout(Duration::from_secs(10), actor.tx.closed())
                .await
                .is_err()
            {
                self.live.insert(id, actor);
                return fail(
                    self,
                    "Could not rewind the session: it did not stop in time.".into(),
                );
            }
            // The actor may have stored the provider id while it ran.
            flush(&self.writer).await;
            session = match self.reader.load_session(id).await {
                Ok((s, _)) => s,
                Err(e) => {
                    self.open_inner(id, false, false).await;
                    return fail(self, format!("Could not rewind the session: {e}"));
                }
            };
        }
        if let Err(e) = self.delete_conversations(&session, from_seq).await {
            self.open_inner(id, false, false).await;
            return fail(self, format!("Could not erase the transcript: {e}"));
        }
        if let Err(e) = self.writer.send(WriteOp::TruncateSessionMessages {
            session_id: id,
            from_seq,
        }) {
            // The provider's copy is gone already: wake from the row, which resumes from a
            // transcript that no longer exists, rather than leave the session unopened.
            self.open_inner(id, false, false).await;
            return fail(self, format!("Could not erase the messages: {e}"));
        }
        flush(&self.writer).await;
        if let Some(dir) = self.forks_dir.clone() {
            if let Err(e) = tokio::task::spawn_blocking(move || handoff::remove_all(&dir, id)).await
            {
                tracing::warn!(error = %e, "fork file cleanup failed");
            }
        }
        self.open_inner(id, false, false).await;
        match self.reader.load_session(id).await {
            Ok((_, messages)) => self.emit(
                Some(id),
                AppEventKind::SessionRewound {
                    session_id: id,
                    messages,
                },
            ),
            Err(e) => fail(self, format!("Could not reload the session: {e}")),
        }
    }

    /// Replies `ForkPreparing` at once, then `SessionForked` or `ForkFailed` (nothing written),
    /// from a task of its own: the snapshot turn can take minutes.
    fn fork(
        &mut self,
        source: SessionId,
        target: ProviderId,
        handoff_prompt: String,
        resume_prompt: String,
    ) {
        self.emit(Some(source), AppEventKind::ForkPreparing { from: source });
        let job = ForkJob {
            providers: self.providers.clone(),
            writer: self.writer.clone(),
            reader: self.reader.clone(),
            dir: self.forks_dir.clone(),
            events: self.events.clone(),
            throwaways: self.throwaways.clone(),
            cancel: self.fork_cancel.subscribe(),
        };
        let task = tokio::spawn(job.run_and_report(source, target, handoff_prompt, resume_prompt));
        self.tasks.retain(|t| !t.is_finished());
        self.tasks.push(tokio::spawn(supervise(
            task,
            "A fork",
            None,
            self.events.clone(),
            None,
        )));
    }

    /// Replies `DiffReviewStarted` at once, then `DiffReviewReady` or `DiffReviewFailed`, from a
    /// task of its own: the reviewing turn can take minutes.
    fn review_diff(
        &mut self,
        session_id: SessionId,
        reviewer: ProviderId,
        model_id: Option<String>,
        effort: Option<Effort>,
        instructions: Option<String>,
        scope: ReviewScope,
    ) {
        let reject = |this: &Self, message: &str| {
            this.emit(
                Some(session_id),
                AppEventKind::DiffReviewFailed {
                    reviewer,
                    message: message.into(),
                    is_warning: false,
                },
            );
        };
        if self.member_to_team.contains_key(&session_id) {
            return reject(
                self,
                "Multi-session members cannot be reviewed individually.",
            );
        }
        if self.reviews.contains_key(&session_id) {
            return reject(self, "A review is already running for this session.");
        }
        if self.provider(reviewer).is_none() {
            return reject(self, "That provider is not available.");
        }
        let Some(cwd) = self.work_dir_for(session_id) else {
            return reject(self, "The session is not open.");
        };
        let run = self.next_review_run;
        self.next_review_run += 1;
        let (cancel, cancel_rx) = watch::channel(false);
        self.reviews
            .insert(session_id, ActiveReview { run, cancel });
        let job = ReviewJob {
            providers: self.providers.clone(),
            writer: self.writer.clone(),
            reader: self.reader.clone(),
            dir: self.forks_dir.clone(),
            events: self.events.clone(),
            throwaways: self.throwaways.clone(),
            cwd,
            model_id,
            effort,
            instructions,
            scope,
            cancel: cancel_rx,
            done: self.review_tx.clone(),
        };
        let task = tokio::spawn(job.run_and_report(session_id, run, reviewer));
        self.tasks.retain(|t| !t.is_finished());
        self.tasks.push(tokio::spawn(supervise(
            task,
            "A review",
            None,
            self.events.clone(),
            None,
        )));
    }

    /// Runs one read-only throwaway turn from a task of its own and answers through `reply`.
    #[allow(clippy::too_many_arguments)]
    fn ask_read_only(
        &mut self,
        provider: ProviderId,
        model_id: Option<String>,
        effort: Option<Effort>,
        cwd: PathBuf,
        prompt: String,
        cancel: watch::Receiver<bool>,
        reply: tokio::sync::oneshot::Sender<Result<crate::ExtractOutput, String>>,
    ) {
        let Some(found) = self.provider(provider) else {
            let _ = reply.send(Err("That provider is not available.".into()));
            return;
        };
        let job = AskJob {
            provider: found,
            reader: self.reader.clone(),
            dir: self.forks_dir.clone(),
            events: self.events.clone(),
            throwaways: self.throwaways.clone(),
            model_id,
            effort,
            cwd,
            prompt,
            cancel,
            shutdown: self.fork_cancel.subscribe(),
            reply,
        };
        let task = tokio::spawn(job.run());
        self.tasks.retain(|t| !t.is_finished());
        self.tasks.push(tokio::spawn(supervise(
            task,
            "A read-only question",
            None,
            self.events.clone(),
            None,
        )));
    }

    /// Stops the session's review, if any. Its entry stays until the task reports, so a new review
    /// never overlaps the old one's throwaway conversation.
    fn cancel_review(&self, session_id: SessionId) {
        if let Some(review) = self.reviews.get(&session_id) {
            let _ = review.cancel.send(true);
        }
    }

    /// A review task reported: stores its text in the session, or reports the failure.
    async fn finish_review(&mut self, done: ReviewDone) {
        let ReviewDone {
            session_id,
            run,
            reviewer,
            result,
        } = done;
        if self.reviews.get(&session_id).map(|r| r.run) != Some(run) {
            return;
        }
        self.reviews.remove(&session_id);
        let failed = |this: &Self, message: String, is_warning: bool| {
            this.emit(
                Some(session_id),
                AppEventKind::DiffReviewFailed {
                    reviewer,
                    message,
                    is_warning,
                },
            );
        };
        let (raw, usage) = match result {
            Ok(out) => (out.text, out.usage),
            Err(err) => return failed(self, err.message, err.is_warning),
        };
        let (text, suggested_prompt) = split_suggested_prompt(&raw);
        let reviewer_name = self
            .provider(reviewer)
            .map_or("another provider", |p| p.display_name())
            .to_string();
        if let Some(actor) = self.live.get(&session_id).filter(|a| !a.tx.is_closed()) {
            // The actor stores it once idle and then says `DiffReviewReady`.
            let review = GuestReview {
                reviewer,
                reviewer_name,
                text,
                suggested_prompt,
                usage,
            };
            if actor.tx.send(ActorCmd::AppendGuestReview(review)).is_ok() {
                return;
            }
            return failed(
                self,
                "The session ended before the review finished.".into(),
                false,
            );
        }
        let Some(dormant) = self.dormant.get_mut(&session_id) else {
            return failed(
                self,
                "The session was closed before the review finished.".into(),
                false,
            );
        };
        // No actor to allocate the number: a dormant session's next one is kept here.
        let seq = dormant.next_seq;
        dormant.next_seq += 1;
        dormant.guest_reviews.push((reviewer_name, text.clone()));
        let message = guest_message(
            session_id,
            seq,
            reviewer,
            text,
            &usage,
            suggested_prompt.as_deref(),
        );
        let unstored = std::mem::take(&mut dormant.unstored).then(|| dormant.session.clone());
        if let Some(session) = unstored {
            self.write(WriteOp::InsertSession(session));
            self.write(WriteOp::InsertMessage(message.clone()));
            flush(&self.writer).await;
            self.emit(Some(session_id), AppEventKind::SessionStored);
        } else {
            self.write(WriteOp::InsertMessage(message.clone()));
        }
        self.emit(
            Some(session_id),
            AppEventKind::DiffReviewReady {
                reviewer,
                message,
                suggested_prompt,
            },
        );
    }

    async fn open(&mut self, id: SessionId) {
        if self.open_scheduled_run(id).await {
            return;
        }
        self.open_inner(id, true, false).await;
    }

    /// `announce` is false when the window already shows the session (after a rewind or a provider
    /// change). `after_switch` is true right after `SwitchProvider`, so returning to a parked
    /// conversation with no missed messages can still restart with the full history if it is gone.
    /// Returns what the next send hands over after a provider change.
    async fn open_inner(
        &mut self,
        id: SessionId,
        announce: bool,
        after_switch: bool,
    ) -> Option<HandoffNote> {
        if self.dormant.contains_key(&id) || self.live.get(&id).is_some_and(|a| !a.tx.is_closed()) {
            return None;
        }
        self.live.remove(&id);
        // Flush earlier writes from a recent Close so `provider_session_id` and `next_seq` are up
        // to date before loading from the reader connection.
        flush(&self.writer).await;
        let (session, messages) = match self.reader.load_session(id).await {
            Ok(x) => x,
            Err(e) => {
                self.emit(Some(id), AppEventKind::Error(e.to_string()));
                return None;
            }
        };
        if session.multi_session_id.is_some() {
            self.emit(
                Some(id),
                AppEventKind::Error(
                    "Open the multi-session instead of an individual member.".into(),
                ),
            );
            return None;
        }
        let cwd = match self.reader.list_workspaces().await {
            Ok(ws) => ws
                .into_iter()
                .find(|w| w.id == session.workspace_id)
                .map(|w| w.root_path),
            Err(e) => {
                self.emit(Some(id), AppEventKind::Error(e.to_string()));
                return None;
            }
        };
        // A wrong guess here would reuse sequence numbers of stored messages.
        let next_seq = match self.reader.max_seq(id).await {
            Ok(seq) => seq + 1,
            Err(e) => {
                let error = format!("Could not open the session: {e}");
                self.emit(Some(id), AppEventKind::Error(error));
                return None;
            }
        };
        let pending = match self
            .pending_handoff(&session, &messages, after_switch)
            .await
        {
            Ok(pending) => pending,
            // Opening without it would start the provider with no idea of the conversation.
            Err(e) => {
                let error = format!("Could not open the session: {e}");
                self.emit(Some(id), AppEventKind::Error(error));
                return None;
            }
        };
        let PendingHandoff {
            handoff,
            restart_history,
            note,
        } = pending;
        let _ = self
            .writer
            .send(WriteOp::TouchWorkspace(session.workspace_id));
        if announce {
            self.emit(
                Some(id),
                AppEventKind::SessionOpened {
                    session: session.clone(),
                    messages,
                },
            );
            if let Some(note) = note {
                self.emit(Some(id), AppEventKind::HandoffPending(note));
            }
        }
        match (cwd, self.provider(session.provider_id)) {
            (Some(cwd), Some(provider)) => {
                let provider_id = session.provider_id;
                self.settle(id, session.workspace_id, &cwd, None, None);
                self.push_memory_snapshot(Place {
                    workspace_id: session.workspace_id,
                    cwd: cwd.clone(),
                    worktree: None,
                    team: None,
                });
                self.dormant.insert(
                    id,
                    Dormant {
                        session,
                        cwd: cwd.clone(),
                        main_cwd: cwd,
                        provider,
                        next_seq,
                        handoff,
                        restart_history,
                        unstored: false,
                        team_rules: None,
                        team: None,
                        computer_use: None,
                        guest_reviews: Vec::new(),
                    },
                );
                self.emit_shell_status_for_dormant(id, provider_id);
                self.emit(Some(id), AppEventKind::Status(SessionStatus::Idle));
            }
            (None, _) => self.emit(
                Some(id),
                AppEventKind::Status(SessionStatus::Error("workspace not found".into())),
            ),
            (_, None) => self.emit(
                Some(id),
                AppEventKind::Status(SessionStatus::Error("unknown provider".into())),
            ),
        }
        note
    }

    /// What the first prompt of a session about to wake carries in front of the user's text.
    async fn pending_handoff(
        &self,
        session: &Session,
        messages: &[Message],
        after_switch: bool,
    ) -> Result<PendingHandoff, String> {
        let (id, target) = (session.id, session.provider_id);
        let conversations = self.reader.conversations(id).await;
        let after = conversations.map_err(|e| e.to_string())?.handoff_after;
        let resumes = session.provider_session_id.is_some();
        let dir = self.forks_dir.clone();
        let Some(after) = after else {
            if resumes {
                if !after_switch || messages.is_empty() {
                    return Ok(PendingHandoff::default());
                }
                let rows = messages.to_vec();
                let whole = tokio::task::spawn_blocking(move || {
                    handoff::switch_prompt(dir.as_deref(), id, &rows, 0, target)
                })
                .await
                .map_err(|e| e.to_string())?;
                return Ok(PendingHandoff {
                    restart_history: whole.map(|h| h.prompt),
                    ..Default::default()
                });
            }
            let text = transcript(messages);
            let first = move || handoff::first_prompt(dir.as_deref(), id, text);
            let handoff = tokio::task::spawn_blocking(first).await;
            return Ok(PendingHandoff {
                handoff: handoff.map_err(|e| e.to_string())?,
                ..Default::default()
            });
        };
        let rows = messages.to_vec();
        let (missed, whole) = tokio::task::spawn_blocking(move || {
            let tell = |after| handoff::switch_prompt(dir.as_deref(), id, &rows, after, target);
            // The whole history goes last: both keep what they cut in one file, and it has it all.
            (tell(after), resumes.then(|| tell(0)).flatten())
        })
        .await
        .map_err(|e| e.to_string())?;
        if missed.is_none() {
            // Nothing readable was said since: the conversation is up to date.
            self.write(WriteOp::HandoffDelivered(id));
        }
        Ok(PendingHandoff {
            note: missed.as_ref().map(|h| HandoffNote {
                resumed: resumes,
                messages: h.messages,
                bytes: h.prompt.len(),
            }),
            restart_history: whole.map(|h| h.prompt),
            handoff: missed.map(|h| h.prompt),
        })
    }

    // ---- saved teams -------------------------------------------------------------------------

    /// Runs one team store call off the manager task, reporting a failure to do `what`.
    async fn team_task<T: Send + 'static>(
        &self,
        what: &str,
        call: impl FnOnce(TeamStore) -> Result<T, TeamStoreError> + Send + 'static,
    ) -> Option<T> {
        let teams = self.teams_on_disk.clone()?;
        let error = match tokio::task::spawn_blocking(move || call(teams)).await {
            Ok(Ok(done)) => return Some(done),
            Ok(Err(e)) => e.to_string(),
            Err(e) => e.to_string(),
        };
        self.emit(
            None,
            AppEventKind::Error(format!("Could not {what}: {error}")),
        );
        None
    }

    /// The saved team `id` names, if it still exists, with its raw style.
    async fn resolve_team(
        &self,
        id: Option<TeamId>,
    ) -> Option<(TeamRef, Option<TeamStyle>, bool, bool)> {
        let id = id?;
        let team = self
            .team_task("read the team", move |teams| teams.get(id))
            .await??;
        Some((
            TeamRef {
                id,
                name: team.name,
            },
            team.style,
            team.builders_use_worktrees,
            team.bare_handles,
        ))
    }

    async fn list_teams(&self) {
        if let Some(teams) = self.team_task("list teams", |teams| teams.list()).await {
            self.emit(None, AppEventKind::TeamsListed(teams));
        }
    }

    /// The members of the open multi-sessions linked to `team_id`.
    fn members_of(&self, team_id: TeamId) -> Vec<SessionId> {
        self.teams
            .values()
            .filter(|t| t.multi.team_id == Some(team_id))
            .flat_map(|t| t.members.iter().map(|m| m.session_id))
            .collect()
    }

    /// Gives `sessions` their saved team, for their commands, tags and first prompt.
    fn set_saved_team(&mut self, sessions: &[SessionId], team: Option<&TeamRef>) {
        for id in sessions {
            if let Some(place) = self.places.get_mut(id) {
                place.team = team.cloned();
            }
            if let Some(actor) = self.live.get(id) {
                let _ = actor.tx.send(ActorCmd::LinkTeam(team.cloned()));
            }
        }
    }

    async fn save_team(&mut self, team: SavedTeam) {
        let save = move |teams: TeamStore| teams.save(&team);
        let Some(saved) = self.team_task("save the team", save).await else {
            return;
        };
        self.on_team_saved(saved);
    }

    /// Open members of a saved team follow its new name; the window hears of it.
    fn on_team_saved(&mut self, saved: SavedTeam) {
        let team = TeamRef {
            id: saved.id,
            name: saved.name.clone(),
        };
        self.set_saved_team(&self.members_of(saved.id), Some(&team));
        self.emit(None, AppEventKind::TeamSaved(saved));
    }

    async fn save_team_with_instructions(
        &mut self,
        team: SavedTeam,
        text: String,
        expected: Option<u64>,
    ) {
        let team_id = team.id;
        let save =
            move |teams: TeamStore| match teams.save_with_instructions(&team, &text, expected) {
                Ok(done) => Ok(Some(done)),
                Err(TeamStoreError::Conflict) => Ok(None),
                Err(e) => Err(e),
            };
        let Some(written) = self.team_task("save the team", save).await else {
            return;
        };
        let Some((saved, hash)) = written else {
            self.emit(None, AppEventKind::TeamInstructionsConflict { team_id });
            return;
        };
        self.on_team_saved(saved);
        self.emit(None, AppEventKind::TeamInstructionsSaved { team_id, hash });
    }

    /// Open multi-sessions of a deleted team carry on as one-offs; stored ids that now name
    /// nothing read the same.
    async fn delete_team(&mut self, id: TeamId) {
        let delete = move |teams: TeamStore| teams.delete(id);
        if self.team_task("delete the team", delete).await.is_none() {
            return;
        }
        self.set_saved_team(&self.members_of(id), None);
        for team in self.teams.values_mut() {
            if team.multi.team_id == Some(id) {
                team.multi.team_id = None;
            }
        }
        self.emit(None, AppEventKind::TeamDeleted(id));
    }

    async fn link_multi_team(&mut self, multi_id: MultiSessionId, team_id: TeamId) {
        let Some((saved, _, _, _)) = self.resolve_team(Some(team_id)).await else {
            return;
        };
        // A running one-off that is saved as a team hands its inline instructions to the team's
        // file, then follows that file like any other chat of the team.
        if let Some(text) = self
            .teams
            .get(&multi_id)
            .and_then(|team| team.inline_instructions.clone())
            .filter(|text| !text.trim().is_empty())
        {
            let write = move |teams: TeamStore| teams.write_instructions(team_id, &text, None);
            if let Some(hash) = self.team_task("write the team instructions", write).await {
                self.write(WriteOp::SetMultiInstructions {
                    id: multi_id,
                    instructions: None,
                });
                if let Some(team) = self.teams.get_mut(&multi_id) {
                    team.inline_instructions = None;
                    team.multi.inline_instructions = None;
                }
                self.emit(None, AppEventKind::TeamInstructionsSaved { team_id, hash });
            }
        }
        self.write(WriteOp::SetMultiTeamId {
            id: multi_id,
            team_id: Some(team_id),
        });
        let mut members = Vec::new();
        if let Some(team) = self.teams.get_mut(&multi_id) {
            team.multi.team_id = Some(team_id);
            members = team.members.iter().map(|m| m.session_id).collect();
        }
        self.set_saved_team(&members, Some(&saved));
        self.emit(None, AppEventKind::MultiTeamLinked { multi_id, team_id });
        if let Some(place) = members.first().and_then(|id| self.places.get(id)) {
            self.push_memory_snapshot(place.clone());
        }
    }

    async fn read_team_detail(&self, id: TeamId) {
        let Some(store) = self.teams_on_disk.clone() else {
            return;
        };
        let read = tokio::task::spawn_blocking(move || {
            let (instructions, instructions_hash) = store.read_instructions(id)?;
            let (memory, memory_hash) = store.read_memory(id)?;
            Ok::<_, TeamStoreError>((instructions, instructions_hash, memory, memory_hash))
        })
        .await;
        match read {
            Ok(Ok((instructions, instructions_hash, memory, memory_hash))) => self.emit(
                None,
                AppEventKind::TeamDetailLoaded {
                    team_id: id,
                    instructions,
                    instructions_hash,
                    memory,
                    memory_hash,
                },
            ),
            Ok(Err(e)) => self.emit(
                None,
                AppEventKind::TeamDetailFailed {
                    team_id: id,
                    message: format!("Could not read the team: {e}"),
                },
            ),
            Err(e) => self.emit(
                None,
                AppEventKind::TeamDetailFailed {
                    team_id: id,
                    message: format!("Could not read the team: {e}"),
                },
            ),
        }
    }

    async fn write_team_instructions(&self, id: TeamId, text: String, expected: Option<u64>) {
        let write = move |teams: TeamStore| match teams.write_instructions(id, &text, expected) {
            Ok(hash) => Ok(Some(hash)),
            Err(TeamStoreError::Conflict) => Ok(None),
            Err(e) => Err(e),
        };
        let Some(written) = self.team_task("save the instructions", write).await else {
            return;
        };
        let kind = match written {
            Some(hash) => AppEventKind::TeamInstructionsSaved { team_id: id, hash },
            None => AppEventKind::TeamInstructionsConflict { team_id: id },
        };
        self.emit(None, kind);
    }

    async fn write_team_memory(&self, id: TeamId, text: String, expected: Option<u64>) {
        let write = move |teams: TeamStore| match teams.write_memory(id, &text, expected) {
            Ok(hash) => Ok(Some(hash)),
            Err(TeamStoreError::Conflict) => Ok(None),
            Err(e) => Err(e),
        };
        let Some(written) = self.team_task("save the team memory", write).await else {
            return;
        };
        let kind = match written {
            Some(hash) => AppEventKind::TeamMemorySaved { team_id: id, hash },
            None => AppEventKind::TeamMemoryConflict { team_id: id },
        };
        self.emit(None, kind);
    }

    // ---- multi-session coordination ----------------------------------------------------------

    /// Reopens a team member whose provider failed so the user can start its next turn.
    async fn revive_error_member(
        &mut self,
        multi_id: MultiSessionId,
        session_id: SessionId,
    ) -> bool {
        flush(&self.writer).await;
        let Ok(loaded) = self.reader.load_multi_session(multi_id).await else {
            return false;
        };
        let Some(idx) = loaded
            .members
            .iter()
            .position(|(session, _)| session.id == session_id)
        else {
            return false;
        };
        let handoff = member_handoff(&loaded.members, idx, loaded.multi.created_at);
        let (session, messages) = &loaded.members[idx];
        let session = session.clone();
        let next_seq = messages.last().map_or(1, |m| m.seq + 1);
        let Some(place) = self.places.get(&session_id).cloned() else {
            return false;
        };
        let cwd = place.work_dir().to_path_buf();
        let main_cwd = place.cwd;
        let Some(provider) = self.provider(session.provider_id) else {
            return false;
        };
        let Some((generation, roster, roles, style)) = self.teams.get(&multi_id).map(|team| {
            (
                team.generation,
                team.members
                    .iter()
                    .map(|m| (m.handle.clone(), m.provider_id, m.model_id.clone()))
                    .collect::<Vec<_>>(),
                team.multi.roles.clone(),
                team.multi.style,
            )
        }) else {
            return false;
        };
        let worktrees = session_worktrees(loaded.members.iter().map(|(s, _)| s));
        let scratchpad = Self::team_scratchpad(multi_id);
        let team_rules = team_preamble(
            &roster,
            scratchpad.as_deref(),
            self.team_steer,
            &roles,
            style,
            &worktrees,
        );
        self.dormant.insert(
            session_id,
            Dormant {
                session: session.clone(),
                cwd,
                main_cwd,
                provider,
                next_seq,
                handoff,
                restart_history: None,
                unstored: false,
                team_rules: Some(team_rules),
                team: Some((self.team_tx.clone(), generation)),
                computer_use: None,
                guest_reviews: Vec::new(),
            },
        );
        if let Some(member) = self
            .teams
            .get_mut(&multi_id)
            .and_then(|t| t.member_mut(session_id))
        {
            member.status = SessionStatus::Idle;
            member.provider_session_id = session.provider_session_id;
            member.context_tokens_used = session.usage.context_tokens_used;
            member.context_window_max = session.usage.context_window_max;
            member.suppress_broadcasts = false;
            member.background = 0;
        }
        true
    }

    fn new_team_member(
        session: &Session,
        handle: String,
        last_active: Option<OffsetDateTime>,
    ) -> TeamMember {
        TeamMember {
            session_id: session.id,
            handle,
            provider_id: session.provider_id,
            model_id: session.model_id.clone(),
            status: SessionStatus::Idle,
            dispatch_seq: 0,
            interrupt_epoch: 0,
            suppress_broadcasts: false,
            turn_steers: 0,
            awaiting_lead_report: false,
            queued_user: VecDeque::new(),
            queued_broadcasts: VecDeque::new(),
            held: Vec::new(),
            last_active,
            provider_session_id: session.provider_session_id.clone(),
            context_tokens_used: session.usage.context_tokens_used,
            context_window_max: session.usage.context_window_max,
            background: 0,
            refresh: None,
            refresh_failed: false,
            stale_provider_session: None,
            pending_lands: Vec::new(),
        }
    }

    /// `<temp>/xade-team-<uid>/<multi_id>/`, created for the team's shared scratchpad.
    fn team_scratchpad(multi_id: MultiSessionId) -> Option<PathBuf> {
        let dir = handoff::private_temp_dir("xade-team")?.join(multi_id.0.to_string());
        match std::fs::create_dir_all(&dir) {
            Ok(()) => Some(dir),
            Err(e) => {
                tracing::warn!(error = %e, dir = %dir.display(), "team scratchpad not created");
                None
            }
        }
    }

    async fn create_multi(
        &mut self,
        workspace_id: WorkspaceId,
        cwd: PathBuf,
        title: String,
        specs: Vec<MultiMemberSpec>,
        team_id: Option<TeamId>,
        setup: Option<TeamSetup>,
    ) {
        if specs.is_empty() {
            return self.emit(
                None,
                AppEventKind::Error("A multi-session needs at least one model.".into()),
            );
        }
        let mut resolved = Vec::with_capacity(specs.len());
        for spec in specs {
            let Some(provider) = self.provider(spec.provider_id) else {
                return self.emit(None, AppEventKind::Error("unknown provider".into()));
            };
            resolved.push((spec, provider));
        }
        let now = OffsetDateTime::now_utc();
        let multi_id = MultiSessionId::new();
        // Resolve before persisting so a failed preceding SaveTeam never leaves a dangling id.
        let resolved_team = self.resolve_team(team_id).await;
        let saved_style = setup
            .as_ref()
            .map(|s| s.style)
            .unwrap_or_else(|| resolved_team.as_ref().and_then(|(_, style, _, _)| *style));
        let use_worktrees = setup.as_ref().map_or_else(
            || resolved_team.as_ref().is_some_and(|(_, _, on, _)| *on),
            |s| s.builders_use_worktrees,
        );
        let bare_handles = resolved_team.as_ref().is_none_or(|(_, _, _, bare)| *bare);
        let inline_instructions = setup
            .and_then(|s| s.instructions)
            .filter(|s| !s.trim().is_empty());
        let saved_team = resolved_team.map(|(team, _, _, _)| team);
        let named: Vec<(&str, &str)> = resolved
            .iter()
            .map(|(s, _)| (s.model_id.as_str(), s.name.as_str()))
            .collect();
        let handles = assign_team_handles(&named, bare_handles);
        let roles = role_snapshot(
            handles
                .iter()
                .zip(resolved.iter().map(|(spec, _)| spec.role.as_str())),
        );
        let has_lead = roles.iter().any(|r| r.role.eq_ignore_ascii_case(LEAD_ROLE));
        let style = resolve_style(saved_style, has_lead);
        let scratchpad = Self::team_scratchpad(multi_id);
        let multi = MultiSession {
            id: multi_id,
            workspace_id,
            title: title.trim().to_string(),
            preview_snippet: String::new(),
            created_at: now,
            updated_at: now,
            team_id: saved_team.as_ref().map(|t| t.id),
            archived: false,
            roles: roles.clone(),
            style,
            inline_instructions: inline_instructions.clone(),
        };

        let mut sessions = Vec::with_capacity(resolved.len());
        let mut team_members = Vec::with_capacity(resolved.len());
        for ((spec, _), handle) in resolved.iter().zip(handles.iter()) {
            let sid = SessionId::new();
            let session = Session {
                id: sid,
                workspace_id,
                provider_id: spec.provider_id,
                provider_session_id: None,
                origin: SessionOrigin::Xade,
                title: handle.clone(),
                preview_snippet: String::new(),
                model_id: spec.model_id.clone(),
                effort: spec.effort,
                sent_model_id: String::new(),
                sent_effort: spec.effort,
                auto_mode: spec.auto_mode,
                checks_enabled: self.checks_by_default,
                checks_announced: true,
                instructed_session: None,
                usage: UsageTotals::default(),
                created_at: now,
                updated_at: now,
                multi_session_id: Some(multi_id),
                agent_handle: Some(handle.clone()),
                schedule_status: None,
                archived: false,
                worktree_path: None,
                worktree_landed_at: None,
            };
            team_members.push(Self::new_team_member(&session, handle.clone(), None));
            sessions.push(session);
        }
        let providers: Vec<Arc<dyn AgentProvider>> = resolved
            .iter()
            .map(|(_, provider)| provider.clone())
            .collect();
        let prep = CreateMultiPrep {
            workspace_id,
            cwd,
            multi,
            sessions,
            team_members,
            providers,
            saved_team,
            roles,
            style,
            scratchpad,
            inline_instructions,
        };
        let builders = builders(&prep.sessions, &prep.roles);
        if use_worktrees && !builders.is_empty() {
            if let Some(dir) = self.worktrees_dir.clone() {
                let chat_dir = dir.join(chat_worktree_dir(multi_id));
                let main = prep.cwd.clone();
                self.spawn_worktree_job(PendingWorktree::CreateMulti(prep), async move {
                    create_builder_worktrees(main, chat_dir, builders).await
                });
                return;
            }
            self.emit(
                None,
                AppEventKind::Error(
                    "Builder worktrees were not created, so Builders share the main folder: no data folder is set."
                        .into(),
                ),
            );
        }
        self.finish_create_multi(prep, HashMap::new()).await;
    }

    async fn finish_create_multi(
        &mut self,
        prep: CreateMultiPrep,
        worktree_paths: HashMap<SessionId, PathBuf>,
    ) {
        let CreateMultiPrep {
            workspace_id,
            cwd,
            multi,
            mut sessions,
            team_members,
            providers,
            saved_team,
            roles,
            style,
            scratchpad,
            inline_instructions,
        } = prep;
        for session in &mut sessions {
            if let Some(path) = worktree_paths.get(&session.id) {
                session.worktree_path = Some(path.clone());
            }
        }
        let worktrees = session_worktrees(sessions.iter());
        let roster: Vec<(String, ProviderId, String)> = sessions
            .iter()
            .filter_map(|s| Some((s.agent_handle.clone()?, s.provider_id, s.model_id.clone())))
            .collect();
        let team_rules = team_preamble(
            &roster,
            scratchpad.as_deref(),
            self.team_steer,
            &roles,
            style,
            &worktrees,
        );
        let multi_id = multi.id;
        self.write(WriteOp::TouchWorkspace(workspace_id));
        if let Err(e) = self.writer.send(WriteOp::InsertMultiSession {
            multi: multi.clone(),
            members: sessions.clone(),
        }) {
            return self.emit(
                None,
                AppEventKind::Error(format!("Could not create the multi-session: {e}")),
            );
        }
        flush(&self.writer).await;
        // Confirm SQLite committed the transaction (StoreWriter logs and drops failed SQL ops).
        if let Err(e) = self.reader.load_multi_session(multi_id).await {
            return self.emit(
                None,
                AppEventKind::Error(format!("Could not save the multi-session: {e}")),
            );
        }

        let generation = self.next_team_gen;
        self.next_team_gen += 1;

        for (session, provider) in sessions.iter().zip(providers) {
            self.member_to_team.insert(session.id, multi_id);
            self.settle(
                session.id,
                workspace_id,
                &cwd,
                session.worktree_path.as_deref(),
                saved_team.clone(),
            );
            self.dormant.insert(
                session.id,
                Dormant {
                    session: session.clone(),
                    cwd: session.worktree_path.clone().unwrap_or_else(|| cwd.clone()),
                    main_cwd: cwd.clone(),
                    provider,
                    next_seq: 1,
                    handoff: None,
                    restart_history: None,
                    unstored: false,
                    team_rules: Some(team_rules.clone()),
                    team: Some((self.team_tx.clone(), generation)),
                    computer_use: None,
                    guest_reviews: Vec::new(),
                },
            );
        }
        self.teams.insert(
            multi_id,
            TeamState {
                multi: multi.clone(),
                generation,
                members: team_members,
                next_team_seq: 1,
                consecutive_hops: 0,
                broadcasts_paused: false,
                lead_noticed: false,
                last_pending_ids: None,
                inline_instructions,
            },
        );
        let member_ids: Vec<SessionId> = sessions.iter().map(|s| s.id).collect();
        self.emit(
            None,
            AppEventKind::MultiCreated {
                multi,
                members: sessions,
            },
        );
        for sid in member_ids {
            self.emit(Some(sid), AppEventKind::Status(SessionStatus::Idle));
        }
        self.push_memory_snapshot(Place {
            workspace_id,
            cwd,
            worktree: None,
            team: saved_team,
        });
    }

    #[allow(clippy::too_many_arguments)]
    async fn promote_to_multi(
        &mut self,
        source_session_id: SessionId,
        workspace_id: WorkspaceId,
        cwd: PathBuf,
        title: String,
        specs: Vec<MultiMemberSpec>,
        team_id: Option<TeamId>,
        setup: Option<TeamSetup>,
    ) {
        if specs.is_empty() {
            return self.emit(
                None,
                AppEventKind::Error("A multi-session needs at least one model.".into()),
            );
        }
        if self.member_to_team.contains_key(&source_session_id) {
            return self.emit(
                None,
                AppEventKind::Error("Cannot promote a multi-session member.".into()),
            );
        }
        if self
            .live
            .get(&source_session_id)
            .is_some_and(|a| !a.tx.is_closed() && *a.status.borrow() != SessionStatus::Idle)
        {
            return self.emit(
                Some(source_session_id),
                AppEventKind::Error(
                    "Wait for the current turn to finish before continuing as a multi-session."
                        .into(),
                ),
            );
        }
        let mut resolved = Vec::with_capacity(specs.len());
        for spec in specs {
            let Some(provider) = self.provider(spec.provider_id) else {
                return self.emit(None, AppEventKind::Error("unknown provider".into()));
            };
            resolved.push((spec, provider));
        }
        flush(&self.writer).await;
        let (source_provider_id, source_model_id, source_checks, source_messages) =
            match self.reader.load_session(source_session_id).await {
                Ok((src, msgs)) => {
                    if src.multi_session_id.is_some() {
                        return self.emit(
                            None,
                            AppEventKind::Error("Cannot promote a multi-session member.".into()),
                        );
                    }
                    (src.provider_id, src.model_id, src.checks_enabled, msgs)
                }
                Err(xade_store::StoreError::NotFound) => (
                    resolved[0].0.provider_id,
                    resolved[0].0.model_id.clone(),
                    self.checks_by_default,
                    Vec::new(),
                ),
                Err(e) => {
                    return self.emit(
                        None,
                        AppEventKind::Error(format!("Could not load the session history: {e}")),
                    );
                }
            };
        let row0_matches_source = resolved[0].0.provider_id == source_provider_id
            && (source_model_id.is_empty() || resolved[0].0.model_id == source_model_id);
        let seeded_assistant_sender = (!row0_matches_source).then(|| {
            if source_model_id.is_empty() {
                "previous assistant".to_string()
            } else {
                source_model_id.clone()
            }
        });
        // Keep only user prompts and finalized assistant prose (omit tool calls/results/system).
        let filtered: Vec<&Message> = source_messages
            .iter()
            .filter(|m| {
                matches!(m.role, Role::User | Role::Assistant) && !m.content_text.trim().is_empty()
            })
            .collect();

        let now = OffsetDateTime::now_utc();
        let multi_created_at = filtered
            .iter()
            .map(|m| m.created_at)
            .max()
            .map_or(now, |last| now.max(last));
        let multi_id = MultiSessionId::new();
        let resolved_team = self.resolve_team(team_id).await;
        let saved_style = setup
            .as_ref()
            .map(|s| s.style)
            .unwrap_or_else(|| resolved_team.as_ref().and_then(|(_, style, _, _)| *style));
        let use_worktrees = setup.as_ref().map_or_else(
            || resolved_team.as_ref().is_some_and(|(_, _, on, _)| *on),
            |s| s.builders_use_worktrees,
        );
        let bare_handles = resolved_team.as_ref().is_none_or(|(_, _, _, bare)| *bare);
        let inline_instructions = setup
            .and_then(|s| s.instructions)
            .filter(|s| !s.trim().is_empty());
        let saved_team = resolved_team.map(|(team, _, _, _)| team);
        let named: Vec<(&str, &str)> = resolved
            .iter()
            .map(|(s, _)| (s.model_id.as_str(), s.name.as_str()))
            .collect();
        let handles = assign_team_handles(&named, bare_handles);
        let roles = role_snapshot(
            handles
                .iter()
                .zip(resolved.iter().map(|(spec, _)| spec.role.as_str())),
        );
        let has_lead = roles.iter().any(|r| r.role.eq_ignore_ascii_case(LEAD_ROLE));
        let style = resolve_style(saved_style, has_lead);
        let scratchpad = Self::team_scratchpad(multi_id);
        let multi = MultiSession {
            id: multi_id,
            workspace_id,
            title: title.trim().to_string(),
            preview_snippet: String::new(),
            created_at: multi_created_at,
            updated_at: multi_created_at,
            team_id: saved_team.as_ref().map(|t| t.id),
            archived: false,
            roles: roles.clone(),
            style,
            inline_instructions: inline_instructions.clone(),
        };

        let mut member_pairs: Vec<(Session, Vec<Message>)> = Vec::with_capacity(resolved.len());
        let mut team_members = Vec::with_capacity(resolved.len());
        for (idx, ((spec, _), handle)) in resolved.iter().zip(handles.iter()).enumerate() {
            let sid = SessionId::new();
            let session = Session {
                id: sid,
                workspace_id,
                provider_id: spec.provider_id,
                provider_session_id: None,
                origin: SessionOrigin::Xade,
                title: handle.clone(),
                preview_snippet: String::new(),
                model_id: spec.model_id.clone(),
                effort: spec.effort,
                sent_model_id: String::new(),
                sent_effort: spec.effort,
                auto_mode: spec.auto_mode,
                checks_enabled: source_checks,
                checks_announced: true,
                instructed_session: None,
                usage: UsageTotals::default(),
                created_at: multi_created_at,
                updated_at: multi_created_at,
                multi_session_id: Some(multi_id),
                agent_handle: Some(handle.clone()),
                schedule_status: None,
                archived: false,
                worktree_path: None,
                worktree_landed_at: None,
            };
            let msgs = if idx == 0 {
                filtered
                    .iter()
                    .enumerate()
                    .map(|(i, m)| Message {
                        id: Uuid::new_v4(),
                        session_id: sid,
                        seq: (i + 1) as i64,
                        role: m.role,
                        content_text: m.content_text.clone(),
                        thinking_text: None,
                        tool_name: None,
                        tool_use_id: None,
                        tool_payload_json: None,
                        is_error: false,
                        created_at: m.created_at,
                        provider_id: (m.role == Role::Assistant)
                            .then(|| m.provider_id.unwrap_or(source_provider_id)),
                        sender_handle: (m.role == Role::Assistant)
                            .then(|| seeded_assistant_sender.clone())
                            .flatten(),
                        starts_turn: m.starts_turn,
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let last_active = msgs.last().map(|m| m.created_at);
            team_members.push(Self::new_team_member(&session, handle.clone(), last_active));
            member_pairs.push((session, msgs));
        }
        let team_messages: Vec<TeamMessage> = filtered
            .iter()
            .filter(|m| m.role == Role::User)
            .enumerate()
            .map(|(i, m)| TeamMessage {
                id: Uuid::new_v4(),
                multi_session_id: multi_id,
                seq: (i + 1) as i64,
                kind: TeamMessageKind::User {
                    target: None,
                    delivery: Delivery::of(m),
                },
                content_text: m.content_text.clone(),
                created_at: m.created_at,
            })
            .collect();
        let providers: Vec<Arc<dyn AgentProvider>> = resolved
            .iter()
            .map(|(_, provider)| provider.clone())
            .collect();
        let prep = PromoteMultiPrep {
            source_session_id,
            workspace_id,
            cwd,
            multi,
            member_pairs,
            team_members,
            providers,
            saved_team,
            roles,
            style,
            scratchpad,
            team_messages,
            inline_instructions,
        };
        let builders = builders(prep.member_pairs.iter().map(|(s, _)| s), &prep.roles);
        if use_worktrees && !builders.is_empty() {
            if let Some(dir) = self.worktrees_dir.clone() {
                let chat_dir = dir.join(chat_worktree_dir(multi_id));
                let main = prep.cwd.clone();
                self.spawn_worktree_job(PendingWorktree::PromoteMulti(prep), async move {
                    create_builder_worktrees(main, chat_dir, builders).await
                });
                return;
            }
            self.emit(
                None,
                AppEventKind::Error(
                    "Builder worktrees were not created, so Builders share the main folder: no data folder is set."
                        .into(),
                ),
            );
        }
        self.finish_promote_to_multi(prep, HashMap::new()).await;
    }

    async fn finish_promote_to_multi(
        &mut self,
        prep: PromoteMultiPrep,
        worktree_paths: HashMap<SessionId, PathBuf>,
    ) {
        let PromoteMultiPrep {
            source_session_id,
            workspace_id,
            cwd,
            multi,
            mut member_pairs,
            team_members,
            providers,
            saved_team,
            roles,
            style,
            scratchpad,
            team_messages,
            inline_instructions,
        } = prep;
        for (session, _) in &mut member_pairs {
            if let Some(path) = worktree_paths.get(&session.id) {
                session.worktree_path = Some(path.clone());
            }
        }
        let worktrees = session_worktrees(member_pairs.iter().map(|(s, _)| s));
        let roster: Vec<(String, ProviderId, String)> = member_pairs
            .iter()
            .filter_map(|(s, _)| Some((s.agent_handle.clone()?, s.provider_id, s.model_id.clone())))
            .collect();
        let team_rules = team_preamble(
            &roster,
            scratchpad.as_deref(),
            self.team_steer,
            &roles,
            style,
            &worktrees,
        );
        let multi_id = multi.id;
        self.write(WriteOp::TouchWorkspace(workspace_id));
        if let Err(e) = self.writer.send(WriteOp::InsertMultiSessionWithHistory {
            multi: multi.clone(),
            members: member_pairs.clone(),
            team_messages: team_messages.clone(),
        }) {
            return self.emit(
                None,
                AppEventKind::Error(format!("Could not create the multi-session: {e}")),
            );
        }
        flush(&self.writer).await;
        let loaded = match self.reader.load_multi_session(multi_id).await {
            Ok(x) => x,
            Err(e) => {
                return self.emit(
                    None,
                    AppEventKind::Error(format!("Could not save the multi-session: {e}")),
                );
            }
        };

        let member0_label = member_pairs
            .first()
            .and_then(|(s, _)| s.agent_handle.clone())
            .or_else(|| roster.first().map(|(handle, _, _)| handle.clone()))
            .filter(|h| !h.is_empty())
            .map(|h| format!("@{h}"))
            .unwrap_or_else(|| "assistant".into());
        let history = member_pairs
            .first()
            .map(|(_, msgs)| transcript_sections(&[(msgs.as_slice(), &member0_label)]))
            .unwrap_or_default();
        let generation = self.next_team_gen;
        self.next_team_gen += 1;

        for ((session, msgs), provider) in member_pairs.iter().zip(providers) {
            let handoff = (!history.is_empty()).then(|| history.clone());
            self.member_to_team.insert(session.id, multi_id);
            self.settle(
                session.id,
                workspace_id,
                &cwd,
                session.worktree_path.as_deref(),
                saved_team.clone(),
            );
            self.dormant.insert(
                session.id,
                Dormant {
                    session: session.clone(),
                    cwd: session.worktree_path.clone().unwrap_or_else(|| cwd.clone()),
                    main_cwd: cwd.clone(),
                    provider,
                    next_seq: msgs.len() as i64 + 1,
                    handoff,
                    restart_history: None,
                    unstored: false,
                    team_rules: Some(team_rules.clone()),
                    team: Some((self.team_tx.clone(), generation)),
                    computer_use: None,
                    guest_reviews: Vec::new(),
                },
            );
        }
        self.teams.insert(
            multi_id,
            TeamState {
                multi: loaded.multi.clone(),
                generation,
                members: team_members,
                next_team_seq: team_messages.len() as i64 + 1,
                consecutive_hops: 0,
                broadcasts_paused: false,
                lead_noticed: false,
                last_pending_ids: None,
                inline_instructions,
            },
        );
        let member_ids: Vec<SessionId> = member_pairs.iter().map(|(s, _)| s.id).collect();
        self.emit(
            None,
            AppEventKind::MultiPromoted {
                source_session_id,
                multi: loaded.multi,
                members: member_pairs,
                team_messages,
            },
        );
        for sid in member_ids {
            self.emit(Some(sid), AppEventKind::Status(SessionStatus::Idle));
        }
        self.push_memory_snapshot(Place {
            workspace_id,
            cwd,
            worktree: None,
            team: saved_team,
        });
    }

    async fn open_multi(&mut self, multi_id: MultiSessionId) {
        if self.teams.contains_key(&multi_id) || self.is_opening(multi_id) {
            return;
        }
        let fail = |this: &Self, message: String| {
            this.emit(None, AppEventKind::MultiOpenFailed { multi_id, message });
        };
        // Flush earlier writes and wait for any closing member actors from a recent CloseMulti
        // so `--resume` never overlaps with an exiting child and `provider_session_id`/`next_seq`
        // are up to date.
        flush(&self.writer).await;
        let pre = match self.reader.load_multi_session(multi_id).await {
            Ok(x) => x,
            Err(e) => return fail(self, e.to_string()),
        };
        let mut waited_closing = false;
        for (s, _) in &pre.members {
            if let Some(tx) = self.closing_members.remove(&s.id) {
                waited_closing = true;
                if timeout(Duration::from_secs(10), tx.closed()).await.is_err() {
                    self.closing_members.insert(s.id, tx);
                    return fail(
                        self,
                        "Could not open the multi-session: previous instance is still closing."
                            .into(),
                    );
                }
            }
        }
        let loaded = if waited_closing {
            flush(&self.writer).await;
            match self.reader.load_multi_session(multi_id).await {
                Ok(x) => x,
                Err(e) => return fail(self, e.to_string()),
            }
        } else {
            pre
        };
        let cwd = match self.reader.list_workspaces().await {
            Ok(ws) => ws
                .into_iter()
                .find(|w| w.id == loaded.multi.workspace_id)
                .map(|w| w.root_path),
            Err(e) => return fail(self, e.to_string()),
        };
        let Some(cwd) = cwd else {
            return fail(self, "workspace not found".into());
        };
        let next_team_seq = match self.reader.max_team_seq(multi_id).await {
            Ok(seq) => seq + 1,
            Err(e) => return fail(self, format!("Could not open the multi-session: {e}")),
        };
        let saved_team = self
            .resolve_team(loaded.multi.team_id)
            .await
            .map(|(team, _, _, _)| team);
        // Each missing worktree with its working folder and own root, or `None` when it is not
        // this app's to create.
        let missing: Vec<(SessionId, PathBuf, Option<PathBuf>)> = loaded
            .members
            .iter()
            .filter_map(|(session, _)| {
                let working = session.worktree_path.as_ref()?;
                let root = worktree_root(self.worktrees_dir.as_deref(), working);
                let there = root.as_ref().unwrap_or(working).exists();
                (!there).then(|| (session.id, working.clone(), root))
            })
            .collect();
        let prep = OpenMultiPrep {
            multi_id,
            loaded,
            cwd,
            next_team_seq,
            saved_team,
        };
        if !missing.is_empty() {
            let main = prep.cwd.clone();
            self.spawn_worktree_job(PendingWorktree::OpenMulti(prep), async move {
                let mut results = HashMap::new();
                for (sid, working, root) in missing {
                    let result = match root {
                        Some(root) => crate::worktree::ensure_root(&main, &root, &working)
                            .await
                            .map_err(|e| e.to_string()),
                        None => Err(
                            "its folder is missing and is not in Xade Code's data folder"
                                .to_string(),
                        ),
                    };
                    results.insert(sid, result);
                }
                WorktreeJobResult::Reopened(results)
            });
            return;
        }
        self.finish_open_multi(prep, HashMap::new()).await;
    }

    async fn finish_open_multi(
        &mut self,
        prep: OpenMultiPrep,
        worktree_results: HashMap<SessionId, Result<PathBuf, String>>,
    ) {
        let OpenMultiPrep {
            multi_id,
            mut loaded,
            cwd,
            next_team_seq,
            saved_team,
        } = prep;
        let mut failed: HashMap<SessionId, String> = HashMap::new();
        for (session, _) in &mut loaded.members {
            match worktree_results.get(&session.id) {
                Some(Ok(path)) => session.worktree_path = Some(path.clone()),
                Some(Err(e)) => {
                    failed.insert(session.id, e.clone());
                }
                None => {}
            }
        }
        let roster: Vec<(String, ProviderId, String)> = loaded
            .members
            .iter()
            .map(|(s, _)| {
                (
                    s.agent_handle.clone().unwrap_or_default(),
                    s.provider_id,
                    s.model_id.clone(),
                )
            })
            .collect();
        let worktrees = session_worktrees(
            loaded
                .members
                .iter()
                .filter(|(s, _)| !failed.contains_key(&s.id))
                .map(|(s, _)| s),
        );
        let scratchpad = Self::team_scratchpad(multi_id);
        let team_rules = team_preamble(
            &roster,
            scratchpad.as_deref(),
            self.team_steer,
            &loaded.multi.roles,
            loaded.multi.style,
            &worktrees,
        );
        let generation = self.next_team_gen;
        self.next_team_gen += 1;

        // Seeded history from a promoted single session lives on member 0 with timestamps
        // `<= multi.created_at`; any other member that still has no `provider_session_id`
        // receives that pre-promotion history ahead of its own transcript on its next turn.
        let mut team_members = Vec::with_capacity(loaded.members.len());
        let mut status_events = Vec::with_capacity(loaded.members.len());
        for (idx, (session, msgs)) in loaded.members.iter().enumerate() {
            let handle = session.agent_handle.clone().unwrap_or_default();
            let next_seq = msgs.last().map_or(1, |m| m.seq + 1);
            let handoff = member_handoff(&loaded.members, idx, loaded.multi.created_at);
            self.member_to_team.insert(session.id, multi_id);
            self.settle(
                session.id,
                loaded.multi.workspace_id,
                &cwd,
                session.worktree_path.as_deref(),
                saved_team.clone(),
            );
            let status = if let Some(reason) = failed.get(&session.id) {
                SessionStatus::Error(format!(
                    "Could not recreate the Builder's worktree: {reason}"
                ))
            } else {
                match self.provider(session.provider_id) {
                    Some(provider) => {
                        self.dormant.insert(
                            session.id,
                            Dormant {
                                session: session.clone(),
                                cwd: session.worktree_path.clone().unwrap_or_else(|| cwd.clone()),
                                main_cwd: cwd.clone(),
                                provider,
                                next_seq,
                                handoff,
                                restart_history: None,
                                unstored: false,
                                team_rules: Some(team_rules.clone()),
                                team: Some((self.team_tx.clone(), generation)),
                                computer_use: None,
                                guest_reviews: Vec::new(),
                            },
                        );
                        SessionStatus::Idle
                    }
                    None => SessionStatus::Error("unknown provider".into()),
                }
            };
            status_events.push((session.id, status.clone()));
            let last_active = msgs.last().map(|m| m.created_at);
            let mut member = Self::new_team_member(session, handle, last_active);
            member.status = status;
            team_members.push(member);
        }
        self.write(WriteOp::TouchWorkspace(loaded.multi.workspace_id));
        self.push_memory_snapshot(Place {
            workspace_id: loaded.multi.workspace_id,
            cwd,
            worktree: None,
            team: saved_team,
        });
        self.teams.insert(
            multi_id,
            TeamState {
                multi: loaded.multi.clone(),
                generation,
                members: team_members,
                next_team_seq,
                consecutive_hops: 0,
                broadcasts_paused: false,
                lead_noticed: false,
                last_pending_ids: None,
                inline_instructions: loaded.multi.inline_instructions.clone(),
            },
        );
        self.emit(
            None,
            AppEventKind::MultiOpened {
                multi: loaded.multi,
                members: loaded.members,
                team_messages: loaded.team_messages,
            },
        );
        for (sid, status) in status_events {
            self.emit(Some(sid), AppEventKind::Status(status));
        }
    }

    /// The created worktrees, or none after telling the user why the Builders share a folder.
    fn created_worktrees(&self, result: WorktreeJobResult) -> HashMap<SessionId, PathBuf> {
        match result {
            WorktreeJobResult::Created(paths) => paths,
            WorktreeJobResult::Failed(reason) => {
                self.emit(
                    None,
                    AppEventKind::Error(format!(
                        "Builder worktrees were not created, so Builders share the main folder: {reason}"
                    )),
                );
                HashMap::new()
            }
            WorktreeJobResult::Reopened(_)
            | WorktreeJobResult::Ensured(_)
            | WorktreeJobResult::Removed { .. }
            | WorktreeJobResult::Cleaned { .. } => HashMap::new(),
        }
    }

    /// Whether this chat waits for its worktrees before it opens.
    fn is_opening(&self, multi_id: MultiSessionId) -> bool {
        self.pending_worktrees.values().any(
            |pending| matches!(pending, PendingWorktree::OpenMulti(prep) if prep.multi_id == multi_id),
        )
    }

    async fn on_worktree_done(&mut self, done: WorktreeDone) {
        let Some(pending) = self.pending_worktrees.remove(&done.job) else {
            return;
        };
        match pending {
            PendingWorktree::CreateMulti(prep) => {
                let paths = self.created_worktrees(done.result);
                self.finish_create_multi(prep, paths).await;
            }
            PendingWorktree::PromoteMulti(prep) => {
                let paths = self.created_worktrees(done.result);
                self.finish_promote_to_multi(prep, paths).await;
            }
            PendingWorktree::OpenMulti(prep) => {
                let results = match done.result {
                    WorktreeJobResult::Reopened(results) => results,
                    WorktreeJobResult::Failed(reason) => prep
                        .loaded
                        .members
                        .iter()
                        .filter_map(|(s, _)| {
                            s.worktree_path
                                .as_ref()
                                .map(|_| (s.id, Err(reason.clone())))
                        })
                        .collect(),
                    WorktreeJobResult::Created(_)
                    | WorktreeJobResult::Ensured(_)
                    | WorktreeJobResult::Removed { .. }
                    | WorktreeJobResult::Cleaned { .. } => HashMap::new(),
                };
                self.finish_open_multi(prep, results).await;
            }
            PendingWorktree::Wake { id, dormant } => {
                let result = match done.result {
                    WorktreeJobResult::Ensured(result) => result,
                    WorktreeJobResult::Failed(reason) => Err(reason),
                    _ => Err("worktree recreation returned no result".into()),
                };
                match result {
                    Ok(()) => {
                        let Some(cmds) = self.pending_wake_cmds.remove(&id) else {
                            return;
                        };
                        self.dormant.insert(id, *dormant);
                        for cmd in cmds {
                            self.forward(id, cmd).await;
                        }
                    }
                    Err(reason) => {
                        self.pending_wake_cmds.remove(&id);
                        let err = SessionStatus::Error(format!(
                            "Could not recreate the Builder's worktree: {reason}"
                        ));
                        if let Some(&multi_id) = self.member_to_team.get(&id) {
                            if let Some(team) = self.teams.get_mut(&multi_id) {
                                if let Some(member) = team.member_mut(id) {
                                    member.status = err.clone();
                                }
                            }
                        }
                        self.emit(Some(id), AppEventKind::Status(err));
                    }
                }
            }
            PendingWorktree::Remove { session_id } => {
                let WorktreeJobResult::Removed {
                    session_id: done_id,
                    path,
                    removed,
                    reason,
                    busy,
                    released,
                } = done.result
                else {
                    return;
                };
                self.pending_removals.remove(&session_id);
                let cmds = self
                    .pending_wake_cmds
                    .remove(&session_id)
                    .unwrap_or_default();
                let open = self.member_to_team.contains_key(&session_id);
                if !busy {
                    if released {
                        self.live.remove(&session_id);
                        if open {
                            self.ensure_dormant_after_release(session_id).await;
                        }
                    }
                    if open {
                        if let Some(&multi_id) = self.member_to_team.get(&session_id) {
                            if let Some(member) = self
                                .teams
                                .get_mut(&multi_id)
                                .and_then(|t| t.member_mut(session_id))
                            {
                                member.status = SessionStatus::Idle;
                                member.background = 0;
                                member.suppress_broadcasts = false;
                            }
                        }
                    }
                }
                self.emit(
                    Some(done_id),
                    AppEventKind::WorktreeRemoved {
                        session_id: done_id,
                        path,
                        kept: if removed {
                            None
                        } else {
                            Some(reason.unwrap_or_else(|| "in use".to_string()))
                        },
                    },
                );
                for cmd in cmds {
                    self.forward(done_id, cmd).await;
                }
            }
            PendingWorktree::Clean { pending_open } => {
                let WorktreeJobResult::Cleaned {
                    removed,
                    kept,
                    finished,
                } = done.result
                else {
                    return;
                };
                for sid in pending_open {
                    self.pending_removals.remove(&sid);
                    let cmds = self.pending_wake_cmds.remove(&sid).unwrap_or_default();
                    let fin = finished.iter().find(|f| f.session_id == sid);
                    if let Some(fin) = fin {
                        if !fin.busy {
                            if fin.released {
                                self.live.remove(&sid);
                                self.ensure_dormant_after_release(sid).await;
                            }
                            if let Some(&multi_id) = self.member_to_team.get(&sid) {
                                if let Some(member) = self
                                    .teams
                                    .get_mut(&multi_id)
                                    .and_then(|t| t.member_mut(sid))
                                {
                                    member.status = SessionStatus::Idle;
                                    member.background = 0;
                                    member.suppress_broadcasts = false;
                                }
                            }
                        }
                    } else if let Some(&multi_id) = self.member_to_team.get(&sid) {
                        if let Some(member) = self
                            .teams
                            .get_mut(&multi_id)
                            .and_then(|t| t.member_mut(sid))
                        {
                            member.status = SessionStatus::Idle;
                        }
                    }
                    for cmd in cmds {
                        self.forward(sid, cmd).await;
                    }
                }
                self.emit(None, AppEventKind::WorktreesCleaned { removed, kept });
            }
        }
    }

    /// Rebuilds a dormant entry for an open team member after its live actor was stopped, so it
    /// wakes on the next message (and recreates its removed worktree).
    async fn ensure_dormant_after_release(&mut self, session_id: SessionId) {
        if self.dormant.contains_key(&session_id) {
            return;
        }
        let Some(&multi_id) = self.member_to_team.get(&session_id) else {
            return;
        };
        let Some(place) = self.places.get(&session_id).cloned() else {
            return;
        };
        flush(&self.writer).await;
        let (session, messages) = match self.reader.load_session(session_id).await {
            Ok(x) => x,
            Err(_) => return,
        };
        let Some(provider) = self.provider(session.provider_id) else {
            return;
        };
        let Some((generation, roster, roles, style)) = self.teams.get(&multi_id).map(|team| {
            (
                team.generation,
                team.members
                    .iter()
                    .map(|m| (m.handle.clone(), m.provider_id, m.model_id.clone()))
                    .collect::<Vec<_>>(),
                team.multi.roles.clone(),
                team.multi.style,
            )
        }) else {
            return;
        };
        let worktrees: Vec<(String, String)> = self
            .teams
            .get(&multi_id)
            .map(|team| {
                team.members
                    .iter()
                    .filter_map(|member| {
                        let place = self.places.get(&member.session_id)?;
                        let path = place.worktree.as_ref()?;
                        Some((member.handle.clone(), path.display().to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let scratchpad = Self::team_scratchpad(multi_id);
        let team_rules = team_preamble(
            &roster,
            scratchpad.as_deref(),
            self.team_steer,
            &roles,
            style,
            &worktrees,
        );
        let next_seq = messages.last().map_or(1, |m| m.seq + 1);
        let cwd = place.work_dir().to_path_buf();
        let main_cwd = place.cwd.clone();
        self.dormant.insert(
            session_id,
            Dormant {
                session: session.clone(),
                cwd,
                main_cwd,
                provider,
                next_seq,
                handoff: None,
                restart_history: None,
                unstored: false,
                team_rules: Some(team_rules),
                computer_use: None,
                team: Some((self.team_tx.clone(), generation)),
                guest_reviews: Vec::new(),
            },
        );
        if let Some(member) = self
            .teams
            .get_mut(&multi_id)
            .and_then(|t| t.member_mut(session_id))
        {
            member.provider_session_id = session.provider_session_id;
            member.context_tokens_used = session.usage.context_tokens_used;
            member.context_window_max = session.usage.context_window_max;
            member.background = 0;
            member.suppress_broadcasts = false;
            member.status = SessionStatus::Idle;
        }
    }

    /// Lands the Builder's worktree for the user's button, off the manager loop.
    fn land_worktree(&mut self, session_id: SessionId) {
        let fail = |this: &Self, msg: String| {
            this.emit(Some(session_id), AppEventKind::Error(msg));
        };
        let Some(&multi_id) = self.member_to_team.get(&session_id) else {
            return fail(self, "This Builder is not open.".into());
        };
        let Some((handle, busy)) = self
            .teams
            .get(&multi_id)
            .and_then(|t| t.member(session_id))
            .map(|m| (m.handle.clone(), m.busy()))
        else {
            return fail(self, "This Builder is not open.".into());
        };
        let Some(place) = self.places.get(&session_id).cloned() else {
            return fail(self, "This Builder is not open.".into());
        };
        let Some(working) = place.worktree.clone() else {
            return fail(self, land_no_worktree_text(&handle));
        };
        let Some(root) = worktree_root(self.worktrees_dir.as_deref(), &working) else {
            return fail(
                self,
                format!("@{handle}'s worktree folder is not in Xade Code's data folder."),
            );
        };
        if busy || self.pending_removals.contains(&session_id) {
            return fail(self, land_busy_text(&handle));
        }
        if is_landing(&self.landings, session_id) {
            return fail(self, format!("@{handle} is already being landed."));
        }
        let hold = LandingHold::new(&self.landings, session_id, self.team_tx.clone());
        let main_cwd = place.cwd;
        let writer = self.writer.clone();
        let events = self.events.clone();
        let task = tokio::spawn(async move {
            let _hold = hold;
            let landed = |files| async {
                let at = OffsetDateTime::now_utc();
                let _ = writer.send(WriteOp::SetWorktreeLandedAt {
                    session_id,
                    at: Some(at),
                });
                crate::flush(&writer).await;
                let _ = events.send(AppEvent {
                    session_id: Some(session_id),
                    kind: AppEventKind::WorktreeLanded {
                        session_id,
                        at,
                        files,
                    },
                });
            };
            let result = crate::worktree::land(&main_cwd, &root).await;
            match result {
                Ok(crate::worktree::Land::Landed { files }) => landed(files).await,
                // Everything is in the main folder already, so the card stops asking to land.
                Ok(crate::worktree::Land::Nothing) => landed(Vec::new()).await,
                Ok(crate::worktree::Land::Conflict { files }) => {
                    let _ = events.send(AppEvent {
                        session_id: Some(session_id),
                        kind: AppEventKind::Error(land_conflict_text(&handle, &files)),
                    });
                }
                Ok(crate::worktree::Land::MainChanged) => {
                    let _ = events.send(AppEvent {
                        session_id: Some(session_id),
                        kind: AppEventKind::Error(
                            "The main folder changed while landing. Land again.".to_string(),
                        ),
                    });
                }
                Err(e) => {
                    let _ = events.send(AppEvent {
                        session_id: Some(session_id),
                        kind: AppEventKind::Error(land_error_text(&handle, &e.to_string())),
                    });
                }
            }
        });
        self.tasks.retain(|t| !t.is_finished());
        self.tasks.push(tokio::spawn(supervise(
            task,
            "A worktree landing",
            Some(session_id),
            self.events.clone(),
            None,
        )));
    }

    /// Removes a Builder's worktree folder for the user's button, off the manager loop.
    async fn remove_worktree(&mut self, session_id: SessionId) {
        let open_member = self
            .member_to_team
            .get(&session_id)
            .copied()
            .and_then(|mid| {
                self.teams
                    .get(&mid)
                    .and_then(|t| t.member(session_id).map(TeamMember::busy))
            });
        let (working, main_cwd, open, orphan) = if let Some(busy) = open_member {
            let Some(place) = self.places.get(&session_id).cloned() else {
                self.emit(
                    Some(session_id),
                    AppEventKind::WorktreeRemoved {
                        session_id,
                        path: PathBuf::new(),
                        kept: Some("in use".to_string()),
                    },
                );
                return;
            };
            let Some(working) = place.worktree.clone() else {
                self.emit(
                    Some(session_id),
                    AppEventKind::WorktreeRemoved {
                        session_id,
                        path: PathBuf::new(),
                        kept: Some("no worktree".to_string()),
                    },
                );
                return;
            };
            let busy = busy
                || is_landing(&self.landings, session_id)
                || self.pending_removals.contains(&session_id);
            if busy {
                self.emit(
                    Some(session_id),
                    AppEventKind::WorktreeRemoved {
                        session_id,
                        path: working,
                        kept: Some("in use".to_string()),
                    },
                );
                return;
            }
            (working, place.cwd, true, false)
        } else {
            let Ok((session, _)) = self.reader.load_session(session_id).await else {
                self.emit(
                    Some(session_id),
                    AppEventKind::WorktreeRemoved {
                        session_id,
                        path: PathBuf::new(),
                        kept: Some("session not found".to_string()),
                    },
                );
                return;
            };
            let Some(working) = session.worktree_path.clone() else {
                self.emit(
                    Some(session_id),
                    AppEventKind::WorktreeRemoved {
                        session_id,
                        path: PathBuf::new(),
                        kept: Some("no worktree".to_string()),
                    },
                );
                return;
            };
            if is_landing(&self.landings, session_id) || self.pending_removals.contains(&session_id)
            {
                self.emit(
                    Some(session_id),
                    AppEventKind::WorktreeRemoved {
                        session_id,
                        path: working,
                        kept: Some("in use".to_string()),
                    },
                );
                return;
            }
            let main_cwd = self
                .reader
                .list_workspaces()
                .await
                .ok()
                .and_then(|ws| {
                    ws.into_iter()
                        .find(|w| w.id == session.workspace_id)
                        .map(|w| w.root_path)
                })
                .unwrap_or_default();
            let orphan = main_cwd.as_os_str().is_empty();
            (working, main_cwd, false, orphan)
        };
        let Some(root) = worktree_root(self.worktrees_dir.as_deref(), &working) else {
            self.emit(
                Some(session_id),
                AppEventKind::WorktreeRemoved {
                    session_id,
                    path: working,
                    kept: Some("the Builder's folder is not in Xade Code's data folder".into()),
                },
            );
            return;
        };
        self.pending_removals.insert(session_id);
        let tx = if open {
            self.live.get(&session_id).map(|a| a.tx.clone())
        } else {
            None
        };
        let task = async move {
            let (busy, released) = stop_actor(tx).await;
            let (removed, reason) = if busy {
                (false, Some("in use".to_string()))
            } else if orphan {
                remove_orphan_outcome(&root).await
            } else {
                remove_worktree_outcome(&main_cwd, &root).await
            };
            WorktreeJobResult::Removed {
                session_id,
                path: working,
                removed,
                reason,
                busy,
                released,
            }
        };
        self.spawn_worktree_job(PendingWorktree::Remove { session_id }, task);
    }

    /// Cleans worktree folders under `<data dir>/worktrees`, off the manager loop.
    async fn clean_worktrees(&mut self) {
        let Some(base) = self.worktrees_dir.clone() else {
            self.emit(
                None,
                AppEventKind::WorktreesCleaned {
                    removed: 0,
                    kept: Vec::new(),
                },
            );
            return;
        };
        let mut open = Vec::new();
        for team in self.teams.values() {
            for m in &team.members {
                let Some(place) = self.places.get(&m.session_id) else {
                    continue;
                };
                let Some(working) = place.worktree.clone() else {
                    continue;
                };
                let Some(root) = worktree_root(self.worktrees_dir.as_deref(), &working) else {
                    continue;
                };
                let busy = m.busy()
                    || is_landing(&self.landings, m.session_id)
                    || self.pending_removals.contains(&m.session_id);
                let tx = if busy {
                    None
                } else {
                    self.live.get(&m.session_id).map(|a| a.tx.clone())
                };
                open.push(OpenCleanSession {
                    session_id: m.session_id,
                    working,
                    root,
                    main_cwd: place.cwd.clone(),
                    busy: busy.then(|| "in use".to_string()),
                    tx,
                });
            }
        }
        let pending_open: Vec<SessionId> = open
            .iter()
            .filter(|o| o.busy.is_none())
            .map(|o| o.session_id)
            .collect();
        for sid in &pending_open {
            self.pending_removals.insert(*sid);
        }
        let reader = self.reader.clone();
        self.spawn_worktree_job(
            PendingWorktree::Clean { pending_open },
            scan_clean_worktrees(base, reader, open),
        );
    }

    async fn send_multi(
        &mut self,
        multi_id: MultiSessionId,
        text: String,
        steer: bool,
        context: Option<String>,
    ) {
        let (body, target, targets, renamed, tm, message_id, unpaused) = {
            let Some(team) = self.teams.get_mut(&multi_id) else {
                return self.emit(
                    None,
                    AppEventKind::Error("multi-session is not open".into()),
                );
            };
            let handles = team.handles();
            let (target, body) = parse_user_target(&text, &handles);
            if body.is_empty() {
                return;
            }
            let body = body.to_string();

            let renamed = if team.multi.title.is_empty() {
                let derived = Session::derive_title(&body);
                if !derived.is_empty() {
                    team.multi.title = derived.clone();
                    Some(derived)
                } else {
                    None
                }
            } else {
                None
            };

            // How the prompt will reach the members that are busy, decided from the same
            // statuses the dispatch below reads: steered wins over queued; idle members take it
            // as a normal turn and leave it unmarked.
            let mut delivery = None;
            for m in team
                .members
                .iter()
                .filter(|m| target.as_deref().is_none_or(|t| t == m.handle))
            {
                match &m.status {
                    SessionStatus::Streaming if steer => delivery = Some(Delivery::Steered),
                    SessionStatus::Starting
                    | SessionStatus::Streaming
                    | SessionStatus::NeedsApproval => {
                        delivery = delivery.or(Some(Delivery::Queued));
                    }
                    _ => {}
                }
            }
            let message_id = Uuid::new_v4();
            let tm = TeamMessage {
                id: message_id,
                multi_session_id: multi_id,
                seq: team.next_team_seq,
                kind: TeamMessageKind::User {
                    target: target.clone(),
                    delivery,
                },
                content_text: body.clone(),
                created_at: OffsetDateTime::now_utc(),
            };
            team.next_team_seq += 1;

            // Fresh user input resets the agent-to-agent hop counter.
            team.consecutive_hops = 0;
            team.lead_noticed = false;
            let unpaused = std::mem::replace(&mut team.broadcasts_paused, false);

            let targets: Vec<SessionId> = team
                .members
                .iter()
                .filter(|m| target.as_deref().is_none_or(|t| t == m.handle))
                .map(|m| m.session_id)
                .collect();
            (body, target, targets, renamed, tm, message_id, unpaused)
        };

        if let Some(title) = renamed {
            self.write(WriteOp::UpdateMultiSessionTitle {
                id: multi_id,
                title: title.clone(),
            });
            self.emit(None, AppEventKind::MultiRenamed { multi_id, title });
        }
        self.write(WriteOp::InsertTeamMessage(tm.clone()));
        self.emit(
            None,
            AppEventKind::MultiTeamMessage {
                multi_id,
                message: tm,
            },
        );
        if unpaused {
            self.emit(
                None,
                AppEventKind::MultiBroadcastPaused {
                    multi_id,
                    paused: false,
                    hops: 0,
                },
            );
        }

        // A user message to a Lead in Error gets it going again; queued broadcasts wait for its
        // next turn end rather than waking it themselves. Other failed members stay as today.
        for sid in &targets {
            let lead_errored = self
                .teams
                .get(&multi_id)
                .and_then(|team| {
                    let member = team.member(*sid)?;
                    let is_lead = team
                        .multi
                        .leader()
                        .is_some_and(|lead| lead.eq_ignore_ascii_case(&member.handle));
                    (is_lead && matches!(member.status, SessionStatus::Error(_))).then_some(())
                })
                .is_some();
            if lead_errored {
                self.revive_error_member(multi_id, *sid).await;
            }
        }

        enum Action {
            Dispatch {
                delivery: Option<Delivery>,
                dispatch_seq: u64,
                epoch: u64,
            },
            Refresh {
                pending: PendingDispatch,
            },
        }
        let dir_ready = self.forks_dir.is_some();
        let now = OffsetDateTime::now_utc();
        let wave = wave_snapshot();
        let mut delivered_any = false;
        for sid in &targets {
            let action = {
                let Some(team) = self.teams.get_mut(&multi_id) else {
                    break;
                };
                let Some(member) = team.member_mut(*sid) else {
                    continue;
                };
                match &member.status {
                    SessionStatus::Idle => {
                        let refresh = refresh_needed(member, dir_ready, now);
                        // Optimistically mark busy and bump dispatch_seq so broadcasts queue
                        // and any stale Idle from an earlier turn is ignored.
                        member.dispatch_seq += 1;
                        member.suppress_broadcasts = false;
                        member.awaiting_lead_report = false;
                        delivered_any = true;
                        if refresh {
                            member.status = SessionStatus::Starting;
                            Some(Action::Refresh {
                                pending: PendingDispatch::User {
                                    team_message_id: message_id,
                                    text: body.clone(),
                                    delivery: None,
                                    context: context.clone(),
                                    dispatch_seq: member.dispatch_seq,
                                    epoch: member.interrupt_epoch,
                                },
                            })
                        } else {
                            member.status = SessionStatus::Streaming;
                            Some(Action::Dispatch {
                                delivery: None,
                                dispatch_seq: member.dispatch_seq,
                                epoch: member.interrupt_epoch,
                            })
                        }
                    }
                    SessionStatus::Streaming if steer => {
                        member.dispatch_seq += 1;
                        member.suppress_broadcasts = false;
                        delivered_any = true;
                        Some(Action::Dispatch {
                            delivery: Some(Delivery::Steered),
                            dispatch_seq: member.dispatch_seq,
                            epoch: member.interrupt_epoch,
                        })
                    }
                    SessionStatus::Starting
                    | SessionStatus::Streaming
                    | SessionStatus::NeedsApproval => {
                        member.queued_user.push_back(PendingUserMsg {
                            team_message_id: message_id,
                            text: body.clone(),
                            context: context.clone(),
                        });
                        delivered_any = true;
                        None
                    }
                    SessionStatus::Error(_) | SessionStatus::Closed => None,
                }
            };
            match action {
                Some(Action::Dispatch {
                    delivery,
                    dispatch_seq,
                    epoch,
                }) => {
                    let snapshot = if self.has_worktree(*sid) {
                        wave_snapshot()
                    } else {
                        wave.clone()
                    };
                    self.forward(
                        *sid,
                        ActorCmd::SendTeamUser {
                            team_message_id: message_id,
                            text: body.clone(),
                            delivery,
                            context: context.clone(),
                            dispatch_seq,
                            epoch,
                            snapshot,
                        },
                    )
                    .await;
                }
                Some(Action::Refresh { pending }) => {
                    self.start_refresh(multi_id, *sid, pending).await
                }
                None => {}
            }
        }
        if !delivered_any {
            let err_sid = (targets.len() == 1).then(|| targets[0]);
            self.emit(
                err_sid,
                AppEventKind::Error(if target.is_some() {
                    "member session is not running".into()
                } else {
                    "no active team members available".into()
                }),
            );
        }

        // If this user turn unpaused broadcasts, drain any non-target Idle members that still
        // hold queued broadcasts so nothing is left stranded.
        if unpaused {
            let stranded: Vec<SessionId> = self
                .teams
                .get(&multi_id)
                .map(|t| {
                    t.members
                        .iter()
                        .filter(|m| {
                            m.status == SessionStatus::Idle && !m.queued_broadcasts.is_empty()
                        })
                        .map(|m| m.session_id)
                        .collect()
                })
                .unwrap_or_default();
            self.drain_wave(multi_id, &stranded, false).await;
        }
    }

    /// Removes the one queued item carrying `id`, if any.
    fn take_by_message_id<T>(
        queue: &mut VecDeque<T>,
        id: Uuid,
        get: impl Fn(&T) -> Uuid,
    ) -> Option<T> {
        let index = queue.iter().position(|item| get(item) == id)?;
        queue.remove(index)
    }

    /// Steers one waiting Team feed message now, whether it is held by its sender or queued on
    /// its recipients, without changing the hop counter, pause state, or auto-steer limits.
    async fn steer_team_message(&mut self, multi_id: MultiSessionId, message_id: Uuid) {
        let team_steer = self.team_steer;
        enum Forward {
            Broadcast {
                sid: SessionId,
                batch: Vec<PendingBroadcast>,
                dispatch_seq: u64,
                epoch: u64,
            },
            User {
                sid: SessionId,
                msg: PendingUserMsg,
                dispatch_seq: u64,
                epoch: u64,
            },
        }
        let mut forwards = Vec::new();
        let mut idle_wakes: Vec<(SessionId, VecDeque<PendingBroadcast>)> = Vec::new();
        let mut steered_any = false;
        let status_summary: String;
        let lead: Option<String>;
        let open: bool;
        {
            let Some(team) = self.teams.get_mut(&multi_id) else {
                return;
            };
            lead = team.multi.leader().map(str::to_string);
            open = team.multi.open_discussion();
            // A broadcast still held by its sender becomes queued on every live target first.
            let held_loc = team.members.iter().enumerate().find_map(|(i, m)| {
                m.held
                    .iter()
                    .position(|b| b.team_message_id == message_id)
                    .map(|j| (i, j))
            });
            if let Some((si, hi)) = held_loc {
                let item = team.members[si].held[hi].clone();
                let sender_sid = team.members[si].session_id;
                let mut targets = Vec::new();
                for (i, m) in team.members.iter().enumerate() {
                    if m.session_id == sender_sid || matches!(m.status, SessionStatus::Closed) {
                        continue;
                    }
                    let is_lead = lead
                        .as_deref()
                        .is_some_and(|lead| lead.eq_ignore_ascii_case(&m.handle));
                    if matches!(m.status, SessionStatus::Error(_)) && !is_lead {
                        continue;
                    }
                    if !item.targets.is_empty() && !item.targets.contains(&m.handle) {
                        continue;
                    }
                    if m.suppress_broadcasts {
                        return;
                    }
                    targets.push(i);
                }
                if targets.is_empty() {
                    return;
                }
                team.members[si].held.remove(hi);
                for i in targets {
                    team.members[i].queued_broadcasts.push_back(item.clone());
                }
            }
            status_summary = team.status_summary();
            for i in 0..team.members.len() {
                let sid = team.members[i].session_id;
                let status = team.members[i].status.clone();
                let suppress = team.members[i].suppress_broadcasts;
                let has_broadcast = team.members[i]
                    .queued_broadcasts
                    .iter()
                    .any(|b| b.team_message_id == message_id);
                let has_user = team.members[i]
                    .queued_user
                    .iter()
                    .any(|u| u.team_message_id == message_id);
                if has_broadcast {
                    if status == SessionStatus::Streaming && !suppress {
                        if let Some(item) = Self::take_by_message_id(
                            &mut team.members[i].queued_broadcasts,
                            message_id,
                            |b| b.team_message_id,
                        ) {
                            let batch = vec![item];
                            let from_lead =
                                batch_from_lead(&batch, lead.as_deref(), &team.members[i].handle);
                            team.members[i].awaiting_lead_report |= from_lead;
                            team.members[i].dispatch_seq += 1;
                            forwards.push(Forward::Broadcast {
                                sid,
                                batch,
                                dispatch_seq: team.members[i].dispatch_seq,
                                epoch: team.members[i].interrupt_epoch,
                            });
                            steered_any = true;
                        }
                    } else if status == SessionStatus::Idle {
                        if let Some(item) = Self::take_by_message_id(
                            &mut team.members[i].queued_broadcasts,
                            message_id,
                            |b| b.team_message_id,
                        ) {
                            let saved_broadcasts =
                                std::mem::take(&mut team.members[i].queued_broadcasts);
                            team.members[i].queued_broadcasts.push_back(item);
                            idle_wakes.push((sid, saved_broadcasts));
                        }
                    }
                } else if has_user && status == SessionStatus::Streaming && !suppress {
                    if let Some(msg) = Self::take_by_message_id(
                        &mut team.members[i].queued_user,
                        message_id,
                        |u| u.team_message_id,
                    ) {
                        team.members[i].dispatch_seq += 1;
                        forwards.push(Forward::User {
                            sid,
                            msg,
                            dispatch_seq: team.members[i].dispatch_seq,
                            epoch: team.members[i].interrupt_epoch,
                        });
                        steered_any = true;
                    }
                }
            }
        }
        for forward in forwards {
            match forward {
                Forward::Broadcast {
                    sid,
                    batch,
                    dispatch_seq,
                    epoch,
                } => {
                    self.forward(
                        sid,
                        ActorCmd::SendBroadcast {
                            batch,
                            status_summary: status_summary.clone(),
                            dispatch_seq,
                            epoch,
                            snapshot: wave_snapshot(),
                            steer: true,
                            steer_enabled: team_steer,
                            lead: lead.clone(),
                            open,
                        },
                    )
                    .await;
                }
                Forward::User {
                    sid,
                    msg,
                    dispatch_seq,
                    epoch,
                } => {
                    self.forward(
                        sid,
                        ActorCmd::SendTeamUser {
                            team_message_id: msg.team_message_id,
                            text: msg.text,
                            delivery: Some(Delivery::Steered),
                            context: msg.context,
                            dispatch_seq,
                            epoch,
                            snapshot: wave_snapshot(),
                        },
                    )
                    .await;
                }
            }
        }
        for (sid, saved_broadcasts) in idle_wakes {
            self.drain_wave(multi_id, &[sid], true).await;
            if let Some(member) = self
                .teams
                .get_mut(&multi_id)
                .and_then(|t| t.member_mut(sid))
            {
                let leftover = std::mem::take(&mut member.queued_broadcasts);
                member.queued_broadcasts = saved_broadcasts;
                member.queued_broadcasts.extend(leftover);
            }
        }
        if steered_any {
            self.write(WriteOp::UpdateTeamMessageDelivery {
                id: message_id,
                delivery: Delivery::Steered,
            });
            self.emit(
                None,
                AppEventKind::MultiTeamMessageDelivery {
                    multi_id,
                    message_id,
                    delivery: Delivery::Steered,
                },
            );
        }
    }

    async fn on_refreshed(
        &mut self,
        multi_id: MultiSessionId,
        generation: u64,
        session_id: SessionId,
        run: u64,
        result: Result<(), String>,
    ) {
        let refresh = {
            let Some(team) = self.teams.get_mut(&multi_id) else {
                return;
            };
            if team.generation != generation {
                return;
            }
            let Some(member) = team.member_mut(session_id) else {
                return;
            };
            if member.refresh.as_ref().is_none_or(|r| r.run != run) {
                return;
            }
            member.refresh.take()
        };
        let Some(refresh) = refresh else {
            return;
        };
        if let Err(e) = result {
            tracing::warn!(error = %e, "context refresh failed; keeping the existing session");
            self.mark_refresh_failed(multi_id, session_id);
            self.dispatch_pending(multi_id, session_id, refresh.pending)
                .await;
            return;
        }
        flush(&self.writer).await;
        let (mut session, messages) = match self.reader.load_session(session_id).await {
            Ok(x) => x,
            Err(e) => {
                tracing::warn!(error = %e, "context refresh: could not reload the session");
                self.mark_refresh_failed(multi_id, session_id);
                self.dispatch_pending(multi_id, session_id, refresh.pending)
                    .await;
                return;
            }
        };
        let Some(dir) = self.forks_dir.clone() else {
            self.mark_refresh_failed(multi_id, session_id);
            self.dispatch_pending(multi_id, session_id, refresh.pending)
                .await;
            return;
        };
        let snapshot = handoff::snapshot_path(&dir, session_id);
        let Some(provider) = self.provider(session.provider_id) else {
            self.mark_refresh_failed(multi_id, session_id);
            self.dispatch_pending(multi_id, session_id, refresh.pending)
                .await;
            return;
        };
        let Some(place) = self.places.get(&session_id).cloned() else {
            self.mark_refresh_failed(multi_id, session_id);
            self.dispatch_pending(multi_id, session_id, refresh.pending)
                .await;
            return;
        };
        let cwd = place.work_dir().to_path_buf();
        let main_cwd = place.cwd.clone();
        // Hide the old conversation from imports from the swap until its delete (in memory only:
        // no marker yet, so a quit before the new Started still resumes the old row safely).
        self.throwaways
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(refresh.old_provider_session_id.clone());
        type Roster = Vec<(String, ProviderId, String)>;
        let (roster, roles, style): (Roster, Vec<MemberRole>, Option<TeamStyle>) = self
            .teams
            .get(&multi_id)
            .map(|t| {
                (
                    t.members
                        .iter()
                        .map(|m| (m.handle.clone(), m.provider_id, m.model_id.clone()))
                        .collect(),
                    t.multi.roles.clone(),
                    t.multi.style,
                )
            })
            .unwrap_or_default();
        let worktrees: Vec<(String, String)> = self
            .teams
            .get(&multi_id)
            .map(|team| {
                team.members
                    .iter()
                    .filter_map(|member| {
                        let place = self.places.get(&member.session_id)?;
                        let path = place.worktree.as_ref()?;
                        Some((member.handle.clone(), path.display().to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let scratchpad = Self::team_scratchpad(multi_id);
        let team_rules = team_preamble(
            &roster,
            scratchpad.as_deref(),
            self.team_steer,
            &roles,
            style,
            &worktrees,
        );
        let next_seq = messages.last().map_or(1, |m| m.seq + 1);
        session.provider_session_id = None;
        session.checks_announced = true;
        session.usage.context_tokens_used = 0;
        let (computer_use, guest_reviews) = self
            .dormant
            .remove(&session_id)
            .map(|d| (d.computer_use, d.guest_reviews))
            .unwrap_or((None, Vec::new()));
        if let Some(actor) = self.live.remove(&session_id) {
            let _ = actor.tx.send(ActorCmd::Shutdown);
        }
        self.dormant.insert(
            session_id,
            Dormant {
                session,
                cwd,
                main_cwd,
                provider,
                next_seq,
                handoff: Some(handoff::mention(&snapshot)),
                restart_history: None,
                unstored: false,
                team_rules: Some(team_rules),
                computer_use,
                team: Some((self.team_tx.clone(), generation)),
                guest_reviews,
            },
        );
        if let Some(team) = self.teams.get_mut(&multi_id) {
            if let Some(member) = team.member_mut(session_id) {
                member.provider_session_id = None;
                member.context_tokens_used = 0;
                member.background = 0;
                member.stale_provider_session = Some(refresh.old_provider_session_id);
            }
        }
        self.emit(
            Some(session_id),
            AppEventKind::MemberRefreshed {
                multi_id,
                session_id,
            },
        );
        self.dispatch_pending(multi_id, session_id, refresh.pending)
            .await;
    }

    fn delete_stale_session(
        &mut self,
        session_id: SessionId,
        provider_id: ProviderId,
        psid: String,
    ) {
        let Some(provider) = self.provider(provider_id) else {
            return;
        };
        self.throwaways
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(psid.clone());
        let dir = self.forks_dir.clone();
        let throwaways = self.throwaways.clone();
        let owner = SessionId::new();
        let task = tokio::spawn(async move {
            if let Some(dir) = dir.clone() {
                let psid = psid.clone();
                if let Err(e) = tokio::task::spawn_blocking(move || {
                    handoff::write_marker(&dir, owner, provider_id, &psid)
                })
                .await
                .unwrap_or_else(|e| {
                    tracing::warn!(error = %e, "stale-session marker task failed");
                    Ok(())
                }) {
                    tracing::warn!(error = %e, "could not write stale-session marker");
                }
            }
            let to_delete = psid.clone();
            let deleted =
                tokio::task::spawn_blocking(move || provider.delete_session(&to_delete)).await;
            match deleted {
                Ok(Ok(())) => {
                    throwaways
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .remove(&psid);
                    if let Some(dir) = dir {
                        let _ = tokio::task::spawn_blocking(move || {
                            handoff::remove_marker(&dir, owner)
                        })
                        .await;
                    }
                }
                Ok(Err(e)) => tracing::warn!(
                    error = %e,
                    session = %session_id.0,
                    "could not delete the previous provider session; next startup retries"
                ),
                Err(e) => tracing::warn!(
                    error = %e,
                    session = %session_id.0,
                    "previous provider session delete task failed"
                ),
            }
        });
        self.tasks.retain(|t| !t.is_finished());
        self.tasks.push(tokio::spawn(supervise(
            task,
            "A stale session delete",
            None,
            self.events.clone(),
            None,
        )));
    }

    fn mark_refresh_failed(&mut self, multi_id: MultiSessionId, session_id: SessionId) {
        if let Some(team) = self.teams.get_mut(&multi_id) {
            if let Some(member) = team.member_mut(session_id) {
                member.refresh_failed = true;
            }
        }
    }

    async fn on_member_signal(&mut self, sig: MemberSignal) {
        match sig {
            MemberSignal::Status {
                multi_id,
                generation,
                session_id,
                dispatch_seq,
                status,
                snapshot,
            } => {
                let (should_drain, flush_held) = {
                    let Some(team) = self.teams.get_mut(&multi_id) else {
                        return;
                    };
                    if team.generation != generation {
                        return;
                    }
                    let Some(member) = team.member_mut(session_id) else {
                        return;
                    };
                    // Ignore a stale `Idle` from an earlier turn when a newer prompt/steer is
                    // already in flight to this actor; held broadcasts keep holding.
                    if status == SessionStatus::Idle && dispatch_seq < member.dispatch_seq {
                        return;
                    }
                    if let Some(snapshot) = snapshot {
                        apply_member_snapshot(member, snapshot);
                    }
                    member.status = status.clone();
                    match status {
                        SessionStatus::Idle => {
                            member.suppress_broadcasts = false;
                            member.turn_steers = 0;
                            member.last_active = Some(OffsetDateTime::now_utc());
                            (true, true)
                        }
                        SessionStatus::Error(_) | SessionStatus::Closed => {
                            member.awaiting_lead_report = false;
                            self.live.remove(&session_id);
                            (false, true)
                        }
                        _ => (false, false),
                    }
                };
                if flush_held {
                    self.release_held(multi_id, session_id).await;
                }
                if should_drain {
                    self.drain_member(multi_id, session_id).await;
                }
            }
            MemberSignal::Background {
                multi_id,
                generation,
                session_id,
                running,
            } => {
                if let Some(team) = self.teams.get_mut(&multi_id) {
                    if team.generation == generation {
                        if let Some(member) = team.member_mut(session_id) {
                            member.background = running;
                        }
                    }
                }
            }
            MemberSignal::Refreshed {
                multi_id,
                generation,
                session_id,
                run,
                result,
            } => {
                self.on_refreshed(multi_id, generation, session_id, run, result)
                    .await;
            }
            MemberSignal::AssistantText {
                multi_id,
                generation,
                session_id,
                text,
                created_at: source_created_at,
            } => {
                let stale = self
                    .teams
                    .get_mut(&multi_id)
                    .filter(|t| t.generation == generation)
                    .and_then(|t| t.member_mut(session_id))
                    .and_then(|m| {
                        let psid = m.stale_provider_session.take()?;
                        Some((m.provider_id, psid))
                    });
                if let Some((provider_id, psid)) = stale {
                    self.delete_stale_session(session_id, provider_id, psid);
                }
                let Some((sender_handle, sender_provider, sender_is_lead, land_names)) = self
                    .teams
                    .get(&multi_id)
                    .filter(|t| t.generation == generation)
                    .and_then(|team| {
                        let lead = team.multi.leader().map(str::to_string);
                        team.member(session_id)
                            .filter(|m| !m.suppress_broadcasts)
                            .map(|m| {
                                let is_lead = lead
                                    .as_deref()
                                    .is_some_and(|lead| lead.eq_ignore_ascii_case(&m.handle));
                                let names: Vec<String> = if is_lead {
                                    extract_land_tags(&text).into_iter().flatten().collect()
                                } else {
                                    Vec::new()
                                };
                                (m.handle.clone(), m.provider_id, is_lead, names)
                            })
                    })
                else {
                    return;
                };
                if sender_is_lead && !land_names.is_empty() {
                    if let Some(team) = self
                        .teams
                        .get_mut(&multi_id)
                        .filter(|t| t.generation == generation)
                    {
                        if let Some(member) = team.member_mut(session_id) {
                            member.pending_lands.extend(land_names);
                        }
                    }
                }
                let broadcasts = extract_broadcasts(&text);
                if broadcasts.is_empty() {
                    return;
                }
                if !sender_is_lead {
                    if let Some(team) = self
                        .teams
                        .get_mut(&multi_id)
                        .filter(|t| t.generation == generation)
                    {
                        if let Some(member) = team.member_mut(session_id) {
                            member.awaiting_lead_report = false;
                        }
                    }
                }

                for b in broadcasts {
                    let route = {
                        let Some(team) = self.teams.get(&multi_id) else {
                            return;
                        };
                        if team.generation != generation {
                            return;
                        }
                        let handles = team.handles();
                        let lead = team.multi.leader();
                        let open = team.multi.open_discussion();
                        let route =
                            route_broadcast(&b.targets, &handles, &sender_handle, lead, open);
                        if let Route::Team(TargetResolution::All) = &route {
                            if !b.targets.is_empty() {
                                tracing::warn!(
                                    sender = %sender_handle,
                                    "directed broadcast has no valid target; sending to the whole team"
                                );
                            }
                        }
                        route
                    };
                    let (targets, requested, steerable_targets) = match &route {
                        Route::Team(resolution) => {
                            let targets = match resolution {
                                TargetResolution::All => Vec::new(),
                                TargetResolution::Only(handles) => handles.clone(),
                                // Nobody: keep the message in the Team feed addressed to the sender.
                                TargetResolution::Nobody => vec![sender_handle.clone()],
                            };
                            let steerable = matches!(resolution, TargetResolution::Only(_))
                                .then(|| targets.clone());
                            (targets, Vec::new(), steerable)
                        }
                        Route::To { targets, requested } => (
                            targets.clone(),
                            requested.clone(),
                            requested.is_empty().then(|| targets.clone()),
                        ),
                        Route::Undelivered => (vec![sender_handle.clone()], Vec::new(), None),
                    };
                    let team_message_id = Uuid::new_v4();
                    let pending = PendingBroadcast {
                        team_message_id,
                        sender_handle: sender_handle.clone(),
                        targets,
                        requested,
                        content: b.content.clone(),
                        digest: None,
                        notice: false,
                        land: Vec::new(),
                        land_allowed: true,
                    };
                    let team_steer = self.team_steer;
                    let (tm, can_steer, steered_ids, steered_forwards) = {
                        let Some(team) = self.teams.get_mut(&multi_id) else {
                            return;
                        };
                        if team.generation != generation {
                            return;
                        }
                        let lead_handle = team.multi.leader().map(str::to_string);
                        let sender_is_lead = lead_handle
                            .as_deref()
                            .is_some_and(|lead| lead.eq_ignore_ascii_case(&sender_handle));
                        if sender_is_lead && matches!(route, Route::To { .. }) {
                            team.lead_noticed = false;
                        }
                        let sender_turn_steers =
                            team.member(session_id).map(|m| m.turn_steers).unwrap_or(0);
                        let named_ok = steerable_targets.as_ref().is_some_and(|targets| {
                            targets.iter().all(|h| {
                                team.members
                                    .iter()
                                    .find(|m| m.handle == *h)
                                    .is_some_and(|m| !m.suppress_broadcasts)
                            })
                        });
                        let can_steer = (team_steer || sender_is_lead)
                            && b.steer
                            && !team.broadcasts_paused
                            && sender_turn_steers < MAX_TURN_STEERS
                            && named_ok;
                        let steered_ids: Vec<SessionId> = if can_steer {
                            team.members
                                .iter()
                                .filter(|m| {
                                    m.status == SessionStatus::Streaming
                                        && steerable_targets
                                            .as_ref()
                                            .is_some_and(|targets| targets.contains(&m.handle))
                                })
                                .map(|m| m.session_id)
                                .collect()
                        } else {
                            Vec::new()
                        };
                        let open = team.multi.open_discussion();
                        let delivery = (!steered_ids.is_empty()).then_some(Delivery::Steered);
                        let tm = TeamMessage {
                            id: team_message_id,
                            multi_session_id: multi_id,
                            seq: team.next_team_seq,
                            kind: TeamMessageKind::Broadcast {
                                sender_handle: sender_handle.clone(),
                                sender_provider,
                                targets: pending.targets.clone(),
                                delivery,
                                requested: pending.requested.clone(),
                            },
                            content_text: pending.content.clone(),
                            created_at: OffsetDateTime::now_utc().max(source_created_at),
                        };
                        team.next_team_seq += 1;
                        let mut steered_forwards = Vec::new();
                        if can_steer {
                            if let Some(sender) = team.member_mut(session_id) {
                                sender.turn_steers += 1;
                            }
                            let status_summary = team.status_summary();
                            for sid in &steered_ids {
                                if let Some(recipient) = team.member_mut(*sid) {
                                    let recipient_is_lead =
                                        lead_handle.as_deref().is_some_and(|lead| {
                                            lead.eq_ignore_ascii_case(&recipient.handle)
                                        });
                                    if sender_is_lead && !recipient_is_lead {
                                        recipient.awaiting_lead_report = true;
                                    }
                                    recipient.dispatch_seq += 1;
                                    steered_forwards.push((
                                        *sid,
                                        ActorCmd::SendBroadcast {
                                            batch: vec![pending.clone()],
                                            status_summary: status_summary.clone(),
                                            dispatch_seq: recipient.dispatch_seq,
                                            epoch: recipient.interrupt_epoch,
                                            snapshot: wave_snapshot(),
                                            steer: true,
                                            steer_enabled: team_steer,
                                            lead: lead_handle.clone(),
                                            open,
                                        },
                                    ));
                                }
                            }
                        }
                        (tm, can_steer, steered_ids, steered_forwards)
                    };
                    self.write(WriteOp::InsertTeamMessage(tm.clone()));
                    self.emit(
                        None,
                        AppEventKind::MultiTeamMessage {
                            multi_id,
                            message: tm,
                        },
                    );
                    if can_steer {
                        for (sid, cmd) in steered_forwards {
                            self.forward(sid, cmd).await;
                        }
                        self.deliver_broadcasts(multi_id, session_id, vec![pending], &steered_ids)
                            .await;
                    } else if let Some(m) = self
                        .teams
                        .get_mut(&multi_id)
                        .and_then(|t| t.member_mut(session_id))
                    {
                        m.held.push(pending);
                    }
                }
            }
            MemberSignal::BroadcastDeferred {
                multi_id,
                generation,
                session_id,
                epoch,
                batch,
            } => {
                if let Some(team) = self.teams.get_mut(&multi_id) {
                    if team.generation != generation {
                        return;
                    }
                    if let Some(member) = team.member_mut(session_id) {
                        if epoch < member.interrupt_epoch {
                            return;
                        }
                        for mut item in batch.into_iter().rev() {
                            for request in &mut item.land {
                                if let LandRequest::Land { hold, .. } = request {
                                    *hold = None;
                                }
                            }
                            member.queued_broadcasts.push_front(item);
                        }
                    }
                }
            }
            MemberSignal::UserDeferred {
                multi_id,
                generation,
                session_id,
                epoch,
                msg,
            } => {
                if let Some(team) = self.teams.get_mut(&multi_id) {
                    if team.generation != generation {
                        return;
                    }
                    if let Some(member) = team.member_mut(session_id) {
                        if epoch < member.interrupt_epoch {
                            return;
                        }
                        member.queued_user.push_front(msg);
                    }
                }
            }
            MemberSignal::WorkspaceDigest {
                multi_id,
                generation,
                session_id,
                digest,
            } => {
                if let Some(team) = self.teams.get_mut(&multi_id) {
                    if team.generation != generation {
                        return;
                    }
                    if let Some(member) = team.member_mut(session_id) {
                        for held in &mut member.held {
                            if held.digest.is_none() {
                                held.digest = Some(digest.clone());
                            }
                        }
                    }
                }
            }
            MemberSignal::LandAnswered {
                multi_id,
                generation,
                waking,
            } => {
                if let Some(team) = self
                    .teams
                    .get_mut(&multi_id)
                    .filter(|t| t.generation == generation)
                {
                    team.lead_noticed = !waking;
                }
            }
            MemberSignal::LandingReleased { session_id } => {
                if self.pending_removals.contains(&session_id)
                    || is_landing(&self.landings, session_id)
                {
                    return;
                }
                for cmd in self
                    .pending_wake_cmds
                    .remove(&session_id)
                    .unwrap_or_default()
                {
                    self.forward(session_id, cmd).await;
                }
            }
        }
    }

    /// Moves a finished member's held broadcasts to their recipients, counts one hop for the
    /// flush, and drains any idle recipients.
    async fn release_held(&mut self, multi_id: MultiSessionId, sender: SessionId) {
        let (held, pending_lands, sender_handle, is_lead, sender_idle, had_undelivered) = {
            let Some(team) = self.teams.get_mut(&multi_id) else {
                return;
            };
            let lead = team.multi.leader().map(str::to_string);
            let Some(sender_member) = team.member_mut(sender) else {
                return;
            };
            let held = std::mem::take(&mut sender_member.held);
            let pending_lands = std::mem::take(&mut sender_member.pending_lands);
            let sender_handle = sender_member.handle.clone();
            let is_lead = lead
                .as_deref()
                .is_some_and(|lead| lead.eq_ignore_ascii_case(&sender_handle));
            let sender_idle = sender_member.status == SessionStatus::Idle;
            let had_undelivered = is_lead
                && held.iter().any(|b| {
                    !b.notice
                        && b.targets.len() == 1
                        && b.targets[0].eq_ignore_ascii_case(&sender_handle)
                });
            (
                held,
                pending_lands,
                sender_handle,
                is_lead,
                sender_idle,
                had_undelivered,
            )
        };
        self.deliver_broadcasts(multi_id, sender, held, &[]).await;
        if !is_lead && sender_idle {
            if let Some(team) = self.teams.get_mut(&multi_id) {
                if let Some(lead) = team.multi.leader().map(str::to_string) {
                    if let Some(member) = team.member_mut(sender) {
                        if member.awaiting_lead_report
                            && member.background == 0
                            && member.queued_user.is_empty()
                            && member.queued_broadcasts.is_empty()
                        {
                            member.awaiting_lead_report = false;
                            member.queued_broadcasts.push_front(PendingBroadcast {
                                team_message_id: Uuid::new_v4(),
                                sender_handle: sender_handle.clone(),
                                targets: vec![sender_handle.clone()],
                                requested: Vec::new(),
                                content: format!(
                                    "You finished a turn from @{lead} without broadcasting. @{lead} cannot see normal text. If you have results, findings, or a blocker for @{lead}, send them now in <broadcast to=\"@{lead}\">...</broadcast>; if no reply is needed, answer in normal text only."
                                ),
                                digest: None,
                                notice: true,
                                land: Vec::new(),
                                land_allowed: true,
                            });
                        }
                    }
                }
            }
        }
        if is_lead && sender_idle && !pending_lands.is_empty() {
            self.queue_land_note(multi_id, sender, pending_lands);
        }
        if !(is_lead && sender_idle && had_undelivered) {
            return;
        }
        let Some(team) = self.teams.get_mut(&multi_id) else {
            return;
        };
        if team.lead_noticed {
            return;
        }
        let others: Vec<&str> = team
            .members
            .iter()
            .filter(|m| m.session_id != sender)
            .map(|m| m.handle.as_str())
            .collect();
        let text = if others.is_empty() {
            "Your message was not delivered: this team has no other members.".to_string()
        } else {
            let names = others
                .iter()
                .map(|h| format!("@{h}"))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "Your message was not delivered: it named no teammate. Send it again with <broadcast to=\"@handle\">...</broadcast>. Teammates: {names}."
            )
        };
        let Some(lead_member) = team.member_mut(sender) else {
            return;
        };
        lead_member.queued_broadcasts.push_front(PendingBroadcast {
            team_message_id: Uuid::new_v4(),
            sender_handle: sender_handle.clone(),
            targets: vec![sender_handle],
            requested: Vec::new(),
            content: text,
            digest: None,
            notice: true,
            land: Vec::new(),
            land_allowed: true,
        });
        team.lead_noticed = true;
    }

    /// Queues one notice to the Lead for the `<land>` tags it wrote, with the Builders resolved
    /// now so the note's turn can land them after its snapshot. Counts no hop.
    fn queue_land_note(
        &mut self,
        multi_id: MultiSessionId,
        lead_session: SessionId,
        names: Vec<String>,
    ) {
        let Some(team) = self.teams.get(&multi_id) else {
            return;
        };
        let handles = team.handles();
        let lead_handle = team
            .member(lead_session)
            .map(|m| m.handle.clone())
            .unwrap_or_default();
        let mut requests = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for raw in names {
            let name = raw.trim().trim_start_matches(['@', '#']).to_string();
            if name.is_empty() {
                continue;
            }
            let resolved =
                match resolve_targets(std::slice::from_ref(&name), &handles, &lead_handle) {
                    TargetResolution::Only(list) => list.into_iter().next(),
                    _ => None,
                };
            let key = resolved.as_deref().unwrap_or(&name).to_ascii_lowercase();
            if seen.iter().any(|s| s == &key) {
                continue;
            }
            seen.push(key);
            let Some(handle) = resolved else {
                requests.push(LandRequest::NoWorktree { name });
                continue;
            };
            let Some(member) = team
                .members
                .iter()
                .find(|m| m.handle.eq_ignore_ascii_case(&handle))
            else {
                requests.push(LandRequest::NoWorktree { name: handle });
                continue;
            };
            let is_builder = team.multi.roles.iter().any(|r| {
                r.handle.eq_ignore_ascii_case(&handle) && r.role.eq_ignore_ascii_case("Builder")
            });
            let root = self
                .places
                .get(&member.session_id)
                .and_then(|p| p.worktree.as_deref())
                .and_then(|w| worktree_root(self.worktrees_dir.as_deref(), w));
            let Some(root) = root else {
                requests.push(LandRequest::NoWorktree { name: handle });
                continue;
            };
            if !is_builder {
                requests.push(LandRequest::NoWorktree { name: handle });
                continue;
            }
            let busy = member.busy()
                || is_landing(&self.landings, member.session_id)
                || self.pending_removals.contains(&member.session_id);
            if busy {
                requests.push(LandRequest::Busy { handle });
                continue;
            }
            requests.push(LandRequest::Land {
                session_id: member.session_id,
                handle,
                root,
                hold: None,
            });
        }
        if requests.is_empty() {
            return;
        }
        let land_allowed = self.teams.get(&multi_id).is_some_and(|t| !t.lead_noticed);
        let content = "Landing Builder work".to_string();
        let note = PendingBroadcast {
            team_message_id: Uuid::new_v4(),
            sender_handle: lead_handle.clone(),
            targets: vec![lead_handle],
            requested: Vec::new(),
            content,
            digest: None,
            notice: true,
            land: requests,
            land_allowed,
        };
        if let Some(team) = self.teams.get_mut(&multi_id) {
            if let Some(member) = team.member_mut(lead_session) {
                member.queued_broadcasts.push_back(note);
            }
        }
    }

    /// Holds each Builder a land note names, just before the note goes out. One that started
    /// working while the note waited is answered as busy instead.
    fn hold_builders(&self, multi_id: MultiSessionId, batch: &mut [PendingBroadcast]) {
        for request in batch.iter_mut().flat_map(|b| &mut b.land) {
            let LandRequest::Land {
                session_id,
                handle,
                hold,
                ..
            } = request
            else {
                continue;
            };
            let busy = self
                .teams
                .get(&multi_id)
                .and_then(|t| t.member(*session_id))
                .is_none_or(TeamMember::busy)
                || is_landing(&self.landings, *session_id)
                || self.pending_removals.contains(session_id);
            if busy {
                *request = LandRequest::Busy {
                    handle: std::mem::take(handle),
                };
            } else {
                *hold = Some(LandingHold::new(
                    &self.landings,
                    *session_id,
                    self.team_tx.clone(),
                ));
            }
        }
    }

    /// Queues broadcasts to every matching recipient except `sender` and `skip`, counts one hop
    /// when anything was queued, and drains idle recipients unless paused or at the hop cap.
    async fn deliver_broadcasts(
        &mut self,
        multi_id: MultiSessionId,
        sender: SessionId,
        items: Vec<PendingBroadcast>,
        skip: &[SessionId],
    ) {
        if items.is_empty() {
            return;
        }
        let mut recipients = Vec::new();
        let mut queued_any = false;
        let mut hit_cap = None;
        let max_hops = self.max_broadcast_hops;
        if let Some(team) = self.teams.get_mut(&multi_id) {
            let lead = team.multi.leader().map(str::to_string);
            for m in &mut team.members {
                if m.session_id == sender || skip.contains(&m.session_id) {
                    continue;
                }
                if matches!(m.status, SessionStatus::Closed) {
                    continue;
                }
                if matches!(m.status, SessionStatus::Error(_))
                    && !lead
                        .as_deref()
                        .is_some_and(|lead| lead.eq_ignore_ascii_case(&m.handle))
                {
                    continue;
                }
                let mut queued_here = false;
                for b in &items {
                    if !b.targets.is_empty() && !b.targets.contains(&m.handle) {
                        continue;
                    }
                    queued_here = true;
                    m.queued_broadcasts.push_back(b.clone());
                }
                if queued_here {
                    queued_any = true;
                    if m.status == SessionStatus::Idle {
                        recipients.push(m.session_id);
                    }
                }
            }
            if queued_any && !team.broadcasts_paused {
                if max_hops.is_some_and(|cap| team.consecutive_hops >= cap) {
                    team.broadcasts_paused = true;
                    hit_cap = Some(team.consecutive_hops);
                } else {
                    team.consecutive_hops = team.consecutive_hops.saturating_add(1);
                }
            }
        }
        if let Some(hops) = hit_cap {
            self.emit(
                None,
                AppEventKind::MultiBroadcastPaused {
                    multi_id,
                    paused: true,
                    hops,
                },
            );
            return;
        }
        if queued_any
            && self
                .teams
                .get(&multi_id)
                .is_some_and(|t| !t.broadcasts_paused)
        {
            self.drain_wave(multi_id, &recipients, false).await;
        }
    }

    /// Drains a wave of `Idle` recipients, marking them `Streaming` before snapshotting the team
    /// status header so teammates in the same wave see accurate statuses.
    async fn drain_wave(
        &mut self,
        multi_id: MultiSessionId,
        session_ids: &[SessionId],
        force_broadcasts: bool,
    ) {
        enum Next {
            User {
                sid: SessionId,
                msg: PendingUserMsg,
                dispatch_seq: u64,
                epoch: u64,
            },
            Broadcast {
                sid: SessionId,
                batch: Vec<PendingBroadcast>,
                dispatch_seq: u64,
                epoch: u64,
            },
            Refresh {
                sid: SessionId,
                pending: PendingDispatch,
            },
        }
        let dir_ready = self.forks_dir.is_some();
        let now = OffsetDateTime::now_utc();
        let team_steer = self.team_steer;
        let (planned, status_summary, lead, open) = {
            let Some(team) = self.teams.get_mut(&multi_id) else {
                return;
            };
            let lead = team.multi.leader().map(str::to_string);
            let open = team.multi.open_discussion();
            let paused = team.broadcasts_paused;
            let mut planned = Vec::new();
            for &sid in session_ids {
                let Some(member) = team.member_mut(sid) else {
                    continue;
                };
                if member.status != SessionStatus::Idle {
                    continue;
                }
                if let Some(msg) = member.queued_user.pop_front() {
                    let refresh = refresh_needed(member, dir_ready, now);
                    member.dispatch_seq += 1;
                    member.suppress_broadcasts = false;
                    member.awaiting_lead_report = false;
                    if refresh {
                        member.status = SessionStatus::Starting;
                        planned.push(Next::Refresh {
                            sid,
                            pending: PendingDispatch::User {
                                team_message_id: msg.team_message_id,
                                text: msg.text,
                                delivery: Some(Delivery::Queued),
                                context: msg.context,
                                dispatch_seq: member.dispatch_seq,
                                epoch: member.interrupt_epoch,
                            },
                        });
                    } else {
                        member.status = SessionStatus::Streaming;
                        planned.push(Next::User {
                            sid,
                            msg,
                            dispatch_seq: member.dispatch_seq,
                            epoch: member.interrupt_epoch,
                        });
                    }
                } else if (force_broadcasts || !paused) && !member.queued_broadcasts.is_empty() {
                    let batch: Vec<PendingBroadcast> = member.queued_broadcasts.drain(..).collect();
                    member.awaiting_lead_report |=
                        batch_from_lead(&batch, lead.as_deref(), &member.handle);
                    let refresh = refresh_needed(member, dir_ready, now)
                        && !batch.iter().all(|b| b.notice && b.land.is_empty());
                    member.dispatch_seq += 1;
                    member.suppress_broadcasts = false;
                    if refresh {
                        member.status = SessionStatus::Starting;
                        planned.push(Next::Refresh {
                            sid,
                            pending: PendingDispatch::Broadcast {
                                batch,
                                dispatch_seq: member.dispatch_seq,
                                epoch: member.interrupt_epoch,
                            },
                        });
                    } else {
                        member.status = SessionStatus::Streaming;
                        planned.push(Next::Broadcast {
                            sid,
                            batch,
                            dispatch_seq: member.dispatch_seq,
                            epoch: member.interrupt_epoch,
                        });
                    }
                }
            }
            (planned, team.status_summary(), lead, open)
        };
        let wave = wave_snapshot();
        for item in planned {
            match item {
                Next::User {
                    sid,
                    msg,
                    dispatch_seq,
                    epoch,
                } => {
                    let snapshot = if self.has_worktree(sid) {
                        wave_snapshot()
                    } else {
                        wave.clone()
                    };
                    self.forward(
                        sid,
                        ActorCmd::SendTeamUser {
                            team_message_id: msg.team_message_id,
                            text: msg.text,
                            delivery: Some(Delivery::Queued),
                            context: msg.context,
                            dispatch_seq,
                            epoch,
                            snapshot,
                        },
                    )
                    .await;
                }
                Next::Broadcast {
                    sid,
                    mut batch,
                    dispatch_seq,
                    epoch,
                } => {
                    self.hold_builders(multi_id, &mut batch);
                    let land_note = batch.iter().any(|b| !b.land.is_empty());
                    let snapshot = if self.has_worktree(sid) || land_note {
                        wave_snapshot()
                    } else {
                        wave.clone()
                    };
                    self.forward(
                        sid,
                        ActorCmd::SendBroadcast {
                            batch,
                            status_summary: status_summary.clone(),
                            dispatch_seq,
                            epoch,
                            snapshot,
                            steer: false,
                            steer_enabled: team_steer,
                            lead: lead.clone(),
                            open,
                        },
                    )
                    .await;
                }
                Next::Refresh { sid, pending } => self.start_refresh(multi_id, sid, pending).await,
            }
        }
    }

    async fn start_refresh(
        &mut self,
        multi_id: MultiSessionId,
        session_id: SessionId,
        pending: PendingDispatch,
    ) {
        let Some((generation, provider_id, old_provider_session_id)) =
            self.teams.get(&multi_id).and_then(|team| {
                let member = team.member(session_id)?;
                Some((
                    team.generation,
                    member.provider_id,
                    member.provider_session_id.clone().unwrap_or_default(),
                ))
            })
        else {
            return;
        };
        let Some(provider) = self.provider(provider_id) else {
            self.dispatch_pending(multi_id, session_id, pending).await;
            return;
        };
        let Some(cwd) = self.work_dir_for(session_id) else {
            self.dispatch_pending(multi_id, session_id, pending).await;
            return;
        };
        let Some(dir) = self.forks_dir.clone() else {
            self.dispatch_pending(multi_id, session_id, pending).await;
            return;
        };
        let run = self.next_refresh_run;
        self.next_refresh_run += 1;
        let (cancel, cancel_rx) = watch::channel(false);
        let Some(team) = self.teams.get_mut(&multi_id) else {
            return;
        };
        let Some(member) = team.member_mut(session_id) else {
            return;
        };
        member.refresh = Some(RefreshState {
            run,
            cancel,
            old_provider_session_id,
            pending,
        });
        let job = RefreshJob {
            provider,
            provider_id,
            writer: self.writer.clone(),
            reader: self.reader.clone(),
            dir,
            events: self.events.clone(),
            throwaways: self.throwaways.clone(),
            cwd,
            session_id,
            cancel: cancel_rx,
        };
        let tx = self.team_tx.clone();
        let task = tokio::spawn(async move {
            let result = job.run().await;
            let _ = tx.send(MemberSignal::Refreshed {
                multi_id,
                generation,
                session_id,
                run,
                result,
            });
        });
        self.tasks.retain(|t| !t.is_finished());
        self.tasks.push(tokio::spawn(supervise(
            task,
            "A context refresh",
            None,
            self.events.clone(),
            None,
        )));
        self.emit(
            Some(session_id),
            AppEventKind::Status(SessionStatus::Starting),
        );
    }

    async fn dispatch_pending(
        &mut self,
        multi_id: MultiSessionId,
        session_id: SessionId,
        pending: PendingDispatch,
    ) {
        let (status_summary, lead, open) = {
            let Some(team) = self.teams.get_mut(&multi_id) else {
                return;
            };
            let lead = team.multi.leader().map(str::to_string);
            let open = team.multi.open_discussion();
            let Some(member) = team.member_mut(session_id) else {
                return;
            };
            if matches!(
                member.status,
                SessionStatus::Error(_) | SessionStatus::Closed
            ) {
                return;
            }
            member.status = SessionStatus::Streaming;
            member.suppress_broadcasts = false;
            (team.status_summary(), lead, open)
        };
        match pending {
            PendingDispatch::User {
                team_message_id,
                text,
                delivery,
                context,
                dispatch_seq,
                epoch,
            } => {
                self.forward(
                    session_id,
                    ActorCmd::SendTeamUser {
                        team_message_id,
                        text,
                        delivery,
                        context,
                        dispatch_seq,
                        epoch,
                        snapshot: wave_snapshot(),
                    },
                )
                .await;
            }
            PendingDispatch::Broadcast {
                mut batch,
                dispatch_seq,
                epoch,
            } => {
                self.hold_builders(multi_id, &mut batch);
                let steer_enabled = self.team_steer;
                self.forward(
                    session_id,
                    ActorCmd::SendBroadcast {
                        batch,
                        status_summary,
                        dispatch_seq,
                        epoch,
                        snapshot: wave_snapshot(),
                        steer: false,
                        steer_enabled,
                        lead,
                        open,
                    },
                )
                .await;
            }
        }
    }

    async fn drain_member(&mut self, multi_id: MultiSessionId, session_id: SessionId) {
        self.drain_wave(multi_id, &[session_id], false).await;
    }

    async fn interrupt_multi_all(&mut self, multi_id: MultiSessionId) {
        let Some(team) = self.teams.get_mut(&multi_id) else {
            return;
        };
        let mut to_interrupt = Vec::new();
        let mut cancelled_refresh = Vec::new();
        for m in &mut team.members {
            m.queued_user.clear();
            m.queued_broadcasts.clear();
            m.held.clear();
            m.pending_lands.clear();
            m.awaiting_lead_report = false;
            m.interrupt_epoch += 1;
            if let Some(refresh) = m.refresh.take() {
                let _ = refresh.cancel.send(true);
                m.status = SessionStatus::Idle;
                m.suppress_broadcasts = false;
                cancelled_refresh.push(m.session_id);
                continue;
            }
            let busy = matches!(
                m.status,
                SessionStatus::Streaming | SessionStatus::NeedsApproval
            );
            m.suppress_broadcasts = busy;
            if busy {
                to_interrupt.push(m.session_id);
            }
        }
        team.consecutive_hops = 0;
        let was_paused = std::mem::replace(&mut team.broadcasts_paused, false);
        if was_paused {
            self.emit(
                None,
                AppEventKind::MultiBroadcastPaused {
                    multi_id,
                    paused: false,
                    hops: 0,
                },
            );
        }
        for sid in cancelled_refresh {
            self.emit(Some(sid), AppEventKind::Status(SessionStatus::Idle));
        }
        for sid in to_interrupt {
            if self.live.get(&sid).is_some_and(|a| !a.tx.is_closed()) {
                self.forward(sid, ActorCmd::Interrupt).await;
            } else {
                self.live.remove(&sid);
            }
        }
    }

    async fn resume_multi_broadcasts(&mut self, multi_id: MultiSessionId) {
        let (was_paused, idle_members): (bool, Vec<SessionId>) = {
            let Some(team) = self.teams.get_mut(&multi_id) else {
                return;
            };
            team.consecutive_hops = 0;
            let was_paused = std::mem::replace(&mut team.broadcasts_paused, false);
            let idle = team
                .members
                .iter()
                .filter(|m| m.status == SessionStatus::Idle && !m.queued_broadcasts.is_empty())
                .map(|m| m.session_id)
                .collect();
            (was_paused, idle)
        };
        if was_paused {
            self.emit(
                None,
                AppEventKind::MultiBroadcastPaused {
                    multi_id,
                    paused: false,
                    hops: 0,
                },
            );
        }
        self.drain_wave(multi_id, &idle_members, false).await;
    }

    fn rename_multi(&mut self, multi_id: MultiSessionId, title: String) {
        let title = title.trim().to_string();
        if title.is_empty() {
            return;
        }
        if let Some(team) = self.teams.get_mut(&multi_id) {
            team.multi.title.clone_from(&title);
        }
        self.write(WriteOp::UpdateMultiSessionTitle {
            id: multi_id,
            title: title.clone(),
        });
        self.emit(None, AppEventKind::MultiRenamed { multi_id, title });
    }

    fn close_multi(&mut self, multi_id: MultiSessionId) {
        // Closed while it waited for its worktrees: nothing opens or wakes once they are ready.
        self.pending_worktrees.retain(|_, pending| match pending {
            PendingWorktree::OpenMulti(prep) => prep.multi_id != multi_id,
            PendingWorktree::Wake { dormant, .. } => {
                dormant.session.multi_session_id != Some(multi_id)
            }
            _ => true,
        });
        let Some(team) = self.teams.remove(&multi_id) else {
            return;
        };
        for mut m in team.members {
            if let Some(refresh) = m.refresh.take() {
                let _ = refresh.cancel.send(true);
            }
            self.member_to_team.remove(&m.session_id);
            self.pending_wake_cmds.remove(&m.session_id);
            if self.dormant.remove(&m.session_id).is_some() {
                self.emit(
                    Some(m.session_id),
                    AppEventKind::Status(SessionStatus::Closed),
                );
            }
            if let Some(actor) = self.live.remove(&m.session_id) {
                if !actor.tx.is_closed() {
                    let _ = actor.tx.send(ActorCmd::Close);
                    self.closing_members.insert(m.session_id, actor.tx);
                }
            }
            self.places.remove(&m.session_id);
        }
        self.emit(None, AppEventKind::MultiClosed { multi_id });
    }

    async fn delete_multi(&mut self, multi_id: MultiSessionId) {
        let fail = |this: &Self, msg: String| this.emit(None, AppEventKind::Error(msg));
        let loaded = match self.reader.load_multi_session(multi_id).await {
            Ok(x) => x,
            Err(e) => return fail(self, format!("Could not delete the multi-session: {e}")),
        };
        if self.is_opening(multi_id) {
            return fail(
                self,
                "Could not delete the multi-session: it is still opening. Try again in a moment."
                    .into(),
            );
        }
        let member_ids: Vec<SessionId> = loaded.members.iter().map(|(s, _)| s.id).collect();
        // Close the open team cleanly first so UI & manager maps stay consistent even if a
        // subsequent transcript delete fails.
        if self.teams.contains_key(&multi_id) {
            self.close_multi(multi_id);
        }
        let mut waited_live = false;
        for &sid in &member_ids {
            if let Some(tx) = self.closing_members.remove(&sid) {
                waited_live = true;
                if timeout(Duration::from_secs(10), tx.closed()).await.is_err() {
                    self.closing_members.insert(sid, tx);
                    return fail(
                        self,
                        "Could not delete the multi-session: a member did not stop in time.".into(),
                    );
                }
            }
        }
        let members = if waited_live {
            flush(&self.writer).await;
            match self.reader.load_multi_session(multi_id).await {
                Ok(x) => x.members,
                Err(e) => return fail(self, format!("Could not delete the multi-session: {e}")),
            }
        } else {
            loaded.members
        };
        for (session, _) in &members {
            if let (Some(psid), Some(provider)) = (
                session.provider_session_id.clone(),
                self.provider(session.provider_id),
            ) {
                let done =
                    tokio::task::spawn_blocking(move || provider.delete_session(&psid)).await;
                match done {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        return fail(self, format!("Could not delete a member transcript: {e}"))
                    }
                    Err(e) => {
                        return fail(self, format!("Could not delete a member transcript: {e}"))
                    }
                }
            }
        }
        if let Err(e) = self.writer.send(WriteOp::DeleteMultiSession(multi_id)) {
            return fail(self, format!("Could not delete the multi-session: {e}"));
        }
        flush(&self.writer).await;
        if let Some(dir) = self.forks_dir.clone() {
            let ids = member_ids.clone();
            let _ = tokio::task::spawn_blocking(move || {
                for id in ids {
                    handoff::remove_all(&dir, id);
                }
            })
            .await;
        }
        if let Some(base) = handoff::private_temp_dir("xade-team") {
            let dir = base.join(multi_id.0.to_string());
            let _ = tokio::task::spawn_blocking(move || match std::fs::remove_dir_all(&dir) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => tracing::warn!(error = %e, "team scratchpad not removed"),
            })
            .await;
        }
        self.emit(
            None,
            AppEventKind::MultiDeleted {
                multi_id,
                members: member_ids,
            },
        );
        let worktrees: Vec<PathBuf> = members
            .iter()
            .filter_map(|(session, _)| {
                worktree_root(
                    self.worktrees_dir.as_deref(),
                    session.worktree_path.as_ref()?,
                )
            })
            .collect();
        if worktrees.is_empty() {
            return;
        }
        let main_cwd = self.reader.list_workspaces().await.ok().and_then(|ws| {
            ws.into_iter()
                .find(|w| w.id == loaded.multi.workspace_id)
                .map(|w| w.root_path)
        });
        let Some(main) = main_cwd else {
            return;
        };
        let events = self.events.clone();
        let task = tokio::spawn(async move {
            for root in worktrees {
                if let Some(message) = remove_deleted_worktree(&main, &root).await {
                    let _ = events.send(AppEvent {
                        session_id: None,
                        kind: AppEventKind::Error(message),
                    });
                }
            }
        });
        self.tasks.retain(|t| !t.is_finished());
        self.tasks.push(tokio::spawn(supervise(
            task,
            "A worktree",
            None,
            self.events.clone(),
            None,
        )));
    }
}

/// Deletes the provider conversations earlier runs' snapshot turns left, then their markers. A
/// marker stays when its provider is missing or the delete fails.
async fn sweep(
    providers: Vec<Arc<dyn AgentProvider>>,
    leftovers: Vec<handoff::Leftover>,
    throwaways: Throwaways,
) {
    for l in leftovers {
        let Some(provider) = l
            .provider
            .and_then(|id| providers.iter().find(|p| p.id() == id).cloned())
        else {
            tracing::warn!("a leftover snapshot chat has no provider; kept for later");
            continue;
        };
        let psid = l.psid.clone();
        match tokio::task::spawn_blocking(move || provider.delete_session(&psid)).await {
            Ok(Ok(())) => {
                if let Err(e) = std::fs::remove_file(&l.marker) {
                    tracing::warn!(error = %e, "could not remove a throwaway marker");
                }
                throwaways
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&l.psid);
            }
            Ok(Err(e)) => tracing::warn!(error = %e, "could not delete a leftover snapshot chat"),
            Err(e) => tracing::warn!(error = %e, "leftover snapshot chat task failed"),
        }
    }
}

/// Awaits a manager or session task and makes a panic visible: an error event, and for a
/// session its `Error` status. A cancelled task (runtime shutdown) is not an error.
async fn supervise(
    task: JoinHandle<()>,
    what: &'static str,
    session_id: Option<SessionId>,
    events: UnboundedSender<AppEvent>,
    team_panic: Option<(MultiSessionId, u64, UnboundedSender<MemberSignal>)>,
) {
    let Err(e) = task.await else { return };
    if !e.is_panic() {
        return;
    }
    let msg = panic_message(&*e.into_panic());
    tracing::error!(what, %msg, "task panicked");
    if let Some(sid) = session_id {
        let status = SessionStatus::Error(format!("session crashed: {msg}"));
        let _ = events.send(AppEvent {
            session_id: Some(sid),
            kind: AppEventKind::Status(status.clone()),
        });
        if let Some((multi_id, generation, tx)) = team_panic {
            let _ = tx.send(MemberSignal::Status {
                multi_id,
                generation,
                session_id: sid,
                dispatch_seq: u64::MAX,
                status,
                snapshot: None,
            });
        }
    }
    let kind = AppEventKind::Error(format!("{what} crashed: {msg}"));
    let _ = events.send(AppEvent {
        session_id: None,
        kind,
    });
}

/// The store keeps microseconds. A finer clock would make a stored row look older than the import
/// it came from, so every import would update it again, on some platforms only.
fn store_precision(t: OffsetDateTime) -> OffsetDateTime {
    t.replace_nanosecond(t.nanosecond() / 1000 * 1000)
        .unwrap_or(t)
}

/// Rows for `WriteOp::ImportSession`; the writer resolves the real workspace id from the path.
fn imported_rows(
    id: SessionId,
    provider_id: ProviderId,
    default_model: &str,
    imp: ImportedSession,
) -> (Session, Vec<Message>, std::path::PathBuf) {
    let mut computer_calls = HashSet::new();
    let messages = imp
        .messages
        .into_iter()
        .map(|mut m| {
            // History written outside this database still keeps `computer` data out of it.
            let id = m.tool_use_id.clone().unwrap_or_default();
            if m.tool_name.as_deref().is_some_and(is_computer_tool) {
                computer_calls.insert(id);
                m.tool_payload_json = m.tool_payload_json.as_deref().map(stored_input);
            } else if m.role == Role::ToolResult && computer_calls.contains(&id) {
                m.content_text = stored_output(&m.content_text);
                m.tool_payload_json = None;
            }
            m
        })
        .zip(1..)
        .map(|(m, seq)| Message {
            id: Uuid::new_v4(),
            session_id: id,
            seq,
            role: m.role,
            content_text: m.content_text,
            thinking_text: None,
            tool_name: m.tool_name,
            tool_use_id: m.tool_use_id,
            tool_payload_json: m.tool_payload_json,
            is_error: m.is_error,
            created_at: m.created_at,
            provider_id: None,
            sender_handle: None,
            starts_turn: false,
        })
        .collect();
    let origin = match provider_id {
        ProviderId::Codex => SessionOrigin::Codex,
        // Neither imports; the origin is only ever read for an imported session.
        ProviderId::Claude
        | ProviderId::Antigravity
        | ProviderId::OpenCode
        | ProviderId::Grok
        | ProviderId::Copilot
        | ProviderId::Local => SessionOrigin::ClaudeCode,
    };
    let session = Session {
        id,
        workspace_id: WorkspaceId::new(),
        provider_id,
        provider_session_id: Some(imp.provider_session_id),
        origin,
        title: imp.title,
        preview_snippet: String::new(),
        model_id: if imp.model_id.is_empty() {
            default_model.to_string()
        } else {
            imp.model_id
        },
        effort: Effort::Default,
        sent_model_id: String::new(),
        sent_effort: Effort::Default,
        auto_mode: false,
        checks_enabled: true,
        checks_announced: true,
        instructed_session: None,
        usage: imp.usage,
        created_at: imp.created_at,
        updated_at: imp.updated_at,
        multi_session_id: None,
        agent_handle: None,
        schedule_status: None,
        archived: false,
        worktree_path: None,
        worktree_landed_at: None,
    };
    (session, messages, imp.cwd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worktree_root_is_only_ever_inside_our_own_folder() {
        let dir = Path::new("/data/worktrees");
        let root = |path: &str| worktree_root(Some(dir), Path::new(path));
        let own = Some(PathBuf::from("/data/worktrees/a1b2c3d4/builder-1"));
        assert_eq!(root("/data/worktrees/a1b2c3d4/builder-1"), own);
        assert_eq!(root("/data/worktrees/a1b2c3d4/builder-1/apps/web"), own);
        for other in [
            "/data/worktrees",
            "/data/worktrees/a1b2c3d4",
            "/data/worktrees/../secrets/x",
            "/data/worktrees/a1b2c3d4/builder-1/../../..",
            "/elsewhere/worktrees/a1b2c3d4/builder-1",
        ] {
            assert_eq!(root(other), None, "{other}");
        }
        assert_eq!(worktree_root(None, Path::new("/data/worktrees/a/b")), None);
    }

    #[tokio::test]
    async fn a_missing_workspace_subfolder_is_created_without_recreating_the_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let main = tmp.path().join("main");
        std::fs::create_dir_all(main.join("apps/web")).unwrap();
        std::fs::write(main.join("README.md"), "hi\n").unwrap();
        std::fs::write(main.join("apps/web/index.html"), "web\n").unwrap();
        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .arg("-C")
                .arg(&main)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args([
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "init.defaultBranch=main",
                ])
                .args(args)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            assert!(ok, "git {args:?}");
        };
        git(&["init", "-q"]);
        git(&["add", "."]);
        git(&["commit", "-qm", "init"]);
        let root = tmp.path().join("worktrees/chat/builder-1");
        crate::worktree::create(&main, &root).await.unwrap();
        let working = root.join("apps/web");
        assert!(working.is_dir());
        std::fs::remove_dir_all(&working).unwrap();
        // The worktree root still exists, so only the workspace subfolder is recreated.
        ensure_worktree(&main, &working, Some(&root)).await.unwrap();
        assert!(working.is_dir());
        assert!(root.join(".git").exists());
    }

    #[tokio::test]
    async fn a_panicking_task_becomes_error_events() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let id = SessionId::new();
        let task = tokio::spawn(async { panic!("boom") });
        supervise(task, "A session", Some(id), tx.clone(), None).await;
        let first = rx.recv().await.expect("status event");
        assert_eq!(first.session_id, Some(id));
        assert!(
            matches!(first.kind, AppEventKind::Status(SessionStatus::Error(m)) if m.contains("boom"))
        );
        let second = rx.recv().await.expect("error event");
        assert!(
            matches!(second.kind, AppEventKind::Error(m) if m.contains("A session crashed: boom"))
        );
        // A task that ends normally says nothing.
        supervise(tokio::spawn(async {}), "A session", Some(id), tx, None).await;
        assert!(rx.try_recv().is_err());
    }

    fn refresh_member(now: OffsetDateTime) -> TeamMember {
        TeamMember {
            session_id: SessionId::new(),
            handle: "opus-1".into(),
            provider_id: ProviderId::Claude,
            model_id: "model".into(),
            status: SessionStatus::Idle,
            dispatch_seq: 0,
            interrupt_epoch: 0,
            suppress_broadcasts: false,
            turn_steers: 0,
            awaiting_lead_report: false,
            queued_user: VecDeque::new(),
            queued_broadcasts: VecDeque::new(),
            held: Vec::new(),
            last_active: Some(now),
            provider_session_id: Some("psid".into()),
            context_tokens_used: 0,
            context_window_max: 100_000,
            background: 0,
            refresh: None,
            refresh_failed: false,
            stale_provider_session: None,
            pending_lands: Vec::new(),
        }
    }

    #[test]
    fn refresh_triggers_at_seventy_percent_or_expired_with_fifty_thousand_tokens() {
        let now = OffsetDateTime::now_utc();
        let mut m = refresh_member(now);
        // The 50k minimum applies to the 70% trigger too (small-window models stay put).
        m.context_window_max = 50_000;
        m.context_tokens_used = 49_999;
        assert!(!refresh_needed(&m, true, now));
        m.context_window_max = 100_000;
        m.context_tokens_used = 69_999;
        assert!(!refresh_needed(&m, true, now));
        m.context_tokens_used = 70_000;
        assert!(refresh_needed(&m, true, now));

        m.last_active = Some(now - time::Duration::seconds(xade_core::CACHE_TTL_SECS));
        m.context_tokens_used = 49_999;
        assert!(!refresh_needed(&m, true, now));
        m.context_tokens_used = 50_000;
        assert!(refresh_needed(&m, true, now));
        m.last_active = Some(now - time::Duration::seconds(xade_core::CACHE_TTL_SECS - 1));
        assert!(!refresh_needed(&m, true, now));
        m.last_active = None;
        assert!(!refresh_needed(&m, true, now));
    }

    #[test]
    fn refresh_guards_block_unsupported_or_unsafe_members() {
        let now = OffsetDateTime::now_utc();
        let mut m = refresh_member(now);
        m.context_tokens_used = 80_000;
        assert!(refresh_needed(&m, true, now));
        // Copilot has no delete_session: never refresh it.
        m.provider_id = ProviderId::Copilot;
        assert!(!refresh_needed(&m, true, now));
        m.provider_id = ProviderId::Claude;
        // No safe folder for the snapshot file.
        assert!(!refresh_needed(&m, false, now));
        // Unknown context window, no provider session, or background agents still running.
        m.context_window_max = 0;
        assert!(!refresh_needed(&m, true, now));
        m.context_window_max = 100_000;
        m.provider_session_id = None;
        assert!(!refresh_needed(&m, true, now));
        m.provider_session_id = Some("psid".into());
        m.background = 1;
        assert!(!refresh_needed(&m, true, now));
        // A failed refresh disables retries until the team is reopened.
        m.background = 0;
        m.context_tokens_used = 80_000;
        assert!(refresh_needed(&m, true, now));
        m.refresh_failed = true;
        assert!(!refresh_needed(&m, true, now));
        m.refresh_failed = false;
        // Zeroed context after a refresh never triggers again on its own.
        m.context_tokens_used = 0;
        m.last_active = Some(now - time::Duration::hours(2));
        assert!(!refresh_needed(&m, true, now));
    }
}
