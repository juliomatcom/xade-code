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

/// Takes only the lines after `meta {"restart": true}` from a two-process fixture (e.g. `resume`).
fn fake_after_restart(fixture: &str) -> Fake {
    let root = env!("CARGO_MANIFEST_DIR");
    let full =
        std::fs::read_to_string(format!("{root}/fixtures/{fixture}.ndjson")).expect("fixture");
    let after: Vec<&str> = full
        .lines()
        .skip_while(|l| !l.contains(r#""restart": true"#) && !l.contains(r#""restart":true"#))
        .skip(1)
        .collect();
    assert!(!after.is_empty(), "{fixture} has no restart marker");
    let dir = tempfile::tempdir().expect("tempdir");
    let slice = dir.path().join("slice.ndjson");
    std::fs::write(&slice, after.join("\n") + "\n").expect("write slice");
    let log = dir.path().join("in.log");
    let bin = dir.path().join("codex");
    std::fs::write(dir.path().join("fixture"), slice.to_string_lossy().as_ref())
        .expect("fixture path");
    std::os::unix::fs::symlink(format!("{root}/tests/fake_codex.py"), &bin).expect("symlink");
    Fake {
        _dir: dir,
        log,
        provider: CodexProvider::with_binary(bin),
    }
}

impl Fake {
    /// Makes the next process replay `fixture`; `file` is `fixture` or `fixture.openai`.
    fn replay(&self, file: &str, fixture: &str) {
        std::fs::write(self._dir.path().join(file), fixture_path(fixture)).expect("fixture path");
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

#[tokio::test]
async fn every_configured_model_provider_is_listed_and_serves_its_own_models() {
    let f = fake("fake/providers_default_openai");
    assert_eq!(f.provider.preflight(), Ok(()));
    assert_eq!(
        listed(&f),
        pairs(&[
            ("gpt-6.2-sol", "GPT-6.2-Sol"),
            ("zai/glm-5.3", "GLM 5.3"),
            ("openai/gpt-6.2-sol", "openai/gpt-6.2-sol"),
        ])
    );
    assert_eq!(f.provider.default_model(), "gpt-6.2-sol");
    for resume in [None, Some("t1")] {
        for (model, provider) in [("zai/glm-5.3", "gateway"), ("gpt-6.2-sol", "openai")] {
            let params = thread_params(&f, model, resume).await;
            assert_eq!(params["model"], model);
            assert_eq!(params["modelProvider"], provider, "resume={resume:?}");
        }
    }
}

#[tokio::test]
async fn openai_models_join_another_default_provider_only_when_signed_in() {
    let gateway = [
        ("zai/glm-5.3", "GLM 5.3"),
        ("openai/gpt-6.2-sol", "GPT-6.2 Sol"),
    ];
    // With one catalog for every provider, OpenAI's models need Codex's own.
    for (fixture, one_catalog) in [
        ("fake/providers_default_gateway", false),
        ("fake/providers_one_catalog", true),
    ] {
        let f = fake(fixture);
        f.replay("fixture.openai", "fake/openai_signed_out");
        assert_eq!(f.provider.preflight(), Ok(()));
        assert_eq!(listed(&f), pairs(&gateway));

        let f = fake(fixture);
        f.replay("fixture.openai", "fake/openai_signed_in");
        assert_eq!(f.provider.preflight(), Ok(()));
        assert_eq!(
            listed(&f),
            pairs(&[
                gateway[0],
                ("openai/gpt-6.2-sol", "openai/gpt-6.2-sol"),
                ("gpt-6.2-sol", "GPT-6.2-Sol"),
            ])
        );
        assert_eq!(f.provider.default_model(), "zai/glm-5.3");
        let own_catalog = |args: &[String]| {
            let file = args
                .iter()
                .find_map(|a| a.strip_prefix("model_catalog_json="))?;
            let file: String = serde_json::from_str(file).expect("a quoted path");
            let text = std::fs::read_to_string(&file).expect("catalog");
            // As the system may do with a temp file: the next session writes it again.
            std::fs::remove_file(file).expect("remove the catalog");
            Some(text)
        };
        for (model, provider, needs_catalog) in [
            ("gpt-6.2-sol", "openai", one_catalog),
            ("zai/glm-5.3", "gateway", false),
            ("gpt-6.2-sol", "openai", one_catalog),
        ] {
            let params = thread_params(&f, model, None).await;
            assert_eq!(params["modelProvider"], provider);
            let catalog = own_catalog(f.args().last().expect("a process"));
            assert_eq!(catalog.is_some(), needs_catalog, "{model} {fixture}");
            assert!(catalog.is_none_or(|c| c.contains("fake")));
        }
    }
}

#[tokio::test]
async fn a_started_thread_refuses_another_model_provider_in_plain_words() {
    let f = fake_after_restart("provider_change");
    let mut h = f.spawn("gpt-6-luna", Effort::Default, false, Some("t1"));
    let evs = until(&mut h, is_exit).await;
    let errors = errors(&evs);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("another model provider"), "{errors:?}");
}

#[tokio::test]
async fn a_failing_provider_list_leaves_codex_as_it_was() {
    let f = fake("fake/providers_list_fails");
    assert_eq!(f.provider.preflight(), Ok(()));
    assert_eq!(listed(&f), pairs(&[("gpt-6.2-sol", "GPT-6.2-Sol")]));
    let params = thread_params(&f, "gpt-6.2-sol", None).await;
    assert!(params.get("modelProvider").is_none());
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
