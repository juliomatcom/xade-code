//! Configure with AI: `/config`, the floating panel, live preview, saving and screenshots.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use egui::accesskit::Role;
use egui::{Key, Modifiers};
use egui_kittest::kittest::{NodeT, Queryable};

use crate::fake_provider::{
    CONFIG_BACKGROUND_PROMPT, CONFIG_EFFECT_PROMPT, CONFIG_HOLD_PROMPT, CONFIG_LONG_ERROR_PROMPT,
    CONFIG_MATRIX_PROMPT, CONFIG_MIXED_PROMPT,
};
use crate::support::Xade;

fn ai() -> &'static xade::i18n::settings::Strings {
    &xade::i18n::EN.settings
}

fn open_config(x: &mut Xade, request: Option<&str>) {
    let command = match request {
        Some(request) => format!("/config {request}"),
        None => "/config".to_string(),
    };
    x.write(&command);
    x.press(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the Configure with AI panel", |ui| {
        ui.query_all_by_label(ai().ai_title).next().is_some()
    });
}

fn close_panel(x: &mut Xade) {
    x.ui.get_by_label(xade::i18n::EN.app.dialog_close).click();
    x.settle();
    x.wait_for("the panel to close", |ui| {
        ui.query_all_by_label(ai().ai_title).next().is_none()
    });
}

fn expand_changes(x: &mut Xade) {
    let node =
        x.ui.query_all_by_role(Role::Button)
            .find(|node| {
                node.accesskit_node()
                    .label()
                    .is_some_and(|label| label.contains(" change"))
            })
            .expect("a changes toggle");
    node.click();
    x.settle();
}

