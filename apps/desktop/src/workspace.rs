//! Workspace view: one `egui::Window` per open session or editor, auto-tiled into a grid.

pub mod changes_review;
pub mod diff;
pub mod editor;
pub mod file_drag;
pub mod file_ops;
pub mod file_tree;
pub mod find;
pub mod git;
pub mod layout;
pub mod scope;
pub mod tab_bar;
pub mod tab_drag;
pub mod terminal;
pub(crate) mod wayland_dnd;

use std::collections::HashMap;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Id, Order, Rect, Sense};
use tokio::sync::mpsc::UnboundedSender;
use xade_core::{AgentProvider, MultiSessionId, ProviderId, SessionId, SessionStatus};
use xade_runtime::ManagerCmd;

use crate::agents::teams::modal::Tab;
use crate::app::{App, Bridge, SessionVm};
use crate::chat::media::MediaCache;
use crate::settings::config::SendMode;
use crate::settings::{background, theme};
use crate::ui::{effects, icons};
use crate::windows::changes_review_window::{self, ChangesReviewId, ChangesReviewWindowVm};
use crate::windows::database::{self, DatabaseVm};
use crate::windows::git::{self as git_window, GitWindowVm};
use crate::windows::guide::{self, GuideVm};
use crate::windows::multi::{self, MultiSessionVm};
use crate::windows::preview::{self, PreviewId, PreviewVm};
use crate::windows::session;
use crate::windows::usage::{self, UsageVm};
use crate::workspace::diff::modal::{self, ModalAction};
use crate::workspace::editor::{EditorId, EditorVm};
use crate::workspace::layout::PaneId;
use crate::workspace::tab_bar::{TabIcon, TabInfo, TAB_BAR_HEIGHT};
use crate::workspace::terminal::{TerminalId, TerminalVm};

#[cfg(test)]
mod tests;
mod tiling;
mod window;

pub use tiling::*;
use window::*;

const GAP: f32 = 10.0;
const DEFAULT_SIZE: [f32; 2] = [520.0, 640.0];
const CASCADE: f32 = 28.0;
/// Thickness of a splitter's hit area, centered on the gap between two panes.
const SPLITTER_HIT: f32 = 12.0;
/// How far a window may drift from its tile before auto-tiling turns off.
const MOVE_TOLERANCE: f32 = 3.0;
/// How long after the sidebar stops moving before windows re-tile.
pub const SIDEBAR_RETILE_DEBOUNCE: Duration = Duration::from_millis(120);
/// Minimum sidebar edge shift that counts as a move (ignores subpixel noise).
const SIDEBAR_MOVE_EPS: f32 = 0.5;

/// An open window: a session, multi-session, editor, terminal or the guide, tiled alike in open
/// order.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum WindowKind {
    Session(SessionId),
    MultiSession(MultiSessionId),
    Editor(EditorId),
    Terminal(TerminalId),
    Guide,
    /// Live statistics and schema of the SQLite database.
    Database,
    /// Tokens, cost and activity charts.
    Usage,
    /// The git repositories of the workspaces and what changed in them.
    Git,
    /// What a repo's working tree, branches or pull request change, as a map of files; any number
    /// of them can be open.
    ChangesReview(ChangesReviewId),
    /// A canvas or picture preview window; any number can be open and none are saved.
    Preview(PreviewId),
}

impl WindowKind {
    pub fn session(self) -> Option<SessionId> {
        match self {
            WindowKind::Session(id) => Some(id),
            WindowKind::MultiSession(_)
            | WindowKind::Editor(_)
            | WindowKind::Terminal(_)
            | WindowKind::Guide
            | WindowKind::Database
            | WindowKind::Usage
            | WindowKind::Git
            | WindowKind::ChangesReview(_)
            | WindowKind::Preview(_) => None,
        }
    }
}

/// The `egui::Window` of a pane.
pub fn pane_win_id(id: PaneId) -> Id {
    Id::unique(("pane", id))
}

/// A window's state while it is taken out of `App` for drawing.
enum Taken {
    Session(Box<SessionVm>),
    Multi {
        vm: Box<MultiSessionVm>,
        members: HashMap<SessionId, SessionVm>,
    },
    Editor(Box<EditorVm>),
    Terminal(TerminalId, Box<TerminalVm>),
    Guide(GuideVm),
    Database(Box<DatabaseVm>),
    Usage(Box<UsageVm>),
    Git(Box<GitWindowVm>),
    ChangesReview(ChangesReviewId, Box<ChangesReviewWindowVm>),
    Preview(PreviewId, Box<PreviewVm>),
}

/// A team member's check state, looked up per member instead of the shared main-folder one.
#[derive(Clone, Copy, Default)]
pub struct MemberChecks {
    pub workspace_last_edit: Option<xade_proof::LastEdit>,
    pub checks_loading: bool,
    pub take_local_prints: bool,
}

/// What session views need from `App` while their `SessionVm` is borrowed out of it.
pub struct Env<'a> {
    pub cmd_tx: &'a UnboundedSender<ManagerCmd>,
    /// For background tasks the window starts itself, such as a local check.
    pub bridge: &'a Bridge,
    /// Whether a local check in this window should take working-tree prints.
    pub take_local_prints: bool,
    pub providers: &'a [Arc<dyn AgentProvider>],
    /// Providers a session can be forked to: every available one.
    pub fork_targets: &'a [ProviderId],
    pub send_mode: SendMode,
    /// When true, plain Enter sends the prompt and Shift+Enter inserts a newline.
    pub send_on_enter: bool,
    /// The text box breaks long words anywhere (`input_break_all`).
    pub break_all: bool,
    /// `<ide_opened_file>` tag for the file the user last had open, sent ahead of prompts.
    pub ide_context: Option<&'a str>,
    /// This window is the focused one: its header is highlighted.
    pub focused: bool,
    /// The pictures chat shows.
    pub media: &'a MediaCache,
    /// The newest edit time seen in this window's workspace, when there has been one.
    pub workspace_last_edit: Option<xade_proof::LastEdit>,
    /// When this app process started; older checks read as stale.
    pub app_started_at: time::OffsetDateTime,
    /// Whether a restored printed pass is still waiting on the first tree print.
    pub checks_loading: bool,
    /// Takes the working tree's snapshot before a turn's prompt goes out; `None` sends at once.
    pub presnap: Option<&'a crate::app::PreSnap>,
    /// A team window's per-member check state, looked up by each member's own folder.
    pub member_checks: Option<&'a HashMap<SessionId, MemberChecks>>,
}

