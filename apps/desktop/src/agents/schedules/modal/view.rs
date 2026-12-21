//! Drawing the schedules dialog.

use super::*;

/// Gives a text field a name of its own: its hint is not one.
fn named(field: egui::Response, name: &'static str) -> egui::Response {
    field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, name));
    field
}

fn muted(text: impl Into<String>) -> RichText {
    RichText::new(text).small().color(theme::text_muted())
}

/// The label and color of a run's badge; a missed run reads as failed.
fn badge_of(status: ScheduleStatus) -> (&'static str, egui::Color32) {
    let t = &crate::i18n::t().schedules;
    match status {
        ScheduleStatus::Running => (t.status_running, theme::accent()),
        ScheduleStatus::Success => (t.status_success, theme::ok()),
        ScheduleStatus::Blocked => (t.status_blocked, theme::warn()),
        ScheduleStatus::Failed | ScheduleStatus::Missed => (t.status_failed, theme::danger()),
        ScheduleStatus::Skipped => (t.status_skipped, theme::text_muted()),
    }
}

/// Draws the dialog while it is open.
pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(mut modal) = app.schedules_modal.take() else {
        return;
    };
    let mut actions = Vec::new();
    let t = &crate::i18n::t().schedules;
    let response = crate::ui::modal(ctx, egui::Id::unique("schedules_modal")).show(ctx, |ui| {
        ui.set_width(LIST_WIDTH + DETAIL_WIDTH);
        if crate::ui::modal_header(
            ui,
            theme::title(icons::with(icons::SCHEDULE, t.title), 18.0),
        ) {
            actions.push(Action::Go(Leave::Close));
        }
        ui.add_space(8.0);
        ui.horizontal_top(|ui| {
            // Without a limit the separator makes the dialog as tall as it may be.
            ui.set_max_height(BODY_HEIGHT);
            ui.allocate_ui(egui::vec2(LIST_WIDTH, BODY_HEIGHT), |ui| {
                ui.vertical(|ui| list(app, ui, &modal, &mut actions));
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
        if modal.leaving.is_some() {
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().button_padding += egui::vec2(3.0, 2.0);
                if ui.button(t.keep_editing).clicked() {
                    actions.push(Action::KeepEditing);
                }
                if ui.button(t.discard).clicked() {
                    actions.push(Action::Discard);
                }
                ui.label(RichText::new(t.unsaved).color(theme::warn()));
            });
        }
    });
    if response.should_close() {
        actions.push(Action::Go(Leave::Close));
    }
    // Applied after drawing, so the result needs a frame of its own.
    if !actions.is_empty() {
        ctx.request_repaint();
    }
    let mut open = true;
    for action in actions {
        open &= app.apply_schedule_action(&mut modal, action);
    }
    if open {
        app.schedules_modal = Some(modal);
    }
}

/// One selectable row of the task list.
fn task_row(
    ui: &mut egui::Ui,
    task: &ScheduledTask,
    title: &str,
    picked: bool,
    now: DateTime<Local>,
) -> egui::Response {
    let t = &crate::i18n::t().schedules;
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
            ui.horizontal(|ui| {
                let dot = if task.enabled {
                    theme::ok()
                } else {
                    theme::text_ignored()
                };
                ui.label(RichText::new("\u{25CF}").small().color(dot));
                let text = if picked {
                    RichText::new(title).strong().color(theme::accent())
                } else {
                    RichText::new(title).color(theme::text())
                };
                ui.add(egui::Label::new(text).truncate());
                if let Some(status) = task.last_outcome {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (label, color) = badge_of(status);
                        controls::badge(ui, label, color);
                    });
                }
            });
            ui.add(egui::Label::new(muted(form::cadence(task))).truncate());
            let next = match form::next_run(task, now) {
                Some(at) if task.enabled => form::when(at),
                _ => t.paused.to_owned(),
            };
            ui.add(egui::Label::new(muted(next)).truncate());
            if task.last_outcome == Some(ScheduleStatus::Missed) {
                ui.add(egui::Label::new(muted(t.status_missed)).truncate());
            }
        })
        .response;
    let click = ui
        .interact(resp.rect, ui.scope_id().with(task.id), egui::Sense::click())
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

