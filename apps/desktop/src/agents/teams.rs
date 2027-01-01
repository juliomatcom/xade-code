//! Saved teams as the window holds them: the list the runtime last reported (never read from
//! disk here) and which open multi-sessions belong to one.

pub mod modal;

use std::collections::HashMap;

use xade_core::{
    MemberRole, MultiMemberSpec, MultiSessionId, SavedTeam, SavedTeamMember, SessionId, TeamId,
    MAX_TEAM_NAME_LEN,
};
use xade_runtime::{ManagerCmd, TeamRef};

use crate::app::{App, SessionVm};
use crate::ui::search_select::ListRow;
use crate::workspace::WindowKind;

/// The order the store lists teams in.
fn sort_key(team: &SavedTeam) -> (String, uuid::Uuid) {
    (team.name.to_lowercase(), team.id.0)
}

/// A multi-session's members as a team would save them, in roster order. Auto mode stays out.
/// A name is kept only when the user chose it: `saved` (the team's roster, when there is one)
/// says which names were chosen, and any other member whose live handle is not the generated one
/// (a collision shifted it) gets that handle as its name, so the saved roster reproduces it.
pub fn live_roster(
    member_ids: &[SessionId],
    members: &HashMap<SessionId, SessionVm>,
    saved: Option<&[SavedTeamMember]>,
    roles: &[MemberRole],
    bare: bool,
) -> Vec<SavedTeamMember> {
    let vms: Vec<&SessionVm> = member_ids.iter().filter_map(|id| members.get(id)).collect();
    let saved_handles = saved
        .map(|saved| member_handles_for(saved, bare))
        .unwrap_or_default();
    let mut roster: Vec<SavedTeamMember> = vms
        .iter()
        .enumerate()
        .map(|(i, vm)| {
            let live = vm.session.agent_handle.as_deref();
            let chosen = saved
                .and_then(|s| s.get(i))
                .map(|m| m.name.as_str())
                .filter(|n| xade_core::sanitize_handle(n).as_deref() == live);
            let saved_role = saved.and_then(|s| {
                s.iter()
                    .zip(&saved_handles)
                    .find(|(_, handle)| Some(handle.as_str()) == live)
                    .map(|(m, _)| m.role.clone())
            });
            let role = saved_role
                .or_else(|| {
                    roles
                        .iter()
                        .find(|r| Some(r.handle.as_str()) == live)
                        .map(|r| r.role.clone())
                })
                .unwrap_or_default();
            SavedTeamMember {
                provider_id: vm.session.provider_id,
                model_id: vm.session.model_id.clone(),
                effort: vm.session.effort,
                name: chosen.unwrap_or_default().to_string(),
                lead: saved.and_then(|s| s.get(i)).is_some_and(|m| m.lead),
                role,
            }
        })
        .collect();
    // Naming a member can shift the numbers of the others, so repeat until the roster gives
    // every member the handle it has.
    for _ in 0..=roster.len() {
        let handles = member_handles_for(&roster, bare);
        let mut named = false;
        for ((member, handle), vm) in roster.iter_mut().zip(handles).zip(&vms) {
            match vm.session.agent_handle.as_deref() {
                Some(live) if member.name.is_empty() && live != handle => {
                    member.name = live.to_string();
                    named = true;
                }
                _ => {}
            }
        }
        if !named {
            break;
        }
    }
    roster
}

/// Whether two rosters start the same members: provider, model, effort, lead and resulting
/// handle. A blank name and the handle it generates are the same.
pub fn same_roster(a: &[SavedTeamMember], b: &[SavedTeamMember], bare: bool) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            (x.provider_id, &x.model_id, x.effort, x.lead, &x.role)
                == (y.provider_id, &y.model_id, y.effort, y.lead, &y.role)
        })
        && member_handles_for(a, bare) == member_handles_for(b, bare)
}

/// A saved team's roster as new members start it. Auto mode is not part of a team: members
/// start as new ones do.
pub fn team_specs(team: &SavedTeam) -> Vec<MultiMemberSpec> {
    team.members
        .iter()
        .map(|m| MultiMemberSpec {
            provider_id: m.provider_id,
            model_id: m.model_id.clone(),
            effort: m.effort,
            auto_mode: true,
            name: m.name.clone(),
            role: m.role.clone(),
        })
        .collect()
}

