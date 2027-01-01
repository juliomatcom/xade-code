//! Unit tests of the Settings window's draft and search.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::items::{self, COLOR_GROUPS};
use super::*;
use crate::settings::config::{self, SendMode};
use crate::settings::theme::Palette;
use crate::ui::icons;

#[test]
fn every_color_is_in_exactly_one_group() {
    let listed: Vec<&str> = COLOR_GROUPS
        .iter()
        .flat_map(|(_, keys)| keys.iter().copied())
        .collect();
    let mut all: Vec<&str> = Palette::default_entries(Mode::Dark)
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert_eq!(
        listed.len(),
        all.len(),
        "a color is missing or listed twice"
    );
    let mut listed = listed;
    listed.sort_unstable();
    all.sort_unstable();
    assert_eq!(listed, all);
}

#[test]
fn every_managed_key_has_a_row_a_color_or_a_shortcut() {
    let rows: Vec<&str> = Setting::ALL.iter().map(|s| s.key()).collect();
    for (key, value) in config::config_json(&Config::default()) {
        match value {
            serde_json::Value::Object(block) if key.starts_with("theme") => {
                // Every color, plus the background picture, the effect, the containers and the glow.
                assert_eq!(block.len(), Palette::default_entries(Mode::Dark).len() + 4);
            }
            serde_json::Value::Object(block) if key == "shortcuts" => {
                assert_eq!(block.len(), keymap::default_shortcuts().len());
            }
            serde_json::Value::Object(block) => {
                for inner in block.keys() {
                    assert!(
                        rows.contains(&format!("{key}.{inner}").as_str()),
                        "{key}.{inner}"
                    );
                }
            }
            _ => assert!(rows.contains(&key.as_str()), "{key}"),
        }
    }
}

#[test]
fn the_settings_window_detects_unsaved_edits() {
    let mut state = State::from_config(&Config::default());
    assert!(!state.has_unsaved_changes());
    *state.draft_mut().text_mut("editor.tab_size") = "4".into();
    assert!(state.has_unsaved_changes());
    *state.draft_mut().text_mut("editor.tab_size") = "2".into();
    assert!(!state.has_unsaved_changes());
    state.draft_mut().cfg.show_fps = true;
    assert!(state.has_unsaved_changes());
}

#[test]
fn the_default_draft_is_valid_and_builds_the_default_config() {
    let mut draft = Draft::from_config(&Config::default());
    draft.recheck();
    assert!(draft.is_valid());
    assert_eq!(draft.build().unwrap(), Config::default());
}

#[test]
fn a_draft_of_any_config_builds_that_config() {
    let cfg = Config::parse(
        r##"{"font_size": 15.5, "send_while_running": "steer",
        "team_send_while_running": "steer",
        "terminal_shell": "/bin/zsh", "remote": {"worker_url": ""},
        "voice": {"cli_path": "/x/whisper-cli", "language": "es"},
        "theme_light": {"accent": "#010203"}, "shortcuts": {"new_session": "cmd+alt+n"}}"##,
    )
    .unwrap();
    let mut draft = Draft::from_config(&cfg);
    assert_eq!(draft.build().unwrap(), cfg);
}

#[test]
fn reset_puts_a_setting_back_and_the_changed_mark_follows() {
    let defaults = Draft::from_config(&Config::default());
    let mut draft = Draft::from_config(&Config::default());
    for s in Setting::ALL {
        assert!(draft.same(s, &defaults), "{s:?} starts at its default");
    }
    draft.cfg.send_while_running = SendMode::Steer;
    draft.cfg.local_ai_disabled_tools.push("x".into());
    *draft.text_mut("editor.tab_size") = "8".into();
    draft.cfg.checks_by_default = false;
    draft.cfg.shell_proxy_enabled = false;
    for s in [
        Setting::SendWhileRunning,
        Setting::DisabledTools,
        Setting::TabSize,
        Setting::ChecksByDefault,
        Setting::ShellProxyEnabled,
    ] {
        assert!(!draft.same(s, &defaults), "{s:?} changed");
        draft.reset(s, &defaults);
        assert!(draft.same(s, &defaults), "{s:?} reset");
    }
    assert_eq!(draft.build().unwrap(), Config::default());
}

