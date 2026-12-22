use super::*;
use crate::app::ai_settings::{AiSettingsEntry, AiSettingsJob, AiSettingsState};
use crate::settings::config;
use crate::settings::theme::{Mode, Palette};
use xade_core::{Effort, ProviderId};

/// Restores the process-global palette, keymap and locale when a test ends.
struct Globals;

impl Drop for Globals {
    fn drop(&mut self) {
        crate::settings::theme::set_palette(Mode::Dark, Palette::preset(Mode::Dark));
        crate::settings::keymap::set_current(std::sync::Arc::new(
            crate::settings::keymap::Keymap::default(),
        ));
        crate::i18n::set_locale(crate::i18n::Locale::En);
    }
}

/// An app with a real `settings.json` baseline and an open AI Settings panel state.
fn ai_app(rt: &tokio::runtime::Runtime) -> (App, std::path::PathBuf, std::path::PathBuf) {
    let (mut app, dir) = test_app(rt);
    let file = config::path(&dir);
    config::ensure_default_prompts(&dir);
    let (cfg, error) = config::load(&file);
    app.config = cfg.clone();
    app.disk_config = cfg;
    app.disk_config_error = error;
    app.config_watch = Some(config::Watch::new(file.clone()));
    app.ai_settings = Some(AiSettingsState::new(
        ProviderId::Claude,
        "opus".into(),
        Effort::Default,
    ));
    (app, dir, file)
}

fn add_entry(app: &mut App, request: &str, reply: &str) {
    let reply = crate::settings::ai::parse_reply(reply).unwrap();
    let entry = AiSettingsEntry::new(request.to_string(), &reply, Vec::new());
    app.ai_settings.as_mut().unwrap().entries.push(entry);
}

