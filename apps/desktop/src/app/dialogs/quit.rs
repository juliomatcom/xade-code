//! Confirm modal before quitting while sessions are mid-turn.

use egui::RichText;

use crate::app::App;
use crate::settings::theme;

/// Minimum width of the modal's content.
const MIN_WIDTH: f32 = 480.0;

/// Draws the modal when a quit is pending; Quit closes the window, Cancel or Esc drops it.
pub fn show(app: &mut App, ctx: &egui::Context) {
    if !app.pending_quit {
        return;
    }
    let t = &crate::i18n::t().app;
    let n = app.busy_sessions();
    let body = match n {
        0 => t.quit_none_running.to_string(),
        1 => t.quit_one_running.to_string(),
        n => (t.quit_many_running)(n),
    };
    let (mut quit, mut cancel) = (false, false);
    let resp = crate::ui::modal(ctx, egui::Id::unique("confirm_quit"))
        .strip(theme::danger())
        .show(ctx, |ui| {
            ui.set_min_width(MIN_WIDTH);
            ui.label(theme::title(t.quit_title, 18.0));
            ui.add_space(6.0);
            ui.label(body);
            ui.add_space(12.0);
            crate::ui::modal_actions(ui, |ui| {
                quit = ui
                    .add(
                        egui::Button::new(RichText::new(t.quit_button).color(theme::bg_app()))
                            .fill(theme::danger()),
                    )
                    .clicked();
                cancel = ui.button(t.dialog_cancel).clicked();
            });
        });
    if quit {
        app.confirm_quit(ctx);
    } else if cancel || resp.should_close() {
        app.pending_quit = false;
    }
}

/// Draws the modal when closing one or more tabs that include a running session.
pub fn show_close_busy(app: &mut App, ctx: &egui::Context) {
    let Some(kinds) = app.pending_close_tabs.as_ref() else {
        return;
    };
    let t = &crate::i18n::t().app;
    let n = kinds.iter().filter(|&&k| app.is_kind_busy(k)).count();
    let body = match n {
        0 => t.quit_none_running.to_string(),
        1 => t.close_busy_one.to_string(),
        n => (t.close_busy_many)(n),
    };
    let (mut confirm, mut cancel) = (false, false);
    let resp = crate::ui::modal(ctx, egui::Id::unique("confirm_close_busy"))
        .strip(theme::danger())
        .show(ctx, |ui| {
            ui.set_min_width(MIN_WIDTH);
            ui.label(theme::title(t.close_busy_title, 18.0));
            ui.add_space(6.0);
            ui.label(body);
            ui.add_space(12.0);
            crate::ui::modal_actions(ui, |ui| {
                confirm = ui
                    .add(
                        egui::Button::new(
                            RichText::new(t.close_busy_button).color(theme::bg_app()),
                        )
                        .fill(theme::danger()),
                    )
                    .clicked();
                cancel = ui.button(t.dialog_cancel).clicked();
            });
        });
    if confirm {
        app.confirm_close_tabs();
    } else if cancel || resp.should_close() {
        app.pending_close_tabs = None;
    }
}
