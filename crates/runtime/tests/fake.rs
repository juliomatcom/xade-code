#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, oneshot};
use xade_core::{
    AgentProvider, Effort, ImportedMessage, ImportedSession, ModelOption, ProviderError,
    ProviderEvent, ProviderId, QuotaKind, QuotaWindow, Role, SessionCommand, SessionHandle,
    SessionStatus, SpawnConfig, UsageTotals,
};
use xade_runtime::{AppEventKind, ManagerCmd};

/// Replies to every prompt with a scripted turn: text, one tool call, a final answer. A
/// session it starts anew gets its own provider session id (the first is "fake-session").
struct FakeProvider {
    id: ProviderId,
    models: Vec<ModelOption>,
    spawns: Mutex<Vec<SpawnConfig>>,
    prompts: Arc<Mutex<Vec<String>>>,
    started: AtomicUsize,
    /// How the next prompt goes instead of the scripted turn.
    next_turn: Arc<Mutex<Option<Turn>>>,
    /// Provider session ids `delete_session` was called with.
    deleted: Mutex<Vec<String>>,
    /// Answers to permission requests: request id and whether it was allowed.
    responses: Arc<Mutex<Vec<(String, bool)>>>,
    /// The changed input each of those answers came with.
    updated_inputs: Arc<Mutex<Vec<Option<String>>>>,
    delete_fails: AtomicBool,
    /// Calls of `delete_session`, failed ones included.
    delete_calls: AtomicUsize,
    /// The next `spawn` panics.
    spawn_panics: AtomicBool,
    /// What `import_sessions` returns.
    import: Mutex<Vec<ImportedSession>>,
    /// What `respawn_on_auto_change` answers.
    respawns_on_auto: AtomicBool,
    /// What `computer_use_follows_auto` answers.
    computer_follows_auto: AtomicBool,
    /// What `supports_tools` answers.
    supports_tools: AtomicBool,
    /// What `supports_instructions` answers.
    instructions_supported: AtomicBool,
    /// What `instructions_apply_on_resume` answers.
    instructions_apply_resume: AtomicBool,
    /// Simulates a provider whose instruction-file/config write failed at spawn.
    instructions_write_fails: AtomicBool,
    /// How many prompts exit with an error before any output.
    exit_before_output: Arc<AtomicUsize>,
    /// When set, an exit before output emits an error TurnComplete between Error and Exited.
    exit_with_turn_complete: Arc<AtomicBool>,
    /// How long the process takes to go after its last words, in milliseconds.
    exit_takes: Arc<AtomicUsize>,
    /// What an exit before output says, instead of its own text.
    exit_says: Arc<Mutex<Option<String>>>,
    /// How many spawns exit immediately before any prompt arrives.
    exit_on_spawn: Arc<AtomicUsize>,
    /// An interrupt of a held turn exits with an error instead of ending the turn.
    exit_on_interrupt: Arc<AtomicBool>,
    /// The scripted turn's answer text instead of "pong".
    answer: Arc<Mutex<Option<String>>>,
}

#[derive(Clone, Copy)]
enum Turn {
    /// Stopped before any session was started (no `Started`).
    StopBeforeStart,
    /// `Started`, then stopped with no output.
    StartedThenStop,
    /// Ends in error with no output (no Error event, no Exited).
    ErrorNoOutput,
    /// Emits an Error event, then an error TurnComplete, without exiting.
    ErrorTurnNoExit,
    /// No reply until an interrupt, which ends the turn stopped.
    Hold,
    /// `Started`, then a normal turn with no text.
    EmptyAnswer,
    /// `Started`, a permission request, and only after its answer a text and the end.
    AskPermission,
    /// `Started`, then no reply at all until shut down.
    StartedThenHold,
    /// `Started`, a `computer` type call and a screenshot result, then the end.
    Computer,
    /// `Started`, some text, then the turn ends as given.
    Partial { is_error: bool, interrupted: bool },
    /// Waits for a second prompt, then exits with an error before any output.
    ExitOnSecondPrompt,
}

fn turn_complete(is_error: bool, interrupted: bool) -> ProviderEvent {
    ProviderEvent::TurnComplete {
        usage: UsageTotals::default(),
        is_error,
        interrupted,
    }
}

impl Default for FakeProvider {
    fn default() -> Self {
        Self::new(ProviderId::Claude)
    }
}

impl FakeProvider {
    fn new(id: ProviderId) -> Self {
        Self {
            id,
            models: Vec::new(),
            spawns: Mutex::default(),
            prompts: Arc::default(),
            started: AtomicUsize::new(0),
            next_turn: Arc::default(),
            deleted: Mutex::default(),
            responses: Arc::default(),
            updated_inputs: Arc::default(),
            delete_fails: AtomicBool::new(false),
            delete_calls: AtomicUsize::new(0),
            spawn_panics: AtomicBool::new(false),
            import: Mutex::default(),
            respawns_on_auto: AtomicBool::new(false),
            computer_follows_auto: AtomicBool::new(false),
            supports_tools: AtomicBool::new(false),
            instructions_supported: AtomicBool::new(false),
            instructions_apply_resume: AtomicBool::new(false),
            instructions_write_fails: AtomicBool::new(false),
            exit_before_output: Arc::new(AtomicUsize::new(0)),
            exit_with_turn_complete: Arc::new(AtomicBool::new(false)),
            exit_takes: Arc::default(),
            exit_says: Arc::default(),
            exit_on_spawn: Arc::new(AtomicUsize::new(0)),
            exit_on_interrupt: Arc::new(AtomicBool::new(false)),
            answer: Arc::default(),
        }
    }

    fn prompts(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }
}

impl AgentProvider for FakeProvider {
    fn id(&self) -> ProviderId {
        self.id
    }
    fn display_name(&self) -> &'static str {
        "Fake"
    }
    fn models(&self) -> Vec<ModelOption> {
        self.models.clone()
    }
    fn default_model(&self) -> String {
        "fake".into()
    }
    fn effort_levels(&self) -> Vec<Effort> {
        vec![Effort::Default]
    }
    fn preflight(&self) -> Result<(), ProviderError> {
        Ok(())
    }
    fn import_sessions(&self) -> Vec<ImportedSession> {
        self.import.lock().unwrap().clone()
    }
    fn respawn_on_auto_change(&self) -> bool {
        self.respawns_on_auto.load(Ordering::SeqCst)
    }
    fn computer_use_follows_auto(&self) -> bool {
        self.computer_follows_auto.load(Ordering::SeqCst)
    }
    fn supports_tools(&self) -> bool {
        self.supports_tools.load(Ordering::SeqCst)
    }
    fn supports_instructions(&self) -> bool {
        self.instructions_supported.load(Ordering::SeqCst)
    }
    fn instructions_apply_on_resume(&self) -> bool {
        self.instructions_apply_resume.load(Ordering::SeqCst)
    }
    fn delete_session(&self, provider_session_id: &str) -> Result<(), ProviderError> {
        self.delete_calls.fetch_add(1, Ordering::SeqCst);
        if self.delete_fails.load(Ordering::SeqCst) {
            return Err(ProviderError::Protocol("disk on fire".into()));
        }
        self.deleted
            .lock()
            .unwrap()
            .push(provider_session_id.to_string());
        Ok(())
    }
    fn spawn(&self, cfg: SpawnConfig) -> Result<SessionHandle, ProviderError> {
        assert!(!self.spawn_panics.swap(false, Ordering::SeqCst), "boom");
        let instructions_delivered =
            cfg.instructions.is_some() && !self.instructions_write_fails.load(Ordering::SeqCst);
        let model_id = cfg.model_id.clone();
        let n = self.started.fetch_add(1, Ordering::SeqCst);
        let psid = cfg.resume.clone().unwrap_or_else(|| match n {
            0 => "fake-session".to_string(),
            n => format!("fake-session-{n}"),
        });
        let prompts = self.prompts.clone();
        let next_turn = self.next_turn.clone();
        let responses = self.responses.clone();
        let updated_inputs = self.updated_inputs.clone();
        let answer = self.answer.clone();
        let exit_before_output = self.exit_before_output.clone();
        let exit_with_turn_complete = self.exit_with_turn_complete.clone();
        let exit_takes = self.exit_takes.clone();
        let exit_says = self.exit_says.clone();
        let exit_on_spawn = self.exit_on_spawn.clone();
        let exit_on_interrupt = self.exit_on_interrupt.clone();
        self.spawns.lock().unwrap().push(cfg);
        let (commands, mut cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, events) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let exit_now = |msg: &str| {
                let said = exit_says.lock().unwrap().clone();
                let _ = ev_tx.send(ProviderEvent::Error(said.unwrap_or_else(|| msg.into())));
                if exit_with_turn_complete.load(Ordering::SeqCst) {
                    let _ = ev_tx.send(turn_complete(true, false));
                }
                let (ev_tx, takes) = (ev_tx.clone(), exit_takes.load(Ordering::SeqCst));
                async move {
                    tokio::time::sleep(std::time::Duration::from_millis(takes as u64)).await;
                    let _ = ev_tx.send(ProviderEvent::Exited { code: Some(1) });
                }
            };
            if exit_on_spawn
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
            {
                let _ = ev_tx.send(ProviderEvent::Error("provider exited at startup".into()));
                let _ = ev_tx.send(ProviderEvent::Exited { code: Some(1) });
                return;
            }
            let mut holding = false;
            let mut asking = false;
            let mut exit_on_next_prompt = false;
            while let Some(cmd) = cmd_rx.recv().await {
                match cmd {
                    SessionCommand::SendPrompt(text) => {
                        prompts.lock().unwrap().push(text);
                        if exit_on_next_prompt {
                            exit_now("provider exited before output").await;
                            return;
                        }
                        if exit_before_output
                            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                            .is_ok()
                        {
                            exit_now("provider exited before output").await;
                            return;
                        }
                        if holding {
                            continue;
                        }
                        let turn = next_turn.lock().unwrap().take();
                        match turn {
                            Some(Turn::StopBeforeStart) => {
                                let _ = ev_tx.send(turn_complete(false, true));
                                continue;
                            }
                            Some(Turn::StartedThenStop) => {
                                let _ = ev_tx.send(ProviderEvent::Started {
                                    provider_session_id: psid.clone(),
                                    model_id: model_id.clone(),
                                });
                                let _ = ev_tx.send(turn_complete(false, true));
                                continue;
                            }
                            Some(Turn::ErrorNoOutput) => {
                                let _ = ev_tx.send(turn_complete(true, false));
                                continue;
                            }
                            Some(Turn::ErrorTurnNoExit) => {
                                let _ =
                                    ev_tx.send(ProviderEvent::Error("provider turn failed".into()));
                                let _ = ev_tx.send(turn_complete(true, false));
                                continue;
                            }
                            Some(Turn::Hold) => {
                                holding = true;
                                continue;
                            }
                            Some(Turn::StartedThenHold) => {
                                let _ = ev_tx.send(ProviderEvent::Started {
                                    provider_session_id: psid.clone(),
                                    model_id: model_id.clone(),
                                });
                                continue;
                            }
                            Some(Turn::Partial {
                                is_error,
                                interrupted,
                            }) => {
                                let _ = ev_tx.send(ProviderEvent::Started {
                                    provider_session_id: psid.clone(),
                                    model_id: model_id.clone(),
                                });
                                let _ = ev_tx.send(ProviderEvent::AssistantText {
                                    text: "partial".into(),
                                });
                                let _ = ev_tx.send(turn_complete(is_error, interrupted));
                                continue;
                            }
                            Some(Turn::EmptyAnswer) => {
                                let _ = ev_tx.send(ProviderEvent::Started {
                                    provider_session_id: psid.clone(),
                                    model_id: model_id.clone(),
                                });
                                let _ = ev_tx.send(turn_complete(false, false));
                                continue;
                            }
                            Some(Turn::AskPermission) => {
                                asking = true;
                                let _ = ev_tx.send(ProviderEvent::Started {
                                    provider_session_id: psid.clone(),
                                    model_id: model_id.clone(),
                                });
                                let _ = ev_tx.send(ProviderEvent::PermissionRequest {
                                    request_id: "r1".into(),
                                    tool_use_id: "t9".into(),
                                    tool_name: "Bash".into(),
                                    input_json: r#"{"command":"ls"}"#.into(),
                                });
                                continue;
                            }
                            Some(Turn::ExitOnSecondPrompt) => {
                                exit_on_next_prompt = true;
                                continue;
                            }
                            Some(Turn::Computer) => {
                                let data = "iVBORw0KGgo".repeat(100);
                                for ev in [
                                    ProviderEvent::Started {
                                        provider_session_id: psid.clone(),
                                        model_id: model_id.clone(),
                                    },
                                    ProviderEvent::ToolUse {
                                        tool_use_id: "c1".into(),
                                        name: "mcp__xade_computer__computer".into(),
                                        input_json: r#"{"action":"type","text":"hunter2"}"#.into(),
                                    },
                                    ProviderEvent::ToolResult {
                                        tool_use_id: "c1".into(),
                                        output: format!("[screenshot 1280x800] {data}"),
                                        is_error: false,
                                        structured_json: Some(format!(r#"[{{"data":"{data}"}}]"#)),
                                    },
                                    turn_complete(false, false),
                                ] {
                                    let _ = ev_tx.send(ev);
                                }
                                continue;
                            }
                            None => {}
                        }
                        let script = [
                            ProviderEvent::Started {
                                provider_session_id: psid.clone(),
                                model_id: model_id.clone(),
                            },
                            ProviderEvent::TextDelta("po".into()),
                            ProviderEvent::TextDelta("ng".into()),
                            ProviderEvent::ToolUse {
                                tool_use_id: "t1".into(),
                                name: "Read".into(),
                                input_json: r#"{"file_path":"a.rs"}"#.into(),
                            },
                            ProviderEvent::ToolResult {
                                tool_use_id: "t1".into(),
                                output: "contents".into(),
                                is_error: false,
                                structured_json: Some(r#"{"x":1}"#.into()),
                            },
                            ProviderEvent::AssistantText {
                                text: answer
                                    .lock()
                                    .unwrap()
                                    .clone()
                                    .unwrap_or_else(|| "pong".into()),
                            },
                            ProviderEvent::Quota(QuotaWindow {
                                kind: QuotaKind::FiveHour,
                                utilization_pct: 42.0,
                                resets_at: None,
                            }),
                            ProviderEvent::TurnComplete {
                                usage: UsageTotals {
                                    input_tokens: 10,
                                    output_tokens: 5,
                                    cost_usd: 0.25,
                                    context_tokens_used: 100,
                                    context_window_max: 1000,
                                    ..Default::default()
                                },
                                is_error: false,
                                interrupted: false,
                            },
                        ];
                        for ev in script {
                            let _ = ev_tx.send(ev);
                        }
                    }
                    SessionCommand::RespondPermission {
                        request_id,
                        allow,
                        updated_input,
                    } if asking => {
                        asking = false;
                        responses.lock().unwrap().push((request_id, allow));
                        updated_inputs.lock().unwrap().push(updated_input);
                        let _ = ev_tx.send(ProviderEvent::AssistantText {
                            text: "after the denial".into(),
                        });
                        let _ = ev_tx.send(turn_complete(false, false));
                    }
                    SessionCommand::Interrupt if holding => {
                        holding = false;
                        if exit_on_interrupt.swap(false, Ordering::SeqCst) {
                            let _ = ev_tx
                                .send(ProviderEvent::Error("provider exited after stop".into()));
                            let _ = ev_tx.send(ProviderEvent::Exited { code: Some(1) });
                            return;
                        }
                        let _ = ev_tx.send(turn_complete(false, true));
                    }
                    SessionCommand::Shutdown => {
                        let _ = ev_tx.send(ProviderEvent::Exited { code: Some(0) });
                        return;
                    }
                    _ => {}
                }
            }
        });
        Ok(SessionHandle {
            commands,
            events,
            instructions_delivered,
        })
    }
}

#[tokio::test]
async fn create_send_close_open_resume() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(FakeProvider::default());
    let mut h = common::start(dir.path(), provider.clone()).await;

    h.create("haiku");
    let ev = h.until_status(5, SessionStatus::Idle).await;
    let session = ev
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::SessionCreated(s) => Some(s.clone()),
            _ => None,
        })
        .expect("SessionCreated");
    let id = session.id;

    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: id,
        text: "Say pong\nsecond line".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    let ev = h.until_status(5, SessionStatus::Idle).await;
    assert_eq!(
        common::statuses(&ev),
        vec![SessionStatus::Streaming, SessionStatus::Idle]
    );
    assert!(ev.iter().any(|e| matches!(
        &e.kind,
        AppEventKind::Quota(q) if e.session_id.is_none() && q.utilization_pct == 42.0
    )));
    assert!(ev.iter().any(|e| matches!(
        &e.kind,
        AppEventKind::Provider(ProviderEvent::TextDelta(_), _)
    )));

    xade_runtime::flush(&h.writer).await;
    let quota = h.reader.load_quota().await.unwrap();
    assert_eq!(quota.len(), 1);
    assert_eq!(
        (quota[0].kind, quota[0].utilization_pct),
        (QuotaKind::FiveHour, 42.0)
    );
    let (row, msgs) = h.reader.load_session(id).await.unwrap();
    assert_eq!(row.title, "Say pong");
    assert_eq!(row.origin, xade_core::SessionOrigin::Xade);
    assert_eq!(row.provider_session_id.as_deref(), Some("fake-session"));
    assert_eq!(row.usage.input_tokens, 10);
    assert_eq!(row.usage.context_window_max, 1000);
    let roles: Vec<_> = msgs.iter().map(|m| m.role).collect();
    assert_eq!(
        roles,
        vec![
            Role::User,
            Role::ToolCall,
            Role::ToolResult,
            Role::Assistant
        ]
    );
    assert_eq!(
        msgs.iter().map(|m| m.seq).collect::<Vec<_>>(),
        vec![1, 2, 3, 4]
    );
    assert_eq!(msgs[2].tool_payload_json.as_deref(), Some(r#"{"x":1}"#));
    assert_eq!(msgs[3].content_text, "pong");

    // Close, then reopen: resumes with the stored provider session id; seq continues.
    h.tx.send(ManagerCmd::Close { session_id: id }).unwrap();
    h.until_status(5, SessionStatus::Closed).await;
    h.tx.send(ManagerCmd::Open { session_id: id }).unwrap();
    let ev = h.until_status(5, SessionStatus::Idle).await;
    assert!(ev.iter().any(|e| matches!(
        &e.kind,
        AppEventKind::SessionOpened { messages, .. } if messages.len() == 4
    )));
    // Opening starts no process; settings changed meanwhile apply to the first spawn.
    let spawned_before = provider.spawns.lock().unwrap().len();
    h.tx.send(ManagerCmd::SetModel {
        session_id: id,
        model_id: "haiku".into(),
    })
    .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(provider.spawns.lock().unwrap().len(), spawned_before);

    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: id,
        text: "again".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    h.until_status(5, SessionStatus::Idle).await;
    {
        let spawns = provider.spawns.lock().unwrap();
        assert_eq!(spawns.len(), spawned_before + 1);
        let last = spawns.last().unwrap();
        assert_eq!(last.resume.as_deref(), Some("fake-session"));
        assert_eq!(last.model_id, "haiku");
    }
    xade_runtime::flush(&h.writer).await;
    let (_, msgs) = h.reader.load_session(id).await.unwrap();
    assert_eq!(msgs.len(), 8);
    assert_eq!(msgs.last().unwrap().seq, 8);

    // A model change is applied by respawning with resume.
    h.tx.send(ManagerCmd::SetModel {
        session_id: id,
        model_id: "opus".into(),
    })
    .unwrap();
    for _ in 0..50 {
        if provider.spawns.lock().unwrap().last().unwrap().model_id == "opus" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    xade_runtime::flush(&h.writer).await;
    {
        let spawns = provider.spawns.lock().unwrap();
        let last = spawns.last().unwrap();
        assert_eq!(last.model_id, "opus");
        assert_eq!(last.resume.as_deref(), Some("fake-session"));
    }

    let (done_tx, done_rx) = oneshot::channel();
    h.tx.send(ManagerCmd::ShutdownAll(done_tx)).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), done_rx)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn context_goes_to_the_provider_but_not_into_the_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(FakeProvider::default());
    let mut h = common::start(dir.path(), provider.clone()).await;

    h.create("haiku");
    let ev = h.until_status(5, SessionStatus::Idle).await;
    let id = ev
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::SessionCreated(s) => Some(s.id),
            _ => None,
        })
        .expect("SessionCreated");

    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: id,
        text: "fix it".into(),
        delivery: None,
        context: Some("<ide_opened_file>a.rs</ide_opened_file>".into()),
    })
    .unwrap();
    h.until_status(5, SessionStatus::Idle).await;
    xade_runtime::flush(&h.writer).await;

    assert_eq!(
        *provider.prompts.lock().unwrap(),
        vec!["<ide_opened_file>a.rs</ide_opened_file>\nfix it".to_string()]
    );
    let (row, msgs) = h.reader.load_session(id).await.unwrap();
    assert_eq!(row.title, "fix it");
    let user = msgs.iter().find(|m| m.role == Role::User).unwrap();
    assert_eq!(user.content_text, "fix it");
}

