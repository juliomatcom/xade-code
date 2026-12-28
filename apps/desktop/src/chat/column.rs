//! The centered column a chat is read and written in: its messages and its message box share it,
//! so lines stay short enough to read and both keep the same edges in a wide window.

use eframe::egui;

/// The least width of the column where there is room: a result card beside its mark fits.
const WIDTH: f32 = 940.0;
/// How much wider it gets with the size of the text, to hold as much of it.
const PER_TEXT_SIZE: f32 = 70.0;

fn width(ui: &egui::Ui) -> f32 {
    let text = egui::TextStyle::Body.resolve(ui.style()).size;
    WIDTH.max(text * PER_TEXT_SIZE)
}

/// Draws `body` in the column, centered in the width `ui` has left; all of it when that is less.
pub fn show<R>(ui: &mut egui::Ui, body: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let mut rect = ui.available_rect_before_wrap();
    let side = ((rect.width() - width(ui)) / 2.0).max(0.0).round();
    rect = rect.shrink2(egui::vec2(side, 0.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        ui.set_width(ui.available_width());
        body(ui)
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wide_window_centers_the_column_and_a_narrow_one_gives_all_its_width() {
        for (window, size, wide) in [
            (1600.0_f32, 13.5_f32, 945.0_f32),
            (1600.0, 20.0, 1400.0),
            (600.0, 13.5, 600.0),
        ] {
            let ctx = egui::Context::default();
            crate::settings::theme::apply(&ctx);
            crate::settings::theme::set_font_size(&ctx, size);
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(window, 400.0),
                )),
                ..Default::default()
            };
            let mut drawn = None;
            let out = ctx.run_ui(input, |ui| {
                let all = ui.max_rect();
                let column = show(ui, |ui| ui.max_rect());
                // What comes next starts under it, at the left again.
                drawn = Some((all, column, ui.cursor().left()));
            });
            out.drop_without_applying_deltas();
            let (all, column, next) = drawn.expect("ran");
            assert!(
                (column.width() - wide.min(all.width())).abs() < 2.0,
                "{column:?}"
            );
            assert!(
                (column.center().x - all.center().x).abs() < 1.0,
                "{column:?}"
            );
            assert_eq!(next, all.left());
        }
    }
}
