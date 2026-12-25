//! The bar on top of every pane: its tab pills, the new-session button and the window menu.

use egui::{pos2, vec2, Align, Color32, Id, Layout, Rect, Sense, UiBuilder};
use xade_core::{ProviderId, SessionStatus};

use super::layout::{PaneId, SplitDir};
use super::WindowKind;
use crate::settings::keymap::{self, Action};
use crate::settings::theme;
use crate::ui::controls;
use crate::ui::icons;

pub const TAB_BAR_HEIGHT: f32 = 36.0;
const TAB_HEIGHT: f32 = 28.0;
const TAB_GAP: f32 = 2.0;
const TAB_INSET: f32 = 6.0;
const TAB_MAX_WIDTH: f32 = 180.0;
const TAB_MIN_WIDTH: f32 = 64.0;
const BUTTON: f32 = 22.0;
const PAD: f32 = 8.0;
const CLOSE: f32 = 16.0;
const ICON: f32 = 12.0;

/// What a tab shows before its title.
#[derive(Clone, Debug)]
pub enum TabIcon {
    Session {
        status: SessionStatus,
        provider: Option<ProviderId>,
    },
    Multi {
        status: SessionStatus,
    },
    Editor {
        dirty: bool,
        glyph: &'static str,
    },
    Terminal,
    Guide,
    Database,
    Usage,
    Git,
    ChangesReview,
    Preview,
}

#[derive(Clone, Debug)]
pub struct TabInfo {
    pub kind: WindowKind,
    pub title: String,
    pub icon: TabIcon,
    /// Tooltip and accessible label of the tab's close button.
    pub close_tip: &'static str,
}

pub struct TabBarState<'a> {
    pub tabs: &'a [TabInfo],
    pub active: usize,
    pub pane_id: PaneId,
    pub collapsed: bool,
    pub maximized: bool,
    /// The `+` button can start a session.
    pub can_new_session: bool,
}

#[derive(Default)]
pub struct TabBarOut {
    pub activate: Option<usize>,
    pub close_tab: Option<WindowKind>,
    pub close_window: bool,
    pub new_session: bool,
    pub maximize: bool,
    pub collapse: bool,
    /// Move a tab into a window of its own (`None`: toward the pane's default side).
    pub move_tab: Option<(WindowKind, Option<SplitDir>)>,
    /// Close every tab but this one.
    pub close_others: Option<WindowKind>,
    /// A tab was grabbed: a drag of it starts.
    pub drag_start: Option<WindowKind>,
    /// The bar's own rect, and the visible tabs' (index, rect), for drop targets.
    pub bar: Option<Rect>,
    pub tab_rects: Vec<(usize, Rect)>,
    /// Where the bar has controls: pressing there never starts moving the window.
    pub zones: Vec<Rect>,
}

/// Width a tab takes for its title, before the bar's room shrinks it.
fn natural_width(ui: &egui::Ui, tab: &TabInfo) -> f32 {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(tab.title.clone(), font, Color32::PLACEHOLDER);
    PAD + ICON + 6.0 + galley.size().x + 6.0 + CLOSE + 4.0
}

/// First tab to draw so that the active one is visible when they do not all fit.
fn first_visible(widths: &[f32], gap: f32, active: usize, room: f32) -> usize {
    let mut first = 0;
    while first < active
        && widths[first..=active].iter().sum::<f32>() + gap * (active - first) as f32 > room
    {
        first += 1;
    }
    first
}

