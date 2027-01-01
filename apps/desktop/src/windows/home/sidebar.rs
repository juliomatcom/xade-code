//! The sidebar, the app menu and the origin filter.

use std::collections::HashSet;
use std::path::Path;

use super::*;
use crate::settings::background;
use crate::ui::{effects, theme_swatch};

const PROJECT_ROW_HEIGHT: f32 = 30.0;
const SESSION_ROW_HEIGHT: f32 = 42.0;
/// Room for the two start buttons of an expanded project.
const NEW_BUTTONS_RESERVE: f32 = 58.0;
const COLLAPSE_BUTTON_RESERVE: f32 = 36.0;
/// A CLI symbol in a session row.
const CLI_MARK: f32 = 14.0;

pub fn sidebar(app: &mut App, ui: &mut egui::Ui) -> egui::Rect {
    let frame = panel_frame(12);
    let max_w = (ui.available_width() * 0.4).max(SIDEBAR_MIN);
    let width = app.sidebar_width.clamp(SIDEBAR_MIN, max_w);
    let response = egui::Panel::left("sidebar")
        .frame(frame)
        .show_separator_line(false)
        .resizable(false)
        .exact_size(width)
        .show(ui, |ui| {
            let panel = ui.max_rect() + frame.inner_margin;
            background::paint_sidebar(ui, panel);
            let effect = effects::begin(ui, effects::Kind::Sidebar, panel, theme::PANE_RADIUS);
            ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    sidebar_header(app, ui);
                    let rows: Vec<(WorkspaceId, PathBuf, String, usize)> = app
                        .home
                        .workspaces
                        .iter()
                        .filter(|w| w.is_open)
                        .map(|w| {
                            let name = w.display_name.clone();
                            (w.id, w.root_path.clone(), name, app.live_count(w.id))
                        })
                        .collect();
                    let selected_file = focused_file(app);
                    egui::ScrollArea::vertical()
                        .id_salt("workspaces")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 3.0;
                            for (id, root, name, live) in &rows {
                                project_header(app, ui, *id, root, name, *live);
                                match app.home.sidebar_tab {
                                    SidebarTab::Sessions => {
                                        if app.home.sidebar_expanded.contains(id) {
                                            sessions_body(app, ui, *id);
                                        }
                                    }
                                    SidebarTab::Files => {
                                        if app.tree.is_expanded(root) {
                                            let mut actions = Vec::new();
                                            let changed = app.git_changed.get(root);
                                            let scrolled = file_tree::show(
                                                ui,
                                                &app.tree,
                                                root,
                                                1,
                                                changed,
                                                selected_file.as_deref(),
                                                &mut actions,
                                            );
                                            if scrolled {
                                                app.tree.clear_scroll();
                                            }
                                            for action in actions {
                                                app.tree_action(action);
                                            }
                                        }
                                    }
                                }
                            }
                        });
                });
            });
            effects::end(ui, effect);
        });
    response.response.rect
}

/// Row 1: the Sessions | Files pill on the left, add folder and hide arrow on the right,
/// over a hairline. Returns the pill, add-folder and toggle rects.
pub(super) fn sidebar_header(app: &mut App, ui: &mut egui::Ui) -> [egui::Rect; 3] {
    let t = &crate::i18n::t().windows;
    let rects = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let tabs = sidebar_tab_pill(app, ui);
            let (add, hide) = ui
                .with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let hide = sidebar_toggle(app, ui, icons::PREV, t.sidebar_hide).rect;
                    let add = add_folder_button(app, ui).rect;
                    (add, hide)
                })
                .inner;
            [tabs, add, hide]
        })
        .inner;
    ui.add_space(4.0);
    let (line, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(line, egui::CornerRadius::ZERO, theme::border());
    ui.add_space(4.0);
    rects
}

/// The Sessions | Files segmented pill in a rounded `bg_app` frame.
fn sidebar_tab_pill(app: &mut App, ui: &mut egui::Ui) -> egui::Rect {
    let t = &crate::i18n::t().windows;
    let labels = [
        icons::with(icons::OPEN_SESSION, t.sidebar_tab_sessions),
        icons::with(icons::FOLDER, t.sidebar_tab_files),
    ];
    let tabs = [SidebarTab::Sessions, SidebarTab::Files];
    let selected = tabs
        .iter()
        .position(|tab| *tab == app.home.sidebar_tab)
        .unwrap_or(0);
    let font = egui::TextStyle::Button.resolve(ui.style());
    let pad_x = 7.0;
    let gap = 2.0;
    let outer_pad = 2.0;
    let height = 26.0;
    let widths: Vec<f32> = labels
        .iter()
        .map(|label| {
            ui.painter()
                .layout_no_wrap(label.clone(), font.clone(), theme::text_muted())
                .size()
                .x
                + 2.0 * pad_x
        })
        .collect();
    let width = widths.iter().sum::<f32>() + gap + 2.0 * outer_pad;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let painter = ui.painter().clone();
    let radius = egui::CornerRadius::same(theme::BUTTON_RADIUS);
    painter.rect_filled(rect, radius, theme::glass(theme::bg_app()));
    painter.rect_stroke(
        rect,
        radius,
        egui::Stroke::new(1.0, theme::border()),
        egui::StrokeKind::Inside,
    );
    let base_id = ui.next_auto_id();
    let inner_h = height - 2.0 * outer_pad;
    let mut x = rect.left() + outer_pad;
    let mut picked = None;
    for (i, label) in labels.iter().enumerate() {
        let segment = egui::Rect::from_min_size(
            egui::pos2(x, rect.top() + outer_pad),
            egui::vec2(widths[i], inner_h),
        );
        x += widths[i] + gap;
        let resp = ui.interact(segment, base_id.with(i), egui::Sense::click());
        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, true, i == selected, label.as_str())
        });
        if i == selected {
            let (fill, outline) = theme::selected_button(theme::active_fill(), theme::border());
            painter.rect_filled(segment, radius, fill);
            painter.rect_stroke(segment, radius, outline, egui::StrokeKind::Inside);
        } else if resp.hovered() {
            painter.rect_filled(segment, radius, theme::bg_hover());
        }
        let color = if i == selected {
            theme::text()
        } else {
            theme::text_muted()
        };
        let galley = painter.layout_no_wrap(label.clone(), font.clone(), color);
        painter.galley(segment.center() - galley.size() / 2.0, galley, color);
        if resp.clicked() {
            picked = Some(tabs[i]);
        }
    }
    if let Some(tab) = picked {
        app.home.sidebar_tab = tab;
    }
    rect
}

/// A crisp isometric workspace cube: a hexagon with a Y from its center to the two top
/// corners and the bottom corner.
fn paint_workspace_cube(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let center = rect.center();
    let radius = (rect.width().min(rect.height()) * 0.5 - 0.75).max(1.0);
    let dx = radius * 0.866;
    let dy = radius * 0.5;
    let top = egui::pos2(center.x, center.y - radius);
    let top_right = egui::pos2(center.x + dx, center.y - dy);
    let bottom_right = egui::pos2(center.x + dx, center.y + dy);
    let bottom = egui::pos2(center.x, center.y + radius);
    let bottom_left = egui::pos2(center.x - dx, center.y + dy);
    let top_left = egui::pos2(center.x - dx, center.y - dy);
    painter.add(egui::Shape::closed_line(
        vec![top, top_right, bottom_right, bottom, bottom_left, top_left],
        egui::Stroke::new(1.25, color),
    ));
    for end in [top_left, top_right, bottom] {
        painter.add(egui::Shape::line(
            vec![center, end],
            egui::Stroke::new(1.1, color),
        ));
    }
}

