//! The keymaps modal: every shortcut of the current keymap, grouped.

use egui::RichText;

use crate::settings::keymap::{self, Action, Show, GROUPS};
use crate::settings::theme;

/// Width of one column; the dialog is two of them plus the gap.
const COLUMN_WIDTH: f32 = 320.0;
const COLUMN_GAP: f32 = 20.0;

/// How many groups go in the left column so that both hold about as many rows: `rows` is each
/// group's row count, a heading counting as one.
fn left_groups(rows: &[usize]) -> usize {
    let total: usize = rows.iter().sum();
    let (mut left, mut best) = (0, (usize::MAX, 0));
    for (i, n) in rows.iter().enumerate() {
        left += n;
        let gap = (2 * left).abs_diff(total);
        if gap < best.0 {
            best = (gap, i + 1);
        }
    }
    best.1
}

/// Draws the modal; returns true when it should close.
pub fn show(ctx: &egui::Context, send_on_enter: bool) -> bool {
    let mac = cfg!(target_os = "macos");
    let km = keymap::current();
    let t = &crate::i18n::t().settings;
    let shown = |group| {
        km.bindings()
            .iter()
            .filter(move |b| b.group == group && b.show != Show::Hidden)
    };
    let rows: Vec<usize> = GROUPS.iter().map(|g| 1 + shown(*g).count()).collect();
    let (left, right) = GROUPS.split_at(left_groups(&rows));
    let mut close = false;
    // The rows can be wider than the columns, which then stretch the dialog: lay the header out
    // as wide as the content was, so Close stays in the top right corner.
    let width_id = egui::Id::unique("keymaps_width");
    let measured = ctx.data(|d| d.get_temp::<f32>(width_id));
    let resp = crate::ui::modal(ctx, egui::Id::unique("keymaps")).show(ctx, |ui| {
        ui.set_width(measured.unwrap_or(0.0).max(COLUMN_WIDTH * 2.0 + COLUMN_GAP));
        close = crate::ui::modal_header(ui, theme::title(t.keymaps_title, 16.0));
        ui.add_space(6.0);
        let max_height = (ctx.content_rect().height() - 160.0).max(200.0);
        egui::ScrollArea::vertical()
            .max_height(max_height)
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    for (i, groups) in [left, right].into_iter().enumerate() {
                        if i > 0 {
                            ui.add_space(COLUMN_GAP);
                        }
                        ui.vertical(|ui| {
                            ui.set_width(COLUMN_WIDTH);
                            for group in groups {
                                let name = group.name();
                                ui.label(RichText::new(name).small().color(theme::text_muted()));
                                egui::Grid::new(("keymaps_group", name))
                                    .num_columns(2)
                                    .spacing([16.0, 4.0])
                                    .show(ui, |ui| {
                                        for b in shown(*group) {
                                            ui.label(b.title.get());
                                            let key_label = match b.action {
                                                Action::Send if send_on_enter => {
                                                    "Enter".to_string()
                                                }
                                                Action::SendOther if send_on_enter => {
                                                    keymap::send_other_label(
                                                        &km,
                                                        send_on_enter,
                                                        mac,
                                                    )
                                                }
                                                _ => km.label(b, mac),
                                            };
                                            egui::Frame::new()
                                                .fill(theme::bg_hover())
                                                .inner_margin(egui::Margin::symmetric(6, 1))
                                                .show(ui, |ui| {
                                                    ui.label(RichText::new(key_label).monospace());
                                                });
                                            ui.end_row();
                                        }
                                    });
                                ui.add_space(6.0);
                            }
                        });
                    }
                });
            });
        ui.label(
            RichText::new(t.keymaps_hint)
                .small()
                .color(theme::text_muted()),
        );
        let width = ui.min_rect().width();
        if measured.is_none_or(|w| (w - width).abs() > 0.5) {
            ctx.data_mut(|d| d.insert_temp(width_id, width));
            ctx.request_repaint();
        }
    });
    close || resp.should_close()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_columns_hold_about_the_same_number_of_rows() {
        assert_eq!(left_groups(&[]), 0);
        assert_eq!(left_groups(&[5]), 1);
        assert_eq!(left_groups(&[4, 4]), 1);
        assert_eq!(left_groups(&[10, 3, 3, 3, 3]), 1);
        assert_eq!(left_groups(&[3, 3, 3, 3, 10]), 4);
        assert_eq!(left_groups(&[6, 6, 6, 6, 6]), 2);
    }

    #[test]
    fn close_sits_at_the_right_edge_of_the_dialog() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
        let mut edges = (0.0, 0.0);
        // The dialog sizes itself from the previous pass.
        for _ in 0..4 {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let mut out = ctx.run_pass(input, |ctx| {
                show(ctx, true);
            });
            out.textures_delta.clear();
            let (mut close, mut frame) = (0.0_f32, 0.0_f32);
            fn walk(s: &egui::Shape, close: &mut f32, frame: &mut f32) {
                match s {
                    egui::Shape::Text(t) if t.galley.text() == crate::ui::icons::CLOSE => {
                        *close = t.pos.x + t.galley.size().x;
                    }
                    // The dialog's frame: the narrowest wide, filled rect (its shadow is wider).
                    egui::Shape::Rect(r)
                        if r.rect.width() > 500.0
                            && r.rect.width() < 1279.0
                            && r.fill != egui::Color32::TRANSPARENT =>
                    {
                        *frame = if *frame == 0.0 {
                            r.rect.right()
                        } else {
                            frame.min(r.rect.right())
                        };
                    }
                    egui::Shape::Vec(l) => l.iter().for_each(|s| walk(s, close, frame)),
                    _ => {}
                }
            }
            out.shapes
                .iter()
                .for_each(|c| walk(&c.shape, &mut close, &mut frame));
            edges = (close, frame);
        }
        // The icon button's glyph reaches the content's right edge; the dialog's margin lies
        // between the two.
        let gap = edges.1 - edges.0;
        let expected = f32::from(crate::ui::MODAL_MARGIN);
        assert!(
            (gap - expected).abs() <= 2.0,
            "Close ends {gap} pt from the dialog's edge, expected {expected}"
        );
    }

    #[test]
    fn renders_headless_and_closes_on_escape() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
        let run = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut closed = false;
            ctx.run_pass(input, |ctx| closed = show(ctx, true))
                .drop_without_applying_deltas();
            closed
        };
        assert!(!run(vec![]));
        assert!(!run(vec![]));
        let esc = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        assert!(run(vec![esc]));
    }
}
