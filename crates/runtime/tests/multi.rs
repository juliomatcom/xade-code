#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, Notify};
use xade_core::{
    AgentProvider, Effort, MultiMemberSpec, ProviderError, ProviderEvent, ProviderId,
    SessionCommand, SessionHandle, SessionStatus, SpawnConfig, TeamMessageKind, UsageTotals,
};
use xade_runtime::{AppEvent, AppEventKind, ManagerCmd};

type TurnHook = Box<dyn Fn(&Path) + Send>;

#[derive(Clone)]
enum SnapshotScript {
    Reply(String),
    Empty,
    Hang(Arc<Notify>),
}

/// Programmable fake provider that records every spawned config & prompt per model and can
/// optionally hold turns behind a per-model gate to deterministically test busy queuing/steering.
struct TeamProvider {
    spawns: Mutex<Vec<SpawnConfig>>,
    prompts: Mutex<Vec<(String, String)>>,
    replies: Mutex<HashMap<String, Vec<String>>>,
    blocks: Mutex<HashMap<String, Vec<Vec<String>>>>,
    gates: Mutex<HashMap<String, Arc<Notify>>>,
    after_text_gates: Mutex<HashMap<String, Arc<Notify>>>,
    exit_after_text: Mutex<std::collections::HashSet<String>>,
    hooks: Mutex<HashMap<String, Vec<TurnHook>>>,
    usages: Mutex<HashMap<String, std::collections::VecDeque<UsageTotals>>>,
    snapshot_scripts: Mutex<HashMap<String, SnapshotScript>>,
    imports: Mutex<Vec<xade_core::ImportedSession>>,
    deleted: Mutex<Vec<String>>,
    next_psid: Mutex<u32>,
}

impl TeamProvider {
    fn new() -> Self {
        Self {
            spawns: Mutex::default(),
            prompts: Mutex::default(),
            replies: Mutex::default(),
            blocks: Mutex::default(),
            gates: Mutex::default(),
            after_text_gates: Mutex::default(),
            exit_after_text: Mutex::default(),
            hooks: Mutex::default(),
            usages: Mutex::default(),
            snapshot_scripts: Mutex::default(),
            imports: Mutex::default(),
            deleted: Mutex::default(),
            next_psid: Mutex::new(1),
        }
    }

    fn set_imports(&self, imports: Vec<xade_core::ImportedSession>) {
        self.imports.lock().unwrap().clone_from(&imports);
    }

    fn set_usage(&self, model: &str, list: Vec<UsageTotals>) {
        self.usages
            .lock()
            .unwrap()
            .insert(model.to_string(), list.into());
    }

    fn set_snapshot_script(&self, model: &str, script: SnapshotScript) {
        self.snapshot_scripts
            .lock()
            .unwrap()
            .insert(model.to_string(), script);
    }

    fn set_replies(&self, model: &str, list: Vec<&str>) {
        self.replies.lock().unwrap().insert(
            model.to_string(),
            list.into_iter().map(str::to_string).collect(),
        );
    }

    fn set_gate(&self, model: &str, gate: Arc<Notify>) {
        self.gates.lock().unwrap().insert(model.to_string(), gate);
    }

    fn set_after_text_gate(&self, model: &str, gate: Arc<Notify>) {
        self.after_text_gates
            .lock()
            .unwrap()
            .insert(model.to_string(), gate);
    }

    fn set_blocks(&self, model: &str, turns: Vec<Vec<&str>>) {
        self.blocks.lock().unwrap().insert(
            model.to_string(),
            turns
                .into_iter()
                .map(|b| b.into_iter().map(str::to_string).collect())
                .collect(),
        );
    }

    fn exit_after_text(&self, model: &str) {
        self.exit_after_text
            .lock()
            .unwrap()
            .insert(model.to_string());
    }

    fn on_next_turn(&self, model: &str, hook: impl Fn(&Path) + Send + 'static) {
        self.hooks
            .lock()
            .unwrap()
            .entry(model.to_string())
            .or_default()
            .push(Box::new(hook));
    }

    fn prompts_for(&self, model: &str) -> Vec<String> {
        self.prompts
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == model)
            .map(|(_, p)| p.clone())
            .collect()
    }
}

#[derive(Clone)]
struct SharedProvider {
    id: ProviderId,
    inner: Arc<TeamProvider>,
}

impl SharedProvider {
    fn new(id: ProviderId) -> Self {
        Self {
            id,
            inner: Arc::new(TeamProvider::new()),
        }
    }
}

impl AgentProvider for SharedProvider {
    fn id(&self) -> ProviderId {
        self.id
    }
    fn display_name(&self) -> &'static str {
        match self.id {
            ProviderId::Claude => "Claude",
            ProviderId::Antigravity => "Antigravity",
            ProviderId::Codex => "Codex",
            ProviderId::OpenCode => "OpenCode",
            ProviderId::Grok => "Grok",
            ProviderId::Copilot => "Copilot",
            ProviderId::Local => "Local AI",
        }
    }
    fn models(&self) -> Vec<xade_core::ModelOption> {
        Vec::new()
    }
    fn default_model(&self) -> String {
        "default".into()
    }
    fn effort_levels(&self) -> Vec<Effort> {
        vec![Effort::Default]
    }
    fn preflight(&self) -> Result<(), ProviderError> {
        Ok(())
    }
    fn import_sessions(&self) -> Vec<xade_core::ImportedSession> {
        self.inner.imports.lock().unwrap().clone()
    }

    fn spawn(&self, cfg: SpawnConfig) -> Result<SessionHandle, ProviderError> {
        let model = cfg.model_id.clone();
        let cwd = cfg.cwd.clone();
        let psid = cfg.resume.clone().unwrap_or_else(|| {
            let mut n = self.inner.next_psid.lock().unwrap();
            let id = format!("{:?}-{model}-{}", self.id, *n);
            *n += 1;
            id
        });
        self.inner.spawns.lock().unwrap().push(cfg);
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let inner = Arc::clone(&self.inner);
        tokio::spawn(async move {
            let mut in_turn = false;
            while let Some(cmd) = cmd_rx.recv().await {
                match cmd {
                    SessionCommand::SendPrompt(prompt) => {
                        let is_snapshot = prompt.contains("handoff snapshot");
                        inner.prompts.lock().unwrap().push((model.clone(), prompt));
                        if in_turn {
                            // Steered mid-turn: folded into current turn; no second TurnComplete.
                            continue;
                        }
                        in_turn = true;
                        let _ = ev_tx.send(ProviderEvent::Started {
                            provider_session_id: psid.clone(),
                            model_id: model.clone(),
                        });
                        if is_snapshot {
                            let script = inner
                                .snapshot_scripts
                                .lock()
                                .unwrap()
                                .get(&model)
                                .cloned()
                                .unwrap_or_else(|| {
                                    SnapshotScript::Reply(format!("snapshot for {model}"))
                                });
                            match script {
                                SnapshotScript::Reply(text) => {
                                    let _ = ev_tx.send(ProviderEvent::AssistantText { text });
                                }
                                SnapshotScript::Empty => {
                                    let _ = ev_tx.send(ProviderEvent::AssistantText {
                                        text: String::new(),
                                    });
                                }
                                SnapshotScript::Hang(gate) => loop {
                                    tokio::select! {
                                        _ = gate.notified() => break,
                                        next = cmd_rx.recv() => match next {
                                            Some(SessionCommand::Interrupt) => {
                                                let _ = ev_tx.send(ProviderEvent::TurnComplete {
                                                    usage: UsageTotals::default(),
                                                    is_error: false,
                                                    interrupted: true,
                                                });
                                                in_turn = false;
                                                break;
                                            }
                                            Some(SessionCommand::Shutdown) | None => {
                                                let _ = ev_tx.send(ProviderEvent::Exited { code: Some(0) });
                                                return;
                                            }
                                            _ => {}
                                        }
                                    }
                                },
                            }
                            if in_turn {
                                let _ = ev_tx.send(ProviderEvent::TurnComplete {
                                    usage: UsageTotals::default(),
                                    is_error: false,
                                    interrupted: false,
                                });
                                in_turn = false;
                            }
                            continue;
                        }
                        let hook = inner.hooks.lock().unwrap().get_mut(&model).and_then(|v| {
                            if v.is_empty() {
                                None
                            } else {
                                Some(v.remove(0))
                            }
                        });
                        if let Some(hook) = hook {
                            hook(&cwd);
                        }
                        let gate = inner.gates.lock().unwrap().get(&model).cloned();
                        if let Some(gate) = gate {
                            // Keep receiving steered prompts or interrupts until gate opens.
                            loop {
                                tokio::select! {
                                    _ = gate.notified() => break,
                                    next = cmd_rx.recv() => match next {
                                        Some(SessionCommand::SendPrompt(p)) => {
                                            inner.prompts.lock().unwrap().push((model.clone(), p));
                                        }
                                        Some(SessionCommand::Interrupt) => {
                                            let _ = ev_tx.send(ProviderEvent::TurnComplete {
                                                usage: UsageTotals::default(),
                                                is_error: false,
                                                interrupted: true,
                                            });
                                            in_turn = false;
                                            break;
                                        }
                                        Some(SessionCommand::Shutdown) | None => {
                                            let _ = ev_tx.send(ProviderEvent::Exited { code: Some(0) });
                                            return;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            if !in_turn {
                                continue;
                            }
                        }
                        let blocks = inner.blocks.lock().unwrap().get_mut(&model).and_then(|v| {
                            if v.is_empty() {
                                None
                            } else {
                                Some(v.remove(0))
                            }
                        });
                        let replies = blocks.unwrap_or_else(|| {
                            vec![inner
                                .replies
                                .lock()
                                .unwrap()
                                .get_mut(&model)
                                .and_then(|v| {
                                    if v.is_empty() {
                                        None
                                    } else {
                                        Some(v.remove(0))
                                    }
                                })
                                .unwrap_or_else(|| format!("ack from {model}"))]
                        });
                        for reply in replies {
                            let _ = ev_tx.send(ProviderEvent::AssistantText { text: reply });
                        }
                        if inner.exit_after_text.lock().unwrap().remove(&model) {
                            let _ = ev_tx.send(ProviderEvent::Exited { code: Some(1) });
                            in_turn = false;
                            continue;
                        }
                        let after_gate =
                            inner.after_text_gates.lock().unwrap().get(&model).cloned();
                        if let Some(gate) = after_gate {
                            loop {
                                tokio::select! {
                                    _ = gate.notified() => break,
                                    next = cmd_rx.recv() => match next {
                                        Some(SessionCommand::SendPrompt(p)) => {
                                            inner.prompts.lock().unwrap().push((model.clone(), p));
                                        }
                                        Some(SessionCommand::Interrupt) => {
                                            let _ = ev_tx.send(ProviderEvent::TurnComplete {
                                                usage: UsageTotals::default(),
                                                is_error: false,
                                                interrupted: true,
                                            });
                                            in_turn = false;
                                            break;
                                        }
                                        Some(SessionCommand::Shutdown) | None => {
                                            let _ = ev_tx.send(ProviderEvent::Exited { code: Some(0) });
                                            return;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            if !in_turn {
                                continue;
                            }
                        }
                        let usage = inner
                            .usages
                            .lock()
                            .unwrap()
                            .get_mut(&model)
                            .and_then(|v| v.pop_front())
                            .unwrap_or_default();
                        let _ = ev_tx.send(ProviderEvent::TurnComplete {
                            usage,
                            is_error: false,
                            interrupted: false,
                        });
                        in_turn = false;
                    }
                    SessionCommand::Interrupt => {
                        if in_turn {
                            let _ = ev_tx.send(ProviderEvent::TurnComplete {
                                usage: UsageTotals::default(),
                                is_error: false,
                                interrupted: true,
                            });
                            in_turn = false;
                        }
                    }
                    SessionCommand::Shutdown => {
                        let _ = ev_tx.send(ProviderEvent::Exited { code: Some(0) });
                        return;
                    }
                    SessionCommand::RespondPermission { .. } | SessionCommand::SetAutoMode(_) => {}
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

    fn delete_session(&self, psid: &str) -> Result<(), ProviderError> {
        self.inner.deleted.lock().unwrap().push(psid.to_string());
        Ok(())
    }
}

fn spec(provider_id: ProviderId, model_id: &str) -> MultiMemberSpec {
    MultiMemberSpec {
        provider_id,
        model_id: model_id.into(),
        effort: Effort::Default,
        auto_mode: true,
        name: String::new(),
    }
}

#[tokio::test]
async fn a_named_member_is_addressed_by_its_name() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-opus-4-6", vec!["Hello from Ada."]);
    let mut h = common::start_with(dir.path(), vec![Arc::new(claude.clone())]).await;
    let mut ada = spec(ProviderId::Claude, "claude-opus-4-6");
    ada.name = "Ada".into();
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: String::new(),
        members: vec![ada, spec(ProviderId::Claude, "claude-opus-4-6")],
        team_id: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, handles) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((
                multi.id,
                members
                    .iter()
                    .map(|m| m.agent_handle.clone().unwrap())
                    .collect::<Vec<_>>(),
            )),
            _ => None,
        })
        .unwrap();
    assert_eq!(handles, ["Ada", "opus-1"]);

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@ada: say hi".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        matches!(
            e.kind,
            AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
        )
    })
    .await;
    assert_eq!(
        claude.inner.spawns.lock().unwrap().len(),
        1,
        "only Ada woke"
    );
}

#[tokio::test]
async fn lazy_spawn_targeted_send_and_broadcast_routing() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let agy = SharedProvider::new(ProviderId::Antigravity);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec!["Planning for the user.\n<broadcast>Sonnet do A, Neon do B</broadcast>"],
    );
    claude
        .inner
        .set_replies("claude-sonnet-4-6", vec!["Starting part A (user only)."]);
    agy.inner
        .set_replies("gemini-4-neon", vec!["Starting part B (user only)."]);

    let mut h = common::start_with(
        dir.path(),
        vec![Arc::new(claude.clone()), Arc::new(agy.clone())],
    )
    .await;

    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: String::new(),
        members: vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
            spec(ProviderId::Antigravity, "gemini-4-neon"),
        ],
        team_id: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, member_ids) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => {
                Some((multi.id, members.iter().map(|m| m.id).collect::<Vec<_>>()))
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(member_ids.len(), 3);
    assert_eq!(claude.inner.spawns.lock().unwrap().len(), 0, "all dormant");
    assert_eq!(agy.inner.spawns.lock().unwrap().len(), 0);

    // Send targeted message to @opus-1 only: Opus broadcasts, waking Sonnet and Neon.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: Plan Feature X".into(),
        steer: false,
        context: None,
    })
    .unwrap();

    // Wait until all 3 members have completed their turns.
    let mut completed = std::collections::HashSet::new();
    while completed.len() < 3 {
        let evs = h
            .until(5, |e| {
                matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
            })
            .await;
        for e in evs {
            if let (Some(sid), AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)) =
                (e.session_id, e.kind)
            {
                completed.insert(sid);
            }
        }
    }
    xade_runtime::flush(&h.writer).await;

    // Opus got the user prompt + team preamble; Sonnet & Neon got ONLY the broadcast + preamble.
    let opus_prompts = claude.inner.prompts_for("claude-opus-4-6");
    assert_eq!(opus_prompts.len(), 1);
    assert!(opus_prompts[0].contains("You are @opus-1"));
    assert!(opus_prompts[0].contains("Plan Feature X"));

    let sonnet_prompts = claude.inner.prompts_for("claude-sonnet-4-6");
    assert_eq!(sonnet_prompts.len(), 1);
    assert!(sonnet_prompts[0].contains("You are @sonnet-1"));
    assert!(sonnet_prompts[0].contains("Sonnet do A, Neon do B"));
    assert!(!sonnet_prompts[0].contains("Planning for the user"));

    let neon_prompts = agy.inner.prompts_for("gemini-4-neon");
    assert_eq!(neon_prompts.len(), 1);
    assert!(neon_prompts[0].contains("You are @neon-1"));
    assert!(neon_prompts[0].contains("Sonnet do A, Neon do B"));

    // Store persisted title derivation, team messages, and sender attribution on member messages.
    let loaded = h.reader.load_multi_session(multi_id).await.unwrap();
    assert_eq!(loaded.multi.title, "Plan Feature X");
    assert_eq!(loaded.team_messages.len(), 2);
    assert_eq!(
        loaded.team_messages[0].kind,
        TeamMessageKind::User {
            target: Some("opus-1".into()),
            delivery: None,
        }
    );
    assert_eq!(
        loaded.team_messages[1].kind,
        TeamMessageKind::Broadcast {
            sender_handle: "opus-1".into(),
            sender_provider: ProviderId::Claude,
            targets: vec![],
        }
    );
    assert_eq!(
        loaded.members[1].1[0].sender_handle.as_deref(),
        Some("opus-1")
    );
}

