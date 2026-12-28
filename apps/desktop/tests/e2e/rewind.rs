//! Rewinding a session to one of its messages: the files the later turns changed go back (and
//! nothing else), the messages are erased, and a file edited by hand since is flagged first.

use egui::{Key, Modifiers};
use egui_kittest::kittest::Queryable;

use crate::fake_provider::SHELL_PROMPT;
use crate::support::Xade;

/// Sends `text` and waits for the model's answer and for the turn to be rewindable.
fn turn(x: &mut Xade, text: &str, answer: &str, buttons: usize) {
    let label = xade::i18n::EN.chat.bubble_rewind;
    x.write(text);
    x.press(Modifiers::COMMAND, Key::Enter);
    x.wait_for(answer, |ui| ui.query_by_label(answer).is_some());
    x.wait_for("the turn to be rewindable", |ui| {
        ui.query_all_by_label_contains(label).count() == buttons
    });
}

/// Clicks the Rewind button of the `n`th message (0 = the first) and waits for the dialog.
fn open_dialog(x: &mut Xade, n: usize) {
    let label = xade::i18n::EN.chat.bubble_rewind;
    let mut buttons: Vec<_> = x.ui.query_all_by_label_contains(label).collect();
    buttons.sort_by(|a, b| a.rect().top().total_cmp(&b.rect().top()));
    buttons[n].click();
    x.settle();
    x.wait_for("the rewind dialog", |ui| {
        ui.query_by_label(xade::i18n::EN.app.rewind_title).is_some()
    });
}

#[test]
fn rewinding_restores_only_the_files_the_turns_changed_and_erases_the_messages() {
    let mut x = Xade::start(
        &[("keep.txt", "mine\n"), ("calc.txt", "0\n")],
        [1280.0, 800.0],
    );
    assert!(
        x.git(&["init", "-q"]) && x.git(&["add", "-A"]) && x.git(&["commit", "-q", "-m", "init"]),
        "git is needed for this flow"
    );
    // A file the user changed on their own, before any turn.
    x.write_file("keep.txt", b"dirty by me\n");

    turn(&mut x, "CALC[1 + 1]", "calc written: 1 + 1", 1);
    turn(&mut x, "CALC[2 + 2]", "calc written: 2 + 2", 2);
    turn(&mut x, "CALC[3 + 3]", "calc written: 3 + 3", 3);
    assert_eq!(x.read_file("calc.txt").as_deref(), Some("3 + 3\n"));

    // Rewind the last message: the dialog lists the file it will restore.
    open_dialog(&mut x, 2);
    assert!(x.ui.query_by_label_contains("Restore calc.txt").is_some());
    assert!(
        x.ui.query_by_label_contains("keep.txt").is_none(),
        "a file no turn touched is not listed"
    );
    x.ui.get_by_label(xade::i18n::EN.app.rewind_button).click();
    x.settle();
    let label = xade::i18n::EN.chat.bubble_rewind;
    x.wait_for("the last turn erased from the chat", |ui| {
        ui.query_by_label("calc written: 3 + 3").is_none()
            && ui.query_all_by_label_contains(label).count() == 2
    });
    assert_eq!(x.read_file("calc.txt").as_deref(), Some("2 + 2\n"));
    assert_eq!(x.read_file("keep.txt").as_deref(), Some("dirty by me\n"));
    assert!(x.ui.query_by_label("calc written: 3 + 3").is_none());
    assert!(x.ui.query_by_label("calc written: 2 + 2").is_some());

    // Now someone edits the file by hand, and the second message is rewound: the dialog warns
    // that the hand edit is overwritten.
    x.write_file("calc.txt", b"by hand\n");
    open_dialog(&mut x, 1);
    assert!(x
        .ui
        .query_by_label_contains("were also changed by something else")
        .is_some());
    x.ui.get_by_label(xade::i18n::EN.app.rewind_button).click();
    x.settle();
    let label = xade::i18n::EN.chat.bubble_rewind;
    x.wait_for("the second turn erased from the chat", |ui| {
        ui.query_by_label("calc written: 2 + 2").is_none()
            && ui.query_all_by_label_contains(label).count() == 1
    });
    assert_eq!(x.read_file("calc.txt").as_deref(), Some("1 + 1\n"));
    assert_eq!(x.read_file("keep.txt").as_deref(), Some("dirty by me\n"));
    assert!(x.ui.query_by_label("calc written: 1 + 1").is_some());

    // The rebuilt session still takes prompts.
    x.write("what is left?");
    x.press(Modifiers::COMMAND, Key::Enter);
    let prompts = x.prompts_handle();
    x.wait_for("the provider to get the next prompt", |_| {
        prompts
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.contains("what is left?"))
    });
}

