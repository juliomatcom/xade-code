//! The top bar: view toggle, search, scope and provider dropdowns.

use super::*;
use crate::agents::teams::{team_menu_row, TEAM_LIST_HEIGHT};
use crate::chat::composer::{effort_label, reconcile_effort, Choice, ModelPicker, Pick};
use crate::settings::background;
use crate::ui::search_select::{rule, ListRow};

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
/// Room the team and solo buttons share in the smallest window, arrows included; more would push
/// the centered toggle aside. A wider window gives them half of what it adds, up to the maximum.
const START_MIN_ROOM: f32 = 250.0;
const START_MAX_ROOM: f32 = 380.0;
/// The solo button's part of that room when both names are cut; a short team name leaves it more.
const SOLO_SHARE: f32 = 0.53;
/// Inner width of the menu of teams.
const TEAM_MENU_WIDTH: f32 = 328.0;
/// Most characters of a model's name on the solo button.
const SOLO_MODEL_CHARS: usize = 24;
/// Extra room after each start button, over the group's own spacing.
const START_GAP: f32 = 6.0;
/// Width of a start button's arrow.
const START_ARROW_WIDTH: f32 = 18.0;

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

/// The solo and team buttons, then the terminal and search actions, in one chip pill.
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
                let wider = ui.ctx().content_rect().width() - crate::MIN_WINDOW_SIZE[0];
                let room = (START_MIN_ROOM + wider / 2.0).clamp(START_MIN_ROOM, START_MAX_ROOM);
                let team = team_label(app);
                let arrow = app.next_team(app.home.scope).is_some();
                let team_width = start_width(ui, &team, false, arrow);
                // Whole points: the rest is then never a hair less than the team's uncut width.
                let solo_room = (room - team_width.min(room * (1.0 - SOLO_SHARE))).floor();
                let solo = solo_button(app, ui, inner_h, solo_room);
                ui.add_space(START_GAP);
                team_button(app, ui, &team, inner_h, room - solo);
                ui.add_space(START_GAP);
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

/// Tooltip of a button that starts workspace `ws`'s team, or the new-team dialog without one.
pub(crate) fn team_tip(app: &App, ws: Option<WorkspaceId>) -> String {
    let t = &crate::i18n::t().windows;
    let key = keymap::shortcut_text(Action::NewMultiSession);
    match app.next_team(ws) {
        Some(team) => (t.top_team_tip)(&team.name, &key),
        None => (t.top_new_team_tip)(&key),
    }
}

/// Tooltip of a button that starts saved team `id`.
pub(crate) fn named_team_tip(app: &App, id: xade_core::TeamId) -> String {
    let name = app.saved_team(id).map_or("", |team| team.name.as_str());
    (crate::i18n::t().windows.tab_team_tip)(name)
}

/// One half-and-half start button: the label starts at once, the arrow chooses what.
struct StartButton<'a> {
    icon: Option<egui::Image<'static>>,
    label: &'a str,
    /// The widest it may be, arrow included; a longer label is cut.
    max_width: f32,
    height: f32,
    enabled: bool,
    tip: String,
    off_tip: &'a str,
    /// Accessible names of the button and its arrow.
    name: &'a str,
    menu_name: &'a str,
}

impl StartButton<'_> {
    /// The widest it gets: its label uncut, within `max_width`.
    fn width(&self, ui: &egui::Ui, arrow: bool) -> f32 {
        start_width(ui, self.label, self.icon.is_some(), arrow).min(self.max_width)
    }

    /// Draws it. Returns whether the label was clicked, and the arrow's response if it has one.
    fn show(self, ui: &mut egui::Ui, arrow: bool) -> (bool, Option<egui::Response>) {
        let pad = ui.spacing().button_padding.x.min(7.0);
        let arrow_w = if arrow { START_ARROW_WIDTH } else { 0.0 };
        let width = (self.width(ui, arrow) - arrow_w).floor();
        let radius = theme::BUTTON_RADIUS;
        let (fill, stroke) = theme::selected_button(theme::active_fill(), theme::border());
        let size = egui::vec2(width, self.height);
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.spacing_mut().button_padding.x = pad;
            let button = match self.icon {
                // The name gives way, never the pencil.
                Some(icon) => egui::Button::new((
                    RichText::new(icons::NEW_SESSION),
                    icon,
                    egui::AtomExt::atom_shrink(self.label, true),
                )),
                None => egui::Button::new(icons::with(icons::NEW_SESSION, self.label)),
            }
            .truncate()
            .fill(fill)
            .stroke(stroke)
            .corner_radius(egui::CornerRadius {
                ne: if arrow { 0 } else { radius },
                se: if arrow { 0 } else { radius },
                ..egui::CornerRadius::same(radius)
            })
            .with_class(theme::TINTED_CLASS)
            .min_size(size);
            let main = ui
                .allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
                    ui.set_max_width(width);
                    ui.add_enabled(self.enabled, button)
                })
                .inner
                .on_hover_text(self.tip)
                .on_disabled_hover_text(self.off_tip);
            main.widget_info(|| {
                let mut info =
                    egui::WidgetInfo::labeled(egui::Role::Button, self.enabled, self.name);
                info.current_text_value = Some(self.label.to_owned());
                info
            });
            let arrow = arrow.then(|| {
                ui.spacing_mut().button_padding.x = 0.0;
                let arrow = egui::Button::new("")
                    .fill(fill)
                    .stroke(stroke)
                    .corner_radius(egui::CornerRadius {
                        nw: 0,
                        sw: 0,
                        ..egui::CornerRadius::same(radius)
                    })
                    .with_class(theme::TINTED_CLASS)
                    .min_size(egui::vec2(START_ARROW_WIDTH, self.height));
                let arrow = ui.add(arrow);
                controls::paint_centered_glyph(
                    ui,
                    arrow.rect,
                    icons::EXPANDED,
                    crate::settings::config::DEFAULT_FONT_SIZE - 2.0,
                    theme::text_muted(),
                );
                arrow.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, true, self.menu_name)
                });
                arrow
            });
            (main.clicked(), arrow)
        })
        .inner
    }
}

