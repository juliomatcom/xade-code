//! The multi-session window's header, banners and team controls.

use egui::class::HasClasses as _;

use super::*;

pub(super) fn paused_banner(ui: &mut egui::Ui, vm: &MultiSessionVm, env: &Env) {
    let tw = &crate::i18n::t().windows;
    egui::Frame::new()
        .fill(theme::glass(theme::bg_raised()))
        .stroke(egui::Stroke::new(1.0, theme::warn()))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{} {}",
                        icons::WARNING,
                        (tw.multi_paused)(vm.paused_hops)
                    ))
                    .color(theme::warn()),
                );
                if ui.button(tw.multi_resume).clicked() {
                    let _ = env.cmd_tx.send(ManagerCmd::ResumeMultiBroadcasts {
                        multi_id: vm.multi.id,
                    });
                }
            });
        });
}

pub(super) fn approval_jump_strip(
    ui: &mut egui::Ui,
    vm: &mut MultiSessionVm,
    members: &HashMap<SessionId, SessionVm>,
) {
    let tw = &crate::i18n::t().windows;
    let awaiting: Vec<(SessionId, String)> = vm
        .member_ids
        .iter()
        .filter_map(|&sid| {
            let m = members.get(&sid)?;
            (m.status == SessionStatus::NeedsApproval)
                .then(|| (sid, m.session.agent_handle.clone().unwrap_or_default()))
        })
        .collect();
    if awaiting.is_empty() {
        return;
    }
    egui::Frame::new()
        .fill(theme::glass(theme::bg_raised()))
        .stroke(egui::Stroke::new(1.0, theme::warn()))
        .inner_margin(egui::Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!("{} {}", icons::WARNING, tw.multi_awaiting))
                        .small()
                        .color(theme::warn()),
                );
                for (sid, handle) in awaiting {
                    if ui
                        .add(crate::ui::controls::pill_button((tw.multi_review)(&handle)))
                        .clicked()
                    {
                        vm.active_tab = MultiTab::Member(sid);
                    }
                }
            });
        });
}

pub(super) fn header_cli_providers(
    member_ids: &[SessionId],
    members: &HashMap<SessionId, SessionVm>,
) -> Vec<ProviderId> {
    let mut out = Vec::new();
    for sid in member_ids {
        if let Some(m) = members.get(sid) {
            if !out.contains(&m.session.provider_id) {
                out.push(m.session.provider_id);
            }
        }
    }
    out
}

pub(super) fn header(
    ui: &mut egui::Ui,
    vm: &mut MultiSessionVm,
    members: &HashMap<SessionId, SessionVm>,
    env: &Env,
    agg_status: &SessionStatus,
    out: &mut ViewOut,
) {
    let tw = &crate::i18n::t().windows;
    let title = if vm.multi.title.is_empty() {
        tw.home_new_multi_session.to_string()
    } else {
        vm.multi.title.clone()
    };
    let cwd = vm
        .cwd
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let cli_providers = header_cli_providers(&vm.member_ids, members);
    let badge = |ui: &mut egui::Ui| controls::header_badge(ui, tw.top_multi);
    let mut renamed = None;
    let mut edit_team = None;
    header::header(ui, &badge, |ui| {
        session::status_dot(ui, agg_status);
        if !cwd.is_empty() {
            ui.label(RichText::new(cwd).small().color(theme::text_muted()))
                .on_hover_text(vm.cwd.display().to_string());
        }
        for pid in &cli_providers {
            if let Some(tex) = conversation::cli_symbol(ui.ctx(), *pid) {
                ui.add(egui::Image::new(&tex).fit_to_exact_size(egui::vec2(17.0, 17.0)));
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            edit_team = team_controls(ui, vm, members, env);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                renamed = multi_title_label(ui, vm, &title);
            });
        });
    });
    out.rename = renamed;
    out.edit_team = edit_team;
}

pub(super) fn naming_id(multi_id: MultiSessionId) -> egui::Id {
    egui::Id::unique(("save_team_name", multi_id))
}

/// Longest team name the header badge shows whole.
pub(super) const TEAM_BADGE_CHARS: usize = 24;

