//! Drawing the teams dialog.

use super::*;

/// A team's memory belongs to no workspace.
pub(super) fn team_place(team: &SavedTeam) -> Place {
    Place {
        workspace_id: WorkspaceId(uuid::Uuid::nil()),
        cwd: PathBuf::new(),
        team: Some(TeamRef {
            id: team.id,
            name: team.name.clone(),
        }),
    }
}

/// Gives a text field a name of its own: its hint is not one.
pub(super) fn named(field: egui::Response, name: &'static str) -> egui::Response {
    field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, name));
    field
}

pub(super) fn muted(text: impl Into<String>) -> RichText {
    RichText::new(text).small().color(theme::text_muted())
}

/// A roster row's single-lead toggle, painted dead-center inside `COL_LEAD x ROW_HEIGHT`.
fn lead_toggle(ui: &mut egui::Ui, on: bool, label: &str, tip: &str) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(
        egui::vec2(modal::COL_LEAD, modal::ROW_HEIGHT),
        egui::Sense::click(),
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    resp = resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tip);
    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&resp);
        let fill = if on {
            theme::bg_selected()
        } else if resp.hovered() || resp.is_pointer_button_down_on() {
            visuals.weak_bg_fill
        } else {
            theme::bg_raised()
        };
        let edge = if on {
            theme::accent()
        } else if resp.hovered() {
            theme::border_strong()
        } else {
            theme::border()
        };
        ui.painter().rect(
            rect,
            theme::BUTTON_RADIUS,
            fill,
            egui::Stroke::new(1.0, edge),
            egui::StrokeKind::Inside,
        );
        let color = if on {
            theme::accent()
        } else {
            theme::text_muted()
        };
        let galley = ui.painter().layout_no_wrap(
            icons::STAR.into(),
            egui::TextStyle::Button.resolve(ui.style()),
            color,
        );
        let pos = rect.center() - galley.mesh_bounds.center().to_vec2();
        ui.painter().galley(pos, galley, color);
    }
    resp
}

/// The role menu of a roster row: no role, the built-ins in the UI language, and a free-text
/// role. Built-ins are stored in English. Typing is kept aside until it is finished (Enter, or
/// leaving the field or the menu), so "Lead architect" is never taken for "Lead" on the way.
fn role_combo(
    ui: &mut egui::Ui,
    row: usize,
    handle: &str,
    current: &str,
    choice: &mut Option<(usize, String)>,
) {
    let t = &crate::i18n::t().agents;
    let typing = egui::Id::unique(("team_member_role_typing", row));
    modal::cell(ui, modal::COL_ROLE, |ui| {
        let combo = egui::ComboBox::from_id_salt(("team_member_role", row))
            .selected_text(role_display(current, t))
            .width(modal::COL_ROLE)
            .height(280.0)
            .truncate()
            // The text field takes clicks too, so only a pick closes the menu.
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show_ui(ui, |ui| {
                let options = std::iter::once(("", t.teams_role_none))
                    .chain(builtin_role_labels(t))
                    .map(|(role, label)| (role, label, current.eq_ignore_ascii_case(role)));
                let mut custom = !current.is_empty();
                for (role, label, picked) in options {
                    custom &= !picked;
                    if ui.selectable_label(picked, label).clicked() {
                        ui.data_mut(|d| d.remove::<String>(typing));
                        *choice = Some((row, role.to_string()));
                        ui.close();
                        return;
                    }
                }
                let mut text = ui
                    .data(|d| d.get_temp::<String>(typing))
                    .unwrap_or_else(|| {
                        if custom {
                            current.into()
                        } else {
                            String::new()
                        }
                    });
                let field = named(
                    ui.add(
                        egui::TextEdit::singleline(&mut text)
                            .hint_text(t.teams_role_other)
                            .char_limit(xade_core::MAX_ROLE_LEN)
                            .desired_width(modal::COL_ROLE - 8.0),
                    ),
                    t.teams_role_other,
                );
                if field.changed() {
                    ui.data_mut(|d| d.insert_temp(typing, text));
                }
                if field.lost_focus() {
                    if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        ui.close();
                    }
                    finish_typed_role(ui, typing, row, choice);
                }
            });
        if combo.inner.is_none() {
            finish_typed_role(ui, typing, row, choice);
        }
        let label = (t.teams_role_field)(handle);
        combo
            .response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, &label));
    });
}

