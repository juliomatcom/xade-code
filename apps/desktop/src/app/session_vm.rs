//! A session's view-model and the local transcript helpers.

use super::*;

/// Per-session UI state; lives in `App` so background sessions keep updating.
pub struct SessionVm {
    pub session: Session,
    /// The workspace's main folder; memory stays here for a Builder in its own worktree.
    pub main_cwd: PathBuf,
    /// Where this session works: its worktree folder when it has one, else the main folder.
    pub cwd: PathBuf,
    /// Whether the Builder's worktree folder exists now, kept by events (never probed every frame).
    pub worktree_exists: bool,
    /// A user Land request is in flight.
    pub worktree_landing: bool,
    /// A user RemoveWorktree request is in flight.
    pub worktree_removing: bool,
    /// The last land or remove result shown under the Builder's latest card.
    pub worktree_error: Option<String>,
    /// The card asked to land this Builder's work; sent by `flush_checks_actions`.
    pub request_land: bool,
    /// The card asked to remove this Builder's worktree; sent by `flush_checks_actions`.
    pub request_remove_worktree: bool,
    /// The nested repo or submodule the agent last edited a file in; the status bar and git
    /// changes follow it.
    pub active_repo: Option<PathBuf>,
    pub status: SessionStatus,
    /// The provider started a turn on its own; its first assistant/tool message starts a card
    /// turn.
    pub pending_turn_start: bool,
    /// Background agents still running after the turn; Claude only.
    pub background: u32,
    /// Tool calls whose background command has not ended; their card rows spin.
    pub background_checks: std::collections::HashSet<String>,
    /// Prints of the working tree taken before recognized shell checks, by tool call id.
    pub prints: std::collections::HashMap<
        String,
        tokio::task::JoinHandle<Result<xade_proof::TreePrint, xade_proof::PrintError>>,
    >,
    /// Whether a message in this session carries a stored tree print.
    pub has_tree_print: bool,
    /// Messages held while a turn runs; the oldest goes out when the session turns idle.
    pub queued: std::collections::VecDeque<String>,
    pub messages: Vec<Message>,
    /// Streaming text of the block in flight; replaced by the finalized block.
    pub live_text: String,
    /// Assistant messages moved out of `live_text` above a steered user prompt while waiting for
    /// their finalizing `AssistantText`, updated in place so they neither reorder nor duplicate.
    pub pre_steer_assistant: std::collections::VecDeque<uuid::Uuid>,
    pub thinking_tokens: Option<u64>,
    /// Latest output rate in tokens/sec and when it arrived (`Some` is live for 2 s; `None` is
    /// held/dimmed); never persisted.
    pub token_rate: Option<(f32, Option<std::time::Instant>)>,
    /// Time to first output of the current or last turn, waiting or done; held at turn end; never
    /// persisted.
    pub ttft: Option<TtftState>,
    /// Transient progress text from the provider (`ProviderEvent::Status`), shown until output
    /// starts.
    pub status_text: Option<String>,
    pub pending_permission: Option<PendingPermission>,
    pub input: String,
    pub error: Option<String>,
    pub path_links: PathLinks,
    /// How finished messages split into rich blocks.
    pub rich_blocks: RichBlocksCache,
    /// The diff modal, when open.
    pub diff: Option<DiffState>,
    /// Per-turn "files changed" summaries, computed once per finished turn.
    pub changes: crate::chat::changes_summary::ChangesCache,
    /// Per-turn result-card data, computed once per finished turn.
    pub result_cards: crate::chat::result_card::ResultCardCache,
    /// Incremental Claude folder / used-folder state for live tool events.
    pub check_state: xade_proof::CheckState,
    /// Why this session's shell wrapper is inactive, when it is.
    pub shell_proxy_inactive: Option<xade_core::ShellProxyInactiveReason>,
    /// Working tree at the start of the running turn, to find what the turn changed.
    pub turn_base: Option<std::sync::Arc<crate::chat::turn_files::Snapshot>>,
    /// A snapshot was requested for the running turn.
    pub turn_snapshotting: bool,
    /// The card's shield switch asked for this checks state; window sends it.
    pub checks_changed: Option<bool>,
    /// The card's off badge asked for one hidden check-only turn.
    pub run_checks: bool,
    /// The card's "Fix failed" button asked to draft this prompt into the composer.
    pub fix_failed: Option<String>,
    /// The card's "Ask agent to run it" button asked for this visible message and the check
    /// names to mark as running while it goes out.
    pub ask_agent: Option<(String, Vec<String>)>,
    /// Check names triggered from the result card, spinning until the turn ends or errors.
    pub running_checks: Vec<String>,
    /// Whether the last finished turn ended cleanly (not interrupted/errored); recorded at turn end.
    pub turn_clean: Option<bool>,
    /// Claude carried-folder state before the running turn started, for automatic checks.
    pub turn_check_state: Option<xade_proof::CheckState>,
    /// Automatic complementary check runs of finished turns, keyed by anchor message.
    pub turn_checks: std::collections::HashMap<uuid::Uuid, xade_core::TurnCheckRun>,
    /// The local check this session is running, separate from triggered model checks.
    pub local_check: Option<crate::app::local_check::RunningLocalCheck>,
    /// The card asked to run this check locally.
    pub run_local_check: Option<crate::app::local_check::LocalCheckRequest>,
    /// A "run all checks" in progress: the checks still to start, one after another.
    pub run_all: Option<std::collections::VecDeque<crate::app::local_check::LocalCheckRequest>>,
    /// Stored local check reruns of this session, oldest first.
    pub local_check_runs: Vec<xade_core::LocalCheckRun>,
    /// Why the last local check could not run, shown on the current card; never stored.
    pub local_check_error: Option<crate::app::local_check::LocalCheckError>,
    /// Models of completed turns, oldest first, to label cards triggered by checks.
    pub turn_models: Vec<xade_core::TurnModel>,
    /// Computer Use is on for this session; never stored.
    pub computer_on: bool,
    /// Enabled during a turn: the provider gets the tool when it ends.
    pub computer_waits: bool,
    /// Files each finished turn changed, keyed by an id inside the turn; single chats reload
    /// them from the rewind log after a restart.
    pub turn_files: std::collections::HashMap<uuid::Uuid, crate::chat::turn_files::TurnChanges>,
    /// Rewind bookkeeping: finished turns and the dialog's inputs.
    pub rewind: RewindState,
    /// Model and thinking effort the last message went out with; a different choice now costs
    /// the next message its prompt cache.
    pub sent_model: String,
    pub sent_effort: xade_core::Effort,
    /// Whether another process shares or has changed this live session's transcript.
    pub sync: running::SessionSync,
    /// `#` file autocomplete of the composer.
    pub mention: crate::chat::mention::MentionState,
    /// Why an attachment was refused, shown above the input until it expires or a send.
    pub attach_note: Option<(String, std::time::Instant)>,
    /// Pasted images still being saved; the composer shows a skeleton and holds Send.
    pub attaching: usize,
    /// The next composer frame focuses the text box with the cursor at the end (after a quote).
    pub focus_input: bool,
    /// What running subagents did this turn, in memory only (never stored); cleared when the turn ends.
    pub subagent_msgs: Vec<Message>,
    /// The chat area shows `subagent_msgs` instead of the main transcript.
    pub view_subagents: bool,
    /// The running turn's start and open tool calls, for its working line.
    pub activity: crate::ui::working::Activity,
    /// The session is moving to another provider.
    pub switching: Option<super::provider_switch::Switching>,
    /// What its provider still has to be told about earlier messages, sent with the next one.
    pub handoff: Option<xade_runtime::HandoffNote>,
    /// A fork of this session is being prepared; its fork button stays off until it ends.
    pub fork_preparing: bool,
    /// A diff review by this provider is running: the header shows it and offers to stop it.
    pub review_running: Option<ProviderId>,
    /// The running review was stopped by the user, so its end is not an error to show.
    pub review_cancelling: bool,
    /// A review button in the transcript was used; the window sends it.
    pub review_pick: Option<ProviderId>,
    /// Providers that can review this session, with their names; kept up to date by its window.
    pub reviewers: Vec<(ProviderId, &'static str)>,
    /// The names of every provider, available or not, for the author of a stored review.
    pub provider_names: Vec<(ProviderId, &'static str)>,
    /// The header title is being edited; holds the text so far.
    pub renaming: Option<String>,
    /// The user just sent a message: the conversation jumps to the bottom and sticks there.
    pub scroll_to_end: bool,
    /// A reviewed message the result card asked to scroll to.
    pub scroll_to_message: Option<uuid::Uuid>,
    /// What the transcript draws from `messages`, kept between frames.
    pub transcript: crate::chat::conversation::TranscriptCache,
    /// Heights of the transcript's rows, so only those on screen are drawn.
    pub row_heights: crate::ui::scroll_list::VirtualHeights,
}

/// A token-rate reading as the meters show it: live for two seconds after it arrived.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TokenRateReading {
    pub rate: f32,
    pub live: bool,
    pub remaining: std::time::Duration,
}

/// A turn's TTFT measurement: ticking from prompt dispatch until first output, or frozen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TtftState {
    Waiting(std::time::Instant),
    Done(f32),
}

