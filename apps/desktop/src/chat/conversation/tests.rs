//! Unit tests of `conversation`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::chat::media::MediaState;
use egui::collapsing_header::CollapsingState;
use std::path::PathBuf;
use time::OffsetDateTime;
use xade_core::{Effort, ProviderId, Session, SessionId, UsageTotals, WorkspaceId};

fn session() -> Session {
    let now = OffsetDateTime::now_utc();
    Session {
        origin: xade_core::SessionOrigin::default(),
        id: SessionId::new(),
        workspace_id: WorkspaceId::new(),
        provider_id: ProviderId::Claude,
        provider_session_id: None,
        title: "t".into(),
        preview_snippet: String::new(),
        model_id: "opus".into(),
        effort: Effort::Default,
        sent_model_id: String::new(),
        sent_effort: Effort::Default,
        auto_mode: false,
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
    }
}

fn msg(role: Role, text: &str, tool: Option<(&str, &str)>, payload: Option<&str>) -> Message {
    Message {
        id: uuid::Uuid::new_v4(),
        session_id: SessionId::new(),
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

#[test]
fn an_assistant_message_uses_its_own_provider_for_the_avatar() {
    let mut m = msg(Role::Assistant, "hi", None, None);
    assert_eq!(
        avatar_provider(&m, ProviderId::Claude),
        ProviderId::Claude,
        "none means the session's"
    );
    m.provider_id = Some(ProviderId::Antigravity);
    assert_eq!(
        avatar_provider(&m, ProviderId::Claude),
        ProviderId::Antigravity
    );
}

fn nasty(n: usize) -> String {
    let mut out = String::new();
    for i in 0..n {
        match i % 10 {
            0 => out.push_str(&format!("\u{2500}\u{2500}\u{2500} FAILED TESTS ({i}) \u{2500}\u{2500}\u{2500}\n")),
            1 => out.push_str(&format!("\u{2715} [WEB] [LISTINGS] PMQA-{i} - applying the filter and refreshing the page will redirect to the SEO-formatted variant (see line {i})\n")),
            2 => out.push_str("  attempt 1: Error: expect(locator).toHaveText(expected) failed\n"),
            3 => out.push_str("    attempt 1: Locator: locator('h1[class*=\"vendor-search-title\"]')\n"),
            4 => out.push('\n'),
            5 => out.push_str("[Pipeline] // withEnv\n[Pipeline] }\n"),
            6 => out.push_str("```\n"),
            7 => out.push_str("| a | b |\n"),
            8 => out.push_str("- item <b>x</b> *emph\n"),
            _ => out.push_str(&format!("{i} \u{2713} done (37.6s)\n")),
        }
    }
    out
}

fn log(n: usize) -> String {
    (0..n)
        .map(|i| format!("{i} \u{2713} [LISTINGS] PMQA-{i} - after logging in, the user can complete and submit an RFQ with VRM and view the conversation (37.6s)"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn vm(messages: Vec<Message>) -> SessionVm {
    SessionVm {
        session: session(),
        main_cwd: "/tmp".into(),
        cwd: "/tmp".into(),
        worktree_exists: false,
        worktree_landing: false,
        worktree_removing: false,
        worktree_error: None,
        request_land: false,
        request_remove_worktree: false,
        active_repo: None,
        status: SessionStatus::Idle,
        pending_turn_start: false,
        background: 0,
        queued: Default::default(),
        messages,
        live_text: String::new(),
        pre_steer_assistant: Default::default(),
        thinking_tokens: None,
        token_rate: None,
        ttft: None,
        status_text: None,
        pending_permission: None,
        input: String::new(),
        error: None,
        path_links: Default::default(),
        rich_blocks: Default::default(),
        diff: None,
        changes: Default::default(),
        result_cards: Default::default(),
        check_state: xade_proof::CheckState::default(),
        turn_base: None,
        turn_snapshotting: false,
        rewind: Default::default(),
        checks_changed: None,
        run_checks: false,
        fix_failed: None,
        ask_agent: None,
        computer_on: false,
        computer_waits: false,
        background_checks: Default::default(),
        running_checks: Vec::new(),
        local_check: None,
        run_local_check: None,
        run_all: None,
        turn_clean: None,
        turn_check_state: None,
        turn_checks: Default::default(),
        local_check_runs: Vec::new(),
        local_check_error: None,
        turn_models: Vec::new(),
        prints: Default::default(),
        has_tree_print: false,
        turn_files: Default::default(),
        sent_model: String::new(),
        sent_effort: xade_core::Effort::Default,
        sync: Default::default(),
        mention: Default::default(),
        attach_note: None,
        attaching: 0,
        focus_input: false,
        subagent_msgs: Vec::new(),
        view_subagents: false,
        switching: None,
        handoff: None,
        fork_preparing: false,
        review_running: None,
        review_cancelling: false,
        review_pick: None,
        reviewers: Vec::new(),
        provider_names: Vec::new(),
        renaming: None,
        scroll_to_end: false,
        scroll_to_message: None,
        transcript: Default::default(),
        row_heights: Default::default(),
    }
}

fn transcript() -> Vec<Message> {
    vec![
        msg(Role::User, "hello", None, None),
        msg(Role::Assistant, "first **reply**\n\n- a\n- b", None, None),
        msg(Role::User, &nasty(200), None, None),
        msg(Role::Assistant, "after the paste", None, None),
        msg(
            Role::ToolCall,
            "",
            Some(("Bash", "t1")),
            Some(r#"{"command":"ls"}"#),
        ),
        msg(Role::ToolResult, &log(300), Some(("Bash", "t1")), None),
        msg(Role::Assistant, "after the tool", None, None),
        msg(Role::User, "how is it going?", None, None),
        msg(Role::Assistant, "```\n{}\n```", None, None),
    ]
}

#[derive(Clone, Copy, PartialEq)]
enum Cards {
    Collapsed,
    Open,
    /// Open with the full tool output instead of the first 4 KiB.
    OpenAll,
}

const WIDTH: f32 = 700.0;
/// Tall enough that nothing scrolls, so painted extents are not clipped away.
const HEIGHT: f32 = 30000.0;

/// Renders the transcript for a few frames and returns the rows of the last one.
fn render(vm: &mut SessionVm, cards: Cards) -> Vec<probe::Row> {
    render_at(vm, cards, WIDTH)
}

fn render_at(vm: &mut SessionVm, cards: Cards, width: f32) -> Vec<probe::Row> {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let mut cache = CommonMarkCache::default();
    let mut rows = Vec::new();
    for _ in 0..4 {
        if cards != Cards::Collapsed {
            for m in vm.messages.iter().filter(|m| m.role == Role::ToolCall) {
                let id = egui::Id::unique(("tool_card", m.id));
                let mut st = CollapsingState::load_with_default_open(&ctx, id, true);
                st.set_open(true);
                st.store(&ctx);
                if cards == Cards::OpenAll {
                    ctx.data_mut(|d| d.insert_temp(id.with("all"), true));
                }
            }
        }
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, HEIGHT),
            )),
            ..Default::default()
        };
        let out = ctx.run_pass(input, |ctx| {
            egui::Window::new("w")
                .title_bar(false)
                .fixed_size([width - 20.0, HEIGHT - 1000.0])
                .show(ctx, |ui| {
                    show(
                        ui,
                        vm,
                        &mut cache,
                        &Default::default(),
                        &[],
                        None,
                        OffsetDateTime::UNIX_EPOCH,
                        false,
                    )
                });
        });
        out.drop_without_applying_deltas();
        rows = probe::take(&ctx);
    }
    rows
}

fn render_loaded_at(
    vm: &mut SessionVm,
    width: f32,
    media: &MediaCache,
    preload: &[MediaKey],
) -> Vec<probe::Row> {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    for key in preload {
        media.show(&ctx, key, false, None);
    }
    let mut cache = CommonMarkCache::default();
    let mut rows = Vec::new();
    for _ in 0..5 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, HEIGHT),
            )),
            ..Default::default()
        };
        let out = ctx.run_pass(input, |ctx| {
            egui::Window::new("w")
                .title_bar(false)
                .fixed_size([width - 20.0, HEIGHT - 1000.0])
                .show(ctx, |ui| {
                    show(
                        ui,
                        vm,
                        &mut cache,
                        media,
                        &[],
                        None,
                        OffsetDateTime::UNIX_EPOCH,
                        false,
                    )
                });
        });
        out.drop_without_applying_deltas();
        let jobs = media.take_jobs();
        let loaded: Vec<_> = jobs.into_iter().filter_map(|job| job.run()).collect();
        for loaded in loaded {
            media.on_loaded(&ctx, loaded);
        }
        rows = probe::take(&ctx);
    }
    rows
}

fn assert_stacked(rows: &[probe::Row], expected: usize) {
    assert_eq!(rows.len(), expected);
    for (i, r) in rows.iter().enumerate() {
        let (a, p) = (r.allocated, r.painted);
        assert!(
            p.max.y <= a.max.y + 1.0 && (!p.is_positive() || p.min.y >= a.min.y - 1.0),
            "row {i} paints outside its rect: {r:?}"
        );
        assert!(
            a.max.x <= WIDTH && p.max.x <= WIDTH,
            "row {i} wider than the window: {r:?}"
        );
    }
    for (i, w) in rows.windows(2).enumerate() {
        assert!(
            w[1].allocated.min.y >= w[0].allocated.max.y,
            "row {} starts above the bottom of row {i}: {:?} {:?}",
            i + 1,
            w[1],
            w[0]
        );
    }
}

#[test]
fn rows_stack_without_overlap_whatever_the_card_state() {
    let mut heights = Vec::new();
    for cards in [Cards::Collapsed, Cards::Open, Cards::OpenAll] {
        let rows = render(&mut vm(transcript()), cards);
        assert_stacked(&rows, 9);
        heights.push(rows[4].allocated.height());
    }
    assert!(heights[1] > heights[0] + 100.0, "{heights:?}");
    assert!(heights[2] > heights[1] * 4.0, "{heights:?}");
}

#[test]
fn a_wide_table_wraps_inside_the_chat_window() {
    let messages = vec![
        msg(Role::User, "run the checks", None, None),
        msg(
            Role::Assistant,
            &crate::chat::rich::markdown::wide_table(),
            None,
            None,
        ),
    ];
    let rows = render(&mut vm(messages), Cards::Collapsed);
    assert_stacked(&rows, 2);
    let table = rows[1];
    // One long line would be a few rows tall; wrapped into columns it takes many.
    assert!(
        table.allocated.height() > 250.0,
        "the table did not wrap: {table:?}"
    );
    assert!(table.painted.max.x <= WIDTH, "{table:?}");
}

#[test]
fn a_long_pasted_path_in_a_list_stays_inside_the_chat_column() {
    let path = format!("file:///{}", "very-long-folder/".repeat(12));
    let long = format!("- **Pasted build log from the server:** see {path}");
    let messages = vec![
        msg(Role::User, &long, None, None),
        msg(Role::Assistant, "here is the reply", None, None),
    ];
    let control = vec![
        msg(Role::User, "hi", None, None),
        msg(Role::Assistant, "ok", None, None),
    ];
    let mut failures = Vec::new();
    for width in [500.0, 560.0, 640.0, 700.0, 760.0] {
        let control_rows = render_at(&mut vm(control.clone()), Cards::Collapsed, width);
        let control_left = control_rows
            .iter()
            .map(|row| row.painted.min.x)
            .fold(f32::INFINITY, f32::min);
        let control_right = control_rows
            .iter()
            .map(|row| row.allocated.max.x)
            .fold(f32::NEG_INFINITY, f32::max);
        let rows = render_at(&mut vm(messages.clone()), Cards::Collapsed, width);
        if rows.len() != 2 {
            failures.push(format!(
                "width {width} renders {} rows: {rows:?}",
                rows.len()
            ));
            continue;
        }
        for (i, row) in rows.iter().enumerate() {
            if row.painted.min.x < control_left {
                failures.push(format!(
                    "row {i} at width {width} paints left of the control left bound {control_left}: {row:?}"
                ));
            }
            if row.allocated.max.x > control_right {
                failures.push(format!(
                    "row {i} at width {width} allocates past the control right bound {control_right}: {row:?}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn consecutive_tool_calls_group_unless_a_code_change_or_text_splits_them() {
    let call = |name: &str, id: &str| msg(Role::ToolCall, "", Some((name, id)), Some("{}"));
    let result = |name: &str, id: &str| msg(Role::ToolResult, "ok", Some((name, id)), None);
    let messages = vec![
        msg(Role::User, "go", None, None),
        call("Bash", "a"),
        result("Bash", "a"),
        call("Read", "b"),
        result("Read", "b"),
        msg(Role::Assistant, "text", None, None),
        call("Bash", "c"),
        result("Bash", "c"),
        call("Edit", "d"),
        result("Edit", "d"),
        call("Bash", "e"),
        call("Bash", "f"),
    ];
    assert_eq!(tool_runs(&messages), [(1, 4), (10, 11)]);
}

#[test]
fn the_transcript_cache_follows_appended_messages() {
    let call = |name: &str, id: &str| msg(Role::ToolCall, "", Some((name, id)), Some("{}"));
    let result = |id: &str| msg(Role::ToolResult, "ok", Some(("Bash", id)), None);
    let mut messages = vec![
        msg(Role::User, "go", None, None),
        call("Bash", "a"),
        result("a"),
        call("Read", "b"),
        result("b"),
        msg(Role::Assistant, "text", None, None),
        call("Agent", "c"),
    ];
    let mut t = TranscriptCache::default();
    t.sync(&messages);
    assert_eq!(t.results, HashMap::from([("a".into(), 2), ("b".into(), 4)]));
    let runs: Vec<_> = t.run_of.iter().map(|r| r.is_some()).collect();
    assert_eq!(runs, [false, true, true, true, true, false, false]);
    assert_eq!(t.run_of[3], Some((1, 4)));
    // The next message that draws (results draw nothing) after each one.
    assert_eq!(
        t.next_is_call,
        [true, true, true, false, false, true, false]
    );
    assert_eq!(t.last_reply, Some(5));
    assert_eq!(t.open_subagents(), 1);

    messages.push(result("c"));
    messages.push(msg(Role::Assistant, "done", None, None));
    t.sync(&messages);
    assert_eq!(t.open_subagents(), 0, "the subagent's result arrived");
    assert_eq!(t.last_reply, Some(8));
    assert_eq!(t.newest(), messages.iter().map(|m| m.created_at).max());
}

#[test]
fn a_group_is_one_collapsed_line_even_with_a_failure_inside() {
    let mut messages = vec![msg(Role::User, "go", None, None)];
    for (i, failed) in [false, true, false].into_iter().enumerate() {
        let id = format!("t{i}");
        let input = format!(r#"{{"command":"step {i}"}}"#);
        messages.push(msg(Role::ToolCall, "", Some(("Bash", &id)), Some(&input)));
        let mut r = msg(Role::ToolResult, "out", Some(("Bash", &id)), None);
        r.is_error = failed;
        messages.push(r);
    }
    let rows = render(&mut vm(messages), Cards::Collapsed);
    assert_stacked(&rows, 2);
    assert!(rows[1].allocated.height() < 60.0, "{:?}", rows[1]);
}

#[test]
fn a_long_user_message_shows_a_head_until_expanded() {
    let mut v = vm(vec![msg(Role::User, &log(200), None, None)]);
    let short = render(&mut v, Cards::Collapsed)[0].allocated.height();
    let mut v = vm(vec![msg(Role::User, &log(3), None, None)]);
    let three = render(&mut v, Cards::Collapsed)[0].allocated.height();
    let mut v = vm(vec![msg(Role::User, &log(2), None, None)]);
    let two = render(&mut v, Cards::Collapsed)[0].allocated.height();
    assert!(
        (short - three).abs() < 1.0,
        "200 lines {short} collapse to the same head as 3 lines {three}"
    );
    assert!(
        two < three,
        "2 lines {two} fit whole, no toggle; 3 lines {three}"
    );
    let m = msg(Role::User, &log(200), None, None);
    let id = egui::Id::unique(("user_expanded", m.id));
    let mut v = vm(vec![m]);
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let mut cache = CommonMarkCache::default();
    ctx.data_mut(|d| d.insert_temp(id, true));
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(WIDTH, HEIGHT),
        )),
        ..Default::default()
    };
    for _ in 0..3 {
        ctx.run_pass(input.clone(), |ctx| {
            egui::Window::new("w")
                .title_bar(false)
                .fixed_size([WIDTH - 20.0, HEIGHT - 1000.0])
                .show(ctx, |ui| {
                    show(
                        ui,
                        &mut v,
                        &mut cache,
                        &Default::default(),
                        &[],
                        None,
                        OffsetDateTime::UNIX_EPOCH,
                        false,
                    )
                });
        })
        .drop_without_applying_deltas();
    }
    let all = probe::take(&ctx).last().copied().unwrap().allocated;
    assert!(
        all.height() > short * 4.0,
        "expanded {} vs {short}",
        all.height()
    );
}

#[test]
fn unbroken_long_tokens_stay_inside_the_window() {
    let token = "x".repeat(3000);
    let mut v = vm(vec![
        msg(Role::User, &token, None, None),
        msg(Role::Assistant, &token, None, None),
        msg(Role::Assistant, &format!("```\n{token}\n```"), None, None),
    ]);
    assert_stacked(&render(&mut v, Cards::Collapsed), 3);
}

/// A turn editing a.rs twice and b.rs once, each call with a result.
fn edit_turn() -> Vec<Message> {
    let call = |id: &str, file: &str| {
        let input = format!(r#"{{"file_path":"{file}","old_string":"a","new_string":"b"}}"#);
        [
            msg(Role::ToolCall, "", Some(("Edit", id)), Some(&input)),
            msg(Role::ToolResult, "ok", Some(("Edit", id)), Some("{}")),
        ]
    };
    let mut t = vec![msg(Role::User, "go", None, None)];
    for (id, file) in [
        ("e1", "/tmp/a.rs"),
        ("e2", "/tmp/b.rs"),
        ("e3", "/tmp/a.rs"),
    ] {
        t.extend(call(id, file));
    }
    t.push(msg(Role::Assistant, "done", None, None));
    t
}

#[test]
fn finished_turns_splits_an_autonomous_message_into_its_own_turn() {
    let mut autonomous = msg(Role::Assistant, "working", None, None);
    autonomous.starts_turn = true;
    let messages = vec![
        msg(Role::User, "go", None, None),
        msg(Role::Assistant, "first reply", None, None),
        autonomous,
        msg(Role::Assistant, "follow-up reply", None, None),
    ];
    assert_eq!(finished_turns(&messages, false), vec![(0, 1), (2, 3)]);
    assert_eq!(
        finished_turns(&messages, true),
        vec![(0, 1)],
        "the autonomous turn is unfinished while busy"
    );
}

#[test]
fn a_finished_turn_ends_with_a_changes_summary_but_a_running_one_does_not() {
    let mut v = vm(edit_turn());
    let rows = render(&mut v, Cards::Collapsed);
    assert_stacked(&rows, 9);
    assert!(rows[8].allocated.height() > 30.0, "{:?}", rows[8]);
    assert_eq!(v.changes.get(&v.messages, &v.cwd).len(), 2);
    let mut v = vm(edit_turn());
    v.status = SessionStatus::Streaming;
    assert_stacked(&render(&mut v, Cards::Collapsed), 8);
}

#[test]
fn a_turn_that_edited_through_bash_still_ends_with_a_changes_summary() {
    let tf = |name: &str| crate::chat::turn_files::TurnFile {
        path: PathBuf::from(format!("/tmp/{name}")),
        added: 2,
        removed: 1,
        old: "a\n".into(),
        new: "b\n".into(),
        ..Default::default()
    };
    let mut v = vm(vec![
        msg(Role::User, "fix", None, None),
        msg(Role::Assistant, "done", None, None),
    ]);
    let anchor = v.messages[1].id;
    assert_stacked(&render(&mut v, Cards::Collapsed), 2);
    let files = vec![tf("a.rs"), tf("b.rs")];
    v.turn_files.insert(
        anchor,
        crate::chat::turn_files::TurnChanges {
            files,
            ..Default::default()
        },
    );
    let rows = render(&mut v, Cards::Collapsed);
    assert_stacked(&rows, 3);
    assert!(rows[2].allocated.height() > 30.0, "{:?}", rows[2]);
    v.open_turn_file(anchor, 1);
    let d = v.diff.as_ref().unwrap();
    assert_eq!(d.data.path, Path::new("/tmp/b.rs"));
    assert_eq!((d.data.added, d.data.removed), (1, 1));

    let mut v = vm(vec![
        msg(Role::User, "fix", None, None),
        msg(Role::Assistant, "done", None, None),
    ]);
    let anchor = v.messages[1].id;
    v.turn_files.insert(
        anchor,
        crate::chat::turn_files::TurnChanges {
            files: vec![tf("a.rs")],
            ..Default::default()
        },
    );
    assert_stacked(&render(&mut v, Cards::Collapsed), 3);
}

#[test]
fn opening_a_file_from_the_summary_merges_its_edits_read_only() {
    let mut v = vm(edit_turn());
    let calls = v.changes.get(&v.messages, &v.cwd)[0].calls.clone();
    v.open_changes(&calls);
    let d = v.diff.as_ref().unwrap();
    assert!(d.tool_use_id.is_empty());
    assert_eq!(d.data.path, Path::new("/tmp/a.rs"));
    let seps = d
        .data
        .rows
        .iter()
        .filter(|r| matches!(r, crate::workspace::diff::model::Row::Sep(_)));
    assert_eq!(seps.count(), 2);
}

/// Renders the chat in a 400x300 area for a few frames and returns the top of the text
/// containing `needle` (`None` when culled), so a test sees what is on screen.
fn y_of(
    ctx: &egui::Context,
    vm: &mut SessionVm,
    events: Vec<egui::Event>,
    needle: &str,
) -> Option<f32> {
    fn find(s: &egui::Shape, needle: &str) -> Option<f32> {
        match s {
            egui::Shape::Text(t) if t.galley.text().contains(needle) => Some(t.pos.y),
            egui::Shape::Vec(v) => v.iter().find_map(|c| find(c, needle)),
            _ => None,
        }
    }
    let mut cache = CommonMarkCache::default();
    let mut found = None;
    // Frames settle: the scroll offset and the sticky state take one or two to apply.
    for i in 0..4 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 300.0),
            )),
            events: if i == 0 { events.clone() } else { vec![] },
            // Time must pass for egui's scroll animation to run.
            time: Some(ctx.cumulative_pass_nr() as f64 * 0.5),
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| {
            show(
                ui,
                vm,
                &mut cache,
                &Default::default(),
                &[],
                None,
                OffsetDateTime::UNIX_EPOCH,
                false,
            );
        });
        found = out.shapes.iter().find_map(|c| find(&c.shape, needle));
        out.drop_without_applying_deltas();
    }
    found
}