/// Takes what was typed as row `row`'s role, if anything was.
fn finish_typed_role(
    ui: &egui::Ui,
    typing: egui::Id,
    row: usize,
    choice: &mut Option<(usize, String)>,
) {
    if let Some(text) = ui.data_mut(|d| d.remove_temp::<String>(typing)) {
        *choice = Some((row, role_from_input(&text, &crate::i18n::t().agents)));
    }
}

/// A duplicate button, painted inside `COL_DUPLICATE x ROW_HEIGHT`.
fn duplicate_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(
        egui::vec2(modal::COL_DUPLICATE, modal::ROW_HEIGHT),
        egui::Sense::click(),
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    resp = resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(label);
    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&resp);
        let stroke = if resp.hovered() || resp.is_pointer_button_down_on() {
            egui::Stroke::new(1.0, theme::border_strong())
        } else {
            egui::Stroke::new(1.0, theme::border())
        };
        ui.painter().rect(
            rect,
            theme::BUTTON_RADIUS,
            visuals.weak_bg_fill,
            stroke,
            egui::StrokeKind::Inside,
        );
        let color = visuals.text_color();
        let galley = ui.painter().layout_no_wrap(
            icons::COPY.into(),
            egui::TextStyle::Button.resolve(ui.style()),
            color,
        );
        let pos = rect.center() - galley.mesh_bounds.center().to_vec2();
        ui.painter().galley(pos, galley, color);
    }
    resp
}

/// Draws the dialog while it is open.
pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(mut modal) = app.teams_modal.take() else {
        return;
    };
    if modal.selected.is_some() {
        app.last_team = modal.selected;
    }
    let mut actions = Vec::new();
    let t = &crate::i18n::t().agents;
    let response = crate::ui::modal(ctx, egui::Id::unique("teams_modal")).show(ctx, |ui| {
        ui.set_width(LIST_WIDTH + DETAIL_WIDTH);
        if crate::ui::modal_header(ui, theme::title(t.teams_title, 18.0)) {
            actions.push(Action::Go(Leave::Close));
        }
        ui.add_space(8.0);
        ui.horizontal_top(|ui| {
            // Without a limit the separator makes the dialog as tall as it may be.
            ui.set_max_height(BODY_HEIGHT);
            ui.allocate_ui(egui::vec2(LIST_WIDTH, BODY_HEIGHT), |ui| {
                ui.vertical(|ui| list(app, ui, &mut modal, &mut actions));
            });
            ui.separator();
            let width = ui.available_width();
            ui.allocate_ui(egui::vec2(width, BODY_HEIGHT), |ui| {
                ui.vertical(|ui| {
                    ui.set_min_size(egui::vec2(width, BODY_HEIGHT));
                    detail(app, ui, &mut modal, &mut actions);
                });
            });
        });
        ui.add_space(8.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().button_padding += egui::vec2(3.0, 2.0);
            if modal.leaving.is_some() {
                if ui.button(t.teams_keep_editing).clicked() {
                    actions.push(Action::KeepEditing);
                }
                if ui.button(t.teams_discard).clicked() {
                    actions.push(Action::Discard);
                }
                ui.label(RichText::new(t.teams_unsaved).color(theme::warn()));
            } else {
                let button =
                    controls::primary_button(icons::with(icons::NEW_SESSION, t.teams_start));
                let team = modal.saved(&app.saved_teams);
                let providers = app.selectable_providers();
                let can_start = team.is_some_and(|team| {
                    team.members
                        .iter()
                        .all(|m| modal::usable(app, &providers, m.provider_id, &m.model_id))
                });
                let workspace = app
                    .multi_create
                    .as_ref()
                    .map(|dialog| dialog.workspace_id)
                    .or(app.home.scope)
                    .map(|id| app.workspace_name(id));
                let off = if team.is_some() {
                    crate::i18n::t().windows.mm_unavailable
                } else {
                    t.teams_save_first
                };
                let mut start = ui
                    .add_enabled(can_start, button)
                    .on_disabled_hover_text(off);
                if let Some(workspace) = workspace {
                    start = start.on_hover_text((t.teams_start_tip)(&workspace));
                }
                if start.clicked() {
                    actions.push(Action::Go(Leave::Start));
                }
            }
        });
    });
    if response.should_close() {
        actions.push(Action::Go(Leave::Close));
    }
    // Applied after drawing, so the result needs a frame of its own.
    if !actions.is_empty() {
        ctx.request_repaint();
    }
    // A rename leaving its field applies to the team it names, before a click selects another.
    actions.sort_by_key(|a| !matches!(a, Action::Rename));
    let mut open = true;
    for action in actions {
        open &= app.apply_team_action(&mut modal, action);
    }
    if open {
        app.teams_modal = Some(modal);
    }
}

