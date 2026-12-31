//! Talking to the model: a prompt goes out and the reply comes back into the window.

use egui::{vec2, Key, Modifiers};
use egui_kittest::kittest::{NodeT, Queryable};

use xade::icons;

use crate::support::{in_content, Xade};

/// Open a workspace, type a prompt, send it with the shortcut: the message shows in the chat and
/// the (mocked) model's reply streams back below it.
#[test]
fn a_prompt_is_sent_and_the_reply_comes_back() {
    let mut x = Xade::start(&[("README.md", "hi")], [1280.0, 800.0]);
    x.write("hello there");
    x.press(Modifiers::COMMAND, Key::Enter);

    x.wait_for("the model's reply", |ui| {
        ui.query_by_label("Echo with rich output note: hello there")
            .is_some()
    });
    assert!(
        !in_content(&x.ui, "hello there").is_empty(),
        "the prompt is in the chat"
    );
}

/// One button under the chat box holds the model and how hard it thinks: picking another model
/// leaves the popup open for its thinking level, and the next prompt runs with both.
#[test]
fn the_next_prompt_runs_with_the_model_and_thinking_level_picked_in_one_popup() {
    use egui::accesskit::Role;
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    x.ui.get_by_role_and_label(Role::ComboBox, "Fake model")
        .click();
    x.settle();
    assert!(
        x.ui.query_by_role(Role::Slider).is_none(),
        "this model has no thinking levels"
    );
    x.ui.get_by_role_and_label(Role::Button, "Fake thinker")
        .click();
    x.settle();
    x.ui.get_by_role(Role::Slider).focus();
    x.settle();
    for _ in 0..3 {
        x.press(Modifiers::NONE, Key::ArrowRight);
    }
    x.press(Modifiers::NONE, Key::Escape);
    assert!(x.ui.query_by_role(Role::Slider).is_none(), "Esc closes it");
    x.ui.get_by_role_and_label(Role::ComboBox, "Fake thinker \u{b7} High");

    x.write("hello there");
    x.press(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the model's reply", |ui| {
        ui.query_by_label("Echo with rich output note: hello there")
            .is_some()
    });
    let last = x.spawned_with_model.lock().unwrap().last().cloned();
    assert_eq!(last, Some(("fake-thinker".into(), xade_core::Effort::High)));
}

/// Opens the model button, now on `current`, lists `provider`'s models from the rail and picks
/// `model`.
fn go_on_with(x: &mut Xade, current: &str, provider: &str, model: &str) {
    use egui::accesskit::Role;
    x.ui.get_by_role_and_label(Role::ComboBox, current).click();
    x.settle();
    x.ui.get_by_role_and_label(Role::Button, provider).click();
    x.settle();
    x.ui.get_by_role_and_label(Role::Button, model).click();
    x.wait_for("the session on the other provider", |ui| {
        ui.query_by_role(Role::Slider).is_none()
            && ui
                .query_by_role_and_label(Role::Button, model)
                .is_some_and(|n| !n.accesskit_node().is_disabled())
            && ui.query_by_role_and_label(Role::ComboBox, model).is_some()
    });
    x.press(Modifiers::NONE, Key::Escape);
}

/// Sends `text` and waits for the `n`th short reply; returns the prompt the provider got.
fn short_reply(x: &mut Xade, text: &str, n: usize) -> String {
    use crate::fake_provider::STICKY_PROMPT;
    x.write(&format!("{STICKY_PROMPT} {text}"));
    x.press(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the reply", |ui| {
        ui.query_all_by_label("Short reply.").count() == n
    });
    x.settle();
    x.prompts().pop().unwrap_or_default()
}

/// The same session goes on with another provider, which is told the conversation; going back
/// resumes the first one's own conversation, which is told only what it missed.
#[test]
fn a_session_goes_on_with_another_provider_and_comes_back() {
    let mut x = Xade::start_with_codex([1280.0, 900.0]);
    short_reply(&mut x, "the door is blue", 1);

    go_on_with(&mut x, "Fake model", "Fake Codex", "Codex model");
    x.wait_for("the note before the message", |ui| {
        ui.query_by_label_contains("Fake Codex gets this conversation")
            .is_some()
    });
    let prompt = short_reply(&mut x, "paint it red", 2);
    assert!(prompt.contains("the door is blue"), "{prompt}");
    assert!(prompt.ends_with("paint it red"), "{prompt}");
    x.ui.get_by_label("Fake \u{2192} Fake Codex");
    assert!(x
        .ui
        .query_by_label_contains("gets this conversation")
        .is_none());

    go_on_with(&mut x, "Codex model", "Fake", "Fake model");
    x.wait_for("the note before the message", |ui| {
        ui.query_by_label_contains("Fake picks up where it left off and gets the 2 messages")
            .is_some()
    });
    let prompt = short_reply(&mut x, "which color?", 3);
    assert!(prompt.contains("paint it red"), "{prompt}");
    assert!(!prompt.contains("the door is blue"), "{prompt}");
    x.ui.get_by_label("Fake Codex \u{2192} Fake");
}

