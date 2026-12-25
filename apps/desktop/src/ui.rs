//! Shared UI primitives: icons, controls, loading and scrolling widgets, pickers and modal helpers.

pub mod controls;
pub mod fade_out;
pub mod file_picker;
pub mod icons;
pub mod image_placeholder;
pub mod loading;
pub mod modal;
pub mod scroll_list;
pub mod scroll_nav;
pub mod search_select;
pub mod selection_menu;
pub mod splitter;
pub mod text_drag;
pub mod theme_swatch;
pub mod working;

/// Redraw interval of a spinner on screen.
pub const SPINNER_FRAME: std::time::Duration = std::time::Duration::from_millis(50);

/// egui's spinner, drawn the same way in `theme::indicator_active`, but it asks for a frame every
/// `SPINNER_FRAME` and none while off screen; egui's asks for every frame, which redraws every
/// window at the monitor rate.
pub fn spinner(ui: &mut egui::Ui, size: f32) -> egui::Response {
    spinner_in(ui, size, crate::settings::theme::indicator_active())
}

/// [`spinner`] in a color of its own.
pub fn spinner_in(ui: &mut egui::Ui, size: f32, color: egui::Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        paint_spinner_in(ui.painter(), rect, color);
    }
    response
}

/// [`paint_spinner`] over a faint full circle, so it reads as a ring at small sizes.
pub fn paint_ring(painter: &egui::Painter, rect: egui::Rect) {
    let (stroke_w, radius) = spinner_stroke(rect);
    let track = crate::settings::theme::indicator_active().gamma_multiply(0.25);
    // egui strokes a circle outside its radius.
    painter.circle_stroke(
        rect.center(),
        radius - stroke_w / 2.0,
        egui::Stroke::new(stroke_w, track),
    );
    paint_spinner(painter, rect);
}

/// The stroke width and center-line radius of a spinner filling `rect`.
fn spinner_stroke(rect: egui::Rect) -> (f32, f32) {
    let stroke_w = (rect.height() * 0.18).clamp(2.0, 3.0);
    (stroke_w, (rect.height() - stroke_w) * 0.5 - 0.5)
}

/// One frame of `spinner` filling the square `rect`; asks for the next.
pub fn paint_spinner(painter: &egui::Painter, rect: egui::Rect) {
    paint_spinner_in(painter, rect, crate::settings::theme::indicator_active());
}

/// [`paint_spinner`] in a color of its own.
pub fn paint_spinner_in(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let (stroke_w, radius) = spinner_stroke(rect);
    let n_points = ((radius * 4.0).round() as u32).clamp(24, 128);
    let time = painter.ctx().input(|i| i.time);
    let start = time * std::f64::consts::TAU;
    let span = 45f64.to_radians() + 210f64.to_radians() * (0.5 + 0.5 * time.sin());
    let end = start + span;
    let points = (0..=n_points)
        .map(|i| {
            let angle = egui::lerp(start..=end, f64::from(i) / f64::from(n_points));
            let (sin, cos) = angle.sin_cos();
            rect.center() + radius * egui::vec2(cos as f32, sin as f32)
        })
        .collect();
    painter.add(egui::Shape::line(
        points,
        egui::Stroke::new(stroke_w, color),
    ));
    painter.ctx().request_repaint_after(SPINNER_FRAME);
}

pub use modal::{modal, modal_actions, modal_header, MODAL_MARGIN};

/// Height of a picker's result list: about ten rows.
const RESULTS_HEIGHT: f32 = 360.0;

/// The scrolling result list of a picker modal, always `RESULTS_HEIGHT` tall. A modal sizes
/// itself from the last frame, so a list sized from its content stays as short as it began (one
/// row, when the results arrive after the modal opened).
pub fn result_list() -> egui::ScrollArea {
    egui::ScrollArea::vertical()
        .max_height(RESULTS_HEIGHT)
        .min_scrolled_height(RESULTS_HEIGHT)
        .auto_shrink([false, false])
}

/// The content of one `result_list` row, laid out from the right and one line tall: the list
/// has height to spare, which a plain layout would stretch the row over.
pub fn result_line(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) {
    let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
    let layout = egui::Layout::right_to_left(egui::Align::Center);
    ui.allocate_ui_with_layout(size, layout, content);
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// The repaint delay the last of a few passes asks for, with a 12 px spinner placed at `y`
    /// in a 100 px tall screen.
    fn delay(y: f32) -> Option<std::time::Duration> {
        let ctx = egui::Context::default();
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(100.0, 100.0),
            )),
            ..Default::default()
        };
        let mut out = None;
        // The first passes may repaint for their own setup; the last one settles.
        for _ in 0..3 {
            let full = ctx.run_ui(input(), |ui| {
                ui.add_space(y);
                spinner(ui, 12.0);
            });
            out = full
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .map(|v| v.repaint_delay);
            full.drop_without_applying_deltas();
        }
        out
    }

    #[test]
    fn a_spinner_asks_for_throttled_frames_only_while_on_screen() {
        let shown = delay(10.0).unwrap();
        assert!(
            shown <= SPINNER_FRAME && !shown.is_zero(),
            "on screen: {shown:?}"
        );
        let hidden = delay(500.0).unwrap();
        assert!(hidden > SPINNER_FRAME, "off screen: {hidden:?}");
    }
}
