use super::*;
use std::time::{Duration as StdDuration, Instant};

use crate::chat::turn_files::{FileState, TurnChanges, TurnFile};
use xade_core::TurnCheckRun;

struct Fixture {
    app: App,
    _dir: PathBuf,
    root: PathBuf,
    sid: SessionId,
}

fn fixture(rt: &tokio::runtime::Runtime) -> Fixture {
    let (mut app, dir) = test_app(rt);
    let root = dir.join("workspace");
    std::fs::create_dir_all(&root).unwrap();
    let ws = WorkspaceId::new();
    let workspace = Workspace {
        id: ws,
        root_path: root.clone(),
        display_name: "workspace".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    };
    app.home.workspaces = vec![workspace.clone()];
    app.writer
        .send(WriteOp::UpsertWorkspace(workspace))
        .unwrap();
    let sid = SessionId::new();
    let mut session = crate::chat::composer::test_support::vm(String::new()).session;
    session.id = sid;
    session.workspace_id = ws;
    session.provider_id = ProviderId::Claude;
    session.checks_enabled = true;
    app.writer
        .send(WriteOp::InsertSession(session.clone()))
        .unwrap();
    let mut vm = crate::chat::composer::test_support::vm(String::new());
    vm.session = session;
    vm.cwd = root.clone();
    vm.main_cwd = root.clone();
    app.sessions.insert(sid, vm);
    app.writer.flush().unwrap();
    Fixture {
        app,
        _dir: dir,
        root,
        sid,
    }
}

fn msg(sid: SessionId, seq: i64, role: Role, text: &str, at: OffsetDateTime) -> Message {
    Message {
        id: uuid::Uuid::new_v4(),
        session_id: sid,
        seq,
        role,
        content_text: text.into(),
        thinking_text: None,
        tool_name: None,
        tool_use_id: None,
        tool_payload_json: None,
        is_error: false,
        created_at: at,
        provider_id: None,
        sender_handle: None,
        starts_turn: false,
    }
}

/// Appends a user prompt and assistant reply; returns the anchor (last message id).
fn push_turn(f: &mut Fixture, at: OffsetDateTime, reply: &str) -> (uuid::Uuid, usize) {
    let vm = f.app.sessions.get_mut(&f.sid).unwrap();
    let seq = vm.messages.last().map_or(1, |m| m.seq + 1);
    let user = msg(
        f.sid,
        seq,
        Role::User,
        "do it",
        at - time::Duration::seconds(2),
    );
    let assistant = msg(f.sid, seq + 1, Role::Assistant, reply, at);
    let anchor = assistant.id;
    let start = vm.messages.len();
    vm.messages.push(user);
    vm.messages.push(assistant);
    vm.turn_clean = Some(true);
    (anchor, start)
}

/// Adds a tool call/result pair before the turn's final reply.
fn push_check_call(
    f: &mut Fixture,
    tool: &str,
    payload: &str,
    output: &str,
    at: OffsetDateTime,
) -> uuid::Uuid {
    let vm = f.app.sessions.get_mut(&f.sid).unwrap();
    let seq = vm.messages.last().map_or(1, |m| m.seq + 1);
    let user = msg(
        f.sid,
        seq,
        Role::User,
        "check the file",
        at - time::Duration::seconds(2),
    );
    vm.messages.push(user);
    let seq = seq + 1;
    let call_id = format!("call-{}", uuid::Uuid::new_v4());
    let mut call = msg(f.sid, seq, Role::ToolCall, "", at);
    call.tool_name = Some(tool.into());
    call.tool_use_id = Some(call_id.clone());
    call.tool_payload_json = Some(payload.into());
    let result = msg(
        f.sid,
        seq + 1,
        Role::ToolResult,
        output,
        at + time::Duration::seconds(1),
    );
    let mut result = result;
    result.tool_use_id = Some(call_id);
    vm.messages.push(call);
    vm.messages.push(result);
    let seq = vm.messages.last().map_or(1, |m| m.seq + 1);
    let assistant = msg(
        f.sid,
        seq,
        Role::Assistant,
        "done",
        at + time::Duration::seconds(2),
    );
    let anchor = assistant.id;
    vm.messages.push(assistant);
    vm.turn_clean = Some(true);
    anchor
}

fn turn_file(path: PathBuf, owner: xade_runtime::write_ledger::Owner) -> TurnFile {
    TurnFile {
        path,
        added: 1,
        removed: 0,
        old: String::new(),
        new: "new\n".into(),
        old_state: FileState::Text("old\n".into()),
        new_state: FileState::Text("new\n".into()),
        committed: false,
        owner,
    }
}

fn trigger(f: &mut Fixture, anchor: uuid::Uuid, files: Vec<TurnFile>, untracked: bool) {
    let (turn_clean, turn_check_state) = {
        let vm = f.app.sessions.get(&f.sid).unwrap();
        (vm.turn_clean, vm.turn_check_state.clone())
    };
    f.app.on_msg(UiMsg::TurnFiles {
        session: f.sid,
        anchor,
        changes: TurnChanges {
            prompt_id: None,
            untracked,
            files,
        },
        stored: None,
        next_base: None,
        turn_clean,
        turn_check_state,
    });
}

