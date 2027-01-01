//! The only write path: one std thread owns the write connection.

use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use time::OffsetDateTime;
use xade_core::{
    panic_message, Delivery, Effort, LocalCheckRun, Message, MultiSession, MultiSessionId,
    ProviderId, QuotaWindow, Role, ScheduleStatus, Session, SessionId, SessionOrigin, TaskEnd,
    TeamId, TeamMessage, TeamMessageKind, TeamStyle, TurnCheckRun, UsageTotals, Workspace,
    WorkspaceId, BACKGROUND_END_KEY, CHECK_BRANCH_KEY, TREE_PRINT_KEY,
};

use crate::schema::{self, fmt_ts, to_i64};
use crate::throwaway;
use crate::{BackupImportCounts, StoreBackup, StoreError};

const PREVIEW_CHARS: usize = 800;

/// Most operations coalesced into one writer transaction.
const BATCH_MAX: usize = 64;
/// Longest a batch keeps draining already-queued operations.
const BATCH_WINDOW: Duration = Duration::from_millis(5);

pub enum WriteOp {
    /// Insert, or update display name, last-opened time and `is_open` by `root_path`.
    UpsertWorkspace(Workspace),
    /// Sets `last_opened_at` to now and lists the workspace in the sidebar.
    TouchWorkspace(WorkspaceId),
    /// Removes the workspace from the sidebar; its sessions stay.
    CloseWorkspace(WorkspaceId),
    /// Stored as given, including `updated_at`.
    InsertSession(Session),
    /// `None` fields are left unchanged; `updated_at` is always set to now.
    UpdateSession {
        id: SessionId,
        title: Option<String>,
        provider_session_id: Option<String>,
        model_id: Option<String>,
        effort: Option<Effort>,
        auto_mode: Option<bool>,
        checks_enabled: Option<bool>,
        checks_announced: Option<bool>,
        instructed_session: Option<String>,
        preview_snippet: Option<String>,
        usage: Option<UsageTotals>,
    },
    InsertMessage(Message),
    /// Records on a stored tool result how its background task ended.
    SetBackgroundEnd {
        session_id: SessionId,
        tool_use_id: String,
        end: TaskEnd,
    },
    /// Records on a stored tool result the working-tree print of its passing check.
    SetTreePrint {
        session_id: SessionId,
        tool_use_id: String,
        print: String,
    },
    /// Records on a stored tool result the git branch of its check folder.
    SetCheckBranch {
        session_id: SessionId,
        tool_use_id: String,
        branch: String,
    },
    /// Upserts a local check rerun by `(session_id, command)`.
    SaveCheckRun(LocalCheckRun),
    /// Upserts an automatic complementary turn check by its anchor message id.
    SaveTurnCheck(TurnCheckRun),
    /// Removes turn checks by anchor message id (rewinds).
    DeleteTurnChecks {
        session_id: SessionId,
        anchors: Vec<uuid::Uuid>,
    },
    /// Erases a session's messages from `from_seq` on (a rewind), as if they were never sent: the
    /// search rows go with them (triggers), the preview follows the last message left, and the
    /// provider session id is cleared so the next send starts a fresh conversation from the
    /// remaining history. Parked conversations holding an erased message are forgotten. With
    /// nothing left, the model and effort sent are reset too. Local check runs are cleared with
    /// them.
    TruncateSessionMessages {
        session_id: SessionId,
        from_seq: i64,
    },
    /// Continues a Xade Code single session in another provider. Its conversation is parked, the
    /// one it left in `provider_id` earlier (if any) becomes current again, and what that one has
    /// not seen is recorded as a pending hand-off. Messages written so far name the provider being
    /// left. Nothing happens when the session already uses `provider_id`.
    SwitchProvider {
        session_id: SessionId,
        provider_id: ProviderId,
        model_id: String,
        effort: Effort,
    },
    /// The current conversation answered the hand-off: it knows every message.
    HandoffDelivered(SessionId),
    /// Gives up on the current conversation, which could not be resumed: the next one starts
    /// new and is handed the whole history.
    RestartConversation(SessionId),
    /// Records the model and effort a message was sent with.
    MarkSent {
        id: SessionId,
        model_id: String,
        effort: Effort,
    },
    /// Adds the turn's tokens, and what its cost (a running total) grew by; replaces the context
    /// figures and records the turn of a Xade Code session in `turn_usage`.
    ApplyTurnUsage {
        session_id: SessionId,
        turn: UsageTotals,
    },
    /// Keeps the last known window per kind.
    UpsertQuota(QuotaWindow),
    /// What the user picked for the next solo sessions.
    SaveSoloPick {
        provider: ProviderId,
        model_id: String,
        effort: Effort,
    },
    /// Idempotent import of a session from a provider's own history, in one transaction:
    /// upserts the workspace by `workspace_root` (`session.workspace_id` is ignored), then
    /// upserts the session by `(provider_id, provider_session_id)` with `session.origin` and
    /// replaces its messages. A session with `Xade Code` origin is never touched. On update the
    /// session id, effort, auto mode and cost are kept, and a zero context max keeps the old one.
    ImportSession {
        session: Session,
        messages: Vec<Message>,
        workspace_root: PathBuf,
    },
    /// A new session and all its messages in one transaction (a fork): either every row is
    /// stored or none. The workspace must exist; the preview comes from the last user or
    /// assistant message. Search rows come from the triggers.
    InsertSessionWithMessages {
        session: Session,
        messages: Vec<Message>,
    },
    /// Deletes imported (non-`Xade Code`) sessions whose workspace root is throwaway (see
    /// `throwaway::is_throwaway_dir`; messages and search rows go with them), then workspaces
    /// that are throwaway and hold no session. Replies with the counts.
    PruneThrowaway(mpsc::Sender<PruneCounts>),
    /// Deletes the session row; its messages and search rows go with it.
    DeleteSession(SessionId),
    /// Inserts a multi-session and all its member sessions in one transaction.
    InsertMultiSession {
        multi: MultiSession,
        members: Vec<Session>,
    },
    /// Inserts a multi-session, its member sessions, any seeded member messages, and seeded Team
    /// feed entries atomically (used when promoting a single session to a multi-session).
    InsertMultiSessionWithHistory {
        multi: MultiSession,
        members: Vec<(Session, Vec<Message>)>,
        team_messages: Vec<TeamMessage>,
    },
    /// Appends a user or broadcast message to the shared Team feed and updates preview/timestamp.
    InsertTeamMessage(TeamMessage),
    /// Updates how a Team feed message reached its members (e.g. `steered` after a manual steer).
    UpdateTeamMessageDelivery {
        id: uuid::Uuid,
        delivery: Delivery,
    },
    /// Updates a multi-session's title and timestamp.
    UpdateMultiSessionTitle {
        id: MultiSessionId,
        title: String,
    },
    /// Links a multi-session to a saved team, or unlinks it. Not activity: the order of
    /// multi-sessions stays.
    SetMultiTeamId {
        id: MultiSessionId,
        team_id: Option<TeamId>,
    },
    /// Replaces a one-off multi-session's inline instructions (cleared when saved as a team).
    SetMultiInstructions {
        id: MultiSessionId,
        instructions: Option<String>,
    },
    /// Hides or restores a multi-session in default listings without touching `updated_at`.
    SetMultiSessionArchived {
        id: MultiSessionId,
        archived: bool,
    },
    /// Deletes the multi-session; member sessions, messages, team_messages and search rows cascade.
    DeleteMultiSession(MultiSessionId),
    /// Merges a backup into the database in one transaction: either all of it lands or none.
    /// Nothing existing is changed except `is_open`, which an open backup workspace turns on.
    /// Workspaces match by root path; a session, multi-session or message already stored (by id,
    /// or a session by `(provider_id, provider_session_id)`) is skipped, so importing the same
    /// file twice adds nothing. A session whose multi-session was skipped is skipped with it.
    /// Replies once the transaction ends, with the counts or the reason it was rolled back.
    ImportBackup {
        backup: StoreBackup,
        reply: mpsc::Sender<Result<BackupImportCounts, String>>,
    },
    /// Records how a scheduled run's session is going or ended. Other statuses (`Missed`,
    /// `Skipped`) belong to no session and are ignored.
    SetSessionScheduleStatus {
        session_id: SessionId,
        status: ScheduleStatus,
    },
    /// Hides or restores a standalone session in default listings without touching `updated_at`.
    SetSessionArchived {
        id: SessionId,
        archived: bool,
    },
    /// Records when a Builder's worktree was last landed into the main folder.
    SetWorktreeLandedAt {
        session_id: SessionId,
        at: Option<OffsetDateTime>,
    },
    /// Crash recovery on startup: a session still `running` cannot be, so it becomes `failed`.
    FailStaleScheduledSessions,
    /// Replies once every earlier op has been applied.
    Flush(mpsc::Sender<()>),
    /// Panics the writer thread, to exercise its supervision. Debug builds only.
    #[cfg(debug_assertions)]
    Poison,
}