fn truncated_galley(
    painter: &egui::Painter,
    text: &str,
    font: egui::FontId,
    color: egui::Color32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_width.max(0.0));
    painter.layout_job(job)
}

fn row_icon_button(ui: &mut egui::Ui, glyph: &str, tip: &str, a11y_label: &str) -> egui::Response {
    let size = egui::Vec2::splat(22.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered() || resp.is_pointer_button_down_on();
        if hovered {
            let fill = if resp.is_pointer_button_down_on() {
                theme::bg_selected()
            } else {
                theme::bg_hover()
            };
            ui.painter()
                .rect_filled(rect, egui::CornerRadius::same(theme::BUTTON_RADIUS), fill);
        }
        let color = if hovered {
            theme::ok()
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
    let resp = resp.on_hover_text(tip);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, a11y_label));
    resp
}

enum ProjectMenu {
    NewSession,
    NewMulti,
    Tree(TreeAction),
    Memory,
    Close,
}

fn project_header(
    app: &mut App,
    ui: &mut egui::Ui,
    id: WorkspaceId,
    root: &Path,
    name: &str,
    live: usize,
) {
    let t = &crate::i18n::t().windows;
    let display_name = if live > 0 {
        format!("{name}  ({live})")
    } else {
        name.to_string()
    };
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), PROJECT_ROW_HEIGHT),
        egui::Sense::click(),
    );
    let tab = app.home.sidebar_tab;
    let expanded = match tab {
        SidebarTab::Sessions => app.home.sidebar_expanded.contains(&id),
        SidebarTab::Files => app.tree.is_expanded(root),
    };
    let highlighted = app.home.scope == Some(id);
    effects::mark(
        ui,
        effects::Kind::Project,
        rect,
        theme::BUTTON_RADIUS,
        highlighted,
    );
    let painter = ui.painter().clone().with_clip_rect(rect);
    if highlighted {
        painter.rect_filled(
            rect,
            egui::CornerRadius::same(theme::BUTTON_RADIUS),
            theme::bg_row_selected(),
        );
    } else if resp.hovered() {
        painter.rect_filled(
            rect,
            egui::CornerRadius::same(theme::BUTTON_RADIUS),
            theme::bg_hover(),
        );
    }

    let chevron = if expanded {
        icons::EXPANDED
    } else {
        icons::COLLAPSED
    };
    let icon_size = crate::settings::config::DEFAULT_FONT_SIZE;
    let chevron_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 15.0, rect.center().y),
        egui::vec2(14.0, 14.0),
    );
    controls::paint_centered_glyph(ui, chevron_rect, chevron, icon_size, theme::text_muted());
    let mut x = rect.left() + 25.0;
    if tab == SidebarTab::Sessions {
        if app.workspace_has_running(id) {
            let spinner_rect = egui::Rect::from_center_size(
                egui::pos2(x + 4.5, rect.center().y),
                egui::vec2(9.0, 9.0),
            );
            crate::ui::paint_spinner_in(&painter, spinner_rect, theme::indicator_spinner());
            x += 9.0 + 6.0;
        } else {
            let cube_rect = egui::Rect::from_center_size(
                egui::pos2(x + 7.0, rect.center().y),
                egui::vec2(14.0, 14.0),
            );
            let color = if highlighted {
                theme::ok()
            } else {
                theme::text_muted()
            };
            paint_workspace_cube(&painter, cube_rect, color);
            x += 14.0 + 6.0;
        }
    } else {
        let folder = if expanded {
            icons::FOLDER_OPEN
        } else {
            icons::FOLDER
        };
        let folder_rect = egui::Rect::from_center_size(
            egui::pos2(x + 7.0, rect.center().y),
            egui::vec2(14.0, 14.0),
        );
        controls::paint_centered_glyph(ui, folder_rect, folder, icon_size, theme::text_muted());
        x += 14.0 + 6.0;
    }

    let right_reserve = if expanded {
        match tab {
            SidebarTab::Sessions => NEW_BUTTONS_RESERVE,
            SidebarTab::Files if app.tree.has_expanded() => COLLAPSE_BUTTON_RESERVE,
            SidebarTab::Files => 0.0,
        }
    } else {
        0.0
    };
    let name_width = (rect.right() - right_reserve - 6.0 - x).max(0.0);
    if name_width > 4.0 {
        let font = egui::TextStyle::Body.resolve(ui.style());
        let color = theme::text();
        let galley = truncated_galley(&painter, &display_name, font, color, name_width);
        let pos = egui::pos2(x, rect.center().y - galley.size().y / 2.0);
        painter.galley(pos, galley, color);
    }
    let row_a11y = icons::with(chevron, &display_name);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &row_a11y));

    let mut control_clicked = false;
    let mut new_session_clicked = false;
    let mut new_team_clicked = false;
    if expanded {
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::right_to_left(Align::Center)),
        );
        child.add_space(6.0);
        match tab {
            SidebarTab::Sessions => {
                // Right to left: the solo button ends up left of the team one, as in the top bar.
                child.spacing_mut().item_spacing.x = 2.0;
                let tip = team_tip(app, Some(id));
                let name = app.next_team(Some(id)).map_or_else(
                    || t.top_new_team.to_owned(),
                    |team| (t.tab_team_tip)(&team.name),
                );
                if row_icon_button(&mut child, icons::MULTI, &tip, &name).clicked() {
                    new_team_clicked = true;
                    control_clicked = true;
                }
                let tip = format!(
                    "{} ({})",
                    t.top_new_session,
                    keymap::shortcut_text(Action::NewSession)
                );
                let button =
                    row_icon_button(&mut child, icons::NEW_SESSION, &tip, t.top_new_session);
                if button.clicked() {
                    new_session_clicked = true;
                    control_clicked = true;
                }
            }
            SidebarTab::Files => {
                if app.tree.has_expanded() {
                    let button = collapse_tree_button(app, &mut child);
                    if button.clicked() {
                        control_clicked = true;
                    }
                }
            }
        }
    }

    let can_start = app.new_provider().is_some();
    let can_multi = !app.selectable_providers().is_empty();
    let mut menu_action: Option<ProjectMenu> = None;
    resp.context_menu(|ui| {
        let tree = &crate::i18n::t().workspace;
        let new = ui.add_enabled(
            can_start,
            egui::Button::new(icons::with(icons::NEW_SESSION, t.top_new_session))
                .shortcut_text(keymap::shortcut_text(Action::NewSession)),
        );
        if new.clicked() {
            menu_action = Some(ProjectMenu::NewSession);
            ui.close();
        }
        let multi = ui.add_enabled(
            can_multi,
            egui::Button::new(icons::with(icons::MULTI, t.menu_new_multi_session))
                .shortcut_text(keymap::shortcut_text(Action::NewMultiSession)),
        );
        if multi.clicked() {
            menu_action = Some(ProjectMenu::NewMulti);
            ui.close();
        }
        let tree_here = &crate::i18n::t().workspace;
        if ui
            .button(icons::with(icons::TERMINAL, tree_here.tree_open_terminal))
            .clicked()
        {
            menu_action = Some(ProjectMenu::Tree(TreeAction::OpenTerminal(
                root.to_path_buf(),
            )));
            ui.close();
        }
        ui.separator();
        if tab == SidebarTab::Files {
            if ui
                .button(icons::with(icons::NEW_FILE, tree.tree_new_file))
                .clicked()
            {
                menu_action = Some(ProjectMenu::Tree(TreeAction::NewFile(root.to_path_buf())));
                ui.close();
            }
            if ui
                .button(icons::with(icons::ADD_DIR, tree.tree_new_folder))
                .clicked()
            {
                menu_action = Some(ProjectMenu::Tree(TreeAction::NewFolder(root.to_path_buf())));
                ui.close();
            }
            if ui
                .button(icons::with(icons::PASTE, tree.tree_paste))
                .clicked()
            {
                menu_action = Some(ProjectMenu::Tree(TreeAction::Paste(root.to_path_buf())));
                ui.close();
            }
            ui.separator();
        }
        if ui
            .button(icons::with(icons::FOLDER_OPEN, t.sidebar_view_in_explorer))
            .clicked()
        {
            menu_action = Some(ProjectMenu::Tree(TreeAction::Reveal(root.to_path_buf())));
            ui.close();
        }
        if ui
            .button(icons::with(icons::DIFF_REVIEW, t.sidebar_git_changes))
            .clicked()
        {
            menu_action = Some(ProjectMenu::Tree(TreeAction::GitChanges(
                root.to_path_buf(),
            )));
            ui.close();
        }
        if ui
            .button(icons::with(icons::MEMORY, t.sidebar_memory))
            .clicked()
        {
            menu_action = Some(ProjectMenu::Memory);
            ui.close();
        }
        ui.separator();
        if ui
            .button(icons::with(icons::CLOSE, t.sidebar_close_workspace))
            .clicked()
        {
            menu_action = Some(ProjectMenu::Close);
            ui.close();
        }
    });

    if new_session_clicked {
        set_scope(app, Some(id));
        app.home.sidebar_expanded.insert(id);
        app.new_session_in(id);
        return;
    }
    if new_team_clicked {
        menu_action = Some(ProjectMenu::NewMulti);
    }
    if let Some(action) = menu_action {
        match action {
            ProjectMenu::NewSession => {
                set_scope(app, Some(id));
                app.home.sidebar_expanded.insert(id);
                app.new_session_in(id);
            }
            ProjectMenu::NewMulti => {
                set_scope(app, Some(id));
                app.home.sidebar_expanded.insert(id);
                app.run_action(Action::NewMultiSession);
            }
            ProjectMenu::Tree(action) => app.tree_action(action),
            ProjectMenu::Memory => {
                let place = crate::agents::memory::Place {
                    workspace_id: id,
                    cwd: root.to_path_buf(),
                    worktree: None,
                    team: None,
                };
                app.open_memory(MemoryScope::Workspace, Some(place));
            }
            ProjectMenu::Close => app.close_workspace(id),
        }
        return;
    }
    if !control_clicked && resp.clicked() {
        match tab {
            SidebarTab::Sessions => {
                if expanded {
                    app.home.sidebar_expanded.remove(&id);
                    app.home.sidebar_recent_shown.remove(&id);
                    set_scope(app, Some(id));
                } else {
                    app.home.sidebar_expanded.insert(id);
                    set_scope(app, Some(id));
                    app.refresh_sidebar_sessions(id);
                }
            }
            SidebarTab::Files => {
                app.toggle_dir(root);
                set_scope(app, Some(id));
            }
        }
    }
}