fn wait_auto(f: &mut Fixture, timeout: StdDuration) -> Option<Option<TurnCheckRun>> {
    let deadline = Instant::now() + timeout;
    loop {
        let left = deadline.checked_duration_since(Instant::now())?;
        match f
            .app
            .events_rx
            .recv_timeout(left.min(StdDuration::from_millis(50)))
        {
            Ok(msg) => {
                let auto = match &msg {
                    UiMsg::AutoCheckDone { run, .. } => Some(run.clone()),
                    _ => None,
                };
                f.app.on_msg(msg);
                if let Some(run) = auto {
                    return Some(run);
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
}

fn wait_turn_checks(f: &mut Fixture, timeout: StdDuration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let left = deadline.saturating_duration_since(Instant::now());
        match f
            .app
            .events_rx
            .recv_timeout(left.min(StdDuration::from_millis(50)))
        {
            Ok(msg) => {
                let done = matches!(&msg, UiMsg::TurnChecks { .. });
                f.app.on_msg(msg);
                if done {
                    return;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    panic!("no TurnChecks message");
}

fn card_data(f: &mut Fixture, turn: &[Message]) -> crate::chat::result_card::TurnResultData {
    let vm = f.app.sessions.get_mut(&f.sid).unwrap();
    let turn_check = crate::chat::conversation::turn_check_in_turn(turn, &vm.turn_checks).cloned();
    let mut cache = crate::chat::result_card::ResultCardCache::default();
    let mut state = xade_proof::CheckState::default();
    cache
        .get(
            turn,
            &mut state,
            &vm.cwd,
            vm.session.provider_id,
            &Default::default(),
            turn_check.as_ref(),
        )
        .clone()
}

#[test]
fn markdown_edit_auto_checks_and_promotes_docs_only_card() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut f = fixture(&rt);
    let readme = f.root.join("README.md");
    std::fs::write(&readme, "# Readme\n").unwrap();

    let at = OffsetDateTime::now_utc();
    let (anchor, start) = push_turn(&mut f, at, "updated the readme");
    trigger(
        &mut f,
        anchor,
        vec![turn_file(readme.clone(), Default::default())],
        false,
    );
    let Some(Some(run)) = wait_auto(&mut f, StdDuration::from_secs(5)) else {
        panic!("expected an automatic check run");
    };
    assert_eq!(run.command, "xade check README.md");
    assert_eq!(run.exit_code, Some(0));
    assert!(run.output.contains("xade-check: ok files=1"));
    assert_eq!(run.anchor_id, anchor);
    f.app.writer.flush().unwrap();
    let stored = rt.block_on(f.app.reader.turn_checks(f.sid)).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].id, run.id);
    assert_eq!(stored[0].anchor_id, anchor);
    assert_eq!(stored[0].command, run.command);
    assert_eq!(stored[0].output, run.output);

    let messages = f.app.sessions[&f.sid].messages.clone();
    let turn = &messages[start..=start + 1];
    let data = card_data(&mut f, turn);
    assert!(data.ran_checks());
    assert_eq!(data.checks.len(), 1);
    assert_eq!(data.checks[0].detail, "xade check README.md");
    assert_eq!(
        data.checks[0].output_call.as_deref(),
        Some(format!("local:{}", run.id).as_str())
    );
    assert_eq!(
        crate::chat::conversation::card_kind(false, false, &data, false),
        Some(crate::chat::conversation::TurnCardKind::Full),
        "an auto-checked docs-only turn gets the full verified card"
    );

    // A broken Markdown link fails the auto-check row.
    std::fs::write(&readme, "[missing](missing.md)\n").unwrap();
    let (anchor2, start2) = push_turn(&mut f, at + time::Duration::seconds(2), "broke a link");
    trigger(
        &mut f,
        anchor2,
        vec![turn_file(readme.clone(), Default::default())],
        false,
    );
    let Some(Some(failed)) = wait_auto(&mut f, StdDuration::from_secs(5)) else {
        panic!("expected a failed automatic check run");
    };
    assert_eq!(failed.exit_code, Some(1));
    assert!(failed.output.contains("xade-check: failed"));
    let messages = f.app.sessions[&f.sid].messages.clone();
    let data = card_data(&mut f, &messages[start2..=start2 + 1]);
    assert_eq!(data.checks.len(), 1);
    assert!(data.saw_failure);
    assert_eq!(data.checks[0].status, xade_proof::CheckStatus::Failed);
}

#[test]
fn fresh_xade_check_skips_the_auto_run() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut f = fixture(&rt);
    let a = f.root.join("a.md");
    std::fs::write(&a, "# A\n").unwrap();

    let at = OffsetDateTime::now_utc();
    let anchor = push_check_call(
        &mut f,
        "mcp__xade_tools__xade_check",
        r#"{"paths":["a.md"]}"#,
        "Report as: xade check a.md\nxade-check: ok files=1\n",
        at,
    );
    trigger(
        &mut f,
        anchor,
        vec![turn_file(a, Default::default())],
        false,
    );
    let got = wait_auto(&mut f, StdDuration::from_secs(5));
    assert_eq!(got, Some(None));
    f.app.writer.flush().unwrap();
    assert!(f.app.sessions.get(&f.sid).unwrap().turn_checks.is_empty());
    assert!(rt
        .block_on(f.app.reader.turn_checks(f.sid))
        .unwrap()
        .is_empty());
}

#[test]
fn complement_checks_only_the_uncovered_file_and_survives_reload() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut f = fixture(&rt);
    let a = f.root.join("a.md");
    let b = f.root.join("b.md");
    std::fs::write(&a, "# A\n").unwrap();
    std::fs::write(&b, "# B\n").unwrap();

    let at = OffsetDateTime::now_utc();
    let anchor = push_check_call(
        &mut f,
        "mcp__xade_tools__xade_check",
        r#"{"paths":["a.md"]}"#,
        "Report as: xade check a.md\nxade-check: ok files=1\n",
        at,
    );
    trigger(
        &mut f,
        anchor,
        vec![
            turn_file(a.clone(), Default::default()),
            turn_file(b.clone(), Default::default()),
        ],
        false,
    );
    let Some(Some(run)) = wait_auto(&mut f, StdDuration::from_secs(5)) else {
        panic!("expected a complement check");
    };
    assert_eq!(run.command, "xade check b.md");
    assert_eq!(run.exit_code, Some(0));
    f.app.writer.flush().unwrap();
    assert_eq!(
        rt.block_on(f.app.reader.turn_checks(f.sid)).unwrap().len(),
        1
    );

    let messages = f.app.sessions[&f.sid].messages.clone();
    let data = card_data(&mut f, &messages);
    assert_eq!(data.checks.len(), 2, "{:?}", data.checks);
    assert!(data
        .checks
        .iter()
        .any(|row| row.detail == "xade check a.md"));
    assert!(data
        .checks
        .iter()
        .any(|row| row.detail == "xade check b.md"));

    // Reload from SQLite clears and refills the live map.
    {
        let vm = f.app.sessions.get_mut(&f.sid).unwrap();
        vm.turn_checks.clear();
        vm.result_cards = Default::default();
    }
    let sid = f.sid;
    f.app.load_turn_checks(sid);
    wait_turn_checks(&mut f, StdDuration::from_secs(5));
    assert_eq!(f.app.sessions[&sid].turn_checks.len(), 1);
    let messages = f.app.sessions[&sid].messages.clone();
    let data = card_data(&mut f, &messages);
    assert_eq!(data.checks.len(), 2, "{:?}", data.checks);
}

#[test]
fn a_file_edited_after_an_xade_check_is_rechecked() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut f = fixture(&rt);
    let a = f.root.join("a.md");
    std::fs::write(&a, "# A\n").unwrap();

    let old = OffsetDateTime::now_utc() - time::Duration::seconds(30);
    let anchor = push_check_call(
        &mut f,
        "mcp__xade_tools__xade_check",
        r#"{"paths":["a.md"]}"#,
        "Report as: xade check a.md\nxade-check: ok files=1\n",
        old,
    );
    std::fs::write(&a, "# Changed after the check\n").unwrap();
    trigger(
        &mut f,
        anchor,
        vec![turn_file(a.clone(), Default::default())],
        false,
    );
    let Some(Some(run)) = wait_auto(&mut f, StdDuration::from_secs(5)) else {
        panic!("expected a stale file to be checked again");
    };
    assert_eq!(run.command, "xade check a.md");
    assert_eq!(run.exit_code, Some(0));

    let messages = f.app.sessions[&f.sid].messages.clone();
    let data = card_data(&mut f, &messages);
    let rows: Vec<_> = data
        .checks
        .iter()
        .filter(|row| row.detail.contains("a.md"))
        .collect();
    assert_eq!(
        rows.len(),
        1,
        "the re-check updates the existing row: {:?}",
        data.checks
    );
    assert_eq!(rows[0].status, xade_proof::CheckStatus::Passed);
    assert_eq!(rows[0].started_at, Some(run.started_at));
    assert_eq!(
        rows[0].output_call.as_deref(),
        Some(format!("local:{}", run.id).as_str())
    );

    // The re-check can also turn the old pass into a failure on the same row.
    let mut f = fixture(&rt);
    let a = f.root.join("a.md");
    std::fs::write(&a, "# A\n").unwrap();
    let old = OffsetDateTime::now_utc() - time::Duration::seconds(30);
    let anchor = push_check_call(
        &mut f,
        "mcp__xade_tools__xade_check",
        r#"{"paths":["a.md"]}"#,
        "Report as: xade check a.md\nxade-check: ok files=1\n",
        old,
    );
    std::fs::write(&a, "[broken](missing.md)\n").unwrap();
    trigger(
        &mut f,
        anchor,
        vec![turn_file(a.clone(), Default::default())],
        false,
    );
    let Some(Some(failed)) = wait_auto(&mut f, StdDuration::from_secs(5)) else {
        panic!("expected the broken file to be checked again");
    };
    assert_eq!(failed.exit_code, Some(1));
    let messages = f.app.sessions[&f.sid].messages.clone();
    let data = card_data(&mut f, &messages);
    let rows: Vec<_> = data
        .checks
        .iter()
        .filter(|row| row.detail.contains("a.md"))
        .collect();
    assert_eq!(rows.len(), 1, "{:?}", data.checks);
    assert_eq!(rows[0].status, xade_proof::CheckStatus::Failed);
    assert_eq!(rows[0].started_at, Some(failed.started_at));
    assert_eq!(
        rows[0].output_call.as_deref(),
        Some(format!("local:{}", failed.id).as_str())
    );
    assert!(data.saw_failure);
}

#[test]
fn a_passing_check_outside_git_stays_passed_after_the_turn_ends() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut f = fixture(&rt);
    let a = f.root.join("a.md");
    std::fs::write(&a, "# A\n").unwrap();
    let at = OffsetDateTime::now_utc();
    push_check_call(
        &mut f,
        "mcp__xade_tools__xade_check",
        r#"{"paths":["a.md"]}"#,
        "Report as: xade check a.md\nxade-check: ok files=1\n",
        at,
    );
    let sid = f.sid;
    {
        let vm = f.app.sessions.get_mut(&sid).unwrap();
        let user = vm
            .messages
            .iter()
            .find(|m| m.role == Role::User)
            .expect("turn prompt")
            .id;
        vm.status = SessionStatus::Streaming;
        vm.rewind.turn_prompt = Some(user);
        vm.turn_base = None;
    }
    f.app.on_provider_event_at(
        sid,
        ProviderEvent::TurnComplete {
            usage: Default::default(),
            is_error: false,
            interrupted: false,
        },
        at + time::Duration::seconds(3),
    );
    f.app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Status(SessionStatus::Idle),
    });
    let deadline = Instant::now() + StdDuration::from_millis(200);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        match f.app.events_rx.recv_timeout(left) {
            Ok(msg) => f.app.on_msg(msg),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let (workspace_id, cwd, messages) = {
        let vm = f.app.sessions.get(&sid).unwrap();
        (vm.session.workspace_id, vm.cwd.clone(), vm.messages.clone())
    };
    let last_edit = f.app.workspace_last_edit_for(workspace_id, &cwd);
    let data = card_data(&mut f, &messages);
    let row = data
        .checks
        .iter()
        .find(|row| row.detail == "xade check a.md")
        .expect("the model's passing check");
    assert_eq!(
        row.shown_status(last_edit, f.app.app_started_at),
        xade_proof::CheckStatus::Passed,
        "the turn ending must not make a passing check outside git look out of date"
    );
    assert!(f.app.sessions[&sid].turn_checks.is_empty());
}

