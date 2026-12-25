use super::*;
use crate::windows::saved::{SavedLayout, SavedPane, SavedTree};
use crate::workspace::layout::{LayoutNode, SplitAxis};

/// Writes `tabs` as the only pane of a saved layout.
fn save_one_pane(file: &Path, tabs: &[Saved]) {
    let pane = SavedPane {
        tabs: tabs.to_vec(),
        active: tabs.len().saturating_sub(1),
    };
    let layout = SavedLayout {
        focused: 0,
        panes: vec![pane],
        tree: Some(SavedTree::Leaf(0)),
    };
    crate::windows::saved::save_layout(file, &layout).unwrap();
}

fn open_kinds(app: &App) -> Vec<WindowKind> {
    app.layout.all_kinds().collect()
}

#[test]
fn chord_and_plain_shortcuts_drive_the_app() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    let frame = |app: &mut App, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        ctx.run_pass(input, |ctx| app.handle_shortcuts(ctx))
            .drop_without_applying_deltas();
    };
    frame(&mut app, vec![key(egui::Key::B)]);
    assert!(!app.sidebar_visible);
    frame(&mut app, vec![key(egui::Key::K)]);
    assert!(app.chord.armed(Instant::now()) && !app.keymaps_open);
    frame(&mut app, vec![key(egui::Key::S)]);
    assert!(app.keymaps_open);
    frame(&mut app, vec![key(egui::Key::P)]);
    assert!(app.file_picker.is_some() && app.picker.is_none());
    app.file_picker = None;
    // Cmd+P must be released first, or egui reads the next P press as a key repeat.
    let p = |pressed, modifiers| egui::Event::Key {
        key: egui::Key::P,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers,
    };
    frame(&mut app, vec![p(false, egui::Modifiers::COMMAND)]);
    let cmd_shift = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
    frame(&mut app, vec![p(true, cmd_shift)]);
    assert!(app.picker.is_some() && app.file_picker.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn open_windows_are_saved_and_restored_in_order() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let file = crate::windows::saved::path(&dir.join("settings.json"));
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    app.windows_file = Some(file.clone());
    let (a, b) = (SessionId::new(), SessionId::new());
    app.add_window(WindowKind::Session(a));
    app.request_new_window(None);
    app.add_window(WindowKind::Session(b));
    app.drop_window(WindowKind::Session(a));
    app.request_new_window(None);
    app.add_window(WindowKind::Session(a));
    let pane = |id| SavedPane {
        tabs: vec![Saved::Session(id)],
        active: 0,
    };
    let want = SavedLayout {
        focused: 1,
        panes: vec![pane(b), pane(a)],
        tree: Some(SavedTree::Split {
            axis: SplitAxis::Horizontal,
            ratio: 0.5,
            first: Box::new(SavedTree::Leaf(0)),
            second: Box::new(SavedTree::Leaf(1)),
        }),
    };
    // The write runs on the blocking pool.
    let deadline = Instant::now() + Duration::from_secs(5);
    while crate::windows::saved::load_layout(&file) != want && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(crate::windows::saved::load_layout(&file), want);
    let mut again = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace2.db"));
    again.restore_windows(file);
    assert_eq!(
        open_kinds(&again),
        vec![WindowKind::Session(b), WindowKind::Session(a)]
    );
    assert_eq!(again.layout.panes.len(), 2);
    assert_eq!(again.focused(), Some(WindowKind::Session(a)));
    assert!(matches!(
        again.layout.tree,
        Some(LayoutNode::Split {
            axis: SplitAxis::Horizontal,
            ..
        })
    ));
    assert!(again.view == View::Workspace);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn restore_windows_off_reopens_nothing_and_clears_the_list() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let file = crate::windows::saved::path(&dir.join("settings.json"));
    save_one_pane(&file, &[Saved::Session(SessionId::new())]);
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    app.config.restore_windows = false;
    app.restore_windows(file.clone());
    assert!(app.layout.is_empty() && app.restoring.is_empty());
    app.add_window(WindowKind::Session(SessionId::new()));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !crate::windows::saved::load_layout(&file).panes.is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(crate::windows::saved::load_layout(&file).panes.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_window_that_fails_to_reopen_is_skipped_and_reported() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let file = crate::windows::saved::path(&dir.join("settings.json"));
    let (gone, good) = (SessionId::new(), SessionId::new());
    let (missing, present) = (dir.join("missing.rs"), dir.join("present.rs"));
    save_one_pane(
        &file,
        &[
            Saved::Session(gone),
            Saved::File(missing.clone()),
            Saved::Session(good),
            Saved::File(present.clone()),
        ],
    );
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    app.restore_windows(file);
    let event = |id, kind| {
        UiMsg::App(Box::new(AppEvent {
            session_id: Some(id),
            kind,
        }))
    };
    app.on_msg(event(gone, AppEventKind::Error("not found".into())));
    app.on_msg(UiMsg::FileOpened {
        path: missing,
        content: Err("No such file".into()),
    });
    app.on_msg(UiMsg::FileOpened {
        path: present.clone(),
        content: Ok(Box::new(
            editor::FileContent::Text("fn main() {}".into()).into(),
        )),
    });
    // Only the failed ones went, each reported; the rest kept their place.
    let title = crate::i18n::EN.app.err_restore_window;
    for _ in 0..2 {
        let (report, _) = app.errors.current().expect("a failed window is reported");
        assert_eq!(report.title, title);
        app.errors.dismiss();
    }
    assert!(app.errors.current().is_none());
    assert!(app.restore_plan.is_none(), "nothing is left to wait for");
    let editor = app.editors.find_path(&present).expect("editor opened");
    assert_eq!(
        open_kinds(&app),
        vec![WindowKind::Session(good), WindowKind::Editor(editor)]
    );
    // An error for a session that was not being restored is reported as usual.
    app.on_msg(event(SessionId::new(), AppEventKind::Error("other".into())));
    assert!(app.errors.current().is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_new_tab_keeps_the_maximize_and_a_new_window_clears_it() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    let (a, b, c) = (
        WindowKind::Session(SessionId::new()),
        WindowKind::Session(SessionId::new()),
        WindowKind::Session(SessionId::new()),
    );
    app.add_window(a);
    app.layout.maximized_pane = app.layout.pane_of(a);
    assert!(app.layout.maximized_pane.is_some());
    app.tiling.auto = false;
    app.add_window(b);
    assert_eq!(
        app.layout.pane_of(b),
        app.layout.pane_of(a),
        "a tab of the focused pane"
    );
    assert_eq!(
        app.layout.maximized_pane,
        app.layout.pane_of(a),
        "a tab added to the maximized pane keeps it maximized"
    );
    assert!(
        !app.tiling.auto,
        "a tab in an existing pane leaves free-floating windows alone"
    );
    app.add_window(b);
    assert!(!app.tiling.auto, "an already open window changes nothing");
    app.request_new_window(None);
    app.add_window(c);
    assert!(app.layout.maximized_pane.is_none() && app.tiling.auto);
    assert_eq!(app.layout.panes.len(), 2);
    app.tiling.auto = false;
    app.drop_window(b);
    assert!(app.tiling.auto && open_kinds(&app) == vec![a, c]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn renaming_updates_the_window_and_card_and_sends_one_command() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = tx;
    let mut session = new_session_row();
    session.title = "old".into();
    let id = session.id;
    app.insert_vm(session, Vec::new());

    app.rename_session(id, "  new name ".into());
    assert_eq!(app.sessions[&id].session.title, "new name");
    match cmds.try_recv() {
        Ok(ManagerCmd::Rename { session_id, title }) => {
            assert_eq!((session_id, title.as_str()), (id, "new name"));
        }
        _ => panic!("expected Rename"),
    }
    // Unchanged and empty names send nothing.
    app.rename_session(id, "new name".into());
    app.rename_session(id, "   ".into());
    assert!(cmds.try_recv().is_err());
    assert_eq!(app.sessions[&id].session.title, "new name");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn drop_target_prefers_the_window_under_the_pointer() {
    let (a, b) = (SessionId::new(), SessionId::new());
    let rect = |x: f32| egui::Rect::from_min_size(egui::pos2(x, 0.0), egui::vec2(100.0, 100.0));
    let rects = [(a, rect(0.0)), (b, rect(100.0))];
    assert_eq!(
        drop_target(Some(egui::pos2(150.0, 5.0)), &rects, Some(a)),
        Some(b)
    );
    assert_eq!(
        drop_target(Some(egui::pos2(500.0, 5.0)), &rects, Some(a)),
        Some(a)
    );
    assert_eq!(drop_target(None, &rects, Some(b)), Some(b));
    assert_eq!(drop_target(None, &rects, None), None);
}

#[test]
fn closing_the_window_waits_for_shutdown_without_panicking() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    // `for_test` drops the manager's end, which would skip the wait entirely.
    let (tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = tx;
    rt.spawn(async move {
        if let Some(ManagerCmd::ShutdownAll(done)) = cmds.recv().await {
            let _ = done.send(());
        }
    });
    let started = Instant::now();
    eframe::App::on_exit(&mut app);
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "did not wait for the ack"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_close_waits_behind_the_overlay_until_the_sessions_end() {
    use egui::ViewportCommand::{CancelClose, Close};
    let rt = tokio::runtime::Runtime::new().unwrap();
    // A hidden window is updated but never drawn, and has to close all the same.
    for drawn in [true, false] {
        let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        let (tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
        app.cmd_tx = tx;
        assert!(quit_frame(&mut app, &ctx, drawn, true).contains(&CancelClose));
        let done = loop {
            match cmds.try_recv() {
                Ok(ManagerCmd::ShutdownAll(done)) => break done,
                Ok(_) => {}
                Err(e) => panic!("no shutdown was asked for: {e}"),
            }
        };
        // Still ending: the window stays, also when asked to close again.
        for close_requested in [false, true, false] {
            let sent = quit_frame(&mut app, &ctx, drawn, close_requested);
            assert!(!sent.contains(&Close), "{sent:?}");
            assert_eq!(sent.contains(&CancelClose), close_requested);
        }
        done.send(()).unwrap();
        let started = Instant::now();
        while !quit_frame(&mut app, &ctx, drawn, false).contains(&Close) {
            assert!(started.elapsed() < Duration::from_secs(4), "never closed");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!quit_frame(&mut app, &ctx, drawn, true).contains(&CancelClose));
        // The wait is over, so `on_exit` asks for no second one.
        while cmds.try_recv().is_ok() {}
        eframe::App::on_exit(&mut app);
        assert!(cmds.try_recv().is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn a_file_gets_its_window_before_it_is_read_and_cannot_be_saved_until_then() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let path = dir.join("note.md");
    std::fs::write(&path, "kept").unwrap();
    app.open_path(path.clone());
    let id = app.editors.find_path(&path).expect("a window at once");
    assert!(app.editors.map[&id].loading);
    assert_eq!(app.focused(), Some(WindowKind::Editor(id)));
    // Saving now would write the empty window over the file.
    app.save_editor(id, false, false);
    assert!(!app.editors.map[&id].busy);
    pump(&mut app);
    let vm = &app.editors.map[&id];
    assert!(!vm.loading && vm.text == "kept");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "kept");
    // Closed while it is read: the result opens nothing.
    app.request_close_editor(id);
    app.open_path(path.clone());
    let id = app.editors.find_path(&path).unwrap();
    app.request_close_editor(id);
    pump(&mut app);
    assert!(app.editors.map.is_empty() && app.layout.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn dirty_close_asks_and_each_choice_acts() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let path = dir.join("a.txt");
    let make = |app: &mut App, dirty: bool| {
        let id = app.editors.create(Some(path.clone()), "x".into());
        app.editors.map.get_mut(&id).unwrap().dirty = dirty;
        app.focus(WindowKind::Editor(id));
        id
    };
    // Clean: closes at once.
    let id = make(&mut app, false);
    app.request_close_editor(id);
    assert!(app.editors.map.is_empty() && app.layout.is_empty());
    // Dirty: asks; Cancel keeps it.
    let id = make(&mut app, true);
    app.request_close_editor(id);
    assert_eq!(app.editors.pending_close, Some(id));
    app.resolve_close(id, CloseChoice::Cancel);
    assert!(app.editors.pending_close.is_none() && app.editors.map.contains_key(&id));
    // Don't Save: closes without writing.
    app.request_close_editor(id);
    app.resolve_close(id, CloseChoice::DontSave);
    assert!(app.editors.map.is_empty() && !path.exists());
    // Save: writes, then closes.
    let id = make(&mut app, true);
    app.request_close_editor(id);
    app.resolve_close(id, CloseChoice::Save);
    pump(&mut app);
    assert!(app.editors.map.is_empty() && app.layout.is_empty());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "x");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_open_in_new_window_is_used_once_and_moves_an_open_tab_out_of_a_shared_pane() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (a, b, c, d) = (
        WindowKind::Session(SessionId::new()),
        WindowKind::Session(SessionId::new()),
        WindowKind::Session(SessionId::new()),
        WindowKind::Session(SessionId::new()),
    );
    app.add_window(a);
    app.add_window(b);
    assert_eq!(app.layout.panes.len(), 1, "a plain open is a tab");
    app.request_new_window(None);
    app.add_window(c);
    assert_eq!(app.layout.panes.len(), 2);
    app.add_window(d);
    assert_eq!(app.layout.panes.len(), 2, "the request is used up");
    assert_eq!(app.layout.pane_of(d), app.layout.pane_of(c));
    // An open tab asked for in a new window leaves the pane it shares.
    let shared = app.layout.pane_of(a).unwrap();
    app.request_new_window(Some(crate::workspace::layout::SplitDir::Down));
    app.focus(a);
    assert_eq!(app.layout.panes.len(), 3);
    assert_ne!(app.layout.pane_of(a), Some(shared));
    assert_eq!(app.layout.pane_of(b), Some(shared));
    assert!(app.pending_new_window.is_none());
    // A request that nothing used does not outlive its time.
    app.pending_new_window = Some((None, Instant::now() - Duration::from_secs(60)));
    let e = WindowKind::Session(SessionId::new());
    app.add_window(e);
    assert_eq!(app.layout.panes.len(), 3);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn closing_a_pane_closes_its_clean_tabs_and_asks_for_the_first_dirty_editor_only() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let make = |app: &mut App, name: &str, dirty: bool| {
        let id = app.editors.create(Some(dir.join(name)), "x".into());
        app.editors.map.get_mut(&id).unwrap().dirty = dirty;
        app.focus(WindowKind::Editor(id));
        id
    };
    let (d1, clean, d2) = (
        make(&mut app, "a.md", true),
        make(&mut app, "b.md", false),
        make(&mut app, "c.md", true),
    );
    let pane = app.layout.pane_of(WindowKind::Editor(d1)).unwrap();
    assert_eq!(app.layout.panes.len(), 1, "the tabs share a pane");
    app.close_pane(pane);
    // The clean tab went; both dirty editors stay, and only the first asks.
    assert!(!app.editors.map.contains_key(&clean));
    assert!(app.editors.map.contains_key(&d1) && app.editors.map.contains_key(&d2));
    assert_eq!(app.editors.pending_close, Some(d1));
    assert_eq!(app.focused(), Some(WindowKind::Editor(d1)));
    assert_eq!(app.layout.pane(pane).unwrap().tabs.len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dropping_a_tab_reorders_moves_splits_and_detaches() {
    use crate::workspace::layout::SplitDir;
    use crate::workspace::tab_drag::{drop_tab, DropTarget, TabDrag};
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let kinds: Vec<WindowKind> = (0..4)
        .map(|_| WindowKind::Session(SessionId::new()))
        .collect();
    for k in &kinds {
        app.add_window(*k);
    }
    let pane = app.layout.pane_of(kinds[0]).unwrap();
    let tabs = |app: &App, p| app.layout.pane(p).unwrap().tabs.clone();
    assert_eq!(tabs(&app, pane), kinds);
    let drag = |from, kind| TabDrag {
        from,
        kind,
        title: String::new(),
    };
    let at = egui::pos2(100.0, 100.0);
    // First tab to the gap after the third lands between the third and the fourth.
    drop_tab(
        &mut app,
        &drag(pane, kinds[0]),
        DropTarget::TabBar { pane, insert_at: 3 },
        at,
    );
    assert_eq!(tabs(&app, pane), [kinds[1], kinds[2], kinds[0], kinds[3]]);
    assert_eq!(app.focused(), Some(kinds[0]));
    // Last tab to the front.
    drop_tab(
        &mut app,
        &drag(pane, kinds[3]),
        DropTarget::TabBar { pane, insert_at: 0 },
        at,
    );
    assert_eq!(tabs(&app, pane), [kinds[3], kinds[1], kinds[2], kinds[0]]);
    // Onto an edge of its own pane: a window of its own.
    drop_tab(
        &mut app,
        &drag(pane, kinds[3]),
        DropTarget::Split {
            pane,
            dir: SplitDir::Right,
        },
        at,
    );
    let second = app.layout.pane_of(kinds[3]).unwrap();
    assert_ne!(second, pane);
    assert_eq!(tabs(&app, pane), [kinds[1], kinds[2], kinds[0]]);
    // Into the other pane's tabs; the emptied source pane closes.
    drop_tab(
        &mut app,
        &drag(second, kinds[3]),
        DropTarget::PaneCenter { pane },
        at,
    );
    assert_eq!(app.layout.panes.len(), 1);
    assert_eq!(tabs(&app, pane), [kinds[1], kinds[2], kinds[0], kinds[3]]);
    // Out of every pane: a window of its own, split toward the drop side.
    drop_tab(
        &mut app,
        &drag(pane, kinds[1]),
        DropTarget::Detach {
            dir: SplitDir::Down,
        },
        at,
    );
    assert_eq!(app.layout.panes.len(), 2);
    assert_ne!(app.layout.pane_of(kinds[1]), Some(pane));
    // A lone tab has nothing to detach from.
    let lone = app.layout.pane_of(kinds[1]).unwrap();
    drop_tab(
        &mut app,
        &drag(lone, kinds[1]),
        DropTarget::Detach {
            dir: SplitDir::Right,
        },
        at,
    );
    assert_eq!(app.layout.panes.len(), 2);
    // Free of the tiling, the detached window lands where it was dropped.
    app.tiling.auto = false;
    drop_tab(
        &mut app,
        &drag(pane, kinds[0]),
        DropTarget::Detach {
            dir: SplitDir::Right,
        },
        egui::pos2(300.0, 200.0),
    );
    let free = app.layout.pane_of(kinds[0]).unwrap();
    let rect = app.layout.pane(free).unwrap().apply_rect.expect("placed");
    assert_eq!(rect.min, egui::pos2(300.0, 200.0));
    assert!(
        !app.tiling.auto,
        "a detach does not turn tiling back on and snap the windows"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dirty_close_modal_draws_for_the_pending_editor() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (mut app, dir) = test_app(&rt);
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let id = app.editors.create(None, "x".into());
    app.editors.map.get_mut(&id).unwrap().dirty = true;
    app.focus(WindowKind::Editor(id));
    app.request_close_editor(id);
    for _ in 0..3 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            ..Default::default()
        };
        ctx.run_pass(input, |ctx| app.editor_modal(ctx))
            .drop_without_applying_deltas();
    }
    assert_eq!(app.editors.pending_close, Some(id));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn save_editor_ignores_image_windows() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let path = dir.join("shot.png");
    let original = b"original-bytes";
    std::fs::write(&path, original).unwrap();
    let pixels = egui::ColorImage::filled([8, 8], egui::Color32::RED);
    let id = app.editors.create_image(path.clone(), pixels);
    app.focus(WindowKind::Editor(id));
    app.save_editor(id, false, false);
    assert!(!app.editors.map[&id].busy);
    assert_eq!(std::fs::read(&path).unwrap(), original);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_window_restore_waits_for_a_pending_provider_when_none_is_usable_yet() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    let (tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = tx;
    let (claude, agy) = (ProviderId::Claude, ProviderId::Antigravity);
    fail(&mut app, claude, ProviderError::NotInstalled);
    app.home.pending.insert(agy);
    let file = dir.join("windows.json");
    app.restore_windows(file.clone());
    assert_eq!(app.deferred_restore, Some(file.clone()));
    assert!(app.windows_file.is_none());
    app.on_msg(UiMsg::Preflight(agy, Ok(())));
    assert!(app.deferred_restore.is_none());
    assert_eq!(app.windows_file, Some(file));
    assert!(matches!(cmds.try_recv(), Ok(ManagerCmd::ImportProvider(p)) if p == agy));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn startup_loading_hides_home_until_saved_restore_resolves() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    let (claude, agy) = (ProviderId::Claude, ProviderId::Antigravity);
    fail(&mut app, claude, ProviderError::NotInstalled);
    app.home.pending.insert(agy);

    // With no saved windows, Home shows right away (no unnecessary loading screen).
    let empty_file = dir.join("empty.json");
    app.restore_windows(empty_file);
    assert!(!app.startup_loading());

    // With a saved session, startup_loading stays true until preflight finishes.
    let file = dir.join("windows.json");
    let saved_id = SessionId::new();
    save_one_pane(&file, &[Saved::Session(saved_id)]);
    app.restore_windows(file.clone());
    assert!(app.startup_loading());

    // Preflight succeeds -> restores session -> switches to Workspace -> not loading.
    app.on_msg(UiMsg::Preflight(agy, Ok(())));
    assert!(app.view == View::Workspace);
    assert!(!app.startup_loading());

    // If all preflights fail instead, startup_loading clears so Home is never stuck.
    let (mut app2, dir2) = two_provider_app(&rt);
    fail(&mut app2, claude, ProviderError::NotInstalled);
    app2.home.pending.insert(agy);
    let file2 = dir2.join("windows.json");
    save_one_pane(&file2, &[Saved::Session(saved_id)]);
    app2.restore_windows(file2);
    assert!(app2.startup_loading());
    app2.on_msg(UiMsg::Preflight(agy, Err(ProviderError::NotInstalled)));
    assert!(!app2.startup_loading());

    // Folder-launch failure clears opening_initial_workspace.
    let (mut app3, dir3) = two_provider_app(&rt);
    app3.opening_initial_workspace = true;
    assert!(app3.startup_loading());
    app3.on_msg(UiMsg::OpenWorkspaceFailed);
    assert!(!app3.startup_loading());

    // Folder launch with pending preflights stays loading until preflights finish/fail.
    fail(&mut app3, claude, ProviderError::NotInstalled);
    app3.home.pending.insert(agy);
    let ws = Workspace {
        id: WorkspaceId::new(),
        root_path: dir3.clone(),
        display_name: "w".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    };
    app3.on_msg(UiMsg::OpenWorkspace(1, ws.id, vec![ws]));
    assert!(app3.startup_loading());
    app3.on_msg(UiMsg::Preflight(agy, Err(ProviderError::NotInstalled)));
    assert!(!app3.startup_loading());

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&dir2);
    let _ = std::fs::remove_dir_all(&dir3);
}

#[test]
fn the_guide_stays_closed_when_any_session_is_stored() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    let (tx, _cmds) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = tx;
    let ws = WorkspaceId::new();
    app.writer
        .send(WriteOp::UpsertWorkspace(Workspace {
            id: ws,
            root_path: dir.clone(),
            display_name: "w".into(),
            last_opened_at: OffsetDateTime::now_utc(),
            is_open: false,
        }))
        .unwrap();
    stored(
        &app,
        ws,
        ProviderId::Claude,
        "opus",
        xade_core::Effort::High,
    );
    assert!(!import_done_reports_no_sessions(&mut app));
    assert!(app.guide.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn promoting_a_single_session_opens_the_multi_window_and_closes_the_single_window() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    let (tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = tx;
    let ws = WorkspaceId::new();
    app.home.workspaces = vec![Workspace {
        id: ws,
        root_path: dir.clone(),
        display_name: "w".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    }];
    let mut src = new_session_row();
    src.workspace_id = ws;
    src.title = "My Solo Chat".into();
    let src_id = src.id;
    app.insert_vm(src.clone(), Vec::new());

    // Opening the promote modal pre-fills the source session's model plus a second provider.
    app.open_promote_multi(src_id);
    let modal = app.multi_create.as_ref().expect("promote modal opens");
    assert_eq!(modal.source_session, Some(src_id));
    assert_eq!(modal.title, "My Solo Chat");
    assert_eq!(modal.rows.len(), 2);
    assert_eq!(modal.rows[0].provider_id, ProviderId::Claude);
    assert_eq!(modal.rows[1].provider_id, ProviderId::Antigravity);

    // MultiPromoted opens the MultiSession window and closes the original single window.
    let mid = MultiSessionId::new();
    let now = OffsetDateTime::now_utc();
    let multi = xade_core::MultiSession {
        id: mid,
        workspace_id: ws,
        title: "My Solo Chat".into(),
        preview_snippet: "reply".into(),
        created_at: now,
        updated_at: now,
        team_id: None,
        archived: false,
    };
    let mut m1 = new_session_row();
    m1.workspace_id = ws;
    m1.multi_session_id = Some(mid);
    m1.agent_handle = Some("opus-1".into());
    let mut m2 = new_session_row();
    m2.workspace_id = ws;
    m2.provider_id = ProviderId::Antigravity;
    m2.multi_session_id = Some(mid);
    m2.agent_handle = Some("neon-1".into());
    let tm = xade_core::TeamMessage {
        id: uuid::Uuid::new_v4(),
        multi_session_id: mid,
        seq: 1,
        kind: TeamMessageKind::User {
            target: None,
            delivery: None,
        },
        content_text: "hello".into(),
        created_at: now,
    };
    app.on_app_event(AppEvent {
        session_id: None,
        kind: AppEventKind::MultiPromoted {
            source_session_id: src_id,
            multi,
            members: vec![(m1, Vec::new()), (m2, Vec::new())],
            team_messages: vec![tm],
        },
    });
    assert_eq!(open_kinds(&app), vec![WindowKind::MultiSession(mid)]);
    assert_eq!(app.focused(), Some(WindowKind::MultiSession(mid)));
    assert!(app.view == View::Workspace);
    assert!(!app.sessions.contains_key(&src_id));
    assert!(matches!(
        cmds.try_recv(),
        Ok(ManagerCmd::Close { session_id }) if session_id == src_id
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Two tabs in a pane on the left, two panes stacked on the right.
fn three_pane_layout(ids: [SessionId; 4]) -> SavedLayout {
    let one = |id| vec![Saved::Session(id)];
    SavedLayout {
        focused: 0,
        panes: vec![
            SavedPane {
                tabs: vec![Saved::Session(ids[0]), Saved::Session(ids[1])],
                active: 0,
            },
            SavedPane {
                tabs: one(ids[2]),
                active: 0,
            },
            SavedPane {
                tabs: one(ids[3]),
                active: 0,
            },
        ],
        tree: Some(SavedTree::Split {
            axis: SplitAxis::Horizontal,
            ratio: 0.3,
            first: Box::new(SavedTree::Leaf(0)),
            second: Box::new(SavedTree::Split {
                axis: SplitAxis::Vertical,
                ratio: 0.6,
                first: Box::new(SavedTree::Leaf(1)),
                second: Box::new(SavedTree::Leaf(2)),
            }),
        }),
    }
}

#[test]
fn restored_windows_arriving_out_of_order_keep_their_panes_tabs_and_splits() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let ids = [
        SessionId::new(),
        SessionId::new(),
        SessionId::new(),
        SessionId::new(),
    ];
    app.restore_plan = Some(crate::app::restore::RestorePlan::new(&three_pane_layout(
        ids,
    )));
    for i in [3, 1, 2, 0] {
        app.add_window(WindowKind::Session(ids[i]));
    }
    assert!(
        app.restore_plan.is_none(),
        "dropped once everything arrived"
    );
    assert_eq!(app.layout.panes.len(), 3);
    let pane_of = |i: usize| app.layout.pane_of(WindowKind::Session(ids[i])).unwrap();
    // Tabs keep their saved order and the saved active tab, whichever came first.
    let left = app.layout.pane(pane_of(0)).unwrap();
    assert_eq!(
        left.tabs,
        vec![WindowKind::Session(ids[0]), WindowKind::Session(ids[1])]
    );
    assert_eq!(left.active_tab(), Some(WindowKind::Session(ids[0])));
    assert_eq!(pane_of(0), pane_of(1));
    // The split tree is the saved one over the live panes.
    let want = LayoutNode::Split {
        axis: SplitAxis::Horizontal,
        ratio: 0.3,
        first: Box::new(LayoutNode::Leaf(pane_of(0))),
        second: Box::new(LayoutNode::Split {
            axis: SplitAxis::Vertical,
            ratio: 0.6,
            first: Box::new(LayoutNode::Leaf(pane_of(2))),
            second: Box::new(LayoutNode::Leaf(pane_of(3))),
        }),
    };
    assert_eq!(app.layout.tree, Some(want));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_restored_window_that_never_opens_leaves_the_rest_in_place() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let ids = [
        SessionId::new(),
        SessionId::new(),
        SessionId::new(),
        SessionId::new(),
    ];
    app.restore_plan = Some(crate::app::restore::RestorePlan::new(&three_pane_layout(
        ids,
    )));
    // The window of ids[2] (a whole pane) fails to open.
    for i in [0, 3, 1] {
        app.add_window(WindowKind::Session(ids[i]));
    }
    assert!(app.restore_plan.is_some(), "still waiting for ids[2]");
    app.finish_restore();
    assert!(app.restore_plan.is_none(), "nothing is restoring any more");
    assert_eq!(app.layout.panes.len(), 2);
    let left = app.layout.pane_of(WindowKind::Session(ids[0])).unwrap();
    let right = app.layout.pane_of(WindowKind::Session(ids[3])).unwrap();
    // The sibling of the missing pane takes its place; the left keeps its ratio.
    let want = LayoutNode::Split {
        axis: SplitAxis::Horizontal,
        ratio: 0.3,
        first: Box::new(LayoutNode::Leaf(left)),
        second: Box::new(LayoutNode::Leaf(right)),
    };
    assert_eq!(app.layout.tree, Some(want));
    // A window opened by hand after the restore is a tab of the focused pane again.
    let extra = WindowKind::Session(SessionId::new());
    app.add_window(extra);
    assert_eq!(app.layout.pane_of(extra), app.layout.focused_pane);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_tab_shortcuts_switch_and_close_only_in_the_focused_pane() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let kinds: Vec<WindowKind> = (0..3)
        .map(|_| {
            let session = new_session_row();
            let id = session.id;
            app.insert_vm(session, Vec::new());
            WindowKind::Session(id)
        })
        .collect();
    // Each opened in its own pane; put them together as tabs.
    let home = app.layout.pane_of(kinds[0]).unwrap();
    for k in &kinds[1..] {
        let from = app.layout.pane_of(*k).unwrap();
        assert!(app.layout.move_tab_to_pane(from, *k, home, None));
    }
    assert_eq!(app.layout.panes.len(), 1);
    app.view = View::Workspace;
    let other = app.layout.open_in_new_window(WindowKind::Guide, None);
    app.layout.focus_pane(app.layout.pane_of(kinds[0]).unwrap());
    // Cmd+1..3 pick tabs of this pane; Cmd+9 beyond the tabs does nothing.
    app.run_action(Action::FocusWindow(2));
    assert_eq!(app.focused(), Some(kinds[1]));
    app.run_action(Action::FocusWindow(9));
    assert_eq!(app.focused(), Some(kinds[1]));
    // Ctrl+Tab and Ctrl+Shift+Tab cycle, wrapping, without leaving the pane.
    assert!(app.action_enabled(Action::NextWindow));
    app.run_action(Action::NextWindow);
    assert_eq!(app.focused(), Some(kinds[2]));
    app.run_action(Action::NextWindow);
    assert_eq!(app.focused(), Some(kinds[0]));
    app.run_action(Action::PrevWindow);
    assert_eq!(app.focused(), Some(kinds[2]));
    // A pane with one tab has nothing to cycle.
    app.layout.focus_pane(other);
    assert!(!app.action_enabled(Action::NextWindow));
    // Cmd+W closes the active tab only; the pane stays while it has tabs.
    app.layout.focus_pane(app.layout.pane_of(kinds[0]).unwrap());
    app.run_action(Action::CloseWindow);
    assert!(!app.layout.contains_kind(kinds[2]));
    assert_eq!(app.layout.pane_of(kinds[0]), app.layout.pane_of(kinds[1]));
    assert!(app.layout.contains_kind(kinds[0]) && app.layout.contains_kind(kinds[1]));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn closing_a_running_session_prompts_before_closing() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let idle = new_session_row();
    let idle_id = idle.id;
    app.insert_vm(idle, Vec::new());
    let busy = new_session_row();
    let busy_id = busy.id;
    app.insert_vm(busy, Vec::new());
    app.sessions.get_mut(&busy_id).unwrap().status = SessionStatus::Streaming;

    // Closing an idle session closes immediately without prompting.
    app.close_tabs(vec![WindowKind::Session(idle_id)]);
    assert!(app.pending_close_tabs.is_none());
    assert!(!app.sessions.contains_key(&idle_id));

    // Closing a streaming session defers to confirmation.
    app.close_tabs(vec![WindowKind::Session(busy_id)]);
    assert_eq!(
        app.pending_close_tabs,
        Some(vec![WindowKind::Session(busy_id)])
    );
    assert!(app.sessions.contains_key(&busy_id));

    // Confirming closes it.
    app.confirm_close_tabs();
    assert!(app.pending_close_tabs.is_none());
    assert!(!app.sessions.contains_key(&busy_id));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Closing stops the CLI, and its background agents with it: an idle session whose agents still
/// run asks first, and counts toward the quit prompt.
#[test]
fn closing_a_session_with_background_agents_prompts_before_closing() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let row = new_session_row();
    let id = row.id;
    app.insert_vm(row, Vec::new());
    let vm = app.sessions.get_mut(&id).unwrap();
    vm.status = SessionStatus::Idle;
    vm.background = 1;
    assert_eq!(app.busy_sessions(), 1);

    app.close_tabs(vec![WindowKind::Session(id)]);
    assert_eq!(app.pending_close_tabs, Some(vec![WindowKind::Session(id)]));
    assert!(app.sessions.contains_key(&id));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn usage_is_read_only_while_its_window_is_open() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let ctx = egui::Context::default();
    app.poll_usage(&ctx);
    assert!(app.usage.is_none());

    app.open_usage();
    assert_eq!(app.focused(), Some(WindowKind::Usage));
    let gen = app.usage.as_ref().unwrap().gen;
    assert!(app.usage.as_ref().unwrap().in_flight);
    app.on_usage(gen, Ok(xade_store::UsageReport::default()));
    app.poll_usage(&ctx);
    assert!(!app.usage.as_ref().unwrap().in_flight, "read just now");

    app.close_usage();
    app.on_usage(gen, Ok(xade_store::UsageReport::default()));
    assert!(app.usage.is_none() && app.layout.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

/// Waits for the layout written off the UI thread to satisfy `done`.
fn wait_for_layout(file: &Path, done: impl Fn(&SavedLayout) -> bool) -> SavedLayout {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let layout = crate::windows::saved::load_layout(file);
        if done(&layout) || Instant::now() > deadline {
            return layout;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn terminals_database_usage_and_git_windows_are_saved_and_come_back_in_their_panes() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let file = crate::windows::saved::path(&dir.join("settings.json"));
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    app.windows_file = Some(file.clone());
    // Two shells in one folder, then the database, each other view in a pane of its own.
    for _ in 0..2 {
        let id = app.terminals.insert(TerminalVm::new(None, dir.clone()));
        app.add_window(WindowKind::Terminal(id));
    }
    app.database.get_or_insert_with(DatabaseVm::default);
    app.add_window(WindowKind::Database);
    app.request_new_window(None);
    app.usage.get_or_insert_with(UsageVm::default);
    app.add_window(WindowKind::Usage);
    app.request_new_window(None);
    app.git_window.get_or_insert_with(GitWindowVm::default);
    app.add_window(WindowKind::Git);
    app.request_new_window(None);
    app.open_changes_review();
    let saved = wait_for_layout(&file, |l| l.panes.len() == 4);
    let tabs: Vec<Vec<Saved>> = saved.panes.iter().map(|p| p.tabs.clone()).collect();
    assert_eq!(
        tabs,
        vec![
            vec![
                Saved::Terminal(dir.clone()),
                Saved::Terminal(dir.clone()),
                Saved::Database
            ],
            vec![Saved::Usage],
            vec![Saved::Git],
            vec![Saved::ChangesReview],
        ]
    );
    app.terminals.close_all();

    let mut again = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace2.db"));
    again.restore_windows(file);
    let kinds = open_kinds(&again);
    assert_eq!(again.layout.panes.len(), 4);
    assert!(matches!(kinds[0], WindowKind::Terminal(_)));
    assert!(matches!(kinds[1], WindowKind::Terminal(_)));
    assert_ne!(kinds[0], kinds[1], "two shells, not one");
    assert_eq!(
        kinds[2..5],
        [WindowKind::Database, WindowKind::Usage, WindowKind::Git]
    );
    assert!(matches!(kinds[5], WindowKind::ChangesReview(_)));
    assert_eq!(
        again.layout.panes[0].active, 2,
        "the database tab was active"
    );
    // Restoring starts no analysis: the Changes Review window is blank, with nothing running.
    let pr = again.changes_review_windows.values().next().unwrap();
    assert!(!pr.review.loading && pr.review.review.is_none() && pr.started);
    assert!(again.restore_plan.is_none(), "nothing is left to wait for");
    again.terminals.close_all();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_layout_saved_as_blast_radius_restores_the_changes_review_without_analyzing() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let file = crate::windows::saved::path(&dir.join("settings.json"));
    std::fs::write(&file, "blast_radius\n").unwrap();
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    app.restore_windows(file);
    assert!(matches!(
        open_kinds(&app).as_slice(),
        [WindowKind::ChangesReview(_)]
    ));
    let pr = app.changes_review_windows.values().next().unwrap();
    assert!(!pr.review.loading && pr.review.review.is_none() && pr.started);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn preview_windows_focus_existing_and_close_with_their_owner() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    let sid = SessionId::new();
    let owner = ShaderOwner::Session(sid);
    let picture = |name: &str| crate::windows::preview::PreviewContent::Picture {
        owner,
        title: name.into(),
        current: crate::chat::media::MediaKey::Url(format!("https://example.invalid/{name}.png")),
        before_after: None,
    };
    let first = app.open_preview(picture("a"));
    assert_eq!(
        app.open_preview(picture("a")),
        first,
        "same preview focuses"
    );
    assert_eq!(app.previews.len(), 1);
    assert_eq!(
        app.layout
            .all_kinds()
            .filter(|k| matches!(k, WindowKind::Preview(_)))
            .count(),
        1
    );
    assert_eq!(app.focused(), Some(WindowKind::Preview(first)));
    let second = app.open_preview(picture("b"));
    assert_ne!(first, second, "any number of previews can be open");
    assert_eq!(app.previews.len(), 2);
    assert_eq!(app.open_preview(picture("a")), first);
    assert_eq!(app.focused(), Some(WindowKind::Preview(first)));
    // Closing the owner session window closes every preview it owns.
    app.close_session(sid);
    assert!(app.previews.is_empty());
    assert!(!app
        .layout
        .all_kinds()
        .any(|k| matches!(k, WindowKind::Preview(_))));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn closing_a_canvas_preview_window_returns_the_live_card_and_previews_are_not_saved() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let file = crate::windows::saved::path(&dir.join("settings.json"));
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    app.windows_file = Some(file.clone());
    let sid = SessionId::new();
    let owner = ShaderOwner::Session(sid);
    let hash = 4242u64;
    let card = crate::chat::canvas::live::LiveCardKey::new(owner, hash);
    let content = crate::windows::preview::PreviewContent::Canvas {
        owner,
        title: "Demo".into(),
        source: "<p>hi</p>".into(),
        source_hash: hash,
    };
    app.add_window(WindowKind::Session(sid));
    let saved = wait_for_layout(&file, |l| !l.panes.is_empty());
    assert_eq!(saved.panes[0].tabs, vec![Saved::Session(sid)]);
    let id = app.open_preview(content);
    assert!(app.media.canvases.live.preview_open(card));
    // A preview is never written to windows.txt.
    app.save_windows();
    let saved = wait_for_layout(&file, |l| l.panes[0].tabs == vec![Saved::Session(sid)]);
    assert_eq!(saved.panes[0].tabs, vec![Saved::Session(sid)]);
    app.close_preview_window(id);
    assert!(!app.media.canvases.live.preview_open(card));
    assert!(app.previews.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_canvas_preview_keeps_the_last_live_picture_and_closes_with_its_owner() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    let sid = SessionId::new();
    let owner = ShaderOwner::Session(sid);
    let hash = 9191u64;
    let card = crate::chat::canvas::live::LiveCardKey::new(owner, hash);
    let key = crate::chat::canvas::snapshot_key(hash, ctx.pixels_per_point());
    let image = std::sync::Arc::new(egui::ColorImage::filled([8, 5], egui::Color32::RED));
    app.media
        .canvases
        .live
        .simulate_live_for_test(&ctx, owner, key, image);
    let id = app.open_preview(crate::windows::preview::PreviewContent::Canvas {
        owner,
        title: "Demo".into(),
        source: "<p>hi</p>".into(),
        source_hash: hash,
    });
    assert!(app.media.canvases.live.preview_open(card));
    assert!(
        matches!(
            app.media.canvases.snapshot_state(&key),
            Some(crate::chat::media::MediaState::Ready { .. })
        ),
        "the chat card keeps the last live picture"
    );
    app.close_session(sid);
    assert!(app.previews.is_empty());
    assert!(!app.window_exists(WindowKind::Preview(id)));
    assert!(!app.media.canvases.live.preview_open(card));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn refocusing_a_pair_preview_opens_the_currently_selected_side() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    let owner = ShaderOwner::Session(SessionId::new());
    let before = crate::chat::media::MediaKey::Url("https://example.invalid/before.png".into());
    let after = crate::chat::media::MediaKey::Url("https://example.invalid/after.png".into());
    let pair =
        |current: crate::chat::media::MediaKey| crate::windows::preview::PreviewContent::Picture {
            owner,
            title: "pair".into(),
            current,
            before_after: Some((before.clone(), after.clone())),
        };
    let id = app.open_preview(pair(before.clone()));
    assert_eq!(app.previews[&id].content, pair(before.clone()));
    assert_eq!(app.open_preview(pair(after.clone())), id);
    assert_eq!(
        app.previews[&id].content,
        pair(after.clone()),
        "the existing window switches to the card's newly selected side"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn each_changes_review_is_a_window_of_its_own_like_a_shell() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    app.open_changes_review();
    app.open_changes_review();
    let kinds = open_kinds(&app);
    assert_eq!(kinds.len(), 2, "a click opens another one: {kinds:?}");
    assert_ne!(kinds[0], kinds[1]);
    assert_eq!(app.changes_review_windows.len(), 2);
    // Each keeps its own review: closing one leaves the other as it was.
    let (WindowKind::ChangesReview(first), WindowKind::ChangesReview(second)) =
        (kinds[0], kinds[1])
    else {
        panic!("not Changes Review windows: {kinds:?}");
    };
    app.changes_review_windows.get_mut(&second).unwrap().repo = Some(dir.clone());
    app.close_changes_review_window(first);
    assert!(!app.window_exists(kinds[0]) && app.window_exists(kinds[1]));
    assert_eq!(app.changes_review_windows[&second].repo, Some(dir.clone()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_second_shell_in_the_same_folder_keeps_its_active_tab() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let file = crate::windows::saved::path(&dir.join("settings.json"));
    let layout = SavedLayout {
        focused: 0,
        panes: vec![SavedPane {
            tabs: vec![
                Saved::Terminal(dir.clone()),
                Saved::Terminal(dir.clone()),
                Saved::Git,
            ],
            active: 1,
        }],
        tree: Some(SavedTree::Leaf(0)),
    };
    crate::windows::saved::save_layout(&file, &layout).unwrap();
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    app.restore_windows(file);
    assert_eq!(app.layout.panes.len(), 1);
    let pane = &app.layout.panes[0];
    assert_eq!(pane.tabs.len(), 3);
    assert_eq!(pane.active, 1);
    assert!(matches!(pane.tabs[1], WindowKind::Terminal(_)));
    app.terminals.close_all();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_shell_whose_folder_is_gone_is_skipped_and_restore_off_skips_every_view() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let file = crate::windows::saved::path(&dir.join("settings.json"));
    save_one_pane(
        &file,
        &[Saved::Terminal(dir.join("gone")), Saved::Usage, Saved::Git],
    );
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    app.restore_windows(file.clone());
    assert_eq!(open_kinds(&app), vec![WindowKind::Usage, WindowKind::Git]);
    assert!(app.restore_plan.is_none());

    // Its own file: the first app still writes `file` in the background.
    let other = dir.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let file = crate::windows::saved::path(&other.join("settings.json"));
    save_one_pane(
        &file,
        &[
            Saved::Terminal(dir.clone()),
            Saved::Database,
            Saved::Usage,
            Saved::Git,
        ],
    );
    let mut off = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace2.db"));
    off.config.restore_windows = false;
    off.restore_windows(file);
    assert!(off.layout.is_empty());
    assert!(off.database.is_none() && off.usage.is_none() && off.git_window.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_saved_shell_whose_folder_is_gone_is_skipped_reported_and_dropped_from_the_list() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let file = crate::windows::saved::path(&dir.join("settings.json"));
    let gone = dir.join("gone");
    let layout = SavedLayout {
        focused: 0,
        panes: vec![SavedPane {
            tabs: vec![Saved::Git, Saved::Terminal(gone.clone()), Saved::Usage],
            active: 1,
        }],
        tree: Some(SavedTree::Leaf(0)),
    };
    crate::windows::saved::save_layout(&file, &layout).unwrap();
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    app.restore_windows(file.clone());
    assert_eq!(open_kinds(&app), vec![WindowKind::Git, WindowKind::Usage]);
    let (report, _) = app.errors.current().expect("reported");
    assert_eq!(report.title, crate::i18n::EN.app.err_restore_window);
    assert!(report.message.contains("gone"), "{}", report.message);
    // The tab that was active is gone: the next one is.
    let pane = &app.layout.panes[0];
    assert_eq!(pane.tabs[pane.active], WindowKind::Usage);
    // The list on disk loses the shell.
    let saved = wait_for_layout(&file, |l| l.panes[0].tabs.len() == 2);
    assert_eq!(saved.panes[0].tabs, vec![Saved::Git, Saved::Usage]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_restored_shell_that_fails_to_start_is_closed_and_reported_but_a_new_one_keeps_its_banner() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let file = crate::windows::saved::path(&dir.join("settings.json"));
    save_one_pane(&file, &[Saved::Git, Saved::Terminal(dir.clone())]);
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    app.restore_windows(file);
    let id = *app
        .restoring_terminals
        .iter()
        .next()
        .expect("a shell is starting");
    assert!(open_kinds(&app).contains(&WindowKind::Terminal(id)));
    app.on_msg(UiMsg::TerminalReady {
        id,
        result: Err("no such shell".into()),
    });
    assert_eq!(open_kinds(&app), vec![WindowKind::Git]);
    assert!(app.restoring_terminals.is_empty() && app.terminals.get(id).is_none());
    let (report, _) = app.errors.current().expect("reported");
    assert_eq!(report.title, crate::i18n::EN.app.err_restore_window);
    assert!(
        report.message.contains("no such shell"),
        "{}",
        report.message
    );
    app.errors.dismiss();
    // A shell the person opened keeps its window, which shows what went wrong.
    let own = app.terminals.insert(TerminalVm::new(None, dir.clone()));
    app.add_window(WindowKind::Terminal(own));
    app.on_msg(UiMsg::TerminalReady {
        id: own,
        result: Err("no such shell".into()),
    });
    assert!(open_kinds(&app).contains(&WindowKind::Terminal(own)));
    assert!(app.errors.current().is_none());
    app.terminals.close_all();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_restored_file_that_fails_to_open_is_closed_reported_and_ends_the_restore() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let file = crate::windows::saved::path(&dir.join("settings.json"));
    let missing = dir.join("missing.rs");
    save_one_pane(&file, &[Saved::File(missing.clone()), Saved::Git]);
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    app.restore_windows(file);
    assert!(!app.restoring.is_empty(), "the file is still being read");
    app.on_msg(UiMsg::FileOpened {
        path: missing.clone(),
        content: Err("No such file".into()),
    });
    assert!(app.editors.find_path(&missing).is_none());
    assert_eq!(open_kinds(&app), vec![WindowKind::Git]);
    assert!(app.restore_plan.is_none() && app.restoring.is_empty());
    let (report, _) = app.errors.current().expect("reported");
    assert_eq!(report.title, crate::i18n::EN.app.err_restore_window);
    assert!(report.message.contains("missing.rs"), "{}", report.message);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_window_listed_twice_in_the_saved_file_opens_once_and_the_restore_finishes() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let file = crate::windows::saved::path(&dir.join("settings.json"));
    std::fs::write(
        &file,
        "v2\npane 0\ndatabase\npane 0\ndatabase\nusage\ntree H 0.500 (L 0) (L 1)\n",
    )
    .unwrap();
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    app.restore_windows(file);
    assert_eq!(
        open_kinds(&app),
        vec![WindowKind::Database, WindowKind::Usage]
    );
    assert!(app.restore_plan.is_none(), "nothing is left to wait for");
    assert!(app.errors.current().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn turning_restore_windows_off_or_on_in_settings_rewrites_the_list_at_once() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let file = crate::windows::saved::path(&dir.join("settings.json"));
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    app.windows_file = Some(file.clone());
    app.git_window.get_or_insert_with(GitWindowVm::default);
    app.add_window(WindowKind::Git);
    wait_for_layout(&file, |l| l.panes.len() == 1);
    let off = Config {
        restore_windows: false,
        ..app.config.clone()
    };
    app.change_config(off);
    let cleared = wait_for_layout(&file, |l| l.panes.is_empty());
    assert!(cleared.panes.is_empty());
    let on = Config {
        restore_windows: true,
        ..app.config.clone()
    };
    app.change_config(on);
    let back = wait_for_layout(&file, |l| l.panes.len() == 1);
    assert_eq!(back.panes[0].tabs, vec![Saved::Git]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_session_that_cannot_reopen_is_named_from_the_saved_list() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let file = crate::windows::saved::path(&dir.join("settings.json"));
    let gone = SessionId::new();
    save_one_pane(&file, &[Saved::Session(gone)]);
    let mut text = std::fs::read_to_string(&file).unwrap();
    text.push_str(&format!(
        "name {}\tClaude Code\t/work/app\tFix the login\n",
        gone.0
    ));
    std::fs::write(&file, text).unwrap();
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    app.restore_windows(file);
    app.on_msg(UiMsg::App(Box::new(AppEvent {
        session_id: Some(gone),
        kind: AppEventKind::Error("session not found".into()),
    })));
    let (report, _) = app.errors.current().expect("reported");
    assert_eq!(report.title, crate::i18n::EN.app.err_restore_window);
    assert_eq!(report.message, "session not found");
    assert_eq!(
        report.details,
        format!(
            "Session: Fix the login\nAgent: Claude Code\nFolder: /work/app\nID: {}",
            gone.0
        )
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A session is stored with its first message; saving it sooner would leave a window that can
/// never reopen.
#[test]
fn a_new_session_is_saved_only_once_it_is_stored() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    let file = crate::windows::saved::path(&dir.join("settings.json"));
    app.windows_file = Some(file.clone());
    let mut session = new_session_row();
    session.title = "Fix the login".into();
    let id = session.id;
    let event = |kind| {
        UiMsg::App(Box::new(AppEvent {
            session_id: Some(id),
            kind,
        }))
    };
    app.open_git_window();
    app.on_msg(event(AppEventKind::SessionCreated(session)));
    let tabs =
        |l: &SavedLayout| -> Vec<Saved> { l.panes.iter().flat_map(|p| p.tabs.clone()).collect() };
    let before = wait_for_layout(&file, |l| !l.panes.is_empty());
    assert_eq!(tabs(&before), vec![Saved::Git]);
    app.on_msg(event(AppEventKind::SessionStored));
    let after = wait_for_layout(&file, |l| tabs(l).contains(&Saved::Session(id)));
    assert_eq!(tabs(&after), vec![Saved::Git, Saved::Session(id)]);
    let labels = crate::windows::saved::load_labels(&file);
    assert_eq!(labels[&id.0].title, "Fix the login");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn switching_tabs_saves_the_active_tab_per_pane() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    let file = crate::windows::saved::path(&dir.join("settings.json"));
    app.windows_file = Some(file.clone());
    app.open_git_window();
    app.open_usage();
    app.open_database();
    let initial = wait_for_layout(&file, |l| l.panes.len() == 1 && l.panes[0].tabs.len() == 3);
    assert_eq!(initial.panes[0].active, 2);

    // Switching via shortcut saves the new active tab.
    app.run_action(Action::FocusWindow(1));
    let after_focus = wait_for_layout(&file, |l| l.panes[0].active == 0);
    assert_eq!(after_focus.panes[0].active, 0);

    // Cycling tabs saves the new active tab.
    app.run_action(Action::NextWindow);
    let after_cycle = wait_for_layout(&file, |l| l.panes[0].active == 1);
    assert_eq!(after_cycle.panes[0].active, 1);

    // Restoring from that saved layout reopens the pane on the saved active tab.
    let (mut restored, dir2) = two_provider_app(&rt);
    restored.restore_windows(file.clone());
    assert_eq!(restored.layout.panes.len(), 1);
    assert_eq!(restored.layout.panes[0].active, 1);
    assert_eq!(
        restored.layout.panes[0].active_tab(),
        Some(WindowKind::Usage)
    );

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&dir2);
}

#[test]
fn restored_chats_loading_later_keep_the_selected_tab_and_pane() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let file = crate::windows::saved::path(&dir.join("settings.json"));
    let rows = [new_session_row(), new_session_row(), new_session_row()];
    let kind = |i: usize| WindowKind::Session(rows[i].id);
    // Two panes: the second one focused, the first showing its first tab.
    let (a, b, c) = (rows[0].id.0, rows[1].id.0, rows[2].id.0);
    std::fs::write(
        &file,
        format!("v2\npane 0\nsession {a}\nsession {b}\npane 0\nsession {c}\nfocus 1\ntree H 0.500 (L 0) (L 1)\n"),
    )
    .unwrap();

    app.restore_windows(file.clone());
    // The histories arrive afterwards, in any order.
    for i in [2, 0, 1] {
        app.insert_vm(rows[i].clone(), Vec::new());
    }

    let active = |i: usize| {
        let pane = app.layout.pane_of(kind(i)).unwrap();
        app.layout.pane(pane).unwrap().active_tab()
    };
    assert_eq!(active(0), Some(kind(0)));
    assert_eq!(app.focused(), Some(kind(2)));
    assert!(app.sessions[&rows[2].id].focus_input);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The text of one drawn frame.
fn drawn_text(app: &mut App, ctx: &egui::Context) -> String {
    fn walk(shape: &egui::Shape, out: &mut String) {
        match shape {
            egui::Shape::Text(t) => out.extend([t.galley.text(), "\n"]),
            egui::Shape::Vec(list) => list.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 800.0),
        )),
        ..Default::default()
    };
    let mut frame = ctx.run_ui(input, |ui| app.draw(ui));
    frame.textures_delta.clear();
    let mut out = String::new();
    frame.shapes.iter().for_each(|c| walk(&c.shape, &mut out));
    out
}

#[test]
fn a_session_still_loading_has_its_tab_and_leaves_no_trace_when_closed_or_failed() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = two_provider_app(&rt);
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let event = |id, kind| {
        UiMsg::App(Box::new(AppEvent {
            session_id: Some(id),
            kind,
        }))
    };
    let id = SessionId::new();
    app.open_session(id);
    assert_eq!(open_kinds(&app), vec![WindowKind::Session(id)]);
    drawn_text(&mut app, &ctx);
    let text = drawn_text(&mut app, &ctx);
    assert!(text.contains(crate::i18n::EN.app.loading), "{text}");
    let hidden = crate::i18n::EN.workspace.workspace_opening_session;
    assert!(!text.contains(hidden), "{text}");

    // Closed while loading: the history arriving afterwards does not reopen the tab.
    app.close_session(id);
    let mut session = new_session_row();
    session.id = id;
    app.on_msg(event(
        id,
        AppEventKind::SessionOpened {
            session,
            messages: Vec::new(),
        },
    ));
    assert!(open_kinds(&app).is_empty());
    assert!(!app.sessions.contains_key(&id));

    // A failed open takes its loading tab with it.
    app.open_session(id);
    app.on_msg(event(id, AppEventKind::Error("not found".into())));
    assert!(open_kinds(&app).is_empty());
    assert!(app.errors.current().is_some());
    let _ = std::fs::remove_dir_all(&dir);
}
