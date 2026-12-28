//! Drives `CopilotProvider::spawn` against a fake `copilot` (tests/fake_copilot.py) that replays a
//! recorded fixture (`fixtures/`) or a small synthetic one (`tests/fake/`). No network, no quota.
#![cfg(unix)] // the fake CLI is a Python script reached through a symlink
#![allow(clippy::expect_used)]

mod common;

use std::time::{Duration, Instant};

use common::*;
use serde_json::json;
use tokio::time::timeout;
use xade_core::{ProviderEvent, SessionCommand, SessionHandle};

const AGENT: &str = "https://agentclientprotocol.com/protocol/session-modes#agent";

#[tokio::test]
async fn a_prompt_queued_during_the_handshake_runs_in_order() {
    let f = fake("fake/simple_turn");
    let mut h = f.spawn("auto", false, None);
    prompt(&h, "hello");
    let mut evs = until(&mut h, is_turn).await;
    evs.extend(shutdown(&mut h).await);

    assert!(matches!(
        &evs[0],
        ProviderEvent::Started { provider_session_id, model_id }
            if provider_session_id.len() == 36 && model_id == "auto"
    ));
    let usage = evs.iter().find_map(|e| match e {
        ProviderEvent::TurnComplete { usage, .. } => Some(usage),
        _ => None,
    });
    let usage = usage.expect("turn usage");
    assert_eq!(
        (usage.context_tokens_used, usage.context_window_max),
        (12043, 128_000),
        "the context comes from usage_update"
    );
    assert_eq!((usage.input_tokens, usage.output_tokens), (2744, 84));
    assert!(evs.iter().any(|e| matches!(e, ProviderEvent::TextDelta(_))));
    assert!(evs
        .iter()
        .any(|e| matches!(e, ProviderEvent::AssistantText { text } if text == "hello fixture")));
    assert_eq!(turns(&evs), [(false, false)]);
    assert!(matches!(
        evs.last(),
        Some(ProviderEvent::Exited { code: Some(0) })
    ));
    // Already Manual and Agent mode, and no model option: nothing to set.
    assert_eq!(f.methods(), ["initialize", "session/new", "session/prompt"]);
    let sent = f.sent();
    let init = &sent[0]["params"];
    assert_eq!(init["protocolVersion"], 1);
    assert_eq!(
        init["clientCapabilities"]["_meta"]["github.com/copilot"]["interactive"], true,
        "Copilot is told a person drives it"
    );
    assert_eq!(init["clientCapabilities"]["terminal"], false);
    assert_eq!(init["clientInfo"]["name"], "xade");
    assert_eq!(sent[1]["params"]["mcpServers"], json!([]));
    assert_eq!(sent[2]["params"]["prompt"][0]["text"], "hello");
}

#[tokio::test]
async fn no_prompt_means_no_conversation() {
    let f = fake("fake/simple_turn");
    let mut h = f.spawn("auto", false, None);
    let evs = shutdown(&mut h).await;
    assert_eq!(evs.len(), 1);
    assert!(matches!(evs[0], ProviderEvent::Exited { code: Some(0) }));
    assert_eq!(f.methods(), ["initialize"], "session/new is lazy");
}

#[tokio::test]
async fn permissions_are_pinned_to_manual_agent_mode_before_the_prompt() {
    // The session opens with Allow All and Autopilot (the user's own config says so).
    let f = fake("fake/pins");
    let mut h = f.spawn("auto", false, None);
    prompt(&h, "hi");
    let evs = until(&mut h, is_turn).await;
    assert_eq!(turns(&evs), [(false, false)]);
    shutdown(&mut h).await;
    let sets: Vec<_> = f
        .sent()
        .iter()
        .filter(|f| f["method"] == "session/set_config_option")
        .map(|f| {
            (
                f["params"]["configId"].clone(),
                f["params"]["value"].clone(),
            )
        })
        .collect();
    assert_eq!(
        sets,
        [
            (json!("allow_all"), json!("off")),
            (json!("mode"), json!(AGENT))
        ]
    );
    assert_eq!(
        f.methods().last().map(String::as_str),
        Some("session/prompt"),
        "the prompt waits for the pins"
    );
    assert!(
        !f.methods().iter().any(|m| m == "session/set_model"),
        "session/set_model is never used"
    );
}