#[tokio::test]
async fn members_get_the_preamble_after_the_team_instructions() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let mut h = common::start_with(dir.path(), vec![Arc::new(claude.clone())]).await;
    h.tx.send(ManagerCmd::SetPreamble(Some("[note]".into())))
        .unwrap();
    h.tx.send(ManagerCmd::SetChecksPrompt(Some("[checks]".into())))
        .unwrap();
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: String::new(),
        members: vec![spec(ProviderId::Claude, "claude-opus-4-6")],
        team_id: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let multi_id = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, .. } => Some(multi.id),
            _ => None,
        })
        .unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "hello".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        matches!(
            e.kind,
            AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
        )
    })
    .await;
    let prompts = claude.inner.prompts_for("claude-opus-4-6");
    let prompt = &prompts[0];
    let at = |what: &str| {
        prompt
            .find(what)
            .unwrap_or_else(|| panic!("no {what} in {prompt}"))
    };
    assert!(at("[Team Session Instructions]") < at("[note]"));
    assert!(at("[note]") < at("[checks]"));
    assert!(at("[checks]") < at("You are @opus-1"));
    assert!(prompt.contains(
        "Teammates are separate sessions, reachable only this way: never use your own sub-agent or messaging tools to contact, imitate or replace one."
    ));
    assert!(prompt.ends_with("hello"));
}

#[tokio::test]
async fn team_checks_inherit_the_default_and_toggle_notices_on_the_next_message() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let mut h = common::start_with(dir.path(), vec![Arc::new(claude.clone())]).await;
    h.tx.send(ManagerCmd::SetChecksByDefault(false)).unwrap();
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: String::new(),
        members: vec![spec(ProviderId::Claude, "claude-opus-4-6")],
        team_id: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, members) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((multi.id, members.clone())),
            _ => None,
        })
        .unwrap();
    let member = members[0].id;
    assert!(
        !members[0].checks_enabled,
        "new members inherit the setting"
    );

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "hello".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_turns(&mut h, 1).await;
    h.tx.send(ManagerCmd::SetChecksEnabled {
        session_id: member,
        on: true,
    })
    .unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "again".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_turns(&mut h, 1).await;
    let prompts = claude.inner.prompts_for("claude-opus-4-6");
    assert!(
        prompts[0].ends_with("[Xade: checks are now off]\nhello"),
        "{}",
        prompts[0]
    );
    assert!(
        prompts[1].ends_with("[Xade: checks are now on]\nagain"),
        "{}",
        prompts[1]
    );
    xade_runtime::flush(&h.writer).await;
    let loaded = h.reader.load_multi_session(multi_id).await.unwrap();
    assert!(loaded.members[0].0.checks_enabled, "the toggle is stored");

    h.tx.send(ManagerCmd::SetChecksByDefault(true)).unwrap();
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Second".into(),
        members: vec![spec(ProviderId::Claude, "claude-opus-4-6")],
        team_id: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let second = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { members, .. } => Some(members[0].checks_enabled),
            _ => None,
        })
        .unwrap();
    assert!(
        second,
        "a team created after the setting changes starts with it"
    );
}

#[tokio::test]
async fn a_member_reached_only_by_a_broadcast_hears_that_checks_are_off_once() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec!["<broadcast>one</broadcast>", "<broadcast>two</broadcast>"],
    );
    let mut h = common::start_with(dir.path(), vec![Arc::new(claude.clone())]).await;
    h.tx.send(ManagerCmd::SetChecksByDefault(false)).unwrap();
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: String::new(),
        members: vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
        team_id: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let multi_id = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, .. } => Some(multi.id),
            _ => None,
        })
        .unwrap();
    for text in ["@opus-1: go", "@opus-1: again"] {
        h.tx.send(ManagerCmd::SendMulti {
            multi_id,
            text: text.into(),
            steer: false,
            context: None,
        })
        .unwrap();
        wait_turns(&mut h, 2).await;
    }
    let prompts = claude.inner.prompts_for("claude-sonnet-4-6");
    assert_eq!(prompts.len(), 2);
    let notice = "[Xade: checks are now off]";
    assert_eq!(prompts[0].matches(notice).count(), 1, "{}", prompts[0]);
    assert!(!prompts[1].contains(notice), "{}", prompts[1]);
}