#[tokio::test]
async fn file_mentions_stay_hash_when_stored_and_reach_the_provider_as_at() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(FakeProvider::default());
    let mut h = common::start(dir.path(), provider.clone()).await;
    std::fs::write(h.cwd.join("a.rs"), "fn main() {}").unwrap();

    h.create("haiku");
    let ev = h.until_status(5, SessionStatus::Idle).await;
    let id = ev
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::SessionCreated(s) => Some(s.id),
            _ => None,
        })
        .expect("SessionCreated");

    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: id,
        text: "review #a.rs and #missing.rs".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    h.until_status(5, SessionStatus::Idle).await;
    xade_runtime::flush(&h.writer).await;

    assert_eq!(
        *provider.prompts.lock().unwrap(),
        vec!["review @a.rs and #missing.rs".to_string()]
    );
    let (_, msgs) = h.reader.load_session(id).await.unwrap();
    let user = msgs.iter().find(|m| m.role == Role::User).unwrap();
    assert_eq!(user.content_text, "review #a.rs and #missing.rs");
}

#[tokio::test]
async fn a_session_is_stored_only_once_a_message_is_sent() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(FakeProvider::default());
    let mut h = common::start(dir.path(), provider.clone()).await;

    // Configured but never written in: nothing is stored, closed or not.
    let empty = create(&mut h, ProviderId::Claude).await;
    rename(&h, empty, "never used");
    close(&mut h, empty).await;
    xade_runtime::flush(&h.writer).await;
    let page = h.reader.list_sessions(None, None, 0, 24).await.unwrap();
    assert_eq!(page.total, 0);

    // What was chosen before the first message is in the row it creates.
    let id = create(&mut h, ProviderId::Claude).await;
    rename(&h, id, "chosen");
    h.tx.send(ManagerCmd::SetAutoMode {
        session_id: id,
        on: false,
    })
    .unwrap();
    h.tx.send(ManagerCmd::SetModel {
        session_id: id,
        model_id: "opus".into(),
    })
    .unwrap();
    h.tx.send(ManagerCmd::SetEffort {
        session_id: id,
        effort: Effort::High,
    })
    .unwrap();
    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: id,
        text: "hello".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    // The row is readable by the time the UI hears of it, with no flush of ours.
    h.until(5, |e| matches!(e.kind, AppEventKind::SessionStored))
        .await;
    let (row, msgs) = h.reader.load_session(id).await.unwrap();
    assert_eq!(
        (row.title.as_str(), row.model_id.as_str(), row.effort),
        ("chosen", "opus", Effort::High)
    );
    assert!(!row.auto_mode);
    assert_eq!(row.sent_model_id, "opus");
    assert_eq!(msgs[0].content_text, "hello");
    let page = h.reader.list_sessions(None, None, 0, 24).await.unwrap();
    assert_eq!(page.total, 1);
}

// ----- fork -----

use common::Harness;
use xade_core::SessionId;

fn pair() -> (Arc<FakeProvider>, Arc<FakeProvider>) {
    (
        Arc::new(FakeProvider::new(ProviderId::Claude)),
        Arc::new(FakeProvider::new(ProviderId::Antigravity)),
    )
}

async fn both(dir: &std::path::Path) -> (Harness, Arc<FakeProvider>, Arc<FakeProvider>) {
    let (claude, agy) = pair();
    let h = common::start_with(dir, vec![claude.clone(), agy.clone()]).await;
    (h, claude, agy)
}

async fn create(h: &mut Harness, provider: ProviderId) -> SessionId {
    h.create_on(provider, "m", Effort::Default, true);
    let ev = h.until_status(5, SessionStatus::Idle).await;
    ev.iter()
        .find_map(|e| match &e.kind {
            AppEventKind::SessionCreated(s) => Some(s.id),
            _ => None,
        })
        .expect("SessionCreated")
}

async fn send(h: &mut Harness, id: SessionId, text: &str) {
    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: id,
        text: text.into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    h.until_status(5, SessionStatus::Idle).await;
}

async fn open(h: &mut Harness, id: SessionId) {
    h.tx.send(ManagerCmd::Open { session_id: id }).unwrap();
    h.until_status(5, SessionStatus::Idle).await;
}

async fn close(h: &mut Harness, id: SessionId) {
    h.tx.send(ManagerCmd::Close { session_id: id }).unwrap();
    h.until_status(5, SessionStatus::Closed).await;
}

async fn title_of(h: &Harness, id: SessionId) -> String {
    xade_runtime::flush(&h.writer).await;
    h.reader.load_session(id).await.unwrap().0.title
}

fn rename(h: &Harness, id: SessionId, title: &str) {
    h.tx.send(ManagerCmd::Rename {
        session_id: id,
        title: title.into(),
    })
    .unwrap();
}

#[tokio::test]
async fn a_rename_sticks_live_and_dormant_and_the_first_send_does_not_override_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, _agy) = both(dir.path()).await;
    let id = create(&mut h, ProviderId::Claude).await;

    // Live and still untitled: the first send must not derive a title over the chosen one.
    rename(&h, id, "  My name  ");
    send(&mut h, id, "fix the bug").await;
    assert_eq!(title_of(&h, id).await, "My name");

    // Empty names are ignored.
    rename(&h, id, "   ");
    send(&mut h, id, "again").await;
    assert_eq!(title_of(&h, id).await, "My name");

    // Dormant: stored, and kept after waking. The manager handles the command asynchronously,
    // so wait for the title to land instead of reading it once.
    close(&mut h, id).await;
    open(&mut h, id).await;
    rename(&h, id, "Dormant name");
    let start = std::time::Instant::now();
    while title_of(&h, id).await != "Dormant name" {
        assert!(start.elapsed().as_secs() < 5, "the rename never landed");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    send(&mut h, id, "wake up").await;
    assert_eq!(title_of(&h, id).await, "Dormant name");
}

const NOTE: &str = "[note]";

#[tokio::test]
async fn a_new_conversation_gets_the_preamble_until_the_provider_answers() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
        .unwrap();
    let id = create(&mut h, ProviderId::Claude).await;
    *claude.next_turn.lock().unwrap() = Some(Turn::ErrorNoOutput);
    send(&mut h, id, "first").await;
    send(&mut h, id, "again").await;
    send(&mut h, id, "third").await;
    assert_eq!(
        claude.prompts(),
        ["[note]\nfirst", "[note]\nagain", "third"]
    );
    xade_runtime::flush(&h.writer).await;
    let (_, msgs) = h.reader.load_session(id).await.unwrap();
    assert_eq!(msgs[0].content_text, "first", "never stored");

    // A resumed conversation never gets it.
    close(&mut h, id).await;
    open(&mut h, id).await;
    send(&mut h, id, "resumed").await;
    assert_eq!(claude.prompts()[3], "resumed");
}

#[tokio::test]
async fn a_new_conversation_gets_the_checks_prompt_once_after_rich_output() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    h.tx.send(ManagerCmd::SetPreamble(Some("[rich]".into())))
        .unwrap();
    h.tx.send(ManagerCmd::SetChecksPrompt(Some("[checks]".into())))
        .unwrap();
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "first").await;
    send(&mut h, id, "second").await;
    assert_eq!(
        claude.prompts(),
        ["[rich]\n\n[checks]\nfirst", "second"],
        "the checks prompt goes once with the fresh conversation"
    );
    close(&mut h, id).await;
    open(&mut h, id).await;
    send(&mut h, id, "resumed").await;
    assert_eq!(claude.prompts()[2], "resumed");

    // Rich output off: the checks prompt is still sent, alone.
    h.tx.send(ManagerCmd::SetPreamble(None)).unwrap();
    let second = create(&mut h, ProviderId::Claude).await;
    send(&mut h, second, "third").await;
    assert_eq!(claude.prompts()[3], "[checks]\nthird");
    assert!(claude
        .spawns
        .lock()
        .unwrap()
        .iter()
        .all(|c| c.instructions.is_none()));
}

#[tokio::test]
async fn native_instructions_go_to_the_provider_once_per_spawn_and_not_the_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    claude.instructions_supported.store(true, Ordering::SeqCst);
    h.tx.send(ManagerCmd::SetPreamble(Some("[rich]".into())))
        .unwrap();
    h.tx.send(ManagerCmd::SetChecksPrompt(Some("[checks]".into())))
        .unwrap();
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "first").await;
    assert_eq!(
        claude.prompts(),
        ["first"],
        "top instructions go through the channel, not the first message"
    );
    {
        let spawns = claude.spawns.lock().unwrap();
        assert_eq!(spawns.len(), 1);
        assert_eq!(
            spawns[0].instructions.as_deref(),
            Some("[rich]\n\n[checks]")
        );
        assert!(spawns[0].resume.is_none());
    }
    close(&mut h, id).await;
    open(&mut h, id).await;
    send(&mut h, id, "resumed").await;
    assert_eq!(claude.prompts()[1], "resumed");
    let spawns = claude.spawns.lock().unwrap();
    assert_eq!(spawns.len(), 2);
    assert!(spawns[1].resume.is_some());
    assert_eq!(
        spawns[1].instructions.as_deref(),
        Some("[rich]\n\n[checks]")
    );
}

#[tokio::test]
async fn a_leading_slash_command_goes_alone_and_the_preamble_follows() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
        .unwrap();
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "/compact now").await;
    send(&mut h, id, "/tmp/a.rs is broken").await;
    assert_eq!(
        claude.prompts(),
        ["/compact now", "[note]\n/tmp/a.rs is broken"]
    );
}

#[tokio::test]
async fn a_fork_gets_the_preamble_after_its_handoff() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, agy) = both(dir.path()).await;
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "remember the word apple").await;
    close(&mut h, src).await;
    h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
        .unwrap();
    let new = fork(&mut h, src, ProviderId::Antigravity).await;
    open(&mut h, new).await;
    *agy.next_turn.lock().unwrap() = Some(Turn::ErrorNoOutput);
    send(&mut h, new, "go").await;
    send(&mut h, new, "retry").await;
    let first = format!("[note]\n{}", snapshot_line(&h, new));
    assert_eq!(
        agy.prompts(),
        [format!("{first}\ngo"), format!("{first}\nretry")]
    );
}

#[tokio::test]
async fn checks_start_off_notice_once_and_toggle_notice_only_on_next_user_message() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    h.tx.send(ManagerCmd::SetChecksByDefault(false)).unwrap();
    h.create("m");
    let ev = h.until_status(5, SessionStatus::Idle).await;
    let session = ev
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::SessionCreated(s) => Some(s.clone()),
            _ => None,
        })
        .expect("SessionCreated");
    assert!(!session.checks_enabled, "new sessions inherit the setting");
    let id = session.id;

    send(&mut h, id, "first").await;
    send(&mut h, id, "second").await;
    assert_eq!(
        claude.prompts(),
        ["[Xade: checks are now off]\nfirst", "second"],
        "starting off announces once on the first normal message"
    );

    h.tx.send(ManagerCmd::SetChecksEnabled {
        session_id: id,
        on: true,
    })
    .unwrap();
    send(&mut h, id, "third").await;
    send(&mut h, id, "fourth").await;
    assert_eq!(
        claude.prompts()[2..],
        ["[Xade: checks are now on]\nthird", "fourth"]
    );

    // Flipping off and on before the next message leaves the known state unchanged.
    h.tx.send(ManagerCmd::SetChecksEnabled {
        session_id: id,
        on: false,
    })
    .unwrap();
    h.tx.send(ManagerCmd::SetChecksEnabled {
        session_id: id,
        on: true,
    })
    .unwrap();
    send(&mut h, id, "fifth").await;
    assert_eq!(claude.prompts()[4], "fifth");

    // A slash command goes alone and keeps the pending notice for the next normal message.
    h.tx.send(ManagerCmd::SetChecksEnabled {
        session_id: id,
        on: false,
    })
    .unwrap();
    send(&mut h, id, "/compact").await;
    send(&mut h, id, "sixth").await;
    assert_eq!(claude.prompts()[5], "/compact");
    assert_eq!(claude.prompts()[6], "[Xade: checks are now off]\nsixth");

    xade_runtime::flush(&h.writer).await;
    let (row, msgs) = h.reader.load_session(id).await.unwrap();
    assert!(!row.checks_enabled, "the last flip is stored");
    let users: Vec<&str> = msgs
        .iter()
        .filter(|m| m.role == Role::User)
        .map(|m| m.content_text.as_str())
        .collect();
    assert_eq!(
        users,
        ["first", "second", "third", "fourth", "fifth", "/compact", "sixth"]
    );
    assert!(msgs.iter().all(|m| !m.content_text.contains("[Xade:")));
}

#[tokio::test]
async fn toggling_checks_on_a_dormant_session_notifies_on_wake() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "first").await;
    close(&mut h, id).await;
    open(&mut h, id).await;
    h.tx.send(ManagerCmd::SetChecksEnabled {
        session_id: id,
        on: false,
    })
    .unwrap();
    send(&mut h, id, "woken").await;
    assert_eq!(
        claude.prompts(),
        ["first", "[Xade: checks are now off]\nwoken"]
    );
    xade_runtime::flush(&h.writer).await;
    let (row, _) = h.reader.load_session(id).await.unwrap();
    assert!(!row.checks_enabled);
}

#[tokio::test]
async fn a_checks_flip_made_before_closing_is_announced_after_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "first").await;
    h.tx.send(ManagerCmd::SetChecksEnabled {
        session_id: id,
        on: false,
    })
    .unwrap();
    close(&mut h, id).await;
    open(&mut h, id).await;
    send(&mut h, id, "second").await;
    close(&mut h, id).await;
    open(&mut h, id).await;
    send(&mut h, id, "third").await;
    assert_eq!(
        claude.prompts(),
        ["first", "[Xade: checks are now off]\nsecond", "third"],
        "the flip survives closing, and once heard it is not repeated"
    );
}

#[tokio::test]
async fn a_checks_notice_the_provider_never_answered_goes_again() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "first").await;
    h.tx.send(ManagerCmd::SetChecksEnabled {
        session_id: id,
        on: false,
    })
    .unwrap();
    *claude.next_turn.lock().unwrap() = Some(Turn::ErrorNoOutput);
    for text in ["second", "third", "fourth"] {
        send(&mut h, id, text).await;
    }
    assert_eq!(
        claude.prompts()[1..],
        [
            "[Xade: checks are now off]\nsecond",
            "[Xade: checks are now off]\nthird",
            "fourth"
        ]
    );
}

#[tokio::test]
async fn run_checks_sends_a_hidden_one_shot_and_keeps_the_notice_pending() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "first").await;
    h.tx.send(ManagerCmd::SetChecksEnabled {
        session_id: id,
        on: false,
    })
    .unwrap();
    h.tx.send(ManagerCmd::RunChecks { session_id: id }).unwrap();
    h.until_status(5, SessionStatus::Idle).await;
    let run = claude.prompts().pop().unwrap();
    assert!(
        run.starts_with("[Xade: run the smallest relevant checks"),
        "{run}"
    );
    send(&mut h, id, "after").await;
    assert_eq!(
        claude.prompts().last().unwrap(),
        "[Xade: checks are now off]\nafter"
    );

    xade_runtime::flush(&h.writer).await;
    let (_, msgs) = h.reader.load_session(id).await.unwrap();
    let users: Vec<&str> = msgs
        .iter()
        .filter(|m| m.role == Role::User)
        .map(|m| m.content_text.as_str())
        .collect();
    assert_eq!(
        users,
        ["first", "after"],
        "the check request is never stored"
    );
    assert!(msgs.iter().all(|m| !m.content_text.contains("[Xade:")));
}

#[tokio::test]
async fn fork_copies_checks_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, _agy) = both(dir.path()).await;
    h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
        .unwrap();
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "remember the word apple").await;
    h.tx.send(ManagerCmd::SetChecksEnabled {
        session_id: src,
        on: false,
    })
    .unwrap();
    send(&mut h, src, "checks off now").await;
    close(&mut h, src).await;
    let new = fork(&mut h, src, ProviderId::Antigravity).await;
    let (row, _) = h.reader.load_session(new).await.unwrap();
    assert!(!row.checks_enabled);
    assert_eq!(
        row.instructed_session, None,
        "a fork starts without a receipt"
    );
    xade_runtime::flush(&h.writer).await;
    let (src_row, _) = h.reader.load_session(src).await.unwrap();
    assert_eq!(src_row.instructed_session.as_deref(), Some("fake-session"));
}

async fn old_session_without_receipt(h: &Harness, psid: &str) -> SessionId {
    let now = time::OffsetDateTime::now_utc();
    let id = SessionId::new();
    let session = xade_core::Session {
        id,
        workspace_id: h.workspace_id,
        provider_id: ProviderId::Claude,
        provider_session_id: Some(psid.into()),
        origin: xade_core::SessionOrigin::Xade,
        title: "old".into(),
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
    h.writer
        .send(xade_store::WriteOp::InsertSession(session))
        .unwrap();
    xade_runtime::flush(&h.writer).await;
    id
}

async fn memory_harness(dir: &std::path::Path, provider: Arc<FakeProvider>) -> (Harness, PathBuf) {
    let cwd = dir.join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    let db = dir.join("workspace.db");
    let writer = xade_store::StoreWriter::spawn(&db).unwrap();
    let workspace_id = xade_core::WorkspaceId::new();
    writer
        .send(xade_store::WriteOp::UpsertWorkspace(xade_core::Workspace {
            id: workspace_id,
            root_path: cwd.clone(),
            display_name: "project".into(),
            last_opened_at: time::OffsetDateTime::now_utc(),
            is_open: true,
        }))
        .unwrap();
    xade_runtime::flush(&writer).await;
    let reader = xade_store::StoreReader::open(&db).unwrap();
    let forks = dir.join("forks");
    let memory = dir.join("memory");
    let (tx, rx) = xade_runtime::SessionManager::start_with(
        vec![provider],
        writer.clone(),
        reader.clone(),
        Some(forks.clone()),
        Some(memory.clone()),
        None,
        None,
    );
    (
        Harness {
            tx,
            rx,
            reader,
            writer,
            workspace_id,
            cwd,
            forks,
        },
        memory,
    )
}

#[tokio::test]
async fn top_instructions_are_sent_once_and_a_resume_without_receipt_gets_them_again() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    claude.instructions_supported.store(true, Ordering::SeqCst);
    h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
        .unwrap();
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "first").await;
    send(&mut h, id, "second").await;
    assert_eq!(claude.prompts(), ["first", "second"]);
    xade_runtime::flush(&h.writer).await;
    let (row, _) = h.reader.load_session(id).await.unwrap();
    assert_eq!(row.instructed_session.as_deref(), Some("fake-session"));
    assert_eq!(
        claude.spawns.lock().unwrap()[0].instructions.as_deref(),
        Some(NOTE)
    );

    close(&mut h, id).await;
    open(&mut h, id).await;
    send(&mut h, id, "resumed").await;
    assert_eq!(claude.prompts()[2], "resumed");
    assert_eq!(claude.spawns.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_resume_without_a_receipt_prepends_unless_the_provider_applies_text_on_resume() {
    for applies in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (mut h, claude, _agy) = both(dir.path()).await;
        claude.instructions_supported.store(true, Ordering::SeqCst);
        claude
            .instructions_apply_resume
            .store(applies, Ordering::SeqCst);
        h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
            .unwrap();
        let id = old_session_without_receipt(&h, "old-psid").await;
        open(&mut h, id).await;
        assert!(claude.spawns.lock().unwrap().is_empty());
        send(&mut h, id, "hello").await;
        {
            let spawns = claude.spawns.lock().unwrap();
            assert_eq!(spawns.len(), 1);
            assert_eq!(spawns[0].resume.as_deref(), Some("old-psid"));
            assert_eq!(spawns[0].instructions.as_deref(), Some(NOTE));
        }
        let wanted = if applies { "hello" } else { "[note]\nhello" };
        assert_eq!(claude.prompts(), [wanted], "applies={applies}");
        xade_runtime::flush(&h.writer).await;
        let (row, _) = h.reader.load_session(id).await.unwrap();
        assert_eq!(row.instructed_session.as_deref(), Some("old-psid"));
        send(&mut h, id, "again").await;
        assert_eq!(claude.prompts()[1], "again");
        assert_eq!(claude.spawns.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn a_prompt_without_output_leaves_no_receipt_and_the_next_answer_records_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    claude.instructions_supported.store(true, Ordering::SeqCst);
    h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
        .unwrap();
    let id = create(&mut h, ProviderId::Claude).await;
    *claude.next_turn.lock().unwrap() = Some(Turn::ErrorNoOutput);
    send(&mut h, id, "first").await;
    xade_runtime::flush(&h.writer).await;
    let (row, _) = h.reader.load_session(id).await.unwrap();
    assert_eq!(row.instructed_session, None);
    send(&mut h, id, "again").await;
    xade_runtime::flush(&h.writer).await;
    let (row, _) = h.reader.load_session(id).await.unwrap();
    assert_eq!(row.instructed_session.as_deref(), Some("fake-session"));
    assert_eq!(claude.prompts(), ["first", "again"]);
}

#[tokio::test]
async fn a_provider_file_write_failure_sends_the_top_text_in_the_first_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    claude.instructions_supported.store(true, Ordering::SeqCst);
    claude
        .instructions_write_fails
        .store(true, Ordering::SeqCst);
    h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
        .unwrap();
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "first").await;
    send(&mut h, id, "second").await;
    assert_eq!(claude.prompts(), ["[note]\nfirst", "second"]);
    assert_eq!(
        claude.spawns.lock().unwrap()[0].instructions.as_deref(),
        Some(NOTE),
        "the provider was still offered the native channel"
    );
    xade_runtime::flush(&h.writer).await;
    let (row, _) = h.reader.load_session(id).await.unwrap();
    assert_eq!(row.instructed_session.as_deref(), Some("fake-session"));
}

