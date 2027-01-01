//! Session manager and per-session actors between the UI and the providers.

mod file_mentions;
mod fork;
mod fsutil;
pub mod git;
mod handoff;
mod instructions;
mod manager;
mod memory;
mod multi;
mod review;
mod schedule;
mod session_actor;
mod shell_proxy;
mod team;
mod throwaway;
mod transcript;
pub mod turn_files;
pub mod worktree;
pub mod write_ledger;

use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::oneshot;
use xade_core::{
    Delivery, Effort, McpSpec, MemoryOp, MemoryScope, Message, MultiMemberSpec, MultiSession,
    MultiSessionId, ProviderEvent, ProviderId, QuotaWindow, SavedTeam, SavedTeamMember, ScheduleId,
    ScheduledTask, Session, SessionId, SessionStatus, ShellProxyStatus, TeamId, TeamMessage,
    TeamSetup, WorkspaceId,
};
use xade_store::WriterHandle;

pub use git::GitState;
pub use handoff::private_temp_dir;
pub use manager::SessionManager;
pub use memory::{
    MemoryMutation, MemoryRefusal, MemorySnapshot, MemorySource, MemoryStore, MemoryStoreError,
    MemoryUpdate, Place as MemoryPlace, TeamRef,
};
pub use review::{
    parse_review_suggested_prompt, parse_review_usage, ReviewUsage, BUNDLED_DIFF_REVIEW_PROMPT,
    DIFF_REVIEW_TOOL,
};
pub use schedule::{next_after, within_grace, ScheduleStore, ScheduleStoreError, GRACE_WINDOW};
pub use team::{TeamStore, TeamStoreError};
pub use throwaway::ExtractOutput;
pub use transcript::transcript;
pub use worktree::{Land, LandedFile, WorktreeError};

/// Which uncommitted changes a diff review looks at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewScope {
    /// The files this session changed: these (e.g. the window's `turn_files`, which also sees
    /// Bash edits) plus those of its edit tool calls. With none known, or more than a pathspec
    /// list can carry, the whole working tree is reviewed.
    Session(Vec<PathBuf>),
    /// Every uncommitted change under the session's folder.
    WorkingTree,
}