#[test]
fn auto_check_tree_print_timeouts_are_remembered_even_when_dropped() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut f = fixture(&rt);
    let root = f.root.clone();
    let sid = f.sid;
    let anchor = uuid::Uuid::new_v4();
    f.app.on_msg(UiMsg::AutoCheckDone {
        session: sid,
        anchor,
        run: None,
        timed_out: true,
    });
    assert!(f.app.tree_print_timed_out(&root));
    f.app.writer.flush().unwrap();
    assert!(rt
        .block_on(f.app.reader.turn_checks(sid))
        .unwrap()
        .is_empty());
}

#[test]
fn auto_check_guards_skip_views_checks_off_errors_and_large_batches() {
    let rt = tokio::runtime::Runtime::new().unwrap();

    // checks_enabled == false
    let mut f = fixture(&rt);
    f.app
        .sessions
        .get_mut(&f.sid)
        .unwrap()
        .session
        .checks_enabled = false;
    let a = f.root.join("README.md");
    std::fs::write(&a, "# R\n").unwrap();
    let (anchor, _) = push_turn(&mut f, OffsetDateTime::now_utc(), "done");
    trigger(
        &mut f,
        anchor,
        vec![turn_file(a.clone(), Default::default())],
        false,
    );
    assert!(wait_auto(&mut f, StdDuration::from_millis(250)).is_none());
    assert!(f.app.sessions[&f.sid].turn_checks.is_empty());

    // view block
    let mut f = fixture(&rt);
    let a = f.root.join("README.md");
    std::fs::write(&a, "# R\n").unwrap();
    let (anchor, _) = push_turn(
        &mut f,
        OffsetDateTime::now_utc(),
        "done\n\n```checks\nview\n```",
    );
    trigger(
        &mut f,
        anchor,
        vec![turn_file(a.clone(), Default::default())],
        false,
    );
    assert!(wait_auto(&mut f, StdDuration::from_millis(250)).is_none());
    assert!(f.app.sessions[&f.sid].turn_checks.is_empty());

    // off block
    let mut f = fixture(&rt);
    let a = f.root.join("README.md");
    std::fs::write(&a, "# R\n").unwrap();
    let (anchor, _) = push_turn(
        &mut f,
        OffsetDateTime::now_utc(),
        "done\n\n```checks\noff\n```",
    );
    trigger(
        &mut f,
        anchor,
        vec![turn_file(a.clone(), Default::default())],
        false,
    );
    assert!(wait_auto(&mut f, StdDuration::from_millis(250)).is_none());
    assert!(f.app.sessions[&f.sid].turn_checks.is_empty());

    // interrupted turn
    let mut f = fixture(&rt);
    let a = f.root.join("README.md");
    std::fs::write(&a, "# R\n").unwrap();
    let (anchor, _) = push_turn(&mut f, OffsetDateTime::now_utc(), "done");
    let sid = f.sid;
    f.app.on_provider_event_at(
        sid,
        ProviderEvent::TurnComplete {
            usage: Default::default(),
            is_error: false,
            interrupted: true,
        },
        OffsetDateTime::now_utc(),
    );
    trigger(
        &mut f,
        anchor,
        vec![turn_file(a.clone(), Default::default())],
        false,
    );
    assert!(wait_auto(&mut f, StdDuration::from_millis(250)).is_none());
    assert!(f.app.sessions[&sid].turn_checks.is_empty());

    // > 200 uncovered supported paths: skip completely rather than a partial pass.
    let mut f = fixture(&rt);
    let (anchor, _) = push_turn(&mut f, OffsetDateTime::now_utc(), "done");
    let files: Vec<TurnFile> = (0..=xade_tools::MAX_PATHS)
        .map(|i| {
            let path = f.root.join(format!("f{i}.md"));
            std::fs::write(&path, "# f\n").unwrap();
            turn_file(path, Default::default())
        })
        .collect();
    trigger(&mut f, anchor, files, false);
    assert_eq!(wait_auto(&mut f, StdDuration::from_secs(5)), Some(None));
    assert!(f.app.sessions[&f.sid].turn_checks.is_empty());

    // Helm/Jinja YAML with `{{` is skipped.
    let mut f = fixture(&rt);
    let helm = f.root.join("helm.yml");
    std::fs::write(&helm, "image: {{ .Values.image }}\n").unwrap();
    let (anchor, _) = push_turn(&mut f, OffsetDateTime::now_utc(), "done");
    trigger(
        &mut f,
        anchor,
        vec![turn_file(helm, Default::default())],
        false,
    );
    assert_eq!(wait_auto(&mut f, StdDuration::from_secs(5)), Some(None));
    assert!(f.app.sessions[&f.sid].turn_checks.is_empty());

    // GitHub Actions workflow with `${{` is checked.
    let mut f = fixture(&rt);
    let workflow = f.root.join(".github/workflows/ci.yml");
    std::fs::create_dir_all(workflow.parent().unwrap()).unwrap();
    std::fs::write(
        &workflow,
        "name: CI\non: push\njobs:\n  build:\n    runs-on: ubuntu-latest\n    steps:\n      - run: echo \"${{ github.ref }}\"\n",
    )
    .unwrap();
    let (anchor, _) = push_turn(&mut f, OffsetDateTime::now_utc(), "done");
    trigger(
        &mut f,
        anchor,
        vec![turn_file(workflow, Default::default())],
        false,
    );
    let Some(Some(run)) = wait_auto(&mut f, StdDuration::from_secs(5)) else {
        panic!("workflow should be auto-checked");
    };
    assert_eq!(run.exit_code, Some(0));
    assert_eq!(run.command, "xade check .github/workflows/ci.yml");
}