/// The tasks, a button for a new one, and the note that they need the computer on.
fn list(app: &App, ui: &mut egui::Ui, modal: &SchedulesModal, actions: &mut Vec<Action>) {
    let t = &crate::i18n::t().schedules;
    let now = Local::now();
    if ui
        .button(icons::with(icons::PLUS, t.new_schedule))
        .clicked()
    {
        actions.push(Action::Go(Leave::New));
    }
    ui.add_space(6.0);
    egui::ScrollArea::vertical()
        .id_salt("schedules_list")
        .max_height(BODY_HEIGHT - 80.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if app.schedules.is_empty() && modal.selected.is_some() {
                ui.label(muted(t.none_yet));
            }
            for task in &app.schedules {
                let picked = modal.selected == Some(task.id);
                // The title as typed, once it is the one being edited.
                let title = if picked && !modal.form.title.trim().is_empty() {
                    modal.form.title.trim()
                } else {
                    task.title.as_str()
                };
                ui.push_id(task.id, |ui| {
                    if task_row(ui, task, title, picked, now).clicked() && !picked {
                        actions.push(Action::Go(Leave::Select(task.id)));
                    }
                });
                ui.add_space(4.0);
            }
            if modal.selected.is_none() {
                ui.label(RichText::new(t.new_unsaved).strong().color(theme::accent()));
            }
        });
    ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
        ui.add(egui::Label::new(muted(t.pc_on_note)));
    });
}

/// A labelled row of the editor.
fn field(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(6.0);
    ui.label(muted(label));
    ui.horizontal(add);
}

/// The editor of the picked (or new) task and the buttons under it.
fn detail(app: &App, ui: &mut egui::Ui, modal: &mut SchedulesModal, actions: &mut Vec<Action>) {
    let t = &crate::i18n::t().schedules;
    let saved = modal.saved(&app.schedules).cloned();
    let now = Local::now();
    let id = modal.selected.unwrap_or(modal.new_id);
    let task = modal
        .form
        .to_task(saved.as_ref(), id, OffsetDateTime::now_utc());
    egui::ScrollArea::vertical()
        .id_salt("schedules_detail")
        .max_height(BODY_HEIGHT - 48.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            editor(
                app,
                ui,
                &mut modal.form,
                task.as_ref().map_err(Clone::clone),
                now,
            );
            if let Some(saved) = &saved {
                last_run(ui, saved, actions);
            }
        });
    ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().button_padding += egui::vec2(3.0, 2.0);
            if saved.is_some() {
                let delete = egui::Button::new(RichText::new(t.delete).color(theme::danger()));
                if ui.add(delete).clicked() {
                    actions.push(Action::Delete);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can_save = modal.dirty() && task.is_ok() && modal.saving.is_none();
                if ui
                    .add_enabled(can_save, controls::primary_button(t.save))
                    .clicked()
                {
                    actions.push(Action::Save);
                }
                let running = saved
                    .as_ref()
                    .is_some_and(|s| s.last_outcome == Some(ScheduleStatus::Running));
                let can_run = saved.is_some() && !modal.dirty() && !running;
                if ui
                    .add_enabled(can_run, controls::secondary_button(t.run_now))
                    .clicked()
                {
                    actions.push(Action::RunNow);
                }
            });
        });
        ui.separator();
    });
}

fn editor(
    app: &App,
    ui: &mut egui::Ui,
    form: &mut Form,
    task: Result<&ScheduledTask, Problem>,
    now: DateTime<Local>,
) {
    let t = &crate::i18n::t().schedules;
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 110.0).max(120.0);
        let title = egui::TextEdit::singleline(&mut form.title)
            .hint_text(t.title_hint)
            .desired_width(width);
        named(ui.add(title), t.field_title);
        controls::checkbox(ui, &mut form.enabled, t.field_enabled);
    });
    field(ui, t.field_workspace, |ui| workspace_picker(app, ui, form));
    field(ui, t.field_agent, |ui| {
        let providers = app.selectable_providers();
        let columns = Columns::new(true, 170.0);
        let fields = MemberFields {
            provider_id: &mut form.provider_id,
            model_id: &mut form.model_id,
            effort: &mut form.effort,
        };
        // Row 100 keeps its ids apart from the Multi dialog's rows.
        modal::member_fields(app, ui, 100, &providers, columns, fields);
        modal::auto_toggle_button(ui, &mut form.auto);
    });
    field(ui, t.field_schedule, |ui| kind_buttons(ui, form));
    ui.add_space(4.0);
    ui.horizontal(|ui| schedule_fields(ui, form));
    ui.add_space(2.0);
    match task {
        Ok(task) if task.enabled => {
            let text = match form::next_run(task, now) {
                Some(at) => (t.next_run_at)(&form::when(at)),
                None => t.paused.to_owned(),
            };
            ui.label(muted(text));
        }
        Ok(_) => {
            ui.label(muted(t.paused));
        }
        // A title and a prompt are asked for by the empty fields themselves.
        Err(Problem::Task(
            xade_core::schedule::ScheduleValidationError::EmptyTitle
            | xade_core::schedule::ScheduleValidationError::EmptyPrompt,
        )) => {
            ui.label(muted(""));
        }
        Err(problem) => {
            ui.label(RichText::new(problem.text()).small().color(theme::danger()));
        }
    }
    field(ui, t.field_prompt, |ui| {
        let prompt = egui::TextEdit::multiline(&mut form.prompt)
            .hint_text(t.prompt_hint)
            .desired_rows(4)
            .desired_width(ui.available_width());
        named(ui.add(prompt), t.prompt_hint);
    });
    ui.add_space(2.0);
    ui.label(muted(t.unattended_note));
    if !form.auto {
        ui.label(RichText::new(t.auto_off_note).small().color(theme::warn()));
    }
}

