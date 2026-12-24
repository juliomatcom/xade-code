//! Multi-session end-to-end flow: create a team via the modal, address one member with
//! `@handle:`, verify two-channel separation on the Team feed and broadcast delivery to the
//! other teammate, and confirm the Multi-Session card persists on Home.

use egui::{Key, Modifiers};
use egui_kittest::kittest::Queryable;
use xade::icons;

use crate::support::Xade;

#[test]
fn create_multi_session_send_targeted_broadcast_and_persist_card() {
    let mut x = Xade::start(&[("README.md", "hi")], [1280.0, 800.0]);

    // Open the "New Multi-Session" modal from the top bar and launch the default 2-model team.
    x.ui.get_by_label(xade::i18n::EN.windows.top_multi).click();
    x.settle();
    x.wait_for("the New Multi-Session modal", |ui| {
        ui.query_by_label(xade::i18n::EN.windows.mm_title_new)
            .is_some()
    });
    x.ui.get_by_label(xade::i18n::EN.windows.mm_start).click();
    x.settle();

    x.wait_for("the composite Multi-Session window", |ui| {
        ui.query_by_label(xade::i18n::EN.windows.multi_tab_team)
            .is_some()
            && ui.get_all_by_label("@fake-model-1").next().is_some()
    });

    // Send a targeted prompt to @fake-model-1 that produces both private text and a <broadcast>.
    x.write_where(
        xade::i18n::EN.windows.multi_tab_team,
        "@fake-model-1: TRIGGER_BROADCAST",
    );
    x.press(Modifiers::COMMAND, Key::Enter);

    // Combined Team view shows all responses together (@fake-model-1's reply, its distinct
    // model-to-model broadcast container, and @fake-model-2's reply to that broadcast).
    x.wait_for("combined responses and broadcast in the Team view", |ui| {
        ui.query_by_label_contains("Private note to user.")
            .is_some()
            && ui
                .query_by_label_contains("Plan ready from teammate")
                .is_some()
            && ui
                .query_by_label(xade::i18n::EN.windows.multi_model_to_model)
                .is_some()
            && ui
                .query_by_label_contains("Received team broadcast!")
                .is_some()
    });

    // Usage stats belong to one session: the Team tab adds none (the startup session is a tab
    // of the same window, out of sight).
    let stats = "in 0 \u{b7} out 0 \u{b7} cache 0";
    assert_eq!(x.ui.query_all_by_label(stats).count(), 0);

    // Click the @fake-model-1 tab (on the same row as the "Team" tab) and check that its private
    // note is shown in its own transcript.
    let tab_y =
        x.ui.get_by_label(xade::i18n::EN.windows.multi_tab_team)
            .rect()
            .center()
            .y;
    let tab1 =
        x.ui.get_all_by_label("@fake-model-1")
            .find(|n| n.rect().y_range().contains(tab_y))
            .expect("@fake-model-1 tab");
    tab1.click();
    x.settle();
    x.wait_for("@fake-model-1 private reply", |ui| {
        ui.query_by_label_contains("Private note to user.")
            .is_some()
            && ui.query_all_by_label(stats).count() == 1
    });

    // Switch to @fake-model-2 and confirm the broadcast was routed to it and produced a turn.
    let tab2 =
        x.ui.get_all_by_label("@fake-model-2")
            .find(|n| n.rect().y_range().contains(tab_y))
            .expect("@fake-model-2 tab");
    tab2.click();
    x.settle();
    x.wait_for("@fake-model-2 reply to the broadcast", |ui| {
        ui.query_by_label_contains("Received team broadcast!")
            .is_some()
    });

    // Close the Multi-Session window, switch to Home, verify the Multi-Session appears as a single
    // card (latest team message preview + member handles) without leaking member sessions, then
    // reopen it from Home and verify SQLite round-trip of the team feed and member transcripts.
    x.press(Modifiers::COMMAND, Key::W);
    x.wait_for("Multi-Session window closed", |ui| {
        ui.query_by_label(xade::i18n::EN.windows.multi_tab_team)
            .is_none()
    });

    x.ui.get_by_label(&icons::with(icons::HOME, xade::i18n::EN.windows.top_home))
        .click();
    x.settle();
    x.wait_for("Multi-Session card on Home", |ui| {
        ui.query_by_label_contains("Plan ready from teammate")
            .is_some()
            && ui
                .query_by_label_contains("@fake-model-1 \u{00B7} @fake-model-2")
                .is_some()
    });
    assert!(
        x.ui.query_by_label_contains("Private note to user.")
            .is_none(),
        "member sessions must not appear as standalone cards on Home"
    );

    x.ui.get_by_label_contains("Plan ready from teammate")
        .click();
    x.settle();
    x.wait_for("reopened Multi-Session Team feed", |ui| {
        ui.query_by_label(xade::i18n::EN.windows.multi_tab_team)
            .is_some()
            && ui
                .query_by_label_contains("Plan ready from teammate")
                .is_some()
    });
    let reopened_tab_y =
        x.ui.get_by_label(xade::i18n::EN.windows.multi_tab_team)
            .rect()
            .center()
            .y;
    x.ui.get_all_by_label("@fake-model-2")
        .find(|n| n.rect().y_range().contains(reopened_tab_y))
        .expect("reopened @fake-model-2 tab")
        .click();
    x.settle();
    x.wait_for("reopened @fake-model-2 transcript", |ui| {
        ui.query_by_label_contains("Received team broadcast!")
            .is_some()
    });
}

