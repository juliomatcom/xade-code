#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Scheduled runs through the manager: a task fires as an unattended session, reports how it
//! ended, and is closed unless the user opened it meanwhile.

mod common;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::Harness;
use time::OffsetDateTime;
use tokio::sync::{mpsc, Semaphore};
use xade_core::schedule::{ScheduleStatus, ScheduledTask, SCHEDULED_PREAMBLE};
use xade_core::{
    AgentProvider, Effort, ModelOption, ProviderError, ProviderEvent, ProviderId, Recurrence, Role,
    ScheduleId, Session, SessionCommand, SessionHandle, SessionId, SessionOrigin, SessionStatus,
    SpawnConfig, UsageTotals,
};
use xade_runtime::{AppEvent, AppEventKind, ManagerCmd, ScheduleStore, SessionManager};
use xade_store::WriteOp;

/// Answers each prompt with the next scripted reply (else "ok"); with `hold` set it waits for
/// `gate` first, so a run stays busy until the test lets it end.
struct Gated {
    /// Some of its models are still to come.
    models_missing: AtomicBool,
    hold: bool,
    gate: Arc<Semaphore>,
    replies: Mutex<VecDeque<String>>,
    prompts: Arc<Mutex<Vec<String>>>,
    spawned: AtomicUsize,
    shutdowns: Arc<AtomicUsize>,
}

impl Gated {
    fn new(hold: bool, replies: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            models_missing: AtomicBool::new(false),
            hold,
            gate: Arc::new(Semaphore::new(0)),
            replies: Mutex::new(replies.iter().map(|r| (*r).to_string()).collect()),
            prompts: Arc::default(),
            spawned: AtomicUsize::new(0),
            shutdowns: Arc::default(),
        })
    }

    fn prompts(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }
}

impl AgentProvider for Gated {
    fn id(&self) -> ProviderId {
        ProviderId::Claude
    }
    fn display_name(&self) -> &'static str {
        "Claude"
    }
    fn models(&self) -> Vec<ModelOption> {
        vec![ModelOption {
            id: "m".into(),
            label: "M".into(),
            description: String::new(),
            effort_levels: Vec::new(),
        }]
    }
    fn models_missing(&self) -> bool {
        self.models_missing.load(Ordering::SeqCst)
    }
    fn default_model(&self) -> String {
        "m".into()
    }
    fn effort_levels(&self) -> Vec<Effort> {
        vec![Effort::Default]
    }
    fn preflight(&self) -> Result<(), ProviderError> {
        Ok(())
    }
    fn spawn(&self, _: SpawnConfig) -> Result<SessionHandle, ProviderError> {
        self.spawned.fetch_add(1, Ordering::SeqCst);
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let reply = self.replies.lock().unwrap().pop_front();
        let (prompts, gate, shutdowns) = (
            self.prompts.clone(),
            self.gate.clone(),
            self.shutdowns.clone(),
        );
        let (hold, psid) = (self.hold, format!("psid-{}", uuid::Uuid::new_v4()));
        let mut reply = reply;
        tokio::spawn(async move {
            while let Some(cmd) = cmd_rx.recv().await {
                match cmd {
                    SessionCommand::SendPrompt(prompt) => {
                        prompts.lock().unwrap().push(prompt);
                        if hold {
                            gate.acquire().await.unwrap().forget();
                        }
                        let _ = ev_tx.send(ProviderEvent::Started {
                            provider_session_id: psid.clone(),
                            model_id: "m".into(),
                        });
                        let text = reply.take().unwrap_or_else(|| "ok".into());
                        let _ = ev_tx.send(ProviderEvent::AssistantText { text });
                        let _ = ev_tx.send(ProviderEvent::TurnComplete {
                            usage: UsageTotals::default(),
                            is_error: false,
                            interrupted: false,
                        });
                    }
                    SessionCommand::Shutdown => {
                        shutdowns.fetch_add(1, Ordering::SeqCst);
                        break;
                    }
                    _ => {}
                }
            }
            let _ = ev_tx.send(ProviderEvent::Exited { code: Some(0) });
        });
        Ok(SessionHandle {
            commands: cmd_tx,
            events: ev_rx,
            instructions_delivered: false,
        })
    }
}

struct Env {
    h: Harness,
    provider: Arc<Gated>,
    schedules: PathBuf,
    _dir: tempfile::TempDir,
}

