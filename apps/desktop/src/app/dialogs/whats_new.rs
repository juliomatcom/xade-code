//! What's new: the release notes, and where the settings from before an appearance migration are.
//! Opens by itself after an update (`upgrade.rs`) and from the top-left menu.

use std::path::PathBuf;

use egui::RichText;

use crate::app::dialogs::release_notes;
use crate::app::App;
use crate::settings::changelog::{self, Release};
use crate::settings::{theme, upgrade};
use crate::ui::icons;

const WIDTH: f32 = 560.0;
const NOTES_HEIGHT: f32 = 420.0;

/// What the dialog shows.
pub struct WhatsNew {
    pub open: bool,
    /// Newest first.
    pub releases: Vec<Release>,
    pub backup: Option<PathBuf>,
}

impl WhatsNew {
    /// Open at startup when the update has something to announce.
    pub fn new(upgrade: upgrade::Upgrade) -> Self {
        WhatsNew {
            open: upgrade.announce.is_some(),
            releases: changelog::parse(&upgrade.announce.unwrap_or_else(upgrade::current_notes)),
            backup: upgrade.backup,
        }
    }
}

/// Draws the dialog while it is open; Close, Esc or a click outside closes it.
pub fn show(app: &mut App, ctx: &egui::Context) {
    if !app.whats_new.open {
        return;
    }
    let t = &crate::i18n::t().app;
    let mut close = false;
    let mut open_backup = None;
    let App {
        whats_new,
        md_cache,
        ..
    } = app;
    let resp = crate::ui::modal(ctx, egui::Id::unique("whats_new")).show(ctx, |ui| {
        ui.set_width(WIDTH);
        close = crate::ui::modal_header(ui, theme::title(t.whats_new_title, 20.0));
        ui.add_space(12.0);
        egui::ScrollArea::vertical()
            .max_height(NOTES_HEIGHT)
            // A modal is measured with its text unwrapped, which is shorter than what is drawn.
            .min_scrolled_height(NOTES_HEIGHT)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                release_notes::show(ui, md_cache, "notes", &whats_new.releases);
            });
        if let Some(path) = &whats_new.backup {
            ui.add_space(12.0);
            ui.label(t.whats_new_reset);
            let text = path.display().to_string();
            ui.add(egui::Label::new(RichText::new(&text).monospace()).wrap());
            ui.horizontal(|ui| {
                if ui
                    .button(icons::with(icons::COPY, t.whats_new_copy_path))
                    .clicked()
                {
                    ui.ctx().copy_text(text.clone());
                }
                if ui
                    .button(icons::with(icons::FILE, t.whats_new_open_backup))
                    .clicked()
                {
                    open_backup = Some(path.clone());
                }
            });
        }
    });
    if close || resp.should_close() || open_backup.is_some() {
        app.whats_new.open = false;
    }
    if let Some(path) = open_backup {
        app.open_path(path);
        app.view = crate::app::View::Workspace;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn shows_the_backup_path_and_closes_on_escape() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("xade-whats-new-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("db"));
        let backup = dir.join("settings.json.pre-9.9.9.bak");
        app.whats_new = WhatsNew::new(upgrade::Upgrade {
            announce: Some(
                "## 9.9.9 - 2026-12-20\n### New ✨\n- Something new\n### Bug Fixes 🐛\n- Something fixed\n\n## 9.9.8\n- Something older"
                    .into(),
            ),
            backup: Some(backup.clone()),
            warning: None,
        });
        assert!(app.whats_new.open);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 760.0));
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let out = ctx.run_ui(input, |ui| show(app, ui.ctx()));
            let text: Vec<String> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                    _ => None,
                })
                .collect();
            out.drop_without_applying_deltas();
            text.join("\n")
        };
        // A modal sizes itself on its first frame.
        frame(&mut app, vec![]);
        let drawn = frame(&mut app, vec![]);
        for text in [
            "Version 9.9.9",
            "Sunday, December 20th, 2026",
            "New",
            "Something new",
            "Bug Fixes",
            "Something fixed",
            // A release from before the sections: its entries alone.
            "Version 9.9.8",
            "Something older",
        ] {
            assert!(drawn.contains(text), "{text}: {drawn}");
        }
        assert!(!drawn.contains('✨'), "{drawn}");
        assert!(drawn.contains(&backup.display().to_string()), "{drawn}");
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
        assert!(!app.whats_new.open);
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
