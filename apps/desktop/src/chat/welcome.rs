//! The greeting of an empty chat: the CLIs in use as a centered row of icons, the message below.
//! Drawn from the empty state alone; it is never a message, so nothing is stored and it is gone
//! on reopen once the conversation has history.

use crate::chat::conversation::cli_symbol;
use crate::settings::theme;
use eframe::egui::{self, RichText};
use xade_core::ProviderId;

const ICON: f32 = 44.0;
const GAP: f32 = 18.0;

pub fn show(ui: &mut egui::Ui, clis: &[ProviderId], message: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.3).max(24.0));
        let row = clis.len() as f32 * ICON + clis.len().saturating_sub(1) as f32 * GAP;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            ui.add_space(((ui.available_width() - row) / 2.0).max(0.0));
            for id in clis {
                if let Some(tex) = cli_symbol(ui.ctx(), *id) {
                    let size = egui::vec2(ICON, ICON);
                    ui.add(egui::Image::new((tex.id(), size)).fit_to_exact_size(size));
                }
            }
        });
        ui.add_space(12.0);
        ui.label(RichText::new(message).color(theme::text_muted()));
    });
}