impl WriteOp {
    /// Whether this op may share one transaction with other queued ops.
    fn is_batchable(&self) -> bool {
        matches!(
            self,
            WriteOp::InsertMessage(_)
                | WriteOp::UpdateSession { .. }
                | WriteOp::SetBackgroundEnd { .. }
                | WriteOp::SetTreePrint { .. }
                | WriteOp::SetCheckBranch { .. }
                | WriteOp::SaveCheckRun(_)
                | WriteOp::SaveTurnCheck(_)
                | WriteOp::DeleteTurnChecks { .. }
                | WriteOp::HandoffDelivered(_)
                | WriteOp::MarkSent { .. }
                | WriteOp::ApplyTurnUsage { .. }
                | WriteOp::UpsertQuota(_)
                | WriteOp::SaveSoloPick { .. }
                | WriteOp::InsertTeamMessage(_)
                | WriteOp::UpdateTeamMessageDelivery { .. }
        )
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PruneCounts {
    pub sessions: u32,
    pub workspaces: u32,
}

/// Whether the writer thread is still running, shared by every handle.
#[derive(Default)]
struct Health {
    dead: AtomicBool,
    reported: AtomicBool,
    reason: Mutex<String>,
}

impl Health {
    fn mark_dead(&self, reason: String) {
        let mut r = self.reason.lock().unwrap_or_else(|e| e.into_inner());
        if r.is_empty() {
            *r = reason;
        }
        self.dead.store(true, Ordering::SeqCst);
    }
}

/// Cheap to clone; the writer thread exits when the last handle is dropped.
#[derive(Clone)]
pub struct WriterHandle {
    tx: mpsc::Sender<WriteOp>,
    health: Arc<Health>,
}

impl WriterHandle {
    /// False once the writer thread has stopped or panicked.
    pub fn is_alive(&self) -> bool {
        !self.health.dead.load(Ordering::SeqCst)
    }

    /// A failed send means the writer thread is gone; see [`WriterHandle::take_failure`].
    pub fn send(&self, op: WriteOp) -> Result<(), StoreError> {
        self.tx.send(op).map_err(|_| {
            self.health
                .mark_dead("the store writer channel is closed".into());
            StoreError::WriterClosed
        })
    }

    /// The reason the writer thread died, returned once; `None` while it runs or after it
    /// was reported.
    pub fn take_failure(&self) -> Option<String> {
        if !self.health.dead.load(Ordering::SeqCst)
            || self.health.reported.swap(true, Ordering::SeqCst)
        {
            return None;
        }
        Some(
            self.health
                .reason
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        )
    }

    /// Blocks until all previously sent ops are applied.
    pub fn flush(&self) -> Result<(), StoreError> {
        let (done_tx, done_rx) = mpsc::channel();
        self.send(WriteOp::Flush(done_tx))?;
        done_rx.recv().map_err(|_| StoreError::WriterClosed)
    }
}

pub struct StoreWriter;

impl StoreWriter {
    /// Opens the database (creating and migrating it) and starts the writer thread.
    pub fn spawn(path: &Path) -> Result<WriterHandle, StoreError> {
        let mut conn = schema::open_writer(path)?;
        let (tx, rx) = mpsc::channel::<WriteOp>();
        let health = Arc::new(Health::default());
        let thread_health = health.clone();
        // The JoinHandle is dropped on purpose: `Health` reports a panic or early exit.
        thread::Builder::new()
            .name("store-writer".into())
            .spawn(move || {
                let ran = catch_unwind(AssertUnwindSafe(|| {
                    let mut pending = None;
                    loop {
                        let op = match pending.take() {
                            Some(op) => op,
                            None => match rx.recv() {
                                Ok(op) => op,
                                Err(_) => break,
                            },
                        };
                        if op.is_batchable() {
                            let (batch, next) = collect_batch(op, &rx);
                            let ops = batch.len();
                            if let Err(e) = apply_batch(&mut conn, batch) {
                                tracing::error!(error = %e, ops, "store batch write failed");
                            }
                            pending = next;
                        } else {
                            match op {
                                WriteOp::Flush(done) => {
                                    let _ = done.send(());
                                }
                                op => {
                                    if let Err(e) = apply_single(&mut conn, op) {
                                        tracing::error!(error = %e, "store write failed");
                                    }
                                }
                            }
                        }
                    }
                }));
                if let Err(payload) = ran {
                    let msg = panic_message(&*payload);
                    tracing::error!(%msg, "store writer panicked");
                    thread_health.mark_dead(format!("the store writer panicked: {msg}"));
                } else {
                    thread_health.mark_dead("the store writer stopped".into());
                }
            })?;
        Ok(WriterHandle { tx, health })
    }
}

/// The first batchable op plus every batchable op already queued within the window, stopping at
/// the limit or the first non-batchable op (returned to run alone afterwards).
fn collect_batch(first: WriteOp, rx: &mpsc::Receiver<WriteOp>) -> (Vec<WriteOp>, Option<WriteOp>) {
    let start = Instant::now();
    let mut batch = vec![first];
    let mut pending = None;
    while batch.len() < BATCH_MAX && start.elapsed() < BATCH_WINDOW {
        match rx.try_recv() {
            Ok(op) if op.is_batchable() => batch.push(op),
            Ok(op) => {
                pending = Some(op);
                break;
            }
            Err(mpsc::TryRecvError::Empty | mpsc::TryRecvError::Disconnected) => break,
        }
    }
    (batch, pending)
}

fn apply_batch(conn: &mut Connection, batch: Vec<WriteOp>) -> rusqlite::Result<()> {
    let mut tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now = fmt_ts(OffsetDateTime::now_utc());
    for op in batch {
        let sp = tx.savepoint()?;
        match apply_in_tx(&sp, op, &now) {
            Ok(()) => sp.commit()?,
            Err(e) => tracing::error!(error = %e, "store write failed"),
        }
    }
    tx.commit()
}

fn apply_single(conn: &mut Connection, op: WriteOp) -> rusqlite::Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now = fmt_ts(OffsetDateTime::now_utc());
    match op {
        WriteOp::PruneThrowaway(reply) => {
            let counts = prune_throwaway(&tx)?;
            tx.commit()?;
            let _ = reply.send(counts);
            return Ok(());
        }
        WriteOp::ImportBackup { backup, reply } => {
            let outcome = import_backup(&tx, backup).and_then(|counts| {
                tx.commit()?;
                Ok(counts)
            });
            let _ = reply.send(outcome.map_err(|e| e.to_string()));
            return Ok(());
        }
        WriteOp::Flush(_) => {}
        #[cfg(debug_assertions)]
        WriteOp::Poison => panic!("forced store writer failure"),
        op => apply_in_tx(&tx, op, &now)?,
    }
    tx.commit()
}

fn apply_in_tx(conn: &Connection, op: WriteOp, now: &str) -> rusqlite::Result<()> {
    let tx = conn;
    match op {
        WriteOp::UpsertWorkspace(w) => {
            tx.execute(
                "INSERT INTO workspaces (id, root_path, display_name, last_opened_at, is_open)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(root_path) DO UPDATE SET
                    display_name = excluded.display_name,
                    last_opened_at = excluded.last_opened_at,
                    is_open = excluded.is_open",
                params![
                    w.id.0.to_string(),
                    w.root_path.to_string_lossy(),
                    w.display_name,
                    fmt_ts(w.last_opened_at),
                    w.is_open
                ],
            )?;
        }
        WriteOp::TouchWorkspace(id) => {
            tx.execute(
                "UPDATE workspaces SET last_opened_at = ?1, is_open = 1 WHERE id = ?2",
                params![now, id.0.to_string()],
            )?;
        }
        WriteOp::CloseWorkspace(id) => {
            tx.execute(
                "UPDATE workspaces SET is_open = 0 WHERE id = ?1",
                params![id.0.to_string()],
            )?;
        }
        WriteOp::InsertSession(s) => {
            if s.multi_session_id.is_some() {
                return Err(rusqlite::Error::InvalidParameterName(
                    "InsertSession cannot insert a multi-session member".into(),
                ));
            }
            insert_session(tx, &s, 0)?;
        }
        WriteOp::InsertSessionWithMessages {
            mut session,
            messages,
        } => {
            if session.multi_session_id.is_some() {
                return Err(rusqlite::Error::InvalidParameterName(
                    "InsertSessionWithMessages cannot insert a multi-session member".into(),
                ));
            }
            if let Some(m) = messages.iter().rev().find(|m| {
                matches!(m.role, Role::User | Role::Assistant) && !m.content_text.is_empty()
            }) {
                session.preview_snippet = tail_chars(&m.content_text, PREVIEW_CHARS);
            }
            insert_session(tx, &session, 0)?;
            insert_messages(tx, &session.id.0.to_string(), messages)?;
        }
        WriteOp::SwitchProvider {
            session_id,
            provider_id,
            model_id,
            effort,
        } => switch_provider(tx, session_id, provider_id, &model_id, effort, now)?,
        WriteOp::HandoffDelivered(id) => {
            tx.prepare_cached("UPDATE sessions SET handoff_after_seq = NULL WHERE id = ?1")?
                .execute([id.0.to_string()])?;
        }
        WriteOp::RestartConversation(id) => {
            let key = id.0.to_string();
            park_current(tx, &key, 0, last_seq(tx, &key)?, true)?;
            tx.execute(
                "UPDATE sessions SET provider_session_id = NULL, instructed_session = NULL,
                    checks_announced = 1, reported_cost_usd = 0, context_tokens_used = 0,
                    handoff_after_seq = 0
                 WHERE id = ?1",
                [key],
            )?;
        }
        WriteOp::MarkSent {
            id,
            model_id,
            effort,
        } => {
            tx.execute(
                "UPDATE sessions SET sent_model_id = ?2, sent_effort = ?3 WHERE id = ?1",
                params![id.0.to_string(), model_id, schema::effort_str(effort)],
            )?;
        }
        WriteOp::UpdateSession {
            id,
            title,
            provider_session_id,
            model_id,
            effort,
            auto_mode,
            checks_enabled,
            checks_announced,
            instructed_session,
            preview_snippet,
            usage,
        } => {
            let u = usage.as_ref();
            tx.prepare_cached(
                "UPDATE sessions SET
                    title = COALESCE(?2, title),
                    reported_cost_usd = CASE WHEN ?3 <> COALESCE(provider_session_id, '')
                        THEN 0 ELSE reported_cost_usd END,
                    provider_session_id = COALESCE(?3, provider_session_id),
                    model_id = COALESCE(?4, model_id),
                    effort = COALESCE(?5, effort),
                    auto_mode = COALESCE(?6, auto_mode),
                    checks_enabled = COALESCE(?7, checks_enabled),
                    preview_snippet = COALESCE(?8, preview_snippet),
                    context_tokens_used = COALESCE(?9, context_tokens_used),
                    context_window_max = COALESCE(?10, context_window_max),
                    input_tokens = COALESCE(?11, input_tokens),
                    output_tokens = COALESCE(?12, output_tokens),
                    cache_read_tokens = COALESCE(?13, cache_read_tokens),
                    cost_usd = COALESCE(?14, cost_usd),
                    updated_at = ?15,
                    checks_announced = COALESCE(?16, checks_announced),
                    instructed_session = COALESCE(?17, instructed_session)
                 WHERE id = ?1",
            )?
            .execute(params![
                id.0.to_string(),
                title,
                provider_session_id,
                model_id,
                effort.map(schema::effort_str),
                auto_mode,
                checks_enabled,
                preview_snippet,
                u.map(|u| to_i64(u.context_tokens_used)),
                u.map(|u| to_i64(u.context_window_max)),
                u.map(|u| to_i64(u.input_tokens)),
                u.map(|u| to_i64(u.output_tokens)),
                u.map(|u| to_i64(u.cache_read_tokens)),
                u.map(|u| u.cost_usd),
                now,
                checks_announced,
                instructed_session,
            ])?;
        }
        WriteOp::TruncateSessionMessages {
            session_id,
            from_seq,
        } => {
            let id = session_id.0.to_string();
            tx.execute(
                "DELETE FROM messages WHERE session_id = ?1 AND seq >= ?2",
                params![id, from_seq],
            )?;
            tx.execute("DELETE FROM check_runs WHERE session_id = ?1", [&id])?;
            tx.execute(
                "DELETE FROM turn_checks
                 WHERE session_id = ?1
                   AND anchor_id NOT IN (SELECT id FROM messages WHERE session_id = ?1)",
                [&id],
            )?;
            tx.execute(
                "DELETE FROM parked_conversations WHERE session_id = ?1 AND last_seq >= ?2",
                params![id, from_seq],
            )?;
            // No delete trigger on messages: rebuild their search rows from what is left.
            tx.execute(
                "DELETE FROM search_index WHERE session_id = ?1 AND source = 'msg'",
                [&id],
            )?;
            tx.execute(
                "INSERT INTO search_index(text, session_id, source)
                 SELECT content_text, session_id, 'msg' FROM messages
                 WHERE session_id = ?1 AND role IN ('user', 'assistant') AND content_text <> ''
                 ORDER BY seq",
                [&id],
            )?;
            let last: Option<String> = tx
                .query_row(
                    "SELECT content_text FROM messages
                     WHERE session_id = ?1 AND role IN ('user', 'assistant')
                     ORDER BY seq DESC LIMIT 1",
                    params![id],
                    |r| r.get(0),
                )
                .optional()?;
            let left: i64 = tx.query_row(
                "SELECT COUNT(*) FROM messages WHERE session_id = ?1",
                params![id],
                |r| r.get(0),
            )?;
            tx.execute(
                "UPDATE sessions SET provider_session_id = NULL, checks_announced = 1, reported_cost_usd = 0,
                    handoff_after_seq = NULL,
                    preview_snippet = ?2,
                    updated_at = ?3,
                    sent_model_id = CASE WHEN ?4 = 0 THEN '' ELSE sent_model_id END,
                    sent_effort = CASE WHEN ?4 = 0 THEN 'default' ELSE sent_effort END
                 WHERE id = ?1 AND multi_session_id IS NULL",
                params![
                    id,
                    last.map(|t| tail_chars(&t, PREVIEW_CHARS))
                        .unwrap_or_default(),
                    now,
                    left
                ],
            )?;
        }
        WriteOp::InsertMessage(m) => {
            tx.prepare_cached(
                "INSERT INTO messages (id, session_id, seq, role, content_text, thinking_text,
                    tool_name, tool_use_id, tool_payload_json, is_error, created_at, provider_id,
                    sender_handle, starts_turn)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            )?
            .execute(params![
                m.id.to_string(),
                m.session_id.0.to_string(),
                m.seq,
                schema::role_str(m.role),
                m.content_text,
                m.thinking_text,
                m.tool_name,
                m.tool_use_id,
                m.tool_payload_json,
                m.is_error,
                fmt_ts(m.created_at),
                m.provider_id.map(schema::provider_str),
                m.sender_handle,
                m.starts_turn,
            ])?;
            // Tool rows do not change the session preview or its order.
            if matches!(m.role, Role::User | Role::Assistant) {
                let preview = tail_chars(&m.content_text, PREVIEW_CHARS);
                let preview = (!preview.is_empty()).then_some(preview);
                tx.prepare_cached(
                    "UPDATE sessions SET preview_snippet = COALESCE(?2, preview_snippet),
                        updated_at = ?3
                     WHERE id = ?1",
                )?
                .execute(params![m.session_id.0.to_string(), preview, now])?;
            }
        }
        WriteOp::SetBackgroundEnd {
            session_id,
            tool_use_id,
            end,
        } => {
            tx.prepare_cached(
                "UPDATE messages
                 SET tool_payload_json = json_set(COALESCE(tool_payload_json, '{}'), ?3, ?4)
                 WHERE session_id = ?1 AND tool_use_id = ?2 AND role = 'tool_result'
                   AND (tool_payload_json IS NULL OR json_valid(tool_payload_json))",
            )?
            .execute(params![
                session_id.0.to_string(),
                tool_use_id,
                format!("$.{BACKGROUND_END_KEY}"),
                end.as_str()
            ])?;
        }
        WriteOp::SetTreePrint {
            session_id,
            tool_use_id,
            print,
        } => {
            tx.prepare_cached(
                "UPDATE messages
                 SET tool_payload_json = json_set(COALESCE(tool_payload_json, '{}'), ?3, ?4)
                 WHERE session_id = ?1 AND tool_use_id = ?2 AND role = 'tool_result'
                   AND (tool_payload_json IS NULL OR json_valid(tool_payload_json))",
            )?
            .execute(params![
                session_id.0.to_string(),
                tool_use_id,
                format!("$.{TREE_PRINT_KEY}"),
                print
            ])?;
        }
        WriteOp::SetCheckBranch {
            session_id,
            tool_use_id,
            branch,
        } => {
            tx.prepare_cached(
                "UPDATE messages
                 SET tool_payload_json = json_set(COALESCE(tool_payload_json, '{}'), ?3, ?4)
                 WHERE session_id = ?1 AND tool_use_id = ?2 AND role = 'tool_result'
                   AND (tool_payload_json IS NULL OR json_valid(tool_payload_json))",
            )?
            .execute(params![
                session_id.0.to_string(),
                tool_use_id,
                format!("$.{CHECK_BRANCH_KEY}"),
                branch
            ])?;
        }
        WriteOp::SaveCheckRun(run) => {
            tx.prepare_cached(
                "INSERT INTO check_runs (session_id, command, id, exit_code, output,
                    started_at, ended_at, tree_print, output_cut, branch)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(session_id, command) DO UPDATE SET
                    id = excluded.id,
                    exit_code = excluded.exit_code,
                    output = excluded.output,
                    started_at = excluded.started_at,
                    ended_at = excluded.ended_at,
                    tree_print = excluded.tree_print,
                    output_cut = excluded.output_cut,
                    branch = excluded.branch",
            )?
            .execute(params![
                run.session_id.0.to_string(),
                run.command,
                run.id,
                run.exit_code,
                run.output,
                fmt_ts(run.started_at),
                fmt_ts(run.ended_at),
                run.tree_print,
                run.output_cut,
                run.branch,
            ])?;
        }
        WriteOp::SaveTurnCheck(run) => {
            tx.prepare_cached(
                "INSERT INTO turn_checks (anchor_id, session_id, id, command, exit_code, output,
                    started_at, ended_at, tree_print, output_cut, branch)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT(anchor_id) DO UPDATE SET
                    session_id = excluded.session_id,
                    id = excluded.id,
                    command = excluded.command,
                    exit_code = excluded.exit_code,
                    output = excluded.output,
                    started_at = excluded.started_at,
                    ended_at = excluded.ended_at,
                    tree_print = excluded.tree_print,
                    output_cut = excluded.output_cut,
                    branch = excluded.branch",
            )?
            .execute(params![
                run.anchor_id.to_string(),
                run.session_id.0.to_string(),
                run.id,
                run.command,
                run.exit_code,
                run.output,
                fmt_ts(run.started_at),
                fmt_ts(run.ended_at),
                run.tree_print,
                run.output_cut,
                run.branch,
            ])?;
        }
        WriteOp::DeleteTurnChecks {
            session_id,
            anchors,
        } => {
            let mut stmt = tx.prepare_cached(
                "DELETE FROM turn_checks WHERE session_id = ?1 AND anchor_id = ?2",
            )?;
            for anchor in anchors {
                stmt.execute(params![session_id.0.to_string(), anchor.to_string()])?;
            }
        }
        WriteOp::ApplyTurnUsage { session_id, turn } => {
            let id = session_id.0.to_string();
            let total = (turn.cost_usd > 0.0).then_some(turn.cost_usd);
            let before: Option<f64> = tx
                .query_row(
                    "SELECT reported_cost_usd FROM sessions WHERE id = ?1",
                    [&id],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            // A total below the last one means the provider started counting again.
            let cost = total.zip(before).map(|(total, before)| {
                if total < before {
                    total
                } else {
                    total - before
                }
            });
            tx.prepare_cached(
                "UPDATE sessions SET
                    input_tokens = input_tokens + ?2,
                    output_tokens = output_tokens + ?3,
                    cache_read_tokens = cache_read_tokens + ?4,
                    cost_usd = cost_usd + COALESCE(?5, 0),
                    reported_cost_usd = COALESCE(?9, reported_cost_usd),
                    context_tokens_used = ?6,
                    context_window_max = ?7,
                    updated_at = ?8
                 WHERE id = ?1",
            )?
            .execute(params![
                id,
                to_i64(turn.input_tokens),
                to_i64(turn.output_tokens),
                to_i64(turn.cache_read_tokens),
                cost,
                to_i64(turn.context_tokens_used),
                to_i64(turn.context_window_max),
                now,
                total,
            ])?;
            if turn.input_tokens + turn.output_tokens + turn.cache_read_tokens > 0 || cost.is_some()
            {
                // Not for imported sessions: an import replaces their messages, so the prompts
                // sent here could not be told from the rest and counted too.
                tx.prepare_cached(
                    "INSERT INTO turn_usage (session_id, workspace_id, provider_id, model_id,
                        input_tokens, output_tokens, cache_read_tokens, cost_usd, created_at)
                     SELECT id, workspace_id, provider_id,
                        CASE sent_model_id WHEN '' THEN model_id ELSE sent_model_id END,
                        ?2, ?3, ?4, ?5, ?6
                     FROM sessions WHERE id = ?1 AND origin = 'xade'",
                )?
                .execute(params![
                    id,
                    to_i64(turn.input_tokens),
                    to_i64(turn.output_tokens),
                    to_i64(turn.cache_read_tokens),
                    cost,
                    now,
                ])?;
            }
        }
        WriteOp::SaveSoloPick {
            provider,
            model_id,
            effort,
        } => {
            tx.execute(
                "INSERT OR REPLACE INTO solo_picks (provider_id, model_id, effort, updated_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    schema::provider_str(provider),
                    model_id,
                    schema::effort_str(effort),
                    now
                ],
            )?;
        }
        WriteOp::UpsertQuota(q) => {
            tx.execute(
                "INSERT INTO quota (kind, utilization_pct, resets_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(kind) DO UPDATE SET
                    utilization_pct = excluded.utilization_pct,
                    resets_at = excluded.resets_at,
                    updated_at = excluded.updated_at",
                params![
                    schema::quota_kind_str(q.kind),
                    q.utilization_pct,
                    q.resets_at.map(fmt_ts),
                    now
                ],
            )?;
        }
        WriteOp::ImportSession {
            session,
            messages,
            workspace_root,
        } => import_session(tx, session, messages, &workspace_root)?,
        WriteOp::DeleteSession(id) => {
            tx.execute(
                "DELETE FROM turn_checks WHERE session_id = ?1",
                params![id.0.to_string()],
            )?;
            tx.execute(
                "DELETE FROM sessions WHERE id = ?1 AND multi_session_id IS NULL",
                params![id.0.to_string()],
            )?;
        }
        WriteOp::InsertMultiSession { multi, members } => {
            let pairs = members.into_iter().map(|m| (m, Vec::new())).collect();
            insert_multi_session(tx, multi, pairs, Vec::new())?;
        }
        WriteOp::InsertMultiSessionWithHistory {
            multi,
            members,
            team_messages,
        } => {
            insert_multi_session(tx, multi, members, team_messages)?;
        }
        WriteOp::InsertTeamMessage(tm) => {
            insert_team_message(tx, &tm)?;
            let preview = (!tm.content_text.trim().is_empty())
                .then(|| tail_chars(&tm.content_text, PREVIEW_CHARS));
            tx.execute(
                "UPDATE multi_sessions SET preview_snippet = COALESCE(?2, preview_snippet),
                    updated_at = ?3
                 WHERE id = ?1",
                params![tm.multi_session_id.0.to_string(), preview, now],
            )?;
        }
        WriteOp::UpdateTeamMessageDelivery { id, delivery } => {
            tx.execute(
                "UPDATE team_messages SET delivery = ?1 WHERE id = ?2",
                params![delivery.tag(), id.to_string()],
            )?;
        }
        WriteOp::UpdateMultiSessionTitle { id, title } => {
            tx.execute(
                "UPDATE multi_sessions SET title = ?2, updated_at = ?3 WHERE id = ?1",
                params![id.0.to_string(), title, now],
            )?;
        }
        WriteOp::SetMultiTeamId { id, team_id } => {
            tx.execute(
                "UPDATE multi_sessions SET team_id = ?2 WHERE id = ?1",
                params![id.0.to_string(), team_id.map(|t| t.to_string())],
            )?;
        }
        WriteOp::SetMultiInstructions { id, instructions } => {
            tx.execute(
                "UPDATE multi_sessions SET instructions = ?2 WHERE id = ?1",
                params![id.0.to_string(), instructions],
            )?;
        }
        WriteOp::SetMultiSessionArchived { id, archived } => {
            tx.execute(
                "UPDATE multi_sessions SET archived = ?1 WHERE id = ?2",
                params![archived, id.0.to_string()],
            )?;
        }
        WriteOp::DeleteMultiSession(id) => {
            tx.execute(
                "DELETE FROM turn_checks WHERE session_id IN
                    (SELECT id FROM sessions WHERE multi_session_id = ?1)",
                params![id.0.to_string()],
            )?;
            tx.execute(
                "DELETE FROM multi_sessions WHERE id = ?1",
                params![id.0.to_string()],
            )?;
        }
        WriteOp::SetSessionScheduleStatus { session_id, status } => {
            if status.is_session_status() {
                tx.execute(
                    "UPDATE sessions SET schedule_status = ?2 WHERE id = ?1",
                    params![session_id.0.to_string(), status.as_str()],
                )?;
            }
        }
        WriteOp::SetSessionArchived { id, archived } => {
            tx.execute(
                "UPDATE sessions SET archived = ?1 WHERE id = ?2",
                params![archived, id.0.to_string()],
            )?;
        }
        WriteOp::SetWorktreeLandedAt { session_id, at } => {
            tx.execute(
                "UPDATE sessions SET worktree_landed_at = ?2 WHERE id = ?1",
                params![session_id.0.to_string(), at.map(fmt_ts)],
            )?;
        }
        WriteOp::FailStaleScheduledSessions => {
            tx.execute(
                "UPDATE sessions SET schedule_status = 'failed' WHERE schedule_status = 'running'",
                [],
            )?;
        }
        WriteOp::PruneThrowaway(_) | WriteOp::ImportBackup { .. } | WriteOp::Flush(_) => {
            unreachable!("operation is handled by apply_single")
        }
        #[cfg(debug_assertions)]
        WriteOp::Poison => unreachable!("operation is handled by apply_single"),
    }
    Ok(())
}