/// One selectable row in the left teams list; highlights the active team with an accent bar.
pub(super) fn team_row(
    ui: &mut egui::Ui,
    name: &str,
    handles: &str,
    picked: bool,
) -> egui::Response {
    let width = ui.available_width();
    let frame = egui::Frame::new()
        .fill(if picked {
            theme::bg_hover()
        } else {
            egui::Color32::TRANSPARENT
        })
        .inner_margin(egui::Margin {
            left: 10,
            right: 8,
            top: 6,
            bottom: 6,
        });
    let resp = frame
        .show(ui, |ui| {
            ui.set_min_width((width - 18.0).max(0.0));
            ui.style_mut().interaction.selectable_labels = false;
            let title = if picked {
                RichText::new(name).strong().color(theme::accent())
            } else {
                RichText::new(name).color(theme::text())
            };
            ui.add(egui::Label::new(title).truncate());
            if !handles.is_empty() {
                ui.add(egui::Label::new(muted(handles)).truncate());
            }
        })
        .response;
    let click = ui
        .interact(resp.rect, ui.scope_id().with(name), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if !picked && click.hovered() {
        ui.painter().rect_stroke(
            resp.rect,
            0.0,
            egui::Stroke::new(1.0, theme::border()),
            egui::StrokeKind::Inside,
        );
    }
    if picked {
        let bar = egui::Rect::from_min_max(
            resp.rect.min,
            egui::pos2(resp.rect.left() + 2.5, resp.rect.bottom()),
        );
        ui.painter().rect_filled(bar, 0.0, theme::accent());
    }
    click
}

/// The saved teams, and what can be done with the whole of one.
pub(super) fn list(
    app: &App,
    ui: &mut egui::Ui,
    modal: &mut TeamsModal,
    actions: &mut Vec<Action>,
) {
    let t = &crate::i18n::t().agents;
    egui::ScrollArea::vertical()
        .id_salt("teams_list")
        .max_height(BODY_HEIGHT - 40.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if app.saved_teams.is_empty() && modal.form.is_none() {
                ui.label(muted(t.teams_list_empty));
            }
            for team in &app.saved_teams {
                let picked = modal.selected == Some(team.id);
                let label = if picked { &modal.name } else { &team.name };
                ui.push_id(team.id, |ui| {
                    if team_row(ui, label, &teams::handle_list(&team.members), picked).clicked()
                        && !picked
                    {
                        actions.push(Action::Go(Leave::Select(team.id)));
                    }
                });
                ui.add_space(4.0);
            }
            if modal.selected.is_none() && modal.form.is_some() {
                let _ = team_row(ui, t.teams_new_unsaved, "", true);
            }
        });
    ui.horizontal(|ui| {
        // Long translations must not widen the list and push the detail out.
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.spacing_mut().button_padding.x = 5.0;
        if ui.button(icons::with(icons::PLUS, t.teams_new)).clicked() {
            actions.push(Action::Go(Leave::New));
        }
        let saved = modal.saved(&app.saved_teams).is_some();
        // A copy is made of what is saved.
        let copy = ui
            .add_enabled(
                saved,
                egui::Button::new(icons::with(icons::COPY, t.teams_copy)),
            )
            .on_hover_text(t.teams_copy_hint);
        if copy.clicked() {
            actions.push(Action::Copy);
        }
        let delete = egui::Button::new(icons::with(icons::TRASH, t.teams_delete));
        if ui.add_enabled(saved, delete).clicked() {
            actions.push(Action::Delete);
        }
    });
}