/// Draws the bar into `ui` (a full-width strip of `TAB_BAR_HEIGHT`).
pub fn show(ui: &mut egui::Ui, state: &TabBarState) -> TabBarOut {
    let t = &crate::i18n::t().windows;
    let mut out = TabBarOut::default();
    let bar = ui.max_rect();
    out.bar = Some(bar);
    let base = Id::unique(("tab_bar", state.pane_id));
    // No fill of its own: the pane's rounded frame shows through, so the top corners stay round.
    // Under everything else: the bar's own right-click menu.
    let background = ui.interact(bar, base.with("bar"), Sense::click());

    // The window menu button at the right edge.
    let controls_w = BUTTON + PAD;
    let controls_rect = Rect::from_min_max(
        pos2(bar.right() - controls_w, bar.top()),
        pos2(bar.right() - PAD / 2.0, bar.bottom()),
    );
    out.zones.push(controls_rect);
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(controls_rect)
            .layout(Layout::right_to_left(Align::Center)),
        |ui| {
            let resp = menu_dots_button(ui, base.with("win_menu"), t.win_menu);
            egui::Popup::menu(&resp).show(|ui| window_menu(ui, state, &mut out));
        },
    );

    // Tabs, then the new-session button, in the room left of the menu button.
    let plus_w = BUTTON + 4.0;
    let strip_right = controls_rect.left() - 4.0;
    let start_x = bar.left() + TAB_INSET;
    let room = (strip_right - start_x - plus_w).max(0.0);
    let naturals: Vec<f32> = state
        .tabs
        .iter()
        .map(|tab| natural_width(ui, tab).clamp(TAB_MIN_WIDTH, TAB_MAX_WIDTH))
        .collect();
    let gaps = TAB_GAP * state.tabs.len().saturating_sub(1) as f32;
    let total: f32 = naturals.iter().sum::<f32>() + gaps;
    let widths: Vec<f32> = if total > room && !naturals.is_empty() {
        let each = ((room - gaps) / naturals.len() as f32).clamp(TAB_MIN_WIDTH, TAB_MAX_WIDTH);
        naturals.iter().map(|w| w.min(each)).collect()
    } else {
        naturals
    };
    let active = state.active.min(state.tabs.len().saturating_sub(1));
    let first = first_visible(&widths, TAB_GAP, active, room);
    let tabs_right = strip_right - plus_w;
    let mut x = start_x;
    let mut last_right = bar.left();
    for (i, tab) in state.tabs.iter().enumerate().skip(first) {
        let w = widths[i];
        if x + w > tabs_right + 0.5 {
            break;
        }
        let rect = Rect::from_min_size(pos2(x, bar.top()), vec2(w, bar.height()));
        last_right = x + w;
        x += w + TAB_GAP;
        out.zones.push(rect);
        out.tab_rects.push((i, rect));
        tab_ui(ui, base, state, tab, i, i == active, rect, &mut out);
    }
    if state.can_new_session || !state.tabs.is_empty() {
        let rect = Rect::from_min_size(
            pos2(last_right + 4.0, bar.top() + (bar.height() - BUTTON) / 2.0),
            vec2(BUTTON, BUTTON),
        );
        out.zones.push(rect);
        ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
            let resp = ui.add_enabled_ui(state.can_new_session, |ui| {
                controls::window_button(ui, icons::PLUS, t.menu_new_session, "")
            });
            if resp.inner.clicked() {
                out.new_session = true;
            }
        });
    }

    background.context_menu(|ui| window_menu(ui, state, &mut out));
    out
}

/// The bar's window menu button: three small stacked dots (a vertical ellipsis) on a ghost square,
/// opening the same menu as the bar's right-click.
fn menu_dots_button(ui: &mut egui::Ui, id: Id, tip: &str) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(BUTTON), egui::Sense::hover());
    let resp = ui.interact(rect, id, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let radius = egui::CornerRadius::same(theme::BUTTON_RADIUS);
        let down = resp.is_pointer_button_down_on();
        let fill = if down {
            theme::active_fill()
        } else if resp.hovered() {
            theme::bg_hover()
        } else {
            Color32::TRANSPARENT
        };
        let painter = ui.painter();
        painter.rect_filled(rect, radius, fill);
        if resp.has_focus() {
            painter.rect_stroke(
                rect,
                radius,
                egui::Stroke::new(1.0, theme::accent()),
                egui::StrokeKind::Inside,
            );
        }
        crate::ui::controls::paint_menu_dots(painter, rect.center());
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    resp.on_hover_text(tip)
}

/// The bar's right-click menu and the `⋯` button's menu.
fn window_menu(ui: &mut egui::Ui, state: &TabBarState, out: &mut TabBarOut) {
    let t = &crate::i18n::t().windows;
    let max_label = if state.maximized {
        t.win_restore
    } else {
        t.win_maximize
    };
    let max_btn =
        egui::Button::new(max_label).shortcut_text(keymap::shortcut_text(Action::Maximize));
    if ui.add(max_btn).clicked() {
        out.maximize = true;
        ui.close();
    }
    let col_label = if state.collapsed {
        t.win_expand
    } else {
        t.win_collapse
    };
    if ui.button(col_label).clicked() {
        out.collapse = true;
        ui.close();
    }
    let close_btn =
        egui::Button::new(t.win_close).shortcut_text(keymap::shortcut_text(Action::CloseWindow));
    if ui.add(close_btn).clicked() {
        out.close_window = true;
        ui.close();
    }
}

