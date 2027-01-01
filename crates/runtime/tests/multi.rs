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
    SessionCommand, SessionHandle, SessionStatus, SpawnConfig, TeamMessageKind, TeamStyle,
    UsageTotals,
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
    /// Holds an interrupted turn open until the test releases it.
    stop_gates: Mutex<HashMap<String, Arc<Notify>>>,
    /// Models whose next turn asks for permission before finishing.
    ask_permission: Mutex<std::collections::HashSet<String>>,
    /// Models whose next spawn fails once.
    fail_spawn: Mutex<std::collections::HashSet<String>>,
    exit_after_text: Mutex<std::collections::HashSet<String>>,
    hooks: Mutex<HashMap<String, Vec<TurnHook>>>,
    usages: Mutex<HashMap<String, std::collections::VecDeque<UsageTotals>>>,
    background_after_text: Mutex<HashMap<String, Vec<u32>>>,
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
            stop_gates: Mutex::default(),
            ask_permission: Mutex::default(),
            fail_spawn: Mutex::default(),
            exit_after_text: Mutex::default(),
            hooks: Mutex::default(),
            usages: Mutex::default(),
            background_after_text: Mutex::default(),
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

    fn set_background_after_text(&self, model: &str, list: Vec<u32>) {
        self.background_after_text
            .lock()
            .unwrap()
            .insert(model.to_string(), list);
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

    fn set_stop_gate(&self, model: &str, gate: Arc<Notify>) {
        self.stop_gates
            .lock()
            .unwrap()
            .insert(model.to_string(), gate);
    }

    fn set_ask_permission(&self, model: &str) {
        self.ask_permission
            .lock()
            .unwrap()
            .insert(model.to_string());
    }

    fn fail_spawn_once(&self, model: &str) {
        self.fail_spawn.lock().unwrap().insert(model.to_string());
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

    fn set_blocks_owned(&self, model: &str, turns: Vec<Vec<String>>) {
        self.blocks.lock().unwrap().insert(model.to_string(), turns);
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
        if self.inner.fail_spawn.lock().unwrap().remove(&model) {
            return Err(ProviderError::Spawn("failed to start".into()));
        }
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
                        if inner.ask_permission.lock().unwrap().remove(&model) {
                            let _ = ev_tx.send(ProviderEvent::PermissionRequest {
                                request_id: "r1".into(),
                                tool_use_id: "t1".into(),
                                tool_name: "Bash".into(),
                                input_json: r#"{"command":"ls"}"#.into(),
                            });
                            loop {
                                match cmd_rx.recv().await {
                                    Some(SessionCommand::RespondPermission { .. }) => break,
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
                            if !in_turn {
                                continue;
                            }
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
                                            let stop = inner.stop_gates.lock().unwrap().get(&model).cloned();
                                            if let Some(stop) = stop {
                                                loop {
                                                    tokio::select! {
                                                        _ = stop.notified() => break,
                                                        next = cmd_rx.recv() => match next {
                                                            Some(SessionCommand::Shutdown) | None => {
                                                                let _ = ev_tx.send(ProviderEvent::Exited { code: Some(0) });
                                                                return;
                                                            }
                                                            _ => {}
                                                        }
                                                    }
                                                }
                                            }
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
                                            let stop = inner.stop_gates.lock().unwrap().get(&model).cloned();
                                            if let Some(stop) = stop {
                                                loop {
                                                    tokio::select! {
                                                        _ = stop.notified() => break,
                                                        next = cmd_rx.recv() => match next {
                                                            Some(SessionCommand::Shutdown) | None => {
                                                                let _ = ev_tx.send(ProviderEvent::Exited { code: Some(0) });
                                                                return;
                                                            }
                                                            _ => {}
                                                        }
                                                    }
                                                }
                                            }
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
                        let running = inner
                            .background_after_text
                            .lock()
                            .unwrap()
                            .get_mut(&model)
                            .and_then(|v| (!v.is_empty()).then(|| v.remove(0)));
                        if let Some(running) = running {
                            let _ = ev_tx.send(ProviderEvent::BackgroundAgents { running });
                        }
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
        role: String::new(),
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

        setup: None,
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
    assert_eq!(handles, ["Ada", "opus"]);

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

        setup: None,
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

    // Send targeted message to @opus only: Opus broadcasts, waking Sonnet and Neon.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: Plan Feature X".into(),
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
    assert!(opus_prompts[0].contains("You are @opus"));
    assert!(opus_prompts[0].contains("Plan Feature X"));

    let sonnet_prompts = claude.inner.prompts_for("claude-sonnet-4-6");
    assert_eq!(sonnet_prompts.len(), 1);
    assert!(sonnet_prompts[0].contains("You are @sonnet"));
    assert!(sonnet_prompts[0].contains("Sonnet do A, Neon do B"));
    assert!(!sonnet_prompts[0].contains("Planning for the user"));

    let neon_prompts = agy.inner.prompts_for("gemini-4-neon");
    assert_eq!(neon_prompts.len(), 1);
    assert!(neon_prompts[0].contains("You are @neon"));
    assert!(neon_prompts[0].contains("Sonnet do A, Neon do B"));

    // Store persisted title derivation, team messages, and sender attribution on member messages.
    let loaded = h.reader.load_multi_session(multi_id).await.unwrap();
    assert_eq!(loaded.multi.title, "Plan Feature X");
    assert_eq!(loaded.team_messages.len(), 2);
    assert_eq!(
        loaded.team_messages[0].kind,
        TeamMessageKind::User {
            target: Some("opus".into()),
            delivery: None,
        }
    );
    assert_eq!(
        loaded.team_messages[1].kind,
        TeamMessageKind::Broadcast {
            sender_handle: "opus".into(),
            sender_provider: ProviderId::Claude,
            targets: vec![],
            delivery: None,
            requested: Vec::new(),
        }
    );
    assert_eq!(
        loaded.members[1].1[0].sender_handle.as_deref(),
        Some("opus")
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

        setup: None,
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
    assert!(at("[checks]") < at("You are @opus"));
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

        setup: None,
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

        setup: None,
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

        setup: None,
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
    for text in ["@opus: go", "@opus: again"] {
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

        setup: None,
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

    // Start a held turn on sonnet.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: long task".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;

    // While sonnet is busy, opus sends two broadcasts in separate turns.
    for msg in ["@opus: send 1", "@opus: send 2"] {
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

    // User CAN steer sonnet mid-turn.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: user steer now".into(),
        steer: true,
        context: None,
    })
    .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let mid_prompts = claude.inner.prompts_for("claude-sonnet-4-6");
    assert_eq!(mid_prompts.len(), 2, "user steer delivered mid-turn");
    assert!(mid_prompts[1].contains("user steer now"));

    // Release sonnet's gate: once Idle, both queued broadcasts coalesce into ONE turn.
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

        setup: None,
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
        text: "@opus: start ping pong".into(),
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

        setup: None,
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
        text: "@opus: start ping pong".into(),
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

        setup: None,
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
        text: "@opus: start ping pong".into(),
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

        setup: None,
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
        text: "@opus: hello".into(),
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

    // Sending after reopen: opus resumes with provider_session_id (no duplicate preamble),
    // while sonnet (never spawned before) spawns fresh with its team preamble.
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
        "reopened opus must resume"
    );
    assert!(
        spawns[1..]
            .iter()
            .any(|s| s.model_id == "claude-sonnet-4-6" && s.resume.is_none()),
        "first-time sonnet spawns fresh"
    );
    let opus_prompts = claude.inner.prompts_for("claude-opus-4-6");
    assert!(
        !opus_prompts[1].contains("[Team Session Instructions]"),
        "resumed member should not repeat preamble"
    );
    let sonnet_prompts = claude.inner.prompts_for("claude-sonnet-4-6");
    assert!(sonnet_prompts[0].contains("You are @sonnet"));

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

        setup: None,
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

    // Hold sonnet busy, enqueue a broadcast first, then a non-steering user message.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: first".into(),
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
        text: "@opus: broadcast now".into(),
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
        text: "@sonnet: user queued".into(),
        steer: false,
        context: None,
    })
    .unwrap();

    // Release sonnet: user queued prompt must run BEFORE the queued broadcast.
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
        worktree_path: None,
        worktree_landed_at: None,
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

        setup: None,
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

    // Send only to @opus first, then close and reopen the multi-session so @neon's first
    // prompt happens after a reopen.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: opus-private-followup".into(),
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
    assert!(opus_prompts[0].contains("[@opus] Here is the plan"));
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

    // Now address @neon for the first time after reopen: it must still receive the pre-promotion
    // conversation without tool calls (and not opus's private turn).
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@neon: review the plan".into(),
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
    assert!(neon_prompts[0].contains("[@opus] Here is the plan"));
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
        worktree_path: None,
        worktree_landed_at: None,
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

        setup: None,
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

    // Close and simulate a failed first turn on @neon that persisted a user row without ever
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
        text: "@neon: try again".into(),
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
    let seeded_idx = p.find("[@opus] Plan A").expect("seeded history present");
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

        setup: None,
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
        worktree_path: None,
        worktree_landed_at: None,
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

        setup: None,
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
        text: "@neon: continue".into(),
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
    assert!(!prompts[0].contains("[@neon] Opus reply"));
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

        setup: None,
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
        sent(&mut h, multi_id, "@sonnet: long task", false).await,
        None
    );
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;
    // Busy: queued, or steered into the running turn.
    assert_eq!(
        sent(&mut h, multi_id, "@sonnet: later", false).await,
        Some(Delivery::Queued)
    );
    assert_eq!(
        sent(&mut h, multi_id, "@sonnet: now", true).await,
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

        setup: None,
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
        vec![r##"<broadcast to="@sonnet, @neon">Do B</broadcast>"##],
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
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_turns(&mut h, 3).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    xade_runtime::flush(&h.writer).await;

    let sonnet = claude.inner.prompts_for("claude-sonnet-4-6");
    assert_eq!(sonnet.len(), 1);
    assert!(sonnet[0].contains("Direct message from @opus (to @sonnet, @neon):\nDo B"));
    let neon = agy.inner.prompts_for("gemini-4-neon");
    assert_eq!(neon.len(), 1);
    assert!(neon[0].contains("Direct message from @opus (to @sonnet, @neon)"));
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
        [vec!["sonnet".to_string(), "neon".to_string()]]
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
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_turns(&mut h, 2).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    xade_runtime::flush(&h.writer).await;

    let sonnet = claude.inner.prompts_for("claude-sonnet-4-6");
    assert!(sonnet[0].contains("Direct message from @opus (only you see this):\njust you"));
    assert!(claude.inner.prompts_for("claude-haiku-4-5").is_empty());
    let loaded = h.reader.load_multi_session(multi_id).await.unwrap();
    assert_eq!(broadcast_kinds(&loaded), [vec!["sonnet".to_string()]]);
}

#[tokio::test]
async fn unknown_or_self_targets_fall_back_to_the_whole_team() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r##"<broadcast to="ghost-9, @opus">everyone</broadcast>"##],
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
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_turns(&mut h, 3).await;
    xade_runtime::flush(&h.writer).await;

    for model in ["claude-sonnet-4-6", "claude-haiku-4-5"] {
        let prompts = claude.inner.prompts_for(model);
        assert!(
            prompts[0].contains("Broadcast from @opus (whole team):\neveryone"),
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
        vec![r#"<broadcast to="sonnet">ping</broadcast>"#; 20],
    );
    claude.inner.set_replies(
        "claude-sonnet-4-6",
        vec![r#"<broadcast to="opus">pong</broadcast>"#; 20],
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
        text: "@opus: start".into(),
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

        setup: None,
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
        text: "@opus: go".into(),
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
        text: "@opus: interrupt me".into(),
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
        text: "@opus: error turn".into(),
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

        setup: None,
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
        text: "@opus: go".into(),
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
        vec![r#"<broadcast to="opus">note to self</broadcast>"#],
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
        text: "@opus: go".into(),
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
    assert_eq!(broadcast_kinds(&loaded), [vec!["opus".to_string()]]);
    assert!(loaded
        .team_messages
        .iter()
        .any(|m| m.content_text == "note to self"));
}

async fn create_team_with_members(
    h: &mut common::Harness,
    members: Vec<MultiMemberSpec>,
) -> (xade_core::MultiSessionId, Vec<xade_core::SessionId>) {
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Steer".into(),
        members,
        team_id: None,

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    evs.iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => {
                Some((multi.id, members.iter().map(|m| m.id).collect::<Vec<_>>()))
            }
            _ => None,
        })
        .unwrap()
}

async fn wait_prompts(provider: &SharedProvider, model: &str, n: usize) -> Vec<String> {
    let start = std::time::Instant::now();
    loop {
        let prompts = provider.inner.prompts_for(model);
        if prompts.len() >= n {
            return prompts;
        }
        assert!(
            start.elapsed().as_secs() < 5,
            "prompts for {model} timed out at {}",
            prompts.len()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn stored_broadcasts(
    h: &common::Harness,
    multi_id: xade_core::MultiSessionId,
) -> Vec<(Vec<String>, Option<xade_core::Delivery>)> {
    xade_runtime::flush(&h.writer).await;
    let loaded = h.reader.load_multi_session(multi_id).await.unwrap();
    loaded
        .team_messages
        .iter()
        .filter_map(|m| match &m.kind {
            TeamMessageKind::Broadcast {
                targets, delivery, ..
            } => Some((targets.clone(), *delivery)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn steered_broadcast_reaches_a_busy_member_before_the_sender_turn_ends() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet" steer="true">change approach</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::SetTeamSteer(true)).unwrap();
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;
    let (opus_id, sonnet_id) = (ids[0], ids[1]);

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: long task".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;

    let opus_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-opus-4-6", opus_gate.clone());
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: correct".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let prompts = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(prompts[1].contains("[Team steer |"));
    assert!(prompts[1].contains("adjust the current work, do not restart it"));
    assert!(prompts[1].contains("change approach"));
    assert!(prompts[1].contains("add steer=\"true\""));

    // The sender has not finished yet; the steer already reached sonnet.
    opus_gate.notify_one();
    h.until(5, |e| {
        e.session_id == Some(opus_id) && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 2);

    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 2);
    assert_eq!(
        stored_broadcasts(&h, multi_id).await,
        vec![(
            vec!["sonnet".to_string()],
            Some(xade_core::Delivery::Steered)
        )]
    );
}

#[tokio::test]
async fn steer_to_an_idle_member_starts_a_normal_turn() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet" steer="true">after finish</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::SetTeamSteer(true)).unwrap();
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;
    let sonnet_id = ids[1];

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: briefly busy".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;
    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: steer now".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let prompts = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(prompts[1].contains("[Team broadcast |"));
    assert!(!prompts[1].contains("[Team steer |"));
    assert!(prompts[1].contains("after finish"));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 2);
    assert_eq!(
        stored_broadcasts(&h, multi_id).await,
        vec![(vec!["sonnet".to_string()], None)]
    );
}

#[tokio::test]
async fn two_steers_in_one_message_to_an_idle_member_wake_then_steer() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.set_blocks(
        "claude-opus-4-6",
        vec![vec![
            r#"<broadcast to="@sonnet" steer="true">first</broadcast>"#,
            r#"<broadcast to="@sonnet" steer="true">second</broadcast>"#,
        ]],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::SetTeamSteer(true)).unwrap();
    let (multi_id, _ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let prompts = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(prompts[0].contains("[Team broadcast |"));
    assert!(prompts[0].contains("first"));
    assert!(prompts[1].contains("[Team steer |"));
    assert!(prompts[1].contains("second"));
    assert_eq!(
        stored_broadcasts(&h, multi_id).await,
        vec![
            (vec!["sonnet".to_string()], None),
            (
                vec!["sonnet".to_string()],
                Some(xade_core::Delivery::Steered)
            ),
        ]
    );

    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
}

#[tokio::test]
async fn directed_steer_with_streaming_and_idle_targets_steers_each_once_and_counts_one_hop() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet, @haiku" steer="true">both</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::SetTeamSteer(true)).unwrap();
    h.tx.send(ManagerCmd::SetMaxBroadcastHops(Some(1))).unwrap();
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
            spec(ProviderId::Claude, "claude-haiku-4-5"),
        ],
    )
    .await;
    let sonnet_id = ids[1];

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: busy".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(sonnet[1].contains("[Team steer |"));
    assert!(sonnet[1].contains("both"));
    let haiku = wait_prompts(&claude, "claude-haiku-4-5", 1).await;
    assert!(haiku[0].contains("[Team broadcast |"));
    assert!(haiku[0].contains("both"));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let sonnet = claude.inner.prompts_for("claude-sonnet-4-6");
    assert_eq!(sonnet.len(), 2);
    assert_eq!(claude.inner.prompts_for("claude-haiku-4-5").len(), 1);
    assert_eq!(
        stored_broadcasts(&h, multi_id).await,
        vec![(
            vec!["sonnet".to_string(), "haiku".to_string()],
            Some(xade_core::Delivery::Steered)
        )]
    );

    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
}

#[tokio::test]
async fn stopping_target_blocks_steering_and_everyone_gets_it_after_sender_turn_ends() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    let haiku_gate = Arc::new(Notify::new());
    let haiku_stop = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude
        .inner
        .set_gate("claude-haiku-4-5", haiku_gate.clone());
    claude
        .inner
        .set_stop_gate("claude-haiku-4-5", haiku_stop.clone());
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet, @haiku" steer="true">both</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::SetTeamSteer(true)).unwrap();
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
            spec(ProviderId::Claude, "claude-haiku-4-5"),
        ],
    )
    .await;
    let haiku_id = ids[2];

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: busy a".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@haiku: busy b".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-haiku-4-5", 1).await;
    h.until(5, |e| {
        e.session_id == Some(haiku_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;
    h.tx.send(ManagerCmd::Interrupt {
        session_id: haiku_id,
    })
    .unwrap();

    let opus_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-opus-4-6", opus_gate.clone());
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        matches!(
            &e.kind,
            AppEventKind::MultiTeamMessage { message, .. }
                if message.content_text == "both"
        )
    })
    .await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);
    assert_eq!(claude.inner.prompts_for("claude-haiku-4-5").len(), 1);

    opus_gate.notify_one();
    h.until(5, |e| {
        e.session_id == Some(ids[0]) && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);
    assert_eq!(claude.inner.prompts_for("claude-haiku-4-5").len(), 1);

    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(sonnet[1].contains("[Team broadcast |"));
    assert!(sonnet[1].contains("both"));

    claude
        .inner
        .stop_gates
        .lock()
        .unwrap()
        .remove("claude-haiku-4-5");
    haiku_stop.notify_one();
    let haiku = wait_prompts(&claude, "claude-haiku-4-5", 2).await;
    assert!(haiku[1].contains("[Team broadcast |"));
    assert!(haiku[1].contains("both"));
    assert_eq!(
        stored_broadcasts(&h, multi_id).await,
        vec![(vec!["sonnet".to_string(), "haiku".to_string()], None)]
    );
    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-haiku-4-5");
}

#[tokio::test]
async fn interrupt_multi_all_blocks_steering() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    let sonnet_stop = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude
        .inner
        .set_stop_gate("claude-sonnet-4-6", sonnet_stop.clone());
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet" steer="true">after stop</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::SetTeamSteer(true)).unwrap();
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;
    let sonnet_id = ids[1];

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: stop me".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;
    h.tx.send(ManagerCmd::InterruptMultiAll { multi_id })
        .unwrap();

    let opus_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-opus-4-6", opus_gate.clone());
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        matches!(
            &e.kind,
            AppEventKind::MultiTeamMessage { message, .. }
                if message.content_text == "after stop"
        )
    })
    .await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);

    opus_gate.notify_one();
    h.until(5, |e| {
        e.session_id == Some(ids[0]) && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);

    claude
        .inner
        .stop_gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_stop.notify_one();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(sonnet[1].contains("[Team broadcast |"));
    assert!(sonnet[1].contains("after stop"));
    assert_eq!(
        stored_broadcasts(&h, multi_id).await,
        vec![(vec!["sonnet".to_string()], None)]
    );
    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
}

#[tokio::test]
async fn paused_team_blocks_steering() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let agy = SharedProvider::new(ProviderId::Antigravity);
    let sonnet_gate = Arc::new(Notify::new());
    let opus_gate = Arc::new(Notify::new());
    let opus_done = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.set_gate("claude-opus-4-6", opus_gate.clone());
    claude
        .inner
        .set_after_text_gate("claude-opus-4-6", opus_done.clone());
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet" steer="true">pause blocks</broadcast>"#],
    );
    claude.inner.set_replies(
        "claude-haiku-4-5",
        vec![r#"<broadcast to="@neon">hop one</broadcast>"#],
    );
    agy.inner.set_replies(
        "gemini-4-neon",
        vec![r#"<broadcast to="@haiku">hop two</broadcast>"#],
    );
    let mut h = common::start_with(
        dir.path(),
        vec![Arc::new(claude.clone()), Arc::new(agy.clone())],
    )
    .await;
    h.tx.send(ManagerCmd::SetTeamSteer(true)).unwrap();
    h.tx.send(ManagerCmd::SetMaxBroadcastHops(Some(1))).unwrap();
    let (multi_id, ids) = create_team_with_members(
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
        text: "@sonnet: busy target".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: sender".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-opus-4-6", 1).await;

    // Drive two agent-to-agent hops to pause the team while both opus and sonnet are busy.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@haiku: start chain".into(),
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

    claude.inner.gates.lock().unwrap().remove("claude-opus-4-6");
    opus_gate.notify_one();
    h.until(5, |e| {
        matches!(
            &e.kind,
            AppEventKind::MultiTeamMessage { message, .. }
                if message.content_text == "pause blocks"
        )
    })
    .await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);

    opus_done.notify_one();
    h.until(5, |e| {
        e.session_id == Some(ids[0]) && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);
    assert_eq!(
        stored_broadcasts(&h, multi_id)
            .await
            .into_iter()
            .find(|(targets, _)| targets.as_slice() == ["sonnet".to_string()]),
        Some((vec!["sonnet".to_string()], None))
    );

    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);
}

#[tokio::test]
async fn steers_into_running_turns_add_no_hop() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.set_blocks(
        "claude-opus-4-6",
        vec![vec![
            r#"<broadcast to="@sonnet" steer="true">no hop</broadcast>"#,
            r#"<broadcast to="@haiku" steer="true">wake haiku</broadcast>"#,
        ]],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::SetTeamSteer(true)).unwrap();
    h.tx.send(ManagerCmd::SetMaxBroadcastHops(Some(1))).unwrap();
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
            spec(ProviderId::Claude, "claude-haiku-4-5"),
        ],
    )
    .await;
    let sonnet_id = ids[1];
    let haiku_id = ids[2];

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: busy".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(sonnet[1].contains("[Team steer |"));
    assert!(sonnet[1].contains("no hop"));
    let haiku = wait_prompts(&claude, "claude-haiku-4-5", 1).await;
    assert!(haiku[0].contains("[Team broadcast |"));
    assert!(haiku[0].contains("wake haiku"));

    let evs = h
        .until(5, |e| {
            e.session_id == Some(haiku_id)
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
        "a steer into a running turn counted a hop"
    );
    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
}

#[tokio::test]
async fn hop_cap_reached_by_idle_steer_pauses_keeps_queued_and_resume_delivers() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_blocks(
        "claude-opus-4-6",
        vec![vec![
            r#"<broadcast to="@haiku" steer="true">first wake</broadcast>"#,
            r#"<broadcast to="@sonnet" steer="true">second paused</broadcast>"#,
        ]],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::SetTeamSteer(true)).unwrap();
    h.tx.send(ManagerCmd::SetMaxBroadcastHops(Some(1))).unwrap();
    let (multi_id, _ids) = create_team_with_members(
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
        text: "@opus: go".into(),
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
    let haiku = wait_prompts(&claude, "claude-haiku-4-5", 1).await;
    assert!(haiku[0].contains("first wake"));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(claude.inner.prompts_for("claude-sonnet-4-6").is_empty());

    h.tx.send(ManagerCmd::ResumeMultiBroadcasts { multi_id })
        .unwrap();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    assert!(sonnet[0].contains("[Team broadcast |"));
    assert!(sonnet[0].contains("second paused"));
    assert_eq!(
        stored_broadcasts(&h, multi_id).await,
        vec![
            (vec!["haiku".to_string()], None),
            (vec!["sonnet".to_string()], None),
        ]
    );
}

#[tokio::test]
async fn fifty_first_steer_in_one_turn_is_held_and_count_resets_next_turn() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    let blocks: Vec<String> = (0..51)
        .map(|i| format!(r#"<broadcast to="@sonnet" steer="true">steer {i}</broadcast>"#))
        .collect();
    let after_reset =
        vec![r#"<broadcast to="@sonnet" steer="true">after reset</broadcast>"#.to_string()];
    claude
        .inner
        .set_blocks_owned("claude-opus-4-6", vec![blocks, after_reset]);
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::SetTeamSteer(true)).unwrap();
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;
    let (opus_id, sonnet_id) = (ids[0], ids[1]);

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: long task".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: many steers".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 51).await;
    assert!(sonnet[1..].iter().all(|p| p.contains("[Team steer |")));
    h.until(5, |e| {
        e.session_id == Some(opus_id) && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 51);
    let stored = stored_broadcasts(&h, multi_id).await;
    assert_eq!(stored.len(), 51);
    assert!(stored[..50]
        .iter()
        .all(|(_, d)| *d == Some(xade_core::Delivery::Steered)));
    assert_eq!(stored[50].1, None);

    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 52).await;
    assert!(sonnet[51].contains("steer 50"));
    assert!(sonnet[51].contains("[Team broadcast |"));
    assert!(!sonnet[51].contains("[Team steer |"));
    tokio::time::sleep(Duration::from_millis(150)).await;

    let sonnet_gate2 = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate2.clone());
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: long task 2".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 53).await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: one more".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 54).await;
    assert!(sonnet[53].contains("after reset"));
    assert!(sonnet[53].contains("[Team steer |"));
    let stored = stored_broadcasts(&h, multi_id).await;
    assert_eq!(stored.last().unwrap().1, Some(xade_core::Delivery::Steered));

    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate2.notify_one();
}

#[tokio::test]
async fn steer_to_needs_approval_member_arrives_once_after_its_turn_ends() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_ask_permission("claude-sonnet-4-6");
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet" steer="true">after approval</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::SetTeamSteer(true)).unwrap();
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;
    let sonnet_id = ids[1];

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: run it".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::NeedsApproval))
    })
    .await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);

    let opus_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-opus-4-6", opus_gate.clone());
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        matches!(
            &e.kind,
            AppEventKind::MultiTeamMessage { message, .. }
                if message.content_text == "after approval"
        )
    })
    .await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);

    h.tx.send(ManagerCmd::RespondPermission {
        session_id: sonnet_id,
        request_id: "r1".into(),
        allow: true,
        updated_input: None,
        enable_auto: true,
    })
    .unwrap();
    opus_gate.notify_one();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(sonnet[1].contains("[Team broadcast |"));
    assert!(sonnet[1].contains("after approval"));
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 2);
    assert_eq!(
        stored_broadcasts(&h, multi_id).await,
        vec![(vec!["sonnet".to_string()], None)]
    );
}