#[tokio::test]
async fn a_startup_exit_before_output_respawns_without_instructions_and_resends_the_prompt() {
    for with_turn_complete in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (mut h, claude, _agy) = both(dir.path()).await;
        claude.instructions_supported.store(true, Ordering::SeqCst);
        claude
            .exit_with_turn_complete
            .store(with_turn_complete, Ordering::SeqCst);
        h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
            .unwrap();
        let id = create(&mut h, ProviderId::Claude).await;
        claude.exit_before_output.store(1, Ordering::SeqCst);
        h.tx.send(ManagerCmd::Send {
            message_id: None,
            session_id: id,
            text: "first".into(),
            delivery: None,
            context: None,
        })
        .unwrap();
        let ev = h.until_status(5, SessionStatus::Idle).await;
        assert_eq!(
            claude.prompts(),
            ["first", "[note]\nfirst"],
            "{with_turn_complete}"
        );
        {
            let spawns = claude.spawns.lock().unwrap();
            assert_eq!(spawns.len(), 2, "one startup retry, no loop");
            assert_eq!(spawns[0].instructions.as_deref(), Some(NOTE));
            assert_eq!(spawns[1].instructions, None, "the retry skips the channel");
            assert!(spawns[1].resume.is_none());
        }
        assert!(
            !ev.iter().any(|e| matches!(
                e.kind,
                AppEventKind::Error(_)
                    | AppEventKind::Provider(ProviderEvent::Error(_), _)
                    | AppEventKind::Status(SessionStatus::Error(_))
            )),
            "the first startup error is suppressed when the retry works: {ev:?}"
        );
        xade_runtime::flush(&h.writer).await;
        let (row, _) = h.reader.load_session(id).await.unwrap();
        assert_eq!(row.provider_session_id.as_deref(), Some("fake-session-1"));
        assert_eq!(
            row.instructed_session.as_deref(),
            Some("fake-session-1"),
            "the receipt is written only after the retried prompt answers"
        );
    }
}

#[tokio::test]
async fn a_startup_exit_before_the_first_message_still_leaves_the_prompt_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    claude.instructions_supported.store(true, Ordering::SeqCst);
    h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
        .unwrap();
    claude.exit_on_spawn.store(1, Ordering::SeqCst);
    let id = create(&mut h, ProviderId::Claude).await;
    eventually(|| claude.spawns.lock().unwrap().len() == 2).await;
    send(&mut h, id, "hello").await;
    assert_eq!(claude.prompts(), ["[note]\nhello"]);
    {
        let spawns = claude.spawns.lock().unwrap();
        assert_eq!(spawns.len(), 2);
        assert_eq!(spawns[0].instructions.as_deref(), Some(NOTE));
        assert_eq!(spawns[1].instructions, None);
    }
    xade_runtime::flush(&h.writer).await;
    let (row, _) = h.reader.load_session(id).await.unwrap();
    assert_eq!(row.instructed_session.as_deref(), Some("fake-session-1"));
}

#[tokio::test]
async fn a_second_startup_exit_is_a_normal_error_with_no_more_retries() {
    for with_turn_complete in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (mut h, claude, _agy) = both(dir.path()).await;
        claude.instructions_supported.store(true, Ordering::SeqCst);
        claude
            .exit_with_turn_complete
            .store(with_turn_complete, Ordering::SeqCst);
        h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
            .unwrap();
        let id = create(&mut h, ProviderId::Claude).await;
        claude.exit_before_output.store(2, Ordering::SeqCst);
        h.tx.send(ManagerCmd::Send {
            message_id: None,
            session_id: id,
            text: "first".into(),
            delivery: None,
            context: None,
        })
        .unwrap();
        let ev = h
            .until(5, |e| {
                matches!(e.kind, AppEventKind::Status(SessionStatus::Error(_)))
            })
            .await;
        assert_eq!(claude.prompts(), ["first", "[note]\nfirst"]);
        assert_eq!(claude.spawns.lock().unwrap().len(), 2);
        assert_eq!(
            ev.iter()
                .filter(|e| matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::Error(_), _) | AppEventKind::Error(_)
                ))
                .count(),
            1,
            "only the second error is shown: {ev:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        assert_eq!(claude.spawns.lock().unwrap().len(), 2, "no retry loop");
    }
}

#[tokio::test]
async fn stop_or_close_during_startup_does_not_trigger_the_exit_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    claude.instructions_supported.store(true, Ordering::SeqCst);
    h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
        .unwrap();
    let id = create(&mut h, ProviderId::Claude).await;
    *claude.next_turn.lock().unwrap() = Some(Turn::Hold);
    claude.exit_on_interrupt.store(true, Ordering::SeqCst);
    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: id,
        text: "first".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    h.until_status(5, SessionStatus::Streaming).await;
    h.tx.send(ManagerCmd::Interrupt { session_id: id }).unwrap();
    h.until(5, |e| {
        matches!(e.kind, AppEventKind::Status(SessionStatus::Error(_)))
    })
    .await;
    assert_eq!(claude.spawns.lock().unwrap().len(), 1);

    let id = create(&mut h, ProviderId::Claude).await;
    *claude.next_turn.lock().unwrap() = Some(Turn::Hold);
    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: id,
        text: "second".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    h.until_status(5, SessionStatus::Streaming).await;
    close(&mut h, id).await;
    assert_eq!(
        claude.spawns.lock().unwrap().len(),
        2,
        "no respawn on close"
    );
}

#[tokio::test]
async fn after_a_startup_fallback_later_actor_respawns_skip_the_channel() {
    for with_turn_complete in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (mut h, claude, _agy) = both(dir.path()).await;
        claude.instructions_supported.store(true, Ordering::SeqCst);
        claude
            .exit_with_turn_complete
            .store(with_turn_complete, Ordering::SeqCst);
        h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
            .unwrap();
        let id = create(&mut h, ProviderId::Claude).await;
        claude.exit_before_output.store(1, Ordering::SeqCst);
        send(&mut h, id, "first").await;
        assert_eq!(claude.prompts(), ["first", "[note]\nfirst"]);
        assert_eq!(claude.spawns.lock().unwrap().len(), 2);

        h.tx.send(ManagerCmd::SetModel {
            session_id: id,
            model_id: "opus".into(),
        })
        .unwrap();
        eventually(|| {
            claude
                .spawns
                .lock()
                .unwrap()
                .last()
                .is_some_and(|s| s.model_id == "opus")
        })
        .await;
        {
            let spawns = claude.spawns.lock().unwrap();
            assert_eq!(spawns.len(), 3);
            assert_eq!(
                spawns[2].instructions, None,
                "later respawns skip the channel"
            );
            assert_eq!(spawns[2].resume.as_deref(), Some("fake-session-1"));
        }
        send(&mut h, id, "second").await;
        assert_eq!(
            claude.prompts()[2..],
            ["[note]\nsecond"],
            "a respawn that skips the channel sends the text in the prompt"
        );
    }
}

#[tokio::test]
async fn a_startup_exit_on_a_resume_without_receipt_does_not_prepend_twice() {
    for with_turn_complete in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (mut h, claude, _agy) = both(dir.path()).await;
        claude.instructions_supported.store(true, Ordering::SeqCst);
        claude
            .exit_with_turn_complete
            .store(with_turn_complete, Ordering::SeqCst);
        h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
            .unwrap();
        let id = old_session_without_receipt(&h, "old-psid").await;
        open(&mut h, id).await;
        claude.exit_before_output.store(1, Ordering::SeqCst);
        send(&mut h, id, "hello").await;
        assert_eq!(claude.prompts(), ["[note]\nhello", "[note]\nhello"]);
        {
            let spawns = claude.spawns.lock().unwrap();
            assert_eq!(spawns.len(), 2);
            assert_eq!(spawns[0].resume.as_deref(), Some("old-psid"));
            assert_eq!(spawns[1].resume.as_deref(), Some("old-psid"));
            assert_eq!(spawns[1].instructions, None);
        }
        xade_runtime::flush(&h.writer).await;
        let (row, _) = h.reader.load_session(id).await.unwrap();
        assert_eq!(row.instructed_session.as_deref(), Some("old-psid"));
    }
}

#[tokio::test]
async fn a_resumed_chat_with_a_receipt_gets_the_text_when_the_restart_skips_the_channel() {
    for with_turn_complete in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (mut h, claude, _agy) = both(dir.path()).await;
        claude.instructions_supported.store(true, Ordering::SeqCst);
        claude
            .exit_with_turn_complete
            .store(with_turn_complete, Ordering::SeqCst);
        h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
            .unwrap();
        let id = create(&mut h, ProviderId::Claude).await;
        send(&mut h, id, "first").await;
        close(&mut h, id).await;
        open(&mut h, id).await;
        claude.exit_before_output.store(1, Ordering::SeqCst);
        send(&mut h, id, "second").await;
        assert_eq!(
            claude.prompts(),
            ["first", "second", "[note]\nsecond"],
            "the retry skipped the channel, so the receipt no longer hides it"
        );
        {
            let spawns = claude.spawns.lock().unwrap();
            assert_eq!(spawns.len(), 3);
            assert_eq!(spawns[1].resume.as_deref(), Some("fake-session"));
            assert_eq!(spawns[1].instructions.as_deref(), Some(NOTE));
            assert_eq!(spawns[2].instructions, None);
            assert_eq!(spawns[2].resume.as_deref(), Some("fake-session"));
        }
        xade_runtime::flush(&h.writer).await;
        let (row, _) = h.reader.load_session(id).await.unwrap();
        assert_eq!(row.instructed_session.as_deref(), Some("fake-session"));
    }
}

#[tokio::test]
async fn a_write_failure_on_resume_with_a_receipt_prepends_once_per_spawn() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    claude.instructions_supported.store(true, Ordering::SeqCst);
    h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
        .unwrap();
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "first").await;
    close(&mut h, id).await;
    open(&mut h, id).await;
    claude
        .instructions_write_fails
        .store(true, Ordering::SeqCst);
    send(&mut h, id, "resumed").await;
    send(&mut h, id, "clean").await;
    assert_eq!(
        claude.prompts(),
        ["first", "[note]\nresumed", "clean"],
        "the failed spawn prepends despite the receipt; its answer confirms the spawn"
    );
    {
        let spawns = claude.spawns.lock().unwrap();
        assert_eq!(spawns.len(), 2);
        assert_eq!(spawns[1].resume.as_deref(), Some("fake-session"));
        assert_eq!(spawns[1].instructions.as_deref(), Some(NOTE));
    }
    xade_runtime::flush(&h.writer).await;
    let (row, _) = h.reader.load_session(id).await.unwrap();
    assert_eq!(row.instructed_session.as_deref(), Some("fake-session"));
}

#[tokio::test]
async fn a_startup_fallback_keeps_the_handoff_review_context_and_checks_order() {
    for with_turn_complete in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (mut h, claude, agy) = both(dir.path()).await;
        if !dirty_repo(&h.cwd) {
            return;
        }
        claude.instructions_supported.store(true, Ordering::SeqCst);
        agy.instructions_supported.store(true, Ordering::SeqCst);
        agy.exit_with_turn_complete
            .store(with_turn_complete, Ordering::SeqCst);
        h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
            .unwrap();
        let src = create(&mut h, ProviderId::Claude).await;
        send(&mut h, src, "remember the word apple").await;
        close(&mut h, src).await;
        let new = fork(&mut h, src, ProviderId::Antigravity).await;
        open(&mut h, new).await;
        h.tx.send(ManagerCmd::SetChecksEnabled {
            session_id: new,
            on: false,
        })
        .unwrap();
        review(&h, new, ProviderId::Claude);
        h.until(10, review_ended).await;
        agy.exit_before_output.store(1, Ordering::SeqCst);
        h.tx.send(ManagerCmd::Send {
            message_id: None,
            session_id: new,
            text: "first".into(),
            delivery: None,
            context: Some("<ctx>".into()),
        })
        .unwrap();
        h.until_status(5, SessionStatus::Idle).await;
        let original = format!(
            "{}\n<guest_diff_review reviewer=\"Fake\">\npong\n</guest_diff_review>\n<ctx>\n[Xade: checks are now off]\nfirst",
            snapshot_line(&h, new)
        );
        assert_eq!(
            agy.prompts(),
            [original.clone(), format!("{NOTE}\n{original}")],
            "the retry prepends only the top block, before the preserved order"
        );
        assert_eq!(agy.spawns.lock().unwrap().len(), 2);
        assert_eq!(agy.spawns.lock().unwrap()[1].instructions, None);
    }
}

#[tokio::test]
async fn a_startup_fallback_resends_queued_unanswered_prompts_in_order_until_the_first_answer() {
    for with_turn_complete in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (mut h, claude, _agy) = both(dir.path()).await;
        claude.instructions_supported.store(true, Ordering::SeqCst);
        claude
            .exit_with_turn_complete
            .store(with_turn_complete, Ordering::SeqCst);
        h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
            .unwrap();
        let id = create(&mut h, ProviderId::Claude).await;
        *claude.next_turn.lock().unwrap() = Some(Turn::ExitOnSecondPrompt);
        h.tx.send(ManagerCmd::Send {
            message_id: None,
            session_id: id,
            text: "first".into(),
            delivery: None,
            context: None,
        })
        .unwrap();
        h.until_status(5, SessionStatus::Streaming).await;
        h.tx.send(ManagerCmd::Send {
            message_id: None,
            session_id: id,
            text: "second".into(),
            delivery: None,
            context: None,
        })
        .unwrap();
        eventually(|| claude.prompts().len() == 4).await;
        assert_eq!(
            claude.prompts(),
            ["first", "second", "[note]\nfirst", "second"],
            "both unanswered prompts are resent in order; only the first carries the top text"
        );
        assert_eq!(claude.spawns.lock().unwrap().len(), 2);
        assert_eq!(claude.spawns.lock().unwrap()[1].instructions, None);
        h.until_status(5, SessionStatus::Idle).await;
    }
}

#[tokio::test]
async fn a_receipt_is_written_only_after_the_fallback_prompt_is_answered() {
    for with_turn_complete in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (mut h, claude, _agy) = both(dir.path()).await;
        claude.instructions_supported.store(true, Ordering::SeqCst);
        claude
            .exit_with_turn_complete
            .store(with_turn_complete, Ordering::SeqCst);
        h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
            .unwrap();
        let id = create(&mut h, ProviderId::Claude).await;
        claude.exit_before_output.store(1, Ordering::SeqCst);
        *claude.next_turn.lock().unwrap() = Some(Turn::ErrorNoOutput);
        send(&mut h, id, "first").await;
        assert_eq!(claude.prompts(), ["first", "[note]\nfirst"]);
        xade_runtime::flush(&h.writer).await;
        let (row, _) = h.reader.load_session(id).await.unwrap();
        assert_eq!(row.instructed_session, None);
        send(&mut h, id, "again").await;
        assert_eq!(claude.prompts()[2], "[note]\nagain");
        xade_runtime::flush(&h.writer).await;
        let (row, _) = h.reader.load_session(id).await.unwrap();
        assert_eq!(row.instructed_session.as_deref(), Some("fake-session-1"));
    }
}

#[tokio::test]
async fn an_error_turn_with_no_exit_reaches_idle_and_shows_its_error_once() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    claude.instructions_supported.store(true, Ordering::SeqCst);
    h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
        .unwrap();
    let id = create(&mut h, ProviderId::Claude).await;
    *claude.next_turn.lock().unwrap() = Some(Turn::ErrorTurnNoExit);
    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: id,
        text: "first".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    let ev = h.until_status(5, SessionStatus::Idle).await;
    assert_eq!(claude.prompts(), ["first"]);
    assert_eq!(claude.spawns.lock().unwrap().len(), 1);
    assert_eq!(
        ev.iter()
            .filter(|e| matches!(e.kind, AppEventKind::Provider(ProviderEvent::Error(_), _)))
            .count(),
        1,
        "the held error is shown once when no exit follows: {ev:?}"
    );
}

#[tokio::test]
async fn an_error_turn_then_a_later_exit_does_not_respawn() {
    for with_turn_complete in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (mut h, claude, _agy) = both(dir.path()).await;
        claude.instructions_supported.store(true, Ordering::SeqCst);
        h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
            .unwrap();
        let id = create(&mut h, ProviderId::Claude).await;
        *claude.next_turn.lock().unwrap() = Some(Turn::ErrorTurnNoExit);
        h.tx.send(ManagerCmd::Send {
            message_id: None,
            session_id: id,
            text: "first".into(),
            delivery: None,
            context: None,
        })
        .unwrap();
        h.until_status(5, SessionStatus::Idle).await;
        claude
            .exit_with_turn_complete
            .store(with_turn_complete, Ordering::SeqCst);
        claude.exit_before_output.store(1, Ordering::SeqCst);
        h.tx.send(ManagerCmd::Send {
            message_id: None,
            session_id: id,
            text: "second".into(),
            delivery: None,
            context: None,
        })
        .unwrap();
        h.until(5, |e| {
            matches!(e.kind, AppEventKind::Status(SessionStatus::Error(_)))
        })
        .await;
        assert_eq!(
            claude.spawns.lock().unwrap().len(),
            1,
            "no respawn after a turn ended"
        );
        assert_eq!(claude.prompts(), ["first", "second"]);
    }
}

#[tokio::test]
async fn an_instruction_read_error_is_shown_only_once_in_the_same_actor() {
    let dir = tempfile::tempdir().unwrap();
    let claude = Arc::new(FakeProvider::new(ProviderId::Claude));
    let (mut h, memory) = memory_harness(dir.path(), claude).await;
    std::fs::create_dir_all(memory.join("global.md")).unwrap();
    h.create_on(ProviderId::Claude, "m", Effort::Default, true);
    let ev = h.until_status(5, SessionStatus::Idle).await;
    let id = ev
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::SessionCreated(s) => Some(s.id),
            _ => None,
        })
        .expect("SessionCreated");
    let read_errors = |evs: &[xade_runtime::AppEvent]| {
        evs.iter()
            .filter(|e| {
                e.session_id == Some(id)
                    && matches!(&e.kind, AppEventKind::Error(m)
                        if m.contains("Could not read memory"))
            })
            .count()
    };
    assert_eq!(read_errors(&ev), 1, "reported at spawn: {ev:?}");
    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: id,
        text: "first".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    let ev = h.until_status(5, SessionStatus::Idle).await;
    assert_eq!(
        read_errors(&ev),
        0,
        "the pre-prompt gather repeats no error: {ev:?}"
    );
}

#[tokio::test]
async fn memory_added_after_create_respawns_before_the_first_prompt_when_delivered_at_spawn() {
    let dir = tempfile::tempdir().unwrap();
    let claude = Arc::new(FakeProvider::new(ProviderId::Claude));
    claude.instructions_supported.store(true, Ordering::SeqCst);
    let (mut h, memory) = memory_harness(dir.path(), claude.clone()).await;
    h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
        .unwrap();
    let id = create(&mut h, ProviderId::Claude).await;
    {
        let spawns = claude.spawns.lock().unwrap();
        assert_eq!(spawns.len(), 1);
        let top = spawns[0].instructions.as_deref().unwrap();
        assert!(top.starts_with("[note]\n\n[Xade Memory]"), "{top}");
        assert!(!top.contains("- editor: use helix"), "{top}");
    }
    std::fs::create_dir_all(&memory).unwrap();
    std::fs::write(memory.join("global.md"), "- editor: use helix\n").unwrap();
    send(&mut h, id, "first").await;
    {
        let spawns = claude.spawns.lock().unwrap();
        assert_eq!(spawns.len(), 2, "rescanned before the first prompt");
        let top = spawns[1].instructions.as_deref().unwrap();
        assert!(top.starts_with("[note]\n\n[Xade Memory]"), "{top}");
        assert!(top.contains("- editor: use helix"), "{top}");
        assert!(spawns[1].resume.is_none());
    }
    assert_eq!(claude.prompts(), ["first"]);
    send(&mut h, id, "second").await;
    assert_eq!(claude.prompts(), ["first", "second"]);
    assert_eq!(claude.spawns.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_rewind_drops_the_receipt_with_the_provider_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
        .unwrap();
    let id = create(&mut h, ProviderId::Claude).await;
    let first = send_as(&mut h, id, "first").await;
    send(&mut h, id, "second").await;
    xade_runtime::flush(&h.writer).await;
    let (row, _) = h.reader.load_session(id).await.unwrap();
    assert_eq!(row.instructed_session.as_deref(), Some("fake-session"));

    let left = rewind(&mut h, id, first).await.expect("rewound");
    assert!(left.is_empty());
    let (row, _) = h.reader.load_session(id).await.unwrap();
    assert_eq!(row.provider_session_id, None);
    assert_eq!(row.instructed_session.as_deref(), Some("fake-session"));
    send(&mut h, id, "after").await;
    assert_eq!(claude.prompts().last().unwrap(), "[note]\nafter");
    xade_runtime::flush(&h.writer).await;
    let (row, _) = h.reader.load_session(id).await.unwrap();
    assert_eq!(row.instructed_session.as_deref(), Some("fake-session-1"));
}

#[tokio::test]
async fn throwaway_snapshot_turns_skip_instructions_while_forks_get_them() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, agy) = both(dir.path()).await;
    claude.instructions_supported.store(true, Ordering::SeqCst);
    agy.instructions_supported.store(true, Ordering::SeqCst);
    h.tx.send(ManagerCmd::SetChecksPrompt(Some("[checks]".into())))
        .unwrap();
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "remember the word apple").await;
    close(&mut h, src).await;
    let new = fork(&mut h, src, ProviderId::Antigravity).await;
    open(&mut h, new).await;
    send(&mut h, new, "go").await;
    let snapshots = claude.spawns.lock().unwrap().clone();
    assert_eq!(snapshots.len(), 2);
    assert_eq!(snapshots[0].instructions.as_deref(), Some("[checks]"));
    assert_eq!(
        snapshots[1].instructions, None,
        "the fork snapshot throwaway turn gets no instructions"
    );
    assert!(snapshots[1].resume.is_none());
    let fork_spawns = agy.spawns.lock().unwrap().clone();
    assert_eq!(fork_spawns.len(), 1);
    assert_eq!(fork_spawns[0].instructions.as_deref(), Some("[checks]"));
    assert!(!agy.prompts()[0].contains("[checks]"));
}