#[tokio::test]
async fn broadcasts_queue_and_coalesce_while_user_can_steer() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![
            "<broadcast>First update</broadcast>",
            "<broadcast>Second update</broadcast>",
        ],
    );
    claude
        .inner
        .set_replies("claude-sonnet-4-6", vec!["done first", "done coalesced"]);

    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Queue Test".into(),
        members: vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
        team_id: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, opus_id, sonnet_id) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => {
                Some((multi.id, members[0].id, members[1].id))
            }
            _ => None,
        })
        .unwrap();

    // Start a held turn on sonnet-1.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet-1: long task".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;

    // While sonnet-1 is busy, opus-1 sends two broadcasts in separate turns.
    for msg in ["@opus-1: send 1", "@opus-1: send 2"] {
        h.tx.send(ManagerCmd::SendMulti {
            multi_id,
            text: msg.into(),
            steer: false,
            context: None,
        })
        .unwrap();
        h.until(5, |e| {
            e.session_id == Some(opus_id)
                && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
        })
        .await;
    }

    // Sonnet must NOT have received either broadcast while Streaming.
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);

    // User CAN steer sonnet-1 mid-turn.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet-1: user steer now".into(),
        steer: true,
        context: None,
    })
    .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let mid_prompts = claude.inner.prompts_for("claude-sonnet-4-6");
    assert_eq!(mid_prompts.len(), 2, "user steer delivered mid-turn");
    assert!(mid_prompts[1].contains("user steer now"));

    // Release sonnet-1's gate: once Idle, both queued broadcasts coalesce into ONE turn.
    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
    // First Idle ends the steered turn; second Idle ends the coalesced broadcast turn.
    let mut sonnet_idles = 0;
    while sonnet_idles < 2 {
        h.until(5, |e| {
            e.session_id == Some(sonnet_id)
                && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
        })
        .await;
        sonnet_idles += 1;
    }

    let final_prompts = claude.inner.prompts_for("claude-sonnet-4-6");
    assert_eq!(final_prompts.len(), 3, "two broadcasts coalesced into one");
    assert!(final_prompts[2].contains("First update"));
    assert!(final_prompts[2].contains("Second update"));
}

#[tokio::test]
async fn hop_cap_pauses_broadcast_loops_and_interrupt_clears_queues() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    // Both agents keep replying with <broadcast>, simulating a ping-pong loop.
    claude
        .inner
        .set_replies("claude-opus-4-6", vec!["<broadcast>ping</broadcast>"; 20]);
    claude
        .inner
        .set_replies("claude-sonnet-4-6", vec!["<broadcast>pong</broadcast>"; 20]);

    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Loop Cap".into(),
        members: vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
        team_id: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let multi_id = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, .. } => Some(multi.id),
            _ => None,
        })
        .unwrap();

    h.tx.send(ManagerCmd::SetMaxBroadcastHops(Some(20)))
        .unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: start ping pong".into(),
        steer: false,
        context: None,
    })
    .unwrap();

    // Must hit the hop cap and emit MultiBroadcastPaused { paused: true }.
    h.until(5, |e| {
        matches!(
            e.kind,
            AppEventKind::MultiBroadcastPaused { paused: true, .. }
        )
    })
    .await;

    // InterruptMultiAll clears queues and resets pause state.
    h.tx.send(ManagerCmd::InterruptMultiAll { multi_id })
        .unwrap();
    h.until(5, |e| {
        matches!(
            e.kind,
            AppEventKind::MultiBroadcastPaused { paused: false, .. }
        )
    })
    .await;
}

#[tokio::test]
async fn the_hop_cap_is_settable_and_a_lowered_cap_pauses_at_the_next_hop() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-opus-4-6", vec!["<broadcast>ping</broadcast>"; 30]);
    claude
        .inner
        .set_replies("claude-sonnet-4-6", vec!["<broadcast>pong</broadcast>"; 30]);
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Settable Cap".into(),
        members: vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
        team_id: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let multi_id = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, .. } => Some(multi.id),
            _ => None,
        })
        .unwrap();
    let paused_hops = |evs: &[AppEvent]| {
        evs.iter().find_map(|e| match e.kind {
            AppEventKind::MultiBroadcastPaused {
                paused: true, hops, ..
            } => Some(hops),
            _ => None,
        })
    };

    h.tx.send(ManagerCmd::SetMaxBroadcastHops(Some(3))).unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: start ping pong".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| {
            matches!(
                e.kind,
                AppEventKind::MultiBroadcastPaused { paused: true, .. }
            )
        })
        .await;
    assert_eq!(paused_hops(&evs), Some(3));

    // Lowered below what the chain has already counted (0 clamps to 1): it pauses at its next hop.
    h.tx.send(ManagerCmd::SetMaxBroadcastHops(Some(0))).unwrap();
    h.tx.send(ManagerCmd::ResumeMultiBroadcasts { multi_id })
        .unwrap();
    let evs = h
        .until(5, |e| {
            matches!(
                e.kind,
                AppEventKind::MultiBroadcastPaused { paused: true, .. }
            )
        })
        .await;
    assert_eq!(paused_hops(&evs), Some(1));

    // Setting it back to `None` turns the cap off; the chain keeps going.
    h.tx.send(ManagerCmd::SetMaxBroadcastHops(None)).unwrap();
    h.tx.send(ManagerCmd::ResumeMultiBroadcasts { multi_id })
        .unwrap();
    let turns = Arc::new(AtomicUsize::new(0));
    let seen = turns.clone();
    let evs = h
        .until(10, move |e| {
            if matches!(
                e.kind,
                AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
            ) {
                seen.fetch_add(1, Ordering::SeqCst) + 1 >= 4
            } else {
                false
            }
        })
        .await;
    assert!(
        !evs.iter().any(|e| matches!(
            e.kind,
            AppEventKind::MultiBroadcastPaused { paused: true, .. }
        )),
        "clearing the cap still paused"
    );
}

#[tokio::test]
async fn broadcast_hop_cap_is_off_by_default() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-opus-4-6", vec!["<broadcast>ping</broadcast>"; 24]);
    claude
        .inner
        .set_replies("claude-sonnet-4-6", vec!["<broadcast>pong</broadcast>"; 24]);
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Unlimited Default".into(),
        members: vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
        team_id: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, sonnet_id) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((multi.id, members[1].id)),
            _ => None,
        })
        .unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: start ping pong".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let turns = Arc::new(AtomicUsize::new(0));
    let seen = turns.clone();
    let evs = h
        .until(15, move |e| {
            if e.session_id == Some(sonnet_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
            {
                seen.fetch_add(1, Ordering::SeqCst) + 1 >= 21
            } else {
                false
            }
        })
        .await;
    assert!(
        !evs.iter().any(|e| matches!(
            e.kind,
            AppEventKind::MultiBroadcastPaused { paused: true, .. }
        )),
        "the default hop cap paused a team"
    );
    assert!(claude.inner.prompts_for("claude-sonnet-4-6").len() > 20);
}

#[tokio::test]
async fn close_reopen_model_lock_and_delete_multi() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;

    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Persist Team".into(),
        members: vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
        team_id: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, opus_id) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((multi.id, members[0].id)),
            _ => None,
        })
        .unwrap();

    // Model changes on multi-session members are ignored.
    h.tx.send(ManagerCmd::SetModel {
        session_id: opus_id,
        model_id: "claude-haiku-4-5".into(),
    })
    .unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: hello".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(opus_id)
            && matches!(
                e.kind,
                AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
            )
    })
    .await;
    xade_runtime::flush(&h.writer).await;
    assert_eq!(
        claude.inner.spawns.lock().unwrap()[0].model_id,
        "claude-opus-4-6"
    );

    // Close and reopen: stays dormant until next send, and resumes with provider_session_id.
    h.tx.send(ManagerCmd::CloseMulti { multi_id }).unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::MultiClosed { .. }))
        .await;
    let spawns_before = claude.inner.spawns.lock().unwrap().len();
    h.tx.send(ManagerCmd::OpenMulti { multi_id }).unwrap();
    let opened = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiOpened { .. }))
        .await;
    assert_eq!(
        claude.inner.spawns.lock().unwrap().len(),
        spawns_before,
        "reopen stays dormant"
    );
    assert!(opened.iter().any(
        |e| matches!(&e.kind, AppEventKind::MultiOpened { members, .. } if members.len() == 2)
    ));

    // Sending after reopen: opus-1 resumes with provider_session_id (no duplicate preamble),
    // while sonnet-1 (never spawned before) spawns fresh with its team preamble.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "continue after reopen".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let mut completed = std::collections::HashSet::new();
    while completed.len() < 2 {
        let evs = h
            .until(5, |e| {
                matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
            })
            .await;
        for e in evs {
            if let (Some(sid), AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)) =
                (e.session_id, e.kind)
            {
                completed.insert(sid);
            }
        }
    }
    let spawns = claude.inner.spawns.lock().unwrap().clone();
    assert_eq!(spawns.len(), 3);
    assert!(
        spawns[1..]
            .iter()
            .any(|s| s.model_id == "claude-opus-4-6" && s.resume.is_some()),
        "reopened opus-1 must resume"
    );
    assert!(
        spawns[1..]
            .iter()
            .any(|s| s.model_id == "claude-sonnet-4-6" && s.resume.is_none()),
        "first-time sonnet-1 spawns fresh"
    );
    let opus_prompts = claude.inner.prompts_for("claude-opus-4-6");
    assert!(
        !opus_prompts[1].contains("[Team Session Instructions]"),
        "resumed member should not repeat preamble"
    );
    let sonnet_prompts = claude.inner.prompts_for("claude-sonnet-4-6");
    assert!(sonnet_prompts[0].contains("You are @sonnet-1"));

    // DeleteMulti deletes provider transcript(s) and cascades DB rows.
    h.tx.send(ManagerCmd::DeleteMulti { multi_id }).unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::MultiDeleted { .. }))
        .await;
    assert_eq!(claude.inner.deleted.lock().unwrap().len(), 2);
    assert!(h.reader.load_multi_session(multi_id).await.is_err());
}

#[tokio::test]
async fn queued_user_beats_broadcasts_and_member_guards_reject_bypass() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude
        .inner
        .set_replies("claude-opus-4-6", vec!["<broadcast>from opus</broadcast>"]);
    claude
        .inner
        .set_replies("claude-sonnet-4-6", vec!["t1", "t2", "t3"]);

    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Guards".into(),
        members: vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
        team_id: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, opus_id, sonnet_id) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => {
                Some((multi.id, members[0].id, members[1].id))
            }
            _ => None,
        })
        .unwrap();

    // Direct Send / DeleteSession / Fork on a member must be rejected.
    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: opus_id,
        text: "bypass".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::Error(_)))
        .await;

    h.tx.send(ManagerCmd::DeleteSession {
        session_id: opus_id,
    })
    .unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::Error(_)))
        .await;

    h.tx.send(ManagerCmd::Fork {
        session_id: opus_id,
        provider: ProviderId::Claude,
        handoff_prompt: String::new(),
        resume_prompt: String::new(),
    })
    .unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::ForkFailed { .. }))
        .await;

    // Hold sonnet-1 busy, enqueue a broadcast first, then a non-steering user message.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet-1: first".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: broadcast now".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(opus_id)
            && matches!(
                e.kind,
                AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
            )
    })
    .await;

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet-1: user queued".into(),
        steer: false,
        context: None,
    })
    .unwrap();

    // Release sonnet-1: user queued prompt must run BEFORE the queued broadcast.
    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
    for _ in 0..3 {
        h.until(5, |e| {
            e.session_id == Some(sonnet_id)
                && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
        })
        .await;
    }
    let prompts = claude.inner.prompts_for("claude-sonnet-4-6");
    assert_eq!(prompts.len(), 3);
    assert!(prompts[1].contains("user queued"));
    assert!(prompts[2].contains("from opus"));
}

