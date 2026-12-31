//! One task per live session: the only place provider events become writes and `AppEvent`s.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use time::OffsetDateTime;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::{oneshot, watch};
use tokio::time::timeout;
use uuid::Uuid;
use xade_core::computer::{holds_screenshot, is_computer_call, stored_input, stored_output};
use xade_core::{
    extract_broadcasts, extract_memory_tags, is_background_result, set_shell_run,
    set_subagent_shell, AgentProvider, Delivery, Effort, McpSpec, Message, ProviderEvent, Role,
    Session, SessionCommand, SessionHandle, SessionId, SessionStatus, ShellProxyStatus, ShellRun,
    ShellRunWire, ShellWiring, SpawnConfig, SubagentShell, TaskEnd, TokenMeter,
    SUBAGENT_OUTPUT_MAX, SUBAGENT_SHELL_MAX,
};
use xade_store::{WriteOp, WriterHandle};

use crate::git;
use crate::instructions::{self, Fixed, Top};
use crate::memory::{Memory, MemorySource, Place, TeamRef};
use crate::multi::{
    format_broadcast_prompt, LandRequest, MemberSignal, MemberSnapshot, PendingBroadcast,
    PendingUserMsg, WaveSnapshot,
};
use crate::review::{
    call_paths, edit_call_paths, guest_message, guest_review_context, GuestReview,
};
use crate::shell_proxy::{stored_shell_run, ShellRuntime};
use crate::team::TeamStore;
use crate::turn_files::{self, Snapshot, TurnChanges};
use crate::write_ledger::ledger;
use crate::{AppEvent, AppEventKind, TtftEvent};
use xade_proof::{is_edit_tool, is_shell_tool};

/// How long a failed first turn waits to see whether the CLI is leaving, when that would mean the
/// resumed conversation is gone. Codex and Grok take about 0.1 s.
const LOST_CONVERSATION_EXIT: Duration = Duration::from_secs(1);

/// What a scheduled run's first turn tells the manager, which decides how the run ended.
pub(crate) enum ScheduledSignal {
    /// A finished assistant text block, whose last `<schedule_status>` tag is the verdict.
    AssistantText { session_id: SessionId, text: String },
    /// The first turn ended: the session went idle, failed, or was closed.
    TurnEnded {
        session_id: SessionId,
        error: Option<String>,
    },
}

pub(crate) enum ActorCmd {
    /// Text, delivery, and context the provider gets in front of the text.
    Send(String, Option<Delivery>, Option<String>, Option<Uuid>),
    /// Team user prompt tagged with manager dispatch sequence and interrupt epoch so races with
    /// `NeedsApproval` or stale `Idle` signals never drop or reorder prompts.
    SendTeamUser {
        team_message_id: Uuid,
        text: String,
        delivery: Option<Delivery>,
        context: Option<String>,
        dispatch_seq: u64,
        epoch: u64,
        snapshot: WaveSnapshot,
    },
    /// One or more coalesced team broadcasts. `steer` delivers into a running turn; a
    /// non-steering broadcast is deferred back if the actor is not Idle. `steer_enabled` adds
    /// the steer syntax reminder to the broadcast prompt header.
    SendBroadcast {
        batch: Vec<PendingBroadcast>,
        status_summary: String,
        dispatch_seq: u64,
        epoch: u64,
        snapshot: WaveSnapshot,
        steer: bool,
        steer_enabled: bool,
        /// The team's Lead handle, if the chat has one.
        lead: Option<String>,
        /// Whether the chat uses the Open discussion style.
        open: bool,
    },
    Interrupt,
    Respond {
        request_id: String,
        allow: bool,
        enable_auto: bool,
        updated_input: Option<String>,
    },
    SetAutoMode(bool),
    SetChecksEnabled(bool),
    /// One hidden check-only turn; no user message is stored.
    RunChecks,
    SetComputerUse(Option<McpSpec>),
    SetModel(String),
    SetEffort(Effort),
    Rename(String),
    /// The saved team the session belongs to from now on.
    LinkTeam(Option<TeamRef>),
    /// A guest provider's diff review: stored as an assistant message once the session is idle,
    /// and given to the provider with the next user message.
    AppendGuestReview(GuestReview),
    Close,
    /// Stops the child and ends the actor without reporting `Closed` (a context refresh swaps
    /// the actor for a fresh dormant session).
    Shutdown,
    /// `Shutdown` only when nothing runs, background agents included; the answer says whether it
    /// did, after every write of the session was sent.
    Release(oneshot::Sender<Released>),
}

/// The answer to `ActorCmd::Release`.
pub(crate) enum Released {
    /// Something runs: the actor goes on.
    Busy,
    /// The actor ended.
    Stored,
    /// The actor ended with nothing in the store, so this is all there is of the session.
    Unstored(Box<Session>),
}

#[derive(Clone)]
struct ShellCall {
    /// The exact raw command string from the tool payload.
    command: String,
    /// Xade's receive time for the tool call, in Unix milliseconds.
    started_at: i64,
}

/// A prompt the provider got, with what it was built from.
struct SentPrompt {
    context: Option<String>,
    text: String,
    notice: bool,
    /// The exact text sent.
    sent: String,
}

#[derive(Default)]
struct LandTurn {
    had: bool,
    waking: bool,
    allowed: bool,
}

/// Where a team member turn's starting snapshot came from (or why it has none).
enum TurnBase {
    /// Inside a git repo; the snapshot is `None` when its 300ms cap timed out or git failed.
    Repo(Option<Arc<Snapshot>>),
    /// Outside any git repo.
    OutsideRepo,
}

pub(crate) struct Actor {
    session: Session,
    /// Where the provider works: the Builder's worktree folder or the main folder.
    cwd: PathBuf,
    /// The main workspace folder, used for Shared Memory only.
    main_cwd: PathBuf,
    /// The root of the Builder's worktree, which holds `cwd`.
    worktree_root: Option<PathBuf>,
    /// The repo root around `cwd`, once a turn has started.
    repo: Option<PathBuf>,
    provider: Arc<dyn AgentProvider>,
    meter: Option<TokenMeter>,
    meter_epoch: tokio::time::Instant,
    /// Last `TokenRate` emit, kept across meter resets to cap updates at 1 Hz.
    last_rate_emit: Option<tokio::time::Instant>,
    /// When the current turn's prompt went out, until first output or cancellation.
    ttft_start: Option<tokio::time::Instant>,
    writer: WriterHandle,
    out: UnboundedSender<AppEvent>,
    handle: SessionHandle,
    status: SessionStatus,
    next_seq: i64,
    pending_model: Option<String>,
    pending_effort: Option<Effort>,
    /// Auto changed on a provider that needs a new process for it.
    pending_auto: bool,
    /// What the next process gets.
    computer_use: Option<McpSpec>,
    /// The built-in tools server for every process of this session, when supported.
    tools: Option<McpSpec>,
    /// What the running process was started with.
    computer_attached: Option<McpSpec>,
    /// Calls of the `computer` tool awaiting their result, which is cleaned before storing.
    computer_calls: HashSet<String>,
    /// Tool calls whose background command the running process has not reported the end of.
    background_tasks: HashSet<String>,
    /// Open shell calls inside subagents, by child tool id: (parent id, command, unix millis).
    subagent_shell_calls: HashMap<String, (String, String, i64)>,
    /// Finished subagent shell runs, by parent tool id.
    subagent_shell_runs: HashMap<String, Vec<SubagentShell>>,
    subagent_shell_stored: HashMap<String, ShellRun>,
    /// Calls whose subagent runs cannot prove anything here (isolated or another folder).
    isolated_calls: HashSet<String>,
    /// Foreground shell tool calls awaiting their telemetry record.
    shell_calls: HashMap<String, ShellCall>,
    /// Shared shell-proxy receiver and per-session wiring.
    shell_runtime: Option<Arc<ShellRuntime>>,
    /// This actor's current shell-proxy registration generation.
    shell_registration: Option<u64>,
    /// Status last reported for this session's shell wrapper.
    shell_proxy_status: Option<ShellProxyStatus>,
    last_error: Option<String>,
    /// A fork's history, team history or team first-prompt pieces, prepended to the first prompt
    /// only.
    handoff: Option<String>,
    /// The checks state in a prompt the provider has not answered yet; it becomes
    /// `session.checks_announced` with the first output, and is dropped when none comes.
    checks_sent: Option<bool>,
    /// Top instructions assembled before the last spawn.
    instructions: Option<String>,
    /// Fixed top-instruction inputs, for the fresh gather before the first prompt.
    instructions_fixed: Fixed,
    /// Whether the current spawn delivered top instructions through the provider channel.
    instructions_delivered: bool,
    /// Whether the current spawn resumed an existing provider conversation.
    instructions_resumed: bool,
    /// Top-instruction text sent with an unanswered prompt (prepended or via the channel);
    /// becomes `session.instructed_session` on the first answer and is dropped without output.
    instructions_sent: Option<String>,
    /// The current spawn's required prompt instructions were confirmed by output.
    spawn_instructions_done: bool,
    /// After a fallback respawn, later spawns of this actor also skip the instruction channel.
    skip_instruction_channel: bool,
    /// Whether the current spawn has produced any provider output.
    spawn_output_seen: bool,
    /// Stop/Close/Shutdown or a planned respawn prevents a startup fallback for this spawn.
    spawn_retry_blocked: bool,
    /// Prompts sent to the current child with no output yet, in order, for a startup retry.
    pending_prompts: VecDeque<SentPrompt>,
    /// The whole history, for a fresh conversation if the one this actor resumed is gone. Only
    /// after a provider change, and only until the resumed one answers.
    restart_history: Option<String>,
    /// The conversation given up for a fresh one that has not started yet.
    abandoned: Option<String>,
    /// A startup error held back until we know whether the process exits and the retry works.
    pending_error_event: Option<(String, OffsetDateTime)>,
    /// Top-instruction read errors already shown to the user in this actor.
    instructions_errors: HashSet<String>,
    /// The hand-off sent and not yet seen processed (no assistant output since). Put back when
    /// the turn ends first (stopped during the handshake, errored), so it is not lost.
    handoff_sent: Option<String>,
    /// A new session has no row until its first message, so one nobody wrote in leaves nothing.
    /// Until then `UpdateSession` writes match no row and `session` carries every change.
    unstored: bool,
    /// The row was just inserted and `SessionStored` is still to be sent.
    announce_stored: bool,
    /// When this session belongs to a multi-session, signals status and assistant text back to
    /// `SessionManager` for broadcast routing and queue draining.
    team: Option<(UnboundedSender<MemberSignal>, u64)>,
    /// Latest team dispatch sequence received by this actor (echoed on `Status` signals).
    dispatch_seq: u64,
    /// Where the current team turn's starting snapshot came from; `None` outside a team turn.
    /// A `Repo(None)` snapshot failed/timed out and still counts as a git repo (no edit fallback).
    turn_base: Option<TurnBase>,
    /// The current team turn emitted at least one broadcast.
    turn_broadcast: bool,
    /// A Bash tool call ran in the current team turn.
    turn_used_bash: bool,
    /// Workspace-relative edit-tool paths seen in the current team turn.
    turn_edits: Vec<PathBuf>,
    /// Edit tool calls awaiting their result, to count only successful edits.
    turn_edit_calls: HashMap<String, (String, String)>,
    /// Background agents still running after the turn (from `ProviderEvent::BackgroundAgents`).
    background: u32,
    /// True after a non-empty `TextDelta` and until the block finalizes or the turn ends.
    has_live_text: bool,
    /// `(seq, created_at)` slots reserved before a steered user message while text was streaming,
    /// so the finalizing `AssistantText` persists above the steer in SQLite.
    pre_steer_slots: VecDeque<(i64, OffsetDateTime)>,
    memory: Option<Memory>,
    /// Whether the fresh gather before a session's first prompt has run.
    first_prompt_gathered: bool,
    teams: Option<TeamStore>,
    saved_team: Option<TeamRef>,
    /// The running turn started with the user's own prompt, not a teammate's broadcast or the
    /// CLI by itself. Only such a turn may change memory without asking.
    human_turn: bool,
    /// Mirrors `self.status` so `SessionManager` can inspect live actor status without blocking.
    status_tx: Option<watch::Sender<SessionStatus>>,
    /// Diff reviews that arrived mid-turn: stored when the turn ends, so they never land between
    /// a turn's own messages.
    guest_reviews: VecDeque<GuestReview>,
    /// Stored reviews (reviewer name, text) the provider has not been given yet: prepended to the
    /// next user prompt, never stored with it.
    pending_guest_reviews: Vec<(String, String)>,
    /// The reviews sent with the running prompt and not yet seen processed (no output since): put
    /// back when the turn ends first, like `handoff_sent`.
    guest_reviews_sent: Vec<(String, String)>,
    /// Set for a scheduled run until its first turn ends; follow-up turns never signal.
    scheduled: Option<UnboundedSender<ScheduledSignal>>,
    /// The scheduled run's prompt was sent, so the next idle or error is its turn ending.
    scheduled_sent: bool,
    /// A provider-started turn is in flight and its first persisted message has not been marked
    /// as starting that turn yet.
    pending_turn_start: bool,
}

impl Drop for Actor {
    fn drop(&mut self) {
        if let Some(runtime) = &self.shell_runtime {
            runtime.unregister_session(self.session.id, self.shell_registration);
        }
    }
}

