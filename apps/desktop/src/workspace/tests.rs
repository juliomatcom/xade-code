//! Unit tests of `workspace`.

use super::*;
use crate::app::{DiffState, PendingPermission, SessionVm};
use crate::workspace::diff::model::DiffData;
use crate::workspace::layout::{LayoutNode, SplitDir};
use egui_commonmark::CommonMarkCache;
use std::path::Path;
use time::OffsetDateTime;
use xade_core::{
    Effort, Message, ProviderId, Role, Session, SessionStatus, UsageTotals, WorkspaceId,
};

fn msg(role: Role, text: &str, tool: Option<(&str, &str)>, payload: Option<&str>) -> Message {
    Message {
        id: uuid::Uuid::new_v4(),
        session_id: SessionId::new(),
        seq: 1,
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

fn vm() -> SessionVm {
    let now = OffsetDateTime::now_utc();
    let session = Session {
        origin: xade_core::SessionOrigin::default(),
        id: SessionId::new(),
        workspace_id: WorkspaceId::new(),
        provider_id: ProviderId::Claude,
        provider_session_id: None,
        title: "Fix the thing".into(),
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
    };
    let edit = r#"{"file_path":"/tmp/nope/a.rs","old_string":"a","new_string":"b"}"#;
    let patch = r#"{"structuredPatch":[{"oldStart":3,"newStart":3,"lines":["-a","+b"]}]}"#;
    SessionVm {
        session,
        main_cwd: "/tmp/nope".into(),
        cwd: "/tmp/nope".into(),
        worktree_exists: false,
        worktree_landing: false,
        worktree_removing: false,
        worktree_error: None,
        request_land: false,
        request_remove_worktree: false,
        active_repo: None,
        status: SessionStatus::NeedsApproval,
        pending_turn_start: false,
        background: 0,
        queued: Default::default(),
        messages: vec![
            msg(
                Role::User,
                "hello `code`\n\n```rust\nfn x() {}\n```",
                None,
                None,
            ),
            msg(
                Role::Assistant,
                "Sure:\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n```sh\nls",
                None,
                None,
            ),
            msg(
                Role::ToolCall,
                "",
                Some(("Bash", "t1")),
                Some(r#"{"command":"ls"}"#),
            ),
            msg(Role::ToolResult, "a.rs", Some(("Bash", "t1")), None),
            msg(Role::ToolCall, "", Some(("Edit", "t2")), Some(edit)),
            msg(Role::ToolResult, "ok", Some(("Edit", "t2")), Some(patch)),
            msg(
                Role::ToolCall,
                "",
                Some(("Write", "t3")),
                Some(r#"{"file_path":"/tmp/nope/b.txt","content":"x"}"#),
            ),
        ],
        live_text: "streaming ```".into(),
        pre_steer_assistant: Default::default(),
        thinking_tokens: Some(42),
        token_rate: None,
        ttft: None,
        status_text: None,
        pending_permission: Some(PendingPermission {
            request_id: "r".into(),
            tool_use_id: "t3".into(),
            tool_name: "Write".into(),
            input_json: String::new(),
            reviewable: false,
            question: None,
        }),
        input: "draft".into(),
        error: Some("boom".into()),
        path_links: Default::default(),
        rich_blocks: Default::default(),
        diff: DiffData::build("Edit", edit, Some(patch), Path::new("/tmp/nope")).map(|data| {
            DiffState {
                tool_use_id: "t2".into(),
                data,
            }
        }),
        changes: Default::default(),
        result_cards: Default::default(),
        check_state: xade_proof::CheckState::default(),
        shell_proxy_inactive: None,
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
        activity: Default::default(),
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

fn frame(ctx: &egui::Context, run: impl FnMut(&egui::Context)) {
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1400.0, 900.0),
        )),
        ..Default::default()
    };
    ctx.run_pass(input, run).drop_without_applying_deltas();
}

#[test]
fn tiled_windows_land_on_their_tiles_and_stay_there() {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let env = Env {
        presnap: None,
        member_checks: None,
        workspace_last_edit: None,
        app_started_at: time::OffsetDateTime::UNIX_EPOCH,
        checks_loading: false,
        bridge: &crate::app::Bridge::for_test(),
        take_local_prints: false,
        cmd_tx: &tx,
        providers: &[],
        fork_targets: &[],
        send_mode: SendMode::Queue,
        send_on_enter: false,
        break_all: true,
        ide_context: None,
        focused: false,
        media: &Default::default(),
    };
    let mut cache = CommonMarkCache::default();
    let area = Rect::from_min_size(egui::pos2(20.0, 50.0), egui::vec2(1200.0, 700.0));
    let tree = LayoutNode::from_rects(&[
        (
            PaneId(0),
            Rect::from_min_size(area.min, egui::vec2(600.0, 700.0)),
        ),
        (
            PaneId(1),
            Rect::from_min_size(area.min + egui::vec2(606.0, 0.0), egui::vec2(594.0, 340.0)),
        ),
        (
            PaneId(2),
            Rect::from_min_size(
                area.min + egui::vec2(606.0, 360.0),
                egui::vec2(594.0, 340.0),
            ),
        ),
    ])
    .expect("three panes");
    let tiles: Vec<Rect> = tree.rects(area, GAP).into_iter().map(|(_, r)| r).collect();
    let mut vms: Vec<SessionVm> = (0..3).map(|_| vm()).collect();
    for f in 0..6 {
        frame(&ctx, |ctx| {
            for (i, vm) in vms.iter_mut().enumerate() {
                let applying = (f == 0).then_some(tiles[i]);
                let win = window(
                    pane_win_id(PaneId(i as u64)),
                    theme::bg_window(),
                    false,
                    false,
                    false,
                    area,
                    applying,
                    area.min,
                );
                let resp = win.show(ctx, |ui| {
                    session::show(ui, vm, &mut cache, &env);
                });
                let rect = resp.map(|r| r.response.rect).unwrap_or(Rect::NOTHING);
                if f >= 2 {
                    assert!(
                        !differs(rect, tiles[i]),
                        "frame {f} window {i}: {rect:?} vs {:?}",
                        tiles[i]
                    );
                }
            }
        });
    }
}

#[test]
fn session_view_renders_banner_modal_and_a_collapsed_window() {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let env = Env {
        presnap: None,
        member_checks: None,
        workspace_last_edit: None,
        app_started_at: time::OffsetDateTime::UNIX_EPOCH,
        checks_loading: false,
        bridge: &crate::app::Bridge::for_test(),
        take_local_prints: false,
        cmd_tx: &tx,
        providers: &[],
        fork_targets: &[],
        send_mode: SendMode::Queue,
        send_on_enter: false,
        break_all: true,
        ide_context: None,
        focused: false,
        media: &Default::default(),
    };
    let mut cache = CommonMarkCache::default();
    let mut v = vm();
    let area = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 700.0));
    for f in 0..4 {
        // The last frame is a collapsed pane: its window shows no content.
        let collapsed = f == 3;
        frame(&ctx, |ctx| {
            let win = window(
                pane_win_id(PaneId(0)),
                theme::bg_window(),
                false,
                collapsed,
                false,
                area,
                None,
                area.min,
            );
            win.show(ctx, |ui| {
                if !collapsed {
                    session::show(ui, &mut v, &mut cache, &env);
                }
            });
            let _ = diff_modal_for(ctx, v.session.id, &mut v, &env);
        });
    }
}