#[test]
fn builder_worktree_auto_check_runs_in_the_worktree_folder() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut f = fixture(&rt);
    let worktree = f.root.join("worktree");
    std::fs::create_dir_all(&worktree).unwrap();
    std::fs::write(f.root.join("README.md"), "[broken](missing.md)\n").unwrap();
    std::fs::write(worktree.join("README.md"), "# Worktree is fine\n").unwrap();
    {
        let vm = f.app.sessions.get_mut(&f.sid).unwrap();
        vm.cwd = worktree.clone();
        vm.session.worktree_path = Some(worktree.clone());
    }
    let (anchor, _) = push_turn(&mut f, OffsetDateTime::now_utc(), "done");
    trigger(
        &mut f,
        anchor,
        vec![turn_file(worktree.join("README.md"), Default::default())],
        false,
    );
    let Some(Some(run)) = wait_auto(&mut f, StdDuration::from_secs(5)) else {
        panic!("expected a check in the Builder's worktree");
    };
    assert_eq!(run.command, "xade check README.md");
    assert_eq!(run.exit_code, Some(0), "{}", run.output);
}

#[test]
fn same_file_checked_in_two_turns_keeps_independent_rows_after_reload() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut f = fixture(&rt);
    let a = f.root.join("a.md");
    std::fs::write(&a, "# A\n").unwrap();

    let at = OffsetDateTime::now_utc();
    let (anchor1, start1) = push_turn(&mut f, at, "turn one");
    trigger(
        &mut f,
        anchor1,
        vec![turn_file(a.clone(), Default::default())],
        false,
    );
    let Some(Some(run1)) = wait_auto(&mut f, StdDuration::from_secs(5)) else {
        panic!("turn one auto check");
    };

    let (_, _turn2) = push_turn(&mut f, at + time::Duration::seconds(2), "turn two");
    let (anchor3, start3) = push_turn(&mut f, at + time::Duration::seconds(4), "turn three");
    trigger(
        &mut f,
        anchor3,
        vec![turn_file(a.clone(), Default::default())],
        false,
    );
    let Some(Some(run3)) = wait_auto(&mut f, StdDuration::from_secs(5)) else {
        panic!("turn three auto check");
    };
    assert_ne!(run1.id, run3.id);
    f.app.writer.flush().unwrap();
    assert_eq!(
        rt.block_on(f.app.reader.turn_checks(f.sid)).unwrap().len(),
        2
    );

    let sid = f.sid;
    {
        let vm = f.app.sessions.get_mut(&sid).unwrap();
        vm.turn_checks.clear();
        vm.result_cards = Default::default();
    }
    f.app.load_turn_checks(sid);
    wait_turn_checks(&mut f, StdDuration::from_secs(5));
    let vm = f.app.sessions.get(&sid).unwrap();
    assert_eq!(vm.turn_checks.len(), 2);
    let messages = vm.messages.clone();
    // turn one: indices start1..=start1+1, turn three starts at start3
    let data1 = card_data(&mut f, &messages[start1..=start1 + 1]);
    assert_eq!(
        data1.checks[0].output_call.as_deref(),
        Some(format!("local:{}", run1.id).as_str())
    );
    let data3 = card_data(&mut f, &messages[start3..=start3 + 1]);
    assert_eq!(
        data3.checks[0].output_call.as_deref(),
        Some(format!("local:{}", run3.id).as_str())
    );
}

