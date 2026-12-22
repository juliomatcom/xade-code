//! Shader views: Run renders live frames, Capture attaches a PNG snapshot (kept after Stop), and
//! Fix drafts a broken shader's error into the composer without sending or storing it.

#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::time::Duration;

use egui::{Key, Modifiers};
use egui_kittest::kittest::{NodeT, Queryable};

use crate::fake_provider::{BROKEN_SHADER_PROMPT, SHADER_PROMPT};
use crate::support::Xade;

fn set_sandbox_exe(x: &Xade) {
    x.ui.state()
        .set_sandbox_exe(env!("CARGO_BIN_EXE_xade").into());
}

/// Presses Run and waits for the first frame. `false` on a machine with neither a GPU nor a
/// software renderer, where the card must say exactly that; any other failure times out.
fn run_renders(x: &mut Xade) -> bool {
    let t = &xade::i18n::EN.chat;
    x.ui.get_by_label(t.rich_shader_run).click();
    x.wait_for("the first rendered frame or the no-GPU message", |ui| {
        ui.query_by_label(t.rich_shader_error_no_gpu).is_some()
            || (ui.query_by_label(t.rich_shader_capture).is_some()
                && ui.query_by_label(t.rich_shader_stop).is_some())
    });
    let rendered = x.ui.query_by_label(t.rich_shader_error_no_gpu).is_none();
    if !rendered {
        eprintln!("NO GPU: this machine cannot render shaders; Run and Capture were not tested");
    }
    rendered
}

/// Presses Capture and checks that the draft mentions a PNG that exists.
fn capture_png(x: &mut Xade) {
    x.ui.get_by_label(xade::i18n::EN.chat.rich_shader_capture)
        .click();
    x.wait_until("the captured PNG mention in the composer", |x| {
        x.draft().contains(".png")
    });
    let draft = x.draft();
    let mention = draft
        .split_whitespace()
        .find(|word| word.starts_with('@') && word.ends_with(".png"))
        .unwrap_or_else(|| panic!("no PNG mention in the composer draft: {draft:?}"));
    let path = Path::new(mention.trim_start_matches('@').trim_matches('"'));
    assert!(path.is_file(), "captured PNG missing: {}", path.display());
    assert!(
        std::fs::metadata(path).is_ok_and(|meta| meta.len() > 0),
        "captured PNG is empty: {}",
        path.display()
    );
}

#[test]
fn a_team_window_drafts_fix_and_capture_into_its_own_composer() {
    let t = &xade::i18n::EN.chat;
    let w = &xade::i18n::EN.windows;
    let mut x = Xade::start(&[], [1280.0, 1700.0]);
    set_sandbox_exe(&x);
    x.ui.get_by_label(w.top_multi).click();
    x.settle();
    x.wait_for("the New Multi-Session modal", |ui| {
        ui.query_by_label(w.mm_title_new).is_some()
    });
    x.ui.get_by_label(w.mm_start).click();
    x.wait_for("the team window", |ui| {
        ui.query_by_label(w.multi_tab_team).is_some()
    });

    x.write_where(
        w.multi_tab_team,
        &format!("#fake-model-1: {BROKEN_SHADER_PROMPT}"),
    );
    x.press(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the broken shader in the Team feed", |ui| {
        ui.query_by_label(t.rich_shader_fix).is_some()
    });
    x.ui.get_by_label(t.rich_hide_source).click();
    x.settle();
    x.write_where(w.multi_tab_team, &format!("#fake-model-1: {SHADER_PROMPT}"));
    x.press(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the valid shader in the Team feed", |ui| {
        ui.query_by_label(t.rich_shader_run).is_some()
    });
    let prompts = x.prompts().len();

    x.ui.get_by_label(t.rich_shader_fix).click();
    x.wait_until("the error in the team's draft", |x| {
        x.draft().contains("missing_symbol")
    });
    if run_renders(&mut x) {
        capture_png(&mut x);
        let draft = x.draft();
        assert!(draft.contains("missing_symbol"), "Capture keeps the draft");
        assert!(
            draft.contains("\n```\n\n@"),
            "the mention stays outside the error's code block: {draft:?}"
        );
    }
    assert_eq!(x.prompts().len(), prompts, "nothing is sent");
}

