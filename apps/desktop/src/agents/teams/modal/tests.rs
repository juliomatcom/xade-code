//! Unit tests of `modal`.

#![allow(clippy::unwrap_used)]

use super::*;
use xade_core::{ProviderId, TeamStyle};

fn team(name: &str) -> SavedTeam {
    SavedTeam {
        id: TeamId::new(),
        name: name.into(),
        members: vec![SavedTeamMember {
            provider_id: ProviderId::Claude,
            model_id: "m".into(),
            effort: Effort::Default,
            name: String::new(),
            lead: false,
            role: String::new(),
        }],
        style: None,
        builders_use_worktrees: false,
        bare_handles: true,
    }
}

#[test]
fn typing_survives_reports_and_a_conflict_waits_for_a_choice() {
    let saved = team("QA");
    let sent = std::cell::RefCell::new(Vec::new());
    let cmd = |c| sent.borrow_mut().push(c);
    let mut modal = TeamsModal::default();
    modal.select(&saved, &cmd);
    assert!(matches!(sent.borrow()[..], [ManagerCmd::ReadTeamDetail(_)]));
    let all = std::slice::from_ref(&saved);
    assert!(!modal.dirty(all));

    modal.on_detail(saved.id, "file".into(), 1, String::new(), 0);
    modal.instructions.as_mut().unwrap().common = "typed".into();
    assert!(modal.dirty(all));
    modal.on_detail(saved.id, "reread".into(), 2, String::new(), 0);
    assert_eq!(modal.instructions.as_ref().unwrap().common, "typed");

    modal.instructions.as_mut().unwrap().saving = Some("typed".into());
    modal.on_instructions_conflict(saved.id);
    let i = modal.instructions.as_ref().unwrap();
    assert!(i.conflict && i.saving.is_none() && modal.dirty(all));
    modal.instructions.as_mut().unwrap().saving = Some("typed".into());
    modal.on_instructions_saved(saved.id, 3);
    assert!(!modal.dirty(all));
    // Another team's reports change nothing.
    modal.on_detail(TeamId::new(), "other".into(), 4, String::new(), 0);
    assert_eq!(modal.instructions.as_ref().unwrap().common, "typed");
}

#[test]
fn an_untouched_roster_follows_a_save_made_elsewhere_and_an_edited_one_stays() {
    let before = team("QA");
    let mut after = before.clone();
    after.members[0].effort = Effort::High;
    after.name = "QA 2".into();
    let cmd = |_| {};
    for edited in [false, true] {
        let mut modal = TeamsModal::default();
        modal.select(&before, &cmd);
        if edited {
            modal.form.as_mut().unwrap().members[0].model_id = "mine".into();
        }
        modal.on_team_saved(Some(&before), &after, &cmd);
        let form = modal.form.as_ref().unwrap();
        assert_eq!(form.members != after.members, edited);
        assert_eq!(modal.name, "QA 2");
    }
    // Deleting the shown team moves on to another.
    let mut modal = TeamsModal::default();
    modal.select(&before, &cmd);
    modal.on_team_deleted(before.id, std::slice::from_ref(&after), &cmd);
    assert_eq!(modal.selected, Some(after.id));
    modal.on_team_deleted(after.id, &[], &cmd);
    assert!(modal.selected.is_none() && modal.form.is_none());
}

#[test]
fn an_untouched_style_follows_a_save_made_elsewhere_and_an_edited_one_stays() {
    let before = team("QA");
    let mut after = before.clone();
    after.style = Some(TeamStyle::OpenDiscussion);
    let cmd = |_| {};
    for edited in [false, true] {
        let mut modal = TeamsModal::default();
        modal.select(&before, &cmd);
        if edited {
            modal.form.as_mut().unwrap().style = Some(TeamStyle::PlanTogetherFirst);
        }
        modal.on_team_saved(Some(&before), &after, &cmd);
        assert_eq!(
            modal.form.as_ref().unwrap().style,
            edited
                .then_some(TeamStyle::PlanTogetherFirst)
                .or(after.style)
        );
    }
}