const PROMPT: &str = "Write the handoff.";

/// The fork's hand-off files.
fn snapshot_file(h: &Harness, id: SessionId) -> PathBuf {
    h.forks.join(format!("{}.snapshot.md", id.0))
}

fn transcript_file(h: &Harness, id: SessionId) -> PathBuf {
    h.forks.join(format!("{}.transcript.md", id.0))
}

/// The first line of the first send to a fork that used its snapshot.
fn snapshot_line(h: &Harness, id: SessionId) -> String {
    format!("@{}", snapshot_file(h, id).display())
}

fn transcript_line(h: &Harness, id: SessionId) -> String {
    format!("@{}", transcript_file(h, id).display())
}

/// Forks `id` (no resume preamble) and returns the new session id.
async fn fork(h: &mut Harness, id: SessionId, to: ProviderId) -> SessionId {
    fork_with_resume(h, id, to, "").await
}

const RESUME: &str = "Carry on, do not mention the file.";

async fn fork_with_resume(
    h: &mut Harness,
    id: SessionId,
    to: ProviderId,
    resume: &str,
) -> SessionId {
    h.tx.send(ManagerCmd::Fork {
        session_id: id,
        provider: to,
        handoff_prompt: PROMPT.into(),
        resume_prompt: resume.into(),
    })
    .unwrap();
    let ev = h
        .until(5, |e| {
            matches!(
                e.kind,
                AppEventKind::SessionForked { .. } | AppEventKind::ForkFailed { .. }
            )
        })
        .await;
    assert!(
        matches!(&ev[0].kind, AppEventKind::ForkPreparing { from } if *from == id)
            && ev[0].session_id == Some(id),
        "ForkPreparing comes first"
    );
    match &ev.last().unwrap().kind {
        AppEventKind::SessionForked { from, session_id } => {
            assert_eq!(*from, id);
            *session_id
        }
        other => panic!("fork failed: {other:?}"),
    }
}

#[tokio::test]
async fn fork_copies_the_history_into_a_new_xade_session_of_the_target() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, agy) = both(dir.path()).await;
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "remember the word apple").await;
    close(&mut h, src).await;

    let new = fork(&mut h, src, ProviderId::Antigravity).await;
    assert_ne!(new, src);
    let (row, msgs) = h.reader.load_session(new).await.unwrap();
    let (src_row, src_msgs) = h.reader.load_session(src).await.unwrap();
    assert_eq!(row.provider_id, ProviderId::Antigravity);
    assert_eq!(row.provider_session_id, None);
    assert_eq!(row.origin, xade_core::SessionOrigin::Xade);
    assert_eq!(row.workspace_id, src_row.workspace_id);
    assert_eq!(row.title, "Fork: remember the word apple");
    assert!(row.auto_mode, "auto mode is copied");
    assert_eq!(row.usage, UsageTotals::default());
    assert_eq!(row.sent_model_id, "");
    // Nothing is sent: no provider process for the target yet.
    assert!(agy.spawns.lock().unwrap().is_empty());
    assert_eq!(msgs.len(), src_msgs.len());
    assert_eq!(msgs.len(), 4);
    for (i, (a, b)) in src_msgs.iter().zip(&msgs).enumerate() {
        assert_ne!(a.id, b.id);
        assert_eq!(b.session_id, new);
        assert_eq!(b.seq, i as i64 + 1);
        assert_eq!(
            (a.role, &a.content_text, &a.tool_name, &a.tool_payload_json),
            (b.role, &b.content_text, &b.tool_name, &b.tool_payload_json)
        );
        assert_eq!(a.is_error, b.is_error);
    }
    // The source is unchanged, and deleting it does not touch the fork.
    assert_eq!(src_msgs.len(), 4);
    assert_eq!(src_row.provider_session_id.as_deref(), Some("fake-session"));
    h.tx.send(ManagerCmd::DeleteSession { session_id: src })
        .unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::SessionDeleted { .. }))
        .await;
    let (_, still) = h.reader.load_session(new).await.unwrap();
    assert_eq!(still.len(), 4);
}

#[tokio::test]
async fn the_first_send_to_a_fork_carries_its_snapshot_once() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, agy) = both(dir.path()).await;
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "remember the word apple").await;
    close(&mut h, src).await;
    let new = fork(&mut h, src, ProviderId::Antigravity).await;

    // The snapshot is what the source provider answered to the transcript and the prompt.
    let snapshot = snapshot_file(&h, new);
    assert_eq!(std::fs::read_to_string(&snapshot).unwrap(), "pong");
    let asked = &claude.prompts()[1];
    assert!(
        asked.starts_with(&format!("{}\n\n{PROMPT}", transcript_line(&h, new))),
        "{asked}"
    );
    let t = std::fs::read_to_string(transcript_file(&h, new)).unwrap();
    assert!(t.contains("[user] remember the word apple\n"));
    assert!(t.contains("[tool_call Read] a.rs\n") && t.contains("[assistant] pong\n"));
    assert!(!t.contains("contents"), "tool output stays out");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&h.forks), 0o700);
        assert_eq!(mode(&snapshot), 0o600);
        assert_eq!(mode(&transcript_file(&h, new)), 0o600);
    }

    open(&mut h, new).await;
    send(&mut h, new, "what word was it?").await;
    assert_eq!(
        agy.prompts(),
        vec![format!("{}\nwhat word was it?", snapshot_line(&h, new))]
    );

    xade_runtime::flush(&h.writer).await;
    let (row, msgs) = h.reader.load_session(new).await.unwrap();
    let last_user = msgs.iter().rfind(|m| m.role == Role::User).unwrap();
    assert_eq!(last_user.content_text, "what word was it?");
    assert!(msgs
        .iter()
        .all(|m| !m.content_text.contains("xade") && !m.content_text.contains("@/")));
    assert!(row.provider_session_id.is_some());

    send(&mut h, new, "and again").await;
    assert_eq!(agy.prompts()[1], "and again");
    // Once the provider stored its session id, reopening never repeats it.
    close(&mut h, new).await;
    open(&mut h, new).await;
    send(&mut h, new, "third").await;
    assert_eq!(agy.prompts()[2], "third");
}

fn resume_file(h: &Harness, id: SessionId) -> PathBuf {
    h.forks.join(format!("{}.resume.md", id.0))
}

#[tokio::test]
async fn the_first_send_to_a_fork_adds_the_resume_preamble_after_the_file_line() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, agy) = both(dir.path()).await;
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "remember the word apple").await;
    close(&mut h, src).await;
    let new = fork_with_resume(&mut h, src, ProviderId::Antigravity, RESUME).await;
    assert_eq!(
        std::fs::read_to_string(resume_file(&h, new)).unwrap(),
        RESUME
    );

    open(&mut h, new).await;
    send(&mut h, new, "what word was it?").await;
    assert_eq!(
        agy.prompts(),
        vec![format!(
            "{}\n{RESUME}\nwhat word was it?",
            snapshot_line(&h, new)
        )]
    );
    // The stored message is the user's text alone, and later sends carry nothing.
    xade_runtime::flush(&h.writer).await;
    let (_, msgs) = h.reader.load_session(new).await.unwrap();
    let last_user = msgs.iter().rfind(|m| m.role == Role::User).unwrap();
    assert_eq!(last_user.content_text, "what word was it?");
    assert!(msgs.iter().all(|m| !m.content_text.contains(RESUME)));
    send(&mut h, new, "again").await;
    assert_eq!(agy.prompts()[1], "again");
}

#[tokio::test]
async fn a_missing_resume_file_means_no_preamble() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, agy) = both(dir.path()).await;
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "remember the word apple").await;
    close(&mut h, src).await;
    let new = fork_with_resume(&mut h, src, ProviderId::Antigravity, RESUME).await;
    std::fs::remove_file(resume_file(&h, new)).unwrap();
    open(&mut h, new).await;
    send(&mut h, new, "go on").await;
    assert_eq!(
        agy.prompts(),
        vec![format!("{}\ngo on", snapshot_line(&h, new))]
    );
    // An empty prompt writes no file at all.
    let other = fork(&mut h, src, ProviderId::Antigravity).await;
    assert!(!resume_file(&h, other).exists());
}

#[tokio::test]
async fn deleting_a_fork_removes_its_resume_file() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, _agy) = both(dir.path()).await;
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "remember the word apple").await;
    close(&mut h, src).await;
    let new = fork_with_resume(&mut h, src, ProviderId::Antigravity, RESUME).await;
    assert!(resume_file(&h, new).exists());
    h.tx.send(ManagerCmd::DeleteSession { session_id: new })
        .unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::SessionDeleted { .. }))
        .await;
    assert!(!resume_file(&h, new).exists());
}

#[tokio::test]
async fn forked_messages_keep_the_provider_that_wrote_them_through_a_fork_of_a_fork() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, _agy) = both(dir.path()).await;
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "remember the word apple").await;
    close(&mut h, src).await;
    xade_runtime::flush(&h.writer).await;
    let (_, own) = h.reader.load_session(src).await.unwrap();
    assert!(
        own.iter().all(|m| m.provider_id.is_none()),
        "a session's own messages"
    );

    let one = fork(&mut h, src, ProviderId::Antigravity).await;
    let (_, copied) = h.reader.load_session(one).await.unwrap();
    assert_eq!(copied.len(), 4);
    assert!(copied
        .iter()
        .all(|m| m.provider_id == Some(ProviderId::Claude)));

    // Antigravity adds its own turn, then the fork goes back to Claude.
    open(&mut h, one).await;
    send(&mut h, one, "and then?").await;
    close(&mut h, one).await;
    let two = fork(&mut h, one, ProviderId::Claude).await;
    let (_, msgs) = h.reader.load_session(two).await.unwrap();
    assert_eq!(msgs.len(), 8);
    let who: Vec<_> = msgs.iter().map(|m| m.provider_id).collect();
    let claude = Some(ProviderId::Claude);
    let agy = Some(ProviderId::Antigravity);
    assert_eq!(who, [claude, claude, claude, claude, agy, agy, agy, agy]);
}

#[tokio::test]
async fn the_snapshot_turn_is_a_throwaway_on_the_source_provider() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, agy) = both(dir.path()).await;
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "remember the word apple").await;
    close(&mut h, src).await;
    fork(&mut h, src, ProviderId::Antigravity).await;

    {
        let spawns = claude.spawns.lock().unwrap();
        // The source session, its resume-less throwaway.
        assert_eq!(spawns.len(), 2);
        let cfg = &spawns[1];
        assert_eq!(
            (cfg.cwd.as_path(), cfg.resume.as_deref()),
            (h.cwd.as_path(), None)
        );
        assert_eq!((cfg.model_id.as_str(), cfg.auto_mode), ("m", false));
    }
    assert!(agy.spawns.lock().unwrap().is_empty());
    // Its conversation is deleted (the source's own is not), and it left no rows.
    assert_eq!(*claude.deleted.lock().unwrap(), vec!["fake-session-1"]);
    assert!(files_ending(&h, ".throwaway").is_empty(), "marker removed");
    xade_runtime::flush(&h.writer).await;
    let page = h.reader.list_sessions(None, None, 0, 24).await.unwrap();
    assert_eq!(page.total, 2);
}

#[tokio::test]
async fn permission_requests_during_the_snapshot_are_denied() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "remember the word apple").await;
    close(&mut h, src).await;
    *claude.next_turn.lock().unwrap() = Some(Turn::AskPermission);
    let new = fork(&mut h, src, ProviderId::Antigravity).await;
    assert_eq!(
        *claude.responses.lock().unwrap(),
        vec![("r1".to_string(), false)]
    );
    // The answer after a denial is not from the file: no snapshot, the transcript instead.
    assert!(!snapshot_file(&h, new).exists() && transcript_file(&h, new).exists());
    assert_eq!(*claude.deleted.lock().unwrap(), vec!["fake-session-1"]);
}

#[tokio::test]
async fn a_failed_or_empty_snapshot_falls_back_to_the_transcript_file() {
    let partial = |is_error, interrupted| Turn::Partial {
        is_error,
        interrupted,
    };
    for turn in [
        Turn::ErrorNoOutput,
        Turn::EmptyAnswer,
        partial(true, false),
        partial(false, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (mut h, claude, agy) = both(dir.path()).await;
        let src = create(&mut h, ProviderId::Claude).await;
        send(&mut h, src, "remember the word apple").await;
        close(&mut h, src).await;
        *claude.next_turn.lock().unwrap() = Some(turn);
        let new = fork(&mut h, src, ProviderId::Antigravity).await;
        assert!(!snapshot_file(&h, new).exists());
        open(&mut h, new).await;
        send(&mut h, new, "go on").await;
        assert_eq!(
            agy.prompts(),
            vec![format!("{}\ngo on", transcript_line(&h, new))]
        );
        let t = std::fs::read_to_string(transcript_file(&h, new)).unwrap();
        assert!(t.contains("[user] remember the word apple"));
    }
}

#[tokio::test]
async fn a_fork_never_starts_empty_when_the_files_cannot_be_written() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, agy) = both(dir.path()).await;
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "remember the word apple").await;
    close(&mut h, src).await;
    // A file where the folder should be.
    std::fs::write(&h.forks, "in the way").unwrap();
    let new = fork(&mut h, src, ProviderId::Antigravity).await;
    open(&mut h, new).await;
    send(&mut h, new, "go on").await;
    let p = &agy.prompts()[0];
    assert!(p.starts_with("<previous_conversation>"), "{p}");
    assert!(p.contains("[user] remember the word apple") && p.ends_with("\ngo on"));
}

#[tokio::test]
async fn deleting_a_session_removes_its_hand_off_files() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, _agy) = both(dir.path()).await;
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "remember the word apple").await;
    close(&mut h, src).await;
    let new = fork(&mut h, src, ProviderId::Antigravity).await;
    let other = fork(&mut h, src, ProviderId::Antigravity).await;
    assert!(snapshot_file(&h, new).exists() && transcript_file(&h, new).exists());

    h.tx.send(ManagerCmd::DeleteSession { session_id: new })
        .unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::SessionDeleted { .. }))
        .await;
    assert!(!snapshot_file(&h, new).exists() && !transcript_file(&h, new).exists());
    // Another fork's files stay, and a session without any is fine.
    assert!(snapshot_file(&h, other).exists());
    h.tx.send(ManagerCmd::DeleteSession { session_id: src })
        .unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::SessionDeleted { .. }))
        .await;
    assert!(snapshot_file(&h, other).exists());
}

/// Files of one kind in the forks folder, by extension.
fn files_ending(h: &Harness, ext: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(&h.forks) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().ends_with(ext))
        .collect()
}

async fn start_fork(h: &mut Harness, src: SessionId) {
    h.tx.send(ManagerCmd::Fork {
        session_id: src,
        provider: ProviderId::Antigravity,
        handoff_prompt: PROMPT.into(),
        resume_prompt: String::new(),
    })
    .unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::ForkPreparing { .. }))
        .await;
}

#[tokio::test]
async fn a_slow_snapshot_does_not_block_the_manager_and_shutdown_cancels_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "remember the word apple").await;
    close(&mut h, src).await;
    *claude.next_turn.lock().unwrap() = Some(Turn::StartedThenHold);
    start_fork(&mut h, src).await;
    // Its conversation is tracked: an event and a marker for as long as it exists.
    let ev = h
        .until(5, |e| matches!(e.kind, AppEventKind::Throwaway { .. }))
        .await;
    assert!(matches!(
        &ev.last().unwrap().kind,
        AppEventKind::Throwaway { provider_session_id, active: true }
            if provider_session_id == "fake-session-1"
    ));
    let markers = files_ending(&h, ".throwaway");
    assert_eq!(markers.len(), 1);
    assert_eq!(
        std::fs::read_to_string(&markers[0]).unwrap(),
        "claude fake-session-1"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&markers[0]).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // The manager still serves commands while the snapshot turn hangs.
    let other = create(&mut h, ProviderId::Antigravity).await;
    assert_ne!(other, src);

    let (done, closed) = oneshot::channel();
    h.tx.send(ManagerCmd::ShutdownAll(done)).unwrap();
    // Cancelled: nothing is saved or copied, and the throwaway is cleaned up.
    let ev = h
        .until(10, |e| {
            matches!(
                e.kind,
                AppEventKind::SessionForked { .. } | AppEventKind::ForkFailed { .. }
            )
        })
        .await;
    assert!(
        matches!(&ev.last().unwrap().kind, AppEventKind::ForkFailed { from, .. } if *from == src),
        "{:?}",
        ev.last().unwrap().kind
    );
    closed.await.unwrap();
    assert_eq!(*claude.deleted.lock().unwrap(), vec!["fake-session-1"]);
    assert!(ev
        .iter()
        .any(|e| matches!(&e.kind, AppEventKind::Throwaway { active: false, .. })));
    let left: Vec<_> = std::fs::read_dir(&h.forks).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
    xade_runtime::flush(&h.writer).await;
    let page = h.reader.list_sessions(None, None, 0, 24).await.unwrap();
    assert_eq!(page.total, 1, "no copy was saved");
}

#[tokio::test]
async fn a_fork_task_that_panics_still_ends_with_fork_failed() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "remember the word apple").await;
    close(&mut h, src).await;
    // The snapshot turn's spawn on the source provider panics inside the fork task.
    claude.spawn_panics.store(true, Ordering::SeqCst);
    start_fork(&mut h, src).await;
    let ev = h
        .until(5, |e| matches!(e.kind, AppEventKind::ForkFailed { .. }))
        .await;
    let last = ev.last().unwrap();
    assert!(matches!(&last.kind, AppEventKind::ForkFailed { from, .. } if *from == src));
    assert_eq!(last.session_id, Some(src));
    // The supervisor still reports the crash, and no copy exists.
    h.until(
        5,
        |e| matches!(&e.kind, AppEventKind::Error(m) if m.contains("A fork crashed")),
    )
    .await;
    xade_runtime::flush(&h.writer).await;
    assert_eq!(
        h.reader
            .list_sessions(None, None, 0, 24)
            .await
            .unwrap()
            .total,
        1
    );
}

#[tokio::test]
async fn a_throwaway_that_cannot_be_deleted_keeps_its_marker_through_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "remember the word apple").await;
    close(&mut h, src).await;
    claude.delete_fails.store(true, Ordering::SeqCst);
    let new = fork(&mut h, src, ProviderId::Antigravity).await;
    let markers = files_ending(&h, ".throwaway");
    assert_eq!(markers.len(), 1);
    // Deleting the fork's session removes its files, not the marker of a chat that may exist.
    h.tx.send(ManagerCmd::DeleteSession { session_id: new })
        .unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::SessionDeleted { .. }))
        .await;
    assert!(!snapshot_file(&h, new).exists());
    assert_eq!(files_ending(&h, ".throwaway"), markers);
}

/// A leftover marker in a folder the manager is about to use.
fn leave_marker(dir: &std::path::Path, text: &str) -> PathBuf {
    let forks = dir.join("forks");
    std::fs::create_dir_all(&forks).unwrap();
    let marker = forks.join(format!("{}.throwaway", SessionId::new().0));
    std::fs::write(&marker, text).unwrap();
    marker
}

