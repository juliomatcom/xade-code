//! The Settings window: opened from the top bar's gear, searched, edited, saved or cancelled.

use egui::{Key, Modifiers};
use egui_kittest::kittest::Queryable;
use xade::icons;

use crate::support::Xade;

fn t() -> &'static xade::i18n::settings::Strings {
    &xade::i18n::EN.settings
}

fn open(x: &mut Xade) {
    x.ui.get_by_label(icons::SETTINGS).click();
    x.settle();
    assert!(
        x.ui.query_by_label(t().sm_save).is_some(),
        "the window is open"
    );
}

/// Searches for the one setting `word wrap` and flips its checkbox.
fn flip_word_wrap(x: &mut Xade) {
    // The search box has the focus as the window opens.
    x.type_text("word wrap");
    assert!(
        x.ui.query_by_label("word_wrap").is_some(),
        "its row is listed"
    );
    assert!(
        x.ui.query_by_label("show_whitespace").is_none(),
        "the search drops the others"
    );
    x.ui.get_by_label(t().sm_enabled).click();
    x.settle();
}

#[test]
fn save_applies_and_writes_the_changed_setting() {
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    open(&mut x);
    flip_word_wrap(&mut x);
    x.ui.get_by_label(t().sm_save).click();
    x.settle();
    assert!(x.ui.query_by_label(t().sm_save).is_none(), "Save closes it");
    x.wait_until("settings.json to hold the change", |x| {
        x.read_data("settings.json")
            .is_some_and(|text| text.contains("\"word_wrap\": false"))
    });
}

#[test]
fn cancel_and_escape_leave_the_file_alone() {
    let mut x = Xade::start_with_settings([1280.0, 800.0], r#"{"word_wrap": true}"#);
    open(&mut x);
    flip_word_wrap(&mut x);
    x.ui.get_by_label(t().sm_cancel).click();
    x.settle();
    assert!(
        x.ui.query_by_label(t().sm_save).is_none(),
        "Cancel closes it"
    );
    open(&mut x);
    flip_word_wrap(&mut x);
    // The first Escape clears the search, the second closes the window.
    x.press(Modifiers::NONE, Key::Escape);
    x.press(Modifiers::NONE, Key::Escape);
    assert!(
        x.ui.query_by_label(t().sm_save).is_none(),
        "Escape closes it"
    );
    assert_eq!(
        x.read_data("settings.json").as_deref(),
        Some(r#"{"word_wrap": true}"#)
    );
}

/// The body text size the app draws with.
fn body_size(x: &Xade) -> f32 {
    x.ui.ctx.global_style().text_styles[&egui::TextStyle::Body].size
}

#[test]
fn zoom_shortcuts_change_the_text_size_and_write_only_font_size() {
    let mut x = Xade::start_with_settings(
        [1280.0, 800.0],
        "{\n  \"word_wrap\": true,\n  \"font_size\": 13.5,\n  \"mine\": [1]\n}\n",
    );
    let zoom = x.ui.ctx.zoom_factor();
    assert_eq!(body_size(&x), 13.5);
    // Cmd+= zooms in by a point; egui's own page zoom stays out of it.
    x.press(Modifiers::COMMAND, Key::Equals);
    assert_eq!(body_size(&x), 14.5);
    x.press(Modifiers::COMMAND, Key::Equals);
    assert_eq!(body_size(&x), 15.5);
    x.wait_until("settings.json to hold the zoomed size", |x| {
        x.read_data("settings.json")
            .is_some_and(|text| text.contains("\"font_size\": 15.5"))
    });
    assert_eq!(
        x.read_data("settings.json").unwrap(),
        "{\n  \"word_wrap\": true,\n  \"font_size\": 15.5,\n  \"mine\": [1]\n}\n",
        "only font_size changed"
    );
    x.press(Modifiers::COMMAND, Key::Minus);
    assert_eq!(body_size(&x), 14.5);
    x.press(Modifiers::COMMAND, Key::Num0);
    assert_eq!(body_size(&x), 13.5);
    x.wait_until("settings.json to hold the default size again", |x| {
        x.read_data("settings.json")
            .is_some_and(|text| text.contains("\"font_size\": 13.5"))
    });
    // Let the file watcher read the file back: the size stays.
    x.press(Modifiers::COMMAND, Key::Equals);
    x.wait_until("settings.json to hold the last size", |x| {
        x.read_data("settings.json")
            .is_some_and(|text| text.contains("\"font_size\": 14.5"))
    });
    assert_eq!(body_size(&x), 14.5);
    assert_eq!(x.ui.ctx.zoom_factor(), zoom, "the page zoom is untouched");
}

#[test]
fn zoom_stops_at_the_ends_of_the_range_without_writing() {
    let max = 28.0;
    let mut x = Xade::start_with_settings([1280.0, 800.0], "{\"font_size\": 28, \"mine\": 1}");
    assert_eq!(body_size(&x), max);
    let before = x.read_data("settings.json");
    x.press(Modifiers::COMMAND, Key::Equals);
    assert_eq!(body_size(&x), max);
    // The file is only written for a change; give a stray write time to show.
    std::thread::sleep(std::time::Duration::from_millis(200));
    x.settle();
    assert_eq!(x.read_data("settings.json"), before);
}

/// Opens the top-left menu's Theme submenu.
fn open_theme_menu(x: &mut Xade) {
    x.ui.get_by_label(icons::MENU).click();
    x.settle();
    x.ui.get_by_label_contains(&icons::with(
        icons::THEME,
        xade::i18n::EN.windows.menu_theme,
    ))
    .click();
    x.settle();
}

#[test]
fn theme_menu_lists_every_mode_and_a_click_applies_it() {
    let mut x = Xade::start_with_settings([1280.0, 800.0], "{}");
    open_theme_menu(&mut x);
    let s = t();
    for name in [
        s.theme_dark,
        s.theme_light,
        s.theme_abyss,
        s.theme_sunset,
        s.theme_blood,
        s.theme_circuit,
    ] {
        assert!(x.ui.query_by_label(name).is_some(), "{name} is listed");
    }
    assert!(
        x.ui.query_by_label(s.theme_custom).is_none(),
        "Custom is listed only once there is one"
    );
    // The preview is painted, never applied: looking at a theme changes nothing.
    x.ui.get_by_label(s.theme_abyss).hover();
    x.settle();
    assert!(
        x.read_data("settings.json")
            .is_none_or(|text| !text.contains("\"abyss\"")),
        "hovering a row does not switch the theme"
    );
    x.ui.get_by_label(s.theme_light).click();
    x.settle();
    x.wait_until("settings.json to hold the clicked theme", |x| {
        x.read_data("settings.json")
            .is_some_and(|text| text.contains("\"theme_mode\": \"light\""))
    });
}

#[test]
fn the_theme_is_picked_from_a_list_and_saved() {
    let mut x = Xade::start_with_settings([1280.0, 800.0], r#"{"theme_mode": "dark"}"#);
    open(&mut x);
    x.type_text("theme_mode");
    assert!(
        x.ui.query_by_label(t().theme_light).is_none(),
        "the themes show only once the list is open"
    );
    // The window's own list is drawn last, over the top bar's.
    x.ui.get_all_by_role(egui::accesskit::Role::ComboBox)
        .last()
        .unwrap()
        .click();
    x.settle();
    x.ui.get_by_label(t().theme_light).click();
    x.settle();
    x.ui.get_by_label(t().sm_save).click();
    x.settle();
    x.wait_until("settings.json to hold the picked theme", |x| {
        x.read_data("settings.json")
            .is_some_and(|text| text.contains("\"theme_mode\": \"light\""))
    });
}