#[test]
fn an_untouched_worktree_flag_follows_a_save_made_elsewhere() {
    let before = team("QA");
    let mut after = before.clone();
    after.builders_use_worktrees = true;
    let cmd = |_| {};
    let mut modal = TeamsModal::default();
    modal.select(&before, &cmd);
    modal.on_team_saved(Some(&before), &after, &cmd);
    assert!(modal.form.as_ref().unwrap().builders_use_worktrees);
}

#[test]
fn changing_only_the_style_enables_save_and_clicking_the_picked_style_keeps_it() {
    let (_rt, mut app, saved) = team_app(2);
    app.open_teams(Some(saved.id), Tab::Members);
    let mut modal = app.teams_modal.take().unwrap();
    assert!(!modal.can_save(&app.saved_teams));
    modal.form.as_mut().unwrap().style = Some(TeamStyle::PlanTogetherFirst);
    assert!(modal.team_dirty(&app.saved_teams));
    assert!(modal.can_save(&app.saved_teams));
    modal.form.as_mut().unwrap().builders_use_worktrees = true;
    assert!(modal.team_dirty(&app.saved_teams));
    assert!(modal.can_save(&app.saved_teams));
    modal.form.as_mut().unwrap().builders_use_worktrees = false;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = tx;
    assert!(app.apply_team_action(&mut modal, Action::Save { overwrite: false }));
    let Some(ManagerCmd::SaveTeam(form)) = rx.try_recv().ok() else {
        panic!("style-only change was not saved");
    };
    assert_eq!(form.style, Some(TeamStyle::PlanTogetherFirst));

    let mut form = saved.clone();
    form.style = Some(TeamStyle::OpenDiscussion);
    choose_style(&mut form, TeamStyle::OpenDiscussion);
    assert_eq!(form.style, Some(TeamStyle::OpenDiscussion));
    choose_style(&mut form, TeamStyle::PlanTogetherFirst);
    assert_eq!(form.style, Some(TeamStyle::PlanTogetherFirst));
    // A saved None stays None until a segment is chosen.
    form.style = None;
    assert_eq!(form_style(&form), None);
    choose_style(&mut form, TeamStyle::OpenDiscussion);
    assert_eq!(form.style, Some(TeamStyle::OpenDiscussion));
}

#[test]
fn a_block_follows_its_member_through_a_rename_and_a_removal() {
    let mut saved = team("QA");
    saved.members = vec![saved.members[0].clone(); 3];
    let cmd = |_| {};
    let mut modal = TeamsModal::default();
    modal.select(&saved, &cmd);
    let file = "All\n\n[#m]\nOne\n\n[#M-3]\nThree\n\n[#gone]\nOld";
    modal.on_detail(saved.id, file.into(), 1, String::new(), 0);
    let doc = modal.instructions.as_ref().unwrap();
    assert_eq!(doc.orphans, [("gone".to_string(), "Old".to_string())]);
    assert!(!modal.instructions_dirty());

    // The first member gets a name; the second goes, so the third one's generated handle changes.
    modal.form.as_mut().unwrap().members[0].name = "lead".into();
    modal.form.as_mut().unwrap().members.remove(1);
    modal.instructions.as_mut().unwrap().remove_row(1);
    assert_eq!(modal.handles(), ["lead", "m"]);
    let doc = modal.instructions.as_ref().unwrap();
    assert_eq!(
        doc.text(&modal.handles()),
        "All\n\n[@lead]\nOne\n\n[@m]\nThree\n\n[@gone]\nOld"
    );
    assert!(modal.instructions_dirty());
}