pub(super) fn detail(
    app: &App,
    ui: &mut egui::Ui,
    modal: &mut TeamsModal,
    actions: &mut Vec<Action>,
) {
    let t = &crate::i18n::t().agents;
    if modal.form.is_none() {
        super::templates::page(ui, actions);
        return;
    }
    let saved = modal.selected.is_some();
    ui.horizontal(|ui| {
        ui.label(RichText::new(icons::MULTI).color(theme::accent()));
        if saved {
            let edit = named(
                ui.add(
                    egui::TextEdit::singleline(&mut modal.name)
                        .id_salt("team_name")
                        .desired_width(260.0),
                ),
                t.teams_rename_field,
            );
            if edit.lost_focus() {
                actions.push(Action::Rename);
            }
        } else if let Some(form) = modal.form.as_mut() {
            // Above the tabs, so the name shows while the instructions are written.
            ui.label(
                RichText::new(t.teams_new_heading)
                    .strong()
                    .color(theme::accent()),
            );
            named(
                ui.add(
                    egui::TextEdit::singleline(&mut form.name)
                        .hint_text(t.teams_name_hint)
                        .desired_width(260.0),
                ),
                t.teams_name_field,
            );
        }
    });
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        for (tab, label) in [
            (Tab::Members, t.teams_tab_members),
            (Tab::Instructions, t.teams_tab_instructions),
            (Tab::Memory, t.teams_tab_memory),
        ] {
            // A new team's instructions are saved with it; its memory waits for the team.
            let enabled = saved || tab != Tab::Memory;
            let button = egui::Button::selectable(modal.tab() == tab, label);
            if ui.add_enabled(enabled, button).clicked() {
                modal.tab = Some(tab);
            }
        }
    });
    ui.separator();
    match modal.tab() {
        Tab::Members => members(app, ui, modal, actions),
        Tab::Instructions => instructions(app, ui, modal, actions),
        Tab::Memory => memory(ui, modal, actions),
    }
}

