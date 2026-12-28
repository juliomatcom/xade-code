//! The shared floating sheet every dialog uses: a square window card over a dimmed backdrop,
//! with a top accent strip, a header with an icon Close button and right-aligned action rows.

use crate::settings::theme;

/// Space between a modal's edge and its content, so dialogs do not feel tight.
pub const MODAL_MARGIN: i8 = 24;

/// A modal's frame and top strip. The accent strip defaults to the current accent color; danger,
/// warning and input dialogs override it, and pickers and lightboxes turn it off.
pub struct Modal {
    id: egui::Id,
    strip: Option<egui::Color32>,
}

impl Modal {
    /// A modal with the project's floating-sheet frame and an accent strip.
    pub fn new(id: egui::Id) -> Modal {
        Modal {
            id,
            strip: Some(theme::accent()),
        }
    }

    /// The color of the strip across the top edge (it covers the top border).
    pub fn strip(mut self, color: egui::Color32) -> Self {
        self.strip = Some(color);
        self
    }

    /// No strip: for pickers and media lightboxes, which are not dialogs.
    pub fn plain(mut self) -> Self {
        self.strip = None;
        self
    }

    /// Show the modal and its backdrop.
    pub fn show<R>(
        self,
        ctx: &egui::Context,
        add_contents: impl FnOnce(&mut egui::Ui) -> R,
    ) -> egui::ModalResponse<R> {
        let Self { id, strip } = self;
        let shadow_alpha = match theme::mode() {
            theme::Mode::Dark
            | theme::Mode::Abyss
            | theme::Mode::Blood
            | theme::Mode::Circuit
            | theme::Mode::Custom => 130,
            theme::Mode::Light | theme::Mode::Sunset => 64,
        };
        let shadow = egui::epaint::Shadow {
            offset: [0, 18],
            blur: 48,
            spread: 0,
            color: egui::Color32::from_black_alpha(shadow_alpha),
        };
        let frame = egui::Frame::popup(&ctx.global_style())
            .fill(theme::bg_window())
            .corner_radius(egui::CornerRadius::ZERO)
            .stroke(egui::Stroke::new(1.0, theme::border()))
            .shadow(shadow)
            .inner_margin(egui::Margin::same(MODAL_MARGIN));
        egui::Modal::new(id)
            .backdrop_color(egui::Color32::from_black_alpha(150))
            .frame(frame)
            .show(ctx, |ui| {
                let inner = add_contents(ui);
                if let Some(color) = strip {
                    // Include the 1 px frame border at the top; the bottom edge stays where the
                    // 2 px strip ends over the fill.
                    let frame_rect = ui.min_rect().expand(f32::from(MODAL_MARGIN) + 1.0);
                    let strip_rect = egui::Rect::from_min_size(
                        frame_rect.min,
                        egui::vec2(frame_rect.width(), 3.0),
                    );
                    ui.painter()
                        .rect_filled(strip_rect, egui::CornerRadius::ZERO, color);
                }
                inner
            })
    }
}

/// A modal with the project's floating-sheet frame and accent strip.
pub fn modal(_ctx: &egui::Context, id: egui::Id) -> Modal {
    Modal::new(id)
}

/// A modal's top row: `title` on the left and a Close icon button on the right; true when Close is
/// clicked. For dialogs that only inform or offer a few actions, not for confirmations.
pub fn modal_header(ui: &mut egui::Ui, title: impl Into<egui::WidgetText>) -> bool {
    let mut close = false;
    ui.horizontal(|ui| {
        ui.label(title);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            close = crate::ui::controls::window_button(
                ui,
                crate::ui::icons::CLOSE,
                crate::i18n::t().app.dialog_close,
                "",
            )
            .clicked();
        });
    });
    close
}