fn live_session_card(vm: &crate::app::SessionVm) -> SessionCard {
    let s = &vm.session;
    SessionCard {
        target: xade_store::CardTarget::Session(s.id),
        workspace_id: s.workspace_id,
        title: s.title.clone(),
        preview_snippet: s.preview_snippet.clone(),
        model_id: s.model_id.clone(),
        updated_at: s.updated_at,
        origin: s.origin,
        excerpt: None,
        provider_session_id: s.provider_session_id.clone(),
        provider_id: s.provider_id,
        members: Vec::new(),
        team_id: None,
        schedule_status: s.schedule_status,
        archived: s.archived,
    }
}

fn live_multi_card(app: &App, mvm: &crate::windows::multi::MultiSessionVm) -> SessionCard {
    let members: Vec<xade_core::MultiMemberBadge> = mvm
        .member_ids
        .iter()
        .filter_map(|sid| app.sessions.get(sid))
        .map(|vm| xade_core::MultiMemberBadge {
            provider_id: vm.session.provider_id,
            handle: vm.session.agent_handle.clone().unwrap_or_default(),
            model_id: vm.session.model_id.clone(),
        })
        .collect();
    let provider_id = members
        .first()
        .map_or(ProviderId::Claude, |member| member.provider_id);
    SessionCard {
        target: xade_store::CardTarget::Multi(mvm.multi.id),
        workspace_id: mvm.multi.workspace_id,
        title: mvm.multi.title.clone(),
        preview_snippet: mvm.multi.preview_snippet.clone(),
        model_id: String::new(),
        updated_at: mvm.multi.updated_at,
        origin: SessionOrigin::Xade,
        excerpt: None,
        provider_session_id: None,
        provider_id,
        members,
        team_id: mvm.multi.team_id,
        schedule_status: None,
        archived: mvm.multi.archived,
    }
}

fn sidebar_cards_for(app: &App, ws_id: WorkspaceId) -> Vec<SessionCard> {
    let mut seen: HashSet<xade_store::CardTarget> = HashSet::new();
    let mut cards = Vec::new();
    let mut live: Vec<SessionCard> = app
        .sessions
        .values()
        .filter(|vm| {
            vm.session.multi_session_id.is_none()
                && vm.session.workspace_id == ws_id
                && !vm.session.archived
        })
        .map(live_session_card)
        .chain(
            app.multi_sessions
                .values()
                .filter(|mvm| mvm.multi.workspace_id == ws_id && !mvm.multi.archived)
                .map(|mvm| live_multi_card(app, mvm)),
        )
        .collect();
    live.sort_by_key(|card| std::cmp::Reverse(card.updated_at));
    for card in live {
        if seen.insert(card.target) {
            cards.push(card);
        }
    }
    for card in app
        .home
        .sidebar_sessions
        .get(&ws_id)
        .into_iter()
        .flatten()
        .filter(|card| !card.archived)
    {
        if seen.insert(card.target) {
            cards.push(card.clone());
        }
    }
    cards
}

fn card_streaming(app: &App, card: &SessionCard) -> bool {
    match card.target {
        xade_store::CardTarget::Session(id) => app
            .sessions
            .get(&id)
            .is_some_and(|vm| vm.shown_status() == SessionStatus::Streaming),
        xade_store::CardTarget::Multi(id) => app.sessions.values().any(|vm| {
            vm.session.multi_session_id == Some(id) && vm.shown_status() == SessionStatus::Streaming
        }),
    }
}

fn card_needs_approval(app: &App, card: &SessionCard) -> bool {
    match card.target {
        xade_store::CardTarget::Session(id) => app
            .sessions
            .get(&id)
            .is_some_and(|vm| vm.shown_status() == SessionStatus::NeedsApproval),
        xade_store::CardTarget::Multi(id) => app.sessions.values().any(|vm| {
            vm.session.multi_session_id == Some(id)
                && vm.shown_status() == SessionStatus::NeedsApproval
        }),
    }
}