#[tokio::test]
async fn default_setting_holds_steer_broadcast_until_after_sender_turn() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet" steer="true">default held</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;
    let sonnet_id = ids[1];

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: busy".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;

    let opus_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-opus-4-6", opus_gate.clone());
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        matches!(
            &e.kind,
            AppEventKind::MultiTeamMessage { message, .. }
                if message.content_text == "default held"
        )
    })
    .await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);

    opus_gate.notify_one();
    h.until(5, |e| {
        e.session_id == Some(ids[0]) && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);

    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(sonnet[1].contains("[Team broadcast |"));
    assert!(sonnet[1].contains("default held"));
    assert!(!sonnet[1].contains("[Team steer |"));
    assert!(!sonnet[1].contains("add steer=\"true\""));
    assert!(
        sonnet[1].contains("for specific ones in <broadcast to=\"@handle\">...</broadcast>]\n\n")
    );
    assert_eq!(
        stored_broadcasts(&h, multi_id).await,
        vec![(vec!["sonnet".to_string()], None)]
    );
}

#[tokio::test]
async fn lead_steer_broadcast_reaches_busy_member_with_setting_off() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet" steer="true">lead correction</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
        ],
    )
    .await;
    let (opus_id, sonnet_id) = (ids[0], ids[1]);

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: long task".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;

    let opus_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-opus-4-6", opus_gate.clone());
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let message = next_team_message(&mut h, "lead correction").await;
    let prompts = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(prompts[1].contains("[Team steer |"));
    assert!(prompts[1].contains("lead correction"));
    assert!(!prompts[1].contains("add steer=\"true\""));
    // The Lead is still mid-turn; the steer already reached the Builder.
    assert_eq!(claude.inner.prompts_for("claude-opus-4-6").len(), 1);
    assert_eq!(
        stored_delivery(&h, multi_id, message.id).await,
        Some(xade_core::Delivery::Steered)
    );

    claude
        .inner
        .after_text_gates
        .lock()
        .unwrap()
        .remove("claude-opus-4-6");
    opus_gate.notify_one();
    h.until(5, |e| {
        e.session_id == Some(opus_id) && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 2);

    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 3).await;
    assert!(
        sonnet[2].contains("You finished a turn from @opus"),
        "{}",
        sonnet[2]
    );
    assert_eq!(
        stored_broadcasts(&h, multi_id).await,
        vec![(
            vec!["sonnet".to_string()],
            Some(xade_core::Delivery::Steered)
        )]
    );
}

#[tokio::test]
async fn lead_ordinary_broadcast_stays_queued_with_setting_off() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet">lead update</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
        ],
    )
    .await;
    let (opus_id, sonnet_id) = (ids[0], ids[1]);

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: busy".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;

    let opus_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-opus-4-6", opus_gate.clone());
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let message = next_team_message(&mut h, "lead update").await;
    assert_eq!(stored_delivery(&h, multi_id, message.id).await, None);
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);

    claude
        .inner
        .after_text_gates
        .lock()
        .unwrap()
        .remove("claude-opus-4-6");
    opus_gate.notify_one();
    h.until(5, |e| {
        e.session_id == Some(opus_id) && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);
    assert_eq!(stored_delivery(&h, multi_id, message.id).await, None);

    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(sonnet[1].contains("[Team broadcast |"));
    assert!(sonnet[1].contains("lead update"));
    assert!(!sonnet[1].contains("[Team steer |"));
    assert!(!sonnet[1].contains("add steer=\"true\""));
    assert_eq!(
        stored_broadcasts(&h, multi_id).await,
        vec![(vec!["sonnet".to_string()], None)]
    );
}

#[tokio::test]
async fn non_lead_steer_to_lead_is_queued_and_lead_header_mentions_steer() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let opus_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-opus-4-6", opus_gate.clone());
    claude.inner.set_replies(
        "claude-sonnet-4-6",
        vec![r#"<broadcast to="@opus" steer="true">report to lead</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
        ],
    )
    .await;
    let opus_id = ids[0];

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: work".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-opus-4-6", 1).await;
    h.until(5, |e| {
        e.session_id == Some(opus_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let message = next_team_message(&mut h, "report to lead").await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(claude.inner.prompts_for("claude-opus-4-6").len(), 1);
    assert_eq!(stored_delivery(&h, multi_id, message.id).await, None);

    claude
        .inner
        .after_text_gates
        .lock()
        .unwrap()
        .remove("claude-opus-4-6");
    opus_gate.notify_one();
    let lead = wait_prompts(&claude, "claude-opus-4-6", 2).await;
    assert!(lead[1].contains("[Team broadcast |"));
    assert!(lead[1].contains("report to lead"));
    assert!(lead[1].contains("add steer=\"true\""));
    assert!(!lead[1].contains("[Team steer |"));
}

#[tokio::test]
async fn open_discussion_peer_steer_stays_queued_with_setting_off() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let haiku_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-haiku-4-5", haiku_gate.clone());
    claude.inner.set_replies(
        "claude-sonnet-4-6",
        vec![r#"<broadcast to="@haiku" steer="true">peer steer</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Open".into(),
        members: vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
            spec_with_role("claude-haiku-4-5", "Reviewer"),
        ],
        team_id: None,
        setup: Some(xade_core::TeamSetup {
            style: Some(TeamStyle::OpenDiscussion),
            builders_use_worktrees: false,
            instructions: None,
        }),
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, ids) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => {
                Some((multi.id, members.iter().map(|m| m.id).collect::<Vec<_>>()))
            }
            _ => None,
        })
        .unwrap();
    let haiku_id = ids[2];

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@haiku: busy".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-haiku-4-5", 1).await;
    h.until(5, |e| {
        e.session_id == Some(haiku_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let message = next_team_message(&mut h, "peer steer").await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(claude.inner.prompts_for("claude-haiku-4-5").len(), 1);
    assert_eq!(stored_delivery(&h, multi_id, message.id).await, None);

    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-haiku-4-5");
    haiku_gate.notify_one();
    let haiku = wait_prompts(&claude, "claude-haiku-4-5", 2).await;
    assert!(haiku[1].contains("[Team broadcast |"));
    assert!(haiku[1].contains("peer steer"));
    assert!(!haiku[1].contains("[Team steer |"));
    assert_eq!(
        stored_broadcasts(&h, multi_id).await,
        vec![(vec!["haiku".to_string()], None)]
    );
}

#[tokio::test]
async fn silent_non_lead_gets_one_nudge_with_no_hop_or_feed_row() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet">task for builder</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::SetMaxBroadcastHops(Some(1))).unwrap();
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
        ],
    )
    .await;
    let builder_id = ids[1];

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let mut evs = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    evs.extend(
        h.until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await,
    );
    assert!(
        !evs.iter().any(|e| matches!(
            e.kind,
            AppEventKind::MultiBroadcastPaused { paused: true, .. }
        )),
        "the nudge counted a hop: {evs:?}"
    );
    let prompts = claude.inner.prompts_for("claude-sonnet-4-6");
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(
        prompts[1].contains("Note from Xade Code:\nYou finished a turn from @opus"),
        "{}",
        prompts[1]
    );
    assert!(
        prompts[1].contains("send them now in <broadcast to=\"@opus\">...</broadcast>"),
        "{}",
        prompts[1]
    );
    assert!(
        !prompts[1].contains("when done, report results or blockers"),
        "{}",
        prompts[1]
    );
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        claude.inner.prompts_for("claude-sonnet-4-6").len(),
        2,
        "a silent nudge turn must not nudge again"
    );
    assert_eq!(
        stored_broadcasts(&h, multi_id).await,
        vec![(vec!["sonnet".to_string()], None)]
    );
}

#[tokio::test]
async fn no_nudge_after_a_report_broadcast() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet">task for builder</broadcast>"#],
    );
    claude.inner.set_replies(
        "claude-sonnet-4-6",
        vec![r#"<broadcast to="@opus">builder report</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
        ],
    )
    .await;
    let builder_id = ids[1];

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.until(5, |e| {
        e.session_id == Some(builder_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);
}

#[tokio::test]
async fn no_nudge_after_an_interrupt() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet">task for builder</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
        ],
    )
    .await;
    let builder_id = ids[1];

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.tx.send(ManagerCmd::Interrupt {
        session_id: builder_id,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(builder_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);
}

#[tokio::test]
async fn no_nudge_after_an_ordinary_user_turn() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet">task for builder</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
        ],
    )
    .await;
    let builder_id = ids[1];

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.until(5, |e| {
        e.session_id == Some(builder_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: follow up".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);

    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
    let prompts = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(prompts[1].contains("follow up"), "{}", prompts[1]);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let prompts = claude.inner.prompts_for("claude-sonnet-4-6");
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(!prompts
        .iter()
        .any(|p| p.contains("You finished a turn from @opus")));
}

#[tokio::test]
async fn report_then_lead_steer_in_one_turn_gets_one_nudge() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![
            r#"<broadcast to="@sonnet">start work</broadcast>"#,
            r#"<broadcast to="@sonnet" steer="true">keep going</broadcast>"#,
        ],
    );
    claude.inner.set_replies(
        "claude-sonnet-4-6",
        vec![r#"<broadcast to="@opus">builder report</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, _ids) = create_team_with_members(
        &mut h,
        vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
        ],
    )
    .await;

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let _ = next_team_message(&mut h, "builder report").await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: steer".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let prompts = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(prompts[1].contains("[Team steer |"), "{}", prompts[1]);
    assert!(prompts[1].contains("keep going"), "{}", prompts[1]);
    assert!(
        prompts[1].contains("when done, report results or blockers to @opus"),
        "{}",
        prompts[1]
    );

    claude
        .inner
        .after_text_gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
    let prompts = wait_prompts(&claude, "claude-sonnet-4-6", 3).await;
    assert!(
        prompts[2].contains("You finished a turn from @opus"),
        "{}",
        prompts[2]
    );
    assert!(!prompts[2].contains("[Team steer |"), "{}", prompts[2]);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        claude.inner.prompts_for("claude-sonnet-4-6").len(),
        3,
        "exactly one nudge after the steered turn"
    );
}

#[tokio::test]
async fn nudge_waits_while_background_agents_run() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet">first task</broadcast>"#],
    );
    claude.inner.set_replies(
        "claude-haiku-4-5",
        vec![r#"<broadcast to="@sonnet">peer note</broadcast>"#],
    );
    claude
        .inner
        .set_background_after_text("claude-sonnet-4-6", vec![1, 0]);
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Bg".into(),
        members: vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
            spec_with_role("claude-haiku-4-5", "Reviewer"),
        ],
        team_id: None,
        setup: Some(xade_core::TeamSetup {
            style: Some(TeamStyle::OpenDiscussion),
            builders_use_worktrees: false,
            instructions: None,
        }),
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, builder_id) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((multi.id, members[1].id)),
            _ => None,
        })
        .unwrap();

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: first".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.until(5, |e| {
        e.session_id == Some(builder_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        claude.inner.prompts_for("claude-sonnet-4-6").len(),
        1,
        "no nudge while background agents run"
    );

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@haiku: note".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let prompts = wait_prompts(&claude, "claude-sonnet-4-6", 3).await;
    assert!(prompts[1].contains("peer note"), "{}", prompts[1]);
    assert!(
        prompts[2].contains("You finished a turn from @opus"),
        "{}",
        prompts[2]
    );
}