#[test]
fn colors_and_shortcuts_reset_one_at_a_time_or_a_whole_preset() {
    let defaults = Draft::from_config(&Config::default());
    let mut draft = Draft::from_config(&Config::default());
    draft.set_color(Mode::Light, "accent", egui::Color32::RED);
    draft.set_color(Mode::Light, "text", egui::Color32::RED);
    *draft.text_mut("shortcuts.new_file") = "cmd+alt+f".into();
    assert!(!draft.color_same(Mode::Light, "accent", &defaults));
    assert!(draft.color_same(Mode::Dark, "accent", &defaults));
    assert!(!draft.shortcut_same("new_file", &defaults));
    draft.reset_color(Mode::Light, "accent", &defaults);
    assert!(draft.color_same(Mode::Light, "accent", &defaults));
    assert!(!draft.color_same(Mode::Light, "text", &defaults));
    *draft.text_mut("theme_light.background_image") = "~/sea.jpg".into();
    draft.reset_colors(Mode::Light, &defaults);
    assert_eq!(draft.text("theme_light.background_image"), "");
    assert!(draft.color_same(Mode::Light, "text", &defaults));
    draft.reset_shortcut("new_file", &defaults);
    assert!(draft.shortcut_same("new_file", &defaults));
}

#[test]
fn team_send_while_running_draft_round_trips_and_resets() {
    let defaults = Draft::from_config(&Config::default());
    let mut draft = Draft::from_config(&Config::default());
    draft.cfg.team_send_while_running = SendMode::Steer;
    assert!(!draft.same(Setting::TeamSendWhileRunning, &defaults));
    assert_eq!(
        draft.build().unwrap().team_send_while_running,
        SendMode::Steer
    );
    draft.reset(Setting::TeamSendWhileRunning, &defaults);
    assert!(draft.same(Setting::TeamSendWhileRunning, &defaults));
    assert_eq!(draft.build().unwrap(), Config::default());
}

#[test]
fn a_blank_shortcut_leaves_the_default_and_a_blank_font_is_the_default_font() {
    let mut draft = Draft::from_config(&Config::default());
    *draft.text_mut("shortcuts.new_file") = String::new();
    *draft.text_mut("font_family") = "  ".into();
    let cfg = draft.build().unwrap();
    assert_eq!(cfg, Config::default());
}

#[test]
fn numbers_and_text_fields_report_what_settings_json_would() {
    let mut draft = Draft::from_config(&Config::default());
    for (id, bad) in [
        ("editor.tab_size", "9"),
        ("editor.tab_size", "two"),
        ("remote.udp_port", "80"),
        ("remote.udp_port", "70000"),
        ("max_broadcast_hops", "0"),
        ("max_broadcast_hops", "1001"),
        ("voice.language", "English"),
        ("voice.model", ""),
        ("fork_handoff_prompt", ""),
    ] {
        *draft.text_mut(id) = bad.into();
        draft.recheck();
        assert!(draft.error(id).is_some(), "{id}={bad:?}");
        assert!(draft.build().is_err());
        *draft.text_mut(id) = Draft::from_config(&Config::default()).text(id).into();
        draft.recheck();
        assert!(draft.error(id).is_none(), "{id} fixed");
    }
    for (id, good) in [
        ("max_broadcast_hops", "5"),
        ("editor.tab_size", "8"),
        ("remote.udp_port", "0"),
        ("remote.udp_port", "47832"),
        ("voice.language", "pt"),
        ("remote.worker_url", "https://example.com/answer"),
    ] {
        *draft.text_mut(id) = good.into();
        draft.recheck();
        assert!(draft.error(id).is_none(), "{id}={good:?}");
    }
}