#[test]
fn a_bubble_stays_inside_the_width_on_either_side() {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    for side in [Side::Left, Side::Right] {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 300.0),
            )),
            ..Default::default()
        };
        let mut seen = None;
        let out = ctx.run_ui(input, |ui| {
            let area = ui.max_rect();
            bubble(
                ui,
                side,
                Color32::BLACK,
                egui::Stroke::new(1.0, Color32::WHITE),
                |ui| {
                    ui.label("hello");
                },
            );
            seen = Some((area, ui.min_rect()));
        });
        out.drop_without_applying_deltas();
        let (area, used) = seen.expect("ran");
        assert!(
            area.contains_rect(used),
            "{side:?}: {used:?} outside {area:?}"
        );
        if side == Side::Left {
            // The indent sits on the right, empty; on the other side it is counted as used.
            assert!(
                area.right() - used.right() > 0.0,
                "room opposite the bubble"
            );
        }
    }
}

/// In every theme, with boxes or without. It sets none: tests at the same time share the palette, so
/// it knows the bubble by its outline, which both have.
#[test]
fn a_short_user_bubble_stays_snug_on_the_right() {
    let ctx = egui::Context::default();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(600.0, 200.0),
        )),
        ..Default::default()
    };
    let outline = egui::Stroke::new(1.0, Color32::from_rgb(20, 30, 20));
    let mut width = None;
    let out = ctx.run_ui(input, |ui| {
        width = snug_width(ui, "hey", Beside::default());
        bubble_of(ui, Side::Right, Color32::BLACK, outline, width, |ui| {
            ui.label("hey");
        });
    });
    let box_rect = out.shapes.iter().find_map(|clipped| match &clipped.shape {
        egui::Shape::Rect(rect) if rect.stroke == outline => Some(rect.rect),
        _ => None,
    });
    out.drop_without_applying_deltas();

    let w = width.expect("short user message should get a snug width");
    assert!(w < 120.0, "expected snug width, got {w}");
    let rect = box_rect.expect("user bubble rect");
    assert!(
        rect.width() < 150.0 && rect.left() > 400.0,
        "short user bubble should hug the right edge, got {rect:?}"
    );
}

#[test]
fn sending_jumps_to_the_bottom_and_keeps_following_new_messages() {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let rows: Vec<_> = (0..40)
        .map(|i| msg(Role::Assistant, &format!("filler row {i}"), None, None))
        .collect();
    let mut v = vm(rows);
    let visible = |y: Option<f32>| y.is_some_and(|y| (0.0..300.0).contains(&y));
    let push = |v: &mut SessionVm, text: &str| v.messages.push(msg(Role::User, text, None, None));

    push(&mut v, "zzlast");
    assert!(
        visible(y_of(&ctx, &mut v, vec![], "zzlast")),
        "starts at the end"
    );

    // The reader scrolls up, which turns the automatic scroll off.
    let wheel = vec![
        egui::Event::PointerMoved(egui::pos2(200.0, 150.0)),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            source: egui::MouseWheelSource::Wheel,
            delta: egui::vec2(0.0, 5000.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        },
    ];
    assert!(
        !visible(y_of(&ctx, &mut v, wheel, "zzlast")),
        "scrolled away"
    );
    push(&mut v, "zzcontrol");
    assert!(
        !visible(y_of(&ctx, &mut v, vec![], "zzcontrol")),
        "without a send, a new message does not pull the view down"
    );

    // A send lands on the newest message...
    push(&mut v, "zzsent");
    v.scroll_to_end = true;
    assert!(
        visible(y_of(&ctx, &mut v, vec![], "zzsent")),
        "jumps to the bottom"
    );
    assert!(!v.scroll_to_end, "the request is consumed");
    // ...and the automatic scroll is back on: the reply is followed.
    push(&mut v, "zzreply");
    assert!(
        visible(y_of(&ctx, &mut v, vec![], "zzreply")),
        "follows again"
    );
}

#[test]
fn a_long_chat_draws_only_what_is_on_screen_and_keeps_to_the_bottom() {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let rows: Vec<_> = (0..200)
        .map(|i| {
            let role = if i % 2 == 0 {
                Role::User
            } else {
                Role::Assistant
            };
            msg(
                role,
                &format!("message {i}\n\nwith a second paragraph"),
                None,
                None,
            )
        })
        .collect();
    let mut v = vm(rows);
    let visible = |y: Option<f32>| y.is_some_and(|y| (0.0..300.0).contains(&y));
    assert!(visible(y_of(&ctx, &mut v, vec![], "message 199")));
    probe::take(&ctx);
    // Four frames: rows near a 300 px view, not all 200 each time.
    assert!(visible(y_of(&ctx, &mut v, vec![], "message 199")));
    let drawn = probe::take(&ctx).len();
    assert!(drawn < 4 * 40, "drew {drawn} rows in four frames");
    // A new message is followed while at the bottom.
    v.messages
        .push(msg(Role::Assistant, "zzarrived", None, None));
    assert!(visible(y_of(&ctx, &mut v, vec![], "zzarrived")));
}

#[test]
fn a_search_lands_on_matches_far_off_screen() {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let rows: Vec<_> = (0..200)
        .map(|i| msg(Role::Assistant, &format!("row {i} zz{i}zz"), None, None))
        .collect();
    let mut v = vm(rows);
    let target = crate::workspace::WindowKind::Session(v.session.id);
    let visible = |y: Option<f32>| y.is_some_and(|y| (0.0..300.0).contains(&y));
    assert!(visible(y_of(&ctx, &mut v, vec![], "zz199zz")));
    for (seq, (current, needle)) in [(0, "zz5zz"), (1, "zz150zz"), (0, "zz5zz")]
        .into_iter()
        .enumerate()
    {
        crate::workspace::find::publish(
            &ctx,
            crate::workspace::find::FindMark {
                target,
                matches: std::sync::Arc::new(vec![5, 150]),
                query: "row".into(),
                len: 3,
                current,
                seq: seq as u64 + 1,
            },
        );
        assert!(visible(y_of(&ctx, &mut v, vec![], needle)), "{needle}");
    }
}

/// The tops of the text the search tints as the current match, in the frame the chat draws last
/// after `frames` of it.
fn current_match_tops(ctx: &egui::Context, vm: &mut SessionVm, frames: usize) -> Vec<f32> {
    fn tops(s: &egui::Shape, out: &mut Vec<f32>) {
        match s {
            egui::Shape::Text(t)
                if t.galley
                    .job
                    .sections
                    .iter()
                    .any(|s| s.format.background == crate::settings::theme::find_current()) =>
            {
                out.push(t.pos.y);
            }
            egui::Shape::Vec(v) => v.iter().for_each(|c| tops(c, out)),
            _ => {}
        }
    }
    let mut cache = CommonMarkCache::default();
    let mut found = Vec::new();
    for _ in 0..frames {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 300.0),
            )),
            time: Some(ctx.cumulative_pass_nr() as f64 * 0.5),
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| {
            show(
                ui,
                vm,
                &mut cache,
                &Default::default(),
                &[],
                None,
                OffsetDateTime::UNIX_EPOCH,
                false,
            );
        });
        found.clear();
        out.shapes.iter().for_each(|c| tops(&c.shape, &mut found));
        out.drop_without_applying_deltas();
    }
    found
}

#[test]
fn a_search_marks_each_match_of_one_message_taller_than_the_view() {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let tall = (0..40)
        .map(|i| match i {
            0 | 20 | 39 => format!("Paragraph {i} says needle once, [docs](https://x.y/needle)."),
            _ => format!("Paragraph {i} says nothing of the kind, only filler words."),
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut v = vm(vec![
        msg(Role::User, "hi", None, None),
        msg(Role::Assistant, &tall, None, None),
        msg(Role::Assistant, "the end", None, None),
    ]);
    let target = crate::workspace::WindowKind::Session(v.session.id);
    // Down through the three matches of the second message, and back up to the first.
    for (seq, current) in [0, 1, 2, 0].into_iter().enumerate() {
        crate::workspace::find::publish(
            &ctx,
            crate::workspace::find::FindMark {
                target,
                matches: std::sync::Arc::new(vec![1, 1, 1]),
                query: "needle".into(),
                len: 6,
                current,
                seq: seq as u64 + 1,
            },
        );
        let tops = current_match_tops(&ctx, &mut v, 8);
        assert!(!tops.is_empty(), "match {current} is marked");
        assert!(
            tops.iter().all(|y| (-20.0..300.0).contains(y)),
            "match {current} is marked outside the view: {tops:?}"
        );
    }
}

#[test]
fn streaming_right_after_send_keeps_sticking_to_bottom() {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let mut cache = CommonMarkCache::default();
    let rows: Vec<_> = (0..40)
        .map(|i| msg(Role::Assistant, &format!("filler row {i}"), None, None))
        .collect();
    let mut v = vm(rows);
    let mut frame = 0u64;
    let mut step = |v: &mut SessionVm, events: Vec<egui::Event>, needle: &str| -> Option<f32> {
        fn find(s: &egui::Shape, needle: &str) -> Option<f32> {
            match s {
                egui::Shape::Text(t) if t.galley.text().contains(needle) => Some(t.pos.y),
                egui::Shape::Vec(v) => v.iter().find_map(|c| find(c, needle)),
                _ => None,
            }
        }
        frame += 1;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 300.0),
            )),
            events,
            // Realistic 60fps interval: would fall mid-animation if ScrollArea animated.
            time: Some(frame as f64 * 0.016),
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| {
            show(
                ui,
                v,
                &mut cache,
                &Default::default(),
                &[],
                None,
                OffsetDateTime::UNIX_EPOCH,
                false,
            );
        });
        let found = out.shapes.iter().find_map(|c| find(&c.shape, needle));
        out.drop_without_applying_deltas();
        found
    };
    let visible = |y: Option<f32>| y.is_some_and(|y| (0.0..300.0).contains(&y));

    // Settle at the bottom.
    for _ in 0..3 {
        step(&mut v, vec![], "filler row 39");
    }
    assert!(visible(step(&mut v, vec![], "filler row 39")));

    // Scroll up, then send a prompt; 16ms later streaming output arrives.
    let wheel = vec![
        egui::Event::PointerMoved(egui::pos2(200.0, 150.0)),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            source: egui::MouseWheelSource::Wheel,
            delta: egui::vec2(0.0, 5000.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        },
    ];
    step(&mut v, wheel, "filler row 39");
    // Let egui's wheel smoother finish before the user sends.
    for _ in 0..30 {
        step(&mut v, vec![], "filler row 39");
    }
    assert!(!visible(step(&mut v, vec![], "filler row 39")));

    v.messages.push(msg(Role::User, "zzsent", None, None));
    v.scroll_to_end = true;
    // Single 16ms frame applies the jump; the very next 16ms frame adds streaming lines.
    step(&mut v, vec![], "zzsent");
    v.live_text = (0..15)
        .map(|i| format!("stream line {i}"))
        .chain(std::iter::once("zzstream_end".to_string()))
        .collect::<Vec<_>>()
        .join("\n\n");
    step(&mut v, vec![], "zzstream_end");
    assert!(
        visible(step(&mut v, vec![], "zzstream_end")),
        "streaming output arriving 16ms after send must stay stuck to bottom"
    );
}

#[test]
fn a_message_time_is_clock_only_and_its_hover_adds_the_date() {
    let at = OffsetDateTime::from_unix_timestamp(1_795_703_528).unwrap(); // Thu 26 Nov 2026, 14:32:08 UTC
    let utc = time_labels(at, &chrono::Utc).unwrap();
    assert_eq!(
        utc,
        (
            "14:32".to_string(),
            "Thu 26 Nov 2026, 14:32:08".to_string(),
            "26 Nov 2026, 14:32".to_string(),
        )
    );
    let plus2 = chrono::FixedOffset::east_opt(2 * 3600).unwrap();
    let (clock, full, date_time) = time_labels(at, &plus2).unwrap();
    assert_eq!(
        (clock.as_str(), full.as_str(), date_time.as_str()),
        ("16:32", "Thu 26 Nov 2026, 16:32:08", "26 Nov 2026, 16:32")
    );
}

#[test]
fn user_and_assistant_messages_show_their_time_on_a_line_above_at_the_right() {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let mut cache = CommonMarkCache::default();
    let rows = vec![
        msg(Role::User, "zzuser", None, None),
        msg(Role::Assistant, "zzassistant", None, None),
    ];
    // Both rows are built within the same minute unless the clock rolls over mid-test.
    let (clock, _, _) = time_labels(rows[0].created_at, &chrono::Local).unwrap();
    assert_eq!(clock.len(), 5, "24-hour HH:MM: {clock}");
    let mut v = vm(rows);
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(500.0, 600.0),
        )),
        ..Default::default()
    };
    // (text, rect) of every text shape.
    fn texts(s: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match s {
            egui::Shape::Text(t) => out.push((
                t.galley.text().to_string(),
                egui::Rect::from_min_size(t.pos, t.galley.size()),
            )),
            egui::Shape::Vec(v) => v.iter().for_each(|c| texts(c, out)),
            _ => {}
        }
    }
    let mut shapes = Vec::new();
    for _ in 0..2 {
        let out = ctx.run_ui(input.clone(), |ui| {
            show(
                ui,
                &mut v,
                &mut cache,
                &Default::default(),
                &[],
                None,
                OffsetDateTime::UNIX_EPOCH,
                false,
            );
        });
        shapes.clear();
        out.shapes.iter().for_each(|c| texts(&c.shape, &mut shapes));
        out.drop_without_applying_deltas();
    }
    let mut times: Vec<_> = shapes.iter().filter(|(t, _)| *t == clock).collect();
    times.sort_by(|a, b| a.1.top().total_cmp(&b.1.top()));
    assert_eq!(times.len(), 2, "one time per message: {clock}");
    let body = |needle: &str| shapes.iter().find(|(t, _)| t.contains(needle)).unwrap().1;
    for ((_, time), needle) in times.iter().zip(["zzuser", "zzassistant"]) {
        let text = body(needle);
        assert!(time.right() > 480.0, "at the right edge: {time:?}");
        assert!(
            time.bottom() <= text.top(),
            "above its message: {time:?} / {text:?}"
        );
    }
    // Each line belongs to its own message: the second time is below the first message.
    assert!(times[1].1.top() > body("zzuser").bottom());
}

/// One turn that edits `file` with an Edit call and ends with `reply`.
fn edited_turn(prompt: &str, file: &str, call_id: &str, reply: &str) -> Vec<Message> {
    let input = format!(r#"{{"file_path":"{file}","old_string":"a","new_string":"b"}}"#);
    vec![
        msg(Role::User, prompt, None, None),
        msg(Role::ToolCall, "", Some(("Edit", call_id)), Some(&input)),
        msg(Role::ToolResult, "ok", Some(("Edit", call_id)), Some("{}")),
        msg(Role::Assistant, reply, None, None),
    ]
}

struct CardChat {
    vm: SessionVm,
    cache: CommonMarkCache,
    media: MediaCache,
}

fn card_harness(vm: SessionVm) -> egui_kittest::Harness<'static, CardChat> {
    card_harness_with(vm, None)
}

fn card_harness_with(
    vm: SessionVm,
    workspace_last_edit: Option<xade_proof::LastEdit>,
) -> egui_kittest::Harness<'static, CardChat> {
    card_harness_at(vm, workspace_last_edit, OffsetDateTime::UNIX_EPOCH)
}

fn card_harness_at(
    vm: SessionVm,
    workspace_last_edit: Option<xade_proof::LastEdit>,
    app_started_at: OffsetDateTime,
) -> egui_kittest::Harness<'static, CardChat> {
    let state = CardChat {
        vm,
        cache: CommonMarkCache::default(),
        media: MediaCache::default(),
    };
    let mut h = egui_kittest::Harness::builder()
        .with_size([700.0, 900.0])
        .with_context_setup(crate::settings::theme::apply)
        .build_ui_state(
            move |ui, chat: &mut CardChat| {
                show(
                    ui,
                    &mut chat.vm,
                    &mut chat.cache,
                    &chat.media,
                    &[],
                    workspace_last_edit,
                    app_started_at,
                    false,
                );
            },
            state,
        );
    h.run_steps(3);
    h
}

fn load_card_media(h: &mut egui_kittest::Harness<'static, CardChat>) {
    for _ in 0..4 {
        let jobs = h.state().media.take_jobs();
        if jobs.is_empty() {
            h.run_steps(1);
            continue;
        }
        let loaded: Vec<_> = jobs.into_iter().filter_map(|job| job.run()).collect();
        let ctx = h.ctx.clone();
        for loaded in loaded {
            h.state().media.on_loaded(&ctx, loaded);
        }
        h.run_steps(1);
    }
}

/// A changed turn whose final message uses one `TurnFile`.
fn file_card_harness(
    files: Vec<crate::chat::turn_files::TurnFile>,
) -> egui_kittest::Harness<'static, CardChat> {
    let mut messages = vec![
        msg(Role::User, "go", None, None),
        msg(Role::Assistant, "done", None, None),
    ];
    let anchor = messages[1].id;
    let mut v = vm(std::mem::take(&mut messages));
    v.turn_files.insert(
        anchor,
        crate::chat::turn_files::TurnChanges {
            files,
            ..Default::default()
        },
    );
    card_harness(v)
}

fn turn_file(name: &str) -> crate::chat::turn_files::TurnFile {
    crate::chat::turn_files::TurnFile {
        path: PathBuf::from(format!("/tmp/{name}")),
        added: 2,
        removed: 1,
        old: "a
"
        .into(),
        new: "b
c
"
        .into(),
        ..Default::default()
    }
}

#[test]
fn only_the_latest_code_turn_gets_the_full_result_card() {
    use egui_kittest::kittest::Queryable;
    let mut messages = edited_turn("first", "/tmp/a.rs", "e1", "done");
    messages.extend(edited_turn("second", "/tmp/b.rs", "e2", "done again"));
    let h = card_harness(vm(messages));
    // Only the newest code turn has the full card; the older one is a framed files row.
    assert_eq!(h.get_all_by_label("No checks reported").count(), 1);
    assert_eq!(h.get_all_by_label("1 file").count(), 1);
    assert_eq!(h.get_all_by_label("1 file changed").count(), 1);
    assert!(h.query_by_label("Looks good").is_none());
    assert!(h.query_by_label("Fix something").is_none());
}

#[test]
fn no_looks_good_or_fix_something_button_appears_on_a_card() {
    use egui_kittest::kittest::Queryable;
    let h = card_harness(vm(edited_turn("first", "/tmp/a.rs", "e1", "done")));
    assert!(h.query_by_label("Looks good").is_none());
    assert!(h.query_by_label("Fix something").is_none());
    assert!(h.query_by_label("No checks reported").is_some());
}