/// A TTFT reading as the meters show it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TtftReading {
    pub secs: f32,
    pub waiting: bool,
}

pub struct DiffState {
    /// Empty for a merged review of several calls, which is never decided.
    pub tool_use_id: String,
    pub data: DiffData,
}

pub struct PendingPermission {
    pub request_id: String,
    pub tool_use_id: String,
    pub tool_name: String,
    pub input_json: String,
    /// A code-change tool whose diff opened in the modal.
    pub reviewable: bool,
    /// The model's question, answered in its own banner instead of Approve and Deny.
    pub question: Option<crate::chat::question::QuestionState>,
}

impl SessionVm {
    /// How long a token-rate reading stays live after it arrives.
    pub const TOKEN_RATE_LIVE: std::time::Duration = std::time::Duration::from_secs(2);

    /// The latest rate reading, live or held, at `now`.
    pub fn token_rate_state(&self, now: std::time::Instant) -> Option<TokenRateReading> {
        let (rate, at) = self.token_rate?;
        let Some(at) = at else {
            return Some(TokenRateReading {
                rate,
                live: false,
                remaining: std::time::Duration::ZERO,
            });
        };
        let age = now.saturating_duration_since(at);
        Some(TokenRateReading {
            rate,
            live: age < Self::TOKEN_RATE_LIVE,
            remaining: Self::TOKEN_RATE_LIVE.saturating_sub(age),
        })
    }