/// The handles a roster gets, chosen names first (bare handles for new teams).
#[cfg(test)]
pub fn member_handles(members: &[SavedTeamMember]) -> Vec<String> {
    member_handles_for(members, true)
}

/// The handles a saved team gets, respecting whether it uses bare handles or legacy `-1` numbering.
pub fn team_handles(team: &SavedTeam) -> Vec<String> {
    member_handles_for(&team.members, team.bare_handles)
}

pub fn member_handles_for(members: &[SavedTeamMember], bare: bool) -> Vec<String> {
    let named: Vec<(&str, &str)> = members
        .iter()
        .map(|m| (m.model_id.as_str(), m.name.as_str()))
        .collect();
    xade_core::assign_team_handles(&named, bare)
}

/// The handle of the roster's first lead member, if any.
pub fn lead_handle(members: &[SavedTeamMember], bare: bool) -> Option<String> {
    let index = members.iter().position(|m| m.lead)?;
    member_handles_for(members, bare).into_iter().nth(index)
}

/// `@opus · @neon`: the handles a roster gets.
pub fn handle_list(members: &[SavedTeamMember], bare: bool) -> String {
    format_handle_list(&member_handles_for(members, bare))
}

/// `@opus · @neon` (or `@opus-1 · @neon-1` for legacy teams).
pub fn team_handle_list(team: &SavedTeam) -> String {
    format_handle_list(&team_handles(team))
}

/// Tallest list of teams in a menu before it scrolls.
pub(crate) const TEAM_LIST_HEIGHT: f32 = 320.0;

/// A saved team in a menu: its name, then its handles. True when clicked.
pub(crate) fn team_menu_row(
    ui: &mut egui::Ui,
    team: &SavedTeam,
    current: bool,
    enabled: bool,
) -> bool {
    let handles = team_handle_list(team);
    let row = ListRow {
        label: &crate::ui::clip(&team.name, MAX_TEAM_NAME_LEN),
        detail: Some(&handles),
        current,
        highlighted: current,
    };
    ui.add_enabled_ui(enabled, |ui| row.show(ui))
        .inner
        .on_hover_text(format!("{}\n{handles}", team.name))
        .clicked()
}

fn format_handle_list(handles: &[String]) -> String {
    let tagged: Vec<String> = handles.iter().map(|h| format!("@{h}")).collect();
    tagged.join(" \u{b7} ")
}

impl App {
    pub fn saved_team(&self, id: TeamId) -> Option<&SavedTeam> {
        self.saved_teams.iter().find(|t| t.id == id)
    }

    /// The whole list, as read now: what another Xade Code process saved or deleted since counts as
    /// a save or delete here, so open dialogs follow it.
    pub(crate) fn on_teams_listed(&mut self, teams: Vec<SavedTeam>) {
        let gone: Vec<TeamId> = self
            .saved_teams
            .iter()
            .map(|t| t.id)
            .filter(|id| !teams.iter().any(|t| t.id == *id))
            .collect();
        for id in gone {
            self.on_team_deleted(id);
        }
        for team in &teams {
            if self.saved_team(team.id) != Some(team) {
                self.on_team_saved(team.clone());
            }
        }
        self.saved_teams = teams;
        self.sync_team_links();
    }

    pub(crate) fn on_team_saved(&mut self, team: SavedTeam) {
        let before = self.saved_team(team.id).cloned();
        let cmd_tx = self.cmd_tx.clone();
        if let Some(modal) = &mut self.teams_modal {
            modal.on_team_saved(before.as_ref(), &team, &|c| {
                let _ = cmd_tx.send(c);
            });
        }
        // A roster the New dialog took from this team and left alone follows it.
        if let Some(before) = &before {
            for dialog in [&mut self.multi_create, &mut self.multi_create_parked]
                .into_iter()
                .flatten()
            {
                if dialog.team == Some(team.id) && !dialog.edits(before) {
                    dialog.pick(Some(&team));
                }
            }
        }
        for multi in self.multi_sessions.values_mut() {
            if multi.multi.team_id == Some(team.id) {
                multi.confirm_team_saved(&team.members, team.bare_handles);
            }
        }
        self.saved_teams.retain(|t| t.id != team.id);
        let at = self
            .saved_teams
            .binary_search_by_key(&sort_key(&team), sort_key)
            .unwrap_or_else(|at| at);
        self.saved_teams.insert(at, team);
        self.sync_team_links();
    }

