use std::collections::HashSet;
use std::path::{Path, PathBuf};

use time::{Duration, OffsetDateTime};
use uuid::Uuid;
use xade_core::{Message, ProviderId, Role};

use crate as checks;
use crate::detect::*;
use crate::resolve::*;
use crate::staleness::*;
use crate::*;

fn msg(role: Role, text: &str, tool: Option<(&str, &str)>, payload: Option<&str>) -> Message {
    Message {
        id: Uuid::new_v4(),
        session_id: xade_core::SessionId::new(),
        seq: 0,
        role,
        content_text: text.into(),
        thinking_text: None,
        tool_name: tool.map(|t| t.0.to_string()),
        tool_use_id: tool.map(|t| t.1.to_string()),
        tool_payload_json: payload.map(str::to_string),
        is_error: false,
        created_at: OffsetDateTime::now_utc(),
        provider_id: None,
        sender_handle: None,
        starts_turn: false,
    }
}

fn checks_row(status: CheckStatus, at: Option<OffsetDateTime>) -> CheckRow {
    CheckRow {
        status,
        name: "tests".into(),
        description: "cargo test".into(),
        detail: "cargo test".into(),
        detail_is_command: true,
        started_at: at,
        ended_at: None,
        no_tests: false,
        was_failing: false,
        output_call: None,
        tree: None,
        dir: None,
        foreign: false,
        foreign_edited_after: false,
        wrong_checkout: None,
        branch: None,
    }
}

/// A finished turn with shell calls `(command, output, is_error)`, and an optional checks report.
fn shell_turn(calls: &[(&str, &str, bool)], report: Option<&str>) -> Vec<Message> {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
    let mut turn = vec![msg(Role::User, "run", None, None)];
    for (i, (command, output, err)) in calls.iter().enumerate() {
        let id = format!("c{i}");
        let payload = serde_json::json!({"command": command}).to_string();
        let mut call = msg(Role::ToolCall, "", Some(("Bash", &id)), Some(&payload));
        call.created_at = base + Duration::seconds(i as i64 * 2);
        let run = xade_core::ShellRun {
            v: xade_core::SHELL_RUN_SCHEMA_VERSION,
            engine: xade_core::ShellEngine::Host,
            cwd: String::new(),
            start: 100,
            end: 101,
            exit: i32::from(*err),
            pipes: Vec::new(),
        };
        let structured = serde_json::json!({"xadeShellRun": run}).to_string();
        let mut res = msg(
            Role::ToolResult,
            output,
            Some(("Bash", &id)),
            Some(&structured),
        );
        res.is_error = *err;
        res.created_at = call.created_at + Duration::seconds(1);
        turn.push(call);
        turn.push(res);
    }
    let reply = match report {
        Some(report) => format!("done\n\n```checks\n{report}\n```"),
        None => "done".into(),
    };
    let mut assistant = msg(Role::Assistant, &reply, None, None);
    assistant.created_at = base + Duration::seconds(50);
    turn.push(assistant);
    turn
}

/// Removes persisted shell-proxy runs so a turn looks like an unwired shell call.
fn without_shell_runs(mut turn: Vec<Message>) -> Vec<Message> {
    for message in &mut turn {
        if message.role == Role::ToolResult
            && message
                .tool_payload_json
                .as_deref()
                .is_some_and(|payload| payload.contains("xadeShellRun"))
        {
            message.tool_payload_json = None;
        }
    }
    turn
}

fn turn_check_run(
    id: &str,
    command: &str,
    exit_code: Option<i32>,
    output: &str,
    started_at: OffsetDateTime,
) -> xade_core::TurnCheckRun {
    xade_core::TurnCheckRun {
        id: id.into(),
        session_id: xade_core::SessionId::new(),
        anchor_id: Uuid::new_v4(),
        command: command.into(),
        exit_code,
        output: output.into(),
        started_at,
        ended_at: started_at + Duration::seconds(1),
        tree_print: None,
        output_cut: false,
        branch: None,
    }
}

fn local_run(
    id: &str,
    command: &str,
    exit_code: Option<i32>,
    output: &str,
    started_at: OffsetDateTime,
) -> xade_core::LocalCheckRun {
    xade_core::LocalCheckRun {
        id: id.into(),
        session_id: xade_core::SessionId::new(),
        command: command.into(),
        exit_code,
        output: output.into(),
        started_at,
        ended_at: started_at + Duration::seconds(1),
        tree_print: None,
        output_cut: false,
        branch: None,
    }
}

fn shifted_turn(mut turn: Vec<Message>, by: Duration) -> Vec<Message> {
    for message in &mut turn {
        message.created_at += by;
    }
    turn
}

/// A turn with one `xade_check` MCP tool call and an optional checks report.
fn mcp_check_turn(
    tool: &str,
    payload: &str,
    output: &str,
    is_error: bool,
    report: Option<&str>,
) -> Vec<Message> {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(2_000);
    let mut call = msg(Role::ToolCall, "", Some((tool, "c1")), Some(payload));
    call.created_at = base;
    let mut res = msg(Role::ToolResult, output, Some((tool, "c1")), None);
    res.created_at = base + Duration::seconds(1);
    res.is_error = is_error;
    let reply = match report {
        Some(report) => format!("done\n\n```checks\n{report}\n```"),
        None => "done".into(),
    };
    let mut assistant = msg(Role::Assistant, &reply, None, None);
    assistant.created_at = base + Duration::seconds(2);
    vec![msg(Role::User, "go", None, None), call, res, assistant]
}

fn row_named<'a>(data: &'a ChecksSummary, name: &str) -> &'a CheckRow {
    data.checks
        .iter()
        .find(|row| row.name == name)
        .unwrap_or_else(|| panic!("no row {name}: {:?}", data.checks))
}

fn subagent_run(
    command: &str,
    at: OffsetDateTime,
    ok: bool,
    output: &str,
) -> xade_core::SubagentShell {
    xade_core::SubagentShell {
        command: command.into(),
        started_at: (at.unix_timestamp_nanos() / 1_000_000) as i64,
        is_error: !ok,
        output: output.into(),
        cut: false,
        shell_run: Some(xade_core::ShellRun {
            v: xade_core::SHELL_RUN_SCHEMA_VERSION,
            engine: xade_core::ShellEngine::Host,
            cwd: String::new(),
            start: 100,
            end: 101,
            exit: i32::from(!ok),
            pipes: Vec::new(),
        }),
    }
}

fn delegated_turn(runs: &[xade_core::SubagentShell], report: &str) -> Vec<Message> {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
    let mut payload = None;
    xade_core::set_subagent_shell(&mut payload, runs);
    let mut call = msg(Role::ToolCall, "", Some(("Task", "task-1")), Some("{}"));
    call.created_at = base + Duration::seconds(5);
    let mut result = msg(
        Role::ToolResult,
        "done",
        Some(("Task", "task-1")),
        payload.as_deref(),
    );
    result.created_at = base + Duration::seconds(6);
    let mut reply = msg(
        Role::Assistant,
        &format!("done\n\n```checks\n{report}\n```"),
        None,
        None,
    );
    reply.created_at = base + Duration::seconds(7);
    vec![msg(Role::User, "go", None, None), call, result, reply]
}

/// Existing tests evaluate relative to `/` unless they name a context explicitly.
fn evaluate(turn: &[Message], provider: ProviderId, running: &HashSet<String>) -> ChecksSummary {
    let mut state = CheckState::default();
    crate::evaluate(turn, provider, running, Path::new("/"), &mut state)
}

#[allow(clippy::too_many_arguments)]
fn apply_later_turns(
    rows: &mut [CheckRow],
    turn_ended_at: Option<OffsetDateTime>,
    later_messages: &[Message],
    local_runs: &[xade_core::LocalCheckRun],
    provider: ProviderId,
    running: &HashSet<String>,
) {
    let mut state = CheckState::default();
    crate::apply_later_turns(
        rows,
        turn_ended_at,
        later_messages,
        local_runs,
        provider,
        running,
        Path::new("/"),
        &mut state,
    );
}

fn eval_new(
    turn: &[Message],
    provider: ProviderId,
    running: &HashSet<String>,
    cwd: &Path,
) -> ChecksSummary {
    let mut state = CheckState::default();
    crate::evaluate(turn, provider, running, cwd, &mut state)
}

#[allow(clippy::too_many_arguments)]
fn apply_later_new(
    rows: &mut [CheckRow],
    turn_ended_at: Option<OffsetDateTime>,
    later_messages: &[Message],
    local_runs: &[xade_core::LocalCheckRun],
    provider: ProviderId,
    running: &HashSet<String>,
    cwd: &Path,
) {
    let mut state = CheckState::default();
    crate::apply_later_turns(
        rows,
        turn_ended_at,
        later_messages,
        local_runs,
        provider,
        running,
        cwd,
        &mut state,
    );
}

#[allow(clippy::too_many_arguments)]
fn extract(
    turn: &[Message],
    cwd: &Path,
    provider: ProviderId,
    running: &HashSet<String>,
) -> ChecksSummary {
    let mut state = CheckState::default();
    crate::evaluate(turn, provider, running, cwd, &mut state)
}

#[test]
fn reported_rows_order_failed_then_grey_then_passed() {
    let Some(ChecksBlock::Report(report)) = parse_checks(
        "pass | tests | Tests pass | cargo test\n\
         skip | e2e | Not run yet | later\n\
         fail | build | Build fails | cargo build\n\
         pass | lint | Lint clean | cargo clippy",
    ) else {
        panic!("report");
    };
    let rows = reported_rows(&report);
    let tones: Vec<_> = rows.iter().map(|row| tone(row.status)).collect();
    assert_eq!(
        tones,
        [
            CheckTone::Failed,
            CheckTone::Grey,
            CheckTone::Grey,
            CheckTone::Grey
        ]
    );
    assert_eq!(rows[0].name, "build");
    assert_eq!(rows[1].status, CheckStatus::PassedReported);
    assert_eq!(rows[2].status, CheckStatus::NotRun);
    assert_eq!(rows[3].status, CheckStatus::PassedReported);
}