/// Polls until `done` holds (the sweep runs on its own task).
async fn eventually(done: impl Fn() -> bool) {
    for _ in 0..100 {
        if done() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("condition not reached");
}

#[tokio::test]
async fn the_start_deletes_the_chats_a_crashed_run_left_and_their_markers() {
    let dir = tempfile::tempdir().unwrap();
    let marker = leave_marker(dir.path(), "antigravity orphan-1");
    let (_h, _claude, agy) = both(dir.path()).await;
    eventually(|| !marker.exists()).await;
    assert_eq!(*agy.deleted.lock().unwrap(), vec!["orphan-1"]);
}

#[tokio::test]
async fn the_sweep_keeps_a_marker_it_could_not_clear() {
    let dir = tempfile::tempdir().unwrap();
    let failing = leave_marker(dir.path(), "claude orphan-2");
    // A provider that is not there.
    let unknown = leave_marker(dir.path(), "antigravity orphan-3");
    let claude = Arc::new(FakeProvider::new(ProviderId::Claude));
    claude.delete_fails.store(true, Ordering::SeqCst);
    let h = common::start_with(dir.path(), vec![claude.clone()]).await;
    eventually(|| claude.delete_calls.load(Ordering::SeqCst) == 1).await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(failing.exists() && unknown.exists());
    drop(h);

    // The next start retries it; the one without a provider stays.
    claude.delete_fails.store(false, Ordering::SeqCst);
    let _h = common::start_with(dir.path(), vec![claude.clone()]).await;
    eventually(|| !failing.exists()).await;
    assert!(unknown.exists(), "no provider: kept for a later start");
    assert_eq!(*claude.deleted.lock().unwrap(), vec!["orphan-2"]);
}

fn imported(psid: &str, cwd: &std::path::Path, first_prompt: &str) -> ImportedSession {
    let now = time::OffsetDateTime::now_utc();
    ImportedSession {
        provider_session_id: psid.into(),
        cwd: cwd.into(),
        title: "t".into(),
        model_id: String::new(),
        created_at: now,
        updated_at: now,
        usage: UsageTotals::default(),
        messages: vec![ImportedMessage {
            role: Role::User,
            content_text: first_prompt.into(),
            tool_name: None,
            tool_use_id: None,
            tool_payload_json: None,
            is_error: false,
            created_at: now,
        }],
    }
}

/// Sums the `ImportDone` of every provider: each batch is applied as it arrives.
async fn import_count(h: &mut Harness, providers: usize) -> u32 {
    h.tx.send(ManagerCmd::Import).unwrap();
    let mut total = 0;
    for _ in 0..providers {
        let ev = h
            .until(5, |e| matches!(e.kind, AppEventKind::ImportDone { .. }))
            .await;
        if let AppEventKind::ImportDone { imported, .. } = ev.last().unwrap().kind {
            total += imported;
        }
    }
    total
}

#[tokio::test]
async fn an_import_never_takes_the_snapshot_turns_own_conversation() {
    // Imports skip temp dirs, so the project lives under the target dir.
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "remember the word apple").await;
    close(&mut h, src).await;
    *claude.next_turn.lock().unwrap() = Some(Turn::StartedThenHold);
    start_fork(&mut h, src).await;
    h.until(5, |e| matches!(e.kind, AppEventKind::Throwaway { .. }))
        .await;

    let quoted = format!("@\"{}/a b.transcript.md\" Write", h.forks.display());
    let mention = format!("@{}/x.transcript.md\n\nWrite", h.forks.display());
    *claude.import.lock().unwrap() = vec![
        // The running throwaway, whose first prompt is not yet known to be one.
        imported("fake-session-1", &h.cwd, "anything"),
        // Leftovers of earlier ones, by their prompt alone.
        imported("old-1", &h.cwd, &mention),
        imported("old-2", &h.cwd, &quoted),
        imported("real", &h.cwd, "fix the bug"),
        imported("mentions", &h.cwd, "see @/home/x/forks/a.md"),
    ];
    assert_eq!(import_count(&mut h, 2).await, 2, "only the real ones");
    let page = h.reader.list_sessions(None, None, 0, 24).await.unwrap();
    assert_eq!(page.total, 3, "the source and the two real ones");

    let (done, closed) = oneshot::channel();
    h.tx.send(ManagerCmd::ShutdownAll(done)).unwrap();
    closed.await.unwrap();
}

#[tokio::test]
async fn an_imported_session_gets_top_instructions_once_on_its_next_prompt() {
    // Imports skip temp dirs, so the project lives under the target dir.
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
        .unwrap();
    *claude.import.lock().unwrap() = vec![imported("old", &h.cwd, "fix the bug")];
    assert_eq!(import_count(&mut h, 2).await, 1);
    let page = h.reader.list_sessions(None, None, 0, 24).await.unwrap();
    let id = page.items[0].target.session_id().unwrap();
    open(&mut h, id).await;
    send(&mut h, id, "go on").await;
    send(&mut h, id, "once more").await;
    assert_eq!(claude.prompts(), ["[note]\ngo on", "once more"]);
}

#[tokio::test]
async fn a_first_turn_stopped_before_the_provider_started_keeps_the_handoff() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, agy) = both(dir.path()).await;
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "remember the word apple").await;
    close(&mut h, src).await;
    let new = fork(&mut h, src, ProviderId::Antigravity).await;
    open(&mut h, new).await;
    *agy.next_turn.lock().unwrap() = Some(Turn::StopBeforeStart);
    send(&mut h, new, "first try").await;
    send(&mut h, new, "second try").await;
    let prompts = agy.prompts();
    assert_eq!(prompts.len(), 2);
    let line = snapshot_line(&h, new);
    assert!(prompts[0].starts_with(&line));
    assert!(prompts[1].starts_with(&line), "{}", prompts[1]);
    send(&mut h, new, "third").await;
    assert_eq!(agy.prompts()[2], "third");
}

/// Forks a Claude session into a fresh open agy session, the first send still to come.
async fn fresh_fork(dir: &std::path::Path) -> (Harness, Arc<FakeProvider>, SessionId) {
    let (mut h, _claude, agy) = both(dir).await;
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "remember the word apple").await;
    close(&mut h, src).await;
    let new = fork(&mut h, src, ProviderId::Antigravity).await;
    open(&mut h, new).await;
    (h, agy, new)
}

#[tokio::test]
async fn a_steer_before_the_provider_answers_does_not_drop_the_handoff() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, agy, new) = fresh_fork(dir.path()).await;
    *agy.next_turn.lock().unwrap() = Some(Turn::Hold);
    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: new,
        text: "first".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    h.until_status(5, SessionStatus::Streaming).await;
    // The steer carries no hand-off, and must not erase the one in flight.
    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: new,
        text: "steer".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    h.tx.send(ManagerCmd::Interrupt { session_id: new })
        .unwrap();
    h.until_status(5, SessionStatus::Idle).await;
    send(&mut h, new, "again").await;
    let prompts = agy.prompts();
    let line = snapshot_line(&h, new);
    assert!(prompts[0].starts_with(&line));
    assert_eq!(prompts[1], "steer");
    assert!(prompts[2].starts_with(&line), "{}", prompts[2]);
    send(&mut h, new, "last").await;
    assert_eq!(agy.prompts()[3], "last");
}

#[tokio::test]
async fn a_turn_started_then_stopped_without_output_keeps_the_handoff() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, agy, new) = fresh_fork(dir.path()).await;
    *agy.next_turn.lock().unwrap() = Some(Turn::StartedThenStop);
    send(&mut h, new, "first try").await;
    send(&mut h, new, "second try").await;
    let prompts = agy.prompts();
    let line = snapshot_line(&h, new);
    assert!(prompts[0].starts_with(&line));
    assert!(prompts[1].starts_with(&line), "{}", prompts[1]);
    send(&mut h, new, "third").await;
    assert_eq!(agy.prompts()[2], "third");
}

#[tokio::test]
async fn an_errored_first_turn_without_output_keeps_the_handoff() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, agy, new) = fresh_fork(dir.path()).await;
    *agy.next_turn.lock().unwrap() = Some(Turn::ErrorNoOutput);
    send(&mut h, new, "first try").await;
    send(&mut h, new, "second try").await;
    assert!(agy.prompts()[1].starts_with(&snapshot_line(&h, new)));
    send(&mut h, new, "third").await;
    assert_eq!(agy.prompts()[2], "third");
}

#[tokio::test]
async fn the_handoff_survives_closing_the_fork_before_its_first_send() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "first task").await;
    close(&mut h, src).await;
    // Same provider: forking works through the hand-off too.
    let new = fork(&mut h, src, ProviderId::Claude).await;

    open(&mut h, new).await;
    close(&mut h, new).await;
    open(&mut h, new).await;
    // Context is prepended after the hand-off.
    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: new,
        text: "go on".into(),
        delivery: None,
        context: Some("<ide_opened_file>a.rs</ide_opened_file>".into()),
    })
    .unwrap();
    h.until_status(5, SessionStatus::Idle).await;
    // The fork's snapshot came from a throwaway turn of the same provider.
    assert_eq!(
        claude.prompts().pop().unwrap(),
        format!(
            "{}\n<ide_opened_file>a.rs</ide_opened_file>\ngo on",
            snapshot_line(&h, new)
        )
    );
}

#[tokio::test]
async fn a_fork_of_a_fork_does_not_nest_the_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, agy) = both(dir.path()).await;
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "start here").await;
    close(&mut h, src).await;
    let one = fork(&mut h, src, ProviderId::Antigravity).await;
    open(&mut h, one).await;
    send(&mut h, one, "second question").await;
    close(&mut h, one).await;
    assert!(agy.prompts()[0].starts_with(&snapshot_line(&h, one)));

    let two = fork(&mut h, one, ProviderId::Claude).await;
    let (_, msgs) = h.reader.load_session(two).await.unwrap();
    assert_eq!(msgs.len(), 8);
    assert!(msgs.iter().all(|m| !m.content_text.contains("@/")));
    // The snapshot was asked of the fork's own provider, from the history without hand-offs.
    assert!(agy.prompts()[1].starts_with(&format!("{}\n\n{PROMPT}", transcript_line(&h, two))));
    let t = std::fs::read_to_string(transcript_file(&h, two)).unwrap();
    assert_eq!(t.matches("<previous_conversation>").count(), 1, "{t}");
    assert_eq!(t.matches("[user] start here").count(), 1);
    assert_eq!(t.matches("[user] second question").count(), 1);
    assert!(!t.contains("xade-forks") && !t.contains("@/"));
    open(&mut h, two).await;
    send(&mut h, two, "third question").await;
    assert_eq!(
        claude.prompts().pop().unwrap(),
        format!("{}\nthird question", snapshot_line(&h, two))
    );
}

#[tokio::test]
async fn forking_to_a_missing_provider_fails_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(FakeProvider::default());
    let mut h = common::start(dir.path(), provider).await;
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "hello").await;

    h.tx.send(ManagerCmd::Fork {
        session_id: src,
        provider: ProviderId::Antigravity,
        handoff_prompt: PROMPT.into(),
        resume_prompt: String::new(),
    })
    .unwrap();
    let ev = h
        .until(5, |e| matches!(e.kind, AppEventKind::ForkFailed { .. }))
        .await;
    assert!(matches!(
        &ev.last().unwrap().kind,
        AppEventKind::ForkFailed { from, message }
            if *from == src && message.starts_with("Could not fork the session:")
    ));
    xade_runtime::flush(&h.writer).await;
    let page = h.reader.list_sessions(None, None, 0, 24).await.unwrap();
    assert_eq!(page.total, 1);
}

#[tokio::test]
async fn forking_a_live_session_flushes_its_latest_messages_first() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, _agy) = both(dir.path()).await;
    let src = create(&mut h, ProviderId::Claude).await;
    // Still live: no Close, and no flush of ours before the fork.
    send(&mut h, src, "live question").await;
    let new = fork(&mut h, src, ProviderId::Antigravity).await;
    let (_, msgs) = h.reader.load_session(new).await.unwrap();
    assert_eq!(msgs.len(), 4);
    assert_eq!(msgs.last().unwrap().content_text, "pong");
}

#[tokio::test]
async fn a_session_without_messages_cannot_be_forked() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, _agy) = both(dir.path()).await;
    let src = create(&mut h, ProviderId::Claude).await;
    h.tx.send(ManagerCmd::Fork {
        session_id: src,
        provider: ProviderId::Antigravity,
        handoff_prompt: PROMPT.into(),
        resume_prompt: String::new(),
    })
    .unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::ForkFailed { .. }))
        .await;
}

/// An Antigravity session with these settings that was written in, so it is stored.
async fn used_session(h: &mut Harness, model: &str, effort: Effort) {
    h.create_on(ProviderId::Antigravity, model, effort, false);
    let ev = h.until_status(5, SessionStatus::Idle).await;
    let id = ev
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::SessionCreated(s) => Some(s.id),
            _ => None,
        })
        .expect("SessionCreated");
    send(h, id, "hi").await;
}

#[tokio::test]
async fn a_fork_starts_from_the_targets_last_model_and_a_supported_effort() {
    let dir = tempfile::tempdir().unwrap();
    let claude = Arc::new(FakeProvider::new(ProviderId::Claude));
    let mut agy = FakeProvider::new(ProviderId::Antigravity);
    agy.models = vec![ModelOption {
        id: "gem".into(),
        label: "Gem".into(),
        description: String::new(),
        effort_levels: vec![Effort::Low],
    }];
    let agy = Arc::new(agy);
    let mut h = common::start_with(dir.path(), vec![claude.clone(), agy.clone()]).await;

    // Target has no session yet: its default model, effort Default.
    let src = create(&mut h, ProviderId::Claude).await;
    send(&mut h, src, "hi").await;
    let first = fork(&mut h, src, ProviderId::Antigravity).await;
    let (row, _) = h.reader.load_session(first).await.unwrap();
    assert_eq!(
        (row.model_id.as_str(), row.effort),
        ("fake", Effort::Default)
    );

    // Target's latest session used "gem" with an effort it no longer lists (Max).
    used_session(&mut h, "gem", Effort::Max).await;
    xade_runtime::flush(&h.writer).await;
    let second = fork(&mut h, src, ProviderId::Antigravity).await;
    let (row, _) = h.reader.load_session(second).await.unwrap();
    assert_eq!(
        (row.model_id.as_str(), row.effort),
        ("gem", Effort::Default)
    );
    assert!(
        row.auto_mode,
        "auto mode comes from the source, not the target's last"
    );

    // A level the model lists is kept.
    used_session(&mut h, "gem", Effort::Low).await;
    xade_runtime::flush(&h.writer).await;
    let third = fork(&mut h, src, ProviderId::Antigravity).await;
    let (row, _) = h.reader.load_session(third).await.unwrap();
    assert_eq!((row.model_id.as_str(), row.effort), ("gem", Effort::Low));
}

#[tokio::test]
async fn an_imported_session_forks_into_an_xade_session() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, agy) = both(dir.path()).await;
    let id = SessionId::new();
    let now = time::OffsetDateTime::now_utc();
    let session = xade_core::Session {
        id,
        workspace_id: h.workspace_id,
        provider_id: ProviderId::Claude,
        provider_session_id: Some("imported-1".into()),
        origin: xade_core::SessionOrigin::ClaudeCode,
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
    let message = |seq, role, text: &str| xade_core::Message {
        id: uuid::Uuid::new_v4(),
        session_id: id,
        seq,
        role,
        content_text: text.into(),
        thinking_text: None,
        tool_name: None,
        tool_use_id: None,
        tool_payload_json: None,
        is_error: false,
        created_at: now,
        provider_id: None,
        sender_handle: None,
        starts_turn: false,
    };
    h.writer
        .send(xade_store::WriteOp::ImportSession {
            session,
            messages: vec![message(1, Role::User, "an old task")],
            workspace_root: h.cwd.clone(),
        })
        .unwrap();
    xade_runtime::flush(&h.writer).await;

    let new = fork(&mut h, id, ProviderId::Antigravity).await;
    let (row, msgs) = h.reader.load_session(new).await.unwrap();
    assert_eq!(row.origin, xade_core::SessionOrigin::Xade);
    assert_eq!(row.title, "Fork: an old task");
    assert_eq!(msgs.len(), 1);
    open(&mut h, new).await;
    send(&mut h, new, "continue").await;
    let t = std::fs::read_to_string(transcript_file(&h, new)).unwrap();
    assert!(t.contains("[user] an old task"));
    assert!(agy.prompts()[0].starts_with(&snapshot_line(&h, new)));
}

// ---- Auto changes on a provider whose process is built for one mode ----------------------------

/// A session (Auto on) of a provider that answers `respawns` to `respawn_on_auto_change`.
async fn auto_session(
    dir: &std::path::Path,
    respawns: bool,
) -> (common::Harness, Arc<FakeProvider>, SessionId) {
    let provider = Arc::new(FakeProvider::default());
    provider.respawns_on_auto.store(respawns, Ordering::SeqCst);
    let mut h = common::start(dir, provider.clone()).await;
    let id = create(&mut h, ProviderId::Claude).await;
    (h, provider, id)
}

fn set_auto(h: &Harness, id: SessionId, on: bool) {
    h.tx.send(ManagerCmd::SetAutoMode { session_id: id, on })
        .unwrap();
}

/// `(auto_mode, resume)` of every spawn so far, once there are at least `n`.
async fn spawned(provider: &FakeProvider, n: usize) -> Vec<(bool, Option<String>)> {
    for _ in 0..100 {
        if provider.spawns.lock().unwrap().len() >= n {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    // Long enough for one more that should not happen.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    provider
        .spawns
        .lock()
        .unwrap()
        .iter()
        .map(|c| (c.auto_mode, c.resume.clone()))
        .collect()
}

/// The id of the session the first spawn starts.
fn resumed() -> Option<String> {
    Some("fake-session".into())
}

/// The id of the session started by the child that replaced it before any prompt.
fn resumed_second() -> Option<String> {
    Some("fake-session-1".into())
}

#[tokio::test]
async fn an_idle_auto_change_respawns_with_the_new_mode_and_resumes() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, provider, id) = auto_session(dir.path(), true).await;
    // Before the first prompt there is nothing to resume.
    set_auto(&h, id, false);
    assert_eq!(spawned(&provider, 2).await, [(true, None), (false, None)]);
    send(&mut h, id, "hello").await;
    set_auto(&h, id, true);
    assert_eq!(spawned(&provider, 3).await[2], (true, resumed_second()));
    // Setting the mode it already has changes nothing.
    set_auto(&h, id, true);
    assert_eq!(spawned(&provider, 3).await.len(), 3);
    send(&mut h, id, "again").await;
    assert_eq!(provider.prompts(), ["hello", "again"]);
    xade_runtime::flush(&h.writer).await;
    assert!(h.reader.load_session(id).await.unwrap().0.auto_mode);
}

#[tokio::test]
async fn a_mid_turn_auto_change_respawns_only_after_the_turn() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, provider, id) = auto_session(dir.path(), true).await;
    send(&mut h, id, "hello").await;
    *provider.next_turn.lock().unwrap() = Some(Turn::Hold);
    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: id,
        text: "long".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    h.until_status(5, SessionStatus::Streaming).await;
    set_auto(&h, id, false);
    assert_eq!(spawned(&provider, 1).await.len(), 1, "the turn goes on");
    h.tx.send(ManagerCmd::Interrupt { session_id: id }).unwrap();
    h.until_status(5, SessionStatus::Idle).await;
    // Done by the time the session reads as idle.
    let spawns = provider.spawns.lock().unwrap().len();
    assert_eq!(spawns, 2);
    assert_eq!(spawned(&provider, 2).await[1], (false, resumed()));
}

#[tokio::test]
async fn approve_and_enable_auto_answers_first_and_respawns_after_the_turn() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, provider, id) = auto_session(dir.path(), true).await;
    set_auto(&h, id, false);
    spawned(&provider, 2).await;
    *provider.next_turn.lock().unwrap() = Some(Turn::AskPermission);
    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: id,
        text: "run it".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    h.until_status(5, SessionStatus::NeedsApproval).await;
    h.tx.send(ManagerCmd::RespondPermission {
        session_id: id,
        request_id: "r1".into(),
        allow: true,
        updated_input: None,
        enable_auto: true,
    })
    .unwrap();
    h.until_status(5, SessionStatus::Idle).await;
    assert_eq!(
        *provider.responses.lock().unwrap(),
        [("r1".to_string(), true)],
        "the child that asked got the answer"
    );
    let spawns = spawned(&provider, 3).await;
    assert_eq!(spawns.len(), 3);
    assert_eq!(spawns[2], (true, resumed_second()));
}

#[tokio::test]
async fn send_echoes_the_stored_user_message_with_the_given_id() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _provider, id) = auto_session(dir.path(), false).await;
    let message_id = uuid::Uuid::new_v4();
    h.tx.send(ManagerCmd::Send {
        message_id: Some(message_id),
        session_id: id,
        text: "from the phone".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    let events = h.until_status(5, SessionStatus::Idle).await;
    let echoes: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.kind {
            AppEventKind::UserMessage { message } => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(echoes.len(), 1, "exactly one echo");
    assert_eq!(echoes[0].id, message_id);
    assert_eq!(echoes[0].role, Role::User);
    assert_eq!(echoes[0].content_text, "from the phone");
    assert!(!events
        .iter()
        .any(|e| matches!(e.kind, AppEventKind::MemberMessage(_))));
}

#[tokio::test]
async fn an_answer_with_a_changed_input_reaches_the_provider_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, provider, id) = auto_session(dir.path(), false).await;
    *provider.next_turn.lock().unwrap() = Some(Turn::AskPermission);
    send_no_wait(&h, id, "ask me");
    h.until_status(5, SessionStatus::NeedsApproval).await;
    let answered = r#"{"questions":[],"answers":{"Which?":"This"}}"#;
    h.tx.send(ManagerCmd::RespondPermission {
        session_id: id,
        request_id: "r1".into(),
        allow: true,
        enable_auto: false,
        updated_input: Some(answered.into()),
    })
    .unwrap();
    h.until_status(5, SessionStatus::Idle).await;
    assert_eq!(
        *provider.responses.lock().unwrap(),
        [("r1".to_string(), true)]
    );
    assert_eq!(
        *provider.updated_inputs.lock().unwrap(),
        [Some(answered.to_string())]
    );
}

#[tokio::test]
async fn respond_permission_announces_the_resolved_request() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, provider, id) = auto_session(dir.path(), false).await;
    *provider.next_turn.lock().unwrap() = Some(Turn::AskPermission);
    send_no_wait(&h, id, "run it");
    h.until_status(5, SessionStatus::NeedsApproval).await;
    h.tx.send(ManagerCmd::RespondPermission {
        session_id: id,
        request_id: "r1".into(),
        allow: true,
        updated_input: None,
        enable_auto: false,
    })
    .unwrap();
    let events = h.until_status(5, SessionStatus::Idle).await;
    let resolved: Vec<_> = events
        .iter()
        .filter(|e| matches!(&e.kind, AppEventKind::PermissionResolved { request_id, .. } if request_id == "r1"))
        .collect();
    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0].session_id, Some(id));
    assert!(matches!(
        resolved[0].kind,
        AppEventKind::PermissionResolved {
            auto_enabled: false,
            ..
        }
    ));
}