fn rename_edit_id(target: xade_store::CardTarget) -> egui::Id {
    egui::Id::unique(("sidebar_rename", target.uuid()))
}

fn sidebar_section_header(ui: &mut egui::Ui, text: &str) {
    let color = theme::text_muted();
    let font = egui::TextStyle::Small.resolve(ui.style());
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    if let Some(section) = job.sections.first_mut() {
        section.format.extra_letter_spacing = 0.7;
    }
    let galley = ui.painter().layout_job(job);
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), galley.size().y),
        egui::Sense::hover(),
    );
    ui.painter().galley(rect.left_top(), galley, color);
}

fn card_window_kind(card: &SessionCard) -> WindowKind {
    match card.target {
        xade_store::CardTarget::Session(id) => WindowKind::Session(id),
        xade_store::CardTarget::Multi(id) => WindowKind::MultiSession(id),
    }
}

pub(super) fn sessions_body(app: &mut App, ui: &mut egui::Ui, ws_id: WorkspaceId) {
    let t = &crate::i18n::t().windows;
    let cards = sidebar_cards_for(app, ws_id);
    if cards.is_empty() {
        return;
    }
    let (open_cards, mut recent_cards): (Vec<_>, Vec<_>) = cards
        .into_iter()
        .partition(|card| app.layout.pane_of(card_window_kind(card)).is_some());
    // A closed session that still works or waits for an approval is never behind Show more.
    let busy = |card: &SessionCard| card_streaming(app, card) || card_needs_approval(app, card);
    recent_cards.sort_by_cached_key(|card| (!busy(card), std::cmp::Reverse(card.updated_at)));
    let busy_count = recent_cards.iter().take_while(|card| busy(card)).count();
    let shown = app.home.recent_shown(ws_id).max(busy_count);
    let has_more = recent_cards.len() > shown;
    recent_cards.truncate(shown);
    let top = ui.cursor().top();
    let left = ui.cursor().left();
    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: 14,
            right: 2,
            top: 0,
            bottom: 0,
        })
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            if !open_cards.is_empty() {
                sidebar_section_header(ui, t.sidebar_section_open);
                for card in &open_cards {
                    session_row(app, ui, card);
                }
                if !recent_cards.is_empty() {
                    ui.add_space(2.0);
                    let (line, _) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 1.0),
                        egui::Sense::hover(),
                    );
                    ui.painter()
                        .rect_filled(line, egui::CornerRadius::ZERO, theme::border());
                    ui.add_space(2.0);
                    sidebar_section_header(ui, t.sidebar_section_recent);
                }
            }
            for card in &recent_cards {
                session_row(app, ui, card);
            }
            if has_more {
                let more = t.sidebar_show_more;
                let clicked = ui
                    .vertical_centered(|ui| {
                        row_icon_button(ui, icons::EXPANDED, more, more).clicked()
                    })
                    .inner;
                if clicked {
                    app.home
                        .sidebar_recent_shown
                        .insert(ws_id, shown + SIDEBAR_RECENT_STEP);
                    app.refresh_sidebar_sessions(ws_id);
                }
            }
        });
    let bottom = ui.cursor().top();
    if bottom > top {
        let guide_x = left + 5.0;
        ui.painter().rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(guide_x, top + 3.0),
                egui::pos2(guide_x + 1.0, bottom - 2.0),
            ),
            egui::CornerRadius::ZERO,
            theme::accent().gamma_multiply(0.35),
        );
    }
}

enum CardMenu {
    Open,
    OpenInNewWindow,
    Rename,
    Archive,
    Delete,
}