#[test]
fn auto_check_finishing_after_the_next_turn_still_lands_on_its_turn() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut f = fixture(&rt);
    let a = f.root.join("a.md");
    std::fs::write(&a, "# A\n").unwrap();

    let at = OffsetDateTime::now_utc();
    let (anchor1, start1) = push_turn(&mut f, at, "turn one");
    trigger(
        &mut f,
        anchor1,
        vec![turn_file(a, Default::default())],
        false,
    );
    // The next prompt starts before the worker's message is handled.
    let (anchor2, start2) = push_turn(&mut f, at + time::Duration::seconds(2), "turn two");
    let Some(Some(run)) = wait_auto(&mut f, StdDuration::from_secs(5)) else {
        panic!("earlier turn auto check");
    };
    assert_eq!(run.anchor_id, anchor1);
    let messages = f.app.sessions[&f.sid].messages.clone();
    assert!(card_data(&mut f, &messages[start1..=start1 + 1])
        .checks
        .iter()
        .any(|row| row.detail == "xade check a.md"));
    assert!(card_data(&mut f, &messages[start2..=start2 + 1])
        .checks
        .is_empty());
    assert!(f.app.sessions[&f.sid].turn_checks.contains_key(&anchor1));
    assert!(!f.app.sessions[&f.sid].turn_checks.contains_key(&anchor2));
}