#[test]
fn a_second_editor_trip_keeps_the_parked_draft() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-teams-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    let saved = team("QA");
    app.saved_teams = vec![saved.clone()];
    app.multi_create_parked = Some(crate::windows::multi::modal::MultiCreateState {
        workspace_id: xade_core::WorkspaceId::new(),
        cwd: "/tmp".into(),
        title: "Kept".into(),
        rows: Vec::new(),
        team: None,
        save_as: String::new(),
        source_session: None,
        lead: None,
        style: None,
        builders_use_worktrees: false,
        worktree_choice: None,
        template: None,
        instructions: String::new(),
    });
    app.open_teams(Some(saved.id), Tab::Instructions);
    let mut modal = app.teams_modal.take().unwrap();
    app.leave_team(&mut modal, Leave::Editor(Doc::Instructions));
    assert!(
        app.multi_create_parked.is_some(),
        "the parked draft was dropped"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn team_app(members: usize) -> (tokio::runtime::Runtime, App, SavedTeam) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-teams-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    let mut saved = team("QA");
    saved.members = vec![saved.members[0].clone(); members];
    app.saved_teams = vec![saved.clone()];
    (rt, app, saved)
}

#[test]
fn a_conflict_shows_on_the_instructions_tab() {
    let (_rt, mut app, saved) = team_app(2);
    app.open_teams(Some(saved.id), Tab::Members);
    let mut modal = app.teams_modal.take().unwrap();
    modal.on_detail(saved.id, "[#m]\nOne".into(), 1, String::new(), 0);
    modal.form.as_mut().unwrap().members[0].name = "lead".into();
    app.apply_team_action(&mut modal, Action::Save { overwrite: false });
    modal.on_instructions_conflict(saved.id);
    assert!(!modal.can_save(&app.saved_teams));
    assert_eq!(
        modal.tab(),
        Tab::Instructions,
        "Save is off and nothing says why"
    );
}

#[test]
fn reload_after_removal_restores_the_saved_roster_and_blocks() {
    let (_rt, mut app, saved) = team_app(2);
    app.open_teams(Some(saved.id), Tab::Members);
    let mut modal = app.teams_modal.take().unwrap();
    let file = "[#m]\nOne\n\n[#m-2]\nTwo";
    modal.on_detail(saved.id, file.into(), 1, String::new(), 0);
    modal.form.as_mut().unwrap().members.remove(0);
    modal.instructions.as_mut().unwrap().remove_row(0);
    app.apply_team_action(&mut modal, Action::Reload);
    modal.on_detail(saved.id, file.into(), 2, String::new(), 0);
    assert_eq!(modal.tab(), Tab::Members);
    assert_eq!(modal.form.as_ref().unwrap().members.len(), 2);
    assert_eq!(modal.instructions.as_ref().unwrap().blocks, ["One", "Two"]);
}

#[test]
fn reload_after_a_rename_drops_the_pending_rename() {
    let (_rt, mut app, saved) = team_app(2);
    app.open_teams(Some(saved.id), Tab::Members);
    let mut modal = app.teams_modal.take().unwrap();
    modal.on_detail(saved.id, "All\n\n[#m]\nOne".into(), 1, String::new(), 0);
    modal.form.as_mut().unwrap().members[0].name = "lead".into();
    app.apply_team_action(&mut modal, Action::Save { overwrite: false });
    modal.on_instructions_conflict(saved.id);
    app.apply_team_action(&mut modal, Action::Reload);
    modal.on_detail(saved.id, "All!\n\n[#m]\nOne".into(), 2, String::new(), 0);
    let form = modal.form.as_ref().unwrap();
    assert_eq!(form.members[0].name, "");
    let doc = modal.instructions.as_ref().unwrap();
    assert!(
        doc.orphans.is_empty(),
        "orphaned: {:?} handles {:?}",
        doc.orphans,
        modal.handles()
    );
    assert_eq!(doc.blocks, ["One", ""]);
}

fn member_with(model: &str, name: &str, lead: bool, role: &str) -> SavedTeamMember {
    SavedTeamMember {
        provider_id: ProviderId::Claude,
        model_id: model.into(),
        effort: Effort::Default,
        name: name.into(),
        lead,
        role: role.into(),
    }
}

