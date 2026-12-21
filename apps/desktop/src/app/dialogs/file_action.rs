//! The file tree's name (New file, New folder, Rename) and Delete dialogs.

use std::path::PathBuf;

use egui::RichText;

use crate::app::App;
use crate::settings::theme;

/// Width of the modal's content.
const WIDTH: f32 = 420.0;

/// A tree action waiting for the user to type a name or confirm a deletion.
pub enum PendingFile {
    Name {
        what: Naming,
        name: String,
        /// The name field still has to take focus.
        focus: bool,
    },
    Delete(PathBuf),
}

/// What the typed name is for.
pub enum Naming {
    Rename(PathBuf),
    /// In this folder.
    NewFile(PathBuf),
    /// In this folder.
    NewFolder(PathBuf),
}

fn name_of(path: &std::path::Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(pending) = app.pending_file.as_mut() else {
        return;
    };
    let t = &crate::i18n::t().workspace;
    let cancel_label = crate::i18n::t().app.dialog_cancel;
    let (mut confirm, mut cancel) = (false, false);
    let delete = matches!(pending, PendingFile::Delete(_));
    let modal = crate::ui::modal(ctx, egui::Id::unique("file_action"));
    let modal = if delete {
        modal.strip(theme::danger())
    } else {
        modal
    };
    let resp = modal.show(ctx, |ui| {
        ui.set_width(WIDTH);
        match pending {
            PendingFile::Name { what, name, focus } => {
                let (title, button) = match what {
                    Naming::Rename(path) => {
                        ((t.file_rename_title)(&name_of(path)), t.file_rename_button)
                    }
                    Naming::NewFile(dir) => {
                        ((t.file_new_title)(&name_of(dir)), t.file_create_button)
                    }
                    Naming::NewFolder(dir) => {
                        ((t.folder_new_title)(&name_of(dir)), t.file_create_button)
                    }
                };
                ui.label(theme::title(title, 18.0));
                ui.add_space(8.0);
                let field = ui.add(
                    egui::TextEdit::singleline(name)
                        .id_salt("file_name")
                        .desired_width(f32::INFINITY),
                );
                if std::mem::take(focus) {
                    field.request_focus();
                }
                confirm = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.add_space(12.0);
                crate::ui::modal_actions(ui, |ui| {
                    confirm |= ui.button(button).clicked();
                    cancel = ui.button(cancel_label).clicked();
                });
            }
            PendingFile::Delete(path) => {
                ui.label(theme::title((t.file_delete_title)(&name_of(path)), 18.0));
                ui.add_space(6.0);
                ui.label(t.file_delete_body);
                ui.add_space(12.0);
                crate::ui::modal_actions(ui, |ui| {
                    let button = egui::Button::new(
                        RichText::new(t.file_delete_button).color(theme::bg_app()),
                    )
                    .fill(theme::danger());
                    confirm = ui.add(button).clicked();
                    cancel = ui.button(cancel_label).clicked();
                });
            }
        }
    });
    if confirm {
        match app.pending_file.take() {
            Some(PendingFile::Name { what, name, .. }) => app.name_file(what, name),
            Some(PendingFile::Delete(path)) => app.trash_file(path),
            None => {}
        }
    } else if cancel || resp.should_close() {
        app.pending_file = None;
    }
}
