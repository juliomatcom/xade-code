//! Saved teams: composed in the Teams dialog and started from the Multi dialog, or saved from a
//! running Multi-Session and deleted afterwards.

use std::path::Path;

use egui::accesskit::Role;
use egui::{Key, Modifiers};
use egui_kittest::kittest::{NodeT, Queryable};
use xade::icons;

use crate::support::Xade;

fn git(dir: &Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    assert!(ok, "git {args:?} in {dir:?} (git is needed for this flow)");
}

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
    x.ui.get_by_label(xade::i18n::EN.agents.teams_template_blank)
        .click();
    x.settle();
    x.fill(xade::i18n::EN.agents.teams_name_field, "Crew");
    // Instructions are written before the team is first saved, and saved with it.
    x.ui.get_by_label(xade::i18n::EN.agents.teams_tab_instructions)
        .click();
    x.settle();
    x.fill(
        xade::i18n::EN.agents.teams_instructions_field,
        "@fake-model leads.",
    );
    x.ui.get_by_label(xade::i18n::EN.agents.teams_save).click();
    x.wait_for("the saved team", |ui| {
        ui.query_by_label("New team (unsaved)").is_none()
    });
    x.wait_until("the instructions on disk", |x| {
        x.team_files("instructions.md") == ["@fake-model leads."]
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

    x.open_new_team();
    x.settle();
    x.ui.get_all_by_role(egui::accesskit::Role::ComboBox)
        .find(|n| format!("{n:?}").contains("one-off"))
        .expect("the team dropdown")
        .click();
    x.settle();
    x.ui.get_by_label_contains("Crew, @").click();
    x.settle();
    x.ui.get_by_label(xade::i18n::EN.windows.mm_start).click();
    let crew_menu = icons::with(icons::MULTI, "Crew");
    x.wait_for("the team's window", |ui| {
        ui.query_by_label(&crew_menu).is_some()
    });
    x.write_where(xade::i18n::EN.windows.multi_tab_team, "@fake-model: go");
    x.press(Modifiers::COMMAND, Key::Enter);
    x.wait_until("the first prompt", |x| !x.prompts().is_empty());
    let prompt = x.prompts()[0].clone();
    let at = |what: &str| {
        prompt
            .find(what)
            .unwrap_or_else(|| panic!("no {what} in {prompt}"))
    };
    assert_eq!(at("[Team Session Instructions]"), 0);
    assert!(at("[Team Session Instructions]") < at("[Xade Rich Output]"));
    assert!(
        at("[Xade Rich Output]")
            < at("[Team Instructions]\n@fake-model leads.\n[End Team Instructions]")
    );
    assert!(
        at("[Team Instructions]\n@fake-model leads.\n[End Team Instructions]")
            < at("You are @fake-model")
    );
    assert!(at("You are @fake-model") < at("[Xade Memory]"));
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
        ["@fake-model leads.", "@fake-model leads."]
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
        x.ui.get_by_label(en.agents.teams_template_blank).click();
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

    x.open_new_team();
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

    x.open_new_team();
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

/// Once a team was used, one click in the top bar starts it again, one click starts a solo
/// session, and `+` beside a team's tab starts that team.
#[test]
fn a_saved_team_and_a_solo_session_each_start_with_one_click() {
    let en = &xade::i18n::EN;
    let mut x = Xade::start(&[("README.md", "hi")], [1280.0, 800.0]);
    let counts = |x: &Xade| {
        let app = x.ui.state();
        let solo = app
            .sessions
            .values()
            .filter(|vm| vm.session.multi_session_id.is_none())
            .count();
        (app.multi_sessions.len(), solo)
    };
    // No team yet: the button opens the dialog, which saves one.
    x.ui.get_by_label(en.windows.top_team).click();
    x.settle();
    x.pick_starter_template(en.agents.teams_template_blank);
    x.ui.get_by_role_and_label(Role::TextInput, en.windows.mm_save_as_team)
        .click();
    x.settle();
    x.type_text("Crew");
    x.ui.get_by_label(en.windows.mm_start).click();
    x.wait_for("the team on its button", |ui| {
        ui.query_by_label(en.windows.top_team)
            .is_some_and(|n| n.value().is_some_and(|v| v.contains("Crew")))
    });
    x.wait_until("the first team session", |x| counts(x) == (1, 1));

    x.ui.get_by_label(en.windows.top_team).click();
    x.wait_until("a second team session", |x| counts(x) == (2, 1));
    x.settle();
    // The sidebar's team button has the same name and comes first.
    x.ui.get_all_by_role_and_label(Role::Button, &(en.windows.tab_team_tip)("Crew"))
        .last()
        .unwrap()
        .click();
    x.wait_until("a third team session", |x| counts(x) == (3, 1));
    x.settle();
    let solo =
        x.ui.get_all_by_role_and_label(Role::Button, en.windows.top_new_session)
            .next()
            .unwrap();
    solo.click();
    x.wait_until("a second solo session", |x| counts(x) == (3, 2));

    // After a restart the button still has the team used here, not the first one by name.
    let other = xade_core::SavedTeam {
        id: xade_core::TeamId::new(),
        name: "Able".into(),
        members: vec![xade_core::SavedTeamMember {
            provider_id: xade_core::ProviderId::Claude,
            model_id: "fake-model".into(),
            effort: xade_core::Effort::Default,
            name: String::new(),
            lead: false,
            role: String::new(),
        }],
        style: None,
        builders_use_worktrees: false,
        bare_handles: true,
    };
    let id = other.id.0.simple().to_string();
    x.write_data(
        &format!("teams/able-{}/team.json", &id[..8]),
        &serde_json::to_string(&other).unwrap(),
    );
    let mut x = x.restart([1280.0, 800.0]);
    x.wait_for("the last team on its button", |ui| {
        ui.query_by_label(en.windows.top_team)
            .is_some_and(|n| n.value().is_some_and(|v| v.contains("Crew")))
    });
    x.ui.get_by_label(en.windows.top_team_menu).click();
    x.settle();
    assert!(x.ui.query_by_label_contains("Able, @").is_some());
}

/// The solo button's arrow opens the message box's model picker: a pick starts nothing, names the
/// button and is what the next click starts. A model picked in a message box is followed too.
#[test]
fn the_solo_arrow_chooses_the_model_the_next_click_starts() {
    let en = &xade::i18n::EN;
    let mut x = Xade::start_with_codex([1280.0, 800.0]);
    let button = |x: &Xade| {
        let mut all =
            x.ui.get_all_by_role_and_label(Role::Button, en.windows.top_new_session);
        all.next().unwrap().value().unwrap_or_default()
    };
    let models = |x: &Xade| {
        let sessions = x.ui.state().sessions.values();
        let mut ids: Vec<_> = sessions.map(|vm| vm.session.model_id.clone()).collect();
        ids.sort();
        ids
    };
    assert_eq!(button(&x), "Fake model");
    assert_eq!(models(&x), ["fake-model"]);
    x.ui.get_by_label(en.windows.top_solo_menu).click();
    x.settle();
    x.ui.get_by_role_and_label(Role::Button, "Fake Codex")
        .click();
    x.settle();
    x.ui.get_by_role_and_label(Role::Button, "Codex thinker")
        .click();
    x.settle();
    // The thinking slider is the message box's too.
    x.ui.get_by_role(Role::Slider).focus();
    x.settle();
    x.ui.key_press(egui::Key::ArrowRight);
    x.settle();
    x.ui.key_press(egui::Key::Escape);
    x.settle();
    assert_eq!(button(&x), "Codex thinker");
    assert_eq!(models(&x), ["fake-model"], "only chosen");
    x.ui.get_all_by_role_and_label(Role::Button, en.windows.top_new_session)
        .next()
        .unwrap()
        .click();
    x.wait_until("a session on the chosen model", |x| {
        models(x) == ["codex-thinker", "fake-model"]
    });
    x.settle();

    x.ui.get_by_role_and_label(Role::ComboBox, "Codex thinker \u{b7} Low")
        .click();
    x.settle();
    x.ui.get_by_role_and_label(Role::Button, "Codex model")
        .click();
    x.settle();
    x.ui.key_press(egui::Key::Escape);
    x.wait_until("the button follows the message box", |x| {
        button(x) == "Codex model"
    });
}

/// A one-off saved from its header takes `/remember -t` at once; deleting the team leaves the
/// chat, which opens again as a one-off.
#[test]
fn a_running_team_is_saved_and_then_deleted() {
    let mut x = Xade::start(&[("README.md", "hi")], [1280.0, 800.0]);
    x.open_new_team();
    x.settle();
    // Blank keeps the old one-off behavior: unaddressed messages wake every member.
    x.pick_starter_template(xade::i18n::EN.agents.teams_template_blank);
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
        ui.query_by_label_contains("@fake-model \u{00B7} @fake-model-2")
            .is_some()
    });
    x.ui.get_by_label_contains("@fake-model \u{00B7} @fake-model-2")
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

/// A saved team's lead opens as the sticky To: pill; an inline `@other:` overrides for one
/// message only and the next unprefixed message targets the lead again.
#[test]
fn a_lead_pill_is_sticky_and_inline_target_overrides_once() {
    use crate::fake_provider::STICKY_PROMPT;
    let en = &xade::i18n::EN;
    let mut x = Xade::start(&[("README.md", "hi")], [1280.0, 800.0]);
    x.ui.get_by_label(icons::MENU).click();
    x.settle();
    x.ui.get_by_label(&icons::with(icons::MULTI, en.windows.menu_teams))
        .click();
    x.settle();
    x.ui.get_by_label(&icons::with(icons::PLUS, en.agents.teams_new))
        .click();
    x.settle();
    x.ui.get_by_label(en.agents.teams_template_blank).click();
    x.settle();
    x.fill(en.agents.teams_name_field, "Crew");
    x.ui.get_by_label(&(en.agents.teams_member_lead)("fake-model-2"))
        .click();
    x.settle();
    x.ui.get_by_label(en.agents.teams_save).click();
    x.wait_for("the saved team", |ui| {
        ui.query_by_label(en.agents.teams_new_unsaved).is_none()
    });
    x.ui.get_by_label(en.app.dialog_close).click();
    x.settle();

    x.open_new_team();
    x.settle();
    x.ui.get_all_by_role(Role::ComboBox)
        .find(|n| format!("{n:?}").contains("one-off"))
        .expect("the team dropdown")
        .click();
    x.settle();
    // By keyboard: Enter picks the team and closes the list.
    x.ui.get_by_label_contains("Crew, @").focus();
    x.settle();
    x.ui.key_press(egui::Key::Enter);
    x.settle();
    assert!(x.ui.query_by_label_contains("Crew, @").is_none());
    x.settle();
    x.ui.get_by_label(en.windows.mm_start).click();
    let crew_menu = icons::with(icons::MULTI, "Crew");
    x.wait_for("the team's window", |ui| {
        ui.query_by_label(&crew_menu).is_some()
    });

    let send = |x: &mut Xade, text: &str, want_prompts: usize| {
        x.write_where(en.windows.multi_tab_team, text);
        x.press(Modifiers::COMMAND, Key::Enter);
        x.wait_until("the teammate's prompt", |x| {
            x.prompts().len() >= want_prompts
        });
        assert_eq!(
            x.prompts().len(),
            want_prompts,
            "extra member woke for {text:?}"
        );
        x.prompts()
    };

    // The window opens targeting the lead without any `@handle:` prefix.
    let prompts = send(&mut x, &format!("{STICKY_PROMPT} first"), 1);
    assert!(
        prompts[0].contains("You are @fake-model-2") && prompts[0].ends_with("STICKY_REPLY first"),
        "{}",
        prompts[0]
    );

    // The pill stays sticky after the input is cleared.
    let prompts = send(&mut x, &format!("{STICKY_PROMPT} second"), 2);
    assert_eq!(prompts[1], format!("{STICKY_PROMPT} second"));

    // An inline handle overrides for this message only.
    let prompts = send(&mut x, &format!("@fake-model: {STICKY_PROMPT} other"), 3);
    assert!(
        prompts[2].contains("You are @fake-model") && prompts[2].ends_with("STICKY_REPLY other"),
        "{}",
        prompts[2]
    );

    // The next unprefixed message targets the sticky lead again.
    let prompts = send(&mut x, &format!("{STICKY_PROMPT} back"), 4);
    assert_eq!(prompts[3], format!("{STICKY_PROMPT} back"));
    let tab_y =
        x.ui.get_by_label(en.windows.multi_tab_team)
            .rect()
            .center()
            .y;
    x.ui.get_all_by_label("fake-model-2")
        .find(|n| n.rect().y_range().contains(tab_y))
        .expect("@fake-model-2 tab")
        .click();
    x.settle();
    x.wait_for("the sticky lead's transcript", |ui| {
        ui.query_all_by_label_contains("STICKY_REPLY back")
            .next()
            .is_some()
    });
}

/// A saved team with a Lead and a Builder opens on the Lead's To: pill; a Builder broadcast
/// reaches only the Lead, and reopening the chat restores the Lead pill.
#[test]
fn a_lead_role_routes_the_team() {
    use crate::fake_provider::STICKY_PROMPT;
    let en = &xade::i18n::EN;
    let mut x = Xade::start(&[("README.md", "hi")], [1280.0, 800.0]);
    x.ui.get_by_label(icons::MENU).click();
    x.settle();
    x.ui.get_by_label(&icons::with(icons::MULTI, en.windows.menu_teams))
        .click();
    x.settle();
    x.ui.get_by_label(&icons::with(icons::PLUS, en.agents.teams_new))
        .click();
    x.settle();
    x.ui.get_by_label(en.agents.teams_template_blank).click();
    x.settle();
    x.fill(en.agents.teams_name_field, "Crew");
    for (handle, role) in [
        ("fake-model", en.agents.teams_role_lead),
        ("fake-model-2", en.agents.teams_role_builder),
    ] {
        x.ui.get_by_role_and_label(Role::ComboBox, &(en.agents.teams_role_field)(handle))
            .click();
        x.settle();
        x.ui.get_by_label(role).click();
        x.settle();
    }

    // A typed role that starts like a built-in stays as typed, and the Lead keeps the role.
    let builder = (en.agents.teams_role_field)("fake-model-2");
    x.ui.get_by_role_and_label(Role::ComboBox, &builder).click();
    x.settle();
    x.ui.get_by_label(en.agents.teams_role_other).click();
    x.settle();
    x.ui.get_by_label(en.agents.teams_role_other)
        .type_text("Lead architect");
    x.settle();
    x.press(Modifiers::NONE, Key::Enter);
    x.settle();
    assert!(x.ui.query_by_label(en.agents.teams_role_other).is_none());
    assert!(x.ui.query_by_label(en.agents.teams_no_lead_hint).is_none());

    x.ui.get_by_label(en.agents.teams_save).click();
    x.wait_for("the saved team", |ui| {
        ui.query_by_label(en.agents.teams_new_unsaved).is_none()
    });
    x.ui.get_by_label(en.app.dialog_close).click();
    x.settle();

    x.open_new_team();
    x.settle();
    x.ui.get_all_by_role(Role::ComboBox)
        .find(|n| format!("{n:?}").contains("one-off"))
        .expect("the team dropdown")
        .click();
    x.settle();
    x.ui.get_by_label_contains("Crew, @").click();
    x.settle();
    assert!(
        x.ui.get_all_by_role(Role::ComboBox)
            .any(|n| n.value().as_deref() == Some("Lead architect")),
        "the start dialog shows the typed role"
    );
    x.ui.get_by_label(en.windows.mm_start).click();
    let crew_menu = icons::with(icons::MULTI, "Crew");
    x.wait_for("the team's window", |ui| {
        ui.query_by_label(&crew_menu).is_some()
    });
    let pill_selected = |x: &Xade, handle: &str| {
        x.ui.get_all_by_label(&format!("@{handle}")).any(|n| {
            matches!(
                n.accesskit_node().toggled(),
                Some(egui::accesskit::Toggled::True)
            )
        })
    };
    x.wait_for("To: is on the Lead", |ui| {
        ui.get_all_by_label("@fake-model").any(|n| {
            matches!(
                n.accesskit_node().toggled(),
                Some(egui::accesskit::Toggled::True)
            )
        })
    });
    assert!(pill_selected(&x, "fake-model"), "To: is not on the Lead");
    assert!(!pill_selected(&x, "fake-model-2"));

    // An unprefixed message opens on the Lead.
    x.write_where(en.windows.multi_tab_team, &format!("{STICKY_PROMPT} first"));
    x.press(Modifiers::COMMAND, Key::Enter);
    x.wait_until("the Lead's prompt", |x| !x.prompts().is_empty());
    assert!(x.prompts()[0].contains("You are @fake-model"));

    // The Builder's broadcast is rerouted to the Lead only.
    x.write_where(en.windows.multi_tab_team, "@fake-model-2: TRIGGER_DIRECT");
    x.press(Modifiers::COMMAND, Key::Enter);
    x.wait_until("the Lead's broadcast prompt", |x| {
        x.prompts()
            .iter()
            .any(|p| p.contains("Direct plan for two"))
    });
    let prompts = x.prompts();
    assert_eq!(
        prompts
            .iter()
            .filter(|p| p.contains("You are @fake-model-2"))
            .count(),
        1,
        "the Builder must not wake for its own rerouted broadcast"
    );
    assert!(prompts.iter().any(|p| {
        p.contains("Direct message from @fake-model-2 (only you see this):")
            && p.contains("Direct plan for two")
    }));
    let label = (en.windows.multi_to_members)("fake-model-2", "@fake-model");
    x.wait_for("the broadcast on the Team feed", |ui| {
        ui.query_by_label(label.as_str()).is_some()
            && ui.query_by_label_contains("Direct plan for two").is_some()
    });
    // Closing a team with a turn still running asks first, so wait for the Lead's reply to end.
    x.wait_for("the Lead's reply", |ui| {
        ui.query_by_label_contains("Received direct message!")
            .is_some()
    });
    // The text shows before the turn ends, and `settle` does not wait for that.
    x.wait_until("the team to go idle", |x| x.ui.state().busy_sessions() == 0);

    x.press(Modifiers::COMMAND, Key::W);
    x.wait_for("the window to close", |ui| {
        ui.query_by_label(en.windows.multi_tab_team).is_none()
    });
    x.ui.get_by_label(&icons::with(icons::HOME, en.windows.top_home))
        .click();
    x.settle();
    x.wait_for("the card on Home", |ui| {
        ui.query_by_label_contains("@fake-model \u{00B7} @fake-model-2")
            .is_some()
    });
    x.ui.get_by_label_contains("@fake-model \u{00B7} @fake-model-2")
        .click();
    x.wait_for("the reopened team", |ui| {
        ui.query_by_label(en.windows.multi_tab_team).is_some()
    });
    x.ui.run_ok();
    assert!(
        pill_selected(&x, "fake-model"),
        "To: did not return to the Lead after reopening"
    );
    assert!(!pill_selected(&x, "fake-model-2"));
}

/// A template card fills an editable draft; saving it starts a Plan together first team with
/// its Lead on the To: pill, and picking the template again still has its single Builder.
#[test]
fn a_team_starts_from_a_template() {
    use crate::fake_provider::STICKY_PROMPT;
    let en = &xade::i18n::EN;
    let mut x = Xade::start(&[("README.md", "hi")], [1280.0, 800.0]);
    x.ui.get_by_label(icons::MENU).click();
    x.settle();
    x.ui.get_by_label(&icons::with(icons::MULTI, en.windows.menu_teams))
        .click();
    x.settle();
    x.ui.get_by_label(&icons::with(icons::PLUS, en.agents.teams_new))
        .click();
    x.settle();
    x.ui.get_by_label(en.agents.teams_template_lead_reviewer_builder)
        .click();
    x.settle();
    x.ui.get_by_label(en.agents.teams_name_field).click();
    x.settle();
    x.press(Modifiers::COMMAND, Key::A);
    x.settle();
    x.type_text("Crew");
    x.settle();
    let builder = (en.agents.teams_duplicate)("fake-model-3");
    x.ui.get_by_label(&builder).click();
    x.settle();
    assert!(
        x.ui.query_by_label(&(en.agents.teams_duplicate)("fake-model-4"))
            .is_some(),
        "duplicating the Builder did not add a fourth member"
    );
    x.ui.get_by_label(en.agents.teams_save).click();
    x.wait_for("the saved team", |ui| {
        ui.query_by_label(en.agents.teams_new_unsaved).is_none()
    });
    x.wait_until("the team file", |x| x.team_files("team.json").len() == 1);
    let json = x.team_files("team.json").pop().unwrap();
    assert!(
        json.contains("\"name\": \"Crew\""),
        "the template team was not renamed: {json}"
    );
    assert!(
        json.contains("\"style\": \"plan_together_first\""),
        "the template style was not saved: {json}"
    );

    let start = icons::with(icons::NEW_SESSION, en.agents.teams_start);
    x.ui.get_by_label(&start).click();
    let crew_menu = icons::with(icons::MULTI, "Crew");
    x.wait_for("the team's window", |ui| {
        ui.query_by_label(&crew_menu).is_some()
    });
    let pill_selected = |x: &Xade, handle: &str| {
        x.ui.get_all_by_label(&format!("@{handle}")).any(|n| {
            matches!(
                n.accesskit_node().toggled(),
                Some(egui::accesskit::Toggled::True)
            )
        })
    };
    x.wait_for("To: is on the Lead", |ui| {
        ui.get_all_by_label("@fake-model").any(|n| {
            matches!(
                n.accesskit_node().toggled(),
                Some(egui::accesskit::Toggled::True)
            )
        })
    });
    assert!(pill_selected(&x, "fake-model"), "To: is not on the Lead");
    assert!(!pill_selected(&x, "fake-model-2"));
    let text = format!("{STICKY_PROMPT} first");
    let box_has_text = |x: &Xade| {
        x.ui.get_all_by_role(Role::MultilineTextInput)
            .any(|b| b.accesskit_node().value().as_deref() == Some(text.as_str()))
    };
    x.write_where(en.windows.multi_tab_team, &text);
    x.wait_until("the typed prompt", box_has_text);
    x.press(Modifiers::COMMAND, Key::Enter);
    // The first send right after Start is sometimes lost; retry it once until that is fixed.
    let sent = std::time::Instant::now();
    while x.prompts().is_empty() && sent.elapsed() < std::time::Duration::from_secs(3) {
        std::thread::sleep(std::time::Duration::from_millis(20));
        x.ui.run_ok();
    }
    if x.prompts().is_empty() {
        if !box_has_text(&x) {
            x.write_where(en.windows.multi_tab_team, &text);
            x.wait_until("the retyped prompt", box_has_text);
        }
        x.press(Modifiers::COMMAND, Key::Enter);
    }
    x.wait_until("the Lead's prompt", |x| !x.prompts().is_empty());
    let prompt = &x.prompts()[0];
    assert!(
        prompt.contains("How this team works: plan first."),
        "{prompt}"
    );
    assert!(
        prompt.contains("2. This team has a Lead: @fake-model."),
        "{prompt}"
    );

    x.ui.get_by_label(icons::MENU).click();
    x.settle();
    x.ui.get_by_label(&icons::with(icons::MULTI, en.windows.menu_teams))
        .click();
    x.settle();
    x.ui.get_by_label(&icons::with(icons::PLUS, en.agents.teams_new))
        .click();
    x.settle();
    x.ui.get_by_label(en.agents.teams_template_lead_reviewer_builder)
        .click();
    x.settle();
    assert!(x.ui.query_by_label(&builder).is_some());
    assert!(
        x.ui.query_by_label(&(en.agents.teams_duplicate)("fake-model-4"))
            .is_none(),
        "the template draft kept the duplicated Builder"
    );
}

/// Parallel Builders: a Builder writes in its own git worktree, the Lead lands it, and the
/// cards show the worktree line, the landed file on the Lead's card, and the Builder's landed
/// line.
#[test]
fn parallel_builders_work_in_worktrees_and_the_lead_lands_their_work() {
    use crate::fake_provider::{WORKTREE_LAND_PROMPT, WORKTREE_WRITE_FILE, WORKTREE_WRITE_PROMPT};
    let en = &xade::i18n::EN;
    let mut x = Xade::start_prepared(&[("README.md", "hi\n")], [1280.0, 800.0], |ws| {
        git(ws, &["init", "-q"]);
        git(ws, &["add", "-A"]);
        git(ws, &["commit", "-q", "-m", "init"]);
    });
    x.ui.get_by_label(icons::MENU).click();
    x.settle();
    x.ui.get_by_label(&icons::with(icons::MULTI, en.windows.menu_teams))
        .click();
    x.settle();
    x.ui.get_by_label(&icons::with(icons::PLUS, en.agents.teams_new))
        .click();
    x.settle();
    x.ui.get_by_label(en.agents.teams_template_parallel_builders)
        .click();
    x.settle();
    x.fill(en.agents.teams_name_field, "Crew WT");
    x.ui.get_by_label(en.agents.teams_save).click();
    x.wait_for("the saved team", |ui| {
        ui.query_by_label(en.agents.teams_new_unsaved).is_none()
    });
    x.ui.get_by_label(en.app.dialog_close).click();
    x.settle();

    x.open_new_team();
    x.settle();
    x.ui.get_all_by_role(Role::ComboBox)
        .find(|n| format!("{n:?}").contains("one-off"))
        .expect("the team dropdown")
        .click();
    x.settle();
    x.ui.get_by_label_contains("Crew WT, @").click();
    x.settle();
    x.ui.get_by_label(en.windows.mm_start).click();
    x.wait_for("the team's window", |ui| {
        ui.query_by_label(en.windows.multi_tab_team).is_some()
    });

    // The Builder writes into its worktree: the main folder does not have the file yet.
    x.write_where(
        en.windows.multi_tab_team,
        &format!("@fake-model-2: {WORKTREE_WRITE_PROMPT}"),
    );
    x.press(Modifiers::COMMAND, Key::Enter);
    x.wait_for("the Builder's unlanded card", |ui| {
        ui.query_all_by_label_contains("not in the main folder yet")
            .next()
            .is_some()
    });
    assert!(x.read_file(WORKTREE_WRITE_FILE).is_none());

    // The Lead lands it; the file appears in the main folder, the Builder's card says landed,
    // and the Lead's card lists the file.
    x.write_where(
        en.windows.multi_tab_team,
        &format!("@fake-model: {WORKTREE_LAND_PROMPT}"),
    );
    x.press(Modifiers::COMMAND, Key::Enter);
    x.wait_until("the landed file", |x| {
        x.read_file(WORKTREE_WRITE_FILE).is_some()
    });
    x.wait_for("the Builder's landed card", |ui| {
        ui.query_all_by_label_contains(en.chat.worktree_landed)
            .next()
            .is_some()
    });
    x.wait_for("the Lead's result card", |ui| {
        ui.query_all_by_label(en.chat.result_show_checks_files)
            .next()
            .is_some()
            || ui
                .query_all_by_label(en.chat.result_show_files)
                .next()
                .is_some()
    });
    // The card can relabel or collapse as checks and files arrive, so expand it until the file shows.
    let start = std::time::Instant::now();
    while x
        .ui
        .query_all_by_label_contains(WORKTREE_WRITE_FILE)
        .next()
        .is_none()
    {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(20),
            "timed out waiting for the landed file on the Lead's card"
        );
        if let Some(expand) =
            x.ui.query_all_by_label(en.chat.result_show_checks_files)
                .last()
                .or_else(|| x.ui.query_all_by_label(en.chat.result_show_files).last())
        {
            expand.click();
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        x.ui.run_ok();
    }
}

/// Starting a one-off chat from the **Parallel Builders** starter template in New Multi-Session
/// creates real git worktrees for its two Builders and none for the Lead.
#[test]
fn new_multi_parallel_builders_template_creates_real_worktrees() {
    let en = &xade::i18n::EN;
    let mut x = Xade::start_prepared(&[("README.md", "hi\n")], [1280.0, 800.0], |ws| {
        git(ws, &["init", "-q"]);
        git(ws, &["add", "-A"]);
        git(ws, &["commit", "-q", "-m", "init"]);
    });
    x.open_new_team();
    x.settle();
    x.wait_for("the New Multi-Session modal", |ui| {
        ui.query_by_label(en.windows.mm_title_new).is_some()
    });
    x.pick_starter_template(en.agents.teams_template_parallel_builders);
    x.ui.get_by_label(en.windows.mm_start).click();
    x.wait_for("the Parallel Builders window", |ui| {
        ui.query_by_label(en.windows.multi_tab_team).is_some()
    });
    x.wait_until("the two Builder worktrees", |x| {
        let root = x.data_path("worktrees");
        let Ok(chats) = std::fs::read_dir(&root) else {
            return false;
        };
        chats.flatten().any(|chat| {
            let path = chat.path();
            let worktree = |handle: &str| {
                let dir = path.join(handle);
                dir.join(".git").is_file() && dir.join("README.md").is_file()
            };
            worktree("fake-model-2")
                && worktree("fake-model-3")
                && !path.join("fake-model").exists()
        })
    });
}