/// A manager with a schedules file holding `preload` before it starts.
async fn env_with(
    provider: Arc<Gated>,
    preload: impl FnOnce(&Harness) -> Vec<ScheduledTask>,
) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let mut h = common::start(dir.path(), provider.clone()).await;
    let schedules = dir.path().join("schedules.json");
    let tasks = preload(&h);
    if !tasks.is_empty() {
        ScheduleStore::new(schedules.clone())
            .save_all(&tasks)
            .unwrap();
    }
    let (tx, rx) = SessionManager::start_with(
        vec![provider.clone()],
        h.writer.clone(),
        h.reader.clone(),
        Some(h.forks.clone()),
        None,
        Some(schedules.clone()),
        None,
    );
    h.tx = tx;
    h.rx = rx;
    Env {
        h,
        provider,
        schedules,
        _dir: dir,
    }
}

async fn env(provider: Arc<Gated>) -> Env {
    env_with(provider, |_| Vec::new()).await
}

fn task(h: &Harness, title: &str) -> ScheduledTask {
    ScheduledTask {
        id: ScheduleId::new(),
        title: title.into(),
        prompt: "Check the build".into(),
        workspace_path: h.cwd.clone(),
        provider_id: ProviderId::Claude,
        model_id: "m".into(),
        effort: Effort::Default,
        auto_approve: true,
        recurrence: Recurrence::Every { minutes: 60 },
        enabled: true,
        created_at: OffsetDateTime::now_utc(),
        last_run_at: None,
        last_session_id: None,
        last_outcome: None,
        last_error: None,
    }
}

fn tasks_of(e: &AppEvent) -> Option<&[ScheduledTask]> {
    match &e.kind {
        AppEventKind::SchedulesUpdated(tasks) => Some(tasks),
        _ => None,
    }
}

impl Env {
    /// Events up to the next task list `done` accepts.
    async fn until_tasks(&mut self, done: impl Fn(&[ScheduledTask]) -> bool) -> Vec<AppEvent> {
        self.h.until(10, |e| tasks_of(e).is_some_and(&done)).await
    }

    async fn save(&mut self, t: &ScheduledTask) {
        let id = t.id;
        self.h.tx.send(ManagerCmd::SaveSchedule(t.clone())).unwrap();
        self.until_tasks(|ts| ts.iter().any(|x| x.id == id)).await;
    }

    fn run_now(&self, id: ScheduleId) {
        self.h.tx.send(ManagerCmd::RunScheduleNow(id)).unwrap();
    }

    fn stored(&self) -> Vec<ScheduledTask> {
        ScheduleStore::new(self.schedules.clone()).load().unwrap()
    }

    async fn session(&self, id: SessionId) -> (Session, Vec<xade_core::Message>) {
        xade_runtime::flush(&self.h.writer).await;
        self.h.reader.load_session(id).await.unwrap()
    }
}

