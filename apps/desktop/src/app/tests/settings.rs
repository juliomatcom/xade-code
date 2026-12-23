use super::*;

/// Settings opens in Xade Code's editor (once), and saving there reaches the mtime watch.
#[test]
fn settings_open_in_the_editor_and_saving_triggers_reload() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-app-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    let file = config::path(&dir);
    config::load(&file);
    app.config_watch = Some(config::Watch::new(file.clone()));
    app.open_settings_json();
    pump(&mut app);
    let id = app.editors.find_path(&file).expect("editor opened");
    assert_eq!(app.focused(), Some(WindowKind::Editor(id)));
    app.view = View::Home;
    app.open_settings_json();
    assert_eq!(app.editors.map.len(), 1);
    assert!(app.view == View::Workspace);
    assert_eq!(app.focused(), Some(WindowKind::Editor(id)));
    // The editor saves with `write_atomic`; the poll sees the new mtime and reloads.
    std::thread::sleep(Duration::from_millis(20));
    editor::write_atomic(&file, "{\"font_size\": 20}\n").unwrap();
    app.poll_config(Instant::now() + config::POLL);
    let msg = app.events_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    app.on_msg(msg);
    assert_eq!(app.config.font_size, 20.0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn backup_results_are_reported_and_a_checked_file_waits_for_confirmation() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let title = |app: &App| app.errors.current().map(|(r, _)| r.title.clone());

    app.on_msg(UiMsg::BackupValidated(Err("not a backup".into())));
    assert!(app.errors.current().is_none());
    assert!(matches!(
        app.pending_import.as_ref(),
        Some(backup_modal::PendingImport::Refused(r)) if r == "not a backup"
    ));
    let ctx = egui::Context::default();
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        backup_modal::show(&mut app, ui.ctx())
    });
    out.textures_delta.clear();
    app.pending_import = None;
    app.on_msg(UiMsg::BackupExported(Err("disk full".into())));
    assert_eq!(title(&app).as_deref(), Some("Export failed"));
    app.errors.dismiss();
    app.on_msg(UiMsg::BackupImported(Err("rolled back".into())));
    assert_eq!(title(&app).as_deref(), Some("Import failed"));
    app.errors.dismiss();

    // A real export, read back: it waits in `pending_import`, and Cancel drops it.
    let file = dir.join("backup.json");
    let paths = app.backup_paths();
    rt.block_on(backup::export_to_path(
        &app.writer,
        &app.reader,
        &paths,
        &file,
    ))
    .unwrap();
    let validated = backup::read_and_validate(&file).unwrap();
    app.on_msg(UiMsg::BackupValidated(Ok(validated)));
    assert!(
        matches!(
            app.pending_import,
            Some(backup_modal::PendingImport::Confirm(_))
        ) && app.errors.current().is_none()
    );
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        backup_modal::show(&mut app, ui.ctx())
    });
    out.textures_delta.clear();
    assert!(app.pending_import.is_some(), "drawing never decides");

    app.on_msg(UiMsg::BackupImported(Ok(backup::ImportOutcome::default())));
    assert!(app
        .warning_text()
        .is_some_and(|w| w.starts_with("Backup imported")));
    assert!(app.errors.current().is_none());
    app.on_msg(UiMsg::BackupImported(Ok(backup::ImportOutcome {
        warnings: vec!["Could not write x".into()],
        ..backup::ImportOutcome::default()
    })));
    assert_eq!(
        title(&app).as_deref(),
        Some("Backup imported, but some files were not written")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_checks_prompt_is_sent_once_with_rich_output_on_or_off() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (mut app, dir) = test_app(&rt);
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = cmd_tx;
    for rich in [
        Some(std::path::PathBuf::from("prompts/rich-output.md")),
        None,
    ] {
        app.config.rich_output_prompt = rich;
        while cmd_rx.try_recv().is_ok() {}
        app.send_checks_prompt();
        let sent: Vec<ManagerCmd> = std::iter::from_fn(|| cmd_rx.try_recv().ok()).collect();
        assert_eq!(sent.len(), 1, "one command from startup");
        assert!(matches!(
            &sent[0],
            ManagerCmd::SetChecksPrompt(Some(prompt))
                if prompt == config::BUNDLED_CHECKS_PROMPT.trim()
        ));
        assert!(
            !sent
                .iter()
                .any(|cmd| matches!(cmd, ManagerCmd::SetPreamble(_))),
            "the rich-output preamble stays separate"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// What an import changed for the running app: the manager re-reads imported schedules, the
/// prompts and the diff review choices apply without a restart.
#[test]
fn an_import_updates_the_running_schedules_prompts_and_review_choices() {
    use xade_core::{Effort, ProviderId};
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir) = test_app(&rt);
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = cmd_tx;
    app.config.rich_output_prompt = None;
    app.config_watch = Some(config::Watch::new(config::path(&dir)));
    // Every command the import sent so far (the window refreshes send others too).
    let sent = |rx: &mut tokio::sync::mpsc::UnboundedReceiver<ManagerCmd>| {
        let mut all = Vec::new();
        while let Ok(cmd) = rx.try_recv() {
            all.push(cmd);
        }
        all
    };
    let import = |app: &mut App, outcome: backup::ImportOutcome| {
        app.on_msg(UiMsg::BackupImported(Ok(outcome)));
    };

    // Nothing new: nothing to reload, nothing changed.
    import(&mut app, backup::ImportOutcome::default());
    let cmds = sent(&mut cmd_rx);
    assert!(!cmds
        .iter()
        .any(|c| matches!(c, ManagerCmd::ReloadSchedules | ManagerCmd::SetPreamble(_))));
    assert!(app.review_prefs.is_empty());

    import(
        &mut app,
        backup::ImportOutcome {
            schedules_added: 2,
            ..backup::ImportOutcome::default()
        },
    );
    let cmds = sent(&mut cmd_rx);
    assert_eq!(
        cmds.iter()
            .filter(|c| matches!(c, ManagerCmd::ReloadSchedules))
            .count(),
        1
    );

    // New prompt files reload the preamble, unless the settings reload already does.
    import(
        &mut app,
        backup::ImportOutcome {
            prompt_files_added: 1,
            ..backup::ImportOutcome::default()
        },
    );
    assert!(sent(&mut cmd_rx)
        .iter()
        .any(|c| matches!(c, ManagerCmd::SetPreamble(None))));
    import(
        &mut app,
        backup::ImportOutcome {
            prompt_files_added: 1,
            settings_replaced: true,
            ..backup::ImportOutcome::default()
        },
    );
    assert!(!sent(&mut cmd_rx)
        .iter()
        .any(|c| matches!(c, ManagerCmd::SetPreamble(_))));

    let merged =
        std::iter::once((ProviderId::Claude, ("opus".to_string(), Effort::High))).collect();
    import(
        &mut app,
        backup::ImportOutcome {
            review_prefs_added: 1,
            updated_review_prefs: Some(merged),
            ..backup::ImportOutcome::default()
        },
    );
    assert_eq!(
        app.review_prefs.get(&ProviderId::Claude),
        Some(&("opus".to_string(), Effort::High))
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_confirm_modal_counts_the_scheduled_tasks_of_the_backup() {
    use xade_core::{Effort, ProviderId, Recurrence, ScheduleId, ScheduledTask};
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (app, dir) = test_app(&rt);
    let paths = app.backup_paths();
    let task = ScheduledTask {
        id: ScheduleId::new(),
        title: "Nightly".into(),
        prompt: "run the tests".into(),
        workspace_path: dir.clone(),
        provider_id: ProviderId::Claude,
        model_id: "sonnet".into(),
        effort: Effort::Default,
        auto_approve: true,
        recurrence: Recurrence::Every { minutes: 30 },
        enabled: true,
        created_at: OffsetDateTime::now_utc(),
        last_run_at: None,
        last_session_id: None,
        last_outcome: None,
        last_error: None,
    };
    xade_runtime::ScheduleStore::new(paths.schedules.clone())
        .save_all(&[task])
        .unwrap();
    let file = dir.join("backup.json");
    rt.block_on(backup::export_to_path(
        &app.writer,
        &app.reader,
        &paths,
        &file,
    ))
    .unwrap();
    let validated = backup::read_and_validate(&file).unwrap();
    assert_eq!(validated.schedules(), 1);
    let lines = backup_modal::confirm_lines(&validated);
    assert!(lines[2].contains("1 scheduled task"), "{}", lines[2]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_panic_in_a_step_is_reported_and_does_not_propagate() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (mut app, dir) = test_app(&rt);
    assert!(app.guarded("test step", |_| {}));
    assert!(app.errors.current().is_none());
    let finished = app.guarded("test step", |_| panic!("boom in a handler"));
    assert!(!finished);
    let (report, count) = app.errors.current().unwrap();
    assert_eq!(count, 1);
    assert!(report.message.contains("boom in a handler") && report.message.contains("test step"));
    // The same panic again collapses into one entry.
    app.guarded("test step", |_| panic!("boom in a handler"));
    assert_eq!(app.errors.current().unwrap().1, 2);
    assert_eq!(app.errors.pending(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A panic while drawing still ends the frame: the empty panel and the error modal are
/// drawn, and the next frame draws normally.
#[test]
fn a_panic_while_drawing_finishes_the_frame_with_the_modal() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (mut app, dir) = test_app(&rt);
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
    let frame = |app: &mut App, panics: bool| {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            app.guarded_ui(ui, |app, ui| {
                if panics {
                    panic!("draw failed");
                }
                app.draw(ui);
            });
        });
        out.textures_delta.clear();
        out.shapes
    };
    let has_text = |shapes: &[egui::epaint::ClippedShape], needle: &str| {
        fn walk(s: &egui::Shape, needle: &str) -> bool {
            match s {
                egui::Shape::Text(t) => t.galley.text().contains(needle),
                egui::Shape::Vec(l) => l.iter().any(|s| walk(s, needle)),
                _ => false,
            }
        }
        shapes.iter().any(|c| walk(&c.shape, needle))
    };
    frame(&mut app, true);
    let shapes = frame(&mut app, false);
    assert!(
        has_text(&shapes, "Xade Code hit an internal error"),
        "modal shown"
    );
    assert!(has_text(&shapes, "Dismiss"));
    assert_eq!(app.errors.current().map(|(_, n)| n), Some(1));
    app.errors.dismiss();
    let shapes = frame(&mut app, false);
    assert!(!has_text(&shapes, "Dismiss"), "modal gone once dismissed");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn every_entry_point_opens_the_local_models_screen() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (mut app, dir) = test_app(&rt);
    let ctx = egui::Context::default();
    app.update(&ctx);
    assert!(!app.local_models_open);
    // The menu, the Status button and the guide button set the flag.
    app.status_open = true;
    app.open_local_models = true;
    app.update(&ctx);
    assert!(app.local_models_open && !app.status_open && !app.open_local_models);
    // The session model picker has no handle on the app: it asks through the context.
    app.local_models_open = false;
    crate::agents::local_models::request_open(&ctx);
    app.update(&ctx);
    assert!(app.local_models_open);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_dead_writer_shows_saving_is_disabled_once() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (mut app, dir) = test_app(&rt);
    let ctx = egui::Context::default();
    app.update(&ctx);
    assert!(app.errors.current().is_none());
    app.writer.send(WriteOp::Poison).unwrap();
    for _ in 0..200 {
        app.update(&ctx);
        if app.errors.current().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let (report, _) = app.errors.current().expect("writer death reported");
    assert_eq!(report.title, "Saving is disabled");
    app.update(&ctx);
    assert_eq!(app.errors.current().unwrap().1, 1, "reported only once");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn warnings_expire_and_repeats_are_not_stacked() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (mut app, dir) = test_app(&rt);
    assert!(app.warning_text().is_none());
    app.warn("settings.json: bad");
    assert_eq!(app.warning_text(), Some("settings.json: bad"));
    assert!(app.errors.current().is_none(), "warnings get no modal");
    app.warning = app
        .warning
        .take()
        .map(|(m, at)| (m, at - WARNING_TTL - Duration::from_secs(1)));
    assert!(app.warning_text().is_none());
    // An expired warning is dropped, so it no longer asks for an immediate frame forever.
    app.update(&egui::Context::default());
    assert!(app.warning.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// One frame of the Settings window, with `events` as the input.
fn settings_frame(app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
    };
    ctx.run_pass(input, |ctx| settings_modal::show(app, ctx))
        .drop_without_applying_deltas();
}

fn escape() -> egui::Event {
    egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

/// An app whose settings file is `<dir>/settings.json`, and the window context.
fn settings_app(rt: &tokio::runtime::Runtime) -> (App, egui::Context, std::path::PathBuf) {
    let (mut app, dir) = test_app(rt);
    let file = config::path(&dir);
    config::load(&file);
    app.config_watch = Some(config::Watch::new(file.clone()));
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    (app, ctx, file)
}

#[test]
fn settings_opens_the_window_and_the_json_editor_stays_a_separate_entry() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, _ctx, file) = settings_app(&rt);
    app.open_settings();
    assert!(app.settings_modal.is_some());
    assert!(app.editors.find_path(&file).is_none());
    // Opening again keeps what was typed.
    app.settings_modal
        .as_mut()
        .unwrap()
        .draft_mut()
        .cfg
        .show_fps = true;
    app.open_settings();
    assert!(app.settings_modal.as_ref().unwrap().draft().cfg.show_fps);
    app.open_settings_json();
    assert!(app.editors.find_path(&file).is_some());
}

#[test]
fn cancel_and_escape_discard_the_edits() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, ctx, file) = settings_app(&rt);
    let before = std::fs::read_to_string(&file).unwrap();
    app.open_settings();
    app.settings_modal
        .as_mut()
        .unwrap()
        .draft_mut()
        .cfg
        .word_wrap = false;
    settings_frame(&mut app, &ctx, vec![]);
    settings_frame(&mut app, &ctx, vec![]);
    assert!(app.settings_modal.is_some());
    settings_frame(&mut app, &ctx, vec![escape()]);
    assert!(app.settings_modal.is_none());
    assert!(app.config.word_wrap);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
    // Esc first clears a search, and a second closes.
    app.open_settings();
    app.settings_modal.as_mut().unwrap().set_search("tab");
    settings_frame(&mut app, &ctx, vec![]);
    settings_frame(&mut app, &ctx, vec![escape()]);
    assert!(app.settings_modal.is_some());
    settings_frame(&mut app, &ctx, vec![escape()]);
    assert!(app.settings_modal.is_none());
}

#[test]
fn save_validates_applies_and_writes_the_file() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, ctx, file) = settings_app(&rt);
    std::fs::write(&file, "{\"my_own_key\": 1}\n").unwrap();
    app.open_settings();
    {
        let draft = app.settings_modal.as_mut().unwrap().draft_mut();
        draft.cfg.word_wrap = false;
        *draft.text_mut("editor.tab_size") = "4".into();
        *draft.text_mut("theme.accent") = "#112233".into();
        *draft.text_mut("shortcuts.new_session") = "cmd+alt+n".into();
    }
    app.settings_modal.as_mut().unwrap().request_save();
    settings_frame(&mut app, &ctx, vec![]);
    assert!(
        app.settings_modal.is_none(),
        "a valid draft saves and closes"
    );
    assert!(!app.config.word_wrap);
    assert_eq!(app.config.tab_size, 4);
    assert_eq!(
        app.config.theme.accent,
        egui::Color32::from_rgb(0x11, 0x22, 0x33)
    );
    // The write runs off the UI thread.
    let mut saved = None;
    for _ in 0..100 {
        let (cfg, _) = config::load(&file);
        if !cfg.word_wrap {
            saved = Some(cfg);
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(saved.as_ref(), Some(&app.config));
    assert!(std::fs::read_to_string(&file)
        .unwrap()
        .contains("my_own_key"));
}

#[test]
fn invalid_values_block_save_and_show_inline_errors() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, ctx, file) = settings_app(&rt);
    let before = std::fs::read_to_string(&file).unwrap();
    app.open_settings();
    {
        let draft = app.settings_modal.as_mut().unwrap().draft_mut();
        *draft.text_mut("max_broadcast_hops") = "0".into();
        *draft.text_mut("theme.bg_app") = "nope".into();
        *draft.text_mut("shortcuts.new_session") = "cmd+bogus".into();
        *draft.text_mut("remote.worker_url") = "ftp://x".into();
    }
    app.settings_modal.as_mut().unwrap().request_save();
    settings_frame(&mut app, &ctx, vec![]);
    let modal = app.settings_modal.as_ref().expect("still open");
    let draft = modal.draft();
    for id in [
        "max_broadcast_hops",
        "theme.bg_app",
        "shortcuts.new_session",
        "remote.worker_url",
    ] {
        assert!(draft.error(id).is_some(), "{id} has an error");
    }
    assert!(!draft.is_valid());
    assert_eq!(app.config.max_broadcast_hops, None);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
    // Fixing them lifts the block.
    {
        let draft = app.settings_modal.as_mut().unwrap().draft_mut();
        *draft.text_mut("max_broadcast_hops") = "5".into();
        *draft.text_mut("theme.bg_app") = "#000000".into();
        *draft.text_mut("shortcuts.new_session") = "cmd+t".into();
        *draft.text_mut("remote.worker_url") = String::new();
    }
    settings_frame(&mut app, &ctx, vec![]);
    assert!(app.settings_modal.as_ref().unwrap().draft().is_valid());
    let built = app
        .settings_modal
        .as_mut()
        .unwrap()
        .draft_mut()
        .build()
        .unwrap();
    assert_eq!(built.max_broadcast_hops, Some(5));
}

#[test]
fn a_blank_broadcast_hop_field_turns_the_limit_off() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, ctx, _file) = settings_app(&rt);
    app.open_settings();
    {
        let draft = app.settings_modal.as_mut().unwrap().draft_mut();
        *draft.text_mut("max_broadcast_hops") = "5".into();
    }
    app.settings_modal.as_mut().unwrap().request_save();
    settings_frame(&mut app, &ctx, vec![]);
    assert_eq!(app.config.max_broadcast_hops, Some(5));

    app.open_settings();
    {
        let draft = app.settings_modal.as_mut().unwrap().draft_mut();
        *draft.text_mut("max_broadcast_hops") = String::new();
    }
    app.settings_modal.as_mut().unwrap().request_save();
    settings_frame(&mut app, &ctx, vec![]);
    assert_eq!(app.config.max_broadcast_hops, None);
}