pub(super) fn members(
    app: &App,
    ui: &mut egui::Ui,
    modal: &mut TeamsModal,
    actions: &mut Vec<Action>,
) {
    let t = &crate::i18n::t().agents;
    let can_save = modal.can_save(&app.saved_teams);
    let Some(form) = modal.form.as_mut() else {
        return;
    };
    let providers = app.selectable_providers();
    let show_provider = providers.len() > 1
        || form
            .members
            .iter()
            .any(|m| !providers.contains(&m.provider_id));
    let handles = crate::agents::teams::member_handles(&form.members);
    let can_remove = form.members.len() > 1;
    let has_lead = has_lead_role(&form.members);
    // Without the stars the models take their room, so the row still fills the dialog.
    let star = if has_lead { modal::COL_LEAD + 8.0 } else { 0.0 };
    let columns = Columns::new(show_provider, MODEL_WIDTH + star).with_role();
    let show_strip = has_any_role(&form.members) || form.style.is_some();
    let strip_height = if show_strip { STRIP_HEIGHT } else { 0.0 };
    let mut remove = None;
    let mut duplicate = None;
    let mut lead_click = None;
    let mut role_choice = None;
    let titles = modal::roster_header(ui, columns);
    // The note under the rows may wrap; its lines come out of the rows' room, not the dialog's.
    let note = egui::WidgetText::from(muted(t.teams_handles_note))
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Wrap),
            ui.available_width(),
            egui::TextStyle::Body,
        )
        .size()
        .y;
    egui::ScrollArea::vertical()
        .id_salt("team_members")
        .max_height(BODY_HEIGHT - 166.0 - titles - note - strip_height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for (i, member) in form.members.iter_mut().enumerate() {
                let usable = modal::usable(app, &providers, member.provider_id, &member.model_id);
                let handle = handles.get(i).map_or("agent", String::as_str);
                ui.horizontal(|ui| {
                    modal::cell(ui, modal::COL_HANDLE, |ui| {
                        modal::handle_field(ui, &mut member.name, handle);
                    });
                    role_combo(ui, i, handle, &member.role, &mut role_choice);
                    let fields = MemberFields {
                        provider_id: &mut member.provider_id,
                        model_id: &mut member.model_id,
                        effort: &mut member.effort,
                    };
                    modal::member_fields(app, ui, i, &providers, columns, fields);
                    if !has_lead {
                        let lead_label = (t.teams_member_lead)(handle);
                        if lead_toggle(ui, member.lead, &lead_label, t.teams_member_lead_tip)
                            .clicked()
                        {
                            lead_click = Some(i);
                        }
                    }
                    let duplicate_label = (t.teams_duplicate)(handle);
                    if duplicate_button(ui, &duplicate_label).clicked() {
                        duplicate = Some(i);
                    }
                    if modal::remove_button(ui, can_remove).clicked() {
                        remove = Some(i);
                    }
                });
                if !usable {
                    ui.label(
                        RichText::new(t.teams_member_unavailable)
                            .small()
                            .color(theme::warn()),
                    );
                }
                ui.add_space(4.0);
            }
        });
    if let Some(i) = lead_click {
        let turning_on = !form.members[i].lead;
        for (j, member) in form.members.iter_mut().enumerate() {
            member.lead = turning_on && j == i;
        }
    }
    if let Some((row, role)) = role_choice {
        apply_role_choice(form, row, role);
    }
    if let Some(i) = duplicate {
        duplicate_row(form, modal.instructions.as_mut(), i);
    }
    if let Some(i) = remove {
        form.members.remove(i);
        // Its instructions go with it; the others stay with their members.
        if let Some(doc) = modal.instructions.as_mut() {
            doc.remove_row(i);
        }
    }
    ui.horizontal(|ui| {
        if ui
            .button(icons::with(icons::PLUS, t.teams_add_model))
            .clicked()
        {
            if let Some(provider) = form
                .members
                .last()
                .map(|m| m.provider_id)
                .or_else(|| providers.first().copied())
            {
                form.members.push(SavedTeamMember {
                    provider_id: provider,
                    model_id: modal::default_spec(app, provider).model_id,
                    effort: Effort::Default,
                    name: String::new(),
                    lead: false,
                    role: String::new(),
                });
            }
        }
        if ui
            .add_enabled(can_save, controls::primary_button(t.teams_save))
            .clicked()
        {
            actions.push(Action::Save { overwrite: false });
        }
    });
    if show_strip {
        style_strip(ui, form, &handles);
    }
    ui.add_space(4.0);
    ui.label(muted(t.teams_handles_note));
}

fn style_strip(ui: &mut egui::Ui, form: &mut SavedTeam, handles: &[String]) {
    let t = &crate::i18n::t().agents;
    let width = ui.available_width();
    ui.allocate_ui_with_layout(
        egui::vec2(width, STRIP_HEIGHT),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_min_size(egui::vec2(width, STRIP_HEIGHT));
            ui.add_space(8.0);
            let top_h = super::flow::HEIGHT;
            let row = egui::Layout::left_to_right(egui::Align::Min);
            ui.allocate_ui_with_layout(egui::vec2(width, top_h), row, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(230.0, top_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        let shown = form_style(form);
                        for style in TeamStyle::ALL {
                            let label = style_name(style, t);
                            let button = egui::Button::selectable(shown == Some(style), label)
                                .min_size(egui::vec2(230.0, 20.0));
                            if ui.add(button).clicked() {
                                choose_style(form, style);
                            }
                        }
                    },
                );
                ui.separator();
                let right_w = ui.available_width();
                ui.allocate_ui_with_layout(
                    egui::vec2(right_w, top_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        let pairs: Vec<(String, String)> = handles
                            .iter()
                            .zip(form.members.iter())
                            .map(|(handle, member)| (format!("@{handle}"), member.role.clone()))
                            .collect();
                        let picture = super::flow::flow(&pairs, form.style);
                        super::flow::draw(ui, egui::vec2(right_w, top_h), &picture);
                    },
                );
            });
            if let Some(line) = style_strip_line(form, t) {
                ui.add_space(2.0);
                ui.label(muted(line));
            }
        },
    );
}