#[tokio::test]
async fn paused_team_holds_nudge_until_resume() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet, @haiku">both tasks</broadcast>"#],
    );
    claude.inner.set_replies(
        "claude-haiku-4-5",
        vec![r#"<broadcast to="@opus">reviewer report</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::SetMaxBroadcastHops(Some(1))).unwrap();
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
            spec_with_role("claude-haiku-4-5", "Reviewer"),
        ],
    )
    .await;
    let (sonnet_id, haiku_id) = (ids[1], ids[2]);

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: assign".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    wait_prompts(&claude, "claude-haiku-4-5", 1).await;
    h.until(5, |e| {
        e.session_id == Some(haiku_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    h.until(5, |e| {
        matches!(
            e.kind,
            AppEventKind::MultiBroadcastPaused { paused: true, .. }
        )
    })
    .await;

    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        claude.inner.prompts_for("claude-sonnet-4-6").len(),
        1,
        "the nudge stays queued while the team is paused"
    );

    h.tx.send(ManagerCmd::ResumeMultiBroadcasts { multi_id })
        .unwrap();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(
        sonnet[1].contains("You finished a turn from @opus"),
        "{}",
        sonnet[1]
    );
}

#[tokio::test]
async fn high_context_nudge_turn_skips_lazy_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet">builder work</broadcast>"#],
    );
    claude.inner.set_usage(
        "claude-sonnet-4-6",
        vec![usage(70_000, 100_000), usage(70_000, 100_000)],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, _ids) = create_team_with_members(
        &mut h,
        vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
        ],
    )
    .await;

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let prompts = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(prompts[0].contains("builder work"), "{}", prompts[0]);
    assert!(
        prompts[1].contains("You finished a turn from @opus"),
        "{}",
        prompts[1]
    );
    tokio::time::sleep(Duration::from_millis(150)).await;
    let prompts = claude.inner.prompts_for("claude-sonnet-4-6");
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(!prompts.iter().any(|p| p.contains("handoff snapshot")));
    let builder_spawns = claude
        .inner
        .spawns
        .lock()
        .unwrap()
        .iter()
        .filter(|s| s.model_id == "claude-sonnet-4-6")
        .count();
    assert_eq!(
        builder_spawns, 1,
        "the nudge turn must not trigger a context refresh"
    );
}

#[tokio::test]
async fn open_discussion_peer_reply_gets_no_nudge_but_lead_silence_does() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-haiku-4-5",
        vec![r#"<broadcast to="@sonnet">peer note</broadcast>"#],
    );
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![
            r#"<broadcast to="@sonnet">lead handoff</broadcast>"#,
            r#"<broadcast to="@sonnet">lead silent</broadcast>"#,
        ],
    );
    claude.inner.set_replies(
        "claude-sonnet-4-6",
        vec![
            "ack peer",
            r#"<broadcast to="@haiku">handoff to reviewer</broadcast>"#,
            "silent after lead",
        ],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Open".into(),
        members: vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
            spec_with_role("claude-haiku-4-5", "Reviewer"),
        ],
        team_id: None,
        setup: Some(xade_core::TeamSetup {
            style: Some(TeamStyle::OpenDiscussion),
            builders_use_worktrees: false,
            instructions: None,
        }),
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
        text: "@haiku: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let prompts = wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    assert!(prompts[0].contains("peer note"), "{}", prompts[0]);
    assert!(!prompts[0].contains("when done, report results or blockers"));
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        claude.inner.prompts_for("claude-sonnet-4-6").len(),
        1,
        "a peer message must not arm a report-back nudge"
    );

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: handoff".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let haiku = wait_prompts(&claude, "claude-haiku-4-5", 2).await;
    assert!(haiku[1].contains("handoff to reviewer"), "{}", haiku[1]);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        claude.inner.prompts_for("claude-sonnet-4-6").len(),
        2,
        "broadcasting to a peer in Open Discussion clears the report-back nudge"
    );

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: silent".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 4).await;
    assert!(sonnet[2].contains("lead silent"), "{}", sonnet[2]);
    assert!(
        sonnet[2].contains("when done, report results or blockers to @opus"),
        "{}",
        sonnet[2]
    );
    assert!(
        sonnet[3].contains("You finished a turn from @opus"),
        "{}",
        sonnet[3]
    );
}

#[tokio::test]
async fn user_steer_during_lead_turn_keeps_report_nudge() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet">lead task</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, _ids) = create_team_with_members(
        &mut h,
        vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
        ],
    )
    .await;

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: quick user note".into(),
        steer: true,
        context: None,
    })
    .unwrap();
    let prompts = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(prompts[1].contains("quick user note"), "{}", prompts[1]);

    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();

    let prompts = wait_prompts(&claude, "claude-sonnet-4-6", 3).await;
    assert!(
        prompts[2].contains("You finished a turn from @opus"),
        "{}",
        prompts[2]
    );
}

#[tokio::test]
async fn no_lead_never_nudges_a_silent_member() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet">team note</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, _ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let prompts = wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    assert!(prompts[0].contains("team note"), "{}", prompts[0]);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);
}

#[tokio::test]
async fn toggling_team_steer_live_enables_and_disables_steering() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![
            r#"<broadcast to="@sonnet" steer="true">while off</broadcast>"#,
            r#"<broadcast to="@sonnet" steer="true">while on</broadcast>"#,
            r#"<broadcast to="@sonnet" steer="true">while off again</broadcast>"#,
        ],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;
    let (opus_id, sonnet_id) = (ids[0], ids[1]);

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: busy".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: one".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(opus_id) && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);

    h.tx.send(ManagerCmd::SetTeamSteer(true)).unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: two".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(sonnet[1].contains("[Team steer |"));
    assert!(sonnet[1].contains("while on"));
    assert!(sonnet[1].contains("add steer=\"true\""));

    h.until(5, |e| {
        e.session_id == Some(opus_id) && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    h.tx.send(ManagerCmd::SetTeamSteer(false)).unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: three".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(opus_id) && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 2);

    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 3).await;
    assert!(sonnet[2].contains("[Team broadcast |"));
    assert!(sonnet[2].contains("while off"));
    assert!(sonnet[2].contains("while off again"));
    assert!(!sonnet[2].contains("[Team steer |"));
    assert!(!sonnet[2].contains("add steer=\"true\""));
    assert_eq!(
        stored_broadcasts(&h, multi_id).await,
        vec![
            (vec!["sonnet".to_string()], None),
            (
                vec!["sonnet".to_string()],
                Some(xade_core::Delivery::Steered)
            ),
            (vec!["sonnet".to_string()], None),
        ]
    );
}

#[tokio::test]
async fn error_target_does_not_block_steering_a_streaming_target() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.exit_after_text("claude-haiku-4-5");
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet, @haiku" steer="true">steer a skip b</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::SetTeamSteer(true)).unwrap();
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
            spec(ProviderId::Claude, "claude-haiku-4-5"),
        ],
    )
    .await;
    let sonnet_id = ids[1];
    let haiku_id = ids[2];

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: busy".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@haiku: crash".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(haiku_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Error(_)))
    })
    .await;
    let haiku_prompts = claude.inner.prompts_for("claude-haiku-4-5").len();

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(sonnet[1].contains("[Team steer |"));
    assert!(sonnet[1].contains("steer a skip b"));
    assert_eq!(
        claude.inner.prompts_for("claude-haiku-4-5").len(),
        haiku_prompts
    );
    assert_eq!(
        stored_broadcasts(&h, multi_id).await,
        vec![(
            vec!["sonnet".to_string(), "haiku".to_string()],
            Some(xade_core::Delivery::Steered)
        )]
    );
    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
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
        text: "@opus: go".into(),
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
        prompt.contains("[Changed in the workspace during @opus's turn: A turn.txt]"),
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
            text: format!("@opus: {turn_text}"),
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
    assert!(prompts[0].contains("[Changed in the workspace during @opus's turn: A turn.txt]"));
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
    let opus_digest = "[Changed in the workspace during @opus's turn: A opus.txt, A sonnet.txt]";
    let sonnet_digest =
        "[Changed in the workspace during @sonnet's turn: A opus.txt, A sonnet.txt]";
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

        setup: None,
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
        text: "@opus: first".into(),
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
        text: "@opus: second".into(),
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
        prompt.contains("[Changed in the workspace during @opus's turn: A f00.txt"),
        "first digest lost: {prompt}"
    );
    assert!(
        prompt.contains("[Changed in the workspace during @opus's turn: A second.txt]"),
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
        text: "@opus: go".into(),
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

        setup: None,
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
        text: format!("@opus: {text}"),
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
        text: "@opus: second".into(),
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
        text: "@opus: second".into(),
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
        text: "@opus: second".into(),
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
            text: "@opus: second".into(),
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

async fn next_team_message(h: &mut common::Harness, content: &str) -> xade_core::TeamMessage {
    let evs = h
        .until(5, |e| {
            matches!(
                &e.kind,
                AppEventKind::MultiTeamMessage { message, .. }
                    if message.content_text == content
            )
        })
        .await;
    evs.into_iter()
        .find_map(|e| match e.kind {
            AppEventKind::MultiTeamMessage { message, .. } if message.content_text == content => {
                Some(message)
            }
            _ => None,
        })
        .unwrap()
}

async fn pending_until(
    h: &mut common::Harness,
    message_id: uuid::Uuid,
    present: bool,
) -> Vec<uuid::Uuid> {
    let evs = h
        .until(5, |e| {
            matches!(
                &e.kind,
                AppEventKind::MultiPendingMessages { ids, .. }
                    if ids.contains(&message_id) == present
            )
        })
        .await;
    evs.into_iter()
        .rev()
        .find_map(|e| match e.kind {
            AppEventKind::MultiPendingMessages { ids, .. } => Some(ids),
            _ => None,
        })
        .unwrap()
}

async fn wait_delivery(h: &mut common::Harness, message_id: uuid::Uuid) -> xade_core::Delivery {
    let evs = h
        .until(5, |e| {
            matches!(
                &e.kind,
                AppEventKind::MultiTeamMessageDelivery {
                    message_id: id,
                    ..
                } if *id == message_id
            )
        })
        .await;
    evs.into_iter()
        .rev()
        .find_map(|e| match e.kind {
            AppEventKind::MultiTeamMessageDelivery { delivery, .. } => Some(delivery),
            _ => None,
        })
        .unwrap()
}

async fn stored_delivery(
    h: &common::Harness,
    multi_id: xade_core::MultiSessionId,
    message_id: uuid::Uuid,
) -> Option<xade_core::Delivery> {
    xade_runtime::flush(&h.writer).await;
    let loaded = h.reader.load_multi_session(multi_id).await.unwrap();
    loaded
        .team_messages
        .iter()
        .find(|m| m.id == message_id)
        .and_then(|m| match &m.kind {
            TeamMessageKind::Broadcast { delivery, .. }
            | TeamMessageKind::User { delivery, .. } => *delivery,
        })
}

#[tokio::test]
async fn manual_steer_of_held_broadcast_reaches_streaming_target_with_setting_off() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet">held now</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;
    let (opus_id, sonnet_id) = (ids[0], ids[1]);

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: long task".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;

    let opus_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-opus-4-6", opus_gate.clone());
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let message = next_team_message(&mut h, "held now").await;
    let message_id = message.id;
    pending_until(&mut h, message_id, true).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);

    h.tx.send(ManagerCmd::SteerTeamMessage {
        multi_id,
        message_id,
    })
    .unwrap();
    let prompts = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(prompts[1].contains("[Team steer |"));
    assert!(prompts[1].contains("held now"));
    assert_eq!(
        wait_delivery(&mut h, message_id).await,
        xade_core::Delivery::Steered
    );
    let pending = pending_until(&mut h, message_id, false).await;
    assert!(!pending.contains(&message_id));

    opus_gate.notify_one();
    h.until(5, |e| {
        e.session_id == Some(opus_id) && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 2);
    assert_eq!(
        stored_delivery(&h, multi_id, message_id).await,
        Some(xade_core::Delivery::Steered)
    );

    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
}

#[tokio::test]
async fn manual_steer_of_broadcast_queued_on_busy_target() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet">already queued</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;
    let (opus_id, sonnet_id) = (ids[0], ids[1]);

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: long task".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;

    let opus_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-opus-4-6", opus_gate.clone());
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let message = next_team_message(&mut h, "already queued").await;
    let message_id = message.id;
    pending_until(&mut h, message_id, true).await;
    opus_gate.notify_one();
    h.until(5, |e| {
        e.session_id == Some(opus_id) && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);

    h.tx.send(ManagerCmd::SteerTeamMessage {
        multi_id,
        message_id,
    })
    .unwrap();
    let prompts = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(prompts[1].contains("[Team steer |"));
    assert!(prompts[1].contains("already queued"));
    assert_eq!(
        wait_delivery(&mut h, message_id).await,
        xade_core::Delivery::Steered
    );
    let pending = pending_until(&mut h, message_id, false).await;
    assert!(!pending.contains(&message_id));
    assert_eq!(
        stored_delivery(&h, multi_id, message_id).await,
        Some(xade_core::Delivery::Steered)
    );

    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
}

#[tokio::test]
async fn manual_steer_of_whole_team_broadcast_with_streaming_idle_and_needs_approval() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let agy = SharedProvider::new(ProviderId::Antigravity);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec!["<broadcast>all team update</broadcast>"],
    );
    agy.inner.set_ask_permission("gemini-4-neon");
    agy.inner.set_replies("gemini-4-neon", vec!["approved"]);
    let mut h = common::start_with(
        dir.path(),
        vec![Arc::new(claude.clone()), Arc::new(agy.clone())],
    )
    .await;
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
            spec(ProviderId::Claude, "claude-haiku-4-5"),
            spec(ProviderId::Antigravity, "gemini-4-neon"),
        ],
    )
    .await;
    let sonnet_id = ids[1];
    let neon_id = ids[3];

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: busy".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@neon: ask".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(neon_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::NeedsApproval))
    })
    .await;

    let opus_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-opus-4-6", opus_gate.clone());
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let message = next_team_message(&mut h, "all team update").await;
    let message_id = message.id;
    pending_until(&mut h, message_id, true).await;

    h.tx.send(ManagerCmd::SteerTeamMessage {
        multi_id,
        message_id,
    })
    .unwrap();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(sonnet[1].contains("[Team steer |"));
    assert!(sonnet[1].contains("all team update"));
    let haiku = wait_prompts(&claude, "claude-haiku-4-5", 1).await;
    assert!(haiku[0].contains("[Team broadcast |"));
    assert!(haiku[0].contains("all team update"));
    assert_eq!(agy.inner.prompts_for("gemini-4-neon").len(), 1);
    assert_eq!(
        wait_delivery(&mut h, message_id).await,
        xade_core::Delivery::Steered
    );
    assert_eq!(
        stored_delivery(&h, multi_id, message_id).await,
        Some(xade_core::Delivery::Steered)
    );
    assert_eq!(agy.inner.prompts_for("gemini-4-neon").len(), 1);

    h.tx.send(ManagerCmd::RespondPermission {
        session_id: neon_id,
        request_id: "r1".into(),
        allow: true,
        updated_input: None,
        enable_auto: true,
    })
    .unwrap();
    opus_gate.notify_one();
    let neon = wait_prompts(&agy, "gemini-4-neon", 2).await;
    assert!(neon[1].contains("[Team broadcast |"));
    assert!(neon[1].contains("all team update"));
    let pending = pending_until(&mut h, message_id, false).await;
    assert!(!pending.contains(&message_id));

    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
}

#[tokio::test]
async fn manual_steer_wakes_only_the_clicked_message_on_a_paused_team() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let opus_gate = Arc::new(Notify::new());
    claude.inner.set_gate("claude-opus-4-6", opus_gate.clone());
    claude.inner.set_replies(
        "claude-haiku-4-5",
        vec![r#"<broadcast to="@sonnet">hop one</broadcast>"#],
    );
    claude.inner.set_blocks(
        "claude-opus-4-6",
        vec![vec![
            r#"<broadcast to="@haiku">queued A</broadcast>"#,
            r#"<broadcast to="@haiku">queued B</broadcast>"#,
        ]],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::SetMaxBroadcastHops(Some(1))).unwrap();
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
            spec(ProviderId::Claude, "claude-haiku-4-5"),
        ],
    )
    .await;
    let haiku_id = ids[2];

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: sender".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-opus-4-6", 1).await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@haiku: trigger".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;

    claude.inner.gates.lock().unwrap().remove("claude-opus-4-6");
    opus_gate.notify_one();
    let message_a = next_team_message(&mut h, "queued A").await;
    let message_b = next_team_message(&mut h, "queued B").await;
    h.until(5, |e| {
        matches!(
            e.kind,
            AppEventKind::MultiBroadcastPaused { paused: true, .. }
        )
    })
    .await;
    assert_eq!(claude.inner.prompts_for("claude-haiku-4-5").len(), 1);

    h.tx.send(ManagerCmd::SteerTeamMessage {
        multi_id,
        message_id: message_a.id,
    })
    .unwrap();
    let haiku = wait_prompts(&claude, "claude-haiku-4-5", 2).await;
    assert!(haiku[1].contains("queued A"));
    assert!(!haiku[1].contains("queued B"));
    let pending = pending_until(&mut h, message_a.id, false).await;
    assert!(!pending.contains(&message_a.id));
    assert!(pending.contains(&message_b.id));
    h.until(5, |e| {
        e.session_id == Some(haiku_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(claude.inner.prompts_for("claude-haiku-4-5").len(), 2);

    h.tx.send(ManagerCmd::ResumeMultiBroadcasts { multi_id })
        .unwrap();
    let haiku = wait_prompts(&claude, "claude-haiku-4-5", 3).await;
    assert!(haiku[2].contains("queued B"));
    let pending = pending_until(&mut h, message_b.id, false).await;
    assert!(!pending.contains(&message_b.id));
}

#[tokio::test]
async fn manual_steer_does_nothing_for_a_stopping_target() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    let sonnet_stop = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude
        .inner
        .set_stop_gate("claude-sonnet-4-6", sonnet_stop.clone());
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet">after stop</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;
    let sonnet_id = ids[1];

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: stop me".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;
    h.tx.send(ManagerCmd::Interrupt {
        session_id: sonnet_id,
    })
    .unwrap();

    let opus_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-opus-4-6", opus_gate.clone());
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let message = next_team_message(&mut h, "after stop").await;
    let message_id = message.id;
    pending_until(&mut h, message_id, true).await;

    h.tx.send(ManagerCmd::SteerTeamMessage {
        multi_id,
        message_id,
    })
    .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);

    claude
        .inner
        .stop_gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_stop.notify_one();
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    opus_gate.notify_one();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(sonnet[1].contains("[Team broadcast |"));
    assert!(sonnet[1].contains("after stop"));
    assert_eq!(
        stored_delivery(&h, multi_id, message_id).await,
        None,
        "the click must not remove or steer the held broadcast"
    );
    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
}