#[test]
fn two_shortcuts_on_the_same_keys_clash() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, ctx, _file) = settings_app(&rt);
    app.open_settings();
    {
        let draft = app.settings_modal.as_mut().unwrap().draft_mut();
        *draft.text_mut("shortcuts.new_file") = "cmd+shift+n".into();
        *draft.text_mut("shortcuts.new_session") = "cmd+shift+n".into();
    }
    settings_frame(&mut app, &ctx, vec![]);
    let draft = app.settings_modal.as_ref().unwrap().draft();
    assert!(!draft.is_valid());
    assert!(draft.clash().is_some_and(|c| c.contains("clash")));
}

#[test]
fn every_category_and_a_search_draw_without_panicking() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, ctx, _file) = settings_app(&rt);
    app.open_settings();
    for tab in settings_modal::Tab::ALL {
        app.settings_modal.as_mut().unwrap().set_tab(tab);
        settings_frame(&mut app, &ctx, vec![]);
        settings_frame(&mut app, &ctx, vec![]);
    }
    for query in ["tab", "accent", "cmd+", "zzzz-no-match", "  FONT "] {
        app.settings_modal.as_mut().unwrap().set_search(query);
        settings_frame(&mut app, &ctx, vec![]);
    }
    assert!(app.settings_modal.is_some());
}