/// A modal's bottom CTA row, right-aligned: callers add the primary action first, then the
/// secondary ones, so right-to-left places the primary at the right edge and Cancel to its left.
/// Gives the action buttons extra breathing room without changing inputs, pickers, or inline row
/// buttons elsewhere in the dialog.
pub fn modal_actions(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    // Same row height as `ui.horizontal`; a bare `with_layout` would stretch to the modal's
    // remaining height and grow it every frame.
    let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
    ui.allocate_ui_with_layout(
        size,
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            ui.spacing_mut().button_padding += egui::vec2(3.0, 2.0);
            add_contents(ui);
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_STRIP: egui::Color32 = egui::Color32::from_rgb(0x12, 0x34, 0x56);

    /// Every painted rectangle filled with `color`.
    fn rects_with_fill(out: &egui::FullOutput, color: egui::Color32) -> Vec<egui::Rect> {
        fn walk(shape: &egui::Shape, color: egui::Color32, rects: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Rect(r) if r.fill == color => rects.push(r.rect),
                egui::Shape::Vec(v) => v.iter().for_each(|shape| walk(shape, color, rects)),
                _ => {}
            }
        }
        let mut rects = Vec::new();
        for clipped in &out.shapes {
            walk(&clipped.shape, color, &mut rects);
        }
        rects
    }

    #[test]
    fn a_modal_stops_growing_puts_cancel_left_of_primary_and_paints_its_strip() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
        let mut sizes = Vec::new();
        let mut content = None;
        let mut buttons = None;
        let mut strips = Vec::new();
        for frame in 0..10 {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(frame as f64 * 0.1),
                ..Default::default()
            };
            let mut out = ctx.run_pass(input, |ctx| {
                modal(ctx, egui::Id::unique("modal_layout_test"))
                    .strip(TEST_STRIP)
                    .show(ctx, |ui| {
                        ui.set_min_width(480.0);
                        ui.label("Body");
                        ui.add_space(8.0);
                        modal_actions(ui, |ui| {
                            let primary = ui.add(crate::ui::controls::primary_button("Save"));
                            let cancel = ui.button("Cancel");
                            buttons = Some((cancel.rect, primary.rect));
                        });
                        content = Some(ui.min_rect());
                        sizes.push(ui.min_rect().expand(f32::from(MODAL_MARGIN)).size());
                    });
            });
            strips = rects_with_fill(&out, TEST_STRIP);
            out.textures_delta.clear();
        }
        let settled = sizes[4];
        for (frame, size) in sizes.iter().enumerate().skip(5) {
            assert!(
                (*size - settled).length() <= 0.01,
                "frame {frame}: {size:?} differs from settled {settled:?}"
            );
        }
        let Some((cancel, primary)) = buttons else {
            panic!("the action buttons did not draw");
        };
        assert!(
            cancel.right() <= primary.left(),
            "Cancel {cancel:?} is not left of primary {primary:?}"
        );
        let Some(content) = content else {
            panic!("the modal content did not draw");
        };
        assert_eq!(strips.len(), 1, "expected one strip rect, got {strips:?}");
        let strip = strips[0];
        assert!(
            (strip.height() - 3.0).abs() <= 0.01,
            "strip height is {}, expected 3",
            strip.height()
        );
        let expected_top = content.top() - f32::from(MODAL_MARGIN) - 1.0;
        assert!(
            (strip.top() - expected_top).abs() <= 0.01,
            "strip top is {} not covering the top edge at {expected_top}",
            strip.top()
        );
        let expected_width = content.width() + 2.0 * (f32::from(MODAL_MARGIN) + 1.0);
        assert!(
            (strip.width() - expected_width).abs() <= 0.01,
            "strip width is {} not {expected_width}",
            strip.width()
        );

        let mut plain_strips = Vec::new();
        for frame in 0..10 {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(frame as f64 * 0.1),
                ..Default::default()
            };
            let mut out = ctx.run_pass(input, |ctx| {
                modal(ctx, egui::Id::unique("modal_plain_test"))
                    .strip(TEST_STRIP)
                    .plain()
                    .show(ctx, |ui| {
                        ui.label("Plain");
                    });
            });
            plain_strips = rects_with_fill(&out, TEST_STRIP);
            out.textures_delta.clear();
        }
        assert!(
            plain_strips.is_empty(),
            "a plain modal painted a strip: {plain_strips:?}"
        );
    }
}