    pub(crate) fn on_team_copied(&mut self, copy: SavedTeam) {
        let cmd_tx = self.cmd_tx.clone();
        if let Some(modal) = &mut self.teams_modal {
            modal.on_team_copied(&copy, &|c| {
                let _ = cmd_tx.send(c);
            });
        }
        self.on_team_saved(copy);
    }

    pub(crate) fn on_team_deleted(&mut self, id: TeamId) {
        self.saved_teams.retain(|t| t.id != id);
        let cmd_tx = self.cmd_tx.clone();
        if let Some(modal) = &mut self.teams_modal {
            modal.on_team_deleted(id, &self.saved_teams, &|c| {
                let _ = cmd_tx.send(c);
            });
        }
        for multi in self.multi_sessions.values_mut() {
            if multi.multi.team_id == Some(id) {
                multi.multi.team_id = None;
            }
        }
        self.memory.lock().forget_team(id);
        self.sync_team_links();
    }

    pub(crate) fn on_multi_team_linked(&mut self, multi_id: MultiSessionId, team_id: TeamId) {
        if let Some(multi) = self.multi_sessions.get_mut(&multi_id) {
            multi.multi.team_id = Some(team_id);
            multi.naming_team = None;
            let ws = multi.multi.workspace_id;
            self.note_team_used(ws, Some(team_id));
        }
        self.sync_team_links();
        self.refresh_cards();
    }

    /// Gives every open multi-session its saved team, after either side changed. A team that no
    /// longer exists leaves a one-off.
    pub(crate) fn sync_team_links(&mut self) {
        let mut links = HashMap::new();
        for (id, vm) in &mut self.multi_sessions {
            let saved = vm
                .multi
                .team_id
                .and_then(|team| self.saved_teams.iter().find(|t| t.id == team));
            vm.saved_team = saved.map(|saved| TeamRef {
                id: saved.id,
                name: saved.name.clone(),
            });
            vm.saved_roster = saved.map(|t| t.members.clone()).unwrap_or_default();
            vm.saved_style = saved.and_then(|t| t.style);
            vm.saved_builders_use_worktrees = saved.is_some_and(|t| t.builders_use_worktrees);
            vm.saved_bare_handles = saved.is_some_and(|t| t.bare_handles);
            if let Some(team) = &vm.saved_team {
                links.insert(*id, team.clone());
            }
        }
        self.memory.lock().set_team_links(links);
    }

    /// The saved team of the focused multi-session.
    pub(crate) fn focused_team(&self) -> Option<TeamId> {
        let id = self.focused_multi_session()?;
        let team = self.multi_sessions.get(&id)?.saved_team.as_ref()?;
        Some(team.id)
    }

    pub(crate) fn list_teams(&self) {
        let _ = self.cmd_tx.send(ManagerCmd::ListTeams);
    }