pub enum ManagerCmd {
    Create {
        workspace_id: WorkspaceId,
        cwd: PathBuf,
        provider: ProviderId,
        model_id: String,
        effort: Effort,
        auto_mode: bool,
    },
    /// Loads the row and spawns with `resume`; a no-op when the session is already live.
    Open {
        session_id: SessionId,
    },
    Send {
        session_id: SessionId,
        text: String,
        /// The id the user's message already has in the window, stored under it so a rewind can
        /// name the message; `None` gets a fresh one.
        message_id: Option<uuid::Uuid>,
        /// `Some` when sent while a turn was running.
        delivery: Option<Delivery>,
        /// Prepended to the prompt the provider sees; never stored or shown as the user's text.
        context: Option<String>,
    },
    Interrupt {
        session_id: SessionId,
    },
    /// `enable_auto` is "Approve & Enable Auto". `updated_input` is the input the tool runs with
    /// instead of the one it asked with: an answered question's (`xade_core::question`).
    RespondPermission {
        session_id: SessionId,
        request_id: String,
        allow: bool,
        enable_auto: bool,
        updated_input: Option<String>,
    },
    SetAutoMode {
        session_id: SessionId,
        on: bool,
    },
    /// Turns checks (tests, builds, linters) on or off for one session, persisted. A change
    /// notifies the model once, with the next message it gets (yours or a teammate's).
    SetChecksEnabled {
        session_id: SessionId,
        on: bool,
    },
    /// Runs one hidden check-only turn for the current changes without storing a user message,
    /// so the result updates the current code card's checks.
    RunChecks {
        session_id: SessionId,
    },
    /// Computer Use for a session; never stored. A process that does not have this spec yet is
    /// respawned with resume once idle; `None` applies to the next process only.
    SetComputerUse {
        session_id: SessionId,
        spec: Option<McpSpec>,
    },
    /// Applied at the next idle point with a resume respawn.
    SetModel {
        session_id: SessionId,
        model_id: String,
    },
    SetEffort {
        session_id: SessionId,
        effort: Effort,
    },
    /// Sets the title (live or dormant); an empty one is ignored. Imports overwrite the titles
    /// of imported sessions, so the UI offers this for Xade-origin sessions only.
    Rename {
        session_id: SessionId,
        title: String,
    },
    Close {
        session_id: SessionId,
    },
    /// Xade-origin sessions only: closes it if live, deletes the provider's transcript, then
    /// the row. Replies with `SessionDeleted`, or `Error` (nothing deleted) on any failure.
    DeleteSession {
        session_id: SessionId,
    },
    /// Xade-origin, single sessions only, while idle: erases the user message `from_message_id`
    /// and everything after it, from the store and the provider's own transcript, so the next
    /// send continues from what remains. Replies `SessionRewound`, or `RewindFailed` (nothing
    /// erased) on any failure.
    RewindSession {
        session_id: SessionId,
        from_message_id: uuid::Uuid,
    },
    /// Xade-origin, single sessions only, while idle: the same session continues with `provider`.
    /// Nothing starts until the next send, which hands over what that provider has not seen; its
    /// own earlier conversation in this session, if any, is resumed. Replies `ProviderSwitched`,
    /// or `ProviderSwitchFailed` (nothing changed) on any failure.
    SwitchProvider {
        session_id: SessionId,
        provider: ProviderId,
        model_id: String,
        effort: Effort,
    },
    /// Copies the session's history into a new Xade Code session for `provider`, which continues
    /// there with a one-time hand-off: a state snapshot the source provider writes from
    /// `handoff_prompt`, else the history transcript, followed by `resume_prompt`. Replies `ForkPreparing`, then
    /// `SessionForked`, or `ForkFailed` (nothing written) on any failure.
    Fork {
        session_id: SessionId,
        provider: ProviderId,
        /// What the source provider is asked about the transcript to produce the snapshot.
        handoff_prompt: String,
        /// Tells the new provider to continue the conversation, not discuss the hand-off; stored
        /// beside the hand-off files and added after the `@` line of the first send. Empty: none.
        resume_prompt: String,
    },
    /// Lands a Builder's worktree into the main folder (the user's button), uncommitted. Replies
    /// `WorktreeLanded` or an error text. Single Builder sessions only, while idle; off the loop.
    LandWorktree {
        session_id: SessionId,
    },
    /// Stops a Builder's idle CLI, leaves it dormant, and removes its worktree folder. Answers
    /// `WorktreeRemoved`. Off the manager loop.
    RemoveWorktree {
        session_id: SessionId,
    },
    /// Removes clean worktree folders under `<data dir>/worktrees`. Answers `WorktreesCleaned`.
    /// Off the manager loop.
    CleanWorktrees,
    /// `provider` reads the session's uncommitted changes (and its latest prompts) in a throwaway
    /// turn, and its answer is posted into the session as an assistant message tagged
    /// `DIFF_REVIEW_TOOL`. Replies `DiffReviewStarted`, then exactly one `DiffReviewReady` or
    /// `DiffReviewFailed`. Single sessions only, one review at a time per session. `model_id` and
    /// `effort` pick the reviewer's model; `None` falls back to its last choice, then its default.
    ReviewDiff {
        session_id: SessionId,
        provider: ProviderId,
        model_id: Option<String>,
        effort: Option<Effort>,
        /// What the reviewer is told to do; `None` is `BUNDLED_DIFF_REVIEW_PROMPT`.
        instructions: Option<String>,
        scope: ReviewScope,
    },
    /// One read-only throwaway turn: `provider` answers `prompt` with read-only access to `cwd`
    /// and nothing is stored (the answer only goes to `reply`, exactly once). `None` model and
    /// effort fall back to the provider's last choice, then its default. The turn stops when
    /// `cancel` turns true, when the receiver of `reply` is dropped, or when the app shuts down.
    AskReadOnly {
        provider: ProviderId,
        model_id: Option<String>,
        effort: Option<Effort>,
        cwd: PathBuf,
        prompt: String,
        cancel: tokio::sync::watch::Receiver<bool>,
        reply: tokio::sync::oneshot::Sender<Result<ExtractOutput, String>>,
    },
    /// Stops the session's running review; it ends with `DiffReviewFailed`.
    CancelReviewDiff {
        session_id: SessionId,
    },
    /// Reads every provider's own history and imports what is new or newer (idempotent).
    /// Replies with `AppEventKind::ImportDone`.
    Import,
    /// `Import` for one provider, e.g. one that just became available.
    ImportProvider(ProviderId),
    /// The note a provider conversation that does not exist yet gets in front of its first
    /// prompt, after any hand-off: sessions created or woken from now on, never stored. `None`
    /// (the start value) adds nothing.
    SetPreamble(Option<String>),
    /// The always-on checks report note a provider conversation that does not exist yet gets
    /// after any rich-output note and before memory: sessions created or woken from now on, never
    /// stored. `None` (the start value) adds nothing.
    SetChecksPrompt(Option<String>),
    /// Whether sessions and teams created from now on start with checks on. On at start.
    SetChecksByDefault(bool),
    /// Whether the shell wrapper is attached to new spawns. On at start; dormant and new
    /// sessions follow immediately, running sessions keep their current wrapper until respawn.
    SetShellProxyEnabled(bool),
    /// How many consecutive agent-to-agent broadcast hops a Multi-Session chains before it
    /// pauses. `None` (the default) is no limit; `Some(n)` pauses after `n.max(1)` consecutive
    /// hops. A team already past a lowered cap pauses at its next hop.
    SetMaxBroadcastHops(Option<u32>),
    /// Whether directed broadcasts may use `steer="true"` to reach a working teammate mid-turn.
    /// Off at start. A team's Lead may always steer working teammates with `steer="true"` even
    /// when this is off.
    SetTeamSteer(bool),
    /// Shared memory on or off, from now on: the note new provider conversations get, the memory
    /// tags in replies and `/remember`/`/forget`. On at start; nothing without a memory folder.
    SetMemoryEnabled(bool),
    /// A change the user made in the window (save a proposal, undo). Replies with
    /// `MemoryUpdated`, `MemoryRejected` or `Error` for `session_id`.
    ApplyMemoryOp {
        session_id: Option<SessionId>,
        scope: MemoryScope,
        place: memory::Place,
        op: MemoryOp,
    },
    /// Re-reads a place's memory; replies with `AppEventKind::MemorySnapshot`.
    ReadMemorySnapshot {
        place: memory::Place,
    },
    /// Replies with `TeamsListed`. This and the other saved-team commands do nothing without a
    /// data folder; a failure is an `Error`.
    ListTeams,
    /// Creates or updates a saved team; replies with `TeamSaved`.
    SaveTeam(SavedTeam),
    /// Copies a saved team, with its instructions and memory, optionally over another roster;
    /// replies with `TeamCopied`.
    CopyTeam {
        source_id: TeamId,
        members_override: Option<Vec<SavedTeamMember>>,
    },
    /// Deletes a saved team, its instructions and memory; chats stay. Replies with
    /// `TeamDeleted`.
    DeleteTeam(TeamId),
    /// Makes a stored multi-session one of a saved team's; replies with `MultiTeamLinked`. Open
    /// members use the team's memory from now on; nothing is sent to a running conversation.
    LinkMultiTeam {
        multi_id: MultiSessionId,
        team_id: TeamId,
    },
    /// Creates or updates a saved team and replaces its `instructions.md` as one change, unless
    /// the file changed since `expected_hash` was read: then nothing is written. Replies with
    /// `TeamSaved` and `TeamInstructionsSaved`, or `TeamInstructionsConflict`.
    SaveTeamWithInstructions {
        team: SavedTeam,
        text: String,
        expected_hash: Option<u64>,
    },
    /// Replies with `TeamDetailLoaded`.
    ReadTeamDetail(TeamId),
    /// Replaces a team's `instructions.md` unless it changed since `expected_hash` was read.
    /// Replies with `TeamInstructionsSaved` or `TeamInstructionsConflict`.
    WriteTeamInstructions {
        team_id: TeamId,
        text: String,
        expected_hash: Option<u64>,
    },
    /// Replaces a team's memory markdown unless it changed since `expected_hash` was read.
    /// Replies with `TeamMemorySaved` or `TeamMemoryConflict`.
    WriteTeamMemory {
        team_id: TeamId,
        text: String,
        expected_hash: Option<u64>,
    },
    /// Creates a multi-session team; members start dormant and spawn lazily on first message.
    CreateMulti {
        workspace_id: WorkspaceId,
        cwd: PathBuf,
        title: String,
        members: Vec<MultiMemberSpec>,
        /// The saved team it starts from.
        team_id: Option<TeamId>,
        /// Explicit style and worktree choice; when set, wins over the saved team's values.
        setup: Option<TeamSetup>,
    },
    /// Creates a multi-session seeded with `source_session_id`'s prior user/assistant conversation
    /// (omitting tool calls), leaving the original session intact in the store.
    PromoteToMulti {
        source_session_id: SessionId,
        workspace_id: WorkspaceId,
        cwd: PathBuf,
        title: String,
        members: Vec<MultiMemberSpec>,
        /// The saved team it starts from.
        team_id: Option<TeamId>,
        /// Explicit style and worktree choice; when set, wins over the saved team's values.
        setup: Option<TeamSetup>,
    },
    /// Opens a stored multi-session; members open dormant until addressed or broadcast to.
    OpenMulti {
        multi_id: MultiSessionId,
    },
    /// Sends a user message to a multi-session (`@handle: msg` targets one member; otherwise all).
    /// User messages can steer (`steer: true`) into a running member; broadcasts queue for
    /// non-Leads by default, while a team's Lead can always steer working teammates with
    /// `steer="true"` and other teammates can when team steering is on.
    SendMulti {
        multi_id: MultiSessionId,
        text: String,
        steer: bool,
        context: Option<String>,
    },
    /// Steers one waiting Team feed message into the team now, even when
    /// `team_send_while_running` is off/queue. Unknown ids are a no-op.
    SteerTeamMessage {
        multi_id: MultiSessionId,
        message_id: uuid::Uuid,
    },
    /// Interrupts all running members of a multi-session and clears all pending queues.
    InterruptMultiAll {
        multi_id: MultiSessionId,
    },
    /// Resets the consecutive broadcast hop cap and resumes queued broadcast delivery.
    ResumeMultiBroadcasts {
        multi_id: MultiSessionId,
    },
    /// Renames a multi-session.
    RenameMulti {
        multi_id: MultiSessionId,
        title: String,
    },
    /// Closes all member sessions of a multi-session.
    CloseMulti {
        multi_id: MultiSessionId,
    },
    /// Closes live members, deletes each member's provider transcript, then cascades DB rows.
    DeleteMulti {
        multi_id: MultiSessionId,
    },
    /// Creates or updates a scheduled task; the manager keeps the fields it owns (`last_*`) of an
    /// existing one. Replies with `SchedulesUpdated`, or `Error` for an invalid task.
    SaveSchedule(ScheduledTask),
    /// Deletes a scheduled task; a run already going finishes. Replies with `SchedulesUpdated`.
    DeleteSchedule(ScheduleId),
    /// Re-reads `schedules.json` after it changed outside the manager (a backup import). Replies
    /// with `SchedulesUpdated`, or `Error` when the file cannot be read.
    ReloadSchedules,
    /// Runs a task now, apart from its schedule; nothing while it is already running.
    RunScheduleNow(ScheduleId),
    /// Replies once every child has exited.
    ShutdownAll(oneshot::Sender<()>),
}