impl Actor {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        session: Session,
        cwd: PathBuf,
        main_cwd: PathBuf,
        provider: Arc<dyn AgentProvider>,
        writer: WriterHandle,
        out: UnboundedSender<AppEvent>,
        handle: SessionHandle,
        next_seq: i64,
    ) -> Self {
        let instructions_delivered = handle.instructions_delivered;
        let instructions_resumed = session.provider_session_id.is_some();
        let meter = provider
            .token_counting(&session.model_id)
            .map(TokenMeter::new);
        let meter_epoch = tokio::time::Instant::now();
        Self {
            session,
            cwd,
            main_cwd,
            worktree_root: None,
            repo: None,
            provider,
            meter,
            meter_epoch,
            last_rate_emit: None,
            ttft_start: None,
            writer,
            out,
            handle,
            status: SessionStatus::Idle,
            next_seq,
            turn_base: None,
            turn_broadcast: false,
            turn_used_bash: false,
            turn_edits: Vec::new(),
            turn_edit_calls: HashMap::new(),
            pending_model: None,
            pending_effort: None,
            pending_auto: false,
            computer_use: None,
            tools: None,
            computer_attached: None,
            computer_calls: HashSet::new(),
            background_tasks: HashSet::new(),
            subagent_shell_calls: HashMap::new(),
            subagent_shell_runs: HashMap::new(),
            subagent_shell_stored: HashMap::new(),
            isolated_calls: HashSet::new(),
            shell_calls: HashMap::new(),
            shell_runtime: None,
            shell_registration: None,
            shell_proxy_status: None,
            last_error: None,
            handoff: None,
            checks_sent: None,
            instructions: None,
            instructions_fixed: Fixed::default(),
            instructions_delivered,
            instructions_resumed,
            instructions_sent: None,
            spawn_instructions_done: false,
            skip_instruction_channel: false,
            spawn_output_seen: false,
            spawn_retry_blocked: false,
            pending_prompts: VecDeque::new(),
            restart_history: None,
            abandoned: None,
            pending_error_event: None,
            instructions_errors: HashSet::new(),
            handoff_sent: None,
            unstored: false,
            announce_stored: false,
            team: None,
            dispatch_seq: 0,
            background: 0,
            has_live_text: false,
            pre_steer_slots: VecDeque::new(),
            memory: None,
            first_prompt_gathered: false,
            teams: None,
            saved_team: None,
            human_turn: false,
            status_tx: None,
            guest_reviews: VecDeque::new(),
            pending_guest_reviews: Vec::new(),
            guest_reviews_sent: Vec::new(),
            scheduled: None,
            scheduled_sent: false,
            pending_turn_start: false,
        }
    }

    /// Reports the first turn to the manager as a scheduled run.
    pub(crate) fn with_scheduled(mut self, tx: Option<UnboundedSender<ScheduledSignal>>) -> Self {
        self.scheduled = tx;
        self
    }

    /// A session that is not in the store yet.
    pub(crate) fn unstored(mut self) -> Self {
        self.unstored = true;
        self
    }

    /// Text the provider gets in front of the first prompt (see `handoff`).
    pub(crate) fn with_handoff(mut self, handoff: Option<String>) -> Self {
        self.handoff = handoff;
        self
    }

    /// The whole history, for when the resumed conversation is gone (see `restart_history`).
    pub(crate) fn with_restart_history(mut self, history: Option<String>) -> Self {
        self.restart_history = history;
        self
    }

    /// The top-instruction text, fixed inputs and how the spawn delivered them.
    pub(crate) fn with_top_instructions(mut self, top: Top) -> Self {
        self.instructions = top.text;
        self.instructions_fixed = top.fixed;
        self.instructions_delivered = top.delivered;
        self.instructions_resumed = top.resumed;
        self.instructions_errors.extend(top.reported_errors);
        self
    }

    fn spawn_instructions(&self) -> Option<String> {
        if self.skip_instruction_channel {
            return None;
        }
        self.provider
            .supports_instructions()
            .then(|| self.instructions.clone())
            .flatten()
    }

    /// A failed spawn before any output can be retried once without the instruction channel.
    fn can_retry_spawn_without_instructions(&self) -> bool {
        self.instructions_delivered
            && !self.spawn_output_seen
            && !self.spawn_retry_blocked
            && !self.skip_instruction_channel
    }

    /// A resumed conversation that died before any output can be replaced once by a fresh one.
    fn can_restart_conversation(&self) -> bool {
        self.restart_history.is_some() && !self.spawn_output_seen && !self.spawn_retry_blocked
    }

    fn can_retry_startup(&self) -> bool {
        self.can_retry_spawn_without_instructions() || self.can_restart_conversation()
    }

    /// Reviews that arrived while the session was dormant, for the first prompt.
    pub(crate) fn with_guest_reviews(mut self, reviews: Vec<(String, String)>) -> Self {
        self.pending_guest_reviews = reviews;
        self
    }

    /// Attaches the multi-session coordinator channel and open generation.
    pub(crate) fn with_team(mut self, team: Option<(UnboundedSender<MemberSignal>, u64)>) -> Self {
        self.team = team;
        self
    }

    /// The spec the process handed to `new` was started with.
    pub(crate) fn with_computer_use(mut self, spec: Option<McpSpec>) -> Self {
        self.computer_use.clone_from(&spec);
        self.computer_attached = spec;
        self
    }

    /// The built-in tools server for this session's processes.
    pub(crate) fn with_tools(mut self, tools: Option<McpSpec>) -> Self {
        self.tools = tools;
        self
    }

    pub(crate) fn with_memory(mut self, memory: Option<Memory>) -> Self {
        self.memory = memory;
        self
    }

    /// The Builder's worktree, brought up to date before each turn.
    pub(crate) fn with_worktree_root(mut self, root: Option<PathBuf>) -> Self {
        self.worktree_root = root;
        self
    }

    /// The saved team of a multi-session member, and where teams are kept.
    pub(crate) fn with_saved_team(
        mut self,
        teams: Option<TeamStore>,
        saved_team: Option<TeamRef>,
    ) -> Self {
        self.teams = teams;
        self.saved_team = saved_team;
        self
    }

    pub(crate) fn with_status_watch(mut self, tx: watch::Sender<SessionStatus>) -> Self {
        tx.send_replace(self.status.clone());
        self.status_tx = Some(tx);
        self
    }

    /// The shared shell-proxy runtime and this spawn's reported status.
    pub(crate) fn with_shell_runtime(
        mut self,
        runtime: Arc<ShellRuntime>,
        status: ShellProxyStatus,
        registration: Option<u64>,
    ) -> Self {
        self.shell_runtime = Some(runtime);
        self.shell_registration = registration;
        self.shell_proxy_status = Some(status);
        self
    }

    /// Registers the session again and builds the wiring for a respawn.
    fn prepare_shell_wiring(&mut self) -> Option<ShellWiring> {
        let runtime = self.shell_runtime.clone()?;
        let (wiring, status, registration) = runtime.prepare(self.provider.id(), self.session.id);
        if let Some(registration) = registration {
            self.shell_registration = Some(registration);
        } else if let Some(old) = self.shell_registration.take() {
            runtime.unregister_session(self.session.id, Some(old));
        }
        if self.shell_proxy_status != Some(status) {
            self.shell_proxy_status = Some(status);
            self.emit(AppEventKind::ShellProxyStatus(status));
        }
        wiring
    }

    fn take_shell_run(
        &self,
        command: &str,
        call_start_ms: i64,
        result_time_ms: i64,
    ) -> Option<ShellRunWire> {
        self.shell_runtime.as_ref()?.take_matching_run(
            self.session.id,
            command,
            call_start_ms,
            result_time_ms,
        )
    }

    pub(crate) fn id(&self) -> SessionId {
        self.session.id
    }

    pub(crate) fn team_meta(&self) -> Option<(xade_core::MultiSessionId, u64)> {
        let mid = self.session.multi_session_id?;
        let (_, generation) = self.team.as_ref()?;
        Some((mid, *generation))
    }

    pub(crate) async fn run(mut self, mut cmds: UnboundedReceiver<ActorCmd>) {
        loop {
            let keep_going = tokio::select! {
                cmd = cmds.recv() => match cmd {
                    Some(c) => self.on_cmd(c).await,
                    None => { self.shutdown_child().await; false }
                },
                ev = self.handle.events.recv() => match ev {
                    Some(ev) => self.on_event(ev).await,
                    None => {
                        self.set_status(SessionStatus::Error("provider stopped".into()));
                        false
                    }
                },
            };
            if std::mem::take(&mut self.announce_stored) {
                // The UI reads the store as soon as it hears of the row.
                crate::flush(&self.writer).await;
                self.emit(AppEventKind::SessionStored);
            }
            if !keep_going {
                break;
            }
        }
        ledger().end_turn(self.session.id, false, SystemTime::now());
        // Whatever ended the session (close, the provider exiting or failing to restart): a
        // review still waiting for the turn to end has nowhere to go.
        self.fail_guest_reviews("The session ended before the review could be added.");
    }

    /// Reports every waiting diff review as failed, so the window never waits for one.
    fn fail_guest_reviews(&mut self, message: &str) {
        for review in std::mem::take(&mut self.guest_reviews) {
            self.emit(AppEventKind::DiffReviewFailed {
                reviewer: review.reviewer,
                message: message.into(),
                is_warning: false,
            });
        }
    }

    fn place(&self) -> Place {
        Place {
            workspace_id: self.session.workspace_id,
            cwd: self.main_cwd.clone(),
            worktree: self.session.worktree_path.clone(),
            team: self.saved_team.clone(),
        }
    }

    /// Writes the reply's memory tags that need no approval; the others wait in the message for
    /// the user.
    async fn apply_memory_tags(&mut self, text: &str) {
        let Some(memory) = self.memory.clone().filter(Memory::is_enabled) else {
            return;
        };
        let multi_id = self.session.multi_session_id;
        for tag in extract_memory_tags(text) {
            if !tag.auto_applies(self.human_turn) {
                continue;
            }
            let source = MemorySource::Reply;
            let kind = memory
                .apply(self.place(), tag.scope(), tag.op(), source, multi_id)
                .await;
            self.emit(kind);
        }
    }

    fn emit(&self, kind: AppEventKind) {
        let _ = self.out.send(AppEvent {
            session_id: Some(self.session.id),
            kind,
        });
    }

    fn record_token_piece(&mut self, text: &str) {
        let now = tokio::time::Instant::now();
        let elapsed = now.duration_since(self.meter_epoch);
        let rate = match self.meter.as_mut() {
            Some(meter) => meter.record(elapsed, text),
            None => None,
        };
        let Some(rate) = rate else {
            return;
        };
        if self
            .last_rate_emit
            .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(1))
        {
            self.last_rate_emit = Some(now);
            self.emit(AppEventKind::TokenRate(rate));
        }
    }

    fn reset_meter(&mut self) {
        if let Some(meter) = &mut self.meter {
            meter.reset();
        }
    }

    fn set_status(&mut self, status: SessionStatus) {
        let now = SystemTime::now();
        if matches!(status, SessionStatus::Error(_) | SessionStatus::Closed) {
            self.clear_team_turn();
        }
        if matches!(status, SessionStatus::Idle | SessionStatus::Error(_)) {
            if let Some(runtime) = &self.shell_runtime {
                runtime.clear_session(self.session.id);
            }
        }
        self.status = status.clone();
        match &status {
            SessionStatus::Streaming => {
                self.repo = git::repo_root(&self.cwd);
                if let Some(root) = self.repo.as_deref() {
                    ledger().begin_turn(self.session.id, root, now);
                }
            }
            SessionStatus::Idle => {
                ledger().end_turn(self.session.id, self.background > 0, now);
            }
            _ => {}
        }
        if let Some(tx) = &self.status_tx {
            tx.send_replace(status.clone());
        }
        self.emit(AppEventKind::Status(status.clone()));
        self.end_scheduled_turn(&status);
        if let (Some((tx, generation)), Some(multi_id)) =
            (&self.team, self.session.multi_session_id)
        {
            let _ = tx.send(MemberSignal::Status {
                multi_id,
                generation: *generation,
                session_id: self.session.id,
                dispatch_seq: self.dispatch_seq,
                status,
                snapshot: Some(MemberSnapshot {
                    provider_session_id: self.session.provider_session_id.clone(),
                    usage: self.session.usage.clone(),
                    background: self.background,
                }),
            });
        }
    }

    /// Ends a scheduled run's signalling once its first turn is over, so a follow-up turn the
    /// user starts after opening the session never reaches the scheduler.
    fn end_scheduled_turn(&mut self, status: &SessionStatus) {
        if !self.scheduled_sent {
            return;
        }
        let error = match status {
            SessionStatus::Idle => None,
            SessionStatus::Error(msg) => Some(msg.clone()),
            SessionStatus::Closed => Some("The session was closed before it finished".to_string()),
            _ => return,
        };
        if let Some(tx) = self.scheduled.take() {
            let _ = tx.send(ScheduledSignal::TurnEnded {
                session_id: self.session.id,
                error,
            });
        }
    }

    fn write(&self, op: WriteOp) {
        if let Err(e) = self.writer.send(op) {
            tracing::error!(error = %e, "store write dropped");
        }
    }

    fn update(&self) -> WriteOp {
        WriteOp::UpdateSession {
            id: self.session.id,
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
        }
    }

    fn insert_message(&mut self, role: Role, text: String) -> Message {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.message_at(role, text, seq, OffsetDateTime::now_utc())
    }

    fn message_at(
        &self,
        role: Role,
        text: String,
        seq: i64,
        created_at: OffsetDateTime,
    ) -> Message {
        Message {
            id: Uuid::new_v4(),
            session_id: self.session.id,
            seq,
            role,
            content_text: text,
            thinking_text: None,
            tool_name: None,
            tool_use_id: None,
            tool_payload_json: None,
            is_error: false,
            created_at,
            provider_id: None,
            sender_handle: None,
            starts_turn: false,
        }
    }

    /// Stores a message, after the session's row when this is its first.
    fn store_message(&mut self, m: Message) {
        if std::mem::take(&mut self.unstored) {
            self.write(WriteOp::InsertSession(self.session.clone()));
            self.announce_stored = true;
        }
        self.write(WriteOp::InsertMessage(m));
    }

    fn command(&self, cmd: SessionCommand) {
        if self.handle.commands.send(cmd).is_err() {
            self.emit(AppEventKind::Error("provider is not running".into()));
        }
    }

    /// Builds a prompt, sends it to the current child and remembers it until any output arrives,
    /// for a startup retry.
    async fn send_prompt(&mut self, context: Option<String>, text: String, notice: bool) {
        let sent = self
            .build_prompt(context.clone(), text.clone(), notice)
            .await;
        self.pending_prompts.push_back(SentPrompt {
            context,
            text,
            notice,
            sent: sent.clone(),
        });
        self.command(SessionCommand::SendPrompt(sent));
    }

    /// Returns false when the actor should end.
    async fn on_cmd(&mut self, cmd: ActorCmd) -> bool {
        match cmd {
            ActorCmd::Send(text, delivery, context, message_id) => {
                // A prompt sent mid-turn steers the running turn: the CLI folds it in at the
                // next tool boundary and ends both with one result.
                if !matches!(self.status, SessionStatus::Idle | SessionStatus::Streaming) {
                    self.emit(AppEventKind::Error("session is busy".into()));
                    return true;
                }
                self.dispatch_user_send(text, delivery, context, message_id)
                    .await;
            }
            ActorCmd::SendTeamUser {
                team_message_id,
                text,
                delivery,
                context,
                dispatch_seq,
                epoch,
                snapshot,
            } => {
                self.dispatch_seq = dispatch_seq;
                if !matches!(self.status, SessionStatus::Idle | SessionStatus::Streaming) {
                    if self.status == SessionStatus::NeedsApproval {
                        if let (Some((tx, generation)), Some(multi_id)) =
                            (&self.team, self.session.multi_session_id)
                        {
                            let _ = tx.send(MemberSignal::UserDeferred {
                                multi_id,
                                generation: *generation,
                                session_id: self.session.id,
                                epoch,
                                msg: PendingUserMsg {
                                    team_message_id,
                                    text,
                                    context,
                                },
                            });
                        }
                    } else {
                        self.emit(AppEventKind::Error("session is busy".into()));
                    }
                    return true;
                }
                if self.session.multi_session_id.is_some()
                    && matches!(self.status, SessionStatus::Idle)
                    && !self
                        .start_team_turn(snapshot, Duration::from_millis(300))
                        .await
                {
                    return false;
                }
                self.dispatch_user_send(text, delivery, context, None).await;
            }
            ActorCmd::SendBroadcast {
                mut batch,
                status_summary,
                dispatch_seq,
                epoch,
                snapshot,
                steer,
                steer_enabled,
                lead,
                open,
            } => {
                self.dispatch_seq = dispatch_seq;
                let recipient_is_lead = lead.as_deref().is_some_and(|lead| {
                    self.session
                        .agent_handle
                        .as_deref()
                        .is_some_and(|handle| handle.eq_ignore_ascii_case(lead))
                });
                if self.status == SessionStatus::Streaming && steer {
                    // A steered broadcast lands inside the running turn: no new turn, no TTFT
                    // restart, and it never counts as the human's turn.
                    self.reserve_pre_steer_slot();
                    let (sender_handle, display_text, prompt_text) = format_broadcast_prompt(
                        &batch,
                        &status_summary,
                        true,
                        steer_enabled,
                        lead.as_deref(),
                        recipient_is_lead,
                        open,
                    );
                    let mut msg = self.insert_message(Role::User, display_text);
                    msg.sender_handle = Some(sender_handle);
                    msg.tool_name = Some(Delivery::Steered.tag().to_string());
                    self.emit(AppEventKind::MemberMessage(msg.clone()));
                    self.store_message(msg);
                    self.mark_sent_if_changed();
                    self.human_turn = false;
                    self.send_prompt(None, prompt_text, true).await;
                    return true;
                }
                // Broadcasts queue and steer only into a running turn: if a turn started before
                // this arrived, hand the batch back to the manager to re-queue at the front.
                if self.status != SessionStatus::Idle {
                    if let (Some((tx, generation)), Some(multi_id)) =
                        (&self.team, self.session.multi_session_id)
                    {
                        let _ = tx.send(MemberSignal::BroadcastDeferred {
                            multi_id,
                            generation: *generation,
                            session_id: self.session.id,
                            epoch,
                            batch,
                        });
                    }
                    return true;
                }
                self.ttft_start = Some(tokio::time::Instant::now());
                self.emit(AppEventKind::Ttft(TtftEvent::Started));
                let land_note = batch.iter().any(|b| !b.land.is_empty());
                let wait = Duration::from_millis(if land_note { 5000 } else { 300 });
                if !self.start_team_turn(snapshot, wait).await {
                    if self.ttft_start.take().is_some() {
                        self.emit(AppEventKind::Ttft(TtftEvent::Cancelled));
                    }
                    return false;
                }
                // Teammates' messages in the same batch still reach the Lead.
                let only_land = batch.iter().all(|b| !b.land.is_empty());
                let land = self.process_land_requests(&mut batch).await;
                if land.had {
                    let suppress = only_land && !land.waking && !land.allowed;
                    if suppress {
                        self.clear_team_turn();
                        if self.ttft_start.take().is_some() {
                            self.emit(AppEventKind::Ttft(TtftEvent::Cancelled));
                        }
                        self.set_status(SessionStatus::Idle);
                        return true;
                    }
                    self.send_land_answered(land.waking);
                }
                let (sender_handle, display_text, prompt_text) = format_broadcast_prompt(
                    &batch,
                    &status_summary,
                    false,
                    steer_enabled,
                    lead.as_deref(),
                    recipient_is_lead,
                    open,
                );
                let mut msg = self.insert_message(Role::User, display_text);
                msg.sender_handle = Some(sender_handle);
                self.emit(AppEventKind::MemberMessage(msg.clone()));
                self.store_message(msg);
                self.mark_sent_if_changed();
                self.human_turn = false;
                self.pending_turn_start = false;
                self.set_status(SessionStatus::Streaming);
                self.send_prompt(None, prompt_text, true).await;
            }
            ActorCmd::Interrupt => {
                self.spawn_retry_blocked = true;
                if self.ttft_start.take().is_some() {
                    self.emit(AppEventKind::Ttft(TtftEvent::Cancelled));
                }
                self.reset_meter();
                self.clear_team_turn();
                self.command(SessionCommand::Interrupt);
            }
            ActorCmd::Respond {
                request_id,
                allow,
                enable_auto,
                updated_input,
            } => {
                let now = SystemTime::now();
                if allow {
                    ledger().release(self.session.id, now);
                }
                if allow && enable_auto {
                    self.set_auto(true);
                }
                self.command(SessionCommand::RespondPermission {
                    request_id,
                    allow,
                    updated_input,
                });
                if self.status == SessionStatus::NeedsApproval {
                    self.set_status(SessionStatus::Streaming);
                }
                return self.apply_pending().await;
            }
            ActorCmd::SetAutoMode(on) => {
                self.set_auto(on);
                return self.apply_pending().await;
            }
            ActorCmd::SetChecksEnabled(on) => {
                if self.session.checks_enabled != on {
                    self.session.checks_enabled = on;
                    let mut op = self.update();
                    if let WriteOp::UpdateSession { checks_enabled, .. } = &mut op {
                        *checks_enabled = Some(on);
                    }
                    self.write(op);
                }
            }
            ActorCmd::RunChecks => {
                if self.status != SessionStatus::Idle {
                    self.emit(AppEventKind::Error("session is busy".into()));
                    return true;
                }
                self.dispatch_run_checks().await;
            }
            ActorCmd::SetComputerUse(spec) => {
                self.computer_use = spec;
                return self.apply_pending().await;
            }
            ActorCmd::SetModel(m) => {
                if self.session.multi_session_id.is_some() {
                    return true;
                }
                // Stored at once: the respawn may wait for the turn to end, and closing the
                // window before then must not lose the choice.
                let mut op = self.update();
                if let WriteOp::UpdateSession { model_id, .. } = &mut op {
                    *model_id = Some(m.clone());
                }
                self.write(op);
                self.pending_model = Some(m);
                return self.apply_pending().await;
            }
            ActorCmd::SetEffort(e) => {
                let mut op = self.update();
                if let WriteOp::UpdateSession { effort, .. } = &mut op {
                    *effort = Some(e);
                }
                self.write(op);
                self.pending_effort = Some(e);
                return self.apply_pending().await;
            }
            ActorCmd::Rename(title) => {
                // Also keeps the first send from deriving a title over the chosen one.
                self.session.title.clone_from(&title);
                let mut op = self.update();
                if let WriteOp::UpdateSession { title: t, .. } = &mut op {
                    *t = Some(title);
                }
                self.write(op);
            }
            ActorCmd::LinkTeam(team) => self.saved_team = team,
            ActorCmd::AppendGuestReview(review) => {
                self.guest_reviews.push_back(review);
                self.store_guest_reviews();
            }
            ActorCmd::Close => {
                self.spawn_retry_blocked = true;
                self.shutdown_child().await;
                self.set_status(SessionStatus::Closed);
                return false;
            }
            ActorCmd::Shutdown => {
                self.spawn_retry_blocked = true;
                self.shutdown_child().await;
                self.clear_team_turn();
                return false;
            }
            ActorCmd::Release(reply) => {
                let idle = self.status == SessionStatus::Idle && self.background == 0;
                if !idle {
                    let _ = reply.send(Released::Busy);
                    return true;
                }
                self.spawn_retry_blocked = true;
                self.shutdown_child().await;
                self.stop_background_tasks();
                let _ = reply.send(if self.unstored {
                    Released::Unstored(Box::new(self.session.clone()))
                } else {
                    Released::Stored
                });
                return false;
            }
        }
        true
    }

    /// Reserves a slot ahead of a steered prompt so the streaming assistant text persists above
    /// it once finalized.
    fn reserve_pre_steer_slot(&mut self) {
        if self.has_live_text {
            let seq = self.next_seq;
            self.next_seq += 1;
            self.pre_steer_slots
                .push_back((seq, OffsetDateTime::now_utc()));
            self.has_live_text = false;
        }
    }

    async fn dispatch_user_send(
        &mut self,
        text: String,
        delivery: Option<Delivery>,
        context: Option<String>,
        message_id: Option<Uuid>,
    ) {
        // A send while Streaming steers the running turn: it never starts or restarts TTFT.
        if self.status != SessionStatus::Streaming {
            self.ttft_start = Some(tokio::time::Instant::now());
            self.emit(AppEventKind::Ttft(TtftEvent::Started));
        }
        if self.session.title.is_empty() && self.session.multi_session_id.is_none() {
            let title = Session::derive_title(&text);
            if !title.is_empty() {
                self.session.title = title.clone();
                let mut op = self.update();
                if let WriteOp::UpdateSession { title: t, .. } = &mut op {
                    *t = Some(title);
                }
                self.write(op);
            }
        }
        self.reserve_pre_steer_slot();
        let mut msg = self.insert_message(Role::User, text.clone());
        if let Some(id) = message_id {
            msg.id = id;
        }
        msg.tool_name = delivery.map(|d| d.tag().to_string());
        if self.session.multi_session_id.is_some() {
            self.emit(AppEventKind::MemberMessage(msg.clone()));
        } else {
            self.emit(AppEventKind::UserMessage {
                message: msg.clone(),
            });
        }
        self.store_message(msg);
        self.mark_sent_if_changed();
        // A message that steers a running turn does not change who started it. A scheduled
        // run's prompt is nobody's live choice, so its reply may not change memory unasked.
        if self.scheduled.is_some() {
            self.scheduled_sent = true;
        }
        if self.status != SessionStatus::Streaming {
            self.human_turn = self.scheduled.is_none();
            self.pending_turn_start = false;
            self.set_status(SessionStatus::Streaming);
        }
        let prompt_text = crate::file_mentions::expand_file_mentions(&text, &self.cwd);
        self.send_prompt(context, prompt_text, true).await;
    }

    /// The provider answered, so the current conversation has received the top instructions.
    fn confirm_instructions(&mut self) {
        let Some(text) = self.instructions_sent.take() else {
            return;
        };
        self.spawn_instructions_done = true;
        let Some(id) = self.session.provider_session_id.clone() else {
            self.instructions_sent = Some(text);
            return;
        };
        if self.session.instructed_session.as_deref() == Some(id.as_str()) {
            return;
        }
        self.session.instructed_session = Some(id.clone());
        let mut op = self.update();
        if let WriteOp::UpdateSession {
            instructed_session, ..
        } = &mut op
        {
            *instructed_session = Some(id);
        }
        self.write(op);
    }

    /// The provider answered, so its conversation now knows the checks state it was sent.
    fn confirm_checks_notice(&mut self) {
        let Some(on) = self.checks_sent.take() else {
            return;
        };
        self.session.checks_announced = on;
        let mut op = self.update();
        if let WriteOp::UpdateSession {
            checks_announced, ..
        } = &mut op
        {
            *checks_announced = Some(on);
        }
        self.write(op);
    }

    /// Sends a hidden one-shot check request; no user message is stored or shown, so the reply
    /// extends the current turn and updates its result card's checks.
    async fn dispatch_run_checks(&mut self) {
        self.ttft_start = Some(tokio::time::Instant::now());
        self.emit(AppEventKind::Ttft(TtftEvent::Started));
        self.human_turn = false;
        self.pending_turn_start = false;
        self.set_status(SessionStatus::Streaming);
        self.mark_sent_if_changed();
        self.send_prompt(None, RUN_CHECKS_ONCE.to_string(), false)
            .await;
    }

    /// Stores the waiting diff reviews, if the session is idle.
    fn store_guest_reviews(&mut self) {
        while self.status == SessionStatus::Idle {
            let Some(review) = self.guest_reviews.pop_front() else {
                return;
            };
            let seq = self.next_seq;
            self.next_seq += 1;
            let m = guest_message(
                self.session.id,
                seq,
                review.reviewer,
                review.text.clone(),
                &review.usage,
                review.suggested_prompt.as_deref(),
            );
            self.store_message(m.clone());
            self.pending_guest_reviews
                .push((review.reviewer_name, review.text));
            self.emit(AppEventKind::DiffReviewReady {
                reviewer: review.reviewer,
                message: m,
                suggested_prompt: review.suggested_prompt,
            });
        }
    }

    fn mark_sent_if_changed(&mut self) {
        if self.session.sent_model_id != self.session.model_id
            || self.session.sent_effort != self.session.effort
        {
            self.session
                .sent_model_id
                .clone_from(&self.session.model_id);
            self.session.sent_effort = self.session.effort;
            self.write(WriteOp::MarkSent {
                id: self.session.id,
                model_id: self.session.model_id.clone(),
                effort: self.session.effort,
            });
        }
    }

    /// Forgets the current team turn's snapshot and edit tracking, without emitting anything.
    fn clear_team_turn(&mut self) {
        self.turn_base = None;
        self.turn_broadcast = false;
        self.turn_used_bash = false;
        self.turn_edits.clear();
        self.turn_edit_calls.clear();
    }

    /// Processes any `<land>` note in `batch`: lands each Builder in order and replaces the note's
    /// text with the results. `waking` is true for Landed/Conflict; `allowed` is the guard value.
    async fn process_land_requests(&mut self, batch: &mut [PendingBroadcast]) -> LandTurn {
        let mut out = LandTurn::default();
        for b in batch.iter_mut() {
            if b.land.is_empty() {
                continue;
            }
            out.had = true;
            if b.land_allowed {
                out.allowed = true;
            }
            let requests = std::mem::take(&mut b.land);
            let mut lines = Vec::new();
            for req in requests {
                match req {
                    LandRequest::Busy { handle } => {
                        lines.push(crate::multi::land_busy_text(&handle));
                    }
                    LandRequest::NoWorktree { name } => {
                        lines.push(crate::multi::land_no_worktree_text(&name));
                    }
                    LandRequest::Land {
                        session_id,
                        handle,
                        root,
                        hold: _hold,
                    } => {
                        let (waking, text) = self.land_one(session_id, &handle, &root).await;
                        out.waking |= waking;
                        lines.push(text);
                    }
                }
            }
            b.content = lines.join("\n");
        }
        out
    }

    async fn land_one(
        &mut self,
        session_id: SessionId,
        handle: &str,
        root: &std::path::Path,
    ) -> (bool, String) {
        let started = SystemTime::now();
        let result = crate::worktree::land(&self.main_cwd, root).await;
        match result {
            Ok(crate::worktree::Land::Landed { files }) => {
                let main_root =
                    crate::git::repo_root(&self.main_cwd).unwrap_or_else(|| self.main_cwd.clone());
                let paths: Vec<PathBuf> = files.iter().map(|f| main_root.join(&f.path)).collect();
                let call_id = format!("land-{}", Uuid::new_v4());
                ledger().begin_call(self.session.id, &main_root, &call_id, paths, None, started);
                ledger().end_call(self.session.id, &call_id, true, SystemTime::now());
                self.mark_landed(session_id, files.clone()).await;
                (true, crate::multi::land_landed_text(handle, &files))
            }
            Ok(crate::worktree::Land::Nothing) => {
                self.mark_landed(session_id, Vec::new()).await;
                (false, crate::multi::land_nothing_text(handle))
            }
            Ok(crate::worktree::Land::Conflict { files }) => {
                (true, crate::multi::land_conflict_text(handle, &files))
            }
            Ok(crate::worktree::Land::MainChanged) => (
                false,
                "The main folder changed while landing. Land again.".to_string(),
            ),
            Err(e) => (false, crate::multi::land_error_text(handle, &e.to_string())),
        }
    }

    /// Everything the Builder has is in the main folder now: stores it and tells the UI.
    async fn mark_landed(&self, session_id: SessionId, files: Vec<crate::worktree::LandedFile>) {
        let at = OffsetDateTime::now_utc();
        self.write(WriteOp::SetWorktreeLandedAt {
            session_id,
            at: Some(at),
        });
        crate::flush(&self.writer).await;
        let _ = self.out.send(AppEvent {
            session_id: Some(session_id),
            kind: AppEventKind::WorktreeLanded {
                session_id,
                at,
                files,
            },
        });
    }

    fn send_land_answered(&self, waking: bool) {
        if let (Some((tx, generation)), Some(multi_id)) =
            (&self.team, self.session.multi_session_id)
        {
            let _ = tx.send(MemberSignal::LandAnswered {
                multi_id,
                generation: *generation,
                waking,
            });
        }
    }

    /// Makes sure a Builder's worktree folder exists, recreating it at the same path when it is
    /// one of this app's own worktrees. A missing folder outside our data folder fails.
    async fn ensure_worktree_ready(&self) -> Result<(), String> {
        let Some(working) = self.session.worktree_path.as_deref() else {
            return Ok(());
        };
        crate::manager::ensure_worktree(&self.main_cwd, working, self.worktree_root.as_deref())
            .await
    }

    /// Starts a team member's turn from the shared wave snapshot (the first actor populates it
    /// before its prompt goes out; the snapshot wait is capped at 300ms inside the cell so a
    /// late snapshot is never taken). Returns false, with the member in Error, when its worktree
    /// cannot be recreated.
    async fn start_team_turn(&mut self, snapshot: WaveSnapshot, wait: Duration) -> bool {
        if self.session.worktree_path.is_some() {
            if !self
                .session
                .worktree_path
                .as_deref()
                .is_some_and(|p| p.is_dir())
            {
                if let Err(reason) = self.ensure_worktree_ready().await {
                    self.set_status(SessionStatus::Error(format!(
                        "Could not recreate the Builder's worktree: {reason}"
                    )));
                    return false;
                }
            } else if let Some(root) = self.worktree_root.clone() {
                if let Err(e) = crate::worktree::refresh(&self.main_cwd, &root).await {
                    tracing::warn!(
                        error = %e,
                        session_id = ?self.session.id,
                        "worktree refresh failed; using it as it is"
                    );
                }
            }
        }
        let cwd = self.cwd.clone();
        let base = snapshot
            .get_or_init(|| async move {
                timeout(wait, turn_files::snapshot(&cwd))
                    .await
                    .ok()
                    .flatten()
                    .map(Arc::new)
            })
            .await
            .clone();
        let announced = base.clone();
        let in_repo = base.is_some() || crate::git::is_inside_repo(&self.cwd);
        let turn = if in_repo {
            TurnBase::Repo(base)
        } else {
            TurnBase::OutsideRepo
        };
        self.turn_base = Some(turn);
        if let Some(base) = announced {
            self.emit(AppEventKind::TurnBase(base));
        }
        self.turn_broadcast = false;
        self.turn_used_bash = false;
        self.turn_edits.clear();
        self.turn_edit_calls.clear();
        true
    }

    /// Runs at a team member's turn end, before `Status(Idle)`: records working-tree changes for
    /// the UI and, when the turn broadcast something, sends the teammate diff digest.
    async fn finish_team_turn(&mut self) {
        let Some(turn) = self.turn_base.take() else {
            return;
        };
        let had_broadcast = std::mem::take(&mut self.turn_broadcast);
        let used_bash = std::mem::take(&mut self.turn_used_bash);
        let edits = std::mem::take(&mut self.turn_edits);
        self.turn_edit_calls.clear();
        let handle = self
            .session
            .agent_handle
            .clone()
            .unwrap_or_else(|| "agent".to_string());
        let changes = match turn {
            TurnBase::Repo(Some(base)) => {
                match timeout(
                    Duration::from_secs(1),
                    turn_files::since_owned(&base, &self.cwd, self.session.id),
                )
                .await
                {
                    Ok(diff) => {
                        let digest = if had_broadcast && !diff.commit_range_skipped {
                            let entries: Vec<(char, String)> = diff
                                .files
                                .iter()
                                .map(|f| {
                                    (
                                        f.status_letter(),
                                        turn_files::digest_path(&self.cwd, &f.path),
                                    )
                                })
                                .collect();
                            if self.session.worktree_path.is_some() {
                                turn_files::format_worktree_change_digest(&handle, &entries)
                            } else {
                                turn_files::format_change_digest(&handle, &entries)
                            }
                        } else {
                            None
                        };
                        self.send_digest(digest);
                        TurnChanges {
                            files: diff.files,
                            ..Default::default()
                        }
                    }
                    Err(_) => TurnChanges {
                        untracked: true,
                        ..Default::default()
                    },
                }
            }
            // In a git repo without a starting snapshot (300ms cap or git failure): no digest;
            // the UI card falls back to edit tool calls.
            TurnBase::Repo(None) => TurnChanges {
                untracked: true,
                ..Default::default()
            },
            TurnBase::OutsideRepo => {
                let digest = if had_broadcast && !used_bash {
                    let entries: Vec<(char, String)> = edits
                        .iter()
                        .map(|p| ('M', p.to_string_lossy().replace('\\', "/")))
                        .collect();
                    turn_files::format_change_digest(&handle, &entries)
                } else {
                    None
                };
                self.send_digest(digest);
                TurnChanges {
                    untracked: true,
                    ..Default::default()
                }
            }
        };
        self.emit(AppEventKind::TurnFiles(changes));
    }

    fn send_digest(&self, digest: Option<String>) {
        let (Some(digest), Some((tx, generation)), Some(multi_id)) =
            (digest, &self.team, self.session.multi_session_id)
        else {
            return;
        };
        let _ = tx.send(MemberSignal::WorkspaceDigest {
            multi_id,
            generation: *generation,
            session_id: self.session.id,
            digest,
        });
    }

    /// Reports each distinct instruction read error once per actor.
    fn emit_instruction_errors(&mut self, errors: Vec<String>) {
        for error in errors {
            if self.instructions_errors.insert(error.clone()) {
                self.emit(AppEventKind::Error(error));
            }
        }
    }

    /// Reads the memory and team files once more before a conversation's first prompt, so a
    /// change since creation lands. If the spawn used the channel, respawn with the new text;
    /// otherwise the new text simply goes in the prompt.
    async fn refresh_first_prompt_instructions(&mut self) {
        let (gathered, errors) = instructions::gather(
            self.instructions_fixed.clone(),
            self.memory.clone(),
            self.place(),
            self.teams.clone(),
            self.saved_team.clone(),
            self.session.agent_handle.clone(),
        )
        .await;
        self.emit_instruction_errors(errors);
        if gathered == self.instructions {
            return;
        }
        self.instructions = gathered;
        if self.instructions_delivered {
            self.respawn_with_instructions().await;
        }
    }

    /// Respawns the fresh process with the current top instructions after a first-prompt
    /// gather changed them through the channel.
    async fn respawn_with_instructions(&mut self) {
        if let Err(reason) = self.ensure_worktree_ready().await {
            let message = format!("Could not recreate the Builder's worktree: {reason}");
            self.set_status(SessionStatus::Error(message.clone()));
            self.emit(AppEventKind::Error(message));
            return;
        }
        let resume = self.session.provider_session_id.clone();
        let resumed = resume.is_some();
        let instructions = self.spawn_instructions();
        let shell_wiring = self.prepare_shell_wiring();
        let cfg = SpawnConfig {
            cwd: self.cwd.clone(),
            model_id: self.session.model_id.clone(),
            effort: self.session.effort,
            auto_mode: self.session.auto_mode,
            resume,
            computer_use: self.computer_use.clone(),
            tools: self.tools.clone(),
            instructions,
            shell_wiring,
        };
        match self.provider.spawn(cfg) {
            Ok(new) => {
                let delivered = new.instructions_delivered;
                let old = std::mem::replace(&mut self.handle, new);
                self.instructions_delivered = delivered;
                self.instructions_resumed = resumed;
                self.spawn_instructions_done = false;
                self.spawn_output_seen = false;
                self.spawn_retry_blocked = false;
                self.pending_error_event = None;
                self.last_error = None;
                self.computer_attached.clone_from(&self.computer_use);
                stop_handle(old).await;
            }
            Err(e) => {
                self.instructions_delivered = false;
                self.emit(AppEventKind::Error(e.to_string()));
            }
        }
    }

    async fn build_prompt(
        &mut self,
        context: Option<String>,
        text: String,
        notice: bool,
    ) -> String {
        // A CLI reads a slash command only at the very start: the hand-off waits for the next one.
        if context.is_none() && is_slash_command(&text) {
            return text;
        }
        if !self.first_prompt_gathered && self.session.provider_session_id.is_none() {
            self.first_prompt_gathered = true;
            self.refresh_first_prompt_instructions().await;
        }
        let has_receipt = self
            .session
            .provider_session_id
            .as_deref()
            .is_some_and(|id| self.session.instructed_session.as_deref() == Some(id));
        let mut instructions_prompt = None;
        if let Some(top) = self.instructions.clone() {
            if self.provider.supports_instructions() {
                if !self.instructions_delivered {
                    // The spawn did not deliver through the channel: put the text in the first
                    // real prompt of this spawn, receipt or not.
                    if !self.spawn_instructions_done && self.instructions_sent.is_none() {
                        self.instructions_sent = Some(top.clone());
                        instructions_prompt = Some(top);
                    }
                } else if !has_receipt && self.instructions_sent.is_none() {
                    self.instructions_sent = Some(top.clone());
                    if self.instructions_resumed && !self.provider.instructions_apply_on_resume() {
                        instructions_prompt = Some(top);
                    }
                }
            } else if !has_receipt && self.instructions_sent.is_none() {
                // First-message providers (Grok, Copilot) keep the per-conversation receipt.
                self.instructions_sent = Some(top.clone());
                instructions_prompt = Some(top);
            }
        }
        let handoff = self.handoff.take();
        if handoff.is_some() {
            self.handoff_sent.clone_from(&handoff);
        }
        // Reviews the user has seen since the last prompt: the provider gets them now, once.
        let taken = std::mem::take(&mut self.pending_guest_reviews);
        let reviews = guest_review_context(&taken);
        self.guest_reviews_sent.extend(taken);
        // Tell the model the current checks state only after it changed or started off.
        let on = self.session.checks_enabled;
        let heard = self.checks_sent.unwrap_or(self.session.checks_announced);
        let checks = (notice && on != heard).then(|| {
            self.checks_sent = Some(on);
            checks_notice(on)
        });
        match (instructions_prompt, handoff, reviews, context, checks) {
            (None, None, None, None, None) => text,
            (instructions, handoff, reviews, context, checks) => {
                [instructions, handoff, reviews, context, checks, Some(text)]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
    }

    fn set_auto(&mut self, on: bool) {
        if on {
            ledger().release(self.session.id, SystemTime::now());
        }
        let built_for_one = self.provider.respawn_on_auto_change()
            || self.computer_attached.is_some() && self.provider.computer_use_follows_auto();
        if self.session.auto_mode != on && built_for_one {
            self.pending_auto = true;
        }
        self.session.auto_mode = on;
        self.command(SessionCommand::SetAutoMode(on));
        let mut op = self.update();
        if let WriteOp::UpdateSession { auto_mode, .. } = &mut op {
            *auto_mode = Some(on);
        }
        self.write(op);
    }

    /// Returns false when the actor should end. Holds a startup error `TurnComplete` briefly
    /// so an error-then-exit provider can take the retry path without losing the prompt.
    async fn on_event(&mut self, ev: ProviderEvent) -> bool {
        let mut ev = ev;
        loop {
            let hold = matches!(&ev, ProviderEvent::TurnComplete { is_error: true, .. })
                && self.can_retry_startup();
            if !hold {
                return self.process_event(ev).await;
            }
            let wait = if self.can_restart_conversation() {
                LOST_CONVERSATION_EXIT
            } else {
                Duration::from_millis(250)
            };
            let next = timeout(wait, self.handle.events.recv()).await;
            match next {
                Ok(Some(ProviderEvent::Exited { code })) => {
                    // Drop the held error TurnComplete; Exited takes the startup retry path.
                    ev = ProviderEvent::Exited { code };
                }
                Ok(Some(next)) => {
                    if !self.process_event(ev).await {
                        return false;
                    }
                    ev = next;
                }
                Ok(None) => {
                    if !self.process_event(ev).await {
                        return false;
                    }
                    self.set_status(SessionStatus::Error("provider stopped".into()));
                    return false;
                }
                Err(_) => return self.process_event(ev).await,
            }
        }
    }

    async fn process_event(&mut self, mut ev: ProviderEvent) -> bool {
        // A buffered error is real if the process keeps going after it.
        if !matches!(&ev, ProviderEvent::Error(_) | ProviderEvent::Exited { .. }) {
            if let Some((msg, at)) = self.pending_error_event.take() {
                self.emit(AppEventKind::Provider(ProviderEvent::Error(msg), at));
            }
        }
        // The CLI can start a turn on its own (a finished background task or subagent), with no
        // prompt from us: output while idle means the session is working.
        if self.status == SessionStatus::Idle
            && matches!(
                ev,
                ProviderEvent::TextDelta(_)
                    | ProviderEvent::ToolInputDelta(_)
                    | ProviderEvent::ThinkingProgress { .. }
                    | ProviderEvent::AssistantText { .. }
                    | ProviderEvent::ToolUse { .. }
            )
        {
            self.human_turn = false;
            self.pending_turn_start = true;
            self.emit(AppEventKind::AutonomousTurn);
            self.set_status(SessionStatus::Streaming);
        }
        if matches!(
            &ev,
            ProviderEvent::TextDelta(_)
                | ProviderEvent::ToolInputDelta(_)
                | ProviderEvent::ThinkingProgress { .. }
                | ProviderEvent::AssistantText { .. }
                | ProviderEvent::ToolUse { .. }
                | ProviderEvent::PermissionRequest { .. }
        ) {
            self.spawn_output_seen = true;
            self.pending_prompts.clear();
            self.restart_history = None;
        }
        // The provider answering means it processed the prompt, hand-off included.
        if matches!(
            &ev,
            ProviderEvent::TextDelta(_)
                | ProviderEvent::ToolInputDelta(_)
                | ProviderEvent::ThinkingProgress { .. }
                | ProviderEvent::AssistantText { .. }
                | ProviderEvent::ToolUse { .. }
        ) {
            if self.handoff_sent.take().is_some() {
                self.write(WriteOp::HandoffDelivered(self.session.id));
            }
            self.guest_reviews_sent.clear();
            self.confirm_instructions();
            self.confirm_checks_notice();
        }
        // TTFT ends at the first output of the turn.
        let first_output = match &ev {
            ProviderEvent::TextDelta(t) => !t.is_empty(),
            ProviderEvent::ToolInputDelta(t) => !t.is_empty(),
            ProviderEvent::AssistantText { text } => !text.is_empty(),
            ProviderEvent::ThinkingProgress { .. }
            | ProviderEvent::ToolUse { .. }
            | ProviderEvent::PermissionRequest { .. } => true,
            _ => false,
        };
        if first_output {
            if let Some(start) = self.ttft_start.take() {
                self.emit(AppEventKind::Ttft(TtftEvent::Done(
                    tokio::time::Instant::now()
                        .duration_since(start)
                        .as_secs_f32(),
                )));
            }
        }
        if let ProviderEvent::Subagent { event, .. } = &mut ev {
            if let ProviderEvent::ToolResult {
                tool_use_id,
                output,
                structured_json,
                ..
            } = event.as_mut()
            {
                if let Some((_, command, started_at)) =
                    self.subagent_shell_calls.get(tool_use_id).cloned()
                {
                    if !is_background_result(structured_json.as_deref()) {
                        let receive_ms = now_millis();
                        if let Some(wire) = self.take_shell_run(&command, started_at, receive_ms) {
                            let stored = stored_shell_run(wire, output);
                            set_shell_run(structured_json, &stored);
                            self.subagent_shell_stored
                                .insert(tool_use_id.clone(), stored);
                        }
                    }
                }
            }
        }
        if let ProviderEvent::ToolResult {
            tool_use_id,
            output,
            structured_json,
            ..
        } = &mut ev
        {
            if let Some(call) = self.shell_calls.remove(tool_use_id) {
                if !is_background_result(structured_json.as_deref()) {
                    let receive_ms = now_millis();
                    if let Some(wire) =
                        self.take_shell_run(&call.command, call.started_at, receive_ms)
                    {
                        let stored = stored_shell_run(wire, output);
                        set_shell_run(structured_json, &stored);
                    }
                }
            }
            if result_has_worktree_path(structured_json.as_deref()) {
                self.subagent_shell_runs.remove(tool_use_id);
                self.isolated_calls.insert(tool_use_id.clone());
            } else if let Some(runs) = self.subagent_shell_runs.remove(tool_use_id) {
                set_subagent_shell(structured_json, &runs);
            }
        }
        let mut event_at = OffsetDateTime::now_utc();
        match &ev {
            ProviderEvent::Quota(q) => {
                self.write(WriteOp::UpsertQuota(q.clone()));
                let _ = self.out.send(AppEvent {
                    session_id: None,
                    kind: AppEventKind::Quota(q.clone()),
                });
                return true;
            }
            ProviderEvent::Started {
                provider_session_id,
                model_id,
            } => {
                if !model_id.is_empty() {
                    let counting = self.provider.token_counting(model_id);
                    if let Some(counting) = counting {
                        if let Some(meter) = self.meter.as_mut() {
                            meter.set_counting(counting);
                        } else {
                            self.meter = Some(TokenMeter::new(counting));
                        }
                    } else {
                        self.meter = None;
                    }
                }
                if self.session.provider_session_id.as_deref() != Some(provider_session_id) {
                    // The provider keeps the old one, and so does the store as this session's: the
                    // failure may not have meant it was gone.
                    if self.abandoned.take().is_some() {
                        self.write(WriteOp::RestartConversation(self.session.id));
                    }
                    self.session.provider_session_id = Some(provider_session_id.clone());
                    let mut op = self.update();
                    if let WriteOp::UpdateSession {
                        provider_session_id: p,
                        ..
                    } = &mut op
                    {
                        *p = Some(provider_session_id.clone());
                    }
                    self.write(op);
                }
            }
            ProviderEvent::AssistantText { text } => {
                self.has_live_text = false;
                let mut m = match self.pre_steer_slots.pop_front() {
                    Some((seq, created_at)) => {
                        self.message_at(Role::Assistant, text.clone(), seq, created_at)
                    }
                    None => self.insert_message(Role::Assistant, text.clone()),
                };
                m.starts_turn = std::mem::take(&mut self.pending_turn_start);
                event_at = m.created_at;
                self.store_message(m);
                if self.team.is_some() && !extract_broadcasts(text).is_empty() {
                    self.turn_broadcast = true;
                }
                if let (Some((tx, generation)), Some(multi_id)) =
                    (&self.team, self.session.multi_session_id)
                {
                    let _ = tx.send(MemberSignal::AssistantText {
                        multi_id,
                        generation: *generation,
                        session_id: self.session.id,
                        text: text.clone(),
                        created_at: event_at,
                    });
                }
                if let Some(tx) = &self.scheduled {
                    let _ = tx.send(ScheduledSignal::AssistantText {
                        session_id: self.session.id,
                        text: text.clone(),
                    });
                }
                // Before the reply is shown, so the window knows what was saved.
                self.apply_memory_tags(text).await;
            }
            ProviderEvent::ToolUse {
                tool_use_id,
                name,
                input_json,
            } => {
                let now = SystemTime::now();
                if is_shell_tool(name) {
                    if let Some(call) = foreground_shell_call(input_json) {
                        self.shell_calls.insert(tool_use_id.clone(), call);
                    }
                }
                if !is_shell_tool(name)
                    && (payload_has_non_null(input_json, "isolation")
                        || payload_has_non_null(input_json, "cwd"))
                {
                    self.isolated_calls.insert(tool_use_id.clone());
                }
                if let Some(root) = self.repo.as_deref() {
                    ledger().begin_call(
                        self.session.id,
                        root,
                        tool_use_id,
                        call_paths(input_json, &self.cwd),
                        None,
                        now,
                    );
                }
                self.reset_meter();
                if self.team.is_some() {
                    if name.eq_ignore_ascii_case("bash") {
                        self.turn_used_bash = true;
                    }
                    if is_edit_tool(name) {
                        self.turn_edit_calls
                            .insert(tool_use_id.clone(), (name.clone(), input_json.clone()));
                    }
                }
                let mut m = self.insert_message(Role::ToolCall, String::new());
                m.starts_turn = std::mem::take(&mut self.pending_turn_start);
                event_at = m.created_at;
                m.tool_name = Some(name.clone());
                m.tool_use_id = Some(tool_use_id.clone());
                let attached = self.computer_attached.is_some();
                m.tool_payload_json = Some(if is_computer_call(name, input_json, attached) {
                    self.computer_calls.insert(tool_use_id.clone());
                    stored_input(input_json)
                } else {
                    input_json.clone()
                });
                self.store_message(m);
            }
            ProviderEvent::ToolResult {
                tool_use_id,
                output,
                is_error,
                structured_json,
            } => {
                let now = SystemTime::now();
                ledger().end_call(self.session.id, tool_use_id, !is_error, now);
                self.reset_meter();
                if self.team.is_some() {
                    if let Some((tool, payload)) = self.turn_edit_calls.remove(tool_use_id) {
                        if !is_error {
                            for rel in edit_call_paths(&tool, &payload, &self.cwd) {
                                if !self.turn_edits.contains(&rel) {
                                    self.turn_edits.push(rel);
                                }
                            }
                        }
                    }
                }
                // A `computer` result holds screenshots: only its cleaned text is kept.
                let computer = self.computer_calls.remove(tool_use_id)
                    || self.computer_attached.is_some()
                        && holds_screenshot(output, structured_json.as_deref());
                let (text, payload) = if computer {
                    (stored_output(output), None)
                } else {
                    (output.clone(), structured_json.clone())
                };
                if is_background_result(payload.as_deref()) {
                    self.background_tasks.insert(tool_use_id.clone());
                }
                let mut m = self.insert_message(Role::ToolResult, text);
                event_at = m.created_at;
                m.tool_use_id = Some(tool_use_id.clone());
                m.tool_payload_json = payload;
                m.is_error = *is_error;
                self.store_message(m);
            }
            ProviderEvent::PermissionRequest { tool_use_id, .. } => {
                ledger().hold(self.session.id, tool_use_id);
                self.reset_meter();
                self.emit(AppEventKind::Provider(ev, event_at));
                self.set_status(SessionStatus::NeedsApproval);
                return true;
            }
            ProviderEvent::TurnComplete { usage, .. } => {
                self.ttft_start = None;
                self.pending_turn_start = false;
                self.subagent_shell_calls.clear();
                self.subagent_shell_runs.clear();
                self.subagent_shell_stored.clear();
                self.isolated_calls.clear();
                self.shell_calls.clear();
                self.reset_meter();
                self.has_live_text = false;
                self.pre_steer_slots.clear();
                if !self.guest_reviews_sent.is_empty() {
                    // The turn ended without any output: the provider may never have seen them.
                    let mut back = std::mem::take(&mut self.guest_reviews_sent);
                    back.append(&mut self.pending_guest_reviews);
                    self.pending_guest_reviews = back;
                }
                self.checks_sent = None;
                self.instructions_sent = None;
                self.pending_prompts.clear();
                // The process answered; a later exit is its normal error, never a startup retry.
                self.spawn_retry_blocked = true;
                if let Some(h) = self.handoff_sent.take() {
                    // The turn ended without any output: the provider may never have seen it.
                    self.handoff = Some(h);
                }
                self.write(WriteOp::ApplyTurnUsage {
                    session_id: self.session.id,
                    turn: usage.clone(),
                });
                self.session.usage.accumulate(usage);
                self.emit(AppEventKind::Provider(ev, event_at));
                self.finish_team_turn().await;
                // Apply pending model/effort respawn BEFORE advertising `Idle`, so the manager
                // does not dispatch queued team work into a shutting-down child.
                self.status = SessionStatus::Idle;
                if !self.apply_pending().await {
                    return false;
                }
                self.set_status(SessionStatus::Idle);
                self.store_guest_reviews();
                return true;
            }
            ProviderEvent::Error(msg) => {
                self.reset_meter();
                tracing::warn!(session = %self.session.id.0, %msg, "provider error");
                self.last_error = Some(msg.clone());
                if msg == xade_core::CONVERSATION_IN_USE {
                    self.spawn_retry_blocked = true;
                }
                if self.can_retry_startup() {
                    self.pending_error_event = Some((msg.clone(), event_at));
                    return true;
                }
            }
            ProviderEvent::Exited { code } => {
                self.pending_turn_start = false;
                let msg = self
                    .last_error
                    .take()
                    .unwrap_or_else(|| format!("provider exited (code {code:?})"));
                if self.can_retry_spawn_without_instructions() {
                    self.pending_error_event = None;
                    tracing::warn!(
                        session = %self.session.id.0,
                        error = %msg,
                        "provider exited before any output; retrying without top instructions in the channel"
                    );
                    self.skip_instruction_channel = true;
                    if self.respawn_after_exit().await.is_ok() {
                        self.resend_pending_prompts();
                        return true;
                    }
                }
                if self.can_restart_conversation() {
                    tracing::warn!(
                        session = %self.session.id.0,
                        error = %msg,
                        "the conversation could not be resumed; starting a new one with the whole history"
                    );
                    if self.restart_conversation().await.is_ok() {
                        self.pending_error_event = None;
                        return true;
                    }
                }
                self.ttft_start = None;
                self.reset_meter();
                self.background_tasks.clear();
                if let Some((err, at)) = self.pending_error_event.take() {
                    self.emit(AppEventKind::Provider(ProviderEvent::Error(err), at));
                }
                self.emit(AppEventKind::Provider(ev, event_at));
                self.set_status(SessionStatus::Error(msg));
                return false;
            }
            ProviderEvent::TextDelta(t) => {
                self.record_token_piece(t);
                if !t.is_empty() {
                    self.has_live_text = true;
                }
            }
            ProviderEvent::ToolInputDelta(t) => {
                self.record_token_piece(t);
                return true;
            }
            ProviderEvent::BackgroundAgents { running } => {
                let now = SystemTime::now();
                if *running == self.background {
                    return true;
                }
                self.background = *running;
                if self.background == 0 && self.status == SessionStatus::Idle {
                    ledger().end_turn(self.session.id, false, now);
                }
                if let (Some((tx, generation)), Some(multi_id)) =
                    (&self.team, self.session.multi_session_id)
                {
                    let _ = tx.send(MemberSignal::Background {
                        multi_id,
                        generation: *generation,
                        session_id: self.session.id,
                        running: self.background,
                    });
                }
            }
            ProviderEvent::ThinkingProgress { .. } => self.reset_meter(),
            ProviderEvent::TaskEnded { tool_use_id, end } => {
                self.background_tasks.remove(tool_use_id);
                self.save_task_end(tool_use_id.clone(), *end);
            }
            ProviderEvent::Subagent {
                parent_tool_use_id,
                event,
            } => {
                let now = SystemTime::now();
                match event.as_ref() {
                    ProviderEvent::ToolUse {
                        tool_use_id,
                        name,
                        input_json,
                    } => {
                        if let Some(root) = self.repo.as_deref() {
                            ledger().begin_call(
                                self.session.id,
                                root,
                                tool_use_id,
                                call_paths(input_json, &self.cwd),
                                Some(parent_tool_use_id.as_str()),
                                now,
                            );
                        }
                        if !is_shell_tool(name) {
                            if payload_has_non_null(input_json, "isolation")
                                || payload_has_non_null(input_json, "cwd")
                                || self.isolated_calls.contains(parent_tool_use_id)
                            {
                                self.isolated_calls.insert(tool_use_id.clone());
                            }
                        } else if !self.isolated_calls.contains(parent_tool_use_id) {
                            if let Ok(payload) =
                                serde_json::from_str::<serde_json::Value>(input_json)
                            {
                                let background = payload
                                    .get("run_in_background")
                                    .and_then(serde_json::Value::as_bool)
                                    == Some(true);
                                if !background {
                                    if let Some(command) = raw_shell_command(&payload) {
                                        self.subagent_shell_calls.insert(
                                            tool_use_id.clone(),
                                            (
                                                parent_tool_use_id.clone(),
                                                command.to_string(),
                                                now_millis(),
                                            ),
                                        );
                                    }
                                }
                            }
                        }
                    }
                    ProviderEvent::ToolResult {
                        tool_use_id,
                        output,
                        is_error,
                        structured_json,
                    } => {
                        ledger().end_call(self.session.id, tool_use_id, !is_error, now);
                        let shell_run = self.subagent_shell_stored.remove(tool_use_id);
                        if let Some((parent, command, started_at)) =
                            self.subagent_shell_calls.remove(tool_use_id)
                        {
                            if !is_background_result(structured_json.as_deref()) {
                                let (output, cut) = tail_output(output, SUBAGENT_OUTPUT_MAX);
                                let runs = self.subagent_shell_runs.entry(parent).or_default();
                                runs.push(SubagentShell {
                                    command,
                                    started_at,
                                    is_error: *is_error,
                                    output,
                                    cut,
                                    shell_run,
                                });
                                limit_subagent_runs(runs);
                            }
                        }
                        if result_has_worktree_path(structured_json.as_deref()) {
                            self.subagent_shell_runs.remove(tool_use_id);
                            self.isolated_calls.insert(tool_use_id.clone());
                        } else if let Some(nested) = self.subagent_shell_runs.remove(tool_use_id) {
                            let runs = self
                                .subagent_shell_runs
                                .entry(parent_tool_use_id.clone())
                                .or_default();
                            runs.extend(nested);
                            limit_subagent_runs(runs);
                        }
                    }
                    _ => {}
                }
            }
            ProviderEvent::Status(_) => {}
        }
        self.emit(AppEventKind::Provider(ev, event_at));
        true
    }

    /// Respawns with `resume` when a model, effort or (where the provider needs it) Auto change
    /// is pending and the session is idle. Returns false when the new child could not be started.
    async fn apply_pending(&mut self) -> bool {
        let attach = self.computer_use.is_some() && self.computer_use != self.computer_attached;
        let pending = self.pending_model.is_some()
            || self.pending_effort.is_some()
            || self.pending_auto
            || attach;
        if self.status != SessionStatus::Idle || !pending || self.background > 0 {
            return true;
        }
        if let Err(reason) = self.ensure_worktree_ready().await {
            self.set_status(SessionStatus::Error(format!(
                "Could not recreate the Builder's worktree: {reason}"
            )));
            return false;
        }
        // The new child takes the Auto mode the session has now.
        self.pending_auto = false;
        let model_id = self
            .pending_model
            .take()
            .unwrap_or_else(|| self.session.model_id.clone());
        let effort = self.pending_effort.take().unwrap_or(self.session.effort);
        self.background = 0;
        let (gathered, errors) = instructions::gather(
            self.instructions_fixed.clone(),
            self.memory.clone(),
            self.place(),
            self.teams.clone(),
            self.saved_team.clone(),
            self.session.agent_handle.clone(),
        )
        .await;
        self.emit_instruction_errors(errors);
        self.instructions = gathered;
        self.shutdown_child().await;
        self.stop_background_tasks();
        self.session.model_id = model_id.clone();
        self.session.effort = effort;
        let mut op = self.update();
        if let WriteOp::UpdateSession {
            model_id: m,
            effort: e,
            ..
        } = &mut op
        {
            *m = Some(model_id.clone());
            *e = Some(effort);
        }
        self.write(op);
        let resume = self.session.provider_session_id.clone();
        let resumed = resume.is_some();
        let instructions = self.spawn_instructions();
        let shell_wiring = self.prepare_shell_wiring();
        let cfg = SpawnConfig {
            cwd: self.cwd.clone(),
            model_id,
            effort,
            auto_mode: self.session.auto_mode,
            resume,
            computer_use: self.computer_use.clone(),
            tools: self.tools.clone(),
            instructions,
            shell_wiring,
        };
        self.computer_attached.clone_from(&self.computer_use);
        match self.provider.spawn(cfg) {
            Ok(h) => {
                self.instructions_delivered = h.instructions_delivered;
                self.instructions_resumed = resumed;
                self.spawn_instructions_done = false;
                self.spawn_output_seen = false;
                self.spawn_retry_blocked = false;
                self.pending_error_event = None;
                self.last_error = None;
                self.handle = h;
                true
            }
            Err(e) => {
                self.set_status(SessionStatus::Error(e.to_string()));
                false
            }
        }
    }

    fn save_task_end(&self, tool_use_id: String, end: TaskEnd) {
        self.write(WriteOp::SetBackgroundEnd {
            session_id: self.session.id,
            tool_use_id,
            end,
        });
    }

    /// The replaced child took its background commands with it, and its own reports of that
    /// were dropped while it shut down.
    fn stop_background_tasks(&mut self) {
        self.subagent_shell_calls.clear();
        self.subagent_shell_runs.clear();
        self.subagent_shell_stored.clear();
        self.isolated_calls.clear();
        self.shell_calls.clear();
        for tool_use_id in std::mem::take(&mut self.background_tasks) {
            let end = TaskEnd::Stopped;
            self.save_task_end(tool_use_id.clone(), end);
            self.emit(AppEventKind::Provider(
                ProviderEvent::TaskEnded { tool_use_id, end },
                OffsetDateTime::now_utc(),
            ));
        }
    }

    /// Starts one replacement process on the session's current conversation after a child died
    /// before any output.
    async fn respawn_after_exit(&mut self) -> Result<(), String> {
        self.ensure_worktree_ready()
            .await
            .map_err(|reason| format!("Could not recreate the Builder's worktree: {reason}"))?;
        let resume = self.session.provider_session_id.clone();
        let resumed = resume.is_some();
        let shell_wiring = self.prepare_shell_wiring();
        let cfg = SpawnConfig {
            cwd: self.cwd.clone(),
            model_id: self.session.model_id.clone(),
            effort: self.session.effort,
            auto_mode: self.session.auto_mode,
            resume,
            computer_use: self.computer_use.clone(),
            tools: self.tools.clone(),
            instructions: self.spawn_instructions(),
            shell_wiring,
        };
        let handle = self.provider.spawn(cfg).map_err(|e| e.to_string())?;
        self.instructions_delivered = handle.instructions_delivered;
        self.handle = handle;
        self.instructions_resumed = resumed;
        self.spawn_instructions_done = false;
        self.spawn_output_seen = false;
        self.spawn_retry_blocked = false;
        self.pending_error_event = None;
        self.last_error = None;
        self.computer_attached.clone_from(&self.computer_use);
        Ok(())
    }

    /// Replays the exact unanswered prompts to the replacement child, adding the top
    /// instructions in front of the first real prompt when this spawn needs them and they are
    /// not already present there.
    fn resend_pending_prompts(&mut self) {
        let mut needs_instructions = if self.provider.supports_instructions() {
            true
        } else {
            !instructions::has_receipt(&self.session)
        };
        let mut prompts = std::mem::take(&mut self.pending_prompts);
        for prompt in &mut prompts {
            if needs_instructions && !is_slash_command(&prompt.sent) {
                if let Some(top) = self.instructions.as_deref() {
                    if !prompt.sent.starts_with(top) {
                        prompt.sent = format!("{top}\n{}", prompt.sent);
                    }
                    self.instructions_sent = Some(top.to_string());
                }
                needs_instructions = false;
            }
            self.command(SessionCommand::SendPrompt(prompt.sent.clone()));
        }
        self.pending_prompts = prompts;
    }

    /// Replaces a conversation that cannot be resumed with a fresh one, which gets the whole
    /// history and the unanswered prompts, built anew. The store keeps the old one until the
    /// fresh one starts, so a provider that cannot start at all loses nothing.
    async fn restart_conversation(&mut self) -> Result<(), String> {
        let gone = self.session.provider_session_id.take();
        self.skip_instruction_channel = false;
        if let Err(e) = self.respawn_after_exit().await {
            self.session.provider_session_id = gone;
            return Err(e);
        }
        self.abandoned = gone;
        // What the old conversation knew, the new one does not.
        self.session.instructed_session = None;
        self.session.checks_announced = true;
        self.session.usage.context_tokens_used = 0;
        self.instructions_sent = None;
        self.checks_sent = None;
        self.handoff_sent = None;
        self.handoff = self.restart_history.take();
        let mut reviews = std::mem::take(&mut self.guest_reviews_sent);
        reviews.append(&mut self.pending_guest_reviews);
        self.pending_guest_reviews = reviews;
        for p in std::mem::take(&mut self.pending_prompts) {
            self.send_prompt(p.context, p.text, p.notice).await;
        }
        Ok(())
    }

    /// Asks the child to stop and waits (bounded) for its `Exited`.
    async fn shutdown_child(&mut self) {
        let _ = self.handle.commands.send(SessionCommand::Shutdown);
        let events = &mut self.handle.events;
        let _ = timeout(Duration::from_secs(8), async {
            while let Some(ev) = events.recv().await {
                if matches!(ev, ProviderEvent::Exited { .. }) {
                    break;
                }
            }
        })
        .await;
    }
}

fn now_millis() -> i64 {
    (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
}

/// The exact raw shell command in a tool payload, without trimming or unwrapping.
fn raw_shell_command(payload: &serde_json::Value) -> Option<&str> {
    ["command", "cmd", "CommandLine"]
        .into_iter()
        .find_map(|key| payload.get(key).and_then(serde_json::Value::as_str))
        .filter(|command| !command.is_empty())
}

fn foreground_shell_call(input_json: &str) -> Option<ShellCall> {
    let payload: serde_json::Value = serde_json::from_str(input_json).ok()?;
    let background = payload
        .get("run_in_background")
        .and_then(serde_json::Value::as_bool)
        == Some(true);
    if background {
        return None;
    }
    let command = raw_shell_command(&payload)?;
    Some(ShellCall {
        command: command.to_string(),
        started_at: now_millis(),
    })
}

fn payload_has_non_null(input_json: &str, key: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(input_json)
        .ok()
        .and_then(|input| input.get(key).cloned())
        .is_some_and(|value| !value.is_null())
}

fn result_has_worktree_path(structured_json: Option<&str>) -> bool {
    structured_json
        .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
        .and_then(|value| value.get("worktreePath").cloned())
        .is_some_and(|path| !path.is_null())
}

fn tail_output(output: &str, max: usize) -> (String, bool) {
    if output.len() <= max {
        return (output.to_string(), false);
    }
    let mut at = output.len() - max;
    while at < output.len() && !output.is_char_boundary(at) {
        at += 1;
    }
    (output[at..].to_string(), true)
}

fn limit_subagent_runs(runs: &mut Vec<SubagentShell>) {
    if runs.len() > SUBAGENT_SHELL_MAX {
        let drop = runs.len() - SUBAGENT_SHELL_MAX;
        runs.drain(..drop);
    }
}

/// Asks a replaced child to stop and waits (bounded) for its `Exited`.
async fn stop_handle(mut handle: SessionHandle) {
    let _ = handle.commands.send(SessionCommand::Shutdown);
    let _ = timeout(Duration::from_secs(8), async {
        while let Some(ev) = handle.events.recv().await {
            if matches!(ev, ProviderEvent::Exited { .. }) {
                break;
            }
        }
    })
    .await;
}

/// One-line checks state, sent once with the next message after a change.
fn checks_notice(on: bool) -> String {
    if on {
        "[Xade: checks are now on]".to_string()
    } else {
        "[Xade: checks are now off]".to_string()
    }
}

/// One-shot check request from the result card, overriding checks off for this turn only.
const RUN_CHECKS_ONCE: &str = "[Xade: run the smallest relevant checks for the current changes once, even if checks are off. End this reply with a ```checks block of what you actually ran this turn using pass/fail/skip rows (not `off`); checks stay off afterwards.]";

/// `/name` or `/plugin:name` first, as opposed to a message that starts with a path.
fn is_slash_command(text: &str) -> bool {
    text.strip_prefix('/')
        .and_then(|rest| rest.split(char::is_whitespace).next())
        .is_some_and(|name| !name.is_empty() && !name.contains('/'))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;
    use xade_core::{
        ModelOption, ProviderError, ProviderId, TextWeights, TokenCounting, UsageTotals, Workspace,
        WorkspaceId,
    };
    use xade_store::{StoreReader, StoreWriter};

    struct DummyProvider;
    impl AgentProvider for DummyProvider {
        fn id(&self) -> ProviderId {
            ProviderId::Antigravity
        }
        fn display_name(&self) -> &'static str {
            "Dummy"
        }
        fn models(&self) -> Vec<ModelOption> {
            Vec::new()
        }
        fn default_model(&self) -> String {
            "m".into()
        }
        fn effort_levels(&self) -> Vec<Effort> {
            Vec::new()
        }
        fn preflight(&self) -> Result<(), ProviderError> {
            Ok(())
        }
        fn spawn(&self, _: SpawnConfig) -> Result<SessionHandle, ProviderError> {
            Err(ProviderError::Spawn("unused".into()))
        }
    }

    #[tokio::test]
    async fn steering_while_streaming_persists_assistant_text_above_the_steered_prompt() {
        let dir = std::env::temp_dir().join(format!("xade-actor-steer-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("workspace.db");
        let writer = StoreWriter::spawn(&db).unwrap();
        let reader = StoreReader::open(&db).unwrap();
        let ws = WorkspaceId::new();
        writer
            .send(WriteOp::UpsertWorkspace(Workspace {
                id: ws,
                root_path: dir.clone(),
                display_name: "w".into(),
                last_opened_at: OffsetDateTime::now_utc(),
                is_open: true,
            }))
            .unwrap();

        let now = OffsetDateTime::now_utc();
        let sid = SessionId::new();
        let session = Session {
            id: sid,
            workspace_id: ws,
            origin: xade_core::SessionOrigin::Xade,
            provider_id: ProviderId::Antigravity,
            provider_session_id: None,
            title: String::new(),
            preview_snippet: String::new(),
            model_id: "m".into(),
            effort: Effort::Default,
            sent_model_id: String::new(),
            sent_effort: Effort::Default,
            auto_mode: false,
            checks_enabled: true,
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
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let (out_tx, _out_rx) = mpsc::unbounded_channel();
        let handle = SessionHandle {
            commands: cmd_tx,
            events: ev_rx,
            instructions_delivered: false,
        };
        let mut actor = Actor::new(
            session,
            dir.clone(),
            dir.clone(),
            Arc::new(DummyProvider),
            writer.clone(),
            out_tx,
            handle,
            1,
        )
        .unstored();

        // 1. User sends initial prompt; assistant streams partial text via TextDelta.
        actor
            .on_cmd(ActorCmd::Send("initial".into(), None, None, None))
            .await;
        actor
            .on_event(ProviderEvent::TextDelta("before steer".into()))
            .await;
        // 2. User steers before AssistantText has been finalized.
        actor
            .on_cmd(ActorCmd::Send(
                "steered".into(),
                Some(Delivery::Steered),
                None,
                None,
            ))
            .await;
        // 3. Provider flushes the pre-steer text, then replies to the steer and finishes.
        actor
            .on_event(ProviderEvent::AssistantText {
                text: "before steer".into(),
            })
            .await;
        actor
            .on_event(ProviderEvent::TextDelta("after steer".into()))
            .await;
        actor
            .on_event(ProviderEvent::AssistantText {
                text: "after steer".into(),
            })
            .await;
        actor
            .on_event(ProviderEvent::TurnComplete {
                usage: UsageTotals::default(),
                is_error: false,
                interrupted: false,
            })
            .await;
        drop(ev_tx);

        crate::flush(&writer).await;
        let (_, msgs) = reader.load_session(sid).await.unwrap();
        let summary: Vec<(Role, &str)> = msgs
            .iter()
            .map(|m| (m.role, m.content_text.as_str()))
            .collect();
        assert_eq!(
            summary,
            vec![
                (Role::User, "initial"),
                (Role::Assistant, "before steer"),
                (Role::User, "steered"),
                (Role::Assistant, "after steer"),
            ]
        );
        assert!(msgs[1].seq < msgs[2].seq);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn steered_broadcast_persists_below_streaming_text_and_clears_human_turn() {
        let (mut actor, _provider, mut out_rx, reader, dir) = actor_with_fake().await;
        let sid = actor.session.id;
        actor
            .on_cmd(ActorCmd::Send("initial".into(), None, None, None))
            .await;
        assert!(actor.human_turn);
        actor
            .on_event(ProviderEvent::TextDelta("before steer".into()))
            .await;
        let snapshot = crate::multi::wave_snapshot();
        snapshot.set(None).unwrap();
        let batch = vec![PendingBroadcast {
            team_message_id: uuid::Uuid::new_v4(),
            sender_handle: "peer".into(),
            targets: Vec::new(),
            content: "adjust the current work".into(),
            requested: Vec::new(),
            digest: None,
            notice: false,
            land: Vec::new(),
            land_allowed: true,
        }];
        actor
            .on_cmd(ActorCmd::SendBroadcast {
                batch,
                status_summary: String::new(),
                dispatch_seq: 1,
                epoch: 0,
                snapshot,
                steer: true,
                steer_enabled: true,
                lead: None,
                open: false,
            })
            .await;
        assert!(!actor.human_turn);
        assert!(actor.ttft_start.is_none());
        let mut steered_msg = None;
        while let Ok(ev) = out_rx.try_recv() {
            if let AppEventKind::MemberMessage(m) = ev.kind {
                steered_msg = Some(m);
            }
        }
        assert_eq!(
            steered_msg.and_then(|m| m.tool_name),
            Some(Delivery::Steered.tag().to_string())
        );
        actor
            .on_event(ProviderEvent::AssistantText {
                text: "before steer".into(),
            })
            .await;
        actor
            .on_event(ProviderEvent::AssistantText {
                text: "after steer".into(),
            })
            .await;
        actor.on_event(turn_complete()).await;
        crate::flush(&actor.writer).await;
        let (_, msgs) = reader.load_session(sid).await.unwrap();
        let summary: Vec<(Role, &str)> = msgs
            .iter()
            .map(|m| (m.role, m.content_text.as_str()))
            .collect();
        assert_eq!(
            summary,
            vec![
                (Role::User, "initial"),
                (Role::Assistant, "before steer"),
                (Role::User, "adjust the current work"),
                (Role::Assistant, "after steer"),
            ]
        );
        assert!(msgs[1].seq < msgs[2].seq);
        assert_eq!(msgs[2].tool_name.as_deref(), Some(Delivery::Steered.tag()));
        assert_eq!(msgs[2].sender_handle.as_deref(), Some("peer"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn idle_actor_steered_broadcast_starts_a_normal_turn() {
        let (mut actor, _provider, mut out_rx, reader, dir) = actor_with_fake().await;
        let sid = actor.session.id;
        let snapshot = crate::multi::wave_snapshot();
        snapshot.set(None).unwrap();
        let batch = vec![PendingBroadcast {
            team_message_id: uuid::Uuid::new_v4(),
            sender_handle: "peer".into(),
            targets: Vec::new(),
            content: "after finish".into(),
            requested: Vec::new(),
            digest: None,
            notice: false,
            land: Vec::new(),
            land_allowed: true,
        }];
        actor
            .on_cmd(ActorCmd::SendBroadcast {
                batch,
                status_summary: "peer".into(),
                dispatch_seq: 1,
                epoch: 0,
                snapshot,
                steer: true,
                steer_enabled: true,
                lead: None,
                open: false,
            })
            .await;
        assert_eq!(actor.status, SessionStatus::Streaming);
        assert!(actor.ttft_start.is_some());
        assert!(actor
            .pending_prompts
            .back()
            .is_some_and(|p| p.sent.starts_with("[Team broadcast |")));
        let mut messages = Vec::new();
        while let Ok(ev) = out_rx.try_recv() {
            if let AppEventKind::MemberMessage(m) = ev.kind {
                messages.push(m);
            }
        }
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].tool_name, None);
        crate::flush(&actor.writer).await;
        let (_, stored) = reader.load_session(sid).await.unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].role, Role::User);
        assert_eq!(stored[0].tool_name, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn needs_approval_actor_defers_steered_broadcast_without_storing() {
        let (mut actor, _provider, mut out_rx, reader, dir) = actor_with_fake().await;
        let sid = actor.session.id;
        actor.status = SessionStatus::NeedsApproval;
        let (team_tx, mut team_rx) = mpsc::unbounded_channel();
        actor.team = Some((team_tx, 3));
        actor.session.multi_session_id = Some(xade_core::MultiSessionId::new());
        let snapshot = crate::multi::wave_snapshot();
        snapshot.set(None).unwrap();
        let batch = vec![PendingBroadcast {
            team_message_id: uuid::Uuid::new_v4(),
            sender_handle: "peer".into(),
            targets: Vec::new(),
            content: "wait for approval".into(),
            requested: Vec::new(),
            digest: None,
            notice: false,
            land: Vec::new(),
            land_allowed: true,
        }];
        actor
            .on_cmd(ActorCmd::SendBroadcast {
                batch,
                status_summary: "peer".into(),
                dispatch_seq: 1,
                epoch: 7,
                snapshot,
                steer: true,
                steer_enabled: true,
                lead: None,
                open: false,
            })
            .await;
        assert_eq!(actor.status, SessionStatus::NeedsApproval);
        assert!(actor.ttft_start.is_none());
        let signal = team_rx.try_recv().expect("deferred signal");
        assert!(
            matches!(
                signal,
                MemberSignal::BroadcastDeferred {
                    epoch: 7,
                    batch,
                    ..
                } if batch.len() == 1 && batch[0].content == "wait for approval"
            ),
            "unexpected signal"
        );
        while let Ok(ev) = out_rx.try_recv() {
            assert!(!matches!(ev.kind, AppEventKind::MemberMessage(_)));
        }
        crate::flush(&actor.writer).await;
        assert!(reader.load_session(sid).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct FakeProvider {
        spawns: std::sync::Mutex<usize>,
    }

    impl FakeProvider {
        fn new() -> Self {
            Self {
                spawns: std::sync::Mutex::new(0),
            }
        }

        fn spawns(&self) -> usize {
            *self.spawns.lock().unwrap()
        }
    }

    fn running_handle() -> SessionHandle {
        let (commands, mut cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, events) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(cmd) = cmd_rx.recv().await {
                if matches!(cmd, SessionCommand::Shutdown) {
                    let _ = ev_tx.send(ProviderEvent::Exited { code: Some(0) });
                    break;
                }
            }
        });
        SessionHandle {
            commands,
            events,
            instructions_delivered: false,
        }
    }

    impl AgentProvider for FakeProvider {
        fn id(&self) -> ProviderId {
            ProviderId::Claude
        }
        fn display_name(&self) -> &'static str {
            "Fake"
        }
        fn models(&self) -> Vec<ModelOption> {
            Vec::new()
        }
        fn default_model(&self) -> String {
            "m".into()
        }
        fn effort_levels(&self) -> Vec<Effort> {
            Vec::new()
        }
        fn preflight(&self) -> Result<(), ProviderError> {
            Ok(())
        }
        fn token_counting(&self, _model_id: &str) -> Option<TokenCounting> {
            Some(TokenCounting::ByText(TextWeights {
                cjk: 0.0,
                letter: 1.0,
                digit: 0.0,
                whitespace: 0.0,
                other: 0.0,
            }))
        }
        fn spawn(&self, _: SpawnConfig) -> Result<SessionHandle, ProviderError> {
            *self.spawns.lock().unwrap() += 1;
            Ok(running_handle())
        }
    }

    async fn actor_with_fake() -> (
        Actor,
        Arc<FakeProvider>,
        mpsc::UnboundedReceiver<AppEvent>,
        StoreReader,
        PathBuf,
    ) {
        actor_with_fake_seq(1).await
    }

    async fn actor_with_fake_seq(
        next_seq: i64,
    ) -> (
        Actor,
        Arc<FakeProvider>,
        mpsc::UnboundedReceiver<AppEvent>,
        StoreReader,
        PathBuf,
    ) {
        let dir = std::env::temp_dir().join(format!("xade-actor-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("workspace.db");
        let writer = StoreWriter::spawn(&db).unwrap();
        let reader = StoreReader::open(&db).unwrap();
        let ws = WorkspaceId::new();
        writer
            .send(WriteOp::UpsertWorkspace(Workspace {
                id: ws,
                root_path: dir.clone(),
                display_name: "w".into(),
                last_opened_at: OffsetDateTime::now_utc(),
                is_open: true,
            }))
            .unwrap();
        let now = OffsetDateTime::now_utc();
        let session = Session {
            id: SessionId::new(),
            workspace_id: ws,
            origin: xade_core::SessionOrigin::Xade,
            provider_id: ProviderId::Claude,
            provider_session_id: None,
            title: String::new(),
            preview_snippet: String::new(),
            model_id: "m".into(),
            effort: Effort::Default,
            sent_model_id: String::new(),
            sent_effort: Effort::Default,
            auto_mode: false,
            checks_enabled: true,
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
        let provider = Arc::new(FakeProvider::new());
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let actor = Actor::new(
            session,
            dir.clone(),
            dir.clone(),
            provider.clone(),
            writer,
            out_tx,
            running_handle(),
            next_seq,
        )
        .unstored();
        (actor, provider, out_rx, reader, dir)
    }

    fn turn_complete() -> ProviderEvent {
        ProviderEvent::TurnComplete {
            usage: UsageTotals::default(),
            is_error: false,
            interrupted: false,
        }
    }

    fn sub_tool(parent: &str, id: &str, name: &str, input: &str) -> ProviderEvent {
        ProviderEvent::Subagent {
            parent_tool_use_id: parent.into(),
            event: Box::new(ProviderEvent::ToolUse {
                tool_use_id: id.into(),
                name: name.into(),
                input_json: input.into(),
            }),
        }
    }

    fn sub_result(
        parent: &str,
        id: &str,
        output: &str,
        is_error: bool,
        structured: Option<&str>,
    ) -> ProviderEvent {
        ProviderEvent::Subagent {
            parent_tool_use_id: parent.into(),
            event: Box::new(ProviderEvent::ToolResult {
                tool_use_id: id.into(),
                output: output.into(),
                is_error,
                structured_json: structured.map(str::to_string),
            }),
        }
    }

    async fn provider_results(
        out_rx: &mut mpsc::UnboundedReceiver<AppEvent>,
    ) -> Vec<(String, Option<String>)> {
        let mut results = Vec::new();
        while let Ok(e) = out_rx.try_recv() {
            if let AppEventKind::Provider(
                ProviderEvent::ToolResult {
                    tool_use_id,
                    structured_json,
                    ..
                },
                _,
            ) = e.kind
            {
                results.push((tool_use_id, structured_json));
            }
        }
        results
    }

    async fn stored_payload(
        actor: &Actor,
        reader: &StoreReader,
        tool_use_id: &str,
    ) -> Option<String> {
        crate::flush(&actor.writer).await;
        let (_, messages) = reader.load_session(actor.session.id).await.unwrap();
        messages
            .iter()
            .find(|m| m.role == Role::ToolResult && m.tool_use_id.as_deref() == Some(tool_use_id))
            .and_then(|m| m.tool_payload_json.clone())
    }

    #[tokio::test]
    async fn foreground_subagent_shell_runs_reach_the_stored_row_and_emitted_result() {
        let (mut actor, _provider, mut out_rx, reader, dir) = actor_with_fake().await;
        actor
            .on_event(ProviderEvent::ToolUse {
                tool_use_id: "task-1".into(),
                name: "Task".into(),
                input_json: "{}".into(),
            })
            .await;
        actor
            .on_event(sub_tool(
                "task-1",
                "sh-1",
                "Bash",
                r#"{"command":"cargo test"}"#,
            ))
            .await;
        actor
            .on_event(sub_result(
                "task-1",
                "sh-1",
                "test result: ok. 5 passed; 0 failed",
                false,
                None,
            ))
            .await;
        actor
            .on_event(ProviderEvent::ToolResult {
                tool_use_id: "task-1".into(),
                output: "done".into(),
                is_error: false,
                structured_json: None,
            })
            .await;
        let emitted = provider_results(&mut out_rx).await;
        let (_, emitted_payload) = emitted
            .iter()
            .find(|(id, _)| id == "task-1")
            .expect("emitted result");
        let runs = xade_core::subagent_shell(emitted_payload.as_deref());
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].command, "cargo test");
        assert_eq!(runs[0].output, "test result: ok. 5 passed; 0 failed");
        assert!(!runs[0].is_error && !runs[0].cut && runs[0].started_at > 0);

        let stored = stored_payload(&actor, &reader, "task-1")
            .await
            .expect("stored payload");
        assert_eq!(xade_core::subagent_shell(Some(&stored)), runs);
        actor.on_event(turn_complete()).await;
        assert!(actor.subagent_shell_calls.is_empty());
        assert!(actor.subagent_shell_runs.is_empty());
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn nested_subagent_shell_runs_reach_the_top_level_result() {
        let (mut actor, _provider, mut out_rx, reader, dir) = actor_with_fake().await;
        actor
            .on_event(sub_tool("outer", "inner-task", "Task", "{}"))
            .await;
        actor
            .on_event(sub_tool(
                "inner-task",
                "sh-nested",
                "Bash",
                r#"{"command":"cargo fmt --check"}"#,
            ))
            .await;
        actor
            .on_event(sub_result("inner-task", "sh-nested", "ok", false, None))
            .await;
        actor
            .on_event(sub_result("outer", "inner-task", "done", false, None))
            .await;
        actor
            .on_event(ProviderEvent::ToolResult {
                tool_use_id: "outer".into(),
                output: "done".into(),
                is_error: false,
                structured_json: None,
            })
            .await;
        let emitted = provider_results(&mut out_rx).await;
        let (_, payload) = emitted
            .iter()
            .find(|(id, _)| id == "outer")
            .expect("emitted outer result");
        let runs = xade_core::subagent_shell(payload.as_deref());
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].command, "cargo fmt --check");
        let stored = stored_payload(&actor, &reader, "outer")
            .await
            .expect("stored outer payload");
        assert_eq!(xade_core::subagent_shell(Some(&stored)), runs);
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn isolated_and_other_folder_subagent_runs_are_not_recorded() {
        for (parent, input) in [
            ("task-iso", r#"{"isolation":"worktree"}"#),
            ("task-cwd", r#"{"cwd":"/tmp/other"}"#),
        ] {
            let (mut actor, _provider, mut out_rx, reader, dir) = actor_with_fake().await;
            actor
                .on_event(ProviderEvent::ToolUse {
                    tool_use_id: parent.into(),
                    name: "Task".into(),
                    input_json: input.into(),
                })
                .await;
            assert!(actor.isolated_calls.contains(parent));
            actor
                .on_event(sub_tool(
                    parent,
                    "sh-1",
                    "Bash",
                    r#"{"command":"cargo test"}"#,
                ))
                .await;
            actor
                .on_event(sub_result(parent, "sh-1", "ok", false, None))
                .await;
            actor
                .on_event(ProviderEvent::ToolResult {
                    tool_use_id: parent.into(),
                    output: "done".into(),
                    is_error: false,
                    structured_json: None,
                })
                .await;
            let emitted = provider_results(&mut out_rx).await;
            let (_, payload) = emitted
                .iter()
                .find(|(id, _)| id == parent)
                .expect("emitted result");
            assert!(xade_core::subagent_shell(payload.as_deref()).is_empty());
            let stored = stored_payload(&actor, &reader, parent).await;
            assert!(xade_core::subagent_shell(stored.as_deref()).is_empty());
            drop(actor);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[tokio::test]
    async fn a_nested_isolated_subagent_does_not_take_its_siblings_runs() {
        let (mut actor, _provider, mut out_rx, _reader, dir) = actor_with_fake().await;
        actor
            .on_event(ProviderEvent::ToolUse {
                tool_use_id: "outer".into(),
                name: "Task".into(),
                input_json: "{}".into(),
            })
            .await;
        actor
            .on_event(sub_tool(
                "outer",
                "inner",
                "Task",
                r#"{"isolation":"worktree"}"#,
            ))
            .await;
        assert!(actor.isolated_calls.contains("inner"));
        actor
            .on_event(sub_tool(
                "inner",
                "sh-inner",
                "Bash",
                r#"{"command":"cargo test"}"#,
            ))
            .await;
        actor
            .on_event(sub_result("inner", "sh-inner", "ok", false, None))
            .await;
        actor
            .on_event(sub_result("outer", "inner", "done", false, None))
            .await;
        actor
            .on_event(sub_tool(
                "outer",
                "sh-sibling",
                "Bash",
                r#"{"command":"cargo build"}"#,
            ))
            .await;
        actor
            .on_event(sub_result("outer", "sh-sibling", "ok", false, None))
            .await;
        actor
            .on_event(ProviderEvent::ToolResult {
                tool_use_id: "outer".into(),
                output: "done".into(),
                is_error: false,
                structured_json: None,
            })
            .await;
        let emitted = provider_results(&mut out_rx).await;
        let (_, payload) = emitted
            .iter()
            .find(|(id, _)| id == "outer")
            .expect("emitted outer result");
        let runs = xade_core::subagent_shell(payload.as_deref());
        assert_eq!(runs.len(), 1, "{runs:?}");
        assert_eq!(runs[0].command, "cargo build");
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn worktree_path_results_drop_their_subagent_runs() {
        let (mut actor, _provider, mut out_rx, reader, dir) = actor_with_fake().await;
        actor
            .on_event(ProviderEvent::ToolUse {
                tool_use_id: "outer".into(),
                name: "Task".into(),
                input_json: "{}".into(),
            })
            .await;
        actor
            .on_event(sub_tool(
                "outer",
                "sh-1",
                "Bash",
                r#"{"command":"cargo test"}"#,
            ))
            .await;
        actor
            .on_event(sub_result("outer", "sh-1", "ok", false, None))
            .await;
        actor
            .on_event(ProviderEvent::ToolResult {
                tool_use_id: "outer".into(),
                output: "done".into(),
                is_error: false,
                structured_json: Some(r#"{"worktreePath":"/tmp/wt"}"#.into()),
            })
            .await;
        let emitted = provider_results(&mut out_rx).await;
        let (_, payload) = emitted
            .iter()
            .find(|(id, _)| id == "outer")
            .expect("emitted result");
        let value: serde_json::Value =
            serde_json::from_str(payload.as_deref().expect("payload")).unwrap();
        assert_eq!(value["worktreePath"], "/tmp/wt");
        assert!(xade_core::subagent_shell(payload.as_deref()).is_empty());
        let stored = stored_payload(&actor, &reader, "outer")
            .await
            .expect("stored payload");
        assert!(xade_core::subagent_shell(Some(&stored)).is_empty());
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);

        let (mut actor, _provider, mut out_rx, _reader, dir) = actor_with_fake().await;
        actor
            .on_event(sub_tool("outer", "inner", "Task", "{}"))
            .await;
        actor
            .on_event(sub_tool(
                "inner",
                "sh-inner",
                "Bash",
                r#"{"command":"cargo test"}"#,
            ))
            .await;
        actor
            .on_event(sub_result("inner", "sh-inner", "ok", false, None))
            .await;
        actor
            .on_event(sub_result(
                "outer",
                "inner",
                "done",
                false,
                Some(r#"{"worktreePath":"/tmp/wt"}"#),
            ))
            .await;
        actor
            .on_event(ProviderEvent::ToolResult {
                tool_use_id: "outer".into(),
                output: "done".into(),
                is_error: false,
                structured_json: None,
            })
            .await;
        let emitted = provider_results(&mut out_rx).await;
        let (_, payload) = emitted
            .iter()
            .find(|(id, _)| id == "outer")
            .expect("emitted outer result");
        assert!(xade_core::subagent_shell(payload.as_deref()).is_empty());
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn background_subagent_shell_runs_are_skipped() {
        let (mut actor, _provider, mut out_rx, reader, dir) = actor_with_fake().await;
        actor
            .on_event(sub_tool(
                "parent",
                "bg-call",
                "Bash",
                r#"{"command":"cargo test","run_in_background":true}"#,
            ))
            .await;
        actor
            .on_event(sub_tool(
                "parent",
                "bg-result",
                "Bash",
                r#"{"command":"cargo build"}"#,
            ))
            .await;
        actor
            .on_event(sub_result(
                "parent",
                "bg-result",
                "launched",
                false,
                Some(r#"{"backgroundTaskId":"b1"}"#),
            ))
            .await;
        actor
            .on_event(ProviderEvent::ToolResult {
                tool_use_id: "parent".into(),
                output: "done".into(),
                is_error: false,
                structured_json: None,
            })
            .await;
        let emitted = provider_results(&mut out_rx).await;
        let (_, payload) = emitted
            .iter()
            .find(|(id, _)| id == "parent")
            .expect("emitted parent result");
        assert!(xade_core::subagent_shell(payload.as_deref()).is_empty());
        let stored = stored_payload(&actor, &reader, "parent").await;
        assert!(xade_core::subagent_shell(stored.as_deref()).is_empty());
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn subagent_shell_runs_keep_the_newest_ten_and_cut_long_multibyte_output() {
        let (mut actor, _provider, mut out_rx, _reader, dir) = actor_with_fake().await;
        for i in 0..12 {
            let id = format!("sh-{i}");
            actor
                .on_event(sub_tool(
                    "parent",
                    &id,
                    "Bash",
                    &format!(r#"{{"command":"echo {i}"}}"#),
                ))
                .await;
            actor
                .on_event(sub_result("parent", &id, "ok", false, None))
                .await;
        }
        let long = "€".repeat(2000);
        actor
            .on_event(sub_tool(
                "parent",
                "sh-long",
                "Bash",
                r#"{"command":"cargo test"}"#,
            ))
            .await;
        actor
            .on_event(sub_result("parent", "sh-long", &long, false, None))
            .await;
        actor
            .on_event(ProviderEvent::ToolResult {
                tool_use_id: "parent".into(),
                output: "done".into(),
                is_error: false,
                structured_json: None,
            })
            .await;
        let emitted = provider_results(&mut out_rx).await;
        let (_, payload) = emitted
            .iter()
            .find(|(id, _)| id == "parent")
            .expect("emitted parent result");
        let runs = xade_core::subagent_shell(payload.as_deref());
        assert_eq!(runs.len(), 10);
        assert_eq!(runs[0].command, "echo 3");
        assert_eq!(runs.last().unwrap().command, "cargo test");
        let cut = runs.last().unwrap();
        assert!(cut.cut);
        assert!(cut.output.len() <= xade_core::SUBAGENT_OUTPUT_MAX);
        assert!(cut.output.starts_with('€'));
        assert!(cut.output.chars().all(|c| c == '€'));
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn subagent_shell_maps_clear_on_turn_complete_and_child_replacement() {
        let (mut actor, _provider, _out_rx, _reader, dir) = actor_with_fake().await;
        actor
            .on_event(sub_tool(
                "parent",
                "open-sh",
                "Bash",
                r#"{"command":"cargo test"}"#,
            ))
            .await;
        actor
            .on_event(sub_tool(
                "parent",
                "done-sh",
                "Bash",
                r#"{"command":"cargo build"}"#,
            ))
            .await;
        actor
            .on_event(sub_result("parent", "done-sh", "ok", false, None))
            .await;
        assert!(!actor.subagent_shell_calls.is_empty());
        assert!(!actor.subagent_shell_runs.is_empty());
        actor.on_event(turn_complete()).await;
        assert!(actor.subagent_shell_calls.is_empty());
        assert!(actor.subagent_shell_runs.is_empty());

        actor
            .on_event(sub_tool(
                "parent",
                "open-sh",
                "Bash",
                r#"{"command":"cargo test"}"#,
            ))
            .await;
        actor
            .on_event(sub_tool(
                "parent",
                "done-sh",
                "Bash",
                r#"{"command":"cargo build"}"#,
            ))
            .await;
        actor
            .on_event(sub_result("parent", "done-sh", "ok", false, None))
            .await;
        assert!(!actor.subagent_shell_calls.is_empty());
        assert!(!actor.subagent_shell_runs.is_empty());
        actor.stop_background_tasks();
        assert!(actor.subagent_shell_calls.is_empty());
        assert!(actor.subagent_shell_runs.is_empty());
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_result_without_subagent_runs_keeps_its_json_unchanged() {
        let (mut actor, _provider, mut out_rx, reader, dir) = actor_with_fake().await;
        let original = r#"{"content":[1],"k":2}"#.to_string();
        actor
            .on_event(ProviderEvent::ToolResult {
                tool_use_id: "plain".into(),
                output: "ok".into(),
                is_error: false,
                structured_json: Some(original.clone()),
            })
            .await;
        let emitted = provider_results(&mut out_rx).await;
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].1.as_deref(), Some(original.as_str()));
        let stored = stored_payload(&actor, &reader, "plain").await;
        assert_eq!(stored.as_deref(), Some(original.as_str()));
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn background_agents_keep_the_session_idle_and_emit_changes_once() {
        let (mut actor, _provider, mut out_rx, _reader, dir) = actor_with_fake().await;
        actor
            .on_event(ProviderEvent::BackgroundAgents { running: 1 })
            .await;
        assert_eq!(actor.status, SessionStatus::Idle);
        actor.on_event(turn_complete()).await;
        assert_eq!(actor.status, SessionStatus::Idle);
        actor
            .on_event(ProviderEvent::BackgroundAgents { running: 1 })
            .await;
        let mut agents = Vec::new();
        while let Ok(e) = out_rx.try_recv() {
            if let AppEventKind::Provider(ProviderEvent::BackgroundAgents { running }, _) = e.kind {
                agents.push(running);
            }
        }
        assert_eq!(agents, vec![1]);
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn pending_effort_does_not_respawn_while_background_agents_run() {
        let (mut actor, provider, _out_rx, _reader, dir) = actor_with_fake().await;
        actor
            .on_event(ProviderEvent::BackgroundAgents { running: 1 })
            .await;
        actor.on_cmd(ActorCmd::SetEffort(Effort::High)).await;
        assert_eq!(provider.spawns(), 0);
        actor.on_event(turn_complete()).await;
        assert_eq!(provider.spawns(), 0);
        actor
            .on_event(ProviderEvent::BackgroundAgents { running: 0 })
            .await;
        assert_eq!(provider.spawns(), 0);
        actor.on_event(turn_complete()).await;
        assert_eq!(provider.spawns(), 1);
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn run_in_background(actor: &mut Actor, tool_use_id: &str) {
        actor
            .on_event(ProviderEvent::ToolResult {
                tool_use_id: tool_use_id.into(),
                output: String::new(),
                is_error: false,
                structured_json: Some(r#"{"backgroundTaskId":"b1"}"#.into()),
            })
            .await;
    }

    /// The ends emitted so far, and those stored on the session's results.
    async fn task_ends(
        actor: &Actor,
        out_rx: &mut mpsc::UnboundedReceiver<AppEvent>,
        reader: &StoreReader,
    ) -> (Vec<(String, TaskEnd)>, Vec<String>) {
        let mut emitted = Vec::new();
        while let Ok(e) = out_rx.try_recv() {
            if let AppEventKind::Provider(ProviderEvent::TaskEnded { tool_use_id, end }, _) = e.kind
            {
                emitted.push((tool_use_id, end));
            }
        }
        crate::flush(&actor.writer).await;
        let (_, messages) = reader.load_session(actor.session.id).await.unwrap();
        let stored = messages
            .iter()
            .filter_map(|m| {
                let payload: serde_json::Value =
                    serde_json::from_str(m.tool_payload_json.as_deref()?).ok()?;
                let end = payload.get(xade_core::BACKGROUND_END_KEY)?.as_str()?;
                Some(end.to_string())
            })
            .collect();
        (emitted, stored)
    }

    #[tokio::test]
    async fn a_background_end_is_saved_and_emitted() {
        let (mut actor, _provider, mut out_rx, reader, dir) = actor_with_fake().await;
        run_in_background(&mut actor, "call-1").await;
        actor
            .on_event(ProviderEvent::TaskEnded {
                tool_use_id: "call-1".into(),
                end: TaskEnd::Failed,
            })
            .await;
        let (emitted, stored) = task_ends(&actor, &mut out_rx, &reader).await;
        assert_eq!(emitted, [("call-1".to_string(), TaskEnd::Failed)]);
        assert_eq!(stored, ["failed"]);
        assert!(actor.background_tasks.is_empty());
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_respawn_stops_the_running_background_commands() {
        let (mut actor, provider, mut out_rx, reader, dir) = actor_with_fake().await;
        run_in_background(&mut actor, "call-1").await;
        actor.on_cmd(ActorCmd::SetModel("other".into())).await;
        assert_eq!(provider.spawns(), 1);
        let (emitted, stored) = task_ends(&actor, &mut out_rx, &reader).await;
        assert_eq!(emitted, [("call-1".to_string(), TaskEnd::Stopped)]);
        assert_eq!(stored, ["stopped"]);
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn warm_meter_until_rate(
        actor: &mut Actor,
        out_rx: &mut mpsc::UnboundedReceiver<AppEvent>,
    ) {
        let mut saw = false;
        for step in 0..=12u64 {
            if step > 0 {
                tokio::time::advance(Duration::from_millis(100)).await;
            }
            actor
                .on_event(ProviderEvent::TextDelta("aaaa".into()))
                .await;
            while let Ok(e) = out_rx.try_recv() {
                if matches!(e.kind, AppEventKind::TokenRate(_)) {
                    saw = true;
                }
            }
        }
        assert!(saw, "warmed meter should emit a token rate");
    }

    #[tokio::test(start_paused = true)]
    async fn token_rate_emits_at_most_once_per_second_across_reset() {
        let (mut actor, _provider, mut out_rx, _reader, dir) = actor_with_fake().await;
        let mut emit_times = Vec::new();
        for step in 0..=35u64 {
            if step > 0 {
                tokio::time::advance(Duration::from_millis(100)).await;
            }
            if step == 15 {
                actor.reset_meter();
                assert!(actor.last_rate_emit.is_some());
            }
            actor
                .on_event(ProviderEvent::TextDelta("aaaa".into()))
                .await;
            while let Ok(e) = out_rx.try_recv() {
                if matches!(e.kind, AppEventKind::TokenRate(_)) {
                    emit_times.push(tokio::time::Instant::now());
                }
            }
        }
        assert!(emit_times.len() >= 2, "expected repeated rates");
        for pair in emit_times.windows(2) {
            assert!(
                pair[1].duration_since(pair[0]) >= Duration::from_secs(1),
                "rates emitted less than 1s apart"
            );
        }
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(start_paused = true)]
    async fn tool_input_delta_feeds_meter_without_reaching_out_or_store() {
        let (mut actor, _provider, mut out_rx, reader, dir) = actor_with_fake().await;
        let sid = actor.session.id;
        assert_eq!(actor.status, SessionStatus::Idle);
        assert!(
            actor
                .on_event(ProviderEvent::ToolInputDelta("{\"a\":".into()))
                .await
        );
        assert_eq!(actor.status, SessionStatus::Streaming);

        for _ in 0..12 {
            tokio::time::advance(Duration::from_millis(100)).await;
            assert!(
                actor
                    .on_event(ProviderEvent::ToolInputDelta("aaaa".into()))
                    .await
            );
        }

        let mut rates = Vec::new();
        while let Ok(e) = out_rx.try_recv() {
            match e.kind {
                AppEventKind::TokenRate(rate) => rates.push(rate),
                AppEventKind::Provider(ProviderEvent::ToolInputDelta(_), _) => {
                    panic!("ToolInputDelta reached out")
                }
                AppEventKind::Provider(..) => {
                    panic!("tool input deltas must not emit Provider events")
                }
                _ => {}
            }
        }
        assert!(rates.iter().any(|r| r.is_finite() && *r > 0.0));
        assert!(
            reader.load_session(sid).await.is_err(),
            "ToolInputDelta must not store anything"
        );
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(start_paused = true)]
    async fn reset_events_reset_the_meter() {
        for which in 0..8u8 {
            let (mut actor, _provider, mut out_rx, _reader, dir) = actor_with_fake().await;
            warm_meter_until_rate(&mut actor, &mut out_rx).await;
            // Clear the 1 Hz throttle so a fresh sample would emit if the meter were not reset.
            tokio::time::advance(Duration::from_millis(1500)).await;
            while out_rx.try_recv().is_ok() {}
            match which {
                0 => {
                    actor
                        .on_event(ProviderEvent::ToolUse {
                            tool_use_id: "t".into(),
                            name: "Bash".into(),
                            input_json: "{}".into(),
                        })
                        .await;
                }
                1 => {
                    actor
                        .on_event(ProviderEvent::ToolResult {
                            tool_use_id: "t".into(),
                            output: "ok".into(),
                            is_error: false,
                            structured_json: None,
                        })
                        .await;
                }
                2 => {
                    actor
                        .on_event(ProviderEvent::PermissionRequest {
                            request_id: "r".into(),
                            tool_use_id: "t".into(),
                            tool_name: "Bash".into(),
                            input_json: "{}".into(),
                        })
                        .await;
                }
                3 => {
                    actor
                        .on_event(ProviderEvent::ThinkingProgress {
                            estimated_tokens: 10,
                        })
                        .await;
                }
                4 => {
                    actor.on_event(turn_complete()).await;
                }
                5 => {
                    actor.on_event(ProviderEvent::Error("boom".into())).await;
                }
                6 => {
                    actor
                        .on_event(ProviderEvent::Exited { code: Some(1) })
                        .await;
                }
                _ => {
                    actor.on_cmd(ActorCmd::Interrupt).await;
                }
            }
            assert!(actor.last_rate_emit.is_some());
            while out_rx.try_recv().is_ok() {}
            tokio::time::advance(Duration::from_millis(100)).await;
            actor
                .on_event(ProviderEvent::TextDelta("aaaa".into()))
                .await;
            let mut emitted = false;
            while let Ok(e) = out_rx.try_recv() {
                if matches!(e.kind, AppEventKind::TokenRate(_)) {
                    emitted = true;
                }
            }
            assert!(!emitted, "case {which} did not reset the meter");
            drop(actor);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[tokio::test]
    async fn autonomous_turn_marks_first_persisted_message_after_text_delta() {
        let (mut actor, _provider, mut out_rx, reader, dir) = actor_with_fake().await;
        let sid = actor.session.id;
        actor
            .on_event(ProviderEvent::TextDelta("streaming".into()))
            .await;
        let mut order = Vec::new();
        while let Ok(e) = out_rx.try_recv() {
            match e.kind {
                AppEventKind::AutonomousTurn => order.push("autonomous"),
                AppEventKind::Status(SessionStatus::Streaming) => order.push("streaming"),
                AppEventKind::Provider(ProviderEvent::TextDelta(_), _) => order.push("delta"),
                _ => {}
            }
        }
        assert_eq!(order, ["autonomous", "streaming", "delta"]);

        actor
            .on_event(ProviderEvent::AssistantText {
                text: "done".into(),
            })
            .await;
        actor
            .on_event(ProviderEvent::AssistantText {
                text: "more".into(),
            })
            .await;
        crate::flush(&actor.writer).await;
        let (_, messages) = reader.load_session(sid).await.unwrap();
        assert_eq!(messages.len(), 2);
        assert!(messages[0].starts_turn, "the first message starts the turn");
        assert!(
            !messages[1].starts_turn,
            "later messages in the same turn do not start it"
        );
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn ttft_events(out_rx: &mut mpsc::UnboundedReceiver<AppEvent>) -> Vec<TtftEvent> {
        let mut events = Vec::new();
        while let Ok(e) = out_rx.try_recv() {
            if let AppEventKind::Ttft(ev) = e.kind {
                events.push(ev);
            }
        }
        events
    }

    fn assert_ttft_turn(events: &[TtftEvent], secs: f32) {
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(events[0], TtftEvent::Started);
        match events[1] {
            TtftEvent::Done(got) => assert!((got - secs).abs() < 0.02, "{events:?}"),
            other => panic!("expected Done({secs}), got {other:?}"),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn ttft_started_then_done_in_order_before_streaming_status() {
        let (mut actor, _provider, mut out_rx, _reader, dir) = actor_with_fake().await;
        actor
            .on_cmd(ActorCmd::Send("hi".into(), None, None, None))
            .await;
        tokio::time::advance(Duration::from_millis(125)).await;
        actor
            .on_event(ProviderEvent::TextDelta("hello".into()))
            .await;

        let mut order = Vec::new();
        let mut events = Vec::new();
        while let Ok(e) = out_rx.try_recv() {
            match e.kind {
                AppEventKind::Ttft(ev) => {
                    order.push(match ev {
                        TtftEvent::Started => "started",
                        TtftEvent::Done(_) => "done",
                        TtftEvent::Cancelled => "cancelled",
                    });
                    events.push(ev);
                }
                AppEventKind::Status(SessionStatus::Streaming) => order.push("streaming"),
                _ => {}
            }
        }
        assert_eq!(order, ["started", "streaming", "done"], "{order:?}");
        assert_ttft_turn(&events, 0.125);
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(start_paused = true)]
    async fn ttft_emits_once_per_turn_with_the_first_output_duration() {
        let (mut actor, _provider, mut out_rx, _reader, dir) = actor_with_fake().await;
        actor
            .on_cmd(ActorCmd::Send("hi".into(), None, None, None))
            .await;
        tokio::time::advance(Duration::from_millis(1250)).await;
        actor
            .on_event(ProviderEvent::TextDelta("hello".into()))
            .await;
        assert_ttft_turn(&ttft_events(&mut out_rx), 1.25);

        // Later output in the same turn never reports TTFT again.
        tokio::time::advance(Duration::from_millis(500)).await;
        actor
            .on_event(ProviderEvent::TextDelta("more".into()))
            .await;
        assert!(ttft_events(&mut out_rx).is_empty());
        actor.on_event(turn_complete()).await;

        // Turn 2 emits a fresh Started/Done pair.
        actor
            .on_cmd(ActorCmd::Send("second".into(), None, None, None))
            .await;
        tokio::time::advance(Duration::from_millis(800)).await;
        actor
            .on_event(ProviderEvent::TextDelta("reply".into()))
            .await;
        assert_ttft_turn(&ttft_events(&mut out_rx), 0.8);
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(start_paused = true)]
    async fn ttft_is_measured_for_sessions_opened_with_history() {
        let (mut actor, _provider, mut out_rx, _reader, dir) = actor_with_fake_seq(2).await;
        assert!(actor.ttft_start.is_none());
        actor
            .on_cmd(ActorCmd::Send("hi".into(), None, None, None))
            .await;
        tokio::time::advance(Duration::from_millis(500)).await;
        actor
            .on_event(ProviderEvent::TextDelta("hello".into()))
            .await;
        assert_ttft_turn(&ttft_events(&mut out_rx), 0.5);
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(start_paused = true)]
    async fn steering_before_first_output_does_not_restart_ttft() {
        let (mut actor, _provider, mut out_rx, _reader, dir) = actor_with_fake().await;
        actor
            .on_cmd(ActorCmd::Send("first".into(), None, None, None))
            .await;
        tokio::time::advance(Duration::from_millis(400)).await;
        actor
            .on_cmd(ActorCmd::Send(
                "steer".into(),
                Some(Delivery::Steered),
                None,
                None,
            ))
            .await;
        tokio::time::advance(Duration::from_millis(600)).await;
        actor.on_event(ProviderEvent::TextDelta("out".into())).await;
        assert_ttft_turn(&ttft_events(&mut out_rx), 1.0);
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(start_paused = true)]
    async fn steering_after_first_output_does_not_emit_another_ttft() {
        let (mut actor, _provider, mut out_rx, _reader, dir) = actor_with_fake().await;
        actor
            .on_cmd(ActorCmd::Send("first".into(), None, None, None))
            .await;
        tokio::time::advance(Duration::from_millis(300)).await;
        actor.on_event(ProviderEvent::TextDelta("out".into())).await;
        assert_ttft_turn(&ttft_events(&mut out_rx), 0.3);

        // Steering after the first output must not start a fresh clock or emit 0.0s.
        tokio::time::advance(Duration::from_millis(100)).await;
        actor
            .on_cmd(ActorCmd::Send(
                "steer".into(),
                Some(Delivery::Steered),
                None,
                None,
            ))
            .await;
        tokio::time::advance(Duration::from_millis(500)).await;
        actor
            .on_event(ProviderEvent::TextDelta("more".into()))
            .await;
        assert!(ttft_events(&mut out_rx).is_empty());

        // The next turn still measures TTFT cleanly.
        actor.on_event(turn_complete()).await;
        actor
            .on_cmd(ActorCmd::Send("second".into(), None, None, None))
            .await;
        tokio::time::advance(Duration::from_millis(400)).await;
        actor
            .on_event(ProviderEvent::TextDelta("next".into()))
            .await;
        assert_ttft_turn(&ttft_events(&mut out_rx), 0.4);
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(start_paused = true)]
    async fn steering_during_a_cli_started_turn_does_not_start_ttft() {
        let (mut actor, _provider, mut out_rx, _reader, dir) = actor_with_fake().await;
        // The CLI starts a turn on its own while idle (a finished task or subagent).
        actor.on_event(ProviderEvent::TextDelta("cli".into())).await;
        assert_eq!(actor.status, SessionStatus::Streaming);
        assert!(actor.ttft_start.is_none());

        // Steering that turn must not start a clock for later output.
        tokio::time::advance(Duration::from_millis(200)).await;
        actor
            .on_cmd(ActorCmd::Send(
                "steer".into(),
                Some(Delivery::Steered),
                None,
                None,
            ))
            .await;
        assert!(actor.ttft_start.is_none());
        tokio::time::advance(Duration::from_millis(200)).await;
        actor
            .on_event(ProviderEvent::TextDelta("more".into()))
            .await;
        assert!(ttft_events(&mut out_rx).is_empty());
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(start_paused = true)]
    async fn send_between_interrupt_and_turn_complete_does_not_time_late_output() {
        let (mut actor, _provider, mut out_rx, _reader, dir) = actor_with_fake().await;
        actor
            .on_cmd(ActorCmd::Send("first".into(), None, None, None))
            .await;
        assert!(actor.ttft_start.is_some());
        tokio::time::advance(Duration::from_millis(100)).await;
        actor.on_cmd(ActorCmd::Interrupt).await;
        assert!(actor.ttft_start.is_none());
        assert_eq!(
            ttft_events(&mut out_rx),
            [TtftEvent::Started, TtftEvent::Cancelled]
        );

        // Still Streaming until TurnComplete: this send steers and must not start a clock.
        actor
            .on_cmd(ActorCmd::Send("after interrupt".into(), None, None, None))
            .await;
        assert!(actor.ttft_start.is_none());
        tokio::time::advance(Duration::from_millis(200)).await;
        actor
            .on_event(ProviderEvent::TextDelta("late".into()))
            .await;
        assert!(ttft_events(&mut out_rx).is_empty());

        // After the turn ends, the next real turn measures normally.
        actor.on_event(turn_complete()).await;
        assert!(actor.ttft_start.is_none());
        actor
            .on_cmd(ActorCmd::Send("next".into(), None, None, None))
            .await;
        assert!(actor.ttft_start.is_some());
        tokio::time::advance(Duration::from_millis(400)).await;
        actor
            .on_event(ProviderEvent::TextDelta("real".into()))
            .await;
        assert_ttft_turn(&ttft_events(&mut out_rx), 0.4);
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(start_paused = true)]
    async fn busy_rejected_send_does_not_start_ttft() {
        let (mut actor, _provider, mut out_rx, _reader, dir) = actor_with_fake().await;
        actor.status = SessionStatus::NeedsApproval;
        actor
            .on_cmd(ActorCmd::Send("busy".into(), None, None, None))
            .await;
        assert!(actor.ttft_start.is_none());
        assert!(ttft_events(&mut out_rx).is_empty());

        // A later accepted send starts the clock normally.
        actor.status = SessionStatus::Idle;
        actor
            .on_cmd(ActorCmd::Send("ok".into(), None, None, None))
            .await;
        assert!(actor.ttft_start.is_some());
        tokio::time::advance(Duration::from_millis(300)).await;
        actor.on_event(ProviderEvent::TextDelta("out".into())).await;
        assert_ttft_turn(&ttft_events(&mut out_rx), 0.3);
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(start_paused = true)]
    async fn ttft_is_measured_for_a_first_turn_started_by_a_broadcast() {
        let (mut actor, _provider, mut out_rx, _reader, dir) = actor_with_fake().await;
        let batch = vec![PendingBroadcast {
            team_message_id: uuid::Uuid::new_v4(),
            sender_handle: "peer".into(),
            targets: Vec::new(),
            content: "hello".into(),
            requested: Vec::new(),
            digest: None,
            notice: false,
            land: Vec::new(),
            land_allowed: true,
        }];
        let snapshot = crate::multi::wave_snapshot();
        snapshot.set(None).unwrap();
        actor
            .on_cmd(ActorCmd::SendBroadcast {
                batch,
                status_summary: String::new(),
                dispatch_seq: 1,
                epoch: 0,
                snapshot,
                steer: false,
                steer_enabled: false,
                lead: None,
                open: false,
            })
            .await;
        assert!(actor.ttft_start.is_some());
        tokio::time::advance(Duration::from_millis(750)).await;
        actor.on_event(ProviderEvent::TextDelta("out".into())).await;
        assert_ttft_turn(&ttft_events(&mut out_rx), 0.75);
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(start_paused = true)]
    async fn interrupt_cancels_ttft_once_before_output_and_never_after_output() {
        let (mut actor, _provider, mut out_rx, _reader, dir) = actor_with_fake().await;
        actor
            .on_cmd(ActorCmd::Send("first".into(), None, None, None))
            .await;
        actor.on_cmd(ActorCmd::Interrupt).await;
        actor.on_cmd(ActorCmd::Interrupt).await;
        assert_eq!(
            ttft_events(&mut out_rx),
            [TtftEvent::Started, TtftEvent::Cancelled]
        );

        actor.on_event(turn_complete()).await;
        actor
            .on_cmd(ActorCmd::Send("second".into(), None, None, None))
            .await;
        tokio::time::advance(Duration::from_millis(200)).await;
        actor.on_event(ProviderEvent::TextDelta("out".into())).await;
        actor.on_cmd(ActorCmd::Interrupt).await;
        let events = ttft_events(&mut out_rx);
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(events[0], TtftEvent::Started);
        match events[1] {
            TtftEvent::Done(secs) => assert!((secs - 0.2).abs() < 0.02, "{events:?}"),
            other => panic!("expected Done, got {other:?}"),
        }
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(start_paused = true)]
    async fn interrupting_before_output_skips_ttft_and_measures_the_next() {
        let (mut actor, _provider, mut out_rx, _reader, dir) = actor_with_fake().await;
        actor
            .on_cmd(ActorCmd::Send("first".into(), None, None, None))
            .await;
        assert!(actor.ttft_start.is_some());
        tokio::time::advance(Duration::from_millis(400)).await;
        actor.on_cmd(ActorCmd::Interrupt).await;
        assert!(actor.ttft_start.is_none());
        assert_eq!(
            ttft_events(&mut out_rx),
            [TtftEvent::Started, TtftEvent::Cancelled]
        );

        actor.on_event(turn_complete()).await;
        actor
            .on_cmd(ActorCmd::Send("second".into(), None, None, None))
            .await;
        tokio::time::advance(Duration::from_millis(500)).await;
        actor.on_event(ProviderEvent::TextDelta("out".into())).await;
        assert_ttft_turn(&ttft_events(&mut out_rx), 0.5);
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(start_paused = true)]
    async fn turn_end_or_exit_before_output_emits_no_ttft() {
        for exit in [false, true] {
            let (mut actor, _provider, mut out_rx, _reader, dir) = actor_with_fake().await;
            actor
                .on_cmd(ActorCmd::Send("first".into(), None, None, None))
                .await;
            assert_eq!(ttft_events(&mut out_rx), [TtftEvent::Started]);
            tokio::time::advance(Duration::from_millis(200)).await;
            if exit {
                actor
                    .on_event(ProviderEvent::Exited { code: Some(0) })
                    .await;
            } else {
                actor.on_event(turn_complete()).await;
            }
            assert!(actor.ttft_start.is_none());
            assert!(ttft_events(&mut out_rx).is_empty());
            drop(actor);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[tokio::test]
    async fn a_tools_call_owns_the_file_it_writes() {
        use crate::write_ledger::Owner;
        let (mut actor, _provider, _out_rx, _reader, dir) = actor_with_fake().await;
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        let root = crate::git::repo_root(&dir).unwrap();
        let file = root.join("edited.txt");
        let me = actor.session.id;
        let other = SessionId::new();
        let since = SystemTime::now();
        actor
            .on_event(ProviderEvent::ToolUse {
                tool_use_id: "call-1".into(),
                name: "Edit".into(),
                input_json: serde_json::json!({ "file_path": file }).to_string(),
            })
            .await;
        std::fs::write(&file, "new").unwrap();
        actor
            .on_event(ProviderEvent::ToolResult {
                tool_use_id: "call-1".into(),
                output: "ok".into(),
                is_error: false,
                structured_json: None,
            })
            .await;
        assert_eq!(ledger().owner(me, &root, &file, since), Owner::Own);
        assert_eq!(ledger().owner(other, &root, &file, since), Owner::Other);
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_denied_permission_leaves_no_window() {
        use crate::write_ledger::Owner;
        let (mut actor, _provider, _out_rx, _reader, dir) = actor_with_fake().await;
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        let root = crate::git::repo_root(&dir).unwrap();
        let file = root.join("denied.txt");
        let me = actor.session.id;
        let other = SessionId::new();
        let since = SystemTime::now();
        actor
            .on_event(ProviderEvent::ToolUse {
                tool_use_id: "call-1".into(),
                name: "Edit".into(),
                input_json: serde_json::json!({ "file_path": file }).to_string(),
            })
            .await;
        actor
            .on_event(ProviderEvent::PermissionRequest {
                request_id: "request-1".into(),
                tool_use_id: "call-1".into(),
                tool_name: "Edit".into(),
                input_json: "{}".into(),
            })
            .await;
        ledger().begin_turn(other, &root, SystemTime::now());
        std::fs::write(&file, "x").unwrap();
        assert_eq!(ledger().owner(me, &root, &file, since), Owner::Unknown);
        actor
            .on_cmd(ActorCmd::Respond {
                request_id: "request-1".into(),
                allow: false,
                enable_auto: false,
                updated_input: None,
            })
            .await;
        actor
            .on_event(ProviderEvent::ToolResult {
                tool_use_id: "call-1".into(),
                output: "denied".into(),
                is_error: true,
                structured_json: None,
            })
            .await;
        assert_eq!(ledger().owner(me, &root, &file, since), Owner::Unknown);
        assert_eq!(ledger().owner(other, &root, &file, since), Owner::Unknown);
        drop(actor);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