/// What a start button takes uncut: the pencil, a CLI mark, its label and its arrow.
fn start_width(ui: &egui::Ui, label: &str, mark: bool, arrow: bool) -> f32 {
    let pad = ui.spacing().button_padding.x.min(7.0);
    let text = if mark {
        let gap = ui.spacing().icon_spacing;
        button_text_width(ui, icons::NEW_SESSION)
            + button_text_width(ui, label)
            + PROVIDER_ICON_SIZE
            + 2.0 * gap
    } else {
        button_text_width(ui, &icons::with(icons::NEW_SESSION, label))
    };
    let arrow = if arrow { START_ARROW_WIDTH } else { 0.0 };
    (text + 2.0 * pad + 2.0).ceil() + arrow
}

fn button_text_width(ui: &egui::Ui, text: &str) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, theme::text())
        .size()
        .x
}

fn team_label(app: &App) -> String {
    let team = app.next_team(app.home.scope);
    let name = team.map_or(crate::i18n::t().windows.top_new_team, |team| {
        team.name.as_str()
    });
    icons::with(
        icons::MULTI,
        &crate::ui::clip(name, xade_core::MAX_TEAM_NAME_LEN),
    )
}

/// Starts the workspace's team; the arrow lists every saved team.
fn team_button(app: &mut App, ui: &mut egui::Ui, label: &str, height: f32, max_width: f32) {
    enum Chosen {
        Start(xade_core::TeamId),
        New,
        Manage,
    }
    let t = &crate::i18n::t().windows;
    let enabled = app.action_enabled(Action::NewMultiSession);
    let current_id = app.next_team(app.home.scope).map(|team| team.id);
    let mut pick = None;
    let menu = current_id.map(|current| {
        let (teams, pick) = (&app.saved_teams, &mut pick);
        move |ui: &mut egui::Ui| {
            ui.set_width(TEAM_MENU_WIDTH);
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical()
                .max_height(TEAM_LIST_HEIGHT)
                .show(ui, |ui| {
                    for team in teams.iter().filter(|team| !team.members.is_empty()) {
                        if team_menu_row(ui, team, team.id == current, enabled) {
                            *pick = Some(Chosen::Start(team.id));
                            ui.close();
                        }
                    }
                });
            rule(ui);
            let mut action = |ui: &mut egui::Ui, label: String, enabled, chosen| {
                let row = ListRow {
                    label: &label,
                    detail: None,
                    current: false,
                    highlighted: false,
                };
                if ui
                    .add_enabled_ui(enabled, |ui| row.show(ui))
                    .inner
                    .clicked()
                {
                    *pick = Some(chosen);
                    ui.close();
                }
            };
            let new = icons::with(icons::PLUS, t.top_team_menu_new);
            action(ui, new, enabled, Chosen::New);
            let manage = icons::with(icons::MULTI, t.top_team_menu_manage);
            action(ui, manage, true, Chosen::Manage);
        }
    });
    let (clicked, arrow) = StartButton {
        icon: None,
        label,
        max_width,
        height,
        enabled,
        tip: team_tip(app, app.home.scope),
        off_tip: start_off_tip(app),
        name: t.top_team,
        menu_name: t.top_team_menu,
    }
    .show(ui, menu.is_some());
    if let (Some(arrow), Some(menu)) = (arrow, menu) {
        // The model picker's frame.
        let frame = egui::Frame::new()
            .fill(theme::bg_raised())
            .stroke(egui::Stroke::new(1.0, theme::border_strong()))
            .inner_margin(6);
        let open = egui::Popup::menu(&arrow).frame(frame).show(menu).is_some();
        if !open {
            arrow.on_hover_text(t.top_team_menu);
        }
    }
    if clicked {
        app.run_action(Action::NewMultiSession);
    }
    match pick {
        Some(Chosen::Start(id)) => app.start_saved_team(id),
        Some(Chosen::New) => app.open_multi_create(),
        Some(Chosen::Manage) => app.open_teams(None, Tab::Members),
        None => {}
    }
}

