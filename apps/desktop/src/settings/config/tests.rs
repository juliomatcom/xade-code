//! Unit tests of `config`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

#[test]
fn theme_block_overrides_colors_and_a_bad_one_is_an_error() {
    let cfg = Config::parse(r##"{"theme":{"bg_window":"#342c2c"}}"##).unwrap();
    assert_eq!(
        cfg.theme.bg_window,
        egui::Color32::from_rgb(0x34, 0x2c, 0x2c)
    );
    assert!(Config::parse(r##"{"theme":{"bg_window":"nope"}}"##)
        .unwrap_err()
        .contains("theme.bg_window"));
    assert!(Config::parse(r#"{"theme":5}"#).is_err());
    assert_eq!(
        Config::parse(&defaults_json()).unwrap(),
        Config::default(),
        "the file as first written means the defaults"
    );
}

#[test]
fn first_written_file_keeps_related_keys_together_and_blocks_last() {
    let text = defaults_json();
    let at = |key: &str| text.find(&format!("\n  \"{key}\":")).unwrap();
    assert!(at("font_family") < at("code_font_family"));
    assert!(at("code_font_family") < at("font_size"));
    assert!(at("send_on_enter") < at("send_while_running"));
    assert!(at("fork_resume_prompt") < at("diff_review_prompt"));
    assert!(at("diff_review_prompt") < at("shortcuts"));
    assert!(at("shortcuts") < at("theme"));
    let nested = |key: &str| text.find(&format!("\n    \"{key}\":")).unwrap();
    assert!(nested("new_session") < nested("new_file"));
    assert!(nested("bg_app") < nested("accent"));
}

#[test]
fn defaults_partial_and_unknown_keys() {
    assert_eq!(Config::parse("{}").unwrap(), Config::default());
    let full = Config::parse(r#"{"font_family":"Menlo","font_size":16}"#).unwrap();
    assert_eq!(full.font_family.as_deref(), Some("Menlo"));
    assert_eq!(full.font_size, 16.0);
    let partial = Config::parse(r#"{"font_size":15,"theme":"light","extra":[1]}"#).unwrap();
    assert_eq!(partial.font_family.as_deref(), Some(BUNDLED_FONT));
    assert_eq!(partial.font_size, 15.0);
    let null = Config::parse(r#"{"font_family":null}"#).unwrap();
    assert_eq!(null, Config::default());
}

#[test]
fn send_while_running_defaults_to_queue_and_rejects_unknown_values() {
    assert_eq!(Config::default().send_while_running, SendMode::Queue);
    let steer = Config::parse(r#"{"send_while_running":"steer"}"#).unwrap();
    assert_eq!(steer.send_while_running, SendMode::Steer);
    assert_eq!(steer.send_while_running.other(), SendMode::Queue);
    assert!(Config::parse(r#"{"send_while_running":"now"}"#).is_err());
    assert!(Config::parse(r#"{"send_while_running":null}"#).is_err());
}

#[test]
fn one_setting_turns_3d_animations_off_and_follows_its_old_name() {
    let on = |text: &str| Config::parse(text).unwrap().animations_3d;
    assert!(on("{}"));
    assert!(!on(r#"{"animations_3d":false}"#));
    assert!(!on(r#"{"checks_vessels":false}"#));
    assert!(on(r#"{"checks_vessels":false,"animations_3d":true}"#));
    assert!(Config::parse(r#"{"animations_3d":1}"#).is_err());
    // Saving keeps the choice made under the old name.
    let old = r#"{"checks_vessels":false}"#;
    let saved = file::with_config(old, &Config::parse(old).unwrap()).unwrap();
    assert!(!on(&saved) && saved.contains("animations_3d"));
}

#[test]
fn team_send_while_running_defaults_to_queue_round_trips_and_rejects_unknown_values() {
    assert_eq!(Config::default().team_send_while_running, SendMode::Queue);
    assert_eq!(
        Config::parse(r#"{"team_send_while_running":"queue"}"#)
            .unwrap()
            .team_send_while_running,
        SendMode::Queue
    );
    let steer = Config::parse(r#"{"team_send_while_running":"steer"}"#).unwrap();
    assert_eq!(steer.team_send_while_running, SendMode::Steer);
    assert!(Config::parse(r#"{"team_send_while_running":"now"}"#).is_err());
    assert!(Config::parse(r#"{"team_send_while_running":null}"#).is_err());
    for value in [SendMode::Queue, SendMode::Steer] {
        let cfg = Config {
            team_send_while_running: value,
            ..Config::default()
        };
        let text = file::with_config("{}", &cfg).unwrap();
        assert_eq!(Config::parse(&text).unwrap(), cfg);
    }
    let defaults = file::with_config("{}", &Config::default()).unwrap();
    assert!(
        defaults.contains(r#""team_send_while_running": "queue""#),
        "{defaults}"
    );
}

#[test]
fn max_broadcast_hops_defaults_off_and_accepts_null_or_a_whole_number_from_one_to_one_thousand() {
    assert_eq!(Config::default().max_broadcast_hops, None);
    let hops = |json: &str| Config::parse(json).map(|c| c.max_broadcast_hops);
    assert_eq!(hops("{}"), Ok(None));
    assert_eq!(hops(r#"{"max_broadcast_hops":null}"#), Ok(None));
    assert_eq!(hops(r#"{"max_broadcast_hops":1}"#), Ok(Some(1)));
    assert_eq!(hops(r#"{"max_broadcast_hops":1000}"#), Ok(Some(1000)));
    for bad in ["0", "1001", "-1", "2.5", r#""5""#, "true", "[]", "{}"] {
        let err = Config::parse(&format!(r#"{{"max_broadcast_hops":{bad}}}"#)).unwrap_err();
        assert!(err.contains("max_broadcast_hops"), "{bad}: {err}");
    }
    for value in [None, Some(7)] {
        let cfg = Config {
            max_broadcast_hops: value,
            ..Config::default()
        };
        let text = file::with_config("{}", &cfg).unwrap();
        assert_eq!(Config::parse(&text).unwrap(), cfg);
    }
    let null = file::with_config("{}", &Config::default()).unwrap();
    assert!(null.contains("\"max_broadcast_hops\": null"), "{null}");
}

#[test]
fn send_on_enter_defaults_to_true_and_must_be_a_bool() {
    assert!(Config::default().send_on_enter);
    assert!(
        !Config::parse(r#"{"send_on_enter":false}"#)
            .unwrap()
            .send_on_enter
    );
    assert!(Config::parse(r#"{"send_on_enter":"yes"}"#).is_err());
    assert!(Config::parse(r#"{"send_on_enter":null}"#).is_err());
}

#[test]
fn show_fps_defaults_to_false_and_must_be_a_bool() {
    assert!(!Config::default().show_fps);
    assert!(Config::parse(r#"{"show_fps":true}"#).unwrap().show_fps);
    assert!(Config::parse(r#"{"show_fps":"no"}"#).is_err());
    assert!(Config::parse(r#"{"show_fps":null}"#).is_err());
}

#[test]
fn input_break_all_defaults_to_true_and_must_be_a_bool() {
    assert!(Config::default().input_break_all);
    assert!(
        !Config::parse(r#"{"input_break_all":false}"#)
            .unwrap()
            .input_break_all
    );
    assert!(Config::parse(r#"{"input_break_all":"yes"}"#).is_err());
}

#[test]
fn show_whitespace_defaults_to_true_and_must_be_a_bool() {
    assert!(Config::default().show_whitespace);
    assert!(
        !Config::parse(r#"{"show_whitespace":false}"#)
            .unwrap()
            .show_whitespace
    );
    assert!(Config::parse(r#"{"show_whitespace":1}"#).is_err());
    assert!(Config::parse(r#"{"show_whitespace":null}"#).is_err());
}

#[test]
fn tab_settings_default_to_two_spaces_and_are_checked() {
    let cfg = Config::default();
    assert_eq!((cfg.insert_spaces, cfg.tab_size), (true, 2));
    let cfg = Config::parse(r#"{"editor":{"insert_spaces":false}}"#).unwrap();
    assert!(!cfg.insert_spaces);
    assert_eq!(cfg.tab_size, 2, "a key left out keeps its default");
    for n in [1, 4, 8] {
        let cfg = Config::parse(&format!(r#"{{"editor":{{"tab_size":{n}}}}}"#)).unwrap();
        assert_eq!((cfg.insert_spaces, cfg.tab_size), (true, n));
    }
    for bad in ["0", "9", r#""2""#, "2.5", "null", "-1"] {
        let err = Config::parse(&format!(r#"{{"editor":{{"tab_size":{bad}}}}}"#)).unwrap_err();
        assert!(err.contains("editor.tab_size"), "{bad}: {err}");
    }
    for bad in ["1", r#""true""#] {
        let err = Config::parse(&format!(r#"{{"editor":{{"insert_spaces":{bad}}}}}"#));
        assert!(err.unwrap_err().contains("editor.insert_spaces"));
    }
    let cfg = Config::parse(r#"{"editor":null}"#).unwrap();
    assert_eq!((cfg.insert_spaces, cfg.tab_size), (true, 2));
    let err = Config::parse(r#"{"editor":1}"#).unwrap_err();
    assert_eq!(err, "editor must be a block of settings");
    assert!(cfg.format_markdown_on_save, "on by default");
    let cfg = Config::parse(r#"{"editor":{"format_markdown_on_save":false}}"#).unwrap();
    assert!(!cfg.format_markdown_on_save);
    let err = Config::parse(r#"{"editor":{"format_markdown_on_save":1}}"#).unwrap_err();
    assert!(err.contains("editor.format_markdown_on_save"));
    // The top-level spelling is not a setting.
    let cfg = Config::parse(r#"{"tab_size":9,"insert_spaces":false}"#).unwrap();
    assert_eq!((cfg.insert_spaces, cfg.tab_size), (true, 2));
}

#[test]
fn terminal_transparency_is_a_whole_percent_within_range() {
    let parse = |v: &str| Config::parse(&format!(r#"{{"terminal_transparency":{v}}}"#));
    assert_eq!(parse("0").unwrap().terminal_transparency, 0);
    assert_eq!(parse("80").unwrap().terminal_transparency, 80);
    for bad in ["81", "-1", "0.5", "null", "\"40\""] {
        assert!(parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn word_wrap_defaults_to_true_and_must_be_a_bool() {
    assert!(Config::default().word_wrap);
    assert!(!Config::parse(r#"{"word_wrap":false}"#).unwrap().word_wrap);
    assert!(Config::parse(r#"{"word_wrap":1}"#).is_err());
    assert!(Config::parse(r#"{"word_wrap":null}"#).is_err());
}

#[test]
fn checks_by_default_defaults_to_true_and_must_be_a_bool() {
    assert!(Config::default().checks_by_default);
    assert!(
        !Config::parse(r#"{"checks_by_default":false}"#)
            .unwrap()
            .checks_by_default
    );
    assert!(Config::parse(r#"{"checks_by_default":"no"}"#).is_err());
    assert!(Config::parse(r#"{"checks_by_default":null}"#).is_err());
}

#[test]
fn shared_memory_defaults_to_true_and_must_be_a_bool() {
    assert!(Config::default().shared_memory);
    assert!(
        !Config::parse(r#"{"shared_memory":false}"#)
            .unwrap()
            .shared_memory
    );
    assert!(Config::parse(r#"{"shared_memory":"no"}"#).is_err());
    assert!(Config::parse(r#"{"shared_memory":null}"#).is_err());
}

#[test]
fn local_ai_disabled_tools_default_when_absent_or_null_and_can_be_emptied() {
    let default = Config::default().local_ai_disabled_tools;
    assert_eq!(default, DEFAULT_DISABLED_TOOLS);
    for text in [
        "{}",
        r#"{"local_ai":null}"#,
        r#"{"local_ai":{}}"#,
        r#"{"local_ai":{"disabled_tools":null}}"#,
        // Only the block counts: a top-level key of that name is an unknown key.
        r#"{"disabled_tools":["x"],"local_disabled_tools":["x"]}"#,
    ] {
        assert_eq!(
            Config::parse(text).unwrap().local_ai_disabled_tools,
            default
        );
    }
    let own = Config::parse(r#"{"local_ai":{"disabled_tools":[" webfetch ","mcp*"]}}"#);
    assert_eq!(own.unwrap().local_ai_disabled_tools, ["webfetch", "mcp*"]);
    let none = Config::parse(r#"{"local_ai":{"disabled_tools":[]}}"#).unwrap();
    assert!(none.local_ai_disabled_tools.is_empty());
    for bad in [
        r#"{"local_ai":"x"}"#,
        r#"{"local_ai":[]}"#,
        r#"{"local_ai":{"disabled_tools":"webfetch"}}"#,
        r#"{"local_ai":{"disabled_tools":[1]}}"#,
        r#"{"local_ai":{"disabled_tools":[""]}}"#,
        r#"{"local_ai":{"disabled_tools":{}}}"#,
    ] {
        assert!(Config::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn the_two_sounds_differ_by_default_and_name_a_sound() {
    let default = Config::default();
    assert_eq!(default.finish_sound, Sound::Bell);
    assert_eq!(default.attention_sound, Sound::Doorbell);
    // A sound of another machine is no error here.
    let elsewhere = Sound::System("Not On This Machine".into());
    for sound in Sound::BUILT_IN.into_iter().chain([elsewhere]) {
        let key = sound.key();
        let cfg = Config::parse(&format!(r#"{{"finish_sound":"{key}"}}"#)).unwrap();
        assert_eq!(cfg.finish_sound, sound);
        assert_eq!(cfg.attention_sound, Sound::Doorbell);
        let cfg = Config::parse(&format!(r#"{{"attention_sound":"{key}"}}"#)).unwrap();
        assert_eq!(cfg.attention_sound, sound);
    }
    for key in ["finish_sound", "attention_sound"] {
        for bad in ["true", "null", "\"loud\"", "\"system:../x\""] {
            let error = Config::parse(&format!(r#"{{"{key}":{bad}}}"#)).unwrap_err();
            assert!(error.to_string().contains(key), "{error}");
        }
    }
}

#[test]
fn restore_windows_defaults_to_true_and_must_be_a_bool() {
    assert!(Config::default().restore_windows);
    assert!(
        !Config::parse(r#"{"restore_windows":false}"#)
            .unwrap()
            .restore_windows
    );
    assert!(Config::parse(r#"{"restore_windows":"no"}"#).is_err());
    assert!(Config::parse(r#"{"restore_windows":null}"#).is_err());
}

#[test]
fn fork_handoff_prompt_defaults_to_the_data_dir_file_and_must_be_a_path() {
    assert_eq!(
        Config::default().fork_handoff_prompt,
        PathBuf::from("prompts/fork-handoff.md")
    );
    let cfg = Config::parse(r#"{"fork_handoff_prompt":"/tmp/mine.md"}"#).unwrap();
    assert_eq!(cfg.fork_handoff_prompt, PathBuf::from("/tmp/mine.md"));
    for bad in [
        r#"{"fork_handoff_prompt":""}"#,
        r#"{"fork_handoff_prompt":3}"#,
    ] {
        assert!(Config::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn the_default_fork_prompt_is_created_once_and_never_overwritten() {
    let dir = temp_dir();
    ensure_default_prompts(&dir);
    let file = dir.join(DEFAULT_FORK_PROMPT_FILE);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), BUNDLED_FORK_PROMPT);
    std::fs::write(&file, "mine").unwrap();
    ensure_default_prompts(&dir);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");
    assert_eq!(read_fork_prompt(Some(&file)), ("mine".to_string(), None));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_missing_empty_or_unreadable_fork_prompt_falls_back_with_a_warning() {
    let dir = temp_dir();
    let missing = dir.join("none.md");
    let (text, warning) = read_fork_prompt(Some(&missing));
    assert_eq!(text, BUNDLED_FORK_PROMPT);
    assert!(warning.unwrap().contains("cannot be read"));
    let empty = dir.join("empty.md");
    std::fs::write(&empty, " \n").unwrap();
    let (text, warning) = read_fork_prompt(Some(&empty));
    assert_eq!(text, BUNDLED_FORK_PROMPT);
    assert!(warning.unwrap().contains("is empty"));
    // A folder cannot be read as text.
    assert!(read_fork_prompt(Some(&dir)).1.is_some());
    assert_eq!(
        read_fork_prompt(None),
        (BUNDLED_FORK_PROMPT.to_string(), None)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_fork_resume_prompt_has_its_own_key_file_and_fallback() {
    assert_eq!(
        Config::default().fork_resume_prompt,
        PathBuf::from("prompts/fork-resume.md")
    );
    let cfg = Config::parse(r#"{"fork_resume_prompt":"/tmp/r.md"}"#).unwrap();
    assert_eq!(cfg.fork_resume_prompt, PathBuf::from("/tmp/r.md"));
    for bad in [
        r#"{"fork_resume_prompt":""}"#,
        r#"{"fork_resume_prompt":3}"#,
    ] {
        assert!(Config::parse(bad).is_err(), "{bad}");
    }
    let dir = temp_dir();
    ensure_default_prompts(&dir);
    let file = dir.join(DEFAULT_FORK_RESUME_PROMPT_FILE);
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        BUNDLED_FORK_RESUME_PROMPT
    );
    std::fs::write(&file, "mine").unwrap();
    ensure_default_prompts(&dir);
    assert_eq!(
        read_fork_resume_prompt(Some(&file)),
        ("mine".to_string(), None)
    );
    let (text, warning) = read_fork_resume_prompt(Some(&dir.join("none.md")));
    assert_eq!(text, BUNDLED_FORK_RESUME_PROMPT);
    assert!(warning.unwrap().starts_with("Fork resume prompt"));
    assert!(BUNDLED_FORK_RESUME_PROMPT.starts_with("The attached file is the state"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_diff_review_prompt_has_its_own_key_file_and_fallback() {
    assert_eq!(
        Config::default().diff_review_prompt,
        PathBuf::from("prompts/diff-review.md")
    );
    let cfg = Config::parse(r#"{"diff_review_prompt":"/tmp/d.md"}"#).unwrap();
    assert_eq!(cfg.diff_review_prompt, PathBuf::from("/tmp/d.md"));
    for bad in [
        r#"{"diff_review_prompt":""}"#,
        r#"{"diff_review_prompt":3}"#,
    ] {
        assert!(Config::parse(bad).is_err(), "{bad}");
    }
    let dir = temp_dir();
    ensure_default_prompts(&dir);
    let file = dir.join(DEFAULT_DIFF_REVIEW_PROMPT_FILE);
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        BUNDLED_DIFF_REVIEW_PROMPT
    );
    std::fs::write(&file, "mine").unwrap();
    ensure_default_prompts(&dir);
    assert_eq!(
        read_diff_review_prompt(Some(&file)),
        ("mine".to_string(), None)
    );
    let (text, warning) = read_diff_review_prompt(Some(&dir.join("none.md")));
    assert_eq!(text, BUNDLED_DIFF_REVIEW_PROMPT);
    assert!(warning.unwrap().starts_with("Diff review prompt"));
    assert!(BUNDLED_DIFF_REVIEW_PROMPT.starts_with("You are reviewing uncommitted code changes"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_bundled_fork_prompt_is_the_shipped_asset() {
    assert!(BUNDLED_FORK_PROMPT.starts_with("Generate a dense, machine-efficient"));
    assert!(BUNDLED_FORK_PROMPT.contains("## NEXT ACTION"));
}

#[test]
fn rich_output_is_built_in_and_an_old_setting_is_ignored_and_its_file_kept() {
    for old in [r#""mine.md""#, "null", "3"] {
        let text = format!(r#"{{"rich_output_prompt":{old}}}"#);
        assert_eq!(Config::parse(&text).unwrap(), Config::default(), "{old}");
    }
    let dir = temp_dir();
    let file = dir.join("prompts/rich-output.md");
    ensure_default_prompts(&dir);
    assert!(!file.exists(), "no copy is made");
    std::fs::write(&file, "mine").unwrap();
    ensure_default_prompts(&dir);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn shortcuts_default_and_override() {
    let km = |text| Config::parse(text).unwrap().shortcuts;
    assert_eq!(km("{}"), Arc::new(Keymap::default()));
    let custom = km(r#"{"shortcuts":{"new_session":"cmd+shift+j"}}"#);
    let binding = custom.find(keymap::Action::NewSession).unwrap();
    assert_eq!(binding.keys.len(), 1);
    assert_eq!(
        binding.keys[0].mods,
        egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT)
    );
    assert_eq!(binding.keys[0].key, egui::Key::J);
}

#[test]
fn font_size_is_clamped() {
    assert_eq!(Config::parse(r#"{"font_size":2}"#).unwrap().font_size, 9.0);
    assert_eq!(
        Config::parse(r#"{"font_size":99}"#).unwrap().font_size,
        28.0
    );
}

#[test]
fn invalid_content_is_an_error() {
    for bad in [
        "",
        "{",
        "[]",
        r#"{"font_size":"big"}"#,
        r#"{"font_family":3}"#,
        r#"{"font_family":" "}"#,
        r#"{"shortcuts":[]}"#,
        r#"{"shortcuts":{"new_session":"cmd+"}}"#,
        r#"{"shortcuts":{"no_such_action":"cmd+j"}}"#,
        r#"{"shortcuts":{"new_session":"cmd+j","new_file":"cmd+j"}}"#,
    ] {
        assert!(Config::parse(bad).is_err(), "{bad:?}");
    }
}

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("xade-config-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn load_creates_defaults_and_reports_bad_files() {
    let dir = temp_dir();
    let file = path(&dir);
    let (cfg, err) = load(&file);
    assert_eq!((cfg, err), (Config::default(), None));
    let written = std::fs::read_to_string(&file).unwrap();
    assert_eq!(Config::parse(&written).unwrap(), Config::default());
    assert!(written.contains('\n') && written.contains("\"font_family\": \"Inter\""));
    assert!(written.contains("\"new_session\": \"cmd+t\""));

    std::fs::write(&file, "{ nope").unwrap();
    let (cfg, err) = load(&file);
    assert_eq!(cfg, Config::default());
    assert!(err.unwrap().starts_with("settings.json: invalid JSON"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn config_json_migrates_unless_settings_json_exists() {
    let dir = temp_dir();
    std::fs::write(dir.join("config.json"), "{\"font_size\":15}").unwrap();
    let file = path(&dir);
    assert!(file.ends_with("settings.json") && !dir.join("config.json").exists());
    assert_eq!(load(&file).0.font_size, 15.0);
    std::fs::write(dir.join("config.json"), "{\"font_size\":20}").unwrap();
    path(&dir);
    assert!(dir.join("config.json").exists());
    assert_eq!(load(&file).0.font_size, 15.0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn watch_starts_one_check_per_interval_and_records_what_landed() {
    let dir = temp_dir();
    let file = path(&dir);
    std::fs::write(&file, "{}").unwrap();
    let mut w = Watch::new(file.clone());
    let t0 = w.checked;
    let tick = |n: u64| t0 + POLL * n as u32;
    assert!(!w.due(t0 + Duration::from_millis(500)), "too soon");
    assert!(w.due(tick(1)));
    assert!(!w.due(tick(2)), "one in flight");
    assert_eq!(w.known(), mtime(&file));
    w.landed(None);
    assert_eq!(w.known(), None);
    assert!(!w.due(tick(2) - Duration::from_millis(1)), "too soon");
    assert!(w.due(tick(3)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_default_fonts_ship_with_the_app() {
    use egui::FontFamily::{Monospace, Proportional};
    let (defs, error) = font_definitions(Some("inter"), "jetbrains mono");
    assert_eq!(error, None);
    assert_eq!(defs.families[&Proportional][0], BUNDLED_FONT);
    assert_eq!(defs.families[&Monospace][0], MONO_FONT);
    assert_eq!(defs.families[&semibold_family()][0], SEMIBOLD_FONT);
    assert_eq!(defs.families[&chat_family()][0], CHAT_FONT);
    // Either bundled family serves either use; the mono one has no other weight.
    let (defs, error) = font_definitions(Some("jetbrains mono"), "Inter");
    assert_eq!(error, None);
    for family in [Proportional, semibold_family(), chat_family()] {
        assert_eq!(defs.families[&family][0], MONO_FONT);
    }
    assert_eq!(defs.families[&Monospace][0], BUNDLED_FONT);
}

#[test]
fn unknown_fonts_are_reported_and_leave_the_icons_and_families() {
    let missing = "No Such Family \u{1F680}";
    let (defs, error) = font_definitions(Some(missing), missing);
    let error = error.unwrap();
    assert!(error.contains("font_family: ") && error.contains("code_font_family: "));
    assert!(error.contains("not installed"));
    assert_eq!(
        defs.families,
        font_definitions(None, MONO_FONT).0.families,
        "egui's UI font, and the bundled code font"
    );
    assert!(defs.families[&egui::FontFamily::Proportional].contains(&ICON_FONT.to_string()));
}

#[test]
fn the_code_font_has_its_own_key() {
    let cfg = Config::parse(r#"{"code_font_family":"Menlo"}"#).unwrap();
    assert_eq!(cfg.code_font_family, "Menlo");
    assert_eq!(cfg.font_family, Config::default().font_family);
    let null = Config::parse(r#"{"code_font_family":null}"#).unwrap();
    assert_eq!(null, Config::default());
    for bad in [r#"{"code_font_family":3}"#, r#"{"code_font_family":" "}"#] {
        assert!(Config::parse(bad).unwrap_err().contains("code_font_family"));
    }
}

#[test]
fn only_chat_text_gets_the_taller_row() {
    let ctx = egui::Context::default();
    ctx.set_fonts(font_definitions(Some(BUNDLED_FONT), MONO_FONT).0);
    ctx.run_pass(egui::RawInput::default(), |_| {})
        .drop_without_applying_deltas();
    let row = |family| ctx.fonts_mut(|f| f.row_height(&egui::FontId::new(20.0, family)));
    let plain = row(egui::FontFamily::Proportional);
    let chat = row(chat_family());
    assert!(
        (chat - 20.0 * CHAT_ROW_EM).abs() <= 1.0 && chat > plain + 2.0,
        "chat {chat}, plain {plain}"
    );
    assert_eq!(with_row_height(b"not a font", CHAT_ROW_EM), None);
}

#[test]
fn theme_mode_picks_the_preset_and_each_has_its_own_block() {
    let cfg = Config::parse("{}").unwrap();
    assert_eq!(cfg.theme_mode, Mode::Dark);
    assert_eq!(cfg.palette(), &Palette::preset(Mode::Dark));
    // A dark override from before the light preset existed does not leak into light.
    let cfg = Config::parse(
        r##"{"theme_mode": "light", "theme": {"text": "#000001"},
            "theme_light": {"bg_app": "#000002"}}"##,
    )
    .unwrap();
    assert_eq!(cfg.palette().text, Palette::preset(Mode::Light).text);
    assert_eq!(cfg.palette().bg_app, egui::Color32::from_rgb(0, 0, 2));
    assert!(Config::parse(r#"{"theme_mode": "blue"}"#)
        .unwrap_err()
        .contains("theme_mode"));
}

#[test]
fn language_is_auto_or_a_translated_locale() {
    use crate::i18n::Locale;
    assert_eq!(Config::parse("{}").unwrap().language, None);
    assert_eq!(
        Config::parse(r#"{"language": "auto"}"#).unwrap().language,
        None
    );
    for locale in Locale::ALL {
        let text = format!(r#"{{"language": "{}"}}"#, language_key(Some(locale)));
        assert_eq!(Config::parse(&text).unwrap().language, Some(locale));
    }
    for bad in [
        r#"{"language": "fr"}"#,
        r#"{"language": 1}"#,
        r#"{"language": null}"#,
    ] {
        assert!(
            Config::parse(bad).unwrap_err().contains("language"),
            "{bad}"
        );
    }
    // Unit tests resolve `auto` to English.
    assert_eq!(Config::default().locale(), Locale::En);
}

#[test]
fn saving_the_theme_mode_changes_only_that_value() {
    let set = |text: &str| with_string_key(text, "theme_mode", "light").unwrap();
    // Replaced in place; a nested key or a string value of the same name is left alone.
    assert_eq!(
        set("{\n  \"a\": {\"theme_mode\": 1},\n  \"theme_mode\" :  \"dark\",\n  \"b\": \"theme_mode\"\n}\n"),
        "{\n  \"a\": {\"theme_mode\": 1},\n  \"theme_mode\" :  \"light\",\n  \"b\": \"theme_mode\"\n}\n"
    );
    // Added to a file from before the key existed.
    assert_eq!(
        set("{\n  \"font_size\": 14\n}"),
        "{\n  \"theme_mode\": \"light\",\n  \"font_size\": 14\n}"
    );
    assert_eq!(set("{}"), "{\n  \"theme_mode\": \"light\"\n}");
    // Every repeat is replaced, whichever the parser would keep.
    assert_eq!(
        set(r#"{"theme_mode":"dark","theme_mode":"dark"}"#),
        r#"{"theme_mode":"light","theme_mode":"light"}"#
    );
    for bad in ["{", "[]", ""] {
        assert!(
            with_string_key(bad, "theme_mode", "light").is_err(),
            "{bad}"
        );
    }
}

#[test]
fn saving_the_font_size_changes_only_that_value() {
    let set = |text: &str| with_font_size(text, 14.5).unwrap();
    // Replaced in place; a nested key, a string of the same name and unknown keys stay.
    assert_eq!(
        set("{\n  \"a\": {\"font_size\": 1},\n  \"font_size\" :  13.5,\n  \"mine\": [1, 2],\n  \"b\": \"font_size\"\n}\n"),
        "{\n  \"a\": {\"font_size\": 1},\n  \"font_size\" :  14.5,\n  \"mine\": [1, 2],\n  \"b\": \"font_size\"\n}\n"
    );
    // Added to a file that does not have it yet.
    assert_eq!(
        set("{\n  \"theme_mode\": \"light\"\n}"),
        "{\n  \"font_size\": 14.5,\n  \"theme_mode\": \"light\"\n}"
    );
    assert_eq!(set("{}"), "{\n  \"font_size\": 14.5\n}");
    // A whole number stays a plain number.
    assert_eq!(
        with_font_size(r#"{"font_size":14.5}"#, 13.0).unwrap(),
        r#"{"font_size":13.0}"#
    );
    for bad in ["{", "[]", ""] {
        assert!(with_font_size(bad, 14.5).is_err(), "{bad}");
    }
}

#[test]
fn save_font_size_keeps_every_other_key_in_the_file() {
    let dir = std::env::temp_dir().join(format!("xade-font-size-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    let before = "{\n  \"theme_mode\": \"light\",\n  \"font_size\": 13.5,\n  \"shortcuts\": {\"save\": \"cmd+s\"},\n  \"unknown\": {\"x\": [1]}\n}\n";
    std::fs::write(&path, before).unwrap();
    save_font_size(&path, 16.0).unwrap();
    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(after, before.replace("13.5", "16.0"));
    assert_eq!(Config::parse(&after).unwrap().font_size, 16.0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn concurrent_font_size_saves_end_on_the_newest_size() {
    let dir = std::env::temp_dir().join(format!("xade-font-saver-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    std::fs::write(&path, "{\"font_size\": 13.5}\n").unwrap();
    let saver = FontSizeSaver::default();
    std::thread::scope(|scope| {
        for size in 14..22 {
            saver.request(size as f32);
            scope.spawn(|| saver.save(&path).unwrap());
        }
    });
    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(Config::parse(&after).unwrap().font_size, 21.0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn zoom_steps_one_point_within_the_font_size_range() {
    assert_eq!(FontZoom::In.apply(13.5), 14.5);
    assert_eq!(FontZoom::Out.apply(13.5), 12.5);
    assert_eq!(FontZoom::Reset.apply(20.0), DEFAULT_FONT_SIZE);
    assert_eq!(FontZoom::Reset.apply(MIN_FONT_SIZE), DEFAULT_FONT_SIZE);
    // At a limit the size stays, so the key does nothing; a step that overshoots lands on it.
    assert_eq!(FontZoom::In.apply(MAX_FONT_SIZE), MAX_FONT_SIZE);
    assert_eq!(FontZoom::In.apply(MAX_FONT_SIZE - 0.5), MAX_FONT_SIZE);
    assert_eq!(FontZoom::Out.apply(MIN_FONT_SIZE), MIN_FONT_SIZE);
    assert_eq!(FontZoom::Out.apply(MIN_FONT_SIZE + 0.5), MIN_FONT_SIZE);
    // From the lowest size, every step in is one point.
    let mut size = MIN_FONT_SIZE;
    while size < MAX_FONT_SIZE {
        let next = FontZoom::In.apply(size);
        assert_eq!(next, (size + 1.0).min(MAX_FONT_SIZE));
        size = next;
    }
}

#[test]
fn restore_defaults_backs_up_the_old_file_and_parses_back_to_defaults() {
    let dir = std::env::temp_dir().join(format!("xade-cfg-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("settings.json");
    std::fs::write(&file, r#"{"font_size": 20}"#).unwrap();
    restore_defaults(&file).unwrap();
    let bak = std::fs::read_to_string(dir.join("settings.json.bak")).unwrap();
    assert!(bak.contains("20"));
    let cfg = Config::parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(cfg, Config::default());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn terminal_shell_is_the_systems_unless_a_program_is_named() {
    let shell = |json: &str| Config::parse(json).map(|c| c.terminal_shell);
    assert_eq!(shell("{}"), Ok(None));
    assert_eq!(shell(r#"{"terminal_shell":null}"#), Ok(None));
    assert_eq!(shell(r#"{"terminal_shell":"  "}"#), Ok(None));
    assert_eq!(
        shell(r#"{"terminal_shell":"/bin/zsh"}"#),
        Ok(Some(PathBuf::from("/bin/zsh")))
    );
    assert_eq!(
        shell(r#"{"terminal_shell":"~/bin/nu"}"#),
        Ok(dirs::home_dir().map(|h| h.join("bin/nu")))
    );
    assert!(shell(r#"{"terminal_shell":1}"#).is_err());
}

/// The share of the glyph atlas's inked pixels that are only partly covered, after drawing
/// `glyph` once at `size` points on a display of `ppp` pixels per point. Whole pixels are crisp;
/// a high share is a blurry stroke.
fn partial_share(glyph: &str, size: f32, ppp: f32) -> f32 {
    // The atlas starts with other pixels in it; only what the glyph adds counts.
    let (ink, partial) = atlas_ink(glyph, size, ppp);
    let (base_ink, base_partial) = atlas_ink(" ", size, ppp);
    assert!(ink > base_ink, "{glyph:?} added no pixels to the atlas");
    (partial - base_partial) as f32 / (ink - base_ink) as f32
}

/// `(inked, partly covered)` pixel counts of the atlas after drawing `text`.
fn atlas_ink(glyph: &str, size: f32, ppp: f32) -> (i64, i64) {
    let ctx = egui::Context::default();
    // The app's own setup: its fonts and its text options (glyphs snap to whole pixels).
    crate::settings::theme::apply(&ctx);
    ctx.set_pixels_per_point(ppp);
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(200.0, 100.0),
        )),
        ..Default::default()
    };
    let (mut ink, mut partial) = (0i64, 0i64);
    for _ in 0..2 {
        let mut out = ctx.run_ui(input.clone(), |ui| {
            ui.painter().text(
                egui::pos2(10.0, 10.0),
                egui::Align2::LEFT_TOP,
                glyph,
                egui::FontId::proportional(size),
                egui::Color32::WHITE,
            );
        });
        for (id, deltas) in &out.textures_delta.set {
            if *id != egui::TextureId::Managed(0) {
                continue;
            }
            for delta in deltas {
                let egui::ImageData::Color(image) = &delta.image;
                for px in image.pixels() {
                    // Faint fringe pixels do not read as blur; a half-lit stroke edge does.
                    match px.a() {
                        0..16 => {}
                        224.. => ink += 1,
                        _ => {
                            ink += 1;
                            partial += 1;
                        }
                    }
                }
            }
        }
        out.textures_delta.clear();
    }
    (ink, partial)
}

#[test]
fn icons_sit_vertically_centered_beside_text() {
    let icon_chr = crate::ui::icons::SETTINGS.chars().next().unwrap();
    let mut failures = Vec::new();
    for ppp in [1.0, 2.0] {
        let ctx = egui::Context::default();
        ctx.set_fonts(font_definitions(Some(BUNDLED_FONT), MONO_FONT).0);
        ctx.set_pixels_per_point(ppp);
        ctx.run_pass(egui::RawInput::default(), |_| {})
            .drop_without_applying_deltas();
        let mut job = egui::text::LayoutJob::default();
        job.append(
            &format!("{icon_chr} Settings"),
            0.0,
            egui::TextFormat {
                font_id: egui::FontId::proportional(DEFAULT_FONT_SIZE),
                color: egui::Color32::WHITE,
                ..Default::default()
            },
        );
        let galley = ctx.fonts_mut(|fonts| fonts.layout_job(job));
        let glyphs = &galley.rows[0].row.glyphs;
        let icon = glyphs
            .iter()
            .find(|g| g.chr == icon_chr)
            .expect("icon glyph");
        let text = glyphs
            .iter()
            .find(|g| g.chr.is_alphabetic())
            .expect("text glyph");
        let icon_center = icon.pos.y + icon.uv_rect.offset.y + icon.uv_rect.size.y / 2.0;
        let text_center = text.logical_rect().center().y;
        if (icon_center - text_center).abs() > 1.0 {
            failures.push(format!(
                "at {ppp}x the icon center {icon_center} is not on the text center {text_center}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn icons_are_drawn_with_whole_pixel_strokes_at_the_default_size() {
    use crate::ui::icons::{ADD_DIR, COLLAPSE, COLLAPSE_TREE, FOLDER, NEW_SESSION};
    // The icon font is scaled so the default text size is 16 pt: 32 px per em on a 2x screen and
    // 16 px on a 1x one, where Phosphor's 1/16 em strokes are whole pixels. The plus is the one
    // glyph drawn on the em's center line, so at 1x its 1 px strokes straddle two pixel rows.
    let cases = [
        (FOLDER, 2.0),
        (ADD_DIR, 2.0),
        (COLLAPSE_TREE, 2.0),
        (NEW_SESSION, 2.0),
        (COLLAPSE, 2.0),
        (FOLDER, 1.0),
        (ADD_DIR, 1.0),
        (COLLAPSE_TREE, 1.0),
        (COLLAPSE, 1.0),
    ];
    for (glyph, ppp) in cases {
        let share = partial_share(glyph, DEFAULT_FONT_SIZE, ppp);
        assert!(
            share < 0.25,
            "{glyph:?} at the default size on {ppp}x is {:.0}% blurry",
            100.0 * share
        );
    }
}

/// The baselines, in points from the top of the screen, of the rows of text that contain each of
/// `words`, from `markdown` drawn as a chat message.
fn chat_baselines(source: &str, words: &[&str]) -> Vec<f32> {
    fn walk(shape: &egui::Shape, rows: &mut Vec<(String, f32)>) {
        match shape {
            egui::Shape::Text(t) => {
                for placed in &t.galley.rows {
                    let text: String = placed.row.glyphs.iter().map(|g| g.chr).collect();
                    if let Some(glyph) = placed.row.glyphs.first() {
                        rows.push((text, t.pos.y + placed.pos.y + glyph.pos.y));
                    }
                }
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, rows)),
            _ => {}
        }
    }
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    ctx.set_pixels_per_point(2.0);
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(600.0, 400.0),
        )),
        ..Default::default()
    };
    let mut cache = egui_commonmark::CommonMarkCache::default();
    let mut out = ctx.run_ui(input, |ui| {
        crate::settings::theme::chat_text(ui);
        crate::chat::rich::markdown::markdown(ui, &mut cache, 1, source);
    });
    out.textures_delta.clear();
    let mut rows = Vec::new();
    out.shapes.iter().for_each(|c| walk(&c.shape, &mut rows));
    words
        .iter()
        .map(|word| {
            rows.iter()
                .find(|(text, _)| text.contains(word))
                .unwrap_or_else(|| panic!("{word:?} was not drawn: {rows:?}"))
                .1
        })
        .collect()
}

#[test]
fn inline_code_sits_on_the_baseline_of_chat_prose_in_paragraphs_lists_and_links() {
    // `egui_commonmark` aligns the spans of a paragraph by their bottoms, those of a list item
    // by their centers and a link by its top: equal ascents and rows in both fonts keep one
    // baseline whichever it uses.
    let cases = [
        ("update `CHANGELOG.md`, commit", ["update", "CHANGELOG"]),
        (
            "- buttons (`Zoom`, `Show source`, etc.)",
            ["buttons", "Zoom"],
        ),
        (
            "1. open [the notes](https://example.com) and `Zoom`",
            ["open", "Zoom"],
        ),
        (
            "see [`CHANGELOG.md`](https://example.com) now",
            ["see", "CHANGELOG"],
        ),
    ];
    for (source, words) in cases {
        let y = chat_baselines(source, &words);
        assert!(
            (y[0] - y[1]).abs() <= 0.6,
            "{source:?}: {:?} on a baseline at {} pt, {:?} at {} pt",
            words[0],
            y[0],
            words[1],
            y[1]
        );
    }
}

#[test]
fn remote_block_sets_the_relay_port_and_mapping() {
    let d = Config::default();
    assert_eq!((d.remote_udp_port, d.remote_port_mapping), (0, true));
    let c = Config::parse(r#"{"remote":{"udp_port":47832,"port_mapping":false}}"#).unwrap();
    assert_eq!((c.remote_udp_port, c.remote_port_mapping), (47832, false));
    assert_eq!(
        Config::parse(r#"{"remote":{"udp_port":0}}"#)
            .unwrap()
            .remote_udp_port,
        0
    );
    for bad in [
        r#"{"remote":{"udp_port":80}}"#,
        r#"{"remote":{"udp_port":70000}}"#,
        r#"{"remote":{"udp_port":"47832"}}"#,
        r#"{"remote":{"port_mapping":"yes"}}"#,
        r#"{"remote":true}"#,
    ] {
        assert!(Config::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn remote_worker_defaults_on_and_can_be_moved_or_turned_off() {
    assert_eq!(
        Config::default().remote_worker_url.as_deref(),
        Some(xade_remote::worker::DEFAULT_URL)
    );
    let moved = Config::parse(r#"{"remote":{"worker_url":"http://127.0.0.1:8787/"}}"#).unwrap();
    assert_eq!(
        moved.remote_worker_url.as_deref(),
        Some("http://127.0.0.1:8787")
    );
    let off = Config::parse(r#"{"remote":{"worker_url":""}}"#).unwrap();
    assert_eq!(off.remote_worker_url, None);
    for bad in [
        r#"{"remote":{"worker_url":"ftp://x"}}"#,
        r#"{"remote":{"worker_url":false}}"#,
    ] {
        assert!(Config::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn remote_udp_port_is_saved_into_the_remote_block() {
    // No block yet: added, and the file still parses to the port.
    let added = file::with_remote_udp_port("{\n  \"show_fps\": true\n}", 47832).unwrap();
    let c = Config::parse(&added).unwrap();
    assert_eq!((c.remote_udp_port, c.show_fps), (47832, true));
    // An existing block keeps its other keys; the old port is replaced, not duplicated.
    let text = "{\n  \"remote\": {\n    \"port_mapping\": false,\n    \"udp_port\": 0\n  },\n  \"show_fps\": true\n}";
    let saved = file::with_remote_udp_port(text, 50123).unwrap();
    let c = Config::parse(&saved).unwrap();
    assert_eq!((c.remote_udp_port, c.remote_port_mapping), (50123, false));
    assert_eq!(saved.matches("udp_port").count(), 1);
    // The defaults file takes it too.
    let c =
        Config::parse(&file::with_remote_udp_port(&file::defaults_json(), 47832).unwrap()).unwrap();
    assert_eq!(c.remote_udp_port, 47832);
}

#[test]
fn voice_block_sets_the_binary_model_and_language() {
    let d = Config::default();
    assert_eq!(
        (
            d.voice_cli_path.as_deref(),
            d.voice_model.as_str(),
            d.voice_language.as_str()
        ),
        (None, "small-q5_1", "auto")
    );
    let c = Config::parse(
        r#"{"voice":{"cli_path":" /opt/whisper/whisper-cli ","model":"large-v3-turbo-q5_0","language":"es"}}"#,
    )
    .unwrap();
    assert_eq!(
        c.voice_cli_path.as_deref(),
        Some("/opt/whisper/whisper-cli")
    );
    assert_eq!(
        (c.voice_model.as_str(), c.voice_language.as_str()),
        ("large-v3-turbo-q5_0", "es")
    );
    // A key left out, `null`, or the whole block missing keeps the defaults; a blank path is none.
    for text in [
        "{}",
        r#"{"voice":null}"#,
        r#"{"voice":{}}"#,
        r#"{"voice":{"cli_path":null,"model":null,"language":null}}"#,
        r#"{"voice":{"cli_path":""}}"#,
    ] {
        assert_eq!(Config::parse(text).unwrap(), Config::default(), "{text}");
    }
    let own = Config::parse(r#"{"voice":{"model":"~/models/ggml-medium.bin"}}"#).unwrap();
    assert_eq!(own.voice_model, "~/models/ggml-medium.bin");
    for bad in [
        r#"{"voice":true}"#,
        r#"{"voice":{"cli_path":3}}"#,
        r#"{"voice":{"model":""}}"#,
        r#"{"voice":{"model":false}}"#,
        r#"{"voice":{"language":"english"}}"#,
        r#"{"voice":{"language":"-m"}}"#,
        r#"{"voice":{"language":"EN"}}"#,
        r#"{"voice":{"language":""}}"#,
    ] {
        assert!(Config::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn voice_keys_are_saved_into_the_voice_block() {
    let text = file::with_voice_key(&file::defaults_json(), "language", Some("es")).unwrap();
    let text = file::with_voice_key(&text, "model", Some("medium-q5_0")).unwrap();
    let text = file::with_voice_key(&text, "cli_path", Some("/opt/whisper-cli")).unwrap();
    let c = Config::parse(&text).unwrap();
    assert_eq!(
        (
            c.voice_cli_path.as_deref(),
            c.voice_model.as_str(),
            c.voice_language.as_str()
        ),
        (Some("/opt/whisper-cli"), "medium-q5_0", "es")
    );
    // `None` clears the path; a file with no `voice` block gets one; the rest is kept.
    let cleared = file::with_voice_key(&text, "cli_path", None).unwrap();
    assert_eq!(Config::parse(&cleared).unwrap().voice_cli_path, None);
    let added = file::with_voice_key(r#"{"font_size":15}"#, "language", Some("pl")).unwrap();
    let c = Config::parse(&added).unwrap();
    assert_eq!(c.voice_language, "pl");
    assert_eq!(c.font_size, 15.0);
}

/// A config with every managed field away from its default.
fn changed_config() -> Config {
    let mut shortcuts = serde_json::Map::new();
    shortcuts.insert("new_session".into(), Value::from("cmd+alt+n"));
    let mut theme = Palette::default();
    theme.set_color("accent", egui::Color32::from_rgb(1, 2, 3));
    let mut light = Palette::preset(Mode::Light);
    light.background_image = Some("~/sea.jpg".into());
    light.set_color(
        "bg_app",
        egui::Color32::from_rgba_unmultiplied(9, 8, 7, 100),
    );
    Config {
        font_family: Some("Menlo".into()),
        code_font_family: "Courier".into(),
        font_size: 14.3,
        send_while_running: SendMode::Steer,
        team_send_while_running: SendMode::Steer,
        send_on_enter: false,
        show_fps: true,
        finish_sound: Sound::Marimba,
        attention_sound: Sound::System("Glass".into()),
        show_whitespace: false,
        word_wrap: false,
        insert_spaces: false,
        tab_size: 4,
        format_markdown_on_save: false,
        input_break_all: false,
        restore_windows: false,
        terminal_shell: Some(PathBuf::from("/bin/zsh")),
        terminal_transparency: 15,
        shared_memory: false,
        checks_by_default: false,
        animations_3d: false,
        local_ai_disabled_tools: vec!["web".into(), "skill*".into()],
        fork_handoff_prompt: PathBuf::from("a.md"),
        fork_resume_prompt: PathBuf::from("/abs/b.md"),
        diff_review_prompt: PathBuf::from("c.md"),
        max_broadcast_hops: Some(7),
        remote_udp_port: 47832,
        remote_port_mapping: false,
        remote_worker_url: None,
        voice_cli_path: Some("/usr/bin/whisper-cli".into()),
        voice_model: "base".into(),
        voice_language: "es".into(),
        shortcuts: Arc::new(Keymap::parse(&shortcuts).unwrap()),
        language: Some(Locale::Pl),
        theme_mode: Mode::Light,
        theme,
        theme_light: light,
        theme_abyss: Palette {
            background_image: None,
            ..Palette::preset(Mode::Abyss)
        },
        theme_sunset: Palette {
            background_image: None,
            ..Palette::preset(Mode::Sunset)
        },
        theme_blood: Palette {
            background_image: None,
            ..Palette::preset(Mode::Blood)
        },
        theme_circuit: Palette {
            background_image: None,
            message_containers: false,
            ..Palette::preset(Mode::Circuit)
        },
        theme_custom: Palette {
            background_image: Some("backgrounds/a.svg".into()),
            effect: Some("builtin:embers".into()),
            message_containers: false,
            ..Palette::preset(Mode::Light)
        },
    }
}

#[test]
fn saving_a_config_reads_back_the_same_for_every_field() {
    let cfg = changed_config();
    for base in ["{}", &file::defaults_json()] {
        let text = file::with_config(base, &cfg).unwrap();
        assert_eq!(Config::parse(&text).unwrap(), cfg);
    }
    let text = file::with_config("{}", &Config::default()).unwrap();
    assert_eq!(Config::parse(&text).unwrap(), Config::default());
    assert!(text.contains("\"font_size\": 13.5"));
    // The widened f32 digits never reach the file.
    assert!(file::with_config("{}", &cfg)
        .unwrap()
        .contains("\"font_size\": 14.3,"));
}

#[test]
fn saving_a_config_keeps_unknown_keys_and_the_files_order() {
    let existing = r##"{
  "zzz": {"keep": [1, 2]},
  "word_wrap": true,
  "font_size": 20,
  "remote": {"udp_port": 5000, "future": "x"},
  "theme": {"bg_app": "#000000", "extra": "y"}
}"##;
    let cfg = Config {
        word_wrap: false,
        ..Config::default()
    };
    let text = file::with_config(existing, &cfg).unwrap();
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["zzz"]["keep"], serde_json::json!([1, 2]));
    assert_eq!(value["remote"]["future"], "x");
    assert_eq!(value["theme"]["extra"], "y");
    assert_eq!(value["word_wrap"], false);
    assert_eq!(value["font_size"], 13.5);
    assert_eq!(value["remote"]["udp_port"], 0);
    assert_eq!(value["theme"]["bg_app"], "#0c0d0f");
    assert!(text.find("\"zzz\"").unwrap() < text.find("\"word_wrap\"").unwrap());
    assert!(text.find("\"word_wrap\"").unwrap() < text.find("\"font_size\"").unwrap());
    assert_eq!(Config::parse(&text).unwrap(), cfg);
}

#[test]
fn saving_a_config_never_overwrites_a_file_that_is_not_an_object() {
    assert!(file::with_config("not json", &Config::default()).is_err());
    assert!(file::with_config("[1]", &Config::default()).is_err());
}

#[test]
fn save_config_writes_the_file_and_creates_a_missing_one() {
    let dir = std::env::temp_dir().join(format!("xade-save-config-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    let cfg = changed_config();
    save_config(&path, &cfg).unwrap();
    assert_eq!(load(&path), (cfg.clone(), None));
    let again = Config {
        show_fps: false,
        ..cfg
    };
    save_config(&path, &again).unwrap();
    assert_eq!(load(&path), (again, None));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn palette_helpers_name_every_color() {
    let mut p = Palette::default();
    assert_eq!(
        p.entries().len(),
        Palette::default_entries(Mode::Dark).len()
    );
    assert_eq!(p.entries(), Palette::default_entries(Mode::Dark));
    let c = egui::Color32::from_rgb(10, 20, 30);
    assert!(p.set_color("border", c));
    assert_eq!(p.color("border"), Some(c));
    assert!(!p.set_color("nope", c));
    assert_eq!(p.color("nope"), None);
}
