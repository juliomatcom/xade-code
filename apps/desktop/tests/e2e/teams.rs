//! Saved teams: composed in the Teams dialog and started from the Multi dialog, or saved from a
//! running Multi-Session and deleted afterwards.

use egui::accesskit::Role;
use egui::{Key, Modifiers};
use egui_kittest::kittest::{NodeT, Queryable};
use xade::icons;

use crate::fake_provider::IMPROVED_REPLY;
use crate::support::Xade;

/// A team made in the Teams dialog, with instructions and a memory, starts from the Multi
/// dialog with its instructions at the top of the first prompt; a copy takes everything along.
#[test]
fn a_team_is_composed_started_and_copied() {
    let mut x = Xade::start(&[("README.md", "hi")], [1280.0, 800.0]);
    x.ui.get_by_label(icons::MENU).click();
    x.settle();
    x.ui.get_by_label(&icons::with(
        icons::MULTI,
        xade::i18n::EN.windows.menu_teams,
    ))
    .click();
    x.settle();
    x.ui.get_by_label(&icons::with(icons::PLUS, xade::i18n::EN.agents.teams_new))
        .click();
    x.settle();
    x.fill(xade::i18n::EN.agents.teams_name_field, "Crew");
    // Instructions are written before the team is first saved, and saved with it.
    x.ui.get_by_label(xade::i18n::EN.agents.teams_tab_instructions)
        .click();
    x.settle();
    x.fill(
        xade::i18n::EN.agents.teams_instructions_field,
        "#fake-model-1 leads.",
    );
    x.ui.get_by_label(xade::i18n::EN.agents.teams_save).click();
    x.wait_for("the saved team", |ui| {
        ui.query_by_label("New team (unsaved)").is_none()
    });
    x.wait_until("the instructions on disk", |x| {
        x.team_files("instructions.md") == ["#fake-model-1 leads."]
    });

    x.ui.get_by_label(xade::i18n::EN.agents.teams_tab_memory)
        .click();
    x.wait_for("the memory editor", |ui| {
        ui.query_by_label(xade::i18n::EN.agents.teams_memory_field)
            .is_some()
    });
    x.fill(
        xade::i18n::EN.agents.teams_memory_field,
        "## Style\nBe terse.",
    );
    x.press(Modifiers::COMMAND, Key::S);
    x.wait_until("the team memory on disk", |x| {
        x.team_memories() == ["## Style\nBe terse."]
    });
    x.wait_for("the dialog to know the memory is saved", edits_saved);
    x.ui.get_by_label(xade::i18n::EN.app.dialog_close).click();
    x.settle();

    x.ui.get_by_label(xade::i18n::EN.windows.top_multi).click();
    x.settle();
    x.ui.get_all_by_role(egui::accesskit::Role::ComboBox)
        .find(|n| format!("{n:?}").contains("one-off"))
        .expect("the team dropdown")
        .click();
    x.settle();
    x.ui.get_by_label_contains("Crew   #").click();
    x.settle();
    x.ui.get_by_label(xade::i18n::EN.windows.mm_start).click();
    let crew_menu = icons::with(icons::MULTI, "Crew");
    x.wait_for("the team's window", |ui| {
        ui.query_by_label(&crew_menu).is_some()
    });
    x.write_where(xade::i18n::EN.windows.multi_tab_team, "#fake-model-1: go");
    x.press(Modifiers::COMMAND, Key::Enter);
    x.wait_until("the first prompt", |x| !x.prompts().is_empty());
    let prompt = x.prompts()[0].clone();
    let at = |what: &str| {
        prompt
            .find(what)
            .unwrap_or_else(|| panic!("no {what} in {prompt}"))
    };
    assert_eq!(at("[Team Instructions]\n#fake-model-1 leads."), 0);
    assert!(at("[Team Session Instructions]") < at("[Xade Memory]"));
    assert!(prompt.contains("Team:\n## Style\nBe terse.\n"), "{prompt}");

    x.ui.get_by_label(&crew_menu).click();
    x.settle();
    x.ui.get_by_label(xade::i18n::EN.windows.multi_edit_team)
        .click();
    x.settle();
    x.ui.get_by_label(&icons::with(icons::COPY, xade::i18n::EN.agents.teams_copy))
        .click();
    x.wait_for("the copy in the list", |ui| {
        ui.query_by_label("Crew").is_some()
    });
    x.wait_until("the copy's files", |x| x.team_files("team.json").len() == 2);
    let rosters = x.team_files("team.json");
    assert!(rosters.iter().any(|r| r.contains("\"Crew copy\"")));
    assert_eq!(
        x.team_files("instructions.md"),
        ["#fake-model-1 leads.", "#fake-model-1 leads."]
    );
    assert_eq!(x.team_memories(), ["## Style\nBe terse."; 2]);

    // The dialog starts the selected team at once.
    let start = icons::with(icons::NEW_SESSION, xade::i18n::EN.agents.teams_start);
    x.ui.get_by_label(&start).click();
    x.wait_for("the copy's window", |ui| {
        ui.query_by_label(&icons::with(icons::MULTI, "Crew copy"))
            .is_some()
    });
    assert!(x
        .ui
        .query_by_label(xade::i18n::EN.agents.teams_rename_field)
        .is_none());
}

