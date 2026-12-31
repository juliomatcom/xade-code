//! The one control for what answers: a button with the agent, model and thinking level that opens
//! the providers, their searchable models and a thinking slider.

use egui::{
    pos2, vec2, Align, Align2, CornerRadius, Frame, Id, Layout, Margin, Order, Rect, RichText,
    Role, Sense, Stroke, TextEdit, TextStyle, WidgetInfo,
};
use xade_core::{Effort, ModelOption, ProviderId};

use super::controls::effort_label;
use crate::chat::{conversation, vessel};
use crate::settings::theme;
use crate::ui::icons;
use crate::ui::search_select::{
    filter_option_indices, paint_trigger, popup_pos, take_list_keys, ListKey, SearchOption,
    MAX_LIST_H,
};

/// Side of the CLI mark inside the button.
const MARK: f32 = 16.0;
/// Longest model name the button shows whole; the level after it is never cut.
const MAX_MODEL_W: f32 = 180.0;
/// Room left and right of the button's content, and between its parts.
const PAD: f32 = 8.0;
const CARET_W: f32 = 18.0;
/// Gap between the model's name and its level in the button.
const LEVEL_GAP: f32 = 6.0;
/// Popup width limits: it fits its longest model between them.
const MIN_POPUP_W: f32 = 260.0;
const MAX_POPUP_W: f32 = 340.0;
/// Height of a model's row, of the search field over them and of the thinking level under them.
const ROW_H: f32 = 32.0;
const SEARCH_H: f32 = 38.0;
const LEVEL_H: f32 = 44.0;
/// Room around the rail, the list and what they hold.
const INSET: f32 = 6.0;
/// The slider's rail and handle.
const LEVEL_RAIL_H: f32 = 14.0;
/// The slot of the crystal tube that is the rail while 3D animations are on.
const LEVEL_TUBE_H: f32 = 20.0;
const HANDLE_H: f32 = 24.0;
/// Side of a provider's button in the rail, and of the mark inside it.
const RAIL_BUTTON: f32 = 32.0;
const RAIL_MARK: f32 = 18.0;
/// Gap between the rail's buttons.
const RAIL_GAP: f32 = 2.0;
/// Tallest list beside the rail. Its height is the same for every provider, so the rail stays
/// under the pointer.
const MAX_RAIL_LIST_H: f32 = 7.0 * ROW_H;

/// What the user picked this frame.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Pick {
    Model(String),
    Effort(Effort),
    /// A model of another provider: the session goes on there.
    Switch {
        provider: ProviderId,
        model_id: String,
    },
    /// "Manage local models" was clicked.
    ManageLocal,
}

/// A provider in the popup's rail.
#[derive(Clone)]
pub(crate) struct Choice {
    pub provider: ProviderId,
    pub name: &'static str,
    pub models: Vec<ModelOption>,
}

pub(crate) struct ModelPicker<'a> {
    pub id: Id,
    pub provider: ProviderId,
    pub provider_name: &'static str,
    pub models: &'a [ModelOption],
    pub model_id: &'a str,
    pub effort: Effort,
    /// Levels the current model takes, `Default` first.
    pub efforts: &'a [Effort],
    /// Only the thinking level can change (a team member keeps its model).
    pub model_locked: bool,
    /// The available providers; asked only while the popup is open.
    pub choices: &'a dyn Fn() -> Vec<Choice>,
    /// Why the session cannot move to another provider now.
    pub switch_blocked: Option<&'static str>,
    /// The session is moving to `provider`, or is busy with it: nothing can be picked until then.
    pub switching: bool,
    /// Hover text of the button, after the provider's name.
    pub tip: &'static str,
}

#[derive(Clone, Default)]
struct State {
    open: bool,
    /// Give the search field the focus.
    focus_search: bool,
    query: String,
    /// The provider whose models are listed; `None` is the session's own.
    viewed: Option<ProviderId>,
    highlight: usize,
    last_h: f32,
    /// Slider stop under the pointer during a drag: only its release is a pick, since every
    /// change restarts an idle session's process.
    dragging: Option<usize>,
}

/// Hover text for a model row; `None` when the provider gives no description, so egui does not
/// paint an empty tooltip box.
fn model_tooltip(m: &ModelOption) -> Option<&str> {
    let tip = m.description.trim();
    (!tip.is_empty()).then_some(tip)
}

