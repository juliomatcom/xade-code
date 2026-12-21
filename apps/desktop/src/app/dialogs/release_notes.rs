//! Release notes as What's new and the Update dialog draw them: each version's name and date,
//! then its entries under New, Improvements and Bug Fixes.

use egui::RichText;
use egui_commonmark::CommonMarkCache;

use crate::chat::rich::markdown::markdown;
use crate::settings::changelog::{Kind, Release, Section};
use crate::settings::theme;
use crate::ui::icons;

const VERSION_SIZE: f32 = 17.0;
/// Above and below the line between two versions, and between a version's sections.
const RELEASE_GAP: f32 = 16.0;

/// Draws `releases` one under another. `id` tells this dialog's notes from another's.
pub fn show(ui: &mut egui::Ui, cache: &mut CommonMarkCache, id: &str, releases: &[Release]) {
    let t = &crate::i18n::t().app;
    for (r, release) in releases.iter().enumerate() {
        if r > 0 {
            ui.add_space(RELEASE_GAP);
            ui.separator();
            ui.add_space(RELEASE_GAP);
        }
        if let Some(version) = &release.version {
            ui.label(theme::title((t.release_version)(version), VERSION_SIZE));
            if let Some(date) = release.date {
                ui.label(RichText::new((t.release_date)(date)).color(theme::text_muted()));
            }
            ui.add_space(12.0);
        }
        for (s, section) in release.sections.iter().enumerate() {
            if s > 0 {
                ui.add_space(RELEASE_GAP);
            }
            heading(ui, section);
            markdown(ui, cache, (id, r, s), &section.body);
        }
    }
}

/// The section's icon and name; nothing above entries that are under no heading.
fn heading(ui: &mut egui::Ui, section: &Section) {
    let t = &crate::i18n::t().app;
    let (icon, name) = match section.kind {
        Kind::New => (Some(icons::WHATS_NEW), t.release_new),
        Kind::Improvements => (Some(icons::IMPROVEMENTS), t.release_improvements),
        Kind::Fixes => (Some(icons::BUG), t.release_fixes),
        Kind::Other => (None, section.title.as_str()),
        Kind::Plain => return,
    };
    let size = egui::TextStyle::Body.resolve(ui.style()).size;
    ui.horizontal(|ui| {
        if let Some(icon) = icon {
            ui.label(RichText::new(icon).size(size).color(theme::accent()));
        }
        ui.label(theme::title(name, size));
    });
    ui.add_space(4.0);
}
