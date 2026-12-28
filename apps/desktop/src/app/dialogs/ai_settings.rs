//! The floating Configure with AI panel, laid out like a session: transcript, message box, then
//! the provider and model pickers with the Undo, Discard and Save icons.

use egui::{RichText, Stroke};
use xade_core::{Effort, ProviderId};

use crate::app::ai_settings::AiSettingsErrorKind;
use crate::app::App;
use crate::chat::composer::{self, effort_choices, effort_label};
use crate::settings::ai;
use crate::settings::theme;
use crate::ui::{controls, icons};
use crate::windows::multi::modal::with_provider_icon;

const WIDTH: f32 = 540.0;
const MAX_HEIGHT: f32 = 680.0;
/// The transcript keeps this height even when empty, so the panel never changes size as it fills.
const TRANSCRIPT_HEIGHT: f32 = 360.0;
const INPUT_MAX_ROWS: usize = 4;
const ICON_BUTTON: f32 = 28.0;

#[derive(Default)]
struct Actions {
    ask: bool,
    stop: bool,
    undo: bool,
    revert: bool,
    save: bool,
    close: bool,
    open_url: Option<String>,
}

struct Pick {
    id: ProviderId,
    name: &'static str,
    models: Vec<xade_core::ModelOption>,
    fallback: Vec<Effort>,
    default_model: String,
}

fn take_plain_enter(input: &mut egui::InputState) -> bool {
    let mut consumed = false;
    input.events.retain(|event| {
        if !consumed
            && matches!(
                event,
                egui::Event::Key {
                    key: egui::Key::Enter,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.matches_exact(egui::Modifiers::NONE)
            )
        {
            consumed = true;
            false
        } else {
            true
        }
    });
    consumed
}

fn color_swatch(ui: &mut egui::Ui, value: &str) {
    let Some(color) = theme::parse_hex(value) else {
        return;
    };
    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
    let radius = egui::CornerRadius::same(2);
    ui.painter().rect_filled(rect, radius, color);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, theme::border()),
        egui::StrokeKind::Inside,
    );
}

/// A square icon button; `tip` is its hover text and accessible name.
fn action_button(
    ui: &mut egui::Ui,
    enabled: bool,
    primary: bool,
    glyph: &str,
    tip: &str,
) -> egui::Response {
    let button = if primary {
        controls::primary_button("")
    } else {
        controls::icon_button(ui, glyph)
    };
    let resp = ui.add_enabled(enabled, button.min_size(egui::Vec2::splat(ICON_BUTTON)));
    if primary {
        let size = egui::TextStyle::Button.resolve(ui.style()).size;
        controls::paint_centered_glyph(ui, resp.rect, glyph, size, theme::on_accent());
    } else {
        let color = if enabled {
            ui.style().interact(&resp).text_color()
        } else {
            theme::text_ignored()
        };
        let size = egui::TextStyle::Button.resolve(ui.style()).size;
        controls::paint_centered_glyph(ui, resp.rect, glyph, size, color);
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, tip));
    resp.on_hover_text(tip).on_disabled_hover_text(tip)
}

/// The changes of a reply as a card with aligned columns.
fn diff_card(
    ui: &mut egui::Ui,
    t: &crate::i18n::settings::Strings,
    id: egui::Id,
    diffs: &[ai::ChangeDiff],
) {
    let small = |text: &str, color| RichText::new(text).small().color(color);
    egui::Frame::new()
        .fill(theme::bg_raised())
        .stroke(Stroke::new(1.0, theme::border()))
        .corner_radius(theme::CARD_RADIUS)
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().interact_size.y = 18.0;
            egui::Grid::new(id)
                .num_columns(3)
                .spacing(egui::vec2(16.0, 2.0))
                .show(ui, |ui| {
                    for diff in diffs {
                        ui.label(small(&diff.path, theme::text_muted()));
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            color_swatch(ui, &diff.old);
                            ui.label(small(&diff.old, theme::text_muted()));
                            ui.label(small("→", theme::text_muted()));
                            color_swatch(ui, &diff.new);
                            ui.label(small(&diff.new, theme::text()));
                        });
                        if diff.visual {
                            ui.label("");
                        } else {
                            controls::badge(ui, t.ai_on_save, theme::warn());
                        }
                        ui.end_row();
                    }
                });
        });
}