impl Env<'_> {
    /// The check state of team member `sid`, or the window's fallback outside a team.
    pub(crate) fn checks_for_member(&self, sid: SessionId) -> (Option<xade_proof::LastEdit>, bool) {
        self.member_checks
            .and_then(|map| map.get(&sid))
            .map_or((self.workspace_last_edit, self.checks_loading), |checks| {
                (checks.workspace_last_edit, checks.checks_loading)
            })
    }

    /// Whether a local check in `vm`'s folder takes working-tree prints.
    pub(crate) fn take_prints_for(&self, vm: &SessionVm) -> bool {
        self.member_checks
            .and_then(|map| map.get(&vm.session.id))
            .map_or(self.take_local_prints, |checks| checks.take_local_prints)
    }
}

/// Builds the `Env` of a window from `App`'s fields, so the borrow stays on those fields and
/// leaves the others (`md_cache`, the layout) free.
macro_rules! env {
    ($app:expr, $fork_targets:expr, $ide:expr, $focused:expr, $presnap:expr, $ws_edit:expr, $checks_loading:expr, $take_local_prints:expr, $member_checks:expr) => {
        Env {
            cmd_tx: &$app.cmd_tx,
            bridge: &$app.bridge,
            take_local_prints: $take_local_prints,
            providers: &$app.providers,
            fork_targets: $fork_targets,
            send_mode: $app.config.send_while_running,
            send_on_enter: $app.config.send_on_enter,
            break_all: $app.config.input_break_all,
            ide_context: $ide,
            focused: $focused,
            media: &$app.media,
            workspace_last_edit: $ws_edit,
            app_started_at: $app.app_started_at,
            checks_loading: $checks_loading,
            presnap: Some($presnap),
            member_checks: Some($member_checks),
        }
    };
}

/// The subtle jade spinner and loading text shown inside a chat tab while its stored
/// session is still opening, so the pane never collapses or flashes empty.
fn paint_session_loading(ui: &mut egui::Ui, rect: egui::Rect) {
    let painter = ui.painter();
    let fill = background::body_fill(ui.ctx());
    painter.rect_filled(rect, theme::pane_bottom_radius(), fill);
    let loading = crate::i18n::t().app.loading;
    let font = egui::TextStyle::Small.resolve(ui.style());
    let galley = painter.layout_no_wrap(loading.to_owned(), font, theme::text_muted());
    let spinner_side = 18.0;
    let gap = 10.0;
    let total = spinner_side + gap + galley.size().y;
    let top = rect.center().y - total * 0.5;
    let spinner_rect = egui::Rect::from_min_size(
        egui::pos2(rect.center().x - spinner_side * 0.5, top),
        egui::vec2(spinner_side, spinner_side),
    );
    crate::ui::paint_spinner_in(painter, spinner_rect, theme::indicator_spinner());
    painter.galley(
        egui::pos2(
            rect.center().x - galley.size().x * 0.5,
            top + spinner_side + gap,
        ),
        galley,
        theme::text_muted(),
    );
}

/// A cached sidebar/Home card for `target`, so a window being opened shows its real title and
/// provider/icon before its session state has loaded.
fn cached_card(app: &App, target: xade_store::CardTarget) -> Option<&xade_store::SessionCard> {
    app.home
        .sidebar_sessions
        .values()
        .flatten()
        .chain(app.home.cards.iter())
        .find(|card| card.target == target)
}

