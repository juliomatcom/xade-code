#![cfg(unix)]
#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use time::OffsetDateTime;
use tokio::sync::mpsc;
use xade_core::{
    AgentProvider, Effort, ModelOption, ProviderError, ProviderEvent, ProviderId, Role,
    SessionCommand, SessionHandle, SessionStatus, ShellEngine, ShellPipeWire,
    ShellProxyInactiveReason, ShellProxyStatus, ShellRunWire, ShellStageWire, ShellWireMessage,
    SpawnConfig, UsageTotals, SHELL_RUN_SCHEMA_VERSION,
};
use xade_runtime::{AppEventKind, ManagerCmd};

fn shell_tree(root: &Path) -> std::path::PathBuf {
    let shell = root.join("shell");
    std::fs::create_dir_all(&shell).unwrap();
    let bash = shell.join("bash");
    std::fs::write(&bash, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&bash, std::fs::Permissions::from_mode(0o755)).unwrap();
    let exe = root.join("xade");
    std::fs::write(&exe, "").unwrap();
    exe
}

fn now_ms() -> i64 {
    (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
}

fn wire_for(command: &str) -> ShellRunWire {
    ShellRunWire {
        v: SHELL_RUN_SCHEMA_VERSION,
        engine: ShellEngine::Brush,
        cmd: command.into(),
        cwd: "/project".into(),
        start: 0,
        end: 0,
        exit: 0,
        pipes: vec![
            ShellPipeWire {
                cwd: "/project".into(),
                stages: vec![
                    ShellStageWire {
                        cmd: "cargo test 2>&1".into(),
                        exit: Some(0),
                        out: Some("RAW_OUT test result: ok. 0 passed; 0 failed".into()),
                        cut: false,
                    },
                    ShellStageWire {
                        cmd: "tail -5".into(),
                        exit: Some(0),
                        out: None,
                        cut: false,
                    },
                ],
            },
            ShellPipeWire {
                cwd: "/project".into(),
                stages: vec![ShellStageWire {
                    cmd: "cargo test".into(),
                    exit: Some(0),
                    out: None,
                    cut: false,
                }],
            },
        ],
    }
}

fn send_wire(wiring: &xade_core::ShellWiring, run: &ShellRunWire) -> bool {
    let Ok(mut stream) = TcpStream::connect(("127.0.0.1", wiring.port)) else {
        return false;
    };
    let message = ShellWireMessage {
        auth: wiring.token.clone(),
        session_id: wiring.session.clone(),
        run: run.clone(),
    };
    let mut line = serde_json::to_string(&message).unwrap();
    line.push('\n');
    if stream.write_all(line.as_bytes()).is_err() {
        return false;
    }
    let mut response = [0_u8; 64];
    let Ok(count) = stream.read(&mut response) else {
        return false;
    };
    String::from_utf8_lossy(&response[..count]).contains("\"ok\":true")
}

struct Plan {
    raw_command: String,
    output: String,
    send_wire: Option<ShellRunWire>,
    leave_wire: Option<ShellRunWire>,
    subagent: bool,
}

struct TestProvider {
    id: ProviderId,
    spawns: Mutex<Vec<SpawnConfig>>,
    plans: Arc<Mutex<VecDeque<Plan>>>,
    turns: Arc<AtomicUsize>,
}

impl TestProvider {
    fn new(id: ProviderId) -> Self {
        Self {
            id,
            spawns: Mutex::new(Vec::new()),
            plans: Arc::new(Mutex::new(VecDeque::new())),
            turns: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn push(&self, plan: Plan) {
        self.plans.lock().unwrap().push_back(plan);
    }
}

impl AgentProvider for TestProvider {
    fn id(&self) -> ProviderId {
        self.id
    }
    fn display_name(&self) -> &'static str {
        "Test"
    }
    fn models(&self) -> Vec<ModelOption> {
        Vec::new()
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
    fn spawn(&self, cfg: SpawnConfig) -> Result<SessionHandle, ProviderError> {
        self.spawns.lock().unwrap().push(cfg.clone());
        let wiring = cfg.shell_wiring.clone();
        let plans = Arc::clone(&self.plans);
        let turns = Arc::clone(&self.turns);
        let (commands, mut cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, events) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(cmd) = cmd_rx.recv().await {
                match cmd {
                    SessionCommand::SendPrompt(_) => {
                        let plan = plans.lock().unwrap().pop_front().unwrap_or(Plan {
                            raw_command: "true".into(),
                            output: String::new(),
                            send_wire: None,
                            leave_wire: None,
                            subagent: false,
                        });
                        let turn = turns.fetch_add(1, Ordering::SeqCst) + 1;
                        let tool_use_id = format!("call-{turn}");
                        let _ = ev_tx.send(ProviderEvent::Started {
                            provider_session_id: "psid".into(),
                            model_id: "m".into(),
                        });
                        let start = now_ms();
                        let input_json =
                            serde_json::json!({"command": plan.raw_command}).to_string();
                        if plan.subagent {
                            let parent = format!("task-{turn}");
                            let shell_id = format!("sub-{turn}");
                            let _ = ev_tx.send(ProviderEvent::ToolUse {
                                tool_use_id: parent.clone(),
                                name: "Task".into(),
                                input_json: "{}".into(),
                            });
                            let _ = ev_tx.send(ProviderEvent::Subagent {
                                parent_tool_use_id: parent.clone(),
                                event: Box::new(ProviderEvent::ToolUse {
                                    tool_use_id: shell_id.clone(),
                                    name: "Bash".into(),
                                    input_json: input_json.clone(),
                                }),
                            });
                            if let Some(wiring) = &wiring {
                                if let Some(mut wire) = plan.send_wire.clone() {
                                    wire.cmd.clone_from(&plan.raw_command);
                                    wire.start = start;
                                    wire.end = now_ms();
                                    assert!(send_wire(wiring, &wire), "telemetry accepted");
                                }
                            }
                            let _ = ev_tx.send(ProviderEvent::Subagent {
                                parent_tool_use_id: parent.clone(),
                                event: Box::new(ProviderEvent::ToolResult {
                                    tool_use_id: shell_id,
                                    output: plan.output,
                                    is_error: false,
                                    structured_json: None,
                                }),
                            });
                            let _ = ev_tx.send(ProviderEvent::ToolResult {
                                tool_use_id: parent,
                                output: "done".into(),
                                is_error: false,
                                structured_json: None,
                            });
                        } else {
                            let _ = ev_tx.send(ProviderEvent::ToolUse {
                                tool_use_id: tool_use_id.clone(),
                                name: "Bash".into(),
                                input_json,
                            });
                            if let Some(wiring) = &wiring {
                                if let Some(mut wire) = plan.send_wire.clone() {
                                    wire.cmd.clone_from(&plan.raw_command);
                                    wire.start = start;
                                    wire.end = now_ms();
                                    assert!(send_wire(wiring, &wire), "telemetry accepted");
                                }
                                if let Some(mut wire) = plan.leave_wire.clone() {
                                    wire.start = now_ms();
                                    wire.end = now_ms();
                                    assert!(send_wire(wiring, &wire), "stale telemetry accepted");
                                }
                            }
                            let _ = ev_tx.send(ProviderEvent::ToolResult {
                                tool_use_id,
                                output: plan.output,
                                is_error: false,
                                structured_json: None,
                            });
                        }
                        let _ = ev_tx.send(ProviderEvent::TurnComplete {
                            usage: UsageTotals::default(),
                            is_error: false,
                            interrupted: false,
                        });
                    }
                    SessionCommand::Shutdown => break,
                    _ => {}
                }
            }
            let _ = ev_tx.send(ProviderEvent::Exited { code: Some(0) });
        });
        Ok(SessionHandle {
            commands,
            events,
            instructions_delivered: false,
        })
    }
}

async fn create_session(
    h: &mut common::Harness,
    provider: ProviderId,
) -> (xade_core::SessionId, Vec<xade_runtime::AppEvent>) {
    h.create_on(provider, "m", Effort::Default, true);
    let seen = h
        .until(5, |e| {
            matches!(e.kind, AppEventKind::Status(SessionStatus::Idle))
        })
        .await;
    let id = seen
        .iter()
        .find_map(|e| match &e.kind {
            AppEventKind::SessionCreated(session) => Some(session.id),
            _ => None,
        })
        .expect("session created");
    (id, seen)
}

fn shell_status(events: &[xade_runtime::AppEvent]) -> Option<ShellProxyStatus> {
    events.iter().rev().find_map(|e| match &e.kind {
        AppEventKind::ShellProxyStatus(status) => Some(*status),
        _ => None,
    })
}

async fn send_prompt(h: &mut common::Harness, id: xade_core::SessionId) {
    h.tx.send(ManagerCmd::Send {
        session_id: id,
        text: "go".into(),
        message_id: None,
        delivery: None,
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
    xade_runtime::flush(&h.writer).await;
}

#[tokio::test]
async fn session_attaches_matches_embeds_and_strips_raw_output() {
    let dir = tempfile::tempdir().unwrap();
    let exe = shell_tree(dir.path());
    let provider = Arc::new(TestProvider::new(ProviderId::Claude));
    let raw = "  cargo test 2>&1 | tail -5  ";
    let zero = "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
    provider.push(Plan {
        raw_command: raw.into(),
        output: zero.into(),
        send_wire: Some(wire_for(raw)),
        leave_wire: None,
        subagent: false,
    });
    let mut h = common::start_with_tools(dir.path(), vec![provider.clone()], Some(exe)).await;
    let (id, seen) = create_session(&mut h, ProviderId::Claude).await;
    assert_eq!(
        shell_status(&seen),
        Some(ShellProxyStatus::Active),
        "{seen:?}"
    );
    let wiring = provider.spawns.lock().unwrap()[0]
        .shell_wiring
        .clone()
        .expect("spawn has shell wiring");
    assert!(wiring.port > 0);
    assert_eq!(wiring.session, id.0.to_string());

    send_prompt(&mut h, id).await;
    let (_, messages) = h.reader.load_session(id).await.unwrap();
    let result = messages
        .iter()
        .find(|m| m.role == Role::ToolResult && m.tool_use_id.as_deref() == Some("call-1"))
        .expect("tool result stored");
    let payload = result.tool_payload_json.as_deref().expect("payload");
    assert!(!payload.contains("RAW_OUT"), "{payload}");
    assert!(!payload.contains("\"out\""), "{payload}");
    let value: serde_json::Value = serde_json::from_str(payload).unwrap();
    let run = value
        .get("xadeShellRun")
        .unwrap_or_else(|| panic!("missing xadeShellRun: {payload}"));
    assert_eq!(run["v"], 2);
    assert_eq!(run["engine"], "brush");
    assert_eq!(run["exit"], 0);
    let pipes = run["pipes"].as_array().unwrap();
    assert_eq!(pipes.len(), 2);
    assert_eq!(pipes[0]["stages"][0]["cmd"], "cargo test 2>&1");
    assert_eq!(pipes[0]["stages"][0]["zero_tests"], true);
    assert!(pipes[0]["stages"][1].get("zero_tests").is_none());
    assert_eq!(pipes[1]["stages"][0]["cmd"], "cargo test");
    assert_eq!(pipes[1]["stages"][0]["zero_tests"], true);
}

#[tokio::test]
async fn turn_end_clears_unmatched_records_and_close_unregisters() {
    let dir = tempfile::tempdir().unwrap();
    let exe = shell_tree(dir.path());
    let provider = Arc::new(TestProvider::new(ProviderId::Claude));
    provider.push(Plan {
        raw_command: "echo other".into(),
        output: "ok".into(),
        send_wire: None,
        leave_wire: Some(wire_for("echo stale")),
        subagent: false,
    });
    provider.push(Plan {
        raw_command: "echo stale".into(),
        output: "ok".into(),
        send_wire: None,
        leave_wire: None,
        subagent: false,
    });
    let mut h = common::start_with_tools(dir.path(), vec![provider.clone()], Some(exe)).await;
    let (id, _) = create_session(&mut h, ProviderId::Claude).await;
    let wiring = provider.spawns.lock().unwrap()[0]
        .shell_wiring
        .clone()
        .unwrap();

    send_prompt(&mut h, id).await;
    send_prompt(&mut h, id).await;
    let (_, messages) = h.reader.load_session(id).await.unwrap();
    let result = messages
        .iter()
        .find(|m| m.role == Role::ToolResult && m.tool_use_id.as_deref() == Some("call-2"))
        .expect("second result stored");
    let payload = result.tool_payload_json.as_deref().unwrap_or_default();
    assert!(
        !payload.contains("xadeShellRun"),
        "cleared record matched: {payload}"
    );

    h.tx.send(ManagerCmd::Close { session_id: id }).unwrap();
    h.until(5, |e| {
        matches!(e.kind, AppEventKind::Status(SessionStatus::Closed))
    })
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let mut wire = wire_for("echo after close");
    wire.start = now_ms();
    wire.end = now_ms();
    assert!(
        !send_wire(&wiring, &wire),
        "closed session must reject telemetry"
    );
}

#[tokio::test]
async fn unsupported_providers_and_disabled_setting_report_inactive() {
    for (provider_id, reason) in [
        (
            ProviderId::Codex,
            ShellProxyInactiveReason::UnsupportedProvider,
        ),
        (
            ProviderId::Grok,
            ShellProxyInactiveReason::UnsupportedProvider,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let exe = shell_tree(dir.path());
        let provider = Arc::new(TestProvider::new(provider_id));
        let mut h = common::start_with_tools(dir.path(), vec![provider.clone()], Some(exe)).await;
        let (_, seen) = create_session(&mut h, provider_id).await;
        assert_eq!(
            shell_status(&seen),
            Some(ShellProxyStatus::Inactive(reason)),
            "{provider_id:?}: {seen:?}"
        );
        assert!(provider.spawns.lock().unwrap()[0].shell_wiring.is_none());
    }

    let dir = tempfile::tempdir().unwrap();
    let exe = shell_tree(dir.path());
    let provider = Arc::new(TestProvider::new(ProviderId::Claude));
    let mut h = common::start_with_tools(dir.path(), vec![provider.clone()], Some(exe)).await;
    h.tx.send(ManagerCmd::SetShellProxyEnabled(false)).unwrap();
    let (_, seen) = create_session(&mut h, ProviderId::Claude).await;
    assert_eq!(
        shell_status(&seen),
        Some(ShellProxyStatus::Inactive(
            ShellProxyInactiveReason::Disabled
        )),
        "{seen:?}"
    );
    assert!(provider.spawns.lock().unwrap()[0].shell_wiring.is_none());
}
#[tokio::test]
async fn subagent_shell_run_is_stored_and_strips_raw_output() {
    let dir = tempfile::tempdir().unwrap();
    let exe = shell_tree(dir.path());
    let provider = Arc::new(TestProvider::new(ProviderId::Claude));
    let raw = "cargo test 2>&1 | tail -5";
    let zero = "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n";
    provider.push(Plan {
        raw_command: raw.into(),
        output: zero.into(),
        send_wire: Some(wire_for(raw)),
        leave_wire: None,
        subagent: true,
    });
    let mut h = common::start_with_tools(dir.path(), vec![provider.clone()], Some(exe)).await;
    let (id, _) = create_session(&mut h, ProviderId::Claude).await;
    send_prompt(&mut h, id).await;
    let (_, messages) = h.reader.load_session(id).await.unwrap();
    let result = messages
        .iter()
        .find(|m| m.role == Role::ToolResult && m.tool_use_id.as_deref() == Some("task-1"))
        .expect("top-level task result stored");
    let payload = result.tool_payload_json.as_deref().expect("payload");
    assert!(!payload.contains("RAW_OUT"), "{payload}");
    assert!(!payload.contains("\"out\""), "{payload}");
    let value: serde_json::Value = serde_json::from_str(payload).unwrap();
    let runs = value["xadeSubagentShell"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    let run = &runs[0]["shell_run"];
    assert_eq!(run["v"], 2);
    assert_eq!(run["engine"], "brush");
    assert_eq!(run["pipes"][0]["stages"][0]["cmd"], "cargo test 2>&1");
    assert_eq!(run["pipes"][0]["stages"][0]["zero_tests"], true);
    assert!(run.get("cmd").is_none());
}

/// Review: the old process is slow to stop while the session is reopened and used.
struct SlowStop(TestProvider);
impl AgentProvider for SlowStop {
    fn id(&self) -> ProviderId {
        self.0.id()
    }
    fn display_name(&self) -> &'static str {
        "Test"
    }
    fn models(&self) -> Vec<ModelOption> {
        Vec::new()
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
    fn spawn(&self, cfg: SpawnConfig) -> Result<SessionHandle, ProviderError> {
        let inner = self.0.spawn(cfg)?;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (etx, erx) = mpsc::unbounded_channel();
        let mut events = inner.events;
        let commands = inner.commands;
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    c = rx.recv() => match c {
                        Some(SessionCommand::Shutdown) | None => {
                            tokio::time::sleep(std::time::Duration::from_millis(700)).await;
                            let _ = etx.send(ProviderEvent::Exited { code: Some(0) });
                            break;
                        }
                        Some(c) => { let _ = commands.send(c); }
                    },
                    Some(e) = events.recv() => { let _ = etx.send(e); }
                }
            }
        });
        Ok(SessionHandle {
            commands: tx,
            events: erx,
            instructions_delivered: false,
        })
    }
}

#[tokio::test]
async fn reopen_while_the_old_process_stops_keeps_the_session_wired() {
    let dir = tempfile::tempdir().unwrap();
    let exe = shell_tree(dir.path());
    let provider = Arc::new(SlowStop(TestProvider::new(ProviderId::Claude)));
    let mut h = common::start_with_tools(dir.path(), vec![provider.clone()], Some(exe)).await;
    let (id, _) = create_session(&mut h, ProviderId::Claude).await;
    send_prompt(&mut h, id).await;
    h.tx.send(ManagerCmd::Close { session_id: id }).unwrap();
    h.tx.send(ManagerCmd::Open { session_id: id }).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    send_prompt(&mut h, id).await;
    let wiring = provider
        .0
        .spawns
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .shell_wiring
        .clone()
        .unwrap();
    assert_eq!(provider.0.spawns.lock().unwrap().len(), 2);
    let mut wire = wire_for("echo x");
    wire.start = now_ms();
    wire.end = now_ms();
    assert!(
        send_wire(&wiring, &wire),
        "accepted before the old actor ends"
    );
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert!(
        send_wire(&wiring, &wire),
        "still accepted after the old actor ends"
    );
}
