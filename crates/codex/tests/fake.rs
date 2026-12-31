//! Drives `CodexProvider` against a fake `codex` (tests/fake_codex.py) that replays a
//! recorded fixture (`fixtures/`) or a synthetic one (`tests/fake/`). No network, no tokens.
#![cfg(unix)] // the fake CLI is a Python script reached through a symlink
#![allow(clippy::expect_used)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::time::timeout;
use xade_codex::CodexProvider;
use xade_core::{Effort, ProviderError, ProviderEvent, SessionCommand, SessionHandle, SpawnConfig};

const WAIT: Duration = Duration::from_secs(20);

struct Fake {
    _dir: tempfile::TempDir,
    log: PathBuf,
    provider: CodexProvider,
}

fn fake_with_path(path: String) -> Fake {
    let root = env!("CARGO_MANIFEST_DIR");
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("in.log");
    let bin = dir.path().join("codex");
    std::fs::write(dir.path().join("fixture"), path).expect("fixture path");
    std::os::unix::fs::symlink(format!("{root}/tests/fake_codex.py"), &bin).expect("symlink");
    Fake {
        _dir: dir,
        log,
        provider: CodexProvider::with_binary(bin),
    }
}

fn from_frames(frames: &[Value]) -> Fake {
    let root = env!("CARGO_MANIFEST_DIR");
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("in.log");
    let bin = dir.path().join("codex");
    let fixture = dir.path().join("synthetic.ndjson");
    let text = frames
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&fixture, text + "\n").expect("synthetic fixture");
    std::fs::write(
        dir.path().join("fixture"),
        fixture.to_string_lossy().as_bytes(),
    )
    .expect("fixture path");
    std::os::unix::fs::symlink(format!("{root}/tests/fake_codex.py"), &bin).expect("symlink");
    Fake {
        _dir: dir,
        log,
        provider: CodexProvider::with_binary(bin),
    }
}

fn recorded_frames(name: &str) -> Vec<Value> {
    let root = env!("CARGO_MANIFEST_DIR");
    std::fs::read_to_string(format!("{root}/fixtures/{name}.ndjson"))
        .expect("fixture")
        .lines()
        .map(|l| serde_json::from_str(l).expect("line"))
        .collect()
}

fn after_restart_frames(name: &str) -> Vec<Value> {
    let all = recorded_frames(name);
    let start = all
        .iter()
        .position(|v| {
            v["dir"] == "meta"
                && (v["frame"]["restart"] == true || v["frame"].get("restart").is_some())
        })
        .map(|i| i + 1)
        .expect("restart marker");
    all[start..].to_vec()
}

/// Inserts a `config/read` exchange before the fixture's `thread/start` or `thread/resume`.
fn with_config_read(mut frames: Vec<Value>, response: Value) -> Vec<Value> {
    let idx = frames
        .iter()
        .position(|v| {
            v["dir"] == "in"
                && matches!(
                    v["frame"]["method"].as_str(),
                    Some("thread/start" | "thread/resume")
                )
        })
        .expect("thread request");
    let id = frames[idx]["frame"]["id"].clone();
    let exchange = [
        json!({
            "dir": "in",
            "frame": {"jsonrpc": "2.0", "id": id, "method": "config/read", "params": {}}
        }),
        json!({
            "dir": "out",
            "frame": {"jsonrpc": "2.0", "id": id, "result": response}
        }),
    ];
    frames.splice(idx..idx, exchange);
    frames
}

/// `fixture` is a recorded one (`fixtures/<name>`) or, with a `fake/` prefix, a synthetic one.
fn fixture_path(fixture: &str) -> String {
    let root = env!("CARGO_MANIFEST_DIR");
    match fixture.strip_prefix("fake/") {
        Some(name) => format!("{root}/tests/fake/{name}.ndjson"),
        None => format!("{root}/fixtures/{fixture}.ndjson"),
    }
}

/// See [`fixture_path`] for the names.
fn fake(fixture: &str) -> Fake {
    fake_with_path(fixture_path(fixture))
}

/// Replays only the second process of a two-process fixture (e.g. `resume`).
fn fake_after_restart(fixture: &str) -> Fake {
    let f = fake(fixture);
    f.replay_after_restart(fixture);
    f
}

impl Fake {
    /// Makes the next process replay `fixture`; `file` is `fixture` or `fixture.openai`.
    fn replay(&self, file: &str, fixture: &str) {
        std::fs::write(self._dir.path().join(file), fixture_path(fixture)).expect("fixture path");
    }

    /// Makes the next process replay the second one of a recording.
    fn replay_after_restart(&self, fixture: &str) {
        let after: Vec<_> = after_restart_frames(fixture)
            .iter()
            .map(Value::to_string)
            .collect();
        assert!(!after.is_empty(), "{fixture} has nothing after its restart");
        let slice = self._dir.path().join("slice.ndjson");
        std::fs::write(&slice, after.join("\n") + "\n").expect("write slice");
        let slice = slice.to_string_lossy();
        std::fs::write(self._dir.path().join("fixture"), &*slice).expect("fixture path");
    }

    fn spawn(
        &self,
        model: &str,
        effort: Effort,
        auto: bool,
        resume: Option<&str>,
    ) -> SessionHandle {
        self.spawn_with_instructions(model, effort, auto, resume, None)
    }

    fn spawn_with_instructions(
        &self,
        model: &str,
        effort: Effort,
        auto: bool,
        resume: Option<&str>,
        instructions: Option<&str>,
    ) -> SessionHandle {
        self.provider
            .spawn(SpawnConfig {
                cwd: std::env::temp_dir(),
                model_id: model.into(),
                effort,
                auto_mode: auto,
                resume: resume.map(String::from),
                computer_use: None,
                tools: None,
                instructions: instructions.map(String::from),
            })
            .expect("spawn")
    }

    /// The arguments of each `app-server` started, in order.
    fn args(&self) -> Vec<Vec<String>> {
        std::fs::read_to_string(self._dir.path().join("args.log"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).expect("logged arguments"))
            .collect()
    }

    fn sent(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).expect("logged line"))
            .collect()
    }

    fn methods(&self) -> Vec<String> {
        self.sent()
            .iter()
            .filter_map(|f| f["method"].as_str().map(String::from))
            .collect()
    }
}

async fn until(h: &mut SessionHandle, stop: impl Fn(&ProviderEvent) -> bool) -> Vec<ProviderEvent> {
    let mut out = Vec::new();
    timeout(WAIT, async {
        while let Some(ev) = h.events.recv().await {
            let done = stop(&ev);
            out.push(ev);
            if done {
                return;
            }
        }
        panic!("event channel closed; got {out:?}");
    })
    .await
    .unwrap_or_else(|_| panic!("timed out; got {out:?}"));
    out
}

