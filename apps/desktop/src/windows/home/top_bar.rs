//! The top bar: view toggle, search, scope and provider dropdowns.

use super::*;
use crate::settings::background;

/// Height of every chip and control in the top bar: the standard button height.
pub(super) fn top_bar_item_height(ui: &egui::Ui) -> f32 {
    ui.spacing().interact_size.y + 2.0 * ui.spacing().button_padding.y
}

/// The Home / Workspace toggle and Remote Relay, centered in the top bar.
pub(super) fn view_toggle(app: &mut App, ui: &mut egui::Ui, area: egui::Rect) {
    let t = &crate::i18n::t().windows;
    let id = egui::Id::unique("view_toggle_width");
    let width = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(230.0);
    // The gap between the clusters as of the previous frame; centered on the bar when it
    // fits there, else on the gap.
    let (lo, hi) = ui
        .data(|d| d.get_temp::<(f32, f32)>(egui::Id::unique("top_bar_gap")))
        .map_or((area.left(), area.right()), |(l, r)| (l + 12.0, r - 12.0));
    let half = width / 2.0;
    let x = if lo + half <= hi - half {
        area.center().x.clamp(lo + half, hi - half)
    } else {
        (lo + hi) / 2.0
    };
    let rect = egui::Rect::from_center_size(
        egui::pos2(x, area.center().y),
        egui::vec2(width, area.height()),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let used = egui::Frame::new()
        .show(&mut child, |ui| {
            let home = icons::with(icons::HOME, t.top_home);
            let workspace = icons::with(icons::WORKSPACE, t.top_workspace);
            let labels = [home.as_str(), workspace.as_str()];
            let selected = if app.view == View::Home { 0 } else { 1 };
            let toggle = ui.scope(|ui| controls::segmented(ui, &labels, selected));
            let picked = toggle.inner;
            toggle
                .response
                .on_hover_text((t.top_toggle_tip)(&keymap::shortcut_text(
                    Action::ToggleView,
                )));
            if picked == Some(0) {
                app.view = View::Home;
                app.refresh_cards();
            } else if picked == Some(1) && !app.layout.is_empty() {
                app.view = View::Workspace;
            }
            let devices = app.remote.connected_devices();
            let tip = if devices > 0 {
                t.remote_connected
            } else {
                t.top_remote_relay_tip
            };
            let sharing = app.remote.phase().is_sharing();
            if remote_button(ui, sharing, devices)
                .on_hover_text(tip)
                .clicked()
            {
                app.remote.open = true;
            }
        })
        .response
        .rect
        .width();
    ui.data_mut(|d| d.insert_temp(id, used));
}

/// The Remote Relay button: a chip like the toggle beside it, lit while a phone is being paired
/// or connected, with the number of connected devices after the glyph.
pub(super) fn remote_button(ui: &mut egui::Ui, sharing: bool, devices: usize) -> egui::Response {
    const PAD_X: f32 = 8.0;
    const GAP: f32 = 5.0;
    let side = top_bar_item_height(ui);
    let color = if sharing {
        theme::accent()
    } else {
        theme::text_muted()
    };
    let count = (devices > 0).then(|| {
        let font = egui::TextStyle::Small.resolve(ui.style());
        ui.painter()
            .layout_no_wrap(devices.to_string(), font, theme::text())
    });
    let glyph_w = crate::settings::config::DEFAULT_FONT_SIZE;
    let width = count.as_ref().map_or(side, |g| {
        (2.0 * PAD_X + glyph_w + GAP + g.size().x).max(side)
    });
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, side), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let radius = egui::CornerRadius::same(theme::BUTTON_RADIUS);
        let down = resp.is_pointer_button_down_on();
        let fill = if down {
            theme::active_fill()
        } else if resp.hovered() {
            theme::bg_hover()
        } else {
            theme::button_fill()
        };
        let border = if resp.has_focus() {
            theme::accent()
        } else {
            theme::border()
        };
        ui.painter().rect(
            rect,
            radius,
            fill,
            egui::Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );
        let glyph_color = if !sharing && (resp.hovered() || down || resp.has_focus()) {
            theme::text()
        } else {
            color
        };
        let glyph_rect = if count.is_some() {
            egui::Rect::from_min_size(
                egui::pos2(rect.left() + PAD_X, rect.top()),
                egui::vec2(glyph_w, side),
            )
        } else {
            rect
        };
        controls::paint_centered_glyph(ui, glyph_rect, icons::REMOTE_RELAY, glyph_w, glyph_color);
        if let Some(galley) = count {
            let pos = egui::pos2(
                glyph_rect.right() + GAP,
                rect.center().y - galley.size().y / 2.0,
            );
            ui.painter().galley(pos, galley, theme::text());
        }
    }
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), icons::REMOTE_RELAY)
    });
    resp
}