fn session_row(app: &mut App, ui: &mut egui::Ui, card: &SessionCard) {
    let t = &crate::i18n::t().windows;
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), SESSION_ROW_HEIGHT),
        egui::Sense::click(),
    );
    let kind = card_window_kind(card);
    let focused = app.focused() == Some(kind);
    let is_open = app.layout.pane_of(kind).is_some();
    effects::mark(
        ui,
        effects::Kind::Session,
        rect,
        theme::BUTTON_RADIUS,
        focused,
    );
    let painter = ui.painter().clone().with_clip_rect(rect);
    let radius = egui::CornerRadius::same(theme::BUTTON_RADIUS);
    if focused {
        painter.rect_filled(rect, radius, theme::active_fill());
        painter.rect_stroke(
            rect,
            radius,
            egui::Stroke::new(1.0, theme::border()),
            egui::StrokeKind::Inside,
        );
    } else if is_open {
        let fill = if resp.hovered() {
            theme::bg_hover()
        } else {
            theme::active_fill().gamma_multiply(0.55)
        };
        painter.rect_filled(rect, radius, fill);
    } else if resp.hovered() {
        painter.rect_filled(rect, radius, theme::bg_hover());
    }
    if focused || is_open {
        let tick = egui::Rect::from_min_max(
            egui::pos2(rect.left(), rect.top() + 6.0),
            egui::pos2(rect.left() + 2.2, rect.bottom() - 6.0),
        );
        let tick_color = if focused {
            if theme::mode() == theme::Mode::Light {
                theme::accent_fill()
            } else {
                theme::accent_hover()
            }
        } else {
            theme::border_strong()
        };
        painter.rect_filled(tick, egui::CornerRadius::same(1), tick_color);
    }

    let body_font = egui::TextStyle::Body.resolve(ui.style());
    let small_font = egui::TextStyle::Small.resolve(ui.style());
    let small_h = painter
        .layout_no_wrap("Ag".into(), small_font.clone(), theme::text_muted())
        .size()
        .y;
    let body_h = painter
        .layout_no_wrap("Ag".into(), body_font.clone(), theme::text())
        .size()
        .y;
    let inner_left = rect.left() + 8.0;
    let inner_right = rect.right() - 8.0;
    let total_h = body_h + 2.0 + small_h;
    let top = rect.top() + ((rect.height() - total_h) * 0.5).max(3.0);
    let line1_y = top + body_h * 0.5;
    let line2_y = top + body_h + 2.0 + small_h * 0.5;

    let streaming = card_streaming(app, card);
    let mut title_x = inner_left;
    if streaming {
        let spinner_rect = egui::Rect::from_center_size(
            egui::pos2(inner_left + 4.5, line1_y),
            egui::vec2(9.0, 9.0),
        );
        crate::ui::paint_spinner_in(&painter, spinner_rect, theme::indicator_spinner());
        title_x += 14.0;
    }

    let renaming = app
        .home
        .sidebar_renaming
        .as_ref()
        .is_some_and(|(target, _)| *target == card.target);
    let line1_right = inner_right;
    if renaming {
        let edit_id = rename_edit_id(card.target);
        let edit_rect = egui::Rect::from_min_max(
            egui::pos2(title_x, line1_y - 10.0),
            egui::pos2(line1_right, line1_y + 10.0),
        );
        let mut cancel = false;
        let mut commit = None;
        if let Some((_, text)) = app.home.sidebar_renaming.as_mut() {
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(edit_rect)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            let edit = child.add(
                egui::TextEdit::singleline(text)
                    .id(edit_id)
                    .font(body_font.clone())
                    .desired_width(edit_rect.width()),
            );
            let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            if escape {
                cancel = true;
                edit.surrender_focus();
            } else if edit.lost_focus() || (edit.has_focus() && enter) {
                commit = Some(text.clone());
                if enter {
                    edit.surrender_focus();
                }
            }
        }
        if cancel {
            app.home.sidebar_renaming = None;
        } else if let Some(title) = commit {
            app.commit_sidebar_rename(card.target, title);
        }
    } else {
        let fallback = if card.multi_id().is_some() {
            t.home_new_multi_session
        } else {
            t.session_untitled
        };
        let title = if card.title.is_empty() {
            fallback
        } else {
            card.title.as_str()
        };
        let color = if streaming || focused || is_open {
            theme::text()
        } else {
            theme::text_muted()
        };
        let width = (line1_right - title_x).max(0.0);
        if width > 4.0 {
            let galley = truncated_galley(&painter, title, body_font.clone(), color, width);
            painter.galley(
                egui::pos2(title_x, line1_y - galley.size().y / 2.0),
                galley,
                color,
            );
        }
    }
    // Line 2: provider icons, saved team or approval note, and the date on the right.
    let date_text = relative_time(card.updated_at);
    let date_galley = painter.layout_no_wrap(date_text, small_font.clone(), theme::text_muted());
    let date_left = inner_right - date_galley.size().x;
    painter.galley(
        egui::pos2(date_left, line2_y - date_galley.size().y / 2.0),
        date_galley,
        theme::text_muted(),
    );
    let content_right = date_left - 6.0;
    let mut x = inner_left;
    let providers: Vec<ProviderId> = if card.multi_id().is_some() {
        let mut ids: Vec<ProviderId> = card
            .members
            .iter()
            .take(5)
            .map(|member| member.provider_id)
            .collect();
        if ids.is_empty() {
            ids.push(card.provider_id);
        }
        ids
    } else {
        vec![card.provider_id]
    };
    for pid in providers {
        if x + CLI_MARK > content_right {
            break;
        }
        let icon_rect = egui::Rect::from_min_size(
            egui::pos2(x, line2_y - CLI_MARK / 2.0),
            egui::Vec2::splat(CLI_MARK),
        );
        if let Some(tex) = crate::chat::conversation::cli_symbol(ui.ctx(), pid) {
            egui::Image::new(&tex).paint_at(ui, icon_rect);
        }
        x += CLI_MARK + 3.5;
    }
    let available = (content_right - x).max(0.0);
    let team_name = card
        .team_id
        .and_then(|id| app.saved_team(id))
        .map(|team| team.name.clone());
    if let Some(name) = team_name {
        if available > 8.0 {
            let color = theme::text_muted();
            let galley = truncated_galley(&painter, &name, small_font.clone(), color, available);
            painter.galley(
                egui::pos2(x, line2_y - galley.size().y / 2.0),
                galley,
                color,
            );
        }
    } else if card_needs_approval(app, card) && available > 8.0 {
        let color = theme::warn();
        painter.circle_filled(egui::pos2(x + 2.5, line2_y), 2.5, theme::indicator_warn());
        x += 8.0;
        let width = (content_right - x).max(0.0);
        if width > 8.0 {
            let galley = truncated_galley(
                &painter,
                t.sidebar_approval,
                small_font.clone(),
                color,
                width,
            );
            painter.galley(
                egui::pos2(x, line2_y - galley.size().y / 2.0),
                galley,
                color,
            );
        }
    }

    let can_rename = card.origin == SessionOrigin::Xade;
    let delete_enabled = card.origin == SessionOrigin::Xade && app.running_for(card).is_none();
    let archived = card.archived;
    let mut menu_action: Option<CardMenu> = None;
    resp.context_menu(|ui| {
        if ui
            .button(icons::with(icons::OPEN_SESSION, t.sidebar_open))
            .clicked()
        {
            menu_action = Some(CardMenu::Open);
            ui.close();
        }
        if ui
            .button(icons::with(icons::TILE, t.sidebar_open_in_new_window))
            .clicked()
        {
            menu_action = Some(CardMenu::OpenInNewWindow);
            ui.close();
        }
        if ui
            .add_enabled(
                can_rename,
                egui::Button::new(icons::with(icons::RENAME, t.sidebar_rename)),
            )
            .clicked()
        {
            menu_action = Some(CardMenu::Rename);
            ui.close();
        }
        ui.separator();
        let archive_label = if archived {
            t.sidebar_unarchive
        } else {
            t.sidebar_archive
        };
        if ui
            .button(icons::with(icons::ARCHIVE, archive_label))
            .clicked()
        {
            menu_action = Some(CardMenu::Archive);
            ui.close();
        }
        let delete_button = egui::Button::new(
            RichText::new(icons::with(icons::TRASH, t.sidebar_delete)).color(theme::danger()),
        );
        if ui.add_enabled(delete_enabled, delete_button).clicked() {
            menu_action = Some(CardMenu::Delete);
            ui.close();
        }
    });

    let title_text = if card.title.is_empty() {
        if card.multi_id().is_some() {
            t.home_new_multi_session.to_string()
        } else {
            t.session_untitled.to_string()
        }
    } else {
        card.title.clone()
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &title_text));
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);

    if let Some(action) = menu_action {
        match action {
            CardMenu::Open => app.request_open(card, false),
            CardMenu::OpenInNewWindow => {
                app.request_new_window(None);
                app.request_open(card, false);
                if app.pending_open.is_none() {
                    app.pending_new_window = None;
                }
            }
            CardMenu::Rename => {
                app.home.sidebar_renaming = Some((card.target, card.title.clone()));
                let edit_id = rename_edit_id(card.target);
                ui.memory_mut(|memory| memory.request_focus(edit_id));
            }
            CardMenu::Archive => app.set_archived(card.target, !card.archived),
            CardMenu::Delete => app.request_delete(card),
        }
    } else if resp.clicked() {
        app.request_open(card, false);
    }
}

/// Side of the icon buttons.
const ICON_BUTTON: f32 = 26.0;

/// A square icon button of the sidebar actions row. Painted by hand so the glyph's ink, not its
/// advance box, is centered (carets and arrows sit off-center in their font box).
fn icon_button(ui: &mut egui::Ui, glyph: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::Vec2::splat(ICON_BUTTON), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let enabled = ui.is_enabled();
        // A flat ghost button: a soft fill on hover, a firmer one while pressed (never the
        // accent fill other buttons use), and an accent outline for keyboard focus.
        if enabled && (resp.is_pointer_button_down_on() || resp.hovered() || resp.has_focus()) {
            let fill = if resp.is_pointer_button_down_on() {
                theme::bg_selected()
            } else {
                theme::bg_hover()
            };
            ui.painter()
                .rect_filled(rect, egui::CornerRadius::same(theme::BUTTON_RADIUS), fill);
        }
        if enabled && resp.has_focus() {
            ui.painter().rect_stroke(
                rect,
                egui::CornerRadius::same(theme::BUTTON_RADIUS),
                egui::Stroke::new(1.0, theme::accent()),
                egui::StrokeKind::Inside,
            );
        }
        let color = if enabled {
            theme::text()
        } else {
            theme::text_muted().gamma_multiply(0.65)
        };
        crate::ui::controls::paint_centered_glyph(
            ui,
            rect,
            glyph,
            crate::settings::config::DEFAULT_FONT_SIZE,
            color,
        );
    }
    resp
}

/// The header button that adds a folder as a workspace, like the menu's Add directory.
pub(super) fn add_folder_button(app: &mut App, ui: &mut egui::Ui) -> egui::Response {
    let t = &crate::i18n::t().windows;
    let resp = icon_button(ui, icons::ADD_DIR).on_hover_text(t.menu_add_directory);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, t.menu_add_directory));
    if resp.clicked() {
        app.add_directory();
    }
    resp
}