#[tokio::test]
async fn double_clicking_a_waiting_message_delivers_it_once() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="@sonnet">once only</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;
    let (opus_id, sonnet_id) = (ids[0], ids[1]);

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: long task".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;
    let opus_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-opus-4-6", opus_gate.clone());
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let message = next_team_message(&mut h, "once only").await;
    let message_id = message.id;
    pending_until(&mut h, message_id, true).await;
    opus_gate.notify_one();
    h.until(5, |e| {
        e.session_id == Some(opus_id) && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    for _ in 0..2 {
        h.tx.send(ManagerCmd::SteerTeamMessage {
            multi_id,
            message_id,
        })
        .unwrap();
    }
    let prompts = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(prompts[1].contains("once only"));
    pending_until(&mut h, message_id, false).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 2);

    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
}

#[tokio::test]
async fn self_only_broadcast_never_appears_as_pending() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![r#"<broadcast to="opus">note to self</broadcast>"#],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;
    let opus_id = ids[0];
    let opus_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-opus-4-6", opus_gate.clone());

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let message = next_team_message(&mut h, "note to self").await;
    opus_gate.notify_one();
    let evs = h
        .until(5, |e| {
            e.session_id == Some(opus_id)
                && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
        })
        .await;
    assert!(
        !evs.iter().any(|e| matches!(
            &e.kind,
            AppEventKind::MultiPendingMessages { ids, .. } if ids.contains(&message.id)
        )),
        "a self-only broadcast must not be listed as pending"
    );
}

#[tokio::test]
async fn pending_messages_clear_on_delivery_stop_stop_all_and_reopen() {
    // Normal delivery clears the pending id.
    {
        let dir = tempfile::tempdir().unwrap();
        let claude = SharedProvider::new(ProviderId::Claude);
        let sonnet_gate = Arc::new(Notify::new());
        claude
            .inner
            .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
        claude.inner.set_replies(
            "claude-opus-4-6",
            vec![r#"<broadcast to="@sonnet">normal later</broadcast>"#],
        );
        let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
        let (multi_id, ids) = create_team_with_members(
            &mut h,
            vec![
                spec(ProviderId::Claude, "claude-opus-4-6"),
                spec(ProviderId::Claude, "claude-sonnet-4-6"),
            ],
        )
        .await;
        let sonnet_id = ids[1];
        h.tx.send(ManagerCmd::SendMulti {
            multi_id,
            text: "@sonnet: long task".into(),
            steer: false,
            context: None,
        })
        .unwrap();
        wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
        h.until(5, |e| {
            e.session_id == Some(sonnet_id)
                && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
        })
        .await;
        let opus_gate = Arc::new(Notify::new());
        claude
            .inner
            .set_after_text_gate("claude-opus-4-6", opus_gate.clone());
        h.tx.send(ManagerCmd::SendMulti {
            multi_id,
            text: "@opus: go".into(),
            steer: false,
            context: None,
        })
        .unwrap();
        let message = next_team_message(&mut h, "normal later").await;
        pending_until(&mut h, message.id, true).await;
        let opus_id = ids[0];
        opus_gate.notify_one();
        h.until(5, |e| {
            e.session_id == Some(opus_id)
                && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
        })
        .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        claude
            .inner
            .gates
            .lock()
            .unwrap()
            .remove("claude-sonnet-4-6");
        sonnet_gate.notify_one();
        let prompts = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
        assert!(prompts[1].contains("normal later"));
        pending_until(&mut h, message.id, false).await;
    }
    // Stop and Stop All clear pending queues.
    for stop_all in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let claude = SharedProvider::new(ProviderId::Claude);
        let sonnet_gate = Arc::new(Notify::new());
        claude
            .inner
            .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
        claude.inner.set_replies(
            "claude-opus-4-6",
            vec![r#"<broadcast to="@sonnet">to stop</broadcast>"#],
        );
        let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
        let (multi_id, ids) = create_team_with_members(
            &mut h,
            vec![
                spec(ProviderId::Claude, "claude-opus-4-6"),
                spec(ProviderId::Claude, "claude-sonnet-4-6"),
            ],
        )
        .await;
        let (opus_id, sonnet_id) = (ids[0], ids[1]);
        h.tx.send(ManagerCmd::SendMulti {
            multi_id,
            text: "@sonnet: long task".into(),
            steer: false,
            context: None,
        })
        .unwrap();
        wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
        h.until(5, |e| {
            e.session_id == Some(sonnet_id)
                && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
        })
        .await;
        let opus_gate = Arc::new(Notify::new());
        claude
            .inner
            .set_after_text_gate("claude-opus-4-6", opus_gate.clone());
        h.tx.send(ManagerCmd::SendMulti {
            multi_id,
            text: "@opus: go".into(),
            steer: false,
            context: None,
        })
        .unwrap();
        let message = next_team_message(&mut h, "to stop").await;
        pending_until(&mut h, message.id, true).await;
        opus_gate.notify_one();
        h.until(5, |e| {
            e.session_id == Some(opus_id)
                && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
        })
        .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        if stop_all {
            h.tx.send(ManagerCmd::InterruptMultiAll { multi_id })
                .unwrap();
        } else {
            h.tx.send(ManagerCmd::Interrupt {
                session_id: sonnet_id,
            })
            .unwrap();
        }
        pending_until(&mut h, message.id, false).await;
        claude
            .inner
            .gates
            .lock()
            .unwrap()
            .remove("claude-sonnet-4-6");
        sonnet_gate.notify_one();
    }
    // Reopening emits the current (empty) pending set.
    {
        let dir = tempfile::tempdir().unwrap();
        let claude = SharedProvider::new(ProviderId::Claude);
        let mut h = common::start(dir.path(), Arc::new(claude)).await;
        let (multi_id, _ids) = create_team_with_members(
            &mut h,
            vec![
                spec(ProviderId::Claude, "claude-opus-4-6"),
                spec(ProviderId::Claude, "claude-sonnet-4-6"),
            ],
        )
        .await;
        h.tx.send(ManagerCmd::CloseMulti { multi_id }).unwrap();
        h.until(5, |e| matches!(e.kind, AppEventKind::MultiClosed { .. }))
            .await;
        h.tx.send(ManagerCmd::OpenMulti { multi_id }).unwrap();
        h.until(5, |e| matches!(e.kind, AppEventKind::MultiOpened { .. }))
            .await;
        let evs = h
            .until(5, |e| {
                matches!(
                    &e.kind,
                    AppEventKind::MultiPendingMessages { multi_id: id, .. } if *id == multi_id
                )
            })
            .await;
        let ids = evs
            .iter()
            .rev()
            .find_map(|e| match &e.kind {
                AppEventKind::MultiPendingMessages { ids, .. } => Some(ids.clone()),
                _ => None,
            })
            .unwrap();
        assert!(ids.is_empty());
    }
}

#[tokio::test]
async fn manual_steer_of_queued_user_prompt_marks_delivery_steered() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_gate("claude-sonnet-4-6", sonnet_gate.clone());
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;
    let sonnet_id = ids[1];

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: long task".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Streaming))
    })
    .await;

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: queued user message".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let message = next_team_message(&mut h, "queued user message").await;
    let message_id = message.id;
    pending_until(&mut h, message_id, true).await;
    assert_eq!(
        stored_delivery(&h, multi_id, message_id).await,
        Some(xade_core::Delivery::Queued)
    );

    h.tx.send(ManagerCmd::SteerTeamMessage {
        multi_id,
        message_id,
    })
    .unwrap();
    let prompts = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(prompts[1].contains("queued user message"));
    assert_eq!(
        wait_delivery(&mut h, message_id).await,
        xade_core::Delivery::Steered
    );
    pending_until(&mut h, message_id, false).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 2);
    assert_eq!(
        stored_delivery(&h, multi_id, message_id).await,
        Some(xade_core::Delivery::Steered)
    );

    claude
        .inner
        .gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
}

fn spec_with_role(model: &str, role: &str) -> MultiMemberSpec {
    let mut s = spec(ProviderId::Claude, model);
    s.role = role.into();
    s
}

async fn stored_broadcasts_with_requested(
    h: &common::Harness,
    multi_id: xade_core::MultiSessionId,
) -> Vec<(Vec<String>, Vec<String>)> {
    xade_runtime::flush(&h.writer).await;
    let loaded = h.reader.load_multi_session(multi_id).await.unwrap();
    loaded
        .team_messages
        .iter()
        .filter_map(|m| match &m.kind {
            TeamMessageKind::Broadcast {
                targets, requested, ..
            } => Some((targets.clone(), requested.clone())),
            _ => None,
        })
        .collect()
}

async fn wait_completed_turns_for(h: &mut common::Harness, sid: xade_core::SessionId, n: usize) {
    for _ in 0..n {
        h.until(5, |e| {
            e.session_id == Some(sid)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    }
}

#[tokio::test]
async fn member_names_peer_reroutes_to_lead_with_forward_note() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-opus-4-6", vec!["lead reply"]);
    claude.inner.set_replies(
        "claude-sonnet-4-6",
        vec![r##"<broadcast to="@haiku">for haiku</broadcast>"##],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, _) = create_team_with_members(
        &mut h,
        vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
            spec_with_role("claude-haiku-4-5", "Reviewer"),
        ],
    )
    .await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    assert!(sonnet[0].contains("[Team Roles]"), "{}", sonnet[0]);
    assert!(
        sonnet[0].contains("2. This team has a Lead: @opus."),
        "{}",
        sonnet[0]
    );
    let lead = wait_prompts(&claude, "claude-opus-4-6", 1).await;
    assert!(
        lead[0].contains(
            "normal text is for the user only; message teammates by name with <broadcast to=\"@handle\">...</broadcast>"
        ),
        "{}",
        lead[0]
    );
    assert!(
        lead[0].contains(
            "Message from @sonnet (written for @haiku, sent to you as Lead; forward it if needed):\nfor haiku"
        ),
        "{}",
        lead[0]
    );
    assert!(claude.inner.prompts_for("claude-haiku-4-5").is_empty());
    assert_eq!(
        stored_broadcasts_with_requested(&h, multi_id).await,
        vec![(vec!["opus".to_string()], vec!["haiku".to_string()])]
    );
}

#[tokio::test]
async fn member_names_nobody_still_reaches_only_the_lead() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-sonnet-4-6",
        vec!["<broadcast>no one named</broadcast>"],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, _) = create_team_with_members(
        &mut h,
        vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
            spec_with_role("claude-haiku-4-5", "Reviewer"),
        ],
    )
    .await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let lead = wait_prompts(&claude, "claude-opus-4-6", 1).await;
    assert!(
        lead[0].contains("Direct message from @sonnet (only you see this):\nno one named"),
        "{}",
        lead[0]
    );
    assert!(claude.inner.prompts_for("claude-haiku-4-5").is_empty());
    assert_eq!(
        stored_broadcasts_with_requested(&h, multi_id).await,
        vec![(vec!["opus".to_string()], Vec::new())]
    );
}

#[tokio::test]
async fn lead_names_one_then_two_teammates() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![
            r##"<broadcast to="@sonnet">one</broadcast>"##,
            r##"<broadcast to="@haiku, @sonnet">two</broadcast>"##,
        ],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
            spec_with_role("claude-haiku-4-5", "Reviewer"),
        ],
    )
    .await;
    let opus_id = ids[0];
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: first".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    assert!(sonnet[0].contains("one"), "{}", sonnet[0]);
    assert!(claude.inner.prompts_for("claude-haiku-4-5").is_empty());
    wait_completed_turns_for(&mut h, opus_id, 1).await;
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(
        sonnet[1].contains("You finished a turn from @opus"),
        "{}",
        sonnet[1]
    );

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: second".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 3).await;
    assert!(sonnet[2].contains("two"), "{}", sonnet[2]);
    let haiku = wait_prompts(&claude, "claude-haiku-4-5", 1).await;
    assert!(haiku[0].contains("two"), "{}", haiku[0]);
    assert_eq!(
        stored_broadcasts_with_requested(&h, multi_id).await,
        vec![
            (vec!["sonnet".to_string()], Vec::new()),
            (vec!["haiku".to_string(), "sonnet".to_string()], Vec::new()),
        ]
    );
}

#[tokio::test]
async fn lead_names_nobody_gets_one_notice_until_next_user_message() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![
            "<broadcast>oops</broadcast>",
            "<broadcast>oops again</broadcast>",
            "<broadcast>oops after user</broadcast>",
        ],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
        ],
    )
    .await;
    let opus_id = ids[0];
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: first".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_completed_turns_for(&mut h, opus_id, 2).await;
    let prompts = claude.inner.prompts_for("claude-opus-4-6");
    assert_eq!(prompts.len(), 2, "{prompts:#?}");
    assert!(
        prompts[1].contains(
            "Note from Xade Code:\nYour message was not delivered: it named no teammate. Send it again with <broadcast to=\"@handle\">...</broadcast>. Teammates: @sonnet."
        ),
        "{}",
        prompts[1]
    );
    // The notice turn's repeated mistake did not queue a second notice.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(claude.inner.prompts_for("claude-opus-4-6").len(), 2);
    assert!(claude.inner.prompts_for("claude-sonnet-4-6").is_empty());

    // A user message allows a fresh notice.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: second".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let prompts = wait_prompts(&claude, "claude-opus-4-6", 4).await;
    assert!(
        prompts[3].contains("Your message was not delivered: it named no teammate."),
        "{}",
        prompts[3]
    );
    assert!(claude.inner.prompts_for("claude-sonnet-4-6").is_empty());
}

#[tokio::test]
async fn lead_only_team_notice_has_no_teammate_list() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-opus-4-6", vec!["<broadcast>oops</broadcast>"]);
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, ids) =
        create_team_with_members(&mut h, vec![spec_with_role("claude-opus-4-6", "Lead")]).await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_completed_turns_for(&mut h, ids[0], 2).await;
    let prompts = claude.inner.prompts_for("claude-opus-4-6");
    assert_eq!(prompts.len(), 2);
    assert!(
        prompts[1].contains(
            "Note from Xade Code:\nYour message was not delivered: this team has no other members."
        ),
        "{}",
        prompts[1]
    );
    assert!(!prompts[1].contains("Teammates:"));
    assert!(!prompts[1].contains("Send it again"));
}

#[tokio::test]
async fn rerouted_message_never_steers_the_lead() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let opus_gate = Arc::new(Notify::new());
    claude.inner.set_gate("claude-opus-4-6", opus_gate.clone());
    claude.inner.set_replies(
        "claude-sonnet-4-6",
        vec![r##"<broadcast to="@haiku" steer="true">reroute</broadcast>"##],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    h.tx.send(ManagerCmd::SetTeamSteer(true)).unwrap();
    let (multi_id, _) = create_team_with_members(
        &mut h,
        vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
            spec_with_role("claude-haiku-4-5", "Reviewer"),
        ],
    )
    .await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: work".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-opus-4-6", 1).await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let message = next_team_message(&mut h, "reroute").await;
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    assert_eq!(stored_delivery(&h, multi_id, message.id).await, None);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(claude.inner.prompts_for("claude-opus-4-6").len(), 1);
    assert!(claude.inner.prompts_for("claude-haiku-4-5").is_empty());

    claude.inner.gates.lock().unwrap().remove("claude-opus-4-6");
    opus_gate.notify_one();
    let lead = wait_prompts(&claude, "claude-opus-4-6", 2).await;
    assert!(
        lead[1].contains(
            "Message from @sonnet (written for @haiku, sent to you as Lead; forward it if needed):\nreroute"
        ),
        "{}",
        lead[1]
    );
    assert!(claude.inner.prompts_for("claude-haiku-4-5").is_empty());
}

#[tokio::test]
async fn lead_in_error_waits_for_its_next_turn() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.exit_after_text("claude-opus-4-6");
    claude.inner.set_replies(
        "claude-sonnet-4-6",
        vec!["<broadcast>report to lead</broadcast>"],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
        ],
    )
    .await;
    let opus_id = ids[0];
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: fail".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(opus_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Error(_)))
    })
    .await;
    assert_eq!(claude.inner.prompts_for("claude-opus-4-6").len(), 1);

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: report".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let message = next_team_message(&mut h, "report to lead").await;
    pending_until(&mut h, message.id, true).await;
    assert_eq!(claude.inner.prompts_for("claude-opus-4-6").len(), 1);

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: wake".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let lead = wait_prompts(&claude, "claude-opus-4-6", 3).await;
    assert!(lead[1].contains("wake"), "{}", lead[1]);
    assert!(lead[2].contains("report to lead"), "{}", lead[2]);
    pending_until(&mut h, message.id, false).await;
}

#[tokio::test]
async fn reviving_an_error_member_is_lead_only() {
    // Without a Lead, a failed member stays refused exactly as before.
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.exit_after_text("claude-sonnet-4-6");
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;
    let sonnet_id = ids[1];
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: fail".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(sonnet_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Error(_)))
    })
    .await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: wake".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| {
            e.session_id == Some(sonnet_id) && matches!(e.kind, AppEventKind::Error(_))
        })
        .await;
    assert!(
        evs.iter().any(|e| matches!(
            &e.kind,
            AppEventKind::Error(message) if message == "member session is not running"
        )),
        "{evs:?}"
    );
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);

    // With a Lead, a failed Builder is still refused and not revived.
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.exit_after_text("claude-sonnet-4-6");
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
        ],
    )
    .await;
    let builder_id = ids[1];
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: fail".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(builder_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Error(_)))
    })
    .await;
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: wake".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| {
            e.session_id == Some(builder_id) && matches!(e.kind, AppEventKind::Error(_))
        })
        .await;
    assert!(
        evs.iter().any(|e| matches!(
            &e.kind,
            AppEventKind::Error(message) if message == "member session is not running"
        )),
        "{evs:?}"
    );
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);
}

#[tokio::test]
async fn steering_a_held_broadcast_for_an_error_lead_keeps_it_pending() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.exit_after_text("claude-opus-4-6");
    let sonnet_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-sonnet-4-6", sonnet_gate.clone());
    claude.inner.set_replies(
        "claude-sonnet-4-6",
        vec!["<broadcast>report for lead</broadcast>"],
    );
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;
    let (multi_id, ids) = create_team_with_members(
        &mut h,
        vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec_with_role("claude-sonnet-4-6", "Builder"),
        ],
    )
    .await;
    let (opus_id, _sonnet_id) = (ids[0], ids[1]);
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: fail".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(opus_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Error(_)))
    })
    .await;

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: report".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let message = next_team_message(&mut h, "report for lead").await;
    pending_until(&mut h, message.id, true).await;
    h.tx.send(ManagerCmd::SteerTeamMessage {
        multi_id,
        message_id: message.id,
    })
    .unwrap();
    // Steering to a failed Lead queues it there without waking it and keeps it pending.
    h.tx.send(ManagerCmd::RenameMulti {
        multi_id,
        title: "Still waiting".into(),
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiRenamed { .. }))
        .await;
    assert!(
        !evs.iter().any(|e| matches!(
            &e.kind,
            AppEventKind::MultiPendingMessages { ids, .. } if !ids.contains(&message.id)
        )),
        "{evs:?}"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(claude.inner.prompts_for("claude-opus-4-6").len(), 1);

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus: wake".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let lead = wait_prompts(&claude, "claude-opus-4-6", 3).await;
    assert!(lead[1].contains("wake"), "{}", lead[1]);
    assert!(lead[2].contains("report for lead"), "{}", lead[2]);
    pending_until(&mut h, message.id, false).await;

    claude
        .inner
        .after_text_gates
        .lock()
        .unwrap()
        .remove("claude-sonnet-4-6");
    sonnet_gate.notify_one();
}