#[test]
fn role_menu_inputs_store_english_builtins_and_one_lead_at_a_time() {
    let en = &crate::i18n::EN.agents;
    let es = &crate::i18n::Locale::Es.strings().agents;
    assert_eq!(role_from_input("  lead ", en), "Lead");
    assert_eq!(role_from_input("BUILDER", en), "Builder");
    assert_eq!(role_from_input("líder", es), "Lead");
    assert_eq!(
        role_from_input("Security  reviewer\n", en),
        "Security reviewer"
    );
    assert_eq!(role_display("Lead", en), "Lead");
    assert_eq!(role_display("Lead", es), "Líder");
    assert_eq!(role_display("", en), "No role");
    assert_eq!(role_display("Security reviewer", en), "Security reviewer");

    let mut form = team("Crew");
    form.members = vec![
        member_with("claude-opus-4-6", "", true, "Lead"),
        member_with("claude-sonnet-4-6", "", false, "Builder"),
        member_with("claude-haiku-4-5", "", false, ""),
    ];
    assert!(has_lead_role(&form.members));
    apply_role_choice(&mut form, None, 1, "Lead".into());
    assert_eq!(form.members[0].role, "");
    assert_eq!(form.members[1].role, "Lead");
    assert!(form.members[0].lead, "the old star setting is untouched");
    assert!(!has_lead_role(&[
        member_with("claude-opus-4-6", "", false, "Builder"),
        member_with("claude-sonnet-4-6", "", false, "")
    ]));
    assert!(has_any_role(&[
        member_with("claude-opus-4-6", "", false, "Builder"),
        member_with("claude-sonnet-4-6", "", false, "")
    ]));

    let modal = TeamsModal {
        form: Some(SavedTeam {
            id: TeamId::new(),
            name: "Crew".into(),
            members: vec![member_with("claude-opus-4-6", "", false, "Builder")],
            style: None,
            builders_use_worktrees: false,
            bare_handles: true,
        }),
        ..Default::default()
    };
    assert!(modal.can_save(&[]), "a team without a Lead still saves");
}

#[test]
fn duplicating_appends_a_copy_and_keeps_other_handles_and_blocks() {
    let mut form = SavedTeam {
        id: TeamId::new(),
        name: "Crew".into(),
        members: vec![
            member_with("claude-sonnet-4-6", "builder-1", false, "Builder"),
            member_with("claude-opus-4-6", "", false, "Reviewer"),
        ],
        style: None,
        builders_use_worktrees: false,
        bare_handles: true,
    };
    let handles = teams::member_handles(&form.members);
    assert_eq!(handles, ["builder-1", "opus"]);
    let mut doc = InstructionsDoc::from_loaded(
        "All.\n\n[@builder-1]\nBuild.\n\n[@opus]\nReview.",
        1,
        &handles,
    );
    duplicate_row(&mut form, Some(&mut doc), 0);
    assert_eq!(form.members.len(), 3);
    let copy = &form.members[2];
    assert_eq!(copy.name, "builder-2");
    assert_eq!(copy.role, "Builder");
    assert!(!copy.lead);
    assert_eq!(copy.model_id, "claude-sonnet-4-6");
    let after = teams::member_handles(&form.members);
    assert_eq!(after, ["builder-1", "opus", "builder-2"]);
    assert_eq!(doc.blocks, ["Build.", "Review.", "Build."]);

    // A Lead copy is not a Lead, and a blank name stays blank.
    form.members[0].role = "Lead".into();
    duplicate_row(&mut form, Some(&mut doc), 0);
    assert_eq!(form.members[3].role, "");
    assert_eq!(form.members[3].name, "builder-3");
    form.members[1].name.clear();
    duplicate_row(&mut form, Some(&mut doc), 1);
    assert_eq!(form.members[4].name, "");
    let handles = teams::member_handles(&form.members);
    assert_eq!(
        &handles[..2],
        ["builder-1", "opus"],
        "the existing rows keep their handles"
    );
    assert_eq!(doc.blocks.last().map(String::as_str), Some("Review."));
}