#[test]
fn config_slash_command_previews_live_and_saves_to_settings() {
    let mut x = Xade::start_with_settings([1280.0, 800.0], r#"{"font_size":13.5}"#);
    open_config(&mut x, Some("make the text larger"));
    x.wait_for("the model's settings reply", |ui| {
        ui.query_by_label("Made the text larger.").is_some()
    });
    assert_eq!(
        x.read_data("settings.json").as_deref(),
        Some(r#"{"font_size":13.5}"#),
        "live preview does not write settings.json"
    );
    x.ui.get_by_label(&(ai().ai_save_changes)(1)).click();
    x.settle();
    x.wait_for("Saved confirmation", |ui| {
        ui.query_by_label_contains(ai().ai_saved).is_some()
    });
    x.wait_until("settings.json to hold the new size", |x| {
        x.read_data("settings.json")
            .is_some_and(|text| text.contains("\"font_size\":16.0"))
    });
}

/// The panel has the session's model button: another provider's model and its thinking level are
/// picked in one popup, name what answers, and answer the next request.
#[test]
fn the_panel_picks_provider_model_and_level_in_one_popup() {
    let mut x = Xade::start_with_codex([1280.0, 900.0]);
    open_config(&mut x, None);
    // The session's own button is behind the panel.
    x.ui.get_all_by_role_and_label(Role::ComboBox, "Fake model")
        .last()
        .expect("the panel's model button")
        .click();
    x.settle();
    x.ui.get_by_role_and_label(Role::Button, "Fake Codex")
        .click();
    x.settle();
    x.ui.get_by_role_and_label(Role::Button, "Codex thinker")
        .click();
    x.settle();
    x.ui.get_by_role(Role::Slider).focus();
    x.settle();
    for _ in 0..4 {
        x.press(Modifiers::NONE, Key::ArrowRight);
    }
    x.press(Modifiers::NONE, Key::Escape);
    x.ui.get_by_role_and_label(Role::ComboBox, "Codex thinker \u{b7} X-High");
    assert!(
        x.ui.query_all_by_label(ai().ai_title).next().is_some(),
        "Esc closed the popup, not the panel"
    );

    x.ui.get_all_by_role(Role::MultilineTextInput)
        .last()
        .expect("the panel's message box")
        .click();
    x.settle();
    x.type_text("make the text larger");
    x.press(Modifiers::NONE, Key::Enter);
    x.wait_for("the model's settings reply", |ui| {
        ui.query_by_label("Made the text larger.").is_some()
    });
    let last = x.spawned_with_model.lock().unwrap().last().cloned();
    assert_eq!(
        last,
        Some(("codex-thinker".into(), xade_core::Effort::XHigh))
    );
}

#[test]
fn gear_right_click_opens_the_panel() {
    let mut x = Xade::start_with_settings([1280.0, 800.0], "{}");
    x.ui.get_by_label(xade::icons::SETTINGS).click_secondary();
    x.settle();
    x.ui.get_by_label_contains(xade::i18n::EN.windows.menu_configure_ai)
        .click();
    x.wait_for("the Configure with AI panel", |ui| {
        ui.query_all_by_label(ai().ai_title).next().is_some()
    });
}

#[test]
fn a_drawn_background_is_previewed_and_saved_as_a_file() {
    let mut x = Xade::start_with_settings([1280.0, 800.0], "{}");
    open_config(&mut x, Some(CONFIG_BACKGROUND_PROMPT));
    x.wait_for("the background reply", |ui| {
        ui.query_by_label("Drew a sunset.").is_some()
    });
    // The picture and the switch to the custom theme.
    let save = (ai().ai_save_changes)(2);
    // The reply shows before its turn ends, and Save stays disabled until then.
    x.wait_for("Save to be enabled", |ui| {
        ui.query_by_label(&save)
            .is_some_and(|n| !n.accesskit_node().is_disabled())
    });
    x.ui.get_by_label(&save).click();
    x.wait_until("settings.json to name the picture", |x| {
        x.read_data("settings.json")
            .is_some_and(|text| text.contains("\"background_image\": \"backgrounds/"))
    });
}

#[test]
fn an_effect_written_by_the_model_is_fixed_previewed_and_saved() {
    let mut x = Xade::start(&[("README.md", "hello")], [1400.0, 860.0]);
    open_config(&mut x, Some(CONFIG_EFFECT_PROMPT));
    x.wait_for("the reply after the retry", |ui| {
        ui.query_by_label("Honey drips now.").is_some()
    });
    x.ui.get_by_label(&(ai().ai_save_changes)(2)).click();
    x.wait_until("settings.json to name the effect", |x| {
        x.read_data("settings.json")
            .is_some_and(|text| text.contains("\"effect\": \"effects/"))
    });
}

/// Writes the background screenshots; run by hand like `ai_settings_screenshot`.
#[test]
#[ignore = "writes screenshots for a person to look at"]
fn background_screenshot() {
    let Some(dir) = std::env::var_os("XADE_SHOT_DIR").map(std::path::PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    for (name, theme) in [
        ("abyss", egui::Theme::Dark),
        ("blood", egui::Theme::Dark),
        ("circuit", egui::Theme::Dark),
        ("dark", egui::Theme::Dark),
        ("light", egui::Theme::Light),
        ("sunset", egui::Theme::Light),
    ] {
        let mut x = Xade::start_prepared_rendered_with_settings(
            &[("README.md", "hello")],
            [1400.0, 860.0],
            theme,
            &format!(r#"{{"theme_mode":"{name}"}}"#),
            |_| {},
        );
        // Abyss, Sunset, Blood and Circuit ship with a picture.
        if name == "dark" {
            open_config(&mut x, Some(CONFIG_BACKGROUND_PROMPT));
            x.wait_for("the background reply", |ui| {
                ui.query_by_label("Drew a sunset.").is_some()
            });
            x.ui.get_by_label(&(ai().ai_save_changes)(2)).click();
            x.wait_for("Saved confirmation", |ui| {
                ui.query_by_label_contains(ai().ai_saved).is_some()
            });
            close_panel(&mut x);
        }
        // Decoding runs on another thread, slowly in a debug build.
        for _ in 0..60 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            x.ui.step();
        }
        shot(&mut x, &dir.join(format!("background_{name}_1_empty.png")));
        x.write(
            "The retry queue:\n\n- waits `200 ms`, then doubles\n- gives up after **5** tries\n\n```rust\nfn delay(attempt: u32) -> u64 {\n    200 * 2u64.pow(attempt)\n}\n```\n\n| Try | Delay |\n|---|---|\n| 1 | 200 ms |\n| 2 | 400 ms |\n| 3 | 800 ms |",
        );
        x.press(Modifiers::COMMAND, Key::Enter);
        x.settle();
        for _ in 0..10 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            x.ui.step();
        }
        shot(&mut x, &dir.join(format!("background_{name}_2_chat.png")));
        x.press(Modifiers::COMMAND, Key::B);
        x.settle();
        shot(&mut x, &dir.join(format!("background_{name}_3_rail.png")));
        x.press(Modifiers::COMMAND, Key::B);
        x.settle();
        // Several windows and Home: one picture runs through them all.
        let w = &xade::i18n::EN.windows;
        x.ui.get_by_label(w.top_multi).click();
        x.wait_for("the New Multi-Session modal", |ui| {
            ui.query_by_label(w.mm_start).is_some()
        });
        x.ui.get_by_label(w.mm_start).click();
        x.wait_for("the Multi-Session window", |ui| {
            ui.query_by_label(w.multi_tab_team).is_some()
        });
        x.write_where(w.multi_tab_team, "-model-1: TRIGGER_BROADCAST");
        x.press(Modifiers::COMMAND, Key::Enter);
        x.wait_for("the team's replies", |ui| {
            ui.query_by_label_contains("Received team broadcast!")
                .is_some()
        });
        x.open_files();
        x.open_in_new_window("README.md");
        shot(&mut x, &dir.join(format!("background_{name}_4_multi.png")));
        x.press(Modifiers::COMMAND | Modifiers::SHIFT, Key::T);
        for _ in 0..15 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            x.ui.step();
        }
        shot(
            &mut x,
            &dir.join(format!("background_{name}_6_terminal.png")),
        );
        let home = xade::icons::with(xade::icons::HOME, w.top_home);
        x.ui.get_by_label(&home).click();
        x.settle();
        shot(&mut x, &dir.join(format!("background_{name}_5_home.png")));
    }
}

fn shot(x: &mut Xade, path: &Path) {
    x.ui.remove_cursor();
    for _ in 0..3 {
        x.ui.step();
    }
    let image = x.ui.render().expect("render the window");
    image.save(path).unwrap();
}

/// Writes the Configure with AI screenshots in dark and light themes; run by hand:
/// `XADE_SHOT_DIR=/tmp/shots cargo test -p xade --test e2e --locked -- --ignored ai_settings_screenshot`
#[test]
#[ignore = "writes screenshots for a person to look at"]
fn ai_settings_screenshot() {
    let Some(dir) = std::env::var_os("XADE_SHOT_DIR").map(std::path::PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    for (name, theme, settings) in [
        ("dark", egui::Theme::Dark, r#"{"theme_mode":"dark"}"#),
        ("light", egui::Theme::Light, r#"{"theme_mode":"light"}"#),
    ] {
        let mut x = Xade::start_prepared_rendered_with_settings(
            &[("README.md", "hello")],
            [1400.0, 860.0],
            theme,
            settings,
            |_| {},
        );

        open_config(&mut x, None);
        x.settle();
        shot(&mut x, &dir.join(format!("ai_settings_{name}_1_empty.png")));

        close_panel(&mut x);
        open_config(&mut x, Some(CONFIG_HOLD_PROMPT));
        x.wait_for("the running request", |ui| {
            ui.query_by_label(ai().ai_working).is_some()
        });
        shot(
            &mut x,
            &dir.join(format!("ai_settings_{name}_2_running.png")),
        );
        x.advance();
        x.wait_for("the held reply", |ui| {
            ui.query_by_label("Made the text larger.").is_some()
        });

        close_panel(&mut x);
        open_config(&mut x, Some(CONFIG_MATRIX_PROMPT));
        x.wait_for("the matrix reply", |ui| {
            ui.query_by_label("Applied a green-on-black Matrix theme.")
                .is_some()
        });
        expand_changes(&mut x);
        shot(
            &mut x,
            &dir.join(format!("ai_settings_{name}_3_matrix.png")),
        );

        close_panel(&mut x);
        open_config(&mut x, Some(CONFIG_MIXED_PROMPT));
        x.wait_for("the mixed reply", |ui| {
            ui.query_by_label_contains("applies on Save").is_some()
        });
        expand_changes(&mut x);
        shot(&mut x, &dir.join(format!("ai_settings_{name}_4_mixed.png")));

        close_panel(&mut x);
        open_config(&mut x, Some(CONFIG_LONG_ERROR_PROMPT));
        x.wait_for("the contrast error", |ui| {
            ui.query_by_label_contains(ai().ai_error_contrast).is_some()
        });
        shot(&mut x, &dir.join(format!("ai_settings_{name}_5_error.png")));

        close_panel(&mut x);
        open_config(&mut x, Some("make the text larger"));
        x.wait_for("the reply", |ui| {
            ui.query_by_label("Made the text larger.").is_some()
        });
        x.ui.get_by_label(&(ai().ai_save_changes)(1)).click();
        x.settle();
        x.wait_for("Saved confirmation", |ui| {
            ui.query_by_label_contains(ai().ai_saved).is_some()
        });
        shot(&mut x, &dir.join(format!("ai_settings_{name}_6_saved.png")));
    }
}
