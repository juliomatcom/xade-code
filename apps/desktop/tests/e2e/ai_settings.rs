//! Configure with AI: `/config`, the floating panel, live preview, saving and screenshots.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use egui::accesskit::Role;
use egui::{Key, Modifiers};
use egui_kittest::kittest::{NodeT, Queryable};

use crate::fake_provider::{
    CONFIG_HOLD_PROMPT, CONFIG_LONG_ERROR_PROMPT, CONFIG_MATRIX_PROMPT, CONFIG_MIXED_PROMPT,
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
    x.ui.get_by_label(ai().ai_save).click();
    x.settle();
    x.wait_for("Saved confirmation", |ui| {
        ui.query_by_label_contains(ai().ai_saved).is_some()
    });
    x.wait_until("settings.json to hold the new size", |x| {
        x.read_data("settings.json")
            .is_some_and(|text| text.contains("\"font_size\":16.0"))
    });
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
        x.ui.get_by_label(ai().ai_save).click();
        x.settle();
        x.wait_for("Saved confirmation", |ui| {
            ui.query_by_label_contains(ai().ai_saved).is_some()
        });
        shot(&mut x, &dir.join(format!("ai_settings_{name}_6_saved.png")));
    }
}
