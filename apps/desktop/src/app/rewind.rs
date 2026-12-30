//! Rewind: putting a session back to just before one of its messages. The files the later turns
//! changed are restored from what each turn recorded (`chat::turn_files`), then the runtime
//! erases the messages and the provider's copy of them. The turn records are kept on disk
//! (`chat::rewind_store`), so rewinding still works after a restart.

use super::*;
use crate::chat::rewind_store::{MessageRef, RewindStore, StoredTurn};
use crate::chat::turn_files::{apply_rewind, RewindPlan, RewindReport, Snapshot, TurnChanges};

/// Rewind bookkeeping of one session.
#[derive(Default)]
pub struct RewindState {
    /// The finished turns, oldest first, ones that changed nothing too: hashes, no file text.
    pub log: Vec<StoredTurn>,
    /// The message that started the running turn.
    pub turn_prompt: Option<uuid::Uuid>,
    /// A send is waiting for the snapshot taken before it: later sends queue behind it.
    pub sending: bool,
    /// The rewind button of this message was clicked; the app opens the dialog.
    pub clicked: Option<uuid::Uuid>,
    /// A rewind is being planned, applied or erased.
    pub busy: bool,
    /// The turn that just ended is still being compared with its snapshot; a queued message
    /// waits for that, and starts from the snapshot it took.
    pub settling: bool,
    /// The last messages a rewind erased, fading out; copies for display only.
    pub fading: crate::ui::fade_out::FadeOut<Message>,
    /// The messages a rewind erased whose cached drawings are dropped once they have faded.
    pub erased_ids: HashSet<uuid::Uuid>,
}

/// How many erased messages fade on screen: the rest are above the fold.
const GHOSTS: usize = 6;

impl SessionVm {
    /// The erased messages are gone from the screen: drops what was cached for them and lands on
    /// the end of what is left.
    pub fn finish_fade(&mut self) {
        let ids = std::mem::take(&mut self.rewind.erased_ids);
        self.rich_blocks.forget(&ids);
        self.path_links.forget(&ids);
        self.scroll_to_end = true;
    }

    /// The user messages that can be rewound to: those of tracked turns, while the session is
    /// idle and Xade Code's own.
    pub fn rewindable(&self) -> HashSet<uuid::Uuid> {
        let idle = self.status == SessionStatus::Idle && !self.rewind.busy && !self.rewind.sending;
        if !idle
            || self.session.origin != xade_core::SessionOrigin::Xade
            || self.session.multi_session_id.is_some()
        {
            return HashSet::new();
        }
        // Past the last turn with no record of its edits, rewinding would erase a turn's
        // messages and leave its edits in the files.
        let from = self
            .rewind
            .log
            .iter()
            .rposition(|t| t.untracked)
            .map_or(0, |gap| gap + 1);
        self.rewind.log[from..]
            .iter()
            .filter_map(|t| t.prompt_id)
            .collect()
    }
}

/// What sends need to take the working tree's snapshot before a turn starts.
pub struct PreSnap {
    pub rt: Handle,
    pub bridge: Bridge,
}

/// The longest a prompt waits for its snapshot. A slower one is dropped and the turn takes its
/// own once it starts, so a big repo never delays a send noticeably.
const SNAPSHOT_WAIT: Duration = Duration::from_millis(300);

static SNAPSHOT_WAIT_OVERRIDE: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();

/// Replaces `SNAPSHOT_WAIT` for this process (tests): a model that answers at once ends its turn
/// before the later snapshot, so on a slow machine the turn could never be rewound.
pub fn set_snapshot_wait(wait: Duration) {
    let _ = SNAPSHOT_WAIT_OVERRIDE.set(wait);
}

/// The longest a queued prompt waits for the ended turn's comparison before going out anyway.
const COMPARE_WAIT: Duration = Duration::from_secs(10);

/// The longest quitting spends comparing and recording running turns.
const QUIT_SAVE_LIMIT: Duration = Duration::from_secs(2);

