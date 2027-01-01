//! Reusable searchable dropdown control: a trigger button matching Xade's row button height that
//! opens a square popup with a live filter input, keyboard navigation (Up/Down/Enter/Esc),
//! automatic above/below placement, and optional custom-value entry.

use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, Frame, Id, Key, Layout, Margin, Order, Rect,
    RichText, Role, Sense, Stroke, TextEdit, TextStyle, TextureHandle, WidgetInfo,
};

use crate::settings::theme;
use crate::ui::icons;

/// Maximum height of the scrollable option list inside the popup.
pub(crate) const MAX_LIST_H: f32 = 340.0;
const ROW_H: f32 = 25.0;
const ICON_SIZE: f32 = 14.0;

/// One selectable entry in a [`SearchSelect`] popup.
#[derive(Clone, Copy, Debug)]
pub struct SearchOption<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub tooltip: Option<&'a str>,
}

/// Configuration for [`SearchSelect::show`] and [`SearchSelect::show_options`].
pub struct SearchSelect<'a> {
    pub id: Id,
    pub placeholder: &'a str,
    pub search_hint: &'a str,
    pub empty_text: &'a str,
    pub hover_text: Option<&'a str>,
    pub width: f32,
    /// Optional upper bound: when set, the trigger sizes to fit its current label within
    /// `width..=max_width` instead of occupying a fixed width.
    pub max_width: Option<f32>,
    /// Maximum popup width; the popup shrinks to fit its longest option down to `190 px`.
    pub popup_width: f32,
    /// When true, a typed query that does not match any option can still be chosen directly.
    pub allow_custom: bool,
    /// Use monospace font for the trigger and option rows (e.g. git refs).
    pub monospace: bool,
    /// Optional leading icon inside the trigger (e.g. provider mark).
    pub icon: Option<(TextureHandle, Color32)>,
}

#[derive(Clone, Default)]
struct PopupState {
    open: bool,
    query: String,
    highlight: usize,
    just_opened: bool,
    last_popup_h: f32,
}

/// Filters `options` by `query` (case-insensitive substring), ranking prefix matches ahead of
/// interior matches while preserving relative order within each tier.
#[cfg(test)]
fn filter_options<'a>(options: &'a [String], query: &str) -> Vec<&'a str> {
    let items: Vec<SearchOption<'a>> = options
        .iter()
        .map(|s| SearchOption {
            id: s.as_str(),
            label: s.as_str(),
            tooltip: None,
        })
        .collect();
    filter_option_indices(&items, query)
        .into_iter()
        .map(|i| options[i].as_str())
        .collect()
}

/// Returns indices into `options` matching `query` against either `label` or `id`, ranking prefix
/// matches ahead of interior matches.
pub fn filter_option_indices(options: &[SearchOption<'_>], query: &str) -> Vec<usize> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return (0..options.len()).collect();
    }
    let mut prefix = Vec::new();
    let mut contains = Vec::new();
    for (idx, opt) in options.iter().enumerate() {
        let label = opt.label.to_ascii_lowercase();
        let id = opt.id.to_ascii_lowercase();
        if label.starts_with(&q) || id.starts_with(&q) {
            prefix.push(idx);
        } else if label.contains(&q) || id.contains(&q) {
            contains.push(idx);
        }
    }
    prefix.extend(contains);
    prefix
}

impl<'a> SearchSelect<'a> {
    /// Draws a string-valued searchable dropdown. Returns `true` when `value` changed.
    pub fn show(self, ui: &mut egui::Ui, options: &[String], value: &mut String) -> bool {
        let items: Vec<SearchOption<'_>> = options
            .iter()
            .map(|s| SearchOption {
                id: s.as_str(),
                label: s.as_str(),
                tooltip: None,
            })
            .collect();
        self.show_options(ui, &items, value, |_| false)
    }