#[test]
fn blank_broadcast_hops_turns_the_limit_off_and_a_number_sets_it() {
    let mut draft = Draft::from_config(&Config {
        max_broadcast_hops: Some(5),
        ..Config::default()
    });
    assert_eq!(draft.text("max_broadcast_hops"), "5");
    assert_eq!(draft.build().unwrap().max_broadcast_hops, Some(5));
    *draft.text_mut("max_broadcast_hops") = String::new();
    assert_eq!(draft.build().unwrap().max_broadcast_hops, None);
    *draft.text_mut("max_broadcast_hops") = "   ".into();
    assert_eq!(draft.build().unwrap().max_broadcast_hops, None);
    *draft.text_mut("max_broadcast_hops") = "5".into();
    assert_eq!(draft.build().unwrap().max_broadcast_hops, Some(5));
}

#[test]
fn search_matches_titles_descriptions_and_keys_in_any_case() {
    let q = |s: &str| s.trim().to_lowercase();
    assert!(items::setting_matches(Setting::TabSize, &q("tab size")));
    assert!(items::setting_matches(
        Setting::TabSize,
        &q("editor.tab_size")
    ));
    assert!(items::setting_matches(
        Setting::TabSize,
        &q("SPACES Tab inserts")
    ));
    assert!(!items::setting_matches(Setting::TabSize, &q("remote")));
    assert!(items::setting_matches(Setting::UdpPort, &q("router")));
    assert!(items::color_matches("accent", &q("brand")));
    assert!(items::color_matches("bg_app", &q("bg_app")));
    assert!(items::color_matches("chart_blue", &q("Chart blue")));
    let mut state = State::from_config(&Config::default());
    state.set_search("  Shell ");
    assert_eq!(state.query(), "shell");
    let hits: Vec<Setting> = Setting::ALL
        .into_iter()
        .filter(|s| items::setting_matches(*s, &state.query()))
        .collect();
    assert!(hits.contains(&Setting::TerminalShell));
    assert!(!hits.contains(&Setting::WordWrap));
}

#[test]
fn the_shortcuts_tab_lists_every_configurable_visible_binding() {
    let state = State::from_config(&Config::default());
    assert!(state.shortcuts.iter().any(|r| r.name == "new_session"));
    assert!(state.shortcuts.iter().all(|r| r.name != "focus_window_2"));
    let names: Vec<&str> = state.shortcuts.iter().map(|r| r.name).collect();
    let mut unique = names.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(names.len(), unique.len());
}

#[test]
fn a_tab_with_an_invalid_value_is_marked() {
    let mut state = State::from_config(&Config::default());
    *state.draft.text_mut("remote.udp_port") = "5".into();
    *state.draft.text_mut("theme_light.accent") = "x".into();
    state.draft.recheck();
    assert!(state.tab_has_error(Tab::Remote));
    assert!(state.tab_has_error(Tab::Colors));
    assert!(!state.tab_has_error(Tab::General));
    assert!(state.build().is_none());
}

/// An app for the window to be drawn over, one per test thread; only the Voice setup reads it.
struct Host {
    app: App,
    _rt: tokio::runtime::Runtime,
    dir: std::path::PathBuf,
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

thread_local! {
    static HOST: std::cell::RefCell<Option<Host>> = const { std::cell::RefCell::new(None) };
}

fn draw_over_app(state: &mut State, ctx: &egui::Context) -> Act {
    HOST.with(|host| {
        let mut host = host.borrow_mut();
        let host = host.get_or_insert_with(|| {
            let rt = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            let dir = std::env::temp_dir().join(format!("xade-settings-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let app = App::for_test(
                &egui::Context::default(),
                rt.handle().clone(),
                &dir.join("workspace.db"),
            );
            Host { app, _rt: rt, dir }
        });
        draw(&mut host.app, state, ctx)
    })
}

/// Every text the window paints in one frame: the string and where it starts.
fn painted_texts(screen: egui::Vec2, tab: Tab) -> Vec<(String, egui::Pos2)> {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let mut state = State::from_config(&Config::default());
    state.set_tab(tab);
    let mut out = Vec::new();
    for _ in 0..3 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen)),
            ..Default::default()
        };
        let mut full = ctx.run_pass(input, |ctx| {
            draw_over_app(&mut state, ctx);
        });
        full.textures_delta.clear();
        out.clear();
        fn walk(shape: &egui::epaint::Shape, out: &mut Vec<(String, egui::Pos2)>) {
            match shape {
                egui::epaint::Shape::Text(t) => {
                    out.push((t.galley.job.text.clone(), t.pos));
                }
                egui::epaint::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        full.shapes.iter().for_each(|c| walk(&c.shape, &mut out));
    }
    out
}