/// "Open in editor" asks about unsaved changes before it opens anything; the New Multi-Session
/// draft under the dialog survives the trip to the editor, and Teams reopens on the team that was
/// being edited.
#[test]
fn the_editor_button_keeps_the_new_multi_draft_and_the_team() {
    let en = &xade::i18n::EN;
    let mut x = Xade::start(&[("README.md", "hi")], [1280.0, 800.0]);
    x.ui.get_by_label(icons::MENU).click();
    x.settle();
    x.ui.get_by_label(&icons::with(icons::MULTI, en.windows.menu_teams))
        .click();
    x.settle();
    // Two teams, so the one being edited is not merely the first.
    for name in ["Alpha", "Beta"] {
        x.ui.get_by_label(&icons::with(icons::PLUS, en.agents.teams_new))
            .click();
        x.settle();
        x.fill(en.agents.teams_name_field, name);
        x.ui.get_by_label(en.agents.teams_save).click();
        x.wait_for("the saved team", |ui| {
            ui.query_by_label(en.agents.teams_new_unsaved).is_none()
        });
    }
    x.ui.get_by_label(en.agents.teams_tab_instructions).click();
    x.wait_for("the instructions editor", |ui| {
        ui.query_by_label(en.agents.teams_instructions_field)
            .is_some()
    });
    x.fill(en.agents.teams_instructions_field, "Beta leads.");
    x.press(Modifiers::COMMAND, Key::S);
    x.wait_until("the instructions on disk", |x| {
        x.team_files("instructions.md") == ["Beta leads."]
    });
    x.wait_for("the dialog to know the instructions are saved", edits_saved);
    x.ui.get_by_label(en.app.dialog_close).click();
    x.settle();

    x.ui.get_by_label(en.windows.top_multi).click();
    x.settle();
    x.ui.get_by_role_and_label(Role::TextInput, en.windows.mm_title_label)
        .click();
    x.settle();
    x.type_text("Kept draft");
    x.ui.get_by_label(en.windows.mm_manage).click();
    x.settle();
    x.ui.get_by_label("Beta").click();
    x.wait_for("Beta in the dialog", |ui| {
        ui.query_by_label(en.agents.teams_rename_field)
            .is_some_and(|n| n.value().as_deref() == Some("Beta"))
    });
    // Unsaved memory: the editor waits for a choice, and the draft is still there.
    x.ui.get_by_label(en.agents.teams_tab_memory).click();
    x.wait_for("the memory", |ui| {
        ui.query_by_label(en.agents.teams_memory_field).is_some()
    });
    x.fill(en.agents.teams_memory_field, "unsaved");
    x.ui.get_by_label(en.agents.teams_tab_instructions).click();
    x.wait_for("the instructions", |ui| {
        ui.query_by_label(en.agents.teams_instructions_field)
            .is_some()
    });
    let open = icons::with(icons::EXTERNAL_LINK, en.agents.teams_open_editor);
    x.ui.get_by_label(&open).click();
    x.settle();
    assert!(x.ui.query_by_label(en.agents.teams_unsaved).is_some());
    assert!(
        x.ui.query_by_role_and_label(Role::TextInput, en.windows.mm_title_label)
            .is_some_and(|n| n.value().as_deref() == Some("Kept draft")),
        "the draft went before anything was chosen"
    );
    x.ui.get_by_label(en.agents.teams_discard).click();
    x.wait_up_to(
        std::time::Duration::from_secs(30),
        "instructions.md in an editor",
        |ui| editor_text(ui, "Beta leads.").is_some(),
    );
    assert!(x.ui.query_by_label(en.agents.teams_rename_field).is_none());

    x.ui.get_by_label(en.windows.top_multi).click();
    x.settle();
    assert!(
        x.ui.query_by_role_and_label(Role::TextInput, en.windows.mm_title_label)
            .is_some_and(|n| n.value().as_deref() == Some("Kept draft")),
        "the New Multi-Session draft was lost"
    );
    x.ui.get_by_label(en.windows.mm_manage).click();
    x.settle();
    assert_eq!(
        x.ui.get_by_label(en.agents.teams_rename_field)
            .value()
            .as_deref(),
        Some("Beta"),
        "Teams reopened on another team"
    );
}