/// Sends `cmd` once the working tree has been snapshotted, so a fast edit cannot beat the
/// snapshot; while it waits, the session reads as busy.
pub fn send_after_snapshot(
    pre: &PreSnap,
    cmd_tx: &UnboundedSender<ManagerCmd>,
    vm: &mut SessionVm,
    cmd: ManagerCmd,
) {
    vm.rewind.sending = true;
    let (dir, bridge, cmd_tx, session) = (
        vm.cwd.clone(),
        pre.bridge.clone(),
        cmd_tx.clone(),
        vm.session.id,
    );
    pre.rt.spawn(async move {
        let wait = *SNAPSHOT_WAIT_OVERRIDE.get().unwrap_or(&SNAPSHOT_WAIT);
        let snap = tokio::time::timeout(wait, crate::chat::turn_files::snapshot(&dir));
        if let Ok(base) = snap.await {
            bridge.send(UiMsg::TurnBase {
                session,
                base,
                before_send: true,
            });
        }
        let _ = cmd_tx.send(cmd);
    });
}

/// A turn ended (finished, failed or stopped): compares the tree with the snapshot its start took,
/// and answers with `UiMsg::TurnFiles`. Without a snapshot the turn is logged as untracked.
pub fn finish_turn(
    vm: &mut SessionVm,
    rt: &Handle,
    bridge: &Bridge,
    store: &Arc<RewindStore>,
    recorder: crate::remote::TurnRecorder,
) {
    vm.turn_snapshotting = false;
    let prompt_id = vm.rewind.turn_prompt.take();
    let base = vm.turn_base.take();
    let anchor = vm.messages.last().map(|m| m.id);
    let end_seq = vm.messages.iter().map(|m| m.seq).max().unwrap_or(0);
    let turn_clean = vm.turn_clean;
    let turn_check_state = vm.turn_check_state.clone();
    let store = store.clone();
    match (base, anchor) {
        (Some(base), Some(anchor)) => {
            vm.rewind.settling = true;
            let (dir, bridge, session) = (vm.cwd.clone(), bridge.clone(), vm.session.id);
            rt.spawn(async move {
                // A comparison that panics or hangs must not strand the queued prompts waiting
                // on it: the turn is logged as untracked and they go out without a base.
                let job = tokio::spawn(async move {
                    crate::chat::turn_files::since_owned(&base, &dir, session).await
                });
                let done = tokio::time::timeout(COMPARE_WAIT, job).await;
                let (files, next_base) = match done {
                    Ok(Ok(diff)) => (Some(diff.files), diff.next),
                    _ => (None, None),
                };
                // The record is on disk before the next turn can start from this message.
                let changes = TurnChanges {
                    prompt_id,
                    files: files.clone().unwrap_or_default(),
                    ..Default::default()
                };
                let stored = tokio::task::spawn_blocking(move || match files {
                    // A turn the app did not send that changed nothing leaves no trace.
                    Some(files) if prompt_id.is_none() && files.is_empty() => None,
                    // One it did not send that changed files: its edits are not recorded.
                    Some(_) if prompt_id.is_none() => {
                        let gap = StoredTurn::gap(None, end_seq);
                        store.append(session, &gap);
                        Some(gap)
                    }
                    Some(files) => Some(store.record_turn(session, prompt_id, end_seq, &files)),
                    None => {
                        let gap = StoredTurn::gap(prompt_id, end_seq);
                        store.append(session, &gap);
                        Some(gap)
                    }
                })
                .await
                .unwrap_or_else(|_| Some(StoredTurn::gap(prompt_id, end_seq)));
                recorder.send(session, prompt_id);
                bridge.send(UiMsg::TurnFiles {
                    session,
                    anchor,
                    changes,
                    stored,
                    next_base,
                    turn_clean,
                    turn_check_state,
                });
            });
        }
        _ if prompt_id.is_some() => {
            let gap = StoredTurn::gap(prompt_id, end_seq);
            let session = vm.session.id;
            let saved = gap.clone();
            rt.spawn_blocking(move || {
                store.append(session, &saved);
                recorder.send(session, prompt_id);
            });
            vm.rewind.log.push(gap);
        }
        _ => {}
    }
}

/// A running turn whose starting snapshot the window holds when the app quits.
pub(super) struct QuitTurn {
    pub(super) session: SessionId,
    pub(super) cwd: PathBuf,
    pub(super) prompt_id: uuid::Uuid,
    pub(super) end_seq: i64,
    pub(super) base: Arc<Snapshot>,
    /// Single chats record a gap when the comparison fails or times out, and an empty turn when
    /// it finds nothing; members need neither.
    pub(super) single: bool,
}