fn created(events: &[AppEvent]) -> Vec<Session> {
    events
        .iter()
        .filter_map(|e| match &e.kind {
            AppEventKind::SessionCreated(s) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

async fn eventually(what: &str, cond: impl Fn() -> bool) {
    for _ in 0..100 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test]
async fn a_run_reports_its_status_and_closes_when_nobody_opened_it() {
    let provider = Gated::new(
        false,
        &["Could not log in.\n<schedule_status>blocked</schedule_status>"],
    );
    let mut e = env(provider).await;
    let t = task(&e.h, "Nightly build");
    e.save(&t).await;
    e.run_now(t.id);

    let seen = e
        .until_tasks(|ts| ts[0].last_outcome == Some(ScheduleStatus::Blocked))
        .await;
    let sessions = created(&seen);
    assert_eq!(sessions.len(), 1);
    let s = &sessions[0];
    assert_eq!(s.schedule_status, Some(ScheduleStatus::Running));
    assert_eq!(s.title, "Nightly build");
    assert_eq!(s.origin, SessionOrigin::Xade);
    assert!(s.auto_mode);

    // The model got the unattended note, the stored message is the user's own prompt.
    let prompts = e.provider.prompts();
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains(SCHEDULED_PREAMBLE), "{}", prompts[0]);
    assert!(prompts[0].ends_with("Check the build"));
    let (stored, messages) = e.session(s.id).await;
    assert_eq!(stored.schedule_status, Some(ScheduleStatus::Blocked));
    assert_eq!(messages[0].role, Role::User);
    assert_eq!(messages[0].content_text, "Check the build");
    assert!(messages
        .iter()
        .any(|m| m.content_text.contains("<schedule_status>blocked")));

    // The task keeps the outcome and the session; the file has it too.
    let saved = e.stored();
    assert_eq!(saved[0].last_outcome, Some(ScheduleStatus::Blocked));
    assert_eq!(saved[0].last_session_id, Some(s.id));
    assert_eq!(saved[0].last_error, None);
    assert!(saved[0].last_run_at.is_some());

    // Nobody opened it: the provider process was stopped.
    let shutdowns = e.provider.shutdowns.clone();
    eventually("the unattended session to close", || {
        shutdowns.load(Ordering::SeqCst) == 1
    })
    .await;

    // An editing window holding an older copy cannot erase the run's record.
    let mut stale = t.clone();
    stale.title = "Renamed".into();
    e.h.tx.send(ManagerCmd::SaveSchedule(stale)).unwrap();
    let seen = e.until_tasks(|ts| ts[0].title == "Renamed").await;
    let latest = tasks_of(seen.last().unwrap()).unwrap();
    assert_eq!(latest[0].last_outcome, Some(ScheduleStatus::Blocked));
    assert_eq!(latest[0].last_session_id, Some(s.id));
}

#[tokio::test]
async fn a_status_tag_is_optional_and_a_missing_one_means_success() {
    let mut e = env(Gated::new(false, &["All done."])).await;
    let t = task(&e.h, "Quiet");
    e.save(&t).await;
    e.run_now(t.id);
    let seen = e
        .until_tasks(|ts| ts[0].last_outcome == Some(ScheduleStatus::Success))
        .await;
    let id = created(&seen)[0].id;
    assert_eq!(
        e.session(id).await.0.schedule_status,
        Some(ScheduleStatus::Success)
    );
}

#[tokio::test]
async fn opening_a_running_run_keeps_it_open_for_a_normal_follow_up() {
    let provider = Gated::new(
        true,
        &[
            "Done.\n<schedule_status>success</schedule_status>",
            "<schedule_status>failure</schedule_status>",
        ],
    );
    let mut e = env(provider.clone()).await;
    let t = task(&e.h, "Watched");
    e.save(&t).await;
    e.run_now(t.id);

    let seen =
        e.h.until(10, |ev| {
            matches!(&ev.kind, AppEventKind::Status(SessionStatus::Streaming))
        })
        .await;
    let id = seen
        .iter()
        .find_map(|ev| ev.session_id)
        .expect("a session id");

    // Opening it mid-run hands the window what is stored so far.
    e.h.tx.send(ManagerCmd::Open { session_id: id }).unwrap();
    let seen =
        e.h.until(10, |ev| {
            matches!(ev.kind, AppEventKind::SessionOpened { .. })
        })
        .await;
    match &seen.last().unwrap().kind {
        AppEventKind::SessionOpened { session, messages } => {
            assert_eq!(session.id, id);
            assert_eq!(session.schedule_status, Some(ScheduleStatus::Running));
            assert_eq!(messages.len(), 1);
            assert_eq!(messages[0].content_text, "Check the build");
        }
        _ => unreachable!(),
    }

    // The turn ends: the run is recorded, and the session stays open.
    provider.gate.add_permits(1);
    e.until_tasks(|ts| ts[0].last_outcome == Some(ScheduleStatus::Success))
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(provider.shutdowns.load(Ordering::SeqCst), 0);

    // A follow-up is an ordinary turn: no unattended note, and its tag changes nothing.
    provider.gate.add_permits(1);
    e.h.tx
        .send(ManagerCmd::Send {
            session_id: id,
            text: "thanks".into(),
            message_id: None,
            delivery: None,
            context: None,
        })
        .unwrap();
    e.h.until(10, |ev| {
        matches!(
            &ev.kind,
            AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
        )
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let prompts = provider.prompts();
    assert_eq!(prompts.len(), 2);
    assert_eq!(prompts[1], "thanks");
    assert_eq!(provider.shutdowns.load(Ordering::SeqCst), 0);
    assert_eq!(
        e.session(id).await.0.schedule_status,
        Some(ScheduleStatus::Success)
    );
    assert_eq!(e.stored()[0].last_outcome, Some(ScheduleStatus::Success));
}

#[tokio::test]
async fn a_task_already_running_is_not_started_twice() {
    let provider = Gated::new(true, &[]);
    let mut e = env(provider.clone()).await;
    let t = task(&e.h, "Slow");
    e.save(&t).await;
    e.run_now(t.id);
    let mut seen = e
        .until_tasks(|ts| ts[0].last_outcome == Some(ScheduleStatus::Running))
        .await;

    // Asking again while it runs does nothing: no second session, nothing recorded over it.
    e.run_now(t.id);
    e.run_now(t.id);
    // Commands are handled in order: once this save shows, both requests were handled while the
    // first run was still held. Letting it end sooner would make them start a new run.
    let marker = task(&e.h, "Marker");
    e.h.tx.send(ManagerCmd::SaveSchedule(marker)).unwrap();
    seen.extend(e.until_tasks(|ts| ts.len() == 2).await);
    provider.gate.add_permits(1);
    seen.extend(
        e.until_tasks(|ts| ts[0].last_outcome == Some(ScheduleStatus::Success))
            .await,
    );
    assert_eq!(created(&seen).len(), 1);
    assert_eq!(provider.spawned.load(Ordering::SeqCst), 1);
    assert!(seen
        .iter()
        .filter_map(tasks_of)
        .all(|ts| ts[0].last_outcome != Some(ScheduleStatus::Skipped)));
}

#[tokio::test]
async fn a_run_that_cannot_start_records_why_and_starts_no_session() {
    let mut e = env(Gated::new(false, &[])).await;
    let mut no_folder = task(&e.h, "No folder");
    no_folder.workspace_path = e.h.cwd.join("gone");
    let mut no_model = task(&e.h, "No model");
    no_model.model_id = "nope".into();
    let mut no_provider = task(&e.h, "No provider");
    no_provider.provider_id = ProviderId::Codex;
    for t in [&no_folder, &no_model, &no_provider] {
        e.save(t).await;
    }

    let mut seen = Vec::new();
    for (t, why) in [
        (&no_folder, "was not found"),
        (&no_model, "nope"),
        (&no_provider, "provider"),
    ] {
        e.run_now(t.id);
        let id = t.id;
        seen.extend(
            e.until_tasks(|ts| {
                ts.iter()
                    .any(|x| x.id == id && x.last_outcome == Some(ScheduleStatus::Failed))
            })
            .await,
        );
        let saved = e.stored();
        let got = saved.iter().find(|x| x.id == id).unwrap();
        let error = got.last_error.as_deref().unwrap();
        assert!(error.contains(why), "{error}");
        assert_eq!(got.last_session_id, None);
    }
    assert!(created(&seen).is_empty());
    assert_eq!(e.provider.spawned.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_run_starts_while_its_model_may_still_come() {
    let provider = Gated::new(false, &[]);
    provider.models_missing.store(true, Ordering::SeqCst);
    let mut e = env(provider).await;
    let mut late = task(&e.h, "Late model");
    late.model_id = "not listed yet".into();
    e.save(&late).await;
    e.run_now(late.id);
    let provider = e.provider.clone();
    eventually("the run to start", || {
        provider.spawned.load(Ordering::SeqCst) == 1
    })
    .await;
}

#[tokio::test]
async fn a_run_due_while_the_app_was_off_starts_when_just_late_and_is_missed_when_not() {
    let ago = |secs| OffsetDateTime::now_utc() - time::Duration::seconds(secs);
    let mut e = env_with(Gated::new(false, &[]), |h| {
        let mut late = task(h, "Just late");
        late.created_at = ago(3600);
        late.recurrence = Recurrence::Once { at: ago(30) };
        let mut gone = task(h, "Long gone");
        gone.created_at = ago(3600);
        gone.recurrence = Recurrence::Once { at: ago(600) };
        let mut fresh = task(h, "Fresh");
        fresh.recurrence = Recurrence::Every { minutes: 5 };
        vec![late, gone, fresh]
    })
    .await;

    // The first list a window gets already has the verdicts.
    let seen = e
        .until_tasks(|ts| {
            ts.iter().all(|t| {
                t.title == "Fresh"
                    || t.last_outcome == Some(ScheduleStatus::Success)
                    || t.last_outcome == Some(ScheduleStatus::Missed)
            }) && ts
                .iter()
                .any(|t| t.last_outcome == Some(ScheduleStatus::Success))
        })
        .await;
    let latest = tasks_of(seen.last().unwrap()).unwrap();
    let by = |title: &str| latest.iter().find(|t| t.title == title).unwrap().clone();

    let late = by("Just late");
    assert_eq!(late.last_outcome, Some(ScheduleStatus::Success));
    assert!(!late.enabled, "a one-time task is spent once it ran");
    assert_eq!(created(&seen).len(), 1);

    let gone = by("Long gone");
    assert_eq!(gone.last_outcome, Some(ScheduleStatus::Missed));
    assert_eq!(
        gone.last_error.as_deref(),
        Some("Missed (app or computer was off)")
    );
    assert!(!gone.enabled);
    assert_eq!(gone.last_session_id, None);

    // A task made a moment ago waits its whole period; it is not "missed".
    let fresh = by("Fresh");
    assert_eq!((fresh.last_outcome, fresh.enabled), (None, true));
    assert_eq!(e.provider.spawned.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_session_left_running_by_a_crash_is_failed_at_start() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Gated::new(false, &[]);
    let h = common::start(dir.path(), provider.clone()).await;
    let now = OffsetDateTime::now_utc();
    let stale = Session {
        id: SessionId::new(),
        workspace_id: h.workspace_id,
        provider_id: ProviderId::Claude,
        provider_session_id: None,
        origin: SessionOrigin::Xade,
        title: "Cut off".into(),
        preview_snippet: String::new(),
        model_id: "m".into(),
        effort: Effort::Default,
        sent_model_id: String::new(),
        sent_effort: Effort::Default,
        auto_mode: true,
        checks_enabled: true,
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
    let id = stale.id;
    h.writer.send(WriteOp::InsertSession(stale)).unwrap();
    xade_runtime::flush(&h.writer).await;
    assert_eq!(
        h.reader.load_session(id).await.unwrap().0.schedule_status,
        Some(ScheduleStatus::Running)
    );

    let schedules = dir.path().join("schedules.json");
    let mut interrupted = task(&h, "Interrupted");
    interrupted.last_outcome = Some(ScheduleStatus::Running);
    ScheduleStore::new(schedules.clone())
        .save_all(&[interrupted])
        .unwrap();
    let (_tx, mut rx) = SessionManager::start_with(
        vec![provider],
        h.writer.clone(),
        h.reader.clone(),
        Some(h.forks.clone()),
        None,
        Some(schedules.clone()),
        None,
    );
    let first = loop {
        let ev = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .unwrap()
            .unwrap();
        if let Some(ts) = tasks_of(&ev) {
            break ts.to_vec();
        }
    };
    assert_eq!(first[0].last_outcome, Some(ScheduleStatus::Failed));
    assert!(first[0].last_error.is_some());
    xade_runtime::flush(&h.writer).await;
    assert_eq!(
        h.reader.load_session(id).await.unwrap().0.schedule_status,
        Some(ScheduleStatus::Failed)
    );
    assert_eq!(
        ScheduleStore::new(schedules).load().unwrap()[0].last_outcome,
        Some(ScheduleStatus::Failed)
    );
}

#[tokio::test]
async fn an_unreadable_schedules_file_is_reported_and_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Gated::new(false, &[]);
    let mut h = common::start(dir.path(), provider.clone()).await;
    let schedules = dir.path().join("schedules.json");
    std::fs::write(&schedules, "{ not json").unwrap();
    let (tx, rx) = SessionManager::start_with(
        vec![provider],
        h.writer.clone(),
        h.reader.clone(),
        Some(h.forks.clone()),
        None,
        Some(schedules.clone()),
        None,
    );
    h.tx = tx;
    h.rx = rx;
    h.until(
        10,
        |e| matches!(&e.kind, AppEventKind::Error(m) if m.contains("could not be read")),
    )
    .await;

    let t = task(&h, "New");
    h.tx.send(ManagerCmd::SaveSchedule(t)).unwrap();
    h.until(
        10,
        |e| matches!(&e.kind, AppEventKind::Error(m) if m.contains("read-only")),
    )
    .await;
    assert_eq!(std::fs::read_to_string(&schedules).unwrap(), "{ not json");
}

#[tokio::test]
async fn an_invalid_task_is_refused_and_a_deleted_one_is_gone_from_the_file() {
    let mut e = env(Gated::new(false, &[])).await;
    let mut bad = task(&e.h, "Bad");
    bad.recurrence = Recurrence::Every { minutes: 1 };
    e.h.tx.send(ManagerCmd::SaveSchedule(bad)).unwrap();
    e.h.until(10, |ev| matches!(ev.kind, AppEventKind::Error(_)))
        .await;

    let t = task(&e.h, "Good");
    e.save(&t).await;
    assert_eq!(e.stored().len(), 1);
    e.h.tx.send(ManagerCmd::DeleteSchedule(t.id)).unwrap();
    e.until_tasks(<[ScheduledTask]>::is_empty).await;
    assert!(e.stored().is_empty());
}

#[tokio::test]
async fn tasks_added_to_the_file_from_outside_are_live_after_a_reload() {
    let mut e = env(Gated::new(false, &[])).await;
    let mine = task(&e.h, "Mine");
    e.save(&mine).await;

    // A backup import writes the file behind the manager's back.
    let imported = task(&e.h, "Imported");
    ScheduleStore::new(e.schedules.clone())
        .save_all(&[mine.clone(), imported.clone()])
        .unwrap();
    e.h.tx.send(ManagerCmd::ReloadSchedules).unwrap();
    let seen = e.until_tasks(|ts| ts.len() == 2).await;
    let latest = tasks_of(seen.last().unwrap()).unwrap();
    assert!(latest.iter().any(|t| t.id == imported.id));

    // The imported task is not run, or marked missed, just because it was never seen before.
    assert!(latest.iter().all(|t| t.last_outcome.is_none()));

    // A later save from the window keeps it.
    let mut renamed = mine.clone();
    renamed.title = "Renamed".into();
    e.h.tx.send(ManagerCmd::SaveSchedule(renamed)).unwrap();
    e.until_tasks(|ts| ts.iter().any(|t| t.title == "Renamed"))
        .await;
    let stored = e.stored();
    assert_eq!(stored.len(), 2);
    assert!(stored.iter().any(|t| t.id == imported.id));

    // And it can run.
    e.run_now(imported.id);
    e.until_tasks(|ts| {
        ts.iter()
            .any(|t| t.id == imported.id && t.last_outcome == Some(ScheduleStatus::Success))
    })
    .await;
}

#[tokio::test]
async fn a_reload_keeps_the_record_of_a_run_still_going() {
    let provider = Gated::new(true, &["Done."]);
    let mut e = env(provider.clone()).await;
    let t = task(&e.h, "Busy");
    e.save(&t).await;
    e.run_now(t.id);
    e.until_tasks(|ts| ts[0].last_outcome == Some(ScheduleStatus::Running))
        .await;

    // The file on disk still has the run's start; make it forget by rewriting the bare task.
    ScheduleStore::new(e.schedules.clone())
        .save_all(std::slice::from_ref(&t))
        .unwrap();
    e.h.tx.send(ManagerCmd::ReloadSchedules).unwrap();
    let seen = e.until_tasks(|ts| ts.len() == 1).await;
    let latest = tasks_of(seen.last().unwrap()).unwrap();
    assert_eq!(latest[0].last_outcome, Some(ScheduleStatus::Running));
    assert!(latest[0].last_session_id.is_some());

    provider.gate.add_permits(1);
    e.until_tasks(|ts| ts[0].last_outcome == Some(ScheduleStatus::Success))
        .await;
}

#[tokio::test]
async fn a_reload_of_an_unreadable_file_reports_it_and_stops_writing() {
    let mut e = env(Gated::new(false, &[])).await;
    let t = task(&e.h, "Mine");
    e.save(&t).await;
    std::fs::write(&e.schedules, "{ not json").unwrap();
    e.h.tx.send(ManagerCmd::ReloadSchedules).unwrap();
    e.h.until(
        10,
        |ev| matches!(&ev.kind, AppEventKind::Error(m) if m.contains("could not be read")),
    )
    .await;
    let other = task(&e.h, "Other");
    e.h.tx.send(ManagerCmd::SaveSchedule(other)).unwrap();
    e.h.until(
        10,
        |ev| matches!(&ev.kind, AppEventKind::Error(m) if m.contains("read-only")),
    )
    .await;
    assert_eq!(std::fs::read_to_string(&e.schedules).unwrap(), "{ not json");
}