#[tokio::test]
async fn promote_to_multi_copies_conversation_without_tool_calls_and_survives_reopen() {
    use xade_core::{Role, SessionId};

    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let agy = SharedProvider::new(ProviderId::Antigravity);
    claude.inner.set_replies("claude-opus-4-6", vec!["ok opus"]);
    agy.inner.set_replies("gemini-4-neon", vec!["ok neon"]);
    let mut h = common::start_with(
        dir.path(),
        vec![Arc::new(claude.clone()), Arc::new(agy.clone())],
    )
    .await;

    // Seed a single session with User, ToolCall, ToolResult, and Assistant messages.
    let source_id = SessionId::new();
    let earlier = time::OffsetDateTime::now_utc() - time::Duration::seconds(30);
    let source_session = xade_core::Session {
        id: source_id,
        workspace_id: h.workspace_id,
        provider_id: ProviderId::Claude,
        provider_session_id: Some("psid-orig".into()),
        origin: xade_core::SessionOrigin::Xade,
        title: "Solo chat".into(),
        preview_snippet: "Here is the plan".into(),
        model_id: "claude-opus-4-6".into(),
        effort: Effort::High,
        sent_model_id: "claude-opus-4-6".into(),
        sent_effort: Effort::High,
        auto_mode: false,
        checks_enabled: true,
        checks_announced: true,
        instructed_session: None,
        usage: xade_core::UsageTotals::default(),
        created_at: earlier,
        updated_at: earlier,
        multi_session_id: None,
        agent_handle: None,
        schedule_status: None,
        archived: false,
    };
    let mk = |seq: i64, role: Role, text: &str| xade_core::Message {
        id: uuid::Uuid::new_v4(),
        session_id: source_id,
        seq,
        role,
        content_text: text.into(),
        thinking_text: None,
        tool_name: (role == Role::ToolCall).then(|| "Read".into()),
        tool_use_id: None,
        tool_payload_json: (role == Role::ToolCall).then(|| r#"{"file_path":"secret.rs"}"#.into()),
        is_error: false,
        created_at: earlier + time::Duration::seconds(seq),
        provider_id: None,
        sender_handle: None,
        starts_turn: false,
    };
    h.writer
        .send(xade_store::WriteOp::InsertSessionWithMessages {
            session: source_session,
            messages: vec![
                mk(1, Role::User, "help me design auth"),
                mk(2, Role::ToolCall, ""),
                mk(3, Role::ToolResult, "file contents"),
                mk(4, Role::Assistant, "Here is the plan"),
            ],
        })
        .unwrap();
    h.writer.flush().unwrap();

    // Promote the single session to a multi-session with Claude + Antigravity.
    h.tx.send(ManagerCmd::PromoteToMulti {
        source_session_id: source_id,
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Solo chat".into(),
        members: vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Antigravity, "gemini-4-neon"),
        ],
        team_id: None,
    })
    .unwrap();

    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiPromoted { .. }))
        .await;
    let (multi_id, opus_id, neon_id) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiPromoted {
                source_session_id,
                multi,
                members,
                team_messages,
            } => {
                assert_eq!(*source_session_id, source_id);
                assert_eq!(members.len(), 2);
                // Member 0 carries only User + Assistant messages (tool calls omitted).
                assert_eq!(members[0].1.len(), 2);
                assert_eq!(members[0].1[0].role, Role::User);
                assert_eq!(members[0].1[1].role, Role::Assistant);
                // Member 1 starts with an empty tab.
                assert!(members[1].1.is_empty());
                // Team feed is seeded with the user prompts.
                assert_eq!(team_messages.len(), 1);
                assert_eq!(team_messages[0].content_text, "help me design auth");
                Some((multi.id, members[0].0.id, members[1].0.id))
            }
            _ => None,
        })
        .unwrap();

    // Original single session stays completely untouched in SQLite.
    let (orig, orig_msgs) = h.reader.load_session(source_id).await.unwrap();
    assert_eq!(orig.multi_session_id, None);
    assert_eq!(orig_msgs.len(), 4);

    // Send only to @opus-1 first, then close and reopen the multi-session so @neon-1's first
    // prompt happens after a reopen.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: opus-private-followup".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(opus_id)
            && matches!(
                e.kind,
                AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
            )
    })
    .await;

    let opus_prompts = claude.inner.prompts_for("claude-opus-4-6");
    assert_eq!(opus_prompts.len(), 1);
    assert!(opus_prompts[0].contains("[user] help me design auth"));
    assert!(opus_prompts[0].contains("[@opus-1] Here is the plan"));
    assert!(
        !opus_prompts[0].contains("tool_call") && !opus_prompts[0].contains("secret.rs"),
        "tool calls must be omitted: {}",
        opus_prompts[0]
    );

    h.tx.send(ManagerCmd::CloseMulti { multi_id }).unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::MultiClosed { .. }))
        .await;
    h.tx.send(ManagerCmd::OpenMulti { multi_id }).unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::MultiOpened { .. }))
        .await;

    // Now address @neon-1 for the first time after reopen: it must still receive the pre-promotion
    // conversation without tool calls (and not opus-1's private turn).
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@neon-1: review the plan".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(neon_id)
            && matches!(
                e.kind,
                AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
            )
    })
    .await;

    let neon_prompts = agy.inner.prompts_for("gemini-4-neon");
    assert_eq!(neon_prompts.len(), 1);
    assert!(neon_prompts[0].contains("[user] help me design auth"));
    assert!(neon_prompts[0].contains("[@opus-1] Here is the plan"));
    assert!(!neon_prompts[0].contains("[assistant]"));
    assert!(!neon_prompts[0].contains("tool_call"));
    assert!(!neon_prompts[0].contains("opus-private-followup"));
}

#[tokio::test]
async fn open_multi_prepends_seeded_history_for_member_with_messages_and_no_provider_session_id() {
    use xade_core::{Role, SessionId};

    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let agy = SharedProvider::new(ProviderId::Antigravity);
    agy.inner.set_replies("gemini-4-neon", vec!["recovered"]);
    let mut h = common::start_with(
        dir.path(),
        vec![Arc::new(claude.clone()), Arc::new(agy.clone())],
    )
    .await;

    let source_id = SessionId::new();
    let earlier = time::OffsetDateTime::now_utc() - time::Duration::seconds(30);
    let source_session = xade_core::Session {
        id: source_id,
        workspace_id: h.workspace_id,
        provider_id: ProviderId::Claude,
        provider_session_id: Some("psid-orig".into()),
        origin: xade_core::SessionOrigin::Xade,
        title: "Solo".into(),
        preview_snippet: "Plan A".into(),
        model_id: "claude-opus-4-6".into(),
        effort: Effort::Default,
        sent_model_id: "claude-opus-4-6".into(),
        sent_effort: Effort::Default,
        auto_mode: false,
        checks_enabled: true,
        checks_announced: true,
        instructed_session: None,
        usage: xade_core::UsageTotals::default(),
        created_at: earlier,
        updated_at: earlier,
        multi_session_id: None,
        agent_handle: None,
        schedule_status: None,
        archived: false,
    };
    let mk = |seq: i64, role: Role, text: &str| xade_core::Message {
        id: uuid::Uuid::new_v4(),
        session_id: source_id,
        seq,
        role,
        content_text: text.into(),
        thinking_text: None,
        tool_name: None,
        tool_use_id: None,
        tool_payload_json: None,
        is_error: false,
        created_at: earlier + time::Duration::seconds(seq),
        provider_id: None,
        sender_handle: None,
        starts_turn: false,
    };
    h.writer
        .send(xade_store::WriteOp::InsertSessionWithMessages {
            session: source_session,
            messages: vec![
                mk(1, Role::User, "design the cache"),
                mk(2, Role::Assistant, "Plan A"),
            ],
        })
        .unwrap();
    h.writer.flush().unwrap();

    h.tx.send(ManagerCmd::PromoteToMulti {
        source_session_id: source_id,
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Solo".into(),
        members: vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Antigravity, "gemini-4-neon"),
        ],
        team_id: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiPromoted { .. }))
        .await;
    let (multi_id, neon_id) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiPromoted { multi, members, .. } => Some((multi.id, members[1].0.id)),
            _ => None,
        })
        .unwrap();

    // Close and simulate a failed first turn on @neon-1 that persisted a user row without ever
    // receiving a provider_session_id.
    h.tx.send(ManagerCmd::CloseMulti { multi_id }).unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::MultiClosed { .. }))
        .await;
    h.writer
        .send(xade_store::WriteOp::InsertMessage(xade_core::Message {
            id: uuid::Uuid::new_v4(),
            session_id: neon_id,
            seq: 1,
            role: Role::User,
            content_text: "earlier failed attempt".into(),
            thinking_text: None,
            tool_name: None,
            tool_use_id: None,
            tool_payload_json: None,
            is_error: false,
            created_at: time::OffsetDateTime::now_utc(),
            provider_id: None,
            sender_handle: None,
            starts_turn: false,
        }))
        .unwrap();
    h.writer.flush().unwrap();

    h.tx.send(ManagerCmd::OpenMulti { multi_id }).unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::MultiOpened { .. }))
        .await;

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@neon-1: try again".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(neon_id)
            && matches!(
                e.kind,
                AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
            )
    })
    .await;

    let prompts = agy.inner.prompts_for("gemini-4-neon");
    assert_eq!(prompts.len(), 1);
    let p = &prompts[0];
    let seeded_idx = p.find("[@opus-1] Plan A").expect("seeded history present");
    let own_idx = p
        .find("[user] earlier failed attempt")
        .expect("own message present");
    assert!(
        seeded_idx < own_idx,
        "seeded history must precede member's own messages: {p}"
    );
}

