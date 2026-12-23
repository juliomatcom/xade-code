//! Rewind: putting a session back to just before one of its messages. The files the later turns
//! changed are restored from what each turn recorded (`chat::turn_files`), then the runtime
//! erases the messages and the provider's copy of them. The turn records are kept on disk
//! (`chat::rewind_store`), so rewinding still works after a restart.

use super::*;
use crate::chat::rewind_store::{MessageRef, RewindStore, StoredTurn};
use crate::chat::turn_files::{apply_rewind, RewindPlan, RewindReport, TurnChanges};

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

/// The longest a queued prompt waits for the ended turn's comparison before going out anyway.
const COMPARE_WAIT: Duration = Duration::from_secs(10);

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
        let snap = tokio::time::timeout(SNAPSHOT_WAIT, crate::chat::turn_files::snapshot(&dir));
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
pub fn finish_turn(vm: &mut SessionVm, rt: &Handle, bridge: &Bridge, store: &Arc<RewindStore>) {
    vm.turn_snapshotting = false;
    let prompt_id = vm.rewind.turn_prompt.take();
    let base = vm.turn_base.take();
    let anchor = vm.messages.last().map(|m| m.id);
    let end_seq = vm.messages.iter().map(|m| m.seq).max().unwrap_or(0);
    let store = store.clone();
    match (base, anchor) {
        (Some(base), Some(anchor)) => {
            vm.rewind.settling = true;
            let (dir, bridge, session) = (vm.cwd.clone(), bridge.clone(), vm.session.id);
            rt.spawn(async move {
                // A comparison that panics or hangs must not strand the queued prompts waiting
                // on it: the turn is logged as untracked and they go out without a base.
                let job =
                    tokio::spawn(async move { crate::chat::turn_files::since(&base, &dir).await });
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
                bridge.send(UiMsg::TurnFiles {
                    session,
                    anchor,
                    changes,
                    stored,
                    next_base,
                });
            });
        }
        _ if prompt_id.is_some() => {
            let gap = StoredTurn::gap(prompt_id, end_seq);
            let session = vm.session.id;
            let saved = gap.clone();
            rt.spawn_blocking(move || store.append(session, &saved));
            vm.rewind.log.push(gap);
        }
        _ => {}
    }
}

/// Keeps the turn's own files: git's list, except where git cannot say whose a file is. Those
/// (another session worked in the repo during the turn, or the file changed only through
/// commits, which a pull also brings) stay only when the session's own calls name them. The
/// rewind store keeps the full list; only what is shown, and what a review is scoped to, is
/// narrowed.
pub fn keep_own_files(vm: &SessionVm, anchor: uuid::Uuid, changes: &mut TurnChanges) {
    let Some(end) = vm.messages.iter().position(|m| m.id == anchor) else {
        return;
    };
    let start = changes
        .prompt_id
        .and_then(|id| vm.messages[..=end].iter().position(|m| m.id == id))
        .or_else(|| {
            vm.messages[..=end]
                .iter()
                .rposition(|m| m.role == xade_core::Role::User)
        })
        .unwrap_or(0);
    let paths: Vec<std::path::PathBuf> = changes.files.iter().map(|f| f.path.clone()).collect();
    let mut own =
        xade_runtime::named_by_calls(&vm.messages[start..=end], &vm.cwd, &paths).into_iter();
    let shared = vm.turn_shared;
    changes
        .files
        .retain(|f| own.next().unwrap_or(false) || !(shared || f.committed));
}

/// Session `id` is about to stream: when its turn starts, marks it and the other running turns in
/// the same repo as shared. A new turn forgets what the one before it shared. `windowless` says a
/// run without a window works somewhere: every running turn then counts as shared.
pub fn note_shared_turns(
    sessions: &mut std::collections::HashMap<SessionId, SessionVm>,
    id: SessionId,
    windowless: bool,
) {
    let running = |vm: &SessionVm| {
        matches!(
            vm.status,
            SessionStatus::Streaming | SessionStatus::NeedsApproval
        )
    };
    if windowless {
        for vm in sessions.values_mut().filter(|vm| running(vm)) {
            vm.turn_shared = true;
        }
    }
    if sessions.get(&id).is_none_or(running) {
        return;
    }
    // A turn whose comparison still runs can yet pick up the new turn's edits.
    let working = |vm: &SessionVm| running(vm) || vm.rewind.settling;
    let Some(root) = sessions
        .get(&id)
        .and_then(|vm| xade_runtime::git::repo_root(&vm.cwd))
    else {
        return;
    };
    let mut shared = windowless;
    for (other, vm) in sessions.iter_mut() {
        if *other != id
            && working(vm)
            && xade_runtime::git::repo_root(&vm.cwd).as_ref() == Some(&root)
        {
            vm.turn_shared = true;
            shared = true;
        }
    }
    if let Some(vm) = sessions.get_mut(&id) {
        vm.turn_shared = shared;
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
            vm.turn_base = Some(base);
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
    /// back. Only single sessions started in Xade Code have one.
    pub(super) fn load_rewind_log(&self, id: SessionId) {
        let Some(vm) = self.sessions.get(&id) else {
            return;
        };
        if vm.session.origin != xade_core::SessionOrigin::Xade
            || vm.session.multi_session_id.is_some()
        {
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
            bridge.send(UiMsg::RewindLogLoaded { session: id, log });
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
    pub(super) fn on_rewind_log_loaded(&mut self, id: SessionId, mut log: Vec<StoredTurn>) {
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
        vm.session.provider_session_id = None;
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