#[test]
fn visual_preview_updates_memory_without_writing_the_settings_file() {
    let _globals = Globals;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir, file) = ai_app(&rt);
    let before = std::fs::read_to_string(&file).unwrap();
    add_entry(
        &mut app,
        "larger text and a blue background",
        r##"{"changes":{"font_size":16,"theme":{"bg_app":"#123456"}},"note":"Preview."}"##,
    );
    assert!(app.has_active_patches());
    app.preview_ai_settings();
    assert_eq!(app.config.font_size, 16.0);
    assert_eq!(
        app.config.theme.bg_app,
        egui::Color32::from_rgb(0x12, 0x34, 0x56)
    );
    assert_eq!(app.disk_config.font_size, config::DEFAULT_FONT_SIZE);
    assert_eq!(
        app.disk_config.theme.bg_app,
        Palette::preset(Mode::Dark).bg_app
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn non_visual_patch_stays_out_of_live_config_and_never_saves_windows() {
    let _globals = Globals;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir, _file) = ai_app(&rt);
    add_entry(
        &mut app,
        "shell and shortcuts",
        r#"{"changes":{"restore_windows":false,"terminal_shell":"/bin/true","shortcuts":{"new_session":"cmd+alt+n"}},"note":"Apply on Save."}"#,
    );
    app.git_window.get_or_insert_with(GitWindowVm::default);
    app.add_window(WindowKind::Git);
    let windows_file = dir.join("windows.json");
    app.windows_file = Some(windows_file.clone());
    assert!(!windows_file.exists());

    app.preview_ai_settings();
    assert!(app.config.restore_windows);
    assert_eq!(app.config.terminal_shell, None);
    assert_eq!(
        app.config
            .shortcuts
            .export()
            .get("new_session")
            .map(String::as_str),
        Some("cmd+t")
    );
    assert!(
        !windows_file.exists(),
        "save_windows must not run before Save"
    );

    app.save_ai_settings();
    pump(&mut app);
    assert!(!app.config.restore_windows);
    assert_eq!(app.config.terminal_shell, Some(PathBuf::from("/bin/true")));
    assert_eq!(
        app.config
            .shortcuts
            .export()
            .get("new_session")
            .map(String::as_str),
        Some("cmd+alt+n")
    );
    assert!(!app.has_active_patches());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn external_change_during_preview_keeps_preview_and_merges_cleanly_on_save() {
    let _globals = Globals;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir, file) = ai_app(&rt);
    add_entry(
        &mut app,
        "bigger and blue",
        r##"{"changes":{"font_size":16,"theme":{"bg_app":"#123456"}},"note":"Bigger."}"##,
    );
    app.preview_ai_settings();
    assert_eq!(app.config.font_size, 16.0);

    std::fs::write(&file, r#"{"font_size":12,"show_fps":true}"#).unwrap();
    let (external, error) = config::load(&file);
    assert!(error.is_none());
    app.on_config_checked(config::mtime(&file), Some(Box::new((external, error))));
    assert_eq!(app.disk_config.font_size, 12.0);
    assert!(app.disk_config.show_fps);
    assert_eq!(app.config.font_size, 16.0);
    assert!(app.config.show_fps);
    assert_eq!(
        app.config.theme.bg_app,
        egui::Color32::from_rgb(0x12, 0x34, 0x56)
    );

    app.save_ai_settings();
    pump(&mut app);
    assert!(!app.has_active_patches());
    assert!(app.ai_settings.as_ref().unwrap().saved_note);
    let disk = config::load(&file).0;
    assert_eq!(disk.font_size, 16.0);
    assert!(disk.show_fps);
    assert_eq!(disk.theme.bg_app, egui::Color32::from_rgb(0x12, 0x34, 0x56));
    assert_eq!(app.disk_config, disk);
    assert_eq!(app.config, disk);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn undo_skips_notes_and_revert_restores_the_disk_config() {
    let _globals = Globals;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir, _file) = ai_app(&rt);
    add_entry(
        &mut app,
        "what does font_size do?",
        r#"{"changes":{},"note":"Just answering."}"#,
    );
    assert!(!app.has_active_patches());
    app.undo_ai_settings();
    assert!(!app.has_active_patches());
    assert!(!app.ai_settings.as_ref().unwrap().entries[0].undone);
    app.save_ai_settings();
    assert!(!app.ai_settings.as_ref().unwrap().saving);

    add_entry(
        &mut app,
        "dark background",
        r##"{"changes":{"theme":{"bg_app":"#111111"}},"note":"Changed."}"##,
    );
    add_entry(
        &mut app,
        "another question",
        r#"{"changes":{},"note":"Note only."}"#,
    );
    assert!(app.has_active_patches());
    app.preview_ai_settings();
    assert_eq!(
        app.config.theme.bg_app,
        egui::Color32::from_rgb(0x11, 0x11, 0x11)
    );

    app.undo_ai_settings();
    let state = app.ai_settings.as_ref().unwrap();
    assert!(state.entries[1].undone);
    assert!(!state.entries[2].undone);
    assert!(!app.has_active_patches());
    assert_eq!(app.config.theme.bg_app, Palette::preset(Mode::Dark).bg_app);

    add_entry(
        &mut app,
        "larger text",
        r#"{"changes":{"font_size":16},"note":"Bigger."}"#,
    );
    app.preview_ai_settings();
    assert_eq!(app.config.font_size, 16.0);
    app.revert_ai_settings();
    assert!(!app.has_active_patches());
    assert_eq!(app.config, app.disk_config);
    assert_eq!(app.config.font_size, config::DEFAULT_FONT_SIZE);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn invalid_on_disk_settings_disable_ai_settings_save_and_clear_after_a_valid_reload() {
    let _globals = Globals;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir, file) = ai_app(&rt);
    add_entry(
        &mut app,
        "larger text",
        r#"{"changes":{"font_size":16},"note":"Bigger."}"#,
    );
    std::fs::write(&file, "{ nope").unwrap();
    let (loaded, error) = config::load(&file);
    assert!(error.is_some());
    app.on_config_checked(config::mtime(&file), Some(Box::new((loaded, error))));
    assert!(app.disk_config_error.is_some());
    assert!(app
        .warning_text()
        .is_some_and(|warning| warning.starts_with("settings.json:")));
    app.save_ai_settings();
    assert!(!app.ai_settings.as_ref().unwrap().saving);
    assert!(app.has_active_patches());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ nope");

    std::fs::write(&file, r#"{"font_size":12}"#).unwrap();
    let (loaded, error) = config::load(&file);
    app.on_config_checked(config::mtime(&file), Some(Box::new((loaded, error))));
    assert!(app.disk_config_error.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn close_reverts_preview_and_open_settings_focuses_the_panel() {
    let _globals = Globals;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir, _file) = ai_app(&rt);
    add_entry(
        &mut app,
        "larger text",
        r#"{"changes":{"font_size":16},"note":"Bigger."}"#,
    );
    app.preview_ai_settings();
    assert_eq!(app.config.font_size, 16.0);
    app.open_settings();
    assert!(app.settings_modal.is_none());
    assert!(app.ai_settings.as_ref().unwrap().focus_panel);
    app.close_ai_settings();
    assert!(app.ai_settings.is_none());
    assert!(!app.has_active_patches());
    assert_eq!(app.config.font_size, config::DEFAULT_FONT_SIZE);

    // A running request or save also keeps Settings from opening over the panel.
    app.ai_settings = Some(AiSettingsState::new(
        ProviderId::Claude,
        "opus".into(),
        Effort::Default,
    ));
    let handle = rt.spawn(async {});
    app.ai_settings.as_mut().unwrap().in_flight = Some(AiSettingsJob {
        epoch: 1,
        request: String::new(),
        retried: false,
        abort: handle.abort_handle(),
    });
    app.open_settings();
    assert!(app.settings_modal.is_none());
    assert!(app.ai_settings.as_ref().unwrap().focus_panel);
    {
        let state = app.ai_settings.as_mut().unwrap();
        state.focus_panel = false;
        state.in_flight = None;
        state.saving = true;
    }
    app.open_settings();
    assert!(app.settings_modal.is_none());
    assert!(app.ai_settings.as_ref().unwrap().focus_panel);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn undo_of_a_theme_mode_change_reverts_the_latest_config() {
    let _globals = Globals;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir, _file) = ai_app(&rt);
    assert_eq!(app.disk_config.theme_mode, Mode::Dark);
    add_entry(
        &mut app,
        "switch to light",
        r#"{"changes":{"theme_mode":"light"},"note":"Light."}"#,
    );
    app.preview_ai_settings();
    assert_eq!(app.latest_config().theme_mode, Mode::Light);
    app.undo_ai_settings();
    assert_eq!(app.latest_config().theme_mode, Mode::Dark);
    assert!(!app.has_active_patches());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn matching_menu_theme_and_language_choices_are_written_after_a_preview() {
    let _globals = Globals;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir, file) = ai_app(&rt);
    let wait_for = |app: &mut App, check: &dyn Fn(&App) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let (cfg, _) = config::load(&file);
            if check(&*app) && cfg == app.disk_config {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    };

    add_entry(
        &mut app,
        "switch to light",
        r#"{"changes":{"theme_mode":"light"},"note":"Light."}"#,
    );
    app.preview_ai_settings();
    assert_eq!(app.latest_config().theme_mode, Mode::Light);
    // The preview already matches Light, so the live config does not change; the choice
    // must still reach settings.json now that the pending patch key is stripped.
    app.set_theme_mode(Mode::Light);
    assert!(!app.has_active_patches());
    assert!(wait_for(&mut app, &|app| app.disk_config.theme_mode == Mode::Light));

    add_entry(
        &mut app,
        "switch to Spanish",
        r#"{"changes":{"language":"es"},"note":"Spanish."}"#,
    );
    app.preview_ai_settings();
    assert_eq!(app.latest_config().language, Some(crate::i18n::Locale::Es));
    app.set_language(Some(crate::i18n::Locale::Es));
    assert!(!app.has_active_patches());
    assert!(wait_for(&mut app, &|app| {
        app.disk_config.language == Some(crate::i18n::Locale::Es)
            && app.disk_config.theme_mode == Mode::Light
    }));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_theme_with_a_picture_waits_for_the_picture() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir, _) = ai_app(&rt);
    // Never applied here: the palette is shared by every test.
    app.set_theme_mode(Mode::Sunset);
    assert!(!app.pending_theme_ready(), "the picture is only asked for");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !app.pending_theme_ready() && Instant::now() < deadline {
        pump(&mut app);
    }
    let picture = app.pending_theme.as_ref().unwrap().picture.as_ref();
    assert!(matches!(picture.unwrap().loaded, Some(Ok(_))));

    app.set_theme_mode(Mode::Light);
    assert!(app.pending_theme_ready(), "no picture to wait for");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn failed_save_keeps_active_patches_intact() {
    let _globals = Globals;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir, file) = ai_app(&rt);
    add_entry(
        &mut app,
        "larger text",
        r#"{"changes":{"font_size":16},"note":"Bigger."}"#,
    );
    app.preview_ai_settings();
    assert_eq!(app.config.font_size, 16.0);
    std::fs::write(&file, "{ nope").unwrap();
    app.save_ai_settings();
    pump(&mut app);
    let state = app.ai_settings.as_ref().unwrap();
    assert!(!state.saving);
    assert!(!state.saved_note);
    assert!(state.error.as_ref().is_some_and(|error| {
        error.kind == crate::app::ai_settings::AiSettingsErrorKind::Plain
            && error.detail.contains("settings.json is invalid")
    }));
    assert!(app.has_active_patches());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ nope");
    assert_eq!(app.disk_config.font_size, config::DEFAULT_FONT_SIZE);
    assert_eq!(app.config.font_size, 16.0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stop_and_failed_retry_restore_the_request_input() {
    let _globals = Globals;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir, _file) = ai_app(&rt);
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = cmd_tx;
    assert!(app.start_ai_settings_request("make it blue".into()));
    assert!(app.ai_settings.as_ref().unwrap().input.is_empty());
    let _cmd = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap()
    });
    app.stop_ai_settings();
    let state = app.ai_settings.as_ref().unwrap();
    assert!(state.in_flight.is_none());
    assert_eq!(state.input, "make it blue");
    assert!(state.focus_input);

    app.ai_settings.as_mut().unwrap().input.clear();
    assert!(app.start_ai_settings_request("make it green".into()));
    let cmd = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap()
    });
    let xade_runtime::ManagerCmd::AskReadOnly { reply, .. } = cmd else {
        panic!("not AskReadOnly");
    };
    reply
        .send(Ok(xade_runtime::ExtractOutput {
            text: "not json".into(),
            usage: Default::default(),
        }))
        .unwrap();
    pump(&mut app);
    let cmd = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap()
    });
    let xade_runtime::ManagerCmd::AskReadOnly { reply, .. } = cmd else {
        panic!("not AskReadOnly");
    };
    reply
        .send(Ok(xade_runtime::ExtractOutput {
            text: "still not json".into(),
            usage: Default::default(),
        }))
        .unwrap();
    pump(&mut app);
    let state = app.ai_settings.as_ref().unwrap();
    assert!(state.in_flight.is_none());
    assert_eq!(state.input, "make it green");
    assert!(state.error.as_ref().is_some_and(|error| {
        error.kind == crate::app::ai_settings::AiSettingsErrorKind::Reply
            && error.detail.contains("reply is not valid JSON")
    }));
    assert!(state.entries.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unreadable_soft_theme_retries_once_then_reports_contrast_with_detail() {
    let _globals = Globals;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir, _file) = ai_app(&rt);
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = cmd_tx;
    assert!(app.start_ai_settings_request("make a dark theme".into()));
    let cmd = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap()
    });
    let xade_runtime::ManagerCmd::AskReadOnly { reply, .. } = cmd else {
        panic!("not AskReadOnly");
    };
    let bad = r##"{"changes":{"theme":{"text":"#000000","bg_app":"#000000"}},"note":"Dark."}"##;
    reply
        .send(Ok(xade_runtime::ExtractOutput {
            text: bad.into(),
            usage: Default::default(),
        }))
        .unwrap();
    pump(&mut app);
    let cmd = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap()
    });
    let xade_runtime::ManagerCmd::AskReadOnly { reply, prompt, .. } = cmd else {
        panic!("not AskReadOnly");
    };
    assert!(prompt.contains("needs at least"), "{prompt}");
    assert!(prompt.contains("theme_custom.text"), "{prompt}");
    reply
        .send(Ok(xade_runtime::ExtractOutput {
            text: bad.into(),
            usage: Default::default(),
        }))
        .unwrap();
    pump(&mut app);
    let state = app.ai_settings.as_ref().unwrap();
    assert!(state.in_flight.is_none());
    let error = state.error.as_ref().unwrap();
    assert_eq!(
        error.kind,
        crate::app::ai_settings::AiSettingsErrorKind::Contrast
    );
    assert!(error.detail.contains("needs at least"), "{}", error.detail);
    assert_eq!(state.input, "make a dark theme");
    assert!(state.entries.is_empty());
    assert!(state.scroll_to_end);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn open_without_a_provider_warns_in_the_status_bar() {
    let _globals = Globals;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir, _file) = ai_app(&rt);
    app.ai_settings = None;
    app.providers.clear();
    assert!(!app.open_ai_settings(None));
    assert!(app.ai_settings.is_none());
    assert_eq!(
        app.warning_text(),
        Some(crate::i18n::EN.app.warn_no_provider)
    );

    app.warning = None;
    app.handle_config_command(Some("make it blue"), None);
    assert!(app.ai_settings.is_none());
    assert_eq!(
        app.warning_text(),
        Some(crate::i18n::EN.app.warn_no_provider)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn invalid_disk_mid_request_ends_without_a_retry_and_restores_the_input() {
    let _globals = Globals;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir, _file) = ai_app(&rt);
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = cmd_tx;
    assert!(app.start_ai_settings_request("make it larger".into()));
    let cmd = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap()
    });
    let xade_runtime::ManagerCmd::AskReadOnly { reply, .. } = cmd else {
        panic!("not AskReadOnly");
    };
    app.disk_config_error = Some("settings.json: invalid JSON".into());
    reply
        .send(Ok(xade_runtime::ExtractOutput {
            text: r#"{"changes":{"font_size":16},"note":"Bigger."}"#.into(),
            usage: Default::default(),
        }))
        .unwrap();
    pump(&mut app);
    let state = app.ai_settings.as_ref().unwrap();
    assert!(state.in_flight.is_none());
    assert!(state.entries.is_empty());
    assert_eq!(state.input, "make it larger");
    assert!(state.error.is_none());
    assert!(cmd_rx.try_recv().is_err(), "no retry was sent");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn open_ai_settings_respects_settings_draft_and_remembers_choices() {
    let _globals = Globals;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir, _file) = ai_app(&rt);
    app.ai_settings = None;
    let cfg = app.config.clone();
    let mut state = crate::settings::settings_modal::State::from_config(&cfg);
    state.draft_mut().cfg.show_fps = true;
    app.settings_modal = Some(state);
    assert!(!app.open_ai_settings(None));
    assert!(app.settings_modal.is_some());
    assert!(app.ai_settings.is_none());

    app.settings_modal = Some(crate::settings::settings_modal::State::from_config(&cfg));
    assert!(app.open_ai_settings(None));
    assert!(app.settings_modal.is_none());
    let state = app.ai_settings.as_ref().unwrap();
    assert_eq!(state.provider, ProviderId::Claude);
    assert!(state.focus_input && state.focus_panel);

    // Bad prefs never block opening; stale model/effort falls back to the session provider.
    let prefs = app.ai_settings_prefs_path();
    std::fs::write(&prefs, "{ nope").unwrap();
    app.ai_settings = None;
    assert!(app.open_ai_settings(None));
    assert_eq!(
        app.ai_settings.as_ref().unwrap().provider,
        ProviderId::Claude
    );
    std::fs::write(
        &prefs,
        r#"{"provider":"codex","model_id":"gone","effort":"low"}"#,
    )
    .unwrap();
    app.ai_settings = None;
    assert!(app.open_ai_settings(Some((ProviderId::Claude, "opus".into(), Effort::High,))));
    let state = app.ai_settings.as_ref().unwrap();
    assert_eq!(state.provider, ProviderId::Claude);
    assert_eq!(state.model_id, "opus");
    assert_eq!(state.effort, Effort::High);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn config_command_prefills_while_running_and_appends_on_a_new_line() {
    let _globals = Globals;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir, _file) = ai_app(&rt);
    let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = cmd_tx;
    assert!(app.start_ai_settings_request("first".into()));
    app.handle_config_command(Some("second"), None);
    assert_eq!(app.ai_settings.as_ref().unwrap().input, "second");
    app.handle_config_command(Some("third"), None);
    assert_eq!(app.ai_settings.as_ref().unwrap().input, "second\nthird");
    app.stop_ai_settings();
    assert_eq!(app.ai_settings.as_ref().unwrap().input, "second\nthird");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ask_task_uses_tempdir_and_retries_once_with_the_error() {
    let _globals = Globals;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir, _file) = ai_app(&rt);
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = cmd_tx;
    add_entry(
        &mut app,
        "shell",
        r#"{"changes":{"restore_windows":false},"note":"Apply on Save."}"#,
    );
    assert!(app.start_ai_settings_request("change my font size".into()));
    let cmd = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap()
    });
    let xade_runtime::ManagerCmd::AskReadOnly {
        provider,
        model_id,
        effort,
        cwd,
        prompt,
        reply,
        ..
    } = cmd
    else {
        panic!("not AskReadOnly");
    };
    assert_eq!(provider, ProviderId::Claude);
    assert_eq!(model_id.as_deref(), Some("opus"));
    assert_eq!(effort, Some(Effort::Default));
    assert!(cwd.is_dir());
    assert!(
        prompt.contains("\"restore_windows\":false"),
        "active non-visual patch is in the base settings"
    );
    reply
        .send(Ok(xade_runtime::ExtractOutput {
            text: "not json".into(),
            usage: Default::default(),
        }))
        .unwrap();
    pump(&mut app);
    assert!(app
        .ai_settings
        .as_ref()
        .unwrap()
        .in_flight
        .as_ref()
        .is_some_and(|job| job.retried));
    let cmd = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap()
    });
    let xade_runtime::ManagerCmd::AskReadOnly {
        cwd: cwd2,
        prompt: prompt2,
        reply: reply2,
        ..
    } = cmd
    else {
        panic!("not AskReadOnly");
    };
    assert_eq!(cwd2, cwd);
    assert!(prompt2.contains("reply is not valid JSON"), "{prompt2}");
    reply2
        .send(Ok(xade_runtime::ExtractOutput {
            text: r#"{"changes":{"font_size":16},"note":"Bigger."}"#.into(),
            usage: Default::default(),
        }))
        .unwrap();
    pump(&mut app);
    let state = app.ai_settings.as_ref().unwrap();
    assert!(state.in_flight.is_none() && state.error.is_none());
    assert_eq!(state.entries.len(), 2);
    assert_eq!(state.entries[1].note, "Bigger.");
    assert!(state.entries[1]
        .diffs
        .iter()
        .any(|diff| diff.path == "font_size" && diff.visual));
    assert_eq!(app.config.font_size, 16.0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stale_replies_are_dropped_and_noop_replies_leave_no_patch() {
    let _globals = Globals;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut app, dir, _file) = ai_app(&rt);
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = cmd_tx;
    assert!(app.start_ai_settings_request("hello".into()));
    let epoch = app
        .ai_settings
        .as_ref()
        .unwrap()
        .in_flight
        .as_ref()
        .unwrap()
        .epoch;
    let _cmd = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap()
    });
    app.stop_ai_settings();
    app.on_ai_settings_result(
        epoch,
        Ok(r#"{"changes":{"font_size":16},"note":"Late."}"#.into()),
    );
    assert!(app.ai_settings.as_ref().unwrap().entries.is_empty());
    assert!(app.ai_settings.as_ref().unwrap().error.is_none());

    assert!(app.start_ai_settings_request("keep default".into()));
    let cmd = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap()
    });
    let xade_runtime::ManagerCmd::AskReadOnly { reply, .. } = cmd else {
        panic!("not AskReadOnly");
    };
    reply
        .send(Ok(xade_runtime::ExtractOutput {
            text: r#"{"changes":{"font_size":13.5},"note":"Already default."}"#.into(),
            usage: Default::default(),
        }))
        .unwrap();
    pump(&mut app);
    let state = app.ai_settings.as_ref().unwrap();
    assert_eq!(state.entries.len(), 1);
    assert_eq!(state.entries[0].note, "Already default.");
    assert!(state.entries[0].patch.is_empty());
    assert!(!app.has_active_patches());
    let _ = std::fs::remove_dir_all(&dir);
}