fn workspace_picker(app: &App, ui: &mut egui::Ui, form: &mut Form) {
    let t = &crate::i18n::t().schedules;
    let known = |path: &std::path::Path| app.home.workspaces.iter().find(|w| w.root_path == path);
    let selected = if form.workspace.as_os_str().is_empty() {
        t.workspace_pick.to_owned()
    } else {
        known(&form.workspace).map_or_else(
            || format!("{} {}", form.workspace.display(), t.workspace_missing),
            |w| w.display_name.clone(),
        )
    };
    egui::ComboBox::from_id_salt("schedule_workspace")
        .selected_text(selected)
        .width(320.0)
        .truncate()
        .show_ui(ui, |ui| {
            for ws in app.home.workspaces.iter().filter(|w| w.is_open) {
                ui.selectable_value(&mut form.workspace, ws.root_path.clone(), &ws.display_name);
            }
        });
}

fn kind_buttons(ui: &mut egui::Ui, form: &mut Form) {
    let t = &crate::i18n::t().schedules;
    for (kind, label) in [
        (Kind::Once, t.kind_once),
        (Kind::Every, t.kind_every),
        (Kind::Daily, t.kind_daily),
        (Kind::Weekly, t.kind_weekly),
    ] {
        let active = form.kind == kind;
        let button = if active {
            egui::Button::new(RichText::new(label).color(theme::text())).fill(theme::bg_selected())
        } else {
            egui::Button::new(label)
        };
        if ui.add(button).clicked() {
            form.kind = kind;
        }
    }
}

fn schedule_fields(ui: &mut egui::Ui, form: &mut Form) {
    let t = &crate::i18n::t().schedules;
    match form.kind {
        Kind::Once => {
            let date = egui::TextEdit::singleline(&mut form.date)
                .hint_text("YYYY-MM-DD")
                .desired_width(100.0);
            named(ui.add(date), t.field_date);
            time_field(ui, &mut form.time);
        }
        Kind::Every => {
            ui.label(t.field_minutes);
            let minutes = egui::TextEdit::singleline(&mut form.minutes).desired_width(60.0);
            named(ui.add(minutes), t.minutes_unit);
            ui.label(t.minutes_unit);
        }
        Kind::Daily => time_field(ui, &mut form.time),
        Kind::Weekly => {
            for (day, name) in t.day_names.iter().enumerate() {
                let on = form.days & (1 << day) != 0;
                let letter: String = name.chars().take(1).collect();
                let button = if on {
                    controls::primary_button(letter)
                } else {
                    egui::Button::new(letter)
                }
                .min_size(egui::vec2(28.0, 24.0));
                let response = ui.add(button);
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, *name));
                if response.clicked() {
                    form.days ^= 1 << day;
                }
            }
            ui.add_space(8.0);
            time_field(ui, &mut form.time);
        }
    }
}

fn time_field(ui: &mut egui::Ui, time: &mut String) {
    let t = &crate::i18n::t().schedules;
    let field = egui::TextEdit::singleline(time)
        .hint_text("HH:MM")
        .desired_width(56.0);
    named(ui.add(field), t.field_time);
}

/// How the last run went, and a way into its session.
fn last_run(ui: &mut egui::Ui, task: &ScheduledTask, actions: &mut Vec<Action>) {
    let t = &crate::i18n::t().schedules;
    ui.add_space(6.0);
    ui.separator();
    ui.horizontal(|ui| {
        match task.last_run_at {
            None => {
                ui.label(muted(t.never_run));
            }
            Some(at) => {
                ui.label(muted(format!("{}: {}", t.last_run, form::when(at))));
                if let Some(status) = task.last_outcome {
                    let (label, color) = badge_of(status);
                    controls::badge(ui, label, color);
                    if status == ScheduleStatus::Missed {
                        ui.label(muted(t.status_missed));
                    }
                }
            }
        }
        if let Some(session) = task.last_session_id {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let open = format!("{} \u{2192}", t.open_session);
                if ui
                    .link(RichText::new(open).color(theme::accent()))
                    .clicked()
                {
                    actions.push(Action::Go(Leave::OpenSession(session)));
                }
            });
        }
    });
    if let Some(error) = &task.last_error {
        ui.label(RichText::new(error).small().color(theme::danger()));
    }
}