#[test]
fn the_voice_category_looks_at_the_setup_and_lets_the_microphone_go_when_left() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, ctx, _file) = settings_app(&rt);
    app.open_settings();
    app.settings_modal
        .as_mut()
        .unwrap()
        .set_tab(settings_modal::Tab::Voice);
    settings_frame(&mut app, &ctx, vec![]);
    assert!(app.settings_modal.as_ref().unwrap().voice_prepared());
    // A running test is not ended by the dialog being closed: the setup is on screen here.
    app.voice.test.running = true;
    settings_frame(&mut app, &ctx, vec![]);
    assert!(app.voice.test.running);
    // Leaving the category lets the microphone go.
    app.settings_modal
        .as_mut()
        .unwrap()
        .set_tab(settings_modal::Tab::General);
    settings_frame(&mut app, &ctx, vec![]);
    assert!(!app.settings_modal.as_ref().unwrap().voice_prepared());
    assert!(!app.voice.test.running);
    // So does closing the window on it.
    app.settings_modal
        .as_mut()
        .unwrap()
        .set_tab(settings_modal::Tab::Voice);
    settings_frame(&mut app, &ctx, vec![]);
    app.voice.test.running = true;
    settings_frame(&mut app, &ctx, vec![escape()]);
    assert!(app.settings_modal.is_none());
    assert!(!app.voice.test.running);
}

#[test]
fn a_voice_model_and_language_picked_in_the_setup_survive_saving_the_window() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, ctx, _file) = settings_app(&rt);
    app.open_settings();
    app.settings_modal
        .as_mut()
        .unwrap()
        .set_tab(settings_modal::Tab::Voice);
    settings_frame(&mut app, &ctx, vec![]);
    let model = crate::voice::models::PRESETS.last().unwrap().id.to_string();
    assert_ne!(model, app.config.voice_model);
    app.set_voice_model(model.clone());
    app.set_voice_language("pt".into());
    settings_frame(&mut app, &ctx, vec![]);
    let draft = app.settings_modal.as_ref().unwrap().draft();
    assert_eq!(draft.text("voice.model"), model);
    assert_eq!(draft.text("voice.language"), "pt");
    app.settings_modal.as_mut().unwrap().request_save();
    settings_frame(&mut app, &ctx, vec![]);
    assert!(app.settings_modal.is_none());
    assert_eq!(app.config.voice_model, model);
    assert_eq!(app.config.voice_language, "pt");
}