#[test]
fn worktree_checkbox_follows_builder_count_unless_the_user_chose() {
    // The automatic rule: on at two or more Builders, off below.
    for (builders, expected) in [
        (0, false),
        (1, false),
        (2, true),
        (3, true),
        (4, true),
        (1, false),
        (0, false),
    ] {
        assert_eq!(next_worktree_flag(None, builders), expected, "{builders}");
    }
    // Once the user clicks it, their choice stays across every transition.
    for choice in [true, false] {
        for builders in 0..=4 {
            assert_eq!(next_worktree_flag(Some(choice), builders), choice);
        }
    }
    // Transitions through the form: 1 -> 2 turns it on, 2 -> 1 turns it off.
    let mut form = SavedTeam {
        id: TeamId::new(),
        name: "Crew".into(),
        members: vec![member_with("claude-opus-4-6", "", false, "Builder")],
        style: None,
        builders_use_worktrees: false,
        bare_handles: true,
    };
    apply_role_choice(&mut form, None, 0, "Builder".into());
    assert!(!form.builders_use_worktrees);
    form.members
        .push(member_with("claude-sonnet-4-6", "", false, "Builder"));
    sync_worktree_flag(&mut form, None);
    assert!(form.builders_use_worktrees);
    form.members.pop();
    sync_worktree_flag(&mut form, None);
    assert!(!form.builders_use_worktrees);

    // A user click (false at two Builders) stays when the count changes.
    form.members
        .push(member_with("claude-sonnet-4-6", "", false, "Builder"));
    sync_worktree_flag(&mut form, Some(false));
    assert!(!form.builders_use_worktrees);
    form.members.pop();
    sync_worktree_flag(&mut form, Some(false));
    assert!(!form.builders_use_worktrees);

    // A loaded team's value differing from the automatic one counts as the user's choice.
    let mut loaded = form.clone();
    loaded
        .members
        .push(member_with("claude-sonnet-4-6", "", false, "Builder"));
    loaded.builders_use_worktrees = false;
    assert_eq!(loaded_worktree_choice(&loaded), Some(false));
    loaded.builders_use_worktrees = true;
    assert_eq!(loaded_worktree_choice(&loaded), None);
}

#[test]
fn preview_shows_worktree_rules_with_the_placeholder_folder() {
    let form = SavedTeam {
        id: TeamId::new(),
        name: "Crew".into(),
        members: vec![
            member_with("claude-opus-4-6", "", false, "Lead"),
            member_with("claude-sonnet-4-6", "", false, "Builder"),
        ],
        style: None,
        builders_use_worktrees: true,
        bare_handles: true,
    };
    let handles = teams::member_handles(&form.members);
    let doc = InstructionsDoc::from_loaded("", 0, &handles);
    let preview = preview_text(&form, &doc, &handles, Part::Everyone);
    assert!(preview.contains("@sonnet in <its own folder>"), "{preview}");
    assert!(preview.contains("Only the Lead lands"), "{preview}");
    assert!(
        preview.contains(
            "Each Builder has its own copy of the project: finish your task there and report; do not edit the main folder."
        ),
        "{preview}"
    );
    assert!(!preview.contains("Builders share one folder"));
    let builder_preview = preview_text(&form, &doc, &handles, Part::Member(1));
    assert!(
        builder_preview.contains(
            "You are @sonnet, part of a multi-model team. You work in your own copy of the project: <its own folder>."
        ),
        "{builder_preview}"
    );
}