fn last_seq(tx: &Connection, session: &str) -> rusqlite::Result<i64> {
    tx.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM messages WHERE session_id = ?1",
        [session],
        |r| r.get(0),
    )
}

/// Puts the session's current conversation, if it has one, among its parked ones.
fn park_current(
    tx: &Connection,
    session: &str,
    seen_seq: i64,
    last_seq: i64,
    replaced: bool,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO parked_conversations (session_id, provider_id,
            provider_session_id, seen_seq, last_seq, instructed_session, checks_announced,
            reported_cost_usd, context_tokens_used, context_window_max, sent_model_id,
            sent_effort, replaced)
         SELECT id, provider_id, provider_session_id, ?2, ?3, instructed_session,
            checks_announced, reported_cost_usd, context_tokens_used, context_window_max,
            sent_model_id, sent_effort, ?4
         FROM sessions WHERE id = ?1 AND provider_session_id IS NOT NULL",
        params![session, seen_seq, last_seq, replaced],
    )?;
    Ok(())
}

fn switch_provider(
    tx: &Connection,
    session_id: SessionId,
    target: ProviderId,
    model_id: &str,
    effort: Effort,
    now: &str,
) -> rusqlite::Result<()> {
    let id = session_id.0.to_string();
    let target = schema::provider_str(target);
    let left: Option<(Option<String>, Option<i64>)> = tx
        .query_row(
            "SELECT provider_session_id, handoff_after_seq FROM sessions
             WHERE id = ?1 AND provider_id <> ?2 AND origin = 'xade' AND multi_session_id IS NULL",
            params![id, target],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((conversation, pending)) = left else {
        return Ok(());
    };
    let last = last_seq(tx, &id)?;
    tx.execute(
        "UPDATE messages SET provider_id = (SELECT provider_id FROM sessions WHERE id = ?1)
         WHERE session_id = ?1 AND provider_id IS NULL",
        [&id],
    )?;
    park_current(tx, &id, pending.unwrap_or(last), last, false)?;
    let returned: Option<i64> = tx
        .query_row(
            "SELECT seen_seq FROM parked_conversations
             WHERE session_id = ?1 AND provider_id = ?2 AND replaced = 0",
            params![id, target],
            |r| r.get(0),
        )
        .optional()?;
    let handoff = match returned {
        Some(seen) => (seen < last).then_some(seen),
        // Nothing was ever sent here: a fork or a rewound session keeps its own hand-off.
        None if conversation.is_none() && pending.is_none() => None,
        None => (last > 0).then_some(0),
    };
    // Without a parked row these subqueries are NULL: a conversation that has not started.
    let parked = |column: &str| {
        format!(
            "(SELECT {column} FROM parked_conversations
              WHERE session_id = ?1 AND provider_id = ?2 AND replaced = 0)"
        )
    };
    tx.execute(
        &format!(
            "UPDATE sessions SET provider_id = ?2, model_id = ?3, effort = ?4, updated_at = ?5,
                handoff_after_seq = ?6,
                provider_session_id = {},
                instructed_session = {},
                checks_announced = COALESCE({}, 1),
                reported_cost_usd = CASE WHEN ?7 THEN {} ELSE 0 END,
                context_tokens_used = COALESCE({}, 0),
                context_window_max = COALESCE({}, 0),
                sent_model_id = COALESCE({}, ''),
                sent_effort = COALESCE({}, 'default')
             WHERE id = ?1",
            parked("provider_session_id"),
            parked("instructed_session"),
            parked("checks_announced"),
            parked("reported_cost_usd"),
            parked("context_tokens_used"),
            parked("context_window_max"),
            parked("sent_model_id"),
            parked("sent_effort"),
        ),
        params![
            id,
            target,
            model_id,
            schema::effort_str(effort),
            now,
            handoff,
            returned.is_some(),
        ],
    )?;
    tx.execute(
        "DELETE FROM parked_conversations
         WHERE session_id = ?1 AND provider_id = ?2 AND replaced = 0",
        params![id, target],
    )?;
    Ok(())
}