#[test]
fn special_paths_run_in_process_and_fail_cleanly() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut f = fixture(&rt);
    let json = f.root.join("app/[id]/x.json");
    std::fs::create_dir_all(json.parent().unwrap()).unwrap();
    std::fs::write(&json, "{\"ok\": true}\n").unwrap();
    let doc = f.root.join("my doc.md");
    std::fs::write(&doc, "# Fine\n").unwrap();

    let at = OffsetDateTime::now_utc();
    let (anchor, _) = push_turn(&mut f, at, "turn one");
    trigger(
        &mut f,
        anchor,
        vec![
            turn_file(json.clone(), Default::default()),
            turn_file(doc.clone(), Default::default()),
        ],
        false,
    );
    let Some(Some(run)) = wait_auto(&mut f, StdDuration::from_secs(5)) else {
        panic!("special path check");
    };
    assert_eq!(run.command, "xade check 'app/[id]/x.json' 'my doc.md'");
    assert_eq!(run.exit_code, Some(0), "{}", run.output);

    std::fs::write(&doc, "[broken](gone.md)\n").unwrap();
    let (anchor2, _) = push_turn(&mut f, at + time::Duration::seconds(2), "turn two");
    trigger(
        &mut f,
        anchor2,
        vec![turn_file(doc, Default::default())],
        false,
    );
    let Some(Some(failed)) = wait_auto(&mut f, StdDuration::from_secs(5)) else {
        panic!("broken special path check");
    };
    assert_eq!(failed.exit_code, Some(1));
    assert!(
        failed.output.contains("xade-check: failed"),
        "{}",
        failed.output
    );
}

#[test]
fn rewind_while_the_auto_check_runs_stores_and_shows_nothing() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut f = fixture(&rt);
    let a = f.root.join("a.md");
    std::fs::write(&a, "# A\n").unwrap();

    let (anchor, _) = push_turn(&mut f, OffsetDateTime::now_utc(), "done");
    trigger(
        &mut f,
        anchor,
        vec![turn_file(a, Default::default())],
        false,
    );
    let sid = f.sid;
    f.app.on_session_rewound(sid, Vec::new());
    let Some(Some(run)) = wait_auto(&mut f, StdDuration::from_secs(5)) else {
        panic!("the worker still finishes");
    };
    assert!(f.app.sessions[&sid].turn_checks.is_empty());
    assert!(!f.app.sessions[&sid].messages.iter().any(|m| m.id == anchor));
    f.app.writer.flush().unwrap();
    assert!(rt
        .block_on(f.app.reader.turn_checks(sid))
        .unwrap()
        .is_empty());
    assert_eq!(run.anchor_id, anchor);
}