#[tokio::test]
async fn a_pin_copilot_refuses_fails_the_session_closed_unless_auto_is_on() {
    let f = fake("fake/pin_rejected");
    let mut h = f.spawn("auto", false, None);
    prompt(&h, "hi");
    let evs = until(&mut h, is_exit).await;
    let errs = errors(&evs);
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].starts_with("Copilot would not set allow_all to off"));
    assert_eq!(
        turns(&evs),
        [(true, false)],
        "the queued prompt fails as a turn"
    );
    assert!(!f.methods().iter().any(|m| m == "session/prompt"));

    // Auto ON answers every request itself, so a refused pin is only logged.
    let f = fake("fake/pin_rejected");
    let mut h = f.spawn("auto", true, None);
    prompt(&h, "hi");
    let evs = until(&mut h, is_turn).await;
    assert!(errors(&evs).is_empty(), "{evs:?}");
    assert_eq!(turns(&evs), [(false, false)]);
    shutdown(&mut h).await;
}

#[tokio::test]
async fn an_advertised_model_is_set_with_the_config_option_not_set_model() {
    let f = fake("fake/model_set");
    let mut h = f.spawn("m2", false, None);
    prompt(&h, "x");
    let evs = until(&mut h, is_turn).await;
    assert!(matches!(&evs[0], ProviderEvent::Started { model_id, .. } if model_id == "m2"));
    shutdown(&mut h).await;
    let set = f.frame_with_id(3);
    assert_eq!(set["method"], "session/set_config_option");
    assert_eq!(set["params"]["configId"], "model");
    assert_eq!(set["params"]["value"], "m2");
    assert_eq!(
        f.methods(),
        [
            "initialize",
            "session/new",
            "session/set_config_option",
            "session/prompt"
        ]
    );
}

#[tokio::test]
async fn auto_keeps_the_sessions_own_model_when_none_is_advertised() {
    // `auto` is not an option value of any session here: it is never sent.
    let f = fake("fake/model_set");
    let mut h = f.spawn("auto", false, None);
    prompt(&h, "x");
    let evs = until(&mut h, is_turn).await;
    assert!(matches!(&evs[0], ProviderEvent::Started { model_id, .. } if model_id == "auto"));
    shutdown(&mut h).await;
    assert_eq!(f.methods(), ["initialize", "session/new", "session/prompt"]);
}

#[tokio::test]
async fn a_rejected_model_is_reported_and_the_turn_still_runs() {
    let f = fake("fake/model_rejected");
    let mut h = f.spawn("m2", false, None);
    prompt(&h, "hello");
    let evs = until(&mut h, is_turn).await;
    assert_eq!(errors(&evs), ["Copilot rejected model m2: Invalid params"]);
    assert!(evs
        .iter()
        .any(|e| matches!(e, ProviderEvent::AssistantText { text } if text == "hi")));
    assert_eq!(turns(&evs), [(false, false)]);
    shutdown(&mut h).await;
}

#[tokio::test]
async fn loading_replays_no_history_to_the_user() {
    // Recorded: `session/load` streams the old conversation, then answers, then sends a
    // config_option_update.
    let f = fake("load_replay");
    let id = "09c39dc9-5876-4ed5-b80a-3992142466bf";
    let mut h = f.spawn("auto", false, Some(id));
    prompt(&h, "next question");
    let mut evs = until(&mut h, |e| matches!(e, ProviderEvent::Started { .. })).await;
    wait_for_log(&f, "session/prompt").await;
    evs.extend(shutdown(&mut h).await);
    assert!(matches!(
        &evs[0],
        ProviderEvent::Started { provider_session_id, .. } if provider_session_id == id
    ));
    assert!(
        !evs.iter().any(|e| matches!(
            e,
            ProviderEvent::TextDelta(_)
                | ProviderEvent::AssistantText { .. }
                | ProviderEvent::TurnComplete { .. }
        )),
        "the replayed 'OK' reached the user: {evs:?}"
    );
    assert_eq!(
        f.methods(),
        ["initialize", "session/load", "session/prompt"],
        "Copilot has no session/resume; the session was already Manual, so nothing is set"
    );
    let load = f.frame_with_id(2);
    assert_eq!(load["params"]["sessionId"], id);
    assert_eq!(load["params"]["mcpServers"], json!([]));
}

