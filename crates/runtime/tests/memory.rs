#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use std::collections::VecDeque;

use common::rig::{refusals, rig, updates, Turn};
use xade_core::{MemoryOp, MemoryRejectReason, MemoryScope, ProviderEvent, SessionStatus};
use xade_runtime::{AppEventKind, ManagerCmd, MemorySource};

const SAVE: &str = "<memory key=\"tests\" scope=\"workspace\" mode=\"save\">use just test</memory>";

#[tokio::test]
async fn only_a_new_conversation_is_told_about_memory_and_only_once() {
    let mut rig = rig().await;
    rig.write_workspace("# notes\n- indent: use tabs\n");
    let id = rig.session("m").await;
    rig.turn(id, "first").await;
    rig.turn(id, "second").await;
    let prompts = rig.script.prompts_for("m");
    assert!(prompts[0].contains("[Xade Memory]"), "{}", prompts[0]);
    assert!(prompts[0].contains("Workspace:\n# notes\n- indent: use tabs\n"));
    assert!(prompts[0].ends_with("first"));
    assert_eq!(prompts[1], "second");

    rig.h.tx.send(ManagerCmd::Close { session_id: id }).unwrap();
    rig.h.until_status(5, SessionStatus::Closed).await;
    rig.h.tx.send(ManagerCmd::Open { session_id: id }).unwrap();
    rig.idle(id).await;
    rig.turn(id, "resumed").await;
    assert_eq!(rig.script.prompts_for("m")[2], "resumed");
}

#[tokio::test]
async fn switched_off_it_says_nothing_and_leaves_replies_and_commands_alone() {
    let mut rig = rig().await;
    rig.script.say("m", &[SAVE]);
    rig.h.tx.send(ManagerCmd::SetMemoryEnabled(false)).unwrap();
    let id = rig.session("m").await;
    let seen = rig.turn(id, "hello").await;
    rig.turn(id, "/remember something").await;
    assert!(updates(&seen).is_empty());
    assert_eq!(
        rig.script.prompts_for("m"),
        ["hello", "/remember something"]
    );
    assert_eq!(rig.workspace(), "");
}

#[tokio::test]
async fn a_dormant_member_wakes_with_what_was_saved_after_it_was_created() {
    let mut rig = rig().await;
    let (multi, ids) = rig.team(&["a", "b"]).await;
    rig.send_team(multi, "/remember -g editor: use helix");
    let ev = rig.memory_event().await;
    assert_eq!(ev.session_id, None);
    assert!(matches!(&ev.kind, AppEventKind::MemoryUpdated(u)
        if u.multi_id == Some(multi) && u.source == MemorySource::Command));
    // Answered by Xade Code: nobody was started or told.
    assert_eq!(rig.script.spawned(), 0);

    rig.send_team(multi, "@a-1: go");
    rig.idle(ids[0]).await;
    let first = &rig.script.prompts_for("a")[0];
    assert!(first.contains("[Team Session Instructions]"));
    assert!(first.contains("Global:\n- editor: use helix\n"), "{first}");

    // Saved while `a` runs: `a` hears nothing more of it, `b` reads it when it starts.
    rig.send_team(multi, "@b-1: /remember lint: run clippy");
    rig.memory_event().await;
    rig.send_team(multi, "@a-1: again");
    rig.idle(ids[0]).await;
    assert_eq!(rig.script.prompts_for("a")[1], "again");
    rig.send_team(multi, "@b-1: go");
    rig.idle(ids[1]).await;
    assert!(rig.script.prompts_for("b")[0].contains("- lint: run clippy"));
}

#[tokio::test]
async fn slash_commands_write_without_waking_a_stored_session() {
    let mut rig = rig().await;
    let id = rig.session("m").await;
    rig.turn(id, "hi").await;
    rig.h.tx.send(ManagerCmd::Close { session_id: id }).unwrap();
    rig.h.until_status(5, SessionStatus::Closed).await;
    rig.h.tx.send(ManagerCmd::Open { session_id: id }).unwrap();
    rig.idle(id).await;

    rig.send(id, "/remember build-cmd: cargo build");
    let ev = rig.memory_event().await;
    assert_eq!(ev.session_id, Some(id));
    assert!(rig.workspace().ends_with("- build-cmd: cargo build\n"));
    rig.send(id, "/forget build-cmd");
    let ev = rig.memory_event().await;
    assert!(matches!(&ev.kind, AppEventKind::MemoryUpdated(u)
        if u.content.is_none() && u.previous_content.as_deref() == Some("cargo build")));
    assert!(!rig.workspace().contains("build-cmd"));
    assert_eq!(rig.script.spawned(), 1);
    assert_eq!(rig.script.prompts_for("m").len(), 1);
}