/// What a session's provider gets in front of the next message after a provider change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandoffNote {
    /// It continues its own earlier conversation and only gets what it missed.
    pub resumed: bool,
    /// The user's and the agents' messages it is told.
    pub messages: usize,
    /// Size of the whole text.
    pub bytes: usize,
}

#[derive(Debug, Clone)]
pub struct AppEvent {
    /// `None` for global events (quota, import, git).
    pub session_id: Option<SessionId>,
    pub kind: AppEventKind,
}

/// Progress of a turn's time-to-first-output measurement.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TtftEvent {
    Started,
    Done(f32),
    Cancelled,
}

#[derive(Debug, Clone)]
pub enum AppEventKind {
    Status(SessionStatus),
    /// The provider started a turn on its own while idle (e.g. a finished background task or
    /// subagent); the next assistant/tool message begins a new card turn.
    AutonomousTurn,
    /// Every provider event except `Quota`, with the actor's persisted timestamp when the event
    /// created a stored message (`AssistantText`, `ToolUse`, `ToolResult`); deltas are never
    /// persisted.
    Provider(ProviderEvent, time::OffsetDateTime),
    /// Live estimated output token rate (tokens/sec), throttled to at most 1 Hz.
    TokenRate(f32),
    /// Time to first output of each turn: started at prompt dispatch, done at first output, or
    /// cancelled by an interrupt.
    Ttft(TtftEvent),
    /// What a team member's finished turn changed in the working tree.
    TurnFiles(crate::turn_files::TurnChanges),
    /// A Builder's worktree landed into the main folder uncommitted; `files` are its changed files.
    WorktreeLanded {
        session_id: SessionId,
        at: time::OffsetDateTime,
        files: Vec<LandedFile>,
    },
    /// Reply to `RemoveWorktree`: `kept` is `None` when the folder was removed, else why it stayed.
    WorktreeRemoved {
        session_id: SessionId,
        path: PathBuf,
        kept: Option<String>,
    },
    /// Reply to `CleanWorktrees`: how many folders were removed and the folders kept with why.
    WorktreesCleaned {
        removed: usize,
        kept: Vec<(PathBuf, String)>,
    },
    /// A team member turn's starting snapshot, so the window can record it if the app quits
    /// mid-turn.
    TurnBase(Arc<crate::turn_files::Snapshot>),
    SessionCreated(Session),
    /// A new session's row is now readable: its first message was stored.
    SessionStored,
    /// Reply to `Open`: the stored row and its full history.
    SessionOpened {
        session: Session,
        messages: Vec<Message>,
    },
    Quota(QuotaWindow),
    /// Reply to `Import`, one per provider's history: sessions created and sessions replaced by a
    /// newer transcript, and how many providers are still being read.
    ImportDone {
        imported: u32,
        updated: u32,
        pending: u32,
    },
    /// Produced by the UI, not the manager.
    Git {
        dir: PathBuf,
        state: GitState,
        /// Read by a Git window scan, so no refresh request is waiting for it.
        scan: bool,
    },
    SessionDeleted {
        session_id: SessionId,
    },
    /// Reply to `RewindSession`: the messages that remain.
    SessionRewound {
        session_id: SessionId,
        messages: Vec<Message>,
    },
    /// A `RewindSession` ended with nothing erased; `error` is ready to show.
    RewindFailed {
        session_id: SessionId,
        error: String,
    },
    /// Reply to `SwitchProvider`: the session with its new provider, and the one it left, which
    /// wrote every message so far that names no provider.
    ProviderSwitched {
        session: Session,
        from: ProviderId,
        handoff: Option<HandoffNote>,
    },
    /// A `SwitchProvider` ended with nothing changed; `error` is ready to show.
    ProviderSwitchFailed {
        session_id: SessionId,
        error: String,
    },
    /// Follows `SessionOpened` when the session changed provider and has sent nothing since.
    HandoffPending(HandoffNote),
    /// A `Fork` started (the session id is the source); it always ends with `SessionForked` or
    /// `ForkFailed` for that source.
    ForkPreparing {
        from: SessionId,
    },
    /// A `Fork` of `from` ended with nothing written; `message` is ready to show.
    ForkFailed {
        from: SessionId,
        message: String,
    },
    /// A fork's snapshot turn runs a throwaway conversation on a provider (`active`) until it
    /// is deleted (not active). Global event; its id must not count as a change in the sessions
    /// running elsewhere.
    Throwaway {
        provider_session_id: String,
        active: bool,
    },
    /// A `ReviewDiff` was accepted; the session id is the reviewed one. It always ends with
    /// `DiffReviewReady` or `DiffReviewFailed` for that session.
    DiffReviewStarted {
        reviewer: ProviderId,
    },
    /// The review is stored in the session as `message` (an assistant message of `reviewer`, with
    /// no suggested prompt in its text). The session's own provider gets it with the user's next
    /// message. `suggested_prompt` is what the reviewer proposes the user tells the coding agent.
    DiffReviewReady {
        reviewer: ProviderId,
        message: Message,
        suggested_prompt: Option<String>,
    },
    /// The review ended with nothing stored; `message` is ready to show. `is_warning` is true
    /// for expected non-errors (e.g. no uncommitted changes) so the UI shows a quiet warning
    /// instead of opening the error report dialog.
    DiffReviewFailed {
        reviewer: ProviderId,
        message: String,
        is_warning: bool,
    },
    /// Reply to `Fork`: the stored copy, not yet opened.
    SessionForked {
        from: SessionId,
        session_id: SessionId,
    },
    /// Reply to `CreateMulti`: stored parent row and ordered member sessions (all dormant/idle).
    MultiCreated {
        multi: MultiSession,
        members: Vec<Session>,
    },
    /// Reply to `PromoteToMulti`: newly created multi-session with seeded history and the single
    /// session it was promoted from (left intact in the store).
    MultiPromoted {
        source_session_id: SessionId,
        multi: MultiSession,
        members: Vec<(Session, Vec<Message>)>,
        team_messages: Vec<TeamMessage>,
    },
    /// Reply to `OpenMulti`: stored parent, ordered member histories, and shared Team feed.
    MultiOpened {
        multi: MultiSession,
        members: Vec<(Session, Vec<Message>)>,
        team_messages: Vec<TeamMessage>,
    },
    /// `OpenMulti` failed for `multi_id` (e.g. deleted before restore); lets UI drop ghost windows.
    MultiOpenFailed {
        multi_id: MultiSessionId,
        message: String,
    },
    /// A new user or broadcast entry appended to a multi-session's Team feed.
    MultiTeamMessage {
        multi_id: MultiSessionId,
        message: TeamMessage,
    },
    /// Team feed message ids still waiting to be delivered (held by their sender or queued on a
    /// recipient); empty when nothing waits.
    MultiPendingMessages {
        multi_id: MultiSessionId,
        ids: Vec<uuid::Uuid>,
    },
    /// A Team feed message's delivery changed (e.g. a waiting message was manually steered).
    MultiTeamMessageDelivery {
        multi_id: MultiSessionId,
        message_id: uuid::Uuid,
        delivery: Delivery,
    },
    MultiRenamed {
        multi_id: MultiSessionId,
        title: String,
    },
    /// Auto-delivery of broadcasts paused (or resumed) due to the consecutive hop cap.
    MultiBroadcastPaused {
        multi_id: MultiSessionId,
        paused: bool,
        hops: u32,
    },
    MultiClosed {
        multi_id: MultiSessionId,
    },
    MultiDeleted {
        multi_id: MultiSessionId,
        /// The member sessions whose rows and transcripts were deleted with it.
        members: Vec<SessionId>,
    },
    /// A user prompt or delivered broadcast written by the runtime into a multi-session member.
    MemberMessage(Message),
    /// A team member's lazy context refresh replaced its provider session; the UI inserts a
    /// subtle inline divider in its transcript.
    MemberRefreshed {
        multi_id: MultiSessionId,
        session_id: SessionId,
    },
    /// A prompt stored in a single session on `Send`. Desktop sends carry their own message id,
    /// so a window skips a message it already shows; a remote client's does not match any.
    UserMessage {
        message: Message,
    },
    /// A `RespondPermission` was handled; windows drop the matching prompt. `auto_enabled` is
    /// set when the answer also turned Auto on, which the session's window must then show.
    PermissionResolved {
        request_id: String,
        auto_enabled: bool,
    },
    /// A `SetAutoMode` was handled; windows mirror it on the session's Auto toggle.
    AutoModeChanged {
        on: bool,
    },
    /// The session spawn's shell-wrapper status, so the checks card can explain when piped
    /// checks are not verified automatically.
    ShellProxyStatus(ShellProxyStatus),
    /// What memory holds for a workspace: sent when one of its sessions is created or opened,
    /// and in reply to `ReadMemorySnapshot`. Global event.
    MemorySnapshot(MemorySnapshot),
    /// A memory change was written. The session is the one it came from, if any.
    MemoryUpdated(MemoryUpdate),
    /// A memory change was refused and nothing was written.
    MemoryRejected(MemoryRefusal),
    /// Every saved team.
    TeamsListed(Vec<SavedTeam>),
    TeamSaved(SavedTeam),
    TeamCopied(SavedTeam),
    TeamDeleted(TeamId),
    MultiTeamLinked {
        multi_id: MultiSessionId,
        team_id: TeamId,
    },
    TeamDetailLoaded {
        team_id: TeamId,
        instructions: String,
        /// Sent back with the next write to catch changes made elsewhere.
        instructions_hash: u64,
        memory: String,
        memory_hash: u64,
    },
    /// `ReadTeamDetail` failed; the Teams modal shows this with a Retry instead of spinning.
    TeamDetailFailed {
        team_id: TeamId,
        message: String,
    },
    TeamInstructionsSaved {
        team_id: TeamId,
        hash: u64,
    },
    TeamInstructionsConflict {
        team_id: TeamId,
    },
    TeamMemorySaved {
        team_id: TeamId,
        hash: u64,
    },
    TeamMemoryConflict {
        team_id: TeamId,
    },
    /// Every scheduled task, sent at start and after each change, run or finished run. Global
    /// event; nothing without a schedules file.
    SchedulesUpdated(Vec<ScheduledTask>),
    Error(String),
}

/// Waits until every write sent so far is applied.
pub async fn flush(writer: &WriterHandle) {
    let w = writer.clone();
    match tokio::task::spawn_blocking(move || w.flush()).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::error!(error = %e, "store flush failed"),
        Err(e) => tracing::error!(error = %e, "store flush task failed"),
    }
}