fn insert_session(tx: &Connection, s: &Session, member_order: i64) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO sessions (id, workspace_id, provider_id, provider_session_id, title,
            preview_snippet, model_id, effort, auto_mode, context_tokens_used,
            context_window_max, input_tokens, output_tokens, cache_read_tokens, cost_usd,
            created_at, updated_at, origin, sent_model_id, sent_effort,
            multi_session_id, agent_handle, member_order, schedule_status, reported_cost_usd,
            archived, checks_enabled, checks_announced, instructed_session, worktree_path,
            worktree_landed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
            ?18, ?19, ?20, ?21, ?22, ?23, ?24, CASE WHEN ?4 IS NULL THEN 0 END, ?25, ?26, ?27, ?28,
            ?29, ?30)",
        params![
            s.id.0.to_string(),
            s.workspace_id.0.to_string(),
            schema::provider_str(s.provider_id),
            s.provider_session_id,
            s.title,
            s.preview_snippet,
            s.model_id,
            schema::effort_str(s.effort),
            s.auto_mode,
            to_i64(s.usage.context_tokens_used),
            to_i64(s.usage.context_window_max),
            to_i64(s.usage.input_tokens),
            to_i64(s.usage.output_tokens),
            to_i64(s.usage.cache_read_tokens),
            s.usage.cost_usd,
            fmt_ts(s.created_at),
            fmt_ts(s.updated_at),
            schema::origin_str(s.origin),
            s.sent_model_id,
            schema::effort_str(s.sent_effort),
            s.multi_session_id.map(|id| id.0.to_string()),
            s.agent_handle,
            member_order,
            s.schedule_status.map(ScheduleStatus::as_str),
            s.archived,
            s.checks_enabled,
            s.checks_announced,
            s.instructed_session,
            s.worktree_path
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            s.worktree_landed_at.map(fmt_ts),
        ],
    )?;
    Ok(())
}