/// Another provider's model leaves the popup open too, and its thinking level is the one used,
/// with the conversation started or not.
#[test]
fn the_thinking_level_picked_right_after_a_provider_change_is_used() {
    use egui::accesskit::Role;
    for started in [false, true] {
        let mut x = Xade::start_with_codex([1280.0, 900.0]);
        if started {
            short_reply(&mut x, "the door is blue", 1);
        }
        x.ui.get_by_role_and_label(Role::ComboBox, "Fake model")
            .click();
        x.settle();
        x.ui.get_by_role_and_label(Role::Button, "Fake Codex")
            .click();
        x.settle();
        x.ui.get_by_role_and_label(Role::Button, "Codex thinker")
            .click();
        x.wait_for("the thinking level of the other model", |ui| {
            ui.query_by_role(Role::Slider)
                .is_some_and(|n| !n.accesskit_node().is_disabled())
        });
        x.ui.get_by_role(Role::Slider).focus();
        x.settle();
        for _ in 0..3 {
            x.press(Modifiers::NONE, Key::ArrowRight);
        }
        x.press(Modifiers::NONE, Key::Escape);
        x.ui.get_by_role_and_label(Role::ComboBox, "Codex thinker \u{b7} High");

        short_reply(&mut x, "paint it red", if started { 2 } else { 1 });
        let last = x.spawned_with_model.lock().unwrap().last().cloned();
        assert_eq!(
            last,
            Some(("codex-thinker".into(), xade_core::Effort::High))
        );
    }
}

/// Nothing was said yet: the first message starts the other provider with nothing to hand over.
#[test]
fn a_new_session_changes_provider_before_its_first_message() {
    let mut x = Xade::start_with_codex([1280.0, 900.0]);
    go_on_with(&mut x, "Fake model", "Fake Codex", "Codex model");
    let prompt = short_reply(&mut x, "hello there", 1);
    assert!(prompt.ends_with("hello there"), "{prompt}");
    assert!(x.ui.query_by_label_contains("\u{2192}").is_none());
}

#[test]
fn the_live_token_rate_and_ttft_stay_after_the_turn_and_clear_on_the_next() {
    use crate::fake_provider::{RATE_PROMPT, RATE_REPLY};
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    x.write(RATE_PROMPT);
    x.send(Modifiers::COMMAND, Key::Enter);

    // TTFT starts ticking before any output arrives.
    x.wait_for("TTFT before the rate", |ui| {
        ui.query_by_label_contains("TTFT").is_some()
            && ui.query_by_label_contains("tok/s").is_none()
    });
    // Once the rate is ready, TTFT stays visible alongside it.
    x.wait_for("both TTFT and the live token rate", |ui| {
        ui.query_by_label_contains("TTFT").is_some()
            && ui.query_by_label_contains("tok/s").is_some()
    });
    // At turn end both readings stay visible, with the rate held as the last reading.
    x.wait_for("the turn end to hold TTFT and the last rate", |ui| {
        ui.query_by_label(RATE_REPLY).is_some()
            && ui.query_by_label_contains("TTFT").is_some()
            && ui.query_by_label_contains("tok/s").is_some()
    });

    // The next prompt clears the held rate until the second turn warms up.
    x.write(RATE_PROMPT);
    x.send(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the held rate to clear for the next turn", |ui| {
        ui.query_by_label_contains("tok/s").is_none()
    });
    x.wait_for("the second turn's TTFT and live rate", |ui| {
        ui.query_by_label_contains("TTFT").is_some()
            && ui.query_by_label_contains("tok/s").is_some()
    });
}

/// The model asks a question with options: they show above the chat box instead of Approve and
/// Deny; picking one sends that answer to the model, and the chat keeps the question with what
/// was answered.
#[test]
fn a_question_from_the_model_is_answered_by_picking_an_option() {
    use crate::fake_provider::ASK_QUESTION_PROMPT;
    use egui::accesskit::Role;
    let (w, c) = (&xade::i18n::EN.windows, &xade::i18n::EN.chat);
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    x.write(ASK_QUESTION_PROMPT);
    x.send(Modifiers::COMMAND, Key::Enter);

    x.wait_for("the question's options", |ui| {
        ui.query_by_role_and_label(Role::RadioButton, "Blue")
            .is_some()
    });
    assert!(x.ui.query_by_label("A cool blue.").is_some());
    assert!(
        x.ui.query_all_by_label_contains(w.session_approve)
            .next()
            .is_none(),
        "a question is answered, not approved"
    );
    x.ui.get_by_role_and_label(Role::RadioButton, "Blue")
        .click();
    x.ui.run_ok();

    x.wait_for("the model's reply to the answer", |ui| {
        ui.query_by_label("answered: Which color?=Blue").is_some()
    });
    assert!(
        x.ui.query_by_role_and_label(Role::RadioButton, "Blue")
            .is_none(),
        "the options go once answered"
    );
    assert!(
        x.ui.query_by_label(c.tool_question).is_some() && x.ui.query_by_label("Blue").is_some(),
        "the chat keeps the question and its answer"
    );
}

/// A background agent outlives the turn: once the reply is in, the chat says an agent is still
/// running and the composer offers Send, not Stop. When the agent ends, the line goes away and
/// the CLI's own follow-up reply comes in.
#[test]
fn a_background_agent_keeps_running_after_the_turn_ends() {
    use crate::fake_provider::{BACKGROUND_DONE, BACKGROUND_LAUNCHED, BACKGROUND_PROMPT};
    let running = (xade::i18n::EN.chat.chat_agents_running)(1);
    let (send, stop) = (
        xade::i18n::EN.chat.composer_send,
        xade::i18n::EN.chat.composer_stop,
    );
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    x.write(BACKGROUND_PROMPT);
    x.send(Modifiers::COMMAND, Key::Enter);

    x.wait_for("the reply and the running agent", |ui| {
        ui.query_by_label(BACKGROUND_LAUNCHED).is_some() && ui.query_by_label(&running).is_some()
    });
    assert!(
        x.ui.query_by_label(stop).is_none(),
        "no Stop while only the agent works"
    );
    // The spinner beside the line repaints forever: frames by count, not until they settle.
    x.ui.get_by_role(egui::accesskit::Role::MultilineTextInput)
        .click();
    x.ui.run_steps(3);
    x.ui.event(egui::Event::Text("next".into()));
    x.ui.run_steps(3);
    assert!(
        x.ui.query_by_label(send).is_some(),
        "Send while only the agent works"
    );

    x.advance();
    x.wait_for("the agent's end and the follow-up reply", |ui| {
        ui.query_by_label(BACKGROUND_DONE).is_some() && ui.query_by_label(&running).is_none()
    });
}

