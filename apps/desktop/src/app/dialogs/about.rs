//! About dialog: version, the commit this build came from, and the repository.

use egui::RichText;

use crate::app::App;
use crate::settings::theme;
use crate::settings::update::UpdateStatus;
use crate::ui::controls;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const COMMIT: &str = env!("XADE_COMMIT");
const REPO: &str = env!("CARGO_PKG_REPOSITORY");

/// Draws the dialog while `app.about_open`; Close, Esc or a click outside closes it.
pub fn show(app: &mut App, ctx: &egui::Context) {
    if !app.about_open {
        return;
    }
    let t = &crate::i18n::t().app;
    let mut close = false;
    let mut open_update = false;
    let resp = crate::ui::modal(ctx, egui::Id::unique("about")).show(ctx, |ui| {
        ui.set_min_width(360.0);
        close = crate::ui::modal_header(ui, theme::title("Xade Code", 20.0));
        ui.add_space(8.0);
        egui::Grid::new("about_grid")
            .num_columns(2)
            .spacing([16.0, 6.0])
            .show(ui, |ui| {
                ui.label(RichText::new(t.about_version).color(theme::text_muted()));
                ui.horizontal(|ui| {
                    ui.label(VERSION);
                    match &app.update_status {
                        Some(UpdateStatus::Available(release)) => {
                            ui.label(
                                RichText::new((t.about_available)(&release.version))
                                    .small()
                                    .color(theme::ok()),
                            );
                        }
                        Some(UpdateStatus::UpToDate) => {
                            ui.label(
                                RichText::new(t.about_up_to_date)
                                    .small()
                                    .color(theme::text_muted()),
                            );
                        }
                        None => {}
                    }
                });
                ui.end_row();
                ui.label(RichText::new(t.about_commit).color(theme::text_muted()));
                if COMMIT == "unknown" {
                    ui.label(COMMIT);
                } else {
                    ui.hyperlink_to(COMMIT, format!("{REPO}/commit/{COMMIT}"));
                }
                ui.end_row();
                ui.label(RichText::new("GitHub").color(theme::text_muted()));
                ui.hyperlink(REPO);
                ui.end_row();
            });
        if let Some(latest) = app
            .update_status
            .as_ref()
            .and_then(UpdateStatus::available_version)
        {
            ui.add_space(12.0);
            if ui
                .add(controls::primary_button((t.about_update_to)(latest)))
                .clicked()
            {
                open_update = true;
            }
        }
    });
    if close || resp.should_close() || open_update {
        app.about_open = false;
    }
    if open_update {
        app.open_update_modal();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn shows_the_build_and_closes_on_escape() {
        assert!(!COMMIT.is_empty());
        assert!(REPO.starts_with("https://github.com/"));
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("xade-about-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        app.about_open = true;
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                events,
                ..Default::default()
            };
            ctx.run_pass(input, |ctx| show(app, ctx))
                .drop_without_applying_deltas();
        };
        frame(&mut app, vec![]);
        frame(&mut app, vec![]);
        assert!(app.about_open);
        frame(
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(!app.about_open);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shows_update_button_only_when_newer_version_is_available() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("xade-about-upd-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        app.about_open = true;

        let texts = |app: &mut App| {
            let input = || egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                ..Default::default()
            };
            ctx.run_pass(input(), |ctx| show(app, ctx))
                .drop_without_applying_deltas();
            let out = ctx.run_pass(input(), |ctx| show(app, ctx));
            let mut v = Vec::new();
            fn walk(s: &egui::Shape, v: &mut Vec<String>) {
                match s {
                    egui::Shape::Text(t) => v.push(t.galley.text().to_string()),
                    egui::Shape::Vec(l) => l.iter().for_each(|s| walk(s, v)),
                    _ => {}
                }
            }
            out.shapes.iter().for_each(|c| walk(&c.shape, &mut v));
            out.drop_without_applying_deltas();
            v
        };

        // Unknown / not checked yet: neither Up to date nor Update button.
        let unknown_texts = texts(&mut app);
        assert!(
            !unknown_texts.iter().any(|t| t == "(Up to date)"),
            "unknown state must not claim Up to date: {unknown_texts:?}"
        );
        assert!(
            !unknown_texts.iter().any(|t| t.contains("Update to")),
            "no update button when unknown: {unknown_texts:?}"
        );

        // Verified up to date: shows Up to date and no button.
        app.update_status = Some(UpdateStatus::UpToDate);
        let current_texts = texts(&mut app);
        assert!(
            current_texts.iter().any(|t| t == "(Up to date)"),
            "expected Up to date note when verified current: {current_texts:?}"
        );
        assert!(
            !current_texts.iter().any(|t| t.contains("Update to")),
            "no update button when up to date: {current_texts:?}"
        );

        // Newer release available: shows available note and Update button.
        app.update_status = Some(UpdateStatus::Available(
            crate::settings::update::ReleaseInfo {
                version: "0.12.0".into(),
                notes: Vec::new(),
                url: crate::settings::update::INSTALL_URL.into(),
            },
        ));
        let upd_texts = texts(&mut app);
        assert!(
            !upd_texts.iter().any(|t| t == "(Up to date)"),
            "Up to date should hide when update available: {upd_texts:?}"
        );
        assert!(
            upd_texts.iter().any(|t| t.contains("Update to v0.12.0")),
            "update button missing: {upd_texts:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