#[tokio::test]
async fn approving_with_auto_announces_that_auto_is_on() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, provider, id) = auto_session(dir.path(), false).await;
    *provider.next_turn.lock().unwrap() = Some(Turn::AskPermission);
    send_no_wait(&h, id, "run it");
    h.until_status(5, SessionStatus::NeedsApproval).await;
    h.tx.send(ManagerCmd::RespondPermission {
        session_id: id,
        request_id: "r1".into(),
        allow: true,
        updated_input: None,
        enable_auto: true,
    })
    .unwrap();
    let events = h.until_status(5, SessionStatus::Idle).await;
    assert!(events.iter().any(|e| matches!(
        e.kind,
        AppEventKind::PermissionResolved {
            auto_enabled: true,
            ..
        }
    )));
}

#[tokio::test]
async fn denying_with_auto_requested_does_not_announce_auto() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, provider, id) = auto_session(dir.path(), false).await;
    *provider.next_turn.lock().unwrap() = Some(Turn::AskPermission);
    send_no_wait(&h, id, "run it");
    h.until_status(5, SessionStatus::NeedsApproval).await;
    h.tx.send(ManagerCmd::RespondPermission {
        session_id: id,
        request_id: "r1".into(),
        allow: false,
        updated_input: None,
        enable_auto: true,
    })
    .unwrap();
    let events = h.until_status(5, SessionStatus::Idle).await;
    assert!(events.iter().any(|e| matches!(
        e.kind,
        AppEventKind::PermissionResolved {
            auto_enabled: false,
            ..
        }
    )));
}

fn send_no_wait(h: &Harness, id: SessionId, text: &str) {
    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: id,
        text: text.into(),
        delivery: None,
        context: None,
    })
    .unwrap();
}

#[tokio::test]
async fn other_providers_take_an_auto_change_without_a_respawn() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, provider, id) = auto_session(dir.path(), false).await;
    send(&mut h, id, "hello").await;
    set_auto(&h, id, false);
    set_auto(&h, id, true);
    assert_eq!(spawned(&provider, 1).await.len(), 1);
    send(&mut h, id, "again").await;
    assert_eq!(provider.spawns.lock().unwrap().len(), 1);
}

// ---- Computer Use ------------------------------------------------------------------------------

fn computer_spec() -> xade_core::McpSpec {
    xade_core::McpSpec {
        name: xade_core::computer::SERVER_NAME.to_string(),
        command: "xade".into(),
        args: vec!["--mcp-computer".into()],
        env: vec![("XADE_COMPUTER_TOKEN".into(), "t".into())],
    }
}

fn set_computer(h: &Harness, id: SessionId, spec: Option<xade_core::McpSpec>) {
    h.tx.send(ManagerCmd::SetComputerUse {
        session_id: id,
        spec,
    })
    .unwrap();
}

/// Whether each spawn so far had the `computer` tool, once there are at least `n`.
async fn attached(provider: &FakeProvider, n: usize) -> Vec<bool> {
    spawned(provider, n).await;
    let spawns = provider.spawns.lock().unwrap();
    spawns.iter().map(|c| c.computer_use.is_some()).collect()
}

#[tokio::test]
async fn enabling_computer_use_respawns_once_and_disabling_never_does() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(FakeProvider::default());
    let mut h = common::start(dir.path(), provider.clone()).await;
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "hello").await;
    set_computer(&h, id, Some(computer_spec()));
    assert_eq!(attached(&provider, 2).await, [false, true]);
    assert_eq!(provider.spawns.lock().unwrap()[1].resume, resumed());
    set_computer(&h, id, None);
    set_computer(&h, id, Some(computer_spec()));
    assert_eq!(attached(&provider, 2).await, [false, true]);
}

#[tokio::test]
async fn computer_use_enabled_mid_turn_attaches_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(FakeProvider::default());
    let mut h = common::start(dir.path(), provider.clone()).await;
    let id = create(&mut h, ProviderId::Claude).await;
    *provider.next_turn.lock().unwrap() = Some(Turn::Hold);
    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: id,
        text: "long".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    h.until_status(5, SessionStatus::Streaming).await;
    set_computer(&h, id, Some(computer_spec()));
    assert_eq!(attached(&provider, 1).await, [false], "the turn goes on");
    h.tx.send(ManagerCmd::Interrupt { session_id: id }).unwrap();
    h.until_status(5, SessionStatus::Idle).await;
    assert_eq!(attached(&provider, 2).await, [false, true]);
}

#[tokio::test]
async fn a_dormant_session_wakes_with_computer_use() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(FakeProvider::default());
    let mut h = common::start(dir.path(), provider.clone()).await;
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "hello").await;
    close(&mut h, id).await;
    open(&mut h, id).await;
    set_computer(&h, id, Some(computer_spec()));
    assert_eq!(attached(&provider, 1).await, [false]);
    send(&mut h, id, "again").await;
    assert_eq!(attached(&provider, 2).await, [false, true]);
}

#[tokio::test]
async fn computer_screenshots_and_typed_text_are_never_stored() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(FakeProvider::default());
    let mut h = common::start(dir.path(), provider.clone()).await;
    let id = create(&mut h, ProviderId::Claude).await;
    *provider.next_turn.lock().unwrap() = Some(Turn::Computer);
    send(&mut h, id, "type it").await;
    xade_runtime::flush(&h.writer).await;
    let (_, messages) = h.reader.load_session(id).await.unwrap();
    let call = messages.iter().find(|m| m.role == Role::ToolCall).unwrap();
    assert!(call
        .tool_payload_json
        .as_deref()
        .unwrap()
        .contains("[typed 7 chars]"));
    let result = messages
        .iter()
        .find(|m| m.role == Role::ToolResult)
        .unwrap();
    assert_eq!(result.content_text, "[screenshot 1280x800] [data]");
    assert_eq!(result.tool_payload_json, None);
}

#[tokio::test]
async fn an_auto_change_respawns_a_process_built_for_it_only_while_it_has_the_tool() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(FakeProvider::default());
    provider.computer_follows_auto.store(true, Ordering::SeqCst);
    let mut h = common::start(dir.path(), provider.clone()).await;
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "hello").await;
    // Without the tool an Auto change is applied live.
    set_auto(&h, id, false);
    assert_eq!(spawned(&provider, 1).await.len(), 1);
    set_computer(&h, id, Some(computer_spec()));
    assert_eq!(attached(&provider, 2).await, [false, true]);
    set_auto(&h, id, true);
    assert_eq!(attached(&provider, 3).await, [false, true, true]);
    assert!(provider.spawns.lock().unwrap()[2].auto_mode);
}

// ---- Built-in tools server ----------------------------------------------------------------

fn tools_spec_for(exe: &std::path::Path, cwd: &std::path::Path) -> (String, String, Vec<String>) {
    (
        xade_core::TOOLS_MCP_SERVER_NAME.to_string(),
        exe.to_string_lossy().into_owned(),
        vec![
            xade_core::MCP_TOOLS_FLAG.to_string(),
            cwd.to_string_lossy().into_owned(),
        ],
    )
}

#[tokio::test]
async fn tools_attach_at_every_session_spawn_when_the_provider_supports_them() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(FakeProvider::default());
    provider.supports_tools.store(true, Ordering::SeqCst);
    provider
        .instructions_supported
        .store(true, Ordering::SeqCst);
    let exe = PathBuf::from("/apps/xade");
    let mut h =
        common::start_with_tools(dir.path(), vec![provider.clone()], Some(exe.clone())).await;
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "hello").await;

    h.tx.send(ManagerCmd::SetModel {
        session_id: id,
        model_id: "haiku".into(),
    })
    .unwrap();
    for _ in 0..50 {
        if provider.spawns.lock().unwrap().len() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    close(&mut h, id).await;
    open(&mut h, id).await;
    send(&mut h, id, "wake").await;

    let (name, command, args) = tools_spec_for(&exe, &h.cwd);
    let spawns = provider.spawns.lock().unwrap();
    assert!(spawns.len() >= 3, "create, respawn, wake: {}", spawns.len());
    for (index, spawn) in spawns.iter().enumerate() {
        let tools = spawn
            .tools
            .as_ref()
            .unwrap_or_else(|| panic!("spawn {index} lacks tools"));
        assert_eq!(tools.name, name);
        assert_eq!(tools.command.to_string_lossy(), command);
        assert_eq!(tools.args, args);
        assert!(tools.env.is_empty());
        assert!(spawn.computer_use.is_none());
    }
}

#[tokio::test]
async fn tools_are_kept_on_the_startup_retry_spawn() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(FakeProvider::default());
    provider.supports_tools.store(true, Ordering::SeqCst);
    provider
        .instructions_supported
        .store(true, Ordering::SeqCst);
    let exe = PathBuf::from("/apps/xade");
    let mut h =
        common::start_with_tools(dir.path(), vec![provider.clone()], Some(exe.clone())).await;
    h.tx.send(ManagerCmd::SetPreamble(Some("note".into())))
        .unwrap();
    let id = create(&mut h, ProviderId::Claude).await;
    provider.exit_before_output.store(1, Ordering::SeqCst);
    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: id,
        text: "first".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    h.until_status(5, SessionStatus::Idle).await;
    let (name, command, args) = tools_spec_for(&exe, &h.cwd);
    let spawns = provider.spawns.lock().unwrap();
    assert_eq!(spawns.len(), 2, "create then startup retry");
    for spawn in spawns.iter() {
        let tools = spawn.tools.as_ref().expect("tools on retry");
        assert_eq!(tools.name, name);
        assert_eq!(tools.command.to_string_lossy(), command);
        assert_eq!(tools.args, args);
    }
}

#[tokio::test]
async fn tools_are_not_attached_without_an_executable_or_provider_support() {
    let dir = tempfile::tempdir().unwrap();
    let unsupported = Arc::new(FakeProvider::default());
    let mut h = common::start_with_tools(
        dir.path(),
        vec![unsupported.clone()],
        Some(PathBuf::from("/apps/xade")),
    )
    .await;
    let _id = create(&mut h, ProviderId::Claude).await;
    assert!(unsupported.spawns.lock().unwrap()[0].tools.is_none());

    let dir = tempfile::tempdir().unwrap();
    let supported = Arc::new(FakeProvider::default());
    supported.supports_tools.store(true, Ordering::SeqCst);
    let mut h = common::start_with(dir.path(), vec![supported.clone()]).await;
    let _id = create(&mut h, ProviderId::Claude).await;
    assert!(supported.spawns.lock().unwrap()[0].tools.is_none());
}

#[tokio::test]
async fn an_auto_change_does_not_respawn_a_session_with_only_tools() {
    let dir = tempfile::tempdir().unwrap();
    let provider = Arc::new(FakeProvider::default());
    provider.supports_tools.store(true, Ordering::SeqCst);
    provider.computer_follows_auto.store(true, Ordering::SeqCst);
    let mut h = common::start_with_tools(
        dir.path(),
        vec![provider.clone()],
        Some(PathBuf::from("/apps/xade")),
    )
    .await;
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "hello").await;
    assert!(provider.spawns.lock().unwrap()[0].tools.is_some());
    set_auto(&h, id, false);
    set_auto(&h, id, true);
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert_eq!(provider.spawns.lock().unwrap().len(), 1);
}

// ---- Diff review ----

fn run_git(dir: &std::path::Path, args: &[&str]) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// A repository in `dir` with one commit; false when git is not available (the test is skipped).
fn committed_repo(dir: &std::path::Path) -> bool {
    std::fs::write(dir.join("f.txt"), "one\n").unwrap();
    run_git(dir, &["init", "-q"])
        && run_git(dir, &["add", "-A"])
        && run_git(dir, &["commit", "-q", "-m", "init"])
}

/// Like `committed_repo`, then an uncommitted change.
fn dirty_repo(dir: &std::path::Path) -> bool {
    let ok = committed_repo(dir);
    std::fs::write(dir.join("f.txt"), "one\nchanged\n").unwrap();
    ok
}

fn review(h: &Harness, id: SessionId, by: ProviderId) {
    review_with(h, id, by, None, None);
}

fn review_with(
    h: &Harness,
    id: SessionId,
    by: ProviderId,
    model_id: Option<&str>,
    effort: Option<Effort>,
) {
    h.tx.send(ManagerCmd::ReviewDiff {
        session_id: id,
        provider: by,
        model_id: model_id.map(Into::into),
        effort,
        instructions: None,
        scope: xade_runtime::ReviewScope::Session(Vec::new()),
    })
    .unwrap();
}

fn review_ended(e: &xade_runtime::AppEvent) -> bool {
    matches!(
        e.kind,
        AppEventKind::DiffReviewReady { .. } | AppEventKind::DiffReviewFailed { .. }
    )
}

/// The reason of a review that failed; panics on any other end.
fn failure(events: &[xade_runtime::AppEvent]) -> String {
    match &events.last().unwrap().kind {
        AppEventKind::DiffReviewFailed { message, .. } => message.clone(),
        other => panic!("the review did not fail: {other:?}"),
    }
}

fn markers_left(h: &Harness) -> usize {
    std::fs::read_dir(&h.forks).map_or(0, |d| {
        d.filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|x| x == "throwaway"))
            .count()
    })
}

#[tokio::test]
async fn a_review_is_stored_in_a_live_session_as_the_guests_message() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, agy) = both(dir.path()).await;
    if !dirty_repo(&h.cwd) {
        return;
    }
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "add the greeting").await;

    review(&h, id, ProviderId::Antigravity);
    let ev = h.until(10, review_ended).await;
    assert!(ev.iter().any(|e| e.session_id == Some(id)
        && matches!(&e.kind, AppEventKind::DiffReviewStarted { reviewer }
            if *reviewer == ProviderId::Antigravity)));
    let AppEventKind::DiffReviewReady {
        reviewer,
        message,
        suggested_prompt,
    } = &ev.last().unwrap().kind
    else {
        panic!("the review did not finish: {:?}", ev.last());
    };
    assert_eq!(*reviewer, ProviderId::Antigravity);
    assert_eq!(ev.last().unwrap().session_id, Some(id));
    assert_eq!(message.role, Role::Assistant);
    assert_eq!(message.provider_id, Some(ProviderId::Antigravity));
    assert_eq!(message.tool_name.as_deref(), Some("diff_review"));
    assert_eq!(message.content_text, "pong");
    assert_eq!(*suggested_prompt, None);
    assert_eq!(message.seq, 5, "after the four messages of the first turn");
    // What the reviewing turn spent is kept with the message, and survives storage.
    let spent = xade_runtime::parse_review_usage(message.tool_payload_json.as_deref())
        .expect("the turn reported usage");
    assert!(spent.output_tokens == 5 && spent.total() >= 5, "{spent:?}");

    // Stored, once, after the conversation.
    xade_runtime::flush(&h.writer).await;
    let (_, stored) = h.reader.load_session(id).await.unwrap();
    assert_eq!(stored.len(), 5);
    assert_eq!(stored.last().unwrap().id, message.id);
    assert_eq!(
        stored.last().unwrap().tool_payload_json,
        message.tool_payload_json
    );

    // The guest got the intent and the diff, on its own throwaway turn; the host saw nothing.
    let prompts = agy.prompts();
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("add the greeting"), "{}", prompts[0]);
    assert!(
        prompts[0].contains("diff --git a/f.txt b/f.txt"),
        "{}",
        prompts[0]
    );
    assert!(prompts[0].contains("+changed"), "{}", prompts[0]);
    assert!(
        !prompts[0].starts_with('@'),
        "no file mention to ask permission for"
    );
    assert_eq!(claude.prompts(), ["add the greeting"]);
    let cfg = agy.spawns.lock().unwrap()[0].clone();
    assert!(!cfg.auto_mode && cfg.resume.is_none() && cfg.computer_use.is_none());
    assert!(
        cfg.tools.is_none(),
        "throwaway review turns carry no tools server"
    );
    assert_eq!(cfg.cwd, h.cwd);
    // Its conversation and marker are gone.
    assert_eq!(*agy.deleted.lock().unwrap(), ["fake-session"]);
    assert_eq!(markers_left(&h), 0);

    // The session carries on; numbers never repeat.
    send(&mut h, id, "thanks").await;
    xade_runtime::flush(&h.writer).await;
    let (_, stored) = h.reader.load_session(id).await.unwrap();
    let seqs: Vec<i64> = stored.iter().map(|m| m.seq).collect();
    assert_eq!(seqs, (1..=stored.len() as i64).collect::<Vec<_>>());
}

#[tokio::test]
async fn a_review_runs_on_the_chosen_model_and_a_supported_effort() {
    let dir = tempfile::tempdir().unwrap();
    let claude = Arc::new(FakeProvider::new(ProviderId::Claude));
    let mut agy = FakeProvider::new(ProviderId::Antigravity);
    agy.models = vec![ModelOption {
        id: "gem".into(),
        label: "Gem".into(),
        description: String::new(),
        effort_levels: vec![Effort::Low],
    }];
    let agy = Arc::new(agy);
    let mut h = common::start_with(dir.path(), vec![claude.clone(), agy.clone()]).await;
    agy.instructions_supported.store(true, Ordering::SeqCst);
    h.tx.send(ManagerCmd::SetChecksPrompt(Some("[checks]".into())))
        .unwrap();
    if !dirty_repo(&h.cwd) {
        return;
    }
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "add the greeting").await;

    // What the user picked reaches the reviewer's spawn.
    review_with(
        &h,
        id,
        ProviderId::Antigravity,
        Some("gem"),
        Some(Effort::Low),
    );
    h.until(10, review_ended).await;
    // An effort the model does not take falls back to the default; no model: the provider's own.
    review_with(
        &h,
        id,
        ProviderId::Antigravity,
        Some("gem"),
        Some(Effort::Max),
    );
    h.until(10, review_ended).await;
    review_with(&h, id, ProviderId::Antigravity, None, None);
    h.until(10, review_ended).await;

    let spawns = agy.spawns.lock().unwrap();
    let picked: Vec<_> = spawns
        .iter()
        .map(|c| (c.model_id.as_str(), c.effort))
        .collect();
    assert_eq!(
        picked,
        [
            ("gem", Effort::Low),
            ("gem", Effort::Default),
            ("fake", Effort::Default)
        ]
    );
    assert!(
        spawns.iter().all(|c| c.instructions.is_none()),
        "diff review throwaway turns get no top instructions"
    );
}

#[tokio::test]
async fn a_review_follows_the_instructions_it_is_given() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, agy) = both(dir.path()).await;
    if !dirty_repo(&h.cwd) {
        return;
    }
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "add the greeting").await;

    h.tx.send(ManagerCmd::ReviewDiff {
        session_id: id,
        provider: ProviderId::Antigravity,
        model_id: None,
        effort: None,
        instructions: Some("Only check naming.".into()),
        scope: xade_runtime::ReviewScope::Session(Vec::new()),
    })
    .unwrap();
    h.until(10, review_ended).await;
    let prompts = agy.prompts();
    assert!(
        prompts[0].starts_with("Only check naming.\n\n"),
        "{}",
        prompts[0]
    );
    assert!(prompts[0].contains("+changed") && prompts[0].contains("add the greeting"));
    assert!(
        !prompts[0].contains("Verdict"),
        "the bundled text is replaced"
    );
}

#[tokio::test]
async fn a_review_is_stored_in_a_dormant_session_without_waking_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    if !dirty_repo(&h.cwd) {
        return;
    }
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "first").await;
    close(&mut h, id).await;
    open(&mut h, id).await;
    assert_eq!(
        claude.spawns.lock().unwrap().len(),
        1,
        "dormant: nothing spawned"
    );

    review(&h, id, ProviderId::Antigravity);
    let ev = h.until(10, review_ended).await;
    let AppEventKind::DiffReviewReady { message, .. } = &ev.last().unwrap().kind else {
        panic!("the review did not finish: {:?}", ev.last());
    };
    assert_eq!(message.seq, 5);
    assert_eq!(claude.spawns.lock().unwrap().len(), 1, "still dormant");
    xade_runtime::flush(&h.writer).await;
    let (_, stored) = h.reader.load_session(id).await.unwrap();
    assert_eq!(stored.last().unwrap().id, message.id);

    // Waking it later continues the numbering, and its provider is given the review.
    send(&mut h, id, "second").await;
    assert_eq!(
        claude.prompts().last().unwrap(),
        "<guest_diff_review reviewer=\"Fake\">\npong\n</guest_diff_review>\nsecond"
    );
    xade_runtime::flush(&h.writer).await;
    let (_, stored) = h.reader.load_session(id).await.unwrap();
    let seqs: Vec<i64> = stored.iter().map(|m| m.seq).collect();
    assert_eq!(seqs, (1..=stored.len() as i64).collect::<Vec<_>>());
}

#[tokio::test]
async fn nothing_to_review_fails_before_any_provider_starts() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, agy) = both(dir.path()).await;
    // Not a repository.
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "hi").await;
    review(&h, id, ProviderId::Antigravity);
    let ev = h.until(10, review_ended).await;
    assert!(
        failure(&ev).contains("not a git repository"),
        "{}",
        failure(&ev)
    );

    // A clean tree.
    if !committed_repo(&h.cwd) {
        return;
    }
    review(&h, id, ProviderId::Antigravity);
    let ev = h.until(10, review_ended).await;
    assert!(
        failure(&ev).contains("no uncommitted changes"),
        "{}",
        failure(&ev)
    );
    assert!(agy.spawns.lock().unwrap().is_empty());
    xade_runtime::flush(&h.writer).await;
    assert_eq!(h.reader.load_session(id).await.unwrap().1.len(), 4);
}