#[test]
fn a_shader_runs_captures_a_png_and_keeps_capture_after_stop() {
    let t = &xade::i18n::EN.chat;
    let mut x = Xade::start(&[], [1280.0, 1000.0]);
    set_sandbox_exe(&x);
    x.write(SHADER_PROMPT);
    x.press(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the shader card with its Run button", |ui| {
        ui.query_by_label(t.rich_shader_run).is_some()
            && ui.query_by_label(t.rich_shader_capture).is_none()
            && ui.query_by_label("Glow").is_some()
    });

    if !run_renders(&mut x) {
        return;
    }
    capture_png(&mut x);

    x.ui.get_by_label(t.rich_shader_stop).click();
    x.wait_for("Run to return with Capture still shown after Stop", |ui| {
        ui.query_by_label(t.rich_shader_run).is_some()
            && ui.query_by_label(t.rich_shader_stop).is_none()
            && ui.query_by_label(t.rich_shader_capture).is_some()
            && ui.query_by_label(t.rich_shader_error_no_gpu).is_none()
    });
}

#[test]
fn a_broken_shader_offers_fix_that_only_drafts_the_error() {
    let t = &xade::i18n::EN.chat;
    let mut x = Xade::start(&[], [1280.0, 1000.0]);
    set_sandbox_exe(&x);
    x.write(BROKEN_SHADER_PROMPT);
    x.press(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the broken shader's error and Fix button", |ui| {
        ui.query_by_label_contains("missing_symbol").is_some()
            && ui.query_by_label(t.rich_shader_fix).is_some()
    });
    // The failed source opens expanded as its own text node: collapse it so the chat box is
    // the one multiline input the draft checks read.
    x.ui.get_by_label(t.rich_hide_source).click();
    x.settle();
    assert!(x.ui.query_by_label_contains("missing_symbol").is_some());
    assert!(
        x.ui.query_by_label(t.rich_shader_run).is_none(),
        "a broken shader cannot Run"
    );
    assert!(x.ui.query_by_label(t.rich_shader_capture).is_none());
    x.wait_until("the sent prompt and reply to be stored", |x| {
        stored_messages(x) == 2
    });
    assert_eq!(x.draft(), "");
    let prompts = x.prompts().len();

    x.ui.get_by_label(t.rich_shader_fix).click();
    x.wait_for("the error drafted into the composer", |ui| {
        ui.get_by_role(egui::accesskit::Role::MultilineTextInput)
            .accesskit_node()
            .value()
            .is_some_and(|value| value.contains("missing_symbol"))
    });
    let draft = x.draft();
    assert!(draft.contains("Broken"), "{draft:?}");
    assert!(draft.contains("missing_symbol"), "{draft:?}");

    x.settle();
    assert_eq!(x.prompts().len(), prompts, "Fix must not send a prompt");
    assert_eq!(x.draft(), draft, "the draft stays in the composer");
    assert_eq!(
        stored_messages(&x),
        2,
        "Fix must not write to the transcript"
    );
    let stored_fix: i64 = {
        let db = rusqlite::Connection::open(x.data_path("workspace.db")).unwrap();
        db.query_row(
            "SELECT COUNT(*) FROM messages WHERE content_text LIKE '%Fix the shader%'",
            [],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert_eq!(stored_fix, 0, "Fix must not store its draft");
    // Longer than a quick frame, so an accidental auto-send had time to arrive.
    std::thread::sleep(Duration::from_millis(100));
    x.ui.run_ok();
    assert_eq!(x.prompts().len(), prompts, "Fix never auto-sends");
}

fn stored_messages(x: &Xade) -> i64 {
    let db = rusqlite::Connection::open(x.data_path("workspace.db")).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    db.query_row("SELECT COUNT(*) FROM messages", [], |row| row.get(0))
        .unwrap()
}
