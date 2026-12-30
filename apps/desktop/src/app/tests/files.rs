use super::*;
use crate::chat::rich::path_links::ChatLink;

#[test]
fn a_chat_link_to_a_web_page_goes_to_the_browser_and_others_to_the_editor() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    app.open_chat_link(ChatLink {
        path: dir.join("page.HTML"),
        line: Some(3),
    });
    assert_eq!(app.media.canvases.take_jobs().len(), 1);
    assert!(
        app.events_rx.try_recv().is_err(),
        "not read into the editor"
    );
    app.open_chat_link(ChatLink {
        path: dir.join("notes.md"),
        line: None,
    });
    assert!(app.media.canvases.take_jobs().is_empty());
    let msg = app.events_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(msg, UiMsg::FileOpened { .. }));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_chat_link_with_a_line_arms_it_on_a_window_still_loading_and_on_one_already_open() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let file = dir.join("big.rs");
    std::fs::write(&file, "fn a() {}\n".repeat(100)).unwrap();
    let link = |line| ChatLink {
        path: file.clone(),
        line,
    };

    // A new window loads off the UI thread: the line waits there, and survives the read.
    app.open_chat_link(link(Some(40)));
    let id = app.editors.find_path(&file).expect("a window");
    assert!(app.editors.map[&id].loading);
    assert_eq!(app.editors.map[&id].pending_line, Some(40));
    let msg = app.events_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    app.on_msg(msg);
    let vm = &app.editors.map[&id];
    assert!(!vm.loading && vm.pending_line == Some(40));

    // The window is open: another link moves the line, and a plain one leaves it alone.
    app.open_chat_link(link(Some(7)));
    assert_eq!(app.editors.map[&id].pending_line, Some(7));
    app.editors.map.get_mut(&id).unwrap().pending_line = None;
    app.open_chat_link(link(None));
    assert_eq!(app.editors.map[&id].pending_line, None);
    assert!(app.events_rx.try_recv().is_err(), "no second window read");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_line_takes_a_markdown_preview_back_to_its_source_and_a_picture_has_none() {
    let mut eds = editor::Editors::default();
    let md = eds.create(Some(PathBuf::from("/w/a.md")), "# T\n".into());
    let vm = eds.map.get_mut(&md).unwrap();
    vm.preview = true;
    vm.go_to_line(None);
    assert!(
        vm.preview && vm.pending_line.is_none(),
        "no line, no change"
    );
    vm.go_to_line(Some(3));
    assert!(!vm.preview, "lines exist in the source");
    assert_eq!(vm.pending_line, Some(3));

    let img = eds.create_image(
        PathBuf::from("/w/a.png"),
        egui::ColorImage::filled([2, 2], egui::Color32::WHITE),
    );
    let vm = eds.map.get_mut(&img).unwrap();
    vm.go_to_line(Some(3));
    assert_eq!(vm.pending_line, None);
}