#[tokio::test]
async fn promote_to_multi_rejects_busy_live_source_session() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let agy = SharedProvider::new(ProviderId::Antigravity);
    claude.inner.set_replies("claude-opus-4-6", vec!["done"]);
    let gate = Arc::new(tokio::sync::Notify::new());
    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .insert("claude-opus-4-6".into(), gate.clone());
    let mut h = common::start_with(
        dir.path(),
        vec![Arc::new(claude.clone()), Arc::new(agy.clone())],
    )
    .await;

    h.tx.send(ManagerCmd::Create {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        provider: ProviderId::Claude,
        model_id: "claude-opus-4-6".into(),
        effort: Effort::Default,
        auto_mode: false,
    })
    .unwrap();
    let created = h
        .until(5, |e| matches!(e.kind, AppEventKind::SessionCreated(_)))
        .await;
    let source_id = created
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::SessionCreated(s) => Some(s.id),
            _ => None,
        })
        .unwrap();

    h.tx.send(ManagerCmd::Send {
        message_id: None,
        session_id: source_id,
        text: "working".into(),
        delivery: None,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(source_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;

    h.tx.send(ManagerCmd::PromoteToMulti {
        source_session_id: source_id,
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Busy".into(),
        members: vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Antigravity, "gemini-4-neon"),
        ],
        team_id: None,
    })
    .unwrap();
    let err_evs = h
        .until(5, |e| {
            e.session_id == Some(source_id) && matches!(e.kind, AppEventKind::Error(_))
        })
        .await;
    assert!(
        !err_evs
            .iter()
            .any(|e| matches!(e.kind, AppEventKind::MultiPromoted { .. })),
        "must not promote a busy session"
    );

    claude.inner.gates.lock().unwrap().remove("claude-opus-4-6");
    gate.notify_one();
    h.until(5, |e| {
        e.session_id == Some(source_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
}

#[tokio::test]
async fn promote_to_multi_attributes_replaced_row0_to_source_model() {
    use xade_core::{Role, SessionId};

    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let agy = SharedProvider::new(ProviderId::Antigravity);
    agy.inner.set_replies("gemini-4-neon", vec!["noted"]);
    let mut h = common::start_with(
        dir.path(),
        vec![Arc::new(claude.clone()), Arc::new(agy.clone())],
    )
    .await;

    let source_id = SessionId::new();
    let earlier = time::OffsetDateTime::now_utc() - time::Duration::seconds(30);
    let source_session = xade_core::Session {
        id: source_id,
        workspace_id: h.workspace_id,
        provider_id: ProviderId::Claude,
        provider_session_id: Some("psid-orig".into()),
        origin: xade_core::SessionOrigin::Xade,
        title: "Solo".into(),
        preview_snippet: "Opus reply".into(),
        model_id: "claude-opus-4-6".into(),
        effort: Effort::Default,
        sent_model_id: "claude-opus-4-6".into(),
        sent_effort: Effort::Default,
        auto_mode: false,
        checks_enabled: true,
        checks_announced: true,
        instructed_session: None,
        usage: xade_core::UsageTotals::default(),
        created_at: earlier,
        updated_at: earlier,
        multi_session_id: None,
        agent_handle: None,
        schedule_status: None,
        archived: false,
    };
    let mk = |seq: i64, role: Role, text: &str| xade_core::Message {
        id: uuid::Uuid::new_v4(),
        session_id: source_id,
        seq,
        role,
        content_text: text.into(),
        thinking_text: None,
        tool_name: None,
        tool_use_id: None,
        tool_payload_json: None,
        is_error: false,
        created_at: earlier + time::Duration::seconds(seq),
        provider_id: None,
        sender_handle: None,
        starts_turn: false,
    };
    h.writer
        .send(xade_store::WriteOp::InsertSessionWithMessages {
            session: source_session,
            messages: vec![
                mk(1, Role::User, "hello"),
                mk(2, Role::Assistant, "Opus reply"),
            ],
        })
        .unwrap();
    h.writer.flush().unwrap();

    // Row 0 is replaced with gemini-4-neon (e.g. from a saved team).
    h.tx.send(ManagerCmd::PromoteToMulti {
        source_session_id: source_id,
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Solo".into(),
        members: vec![
            spec(ProviderId::Antigravity, "gemini-4-neon"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
        team_id: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiPromoted { .. }))
        .await;
    let (multi_id, neon_id) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiPromoted { multi, members, .. } => {
                assert_eq!(
                    members[0].1[1].sender_handle.as_deref(),
                    Some("claude-opus-4-6")
                );
                Some((multi.id, members[0].0.id))
            }
            _ => None,
        })
        .unwrap();

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@neon-1: continue".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(neon_id)
            && matches!(
                e.kind,
                AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
            )
    })
    .await;

    let prompts = agy.inner.prompts_for("gemini-4-neon");
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("[claude-opus-4-6] Opus reply"));
    assert!(!prompts[0].contains("[@neon-1] Opus reply"));
}

#[tokio::test]
async fn team_prompts_to_busy_members_are_marked_queued_or_steered() {
    use xade_core::Delivery;

    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude
        .inner
        .set_replies("claude-sonnet-4-6", vec!["t1", "t2", "t3"]);

    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Delivery".into(),
        members: vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
        team_id: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, sonnet_id) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((multi.id, members[1].id)),
            _ => None,
        })
        .unwrap();

    // The delivery of the user prompt a `SendMulti` put in the Team feed.
    async fn sent(
        h: &mut common::Harness,
        multi_id: xade_core::MultiSessionId,
        text: &str,
        steer: bool,
    ) -> Option<Delivery> {
        h.tx.send(ManagerCmd::SendMulti {
            multi_id,
            text: text.into(),
            steer,
            context: None,
        })
        .unwrap();
        let evs = h
            .until(5, |e| {
                matches!(e.kind, AppEventKind::MultiTeamMessage { .. })
            })
            .await;
        evs.iter()
            .find_map(|e| match &e.kind {
                AppEventKind::MultiTeamMessage { message, .. } => match &message.kind {
                    TeamMessageKind::User { delivery, .. } => Some(*delivery),
                    _ => None,
                },
                _ => None,
            })
            .expect("a user team message")
    }

    // An idle member takes it as a normal turn: no mark.
    assert_eq!(
        sent(&mut h, multi_id, "@sonnet-1: long task", false).await,
        None
    );
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;
    // Busy: queued, or steered into the running turn.
    assert_eq!(
        sent(&mut h, multi_id, "@sonnet-1: later", false).await,
        Some(Delivery::Queued)
    );
    assert_eq!(
        sent(&mut h, multi_id, "@sonnet-1: now", true).await,
        Some(Delivery::Steered)
    );

    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
}

async fn create_team(
    h: &mut common::Harness,
    members: Vec<MultiMemberSpec>,
) -> xade_core::MultiSessionId {
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Direct".into(),
        members,
        team_id: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    evs.iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, .. } => Some(multi.id),
            _ => None,
        })
        .unwrap()
}

async fn wait_turns(h: &mut common::Harness, n: usize) {
    let mut completed = std::collections::HashSet::new();
    while completed.len() < n {
        let evs = h
            .until(5, |e| {
                matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
            })
            .await;
        completed.extend(evs.into_iter().filter_map(|e| match e.kind {
            AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _) => e.session_id,
            _ => None,
        }));
    }
}

fn broadcast_kinds(loaded: &xade_store::LoadedMultiSession) -> Vec<Vec<String>> {
    loaded
        .team_messages
        .iter()
        .filter_map(|m| match &m.kind {
            TeamMessageKind::Broadcast { targets, .. } => Some(targets.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn directed_broadcast_wakes_only_the_named_members() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let agy = SharedProvider::new(ProviderId::Antigravity);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r##"<broadcast to="@sonnet-1, @neon-1">Do B</broadcast>"##],
    );
    let mut h = common::start_with(
        dir.path(),
        vec![Arc::new(claude.clone()), Arc::new(agy.clone())],
    )
    .await;
    let multi_id = create_team(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
            spec(ProviderId::Claude, "claude-haiku-4-5"),
            spec(ProviderId::Antigravity, "gemini-4-neon"),
        ],
    )
    .await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_turns(&mut h, 3).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    xade_runtime::flush(&h.writer).await;

    let sonnet = claude.inner.prompts_for("claude-sonnet-4-6");
    assert_eq!(sonnet.len(), 1);
    assert!(sonnet[0].contains("Direct message from @opus-1 (to @sonnet-1, @neon-1):\nDo B"));
    let neon = agy.inner.prompts_for("gemini-4-neon");
    assert_eq!(neon.len(), 1);
    assert!(neon[0].contains("Direct message from @opus-1 (to @sonnet-1, @neon-1)"));
    // The unaddressed member never woke: no prompt and no spawn.
    assert!(claude.inner.prompts_for("claude-haiku-4-5").is_empty());
    assert!(!claude
        .inner
        .spawns
        .lock()
        .unwrap()
        .iter()
        .any(|c| c.model_id == "claude-haiku-4-5"));

    let loaded = h.reader.load_multi_session(multi_id).await.unwrap();
    assert_eq!(
        broadcast_kinds(&loaded),
        [vec!["sonnet-1".to_string(), "neon-1".to_string()]]
    );
}

#[tokio::test]
async fn single_target_is_a_private_direct_message() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="SONNET-1">just you</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let multi_id = create_team(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
            spec(ProviderId::Claude, "claude-haiku-4-5"),
        ],
    )
    .await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_turns(&mut h, 2).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    xade_runtime::flush(&h.writer).await;

    let sonnet = claude.inner.prompts_for("claude-sonnet-4-6");
    assert!(sonnet[0].contains("Direct message from @opus-1 (only you see this):\njust you"));
    assert!(claude.inner.prompts_for("claude-haiku-4-5").is_empty());
    let loaded = h.reader.load_multi_session(multi_id).await.unwrap();
    assert_eq!(broadcast_kinds(&loaded), [vec!["sonnet-1".to_string()]]);
}

#[tokio::test]
async fn unknown_or_self_targets_fall_back_to_the_whole_team() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r##"<broadcast to="ghost-9, @opus-1">everyone</broadcast>"##],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let multi_id = create_team(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
            spec(ProviderId::Claude, "claude-haiku-4-5"),
        ],
    )
    .await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_turns(&mut h, 3).await;
    xade_runtime::flush(&h.writer).await;

    for model in ["claude-sonnet-4-6", "claude-haiku-4-5"] {
        let prompts = claude.inner.prompts_for(model);
        assert!(
            prompts[0].contains("Broadcast from @opus-1 (whole team):\neveryone"),
            "{model}"
        );
    }
    let loaded = h.reader.load_multi_session(multi_id).await.unwrap();
    assert_eq!(broadcast_kinds(&loaded), [Vec::<String>::new()]);
}