#[tokio::test]
async fn an_unknown_conversation_is_a_clear_error() {
    let f = fake("bad_load");
    let mut h = f.spawn("auto", false, Some("0c9e4a52-1b7d-4e6f-8d20-3a5b6c7d8e9f"));
    prompt(&h, "hello");
    let evs = until(&mut h, is_exit).await;
    let errs = errors(&evs);
    assert_eq!(errs.len(), 1);
    assert!(errs[0].starts_with("Could not resume the Copilot conversation: Resource not found"));
    assert_eq!(turns(&evs), [(true, false)]);
    assert_eq!(f.methods(), ["initialize", "session/load"]);
}

#[tokio::test]
async fn interrupt_before_the_session_is_ready_completes_the_turn() {
    let f = fake("fake/early_interrupt");
    let mut h = f.spawn("", false, None);
    prompt(&h, "hello");
    send(&h, SessionCommand::Interrupt);
    let evs = until(&mut h, is_turn).await;
    assert_eq!(turns(&evs), [(false, true)]);
    let rest = shutdown(&mut h).await;
    assert!(errors(&rest).is_empty());
    assert_eq!(
        f.methods(),
        ["initialize"],
        "the dropped prompt never created a session"
    );
}

#[tokio::test]
async fn signed_out_is_reported_then_exited() {
    let f = fake("signed_out");
    let mut h = f.spawn("", false, None);
    prompt(&h, "hello");
    let evs = until(&mut h, is_exit).await;
    assert_eq!(
        errors(&evs),
        ["Copilot is not signed in. Run `copilot login` in a terminal."]
    );
    assert_eq!(
        turns(&evs),
        [(true, false)],
        "the queued prompt fails as a turn"
    );
    assert!(!evs
        .iter()
        .any(|e| matches!(e, ProviderEvent::Started { .. })));
}

#[tokio::test]
async fn an_unsupported_protocol_version_fails_the_session() {
    let f = fake("fake/bad_version");
    let mut h = f.spawn("", false, None);
    let evs = until(&mut h, is_exit).await;
    assert_eq!(errors(&evs), ["Unsupported Copilot ACP version"]);
}

#[tokio::test]
async fn another_stop_reason_is_an_error_turn() {
    let f = fake("fake/bad_stop");
    let mut h = f.spawn("", false, None);
    prompt(&h, "hello");
    let evs = until(&mut h, is_turn).await;
    assert_eq!(errors(&evs), ["Copilot stopped: refusal"]);
    assert_eq!(turns(&evs), [(true, false)]);
    shutdown(&mut h).await;
}

#[tokio::test]
async fn an_unknown_request_from_copilot_is_answered_with_its_id() {
    let f = fake("fake/unknown_request");
    let mut h = f.spawn("", false, None);
    prompt(&h, "hello");
    let evs = until(&mut h, is_turn).await;
    assert_eq!(turns(&evs), [(false, false)]);
    shutdown(&mut h).await;
    assert_eq!(f.frame_with_id(99)["error"]["code"], -32601);
}

/// Answers the two permission requests of `edit_shell_gate` (the edit, then the shell command).
async fn gate(h: &mut SessionHandle, allow_edit: bool, allow_shell: bool) -> Vec<ProviderEvent> {
    let mut evs = until(h, is_permission).await;
    send(
        h,
        SessionCommand::RespondPermission {
            request_id: "0".into(),
            allow: allow_edit,
            updated_input: None,
        },
    );
    evs.extend(until(h, is_permission).await);
    send(
        h,
        SessionCommand::RespondPermission {
            request_id: "1".into(),
            allow: allow_shell,
            updated_input: None,
        },
    );
    evs.extend(until(h, is_turn).await);
    evs
}

