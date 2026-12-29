//! The composer's one control for what answers: a button with the agent, model and thinking level
//! that opens a searchable model list over a thinking slider.

use egui::{
    pos2, vec2, CornerRadius, Frame, Id, Margin, Order, Rect, RichText, Role, Sense, Stroke,
    TextEdit, TextStyle, WidgetInfo,
};
use xade_core::{Effort, ModelOption, ProviderId};

use super::controls::effort_label;
use crate::chat::conversation;
use crate::settings::theme;
use crate::ui::icons;
use crate::ui::search_select::{
    filter_option_indices, option_row, paint_trigger, popup_pos, take_list_keys, ListKey,
    SearchOption, MAX_LIST_H,
};

/// Side of the CLI mark inside the button.
const MARK: f32 = 16.0;
/// Longest model name the button shows whole; the level after it is never cut.
const MAX_MODEL_W: f32 = 180.0;
/// Room left and right of the button's content, and between its parts.
const PAD: f32 = 8.0;
const CARET_W: f32 = 14.0;
/// Popup width limits: it fits its longest model between them.
const MIN_POPUP_W: f32 = 260.0;
const MAX_POPUP_W: f32 = 340.0;
/// Room for the level's name beside the slider, so the slider does not move with it.
const LEVEL_W: f32 = 64.0;

/// What the user picked this frame.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Pick {
    Model(String),
    Effort(Effort),
    /// "Manage local models" was clicked.
    ManageLocal,
}

pub(super) struct ModelPicker<'a> {
    pub id: Id,
    pub provider: ProviderId,
    pub provider_name: &'a str,
    pub models: &'a [ModelOption],
    pub model_id: &'a str,
    pub effort: Effort,
    /// Levels the current model takes, `Default` first.
    pub efforts: &'a [Effort],
    /// Only the thinking level can change (a team member keeps its model).
    pub model_locked: bool,
}

#[derive(Clone, Default)]
struct State {
    open: bool,
    just_opened: bool,
    query: String,
    highlight: usize,
    last_h: f32,
    /// Slider stop under the pointer during a drag: only its release is a pick, since every
    /// change restarts an idle session's process.
    dragging: Option<usize>,
}

/// The button's text after the model: the level, unless it is the model's own default.
fn level_suffix(effort: Effort) -> String {
    match effort {
        Effort::Default => String::new(),
        e => format!(" \u{b7} {}", effort_label(e)),
    }
}

/// Hover text for a model row; `None` when the provider gives no description, so egui does not
/// paint an empty tooltip box.
fn model_tooltip(m: &ModelOption) -> Option<&str> {
    let tip = m.description.trim();
    (!tip.is_empty()).then_some(tip)
}

