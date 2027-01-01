//! The very first launch: a new data folder and no Xade session yet, by what the computer has.
#![allow(clippy::expect_used)]

use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use xade_core::{ProviderId, SessionOrigin};

use crate::support::{History, Xade};

const PAST: History = &[(
    "Fix the login form",
    &[
        (xade_core::Role::User, "Fix the login form"),
        (xade_core::Role::Assistant, "Fixed."),
    ],
)];

/// What the top bar button called `name` shows and whether it can be clicked.
fn button(x: &Xade, name: &str) -> (String, bool) {
    let mut all = x.ui.query_all_by_role_and_label(Role::Button, name);
    let node = all.next().expect("the button");
    (
        node.value().unwrap_or_default(),
        !node.accesskit_node().is_disabled(),
    )
}

fn click(x: &mut Xade, name: &str) {
    let mut all = x.ui.query_all_by_role_and_label(Role::Button, name);
    all.next().expect("the button").click();
}

fn wait_for_guide(x: &mut Xade) {
    x.wait_for("the Get started guide", |ui| {
        let welcome = xade::i18n::EN.windows.guide_welcome;
        ui.query_by_label(welcome).is_some()
    });
    x.settle();
    let notes = xade::i18n::EN.app.whats_new_title;
    assert!(
        x.ui.query_by_label(notes).is_none(),
        "a new install has no release notes to show"
    );
}

/// From an open folder: one click starts a solo session on `solo`, and the team button, with no
/// team saved, offers one that starts as it is, with members on `team`.
fn both_buttons_start(x: &mut Xade, solo: &str, team: &[ProviderId]) {
    let w = &xade::i18n::EN.windows;
    let open = |x: &Xade| {
        (
            x.ui.state().sessions.len(),
            x.ui.state().multi_sessions.len(),
        )
    };
    let before = open(x).0;
    assert_eq!(button(x, w.top_new_session), (solo.to_owned(), true));
    click(x, w.top_new_session);
    x.wait_until("a solo session", |x| open(x) == (before + 1, 0));
    x.settle();

    let (label, enabled) = button(x, w.top_team);
    assert!(label.contains(w.top_new_team) && enabled, "{label}");
    assert!(
        x.ui.query_by_label(w.top_team_menu).is_none(),
        "no saved team to choose"
    );
    click(x, w.top_team);
    x.settle();
    click(x, w.mm_start);
    x.wait_until("a team session", |x| open(x).1 == 1);
    let app = x.ui.state();
    let members = app.multi_sessions.values().flat_map(|vm| &vm.member_ids);
    let mut on: Vec<_> = members
        .map(|id| app.sessions[id].session.provider_id)
        .collect();
    on.sort_by_key(|p| *p as u8);
    assert_eq!(on, team);
}

/// No CLI: the guide tells how to install and sign in, and neither button can start anything,
/// with a folder open or not.
#[test]
fn a_first_launch_with_no_cli_shows_how_to_install_one() {
    let w = &xade::i18n::EN.windows;
    for open in [false, true] {
        let mut x = Xade::start_first_time(None, None, open);
        wait_for_guide(&mut x);
        for text in [
            "curl -fsSL https://claude.ai/install.sh | bash",
            "claude auth login",
            "codex login",
            w.guide_check_again,
        ] {
            assert!(
                x.ui.query_by_label_contains(text).is_some(),
                "the guide lacks {text:?}"
            );
        }
        assert!(
            x.ui.query_by_label_contains(w.guide_open_folder).is_none(),
            "nothing to open a folder with yet"
        );
        assert_eq!(
            button(&x, w.top_new_session),
            (w.top_new_session.to_owned(), false)
        );
        assert!(!button(&x, w.top_team).1);
        assert!(x.ui.query_by_label(w.top_solo_menu).is_none());
        assert!(x.ui.state().sessions.is_empty());
    }
}

