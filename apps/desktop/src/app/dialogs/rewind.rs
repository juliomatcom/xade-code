//! Confirm modal before rewinding a session to one of its messages.

use egui::RichText;

use crate::app::App;
use crate::chat::turn_files::RewindAction;
use crate::settings::theme;

/// Minimum width of the modal's content.
const MIN_WIDTH: f32 = 520.0;
/// The file list scrolls past this height.
const LIST_HEIGHT: f32 = 220.0;

/// Draws the modal when a rewind is pending; Rewind starts it, Cancel or Esc drops it.
pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(p) = app.pending_rewind.as_ref() else {
        return;
    };
    let t = &crate::i18n::t().app;
    let cwd = app.sessions.get(&p.session).map(|vm| vm.cwd.clone());
    let name = |path: &std::path::Path| {
        let rel = cwd
            .as_deref()
            .and_then(|c| path.strip_prefix(c).ok())
            .unwrap_or(path);
        rel.display().to_string()
    };
    let (mut confirm, mut cancel) = (false, false);
    let resp = crate::ui::modal(ctx, egui::Id::unique("confirm_rewind"))
        .strip(theme::danger())
        .show(ctx, |ui| {
            ui.set_min_width(MIN_WIDTH);
            ui.label(theme::title(t.rewind_title, 18.0));
            ui.add_space(6.0);
            ui.label((t.rewind_body)(p.erased));
            if p.replanned {
                ui.add_space(6.0);
                ui.label(RichText::new(t.rewind_replanned).color(theme::warn()));
            }
            ui.add_space(8.0);
            let external = p.plan.external_edits();
            egui::ScrollArea::vertical()
                .max_height(LIST_HEIGHT)
                .show(ui, |ui| {
                    if p.plan.entries.is_empty() {
                        ui.label(RichText::new(t.rewind_no_files).color(theme::text_muted()));
                    } else {
                        ui.label(t.rewind_files_intro);
                        for e in &p.plan.entries {
                            let label = match e.action {
                                RewindAction::Delete => (t.rewind_file_delete)(&name(&e.path)),
                                RewindAction::Recreate => (t.rewind_file_recreate)(&name(&e.path)),
                                RewindAction::Restore => (t.rewind_file_restore)(&name(&e.path)),
                            };
                            ui.label(RichText::new(label).monospace().small());
                        }
                    }
                    if !external.is_empty() {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new((t.rewind_external_warning)(external.len()))
                                .color(theme::warn()),
                        );
                        for path in &external {
                            ui.label(RichText::new(name(path)).monospace().small());
                        }
                    }
                    if !p.plan.skipped_unreadable.is_empty() {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new((t.rewind_unreadable)(p.plan.skipped_unreadable.len()))
                                .color(theme::warn()),
                        );
                        for path in &p.plan.skipped_unreadable {
                            ui.label(RichText::new(name(path)).monospace().small());
                        }
                    }
                });
            ui.add_space(8.0);
            ui.label(
                RichText::new(t.rewind_note)
                    .small()
                    .color(theme::text_muted()),
            );
            ui.add_space(12.0);
            crate::ui::modal_actions(ui, |ui| {
                confirm = ui
                    .add(
                        egui::Button::new(RichText::new(t.rewind_button).color(theme::on_accent()))
                            .fill(theme::danger()),
                    )
                    .clicked();
                cancel = ui.button(t.dialog_cancel).clicked();
            });
        });
    if confirm {
        app.confirm_rewind();
    } else if cancel || resp.should_close() {
        app.cancel_rewind();
    }
}