#[allow(clippy::too_many_arguments)]
fn tab_ui(
    ui: &mut egui::Ui,
    base: Id,
    state: &TabBarState,
    tab: &TabInfo,
    index: usize,
    active: bool,
    rect: Rect,
    out: &mut TabBarOut,
) {
    // Dragging a tab never moves the window (Sense::drag), and middle click closes it.
    let resp = ui.interact(rect, base.with(("tab", tab.kind)), Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, active, &tab.title));
    let hovered = ui.rect_contains_pointer(rect);
    tab_menu(&resp, state, tab, index, out);
    let needs_approval = matches!(
        &tab.icon,
        TabIcon::Multi {
            status: SessionStatus::NeedsApproval,
        }
    );
    let pill = Rect::from_min_size(
        pos2(rect.left(), rect.center().y - TAB_HEIGHT / 2.0),
        vec2(rect.width(), TAB_HEIGHT),
    );
    let fill = if needs_approval {
        theme::warn_bg()
    } else if active {
        theme::active_fill()
    } else if hovered {
        theme::active_fill().gamma_multiply(0.5)
    } else {
        Color32::TRANSPARENT
    };
    let painter = ui.painter();
    if fill != Color32::TRANSPARENT {
        painter.rect_filled(pill, theme::CHIP_RADIUS, fill);
    }
    let center_y = pill.center().y;
    let mut x = pill.left() + PAD;
    let icon_rect = Rect::from_center_size(pos2(x + ICON / 2.0, center_y), vec2(ICON, ICON));
    paint_icon(ui, &tab.icon, icon_rect, active);
    x += ICON + 6.0;
    let text_right = pill.right() - (CLOSE + 8.0);
    let (color, label) = if needs_approval {
        (theme::warn(), tab.title.clone())
    } else {
        (
            if active {
                theme::text()
            } else {
                theme::text_muted()
            },
            tab.title.clone(),
        )
    };
    let font = egui::TextStyle::Body.resolve(ui.style());
    let mut job = egui::text::LayoutJob::simple_singleline(label, font, color);
    job.wrap.max_width = (text_right - x).max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('\u{2026}');
    let galley = ui.painter().layout_job(job);
    let pos = pos2(x, center_y - galley.size().y / 2.0);
    ui.painter().galley(pos, galley, color);

    // The close x shows on the active or hovered tab; its width stays reserved either way.
    if active || hovered {
        let close = Rect::from_center_size(
            pos2(pill.right() - CLOSE / 2.0 - 4.0, center_y),
            vec2(CLOSE, CLOSE),
        );
        out.zones.push(close);
        let r = ui.interact(close, base.with(("close", tab.kind)), Sense::click());
        if r.hovered() {
            ui.painter().rect_filled(close, 4.0, theme::bg_hover());
        }
        let glyph_color = if r.hovered() {
            theme::text()
        } else {
            theme::text_muted()
        };
        controls::paint_centered_glyph(ui, close, icons::CLOSE, 10.0, glyph_color);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tab.close_tip));
        if r.on_hover_text(tab.close_tip).clicked() {
            out.close_tab = Some(tab.kind);
            return;
        }
    }
    if resp.middle_clicked() {
        out.close_tab = Some(tab.kind);
    } else if resp.clicked() || resp.drag_started() {
        out.activate = Some(index);
    }
    if resp.drag_started_by(egui::PointerButton::Primary) {
        out.drag_start = Some(tab.kind);
    }
}