/// One CLI: the guide says it is ready and offers a folder; in one, both buttons start on it.
#[test]
fn a_first_launch_with_one_cli_is_ready_to_start() {
    let w = &xade::i18n::EN.windows;
    let mut x = Xade::start_first_time(Some(&[]), None, false);
    wait_for_guide(&mut x);
    assert!(x
        .ui
        .query_by_label_contains("Ready: Claude Code.")
        .is_some());
    assert!(x.ui.query_by_label_contains(w.guide_open_folder).is_some());
    assert_eq!(
        button(&x, w.top_new_session),
        ("Fake model".to_owned(), false),
        "no folder yet"
    );

    let mut x = Xade::start_first_time(Some(&[]), None, true);
    x.wait_until_open();
    both_buttons_start(
        &mut x,
        "Fake model",
        &[ProviderId::Claude, ProviderId::Claude],
    );

    // Any CLI will do, not only the first of the list.
    let mut x = Xade::start_first_time(None, Some(&[]), true);
    x.wait_until_open();
    both_buttons_start(
        &mut x,
        "Codex model",
        &[ProviderId::Codex, ProviderId::Codex],
    );
}

/// Several CLIs: the first one is the solo button's, the picker lists them all and a new team
/// mixes them.
#[test]
fn a_first_launch_with_several_clis_offers_them_all() {
    let w = &xade::i18n::EN.windows;
    let mut x = Xade::start_first_time(Some(&[]), Some(&[]), false);
    wait_for_guide(&mut x);
    assert!(x
        .ui
        .query_by_label_contains("Ready: Claude Code, Codex.")
        .is_some());

    let mut x = Xade::start_first_time(Some(&[]), Some(&[]), true);
    x.wait_until_open();
    click(&mut x, w.top_solo_menu);
    x.settle();
    for cli in ["Fake", "Fake Codex", "Local AI"] {
        assert!(
            x.ui.query_by_role_and_label(Role::Button, cli).is_some(),
            "the picker lacks {cli}"
        );
    }
    x.ui.key_press(egui::Key::Escape);
    x.settle();
    both_buttons_start(
        &mut x,
        "Fake model",
        &[ProviderId::Claude, ProviderId::Codex],
    );
}

/// A CLI used before Xade: its sessions are listed with a way to open a folder, and solo
/// sessions start on the CLI used last, not the first one of the list.
#[test]
fn a_first_launch_brings_in_the_sessions_a_cli_already_has() {
    let w = &xade::i18n::EN.windows;
    // In one CLI only, then in both.
    for (claude, from) in [
        (&[][..], &[ProviderId::Codex][..]),
        (PAST, &[ProviderId::Claude, ProviderId::Codex]),
    ] {
        let mut x = Xade::start_first_time(Some(claude), Some(PAST), false);
        x.wait_until("the past sessions", |x| {
            let cards = &x.ui.state().home.cards;
            cards.len() == from.len()
                && from
                    .iter()
                    .all(|id| cards.iter().any(|card| card.provider_id == *id))
        });
        x.settle();
        let cards = &x.ui.state().home.cards;
        assert!(cards.iter().all(|card| card.origin != SessionOrigin::Xade));
        assert!(x.ui.query_by_label(w.guide_welcome).is_none());
        assert!(
            x.ui.query_by_label_contains(w.guide_open_folder).is_some(),
            "the page says what the buttons wait for"
        );
    }

    let mut x = Xade::start_first_time(Some(&[]), Some(PAST), true);
    x.wait_until_open();
    x.wait_until("the past session", |x| !x.ui.state().home.cards.is_empty());
    x.settle();
    let first = x.ui.state().sessions.values().next();
    assert_eq!(
        first.map(|vm| vm.session.provider_id),
        Some(ProviderId::Codex),
        "`xade <path>` starts on the CLI used last too"
    );
    assert!(x.ui.query_by_label_contains(w.guide_open_folder).is_none());
    both_buttons_start(
        &mut x,
        "Codex model",
        &[ProviderId::Claude, ProviderId::Codex],
    );
}

/// The model picked beside the solo button is still there after a restart, with no message sent.
#[test]
fn the_solo_pick_survives_a_restart() {
    let w = &xade::i18n::EN.windows;
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    x.wait_until_open();
    assert_eq!(button(&x, w.top_new_session).0, "Fake model");
    click(&mut x, w.top_solo_menu);
    x.settle();
    click(&mut x, "Fake thinker");
    x.settle();
    assert_eq!(button(&x, w.top_new_session).0, "Fake thinker");

    let mut x = x.restart([1280.0, 800.0]);
    x.wait_until("the pick", |x| {
        button(x, w.top_new_session).0 == "Fake thinker"
    });
}