/// Checks still running when the turn ends spin on its card, then turn into their results in
/// place, counted by status on its closed row; the results are saved with the turn.
#[test]
fn background_checks_report_on_the_turns_card() {
    use crate::fake_provider::{BACKGROUND_CHECKS_PROMPT, CHECKS_FOLLOW_UP};
    let t = &xade::i18n::EN.chat;
    let running = (t.checks_count_running)(2);
    let failed = (t.checks_count_failed)(1);
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    x.write(BACKGROUND_CHECKS_PROMPT);
    x.send(Modifiers::COMMAND, Key::Enter);

    // The loading ring repaints forever while the checks run: wait, never settle.
    x.wait_for("both checks running on the card", |ui| {
        ui.query_by_label(&running).is_some()
    });

    x.advance();
    let passed = (t.checks_count_passed)(1);
    x.wait_for("both results", |ui| {
        ui.query_by_label(&passed).is_some() && ui.query_by_label(&failed).is_some()
    });
    x.wait_for("the model's own follow-up", |ui| {
        ui.query_by_label(CHECKS_FOLLOW_UP).is_some()
    });
    x.settle();
    assert!(x.ui.query_by_label(&running).is_none());
    assert_eq!(
        x.ui.query_all_by_label(t.result_show_checks_files).count(),
        1,
        "the same card, not a second one"
    );

    let mut x = x.restart([1280.0, 800.0]);
    x.wait_for("the session card on Home", |ui| {
        ui.query_by_label_contains(CHECKS_FOLLOW_UP).is_some()
    });
    x.ui.get_by_label_contains(CHECKS_FOLLOW_UP).click();
    x.settle();
    // A pass from before this launch is out of date.
    let old = (t.checks_count_out_of_date)(1);
    x.wait_for("the saved results", |ui| {
        ui.query_by_label(&old).is_some() && ui.query_by_label(&failed).is_some()
    });
}

/// A clean turn that edits Markdown through Bash without checking it gets an automatic
/// `xade check` row on its card; the model is not sent another turn.
#[test]
fn a_bash_markdown_edit_is_auto_checked_on_the_card() {
    use crate::fake_provider::{AUTO_CHECK_DOC_PROMPT, AUTO_CHECK_DOC_REPLIED};
    let t = &xade::i18n::EN.chat;
    let passed = (t.checks_count_passed)(1);
    let mut x = Xade::start(&[("README.md", "# Old\n")], [1280.0, 800.0]);
    assert!(
        x.git(&["init", "-q"]) && x.git(&["add", "-A"]) && x.git(&["commit", "-q", "-m", "init"]),
        "git is needed for a tracked Bash edit"
    );
    x.write(AUTO_CHECK_DOC_PROMPT);
    x.send(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the automatic check on the card", |ui| {
        ui.query_by_label(&passed).is_some()
            && ui.query_by_label_contains(AUTO_CHECK_DOC_REPLIED).is_some()
    });
    x.ui.get_by_label(t.result_show_checks_files).click();
    x.settle();
    x.wait_for("the automatic check command", |ui| {
        ui.query_by_label_contains("xade check README.md").is_some()
    });
    assert_eq!(x.prompts().len(), 1, "the model is never asked to run it");
}

/// A turn running `xade_check` shows Passed on its card, turns Out of date after a later edit,
/// and a model-reported pass with no matching call stays Not confirmed.
#[test]
fn checks_show_passed_out_of_date_and_not_confirmed() {
    use crate::fake_provider::{
        EDIT_PROMPT, REPORTED_CHECK_PROMPT, REPORTED_CHECK_REPLIED, XADE_CHECK_PROMPT,
        XADE_CHECK_REPLIED,
    };
    let t = &xade::i18n::EN.chat;
    let passed = (t.checks_count_passed)(1);
    let old = (t.checks_count_out_of_date)(1);
    let unconfirmed = (t.checks_count_not_confirmed)(1);
    let mut x = Xade::start(&[], [1280.0, 800.0]);

    x.write(XADE_CHECK_PROMPT);
    x.send(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the passed check on the turn's card", |ui| {
        ui.query_by_label(&passed).is_some()
            && ui.query_by_label_contains(XADE_CHECK_REPLIED).is_some()
    });
    assert_eq!(
        x.ui.query_all_by_label(t.result_show_checks_files).count(),
        1,
        "the turn's card holds its check and changed file"
    );

    x.write(EDIT_PROMPT);
    x.send(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the earlier pass out of date after an edit", |ui| {
        ui.query_by_label(&old).is_some()
    });
    assert!(
        x.ui.query_by_label(&passed).is_none(),
        "the pass is no longer shown as fresh"
    );

    x.write(REPORTED_CHECK_PROMPT);
    x.send(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the unconfirmed reported check", |ui| {
        ui.query_by_label(&unconfirmed).is_some()
            && ui.query_by_label_contains(REPORTED_CHECK_REPLIED).is_some()
    });
    x.settle();
    assert_eq!(
        x.ui.query_all_by_label(t.result_show_checks_files).count(),
        2,
        "the reported check's card is beside the first turn's"
    );
    let last =
        x.ui.get_all_by_label(t.result_show_checks_files)
            .last()
            .expect("the reported check's card arrow");
    last.click();
    x.settle();
    x.wait_for("the row reads Not confirmed", |ui| {
        ui.query_by_label_contains(t.checks_not_confirmed).is_some()
    });
}