fn insert_messages(
    tx: &Connection,
    session_id: &str,
    messages: Vec<Message>,
) -> rusqlite::Result<()> {
    let mut insert = tx.prepare(
        "INSERT INTO messages (id, session_id, seq, role, content_text, thinking_text,
            tool_name, tool_use_id, tool_payload_json, is_error, created_at, provider_id,
            sender_handle, starts_turn)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
    )?;
    for m in messages {
        insert.execute(params![
            m.id.to_string(),
            session_id,
            m.seq,
            schema::role_str(m.role),
            m.content_text,
            m.thinking_text,
            m.tool_name,
            m.tool_use_id,
            m.tool_payload_json,
            m.is_error,
            fmt_ts(m.created_at),
            m.provider_id.map(schema::provider_str),
            m.sender_handle,
            m.starts_turn,
        ])?;
    }
    Ok(())
}

fn prune_throwaway(tx: &Connection) -> rusqlite::Result<PruneCounts> {
    let mut counts = PruneCounts::default();
    let sessions: Vec<(String, String)> = tx
        .prepare(
            "SELECT s.id, w.root_path FROM sessions s JOIN workspaces w ON w.id = s.workspace_id
             WHERE s.origin != ?1",
        )?
        .query_map([schema::origin_str(SessionOrigin::Xade)], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    for (id, root) in sessions {
        if throwaway::is_throwaway_dir(Path::new(&root)) {
            // The sessions delete trigger and the messages cascade clear the search rows.
            counts.sessions += tx.execute("DELETE FROM sessions WHERE id = ?1", [id])? as u32;
        }
    }
    let empty: Vec<(String, String)> = tx
        .prepare(
            "SELECT id, root_path FROM workspaces
             WHERE NOT EXISTS (SELECT 1 FROM sessions WHERE workspace_id = workspaces.id)
               AND NOT EXISTS (SELECT 1 FROM multi_sessions WHERE workspace_id = workspaces.id)",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, root) in empty {
        if throwaway::is_throwaway_dir(Path::new(&root)) {
            counts.workspaces += tx.execute("DELETE FROM workspaces WHERE id = ?1", [id])? as u32;
        }
    }
    Ok(counts)
}

fn import_session(
    tx: &Connection,
    s: Session,
    messages: Vec<Message>,
    root: &Path,
) -> rusqlite::Result<()> {
    let Some(provider_session_id) = s.provider_session_id.as_deref() else {
        return Ok(());
    };
    let provider = schema::provider_str(s.provider_id);
    let existing: Option<(String, String)> = tx
        .query_row(
            "SELECT id, origin FROM sessions WHERE provider_id = ?1 AND provider_session_id = ?2",
            params![provider, provider_session_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let parked: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM parked_conversations
         WHERE provider_id = ?1 AND provider_session_id = ?2)",
        params![provider, provider_session_id],
        |r| r.get(0),
    )?;
    if parked || matches!(&existing, Some((_, o)) if o == schema::origin_str(SessionOrigin::Xade)) {
        return Ok(());
    }

    let root_path = root.to_string_lossy();
    let display_name = root.file_name().map_or_else(
        || root_path.to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    tx.execute(
        "INSERT INTO workspaces (id, root_path, display_name, last_opened_at, is_open)
         VALUES (?1, ?2, ?3, ?4, 0) ON CONFLICT(root_path) DO NOTHING",
        params![
            WorkspaceId::new().0.to_string(),
            root_path,
            display_name,
            fmt_ts(s.updated_at)
        ],
    )?;
    let workspace_id: String = tx.query_row(
        "SELECT id FROM workspaces WHERE root_path = ?1",
        [&root_path],
        |r| r.get(0),
    )?;

    let u = &s.usage;
    let preview = messages
        .iter()
        .rev()
        .find(|m| matches!(m.role, Role::User | Role::Assistant) && !m.content_text.is_empty())
        .map(|m| tail_chars(&m.content_text, PREVIEW_CHARS))
        .unwrap_or_default();
    let session_id = match existing {
        Some((id, _)) => {
            tx.execute(
                "UPDATE sessions SET
                    workspace_id = ?2, title = ?3, preview_snippet = ?4, model_id = ?5,
                    context_tokens_used = ?6,
                    context_window_max = CASE WHEN ?7 > 0 THEN ?7 ELSE context_window_max END,
                    input_tokens = ?8, output_tokens = ?9, cache_read_tokens = ?10,
                    created_at = ?11, updated_at = ?12, reported_cost_usd = NULL
                 WHERE id = ?1",
                params![
                    id,
                    workspace_id,
                    s.title,
                    preview,
                    s.model_id,
                    to_i64(u.context_tokens_used),
                    to_i64(u.context_window_max),
                    to_i64(u.input_tokens),
                    to_i64(u.output_tokens),
                    to_i64(u.cache_read_tokens),
                    fmt_ts(s.created_at),
                    fmt_ts(s.updated_at),
                ],
            )?;
            // No delete trigger on messages: drop their search rows by hand.
            tx.execute(
                "DELETE FROM search_index WHERE session_id = ?1 AND source = 'msg'",
                [&id],
            )?;
            tx.execute("DELETE FROM messages WHERE session_id = ?1", [&id])?;
            tx.execute("DELETE FROM turn_checks WHERE session_id = ?1", [&id])?;
            id
        }
        None => {
            let id = s.id.0.to_string();
            tx.execute(
                "INSERT INTO sessions (id, workspace_id, provider_id, provider_session_id, title,
                    preview_snippet, model_id, effort, auto_mode, context_tokens_used,
                    context_window_max, input_tokens, output_tokens, cache_read_tokens, cost_usd,
                    created_at, updated_at, origin, sent_model_id, sent_effort, checks_enabled,
                    instructed_session, worktree_path, worktree_landed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?9, ?10, ?11, ?12, ?13, 0, ?14, ?15, ?16,
                    ?7, ?8, ?17, ?18, ?19, ?20)",
                params![
                    id,
                    workspace_id,
                    provider,
                    provider_session_id,
                    s.title,
                    preview,
                    s.model_id,
                    schema::effort_str(Effort::Default),
                    to_i64(u.context_tokens_used),
                    to_i64(u.context_window_max),
                    to_i64(u.input_tokens),
                    to_i64(u.output_tokens),
                    to_i64(u.cache_read_tokens),
                    fmt_ts(s.created_at),
                    fmt_ts(s.updated_at),
                    schema::origin_str(s.origin),
                    s.checks_enabled,
                    s.instructed_session,
                    s.worktree_path
                        .as_ref()
                        .map(|path| path.to_string_lossy().into_owned()),
                    s.worktree_landed_at.map(fmt_ts),
                ],
            )?;
            id
        }
    };
    insert_messages(tx, &session_id, messages)
}

fn import_backup(tx: &Connection, backup: StoreBackup) -> rusqlite::Result<BackupImportCounts> {
    let mut counts = BackupImportCounts::default();

    let mut ws_map: HashMap<WorkspaceId, WorkspaceId> = HashMap::new();
    for ws in backup.workspaces {
        let root = ws.root_path.to_string_lossy().into_owned();
        let existing: Option<String> = tx
            .query_row(
                "SELECT id FROM workspaces WHERE root_path = ?1",
                [&root],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = existing {
            if ws.is_open {
                tx.execute("UPDATE workspaces SET is_open = 1 WHERE id = ?1", [&id])?;
            }
            ws_map.insert(ws.id, schema::workspace_id(0, &id)?);
            continue;
        }
        let taken: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM workspaces WHERE id = ?1)",
            [ws.id.0.to_string()],
            |r| r.get(0),
        )?;
        let id = if taken { WorkspaceId::new() } else { ws.id };
        tx.execute(
            "INSERT INTO workspaces (id, root_path, display_name, last_opened_at, is_open)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                id.0.to_string(),
                root,
                ws.display_name,
                fmt_ts(ws.last_opened_at),
                ws.is_open
            ],
        )?;
        ws_map.insert(ws.id, id);
        counts.workspaces_added += 1;
    }

    let exists = |table: &str, id: &str| -> rusqlite::Result<bool> {
        tx.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE id = ?1)"),
            [id],
            |r| r.get(0),
        )
    };

    let mut inserted_multis: HashSet<MultiSessionId> = HashSet::new();
    for mut multi in backup.multi_sessions {
        let Some(&workspace_id) = ws_map.get(&multi.workspace_id) else {
            counts.multi_sessions_skipped += 1;
            continue;
        };
        if exists("multi_sessions", &multi.id.0.to_string())? {
            counts.multi_sessions_skipped += 1;
            continue;
        }
        multi.workspace_id = workspace_id;
        let roles = roles_json(&multi);
        tx.execute(
            "INSERT INTO multi_sessions (id, workspace_id, title, preview_snippet,
                created_at, updated_at, team_id, archived, roles, style, instructions)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                multi.id.0.to_string(),
                multi.workspace_id.0.to_string(),
                multi.title,
                multi.preview_snippet,
                fmt_ts(multi.created_at),
                fmt_ts(multi.updated_at),
                multi.team_id.map(|t| t.to_string()),
                multi.archived,
                roles,
                multi.style.map(TeamStyle::key),
                multi.inline_instructions,
            ],
        )?;
        inserted_multis.insert(multi.id);
        counts.multi_sessions_added += 1;
    }

    let mut inserted_sessions: HashSet<SessionId> = HashSet::new();
    let mut member_order: HashMap<MultiSessionId, i64> = HashMap::new();
    for mut session in backup.sessions {
        let standalone = session.multi_session_id.is_none();
        let skip = |counts: &mut BackupImportCounts| {
            if standalone {
                counts.sessions_skipped += 1;
            }
        };
        let Some(&workspace_id) = ws_map.get(&session.workspace_id) else {
            skip(&mut counts);
            continue;
        };
        let orphan = session
            .multi_session_id
            .is_some_and(|m| !inserted_multis.contains(&m));
        let duplicate = exists("sessions", &session.id.0.to_string())?
            || match session.provider_session_id.as_deref() {
                Some(psid) => tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sessions
                     WHERE provider_id = ?1 AND provider_session_id = ?2)
                     OR EXISTS(SELECT 1 FROM parked_conversations
                     WHERE provider_id = ?1 AND provider_session_id = ?2)",
                    params![schema::provider_str(session.provider_id), psid],
                    |r| r.get(0),
                )?,
                None => false,
            };
        if orphan || duplicate {
            skip(&mut counts);
            continue;
        }
        session.workspace_id = workspace_id;
        let order = match session.multi_session_id {
            Some(m) => {
                let next = member_order.entry(m).or_insert(0);
                *next += 1;
                *next - 1
            }
            None => 0,
        };
        insert_session(tx, &session, order)?;
        inserted_sessions.insert(session.id);
        if standalone {
            counts.sessions_added += 1;
        }
    }

    for (id, after) in backup.handoffs {
        if inserted_sessions.contains(&id) {
            tx.execute(
                "UPDATE sessions SET handoff_after_seq = ?2 WHERE id = ?1",
                params![id.0.to_string(), after],
            )?;
        }
    }
    for p in backup.parked {
        if !inserted_sessions.contains(&p.session_id) {
            continue;
        }
        // `OR IGNORE`: a conversation another session already holds stays there.
        tx.execute(
            "INSERT OR IGNORE INTO parked_conversations (session_id, provider_id,
                provider_session_id, seen_seq, last_seq, instructed_session, checks_announced,
                reported_cost_usd, context_tokens_used, context_window_max, sent_model_id,
                sent_effort, replaced)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                p.session_id.0.to_string(),
                schema::provider_str(p.provider_id),
                p.provider_session_id,
                p.seen_seq,
                p.last_seq,
                p.instructed_session,
                p.checks_announced,
                p.reported_cost_usd,
                to_i64(p.context_tokens_used),
                to_i64(p.context_window_max),
                p.sent_model_id,
                schema::effort_str(p.sent_effort),
                p.replaced,
            ],
        )?;
    }

    for run in backup
        .turn_checks
        .into_iter()
        .filter(|run| inserted_sessions.contains(&run.session_id))
    {
        tx.execute(
            "INSERT OR IGNORE INTO turn_checks (anchor_id, session_id, id, command, exit_code,
                output, started_at, ended_at, tree_print, output_cut, branch)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                run.anchor_id.to_string(),
                run.session_id.0.to_string(),
                run.id,
                run.command,
                run.exit_code,
                run.output,
                fmt_ts(run.started_at),
                fmt_ts(run.ended_at),
                run.tree_print,
                run.output_cut,
                run.branch,
            ],
        )?;
    }

    // Search rows come from the triggers; `OR IGNORE` skips an id another session holds.
    let mut insert = tx.prepare(
        "INSERT OR IGNORE INTO messages (id, session_id, seq, role, content_text, thinking_text,
            tool_name, tool_use_id, tool_payload_json, is_error, created_at, provider_id,
            sender_handle, starts_turn)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
    )?;
    for m in backup
        .messages
        .into_iter()
        .filter(|m| inserted_sessions.contains(&m.session_id))
    {
        insert.execute(params![
            m.id.to_string(),
            m.session_id.0.to_string(),
            m.seq,
            schema::role_str(m.role),
            m.content_text,
            m.thinking_text,
            m.tool_name,
            m.tool_use_id,
            m.tool_payload_json,
            m.is_error,
            fmt_ts(m.created_at),
            m.provider_id.map(schema::provider_str),
            m.sender_handle,
            m.starts_turn,
        ])?;
    }
    drop(insert);

    for tm in backup
        .team_messages
        .iter()
        .filter(|tm| inserted_multis.contains(&tm.multi_session_id))
    {
        // `insert_team_message` is a plain INSERT; a repeated id is skipped first.
        if !exists("team_messages", &tm.id.to_string())? {
            insert_team_message(tx, tm)?;
        }
    }
    Ok(counts)
}