#[test]
fn the_result_card_shows_before_after_only_with_explicit_alt_text() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("xade-before-after-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let before = dir.join("before.png");
    let after = dir.join("after.png");
    for path in [&before, &after] {
        image::RgbaImage::new(400, 200).save(path).unwrap();
    }
    let t = &crate::i18n::EN.chat;
    let mut explicit = edited_turn("first", "/tmp/a.rs", "e1", "done");
    if let Some(last) = explicit.last_mut() {
        last.content_text = format!(
            "![Before the fix]({})\n\n![After the fix]({})",
            before.display(),
            after.display()
        );
    }
    let mut h = card_harness(vm(explicit));
    load_card_media(&mut h);
    assert!(h.query_by_label(t.result_before).is_some());
    assert!(h.query_by_label(t.result_after).is_some());
    assert_eq!(h.get_all_by_label("No checks reported").count(), 1);

    let mut plain = edited_turn("first", "/tmp/a.rs", "e1", "done");
    if let Some(last) = plain.last_mut() {
        last.content_text = format!(
            "![left picture]({})\n\n![right picture]({})",
            before.display(),
            after.display()
        );
    }
    let mut h = card_harness(vm(plain));
    load_card_media(&mut h);
    assert!(h.query_by_label(t.result_before).is_none());
    assert!(h.query_by_label(t.result_after).is_none());
    assert_eq!(h.get_all_by_label("No checks reported").count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn before_after_shows_the_ready_side_alone_and_no_area_until_one_is_ready() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("xade-pair-ready-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let good = dir.join("good.png");
    let missing = dir.join("missing.png");
    image::RgbaImage::new(400, 200).save(&good).unwrap();
    let t = &crate::i18n::EN.chat;
    let pair = |before: &std::path::Path, after: &std::path::Path| {
        edited_turn(
            "go",
            "/tmp/a.rs",
            "e1",
            &format!(
                "![Before fix]({})\n\n![After fix]({})",
                before.display(),
                after.display()
            ),
        )
    };

    // Only Before is ready: show it without the switch; After's error stays in the message.
    let mut h = card_harness(vm(pair(&good, &missing)));
    load_card_media(&mut h);
    assert!(h.query_by_label("Before fix").is_some());
    assert!(h.query_by_label(t.result_before).is_none());
    assert!(h.query_by_label(t.result_after).is_none());
    assert!(h.query_by_label(t.rich_canvas_open_window).is_some());
    assert!(h.query_by_label_contains("Could not load image").is_some());

    // Only After is ready: same, showing After alone.
    let mut h = card_harness(vm(pair(&missing, &good)));
    load_card_media(&mut h);
    assert!(h.query_by_label("After fix").is_some());
    assert!(h.query_by_label(t.result_before).is_none());
    assert!(h.query_by_label(t.result_after).is_none());
    assert!(h.query_by_label(t.rich_canvas_open_window).is_some());
    assert!(h.query_by_label_contains("Could not load image").is_some());

    // Neither side ready: no picture area, no switch, both errors in the message.
    let other = dir.join("other-missing.png");
    let mut h = card_harness(vm(pair(&missing, &other)));
    load_card_media(&mut h);
    assert!(h.query_by_label(t.rich_canvas_open_window).is_none());
    assert!(h.query_by_label(t.result_before).is_none());
    assert!(h.query_by_label(t.result_after).is_none());
    assert!(h.query_by_label("No checks reported").is_some());
    assert!(
        h.query_all_by_label_contains("Could not load image")
            .count()
            >= 2
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Writes a PNG of every no-ghost card case through the real chat.
#[test]
#[ignore = "writes no-ghost card screenshots when XADE_SHOT_DIR is set"]
fn no_ghost_card_screenshots_in_chat() {
    use crate::chat::conversation::card_cases;
    let Some(dir) = std::env::var_os("XADE_SHOT_DIR").map(PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    crate::settings::theme::set_palette(
        crate::settings::theme::Mode::Dark,
        crate::settings::theme::Palette::preset(crate::settings::theme::Mode::Dark),
    );
    let pictures = card_cases::Pictures::new();
    for case in card_cases::CASES {
        let mut v = vm(card_cases::messages(case, &pictures));
        if case.antigravity {
            v.session.provider_id = ProviderId::Antigravity;
        }
        card_cases::apply_shared(case, &mut v);
        let mut h = card_harness_with(v, card_cases::workspace_last_edit(case));
        if card_cases::loads_media(case) {
            load_card_media(&mut h);
        }
        if case.shared_file {
            use egui_kittest::kittest::Queryable;
            h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
                .click();
            h.run_steps(2);
        }
        card_cases::save_png(&mut h, &dir.join(format!("chat-{}.png", case.name)));
    }
}

/// Frame cost of a 500-message chat; see `crate::bench`.
#[test]
#[ignore = "measurement, run on --release"]
fn bench_chat_500_messages() {
    let mut messages = Vec::new();
    for i in 0..125 {
        let id = format!("t{i}");
        messages.push(msg(Role::User, &format!("question {i}: why?"), None, None));
        messages.push(msg(
            Role::ToolCall,
            "",
            Some(("Edit", &id)),
            Some(r#"{"file_path":"/tmp/a.rs","old_string":"a\nb","new_string":"c\nd"}"#),
        ));
        messages.push(msg(Role::ToolResult, "ok", Some(("Edit", &id)), None));
        let reply = crate::bench::reply(i);
        messages.push(msg(Role::Assistant, &reply, None, None));
    }
    let mut v = vm(messages);
    let mut cache = CommonMarkCache::default();
    let media = MediaCache::default();
    let size = egui::vec2(700.0, 900.0);
    crate::bench::frames("chat 500 messages", size, |ui| {
        show(
            ui,
            &mut v,
            &mut cache,
            &media,
            &[],
            None,
            OffsetDateTime::UNIX_EPOCH,
            false,
        );
    });
    // Scrolling up through the history, after the warm-up frames settle at the bottom.
    crate::bench::frames_with(
        "chat 500 messages, scrolling",
        size,
        |frame| crate::bench::wheel(size, if frame < 20 { 0.0 } else { 300.0 }),
        |ui| {
            show(
                ui,
                &mut v,
                &mut cache,
                &media,
                &[],
                None,
                OffsetDateTime::UNIX_EPOCH,
                false,
            );
        },
    );
}

#[test]
fn split_error_keeps_short_lines_inline_and_folds_multiline_or_long_errors() {
    let short = "agy exited unexpectedly (SIGBUS, signal 7)";
    assert_eq!(split_error(short), (Cow::Borrowed(short), None));

    let multi = "agy exited unexpectedly (exit code 1)\nstack frame 1\nstack frame 2";
    assert_eq!(
        split_error(multi),
        (
            Cow::Borrowed("agy exited unexpectedly (exit code 1)"),
            Some("stack frame 1\nstack frame 2")
        )
    );

    assert_eq!(
        split_error("only one line\n   \n"),
        (Cow::Borrowed("only one line"), None)
    );

    let long = "é".repeat(ERROR_SUMMARY_CHARS + 20);
    let (summary, details) = split_error(&long);
    assert_eq!(summary.chars().count(), ERROR_SUMMARY_CHARS + 1);
    assert!(summary.ends_with('…'));
    assert_eq!(details, Some(long.as_str()));
}

#[test]
fn multiline_error_starts_collapsed_in_conversation() {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let mut cache = CommonMarkCache::default();
    let mut v = vm(vec![]);
    v.error = Some("agy exited unexpectedly (exit code 1)\nhidden stderr line".into());
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(500.0, 400.0),
        )),
        ..Default::default()
    };
    fn collect_texts(s: &egui::Shape, out: &mut Vec<String>) {
        match s {
            egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
            egui::Shape::Vec(v) => v.iter().for_each(|c| collect_texts(c, out)),
            _ => {}
        }
    }
    let mut texts = Vec::new();
    for _ in 0..2 {
        let out = ctx.run_ui(input.clone(), |ui| {
            show(
                ui,
                &mut v,
                &mut cache,
                &Default::default(),
                &[],
                None,
                OffsetDateTime::UNIX_EPOCH,
                false,
            );
        });
        texts.clear();
        out.shapes
            .iter()
            .for_each(|c| collect_texts(&c.shape, &mut texts));
        out.drop_without_applying_deltas();
    }
    assert!(
        texts
            .iter()
            .any(|t| t.contains("agy exited unexpectedly (exit code 1)")),
        "{texts:?}"
    );
    assert!(texts.iter().any(|t| t == "Details"), "{texts:?}");
    assert!(
        !texts.iter().any(|t| t.contains("hidden stderr line")),
        "details must start collapsed: {texts:?}"
    );
}

/// A guest's review: an assistant message tagged `diff_review`, written by `by`.
fn guest_review(text: &str, by: ProviderId) -> Message {
    let mut m = msg(
        Role::Assistant,
        text,
        Some((xade_runtime::DIFF_REVIEW_TOOL, "")),
        None,
    );
    m.tool_name = Some(xade_runtime::DIFF_REVIEW_TOOL.into());
    m.tool_use_id = None;
    m.provider_id = Some(by);
    m
}

/// (text, rect) of every text drawn over a few frames of the transcript.
fn drawn_texts(v: &mut SessionVm) -> Vec<(String, egui::Rect)> {
    fn collect(s: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match s {
            egui::Shape::Text(t) => out.push((
                t.galley.text().to_string(),
                egui::Rect::from_min_size(t.pos, t.galley.size()),
            )),
            egui::Shape::Vec(v) => v.iter().for_each(|c| collect(c, out)),
            _ => {}
        }
    }
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let mut cache = CommonMarkCache::default();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(600.0, 800.0),
        )),
        ..Default::default()
    };
    let mut shapes = Vec::new();
    for _ in 0..3 {
        let out = ctx.run_ui(input.clone(), |ui| {
            show(
                ui,
                v,
                &mut cache,
                &Default::default(),
                &[],
                None,
                OffsetDateTime::UNIX_EPOCH,
                false,
            );
        });
        shapes.clear();
        out.shapes
            .iter()
            .for_each(|c| collect(&c.shape, &mut shapes));
        out.drop_without_applying_deltas();
    }
    shapes
}