impl App {
    /// Collects the running turns that can be recorded at quit, before the sessions stop.
    pub(super) fn take_quit_turns(&mut self) -> Vec<QuitTurn> {
        let mut turns = Vec::new();
        for (&session, vm) in self.sessions.iter_mut() {
            let base = vm.turn_base.take();
            let selected = vm.rewind.turn_prompt.take();
            let member = vm.session.multi_session_id.is_some();
            let prompt_id = if member {
                vm.messages
                    .iter()
                    .rev()
                    .find(|m| crate::chat::conversation::starts_turn(m))
                    .map(|m| m.id)
            } else {
                selected
            };
            let (Some(base), Some(prompt_id)) = (base, prompt_id) else {
                continue;
            };
            turns.push(QuitTurn {
                session,
                cwd: vm.cwd.clone(),
                prompt_id,
                end_seq: vm.messages.iter().map(|m| m.seq).max().unwrap_or(0),
                base,
                single: !member,
            });
        }
        turns
    }
}

/// Compares and records the turns that were running when the app quit.
pub(super) async fn save_quit_turns(turns: Vec<QuitTurn>, store: Arc<RewindStore>) {
    save_quit_turns_within(turns, store, QUIT_SAVE_LIMIT).await;
}

pub(super) async fn save_quit_turns_within(
    turns: Vec<QuitTurn>,
    store: Arc<RewindStore>,
    limit: Duration,
) {
    if turns.is_empty() {
        return;
    }
    let deadline = tokio::time::Instant::now() + limit;
    let mut set = tokio::task::JoinSet::new();
    for (i, job) in turns.iter().enumerate() {
        let (base, cwd, session) = (job.base.clone(), job.cwd.clone(), job.session);
        set.spawn(async move {
            let diff = crate::chat::turn_files::since_owned(&base, &cwd, session).await;
            (i, diff.files)
        });
    }
    let mut diffs: Vec<Option<Vec<crate::chat::turn_files::TurnFile>>> =
        (0..turns.len()).map(|_| None).collect();
    while !set.is_empty() {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            break;
        }
        match tokio::time::timeout(left, set.join_next()).await {
            Ok(Some(Ok((i, files)))) => diffs[i] = Some(files),
            Ok(Some(Err(_))) => {}
            Ok(None) => break,
            Err(_) => break,
        }
    }
    set.abort_all();
    let mut writes = Vec::new();
    let mut gaps = Vec::new();
    for (i, diff) in diffs.into_iter().enumerate() {
        let job = &turns[i];
        match diff {
            Some(files) if !files.is_empty() || job.single => {
                writes.push((job.session, Some(job.prompt_id), job.end_seq, files));
            }
            Some(_) => {}
            None if job.single => {
                gaps.push((
                    job.session,
                    StoredTurn::gap(Some(job.prompt_id), job.end_seq),
                ));
            }
            None => {}
        }
    }
    if !writes.is_empty() {
        let store = store.clone();
        let record = tokio::task::spawn_blocking(move || {
            for (session, prompt_id, end_seq, files) in writes {
                store.record_turn(session, prompt_id, end_seq, &files);
            }
        });
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if !left.is_zero() {
            let _ = tokio::time::timeout(left, record).await;
        }
    }
    if !gaps.is_empty() {
        let store = store.clone();
        let _ = tokio::task::spawn_blocking(move || {
            for (session, gap) in gaps {
                store.append(session, &gap);
            }
        })
        .await;
    }
}

/// Sends the oldest queued message as a turn of its own. `base` is the snapshot the previous
/// turn ended with, if there is one: it is this turn's start too, so nothing is taken twice.
pub fn send_queued(
    vm: &mut SessionVm,
    base: Option<crate::chat::turn_files::Snapshot>,
    (rt, bridge, cmd_tx): (&Handle, &Bridge, &UnboundedSender<ManagerCmd>),
    context: Option<String>,
) {
    let Some(text) = vm.queued.pop_front() else {
        return;
    };
    let delivery = Some(Delivery::Queued);
    let message_id = push_user_message(vm, text.clone(), delivery);
    vm.error = None;
    let cmd = ManagerCmd::Send {
        message_id: Some(message_id),
        session_id: vm.session.id,
        text,
        delivery,
        context,
    };
    match base {
        Some(base) => {
            vm.turn_base = Some(Arc::new(base));
            vm.turn_snapshotting = true;
            let _ = cmd_tx.send(cmd);
        }
        None => {
            let pre = PreSnap {
                rt: rt.clone(),
                bridge: bridge.clone(),
            };
            send_after_snapshot(&pre, cmd_tx, vm, cmd);
        }
    }
}