    /// The latest rate and how much longer it is live; `None` once held.
    pub fn live_rate(&self, now: std::time::Instant) -> Option<(f32, std::time::Duration)> {
        let r = self.token_rate_state(now)?;
        r.live.then_some((r.rate, r.remaining))
    }

    /// Holds the last rate dimmed and drops an unfinished TTFT wait, keeping a Done TTFT.
    pub fn hold_metrics_at_turn_end(&mut self) {
        if let Some((_, at)) = &mut self.token_rate {
            *at = None;
        }
        if matches!(self.ttft, Some(TtftState::Waiting(_))) {
            self.ttft = None;
        }
    }

    /// The current turn's TTFT, ticking while waiting for the first output.
    pub fn ttft_reading(&self, now: std::time::Instant) -> Option<TtftReading> {
        match self.ttft? {
            TtftState::Waiting(started) => Some(TtftReading {
                secs: now.saturating_duration_since(started).as_secs_f32(),
                waiting: true,
            }),
            TtftState::Done(secs) => Some(TtftReading {
                secs,
                waiting: false,
            }),
        }
    }

    /// The call's command went on in the background.
    pub fn background_started(&mut self, tool_use_id: String) {
        self.background_checks.insert(tool_use_id);
        self.result_cards = Default::default();
    }