/// A ghost icon button for the top bar, one top-bar item tall.
pub(super) fn ghost_icon(ui: &mut egui::Ui, glyph: &str, name: &str, lit: bool) -> egui::Response {
    ghost_icon_sized(ui, glyph, name, lit, top_bar_item_height(ui))
}

/// A ghost icon button of side `side`: no fill at rest, `bg_hover` under the pointer,
/// `bg_active` while pressed, and the accent outline for keyboard focus. `lit` paints the glyph
/// in the accent color while a state is on (Remote Relay sharing).
pub(super) fn ghost_icon_sized(
    ui: &mut egui::Ui,
    glyph: &str,
    name: &str,
    lit: bool,
    side: f32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::Vec2::splat(side), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let enabled = ui.is_enabled();
        let radius = egui::CornerRadius::same(theme::BUTTON_RADIUS);
        let down = resp.is_pointer_button_down_on();
        let fill = if down {
            theme::active_fill()
        } else if resp.hovered() {
            theme::bg_hover()
        } else {
            egui::Color32::TRANSPARENT
        };
        let painter = ui.painter();
        if fill != egui::Color32::TRANSPARENT {
            painter.rect_filled(rect, radius, fill);
        }
        if resp.has_focus() {
            painter.rect_stroke(
                rect,
                radius,
                egui::Stroke::new(1.0, theme::accent()),
                egui::StrokeKind::Inside,
            );
        }
        let color = if !enabled {
            theme::text_muted().gamma_multiply(0.65)
        } else if lit {
            theme::accent()
        } else if resp.hovered() || down || resp.has_focus() {
            theme::text()
        } else {
            theme::text_muted()
        };
        controls::paint_centered_glyph(
            ui,
            rect,
            glyph,
            crate::settings::config::DEFAULT_FONT_SIZE,
            color,
        );
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), name));
    resp
}