fn insert_multi_session(
    tx: &Connection,
    mut multi: MultiSession,
    members: Vec<(Session, Vec<Message>)>,
    team_messages: Vec<TeamMessage>,
) -> Result<(), rusqlite::Error> {
    if members.is_empty() {
        return Err(rusqlite::Error::InvalidParameterName(
            "InsertMultiSession requires at least one member".into(),
        ));
    }
    for (member, _) in &members {
        if member.multi_session_id != Some(multi.id)
            || member.workspace_id != multi.workspace_id
            || member.origin != SessionOrigin::Xade
            || member.agent_handle.as_deref().is_none_or(str::is_empty)
        {
            return Err(rusqlite::Error::InvalidParameterName(
                "multi-session member violates team invariants".into(),
            ));
        }
    }
    for tm in &team_messages {
        if tm.multi_session_id != multi.id {
            return Err(rusqlite::Error::InvalidParameterName(
                "team message belongs to another multi-session".into(),
            ));
        }
    }
    if multi.preview_snippet.is_empty() {
        if let Some(last) = members
            .first()
            .and_then(|(_, msgs)| {
                msgs.iter().rev().find(|m| {
                    matches!(m.role, Role::User | Role::Assistant)
                        && !m.content_text.trim().is_empty()
                })
            })
            .map(|m| m.content_text.as_str())
            .or_else(|| {
                team_messages
                    .iter()
                    .rev()
                    .find(|tm| !tm.content_text.trim().is_empty())
                    .map(|tm| tm.content_text.as_str())
            })
        {
            multi.preview_snippet = tail_chars(last, PREVIEW_CHARS);
        }
    }
    let roles = roles_json(&multi);
    tx.execute(
        "INSERT INTO multi_sessions (id, workspace_id, title, preview_snippet,
            created_at, updated_at, team_id, archived, roles, style, instructions)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            multi.id.0.to_string(),
            multi.workspace_id.0.to_string(),
            multi.title,
            multi.preview_snippet,
            fmt_ts(multi.created_at),
            fmt_ts(multi.updated_at),
            multi.team_id.map(|t| t.to_string()),
            multi.archived,
            roles,
            multi.style.map(TeamStyle::key),
            multi.inline_instructions,
        ],
    )?;
    for (idx, (member, msgs)) in members.into_iter().enumerate() {
        insert_session(tx, &member, idx as i64)?;
        if !msgs.is_empty() {
            insert_messages(tx, &member.id.0.to_string(), msgs)?;
        }
    }
    for tm in &team_messages {
        insert_team_message(tx, tm)?;
    }
    Ok(())
}

