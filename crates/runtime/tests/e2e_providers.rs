//! The manager over the real `claude` and `agy`. Spends a little quota, so each test is
//! `#[ignore]` and also skips unless `XADE_E2E_AGY=1`:
//!
//! `XADE_E2E_AGY=1 cargo test -p xade-runtime --test e2e_providers -- --ignored --test-threads=1`
//!
//! Cheap models only (`haiku`, `gemini-4-neon` at Low), tiny prompts, a temp store. Every provider
//! conversation a test created is deleted through `delete_session`, even when it fails.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::Harness;
use tokio::sync::oneshot;
use xade_antigravity::AntigravityProvider;
use xade_claude::ClaudeProvider;
use xade_codex::CodexProvider;
use xade_copilot::CopilotProvider;
use xade_core::{AgentProvider, Effort, ProviderEvent, ProviderId, Role, SessionId, SessionStatus};
use xade_grok::GrokProvider;
use xade_opencode::OpenCodeProvider;
use xade_runtime::{AppEvent, AppEventKind, ManagerCmd};

const CLAUDE: &str = "haiku";
const AGY: &str = "gemini-4-neon";
const CODEX: &str = "gpt-6-luna";
const OPENCODE: &str = "opencode-go/glm-5.3-flash";
const GROK: &str = "grok-4.7";
const COPILOT: &str = "auto";
const WAIT: u64 = 180;
const REMEMBER: &str = "Remember the word kiwi. Reply with just: ok";
/// The prompt the app ships for the snapshot turn.
const HANDOFF_PROMPT: &str = include_str!("../../../assets/prompts/fork-handoff.md");
const RESUME_PROMPT: &str = include_str!("../../../assets/prompts/fork-resume.md");
const RECALL: &str = "What word did I ask you to remember? Reply with one word.";

fn enabled() -> bool {
    std::env::var("XADE_E2E_AGY").is_ok_and(|v| v == "1")
}

macro_rules! e2e {
    () => {
        if !enabled() {
            eprintln!("skipped: set XADE_E2E_AGY=1");
            return;
        }
    };
}

/// One at a time: the tests count this process's children.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Conversations seen in `Started` events; dropping deletes them (twice after a panic, since a
/// child still shutting down may write its files once more).
struct Cleanup {
    claude: Arc<ClaudeProvider>,
    agy: Arc<AntigravityProvider>,
    ids: Mutex<Vec<(ProviderId, String)>>,
}

impl Cleanup {
    fn delete_all(&self) {
        for (provider, id) in self.ids.lock().unwrap().iter() {
            let res = match provider {
                ProviderId::Claude => self.claude.delete_session(id),
                ProviderId::Antigravity => self.agy.delete_session(id),
                ProviderId::Codex => CodexProvider::new().delete_session(id),
                ProviderId::OpenCode => OpenCodeProvider::new().delete_session(id),
                ProviderId::Grok => GrokProvider::new().delete_session(id),
                ProviderId::Copilot => CopilotProvider::new().delete_session(id),
                // `xade-runtime` never names `xade-local`; no live test starts one.
                ProviderId::Local => Ok(()),
            };
            if let Err(e) = res {
                eprintln!("could not delete conversation {id}: {e}");
            }
        }
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        self.delete_all();
        if std::thread::panicking() {
            std::thread::sleep(Duration::from_secs(4));
            self.delete_all();
        }
    }
}

struct Ctx {
    h: Harness,
    cleanup: Arc<Cleanup>,
    _dir: tempfile::TempDir,
    _serial: tokio::sync::MutexGuard<'static, ()>,
}

async fn ctx() -> Ctx {
    let serial = SERIAL.lock().await;
    let claude = Arc::new(ClaudeProvider::new());
    let agy = Arc::new(AntigravityProvider::new());
    claude
        .preflight()
        .expect("claude is installed and signed in");
    agy.preflight().expect("agy is installed and signed in");
    let dir = tempfile::tempdir().unwrap();
    let h = common::start_with(dir.path(), vec![claude.clone(), agy.clone()]).await;
    let git = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&h.cwd)
        .status()
        .expect("git");
    assert!(git.success());
    Ctx {
        h,
        cleanup: Arc::new(Cleanup {
            claude,
            agy,
            ids: Mutex::default(),
        }),
        _dir: dir,
        _serial: serial,
    }
}