    /// Draws a keyed `(id, label)` searchable dropdown with an optional `footer` inside the popup
    /// (return `true` from `footer` to close the popup). Returns `true` when `value` changed.
    pub fn show_options(
        self,
        ui: &mut egui::Ui,
        options: &[SearchOption<'_>],
        value: &mut String,
        footer: impl FnOnce(&mut egui::Ui) -> bool,
    ) -> bool {
        let state_id = self.id.with("state");
        let mut state: PopupState = ui.data_mut(|d| d.get_temp(state_id)).unwrap_or_default();

        let display = options
            .iter()
            .find(|o| o.id == value.as_str())
            .map(|o| o.label)
            .unwrap_or(value.as_str());
        let (label, label_color) = if display.is_empty() {
            (self.placeholder, theme::text_muted())
        } else {
            (display, theme::text())
        };

        let font = if self.monospace {
            TextStyle::Monospace.resolve(ui.style())
        } else {
            TextStyle::Button.resolve(ui.style())
        };
        let galley = ui
            .painter()
            .layout_no_wrap(label.to_string(), font.clone(), label_color);
        let icon_extra = if self.icon.is_some() {
            ICON_SIZE + 5.0
        } else {
            0.0
        };
        let caret_w = 24.0;
        let trigger_w = match self.max_width {
            Some(max_w) => {
                let needed = (8.0 + icon_extra + galley.size().x + caret_w + 4.0).ceil();
                needed.clamp(self.width, max_w.max(self.width))
            }
            None => self.width,
        };

        let trigger_h = (ui.text_style_height(&TextStyle::Button)
            + 2.0 * ui.spacing().button_padding.y)
            .max(ui.spacing().interact_size.y);
        let (trigger_rect, mut trigger_resp) =
            ui.allocate_exact_size(vec2(trigger_w, trigger_h), Sense::click());
        trigger_resp.widget_info(|| WidgetInfo::labeled(Role::ComboBox, ui.is_enabled(), label));
        if let Some(tip) = self.hover_text {
            trigger_resp = trigger_resp.on_hover_text(tip);
        }

        paint_trigger(ui, trigger_rect, trigger_resp.hovered() || state.open);
        let painter = ui.painter();

        let mut left_x = trigger_rect.left() + 8.0;
        if let Some((tex, tint)) = &self.icon {
            let icon_rect = Rect::from_center_size(
                pos2(left_x + ICON_SIZE * 0.5, trigger_rect.center().y),
                vec2(ICON_SIZE, ICON_SIZE),
            );
            egui::Image::new(tex).tint(*tint).paint_at(ui, icon_rect);
            left_x += ICON_SIZE + 5.0;
        }

        let text_max_w = (trigger_rect.right() - caret_w - left_x).max(8.0);
        let text_clip = Rect::from_min_max(
            pos2(left_x, trigger_rect.top()),
            pos2(left_x + text_max_w, trigger_rect.bottom()),
        );
        ui.painter_at(text_clip).galley(
            pos2(
                text_clip.left(),
                trigger_rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            label_color,
        );
        painter.text(
            pos2(trigger_rect.right() - 10.0, trigger_rect.center().y),
            Align2::CENTER_CENTER,
            icons::EXPANDED,
            TextStyle::Button.resolve(ui.style()),
            theme::text_muted(),
        );

        if trigger_resp.clicked() {
            state.open = !state.open;
            if state.open {
                state.query.clear();
                state.highlight = 0;
                state.just_opened = true;
            }
        }

        let mut changed = false;
        if state.open {
            let screen = ui.ctx().content_rect();
            let longest_w = options
                .iter()
                .map(|o| o.label)
                .max_by_key(|s| s.len())
                .map_or(0.0, |s| {
                    ui.painter()
                        .layout_no_wrap(s.to_string(), font.clone(), theme::text())
                        .size()
                        .x
                });
            let content_popup_w = (longest_w + 38.0).ceil();
            let min_popup_w = trigger_w.max(190.0);
            let popup_w = content_popup_w.clamp(min_popup_w, self.popup_width.max(min_popup_w));
            let est_h = if state.last_popup_h > 0.0 {
                state.last_popup_h
            } else {
                (options.len().min(14) as f32 * ROW_H + 56.0).min(MAX_LIST_H + 56.0)
            };
            let pos = popup_pos(trigger_rect, vec2(popup_w, est_h), screen);

            let area_resp = egui::Area::new(self.id.with("popup"))
                .order(Order::Foreground)
                .fixed_pos(pos)
                .constrain(true)
                .show(ui.ctx(), |ui| {
                    Frame::new()
                        .fill(theme::bg_raised())
                        .stroke(Stroke::new(1.0, theme::border_strong()))
                        .corner_radius(CornerRadius::ZERO)
                        .inner_margin(Margin::same(6))
                        .show(ui, |ui| {
                            ui.set_width(popup_w - 12.0);
                            let input_id = self.id.with("query");
                            let edit = ui.add(
                                TextEdit::singleline(&mut state.query)
                                    .id(input_id)
                                    .hint_text(self.search_hint)
                                    .desired_width(f32::INFINITY),
                            );
                            if state.just_opened {
                                edit.request_focus();
                                state.just_opened = false;
                            }
                            if edit.changed() {
                                state.highlight = 0;
                            }

                            let filtered = filter_option_indices(options, &state.query);
                            let trimmed = state.query.trim();
                            let custom_entry = self
                                .allow_custom
                                .then_some(trimmed)
                                .filter(|q| !q.is_empty() && !options.iter().any(|o| o.id == *q));
                            let total = filtered.len() + usize::from(custom_entry.is_some());
                            if total > 0 {
                                state.highlight = state.highlight.min(total - 1);
                            } else {
                                state.highlight = 0;
                            }

                            let keys = take_list_keys(ui, total, &mut state.highlight);
                            let accept_highlighted = keys == Some(ListKey::Accept);
                            let mut close_now = keys == Some(ListKey::Close);

                            ui.add_space(4.0);
                            if total == 0 {
                                ui.label(
                                    RichText::new(self.empty_text)
                                        .small()
                                        .color(theme::text_muted()),
                                );
                            } else {
                                egui::ScrollArea::vertical()
                                    .id_salt(self.id.with("scroll"))
                                    .max_height(MAX_LIST_H)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        ui.spacing_mut().item_spacing.y = 1.0;
                                        for (pos, &idx) in filtered.iter().enumerate() {
                                            let opt = options[idx];
                                            let is_current = opt.id == value.as_str();
                                            let is_hi = pos == state.highlight;
                                            if option_row(
                                                ui,
                                                opt.label,
                                                opt.tooltip,
                                                is_current,
                                                is_hi,
                                                self.monospace,
                                            ) {
                                                if *value != opt.id {
                                                    *value = opt.id.to_string();
                                                    changed = true;
                                                }
                                                close_now = true;
                                            }
                                        }
                                        if let Some(custom) = custom_entry {
                                            let is_hi = filtered.len() == state.highlight;
                                            let label = format!("\"{custom}\"");
                                            if option_row(
                                                ui,
                                                &label,
                                                None,
                                                false,
                                                is_hi,
                                                self.monospace,
                                            ) {
                                                if *value != custom {
                                                    *value = custom.to_string();
                                                    changed = true;
                                                }
                                                close_now = true;
                                            }
                                        }
                                    });
                            }

                            if footer(ui) {
                                close_now = true;
                            }

                            if accept_highlighted && total > 0 {
                                let chosen = if state.highlight < filtered.len() {
                                    Some(options[filtered[state.highlight]].id)
                                } else {
                                    custom_entry
                                };
                                if let Some(chosen) = chosen {
                                    if *value != chosen {
                                        *value = chosen.to_string();
                                        changed = true;
                                    }
                                    close_now = true;
                                }
                            }
                            if close_now {
                                state.open = false;
                            }
                        });
                });
            state.last_popup_h = area_resp.response.rect.height();

            // Close when clicking outside both the trigger and the popup.
            let clicked_outside = ui.input(|i| {
                i.pointer.any_pressed()
                    && i.pointer.interact_pos().is_some_and(|p| {
                        !trigger_rect.contains(p) && !area_resp.response.rect.contains(p)
                    })
            });
            if clicked_outside {
                state.open = false;
            }
        }

        ui.data_mut(|d| d.insert_temp(state_id, state));
        changed
    }
}