impl ModelPicker<'_> {
    pub(crate) fn show(self, ui: &mut egui::Ui) -> Option<Pick> {
        let state_id = self.id.with("state");
        let mut state: State = ui.data_mut(|d| d.get_temp(state_id)).unwrap_or_default();
        let trigger = self.trigger(ui, state.open);
        if trigger.clicked() {
            let current = self.models.iter().position(|m| m.id == self.model_id);
            state = State {
                open: !state.open,
                focus_search: !state.open,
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

    /// The thinking level the button names beside the model; `None` when the model has none.
    fn level(&self) -> Option<&'static str> {
        let known = self.efforts.len() > 1 || self.effort != Effort::Default;
        known.then(|| effort_label(self.effort))
    }

    fn trigger(&self, ui: &mut egui::Ui, open: bool) -> egui::Response {
        let model = self
            .models
            .iter()
            .find(|m| m.id == self.model_id)
            .map_or(self.model_id, |m| m.label.as_str());
        let level = self.level();
        let label = match level {
            Some(level) => format!("{model} \u{b7} {level}"),
            None => model.to_string(),
        };
        let font = TextStyle::Button.resolve(ui.style());
        let mut job =
            egui::text::LayoutJob::simple_singleline(model.into(), font.clone(), theme::text());
        job.wrap = egui::text::TextWrapping::truncate_at_width(MAX_MODEL_W);
        let model = ui.painter().layout_job(job);
        let level = level.map(|level| {
            let text = level.to_string();
            ui.painter().layout_no_wrap(text, font, theme::text_muted())
        });
        let text_w = model.size().x + level.as_ref().map_or(0.0, |l| LEVEL_GAP + l.size().x);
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
            let level_at = text_at + vec2(model.size().x + LEVEL_GAP, 0.0);
            ui.painter().galley(text_at, model, theme::text());
            if let Some(level) = level {
                ui.painter().galley(level_at, level, theme::text_muted());
            }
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
        resp.on_hover_text(format!("{}: {}", self.provider_name, self.tip))
    }

    /// The rail's providers: the session's own is always one, and the only one while its model is
    /// locked.
    fn choices(&self) -> Vec<Choice> {
        let mut all = if self.model_locked {
            Vec::new()
        } else {
            (self.choices)()
        };
        if !all.iter().any(|c| c.provider == self.provider) {
            let own = Choice {
                provider: self.provider,
                name: self.provider_name,
                models: self.models.to_vec(),
            };
            all.insert(0, own);
        }
        all
    }

    fn popup(&self, ui: &mut egui::Ui, trigger: Rect, state: &mut State) -> Option<Pick> {
        let choices = self.choices();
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
        let width = if choices.len() > 1 {
            MAX_POPUP_W + RAIL_BUTTON + 2.0 * INSET
        } else {
            (longest + 60.0).ceil().clamp(MIN_POPUP_W, MAX_POPUP_W)
        };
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
                    .show(ui, |ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                        if self.switching {
                            ui.disable();
                        }
                        if self.model_locked {
                            if take_list_keys(ui, 0, &mut state.highlight) == Some(ListKey::Close) {
                                state.open = false;
                            }
                        } else {
                            pick = self.model_list(ui, &choices, state);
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
        pick.filter(|_| !self.switching)
    }

    /// The search field over the rail and the models. A search looks in every provider the
    /// session can use. A click keeps the popup open, so the thinking level can follow; Enter
    /// picks and closes.
    fn model_list(&self, ui: &mut egui::Ui, choices: &[Choice], state: &mut State) -> Option<Pick> {
        let t = &crate::i18n::t().chat;
        let edit = Frame::new()
            .inner_margin(Margin::symmetric(12, 0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.set_height(SEARCH_H);
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.label(RichText::new(icons::SEARCH).color(theme::text_muted()));
                    ui.add(
                        TextEdit::singleline(&mut state.query)
                            .id(self.id.with("query"))
                            .hint_text(t.model_search_hint)
                            .frame(Frame::NONE)
                            .desired_width(f32::INFINITY),
                    )
                })
                .inner
            })
            .inner;
        rule(ui);
        if std::mem::take(&mut state.focus_search) {
            edit.request_focus();
        }
        if edit.changed() {
            state.highlight = 0;
        }
        let rail = choices.len() > 1;
        let searching = !state.query.trim().is_empty();
        let viewed = self.viewed(state);
        let listed: Vec<(&Choice, &ModelOption)> = choices
            .iter()
            .filter(|c| match searching {
                true => c.provider == self.provider || self.switch_blocked.is_none(),
                false => c.provider == viewed,
            })
            .flat_map(|c| c.models.iter().map(move |m| (c, m)))
            .collect();
        let options: Vec<SearchOption<'_>> = listed
            .iter()
            .map(|(_, m)| SearchOption {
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
                    chosen = Some(listed[i]);
                    state.open = false;
                }
            }
            None => {}
        }
        let manage = viewed == ProviderId::Local;
        let list = egui::ScrollArea::vertical().id_salt(self.id.with(("scroll", viewed)));
        let list = if rail {
            let rail_h = choices.len() as f32 * (RAIL_BUTTON + RAIL_GAP) - RAIL_GAP;
            let most = choices.iter().map(|c| c.models.len()).max().unwrap_or(0);
            let height = (most as f32 * ROW_H).min(MAX_RAIL_LIST_H).max(rail_h);
            let footer = if manage { ROW_H + 1.0 } else { 0.0 };
            list.max_height(height - footer).auto_shrink([false, false])
        } else {
            list.max_height(MAX_LIST_H).auto_shrink([false, true])
        };
        let mut manage_clicked = false;
        ui.horizontal_top(|ui| {
            // Results are of every provider: a mark beside a row would look like that row's own.
            if rail && !searching {
                let column = Frame::new().inner_margin(Margin::same(INSET as i8));
                let column = column.show(ui, |ui| self.rail(ui, choices, state));
                let x = column.response.rect.right();
                ui.painter().vline(
                    x,
                    column.response.rect.y_range(),
                    Stroke::new(1.0, theme::border()),
                );
            }
            Frame::new()
                .inner_margin(Margin::same(INSET as i8))
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        list.show(ui, |ui| {
                            if shown.is_empty() {
                                ui.add_space(8.0);
                                ui.label(
                                    RichText::new(t.model_search_empty)
                                        .small()
                                        .color(theme::text_muted()),
                                );
                            }
                            for (pos, &i) in shown.iter().enumerate() {
                                let (choice, o) = (listed[i].0, options[i]);
                                let row = Row {
                                    label: o.label,
                                    detail: (rail && searching).then_some(choice.name),
                                    current: choice.provider == self.provider
                                        && o.id == self.model_id,
                                    highlighted: pos == state.highlight,
                                };
                                let mut resp = row.show(ui);
                                if let Some(tip) = o.tooltip {
                                    resp = resp.on_hover_text(tip);
                                }
                                if resp.clicked() {
                                    state.highlight = pos;
                                    chosen = Some(listed[i]);
                                }
                            }
                        });
                        if manage {
                            rule(ui);
                            let row = Row {
                                label: t.composer_manage_local,
                                detail: None,
                                current: false,
                                highlighted: false,
                            };
                            manage_clicked = row.show(ui).clicked();
                        }
                    });
                });
        });
        if manage_clicked {
            state.open = false;
            return Some(Pick::ManageLocal);
        }
        let (choice, model) = chosen?;
        if choice.provider != self.provider {
            // Its models are the session's own from now on.
            state.viewed = None;
            return Some(Pick::Switch {
                provider: choice.provider,
                model_id: model.id.clone(),
            });
        }
        (model.id != self.model_id).then(|| Pick::Model(model.id.clone()))
    }

    /// The provider whose models are listed: the session's own once it cannot move.
    fn viewed(&self, state: &State) -> ProviderId {
        state
            .viewed
            .filter(|_| self.switch_blocked.is_none())
            .unwrap_or(self.provider)
    }

    /// One button per provider; a click lists its models.
    fn rail(&self, ui: &mut egui::Ui, choices: &[Choice], state: &mut State) {
        let viewed = self.viewed(state);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = RAIL_GAP;
            for c in choices {
                let blocked = self.switch_blocked.filter(|_| c.provider != self.provider);
                let shown = c.provider == viewed;
                let sense = match blocked {
                    Some(_) => Sense::hover(),
                    None => Sense::click(),
                };
                let (rect, resp) = ui.allocate_exact_size(vec2(RAIL_BUTTON, RAIL_BUTTON), sense);
                resp.widget_info(|| {
                    WidgetInfo::selected(Role::Button, blocked.is_none(), shown, c.name)
                });
                if shown || blocked.is_none() && (resp.hovered() || resp.has_focus()) {
                    ui.painter()
                        .rect_filled(rect, CornerRadius::ZERO, theme::bg_hover());
                }
                ui.scope(|ui| {
                    if blocked.is_some() {
                        ui.multiply_opacity(0.4);
                    }
                    let at = Rect::from_center_size(rect.center(), vec2(RAIL_MARK, RAIL_MARK));
                    if let Some(tex) = conversation::cli_symbol(ui.ctx(), c.provider) {
                        egui::Image::new(&tex).paint_at(ui, at);
                    }
                });
                let resp = resp.on_hover_text(match blocked {
                    Some(why) => format!("{}: {why}", c.name),
                    None => c.name.to_string(),
                });
                if resp.clicked() {
                    state.viewed = Some(c.provider);
                    state.query.clear();
                    state.highlight = match c.provider == self.provider {
                        true => c.models.iter().position(|m| m.id == self.model_id),
                        false => None,
                    }
                    .unwrap_or(0);
                    state.focus_search = true;
                }
            }
        });
    }

    /// The thinking level as a slider with one stop per level; nothing when there is no choice.
    fn effort_slider(&self, ui: &mut egui::Ui, state: &mut State) -> Option<Effort> {
        if self.efforts.len() < 2 {
            state.dragging = None;
            return None;
        }
        if !self.model_locked {
            rule(ui);
        }
        let last = self.efforts.len() - 1;
        let current = self
            .efforts
            .iter()
            .position(|e| *e == self.effort)
            .unwrap_or(0);
        let mut stop = state.dragging.unwrap_or(current).min(last);
        // The slider does not move with the level: its name takes the room of the longest one.
        let font = TextStyle::Button.resolve(ui.style());
        let name = |e: Effort| {
            let text = effort_label(e).to_string();
            ui.painter()
                .layout_no_wrap(text, font.clone(), theme::text())
        };
        let names: Vec<_> = self.efforts.iter().map(|e| name(*e)).collect();
        let name_w = names.iter().map(|n| n.size().x).fold(0.0, f32::max).ceil();
        let row = Frame::new().inner_margin(Margin::symmetric(12, 0));
        row.show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_height(LEVEL_H);
                let (at, name) = ui.allocate_exact_size(vec2(name_w, HANDLE_H), Sense::hover());
                name.widget_info(|| {
                    let tip = crate::i18n::t().chat.composer_thinking_tip;
                    let level = effort_label(self.efforts[stop]);
                    WidgetInfo::labeled(Role::Label, true, format!("{tip}: {level}"))
                });
                ui.add_space(14.0);
                ui.spacing_mut().interact_size.y = HANDLE_H;
                ui.spacing_mut().slider_width = ui.available_width();
                let slider = ui
                    .add(egui::Slider::new(&mut stop, 0..=last).show_value(false))
                    .labelled_by(name.id);
                let tube = self.id.with("level");
                paint_level(ui, &slider, tube, stop, last, self.efforts[stop]);
                let shown = names[stop].clone();
                let y = at.center().y - shown.size().y / 2.0;
                ui.painter()
                    .galley(pos2(at.left(), y), shown, theme::text());
                state.dragging = slider.dragged().then_some(stop);
                let done = slider.drag_stopped() || (slider.changed() && !slider.dragged());
                (done && stop != current).then(|| self.efforts[stop])
            })
            .inner
        })
        .inner
    }
}

