//! Sessions the provider already had: they load from history and can be continued.

use egui_kittest::kittest::Queryable;
use xade::icons;
use xade_core::Role;

use crate::support::Xade;

/// A past conversation shows on Home; clicking it opens the session with its messages, and a new
/// prompt continues it.
#[test]
fn a_session_from_history_loads_and_can_be_continued() {
    let history: &[(&str, &[(Role, &str)])] = &[(
        "Fix the login bug",
        &[
            (Role::User, "why is login failing"),
            (Role::Assistant, "The token expires too early."),
        ],
    )];
    let mut x = Xade::start_with(&[("README.md", "hi")], [1280.0, 800.0], history);

    x.ui.get_by_label(&icons::with(icons::HOME, xade::i18n::EN.windows.top_home))
        .click();
    x.wait_for("the imported session on Home", |ui| {
        ui.query_by_label_contains("The token expires too early.")
            .is_some()
    });

    x.ui.get_by_label_contains("The token expires too early.")
        .click();
    x.wait_for("the session's messages", |ui| {
        ui.query_by_label("why is login failing").is_some()
    });
    assert!(x
        .ui
        .query_by_label("The token expires too early.")
        .is_some());

    x.write_where("why is login failing", "and the refresh token?");
    x.press(egui::Modifiers::COMMAND, egui::Key::Enter);
    x.wait_for("the reply to the follow-up", |ui| {
        ui.query_by_label("Echo with rich output note: and the refresh token?")
            .is_some()
    });
    assert!(
        x.ui.query_by_label("why is login failing").is_some(),
        "the history stays above the new messages"
    );
}

/// The sidebar lists three recent sessions of a project; its small button loads five more, and
/// goes away once every one is listed.
#[test]
fn the_sidebar_loads_more_recent_sessions_on_request() {
    let titles: Vec<String> = (0..10).map(|n| format!("Old chat {n}")).collect();
    let messages: &[(Role, &str)] = &[(Role::User, "hello"), (Role::Assistant, "hi")];
    let history: Vec<(&str, &[(Role, &str)])> =
        titles.iter().map(|t| (t.as_str(), messages)).collect();
    let mut x = Xade::start_with(&[], [1280.0, 800.0], &history);
    let more = xade::i18n::EN.windows.sidebar_show_more;

    // 3, then 8, then all 10.
    for _ in 0..2 {
        x.wait_for("the button to load more", |ui| {
            ui.query_by_label(more).is_some()
        });
        x.ui.get_by_label(more).click();
        x.settle();
    }
    x.wait_for("every session listed", |ui| {
        ui.query_by_label(more).is_none()
    });
}
