//! Scheduled tasks inside the manager: the timer, starting a run as a new session, and ending it
//! when its first turn does. A run is an ordinary session that nobody watches: it is closed when
//! its turn ends, unless the user opened it meanwhile.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use chrono::{DateTime, Local, Utc};
use time::OffsetDateTime;
use xade_core::schedule::{
    parse_schedule_status, Recurrence, ScheduleStatus, ScheduledTask, SCHEDULED_PREAMBLE,
};
use xade_core::{
    ScheduleId, Session, SessionId, SessionOrigin, UsageTotals, Workspace, WorkspaceId,
};
use xade_store::WriteOp;

use super::SessionManager;
use crate::schedule::{next_after, to_utc, within_grace, ScheduleStore};
use crate::session_actor::{ActorCmd, ScheduledSignal};
use crate::{flush, AppEventKind};

/// The longest the timer sleeps, so a clock change or a suspended computer is noticed soon.
const MAX_SLEEP: Duration = Duration::from_secs(60);
const MISSED_NOTE: &str = "Missed (app or computer was off)";
const INTERRUPTED_NOTE: &str = "The app closed before the run finished";

pub(super) struct Scheduler {
    store: ScheduleStore,
    tasks: Vec<ScheduledTask>,
    /// When each task that will run is next due; absent when it never will.
    expected: HashMap<ScheduleId, OffsetDateTime>,
    /// `schedules.json` could not be read: nothing is written over it.
    read_only: bool,
}

impl Scheduler {
    fn task(&self, id: ScheduleId) -> Option<&ScheduledTask> {
        self.tasks.iter().find(|t| t.id == id)
    }

    fn task_mut(&mut self, id: ScheduleId) -> Option<&mut ScheduledTask> {
        self.tasks.iter_mut().find(|t| t.id == id)
    }

    /// Recomputes when `id` is next due after `now`.
    fn refresh(&mut self, id: ScheduleId, now: &DateTime<Local>) {
        let next = self.task(id).and_then(|t| next_after(t, *now));
        match next {
            Some(at) => self.expected.insert(id, at),
            None => self.expected.remove(&id),
        };
    }
}

/// A run's session, until its first turn ends.
pub(super) struct ActiveScheduledRun {
    schedule_id: ScheduleId,
    /// The user opened the session, so it stays open when the turn ends.
    attended: bool,
    last_assistant_text: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Trigger {
    Timer,
    Manual,
}

fn chrono_at(at: OffsetDateTime) -> Option<DateTime<Local>> {
    let utc: DateTime<Utc> = DateTime::from_timestamp(at.unix_timestamp(), at.nanosecond())?;
    Some(utc.with_timezone(&Local))
}

impl SessionManager {
    /// Loads the tasks, settles what a crash left behind and works out when each is due. A run
    /// that was due while the app was off is missed, or started if it is only just late.
    pub(super) async fn start_scheduler(&mut self, path: PathBuf) {
        // No session can be running yet: whatever still says so was cut off.
        self.write(WriteOp::FailStaleScheduledSessions);
        let store = ScheduleStore::new(path);
        let reader = store.clone();
        let loaded = tokio::task::spawn_blocking(move || reader.load())
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r.map_err(|e| e.to_string()));
        let (mut tasks, read_only) = match loaded {
            Ok(tasks) => (tasks, false),
            Err(e) => {
                tracing::error!(error = %e, "scheduled tasks not loaded");
                self.emit(
                    None,
                    AppEventKind::Error(format!("Scheduled tasks could not be read: {e}")),
                );
                (Vec::new(), true)
            }
        };
        let mut interrupted = false;
        for task in &mut tasks {
            if task.last_outcome == Some(ScheduleStatus::Running) {
                task.last_outcome = Some(ScheduleStatus::Failed);
                task.last_error = Some(INTERRUPTED_NOTE.into());
                interrupted = true;
            }
        }
        // Due times come from the last run, or from creation: a task made a moment ago waits a
        // whole period, and one that came due while the app was off is found in the past.
        let expected = tasks
            .iter()
            .filter(|t| t.enabled)
            .filter_map(|t| {
                let from = chrono_at(t.last_run_at.unwrap_or(t.created_at))?;
                Some((t.id, next_after(t, from)?))
            })
            .collect();
        self.scheduler = Some(Scheduler {
            store,
            tasks,
            expected,
            read_only,
        });
        self.scheduler_tick().await;
        match self.scheduler.as_ref() {
            // Rewrite the file only when a crash left something to settle in it.
            Some(s) if !s.read_only && interrupted => self.persist_schedules().await,
            Some(s) => self.emit(None, AppEventKind::SchedulesUpdated(s.tasks.clone())),
            None => {}
        }
    }