/// Clicking a non-green check's Play button runs its real command locally: it fails first, then
/// turns green through "run all" once the file exists, creates no extra model turn, and persists
/// across a restart.
#[cfg(unix)]
#[test]
fn per_check_play_runs_locally_without_a_model_turn_and_persists() {
    use crate::fake_provider::{MIXED_CHECKS_PROMPT, MIXED_CHECKS_REPLIED};
    use std::os::unix::fs::PermissionsExt;
    let t = &xade::i18n::EN.chat;
    let failed = (t.checks_count_failed)(1);
    let one_passed = (t.checks_count_passed)(1);
    let two_passed = (t.checks_count_passed)(2);
    let play_lint = (t.checks_run_local_tip)("lint", "./check.sh");
    let cancel_lint = (t.checks_cancel_local_tip)("lint");
    let marker = std::cell::RefCell::new(std::path::PathBuf::new());
    let mut x = Xade::start_prepared(&[("README.md", "hi\n")], [1280.0, 800.0], |ws| {
        let marker_path = ws.parent().unwrap().join("marker.txt");
        *marker.borrow_mut() = marker_path.clone();
        let script = format!(
            "#!/bin/sh\nsleep 0.3\ntest -f '{}'\n",
            marker_path.display()
        );
        std::fs::write(ws.join("check.sh"), script).unwrap();
        std::fs::set_permissions(ws.join("check.sh"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        for args in [
            &["init", "-q"][..],
            &["config", "user.name", "t"][..],
            &["config", "user.email", "t@t"][..],
            &["add", "."][..],
            &["-c", "commit.gpgsign=false", "commit", "-qm", "init"][..],
        ] {
            assert!(std::process::Command::new("git")
                .arg("-C")
                .arg(ws)
                .args(args)
                .status()
                .unwrap()
                .success());
        }
    });
    let marker = marker.into_inner();

    x.write(MIXED_CHECKS_PROMPT);
    x.send(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the mixed checks card", |ui| {
        ui.query_by_label(&failed).is_some()
            && ui.query_by_label(&one_passed).is_some()
            && ui.query_by_label_contains(MIXED_CHECKS_REPLIED).is_some()
    });
    x.ui.get_by_label(t.result_show_checks_files).click();
    x.wait_for("the Play button on the failed check", |ui| {
        ui.query_by_label(&play_lint).is_some() && ui.query_by_label(t.checks_fix_failed).is_some()
    });

    // The real command fails while marker.txt is missing.
    x.ui.get_by_label(&play_lint).click();
    x.wait_for("the local check spinner", |ui| {
        ui.query_by_label(&cancel_lint).is_some() && ui.query_by_label(&play_lint).is_none()
    });
    x.wait_for("the failed local run to finish", |ui| {
        ui.query_by_label(&play_lint).is_some() && ui.query_by_label(&cancel_lint).is_none()
    });
    assert!(x.ui.query_by_label(&failed).is_some());
    assert_eq!(x.prompts().len(), 1, "no model turn for the local run");

    // Let the newly shown "Last updated" footer settle layout/scroll before clicking Play again.
    x.ui.run_steps(2);
    // Creating the marker outside the workspace makes the closed row's "run all" pass in place.
    std::fs::write(&marker, b"ok").unwrap();
    x.ui.get_by_label(t.checks_run_all_tip).click();
    x.wait_for("the run-all check spinner", |ui| {
        ui.query_by_label(&cancel_lint).is_some()
            || (ui.query_by_label(&two_passed).is_some() && ui.query_by_label(&failed).is_none())
    });
    x.wait_for("the local rerun to turn the row green", |ui| {
        ui.query_by_label(&two_passed).is_some() && ui.query_by_label(&failed).is_none()
    });
    assert_eq!(x.prompts().len(), 1, "no extra model turn was created");
    assert!(x.ui.query_by_label(&play_lint).is_none());
    x.wait_for("run all to leave once everything is green", |ui| {
        ui.query_by_label(t.checks_run_all_tip).is_none()
            && ui.query_by_label(t.checks_cancel_all_tip).is_none()
    });
    assert_eq!(
        x.ui.query_all_by_label(t.result_hide_checks_files).count(),
        1,
        "the local run updated the existing card without adding a second one"
    );

    // The local result persists across a restart.
    let mut x = x.restart([1280.0, 800.0]);
    x.wait_for("the session card on Home", |ui| {
        ui.query_by_label_contains(MIXED_CHECKS_REPLIED).is_some()
    });
    x.ui.get_by_label_contains(MIXED_CHECKS_REPLIED).click();
    x.wait_for("the saved local pass after restart", |ui| {
        ui.query_by_label(&two_passed).is_some()
    });
}

/// A session whose process exits while checks run shows them stopped, never spinning.
#[test]
fn background_checks_stop_with_their_session() {
    use crate::fake_provider::DROPPED_CHECKS_PROMPT;
    let t = &xade::i18n::EN.chat;
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    x.write(DROPPED_CHECKS_PROMPT);
    x.send(Modifiers::COMMAND, Key::Enter);
    let running = (t.checks_count_running)(2);
    x.wait_for("the running checks", |ui| {
        ui.query_by_label(&running).is_some()
    });

    x.advance();
    let stopped = (t.checks_count_stopped)(2);
    x.wait_for("both checks stopped", |ui| {
        ui.query_by_label(&stopped).is_some()
    });
    x.settle();
    assert!(x.ui.query_by_label(&running).is_none());
}

/// A finished turn's card never disappears when the model later wakes up autonomously and runs a
/// Bash command; if the autonomous follow-up edits files, it gets its own next card that stays
/// separate across restart.
#[test]
fn background_checks_card_stays_visible_during_autonomous_followup() {
    use crate::fake_provider::{
        FOLLOW_UP_BASH_CHECKS_PROMPT, FOLLOW_UP_BASH_REPLY, FOLLOW_UP_STREAMING,
    };
    let t = &xade::i18n::EN.chat;
    let running = (t.checks_count_running)(2);
    let passed = (t.checks_count_passed)(1);
    let failed = (t.checks_count_failed)(1);
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    x.write(FOLLOW_UP_BASH_CHECKS_PROMPT);
    x.send(Modifiers::COMMAND, Key::Enter);

    x.wait_for("both checks running on Turn 1's card", |ui| {
        ui.query_by_label(&running).is_some()
    });

    // Background checks finish and Claude wakes up autonomously, streaming its first text
    // before any new message is stored.
    x.advance();
    x.wait_for("the autonomous follow-up streaming", |ui| {
        ui.query_by_label_contains(FOLLOW_UP_STREAMING).is_some()
    });
    assert!(
        x.ui.query_by_label(&passed).is_some() && x.ui.query_by_label(&failed).is_some(),
        "Turn 1's checks card must stay visible while the autonomous follow-up streams text"
    );

    // Claude then starts its Bash command (paused).
    x.advance();
    x.wait_for("the autonomous Bash call", |ui| {
        ui.query_by_label_contains("echo inspect-bg").is_some()
    });
    assert!(
        x.ui.query_by_label(&passed).is_some() && x.ui.query_by_label(&failed).is_some(),
        "Turn 1's checks card must stay visible while the autonomous follow-up Bash runs"
    );

    // Let the follow-up Bash and its file edit finish.
    x.advance();
    x.wait_for("the follow-up reply", |ui| {
        ui.query_by_label(FOLLOW_UP_BASH_REPLY).is_some()
    });
    x.settle();
    assert!(
        x.ui.query_by_label(&failed).is_some(),
        "Turn 1's card keeps its failed check"
    );
    assert_eq!(
        x.ui.query_all_by_label(t.result_show_checks_files).count(),
        2,
        "Turn 1's card stays put and the follow-up edit gets a second full card"
    );
    assert_eq!(
        x.ui.query_all_by_label(t.result_show_files).count(),
        0,
        "the follow-up edit's own card is not a files-only row"
    );

    // Across restart, the two turns must stay separate rather than merging into one card.
    let mut x = x.restart([1280.0, 800.0]);
    x.wait_for("the session card on Home", |ui| {
        ui.query_by_label_contains(FOLLOW_UP_BASH_REPLY).is_some()
    });
    x.ui.get_by_label_contains(FOLLOW_UP_BASH_REPLY).click();
    x.wait_for("Turn 1's failed check after restart", |ui| {
        ui.query_by_label(&failed).is_some()
    });
    x.settle();
    assert_eq!(
        x.ui.query_all_by_label(t.result_show_checks_files).count(),
        2,
        "both cards stay separate after restart"
    );
    assert_eq!(
        x.ui.query_all_by_label(t.result_show_files).count(),
        0,
        "both cards stay full result cards after restart"
    );
}

/// Selecting text opens nothing by itself. A right click offers Copy of exactly the selection,
/// right after sending too, and leaves the clipboard alone until Copy is chosen.
#[test]
fn right_click_copies_the_selection_and_selecting_opens_nothing() {
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    x.write("hello there");
    x.press(Modifiers::COMMAND, Key::Enter);
    let reply = "Echo with rich output note: hello there";
    x.wait_for("the model's reply", |ui| ui.query_by_label(reply).is_some());
    x.settle();
    let rect = x.ui.get_by_label(reply).rect();
    let from = rect.left_center() + vec2(2.0, 0.0);
    x.drag(from, from + vec2(90.0, 0.0));
    let quote = icons::with(icons::QUOTE, xade::i18n::EN.ui.selection_quote);
    assert!(
        x.ui.query_by_label(&quote).is_none(),
        "a popup after a drag"
    );

    // Frame by frame, so that a copy slipping out to the clipboard is seen.
    x.ui.event(egui::Event::PointerMoved(from + vec2(30.0, 0.0)));
    x.ui.step();
    for pressed in [true, false] {
        x.ui.event(egui::Event::PointerButton {
            pos: from + vec2(30.0, 0.0),
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        x.ui.step();
        let copied = x.ui.output().platform_output.commands.iter();
        assert!(!copied
            .into_iter()
            .any(|c| matches!(c, egui::OutputCommand::CopyText(_))));
    }
    x.settle();
    assert_selected_part(&mut x, reply);
}

/// A drag begun beside a reply selects from its first letter, and one that leaves it on the other
/// side takes its last.
#[test]
fn a_drag_from_beside_a_reply_to_past_its_end_selects_all_of_it() {
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    x.write("hello there");
    x.press(Modifiers::COMMAND, Key::Enter);
    let reply = "Echo with rich output note: hello there";
    x.wait_for("the model's reply", |ui| ui.query_by_label(reply).is_some());
    x.settle();
    let rect = x.ui.get_by_label(reply).rect();
    let from = rect.left_center() - vec2(7.0, 0.0);
    let to = rect.right_center() + vec2(60.0, 0.0);
    x.drag(from, rect.center());
    x.drag(from, to);
    x.right_click(rect.center());
    let copied = x.click_copying(&icons::with(icons::COPY, xade::i18n::EN.ui.selection_copy));
    assert_eq!(copied.as_deref(), Some(reply));
}

/// A drag from the margin over a letter or two can be copied; one that reached no letter cannot.
#[test]
fn a_short_drag_from_the_margin_is_a_selection_only_if_it_took_letters() {
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    x.write("hello there");
    x.press(Modifiers::COMMAND, Key::Enter);
    let reply = "Echo with rich output note: hello there";
    x.wait_for("the model's reply", |ui| ui.query_by_label(reply).is_some());
    x.settle();
    let rect = x.ui.get_by_label(reply).rect();
    let copy = icons::with(icons::COPY, xade::i18n::EN.ui.selection_copy);
    let from = rect.left_center() - vec2(7.0, 0.0);

    x.drag(from, rect.left_center() + vec2(5.5, 0.0));
    x.right_click(rect.center());
    assert_eq!(x.click_copying(&copy).as_deref(), Some("E"));

    x.drag(from, rect.left_center() + vec2(0.5, 0.0));
    x.right_click(rect.center());
    assert_eq!(x.click_copying(&copy), None);
}

/// The open menu's Copy gives a part of `text`.
#[allow(clippy::expect_used)]
fn assert_selected_part(x: &mut Xade, text: &str) {
    let copied = x
        .click_copying(&icons::with(icons::COPY, xade::i18n::EN.ui.selection_copy))
        .expect("something copied");
    assert!(
        copied.len() > 4 && copied.len() < text.len() && text.starts_with(&copied),
        "{copied:?}"
    );
}

/// With nothing selected the menu's actions are greyed out; Quote takes the selected text.
#[test]
fn right_click_actions_need_a_selection() {
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    x.write("hello there");
    x.press(Modifiers::COMMAND, Key::Enter);
    let reply = "Echo with rich output note: hello there";
    x.wait_for("the model's reply", |ui| ui.query_by_label(reply).is_some());
    x.settle();
    let rect = x.ui.get_by_label(reply).rect();
    let copy = icons::with(icons::COPY, xade::i18n::EN.ui.selection_copy);
    let quote = icons::with(icons::QUOTE, xade::i18n::EN.ui.selection_quote);

    // Before any press on the text, and after a plain click on it.
    for click in [false, true] {
        if click {
            x.press(Modifiers::NONE, Key::Escape);
            x.drag(rect.center(), rect.center());
        }
        x.right_click(rect.center());
        let search = icons::with(icons::SEARCH, xade::i18n::EN.ui.selection_search);
        for label in [&copy, &quote, &search] {
            let button = x.ui.get_by_label_contains(label);
            assert!(button.accesskit_node().is_disabled(), "{label} {click}");
        }
    }

    x.press(Modifiers::NONE, Key::Escape);
    let from = rect.left_center() + vec2(2.0, 0.0);
    x.drag(from, from + vec2(90.0, 0.0));
    x.right_click(from + vec2(30.0, 0.0));
    x.ui.get_by_label(&quote).click();
    x.settle();
    let quoted = x.draft();
    let part = quoted.trim_start_matches("> ").trim_end();
    assert!(
        part.len() > 4 && part.len() < reply.len() && reply.starts_with(part),
        "{quoted:?}"
    );
}

/// Search with Google opens the results for the selected text in the browser.
#[test]
fn right_click_searches_google_for_the_selection() {
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    x.write("hello there");
    x.press(Modifiers::COMMAND, Key::Enter);
    let reply = "Echo with rich output note: hello there";
    x.wait_for("the model's reply", |ui| ui.query_by_label(reply).is_some());
    x.settle();
    let rect = x.ui.get_by_label(reply).rect();
    let from = rect.left_center() + vec2(2.0, 0.0);
    x.drag(from, from + vec2(90.0, 0.0));
    x.right_click(from + vec2(30.0, 0.0));
    let search = icons::with(icons::SEARCH, xade::i18n::EN.ui.selection_search);
    x.ui.get_by_label(&search).click();
    // The harness never opens a browser: the request is only read here.
    let mut opened = None;
    for _ in 0..6 {
        x.ui.step();
        for command in &x.ui.output().platform_output.commands {
            if let egui::OutputCommand::OpenUrl(open) = command {
                opened = Some(open.url.clone());
            }
        }
    }
    let opened = opened.unwrap_or_default();
    assert!(
        opened.starts_with("https://www.google.com/search?q=Echo%20with"),
        "{opened:?}"
    );
}

/// A double click selects a word, which Copy gives.
#[test]
fn right_click_copies_a_double_clicked_word() {
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    x.write("hello there");
    x.press(Modifiers::COMMAND, Key::Enter);
    let reply = "Echo with rich output note: hello there";
    x.wait_for("the model's reply", |ui| ui.query_by_label(reply).is_some());
    x.settle();
    let at = x.ui.get_by_label(reply).rect().left_center() + vec2(10.0, 0.0);
    x.ui.event(egui::Event::PointerMoved(at));
    x.ui.step();
    // Each click in one frame: the harness's frames are too far apart to make a double click of
    // two of them otherwise.
    for _ in 0..2 {
        for pressed in [true, false] {
            x.ui.input_mut().events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        x.ui.step();
    }
    x.settle();
    x.right_click(at);
    let copy = icons::with(icons::COPY, xade::i18n::EN.ui.selection_copy);
    assert_eq!(x.click_copying(&copy).as_deref(), Some("Echo"));
}

/// With text selected, a right click elsewhere in the chat keeps the selection and offers it.
#[test]
fn right_clicking_elsewhere_in_the_chat_keeps_the_selection() {
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    x.write("hello there");
    x.press(Modifiers::COMMAND, Key::Enter);
    let reply = "Echo with rich output note: hello there";
    x.wait_for("the model's reply", |ui| ui.query_by_label(reply).is_some());
    x.settle();
    let rect = x.ui.get_by_label(reply).rect();
    let from = rect.left_center() + vec2(2.0, 0.0);
    x.drag(from, from + vec2(90.0, 0.0));
    // The empty space well below the last message.
    x.right_click(rect.center() + vec2(0.0, 200.0));
    assert_selected_part(&mut x, reply);
}

/// The same in a code block, which is a text box of its own.
#[test]
fn copy_takes_the_code_selected_in_an_unfocused_chat() {
    let mut x = Xade::start(&[("a.txt", "text")], [1280.0, 800.0]);
    x.write("see this\n\n```rust\nfn main_function_name() {}\n```");
    x.press(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the model's reply", |ui| {
        ui.query_by_label_contains("Echo with rich output note")
            .is_some()
    });
    x.open_files();
    x.wait_for("the file's row", |ui| ui.query_by_label("a.txt").is_some());
    x.open_in_new_window("a.txt");
    // The message box, the code block and the file.
    x.wait_for("the file window", |ui| {
        ui.query_all_by_role(egui::accesskit::Role::MultilineTextInput)
            .count()
            == 3
    });
    x.settle();

    let code = "fn main_function_name() {}";
    let rect =
        x.ui.query_all_by_role(egui::accesskit::Role::MultilineTextInput)
            .find(|n| n.accesskit_node().value().as_deref() == Some(code))
            .expect("the code block")
            .rect();
    let from = rect.left_top() + vec2(2.0, 6.0);
    x.drag(from, from + vec2(90.0, 0.0));
    x.right_click(from + vec2(30.0, 0.0));
    let copied = x
        .click_copying(&icons::with(icons::COPY, xade::i18n::EN.ui.selection_copy))
        .expect("something copied");
    assert!(
        copied.len() > 4 && copied.len() < code.len() && code.starts_with(&copied),
        "{copied:?}"
    );
}

/// Dragging over a chat that is not the focused window keeps the selection too: its message box
/// takes focus as the button comes up, and the right-click Copy must still give the selected text.
#[test]
fn copy_takes_the_selection_made_in_an_unfocused_chat() {
    let mut x = Xade::start(&[("a.txt", "text")], [1280.0, 800.0]);
    x.write("hello there");
    x.press(Modifiers::COMMAND, Key::Enter);
    let reply = "Echo with rich output note: hello there";
    x.wait_for("the model's reply", |ui| ui.query_by_label(reply).is_some());
    x.open_files();
    x.wait_for("the file's row", |ui| ui.query_by_label("a.txt").is_some());
    x.open_in_new_window("a.txt");
    x.wait_for("the file window", |ui| {
        ui.query_all_by_role(egui::accesskit::Role::MultilineTextInput)
            .count()
            == 2
    });
    x.settle();

    let rect = x.ui.get_by_label(reply).rect();
    let from = rect.left_center() + vec2(2.0, 0.0);
    x.drag(from, from + vec2(90.0, 0.0));
    x.right_click(from + vec2(30.0, 0.0));
    let copied = x
        .click_copying(&icons::with(icons::COPY, xade::i18n::EN.ui.selection_copy))
        .expect("something copied");
    assert!(
        copied.len() > 4 && copied.len() < reply.len() && reply.starts_with(&copied),
        "{copied:?}"
    );
}

/// With a file window focused, selected chat text is still quoted into its own chat.
#[test]
fn text_is_quoted_into_its_chat_while_a_file_has_focus() {
    let mut x = Xade::start(&[("a.txt", "text")], [1280.0, 800.0]);
    x.write("hello there");
    x.press(Modifiers::COMMAND, Key::Enter);
    let reply = "Echo with rich output note: hello there";
    x.wait_for("the model's reply", |ui| ui.query_by_label(reply).is_some());
    x.open_files();
    x.wait_for("the file's row", |ui| ui.query_by_label("a.txt").is_some());
    x.open_in_new_window("a.txt");
    x.wait_for("the file window", |ui| {
        ui.query_all_by_role(egui::accesskit::Role::MultilineTextInput)
            .count()
            == 2
    });
    x.settle();

    let rect = x.ui.get_by_label(reply).rect();
    let from = rect.left_center() + vec2(2.0, 0.0);
    x.drag(from, from + vec2(90.0, 0.0));
    x.right_click(from + vec2(30.0, 0.0));
    let quote = icons::with(icons::QUOTE, xade::i18n::EN.ui.selection_quote);
    x.ui.get_by_label(&quote).click();
    x.settle();
    let quoted = "> Echo";
    assert!(x
        .ui
        .query_all_by_role(egui::accesskit::Role::MultilineTextInput)
        .any(|n| n
            .accesskit_node()
            .value()
            .is_some_and(|v| v.contains(quoted))));
}

/// Sends `prompt` and waits for the reply, which echoes it as markdown.
fn reply_with(x: &mut Xade, prompt: &str, shows: &str) {
    x.write(prompt);
    x.press(Modifiers::COMMAND, Key::Enter);
    // The prompt and its echo both show it.
    x.wait_for("the model's reply", |ui| in_content(ui, shows).len() == 2);
    x.settle();
}

/// Where the reply (the lower of the two) shows `label`.
#[allow(clippy::expect_used)]
fn reply_rect(x: &Xade, label: &str) -> egui::Rect {
    in_content(&x.ui, label).last().expect("the reply").rect()
}

/// Right-clicking any part of a link, with nothing selected, offers to open its address.
#[test]
fn right_click_opens_a_link_in_the_browser() {
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    reply_with(
        &mut x,
        "read [the docs](https://example.com/docs) now",
        "the docs",
    );
    let open = icons::with(
        icons::EXTERNAL_LINK,
        xade::i18n::EN.ui.menu_open_link_in_browser,
    );
    let rect = reply_rect(&x, "the docs");

    // Another place in the reply offers nothing.
    x.right_click(rect.left_center() - vec2(60.0, 0.0));
    assert!(x.ui.query_by_label_contains(&open).is_none());
    x.press(Modifiers::NONE, Key::Escape);

    // The start, the middle and the end of the link.
    for at in [
        rect.left_center() + vec2(2.0, 0.0),
        rect.center(),
        rect.right_center() - vec2(2.0, 0.0),
    ] {
        x.right_click(at);
        assert_eq!(
            x.click_opening(&open).as_deref(),
            Some("https://example.com/docs"),
            "{at:?}"
        );
        x.settle();
    }
}

/// With text selected only the selection counts, never a link under the click.
#[test]
fn a_selection_decides_whether_a_link_can_be_opened() {
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    reply_with(
        &mut x,
        "read [the docs](https://example.com/docs) now",
        "the docs",
    );
    let open = icons::with(
        icons::EXTERNAL_LINK,
        xade::i18n::EN.ui.menu_open_link_in_browser,
    );
    let link = reply_rect(&x, "the docs");

    // Some other words are selected: a right click on the link offers no link.
    let words =
        x.ui.get_by_label_contains("Echo with rich output note")
            .rect();
    let from = words.left_center() + vec2(2.0, 0.0);
    x.drag(from, from + vec2(60.0, 0.0));
    x.right_click(link.center());
    assert!(x.ui.query_by_label_contains(&open).is_none());
    x.press(Modifiers::NONE, Key::Escape);
}

/// A selected web address is offered too, wherever the click is.
#[test]
fn a_selected_address_can_be_opened() {
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    reply_with(&mut x, "https://example.org/a", "https://example.org/a");
    let open = icons::with(
        icons::EXTERNAL_LINK,
        xade::i18n::EN.ui.menu_open_link_in_browser,
    );
    let rect = reply_rect(&x, "https://example.org/a");
    x.drag(
        rect.left_center() + vec2(1.0, 0.0),
        rect.right_center() + vec2(30.0, 0.0),
    );
    x.right_click(rect.center());
    assert_eq!(
        x.click_opening(&open).as_deref(),
        Some("https://example.org/a")
    );
}

/// A session that finishes while another one is on screen plays the finish sound once; the one
/// the user is in finishes in silence.
#[test]
fn a_session_that_finishes_behind_another_plays_the_finish_sound() {
    use crate::fake_provider::RICH_PROMPT;
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    x.write(RICH_PROMPT);
    x.send(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the reply to start", |ui| {
        ui.query_all_by_label("Here:").next().is_some()
    });
    x.send(Modifiers::COMMAND, Key::T);
    x.write("hello there");
    x.send(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the reply in the new session", |ui| {
        ui.query_by_label("Echo with rich output note: hello there")
            .is_some()
    });
    let quiet = std::time::Instant::now();
    x.wait_until("the finish sound's wait to pass", |_| {
        quiet.elapsed() > std::time::Duration::from_millis(1500)
    });
    assert!(x.played.lock().unwrap().is_empty(), "it is on screen");

    let played = x.played.clone();
    x.wait_until("the finish sound", |x| {
        x.advance();
        !played.lock().unwrap().is_empty()
    });
    assert_eq!(
        *x.played.lock().unwrap(),
        [xade::sound::Sound::Bell],
        "one sound"
    );
}

/// A session that waits for an approval behind another one plays the other sound, and its row
/// says why it calls until it is answered.
#[test]
fn a_session_that_needs_the_user_behind_another_says_so() {
    use crate::fake_provider::{ASK_PERMISSION_PROMPT, RICH_PROMPT};
    use xade::sound::Sound;
    let mut x = Xade::start(&[], [1280.0, 800.0]);
    // The request waits behind a running turn, so the user has left before it comes.
    x.write(RICH_PROMPT);
    x.send(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the reply to start", |ui| {
        ui.query_all_by_label("Here:").next().is_some()
    });
    x.write(ASK_PERMISSION_PROMPT);
    x.send(Modifiers::COMMAND, Key::Enter);
    x.send(Modifiers::COMMAND, Key::T);
    let played = x.played.clone();
    x.wait_until("the needs-you sound", |x| {
        x.advance();
        !played.lock().unwrap().is_empty()
    });
    assert_eq!(*played.lock().unwrap(), [Sound::Doorbell]);
    x.wait_for("the row to say why", |ui| {
        ui.query_all_by_role(egui::Role::Button).any(|row| {
            row.accesskit_node().description().as_deref()
                == Some(xade::i18n::EN.windows.notice_needs_you)
        })
    });
}