/// Why nothing can start now.
fn start_off_tip(app: &App) -> &'static str {
    let t = &crate::i18n::t().windows;
    if app.home.scope.is_none() {
        t.top_select_workspace
    } else {
        t.top_no_provider
    }
}

/// A provider's CLI symbol sized for a text row, tinted like everywhere else.
pub(crate) fn provider_icon(ctx: &egui::Context, id: ProviderId) -> Option<egui::Image<'static>> {
    let tex = crate::chat::conversation::cli_symbol(ctx, id)?;
    let size = egui::vec2(PROVIDER_ICON_SIZE, PROVIDER_ICON_SIZE);
    Some(egui::Image::new((tex.id(), size)).fit_to_exact_size(size))
}

pub(super) const PROVIDER_ICON_SIZE: f32 = 16.0;

/// Starts a solo session on the last model; the arrow opens the message box's model picker, whose
/// pick is what the next click starts. Returns the button's width.
pub(super) fn solo_button(app: &mut App, ui: &mut egui::Ui, height: f32, max_width: f32) -> f32 {
    let t = &crate::i18n::t().windows;
    let ids = app.selectable_providers();
    let current = app.new_provider_of(&ids);
    let name = current.map_or(t.top_new_session, |id| app.provider_name(id));
    let models = current.map_or_else(Vec::new, |id| app.provider_models(id));
    let (model_id, effort) =
        current.map_or_else(Default::default, |id| app.next_model(id, &models));
    let model = models
        .iter()
        .find(|m| m.id == model_id)
        .map_or(model_id.as_str(), |m| m.label.as_str());
    let label = match model {
        "" => name.to_owned(),
        model => crate::ui::clip(model, SOLO_MODEL_CHARS),
    };
    let efforts = current.map_or_else(Vec::new, |id| app.effort_levels_in(id, &models, &model_id));
    let effort = reconcile_effort(effort, &efforts);
    let mut starts = vec![name];
    if !model.is_empty() {
        starts.push(model);
    }
    if effort != xade_core::Effort::Default {
        starts.push(effort_label(effort));
    }
    let button = StartButton {
        icon: current.and_then(|id| provider_icon(ui.ctx(), id)),
        label: &label,
        max_width,
        height,
        enabled: app.action_enabled(Action::NewSession),
        tip: (t.top_solo_tip)(
            &starts.join(" \u{b7} "),
            &keymap::shortcut_text(Action::NewSession),
        ),
        off_tip: start_off_tip(app),
        name: t.top_new_session,
        menu_name: t.top_solo_menu,
    };
    let width = button.width(ui, current.is_some());
    let (clicked, arrow) = button.show(ui, current.is_some());
    if clicked {
        app.new_session();
    }
    let (Some(provider), Some(arrow)) = (current, arrow) else {
        return width;
    };
    let choices = || {
        // A Local still to set up is listed with no models, for its way to the setup screen.
        let setup = app.local.is_some() && !ids.contains(&ProviderId::Local);
        let listed = ids.iter().copied();
        listed
            .chain(setup.then_some(ProviderId::Local))
            .map(|id| Choice {
                provider: id,
                name: app.provider_name(id),
                models: app.provider_models(id),
            })
            .collect()
    };
    let picker = ModelPicker {
        id: egui::Id::unique("solo_model"),
        provider,
        provider_name: name,
        models: &models,
        model_id: &model_id,
        effort,
        efforts: &efforts,
        model_locked: false,
        choices: &choices,
        switch_blocked: None,
        switching: false,
        tip: "",
    };
    if !picker.is_open(ui) {
        arrow.clone().on_hover_text(t.top_solo_menu);
    }
    let (to, model_id) = match picker.show_from(ui, &arrow) {
        Some(Pick::Model(model)) => (provider, model),
        Some(Pick::Switch { provider, model_id }) => (provider, model_id),
        Some(Pick::Effort(effort)) => {
            app.pick_solo((provider, model_id, effort));
            return width;
        }
        Some(Pick::ManageLocal) => {
            app.open_local_models_modal();
            return width;
        }
        None => return width,
    };
    let effort = reconcile_effort(effort, &app.model_effort_levels(to, &model_id));
    app.pick_solo((to, model_id, effort));
    width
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