/// The filled, bordered chrome of a dropdown's trigger button; `active` while hovered or open.
pub(crate) fn paint_trigger(ui: &egui::Ui, rect: Rect, active: bool) {
    let fill = if active {
        theme::bg_hover()
    } else {
        theme::button_fill()
    };
    ui.painter().rect_filled(rect, theme::BUTTON_RADIUS, fill);
    if ui.is_enabled() {
        let border = if active {
            theme::border_strong()
        } else {
            theme::border()
        };
        ui.painter().rect_stroke(
            rect,
            theme::BUTTON_RADIUS,
            Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );
    }
}

/// Where a popup of `size` opens: under its trigger, else above it, kept on `screen`.
pub(crate) fn popup_pos(trigger: Rect, size: egui::Vec2, screen: Rect) -> egui::Pos2 {
    let x = trigger
        .left()
        .min((screen.right() - size.x - 8.0).max(screen.left() + 4.0));
    let below = trigger.bottom() + 2.0;
    let y = if below + size.y <= screen.bottom() - 4.0 {
        below
    } else {
        (trigger.top() - size.y - 2.0).max(screen.top() + 4.0)
    };
    pos2(x, y)
}

/// Height of a [`ListRow`].
pub(crate) const LIST_ROW_H: f32 = 32.0;

/// A line across a popup, between its parts.
pub(crate) fn rule(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, theme::border());
}

/// A row of a popup's list.
pub(crate) struct ListRow<'a> {
    pub label: &'a str,
    /// Muted text at the right end, in up to half the row.
    pub detail: Option<&'a str>,
    /// The choice in use: it has a check mark.
    pub current: bool,
    pub highlighted: bool,
}