/// Runs `n` frames of the workspace over a `screen`-sized area.
fn run_workspace(ctx: &egui::Context, app: &mut App, screen: Rect, n: usize) {
    for _ in 0..n {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        ctx.run_ui(input, |ui| show(app, ui))
            .drop_without_applying_deltas();
    }
}

fn test_app(rt: &tokio::runtime::Runtime, ctx: &egui::Context) -> (App, PathBuf) {
    let dir = std::env::temp_dir().join(format!("xade-ws-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let app = App::for_test(ctx, rt.handle().clone(), &dir.join("workspace.db"));
    (app, dir)
}

#[test]
fn windows_open_in_their_own_panes_and_tabs_share_one() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let (mut app, dir) = test_app(&rt, &ctx);
    let (s1, s2) = (vm(), vm());
    let (id1, id2) = (s1.session.id, s2.session.id);
    app.sessions.insert(id1, s1);
    app.sessions.insert(id2, s2);
    let e = app.editors.create(None, "# hi\n".into());
    app.focus(WindowKind::Session(id1));
    app.request_new_window(None);
    app.focus(WindowKind::Editor(e));
    app.request_new_window(None);
    app.focus(WindowKind::Session(id2));
    let order = [
        WindowKind::Session(id1),
        WindowKind::Editor(e),
        WindowKind::Session(id2),
    ];
    assert_eq!(app.layout.all_kinds().collect::<Vec<_>>(), order);
    assert_eq!(
        app.layout.panes.len(),
        3,
        "an open in new window splits the focused pane"
    );
    assert_eq!(app.focused(), Some(WindowKind::Session(id2)));
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    run_workspace(&ctx, &mut app, screen, 6);
    let rects: Vec<Rect> = app
        .layout
        .panes
        .iter()
        .map(|p| p.window_rect.expect("drawn"))
        .collect();
    let tree = app.layout.tree.as_ref().unwrap();
    for (id, tile) in tree.rects(screen, GAP) {
        let pane = app.layout.panes.iter().position(|p| p.id == id).unwrap();
        assert!(
            !differs(rects[pane], tile),
            "{id:?}: {:?} vs {tile:?}",
            rects[pane]
        );
    }
    // Closing the editor re-tiles the other two.
    app.request_close_editor(e);
    assert_eq!(app.layout.panes.len(), 2);
    assert!(app.tiling.auto);
    // Dragging a tab onto another pane makes them tabs of one pane that fills the area.
    let (from, to) = (app.layout.panes[0].id, app.layout.panes[1].id);
    let kind = app.layout.panes[0].tabs[0];
    assert!(app.layout.move_tab_to_pane(from, kind, to, None));
    app.tiling.retile();
    run_workspace(&ctx, &mut app, screen, 6);
    assert_eq!(app.layout.panes.len(), 1);
    let r = app.layout.panes[0].window_rect.expect("drawn");
    assert!(!differs(r, screen), "one pane fills the area: {r:?}");

    // A new window splits the focused pane: two panes side by side, ids in tree order.
    let e2 = app.editors.create(None, "x".into());
    let side = app
        .layout
        .open_in_new_window(WindowKind::Editor(e2), Some(SplitDir::Right));
    app.tiling.retile();
    run_workspace(&ctx, &mut app, screen, 6);
    assert_eq!(app.layout.panes.len(), 2);
    let left = app.layout.panes[0].window_rect.expect("left drawn");
    let right = app
        .layout
        .pane(side)
        .and_then(|p| p.window_rect)
        .expect("right drawn");
    assert!(left.right() <= right.left() && (left.width() - right.width()).abs() < 8.0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Runs one workspace frame with `events`.
fn workspace_frame(ctx: &egui::Context, app: &mut App, screen: Rect, events: Vec<egui::Event>) {
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
    };
    ctx.run_ui(input, |ui| show(app, ui))
        .drop_without_applying_deltas();
}

fn click_events(pos: egui::Pos2, button: egui::PointerButton) -> [Vec<egui::Event>; 3] {
    let btn = |pressed| egui::Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    [
        vec![egui::Event::PointerMoved(pos)],
        vec![btn(true)],
        vec![btn(false)],
    ]
}

/// Two editors side by side, drawn until they settle.
fn two_panes(
    rt: &tokio::runtime::Runtime,
    ctx: &egui::Context,
    screen: Rect,
) -> (App, PathBuf, [PaneId; 2]) {
    let (mut app, dir) = test_app(rt, ctx);
    let (e1, e2) = (
        app.editors.create(None, "one".into()),
        app.editors.create(None, "two".into()),
    );
    let p1 = app.layout.open_in_new_window(WindowKind::Editor(e1), None);
    let p2 = app
        .layout
        .open_in_new_window(WindowKind::Editor(e2), Some(SplitDir::Right));
    app.tiling.retile();
    run_workspace(ctx, &mut app, screen, 6);
    (app, dir, [p1, p2])
}

/// Presses at `from`, moves to `to` in steps, and releases there unless `release` is false.
fn drag_pointer(
    ctx: &egui::Context,
    app: &mut App,
    screen: Rect,
    from: egui::Pos2,
    to: egui::Pos2,
    release: bool,
) {
    let [hover, press, _] = click_events(from, egui::PointerButton::Primary);
    workspace_frame(ctx, app, screen, hover);
    workspace_frame(ctx, app, screen, press);
    for step in 1..=12 {
        let at = from + (to - from) * (step as f32 / 12.0);
        workspace_frame(ctx, app, screen, vec![egui::Event::PointerMoved(at)]);
    }
    if release {
        workspace_frame(
            ctx,
            app,
            screen,
            vec![egui::Event::PointerButton {
                pos: to,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        run_workspace(ctx, app, screen, 4);
    }
}

#[test]
fn dragging_a_tab_moves_it_between_panes_and_splits_its_own() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let (mut app, dir, [p1, p2]) = two_panes(&rt, &ctx, screen);
    let e1 = app.layout.pane(p1).unwrap().tabs[0];
    let e3 = WindowKind::Editor(app.editors.create(None, "three".into()));
    app.layout.focus_pane(p1);
    app.layout.add_tab(e3);
    app.tiling.retile();
    run_workspace(&ctx, &mut app, screen, 6);
    let rect = |app: &App, id| app.layout.pane(id).unwrap().window_rect.unwrap();
    let first_tab = rect(&app, p1).left_top() + egui::vec2(24.0, TAB_BAR_HEIGHT / 2.0);

    // Esc during the drag lets the tab go where it was.
    let target = rect(&app, p2).center();
    drag_pointer(&ctx, &mut app, screen, first_tab, target, false);
    assert!(app.tab_drag.is_some(), "the drag started");
    workspace_frame(
        &ctx,
        &mut app,
        screen,
        vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(app.tab_drag.is_none());
    let to = rect(&app, p2).center();
    workspace_frame(
        &ctx,
        &mut app,
        screen,
        vec![egui::Event::PointerButton {
            pos: to,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert_eq!(
        app.layout.pane_of(e1),
        Some(p1),
        "a cancelled drag moves nothing"
    );

    // Onto the middle of the other pane: it joins that pane's tabs.
    let first_tab = rect(&app, p1).left_top() + egui::vec2(24.0, TAB_BAR_HEIGHT / 2.0);
    let target = rect(&app, p2).center();
    drag_pointer(&ctx, &mut app, screen, first_tab, target, true);
    assert_eq!(app.layout.pane_of(e1), Some(p2));
    assert_eq!(app.layout.focused_kind(), Some(e1));
    assert!(app.tab_drag.is_none());
    assert_eq!(app.layout.pane(p1).unwrap().tabs, vec![e3]);

    // Onto the right edge of its own pane, which now has two tabs: a window of its own.
    let e2 = app.layout.pane(p2).unwrap().tabs[0];
    let first_tab = rect(&app, p2).left_top() + egui::vec2(24.0, TAB_BAR_HEIGHT / 2.0);
    let edge = egui::pos2(rect(&app, p2).right() - 10.0, rect(&app, p2).center().y);
    drag_pointer(&ctx, &mut app, screen, first_tab, edge, true);
    assert_eq!(app.layout.panes.len(), 3);
    assert_ne!(app.layout.pane_of(e2), Some(p2));
    assert_eq!(app.layout.pane_of(e1), Some(p2));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dragging_a_splitter_resizes_the_panes_and_keeps_tiling_on() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let (mut app, dir, [p1, p2]) = two_panes(&rt, &ctx, screen);
    let width = |app: &App, id| app.layout.pane(id).unwrap().window_rect.unwrap().width();
    let (before_left, before_right) = (width(&app, p1), width(&app, p2));
    let handle = app.layout.tree.as_ref().unwrap().splitters(screen, GAP)[0].clone();
    let start = handle.rect.center();
    let [hover, press, _] = click_events(start, egui::PointerButton::Primary);
    workspace_frame(&ctx, &mut app, screen, hover);
    workspace_frame(&ctx, &mut app, screen, press);
    for step in 1..=10 {
        let to = start + egui::vec2(15.0 * step as f32, 0.0);
        workspace_frame(&ctx, &mut app, screen, vec![egui::Event::PointerMoved(to)]);
    }
    workspace_frame(
        &ctx,
        &mut app,
        screen,
        vec![egui::Event::PointerButton {
            pos: start + egui::vec2(150.0, 0.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    run_workspace(&ctx, &mut app, screen, 4);
    assert!(app.tiling.auto, "a splitter drag is not a manual move");
    let (left, right) = (width(&app, p1), width(&app, p2));
    assert!(
        (left - (before_left + 150.0)).abs() < 6.0,
        "{before_left} -> {left}"
    );
    assert!(
        (right - (before_right - 150.0)).abs() < 6.0,
        "{before_right} -> {right}"
    );
    // Double click resets to half and half.
    let [hover, press, up] = click_events(
        handle.rect.center() + egui::vec2(150.0, 0.0),
        egui::PointerButton::Primary,
    );
    workspace_frame(&ctx, &mut app, screen, hover);
    for _ in 0..2 {
        workspace_frame(&ctx, &mut app, screen, press.clone());
        workspace_frame(&ctx, &mut app, screen, up.clone());
    }
    run_workspace(&ctx, &mut app, screen, 4);
    assert!((width(&app, p1) - before_left).abs() < 6.0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tile_keeps_where_moved_panes_sit() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let (mut app, dir, [p1, p2]) = two_panes(&rt, &ctx, screen);
    assert_eq!(app.layout.tree.as_ref().unwrap().pane_ids(), vec![p1, p2]);
    // The user dragged them to opposite sides.
    app.tiling.auto = false;
    let place = |app: &mut App, id, x: f32| {
        let pane = app.layout.pane_mut(id).unwrap();
        pane.window_rect = Some(Rect::from_min_size(
            egui::pos2(x, 100.0),
            egui::vec2(500.0, 600.0),
        ));
    };
    place(&mut app, p1, 800.0);
    place(&mut app, p2, 50.0);
    app.retile();
    assert!(app.tiling.auto);
    assert_eq!(app.layout.tree.as_ref().unwrap().pane_ids(), vec![p2, p1]);
    run_workspace(&ctx, &mut app, screen, 6);
    let left = app.layout.pane(p2).unwrap().window_rect.unwrap();
    let right = app.layout.pane(p1).unwrap().window_rect.unwrap();
    assert!(left.right() <= right.left(), "{left:?} {right:?}");
    // With tiling on, Tile just lays the same tree out again.
    let tree = app.layout.tree.clone();
    app.retile();
    assert_eq!(app.layout.tree, tree);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_tab_click_activates_it_and_its_close_button_closes_only_that_tab() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let (mut app, dir) = test_app(&rt, &ctx);
    let ids: Vec<EditorId> = (0..3)
        .map(|i| app.editors.create(None, format!("file {i}")))
        .collect();
    for id in &ids {
        app.layout.add_tab(WindowKind::Editor(*id));
    }
    let pane = app.layout.panes[0].id;
    run_workspace(&ctx, &mut app, screen, 6);
    let zones = |ctx: &egui::Context| -> Vec<Rect> {
        ctx.data(|d| d.get_temp(pane_win_id(pane).with("tab_zones")))
            .unwrap_or_default()
    };
    // Zones: the controls first, then each tab (and the close button of the active one).
    let tabs = |ctx: &egui::Context| -> Vec<Rect> {
        zones(ctx)
            .into_iter()
            .skip(1)
            .filter(|r| r.height() >= tab_bar::TAB_BAR_HEIGHT - 0.5 && r.width() > 40.0)
            .collect()
    };
    assert_eq!(tabs(&ctx).len(), 3);
    assert_eq!(app.layout.panes[0].active, 2);
    let first = tabs(&ctx)[0];
    for events in click_events(first.center(), egui::PointerButton::Primary) {
        workspace_frame(&ctx, &mut app, screen, events);
    }
    run_workspace(&ctx, &mut app, screen, 2);
    assert_eq!(app.layout.panes[0].active, 0, "clicking a tab activates it");
    assert_eq!(app.focused(), Some(WindowKind::Editor(ids[0])));
    // Clicking a tab also saves the active tab index when windows_file is set.
    let saved_file = crate::windows::saved::path(&dir.join("settings.json"));
    app.restore_windows(saved_file.clone());
    app.open_git_window();
    app.open_usage();
    run_workspace(&ctx, &mut app, screen, 4);
    let git_tab = tabs(&ctx)[3];
    for events in click_events(git_tab.center(), egui::PointerButton::Primary) {
        workspace_frame(&ctx, &mut app, screen, events);
    }
    run_workspace(&ctx, &mut app, screen, 2);
    assert_eq!(app.focused(), Some(WindowKind::Git));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let saved_active = loop {
        let layout = crate::windows::saved::load_layout(&saved_file);
        if layout.panes.len() == 1
            && layout.panes[0].tabs
                == vec![
                    crate::windows::saved::Saved::Git,
                    crate::windows::saved::Saved::Usage,
                ]
            && layout.panes[0].active == 0
        {
            break layout.panes[0].active;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "clicking a tab did not save active index: {layout:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert_eq!(saved_active, 0);
    // Clean up the extra tabs so the rest of the test checks the original three editors.
    app.close_tabs(vec![WindowKind::Git, WindowKind::Usage]);
    let first = tabs(&ctx)[0];
    for events in click_events(first.center(), egui::PointerButton::Primary) {
        workspace_frame(&ctx, &mut app, screen, events);
    }
    run_workspace(&ctx, &mut app, screen, 2);
    // The active tab's close button closes that tab; the other two stay.
    let close = zones(&ctx)
        .into_iter()
        .find(|r| r.width() < 20.0)
        .expect("the active tab shows a close button");
    for events in click_events(close.center(), egui::PointerButton::Primary) {
        workspace_frame(&ctx, &mut app, screen, events);
    }
    run_workspace(&ctx, &mut app, screen, 2);
    assert_eq!(
        app.layout.all_kinds().collect::<Vec<_>>(),
        vec![WindowKind::Editor(ids[1]), WindowKind::Editor(ids[2])]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fork_is_offered_only_when_idle_with_history_and_a_target() {
    let both = [ProviderId::Claude, ProviderId::Antigravity];
    let mut v = vm();
    v.status = SessionStatus::Idle;
    assert!(!v.messages.is_empty());
    assert_eq!(session::fork_blocker(&v, &both), None);
    assert!(session::fork_blocker(&v, &[]).is_some());
    for busy in [
        SessionStatus::Streaming,
        SessionStatus::NeedsApproval,
        SessionStatus::Starting,
        SessionStatus::Error("x".into()),
    ] {
        v.status = busy;
        assert!(session::fork_blocker(&v, &both).is_some());
    }
    v.status = SessionStatus::Idle;
    v.messages.clear();
    assert!(session::fork_blocker(&v, &both).is_some());
}

#[test]
fn fork_stays_off_while_a_fork_is_preparing() {
    let both = [ProviderId::Claude, ProviderId::Antigravity];
    let mut v = vm();
    v.status = SessionStatus::Idle;
    assert_eq!(session::fork_blocker(&v, &both), None);
    v.fork_preparing = true;
    assert!(session::fork_blocker(&v, &both).is_some_and(|why| why.starts_with("Preparing fork")));
}

#[test]
fn header_badges_share_one_muted_color_and_sit_right_of_the_title() {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    // The badge's color and left edge, and the title's right edge, in one header.
    let probe = |origin: xade_core::SessionOrigin, focused: bool, label: &str| {
        let mut v = vm();
        v.session.origin = origin;
        let env = Env {
            presnap: None,
            member_checks: None,
            workspace_last_edit: None,
            app_started_at: time::OffsetDateTime::UNIX_EPOCH,
            checks_loading: false,
            bridge: &crate::app::Bridge::for_test(),
            take_local_prints: false,
            cmd_tx: &tx,
            providers: &[],
            fork_targets: &[],
            send_mode: SendMode::Queue,
            send_on_enter: false,
            break_all: true,
            ide_context: None,
            focused,
            media: &Default::default(),
        };
        let mut cache = CommonMarkCache::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(600.0, 200.0),
            )),
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| {
            session::show(ui, &mut v, &mut cache, &env);
        });
        // (color, rect) of the text shape whose text is `needle`.
        fn find(s: &egui::Shape, needle: &str) -> Option<(egui::Color32, Rect)> {
            match s {
                egui::Shape::Text(t) if t.galley.text().contains(needle) => {
                    let color = t.galley.job.sections.first()?.format.color;
                    Some((color, Rect::from_min_size(t.pos, t.galley.size())))
                }
                egui::Shape::Vec(v) => v.iter().find_map(|c| find(c, needle)),
                _ => None,
            }
        }
        let badge = out.shapes.iter().find_map(|c| find(&c.shape, label));
        let title = out
            .shapes
            .iter()
            .find_map(|c| find(&c.shape, "Fix the thing"));
        out.drop_without_applying_deltas();
        (badge.expect("badge drawn"), title.expect("title drawn"))
    };
    for (origin, label) in [
        (xade_core::SessionOrigin::Xade, "Xade"),
        (xade_core::SessionOrigin::ClaudeCode, "Claude Code"),
        (xade_core::SessionOrigin::Codex, "Codex"),
    ] {
        for focused in [true, false] {
            let ((color, badge), (_, title)) = probe(origin, focused, label);
            assert_eq!(color, theme::text_muted(), "{label} focused={focused}");
            assert!(
                badge.left() > title.right(),
                "{label}: badge beside the buttons"
            );
            // Right beside the window buttons, not mid-strip.
            assert!(badge.right() > 400.0, "{label} badge at {badge:?}");
        }
    }
}

/// Drives the collapsed header of `v` over frames: click the title, type, press a key.
fn rename_run(
    origin: xade_core::SessionOrigin,
    steps: impl Fn(egui::Pos2) -> Vec<Vec<egui::Event>>,
) -> (SessionVm, Vec<Option<String>>) {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut v = vm();
    v.session.origin = origin;
    let env = Env {
        presnap: None,
        member_checks: None,
        workspace_last_edit: None,
        app_started_at: time::OffsetDateTime::UNIX_EPOCH,
        checks_loading: false,
        bridge: &crate::app::Bridge::for_test(),
        take_local_prints: false,
        cmd_tx: &tx,
        providers: &[],
        fork_targets: &[],
        send_mode: SendMode::Queue,
        send_on_enter: false,
        break_all: true,
        ide_context: None,
        focused: true,
        media: &Default::default(),
    };
    let mut cache = CommonMarkCache::default();
    let mut renames = Vec::new();
    let mut frame = |v: &mut SessionVm, evs: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(600.0, 200.0),
            )),
            events: evs,
            ..Default::default()
        };
        let mut found = None;
        let out = ctx.run_ui(input, |ui| {
            renames.push(session::show(ui, v, &mut cache, &env).rename);
        });
        fn find(s: &egui::Shape, needle: &str, at: &mut Option<egui::Pos2>) {
            match s {
                egui::Shape::Text(t) if t.galley.text().contains(needle) => {
                    *at = Some(egui::Rect::from_min_size(t.pos, t.galley.size()).center());
                }
                egui::Shape::Vec(v) => v.iter().for_each(|c| find(c, needle, at)),
                _ => {}
            }
        }
        out.shapes
            .iter()
            .for_each(|c| find(&c.shape, "Fix the thing", &mut found));
        out.drop_without_applying_deltas();
        found
    };
    // Two frames so the layout settles, then find the title.
    frame(&mut v, vec![]);
    let at = frame(&mut v, vec![]).expect("title drawn");
    for evs in steps(at) {
        frame(&mut v, evs);
        // A settling frame after each step, like real input arriving between frames.
        frame(&mut v, vec![]);
    }
    (v, renames)
}

fn click(at: egui::Pos2) -> Vec<egui::Event> {
    let button = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    vec![egui::Event::PointerMoved(at), button(true), button(false)]
}

#[test]
fn clicking_an_xade_session_title_starts_editing_it() {
    let (v, _) = rename_run(xade_core::SessionOrigin::Xade, |at| vec![click(at)]);
    assert_eq!(v.renaming.as_deref(), Some("Fix the thing"));
}

#[test]
fn an_imported_session_title_stays_read_only() {
    for origin in [
        xade_core::SessionOrigin::ClaudeCode,
        xade_core::SessionOrigin::Codex,
    ] {
        let (v, renames) = rename_run(origin, |at| vec![click(at)]);
        assert_eq!(v.renaming, None, "{origin:?}");
        assert!(renames.iter().all(Option::is_none), "{origin:?}");
    }
}

fn key(k: egui::Key) -> Vec<egui::Event> {
    vec![egui::Event::Key {
        key: k,
        physical_key: Some(k),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]
}

fn typed(text: &str) -> Vec<egui::Event> {
    vec![egui::Event::Text(text.into())]
}

#[test]
fn enter_commits_the_typed_title_replacing_the_selected_old_one() {
    let (v, renames) = rename_run(xade_core::SessionOrigin::Xade, |at| {
        vec![click(at), typed("Better name"), key(egui::Key::Enter)]
    });
    assert_eq!(v.renaming, None);
    let got: Vec<_> = renames.into_iter().flatten().collect();
    assert_eq!(got, vec!["Better name".to_string()]);
}

#[test]
fn escape_cancels_the_edit() {
    let (v, renames) = rename_run(xade_core::SessionOrigin::Xade, |at| {
        vec![click(at), typed("Nope"), key(egui::Key::Escape)]
    });
    assert_eq!(v.renaming, None);
    assert!(renames.iter().all(Option::is_none));
}

#[test]
fn clicking_away_commits_the_edit() {
    let (v, renames) = rename_run(xade_core::SessionOrigin::Xade, |at| {
        vec![click(at), typed("Away"), click(egui::pos2(300.0, 150.0))]
    });
    assert_eq!(v.renaming, None);
    let got: Vec<_> = renames.into_iter().flatten().collect();
    assert_eq!(got, vec!["Away".to_string()]);
}

#[test]
fn sidebar_move_debounces_and_always_retiles_even_when_auto_is_off() {
    let mut t = Tiling::default();
    let t0 = Instant::now();
    assert_eq!(t.poll_sidebar(220.0, t0), SidebarRetile::Idle);
    // Sub-epsilon noise stays idle.
    assert_eq!(
        t.poll_sidebar(220.2, t0 + Duration::from_millis(10)),
        SidebarRetile::Idle
    );

    // User previously dragged a window, turning auto-tiling off.
    t.auto = false;

    // Sidebar drag across multiple frames keeps resetting the debounce window.
    let t1 = t0 + Duration::from_millis(20);
    assert!(matches!(
        t.poll_sidebar(240.0, t1),
        SidebarRetile::Waiting(_)
    ));
    let t2 = t1 + Duration::from_millis(80);
    assert!(matches!(
        t.poll_sidebar(280.0, t2),
        SidebarRetile::Waiting(_)
    ));
    // Still within debounce since t2.
    let t3 = t2 + Duration::from_millis(80);
    assert!(matches!(
        t.poll_sidebar(280.0, t3),
        SidebarRetile::Waiting(_)
    ));
    assert!(!t.auto);

    // Once settled past SIDEBAR_RETILE_DEBOUNCE, Fire re-enables auto and re-tiles.
    let t4 = t2 + SIDEBAR_RETILE_DEBOUNCE;
    assert_eq!(t.poll_sidebar(280.0, t4), SidebarRetile::Fire);
    assert!(t.auto);
    assert_eq!(
        t.poll_sidebar(280.0, t4 + Duration::from_millis(50)),
        SidebarRetile::Idle
    );
}

#[test]
fn editor_header_right_click_opens_menu_and_reveals_in_sidebar() {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let mut editors = crate::workspace::editor::Editors::default();
    let path = PathBuf::from("/w/proj/src/lib.rs");
    let id = editors.create(Some(path.clone()), "fn main() {}".into());
    let mut vm = editors.map.remove(&id).unwrap();
    let mut md = CommonMarkCache::default();
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 300.0));

    let mut run = |events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let mut view_out = None;
        let out = ctx.run_ui(input, |ui| {
            let options = crate::workspace::editor::TextOptions::default();
            let o = crate::workspace::editor::show(ui, &mut vm, &mut md, options);
            view_out = Some(o.view);
        });
        let mut texts = Vec::new();
        fn walk(s: &egui::Shape, v: &mut Vec<(String, Rect)>) {
            match s {
                egui::Shape::Text(t) => v.push((
                    t.galley.text().to_string(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                )),
                egui::Shape::Vec(l) => l.iter().for_each(|c| walk(c, v)),
                _ => {}
            }
        }
        out.shapes.iter().for_each(|c| walk(&c.shape, &mut texts));
        out.drop_without_applying_deltas();
        (view_out.unwrap(), texts)
    };

    run(vec![]);
    let header_pos = egui::pos2(100.0, 14.0);
    let rclick = |pressed| egui::Event::PointerButton {
        pos: header_pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    run(vec![egui::Event::PointerMoved(header_pos), rclick(true)]);
    run(vec![rclick(false)]);
    let (_, texts) = run(vec![]);
    let (_, reveal_rect) = texts
        .iter()
        .find(|(t, _)| t == "Reveal in sidebar")
        .expect("header context menu shows Reveal in sidebar");
    let pos = reveal_rect.center();
    let lclick = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    run(vec![egui::Event::PointerMoved(pos), lclick(true)]);
    let (out, _) = run(vec![lclick(false)]);
    assert_eq!(out.reveal_in_sidebar, Some(path));
}

#[test]
#[allow(clippy::unwrap_used)]
fn windows_drag_only_by_left_dragging_the_top_bar() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-drag-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    let eid = app.editors.create(None, String::new());
    app.layout.add_tab(WindowKind::Editor(eid));
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0));
    // Shrink the window so it has room to move inside `screen`.
    let frame = |app: &mut App, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        ctx.run_ui(input, |ui| show(app, ui))
            .drop_without_applying_deltas();
    };
    for _ in 0..3 {
        frame(&mut app, vec![]);
    }
    // Give the window a smaller rect with space around it on all sides.
    let initial = Rect::from_min_size(egui::pos2(200.0, 200.0), egui::vec2(400.0, 260.0));
    app.tiling.auto = false;
    app.layout.panes[0].apply_rect = Some(initial);
    frame(&mut app, vec![]);
    frame(&mut app, vec![]);
    let before = app.layout.panes[0].window_rect.unwrap();

    let drag =
        |app: &mut App, start: egui::Pos2, delta: egui::Vec2, button: egui::PointerButton| {
            let btn = |pos, pressed| egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(app, vec![egui::Event::PointerMoved(start)]);
            frame(app, vec![btn(start, true)]);
            let steps = 50;
            for s in 1..=steps {
                let p = start + delta * (s as f32 / steps as f32);
                frame(app, vec![egui::Event::PointerMoved(p)]);
            }
            let end = start + delta;
            frame(app, vec![btn(end, false)]);
            frame(app, vec![]);
        };

    // 1. Left-dragging inside the body must not move the window.
    let body = before.center();
    drag(
        &mut app,
        body,
        egui::vec2(120.0, 120.0),
        egui::PointerButton::Primary,
    );
    assert_eq!(app.layout.panes[0].window_rect.unwrap().min, before.min);

    // 2. Right-dragging the top bar must not move the window.
    // Empty bar space, right of the tab and its + button, left of the window controls.
    let bar = egui::pos2(before.min.x + 260.0, before.min.y + 14.0);
    drag(
        &mut app,
        bar,
        egui::vec2(120.0, 120.0),
        egui::PointerButton::Secondary,
    );
    assert_eq!(app.layout.panes[0].window_rect.unwrap().min, before.min);

    // 3. Left-dragging the top bar travels the full delta across 50 small steps (down & up).
    drag(
        &mut app,
        bar,
        egui::vec2(100.0, 150.0),
        egui::PointerButton::Primary,
    );
    let down = app.layout.panes[0].window_rect.unwrap();
    assert!(
        (down.min.x - (before.min.x + 100.0)).abs() <= 4.0
            && (down.min.y - (before.min.y + 150.0)).abs() <= 4.0,
        "header drag down should travel full delta: before={before:?} down={down:?}"
    );

    let bar_down = egui::pos2(down.min.x + 260.0, down.min.y + 14.0);
    drag(
        &mut app,
        bar_down,
        egui::vec2(-60.0, -150.0),
        egui::PointerButton::Primary,
    );
    let up = app.layout.panes[0].window_rect.unwrap();
    assert!(
        (up.min.x - (down.min.x - 60.0)).abs() <= 4.0
            && (up.min.y - (down.min.y - 150.0)).abs() <= 4.0,
        "header drag up should travel full delta: down={down:?} up={up:?}"
    );

    // 4. Left-edge and top-edge resizing travel the full delta.
    let left_edge = egui::pos2(up.left(), up.center().y);
    drag(
        &mut app,
        left_edge,
        egui::vec2(-80.0, 0.0),
        egui::PointerButton::Primary,
    );
    let widened = app.layout.panes[0].window_rect.unwrap();
    assert!(
        (widened.width() - (up.width() + 80.0)).abs() <= 4.0,
        "left-edge resize should widen by ~80: up={up:?} widened={widened:?}"
    );

    let top_edge = egui::pos2(widened.center().x, widened.top());
    drag(
        &mut app,
        top_edge,
        egui::vec2(0.0, -60.0),
        egui::PointerButton::Primary,
    );
    let taller = app.layout.panes[0].window_rect.unwrap();
    assert!(
        (taller.height() - (widened.height() + 60.0)).abs() <= 4.0,
        "top-edge resize should heighten by ~60: widened={widened:?} taller={taller:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sidebar_splitter_drag_resizes_and_retiles_immediately_without_debounce() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let (mut app, dir) = test_app(&rt, &ctx);
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let sidebar_rect = Rect::from_min_size(
        egui::pos2(12.0, 4.0),
        egui::vec2(crate::windows::home::SIDEBAR_DEFAULT, 700.0),
    );
    let max_w = (screen.width() * 0.4).max(crate::windows::home::SIDEBAR_MIN);
    let gap_x = sidebar_rect.right() + 5.0;
    let start = egui::pos2(gap_x, sidebar_rect.top() + 40.0);
    let target = egui::pos2(340.0, start.y);
    let frame = |app: &mut App, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            let ctx = ui.ctx().clone();
            app.sidebar_splitter(&ctx, sidebar_rect, max_w);
        })
        .drop_without_applying_deltas();
    };
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };

    frame(&mut app, vec![]);
    frame(&mut app, vec![egui::Event::PointerMoved(start)]);
    frame(&mut app, vec![button(start, true)]);
    for step in 1..=6 {
        let at = start + (target - start) * (step as f32 / 6.0);
        frame(&mut app, vec![egui::Event::PointerMoved(at)]);
    }
    assert_eq!(app.sidebar_width, target.x - 5.0);
    assert_eq!(app.tiling.sidebar_edge, Some(app.sidebar_width + 10.0));
    assert!(app.tiling.sidebar_moved_at.is_none());
    assert!(app.tiling.auto);
    assert!(app.tiling.pane_ids.is_empty());
    assert_eq!(
        app.tiling
            .poll_sidebar(app.sidebar_width + 10.0, Instant::now()),
        SidebarRetile::Idle,
        "a live splitter drag never enters the Waiting debounce"
    );

    // Clamped to the same min/max bounds as the sidebar panel.
    frame(
        &mut app,
        vec![egui::Event::PointerMoved(egui::pos2(5000.0, target.y))],
    );
    assert_eq!(app.sidebar_width, max_w);
    frame(
        &mut app,
        vec![egui::Event::PointerMoved(egui::pos2(0.0, target.y))],
    );
    assert_eq!(app.sidebar_width, crate::windows::home::SIDEBAR_MIN);
    frame(&mut app, vec![button(egui::pos2(0.0, target.y), false)]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Presses and releases the primary button at `target` while a file is being dragged.
fn drag_file_to(ctx: &egui::Context, app: &mut App, screen: Rect, target: egui::Pos2) {
    let button = |pressed| egui::Event::PointerButton {
        pos: target,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    workspace_frame(
        ctx,
        app,
        screen,
        vec![egui::Event::PointerMoved(target), button(true)],
    );
    workspace_frame(ctx, app, screen, vec![button(false)]);
}

#[test]
fn dropping_a_sidebar_file_on_an_inactive_session_tab_activates_and_expands_it() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let (mut app, dir) = test_app(&rt, &ctx);
    app.view = crate::app::View::Workspace;
    let mut session = vm();
    let id = session.session.id;
    session.cwd = dir.clone();
    app.sessions.insert(id, session);
    let editor = app.editors.create(None, "editor".into());
    let pane_id = app.layout.add_tab(WindowKind::Editor(editor));
    app.layout.add_tab(WindowKind::Session(id));
    app.layout.focus_tab_index(pane_id, 0);
    run_workspace(&ctx, &mut app, screen, 6);
    // Collapse the pane after the tiling frame settles so it stays collapsed.
    app.layout.pane_mut(pane_id).unwrap().collapsed = true;
    app.layout.pane_mut(pane_id).unwrap().active = 0;
    run_workspace(&ctx, &mut app, screen, 4);
    let geom = app
        .pane_geoms
        .iter()
        .find(|p| p.id == pane_id)
        .expect("the pane was drawn");
    assert!(geom.collapsed);
    let session_idx = app
        .layout
        .pane(pane_id)
        .unwrap()
        .tabs
        .iter()
        .position(|k| *k == WindowKind::Session(id))
        .expect("session tab");
    let tab_rect = geom
        .tab_rects
        .iter()
        .find(|(i, _)| *i == session_idx)
        .expect("session tab drawn")
        .1;
    let file = dir.join("a.rs");
    std::fs::write(&file, "x").unwrap();
    app.tree_action(crate::workspace::file_tree::TreeAction::DragStart {
        path: file,
        name: "a.rs".into(),
    });
    drag_file_to(&ctx, &mut app, screen, tab_rect.center());
    let pane = app.layout.pane(pane_id).unwrap();
    assert_eq!(pane.active_tab(), Some(WindowKind::Session(id)));
    assert!(!pane.collapsed);
    assert_eq!(app.sessions[&id].input, "draft #a.rs ");
    assert!(app.sessions[&id].focus_input);
    assert!(app.file_drag.is_none());
    assert!(app.warning_text().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dropping_a_sidebar_file_on_a_multi_session_pane_appends_a_mention() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let (mut app, dir) = test_app(&rt, &ctx);
    app.view = crate::app::View::Workspace;
    let mut member = vm();
    let member_id = member.session.id;
    member.cwd = dir.clone();
    app.sessions.insert(member_id, member);
    let now = OffsetDateTime::now_utc();
    let mid = xade_core::MultiSessionId::new();
    let multi = xade_core::MultiSession {
        id: mid,
        workspace_id: WorkspaceId::new(),
        title: "team".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: None,
        archived: false,
        roles: Vec::new(),
        style: None,

        inline_instructions: None,
    };
    app.multi_sessions.insert(
        mid,
        crate::windows::multi::MultiSessionVm::new(multi, dir.clone(), vec![member_id], Vec::new()),
    );
    app.layout.add_tab(WindowKind::MultiSession(mid));
    run_workspace(&ctx, &mut app, screen, 6);
    let target = app
        .pane_geoms
        .iter()
        .find(|p| p.rect.contains(egui::pos2(100.0, 100.0)))
        .expect("the pane was drawn")
        .rect
        .center();
    let file = dir.join("b.rs");
    std::fs::write(&file, "x").unwrap();
    app.tree_action(crate::workspace::file_tree::TreeAction::DragStart {
        path: file,
        name: "b.rs".into(),
    });
    drag_file_to(&ctx, &mut app, screen, target);
    assert_eq!(app.multi_sessions[&mid].input, "#b.rs ");
    assert!(app.multi_sessions[&mid].focus_input);
    assert!(app.file_drag.is_none());
    assert!(app.warning_text().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn releasing_a_sidebar_file_drag_off_target_does_nothing_and_does_not_warn() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let (mut app, dir) = test_app(&rt, &ctx);
    app.view = crate::app::View::Workspace;
    let (s1, s2) = (vm(), vm());
    let (id1, id2) = (s1.session.id, s2.session.id);
    app.sessions.insert(id1, s1);
    app.sessions.insert(id2, s2);
    app.layout.add_tab(WindowKind::Session(id1));
    app.layout
        .open_in_new_window(WindowKind::Session(id2), Some(SplitDir::Right));
    run_workspace(&ctx, &mut app, screen, 6);
    let left = app
        .pane_geoms
        .iter()
        .find(|p| p.rect.contains(egui::pos2(100.0, 100.0)))
        .expect("left pane")
        .rect;
    let right = app
        .pane_geoms
        .iter()
        .find(|p| p.rect.contains(egui::pos2(1200.0, 100.0)))
        .expect("right pane")
        .rect;
    assert!(left.right() < right.left(), "a gap between panes");
    let gap = egui::pos2((left.right() + right.left()) * 0.5, left.center().y);
    let file = dir.join("a.rs");
    std::fs::write(&file, "x").unwrap();
    // Releasing over the sidebar does nothing and does not warn.
    app.sidebar_rect = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(40.0, 900.0));
    app.tree_action(crate::workspace::file_tree::TreeAction::DragStart {
        path: file.clone(),
        name: "a.rs".into(),
    });
    drag_file_to(&ctx, &mut app, screen, egui::pos2(20.0, 100.0));
    assert!(app.file_drag.is_none());
    assert_eq!(app.sessions[&id1].input, "draft");
    assert_eq!(app.sessions[&id2].input, "draft");
    assert_eq!(
        app.editors
            .find_path(&crate::workspace::file_tree::normalize_path(&file)),
        None
    );
    assert!(app.warning_text().is_none());

    // Releasing on the empty workspace gap (not sidebar, not session) opens it as a regular file.
    app.tree_action(crate::workspace::file_tree::TreeAction::DragStart {
        path: file.clone(),
        name: "a.rs".into(),
    });
    drag_file_to(&ctx, &mut app, screen, gap);
    assert!(app.file_drag.is_none());
    assert_eq!(app.sessions[&id1].input, "draft");
    assert_eq!(app.sessions[&id2].input, "draft");
    assert!(app
        .editors
        .find_path(&crate::workspace::file_tree::normalize_path(&file))
        .is_some());
    assert!(app.warning_text().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}