/// The turn records are on disk, not in memory: closing the chat and opening it again from Home
/// still offers every rewind button, and rewinding restores the files from the saved copies.
#[test]
fn a_reopened_chat_can_still_rewind_from_the_checkpoints_saved_on_disk() {
    let mut x = Xade::start(&[("calc.txt", "0\n")], [1280.0, 800.0]);
    assert!(
        x.git(&["init", "-q"]) && x.git(&["add", "-A"]) && x.git(&["commit", "-q", "-m", "init"]),
        "git is needed for this flow"
    );
    turn(&mut x, "CALC[1 + 1]", "calc written: 1 + 1", 1);
    turn(&mut x, "CALC[2 + 2]", "calc written: 2 + 2", 2);

    // One line per turn, naming copies of the file texts by hash.
    let sessions = x.data_path("rewind");
    let folder = std::fs::read_dir(&sessions)
        .expect("a rewind folder")
        .flatten()
        .next()
        .expect("one session folder")
        .path();
    let log = std::fs::read_to_string(folder.join("log.jsonl")).expect("a log");
    assert_eq!(log.lines().count(), 2);
    assert!(
        !log.contains("1 + 1"),
        "the log holds hashes, not file text"
    );
    assert_eq!(std::fs::read_dir(folder.join("blobs")).unwrap().count(), 3);

    // Close the chat and open it again from Home.
    x.ui.get_by_label("calc written: 2 + 2").click();
    x.settle();
    x.press(Modifiers::COMMAND, Key::W);
    x.wait_for("the chat closed", |ui| {
        ui.query_all_by_label_contains(xade::i18n::EN.chat.bubble_rewind)
            .count()
            == 0
    });
    x.wait_for("the session card on Home", |ui| {
        ui.query_by_label_contains("calc written: 2 + 2").is_some()
    });
    x.ui.get_by_label_contains("calc written: 2 + 2").click();
    x.settle();
    x.wait_for("both turns rewindable again", |ui| {
        ui.query_all_by_label_contains(xade::i18n::EN.chat.bubble_rewind)
            .count()
            == 2
    });

    open_dialog(&mut x, 1);
    x.ui.get_by_label(xade::i18n::EN.app.rewind_button).click();
    x.settle();
    x.wait_for("the last turn erased", |ui| {
        ui.query_by_label("calc written: 2 + 2").is_none()
            && ui
                .query_all_by_label_contains(xade::i18n::EN.chat.bubble_rewind)
                .count()
                == 1
    });
    assert_eq!(x.read_file("calc.txt").as_deref(), Some("1 + 1\n"));
}

/// A shell edit is saved in the turn log, so it is still on the card after a full restart on the
/// same data folder.
#[test]
fn a_shell_edit_card_survives_a_restart() {
    let mut x = Xade::start(&[("script.sh", "base\n")], [1280.0, 800.0]);
    assert!(
        x.git(&["init", "-q"]) && x.git(&["add", "-A"]) && x.git(&["commit", "-q", "-m", "init"]),
        "git is needed for this flow"
    );
    x.write(SHELL_PROMPT);
    x.send(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the reply", |ui| {
        ui.query_by_label("Script edited.").is_some()
    });
    x.wait_until("the turn log", |x| {
        let Ok(entries) = std::fs::read_dir(x.data_path("rewind")) else {
            return false;
        };
        entries
            .flatten()
            .any(|entry| entry.path().join("log.jsonl").exists())
    });

    let mut x = x.restart([1280.0, 800.0]);
    x.wait_for("the session card on Home", |ui| {
        ui.query_by_label_contains("Script edited.").is_some()
    });
    x.ui.get_by_label_contains("Script edited.").click();
    x.settle();
    x.wait_for("the result card", |ui| {
        ui.query_by_label("1 file").is_some()
    });
    x.ui.get_by_label(xade::i18n::EN.chat.result_show_checks_files)
        .click();
    x.settle();
    x.wait_for("the edited file in the card", |ui| {
        ui.query_by_label("script.sh").is_some()
    });
    assert_eq!(x.read_file("script.sh").as_deref(), Some("script\n"));
}