    /// How long until the timer should look again; `None` when no task will ever be due.
    pub(super) fn scheduler_wake(&self) -> Option<Duration> {
        let s = self.scheduler.as_ref()?;
        let earliest = s
            .tasks
            .iter()
            .filter(|t| t.enabled)
            .filter_map(|t| s.expected.get(&t.id))
            .min()?;
        let wait = Duration::try_from(*earliest - OffsetDateTime::now_utc()).unwrap_or_default();
        Some(wait.min(MAX_SLEEP))
    }

    /// Starts every task that is due and marks the ones that came due too long ago as missed.
    pub(super) async fn scheduler_tick(&mut self) {
        let now_local = Local::now();
        let (Some(s), Some(now)) = (self.scheduler.as_ref(), to_utc(&now_local)) else {
            return;
        };
        let mut due: Vec<(OffsetDateTime, ScheduleId)> = s
            .tasks
            .iter()
            .filter(|t| t.enabled)
            .filter_map(|t| Some((*s.expected.get(&t.id).filter(|at| **at <= now)?, t.id)))
            .collect();
        if due.is_empty() {
            return;
        }
        due.sort_by_key(|(at, _)| *at);
        for (at, id) in due {
            if within_grace(at, now) {
                self.fire(id, Trigger::Timer, now_local).await;
            } else {
                self.record_attempt(
                    id,
                    ScheduleStatus::Missed,
                    Some(MISSED_NOTE.into()),
                    &now_local,
                );
            }
        }
        self.persist_schedules().await;
    }