/// A line across the popup, between its parts.
fn rule(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, theme::border());
}

/// A model in the popup's list.
struct Row<'a> {
    label: &'a str,
    /// Muted text at the right end.
    detail: Option<&'a str>,
    /// The model in use: it has a check mark.
    current: bool,
    highlighted: bool,
}

impl Row<'_> {
    fn show(self, ui: &mut egui::Ui) -> egui::Response {
        let size = vec2(ui.available_width(), ROW_H);
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
        resp.widget_info(|| {
            let name = match self.detail {
                Some(detail) => format!("{}, {detail}", self.label),
                None => self.label.to_string(),
            };
            WidgetInfo::selected(Role::Button, true, self.current, name)
        });
        if self.highlighted || resp.hovered() || resp.has_focus() {
            ui.painter()
                .rect_filled(rect, CornerRadius::ZERO, theme::bg_hover());
        }
        let mut inner = rect.shrink2(vec2(10.0, 0.0));
        let mut at_end = |text: &str, style: TextStyle, color| {
            let font = style.resolve(ui.style());
            let painted = ui.painter().text(
                inner.right_center(),
                Align2::RIGHT_CENTER,
                text,
                font,
                color,
            );
            inner.max.x = painted.left() - 8.0;
        };
        if self.current {
            at_end(icons::APPROVE, TextStyle::Button, theme::accent());
        }
        if let Some(detail) = self.detail {
            at_end(detail, TextStyle::Small, theme::text_muted());
        }
        let inner = egui::UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center));
        ui.scope_builder(inner, |ui| {
            let label = RichText::new(self.label).color(theme::text());
            ui.add(egui::Label::new(label).truncate().selectable(false));
        });
        resp
    }
}