    /// A memory card asked to save its one-off team: the header asks for the name.
    pub(crate) fn start_saving_team(&mut self, multi_id: MultiSessionId) {
        let Some(vm) = self.multi_sessions.get_mut(&multi_id) else {
            return;
        };
        vm.begin_naming_team();
        self.focus(WindowKind::MultiSession(multi_id));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use xade_core::{Effort, ProviderId, WorkspaceId};

    #[test]
    fn handles_follow_roster_order() {
        let member = |model: &str| SavedTeamMember {
            provider_id: ProviderId::Claude,
            model_id: model.into(),
            effort: Effort::Default,
            name: String::new(),
            lead: false,
            role: String::new(),
        };
        let mut roster = [member("claude-opus-4-6"), member("claude-opus-4-6")];
        assert_eq!(handle_list(&roster, true), "@opus \u{b7} @opus-2");
        assert_eq!(handle_list(&roster, false), "@opus-1 \u{b7} @opus-2");
        roster[0].name = "Ada".into();
        assert_eq!(handle_list(&roster, true), "@Ada \u{b7} @opus");
        assert_eq!(handle_list(&roster, false), "@Ada \u{b7} @opus-1");
    }

    fn live(model: &str, handle: &str) -> SessionVm {
        let mut vm = crate::chat::composer::test_support::vm(String::new());
        vm.session.id = SessionId::new();
        vm.session.model_id = model.into();
        vm.session.agent_handle = Some(handle.into());
        vm
    }

    fn roster_of(vms: Vec<SessionVm>, saved: Option<&[SavedTeamMember]>) -> Vec<SavedTeamMember> {
        let ids: Vec<SessionId> = vms.iter().map(|v| v.session.id).collect();
        let map = vms.into_iter().map(|v| (v.session.id, v)).collect();
        live_roster(&ids, &map, saved, &[], true)
    }

    fn member(model: &str, name: &str) -> SavedTeamMember {
        SavedTeamMember {
            provider_id: ProviderId::Claude,
            model_id: model.into(),
            effort: Effort::Default,
            name: name.into(),
            lead: false,
            role: String::new(),
        }
    }

    #[test]
    fn a_chosen_name_equal_to_the_generated_handle_is_kept() {
        let vms = || {
            vec![
                live("claude-opus-4-6", "opus"),
                live("claude-opus-4-6", "opus-2"),
            ]
        };
        let saved = [
            member("claude-opus-4-6", "opus"),
            member("claude-opus-4-6", ""),
        ];
        let roster = roster_of(vms(), Some(&saved));
        let names: Vec<&str> = roster.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["opus", ""]);
        // Without the saved roster a generated handle is not a name.
        let roster = roster_of(vms(), None);
        assert!(roster.iter().all(|m| m.name.is_empty()));
    }