#[tokio::test]
async fn direct_message_ping_pong_still_hits_the_hop_cap() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="sonnet-1">ping</broadcast>"#; 20],
    );
    claude.inner.set_replies(
        "claude-sonnet-4-6",
        vec![r#"<broadcast to="opus-1">pong</broadcast>"#; 20],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let multi_id = create_team(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;
    h.tx.send(ManagerCmd::SetMaxBroadcastHops(Some(20)))
        .unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: start".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        matches!(
            e.kind,
            AppEventKind::MultiBroadcastPaused { paused: true, .. }
        )
    })
    .await;
}

#[tokio::test]
async fn broadcasts_are_held_until_turn_end_cleared_on_interrupt_and_flushed_on_error() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![
            "<broadcast>first wave</broadcast>",
            "<broadcast>interrupted wave</broadcast>",
            "<broadcast>error wave</broadcast>",
        ],
    );
    let first_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-opus-4-6", first_gate.clone());
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Held".into(),
        members: vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
        team_id: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, opus_id) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((multi.id, members[0].id)),
            _ => None,
        })
        .unwrap();

    // The message enters the Team feed at once, but nobody receives it until the turn ends.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        matches!(
            &e.kind,
            AppEventKind::MultiTeamMessage { message, .. }
                if matches!(message.kind, TeamMessageKind::Broadcast { .. })
        )
    })
    .await;
    xade_runtime::flush(&h.writer).await;
    let loaded = h.reader.load_multi_session(multi_id).await.unwrap();
    assert_eq!(broadcast_kinds(&loaded), [Vec::<String>::new()]);
    assert!(claude.inner.prompts_for("claude-sonnet-4-6").is_empty());

    // Releasing the turn end delivers it.
    first_gate.notify_one();
    h.until(5, |e| {
        e.session_id.is_some()
            && matches!(
                e.kind,
                AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
            )
    })
    .await;
    let start = std::time::Instant::now();
    while claude.inner.prompts_for("claude-sonnet-4-6").is_empty() {
        assert!(start.elapsed().as_secs() < 5, "sonnet never woke");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(claude.inner.prompts_for("claude-sonnet-4-6")[0].contains("first wave"));

    // A held broadcast is cleared by an interrupt and never delivered.
    let interrupt_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-opus-4-6", interrupt_gate.clone());
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: interrupt me".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        matches!(
            &e.kind,
            AppEventKind::MultiTeamMessage { message, .. }
                if matches!(message.kind, TeamMessageKind::Broadcast { .. })
        )
    })
    .await;
    h.tx.send(ManagerCmd::Interrupt {
        session_id: opus_id,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(opus_id)
            && matches!(
                e.kind,
                AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
            )
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);

    // A turn ending in Error still flushes what it held.
    claude
        .inner
        .after_text_gates
        .lock()
        .unwrap()
        .remove("claude-opus-4-6");
    claude.inner.exit_after_text("claude-opus-4-6");
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: error turn".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let start = std::time::Instant::now();
    while claude.inner.prompts_for("claude-sonnet-4-6").len() < 2 {
        assert!(start.elapsed().as_secs() < 5, "error flush never arrived");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(claude.inner.prompts_for("claude-sonnet-4-6")[1].contains("error wave"));
}

#[tokio::test]
async fn multiple_broadcasts_in_one_turn_count_as_one_hop() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_blocks(
        "claude-opus-4-6",
        vec![vec![
            "<broadcast>first block</broadcast>",
            "<broadcast>second block</broadcast>",
        ]],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::SetMaxBroadcastHops(Some(1))).unwrap();
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Hop".into(),
        members: vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
        team_id: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, sonnet_id) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((multi.id, members[1].id)),
            _ => None,
        })
        .unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| {
            e.session_id == Some(sonnet_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    assert!(
        !evs.iter().any(|e| matches!(
            e.kind,
            AppEventKind::MultiBroadcastPaused { paused: true, .. }
        )),
        "one flush counted more than one hop"
    );
    let prompts = claude.inner.prompts_for("claude-sonnet-4-6");
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("first block") && prompts[0].contains("second block"));
}

#[tokio::test]
async fn a_self_only_broadcast_stays_in_the_feed_without_waking_anyone() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="opus-1">note to self</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let multi_id = create_team(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        matches!(
            e.kind,
            AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
        )
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(claude.inner.prompts_for("claude-sonnet-4-6").is_empty());
    xade_runtime::flush(&h.writer).await;
    let loaded = h.reader.load_multi_session(multi_id).await.unwrap();
    assert_eq!(broadcast_kinds(&loaded), [vec!["opus-1".to_string()]]);
    assert!(loaded
        .team_messages
        .iter()
        .any(|m| m.content_text == "note to self"));
}

fn git_ok(dir: &Path, args: &[&str]) -> bool {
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

fn git_repo(dir: &Path) {
    assert!(git_ok(dir, &["init", "-q"]));
    std::fs::write(dir.join("README.md"), "hi\n").unwrap();
    assert!(git_ok(dir, &["add", "."]));
    assert!(git_ok(dir, &["commit", "-qm", "init"]));
}

#[tokio::test]
async fn a_broadcast_handoff_carries_the_turns_changed_files_digest() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec!["Work done.\n<broadcast>please review</broadcast>"],
    );
    claude.inner.on_next_turn("claude-opus-4-6", |cwd| {
        std::fs::write(cwd.join("turn.txt"), "made in this turn\n").unwrap();
        assert!(git_ok(cwd, &["add", "turn.txt"]));
        assert!(git_ok(cwd, &["commit", "-qm", "turn work"]));
    });
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    git_repo(&h.cwd);
    let multi_id = create_team(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let start = std::time::Instant::now();
    while claude.inner.prompts_for("claude-sonnet-4-6").is_empty() {
        assert!(start.elapsed().as_secs() < 5, "sonnet never woke");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let prompt = &claude.inner.prompts_for("claude-sonnet-4-6")[0];
    assert!(
        prompt.contains("[Changed in the workspace during @opus-1's turn: A turn.txt]"),
        "{prompt}"
    );
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::TurnFiles(_)))
        .await;
    let changes = evs
        .iter()
        .rev()
        .find_map(|e| match &e.kind {
            AppEventKind::TurnFiles(changes) => Some(changes),
            _ => None,
        })
        .unwrap();
    assert!(changes
        .files
        .iter()
        .any(|f| f.committed && f.path.ends_with("turn.txt")));
    if let Some(base) = xade_runtime::private_temp_dir("xade-team") {
        let _ = std::fs::remove_dir_all(base.join(multi_id.0.to_string()));
    }
}

#[tokio::test]
async fn a_second_turn_without_edits_does_not_repeat_the_first_digest() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![
            "<broadcast>first turn</broadcast>",
            "<broadcast>second turn</broadcast>",
        ],
    );
    claude.inner.on_next_turn("claude-opus-4-6", |cwd| {
        std::fs::write(cwd.join("turn.txt"), "made in this turn\n").unwrap();
        assert!(git_ok(cwd, &["add", "turn.txt"]));
        assert!(git_ok(cwd, &["commit", "-qm", "turn work"]));
    });
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    git_repo(&h.cwd);
    let multi_id = create_team(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;
    for (turn_text, want) in [("first", 1usize), ("second", 2usize)] {
        h.tx.send(ManagerCmd::SendMulti {
            multi_id,
            text: format!("@opus-1: {turn_text}"),
            steer: false,
            context: None,
        })
        .unwrap();
        let start = std::time::Instant::now();
        while claude.inner.prompts_for("claude-sonnet-4-6").len() < want {
            assert!(
                start.elapsed().as_secs() < 5,
                "sonnet turn {want} never woke"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    let prompts = claude.inner.prompts_for("claude-sonnet-4-6");
    assert!(prompts[0].contains("[Changed in the workspace during @opus-1's turn: A turn.txt]"));
    assert!(prompts[1].contains("second turn"), "{}", prompts[1]);
    assert!(
        !prompts[1].contains("[Changed in the workspace during"),
        "second turn repeated the digest: {}",
        prompts[1]
    );
    assert_eq!(
        prompts
            .iter()
            .filter(|p| p.contains("[Changed in the workspace during"))
            .count(),
        1
    );
    if let Some(base) = xade_runtime::private_temp_dir("xade-team") {
        let _ = std::fs::remove_dir_all(base.join(multi_id.0.to_string()));
    }
}

#[tokio::test]
async fn two_members_woken_together_share_a_snapshot_with_their_own_digests() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-opus-4-6", vec!["<broadcast>from opus</broadcast>"]);
    claude.inner.set_replies(
        "claude-sonnet-4-6",
        vec!["<broadcast>from sonnet</broadcast>"],
    );
    claude.inner.on_next_turn("claude-opus-4-6", |cwd| {
        std::fs::write(cwd.join("opus.txt"), "opus\n").unwrap();
    });
    claude.inner.on_next_turn("claude-sonnet-4-6", |cwd| {
        std::fs::write(cwd.join("sonnet.txt"), "sonnet\n").unwrap();
    });
    let opus_gate = Arc::new(Notify::new());
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-opus-4-6", opus_gate.clone());
    claude
        .inner
        .set_after_text_gate("claude-sonnet-4-6", sonnet_gate.clone());
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    git_repo(&h.cwd);
    let multi_id = create_team(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let start = std::time::Instant::now();
    while !(h.cwd.join("opus.txt").exists() && h.cwd.join("sonnet.txt").exists()) {
        assert!(
            start.elapsed().as_secs() < 5,
            "hooks never wrote both files"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Release both turns only after both files exist: with one shared snapshot both turns see
    // the same change set.
    {
        let mut gates = claude.inner.after_text_gates.lock().unwrap();
        gates.clear();
    }
    opus_gate.notify_one();
    sonnet_gate.notify_one();
    let opus_digest = "[Changed in the workspace during @opus-1's turn: A opus.txt, A sonnet.txt]";
    let sonnet_digest =
        "[Changed in the workspace during @sonnet-1's turn: A opus.txt, A sonnet.txt]";
    let start = std::time::Instant::now();
    loop {
        let seen = {
            let prompts = claude.inner.prompts.lock().unwrap();
            prompts.iter().any(|(_, p)| p.contains(opus_digest))
                && prompts.iter().any(|(_, p)| p.contains(sonnet_digest))
        };
        if seen {
            break;
        }
        assert!(start.elapsed().as_secs() < 5, "missing digest wording");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    if let Some(base) = xade_runtime::private_temp_dir("xade-team") {
        let _ = std::fs::remove_dir_all(base.join(multi_id.0.to_string()));
    }
}

#[tokio::test]
async fn a_digest_survives_a_stale_idle() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![
            "<broadcast>first work</broadcast>",
            "<broadcast>second work</broadcast>",
        ],
    );
    claude.inner.on_next_turn("claude-opus-4-6", |cwd| {
        for i in 0..24 {
            std::fs::write(cwd.join(format!("f{i:02}.txt")), "made in turn one\n").unwrap();
        }
        assert!(git_ok(cwd, &["add", "."]));
        assert!(git_ok(cwd, &["commit", "-qm", "first turn work"]));
    });
    claude.inner.on_next_turn("claude-opus-4-6", |cwd| {
        std::fs::write(cwd.join("second.txt"), "made in turn two\n").unwrap();
        assert!(git_ok(cwd, &["add", "second.txt"]));
        assert!(git_ok(cwd, &["commit", "-qm", "second turn work"]));
    });
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    git_repo(&h.cwd);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Stale".into(),
        members: vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
        team_id: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, opus_id) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((multi.id, members[0].id)),
            _ => None,
        })
        .unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: first".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    // The turn is finishing (its git comparison is running) when the steer bumps dispatch_seq;
    // the actor's old Idle then arrives stale and keeps its held broadcast/digest.
    h.until(5, |e| {
        e.session_id == Some(opus_id)
            && matches!(
                e.kind,
                AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
            )
    })
    .await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: second".into(),
        steer: true,
        context: None,
    })
    .unwrap();
    let start = std::time::Instant::now();
    loop {
        let prompts = claude.inner.prompts_for("claude-sonnet-4-6");
        if prompts.iter().any(|p| p.contains("A second.txt")) {
            break;
        }
        assert!(start.elapsed().as_secs() < 5, "second turn never arrived");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let prompts = claude.inner.prompts_for("claude-sonnet-4-6");
    assert_eq!(prompts.len(), 1, "the two held broadcasts did not coalesce");
    let prompt = &prompts[0];
    assert!(
        prompt.contains("[Changed in the workspace during @opus-1's turn: A f00.txt"),
        "first digest lost: {prompt}"
    );
    assert!(
        prompt.contains("[Changed in the workspace during @opus-1's turn: A second.txt]"),
        "second digest missing: {prompt}"
    );
    if let Some(base) = xade_runtime::private_temp_dir("xade-team") {
        let _ = std::fs::remove_dir_all(base.join(multi_id.0.to_string()));
    }
}

