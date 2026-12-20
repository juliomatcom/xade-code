//! Confirm and refusal modals for importing a backup file.

use crate::app::App;
use crate::settings::backup::ValidatedBackup;
use crate::settings::theme;
use crate::ui::icons;

/// Minimum width of the modal's content.
const MIN_WIDTH: f32 = 480.0;

/// State of the backup import modal: either waiting to confirm a valid file, or warning the user
/// why a selected file was refused (never a bug report).
#[derive(Debug, Clone)]
pub enum PendingImport {
    Confirm(Box<ValidatedBackup>),
    Refused(String),
}

/// `2026-12-03T10:11:32.5Z` as `2026-12-03 10:11 UTC`; text that is not a timestamp as it is.
fn exported_text(at: &str) -> String {
    match (at.get(..10), at.get(11..16)) {
        (Some(day), Some(time)) if at.len() > 16 => format!("{day} {time} UTC"),
        _ => at.to_string(),
    }
}

/// What the confirm modal says an import brings.
pub(crate) fn confirm_lines(p: &ValidatedBackup) -> [String; 4] {
    let t = &crate::i18n::t().settings;
    [
        (t.backup_exported)(&exported_text(p.exported_at()), p.app_version()),
        (t.backup_adds)(p.workspaces(), p.sessions(), p.multi_sessions()),
        (t.backup_adds_if_none)(p.teams(), p.memory_files(), p.schedules()),
        if p.has_settings() {
            t.backup_settings_replace.to_string()
        } else {
            t.backup_settings_none.to_string()
        },
    ]
}

/// Draws the modal when an import is pending or was refused.
pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(pending) = app.pending_import.as_ref() else {
        return;
    };
    let t = &crate::i18n::t().settings;
    match pending {
        PendingImport::Refused(reason) => {
            let reason = reason.clone();
            let mut ok = false;
            let resp =
                crate::ui::modal(ctx, egui::Id::unique("refuse_import_backup")).show(ctx, |ui| {
                    ui.set_min_width(MIN_WIDTH);
                    ui.label(
                        theme::title(
                            format!("{} {}", icons::WARNING, t.backup_refused_title),
                            18.0,
                        )
                        .color(theme::warn()),
                    );
                    ui.add_space(6.0);
                    ui.label(&reason);
                    ui.add_space(12.0);
                    crate::ui::modal_actions(ui, |ui| {
                        ok = ui.button(t.backup_ok).clicked();
                    });
                });
            if ok || resp.should_close() {
                app.pending_import = None;
            }
        }
        PendingImport::Confirm(p) => {
            let lines = confirm_lines(p);
            let (mut import, mut cancel) = (false, false);
            let resp = crate::ui::modal(ctx, egui::Id::unique("confirm_import_backup"))
                .strip(theme::warn())
                .show(ctx, |ui| {
                    ui.set_min_width(MIN_WIDTH);
                    ui.label(theme::title(t.backup_confirm_title, 18.0));
                    ui.add_space(6.0);
                    for line in &lines {
                        ui.label(line);
                    }
                    ui.add_space(6.0);
                    ui.label(t.backup_kept_note);
                    ui.add_space(12.0);
                    crate::ui::modal_actions(ui, |ui| {
                        import = ui.button(t.backup_import).clicked();
                        cancel = ui.button(t.backup_cancel).clicked();
                    });
                });
            if import {
                app.confirm_import();
            } else if cancel || resp.should_close() {
                app.pending_import = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_export_time_reads_as_day_and_minute() {
        assert_eq!(
            exported_text("2026-12-03T10:11:32.56583393Z"),
            "2026-12-03 10:11 UTC"
        );
        assert_eq!(exported_text("unknown"), "unknown");
        assert_eq!(exported_text(""), "");
    }
}