/// What an empty transcript shows: what the panel is for, and requests to start from.
fn empty_state(ui: &mut egui::Ui, t: &crate::i18n::settings::Strings, input: &mut String) -> bool {
    let mut picked = false;
    ui.add_space(72.0);
    ui.vertical_centered(|ui| {
        ui.label(
            RichText::new(icons::WHATS_NEW)
                .size(30.0)
                .color(theme::accent()),
        );
        ui.add_space(6.0);
        ui.label(theme::title(t.ai_empty, 15.0));
        ui.add_space(12.0);
        for example in t.ai_examples {
            let row = egui::Button::new(RichText::new(example).color(theme::text_muted()))
                .min_size(egui::vec2(280.0, 30.0));
            if ui.add(row).clicked() {
                *input = example.to_string();
                picked = true;
            }
        }
    });
    picked
}

fn error_box(ui: &mut egui::Ui, message: &str, detail: Option<&str>) {
    ui.add_space(4.0);
    egui::Frame::new()
        .fill(theme::danger().gamma_multiply(0.12))
        .corner_radius(theme::CARD_RADIUS)
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let response = ui.add(
                egui::Label::new(
                    RichText::new(icons::with(icons::WARNING, message))
                        .small()
                        .color(theme::danger()),
                )
                .wrap(),
            );
            if let Some(detail) = detail {
                let _ = response.on_hover_text(detail);
            }
        });
}

fn user_bubble(ui: &mut egui::Ui, text: &str) {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
        egui::Frame::new()
            .fill(theme::bg_hover())
            .corner_radius(theme::CARD_RADIUS)
            .inner_margin(egui::Margin::symmetric(12, 7))
            .show(ui, |ui| {
                ui.set_max_width((WIDTH - 80.0).max(120.0));
                ui.add(egui::Label::new(RichText::new(text).color(theme::text_user())).wrap());
            });
    });
}

fn transcript_entry(
    ui: &mut egui::Ui,
    t: &crate::i18n::settings::Strings,
    index: usize,
    entry: &mut crate::app::ai_settings::AiSettingsEntry,
    actions: &mut Actions,
) {
    user_bubble(ui, &entry.request);
    ui.add_space(4.0);
    if !entry.note.trim().is_empty() {
        let mut text = RichText::new(&entry.note);
        if entry.undone {
            text = text.color(theme::text_muted()).strikethrough();
        } else {
            text = text.color(theme::text());
        }
        ui.add(egui::Label::new(text).wrap());
    }
    ui.horizontal(|ui| {
        if entry.undone {
            controls::badge(ui, t.ai_undone, theme::text_muted());
        }
        if !entry.diffs.is_empty() {
            let arrow = if entry.expanded {
                icons::EXPANDED
            } else {
                icons::COLLAPSED
            };
            let on_save = entry.diffs.iter().filter(|diff| !diff.visual).count();
            let label = if entry.is_active() {
                (t.ai_changes_active)(entry.diffs.len(), on_save)
            } else {
                (t.ai_active_changes)(entry.diffs.len())
            };
            let toggle = egui::Button::new(
                RichText::new(format!("{arrow} {label}"))
                    .small()
                    .color(theme::text_muted()),
            )
            .frame_when_inactive(false);
            if ui.add(toggle).clicked() {
                entry.expanded = !entry.expanded;
            }
        }
        if let Some(request) = &entry.feature_request {
            let tip = t.ai_open_feature_request;
            if action_button(ui, true, false, icons::EXTERNAL_LINK, tip).clicked() {
                actions.open_url = Some(ai::feature_request_url(request));
            }
        }
    });
    if entry.expanded {
        ui.add_space(4.0);
        diff_card(ui, t, ui.scope_id().with(("ai_diffs", index)), &entry.diffs);
    }
}