#[test]
fn an_older_card_keeps_its_auto_check_row_when_a_new_turn_is_current() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut f = fixture(&rt);
    let a = f.root.join("a.md");
    std::fs::write(&a, "# A\n").unwrap();
    let at = OffsetDateTime::now_utc();
    let (anchor1, start1) = push_turn(&mut f, at, "turn one");
    trigger(
        &mut f,
        anchor1,
        vec![turn_file(a, Default::default())],
        false,
    );
    let Some(Some(run)) = wait_auto(&mut f, StdDuration::from_secs(5)) else {
        panic!("turn one auto check");
    };
    let (anchor2, start2) = push_turn(
        &mut f,
        at + time::Duration::seconds(2),
        "done\n\n```checks\npass | tests | Tests | cargo test\n```",
    );

    let sid = f.sid;
    let vm = f.app.sessions.get_mut(&sid).unwrap();
    let messages = vm.messages.clone();
    let media = crate::chat::media::MediaCache::default();
    let mut changes = Default::default();
    let mut result_cards = Default::default();
    let mut turn_files = HashMap::new();
    turn_files.insert(
        anchor2,
        TurnChanges {
            files: vec![turn_file(f.root.join("main.rs"), Default::default())],
            ..Default::default()
        },
    );
    let running = Default::default();
    let plans = crate::chat::conversation::TurnPlans::new(
        &messages,
        false,
        &vm.cwd,
        vm.session.provider_id,
        &[],
        &media,
        &mut crate::chat::conversation::TurnCaches {
            changes: &mut changes,
            result_cards: &mut result_cards,
            turn_files: &turn_files,
            turn_checks: &vm.turn_checks,
            running: &running,
        },
    );
    assert_eq!(
        plans.of_message(start1).unwrap().kind,
        Some(crate::chat::conversation::TurnCardKind::Row)
    );
    assert_eq!(
        plans.of_message(start2).unwrap().kind,
        Some(crate::chat::conversation::TurnCardKind::Full)
    );
    let turn1 = &messages[start1..=start1 + 1];
    let data = card_data(&mut f, turn1);
    assert!(data
        .checks
        .iter()
        .any(|row| row.output_call.as_deref() == Some(format!("local:{}", run.id).as_str())));
}

#[test]
fn edits_made_only_by_a_teammate_are_not_auto_checked() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut f = fixture(&rt);
    let a = f.root.join("a.md");
    std::fs::write(&a, "# A\n").unwrap();
    let (anchor, _) = push_turn(&mut f, OffsetDateTime::now_utc(), "done");
    trigger(
        &mut f,
        anchor,
        vec![turn_file(a, xade_runtime::write_ledger::Owner::Other)],
        false,
    );
    assert!(wait_auto(&mut f, StdDuration::from_millis(250)).is_none());
    assert!(f.app.sessions[&f.sid].turn_checks.is_empty());
}

#[test]
fn app_event_turn_files_auto_checks_owned_files_and_skips_teammate_edits() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut f = fixture(&rt);
    let a = f.root.join("a.md");
    std::fs::write(&a, "# A\n").unwrap();
    let (anchor, _) = push_turn(&mut f, OffsetDateTime::now_utc(), "done");
    let sid = f.sid;
    f.app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::TurnFiles(TurnChanges {
            files: vec![turn_file(a.clone(), xade_runtime::write_ledger::Owner::Own)],
            ..Default::default()
        }),
    });
    let Some(Some(run)) = wait_auto(&mut f, StdDuration::from_secs(5)) else {
        panic!("expected the team-member TurnFiles hook to auto-check");
    };
    assert_eq!(run.anchor_id, anchor);
    assert_eq!(run.command, "xade check a.md");

    // An untracked turn whose only files belong to a teammate has nothing to check.
    let (anchor2, _) = push_turn(&mut f, OffsetDateTime::now_utc(), "teammate changed it");
    f.app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::TurnFiles(TurnChanges {
            untracked: true,
            files: vec![turn_file(a, xade_runtime::write_ledger::Owner::Other)],
            ..Default::default()
        }),
    });
    assert!(wait_auto(&mut f, StdDuration::from_millis(250)).is_none());
    let vm = f.app.sessions.get(&sid).unwrap();
    assert!(!vm.turn_checks.contains_key(&anchor2));
    assert!(vm.turn_checks.contains_key(&anchor));
}

#[test]
fn auto_check_done_keeps_older_cached_cards_intact() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut f = fixture(&rt);
    let a = f.root.join("a.md");
    std::fs::write(&a, "# A\n").unwrap();
    let at = OffsetDateTime::now_utc();
    let (_, start1) = push_turn(&mut f, at, "turn one");
    let (anchor2, start2) = push_turn(&mut f, at + time::Duration::seconds(2), "turn two");
    let sid = f.sid;
    let messages = f.app.sessions[&sid].messages.clone();
    {
        let vm = f.app.sessions.get_mut(&sid).unwrap();
        let cwd = vm.cwd.clone();
        let provider = vm.session.provider_id;
        let running = std::collections::HashSet::<String>::new();
        let mut state = xade_proof::CheckState::default();
        let _ = vm.result_cards.get(
            &messages[start1..=start1 + 1],
            &mut state,
            &cwd,
            provider,
            &running,
            None,
        );
        let _ = vm.result_cards.get(
            &messages[start2..=start2 + 1],
            &mut state,
            &cwd,
            provider,
            &running,
            None,
        );
        assert_eq!(vm.result_cards.cached_len(), 2);
    }
    trigger(
        &mut f,
        anchor2,
        vec![turn_file(a, Default::default())],
        false,
    );
    let Some(Some(run)) = wait_auto(&mut f, StdDuration::from_secs(5)) else {
        panic!("expected the auto check result");
    };
    {
        let vm = f.app.sessions.get_mut(&sid).unwrap();
        assert_eq!(
            vm.result_cards.cached_len(),
            2,
            "arriving auto-check result must not clear cached cards"
        );
        let cwd = vm.cwd.clone();
        let provider = vm.session.provider_id;
        let running = std::collections::HashSet::<String>::new();
        let old = vm
            .result_cards
            .get_cached(
                &messages[start1..=start1 + 1],
                &cwd,
                provider,
                &running,
                None,
            )
            .clone();
        assert_eq!(vm.result_cards.cached_len(), 2);
        assert!(old.checks.is_empty());
        let mut state = xade_proof::CheckState::default();
        let data = vm
            .result_cards
            .get(
                &messages[start2..=start2 + 1],
                &mut state,
                &cwd,
                provider,
                &running,
                Some(&run),
            )
            .clone();
        assert!(data
            .checks
            .iter()
            .any(|row| row.detail == "xade check a.md"));
    }
}