    /// Records how a background command ended: on its result and its card.
    pub fn background_ended(&mut self, tool_use_id: &str, end: xade_core::TaskEnd) {
        self.background_checks.remove(tool_use_id);
        let Some(result) =
            self.messages.iter_mut().rev().find(|m| {
                m.role == Role::ToolResult && m.tool_use_id.as_deref() == Some(tool_use_id)
            })
        else {
            return;
        };
        xade_core::set_background_end(&mut result.tool_payload_json, end);
        self.result_cards = Default::default();
    }

    /// The provider process is gone, and its background commands with it.
    pub fn stop_background(&mut self) {
        if !self.background_checks.is_empty() {
            self.background_checks.clear();
            self.result_cards = Default::default();
        }
        self.clear_prints();
    }

    /// Stops the check tree prints still running for the turn.
    pub fn clear_prints(&mut self) {
        for (_, handle) in self.prints.drain() {
            handle.abort();
        }
    }

    /// The status dot's state: background agents keep it streaming while the turn is idle.
    pub fn shown_status(&self) -> SessionStatus {
        if self.status == SessionStatus::Idle && self.background > 0 {
            SessionStatus::Streaming
        } else {
            self.status.clone()
        }
    }

    /// Whether anything is actively running in this session (turn, startup, background agents,
    /// checks, diff review, or fork preparation).
    pub fn is_active(&self) -> bool {
        matches!(
            self.status,
            SessionStatus::Streaming | SessionStatus::Starting
        ) || self.background > 0
            || !self.background_checks.is_empty()
            || self.review_running.is_some()
            || self.fork_preparing
    }

    /// The path the tool call `tool_use_id` named (a file, or a folder for a search), when it
    /// lies inside the session's folder.
    pub fn touched_path(&self, tool_use_id: &str) -> Option<PathBuf> {
        let call =
            self.messages.iter().rev().find(|m| {
                m.role == Role::ToolCall && m.tool_use_id.as_deref() == Some(tool_use_id)
            })?;
        let input: serde_json::Value =
            serde_json::from_str(call.tool_payload_json.as_deref()?).ok()?;
        let named = ["file_path", "path", "Path", "notebook_path", "target_file"]
            .into_iter()
            .find_map(|k| input.get(k)?.as_str())?;
        let named = Path::new(named);
        let abs = if named.is_absolute() {
            named.to_path_buf()
        } else {
            self.cwd.join(named)
        };
        let abs = crate::workspace::file_tree::normalize_lexical(&abs);
        abs.starts_with(&self.cwd).then_some(abs)
    }

    pub fn open_diff(&mut self, tool_use_id: &str) {
        self.diff = self.diff_of(tool_use_id).map(|data| DiffState {
            tool_use_id: tool_use_id.to_string(),
            data,
        });
    }

    /// Whether this session changed a file: a code-change tool call, or a turn whose working tree
    /// differs after it (which also sees Bash edits).
    pub fn has_session_changes(&self) -> bool {
        self.turn_files.values().any(|c| !c.files.is_empty())
            || self.messages.iter().any(|m| {
                m.role == xade_core::Role::ToolCall
                    && m.tool_name
                        .as_deref()
                        .is_some_and(crate::workspace::diff::model::is_code_change)
            })
    }

    /// Opens one read-only modal over several finished calls to the same file.
    pub fn open_changes(&mut self, tool_use_ids: &[String]) {
        let parts = tool_use_ids.iter().filter_map(|id| self.diff_of(id));
        self.diff = DiffData::merge(parts.collect()).map(|data| DiffState {
            tool_use_id: String::new(),
            data,
        });
    }

    /// Opens one read-only modal for file `index` of the turn that ended with message `anchor`.
    pub fn open_turn_file(&mut self, anchor: uuid::Uuid, index: usize) {
        let Some(f) = self
            .turn_files
            .get(&anchor)
            .and_then(|c| c.files.get(index))
        else {
            return;
        };
        self.diff = Some(DiffState {
            tool_use_id: String::new(),
            data: DiffData::from_texts(&f.path, &f.old, &f.new),
        });
    }