/// The dialog's content: what rewinding to `message_id` would do.
pub struct PendingRewind {
    pub session: SessionId,
    pub message_id: uuid::Uuid,
    /// The user messages erased.
    pub erased: usize,
    pub plan: RewindPlan,
    /// The plan changed after the user first saw it.
    pub replanned: bool,
}

impl App {
    /// Starts the rewinds whose button was clicked this frame.
    pub(crate) fn start_clicked_rewinds(&mut self) {
        let clicked: Vec<(SessionId, uuid::Uuid)> = self
            .sessions
            .iter_mut()
            .filter_map(|(id, vm)| vm.rewind.clicked.take().map(|m| (*id, m)))
            .collect();
        for (id, message_id) in clicked {
            self.start_rewind(id, message_id);
        }
    }

    fn start_rewind(&mut self, id: SessionId, message_id: uuid::Uuid) {
        let Some(vm) = self.sessions.get_mut(&id) else {
            return;
        };
        if !vm.rewindable().contains(&message_id) || self.pending_rewind.is_some() {
            return;
        }
        let Some((turns, erased)) = turns_from(vm, message_id) else {
            return;
        };
        vm.rewind.busy = true;
        let (bridge, store) = (self.bridge.clone(), self.rewind_store.clone());
        self.rt.spawn(async move {
            let plan = tokio::task::spawn_blocking(move || {
                let refs: Vec<&StoredTurn> = turns.iter().rev().collect();
                store.plan(id, &refs)
            })
            .await
            .unwrap_or_default();
            bridge.send(UiMsg::RewindPlanned {
                session: id,
                message_id,
                erased,
                plan,
                replanned: false,
            });
        });
    }

    /// Reads a reopened session's turn log off the UI thread; `UiMsg::RewindLogLoaded` brings it
    /// back. Only single sessions and team members started in Xade Code have one.
    pub(super) fn load_rewind_log(&self, id: SessionId) {
        let Some(vm) = self.sessions.get(&id) else {
            return;
        };
        if vm.session.origin != xade_core::SessionOrigin::Xade {
            return;
        }
        let refs: Vec<MessageRef> = vm
            .messages
            .iter()
            .map(|m| MessageRef {
                id: m.id,
                seq: m.seq,
                is_user: m.role == Role::User,
            })
            .collect();
        let (store, bridge) = (self.rewind_store.clone(), self.bridge.clone());
        self.rt.spawn_blocking(move || {
            let log = store.open_session(id, &refs);
            let turn_files = store.turn_changes(id, &log);
            bridge.send(UiMsg::RewindLogLoaded {
                session: id,
                log,
                turn_files,
            });
        });
    }

    /// Removes the folders of sessions that no longer exist (deleted while a removal failed, or
    /// by other means), once at start.
    pub(crate) fn sweep_rewind_orphans(&self) {
        let (store, reader) = (self.rewind_store.clone(), self.reader.clone());
        self.rt.spawn(async move {
            let ids = {
                let store = store.clone();
                tokio::task::spawn_blocking(move || store.ids())
                    .await
                    .unwrap_or_default()
            };
            for id in ids {
                if matches!(
                    reader.load_session(id).await,
                    Err(xade_store::StoreError::NotFound)
                ) {
                    let store = store.clone();
                    let _ = tokio::task::spawn_blocking(move || store.delete(id)).await;
                }
            }
        });
    }