pub(super) fn show_detail_error(ui: &mut egui::Ui, message: &str, actions: &mut Vec<Action>) {
    let t = &crate::i18n::t().agents;
    ui.add_space(16.0);
    ui.label(RichText::new(message).color(theme::danger()));
    ui.add_space(8.0);
    if ui.button(t.teams_retry).clicked() {
        actions.push(Action::Reload);
    }
}

/// One chip of the row that picks the part of the instructions shown.
fn part_chip(ui: &mut egui::Ui, shown: bool, label: RichText) -> egui::Response {
    ui.add(egui::Button::selectable(shown, label))
}

pub(super) fn instructions(
    app: &App,
    ui: &mut egui::Ui,
    modal: &mut TeamsModal,
    actions: &mut Vec<Action>,
) {
    let t = &crate::i18n::t().agents;
    let can_save = modal.can_save(&app.saved_teams);
    let handles = modal.handles();
    let dirty = modal.instructions_dirty();
    // A new team's file exists once it is saved.
    let on_disk = modal.selected.is_some();
    let Some(i) = modal.instructions.as_mut() else {
        if let Some(err) = &modal.detail_error {
            show_detail_error(ui, err, actions);
        } else {
            loading::show_over(ui, ui.available_rect_before_wrap(), t.teams_loading);
        }
        return;
    };
    let top = ui.cursor().top();
    if i.conflict {
        ui.horizontal(|ui| {
            ui.label(RichText::new(t.teams_instructions_conflict).color(theme::warn()));
            if ui
                .button(t.teams_reload)
                .on_hover_text(t.teams_reload_hint)
                .clicked()
            {
                actions.push(Action::Reload);
            }
            if ui
                .button(t.teams_overwrite)
                .on_hover_text(t.teams_overwrite_hint)
                .clicked()
            {
                actions.push(Action::Save { overwrite: true });
            }
        });
    }
    let preview = modal.instructions_preview;
    // Everyone's part, then one block per member; a block whose handle no member has is kept but
    // sent to nobody.
    ui.horizontal_wrapped(|ui| {
        let everyone = RichText::new(t.teams_instructions_everyone);
        if part_chip(ui, i.part == Part::Everyone, everyone).clicked() {
            i.part = Part::Everyone;
        }
        for (row, handle) in handles.iter().enumerate() {
            let label = RichText::new(format!("@{handle}"));
            if part_chip(ui, i.part == Part::Member(row), label).clicked() {
                i.part = Part::Member(row);
            }
        }
        for n in 0..i.orphans.len() {
            let label = RichText::new(format!("@{}", i.orphans[n].0)).color(theme::warn());
            let chip = part_chip(ui, i.part == Part::Orphan(n), label)
                .on_hover_text(t.teams_instructions_orphan);
            if chip.clicked() {
                i.part = Part::Orphan(n);
            }
        }
    });
    let unknown = unknown_in_instructions(i, &handles);
    if !unknown.is_empty() {
        let list = unknown
            .iter()
            .map(|(handle, close)| (t.teams_unknown_handle)(handle, close.as_deref()))
            .collect::<Vec<_>>()
            .join(", ");
        ui.add(
            egui::Label::new(
                RichText::new((t.teams_unknown_handles)(&list))
                    .small()
                    .color(theme::warn()),
            )
            .wrap(),
        );
    }
    ui.add_space(8.0);
    let hint = match i.part {
        Part::Member(row) => {
            (t.teams_instructions_member_hint)(handles.get(row).map_or("", String::as_str))
        }
        Part::Orphan(_) => t.teams_instructions_orphan.to_string(),
        Part::Everyone => t.teams_instructions_hint.to_string(),
    };
    let preview_body = preview.then(|| {
        modal
            .form
            .as_ref()
            .map(|form| preview_text(form, i, &handles, i.part))
            .unwrap_or_default()
    });
    // The chips may wrap; their lines come out of the editor's room, not the dialog's.
    let above = ui.cursor().top() - top;
    egui::ScrollArea::vertical()
        .id_salt("team_instructions")
        .max_height(BODY_HEIGHT - 150.0 - above)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if let Some(text) = &preview_body {
                ui.add(
                    egui::Label::new(RichText::new(text).monospace())
                        .selectable(true)
                        .wrap(),
                );
            } else {
                named(
                    ui.add(
                        egui::TextEdit::multiline(i.shown())
                            .font(egui::TextStyle::Monospace)
                            .desired_width(f32::INFINITY)
                            .desired_rows(16)
                            .hint_text(hint),
                    ),
                    t.teams_instructions_field,
                );
            }
        });
    ui.horizontal(|ui| {
        if ui
            .add_enabled(can_save, controls::primary_button(t.teams_save))
            .clicked()
        {
            actions.push(Action::Save { overwrite: false });
        }
        let open = egui::Button::new(icons::with(icons::EXTERNAL_LINK, t.teams_open_editor));
        if ui
            .add_enabled(on_disk && !dirty, open)
            .on_disabled_hover_text(t.teams_save_first)
            .clicked()
        {
            actions.push(Action::Go(Leave::Editor(Doc::Instructions)));
        }
        // Apart from the chips above, which pick whose part is shown.
        let toggle = icons::with(icons::CHANGES_REVIEW, t.teams_preview_toggle);
        if part_chip(ui, preview, RichText::new(toggle)).clicked() {
            modal.instructions_preview = !preview;
        }
        ui.label(muted(if preview {
            t.teams_preview_note
        } else {
            t.teams_instructions_note
        }));
    });
}