/// The button that collapses every expanded folder in the sidebar file tree.
pub(super) fn collapse_tree_button(app: &mut App, ui: &mut egui::Ui) -> egui::Response {
    let t = &crate::i18n::t().windows;
    let enabled = app.tree.has_expanded();
    let tip = (t.sidebar_collapse_tree_tip)(&keymap::shortcut_text(Action::CollapseTree));
    let resp = ui
        .add_enabled_ui(enabled, |ui| icon_button(ui, icons::COLLAPSE_TREE))
        .inner
        .on_hover_text(&tip)
        .on_disabled_hover_text(&tip);
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, enabled, t.sidebar_collapse_tree)
    });
    if resp.clicked() {
        app.collapse_file_tree();
    }
    resp
}

/// The focused window's file, as the sidebar tree spells it: the one row it marks. Other open
/// files and any file while Home is shown stay unmarked.
pub(super) fn focused_file(app: &App) -> Option<PathBuf> {
    if app.view != View::Workspace {
        return None;
    }
    let WindowKind::Editor(id) = app.focused()? else {
        return None;
    };
    let path = app.editors.map.get(&id)?.path.as_deref()?;
    Some(file_tree::normalize_lexical(path))
}

/// The arrow that hides the sidebar, or shows it again from the collapsed strip.
pub(super) fn sidebar_toggle(
    app: &mut App,
    ui: &mut egui::Ui,
    arrow: &str,
    tip: &str,
) -> egui::Response {
    let tip = format!("{tip} ({})", keymap::shortcut_text(Action::ToggleSidebar));
    let resp = icon_button(ui, arrow).on_hover_text(&tip);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &tip));
    if resp.clicked() {
        app.set_sidebar_visible(!app.sidebar_visible);
    }
    resp
}

/// The sidebar's rounded panel, inset from the window's edge on the canvas. The outer margin is
/// not painted by the panel: the canvas painted under every panel shows through it.
fn panel_frame(inner: i8) -> egui::Frame {
    egui::Frame::new()
        .fill(theme::bg_sidebar())
        .corner_radius(theme::PANE_RADIUS)
        .inner_margin(egui::Margin::same(inner))
        .outer_margin(egui::Margin {
            left: 12,
            right: 0,
            top: 4,
            bottom: 4,
        })
}

fn rail_tab_button(ui: &mut egui::Ui, glyph: &str, tip: &str, active: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::Vec2::splat(ICON_BUTTON), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let radius = egui::CornerRadius::same(theme::BUTTON_RADIUS);
        if active {
            ui.painter()
                .rect_filled(rect, radius, theme::bg_row_selected());
        } else if resp.hovered() || resp.is_pointer_button_down_on() {
            ui.painter().rect_filled(rect, radius, theme::bg_hover());
        }
        if resp.has_focus() {
            ui.painter().rect_stroke(
                rect,
                radius,
                egui::Stroke::new(1.0, theme::accent()),
                egui::StrokeKind::Inside,
            );
        }
        let color = if active {
            theme::accent()
        } else {
            theme::text()
        };
        crate::ui::controls::paint_centered_glyph(
            ui,
            rect,
            glyph,
            crate::settings::config::DEFAULT_FONT_SIZE,
            color,
        );
    }
    let resp = resp.on_hover_text(tip);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    resp
}

/// The thin strip left of the central area while the sidebar is hidden, holding the arrow
/// that brings it back, tab shortcuts and Add Directory.
pub fn sidebar_collapsed(app: &mut App, ui: &mut egui::Ui) -> egui::Rect {
    let t = &crate::i18n::t().windows;
    let frame = egui::Frame::new()
        .fill(theme::bg_sidebar())
        .corner_radius(theme::PANE_RADIUS)
        .stroke(egui::Stroke::new(1.0, theme::border()))
        // With the border and the outer margin, 5 is all that leaves the buttons inside the
        // rail's 50 points; more pushes the right border out of the panel.
        .inner_margin(egui::Margin {
            left: 5,
            right: 5,
            top: 10,
            bottom: 10,
        })
        .outer_margin(egui::Margin {
            left: 12,
            right: 0,
            top: 4,
            bottom: 4,
        });
    egui::Panel::left("sidebar_collapsed")
        .frame(frame)
        .show_separator_line(false)
        .resizable(false)
        .exact_size(50.0)
        .show(ui, |ui| {
            background::paint_sidebar(ui, ui.max_rect() + frame.inner_margin);
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                sidebar_toggle(app, ui, icons::NEXT, t.sidebar_show);
                let (line, _) = ui.allocate_exact_size(egui::vec2(22.0, 1.0), egui::Sense::hover());
                ui.painter()
                    .rect_filled(line, egui::CornerRadius::ZERO, theme::border());
                let sessions_active = app.home.sidebar_tab == SidebarTab::Sessions;
                let sessions = rail_tab_button(
                    ui,
                    icons::OPEN_SESSION,
                    t.sidebar_tab_sessions,
                    sessions_active,
                );
                if sessions.clicked() {
                    app.home.sidebar_tab = SidebarTab::Sessions;
                    app.set_sidebar_visible(true);
                }
                let files_active = app.home.sidebar_tab == SidebarTab::Files;
                let files = rail_tab_button(ui, icons::FOLDER, t.sidebar_tab_files, files_active);
                if files.clicked() {
                    app.home.sidebar_tab = SidebarTab::Files;
                    app.set_sidebar_visible(true);
                }
                add_folder_button(app, ui);
            });
        })
        .response
        .rect
}

/// Forces a refresh of every provider's sessions; shows progress while it runs.
pub(super) fn refresh_button(app: &mut App, ui: &mut egui::Ui) {
    let t = &crate::i18n::t().windows;
    let busy = app.home.importing;
    let label = if busy {
        t.sidebar_refreshing
    } else {
        t.sidebar_refresh
    };
    let resp = ui
        .add_enabled(!busy, egui::Button::new(icons::with(icons::RETRY, label)))
        .on_hover_text(t.sidebar_refresh_tip);
    if resp.clicked() {
        app.refresh_sessions();
    }
}