fn roles_json(multi: &MultiSession) -> Option<String> {
    if multi.roles.is_empty() {
        None
    } else {
        serde_json::to_string(&multi.roles).ok()
    }
}

fn insert_team_message(tx: &Connection, tm: &TeamMessage) -> Result<(), rusqlite::Error> {
    let (kind, target_handle, sender_handle, sender_provider, delivery, targets, requested) =
        match &tm.kind {
            TeamMessageKind::User { target, delivery } => (
                "user",
                target.as_deref(),
                None,
                None,
                delivery.map(Delivery::tag),
                None,
                None,
            ),
            TeamMessageKind::Broadcast {
                sender_handle,
                sender_provider,
                targets,
                delivery,
                requested,
            } => (
                "broadcast",
                None,
                Some(sender_handle.as_str()),
                Some(schema::provider_str(*sender_provider)),
                delivery.map(Delivery::tag),
                (!targets.is_empty()).then(|| targets.join(",")),
                (!requested.is_empty()).then(|| requested.join(",")),
            ),
        };
    tx.execute(
        "INSERT INTO team_messages (id, multi_session_id, seq, kind, target_handle,
            sender_handle, sender_provider, content_text, created_at, delivery, targets, requested)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            tm.id.to_string(),
            tm.multi_session_id.0.to_string(),
            tm.seq,
            kind,
            target_handle,
            sender_handle,
            sender_provider,
            tm.content_text,
            fmt_ts(tm.created_at),
            delivery,
            targets,
            requested,
        ],
    )?;
    Ok(())
}