pub fn top_bar(app: &mut App, ui: &mut egui::Ui) {
    let t = &crate::i18n::t().windows;
    let frame = egui::Frame::new()
        .fill(background::canvas_fill(ui.ctx()))
        .inner_margin(egui::Margin::symmetric(12, 0));
    egui::Panel::top("top_bar")
        .frame(frame)
        .show_separator_line(false)
        .exact_size(44.0)
        .show(ui, |ui| {
            let area = ui.max_rect();
            view_toggle(app, ui, area);
            ui.horizontal_centered(|ui| {
                app_menu(app, ui);
                scope_dropdown(app, ui);
                session_controls(app, ui);
                let left_end = ui.min_rect().right();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    settings_button(app, ui);
                    let shortcuts_tip =
                        (t.top_shortcuts_tip)(&keymap::shortcut_text(Action::Shortcuts));
                    if ghost_icon(ui, icons::SHORTCUTS, icons::SHORTCUTS, false)
                        .on_hover_text(shortcuts_tip)
                        .clicked()
                    {
                        app.keymaps_open = true;
                    }
                    let can_tile = app.view == View::Workspace && !app.layout.is_empty();
                    let tile_tip = (t.top_tile_tip)(&keymap::shortcut_text(Action::Retile));
                    let tile = ui
                        .add_enabled_ui(can_tile, |ui| {
                            ghost_icon(ui, icons::TILE, t.top_tile, false)
                        })
                        .inner
                        .on_hover_text(&tile_tip)
                        .on_disabled_hover_text(&tile_tip);
                    if tile.clicked() {
                        app.retile();
                    }
                    let buttons = ui.min_rect().width();
                    ui.data_mut(|d| {
                        d.insert_temp(egui::Id::unique("top_bar_buttons_width"), buttons)
                    });
                    // The meters give way when the centered toggle would not fit beside them.
                    let toggle = ui
                        .data(|d| d.get_temp::<f32>(egui::Id::unique("view_toggle_width")))
                        .unwrap_or(230.0);
                    let room = ui.min_rect().left() - left_end;
                    // Only providers that reported quota groups get a chip; Local AI runs on
                    // this machine, so it has no quota to chart.
                    let shown: Vec<(ProviderId, Vec<QuotaGroup>)> = app
                        .selectable_providers()
                        .into_iter()
                        .filter(|p| *p != ProviderId::Local)
                        .map(|p| (p, quota_groups(app, p)))
                        .filter(|(_, groups)| !groups.is_empty())
                        .collect();
                    let widths: Vec<f32> = shown
                        .iter()
                        .map(|(_, g)| quota_slot_width(ui, g.len()))
                        .collect();
                    let fit = quota_groups_that_fit(room, toggle, &widths);
                    // Right to left: the last provider is drawn first, so the first ends up
                    // leftmost.
                    for (p, groups) in shown.iter().take(fit).rev() {
                        let chart = quota_group(ui, *p, app.provider_name(*p), groups);
                        let radius = theme::CHIP_RADIUS;
                        crate::ui::effects::mark_quota(ui, *p as u8, chart, radius);
                        ui.add_space(8.0);
                    }
                    let right_start = ui.min_rect().left();
                    ui.data_mut(|d| {
                        d.insert_temp(egui::Id::unique("top_bar_gap"), (left_end, right_start))
                    });
                });
            });
        });
}

/// The gear at the top right: click opens `settings.json`, right-click offers Configure
/// with AI and the defaults.
pub(super) fn settings_button(app: &mut App, ui: &mut egui::Ui) {
    let t = &crate::i18n::t().windows;
    let gear = ghost_icon(ui, icons::SETTINGS, icons::SETTINGS, false)
        .on_hover_text((t.top_settings_tip)(&keymap::shortcut_text(
            Action::OpenSettings,
        )));
    if gear.clicked() {
        app.open_settings();
    }
    gear.context_menu(|ui| {
        if ui
            .button(icons::with(icons::WHATS_NEW, t.menu_configure_ai))
            .clicked()
        {
            app.open_ai_settings(None);
            ui.close();
        }
        if ui
            .button(icons::with(icons::RETRY, t.top_restore_settings))
            .on_hover_text(t.top_restore_settings_tip)
            .clicked()
        {
            app.restore_default_settings();
            ui.close();
        }
    });
}

/// Fixed width of the workspace scope dropdown so switching projects never shifts the top bar.
const SCOPE_DROPDOWN_WIDTH: f32 = 136.0;
/// Maximum width of the provider dropdown; sized to the widest available provider up to this cap.
const PROVIDER_MAX_WIDTH: f32 = 136.0;

pub(super) fn scope_dropdown(app: &mut App, ui: &mut egui::Ui) {
    let t = &crate::i18n::t().windows;
    let current = app
        .home
        .scope
        .map(|id| app.workspace_name(id))
        .unwrap_or_else(|| t.top_all_workspaces.into());
    let mut picked = None;
    let item_h = top_bar_item_height(ui);
    let interact = ui.spacing().interact_size.y;
    ui.allocate_ui_with_layout(
        egui::vec2(SCOPE_DROPDOWN_WIDTH, item_h),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_min_width(SCOPE_DROPDOWN_WIDTH);
            ui.set_max_width(SCOPE_DROPDOWN_WIDTH);
            ui.spacing_mut().interact_size.y = item_h;
            egui::ComboBox::from_id_salt("scope")
                .width(SCOPE_DROPDOWN_WIDTH)
                .truncate()
                .selected_text(current)
                .show_ui(ui, |ui| {
                    ui.spacing_mut().interact_size.y = interact;
                    if ui
                        .selectable_label(app.home.scope.is_none(), t.top_all_workspaces)
                        .clicked()
                    {
                        picked = Some(None);
                    }
                    for w in app.home.workspaces.iter().filter(|w| w.is_open) {
                        let sel = app.home.scope == Some(w.id);
                        if ui.selectable_label(sel, &w.display_name).clicked() {
                            picked = Some(Some(w.id));
                        }
                    }
                });
        },
    );
    if let Some(scope) = picked {
        set_scope(app, scope);
    }
}