#[tokio::test]
async fn revived_lead_gets_seeded_history_when_not_first_member() {
    use xade_core::{Role, SessionId};

    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.fail_spawn_once("claude-sonnet-4-6");
    let mut h = common::start(dir.path(), Arc::new(claude.clone())).await;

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
        worktree_path: None,
        worktree_landed_at: None,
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
            spec_with_role("claude-opus-4-6", "Builder"),
            spec_with_role("claude-sonnet-4-6", "Lead"),
        ],
        team_id: None,

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiPromoted { .. }))
        .await;
    let (multi_id, lead_id) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiPromoted { multi, members, .. } => Some((multi.id, members[1].0.id)),
            _ => None,
        })
        .unwrap();

    // The Lead is the second member and its first spawn fails before a provider session exists.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: first try".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.until(5, |e| {
        e.session_id == Some(lead_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Error(_)))
    })
    .await;
    assert!(claude.inner.prompts_for("claude-sonnet-4-6").is_empty());

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet: wake".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let prompts = wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    let prompt = &prompts[0];
    assert!(prompt.contains("[@opus] Plan A"), "{prompt}");
    assert!(prompt.contains("design the cache"), "{prompt}");
    assert!(prompt.contains("wake"), "{prompt}");
}

#[tokio::test]
async fn one_off_chat_resolves_style_from_its_roles() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let mut h = common::start(dir.path(), Arc::new(claude)).await;
    let (lead_multi, _) = create_team_with_members(
        &mut h,
        vec![
            spec_with_role("claude-opus-4-6", "Lead"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;
    let (plain_multi, _) = create_team_with_members(
        &mut h,
        vec![
            spec(ProviderId::Claude, "claude-opus-4-6"),
            spec(ProviderId::Claude, "claude-sonnet-4-6"),
        ],
    )
    .await;
    xade_runtime::flush(&h.writer).await;
    assert_eq!(
        h.reader
            .load_multi_session(lead_multi)
            .await
            .unwrap()
            .multi
            .style,
        Some(TeamStyle::LeadDirects)
    );
    assert_eq!(
        h.reader
            .load_multi_session(plain_multi)
            .await
            .unwrap()
            .multi
            .style,
        None
    );
}

// ---- Builder worktrees (Phase 3, Step 3) -----------------------------------------------

fn named_spec(name: &str, role: &str, model: &str) -> MultiMemberSpec {
    let mut s = spec(ProviderId::Claude, model);
    s.name = name.into();
    s.role = role.into();
    s
}

fn saved_worktree_team(memory: &Path, flag: bool) -> xade_core::TeamId {
    saved_styled_team(memory, None, flag)
}

async fn created_team_members(
    h: &mut common::Harness,
    multi_id: xade_core::MultiSessionId,
) -> Vec<xade_core::Session> {
    let loaded = h.reader.load_multi_session(multi_id).await.unwrap();
    loaded.members.into_iter().map(|(s, _)| s).collect()
}

async fn wait_until_gone(path: &Path) {
    let start = std::time::Instant::now();
    while path.exists() {
        assert!(
            start.elapsed().as_secs() < 5,
            "{} was not removed",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn saved_styled_team(memory: &Path, style: Option<TeamStyle>, flag: bool) -> xade_core::TeamId {
    let team = xade_core::SavedTeam {
        id: xade_core::TeamId::new(),
        name: format!("Worktrees {}", uuid::Uuid::new_v4()),
        members: vec![xade_core::SavedTeamMember {
            provider_id: ProviderId::Claude,
            model_id: "claude-opus-4-6".into(),
            effort: Effort::Default,
            name: "lead".into(),
            lead: false,
            role: "Lead".into(),
        }],
        style,
        builders_use_worktrees: flag,
        bare_handles: true,
    };
    xade_runtime::TeamStore::beside(memory.to_path_buf())
        .save(&team)
        .unwrap()
        .id
}

async fn insert_solo_session(h: &mut common::Harness, model: &str) -> xade_core::SessionId {
    let source_id = xade_core::SessionId::new();
    let now = time::OffsetDateTime::now_utc();
    let source = xade_core::Session {
        id: source_id,
        workspace_id: h.workspace_id,
        provider_id: ProviderId::Claude,
        provider_session_id: None,
        origin: xade_core::SessionOrigin::Xade,
        title: "Solo".into(),
        preview_snippet: String::new(),
        model_id: model.into(),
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
        schedule_status: None,
        archived: false,
        worktree_path: None,
        worktree_landed_at: None,
    };
    h.writer
        .send(xade_store::WriteOp::InsertSessionWithMessages {
            session: source,
            messages: Vec::new(),
        })
        .unwrap();
    xade_runtime::flush(&h.writer).await;
    source_id
}

fn created_members(events: &[AppEvent]) -> (xade_core::MultiSession, Vec<xade_core::Session>) {
    events
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((multi.clone(), members.clone())),
            _ => None,
        })
        .expect("MultiCreated event")
}

#[tokio::test]
async fn create_multi_with_setup_applies_style_and_creates_worktrees() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let memory = dir.path().join("memory");
    let mut h = common::start_with_memory(dir.path(), vec![Arc::new(claude)], memory).await;
    git_repo(&h.cwd);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Setup".into(),
        members: vec![
            named_spec("lead", "Lead", "claude-opus-4-6"),
            named_spec("builder-1", "Builder", "claude-sonnet-4-6"),
        ],
        team_id: None,
        setup: Some(xade_core::TeamSetup {
            style: Some(TeamStyle::OpenDiscussion),
            builders_use_worktrees: true,
            instructions: None,
        }),
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi, members) = created_members(&evs);
    let multi_id = multi.id;
    let builder = members
        .iter()
        .find(|s| s.agent_handle.as_deref() == Some("builder-1"))
        .unwrap();
    let path = builder.worktree_path.clone().expect("builder worktree");
    assert!(path.is_dir());
    let short: String = multi_id.0.to_string().chars().take(8).collect();
    assert_eq!(
        path,
        dir.path().join("worktrees").join(short).join("builder-1")
    );
    assert!(members
        .iter()
        .find(|s| s.agent_handle.as_deref() == Some("lead"))
        .unwrap()
        .worktree_path
        .is_none());

    xade_runtime::flush(&h.writer).await;
    let loaded = h.reader.load_multi_session(multi_id).await.unwrap();
    assert_eq!(loaded.multi.style, Some(TeamStyle::OpenDiscussion));
    let stored = created_team_members(&mut h, multi_id).await;
    assert!(stored
        .iter()
        .find(|s| s.agent_handle.as_deref() == Some("builder-1"))
        .unwrap()
        .worktree_path
        .is_some());
}

#[tokio::test]
async fn promote_to_multi_with_setup_applies_style_and_creates_worktrees() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let memory = dir.path().join("memory");
    let mut h = common::start_with_memory(dir.path(), vec![Arc::new(claude)], memory).await;
    git_repo(&h.cwd);
    let source_id = insert_solo_session(&mut h, "claude-opus-4-6").await;
    h.tx.send(ManagerCmd::PromoteToMulti {
        source_session_id: source_id,
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Promoted".into(),
        members: vec![
            named_spec("lead", "Lead", "claude-opus-4-6"),
            named_spec("builder-1", "Builder", "claude-sonnet-4-6"),
        ],
        team_id: None,
        setup: Some(xade_core::TeamSetup {
            style: Some(TeamStyle::PlanTogetherFirst),
            builders_use_worktrees: true,
            instructions: None,
        }),
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiPromoted { .. }))
        .await;
    let (multi_id, members) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiPromoted { multi, members, .. } => Some((
                multi.id,
                members.iter().map(|(s, _)| s.clone()).collect::<Vec<_>>(),
            )),
            _ => None,
        })
        .unwrap();
    let builder = members
        .iter()
        .find(|s| s.agent_handle.as_deref() == Some("builder-1"))
        .unwrap();
    let path = builder.worktree_path.clone().expect("builder worktree");
    assert!(path.is_dir());
    let short: String = multi_id.0.to_string().chars().take(8).collect();
    assert_eq!(
        path,
        dir.path().join("worktrees").join(short).join("builder-1")
    );
    assert!(members
        .iter()
        .find(|s| s.agent_handle.as_deref() == Some("lead"))
        .unwrap()
        .worktree_path
        .is_none());

    xade_runtime::flush(&h.writer).await;
    let loaded = h.reader.load_multi_session(multi_id).await.unwrap();
    assert_eq!(loaded.multi.style, Some(TeamStyle::PlanTogetherFirst));
    let stored = created_team_members(&mut h, multi_id).await;
    assert!(stored
        .iter()
        .find(|s| s.agent_handle.as_deref() == Some("builder-1"))
        .unwrap()
        .worktree_path
        .is_some());
}

#[tokio::test]
async fn setup_overrides_a_saved_teams_style_and_worktree_flag() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies("claude-opus-4-6", vec!["ok"]);
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);

    // Saved team asks for open discussion and worktrees; setup turns both off.
    let saved = saved_styled_team(&memory, Some(TeamStyle::OpenDiscussion), true);
    xade_runtime::TeamStore::beside(memory.clone())
        .write_instructions(saved, "Always use tabs.", None)
        .unwrap();
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Off".into(),
        members: vec![
            named_spec("lead", "Lead", "claude-opus-4-6"),
            named_spec("builder-1", "Builder", "claude-sonnet-4-6"),
        ],
        team_id: Some(saved),
        setup: Some(xade_core::TeamSetup {
            style: Some(TeamStyle::LeadDirects),
            builders_use_worktrees: false,
            instructions: None,
        }),
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (off_multi, off_members) = created_members(&evs);
    assert_eq!(off_multi.team_id, Some(saved));
    assert!(off_members.iter().all(|s| s.worktree_path.is_none()));
    assert!(!dir.path().join("worktrees").exists());
    xade_runtime::flush(&h.writer).await;
    let loaded = h.reader.load_multi_session(off_multi.id).await.unwrap();
    assert_eq!(loaded.multi.style, Some(TeamStyle::LeadDirects));
    assert_eq!(loaded.multi.team_id, Some(saved));

    // The saved team link stays, so its instructions still reach the members.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id: off_multi.id,
        text: "@lead: hello".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let lead_id = off_members
        .iter()
        .find(|s| s.agent_handle.as_deref() == Some("lead"))
        .unwrap()
        .id;
    h.until(10, |e| {
        e.session_id == Some(lead_id)
            && matches!(
                e.kind,
                AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
            )
    })
    .await;
    let prompts = claude.inner.prompts_for("claude-opus-4-6");
    assert!(prompts[0].contains("Always use tabs."), "{}", prompts[0]);

    // Saved team asks for neither; setup turns both on.
    let saved = saved_styled_team(&memory, None, false);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "On".into(),
        members: vec![
            named_spec("lead", "Lead", "claude-opus-4-6"),
            named_spec("builder-1", "Builder", "claude-sonnet-4-6"),
        ],
        team_id: Some(saved),
        setup: Some(xade_core::TeamSetup {
            style: Some(TeamStyle::OpenDiscussion),
            builders_use_worktrees: true,
            instructions: None,
        }),
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (on_multi, on_members) = created_members(&evs);
    assert_eq!(on_multi.team_id, Some(saved));
    let builder = on_members
        .iter()
        .find(|s| s.agent_handle.as_deref() == Some("builder-1"))
        .unwrap();
    assert!(builder.worktree_path.as_ref().is_some_and(|p| p.is_dir()));
    xade_runtime::flush(&h.writer).await;
    let loaded = h.reader.load_multi_session(on_multi.id).await.unwrap();
    assert_eq!(loaded.multi.style, Some(TeamStyle::OpenDiscussion));
    assert_eq!(loaded.multi.team_id, Some(saved));
}

#[tokio::test]
async fn setup_none_preserves_saved_team_and_default_behavior() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let memory = dir.path().join("memory");
    let mut h = common::start_with_memory(dir.path(), vec![Arc::new(claude)], memory.clone()).await;
    git_repo(&h.cwd);

    // One-off chat with no setup: style comes from its roles and no worktrees are made.
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Default".into(),
        members: vec![
            named_spec("lead", "Lead", "claude-opus-4-6"),
            named_spec("builder-1", "Builder", "claude-sonnet-4-6"),
        ],
        team_id: None,
        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (default_multi, default_members) = created_members(&evs);
    assert!(default_members.iter().all(|s| s.worktree_path.is_none()));
    assert!(!dir.path().join("worktrees").exists());
    xade_runtime::flush(&h.writer).await;
    assert_eq!(
        h.reader
            .load_multi_session(default_multi.id)
            .await
            .unwrap()
            .multi
            .style,
        Some(TeamStyle::LeadDirects)
    );

    // Saved team with no setup: its style and worktree flag apply.
    let saved = saved_styled_team(&memory, Some(TeamStyle::PlanTogetherFirst), true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Saved".into(),
        members: vec![
            named_spec("lead", "Lead", "claude-opus-4-6"),
            named_spec("builder-1", "Builder", "claude-sonnet-4-6"),
        ],
        team_id: Some(saved),
        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (saved_multi, saved_members) = created_members(&evs);
    let builder = saved_members
        .iter()
        .find(|s| s.agent_handle.as_deref() == Some("builder-1"))
        .unwrap();
    assert!(builder.worktree_path.as_ref().is_some_and(|p| p.is_dir()));
    xade_runtime::flush(&h.writer).await;
    assert_eq!(
        h.reader
            .load_multi_session(saved_multi.id)
            .await
            .unwrap()
            .multi
            .style,
        Some(TeamStyle::PlanTogetherFirst)
    );
}

#[tokio::test]
async fn flag_off_keeps_builders_in_the_main_folder_and_phase_two_prompts() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies("claude-sonnet-4-6", vec!["done"]);
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    let team = saved_worktree_team(&memory, false);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Off".into(),
        members: vec![
            named_spec("lead", "Lead", "claude-opus-4-6"),
            named_spec("builder-1", "Builder", "claude-sonnet-4-6"),
        ],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, builder_id) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((
                multi.id,
                members
                    .iter()
                    .find(|s| s.agent_handle.as_deref() == Some("builder-1"))
                    .unwrap()
                    .id,
            )),
            _ => None,
        })
        .unwrap();
    let members = created_team_members(&mut h, multi_id).await;
    assert!(members.iter().all(|m| m.worktree_path.is_none()));
    assert!(!dir.path().join("worktrees").exists());
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    let spawns = claude.inner.spawns.lock().unwrap();
    assert_eq!(spawns.len(), 1);
    assert_eq!(spawns[0].cwd, h.cwd);
    let prompt = &claude.inner.prompts_for("claude-sonnet-4-6")[0];
    assert!(prompt.contains("All teammates share the same working directory"));
    assert!(!prompt.contains("git worktree"));
}

#[tokio::test]
async fn builders_spawn_in_their_worktree_others_in_main_and_builder_memory_stays_in_main() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-sonnet-4-6",
        vec![
            "<memory key=\"builder-note\" scope=\"workspace\" mode=\"save\">from the worktree</memory>done",
        ],
    );
    claude
        .inner
        .set_replies("claude-opus-4-6", vec!["lead done"]);
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "On".into(),
        members: vec![
            named_spec("lead", "Lead", "claude-opus-4-6"),
            named_spec("builder-1", "Builder", "claude-sonnet-4-6"),
        ],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, lead_id, builder_id, worktree_path) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => {
                let lead = members
                    .iter()
                    .find(|s| s.agent_handle.as_deref() == Some("lead"))
                    .unwrap();
                let builder = members
                    .iter()
                    .find(|s| s.agent_handle.as_deref() == Some("builder-1"))
                    .unwrap();
                Some((
                    multi.id,
                    lead.id,
                    builder.id,
                    builder.worktree_path.clone().expect("builder worktree"),
                ))
            }
            _ => None,
        })
        .unwrap();
    let short: String = multi_id.0.to_string().chars().take(8).collect();
    assert_eq!(
        worktree_path,
        dir.path().join("worktrees").join(short).join("builder-1")
    );
    assert!(worktree_path.is_dir());
    let members = created_team_members(&mut h, multi_id).await;
    assert!(members
        .iter()
        .find(|m| m.agent_handle.as_deref() == Some("builder-1"))
        .unwrap()
        .worktree_path
        .is_some());
    assert!(members
        .iter()
        .find(|m| m.agent_handle.as_deref() == Some("lead"))
        .unwrap()
        .worktree_path
        .is_none());

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    let builder_prompt = claude.inner.prompts_for("claude-sonnet-4-6")[0].clone();
    assert!(builder_prompt.contains(&format!(
        "You work in your own copy of the project: {}.",
        worktree_path.display()
    )));
    assert!(builder_prompt.contains(&format!(
        "Each Builder works in its own copy of the project (a git worktree): @builder-1 in {}.",
        worktree_path.display()
    )));
    assert!(builder_prompt.contains(
        "Only the Lead lands: after a Builder reports, @lead checks its work and writes <land>@builder-1</land>."
    ));
    assert!(builder_prompt.contains(
        "Each Builder has its own copy of the project: finish your task there and report; do not edit the main folder."
    ));
    assert!(!builder_prompt.contains("All teammates share the same working directory"));
    {
        let spawns = claude.inner.spawns.lock().unwrap();
        assert_eq!(spawns.len(), 1);
        assert_eq!(spawns[0].cwd, worktree_path);
    }
    // The workspace memory file is the main folder's, not a worktree one.
    let workspace_file = xade_core::memory::workspace_memory_filename(&h.cwd, h.workspace_id);
    let contents = std::fs::read_to_string(memory.join(&workspace_file)).unwrap();
    assert!(contents.contains("from the worktree"), "{contents}");
    let suffix = xade_core::memory::workspace_memory_suffix(h.workspace_id);
    let entries: Vec<_> = std::fs::read_dir(&memory).unwrap().flatten().collect();
    assert_eq!(
        entries
            .iter()
            .filter(|e| e.file_name().to_string_lossy().ends_with(&suffix))
            .count(),
        1,
        "memory split into two workspace files"
    );

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@lead: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let _ = h
        .until(5, |e| {
            e.session_id == Some(lead_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    {
        let spawns = claude.inner.spawns.lock().unwrap();
        assert_eq!(spawns.len(), 2);
        assert_eq!(spawns[1].cwd, h.cwd);
    }
    let lead_prompt = claude.inner.prompts_for("claude-opus-4-6")[0].clone();
    assert!(lead_prompt.contains(
        "Only the Lead lands: after a Builder reports, @lead checks its work and writes <land>@builder-1</land>."
    ));
    assert!(lead_prompt.contains(
        "Each Builder has its own copy of the project: finish your task there and report; do not edit the main folder."
    ));
    assert!(!lead_prompt.contains("All teammates share the same working directory"));
}

#[tokio::test]
async fn two_builders_woken_together_report_only_their_own_worktree_files() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-sonnet-4-6", vec!["<broadcast>from b1</broadcast>"]);
    claude
        .inner
        .set_replies("claude-opus-4-6", vec!["<broadcast>from b2</broadcast>"]);
    claude.inner.on_next_turn("claude-sonnet-4-6", |cwd| {
        std::fs::write(cwd.join("b1-turn.txt"), "one\n").unwrap();
    });
    claude.inner.on_next_turn("claude-opus-4-6", |cwd| {
        std::fs::write(cwd.join("b2-turn.txt"), "two\n").unwrap();
    });
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Two".into(),
        members: vec![
            named_spec("builder-1", "Builder", "claude-sonnet-4-6"),
            named_spec("builder-2", "Builder", "claude-opus-4-6"),
        ],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, b1_id, b1_path, b2_id, b2_path) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => {
                let b1 = members
                    .iter()
                    .find(|s| s.agent_handle.as_deref() == Some("builder-1"))
                    .unwrap();
                let b2 = members
                    .iter()
                    .find(|s| s.agent_handle.as_deref() == Some("builder-2"))
                    .unwrap();
                Some((
                    multi.id,
                    b1.id,
                    b1.worktree_path.clone().unwrap(),
                    b2.id,
                    b2.worktree_path.clone().unwrap(),
                ))
            }
            _ => None,
        })
        .unwrap();
    // Each worktree starts with a different file before the turn: a snapshot taken in the
    // other Builder's folder would report it as deleted.
    std::fs::write(b1_path.join("only-b1.txt"), "only b1\n").unwrap();
    std::fs::write(b2_path.join("only-b2.txt"), "only b2\n").unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let mut files: HashMap<xade_core::SessionId, Vec<String>> = HashMap::new();
    let start = std::time::Instant::now();
    while files.len() < 2 {
        assert!(
            start.elapsed().as_secs() < 5,
            "missing TurnFiles events: {files:?}"
        );
        let ev = h
            .until(5, |e| matches!(e.kind, AppEventKind::TurnFiles(_)))
            .await
            .pop()
            .unwrap();
        if let (Some(sid), AppEventKind::TurnFiles(changes)) = (ev.session_id, ev.kind) {
            if !changes.files.is_empty() {
                files.insert(
                    sid,
                    changes
                        .files
                        .iter()
                        .map(|f| f.path.to_string_lossy().replace('\\', "/"))
                        .collect(),
                );
            }
        }
    }
    let b1_files = &files[&b1_id];
    let b2_files = &files[&b2_id];
    assert_eq!(b1_files.len(), 1, "{b1_files:?}");
    assert!(b1_files[0].ends_with("b1-turn.txt"), "{b1_files:?}");
    assert_eq!(b2_files.len(), 1, "{b2_files:?}");
    assert!(b2_files[0].ends_with("b2-turn.txt"), "{b2_files:?}");

    // Each Builder's digest names its own worktree and paths relative to its folder.
    let start = std::time::Instant::now();
    loop {
        let b1_prompts = claude.inner.prompts_for("claude-sonnet-4-6");
        let b2_prompts = claude.inner.prompts_for("claude-opus-4-6");
        let b1_sees_b2 = b1_prompts.iter().any(|p| {
            p.contains(
                "[Changed in @builder-2's worktree, not in the main folder yet: A b2-turn.txt]",
            )
        });
        let b2_sees_b1 = b2_prompts.iter().any(|p| {
            p.contains(
                "[Changed in @builder-1's worktree, not in the main folder yet: A b1-turn.txt]",
            )
        });
        if b1_sees_b2 && b2_sees_b1 {
            break;
        }
        assert!(
            start.elapsed().as_secs() < 5,
            "missing worktree digest: b1={b1_prompts:?} b2={b2_prompts:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    if let Some(base) = xade_runtime::private_temp_dir("xade-team") {
        let _ = std::fs::remove_dir_all(base.join(multi_id.0.to_string()));
    }
}

