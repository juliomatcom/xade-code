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
            delivery: None,
            requested: Vec::new(),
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
        vec![r#"<broadcast to="@sonnet-1" steer="true">change approach</broadcast>"#],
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
        text: "@sonnet-1: long task".into(),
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
        text: "@opus-1: correct".into(),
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
            vec!["sonnet-1".to_string()],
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
        vec![r#"<broadcast to="@sonnet-1" steer="true">after finish</broadcast>"#],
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
        text: "@sonnet-1: briefly busy".into(),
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
        text: "@opus-1: steer now".into(),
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
        vec![(vec!["sonnet-1".to_string()], None)]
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
            r#"<broadcast to="@sonnet-1" steer="true">first</broadcast>"#,
            r#"<broadcast to="@sonnet-1" steer="true">second</broadcast>"#,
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
        text: "@opus-1: go".into(),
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
            (vec!["sonnet-1".to_string()], None),
            (
                vec!["sonnet-1".to_string()],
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
        vec![r#"<broadcast to="@sonnet-1, @haiku-1" steer="true">both</broadcast>"#],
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
        text: "@sonnet-1: busy".into(),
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
        text: "@opus-1: go".into(),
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
            vec!["sonnet-1".to_string(), "haiku-1".to_string()],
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
        vec![r#"<broadcast to="@sonnet-1, @haiku-1" steer="true">both</broadcast>"#],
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
        text: "@sonnet-1: busy a".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@haiku-1: busy b".into(),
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
        text: "@opus-1: go".into(),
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
        vec![(vec!["sonnet-1".to_string(), "haiku-1".to_string()], None)]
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
        vec![r#"<broadcast to="@sonnet-1" steer="true">after stop</broadcast>"#],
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
        text: "@sonnet-1: stop me".into(),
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
        text: "@opus-1: go".into(),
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
        vec![(vec!["sonnet-1".to_string()], None)]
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
        vec![r#"<broadcast to="@sonnet-1" steer="true">pause blocks</broadcast>"#],
    );
    claude.inner.set_replies(
        "claude-haiku-4-5",
        vec![r#"<broadcast to="@neon-1">hop one</broadcast>"#],
    );
    agy.inner.set_replies(
        "gemini-4-neon",
        vec![r#"<broadcast to="@haiku-1">hop two</broadcast>"#],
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
        text: "@sonnet-1: busy target".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: sender".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-opus-4-6", 1).await;

    // Drive two agent-to-agent hops to pause the team while both opus and sonnet are busy.
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@haiku-1: start chain".into(),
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
            .find(|(targets, _)| targets.as_slice() == ["sonnet-1".to_string()]),
        Some((vec!["sonnet-1".to_string()], None))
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
            r#"<broadcast to="@sonnet-1" steer="true">no hop</broadcast>"#,
            r#"<broadcast to="@haiku-1" steer="true">wake haiku</broadcast>"#,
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
        text: "@sonnet-1: busy".into(),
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
        text: "@opus-1: go".into(),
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
            r#"<broadcast to="@haiku-1" steer="true">first wake</broadcast>"#,
            r#"<broadcast to="@sonnet-1" steer="true">second paused</broadcast>"#,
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
        text: "@opus-1: go".into(),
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
            (vec!["haiku-1".to_string()], None),
            (vec!["sonnet-1".to_string()], None),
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
        .map(|i| format!(r#"<broadcast to="@sonnet-1" steer="true">steer {i}</broadcast>"#))
        .collect();
    let after_reset =
        vec![r#"<broadcast to="@sonnet-1" steer="true">after reset</broadcast>"#.to_string()];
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
        text: "@sonnet-1: long task".into(),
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
        text: "@opus-1: many steers".into(),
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
        text: "@sonnet-1: long task 2".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-sonnet-4-6", 53).await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: one more".into(),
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
        vec![r#"<broadcast to="@sonnet-1" steer="true">after approval</broadcast>"#],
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
        text: "@sonnet-1: run it".into(),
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
        text: "@opus-1: go".into(),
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
        vec![(vec!["sonnet-1".to_string()], None)]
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
        vec![r#"<broadcast to="@sonnet-1" steer="true">default held</broadcast>"#],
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
        text: "@sonnet-1: busy".into(),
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
        text: "@opus-1: go".into(),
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
        vec![(vec!["sonnet-1".to_string()], None)]
    );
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
            r#"<broadcast to="@sonnet-1" steer="true">while off</broadcast>"#,
            r#"<broadcast to="@sonnet-1" steer="true">while on</broadcast>"#,
            r#"<broadcast to="@sonnet-1" steer="true">while off again</broadcast>"#,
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
        text: "@sonnet-1: busy".into(),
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
        text: "@opus-1: one".into(),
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
        text: "@opus-1: two".into(),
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
        text: "@opus-1: three".into(),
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
            (vec!["sonnet-1".to_string()], None),
            (
                vec!["sonnet-1".to_string()],
                Some(xade_core::Delivery::Steered)
            ),
            (vec!["sonnet-1".to_string()], None),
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
        vec![r#"<broadcast to="@sonnet-1, @haiku-1" steer="true">steer a skip b</broadcast>"#],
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
        text: "@sonnet-1: busy".into(),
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
        text: "@haiku-1: crash".into(),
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
        text: "@opus-1: go".into(),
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
            vec!["sonnet-1".to_string(), "haiku-1".to_string()],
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
        vec![r#"<broadcast to="@sonnet-1">held now</broadcast>"#],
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
        text: "@sonnet-1: long task".into(),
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
        text: "@opus-1: go".into(),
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
        vec![r#"<broadcast to="@sonnet-1">already queued</broadcast>"#],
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
        text: "@sonnet-1: long task".into(),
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
        text: "@opus-1: go".into(),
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
        text: "@sonnet-1: busy".into(),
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
        text: "@neon-1: ask".into(),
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
        text: "@opus-1: go".into(),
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
        vec![r#"<broadcast to="@sonnet-1">hop one</broadcast>"#],
    );
    claude.inner.set_blocks(
        "claude-opus-4-6",
        vec![vec![
            r#"<broadcast to="@haiku-1">queued A</broadcast>"#,
            r#"<broadcast to="@haiku-1">queued B</broadcast>"#,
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
        text: "@opus-1: sender".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-opus-4-6", 1).await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@haiku-1: trigger".into(),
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
        vec![r#"<broadcast to="@sonnet-1">after stop</broadcast>"#],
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
        text: "@sonnet-1: stop me".into(),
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
        text: "@opus-1: go".into(),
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
        vec![r#"<broadcast to="@sonnet-1">once only</broadcast>"#],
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
        text: "@sonnet-1: long task".into(),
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
        text: "@opus-1: go".into(),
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
        vec![r#"<broadcast to="opus-1">note to self</broadcast>"#],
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
        text: "@opus-1: go".into(),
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
            vec![r#"<broadcast to="@sonnet-1">normal later</broadcast>"#],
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
            text: "@sonnet-1: long task".into(),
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
            text: "@opus-1: go".into(),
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
            vec![r#"<broadcast to="@sonnet-1">to stop</broadcast>"#],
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
            text: "@sonnet-1: long task".into(),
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
            text: "@opus-1: go".into(),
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
        text: "@sonnet-1: long task".into(),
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
        text: "@sonnet-1: queued user message".into(),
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
        vec![r##"<broadcast to="@haiku-1">for haiku</broadcast>"##],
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
        text: "@sonnet-1: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    assert!(sonnet[0].contains("[Team Roles]"), "{}", sonnet[0]);
    assert!(
        sonnet[0].contains("2. This team has a Lead: @opus-1."),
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
            "Message from @sonnet-1 (written for @haiku-1, sent to you as Lead; forward it if needed):\nfor haiku"
        ),
        "{}",
        lead[0]
    );
    assert!(claude.inner.prompts_for("claude-haiku-4-5").is_empty());
    assert_eq!(
        stored_broadcasts_with_requested(&h, multi_id).await,
        vec![(vec!["opus-1".to_string()], vec!["haiku-1".to_string()])]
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
        text: "@sonnet-1: go".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let lead = wait_prompts(&claude, "claude-opus-4-6", 1).await;
    assert!(
        lead[0].contains("Direct message from @sonnet-1 (only you see this):\nno one named"),
        "{}",
        lead[0]
    );
    assert!(claude.inner.prompts_for("claude-haiku-4-5").is_empty());
    assert_eq!(
        stored_broadcasts_with_requested(&h, multi_id).await,
        vec![(vec!["opus-1".to_string()], Vec::new())]
    );
}

#[tokio::test]
async fn lead_names_one_then_two_teammates() {
    let dir = tempfile::tempdir().unwrap();
    let claude = SharedProvider::new(ProviderId::Claude);
    claude.inner.set_replies(
        "claude-opus-4-6",
        vec![
            r##"<broadcast to="@sonnet-1">one</broadcast>"##,
            r##"<broadcast to="@haiku-1, @sonnet-1">two</broadcast>"##,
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
        text: "@opus-1: first".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    assert!(sonnet[0].contains("one"), "{}", sonnet[0]);
    assert!(claude.inner.prompts_for("claude-haiku-4-5").is_empty());
    wait_completed_turns_for(&mut h, opus_id, 1).await;

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: second".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let sonnet = wait_prompts(&claude, "claude-sonnet-4-6", 2).await;
    assert!(sonnet[1].contains("two"), "{}", sonnet[1]);
    let haiku = wait_prompts(&claude, "claude-haiku-4-5", 1).await;
    assert!(haiku[0].contains("two"), "{}", haiku[0]);
    assert_eq!(
        stored_broadcasts_with_requested(&h, multi_id).await,
        vec![
            (vec!["sonnet-1".to_string()], Vec::new()),
            (
                vec!["haiku-1".to_string(), "sonnet-1".to_string()],
                Vec::new()
            ),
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
        text: "@opus-1: first".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_completed_turns_for(&mut h, opus_id, 2).await;
    let prompts = claude.inner.prompts_for("claude-opus-4-6");
    assert_eq!(prompts.len(), 2, "{prompts:#?}");
    assert!(
        prompts[1].contains(
            "Note from Xade Code:\nYour message was not delivered: it named no teammate. Send it again with <broadcast to=\"@handle\">...</broadcast>. Teammates: @sonnet-1."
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
        text: "@opus-1: second".into(),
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
        text: "@opus-1: go".into(),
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
        vec![r##"<broadcast to="@haiku-1" steer="true">reroute</broadcast>"##],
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
        text: "@opus-1: work".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    wait_prompts(&claude, "claude-opus-4-6", 1).await;
    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@sonnet-1: go".into(),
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
            "Message from @sonnet-1 (written for @haiku-1, sent to you as Lead; forward it if needed):\nreroute"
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
        text: "@opus-1: fail".into(),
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
        text: "@sonnet-1: report".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let message = next_team_message(&mut h, "report to lead").await;
    pending_until(&mut h, message.id, true).await;
    assert_eq!(claude.inner.prompts_for("claude-opus-4-6").len(), 1);

    h.tx.send(ManagerCmd::SendMulti {
        multi_id,
        text: "@opus-1: wake".into(),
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
        text: "@sonnet-1: fail".into(),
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
        text: "@sonnet-1: wake".into(),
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
        text: "@sonnet-1: fail".into(),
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
        text: "@sonnet-1: wake".into(),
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
        text: "@opus-1: fail".into(),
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
        text: "@sonnet-1: report".into(),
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
        text: "@opus-1: wake".into(),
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
        text: "@sonnet-1: first try".into(),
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
        text: "@sonnet-1: wake".into(),
        steer: false,
        context: None,
    })
    .unwrap();
    let prompts = wait_prompts(&claude, "claude-sonnet-4-6", 1).await;
    let prompt = &prompts[0];
    assert!(prompt.contains("[@opus-1] Plan A"), "{prompt}");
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