pub(super) fn set_scope(app: &mut App, scope: Option<WorkspaceId>) {
    if app.home.scope != scope {
        app.home.scope = scope;
        app.home.page = 0;
        app.refresh_cards();
    }
}

/// The accessible name of an icon-only button, which would otherwise be its glyph.
fn named(button: &egui::Response, enabled: bool, name: &str) {
    button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
}

/// Open session, New Session and terminal/multi actions in one chip pill, then the standalone
/// provider chip.
pub(super) fn session_controls(app: &mut App, ui: &mut egui::Ui) {
    let t = &crate::i18n::t().windows;
    let item_h = top_bar_item_height(ui);
    let inner_h = item_h - 6.0;
    let pad_y = ((inner_h - ui.text_style_height(&egui::TextStyle::Button)) / 2.0).max(0.0);
    let group = egui::Frame::new()
        .fill(theme::button_fill())
        .corner_radius(theme::BUTTON_RADIUS)
        .inner_margin(egui::Margin::same(3))
        .show(ui, |ui| {
            ui.spacing_mut().interact_size.y = inner_h;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.spacing_mut().button_padding.y = pad_y;
                provider_dropdown(app, ui, inner_h);
                let enabled = app.home.scope.is_some() && app.new_provider().is_some();
                let new = ui
                    .add_enabled(
                        enabled,
                        egui::Button::new(icons::with(icons::NEW_SESSION, t.top_session))
                            .fill(theme::selected_button(theme::active_fill(), theme::border()).0)
                            .with_class(theme::TINTED_CLASS)
                            .min_size(egui::vec2(0.0, inner_h)),
                    )
                    .on_disabled_hover_text(t.top_select_workspace)
                    .on_hover_text((t.top_new_session_tip)(&keymap::shortcut_text(
                        Action::NewSession,
                    )));
                named(&new, enabled, t.top_new_session);
                if new.clicked() {
                    app.new_session();
                }
                let disabled_tip = if app.home.scope.is_none() {
                    t.top_select_workspace
                } else {
                    t.top_no_provider
                };
                let multi_tip =
                    (t.top_new_multi_tip)(&keymap::shortcut_text(Action::NewMultiSession));
                let multi_btn = ui
                    .add_enabled_ui(enabled, |ui| {
                        ghost_icon_sized(ui, icons::MULTI, t.top_multi, false, inner_h)
                    })
                    .inner
                    .on_disabled_hover_text(disabled_tip)
                    .on_hover_text(multi_tip);
                if multi_btn.clicked() {
                    app.open_multi_create();
                }
                let terminal_tip =
                    (t.top_new_terminal_tip)(&keymap::shortcut_text(Action::NewTerminal));
                if ghost_icon_sized(ui, icons::TERMINAL, t.top_new_terminal, false, inner_h)
                    .on_hover_text(terminal_tip)
                    .clicked()
                {
                    app.open_terminal();
                }
                let search_tip = (t.top_search_tip)(&keymap::shortcut_text(Action::SearchSessions));
                let search_active = !app.home.search.trim().is_empty();
                if ghost_icon_sized(ui, icons::SEARCH, t.top_search_hint, search_active, inner_h)
                    .on_hover_text(search_tip)
                    .clicked()
                {
                    app.run_action(Action::SearchSessions);
                }
            });
        });
    ui.painter().rect_stroke(
        group.response.rect,
        egui::CornerRadius::same(theme::BUTTON_RADIUS),
        egui::Stroke::new(1.0, theme::border()),
        egui::StrokeKind::Inside,
    );
}