impl ListRow<'_> {
    pub(crate) fn show(self, ui: &mut egui::Ui) -> egui::Response {
        let size = vec2(ui.available_width(), LIST_ROW_H);
        let enabled = ui.is_enabled();
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
        resp.widget_info(|| {
            let name = match self.detail {
                Some(detail) => format!("{}, {detail}", self.label),
                None => self.label.to_string(),
            };
            WidgetInfo::selected(Role::Button, enabled, self.current, name)
        });
        if self.highlighted || (enabled && resp.hovered()) || resp.has_focus() {
            ui.painter()
                .rect_filled(rect, CornerRadius::ZERO, theme::bg_hover());
        }
        if resp.has_focus() {
            // The choice in use is filled too: the outline tells where the keyboard is.
            ui.painter().rect_stroke(
                rect,
                CornerRadius::ZERO,
                Stroke::new(1.0, theme::accent()),
                egui::StrokeKind::Inside,
            );
        }
        let mut inner = rect.shrink2(vec2(10.0, 0.0));
        let most = inner.width() / 2.0;
        let mut at_end = |text: &str, style: TextStyle, color| {
            let mut job = egui::text::LayoutJob::simple_singleline(
                text.into(),
                style.resolve(ui.style()),
                color,
            );
            job.wrap = egui::text::TextWrapping::truncate_at_width(most);
            let text = ui.painter().layout_job(job);
            let at = pos2(
                inner.right() - text.size().x,
                inner.center().y - text.size().y / 2.0,
            );
            ui.painter().galley(at, text, color);
            inner.max.x = at.x - 8.0;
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
        // Not a scope: that would move the next row, and a popup would measure itself too short.
        let label = RichText::new(self.label).color(theme::text());
        ui.new_child(inner)
            .add(egui::Label::new(label).truncate().selectable(false));
        resp
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ListKey {
    /// Enter: take the highlighted row.
    Accept,
    /// Escape.
    Close,
}

/// Consumes the keys of a popup list of `total` rows: Up and Down move `highlight` (wrapping).
pub(crate) fn take_list_keys(
    ui: &egui::Ui,
    total: usize,
    highlight: &mut usize,
) -> Option<ListKey> {
    ui.input_mut(|i| {
        let mut take = |key| i.consume_key(egui::Modifiers::NONE, key);
        if take(Key::Escape) {
            return Some(ListKey::Close);
        }
        if total > 0 && take(Key::ArrowDown) {
            *highlight = (*highlight + 1) % total;
        } else if total > 0 && take(Key::ArrowUp) {
            *highlight = (*highlight + total - 1) % total;
        } else if take(Key::Enter) {
            return Some(ListKey::Accept);
        }
        None
    })
}

fn option_row(
    ui: &mut egui::Ui,
    label: &str,
    tooltip: Option<&str>,
    selected: bool,
    highlighted: bool,
    monospace: bool,
) -> bool {
    let width = ui.available_width();
    let (rect, mut resp) = ui.allocate_exact_size(vec2(width, ROW_H), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, label));
    if let Some(tip) = tooltip {
        resp = resp.on_hover_text(tip);
    }
    let fill = if selected {
        theme::bg_selected()
    } else if resp.hovered() || highlighted {
        theme::bg_hover()
    } else {
        Color32::TRANSPARENT
    };
    if fill != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, fill);
    }
    let inner = egui::UiBuilder::new()
        .max_rect(rect.shrink2(vec2(6.0, 0.0)))
        .layout(Layout::left_to_right(Align::Center));
    ui.scope_builder(inner, |ui| {
        let mut text = RichText::new(label).color(theme::text());
        if monospace {
            text = text.monospace();
        }
        ui.add(egui::Label::new(text).truncate().selectable(false));
    });
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_ranks_prefix_matches_before_interior_matches() {
        let opts: Vec<String> = [
            "origin/main",
            "feat/checkout",
            "main",
            "fix/maintain",
            "release/v1",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(
            filter_options(&opts, "MAIN"),
            vec!["main", "origin/main", "fix/maintain"]
        );
        assert_eq!(filter_options(&opts, "  ").len(), opts.len());
        assert!(filter_options(&opts, "nonexistent").is_empty());
    }

    #[test]
    fn filter_matches_either_label_or_id() {
        let opts = [
            SearchOption {
                id: "openai/gpt-5.4",
                label: "GPT-5.4",
                tooltip: None,
            },
            SearchOption {
                id: "anthropic/claude-opus-4-7",
                label: "Claude Opus",
                tooltip: None,
            },
        ];
        assert_eq!(filter_option_indices(&opts, "anthropic"), vec![1]);
        assert_eq!(filter_option_indices(&opts, "gpt"), vec![0]);
    }
}