/// Draws the Configure with AI panel while open. `modal_open` is read before dialogs draw so
/// Esc handled by a modal never also closes the panel.
pub fn show(app: &mut App, ctx: &egui::Context, modal_open: bool) {
    let Some(state) = app.ai_settings.as_ref() else {
        return;
    };
    let mut provider = state.provider;
    let mut model_id = state.model_id.clone();
    let mut effort = state.effort;

    let picks: Vec<Pick> = app
        .visible_providers()
        .into_iter()
        .filter_map(|id| {
            let p = app.provider(id)?;
            Some(Pick {
                id,
                name: p.display_name(),
                models: p.models(),
                fallback: p.effort_levels(),
                default_model: p.default_model(),
            })
        })
        .collect();
    let provider_names: Vec<(ProviderId, &'static str)> = app
        .providers
        .iter()
        .map(|p| (p.id(), p.display_name()))
        .collect();
    let provider_name = |id: ProviderId| {
        provider_names
            .iter()
            .find(|(pid, _)| *pid == id)
            .map_or("", |(_, name)| *name)
    };
    let disk_error = app.disk_config_error.clone();
    let t = &crate::i18n::t().settings;
    let app_t = &crate::i18n::t().app;
    let chat_t = &crate::i18n::t().chat;

    let area = ctx.content_rect();
    // Above the status bar, whose height is about 24 pt including its bottom margin.
    let default_pos = egui::pos2(area.right() - 16.0, area.bottom() - 40.0);
    let frame = egui::Frame::popup(&ctx.global_style())
        .fill(theme::bg_window())
        .corner_radius(egui::CornerRadius::ZERO)
        .stroke(Stroke::new(1.0, theme::border_strong()))
        .inner_margin(egui::Margin::same(16));
    let mut actions = Actions::default();
    let mut picker_changed = false;
    let input_id = egui::Id::unique("ai_settings_input");
    let panel_id = egui::Id::unique("ai_settings_panel");

    let response = egui::Window::new(t.ai_title)
        .id(panel_id)
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .movable(true)
        .order(egui::Order::Foreground)
        .default_width(WIDTH)
        .min_width(WIDTH)
        .max_width(WIDTH)
        .max_height(MAX_HEIGHT)
        .pivot(egui::Align2::RIGHT_BOTTOM)
        .default_pos(default_pos)
        .frame(frame)
        .show(ctx, |ui| {
            let Some(state) = app.ai_settings.as_mut() else {
                return;
            };
            let running = state.in_flight.is_some();
            let saving = state.saving;
            let has_active = state.has_active_patches();
            let live_preview = state.entries.iter().any(|entry| {
                entry.is_active() && !ai::filter_visual_patch(&entry.patch).is_empty()
            });
            let active_changes: usize = state
                .entries
                .iter()
                .filter(|entry| entry.is_active())
                .map(|entry| entry.diffs.len())
                .sum();

            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(icons::WHATS_NEW)
                        .size(17.0)
                        .color(theme::accent()),
                );
                ui.label(theme::title(t.ai_title, 16.0));
                if live_preview {
                    controls::badge(ui, t.ai_live_preview, theme::ok());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled_ui(!saving, |ui| {
                            controls::window_button(ui, icons::CLOSE, app_t.dialog_close, "")
                        })
                        .inner
                        .clicked()
                    {
                        actions.close = true;
                    }
                });
            });

            ui.add_space(8.0);
            egui::ScrollArea::vertical()
                .id_salt("ai_settings_transcript")
                .max_height(TRANSCRIPT_HEIGHT)
                .min_scrolled_height(TRANSCRIPT_HEIGHT)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if state.entries.is_empty()
                        && !running
                        && state.error.is_none()
                        && disk_error.is_none()
                        && empty_state(ui, t, &mut state.input)
                    {
                        state.focus_input = true;
                    }
                    for (index, entry) in state.entries.iter_mut().enumerate() {
                        transcript_entry(ui, t, index, entry, &mut actions);
                        ui.add_space(12.0);
                    }
                    if let Some(job) = &state.in_flight {
                        user_bubble(ui, &job.request);
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            crate::ui::spinner(ui, 12.0);
                            ui.label(
                                RichText::new(t.ai_working)
                                    .small()
                                    .color(theme::text_muted()),
                            );
                        });
                    }
                    let error = match (disk_error.as_deref(), state.error.as_ref()) {
                        (Some(disk), _) => Some((disk.to_string(), None)),
                        (None, Some(error)) => Some(match error.kind {
                            AiSettingsErrorKind::Plain => (error.detail.clone(), None),
                            AiSettingsErrorKind::Reply => {
                                (t.ai_error_reply.to_string(), Some(error.detail.clone()))
                            }
                            AiSettingsErrorKind::Contrast => {
                                (t.ai_error_contrast.to_string(), Some(error.detail.clone()))
                            }
                        }),
                        _ => None,
                    };
                    if let Some((message, detail)) = &error {
                        error_box(ui, message, detail.as_deref());
                    } else if state.saved_note {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(icons::with(icons::APPROVE, t.ai_saved))
                                .small()
                                .color(theme::ok()),
                        );
                    }
                    if std::mem::take(&mut state.scroll_to_end) {
                        ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                    }
                });

            ui.add_space(6.0);
            let can_ask =
                !saving && !running && disk_error.is_none() && !state.input.trim().is_empty();
            let input_focused = ui.memory(|m| m.has_focus(input_id));
            if input_focused && ui.input_mut(take_plain_enter) && can_ask {
                actions.ask = true;
            }
            controls::message_box(input_focused).show(ui, |ui| {
                let row = ui.text_style_height(&egui::TextStyle::Body);
                let width = ui.available_width();
                let edit_width = width - composer::BUTTON_SIZE - ui.spacing().item_spacing.x;
                let font = egui::TextStyle::Body.resolve(ui.style());
                let rows = ui
                    .painter()
                    .layout(state.input.clone(), font, theme::text(), edit_width)
                    .rows
                    .len()
                    .clamp(1, INPUT_MAX_ROWS);
                let input_height = rows as f32 * row;
                let size = egui::vec2(width, input_height.max(composer::BUTTON_SIZE));
                let layout = egui::Layout::right_to_left(egui::Align::Center);
                ui.allocate_ui_with_layout(size, layout, |ui| {
                    if running {
                        if composer::stop_button(ui, "", t.ai_stop).clicked() {
                            actions.stop = true;
                        }
                    } else if composer::send_button(ui, can_ask)
                        .on_hover_text(t.ai_ask)
                        .clicked()
                    {
                        actions.ask = true;
                    }
                    let resp = ui
                        .allocate_ui_with_layout(
                            egui::vec2(edit_width, input_height),
                            egui::Layout::top_down(egui::Align::LEFT),
                            |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt("ai_settings_input_scroll")
                                    .max_height(input_height)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::TextEdit::multiline(&mut state.input)
                                                .id(input_id)
                                                .frame(egui::Frame::NONE)
                                                .desired_width(edit_width)
                                                .desired_rows(1)
                                                .hint_text(t.ai_input_hint),
                                        )
                                    })
                                    .inner
                            },
                        )
                        .inner;
                    if state.focus_input {
                        resp.request_focus();
                        state.focus_input = false;
                    }
                });
            });

            ui.add_space(8.0);
            let can_change = has_active && !saving;
            let can_save = has_active && !saving && !running && disk_error.is_none();
            ui.horizontal(|ui| {
                let actions_width = 3.0 * (ICON_BUTTON + ui.spacing().item_spacing.x) + 8.0;
                ui.add_enabled_ui(!running && !saving, |ui| {
                    egui::ComboBox::from_id_salt("ai_settings_provider")
                        .selected_text(with_provider_icon(
                            ui.ctx(),
                            provider,
                            provider_name(provider),
                        ))
                        .width(130.0)
                        .truncate()
                        .show_ui(ui, |ui| {
                            for pick in &picks {
                                if ui
                                    .selectable_label(
                                        provider == pick.id,
                                        with_provider_icon(ui.ctx(), pick.id, pick.name),
                                    )
                                    .clicked()
                                    && provider != pick.id
                                {
                                    provider = pick.id;
                                    let (model, level) =
                                        crate::app::dialogs::review::initial_choice(
                                            &pick.models,
                                            &pick.fallback,
                                            pick.default_model.clone(),
                                            None,
                                        );
                                    model_id = model;
                                    effort = level;
                                    picker_changed = true;
                                }
                            }
                        });
                    let current = picks.iter().find(|pick| pick.id == provider);
                    let models = current.map_or(&[][..], |pick| pick.models.as_slice());
                    let fallback = current.map_or(&[][..], |pick| pick.fallback.as_slice());
                    let has_models = !models.is_empty();
                    let show_effort = effort_choices(models, &model_id, fallback)
                        .iter()
                        .any(|level| *level != Effort::Default);
                    if has_models {
                        let spacing = ui.spacing().item_spacing.x;
                        let effort_width = 110.0;
                        let reserved = if show_effort {
                            effort_width + spacing
                        } else {
                            0.0
                        };
                        let model_width =
                            (ui.available_width() - reserved - actions_width).clamp(60.0, 180.0);
                        let options: Vec<crate::ui::search_select::SearchOption<'_>> = models
                            .iter()
                            .map(|m| crate::ui::search_select::SearchOption {
                                id: &m.id,
                                label: &m.label,
                                tooltip: None,
                            })
                            .collect();
                        let changed = crate::ui::search_select::SearchSelect {
                            id: ui.make_persistent_id("ai_settings_model"),
                            placeholder: "",
                            search_hint: chat_t.model_search_hint,
                            empty_text: chat_t.model_search_empty,
                            hover_text: Some(t.ai_model_hint),
                            width: model_width,
                            max_width: None,
                            popup_width: 260.0,
                            allow_custom: false,
                            monospace: false,
                            icon: None,
                        }
                        .show_options(ui, &options, &mut model_id, |_| false);
                        if changed {
                            if !effort_choices(models, &model_id, fallback).contains(&effort) {
                                effort = Effort::Default;
                            }
                            picker_changed = true;
                        }
                    }
                    let efforts = effort_choices(models, &model_id, fallback);
                    if efforts.iter().any(|level| *level != Effort::Default) {
                        egui::ComboBox::from_id_salt("ai_settings_effort")
                            .selected_text(effort_label(effort))
                            .width(110.0)
                            .truncate()
                            .show_ui(ui, |ui| {
                                for level in &efforts {
                                    if ui
                                        .selectable_label(effort == *level, effort_label(*level))
                                        .clicked()
                                        && effort != *level
                                    {
                                        effort = *level;
                                        picker_changed = true;
                                    }
                                }
                            });
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let save_tip = if has_active {
                        (t.ai_save_changes)(active_changes)
                    } else {
                        t.ai_save.to_string()
                    };
                    if action_button(ui, can_save, true, icons::APPROVE, &save_tip).clicked() {
                        actions.save = true;
                    }
                    if action_button(ui, can_change, false, icons::TRASH, t.ai_revert).clicked() {
                        actions.revert = true;
                    }
                    if action_button(ui, can_change, false, icons::REWIND, t.ai_undo).clicked() {
                        actions.undo = true;
                    }
                });
            });
        });

    if picker_changed {
        let changed = if let Some(state) = app.ai_settings.as_mut() {
            let changed =
                state.provider != provider || state.model_id != model_id || state.effort != effort;
            state.provider = provider;
            state.model_id = model_id;
            state.effort = effort;
            changed
        } else {
            false
        };
        if changed {
            app.remember_ai_settings_choice();
        }
    }

    if let Some(rect) = response.as_ref().map(|r| r.response.rect) {
        let (clicked_inside, clicked_outside) = ctx.input(|i| {
            let clicked = i.pointer.any_click();
            let inside = i
                .pointer
                .interact_pos()
                .is_some_and(|pos| rect.contains(pos));
            (clicked && inside, clicked && !inside)
        });
        if let Some(state) = app.ai_settings.as_mut() {
            if clicked_inside {
                state.focus_panel = true;
            }
            if clicked_outside {
                state.focus_panel = false;
            }
        }
    }
    let popup_open = egui::Popup::is_any_open(ctx);
    let input_focused = ctx.memory(|m| m.has_focus(input_id));
    let panel_focused = input_focused
        || app
            .ai_settings
            .as_ref()
            .is_some_and(|state| state.focus_panel);
    if panel_focused
        && !popup_open
        && !modal_open
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        let running = app
            .ai_settings
            .as_ref()
            .is_some_and(|state| state.in_flight.is_some());
        let saving = app.ai_settings.as_ref().is_some_and(|state| state.saving);
        if running {
            app.stop_ai_settings();
        } else if !saving {
            app.close_ai_settings();
        }
        return;
    }

    if actions.close {
        app.close_ai_settings();
        return;
    }
    if actions.stop {
        app.stop_ai_settings();
    }
    if actions.undo {
        app.undo_ai_settings();
    }
    if actions.revert {
        app.revert_ai_settings();
    }
    if actions.save {
        app.save_ai_settings();
    }
    if actions.ask {
        let request = app
            .ai_settings
            .as_ref()
            .map(|state| state.input.clone())
            .unwrap_or_default();
        app.start_ai_settings_request(request);
    }
    if let Some(url) = actions.open_url {
        ctx.open_url(egui::OpenUrl::new_tab(url));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::app::ai_settings::{AiSettingsEntry, AiSettingsState};

    fn texts(out: &egui::FullOutput) -> Vec<String> {
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.text().to_string()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out_texts = Vec::new();
        out.shapes
            .iter()
            .for_each(|c| walk(&c.shape, &mut out_texts));
        out_texts
    }

    #[test]
    fn panel_renders_transcript_diffs_feature_request_and_errors() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("xade-ai-panel-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        let mut state = AiSettingsState::new(ProviderId::Claude, "opus".into(), Effort::Default);
        let reply = ai::parse_reply(
            r##"{"changes":{"theme":{"bg_app":"#123456"},"font_size":16},"note":"Blue and bigger.","feature_request":{"title":"Add X","body":"Please add X."}}"##,
        )
        .unwrap();
        let before = crate::settings::config::Config::default();
        let after = crate::settings::config::Config::parse(
            r##"{"theme":{"bg_app":"#123456"},"font_size":16}"##,
        )
        .unwrap();
        let diffs = ai::diff_configs(&before, &after);
        let mut entry = AiSettingsEntry::new("make it blue".into(), &reply, diffs);
        entry.expanded = true;
        state.entries.push(entry);
        state.input = "another request".into();
        state.error = Some(crate::app::ai_settings::AiSettingsError::plain(
            "bad answer",
        ));
        app.ai_settings = Some(state);

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let mut shown = Vec::new();
        for _ in 0..2 {
            let mut out = ctx.run_ui(input.clone(), |ui| {
                let ctx = ui.ctx().clone();
                show(&mut app, &ctx, false);
            });
            out.textures_delta.clear();
            shown = texts(&out);
        }
        let all = shown.join("|");
        for needle in [
            "Configure with AI",
            "Live preview",
            "make it blue",
            "Blue and bigger.",
            "2 changes",
            "theme.bg_app",
            "font_size",
            "bad answer",
        ] {
            assert!(all.contains(needle), "{needle} missing in {all}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mixed_and_saved_entries_label_changes_and_save_only_rows() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("xade-ai-panel-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        let reply = ai::parse_reply(
            r#"{"changes":{"font_size":15,"restore_windows":false},"note":"Mixed."}"#,
        )
        .unwrap();
        let before = crate::settings::config::Config::default();
        let after =
            crate::settings::config::Config::parse(r#"{"font_size":15,"restore_windows":false}"#)
                .unwrap();
        let mut entry =
            AiSettingsEntry::new("mix them".into(), &reply, ai::diff_configs(&before, &after));
        entry.expanded = true;
        let mut state = AiSettingsState::new(ProviderId::Claude, "opus".into(), Effort::Default);
        state.entries.push(entry);
        app.ai_settings = Some(state);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let mut shown = Vec::new();
        for _ in 0..2 {
            let mut out = ctx.run_ui(input.clone(), |ui| {
                let ctx = ui.ctx().clone();
                show(&mut app, &ctx, false);
            });
            out.textures_delta.clear();
            shown = texts(&out);
        }
        let all = shown.join("|");
        assert!(all.contains("2 changes · 1 on Save"), "{all}");
        assert!(all.contains("on Save"), "{all}");

        let state = app.ai_settings.as_mut().unwrap();
        state.entries[0].undone = true;
        for _ in 0..2 {
            let mut out = ctx.run_ui(input.clone(), |ui| {
                let ctx = ui.ctx().clone();
                show(&mut app, &ctx, false);
            });
            out.textures_delta.clear();
            shown = texts(&out);
        }
        let all = shown.join("|");
        assert!(all.contains("2 changes"), "{all}");
        assert!(!all.contains("· 1 on Save"), "{all}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn running_request_shows_its_bubble_and_modal_esc_does_not_close_the_panel() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("xade-ai-panel-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        let handle = rt.spawn(async {});
        let mut state = AiSettingsState::new(ProviderId::Claude, "opus".into(), Effort::Default);
        state.focus_panel = true;
        state.in_flight = Some(crate::app::ai_settings::AiSettingsJob {
            epoch: 1,
            request: "pending request".into(),
            retried: false,
            abort: handle.abort_handle(),
        });
        app.ai_settings = Some(state);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0));
        let esc = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let mut shown = Vec::new();
        for _ in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let ctx = ui.ctx().clone();
                show(&mut app, &ctx, false);
            });
            out.textures_delta.clear();
            shown = texts(&out);
        }
        let all = shown.join("|");
        assert!(all.contains("pending request"), "{all}");
        assert!(all.contains("Asking the model…"), "{all}");

        let input = egui::RawInput {
            screen_rect: Some(screen),
            events: vec![esc],
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            let ctx = ui.ctx().clone();
            show(&mut app, &ctx, true);
        });
        out.textures_delta.clear();
        assert!(app.ai_settings.is_some(), "modal Esc is left to the modal");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