#[tokio::test]
async fn a_second_review_is_refused_and_cancel_ends_the_first_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, agy) = both(dir.path()).await;
    if !dirty_repo(&h.cwd) {
        return;
    }
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "hi").await;

    *agy.next_turn.lock().unwrap() = Some(Turn::StartedThenHold);
    review(&h, id, ProviderId::Antigravity);
    h.until(10, |e| {
        matches!(&e.kind, AppEventKind::Throwaway { active: true, .. })
    })
    .await;
    assert_eq!(
        markers_left(&h),
        1,
        "a crash now would leave a marker to sweep"
    );

    review(&h, id, ProviderId::Antigravity);
    let ev = h.until(10, review_ended).await;
    assert!(failure(&ev).contains("already running"), "{}", failure(&ev));

    h.tx.send(ManagerCmd::CancelReviewDiff { session_id: id })
        .unwrap();
    let ev = h.until(10, review_ended).await;
    assert!(failure(&ev).contains("cancelled"), "{}", failure(&ev));
    assert_eq!(ev.last().unwrap().session_id, Some(id));
    assert_eq!(*agy.deleted.lock().unwrap(), ["fake-session"]);
    assert_eq!(markers_left(&h), 0);
    xade_runtime::flush(&h.writer).await;
    let (_, stored) = h.reader.load_session(id).await.unwrap();
    assert!(stored
        .iter()
        .all(|m| m.tool_name.as_deref() != Some("diff_review")));

    // A new review can start once the first one ended.
    review(&h, id, ProviderId::Antigravity);
    let ev = h.until(10, review_ended).await;
    assert!(matches!(
        &ev.last().unwrap().kind,
        AppEventKind::DiffReviewReady { .. }
    ));
}

#[tokio::test]
async fn closing_the_session_cancels_its_review_and_stores_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, agy) = both(dir.path()).await;
    if !dirty_repo(&h.cwd) {
        return;
    }
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "hi").await;
    *agy.next_turn.lock().unwrap() = Some(Turn::StartedThenHold);
    review(&h, id, ProviderId::Antigravity);
    h.until(10, |e| {
        matches!(&e.kind, AppEventKind::Throwaway { active: true, .. })
    })
    .await;
    h.tx.send(ManagerCmd::Close { session_id: id }).unwrap();
    let ev = h.until(10, review_ended).await;
    assert!(failure(&ev).contains("cancelled"), "{}", failure(&ev));
    xade_runtime::flush(&h.writer).await;
    let (_, stored) = h.reader.load_session(id).await.unwrap();
    assert_eq!(stored.len(), 4);
    assert_eq!(*agy.deleted.lock().unwrap(), ["fake-session"]);
}

#[tokio::test]
async fn a_guest_that_asks_for_a_permission_is_denied_but_may_still_answer() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, agy) = both(dir.path()).await;
    if !dirty_repo(&h.cwd) {
        return;
    }
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "hi").await;
    *agy.next_turn.lock().unwrap() = Some(Turn::AskPermission);
    review(&h, id, ProviderId::Antigravity);
    let ev = h.until(10, review_ended).await;
    // The request was refused, yet the review it gave afterwards is kept.
    assert_eq!(*agy.responses.lock().unwrap(), [("r1".to_string(), false)]);
    assert!(
        ev.iter().any(|e| matches!(&e.kind,
            AppEventKind::DiffReviewReady { message, .. } if message.content_text == "after the denial")),
        "{ev:?}"
    );
    assert_eq!(*agy.deleted.lock().unwrap(), ["fake-session"]);
}

#[tokio::test]
async fn a_review_by_a_missing_provider_or_of_a_closed_session_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, _agy) = both(dir.path()).await;
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "hi").await;
    review(&h, id, ProviderId::Codex);
    let ev = h.until(10, review_ended).await;
    assert!(failure(&ev).contains("not available"), "{}", failure(&ev));
    close(&mut h, id).await;
    review(&h, id, ProviderId::Antigravity);
    let ev = h.until(10, review_ended).await;
    assert!(failure(&ev).contains("not open"), "{}", failure(&ev));
}

/// The user messages stored in `id`, oldest first.
async fn user_texts(h: &Harness, id: SessionId) -> Vec<String> {
    xade_runtime::flush(&h.writer).await;
    let (_, stored) = h.reader.load_session(id).await.unwrap();
    stored
        .into_iter()
        .filter(|m| m.role == Role::User)
        .map(|m| m.content_text)
        .collect()
}

#[tokio::test]
async fn the_sessions_provider_gets_the_review_with_the_next_message_only() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    if !dirty_repo(&h.cwd) {
        return;
    }
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "add the greeting").await;
    review(&h, id, ProviderId::Antigravity);
    h.until(10, review_ended).await;

    send(&mut h, id, "thanks").await;
    assert_eq!(
        claude.prompts().last().unwrap(),
        "<guest_diff_review reviewer=\"Fake\">\npong\n</guest_diff_review>\nthanks"
    );
    // The stored message is the user's own words; the next prompt carries no review again.
    assert_eq!(user_texts(&h, id).await, ["add the greeting", "thanks"]);
    send(&mut h, id, "and again").await;
    assert_eq!(claude.prompts().last().unwrap(), "and again");
}

#[tokio::test]
async fn a_slash_command_keeps_the_review_for_the_next_message() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    if !dirty_repo(&h.cwd) {
        return;
    }
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "hi").await;
    review(&h, id, ProviderId::Antigravity);
    h.until(10, review_ended).await;
    send(&mut h, id, "/compact").await;
    assert_eq!(claude.prompts().last().unwrap(), "/compact");
    send(&mut h, id, "go on").await;
    assert!(claude
        .prompts()
        .last()
        .unwrap()
        .starts_with("<guest_diff_review reviewer=\"Fake\">"));
}

#[tokio::test]
async fn a_suggested_prompt_is_split_off_kept_beside_the_review_and_never_sent_to_the_provider() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, agy) = both(dir.path()).await;
    if !dirty_repo(&h.cwd) {
        return;
    }
    *agy.answer.lock().unwrap() = Some(
        "Bug at f.txt:2.\n\n<suggested_prompt>\nFix f.txt line 2.\n</suggested_prompt>".into(),
    );
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "hi").await;
    review(&h, id, ProviderId::Antigravity);
    let ev = h.until(10, review_ended).await;
    let AppEventKind::DiffReviewReady {
        message,
        suggested_prompt,
        ..
    } = &ev.last().unwrap().kind
    else {
        panic!("the review did not finish: {:?}", ev.last());
    };
    assert_eq!(suggested_prompt.as_deref(), Some("Fix f.txt line 2."));
    assert_eq!(message.content_text, "Bug at f.txt:2.");
    xade_runtime::flush(&h.writer).await;
    let (_, stored) = h.reader.load_session(id).await.unwrap();
    assert_eq!(stored.last().unwrap().content_text, "Bug at f.txt:2.");
    // The suggestion is not in the text but in the message's payload, so it outlives the event.
    assert_eq!(
        xade_runtime::parse_review_suggested_prompt(
            stored.last().unwrap().tool_payload_json.as_deref()
        )
        .as_deref(),
        Some("Fix f.txt line 2.")
    );
    assert_eq!(
        stored.last().unwrap().tool_payload_json,
        message.tool_payload_json
    );

    send(&mut h, id, "Fix f.txt line 2.").await;
    let prompt = claude.prompts().last().unwrap().clone();
    assert!(prompt.contains("Bug at f.txt:2."), "{prompt}");
    assert!(!prompt.contains("suggested_prompt"), "{prompt}");
}

#[tokio::test]
async fn a_review_waiting_for_the_turn_to_end_fails_when_the_session_ends_first() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    if !dirty_repo(&h.cwd) {
        return;
    }
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "hi").await;
    // A turn that does not end: the review that arrives meanwhile waits for it.
    *claude.next_turn.lock().unwrap() = Some(Turn::Hold);
    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: id,
        text: "again".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    h.until_status(5, SessionStatus::Streaming).await;
    review(&h, id, ProviderId::Antigravity);
    h.until(10, |e| {
        matches!(&e.kind, AppEventKind::Throwaway { active: false, .. })
    })
    .await;
    // The manager hands it to the actor right after; give it the moment it needs.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    h.tx.send(ManagerCmd::Close { session_id: id }).unwrap();
    let ev = h.until(10, review_ended).await;
    assert_eq!(
        failure(&ev),
        "The session ended before the review could be added."
    );
    assert_eq!(ev.last().unwrap().session_id, Some(id));
    xade_runtime::flush(&h.writer).await;
    let (_, stored) = h.reader.load_session(id).await.unwrap();
    assert!(stored
        .iter()
        .all(|m| m.tool_name.as_deref() != Some("diff_review")));
}

#[tokio::test]
async fn a_turn_that_ends_with_no_output_keeps_the_review_for_the_next_send() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    if !dirty_repo(&h.cwd) {
        return;
    }
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "hi").await;
    review(&h, id, ProviderId::Antigravity);
    h.until(10, review_ended).await;

    let block = "<guest_diff_review reviewer=\"Fake\">\npong\n</guest_diff_review>";
    *claude.next_turn.lock().unwrap() = Some(Turn::ErrorNoOutput);
    send(&mut h, id, "second").await;
    assert_eq!(
        claude.prompts().last().unwrap(),
        &format!("{block}\nsecond")
    );
    // The provider never answered: the next message carries the review again, once.
    send(&mut h, id, "third").await;
    assert_eq!(claude.prompts().last().unwrap(), &format!("{block}\nthird"));
    send(&mut h, id, "fourth").await;
    assert_eq!(claude.prompts().last().unwrap(), "fourth");
}

async fn send_as(h: &mut Harness, id: SessionId, text: &str) -> uuid::Uuid {
    let message_id = uuid::Uuid::new_v4();
    h.tx.send(ManagerCmd::Send {
        message_id: Some(message_id),
        session_id: id,
        text: text.into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    h.until_status(5, SessionStatus::Idle).await;
    message_id
}

/// Sends `RewindSession` and returns its reply: the messages left, or the failure.
async fn rewind(
    h: &mut Harness,
    id: SessionId,
    from: uuid::Uuid,
) -> Result<Vec<xade_core::Message>, String> {
    h.tx.send(ManagerCmd::RewindSession {
        session_id: id,
        from_message_id: from,
    })
    .unwrap();
    let evs = h
        .until(5, |e| {
            matches!(
                e.kind,
                AppEventKind::SessionRewound { .. } | AppEventKind::RewindFailed { .. }
            )
        })
        .await;
    match evs.into_iter().last().map(|e| e.kind) {
        Some(AppEventKind::SessionRewound { messages, .. }) => Ok(messages),
        Some(AppEventKind::RewindFailed { error, .. }) => Err(error),
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn a_rewind_erases_the_turns_and_the_next_send_continues_from_what_is_left() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    let id = create(&mut h, ProviderId::Claude).await;
    let _first = send_as(&mut h, id, "remember the word apple").await;
    let second = send_as(&mut h, id, "now the word pear").await;
    xade_runtime::flush(&h.writer).await;
    let (_, before) = h.reader.load_session(id).await.unwrap();
    // The window's id is the stored id.
    assert!(before.iter().any(|m| m.id == second));

    let left = rewind(&mut h, id, second).await.expect("rewound");
    assert_eq!(left.len(), before.len() / 2);
    assert!(left.iter().all(|m| !m.content_text.contains("pear")));
    // The provider's copy went first, then the row's reference to it.
    assert_eq!(claude.delete_calls.load(Ordering::SeqCst), 1);
    assert_eq!(claude.deleted.lock().unwrap().as_slice(), ["fake-session"]);
    let (row, stored) = h.reader.load_session(id).await.unwrap();
    assert_eq!(row.provider_session_id, None);
    assert_eq!(stored.len(), left.len());

    // The next send starts a fresh conversation with only what remains as its history.
    send(&mut h, id, "what was the word?").await;
    let prompt = claude.prompts().last().cloned().unwrap();
    assert!(prompt.starts_with(&transcript_line(&h, id)), "{prompt}");
    assert!(prompt.ends_with("what was the word?"), "{prompt}");
    let history = std::fs::read_to_string(transcript_file(&h, id)).unwrap();
    assert!(
        history.contains("[user] remember the word apple"),
        "{history}"
    );
    assert!(!history.contains("pear"), "{history}");
}

#[tokio::test]
async fn rewinding_the_first_message_leaves_an_empty_session_that_starts_fresh() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    let id = create(&mut h, ProviderId::Claude).await;
    let first = send_as(&mut h, id, "remember the word apple").await;
    let title = title_of(&h, id).await;

    let left = rewind(&mut h, id, first).await.expect("rewound");
    assert!(left.is_empty());
    let (row, _) = h.reader.load_session(id).await.unwrap();
    assert_eq!((row.title, row.sent_model_id), (title, String::new()));

    send(&mut h, id, "hello again").await;
    assert_eq!(
        claude.prompts().last().map(String::as_str),
        Some("hello again")
    );
}

#[tokio::test]
async fn a_rewind_that_cannot_erase_the_transcript_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    let id = create(&mut h, ProviderId::Claude).await;
    let first = send_as(&mut h, id, "remember the word apple").await;
    claude.delete_fails.store(true, Ordering::SeqCst);

    let err = rewind(&mut h, id, first).await.expect_err("fails");
    assert!(err.contains("disk on fire"), "{err}");
    xade_runtime::flush(&h.writer).await;
    let (row, stored) = h.reader.load_session(id).await.unwrap();
    assert_eq!(row.provider_session_id.as_deref(), Some("fake-session"));
    assert_eq!(stored.len(), 4);
    // Still usable: it wakes and resumes the same provider conversation.
    claude.delete_fails.store(false, Ordering::SeqCst);
    send(&mut h, id, "still there?").await;
    assert_eq!(
        claude
            .spawns
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .resume
            .as_deref(),
        Some("fake-session")
    );
}

#[tokio::test]
async fn a_rewind_refuses_unknown_non_user_and_busy_targets() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, _agy) = both(dir.path()).await;
    let id = create(&mut h, ProviderId::Claude).await;
    send_as(&mut h, id, "remember the word apple").await;
    xade_runtime::flush(&h.writer).await;
    let (_, stored) = h.reader.load_session(id).await.unwrap();

    assert!(rewind(&mut h, id, uuid::Uuid::new_v4()).await.is_err());
    let assistant = stored.iter().find(|m| m.role == Role::Assistant).unwrap();
    assert!(rewind(&mut h, id, assistant.id).await.is_err());
    let (_, still) = h.reader.load_session(id).await.unwrap();
    assert_eq!(still.len(), stored.len());
}

/// Sends `AskReadOnly` to `provider` over `cwd`; the answer and the way to cancel come back.
fn ask(
    h: &Harness,
    provider: ProviderId,
    cwd: PathBuf,
) -> (
    oneshot::Receiver<Result<xade_runtime::ExtractOutput, String>>,
    tokio::sync::watch::Sender<bool>,
) {
    let (reply, rx) = oneshot::channel();
    let (cancel_tx, cancel) = tokio::sync::watch::channel(false);
    h.tx.send(ManagerCmd::AskReadOnly {
        provider,
        model_id: None,
        effort: None,
        cwd,
        prompt: "what changed?".into(),
        cancel,
        reply,
    })
    .unwrap();
    (rx, cancel_tx)
}

#[tokio::test]
async fn a_read_only_question_is_answered_once_and_stores_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (h, _claude, agy) = both(dir.path()).await;
    let (rx, _cancel) = ask(&h, ProviderId::Antigravity, h.cwd.clone());
    let answer = tokio::time::timeout(std::time::Duration::from_secs(10), rx)
        .await
        .expect("an answer in time")
        .expect("one reply");
    assert!(answer.is_ok(), "{answer:?}");
    assert_eq!(agy.prompts(), ["what changed?"]);
    assert_eq!(*agy.deleted.lock().unwrap(), ["fake-session"]);
    assert_eq!(markers_left(&h), 0);
}

#[tokio::test]
async fn an_unknown_provider_gets_one_error_reply() {
    let dir = tempfile::tempdir().unwrap();
    let (h, _claude, agy) = both(dir.path()).await;
    let (rx, _cancel) = ask(&h, ProviderId::Grok, h.cwd.clone());
    let answer = tokio::time::timeout(std::time::Duration::from_secs(10), rx)
        .await
        .expect("an answer in time")
        .expect("one reply");
    assert!(answer.unwrap_err().contains("not available"));
    assert!(agy.prompts().is_empty());
}

#[tokio::test]
async fn a_folder_that_is_not_there_gets_one_error_reply_and_starts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (h, _claude, agy) = both(dir.path()).await;
    let missing = h.cwd.join("no-such-folder");
    let (rx, _cancel) = ask(&h, ProviderId::Antigravity, missing);
    let answer = tokio::time::timeout(std::time::Duration::from_secs(10), rx)
        .await
        .expect("an answer in time")
        .expect("one reply");
    assert!(answer.unwrap_err().contains("folder"));
    assert!(agy.prompts().is_empty());
    assert_eq!(agy.spawns.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn dropping_the_reply_receiver_stops_the_turn_and_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, agy) = both(dir.path()).await;
    *agy.next_turn.lock().unwrap() = Some(Turn::StartedThenHold);
    let (rx, _cancel) = ask(&h, ProviderId::Antigravity, h.cwd.clone());
    h.until(10, |e| {
        matches!(&e.kind, AppEventKind::Throwaway { active: true, .. })
    })
    .await;
    assert_eq!(markers_left(&h), 1);
    drop(rx);
    eventually(|| *agy.deleted.lock().unwrap() == ["fake-session"]).await;
    assert_eq!(markers_left(&h), 0);
}

#[tokio::test]
async fn the_cancel_channel_stops_the_turn_with_a_cancelled_reply() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, agy) = both(dir.path()).await;
    *agy.next_turn.lock().unwrap() = Some(Turn::StartedThenHold);
    let (rx, cancel) = ask(&h, ProviderId::Antigravity, h.cwd.clone());
    h.until(10, |e| {
        matches!(&e.kind, AppEventKind::Throwaway { active: true, .. })
    })
    .await;
    cancel.send(true).unwrap();
    let answer = tokio::time::timeout(std::time::Duration::from_secs(10), rx)
        .await
        .expect("an answer in time")
        .expect("one reply");
    assert!(answer.unwrap_err().contains("cancelled"));
    assert_eq!(*agy.deleted.lock().unwrap(), ["fake-session"]);
    assert_eq!(markers_left(&h), 0);
}

/// What a `SwitchProvider` replied with.
type Switched = (
    xade_core::Session,
    ProviderId,
    Option<xade_runtime::HandoffNote>,
);

/// Sends `SwitchProvider` and returns its reply.
async fn switch(h: &mut Harness, id: SessionId, to: ProviderId) -> Result<Switched, String> {
    h.tx.send(ManagerCmd::SwitchProvider {
        session_id: id,
        provider: to,
        model_id: "other".into(),
        effort: Effort::High,
    })
    .unwrap();
    let evs = h
        .until(5, |e| {
            matches!(
                e.kind,
                AppEventKind::ProviderSwitched { .. } | AppEventKind::ProviderSwitchFailed { .. }
            )
        })
        .await;
    match evs.into_iter().last().map(|e| e.kind) {
        Some(AppEventKind::ProviderSwitched {
            session,
            from,
            handoff,
        }) => Ok((session, from, handoff)),
        Some(AppEventKind::ProviderSwitchFailed { error, .. }) => Err(error),
        _ => unreachable!(),
    }
}

fn resumes(p: &FakeProvider) -> Vec<Option<String>> {
    let spawns = p.spawns.lock().unwrap();
    spawns.iter().map(|c| c.resume.clone()).collect()
}

fn answers(p: &FakeProvider, text: &str) {
    *p.answer.lock().unwrap() = Some(text.into());
}

async fn stored(h: &Harness, id: SessionId) -> (xade_core::Session, Vec<xade_core::Message>) {
    xade_runtime::flush(&h.writer).await;
    h.reader.load_session(id).await.unwrap()
}

/// A Claude session with one answered turn, then switched to Antigravity.
async fn switched(
    dir: &std::path::Path,
) -> (Harness, Arc<FakeProvider>, Arc<FakeProvider>, SessionId) {
    let (mut h, claude, agy) = both(dir).await;
    answers(&claude, "claude says apple");
    answers(&agy, "agy says pear");
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "first question").await;
    switch(&mut h, id, ProviderId::Antigravity).await.unwrap();
    (h, claude, agy, id)
}

#[tokio::test]
async fn an_empty_session_changes_provider_without_starting_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, agy) = both(dir.path()).await;
    let id = create(&mut h, ProviderId::Claude).await;
    let (session, from, handoff) = switch(&mut h, id, ProviderId::Antigravity).await.unwrap();
    assert_eq!((session.id, from), (id, ProviderId::Claude));
    assert_eq!(handoff, None);
    assert!(agy.spawns.lock().unwrap().is_empty());
    // Nothing is stored until someone writes in it, and it can change again meanwhile.
    xade_runtime::flush(&h.writer).await;
    assert!(h.reader.load_session(id).await.is_err());
    switch(&mut h, id, ProviderId::Claude).await.unwrap();
    switch(&mut h, id, ProviderId::Antigravity).await.unwrap();

    send(&mut h, id, "hello").await;
    assert_eq!(agy.prompts(), ["hello"]);
    assert!(claude.prompts().is_empty());
    let (row, msgs) = stored(&h, id).await;
    assert_eq!(row.provider_id, ProviderId::Antigravity);
    assert_eq!((row.model_id.as_str(), row.effort), ("other", Effort::High));
    assert_eq!(msgs[0].content_text, "hello");
}