fn y_of(texts: &[(String, egui::Pos2)], text: &str) -> f32 {
    texts
        .iter()
        .find(|(t, _)| t == text)
        .unwrap_or_else(|| panic!("{text:?} is painted"))
        .1
        .y
}

#[test]
fn the_rail_and_the_rows_stack_vertically_inside_the_screen() {
    for screen in [egui::vec2(1280.0, 800.0), egui::vec2(800.0, 600.0)] {
        let texts = painted_texts(screen, Tab::General);
        let t = &crate::i18n::t().settings;
        let rail = [Tab::General, Tab::Appearance, Tab::Colors]
            .map(|tab| icons::with(tab.icon(), tab.label()));
        let ys: Vec<f32> = rail.iter().map(|l| y_of(&texts, l)).collect();
        assert!(
            ys.windows(2).all(|w| w[0] < w[1]),
            "rail {ys:?} at {screen:?}"
        );
        let rows = [t.sm_language, t.sm_restore_windows, t.sm_terminal_shell];
        let ys: Vec<f32> = rows.iter().map(|l| y_of(&texts, l)).collect();
        assert!(
            ys.windows(2).all(|w| w[0] < w[1]),
            "rows {ys:?} at {screen:?}"
        );
        // The rows sit right of the rail, and nothing starts off the screen.
        let rail_x = texts.iter().find(|(s, _)| *s == rail[0]).unwrap().1.x;
        let row_x = texts.iter().find(|(s, _)| s == t.sm_language).unwrap().1.x;
        assert!(row_x > rail_x + RAIL_WIDTH - 20.0, "{row_x} vs {rail_x}");
        for (text, pos) in &texts {
            assert!(
                pos.x >= 0.0 && pos.x < screen.x,
                "{text:?} starts at x={} of {}",
                pos.x,
                screen.x
            );
        }
    }
}

#[test]
fn every_tab_paints_inside_the_screen_and_stacks_its_rows() {
    let screen = egui::vec2(1280.0, 800.0);
    for tab in Tab::ALL {
        let texts = painted_texts(screen, tab);
        assert!(texts.len() > 10, "{tab:?} paints its rows");
        assert!(
            texts.iter().all(|(_, p)| p.x >= 0.0 && p.x < screen.x),
            "{tab:?}"
        );
    }
}

#[test]
fn the_terminal_shell_row_says_which_shell_is_in_use() {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let mut state = State::from_config(&Config::default());
    state.default_shell = "/usr/bin/fish".into();
    state.set_tab(Tab::General);
    let using = crate::i18n::t().settings.sm_terminal_shell_using;
    let painted = |state: &mut State, ctx: &egui::Context| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            ..Default::default()
        };
        let mut full = ctx.run_pass(input, |ctx| {
            draw_over_app(state, ctx);
        });
        full.textures_delta.clear();
        let mut texts = Vec::new();
        fn walk(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(t) => out.push(t.galley.job.text.clone()),
                egui::epaint::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        full.shapes.iter().for_each(|c| walk(&c.shape, &mut texts));
        texts
    };
    for _ in 0..2 {
        painted(&mut state, &ctx);
    }
    let texts = painted(&mut state, &ctx);
    assert!(texts.contains(&using("/usr/bin/fish")), "{texts:?}");
    // A typed shell replaces it.
    *state.draft.text_mut("terminal_shell") = "/opt/bin/nu".into();
    painted(&mut state, &ctx);
    let texts = painted(&mut state, &ctx);
    assert!(texts.contains(&using("/opt/bin/nu")), "{texts:?}");
    assert!(!texts.contains(&using("/usr/bin/fish")));
}