    /// Writes `schedules.json` and tells the window. Never over a file that could not be read.
    async fn persist_schedules(&mut self) {
        let Some(s) = &self.scheduler else {
            return;
        };
        let tasks = s.tasks.clone();
        if !s.read_only {
            let (store, to_save) = (s.store.clone(), tasks.clone());
            let saved = tokio::task::spawn_blocking(move || store.save_all(&to_save))
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r.map_err(|e| e.to_string()));
            if let Err(e) = saved {
                tracing::error!(error = %e, "scheduled tasks not saved");
                self.emit(
                    None,
                    AppEventKind::Error(format!("Scheduled tasks could not be saved: {e}")),
                );
            }
        }
        self.emit(None, AppEventKind::SchedulesUpdated(tasks));
    }

    /// Notes that a run was tried at `now` and how it went; no session was started or one just
    /// ended. A one-time task is spent either way.
    fn record_attempt(
        &mut self,
        id: ScheduleId,
        outcome: ScheduleStatus,
        error: Option<String>,
        now: &DateTime<Local>,
    ) {
        let Some(s) = self.scheduler.as_mut() else {
            return;
        };
        let Some(task) = s.task_mut(id) else {
            return;
        };
        task.last_run_at = to_utc(now);
        task.last_outcome = Some(outcome);
        task.last_error = error;
        if matches!(task.recurrence, Recurrence::Once { .. }) {
            task.enabled = false;
        }
        s.refresh(id, now);
    }

    async fn fire(&mut self, id: ScheduleId, trigger: Trigger, now: DateTime<Local>) {
        let Some(task) = self.scheduler.as_ref().and_then(|s| s.task(id)).cloned() else {
            return;
        };
        if self.active_runs.values().any(|r| r.schedule_id == id) {
            if trigger == Trigger::Timer {
                self.record_attempt(id, ScheduleStatus::Skipped, None, &now);
            }
            return;
        }
        match self.start_run(&task).await {
            Ok(session_id) => {
                self.record_attempt(id, ScheduleStatus::Running, None, &now);
                if let Some(t) = self.scheduler.as_mut().and_then(|s| s.task_mut(id)) {
                    t.last_session_id = Some(session_id);
                }
            }
            Err(reason) => self.record_attempt(id, ScheduleStatus::Failed, Some(reason), &now),
        }
    }

    /// Creates the run's session and sends it the task's prompt behind the unattended note.
    async fn start_run(&mut self, task: &ScheduledTask) -> Result<SessionId, String> {
        let cwd = task.workspace_path.clone();
        let folder = cwd.clone();
        let is_dir = tokio::task::spawn_blocking(move || folder.is_dir())
            .await
            .unwrap_or(false);
        if !is_dir {
            return Err(format!("The folder {} was not found", cwd.display()));
        }
        let provider = self
            .provider(task.provider_id)
            .ok_or("The provider is not available")?;
        let models = provider.models();
        if !task.model_id.is_empty()
            && !models.is_empty()
            && !models.iter().any(|m| m.id == task.model_id)
        {
            return Err(format!("The model {} is not available", task.model_id));
        }
        let model_id = if task.model_id.is_empty() {
            provider.default_model()
        } else {
            task.model_id.clone()
        };
        let known = self
            .reader
            .list_workspaces()
            .await
            .map_err(|e| format!("Could not read the workspaces: {e}"))?;
        let workspace_id = match known.iter().find(|w| w.root_path == cwd) {
            Some(w) => w.id,
            None => {
                let id = WorkspaceId::new();
                let display_name = cwd.file_name().map_or_else(
                    || cwd.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                self.write(WriteOp::UpsertWorkspace(Workspace {
                    id,
                    root_path: cwd.clone(),
                    display_name,
                    last_opened_at: OffsetDateTime::now_utc(),
                    is_open: false,
                }));
                flush(&self.writer).await;
                id
            }
        };
        let now = OffsetDateTime::now_utc();
        let session = Session {
            id: SessionId::new(),
            workspace_id,
            provider_id: task.provider_id,
            provider_session_id: None,
            origin: SessionOrigin::Xade,
            title: task.title.clone(),
            preview_snippet: String::new(),
            sent_model_id: String::new(),
            sent_effort: task.effort,
            model_id,
            effort: task.effort,
            auto_mode: task.auto_approve,
            checks_enabled: self.checks_by_default,
            checks_announced: true,
            instructed_session: None,
            usage: UsageTotals::default(),
            created_at: now,
            updated_at: now,
            multi_session_id: None,
            agent_handle: None,
            schedule_status: Some(ScheduleStatus::Running),
            archived: false,
            worktree_path: None,
            worktree_landed_at: None,
        };
        let id = session.id;
        self.try_create(session, cwd, true).await?;
        self.active_runs.insert(
            id,
            ActiveScheduledRun {
                schedule_id: task.id,
                attended: false,
                last_assistant_text: String::new(),
            },
        );
        self.forward(
            id,
            ActorCmd::Send(
                task.prompt.clone(),
                None,
                Some(SCHEDULED_PREAMBLE.to_string()),
                None,
            ),
        )
        .await;
        Ok(id)
    }

    pub(super) async fn on_scheduled_signal(&mut self, signal: ScheduledSignal) {
        match signal {
            ScheduledSignal::AssistantText { session_id, text } => {
                if let Some(run) = self.active_runs.get_mut(&session_id) {
                    run.last_assistant_text = text;
                }
            }
            ScheduledSignal::TurnEnded { session_id, error } => {
                let Some(run) = self.active_runs.remove(&session_id) else {
                    return;
                };
                let status = if error.is_some() {
                    ScheduleStatus::Failed
                } else {
                    parse_schedule_status(&run.last_assistant_text)
                        .unwrap_or(ScheduleStatus::Success)
                };
                self.write(WriteOp::SetSessionScheduleStatus { session_id, status });
                if let Some(task) = self
                    .scheduler
                    .as_mut()
                    .and_then(|s| s.task_mut(run.schedule_id))
                {
                    task.last_outcome = Some(status);
                    task.last_error = error;
                    if matches!(task.recurrence, Recurrence::Once { .. }) {
                        task.enabled = false;
                    }
                }
                self.persist_schedules().await;
                if !run.attended {
                    self.close_live(session_id);
                }
            }
        }
    }

    /// A user opening a session whose scheduled run is still going takes it over: it stays open
    /// when the turn ends, and the window gets what it has stored so far. False for any other.
    pub(super) async fn open_scheduled_run(&mut self, id: SessionId) -> bool {
        let live = self.live.get(&id).filter(|a| !a.tx.is_closed());
        let Some(status) = live.map(|a| a.status.borrow().clone()) else {
            return false;
        };
        let Some(run) = self.active_runs.get_mut(&id) else {
            return false;
        };
        run.attended = true;
        flush(&self.writer).await;
        match self.reader.load_session(id).await {
            Ok((session, messages)) => {
                self.emit(Some(id), AppEventKind::SessionOpened { session, messages });
                self.emit(Some(id), AppEventKind::Status(status));
            }
            Err(e) => self.emit(Some(id), AppEventKind::Error(e.to_string())),
        }
        true
    }

    pub(super) async fn save_schedule(&mut self, mut task: ScheduledTask) {
        if !self.scheduler_is_writable() {
            return;
        }
        let now_local = Local::now();
        let now = to_utc(&now_local).unwrap_or_else(OffsetDateTime::now_utc);
        if let Err(e) = task.validate_new(now) {
            return self.emit(None, AppEventKind::Error(e.to_string()));
        }
        let Some(s) = self.scheduler.as_mut() else {
            return;
        };
        let id = task.id;
        // The run's own record is the manager's: an editing window may hold an older copy.
        match s.tasks.iter_mut().find(|t| t.id == id) {
            Some(old) => {
                task.last_run_at = old.last_run_at;
                task.last_session_id = old.last_session_id;
                task.last_outcome = old.last_outcome;
                task.last_error.clone_from(&old.last_error);
                *old = task;
            }
            None => s.tasks.push(task),
        }
        s.refresh(id, &now_local);
        self.persist_schedules().await;
    }

    /// Takes `schedules.json` as it is on disk after something outside the manager changed it (a
    /// backup import). A task already waiting keeps its due time, a new one is due a whole
    /// period from now, and a run in flight keeps its record.
    pub(super) async fn reload_schedules(&mut self) {
        let Some(store) = self.scheduler.as_ref().map(|s| s.store.clone()) else {
            return;
        };
        let loaded = tokio::task::spawn_blocking(move || store.load())
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r.map_err(|e| e.to_string()));
        let mut tasks = match loaded {
            Ok(tasks) => tasks,
            Err(e) => {
                tracing::error!(error = %e, "scheduled tasks not reloaded");
                if let Some(s) = self.scheduler.as_mut() {
                    s.read_only = true;
                }
                return self.emit(
                    None,
                    AppEventKind::Error(format!("Scheduled tasks could not be read: {e}")),
                );
            }
        };
        let running: Vec<ScheduleId> = self.active_runs.values().map(|r| r.schedule_id).collect();
        let now_local = Local::now();
        let Some(s) = self.scheduler.as_mut() else {
            return;
        };
        for task in &mut tasks {
            if !running.contains(&task.id) {
                continue;
            }
            if let Some(old) = s.tasks.iter().find(|t| t.id == task.id) {
                task.last_run_at = old.last_run_at;
                task.last_session_id = old.last_session_id;
                task.last_outcome = old.last_outcome;
                task.last_error.clone_from(&old.last_error);
            }
        }
        let expected = tasks
            .iter()
            .filter(|t| t.enabled)
            .filter_map(|t| {
                let at = match s.expected.get(&t.id) {
                    Some(at) => *at,
                    None => next_after(t, now_local)?,
                };
                Some((t.id, at))
            })
            .collect();
        s.tasks = tasks.clone();
        s.expected = expected;
        s.read_only = false;
        self.emit(None, AppEventKind::SchedulesUpdated(tasks));
    }

    pub(super) async fn delete_schedule(&mut self, id: ScheduleId) {
        if !self.scheduler_is_writable() {
            return;
        }
        let Some(s) = self.scheduler.as_mut() else {
            return;
        };
        s.tasks.retain(|t| t.id != id);
        s.expected.remove(&id);
        self.persist_schedules().await;
    }

    pub(super) async fn run_schedule_now(&mut self, id: ScheduleId) {
        if !self.scheduler_is_writable() {
            return;
        }
        if self.scheduler.as_ref().and_then(|s| s.task(id)).is_none() {
            return self.emit(
                None,
                AppEventKind::Error("That scheduled task no longer exists".into()),
            );
        }
        self.fire(id, Trigger::Manual, Local::now()).await;
        self.persist_schedules().await;
    }

    /// Whether tasks can be changed; when not, the window is told why.
    fn scheduler_is_writable(&self) -> bool {
        let problem = match &self.scheduler {
            None => Some("Scheduling is not available"),
            Some(s) if s.read_only => {
                Some("Scheduled tasks are read-only until schedules.json can be read")
            }
            Some(_) => None,
        };
        match problem {
            Some(problem) => {
                self.emit(None, AppEventKind::Error(problem.into()));
                false
            }
            None => true,
        }
    }
}
