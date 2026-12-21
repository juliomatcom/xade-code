//! Unit tests of `conversation`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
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
        usage: UsageTotals::default(),
        created_at: now,
        updated_at: now,
        multi_session_id: None,
        agent_handle: None,
        schedule_status: None,
        archived: false,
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
        cwd: "/tmp".into(),
        active_repo: None,
        status: SessionStatus::Idle,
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
        turn_base: None,
        turn_snapshotting: false,
        rewind: Default::default(),
        computer_on: false,
        computer_waits: false,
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
        fork_preparing: false,
        review_running: None,
        review_cancelling: false,
        review_pick: None,
        reviewers: Vec::new(),
        provider_names: Vec::new(),
        renaming: None,
        scroll_to_end: false,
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
                egui::vec2(WIDTH, HEIGHT),
            )),
            ..Default::default()
        };
        let out = ctx.run_pass(input, |ctx| {
            egui::Window::new("w")
                .title_bar(false)
                .fixed_size([WIDTH - 20.0, HEIGHT - 1000.0])
                .show(ctx, |ui| show(ui, vm, &mut cache, &Default::default(), &[]));
        });
        out.drop_without_applying_deltas();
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
                    show(ui, &mut v, &mut cache, &Default::default(), &[])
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
            show(ui, vm, &mut cache, &Default::default(), &[]);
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
            show(ui, vm, &mut cache, &Default::default(), &[]);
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
            show(ui, v, &mut cache, &Default::default(), &[]);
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
        ("14:32".to_string(), "Thu 26 Nov 2026, 14:32:08".to_string())
    );
    let plus2 = chrono::FixedOffset::east_opt(2 * 3600).unwrap();
    let (clock, full) = time_labels(at, &plus2).unwrap();
    assert_eq!(
        (clock.as_str(), full.as_str()),
        ("16:32", "Thu 26 Nov 2026, 16:32:08")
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
    let (clock, _) = time_labels(rows[0].created_at, &chrono::Local).unwrap();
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
            show(ui, &mut v, &mut cache, &Default::default(), &[]);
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
        show(ui, &mut v, &mut cache, &media, &[]);
    });
    // Scrolling up through the history, after the warm-up frames settle at the bottom.
    crate::bench::frames_with(
        "chat 500 messages, scrolling",
        size,
        |frame| crate::bench::wheel(size, if frame < 20 { 0.0 } else { 300.0 }),
        |ui| {
            show(ui, &mut v, &mut cache, &media, &[]);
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
            show(ui, &mut v, &mut cache, &Default::default(), &[]);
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
            show(ui, v, &mut cache, &Default::default(), &[]);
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
    let card = find("1 file changed in the working tree");
    let body = find("Bug at a.rs:3.");
    assert!(name.top() < body.top() && badge.top() < body.top());
    assert!(
        card.top() < name.top(),
        "the card ends the turn, above the review"
    );
    assert_eq!(
        shapes
            .iter()
            .filter(|(t, _)| t.contains("file changed in the working tree"))
            .count(),
        1
    );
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

#[test]
fn the_card_review_button_is_offered_only_with_reviewers() {
    let reply = msg(Role::Assistant, "done", None, None);
    let changes = crate::chat::turn_files::TurnChanges {
        files: vec![crate::chat::turn_files::TurnFile {
            path: "/tmp/a.rs".into(),
            added: 1,
            removed: 0,
            old: String::new(),
            new: "x\n".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let buttons = |reviewers: Vec<(ProviderId, &'static str)>, running: Option<ProviderId>| {
        let mut v = vm(vec![msg(Role::User, "go", None, None), reply.clone()]);
        v.turn_files.insert(reply.id, changes.clone());
        v.reviewers = reviewers;
        v.review_running = running;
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
        let mut glyphs = 0;
        for _ in 0..3 {
            let out = ctx.run_ui(input.clone(), |ui| {
                show(ui, &mut v, &mut cache, &Default::default(), &[]);
            });
            glyphs = 0;
            fn count(s: &egui::Shape, n: &mut usize) {
                match s {
                    egui::Shape::Text(t) if t.galley.text() == crate::ui::icons::DIFF_REVIEW => {
                        *n += 1
                    }
                    egui::Shape::Vec(v) => v.iter().for_each(|c| count(c, n)),
                    _ => {}
                }
            }
            out.shapes.iter().for_each(|c| count(&c.shape, &mut glyphs));
            out.drop_without_applying_deltas();
        }
        glyphs
    };
    let with = vec![(ProviderId::Codex, "Codex")];
    assert_eq!(buttons(with.clone(), None), 1);
    assert_eq!(buttons(Vec::new(), None), 0, "no provider to ask");
    assert_eq!(buttons(with, Some(ProviderId::Codex)), 0, "one is running");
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
            show(ui, v, &mut cache, &Default::default(), &[]);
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