/// Whether the Teams dialog has nothing unsaved in the open tab. The file is on disk a moment
/// before the dialog hears of it, and closing in between asks about unsaved changes.
fn edits_saved(ui: &egui_kittest::Harness<'static, xade::App>) -> bool {
    let open = icons::with(
        icons::EXTERNAL_LINK,
        xade::i18n::EN.agents.teams_open_editor,
    );
    ui.query_by_label(&open)
        .is_some_and(|n| !n.accesskit_node().is_disabled())
}

/// The text box holding `text`.
fn editor_text<'a>(
    ui: &'a egui_kittest::Harness<'static, xade::App>,
    text: &str,
) -> Option<egui_kittest::Node<'a>> {
    ui.query_all_by_role(Role::MultilineTextInput)
        .find(|n| n.value().is_some_and(|v| v.contains(text)))
}

/// "Improve with AI" in the editor's corner sends what was written to the model of the chat in
/// use; the
/// improved instructions take the editor, with a block for the member they name. Undo puts back
/// what was written, and nothing reaches the file until Save.
#[test]
fn instructions_are_improved_with_ai_undone_and_saved() {
    let en = &xade::i18n::EN.agents;
    let mut x = Xade::start(&[("README.md", "hi")], [1280.0, 800.0]);
    x.ui.get_by_label(icons::MENU).click();
    x.settle();
    x.ui.get_by_label(&icons::with(
        icons::MULTI,
        xade::i18n::EN.windows.menu_teams,
    ))
    .click();
    x.settle();
    x.ui.get_by_label(&icons::with(icons::PLUS, en.teams_new))
        .click();
    x.settle();
    x.fill(en.teams_name_field, "Crew");
    x.ui.get_by_label(en.teams_save).click();
    x.wait_for("the saved team", |ui| {
        ui.query_by_label(en.teams_new_unsaved).is_none()
    });
    x.ui.get_by_label(en.teams_tab_instructions).click();
    x.wait_for("the instructions editor", |ui| {
        ui.query_by_label(en.teams_instructions_field).is_some()
    });
    let editor = |x: &Xade| {
        x.ui.get_by_label(en.teams_instructions_field)
            .value()
            .unwrap_or_default()
    };
    // Nothing to improve yet: the button waits for the user's own words.
    assert!(x
        .ui
        .get_by_label(en.teams_improve_label)
        .accesskit_node()
        .is_disabled());
    x.fill(en.teams_instructions_field, "one leads, the rest build");
    assert!(!x
        .ui
        .get_by_label(en.teams_improve_label)
        .accesskit_node()
        .is_disabled());

    let improve = |x: &mut Xade| {
        x.ui.get_by_label(en.teams_improve_label).click();
        x.wait_until("the improved instructions", |x| {
            x.ui.query_by_label(en.teams_instructions_field)
                .is_some_and(|n| n.value().as_deref() == Some("All: be brief."))
        });
    };
    improve(&mut x);
    // The member's block has its chip.
    x.ui.get_by_label("#fake-model-1").click();
    x.settle();
    assert_eq!(editor(&x), "Lead the work.");
    assert!(x.team_files("instructions.md").is_empty(), "saved unasked");

    // Undo puts back what was written.
    x.ui.get_by_label(en.teams_improve_undo).click();
    x.settle();
    x.ui.get_by_label(en.teams_instructions_everyone).click();
    x.settle();
    assert_eq!(editor(&x), "one leads, the rest build");
    assert!(
        x.ui.query_by_label(en.teams_improve_undo).is_none(),
        "nothing left to undo"
    );

    improve(&mut x);
    x.ui.get_by_label(en.teams_save).click();
    x.wait_until("the improved instructions on disk", |x| {
        x.team_files("instructions.md") == [IMPROVED_REPLY]
    });
}

