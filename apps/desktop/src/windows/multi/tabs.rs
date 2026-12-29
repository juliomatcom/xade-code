//! The member tabs and the sub-bar under them.

use super::*;

/// Draws one clickable tab container whose selected/hover highlight wraps its entire contents
/// (`status dot + provider icon + handle`, or `Team`).
pub(super) fn tab_item(
    ui: &mut egui::Ui,
    id_salt: impl egui::AsIdSalt,
    selected: bool,
    body: impl FnOnce(&mut egui::Ui),
) -> bool {
    let mut prepared = egui::Frame::new()
        .corner_radius(egui::CornerRadius::same(theme::CHIP_RADIUS))
        .inner_margin(egui::Margin::symmetric(8, 4))
        .begin(ui);
    prepared
        .content_ui
        .style_mut()
        .interaction
        .selectable_labels = false;
    prepared.content_ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        body(ui);
    });
    let rect = prepared.allocate_space(ui).rect;
    let resp = ui
        .interact(rect, ui.make_persistent_id(id_salt), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if selected {
        prepared.frame.fill = theme::active_fill();
    } else if resp.hovered() {
        prepared.frame.fill = theme::bg_hover();
    }
    prepared.paint(ui);
    resp.clicked()
}

/// Width of the `⋮` that opens a member tab's menu.
const DOTS_WIDTH: f32 = 16.0;

/// A member tab's `⋮` and the menu it opens.
fn member_dots(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    sid: SessionId,
    members: &mut HashMap<SessionId, SessionVm>,
    env: &Env,
) {
    let tip = crate::i18n::t().windows.multi_member_menu;
    let resp = ui
        .interact(
            rect,
            ui.make_persistent_id(("multi_tab_dots", sid)),
            egui::Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tip);
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, theme::CHIP_RADIUS - 2, theme::bg_hover());
    }
    controls::paint_menu_dots(ui.painter(), rect.center());
    egui::Popup::menu(&resp).show(|ui| {
        if let Some(member) = members.get_mut(&sid) {
            member_menu(ui, member, env);
        }
    });
}

enum TabIndicator {
    None,
    Spinner,
    Dot,
}

fn member_indicator(m: &SessionVm) -> (TabIndicator, SessionStatus) {
    let status = m.shown_status();
    if status == SessionStatus::NeedsApproval {
        (TabIndicator::Dot, status)
    } else if m.is_active() {
        (TabIndicator::Spinner, status)
    } else if matches!(status, SessionStatus::Error(_)) {
        (TabIndicator::Dot, status)
    } else {
        (TabIndicator::None, status)
    }
}

/// Width of a tab's label in the body font the tab row draws it with.
fn tab_label_width(ui: &egui::Ui, text: &str) -> f32 {
    let font = egui::TextStyle::Body.resolve(ui.style());
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, theme::text())
        .size()
        .x
}

/// The member tabs in the order shown: the Lead's first, then the others in roster order.
pub(super) fn tab_order(
    vm: &MultiSessionVm,
    members: &HashMap<SessionId, SessionVm>,
) -> (Vec<SessionId>, Option<SessionId>) {
    let mut ids = vm.member_ids.clone();
    let lead = vm.multi.leader().and_then(|lead| {
        ids.iter().position(|sid| {
            members
                .get(sid)
                .is_some_and(|m| m.session.agent_handle.as_deref() == Some(lead))
        })
    });
    if let Some(at) = lead {
        ids[..=at].rotate_right(1);
    }
    let lead = lead.map(|_| ids[0]);
    (ids, lead)
}