/// What each tab of a pane shows, read before the active window's state is taken out of `App`.
fn tab_infos(app: &App, tabs: &[WindowKind]) -> Vec<TabInfo> {
    let tw = &crate::i18n::t().windows;
    let tt = &crate::i18n::t().workspace;
    tabs.iter()
        .map(|&kind| {
            let (title, icon, close_tip) = match kind {
                WindowKind::Session(id) => match app.sessions.get(&id) {
                    Some(vm) => (
                        if vm.session.title.is_empty() {
                            tw.session_untitled.to_string()
                        } else {
                            vm.session.title.clone()
                        },
                        TabIcon::Session {
                            status: vm.shown_status(),
                            active: vm.is_active(),
                            provider: Some(vm.session.provider_id),
                        },
                        tw.session_close,
                    ),
                    None => {
                        let card = cached_card(app, xade_store::CardTarget::Session(id));
                        let title = card.filter(|card| !card.title.is_empty()).map_or_else(
                            || tw.session_untitled.to_string(),
                            |card| card.title.clone(),
                        );
                        (
                            title,
                            TabIcon::Session {
                                status: SessionStatus::Idle,
                                active: false,
                                provider: card.map(|card| card.provider_id),
                            },
                            tw.session_close,
                        )
                    }
                },
                WindowKind::MultiSession(id) => match app.multi_sessions.get(&id) {
                    Some(vm) => (
                        if vm.multi.title.is_empty() {
                            tw.home_new_multi_session.to_string()
                        } else {
                            vm.multi.title.clone()
                        },
                        TabIcon::Multi {
                            status: vm.aggregate_status(&app.sessions),
                            active: vm.member_ids.iter().any(|sid| {
                                app.sessions
                                    .get(sid)
                                    .is_some_and(crate::app::SessionVm::is_active)
                            }),
                        },
                        tw.multi_close,
                    ),
                    None => {
                        let card = cached_card(app, xade_store::CardTarget::Multi(id));
                        let title = card.filter(|card| !card.title.is_empty()).map_or_else(
                            || tw.home_new_multi_session.to_string(),
                            |card| card.title.clone(),
                        );
                        (
                            title,
                            TabIcon::Multi {
                                status: SessionStatus::Idle,
                                active: false,
                            },
                            tw.multi_close,
                        )
                    }
                },
                WindowKind::Editor(id) => match app.editors.map.get(&id) {
                    Some(vm) => {
                        let title = vm.title();
                        let glyph = icons::for_file(&title);
                        (
                            title,
                            TabIcon::Editor {
                                dirty: vm.dirty,
                                glyph,
                            },
                            tt.editor_close_file,
                        )
                    }
                    None => (
                        String::new(),
                        TabIcon::Editor {
                            dirty: false,
                            glyph: icons::FILE,
                        },
                        tt.editor_close_file,
                    ),
                },
                WindowKind::Terminal(id) => (
                    app.terminals
                        .get(id)
                        .map(|vm| vm.title.clone())
                        .unwrap_or_default(),
                    TabIcon::Terminal,
                    tt.term_close,
                ),
                WindowKind::Guide => (tw.guide_title.to_string(), TabIcon::Guide, tw.guide_close),
                WindowKind::Database => (tw.db_title.to_string(), TabIcon::Database, tw.db_close),
                WindowKind::Usage => {
                    let tu = &crate::i18n::t().usage;
                    (tu.title.to_string(), TabIcon::Usage, tu.close)
                }
                WindowKind::Git => (tw.gw_title.to_string(), TabIcon::Git, tw.gw_close),
                WindowKind::ChangesReview(id) => (
                    app.changes_review_windows
                        .get(&id)
                        .map_or_else(|| tw.pr_title.to_string(), |vm| vm.title()),
                    TabIcon::ChangesReview,
                    tw.pr_close,
                ),
                WindowKind::Preview(id) => {
                    let title = app
                        .previews
                        .get(&id)
                        .map(|vm| vm.content.title().trim().to_string())
                        .filter(|title| !title.is_empty())
                        .unwrap_or_else(|| tw.preview_title.to_string());
                    (title, TabIcon::Preview, tw.preview_close)
                }
            };
            TabInfo {
                kind,
                title,
                icon,
                close_tip,
            }
        })
        .collect()
}

