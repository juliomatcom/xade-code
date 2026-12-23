//! Unit tests of `modal`.

#![allow(clippy::unwrap_used)]

use super::*;
use xade_core::ProviderId;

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
        }],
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
fn a_block_follows_its_member_through_a_rename_and_a_removal() {
    let mut saved = team("QA");
    saved.members = vec![saved.members[0].clone(); 3];
    let cmd = |_| {};
    let mut modal = TeamsModal::default();
    modal.select(&saved, &cmd);
    let file = "All\n\n[#m-1]\nOne\n\n[#M-3]\nThree\n\n[#gone]\nOld";
    modal.on_detail(saved.id, file.into(), 1, String::new(), 0);
    let doc = modal.instructions.as_ref().unwrap();
    assert_eq!(doc.orphans, [("gone".to_string(), "Old".to_string())]);
    assert!(!modal.instructions_dirty());

    // The first member gets a name; the second goes, so the third one's generated handle changes.
    modal.form.as_mut().unwrap().members[0].name = "lead".into();
    modal.form.as_mut().unwrap().members.remove(1);
    modal.instructions.as_mut().unwrap().remove_row(1);
    assert_eq!(modal.handles(), ["lead", "m-1"]);
    let doc = modal.instructions.as_ref().unwrap();
    assert_eq!(
        doc.text(&modal.handles()),
        "All\n\n[#lead]\nOne\n\n[#m-1]\nThree\n\n[#gone]\nOld"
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
    modal.on_detail(saved.id, "[#m-1]\nOne".into(), 1, String::new(), 0);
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
    let file = "[#m-1]\nOne\n\n[#m-2]\nTwo";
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
    modal.on_detail(saved.id, "All\n\n[#m-1]\nOne".into(), 1, String::new(), 0);
    modal.form.as_mut().unwrap().members[0].name = "lead".into();
    app.apply_team_action(&mut modal, Action::Save { overwrite: false });
    modal.on_instructions_conflict(saved.id);
    app.apply_team_action(&mut modal, Action::Reload);
    modal.on_detail(saved.id, "All!\n\n[#m-1]\nOne".into(), 2, String::new(), 0);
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

/// Every text a frame of the dialog paints, with its rect, for a saved team of `members`.
fn dialog_texts(members: usize, tab: Tab) -> Vec<(String, egui::Rect)> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-teams-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
    let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
    let mut saved = team("QA");
    saved.members = (0..members).map(|_| saved.members[0].clone()).collect();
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
    assert!(texts.iter().filter(|(t, _)| t == "#").count() >= 2);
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

/// The Instructions tab of a saved team whose file holds "lead plans", to query and click;
/// `prepare` sets the dialog up once.
fn instructions_harness(
    prepare: fn(&tokio::runtime::Handle, &mut TeamsModal),
) -> (
    tokio::runtime::Runtime,
    egui_kittest::Harness<'static, Option<App>>,
) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("xade-teams-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let handle = rt.handle().clone();
    let mut harness = egui_kittest::Harness::builder()
        .with_size([1400.0, 1000.0])
        .build_ui_state(
            move |ui, app: &mut Option<App>| {
                let ctx = ui.ctx().clone();
                let app = app.get_or_insert_with(|| {
                    crate::settings::theme::apply(&ctx);
                    let mut app = App::for_test(&ctx, handle.clone(), &dir.join("workspace.db"));
                    let saved = team("QA");
                    let id = saved.id;
                    app.saved_teams = vec![saved];
                    app.open_teams(Some(id), Tab::Instructions);
                    let modal = app.teams_modal.as_mut().unwrap();
                    let handles = modal.handles();
                    modal.instructions =
                        Some(InstructionsDoc::from_loaded("lead plans", 1, &handles));
                    prepare(&handle, modal);
                    app
                });
                show(app, &ctx);
            },
            None,
        );
    // A turn under way spins, so the frames never settle.
    for _ in 0..4 {
        harness.step();
    }
    (rt, harness)
}

#[test]
fn improve_with_ai_sits_in_the_bottom_right_corner_of_the_editor() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let t = &crate::i18n::EN.agents;
    let (_rt, harness) = instructions_harness(|_, _| {});
    let editor = harness.get_by_label(t.teams_instructions_field).rect();
    let save = harness.get_by_label(t.teams_save).rect();
    // There is something to improve and a provider to ask.
    let button = harness.get_by_label(t.teams_improve_label);
    assert!(!button.accesskit_node().is_disabled());
    let button = button.rect();
    assert!(
        editor.contains_rect(button),
        "{button:?} outside the editor {editor:?}"
    );
    assert!(button.center().x > editor.center().x && button.bottom() < save.top());
    assert!(
        editor.right() - button.right() < 24.0,
        "{button:?} is not at the right of {editor:?}"
    );
}

#[test]
fn the_dialog_keeps_its_size_while_the_model_works_and_after_it_fails() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let t = &crate::i18n::EN.agents;
    let (_rt, idle) = instructions_harness(|_, _| {});
    let save = idle.get_by_label(t.teams_save).rect();
    let note = idle.get_by_label(t.teams_instructions_note).rect();

    let (_rt, busy) = instructions_harness(|rt, modal| {
        modal.improve = Some(ImproveState::busy(rt));
    });
    assert!(busy.query_by_label(t.teams_improving_label).is_some());
    assert!(
        busy.get_by_label(t.teams_instructions_field)
            .accesskit_node()
            .is_disabled(),
        "typing while the model rewrites would be lost"
    );
    assert_eq!(busy.get_by_label(t.teams_save).rect(), save);
    assert_eq!(busy.get_by_label(t.teams_instructions_note).rect(), note);

    let (_rt, failed) = instructions_harness(|_, modal| {
        let mut state = ImproveState::default();
        state.error = Some("The folder is not available.".to_string());
        modal.improve = Some(state);
    });
    // The reason takes the note's place, and nothing moves.
    let reason = failed.get_by_label("The folder is not available.").rect();
    assert!(failed.query_by_label(t.teams_instructions_note).is_none());
    assert_eq!(failed.get_by_label(t.teams_save).rect(), save);
    assert!(
        (reason.top() - note.top()).abs() < 1.0,
        "{reason:?} {note:?}"
    );
}