/// The top-left menu: every app action (its shortcut beside it), the theme, settings and the
/// help dialogs.
pub(super) fn app_menu(app: &mut App, ui: &mut egui::Ui) {
    let w = &crate::i18n::t().windows;
    let resp =
        super::top_bar::ghost_icon(ui, icons::MENU, icons::MENU, false).on_hover_text(w.menu_tip);
    egui::Popup::menu(&resp).show(|ui| {
        if ui
            .button(icons::with(icons::ADD_DIR, w.menu_add_directory))
            .clicked()
        {
            app.add_directory();
        }
        ui.menu_button(icons::with(icons::NEW_SESSION, w.menu_sessions), |ui| {
            action_item(app, ui, w.menu_new_session, Action::NewSession);
            if ui
                .add_enabled(
                    app.action_enabled(Action::NewSession),
                    egui::Button::new(w.menu_new_session_window),
                )
                .clicked()
            {
                app.request_new_window(None);
                app.run_action(Action::NewSession);
            }
            action_item(app, ui, w.menu_new_multi_session, Action::NewMultiSession);
            action_item(app, ui, w.menu_new_terminal, Action::NewTerminal);
            action_item(app, ui, w.menu_open_session, Action::OpenPicker);
            action_item(app, ui, w.menu_search_sessions, Action::SearchSessions);
            if ui.button(w.menu_refresh_sessions).clicked() {
                app.refresh_sessions();
            }
            ui.separator();
            action_item(app, ui, w.menu_stop_turn, Action::Stop);
            action_item(app, ui, w.menu_toggle_auto, Action::ToggleAuto);
            let has_target = !app.checks_targets().is_empty();
            if ui
                .add_enabled(has_target, egui::Button::new(w.menu_toggle_checks))
                .clicked()
            {
                app.toggle_checks();
            }
            action_item(app, ui, w.menu_toggle_voice, Action::ToggleVoice);
            ui.separator();
            focused_session_items(app, ui);
        });
        ui.menu_button(icons::with(icons::FILE, w.menu_files), |ui| {
            action_item(app, ui, w.menu_new_file, Action::NewFile);
            action_item(app, ui, w.menu_open_file, Action::OpenFile);
            action_item(app, ui, w.menu_open_file_by_name, Action::QuickOpen);
            action_item(app, ui, w.menu_reveal_in_sidebar, Action::RevealInSidebar);
            action_item(app, ui, w.menu_collapse_file_tree, Action::CollapseTree);
            ui.separator();
            action_item(app, ui, w.menu_save, Action::Save);
            action_item(app, ui, w.menu_save_as, Action::SaveAs);
        });
        if ui
            .button(icons::with(icons::GIT_BRANCH, w.menu_git))
            .clicked()
        {
            app.open_git_window();
            ui.close();
        }
        if ui
            .button(icons::with(icons::CHANGES_REVIEW, w.menu_changes_review))
            .clicked()
        {
            app.open_changes_review();
            ui.close();
        }
        ui.menu_button(icons::with(icons::WORKSPACE, w.menu_view), |ui| {
            action_item(app, ui, w.menu_home_workspace, Action::ToggleView);
            action_item(app, ui, w.menu_toggle_sidebar, Action::ToggleSidebar);
            action_item(app, ui, w.menu_find_in_window, Action::Find);
            let git = ui.add_enabled(
                app.active_dir().is_some(),
                egui::Button::new(w.menu_git_changes),
            );
            if git.clicked() {
                app.open_git_changes();
                ui.close();
            }
            ui.separator();
            action_item(app, ui, w.menu_retile, Action::Retile);
            action_item(app, ui, w.menu_maximize_restore, Action::Maximize);
            action_item(app, ui, w.menu_next_window, Action::NextWindow);
            action_item(app, ui, w.menu_prev_window, Action::PrevWindow);
            action_item(app, ui, w.menu_close_window, Action::CloseWindow);
            ui.separator();
            action_item(app, ui, w.menu_zoom_in, Action::ZoomIn);
            action_item(app, ui, w.menu_zoom_out, Action::ZoomOut);
            action_item(app, ui, w.menu_zoom_reset, Action::ZoomReset);
        });
        ui.menu_button(icons::with(icons::MEMORY, w.sidebar_memory), |ui| {
            if ui.button(w.menu_global_memory).clicked() {
                app.open_memory(MemoryScope::Global, None);
                ui.close();
            }
            let workspace = app.memory_workspace();
            let button = egui::Button::new(w.menu_workspace_memory);
            let response = ui.add_enabled(workspace.is_some(), button);
            if response.clicked() {
                app.open_memory(MemoryScope::Workspace, workspace);
                ui.close();
            }
            response.on_disabled_hover_text(w.menu_workspace_memory_tip);
            let team = app.focused_team();
            let button = egui::Button::new(w.menu_team_memory);
            let response = ui.add_enabled(team.is_some(), button);
            if response.clicked() {
                app.open_teams(team, Tab::Memory);
                ui.close();
            }
            response.on_disabled_hover_text(w.menu_team_memory_tip);
        });
        if ui.button(icons::with(icons::MULTI, w.menu_teams)).clicked() {
            app.open_teams(app.focused_team(), Tab::Members);
            ui.close();
        }
        let schedules = crate::i18n::t().schedules.menu_item;
        if ui.button(icons::with(icons::SCHEDULE, schedules)).clicked() {
            app.open_schedules_modal();
            ui.close();
        }
        let local_btn = match provider_icon(ui.ctx(), ProviderId::Local) {
            Some(icon) => egui::Button::image_and_text(icon, w.menu_local_models),
            None => egui::Button::new(w.menu_local_models),
        };
        if ui
            .add(local_btn)
            .on_hover_text(w.menu_local_models_tip)
            .clicked()
        {
            app.open_local_models = true;
            ui.close();
        }
        ui.menu_button(icons::with(icons::THEME, w.menu_theme), |ui| {
            for mode in theme::Mode::ALL {
                // Listed once there is one: until then it would look like Dark.
                if mode == theme::Mode::Custom
                    && app.config.theme_mode != mode
                    && app.config.theme_custom == theme::Palette::preset(mode)
                {
                    continue;
                }
                // Painted from the mode's own colors, never applied here: a switch rebuilds the
                // font atlas behind the loading overlay, so only a click does it.
                let palette = app.config.palette_of(mode);
                let swatch = egui::Atom::paint(theme_swatch::SWATCH_SIZE, |ui, args| {
                    let rect =
                        egui::Rect::from_center_size(args.rect.center(), theme_swatch::SWATCH_SIZE);
                    theme_swatch::paint_swatch(ui.painter(), rect, palette);
                });
                let row = ui.radio(app.config.theme_mode == mode, (swatch, mode.label()));
                let row = row.on_hover_ui(|ui| {
                    let picture = app.theme_preview_picture(ui.ctx(), palette);
                    let (rect, _) =
                        ui.allocate_exact_size(theme_swatch::PREVIEW_SIZE, egui::Sense::hover());
                    theme_swatch::paint_preview(ui.painter(), rect, palette, picture.as_ref());
                });
                if row.clicked() {
                    app.set_theme_mode(mode);
                    ui.close();
                }
            }
            ui.separator();
            if ui
                .button(icons::with(icons::WHATS_NEW, w.menu_theme_ai))
                .clicked()
            {
                app.open_ai_settings(None);
                ui.close();
            }
        });
        let t = &crate::i18n::t().settings;
        ui.menu_button(t.language, |ui| {
            let choices = std::iter::once((None, t.language_auto))
                .chain(crate::i18n::Locale::ALL.map(|l| (Some(l), l.label())));
            for (language, label) in choices {
                if ui.radio(app.config.language == language, label).clicked() {
                    app.set_language(language);
                    ui.close();
                }
            }
        });
        ui.separator();
        action_item(
            app,
            ui,
            &icons::with(icons::SETTINGS, w.menu_settings),
            Action::OpenSettings,
        );
        if ui
            .button(icons::with(icons::WHATS_NEW, w.menu_configure_ai))
            .clicked()
        {
            app.open_ai_settings(None);
            ui.close();
        }
        if ui.button(icons::with(icons::MIC, w.menu_voice)).clicked() {
            app.open_voice_setup();
            ui.close();
        }
        if ui
            .button(icons::with(icons::RETRY, w.menu_restore_settings))
            .on_hover_text(w.top_restore_settings_tip)
            .clicked()
        {
            app.restore_default_settings();
        }
        if ui
            .button(icons::with(icons::FILE, w.menu_export_backup))
            .on_hover_text(w.menu_export_backup_tip)
            .clicked()
        {
            app.export_backup();
            ui.close();
        }
        if ui
            .button(icons::with(icons::FOLDER_OPEN, w.menu_import_backup))
            .on_hover_text(w.menu_import_backup_tip)
            .clicked()
        {
            app.import_backup();
            ui.close();
        }
        action_item(
            app,
            ui,
            &icons::with(icons::SHORTCUTS, w.menu_shortcuts),
            Action::Shortcuts,
        );
        ui.separator();
        if ui
            .button(icons::with(icons::USAGE, crate::i18n::t().usage.title))
            .clicked()
        {
            app.open_usage();
            ui.close();
        }
        if ui
            .button(icons::with(icons::STATUS, w.menu_status))
            .clicked()
        {
            app.status_open = true;
        }
        if ui
            .button(icons::with(icons::DATABASE, w.menu_database))
            .clicked()
        {
            app.open_database();
            ui.close();
        }
        if ui
            .button(icons::with(icons::GUIDE, w.menu_setup_guide))
            .clicked()
        {
            app.open_guide();
        }
        if ui.button(icons::with(icons::HELP, w.menu_help)).clicked() {
            app.help_open = true;
        }
        if ui
            .button(icons::with(icons::WHATS_NEW, w.menu_whats_new))
            .clicked()
        {
            app.whats_new.open = true;
        }
        if ui
            .button(icons::with(icons::REMOTE_RELAY, w.menu_remote_relay))
            .on_hover_text(w.top_remote_relay_tip)
            .clicked()
        {
            app.remote.open = true;
        }
        if ui
            .button(icons::with(icons::SUPPORT, w.menu_support))
            .clicked()
        {
            app.support_open = true;
        }
        if ui.button(icons::with(icons::ABOUT, w.menu_about)).clicked() {
            app.about_open = true;
        }
        ui.separator();
        if ui.button(icons::with(icons::EXIT, w.menu_exit)).clicked() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    });
}