/// Draws and drags the splitters between tiled panes; returns whether a ratio changed. Only
/// while tiling is automatic and no pane is maximized.
fn splitters(app: &mut App, ctx: &egui::Context, area: Rect) -> bool {
    if !app.tiling.auto || app.layout.maximized_pane.is_some() {
        return false;
    }
    let Some(tree) = app.layout.tree.as_ref() else {
        return false;
    };
    let handles = tree.splitters(area, GAP);
    let mut changed = false;
    for h in handles {
        let horizontal = h.axis == layout::SplitAxis::Horizontal;
        // Wider than the gap, so it is easy to grab and wins over the windows' resize edges.
        let grow = ((SPLITTER_HIT - GAP) / 2.0).max(0.0);
        let hit = if horizontal {
            h.rect.expand2(egui::vec2(grow, 0.0))
        } else {
            h.rect.expand2(egui::vec2(0.0, grow))
        };
        let id = Id::unique(("splitter", h.path.clone()));
        let resp = egui::Area::new(id)
            .order(Order::Middle)
            .fixed_pos(hit.min)
            .interactable(true)
            .show(ctx, |ui| {
                let (_, resp) = ui.allocate_exact_size(hit.size(), Sense::click_and_drag());
                if resp.hovered() || resp.dragged() {
                    // A thin line in the middle of the gap, not the whole gap.
                    let line = if horizontal {
                        Rect::from_center_size(h.rect.center(), egui::vec2(2.0, h.rect.height()))
                    } else {
                        Rect::from_center_size(h.rect.center(), egui::vec2(h.rect.width(), 2.0))
                    };
                    ui.painter()
                        .rect_filled(line, 1.0, theme::accent().gamma_multiply(0.6));
                }
                resp
            })
            .inner;
        let icon = if horizontal {
            egui::CursorIcon::ResizeHorizontal
        } else {
            egui::CursorIcon::ResizeVertical
        };
        let resp = resp.on_hover_cursor(icon);
        let ratio = if resp.double_clicked() {
            Some(0.5)
        } else if resp.dragged() {
            ctx.pointer_interact_pos().map(|p| {
                let (pos, min, len) = if horizontal {
                    (p.x, h.parent_rect.min.x, h.parent_rect.width())
                } else {
                    (p.y, h.parent_rect.min.y, h.parent_rect.height())
                };
                (pos - min - GAP / 2.0) / (len - GAP).max(1.0)
            })
        } else {
            None
        };
        if let Some(r) = ratio {
            changed |= app.layout.set_split_ratio(&h.path, r);
        }
        // Above the windows' resize edges from the next frame on.
        ctx.move_to_top(egui::LayerId::new(Order::Middle, id));
    }
    changed
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let area = ui.available_rect_before_wrap();
    // A pane shows its active tab; a tab whose window is gone is not drawn. A chat gets its tab
    // before its history loads, so it is drawn (loading) without a window.
    let pane_ids: Vec<PaneId> = app
        .layout
        .panes
        .iter()
        .filter(|p| {
            p.active_tab().is_some_and(|k| {
                matches!(k, WindowKind::Session(_) | WindowKind::MultiSession(_))
                    || app.window_exists(k)
            })
        })
        .map(|p| p.id)
        .collect();
    if pane_ids.is_empty() {
        ui.label(
            egui::RichText::new(crate::i18n::t().workspace.workspace_opening_session)
                .color(theme::text_muted()),
        );
        return;
    }
    if splitters(app, &ctx, area) {
        app.save_windows();
    }
    let tiles: HashMap<PaneId, (Rect, bool)> = app
        .layout
        .tree
        .as_ref()
        .map(|t| {
            t.layout_with_maximize(area, GAP, TAB_BAR_HEIGHT, app.layout.maximized_pane)
                .into_iter()
                .map(|(id, rect, collapsed)| (id, (rect, collapsed)))
                .collect()
        })
        .unwrap_or_default();
    let tile_rect = |id: PaneId| tiles.get(&id).map_or(area, |t| t.0);
    let sidebar_retile = app.tiling.poll_sidebar(area.left(), Instant::now());
    if let SidebarRetile::Waiting(wait) = sidebar_retile {
        ctx.request_repaint_after(wait);
    }
    let sidebar_waiting = matches!(sidebar_retile, SidebarRetile::Waiting(_));
    let area_changed = if sidebar_waiting {
        (app.tiling.area.right() - area.right()).abs() > MOVE_TOLERANCE
            || (app.tiling.area.top() - area.top()).abs() > MOVE_TOLERANCE
            || (app.tiling.area.bottom() - area.bottom()).abs() > MOVE_TOLERANCE
    } else {
        differs(app.tiling.area, area)
    };
    let retile = app.tiling.auto
        && (app.tiling.pane_ids != pane_ids
            || app.tiling.maximized != app.layout.maximized_pane
            || app.tiling.tree_rev != app.layout.tree_rev
            || area_changed
            || app.tiling.area.is_negative());
    if retile {
        app.tiling.pane_ids = pane_ids.clone();
        app.tiling.maximized = app.layout.maximized_pane;
        app.tiling.tree_rev = app.layout.tree_rev;
        app.tiling.area = area;
        app.tiling.sidebar_moved_at = None;
        for pane in &mut app.layout.panes {
            if let Some((rect, collapsed)) = tiles.get(&pane.id) {
                pane.apply_rect = Some(*rect);
                pane.collapsed = *collapsed;
            }
        }
    }

    // A shell that is not on screen has no focus to keep.
    let hidden: Vec<TerminalId> = app
        .layout
        .panes
        .iter()
        .flat_map(|p| {
            p.tabs.iter().enumerate().filter_map(move |(i, k)| match k {
                WindowKind::Terminal(id) if p.collapsed || i != p.active => Some(*id),
                _ => None,
            })
        })
        .collect();
    for id in hidden {
        if let Some(vm) = app.terminals.get_mut(id) {
            vm.hidden();
        }
    }

    let focused_kind = app.focused();
    if let Some(WindowKind::Session(_) | WindowKind::MultiSession(_)) = focused_kind {
        app.last_chat = focused_kind;
    }
    if let Some(WindowKind::Editor(id)) = focused_kind {
        app.editors.last_focused = Some(id);
    }
    let ide_context = app.editors.ide_context();
    let presnap = crate::app::PreSnap {
        rt: app.rt.clone(),
        bridge: app.bridge.clone(),
    };
    let mut closes = Vec::new();
    let mut reloads = Vec::new();
    let mut forks = Vec::new();
    let mut renames = Vec::new();
    let mut multi_renames = Vec::new();
    let mut attaches = Vec::new();
    let mut indexes = Vec::new();
    let mut images = Vec::new();
    let mut opens = Vec::new();
    // Kept apart: a web page linked in chat opens in the browser.
    let mut chat_links = Vec::new();
    let mut reveals = Vec::new();
    let mut explorers = Vec::new();
    let mut toggle_max = None;
    let mut activations = Vec::new();
    let mut new_session = None;
    let mut new_team = None;
    let mut geoms = Vec::new();
    let mut new_drag = None;
    let mut moves = Vec::new();
    let mut user_moved = false;
    let mut pressed = None;
    let mut prev_min = area.min;
    let mut errors = Vec::new();
    let mut highlights = Vec::new();
    let pointer_down = ctx.input(|i| i.pointer.any_pressed());
    let (hover_pos, press_origin, primary_down, primary_pressed, non_primary_down) =
        ctx.input(|i| {
            (
                i.pointer.hover_pos(),
                i.pointer.press_origin(),
                i.pointer.primary_down(),
                i.pointer.primary_pressed(),
                i.pointer.secondary_down() || i.pointer.middle_down(),
            )
        });
    let (side_grab, corner_grab) = {
        let style = ctx.global_style();
        (
            style.interaction.resize_grab_radius_side,
            style.interaction.resize_grab_radius_corner,
        )
    };
    let press_layer = ctx
        .pointer_interact_pos()
        .filter(|_| pointer_down)
        .and_then(|p| ctx.layer_id_at(p));
    let fork_targets = app.selectable_providers();
    let guide_rows = match app.guide {
        Some(_) => guide::rows(app),
        None => Vec::new(),
    };
    let can_new_session = app.home.scope.is_some() && app.new_provider().is_some();
    let mut guide_action = None;
    let writer_alive = app.writer.is_alive();
    let mut refresh_database = false;
    let mut git_action = None;
    let mut pr_actions: Vec<(ChangesReviewId, changes_review_window::PrAction)> = Vec::new();
    let mut export_backup = false;
    let mut edit_team = None;
    let mut promote_multi = None;
    let mut review = None;
    for (i, pane_id) in pane_ids.iter().enumerate() {
        let pane_id = *pane_id;
        let Some(pane) = app.layout.pane_mut(pane_id) else {
            continue;
        };
        let applying = pane.apply_rect.take();
        let Some(kind) = pane.active_tab() else {
            continue;
        };
        let (tabs, active_idx, collapsed, mut window_rect) = (
            pane.tabs.clone(),
            pane.active,
            pane.collapsed,
            pane.window_rect,
        );
        let tab_infos = tab_infos(app, &tabs);
        // `+` starts what the active tab is: its own saved team, else the workspace's.
        let tab_team = match kind {
            WindowKind::MultiSession(id) => Some(
                app.multi_sessions
                    .get(&id)
                    .and_then(|vm| vm.saved_team.as_ref())
                    .map(|t| t.id),
            ),
            _ => None,
        };
        let pane_edit = match kind {
            WindowKind::Session(id) => app
                .sessions
                .get(&id)
                .and_then(|vm| app.check_last_edit_for(vm)),
            WindowKind::MultiSession(id) => app
                .multi_sessions
                .get(&id)
                .and_then(|vm| app.workspace_last_edit_for(vm.multi.workspace_id, &vm.cwd)),
            _ => None,
        };
        let checks_loading = match kind {
            WindowKind::Session(id) => app
                .sessions
                .get(&id)
                .is_some_and(|vm| app.check_loading_for(vm)),
            WindowKind::MultiSession(id) => app
                .multi_sessions
                .get(&id)
                .is_some_and(|vm| app.checks_loading_for(vm.multi.workspace_id, &vm.cwd)),
            _ => false,
        };
        let take_local_prints = match kind {
            WindowKind::Session(id) => app.sessions.get(&id).is_some_and(|vm| {
                let root = app.check_root(vm);
                vm.cwd == root && !app.tree_print_timed_out(&root)
            }),
            WindowKind::MultiSession(id) => app.multi_sessions.get(&id).is_some_and(|vm| {
                let root = crate::app::workspace_root_for(
                    &app.home.workspaces,
                    vm.multi.workspace_id,
                    &vm.cwd,
                );
                vm.cwd == root && !app.tree_print_timed_out(&root)
            }),
            _ => false,
        };
        let member_checks: HashMap<SessionId, MemberChecks> = match kind {
            WindowKind::MultiSession(id) => app
                .multi_sessions
                .get(&id)
                .map(|vm| {
                    vm.member_ids
                        .iter()
                        .filter_map(|sid| {
                            let member = app.sessions.get(sid)?;
                            let root = app.check_root(member);
                            Some((
                                *sid,
                                MemberChecks {
                                    workspace_last_edit: app
                                        .workspace_last_edit
                                        .get(&root)
                                        .copied(),
                                    checks_loading: app.tree_print_loading(&root),
                                    take_local_prints: member.cwd == root
                                        && !app.tree_print_timed_out(&root),
                                },
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default(),
            _ => HashMap::new(),
        };
        let taken = if collapsed {
            None
        } else {
            match kind {
                WindowKind::Session(id) => app
                    .sessions
                    .remove(&id)
                    .map(|vm| Taken::Session(Box::new(vm))),
                WindowKind::MultiSession(id) => app.multi_sessions.remove(&id).map(|vm| {
                    let mut members = HashMap::with_capacity(vm.member_ids.len());
                    for &sid in &vm.member_ids {
                        if let Some(m) = app.sessions.remove(&sid) {
                            members.insert(sid, m);
                        }
                    }
                    Taken::Multi {
                        vm: Box::new(vm),
                        members,
                    }
                }),
                WindowKind::Editor(id) => app
                    .editors
                    .map
                    .remove(&id)
                    .map(|vm| Taken::Editor(Box::new(vm))),
                WindowKind::Terminal(id) => app
                    .terminals
                    .remove(id)
                    .map(|vm| Taken::Terminal(id, Box::new(vm))),
                WindowKind::Guide => app.guide.take().map(Taken::Guide),
                WindowKind::Database => app.database.take().map(|vm| Taken::Database(Box::new(vm))),
                WindowKind::Usage => app.usage.take().map(|vm| Taken::Usage(Box::new(vm))),
                WindowKind::Git => app.git_window.take().map(|vm| Taken::Git(Box::new(vm))),
                WindowKind::ChangesReview(id) => app
                    .changes_review_windows
                    .remove(&id)
                    .map(|vm| Taken::ChangesReview(id, Box::new(vm))),
                WindowKind::Preview(id) => app
                    .previews
                    .remove(&id)
                    .map(|vm| Taken::Preview(id, Box::new(vm))),
            }
        };
        let mut taken = taken;
        let text_options = editor::TextOptions {
            show_whitespace: app.config.show_whitespace,
            word_wrap: app.config.word_wrap,
            insert_spaces: app.config.insert_spaces,
            tab_size: app.config.tab_size,
        };
        let focused = app.layout.focused_pane == Some(pane_id);
        let env = env!(
            app,
            &fork_targets,
            ide_context.as_deref(),
            focused,
            &presnap,
            pane_edit,
            checks_loading,
            take_local_prints,
            &member_checks
        );
        let is_maximized = app.layout.maximized_pane == Some(pane_id);
        let wid = pane_win_id(pane_id);
        let known_rect = ctx.memory(|m| m.area_rect(wid)).or(window_rect);
        // Decide movability at press (or hover) and latch it until release so moving or resizing
        // the window away from `press_origin` never cancels an in-flight drag.
        let latch_id = wid.with("drag_allowed");
        let zones: Vec<Rect> = ctx
            .data(|d| d.get_temp(wid.with("tab_zones")))
            .unwrap_or_default();
        let movable = if non_primary_down {
            false
        } else if primary_down && !primary_pressed {
            ctx.data(|d| d.get_temp::<bool>(latch_id)).unwrap_or(false)
        } else {
            let allowed = window_movable(
                known_rect,
                collapsed,
                side_grab,
                corner_grab,
                hover_pos,
                press_origin,
                primary_down,
                &zones,
            );
            ctx.data_mut(|d| d.insert_temp(latch_id, allowed));
            allowed
        };
        let default_pos = if i > 0 {
            prev_min + egui::vec2(CASCADE, CASCADE)
        } else {
            prev_min
        };
        let fill = match kind {
            WindowKind::Session(_) | WindowKind::MultiSession(_) => theme::bg_window(),
            WindowKind::Guide
            | WindowKind::Database
            | WindowKind::Usage
            | WindowKind::Git
            | WindowKind::ChangesReview(_)
            | WindowKind::Preview(_)
            | WindowKind::Editor(_)
            | WindowKind::Terminal(_) => theme::bg_file(),
        };
        // Files and diffs stay plain: code is colored for one flat color. A terminal shows as much
        // of the picture as its own setting says.
        let transparency = app.config.terminal_transparency;
        let pictured = !collapsed
            && match kind {
                WindowKind::Editor(_) | WindowKind::ChangesReview(_) => false,
                WindowKind::Terminal(_) => transparency > 0,
                _ => true,
            };
        let fill = if pictured {
            background::fill_or_clear(&ctx, fill)
        } else {
            fill
        };
        let win = window(
            wid,
            fill,
            focused,
            collapsed,
            movable,
            area,
            applying,
            default_pos,
        );
        let bar_state = tab_bar::TabBarState {
            tabs: &tab_infos,
            active: active_idx,
            pane_id,
            collapsed,
            maximized: is_maximized,
            can_new_session,
            team_tip: tab_team.map(|team| match team {
                Some(id) => crate::windows::home::named_team_tip(app, id),
                None => crate::windows::home::team_tip(app, app.home.scope),
            }),
        };
        let mut out = session::ViewOut::default();
        let mut bar_out = tab_bar::TabBarOut::default();
        // What the Changes Review offers for its AI reviews, read while `app` is still whole.
        let mut pr_ai = matches!(kind, WindowKind::ChangesReview(_))
            .then(|| (app.review_targets(), app.pr_chat_label()));
        // egui paints a window's resize hover as `widgets.hovered/active.bg_stroke`; clear only
        // those strokes for the pane's frame so hovering a border does not draw a white line.
        // The content UI below gets the normal widget strokes back, keeping input/focus cues.
        let style_before = ctx.global_style();
        ctx.global_style_mut(|style| {
            style.visuals.widgets.hovered.bg_stroke = egui::Stroke::NONE;
            style.visuals.widgets.active.bg_stroke = egui::Stroke::NONE;
        });
        let shown = catch_unwind(AssertUnwindSafe(|| {
            win.show(&ctx, |ui| {
                ui.style_mut().visuals.widgets.hovered.bg_stroke =
                    style_before.visuals.widgets.hovered.bg_stroke;
                ui.style_mut().visuals.widgets.active.bg_stroke =
                    style_before.visuals.widgets.active.bg_stroke;
                ctx.set_global_style(Arc::clone(&style_before));
                if pictured {
                    let rect = ui.max_rect();
                    match kind {
                        // Chats back their own text, so the picture stays clear around it.
                        WindowKind::Session(_) | WindowKind::MultiSession(_) => {
                            background::paint(ui, rect, None);
                        }
                        WindowKind::Terminal(_) => {
                            background::paint_terminal(ui, rect, transparency);
                        }
                        _ => background::paint(ui, rect, Some(background::reading_veil())),
                    }
                }
                effects::keep_pane(ui);
                // Code and terminals stay plain, and only the focused pane moves.
                let plain = matches!(
                    kind,
                    WindowKind::Editor(_) | WindowKind::Terminal(_) | WindowKind::ChangesReview(_)
                );
                let effect = if focused && !collapsed && !plain {
                    let radius = theme::PANE_RADIUS - 1;
                    effects::begin(ui, effects::Kind::Window, ui.max_rect(), radius)
                } else {
                    None
                };
                bar_out = egui::Panel::top(wid.with("tabs"))
                    .exact_size(TAB_BAR_HEIGHT)
                    .resizable(false)
                    .show_separator_line(false)
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| tab_bar::show(ui, &bar_state))
                    .inner;
                match &mut taken {
                    None if !collapsed
                        && matches!(kind, WindowKind::Session(_) | WindowKind::MultiSession(_)) =>
                    {
                        let rect = ui.available_rect_before_wrap();
                        ui.allocate_rect(rect, Sense::hover());
                        paint_session_loading(ui, rect);
                    }
                    None => {}
                    Some(Taken::Session(vm)) => {
                        out = session::show(ui, vm, &mut app.md_cache, &env);
                    }
                    Some(Taken::Multi { vm, members }) => {
                        out = multi::show(ui, vm, members, &mut app.md_cache, &env);
                    }
                    Some(Taken::Editor(vm)) => {
                        let o = editor::show(ui, vm, &mut app.md_cache, text_options);
                        out = o.view;
                        errors.extend(o.error);
                        highlights.extend(o.highlight);
                    }
                    Some(Taken::Terminal(id, vm)) => {
                        // The effect behind the app shows with no picture too.
                        let clear = pictured && effects::behind();
                        let fill = if clear {
                            egui::Color32::TRANSPARENT
                        } else {
                            fill
                        };
                        out = terminal::view::show(ui, *id, vm, focused, fill);
                    }
                    Some(Taken::Guide(vm)) => {
                        out = guide::show(ui, vm, &guide_rows);
                    }
                    Some(Taken::Database(vm)) => {
                        out = database::show(ui, vm, writer_alive);
                    }
                    Some(Taken::Usage(vm)) => usage::show(ui, vm, env.providers),
                    Some(Taken::Git(vm)) => {
                        let view = git_window::GitView {
                            workspaces: &app.home.workspaces,
                            scope: app.home.scope,
                            scans: &app.git_scans,
                            git: &app.git,
                        };
                        out = git_window::show(ui, vm, &view);
                    }
                    Some(Taken::ChangesReview(_, vm)) => {
                        let (ai_providers, chat_target) = pr_ai.take().unwrap_or_default();
                        let view = changes_review_window::ChangesReviewView {
                            workspaces: &app.home.workspaces,
                            scope: app.home.scope,
                            scans: &app.git_scans,
                            git: &app.git,
                            focused,
                            ai_providers: &ai_providers,
                            chat_target: chat_target.as_deref(),
                        };
                        out = changes_review_window::show(ui, vm, &view, &mut app.md_cache);
                    }
                    Some(Taken::Preview(_, vm)) => {
                        preview::show(ui, vm, env.media);
                    }
                }
                effects::end(ui, effect);
            })
        }));
        ctx.set_global_style(style_before);
        let resp = match shown {
            Ok(resp) => resp,
            Err(payload) => {
                // The window's state was taken out of `app`; put it back before the frame guard
                // reports the panic, or the session would vanish from the UI.
                match (taken, kind) {
                    (Some(Taken::Session(vm)), WindowKind::Session(id)) => {
                        app.sessions.insert(id, *vm);
                    }
                    (Some(Taken::Multi { vm, members }), WindowKind::MultiSession(id)) => {
                        app.sessions.extend(members);
                        app.multi_sessions.insert(id, *vm);
                    }
                    (Some(Taken::Editor(vm)), WindowKind::Editor(id)) => {
                        app.editors.map.insert(id, *vm);
                    }
                    (Some(Taken::Terminal(id, vm)), _) => app.terminals.put(id, *vm),
                    (Some(Taken::Guide(vm)), WindowKind::Guide) => app.guide = Some(vm),
                    (Some(Taken::Database(vm)), WindowKind::Database) => {
                        app.database = Some(*vm);
                    }
                    (Some(Taken::Usage(vm)), WindowKind::Usage) => app.usage = Some(*vm),
                    (Some(Taken::Git(vm)), WindowKind::Git) => app.git_window = Some(*vm),
                    (Some(Taken::ChangesReview(id, vm)), _) => {
                        app.changes_review_windows.insert(id, *vm);
                    }
                    (Some(Taken::Preview(id, vm)), _) => {
                        app.previews.insert(id, *vm);
                    }
                    _ => {}
                }
                resume_unwind(payload)
            }
        };
        ctx.data_mut(|d| d.insert_temp(wid.with("tab_zones"), bar_out.zones.clone()));
        let mut collapsed = collapsed;
        if let Some(resp) = &resp {
            let rect = resp.response.rect;
            prev_min = rect.min;
            if applying.is_none() && !collapsed {
                window_rect = Some(rect);
                if app.tiling.auto
                    && !retile
                    && !sidebar_waiting
                    && differs(rect, tile_rect(pane_id))
                {
                    user_moved = true;
                }
            }
            if press_layer == Some(resp.response.layer_id) {
                pressed = Some(pane_id);
            }
            geoms.push(tab_drag::PaneGeom {
                id: pane_id,
                rect,
                bar: bar_out.bar.unwrap_or_else(|| {
                    Rect::from_min_size(rect.min, egui::vec2(rect.width(), TAB_BAR_HEIGHT))
                }),
                collapsed,
                tab_rects: bar_out.tab_rects.clone(),
                tabs: tabs.len(),
            });
        }
        let mut apply_rect = None;
        if bar_out.maximize {
            toggle_max = Some(pane_id);
        } else if bar_out.collapse && app.layout.maximized_pane.is_some_and(|m| m != pane_id) {
            // Expanding a minimized window while another is maximized hands the maximize over.
            toggle_max = Some(pane_id);
        } else if bar_out.collapse {
            let rect = window_rect.unwrap_or(tile_rect(pane_id));
            apply_rect = Some(if collapsed {
                rect
            } else {
                Rect::from_min_size(rect.min, egui::vec2(rect.width(), TAB_BAR_HEIGHT))
            });
            collapsed = !collapsed;
        }
        if let Some(idx) = bar_out.activate {
            activations.push((pane_id, idx));
        }
        if let Some(k) = bar_out.close_tab {
            closes.push(k);
        }
        if bar_out.close_window {
            closes.extend(tabs.iter().copied());
        }
        if let Some(keep) = bar_out.close_others {
            closes.extend(tabs.iter().copied().filter(|k| *k != keep));
        }
        if let Some((k, dir)) = bar_out.move_tab {
            moves.push((pane_id, k, dir));
        }
        if let Some(k) = bar_out.drag_start {
            let title = tab_infos
                .iter()
                .find(|t| t.kind == k)
                .map(|t| t.title.clone())
                .unwrap_or_default();
            new_drag = Some(tab_drag::TabDrag {
                from: pane_id,
                kind: k,
                title,
            });
        }
        if bar_out.new_session {
            new_session = Some(pane_id);
        }
        if bar_out.new_team {
            new_team = Some((pane_id, tab_team.flatten()));
        }
        if let (true, WindowKind::Session(id)) = (out.reload, kind) {
            reloads.push(id);
        }
        if let (Some(to), WindowKind::Session(id)) = (out.fork, kind) {
            forks.push((id, to));
        }
        if let (true, WindowKind::Session(id)) = (out.promote_multi, kind) {
            promote_multi = Some(id);
        }
        if let (Some(by), WindowKind::Session(id)) = (out.review, kind) {
            review = Some((id, by));
        }
        if let (Some(title), WindowKind::Session(id)) = (out.rename.as_deref(), kind) {
            renames.push((id, title.to_string()));
        }
        if let (Some(title), WindowKind::MultiSession(id)) = (out.rename.take(), kind) {
            multi_renames.push((id, title));
        }
        if out.attach && matches!(kind, WindowKind::Session(_) | WindowKind::MultiSession(_)) {
            attaches.push(kind);
        }
        if let Some(img) = out.pasted_image.take() {
            if matches!(kind, WindowKind::Session(_) | WindowKind::MultiSession(_)) {
                images.push((kind, img));
            }
        }
        if out.index_files && matches!(kind, WindowKind::Session(_) | WindowKind::MultiSession(_)) {
            indexes.push(kind);
        }
        if let Some(command) = out.config_command.take() {
            app.handle_config_command(command.request.as_deref(), command.fallback);
        }
        chat_links.extend(out.open_file.take());
        reveals.extend(out.reveal_in_sidebar.take());
        explorers.extend(out.reveal_in_explorer.take());
        guide_action = guide_action.or(out.guide);
        refresh_database |= out.refresh_database;
        git_action = git_action.or(out.git.take());
        if let (WindowKind::ChangesReview(id), Some(action)) = (kind, out.changes_review.take()) {
            pr_actions.push((id, action));
        }
        export_backup |= out.export_backup;
        edit_team = edit_team.or(out.edit_team);
        if let Some(pane) = app.layout.pane_mut(pane_id) {
            pane.collapsed = collapsed;
            pane.window_rect = window_rect;
            if apply_rect.is_some() {
                pane.apply_rect = apply_rect;
            }
        }
        match taken {
            None => {}
            Some(Taken::Session(vm)) => {
                if let WindowKind::Session(id) = kind {
                    app.sessions.insert(id, *vm);
                    if let Some(vm) = app.sessions.get_mut(&id) {
                        let env = env!(
                            app,
                            &fork_targets,
                            ide_context.as_deref(),
                            focused,
                            &presnap,
                            pane_edit,
                            checks_loading,
                            take_local_prints,
                            &member_checks
                        );
                        opens.extend(diff_modal_for(&ctx, id, vm, &env));
                    }
                }
            }
            Some(Taken::Multi { vm, members }) => {
                if let WindowKind::MultiSession(id) = kind {
                    let ordered_ids = vm.member_ids.clone();
                    app.sessions.extend(members);
                    app.multi_sessions.insert(id, *vm);
                    // Draw at most one diff modal per frame in deterministic roster order.
                    for sid in ordered_ids {
                        if app.sessions.get(&sid).is_some_and(|m| m.diff.is_some()) {
                            if let Some(m) = app.sessions.get_mut(&sid) {
                                let env = env!(
                                    app,
                                    &fork_targets,
                                    ide_context.as_deref(),
                                    focused,
                                    &presnap,
                                    pane_edit,
                                    checks_loading,
                                    take_local_prints,
                                    &member_checks
                                );
                                opens.extend(diff_modal_for(&ctx, sid, m, &env));
                            }
                            break;
                        }
                    }
                }
            }
            Some(Taken::Editor(vm)) => {
                if let WindowKind::Editor(id) = kind {
                    app.editors.map.insert(id, *vm);
                }
            }
            Some(Taken::Terminal(id, vm)) => app.terminals.put(id, *vm),
            Some(Taken::Guide(vm)) => app.guide = Some(vm),
            Some(Taken::Database(vm)) => app.database = Some(*vm),
            Some(Taken::Usage(vm)) => app.usage = Some(*vm),
            Some(Taken::Git(vm)) => app.git_window = Some(*vm),
            Some(Taken::ChangesReview(id, vm)) => {
                app.changes_review_windows.insert(id, *vm);
            }
            Some(Taken::Preview(id, vm)) => {
                app.previews.insert(id, *vm);
            }
        }
    }
    for job in highlights {
        app.highlight_later(job);
    }
    if let Some((title, e)) = errors.pop() {
        app.report(crate::app::errors::ErrorReport::new(title, e));
    }

    for (pane_id, idx) in activations {
        if let Some(kind) = app.layout.focus_tab_index(pane_id, idx) {
            app.request_composer_focus(kind);
            app.save_windows();
        }
    }
    if let Some(id) = toggle_max {
        app.layout.maximized_pane = if app.layout.maximized_pane == Some(id) {
            None
        } else {
            Some(id)
        };
        app.tiling.retile();
        app.raise = Some(id);
    }
    if user_moved && toggle_max.is_none() {
        app.tiling.auto = false;
    }
    if let Some(id) = pressed {
        let changed = app.layout.focused_pane != Some(id);
        app.layout.focus_pane(id);
        if changed {
            if let Some(kind) = app.layout.pane(id).and_then(|p| p.active_tab()) {
                app.request_composer_focus(kind);
            }
            app.save_windows();
            ctx.request_repaint();
        }
    }
    if let Some(id) = app.raise.take() {
        ctx.move_to_top(egui::LayerId::new(Order::Middle, pane_win_id(id)));
    }
    app.close_tabs(closes);
    if !moves.is_empty() {
        for (pane, kind, dir) in moves {
            app.move_tab_to_window(pane, kind, dir);
        }
        ctx.request_repaint();
    }
    if new_drag.is_some() {
        app.tab_drag = new_drag;
    }
    tab_drag::sort_by_layer(&ctx, &mut geoms);
    tab_drag::drive(app, &ctx, &geoms);
    app.pane_geoms = geoms;
    file_drag::drive(app, &ctx);
    if let Some(pane) = new_session {
        app.layout.focus_pane(pane);
        app.run_action(crate::settings::keymap::Action::NewSession);
    }
    if let Some((pane, team)) = new_team {
        app.layout.focus_pane(pane);
        match team {
            Some(id) => app.start_saved_team(id),
            None => app.run_action(crate::settings::keymap::Action::NewMultiSession),
        }
    }
    if let Some(team) = edit_team {
        app.open_teams(Some(team), Tab::Members);
    }
    if refresh_database {
        app.refresh_database();
    }
    if let Some(action) = git_action {
        app.run_git_action(action);
    }
    for (id, action) in pr_actions {
        app.run_changes_review_action(id, action);
    }
    if export_backup {
        app.export_backup();
    }
    match guide_action {
        Some(guide::GuideAction::CheckAgain) => app.recheck_providers(),
        Some(guide::GuideAction::OpenFolder) => app.open_chosen_folder(),
        Some(guide::GuideAction::SetUpLocal) => app.open_local_models = true,
        None => {}
    }
    for (id, title) in multi_renames {
        app.rename_multi_session(id, title);
    }
    for (target, img) in images {
        app.attach_image_for(target, img);
    }
    for target in indexes {
        app.index_files_for(target);
    }
    for target in attaches {
        app.attach_dialog_for(target);
    }
    for id in reloads {
        app.reload_session(id);
    }
    for (id, to) in forks {
        app.fork_session(id, to);
    }
    if let Some(id) = promote_multi {
        app.open_promote_multi(id);
    }
    if let Some((id, by)) = review {
        app.open_review_modal(id, by);
    }
    for (id, title) in renames {
        app.rename_session(id, title);
    }
    for link in chat_links {
        app.open_chat_link(link);
    }
    for path in reveals {
        app.reveal_file_in_sidebar(&path);
    }
    for dir in explorers {
        crate::logging::open_dir(&dir);
    }
    for path in opens {
        app.open_path(path);
    }
}