pub(super) fn memory(ui: &mut egui::Ui, modal: &mut TeamsModal, actions: &mut Vec<Action>) {
    let t = &crate::i18n::t().agents;
    let Some(doc) = modal.memory.as_mut() else {
        if let Some(err) = &modal.detail_error {
            show_detail_error(ui, err, actions);
        } else {
            loading::show_over(ui, ui.available_rect_before_wrap(), t.teams_loading);
        }
        return;
    };
    if doc.conflict {
        ui.horizontal(|ui| {
            ui.label(RichText::new(t.teams_memory_conflict).color(theme::warn()));
            if ui
                .button(t.teams_reload)
                .on_hover_text(t.teams_reload_hint)
                .clicked()
            {
                actions.push(Action::Reload);
            }
            if ui
                .button(t.teams_overwrite)
                .on_hover_text(t.teams_overwrite_hint)
                .clicked()
            {
                actions.push(Action::SaveMemory { overwrite: true });
            }
        });
    }
    let bytes = doc.text.trim().len();
    let over = bytes > MAX_SCOPE_BYTES;
    let kib = |b: usize| b as f32 / 1024.0;
    let status = if over {
        (t.teams_memory_over)(kib(bytes), kib(MAX_SCOPE_BYTES))
    } else {
        (t.teams_memory_status)(kib(bytes), kib(MAX_SCOPE_BYTES))
    };
    ui.label(RichText::new(status).small().color(if over {
        theme::warn()
    } else {
        theme::text_muted()
    }));
    egui::ScrollArea::vertical()
        .id_salt("team_memory")
        .max_height(BODY_HEIGHT - 170.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            named(
                ui.add(
                    egui::TextEdit::multiline(&mut doc.text)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(f32::INFINITY)
                        .desired_rows(16)
                        .hint_text(t.teams_memory_hint),
                ),
                t.teams_memory_field,
            );
        });
    let dirty = doc.dirty();
    ui.horizontal(|ui| {
        let can_save = dirty && doc.saving.is_none() && !doc.conflict;
        if ui
            .add_enabled(can_save, controls::primary_button(t.teams_save))
            .clicked()
        {
            actions.push(Action::SaveMemory { overwrite: false });
        }
        let open = egui::Button::new(icons::with(icons::EXTERNAL_LINK, t.teams_open_editor));
        if ui
            .add_enabled(!dirty, open)
            .on_disabled_hover_text(t.teams_save_first)
            .clicked()
        {
            actions.push(Action::Go(Leave::Editor(Doc::Memory)));
        }
        ui.label(muted(t.teams_memory_note));
    });
}