fn model(p: ProviderId) -> &'static str {
    match p {
        ProviderId::Claude => CLAUDE,
        ProviderId::Antigravity => AGY,
        ProviderId::Codex => CODEX,
        ProviderId::OpenCode => OPENCODE,
        ProviderId::Grok => GROK,
        ProviderId::Copilot => COPILOT,
        ProviderId::Local => "local",
    }
}

/// Antigravity's cheapest level; the other test providers have no effort for these models.
fn effort(p: ProviderId) -> Effort {
    if p == ProviderId::Antigravity {
        Effort::Low
    } else {
        Effort::Default
    }
}

impl Ctx {
    /// Events through the first one `stop` accepts; remembers every conversation started.
    async fn until(&mut self, stop: impl Fn(&AppEvent) -> bool) -> Vec<AppEvent> {
        let evs = self.h.until(WAIT, stop).await;
        for e in &evs {
            if let (
                Some(id),
                AppEventKind::Provider(
                    ProviderEvent::Started {
                        provider_session_id,
                        ..
                    },
                    _,
                ),
            ) = (e.session_id, &e.kind)
            {
                let provider = self.provider_of(id).await;
                let mut ids = self.cleanup.ids.lock().unwrap();
                let key = (provider, provider_session_id.clone());
                if !ids.contains(&key) {
                    ids.push(key);
                }
            }
        }
        evs
    }

    async fn provider_of(&self, id: SessionId) -> ProviderId {
        xade_runtime::flush(&self.h.writer).await;
        self.h.reader.load_session(id).await.unwrap().0.provider_id
    }

    async fn create(&mut self, p: ProviderId) -> SessionId {
        self.h.create_on(p, model(p), effort(p), true);
        let evs = self.until(|e| is_status(e, &SessionStatus::Idle)).await;
        evs.iter()
            .find_map(|e| match &e.kind {
                AppEventKind::SessionCreated(s) => Some(s.id),
                _ => None,
            })
            .expect("SessionCreated")
    }