#[tokio::test]
async fn an_edit_is_allowed_and_a_shell_command_rejected_with_the_integer_ids() {
    // Recorded (edit_shell_gate): thinking, a find and a grep, an apply_patch edit that is
    // allowed, then `rm` that is rejected; the turn ends normally.
    let f = fake("edit_shell_gate");
    let mut h = f.spawn("auto", false, None);
    prompt(&h, "change hello to world in a.txt, then rm it");
    let evs = gate(&mut h, true, false).await;
    shutdown(&mut h).await;

    let requests: Vec<_> = evs
        .iter()
        .filter_map(|e| match e {
            ProviderEvent::PermissionRequest {
                request_id,
                tool_name,
                ..
            } => Some((request_id.as_str(), tool_name.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(requests, [("0", "Edit"), ("1", "Bash")]);
    let names: Vec<_> = evs
        .iter()
        .filter_map(|e| match e {
            ProviderEvent::ToolUse { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        names,
        ["Finding files matching a.txt", "Grep", "Edit", "Bash"]
    );
    assert!(
        evs.iter()
            .any(|e| matches!(e, ProviderEvent::ThinkingProgress { estimated_tokens } if *estimated_tokens > 0)),
        "thinking is progress"
    );
    assert!(evs.iter().any(|e| matches!(
        e,
        ProviderEvent::ToolResult { is_error: true, output, .. }
            if output == "The user rejected this tool call."
    )));
    assert_eq!(
        turns(&evs),
        [(false, false)],
        "a rejected tool is a normal end, not a Stop"
    );
    let allow = f.reply_to(0);
    assert_eq!(allow["result"]["outcome"]["outcome"], "selected");
    assert_eq!(allow["result"]["outcome"]["optionId"], "allow_once");
    assert_eq!(
        f.reply_to(1)["result"]["outcome"]["optionId"],
        "reject_once"
    );
}

#[tokio::test]
async fn auto_off_allows_xade_check_without_asking_and_still_asks_for_other_tools() {
    let f = fake("fake/check_permission");
    let mut h = f.spawn_effort_tools(
        "auto",
        xade_core::Effort::Default,
        false,
        None,
        Some(xade_core::McpSpec {
            name: xade_core::TOOLS_MCP_SERVER_NAME.to_string(),
            command: "/apps/xade".into(),
            args: vec!["--mcp-tools".into(), "/w".into()],
            env: Vec::new(),
        }),
    );
    prompt(&h, "check");
    let evs = until(&mut h, is_permission).await;
    assert!(
        evs.iter().any(|e| matches!(
            e,
            ProviderEvent::ToolUse { name, .. } if name == "xade_tools-xade_check"
        )),
        "{evs:?}"
    );
    assert!(
        !evs.iter().any(|e| matches!(
            e,
            ProviderEvent::PermissionRequest { tool_name, .. } if tool_name.contains("xade_check")
        )),
        "xade_check is answered automatically with Auto off: {evs:?}"
    );
    assert_eq!(f.reply_to(0)["result"]["outcome"]["optionId"], "allow_once");
    let (request_id, tool_name) = evs
        .iter()
        .find_map(|e| match e {
            ProviderEvent::PermissionRequest {
                request_id,
                tool_name,
                ..
            } => Some((request_id.clone(), tool_name.clone())),
            _ => None,
        })
        .expect("another tool still asks");
    assert_ne!(tool_name, "xade_tools-xade_check");
    send(
        &h,
        SessionCommand::RespondPermission {
            request_id,
            allow: false,
            updated_input: None,
        },
    );
    let evs = until(&mut h, is_turn).await;
    assert!(!evs.iter().any(is_permission));
    assert_eq!(
        f.reply_to(1)["result"]["outcome"]["optionId"],
        "reject_once"
    );
    shutdown(&mut h).await;
}

#[tokio::test]
async fn auto_mode_answers_every_permission_without_an_event() {
    let f = fake("edit_shell_gate");
    let mut h = f.spawn("auto", true, None);
    prompt(&h, "go");
    let evs = until(&mut h, is_turn).await;
    assert!(!evs.iter().any(is_permission));
    shutdown(&mut h).await;
    for id in [0, 1] {
        assert_eq!(
            f.reply_to(id)["result"]["outcome"]["optionId"],
            "allow_once"
        );
    }
}

#[tokio::test]
async fn turning_auto_on_answers_the_pending_request_and_the_next_one() {
    let f = fake("edit_shell_gate");
    let mut h = f.spawn("auto", false, None);
    prompt(&h, "go");
    until(&mut h, is_permission).await;
    send(&h, SessionCommand::SetAutoMode(true));
    let evs = until(&mut h, is_turn).await;
    assert!(
        !evs.iter().any(is_permission),
        "the second request is answered too"
    );
    shutdown(&mut h).await;
    for id in [0, 1] {
        assert_eq!(
            f.reply_to(id)["result"]["outcome"]["optionId"],
            "allow_once"
        );
    }
}

#[tokio::test]
async fn interrupt_with_a_pending_permission_answers_cancelled_then_cancels() {
    let f = fake("fake/interrupt_pending_permission");
    let mut h = f.spawn("", false, None);
    prompt(&h, "run it");
    until(&mut h, is_permission).await;
    send(&h, SessionCommand::Interrupt);
    let evs = until(&mut h, is_turn).await;
    assert_eq!(turns(&evs), [(false, true)]);
    shutdown(&mut h).await;
    let sent = f.sent();
    let n = sent.len();
    assert_eq!(sent[n - 2]["id"], 0);
    assert_eq!(sent[n - 2]["result"]["outcome"]["outcome"], "cancelled");
    assert_eq!(sent[n - 1]["method"], "session/cancel");
    assert!(sent[n - 1].get("id").is_none(), "cancel is a notification");
}

#[tokio::test]
async fn a_steer_then_a_cancel_ends_with_exactly_one_interrupted_turn() {
    let f = fake("fake/steer");
    let mut h = f.spawn("auto", false, None);
    prompt(&h, "count");
    until(&mut h, |e| matches!(e, ProviderEvent::TextDelta(_))).await;
    prompt(&h, "stop at 5");
    wait_for_log(&f, "session/prompt").await;
    // Both prompts are on the wire before the cancel.
    let start = Instant::now();
    while f
        .methods()
        .iter()
        .filter(|m| *m == "session/prompt")
        .count()
        < 2
    {
        assert!(start.elapsed() < WAIT, "the steer was never sent");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    send(&h, SessionCommand::Interrupt);
    let mut evs = until(&mut h, is_turn).await;
    evs.extend(shutdown(&mut h).await);
    assert_eq!(turns(&evs), [(false, true)]);
    assert!(
        evs.iter()
            .any(|e| matches!(e, ProviderEvent::AssistantText { text } if text == "1, 2, 3, ")),
        "text streamed before the steer is kept"
    );
    assert_eq!(
        f.methods().last().map(String::as_str),
        Some("session/cancel")
    );
}

#[tokio::test]
async fn a_permission_request_after_stop_is_cancelled_and_never_shown() {
    let f = fake("fake/late_permission");
    let mut h = f.spawn("", false, None);
    prompt(&h, "run it");
    wait_for_log(&f, "session/prompt").await;
    send(&h, SessionCommand::Interrupt);
    let evs = until(&mut h, is_turn).await;
    assert_eq!(turns(&evs), [(false, true)]);
    assert!(
        !evs.iter().any(|e| matches!(
            e,
            ProviderEvent::PermissionRequest { .. } | ProviderEvent::ToolUse { .. }
        )),
        "{evs:?}"
    );
    shutdown(&mut h).await;
    assert_eq!(
        f.frame_with_id("p1")["result"]["outcome"]["outcome"],
        "cancelled"
    );
}

#[tokio::test]
async fn a_child_that_dies_reports_its_stderr_then_exits() {
    let f = fake("fake/crash");
    let mut h = f.spawn("", false, None);
    let evs = until(&mut h, is_exit).await;
    let errs = errors(&evs);
    assert_eq!(errs.len(), 1);
    assert_eq!(errs[0], "copilot exited unexpectedly (exit code 3): boom");
    assert!(matches!(
        evs.last(),
        Some(ProviderEvent::Exited { code: Some(3) })
    ));
}

#[tokio::test]
async fn a_child_killed_by_signal_reports_the_signal_without_stderr() {
    let f = fake("fake/signal_crash");
    let mut h = f.spawn("", false, None);
    let evs = until(&mut h, is_exit).await;
    let errs = errors(&evs);
    assert_eq!(errs.len(), 1);
    assert_eq!(
        errs[0],
        format!(
            "copilot exited unexpectedly (SIGKILL, signal {})",
            libc::SIGKILL
        )
    );
    assert!(matches!(
        evs.last(),
        Some(ProviderEvent::Exited { code: None })
    ));
}

#[tokio::test]
async fn a_child_that_ignores_stdin_close_is_terminated() {
    let f = fake("fake/hang");
    let mut h = f.spawn("", false, None);
    // Let the child reach its hang before asking it to stop.
    wait_for_log(&f, "initialize").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let start = Instant::now();
    let evs = shutdown(&mut h).await;
    assert!(
        start.elapsed() >= Duration::from_secs(3),
        "stdin close gets 3 s first"
    );
    assert!(start.elapsed() < Duration::from_secs(7));
    assert!(
        errors(&evs).is_empty(),
        "a requested shutdown is not an error"
    );
    assert!(matches!(
        evs.last(),
        Some(ProviderEvent::Exited { code: None })
    ));
}

#[tokio::test]
async fn dropping_the_handle_shuts_the_child_down() {
    let f = fake("fake/simple_turn");
    let h = f.spawn("auto", false, None);
    let SessionHandle {
        commands,
        mut events,
        ..
    } = h;
    drop(commands);
    let evs = timeout(WAIT, async {
        let mut out = Vec::new();
        while let Some(e) = events.recv().await {
            out.push(e);
        }
        out
    })
    .await
    .expect("channel closes");
    assert!(matches!(
        evs.last(),
        Some(ProviderEvent::Exited { code: Some(0) })
    ));
}

/// Whether `pid` is gone (a zombie awaiting its reaper counts as gone).
fn process_gone(pid: u32) -> bool {
    let out = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("ps");
    let stat = String::from_utf8_lossy(&out.stdout);
    stat.trim().is_empty() || stat.trim().starts_with('Z')
}

/// The pid the fake wrote to `bg.pid` for the `sleep` it started in its group.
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

/// Fails the test (and cleans up) if `pid` outlives the session.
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
async fn a_clean_shutdown_kills_what_the_child_left_in_its_group() {
    let f = fake("fake/orphan_clean");
    let mut h = f.spawn("", false, None);
    let pid = background_pid(&f).await;
    assert!(!process_gone(pid));
    shutdown(&mut h).await;
    assert_reaped_soon(pid).await;
}

#[tokio::test]
async fn an_unexpected_exit_kills_what_the_child_left_in_its_group() {
    let f = fake("fake/orphan_crash");
    let mut h = f.spawn("", false, None);
    let pid = background_pid(&f).await;
    until(&mut h, is_exit).await;
    assert_reaped_soon(pid).await;
}

#[tokio::test]
async fn the_model_then_its_effort_are_set_and_the_catalog_learns_them() {
    use xade_core::{AgentProvider, Effort};
    let f = fake("fake/model_effort");
    assert_eq!(
        f.provider.models().len(),
        1,
        "Auto until something is advertised"
    );
    let mut h = f.spawn_effort("gpt-6-luna", Effort::High, false, None);
    prompt(&h, "hi");
    let mut evs = until(&mut h, is_turn).await;
    evs.extend(shutdown(&mut h).await);
    assert!(errors(&evs).is_empty(), "{evs:?}");
    assert_eq!(
        f.methods(),
        [
            "initialize",
            "session/new",
            "session/set_config_option",
            "session/set_config_option",
            "session/prompt"
        ]
    );
    let sent = f.sent();
    assert_eq!(
        (&sent[2]["params"]["configId"], &sent[2]["params"]["value"]),
        (&json!("model"), &json!("gpt-6-luna"))
    );
    // The effort select only appeared once Luna was current.
    assert_eq!(
        (&sent[3]["params"]["configId"], &sent[3]["params"]["value"]),
        (&json!("reasoning_effort"), &json!("high"))
    );
    let models = f.provider.models();
    let ids: Vec<_> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["auto", "claude-sonnet-5.5", "gpt-6-luna"]);
    assert_eq!(
        models[2].effort_levels,
        [Effort::Low, Effort::Medium, Effort::High]
    );
    assert_eq!(
        f.provider.default_model(),
        "auto",
        "what a fresh session opened on"
    );
}

#[tokio::test]
async fn a_refused_effort_is_reported_and_the_prompt_still_runs() {
    use xade_core::Effort;
    let f = fake("fake/effort_rejected");
    let mut h = f.spawn_effort("gpt-6-luna", Effort::High, false, None);
    prompt(&h, "hi");
    let mut evs = until(&mut h, is_turn).await;
    evs.extend(shutdown(&mut h).await);
    assert_eq!(
        errors(&evs),
        ["Copilot rejected effort high: locked by your organization"]
    );
    assert_eq!(turns(&evs), [(false, false)]);
}