    /// The saved log arrived: it goes underneath the turns this run already recorded.
    pub(super) fn on_rewind_log_loaded(
        &mut self,
        id: SessionId,
        mut log: Vec<StoredTurn>,
        turn_files: Vec<(uuid::Uuid, TurnChanges)>,
    ) {
        let Some(vm) = self.sessions.get_mut(&id) else {
            return;
        };
        let ids: HashSet<uuid::Uuid> = vm.messages.iter().map(|m| m.id).collect();
        for turn in std::mem::take(&mut vm.rewind.log) {
            let known = log.iter().any(|t| match turn.prompt_id {
                Some(p) => t.prompt_id == Some(p),
                None => t.prompt_id.is_none() && t.end_seq == turn.end_seq,
            });
            if !known && turn.prompt_id.is_none_or(|p| ids.contains(&p)) {
                log.push(turn);
            }
        }
        vm.rewind.log = log;
        let live: HashSet<uuid::Uuid> = vm
            .turn_files
            .values()
            .filter_map(|changes| changes.prompt_id)
            .collect();
        for (prompt_id, changes) in turn_files {
            if !live.contains(&prompt_id) {
                vm.turn_files.insert(prompt_id, changes);
            }
        }
    }

    pub(super) fn on_rewind_planned(&mut self, pending: PendingRewind) {
        if let Some(vm) = self.sessions.get_mut(&pending.session) {
            vm.rewind.busy = false;
            self.pending_rewind = Some(pending);
        }
    }

    pub(crate) fn cancel_rewind(&mut self) {
        self.pending_rewind = None;
    }

    /// Confirmed: plans again from the disk as it is now. If that finds files changed by
    /// something else that the dialog did not list, the dialog is shown again; otherwise the
    /// files are restored.
    pub(crate) fn confirm_rewind(&mut self) {
        let Some(pending) = self.pending_rewind.take() else {
            return;
        };
        let Some(vm) = self.sessions.get_mut(&pending.session) else {
            return;
        };
        // A turn may have started while the dialog was open.
        if !vm.rewindable().contains(&pending.message_id) {
            return;
        }
        let Some((turns, erased)) = turns_from(vm, pending.message_id) else {
            return;
        };
        vm.rewind.busy = true;
        let (bridge, id, message_id) = (self.bridge.clone(), pending.session, pending.message_id);
        let store = self.rewind_store.clone();
        let shown: HashSet<PathBuf> = pending
            .plan
            .external_edits()
            .into_iter()
            .map(Path::to_path_buf)
            .collect();
        self.rt.spawn(async move {
            let done = tokio::task::spawn_blocking(move || {
                let refs: Vec<&StoredTurn> = turns.iter().rev().collect();
                let fresh = store.plan(id, &refs);
                if fresh.external_edits().iter().any(|p| !shown.contains(*p)) {
                    return Err(fresh);
                }
                Ok(apply_rewind(&fresh))
            })
            .await;
            match done {
                Ok(Ok(report)) => bridge.send(UiMsg::RewindApplied {
                    session: id,
                    message_id,
                    report,
                }),
                Ok(Err(plan)) => bridge.send(UiMsg::RewindPlanned {
                    session: id,
                    message_id,
                    erased,
                    plan,
                    replanned: true,
                }),
                Err(e) => bridge.send(UiMsg::RewindApplied {
                    session: id,
                    message_id,
                    report: RewindReport {
                        restored: Vec::new(),
                        failed: vec![(PathBuf::new(), e.to_string())],
                    },
                }),
            }
        });
    }

    /// The files are back: erase the chat, unless some could not be restored.
    pub(super) fn on_rewind_applied(
        &mut self,
        id: SessionId,
        message_id: uuid::Uuid,
        report: RewindReport,
    ) {
        let t = &crate::i18n::t().app;
        if !report.failed.is_empty() {
            if let Some(vm) = self.sessions.get_mut(&id) {
                vm.rewind.busy = false;
            }
            let failed = report
                .failed
                .iter()
                .map(|(p, e)| format!("{} ({e})", p.display()))
                .collect::<Vec<_>>()
                .join(", ");
            self.report(ErrorReport::new(
                t.rewind_title,
                (t.rewind_apply_failed)(report.restored.len(), &failed),
            ));
            return;
        }
        self.rewinding.insert(id);
        if let Some(vm) = self.sessions.get_mut(&id) {
            vm.cancel_local_check();
            vm.local_check_error = None;
        }
        let _ = self.cmd_tx.send(ManagerCmd::RewindSession {
            session_id: id,
            from_message_id: message_id,
        });
        if let Some(vm) = self.sessions.get(&id) {
            let dir = vm.cwd.clone();
            self.refresh_git(dir);
        }
    }