/// The model button stays open after the change, for the thinking level.
#[tokio::test]
async fn the_model_and_effort_picked_after_a_provider_change_are_the_ones_used() {
    for empty in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let (mut h, _claude, agy) = both(dir.path()).await;
        let id = create(&mut h, ProviderId::Claude).await;
        if !empty {
            send(&mut h, id, "first question").await;
        }
        switch(&mut h, id, ProviderId::Antigravity).await.unwrap();
        h.tx.send(ManagerCmd::SetModel {
            session_id: id,
            model_id: "picked".into(),
        })
        .unwrap();
        h.tx.send(ManagerCmd::SetEffort {
            session_id: id,
            effort: Effort::Low,
        })
        .unwrap();
        send(&mut h, id, "hello").await;
        {
            let spawns = agy.spawns.lock().unwrap();
            assert_eq!(spawns.len(), 1);
            assert_eq!(
                (spawns[0].model_id.as_str(), spawns[0].effort),
                ("picked", Effort::Low)
            );
        }
        let (row, _) = stored(&h, id).await;
        assert_eq!((row.model_id.as_str(), row.effort), ("picked", Effort::Low));
    }
}

#[tokio::test]
async fn a_new_provider_gets_the_whole_history_once() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, agy) = both(dir.path()).await;
    answers(&claude, "claude says apple");
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "first question").await;
    let (session, from, handoff) = switch(&mut h, id, ProviderId::Antigravity).await.unwrap();
    assert_eq!(from, ProviderId::Claude);
    assert_eq!(session.provider_id, ProviderId::Antigravity);
    assert_eq!(session.provider_session_id, None);
    let note = handoff.expect("a hand-off");
    assert_eq!((note.resumed, note.messages), (false, 2));
    assert!(agy.spawns.lock().unwrap().is_empty(), "nothing starts yet");

    send(&mut h, id, "go on").await;
    send(&mut h, id, "and on").await;
    let prompts = agy.prompts();
    assert!(prompts[0].starts_with("<previous_conversation>"));
    assert!(prompts[0].contains("[user] first question"));
    assert!(prompts[0].contains("[claude] claude says apple"));
    assert!(prompts[0].contains("[tool_result] contents"));
    assert!(prompts[0].ends_with("\ngo on"));
    assert_eq!(prompts[1], "and on", "the history goes once");

    // Each message keeps its author, and the hand-off is never stored.
    let (row, msgs) = stored(&h, id).await;
    assert_eq!(row.provider_session_id.as_deref(), Some("fake-session"));
    let (old, new) = msgs.split_at(4);
    assert!(old
        .iter()
        .all(|m| m.provider_id == Some(ProviderId::Claude)));
    assert!(new.iter().all(|m| m.provider_id.is_none()));
    assert_eq!(new[0].content_text, "go on");
}

#[tokio::test]
async fn going_back_resumes_the_conversation_with_only_what_it_missed() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, agy, id) = switched(dir.path()).await;
    send(&mut h, id, "second question").await;
    let (session, _, handoff) = switch(&mut h, id, ProviderId::Claude).await.unwrap();
    assert_eq!(session.provider_session_id.as_deref(), Some("fake-session"));
    let note = handoff.expect("a hand-off");
    assert_eq!((note.resumed, note.messages), (true, 2));

    send(&mut h, id, "third question").await;
    let last = claude.prompts().last().cloned().unwrap();
    assert!(last.contains("[user] second question"), "{last}");
    assert!(last.contains("[antigravity] agy says pear"), "{last}");
    assert!(!last.contains("claude says apple"), "{last}");
    assert!(last.ends_with("\nthird question"), "{last}");
    assert_eq!(resumes(&claude), [None, Some("fake-session".into())]);

    // And the other way: only Claude's last turn.
    switch(&mut h, id, ProviderId::Antigravity).await.unwrap();
    send(&mut h, id, "fourth question").await;
    let last = agy.prompts().last().cloned().unwrap();
    assert!(last.contains("[user] third question") && !last.contains("second question"));
    assert_eq!(resumes(&agy), [None, Some("fake-session".into())]);
}

#[tokio::test]
async fn changing_your_mind_before_sending_costs_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, agy, id) = switched(dir.path()).await;
    let (session, _, handoff) = switch(&mut h, id, ProviderId::Claude).await.unwrap();
    assert_eq!(session.provider_session_id.as_deref(), Some("fake-session"));
    assert_eq!(handoff, None);
    send(&mut h, id, "go on").await;
    assert_eq!(claude.prompts().last().unwrap(), "go on");
    assert_eq!(resumes(&claude), [None, Some("fake-session".into())]);
    assert!(agy.spawns.lock().unwrap().is_empty());
}

#[tokio::test]
async fn passing_through_a_provider_unused_still_hands_over_everything() {
    let dir = tempfile::tempdir().unwrap();
    let claude = Arc::new(FakeProvider::new(ProviderId::Claude));
    let agy = Arc::new(FakeProvider::new(ProviderId::Antigravity));
    let codex = Arc::new(FakeProvider::new(ProviderId::Codex));
    let all = vec![
        claude.clone() as Arc<dyn AgentProvider>,
        agy.clone(),
        codex.clone(),
    ];
    let mut h = common::start_with(dir.path(), all).await;
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "first question").await;
    switch(&mut h, id, ProviderId::Antigravity).await.unwrap();
    let (_, from, handoff) = switch(&mut h, id, ProviderId::Codex).await.unwrap();
    assert_eq!(from, ProviderId::Antigravity);
    assert_eq!(handoff.expect("a hand-off").messages, 2);
    send(&mut h, id, "go on").await;
    let first = codex.prompts()[0].clone();
    assert!(first.contains("[user] first question"), "{first}");
    assert!(first.contains("[claude] pong"), "{first}");
}

#[tokio::test]
async fn a_pending_hand_off_survives_closing_until_the_provider_answers() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, agy, id) = switched(dir.path()).await;
    // Closed right after the change.
    close(&mut h, id).await;
    h.tx.send(ManagerCmd::Open { session_id: id }).unwrap();
    let evs = h.until_status(5, SessionStatus::Idle).await;
    assert!(evs.iter().any(
        |e| matches!(&e.kind, AppEventKind::HandoffPending(n) if !n.resumed && n.messages == 2)
    ));
    // Closed after it started but before it said anything.
    *agy.next_turn.lock().unwrap() = Some(Turn::StartedThenStop);
    send(&mut h, id, "stopped").await;
    close(&mut h, id).await;
    open(&mut h, id).await;
    send(&mut h, id, "go on").await;
    let last = agy.prompts().last().cloned().unwrap();
    assert!(last.contains("[user] first question"), "{last}");
    assert!(last.contains("[user] stopped"), "{last}");
    assert_eq!(resumes(&agy), [None, Some("fake-session".into())]);
    // Answered: a later start owes nothing.
    close(&mut h, id).await;
    open(&mut h, id).await;
    send(&mut h, id, "done").await;
    assert_eq!(agy.prompts().last().unwrap(), "done");
}

#[tokio::test]
async fn a_slash_command_leaves_the_hand_off_for_the_next_message() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, _claude, agy, id) = switched(dir.path()).await;
    send(&mut h, id, "/status").await;
    assert_eq!(agy.prompts(), ["/status"]);
    // Even when the app closes in between, though the provider has a conversation by now.
    close(&mut h, id).await;
    open(&mut h, id).await;
    send(&mut h, id, "go on").await;
    let last = agy.prompts().last().cloned().unwrap();
    assert!(last.contains("[user] first question"), "{last}");
}

/// A session back in Claude, whose conversation there is gone, after a turn in Antigravity.
async fn back_to_a_lost_conversation(
    dir: &std::path::Path,
) -> (Harness, Arc<FakeProvider>, SessionId) {
    let (mut h, claude, _agy, id) = switched(dir).await;
    send(&mut h, id, "second question").await;
    switch(&mut h, id, ProviderId::Claude).await.unwrap();
    (h, claude, id)
}

#[tokio::test]
async fn a_conversation_that_cannot_be_resumed_starts_again_with_the_whole_history() {
    // Dying before the prompt, on it, with a provider error, and as most CLIs do: a failed turn
    // first, then the exit.
    for (on_spawn, failed_turn, takes, says) in [
        (true, false, 0, None),
        (false, false, 0, Some("Could not resume the thread")),
        (false, true, 400, Some("Could not resume the thread")),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (mut h, claude, id) = back_to_a_lost_conversation(dir.path()).await;
        let counter = if on_spawn {
            &claude.exit_on_spawn
        } else {
            &claude.exit_before_output
        };
        counter.store(1, Ordering::SeqCst);
        claude
            .exit_with_turn_complete
            .store(failed_turn, Ordering::SeqCst);
        claude.exit_takes.store(takes, Ordering::SeqCst);
        *claude.exit_says.lock().unwrap() = says.map(str::to_string);
        h.tx.send(ManagerCmd::Send {
            message_id: None,
            session_id: id,
            text: "third question".into(),
            delivery: None,
            context: None,
        })
        .unwrap();
        let evs = h.until_status(5, SessionStatus::Idle).await;
        assert!(!evs
            .iter()
            .any(|e| matches!(e.kind, AppEventKind::Provider(ProviderEvent::Error(_), _))));

        assert_eq!(resumes(&claude), [None, Some("fake-session".into()), None]);
        let last = claude.prompts().last().cloned().unwrap();
        assert!(last.contains("[user] first question"), "{last}");
        assert!(last.contains("[antigravity] agy says pear"), "{last}");
        assert_eq!(last.matches("<previous_conversation>").count(), 1);
        assert_eq!(last.matches("third question").count(), 1);
        let (row, msgs) = stored(&h, id).await;
        assert_eq!(row.provider_session_id.as_deref(), Some("fake-session-2"));
        assert_eq!(
            msgs.iter()
                .filter(|m| m.content_text == "third question")
                .count(),
            1
        );
        let conversations = h.reader.conversations(id).await.unwrap();
        assert_eq!(conversations.handoff_after, None);
        // The failure may have been about something else: the old one is never deleted.
        assert!(claude.deleted.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn returning_without_sending_still_restarts_a_lost_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy, id) = switched(dir.path()).await;
    // Switch back to Claude without sending anything on Antigravity (0 missed messages).
    let (_, _, handoff) = switch(&mut h, id, ProviderId::Claude).await.unwrap();
    assert_eq!(handoff, None);
    claude.exit_before_output.store(1, Ordering::SeqCst);
    *claude.exit_says.lock().unwrap() = Some("No conversation found with session ID".into());
    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: id,
        text: "still here".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    let evs = h.until_status(5, SessionStatus::Idle).await;
    assert!(!evs
        .iter()
        .any(|e| matches!(e.kind, AppEventKind::Provider(ProviderEvent::Error(_), _))));
    assert_eq!(resumes(&claude), [None, Some("fake-session".into()), None]);
    let last = claude.prompts().last().cloned().unwrap();
    assert!(last.contains("[user] first question"), "{last}");
    assert!(last.contains("still here"), "{last}");
}

#[tokio::test]
async fn a_conversation_open_in_another_app_is_not_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, id) = back_to_a_lost_conversation(dir.path()).await;
    *claude.exit_says.lock().unwrap() = Some(xade_core::CONVERSATION_IN_USE.into());
    claude.exit_with_turn_complete.store(true, Ordering::SeqCst);
    claude.exit_before_output.store(1, Ordering::SeqCst);
    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: id,
        text: "third question".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        matches!(&e.kind, AppEventKind::Status(SessionStatus::Error(m)) if m == xade_core::CONVERSATION_IN_USE)
    })
    .await;
    assert_eq!(resumes(&claude), [None, Some("fake-session".into())]);

    // Closed there: it goes on, told what it missed.
    open(&mut h, id).await;
    send(&mut h, id, "fourth question").await;
    assert_eq!(
        resumes(&claude).last().unwrap().as_deref(),
        Some("fake-session")
    );
    let last = claude.prompts().last().cloned().unwrap();
    assert!(last.contains("[user] second question"), "{last}");
    assert!(claude.deleted.lock().unwrap().is_empty());
}

/// Such as a provider still out of quota: its conversation is fine.
#[tokio::test]
async fn a_failed_first_turn_back_keeps_the_conversation_when_the_provider_lives_on() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, id) = back_to_a_lost_conversation(dir.path()).await;
    *claude.next_turn.lock().unwrap() = Some(Turn::ErrorTurnNoExit);
    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: id,
        text: "third question".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    let evs = h.until_status(8, SessionStatus::Idle).await;
    let errors = evs
        .iter()
        .filter(|e| matches!(e.kind, AppEventKind::Provider(ProviderEvent::Error(_), _)));
    assert_eq!(errors.count(), 1);

    send(&mut h, id, "fourth question").await;
    assert_eq!(resumes(&claude), [None, Some("fake-session".into())]);
    let last = claude.prompts().last().cloned().unwrap();
    assert!(last.contains("[user] second question"), "{last}");
    assert!(claude.deleted.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_provider_that_cannot_start_at_all_loses_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, id) = back_to_a_lost_conversation(dir.path()).await;
    claude.exit_before_output.store(2, Ordering::SeqCst);
    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: id,
        text: "third question".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        matches!(&e.kind, AppEventKind::Status(SessionStatus::Error(_)))
    })
    .await;
    let (row, _) = stored(&h, id).await;
    assert_eq!(row.provider_session_id.as_deref(), Some("fake-session"));
    assert!(claude.deleted.lock().unwrap().is_empty());

    // Working again: the same conversation, told what it missed.
    open(&mut h, id).await;
    send(&mut h, id, "fourth question").await;
    let last = claude.prompts().last().cloned().unwrap();
    assert!(last.contains("[user] second question"), "{last}");
    assert!(last.contains("[user] third question"), "{last}");
    assert!(!last.contains("first question"), "{last}");
    assert_eq!(
        resumes(&claude).last().unwrap().as_deref(),
        Some("fake-session")
    );
}

#[tokio::test]
async fn a_lost_conversation_keeps_its_instructions_channel_when_started_again() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, _agy, id) = switched(dir.path()).await;
    send(&mut h, id, "second question").await;
    claude.instructions_supported.store(true, Ordering::SeqCst);
    h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
        .unwrap();
    switch(&mut h, id, ProviderId::Claude).await.unwrap();
    // First without the channel, as for any startup failure, then a new conversation.
    claude.exit_before_output.store(2, Ordering::SeqCst);
    send(&mut h, id, "third question").await;
    let seen: Vec<(bool, bool)> = {
        let spawns = claude.spawns.lock().unwrap();
        spawns[1..]
            .iter()
            .map(|c| (c.resume.is_some(), c.instructions.is_some()))
            .collect()
    };
    assert_eq!(seen, [(true, true), (true, false), (false, true)]);
    let last = claude.prompts().last().cloned().unwrap();
    assert!(last.starts_with("<previous_conversation>"), "{last}");
    assert!(last.ends_with("\nthird question"), "{last}");
}

#[tokio::test]
async fn an_import_never_copies_a_conversation_left_in_another_provider() {
    // Imports skip temp dirs, so the project lives under the target dir.
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (mut h, claude, _agy, id) = switched(dir.path()).await;
    send(&mut h, id, "second question").await;
    *claude.import.lock().unwrap() = vec![
        imported("fake-session", &h.cwd, "first question"),
        imported("someone-elses", &h.cwd, "hi"),
    ];
    assert_eq!(import_count(&mut h, 2).await, 1);
    let index = h.reader.import_index(ProviderId::Claude).await.unwrap();
    assert_eq!(index["fake-session"].id, id);
    assert_ne!(index["someone-elses"].id, id);
}

/// It may still exist: only its session knows that it is an old copy of it.
#[tokio::test]
async fn a_replaced_conversation_stays_its_sessions_own() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (mut h, claude, id) = back_to_a_lost_conversation(dir.path()).await;
    claude.exit_before_output.store(1, Ordering::SeqCst);
    send(&mut h, id, "third question").await;
    *claude.import.lock().unwrap() = vec![imported("fake-session", &h.cwd, "first question")];
    assert_eq!(import_count(&mut h, 2).await, 0);
    let index = h.reader.import_index(ProviderId::Claude).await.unwrap();
    assert_eq!(index["fake-session"].id, id);

    // Coming back once more resumes the new one, not the old one.
    switch(&mut h, id, ProviderId::Antigravity).await.unwrap();
    switch(&mut h, id, ProviderId::Claude).await.unwrap();
    let (row, _) = stored(&h, id).await;
    assert_eq!(row.provider_session_id.as_deref(), Some("fake-session-2"));

    h.tx.send(ManagerCmd::DeleteSession { session_id: id })
        .unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::SessionDeleted { .. }))
        .await;
    let deleted = claude.deleted.lock().unwrap().clone();
    assert_eq!(deleted, ["fake-session", "fake-session-2"]);
}

#[tokio::test]
async fn deleting_a_session_deletes_its_conversation_in_every_provider() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, agy, id) = switched(dir.path()).await;
    send(&mut h, id, "second question").await;
    h.tx.send(ManagerCmd::DeleteSession { session_id: id })
        .unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::SessionDeleted { .. }))
        .await;
    assert_eq!(claude.deleted.lock().unwrap().as_slice(), ["fake-session"]);
    assert_eq!(agy.deleted.lock().unwrap().as_slice(), ["fake-session"]);
}

#[tokio::test]
async fn a_rewind_erases_only_the_conversations_that_saw_the_erased_messages() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, agy, id) = switched(dir.path()).await;
    let second = send_as(&mut h, id, "second question").await;
    let left = rewind(&mut h, id, second).await.expect("rewound");
    assert_eq!(left.len(), 4);
    assert_eq!(agy.deleted.lock().unwrap().as_slice(), ["fake-session"]);
    assert!(claude.deleted.lock().unwrap().is_empty());
    // Claude saw nothing of it, so it just goes on.
    switch(&mut h, id, ProviderId::Claude).await.unwrap();
    send(&mut h, id, "go on").await;
    assert_eq!(claude.prompts().last().unwrap(), "go on");

    // Erasing the first turn takes Claude's as well.
    let first = stored(&h, id).await.1[0].id;
    rewind(&mut h, id, first).await.expect("rewound");
    assert_eq!(claude.deleted.lock().unwrap().as_slice(), ["fake-session"]);
}

#[tokio::test]
async fn cost_and_instructions_follow_each_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, agy) = both(dir.path()).await;
    h.tx.send(ManagerCmd::SetPreamble(Some(NOTE.into())))
        .unwrap();
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "one").await;
    switch(&mut h, id, ProviderId::Antigravity).await.unwrap();
    send(&mut h, id, "two").await;
    assert!(agy.prompts()[0].starts_with("[note]\n<previous_conversation>"));
    switch(&mut h, id, ProviderId::Claude).await.unwrap();
    send(&mut h, id, "three").await;
    assert!(!claude.prompts()[1].contains(NOTE), "it has them already");
    let (row, _) = stored(&h, id).await;
    // The fake reports the same running total, 0.25, on every turn: once per conversation.
    assert!(
        (row.usage.cost_usd - 0.5).abs() < 1e-9,
        "{}",
        row.usage.cost_usd
    );
}

#[tokio::test]
async fn a_provider_change_is_refused_where_it_cannot_be_made() {
    // Imports skip temp dirs, so the project lives under the target dir.
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (mut h, claude, _agy) = both(dir.path()).await;
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "first question").await;
    for to in [ProviderId::Claude, ProviderId::Codex] {
        assert!(switch(&mut h, id, to).await.is_err(), "{to:?}");
    }
    // A turn is running: it goes on undisturbed.
    *claude.next_turn.lock().unwrap() = Some(Turn::Hold);
    send_no_wait(&h, id, "slow");
    h.until_status(5, SessionStatus::Streaming).await;
    let err = switch(&mut h, id, ProviderId::Antigravity)
        .await
        .unwrap_err();
    assert!(err.contains("Wait"), "{err}");
    h.tx.send(ManagerCmd::Interrupt { session_id: id }).unwrap();
    h.until_status(5, SessionStatus::Idle).await;
    assert_eq!(stored(&h, id).await.0.provider_id, ProviderId::Claude);

    // Imported sessions belong to their CLI.
    *claude.import.lock().unwrap() = vec![imported("theirs", &h.cwd, "hi")];
    assert_eq!(import_count(&mut h, 2).await, 1);
    let index = h.reader.import_index(ProviderId::Claude).await.unwrap();
    let theirs = index["theirs"].id;
    assert!(switch(&mut h, theirs, ProviderId::Antigravity)
        .await
        .is_err());
}

#[tokio::test]
async fn a_session_whose_provider_failed_goes_on_with_another() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, claude, agy) = both(dir.path()).await;
    let id = create(&mut h, ProviderId::Claude).await;
    send(&mut h, id, "first question").await;
    claude.exit_before_output.store(1, Ordering::SeqCst);
    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: id,
        text: "out of quota".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        matches!(&e.kind, AppEventKind::Status(SessionStatus::Error(_)))
    })
    .await;
    switch(&mut h, id, ProviderId::Antigravity).await.unwrap();
    send(&mut h, id, "go on").await;
    let first = agy.prompts()[0].clone();
    assert!(first.contains("[user] first question"), "{first}");
    assert!(first.contains("[user] out of quota"), "{first}");
}