#[test]
fn the_default_shell_resolves_to_a_program_and_a_given_one_to_itself() {
    use crate::workspace::terminal::pty::resolved_shell;
    assert!(!resolved_shell(None).is_empty());
    assert_eq!(
        resolved_shell(Some(std::path::Path::new("/opt/bin/nu"))),
        "/opt/bin/nu"
    );
}

/// Runs `frames` frames of the window in `ctx`, `events` in the first; the text shapes of the
/// last one with the space each takes.
fn frames(
    state: &mut State,
    ctx: &egui::Context,
    screen: egui::Vec2,
    frames: usize,
    mut events: Vec<egui::Event>,
) -> Vec<(String, egui::Rect)> {
    let mut texts = Vec::new();
    for _ in 0..frames {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen)),
            events: std::mem::take(&mut events),
            ..Default::default()
        };
        let mut full = ctx.run_pass(input, |ctx| {
            draw_over_app(state, ctx);
        });
        full.textures_delta.clear();
        texts.clear();
        fn walk(shape: &egui::epaint::Shape, out: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::epaint::Shape::Text(t) => {
                    let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                    out.push((t.galley.job.text.clone(), rect));
                }
                egui::epaint::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        full.shapes.iter().for_each(|c| walk(&c.shape, &mut texts));
    }
    texts
}

#[test]
fn the_search_keeps_its_focus_while_typing_and_shows_its_cross() {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let screen = egui::vec2(1280.0, 800.0);
    let mut state = State::from_config(&Config::default());
    let search = egui::Id::unique("settings_search");
    frames(&mut state, &ctx, screen, 3, vec![]);
    assert!(ctx.memory(|m| m.has_focus(search)), "focused as it opens");
    // The first letter makes the clear button appear; the focus stays.
    for letter in ["t", "a", "b"] {
        frames(
            &mut state,
            &ctx,
            screen,
            2,
            vec![egui::Event::Text(letter.into())],
        );
        assert!(ctx.memory(|m| m.has_focus(search)), "after {letter:?}");
    }
    assert_eq!(state.search, "tab");
    // One cross belongs to the search and one to the window's Close button.
    let texts = frames(&mut state, &ctx, screen, 2, vec![]);
    let crosses = texts.iter().filter(|(t, _)| t == icons::CLOSE).count();
    assert_eq!(crosses, 2, "{texts:?}");
}

#[test]
fn the_disabled_tool_chips_stay_whole_inside_the_pane() {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    for screen in [egui::vec2(1280.0, 800.0), egui::vec2(800.0, 600.0)] {
        let mut state = State::from_config(&Config::default());
        state.set_tab(Tab::LocalAi);
        let texts = frames(&mut state, &ctx, screen, 3, vec![]);
        let chips: Vec<&(String, egui::Rect)> = texts
            .iter()
            .filter(|(t, _)| t.ends_with(icons::CLOSE) && t.len() > icons::CLOSE.len())
            .collect();
        assert_eq!(
            chips.len(),
            Config::default().local_ai_disabled_tools.len(),
            "{texts:?}"
        );
        for (text, rect) in chips {
            assert!(
                rect.width() > rect.height() * 2.0,
                "{text:?} is squeezed: {rect:?}"
            );
            assert!(rect.right() <= screen.x, "{text:?} runs off: {rect:?}");
        }
    }
}