#[tokio::test]
async fn team_scratchpad_is_in_the_preamble_and_removed_on_delete_multi() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let multi_id = create_team(&mut h, vec![spec(ProviderId::Claude, "claude-opus-4-6")]).await;
    let base = xade_runtime::private_temp_dir("xade-team").expect("private temp dir");
    let scratch = base.join(multi_id.0.to_string());
    assert!(scratch.is_dir(), "team scratchpad was not created");
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        matches!(
            e.kind,
            AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
        )
    })
    .await;
    let prompt = &claude.inner.prompts_for("claude-opus-4-6")[0];
    assert!(prompt.contains(&scratch.display().to_string()), "{prompt}");
    h.tx.send(ManagerCmd::DeleteMulti { multi_id }).unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::MultiDeleted { .. }))
        .await;
    assert!(!scratch.exists(), "team scratchpad was not removed");
}

fn usage(used: u64, max: u64) -> UsageTotals {
    UsageTotals {
        context_tokens_used: used,
        context_window_max: max,
        ..Default::default()
    }
}

async fn create_one_member(
    h: &mut common::Harness,
) -> (xade_core::MultiSessionId, xade_core::SessionId) {
    create_one_member_on(h, ProviderId::Claude).await
}

async fn create_one_member_on(
    h: &mut common::Harness,
    provider_id: ProviderId,
) -> (xade_core::MultiSessionId, xade_core::SessionId) {
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Refresh".into(),
        members: vec![spec(provider_id, "claude-opus-4-6")],
        team_id: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, sid) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((multi.id, members[0].id)),
            _ => None,
        })
        .unwrap();
    // Drain the creation Idle so the next wait sees the member's real turn end.
    h.until(5, |e| {
        e.session_id == Some(sid) && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    (multi_id, sid)
}

async fn send_and_idle(
    h: &mut common::Harness,
    multi_id: xade_core::MultiSessionId,
    sid: xade_core::SessionId,
    text: &str,
) -> Vec<AppEvent> {
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: format!("@opus-1: {text}"),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(sid) && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await
}

async fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    let start = std::time::Instant::now();
    while !check() {
        assert!(start.elapsed().as_secs() < 5, "{what} timed out");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn cleanup_scratchpad(multi_id: xade_core::MultiSessionId) {
    if let Some(base) = xade_runtime::private_temp_dir("xade-team") {
        let _ = std::fs::remove_dir_all(base.join(multi_id.0.to_string()));
    }
}

#[tokio::test]
async fn high_context_fill_refreshes_lazily_and_deletes_the_old_session_after_first_output() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-opus-4-6", vec!["first reply", "second reply"]);
    claude.inner.set_usage(
        "claude-opus-4-6",
        vec![usage(70_000, 100_000), usage(1_000, 100_000)],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, sid) = create_one_member(&mut h).await;

    send_and_idle(&mut h, multi_id, sid, "first").await;
    xade_runtime::flush(&h.writer).await;
    let old_psid = h
        .reader
        .load_session(sid)
        .await
        .unwrap()
        .0
        .provider_session_id
        .unwrap();

    // Hold the refreshed session before its first output, so the old provider conversation must
    // still be alive until that output arrives.
    let gate = Arc::new(Notify::new());
    claude.inner.set_gate("claude-opus-4-6", gate.clone());
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: second".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_for("refreshed member waiting before output", || {
        claude.inner.prompts_for("claude-opus-4-6").len() == 3
            && claude.inner.spawns.lock().unwrap().len() == 3
    })
    .await;
    assert!(
        !claude.inner.deleted.lock().unwrap().contains(&old_psid),
        "old session must not be deleted before the new session's first output"
    );
    claude.inner.gates.lock().unwrap().remove("claude-opus-4-6");
    gate.notify_one();
    let evs = h
        .until(5, |e| {
            e.session_id == Some(sid) && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
        })
        .await;
    assert!(
        evs.iter()
            .any(|e| matches!(e.kind, AppEventKind::MemberRefreshed { session_id, .. } if session_id == sid)),
        "the UI gets an inline refresh divider"
    );
    let prompts = claude.inner.prompts_for("claude-opus-4-6");
    assert_eq!(
        prompts.len(),
        3,
        "first turn, snapshot turn, refreshed turn"
    );
    assert!(prompts[0].contains("first"));
    assert!(
        prompts[1].contains("handoff snapshot"),
        "snapshot prompt: {}",
        prompts[1]
    );
    let snapshot = h.forks.join(format!("{}.snapshot.md", sid.0));
    assert_eq!(
        std::fs::read_to_string(&snapshot).unwrap(),
        "snapshot for claude-opus-4-6"
    );
    assert!(
        prompts[2].contains("[Team Session Instructions]"),
        "{}",
        prompts[2]
    );
    assert!(
        prompts[2].contains(&format!("@{}", snapshot.display())),
        "new session reads @snapshot.md: {}",
        prompts[2]
    );
    assert!(prompts[2].contains("second"), "{}", prompts[2]);
    assert!(
        !prompts[2].contains("first reply"),
        "the old transcript is only summarized: {}",
        prompts[2]
    );
    let spawns = claude.inner.spawns.lock().unwrap().clone();
    assert_eq!(spawns.len(), 3, "member, snapshot, refreshed member");
    assert!(spawns.iter().all(|s| s.resume.is_none()));

    xade_runtime::flush(&h.writer).await;
    let new_psid = h
        .reader
        .load_session(sid)
        .await
        .unwrap()
        .0
        .provider_session_id
        .unwrap();
    assert_ne!(new_psid, old_psid);
    assert_eq!(
        h.reader
            .load_session(sid)
            .await
            .unwrap()
            .0
            .instructed_session
            .as_deref(),
        Some(new_psid.as_str()),
        "the refreshed conversation records its own instructions receipt"
    );
    wait_for("old provider session deleted", || {
        claude.inner.deleted.lock().unwrap().contains(&old_psid)
    })
    .await;
    // The marker goes right after the delete returns, on the manager's side.
    wait_for("throwaway marker cleaned after delete", || {
        std::fs::read_dir(&h.forks)
            .unwrap()
            .flatten()
            .all(|e| !e.file_name().to_string_lossy().ends_with(".throwaway"))
    })
    .await;
    cleanup_scratchpad(multi_id);
}

#[tokio::test]
async fn expired_cache_with_large_context_refreshes_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-opus-4-6", vec!["first reply", "after reopen"]);
    claude.inner.set_usage(
        "claude-opus-4-6",
        vec![usage(60_000, 200_000), usage(1_000, 200_000)],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, sid) = create_one_member(&mut h).await;
    send_and_idle(&mut h, multi_id, sid, "first").await;
    xade_runtime::flush(&h.writer).await;

    h.tx.send(ManagerCmd::CloseMulti { multi_id }).unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::MultiClosed { .. }))
        .await;
    let (_, msgs) = h.reader.load_session(sid).await.unwrap();
    let seq = msgs.last().map_or(1, |m| m.seq + 1);
    let old = time::OffsetDateTime::now_utc() - time::Duration::hours(2);
    h.writer
        .send(xade_store::WriteOp::InsertMessage(xade_core::Message {
            id: uuid::Uuid::new_v4(),
            session_id: sid,
            seq,
            role: xade_core::Role::User,
            content_text: "old prompt".into(),
            thinking_text: None,
            tool_name: None,
            tool_use_id: None,
            tool_payload_json: None,
            is_error: false,
            created_at: old,
            provider_id: None,
            sender_handle: None,
            starts_turn: false,
        }))
        .unwrap();
    h.writer.flush().unwrap();
    h.tx.send(ManagerCmd::OpenMulti { multi_id }).unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::MultiOpened { .. }))
        .await;
    h.until(5, |e| {
        e.session_id == Some(sid) && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;

    let _ = send_and_idle(&mut h, multi_id, sid, "second").await;
    let prompts = claude.inner.prompts_for("claude-opus-4-6");
    assert_eq!(prompts.len(), 3);
    assert!(prompts[1].contains("handoff snapshot"));
    let snapshot = h.forks.join(format!("{}.snapshot.md", sid.0));
    assert!(prompts[2].contains(&format!("@{}", snapshot.display())));
    assert!(prompts[2].contains("second"));
    assert_eq!(claude.inner.spawns.lock().unwrap().len(), 3);
    cleanup_scratchpad(multi_id);
}

#[tokio::test]
async fn warm_or_small_context_does_not_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-opus-4-6", vec!["first reply", "second reply"]);
    claude.inner.set_usage(
        "claude-opus-4-6",
        vec![usage(60_000, 200_000), usage(60_000, 200_000)],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, sid) = create_one_member(&mut h).await;
    send_and_idle(&mut h, multi_id, sid, "first").await;
    let _ = send_and_idle(&mut h, multi_id, sid, "second").await;
    assert_eq!(
        claude.inner.prompts_for("claude-opus-4-6").len(),
        2,
        "no snapshot turn"
    );
    assert_eq!(
        claude.inner.spawns.lock().unwrap().len(),
        1,
        "the existing provider process kept running"
    );
    cleanup_scratchpad(multi_id);
}