#[test]
fn a_guest_review_is_named_and_tagged_and_the_turns_changes_card_stays_above_it() {
    let reply = msg(Role::Assistant, "the model's reply", None, None);
    let mut v = vm(vec![
        msg(Role::User, "add it", None, None),
        reply.clone(),
        guest_review("Bug at a.rs:3.", ProviderId::Antigravity),
    ]);
    // Not among the providers a review can be asked of now, but still named.
    v.provider_names = vec![(ProviderId::Antigravity, "Agy")];
    v.turn_files.insert(
        reply.id,
        crate::chat::turn_files::TurnChanges {
            files: vec![crate::chat::turn_files::TurnFile {
                path: "/tmp/a.rs".into(),
                added: 1,
                removed: 0,
                old: String::new(),
                new: "x\n".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
    );
    let shapes = drawn_texts(&mut v);
    let find = |needle: &str| {
        shapes
            .iter()
            .find(|(t, _)| t.contains(needle))
            .unwrap_or_else(|| panic!("{needle} not drawn: {shapes:?}"))
            .1
    };
    let badge = find(crate::i18n::EN.chat.review_badge);
    let name = find("Agy");
    let card = find("1 file");
    let body = find("Bug at a.rs:3.");
    assert!(name.top() < body.top() && badge.top() < body.top());
    assert!(
        card.top() < name.top(),
        "the card ends the turn, above the review"
    );
    assert_eq!(shapes.iter().filter(|(t, _)| *t == "1 file").count(), 1);
}

#[test]
fn a_provider_change_is_marked_above_the_first_message_after_it() {
    let by = |provider, role, text: &str| {
        let mut m = msg(role, text, None, None);
        m.provider_id = provider;
        m
    };
    let codex = Some(ProviderId::Codex);
    let messages = vec![
        by(codex, Role::User, "one"),
        by(codex, Role::Assistant, "first"),
        // An aside by a third provider is not a change.
        guest_review("Bug at a.rs:3.", ProviderId::Antigravity),
        by(None, Role::User, "two"),
        by(None, Role::Assistant, "second"),
    ];
    assert_eq!(
        provider_changes(&messages, ProviderId::Claude),
        [(3, (ProviderId::Codex, ProviderId::Claude))]
    );
    let mut v = vm(messages);
    v.provider_names = vec![(ProviderId::Codex, "Codex"), (ProviderId::Claude, "Claude")];
    let shapes = drawn_texts(&mut v);
    let top = |needle: &str| shapes.iter().find(|(t, _)| t == needle).unwrap().1.top();
    let line = top("Codex \u{2192} Claude");
    assert!(top("first") < line && line < top("two"), "{shapes:?}");

    // A team's member never changes provider.
    v.session.multi_session_id = Some(xade_core::MultiSessionId::new());
    assert!(!drawn_texts(&mut v)
        .iter()
        .any(|(t, _)| t.contains('\u{2192}')));
}

#[test]
fn a_review_shows_what_it_spent_only_when_it_is_known() {
    let spent = xade_runtime::ReviewUsage {
        input_tokens: 1_000,
        output_tokens: 300,
        cache_read_tokens: 11_100,
    };
    let mut with = guest_review("Bug at a.rs:3.", ProviderId::Antigravity);
    with.tool_payload_json = Some(serde_json::to_string(&spent).unwrap());
    let mut v = vm(vec![with]);
    let shown: Vec<String> = drawn_texts(&mut v).into_iter().map(|(t, _)| t).collect();
    assert!(
        shown.iter().any(|t| t == "12.4k tokens"),
        "the total is shown: {shown:?}"
    );

    // No usage, an unreadable payload and an all-zero one show nothing.
    for payload in [
        None,
        Some("not json".to_string()),
        Some(r#"{"input_tokens":0,"output_tokens":0,"cache_read_tokens":0}"#.to_string()),
    ] {
        let mut without = guest_review("Bug at a.rs:3.", ProviderId::Antigravity);
        without.tool_payload_json = payload.clone();
        let shown: Vec<String> = drawn_texts(&mut vm(vec![without]))
            .into_iter()
            .map(|(t, _)| t)
            .collect();
        assert!(
            shown.iter().all(|t| !t.contains("tokens")),
            "{payload:?}: {shown:?}"
        );
        assert!(shown.iter().any(|t| t.contains("Bug at a.rs:3.")));
    }
}

#[test]
fn a_suggested_prompt_shows_below_its_review_only_when_it_has_one() {
    let t = &crate::i18n::t().chat;
    let texts = |payload: Option<&str>| -> Vec<String> {
        let mut review = guest_review("Bug at a.rs:3.", ProviderId::Antigravity);
        review.tool_payload_json = payload.map(String::from);
        drawn_texts(&mut vm(vec![review]))
            .into_iter()
            .map(|(t, _)| t)
            .collect()
    };
    let with = texts(Some(r#"{"suggested_prompt":"Fix a.rs line 3."}"#));
    for want in [
        t.suggested_prompt_title,
        "Fix a.rs line 3.",
        t.suggested_prompt_use,
    ] {
        assert!(with.iter().any(|s| s == want), "{want}: {with:?}");
    }
    // The review text is still there, above it, and the order is review, then the block.
    assert!(with.iter().any(|s| s.contains("Bug at a.rs:3.")));
    // Tokens alone, a blank prompt and unreadable payloads leave the block out.
    for payload in [
        None,
        Some(r#"{"input_tokens":5}"#),
        Some(r#"{"suggested_prompt":" "}"#),
        Some("not json"),
    ] {
        let shown = texts(payload);
        assert!(
            shown
                .iter()
                .all(|s| s != t.suggested_prompt_title && s != t.suggested_prompt_use),
            "{payload:?}: {shown:?}"
        );
    }
}

#[test]
fn a_review_is_offered_only_once_the_session_changed_a_file() {
    use crate::windows::session::review_blocker;
    let t = &crate::i18n::t().windows;
    let targets = [ProviderId::Codex];
    let blocker = |v: &SessionVm| review_blocker(v, &targets);

    // Nothing yet, or only reads and talk: nothing to review.
    let mut v = vm(vec![msg(Role::User, "hi", None, None)]);
    assert_eq!(blocker(&v), Some(t.session_review_no_changes));
    v.messages
        .push(msg(Role::ToolCall, "", Some(("Read", "t1")), Some("{}")));
    assert_eq!(blocker(&v), Some(t.session_review_no_changes));

    // A code-change call opens it.
    v.messages
        .push(msg(Role::ToolCall, "", Some(("Edit", "t2")), Some("{}")));
    assert_eq!(blocker(&v), None);

    // So does a turn whose working tree differs after it (a Bash edit has no such call).
    let mut v = vm(vec![msg(Role::User, "hi", None, None)]);
    let empty = crate::chat::turn_files::TurnChanges::default();
    v.turn_files.insert(uuid::Uuid::new_v4(), empty);
    assert_eq!(blocker(&v), Some(t.session_review_no_changes), "no files");
    v.turn_files.insert(
        uuid::Uuid::new_v4(),
        crate::chat::turn_files::TurnChanges {
            files: vec![crate::chat::turn_files::TurnFile {
                path: "a.rs".into(),
                added: 1,
                removed: 0,
                old: String::new(),
                new: "x".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
    );
    assert_eq!(blocker(&v), None);

    // A running review and a missing provider still come first.
    v.review_running = Some(ProviderId::Codex);
    assert_eq!(blocker(&v), Some(t.session_review_tip));
    v.review_running = None;
    assert_eq!(review_blocker(&v, &[]), Some(t.session_review_no_provider));
}

#[test]
fn a_review_is_not_the_models_last_reply_and_does_not_split_the_turn() {
    let review = guest_review("r", ProviderId::Codex);
    assert!(is_diff_review(&review));
    assert!(!is_diff_review(&msg(Role::Assistant, "r", None, None)));
    let mut tool = review.clone();
    tool.role = Role::ToolCall;
    assert!(!is_diff_review(&tool));
    let mut cache = TranscriptCache::default();
    let messages = vec![
        msg(Role::User, "u", None, None),
        msg(Role::Assistant, "a", None, None),
        review,
    ];
    cache.sync(&messages);
    assert_eq!(cache.last_reply, Some(1));
}

/// A changed turn with shell calls `(command, output, is_error)` and a final checks fence.
fn checks_turn(report: &str, observed: &[(&str, &str, bool)]) -> Vec<Message> {
    let mut messages = edited_turn("go", "/tmp/a.rs", "e1", "");
    let tail = messages.len() - 1;
    for (i, (command, output, err)) in observed.iter().enumerate() {
        let id = format!("c{i}");
        let payload = serde_json::json!({"command": command}).to_string();
        let call = msg(Role::ToolCall, "", Some(("Bash", &id)), Some(&payload));
        let mut result = msg(Role::ToolResult, output, Some(("Bash", &id)), None);
        result.is_error = *err;
        messages.insert(tail + i * 2, call);
        messages.insert(tail + i * 2 + 1, result);
    }
    let last = messages.last_mut().unwrap();
    last.content_text = format!("done\n\n```checks\n{report}\n```");
    messages
}

/// An Antigravity turn whose `run_command` is still running when the user interjects, with the
/// real command from the backgrounded check run; returns the messages and the assistant index.
fn antigravity_steered_turn(delivery: Option<&str>, exit_code: i64) -> (Vec<Message>, usize) {
    let command = r#"PATH="$HOME/.cargo/bin:$PATH" cargo fmt --check && PATH="$HOME/.cargo/bin:$PATH" cargo clippy -j 2 -p xade --lib --tests -- -D warnings && PATH="$HOME/.cargo/bin:$PATH" cargo test -j 2 -p xade --lib -- chat::canvas::chromium:: chat::canvas::memory::"#;
    let edit = serde_json::json!({"Path":"/tmp/a.rs","Target":"a","Replacement":"b"}).to_string();
    let edit_result =
        r#"{"content":[{"type":"diff","path":"/tmp/a.rs","oldText":"a","newText":"b"}]}"#;
    let run = serde_json::json!({
        "CommandLine": command,
        "WaitMsBeforeAsync": 10000,
        "toolSummary": "Check fmt, clippy, and canvas unit tests",
    })
    .to_string();
    let run_text = format!("Command exited with code {exit_code}.");
    let result = serde_json::json!({
        "content": [{"type": "text", "text": run_text}],
        "exit_code": exit_code,
    })
    .to_string();
    let mut steer = msg(Role::User, "this was building in macos", None, None);
    steer.tool_name = delivery.map(str::to_string);
    let mut run_result = msg(
        Role::ToolResult,
        &run_text,
        Some(("run_command", "run-1")),
        Some(&result),
    );
    run_result.is_error = exit_code != 0;
    let report = "pass | fmt | Formatting | cargo fmt --check\n\
        pass | clippy | Clippy clean | cargo clippy -j 2 -p xade --lib --tests -- -D warnings\n\
        pass | canvas tests | Canvas tests | cargo test -j 2 -p xade --lib -- chat::canvas::chromium:: chat::canvas::memory::";
    let reply = format!("done\n\n```checks\n{report}\n```");
    let messages = vec![
        msg(Role::User, "go", None, None),
        msg(
            Role::ToolCall,
            "",
            Some(("edit_file", "edit-1")),
            Some(&edit),
        ),
        msg(
            Role::ToolResult,
            "ok",
            Some(("edit_file", "edit-1")),
            Some(edit_result),
        ),
        msg(
            Role::ToolCall,
            "",
            Some(("run_command", "run-1")),
            Some(&run),
        ),
        msg(Role::Assistant, "Gated the Linux-only helpers.", None, None),
        steer,
        msg(
            Role::ToolCall,
            "",
            Some(("manage_task", "task-1")),
            Some(r#"{"Action":"status","TaskId":"task-194"}"#),
        ),
        msg(
            Role::ToolResult,
            "",
            Some(("manage_task", "task-1")),
            Some("{}"),
        ),
        run_result,
        msg(Role::Assistant, &reply, None, None),
    ];
    (messages, 4)
}

#[test]
fn antigravity_steered_interjection_keeps_backgrounded_checks_in_one_turn() {
    use egui_kittest::kittest::Queryable;
    let (messages, assistant_at) = antigravity_steered_turn(Some("steered"), 0);
    let mut changes = crate::chat::changes_summary::ChangesCache::default();
    let mut cards = crate::chat::result_card::ResultCardCache::default();
    let turn_files = Default::default();
    let media = MediaCache::default();
    let plans = TurnPlans::new(
        &messages,
        false,
        std::path::Path::new("/tmp"),
        ProviderId::Antigravity,
        &[],
        &media,
        &mut TurnCaches {
            changes: &mut changes,
            result_cards: &mut cards,
            turn_files: &turn_files,
            turn_checks: &Default::default(),
            running: &Default::default(),
        },
    );
    let last = messages.len() - 1;
    assert_eq!(plans.cards().count(), 1);
    assert!(plans.ending_at(last).is_some(), "the card is at the end");
    assert_eq!(plans.of_message(assistant_at).unwrap().end, last);
    let mut v = vm(messages);
    v.session.provider_id = ProviderId::Antigravity;
    let h = card_harness(v);
    assert!(
        h.query_by_label("3 passed").is_some(),
        "fmt, clippy and the canvas tests passed"
    );
}

#[test]
fn antigravity_failed_backgrounded_checks_are_not_passed() {
    use egui_kittest::kittest::Queryable;
    let (messages, _) = antigravity_steered_turn(Some("steered"), 3);
    let mut v = vm(messages);
    v.session.provider_id = ProviderId::Antigravity;
    let h = card_harness(v);
    assert_eq!(h.query_all_by_label_contains(" passed").count(), 0);
    assert!(h.query_by_label("1 failed").is_some());
}

#[test]
fn a_queued_message_still_starts_a_new_turn() {
    let (messages, assistant_at) = antigravity_steered_turn(Some("queued"), 0);
    let mut changes = crate::chat::changes_summary::ChangesCache::default();
    let mut cards = crate::chat::result_card::ResultCardCache::default();
    let turn_files = Default::default();
    let media = MediaCache::default();
    let plans = TurnPlans::new(
        &messages,
        false,
        std::path::Path::new("/tmp"),
        ProviderId::Antigravity,
        &[],
        &media,
        &mut TurnCaches {
            changes: &mut changes,
            result_cards: &mut cards,
            turn_files: &turn_files,
            turn_checks: &Default::default(),
            running: &Default::default(),
        },
    );
    let last = messages.len() - 1;
    assert_eq!(plans.of_message(assistant_at).unwrap().end, assistant_at);
    assert_eq!(plans.of_message(last).unwrap().end, last);
}

#[test]
fn checks_badges_start_collapsed_expand_collapse_and_hide_marker_and_block() {
    use egui_kittest::kittest::Queryable;
    let h = card_harness(vm(checks_turn(
        "pass | uniquebadge | Unique check description | cargo test -p xade",
        &[("cargo test -p xade", "test result: ok. 0 failed", false)],
    )));
    // Only the card draws this check; the message hides the checks block.
    assert!(h.query_by_label("1 passed").is_some());
    assert!(h
        .query_by_label_contains("Unique check description")
        .is_none());
    let mut h = h;
    let t = &crate::i18n::EN.chat;
    h.get_by_label(t.result_show_checks_files).click();
    h.run_steps(2);
    assert!(h
        .query_by_label_contains("uniquebadge  Unique check description")
        .is_some());
    h.get_by_label(t.result_hide_checks_files).click();
    h.run_steps(2);
    assert!(h
        .query_by_label_contains("uniquebadge  Unique check description")
        .is_none());

    // Without files or a picture, a reply with text shows no card and no loose chips.
    let messages = vec![
        msg(Role::User, "go", None, None),
        msg(
            Role::Assistant,
            "done\n\n```checks\npass | standalone | Standalone check | cargo test -p xade\n```",
            None,
            None,
        ),
    ];
    let h = card_harness(vm(messages));
    assert!(h.query_by_label_contains("standalone").is_none());
    assert!(h.query_by_label(t.result_show_checks_files).is_none());
    assert!(h.query_by_label("No checks reported").is_none());

    // A reply that is only the checks block keeps its chips in the message.
    let messages = vec![
        msg(Role::User, "go", None, None),
        msg(
            Role::Assistant,
            "```checks\npass | standalone | Standalone check | cargo test -p xade\n```",
            None,
            None,
        ),
    ];
    let mut h = card_harness(vm(messages));
    assert!(h.query_by_label_contains("standalone").is_some());
    assert!(h.query_by_label_contains("Standalone check").is_none());
    h.get_by_label("standalone").click();
    h.run_steps(2);
    assert!(h
        .query_by_label_contains("standalone  Standalone check")
        .is_some());
    assert!(h.query_all_by_label_contains("Passed").next().is_some());
    assert!(h
        .query_all_by_label_contains("Reported by the model, not confirmed")
        .next()
        .is_some());
    h.get_by_label("standalone").click();
    h.run_steps(2);
    assert!(h
        .query_by_label_contains("standalone  Standalone check")
        .is_none());

    // A reply holding only its checks block after a check ran: the card shows it and
    // the message keeps no duplicate chips.
    let payload = serde_json::json!({ "command": "cargo test" }).to_string();
    let messages = vec![
        msg(Role::User, "go", None, None),
        msg(
            Role::ToolCall,
            "",
            Some(("Bash", "only-block")),
            Some(&payload),
        ),
        msg(
            Role::ToolResult,
            "test result: ok. 1 passed; 0 failed",
            Some(("Bash", "only-block")),
            None,
        ),
        msg(
            Role::Assistant,
            "```checks\npass | standalone | Standalone check | cargo test\n```",
            None,
            None,
        ),
    ];
    let rows = render(&mut vm(messages.clone()), Cards::Collapsed);
    assert_eq!(
        rows.iter()
            .filter(|row| row.allocated.height() > 0.0)
            .count(),
        3,
        "only the user message, tool group and card draw; the hidden reply leaves no gap"
    );
    let mut h = card_harness(vm(messages));
    assert!(h.query_by_label("1 passed").is_some());
    assert!(
        h.query_by_label_contains("standalone").is_none(),
        "no duplicate chips in the message"
    );
    h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
        .click();
    h.run_steps(2);
    assert_eq!(h.query_all_by_label_contains("Standalone check").count(), 1);

    // The view marker is never drawn in the message, with or without a card.
    let marker = vec![
        msg(Role::User, "show me", None, None),
        msg(Role::Assistant, "here\n\n```checks\nview\n```", None, None),
    ];
    let h = card_harness(vm(marker));
    assert!(h.query_by_label_contains("here").is_some());
    assert!(h.query_by_label_contains("view").is_none());
}

#[test]
fn checks_off_shows_a_clickable_grey_badge_and_no_switch_in_the_chat() {
    use egui_kittest::kittest::Queryable;
    let t = &crate::i18n::EN.chat;
    let make = || {
        let mut v = vm(checks_turn("off", &[]));
        v.session.checks_enabled = false;
        v
    };
    // Off marker hidden in the message; card shows the off badge.
    let mut h = card_harness(make());
    assert!(h.query_by_label("Checks off").is_some());
    assert!(h.query_by_label_contains("No checks reported").is_none());
    h.get_by_label("Checks off").click();
    h.run_steps(2);
    assert!(h.state().vm.run_checks, "clicking asks for a one-shot run");
    assert!(!h.state().vm.session.checks_enabled, "still off afterwards");

    // The checker's shield only shows the state: the composer holds the switch.
    let h = card_harness(make());
    assert!(h.query_by_label(t.checks_switch_off_tip).is_none());

    // Observed failures stay on the card red while checks are off; the off badge is hidden.
    let mut v = vm(checks_turn(
        "off",
        &[("cargo test", "test result: FAILED. 1 failed", false)],
    ));
    v.session.checks_enabled = false;
    let h = card_harness(v);
    assert!(h.query_all_by_label_contains("cargo test").next().is_some());
    assert!(h.query_by_label("Checks off").is_none());

    // Without a card, an off marker is hidden like view.
    let messages = vec![
        msg(Role::User, "go", None, None),
        msg(Role::Assistant, "done\n\n```checks\noff\n```", None, None),
    ];
    let h = card_harness(vm(messages));
    assert!(h.query_by_label_contains("done").is_some());
    assert!(h.query_by_label("off").is_none());
}

#[test]
fn checks_over_twenty_show_the_failure_and_the_cut_count() {
    use egui_kittest::kittest::Queryable;
    let mut report = String::new();
    for i in 0..499 {
        report.push_str(&format!("pass | p{i} | Pass {i} | cmd {i}\n"));
    }
    report.push_str("fail | broken | Broken | cargo test");
    let mut h = card_harness(vm(checks_turn(&report, &[])));
    assert!(h.query_by_label("1 failed").is_some());
    h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
        .click();
    h.run_steps(2);
    assert!(h.query_by_label("480 more checks not shown").is_some());
}

#[test]
fn checks_badges_order_failed_passed_grey_expand_all_and_drop_command_at_400px() {
    use egui_kittest::kittest::{NodeT as _, Queryable};
    let report = "pass | pgood | Pass description | ./alpha.sh\n\
        fail | fbad | Fail description | ./beta.sh\n\
        skip | ggrey | Grey description | later\n\
        pass | ptwo | Second pass | ./delta.sh\n\
        pass | pthree | Third pass | ./epsilon.sh";
    let observed = [
        ("./alpha.sh", "ok", false),
        ("./delta.sh", "ok", false),
        ("./epsilon.sh", "ok", false),
    ];
    let mut h = card_harness(vm(checks_turn(report, &observed)));
    let failed = h.get_by_label("1 failed").rect();
    let passed = h.get_by_label("3 passed").rect();
    let grey = h.get_by_label("1 not run").rect();
    assert!(
        failed.min.x < passed.min.x && passed.min.x < grey.min.x,
        "{failed:?} {passed:?} {grey:?}"
    );
    assert!(h.query_by_label_contains("Pass description").is_none());
    h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
        .click();
    h.run_steps(2);
    for desc in [
        "Pass description",
        "Fail description",
        "Grey description",
        "Second pass",
        "Third pass",
    ] {
        assert!(
            h.query_by_label_contains(&format!("  {desc}")).is_some(),
            "{desc}"
        );
    }
    assert!(h.query_by_label_contains("Show 1 more").is_none());

    // At 400 px the command is dropped; expanding still keeps it on hover (label absent).
    let mut narrow = card_harness(vm(checks_turn(report, &[])));
    narrow.set_size(egui::vec2(400.0, 900.0));
    narrow.run_steps(3);
    // Nothing was observed there: the four reported passes are not confirmed.
    assert!(narrow.query_by_label("1 failed").is_some());
    narrow
        .get_by_label(crate::i18n::EN.chat.result_show_checks_files)
        .click();
    narrow.run_steps(2);
    assert!(narrow
        .query_by_label_contains("fbad  Fail description")
        .is_some());
    assert!(narrow
        .query_all_by_label_contains("./beta.sh")
        .all(|node| node.accesskit_node().role() != egui::accesskit::Role::Label));
}

#[test]
fn checks_at_400px_show_a_plus_badge_when_badges_overflow() {
    use egui_kittest::kittest::{NodeT as _, Queryable};
    let report = "fail | failedone | F1 | ./one.sh\n\
        fail | failedtwo | F2 | ./two.sh\n\
        pass | passedone | P1 | ./three.sh\n\
        pass | passedtwo | P2 | ./four.sh\n\
        pass | passedthree | P3 | ./five.sh";
    let mut h = card_harness(vm(checks_turn(report, &[])));
    h.set_size(egui::vec2(400.0, 900.0));
    h.run_steps(3);
    let plus = h
        .query_all_by_label_contains("+")
        .filter_map(|node| node.accesskit_node().value())
        .find(|value| value.starts_with('+'));
    assert!(plus.is_some(), "a +N badge replaces overflowing badges");
}

#[test]
fn expanded_checks_align_every_command_and_fit_at_760px() {
    use egui_kittest::kittest::{NodeT as _, Queryable};
    let report = "pass | alpha | First check | npm run e2e\n\
        fail | beta | Second check | cargo fmt --check\n\
        skip | gamma | Third check | later\n\
        pass | delta | Fourth check | cargo test -p xade --lib chat::conversation::tests::an_extremely_long_command_name";
    let mut h = card_harness(vm(checks_turn(report, &[])));
    h.set_size(egui::vec2(760.0, 900.0));
    h.run_steps(3);
    h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
        .click();
    h.run_steps(2);
    let labels: Vec<(String, egui::Rect)> = h
        .query_all_by_role(egui::accesskit::Role::Label)
        .filter_map(|node| {
            let text = node.accesskit_node().value()?;
            Some((text, node.rect()))
        })
        .collect();
    let commands = [
        "npm run e2e",
        "cargo fmt --check",
        "later",
        "cargo test -p xade",
    ];
    let mut rights = Vec::new();
    for command in commands {
        let (text, rect) = labels
            .iter()
            .find(|(text, _)| text.starts_with(command))
            .unwrap_or_else(|| panic!("no command label for {command}: {labels:?}"));
        assert!(text.starts_with(command));
        rights.push(rect.max.x);
    }
    let first = rights[0];
    assert!(
        rights.iter().all(|right| (right - first).abs() < 1.0),
        "commands do not share a right edge: {rights:?}"
    );
    assert!(
        rights.iter().all(|right| *right <= 760.0),
        "a command runs past the width: {rights:?}"
    );
    let shape_max = h
        .output()
        .shapes
        .iter()
        .map(|shape| shape.shape.visual_bounding_rect().max.x)
        .fold(0.0_f32, f32::max);
    assert!(
        shape_max <= 760.5,
        "painted content runs past the width: {shape_max}"
    );
}

#[test]
fn ordinary_commands_without_a_report_show_no_checks_reported() {
    use egui_kittest::kittest::Queryable;
    let mut messages = edited_turn("go", "/tmp/a.rs", "e1", "done");
    let tail = messages.len() - 1;
    let calls = [
        ("ls", "src", false),
        ("git status", "clean", false),
        ("rg missing src", "", true),
    ];
    for (i, (command, output, err)) in calls.iter().enumerate() {
        let id = format!("o{i}");
        let payload = serde_json::json!({"command": command}).to_string();
        let call = msg(Role::ToolCall, "", Some(("Bash", &id)), Some(&payload));
        let mut result = msg(Role::ToolResult, output, Some(("Bash", &id)), None);
        result.is_error = *err;
        messages.insert(tail + i * 2, call);
        messages.insert(tail + i * 2 + 1, result);
    }
    let h = card_harness(vm(messages));
    assert!(h.query_by_label("No checks reported").is_some());
}

#[test]
fn checks_without_a_report_show_observed_command_badge_or_no_checks_reported() {
    use egui_kittest::kittest::Queryable;
    let mut messages = edited_turn("go", "/tmp/a.rs", "e1", "done");
    let tail = messages.len() - 1;
    let call = msg(
        Role::ToolCall,
        "",
        Some(("Bash", "b1")),
        Some(r#"{"command":"cargo test --manifest-path foo/Cargo.toml"}"#),
    );
    let result = msg(
        Role::ToolResult,
        "test result: ok. 0 failed",
        Some(("Bash", "b1")),
        None,
    );
    messages.insert(tail, call);
    messages.insert(tail + 1, result);
    let mut h = card_harness(vm(messages));
    // The check is named by the short command, not a generic "Tests".
    assert!(h.query_by_label("1 passed").is_some());
    assert!(h.query_by_label("Tests").is_none());
    assert!(h.query_by_label("No checks reported").is_none());
    h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
        .click();
    h.run_steps(2);
    assert!(h.query_by_label_contains("Passed  cargo test").is_some());

    let no_checks = card_harness(vm(edited_turn("go", "/tmp/a.rs", "e1", "done")));
    assert!(no_checks.query_by_label("No checks reported").is_some());
}

#[test]
fn docs_only_turns_get_a_row_or_full_card_when_checks_ran() {
    use egui_kittest::kittest::Queryable;
    let messages = edited_turn(
        "write docs",
        "/tmp/README.md",
        "e1",
        "done\n\n```checks\npass | linter | Style clean | cargo fmt --check\n```",
    );
    let mut h = card_harness(vm(messages));
    let t = &crate::i18n::EN.chat;
    assert!(h.query_by_label("1 file").is_some());
    assert_eq!(
        h.query_all_by_label("1 not confirmed").count(),
        1,
        "only in the row"
    );
    assert!(h.query_by_label(t.checks_switch_on_tip).is_none());
    h.get_by_label(t.result_show_checks_files).click();
    h.run_steps(2);
    assert!(h.query_by_label_contains("Style clean").is_some());

    // Once the check actually ran, a docs-only turn gets the full card.
    let mut messages = edited_turn(
        "write docs",
        "/tmp/README.md",
        "e1",
        "done\n\n```checks\npass | linter | Style clean | cargo fmt --check\n```",
    );
    let tail = messages.len() - 1;
    let call = msg(
        Role::ToolCall,
        "",
        Some(("Bash", "docs-fmt")),
        Some(r#"{"command":"cargo fmt --check"}"#),
    );
    let result = msg(Role::ToolResult, "ok", Some(("Bash", "docs-fmt")), None);
    messages.insert(tail, result);
    messages.insert(tail, call);
    let mut h = card_harness(vm(messages));
    assert!(h.query_by_label("1 passed").is_some());
    assert!(h.query_by_label(t.checks_switch_on_tip).is_none());
    h.get_by_label(t.result_show_checks_files).click();
    h.run_steps(2);
    assert!(h.query_by_label_contains("Style clean").is_some());

    // Without a report it only lists its files.
    let h = card_harness(vm(edited_turn("docs", "/tmp/README.md", "e1", "done")));
    assert!(h.query_by_label("1 file changed").is_some());
    assert!(h.query_by_label_contains("No checks reported").is_none());

    // A config file counts as code and gets the full card.
    let h = card_harness(vm(edited_turn("config", "/tmp/Cargo.toml", "e1", "done")));
    assert!(h.query_by_label_contains("No checks reported").is_some());

    // Code plus docs still gets the full card.
    let messages = edited_turn("both", "/tmp/a.rs", "e1", "done");
    let anchor = messages.last().unwrap().id;
    let mut v = vm(messages);
    v.turn_files.insert(
        anchor,
        crate::chat::turn_files::TurnChanges {
            files: vec![turn_file("a.rs"), turn_file("README.md")],
            ..Default::default()
        },
    );
    let h = card_harness(v);
    assert!(h.query_by_label("2 files").is_some());
    assert_eq!(h.get_all_by_label("No checks reported").count(), 1);

    // A later docs-only turn leaves the latest code card anchored on the code turn.
    let mut messages = edited_turn("code", "/tmp/a.rs", "e1", "done");
    let code_anchor = messages.last().unwrap().id;
    let docs = edited_turn("docs", "/tmp/README.md", "e2", "done");
    let docs_anchor = docs.last().unwrap().id;
    messages.extend(docs);
    let mut v = vm(messages);
    v.turn_files.insert(
        code_anchor,
        crate::chat::turn_files::TurnChanges {
            files: vec![turn_file("a.rs")],
            ..Default::default()
        },
    );
    v.turn_files.insert(
        docs_anchor,
        crate::chat::turn_files::TurnChanges {
            files: vec![turn_file("README.md"), turn_file("docs/guide.md")],
            ..Default::default()
        },
    );
    let h = card_harness(v);
    assert_eq!(h.get_all_by_label("No checks reported").count(), 1);
    assert!(h.query_by_label("1 file").is_some());
    assert!(h.query_by_label_contains("2 files changed").is_some());

    // No changes at all: neither a card nor a files row.
    let h = card_harness(vm(vec![
        msg(Role::User, "hi", None, None),
        msg(Role::Assistant, "done", None, None),
    ]));
    assert!(h.query_by_label_contains("No checks reported").is_none());
    assert!(h.query_by_label_contains("files changed").is_none());
}

#[test]
fn picture_only_cards_cover_images_svgs_pairs_docs_and_canvas_only() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("xade-pic-card-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let shot = dir.join("shot.png");
    let other = dir.join("other.png");
    let before = dir.join("before.png");
    let after = dir.join("after.png");
    for path in [&shot, &other, &before, &after] {
        image::RgbaImage::new(400, 200).save(path).unwrap();
    }

    // Image only: picture card, no checks/files/review/actions, image not drawn twice.
    let messages = vec![
        msg(Role::User, "show me", None, None),
        msg(
            Role::Assistant,
            &format!("![shot]({})", shot.display()),
            None,
            None,
        ),
    ];
    let mut h = card_harness(vm(messages));
    load_card_media(&mut h);
    for label in ["Zoom", crate::i18n::EN.chat.point_and_fix, "Open in window"] {
        assert!(h.query_by_label(label).is_some(), "{label}");
    }
    for absent in ["Looks good", "Fix something", "No checks reported"] {
        assert!(h.query_by_label(absent).is_none(), "{absent}");
    }
    assert_eq!(
        h.get_all_by_label("shot").count(),
        1,
        "picture not drawn twice"
    );
    h.set_size(egui::vec2(400.0, 900.0));
    h.run_steps(3);
    for label in ["Zoom", crate::i18n::EN.chat.point_and_fix, "Open in window"] {
        let rect = h.get_by_label(label).rect();
        assert!(
            rect.min.x >= 0.0 && rect.max.x <= 400.0,
            "picture-only button fits at 400 px: {rect:?}"
        );
    }

    // Only the picture the card shows is hidden; earlier pictures stay inline.
    let messages = vec![
        msg(Role::User, "show me two", None, None),
        msg(
            Role::Assistant,
            &format!(
                "![other]({})\n\n![shot]({})",
                other.display(),
                shot.display()
            ),
            None,
            None,
        ),
    ];
    let mut h = card_harness(vm(messages));
    load_card_media(&mut h);
    assert_eq!(h.get_all_by_label("shot").count(), 1);
    assert!(
        h.get_all_by_label("other").count() >= 1,
        "other stays inline"
    );

    // SVG only: allowed for the picture card (the full card still rejects SVGs).
    let svg = "```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"320\" height=\"160\"><rect width=\"320\" height=\"160\" fill=\"red\"/></svg>\n```";
    let messages = vec![
        msg(Role::User, "draw", None, None),
        msg(Role::Assistant, svg, None, None),
    ];
    let mut h = card_harness(vm(messages));
    load_card_media(&mut h);
    assert!(h.query_by_label("Zoom").is_some());
    assert!(h
        .query_by_label(crate::i18n::EN.chat.point_and_fix)
        .is_some());
    assert!(h.query_by_label("Open in window").is_some());
    assert!(h.query_by_label_contains("No checks reported").is_none());
    assert_eq!(h.get_all_by_label("SVG").count(), 1, "SVG drawn once");

    // Before/After pair.
    let messages = vec![
        msg(Role::User, "show me before and after", None, None),
        msg(
            Role::Assistant,
            &format!(
                "![Before fix]({})\n\n![After fix]({})",
                before.display(),
                after.display()
            ),
            None,
            None,
        ),
    ];
    let mut h = card_harness(vm(messages));
    load_card_media(&mut h);
    for label in [
        crate::i18n::EN.chat.result_before,
        crate::i18n::EN.chat.result_after,
        "Zoom",
        crate::i18n::EN.chat.point_and_fix,
        "Open in window",
    ] {
        assert!(h.query_by_label(label).is_some(), "{label}");
    }

    // Canvas only: no result card.
    let h = card_harness(vm(vec![
        msg(Role::User, "interactive", None, None),
        msg(
            Role::Assistant,
            "```canvas Demo\n<p>hi</p>\n```",
            None,
            None,
        ),
    ]));
    assert!(h.query_by_label("Zoom").is_none());
    assert!(h.query_by_label_contains("No checks reported").is_none());

    // Code plus picture: always the full card.
    let mut h = card_harness(vm(edited_turn(
        "fix",
        "/tmp/a.rs",
        "e1",
        &format!("done\n\n![shot]({})", shot.display()),
    )));
    load_card_media(&mut h);
    assert!(h.query_by_label_contains("No checks reported").is_some());
    assert!(h.query_by_label("Looks good").is_none());
    assert!(h.query_by_label("Fix something").is_none());
    assert!(h.query_by_label("Zoom").is_some());

    // Docs only plus picture: picture card with the small files row below, never a review icon.
    let mut v = vm(edited_turn(
        "docs",
        "/tmp/README.md",
        "e1",
        &format!("done\n\n![shot]({})", shot.display()),
    ));
    v.reviewers = vec![(ProviderId::Codex, "Codex")];
    let mut h = card_harness(v);
    load_card_media(&mut h);
    assert!(h.query_by_label("Zoom").is_some());
    assert!(h.query_by_label_contains("1 file changed").is_some());
    assert!(h.query_by_label_contains("No checks reported").is_none());
    assert!(h.query_by_label("Review with another model").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_reported_turn_keeps_its_checks_in_a_row_without_known_files_or_once_older() {
    use egui_kittest::kittest::Queryable;
    let report = "done\n\n```checks\npass | linter | Style clean | cargo fmt --check\n```";
    let t = &crate::i18n::EN.chat;

    // Reopened session: the working-tree list is gone and no edit tool named the files, so there
    // is no card and no loose chips.
    let h = card_harness(vm(vec![
        msg(Role::User, "fix it", None, None),
        msg(
            Role::Assistant,
            "done\n\n```checks\npass | linter | Style clean | cargo fmt --check\n```",
            None,
            None,
        ),
    ]));
    assert_eq!(h.query_all_by_label("1 not confirmed").count(), 0);
    assert!(h.query_by_label(t.result_show_checks_files).is_none());
    assert!(h.query_by_label("0 files").is_none());
    assert!(h.query_by_label("+0").is_none());

    // An older code turn keeps its report in its own row.
    let mut messages = edited_turn("first", "/tmp/a.rs", "e1", report);
    messages.extend(edited_turn("second", "/tmp/b.rs", "e2", "done"));
    let h = card_harness(vm(messages));
    assert_eq!(h.query_all_by_label("1 not confirmed").count(), 1);
    assert_eq!(h.get_all_by_label("1 file").count(), 2);
    assert!(h.query_by_label(t.checks_switch_on_tip).is_none());
}

/// The no-ghost-card table in a chat: every case has its card exactly when files or a ready
/// picture exist, with no loose chips and no "0 files".
#[test]
fn no_ghost_cards_case_table_in_chat() {
    use crate::chat::conversation::card_cases::{
        self, Expect, GroupCase, Picture, CHECK_LABEL, CHECK_NAME,
    };
    use egui_kittest::kittest::Queryable;
    let pictures = card_cases::Pictures::new();
    let t = &crate::i18n::EN.chat;
    for case in card_cases::CASES {
        let mut v = vm(card_cases::messages(case, &pictures));
        if case.antigravity {
            v.session.provider_id = ProviderId::Antigravity;
        }
        card_cases::apply_shared(case, &mut v);
        let mut h = card_harness_with(v, card_cases::workspace_last_edit(case));
        if card_cases::loads_media(case) {
            load_card_media(&mut h);
        }
        let count = |label: &str| h.query_all_by_label(label).count();
        let has = |label: &str| count(label) > 0;
        let count_has = |needle: &str| h.query_all_by_label_contains(needle).count();
        let context = case.name;
        assert!(!has("0 files"), "{context}: no 0 files");
        assert!(!has("0 files changed"), "{context}: no 0 files changed");
        let show_checks = count(t.result_show_checks_files);
        let show_files = count(t.result_show_files);
        let switches = count(t.checks_switch_on_tip) + count(t.checks_switch_off_tip);
        assert_eq!(switches, 0, "{context}: no checks switch in the chat");
        let card_picture = has(t.rich_canvas_open_window);
        let error = count_has("Could not load image") > 0;
        let loading = has(t.rich_loading_image);
        match case.expect {
            Expect::Full {
                picture,
                checks,
                off,
            } => {
                assert_eq!(show_checks, 1, "{context}: full card arrow");
                assert_eq!(show_files, 0, "{context}: no files-only arrow");
                assert_eq!(count("1 file"), 1, "{context}: files row");
                assert_eq!(card_picture, picture, "{context}: card picture={picture}");
                if case.picture == Picture::Tiny {
                    assert!(has("tiny shot"), "{context}: tiny picture stays in message");
                    assert!(!has("ready shot"), "{context}: no big picture");
                } else {
                    assert_eq!(
                        count_has("ready shot") > 0,
                        picture,
                        "{context}: picture drawn={picture}"
                    );
                }
                if case.group != GroupCase::None {
                    assert!(!has("No checks reported"), "{context}: report present");
                    match case.group {
                        GroupCase::SixPassed => {
                            assert!(has("6 passed"), "{context}: passed count")
                        }
                        GroupCase::OneFailedFivePassed => {
                            assert!(has("1 failed"), "{context}: failed count");
                            assert!(has("5 passed"), "{context}: passed count");
                        }
                        GroupCase::SixOutOfDate => {
                            assert!(has("6 out of date"), "{context}: stale count")
                        }
                        GroupCase::ThreePassed => {
                            assert!(has("3 passed"), "{context}: passed count")
                        }
                        GroupCase::FiveFailed => {
                            assert!(has("5 failed"), "{context}: failed count")
                        }
                        GroupCase::None => {}
                    }
                } else if off {
                    assert!(has("Checks off"), "{context}: checks off item");
                    assert!(!has("No checks reported"), "{context}: no checks none");
                    assert_eq!(count_has(CHECK_NAME), 0, "{context}: checks off hides rows");
                } else if checks {
                    assert_eq!(count_has(CHECK_LABEL), 1, "{context}: card check row");
                    assert!(!has("No checks reported"), "{context}: report present");
                } else {
                    assert!(has("No checks reported"), "{context}: no report row");
                    assert_eq!(count_has(CHECK_NAME), 0, "{context}: no check rows");
                }
                assert_eq!(
                    error,
                    case.picture == Picture::Failed,
                    "{context}: failed picture stays in the message"
                );
                assert!(!loading, "{context}: card hides its loading picture");
            }
            Expect::DocsRow => {
                assert_eq!(show_checks, 1, "{context}: thin row arrow");
                assert_eq!(show_files, 0, "{context}: no files-only arrow");
                assert_eq!(count("1 file"), 1, "{context}: thin row files count");
                assert_eq!(count_has(CHECK_LABEL), 1, "{context}: thin row check");
                assert!(!card_picture, "{context}: no picture");
                assert!(!has("No checks reported"), "{context}: report present");
            }
            Expect::FilesRow => {
                assert_eq!(show_files, 1, "{context}: files row arrow");
                assert_eq!(show_checks, 0, "{context}: files row is not a checks row");
                assert!(has("1 file changed"), "{context}: files row title");
                assert_eq!(count_has(CHECK_NAME), 0, "{context}: no checks");
                assert!(!card_picture, "{context}: no picture");
                assert!(!has("No checks reported"), "{context}: no checks row");
            }
            Expect::Nothing => {
                assert_eq!(show_checks + show_files, 0, "{context}: no card");
                assert!(!has("1 file"), "{context}: no files label");
                assert!(!has("1 file changed"), "{context}: no files title");
                assert!(!has("2 files"), "{context}: no files title");
                assert!(!has("No checks reported"), "{context}: no card row");
                assert!(!card_picture, "{context}: no picture");
                assert_eq!(count_has(CHECK_NAME), 0, "{context}: no loose chips");
                assert_eq!(
                    error,
                    case.picture == Picture::Failed,
                    "{context}: failed picture stays in the message"
                );
                if case.picture == Picture::Tiny {
                    assert!(has("tiny shot"), "{context}: tiny picture stays in message");
                }
                if case.picture == Picture::Loading {
                    assert!(loading, "{context}: loading stays in the message");
                }
            }
            Expect::PictureOnly => {
                assert!(card_picture, "{context}: picture-only card picture");
                assert!(has("ready shot"), "{context}: picture-only image");
                assert_eq!(show_checks + show_files, 0, "{context}: no row");
                assert!(!has("1 file"), "{context}: no files label");
                assert!(!has("No checks reported"), "{context}: no checks row");
                assert!(!has("Checks off"), "{context}: no off item");
                assert_eq!(count_has(CHECK_NAME), 0, "{context}: checks hidden");
            }
            Expect::ChipsOnly => {
                assert_eq!(show_checks + show_files, 0, "{context}: no card");
                assert!(!has("No checks reported"), "{context}: no card row");
                assert_eq!(count_has(CHECK_LABEL), 0, "{context}: chips not in a card");
                assert!(
                    count_has(CHECK_NAME) >= 1,
                    "{context}: chips in the message"
                );
            }
            Expect::OlderReported => {
                assert_eq!(show_checks, 2, "{context}: thin row and full card arrows");
                assert_eq!(show_files, 0, "{context}: no files-only arrow");
                assert_eq!(count("1 file"), 2, "{context}: both rows list their file");
                assert_eq!(
                    count_has(CHECK_LABEL),
                    1,
                    "{context}: older row keeps its check"
                );
                assert!(has("No checks reported"), "{context}: newer full card");
                assert!(!card_picture, "{context}: no card picture");
                assert!(
                    has("ready shot"),
                    "{context}: older picture back in message"
                );
                assert!(
                    !has("1 file changed"),
                    "{context}: older reported row is a thin row"
                );
            }
            Expect::OlderFiles => {
                assert_eq!(show_checks, 1, "{context}: newer full card arrow");
                assert_eq!(show_files, 1, "{context}: older files row arrow");
                assert_eq!(count("1 file"), 1, "{context}: newer full card files");
                assert_eq!(count("1 file changed"), 1, "{context}: older files row");
                assert_eq!(count_has(CHECK_NAME), 0, "{context}: no checks");
                assert!(has("No checks reported"), "{context}: newer full card");
                assert!(!card_picture, "{context}: no card picture");
                assert!(
                    has("ready shot"),
                    "{context}: older picture back in message"
                );
            }
        }
        if case.shared_file {
            h.get_by_label(t.result_show_checks_files).click();
            h.run_steps(2);
            assert!(
                h.query_all_by_label("shared").count() > 0,
                "{context}: shared tag in the file row"
            );
            assert!(
                h.query_all_by_label("a.rs").count() > 0,
                "{context}: shared file row shown"
            );
        }
    }
}

#[test]
fn picture_turn_after_latest_code_turn_keeps_both_cards() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("xade-pic-after-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let shot = dir.join("shot.png");
    image::RgbaImage::new(400, 200).save(&shot).unwrap();
    let mut messages = edited_turn("fix code", "/tmp/a.rs", "e1", "done");
    messages.extend(vec![
        msg(Role::User, "show me", None, None),
        msg(
            Role::Assistant,
            &format!("![shot]({})", shot.display()),
            None,
            None,
        ),
    ]);
    let mut h = card_harness(vm(messages));
    load_card_media(&mut h);
    assert_eq!(h.get_all_by_label("No checks reported").count(), 1);
    assert_eq!(h.get_all_by_label("Zoom").count(), 1);
    assert!(h.query_by_label("Looks good").is_none());
    assert!(h.query_by_label("Fix something").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn view_marker_table_matches_the_card_rules_and_anchor() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("xade-view-card-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let shot = dir.join("shot.png");
    image::RgbaImage::new(400, 200).save(&shot).unwrap();

    // view + picture, no code changed -> picture only; marker hidden.
    let messages = vec![
        msg(Role::User, "visualize", None, None),
        msg(
            Role::Assistant,
            &format!("![shot]({})\n\n```checks\nview\n```", shot.display()),
            None,
            None,
        ),
    ];
    let mut h = card_harness(vm(messages));
    load_card_media(&mut h);
    assert!(h.query_by_label("Zoom").is_some());
    assert!(h.query_by_label_contains("No checks reported").is_none());
    assert!(h.query_by_label("view").is_none());

    // view + picture, code changed -> picture only with files row below.
    let mut h = card_harness(vm(edited_turn(
        "build it",
        "/tmp/a.rs",
        "e1",
        &format!(
            "done\n\n![shot]({})\n\n```checks\nview\n```",
            shot.display()
        ),
    )));
    load_card_media(&mut h);
    assert!(h.query_by_label("Zoom").is_some());
    assert!(h.query_by_label_contains("1 file changed").is_some());
    assert!(h.query_by_label_contains("No checks reported").is_none());

    // view + code changed, no picture -> full card.
    let h = card_harness(vm(edited_turn(
        "build it",
        "/tmp/a.rs",
        "e1",
        "done\n\n```checks\nview\n```",
    )));
    assert!(h.query_by_label_contains("No checks reported").is_some());
    assert!(h.query_by_label("view").is_none());

    // view + picture, code changed, Xade saw a check fail -> full card.
    let mut messages = edited_turn(
        "build it",
        "/tmp/a.rs",
        "e1",
        &format!(
            "done\n\n![shot]({})\n\n```checks\nview\n```",
            shot.display()
        ),
    );
    let tail = messages.len() - 1;
    let call = msg(
        Role::ToolCall,
        "",
        Some(("Bash", "b1")),
        Some(r#"{"command":"cargo test"}"#),
    );
    let result = msg(
        Role::ToolResult,
        "test result: FAILED. 1 failed",
        Some(("Bash", "b1")),
        None,
    );
    messages.insert(tail, call);
    messages.insert(tail + 1, result);
    let mut h = card_harness(vm(messages));
    load_card_media(&mut h);
    assert!(h.get_all_by_label("cargo test").count() >= 1);
    assert!(h.query_by_label("view").is_none());

    // view picture-only turn does not take the anchor from an earlier code card.
    let mut messages = edited_turn("fix code", "/tmp/a.rs", "e1", "done");
    messages.extend(edited_turn(
        "visualize",
        "/tmp/b.rs",
        "e2",
        &format!(
            "here\n\n![shot]({})\n\n```checks\nview\n```",
            shot.display()
        ),
    ));
    let mut h = card_harness(vm(messages));
    load_card_media(&mut h);
    assert_eq!(h.get_all_by_label("No checks reported").count(), 1);
    assert_eq!(h.get_all_by_label("Zoom").count(), 1);
    assert!(h.query_by_label_contains("No checks reported").is_some());

    // A failing ordinary command in a view turn is not a check failure: the card stays
    // picture-only.
    let mut messages = edited_turn(
        "build it",
        "/tmp/a.rs",
        "e1",
        &format!(
            "done\n\n![shot]({})\n\n```checks\nview\n```",
            shot.display()
        ),
    );
    let tail = messages.len() - 1;
    let call = msg(
        Role::ToolCall,
        "",
        Some(("Bash", "rg1")),
        Some(r#"{"command":"rg missing src"}"#),
    );
    let mut result = msg(Role::ToolResult, "", Some(("Bash", "rg1")), None);
    result.is_error = true;
    messages.insert(tail, call);
    messages.insert(tail + 1, result);
    let mut h = card_harness(vm(messages));
    load_card_media(&mut h);
    assert!(h.query_by_label("Zoom").is_some());
    assert!(h.query_by_label_contains("No checks reported").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_view_turn_with_a_fixed_failure_stays_picture_only() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("xade-view-fixed-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let shot = dir.join("shot.png");
    image::RgbaImage::new(400, 200).save(&shot).unwrap();
    let mut messages = edited_turn(
        "build it",
        "/tmp/a.rs",
        "e1",
        &format!(
            "done\n\n![shot]({})\n\n```checks\nview\n```",
            shot.display()
        ),
    );
    let tail = messages.len() - 1;
    let calls = [
        ("cargo test -p a", "test result: FAILED. 1 failed", false),
        ("cargo test", "test result: ok. 10 passed; 0 failed", false),
    ];
    for (i, (command, output, err)) in calls.iter().enumerate() {
        let id = format!("fx{i}");
        let payload = serde_json::json!({"command": command}).to_string();
        let call = msg(Role::ToolCall, "", Some(("Bash", &id)), Some(&payload));
        let mut result = msg(Role::ToolResult, output, Some(("Bash", &id)), None);
        result.is_error = *err;
        messages.insert(tail + i * 2, call);
        messages.insert(tail + i * 2 + 1, result);
    }
    let mut h = card_harness(vm(messages));
    load_card_media(&mut h);
    assert!(h.query_by_label("Zoom").is_some(), "picture-only card");
    assert!(h.query_by_label_contains("1 file changed").is_some());
    assert!(h.query_by_label_contains("No checks reported").is_none());
    assert!(h.query_by_label("cargo test").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_view_turn_with_an_unfixed_failure_gets_the_full_card() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("xade-view-unfixed-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let shot = dir.join("shot.png");
    image::RgbaImage::new(400, 200).save(&shot).unwrap();
    let mut messages = edited_turn(
        "build it",
        "/tmp/a.rs",
        "e1",
        &format!(
            "done\n\n![shot]({})\n\n```checks\nview\n```",
            shot.display()
        ),
    );
    let tail = messages.len() - 1;
    let call = msg(
        Role::ToolCall,
        "",
        Some(("Bash", "uf1")),
        Some(r#"{"command":"cargo test"}"#),
    );
    let result = msg(
        Role::ToolResult,
        "test result: FAILED. 1 failed",
        Some(("Bash", "uf1")),
        None,
    );
    messages.insert(tail, call);
    messages.insert(tail + 1, result);
    let mut h = card_harness(vm(messages));
    load_card_media(&mut h);
    assert!(h.get_all_by_label("cargo test").count() >= 1);
    assert!(h.query_by_label_contains("No checks reported").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_result_card_review_icon_states_follow_the_review() {
    use egui_kittest::kittest::{NodeT as _, Queryable};
    let changed = vec![turn_file("a.rs")];
    let make = |reviewers: Vec<(ProviderId, &'static str)>,
                running: Option<ProviderId>,
                review: Option<Message>,
                edited: Option<OffsetDateTime>,
                started: OffsetDateTime| {
        let mut messages = vec![
            msg(Role::User, "go", None, None),
            msg(Role::Assistant, "done", None, None),
        ];
        let anchor = messages[1].id;
        if let Some(review) = review {
            messages.push(review);
        }
        let mut v = vm(messages);
        v.turn_files.insert(
            anchor,
            crate::chat::turn_files::TurnChanges {
                files: changed.clone(),
                ..Default::default()
            },
        );
        v.reviewers = reviewers;
        v.review_running = running;
        v.provider_names = vec![(ProviderId::Codex, "Codex")];
        card_harness_at(
            v,
            edited.map(|at| xade_proof::LastEdit {
                files: Some(at),
                locks: None,
                tree: None,
            }),
            started,
        )
    };
    let epoch = OffsetDateTime::UNIX_EPOCH;

    let mut idle = make(vec![(ProviderId::Codex, "Codex")], None, None, None, epoch);
    assert!(idle.query_by_label("Review with another model").is_some());
    let review_button = idle.get_by_label("Review with another model");
    review_button.click();
    idle.run_steps(2);
    assert!(
        idle.query_by_label("Review with Codex").is_some(),
        "the review icon opens the provider menu"
    );
    idle.get_by_label("Review with Codex").click();
    idle.run_steps(2);
    assert_eq!(idle.state().vm.review_pick, Some(ProviderId::Codex));

    let no_reviewers = make(Vec::new(), None, None, None, epoch);
    assert!(no_reviewers
        .query_by_label("Review with another model")
        .is_none());

    let running = make(
        vec![(ProviderId::Codex, "Codex")],
        Some(ProviderId::Codex),
        None,
        None,
        epoch,
    );
    let running_icon = running.get_by_label("Codex is reviewing\u{2026}");
    assert!(running_icon.accesskit_node().is_disabled());
    assert!(running
        .query_by_label("Review with another model")
        .is_none());

    let review = guest_review("Bug at a.rs:3.", ProviderId::Codex);
    let review_at = review.created_at;
    let mut done = make(
        vec![(ProviderId::Codex, "Codex")],
        None,
        Some(review.clone()),
        None,
        epoch,
    );
    assert!(done.query_by_label("Reviewed by Codex").is_some());
    assert!(done.query_by_label("Review again").is_some());
    assert!(done.query_by_label("Review with another model").is_none());
    done.get_by_label("Reviewed by Codex").click();
    done.run_steps(1);
    assert_eq!(done.state().vm.scroll_to_message, Some(review.id));

    let stale = make(
        vec![(ProviderId::Codex, "Codex")],
        None,
        Some(review.clone()),
        Some(review_at + time::Duration::seconds(30)),
        epoch,
    );
    assert!(stale
        .query_by_label_contains("files changed since the review")
        .is_some());
    let restored = make(
        vec![(ProviderId::Codex, "Codex")],
        None,
        Some(review),
        None,
        review_at + time::Duration::seconds(30),
    );
    assert!(restored
        .query_by_label_contains("files changed since the review")
        .is_some());
}

#[test]
fn a_result_card_starts_with_files_collapsed_then_expands_to_show_more() {
    use egui_kittest::kittest::Queryable;
    let files = (1..=6).map(|i| turn_file(&format!("f{i}.rs"))).collect();
    let mut h = file_card_harness(files);
    let t = &crate::i18n::EN.chat;
    assert!(h.query_by_label("6 files").is_some());
    assert!(h.query_by_label_contains("+12").is_some());
    assert!(h.query_by_label_contains("\u{2212}6").is_some());
    for i in 1..=6 {
        assert!(h.query_by_label_contains(&format!("f{i}.rs")).is_none());
    }
    assert!(h.query_by_label_contains("Show 1 more").is_none());
    h.get_by_label(t.result_show_checks_files).click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("f5.rs").is_some());
    assert!(h.query_by_label_contains("f6.rs").is_none());
    h.get_by_label_contains("Show 1 more").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("f6.rs").is_some());
    assert!(h.query_by_label_contains("Show 1 more").is_none());
    h.get_by_label(t.result_hide_checks_files).click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("f5.rs").is_none());
    assert!(h.query_by_label_contains("f6.rs").is_none());
}

#[test]
fn a_result_card_shows_the_picture_with_zoom_and_point_and_fix() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("xade-card-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let shot = dir.join("shot.png");
    image::RgbaImage::new(400, 200).save(&shot).unwrap();
    let mut messages = edited_turn(
        "first",
        "/tmp/a.rs",
        "e1",
        &format!("![shot]({})", shot.display()),
    );
    // edited_turn's file must be inside the harness's /tmp cwd.
    messages[1].tool_payload_json =
        Some(r#"{"file_path":"/tmp/a.rs","old_string":"a","new_string":"b"}"#.into());
    let mut h = card_harness(vm(messages));
    load_card_media(&mut h);
    assert_eq!(
        h.get_all_by_label("Zoom").count(),
        1,
        "single image shown once"
    );
    assert_eq!(
        h.get_all_by_label(crate::i18n::EN.chat.point_and_fix)
            .count(),
        1
    );
    let key = MediaKey::image(&shot.display().to_string(), Path::new("/tmp"));
    h.get_by_label("Zoom").click();
    h.run_steps(2);
    assert!(h.state().media.zoomed().is_some_and(|zoom| zoom.key == key));
    h.get_by_label(crate::i18n::EN.chat.point_and_fix).click();
    h.run_steps(2);
    assert!(h
        .state()
        .media
        .points
        .is_active(crate::chat::rich::message::lightbox_point_id(&key)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_newer_code_turn_collapses_the_older_card_and_restores_its_pictures() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("xade-older-card-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let before_path = dir.join("before.png");
    let after_path = dir.join("after.png");
    for path in [&before_path, &after_path] {
        image::RgbaImage::new(400, 200).save(path).unwrap();
    }
    let before = MediaKey::image(&before_path.to_string_lossy(), &dir);
    let after = MediaKey::image(&after_path.to_string_lossy(), &dir);
    let reply = format!(
        "![Before the fix]({})\n\n![After the fix]({})",
        before_path.display(),
        after_path.display()
    );
    let mut messages = edited_turn("first", "/tmp/a.rs", "e1", &reply);
    let mut h = card_harness(vm(std::mem::take(&mut messages)));
    // Nothing is drawn in the card's picture area until a side is ready; the message keeps the
    // pictures hidden while the card is open.
    assert!(h.query_by_label("Zoom").is_none());
    assert!(h
        .query_by_label(crate::i18n::EN.chat.result_before)
        .is_none());
    assert_eq!(h.get_all_by_label("No checks reported").count(), 1);
    load_card_media(&mut h);
    assert!(matches!(
        h.state().media.state(&before, false),
        Some(MediaState::Ready { .. })
    ));
    assert!(matches!(
        h.state().media.state(&after, false),
        Some(MediaState::Ready { .. })
    ));
    assert!(h.query_by_label("Zoom").is_some());
    assert!(h
        .query_by_label(crate::i18n::EN.chat.result_before)
        .is_some());
    assert_eq!(h.get_all_by_label("After the fix").count(), 1);

    // A newer code turn takes over the full card; the older turn's pictures return to its
    // message and its card becomes only the framed files row.
    let mut first = edited_turn("first", "/tmp/a.rs", "e1", &reply);
    first.extend(edited_turn("second", "/tmp/b.rs", "e2", "done"));
    let mut h = card_harness(vm(first));
    load_card_media(&mut h);
    assert!(h
        .query_all_by_label_contains("Before the fix")
        .next()
        .is_some());
    assert!(h
        .query_all_by_label_contains("After the fix")
        .next()
        .is_some());
    assert_eq!(h.get_all_by_label("No checks reported").count(), 1);
    assert_eq!(h.get_all_by_label("1 file changed").count(), 1);
    assert_eq!(h.get_all_by_label("1 file").count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn result_card_open_in_window_queues_the_shown_picture_and_pair_side() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("xade-card-window-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let shot = dir.join("shot.png");
    let before = dir.join("before.png");
    let after = dir.join("after.png");
    for path in [&shot, &before, &after] {
        image::RgbaImage::new(400, 200).save(path).unwrap();
    }

    let mut single = card_harness(vm(edited_turn(
        "first",
        "/tmp/a.rs",
        "e1",
        &format!("![shot]({})", shot.display()),
    )));
    load_card_media(&mut single);
    assert_eq!(single.get_all_by_label("Open in window").count(), 1);
    single.get_by_label("Open in window").click();
    single.run_steps(2);
    let requests = single.state().media.take_preview_requests();
    let [crate::windows::preview::PreviewContent::Picture {
        owner,
        title,
        current,
        before_after,
    }] = requests.as_slice()
    else {
        panic!("one picture preview request, got {requests:?}");
    };
    assert_eq!(
        *owner,
        crate::chat::shader::ShaderOwner::Session(single.state().vm.session.id)
    );
    assert_eq!(title, "shot");
    assert_eq!(
        *current,
        MediaKey::image(&shot.display().to_string(), Path::new("/tmp"))
    );
    assert!(before_after.is_none());

    let mut pair = card_harness(vm(edited_turn(
        "first",
        "/tmp/a.rs",
        "e1",
        &format!(
            "![Before fix]({})\n\n![After fix]({})",
            before.display(),
            after.display()
        ),
    )));
    load_card_media(&mut pair);
    pair.get_by_label("Open in window").click();
    pair.run_steps(2);
    let requests = pair.state().media.take_preview_requests();
    let [crate::windows::preview::PreviewContent::Picture {
        current,
        before_after,
        ..
    }] = requests.as_slice()
    else {
        panic!("one pair preview request, got {requests:?}");
    };
    let before_key = MediaKey::image(&before.display().to_string(), Path::new("/tmp"));
    let after_key = MediaKey::image(&after.display().to_string(), Path::new("/tmp"));
    assert_eq!(*current, after_key, "After is selected by default");
    assert_eq!(*before_after, Some((before_key.clone(), after_key.clone())));

    pair.get_by_label(crate::i18n::EN.chat.result_before)
        .click();
    pair.run_steps(2);
    assert!(
        pair.state().media.zoomed().is_none(),
        "the Before/After toggle does not open Zoom"
    );
    pair.get_by_label("Open in window").click();
    pair.run_steps(2);
    let requests = pair.state().media.take_preview_requests();
    let [crate::windows::preview::PreviewContent::Picture {
        current,
        before_after,
        ..
    }] = requests.as_slice()
    else {
        panic!("one pair preview request after switching, got {requests:?}");
    };
    assert_eq!(*current, before_key, "opens the currently selected side");
    assert_eq!(*before_after, Some((before_key, after_key)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_400px_result_card_keeps_all_three_picture_icons_on_one_row_inside() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("xade-card-400-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let shot = dir.join("shot.png");
    let before = dir.join("before.png");
    let after = dir.join("after.png");
    for path in [&shot, &before, &after] {
        image::RgbaImage::new(400, 200).save(path).unwrap();
    }
    for (text, pair) in [
        (format!("![shot]({})", shot.display()), false),
        (
            format!(
                "![Before fix]({})\n\n![After fix]({})",
                before.display(),
                after.display()
            ),
            true,
        ),
    ] {
        let mut h = card_harness(vm(edited_turn("first", "/tmp/a.rs", "e1", &text)));
        h.set_size(egui::vec2(400.0, 900.0));
        load_card_media(&mut h);
        for label in ["Zoom", crate::i18n::EN.chat.point_and_fix, "Open in window"] {
            let rect = h.get_by_label(label).rect();
            assert!(
                rect.max.x <= 400.0 && rect.min.x >= 0.0,
                "{label} fits at 400 px: {rect:?}"
            );
        }
        let singles: Vec<_> = ["Zoom", crate::i18n::EN.chat.point_and_fix, "Open in window"]
            .iter()
            .map(|label| h.get_by_label(label).rect())
            .collect();
        assert!(
            singles
                .windows(2)
                .all(|pair| (pair[0].center().y - pair[1].center().y).abs() < 1.0),
            "all three picture icons share a row: {singles:?}"
        );
        if pair {
            let before = h.get_by_label(crate::i18n::EN.chat.result_before).rect();
            let after = h.get_by_label(crate::i18n::EN.chat.result_after).rect();
            for rect in [before, after] {
                assert!(
                    rect.min.x >= 0.0 && rect.max.x <= 400.0,
                    "Before/After fits at 400 px: {rect:?}"
                );
                assert!(
                    (rect.center().y - after.center().y).abs() < 1.0,
                    "Before/After share their row"
                );
            }
            for button in &singles {
                assert!(
                    button.center().y < before.center().y,
                    "picture icons sit in the top-right group above the toggle: {button:?} vs {before:?}"
                );
                assert!(
                    button.max.x <= 400.0 && button.min.y >= 0.0,
                    "picture icons fit at 400 px: {button:?}"
                );
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn files_row_review_and_toggle_work_independently_by_mouse_and_keyboard() {
    use egui_kittest::kittest::{NodeT as _, Queryable};
    let make = |with_done_review: bool| {
        let mut messages = vec![
            msg(Role::User, "go", None, None),
            msg(Role::Assistant, "done", None, None),
        ];
        if with_done_review {
            messages.push(guest_review("Bug in the panel.", ProviderId::Codex));
        }
        let anchor = messages[1].id;
        let mut v = vm(messages);
        v.turn_files.insert(
            anchor,
            crate::chat::turn_files::TurnChanges {
                files: vec![turn_file("zzfile.rs")],
                ..Default::default()
            },
        );
        v.reviewers = vec![(ProviderId::Codex, "Codex")];
        v.provider_names = vec![(ProviderId::Codex, "Codex")];
        card_harness(v)
    };

    // Clicking the review menu icon opens the menu without toggling the file list.
    let mut h = make(true);
    h.get_by_label(crate::i18n::EN.chat.result_review_again)
        .click();
    h.run_steps(2);
    assert!(h.query_by_label("Review with Codex").is_some());
    assert!(
        h.query_by_label_contains("zzfile.rs").is_none(),
        "still collapsed"
    );

    // Clicking the arrow toggles the list and never opens the review menu.
    let t = &crate::i18n::EN.chat;
    let mut h = make(false);
    h.set_size(egui::vec2(400.0, 900.0));
    h.run_steps(2);
    h.get_by_label(t.result_show_checks_files).click();
    h.run_steps(2);
    assert!(h.query_by_label_contains("zzfile.rs").is_some());
    assert!(h.query_by_label("Review with Codex").is_none());

    // Keyboard: the arrow toggles with Space while the review icon opens its menu.
    let mut h = make(false);
    let arrow = h.get_by_label(t.result_show_checks_files);
    arrow.focus();
    h.run_steps(1);
    h.key_press(egui::Key::Space);
    h.run_steps(2);
    assert!(h.query_by_label_contains("zzfile.rs").is_some());
    assert!(h.query_by_label("Review with Codex").is_none());

    let review_icon = h.get_by_label("Review with another model");
    review_icon.focus();
    h.run_steps(1);
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert!(
        h.query_by_label("Review with Codex").is_some(),
        "keyboard opens the review menu"
    );
    assert!(
        h.query_by_label_contains("zzfile.rs").is_some(),
        "opening review leaves the file list open"
    );
    assert!(!h
        .get_by_label(t.result_hide_checks_files)
        .accesskit_node()
        .is_focused());
}

#[test]
fn a_400px_files_row_stays_one_line_with_both_review_icons_and_aligned_counts() {
    use egui_kittest::kittest::Queryable;
    let review = guest_review("Bug at a.rs:3.", ProviderId::Codex);
    let messages = vec![
        msg(Role::User, "go", None, None),
        msg(Role::Assistant, "done", None, None),
        review,
    ];
    let anchor = messages[1].id;
    let mut v = vm(messages);
    v.turn_files.insert(
        anchor,
        crate::chat::turn_files::TurnChanges {
            files: vec![turn_file("a.rs"), turn_file("b.rs")],
            ..Default::default()
        },
    );
    v.reviewers = vec![(ProviderId::Codex, "Codex")];
    v.provider_names = vec![(ProviderId::Codex, "Codex")];
    let mut h = card_harness(v);
    h.set_size(egui::vec2(400.0, 900.0));
    h.run_steps(3);
    let files = h.get_by_label("2 files").rect();
    let added = h.get_by_label("+4").rect();
    let removed = h.get_by_label("\u{2212}2").rect();
    let check = h.get_by_label("Reviewed by Codex").rect();
    let again = h.get_by_label("Review again").rect();
    for rect in [files, added, removed, check, again] {
        assert!(
            rect.min.x >= 0.0 && rect.max.x <= 400.0,
            "files row fits at 400 px: {rect:?}"
        );
    }
    let y = files.center().y;
    for rect in [added, removed, check, again] {
        assert!(
            (rect.center().y - y).abs() < 1.0,
            "files row stays one line: {rect:?} vs {files:?}"
        );
    }
    assert!(
        check.right() <= again.left() + 1.0,
        "check and review icons sit side by side: {check:?} {again:?}"
    );
    assert!(
        added.left() >= files.right() - 1.0 && removed.left() >= added.right() - 1.0,
        "files count and totals keep their order: {files:?} {added:?} {removed:?}"
    );
    assert!(
        removed.right() <= check.left() + 1.0,
        "review icons follow the totals: {removed:?} {check:?}"
    );

    // Opening the list aligns per-file counts to the right edge, like expanded commands.
    h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
        .click();
    h.run_steps(2);
    let summary_right = h.get_by_label("\u{2212}2").rect().max.x;
    let row_right = h
        .get_all_by_label("\u{2212}1")
        .map(|node| node.rect().max.x)
        .fold(f32::MIN, f32::max);
    let arrow_right = h
        .get_by_label(crate::i18n::EN.chat.result_hide_checks_files)
        .rect()
        .max
        .x;
    assert!(
        (row_right - arrow_right).abs() < 1.0,
        "file row total {row_right} aligns to the expanded content right edge {arrow_right}"
    );
    assert!(
        summary_right < h.get_by_label("Review again").rect().min.x,
        "summary totals sit before the review icon"
    );
}

#[test]
fn a_before_after_pair_keeps_after_picture_area_and_row_when_toggling() {
    use egui_kittest::kittest::{NodeT as _, Queryable};
    let dir = std::env::temp_dir().join(format!("xade-card-pair-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let before = dir.join("before.png");
    let after = dir.join("after.png");
    image::RgbaImage::new(300, 1200).save(&before).unwrap();
    image::RgbaImage::new(800, 200).save(&after).unwrap();
    let mut h = card_harness(vm(edited_turn(
        "first",
        "/tmp/a.rs",
        "e1",
        &format!(
            "![Before the fix]({})\n\n![After the fix]({})",
            before.display(),
            after.display()
        ),
    )));
    let before_key = MediaKey::image(&before.display().to_string(), &dir);
    h.state().media.show(&h.ctx, &before_key, false, None);
    load_card_media(&mut h);
    h.run_steps(2);
    let image_node = |h: &egui_kittest::Harness<'static, CardChat>, label: &str| {
        h.query_all_by_label(label)
            .find(|node| node.accesskit_node().role() == egui::accesskit::Role::Image)
            .unwrap_or_else(|| panic!("no image {label}"))
            .rect()
    };
    let row = h.get_by_label("1 file").rect();
    let after_rect = image_node(&h, "After the fix");
    assert!(
        (after_rect.width() / after_rect.height() - 4.0).abs() < 0.2,
        "after keeps its proportions: {after_rect:?}"
    );
    assert!(
        (after_rect.bottom() - row.top()).abs() < 0.5,
        "after bottom {} vs row top {}",
        after_rect.bottom(),
        row.top()
    );
    let toggle = h.get_by_label(crate::i18n::EN.chat.result_before).rect();

    h.get_by_label(crate::i18n::EN.chat.result_before).click();
    h.run_steps(2);
    let row_after = h.get_by_label("1 file").rect();
    assert_eq!(row_after, row, "toggling never moves the row or chat");
    let before_rect = image_node(&h, "Before the fix");
    assert!(
        (before_rect.width() / before_rect.height() - 0.25).abs() < 0.02,
        "before keeps its proportions inside after's area: {before_rect:?}"
    );
    assert!(
        before_rect.height() <= after_rect.height() + 0.5,
        "before fits inside after's picture area: {before_rect:?} vs {after_rect:?}"
    );
    assert!(
        (before_rect.center().x - after_rect.center().x).abs() < 0.5
            && (before_rect.center().y - after_rect.center().y).abs() < 0.5,
        "before is centered in after's picture area: {before_rect:?} vs {after_rect:?}"
    );
    assert_eq!(
        h.get_by_label(crate::i18n::EN.chat.result_before).rect(),
        toggle,
        "the pair toggle stays in place"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_loaded_picture_sits_directly_above_the_row_with_default_spacing() {
    use egui_kittest::kittest::{NodeT as _, Queryable};
    let dir = std::env::temp_dir().join(format!("xade-card-gap-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let shot = dir.join("shot.png");
    image::RgbaImage::new(400, 200).save(&shot).unwrap();
    let mut h = card_harness(vm(edited_turn(
        "first",
        "/tmp/a.rs",
        "e1",
        &format!("![preview]({})", shot.display()),
    )));
    load_card_media(&mut h);
    let image = h
        .query_all_by_label("preview")
        .find(|node| node.accesskit_node().role() == egui::accesskit::Role::Image)
        .expect("loaded picture");
    let row = h.get_by_label("1 file").rect();
    assert!(
        (image.rect().bottom() - row.top()).abs() < 0.5,
        "picture bottom {} vs row top {}",
        image.rect().bottom(),
        row.top()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn picture_controls_stay_hidden_until_hover_or_focus_and_do_not_move_layout() {
    use egui_kittest::kittest::{NodeT as _, Queryable};
    let dir = std::env::temp_dir().join(format!("xade-card-hover-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let shot = dir.join("shot.png");
    image::RgbaImage::new(400, 200).save(&shot).unwrap();
    let mut h = card_harness(vm(edited_turn(
        "first",
        "/tmp/a.rs",
        "e1",
        &format!("![shot]({})", shot.display()),
    )));
    load_card_media(&mut h);
    let t = &crate::i18n::EN.chat;
    let has_overlay = |h: &egui_kittest::Harness<'static, CardChat>| {
        h.output().shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Rect(rect)
                if rect.fill == crate::settings::theme::overlay_fill())
        })
    };
    assert!(!has_overlay(&h), "controls start hidden");
    let zoom_before = h.get_by_label("Zoom").rect();
    let point_before = h.get_by_label(t.point_and_fix).rect();
    let open_before = h.get_by_label("Open in window").rect();
    let row_before = h.get_by_label("1 file").rect();
    let arrow_before = h.get_by_label(t.result_show_checks_files).rect();

    let image_rect = h.get_by_label("shot").rect();
    h.hover_at(image_rect.center());
    h.run_steps(2);
    assert!(has_overlay(&h), "hovering the picture shows the controls");
    assert_eq!(h.get_by_label("Zoom").rect(), zoom_before);
    assert_eq!(h.get_by_label(t.point_and_fix).rect(), point_before);
    assert_eq!(h.get_by_label("Open in window").rect(), open_before);
    assert_eq!(h.get_by_label("1 file").rect(), row_before);
    assert_eq!(
        h.get_by_label(t.result_show_checks_files).rect(),
        arrow_before
    );

    h.hover_at(egui::pos2(2.0, 2.0));
    h.run_steps(2);
    assert!(!has_overlay(&h), "leaving the picture hides the controls");

    // Hidden controls are still reachable by Tab; focus shows the group.
    let mut reached = false;
    for _ in 0..12 {
        h.key_press(egui::Key::Tab);
        h.run_steps(1);
        if h.get_by_label("Zoom").accesskit_node().is_focused() {
            reached = true;
            break;
        }
    }
    assert!(reached, "Tab reaches the hidden picture controls");
    assert!(has_overlay(&h), "keyboard focus shows the control group");
    assert_eq!(h.get_by_label("Zoom").rect(), zoom_before);
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert!(
        h.state().media.zoomed().is_some(),
        "Enter activates the focused Zoom control"
    );
    assert_eq!(h.get_by_label("1 file").rect(), row_before);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_gif_that_has_stopped_in_a_card_plays_again_where_it_is_clicked_or_opened() {
    use crate::chat::media::tests::{gif, play_out, BLUE, RED};
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("xade-card-gif-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let shot = dir.join("shot.gif");
    std::fs::write(&shot, gif([400, 200], &[(RED, 20), (BLUE, 20)])).unwrap();
    let mut h = card_harness(vm(edited_turn(
        "first",
        "/tmp/a.rs",
        "e1",
        &format!("![shot]({})", shot.display()),
    )));
    load_card_media(&mut h);
    let key = MediaKey::image(&shot.display().to_string(), Path::new("/tmp"));
    let play = |h: &mut egui_kittest::Harness<'static, CardChat>| {
        play_out(h, |h| &h.state().media, &key, false, |h| h.step())
    };
    play(&mut h);
    h.run_steps(2);
    for label in ["shot", "Open in window", "Zoom"] {
        h.get_by_label(label).click();
        h.step();
        assert!(play(&mut h).ends_with(&[RED, BLUE]), "{label}");
        assert_eq!(h.state().media.zoomed().is_some(), label == "Zoom");
        h.run_steps(2);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn picture_controls_do_not_open_zoom_and_clicking_the_picture_still_does() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("xade-card-click-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let shot = dir.join("shot.png");
    image::RgbaImage::new(400, 200).save(&shot).unwrap();
    let mut h = card_harness(vm(edited_turn(
        "first",
        "/tmp/a.rs",
        "e1",
        &format!("![shot]({})", shot.display()),
    )));
    load_card_media(&mut h);
    h.get_by_label("Open in window").click();
    h.run_steps(2);
    assert!(
        h.state().media.zoomed().is_none(),
        "Open in window does not also open Zoom"
    );
    assert_eq!(h.state().media.take_preview_requests().len(), 1);
    h.get_by_label("Save image").click();
    h.run_steps(2);
    assert!(h.state().media.zoomed().is_none());
    let (name, bytes) = h.state().media.take_saves().remove(0).read().unwrap();
    assert_eq!(name, "shot.png");
    assert_eq!(bytes, std::fs::read(&shot).unwrap());

    let mut h = card_harness(vm(edited_turn(
        "first",
        "/tmp/a.rs",
        "e1",
        &format!("![shot]({})", shot.display()),
    )));
    load_card_media(&mut h);
    let image_rect = h.get_by_label("shot").rect();
    h.hover_at(image_rect.center());
    h.run_steps(1);
    h.event(egui::Event::PointerButton {
        pos: image_rect.center(),
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    h.event(egui::Event::PointerButton {
        pos: image_rect.center(),
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(2);
    assert!(
        h.state().media.zoomed().is_some(),
        "clicking the picture opens Zoom"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn one_arrow_opens_and_closes_both_checks_and_files() {
    use egui_kittest::kittest::Queryable;
    let t = &crate::i18n::EN.chat;
    let report = "pass | alpha | Alpha description | cargo test";
    let mut messages = edited_turn("go", "/tmp/zz-results.rs", "e1", "done");
    // Add a shell check so the card has both lists.
    let tail = messages.len() - 1;
    let call = msg(
        Role::ToolCall,
        "",
        Some(("Bash", "b1")),
        Some(r#"{"command":"cargo test"}"#),
    );
    let result = msg(
        Role::ToolResult,
        "test result: ok. 0 failed",
        Some(("Bash", "b1")),
        None,
    );
    messages.insert(tail, call);
    messages.insert(tail + 1, result);
    messages[tail + 2].content_text = format!("done\n\n```checks\n{report}\n```");
    let anchor = messages.last().unwrap().id;
    let mut v = vm(messages);
    v.turn_files.insert(
        anchor,
        crate::chat::turn_files::TurnChanges {
            files: vec![turn_file("unique-file.rs")],
            ..Default::default()
        },
    );
    let mut h = card_harness(v);
    assert_eq!(h.get_all_by_label(t.result_show_checks_files).count(), 1);
    assert!(h.query_by_label_contains("Alpha description").is_none());
    assert!(h.query_by_label_contains("unique-file.rs").is_none());
    h.get_by_label(t.result_show_checks_files).click();
    h.run_steps(2);
    assert!(h.query_by_label_contains("Alpha description").is_some());
    assert!(h.query_by_label_contains("unique-file.rs").is_some());
    assert!(h.query_by_label(t.result_show_checks_files).is_none());
    assert_eq!(h.get_all_by_label(t.result_hide_checks_files).count(), 1);
    h.get_by_label(t.result_hide_checks_files).click();
    h.run_steps(2);
    assert!(h.query_by_label_contains("Alpha description").is_none());
    assert!(h.query_by_label_contains("unique-file.rs").is_none());
    assert_eq!(h.get_all_by_label(t.result_show_checks_files).count(), 1);
}

#[test]
fn a_row_with_many_counts_keeps_every_label_and_scrolls_beside_the_totals() {
    use egui_kittest::kittest::Queryable;
    let mut report = String::new();
    for i in 0..4 {
        report.push_str(&format!(
            "fail | failing-check-{i} | Failure {i} | ./fail-{i}.sh\n"
        ));
    }
    for i in 0..2 {
        report.push_str(&format!("skip | skipped-{i} | Skip {i} | later\n"));
        report.push_str(&format!("pass | said-{i} | Said {i} | ./said-{i}.sh\n"));
    }
    report.push_str("pass | seen | Seen | ./seen.sh");
    let mut h = card_harness(vm(checks_turn(&report, &[("./seen.sh", "ok", false)])));
    h.set_size(egui::vec2(360.0, 900.0));
    h.run_steps(3);
    let t = &crate::i18n::EN.chat;
    let labels = ["4 failed", "1 passed", "2 not confirmed", "2 not run"];
    let painted = |h: &egui_kittest::Harness<'_, _>| -> Vec<String> {
        h.output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            })
            .collect()
    };
    let totals = |h: &egui_kittest::Harness<'_, _>| {
        [
            h.get_by_label("1 file").rect(),
            h.get_by_label(t.result_show_checks_files).rect(),
        ]
    };
    let right = totals(&h);
    let first = h.get_by_label("4 failed").rect();
    let last = h.get_by_label("2 not run").rect();
    assert!(last.right() > right[0].left(), "too many to fit: {last:?}");
    let bar = egui::pos2(first.center().x, first.center().y + 18.0);

    // Sideways scrolling moves the counts under the totals, and leaves the card shut.
    h.hover_at(first.center());
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(-1000.0, 0.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(30);
    let moved = h.get_by_label("2 not run").rect();
    assert!(moved.right() <= right[0].left(), "{moved:?} {right:?}");
    assert_eq!(totals(&h), right, "the totals stay put");
    for label in labels {
        assert!(h.query_by_label(label).is_some(), "{label}");
    }
    assert!(
        painted(&h).iter().any(|text| text == "2 not run"),
        "the words stay"
    );
    assert!(h.query_by_label_contains("Failure 0").is_none(), "shut");

    // A click on the scroll bar scrolls back and is not a click on the card; one on a count is.
    h.drag_at(bar);
    h.drop_at(bar);
    h.run_steps(30);
    assert!(h.get_by_label("2 not run").rect().left() > moved.left());
    assert!(h.query_by_label_contains("Failure 0").is_none(), "shut");
    h.get_by_label("4 failed").click();
    h.run_steps(2);
    assert!(h.query_by_label_contains("Failure 0").is_some(), "open");
}
#[test]
fn the_open_card_still_lists_every_check_in_a_group() {
    use egui_kittest::kittest::Queryable;
    let mut report = String::new();
    let mut observed = Vec::new();
    for i in 1..=6 {
        report.push_str(&format!("pass | check {i} | Check {i} | ./check-{i}.sh\n"));
        observed.push((format!("./check-{i}.sh"), "ok"));
    }
    let report = report.trim_end();
    let observed: Vec<(&str, &str, bool)> = observed
        .iter()
        .map(|(command, output)| (command.as_str(), *output, false))
        .collect();
    let mut h = card_harness(vm(checks_turn(report, &observed)));
    assert!(h.query_by_label("6 passed").is_some());
    h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
        .click();
    h.run_steps(2);
    for i in 1..=6 {
        assert!(
            h.query_by_label_contains(&format!("check {i}")).is_some(),
            "check {i} is listed in the open card"
        );
    }
}

#[test]
fn tall_and_wide_pictures_keep_their_proportions() {
    use egui_kittest::kittest::{NodeT as _, Queryable};
    let dir = std::env::temp_dir().join(format!("xade-card-props-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let tall = dir.join("tall.png");
    let wide = dir.join("wide.png");
    image::RgbaImage::new(300, 1200).save(&tall).unwrap();
    image::RgbaImage::new(1600, 200).save(&wide).unwrap();

    let mut h = card_harness(vm(edited_turn(
        "tall",
        "/tmp/a.rs",
        "e1",
        &format!("![tall]({})", tall.display()),
    )));
    load_card_media(&mut h);
    let image = h
        .query_all_by_label("tall")
        .find(|node| node.accesskit_node().role() == egui::accesskit::Role::Image)
        .expect("tall picture node");
    let rect = image.rect();
    assert!(
        (rect.height() - 480.0).abs() <= 1.0,
        "height capped: {rect:?}"
    );
    assert!(
        (rect.width() / rect.height() - 0.25).abs() < 0.02,
        "tall picture keeps its proportions: {rect:?}"
    );
    assert!(
        rect.min.x > 20.0,
        "narrow tall picture is centered: {rect:?}"
    );

    let mut h = card_harness(vm(edited_turn(
        "wide",
        "/tmp/a.rs",
        "e1",
        &format!("![wide]({})", wide.display()),
    )));
    load_card_media(&mut h);
    let image = h
        .query_all_by_label("wide")
        .find(|node| node.accesskit_node().role() == egui::accesskit::Role::Image)
        .expect("wide picture node");
    let rect = image.rect();
    assert!(
        rect.height() < 480.0,
        "wide picture is under the cap: {rect:?}"
    );
    assert!(
        (rect.width() / rect.height() - 8.0).abs() < 0.2,
        "wide picture keeps its proportions: {rect:?}"
    );
    assert!(
        rect.width() > 600.0,
        "wide picture fills the card width: {rect:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_result_card_does_not_use_an_svg_as_its_picture() {
    use egui_kittest::kittest::Queryable;
    let svg = "```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"320\" height=\"160\"><rect width=\"320\" height=\"160\" fill=\"red\"/></svg>\n```";
    let mut h = card_harness(vm(edited_turn("first", "/tmp/a.rs", "e1", svg)));
    load_card_media(&mut h);
    assert_eq!(
        h.get_all_by_label("Zoom").count(),
        1,
        "only the inline SVG in the message offers Zoom"
    );
    assert_eq!(
        h.get_all_by_label(crate::i18n::EN.chat.point_and_fix)
            .count(),
        1
    );
    assert!(h.query_by_label("Fix something").is_none());
    assert!(h.query_by_label("Looks good").is_none());
    assert!(h.query_by_label_contains("No checks reported").is_some());
}

#[test]
fn a_narrow_result_card_has_bounded_height() {
    let mut v = vm(edited_turn("first", "/tmp/a.rs", "e1", "done"));
    v.reviewers = vec![(ProviderId::Codex, "Codex")];
    let width = 400.0;
    let rows = render_at(&mut v, Cards::Collapsed, width);
    let card = rows.last().expect("result card row");
    assert!(
        card.allocated.height() < 400.0,
        "narrow card height stays bounded: {card:?}"
    );
    assert!(
        card.painted.max.x <= width,
        "narrow card stays inside its width: {card:?}"
    );
}

#[test]
fn a_narrow_result_card_with_a_loaded_single_picture_stays_inside_its_width() {
    let dir = std::env::temp_dir().join(format!("xade-narrow-one-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let shot = dir.join("shot.png");
    image::RgbaImage::new(400, 200).save(&shot).unwrap();
    let mut v = vm(edited_turn(
        "first",
        "/tmp/a.rs",
        "e1",
        &format!("![shot]({})", shot.display()),
    ));
    v.reviewers = vec![(ProviderId::Codex, "Codex")];
    let media = MediaCache::default();
    let key = MediaKey::image(&shot.display().to_string(), Path::new("/tmp"));
    let width = 400.0;
    let rows = render_loaded_at(&mut v, width, &media, std::slice::from_ref(&key));
    assert!(matches!(
        media.state(&key, false),
        Some(MediaState::Ready { .. })
    ));
    let card = rows.last().expect("result card row");
    assert!(card.painted.max.x <= width, "picture card fits: {card:?}");
    assert!(card.allocated.height() < 400.0, "height bounded: {card:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_narrow_result_card_with_a_loaded_before_after_pair_stays_inside_its_width() {
    let dir = std::env::temp_dir().join(format!("xade-narrow-pair-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let before_path = dir.join("before.png");
    let after_path = dir.join("after.png");
    image::RgbaImage::new(400, 200).save(&before_path).unwrap();
    image::RgbaImage::new(400, 200).save(&after_path).unwrap();
    let mut v = vm(edited_turn(
        "first",
        "/tmp/a.rs",
        "e1",
        &format!(
            "![Before fix]({})\n\n![After fix]({})",
            before_path.display(),
            after_path.display()
        ),
    ));
    v.reviewers = vec![(ProviderId::Codex, "Codex")];
    let media = MediaCache::default();
    let before = MediaKey::image(&before_path.display().to_string(), Path::new("/tmp"));
    let after = MediaKey::image(&after_path.display().to_string(), Path::new("/tmp"));
    let width = 400.0;
    let rows = render_loaded_at(&mut v, width, &media, &[before.clone(), after.clone()]);
    assert!(matches!(
        media.state(&before, false),
        Some(MediaState::Ready { .. })
    ));
    assert!(matches!(
        media.state(&after, false),
        Some(MediaState::Ready { .. })
    ));
    let card = rows.last().expect("result card row");
    assert!(card.painted.max.x <= width, "pair card fits: {card:?}");
    assert!(card.allocated.height() < 400.0, "height bounded: {card:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_result_card_without_a_picture_has_no_picture_gap() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("xade-gap-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let shot = dir.join("shot.png");
    image::RgbaImage::new(400, 300).save(&shot).unwrap();
    let plain = {
        let state = CardChat {
            vm: vm(edited_turn("first", "/tmp/a.rs", "e1", "done")),
            cache: CommonMarkCache::default(),
            media: MediaCache::default(),
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size([700.0, 900.0])
            .with_context_setup(crate::settings::theme::apply)
            .build_ui_state(
                |ui, chat: &mut CardChat| {
                    show(
                        ui,
                        &mut chat.vm,
                        &mut chat.cache,
                        &chat.media,
                        &[],
                        None,
                        OffsetDateTime::UNIX_EPOCH,
                        false,
                    );
                },
                state,
            );
        h.run_steps(3);
        h
    };
    let mut with_picture = card_harness(vm(edited_turn(
        "first",
        "/tmp/a.rs",
        "e1",
        &format!("![shot]({})", shot.display()),
    )));
    load_card_media(&mut with_picture);
    let plain_top = plain.get_by_label("1 file").rect().top();
    let picture_top = with_picture.get_by_label("1 file").rect().top();
    assert!(plain_top > 0.0);
    assert!(
        picture_top > plain_top + 240.0,
        "a picture takes its own space above the files: {picture_top} vs {plain_top}"
    );
    assert!(plain.query_by_label("Zoom").is_none());
    assert!(plain
        .query_by_label(crate::i18n::EN.chat.point_and_fix)
        .is_none());
    let _ = std::fs::remove_dir_all(&dir);
}
#[test]
fn only_messages_of_tracked_turns_get_a_rewind_button_while_idle() {
    let label =
        crate::ui::icons::with(crate::ui::icons::REWIND, crate::i18n::EN.chat.bubble_rewind);
    let drawn = |v: &mut SessionVm| drawn_texts(v).iter().filter(|(t, _)| *t == label).count();
    let mut v = vm(vec![
        msg(Role::User, "first", None, None),
        msg(Role::Assistant, "ok", None, None),
        msg(Role::User, "second", None, None),
        msg(Role::Assistant, "done", None, None),
    ]);
    assert_eq!(drawn(&mut v), 0, "nothing tracked yet");

    // Only the first turn was tracked (the second ran before a snapshot existed).
    v.rewind.log.push(crate::chat::rewind_store::StoredTurn {
        prompt_id: Some(v.messages[0].id),
        ..Default::default()
    });
    assert_eq!(drawn(&mut v), 1);

    v.status = SessionStatus::Streaming;
    assert_eq!(drawn(&mut v), 0, "not while a turn runs");
    v.status = SessionStatus::Idle;
    v.rewind.busy = true;
    assert_eq!(drawn(&mut v), 0, "not while a rewind runs");
    v.rewind.busy = false;
    v.session.origin = xade_core::SessionOrigin::ClaudeCode;
    assert_eq!(drawn(&mut v), 0, "only Xade Code's own sessions");
}

#[test]
fn the_rewind_button_centers_its_text_beside_the_time() {
    use egui_kittest::kittest::Queryable;
    let mut v = vm(vec![
        msg(Role::User, "first", None, None),
        msg(Role::Assistant, "ok", None, None),
    ]);
    v.rewind.log.push(crate::chat::rewind_store::StoredTurn {
        prompt_id: Some(v.messages[0].id),
        ..Default::default()
    });
    let at = v.messages[0].created_at;
    let (clock, ..) = time_labels(at, &chrono::Local).unwrap();
    let h = card_harness(v);
    let label =
        crate::ui::icons::with(crate::ui::icons::REWIND, crate::i18n::EN.chat.bubble_rewind);
    let button = h.get_by_label(&label).rect();
    let text_center = |wanted: &str| {
        h.output()
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(t) if t.galley.text() == wanted => {
                    Some(t.pos.y + t.galley.size().y / 2.0)
                }
                _ => None,
            })
            .unwrap()
    };
    let (text, time) = (text_center(&label), text_center(&clock));
    assert!(
        (text - button.center().y).abs() <= 0.5,
        "text at {text} in {button:?}"
    );
    assert!((text - time).abs() <= 1.0, "text at {text}, time at {time}");
}

#[test]
fn erased_messages_stay_as_copies_while_they_fade_and_then_go() {
    let mut v = vm(vec![msg(Role::User, "kept question", None, None)]);
    v.rewind.fading.start(vec![
        msg(Role::User, "erased question", None, None),
        msg(Role::Assistant, "erased answer", None, None),
    ]);
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let mut cache = CommonMarkCache::default();
    let mut shapes_at = |v: &mut SessionVm, time: f64| {
        let mut texts = Vec::new();
        let input = egui::RawInput {
            time: Some(time),
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(600.0, 800.0),
            )),
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| {
            show(
                ui,
                v,
                &mut cache,
                &Default::default(),
                &[],
                None,
                OffsetDateTime::UNIX_EPOCH,
                false,
            );
        });
        fn walk(s: &egui::Shape, out: &mut Vec<String>) {
            match s {
                egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                egui::Shape::Vec(c) => c.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        out.shapes.iter().for_each(|s| walk(&s.shape, &mut texts));
        out.drop_without_applying_deltas();
        texts
    };
    let has = |texts: &[String], what: &str| texts.iter().any(|t| t.contains(what));

    let first = shapes_at(&mut v, 1.0);
    assert!(has(&first, "kept question") && has(&first, "erased answer"));
    assert!(!v.scroll_to_end, "the view stays put until the fade ends");
    let mid = shapes_at(&mut v, 1.15);
    assert!(has(&mid, "erased answer"), "still fading");
    let done = shapes_at(&mut v, 3.0);
    assert!(has(&done, "kept question"));
    assert!(!has(&done, "erased answer") && !has(&done, "erased question"));
    // The landing on the end was asked for and used in that same frame.
    assert!(!v.rewind.fading.is_active() && !v.scroll_to_end);
}

fn test_check_row(
    status: xade_proof::CheckStatus,
    output_call: Option<&str>,
) -> xade_proof::CheckRow {
    xade_proof::CheckRow {
        status,
        name: "tests".into(),
        description: String::new(),
        detail: "cargo test".into(),
        detail_is_command: true,
        started_at: None,
        ended_at: None,
        no_tests: false,
        was_failing: false,
        output_call: output_call.map(str::to_string),
        tree: None,
        dir: None,
        foreign: false,
        foreign_edited_after: false,
        wrong_checkout: None,
        branch: None,
    }
}

fn turn_plans(messages: &[Message], running: &std::collections::HashSet<String>) -> TurnPlans {
    turn_plans_with_models(messages, &[], running)
}

fn turn_plans_with_models(
    messages: &[Message],
    turn_models: &[xade_core::TurnModel],
    running: &std::collections::HashSet<String>,
) -> TurnPlans {
    let mut changes = crate::chat::changes_summary::ChangesCache::default();
    let mut cards = crate::chat::result_card::ResultCardCache::default();
    let turn_files = Default::default();
    let media = MediaCache::default();
    TurnPlans::new(
        messages,
        false,
        std::path::Path::new("/tmp"),
        ProviderId::Claude,
        turn_models,
        &media,
        &mut TurnCaches {
            changes: &mut changes,
            result_cards: &mut cards,
            turn_files: &turn_files,
            turn_checks: &Default::default(),
            running,
        },
    )
}

/// A no-file turn with one shell check and `reply`.
fn no_file_check_turn(
    prompt: &str,
    command: &str,
    output: &str,
    failed: bool,
    reply: &str,
) -> Vec<Message> {
    let id = format!("c-{}", uuid::Uuid::new_v4());
    let payload = serde_json::json!({ "command": command }).to_string();
    let mut result = msg(Role::ToolResult, output, Some(("Bash", &id)), None);
    result.is_error = failed;
    vec![
        msg(Role::User, prompt, None, None),
        msg(Role::ToolCall, "", Some(("Bash", &id)), Some(&payload)),
        result,
        msg(Role::Assistant, reply, None, None),
    ]
}

#[test]
fn a_background_check_gets_a_card_without_changed_files() {
    use xade_proof::CheckStatus;
    let mut data = crate::chat::result_card::TurnResultData {
        reported: true,
        ..Default::default()
    };
    assert_eq!(card_kind(false, false, &data, false), None);
    data.background = true;
    data.checks = vec![test_check_row(CheckStatus::Running, None)];
    for reported in [true, false] {
        data.reported = reported;
        assert_eq!(
            card_kind(false, false, &data, false),
            Some(TurnCardKind::Full),
            "reported: {reported}"
        );
    }
}

#[test]
fn card_kind_treats_ran_checks_as_a_full_card() {
    use crate::chat::result_card::TurnResultData;
    use xade_proof::CheckStatus;
    let data = |checks: Vec<xade_proof::CheckRow>, reported: bool| TurnResultData {
        checks,
        reported,
        ..Default::default()
    };
    for status in [
        CheckStatus::Passed,
        CheckStatus::Failed,
        CheckStatus::Running,
    ] {
        assert_eq!(
            card_kind(
                false,
                false,
                &data(vec![test_check_row(status, None)], false),
                false
            ),
            Some(TurnCardKind::Full),
            "no files, {status:?}"
        );
    }
    assert_eq!(
        card_kind(
            false,
            false,
            &data(vec![test_check_row(CheckStatus::NotRun, None)], true),
            false
        ),
        None,
        "no files, only skipped"
    );
    assert_eq!(
        card_kind(
            false,
            false,
            &data(vec![test_check_row(CheckStatus::NotConfirmed, None)], true),
            false
        ),
        None,
        "no files, only an unobserved reported pass"
    );
    assert_eq!(
        card_kind(
            false,
            false,
            &data(
                vec![test_check_row(CheckStatus::NotConfirmed, Some("c1"))],
                true
            ),
            false
        ),
        Some(TurnCardKind::Full),
        "no files, a not-confirmed row with an observed call"
    );
    assert_eq!(
        card_kind(
            true,
            false,
            &data(vec![test_check_row(CheckStatus::Passed, None)], true),
            false
        ),
        Some(TurnCardKind::Full),
        "docs-only turn with a check that ran"
    );
    assert_eq!(
        card_kind(
            true,
            false,
            &data(vec![test_check_row(CheckStatus::NotRun, None)], true),
            false
        ),
        Some(TurnCardKind::Row),
        "docs-only turn with only skipped checks"
    );
    assert_eq!(
        card_kind(true, false, &data(Vec::new(), false), false),
        Some(TurnCardKind::Framed),
        "docs-only turn without checks"
    );
}

#[test]
fn a_no_file_turn_that_ran_checks_takes_the_full_card_from_an_older_one() {
    use egui_kittest::kittest::Queryable;
    let mut messages = edited_turn(
        "code",
        "/tmp/a.rs",
        "e1",
        "done\n\n```checks\npass | lint | Lint | cargo lint\n```",
    );
    let second_start = messages.len();
    messages.extend(no_file_check_turn(
        "check",
        "cargo test",
        "test result: ok. 1 passed; 0 failed",
        false,
        "done\n\n```checks\npass | tests | Tests | cargo test\n```",
    ));
    let plans = turn_plans(&messages, &Default::default());
    assert_eq!(plans.cards().count(), 2);
    assert_eq!(plans.of_message(0).unwrap().kind, Some(TurnCardKind::Row));
    assert_eq!(
        plans.of_message(second_start).unwrap().kind,
        Some(TurnCardKind::Full)
    );
    let h = card_harness(vm(messages));
    assert!(
        h.query_by_label("1 not confirmed").is_some(),
        "older Row keeps its result"
    );
    assert!(
        h.query_by_label("1 passed").is_some(),
        "new Full card has the new result"
    );
    assert_eq!(
        h.get_all_by_label(crate::i18n::EN.chat.result_show_checks_files)
            .count(),
        2
    );

    // A no-file turn that only restates an unobserved pass leaves the code card full.
    let mut messages = edited_turn(
        "code",
        "/tmp/a.rs",
        "e1",
        "done\n\n```checks\npass | lint | Lint | cargo lint\n```",
    );
    let second_start = messages.len();
    messages.extend([
        msg(Role::User, "check", None, None),
        msg(
            Role::Assistant,
            "done\n\n```checks\npass | tests | Tests | cargo test\n```",
            None,
            None,
        ),
    ]);
    let plans = turn_plans(&messages, &Default::default());
    assert_eq!(plans.cards().count(), 1);
    assert_eq!(plans.of_message(0).unwrap().kind, Some(TurnCardKind::Full));
    assert_eq!(plans.of_message(second_start).unwrap().kind, None);
    let h = card_harness(vm(messages));
    assert!(h.query_by_label("1 not confirmed").is_some());
    assert!(h.query_by_label("1 passed").is_none());
}

#[test]
fn an_older_no_file_turn_with_observed_checks_demotes_to_a_row() {
    use egui_kittest::kittest::Queryable;
    let mut messages = no_file_check_turn(
        "test",
        "cargo test",
        "test result: ok. 1 passed; 0 failed",
        false,
        "done",
    );
    let second_start = messages.len();
    messages.extend(edited_turn("code", "/tmp/a.rs", "e1", "done again"));
    let plans = turn_plans(&messages, &Default::default());
    assert_eq!(plans.of_message(0).unwrap().kind, Some(TurnCardKind::Row));
    assert_eq!(
        plans.of_message(second_start).unwrap().kind,
        Some(TurnCardKind::Full)
    );
    let h = card_harness(vm(messages));
    assert!(
        h.query_by_label("1 passed").is_some(),
        "older row keeps its checks"
    );
    assert!(
        h.query_by_label("No checks reported").is_some(),
        "new full card"
    );
    assert_eq!(
        h.get_all_by_label(crate::i18n::EN.chat.result_show_checks_files)
            .count(),
        2,
        "the older card is a checks row, never a files-only row"
    );
}

#[test]
fn a_no_file_full_card_has_no_review_button_or_files_section() {
    use egui_kittest::kittest::Queryable;
    let t = &crate::i18n::EN.chat;
    let messages = no_file_check_turn(
        "go",
        "cargo test",
        "test result: FAILED. 1 failed",
        true,
        "done\n\n```checks\nfail | tests | Tests | cargo test\n```",
    );
    let mut v = vm(messages);
    v.reviewers = vec![(ProviderId::Codex, "Codex")];
    let mut h = card_harness(v);
    assert!(h.query_by_label("1 failed").is_some());
    assert!(h.query_by_label("Review with another model").is_none());
    assert!(!h.query_all_by_label_contains("0 files").next().is_some());
    let card = h
        .output()
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Rect(rect) if rect.fill == crate::settings::theme::card_fill() => {
                Some(rect.rect)
            }
            _ => None,
        })
        .max_by(|a, b| a.height().total_cmp(&b.height()))
        .expect("card frame");
    assert!(
        card.height()
            >= crate::chat::changes_summary::CARD_ROW_HEIGHT + crate::chat::vessel::space(),
        "the full card draws its vessel: {card:?}"
    );
    h.get_by_label(t.result_show_checks_files).click();
    h.run_steps(2);
    assert!(h
        .query_by_label(&(t.checks_run_local_tip)("tests", "cargo test"))
        .is_some());
    assert!(h.query_by_label_contains("files changed").is_none());
    assert!(h.query_by_label(t.result_hide_checks_files).is_some());
}

#[test]
fn a_hidden_one_shot_check_reply_updates_the_same_turn_in_place() {
    use egui_kittest::kittest::Queryable;
    let mut messages = edited_turn("fix", "/tmp/a.rs", "e1", "done\n\n```checks\noff\n```");
    let id = "hidden-checks";
    let payload = serde_json::json!({ "command": "cargo test" }).to_string();
    messages.push(msg(Role::ToolCall, "", Some(("Bash", id)), Some(&payload)));
    messages.push(msg(
        Role::ToolResult,
        "test result: ok. 1 passed; 0 failed",
        Some(("Bash", id)),
        None,
    ));
    messages.push(msg(
        Role::Assistant,
        "done\n\n```checks\npass | tests | Tests | cargo test\n```",
        None,
        None,
    ));
    let plans = turn_plans(&messages, &Default::default());
    assert_eq!(
        plans.cards().count(),
        1,
        "the one-shot reply joins the same turn"
    );
    assert_eq!(plans.of_message(0).unwrap().kind, Some(TurnCardKind::Full));
    assert!(plans.of_message(0).unwrap().hide_checks);
    let h = card_harness(vm(messages));
    assert!(h.query_by_label("1 passed").is_some());
    assert!(h.query_by_label("Checks off").is_none());
}

#[test]
fn an_older_background_check_keeps_its_row_without_a_report() {
    let edit = |id: &str| {
        let input = r#"{"file_path":"/tmp/a.rs","old_string":"a","new_string":"b"}"#;
        [
            msg(Role::ToolCall, "", Some(("Edit", id)), Some(input)),
            msg(Role::ToolResult, "ok", Some(("Edit", id)), Some("{}")),
        ]
    };
    let mut messages = vec![msg(Role::User, "build", None, None)];
    messages.extend(edit("e1"));
    messages.extend([
        msg(
            Role::ToolCall,
            "",
            Some(("Bash", "c1")),
            Some(r#"{"command":"cargo test"}"#),
        ),
        msg(
            Role::ToolResult,
            "",
            Some(("Bash", "c1")),
            Some(r#"{"backgroundTaskId":"b1"}"#),
        ),
        msg(Role::Assistant, "started", None, None),
        msg(Role::User, "again", None, None),
    ]);
    messages.extend(edit("e2"));
    messages.push(msg(Role::Assistant, "done", None, None));
    let mut changes = crate::chat::changes_summary::ChangesCache::default();
    let mut cards = crate::chat::result_card::ResultCardCache::default();
    let turn_files = Default::default();
    let plans = TurnPlans::new(
        &messages,
        false,
        std::path::Path::new("/tmp"),
        ProviderId::Claude,
        &[],
        &MediaCache::default(),
        &mut TurnCaches {
            changes: &mut changes,
            result_cards: &mut cards,
            turn_files: &turn_files,
            turn_checks: &Default::default(),
            running: &Default::default(),
        },
    );
    assert_eq!(plans.cards().count(), 2);
    // A files-only card (`Framed`) would leave the checks to the message.
    assert!(plans.of_message(0).unwrap().hide_checks);
}

#[test]
fn clicking_a_check_row_opens_its_output_in_a_single_session() {
    use egui_kittest::kittest::Queryable;
    let output = "test result: ok. 3 passed; 0 failed";
    let messages = checks_turn(
        "pass | tests | Tests | cargo test",
        &[("cargo test", output, false)],
    );
    let mut h = card_harness(vm(messages));
    h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
        .click();
    h.run_steps(2);
    h.get_by_label_contains("Passed  tests").click();
    h.run_steps(2);
    assert_eq!(
        crate::chat::checks::take_open_scripts(&h.ctx),
        vec![(
            "output.txt".to_string(),
            format!("$ cargo test\n\n{output}")
        )]
    );
}

fn sample_local_check_error(prompt: Option<String>) -> crate::app::local_check::LocalCheckError {
    crate::app::local_check::LocalCheckError {
        name: "tests".into(),
        message: "Could not run tests: command not found".into(),
        prompt,
    }
}

fn flush_env<'a>(
    tx: &'a tokio::sync::mpsc::UnboundedSender<xade_runtime::ManagerCmd>,
    media: &'a MediaCache,
) -> crate::workspace::Env<'a> {
    let bridge: &'static crate::app::Bridge = Box::leak(Box::new(crate::app::Bridge::for_test()));
    crate::workspace::Env {
        presnap: None,
        member_checks: None,
        workspace_last_edit: None,
        app_started_at: OffsetDateTime::UNIX_EPOCH,
        checks_loading: false,
        bridge,
        take_local_prints: false,
        cmd_tx: tx,
        providers: &[],
        fork_targets: &[],
        send_mode: crate::settings::config::SendMode::Queue,
        send_on_enter: false,
        break_all: true,
        ide_context: None,
        focused: false,
        media,
    }
}

#[test]
fn closing_a_running_card_auto_opens_when_the_local_check_error_arrives() {
    use egui_kittest::kittest::Queryable;
    let messages = checks_turn(
        "fail | tests | Tests | cargo test",
        &[("cargo test", "test result: FAILED. 1 failed", true)],
    );
    let mut h = card_harness(vm(messages));
    let t = &crate::i18n::EN.chat;
    assert!(h.query_by_label(t.result_show_checks_files).is_some());
    h.state_mut().vm.local_check_error = Some(sample_local_check_error(Some(
        crate::chat::checks::run_check_prompt("tests", "cargo test"),
    )));
    h.run_steps(3);
    assert!(h.query_by_label(t.result_hide_checks_files).is_some());
    assert!(h
        .query_by_label("Could not run tests: command not found")
        .is_some());
}

#[test]
fn ask_agent_runs_one_prompt_in_a_single_chat_and_spins_the_row() {
    use egui_kittest::kittest::Queryable;
    let messages = checks_turn(
        "fail | tests | Tests | cargo test",
        &[("cargo test", "test result: FAILED. 1 failed", true)],
    );
    let mut v = vm(messages);
    let prompt = crate::chat::checks::run_check_prompt("tests", "cargo test");
    v.local_check_error = Some(sample_local_check_error(Some(prompt.clone())));
    let mut h = card_harness(v);
    h.get_by_label("Ask agent to run it").click();
    h.run_steps(2);
    assert!(h.state().vm.local_check_error.is_none());
    assert_eq!(
        h.state().vm.ask_agent,
        Some((prompt.clone(), vec!["tests".to_string()]))
    );
    assert!(h.state().vm.fix_failed.is_none());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let media = MediaCache::default();
    let env = flush_env(&tx, &media);
    crate::windows::session::flush_checks_actions(&mut h.state_mut().vm, &env);
    h.run_steps(2);
    assert_eq!(h.state().vm.running_checks, vec!["tests".to_string()]);
    assert!(h.state().vm.local_check_error.is_none());
    assert_eq!(
        h.query_all_by_label("Running").count(),
        1,
        "the row spins while the agent runs it"
    );
    match rx.try_recv().expect("one Send") {
        xade_runtime::ManagerCmd::Send { text, .. } => assert_eq!(text, prompt),
        _ => panic!("not Send"),
    }
    assert!(rx.try_recv().is_err(), "only one prompt");
    let users: Vec<_> = h
        .state()
        .vm
        .messages
        .iter()
        .filter(|m| m.role == Role::User)
        .collect();
    assert_eq!(users.len(), 2, "the visible prompt joins the user turn");
}

#[test]
fn ask_agent_sends_one_multi_prompt_to_the_member_and_spins_the_row() {
    use egui_kittest::kittest::Queryable;
    let messages = checks_turn(
        "fail | tests | Tests | cargo test",
        &[("cargo test", "test result: FAILED. 1 failed", true)],
    );
    let mut v = vm(messages);
    let multi_id = xade_core::MultiSessionId::new();
    v.session.multi_session_id = Some(multi_id);
    v.session.agent_handle = Some("opus-1".into());
    let prompt = crate::chat::checks::run_check_prompt("tests", "cargo test");
    v.local_check_error = Some(sample_local_check_error(Some(prompt.clone())));
    let mut h = card_harness(v);
    h.get_by_label("Ask agent to run it").click();
    h.run_steps(2);
    assert!(h.state().vm.local_check_error.is_none());
    assert_eq!(
        h.state().vm.ask_agent,
        Some((prompt.clone(), vec!["tests".to_string()]))
    );
    assert!(h.state().vm.fix_failed.is_none());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let media = MediaCache::default();
    let env = flush_env(&tx, &media);
    crate::windows::session::flush_checks_actions(&mut h.state_mut().vm, &env);
    h.run_steps(2);
    assert_eq!(h.state().vm.running_checks, vec!["tests".to_string()]);
    assert!(h
        .state()
        .vm
        .messages
        .iter()
        .all(|m| m.role != Role::User || m.content_text != prompt));
    assert_eq!(
        h.query_all_by_label("Running").count(),
        1,
        "the member's row spins while it runs"
    );
    match rx.try_recv().expect("one SendMulti") {
        xade_runtime::ManagerCmd::SendMulti {
            multi_id: sent_id,
            text,
            ..
        } => {
            assert_eq!(sent_id, multi_id);
            assert_eq!(text, format!("@opus-1: {prompt}"));
        }
        _ => panic!("not SendMulti"),
    }
    assert!(rx.try_recv().is_err(), "only one prompt");
}

#[test]
fn fix_failed_drafts_the_prompt_without_sending_and_keeps_the_error() {
    use egui_kittest::kittest::Queryable;
    let messages = checks_turn(
        "fail | tests | Tests | cargo test",
        &[("cargo test", "test result: FAILED. 1 failed", true)],
    );
    let mut v = vm(messages);
    let error = sample_local_check_error(Some("Run this check".into()));
    v.local_check_error = Some(error);
    let mut h = card_harness(v);
    let t = &crate::i18n::EN.chat;
    if h.query_by_label(t.result_show_checks_files).is_some() {
        h.get_by_label(t.result_show_checks_files).click();
        h.run_steps(2);
    }
    h.get_by_label(t.checks_fix_failed).click();
    h.run_steps(2);
    let Some(prompt) = h.state().vm.fix_failed.clone() else {
        panic!("no drafted prompt");
    };
    assert!(prompt.starts_with("Fix these failed checks:\n- tests: `cargo test`\n\n"));
    assert!(h.state().vm.local_check_error.is_some(), "error stays");
    assert!(h.state().vm.running_checks.is_empty(), "nothing is running");
    assert!(h.state().vm.ask_agent.is_none(), "nothing is sent");
    assert!(h
        .state()
        .vm
        .messages
        .iter()
        .all(|m| m.role != Role::User || m.content_text != prompt));
    crate::windows::session::flush_fix_failed_draft(&mut h.state_mut().vm);
    assert_eq!(h.state().vm.input, prompt);
    assert!(h.state().vm.focus_input);
    assert!(h.state().vm.local_check_error.is_some());
}

#[test]
fn fix_failed_keeps_an_existing_draft_and_a_second_click_does_not_duplicate() {
    use egui_kittest::kittest::Queryable;
    let messages = || {
        checks_turn(
            "fail | tests | Tests | cargo test",
            &[("cargo test", "test result: FAILED. 1 failed", true)],
        )
    };
    let mut v = vm(messages());
    v.input = "my draft".into();
    let mut h = card_harness(v);
    let t = &crate::i18n::EN.chat;
    if h.query_by_label(t.result_show_checks_files).is_some() {
        h.get_by_label(t.result_show_checks_files).click();
        h.run_steps(2);
    }
    h.get_by_label(t.checks_fix_failed).click();
    h.run_steps(2);
    let Some(prompt) = h.state().vm.fix_failed.clone() else {
        panic!("no drafted prompt");
    };
    crate::windows::session::flush_fix_failed_draft(&mut h.state_mut().vm);
    assert_eq!(h.state().vm.input, format!("my draft\n\n{prompt}"));
    assert!(h.state().vm.focus_input);
    h.get_by_label(t.checks_fix_failed).click();
    h.run_steps(2);
    crate::windows::session::flush_fix_failed_draft(&mut h.state_mut().vm);
    assert_eq!(h.state().vm.input, format!("my draft\n\n{prompt}"));
    assert_eq!(h.state().vm.input.matches(&prompt).count(), 1);
}

#[test]
fn ask_agent_and_fix_failed_hide_outside_the_idle_state() {
    use egui_kittest::kittest::Queryable;
    let messages = || {
        checks_turn(
            "fail | tests | Tests | cargo test",
            &[("cargo test", "test result: FAILED. 1 failed", true)],
        )
    };
    for status in [SessionStatus::Error("boom".into()), SessionStatus::Starting] {
        let mut v = vm(messages());
        v.status = status.clone();
        v.local_check_error = Some(sample_local_check_error(Some(
            crate::chat::checks::run_check_prompt("tests", "cargo test"),
        )));
        let h = card_harness(v);
        assert!(
            h.query_by_label_contains("Could not run tests").is_some(),
            "no error for {status:?}"
        );
        assert!(h.query_by_label("Ask agent to run it").is_none());
        assert!(h.query_by_label("Fix failed").is_none());
    }
    let mut v = vm(messages());
    v.running_checks = vec!["build".into()];
    v.local_check_error = Some(sample_local_check_error(Some(
        crate::chat::checks::run_check_prompt("tests", "cargo test"),
    )));
    let h = card_harness(v);
    assert!(h.query_by_label_contains("Could not run tests").is_some());
    assert!(h.query_by_label("Ask agent to run it").is_none());
    assert!(h.query_by_label("Fix failed").is_none());

    let mut v = vm(messages());
    v.local_check = Some(crate::app::local_check::RunningLocalCheck {
        id: "run".into(),
        name: "tests".into(),
        command: "cargo test".into(),
        cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        pid: std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0)),
        was_failed: true,
    });
    v.local_check_error = Some(sample_local_check_error(Some(
        crate::chat::checks::run_check_prompt("tests", "cargo test"),
    )));
    let h = card_harness(v);
    assert!(h.query_by_label("Ask agent to run it").is_none());
    assert!(h.query_by_label("Fix failed").is_none());

    let mut v = vm(messages());
    v.local_check_error = Some(sample_local_check_error(None));
    let h = card_harness(v);
    assert!(h.query_by_label("Ask agent to run it").is_none());
    assert!(h.query_by_label("Fix failed").is_some());
}

#[test]
fn triggered_by_footer_names_each_cards_own_model() {
    use egui_kittest::kittest::Queryable;
    let base = OffsetDateTime::UNIX_EPOCH + time::Duration::seconds(1_000);
    let at1 = base + time::Duration::seconds(100);
    let at2 = base + time::Duration::seconds(200);
    let mut first = no_file_check_turn(
        "check one",
        "cargo test",
        "test result: ok. 1 passed; 0 failed",
        false,
        "done\n\n```checks\npass | tests | Tests | cargo test\n```",
    );
    first.last_mut().unwrap().created_at = at1;
    let mut second = no_file_check_turn(
        "check two",
        "cargo test",
        "test result: ok. 2 passed; 0 failed",
        false,
        "done again\n\n```checks\npass | tests | Tests | cargo test\n```",
    );
    second.last_mut().unwrap().created_at = at2;
    let second_start = first.len();
    let mut messages = first;
    messages.extend(second);
    let model1_at = at1 + time::Duration::seconds(61);
    let model2_at = at2 + time::Duration::seconds(61);
    let models = vec![
        xade_core::TurnModel {
            provider_id: ProviderId::Claude,
            model_id: "claude-opus-4-1".into(),
            created_at: model1_at,
        },
        xade_core::TurnModel {
            provider_id: ProviderId::Claude,
            model_id: "claude-sonnet-4-5".into(),
            created_at: model2_at,
        },
    ];
    let plans = turn_plans_with_models(&messages, &models, &Default::default());
    assert_eq!(
        plans.of_message(0).unwrap().triggered_by,
        Some((ProviderId::Claude, "claude-opus-4-1".into(), model1_at))
    );
    assert_eq!(
        plans.of_message(second_start).unwrap().triggered_by,
        Some((ProviderId::Claude, "claude-sonnet-4-5".into(), model2_at))
    );

    let mut v = vm(messages);
    v.turn_models = models;
    let mut h = card_harness(v);
    let t = &crate::i18n::EN.chat;
    h.get_all_by_label(t.result_show_checks_files)
        .next()
        .unwrap()
        .click();
    h.run_steps(2);
    h.get_by_label(t.result_show_checks_files).click();
    h.run_steps(2);
    assert_eq!(
        h.get_all_by_label(&(t.checks_triggered_by_tip)("Claude", "claude-opus-4-1"))
            .count(),
        1
    );
    assert_eq!(
        h.get_all_by_label(&(t.checks_triggered_by_tip)("Claude", "claude-sonnet-4-5"))
            .count(),
        1
    );
    let (_, full1, date1) = time_labels(model1_at, &chrono::Local).unwrap();
    let (_, _, date2) = time_labels(model2_at, &chrono::Local).unwrap();
    assert_eq!(h.get_all_by_label(&date1).count(), 1);
    assert_eq!(h.get_all_by_label(&date2).count(), 1);
    let time = h.get_by_label(&date1);
    h.hover_at(time.rect().center());
    h.run_steps(45);
    fn collect_text(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.galley.text().to_string()),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_text(shape, out);
                }
            }
            _ => {}
        }
    }
    let mut texts = Vec::new();
    for clipped in &h.output().shapes {
        collect_text(&clipped.shape, &mut texts);
    }
    assert!(
        texts.iter().any(|text| text.contains(&full1)),
        "the footer clock shows the full date on hover: {texts:?}"
    );
    let visible1 = (t.checks_triggered_by)("claude-opus-4-1");
    assert!(
        texts.iter().any(|text| text == &visible1),
        "the footer row shows the model without the CLI name: {texts:?}"
    );
    let tip1 = (t.checks_triggered_by_tip)("Claude", "claude-opus-4-1");
    let label = h.get_by_label(&tip1);
    h.hover_at(label.rect().center());
    h.run_steps(45);
    let mut texts = Vec::new();
    for clipped in &h.output().shapes {
        collect_text(&clipped.shape, &mut texts);
    }
    assert!(
        texts.iter().any(|text| text.contains(&tip1)),
        "the footer row tooltip names the CLI: {texts:?}"
    );
}

#[test]
fn playing_a_check_keeps_the_triggered_by_footer() {
    use egui_kittest::kittest::Queryable;
    let base = OffsetDateTime::UNIX_EPOCH + time::Duration::seconds(1_000);
    let at = base + time::Duration::seconds(100);
    let mut messages = no_file_check_turn(
        "check",
        "cargo test",
        "test result: FAILED. 1 failed",
        true,
        "done\n\n```checks\nfail | tests | Tests | cargo test\n```",
    );
    messages.last_mut().unwrap().created_at = at;
    let model_at = at + time::Duration::seconds(61);
    let models = vec![xade_core::TurnModel {
        provider_id: ProviderId::Claude,
        model_id: "opus-4".into(),
        created_at: model_at,
    }];
    let mut v = vm(messages);
    v.turn_models = models;
    let mut h = card_harness(v);
    let t = &crate::i18n::EN.chat;
    h.get_by_label(t.result_show_checks_files).click();
    h.run_steps(2);
    let footer = (t.checks_triggered_by_tip)("Claude", "opus-4");
    let (_, _, date_time) = time_labels(model_at, &chrono::Local).unwrap();
    assert_eq!(h.get_all_by_label(&footer).count(), 1);
    assert_eq!(h.get_all_by_label(&date_time).count(), 1);
    h.get_by_label(&(t.checks_run_local_tip)("tests", "cargo test"))
        .click();
    h.run_steps(2);
    assert!(h.state().vm.run_local_check.is_some());
    assert_eq!(
        h.get_all_by_label(&footer).count(),
        1,
        "Play leaves the turn's model footer alone"
    );
    assert_eq!(
        h.get_all_by_label(&date_time).count(),
        1,
        "Play leaves the turn's footer time alone"
    );
}

#[test]
fn an_attached_path_is_no_heading() {
    for heading in ["# One", "  ###### Six", "##", "#\tTab"] {
        assert!(bubble::is_heading(heading), "{heading:?}");
    }
    for other in [
        "#shot.png",
        "#\"my shot.png\"",
        "####### Seven",
        "a # b",
        "",
    ] {
        assert!(!bubble::is_heading(other), "{other:?}");
    }
}