#[test]
fn every_category_has_its_own_glyph_in_the_rail() {
    let mut seen = std::collections::HashSet::new();
    for tab in Tab::ALL {
        assert!(!tab.icon().is_empty(), "{tab:?}");
        assert!(seen.insert(tab.icon()), "{tab:?} shares its glyph");
    }
    let texts = painted_texts(egui::vec2(1280.0, 800.0), Tab::General);
    for tab in Tab::ALL {
        let shown = icons::with(tab.icon(), tab.label());
        assert!(
            texts.iter().any(|(s, _)| *s == shown),
            "{tab:?} in the rail"
        );
    }
}

#[test]
fn the_voice_category_shows_the_setup_and_the_whisper_program_row() {
    let v = &crate::i18n::t().voice;
    let t = &crate::i18n::t().settings;
    let texts = painted_texts(egui::vec2(1280.0, 800.0), Tab::Voice);
    for want in [
        v.engine_title,
        v.models_title,
        v.language_title,
        t.sm_voice_cli_path,
    ] {
        assert!(texts.iter().any(|(s, _)| s == want), "{want:?}");
    }
    assert!(
        !texts.iter().any(|(s, _)| s == t.sm_voice_model),
        "the model is picked in the setup, not in a row of its own"
    );
}

#[test]
fn the_voice_setup_stands_in_for_the_model_and_language_rows_when_searching() {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let v = &crate::i18n::t().voice;
    for query in ["whisper", "voice.model", "language"] {
        let mut state = State::from_config(&Config::default());
        state.set_search(query);
        let texts = frames(&mut state, &ctx, egui::vec2(1280.0, 800.0), 3, vec![]);
        let shown = |want: &str| texts.iter().any(|(s, _)| s == want);
        assert!(shown(v.engine_title), "{query}");
    }
}

#[test]
fn no_vessel_gpu_shows_the_toggle_off_and_disabled_and_keeps_the_saved_setting() {
    use egui_kittest::kittest::{NodeT as _, Queryable};
    crate::chat::vessel::set_gpu_available(false);
    let draft = Draft::from_config(&Config {
        animations_3d: true,
        ..Config::default()
    });
    let mut h = egui_kittest::Harness::builder()
        .with_context_setup(crate::settings::theme::apply)
        .build_ui_state(
            |ui, draft: &mut Draft| {
                rows::animations_3d_control(ui, &mut draft.cfg.animations_3d);
            },
            draft,
        );
    h.run_steps(1);
    let checkbox = h.get_by_role(egui::accesskit::Role::CheckBox);
    assert!(
        checkbox.accesskit_node().is_disabled(),
        "the toggle is disabled"
    );
    assert_eq!(
        checkbox.accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::False),
        "the toggle shows off while the saved value is true"
    );
    assert!(h.state().cfg.animations_3d, "saved value is untouched");
    h.state_mut().cfg.show_fps = true;
    assert!(
        h.state_mut().build().unwrap().animations_3d,
        "saving another setting keeps animations_3d true"
    );
    crate::chat::vessel::set_gpu_available(true);
}

#[test]
fn both_send_settings_are_side_by_side_under_one_heading() {
    let grouped: Vec<usize> = (0..Setting::ALL.len())
        .filter(|&i| Setting::ALL[i].group().is_some())
        .collect();
    assert_eq!(grouped.len(), 2);
    assert_eq!(grouped[0] + 1, grouped[1]);
    // The search finds both by the heading's words.
    for i in grouped {
        assert!(items::setting_matches(Setting::ALL[i], "while a turn runs"));
    }
}

#[test]
fn the_draft_follows_a_voice_choice_made_outside_it() {
    let mut draft = Draft::from_config(&Config::default());
    *draft.text_mut("voice.language") = "English".into();
    draft.recheck();
    assert!(draft.error("voice.language").is_some());
    draft.sync_voice("ggml-small.bin", "pt");
    draft.recheck();
    assert!(draft.error("voice.language").is_none());
    let cfg = draft.build().unwrap();
    assert_eq!(
        (cfg.voice_model.as_str(), cfg.voice_language.as_str()),
        ("ggml-small.bin", "pt")
    );
}