    pub(super) fn on_session_rewound(&mut self, id: SessionId, messages: Vec<Message>) {
        self.rewinding.remove(&id);
        let Some(vm) = self.sessions.get_mut(&id) else {
            return;
        };
        let kept: HashSet<uuid::Uuid> = messages.iter().map(|m| m.id).collect();
        let retained_models =
            crate::chat::conversation::retained_turn_models(&vm.messages, &kept, &vm.turn_models);
        // The last few user and assistant messages fade out; the view lands on the end after.
        let erased: Vec<&Message> = vm
            .messages
            .iter()
            .filter(|m| !kept.contains(&m.id))
            .collect();
        vm.rewind.erased_ids = erased.iter().map(|m| m.id).collect();
        let ghosts: Vec<Message> = erased
            .iter()
            .filter(|m| matches!(m.role, Role::User | Role::Assistant))
            .skip(
                erased
                    .iter()
                    .filter(|m| matches!(m.role, Role::User | Role::Assistant))
                    .count()
                    .saturating_sub(GHOSTS),
            )
            .map(|m| (*m).clone())
            .collect();
        let fades = !ghosts.is_empty();
        vm.rewind.fading.start(ghosts);
        vm.turn_files.retain(|anchor, _| kept.contains(anchor));
        let dropped_checks: Vec<uuid::Uuid> = vm
            .turn_checks
            .keys()
            .copied()
            .filter(|anchor| !kept.contains(anchor))
            .collect();
        for anchor in &dropped_checks {
            vm.turn_checks.remove(anchor);
        }
        if !dropped_checks.is_empty() {
            let _ = self.writer.send(WriteOp::DeleteTurnChecks {
                session_id: id,
                anchors: dropped_checks,
            });
        }
        // A turn the app did not send has no message of its own: it is erased with the messages
        // after it, so it stays only when it ended before the last kept one.
        let last_kept = messages.iter().map(|m| m.seq).max().unwrap_or(0);
        vm.rewind.log.retain(|t| match t.prompt_id {
            Some(p) => kept.contains(&p),
            None => t.end_seq <= last_kept,
        });
        let (store, session, log) = (self.rewind_store.clone(), id, vm.rewind.log.clone());
        self.rt.spawn_blocking(move || store.rewrite(session, &log));
        vm.rewind.busy = false;
        vm.rewind.turn_prompt = None;
        if messages.is_empty() {
            vm.sent_model.clear();
        }
        vm.cancel_local_check();
        vm.local_check_runs.clear();
        vm.local_check_error = None;
        vm.turn_models = retained_models;
        vm.result_cards = Default::default();
        vm.session.provider_session_id = None;
        vm.handoff = None;
        vm.has_tree_print = messages.iter().any(|m| {
            m.role == Role::ToolResult
                && xade_core::tree_print(m.tool_payload_json.as_deref()).is_some()
        }) || vm.turn_checks.values().any(|run| run.tree_print.is_some());
        vm.turn_clean = None;
        vm.turn_check_state = None;
        vm.check_state = xade_proof::CheckState::replay(&messages, vm.session.provider_id, &vm.cwd);
        vm.messages = messages;
        vm.changes = Default::default();
        vm.pending_permission = None;
        vm.live_text.clear();
        vm.pre_steer_assistant.clear();
        vm.diff = None;
        vm.error = None;
        if !fades {
            vm.finish_fade();
        }
        let dir = vm.cwd.clone();
        self.refresh_git(dir);
        self.refresh_cards();
    }

    pub(super) fn on_rewind_failed(&mut self, id: SessionId, error: String) {
        self.rewinding.remove(&id);
        if let Some(vm) = self.sessions.get_mut(&id) {
            vm.rewind.busy = false;
        }
        let t = &crate::i18n::t().app;
        self.report(ErrorReport::new(
            t.rewind_title,
            (t.rewind_history_failed)(&error),
        ));
    }
}

/// The turns from the one `message_id` started to the latest, oldest first, and how many user
/// messages they cover.
fn turns_from(vm: &SessionVm, message_id: uuid::Uuid) -> Option<(Vec<StoredTurn>, usize)> {
    let at = vm
        .rewind
        .log
        .iter()
        .position(|t| t.prompt_id == Some(message_id))?;
    let erased = vm
        .messages
        .iter()
        .skip_while(|m| m.id != message_id)
        .filter(|m| m.role == Role::User)
        .count();
    Some((vm.rewind.log[at..].to_vec(), erased))
}