#[test]
fn preview_matches_core_team_text_for_the_unsaved_form() {
    let mut form = SavedTeam {
        id: TeamId::new(),
        name: "Crew".into(),
        members: vec![
            member_with("claude-opus-4-6", "", false, "Lead"),
            member_with("claude-sonnet-4-6", "", false, "Builder"),
        ],
        style: None,
        builders_use_worktrees: false,
        bare_handles: true,
    };
    let handles = teams::member_handles(&form.members);
    assert_eq!(handles, ["opus", "sonnet"]);
    let raw = "All.\n\n[@opus]\nOnly opus.\n\n[@gone]\nNobody reads.";
    let doc = InstructionsDoc::from_loaded(raw, 1, &handles);
    let roles = cleaned_form_roles(&form.members, &handles);
    let style = resolve_style(form.style, true);
    let expected = format!(
        "{}\n\n{}\n\n{}",
        lead_rule("opus", false),
        format_team_roles(&roles, style).unwrap(),
        format_team_instructions(raw, None).0.unwrap()
    );
    assert_eq!(
        preview_text(&form, &doc, &handles, Part::Everyone),
        expected
    );
    let member = preview_text(&form, &doc, &handles, Part::Member(0));
    assert!(member.ends_with("Only for you (@opus):\nOnly opus."));
    assert_eq!(
        preview_text(&form, &doc, &handles, Part::Orphan(0)),
        crate::i18n::EN.agents.teams_instructions_orphan
    );

    // A picked style reaches the preview through the same core functions.
    form.style = Some(TeamStyle::PlanTogetherFirst);
    let expected = format!(
        "{}\n\n{}\n\n{}",
        lead_rule("opus", false),
        format_team_roles(&roles, Some(TeamStyle::PlanTogetherFirst)).unwrap(),
        format_team_instructions(raw, None).0.unwrap()
    );
    assert_eq!(
        preview_text(&form, &doc, &handles, Part::Everyone),
        expected
    );
    form.style = Some(TeamStyle::OpenDiscussion);
    let expected = format!(
        "{}\n\n{}\n\n{}",
        lead_rule("opus", true),
        format_team_roles(&roles, Some(TeamStyle::OpenDiscussion)).unwrap(),
        format_team_instructions(raw, None).0.unwrap()
    );
    assert_eq!(
        preview_text(&form, &doc, &handles, Part::Everyone),
        expected
    );

    // Unsaved role edits change the preview through the same core functions.
    form.members[0].role = "Reviewer".into();
    form.style = None;
    let roles = cleaned_form_roles(&form.members, &handles);
    let expected = format!(
        "{}\n\n{}",
        format_team_roles(&roles, None).unwrap(),
        format_team_instructions(raw, None).0.unwrap()
    );
    assert_eq!(
        preview_text(&form, &doc, &handles, Part::Everyone),
        expected
    );

    let empty = SavedTeam {
        id: TeamId::new(),
        name: "Crew".into(),
        members: vec![member_with("claude-opus-4-6", "", false, "")],
        style: None,
        builders_use_worktrees: false,
        bare_handles: true,
    };
    let empty_handles = teams::member_handles(&empty.members);
    let empty_doc = InstructionsDoc::from_loaded("", 0, &empty_handles);
    assert_eq!(
        preview_text(&empty, &empty_doc, &empty_handles, Part::Everyone),
        crate::i18n::EN.agents.teams_preview_empty
    );
}

#[test]
fn instructions_unknown_handles_check_common_and_member_blocks_not_orphans() {
    let handles = vec!["opus-1".to_string(), "neon-1".to_string()];
    let doc = InstructionsDoc::from_loaded(
        "Ask @neon-2 and @ghost.\n\n[@opus-1]\nSee @opus-2.\n\n[@gone]\nMentions @orphan.",
        1,
        &handles,
    );
    let unknown = unknown_in_instructions(&doc, &handles);
    assert_eq!(
        unknown,
        vec![
            ("neon-2".to_string(), Some("neon-1".to_string())),
            ("ghost".to_string(), None),
            ("opus-2".to_string(), Some("opus-1".to_string())),
        ]
    );
}

/// Every text a frame of the dialog paints, with its rect, for a saved team of `members`.
fn dialog_texts(members: usize, tab: Tab) -> Vec<(String, egui::Rect)> {
    let mut saved = team("QA");
    saved.members = (0..members).map(|_| saved.members[0].clone()).collect();
    dialog_texts_for(saved, tab)
}

