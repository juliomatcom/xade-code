//! Rich chat output: a streamed turn draws its SVG and canvas as soon as their blocks close,
//! loads a picture from the workspace, and leaves other code as code.

#![allow(clippy::unwrap_used)]

use std::io::Cursor;
use std::time::Duration;

use egui::{Key, Modifiers};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use xade::App;

use crate::fake_provider::{RICH_CHUNKS, RICH_PROMPT};
use crate::support::Xade;

fn shown(ui: &Harness<'static, App>, label: &str) -> usize {
    ui.query_all_by_label(label).count()
}

fn png() -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(40, 20, image::Rgba([20, 140, 220, 255]))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

#[test]
fn a_streamed_turn_draws_its_visuals_as_they_complete() {
    // Tall enough that every block is on screen: only those load.
    let mut x = Xade::start(&[], [1280.0, 1600.0]);
    x.write_file("chart.png", &png());
    x.write(RICH_PROMPT);
    x.send(Modifiers::COMMAND, Key::Enter);

    // The provider waits for `advance` between chunks, so each state holds until seen.
    assert_eq!(RICH_CHUNKS.len(), 3);
    x.wait_for("the SVG being drawn", |ui| {
        shown(ui, xade::i18n::EN.chat.rich_drawing_visual) == 1
    });
    assert_eq!(shown(&x.ui, xade::i18n::EN.chat.rich_show_source), 0);

    x.advance();
    // The first visual drawn: see `wait_up_to`.
    x.wait_up_to(
        Duration::from_secs(30),
        "the closed SVG and the canvas being built",
        |ui| {
            shown(
                ui,
                &(xade::i18n::EN.chat.rich_building_canvas_titled)("Demo App"),
            ) == 1
                && shown(ui, xade::i18n::EN.chat.rich_zoom) == 1
        },
    );
    assert_eq!(shown(&x.ui, xade::i18n::EN.chat.rich_drawing_visual), 0);
    assert_eq!(shown(&x.ui, xade::i18n::EN.chat.rich_show_source), 1);
    assert_eq!(shown(&x.ui, xade::i18n::EN.chat.rich_canvas_badge), 0);

    x.advance();
    x.wait_for("the canvas card while the turn still runs", |ui| {
        shown(ui, xade::i18n::EN.chat.rich_canvas_badge) == 1
    });
    assert_eq!(
        shown(
            &x.ui,
            &(xade::i18n::EN.chat.rich_building_canvas_titled)("Demo App")
        ),
        0
    );

    x.advance();
    x.wait_for("the finished message with its picture", |ui| {
        // The SVG and the picture, both loaded.
        shown(ui, xade::i18n::EN.chat.rich_zoom) == 2 && shown(ui, "chart") == 1
    });
    assert_eq!(shown(&x.ui, xade::i18n::EN.chat.rich_loading_image), 0);
    assert!(x
        .ui
        .query_by_label_contains(&(xade::i18n::EN.chat.rich_image_failed)(""))
        .is_none());
    assert_eq!(shown(&x.ui, "Demo App"), 1);
    // One card only: the `html` block stays code. Its actions live in the "…" menu.
    assert_eq!(shown(&x.ui, xade::i18n::EN.chat.rich_canvas_badge), 1);
    assert_eq!(shown(&x.ui, xade::i18n::EN.chat.rich_open_in_browser), 0);
    assert_eq!(shown(&x.ui, xade::i18n::EN.chat.rich_show_source), 1);
    x.ui.get_by_label(xade::i18n::EN.chat.rich_more).click();
    x.ui.run_steps(2);
    assert_eq!(shown(&x.ui, xade::i18n::EN.chat.rich_open_in_browser), 1);
    assert_eq!(shown(&x.ui, xade::i18n::EN.chat.rich_show_source), 2);
}