/// Fill color for a thinking level: theme accent up to Medium, warn on High, danger above High.
fn level_color(effort: Effort) -> egui::Color32 {
    match effort {
        Effort::High => theme::warn(),
        Effort::XHigh | Effort::Max => theme::danger(),
        Effort::Default | Effort::Low | Effort::Medium => theme::accent_fill(),
    }
}

/// Paints the thinking slider over egui's own: a thick rail filled up to a round handle, with a
/// dot at every level. The rail is the result card's crystal tube, whose green liquid runs to the
/// handle; without 3D animations it is a flat bar.
fn paint_level(
    ui: &egui::Ui,
    slider: &egui::Response,
    tube: Id,
    at: usize,
    last: usize,
    effort: Effort,
) {
    let (rect, painter) = (slider.rect, ui.painter());
    // egui keeps the handle this far from the rail's ends.
    let inset = rect.height() / 2.5;
    let (left, right) = (rect.left() + inset, rect.right() - inset);
    let y = rect.center().y;
    let x = |i: usize| egui::lerp(left..=right, i as f32 / last as f32);
    painter.rect_filled(rect, CornerRadius::ZERO, theme::bg_raised());
    // Over liquid the dots are faint, so as not to pass for bubbles.
    let mut dots = 1.0;
    if vessel::enabled() {
        dots = 0.45;
        let slot = Rect::from_center_size(rect.center(), vec2(rect.width(), LEVEL_TUBE_H));
        let level = tube_level(slot, x(at), at, last);
        let motion = vessel::motion(ui, tube, rect, vessel::VesselTargets::green(level));
        vessel::paint(ui, slot, motion);
    } else {
        let rail = Rect::from_center_size(rect.center(), vec2(rect.width(), LEVEL_RAIL_H));
        let round = LEVEL_RAIL_H / 2.0;
        painter.rect_filled(rail, round, theme::border());
        if at > 0 {
            painter.rect_filled(rail.with_max_x(x(at)), round, level_color(effort));
        }
    }
    for i in (0..=last).filter(|i| *i != at) {
        let color = if i < at {
            theme::on_accent()
        } else {
            theme::text_muted()
        };
        painter.circle_filled(pos2(x(i), y), 2.0, color.gamma_multiply(dots));
    }
    let hot = slider.hovered() || slider.dragged() || slider.has_focus();
    let edge = if at > 0 {
        match effort {
            Effort::High => theme::warn(),
            Effort::XHigh | Effort::Max => theme::danger(),
            Effort::Default | Effort::Low | Effort::Medium => theme::accent(),
        }
    } else if hot {
        theme::accent()
    } else {
        theme::border_strong()
    };
    painter.circle(
        pos2(x(at), y),
        rect.height() / 2.0 - 1.0,
        theme::bg_window(),
        Stroke::new(if hot { 2.0 } else { 1.0 }, edge),
    );
}