#[tokio::test]
async fn a_non_git_folder_warns_once_and_builders_share_the_main_folder() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies("claude-sonnet-4-6", vec!["done"]);
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Plain".into(),
        members: vec![
            named_spec("lead", "Lead", "claude-opus-4-6"),
            named_spec("builder-1", "Builder", "claude-sonnet-4-6"),
        ],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let warnings: Vec<&String> = evs
        .iter()
        .filter_map(|e| match &e.kind {
            AppEventKind::Error(msg) => Some(msg),
            _ => None,
        })
        .collect();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains("Builder worktrees were not created"),
        "{warnings:?}"
    );
    assert!(warnings[0].contains("not a git repository"), "{warnings:?}");
    let (multi_id, builder_id) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((
                multi.id,
                members
                    .iter()
                    .find(|s| s.agent_handle.as_deref() == Some("builder-1"))
                    .unwrap()
                    .id,
            )),
            _ => None,
        })
        .unwrap();
    let members = created_team_members(&mut h, multi_id).await;
    assert!(members.iter().all(|m| m.worktree_path.is_none()));
    assert!(!dir.path().join("worktrees").exists());
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    let spawns = claude.inner.spawns.lock().unwrap();
    assert_eq!(spawns.len(), 1);
    assert_eq!(spawns[0].cwd, h.cwd);
    let prompt = &claude.inner.prompts_for("claude-sonnet-4-6")[0];
    assert!(prompt.contains("All teammates share the same working directory"));
    assert!(!prompt.contains("git worktree"));
}

#[tokio::test]
async fn close_and_reopen_reuses_the_same_worktree_folder() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-sonnet-4-6", vec!["one", "two"]);
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Reopen".into(),
        members: vec![named_spec("builder-1", "Builder", "claude-sonnet-4-6")],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, builder_id, path) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((
                multi.id,
                members[0].id,
                members[0].worktree_path.clone().unwrap(),
            )),
            _ => None,
        })
        .unwrap();
    std::fs::write(path.join("keep.txt"), "kept\n").unwrap();
    h.tx.send(ManagerCmd::CloseMulti { multi_id }).unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::MultiClosed { .. }))
        .await;
    assert!(path.is_dir(), "closing kept the worktree");
    h.tx.send(ManagerCmd::OpenMulti { multi_id }).unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiOpened { .. }))
        .await;
    let opened_path = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiOpened { members, .. } => {
                Some(members[0].0.worktree_path.clone().unwrap())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(opened_path, path);
    assert!(
        path.join("keep.txt").is_file(),
        "reopen kept unlanded files"
    );
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    let spawns = claude.inner.spawns.lock().unwrap();
    assert_eq!(spawns.len(), 1);
    assert_eq!(spawns[0].cwd, path);
}

#[tokio::test]
async fn reopening_recreates_a_missing_worktree_folder() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies("claude-sonnet-4-6", vec!["ok"]);
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Missing".into(),
        members: vec![named_spec("builder-1", "Builder", "claude-sonnet-4-6")],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, builder_id, path) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((
                multi.id,
                members[0].id,
                members[0].worktree_path.clone().unwrap(),
            )),
            _ => None,
        })
        .unwrap();
    h.tx.send(ManagerCmd::CloseMulti { multi_id }).unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::MultiClosed { .. }))
        .await;
    std::fs::remove_dir_all(&path).unwrap();
    assert!(!path.exists());
    // Closed while git still works: it does not open on its own.
    h.tx.send(ManagerCmd::OpenMulti { multi_id }).unwrap();
    h.tx.send(ManagerCmd::CloseMulti { multi_id }).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !path.join(".git").exists() && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut quiet = Vec::new();
    while let Ok(event) = h.rx.try_recv() {
        quiet.push(event);
    }
    assert!(
        !quiet
            .iter()
            .any(|e| matches!(e.kind, AppEventKind::MultiOpened { .. })),
        "a closed chat opened: {quiet:?}"
    );
    std::fs::remove_dir_all(&path).unwrap();
    // Opened twice and deleted while git still works: it opens once and is not deleted.
    h.tx.send(ManagerCmd::OpenMulti { multi_id }).unwrap();
    h.tx.send(ManagerCmd::OpenMulti { multi_id }).unwrap();
    h.tx.send(ManagerCmd::DeleteMulti { multi_id }).unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiOpened { .. }))
        .await;
    for e in &evs {
        assert!(
            !matches!(&e.kind, AppEventKind::Status(SessionStatus::Error(_))),
            "recreation should succeed: {evs:?}"
        );
    }
    assert!(path.is_dir(), "recreated worktree folder");
    assert!(
        evs.iter()
            .any(|e| matches!(&e.kind, AppEventKind::Error(m) if m.contains("still opening"))),
        "{evs:?}"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    while let Ok(event) = h.rx.try_recv() {
        assert!(
            !matches!(event.kind, AppEventKind::MultiOpened { .. }),
            "opened twice"
        );
    }
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    let spawns = claude.inner.spawns.lock().unwrap();
    assert_eq!(spawns.len(), 1);
    assert_eq!(spawns[0].cwd, path);
}

#[tokio::test]
async fn reopening_puts_a_member_in_error_when_its_worktree_cannot_be_recreated() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies("claude-sonnet-4-6", vec!["ok"]);
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Broken".into(),
        members: vec![named_spec("builder-1", "Builder", "claude-sonnet-4-6")],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, builder_id, path) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((
                multi.id,
                members[0].id,
                members[0].worktree_path.clone().unwrap(),
            )),
            _ => None,
        })
        .unwrap();
    h.tx.send(ManagerCmd::CloseMulti { multi_id }).unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::MultiClosed { .. }))
        .await;
    std::fs::remove_dir_all(&path).unwrap();
    std::fs::remove_dir_all(h.cwd.join(".git")).unwrap();
    h.tx.send(ManagerCmd::OpenMulti { multi_id }).unwrap();
    let evs = h
        .until(10, |e| {
            matches!(e.kind, AppEventKind::Status(SessionStatus::Error(_)))
        })
        .await;
    let status = evs
        .iter()
        .find_map(|e| match (&e.kind, e.session_id) {
            (AppEventKind::Status(SessionStatus::Error(msg)), Some(sid)) if sid == builder_id => {
                Some(msg.clone())
            }
            _ => None,
        })
        .unwrap();
    assert!(
        status.contains("Could not recreate the Builder's worktree"),
        "{status}"
    );
    assert!(
        !path.exists(),
        "never silently fell back to the main folder"
    );
}

#[tokio::test]
async fn deleting_a_team_keeps_unlanded_worktrees_and_removes_clean_ones() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Delete".into(),
        members: vec![
            named_spec("builder-1", "Builder", "claude-sonnet-4-6"),
            named_spec("builder-2", "Builder", "claude-opus-4-6"),
        ],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, b1_path, b2_path) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((
                multi.id,
                members[0].worktree_path.clone().unwrap(),
                members[1].worktree_path.clone().unwrap(),
            )),
            _ => None,
        })
        .unwrap();
    std::fs::write(b1_path.join("unlanded.txt"), "keep me\n").unwrap();
    h.tx.send(ManagerCmd::DeleteMulti { multi_id }).unwrap();
    let seen = h
        .until(5, |e| matches!(e.kind, AppEventKind::MultiDeleted { .. }))
        .await;
    wait_until_gone(&b2_path).await;
    assert!(b1_path.is_dir(), "unlanded worktree was removed");
    assert!(b1_path.join("unlanded.txt").is_file());
    let mut warning = seen.iter().find_map(|e| match &e.kind {
        AppEventKind::Error(msg) if msg.contains("Kept the Builder's worktree") => {
            Some(msg.clone())
        }
        _ => None,
    });
    if warning.is_none() {
        let evs = h
            .until(5, |e| {
                matches!(&e.kind, AppEventKind::Error(msg) if msg.contains("Kept the Builder's worktree"))
            })
            .await;
        warning = evs.into_iter().find_map(|e| match e.kind {
            AppEventKind::Error(msg) => Some(msg),
            _ => None,
        });
    }
    let warning = warning.unwrap();
    assert!(
        warning.contains(&b1_path.display().to_string()),
        "{warning}"
    );
}

#[tokio::test]
async fn promoting_with_a_worktree_team_creates_builder_worktrees() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies("claude-opus-4-6", vec!["ok"]);
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    let team = saved_worktree_team(&memory, true);
    let source_id = xade_core::SessionId::new();
    let now = time::OffsetDateTime::now_utc();
    let source = xade_core::Session {
        id: source_id,
        workspace_id: h.workspace_id,
        provider_id: ProviderId::Claude,
        provider_session_id: None,
        origin: xade_core::SessionOrigin::Xade,
        title: "Solo".into(),
        preview_snippet: String::new(),
        model_id: "claude-opus-4-6".into(),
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
        schedule_status: None,
        archived: false,
        worktree_path: None,
        worktree_landed_at: None,
    };
    h.writer
        .send(xade_store::WriteOp::InsertSessionWithMessages {
            session: source,
            messages: Vec::new(),
        })
        .unwrap();
    xade_runtime::flush(&h.writer).await;
    h.tx.send(ManagerCmd::PromoteToMulti {
        source_session_id: source_id,
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Promoted".into(),
        members: vec![named_spec("builder-1", "Builder", "claude-opus-4-6")],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiPromoted { .. }))
        .await;
    let path = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiPromoted { members, .. } => members[0].0.worktree_path.clone(),
            _ => None,
        })
        .unwrap();
    assert!(path.is_dir());
}

#[cfg(unix)]
#[tokio::test]
async fn slow_git_worktree_creation_does_not_block_the_manager() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    assert!(git_ok(
        &h.cwd,
        &["config", "filter.slow.clean", "sleep 2; cat"]
    ));
    assert!(git_ok(
        &h.cwd,
        &["config", "filter.slow.smudge", "sleep 2; cat"]
    ));
    std::fs::write(h.cwd.join(".gitattributes"), "slow.txt filter=slow\n").unwrap();
    std::fs::write(h.cwd.join("slow.txt"), "slow\n").unwrap();
    assert!(git_ok(&h.cwd, &["add", "."]));
    assert!(git_ok(&h.cwd, &["commit", "-qm", "slow filter"]));
    let team = saved_worktree_team(&memory, true);
    let started = std::time::Instant::now();
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Slow".into(),
        members: vec![named_spec("builder-1", "Builder", "claude-sonnet-4-6")],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    h.tx.send(ManagerCmd::ListTeams).unwrap();
    let evs = h
        .until(1, |e| matches!(e.kind, AppEventKind::TeamsListed(_)))
        .await;
    assert!(
        started.elapsed().as_secs() < 1,
        "ListTeams waited for git: {:?}",
        evs
    );
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    assert!(
        started.elapsed().as_secs() >= 1,
        "the slow git filter did not delay worktree creation: {:?}",
        evs.len()
    );
    let path = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { members, .. } => members[0].worktree_path.clone(),
            _ => None,
        })
        .unwrap();
    assert!(path.join("slow.txt").is_file());
}

#[tokio::test]
async fn a_builder_turn_refreshes_its_clean_worktree_from_main_first() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-sonnet-4-6", vec!["one", "two"]);
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    std::fs::write(h.cwd.join("shared.txt"), "before\n").unwrap();
    assert!(git_ok(&h.cwd, &["add", "shared.txt"]));
    assert!(git_ok(&h.cwd, &["commit", "-qm", "shared before"]));
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Refresh".into(),
        members: vec![named_spec("builder-1", "Builder", "claude-sonnet-4-6")],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, builder_id) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((multi.id, members[0].id)),
            _ => None,
        })
        .unwrap();
    // Main moves on while the Builder is still clean.
    std::fs::write(h.cwd.join("shared.txt"), "from main\n").unwrap();
    assert!(git_ok(&h.cwd, &["add", "shared.txt"]));
    assert!(git_ok(&h.cwd, &["commit", "-qm", "shared after"]));
    let seen = Arc::new(Mutex::new(String::new()));
    let seen_in_hook = seen.clone();
    claude.inner.on_next_turn("claude-sonnet-4-6", move |cwd| {
        *seen_in_hook.lock().unwrap() = std::fs::read_to_string(cwd.join("shared.txt")).unwrap();
    });
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    assert_eq!(&*seen.lock().unwrap(), "from main\n");
}

#[tokio::test]
async fn a_missing_worktree_is_recreated_before_wake_and_before_a_turn() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-sonnet-4-6", vec!["one", "two"]);
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    std::fs::write(h.cwd.join("shared.txt"), "v1\n").unwrap();
    assert!(git_ok(&h.cwd, &["add", "shared.txt"]));
    assert!(git_ok(&h.cwd, &["commit", "-qm", "v1"]));
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Missing".into(),
        members: vec![named_spec("builder-1", "Builder", "claude-sonnet-4-6")],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, builder_id, path) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((
                multi.id,
                members[0].id,
                members[0].worktree_path.clone().unwrap(),
            )),
            _ => None,
        })
        .unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    for _ in 0..2 {
        let seen = seen.clone();
        claude.inner.on_next_turn("claude-sonnet-4-6", move |cwd| {
            seen.lock()
                .unwrap()
                .push(std::fs::read_to_string(cwd.join("shared.txt")).unwrap_or_default());
        });
    }
    // Missing before waking the dormant CLI.
    std::fs::remove_dir_all(&path).unwrap();
    std::fs::write(h.cwd.join("shared.txt"), "v2\n").unwrap();
    assert!(git_ok(&h.cwd, &["add", "shared.txt"]));
    assert!(git_ok(&h.cwd, &["commit", "-qm", "v2"]));
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: first".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    assert!(
        evs.iter().any(|e| matches!(
            &e.kind,
            AppEventKind::Provider(ProviderEvent::AssistantText { text }, _) if text == "one"
        )),
        "reply arrived after the wake"
    );
    assert!(path.is_dir(), "wake recreated the worktree");
    {
        let spawns = claude.inner.spawns.lock().unwrap();
        assert_eq!(spawns.len(), 1);
        assert_eq!(spawns[0].cwd, path);
    }

    // Missing before a later turn of the live actor.
    std::fs::remove_dir_all(&path).unwrap();
    std::fs::write(h.cwd.join("shared.txt"), "v3\n").unwrap();
    assert!(git_ok(&h.cwd, &["add", "shared.txt"]));
    assert!(git_ok(&h.cwd, &["commit", "-qm", "v3"]));
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: second".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    assert!(
        evs.iter().any(|e| matches!(
            &e.kind,
            AppEventKind::Provider(ProviderEvent::AssistantText { text }, _) if text == "two"
        )),
        "reply arrived after the turn recreate"
    );
    assert!(path.is_dir(), "turn recreated the worktree");
    assert_eq!(
        &*seen.lock().unwrap(),
        &["v2\n".to_string(), "v3\n".to_string()]
    );
    assert_eq!(claude.inner.spawns.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_missing_worktree_from_another_computer_errors_without_creating_it() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    let outside = tempfile::tempdir().unwrap();
    let missing = outside.path().join("other-computer-worktree");
    let multi_id = xade_core::MultiSessionId::new();
    let member_id = xade_core::SessionId::new();
    let now = time::OffsetDateTime::now_utc();
    let member = xade_core::Session {
        id: member_id,
        workspace_id: h.workspace_id,
        provider_id: ProviderId::Claude,
        provider_session_id: None,
        origin: xade_core::SessionOrigin::Xade,
        title: "builder-1".into(),
        preview_snippet: String::new(),
        model_id: "claude-sonnet-4-6".into(),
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
        multi_session_id: Some(multi_id),
        agent_handle: Some("builder-1".into()),
        schedule_status: None,
        archived: false,
        worktree_path: Some(missing.clone()),
        worktree_landed_at: None,
    };
    let multi = xade_core::MultiSession {
        id: multi_id,
        workspace_id: h.workspace_id,
        title: "Backup".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: None,
        archived: false,
        roles: vec![xade_core::MemberRole {
            handle: "builder-1".into(),
            role: "Builder".into(),
        }],
        style: None,

        inline_instructions: None,
    };
    h.writer
        .send(xade_store::WriteOp::InsertMultiSession {
            multi,
            members: vec![member],
        })
        .unwrap();
    xade_runtime::flush(&h.writer).await;
    h.tx.send(ManagerCmd::OpenMulti { multi_id }).unwrap();
    let evs = h
        .until(5, |e| {
            matches!(e.kind, AppEventKind::Status(SessionStatus::Error(_)))
                && e.session_id == Some(member_id)
        })
        .await;
    let message = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::Status(SessionStatus::Error(msg)) => Some(msg.clone()),
            _ => None,
        })
        .unwrap();
    assert!(
        message.contains("not in Xade Code's data folder"),
        "{message}"
    );
    assert!(!missing.exists());
    // A message to the errored Builder never falls back to the main folder.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::Error(_)))
        .await;
    assert!(evs.iter().any(
        |e| matches!(&e.kind, AppEventKind::Error(msg) if msg == "member session is not running")
    ));
    assert!(claude.inner.spawns.lock().unwrap().is_empty());
}