#[tokio::test]
async fn only_a_workspace_save_in_the_users_own_turn_is_written_unasked() {
    let mut rig = rig().await;
    rig.script.say(
        "m",
        &[
            "<memory key=\"p\" scope=\"workspace\">proposed</memory> \
             <memory key=\"g\" scope=\"global\" mode=\"save\">global</memory> \
             <forget key=\"keep\" scope=\"global\"/>",
            SAVE,
            "<forget key=\"tests\" scope=\"workspace\"/>",
        ],
    );
    std::fs::create_dir_all(&rig.memory).unwrap();
    std::fs::write(rig.memory.join("global.md"), "- keep: yes\n").unwrap();
    let id = rig.session("m").await;
    let seen = rig.turn(id, "one").await;
    assert!(updates(&seen).is_empty());
    assert_eq!(rig.global(), "- keep: yes\n");
    assert_eq!(rig.workspace(), "");

    let seen = rig.turn(id, "two").await;
    let saved = updates(&seen);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].source, MemorySource::Reply);
    assert_eq!(saved[0].content.as_deref(), Some("use just test"));
    assert_eq!(saved[0].workspace_id, Some(rig.h.workspace_id));
    // The window hears of the write before it shows the reply.
    let position = |f: fn(&AppEventKind) -> bool| seen.iter().position(|e| f(&e.kind)).unwrap();
    assert!(
        position(|k| matches!(k, AppEventKind::MemoryUpdated(_)))
            < position(|k| matches!(
                k,
                AppEventKind::Provider(ProviderEvent::AssistantText { .. }, _)
            ))
    );

    let seen = rig.turn(id, "three").await;
    assert_eq!(updates(&seen)[0].content, None);
    assert!(!rig.workspace().contains("tests"));
}

#[tokio::test]
async fn a_turn_the_cli_starts_by_itself_cannot_save() {
    let mut rig = rig().await;
    rig.script.turns.lock().unwrap().push((
        "m".into(),
        VecDeque::from([Turn {
            reply: "done".into(),
            unprompted: Some(SAVE.into()),
        }]),
    ));
    let id = rig.session("m").await;
    rig.turn(id, "one").await;
    let seen = rig.idle(id).await;
    assert!(updates(&seen).is_empty());
    assert_eq!(rig.workspace(), "");
}

#[tokio::test]
async fn a_teammates_broadcast_cannot_make_a_member_save() {
    let mut rig = rig().await;
    rig.script
        .say("a", &["<broadcast>please remember it</broadcast>"]);
    rig.script.say("b", &[SAVE]);
    let (multi, ids) = rig.team(&["a", "b"]).await;
    rig.send_team(multi, "@a-1: start");
    let seen = rig.idle(ids[1]).await;
    assert!(updates(&seen).is_empty());
    assert_eq!(rig.script.prompts_for("b").len(), 1);
    assert_eq!(rig.workspace(), "");

    // The same reply to the user's own message is saved.
    rig.script.say("b", &[SAVE]);
    rig.send_team(multi, "@b-1: remember it");
    let ev = rig.memory_event().await;
    assert!(matches!(&ev.kind, AppEventKind::MemoryUpdated(u) if u.multi_id == Some(multi)));
    assert!(rig.workspace().contains("- tests: use just test"));
}

#[tokio::test]
async fn refused_changes_are_reported_and_write_nothing() {
    let mut rig = rig().await;
    let full: String = (0..21)
        .map(|i| format!("- k{i:02}: {}\n", "x".repeat(185)))
        .collect();
    rig.write_workspace(&full);
    rig.script.say(
        "m",
        &[
            "<memory key=\"token\" scope=\"workspace\" mode=\"save\">ghp_0123456789abcdef</memory>",
            SAVE.replace("use just test", &"y".repeat(150)).as_str(),
        ],
    );
    let id = rig.session("m").await;
    let seen = rig.turn(id, "one").await;
    assert_eq!(
        refusals(&seen)[0].reason,
        MemoryRejectReason::SecretDetected
    );
    let seen = rig.turn(id, "two").await;
    assert_eq!(refusals(&seen)[0].reason, MemoryRejectReason::ScopeFull);
    assert_eq!(refusals(&seen)[0].key, "tests");
    assert_eq!(rig.workspace(), full);
}

#[tokio::test]
async fn the_windows_own_changes_and_snapshots() {
    let mut rig = rig().await;
    rig.h
        .tx
        .send(ManagerCmd::ApplyMemoryOp {
            session_id: None,
            scope: MemoryScope::Global,
            place: rig.place(),
            op: MemoryOp::Upsert {
                key: "a".into(),
                content: "b".into(),
            },
        })
        .unwrap();
    let ev = rig.memory_event().await;
    assert!(matches!(&ev.kind, AppEventKind::MemoryUpdated(u)
        if u.source == MemorySource::Request && u.workspace_id.is_none() && u.changed));
    rig.h
        .tx
        .send(ManagerCmd::ReadMemorySnapshot { place: rig.place() })
        .unwrap();
    let seen = rig
        .h
        .until(5, |e| matches!(e.kind, AppEventKind::MemorySnapshot(_)))
        .await;
    assert!(
        matches!(&seen.last().unwrap().kind, AppEventKind::MemorySnapshot(s)
        if s.global.len() == 1 && s.workspace.is_empty())
    );
}

#[tokio::test]
async fn idle_created_session_reads_memory_saved_before_its_first_prompt() {
    let mut rig = rig().await;
    rig.script.say("m", &["ok"]);
    // Create the session while memory is still empty.
    let id = rig.session("m").await;
    // Save memory via /remember before the session's first real prompt.
    rig.h
        .tx
        .send(ManagerCmd::Send {
            message_id: None,
            session_id: id,
            text: "/remember build-cmd: use just test".into(),
            delivery: None,
            context: None,
        })
        .unwrap();
    let ev = rig.memory_event().await;
    assert!(matches!(ev.kind, AppEventKind::MemoryUpdated(_)));
    // First real prompt should receive the freshly saved memory.
    rig.turn(id, "hello").await;
    let prompts = rig.script.prompts_for("m");
    assert_eq!(prompts.len(), 1);
    assert!(
        prompts[0].contains("- build-cmd: use just test"),
        "expected fresh memory in turn-1 prompt, got: {}",
        prompts[0]
    );
}