/// How full the tube is with the handle at `x`: empty at the first level, whole at the last one.
fn tube_level(slot: Rect, x: f32, at: usize, last: usize) -> f32 {
    match at {
        0 => 0.0,
        at if at == last => 1.0,
        _ => vessel::level_at(slot, x),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use egui_kittest::kittest::{NodeT as _, Queryable as _};
    use egui_kittest::Harness;

    #[derive(Default)]
    struct Demo {
        model: String,
        effort: Effort,
        locked: bool,
        /// Codex is available too.
        codex: bool,
        blocked: Option<&'static str>,
        switching: bool,
        picks: Vec<Pick>,
    }

    /// What Claude's models take.
    const LEVELS: [Effort; 5] = [
        Effort::Low,
        Effort::Medium,
        Effort::High,
        Effort::XHigh,
        Effort::Max,
    ];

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
        harness_with(Demo {
            model: current.into(),
            locked,
            ..Demo::default()
        })
    }

    fn harness_with(demo: Demo) -> Harness<'static, Demo> {
        let models = [
            model("opus", "Opus 5.6", LEVELS.to_vec()),
            model("haiku", "Haiku 5.5", vec![]),
        ];
        let mut h = Harness::builder()
            .with_size(vec2(500.0, 500.0))
            // The liquid of the tube takes a few to come to rest.
            .with_max_steps(16)
            .build_ui_state(
                move |ui, d: &mut Demo| {
                    crate::settings::theme::apply(ui.ctx());
                    let efforts = super::super::controls::effort_choices(&models, &d.model, &[]);
                    let choices = || {
                        let claude = Choice {
                            provider: ProviderId::Claude,
                            name: "Claude",
                            models: models.to_vec(),
                        };
                        let codex = d.codex.then(|| Choice {
                            provider: ProviderId::Codex,
                            name: "Codex",
                            models: vec![
                                model("luna", "GPT Luna", vec![Effort::High]),
                                model("sol", "GPT Sol", vec![]),
                            ],
                        });
                        std::iter::once(claude).chain(codex).collect()
                    };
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
                        choices: &choices,
                        switch_blocked: d.blocked,
                        switching: d.switching,
                        tip: "model and thinking",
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
    fn the_button_names_the_model_and_its_level() {
        let mut h = harness(false);
        h.get_by_role_and_label(Role::ComboBox, "Opus 5.6 \u{b7} Default");
        h.state_mut().effort = Effort::XHigh;
        h.run();
        h.get_by_role_and_label(Role::ComboBox, "Opus 5.6 \u{b7} X-High");
        // No levels, no name for one.
        harness_on("haiku", false).get_by_role_and_label(Role::ComboBox, "Haiku 5.5");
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

    fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn a_click_on_the_rail_picks_that_level() {
        let mut h = harness(false);
        open(&mut h);
        let rail = h.get_by_role(Role::Slider).rect();
        let high = pos2(egui::lerp(rail.x_range(), 0.59), rail.center().y);
        h.event(egui::Event::PointerMoved(high));
        h.event(button(high, true));
        h.run();
        h.event(button(high, false));
        h.run();
        assert_eq!(h.state().picks, [Pick::Effort(Effort::High)]);
    }

    #[test]
    fn the_tube_is_the_rail_only_with_3d_animations() {
        let tubes = |h: &Harness<'static, Demo>| {
            let shapes = h.output().shapes.iter();
            shapes
                .filter(|s| matches!(s.shape, egui::Shape::Callback(_)))
                .count()
        };
        vessel::set_gpu_available(true);
        vessel::set_enabled(true);
        let mut h = harness(false);
        assert_eq!(tubes(&h), 0, "closed");
        open(&mut h);
        assert_eq!(tubes(&h), 1);
        vessel::set_enabled(false);
        h.run();
        assert_eq!(tubes(&h), 0, "a flat bar");
        vessel::set_enabled(true);
    }

    #[test]
    fn each_level_fills_the_tube_up_to_the_handle() {
        let slot = Rect::from_min_size(pos2(50.0, 0.0), vec2(202.0, LEVEL_TUBE_H));
        let level = |x: f32, at: usize| tube_level(slot, x, at, 5);
        assert_eq!(level(60.0, 0), 0.0, "nothing under the handle at the start");
        assert_eq!(level(101.0, 2), 0.25);
        assert_eq!(level(151.0, 3), 0.5);
        assert_eq!(
            level(240.0, 5),
            1.0,
            "nor clear liquid behind it at the end"
        );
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
        for _ in LEVELS {
            h.key_press(egui::Key::ArrowRight);
            h.run();
        }
        assert_eq!(h.state().picks, LEVELS.map(Pick::Effort));
    }

    #[test]
    fn a_drag_picks_once_when_released() {
        let mut h = harness(false);
        open(&mut h);
        let rail = h.get_by_role(Role::Slider).rect();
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
        assert_eq!(h.state().picks, [Pick::Effort(Effort::Max)]);
    }

    fn with_codex() -> Demo {
        Demo {
            model: "opus".into(),
            codex: true,
            ..Demo::default()
        }
    }

    fn switch_to(model: &str) -> Pick {
        Pick::Switch {
            provider: ProviderId::Codex,
            model_id: model.into(),
        }
    }

    #[test]
    fn the_rail_lists_another_providers_models_and_a_click_picks_one() {
        let mut h = harness_with(with_codex());
        open(&mut h);
        let codex = h.get_by_role_and_label(Role::Button, "Codex").rect();
        h.get_by_role_and_label(Role::Button, "Codex").click();
        h.run();
        assert!(h.state().picks.is_empty(), "only looking");
        assert!(h
            .query_by_role_and_label(Role::Button, "Opus 5.6")
            .is_none());
        assert_eq!(
            h.get_by_role_and_label(Role::Button, "Codex").rect(),
            codex,
            "the rail stays under the pointer"
        );
        h.get_by_role_and_label(Role::Button, "GPT Sol").click();
        h.run();
        assert_eq!(h.state().picks, [switch_to("sol")]);
        assert!(h.query_by_role(Role::TextInput).is_some(), "still open");
    }

    #[test]
    fn a_search_looks_in_every_provider_and_names_it() {
        let mut h = harness_with(with_codex());
        open(&mut h);
        h.get_by_role_and_label(Role::Button, "Codex");
        h.event(egui::Event::Text("u".into()));
        h.run();
        assert!(h.query_by_role_and_label(Role::Button, "Codex").is_none());
        h.get_by_role_and_label(Role::Button, "Opus 5.6, Claude");
        h.get_by_role_and_label(Role::Button, "GPT Luna, Codex");
        h.event(egui::Event::Text("na".into()));
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(h.state().picks, [switch_to("luna")]);
        assert!(h.query_by_role(Role::TextInput).is_none());
    }

    #[test]
    fn a_busy_session_keeps_its_provider() {
        let mut h = harness_with(Demo {
            blocked: Some("busy"),
            ..with_codex()
        });
        open(&mut h);
        let codex = h.get_by_role_and_label(Role::Button, "Codex");
        assert!(codex.accesskit_node().is_disabled());
        codex.click();
        h.run();
        h.get_by_role_and_label(Role::Button, "Opus 5.6");
        h.event(egui::Event::Text("luna".into()));
        h.run();
        assert!(h.query_by_label_contains("GPT Luna").is_none());
        h.key_press(egui::Key::Enter);
        h.run();
        assert!(h.state().picks.is_empty());
    }

    #[test]
    fn a_session_that_starts_working_goes_back_to_its_own_models() {
        let mut h = harness_with(with_codex());
        open(&mut h);
        h.get_by_role_and_label(Role::Button, "Codex").click();
        h.run();
        h.state_mut().blocked = Some("busy");
        h.run();
        h.get_by_role_and_label(Role::Button, "Opus 5.6");
        assert!(h.query_by_role_and_label(Role::Button, "GPT Sol").is_none());
    }

    #[test]
    fn nothing_is_picked_while_the_provider_changes() {
        let mut h = harness_with(Demo {
            switching: true,
            ..with_codex()
        });
        open(&mut h);
        h.get_by_role_and_label(Role::Button, "Haiku 5.5").click();
        h.run();
        h.key_press(egui::Key::ArrowDown);
        h.key_press(egui::Key::Enter);
        h.run();
        assert!(h.state().picks.is_empty());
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

    #[test]
    fn level_color_warns_on_high_and_turns_danger_above_high() {
        assert_eq!(level_color(Effort::Default), theme::accent_fill());
        assert_eq!(level_color(Effort::Low), theme::accent_fill());
        assert_eq!(level_color(Effort::Medium), theme::accent_fill());
        assert_eq!(level_color(Effort::High), theme::warn());
        assert_eq!(level_color(Effort::XHigh), theme::danger());
        assert_eq!(level_color(Effort::Max), theme::danger());
    }
}