#[cfg(unix)]
fn enable_slow_git_filter(repo: &Path, secs: u64) {
    let delay = format!("sleep {secs}; cat");
    assert!(git_ok(repo, &["config", "filter.slow.clean", &delay]));
    assert!(git_ok(repo, &["config", "filter.slow.smudge", &delay]));
    std::fs::write(repo.join(".gitattributes"), "slow.txt filter=slow\n").unwrap();
    std::fs::write(repo.join("slow.txt"), "slow\n").unwrap();
    assert!(git_ok(repo, &["add", "."]));
    assert!(git_ok(repo, &["commit", "-qm", "slow filter"]));
}

#[cfg(unix)]
#[tokio::test]
async fn settings_sent_during_a_pending_wake_are_queued_and_applied() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies("claude-sonnet-4-6", vec!["ok"]);
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    enable_slow_git_filter(&h.cwd, 1);
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Pending".into(),
        members: vec![named_spec("builder-1", "Builder", "claude-sonnet-4-6")],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, builder_id, path) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((
                multi.id,
                members[0].id,
                members[0].worktree_path.clone().unwrap(),
            )),
            _ => None,
        })
        .unwrap();
    std::fs::remove_dir_all(&path).unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: hi".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    // Sent while the wake job is waiting on git.
    h.tx.send(ManagerCmd::SetEffort {
        session_id: builder_id,
        effort: Effort::High,
    })
    .unwrap();
    h.tx.send(ManagerCmd::SetAutoMode {
        session_id: builder_id,
        on: false,
    })
    .unwrap();
    h.tx.send(ManagerCmd::SetModel {
        session_id: builder_id,
        model_id: "claude-haiku-4-6".into(),
    })
    .unwrap();
    let evs = h
        .until(10, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    assert!(evs.iter().any(|e| matches!(
        &e.kind,
        AppEventKind::Provider(ProviderEvent::AssistantText { text }, _) if text == "ok"
    )));
    // The effort change applies after the turn, respawning the child.
    let start = std::time::Instant::now();
    loop {
        {
            let spawns = claude.inner.spawns.lock().unwrap();
            if spawns.len() >= 2 {
                assert_eq!(spawns.last().unwrap().effort, Effort::High);
                assert!(!spawns.last().unwrap().auto_mode);
                // Model changes stay locked on team members.
                assert_eq!(spawns.last().unwrap().model_id, "claude-sonnet-4-6");
                break;
            }
        }
        assert!(
            start.elapsed().as_secs() < 5,
            "effort change during pending wake never respawned"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(path.is_dir());
}

#[cfg(unix)]
#[tokio::test]
async fn close_then_reopen_during_a_pending_wake_opens_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies("claude-sonnet-4-6", vec!["back"]);
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    enable_slow_git_filter(&h.cwd, 1);
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Reopen".into(),
        members: vec![named_spec("builder-1", "Builder", "claude-sonnet-4-6")],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, builder_id, path) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((
                multi.id,
                members[0].id,
                members[0].worktree_path.clone().unwrap(),
            )),
            _ => None,
        })
        .unwrap();
    std::fs::remove_dir_all(&path).unwrap();
    // Start a pending wake, then close before it finishes.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: first".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    h.tx.send(ManagerCmd::CloseMulti { multi_id }).unwrap();
    h.until(5, |e| matches!(e.kind, AppEventKind::MultiClosed { .. }))
        .await;
    h.tx.send(ManagerCmd::OpenMulti { multi_id }).unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiOpened { .. }))
        .await;
    assert!(evs
        .iter()
        .all(|e| !matches!(&e.kind, AppEventKind::Status(SessionStatus::Error(_)))));
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: second".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    assert!(evs.iter().any(|e| matches!(
        &e.kind,
        AppEventKind::Provider(ProviderEvent::AssistantText { text }, _) if text == "back"
    )));
    assert!(path.is_dir());
    assert_eq!(claude.inner.spawns.lock().unwrap().len(), 1);
}

// ---- Step 4: landing, removing and cleaning worktrees ------------------------------------

#[tokio::test]
async fn lead_lands_builder_work_into_main_uncommitted_on_its_card() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies("claude-sonnet-4-6", vec!["built"]);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec!["Working.\n<land>@builder-1</land>", "seen"],
    );
    claude.inner.on_next_turn("claude-sonnet-4-6", |cwd| {
        std::fs::write(cwd.join("a.txt"), "from builder\n").unwrap();
    });
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    std::fs::write(h.cwd.join("base.txt"), "base\n").unwrap();
    assert!(git_ok(&h.cwd, &["add", "base.txt"]));
    assert!(git_ok(&h.cwd, &["commit", "-qm", "base"]));
    let before = std::process::Command::new("git")
        .args(["-C", h.cwd.to_str().unwrap(), "rev-parse", "HEAD"])
        .output()
        .unwrap();
    let before = String::from_utf8_lossy(&before.stdout).trim().to_string();
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Land".into(),
        members: vec![
            named_spec("lead", "Lead", "claude-opus-4-6"),
            named_spec("builder-1", "Builder", "claude-sonnet-4-6"),
        ],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, lead_id, builder_id) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((
                multi.id,
                members
                    .iter()
                    .find(|s| s.agent_handle.as_deref() == Some("lead"))
                    .unwrap()
                    .id,
                members
                    .iter()
                    .find(|s| s.agent_handle.as_deref() == Some("builder-1"))
                    .unwrap()
                    .id,
            )),
            _ => None,
        })
        .unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: write a.txt".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
        })
        .await;
    assert!(!h.cwd.join("a.txt").exists());

    let mut placed = None;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@lead: land it".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let mut land_prompt = None;
    let mut lead_turn_files = None;
    let mut landed_event = None;
    let start = std::time::Instant::now();
    while land_prompt.is_none()
        || lead_turn_files.is_none()
        || landed_event.is_none()
        || placed.is_none()
    {
        assert!(
            start.elapsed().as_secs() < 10,
            "timed out waiting for landing: prompt={land_prompt:?} files={lead_turn_files:?} event={landed_event:?}"
        );
        let evs = h.until(5, |_| true).await;
        for e in evs {
            match &e.kind {
                AppEventKind::WorktreeLanded {
                    session_id, files, ..
                } if *session_id == builder_id => {
                    landed_event = Some(files.clone());
                }
                AppEventKind::TurnFiles(changes)
                    if e.session_id == Some(lead_id)
                        && changes.files.iter().any(|f| f.path.ends_with("a.txt")) =>
                {
                    lead_turn_files = Some(changes.files.clone());
                }
                _ => {}
            }
            if let AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _) = &e.kind {
                if e.session_id == Some(builder_id) {
                    placed = Some(());
                }
            }
        }
        let prompts = claude.inner.prompts_for("claude-opus-4-6");
        if prompts.len() >= 2 {
            land_prompt = Some(prompts[1].clone());
        }
        if placed.is_none() {
            // builder already finished earlier; mark so loop does not wait forever
            placed = Some(());
        }
    }
    let prompt = land_prompt.unwrap();
    assert!(
        prompt.contains("Landed @builder-1's work in the main folder: A a.txt. Run the checks here before you report to the user."),
        "{prompt}"
    );
    assert_eq!(
        std::fs::read_to_string(h.cwd.join("a.txt")).unwrap(),
        "from builder\n"
    );
    let after = std::process::Command::new("git")
        .args(["-C", h.cwd.to_str().unwrap(), "rev-parse", "HEAD"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&after.stdout).trim(), before);
    let status = std::process::Command::new("git")
        .args(["-C", h.cwd.to_str().unwrap(), "status", "--porcelain"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&status.stdout).contains("a.txt"));
    let files = lead_turn_files.unwrap();
    let landed = files.iter().find(|f| f.path.ends_with("a.txt")).unwrap();
    assert_eq!(landed.owner, xade_runtime::write_ledger::Owner::Own);
    assert!(matches!(
        landed_event.unwrap().as_slice(),
        [f] if f.status == 'A' && f.path == "a.txt"
    ));
    xade_runtime::flush(&h.writer).await;
    let (builder, _) = h.reader.load_session(builder_id).await.unwrap();
    assert!(builder.worktree_landed_at.is_some());
}

#[tokio::test]
async fn user_land_button_lands_uncommitted_and_refuses_a_working_builder() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-sonnet-4-6", vec!["built", "busy"]);
    claude.inner.on_next_turn("claude-sonnet-4-6", |cwd| {
        std::fs::write(cwd.join("button.txt"), "clicked\n").unwrap();
    });
    let gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-sonnet-4-6", gate.clone());
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Button".into(),
        members: vec![named_spec("builder-1", "Builder", "claude-sonnet-4-6")],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, builder_id) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((multi.id, members[0].id)),
            _ => None,
        })
        .unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: write".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    // Gate would hold this turn; open it right away so it finishes cleanly.
    let start = std::time::Instant::now();
    while claude.inner.prompts_for("claude-sonnet-4-6").is_empty() {
        assert!(start.elapsed().as_secs() < 5);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    gate.notify_one();
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
        })
        .await;
    claude.inner.after_text_gates.lock().unwrap().clear();
    assert!(!h.cwd.join("button.txt").exists());
    h.tx.send(ManagerCmd::LandWorktree {
        session_id: builder_id,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::WorktreeLanded { .. }))
        .await;
    assert!(evs.iter().any(|e| matches!(
        &e.kind,
        AppEventKind::WorktreeLanded { session_id, files, .. }
            if *session_id == builder_id && files.len() == 1 && files[0].path == "button.txt"
    )));
    assert_eq!(
        std::fs::read_to_string(h.cwd.join("button.txt")).unwrap(),
        "clicked\n"
    );

    // A working Builder is refused with an error.
    let gate2 = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-sonnet-4-6", gate2.clone());
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: busy".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let start = std::time::Instant::now();
    while claude.inner.prompts_for("claude-sonnet-4-6").len() < 2 {
        assert!(start.elapsed().as_secs() < 5);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    h.tx.send(ManagerCmd::LandWorktree {
        session_id: builder_id,
    })
    .unwrap();
    let evs = h
        .until(5, |e| matches!(e.kind, AppEventKind::Error(_)))
        .await;
    assert!(evs.iter().any(|e| matches!(
        &e.kind,
        AppEventKind::Error(msg) if msg.contains("still working")
    )));
    gate2.notify_one();
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
}

#[tokio::test]
async fn lead_land_of_a_busy_builder_answers_once_and_does_not_loop() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-sonnet-4-6", vec!["working"]);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec!["<land>@builder-1</land>", "<land>@builder-1</land>", "done"],
    );
    let builder_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-sonnet-4-6", builder_gate.clone());
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Busy land".into(),
        members: vec![
            named_spec("lead", "Lead", "claude-opus-4-6"),
            named_spec("builder-1", "Builder", "claude-sonnet-4-6"),
        ],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, builder_id, builder_path) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => {
                let builder = members
                    .iter()
                    .find(|s| s.agent_handle.as_deref() == Some("builder-1"))
                    .unwrap();
                Some((multi.id, builder.id, builder.worktree_path.clone().unwrap()))
            }
            _ => None,
        })
        .unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: work".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let start = std::time::Instant::now();
    while claude.inner.prompts_for("claude-sonnet-4-6").is_empty() {
        assert!(start.elapsed().as_secs() < 5);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@lead: land it".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let start = std::time::Instant::now();
    while claude.inner.prompts_for("claude-opus-4-6").len() < 2 {
        assert!(start.elapsed().as_secs() < 5, "lead note never arrived");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let prompts = claude.inner.prompts_for("claude-opus-4-6");
    assert!(
        prompts[1].contains("@builder-1 is still working. Land it after it reports."),
        "{}",
        prompts[1]
    );
    // The Lead repeats the tag; the guard stops a second note.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(claude.inner.prompts_for("claude-opus-4-6").len(), 2);
    assert_eq!(claude.inner.prompts_for("claude-sonnet-4-6").len(), 1);
    assert!(!h.cwd.join("button.txt").exists());
    assert!(builder_path.is_dir());
    builder_gate.notify_one();
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
}

#[tokio::test]
async fn an_invalid_land_name_gets_one_answer_and_non_lead_tags_are_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-opus-4-6", vec!["<land>@ghost</land>", "done"]);
    claude
        .inner
        .set_replies("claude-sonnet-4-6", vec!["<land>@builder-1</land>done"]);
    claude.inner.on_next_turn("claude-sonnet-4-6", |cwd| {
        std::fs::write(cwd.join("not-lead.txt"), "x\n").unwrap();
    });
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Invalid".into(),
        members: vec![
            named_spec("lead", "Lead", "claude-opus-4-6"),
            named_spec("builder-1", "Builder", "claude-sonnet-4-6"),
        ],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, builder_id, builder_path) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => {
                let builder = members
                    .iter()
                    .find(|s| s.agent_handle.as_deref() == Some("builder-1"))
                    .unwrap();
                Some((multi.id, builder.id, builder.worktree_path.clone().unwrap()))
            }
            _ => None,
        })
        .unwrap();
    // Builder's own <land> tag is ignored.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    assert!(!h.cwd.join("not-lead.txt").exists());
    assert!(builder_path.join("not-lead.txt").exists());

    // Lead naming no Builder gets one answer.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@lead: land ghost".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let start = std::time::Instant::now();
    while claude.inner.prompts_for("claude-opus-4-6").len() < 2 {
        assert!(start.elapsed().as_secs() < 5);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let prompt = &claude.inner.prompts_for("claude-opus-4-6")[1];
    assert!(
        prompt.contains("@ghost is not a Builder with a worktree, so nothing was landed."),
        "{prompt}"
    );
}

#[tokio::test]
async fn an_interrupted_lead_turn_drops_its_land_tag() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-opus-4-6", vec!["<land>@builder-1</land>"]);
    claude.inner.set_replies("claude-sonnet-4-6", vec!["done"]);
    claude.inner.on_next_turn("claude-sonnet-4-6", |cwd| {
        std::fs::write(cwd.join("interrupted.txt"), "x\n").unwrap();
    });
    let gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-opus-4-6", gate.clone());
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Interrupted".into(),
        members: vec![
            named_spec("lead", "Lead", "claude-opus-4-6"),
            named_spec("builder-1", "Builder", "claude-sonnet-4-6"),
        ],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, lead_id, builder_id) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((
                multi.id,
                members
                    .iter()
                    .find(|s| s.agent_handle.as_deref() == Some("lead"))
                    .unwrap()
                    .id,
                members
                    .iter()
                    .find(|s| s.agent_handle.as_deref() == Some("builder-1"))
                    .unwrap()
                    .id,
            )),
            _ => None,
        })
        .unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: write".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@lead: land it".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let _ = h
        .until(5, |e| {
            e.session_id == Some(lead_id)
                && matches!(
                    &e.kind,
                    AppEventKind::Provider(ProviderEvent::AssistantText { text }, _)
                        if text.contains("<land>")
                )
        })
        .await;
    h.tx.send(ManagerCmd::Interrupt {
        session_id: lead_id,
    })
    .unwrap();
    gate.notify_one();
    let _ = h
        .until(5, |e| {
            e.session_id == Some(lead_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(!h.cwd.join("interrupted.txt").exists());
    assert_eq!(claude.inner.prompts_for("claude-opus-4-6").len(), 1);
}

#[tokio::test]
async fn removing_a_clean_worktree_stops_the_cli_and_a_new_message_recreates_it() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-sonnet-4-6", vec!["one", "two"]);
    let seen = Arc::new(Mutex::new(String::new()));
    for _ in 0..2 {
        let seen_hook = seen.clone();
        claude.inner.on_next_turn("claude-sonnet-4-6", move |cwd| {
            *seen_hook.lock().unwrap() =
                std::fs::read_to_string(cwd.join("shared.txt")).unwrap_or_default();
        });
    }
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    std::fs::write(h.cwd.join("shared.txt"), "v1\n").unwrap();
    assert!(git_ok(&h.cwd, &["add", "shared.txt"]));
    assert!(git_ok(&h.cwd, &["commit", "-qm", "v1"]));
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Remove".into(),
        members: vec![named_spec("builder-1", "Builder", "claude-sonnet-4-6")],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, builder_id, path) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((
                multi.id,
                members[0].id,
                members[0].worktree_path.clone().unwrap(),
            )),
            _ => None,
        })
        .unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: first".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
        })
        .await;
    assert_eq!(claude.inner.spawns.lock().unwrap().len(), 1);
    // Main moves on while the worktree is clean.
    std::fs::write(h.cwd.join("shared.txt"), "v2\n").unwrap();
    assert!(git_ok(&h.cwd, &["add", "shared.txt"]));
    assert!(git_ok(&h.cwd, &["commit", "-qm", "v2"]));

    h.tx.send(ManagerCmd::RemoveWorktree {
        session_id: builder_id,
    })
    .unwrap();
    let evs = h
        .until(5, |e| {
            matches!(e.kind, AppEventKind::WorktreeRemoved { .. })
        })
        .await;
    let removed = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::WorktreeRemoved {
                session_id,
                path: p,
                kept,
            } if *session_id == builder_id => Some((p.clone(), kept.clone())),
            _ => None,
        })
        .unwrap();
    assert_eq!(removed, (path.clone(), None));
    assert!(!path.exists(), "clean worktree removed");
    // Removing twice is fine.
    h.tx.send(ManagerCmd::RemoveWorktree {
        session_id: builder_id,
    })
    .unwrap();
    let evs = h
        .until(5, |e| {
            matches!(e.kind, AppEventKind::WorktreeRemoved { .. })
        })
        .await;
    assert!(evs.iter().any(|e| matches!(
        &e.kind,
        AppEventKind::WorktreeRemoved { session_id, kept: None, .. } if *session_id == builder_id
    )));

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: second".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let start = std::time::Instant::now();
    // The folder is recreated before the CLI wakes and the reply arrives.
    while !path.exists() {
        assert!(start.elapsed().as_secs() < 5, "worktree not recreated");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    assert_eq!(&*seen.lock().unwrap(), "v2\n");
    assert_eq!(claude.inner.spawns.lock().unwrap().len(), 2);
    xade_runtime::flush(&h.writer).await;
    let (_, msgs) = h.reader.load_session(builder_id).await.unwrap();
    assert!(msgs.len() >= 4, "chat history intact");
}