/// A real turn: a failing test reproduced, fixed in one compound command that prints its own
/// summary, then a batch of three calls where the first one reformats the file.
#[test]
fn a_background_task_is_running_stopped_or_how_it_ended() {
    let status = |structured: Option<&str>, running: &[&str]| {
        let mut turn = shell_turn(&[("cargo build", "", false)], None);
        for m in &mut turn {
            if m.role == Role::ToolResult {
                m.tool_payload_json = structured.map(str::to_string);
            }
        }
        let running = running.iter().map(|id| id.to_string()).collect();
        extract(&turn, Path::new("/w"), ProviderId::Claude, &running).checks[0].status
    };
    let task = Some(r#"{"backgroundTaskId":"task-1"}"#);
    assert_eq!(status(None, &[]), CheckStatus::Passed);
    let foreground = Some(r#"{"stdout":"","stderr":""}"#);
    assert_eq!(status(foreground, &[]), CheckStatus::Passed);
    assert_eq!(status(task, &["c0"]), CheckStatus::Running);
    assert_eq!(status(task, &[]), CheckStatus::Stopped, "session gone");
    for (end, expected) in [
        ("completed", CheckStatus::Passed),
        ("failed", CheckStatus::Failed),
        ("stopped", CheckStatus::Stopped),
    ] {
        let saved = format!(r#"{{"backgroundTaskId":"task-1","xadeBackgroundEnd":"{end}"}}"#);
        assert_eq!(status(Some(&saved), &["c0"]), expected, "{end}");
    }
    assert_eq!(
        status(Some(r#"{"backgroundTaskId":""}"#), &[]),
        CheckStatus::Passed,
        "empty id is not a background task"
    );
}

#[test]
fn a_masked_background_command_that_completed_only_ran() {
    let status = |command: &str| {
        let mut turn = shell_turn(&[(command, "", false)], None);
        for m in &mut turn {
            if m.role == Role::ToolResult {
                m.tool_payload_json =
                    Some(r#"{"backgroundTaskId":"b1","xadeBackgroundEnd":"completed"}"#.into());
            }
        }
        extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new()).checks[0].status
    };
    assert_eq!(status("cd app && cargo test"), CheckStatus::Passed);
    assert_eq!(status("cargo test | tail -5"), CheckStatus::Ran);
    assert_eq!(status("cargo test; echo done"), CheckStatus::Ran);
}

#[test]
fn a_completed_background_check_passes_only_when_its_exit_code_is_its_own() {
    let status = |command: &str, structured: &str| {
        let mut turn = shell_turn(&[(command, "", false)], None);
        for m in &mut turn {
            if m.role == Role::ToolResult {
                m.tool_payload_json = Some(structured.into());
            }
        }
        extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new()).checks[0].status
    };
    let done = r#"{"backgroundTaskId":"task-1","xadeBackgroundEnd":"completed"}"#;
    for command in [
        "cargo test 2>&1",
        "cargo test &> test.log",
        "gh pr checks 1 --watch",
    ] {
        assert_eq!(status(command, done), CheckStatus::Passed, "{command}");
    }
    for command in [
        "cargo test 2>&1|tail -5",
        "cargo test >test.log;echo done",
        "cargo test 2>&1\necho done",
    ] {
        assert_eq!(status(command, done), CheckStatus::Ran, "{command}");
    }
    // The exit code is the last step's: it speaks for a lone check run there.
    for command in [
        "sleep 10; cargo test",
        "sleep 10\ncargo test 2>&1",
        "cd app && sleep 1; cargo test;",
    ] {
        assert_eq!(status(command, done), CheckStatus::Passed, "{command}");
    }
    for command in [
        "cargo test | tail",
        "cargo test; echo done",
        "cargo build; cargo test",
        "false || cargo test",
        "cat log | wc; cargo test",
        "sleep 10; cargo test &",
    ] {
        assert_eq!(status(command, done), CheckStatus::Ran, "{command}");
    }
    // A report naming the check reads the same.
    for (command, expected) in [
        ("sleep 10; cargo test", CheckStatus::Passed),
        ("cargo test 2>&1", CheckStatus::Passed),
        ("cargo test; echo done", CheckStatus::PassedReported),
    ] {
        let mut turn = shell_turn(
            &[(command, "", false)],
            Some("pass | tests | All | cargo test"),
        );
        for m in &mut turn {
            if m.role == Role::ToolResult {
                m.tool_payload_json = Some(done.into());
            }
        }
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks[0].status, expected, "{command}");
    }
    // In the foreground a redirected recognized command is trusted on exit 0.
    let foreground = r#"{"stdout":"","stderr":""}"#;
    assert_eq!(status("cargo build 2>&1", foreground), CheckStatus::Passed);
    assert_eq!(
        status("sleep 10; cargo build", foreground),
        CheckStatus::Ran
    );
    // `gh run watch` is a check only when its exit code follows the run.
    for structured in [foreground, done] {
        assert_eq!(
            status("gh run watch 1 --exit-status", structured),
            CheckStatus::Passed,
            "{structured}"
        );
        let mut turn = shell_turn(&[("gh run watch 1", "", false)], None);
        for m in &mut turn {
            if m.role == Role::ToolResult {
                m.tool_payload_json = Some(structured.into());
            }
        }
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert!(data.checks.is_empty(), "{structured}");
    }
}

#[test]
fn a_background_command_has_a_row_only_as_a_check() {
    let rows = |command: &str, report: Option<&str>| {
        let mut turn = shell_turn(&[(command, "", false)], report);
        for m in &mut turn {
            if m.role == Role::ToolResult {
                m.tool_payload_json = Some(r#"{"backgroundTaskId":"task-1"}"#.into());
            }
        }
        let running = HashSet::from(["c0".to_string()]);
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &running);
        let rows: Vec<_> = data
            .checks
            .iter()
            .map(|row| (row.name.clone(), row.status))
            .collect();
        (rows, data.background)
    };
    let running = |name: &str| (vec![(name.to_string(), CheckStatus::Running)], true);
    assert_eq!(rows("cargo test", None), running("cargo test"));
    assert_eq!(
        rows("gh run watch 1 --exit-status", None),
        running("gh run")
    );
    assert_eq!(rows("gh run watch 1", None), (vec![], false));
    assert_eq!(rows("npm run dev", None), (vec![], false));
    assert_eq!(
        rows("./ci.sh", Some("pass | CI | Pipeline | ./ci.sh")),
        running("CI")
    );
    assert_eq!(
        rows("cargo test", Some("skip | lint | Style | later")).0,
        [
            ("lint".to_string(), CheckStatus::NotRun),
            ("cargo test".to_string(), CheckStatus::Running),
        ],
        "the report's rows come first"
    );
}

#[test]
fn checks_report_table_uses_xade_evidence_and_failed_rows_come_first() {
    let report = "PASS | card tests | A | cargo test -p a\n\
        pass | build | B | cargo test -p b\n\
        pass | lint | Lint | npm run lint\n\
        pass | ghost | Ghost | ./never-ran.sh\n\
        fail | broken | Broken | anything\n\
        skip | suite | Full suite | not run yet";
    let turn = shell_turn(
        &[
            ("cargo test -p a", "test result: ok. 0 failed", false),
            ("cargo test -p b", "test result: FAILED. 1 failed", true),
            ("npm run lint", "all good", false),
        ],
        Some(report),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Grok, &HashSet::new());
    assert_eq!(data.checks.len(), 6);
    assert_eq!(data.checks[0].status, CheckStatus::Failed);
    assert_eq!(data.checks[1].status, CheckStatus::Failed);
    assert_eq!(row_named(&data, "card tests").status, CheckStatus::Passed);
    assert_eq!(
        row_named(&data, "build").status,
        CheckStatus::Failed,
        "Xade saw it fail, so a reported pass becomes Failed"
    );
    assert_eq!(row_named(&data, "lint").status, CheckStatus::Passed);
    assert_eq!(row_named(&data, "ghost").status, CheckStatus::NotConfirmed);
    assert_eq!(row_named(&data, "broken").status, CheckStatus::Failed);
    let skip = row_named(&data, "suite");
    assert_eq!(skip.status, CheckStatus::NotRun);
    assert_eq!(skip.detail, "not run yet");
    assert!(!skip.detail_is_command);
}

#[test]
fn reported_rows_are_capped_at_twenty_with_failures_first_and_cut_count() {
    let mut report = String::new();
    for i in 0..499 {
        report.push_str(&format!("pass | p{i} | Pass {i} | cmd {i}\n"));
    }
    report.push_str("fail | broken | Broken | cargo test");
    let turn = shell_turn(&[], Some(&report));
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 20);
    assert_eq!(data.checks_cut, 480);
    assert_eq!(data.checks[0].name, "broken");
    assert_eq!(data.checks[0].status, CheckStatus::Failed);
}

#[test]
fn checks_block_choice_ignores_quotes_and_takes_the_last_valid_block() {
    let quoted = vec![
        msg(Role::User, "go", None, None),
        msg(
            Role::Assistant,
            "> ```checks\n> pass | quoted | Quoted | cargo test\n> ```",
            None,
            None,
        ),
    ];
    let data = extract(
        &quoted,
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert!(data.checks.is_empty());

    let multiple = vec![
        msg(Role::User, "go", None, None),
        msg(
            Role::Assistant,
            "> ```checks\n> pass | quoted | Quoted | cargo test\n> ```\n\n\
             ```checks\npass | first | First | cargo check\n```\n\n\
             ```checks\nfail | last | Last | cargo test\n```",
            None,
            None,
        ),
    ];
    let data = extract(
        &multiple,
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(data.checks.len(), 1);
    assert_eq!(data.checks[0].name, "last");
    assert_eq!(data.checks[0].status, CheckStatus::Failed);
}

#[test]
fn checks_report_is_out_of_date_after_an_edit_or_restore() {
    let at = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
    let app_started = at;
    let edit = |t: OffsetDateTime| {
        Some(LastEdit {
            files: Some(t),
            locks: None,
            tree: None,
        })
    };
    let c = checks_row(CheckStatus::Passed, Some(at + Duration::seconds(10)));
    assert_eq!(c.shown_status(None, app_started), CheckStatus::Passed);
    assert_eq!(
        c.shown_status(edit(at + Duration::seconds(11)), app_started),
        CheckStatus::OutOfDate
    );
    assert_eq!(
        c.shown_status(edit(at + Duration::seconds(9)), app_started),
        CheckStatus::Passed,
        "an edit before the check does not"
    );
    assert_eq!(
        c.shown_status(None, at + Duration::seconds(11)),
        CheckStatus::OutOfDate,
        "a restored session never shows green"
    );
    assert_eq!(
        checks_row(CheckStatus::Failed, Some(at))
            .shown_status(edit(at + Duration::seconds(1)), app_started),
        CheckStatus::Failed
    );
    assert_eq!(
        checks_row(CheckStatus::NotRun, Some(at))
            .shown_status(edit(at + Duration::seconds(1)), app_started),
        CheckStatus::NotRun
    );
}

#[test]
fn lockfiles_only_stale_a_pass_if_changed_after_it_ended() {
    let start = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
    let end = start + Duration::seconds(10);
    let app_started = OffsetDateTime::UNIX_EPOCH;
    let row = |ended_at| CheckRow {
        status: CheckStatus::Passed,
        name: "tests".into(),
        description: String::new(),
        detail: "cargo test".into(),
        detail_is_command: true,
        started_at: Some(start),
        ended_at,
        no_tests: false,
        was_failing: false,
        output_call: None,
        tree: None,
        dir: None,
        foreign: false,
        foreign_edited_after: false,
        wrong_checkout: None,
        branch: None,
    };
    let edit = |files: Option<OffsetDateTime>, locks: Option<OffsetDateTime>| {
        Some(LastEdit {
            files,
            locks,
            tree: None,
        })
    };
    let mid = || Some(start + Duration::seconds(5));
    assert_eq!(
        row(Some(end)).shown_status(edit(None, mid()), app_started),
        CheckStatus::Passed,
        "a lockfile changed between start and end"
    );
    assert_eq!(
        row(Some(end)).shown_status(edit(None, Some(end + Duration::seconds(1))), app_started),
        CheckStatus::OutOfDate,
        "a lockfile changed after the end"
    );
    assert_eq!(
        row(Some(end)).shown_status(edit(mid(), None), app_started),
        CheckStatus::OutOfDate,
        "a source file changed between start and end"
    );
    assert_eq!(
        row(Some(end)).shown_status(edit(mid(), mid()), app_started),
        CheckStatus::OutOfDate,
        "a source file and a lockfile changed between start and end"
    );
    assert_eq!(
        row(None).shown_status(edit(None, Some(start + Duration::seconds(1))), app_started),
        CheckStatus::OutOfDate,
        "a background check's lockfile changed after start"
    );
    assert_eq!(
        row(Some(end)).shown_status(edit(mid(), None), app_started),
        CheckStatus::OutOfDate,
        "a lockfile saved in the editor during the run is a file edit"
    );

    let dir = std::env::temp_dir().join(format!("xade-lock-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let lock = dir.join("Cargo.lock");
    std::fs::write(&lock, "lock\n").unwrap();
    std::fs::remove_file(&lock).unwrap();
    let deleted = newest_edit_time(&[(lock, true)], start + Duration::seconds(5));
    assert_eq!(deleted.locks, None, "a deleted lockfile is a file edit");
    assert_eq!(
        row(Some(end)).shown_status(Some(deleted), app_started),
        CheckStatus::OutOfDate,
        "a lockfile deleted during the run"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn checks_report_adds_an_observed_failure_the_model_omitted() {
    let turn = shell_turn(
        &[
            ("npm run build", "error: build failed", true),
            ("cargo test -p a", "test result: ok. 0 failed", false),
        ],
        Some("pass | card tests | Result card tests | cargo test -p a"),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 2);
    assert_eq!(data.checks[0].status, CheckStatus::Failed);
    assert_eq!(data.checks[0].name, "npm run build");
    assert_eq!(data.checks[1].name, "card tests");
    assert_eq!(data.checks[1].status, CheckStatus::Passed);

    // A later successful run of the same command is the latest run and clears it.
    let turn = shell_turn(
        &[
            ("npm run build", "error: build failed", true),
            ("npm run build", "ok", false),
        ],
        Some("pass | build | Build | npm run build"),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 1);
    assert_eq!(data.checks[0].status, CheckStatus::Passed);
}

#[test]
fn no_report_shows_observed_checks_by_command_or_none() {
    let turn = shell_turn(
        &[(
            "cargo test --manifest-path foo/Cargo.toml",
            "test result: ok. 0 failed",
            false,
        )],
        None,
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 1);
    assert_eq!(data.checks[0].name, "cargo test");
    assert_eq!(
        data.checks[0].detail,
        "cargo test --manifest-path foo/Cargo.toml"
    );
    assert_ne!(data.checks[0].name, "Tests");
    assert_eq!(data.checks[0].status, CheckStatus::Passed);

    let ordinary = shell_turn(
        &[
            ("ls", "src", false),
            ("git status", "clean", false),
            ("rg missing src", "", true),
        ],
        None,
    );
    let data = extract(
        &ordinary,
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert!(data.checks.is_empty(), "ordinary commands are not checks");
    assert!(
        !data.saw_failure,
        "an ordinary failing command is not a check"
    );

    let empty = shell_turn(&[], None);
    let data = extract(&empty, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert!(data.checks.is_empty());
}

#[test]
fn reported_command_matches_inside_a_compound_pipeline_by_tokens() {
    let turn = shell_turn(
        &[(
            "cd app && PATH=/usr/bin:$PATH cargo test foo 2>&1 | tail -n 40",
            "test result: ok. 3 passed; 0 failed",
            false,
        )],
        Some("pass | tests | Foo tests | cargo test foo"),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 1);
    assert_eq!(data.checks[0].status, CheckStatus::PassedReported);
    assert_eq!(data.checks[0].name, "tests");
}

#[test]
fn go_test_with_no_tests_is_grey_but_a_real_ok_line_is_not() {
    let report = "pass | tests | Tests | go test ./...";
    for output in [
        "ok  \texample.com/pkg\t0.001s [no tests to run]\n",
        "?   \texample.com/pkg\t[no test files]\n",
    ] {
        let data = extract(
            &shell_turn(&[("go test ./...", output, false)], Some(report)),
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(data.checks[0].status, CheckStatus::PassedReported);
        assert!(data.checks[0].no_tests, "{output}");
    }

    let output = "?   \texample.com/empty\t[no test files]\nok  \texample.com/pkg\t0.1s\n";
    let data = extract(
        &shell_turn(&[("go test ./...", output, false)], Some(report)),
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(data.checks[0].status, CheckStatus::Passed);
    assert!(!data.checks[0].no_tests);
}

#[test]
fn a_leading_comment_does_not_hide_a_failing_check() {
    let turn = shell_turn(
        &[(
            "# run the tests\ncargo test",
            "test result: FAILED. 1 failed",
            true,
        )],
        Some("pass | tests | Tests | cargo test"),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].status, CheckStatus::Failed);
}

#[test]
fn recognizes_more_check_forms_and_keeps_mutating_forms_unrecognized() {
    let kind = |command: &str| detect_command(command).map(|(kind, _)| kind);
    for (command, expected) in [
        ("cargo fmt --check", CheckKind::Build),
        ("npm run test", CheckKind::Tests),
        ("npm run e2e", CheckKind::Tests),
        ("npm run build", CheckKind::Build),
        ("npm run lint", CheckKind::Build),
        ("npm run typecheck", CheckKind::Build),
        ("npm run check", CheckKind::Build),
        ("npm run format:check", CheckKind::Build),
        ("pnpm test", CheckKind::Tests),
        ("pnpm e2e", CheckKind::Tests),
        ("pnpm lint", CheckKind::Build),
        ("yarn test", CheckKind::Tests),
        ("yarn format:check", CheckKind::Build),
        ("bun test", CheckKind::Tests),
        ("bun run build", CheckKind::Build),
        ("deno test", CheckKind::Tests),
        ("deno check", CheckKind::Build),
        ("deno lint", CheckKind::Build),
        ("deno fmt --check", CheckKind::Build),
        ("eslint .", CheckKind::Build),
        ("biome check .", CheckKind::Build),
        ("biome lint .", CheckKind::Build),
        ("biome ci .", CheckKind::Build),
        ("prettier --check .", CheckKind::Build),
        ("prettier -c .", CheckKind::Build),
        ("ruff check .", CheckKind::Build),
        ("ruff format --check .", CheckKind::Build),
        ("ruff format --diff .", CheckKind::Build),
        ("mypy .", CheckKind::Build),
        ("pyright .", CheckKind::Build),
        ("golangci-lint run", CheckKind::Build),
        ("rubocop", CheckKind::Build),
        ("dotnet test", CheckKind::Tests),
        ("dotnet build", CheckKind::Build),
        ("bazel test //...", CheckKind::Tests),
        ("bazel build //...", CheckKind::Build),
        ("swift test", CheckKind::Tests),
        ("swift build", CheckKind::Build),
        ("mix test", CheckKind::Tests),
        ("zig test src/main.zig", CheckKind::Tests),
        ("zig build", CheckKind::Build),
        ("zig build test", CheckKind::Tests),
        ("mvn test", CheckKind::Tests),
        ("mvn verify", CheckKind::Tests),
        ("mvn package", CheckKind::Build),
        ("mvnw compile", CheckKind::Build),
        ("gradle test", CheckKind::Tests),
        ("gradle check", CheckKind::Tests),
        ("gradle build", CheckKind::Build),
        ("gradlew build", CheckKind::Build),
        ("just test", CheckKind::Tests),
        ("just e2e", CheckKind::Tests),
        ("just lint", CheckKind::Build),
        ("just check", CheckKind::Build),
        ("just build", CheckKind::Build),
        ("just typecheck", CheckKind::Build),
        ("just fmt-check", CheckKind::Build),
        ("python -m mypy .", CheckKind::Build),
        ("python3 -m ruff check .", CheckKind::Build),
    ] {
        assert_eq!(kind(command), Some(expected), "{command}");
    }
    for command in [
        "cargo fmt",
        "cargo fmt # --check",
        "cargo test --version",
        "mypy --version",
        "eslint --help",
        "pytest --version",
        "ruff check --exit-zero .",
        "prettier --check --write .",
        "prettier -c -w .",
        "eslint --fix .",
        "biome check --write .",
        "biome check --fix .",
        "biome lint --apply .",
        "biome ci --apply-unsafe .",
        "prettier --write .",
        "prettier .",
        "ruff check --fix .",
        "ruff format .",
        "golangci-lint run --fix .",
        "rubocop -a .",
        "rubocop -A .",
        "rubocop --autocorrect .",
        "rubocop --autocorrect-all .",
        "bun build",
        "just deploy",
        "git diff",
        "git status",
    ] {
        assert_eq!(kind(command), None, "{command}");
    }
}

#[test]
fn launchers_reach_the_real_command_and_short_names_stay_sensible() {
    let kind = |command: &str| detect_command(command).map(|(kind, _)| kind);
    for (command, expected) in [
        ("bunx eslint .", CheckKind::Build),
        ("pnpx vitest run", CheckKind::Tests),
        ("pnpm exec eslint .", CheckKind::Build),
        ("pnpm dlx playwright test", CheckKind::Tests),
        ("yarn dlx eslint .", CheckKind::Build),
        ("uv run pytest", CheckKind::Tests),
        ("uv run --with pytest mypy .", CheckKind::Build),
        ("uv run --python 3.12 -p . mypy .", CheckKind::Build),
        ("poetry run pytest", CheckKind::Tests),
        ("bundle exec rubocop", CheckKind::Build),
        ("nix develop -c cargo test", CheckKind::Tests),
        (
            "nix develop .#shell --command cargo build",
            CheckKind::Build,
        ),
    ] {
        assert_eq!(kind(command), Some(expected), "{command}");
    }
    assert_eq!(checks::short_command("pnpm exec eslint --fix ."), "eslint");
    assert_eq!(
        checks::short_command("nix develop -c cargo test"),
        "cargo test"
    );
    assert_eq!(checks::short_command("uv run pytest"), "pytest");
}

#[test]
fn git_diff_check_and_python_scripts_match_reported_checks() {
    for command in [r#"git diff --check"#, r#"python3 -c "assert 1""#] {
        let report = format!("pass | check | Check | {command}");
        let turn = shell_turn(&[(command, "", false)], Some(&report));
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1, "{command}: {:?}", data.checks);
        assert_eq!(data.checks[0].status, CheckStatus::Passed, "{command}");
    }
    let turn = shell_turn(
        &[(
            "git add . && cargo test",
            "test result: FAILED. 1 failed",
            true,
        )],
        Some("pass | tests | Tests | cargo test"),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].status, CheckStatus::PassedReported);
    let turn = shell_turn(&[("python3 -c \"print('cargo test')\"", "", false)], None);
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert!(data.checks.is_empty());
}

#[test]
fn subagent_shell_runs_count_as_observed_checks() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
    let report = "pass | tests | Tests | cargo test";
    let ok = subagent_run(
        "cargo test",
        base,
        true,
        "test result: ok. 5 passed; 0 failed",
    );
    let data = extract(
        &delegated_turn(std::slice::from_ref(&ok), report),
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].status, CheckStatus::Passed);
    assert_eq!(data.checks[0].started_at, Some(base));
    assert_eq!(data.checks[0].ended_at, None);

    let failed = subagent_run("cargo test", base, false, "test result: FAILED");
    let data = extract(
        &delegated_turn(&[failed], report),
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].status, CheckStatus::Failed);
}

#[test]
fn a_later_subagent_pass_hides_the_leads_fixed_failure() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
    let mut turn = vec![msg(Role::User, "go", None, None)];
    let mut lead_call = msg(
        Role::ToolCall,
        "",
        Some(("Bash", "lead-1")),
        Some(r#"{"command":"cargo test"}"#),
    );
    lead_call.created_at = base;
    let mut lead_result = msg(
        Role::ToolResult,
        "test result: FAILED. 1 failed",
        Some(("Bash", "lead-1")),
        None,
    );
    lead_result.is_error = true;
    lead_result.created_at = base + Duration::seconds(1);
    turn.extend([lead_call, lead_result]);
    let late = subagent_run(
        "cargo test",
        base + Duration::seconds(10),
        true,
        "test result: ok. 5 passed; 0 failed",
    );
    let mut payload = None;
    xade_core::set_subagent_shell(&mut payload, &[late]);
    let mut task_call = msg(Role::ToolCall, "", Some(("Task", "task-1")), Some("{}"));
    task_call.created_at = base + Duration::seconds(20);
    let mut task_result = msg(
        Role::ToolResult,
        "done",
        Some(("Task", "task-1")),
        payload.as_deref(),
    );
    task_result.created_at = base + Duration::seconds(21);
    let mut reply = msg(
        Role::Assistant,
        "done\n\n```checks\npass | tests | Tests | cargo test\n```",
        None,
        None,
    );
    reply.created_at = base + Duration::seconds(22);
    turn.extend([task_call, task_result, reply]);
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].status, CheckStatus::Passed);
    assert!(!data.saw_failure);
}

#[test]
fn a_fixed_failure_gets_no_row_but_an_unfixed_one_stays_red() {
    let turn = shell_turn(
        &[
            ("cargo test -p a", "test result: FAILED. 1 failed", true),
            ("cargo test", "test result: ok. 10 passed; 0 failed", false),
        ],
        Some("pass | tests | All tests pass | cargo test"),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(row_named(&data, "tests").status, CheckStatus::Passed);
    assert_eq!(
        data.checks.len(),
        1,
        "the fixed failure gets no row: {:?}",
        data.checks
    );
    assert!(!data.saw_failure, "a fixed failure is not still failed");

    let turn = shell_turn(
        &[("cargo test -p a", "test result: FAILED. 1 failed", true)],
        Some("pass | linter | Style clean | cargo fmt --check"),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    let failed = data
        .checks
        .iter()
        .find(|row| row.detail == "cargo test -p a")
        .expect("the omitted failure is listed");
    assert_eq!(
        failed.status,
        CheckStatus::Failed,
        "with no later pass it stays red"
    );
    assert!(data.saw_failure);

    // Same check tokens ignore wrappers, `--no-run` and `-j N`, but different filters differ.
    let turn = shell_turn(
        &[
            (
                "PATH=/usr/bin:$PATH systemd-run --user --scope -q -- cargo test -p a -j 2 --no-run",
                "error: failed",
                true,
            ),
            (
                "timeout 60 cargo test -p b",
                "test result: ok. 1 passed; 0 failed",
                false,
            ),
        ],
        None,
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert!(
        data.checks
            .iter()
            .any(|row| row.detail.contains("-p a") && row.status == CheckStatus::Failed),
        "a passing -p b must not hide a failed -p a: {:?}",
        data.checks
    );
    assert!(data
        .checks
        .iter()
        .any(|row| row.detail.contains("-p b") && row.status == CheckStatus::Passed));
    assert!(data.saw_failure);
}

#[test]
fn no_report_skips_a_fixed_failure_and_clears_saw_failure() {
    let turn = shell_turn(
        &[
            ("cargo test -p a", "test result: FAILED. 1 failed", true),
            ("cargo test", "test result: ok. 10 passed; 0 failed", false),
        ],
        Some("view"),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].detail, "cargo test");
    assert_eq!(data.checks[0].status, CheckStatus::Passed);
    assert!(data.view);
    assert!(!data.saw_failure);

    let turn = shell_turn(
        &[("cargo test -p a", "test result: FAILED. 1 failed", true)],
        Some("view"),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert!(data.saw_failure);
    assert_eq!(data.checks[0].status, CheckStatus::Failed);
}

#[test]
fn a_later_ran_run_with_a_reported_pass_fixes_a_failure() {
    let turn = shell_turn(
        &[
            ("cargo test -p a", "test result: FAILED. 1 failed", true),
            ("cargo test -p a 2>&1 | tail -3", "", false),
        ],
        Some("pass | tests | Tests pass | cargo test -p a"),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].status, CheckStatus::PassedReported);
    assert!(!data.saw_failure);
}

#[test]
fn a_masked_zero_test_run_does_not_leave_a_fixed_failure_red() {
    let zero = "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s";
    let turn = shell_turn(
        &[
            ("cargo test -p a", "test result: FAILED. 1 failed", true),
            ("cargo test -p a 2>&1 | tail -3", zero, false),
        ],
        Some("pass | tests | Tests pass | cargo test -p a"),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].status, CheckStatus::PassedReported);
    assert!(!data.checks[0].no_tests);
    assert!(!data.saw_failure);
    assert!(data
        .checks
        .iter()
        .all(|row| row.status != CheckStatus::Failed));
}

#[test]
fn a_reported_pass_that_xade_saw_fail_stays_red() {
    let turn = shell_turn(
        &[("cargo test -p a", "test result: FAILED. 1 failed", true)],
        Some("pass | tests | Tests pass | cargo test -p a"),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].status, CheckStatus::Failed);
    assert!(data.saw_failure);
}

#[test]
fn the_users_card_checks_keep_only_the_six_real_results() {
    let failed = [
        (
            "PATH=/usr/bin:$PATH systemd-run --user --scope -q -- cargo test -p xade",
            "error: test failed",
        ),
        (
            "PATH=/usr/bin:$PATH systemd-run --user --scope -q -- cargo test -p xade -j 2",
            "error: test failed",
        ),
        (
            "timeout 60 systemd-run --user --scope -- cargo test -p xade --no-run",
            "error: could not compile",
        ),
        (
            "env FOO=bar systemd-run --user --scope -q -- cargo test -p xade",
            "error: test failed",
        ),
    ];
    let mut calls: Vec<(&str, &str, bool)> = failed
        .iter()
        .map(|(command, output)| (*command, *output, true))
        .collect();
    calls.push((
        "PATH=/usr/bin:$PATH systemd-run --user --scope -q -- cargo test -p xade",
        "test result: ok. 8 passed; 0 failed",
        false,
    ));
    calls.push(("python3 - <<'PY'\nprint('cargo test')\nPY", "ok", false));
    calls.push((
        r#"grep -n "cargo test" src/checks.rs"#,
        "src/checks.rs:1",
        false,
    ));
    let report = "pass | tests | All tests | cargo test -p xade\n\
        pass | linter | Style clean | ./lint.sh\n\
        pass | types | Types | ./types.sh\n\
        pass | docs | Docs | ./docs.sh\n\
        pass | unit | Unit | ./unit.sh\n\
        pass | e2e | Browser | ./e2e.sh";
    let turn = shell_turn(&calls, Some(report));
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 6, "{:?}", data.checks);
    assert_eq!(row_named(&data, "tests").status, CheckStatus::Passed);
    assert!(
        data.checks
            .iter()
            .all(|row| row.name != "systemd-run" && row.name != "python3" && row.name != "grep"),
        "{:?}",
        data.checks
    );
}

#[test]
fn off_marker_sets_checks_off_without_rows() {
    let turn = vec![
        msg(Role::User, "do it", None, None),
        msg(Role::Assistant, "done\n\n```checks\noff\n```", None, None),
    ];
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert!(data.checks_off);
    assert!(data.checks.is_empty());
    assert!(!data.view);
    // Observed failures still come through red even with checks off.
    let turn = shell_turn(
        &[("cargo test", "test result: FAILED. 1 failed", true)],
        Some("off"),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert!(data.checks_off);
    assert_eq!(data.checks.len(), 1);
    assert_eq!(data.checks[0].status, CheckStatus::Failed);
}

#[test]
fn malformed_checks_block_is_treated_as_missing() {
    let turn = shell_turn(
        &[("cargo test", "test result: ok. 0 failed", false)],
        Some("not a check line\npass | | cargo test"),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 1);
    assert_eq!(data.checks[0].name, "cargo test");
    assert_eq!(data.checks[0].status, CheckStatus::Passed);
}

#[test]
fn newest_edit_time_uses_mtime_and_parent_for_deleted_files() {
    let dir = std::env::temp_dir().join(format!("xade-result-card-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.rs");
    std::fs::write(&path, "x\n").unwrap();
    let mtime = OffsetDateTime::from(std::fs::metadata(&path).unwrap().modified().unwrap());
    let arrival = mtime + Duration::seconds(30);
    assert_eq!(
        newest_edit_time(&[(path.clone(), false)], arrival).files,
        Some(mtime),
        "a surviving file's edit time is its mtime, not the comparison arrival"
    );
    // With another session having edited after a passing check, the check is stale.
    let c = checks_row(CheckStatus::Passed, Some(mtime - Duration::seconds(1)));
    assert_eq!(
        c.shown_status(
            Some(newest_edit_time(&[(path.clone(), false)], arrival)),
            OffsetDateTime::UNIX_EPOCH
        ),
        CheckStatus::OutOfDate,
        "a teammate edit after the check makes it stale"
    );
    let checked_after = checks_row(CheckStatus::Passed, Some(mtime + Duration::seconds(1)));
    assert_eq!(
        checked_after.shown_status(
            Some(newest_edit_time(&[(path.clone(), false)], arrival)),
            OffsetDateTime::UNIX_EPOCH
        ),
        CheckStatus::Passed,
        "an edit before the check leaves it fresh"
    );
    // Deleting the file for real leaves the parent directory's mtime as its edit time.
    std::fs::remove_file(&path).unwrap();
    let parent_mtime = OffsetDateTime::from(std::fs::metadata(&dir).unwrap().modified().unwrap());
    let deleted_arrival = parent_mtime + Duration::seconds(30);
    assert_eq!(
        newest_edit_time(&[(path.clone(), true)], deleted_arrival).files,
        Some(parent_mtime),
        "a deleted file uses its parent directory's mtime, not the comparison arrival"
    );
    assert_eq!(
        newest_edit_time(&[(path, false)], deleted_arrival).files,
        Some(parent_mtime),
        "a file removed before it could be stat'd falls back to its parent's mtime"
    );

    // Removing a directory tree uses the nearest surviving ancestor's mtime.
    let gone = dir.join("gone");
    let nested = gone.join("nested").join("b.rs");
    std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
    std::fs::write(&nested, "y\n").unwrap();
    std::fs::remove_dir_all(&gone).unwrap();
    let dir_mtime = OffsetDateTime::from(std::fs::metadata(&dir).unwrap().modified().unwrap());
    let gone_arrival = dir_mtime + Duration::seconds(30);
    assert_eq!(
        newest_edit_time(&[(nested, true)], gone_arrival).files,
        Some(dir_mtime),
        "a removed directory's file walks up to the nearest existing ancestor"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn newest_edit_time_keeps_existing_lockfiles_apart() {
    let dir = std::env::temp_dir().join(format!("xade-locks-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let lock = dir.join("Cargo.lock");
    let source = dir.join("src").join("a.rs");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&lock, "lock\n").unwrap();
    std::fs::write(&source, "fn a() {}\n").unwrap();
    let lock_mtime = OffsetDateTime::from(std::fs::metadata(&lock).unwrap().modified().unwrap());
    let source_mtime =
        OffsetDateTime::from(std::fs::metadata(&source).unwrap().modified().unwrap());
    let arrival = lock_mtime + Duration::seconds(30);
    let times = newest_edit_time(&[(lock.clone(), false), (source.clone(), false)], arrival);
    assert_eq!(times.locks, Some(lock_mtime));
    assert_eq!(times.files, Some(source_mtime));

    let empty_arrival = OffsetDateTime::UNIX_EPOCH + Duration::seconds(50);
    assert_eq!(
        newest_edit_time(&[], empty_arrival),
        LastEdit {
            files: Some(empty_arrival),
            locks: None,
            tree: None,
        }
    );
    assert!(is_lockfile(&dir.join("package-lock.json")));
    assert!(is_lockfile(&dir.join("go.sum")));
    assert!(!is_lockfile(&dir.join("Cargo.lock.bak")));
    assert!(!is_lockfile(&source));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn view_marker_is_ignored_when_mixed_with_check_lines() {
    let view = vec![
        msg(Role::User, "show me", None, None),
        msg(Role::Assistant, "here\n\n```checks\nview\n```", None, None),
    ];
    let data = extract(&view, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert!(data.view);
    assert!(data.checks.is_empty());
    assert!(!data.saw_failure);

    let failed = shell_turn(
        &[("cargo test", "test result: FAILED. 1 failed", true)],
        Some("view"),
    );
    let data = extract(
        &failed,
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert!(data.view);
    assert!(data.saw_failure);
    assert_eq!(data.checks[0].status, CheckStatus::Failed);

    let failing_rg = shell_turn(&[("rg missing src", "", true)], Some("view"));
    let data = extract(
        &failing_rg,
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert!(data.view);
    assert!(!data.saw_failure, "an ordinary command is not a check");
    assert!(data.checks.is_empty());

    let mixed = vec![
        msg(Role::User, "fix", None, None),
        msg(
            Role::Assistant,
            "done\n\n```checks\nview\npass | linter | Style clean | cargo fmt --check\n```",
            None,
            None,
        ),
    ];
    let data = extract(&mixed, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert!(!data.view, "mixed block uses its check lines");
    assert_eq!(data.checks.len(), 1);
    assert_eq!(data.checks[0].name, "linter");
}

#[test]
fn heredocs_quotes_and_tool_arguments_are_never_checks() {
    let none_for = |command: &str| detect_command(command);
    for command in [
        "python3 - <<'PY'\ncargo test\nprint('cargo build')\nPY",
        "cat <<EOF\ncargo test\nEOF",
        "bash <<-EOF\n\tcargo test -p xade\n\tEOF",
        "echo \"a; cargo test\"",
        "echo \"cargo test\"",
        "grep -n \"cargo test\" src/lib.rs",
        "rg \"cargo test\"",
        "sed -i 's/cargo test/x/' a.rs",
        "git commit -m \"cargo test\"",
        "python3 -c \"print('cargo test')\"",
        "\"cargo test\"",
    ] {
        assert!(none_for(command).is_none(), "{command} is not a check");
    }
    assert_eq!(
        detect_command("python3 -m pytest -q")
            .expect("python -m pytest is a check")
            .0,
        CheckKind::Tests
    );
    assert_eq!(
        detect_command("cargo test <<'EOF'\ncargo build\nEOF")
            .expect("the command before a heredoc is a check")
            .0,
        CheckKind::Tests
    );

    // Text in a denied command's arguments never confirms a reported check.
    let grep = shell_turn(
        &[("grep cargo test src/lib.rs", "ok", false)],
        Some("pass | tests | Tests | cargo test"),
    );
    let data = extract(&grep, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 1);
    assert_eq!(
        data.checks[0].status,
        CheckStatus::NotConfirmed,
        "grep arguments are data, not a cargo test run"
    );

    let script = shell_turn(
        &[("./check.sh", "ok", false)],
        Some("pass | project | All | ./check.sh"),
    );
    let data = extract(
        &script,
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(data.checks.len(), 1);
    assert_eq!(data.checks[0].status, CheckStatus::Passed);
}

#[test]
fn a_pass_after_a_failure_says_it_was_failing() {
    let fail = ("cargo test", "test result: FAILED. 1 failed", true);
    let pass = ("cargo test", "test result: ok. 3 passed; 0 failed", false);
    let report = "pass | tests | Tests | cargo test";
    let checks = |turn: Vec<Message>| {
        extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new()).checks
    };
    let rows = checks(shell_turn(&[fail, pass], None));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, CheckStatus::Passed);
    assert!(rows[0].was_failing, "without a report");
    let rows = checks(shell_turn(&[fail, pass], Some(report)));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, CheckStatus::Passed);
    assert!(rows[0].was_failing, "with a report");

    let rows = checks(shell_turn(&[pass], None));
    assert!(!rows[0].was_failing, "pass only");
    let rows = checks(shell_turn(&[pass], Some(report)));
    assert!(!rows[0].was_failing, "pass only with report");

    let rows = checks(shell_turn(
        &[
            ("cargo test -p one", "test result: FAILED. 1 failed", true),
            (
                "cargo test -p two",
                "test result: ok. 2 passed; 0 failed",
                false,
            ),
        ],
        None,
    ));
    assert!(rows.iter().all(|row| !row.was_failing), "another check");

    let rows = checks(shell_turn(&[pass, fail], None));
    assert_eq!(rows[0].status, CheckStatus::Failed);
    assert!(!rows[0].was_failing, "pass then fail");

    let zero = "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out";
    let rows = checks(shell_turn(&[fail, ("cargo test", zero, false)], None));
    assert_eq!(rows[0].status, CheckStatus::Ran);
    assert!(!rows[0].was_failing, "zero tests without report");
    let rows = checks(shell_turn(
        &[fail, ("cargo test", zero, false)],
        Some(report),
    ));
    assert_eq!(rows[0].status, CheckStatus::PassedReported);
    assert!(!rows[0].was_failing, "zero tests with report");

    let rows = extract(
        &without_shell_runs(shell_turn(
            &[fail, ("cargo test", "no summary here", false)],
            None,
        )),
        Path::new("/w"),
        ProviderId::Grok,
        &HashSet::new(),
    )
    .checks;
    assert_eq!(rows[0].status, CheckStatus::Ran);
    assert!(!rows[0].was_failing, "ran");
    let rows = checks(shell_turn(
        &[fail, ("./check.sh", "1 test FAILED", false)],
        Some("pass | tests | Tests | ./check.sh"),
    ));
    let reported = rows.iter().find(|row| row.name == "tests").unwrap();
    assert_eq!(reported.status, CheckStatus::Passed);
    assert!(!reported.was_failing, "passed reported");

    let build = ("cargo build", "Finished dev", false);
    let rows = checks(shell_turn(&[fail, build], None));
    assert!(rows.iter().all(|row| !row.was_failing), "another kind");
}

#[test]
fn output_call_is_the_latest_matched_run_and_none_when_not_foreground() {
    let pass = ("cargo test", "test result: ok. 3 passed; 0 failed", false);
    let data = extract(
        &shell_turn(&[pass, pass], None),
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(data.checks.len(), 1);
    assert_eq!(data.checks[0].output_call.as_deref(), Some("c1"));
    let report = "pass | tests | Tests | cargo test";
    let data = extract(
        &shell_turn(&[pass, pass], Some(report)),
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(data.checks[0].output_call.as_deref(), Some("c1"));

    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
    let mut turn = vec![msg(Role::User, "go", None, None)];
    let payload =
        serde_json::json!({"command": "cargo test", "run_in_background": true}).to_string();
    let mut call = msg(Role::ToolCall, "", Some(("Bash", "bg1")), Some(&payload));
    call.created_at = base;
    let mut result = msg(
        Role::ToolResult,
        "started",
        Some(("Bash", "bg1")),
        Some(r#"{"backgroundTaskId":"task-1"}"#),
    );
    result.created_at = base + Duration::seconds(1);
    turn.push(call);
    turn.push(result);
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].output_call, None, "background");

    let ok = subagent_run(
        "cargo test",
        base,
        true,
        "test result: ok. 5 passed; 0 failed",
    );
    let data = extract(
        &delegated_turn(std::slice::from_ref(&ok), report),
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(data.checks.len(), 1);
    assert_eq!(data.checks[0].output_call, None, "subagent");

    let data = extract(
        &shell_turn(&[], Some(report)),
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(data.checks.len(), 1);
    assert_eq!(data.checks[0].status, CheckStatus::NotConfirmed);
    assert_eq!(data.checks[0].output_call, None, "unobserved");
}

#[test]
fn evaluate_checks_a_plain_turn_without_desktop_code() {
    let turn = shell_turn(
        &[("cargo test", "test result: ok. 2 passed; 0 failed", false)],
        Some("pass | tests | Tests | cargo test"),
    );
    let summary = evaluate(&turn, ProviderId::Claude, &HashSet::new());
    assert_eq!(summary.checks.len(), 1);
    assert_eq!(summary.checks[0].status, CheckStatus::Passed);
    assert_eq!(summary.checks[0].name, "tests");
    assert!(summary.reported);
    assert!(!summary.saw_failure);
    assert_eq!(summary.checks_cut, 0);
}

fn test_git(dir: &Path, args: &[&str]) -> std::process::Output {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn init_test_repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    test_git(dir, &["init", "-q"]);
    test_git(dir, &["config", "user.email", "test@example.com"]);
    test_git(dir, &["config", "user.name", "Test"]);
}

fn print_tree(dir: &Path) -> Result<TreePrint, PrintError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tree_print(dir))
}

fn write_file(dir: &Path, rel: &str, content: &str) {
    let path = dir.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

#[test]
fn tree_print_text_round_trips_and_rejects_bad_text() {
    let print = TreePrint {
        files: [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0, 1, 2, 3, 4, 5, 6, 7,
        ],
        locks: [0xff; 16],
    };
    let text = print.to_text();
    assert_eq!(text.len(), 65);
    assert_eq!(TreePrint::parse(&text), Some(print));
    assert_eq!(TreePrint::parse(&text.to_uppercase()), Some(print));
    assert_eq!(TreePrint::parse("not-a-print"), None);
    assert_eq!(TreePrint::parse(&format!("{text}:x")), None);
    assert_eq!(
        TreePrint::parse(&format!("{}:{}", "0".repeat(31), "0".repeat(32))),
        None
    );
    assert_eq!(
        TreePrint::parse(&format!("{}:{}", "g".repeat(32), "0".repeat(32))),
        None
    );
}

#[test]
fn tree_print_sees_a_same_length_edit_right_after_git_add() {
    let temp = tempfile::TempDir::new().unwrap();
    let dir = temp.path();
    init_test_repo(dir);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let wait = std::time::Duration::from_nanos(u64::from(1_000_000_000 - now.subsec_nanos()))
        + std::time::Duration::from_millis(5);
    std::thread::sleep(wait);
    write_file(dir, "f.txt", "aaaa");
    test_git(dir, &["add", "f.txt"]);
    let first = print_tree(dir).unwrap();
    write_file(dir, "f.txt", "bbbb");
    std::thread::sleep(std::time::Duration::from_millis(1_200));
    let second = print_tree(dir).unwrap();
    assert_ne!(
        first, second,
        "a same-length edit after git add must change the print"
    );
}

#[test]
fn tree_print_same_clean_after_add_commit_and_touch() {
    let temp = tempfile::TempDir::new().unwrap();
    let dir = temp.path();
    init_test_repo(dir);
    write_file(dir, "a.txt", "one\n");
    test_git(dir, &["add", "a.txt"]);
    test_git(dir, &["commit", "-qm", "init"]);

    let clean = print_tree(dir).unwrap();
    assert_eq!(print_tree(dir).unwrap(), clean, "clean stays the same");

    write_file(dir, "a.txt", "two\n");
    let edited = print_tree(dir).unwrap();
    assert_ne!(edited, clean, "an edit changes the print");
    test_git(dir, &["add", "a.txt"]);
    assert_eq!(print_tree(dir).unwrap(), edited, "staging changes nothing");
    test_git(dir, &["commit", "-qm", "two"]);
    assert_eq!(
        print_tree(dir).unwrap(),
        edited,
        "committing changes nothing"
    );
    let now = std::time::SystemTime::now() + std::time::Duration::from_secs(2);
    std::fs::File::options()
        .write(true)
        .open(dir.join("a.txt"))
        .unwrap()
        .set_modified(now)
        .unwrap();
    assert_eq!(print_tree(dir).unwrap(), edited, "touch changes nothing");
}

#[test]
fn tree_print_changes_on_edit_new_file_delete_and_rename_and_returns_after_undo() {
    let temp = tempfile::TempDir::new().unwrap();
    let dir = temp.path();
    init_test_repo(dir);
    write_file(dir, "a.txt", "one\n");
    test_git(dir, &["add", "a.txt"]);
    test_git(dir, &["commit", "-qm", "init"]);
    let base = print_tree(dir).unwrap();

    write_file(dir, "a.txt", "two\n");
    let edited = print_tree(dir).unwrap();
    assert_ne!(edited, base);
    write_file(dir, "a.txt", "one\n");
    assert_eq!(
        print_tree(dir).unwrap(),
        base,
        "undoing an edit returns the print"
    );

    write_file(dir, "b.txt", "new\n");
    let added = print_tree(dir).unwrap();
    assert_ne!(added, base);
    std::fs::remove_file(dir.join("b.txt")).unwrap();
    assert_eq!(
        print_tree(dir).unwrap(),
        base,
        "removing the new file returns the print"
    );

    std::fs::remove_file(dir.join("a.txt")).unwrap();
    assert_ne!(
        print_tree(dir).unwrap(),
        base,
        "a deletion changes the print"
    );
    write_file(dir, "a.txt", "one\n");
    assert_eq!(
        print_tree(dir).unwrap(),
        base,
        "restoring the deleted file returns the print"
    );

    let renamed = dir.join("renamed.txt");
    std::fs::rename(dir.join("a.txt"), &renamed).unwrap();
    assert_ne!(print_tree(dir).unwrap(), base, "a rename changes the print");
    std::fs::rename(&renamed, dir.join("a.txt")).unwrap();
    assert_eq!(
        print_tree(dir).unwrap(),
        base,
        "renaming back returns the print"
    );
}

#[cfg(unix)]
#[test]
fn tree_print_changes_on_chmod_x_and_returns_after_undo() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::TempDir::new().unwrap();
    let dir = temp.path();
    init_test_repo(dir);
    write_file(dir, "a.sh", "echo hi\n");
    test_git(dir, &["add", "a.sh"]);
    test_git(dir, &["commit", "-qm", "init"]);
    let base = print_tree(dir).unwrap();
    let path = dir.join("a.sh");
    let mut perms = std::fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&path, perms).unwrap();
    assert_ne!(print_tree(dir).unwrap(), base, "chmod +x changes the print");
    let mut perms = std::fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o644);
    std::fs::set_permissions(&path, perms).unwrap();
    assert_eq!(
        print_tree(dir).unwrap(),
        base,
        "undoing chmod returns the print"
    );
}

#[test]
fn tree_print_moves_a_lockfile_edit_into_locks_only() {
    let temp = tempfile::TempDir::new().unwrap();
    let dir = temp.path();
    init_test_repo(dir);
    write_file(dir, "src/a.rs", "fn a() {}\n");
    write_file(dir, "Cargo.lock", "version = 1\n");
    test_git(dir, &["add", "."]);
    test_git(dir, &["commit", "-qm", "init"]);
    let base = print_tree(dir).unwrap();

    write_file(dir, "Cargo.lock", "version = 2\n");
    let locked = print_tree(dir).unwrap();
    assert_eq!(locked.files, base.files);
    assert_ne!(locked.locks, base.locks);
    write_file(dir, "Cargo.lock", "version = 1\n");
    assert_eq!(print_tree(dir).unwrap(), base);

    write_file(dir, "src/a.rs", "fn a() { b(); }\n");
    let source = print_tree(dir).unwrap();
    assert_ne!(source.files, base.files);
    assert_eq!(source.locks, base.locks);
}

#[test]
fn tree_print_leaves_the_real_index_and_object_store_untouched() {
    let temp = tempfile::TempDir::new().unwrap();
    let dir = temp.path();
    init_test_repo(dir);
    write_file(dir, "a.txt", "one\n");
    test_git(dir, &["add", "a.txt"]);
    test_git(dir, &["commit", "-qm", "init"]);
    write_file(dir, "a.txt", "two\n");
    write_file(dir, "untracked.txt", "new\n");
    let index = dir.join(".git/index");
    let before_index = std::fs::read(&index).unwrap();
    let before_objects = test_git(dir, &["count-objects"]).stdout;
    let _ = print_tree(dir).unwrap();
    assert_eq!(
        std::fs::read(&index).unwrap(),
        before_index,
        "real index bytes stay the same"
    );
    assert_eq!(
        test_git(dir, &["count-objects"]).stdout,
        before_objects,
        "no objects are written"
    );
}

#[test]
fn tree_print_handles_newline_names_and_an_unborn_repo() {
    let temp = tempfile::TempDir::new().unwrap();
    let dir = temp.path();
    init_test_repo(dir);
    write_file(dir, "line\nbreak.txt", "one\n");
    let first = print_tree(dir).unwrap();
    write_file(dir, "line\nbreak.txt", "two\n");
    let second = print_tree(dir).unwrap();
    assert_ne!(first, second);
    write_file(dir, "line\nbreak.txt", "one\n");
    assert_eq!(print_tree(dir).unwrap(), first);
}

#[test]
fn tree_print_follows_a_linked_worktree() {
    let temp = tempfile::TempDir::new().unwrap();
    let main = temp.path().join("main");
    init_test_repo(&main);
    write_file(&main, "a.txt", "one\n");
    test_git(&main, &["add", "a.txt"]);
    test_git(&main, &["commit", "-qm", "init"]);
    let wt = temp.path().join("wt");
    let wt_str = wt.to_str().unwrap();
    test_git(&main, &["worktree", "add", "-q", "-b", "work", wt_str]);
    let base = print_tree(&wt).unwrap();
    write_file(&wt, "a.txt", "two\n");
    let changed = print_tree(&wt).unwrap();
    assert_ne!(changed, base);
    write_file(&main, "outside.txt", "only main\n");
    assert_eq!(
        print_tree(&wt).unwrap(),
        changed,
        "main's edits do not affect the worktree"
    );
}

#[test]
fn tree_print_of_a_subfolder_ignores_outside_edits() {
    let temp = tempfile::TempDir::new().unwrap();
    let dir = temp.path();
    init_test_repo(dir);
    write_file(dir, "sub/a.txt", "one\n");
    write_file(dir, "outside.txt", "one\n");
    test_git(dir, &["add", "."]);
    test_git(dir, &["commit", "-qm", "init"]);
    let sub = dir.join("sub");
    let base = print_tree(&sub).unwrap();
    write_file(dir, "outside.txt", "two\n");
    assert_eq!(print_tree(&sub).unwrap(), base, "outside edits are ignored");
    write_file(&sub, "a.txt", "two\n");
    assert_ne!(print_tree(&sub).unwrap(), base, "inside edits count");
}

#[test]
fn tree_print_rejects_nested_repos_submodules_and_non_git_folders() {
    let temp = tempfile::TempDir::new().unwrap();
    let non_git = temp.path().join("plain");
    std::fs::create_dir_all(&non_git).unwrap();
    assert_eq!(print_tree(&non_git).unwrap_err(), PrintError::Unsupported);

    let nested_root = temp.path().join("nested-root");
    init_test_repo(&nested_root);
    write_file(&nested_root, "a.txt", "one\n");
    test_git(&nested_root, &["add", "a.txt"]);
    test_git(&nested_root, &["commit", "-qm", "init"]);
    let nested = nested_root.join("nested");
    init_test_repo(&nested);
    write_file(&nested, "n.txt", "n\n");
    assert_eq!(
        print_tree(&nested_root).unwrap_err(),
        PrintError::Unsupported
    );

    let sub_root = temp.path().join("sub-root");
    init_test_repo(&sub_root);
    write_file(&sub_root, "a.txt", "one\n");
    test_git(&sub_root, &["add", "a.txt"]);
    test_git(&sub_root, &["commit", "-qm", "init"]);
    std::fs::create_dir_all(sub_root.join("sub")).unwrap();
    test_git(
        &sub_root,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            "160000,1111111111111111111111111111111111111111,sub",
        ],
    );
    assert_eq!(print_tree(&sub_root).unwrap_err(), PrintError::Unsupported);
}

#[test]
fn shown_status_adds_the_tree_print_to_the_time_rule() {
    let at = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
    let later = at + Duration::seconds(10);
    let print = TreePrint {
        files: [1; 16],
        locks: [2; 16],
    };
    let other = TreePrint {
        files: [3; 16],
        locks: [4; 16],
    };
    let row = |tree| CheckRow {
        status: CheckStatus::Passed,
        name: "tests".into(),
        description: String::new(),
        detail: "cargo test".into(),
        detail_is_command: true,
        started_at: Some(at),
        ended_at: Some(at),
        no_tests: false,
        was_failing: false,
        output_call: None,
        tree,
        dir: None,
        foreign: false,
        foreign_edited_after: false,
        wrong_checkout: None,
        branch: None,
    };
    let edit = |files, locks, tree| Some(LastEdit { files, locks, tree });

    assert_eq!(
        row(Some(print)).shown_status(edit(None, None, Some((print, at))), later),
        CheckStatus::Passed,
        "equal prints cancel the restart rule"
    );
    assert_eq!(
        row(Some(print)).shown_status(edit(None, None, Some((other, at))), at),
        CheckStatus::OutOfDate,
        "different prints are out of date"
    );
    assert_eq!(
        row(None).shown_status(edit(None, None, Some((print, at))), later),
        CheckStatus::OutOfDate,
        "no stored print keeps the restart rule"
    );
    assert_eq!(
        row(Some(print)).shown_status(edit(None, None, None), later),
        CheckStatus::OutOfDate,
        "no tree now keeps the restart rule"
    );
    assert_eq!(
        row(Some(print)).shown_status(Some(LastEdit::default()), later),
        CheckStatus::OutOfDate,
        "no tree now keeps the restart rule"
    );
    assert_eq!(
        row(Some(print)).shown_status(None, at),
        CheckStatus::Passed,
        "in the same app run no print either side keeps 2.8 behavior"
    );
    assert_eq!(
        row(Some(print)).shown_status(
            edit(Some(at + Duration::seconds(1)), None, Some((print, at))),
            at
        ),
        CheckStatus::OutOfDate,
        "equal prints with a later file edit are still out of date"
    );
    assert_eq!(
        row(Some(print)).shown_status(
            edit(None, Some(at + Duration::seconds(1)), Some((print, at))),
            at
        ),
        CheckStatus::OutOfDate,
        "equal prints with a later lockfile edit are out of date"
    );
    assert_eq!(
        row(Some(print)).shown_status(edit(None, None, Some((print, later))), at),
        CheckStatus::Passed,
        "equal prints with a shorter time rule stay green"
    );
}

#[test]
fn a_matching_print_started_at_or_after_an_edit_proves_the_pass_fresh() {
    let at = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
    let end = at + Duration::seconds(2);
    let edit = at + Duration::seconds(5);
    let print = TreePrint {
        files: [1; 16],
        locks: [2; 16],
    };
    let other = TreePrint {
        files: [3; 16],
        locks: [4; 16],
    };
    let row = |tree| CheckRow {
        status: CheckStatus::Passed,
        name: "tests".into(),
        description: String::new(),
        detail: "cargo test".into(),
        detail_is_command: true,
        started_at: Some(at),
        ended_at: Some(end),
        no_tests: false,
        was_failing: false,
        output_call: None,
        tree,
        dir: None,
        foreign: false,
        foreign_edited_after: false,
        wrong_checkout: None,
        branch: None,
    };
    let last = |files, locks, tree| {
        Some(LastEdit {
            files,
            locks,
            tree: Some(tree),
        })
    };

    assert_eq!(
        row(Some(print)).shown_status(last(Some(edit), None, (print, edit)), end),
        CheckStatus::Passed,
        "a matching print started at the file edit proves it"
    );
    assert_eq!(
        row(Some(print)).shown_status(
            last(Some(edit), None, (print, edit + Duration::seconds(1))),
            end
        ),
        CheckStatus::Passed,
        "a matching print started after the file edit proves it"
    );
    assert_eq!(
        row(Some(print)).shown_status(
            last(Some(edit), None, (print, edit - Duration::seconds(1))),
            end
        ),
        CheckStatus::OutOfDate,
        "a print older than the file edit does not prove it"
    );
    assert_eq!(
        row(Some(print)).shown_status(last(None, Some(edit), (print, edit)), end),
        CheckStatus::Passed,
        "a matching print started at the lockfile edit proves it"
    );
    assert_eq!(
        row(Some(print)).shown_status(
            last(None, Some(edit), (print, edit - Duration::seconds(1))),
            end
        ),
        CheckStatus::OutOfDate,
        "a print older than the lockfile edit does not prove it"
    );
    assert_eq!(
        row(Some(print)).shown_status(last(None, None, (other, edit)), end),
        CheckStatus::OutOfDate,
        "a different print is out of date"
    );
    assert_eq!(
        row(Some(print)).shown_status(
            last(Some(edit), Some(edit), (other, edit + Duration::seconds(1))),
            end
        ),
        CheckStatus::OutOfDate,
        "a different print is out of date even when taken later"
    );
}

#[test]
fn last_edit_merge_keeps_the_later_tree_and_newest_ignores_it() {
    let at = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
    let first = TreePrint {
        files: [1; 16],
        locks: [2; 16],
    };
    let second = TreePrint {
        files: [3; 16],
        locks: [4; 16],
    };
    let a = LastEdit {
        files: None,
        locks: None,
        tree: Some((first, at)),
    };
    let b = LastEdit {
        files: None,
        locks: None,
        tree: Some((second, at + Duration::seconds(1))),
    };
    assert_eq!(a.merge(b).tree, b.tree);
    assert_eq!(b.merge(a).tree, b.tree);
    assert_eq!(a.newest(), None);
}

#[test]
fn xade_cli_and_installed_validators_are_recognized_with_negative_cases() {
    let kind = |command: &str| detect_command(command).map(|(kind, _)| kind);
    let xade_cases = [
        "xade check README.md",
        "xade check clean.md docs/other.md",
        "xade check -- --weird.md",
        "CI=1 xade check README.md",
        "timeout 60 xade check README.md",
        "/opt/xade/bin/xade check README.md",
        "xade fmt --check README.md",
        "xade fmt --check -- 'my file.md'",
    ];
    #[cfg(not(windows))]
    for command in xade_cases {
        assert_eq!(kind(command), Some(CheckKind::Build), "{command}");
    }
    #[cfg(windows)]
    for command in xade_cases {
        assert_eq!(
            kind(command),
            None,
            "real xade CLI shell calls are excluded on Windows: {command}"
        );
    }
    for command in [
        "actionlint",
        "actionlint .github/workflows/ci.yml",
        "shellcheck build.sh",
        "shellcheck -x build.sh",
        "rumdl check README.md",
        "rumdl check --fail-on warning README.md",
        "bash -n build.sh",
        "sh -n build.sh",
    ] {
        assert_eq!(kind(command), Some(CheckKind::Build), "{command}");
    }
    for command in [
        "xade",
        "xade check",
        "xade check --",
        "xade check --help",
        "xade check --unknown README.md",
        "xade check README.md --help",
        "xade fmt",
        "xade fmt README.md",
        "xade fmt -- README.md",
        "xade fmt --check",
        "xade fmt --check --",
        "xade fmt --check --help",
        "xade fmt --check --unknown README.md",
        "rumdl fmt README.md",
        "rumdl fmt --check README.md",
        "rumdl check --fix README.md",
        "rumdl check -h README.md",
        "rumdl check --fail-on never README.md",
        "rumdl check --fail-on=never README.md",
        "rumdl check README.md --fail-on never",
        "rumdl check --help",
        "actionlint --version",
        "actionlint --help",
        "actionlint -version",
        "actionlint -h",
        "actionlint -help",
        "actionlint -init-config",
        "shellcheck --version",
        "shellcheck --help",
        "shellcheck -V",
        "shellcheck --list-optional",
        "bash build.sh",
        "bash -c 'echo hi'",
        "bash -n",
        "bash -n -c 'echo hi'",
        "bash -nc 'echo hi'",
        "bash --version",
        "sh -n",
    ] {
        assert_eq!(kind(command), None, "{command}");
    }
    #[cfg(not(windows))]
    {
        assert_eq!(checks::short_command("xade check README.md"), "xade check");
        assert_eq!(
            checks::short_command("xade fmt --check README.md"),
            "xade fmt"
        );
    }
}

#[test]
fn xade_check_mcp_calls_pass_without_an_exit_code() {
    let output = "Report as: xade check clean.md\nxade-check: ok files=1\n";
    let report = "pass | markdown | Docs check | xade check clean.md";
    for (provider, tool) in [
        (ProviderId::Claude, "mcp__xade_tools__xade_check"),
        (ProviderId::Codex, "mcp__xade_tools__xade_check"),
        (ProviderId::OpenCode, "xade_tools_xade_check"),
        (ProviderId::Local, "xade_tools_xade_check"),
        (ProviderId::Copilot, "xade_tools-xade_check"),
    ] {
        let turn = mcp_check_turn(
            tool,
            r#"{"paths":["clean.md"]}"#,
            output,
            false,
            Some(report),
        );
        let data = extract(&turn, Path::new("/w"), provider, &HashSet::new());
        assert_eq!(data.checks.len(), 1, "{provider:?}: {:?}", data.checks);
        assert_eq!(data.checks[0].status, CheckStatus::Passed, "{provider:?}");
        assert_eq!(data.checks[0].name, "markdown");
        assert_eq!(data.checks[0].detail, "xade check clean.md");
        assert!(data.checks[0].started_at.is_some());
        assert!(data.checks[0].ended_at.is_some());
        assert_eq!(data.checks[0].output_call.as_deref(), Some("c1"));
        assert!(!data.saw_failure);

        let turn = mcp_check_turn(tool, r#"{"paths":["clean.md"]}"#, output, false, None);
        let data = extract(&turn, Path::new("/w"), provider, &HashSet::new());
        assert_eq!(data.checks.len(), 1, "{provider:?}: {:?}", data.checks);
        assert_eq!(data.checks[0].status, CheckStatus::Passed, "{provider:?}");
        assert_eq!(data.checks[0].name, "xade check");
        assert_eq!(data.checks[0].detail, "xade check clean.md");
    }
}

#[test]
fn xade_check_mcp_paths_are_quoted_like_the_tools_report_line() {
    let tool = "mcp__xade_tools__xade_check";
    let input = r#"{"paths":["clean file.md","it's.md"]}"#;
    let command = "xade check 'clean file.md' 'it'\\''s.md'";
    let report = format!("pass | markdown | Docs | {command}");
    let output = "Report as: xade check 'clean file.md' 'it'\\''s.md'\nxade-check: ok files=2\n";
    let turn = mcp_check_turn(tool, input, output, false, Some(&report));
    let data = extract(
        &turn,
        Path::new("/w"),
        ProviderId::OpenCode,
        &HashSet::new(),
    );
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].status, CheckStatus::Passed);
    assert_eq!(data.checks[0].detail, command);

    let output = "clean file.md:1:1: broken local link: missing.md\n\
        Report as: xade check 'clean file.md' 'it'\\''s.md'\n\
        xade-check: failed files=2 issues=1\n";
    let turn = mcp_check_turn(tool, input, output, false, Some(&report));
    let data = extract(&turn, Path::new("/w"), ProviderId::Local, &HashSet::new());
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].status, CheckStatus::Failed);
    assert_eq!(data.checks[0].detail, command);
}

#[test]
fn only_the_last_nonempty_line_of_an_xade_check_result_decides() {
    let tool = "mcp__xade_tools__xade_check";
    let input = r#"{"paths":["clean.md"]}"#;
    let report = "pass | markdown | Docs | xade check clean.md";
    let status = |output: &str, is_error: bool, provider: ProviderId| {
        let turn = mcp_check_turn(tool, input, output, is_error, Some(report));
        extract(&turn, Path::new("/w"), provider, &HashSet::new()).checks[0].status
    };
    assert_eq!(
        status(
            "Report as: xade check clean.md\nxade-check: ok files=1\n\n",
            false,
            ProviderId::Claude
        ),
        CheckStatus::Passed
    );
    assert_eq!(
        status(
            "Report as: xade check clean.md\nxade-check: failed files=2 issues=1\n",
            false,
            ProviderId::Claude
        ),
        CheckStatus::Failed
    );
    assert_eq!(
        status(
            "Report as: xade check clean.md\n",
            false,
            ProviderId::Claude
        ),
        CheckStatus::NotConfirmed,
        "a missing final line is not confirmed even on Claude"
    );
    assert_eq!(
        status(
            "Report as: xade check clean.md\nxade-check: ok files=1\nlater output\n",
            false,
            ProviderId::Claude
        ),
        CheckStatus::NotConfirmed,
        "a sentinel that is not the last non-empty line does not decide"
    );
    for output in [
        "xade-check: error timed out\n",
        "xade-check: ok files=0\n",
        "xade-check: ok files=\n",
        "xade-check: ok files=x\n",
        "",
    ] {
        assert_eq!(
            status(output, false, ProviderId::Claude),
            CheckStatus::NotConfirmed,
            "{output:?}"
        );
    }
    assert_eq!(
        status("xade-check: ok files=1\n", true, ProviderId::OpenCode),
        CheckStatus::NotConfirmed,
        "a declined or error result never confirms"
    );
    assert_eq!(
        status("Permission denied\n", true, ProviderId::Copilot),
        CheckStatus::NotConfirmed,
        "a declined call records no observation"
    );
    assert_eq!(
        status(
            "xade-check: failed files=1 issues=4\n",
            false,
            ProviderId::OpenCode
        ),
        CheckStatus::Failed,
        "failures are confirmed directly, never Ran"
    );
    let turn = mcp_check_turn(tool, input, "Report as: xade check clean.md\n", false, None);
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert!(data.checks.is_empty(), "{:?}", data.checks);
    assert!(!data.saw_failure);
}

#[test]
fn a_reported_pass_naming_xade_check_without_a_matching_call_is_not_confirmed() {
    for command in ["xade_check README.md", "xade check README.md"] {
        let report = format!("pass | markdown | Docs | {command}");
        let turn = vec![
            msg(Role::User, "go", None, None),
            msg(
                Role::Assistant,
                &format!("done\n\n```checks\n{report}\n```"),
                None,
                None,
            ),
        ];
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1, "{command}: {:?}", data.checks);
        assert_eq!(
            data.checks[0].status,
            CheckStatus::NotConfirmed,
            "a reported `{command}` with no observed call must stay Not confirmed"
        );
    }
}

#[test]
fn xade_check_wrong_server_names_are_not_observed() {
    let report = "pass | markdown | Docs | xade check clean.md";
    let output = "Report as: xade check clean.md\nxade-check: ok files=1\n";
    for tool in [
        "mcp__other__xade_check",
        "mcp__xade_tools__xade_check_extra",
        "mcp__xade_tools_xade_check",
        "xade_other_xade_check",
        "xade_tools_xade_check_extra",
        "xade_tools-xade_check_extra",
        "xade_check",
    ] {
        let turn = mcp_check_turn(
            tool,
            r#"{"paths":["clean.md"]}"#,
            output,
            false,
            Some(report),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1, "{tool}: {:?}", data.checks);
        assert_eq!(data.checks[0].status, CheckStatus::NotConfirmed, "{tool}");
        assert_eq!(data.checks[0].name, "markdown");
        let turn = mcp_check_turn(tool, r#"{"paths":["clean.md"]}"#, output, false, None);
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert!(data.checks.is_empty(), "{tool}: {:?}", data.checks);
    }
}

#[test]
fn an_edit_after_an_xade_check_makes_it_out_of_date() {
    let tool = "mcp__xade_tools__xade_check";
    let report = "pass | markdown | Docs | xade check clean.md";
    let turn = mcp_check_turn(
        tool,
        r#"{"paths":["clean.md"]}"#,
        "Report as: xade check clean.md\nxade-check: ok files=1\n",
        false,
        Some(report),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    let row = &data.checks[0];
    assert_eq!(row.status, CheckStatus::Passed);
    let started = row.started_at.unwrap();
    let ended = row.ended_at.unwrap();
    let app_started = OffsetDateTime::UNIX_EPOCH;
    assert_eq!(
        row.shown_status(
            Some(LastEdit {
                files: Some(started),
                locks: None,
                tree: None,
            }),
            app_started
        ),
        CheckStatus::Passed,
        "an edit before the check stays fresh"
    );
    assert_eq!(
        row.shown_status(
            Some(LastEdit {
                files: Some(ended + Duration::seconds(1)),
                locks: None,
                tree: None,
            }),
            app_started
        ),
        CheckStatus::OutOfDate,
        "an edit after the check is out of date"
    );
}

#[test]
fn an_xade_check_result_keeps_its_stored_tree_print() {
    let tool = "mcp__xade_tools__xade_check";
    let report = "pass | markdown | Docs | xade check clean.md";
    let print = TreePrint {
        files: [1; 16],
        locks: [2; 16],
    };
    let mut turn = mcp_check_turn(
        tool,
        r#"{"paths":["clean.md"]}"#,
        "Report as: xade check clean.md\nxade-check: ok files=1\n",
        false,
        Some(report),
    );
    let payload = serde_json::json!({"xadeTreePrint": print.to_text()}).to_string();
    for m in &mut turn {
        if m.role == Role::ToolResult {
            m.tool_payload_json = Some(payload.clone());
        }
    }
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    let row = &data.checks[0];
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(row.tree, Some(print));
    let reloaded = row.started_at.unwrap() + Duration::seconds(100);
    let workspace = Some(LastEdit {
        files: None,
        locks: None,
        tree: Some((print, reloaded)),
    });
    assert_eq!(
        row.shown_status(workspace, reloaded),
        CheckStatus::Passed,
        "an equal stored print cancels the restart rule"
    );
}

#[test]
fn later_turns_update_rows_in_place() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
    let failed = shell_turn(
        &[("cargo test", "test result: FAILED. 1 failed", true)],
        Some("fail | tests | Tests | cargo test"),
    );
    let mut summary = evaluate(&failed, ProviderId::Claude, &HashSet::new());
    assert_eq!(row_named(&summary, "tests").status, CheckStatus::Failed);

    let passed = shell_turn(
        &[("cargo test", "test result: ok. 2 passed; 0 failed", false)],
        Some("pass | tests | Tests | cargo test"),
    );
    apply_later_turns(
        &mut summary.checks,
        None,
        &passed,
        &[],
        ProviderId::Claude,
        &HashSet::new(),
    );
    let row = row_named(&summary, "tests");
    assert_eq!(row.status, CheckStatus::Passed);
    assert!(row.was_failing, "a pass after a failure says was failing");
    assert_eq!(row.output_call.as_deref(), Some("c0"));
    assert!(row.ended_at.is_some());

    let fresh = shell_turn(
        &[("cargo test", "test result: ok. 2 passed; 0 failed", false)],
        Some("pass | tests | Tests | cargo test"),
    );
    let mut old = evaluate(
        &shell_turn(
            &[("cargo test", "test result: ok. 2 passed; 0 failed", false)],
            Some("pass | tests | Tests | cargo test"),
        ),
        ProviderId::Claude,
        &HashSet::new(),
    );
    let edited_at = base + Duration::seconds(200);
    let workspace_edit = Some(LastEdit {
        files: Some(edited_at),
        locks: None,
        tree: None,
    });
    assert_eq!(
        row_named(&old, "tests").shown_status(workspace_edit, base),
        CheckStatus::OutOfDate
    );
    let mut later = fresh;
    for m in &mut later {
        m.created_at += Duration::seconds(300);
    }
    apply_later_turns(
        &mut old.checks,
        None,
        &later,
        &[],
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(
        row_named(&old, "tests").shown_status(workspace_edit, base),
        CheckStatus::Passed,
        "a later pass refreshes an out-of-date row"
    );

    let mut broken = evaluate(
        &shell_turn(
            &[("cargo test", "test result: ok. 2 passed; 0 failed", false)],
            Some("pass | tests | Tests | cargo test"),
        ),
        ProviderId::Claude,
        &HashSet::new(),
    );
    let failed_again = shell_turn(
        &[("cargo test", "test result: FAILED. 1 failed", true)],
        Some("fail | tests | Tests | cargo test"),
    );
    apply_later_turns(
        &mut broken.checks,
        None,
        &failed_again,
        &[],
        ProviderId::Claude,
        &HashSet::new(),
    );
    let row = row_named(&broken, "tests");
    assert_eq!(row.status, CheckStatus::Failed);
    assert!(!row.was_failing);
    assert!(row.tree.is_none());
}

#[test]
fn a_not_run_row_takes_a_later_reported_check_with_the_same_name() {
    let mut summary = evaluate(
        &shell_turn(&[], Some("skip | suite | Full suite | before release")),
        ProviderId::Claude,
        &HashSet::new(),
    );
    let row = row_named(&summary, "suite");
    assert_eq!(row.status, CheckStatus::NotRun);
    assert_eq!(row.detail, "before release");
    assert!(!row.detail_is_command);

    let later = shell_turn(
        &[(
            "cargo test --workspace",
            "test result: ok. 4 passed; 0 failed",
            false,
        )],
        Some("pass | suite | Full suite | cargo test --workspace"),
    );
    apply_later_turns(
        &mut summary.checks,
        None,
        &later,
        &[],
        ProviderId::Claude,
        &HashSet::new(),
    );
    let row = row_named(&summary, "suite");
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(row.detail, "cargo test --workspace");
    assert!(row.detail_is_command);
    assert_eq!(row.output_call.as_deref(), Some("c0"));

    let mut unreported = evaluate(
        &shell_turn(&[], Some("skip | suite | Full suite | before release")),
        ProviderId::Claude,
        &HashSet::new(),
    );
    apply_later_turns(
        &mut unreported.checks,
        None,
        &shell_turn(
            &[],
            Some("fail | Suite | Full suite | cargo test --workspace"),
        ),
        &[],
        ProviderId::Claude,
        &HashSet::new(),
    );
    let row = row_named(&unreported, "suite");
    assert_eq!(row.status, CheckStatus::Failed);
    assert_eq!(row.detail, "cargo test --workspace");
    assert!(row.detail_is_command);
}

#[test]
fn later_results_that_prove_nothing_leave_a_failed_row_unchanged() {
    let failed_turn = || {
        let turn = shell_turn(
            &[("cargo test", "test result: FAILED. 1 failed", true)],
            Some("fail | tests | Tests | cargo test"),
        );
        let summary = evaluate(&turn, ProviderId::Claude, &HashSet::new());
        assert_eq!(row_named(&summary, "tests").status, CheckStatus::Failed);
        assert!(row_named(&summary, "tests").started_at.is_some());
        assert!(row_named(&summary, "tests").output_call.is_some());
        let before = row_named(&summary, "tests").clone();
        (summary, before)
    };

    // A chained later command where another step fails: the reported step is not proven to fail.
    let (mut chained, before) = failed_turn();
    let later = shell_turn(
        &[("cargo test && cargo build", "error: build failed", true)],
        None,
    );
    apply_later_turns(
        &mut chained.checks,
        None,
        &later,
        &[],
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(row_named(&chained, "tests"), &before);

    // A later run with an unknown result and no reported pass proves nothing. Grok is not
    // trusted from a bare error flag, so output without a success marker stays unknown.
    let (mut ran, before) = failed_turn();
    let later = without_shell_runs(shell_turn(&[("cargo test", "done", false)], None));
    apply_later_turns(
        &mut ran.checks,
        None,
        &later,
        &[],
        ProviderId::Grok,
        &HashSet::new(),
    );
    assert_eq!(row_named(&ran, "tests"), &before);

    // A later zero-test pass proves nothing either.
    let (mut zero, before) = failed_turn();
    let zero_output = "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s";
    let later = shell_turn(
        &[("cargo test", zero_output, false)],
        Some("pass | tests | Tests | cargo test"),
    );
    apply_later_turns(
        &mut zero.checks,
        None,
        &later,
        &[],
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(row_named(&zero, "tests"), &before);

    let (mut zero_plain, before) = failed_turn();
    let later = shell_turn(&[("cargo test", zero_output, false)], None);
    apply_later_turns(
        &mut zero_plain.checks,
        None,
        &later,
        &[],
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(row_named(&zero_plain, "tests"), &before);
}

#[test]
fn a_later_ran_with_a_matching_reported_pass_is_passed_reported() {
    let failed = shell_turn(
        &[("cargo test", "test result: FAILED. 1 failed", true)],
        Some("fail | tests | Tests | cargo test"),
    );
    let mut summary = evaluate(&failed, ProviderId::Claude, &HashSet::new());
    assert_eq!(row_named(&summary, "tests").status, CheckStatus::Failed);
    let later = without_shell_runs(shell_turn(
        &[("cargo test", "done", false)],
        Some("pass | tests | Tests | cargo test"),
    ));
    apply_later_turns(
        &mut summary.checks,
        None,
        &later,
        &[],
        ProviderId::Grok,
        &HashSet::new(),
    );
    let row = row_named(&summary, "tests");
    assert_eq!(row.status, CheckStatus::PassedReported);
    assert_eq!(row.output_call.as_deref(), Some("c0"));
    assert!(row.started_at.is_some());
}

#[test]
fn a_later_local_run_updates_a_finished_turns_rows_in_place() {
    let turn = shell_turn(
        &[("cargo test", "test result: FAILED. 1 failed", true)],
        Some("fail | tests | Tests | cargo test"),
    );
    let ended = turn.last().map(|m| m.created_at);
    let mut summary = evaluate(&turn, ProviderId::Claude, &HashSet::new());
    let print = TreePrint {
        files: [1; 16],
        locks: [2; 16],
    };
    let pass_at = OffsetDateTime::UNIX_EPOCH + Duration::seconds(200);
    let mut passed = local_run("pass1", "cargo test", Some(0), "done", pass_at);
    passed.tree_print = Some(print.to_text());
    apply_later_turns(
        &mut summary.checks,
        ended,
        &[],
        &[passed],
        ProviderId::Claude,
        &HashSet::new(),
    );
    let row = row_named(&summary, "tests");
    assert_eq!(row.status, CheckStatus::Passed);
    assert!(
        row.was_failing,
        "a local pass after a failure says was failing"
    );
    assert_eq!(row.output_call.as_deref(), Some("local:pass1"));
    assert_eq!(row.tree, Some(print));
    assert_eq!(row.started_at, Some(pass_at));
    assert_eq!(row.ended_at, Some(pass_at + Duration::seconds(1)));

    let fail_at = pass_at + Duration::seconds(100);
    let failed = local_run(
        "fail1",
        "cargo test",
        Some(1),
        "test result: FAILED. 1 failed",
        fail_at,
    );
    apply_later_turns(
        &mut summary.checks,
        ended,
        &[],
        &[failed],
        ProviderId::Claude,
        &HashSet::new(),
    );
    let row = row_named(&summary, "tests");
    assert_eq!(row.status, CheckStatus::Failed);
    assert!(!row.was_failing);
    assert_eq!(row.output_call.as_deref(), Some("local:fail1"));
    assert!(row.tree.is_none());
    assert_eq!(row.started_at, Some(fail_at));
}

#[test]
fn the_newest_of_a_later_model_run_and_a_local_run_wins() {
    let original = shell_turn(
        &[("cargo test", "test result: ok. 2 passed; 0 failed", false)],
        Some("pass | tests | Tests | cargo test"),
    );
    let ended = original.last().map(|m| m.created_at);
    let later_model = |report: &str, output: &str, is_error: bool| {
        shifted_turn(
            shell_turn(&[("cargo test", output, is_error)], Some(report)),
            Duration::seconds(200),
        )
    };

    // The later model run started after the local failure, so the model pass wins.
    let mut summary = evaluate(&original, ProviderId::Claude, &HashSet::new());
    let local_fail = local_run(
        "lf",
        "cargo test",
        Some(1),
        "test result: FAILED. 1 failed",
        OffsetDateTime::UNIX_EPOCH + Duration::seconds(200),
    );
    let newer_model_pass = later_model(
        "pass | tests | Tests | cargo test",
        "test result: ok. 2 passed; 0 failed",
        false,
    );
    apply_later_turns(
        &mut summary.checks,
        ended,
        &newer_model_pass,
        &[local_fail],
        ProviderId::Claude,
        &HashSet::new(),
    );
    let row = row_named(&summary, "tests");
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(
        row.output_call.as_deref(),
        Some("c0"),
        "the later model run beats an older local run"
    );

    // The local pass started after the model failure, so the local pass wins.
    let mut summary = evaluate(&original, ProviderId::Claude, &HashSet::new());
    let older_model_fail = later_model(
        "fail | tests | Tests | cargo test",
        "test result: FAILED. 1 failed",
        true,
    );
    let newer_local_pass = local_run(
        "lp2",
        "cargo test",
        Some(0),
        "done",
        OffsetDateTime::UNIX_EPOCH + Duration::seconds(400),
    );
    apply_later_turns(
        &mut summary.checks,
        ended,
        &older_model_fail,
        &[newer_local_pass],
        ProviderId::Claude,
        &HashSet::new(),
    );
    let row = row_named(&summary, "tests");
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(
        row.output_call.as_deref(),
        Some("local:lp2"),
        "a local run beats an older model run"
    );
}

#[test]
fn a_local_run_before_the_turn_ended_is_ignored() {
    let turn = shell_turn(
        &[("cargo test", "test result: ok. 2 passed; 0 failed", false)],
        Some("pass | tests | Tests | cargo test"),
    );
    let ended = turn.last().map(|m| m.created_at).unwrap();
    let mut summary = evaluate(&turn, ProviderId::Claude, &HashSet::new());
    let before = row_named(&summary, "tests").clone();
    let older_fail = local_run(
        "old",
        "cargo test",
        Some(1),
        "test result: FAILED. 1 failed",
        ended - Duration::seconds(1),
    );
    apply_later_turns(
        &mut summary.checks,
        Some(ended),
        &[],
        &[older_fail],
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(row_named(&summary, "tests"), &before);
}

#[test]
fn a_masked_local_run_does_not_pass_by_exit_code_alone() {
    let failed_turn = shell_turn(
        &[("cargo test", "test result: FAILED. 1 failed", true)],
        Some("fail | tests | Tests | cargo test"),
    );
    let ended = failed_turn.last().map(|m| m.created_at);
    let mut failed = evaluate(&failed_turn, ProviderId::Claude, &HashSet::new());
    let before = row_named(&failed, "tests").clone();
    let masked = local_run(
        "masked",
        "cargo test | tail",
        Some(0),
        "done",
        OffsetDateTime::UNIX_EPOCH + Duration::seconds(200),
    );
    apply_later_turns(
        &mut failed.checks,
        ended,
        &[],
        std::slice::from_ref(&masked),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(
        row_named(&failed, "tests"),
        &before,
        "a masked exit 0 leaves a failed row red"
    );

    let passed_turn = shell_turn(
        &[("cargo test", "test result: ok. 2 passed; 0 failed", false)],
        Some("pass | tests | Tests | cargo test"),
    );
    let ended = passed_turn.last().map(|m| m.created_at);
    let mut passed = evaluate(&passed_turn, ProviderId::Claude, &HashSet::new());
    apply_later_turns(
        &mut passed.checks,
        ended,
        &[],
        &[masked],
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(
        row_named(&passed, "tests").status,
        CheckStatus::Ran,
        "a masked exit 0 is not a confirmed pass"
    );
}

#[test]
fn a_zero_test_local_run_keeps_a_failed_row_red_and_marks_other_rows_grey() {
    let zero_output = "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s";
    let zero_run = local_run(
        "zero",
        "cargo test",
        Some(0),
        zero_output,
        OffsetDateTime::UNIX_EPOCH + Duration::seconds(200),
    );

    let failed_turn = shell_turn(
        &[("cargo test", "test result: FAILED. 1 failed", true)],
        Some("fail | tests | Tests | cargo test"),
    );
    let ended = failed_turn.last().map(|m| m.created_at);
    let mut failed = evaluate(&failed_turn, ProviderId::Claude, &HashSet::new());
    let before = row_named(&failed, "tests").clone();
    apply_later_turns(
        &mut failed.checks,
        ended,
        &[],
        std::slice::from_ref(&zero_run),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(row_named(&failed, "tests"), &before);
    assert_eq!(row_named(&failed, "tests").status, CheckStatus::Failed);

    let passed_turn = shell_turn(
        &[("cargo test", "test result: ok. 2 passed; 0 failed", false)],
        Some("pass | tests | Tests | cargo test"),
    );
    let ended = passed_turn.last().map(|m| m.created_at);
    let mut passed = evaluate(&passed_turn, ProviderId::Claude, &HashSet::new());
    apply_later_turns(
        &mut passed.checks,
        ended,
        &[],
        &[zero_run],
        ProviderId::Claude,
        &HashSet::new(),
    );
    let row = row_named(&passed, "tests");
    assert_eq!(row.status, CheckStatus::Ran);
    assert!(row.no_tests);
    assert_eq!(tone(row.status), CheckTone::Grey);
}

#[test]
fn xade_check_local_runs_use_the_final_sentinel_line_and_keep_the_tree_print() {
    let turn = mcp_check_turn(
        "mcp__xade_tools__xade_check",
        r#"{"paths":["clean.md"]}"#,
        "Report as: xade check clean.md\nxade-check: failed files=1 issues=1\n",
        false,
        Some("fail | markdown | Docs | xade check clean.md"),
    );
    let ended = turn.last().map(|m| m.created_at);
    let mut summary = evaluate(&turn, ProviderId::Claude, &HashSet::new());
    assert_eq!(row_named(&summary, "markdown").status, CheckStatus::Failed);
    let print = TreePrint {
        files: [1; 16],
        locks: [2; 16],
    };
    let pass_at = OffsetDateTime::UNIX_EPOCH + Duration::seconds(3_000);
    let mut passed = local_run(
        "x1",
        "xade check clean.md",
        Some(0),
        "Report as: xade check clean.md\nxade-check: ok files=1\n",
        pass_at,
    );
    passed.tree_print = Some(print.to_text());
    apply_later_turns(
        &mut summary.checks,
        ended,
        &[],
        &[passed],
        ProviderId::Claude,
        &HashSet::new(),
    );
    let row = row_named(&summary, "markdown");
    assert_eq!(row.status, CheckStatus::Passed);
    assert!(row.was_failing);
    assert_eq!(row.output_call.as_deref(), Some("local:x1"));
    assert_eq!(row.tree, Some(print));

    let failed = local_run(
        "x2",
        "xade check clean.md",
        Some(1),
        "Report as: xade check clean.md\nxade-check: failed files=1 issues=1\n",
        pass_at + Duration::seconds(100),
    );
    apply_later_turns(
        &mut summary.checks,
        ended,
        &[],
        &[failed],
        ProviderId::Claude,
        &HashSet::new(),
    );
    let row = row_named(&summary, "markdown");
    assert_eq!(row.status, CheckStatus::Failed);
    assert!(row.tree.is_none());
    assert_eq!(row.output_call.as_deref(), Some("local:x2"));

    let missing_sentinel = local_run(
        "x3",
        "xade check clean.md",
        Some(0),
        "Report as: xade check clean.md\nlater output\n",
        pass_at + Duration::seconds(200),
    );
    apply_later_turns(
        &mut summary.checks,
        ended,
        &[],
        &[missing_sentinel],
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(
        row_named(&summary, "markdown").status,
        CheckStatus::Failed,
        "a missing final sentinel does not confirm a pass"
    );

    let wrapped = local_run(
        "x4",
        "bash -lc 'xade check clean.md'",
        Some(0),
        "Report as: xade check clean.md\nxade-check: ok files=1\n",
        pass_at + Duration::seconds(300),
    );
    apply_later_turns(
        &mut summary.checks,
        ended,
        &[],
        &[wrapped],
        ProviderId::Claude,
        &HashSet::new(),
    );
    let row = row_named(&summary, "markdown");
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(row.output_call.as_deref(), Some("local:x4"));
}

#[test]
fn checked_xade_paths_reads_mcp_payload_and_shell_tokens() {
    let cwd = Path::new("/work");
    let mcp = mcp_check_turn(
        "mcp__xade_tools__xade_check",
        r#"{"paths":["a.md","dir/b c.md"]}"#,
        "Report as: xade check a.md 'dir/b c.md'\nxade-check: ok files=2\n",
        false,
        None,
    );
    let at = mcp[1].created_at;
    let mut state = CheckState::default();
    let got = crate::checked_xade_paths(&mcp, ProviderId::Claude, cwd, &mut state);
    assert_eq!(
        got,
        vec![
            (PathBuf::from("/work/a.md"), at),
            (PathBuf::from("/work/dir/b c.md"), at),
        ]
    );

    let shell = shell_turn(
        &[(
            "xade check -- 'a.md' 'dir/b c.md'",
            "Report as: xade check a.md 'dir/b c.md'\nxade-check: failed files=2 issues=1\n",
            false,
        )],
        None,
    );
    let mut state = CheckState::default();
    let got = crate::checked_xade_paths(&shell, ProviderId::Claude, cwd, &mut state);
    assert_eq!(
        got.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>(),
        vec![
            PathBuf::from("/work/a.md"),
            PathBuf::from("/work/dir/b c.md")
        ]
    );

    let failed_mcp = mcp_check_turn(
        "mcp__xade_tools__xade_check",
        r#"{"paths":["missing.md"]}"#,
        "Report as: xade check missing.md\nxade-check: failed files=1 issues=1\n",
        false,
        None,
    );
    let mut state = CheckState::default();
    assert_eq!(
        crate::checked_xade_paths(&failed_mcp, ProviderId::Claude, cwd, &mut state)
            .into_iter()
            .map(|(p, _)| p)
            .collect::<Vec<_>>(),
        vec![PathBuf::from("/work/missing.md")]
    );

    // A check run from another folder is not fresh coverage of the session folder.
    let other_dir = shell_turn(
        &[(
            "cd sub && xade check a.md",
            "xade-check: ok files=1\n",
            false,
        )],
        None,
    );
    let mut state = CheckState::default();
    assert!(crate::checked_xade_paths(&other_dir, ProviderId::Claude, cwd, &mut state).is_empty());

    // A missing sentinel is not a clear outcome.
    let unclear = mcp_check_turn(
        "mcp__xade_tools__xade_check",
        r#"{"paths":["a.md"]}"#,
        "Report as: xade check a.md\n",
        false,
        None,
    );
    let mut state = CheckState::default();
    assert!(crate::checked_xade_paths(&unclear, ProviderId::Claude, cwd, &mut state).is_empty());
}

#[test]
fn a_turn_check_run_attaches_to_the_base_card_without_duplicating_commands() {
    let turn = shell_turn(
        &[("cargo test", "test result: ok. 2 passed; 0 failed", false)],
        Some("pass | tests | Tests | cargo test"),
    );
    let print = TreePrint {
        files: [3; 16],
        locks: [4; 16],
    };
    let at = OffsetDateTime::UNIX_EPOCH + Duration::seconds(2_500);
    let mut run = turn_check_run(
        "auto1",
        "xade check README.md",
        Some(0),
        "Report as: xade check README.md\nxade-check: ok files=1\n",
        at,
    );
    run.tree_print = Some(print.to_text());
    run.branch = Some("main".into());
    let mut state = CheckState::default();
    let summary = crate::evaluate_block(
        &turn,
        ProviderId::Claude,
        &HashSet::new(),
        parse_checks("pass | tests | Tests | cargo test"),
        Path::new("/work"),
        &mut state,
        Some(&run),
    );
    let auto = summary
        .checks
        .iter()
        .find(|row| row.detail == "xade check README.md")
        .unwrap_or_else(|| panic!("missing auto row: {:?}", summary.checks));
    assert_eq!(auto.status, CheckStatus::Passed);
    assert_eq!(auto.output_call.as_deref(), Some("local:auto1"));
    assert_eq!(auto.tree, Some(print));
    assert_eq!(auto.branch.as_deref(), Some("main"));
    assert_eq!(auto.started_at, Some(at));
    assert_eq!(auto.ended_at, Some(at + Duration::seconds(1)));

    let failed = turn_check_run(
        "auto2",
        "xade check b.md",
        Some(1),
        "Report as: xade check b.md\nxade-check: failed files=1 issues=1\n",
        at,
    );
    let mut state = CheckState::default();
    let summary = crate::evaluate_block(
        &turn,
        ProviderId::Claude,
        &HashSet::new(),
        None,
        Path::new("/work"),
        &mut state,
        Some(&failed),
    );
    assert!(summary.saw_failure);
    let auto = summary
        .checks
        .iter()
        .find(|row| row.detail == "xade check b.md")
        .unwrap_or_else(|| panic!("missing auto row: {:?}", summary.checks));
    assert_eq!(auto.status, CheckStatus::Failed);
    assert_eq!(auto.output_call.as_deref(), Some("local:auto2"));
    assert_eq!(auto.started_at, Some(at));
    assert_eq!(auto.ended_at, Some(at + Duration::seconds(1)));

    // The same normalized command already on the card is not duplicated.
    let same = shell_turn(
        &[("xade check README.md", "xade-check: ok files=1\n", false)],
        None,
    );
    let duplicate = turn_check_run(
        "auto3",
        "xade check README.md",
        Some(0),
        "xade-check: ok files=1\n",
        at,
    );
    let mut state = CheckState::default();
    let summary = crate::evaluate_block(
        &same,
        ProviderId::Claude,
        &HashSet::new(),
        None,
        Path::new("/work"),
        &mut state,
        Some(&duplicate),
    );
    assert_eq!(
        summary
            .checks
            .iter()
            .filter(|row| row.detail == "xade check README.md")
            .count(),
        1,
        "{:?}",
        summary.checks
    );
    let row = summary
        .checks
        .iter()
        .find(|row| row.detail == "xade check README.md")
        .unwrap();
    assert_eq!(row.output_call.as_deref(), Some("local:auto3"));
    assert_eq!(row.started_at, Some(at));
    assert_eq!(row.ended_at, Some(at + Duration::seconds(1)));

    // A reported row's name and description stay while its evidence is replaced.
    let reported = shell_turn(
        &[("xade check README.md", "xade-check: ok files=1\n", false)],
        Some("pass | markdown | Docs check | xade check README.md"),
    );
    let mut state = CheckState::default();
    let summary = crate::evaluate_block(
        &reported,
        ProviderId::Claude,
        &HashSet::new(),
        parse_checks("pass | markdown | Docs check | xade check README.md"),
        Path::new("/work"),
        &mut state,
        Some(&duplicate),
    );
    let row = summary
        .checks
        .iter()
        .find(|row| row.detail == "xade check README.md")
        .unwrap();
    assert_eq!(row.name, "markdown");
    assert_eq!(row.description, "Docs check");
    assert_eq!(row.output_call.as_deref(), Some("local:auto3"));
}

#[test]
fn a_local_run_without_an_exit_code_is_failed_not_green() {
    let turn = shell_turn(
        &[("cargo test", "test result: ok. 2 passed; 0 failed", false)],
        Some("pass | tests | Tests | cargo test"),
    );
    let ended = turn.last().map(|m| m.created_at);
    let mut summary = evaluate(&turn, ProviderId::Claude, &HashSet::new());
    assert_eq!(row_named(&summary, "tests").status, CheckStatus::Passed);
    let no_exit = local_run(
        "none",
        "cargo test",
        None,
        "test result: ok. 2 passed; 0 failed",
        OffsetDateTime::UNIX_EPOCH + Duration::seconds(200),
    );
    apply_later_turns(
        &mut summary.checks,
        ended,
        &[],
        &[no_exit],
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(
        row_named(&summary, "tests").status,
        CheckStatus::Failed,
        "a missing exit code with a success marker is a failure, not green"
    );
}

#[test]
fn a_reported_cd_command_matches_a_bare_run_and_a_local_rerun_confirms_it() {
    let report = "pass | types | Typecheck | cd site && npx --no-install tsc --noEmit -p .";
    let turn = shell_turn(
        &[("npx --no-install tsc --noEmit -p .", "", false)],
        Some(report),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].status, CheckStatus::Passed);

    // A local Play rerun of the reported cd command confirms a report with no observed run.
    let turn = shell_turn(&[], Some(report));
    let ended = turn.last().map(|m| m.created_at);
    let mut summary = evaluate(&turn, ProviderId::Claude, &HashSet::new());
    assert_eq!(
        row_named(&summary, "types").status,
        CheckStatus::NotConfirmed
    );
    let local = local_run(
        "play1",
        "cd site && npx --no-install tsc --noEmit -p .",
        Some(0),
        "",
        OffsetDateTime::UNIX_EPOCH + Duration::seconds(200),
    );
    apply_later_turns(
        &mut summary.checks,
        ended,
        &[],
        &[local],
        ProviderId::Claude,
        &HashSet::new(),
    );
    let row = row_named(&summary, "types");
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(row.output_call.as_deref(), Some("local:play1"));
}

#[test]
fn a_reported_cd_failure_covered_by_an_equivalent_observed_failure_is_one_row() {
    let report =
        "fail | typecheck | Typecheck fails | cd site && npx --no-install tsc --noEmit -p .";
    for command in [
        "cd /w/site && npx --no-install tsc --noEmit -p .",
        "npx --no-install tsc --noEmit -p . 2>&1 | tail -20",
    ] {
        let turn = shell_turn(&[(command, "error TS2322", true)], Some(report));
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1, "{command}: {:?}", data.checks);
        assert_eq!(data.checks[0].name, "typecheck");
        assert_eq!(data.checks[0].status, CheckStatus::Failed);
    }
}

#[test]
fn a_reported_cd_check_only_matches_the_same_folder() {
    let command = "npx --no-install tsc --noEmit -p .";
    let report =
        "pass | typecheck | Typecheck passes | cd site && npx --no-install tsc --noEmit -p .";
    let mut failed = shell_turn(
        &[(
            "cd site && npx --no-install tsc --noEmit -p .",
            "error TS2322",
            true,
        )],
        Some(report),
    );
    failed[2].tool_payload_json = Some(native_payload(
        "/w",
        1,
        vec![
            v2_pipe("/w", &[("cd site", Some(0), false)]),
            v2_pipe(
                "/w/site",
                &[("npx --no-install tsc --noEmit -p .", Some(1), false)],
            ),
        ],
    ));
    let ended = failed.last().map(|m| m.created_at);
    let mut summary = evaluate(&failed, ProviderId::Claude, &HashSet::new());
    assert_eq!(row_named(&summary, "typecheck").status, CheckStatus::Failed);

    let later = shifted_turn(
        shell_turn(
            &[("cd worker && npx --no-install tsc --noEmit -p .", "", false)],
            None,
        ),
        Duration::seconds(200),
    );
    apply_later_turns(
        &mut summary.checks,
        ended,
        &later,
        &[],
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(
        row_named(&summary, "typecheck").status,
        CheckStatus::Failed,
        "a different folder does not fix it"
    );

    for observed in [format!("cd /repo/site && {command}"), command.to_string()] {
        let turn = shell_turn(&[(&observed, "", false)], Some(report));
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1, "{observed}: {:?}", data.checks);
        assert_eq!(data.checks[0].status, CheckStatus::Passed, "{observed}");
    }
}

#[test]
fn a_passing_check_in_another_folder_does_not_hide_an_omitted_failure() {
    let report =
        "pass | worker | Worker types clean | cd worker && npx --no-install tsc --noEmit -p .";
    let mut turn = shell_turn(
        &[
            (
                "cd site && npx --no-install tsc --noEmit -p .",
                "error TS2322",
                true,
            ),
            ("cd worker && npx --no-install tsc --noEmit -p .", "", false),
        ],
        Some(report),
    );
    turn[2].tool_payload_json = Some(native_payload(
        "/w",
        1,
        vec![
            v2_pipe("/w", &[("cd site", Some(0), false)]),
            v2_pipe(
                "/w/site",
                &[("npx --no-install tsc --noEmit -p .", Some(1), false)],
            ),
        ],
    ));
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 2, "{:?}", data.checks);
    assert_eq!(data.checks[0].status, CheckStatus::Failed);
    assert_eq!(data.checks[0].detail, "tsc --noEmit -p .");
    assert_eq!(data.checks[1].name, "worker");
    assert_eq!(data.checks[1].status, CheckStatus::Passed);
}

#[test]
fn a_wrapped_local_command_matches_an_unwrapped_row() {
    let turn = shell_turn(
        &[(
            "bash -lc 'cargo test'",
            "test result: FAILED. 1 failed",
            true,
        )],
        Some("fail | tests | Tests | bash -lc 'cargo test'"),
    );
    let ended = turn.last().map(|m| m.created_at);
    let mut summary = evaluate(&turn, ProviderId::Claude, &HashSet::new());
    assert_eq!(row_named(&summary, "tests").status, CheckStatus::Failed);
    let wrapped = local_run(
        "wrapped",
        "bash -lc 'cargo test'",
        Some(0),
        "done",
        OffsetDateTime::UNIX_EPOCH + Duration::seconds(200),
    );
    apply_later_turns(
        &mut summary.checks,
        ended,
        &[],
        &[wrapped],
        ProviderId::Claude,
        &HashSet::new(),
    );
    let row = row_named(&summary, "tests");
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(row.output_call.as_deref(), Some("local:wrapped"));
}

#[test]
fn cut_local_output_never_confirms_a_masked_pass_but_unmasked_exit_zero_still_passes() {
    let success = "test result: ok. 2 passed; 0 failed";
    let passed_turn = shell_turn(
        &[("cargo test --no-fail-fast", success, false)],
        Some("pass | tests | Tests | cargo test --no-fail-fast"),
    );
    let ended = passed_turn.last().map(|m| m.created_at);
    let mut passed = evaluate(&passed_turn, ProviderId::Claude, &HashSet::new());
    assert_eq!(row_named(&passed, "tests").status, CheckStatus::Passed);
    let mut masked_cut = local_run(
        "cut-masked",
        "cargo test --no-fail-fast | tee log",
        Some(0),
        success,
        OffsetDateTime::UNIX_EPOCH + Duration::seconds(200),
    );
    masked_cut.output_cut = true;
    apply_later_turns(
        &mut passed.checks,
        ended,
        &[],
        &[masked_cut],
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(
        row_named(&passed, "tests").status,
        CheckStatus::Ran,
        "a masked, cut run with a success marker only ran"
    );

    let failed_turn = shell_turn(
        &[(
            "cargo test --no-fail-fast",
            "test result: FAILED. 1 failed",
            true,
        )],
        Some("fail | tests | Tests | cargo test --no-fail-fast"),
    );
    let ended = failed_turn.last().map(|m| m.created_at);
    let mut failed = evaluate(&failed_turn, ProviderId::Claude, &HashSet::new());
    assert_eq!(row_named(&failed, "tests").status, CheckStatus::Failed);
    let mut unmasked_cut = local_run(
        "cut-unmasked",
        "cargo test --no-fail-fast",
        Some(0),
        success,
        OffsetDateTime::UNIX_EPOCH + Duration::seconds(300),
    );
    unmasked_cut.output_cut = true;
    apply_later_turns(
        &mut failed.checks,
        ended,
        &[],
        &[unmasked_cut],
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(
        row_named(&failed, "tests").status,
        CheckStatus::Passed,
        "an unmasked, cut run with exit 0 still passes"
    );
}

#[test]
fn stale_reason_names_files_lockfiles_or_an_unproven_restart() {
    let at = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
    let end = at + Duration::seconds(2);
    let print = TreePrint {
        files: [1; 16],
        locks: [2; 16],
    };
    let other_files = TreePrint {
        files: [3; 16],
        locks: [2; 16],
    };
    let other_locks = TreePrint {
        files: [1; 16],
        locks: [4; 16],
    };
    let row = |status, started_at, ended_at, tree| CheckRow {
        status,
        name: "tests".into(),
        description: String::new(),
        detail: "cargo test".into(),
        detail_is_command: true,
        started_at,
        ended_at,
        no_tests: false,
        was_failing: false,
        output_call: None,
        tree,
        dir: None,
        foreign: false,
        foreign_edited_after: false,
        wrong_checkout: None,
        branch: None,
    };
    let last = |files, locks, tree| Some(LastEdit { files, locks, tree });
    let later = || at + Duration::seconds(1);

    assert_eq!(
        row(CheckStatus::Passed, Some(at), Some(end), Some(print))
            .stale_reason(last(Some(later()), None, None), at),
        Some(StaleReason::Files),
        "a source file edited after the check"
    );
    assert_eq!(
        row(CheckStatus::Passed, Some(at), Some(end), Some(print))
            .stale_reason(last(None, None, Some((other_files, at))), at),
        Some(StaleReason::Files),
        "a tree print with different files"
    );
    assert_eq!(
        row(CheckStatus::Passed, Some(at), Some(end), Some(print))
            .stale_reason(last(None, Some(end + Duration::seconds(1)), None), at),
        Some(StaleReason::Lockfiles),
        "a lockfile edited after the check ended"
    );
    assert_eq!(
        row(CheckStatus::Passed, Some(at), Some(end), Some(print))
            .stale_reason(last(None, None, Some((other_locks, at))), at),
        Some(StaleReason::Lockfiles),
        "a tree print with only different locks"
    );
    assert_eq!(
        row(CheckStatus::Passed, Some(at), Some(end), Some(print)).stale_reason(None, later()),
        Some(StaleReason::Unproven),
        "a restored session after a restart"
    );
    assert_eq!(
        row(CheckStatus::Passed, Some(at), Some(end), Some(print)).stale_reason(
            last(Some(later()), Some(later()), Some((other_files, at))),
            at + Duration::seconds(10)
        ),
        Some(StaleReason::Files),
        "files win when files and lockfiles both changed"
    );
    assert_eq!(
        row(
            CheckStatus::PassedReported,
            Some(at),
            Some(end),
            Some(print)
        )
        .stale_reason(last(Some(later()), None, None), at),
        Some(StaleReason::Files),
        "a reported pass goes stale too"
    );

    assert_eq!(
        row(CheckStatus::Passed, Some(at), Some(end), Some(print))
            .stale_reason(last(None, None, Some((print, at))), at),
        None,
        "a fresh pass with a matching print"
    );
    assert_eq!(
        row(CheckStatus::PassedReported, Some(at), Some(end), None).stale_reason(None, at),
        None,
        "a fresh reported pass in the same app run"
    );
    for status in [
        CheckStatus::Failed,
        CheckStatus::NotRun,
        CheckStatus::NotConfirmed,
        CheckStatus::Ran,
        CheckStatus::OutOfDate,
        CheckStatus::Running,
        CheckStatus::Stopped,
    ] {
        assert_eq!(
            row(status, Some(at), Some(end), Some(print)).stale_reason(
                last(Some(later()), Some(later()), None),
                at + Duration::seconds(10)
            ),
            None,
            "{status:?} is never stale"
        );
    }
}

#[test]
fn an_unchanged_files_print_leaves_a_lockfile_change_as_the_reason() {
    let at = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
    let edit = at + Duration::seconds(5);
    let print = TreePrint {
        files: [1; 16],
        locks: [2; 16],
    };
    let other_locks = TreePrint {
        files: [1; 16],
        locks: [4; 16],
    };
    let row = CheckRow {
        status: CheckStatus::Passed,
        name: "tests".into(),
        description: String::new(),
        detail: "cargo test".into(),
        detail_is_command: true,
        started_at: Some(at),
        ended_at: Some(at + Duration::seconds(2)),
        no_tests: false,
        was_failing: false,
        output_call: None,
        tree: Some(print),
        dir: None,
        foreign: false,
        foreign_edited_after: false,
        wrong_checkout: None,
        branch: None,
    };
    let last = Some(LastEdit {
        files: Some(edit),
        locks: None,
        tree: Some((other_locks, edit)),
    });
    assert_eq!(row.stale_reason(last, at), Some(StaleReason::Lockfiles));
    assert_eq!(row.shown_status(last, at), CheckStatus::OutOfDate);
}

fn tool_pair(
    tool: &str,
    id: &str,
    payload: &str,
    output: &str,
    structured: Option<&str>,
    at: OffsetDateTime,
) -> (Message, Message) {
    let mut call = msg(Role::ToolCall, "", Some((tool, id)), Some(payload));
    call.created_at = at;
    let derived;
    let structured = if structured.is_none() && is_shell_tool(tool) {
        let failed = output.contains("FAILED") || output.contains("error");
        let run = xade_core::ShellRun {
            v: xade_core::SHELL_RUN_SCHEMA_VERSION,
            engine: xade_core::ShellEngine::Host,
            cwd: String::new(),
            start: 100,
            end: 101,
            exit: i32::from(failed),
            pipes: Vec::new(),
        };
        derived = serde_json::json!({"xadeShellRun": run}).to_string();
        Some(derived.as_str())
    } else {
        structured
    };
    let mut result = msg(Role::ToolResult, output, Some((tool, id)), structured);
    result.created_at = at + Duration::seconds(1);
    (call, result)
}

fn report_reply(report: &str, at: OffsetDateTime) -> Message {
    let mut reply = msg(
        Role::Assistant,
        &format!("done\n\n```checks\n{report}\n```"),
        None,
        None,
    );
    reply.created_at = at;
    reply
}

#[test]
fn payload_dirs_are_foreign_and_bare_reports_rewrite_detail() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
    for (provider, key) in [
        (ProviderId::Codex, "cwd"),
        (ProviderId::OpenCode, "workdir"),
        (ProviderId::Claude, "Cwd"),
        (ProviderId::Antigravity, "working_directory"),
    ] {
        let payload = serde_json::json!({"command": "cargo test", key: "/other"}).to_string();
        let (call, result) = tool_pair(
            "Bash",
            "c1",
            &payload,
            "test result: ok. 1 passed; 0 failed",
            None,
            base,
        );
        let turn = vec![
            msg(Role::User, "run", None, None),
            call,
            result,
            report_reply(
                "pass | tests | Tests | cargo test",
                base + Duration::seconds(10),
            ),
        ];
        let summary = eval_new(&turn, provider, &HashSet::new(), Path::new("/w"));
        let row = row_named(&summary, "tests");
        assert_eq!(row.status, CheckStatus::Passed, "{provider:?} {key}");
        assert_eq!(row.dir, Some(CheckDir::Known(PathBuf::from("/other"))));
        assert!(row.foreign);
        assert_eq!(
            crate::command_dir(&row.detail, Path::new("/w")),
            CheckDir::Known(PathBuf::from("/other")),
            "{provider:?} {key}: {}",
            row.detail
        );
    }
}

#[test]
fn explicit_foreign_report_only_matches_the_same_folder() {
    let report = "pass | tests | Tests | cd /other && cargo test";
    let mismatched = shell_turn(
        &[(
            "cd /other2 && cargo test",
            "test result: ok. 1 passed; 0 failed",
            false,
        )],
        Some(report),
    );
    let summary = eval_new(
        &mismatched,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
    );
    assert_eq!(
        row_named(&summary, "tests").status,
        CheckStatus::NotConfirmed,
        "a report in one foreign folder is not confirmed by another"
    );
    let matched = shell_turn(
        &[(
            "cd /other && cargo test",
            "test result: ok. 1 passed; 0 failed",
            false,
        )],
        Some(report),
    );
    let summary = eval_new(
        &matched,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
    );
    let row = row_named(&summary, "tests");
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(row.dir, Some(CheckDir::Known(PathBuf::from("/other"))));
    assert!(row.foreign);
}

fn prior_state(turn: Vec<Message>, cwd: &Path) -> CheckState {
    let mut state = CheckState::default();
    crate::evaluate(&turn, ProviderId::Claude, &HashSet::new(), cwd, &mut state);
    state
}

/// After a provider change the old calls keep the rules of who made them: Claude's shell stays
/// in the folder it moved to, Codex's starts over in the session's.
#[test]
fn a_call_follows_its_own_provider_not_the_sessions() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
    let (mut c1, r1) = tool_pair("Bash", "c1", r#"{"command":"cd /other"}"#, "", None, base);
    let (mut c2, r2) = tool_pair(
        "Bash",
        "c2",
        r#"{"command":"cargo test"}"#,
        "test result: ok. 1 passed; 0 failed",
        None,
        base + Duration::seconds(10),
    );
    let report = report_reply(
        "pass | tests | Tests | cargo test",
        base + Duration::seconds(20),
    );
    let dir_of = |turn: &[Message], state: &mut CheckState| {
        let cwd = Path::new("/w");
        let summary = crate::evaluate(turn, ProviderId::Codex, &HashSet::new(), cwd, state);
        row_named(&summary, "tests").dir.clone()
    };
    let user = msg(Role::User, "run", None, None);
    let turn = [user, c1.clone(), r1.clone(), c2.clone(), r2.clone(), report];
    let session = Some(CheckDir::Known(PathBuf::from("/w")));
    let mut state = CheckState::default();
    assert_eq!(dir_of(&turn, &mut state), session, "all of it is Codex's");

    c1.provider_id = Some(ProviderId::Claude);
    c2.provider_id = Some(ProviderId::Claude);
    let moved = Some(CheckDir::Known(PathBuf::from("/other")));
    let [user, _, _, _, _, report] = turn;
    let claude = [user, c1.clone(), r1.clone(), c2, r2, report];
    assert_eq!(dir_of(&claude, &mut CheckState::default()), moved);

    let replayed = CheckState::replay(&[c1, r1], ProviderId::Codex, Path::new("/w"));
    let fresh = CheckState::default();
    assert_ne!(format!("{replayed:?}"), format!("{fresh:?}"));
}

#[test]
fn claude_cd_and_shell_reset_carry_across_turns() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
    let (c1, r1) = tool_pair("Bash", "c1", r#"{"command":"cd /other"}"#, "", None, base);
    let mut state = prior_state(
        vec![msg(Role::User, "run", None, None), c1, r1],
        Path::new("/w"),
    );
    let (c2, r2) = tool_pair(
        "Bash",
        "c2",
        r#"{"command":"cargo test"}"#,
        "test result: ok. 1 passed; 0 failed",
        None,
        base + Duration::seconds(10),
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        c2,
        r2,
        report_reply(
            "pass | tests | Tests | cargo test",
            base + Duration::seconds(20),
        ),
    ];
    let summary = crate::evaluate(
        &turn,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
        &mut state,
    );
    let row = row_named(&summary, "tests");
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(row.dir, Some(CheckDir::Known(PathBuf::from("/other"))));
    assert!(row.foreign);

    let (c1, r1) = tool_pair("Bash", "c1", r#"{"command":"cd /other"}"#, "", None, base);
    let (c3, r3) = tool_pair(
        "Bash",
        "c3",
        r#"{"command":"cd /other/sub"}"#,
        "Shell cwd was reset to /private/tmp/other",
        None,
        base + Duration::seconds(10),
    );
    let mut state = prior_state(
        vec![msg(Role::User, "run", None, None), c1, r1, c3, r3],
        Path::new("/w"),
    );
    let (c4, r4) = tool_pair(
        "Bash",
        "c4",
        r#"{"command":"cargo test"}"#,
        "test result: ok. 1 passed; 0 failed",
        None,
        base + Duration::seconds(30),
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        c4,
        r4,
        report_reply(
            "pass | tests | Tests | cargo test",
            base + Duration::seconds(40),
        ),
    ];
    let summary = crate::evaluate(
        &turn,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
        &mut state,
    );
    let row = row_named(&summary, "tests");
    assert_eq!(row.dir, Some(CheckDir::Known(PathBuf::from("/w"))));
    assert!(
        !row.foreign,
        "reset ignores the symlink-resolved printed path"
    );
}

#[test]
fn claude_enter_and_exit_worktree_carry_across_turns() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
    let (enter, enter_res) = tool_pair(
        "EnterWorktree",
        "w1",
        r#"{"name":"wt"}"#,
        "ok",
        Some(r#"{"worktreePath":"/other/wt"}"#),
        base,
    );
    let mut state = prior_state(
        vec![msg(Role::User, "run", None, None), enter, enter_res],
        Path::new("/w"),
    );
    let (c2, r2) = tool_pair(
        "Bash",
        "c2",
        r#"{"command":"cargo test"}"#,
        "test result: ok. 1 passed; 0 failed",
        None,
        base + Duration::seconds(10),
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        c2,
        r2,
        report_reply(
            "pass | tests | Tests | cargo test",
            base + Duration::seconds(20),
        ),
    ];
    let summary = crate::evaluate(
        &turn,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
        &mut state,
    );
    assert_eq!(
        row_named(&summary, "tests").dir,
        Some(CheckDir::Known(PathBuf::from("/other/wt")))
    );

    // Plain-text output is parsed too.
    let (enter_text, enter_text_res) = tool_pair(
        "EnterWorktree",
        "w2",
        "{}",
        "Created worktree at /other/wt2",
        None,
        base,
    );
    let mut state = prior_state(
        vec![
            msg(Role::User, "run", None, None),
            enter_text,
            enter_text_res,
        ],
        Path::new("/w"),
    );
    let (c3, r3) = tool_pair(
        "Bash",
        "c3",
        r#"{"command":"cargo test"}"#,
        "test result: ok. 1 passed; 0 failed",
        None,
        base + Duration::seconds(10),
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        c3,
        r3,
        report_reply(
            "pass | tests | Tests | cargo test",
            base + Duration::seconds(20),
        ),
    ];
    let summary = crate::evaluate(
        &turn,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
        &mut state,
    );
    assert_eq!(
        row_named(&summary, "tests").dir,
        Some(CheckDir::Known(PathBuf::from("/other/wt2")))
    );

    let (enter, enter_res) = tool_pair(
        "EnterWorktree",
        "w1",
        r#"{"name":"wt"}"#,
        "ok",
        Some(r#"{"worktreePath":"/other/wt"}"#),
        base,
    );
    let (exit, exit_res) = tool_pair(
        "ExitWorktree",
        "w3",
        "{}",
        "ok",
        None,
        base + Duration::seconds(20),
    );
    let mut state = prior_state(
        vec![
            msg(Role::User, "run", None, None),
            enter,
            enter_res,
            exit,
            exit_res,
        ],
        Path::new("/w"),
    );
    let (c4, r4) = tool_pair(
        "Bash",
        "c4",
        r#"{"command":"cargo test"}"#,
        "test result: ok. 1 passed; 0 failed",
        None,
        base + Duration::seconds(30),
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        c4,
        r4,
        report_reply(
            "pass | tests | Tests | cargo test",
            base + Duration::seconds(40),
        ),
    ];
    let summary = crate::evaluate(
        &turn,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
        &mut state,
    );
    assert_eq!(
        row_named(&summary, "tests").dir,
        Some(CheckDir::Known(PathBuf::from("/w")))
    );
}

#[test]
fn xade_check_ignores_claudes_carried_folder() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
    let (c1, r1) = tool_pair("Bash", "c1", r#"{"command":"cd /other"}"#, "", None, base);
    let mut state = prior_state(
        vec![msg(Role::User, "run", None, None), c1, r1],
        Path::new("/w"),
    );
    let (check, check_res) = tool_pair(
        "mcp__xade_tools__xade_check",
        "x1",
        r#"{"paths":["a.md"]}"#,
        "xade-check: ok files=1",
        None,
        base + Duration::seconds(10),
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        check,
        check_res,
        msg(Role::Assistant, "done", None, None),
    ];
    let summary = crate::evaluate(
        &turn,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
        &mut state,
    );
    let row = row_named(&summary, "xade check");
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(row.dir, Some(CheckDir::Known(PathBuf::from("/w"))));
    assert!(!row.foreign);
}

#[test]
fn foreign_detail_resolves_to_row_dir_for_bare_relative_and_observed_rows() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
    // Bare report matching a foreign observed command.
    let bare = shell_turn(
        &[(
            "cd /other && cargo test",
            "test result: ok. 1 passed; 0 failed",
            false,
        )],
        Some("pass | tests | Tests | cargo test"),
    );
    let summary = eval_new(&bare, ProviderId::Claude, &HashSet::new(), Path::new("/w"));
    let row = row_named(&summary, "tests");
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(row.dir, Some(CheckDir::Known(PathBuf::from("/other"))));
    assert_eq!(
        crate::command_dir(&row.detail, Path::new("/w")),
        CheckDir::Known(PathBuf::from("/other")),
        "{}",
        row.detail
    );

    let (c1, r1) = tool_pair("Bash", "c1", r#"{"command":"cd /other"}"#, "", None, base);
    let carry = || {
        prior_state(
            vec![msg(Role::User, "run", None, None), c1.clone(), r1.clone()],
            Path::new("/w"),
        )
    };
    // Carried folder plus a relative cd.
    let mut state = carry();
    let (check, check_res) = tool_pair(
        "Bash",
        "c2",
        r#"{"command":"cd sub && cargo test"}"#,
        "test result: ok. 1 passed; 0 failed",
        None,
        base + Duration::seconds(10),
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        check,
        check_res,
        report_reply(
            "pass | tests | Tests | cargo test",
            base + Duration::seconds(20),
        ),
    ];
    let summary = crate::evaluate(
        &turn,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
        &mut state,
    );
    let row = row_named(&summary, "tests");
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(row.dir, Some(CheckDir::Known(PathBuf::from("/other/sub"))));
    assert_eq!(
        crate::command_dir(&row.detail, Path::new("/w")),
        CheckDir::Known(PathBuf::from("/other/sub")),
        "{}",
        row.detail
    );

    // Observed-only row with no report.
    let mut state = carry();
    let (check, check_res) = tool_pair(
        "Bash",
        "c3",
        r#"{"command":"cd sub && cargo test"}"#,
        "test result: ok. 1 passed; 0 failed",
        None,
        base + Duration::seconds(10),
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        check,
        check_res,
        msg(Role::Assistant, "done", None, None),
    ];
    let summary = crate::evaluate(
        &turn,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
        &mut state,
    );
    let row = row_named(&summary, "cargo test");
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(row.dir, Some(CheckDir::Known(PathBuf::from("/other/sub"))));
    assert_eq!(
        crate::command_dir(&row.detail, Path::new("/w")),
        CheckDir::Known(PathBuf::from("/other/sub")),
        "{}",
        row.detail
    );
}

#[test]
fn foreign_freshness_ignores_workspace_edits_and_uses_turn_edits_and_restart() {
    let at = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
    let end = at + Duration::seconds(2);
    let print = TreePrint {
        files: [1; 16],
        locks: [2; 16],
    };
    let row = CheckRow {
        status: CheckStatus::Passed,
        name: "tests".into(),
        description: String::new(),
        detail: "cargo test".into(),
        detail_is_command: true,
        started_at: Some(at),
        ended_at: Some(end),
        no_tests: false,
        was_failing: false,
        output_call: None,
        tree: Some(print),
        dir: Some(CheckDir::Known(PathBuf::from("/other"))),
        foreign: true,
        foreign_edited_after: false,
        wrong_checkout: None,
        branch: None,
    };
    let workspace = Some(LastEdit {
        files: Some(end + Duration::seconds(10)),
        locks: Some(end + Duration::seconds(20)),
        tree: Some((
            TreePrint {
                files: [3; 16],
                locks: [4; 16],
            },
            end + Duration::seconds(30),
        )),
    });
    assert_eq!(row.stale_reason(workspace, at), None);
    assert_eq!(
        row.stale_reason(None, at + Duration::seconds(1)),
        Some(StaleReason::Unproven)
    );
    let mut edited = row.clone();
    edited.foreign_edited_after = true;
    assert_eq!(edited.stale_reason(None, at), Some(StaleReason::Files));
}

#[test]
fn foreign_turn_edits_set_foreign_edited_after() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
    let (check, check_res) = tool_pair(
        "Bash",
        "c1",
        r#"{"command":"cd /other && cargo test"}"#,
        "test result: ok. 1 passed; 0 failed",
        None,
        base,
    );
    let (edit, edit_res) = tool_pair(
        "Edit",
        "e1",
        r#"{"file_path":"/other/a.rs"}"#,
        "ok",
        None,
        base + Duration::seconds(5),
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        check,
        check_res,
        edit,
        edit_res,
        msg(Role::Assistant, "done", None, None),
    ];
    let summary = eval_new(&turn, ProviderId::Claude, &HashSet::new(), Path::new("/w"));
    let row = row_named(&summary, "cargo test");
    assert!(row.foreign);
    assert!(row.foreign_edited_after);
    assert_eq!(row.stale_reason(None, base), Some(StaleReason::Files));

    let (edit, edit_res) = tool_pair(
        "Edit",
        "e2",
        r#"{"file_path":"/tmp/scratch.md"}"#,
        "ok",
        None,
        base + Duration::seconds(5),
    );
    let (check, check_res) = tool_pair(
        "Bash",
        "c1b",
        r#"{"command":"cd /other && cargo test"}"#,
        "test result: ok. 1 passed; 0 failed",
        None,
        base,
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        check,
        check_res,
        edit,
        edit_res,
        msg(Role::Assistant, "done", None, None),
    ];
    let summary = eval_new(&turn, ProviderId::Claude, &HashSet::new(), Path::new("/w"));
    assert!(!row_named(&summary, "cargo test").foreign_edited_after);
}

#[test]
fn wrong_checkout_ignores_temp_edits_and_flags_worktree_edits() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
    let (edit, edit_res) = tool_pair(
        "Edit",
        "e1",
        r#"{"file_path":"/tmp/notes.md"}"#,
        "ok",
        None,
        base,
    );
    let (check, check_res) = tool_pair(
        "Bash",
        "c1",
        r#"{"command":"cargo test"}"#,
        "test result: ok. 1 passed; 0 failed",
        None,
        base + Duration::seconds(10),
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        edit,
        edit_res,
        check,
        check_res,
        report_reply(
            "pass | tests | Tests | cargo test",
            base + Duration::seconds(20),
        ),
    ];
    let summary = eval_new(&turn, ProviderId::Claude, &HashSet::new(), Path::new("/w"));
    assert_eq!(row_named(&summary, "tests").wrong_checkout, None);

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let wt = root.join("wt");
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::write(wt.join(".git"), "gitdir: /r/.git/worktrees/wt\n").unwrap();
    let edit_payload = serde_json::json!({
        "changes": [{"path": wt.join("a.rs").to_string_lossy()}]
    })
    .to_string();
    let (scratch, scratch_res) = tool_pair(
        "Edit",
        "e3",
        r#"{"file_path":"/tmp/unrelated.md"}"#,
        "ok",
        None,
        base,
    );
    let (edit, edit_res) = tool_pair("Edit", "e2", &edit_payload, "ok", None, base);
    let (check, check_res) = tool_pair(
        "Bash",
        "c2",
        r#"{"command":"cargo test"}"#,
        "test result: ok. 1 passed; 0 failed",
        None,
        base + Duration::seconds(10),
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        scratch,
        scratch_res,
        edit.clone(),
        edit_res.clone(),
        check,
        check_res,
        report_reply(
            "pass | tests | Tests | cargo test",
            base + Duration::seconds(20),
        ),
    ];
    let summary = eval_new(&turn, ProviderId::Codex, &HashSet::new(), root);
    let row = row_named(&summary, "tests");
    assert!(!row.foreign);
    assert_eq!(
        row.wrong_checkout.as_deref(),
        Some(wt.as_path()),
        "an unrelated temp edit neither triggers nor blocks the guard"
    );

    let (normal, normal_res) = tool_pair(
        "Edit",
        "e4",
        &serde_json::json!({"file_path": root.join("src/local.rs").to_string_lossy()}).to_string(),
        "ok",
        None,
        base,
    );
    let (check, check_res) = tool_pair(
        "Bash",
        "c3",
        r#"{"command":"cargo test"}"#,
        "test result: ok. 1 passed; 0 failed",
        None,
        base + Duration::seconds(10),
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        edit,
        edit_res,
        normal,
        normal_res,
        check,
        check_res,
        report_reply(
            "pass | tests | Tests | cargo test",
            base + Duration::seconds(20),
        ),
    ];
    let summary = eval_new(&turn, ProviderId::Codex, &HashSet::new(), root);
    assert_eq!(
        row_named(&summary, "tests").wrong_checkout,
        None,
        "a normal edit in the session blocks the wrong-checkout warning"
    );
}

#[test]
fn wrong_checkout_flags_edits_in_a_used_foreign_folder() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("session");
    let other = temp.path().join("other");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let (used_call, used_res) = tool_pair(
        "Bash",
        "u1",
        &serde_json::json!({"command": format!("cd {} && ls", other.display())}).to_string(),
        "a.rs",
        None,
        base,
    );
    let (edit, edit_res) = tool_pair(
        "Edit",
        "e1",
        &serde_json::json!({"file_path": other.join("a.rs").to_string_lossy()}).to_string(),
        "ok",
        None,
        base + Duration::seconds(5),
    );
    let (check, check_res) = tool_pair(
        "Bash",
        "c1",
        r#"{"command":"cargo test"}"#,
        "test result: ok. 1 passed; 0 failed",
        None,
        base + Duration::seconds(10),
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        used_call,
        used_res,
        edit,
        edit_res,
        check,
        check_res,
        report_reply(
            "pass | tests | Tests | cargo test",
            base + Duration::seconds(20),
        ),
    ];
    let summary = eval_new(&turn, ProviderId::OpenCode, &HashSet::new(), &root);
    let row = row_named(&summary, "tests");
    assert!(!row.foreign);
    assert_eq!(row.wrong_checkout.as_deref(), Some(other.as_path()));
}

#[test]
fn session_inside_a_nested_worktree_marks_a_parent_checkout_check_foreign() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let session = root.join("repo/.claude/worktrees/x");
    std::fs::create_dir_all(&session).unwrap();
    std::fs::write(
        session.join(".git"),
        "gitdir: /somewhere/.git/worktrees/x\n",
    )
    .unwrap();
    let parent = root.join("repo");
    let (check, check_res) = tool_pair(
        "Bash",
        "c1",
        &serde_json::json!({"command": format!("cd {} && cargo test", parent.display())})
            .to_string(),
        "test result: ok. 1 passed; 0 failed",
        None,
        OffsetDateTime::UNIX_EPOCH + Duration::seconds(100),
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        check,
        check_res,
        msg(Role::Assistant, "done", None, None),
    ];
    let summary = eval_new(&turn, ProviderId::Claude, &HashSet::new(), &session);
    let row = row_named(&summary, "cargo test");
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(row.dir, Some(CheckDir::Known(parent.clone())));
    assert!(row.foreign);
    assert_eq!(
        crate::command_dir(&row.detail, &session),
        CheckDir::Known(parent)
    );
}

#[test]
fn fixes_requires_the_same_known_folder() {
    let scope = crate::dir::Scope::new(Path::new("/w"), None);
    let failed_turn = shell_turn(&[("cd /other/wt && cargo test", "FAILED", true)], None);
    let later_turn = shifted_turn(
        shell_turn(
            &[("cargo test", "test result: ok. 1 passed; 0 failed", false)],
            None,
        ),
        Duration::seconds(200),
    );
    let failed = crate::observe::observed_shell_checks(
        &failed_turn,
        ProviderId::Claude,
        &HashSet::new(),
        &mut CheckState::default(),
        &scope,
    );
    let later = crate::observe::observed_shell_checks(
        &later_turn,
        ProviderId::Claude,
        &HashSet::new(),
        &mut CheckState::default(),
        &scope,
    );
    assert!(!crate::resolve::fixes(
        &later[0], &failed[0], &later, None, &scope
    ));

    let unknown_failed = shell_turn(&[("cd $VAR && cargo test", "FAILED", true)], None);
    let unknown_later = shifted_turn(
        shell_turn(
            &[(
                "cd $OTHER && cargo test",
                "test result: ok. 1 passed; 0 failed",
                false,
            )],
            None,
        ),
        Duration::seconds(200),
    );
    let unknown_failed = crate::observe::observed_shell_checks(
        &unknown_failed,
        ProviderId::Claude,
        &HashSet::new(),
        &mut CheckState::default(),
        &scope,
    );
    let unknown_later = crate::observe::observed_shell_checks(
        &unknown_later,
        ProviderId::Claude,
        &HashSet::new(),
        &mut CheckState::default(),
        &scope,
    );
    assert!(!crate::resolve::fixes(
        &unknown_later[0],
        &unknown_failed[0],
        &unknown_later,
        None,
        &scope
    ));
}

#[test]
fn later_folder_pass_never_clears_a_different_folders_failure() {
    let failed = shell_turn(
        &[("cargo test", "test result: FAILED. 1 failed", true)],
        Some("fail | tests | Tests | cargo test"),
    );
    let ended = failed.last().map(|m| m.created_at);
    let mut summary = eval_new(
        &failed,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
    );
    assert_eq!(row_named(&summary, "tests").status, CheckStatus::Failed);
    let later = shifted_turn(
        shell_turn(
            &[(
                "cd /other && cargo test",
                "test result: ok. 1 passed; 0 failed",
                false,
            )],
            None,
        ),
        Duration::seconds(200),
    );
    apply_later_new(
        &mut summary.checks,
        ended,
        &later,
        &[],
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
    );
    assert_eq!(
        row_named(&summary, "tests").status,
        CheckStatus::Failed,
        "a pass in another folder does not clear the root failure"
    );
}

#[test]
fn incremental_evaluation_visits_each_turn_once() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
    let mut state = CheckState::default();
    let turns = 8;
    let mut visited_total = 0usize;
    for i in 0..turns {
        let (call, result) = tool_pair(
            "Bash",
            &format!("c{i}"),
            r#"{"command":"cd /other && cargo test"}"#,
            "test result: ok. 1 passed; 0 failed",
            None,
            base + Duration::seconds(i as i64 * 10),
        );
        let turn = vec![
            msg(Role::User, "run", None, None),
            call,
            result,
            msg(Role::Assistant, "done", None, None),
        ];
        let _ = crate::take_visited();
        let summary = crate::evaluate(
            &turn,
            ProviderId::Claude,
            &HashSet::new(),
            Path::new("/w"),
            &mut state,
        );
        assert_eq!(
            row_named(&summary, "cargo test").status,
            CheckStatus::Passed
        );
        let visited = crate::take_visited();
        assert_eq!(
            visited, 2,
            "one tool call is visited by observation and edit scanning"
        );
        visited_total += visited;
    }
    assert_eq!(
        visited_total,
        turns * 2,
        "each turn is visited once, not the whole history per turn"
    );
}

#[test]
fn command_and_report_folder_use_first_check_else_last_non_neutral_step() {
    assert_eq!(
        crate::command_dir("cd /a && cargo test && cd /b", Path::new("/w")),
        CheckDir::Known(PathBuf::from("/a"))
    );
    assert_eq!(
        crate::command_dir("foo && cd /b && bar", Path::new("/w")),
        CheckDir::Known(PathBuf::from("/b"))
    );
    assert_eq!(
        crate::command_dir("cd /a && cd /b", Path::new("/w")),
        CheckDir::Known(PathBuf::from("/b"))
    );
    assert_eq!(
        crate::command_dir("pushd /a && cargo test", Path::new("/w")),
        CheckDir::Unknown
    );
    assert_eq!(
        crate::command_dir("cd /a && popd && cargo test", Path::new("/w")),
        CheckDir::Unknown
    );

    let turn = shell_turn(
        &[(
            "cd /a && cargo test && cd /b",
            "test result: ok. 1 passed; 0 failed",
            false,
        )],
        Some("pass | tests | Tests | cd /a && cargo test && cd /b"),
    );
    let summary = eval_new(&turn, ProviderId::Claude, &HashSet::new(), Path::new("/w"));
    assert_eq!(
        row_named(&summary, "tests").dir,
        Some(CheckDir::Known(PathBuf::from("/a")))
    );

    let turn = shell_turn(
        &[("foo && cd /b && bar", "ok", false)],
        Some("pass | deploy | Deploy | foo && cd /b && bar"),
    );
    let summary = eval_new(&turn, ProviderId::Claude, &HashSet::new(), Path::new("/w"));
    let row = row_named(&summary, "deploy");
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(row.dir, Some(CheckDir::Known(PathBuf::from("/b"))));
}

#[test]
fn unknown_folders_match_only_on_the_same_raw_cd_text() {
    let report = "pass | tests | Tests | cd $VAR && cargo test";
    let ok = "test result: ok. 1 passed; 0 failed";
    let matched = shell_turn(&[("cd $VAR && cargo test", ok, false)], Some(report));
    let summary = eval_new(
        &matched,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
    );
    let row = row_named(&summary, "tests");
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(row.dir, Some(CheckDir::Unknown));
    assert!(row.foreign);

    let mismatched = shell_turn(&[("cd $OTHER && cargo test", ok, false)], Some(report));
    let summary = eval_new(
        &mismatched,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
    );
    assert_eq!(
        row_named(&summary, "tests").status,
        CheckStatus::NotConfirmed
    );

    let failed = shell_turn(
        &[(
            "cd $VAR && cargo test",
            "test result: FAILED. 1 failed",
            true,
        )],
        Some("fail | tests | Tests | cd $VAR && cargo test"),
    );
    let ended = failed.last().map(|m| m.created_at);
    let mut summary = eval_new(
        &failed,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
    );
    assert_eq!(row_named(&summary, "tests").dir, Some(CheckDir::Unknown));
    let later = shifted_turn(
        shell_turn(&[("cd $OTHER && cargo test", ok, false)], None),
        Duration::seconds(200),
    );
    apply_later_new(
        &mut summary.checks,
        ended,
        &later,
        &[],
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
    );
    assert_eq!(
        row_named(&summary, "tests").status,
        CheckStatus::Failed,
        "a different unresolved folder is not the same folder"
    );

    let mut summary = eval_new(
        &failed,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
    );
    let later = shifted_turn(
        shell_turn(&[("cd $VAR && cargo test", ok, false)], None),
        Duration::seconds(200),
    );
    apply_later_new(
        &mut summary.checks,
        ended,
        &later,
        &[],
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
    );
    let row = row_named(&summary, "tests");
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(row.dir, Some(CheckDir::Unknown));
}

#[test]
fn detail_rewriting_uses_start_dir_and_cd_rewrite_only_as_last_resort() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
    let ok = "test result: ok. 1 passed; 0 failed";

    // Observed-only: a relative cd from the session root stays as typed.
    let turn = shell_turn(&[("cd sub && cargo test", ok, false)], None);
    let summary = eval_new(&turn, ProviderId::Claude, &HashSet::new(), Path::new("/w"));
    let row = row_named(&summary, "cargo test");
    assert_eq!(row.dir, Some(CheckDir::Known(PathBuf::from("/w/sub"))));
    assert_eq!(row.detail, "cd sub && cargo test");

    // Non-foreign known folder still gets the start-dir prefix.
    let payload = serde_json::json!({"command": "cargo test", "cwd": "/w/sub"}).to_string();
    let (call, result) = tool_pair("Bash", "p1", &payload, ok, None, base);
    let turn = vec![
        msg(Role::User, "run", None, None),
        call,
        result,
        report_reply(
            "pass | tests | Tests | cargo test",
            base + Duration::seconds(10),
        ),
    ];
    let mut state = CheckState::default();
    let summary = crate::evaluate(
        &turn,
        ProviderId::Codex,
        &HashSet::new(),
        Path::new("/w"),
        &mut state,
    );
    let row = row_named(&summary, "tests");
    assert!(!row.foreign);
    assert_eq!(row.dir, Some(CheckDir::Known(PathBuf::from("/w/sub"))));
    assert_eq!(row.detail, "cd '/w/sub' && cargo test");
    assert_eq!(
        crate::command_dir(&row.detail, Path::new("/w")),
        CheckDir::Known(PathBuf::from("/w/sub"))
    );

    // Reported: prefix the matched run's start folder, never the final folder.
    let (c0, r0) = tool_pair("Bash", "c0", r#"{"command":"cd /other"}"#, "", None, base);
    let mut state = prior_state(
        vec![msg(Role::User, "run", None, None), c0, r0],
        Path::new("/w"),
    );
    let (call, result) = tool_pair(
        "Bash",
        "c1",
        r#"{"command":"cd sub && cargo test"}"#,
        ok,
        None,
        base + Duration::seconds(10),
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        call,
        result,
        report_reply(
            "pass | tests | Tests | cd sub && cargo test",
            base + Duration::seconds(20),
        ),
    ];
    let summary = crate::evaluate(
        &turn,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
        &mut state,
    );
    let row = row_named(&summary, "tests");
    assert_eq!(row.dir, Some(CheckDir::Known(PathBuf::from("/other/sub"))));
    assert_eq!(row.detail, "cd '/other' && cd sub && cargo test");
    assert_eq!(
        crate::command_dir(&row.detail, Path::new("/w")),
        CheckDir::Known(PathBuf::from("/other/sub"))
    );

    // Reported: leave a detail that already resolves to the row folder.
    let turn = shell_turn(
        &[("cd /other && cargo test", ok, false)],
        Some("pass | tests | Tests | cd /other && cargo test"),
    );
    let summary = eval_new(&turn, ProviderId::Claude, &HashSet::new(), Path::new("/w"));
    assert_eq!(
        row_named(&summary, "tests").detail,
        "cd /other && cargo test"
    );

    // Reported: rewriting the cd is the last resort when the start folder is the root.
    let turn = shell_turn(
        &[("cd sub && cargo test", ok, false)],
        Some("pass | tests | Tests | cargo test"),
    );
    let summary = eval_new(&turn, ProviderId::Claude, &HashSet::new(), Path::new("/w"));
    let row = row_named(&summary, "tests");
    assert_eq!(row.dir, Some(CheckDir::Known(PathBuf::from("/w/sub"))));
    assert_eq!(row.detail, "cd '/w/sub' && cargo test");
    assert_eq!(
        crate::command_dir(&row.detail, Path::new("/w")),
        CheckDir::Known(PathBuf::from("/w/sub"))
    );
}

#[test]
fn wrong_checkout_guard_only_marks_passes_and_failed_stays_red() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
    let ok = "test result: ok. 1 passed; 0 failed";
    let used_and_edit = || {
        let (used_call, used_res) = tool_pair(
            "Bash",
            "u1",
            r#"{"command":"cd /other && ls"}"#,
            "a.rs",
            None,
            base,
        );
        let (edit, edit_res) = tool_pair(
            "Edit",
            "e1",
            r#"{"file_path":"/other/a.rs"}"#,
            "ok",
            None,
            base + Duration::seconds(5),
        );
        (used_call, used_res, edit, edit_res)
    };

    // A failed check in the session folder is not a wrong-checkout pass.
    let (used_call, used_res, edit, edit_res) = used_and_edit();
    let (check, check_res) = tool_pair(
        "Bash",
        "c1",
        r#"{"command":"cargo test"}"#,
        "test result: FAILED. 1 failed",
        None,
        base + Duration::seconds(10),
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        used_call,
        used_res,
        edit,
        edit_res,
        {
            let mut c = check.clone();
            c.created_at = base + Duration::seconds(10);
            c
        },
        {
            let mut r = check_res.clone();
            r.created_at = base + Duration::seconds(11);
            r.is_error = true;
            r
        },
        report_reply(
            "fail | tests | Tests | cargo test",
            base + Duration::seconds(20),
        ),
    ];
    let summary = eval_new(
        &turn,
        ProviderId::OpenCode,
        &HashSet::new(),
        Path::new("/w"),
    );
    let row = row_named(&summary, "tests");
    assert_eq!(row.status, CheckStatus::Failed);
    assert!(!row.foreign);
    assert_eq!(
        row.wrong_checkout.as_deref(),
        Some(Path::new("/other")),
        "every non-foreign known row gets the note; the UI keeps failed rows red"
    );

    // A reported pass (observed but not proven) is marked, and a later failure keeps the note.
    let (used_call, used_res, edit, edit_res) = used_and_edit();
    let (check, check_res) = tool_pair(
        "Bash",
        "c2",
        r#"{"command":"cargo test"}"#,
        "done",
        Some("{}"),
        base + Duration::seconds(10),
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        used_call,
        used_res,
        edit,
        edit_res,
        check,
        check_res,
        report_reply(
            "pass | tests | Tests | cargo test",
            base + Duration::seconds(20),
        ),
    ];
    let mut state = CheckState::default();
    let summary = crate::evaluate(
        &turn,
        ProviderId::OpenCode,
        &HashSet::new(),
        Path::new("/w"),
        &mut state,
    );
    let row = row_named(&summary, "tests");
    assert_eq!(row.status, CheckStatus::PassedReported);
    assert_eq!(row.wrong_checkout.as_deref(), Some(Path::new("/other")));
    let ended = Some(turn.last().unwrap().created_at);
    let later = shifted_turn(
        shell_turn(
            &[("cargo test", "test result: FAILED. 1 failed", true)],
            None,
        ),
        Duration::seconds(200),
    );
    let mut rows = summary.checks;
    crate::apply_later_turns(
        &mut rows,
        ended,
        &later,
        &[],
        ProviderId::OpenCode,
        &HashSet::new(),
        Path::new("/w"),
        &mut state,
    );
    let row = rows.iter().find(|row| row.name == "tests").unwrap();
    assert_eq!(row.status, CheckStatus::Failed);
    assert_eq!(tone(row.status), CheckTone::Failed);
    assert_eq!(
        row.wrong_checkout.as_deref(),
        Some(Path::new("/other")),
        "the folder note stays on hover while the failed row stays red"
    );

    // The guard applies to a known non-root session subfolder too.
    let (used_call, used_res) = tool_pair(
        "Bash",
        "u2",
        r#"{"command":"cd /other && ls"}"#,
        "a.rs",
        None,
        base,
    );
    let (edit, edit_res) = tool_pair(
        "Edit",
        "e2",
        r#"{"file_path":"/other/a.rs"}"#,
        "ok",
        None,
        base + Duration::seconds(5),
    );
    let (check, check_res) = tool_pair(
        "Bash",
        "c3",
        r#"{"command":"cd /w/sub && cargo test"}"#,
        ok,
        None,
        base + Duration::seconds(10),
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        used_call,
        used_res,
        edit,
        edit_res,
        check,
        check_res,
        report_reply(
            "pass | tests | Tests | cd /w/sub && cargo test",
            base + Duration::seconds(20),
        ),
    ];
    let summary = eval_new(&turn, ProviderId::Claude, &HashSet::new(), Path::new("/w"));
    let row = row_named(&summary, "tests");
    assert!(!row.foreign);
    assert_eq!(row.dir, Some(CheckDir::Known(PathBuf::from("/w/sub"))));
    assert_eq!(row.wrong_checkout.as_deref(), Some(Path::new("/other")));

    // A later turn editing files in the session folder clears the folder note.
    let mut later = shifted_turn(
        shell_turn(&[("cargo test", ok, false)], None),
        Duration::seconds(400),
    );
    let (edit, edit_res) = tool_pair(
        "Edit",
        "e4",
        r#"{"file_path":"/w/src/a.rs"}"#,
        "ok",
        None,
        OffsetDateTime::UNIX_EPOCH + Duration::seconds(402),
    );
    later.insert(1, edit);
    later.insert(2, edit_res);
    let mut rows = summary.checks;
    let mut state = CheckState::default();
    crate::apply_later_turns(
        &mut rows,
        Some(OffsetDateTime::UNIX_EPOCH + Duration::seconds(20)),
        &later,
        &[],
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
        &mut state,
    );
    let row = rows.iter().find(|row| row.name == "tests").unwrap();
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(row.wrong_checkout, None);
}

#[cfg(unix)]
#[test]
fn canonical_session_prefix_maps_back_to_lexical_session() {
    let real = tempfile::tempdir().unwrap();
    let holder = tempfile::tempdir().unwrap();
    let alias = holder.path().join("link");
    std::os::unix::fs::symlink(real.path(), &alias).unwrap();
    let canonical = std::fs::canonicalize(real.path()).unwrap();
    let target = canonical.join("sub");
    let command = format!("cd {} && cargo test", target.display());
    assert_eq!(
        crate::command_dir(&command, &alias),
        CheckDir::Known(alias.join("sub"))
    );

    let turn = shell_turn(
        &[(&command, "test result: ok. 1 passed; 0 failed", false)],
        Some(&format!("pass | tests | Tests | {command}")),
    );
    let summary = eval_new(&turn, ProviderId::Claude, &HashSet::new(), &alias);
    let row = row_named(&summary, "tests");
    assert_eq!(row.dir, Some(CheckDir::Known(alias.join("sub"))));
    assert!(!row.foreign);
}

#[test]
fn later_matching_filters_by_row_folder_before_taking_the_newest() {
    let failed = shell_turn(
        &[("cargo test", "test result: FAILED. 1 failed", true)],
        Some("fail | tests | Tests | cargo test"),
    );
    let ended = failed.last().map(|m| m.created_at);
    let mut summary = eval_new(
        &failed,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
    );
    let later = shifted_turn(
        shell_turn(
            &[
                ("cargo test", "test result: ok. 1 passed; 0 failed", false),
                (
                    "cd /other && cargo test",
                    "test result: ok. 1 passed; 0 failed",
                    false,
                ),
            ],
            None,
        ),
        Duration::seconds(200),
    );
    apply_later_new(
        &mut summary.checks,
        ended,
        &later,
        &[],
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
    );
    let row = row_named(&summary, "tests");
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(row.dir, Some(CheckDir::Known(PathBuf::from("/w"))));
    assert!(!row.foreign);
}

#[test]
fn subagent_runs_inherit_claudes_carried_folder() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
    let (c1, r1) = tool_pair("Bash", "c1", r#"{"command":"cd /other"}"#, "", None, base);
    let mut state = prior_state(
        vec![msg(Role::User, "run", None, None), c1, r1],
        Path::new("/w"),
    );
    let ok = subagent_run(
        "cargo test",
        base + Duration::seconds(20),
        true,
        "test result: ok. 5 passed; 0 failed",
    );
    let turn = delegated_turn(&[ok], "pass | tests | Tests | cargo test");
    let summary = crate::evaluate(
        &turn,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
        &mut state,
    );
    let row = row_named(&summary, "tests");
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(row.dir, Some(CheckDir::Known(PathBuf::from("/other"))));
    assert!(row.foreign);
}

#[test]
fn subshell_cd_does_not_persist_to_claudes_carry() {
    assert_eq!(
        crate::command_dir("(cd /other && cargo test)", Path::new("/w")),
        CheckDir::Known(PathBuf::from("/other"))
    );
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
    let (c1, r1) = tool_pair(
        "Bash",
        "c1",
        r#"{"command":"(cd /other && cargo test)"}"#,
        "test result: ok. 1 passed; 0 failed",
        None,
        base,
    );
    let mut state = prior_state(
        vec![msg(Role::User, "run", None, None), c1, r1],
        Path::new("/w"),
    );
    let (c2, r2) = tool_pair(
        "Bash",
        "c2",
        r#"{"command":"cargo test"}"#,
        "test result: ok. 1 passed; 0 failed",
        None,
        base + Duration::seconds(10),
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        c2,
        r2,
        report_reply(
            "pass | tests | Tests | cargo test",
            base + Duration::seconds(20),
        ),
    ];
    let summary = crate::evaluate(
        &turn,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
        &mut state,
    );
    let row = row_named(&summary, "tests");
    assert_eq!(row.dir, Some(CheckDir::Known(PathBuf::from("/w"))));
    assert!(!row.foreign);
}

#[test]
fn entering_a_worktree_marks_its_folder_as_used() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
    let (enter, enter_res) = tool_pair(
        "EnterWorktree",
        "w1",
        r#"{"name":"wt"}"#,
        "ok",
        Some(r#"{"worktreePath":"/other/wt"}"#),
        base - Duration::seconds(20),
    );
    let mut state = prior_state(
        vec![msg(Role::User, "run", None, None), enter, enter_res],
        Path::new("/w"),
    );
    let (edit, edit_res) = tool_pair(
        "Edit",
        "e1",
        r#"{"file_path":"/other/wt/a.rs"}"#,
        "ok",
        None,
        base,
    );
    let (check, check_res) = tool_pair(
        "Bash",
        "c1",
        r#"{"command":"cd /w && cargo test"}"#,
        "test result: ok. 1 passed; 0 failed",
        None,
        base + Duration::seconds(10),
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        edit,
        edit_res,
        check,
        check_res,
        report_reply(
            "pass | tests | Tests | cargo test",
            base + Duration::seconds(20),
        ),
    ];
    let summary = crate::evaluate(
        &turn,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
        &mut state,
    );
    let row = row_named(&summary, "tests");
    assert_eq!(row.dir, Some(CheckDir::Known(PathBuf::from("/w"))));
    assert!(!row.foreign);
    assert_eq!(
        row.wrong_checkout.as_deref(),
        Some(Path::new("/other/wt")),
        "EnterWorktree marks the entered folder as used"
    );
}

#[test]
fn pushd_reported_word_for_word_matches_and_stays_unknown() {
    let command = "pushd ../wt && cargo test";
    let turn = shell_turn(
        &[(command, "test result: ok. 1 passed; 0 failed", false)],
        Some(&format!("pass | tests | Tests | {command}")),
    );
    let summary = eval_new(
        &turn,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w/proj"),
    );
    let row = row_named(&summary, "tests");
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(row.dir, Some(CheckDir::Unknown));
    assert!(row.foreign);
    assert_eq!(row.detail, command);
}

#[test]
fn reported_steps_drop_denied_program_steps_like_observed_ones() {
    for command in [
        "git fetch && cargo test",
        "git fetch && cd ../wt && cargo test",
    ] {
        let turn = shell_turn(
            &[(command, "test result: ok. 1 passed; 0 failed", false)],
            Some(&format!("pass | tests | Tests | {command}")),
        );
        let summary = eval_new(
            &turn,
            ProviderId::Claude,
            &HashSet::new(),
            Path::new("/w/proj"),
        );
        let row = row_named(&summary, "tests");
        assert_eq!(row.status, CheckStatus::Passed, "{command}: {row:?}");
        if command.contains("cd ") {
            assert_eq!(row.dir, Some(CheckDir::Known(PathBuf::from("/w/wt"))));
            assert!(row.foreign);
        } else {
            assert_eq!(row.dir, Some(CheckDir::Known(PathBuf::from("/w/proj"))));
            assert!(!row.foreign);
        }
    }
}

#[test]
fn row_branch_comes_from_the_observed_run_and_a_rerun_without_one_clears_it() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
    let (call, result) = tool_pair(
        "Bash",
        "c1",
        r#"{"command":"cargo test"}"#,
        "test result: ok. 1 passed; 0 failed",
        Some(r#"{"xadeCheckBranch":"feature/x"}"#),
        base,
    );
    let turn = vec![
        msg(Role::User, "run", None, None),
        call,
        result,
        report_reply(
            "pass | tests | Tests | cargo test",
            base + Duration::seconds(10),
        ),
    ];
    let mut summary = eval_new(&turn, ProviderId::Claude, &HashSet::new(), Path::new("/w"));
    let row = row_named(&summary, "tests");
    assert_eq!(row.branch.as_deref(), Some("feature/x"));

    let ended = turn.last().map(|m| m.created_at);
    let mut run = local_run(
        "r1",
        "cargo test",
        Some(0),
        "test result: ok. 1 passed; 0 failed",
        base + Duration::seconds(20),
    );
    run.branch = Some("main".into());
    let mut state = CheckState::default();
    crate::apply_later_turns(
        &mut summary.checks,
        ended,
        &[],
        std::slice::from_ref(&run),
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
        &mut state,
    );
    assert_eq!(row_named(&summary, "tests").branch.as_deref(), Some("main"));

    let mut run_without_branch = run;
    run_without_branch.id = "r2".into();
    run_without_branch.started_at += Duration::seconds(10);
    run_without_branch.ended_at += Duration::seconds(10);
    run_without_branch.branch = None;
    crate::apply_later_turns(
        &mut summary.checks,
        ended,
        &[],
        std::slice::from_ref(&run_without_branch),
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
        &mut state,
    );
    assert_eq!(
        row_named(&summary, "tests").branch,
        None,
        "a rerun without a branch clears the old one"
    );
}

fn native_payload(cwd: &str, exit: i32, pipes: Vec<xade_core::ShellPipe>) -> String {
    let run = xade_core::ShellRun {
        v: xade_core::SHELL_RUN_SCHEMA_VERSION,
        engine: xade_core::ShellEngine::Brush,
        cwd: cwd.into(),
        start: 4_000,
        end: 4_100,
        exit,
        pipes,
    };
    serde_json::json!({"xadeShellRun": run}).to_string()
}

fn v2_pipe(cwd: &str, stages: &[(&str, Option<i32>, bool)]) -> xade_core::ShellPipe {
    xade_core::ShellPipe {
        cwd: cwd.into(),
        stages: stages
            .iter()
            .map(|(cmd, exit, zero_tests)| xade_core::ShellStage {
                cmd: (*cmd).into(),
                exit: *exit,
                zero_tests: *zero_tests,
            })
            .collect(),
    }
}

fn v2_turn(
    engine: xade_core::ShellEngine,
    command: &str,
    cwd: &str,
    exit: i32,
    pipes: Vec<xade_core::ShellPipe>,
    output: &str,
    report: Option<&str>,
) -> Vec<Message> {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(4_000);
    let run = xade_core::ShellRun {
        v: xade_core::SHELL_RUN_SCHEMA_VERSION,
        engine,
        cwd: cwd.into(),
        start: 4_000,
        end: 4_100,
        exit,
        pipes,
    };
    let payload = serde_json::json!({"command": command}).to_string();
    let structured = serde_json::json!({"xadeShellRun": run}).to_string();
    let (call, result) = tool_pair("Bash", "v2-1", &payload, output, Some(&structured), base);
    let mut turn = vec![msg(Role::User, "run", None, None), call, result];
    let reply = match report {
        Some(report) => report_reply(report, base + Duration::seconds(2)),
        None => {
            let mut reply = msg(Role::Assistant, "done", None, None);
            reply.created_at = base + Duration::seconds(2);
            reply
        }
    };
    turn.push(reply);
    turn
}

fn native_v2_turn(
    command: &str,
    pipes: Vec<xade_core::ShellPipe>,
    exit: i32,
    report: Option<&str>,
) -> Vec<Message> {
    v2_turn(
        xade_core::ShellEngine::Brush,
        command,
        "/w",
        exit,
        pipes,
        "test result: ok. 3 passed; 0 failed",
        report,
    )
}

#[test]
fn v2_native_multi_step_chains_match_reported_checks() {
    let cases: Vec<(&str, Vec<xade_core::ShellPipe>)> = vec![
        (
            "npm ci && npm test",
            vec![
                v2_pipe("/w", &[("npm ci", Some(0), false)]),
                v2_pipe("/w", &[("npm test", Some(0), false)]),
            ],
        ),
        (
            "cd site && npm run build && npm test",
            vec![
                v2_pipe("/w", &[("cd site", Some(0), false)]),
                v2_pipe("/w/site", &[("npm run build", Some(0), false)]),
                v2_pipe("/w/site", &[("npm test", Some(0), false)]),
            ],
        ),
        (
            "source .venv/bin/activate && pytest",
            vec![
                v2_pipe("/w", &[("source .venv/bin/activate", Some(0), false)]),
                v2_pipe("/w", &[("pytest", Some(0), false)]),
            ],
        ),
        (
            "export A=1; cargo test",
            vec![
                v2_pipe("/w", &[("export A=1", Some(0), false)]),
                v2_pipe("/w", &[("cargo test", Some(0), false)]),
            ],
        ),
        (
            "cargo fmt --check && cargo clippy",
            vec![
                v2_pipe("/w", &[("cargo fmt --check", Some(0), false)]),
                v2_pipe("/w", &[("cargo clippy", Some(0), false)]),
            ],
        ),
    ];
    for (command, pipes) in cases {
        let report = format!("pass | project | Project | {command}");
        let turn = native_v2_turn(command, pipes, 0, Some(&report));
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(
            row_named(&data, "project").status,
            CheckStatus::Passed,
            "{command}: {:?}",
            data.checks
        );
    }

    let nested = native_v2_turn(
        "cd site && npm run build && npm test",
        vec![
            v2_pipe("/w", &[("cd site", Some(0), false)]),
            v2_pipe("/w/site", &[("npm run build", Some(0), false)]),
            v2_pipe("/w/site", &[("npm test", Some(0), false)]),
        ],
        0,
        Some(
            "pass | build | Build | cd site && npm run build\n\
             pass | tests | Tests | npm test",
        ),
    );
    let data = extract(
        &nested,
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(row_named(&data, "build").status, CheckStatus::Passed);
    assert_eq!(row_named(&data, "tests").status, CheckStatus::Passed);
    assert_eq!(
        row_named(&data, "tests").dir,
        Some(CheckDir::Known(PathBuf::from("/w/site")))
    );
    assert_eq!(
        row_named(&data, "build").dir,
        Some(CheckDir::Known(PathBuf::from("/w/site")))
    );
    assert_eq!(
        row_named(&data, "tests").output_call.as_deref(),
        Some("v2-1")
    );

    let split = native_v2_turn(
        "cargo fmt --check && cargo clippy",
        vec![
            v2_pipe("/w", &[("cargo fmt --check", Some(0), false)]),
            v2_pipe("/w", &[("cargo clippy", Some(0), false)]),
        ],
        0,
        Some(
            "pass | linter | Style | cargo fmt --check\n\
             pass | clippy | Clippy | cargo clippy",
        ),
    );
    let data = extract(&split, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(row_named(&data, "linter").status, CheckStatus::Passed);
    assert_eq!(row_named(&data, "clippy").status, CheckStatus::Passed);
    assert!(data.checks.iter().all(|row| !row.no_tests));
}

#[test]
fn v2_native_failing_stage_reported_pass_is_failed() {
    let turn = native_v2_turn(
        "npm ci && npm test",
        vec![
            v2_pipe("/w", &[("npm ci", Some(0), false)]),
            v2_pipe("/w", &[("npm test", Some(1), false)]),
        ],
        1,
        Some("pass | project | Project | npm ci && npm test"),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(row_named(&data, "project").status, CheckStatus::Failed);

    let only_check = native_v2_turn(
        "npm ci && npm test",
        vec![
            v2_pipe("/w", &[("npm ci", Some(0), false)]),
            v2_pipe("/w", &[("npm test", Some(1), false)]),
        ],
        1,
        Some("pass | tests | Tests | npm test"),
    );
    let data = extract(
        &only_check,
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(row_named(&data, "tests").status, CheckStatus::Failed);
}

#[test]
fn v2_native_build_failure_before_tests_reported_pass_is_not_passed() {
    let command = "cargo build && cargo test";
    let pipes = || vec![v2_pipe("/w", &[("cargo build", Some(101), false)])];
    let turn = native_v2_turn(
        command,
        pipes(),
        101,
        Some(&format!("pass | build | Build | {command}")),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_ne!(row_named(&data, "build").status, CheckStatus::Passed);
    assert_eq!(row_named(&data, "build").status, CheckStatus::NotConfirmed);

    let no_report = native_v2_turn(command, pipes(), 101, None);
    let data = extract(
        &no_report,
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].status, CheckStatus::Failed);
    assert_eq!(data.checks[0].name, "cargo build");
    assert_eq!(data.checks[0].detail, "cargo build");

    let own = native_v2_turn(
        command,
        pipes(),
        101,
        Some("pass | build | Build | cargo build"),
    );
    let data = extract(&own, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(row_named(&data, "build").status, CheckStatus::Failed);
}

#[test]
fn v2_host_zero_tests_is_not_a_pass() {
    let zero = "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s";
    let turn = v2_turn(
        xade_core::ShellEngine::Host,
        "cargo test nope",
        "/w",
        0,
        Vec::new(),
        zero,
        Some("pass | tests | Tests | cargo test nope"),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    let row = row_named(&data, "tests");
    assert_eq!(row.status, CheckStatus::PassedReported);
    assert!(row.no_tests);
    assert_eq!(tone(row.status), CheckTone::Grey);

    let no_report = v2_turn(
        xade_core::ShellEngine::Host,
        "cargo test nope",
        "/w",
        0,
        Vec::new(),
        zero,
        None,
    );
    let data = extract(
        &no_report,
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(data.checks.len(), 1);
    assert_eq!(data.checks[0].status, CheckStatus::Ran);
    assert!(data.checks[0].no_tests);
}

#[test]
fn v2_native_zero_tests_do_not_taint_another_check_in_the_same_command() {
    let turn = native_v2_turn(
        "cargo test nope && cargo clippy",
        vec![
            v2_pipe("/w", &[("cargo test nope", Some(0), true)]),
            v2_pipe("/w", &[("cargo clippy", Some(0), false)]),
        ],
        0,
        Some(
            "pass | tests | Tests | cargo test nope\n\
             pass | lint | Lint | cargo clippy",
        ),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(
        row_named(&data, "tests").status,
        CheckStatus::PassedReported
    );
    assert!(row_named(&data, "tests").no_tests);
    assert_eq!(row_named(&data, "lint").status, CheckStatus::Passed);
    assert!(!row_named(&data, "lint").no_tests);
}

#[test]
fn v2_native_nested_shell_wrappers_follow_host_rules() {
    let pass = native_v2_turn(
        "sh -c 'cargo test'",
        vec![v2_pipe("/w", &[("sh -c 'cargo test'", Some(0), false)])],
        0,
        Some("pass | tests | Tests | sh -c 'cargo test'"),
    );
    let data = extract(&pass, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(row_named(&data, "tests").status, CheckStatus::Passed);

    let inner = native_v2_turn(
        "sh -c 'cargo test'",
        vec![v2_pipe("/w", &[("sh -c 'cargo test'", Some(0), false)])],
        0,
        Some("pass | tests | Tests | cargo test"),
    );
    let data = extract(&inner, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(row_named(&data, "tests").status, CheckStatus::Passed);

    let fail = native_v2_turn(
        "sh -c 'cargo test'",
        vec![v2_pipe("/w", &[("sh -c 'cargo test'", Some(101), false)])],
        101,
        Some("pass | tests | Tests | sh -c 'cargo test'"),
    );
    let data = extract(&fail, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(row_named(&data, "tests").status, CheckStatus::Failed);

    let masked = native_v2_turn(
        "bash -c 'cargo test || true'",
        vec![v2_pipe(
            "/w",
            &[("bash -c 'cargo test || true'", Some(0), false)],
        )],
        0,
        Some("pass | tests | Tests | bash -c 'cargo test || true'"),
    );
    let data = extract(
        &masked,
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    let row = row_named(&data, "tests");
    assert_eq!(row.status, CheckStatus::PassedReported);
    assert_eq!(tone(row.status), CheckTone::Grey);
}

#[cfg(unix)]
#[test]
fn v2_symlinked_session_folder_has_no_spurious_cd() {
    let real = tempfile::tempdir().unwrap();
    let holder = tempfile::tempdir().unwrap();
    let link = holder.path().join("link");
    std::os::unix::fs::symlink(real.path(), &link).unwrap();
    let real_path = std::fs::canonicalize(real.path()).unwrap();
    let real_text = real_path.to_string_lossy().into_owned();
    let link_text = link.to_string_lossy().into_owned();

    let native = native_v2_turn(
        "cargo test",
        vec![v2_pipe(&real_text, &[("cargo test", Some(0), false)])],
        0,
        Some("pass | tests | Tests | cargo test"),
    );
    let data = extract(&native, &link, ProviderId::Claude, &HashSet::new());
    let row = row_named(&data, "tests");
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(row.detail, "cargo test");

    let host = v2_turn(
        xade_core::ShellEngine::Host,
        "cargo test",
        &real_text,
        0,
        Vec::new(),
        "test result: ok. 3 passed; 0 failed",
        Some("pass | tests | Tests | cargo test"),
    );
    let data = extract(&host, &link, ProviderId::Claude, &HashSet::new());
    let row = row_named(&data, "tests");
    assert_eq!(row.status, CheckStatus::Passed);
    assert_eq!(row.detail, "cargo test");
    assert_eq!(row.dir, Some(CheckDir::Known(PathBuf::from(link_text))));
}

#[test]
fn v2_unreported_failed_segment_gets_its_own_row() {
    let turn = native_v2_turn(
        "cargo test; cargo clippy",
        vec![
            v2_pipe("/w", &[("cargo test", Some(1), false)]),
            v2_pipe("/w", &[("cargo clippy", Some(0), false)]),
        ],
        1,
        Some("pass | lint | Clippy | cargo clippy"),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 2, "{:?}", data.checks);
    assert_eq!(row_named(&data, "lint").status, CheckStatus::Passed);
    let failed = row_named(&data, "cargo test");
    assert_eq!(failed.status, CheckStatus::Failed);
    assert_eq!(failed.detail, "cargo test");

    let no_report = native_v2_turn(
        "cargo test; cargo clippy",
        vec![
            v2_pipe("/w", &[("cargo test", Some(1), false)]),
            v2_pipe("/w", &[("cargo clippy", Some(0), false)]),
        ],
        1,
        None,
    );
    let data = extract(
        &no_report,
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].name, "cargo test");
    assert_eq!(data.checks[0].detail, "cargo test");
    assert_eq!(data.checks[0].status, CheckStatus::Failed);

    let unreported_clippy = native_v2_turn(
        "cargo test; cargo clippy",
        vec![
            v2_pipe("/w", &[("cargo test", Some(0), false)]),
            v2_pipe("/w", &[("cargo clippy", Some(1), false)]),
        ],
        1,
        None,
    );
    let data = extract(
        &unreported_clippy,
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].name, "cargo clippy");
    assert_eq!(data.checks[0].status, CheckStatus::Failed);
}

#[test]
fn v2_two_failed_checks_with_one_reported_both_show_and_fail_report_is_one_row() {
    let turn = native_v2_turn(
        "cargo test; cargo clippy",
        vec![
            v2_pipe("/w", &[("cargo test", Some(1), false)]),
            v2_pipe("/w", &[("cargo clippy", Some(1), false)]),
        ],
        1,
        Some("fail | tests | Tests | cargo test"),
    );
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 2, "{:?}", data.checks);
    assert_eq!(row_named(&data, "tests").status, CheckStatus::Failed);
    assert_eq!(row_named(&data, "cargo clippy").status, CheckStatus::Failed);
    assert_eq!(
        data.checks
            .iter()
            .filter(|row| row.status == CheckStatus::Failed)
            .count(),
        2
    );

    let one = native_v2_turn(
        "cargo test; cargo clippy",
        vec![
            v2_pipe("/w", &[("cargo test", Some(1), false)]),
            v2_pipe("/w", &[("cargo clippy", Some(0), false)]),
        ],
        1,
        Some("fail | tests | Tests | cargo test"),
    );
    let data = extract(&one, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].status, CheckStatus::Failed);
    assert_eq!(data.checks[0].name, "tests");
}

#[test]
fn v2_neutral_denied_steps_do_not_break_reported_windows() {
    let cases: Vec<(&str, Vec<xade_core::ShellPipe>)> = vec![
        (
            "cargo test && git status && cargo clippy",
            vec![
                v2_pipe("/w", &[("cargo test", Some(0), false)]),
                v2_pipe("/w", &[("git status", Some(0), false)]),
                v2_pipe("/w", &[("cargo clippy", Some(0), false)]),
            ],
        ),
        (
            "cargo test 2>&1 | grep ok; cargo clippy",
            vec![
                v2_pipe(
                    "/w",
                    &[
                        ("cargo test 2>&1", Some(0), false),
                        ("grep ok", Some(0), false),
                    ],
                ),
                v2_pipe("/w", &[("cargo clippy", Some(0), false)]),
            ],
        ),
        (
            "cargo test 2>&1 | sed -n 1p; ls; cargo clippy",
            vec![
                v2_pipe(
                    "/w",
                    &[
                        ("cargo test 2>&1", Some(0), false),
                        ("sed -n 1p", Some(0), false),
                    ],
                ),
                v2_pipe("/w", &[("ls", Some(0), false)]),
                v2_pipe("/w", &[("cargo clippy", Some(0), false)]),
            ],
        ),
    ];
    for (command, pipes) in cases {
        let report = format!("pass | project | Project | {command}");
        let turn = native_v2_turn(command, pipes, 0, Some(&report));
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(
            row_named(&data, "project").status,
            CheckStatus::Passed,
            "{command}: {:?}",
            data.checks
        );
    }

    // Host outcome is decided from the full parse before filtering denied steps.
    let host_chain = v2_turn(
        xade_core::ShellEngine::Host,
        "cargo test && git status && cargo clippy",
        "/w",
        0,
        Vec::new(),
        "ok",
        Some("pass | project | Project | cargo test && git status && cargo clippy"),
    );
    let data = extract(
        &host_chain,
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(row_named(&data, "project").status, CheckStatus::Passed);

    let host_pipe = v2_turn(
        xade_core::ShellEngine::Host,
        "cargo test | grep ok",
        "/w",
        0,
        Vec::new(),
        "ok",
        Some("pass | tests | Tests | cargo test | grep ok"),
    );
    let data = extract(
        &host_pipe,
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(
        row_named(&data, "tests").status,
        CheckStatus::PassedReported
    );
}

#[test]
fn v2_opaque_shell_wrappers_follow_host_rules() {
    for (command, exit) in [
        ("bash -c 'cargo test $X || true'", Some(0)),
        ("timeout 60 bash -c 'cargo test || true'", Some(0)),
        ("bash -c 'cargo test $('", Some(101)),
    ] {
        let report = format!("pass | tests | Tests | {command}");
        let turn = native_v2_turn(
            command,
            vec![v2_pipe("/w", &[(command, exit, false)])],
            exit.unwrap_or(0),
            Some(&report),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(
            row_named(&data, "tests").status,
            CheckStatus::PassedReported,
            "{command}: {:?}",
            data.checks
        );
    }
}

#[test]
fn v2_intra_command_retry_supersedes_earlier_failure() {
    for (command, pipes, exit) in [
        (
            "cargo test || cargo test",
            vec![
                v2_pipe("/w", &[("cargo test", Some(1), false)]),
                v2_pipe("/w", &[("cargo test", Some(0), false)]),
            ],
            0,
        ),
        (
            "cargo test; cargo fmt; cargo test",
            vec![
                v2_pipe("/w", &[("cargo test", Some(1), false)]),
                v2_pipe("/w", &[("cargo fmt", Some(0), false)]),
                v2_pipe("/w", &[("cargo test", Some(0), false)]),
            ],
            0,
        ),
    ] {
        let report = format!("pass | tests | Tests | {command}");
        let turn = native_v2_turn(command, pipes, exit, Some(&report));
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(
            row_named(&data, "tests").status,
            CheckStatus::Passed,
            "{command}: {:?}",
            data.checks
        );
    }

    let fallback = "cargo fmt --check || cargo fmt";
    let with_report = native_v2_turn(
        fallback,
        vec![
            v2_pipe("/w", &[("cargo fmt --check", Some(1), false)]),
            v2_pipe("/w", &[("cargo fmt", Some(0), false)]),
        ],
        0,
        Some(&format!("pass | linter | Style | {fallback}")),
    );
    let data = extract(
        &with_report,
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(
        row_named(&data, "linter").status,
        CheckStatus::PassedReported
    );

    let no_report = native_v2_turn(
        fallback,
        vec![
            v2_pipe("/w", &[("cargo fmt --check", Some(1), false)]),
            v2_pipe("/w", &[("cargo fmt", Some(0), false)]),
        ],
        0,
        None,
    );
    let data = extract(
        &no_report,
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].status, CheckStatus::Ran);
}

/// A v2 native call whose stages are separate pipes in `cwd`, joined by `; `.
fn v2_stage_call(
    id: &str,
    at: OffsetDateTime,
    cwd: &str,
    stages: &[(&str, i32)],
) -> (Message, Message) {
    let command = stages
        .iter()
        .map(|(command, _)| *command)
        .collect::<Vec<_>>()
        .join("; ");
    let payload = serde_json::json!({"command": command}).to_string();
    let exit = stages.last().map_or(0, |(_, exit)| *exit);
    let pipes = stages
        .iter()
        .map(|(command, exit)| v2_pipe(cwd, &[(command, Some(*exit), false)]))
        .collect();
    let run = xade_core::ShellRun {
        v: xade_core::SHELL_RUN_SCHEMA_VERSION,
        engine: xade_core::ShellEngine::Brush,
        cwd: cwd.into(),
        start: (at.unix_timestamp_nanos() / 1_000_000) as i64,
        end: ((at + Duration::seconds(1)).unix_timestamp_nanos() / 1_000_000) as i64,
        exit,
        pipes,
    };
    let structured = serde_json::json!({"xadeShellRun": run}).to_string();
    tool_pair("Bash", id, &payload, "", Some(&structured), at)
}

fn v2_calls_turn(calls: &[(&str, Vec<(&str, i32)>)], report: Option<&str>) -> Vec<Message> {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(4_000);
    let mut turn = vec![msg(Role::User, "run", None, None)];
    for (index, (cwd, stages)) in calls.iter().enumerate() {
        let (call, result) = v2_stage_call(
            &format!("v2-{index}"),
            base + Duration::seconds(index as i64 * 10),
            cwd,
            stages,
        );
        turn.push(call);
        turn.push(result);
    }
    let reply = match report {
        Some(report) => report_reply(report, base + Duration::seconds(200)),
        None => {
            let mut reply = msg(Role::Assistant, "done", None, None);
            reply.created_at = base + Duration::seconds(200);
            reply
        }
    };
    turn.push(reply);
    turn
}

fn row_tuples(summary: &ChecksSummary) -> Vec<(String, CheckStatus, bool)> {
    summary
        .checks
        .iter()
        .map(|row| (row.name.clone(), row.status, row.was_failing))
        .collect()
}

fn expected_rows(rows: &[(&str, CheckStatus, bool)]) -> Vec<(String, CheckStatus, bool)> {
    rows.iter()
        .map(|(name, status, was_failing)| ((*name).into(), *status, *was_failing))
        .collect()
}

type V2Call = (&'static str, Vec<(&'static str, i32)>);
type ExpectedRow = (&'static str, CheckStatus, bool);
type FixCase = (
    &'static str,
    Vec<V2Call>,
    Vec<ExpectedRow>,
    Vec<ExpectedRow>,
);

#[test]
fn v2_segment_fixes_across_calls_ignore_other_segments_and_kinds() {
    use CheckStatus::{Failed as F, NotConfirmed as NC, Passed as P};
    const REPORT: &str = "pass | t | x | cargo test\npass | c | x | cargo clippy";

    let cases: Vec<FixCase> = vec![
        (
            "test fails, rerun test ok",
            vec![
                ("/w", vec![("cargo test", 101), ("cargo clippy", 0)]),
                ("/w", vec![("cargo test", 0)]),
            ],
            vec![("cargo test", P, true)],
            vec![("t", P, true), ("c", P, false)],
        ),
        (
            "clippy fails (tests ok), rerun clippy ok",
            vec![
                ("/w", vec![("cargo test", 0), ("cargo clippy", 101)]),
                ("/w", vec![("cargo clippy", 0)]),
            ],
            vec![("cargo clippy", P, true)],
            vec![("t", P, false), ("c", P, true)],
        ),
        (
            "both fail, rerun each ok",
            vec![
                ("/w", vec![("cargo test", 101), ("cargo clippy", 101)]),
                ("/w", vec![("cargo test", 0)]),
                ("/w", vec![("cargo clippy", 0)]),
            ],
            vec![("cargo test", P, true), ("cargo clippy", P, true)],
            vec![("t", P, true), ("c", P, true)],
        ),
        (
            "both fail, only test fixed",
            vec![
                ("/w", vec![("cargo test", 101), ("cargo clippy", 101)]),
                ("/w", vec![("cargo test", 0)]),
            ],
            vec![("cargo clippy", F, false), ("cargo test", P, true)],
            vec![("c", F, false), ("t", P, true)],
        ),
        (
            "both fail, rerun same ok",
            vec![
                ("/w", vec![("cargo test", 101), ("cargo clippy", 101)]),
                ("/w", vec![("cargo test", 0), ("cargo clippy", 0)]),
            ],
            vec![("cargo test", P, true)],
            vec![("t", P, true), ("c", P, true)],
        ),
        (
            "fmt fail, chain rerun ok, clippy fails",
            vec![
                ("/w", vec![("cargo fmt --check", 1)]),
                ("/w", vec![("cargo fmt --check", 0), ("cargo clippy", 101)]),
            ],
            vec![("cargo clippy", F, false)],
            vec![("c", F, false), ("t", NC, false)],
        ),
        (
            "ok then fail again",
            vec![
                ("/w", vec![("cargo test", 0)]),
                ("/w", vec![("cargo test", 101), ("cargo clippy", 0)]),
            ],
            vec![("cargo test", F, false), ("cargo test", P, false)],
            vec![("t", F, false), ("c", P, false)],
        ),
        (
            "same cmd: fail then ok",
            vec![
                ("/w", vec![("cargo fmt --check", 0), ("cargo clippy", 101)]),
                ("/w", vec![("cargo fmt --check", 0), ("cargo clippy", 0)]),
            ],
            vec![("cargo fmt", P, true)],
            vec![("t", NC, false), ("c", P, true)],
        ),
        (
            "same cmd: ok, then clippy differs",
            vec![
                ("/w", vec![("cargo test", 101)]),
                ("/w", vec![("cargo test", 0), ("cargo clippy", 101)]),
                ("/w", vec![("cargo clippy", 0)]),
            ],
            vec![("cargo clippy", P, true)],
            vec![("t", P, true), ("c", P, true)],
        ),
    ];

    for (name, calls, without_report, with_report) in cases {
        let turn = v2_calls_turn(&calls, None);
        let summary = eval_new(&turn, ProviderId::Claude, &HashSet::new(), Path::new("/w"));
        assert_eq!(
            row_tuples(&summary),
            expected_rows(&without_report),
            "{name} without a report"
        );
        let turn = v2_calls_turn(&calls, Some(REPORT));
        let summary = eval_new(&turn, ProviderId::Claude, &HashSet::new(), Path::new("/w"));
        assert_eq!(
            row_tuples(&summary),
            expected_rows(&with_report),
            "{name} with a report"
        );
    }
}

#[test]
fn v2_repeated_check_matches_its_last_window_in_one_call() {
    let command = vec![("cargo test", 0), ("cargo fmt", 0), ("cargo test", 101)];
    let turn = v2_calls_turn(
        &[("/w", command.clone())],
        Some("pass | tests | Tests | cargo test"),
    );
    let summary = eval_new(&turn, ProviderId::Claude, &HashSet::new(), Path::new("/w"));
    assert_eq!(summary.checks.len(), 1, "{:?}", summary.checks);
    let row = &summary.checks[0];
    assert_eq!(row.name, "tests");
    assert_eq!(row.status, CheckStatus::Failed);
    assert_eq!(row.detail, "cargo test");

    let no_report = v2_calls_turn(&[("/w", command)], None);
    let summary = eval_new(
        &no_report,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
    );
    assert_eq!(summary.checks.len(), 1, "{:?}", summary.checks);
    assert_eq!(summary.checks[0].status, CheckStatus::Failed);
    assert_eq!(summary.checks[0].name, "cargo test");

    let passing_last = vec![("cargo test", 101), ("cargo fmt", 0), ("cargo test", 0)];
    let turn = v2_calls_turn(
        &[("/w", passing_last)],
        Some("pass | tests | Tests | cargo test"),
    );
    let summary = eval_new(&turn, ProviderId::Claude, &HashSet::new(), Path::new("/w"));
    assert_eq!(summary.checks.len(), 1, "{:?}", summary.checks);
    assert_eq!(summary.checks[0].status, CheckStatus::Passed);

    // The same fix in the requested review's shape: a passing first test and a failing last.
    let fail_last = vec![("cargo test", 0), ("cargo fmt", 0), ("cargo test", 101)];
    let turn = v2_calls_turn(
        &[("/w", fail_last)],
        Some("pass | tests | Tests | cargo test"),
    );
    let summary = eval_new(&turn, ProviderId::Claude, &HashSet::new(), Path::new("/w"));
    assert_eq!(summary.checks.len(), 1, "{:?}", summary.checks);
    assert_eq!(summary.checks[0].status, CheckStatus::Failed);
}

#[test]
fn v2_cross_call_fix_and_negative_folder_cases() {
    // A later pass in another folder cannot fix a failed segment.
    let scope = crate::dir::Scope::new(Path::new("/w"), None);
    let failed_turn = v2_calls_turn(&[("/w", vec![("cargo test", 101)])], None);
    let later_turn = shifted_turn(
        v2_calls_turn(&[("/other", vec![("cargo test", 0)])], None),
        Duration::seconds(1_000),
    );
    let failed = crate::observe::observed_shell_checks(
        &failed_turn,
        ProviderId::Claude,
        &HashSet::new(),
        &mut CheckState::default(),
        &scope,
    );
    let later = crate::observe::observed_shell_checks(
        &later_turn,
        ProviderId::Claude,
        &HashSet::new(),
        &mut CheckState::default(),
        &scope,
    );
    assert!(!crate::resolve::fixes(
        &later[0], &failed[0], &later, None, &scope
    ));
    assert!(!crate::resolve::observed_fixed(
        &failed[0], &later, None, &scope
    ));

    // A later zero-test pass does not fix a failed test segment either.
    let zero_turn = shifted_turn(
        v2_turn(
            xade_core::ShellEngine::Brush,
            "cargo test",
            "/w",
            0,
            vec![v2_pipe("/w", &[("cargo test", Some(0), true)])],
            "0 passed",
            None,
        ),
        Duration::seconds(1_000),
    );
    let zero = crate::observe::observed_shell_checks(
        &zero_turn,
        ProviderId::Claude,
        &HashSet::new(),
        &mut CheckState::default(),
        &scope,
    );
    assert!(!crate::resolve::fixes(
        &zero[0], &failed[0], &zero, None, &scope
    ));
    assert!(!crate::resolve::observed_fixed(
        &failed[0], &zero, None, &scope
    ));

    let turn = v2_calls_turn(
        &[
            ("/w", vec![("cargo test", 101), ("cargo clippy", 0)]),
            ("/w", vec![("cargo test", 0)]),
        ],
        None,
    );
    let summary = eval_new(&turn, ProviderId::Claude, &HashSet::new(), Path::new("/w"));
    assert_eq!(
        row_tuples(&summary),
        expected_rows(&[("cargo test", CheckStatus::Passed, true)])
    );

    let unrelated = v2_calls_turn(
        &[
            ("/w", vec![("cargo test", 101), ("cargo clippy", 0)]),
            ("/w", vec![("cargo clippy", 0)]),
        ],
        None,
    );
    let summary = eval_new(
        &unrelated,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
    );
    assert_eq!(
        row_tuples(&summary),
        expected_rows(&[
            ("cargo test", CheckStatus::Failed, false),
            ("cargo clippy", CheckStatus::Passed, false),
        ])
    );
}

#[test]
fn apply_later_checks_fixes_each_segment_and_respects_folders() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(4_000);
    let first = v2_calls_turn(
        &[("/w", vec![("cargo test", 101), ("cargo clippy", 101)])],
        None,
    );
    let ended = first.last().map(|message| message.created_at);
    let mut summary = eval_new(&first, ProviderId::Claude, &HashSet::new(), Path::new("/w"));
    assert_eq!(
        row_tuples(&summary),
        expected_rows(&[
            ("cargo test", CheckStatus::Failed, false),
            ("cargo clippy", CheckStatus::Failed, false),
        ])
    );

    let test_pass = shifted_turn(
        v2_calls_turn(&[("/w", vec![("cargo test", 0)])], None),
        Duration::seconds(1_000),
    );
    apply_later_new(
        &mut summary.checks,
        ended,
        &test_pass,
        &[],
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
    );
    assert_eq!(
        row_named(&summary, "cargo test").status,
        CheckStatus::Passed
    );
    assert!(row_named(&summary, "cargo test").was_failing);
    assert_eq!(
        row_named(&summary, "cargo clippy").status,
        CheckStatus::Failed
    );

    let clippy_pass = shifted_turn(
        v2_calls_turn(&[("/w", vec![("cargo clippy", 0)])], None),
        Duration::seconds(2_000),
    );
    apply_later_new(
        &mut summary.checks,
        ended,
        &clippy_pass,
        &[],
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
    );
    assert_eq!(
        row_named(&summary, "cargo clippy").status,
        CheckStatus::Passed
    );
    assert!(row_named(&summary, "cargo clippy").was_failing);

    // A later pass in another folder leaves the failed row alone across turns.
    let failed = v2_calls_turn(&[("/w", vec![("cargo test", 101)])], None);
    let ended = failed.last().map(|message| message.created_at);
    let mut summary = eval_new(
        &failed,
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
    );
    let other_folder = shifted_turn(
        v2_calls_turn(&[("/other", vec![("cargo test", 0)])], None),
        Duration::seconds(1_000),
    );
    assert!(other_folder[1].created_at > base);
    apply_later_new(
        &mut summary.checks,
        ended,
        &other_folder,
        &[],
        ProviderId::Claude,
        &HashSet::new(),
        Path::new("/w"),
    );
    assert_eq!(
        row_named(&summary, "cargo test").status,
        CheckStatus::Failed,
        "a later pass in another folder must not clear the row"
    );
}
#[test]
fn failed_test_with_zero_passed_is_not_zero_tests_when_piped_to_tail() {
    let output = "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
    let turn = native_v2_turn(
        "cargo test 2>&1 | tail -5",
        vec![v2_pipe(
            "/w",
            &[
                ("cargo test 2>&1", Some(101), false),
                ("tail -5", Some(0), false),
            ],
        )],
        0,
        Some("pass | tests | Tests | cargo test"),
    );
    // Replace the default passing output with the real failing summary.
    let mut turn = turn;
    for message in &mut turn {
        if message.role == Role::ToolResult {
            message.content_text = output.into();
        }
    }
    let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    let row = row_named(&data, "tests");
    assert_eq!(row.status, CheckStatus::Failed);
    assert!(!row.no_tests);
}
#[test]
fn unwired_shell_calls_use_structured_exit_codes_without_reading_output() {
    let with_exit =
        |command: &str, output: &str, code: i32, is_error: bool, report: Option<&str>| {
            let mut turn = without_shell_runs(shell_turn(&[(command, output, is_error)], report));
            for message in &mut turn {
                if message.role == Role::ToolResult {
                    message.is_error = is_error;
                    message.tool_payload_json = Some(format!(r#"{{"exit_code":{code}}}"#));
                }
            }
            extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new())
        };

    for (command, output, code, is_error, report) in [
        (
            "cargo test",
            "output text that looks failed",
            0,
            false,
            None,
        ),
        (
            "cargo test",
            "output text that looks failed",
            0,
            false,
            Some("pass | tests | Tests | cargo test"),
        ),
        (
            "cargo test",
            "test result: ok. 3 passed; 0 failed",
            101,
            true,
            None,
        ),
        (
            "cargo test",
            "test result: ok. 3 passed; 0 failed",
            101,
            true,
            Some("pass | tests | Tests | cargo test"),
        ),
    ] {
        let data = with_exit(command, output, code, is_error, report);
        let want = if code == 0 {
            CheckStatus::Passed
        } else {
            CheckStatus::Failed
        };
        assert_eq!(data.checks.len(), 1, "{command} {code} {report:?}");
        assert_eq!(data.checks[0].status, want, "{command} {code} {report:?}");
    }

    let piped = with_exit(
        "cargo test | tail -5",
        "test result: ok. 3 passed",
        0,
        false,
        None,
    );
    assert_eq!(piped.checks[0].status, CheckStatus::Ran);
    assert_eq!(tone(piped.checks[0].status), CheckTone::Grey);
    let piped_reported = with_exit(
        "cargo test | tail -5",
        "test result: ok. 3 passed",
        0,
        false,
        Some("pass | tests | Tests | cargo test"),
    );
    assert_eq!(piped_reported.checks[0].status, CheckStatus::PassedReported);
    assert_eq!(tone(piped_reported.checks[0].status), CheckTone::Grey);

    // Missing exit codes: is_error fails, Claude/Codex default to 0, others stay Ran.
    let missing = |provider, is_error: bool| {
        let mut turn = without_shell_runs(shell_turn(&[("cargo test", "output", is_error)], None));
        for message in &mut turn {
            if message.role == Role::ToolResult {
                message.is_error = is_error;
                message.tool_payload_json = None;
            }
        }
        extract(&turn, Path::new("/w"), provider, &HashSet::new()).checks[0].status
    };
    assert_eq!(missing(ProviderId::Claude, false), CheckStatus::Passed);
    assert_eq!(missing(ProviderId::Codex, false), CheckStatus::Passed);
    assert_eq!(missing(ProviderId::Grok, false), CheckStatus::Ran);
    assert_eq!(missing(ProviderId::Claude, true), CheckStatus::Failed);
    assert_eq!(missing(ProviderId::Grok, true), CheckStatus::Failed);

    // Zero tests still stays grey and reports no_tests on exit 0.
    let zero = with_exit(
        "cargo test",
        "test result: ok. 0 passed; 0 failed; 0 ignored",
        0,
        false,
        Some("pass | tests | Tests | cargo test"),
    );
    assert_eq!(zero.checks[0].status, CheckStatus::PassedReported);
    assert!(zero.checks[0].no_tests);

    // Non-zero exit with "0 passed; 0 failed" (e.g. a later crash) must stay Failed, not zero-tests.
    let crashed = with_exit(
        "cargo test",
        "test result: ok. 0 passed; 0 failed; 0 ignored\nerror: test process crashed",
        101,
        true,
        Some("pass | tests | Tests | cargo test"),
    );
    assert_eq!(crashed.checks[0].status, CheckStatus::Failed);
    assert!(!crashed.checks[0].no_tests);
}

#[test]
fn unwired_subagent_shell_run_uses_provider_fallback_exit() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
    let mut run = subagent_run(
        "cargo test",
        base,
        true,
        "test result: ok. 5 passed; 0 failed",
    );
    run.shell_run = None;
    let data = extract(
        &delegated_turn(&[run.clone()], "pass | tests | Tests | cargo test"),
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].status, CheckStatus::Passed);

    let data = extract(
        &delegated_turn(&[run.clone()], "pass | tests | Tests | cargo test"),
        Path::new("/w"),
        ProviderId::Grok,
        &HashSet::new(),
    );
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].status, CheckStatus::PassedReported);

    let data = extract(
        &delegated_turn(&[run], ""),
        Path::new("/w"),
        ProviderId::Grok,
        &HashSet::new(),
    );
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].status, CheckStatus::Ran);
}

#[test]
fn stored_subagent_shell_run_verifies_a_cut_piped_check() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
    let mut run = subagent_run("cargo test 2>&1 | tail -20", base, true, "done");
    run.cut = true;
    run.shell_run = Some(xade_core::ShellRun {
        v: xade_core::SHELL_RUN_SCHEMA_VERSION,
        engine: xade_core::ShellEngine::Brush,
        cwd: "/w".into(),
        start: 1_000_000,
        end: 1_000_100,
        exit: 0,
        pipes: vec![xade_core::ShellPipe {
            cwd: "/w".into(),
            stages: vec![
                xade_core::ShellStage {
                    cmd: "cargo test 2>&1".into(),
                    exit: Some(0),
                    zero_tests: false,
                },
                xade_core::ShellStage {
                    cmd: "tail -20".into(),
                    exit: Some(0),
                    zero_tests: false,
                },
            ],
        }],
    });
    let data = extract(
        &delegated_turn(&[run], "pass | tests | Tests | cargo test"),
        Path::new("/w"),
        ProviderId::Claude,
        &HashSet::new(),
    );
    assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
    assert_eq!(data.checks[0].status, CheckStatus::Passed);
}

#[test]
fn windows_paths_and_extensions_resolve_to_the_program() {
    let kind = detect_command;
    assert_eq!(
        kind(r"'C:\x\cargo.exe' test"),
        Some((CheckKind::Tests, Runner::Cargo))
    );
    assert_eq!(
        kind("C:/x/cargo.exe test"),
        Some((CheckKind::Tests, Runner::Cargo))
    );
    for (word, expected) in [
        ("cargo.EXE", "cargo"),
        ("cargo.exe", "cargo"),
        ("C:\\tools\\npm.CMD", "npm"),
        ("C:/tools/foo.BaT", "foo"),
        ("café.exe", "café"),
        ("éabc", "éabc"),
        ("cargo.exe.bak", "cargo.exe.bak"),
    ] {
        assert_eq!(
            crate::shell::program_name(word),
            expected,
            "{word} resolves safely"
        );
    }
}

#[test]
fn unquoted_windows_paths_and_python_scripts_are_not_checks() {
    assert!(detect_command(r"C:\x\cargo.exe test").is_none());
    assert!(detect_command("python.exe test_sample.py").is_none());
    assert_eq!(
        detect_command("python.exe -m unittest"),
        Some((CheckKind::Tests, Runner::Unittest))
    );
}

#[test]
fn windows_suffixes_keep_denied_commands_denied() {
    use crate::shell::is_command_tokens;
    let tokens = |words: &[&str]| {
        words
            .iter()
            .map(|word| word.to_string())
            .collect::<Vec<_>>()
    };
    assert!(!is_command_tokens(&tokens(&["grep.exe", "cargo", "test"])));
    assert!(!is_command_tokens(&tokens(&["git.exe", "status"])));
    assert!(is_command_tokens(&tokens(&["git.exe", "diff", "--check"])));
    assert!(detect_command("grep.exe cargo test").is_none());
    assert!(detect_command("git.exe status").is_none());
}

#[test]
fn windows_shell_wrappers_hide_exit_and_unwrap() {
    use crate::observe::hides_exit;
    let tokens = |words: &[&str]| {
        words
            .iter()
            .map(|word| word.to_string())
            .collect::<Vec<_>>()
    };
    assert!(hides_exit(&tokens(&["powershell.exe"])));
    assert!(hides_exit(&tokens(&[
        r"C:\Windows\System32\powershell.exe",
        "-Command",
        "cargo test"
    ])));
    assert!(hides_exit(&tokens(&["bash.exe", "-c", "cargo test"])));
    assert!(!hides_exit(&tokens(&["bash.exe", "build.sh"])));
    assert_eq!(
        crate::parser::unwrap_shell("bash.exe -c 'cargo test'").as_ref(),
        "cargo test"
    );
}

#[test]
fn xade_check_mcp_failure_is_dropped_after_a_later_passing_mcp_check() {
    let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(3_000);
    let call = |id: &str, paths: &str, at: OffsetDateTime| {
        let mut call = msg(
            Role::ToolCall,
            "",
            Some(("mcp__xade_tools__xade_check", id)),
            Some(paths),
        );
        call.created_at = at;
        call
    };
    let result = |id: &str, output: &str, at: OffsetDateTime| {
        let mut result = msg(
            Role::ToolResult,
            output,
            Some(("mcp__xade_tools__xade_check", id)),
            None,
        );
        result.created_at = at;
        result
    };
    let turn = vec![
        msg(Role::User, "go", None, None),
        call("m1", r#"{"paths":["a.md"]}"#, base),
        result(
            "m1",
            "Report as: xade check a.md\nxade-check: failed files=1 issues=1\n",
            base + Duration::seconds(1),
        ),
        call(
            "m2",
            r#"{"paths":["a.md","b.md"]}"#,
            base + Duration::seconds(2),
        ),
        result(
            "m2",
            "Report as: xade check a.md b.md\nxade-check: ok files=2\n",
            base + Duration::seconds(3),
        ),
    ];
    let summary = evaluate(&turn, ProviderId::Claude, &HashSet::new());
    assert_eq!(summary.checks.len(), 1, "{:?}", summary.checks);
    assert_eq!(summary.checks[0].status, CheckStatus::Passed);
    assert_eq!(summary.checks[0].detail, "xade check a.md b.md");
}