fn is_turn(e: &ProviderEvent) -> bool {
    matches!(e, ProviderEvent::TurnComplete { .. })
}

fn is_exit(e: &ProviderEvent) -> bool {
    matches!(e, ProviderEvent::Exited { .. })
}

fn send(h: &SessionHandle, c: SessionCommand) {
    h.commands.send(c).expect("send");
}

fn prompt(h: &SessionHandle, text: &str) {
    send(h, SessionCommand::SendPrompt(text.into()));
}

async fn shutdown(h: &mut SessionHandle) -> Vec<ProviderEvent> {
    send(h, SessionCommand::Shutdown);
    until(h, is_exit).await
}

fn errors(evs: &[ProviderEvent]) -> Vec<&str> {
    evs.iter()
        .filter_map(|e| match e {
            ProviderEvent::Error(m) => Some(m.as_str()),
            _ => None,
        })
        .collect()
}

fn turns(evs: &[ProviderEvent]) -> Vec<(bool, bool)> {
    evs.iter()
        .filter_map(|e| match e {
            ProviderEvent::TurnComplete {
                is_error,
                interrupted,
                ..
            } => Some((*is_error, *interrupted)),
            _ => None,
        })
        .collect()
}

async fn wait_for_log(f: &Fake, method: &str) {
    let start = Instant::now();
    while !f.methods().iter().any(|m| m == method) {
        assert!(start.elapsed() < WAIT, "{method} never sent");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn start_and_turn_sends_handshake_then_turn_start() {
    let f = fake("simple_turn");
    let mut h = f.spawn("gpt-6-luna", Effort::Low, false, None);
    prompt(&h, "hello");
    let mut evs = until(&mut h, is_turn).await;
    evs.extend(shutdown(&mut h).await);

    assert!(matches!(
        &evs[0],
        ProviderEvent::Started { provider_session_id, model_id }
            if provider_session_id.len() == 36 && model_id == "gpt-6-luna"
    ));
    assert!(evs.iter().any(|e| matches!(e, ProviderEvent::TextDelta(_))));
    assert!(evs
        .iter()
        .any(|e| matches!(e, ProviderEvent::AssistantText { text } if text == "pong")));
    assert_eq!(turns(&evs), [(false, false)]);
    assert!(matches!(
        evs.last(),
        Some(ProviderEvent::Exited { code: Some(0) })
    ));
    assert_eq!(
        f.methods(),
        ["initialize", "initialized", "thread/start", "turn/start"]
    );
    let sent = f.sent();
    assert_eq!(sent[2]["params"]["approvalPolicy"], "untrusted");
    assert_eq!(sent[2]["params"]["sandbox"], "workspace-write");
    assert_eq!(sent[3]["params"]["effort"], "low");
    assert_eq!(sent[3]["params"]["summary"], "concise");
    assert_eq!(sent[3]["params"]["approvalPolicy"], "untrusted");
    assert_eq!(sent[3]["params"]["input"][0]["text"], "hello");
}

#[tokio::test]
async fn instructions_are_merged_with_users_developer_instructions_for_new_and_resumed_threads() {
    let f = from_frames(&with_config_read(
        recorded_frames("simple_turn"),
        json!({"config": {"developer_instructions": "USER TEXT"}}),
    ));
    let mut h = f.spawn_with_instructions(
        "gpt-6-luna",
        Effort::Default,
        false,
        None,
        Some("[Xade Checks]"),
    );
    assert!(h.instructions_delivered);
    prompt(&h, "hello");
    until(&mut h, is_turn).await;
    shutdown(&mut h).await;
    let sent = f.sent();
    assert_eq!(sent[2]["method"], "config/read");
    assert!(sent[2]["params"]["cwd"].as_str().is_some());
    assert_eq!(sent[3]["method"], "thread/start");
    assert_eq!(
        sent[3]["params"]["developerInstructions"],
        "USER TEXT\n\n[Xade Checks]"
    );
    assert_eq!(sent[4]["params"]["input"][0]["text"], "hello");

    let f = from_frames(&with_config_read(
        recorded_frames("simple_turn"),
        json!({"config": {}}),
    ));
    let mut h = f.spawn_with_instructions(
        "gpt-6-luna",
        Effort::Default,
        false,
        None,
        Some("[Xade Checks]"),
    );
    prompt(&h, "hello");
    until(&mut h, is_turn).await;
    shutdown(&mut h).await;
    let sent = f.sent();
    assert_eq!(sent[3]["method"], "thread/start");
    assert_eq!(sent[3]["params"]["developerInstructions"], "[Xade Checks]");

    // A failed config/read omits ours and leaves the user's config alone.
    let mut frames = recorded_frames("simple_turn");
    let idx = frames
        .iter()
        .position(|v| v["dir"] == "in" && v["frame"]["method"] == "thread/start")
        .expect("thread/start");
    let id = frames[idx]["frame"]["id"].clone();
    frames.splice(
        idx..idx,
        [
            json!({"dir": "in", "frame": {
                "jsonrpc": "2.0", "id": id, "method": "config/read", "params": {}
            }}),
            json!({"dir": "out", "frame": {
                "jsonrpc": "2.0", "id": id, "error": {"code": -32600, "message": "no config"}
            }}),
        ],
    );
    let f = from_frames(&frames);
    let mut h = f.spawn_with_instructions(
        "gpt-6-luna",
        Effort::Default,
        false,
        None,
        Some("[Xade Checks]"),
    );
    assert!(h.instructions_delivered);
    prompt(&h, "hello");
    until(&mut h, is_turn).await;
    shutdown(&mut h).await;
    let sent = f.sent();
    assert_eq!(sent[2]["method"], "config/read");
    assert_eq!(sent[3]["method"], "thread/start");
    assert!(sent[3]["params"].get("developerInstructions").is_none());
    assert_eq!(sent[4]["method"], "turn/start");
    assert_eq!(
        sent[4]["params"]["input"][0]["text"],
        "[Xade Checks]\nhello"
    );

    let f = from_frames(&with_config_read(
        after_restart_frames("resume"),
        json!({"config": {"developer_instructions": "USER TEXT"}}),
    ));
    let mut h = f.spawn_with_instructions(
        "gpt-6-luna",
        Effort::Low,
        false,
        Some("01a21c06-7939-72e2-83a4-242afac400f4"),
        Some("[Xade Checks]"),
    );
    until(&mut h, |e| matches!(e, ProviderEvent::Started { .. })).await;
    prompt(&h, "which word?");
    until(&mut h, is_turn).await;
    shutdown(&mut h).await;
    let sent = f.sent();
    assert_eq!(sent[2]["method"], "config/read");
    assert_eq!(sent[3]["method"], "thread/resume");
    assert_eq!(
        sent[3]["params"]["developerInstructions"],
        "USER TEXT\n\n[Xade Checks]"
    );
}

#[tokio::test]
async fn an_unusable_config_read_shape_falls_back_to_the_first_turn_prompt() {
    let f = from_frames(&with_config_read(
        recorded_frames("simple_turn"),
        json!({"config": {"developer_instructions": 42}}),
    ));
    let mut h = f.spawn_with_instructions(
        "gpt-6-luna",
        Effort::Default,
        false,
        None,
        Some("[Xade Checks]"),
    );
    assert!(h.instructions_delivered);
    prompt(&h, "hello");
    until(&mut h, is_turn).await;
    shutdown(&mut h).await;
    let sent = f.sent();
    assert_eq!(sent[2]["method"], "config/read");
    assert_eq!(sent[3]["method"], "thread/start");
    assert!(sent[3]["params"].get("developerInstructions").is_none());
    assert_eq!(sent[4]["method"], "turn/start");
    assert_eq!(
        sent[4]["params"]["input"][0]["text"],
        "[Xade Checks]\nhello"
    );
}

fn with_rejected_instructions(mut frames: Vec<Value>, code: i64, message: &str) -> Vec<Value> {
    let idx = frames
        .iter()
        .position(|v| v["dir"] == "in" && v["frame"]["method"] == "thread/start")
        .expect("thread/start");
    let request = frames[idx].clone();
    let result = frames[idx + 1].clone();
    let id = request["frame"]["id"].clone();
    let rejection = json!({
        "dir": "out",
        "frame": {"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}
    });
    frames.splice(idx..idx + 2, [request.clone(), rejection, request, result]);
    frames
}

#[tokio::test]
async fn a_thread_rejecting_developer_instructions_retries_once_without_them_and_uses_the_prompt() {
    let f = from_frames(&with_rejected_instructions(
        with_config_read(
            recorded_frames("simple_turn"),
            json!({"config": {"developer_instructions": "USER TEXT"}}),
        ),
        -32602,
        "Invalid params: unknown field developerInstructions",
    ));
    let mut h = f.spawn_with_instructions(
        "gpt-6-luna",
        Effort::Default,
        false,
        None,
        Some("[Xade Checks]"),
    );
    prompt(&h, "hello");
    until(&mut h, is_turn).await;
    shutdown(&mut h).await;
    let sent = f.sent();
    assert_eq!(
        f.methods(),
        [
            "initialize",
            "initialized",
            "config/read",
            "thread/start",
            "thread/start",
            "turn/start"
        ]
    );
    assert_eq!(
        sent[3]["params"]["developerInstructions"],
        "USER TEXT\n\n[Xade Checks]"
    );
    assert!(sent[4]["params"].get("developerInstructions").is_none());
    assert_eq!(
        sent[5]["params"]["input"][0]["text"],
        "[Xade Checks]\nhello"
    );
}

#[tokio::test]
async fn a_second_rejected_thread_request_is_a_normal_error_without_another_retry() {
    let mut frames = with_config_read(recorded_frames("simple_turn"), json!({"config": {}}));
    let idx = frames
        .iter()
        .position(|v| v["dir"] == "in" && v["frame"]["method"] == "thread/start")
        .expect("thread/start");
    let request = frames[idx].clone();
    let id = request["frame"]["id"].clone();
    let reject = |msg: &str| {
        json!({
            "dir": "out",
            "frame": {"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": msg}}
        })
    };
    frames.splice(
        idx..idx + 2,
        [
            request.clone(),
            reject("Invalid params: developerInstructions rejected"),
            request,
            reject("Invalid params: still rejected"),
        ],
    );
    let f = from_frames(&frames);
    let mut h = f.spawn_with_instructions(
        "gpt-6-luna",
        Effort::Default,
        false,
        None,
        Some("[Xade Checks]"),
    );
    prompt(&h, "hello");
    let evs = until(&mut h, is_exit).await;
    let errs = errors(&evs);
    assert_eq!(errs.len(), 1);
    assert!(
        errs[0].starts_with("Codex could not start a thread:"),
        "{errs:?}"
    );
    assert_eq!(
        f.methods(),
        [
            "initialize",
            "initialized",
            "config/read",
            "thread/start",
            "thread/start"
        ],
        "one retry without developerInstructions, no loop"
    );
    let sent = f.sent();
    assert_eq!(sent[3]["params"]["developerInstructions"], "[Xade Checks]");
    assert!(sent[4]["params"].get("developerInstructions").is_none());
}

#[tokio::test]
async fn a_resumed_thread_fallback_prepends_unless_the_prompt_already_has_it() {
    for (prompt_text, want) in [
        ("which word?", "[Xade Checks]\nwhich word?"),
        ("[Xade Checks]\nwhich word?", "[Xade Checks]\nwhich word?"),
    ] {
        let f = from_frames(&with_config_read(
            after_restart_frames("resume"),
            json!({"config": {"developer_instructions": 42}}),
        ));
        let mut h = f.spawn_with_instructions(
            "gpt-6-luna",
            Effort::Low,
            false,
            Some("01a21c06-7939-72e2-83a4-242afac400f4"),
            Some("[Xade Checks]"),
        );
        until(&mut h, |e| matches!(e, ProviderEvent::Started { .. })).await;
        prompt(&h, prompt_text);
        until(&mut h, is_turn).await;
        shutdown(&mut h).await;
        let sent = f.sent();
        assert_eq!(sent[2]["method"], "config/read");
        assert_eq!(sent[3]["method"], "thread/resume");
        assert!(sent[3]["params"].get("developerInstructions").is_none());
        assert_eq!(sent[4]["method"], "turn/start");
        assert_eq!(sent[4]["params"]["input"][0]["text"], want);
    }
}

#[tokio::test]
async fn effort_default_omits_effort_field_in_turn_start() {
    let f = fake("simple_turn");
    let mut h = f.spawn("gpt-6-luna", Effort::Default, true, None);
    prompt(&h, "hello");
    until(&mut h, is_turn).await;
    shutdown(&mut h).await;
    let sent = f.sent();
    assert_eq!(sent[2]["params"]["approvalPolicy"], "never");
    assert!(sent[3]["params"].get("effort").is_none());
    assert_eq!(sent[3]["params"]["approvalPolicy"], "never");
}

#[tokio::test]
async fn no_prompt_creates_no_thread() {
    let f = fake("simple_turn");
    let mut h = f.spawn("gpt-6-luna", Effort::Default, false, None);
    wait_for_log(&f, "initialized").await;
    let evs = shutdown(&mut h).await;
    assert_eq!(evs.len(), 1);
    assert!(matches!(evs[0], ProviderEvent::Exited { code: Some(0) }));
    assert_eq!(f.methods(), ["initialize", "initialized"]);
}

#[tokio::test]
async fn approval_allow_replies_with_numeric_id_and_accept() {
    let f = fake("tool_allow");
    let mut h = f.spawn("gpt-6-luna", Effort::Low, false, None);
    prompt(&h, "run it");
    let evs = until(&mut h, |e| {
        matches!(e, ProviderEvent::PermissionRequest { .. })
    })
    .await;
    let Some(ProviderEvent::PermissionRequest {
        request_id,
        tool_name,
        ..
    }) = evs.last()
    else {
        panic!("no permission request");
    };
    assert_eq!((request_id.as_str(), tool_name.as_str()), ("0", "Bash"));
    send(
        &h,
        SessionCommand::RespondPermission {
            request_id: "0".into(),
            allow: true,
            updated_input: None,
        },
    );
    let rest = until(&mut h, is_turn).await;
    assert!(rest.iter().any(|e| matches!(
        e,
        ProviderEvent::ToolResult {
            is_error: false,
            ..
        }
    )));
    shutdown(&mut h).await;
    let reply = f
        .sent()
        .into_iter()
        .find(|m| m["id"] == 0 && m.get("method").is_none())
        .expect("reply");
    assert_eq!(reply["result"]["decision"], "accept");
}

#[tokio::test]
async fn approval_deny_replies_decline_and_completes_turn() {
    let f = fake("tool_deny");
    let mut h = f.spawn("gpt-6-luna", Effort::Low, false, None);
    prompt(&h, "run it");
    until(&mut h, |e| {
        matches!(e, ProviderEvent::PermissionRequest { .. })
    })
    .await;
    send(
        &h,
        SessionCommand::RespondPermission {
            request_id: "0".into(),
            allow: false,
            updated_input: None,
        },
    );
    let rest = until(&mut h, is_turn).await;
    assert!(rest
        .iter()
        .any(|e| matches!(e, ProviderEvent::ToolResult { is_error: true, .. })));
    assert_eq!(turns(&rest), [(false, false)]);
    shutdown(&mut h).await;
    let reply = f
        .sent()
        .into_iter()
        .find(|m| m["id"] == 0 && m.get("method").is_none())
        .expect("reply");
    assert_eq!(reply["result"]["decision"], "decline");
}

#[tokio::test]
async fn file_change_approval_works_and_auto_toggle_accepts_pending() {
    let f = fake("edit");
    let mut h = f.spawn("gpt-6-luna", Effort::Low, false, None);
    prompt(&h, "create hello.txt");
    let evs = until(&mut h, |e| {
        matches!(e, ProviderEvent::PermissionRequest { .. })
    })
    .await;
    assert!(matches!(
        evs.last(),
        Some(ProviderEvent::PermissionRequest { tool_name, .. }) if tool_name == "Write"
    ));
    // Toggling Auto ON while an approval is pending accepts it immediately.
    send(&h, SessionCommand::SetAutoMode(true));
    let rest = until(&mut h, is_turn).await;
    assert_eq!(turns(&rest), [(false, false)]);
    shutdown(&mut h).await;
    let reply = f
        .sent()
        .into_iter()
        .find(|m| m["id"] == 0 && m.get("method").is_none())
        .expect("reply");
    assert_eq!(reply["result"]["decision"], "accept");
}

#[tokio::test]
async fn interrupt_mid_stream_sends_turn_interrupt_and_keeps_text() {
    let f = fake("interrupt");
    let mut h = f.spawn("gpt-6-luna", Effort::Low, false, None);
    prompt(&h, "write essay");
    until(&mut h, |e| matches!(e, ProviderEvent::TextDelta(_))).await;
    send(&h, SessionCommand::Interrupt);
    let evs = until(&mut h, is_turn).await;
    assert_eq!(turns(&evs), [(false, true)]);
    assert!(evs
        .iter()
        .any(|e| matches!(e, ProviderEvent::AssistantText { text } if text.starts_with('#'))));
    shutdown(&mut h).await;
    assert!(f.methods().iter().any(|m| m == "turn/interrupt"));
}

#[tokio::test]
async fn a_prompt_right_after_stop_never_steers_the_dying_turn() {
    let f = fake("interrupt");
    let mut h = f.spawn("gpt-6-luna", Effort::Low, false, None);
    prompt(&h, "write essay");
    until(&mut h, |e| matches!(e, ProviderEvent::TextDelta(_))).await;
    send(&h, SessionCommand::Interrupt);
    prompt(&h, "next question");
    let evs = until(&mut h, is_turn).await;
    assert_eq!(turns(&evs), [(false, true)]);
    shutdown(&mut h).await;
    assert!(
        !f.methods().iter().any(|m| m == "turn/steer"),
        "{:?}",
        f.methods()
    );
}

#[tokio::test]
async fn interrupt_with_pending_permission_sends_only_turn_interrupt() {
    let f = fake("interrupt_pending_permission");
    let mut h = f.spawn("gpt-6-luna", Effort::Low, false, None);
    prompt(&h, "run it");
    until(&mut h, |e| {
        matches!(e, ProviderEvent::PermissionRequest { .. })
    })
    .await;
    send(&h, SessionCommand::Interrupt);
    let evs = until(&mut h, is_turn).await;
    assert_eq!(turns(&evs), [(false, true)]);
    shutdown(&mut h).await;
    assert_eq!(
        f.methods(),
        [
            "initialize",
            "initialized",
            "thread/start",
            "turn/start",
            "turn/interrupt"
        ]
    );
    // No approval reply was sent for id 0.
    assert!(!f
        .sent()
        .iter()
        .any(|m| m["id"] == 0 && m.get("method").is_none()));
}

#[tokio::test]
async fn interrupt_before_thread_exists_completes_without_creating_thread() {
    let f = fake("fake/early_interrupt");
    let mut h = f.spawn("gpt-6-luna", Effort::Low, false, None);
    prompt(&h, "hello");
    send(&h, SessionCommand::Interrupt);
    let evs = until(&mut h, is_turn).await;
    assert_eq!(turns(&evs), [(false, true)]);
    shutdown(&mut h).await;
    assert!(!f.methods().iter().any(|m| m == "thread/start"));
}

#[tokio::test]
async fn interrupt_before_turn_start_returns_cancels_once_turn_id_arrives() {
    let f = fake("fake/interrupt_during_turn_start");
    let mut h = f.spawn("gpt-6-luna", Effort::Low, false, None);
    prompt(&h, "hello");
    wait_for_log(&f, "turn/start").await;
    send(&h, SessionCommand::Interrupt);
    let evs = until(&mut h, is_turn).await;
    assert_eq!(turns(&evs), [(false, true)]);
    shutdown(&mut h).await;
    assert_eq!(
        f.methods(),
        [
            "initialize",
            "initialized",
            "thread/start",
            "turn/start",
            "turn/interrupt"
        ]
    );
}

#[tokio::test]
async fn approval_arriving_after_stop_is_declined_and_never_shown() {
    let f = fake("fake/late_permission");
    let mut h = f.spawn("gpt-6-luna", Effort::Low, false, None);
    prompt(&h, "run");
    wait_for_log(&f, "turn/start").await;
    // Wait briefly so turn/started sets active_turn_id before Interrupt.
    tokio::time::sleep(Duration::from_millis(100)).await;
    send(&h, SessionCommand::Interrupt);
    let evs = until(&mut h, is_turn).await;
    assert_eq!(turns(&evs), [(false, true)]);
    assert!(!evs
        .iter()
        .any(|e| matches!(e, ProviderEvent::PermissionRequest { .. })));
    shutdown(&mut h).await;
    let reply = f
        .sent()
        .into_iter()
        .find(|m| m["id"] == 7 && m.get("method").is_none())
        .expect("late reply");
    assert_eq!(reply["result"]["decision"], "decline");
}

#[tokio::test]
async fn steer_sends_turn_steer_and_ends_with_one_turn_complete() {
    let f = fake("steer");
    let mut h = f.spawn("gpt-6-luna", Effort::Low, false, None);
    prompt(&h, "count");
    until(&mut h, |e| matches!(e, ProviderEvent::TextDelta(_))).await;
    prompt(&h, "stop and say steered");
    let evs = until(&mut h, is_turn).await;
    assert_eq!(turns(&evs), [(false, false)]);
    assert!(evs
        .iter()
        .any(|e| matches!(e, ProviderEvent::AssistantText { text } if text == "steered")));
    shutdown(&mut h).await;
    assert_eq!(
        f.methods(),
        [
            "initialize",
            "initialized",
            "thread/start",
            "turn/start",
            "turn/steer"
        ]
    );
}

#[tokio::test]
async fn steer_error_falls_back_to_a_fresh_turn_start() {
    let f = fake("fake/steer_fallback");
    let mut h = f.spawn("gpt-6-luna", Effort::Low, false, None);
    prompt(&h, "first");
    until(&mut h, |e| matches!(e, ProviderEvent::TextDelta(_))).await;
    prompt(&h, "second");
    let evs1 = until(&mut h, is_turn).await;
    assert_eq!(turns(&evs1), [(false, false)]);
    let evs2 = until(&mut h, is_turn).await;
    assert_eq!(turns(&evs2), [(false, false)]);
    assert!(evs2
        .iter()
        .any(|e| matches!(e, ProviderEvent::AssistantText { text } if text == "two")));
    shutdown(&mut h).await;
    assert_eq!(
        f.methods(),
        [
            "initialize",
            "initialized",
            "thread/start",
            "turn/start",
            "turn/steer",
            "turn/start"
        ]
    );
}

#[tokio::test]
async fn resume_sends_thread_resume_immediately_with_exclude_turns() {
    let f = fake_after_restart("resume");
    let mut h = f.spawn(
        "gpt-6-luna",
        Effort::Low,
        false,
        Some("01a21c06-7939-72e2-83a4-242afac400f4"),
    );
    until(&mut h, |e| matches!(e, ProviderEvent::Started { .. })).await;
    prompt(&h, "which word?");
    let evs = until(&mut h, is_turn).await;
    assert!(evs
        .iter()
        .any(|e| matches!(e, ProviderEvent::AssistantText { text } if text == "walrus")));
    shutdown(&mut h).await;
    assert_eq!(
        f.methods(),
        ["initialize", "initialized", "thread/resume", "turn/start"]
    );
    let sent = f.sent();
    assert_eq!(sent[2]["params"]["excludeTurns"], true);
    assert_eq!(
        sent[2]["params"]["threadId"],
        "01a21c06-7939-72e2-83a4-242afac400f4"
    );
}

#[tokio::test]
async fn bad_resume_reports_error_and_exits() {
    let f = fake("bad_resume");
    let mut h = f.spawn(
        "gpt-6-luna",
        Effort::Low,
        false,
        Some("00000000-0000-0000-0000-000000000000"),
    );
    prompt(&h, "hello");
    let evs = until(&mut h, is_exit).await;
    let errs = errors(&evs);
    assert_eq!(errs.len(), 1);
    assert!(errs[0].starts_with("Could not resume the Codex thread:"));
    assert_eq!(turns(&evs), [(true, false)]);
    assert_eq!(f.methods(), ["initialize", "initialized", "thread/resume"]);
}

#[tokio::test]
async fn unsupported_server_request_gets_32601() {
    let f = fake("fake/unknown_request");
    let mut h = f.spawn("gpt-6-luna", Effort::Low, false, None);
    prompt(&h, "hello");
    let evs = until(&mut h, is_turn).await;
    assert_eq!(turns(&evs), [(false, false)]);
    shutdown(&mut h).await;
    let reply = f
        .sent()
        .into_iter()
        .find(|m| m["id"] == 99 && m.get("method").is_none())
        .expect("reply to 99");
    assert_eq!(reply["error"]["code"], -32601);
}

#[tokio::test]
async fn crash_mid_turn_emits_error_turn_complete_and_exited() {
    let f = fake("fake/crash_mid_turn");
    let mut h = f.spawn("gpt-6-luna", Effort::Low, false, None);
    prompt(&h, "hello");
    let evs = until(&mut h, is_exit).await;
    assert!(evs
        .iter()
        .any(|e| matches!(e, ProviderEvent::AssistantText { text } if text == "partial")));
    assert!(errors(&evs).iter().any(|m| m.contains("boom")));
    assert_eq!(turns(&evs), [(true, false)]);
    assert!(matches!(
        evs.last(),
        Some(ProviderEvent::Exited { code: Some(3) })
    ));
}

#[tokio::test]
async fn hanging_child_is_terminated_within_five_seconds() {
    let f = fake("fake/hang");
    let mut h = f.spawn("gpt-6-luna", Effort::Low, false, None);
    wait_for_log(&f, "initialized").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let start = Instant::now();
    let evs = shutdown(&mut h).await;
    assert!(start.elapsed() >= Duration::from_secs(3));
    assert!(start.elapsed() < Duration::from_secs(7));
    assert!(errors(&evs).is_empty());
    assert!(matches!(
        evs.last(),
        Some(ProviderEvent::Exited { code: None })
    ));
}

fn process_gone(pid: u32) -> bool {
    let out = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("ps");
    let stat = String::from_utf8_lossy(&out.stdout);
    stat.trim().is_empty() || stat.trim().starts_with('Z')
}

async fn background_pid(f: &Fake) -> u32 {
    let path = f.log.with_file_name("bg.pid");
    let start = Instant::now();
    loop {
        if let Some(pid) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            return pid;
        }
        assert!(start.elapsed() < WAIT, "the fake never started its sleep");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn assert_reaped_soon(pid: u32) {
    let start = Instant::now();
    while !process_gone(pid) {
        if start.elapsed() > Duration::from_secs(5) {
            // SAFETY: plain syscall on a pid the fake started.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGKILL);
            }
            panic!("process {pid} outlived the session");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn clean_shutdown_kills_background_processes_in_child_group() {
    let f = fake("fake/orphan_clean");
    let mut h = f.spawn("gpt-6-luna", Effort::Low, false, None);
    let pid = background_pid(&f).await;
    assert!(!process_gone(pid));
    shutdown(&mut h).await;
    assert_reaped_soon(pid).await;
}

#[tokio::test]
async fn unexpected_exit_kills_background_processes_in_child_group() {
    let f = fake("fake/orphan_crash");
    let mut h = f.spawn("gpt-6-luna", Effort::Low, false, None);
    let pid = background_pid(&f).await;
    until(&mut h, is_exit).await;
    assert_reaped_soon(pid).await;
}

#[test]
fn preflight_populates_models_default_and_account_label() {
    let f = fake("fake/preflight_ok");
    assert_eq!(f.provider.preflight(), Ok(()));
    assert_eq!(f.provider.account_label().as_deref(), Some("API key"));
    assert_eq!(f.provider.default_model(), "gpt-6.2-sol");
    let ids: Vec<_> = f.provider.models().into_iter().map(|m| m.id).collect();
    assert_eq!(ids, ["gpt-6.2-sol", "gpt-5.5"]);
    assert_eq!(
        f.methods(),
        [
            "initialize",
            "initialized",
            "account/read",
            "model/list",
            "config/read",
        ]
    );
}

/// `(id, label)` of every model `f` offers.
fn listed(f: &Fake) -> Vec<(String, String)> {
    let models = f.provider.models().into_iter();
    models.map(|m| (m.id, m.label)).collect()
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    let owned = list.iter();
    owned.map(|&(a, b)| (a.into(), b.into())).collect()
}

/// The `thread/start` or `thread/resume` params a session of `model` sends.
async fn thread_params(f: &Fake, model: &str, resume: Option<&str>) -> Value {
    std::fs::remove_file(&f.log).expect("clear the log");
    f.replay("fixture", "simple_turn");
    let mut h = f.spawn(model, Effort::Default, false, resume);
    if resume.is_none() {
        prompt(&h, "hi");
    }
    let method = if resume.is_some() {
        "thread/resume"
    } else {
        "thread/start"
    };
    wait_for_log(f, method).await;
    shutdown(&mut h).await;
    let sent = f.sent().into_iter().find(|m| m["method"] == method);
    sent.expect("thread request")["params"].clone()
}

/// The file a session's process was given as its model catalog.
fn catalog_argument(args: &[String]) -> Option<PathBuf> {
    let mut args = args.iter();
    let file = args.find_map(|a| a.strip_prefix("model_catalog_json="))?;
    Some(serde_json::from_str(file).expect("a quoted path"))
}

const SOL: (&str, &str) = ("gpt-6.2-sol", "GPT-6.2-Sol");
const GLM: (&str, &str) = ("zai/glm-5.3", "GLM 5.3");

#[tokio::test]
async fn every_configured_model_provider_is_listed_and_serves_its_own_models() {
    let f = fake("fake/providers_default_openai");
    assert_eq!(f.provider.preflight(), Ok(()));
    // Codex can be used already: the gateway was not even asked.
    assert_eq!(listed(&f), pairs(&[SOL]));
    assert!(f.provider.models_missing());
    assert_eq!(f.args().len(), 1);

    f.provider.load_missing_models();
    assert!(!f.provider.models_missing());
    assert_eq!(
        listed(&f),
        pairs(&[SOL, GLM, ("openai/gpt-6.2-sol", "openai/gpt-6.2-sol")])
    );
    assert_eq!(f.provider.default_model(), "gpt-6.2-sol");
    for (model, provider) in [(GLM.0, "gateway"), (SOL.0, "openai")] {
        let params = thread_params(&f, model, None).await;
        assert_eq!(params["model"], model);
        assert_eq!(params["modelProvider"], provider);
        // A started conversation keeps its own, whatever its model.
        let params = thread_params(&f, model, Some("t1")).await;
        assert_eq!(params["model"], model);
        assert_eq!(params.get("modelProvider"), None);
    }
}

#[tokio::test]
async fn openai_models_join_another_default_provider_only_when_signed_in() {
    let gateway = [GLM, ("openai/gpt-6.2-sol", "GPT-6.2 Sol")];
    // With one catalog for every provider, OpenAI's models need Codex's own.
    for (fixture, one_catalog) in [
        ("fake/providers_default_gateway", false),
        ("fake/providers_one_catalog", true),
    ] {
        let f = fake(fixture);
        f.replay("fixture.openai", "fake/openai_signed_out");
        assert_eq!(f.provider.preflight(), Ok(()));
        f.provider.load_missing_models();
        assert_eq!(listed(&f), pairs(&gateway));
        assert!(!f.provider.models_missing(), "there is nothing to ask for");

        let f = fake(fixture);
        f.replay("fixture.openai", "fake/openai_signed_in");
        assert_eq!(f.provider.preflight(), Ok(()));
        assert_eq!(listed(&f), pairs(&gateway));
        f.provider.load_missing_models();
        assert_eq!(
            listed(&f),
            pairs(&[GLM, ("openai/gpt-6.2-sol", "openai/gpt-6.2-sol"), SOL])
        );
        assert_eq!(f.provider.default_model(), GLM.0);
        for (model, provider, needs_catalog) in [
            (SOL.0, "openai", one_catalog),
            (GLM.0, "gateway", false),
            (SOL.0, "openai", one_catalog),
        ] {
            for resume in [None, Some("t1")] {
                let params = thread_params(&f, model, resume).await;
                let named = resume.is_none().then_some(provider);
                assert_eq!(params.get("modelProvider"), named.map(Value::from).as_ref());
                let catalog = catalog_argument(f.args().last().expect("a process"));
                assert_eq!(catalog.is_some(), needs_catalog, "{model} {fixture}");
                if let Some(file) = catalog {
                    let text = std::fs::read_to_string(&file).expect("catalog");
                    assert!(text.contains("fake"));
                    // As the system may do with a temp file: the next session writes it again.
                    std::fs::remove_file(file).expect("remove the catalog");
                }
            }
        }
    }
}

/// OpenAI (the default) and the gateway both list `gpt-6-luna`, and the recorded thread started on
/// the gateway.
#[tokio::test]
async fn a_started_session_resumes_when_two_providers_list_its_model() {
    let f = fake("fake/providers_shared_model");
    assert_eq!(f.provider.preflight(), Ok(()));
    f.provider.load_missing_models();
    let params = thread_params(&f, "gpt-6-luna", None).await;
    assert_eq!(params["modelProvider"], "openai", "a new one names it");
    let params = thread_params(&f, "gpt-6-luna", Some("t1")).await;
    assert_eq!(params.get("modelProvider"), None);
    assert_eq!(params["model"], "gpt-6-luna");

    f.replay_after_restart("shared_model");
    let mut h = f.spawn("gpt-6-luna", Effort::Default, false, Some("t1"));
    prompt(&h, "hi again");
    let evs = until(&mut h, is_turn).await;
    assert!(evs
        .iter()
        .any(|e| matches!(e, ProviderEvent::Started { .. })));
    // The recorded gateway answers no prompt. That is the only complaint.
    let errors = errors(&evs);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("501 Not Implemented"), "{errors:?}");
    shutdown(&mut h).await;
}

#[tokio::test]
async fn a_started_thread_that_fails_with_another_providers_model_says_why() {
    let f = fake("fake/providers_default_openai");
    assert_eq!(f.provider.preflight(), Ok(()));
    f.provider.load_missing_models();
    f.replay_after_restart("provider_change");
    let mut h = f.spawn(SOL.0, Effort::Default, false, Some("t1"));
    prompt(&h, "hi again");
    let evs = until(&mut h, is_turn).await;
    let errors = errors(&evs);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors[0].contains("501 Not Implemented"), "{errors:?}");
    assert!(errors[1].contains("another model provider"), "{errors:?}");
    shutdown(&mut h).await;
}

/// The gateway is the default and the threads are on it. OpenAI's list fails the first time.
#[tokio::test]
async fn a_turn_that_fails_while_the_list_with_its_model_is_missing_says_why() {
    let f = fake("fake/providers_default_gateway");
    f.replay("fixture.openai", "fake/openai_fails_once");
    assert_eq!(f.provider.preflight(), Ok(()));
    f.provider.load_missing_models();
    assert!(f.provider.models_missing());
    f.replay("fixture", "provider_change");
    let mut h = f.spawn(SOL.0, Effort::Default, false, None);
    prompt(&h, "hi");
    let evs = until(&mut h, is_turn).await;
    let errors_now = errors(&evs);
    assert_eq!(errors_now.len(), 2, "{errors_now:?}");
    assert!(errors_now[1].contains("the model list of openai"));
    shutdown(&mut h).await;

    // The list may come once the session has started.
    f.replay_after_restart("provider_change");
    let mut h = f.spawn(SOL.0, Effort::Default, false, Some("t1"));
    until(&mut h, |e| matches!(e, ProviderEvent::Started { .. })).await;
    f.provider.load_missing_models();
    assert!(!f.provider.models_missing());
    prompt(&h, "hi again");
    let evs = until(&mut h, is_turn).await;
    let errors_now = errors(&evs);
    assert_eq!(errors_now.len(), 2, "{errors_now:?}");
    assert!(errors_now[1].contains("another model provider"));
    shutdown(&mut h).await;
}

#[tokio::test]
async fn a_list_that_fails_or_comes_empty_is_asked_for_again() {
    let f = fake("fake/providers_list_fails");
    assert_eq!(f.provider.preflight(), Ok(()));
    // An error, and then the empty list Codex gives for a gateway it cannot reach.
    for _ in 0..2 {
        f.provider.load_missing_models();
        assert_eq!(listed(&f), pairs(&[SOL]));
        assert!(f.provider.models_missing());
    }
    let params = thread_params(&f, SOL.0, None).await;
    assert_eq!(params.get("modelProvider"), None);

    let f = fake("fake/providers_list_fails");
    assert_eq!(f.provider.preflight(), Ok(()));
    for _ in 0..3 {
        f.provider.load_missing_models();
    }
    assert_eq!(listed(&f), pairs(&[SOL, GLM]));
    assert!(!f.provider.models_missing());
    let processes = f.args().len();
    f.provider.load_missing_models();
    assert_eq!(f.args().len(), processes, "nothing is left to ask for");
}

#[tokio::test]
async fn a_provider_that_does_not_answer_delays_no_other() {
    let f = fake("fake/providers_one_slow");
    assert_eq!(f.provider.preflight(), Ok(()));
    std::thread::scope(|scope| {
        scope.spawn(|| f.provider.load_missing_models());
        let start = Instant::now();
        while listed(&f) != pairs(&[SOL, GLM]) {
            assert!(start.elapsed() < WAIT, "the list never came");
            std::thread::sleep(Duration::from_millis(5));
        }
        // Only now does the slow one answer the request it had from the start.
        std::fs::write(f.log.with_file_name("go"), "").expect("go");
    });
    assert_eq!(listed(&f), pairs(&[SOL, GLM, ("slow/one", "Slow One")]));
    assert!(!f.provider.models_missing());
    for (model, provider) in [(GLM.0, "live"), ("slow/one", "slow")] {
        let params = thread_params(&f, model, None).await;
        assert_eq!(params["modelProvider"], provider, "{model}");
    }
}

#[tokio::test]
async fn a_default_list_that_fails_is_asked_again_of_the_configs_provider() {
    let f = fake("fake/providers_default_list_fails");
    f.replay("fixture.openai", "fake/openai_signed_in");
    assert_eq!(f.provider.preflight(), Ok(()));
    assert!(f.provider.models_missing());
    f.provider.load_missing_models();
    assert_eq!(listed(&f), pairs(&[GLM, SOL]));
    assert_eq!(f.provider.default_model(), GLM.0);
    let params = thread_params(&f, SOL.0, None).await;
    assert_eq!(params["modelProvider"], "openai");
}

#[tokio::test]
async fn a_session_whose_model_is_still_to_be_listed_starts_once_it_is() {
    let f = fake("fake/providers_one_catalog");
    f.replay("fixture.openai", "fake/openai_signed_in");
    assert_eq!(f.provider.preflight(), Ok(()));
    f.replay("fixture", "simple_turn");
    let mut h = f.spawn(SOL.0, Effort::Default, false, None);
    prompt(&h, "hi");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(f.args().len(), 1, "only the preflight's process so far");

    f.provider.load_missing_models();
    let evs = until(&mut h, is_turn).await;
    assert_eq!(turns(&evs), [(false, false)]);
    assert!(catalog_argument(f.args().last().expect("a process")).is_some());
    let sent = f.sent().into_iter().find(|m| m["method"] == "thread/start");
    assert_eq!(
        sent.expect("thread/start")["params"]["modelProvider"],
        "openai"
    );
    shutdown(&mut h).await;
}

#[tokio::test]
async fn a_session_of_a_model_in_no_list_starts_when_it_has_work_to_do() {
    let f = fake("fake/providers_list_fails");
    assert_eq!(f.provider.preflight(), Ok(()));
    f.replay("fixture", "simple_turn");

    // Stop drops the prompt that waits, and closing ends a session that has no process.
    let mut h = f.spawn("gpt-7", Effort::Default, false, None);
    prompt(&h, "hi");
    send(&h, SessionCommand::Interrupt);
    let evs = until(&mut h, is_turn).await;
    assert_eq!(turns(&evs), [(false, true)]);
    let evs = shutdown(&mut h).await;
    assert!(matches!(evs[..], [ProviderEvent::Exited { code: Some(0) }]));
    assert_eq!(f.args().len(), 1, "only the preflight's process");

    f.replay("fixture", "fake/providers_list_fails");
    f.provider.load_missing_models();
    f.replay("fixture", "simple_turn");
    let mut h = f.spawn("gpt-7", Effort::Default, false, None);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(f.args().len(), 2, "its list may still come");
    prompt(&h, "hi");
    let evs = until(&mut h, is_turn).await;
    assert_eq!(turns(&evs), [(false, false)]);
    let sent = f.sent().into_iter().find(|m| m["method"] == "thread/start");
    let sent = sent.expect("thread/start");
    assert_eq!(sent["params"]["model"], "gpt-7");
    assert_eq!(sent["params"].get("modelProvider"), None);
    shutdown(&mut h).await;
}

#[test]
fn preflight_returns_not_logged_in_when_account_is_null() {
    let f = fake("fake/preflight_not_logged_in");
    assert_eq!(f.provider.preflight(), Err(ProviderError::NotLoggedIn));
    assert_eq!(f.provider.account_label(), None);
}

#[test]
fn delete_session_waits_for_response_and_treats_no_rollout_as_ok() {
    let ok = fake("fake/delete_ok");
    assert_eq!(ok.provider.delete_session("t1"), Ok(()));
    assert_eq!(ok.methods(), ["initialize", "initialized", "thread/delete"]);

    let missing = fake("fake/delete_missing");
    assert_eq!(missing.provider.delete_session("missing"), Ok(()));
}

#[test]
fn quota_returns_empty_on_api_key_error_and_groups_on_success() {
    let err = fake("fake/quota_api_key");
    assert_eq!(err.provider.quota(), Ok(vec![]));
    assert_eq!(
        err.methods(),
        ["initialize", "initialized", "account/rateLimits/read"]
    );

    let ok = fake("fake/quota_ok");
    let groups = ok.provider.quota().expect("quota");
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].name, "");
    assert_eq!(groups[0].windows.len(), 2);
    assert_eq!(groups[0].windows[0].utilization_pct, 35.0);
    assert_eq!(groups[0].windows[1].utilization_pct, 12.0);
}

#[test]
fn import_sessions_pages_thread_list_and_skips_xade_ephemeral_and_subagents() {
    let f = fake("fake/import_pages");
    let imported = f.provider.import_sessions();
    assert_eq!(imported.len(), 2);
    assert_eq!(imported[0].provider_session_id, "t-keep-1");
    assert_eq!(imported[0].title, "First kept");
    assert_eq!(imported[0].model_id, "gpt-6.2-sol");
    assert_eq!(imported[0].messages.len(), 2);

    assert_eq!(imported[1].provider_session_id, "t-keep-2");
    assert_eq!(imported[1].title, "second kept prompt");
    assert_eq!(imported[1].model_id, "gpt-6-luna");
    assert_eq!(imported[1].messages.len(), 2);

    assert_eq!(
        f.methods(),
        [
            "initialize",
            "initialized",
            "thread/list",
            "thread/list",
            "thread/read",
            "thread/read",
        ]
    );
    let sent = f.sent();
    assert_eq!(
        sent[2]["params"]["sourceKinds"],
        serde_json::json!(["cli", "vscode", "exec", "appServer"])
    );
    assert!(sent[2]["params"].get("cursor").is_none());
    assert_eq!(sent[3]["params"]["cursor"], "page-2");
    assert_eq!(sent[4]["params"]["threadId"], "t-keep-1");
    assert_eq!(sent[4]["params"]["includeTurns"], true);
    assert_eq!(sent[5]["params"]["threadId"], "t-keep-2");
    assert_eq!(sent[5]["params"]["includeTurns"], true);
}

/// A `computer` call replayed from the real CLI: Auto off asks the user, Auto on answers itself,
/// and both answer the elicitation in its own shape.
#[tokio::test]
async fn computer_approvals_answer_the_elicitation() {
    for auto in [false, true] {
        let f = fake("computer");
        let mut h = f.spawn("fake", Effort::Default, auto, None);
        prompt(&h, "use the computer tool");
        if !auto {
            let evs = until(&mut h, |e| {
                matches!(e, ProviderEvent::PermissionRequest { .. })
            })
            .await;
            let Some(ProviderEvent::PermissionRequest {
                request_id,
                tool_name,
                ..
            }) = evs.last()
            else {
                panic!("{evs:?}");
            };
            assert_eq!(tool_name, "mcp__xade_computer__computer");
            send(
                &h,
                SessionCommand::RespondPermission {
                    request_id: request_id.clone(),
                    allow: true,
                    updated_input: None,
                },
            );
        }
        let rest = until(&mut h, is_turn).await;
        assert!(!rest
            .iter()
            .any(|e| matches!(e, ProviderEvent::PermissionRequest { .. })));
        shutdown(&mut h).await;
        let reply = f
            .sent()
            .into_iter()
            .find(|m| m["id"] == 0 && m.get("method").is_none())
            .expect("reply");
        assert_eq!(reply["result"]["action"], "accept", "auto={auto}");
    }
}