fn dialog_texts_for(saved: SavedTeam, tab: Tab) -> Vec<(String, egui::Rect)> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-teams-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    let id = saved.id;
    app.saved_teams = vec![saved];
    app.open_teams(Some(id), tab);
    let mut out = Vec::new();
    for _ in 0..4 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 1000.0),
            )),
            ..Default::default()
        };
        let mut full = ctx.run_ui(input, |ui| show(&mut app, ui.ctx()));
        full.textures_delta.clear();
        out.clear();
        // What is clipped away (the rows under a list's fold) does not count.
        fn walk(s: &egui::Shape, clip: egui::Rect, v: &mut Vec<(String, egui::Rect)>) {
            match s {
                egui::Shape::Text(t) => {
                    let rect = t.galley.rect.translate(t.pos.to_vec2()).intersect(clip);
                    if rect.is_positive() {
                        v.push((t.galley.text().to_string(), rect));
                    }
                }
                egui::Shape::Vec(l) => l.iter().for_each(|s| walk(s, clip, v)),
                _ => {}
            }
        }
        full.shapes
            .iter()
            .for_each(|c| walk(&c.shape, c.clip_rect, &mut out));
    }
    let _ = std::fs::remove_dir_all(&dir);
    out
}

/// The text drawn that contains `needle`.
fn find(texts: &[(String, egui::Rect)], needle: &str) -> egui::Rect {
    texts
        .iter()
        .find(|(t, _)| t.contains(needle))
        .unwrap_or_else(|| panic!("no {needle:?} in {texts:?}"))
        .1
}

#[test]
fn the_style_strip_hides_with_no_roles_and_no_style_and_explains_the_choice() {
    let en = &crate::i18n::EN.agents;
    let mut form = team("QA");
    form.members = vec![form.members[0].clone(), form.members[0].clone()];
    let texts = dialog_texts_for(form.clone(), Tab::Members);
    for label in [
        en.teams_style_lead_directs,
        en.teams_style_plan_first,
        en.teams_style_open_discussion,
    ] {
        assert!(
            !texts.iter().any(|(text, _)| text == label),
            "no strip without roles or style: {texts:?}"
        );
    }
    assert!(!texts.iter().any(|(text, _)| text == en.teams_no_lead_hint));

    form.style = Some(TeamStyle::OpenDiscussion);
    let texts = dialog_texts_for(form.clone(), Tab::Members);
    assert!(texts
        .iter()
        .any(|(text, _)| text == en.teams_style_open_discussion));
    assert!(texts
        .iter()
        .any(|(text, _)| text == en.teams_style_open_discussion_hint));
    assert!(!texts.iter().any(|(text, _)| text == en.teams_no_lead_hint));

    form.members[0].role = "Builder".into();
    form.members[1].role = "Reviewer".into();
    form.style = Some(TeamStyle::PlanTogetherFirst);
    assert_eq!(style_strip_line(&form, en), Some(en.teams_style_needs_lead));
    assert_eq!(
        form_style(&form),
        Some(TeamStyle::PlanTogetherFirst),
        "the saved choice stays highlighted until a Lead is added"
    );

    form.members[0].role = "Lead".into();
    assert_eq!(
        style_strip_line(&form, en),
        Some(en.teams_style_plan_first_hint)
    );
    form.style = None;
    assert_eq!(
        style_strip_line(&form, en),
        Some(en.teams_style_lead_directs_hint)
    );
    form.members[0].role = "Builder".into();
    assert_eq!(style_strip_line(&form, en), Some(en.teams_no_lead_hint));
    form.style = Some(TeamStyle::OpenDiscussion);
    assert_eq!(
        style_strip_line(&form, en),
        Some(en.teams_style_open_discussion_hint)
    );
}