    fn diff_of(&self, tool_use_id: &str) -> Option<DiffData> {
        let find = |role: Role| {
            self.messages
                .iter()
                .find(|m| m.role == role && m.tool_use_id.as_deref() == Some(tool_use_id))
        };
        let (Some(call), result) = (find(Role::ToolCall), find(Role::ToolResult)) else {
            return None;
        };
        DiffData::build(
            call.tool_name.as_deref().unwrap_or_default(),
            call.tool_payload_json.as_deref().unwrap_or_default(),
            result.and_then(|r| r.tool_payload_json.as_deref()),
            &self.cwd,
        )
    }
}

/// A session whose child is alive (or starting); an errored one has none.
pub(super) fn live_status(status: &SessionStatus) -> bool {
    !matches!(status, SessionStatus::Error(_))
}

/// Builds a message for local display (not persisted here; the session actor owns writes).
pub(crate) fn new_message(
    vm: &SessionVm,
    role: Role,
    text: String,
    tool_use_id: Option<String>,
) -> Message {
    new_message_at(vm, role, text, tool_use_id, OffsetDateTime::now_utc())
}

pub(crate) fn new_message_at(
    vm: &SessionVm,
    role: Role,
    text: String,
    tool_use_id: Option<String>,
    created_at: OffsetDateTime,
) -> Message {
    Message {
        id: uuid::Uuid::new_v4(),
        session_id: vm.session.id,
        seq: vm.messages.last().map_or(1, |m| m.seq + 1),
        role,
        content_text: text,
        thinking_text: None,
        tool_name: None,
        tool_use_id,
        tool_payload_json: None,
        is_error: false,
        created_at,
        provider_id: None,
        sender_handle: None,
        starts_turn: false,
    }
}

/// A prompt went out with the current model and effort, so changing them is no longer pending.
pub(super) fn mark_sent(vm: &mut SessionVm) {
    vm.sent_model.clone_from(&vm.session.model_id);
    vm.sent_effort = vm.session.effort;
}

/// Moves in-flight streaming text into `vm.messages` before a steered user prompt so the older
/// assistant text stays above the new Steering bubble instead of rendering below it.
pub(super) fn flush_live_before_steer(vm: &mut SessionVm) {
    if vm.live_text.is_empty() {
        return;
    }
    let text = std::mem::take(&mut vm.live_text);
    vm.thinking_tokens = None;
    vm.status_text = None;
    let mut m = new_message(vm, Role::Assistant, text, None);
    m.starts_turn = std::mem::take(&mut vm.pending_turn_start);
    vm.pre_steer_assistant.push_back(m.id);
    vm.messages.push(m);
}

/// Appends the user's prompt to the local transcript.
pub fn push_user_message(
    vm: &mut SessionVm,
    text: String,
    delivery: Option<Delivery>,
) -> uuid::Uuid {
    if delivery != Some(Delivery::Steered) {
        vm.pending_turn_start = false;
    }
    // The runtime titles the stored row the same way; this keeps the window in step.
    if vm.session.title.is_empty() {
        vm.session.title = xade_core::Session::derive_title(&text);
    }
    flush_live_before_steer(vm);
    // A new prompt ends the fade of what a rewind erased.
    if vm.rewind.fading.is_active() {
        vm.rewind.fading.clear();
        vm.finish_fade();
    }
    // A steered prompt joins the running turn, which keeps the model and effort it started with.
    if delivery != Some(Delivery::Steered) {
        mark_sent(vm);
    }
    vm.local_check_error = None;
    let mut m = new_message(vm, Role::User, text, None);
    m.tool_name = delivery.map(|d| d.tag().to_string());
    let id = m.id;
    // A steered prompt joins the running turn, which the first prompt started.
    if delivery != Some(Delivery::Steered) {
        vm.rewind.turn_prompt = Some(id);
    }
    vm.messages.push(m);
    id
}