pub(super) fn tab_bar(
    ui: &mut egui::Ui,
    vm: &mut MultiSessionVm,
    members: &mut HashMap<SessionId, SessionVm>,
    env: &Env,
) {
    let tw = &crate::i18n::t().windows;
    let (ids, lead) = tab_order(vm, members);
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(8, 4))
        .show(ui, |ui| {
            let width = ui.available_width();
            ui.set_width(width);
            // Right-align the whole pill row inside the pane, keeping token order.
            let mut widths = vec![16.0 + tab_label_width(ui, tw.multi_tab_team)];
            for &sid in &ids {
                let Some(m) = members.get(&sid) else {
                    continue;
                };
                let handle = m.session.agent_handle.as_deref().unwrap_or("agent");
                let label = if m.status == SessionStatus::NeedsApproval {
                    format!("{handle} !")
                } else {
                    handle.to_string()
                };
                let has_icon = conversation::cli_symbol(ui.ctx(), m.session.provider_id).is_some();
                let (ind, _) = member_indicator(m);
                let indicator_w = match ind {
                    TabIndicator::Spinner => crate::ui::TAB_SPINNER + 5.0,
                    TabIndicator::Dot => 10.0 + 5.0,
                    TabIndicator::None => 0.0,
                };
                widths.push(
                    16.0 + indicator_w
                        + if has_icon { 15.0 + 5.0 } else { 0.0 }
                        + if lead == Some(sid) {
                            tab_label_width(ui, icons::STAR) + 5.0
                        } else {
                            0.0
                        }
                        + 5.0
                        + DOTS_WIDTH
                        + tab_label_width(ui, &label),
                );
            }
            let total = widths.iter().sum::<f32>()
                + ui.spacing().item_spacing.x * widths.len().saturating_sub(1) as f32;
            let leading = (width - total).max(0.0);
            ui.horizontal_wrapped(|ui| {
                if leading > 0.0 {
                    ui.add_space(leading);
                }
                if tab_item(
                    ui,
                    ("multi_tab_team", vm.multi.id),
                    vm.active_tab == MultiTab::Team,
                    |ui| {
                        ui.label(RichText::new(tw.multi_tab_team).strong());
                    },
                ) {
                    vm.active_tab = MultiTab::Team;
                }
                for sid in ids {
                    let Some(m) = members.get(&sid) else {
                        continue;
                    };
                    let handle = m.session.agent_handle.as_deref().unwrap_or("agent");
                    let selected = vm.active_tab == MultiTab::Member(sid);
                    let needs_approval = m.status == SessionStatus::NeedsApproval;
                    let label = if needs_approval {
                        RichText::new(format!("{handle} !"))
                            .color(theme::warn())
                            .strong()
                    } else if matches!(m.status, SessionStatus::Error(_)) {
                        RichText::new(handle).color(theme::danger())
                    } else {
                        RichText::new(handle)
                    };
                    let mut dots = None;
                    if tab_item(ui, ("multi_tab_member", vm.multi.id, sid), selected, |ui| {
                        let (ind, status) = member_indicator(m);
                        match ind {
                            TabIndicator::Spinner => {
                                let (rect, resp) = ui.allocate_exact_size(
                                    egui::vec2(crate::ui::TAB_SPINNER, crate::ui::TAB_SPINNER),
                                    egui::Sense::hover(),
                                );
                                if ui.is_rect_visible(rect) {
                                    crate::ui::paint_tab_spinner(ui.painter(), rect);
                                }
                                resp.on_hover_text(if status == SessionStatus::Starting {
                                    tw.session_status_starting
                                } else {
                                    tw.session_status_streaming
                                });
                            }
                            TabIndicator::Dot => session::status_dot(ui, &status),
                            TabIndicator::None => {}
                        }
                        if let Some(tex) = conversation::cli_symbol(ui.ctx(), m.session.provider_id)
                        {
                            ui.add(
                                egui::Image::new(&tex).fit_to_exact_size(egui::vec2(15.0, 15.0)),
                            );
                        }
                        if lead == Some(sid) {
                            let tip = crate::i18n::t().agents.teams_role_lead;
                            ui.label(RichText::new(icons::STAR).color(theme::accent()))
                                .on_hover_text(tip);
                        }
                        ui.label(label);
                        let size = egui::vec2(DOTS_WIDTH, ui.spacing().interact_size.y);
                        dots = Some(ui.allocate_exact_size(size, egui::Sense::hover()).0);
                    }) {
                        vm.active_tab = MultiTab::Member(sid);
                    }
                    // Registered after the tab, so it takes the clicks on its own corner.
                    if let Some(rect) = dots {
                        member_dots(ui, rect, sid, members, env);
                    }
                }
            });
        });
}

/// A member tab's `⋮` menu: its model, thinking effort, auto mode and Stop.
fn member_menu(ui: &mut egui::Ui, member: &mut SessionVm, env: &Env) {
    let tw = &crate::i18n::t().windows;
    let found = env
        .providers
        .iter()
        .find(|p| p.id() == member.session.provider_id);
    let model_label = found
        .and_then(|p| {
            p.models()
                .into_iter()
                .find(|m| m.id == member.session.model_id)
        })
        .map_or_else(|| member.session.model_id.clone(), |m| m.label);
    let mut efforts = vec![Effort::Default];
    if let Some(p) = found {
        let extra = p
            .models()
            .into_iter()
            .find(|m| m.id == member.session.model_id)
            .map(|m| m.effort_levels)
            .unwrap_or_else(|| p.effort_levels());
        for e in extra {
            if !efforts.contains(&e) {
                efforts.push(e);
            }
        }
    }
    ui.horizontal(|ui| {
        ui.label(RichText::new(model_label).strong());
        ui.label(
            RichText::new(tw.multi_locked)
                .small()
                .color(theme::text_muted()),
        );
    });
    ui.separator();
    ui.label(
        RichText::new(tw.multi_thinking_tip)
            .small()
            .color(theme::text_muted()),
    );
    for e in efforts {
        let picked = member.session.effort == e;
        if ui.selectable_label(picked, effort_name(e)).clicked() && !picked {
            member.session.effort = e;
            let _ = env.cmd_tx.send(ManagerCmd::SetEffort {
                session_id: member.session.id,
                effort: e,
            });
        }
    }
    ui.separator();
    let on = member.session.auto_mode;
    let auto_text = icons::with(icons::AUTO, if on { tw.auto_on } else { tw.auto_off });
    let fg = if on { theme::ok() } else { theme::text_muted() };
    if ui
        .selectable_label(false, RichText::new(auto_text).color(fg))
        .clicked()
    {
        member.session.auto_mode = !on;
        let _ = env.cmd_tx.send(ManagerCmd::SetAutoMode {
            session_id: member.session.id,
            on: member.session.auto_mode,
        });
    }
    if matches!(
        member.status,
        SessionStatus::Streaming | SessionStatus::NeedsApproval
    ) && ui
        .add(controls::stop_button(RichText::new(icons::with(
            icons::STOP,
            tw.multi_stop,
        ))))
        .clicked()
    {
        let _ = env.cmd_tx.send(ManagerCmd::Interrupt {
            session_id: member.session.id,
        });
    }
}

pub(super) fn effort_name(e: Effort) -> &'static str {
    let tw = &crate::i18n::t().windows;
    match e {
        Effort::Default => tw.effort_default,
        Effort::Low => tw.effort_low,
        Effort::Medium => tw.effort_medium,
        Effort::High => tw.effort_high,
        Effort::XHigh => tw.effort_xhigh,
        Effort::Max => tw.effort_max,
    }
}