#[test]
fn members_tab_hides_the_star_for_a_lead_role_and_shows_the_no_lead_hint() {
    let mut saved = team("QA");
    saved.members = vec![team("QA").members[0].clone(), team("QA").members[0].clone()];
    saved.members[0].role = "Builder".into();
    let texts = dialog_texts_for(saved.clone(), Tab::Members);
    assert!(
        texts
            .iter()
            .any(|(text, _)| text == crate::i18n::EN.agents.teams_no_lead_hint),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .filter(|(text, _)| text == crate::ui::icons::STAR)
            .count()
            > 0,
        "the stars show while no row has the Lead role"
    );

    saved.members[0].role = "Lead".into();
    let texts = dialog_texts_for(saved, Tab::Members);
    assert!(
        !texts
            .iter()
            .any(|(text, _)| text == crate::i18n::EN.agents.teams_no_lead_hint),
        "{texts:?}"
    );
    assert_eq!(
        texts
            .iter()
            .filter(|(text, _)| text == crate::ui::icons::STAR)
            .count(),
        1,
        "only the team picture's Lead chip keeps a star"
    );
}

#[test]
fn the_members_tab_keeps_the_dialog_same_size_and_position_for_two_and_seven_members() {
    let en = &crate::i18n::EN.agents;
    let two = dialog_texts(2, Tab::Members);
    let seven = dialog_texts(7, Tab::Members);
    for needle in [en.teams_title, en.teams_tab_members, en.teams_start] {
        let a = find(&two, needle);
        let b = find(&seven, needle);
        assert!(
            (a.min - b.min).length() < 0.01 && (a.max - b.max).length() < 0.01,
            "{needle}: two members {a:?} vs seven members {b:?}"
        );
    }
}

#[test]
fn a_member_row_reads_as_an_input_under_column_titles() {
    let windows = &crate::i18n::EN.windows;
    let texts = dialog_texts(2, Tab::Members);
    let title = find(&texts, windows.mm_col_handle);
    let pencils: Vec<_> = texts
        .iter()
        .filter(|(t, _)| t == crate::ui::icons::RENAME)
        .collect();
    // One pencil per blank name, each in a row under the titles.
    assert_eq!(pencils.len(), 2, "{texts:?}");
    assert!(pencils.iter().all(|(_, r)| r.top() > title.bottom()));
    assert!(texts.iter().filter(|(t, _)| t == "@").count() >= 2);
}

#[test]
fn starting_a_session_asks_about_changes_then_starts_the_saved_team() {
    let (_rt, mut app, saved) = team_app(3);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    app.cmd_tx = tx;
    app.open_teams(Some(saved.id), Tab::Members);
    let mut modal = app.teams_modal.take().unwrap();
    // Without a workspace the dialog stays, and the reason shows.
    assert!(app.apply_team_action(&mut modal, Action::Go(Leave::Start)));
    assert!(app.multi_create.is_none());

    // Opened over a New Multi-Session dialog: its workspace and title are used.
    app.multi_create = Some(crate::windows::multi::modal::MultiCreateState {
        workspace_id: WorkspaceId::new(),
        cwd: "/tmp".into(),
        title: "Kept".into(),
        rows: Vec::new(),
        team: None,
        save_as: String::new(),
        source_session: None,
        lead: None,
        style: None,
        builders_use_worktrees: false,
        worktree_choice: None,
        template: None,
        instructions: String::new(),
    });
    modal.form.as_mut().unwrap().members.pop();
    assert!(app.apply_team_action(&mut modal, Action::Go(Leave::Start)));
    assert!(modal.leaving.is_some(), "unsaved changes are asked about");
    assert!(app.multi_create.as_ref().unwrap().team.is_none());

    assert!(!app.apply_team_action(&mut modal, Action::Discard));
    assert!(app.multi_create.is_none(), "nothing is left to confirm");
    let started = std::iter::from_fn(|| rx.try_recv().ok()).find_map(|cmd| match cmd {
        ManagerCmd::CreateMulti {
            title,
            members,
            team_id,
            ..
        } => Some((title, members.len(), team_id)),
        _ => None,
    });
    assert_eq!(started, Some(("Kept".to_string(), 3, Some(saved.id))));
}