#[test]
fn a_next_turns_streaming_error_does_not_cancel_the_earlier_turns_auto_check() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut f = fixture(&rt);
    let a = f.root.join("a.md");
    std::fs::write(&a, "# A\n").unwrap();
    let (anchor, _) = push_turn(&mut f, OffsetDateTime::now_utc(), "turn one");
    let sid = f.sid;
    let (turn_clean, turn_check_state) = {
        let vm = f.app.sessions.get(&sid).unwrap();
        (vm.turn_clean, vm.turn_check_state.clone())
    };
    assert_eq!(turn_clean, Some(true));
    f.app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Status(SessionStatus::Streaming),
    });
    f.app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::Status(SessionStatus::Error("boom".into())),
    });
    assert_eq!(f.app.sessions[&sid].turn_clean, Some(false));
    assert_eq!(
        f.app.sessions[&sid].status,
        SessionStatus::Error("boom".into())
    );
    f.app.on_msg(UiMsg::TurnFiles {
        session: sid,
        anchor,
        changes: TurnChanges {
            prompt_id: None,
            untracked: false,
            files: vec![turn_file(a, Default::default())],
        },
        stored: None,
        next_base: None,
        turn_clean,
        turn_check_state,
    });
    let Some(Some(run)) = wait_auto(&mut f, StdDuration::from_secs(5)) else {
        panic!("the earlier turn should still be auto-checked");
    };
    assert_eq!(run.anchor_id, anchor);
    assert_eq!(run.command, "xade check a.md");
}

#[test]
fn many_unsupported_files_do_not_block_the_supported_ones() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut f = fixture(&rt);
    let readme = f.root.join("README.md");
    std::fs::write(&readme, "# Readme\n").unwrap();
    let mut files = Vec::new();
    for i in 0..250 {
        let path = f.root.join(format!("file{i}.rs"));
        std::fs::write(&path, "fn main() {}\n").unwrap();
        files.push(turn_file(path, Default::default()));
    }
    files.push(turn_file(readme, Default::default()));
    let (anchor, _) = push_turn(&mut f, OffsetDateTime::now_utc(), "turn one");
    trigger(&mut f, anchor, files, false);
    let Some(Some(run)) = wait_auto(&mut f, StdDuration::from_secs(5)) else {
        panic!("the supported file should still be checked");
    };
    assert_eq!(run.command, "xade check README.md");
    assert_eq!(run.exit_code, Some(0));
}

#[test]
fn untracked_turn_falls_back_to_its_edit_tool_paths() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut f = fixture(&rt);
    let a = f.root.join("a.md");
    std::fs::write(&a, "# A\n").unwrap();

    let at = OffsetDateTime::now_utc();
    let vm = f.app.sessions.get_mut(&f.sid).unwrap();
    let seq = vm.messages.last().map_or(1, |m| m.seq + 1);
    let mut user = msg(f.sid, seq, Role::User, "edit", at);
    user.starts_turn = true;
    let mut call = msg(f.sid, seq + 1, Role::ToolCall, "", at);
    call.tool_name = Some("Edit".into());
    call.tool_use_id = Some("edit-1".into());
    call.tool_payload_json = Some(r#"{"file_path":"a.md"}"#.into());
    let mut result = msg(f.sid, seq + 2, Role::ToolResult, "ok", at);
    result.tool_use_id = Some("edit-1".into());
    let assistant = msg(f.sid, seq + 3, Role::Assistant, "done", at);
    let anchor = assistant.id;
    vm.messages.extend([user, call, result, assistant]);
    vm.turn_clean = Some(true);

    let sid = f.sid;
    f.app.on_app_event(AppEvent {
        session_id: Some(sid),
        kind: AppEventKind::TurnFiles(TurnChanges {
            untracked: true,
            ..Default::default()
        }),
    });
    let Some(Some(run)) = wait_auto(&mut f, StdDuration::from_secs(5)) else {
        panic!("expected fallback edit-tool path to be checked");
    };
    assert_eq!(run.anchor_id, anchor);
    assert_eq!(run.command, "xade check a.md");
    assert_eq!(run.exit_code, Some(0));
}