/// The tab's right-click menu.
fn tab_menu(
    resp: &egui::Response,
    state: &TabBarState,
    tab: &TabInfo,
    index: usize,
    out: &mut TabBarOut,
) {
    let t = &crate::i18n::t().windows;
    let several = state.tabs.len() > 1;
    resp.context_menu(|ui| {
        if ui
            .add_enabled(several, egui::Button::new(t.tab_move_new_window))
            .clicked()
        {
            out.move_tab = Some((tab.kind, None));
            ui.close();
        }
        if ui
            .add_enabled(several, egui::Button::new(t.tab_split_right))
            .clicked()
        {
            out.move_tab = Some((tab.kind, Some(SplitDir::Right)));
            ui.close();
        }
        if ui
            .add_enabled(several, egui::Button::new(t.tab_split_down))
            .clicked()
        {
            out.move_tab = Some((tab.kind, Some(SplitDir::Down)));
            ui.close();
        }
        ui.separator();
        if ui.button(t.tab_close).clicked() {
            out.close_tab = Some(tab.kind);
            ui.close();
        }
        if ui
            .add_enabled(several, egui::Button::new(t.tab_close_others))
            .clicked()
        {
            out.activate = Some(index);
            out.close_others = Some(tab.kind);
            ui.close();
        }
    });
}

fn paint_icon(ui: &mut egui::Ui, icon: &TabIcon, rect: Rect, active: bool) {
    let muted = if active {
        theme::text()
    } else {
        theme::text_muted()
    };
    let dot = |ui: &egui::Ui, status: &SessionStatus| {
        let color = match status {
            SessionStatus::Streaming => theme::indicator_active(),
            SessionStatus::NeedsApproval => theme::indicator_warn(),
            SessionStatus::Error(_) => theme::indicator_danger(),
            _ => theme::indicator_idle(),
        };
        if *status == SessionStatus::Streaming {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(66));
        }
        ui.painter().circle_filled(rect.center(), 3.5, color);
    };
    match icon {
        TabIcon::Session { status, provider } => {
            match provider.and_then(|p| crate::chat::conversation::cli_symbol(ui.ctx(), p)) {
                Some(tex) => {
                    egui::Image::new(&tex)
                        .fit_to_exact_size(rect.size())
                        .paint_at(ui, rect);
                    // The status rides on the symbol's corner.
                    let corner = Rect::from_center_size(rect.right_bottom(), vec2(6.0, 6.0));
                    ui.painter()
                        .circle_filled(corner.center(), 3.0, theme::bg_app());
                    let small = Rect::from_center_size(corner.center(), vec2(5.0, 5.0));
                    let color = match status {
                        SessionStatus::Streaming => theme::indicator_active(),
                        SessionStatus::NeedsApproval => theme::indicator_warn(),
                        SessionStatus::Error(_) => theme::indicator_danger(),
                        _ => theme::indicator_idle(),
                    };
                    ui.painter().circle_filled(small.center(), 2.5, color);
                }
                None => dot(ui, status),
            }
        }
        TabIcon::Multi { status } => dot(ui, status),
        TabIcon::Editor { dirty, glyph } => {
            if *dirty {
                ui.painter()
                    .circle_filled(rect.center(), 3.5, theme::indicator_active());
            } else {
                controls::paint_centered_glyph(ui, rect, glyph, ICON, muted);
            }
        }
        TabIcon::Terminal => controls::paint_centered_glyph(ui, rect, icons::TERMINAL, ICON, muted),
        TabIcon::Guide => controls::paint_centered_glyph(ui, rect, icons::GUIDE, ICON, muted),
        TabIcon::Database => controls::paint_centered_glyph(ui, rect, icons::DATABASE, ICON, muted),
        TabIcon::Usage => controls::paint_centered_glyph(ui, rect, icons::USAGE, ICON, muted),
        TabIcon::Git => controls::paint_centered_glyph(ui, rect, icons::GIT_BRANCH, ICON, muted),
        TabIcon::ChangesReview | TabIcon::Preview => {
            controls::paint_centered_glyph(ui, rect, icons::CHANGES_REVIEW, ICON, muted);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_active_tab_stays_visible_when_tabs_overflow() {
        let widths = [100.0; 6];
        assert_eq!(first_visible(&widths, 2.0, 0, 250.0), 0);
        assert_eq!(first_visible(&widths, 2.0, 1, 250.0), 0);
        assert_eq!(first_visible(&widths, 2.0, 2, 250.0), 1);
        assert_eq!(first_visible(&widths, 2.0, 5, 250.0), 4);
        assert_eq!(first_visible(&widths, 2.0, 5, 50.0), 5);
    }
}