#[tokio::test]
async fn removing_unlanded_or_busy_worktrees_keeps_them_with_a_reason() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-sonnet-4-6", vec!["ok", "busy"]);
    let gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-sonnet-4-6", gate.clone());
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Keep".into(),
        members: vec![named_spec("builder-1", "Builder", "claude-sonnet-4-6")],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, builder_id, path) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((
                multi.id,
                members[0].id,
                members[0].worktree_path.clone().unwrap(),
            )),
            _ => None,
        })
        .unwrap();
    std::fs::write(path.join("unlanded.txt"), "keep me\n").unwrap();
    h.tx.send(ManagerCmd::RemoveWorktree {
        session_id: builder_id,
    })
    .unwrap();
    let evs = h
        .until(5, |e| {
            matches!(e.kind, AppEventKind::WorktreeRemoved { .. })
        })
        .await;
    assert!(evs.iter().any(|e| matches!(
        &e.kind,
        AppEventKind::WorktreeRemoved { session_id, kept: Some(reason), .. }
            if *session_id == builder_id && reason == "work not landed"
    )));
    assert!(path.is_dir());

    // Start a turn that stays Streaming, then refuse removal.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let start = std::time::Instant::now();
    while claude.inner.prompts_for("claude-sonnet-4-6").is_empty() {
        assert!(start.elapsed().as_secs() < 5);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    h.tx.send(ManagerCmd::RemoveWorktree {
        session_id: builder_id,
    })
    .unwrap();
    let evs = h
        .until(5, |e| {
            matches!(e.kind, AppEventKind::WorktreeRemoved { .. })
        })
        .await;
    assert!(evs.iter().any(|e| matches!(
        &e.kind,
        AppEventKind::WorktreeRemoved { session_id, kept: Some(reason), .. }
            if *session_id == builder_id && reason == "in use"
    )));
    assert!(path.is_dir());
    gate.notify_one();
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
}

#[tokio::test]
async fn cleaning_worktrees_removes_clean_and_orphans_and_keeps_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies("model-clean", vec!["ok"]);
    claude.inner.set_replies("model-unlanded", vec!["ok"]);
    claude.inner.set_replies("model-busy", vec!["busy"]);
    let busy_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("model-busy", busy_gate.clone());
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Clean".into(),
        members: vec![
            named_spec("builder-clean", "Builder", "model-clean"),
            named_spec("builder-unlanded", "Builder", "model-unlanded"),
            named_spec("builder-busy", "Builder", "model-busy"),
        ],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, ids, paths): (
        xade_core::MultiSessionId,
        Vec<xade_core::SessionId>,
        Vec<std::path::PathBuf>,
    ) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((
                multi.id,
                members.iter().map(|s| s.id).collect(),
                members
                    .iter()
                    .map(|s| s.worktree_path.clone().unwrap())
                    .collect(),
            )),
            _ => None,
        })
        .unwrap();
    let (clean_path, unlanded_path, busy_path) =
        (paths[0].clone(), paths[1].clone(), paths[2].clone());
    std::fs::write(unlanded_path.join("unlanded.txt"), "keep\n").unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-busy: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let start = std::time::Instant::now();
    while claude.inner.prompts_for("model-busy").is_empty() {
        assert!(start.elapsed().as_secs() < 5);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let base = dir.path().join("worktrees");
    // Orphan Xade worktree (clean) under its own chat folder.
    let orphan_root = base.join("deadbeef").join("orphan-1");
    xade_runtime::worktree::create(&h.cwd, &orphan_root)
        .await
        .unwrap();
    // Orphan whose main project was deleted.
    let repo2 = tempfile::tempdir().unwrap();
    git_repo(repo2.path());
    let gone_root = base.join("dead0000").join("gone-1");
    xade_runtime::worktree::create(repo2.path(), &gone_root)
        .await
        .unwrap();
    std::fs::remove_dir_all(repo2.path()).unwrap();
    // Foreign real folder (not a git worktree).
    let foreign = base.join("foreign0").join("foreign-1");
    std::fs::create_dir_all(&foreign).unwrap();
    // Empty chat folder.
    let empty_chat = base.join("empty000");
    std::fs::create_dir_all(&empty_chat).unwrap();

    h.tx.send(ManagerCmd::CleanWorktrees).unwrap();
    let evs = h
        .until(10, |e| {
            matches!(e.kind, AppEventKind::WorktreesCleaned { .. })
        })
        .await;
    let (removed, kept) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::WorktreesCleaned { removed, kept } => Some((*removed, kept.clone())),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        removed, 2,
        "clean builder and clean orphan removed: {kept:?}"
    );
    assert!(!clean_path.exists());
    assert!(!orphan_root.exists());
    assert!(!empty_chat.exists(), "empty chat folder removed");
    let reason = |path: &Path| {
        kept.iter()
            .find(|(p, _)| p == path)
            .map(|(_, r)| r.clone())
            .unwrap_or_else(|| panic!("{path:?} missing from kept {kept:?}"))
    };
    assert_eq!(reason(&unlanded_path), "work not landed");
    assert_eq!(reason(&busy_path), "in use");
    let foreign_reason = reason(&foreign);
    assert!(!foreign_reason.is_empty());
    let gone_reason = reason(&gone_root);
    assert!(!gone_reason.is_empty());
    assert_eq!(kept.len(), 4, "{kept:?}");
    // Second run removes nothing; kept reasons stay.
    h.tx.send(ManagerCmd::CleanWorktrees).unwrap();
    let evs = h
        .until(10, |e| {
            matches!(e.kind, AppEventKind::WorktreesCleaned { .. })
        })
        .await;
    let (removed2, kept2) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::WorktreesCleaned { removed, kept } => Some((*removed, kept.clone())),
            _ => None,
        })
        .unwrap();
    assert_eq!(removed2, 0);
    assert_eq!(kept2.len(), 4, "{kept2:?}");
    let _ = ids;
    busy_gate.notify_one();
    let _ = h
        .until(5, |e| {
            e.session_id == Some(ids[2])
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
}

#[tokio::test]
async fn lead_land_reports_conflict_and_nothing_in_one_note() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies("model-conflict", vec!["edited"]);
    claude.inner.set_replies("model-empty", vec!["idle"]);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec!["<land>@builder-conflict, @builder-empty</land>", "ok"],
    );
    claude.inner.on_next_turn("model-conflict", |cwd| {
        std::fs::write(cwd.join("a.txt"), "builder\n").unwrap();
    });
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    std::fs::write(h.cwd.join("a.txt"), "base\n").unwrap();
    assert!(git_ok(&h.cwd, &["add", "a.txt"]));
    assert!(git_ok(&h.cwd, &["commit", "-qm", "base"]));
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Conflict".into(),
        members: vec![
            named_spec("lead", "Lead", "claude-opus-4-6"),
            named_spec("builder-conflict", "Builder", "model-conflict"),
            named_spec("builder-empty", "Builder", "model-empty"),
        ],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, conflict_id, conflict_path) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => {
                let b = members
                    .iter()
                    .find(|s| s.agent_handle.as_deref() == Some("builder-conflict"))
                    .unwrap();
                Some((multi.id, b.id, b.worktree_path.clone().unwrap()))
            }
            _ => None,
        })
        .unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-conflict: edit".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let _ = h
        .until(5, |e| {
            e.session_id == Some(conflict_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    let _ = h
        .until(5, |e| {
            e.session_id == Some(conflict_id)
                && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
        })
        .await;
    std::fs::write(h.cwd.join("a.txt"), "main\n").unwrap();
    assert!(git_ok(&h.cwd, &["add", "a.txt"]));
    assert!(git_ok(&h.cwd, &["commit", "-qm", "main change"]));
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@lead: land both".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let start = std::time::Instant::now();
    while claude.inner.prompts_for("claude-opus-4-6").len() < 2 {
        assert!(start.elapsed().as_secs() < 5, "lead note never arrived");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let prompt = claude.inner.prompts_for("claude-opus-4-6")[1].clone();
    assert!(
        !prompt.contains("Landed @builder-conflict's work")
            && prompt.contains("@builder-conflict's work conflicts with the main folder in a.txt. Nothing was landed. Its worktree now has the latest files with conflict markers: ask @builder-conflict to fix them, then land again."),
        "{prompt}"
    );
    assert!(
        prompt.contains("@builder-empty has nothing to land."),
        "{prompt}"
    );
    assert_eq!(
        std::fs::read_to_string(h.cwd.join("a.txt")).unwrap(),
        "main\n"
    );
    let wt_text = std::fs::read_to_string(conflict_path.join("a.txt")).unwrap();
    assert!(wt_text.contains("<<<<<<<"), "{wt_text}");
}

#[tokio::test]
async fn a_land_error_tells_the_lead_the_real_text_without_land_again() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-sonnet-4-6", vec!["edited"]);
    claude
        .inner
        .set_replies("claude-opus-4-6", vec!["<land>@builder-1</land>", "ok"]);
    claude.inner.on_next_turn("claude-sonnet-4-6", |cwd| {
        std::fs::write(cwd.join("out.log"), "builder\n").unwrap();
        assert!(git_ok(cwd, &["add", "-f", "out.log"]));
    });
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    std::fs::write(h.cwd.join(".gitignore"), "*.log\n").unwrap();
    assert!(git_ok(&h.cwd, &["add", ".gitignore"]));
    assert!(git_ok(&h.cwd, &["commit", "-qm", "ignore logs"]));
    std::fs::write(h.cwd.join("out.log"), "user's\n").unwrap();
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Err".into(),
        members: vec![
            named_spec("lead", "Lead", "claude-opus-4-6"),
            named_spec("builder-1", "Builder", "claude-sonnet-4-6"),
        ],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, builder_id) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((
                multi.id,
                members
                    .iter()
                    .find(|s| s.agent_handle.as_deref() == Some("builder-1"))
                    .unwrap()
                    .id,
            )),
            _ => None,
        })
        .unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: edit".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
        })
        .await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@lead: land".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let start = std::time::Instant::now();
    while claude.inner.prompts_for("claude-opus-4-6").len() < 2 {
        assert!(start.elapsed().as_secs() < 5, "lead note never arrived");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let prompt = claude.inner.prompts_for("claude-opus-4-6")[1].clone();
    assert!(
        prompt.contains("@builder-1's work could not be landed:"),
        "{prompt}"
    );
    assert!(!prompt.contains("Land again"), "{prompt}");
    assert!(!prompt.contains("Landed @builder-1's work"), "{prompt}");
    assert_eq!(
        std::fs::read_to_string(h.cwd.join("out.log")).unwrap(),
        "user's\n"
    );
}

#[tokio::test]
async fn cleaning_worktrees_stops_an_idle_live_builder_and_wakes_it_later() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-sonnet-4-6", vec!["one", "two"]);
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "CleanLive".into(),
        members: vec![named_spec("builder-1", "Builder", "claude-sonnet-4-6")],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, builder_id, path) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => Some((
                multi.id,
                members[0].id,
                members[0].worktree_path.clone().unwrap(),
            )),
            _ => None,
        })
        .unwrap();
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: first".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
        })
        .await;
    assert_eq!(claude.inner.spawns.lock().unwrap().len(), 1);
    h.tx.send(ManagerCmd::CleanWorktrees).unwrap();
    let evs = h
        .until(10, |e| {
            matches!(e.kind, AppEventKind::WorktreesCleaned { .. })
        })
        .await;
    assert!(evs.iter().any(|e| matches!(
        &e.kind,
        AppEventKind::WorktreesCleaned { removed: 1, kept } if kept.is_empty()
    )));
    assert!(!path.exists());
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@builder-1: second".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let start = std::time::Instant::now();
    while claude.inner.prompts_for("claude-sonnet-4-6").len() < 2 {
        assert!(start.elapsed().as_secs() < 5, "builder never woke again");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let _ = h
        .until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
                )
        })
        .await;
    assert!(path.is_dir());
    assert_eq!(claude.inner.spawns.lock().unwrap().len(), 2);
}

/// A worktree team whose Builder has work to land, and whose Lead tagged it in a turn that a
/// second user message already follows: the land note waits behind that message's turn.
struct WaitingLandNote {
    _dir: tempfile::TempDir,
    claude: SharedProvider,
    lead_gate: Arc<Notify>,
    h: common::Harness,
    multi_id: xade_core::MultiSessionId,
    lead_id: xade_core::SessionId,
    builder_id: xade_core::SessionId,
}

async fn wait_for_prompts(claude: &SharedProvider, model: &str, count: usize) {
    let start = std::time::Instant::now();
    while claude.inner.prompts_for(model).len() < count {
        assert!(
            start.elapsed().as_secs() < 10,
            "{model} never got prompt {count}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn waiting_land_note() -> WaitingLandNote {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude
        .inner
        .set_replies("claude-sonnet-4-6", vec!["built", "more"]);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec!["<land>@builder-1</land>", "talking", "seen", "seen"],
    );
    claude.inner.on_next_turn("claude-sonnet-4-6", |cwd| {
        std::fs::write(cwd.join("work.txt"), "built\n").unwrap();
    });
    let lead_gate = Arc::new(Notify::new());
    claude
        .inner
        .set_after_text_gate("claude-opus-4-6", lead_gate.clone());
    let memory = dir.path().join("memory");
    let mut h =
        common::start_with_memory(dir.path(), vec![Arc::new(claude.clone())], memory.clone()).await;
    git_repo(&h.cwd);
    let team = saved_worktree_team(&memory, true);
    h.tx.send(ManagerCmd::CreateMulti {
        workspace_id: h.workspace_id,
        cwd: h.cwd.clone(),
        title: "Waiting note".into(),
        members: vec![
            named_spec("lead", "Lead", "claude-opus-4-6"),
            named_spec("builder-1", "Builder", "claude-sonnet-4-6"),
        ],
        team_id: Some(team),

        setup: None,
    })
    .unwrap();
    let evs = h
        .until(10, |e| matches!(e.kind, AppEventKind::MultiCreated { .. }))
        .await;
    let (multi_id, lead_id, builder_id) = evs
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::MultiCreated { multi, members } => {
                Some((multi.id, members[0].id, members[1].id))
            }
            _ => None,
        })
        .unwrap();
    let say = |text: &str| ManagerCmd::SendMulti {
        multi_id,
        text: text.into(),
        steer: false,
        context: None,
    };
    h.tx.send(say("@builder-1: write")).unwrap();
    h.until(5, |e| {
        e.session_id == Some(builder_id)
            && matches!(
                e.kind,
                AppEventKind::Provider(ProviderEvent::TurnComplete { .. }, _)
            )
    })
    .await;
    h.until(5, |e| {
        e.session_id == Some(builder_id)
            && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    h.tx.send(say("@lead: land it")).unwrap();
    wait_for_prompts(&claude, "claude-opus-4-6", 1).await;
    h.tx.send(say("@lead: and one question")).unwrap();
    // Lets the manager queue it before the first turn ends.
    tokio::time::sleep(Duration::from_millis(150)).await;
    lead_gate.notify_one();
    wait_for_prompts(&claude, "claude-opus-4-6", 2).await;
    WaitingLandNote {
        _dir: dir,
        claude,
        lead_gate,
        h,
        multi_id,
        lead_id,
        builder_id,
    }
}

#[tokio::test]
async fn a_land_note_dropped_by_an_interrupt_leaves_the_builder_free_to_land() {
    let mut t = waiting_land_note().await;
    t.h.tx
        .send(ManagerCmd::InterruptMultiAll {
            multi_id: t.multi_id,
        })
        .unwrap();
    t.lead_gate.notify_one();
    let lead_id = t.lead_id;
    t.h.until(5, |e| {
        e.session_id == Some(lead_id) && matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
    })
    .await;
    assert!(!t.h.cwd.join("work.txt").exists());
    t.h.tx
        .send(ManagerCmd::LandWorktree {
            session_id: t.builder_id,
        })
        .unwrap();
    let builder_id = t.builder_id;
    let evs =
        t.h.until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::WorktreeLanded { .. } | AppEventKind::Error(_)
                )
        })
        .await;
    assert!(
        matches!(
            evs.last().unwrap().kind,
            AppEventKind::WorktreeLanded { .. }
        ),
        "{:?}",
        evs.last()
    );
    assert!(t.h.cwd.join("work.txt").is_file());

    // Landing again finds nothing left, which counts as landed and not as an error.
    t.h.tx
        .send(ManagerCmd::LandWorktree {
            session_id: t.builder_id,
        })
        .unwrap();
    let evs =
        t.h.until(5, |e| {
            e.session_id == Some(builder_id)
                && matches!(
                    e.kind,
                    AppEventKind::WorktreeLanded { .. } | AppEventKind::Error(_)
                )
        })
        .await;
    assert!(
        matches!(&evs.last().unwrap().kind, AppEventKind::WorktreeLanded { files, .. } if files.is_empty()),
        "{:?}",
        evs.last()
    );
}

#[tokio::test]
async fn a_builder_that_starts_while_the_land_note_waits_is_not_landed() {
    let t = waiting_land_note().await;
    let builder_gate = Arc::new(Notify::new());
    t.claude
        .inner
        .set_after_text_gate("claude-sonnet-4-6", builder_gate.clone());
    t.h.tx
        .send(ManagerCmd::SendMulti {
            multi_id: t.multi_id,
            text: "@builder-1: change it".into(),
            steer: false,
            context: None,
        })
        .unwrap();
    wait_for_prompts(&t.claude, "claude-sonnet-4-6", 2).await;
    t.lead_gate.notify_one();
    wait_for_prompts(&t.claude, "claude-opus-4-6", 3).await;
    let prompt = t.claude.inner.prompts_for("claude-opus-4-6")[2].clone();
    assert!(
        prompt.contains("@builder-1 is still working. Land it after it reports."),
        "{prompt}"
    );
    assert!(!t.h.cwd.join("work.txt").exists());
    builder_gate.notify_one();
    t.lead_gate.notify_one();
}

#[tokio::test]
async fn a_builder_message_sent_during_a_landing_waits_for_it() {
    let mut t = waiting_land_note().await;
    let git = |args: &[&str]| assert!(git_ok(&t.h.cwd, args), "{args:?}");
    git(&["config", "filter.slow.clean", "sleep 1; cat"]);
    std::fs::write(t.h.cwd.join(".git/info/attributes"), "*.txt filter=slow\n").unwrap();
    t.h.tx
        .send(ManagerCmd::LandWorktree {
            session_id: t.builder_id,
        })
        .unwrap();
    t.h.tx
        .send(ManagerCmd::SendMulti {
            multi_id: t.multi_id,
            text: "@builder-1: change it".into(),
            steer: false,
            context: None,
        })
        .unwrap();
    let builder_id = t.builder_id;
    let evs =
        t.h.until(20, |e| {
            matches!(e.kind, AppEventKind::WorktreeLanded { .. })
                || (e.session_id == Some(builder_id)
                    && matches!(e.kind, AppEventKind::MemberMessage(_)))
        })
        .await;
    assert!(
        matches!(
            evs.last().unwrap().kind,
            AppEventKind::WorktreeLanded { .. }
        ),
        "the Builder's turn started before its landing ended"
    );
    wait_for_prompts(&t.claude, "claude-sonnet-4-6", 2).await;
}