/// A broadcast addressed to one teammate reaches that member only: the Team feed names both
/// ends, the target answers, and the third member is never prompted.
#[test]
fn a_directed_broadcast_reaches_only_its_target() {
    let mut x = Xade::start(&[("README.md", "hi")], [1280.0, 800.0]);
    x.ui.get_by_label(xade::i18n::EN.windows.top_multi).click();
    x.settle();
    x.wait_for("the New Multi-Session modal", |ui| {
        ui.query_by_label(xade::i18n::EN.windows.mm_title_new)
            .is_some()
    });
    // The default team has two members; a third makes "only the target" mean something.
    // The button's label also appears inside a longer hint; the button is the later match.
    x.ui.get_all_by_label_contains(xade::i18n::EN.windows.mm_add_model)
        .last()
        .expect("the add-model button")
        .click();
    x.settle();
    x.ui.get_by_label(xade::i18n::EN.windows.mm_start).click();
    x.settle();
    x.wait_for("the three-member Team window", |ui| {
        ui.query_by_label(xade::i18n::EN.windows.multi_tab_team)
            .is_some()
            && ui.get_all_by_label("@fake-model-3").next().is_some()
    });

    x.write_where(
        xade::i18n::EN.windows.multi_tab_team,
        "@fake-model-1: TRIGGER_DIRECT",
    );
    x.press(Modifiers::COMMAND, Key::Enter);
    let label = (xade::i18n::EN.windows.multi_to_members)("fake-model-1", "@fake-model-2");
    x.wait_for("the directed message on the Team feed", |ui| {
        ui.query_by_label(label.as_str()).is_some()
            && ui.query_by_label_contains("Direct plan for two").is_some()
            && ui
                .query_by_label_contains("Received direct message!")
                .is_some()
    });

    // The target was told it was a direct message; the third member was never prompted at all.
    let prompts = x.prompts();
    assert_eq!(
        prompts
            .iter()
            .filter(|p| p.contains("Direct message from @fake-model-1 (only you see this)"))
            .count(),
        1
    );
    assert!(
        !prompts.iter().any(|p| p.contains("You are @fake-model-3")),
        "an unaddressed member is not woken"
    );
    assert!(x
        .ui
        .query_by_label((xade::i18n::EN.windows.multi_to_team)("fake-model-1").as_str())
        .is_none());
}

/// A broadcast emitted before more work reaches the teammate once, only when the turn ends, with
/// a digest naming the file changed and committed during that turn.
#[test]
fn a_turn_broadcast_digest_reaches_the_teammate_only_after_the_turn_ends() {
    use crate::fake_provider::{TURN_DIGEST_BROADCAST, TURN_DIGEST_PROMPT};
    let en = &xade::i18n::EN;
    let mut x = Xade::start(&[("README.md", "hi")], [1280.0, 800.0]);
    assert!(
        x.git(&["init", "-q"]) && x.git(&["add", "-A"]) && x.git(&["commit", "-qm", "init"]),
        "git is needed for this flow"
    );
    x.ui.get_by_label(en.windows.top_multi).click();
    x.settle();
    x.ui.get_by_label(en.windows.mm_start).click();
    x.settle();
    x.wait_for("the Team window", |ui| {
        ui.query_by_label(en.windows.multi_tab_team).is_some()
    });

    x.write_where(
        en.windows.multi_tab_team,
        &format!("@fake-model-1: {TURN_DIGEST_PROMPT}"),
    );
    x.send(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the mid-turn broadcast in the Team feed", |ui| {
        ui.query_by_label_contains(TURN_DIGEST_BROADCAST).is_some()
    });
    // The teammate is not prompted while the sender's turn is still running.
    assert_eq!(x.prompts().len(), 1, "teammate woke mid-turn");

    x.advance();
    x.wait_for("the teammate's reply", |ui| {
        ui.query_all_by_label_contains("Received team broadcast!")
            .next()
            .is_some()
    });
    x.wait_until("the teammate's single prompt", |x| x.prompts().len() >= 2);
    let prompts = x.prompts();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    let digest = "[Changed in the workspace during @fake-model-1's turn: A committed.txt]";
    assert_eq!(
        prompts.iter().filter(|p| p.contains(digest)).count(),
        1,
        "{prompts:?}"
    );
    assert!(prompts[1].contains(digest) && prompts[1].contains(TURN_DIGEST_BROADCAST));
}