#[test]
fn a_fork_reads_the_prompt_file_off_thread_and_stays_off_until_it_ends() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = tx;
    app.config_watch = Some(config::Watch::new(dir.join("settings.json")));
    std::fs::create_dir_all(dir.join("prompts")).unwrap();
    std::fs::write(dir.join("prompts/mine.md"), "my prompt").unwrap();
    app.config.fork_handoff_prompt = PathBuf::from("prompts/mine.md");
    std::fs::write(dir.join("prompts/resume.md"), "my resume").unwrap();
    app.config.fork_resume_prompt = PathBuf::from("prompts/resume.md");
    let session = new_session_row();
    let id = session.id;
    app.insert_vm(session, Vec::new());

    app.fork_session(id, ProviderId::Claude);
    assert!(
        app.sessions[&id].fork_preparing,
        "off at once, before the read"
    );
    assert!(
        cmds.try_recv().is_err(),
        "nothing is sent before the file is read"
    );
    pump(&mut app);
    match cmds.try_recv() {
        Ok(ManagerCmd::Fork {
            session_id,
            provider,
            handoff_prompt,
            resume_prompt,
        }) => assert_eq!(
            (session_id, provider, handoff_prompt.as_str(), resume_prompt),
            (id, ProviderId::Claude, "my prompt", "my resume".to_string())
        ),
        _ => panic!("no Fork sent"),
    }
    assert!(app.warning_text().is_none());

    // The manager's events keep it off, then clear it, for the source session.
    let event = |kind| AppEvent {
        session_id: Some(id),
        kind,
    };
    app.on_app_event(event(AppEventKind::ForkPreparing { from: id }));
    assert!(app.sessions[&id].fork_preparing);
    // An unrelated error for the source does not end the fork.
    app.on_app_event(event(AppEventKind::Error("nope".into())));
    assert!(app.sessions[&id].fork_preparing);
    // A failed fork ends it, and shows its message like any error.
    assert_eq!(app.errors.pending(), 1, "the unrelated error");
    app.on_app_event(event(AppEventKind::ForkFailed {
        from: id,
        message: "Could not fork the session: x".into(),
    }));
    assert!(!app.sessions[&id].fork_preparing);
    assert_eq!(app.errors.pending(), 2);
    app.errors.dismiss();
    let (report, _) = app.errors.current().unwrap();
    assert!(report.message.contains("Could not fork"));
    app.on_app_event(event(AppEventKind::ForkPreparing { from: id }));
    app.on_app_event(AppEvent {
        session_id: Some(SessionId::new()),
        kind: AppEventKind::SessionForked {
            from: id,
            session_id: SessionId::new(),
        },
    });
    assert!(!app.sessions[&id].fork_preparing);

    // A missing file sends the bundled prompt and warns.
    while cmds.try_recv().is_ok() {}
    app.config.fork_handoff_prompt = PathBuf::from("prompts/gone.md");
    app.config.fork_resume_prompt = PathBuf::from("prompts/gone-resume.md");
    app.fork_session(id, ProviderId::Claude);
    pump_until_fork(&mut app, &mut cmds);
    match cmds.try_recv() {
        Ok(ManagerCmd::Fork {
            handoff_prompt,
            resume_prompt,
            ..
        }) => {
            assert_eq!(handoff_prompt, config::BUNDLED_FORK_PROMPT);
            assert_eq!(resume_prompt, config::BUNDLED_FORK_RESUME_PROMPT);
        }
        _ => panic!("no Fork sent"),
    }
    assert!(app
        .warning_text()
        .is_some_and(|w| w.contains("gone.md") && w.contains("gone-resume.md")));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn dropped_files_become_mentions_without_a_pointer_position() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let session = new_session_row();
    let id = session.id;
    app.insert_vm(session, Vec::new());
    app.sessions.get_mut(&id).unwrap().cwd = dir.clone();
    app.add_window(WindowKind::Session(id));
    app.focus(WindowKind::Session(id));
    app.view = View::Workspace;
    std::fs::write(dir.join("a.rs"), "x").unwrap();
    std::fs::write(dir.join("b.rs"), "x").unwrap();

    // A drag from Finder on macOS carries no pointer position.
    let ctx = egui::Context::default();
    let raw = egui::RawInput {
        dropped_files: vec![std::sync::Arc::new(Dropped(dir.join("a.rs")))],
        ..Default::default()
    };
    ctx.run_pass(raw, |ctx| app.handle_drops(ctx))
        .drop_without_applying_deltas();
    assert_eq!(app.sessions[&id].input, "#a.rs ");
    assert!(app.warning_text().is_none());

    // On Home there is no session window, so a supported file opens as a regular file instead.
    app.view = View::Home;
    let raw = egui::RawInput {
        dropped_files: vec![std::sync::Arc::new(Dropped(dir.join("b.rs")))],
        ..Default::default()
    };
    ctx.run_pass(raw, |ctx| app.handle_drops(ctx))
        .drop_without_applying_deltas();
    assert_eq!(app.sessions[&id].input, "#a.rs ");
    assert!(app.view == View::Workspace);
    assert!(app
        .editors
        .find_path(&crate::workspace::file_tree::normalize_path(
            &dir.join("b.rs")
        ))
        .is_some());
    assert!(app.warning_text().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

fn wayland_state(
    hover: Option<egui::Pos2>,
    drops: Vec<(egui::Pos2, Vec<PathBuf>)>,
) -> Option<std::sync::Arc<std::sync::Mutex<crate::workspace::wayland_dnd::WaylandDndState>>> {
    Some(std::sync::Arc::new(std::sync::Mutex::new(
        crate::workspace::wayland_dnd::WaylandDndState { hover, drops },
    )))
}

fn pane_geom(id: PaneId, rect: egui::Rect, tabs: usize) -> crate::workspace::tab_drag::PaneGeom {
    let bar = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), 30.0));
    crate::workspace::tab_drag::PaneGeom {
        id,
        rect,
        bar,
        collapsed: false,
        tab_rects: (0..tabs)
            .map(|i| {
                (
                    i,
                    egui::Rect::from_min_size(
                        egui::pos2(rect.left() + 100.0 * i as f32, rect.top()),
                        egui::vec2(100.0, 30.0),
                    ),
                )
            })
            .collect(),
        tabs,
    }
}

