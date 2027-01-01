//! The session process against a scripted stand-in for the CLI: what it writes back.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use xade_claude::process::spawn_session;
use xade_core::{question, Effort, ProviderEvent, SessionCommand, SpawnConfig};

const QUESTION: &str = r#"{"questions":[{"question":"Which color?","header":"Color","multiSelect":false,"options":[{"label":"Red","description":"Warm."},{"label":"Blue","description":"Cool."}]}]}"#;

/// A CLI that asks one question, then saves the first line it is sent as `reply.json`.
fn asking_cli(dir: &std::path::Path) -> std::path::PathBuf {
    let frame = format!(
        r#"{{"type":"control_request","request_id":"req-1","request":{{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{QUESTION},"tool_use_id":"toolu_1","requires_user_interaction":true}}}}"#
    );
    let script = dir.join("claude");
    std::fs::write(
        &script,
        format!("#!/bin/sh\ncat <<'FRAME'\n{frame}\nFRAME\nread -r line\nprintf '%s' \"$line\" > reply.json.part\nmv reply.json.part reply.json\n"),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

#[tokio::test]
async fn auto_mode_leaves_a_question_to_the_user_and_the_answer_goes_back_as_the_input() {
    let sandbox = tempfile::tempdir().unwrap();
    let dir = sandbox.path();
    let cfg = SpawnConfig {
        shell_wiring: None,
        cwd: dir.to_path_buf(),
        model_id: "haiku".into(),
        effort: Effort::Default,
        auto_mode: true,
        resume: None,
        computer_use: None,
        tools: None,
        instructions: None,
    };
    let mut handle = spawn_session(&asking_cli(dir), cfg).unwrap();

    let asked = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match handle.events.recv().await {
                Some(ProviderEvent::PermissionRequest {
                    request_id,
                    tool_name,
                    input_json,
                    ..
                }) => break (request_id, tool_name, input_json),
                Some(_) => {}
                None => panic!("the session ended before it asked"),
            }
        }
    })
    .await
    .expect("auto mode must not answer a question by itself");
    assert_eq!(asked.1, question::TOOL);
    assert_eq!(
        question::parse(&asked.2).unwrap()[0].options[1].label,
        "Blue"
    );

    let answers = [("Which color?".to_string(), "Blue".to_string())];
    handle
        .commands
        .send(SessionCommand::RespondPermission {
            request_id: asked.0,
            allow: true,
            updated_input: question::answered(&asked.2, &answers),
        })
        .unwrap();
    let reply = dir.join("reply.json");
    tokio::time::timeout(Duration::from_secs(10), async {
        while !reply.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the CLI is answered");
    let sent: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&reply).unwrap()).unwrap();
    let response = &sent["response"]["response"];
    assert_eq!(sent["response"]["request_id"], "req-1");
    assert_eq!(response["behavior"], "allow");
    assert_eq!(response["updatedInput"]["answers"]["Which color?"], "Blue");
    assert_eq!(
        response["updatedInput"]["questions"][0]["header"], "Color",
        "the questions go back with the answers"
    );
    let _ = handle.commands.send(SessionCommand::Shutdown);
}

#[tokio::test]
async fn an_unwritable_instruction_root_starts_without_the_flag_and_reports_not_delivered() {
    let sandbox = tempfile::tempdir().unwrap();
    let blocked = sandbox.path().join("instructions-root");
    std::fs::write(&blocked, "a file where the root folder belongs").unwrap();
    let cfg = SpawnConfig {
        shell_wiring: None,
        cwd: sandbox.path().to_path_buf(),
        model_id: "haiku".into(),
        effort: Effort::Default,
        auto_mode: true,
        resume: None,
        computer_use: None,
        tools: None,
        instructions: Some("[Xade Checks]".into()),
    };
    let args =
        xade_core::instructions::with_root(&blocked, || xade_claude::process::build_args(&cfg));
    assert!(
        !args.iter().any(|a| a == "--append-system-prompt-file"),
        "{args:?}"
    );
    let handle = xade_core::instructions::with_root(&blocked, || {
        spawn_session(Path::new("/usr/bin/true"), cfg)
    })
    .expect("the process still starts");
    assert!(
        !handle.instructions_delivered,
        "a failed write must send the text in the prompt"
    );
}