fn tail_chars(s: &str, n: usize) -> String {
    let count = s.chars().count();
    s.chars().skip(count.saturating_sub(n)).collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use xade_core::{QuotaKind, QuotaWindow, SessionOrigin, Workspace, WorkspaceId};

    fn open() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.db");
        let conn = schema::open_writer(&path).unwrap();
        (dir, conn)
    }

    fn workspace() -> Workspace {
        Workspace {
            id: WorkspaceId::new(),
            root_path: "/tmp/project".into(),
            display_name: "project".into(),
            last_opened_at: OffsetDateTime::now_utc(),
            is_open: false,
        }
    }

    fn session(ws: WorkspaceId) -> Session {
        let now = OffsetDateTime::now_utc();
        Session {
            id: SessionId::new(),
            workspace_id: ws,
            provider_id: ProviderId::Claude,
            provider_session_id: None,
            origin: SessionOrigin::Xade,
            title: "t".into(),
            preview_snippet: "keep".into(),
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
        }
    }

    fn message(session_id: SessionId, seq: i64, role: Role) -> Message {
        Message {
            id: uuid::Uuid::new_v4(),
            session_id,
            seq,
            role,
            content_text: format!("m{seq}"),
            thinking_text: None,
            tool_name: None,
            tool_use_id: None,
            tool_payload_json: None,
            is_error: false,
            created_at: OffsetDateTime::now_utc(),
            provider_id: None,
            sender_handle: None,
            starts_turn: false,
        }
    }

    fn quota(n: f32) -> WriteOp {
        WriteOp::UpsertQuota(QuotaWindow {
            kind: QuotaKind::FiveHour,
            utilization_pct: n,
            resets_at: None,
        })
    }

    #[test]
    fn a_failing_op_rolls_back_alone_within_a_batch() {
        let (_dir, mut conn) = open();
        let w = workspace();
        let ws_id = w.id;
        apply_single(&mut conn, WriteOp::UpsertWorkspace(w)).unwrap();
        let s = session(ws_id);
        let sid = s.id;
        apply_single(&mut conn, WriteOp::InsertSession(s)).unwrap();

        let first = message(sid, 1, Role::Assistant);
        let mut dup = first.clone();
        dup.seq = 2;
        let third = message(sid, 3, Role::Assistant);
        let third_id = third.id;
        apply_batch(
            &mut conn,
            vec![
                WriteOp::InsertMessage(first.clone()),
                WriteOp::InsertMessage(dup),
                WriteOp::InsertMessage(third),
            ],
        )
        .unwrap();

        let ids: Vec<String> = conn
            .prepare("SELECT id FROM messages WHERE session_id = ?1 ORDER BY seq")
            .unwrap()
            .query_map([sid.0.to_string()], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(ids, [first.id.to_string(), third_id.to_string()]);
    }

    #[test]
    fn tool_rows_leave_the_session_preview_and_timestamp_alone() {
        let (_dir, mut conn) = open();
        let w = workspace();
        let ws_id = w.id;
        apply_single(&mut conn, WriteOp::UpsertWorkspace(w)).unwrap();
        let s = session(ws_id);
        let sid = s.id;
        let updated_at = fmt_ts(s.updated_at);
        apply_single(&mut conn, WriteOp::InsertSession(s)).unwrap();
        apply_batch(
            &mut conn,
            vec![
                WriteOp::InsertMessage(message(sid, 1, Role::ToolCall)),
                WriteOp::InsertMessage(message(sid, 2, Role::ToolResult)),
            ],
        )
        .unwrap();

        let (preview, updated): (String, String) = conn
            .query_row(
                "SELECT preview_snippet, updated_at FROM sessions WHERE id = ?1",
                [sid.0.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(preview, "keep");
        assert_eq!(updated, updated_at);

        // An assistant row still updates both.
        apply_batch(
            &mut conn,
            vec![WriteOp::InsertMessage(message(sid, 3, Role::Assistant))],
        )
        .unwrap();
        let (preview, updated): (String, String) = conn
            .query_row(
                "SELECT preview_snippet, updated_at FROM sessions WHERE id = ?1",
                [sid.0.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(preview, "m3");
        assert_ne!(updated, updated_at);
    }

    #[test]
    fn flush_waits_for_the_queued_batch_to_commit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.db");
        let writer = StoreWriter::spawn(&path).unwrap();
        let w = workspace();
        let ws_id = w.id;
        writer.send(WriteOp::UpsertWorkspace(w)).unwrap();
        let s = session(ws_id);
        let sid = s.id;
        writer.send(WriteOp::InsertSession(s)).unwrap();
        for seq in 1..=10 {
            writer
                .send(WriteOp::InsertMessage(message(sid, seq, Role::Assistant)))
                .unwrap();
        }
        writer.flush().unwrap();

        let conn = Connection::open(&path).unwrap();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE session_id = ?1",
                [sid.0.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 10);
    }

    #[test]
    fn batch_collection_is_bounded_and_stops_at_non_batchable_ops() {
        let (tx, rx) = mpsc::channel();
        for i in 0..100 {
            tx.send(quota(i as f32)).unwrap();
        }
        let first = rx.recv().unwrap();
        let (batch, pending) = collect_batch(first, &rx);
        assert!(batch.len() <= BATCH_MAX);
        assert!(pending.is_none());
        let rest = std::iter::from_fn(|| rx.try_recv().ok()).count();
        assert_eq!(batch.len() + rest, 100);

        let (tx, rx) = mpsc::channel();
        tx.send(quota(1.0)).unwrap();
        tx.send(quota(2.0)).unwrap();
        tx.send(WriteOp::Flush(mpsc::channel().0)).unwrap();
        tx.send(quota(3.0)).unwrap();
        let first = rx.recv().unwrap();
        let (batch, pending) = collect_batch(first, &rx);
        assert_eq!(batch.len(), 2);
        assert!(matches!(pending, Some(WriteOp::Flush(_))));
        assert!(matches!(rx.try_recv(), Ok(WriteOp::UpsertQuota(_))));
    }
}