fn drain_wayland_drops(app: &mut App) {
    let ctx = egui::Context::default();
    ctx.run_pass(egui::RawInput::default(), |ctx| app.handle_drops(ctx))
        .drop_without_applying_deltas();
}

#[test]
fn wayland_drop_uses_exact_pointer_and_keeps_draft() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let session = new_session_row();
    let id = session.id;
    app.insert_vm(session, Vec::new());
    {
        let vm = app.sessions.get_mut(&id).unwrap();
        vm.cwd = dir.clone();
        vm.input = "draft".into();
    }
    app.focus(WindowKind::Session(id));
    app.view = View::Workspace;
    let pane_id = app.layout.pane_of(WindowKind::Session(id)).unwrap();
    let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 300.0));
    app.pane_geoms = vec![pane_geom(pane_id, rect, 1)];

    let file = dir.join("a.rs");
    std::fs::write(&file, "x").unwrap();
    let pos = egui::pos2(100.0, 150.0);
    app.wayland_dnd = wayland_state(Some(pos), vec![(pos, vec![file])]);
    assert_eq!(
        crate::workspace::wayland_dnd::hover(&app.wayland_dnd),
        Some(pos)
    );
    drain_wayland_drops(&mut app);

    assert_eq!(app.sessions[&id].input, "draft #a.rs ");
    assert!(app.sessions[&id].focus_input);
    assert!(app.warning_text().is_none());
    assert!(crate::workspace::wayland_dnd::take_drops(&app.wayland_dnd).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wayland_drop_on_inactive_session_tab_activates_and_attaches() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (s1, s2) = (new_session_row(), new_session_row());
    let (id1, id2) = (s1.id, s2.id);
    app.insert_vm(s1, Vec::new());
    app.insert_vm(s2, Vec::new());
    {
        let vm1 = app.sessions.get_mut(&id1).unwrap();
        vm1.cwd = dir.clone();
        let vm2 = app.sessions.get_mut(&id2).unwrap();
        vm2.cwd = dir.clone();
        vm2.input = "draft".into();
    }
    let pane_id = app.layout.pane_of(WindowKind::Session(id1)).unwrap();
    assert_eq!(app.layout.pane_of(WindowKind::Session(id2)), Some(pane_id));
    app.layout.focus_tab_index(pane_id, 0);
    app.view = View::Workspace;
    let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 300.0));
    let pane = pane_geom(pane_id, rect, 2);
    let tab_center = pane.tab_rects[1].1.center();
    app.pane_geoms = vec![pane];

    let file = dir.join("b.rs");
    std::fs::write(&file, "x").unwrap();
    app.wayland_dnd = wayland_state(None, vec![(tab_center, vec![file])]);
    drain_wayland_drops(&mut app);

    assert_eq!(
        app.layout.pane(pane_id).unwrap().active_tab(),
        Some(WindowKind::Session(id2))
    );
    assert_eq!(app.sessions[&id2].input, "draft #b.rs ");
    assert_eq!(app.sessions[&id1].input, "");
    assert!(app.warning_text().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wayland_drop_on_an_editor_covering_a_chat_opens_supported_files_and_skips_unsupported() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let session = new_session_row();
    let id = session.id;
    app.insert_vm(session, Vec::new());
    {
        let vm = app.sessions.get_mut(&id).unwrap();
        vm.cwd = dir.clone();
        vm.input = "draft".into();
    }
    app.focus(WindowKind::Session(id));
    let chat_pane = app.layout.pane_of(WindowKind::Session(id)).unwrap();
    let editor = app.editors.create(None, "editor".into());
    let editor_pane = app
        .layout
        .open_in_new_window(WindowKind::Editor(editor), Some(SplitDir::Right));
    app.view = View::Workspace;
    let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 300.0));
    app.pane_geoms = vec![
        pane_geom(chat_pane, rect, 1),
        pane_geom(editor_pane, rect, 1),
    ];

    let supported = dir.join("c.rs");
    std::fs::write(&supported, "fn main() {}\n").unwrap();
    let binary = dir.join("blob.bin");
    std::fs::write(&binary, b"\x00\x01\x02\xff").unwrap();
    let folder = dir.join("subdir");
    std::fs::create_dir_all(&folder).unwrap();

    app.wayland_dnd = wayland_state(
        None,
        vec![(
            egui::pos2(100.0, 150.0),
            vec![supported.clone(), binary.clone()],
        )],
    );
    drain_wayland_drops(&mut app);

    // The covered chat stays untouched; only the supported file opens as a new tab in editor_pane.
    assert_eq!(app.sessions[&id].input, "draft");
    assert!(app.warning_text().is_none());
    let opened = app
        .editors
        .find_path(&crate::workspace::file_tree::normalize_path(&supported))
        .expect("supported text file opened");
    assert_eq!(
        app.layout.pane_of(WindowKind::Editor(opened)),
        Some(editor_pane)
    );
    assert_eq!(
        app.editors
            .find_path(&crate::workspace::file_tree::normalize_path(&binary)),
        None
    );

    // Dropping a folder onto an editor pane warns instead of silently doing nothing.
    app.wayland_dnd = wayland_state(None, vec![(egui::pos2(100.0, 150.0), vec![folder.clone()])]);
    drain_wayland_drops(&mut app);
    assert_eq!(
        app.editors
            .find_path(&crate::workspace::file_tree::normalize_path(&folder)),
        None
    );
    assert_eq!(
        app.warning_text(),
        Some(crate::i18n::t().app.warn_drop_folder)
    );
    assert!(crate::workspace::wayland_dnd::take_drops(&app.wayland_dnd).is_empty());

    // Dropping an oversized UTF-8 text file onto the editor pane warns instead of failing silently.
    let huge = dir.join("huge.log");
    {
        let f = std::fs::File::create(&huge).unwrap();
        f.set_len(crate::workspace::editor::MAX_FILE_BYTES + 1)
            .unwrap();
        // Fill the first 8 KiB with valid UTF-8 so it is detected as text rather than binary.
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().write(true).open(&huge).unwrap();
        f.write_all(&[b'a'; 8192]).unwrap();
    }
    app.wayland_dnd = wayland_state(None, vec![(egui::pos2(100.0, 150.0), vec![huge.clone()])]);
    drain_wayland_drops(&mut app);
    assert_eq!(
        app.editors
            .find_path(&crate::workspace::file_tree::normalize_path(&huge)),
        None
    );
    assert!(
        app.warning_text().is_some_and(|w| w.contains("huge.log")),
        "expected size-limit warning, got {:?}",
        app.warning_text()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wayland_drop_on_sidebar_is_ignored_and_empty_canvas_opens_file() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let session = new_session_row();
    let id = session.id;
    app.insert_vm(session, Vec::new());
    {
        let vm = app.sessions.get_mut(&id).unwrap();
        vm.cwd = dir.clone();
        vm.input = "draft".into();
    }
    app.focus(WindowKind::Session(id));
    app.view = View::Workspace;
    let pane_id = app.layout.pane_of(WindowKind::Session(id)).unwrap();
    app.sidebar_rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(180.0, 400.0));
    app.drop_canvas_rect =
        egui::Rect::from_min_size(egui::pos2(180.0, 0.0), egui::vec2(720.0, 400.0));
    let rect = egui::Rect::from_min_size(egui::pos2(200.0, 0.0), egui::vec2(400.0, 300.0));
    app.pane_geoms = vec![pane_geom(pane_id, rect, 1)];
    assert_eq!(app.focused_session(), Some(id));

    let file = dir.join("d.rs");
    std::fs::write(&file, "x").unwrap();
    // Over the sidebar: ignored, no fallback to chat and no file opened.
    app.wayland_dnd = wayland_state(None, vec![(egui::pos2(50.0, 150.0), vec![file.clone()])]);
    drain_wayland_drops(&mut app);
    assert_eq!(app.sessions[&id].input, "draft");
    assert_eq!(
        app.editors
            .find_path(&crate::workspace::file_tree::normalize_path(&file)),
        None
    );
    assert!(app.warning_text().is_none());

    // Over empty workspace canvas (not sidebar, not session): opens as a regular file.
    app.wayland_dnd = wayland_state(None, vec![(egui::pos2(700.0, 150.0), vec![file.clone()])]);
    drain_wayland_drops(&mut app);
    assert_eq!(app.sessions[&id].input, "draft");
    let opened = app
        .editors
        .find_path(&crate::workspace::file_tree::normalize_path(&file))
        .expect("opened as regular file");
    assert_ne!(
        app.layout.pane_of(WindowKind::Editor(opened)),
        Some(pane_id),
        "opened in its own window, not inside the session pane"
    );
    assert!(app.warning_text().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wayland_drop_on_home_opens_supported_file_and_ignores_sidebar() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let session = new_session_row();
    let id = session.id;
    app.insert_vm(session, Vec::new());
    {
        let vm = app.sessions.get_mut(&id).unwrap();
        vm.cwd = dir.clone();
        vm.input = "draft".into();
    }
    app.focus(WindowKind::Session(id));
    app.sidebar_rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(180.0, 400.0));
    app.drop_canvas_rect =
        egui::Rect::from_min_size(egui::pos2(180.0, 0.0), egui::vec2(720.0, 400.0));
    app.pane_geoms.clear();

    let file = dir.join("e.rs");
    std::fs::write(&file, "x").unwrap();
    app.view = View::Home;
    // Over sidebar on Home: ignored.
    app.wayland_dnd = wayland_state(None, vec![(egui::pos2(50.0, 150.0), vec![file.clone()])]);
    drain_wayland_drops(&mut app);
    assert!(app.view == View::Home);
    assert_eq!(
        app.editors
            .find_path(&crate::workspace::file_tree::normalize_path(&file)),
        None
    );

    // Over Home canvas (not sidebar): switches to Workspace and opens as a regular file.
    app.wayland_dnd = wayland_state(None, vec![(egui::pos2(400.0, 150.0), vec![file.clone()])]);
    drain_wayland_drops(&mut app);
    assert!(app.view == View::Workspace);
    assert!(app
        .editors
        .find_path(&crate::workspace::file_tree::normalize_path(&file))
        .is_some());
    assert_eq!(app.sessions[&id].input, "draft");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn escape_cancels_a_sidebar_file_drag_and_home_keeps_none() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let path = dir.join("a.rs");
    let action = || TreeAction::DragStart {
        path: path.clone(),
        name: "a.rs".into(),
    };
    app.tree_action(action());
    assert!(
        app.file_drag.is_none(),
        "dragging a sidebar row on Home starts nothing"
    );
    app.view = View::Workspace;
    app.tree_action(action());
    assert_eq!(
        app.file_drag,
        Some(crate::workspace::file_drag::FileDrag {
            path,
            name: "a.rs".into(),
            openable: false,
        })
    );
    let ctx = egui::Context::default();
    let raw = egui::RawInput {
        events: vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        ..Default::default()
    };
    ctx.run_pass(raw, |ctx| app.update(ctx))
        .drop_without_applying_deltas();
    assert!(app.file_drag.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn leaving_the_workspace_view_clears_a_file_drag_and_pane_geometries() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let ctx = egui::Context::default();
    let frame = |app: &mut App| {
        ctx.run_pass(egui::RawInput::default(), |ctx| app.update(ctx))
            .drop_without_applying_deltas();
    };
    app.view = View::Workspace;
    app.file_drag = Some(crate::workspace::file_drag::FileDrag {
        path: dir.join("a.rs"),
        name: "a.rs".into(),
        openable: false,
    });
    app.pane_geoms.push(crate::workspace::tab_drag::PaneGeom {
        id: PaneId(0),
        rect: egui::Rect::NOTHING,
        bar: egui::Rect::NOTHING,
        collapsed: false,
        tab_rects: Vec::new(),
        tabs: 0,
    });
    frame(&mut app);
    assert!(app.file_drag.is_some(), "still dragging in the workspace");
    app.view = View::Home;
    frame(&mut app);
    assert!(app.file_drag.is_none());
    assert!(app.pane_geoms.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unchanged_editor_poll_is_silent_and_a_changed_file_reloads() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let path = dir.join("note.md");
    std::fs::write(&path, "one").unwrap();
    let id = app.editors.create(Some(path.clone()), "one".into());
    let ctx = egui::Context::default();
    app.editors.checked = None;
    app.check_editors(&ctx, false);
    assert!(app.editors.checking);
    pump(&mut app);
    assert!(!app.editors.checking);
    assert_eq!(app.editors.map[&id].text, "one");
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&path, "two").unwrap();
    app.editors.checked = None;
    app.check_editors(&ctx, false);
    pump(&mut app);
    assert!(!app.editors.checking);
    assert_eq!(app.editors.map[&id].text, "two");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn save_writes_atomically_and_clears_dirty() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let path = dir.join("note.txt");
    let id = app.editors.create(Some(path.clone()), String::new());
    {
        let vm = app.editors.map.get_mut(&id).unwrap();
        vm.text = "hello".into();
        vm.dirty = true;
        vm.revision = 1;
    }
    app.save_editor(id, false, false);
    pump(&mut app);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello");
    assert!(!app.editors.map[&id].dirty && !app.editors.map[&id].busy);
    assert!(app.errors.current().is_none());
    let names: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(names.iter().all(|n| !n.ends_with(".tmp")), "{names:?}");
    // An edit made while a save is in flight keeps the editor dirty.
    {
        let vm = app.editors.map.get_mut(&id).unwrap();
        vm.text = "hello!".into();
        vm.dirty = true;
        vm.revision = 2;
    }
    app.save_editor(id, false, false);
    app.editors.map.get_mut(&id).unwrap().revision = 3;
    pump(&mut app);
    assert!(app.editors.map[&id].dirty);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Saves `text` over `before` at `path` and returns the file and the editor's text after it.
fn save_text(app: &mut App, path: &Path, before: &str, text: &str) -> (String, String) {
    std::fs::write(path, before).unwrap();
    let id = app.editors.create(Some(path.to_path_buf()), text.into());
    app.editors.map.get_mut(&id).unwrap().dirty = true;
    app.save_editor(id, false, false);
    pump(app);
    let vm = &app.editors.map[&id];
    assert!(!vm.dirty && !vm.busy, "{}", path.display());
    assert!(app.errors.current().is_none());
    (std::fs::read_to_string(path).unwrap(), vm.text.clone())
}

#[test]
fn saving_markdown_formats_only_the_changed_lines_while_the_setting_is_on() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let before = "#  Title\n\nold\n\nLast    line\n";
    let text = "#  Title\n\nnew    words\n\nLast    line\n";
    let formatted = "#  Title\n\nnew words\n\nLast    line\n";
    let both = |s: &str| (s.to_string(), s.to_string());

    let md = dir.join("note.md");
    assert_eq!(save_text(&mut app, &md, before, text), both(formatted));
    let txt = dir.join("note.txt");
    assert_eq!(save_text(&mut app, &txt, before, text), both(text));
    let memory = app.memory_dir.clone();
    std::fs::create_dir_all(&memory).unwrap();
    let memory = memory.join("global.md");
    assert_eq!(save_text(&mut app, &memory, before, text), both(text));

    app.config.format_markdown_on_save = false;
    assert_eq!(save_text(&mut app, &md, before, text), both(text));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn text_typed_while_a_formatted_save_runs_is_kept() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let path = dir.join("note.md");
    let id = app.editors.create(Some(path.clone()), "a    b\n".into());
    app.save_editor(id, false, false);
    let vm = app.editors.map.get_mut(&id).unwrap();
    vm.text = "a    b\nmore\n".into();
    vm.revision += 1;
    vm.dirty = true;
    pump(&mut app);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "a b\n");
    let vm = &app.editors.map[&id];
    assert_eq!(vm.text, "a    b\nmore\n");
    assert!(vm.dirty);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_tree_refresh_skips_a_hidden_sidebar_and_unchanged_listings() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (mut app, dir) = test_app(&rt);
    let folder = dir.join("tree");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("a.txt"), "").unwrap();
    assert!(app.tree.toggle(&folder));
    let listing = file_tree::read_listing(&folder);
    app.tree.loaded(&folder, listing);
    // Waits up to `ms` for the refresh to report the folder.
    let listed = |app: &App, ms: u64| {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            if let Ok(UiMsg::DirListed { .. }) = app.events_rx.try_recv() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    };

    app.sidebar_visible = false;
    app.refresh_tree();
    assert!(app.tree_checked.is_none(), "hidden: not even scheduled");

    app.sidebar_visible = true;
    app.refresh_tree();
    assert!(app.tree_checked.is_some());
    assert!(!listed(&app, 300), "unchanged listing not sent");

    std::fs::write(folder.join("b.txt"), "").unwrap();
    app.tree_checked = None;
    app.refresh_tree();
    assert!(listed(&app, 5000), "a changed listing is sent");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn target_folder_prefers_workspace_then_session_then_home() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (mut app, dir) = test_app(&rt);
    assert_eq!(app.target_dir(), dirs::home_dir().unwrap());
    let ws = Workspace {
        id: WorkspaceId::new(),
        root_path: dir.clone(),
        display_name: "w".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    };
    app.home.scope = Some(ws.id);
    app.home.workspaces = vec![ws];
    assert_eq!(app.target_dir(), dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reveal_file_expands_ancestors_shows_sidebar_and_collapse_clears() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let ws_root = dir.join("proj");
    let deep_dir = ws_root.join("src").join("nested");
    std::fs::create_dir_all(&deep_dir).unwrap();
    let deep_file = deep_dir.join("main.rs");
    std::fs::write(&deep_file, "fn main() {}").unwrap();

    app.home.workspaces.push(Workspace {
        id: WorkspaceId::new(),
        root_path: ws_root.clone(),
        display_name: "proj".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    });
    let eid = app
        .editors
        .create(Some(deep_file.clone()), "fn main() {}".into());
    app.layout.add_tab(WindowKind::Editor(eid));
    app.view = View::Workspace;
    app.sidebar_visible = false;

    assert!(app.action_enabled(Action::RevealInSidebar));
    assert!(!app.action_enabled(Action::CollapseTree));

    app.run_action(Action::RevealInSidebar);
    assert!(app.sidebar_visible, "reveal opens a hidden sidebar");
    assert!(app.tree.is_expanded(&ws_root));
    assert!(app.tree.is_expanded(&ws_root.join("src")));
    assert!(app.tree.is_expanded(&deep_dir));
    assert_eq!(app.tree.scroll_target(), Some(deep_file.as_path()));
    assert!(app.action_enabled(Action::CollapseTree));

    app.run_action(Action::CollapseTree);
    assert!(!app.tree.has_expanded());
    assert_eq!(app.tree.scroll_target(), None);
    assert!(!app.action_enabled(Action::CollapseTree));

    // Paths containing `..` are normalized before workspace containment checks.
    let sibling_dir = dir.join("other");
    std::fs::create_dir_all(&sibling_dir).unwrap();
    let escaped = ws_root.join("../other/out.rs");
    std::fs::write(&escaped, "").unwrap();
    app.reveal_file_in_sidebar(&escaped);
    assert!(
        !app.tree.has_expanded(),
        "escaped path must not expand proj"
    );
    assert!(app
        .warning_text()
        .is_some_and(|w| w.contains("not inside an open workspace")));

    let normalized_inside = ws_root.join("src/nested/../nested/main.rs");
    app.reveal_file_in_sidebar(&normalized_inside);
    assert!(app.tree.is_expanded(&ws_root));
    assert!(app.tree.is_expanded(&deep_dir));
    assert_eq!(app.tree.scroll_target(), Some(deep_file.as_path()));

    // `open_path` normalizes `..` so opening via a relative-style path focuses the existing
    // editor instead of opening a second window.
    let count_before = app.editors.map.len();
    app.open_path(ws_root.join("src/nested/../nested/main.rs"));
    assert_eq!(app.editors.map.len(), count_before);

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn reveal_and_open_path_reanchor_dotdot_under_symlinked_workspace_root() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let real_root = dir.join("real_proj");
    let deep_dir = real_root.join("src/nested");
    std::fs::create_dir_all(&deep_dir).unwrap();
    std::fs::write(deep_dir.join("main.rs"), "fn main() {}").unwrap();
    let link_root = dir.join("link_proj");
    std::os::unix::fs::symlink(&real_root, &link_root).unwrap();

    app.home.workspaces.push(Workspace {
        id: WorkspaceId::new(),
        root_path: link_root.clone(),
        display_name: "link_proj".into(),
        last_opened_at: OffsetDateTime::now_utc(),
        is_open: true,
    });
    let linked_file = link_root.join("src/nested/main.rs");
    let _eid = app
        .editors
        .create(Some(linked_file.clone()), "fn main() {}".into());

    // Matches macOS `/var` -> `/private/var`: `..` canonicalizes to `real_proj`, and
    // re-anchoring brings the path back under `link_root`.
    let with_dotdot = link_root.join("src/nested/../nested/main.rs");
    app.reveal_file_in_sidebar(&with_dotdot);
    assert!(app.tree.is_expanded(&link_root));
    assert!(app.tree.is_expanded(&link_root.join("src/nested")));
    assert_eq!(app.tree.scroll_target(), Some(linked_file.as_path()));

    let count_before = app.editors.map.len();
    app.open_path(with_dotdot);
    assert_eq!(app.editors.map.len(), count_before);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stale_git_modal_messages_from_older_generations_are_dropped() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    app.open_git_changes_in(dir.clone());
    let first_list = app.git_list_gen;
    app.refresh_git_changes();
    let second_list = app.git_list_gen;
    assert_ne!(first_list, second_list);

    // An older GitChanges result for the same dir is dropped.
    app.on_msg(UiMsg::GitChanges {
        generation: first_list,
        dir: dir.clone(),
        result: Ok(crate::workspace::git::changes::Changes {
            top: dir.clone(),
            prefix: String::new(),
            base: "HEAD".into(),
            base_label: None,
            files: vec![crate::workspace::git::changes::ChangedFile {
                rel: "stale.rs".into(),
                status: crate::workspace::git::changes::Status::Modified,
                from: None,
                scope: crate::workspace::git::changes::Scope::Uncommitted,
                base_override: None,
            }],
        }),
    });
    assert!(matches!(
        app.git_modal.as_ref().unwrap().state,
        crate::workspace::git::modal::LoadState::Loading
    ));

    // The current generation lands and selects fresh.rs.
    app.on_msg(UiMsg::GitChanges {
        generation: second_list,
        dir: dir.clone(),
        result: Ok(crate::workspace::git::changes::Changes {
            top: dir.clone(),
            prefix: String::new(),
            base: "HEAD".into(),
            base_label: None,
            files: vec![crate::workspace::git::changes::ChangedFile {
                rel: "fresh.rs".into(),
                status: crate::workspace::git::changes::Status::Modified,
                from: None,
                scope: crate::workspace::git::changes::Scope::Uncommitted,
                base_override: None,
            }],
        }),
    });
    let first_diff = app.git_diff_gen;
    app.select_git_file("fresh.rs".into());
    let second_diff = app.git_diff_gen;
    assert_ne!(first_diff, second_diff);

    // An older GitDiff for the same (dir, rel) is dropped; the current one applies.
    app.on_msg(UiMsg::GitDiff {
        generation: first_diff,
        dir: dir.clone(),
        rel: "fresh.rs".into(),
        result: Ok(DiffData::from_texts(
            &dir.join("fresh.rs"),
            "a\n",
            "stale\n",
        )),
    });
    assert!(app.git_modal.as_ref().unwrap().diff.is_none());

    app.on_msg(UiMsg::GitDiff {
        generation: second_diff,
        dir: dir.clone(),
        rel: "fresh.rs".into(),
        result: Ok(DiffData::from_texts(&dir.join("fresh.rs"), "a\n", "new\n")),
    });
    assert!(app.git_modal.as_ref().unwrap().diff.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unsaved_files_are_copied_when_the_app_has_to_reopen() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    app.log_dir = Some(dir.join("logs"));
    let path = dir.join("note.txt");
    std::fs::write(&path, "on disk").unwrap();
    app.editors.create(Some(path.clone()), "saved".into());
    for path in [Some(path.clone()), None] {
        let id = app.editors.create(path, "typed".into());
        app.editors.map.get_mut(&id).unwrap().dirty = true;
    }
    // A usual exit copies nothing; one with the window gone does, once however often it is told.
    app.shut_down();
    assert!(!crate::graphics::kept_dir(&dir).exists());
    app.graphics.lose();
    app.shut_down();
    app.shut_down();
    assert_eq!(app.graphics.kept(), 2);
    app.report_reopened(0);
    let told = |app: &App| app.errors.current().unwrap().0.message.clone();
    assert!(!told(&app).contains("copied"), "{}", told(&app));
    app.errors.dismiss();
    app.report_reopened(2);
    assert!(told(&app).contains("copied to"), "{}", told(&app));
    let kept: Vec<_> = std::fs::read_dir(crate::graphics::kept_dir(&dir))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(kept.len(), 2, "{kept:?}");
    for copy in &kept {
        assert_eq!(std::fs::read_to_string(copy).unwrap(), "typed");
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "on disk");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_file_renamed_while_it_loads_still_opens() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (old, new) = (dir.join("old.txt"), dir.join("new.txt"));
    for read_before_rename in [true, false] {
        std::fs::write(&old, "text").unwrap();
        app.open_path(old.clone());
        let id = app.editors.find_path(&old).expect("a window");
        let mut opened = app.events_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        if !read_before_rename {
            opened = UiMsg::FileOpened {
                id,
                path: old.clone(),
                content: Err("No such file".into()),
            };
        }
        std::fs::rename(&old, &new).unwrap();
        app.on_file_changed(FileChange::Renamed {
            from: old.clone(),
            to: new.clone(),
        });
        app.on_msg(opened);
        if !read_before_rename {
            assert!(app.editors.map[&id].loading, "read again where it is now");
            let msg = app.events_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            app.on_msg(msg);
        }
        let vm = &app.editors.map[&id];
        assert!(!vm.loading);
        assert_eq!((vm.text.as_str(), vm.path.as_ref()), ("text", Some(&new)));
        app.close_editor(id);
    }
    assert!(app.errors.current().is_none());
    let _ = std::fs::remove_dir_all(dir);
}