/// The header's saved-team controls: the team's menu, or Save team and its name field. Returns
/// the team to edit when asked.
pub(super) fn team_controls(
    ui: &mut egui::Ui,
    vm: &mut MultiSessionVm,
    members: &HashMap<SessionId, SessionVm>,
    env: &Env,
) -> Option<TeamId> {
    let tw = &crate::i18n::t().windows;
    if let Some(team) = vm.saved_team.clone() {
        let mut edit = None;
        let mut sent = None;
        let mut name: String = team.name.chars().take(TEAM_BADGE_CHARS).collect();
        if name.len() < team.name.len() {
            name.push('\u{2026}');
        }
        let trigger = egui::Button::new(
            RichText::new(icons::with(icons::MULTI, &name))
                .small()
                .color(theme::text_muted()),
        )
        .fill(theme::text_muted().gamma_multiply(0.14))
        .stroke(egui::Stroke::NONE)
        .corner_radius(egui::CornerRadius::same(controls::BADGE_RADIUS));
        egui::containers::menu::MenuButton::from_button(trigger).ui(ui, |ui| {
            let roster = teams::live_roster(
                &vm.member_ids,
                members,
                Some(&vm.saved_roster),
                &vm.multi.roles,
                vm.saved_bare_handles,
            );
            ui.label(
                RichText::new(teams::handle_list(&roster, vm.saved_bare_handles))
                    .small()
                    .color(theme::text_muted()),
            );
            if ui
                .button(tw.multi_edit_team)
                .on_hover_text(tw.multi_edit_team_tip)
                .clicked()
            {
                edit = Some(team.id);
                ui.close();
            }
            // Saving is for a roster that differs from the team's.
            let changed = !teams::same_roster(&roster, &vm.saved_roster, vm.saved_bare_handles);
            if ui
                .add_enabled(changed, egui::Button::new(tw.multi_save_to_team))
                .on_hover_text(tw.multi_save_to_team_tip)
                .on_disabled_hover_text(tw.multi_save_to_team_same)
                .clicked()
            {
                let _ = env.cmd_tx.send(ManagerCmd::SaveTeam(SavedTeam {
                    id: team.id,
                    name: team.name.clone(),
                    members: roster.clone(),
                    style: vm.saved_style,
                    builders_use_worktrees: vm.saved_builders_use_worktrees,
                    bare_handles: vm.saved_bare_handles,
                }));
                sent = Some(roster.clone());
                ui.close();
            }
            if ui
                .button(tw.multi_copy_team)
                .on_hover_text(tw.multi_copy_team_tip)
                .clicked()
            {
                let _ = env.cmd_tx.send(ManagerCmd::CopyTeam {
                    source_id: team.id,
                    members_override: Some(roster),
                });
                ui.close();
            }
        });
        if sent.is_some() {
            vm.save_sent = sent;
            vm.team_saved_at = None;
        }
        // The team's confirmation, for a few seconds beside its badge.
        if let Some(left) = vm.team_saved_left() {
            ui.label(
                RichText::new(tw.multi_team_saved)
                    .small()
                    .color(theme::ok()),
            );
            ui.ctx().request_repaint_after(left);
        }
        return edit;
    }
    let id = naming_id(vm.multi.id);
    let Some(name) = vm.naming_team.as_mut() else {
        let resp = ui
            .add(
                egui::Button::new(icons::with(icons::PLUS, icons::MULTI))
                    .with_class(theme::GHOST_CLASS),
            )
            .on_hover_text(tw.multi_save_team);
        resp.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, tw.multi_save_team)
        });
        if resp.clicked() {
            vm.begin_naming_team();
        }
        return None;
    };
    let edit = ui.add(
        egui::TextEdit::singleline(name)
            .id(id)
            .hint_text(tw.multi_team_name_hint)
            .desired_width(160.0),
    );
    // The field takes the keyboard as it appears.
    if std::mem::take(&mut vm.focus_team_name) {
        edit.request_focus();
        return None;
    }
    if !edit.lost_focus() {
        return None;
    }
    if ui.input(|i| i.key_pressed(Key::Enter)) && !name.trim().is_empty() {
        let team = SavedTeam {
            id: TeamId::new(),
            name: name.trim().to_string(),
            members: teams::live_roster(&vm.member_ids, members, None, &vm.multi.roles, true),
            style: vm.multi.style,
            builders_use_worktrees: vm.member_ids.iter().any(|id| {
                members
                    .get(id)
                    .is_some_and(|m| m.session.worktree_path.is_some())
            }),
            bare_handles: true,
        };
        let team_id = team.id;
        let _ = env.cmd_tx.send(ManagerCmd::SaveTeam(team));
        let _ = env.cmd_tx.send(ManagerCmd::LinkMultiTeam {
            multi_id: vm.multi.id,
            team_id,
        });
    }
    vm.naming_team = None;
    None
}

pub(super) fn multi_title_label(
    ui: &mut egui::Ui,
    vm: &mut MultiSessionVm,
    title: &str,
) -> Option<String> {
    let id = egui::Id::unique(("rename_multi_title", vm.multi.id));
    if let Some(buf) = vm.renaming.as_mut() {
        ui.label(RichText::new("•").strong());
        let edit = ui.add(
            egui::TextEdit::singleline(buf)
                .id(id)
                .desired_width(f32::INFINITY),
        );
        if edit.lost_focus() {
            let cancelled = ui.input(|i| i.key_pressed(Key::Escape));
            let text = vm.renaming.take().unwrap_or_default();
            return (!cancelled).then_some(text);
        }
        return None;
    }
    let resp = ui
        .add(
            egui::Label::new(RichText::new(format!("• {title}")).strong())
                .truncate()
                .sense(egui::Sense::click()),
        )
        .on_hover_cursor(egui::CursorIcon::Text)
        .on_hover_text(crate::i18n::t().windows.session_rename_tip);
    if resp.clicked() {
        let len = vm.multi.title.chars().count();
        vm.renaming = Some(vm.multi.title.clone());
        let mut state = egui::text_edit::TextEditState::default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(len),
            )));
        state.store(ui.ctx(), id);
        ui.memory_mut(|m| m.request_focus(id));
    }
    None
}