/// A menu row for `action`: its shortcut on the right, greyed out while it would do nothing.
pub(super) fn action_item(app: &mut App, ui: &mut egui::Ui, label: &str, action: Action) {
    let button = egui::Button::new(label).shortcut_text(keymap::shortcut_text(action));
    if ui.add_enabled(app.action_enabled(action), button).clicked() {
        app.run_action(action);
    }
}

/// Fork and Continue as Multi-Session for the focused session; both are disabled, with the
/// reason as a tip, when no session is focused or it cannot do either now.
fn focused_session_items(app: &mut App, ui: &mut egui::Ui) {
    let w = &crate::i18n::t().windows;
    let targets = app.selectable_providers();
    let focused = app.focused_session();
    let vm = focused.and_then(|id| app.sessions.get(&id));
    let fork_why = vm.and_then(|vm| crate::windows::session::fork_blocker(vm, &targets));
    let multi_why = vm.and_then(|vm| crate::windows::session::multi_blocker(vm, &targets));
    let has_session = vm.is_some();
    let mut fork = None;
    let resp = ui
        .add_enabled_ui(has_session && fork_why.is_none(), |ui| {
            ui.menu_button(icons::with(icons::FORK, w.menu_fork_session), |ui| {
                fork = crate::windows::session::fork_targets_menu(ui, &app.providers, &targets);
            })
            .response
        })
        .inner;
    if let Some(tip) = fork_why {
        resp.on_disabled_hover_text(tip);
    }
    let promote = ui.add_enabled(
        has_session && multi_why.is_none(),
        egui::Button::new(icons::with(icons::MULTI, w.menu_promote_multi)),
    );
    let promote_clicked = promote.clicked();
    if let Some(tip) = multi_why {
        promote.on_disabled_hover_text(tip);
    }
    if let (Some(id), Some(target)) = (focused, fork) {
        app.fork_session(id, target);
    }
    if let (Some(id), true) = (focused, promote_clicked) {
        app.open_promote_multi(id);
        ui.close();
    }
}

pub(crate) fn origin_label(o: SessionOrigin) -> &'static str {
    match o {
        SessionOrigin::Xade => "Xade",
        SessionOrigin::ClaudeCode => "Claude Code",
        SessionOrigin::Codex => "Codex",
    }
}

/// Small outlined tag naming where a session was created.
pub fn origin_badge(ui: &mut egui::Ui, origin: SessionOrigin) {
    let color = match origin {
        SessionOrigin::Xade => theme::accent(),
        SessionOrigin::ClaudeCode => theme::claude(),
        SessionOrigin::Codex => theme::text_muted(),
    };
    crate::ui::controls::badge(ui, origin_label(origin), color);
}

pub(super) fn origin_filter(app: &mut App, ui: &mut egui::Ui) {
    let t = &crate::i18n::t().windows;
    let mut picked = None;
    ui.horizontal(|ui| {
        for (label, value) in [
            (t.sidebar_origin_all, None),
            ("Xade", Some(SessionOrigin::Xade)),
            ("Claude Code", Some(SessionOrigin::ClaudeCode)),
            ("Codex", Some(SessionOrigin::Codex)),
        ] {
            if ui
                .selectable_label(app.home.origin == value, label)
                .clicked()
            {
                picked = Some(value);
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            refresh_button(app, ui);
            home_search_box(app, ui);
        });
    });
    if let Some(origin) = picked.filter(|o| *o != app.home.origin) {
        app.home.origin = origin;
        app.home.page = 0;
        app.refresh_cards();
    }
}

fn home_search_box(app: &mut App, ui: &mut egui::Ui) {
    let t = &crate::i18n::t().windows;
    let shortcut = keymap::shortcut_text(Action::SearchSessions);
    let hint_w = if shortcut.is_empty() {
        0.0
    } else {
        ui.painter()
            .layout_no_wrap(
                shortcut.clone(),
                egui::TextStyle::Small.resolve(ui.style()),
                theme::text_muted(),
            )
            .size()
            .x
    };
    let pad = 8.0;
    let gap = 6.0;
    let field_w = (ui.available_width() - 12.0).clamp(120.0, 260.0);
    let edit_w = (field_w
        - 2.0 * pad
        - if shortcut.is_empty() {
            0.0
        } else {
            hint_w + gap
        })
    .max(40.0);
    let resp = egui::Frame::new()
        .fill(theme::glass(theme::bg_raised()))
        .corner_radius(theme::CARD_RADIUS)
        .inner_margin(egui::Margin::symmetric(8, 4))
        .show(ui, |ui| {
            // `with_layout` would claim the whole row and stretch the frame past `field_w`.
            let inner = egui::vec2(field_w - 2.0 * pad, ui.available_height());
            ui.allocate_ui_with_layout(inner, Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = gap;
                let resp = ui
                    .add(
                        egui::TextEdit::singleline(&mut app.home.search)
                            .frame(egui::Frame::NONE)
                            .hint_text(t.top_search_hint)
                            .align(egui::Align2::LEFT_CENTER)
                            .desired_width(edit_w),
                    )
                    .on_hover_text((t.top_search_tip)(&shortcut));
                if !shortcut.is_empty() {
                    ui.label(RichText::new(&shortcut).small().color(theme::text_muted()));
                }
                resp
            })
            .inner
        })
        .inner;
    if std::mem::take(&mut app.home.focus_search) {
        resp.request_focus();
    }
    if resp.changed() {
        app.home.search_changed_at = Some(Instant::now());
    }
}