#[tokio::test]
async fn a_failed_snapshot_falls_back_to_the_existing_session() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec!["first reply", "fallback reply", "third reply"],
    );
    claude.inner.set_usage(
        "claude-opus-4-6",
        vec![
            usage(70_000, 100_000),
            usage(70_000, 100_000),
            usage(70_000, 100_000),
        ],
    );
    claude
        .inner
        .set_snapshot_script("claude-opus-4-6", SnapshotScript::Empty);
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, sid) = create_one_member(&mut h).await;
    send_and_idle(&mut h, multi_id, sid, "first").await;
    xade_runtime::flush(&h.writer).await;
    let old_psid = h
        .reader
        .load_session(sid)
        .await
        .unwrap()
        .0
        .provider_session_id
        .unwrap();

    let evs = send_and_idle(&mut h, multi_id, sid, "second").await;
    assert!(!evs
        .iter()
        .any(|e| matches!(e.kind, AppEventKind::MemberRefreshed { .. })));
    let prompts = claude.inner.prompts_for("claude-opus-4-6");
    assert_eq!(prompts.len(), 3);
    assert!(prompts[1].contains("handoff snapshot"));
    assert!(prompts[2].ends_with("second"), "{}", prompts[2]);
    assert!(!prompts[2].contains("snapshot.md"));
    assert_eq!(claude.inner.spawns.lock().unwrap().len(), 2);
    xade_runtime::flush(&h.writer).await;
    assert_eq!(
        h.reader
            .load_session(sid)
            .await
            .unwrap()
            .0
            .provider_session_id,
        Some(old_psid.clone())
    );
    assert!(!claude.inner.deleted.lock().unwrap().contains(&old_psid));

    // A failed refresh is not retried on the next wake, even though the context is still full.
    let _ = send_and_idle(&mut h, multi_id, sid, "third").await;
    let prompts = claude.inner.prompts_for("claude-opus-4-6");
    assert_eq!(prompts.len(), 4);
    assert_eq!(
        prompts
            .iter()
            .filter(|p| p.contains("handoff snapshot"))
            .count(),
        1,
        "no second throwaway turn after a failed refresh"
    );
    assert!(prompts[3].ends_with("third"), "{}", prompts[3]);
    assert_eq!(claude.inner.spawns.lock().unwrap().len(), 2);
    cleanup_scratchpad(multi_id);
}

#[tokio::test]
async fn an_import_before_the_refreshed_sessions_first_output_skips_the_old_one() {
    use xade_core::{ImportedMessage, ImportedSession, Role};

    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-opus-4-6", vec!["first reply", "second reply"]);
    claude.inner.set_usage(
        "claude-opus-4-6",
        vec![usage(70_000, 100_000), usage(1_000, 100_000)],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, sid) = create_one_member(&mut h).await;
    send_and_idle(&mut h, multi_id, sid, "first").await;
    xade_runtime::flush(&h.writer).await;
    let old_psid = h
        .reader
        .load_session(sid)
        .await
        .unwrap()
        .0
        .provider_session_id
        .unwrap();
    let now = time::OffsetDateTime::now_utc();
    claude.inner.set_imports(vec![ImportedSession {
        provider_session_id: old_psid.clone(),
        cwd: h.cwd.clone(),
        title: "Old conversation".into(),
        model_id: "claude-opus-4-6".into(),
        created_at: now,
        updated_at: now,
        usage: UsageTotals::default(),
        messages: vec![ImportedMessage {
            role: Role::User,
            content_text: "old prompt".into(),
            tool_name: None,
            tool_use_id: None,
            tool_payload_json: None,
            is_error: false,
            created_at: now,
        }],
    }]);

    let gate = Arc::new(Notify::new());
    claude.inner.set_gate("claude-opus-4-6", gate.clone());
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: second".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_for("refreshed member waiting before output", || {
        claude.inner.prompts_for("claude-opus-4-6").len() == 3
            && claude.inner.spawns.lock().unwrap().len() == 3
    })
    .await;
    let start = std::time::Instant::now();
    loop {
        xade_runtime::flush(&h.writer).await;
        let session = h.reader.load_session(sid).await.unwrap().0;
        if session.provider_session_id.as_deref() != Some(old_psid.as_str()) {
            break;
        }
        assert!(start.elapsed().as_secs() < 5, "new session never started");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    h.tx.send(ManagerCmd::Import).unwrap();
    let evs = h
        .until(5, |e| {
            matches!(e.kind, AppEventKind::ImportDone { pending: 0, .. })
        })
        .await;
    assert!(
        evs.iter().any(|e| matches!(
            e.kind,
            AppEventKind::ImportDone {
                imported: 0,
                updated: 0,
                ..
            }
        )),
        "the old session was not imported between Started and first output"
    );
    let index = h.reader.import_index(ProviderId::Claude).await.unwrap();
    assert!(!index.contains_key(&old_psid));

    claude.inner.gates.lock().unwrap().remove("claude-opus-4-6");
    gate.notify_one();
    h.until(5, |e| {
        e.session_id == Some(sid) && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    cleanup_scratchpad(multi_id);
}

#[tokio::test]
async fn stop_cancels_a_pending_refresh_without_delivering_the_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-opus-4-6", vec!["first reply", "must not run"]);
    claude
        .inner
        .set_usage("claude-opus-4-6", vec![usage(70_000, 100_000)]);
    let gate = Arc::new(Notify::new());
    claude
        .inner
        .set_snapshot_script("claude-opus-4-6", SnapshotScript::Hang(gate));
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, sid) = create_one_member(&mut h).await;
    send_and_idle(&mut h, multi_id, sid, "first").await;

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: second".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_for("snapshot turn started", || {
        claude.inner.prompts_for("claude-opus-4-6").len() == 2
    })
    .await;
    h.tx.send(ManagerCmd::Interrupt { session_id: sid })
        .unwrap();
    h.until(5, |e| {
        e.session_id == Some(sid) && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let prompts = claude.inner.prompts_for("claude-opus-4-6");
    assert_eq!(prompts.len(), 2, "the held prompt was dropped");
    assert_eq!(
        claude.inner.spawns.lock().unwrap().len(),
        2,
        "no refreshed member session spawned"
    );
    assert!(!prompts.iter().any(|p| p.contains("second")));
    cleanup_scratchpad(multi_id);
}

#[tokio::test]
async fn a_refreshed_member_does_not_refresh_again_after_its_context_is_zeroed() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec!["first reply", "refreshed reply", "third reply"],
    );
    claude.inner.set_usage(
        "claude-opus-4-6",
        vec![
            usage(70_000, 100_000),
            usage(1_000, 100_000),
            usage(1_000, 100_000),
        ],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, sid) = create_one_member(&mut h).await;
    send_and_idle(&mut h, multi_id, sid, "first").await;
    let _ = send_and_idle(&mut h, multi_id, sid, "second").await;
    let prompts = claude.inner.prompts_for("claude-opus-4-6");
    assert_eq!(prompts.len(), 3);
    assert!(prompts[2].contains("second"));
    let _ = send_and_idle(&mut h, multi_id, sid, "third").await;
    let prompts = claude.inner.prompts_for("claude-opus-4-6");
    assert_eq!(prompts.len(), 4);
    assert!(prompts[3].contains("third"));
    assert!(
        !prompts[3].contains("handoff snapshot") && !prompts[3].contains("snapshot.md"),
        "no second snapshot turn or re-seed: {}",
        prompts[3]
    );
    assert_eq!(
        claude.inner.spawns.lock().unwrap().len(),
        3,
        "first member, snapshot, refreshed member only"
    );
    cleanup_scratchpad(multi_id);
}

#[tokio::test]
async fn close_and_delete_cancel_a_pending_refresh() {
    for close in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let claude = SharedProvider::new(ProviderId::Claude);
        claude
            .inner
            .set_replies("claude-opus-4-6", vec!["first reply", "must not run"]);
        claude
            .inner
            .set_usage("claude-opus-4-6", vec![usage(70_000, 100_000)]);
        let gate = Arc::new(Notify::new());
        claude
            .inner
            .set_snapshot_script("claude-opus-4-6", SnapshotScript::Hang(gate));
        let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
        let (multi_id, sid) = create_one_member(&mut h).await;
        send_and_idle(&mut h, multi_id, sid, "first").await;
        h.tx.send(ManagerCmd::SendMulti {
            multi_id,
            text: "@opus-1: second".into(),
            steer: false,
            context: None,
        })
        .unwrap();
        wait_for("snapshot turn started", || {
            claude.inner.prompts_for("claude-opus-4-6").len() == 2
        })
        .await;
        if close {
            h.tx.send(ManagerCmd::CloseMulti { multi_id }).unwrap();
            h.until(5, |e| matches!(e.kind, AppEventKind::MultiClosed { .. }))
                .await;
        } else {
            h.tx.send(ManagerCmd::DeleteMulti { multi_id }).unwrap();
            h.until(5, |e| matches!(e.kind, AppEventKind::MultiDeleted { .. }))
                .await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        let prompts = claude.inner.prompts_for("claude-opus-4-6");
        assert_eq!(prompts.len(), 2, "pending prompt dropped");
        assert!(
            !prompts.iter().any(|p| p.contains("second")),
            "pending prompt must not be delivered after cancel"
        );
        assert_eq!(claude.inner.spawns.lock().unwrap().len(), 2);
        cleanup_scratchpad(multi_id);
    }
}

#[tokio::test]
async fn copilot_is_skipped_by_lazy_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let copilot = SharedProvider::new(ProviderId::Copilot);
    copilot
        .inner
        .set_replies("claude-opus-4-6", vec!["first reply", "second reply"]);
    copilot
        .inner
        .set_usage("claude-opus-4-6", vec![usage(70_000, 100_000)]);
    let mut h = common::start(dir.path(), Arc::new(copilot.clone())).await;
    let (multi_id, sid) = create_one_member_on(&mut h, ProviderId::Copilot).await;
    send_and_idle(&mut h, multi_id, sid, "first").await;
    let _ = send_and_idle(&mut h, multi_id, sid, "second").await;
    assert_eq!(
        copilot.inner.prompts_for("claude-opus-4-6").len(),
        2,
        "no snapshot turn"
    );
    assert_eq!(
        copilot.inner.spawns.lock().unwrap().len(),
        1,
        "Copilot keeps its existing session"
    );
    cleanup_scratchpad(multi_id);
}