    /// Sends and returns what the assistant said (lower-cased); the turn must not be an error.
    async fn send(&mut self, id: SessionId, text: &str) -> String {
        self.h
            .tx
            .send(ManagerCmd::Send {
                message_id: None,
                session_id: id,
                text: text.into(),
                delivery: None,
                context: None,
            })
            .unwrap();
        let evs = self.until(|e| is_status(e, &SessionStatus::Idle)).await;
        let turns: Vec<_> = evs
            .iter()
            .filter_map(|e| match &e.kind {
                AppEventKind::Provider(
                    ProviderEvent::TurnComplete {
                        is_error,
                        interrupted,
                        ..
                    },
                    _,
                ) => Some((*is_error, *interrupted)),
                _ => None,
            })
            .collect();
        assert_eq!(turns, [(false, false)], "{evs:?}");
        evs.iter()
            .filter_map(|e| match &e.kind {
                AppEventKind::Provider(ProviderEvent::AssistantText { text }, _) => {
                    Some(text.as_str())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase()
    }

    async fn open(&mut self, id: SessionId) {
        self.h.tx.send(ManagerCmd::Open { session_id: id }).unwrap();
        self.until(|e| is_status(e, &SessionStatus::Idle)).await;
    }

    async fn close(&mut self, id: SessionId) {
        self.h
            .tx
            .send(ManagerCmd::Close { session_id: id })
            .unwrap();
        self.until(|e| is_status(e, &SessionStatus::Closed)).await;
    }

    async fn fork(&mut self, id: SessionId, to: ProviderId) -> SessionId {
        self.h
            .tx
            .send(ManagerCmd::Fork {
                session_id: id,
                provider: to,
                handoff_prompt: HANDOFF_PROMPT.into(),
                resume_prompt: RESUME_PROMPT.into(),
            })
            .unwrap();
        let evs = self
            .until(|e| {
                matches!(
                    e.kind,
                    AppEventKind::SessionForked { .. } | AppEventKind::ForkFailed { .. }
                )
            })
            .await;
        match &evs.last().unwrap().kind {
            AppEventKind::SessionForked { session_id, .. } => *session_id,
            other => panic!("fork failed: {other:?}"),
        }
    }

    /// Every provider child gone after `ShutdownAll`.
    async fn shutdown(&mut self) {
        let (done_tx, done_rx) = oneshot::channel();
        self.h.tx.send(ManagerCmd::ShutdownAll(done_tx)).unwrap();
        tokio::time::timeout(Duration::from_secs(30), done_rx)
            .await
            .expect("shutdown in time")
            .unwrap();
        assert!(
            wait_children(0).await.is_empty(),
            "children left: {:?}",
            children()
        );
    }

    async fn stored_user_texts(&self, id: SessionId) -> Vec<String> {
        xade_runtime::flush(&self.h.writer).await;
        let (_, msgs) = self.h.reader.load_session(id).await.unwrap();
        msgs.into_iter()
            .filter(|m| m.role == Role::User)
            .map(|m| m.content_text)
            .collect()
    }
}

fn is_status(e: &AppEvent, want: &SessionStatus) -> bool {
    matches!(&e.kind, AppEventKind::Status(s) if s == want)
}

/// Pids of this process's children (`claude -p` and `agy acp`; the tests run one at a time).
fn children() -> Vec<u32> {
    let out = Command::new("pgrep")
        .args(["-P", &std::process::id().to_string()])
        .output()
        .expect("pgrep");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .collect()
}

async fn wait_children(want: usize) -> Vec<u32> {
    let start = Instant::now();
    loop {
        let c = children();
        if c.len() == want || start.elapsed() > Duration::from_secs(10) {
            return c;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn agy_conversation(id: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").expect("HOME"))
        .join(".gemini/antigravity-cli/conversations")
        .join(format!("{id}.db"))
}

/// Create, send, close, reopen (dormant) and send again: the resumed session remembers.
async fn resume_keeps_context(p: ProviderId) {
    let mut c = ctx().await;
    let id = c.create(p).await;
    c.send(id, REMEMBER).await;
    c.close(id).await;
    c.open(id).await;
    assert!(
        wait_children(0).await.is_empty(),
        "opening a session starts no process"
    );
    let said = c.send(id, RECALL).await;
    assert!(said.contains("kiwi"), "{said}");
    c.shutdown().await;
}

const BACKGROUND_AGENT: &str = "Launch exactly one subagent with the Agent tool, with \
run_in_background set to true. Tell the subagent: run the bash command `sleep 15`, then reply \
with just: done. After launching it, reply with just: launched. Do not wait for it.";

fn background(e: &AppEvent) -> Option<u32> {
    match &e.kind {
        AppEventKind::Provider(ProviderEvent::BackgroundAgents { running }, _) => Some(*running),
        _ => None,
    }
}

/// A background agent outlives the turn: the session is `Idle` while the agent still runs, the
/// count drops when it ends, and the CLI's own follow-up turn ends `Idle` again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn claude_background_agent_outlives_the_turn() {
    e2e!();
    let mut c = ctx().await;
    let id = c.create(ProviderId::Claude).await;
    c.h.tx
        .send(ManagerCmd::Send {
            message_id: None,
            session_id: id,
            text: BACKGROUND_AGENT.into(),
            delivery: None,
            context: None,
        })
        .unwrap();
    let turn = c.until(|e| is_status(e, &SessionStatus::Idle)).await;
    let counts: Vec<u32> = turn.iter().filter_map(background).collect();
    assert_eq!(
        counts.last(),
        Some(&1),
        "the agent runs past the turn: {turn:?}"
    );

    let ended = c.until(|e| background(e) == Some(0)).await;
    assert!(
        !ended
            .iter()
            .any(|e| is_status(e, &SessionStatus::Streaming)),
        "the session stays Idle while only the agent works: {ended:?}"
    );

    let follow_up = c.until(|e| is_status(e, &SessionStatus::Idle)).await;
    assert!(
        follow_up
            .iter()
            .any(|e| is_status(e, &SessionStatus::Streaming)),
        "the CLI reports the agent's result in a turn of its own: {follow_up:?}"
    );
    assert!(follow_up.iter().all(|e| background(e).is_none()));
    c.shutdown().await;
}

const NESTED_AGENT: &str = "Launch exactly one subagent with the Agent tool, with \
run_in_background set to true. Tell the subagent: start the bash command `sleep 20; echo \
NESTED_DONE` with the Bash tool using run_in_background set to true, then wait for its completion \
notification and reply with what it printed. After launching it, reply with just: launched. Do \
not wait for it.";

/// An agent that hands its wait to its own background shell leaves the CLI's task list while the
/// shell runs. It still counts: the count never drops to 0 for a while (with turns in between)
/// and comes back; it reaches 0 only after the agent reported, and stays there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn claude_agent_waiting_on_its_own_background_shell_stays_counted() {
    e2e!();
    let mut c = ctx().await;
    let id = c.create(ProviderId::Claude).await;
    c.h.tx
        .send(ManagerCmd::Send {
            message_id: None,
            session_id: id,
            text: NESTED_AGENT.into(),
            delivery: None,
            context: None,
        })
        .unwrap();
    let mut seen = Vec::new();
    // Each batch ends with a turn: the launch, then the CLI's own follow-ups. Done once the
    // count is 0 at a turn's end.
    for _ in 0..5 {
        seen.extend(c.until(|e| is_status(e, &SessionStatus::Idle)).await);
        if seen.iter().filter_map(background).next_back() == Some(0) {
            break;
        }
    }
    // A wrong 0 (the agent still waiting on its shell) shows as the agent coming back later: keep
    // listening past the shell's sleep.
    if let Ok(more) = tokio::time::timeout(
        Duration::from_secs(30),
        c.until(|e| background(e).is_some()),
    )
    .await
    {
        seen.extend(more);
        seen.extend(c.until(|e| is_status(e, &SessionStatus::Idle)).await);
    }
    let timeline: Vec<String> = seen
        .iter()
        .filter_map(|e| match &e.kind {
            AppEventKind::Status(s) => Some(format!("{s:?}")),
            AppEventKind::Provider(ProviderEvent::BackgroundAgents { running }, _) => {
                Some(format!("agents={running}"))
            }
            AppEventKind::Provider(ProviderEvent::Subagent { event, .. }, _) => match &**event {
                ProviderEvent::ToolUse {
                    name, input_json, ..
                } => Some(format!("sub:{name} {input_json}")),
                _ => None,
            },
            _ => None,
        })
        .collect();
    eprintln!("{timeline:#?}");
    assert!(
        timeline
            .iter()
            .any(|t| t.starts_with("sub:Bash") && t.contains("\"run_in_background\":true")),
        "the agent ran its shell in the background: {timeline:#?}"
    );
    // A 0 followed by a 1 is allowed only back to back (the CLI empties the list for a moment as
    // it wakes the agent), never with a status change in between.
    let mut zero_at = None;
    for (i, e) in seen.iter().enumerate() {
        match background(e) {
            Some(0) => zero_at = Some(i),
            Some(_) => {
                if let Some(z) = zero_at.take() {
                    assert!(
                        !seen[z..i]
                            .iter()
                            .any(|e| matches!(e.kind, AppEventKind::Status(_))),
                        "the count dropped while the agent waited: {seen:?}"
                    );
                }
            }
            None => {}
        }
    }
    c.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn claude_create_send_close_open_send_resumes_with_context() {
    e2e!();
    resume_keeps_context(ProviderId::Claude).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn antigravity_create_send_close_open_send_resumes_with_context() {
    e2e!();
    resume_keeps_context(ProviderId::Antigravity).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn antigravity_set_model_respawns_and_keeps_the_conversation() {
    e2e!();
    let mut c = ctx().await;
    let id = c.create(ProviderId::Antigravity).await;
    c.send(id, REMEMBER).await;
    let (before, _) = {
        xade_runtime::flush(&c.h.writer).await;
        let (row, _) = c.h.reader.load_session(id).await.unwrap();
        (row.provider_session_id, row.model_id)
    };
    let pids = wait_children(1).await;
    assert_eq!(pids.len(), 1);

    c.h.tx
        .send(ManagerCmd::SetModel {
            session_id: id,
            model_id: "gemini-4-hydrogen".into(),
        })
        .unwrap();
    // The respawn happens at once (the session is idle); wait for the new child.
    let start = Instant::now();
    while children() == pids && start.elapsed() < Duration::from_secs(15) {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_ne!(children(), pids, "a new process after the model change");
    let said = c.send(id, RECALL).await;
    assert!(said.contains("kiwi"), "{said}");
    xade_runtime::flush(&c.h.writer).await;
    let (row, _) = c.h.reader.load_session(id).await.unwrap();
    assert_eq!(row.model_id, "gemini-4-hydrogen");
    assert_eq!(row.provider_session_id, before, "same conversation");
    c.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn delete_session_removes_the_antigravity_conversation() {
    e2e!();
    let mut c = ctx().await;
    let id = c.create(ProviderId::Antigravity).await;
    c.send(id, "Reply with just: ok").await;
    xade_runtime::flush(&c.h.writer).await;
    let psid =
        c.h.reader
            .load_session(id)
            .await
            .unwrap()
            .0
            .provider_session_id
            .expect("provider session id");
    assert!(agy_conversation(&psid).exists());
    c.h.tx
        .send(ManagerCmd::DeleteSession { session_id: id })
        .unwrap();
    c.until(|e| matches!(e.kind, AppEventKind::SessionDeleted { .. }))
        .await;
    assert!(!agy_conversation(&psid).exists(), "conversation file gone");
    c.shutdown().await;
}

/// Names of the conversations the providers hold for the test's folder (Claude) and in
/// total (agy, whose files are not tied to a folder): a throwaway one left behind shows up.
fn conversations(c: &Ctx) -> (Vec<String>, Vec<String>) {
    let home = PathBuf::from(std::env::var_os("HOME").expect("HOME"));
    let key: String =
        c.h.cwd
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| {
                n.to_string_lossy()
                    .chars()
                    .filter(|c| c.is_alphanumeric())
                    .collect()
            })
            .unwrap_or_default();
    let names = |dir: &std::path::Path, ext: &str| -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == ext))
            .map(|p| p.display().to_string())
            .collect();
        v.sort();
        v
    };
    let mut claude = Vec::new();
    for project in std::fs::read_dir(home.join(".claude/projects"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name: String = project
            .file_name()
            .to_string_lossy()
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect();
        if !key.is_empty() && name.contains(&key) {
            claude.extend(names(&project.path(), "jsonl"));
        }
    }
    (
        claude,
        names(&home.join(".gemini/antigravity-cli/conversations"), "db"),
    )
}

/// Fork `from` to `to`: the copy shows the history and the first send answers from it.
async fn fork_recalls(from: ProviderId, to: ProviderId) {
    let mut c = ctx().await;
    let src = c.create(from).await;
    c.send(src, REMEMBER).await;
    let before = conversations(&c);
    let new = c.fork(src, to).await;
    // The snapshot turn ran and its throwaway conversation is gone again.
    assert_eq!(
        conversations(&c),
        before,
        "a snapshot conversation was left behind"
    );
    let snapshot = c.h.forks.join(format!("{}.snapshot.md", new.0));
    let text = std::fs::read_to_string(&snapshot).expect("snapshot file written");
    assert!(
        text.to_lowercase().contains("kiwi"),
        "snapshot lacks the state: {text}"
    );
    {
        xade_runtime::flush(&c.h.writer).await;
        let (row, msgs) = c.h.reader.load_session(new).await.unwrap();
        assert_eq!(row.provider_id, to);
        assert_eq!(row.provider_session_id, None);
        assert_eq!(
            msgs.len(),
            c.h.reader.load_session(src).await.unwrap().1.len()
        );
    }
    c.open(new).await;
    // A fork starts on the target's default model; keep the run cheap.
    c.h.tx
        .send(ManagerCmd::SetModel {
            session_id: new,
            model_id: model(to).into(),
        })
        .unwrap();
    c.h.tx
        .send(ManagerCmd::SetEffort {
            session_id: new,
            effort: effort(to),
        })
        .unwrap();
    let said = c.send(new, RECALL).await;
    assert!(
        said.contains("kiwi"),
        "fork did not answer from the history: {said}"
    );

    // The hand-off is not a message, and a later send needs none: the provider kept the turn.
    let users = c.stored_user_texts(new).await;
    assert_eq!(
        users,
        [REMEMBER, RECALL],
        "only the user's own text is stored"
    );
    let (row, _) = c.h.reader.load_session(new).await.unwrap();
    assert!(row.provider_session_id.is_some());
    let said = c
        .send(
            new,
            "How many questions have I asked you in total? Reply with just a number.",
        )
        .await;
    assert!(!said.is_empty());
    c.close(new).await;
    c.open(new).await;
    let said = c.send(new, RECALL).await;
    assert!(said.contains("kiwi"), "{said}");
    c.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn fork_claude_to_antigravity_answers_from_the_copied_history() {
    e2e!();
    fork_recalls(ProviderId::Claude, ProviderId::Antigravity).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn fork_antigravity_to_claude_answers_from_the_copied_history() {
    e2e!();
    fork_recalls(ProviderId::Antigravity, ProviderId::Claude).await;
}