    #[test]
    fn a_handle_shifted_by_a_collision_is_not_saved_as_a_chosen_name() {
        // A sonnet named "opus" pushes the opus member to `opus-2`.
        let live_pair = || {
            vec![
                live("claude-sonnet-4-6", "opus"),
                live("claude-opus-4-6", "opus-2"),
            ]
        };
        let saved = [
            member("claude-sonnet-4-6", "opus"),
            member("claude-opus-4-6", ""),
        ];
        let roster = roster_of(live_pair(), Some(&saved));
        let names: Vec<&str> = roster.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["opus", ""]);
        assert_eq!(member_handles(&roster), ["opus", "opus-2"]);
        // With nothing saved, the roster still reproduces the live handles.
        let roster = roster_of(live_pair(), None);
        assert_eq!(member_handles(&roster), ["opus", "opus-2"]);
    }

    #[test]
    fn a_legacy_team_keeps_its_numbered_handles_without_chosen_names() {
        let vms = vec![
            live("claude-opus-4-6", "opus-1"),
            live("claude-opus-4-6", "opus-2"),
        ];
        let ids: Vec<SessionId> = vms.iter().map(|v| v.session.id).collect();
        let map: HashMap<SessionId, SessionVm> =
            vms.into_iter().map(|v| (v.session.id, v)).collect();
        let saved = [member("claude-opus-4-6", ""), member("claude-opus-4-6", "")];
        let roster = live_roster(&ids, &map, Some(&saved), &[], false);
        assert!(roster.iter().all(|m| m.name.is_empty()), "{roster:?}");
        assert_eq!(handle_list(&roster, false), "@opus-1 \u{b7} @opus-2");
        assert!(same_roster(&roster, &saved, false));
        // Under bare handles the same live chat would look edited (`opus-1` differs from `opus`).
        let bare = live_roster(&ids, &map, Some(&saved), &[], true);
        assert_eq!(bare[0].name, "opus-1");
        assert!(!same_roster(&bare, &saved, true));
        let mut led = saved.clone();
        led[1].lead = true;
        assert_eq!(lead_handle(&led, false).as_deref(), Some("opus-2"));
        assert_eq!(lead_handle(&led, true).as_deref(), Some("opus-2"));
        let only_one = [
            member("claude-opus-4-6", ""),
            member("claude-sonnet-4-6", ""),
        ];
        let mut only_one_led = only_one.clone();
        only_one_led[1].lead = true;
        assert_eq!(
            lead_handle(&only_one_led, false).as_deref(),
            Some("sonnet-1")
        );
        assert_eq!(lead_handle(&only_one_led, true).as_deref(), Some("sonnet"));
    }

    #[test]
    fn the_first_marked_lead_wins_and_custom_handles_resolve() {
        let mut roster = [
            member("claude-sonnet-4-6", "boss"),
            member("claude-opus-4-6", ""),
            member("claude-opus-4-6", ""),
        ];
        assert_eq!(lead_handle(&roster, true), None);
        roster[2].lead = true;
        assert_eq!(lead_handle(&roster, true).as_deref(), Some("opus-2"));
        roster[0].lead = true;
        assert_eq!(lead_handle(&roster, true).as_deref(), Some("boss"));
        let vms = vec![
            live("claude-sonnet-4-6", "boss"),
            live("claude-opus-4-6", "opus"),
            live("claude-opus-4-6", "opus-2"),
        ];
        let roster = roster_of(vms, Some(&roster));
        let leads: Vec<bool> = roster.iter().map(|m| m.lead).collect();
        assert_eq!(leads, [true, false, true]);
    }

    #[test]
    fn rosters_are_the_same_when_members_and_handles_match() {
        let blank = [member("claude-opus-4-6", ""), member("claude-opus-4-6", "")];
        let named = [
            member("claude-opus-4-6", "opus"),
            member("claude-opus-4-6", ""),
        ];
        assert!(same_roster(&blank, &named, true));
        let renamed = [
            member("claude-opus-4-6", "ada"),
            member("claude-opus-4-6", ""),
        ];
        assert!(!same_roster(&blank, &renamed, true));
        let mut effort = blank.clone();
        effort[1].effort = Effort::High;
        assert!(!same_roster(&blank, &effort, true));
        let mut roled = blank.clone();
        roled[1].role = "Builder".into();
        assert!(!same_roster(&blank, &roled, true));
        assert!(!same_roster(&blank, &blank[..1], true));
        // Legacy numbering treats a chosen `opus-1` equal to the generated one.
        let legacy_saved = [member("claude-opus-4-6", ""), member("claude-opus-4-6", "")];
        let legacy_named = [
            member("claude-opus-4-6", "opus-1"),
            member("claude-opus-4-6", ""),
        ];
        assert!(same_roster(&legacy_saved, &legacy_named, false));
        assert!(!same_roster(&legacy_saved, &legacy_named, true));
    }

    #[test]
    fn live_roster_keeps_saved_roles_and_uses_chat_roles_for_a_one_off() {
        let vms = vec![
            live("claude-opus-4-6", "opus"),
            live("claude-sonnet-4-6", "sonnet"),
        ];
        let ids: Vec<SessionId> = vms.iter().map(|v| v.session.id).collect();
        let map: HashMap<SessionId, SessionVm> =
            vms.into_iter().map(|v| (v.session.id, v)).collect();
        let mut saved = [
            member("claude-opus-4-6", ""),
            member("claude-sonnet-4-6", ""),
        ];
        saved[0].role = "Lead".into();
        saved[1].role = "Builder".into();
        let from_saved = live_roster(&ids, &map, Some(&saved), &[], true);
        let roles: Vec<&str> = from_saved.iter().map(|m| m.role.as_str()).collect();
        assert_eq!(roles, ["Lead", "Builder"]);

        let chat_roles = vec![
            MemberRole {
                handle: "opus".into(),
                role: "Reviewer".into(),
            },
            MemberRole {
                handle: "sonnet".into(),
                role: "Researcher".into(),
            },
        ];
        let one_off = live_roster(&ids, &map, None, &chat_roles, true);
        let roles: Vec<&str> = one_off.iter().map(|m| m.role.as_str()).collect();
        assert_eq!(roles, ["Reviewer", "Researcher"]);

        // An old chat's empty roles do not erase the saved team's roles.
        let old_chat = live_roster(&ids, &map, Some(&saved), &[], true);
        let roles: Vec<&str> = old_chat.iter().map(|m| m.role.as_str()).collect();
        assert_eq!(roles, ["Lead", "Builder"]);
    }

    #[test]
    fn team_specs_copy_roles() {
        let saved = SavedTeam {
            id: TeamId::new(),
            name: "Crew".into(),
            members: vec![SavedTeamMember {
                role: "Lead".into(),
                ..member("claude-opus-4-6", "")
            }],
            style: None,
            builders_use_worktrees: false,
            bare_handles: true,
        };
        let specs = team_specs(&saved);
        assert_eq!(specs[0].role, "Lead");
    }

    #[test]
    fn the_team_list_stays_in_store_order() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("xade-teams-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("db"));
        let team = |name: &str| SavedTeam {
            id: TeamId::new(),
            name: name.into(),
            members: Vec::new(),
            style: None,
            builders_use_worktrees: false,
            bare_handles: true,
        };
        let (b, a, mut c) = (team("beta"), team("Alpha"), team("gamma"));
        for t in [&b, &a, &c] {
            app.on_team_saved(t.clone());
        }
        let names = |app: &App| {
            app.saved_teams
                .iter()
                .map(|t| t.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&app), ["Alpha", "beta", "gamma"]);
        c.name = "aaa".into();
        app.on_team_saved(c);
        assert_eq!(names(&app), ["aaa", "Alpha", "beta"]);
        app.on_team_deleted(a.id);
        assert_eq!(names(&app), ["aaa", "beta"]);
        assert!(app.saved_team(b.id).is_some());

        // A fresh read says what another process changed.
        let mut renamed = b.clone();
        renamed.name = "delta".into();
        let added = team("epsilon");
        app.on_teams_listed(vec![renamed.clone(), added]);
        assert_eq!(names(&app), ["delta", "epsilon"]);
        assert_eq!(app.saved_team(b.id), Some(&renamed));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_parked_new_dialog_follows_an_untouched_team_and_keeps_an_edited_one() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("xade-teams-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("db"));
        let before = SavedTeam {
            id: TeamId::new(),
            name: "QA".into(),
            members: vec![SavedTeamMember {
                provider_id: ProviderId::Claude,
                model_id: "old".into(),
                effort: Effort::Default,
                name: String::new(),
                lead: false,
                role: "Lead".into(),
            }],
            style: Some(xade_core::TeamStyle::LeadDirects),
            builders_use_worktrees: false,
            bare_handles: true,
        };
        let mut after = before.clone();
        after.members[0].model_id = "new".into();
        after.members[0].role = "Builder".into();
        after.style = Some(xade_core::TeamStyle::OpenDiscussion);
        after.builders_use_worktrees = true;
        for edited in [false, true] {
            app.saved_teams = vec![before.clone()];
            let mut dialog = crate::windows::multi::modal::MultiCreateState {
                workspace_id: WorkspaceId::new(),
                cwd: "/tmp".into(),
                title: String::new(),
                rows: team_specs(&before),
                team: Some(before.id),
                save_as: String::new(),
                source_session: None,
                lead: None,
                style: before.style,
                builders_use_worktrees: before.builders_use_worktrees,
                worktree_choice: None,
                template: None,
                instructions: String::new(),
            };
            if edited {
                dialog.rows[0].model_id = "mine".into();
            }
            app.multi_create_parked = Some(dialog);
            app.on_team_saved(after.clone());
            let parked = app.multi_create_parked.as_ref().unwrap();
            assert_eq!(
                parked.rows[0].model_id == after.members[0].model_id,
                !edited
            );
            if !edited {
                assert_eq!(parked.rows[0].role, "Builder");
                assert_eq!(parked.style, Some(xade_core::TeamStyle::OpenDiscussion));
                assert!(parked.builders_use_worktrees);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