impl ModelPicker<'_> {
    pub(super) fn show(self, ui: &mut egui::Ui) -> Option<Pick> {
        let state_id = self.id.with("state");
        let mut state: State = ui.data_mut(|d| d.get_temp(state_id)).unwrap_or_default();
        let trigger = self.trigger(ui, state.open);
        if trigger.clicked() {
            let current = self.models.iter().position(|m| m.id == self.model_id);
            state = State {
                open: !state.open,
                just_opened: !state.open,
                // Enter right after opening must not change the model.
                highlight: current.unwrap_or(0),
                last_h: state.last_h,
                ..State::default()
            };
        }
        let pick = if state.open && self.has_choice() {
            self.popup(ui, trigger.rect, &mut state)
        } else {
            None
        };
        ui.data_mut(|d| d.insert_temp(state_id, state));
        pick
    }

    /// Whether the popup holds any choice: a locked model may have no thinking levels either.
    fn has_choice(&self) -> bool {
        !self.model_locked || self.efforts.len() > 1
    }

    fn trigger(&self, ui: &mut egui::Ui, open: bool) -> egui::Response {
        let t = &crate::i18n::t().chat;
        let model = self
            .models
            .iter()
            .find(|m| m.id == self.model_id)
            .map_or(self.model_id, |m| m.label.as_str());
        let level = level_suffix(self.effort);
        let label = format!("{model}{level}");
        let font = TextStyle::Button.resolve(ui.style());
        let mut job =
            egui::text::LayoutJob::simple_singleline(model.into(), font.clone(), theme::text());
        job.wrap = egui::text::TextWrapping::truncate_at_width(MAX_MODEL_W);
        let model = ui.painter().layout_job(job);
        let level = ui.painter().layout_no_wrap(level, font, theme::text());
        let text_w = model.size().x + level.size().x;
        let mark = conversation::cli_symbol(ui.ctx(), self.provider);
        let mark_w = mark.as_ref().map_or(0.0, |_| MARK + PAD - 2.0);
        let (caret_w, sense) = if self.has_choice() {
            (CARET_W + PAD - 2.0, Sense::click())
        } else {
            (0.0, Sense::hover())
        };
        let size = vec2(
            (PAD + mark_w + text_w + PAD + caret_w).ceil(),
            ui.spacing().interact_size.y,
        );
        let (rect, resp) = ui.allocate_exact_size(size, sense);
        resp.widget_info(|| WidgetInfo::labeled(Role::ComboBox, ui.is_enabled(), &label));
        if ui.is_rect_visible(rect) {
            let hot = open || (self.has_choice() && (resp.hovered() || resp.has_focus()));
            paint_trigger(ui, rect, hot);
            if let Some(tex) = &mark {
                let at = pos2(rect.left() + PAD + MARK / 2.0, rect.center().y);
                egui::Image::new(tex).paint_at(ui, Rect::from_center_size(at, vec2(MARK, MARK)));
            }
            let text_at = pos2(
                rect.left() + PAD + mark_w,
                rect.center().y - model.size().y / 2.0,
            );
            let level_at = text_at + vec2(model.size().x, 0.0);
            ui.painter().galley(text_at, model, theme::text());
            ui.painter().galley(level_at, level, theme::text());
            if self.has_choice() {
                ui.painter().text(
                    pos2(rect.right() - PAD, rect.center().y),
                    egui::Align2::RIGHT_CENTER,
                    icons::EXPANDED,
                    TextStyle::Button.resolve(ui.style()),
                    theme::text_muted(),
                );
            }
        }
        if open {
            return resp;
        }
        resp.on_hover_text(format!("{}: {}", self.provider_name, t.model_picker_tip))
    }

    fn popup(&self, ui: &mut egui::Ui, trigger: Rect, state: &mut State) -> Option<Pick> {
        let font = TextStyle::Button.resolve(ui.style());
        let longest = self
            .models
            .iter()
            .map(|m| {
                ui.painter()
                    .layout_no_wrap(m.label.clone(), font.clone(), theme::text())
                    .size()
                    .x
            })
            .fold(0.0, f32::max);
        let width = (longest + 38.0).ceil().clamp(MIN_POPUP_W, MAX_POPUP_W);
        let screen = ui.ctx().content_rect();
        let mut pick = None;
        let area = egui::Area::new(self.id.with("popup"))
            .order(Order::Foreground)
            .fixed_pos(popup_pos(trigger, vec2(width, state.last_h), screen))
            .constrain(true)
            // Its height is unknown on the first frame, so it cannot be placed yet.
            .show(ui.ctx(), |ui| {
                if state.last_h == 0.0 {
                    ui.set_invisible();
                }
                Frame::new()
                    .fill(theme::bg_raised())
                    .stroke(Stroke::new(1.0, theme::border_strong()))
                    .corner_radius(CornerRadius::ZERO)
                    .inner_margin(Margin::same(6))
                    .show(ui, |ui| {
                        ui.set_width(width - 12.0);
                        if self.model_locked {
                            if take_list_keys(ui, 0, &mut state.highlight) == Some(ListKey::Close) {
                                state.open = false;
                            }
                        } else {
                            pick = self.model_list(ui, state);
                        }
                        if let Some(effort) = self.effort_slider(ui, state) {
                            pick = Some(Pick::Effort(effort));
                        }
                    });
            });
        let rect = area.response.rect;
        if state.last_h != rect.height() {
            state.last_h = rect.height();
            ui.ctx().request_repaint();
        }
        let pressed_outside = ui.input(|i| {
            i.pointer.any_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| !trigger.contains(p) && !rect.contains(p))
        });
        if pressed_outside {
            state.open = false;
        }
        pick
    }

    /// The search field and the models. A click keeps the popup open, so the thinking level can
    /// follow; Enter picks and closes.
    fn model_list(&self, ui: &mut egui::Ui, state: &mut State) -> Option<Pick> {
        let t = &crate::i18n::t().chat;
        let edit = ui.add(
            TextEdit::singleline(&mut state.query)
                .id(self.id.with("query"))
                .hint_text(t.model_search_hint)
                .desired_width(f32::INFINITY),
        );
        if std::mem::take(&mut state.just_opened) {
            edit.request_focus();
        }
        if edit.changed() {
            state.highlight = 0;
        }
        let options: Vec<SearchOption<'_>> = self
            .models
            .iter()
            .map(|m| SearchOption {
                id: &m.id,
                label: &m.label,
                tooltip: model_tooltip(m),
            })
            .collect();
        let shown = filter_option_indices(&options, &state.query);
        state.highlight = state.highlight.min(shown.len().saturating_sub(1));
        let mut chosen = None;
        match take_list_keys(ui, shown.len(), &mut state.highlight) {
            Some(ListKey::Close) => state.open = false,
            Some(ListKey::Accept) => {
                if let Some(&i) = shown.get(state.highlight) {
                    chosen = Some(options[i].id);
                    state.open = false;
                }
            }
            None => {}
        }
        ui.add_space(4.0);
        if shown.is_empty() {
            ui.label(
                RichText::new(t.model_search_empty)
                    .small()
                    .color(theme::text_muted()),
            );
        }
        egui::ScrollArea::vertical()
            .id_salt(self.id.with("scroll"))
            .max_height(MAX_LIST_H)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                for (pos, &i) in shown.iter().enumerate() {
                    let o = options[i];
                    let current = o.id == self.model_id;
                    let highlighted = pos == state.highlight;
                    if option_row(ui, o.label, o.tooltip, current, highlighted, false) {
                        state.highlight = pos;
                        chosen = Some(o.id);
                    }
                }
            });
        if self.provider == ProviderId::Local {
            ui.separator();
            if ui
                .selectable_label(false, t.composer_manage_local)
                .clicked()
            {
                state.open = false;
                return Some(Pick::ManageLocal);
            }
        }
        chosen
            .filter(|id| *id != self.model_id)
            .map(|id| Pick::Model(id.to_string()))
    }

    /// The thinking level as a slider with one stop per level; nothing when there is no choice.
    fn effort_slider(&self, ui: &mut egui::Ui, state: &mut State) -> Option<Effort> {
        if self.efforts.len() < 2 {
            state.dragging = None;
            return None;
        }
        if !self.model_locked {
            ui.separator();
        }
        let last = self.efforts.len() - 1;
        let current = self
            .efforts
            .iter()
            .position(|e| *e == self.effort)
            .unwrap_or(0);
        let mut stop = state.dragging.unwrap_or(current).min(last);
        ui.horizontal(|ui| {
            let height = ui.spacing().interact_size.y;
            let (name_rect, name) = ui.allocate_exact_size(vec2(LEVEL_W, height), Sense::hover());
            ui.spacing_mut().slider_width = ui.available_width();
            // The app's sliders have an accent rail; here only the part up to the level is.
            ui.visuals_mut().widgets.inactive.bg_fill = theme::border();
            let slider = ui
                .add(egui::Slider::new(&mut stop, 0..=last).show_value(false))
                .labelled_by(name.id);
            self.stops(ui, slider.rect, stop, last);
            let level = effort_label(self.efforts[stop]);
            name.widget_info(|| {
                let tip = crate::i18n::t().chat.composer_thinking_tip;
                WidgetInfo::labeled(Role::Label, true, format!("{tip}: {level}"))
            });
            ui.painter().text(
                pos2(name_rect.left() + 6.0, name_rect.center().y),
                egui::Align2::LEFT_CENTER,
                level,
                TextStyle::Button.resolve(ui.style()),
                theme::text(),
            );
            state.dragging = slider.dragged().then_some(stop);
            let done = slider.drag_stopped() || (slider.changed() && !slider.dragged());
            (done && stop != current).then(|| self.efforts[stop])
        })
        .inner
    }

    /// Fills the slider's rail up to its handle and puts a dot at every other level.
    fn stops(&self, ui: &egui::Ui, slider: Rect, at: usize, last: usize) {
        // egui keeps the handle this far from the rail's ends, and draws it 3/4 as wide.
        let inset = slider.height() / 2.5;
        let (left, right) = (slider.left() + inset, slider.right() - inset);
        let x = |i: usize| egui::lerp(left..=right, i as f32 / last as f32);
        let y = slider.center().y;
        let half = ui.spacing().slider_rail_height / 2.0;
        let filled = Rect::from_min_max(
            pos2(slider.left(), y - half),
            pos2(x(at) - inset * 0.75, y + half),
        );
        if at > 0 {
            ui.painter().rect_filled(filled, half, theme::accent());
        }
        for i in (0..=last).filter(|i| *i != at) {
            let color = if i < at {
                theme::bg_raised()
            } else {
                theme::text_muted()
            };
            ui.painter().circle_filled(pos2(x(i), y), 1.5, color);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable as _;
    use egui_kittest::Harness;

    struct Demo {
        model: String,
        effort: Effort,
        locked: bool,
        picks: Vec<Pick>,
    }

    fn model(id: &str, label: &str, effort_levels: Vec<Effort>) -> ModelOption {
        ModelOption {
            id: id.into(),
            label: label.into(),
            description: String::new(),
            effort_levels,
        }
    }

    fn harness(locked: bool) -> Harness<'static, Demo> {
        harness_on("opus", locked)
    }

    fn harness_on(current: &str, locked: bool) -> Harness<'static, Demo> {
        let models = [
            model("opus", "Opus 5.6", vec![Effort::Low, Effort::High]),
            model("haiku", "Haiku 5.5", vec![]),
        ];
        let demo = Demo {
            model: current.into(),
            effort: Effort::Default,
            locked,
            picks: Vec::new(),
        };
        let mut h = Harness::builder()
            .with_size(vec2(500.0, 500.0))
            .build_ui_state(
                move |ui, d: &mut Demo| {
                    crate::settings::theme::apply(ui.ctx());
                    let efforts = super::super::controls::effort_choices(&models, &d.model, &[]);
                    ui.add_space(400.0);
                    let pick = ModelPicker {
                        id: Id::unique("picker"),
                        provider: ProviderId::Claude,
                        provider_name: "Claude",
                        models: &models,
                        model_id: &d.model,
                        effort: d.effort,
                        efforts: &efforts,
                        model_locked: d.locked,
                    }
                    .show(ui);
                    match &pick {
                        Some(Pick::Model(m)) => d.model.clone_from(m),
                        Some(Pick::Effort(e)) => d.effort = *e,
                        _ => {}
                    }
                    d.picks.extend(pick);
                },
                demo,
            );
        h.run();
        h
    }

    fn open(h: &mut Harness<'static, Demo>) {
        h.get_by_role(Role::ComboBox).click();
        h.run();
    }

    #[test]
    fn the_button_names_the_level_unless_it_is_the_default() {
        assert_eq!(level_suffix(Effort::Default), "");
        assert_eq!(level_suffix(Effort::Medium), " \u{b7} Medium");
    }

    #[test]
    fn a_click_picks_a_model_and_keeps_the_popup_open() {
        let mut h = harness(false);
        open(&mut h);
        h.get_by_role_and_label(Role::Button, "Haiku 5.5").click();
        h.run();
        assert_eq!(h.state().picks, [Pick::Model("haiku".into())]);
        assert!(h
            .query_by_role_and_label(Role::Button, "Opus 5.6")
            .is_some());
        assert!(
            h.query_by_role(Role::Slider).is_none(),
            "Haiku has no levels"
        );
    }

    #[test]
    fn typing_filters_and_enter_picks_and_closes() {
        let mut h = harness(false);
        open(&mut h);
        // The search field has the focus as soon as the popup opens.
        h.event(egui::Event::Text("hai".into()));
        h.run();
        assert!(h
            .query_by_role_and_label(Role::Button, "Opus 5.6")
            .is_none());
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(h.state().picks, [Pick::Model("haiku".into())]);
        assert!(h.query_by_role(Role::TextInput).is_none());
    }

    #[test]
    fn enter_right_after_opening_keeps_the_model() {
        let mut h = harness_on("haiku", false);
        open(&mut h);
        h.key_press(egui::Key::Enter);
        h.run();
        assert!(h.state().picks.is_empty());
        assert!(h.query_by_role(Role::TextInput).is_none());
    }

    #[test]
    fn a_click_on_the_rail_picks_that_level() {
        let mut h = harness(false);
        open(&mut h);
        h.get_by_role(Role::Slider).click();
        h.run();
        assert_eq!(h.state().picks, [Pick::Effort(Effort::Low)]);
    }

    #[test]
    fn a_locked_model_without_levels_opens_nothing() {
        let mut h = harness_on("haiku", true);
        open(&mut h);
        let popup = Id::unique("picker").with("popup");
        assert!(h.ctx.memory(|m| m.area_rect(popup)).is_none());
    }

    #[test]
    fn the_slider_steps_through_the_models_levels() {
        let mut h = harness(false);
        open(&mut h);
        h.get_by_role(Role::Slider).focus();
        h.run();
        h.key_press(egui::Key::ArrowRight);
        h.run();
        h.key_press(egui::Key::ArrowRight);
        h.run();
        assert_eq!(
            h.state().picks,
            [Pick::Effort(Effort::Low), Pick::Effort(Effort::High)]
        );
    }

    #[test]
    fn a_drag_picks_once_when_released() {
        let mut h = harness(false);
        open(&mut h);
        let rail = h.get_by_role(Role::Slider).rect();
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let at = |x: f32| pos2(egui::lerp(rail.x_range(), x), rail.center().y);
        h.event(egui::Event::PointerMoved(at(0.05)));
        h.event(button(at(0.05), true));
        h.run();
        for x in [0.5, 0.95] {
            h.event(egui::Event::PointerMoved(at(x)));
            h.run();
        }
        assert!(h.state().picks.is_empty(), "still dragging");
        h.event(button(at(0.95), false));
        h.run();
        assert_eq!(h.state().picks, [Pick::Effort(Effort::High)]);
    }

    #[test]
    fn a_locked_model_offers_only_the_level() {
        let mut h = harness(true);
        open(&mut h);
        assert!(h.query_by_role(Role::TextInput).is_none());
        assert!(h
            .query_by_role_and_label(Role::Button, "Haiku 5.5")
            .is_none());
        assert!(h.query_by_role(Role::Slider).is_some());
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(h.query_by_role(Role::Slider).is_none());
    }

    #[test]
    fn model_tooltip_omits_blank_descriptions() {
        let described = |description: &str| ModelOption {
            description: description.into(),
            ..model("m", "M", vec![])
        };
        assert_eq!(model_tooltip(&described("")), None);
        assert_eq!(model_tooltip(&described("   ")), None);
        assert_eq!(model_tooltip(&described("Fast model")), Some("Fast model"));
    }
}