/// A provider's CLI symbol sized for a text row, tinted like everywhere else.
pub(crate) fn provider_icon(ctx: &egui::Context, id: ProviderId) -> Option<egui::Image<'static>> {
    let tex = crate::chat::conversation::cli_symbol(ctx, id)?;
    let size = egui::vec2(PROVIDER_ICON_SIZE, PROVIDER_ICON_SIZE);
    Some(egui::Image::new((tex.id(), size)).fit_to_exact_size(size))
}

pub(super) const PROVIDER_ICON_SIZE: f32 = 16.0;

/// Picks the provider of new sessions; hidden unless two or more providers are available
/// (including the Local setup entry when Local is not ready yet).
pub(super) fn provider_dropdown(app: &mut App, ui: &mut egui::Ui, height: f32) {
    let ids = app.selectable_providers();
    let local_setup = app.local.is_some() && !ids.contains(&ProviderId::Local);
    let Some(current) = app
        .new_provider()
        .filter(|_| ids.len() + usize::from(local_setup) > 1)
    else {
        return;
    };
    let mut picked = None;
    let mut open_local = false;
    let font = egui::TextStyle::Button.resolve(ui.style());
    let max_label_w = ids
        .iter()
        .copied()
        .chain(local_setup.then_some(ProviderId::Local))
        .map(|id| {
            let text = format!("{} {}", app.provider_name(id), icons::EXPANDED);
            ui.painter()
                .layout_no_wrap(text, font.clone(), theme::text())
                .size()
                .x
        })
        .fold(0.0_f32, f32::max);
    let trigger_w = (max_label_w
        + PROVIDER_ICON_SIZE
        + ui.spacing().icon_spacing
        + 2.0 * ui.spacing().button_padding.x
        + 2.0)
        .min(PROVIDER_MAX_WIDTH);
    let current_name = app.provider_name(current);
    let label = format!("{current_name} {}", icons::EXPANDED);
    let trigger = match provider_icon(ui.ctx(), current) {
        Some(icon) => egui::Button::new((icon, label)),
        None => egui::Button::new(label),
    }
    .truncate()
    .fill(egui::Color32::TRANSPARENT)
    .with_class(theme::TINTED_CLASS)
    .min_size(egui::vec2(trigger_w, height));
    let (btn, _) = ui
        .allocate_ui_with_layout(
            egui::vec2(trigger_w, height),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_min_width(trigger_w);
                ui.set_max_width(trigger_w);
                egui::containers::menu::MenuButton::from_button(trigger).ui(ui, |ui| {
                    for id in ids {
                        let name = app.provider_name(id);
                        let row = match provider_icon(ui.ctx(), id) {
                            Some(icon) => egui::Button::selectable(id == current, (icon, name)),
                            None => egui::Button::selectable(id == current, name),
                        };
                        if ui.add(row).clicked() {
                            picked = Some(id);
                            ui.close();
                        }
                    }
                    if local_setup {
                        let name = app.provider_name(ProviderId::Local);
                        let row = match provider_icon(ui.ctx(), ProviderId::Local) {
                            Some(icon) => egui::Button::selectable(false, (icon, name)),
                            None => egui::Button::selectable(false, name),
                        };
                        if ui.add(row).clicked() {
                            open_local = true;
                            ui.close();
                        }
                    }
                })
            },
        )
        .inner;
    btn.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "");
        info.current_text_value = Some(current_name.to_owned());
        info
    });
    if picked.is_some() {
        app.home.provider_pick = picked;
    }
    if open_local {
        app.open_local_models_modal();
    }
}

/// Label colour of a provider on cards; only Claude has a theme colour of its own.
pub(super) fn provider_color(id: ProviderId) -> egui::Color32 {
    match id {
        ProviderId::Claude => theme::claude(),
        ProviderId::Antigravity
        | ProviderId::Codex
        | ProviderId::OpenCode
        | ProviderId::Grok
        | ProviderId::Copilot
        | ProviderId::Local => theme::text_muted(),
    }
}