/// A one-off saved from its header takes `/remember -t` at once; deleting the team leaves the
/// chat, which opens again as a one-off.
#[test]
fn a_running_team_is_saved_and_then_deleted() {
    let mut x = Xade::start(&[("README.md", "hi")], [1280.0, 800.0]);
    x.ui.get_by_label(xade::i18n::EN.windows.top_multi).click();
    x.settle();
    x.ui.get_by_label(xade::i18n::EN.windows.mm_start).click();
    x.wait_for("the window", |ui| {
        ui.query_by_label(xade::i18n::EN.windows.multi_save_team)
            .is_some()
    });
    x.ui.get_by_label(xade::i18n::EN.windows.multi_save_team)
        .click();
    // The name field appears, then takes the keyboard.
    x.ui.run_ok();
    x.ui.run_ok();
    x.type_text("Keepers");
    x.press(Modifiers::NONE, Key::Enter);
    let keepers_menu = icons::with(icons::MULTI, "Keepers");
    x.wait_for("the badge", |ui| ui.query_by_label(&keepers_menu).is_some());
    // Just saved, the session has nothing to save back to the team.
    x.ui.get_by_label(&keepers_menu).click();
    x.settle();
    assert!(
        x.ui.get_by_label(xade::i18n::EN.windows.multi_save_to_team)
            .accesskit_node()
            .is_disabled(),
        "saving to the team is on with nothing changed"
    );
    x.ui.get_by_label(&keepers_menu).click();
    x.settle();
    x.write_where(
        xade::i18n::EN.windows.multi_tab_team,
        "/remember -t lead: first",
    );
    x.press(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the answer", |ui| {
        ui.query_by_label("Remembered · lead").is_some()
    });
    assert_eq!(x.team_memories(), ["- lead: first\n"]);
    x.write_where(xade::i18n::EN.windows.multi_tab_team, "hello team");
    x.press(Modifiers::COMMAND, Key::Enter);
    // The echoing model repeats the team note's tags, so broadcasts may follow.
    x.wait_until("both members' prompts", |x| x.prompts().len() >= 2);

    x.ui.get_by_label(&keepers_menu).click();
    x.settle();
    x.ui.get_by_label(xade::i18n::EN.windows.multi_edit_team)
        .click();
    x.settle();
    x.ui.get_by_label(&icons::with(
        icons::TRASH,
        xade::i18n::EN.agents.teams_delete,
    ))
    .click();
    x.settle();
    x.ui.get_by_label(xade::i18n::EN.app.delete_button).click();
    x.wait_until("the files to go", |x| {
        x.team_files("team.json").is_empty() && x.team_memories().is_empty()
    });
    x.wait_for("an empty list", |ui| {
        ui.query_by_label("No saved teams yet.").is_some()
    });
    x.ui.get_by_label(xade::i18n::EN.app.dialog_close).click();
    x.settle();

    x.press(Modifiers::COMMAND, Key::W);
    x.wait_for("the window to close", |ui| {
        ui.query_by_label(xade::i18n::EN.windows.multi_tab_team)
            .is_none()
    });
    x.ui.get_by_label(&icons::with(icons::HOME, xade::i18n::EN.windows.top_home))
        .click();
    x.wait_for("the card on Home", |ui| {
        ui.query_by_label_contains("#fake-model-1 \u{00B7} #fake-model-2")
            .is_some()
    });
    x.ui.get_by_label_contains("#fake-model-1 \u{00B7} #fake-model-2")
        .click();
    x.wait_for("the chat, a one-off again", |ui| {
        ui.query_by_label(xade::i18n::EN.windows.multi_save_team)
            .is_some()
            && ui
                .query_all_by_label_contains("hello team")
                .next()
                .is_some()
    });
}
