//! The Git window: every repository the scan found in the workspaces, drawn as a tree (nested
//! repos, submodules and worktrees under the repo around them), each with a bar of what changed
//! in it. Clicking a repo or one of its files opens the git changes dialog there.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use egui::{
    pos2, vec2, Align2, CornerRadius, Layout, Margin, Rect, RichText, Sense, Stroke, TextStyle,
};
use xade_core::{Workspace, WorkspaceId};
use xade_runtime::GitState;

use crate::app::GitScan;
use crate::settings::theme;
use crate::ui::controls;
use crate::ui::icons;
use crate::windows::header;
use crate::windows::session::ViewOut;
use crate::workspace::git::discover::{children, Discovery, RepoKind};

const ROW_H: f32 = 24.0;
const INDENT: f32 = 18.0;
/// Width of the header's centered Refresh button.
const REFRESH_W: f32 = 104.0;
const BAR_W: f32 = 120.0;
const BAR_H: f32 = 6.0;

/// What the window remembers between frames.
pub struct GitWindowVm {
    /// Repos whose changed files are listed.
    pub expanded: HashSet<PathBuf>,
    /// Workspaces other than the selected one that are open in the list.
    pub open_ws: HashSet<WorkspaceId>,
    /// Selected workspaces the user collapsed.
    pub closed_ws: HashSet<WorkspaceId>,
    /// When the repos' statuses were last asked for again (`App::poll_git_window`).
    pub last_poll: Instant,
}

impl Default for GitWindowVm {
    fn default() -> Self {
        Self {
            expanded: HashSet::new(),
            open_ws: HashSet::new(),
            closed_ws: HashSet::new(),
            last_poll: Instant::now(),
        }
    }
}

impl GitWindowVm {
    fn ws_open(&self, id: WorkspaceId, selected: bool) -> bool {
        if selected {
            !self.closed_ws.contains(&id)
        } else {
            self.open_ws.contains(&id)
        }
    }

    fn toggle_ws(&mut self, id: WorkspaceId, selected: bool) {
        if selected {
            if !self.closed_ws.remove(&id) {
                self.closed_ws.insert(id);
            }
        } else if !self.open_ws.remove(&id) {
            self.open_ws.insert(id);
        }
    }
}

/// What a click in the window asks of the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitAction {
    /// Scan every listed workspace again.
    Refresh,
    /// Scan this workspace now.
    Scan(WorkspaceId),
    /// Open the git changes of this repo.
    OpenRepo(PathBuf),
    /// Open the git changes of this repo with this file (relative to it) selected.
    OpenFile(PathBuf, String),
}

/// The app's state the window reads (the window's own state is taken out of `App` meanwhile).
pub struct GitView<'a> {
    pub workspaces: &'a [Workspace],
    pub scope: Option<WorkspaceId>,
    pub scans: &'a HashMap<WorkspaceId, GitScan>,
    pub git: &'a HashMap<PathBuf, GitState>,
}

/// Git info attached directly to a workspace row when the workspace folder itself is a repo
/// (or sits inside a containing repo), avoiding a duplicate child row with the same name.
struct WorkspaceRepo<'a> {
    parent_repo: bool,
    state: Option<&'a GitState>,
}

/// One line of the list.
enum Line<'a> {
    Workspace {
        id: WorkspaceId,
        path: &'a Path,
        name: &'a str,
        selected: bool,
        scanned: bool,
        scanning: bool,
        open: bool,
        root_repo: Option<WorkspaceRepo<'a>>,
    },
    Repo(RepoLine<'a>),
    File {
        repo: &'a Path,
        rel: &'a Path,
        letter: char,
        trail: Vec<bool>,
    },
    More {
        trail: Vec<bool>,
    },
    External {
        rel: &'a Path,
    },
    Note(&'a str),
}

struct RepoLine<'a> {
    path: &'a Path,
    label: String,
    kind: Option<RepoKind>,
    parent_repo: bool,
    is_symlink: bool,
    /// Per ancestor level: more siblings follow, so its vertical line goes on.
    trail: Vec<bool>,
    last: bool,
    state: Option<&'a GitState>,
    open: bool,
}

pub fn show(ui: &mut egui::Ui, vm: &mut GitWindowVm, view: &GitView) -> ViewOut {
    let t = &crate::i18n::t().windows;
    let mut out = ViewOut::default();
    let mut action = None;
    let (repos, dirty, changes) = totals(view);
    let scanning = view.scans.values().any(|s| s.scanning);
    let partial = view
        .scans
        .values()
        .any(|s| s.discovery.as_ref().is_some_and(|d| d.partial));
    header::header(ui, &|ui| controls::header_badge(ui, t.gw_badge), |ui| {
        // Refresh sits centered on the bar; the text beside it stops short of that slot so a
        // long summary truncates instead of running under the button.
        let bar = ui.max_rect();
        let slot = Rect::from_center_size(bar.center(), vec2(REFRESH_W, bar.height()));
        ui.set_max_width((slot.left() - bar.left() - 8.0).max(0.0));
        ui.add(egui::Label::new(RichText::new(t.gw_title).strong()).truncate());
        ui.add(
            egui::Label::new(
                RichText::new((t.gw_summary)(repos, dirty, changes))
                    .small()
                    .color(theme::text_muted()),
            )
            .truncate(),
        );
        if scanning {
            crate::ui::spinner(ui, 12.0);
            ui.add(
                egui::Label::new(
                    RichText::new(t.gw_scanning)
                        .small()
                        .color(theme::text_muted()),
                )
                .truncate(),
            );
        }
        if partial {
            ui.add(
                egui::Label::new(RichText::new(t.gw_partial).small().color(theme::warn()))
                    .truncate(),
            )
            .on_hover_text(t.gw_partial_tip);
        }
        ui.scope_builder(egui::UiBuilder::new().max_rect(slot), |ui| {
            ui.with_layout(
                Layout::centered_and_justified(egui::Direction::LeftToRight),
                |ui| {
                    if ui.button(icons::with(icons::RETRY, t.gw_refresh)).clicked() {
                        action = Some(GitAction::Refresh);
                    }
                },
            );
        });
    });
    let lines = lines(vm, view);
    egui::Frame::new()
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            let area_h = ui.available_height();
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical()
                .id_salt("git_window_rows")
                .auto_shrink([false, false])
                .max_height(area_h)
                .show_rows(ui, ROW_H, lines.len(), |ui, range| {
                    for line in &lines[range] {
                        if let Some(a) = paint_line(ui, vm, line) {
                            action = Some(a);
                        }
                    }
                });
        });
    out.git = action;
    out
}

/// Repositories, those with changes, and changed files, over every scanned workspace.
fn totals(view: &GitView) -> (usize, usize, usize) {
    let (mut repos, mut dirty, mut changes) = (0, 0, 0);
    for found in view.scans.values().filter_map(|s| s.discovery.as_ref()) {
        let mut paths: Vec<&Path> = found.repos.iter().map(|r| r.path.as_path()).collect();
        paths.extend(found.containing_repo.as_ref().map(|_| Path::new("")));
        repos += paths.len();
    }
    for found in view.scans.values().filter_map(|s| s.discovery.as_ref()) {
        for r in &found.repos {
            let n = counts(view.git.get(&r.path)).map_or(0, |(s, m, u)| s + m + u);
            dirty += usize::from(n > 0);
            changes += n as usize;
        }
    }
    (repos, dirty, changes)
}

fn counts(state: Option<&GitState>) -> Option<(u32, u32, u32)> {
    match state {
        Some(GitState::Repo {
            staged,
            modified,
            untracked,
            ..
        }) => Some((*staged, *modified, *untracked)),
        _ => None,
    }
}

/// The list: the selected workspace first and open, the others muted below it.
fn lines<'a>(vm: &GitWindowVm, view: &'a GitView) -> Vec<Line<'a>> {
    let t = &crate::i18n::t().windows;
    let mut out = Vec::new();
    let mut order: Vec<&Workspace> = view.workspaces.iter().filter(|w| w.is_open).collect();
    order.sort_by_key(|w| view.scope != Some(w.id));
    if order.is_empty() {
        out.push(Line::Note(t.gw_empty));
    }
    for w in order {
        let selected = view.scope == Some(w.id);
        let scan = view.scans.get(&w.id);
        let open = vm.ws_open(w.id, selected);
        let found = scan.and_then(|s| s.discovery.as_ref());
        let root_repo = found.and_then(|d| {
            let is_root = d.repos.iter().any(|r| r.path == w.root_path);
            let is_containing = !is_root && d.containing_repo.is_some();
            (is_root || is_containing).then(|| WorkspaceRepo {
                parent_repo: is_containing,
                state: view.git.get(&w.root_path),
            })
        });
        out.push(Line::Workspace {
            id: w.id,
            path: &w.root_path,
            name: &w.display_name,
            selected,
            scanned: found.is_some(),
            scanning: scan.is_some_and(|s| s.scanning),
            open,
            root_repo,
        });
        let Some(found) = found.filter(|_| open) else {
            continue;
        };
        workspace_lines(&mut out, vm, view, w, found);
    }
    out
}

fn workspace_lines<'a>(
    out: &mut Vec<Line<'a>>,
    vm: &GitWindowVm,
    view: &'a GitView,
    w: &'a Workspace,
    found: &'a Discovery,
) {
    let t = &crate::i18n::t().windows;
    let has_root_repo =
        found.repos.iter().any(|r| r.path == w.root_path) || found.containing_repo.is_some();
    let mut externals: Vec<&Path> = found
        .external_symlinks
        .iter()
        .map(PathBuf::as_path)
        .collect();
    externals.sort();
    if found.repos.is_empty() && found.containing_repo.is_none() {
        out.push(Line::Note(t.gw_empty));
    } else {
        let kids = children(found, &w.root_path);
        // When the workspace itself is a repo, its own changed files sit directly under it.
        if has_root_repo {
            if let Some(GitState::Repo {
                files,
                files_truncated,
                ..
            }) = view.git.get(&w.root_path)
            {
                let is_child = |p: &Path| kids.iter().any(|k| k.path == w.root_path.join(p));
                let file_trail = vec![!kids.is_empty()];
                for (rel, letter) in files.iter().filter(|(p, _)| !is_child(p)) {
                    out.push(Line::File {
                        repo: &w.root_path,
                        rel,
                        letter: *letter,
                        trail: file_trail.clone(),
                    });
                }
                if *files_truncated {
                    out.push(Line::More { trail: file_trail });
                }
            }
        }
        for (i, r) in kids.iter().enumerate() {
            let label = r
                .path
                .strip_prefix(&w.root_path)
                .unwrap_or(&r.path)
                .display()
                .to_string();
            let last = i + 1 == kids.len() && externals.is_empty();
            push_repo(
                out,
                vm,
                view,
                found,
                &r.path,
                Some(r.kind),
                false,
                r.is_symlink,
                &label,
                vec![false],
                last,
            );
        }
    }
    out.extend(externals.into_iter().map(|rel| Line::External { rel }));
}

#[allow(clippy::too_many_arguments)]
fn push_repo<'a>(
    out: &mut Vec<Line<'a>>,
    vm: &GitWindowVm,
    view: &'a GitView,
    found: &'a Discovery,
    path: &'a Path,
    kind: Option<RepoKind>,
    parent_repo: bool,
    is_symlink: bool,
    label: &str,
    trail: Vec<bool>,
    last: bool,
) {
    let open = vm.expanded.contains(path);
    let state = view.git.get(path);
    out.push(Line::Repo(RepoLine {
        path,
        label: label.to_string(),
        kind,
        parent_repo,
        is_symlink,
        trail: trail.clone(),
        last,
        state,
        open,
    }));
    let kids = children(found, path);
    let mut below = trail;
    below.push(!last);
    if open {
        if let Some(GitState::Repo {
            files,
            files_truncated,
            ..
        }) = state
        {
            let is_child = |p: &Path| kids.iter().any(|k| k.path == path.join(p));
            let shown: Vec<_> = files.iter().filter(|(p, _)| !is_child(p)).collect();
            for (rel, letter) in &shown {
                out.push(Line::File {
                    repo: path,
                    rel,
                    letter: *letter,
                    trail: below.clone(),
                });
            }
            if *files_truncated {
                out.push(Line::More {
                    trail: below.clone(),
                });
            }
        }
    }
    for (i, k) in kids.iter().enumerate() {
        let label = k
            .path
            .strip_prefix(path)
            .unwrap_or(&k.path)
            .display()
            .to_string();
        push_repo(
            out,
            vm,
            view,
            found,
            &k.path,
            Some(k.kind),
            false,
            k.is_symlink,
            &label,
            below.clone(),
            i + 1 == kids.len(),
        );
    }
}

fn paint_line(ui: &mut egui::Ui, vm: &mut GitWindowVm, line: &Line) -> Option<GitAction> {
    let t = &crate::i18n::t().windows;
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, ROW_H), Sense::click());
    let painter = ui.painter_at(rect);
    let font = TextStyle::Body.resolve(ui.style());
    let small = TextStyle::Small.resolve(ui.style());
    let hovered = resp.hovered();
    if hovered {
        painter.rect_filled(rect, CornerRadius::ZERO, theme::bg_hover());
    }
    // The rows are painted, so a screen reader (and the e2e tests) learn them from here.
    let (role, label) = match line {
        Line::Workspace { name, .. } => (egui::Role::Button, name.to_string()),
        Line::Repo(r) => (egui::Role::Button, r.label.to_string()),
        Line::File { rel, .. } => (egui::Role::Button, rel.display().to_string()),
        Line::External { rel } => (
            egui::Role::Label,
            format!("{} {}", rel.display(), t.gw_external_link),
        ),
        Line::More { .. } => (egui::Role::Label, t.gw_more_files.to_string()),
        Line::Note(text) => (egui::Role::Label, text.to_string()),
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(role, true, label.clone()));
    let mid = rect.center().y;
    match line {
        Line::Workspace {
            id,
            path,
            name,
            selected,
            scanned,
            scanning,
            open,
            root_repo,
        } => {
            let chevron_glyph = if *open {
                icons::EXPANDED
            } else {
                icons::COLLAPSED
            };
            let color = if *selected {
                theme::text()
            } else {
                theme::text_muted()
            };
            let chevron = Rect::from_min_size(pos2(rect.left(), rect.top()), vec2(18.0, ROW_H));
            let chevron_hit = ui.interact(
                chevron,
                egui::Id::unique(("git_ws_chevron", *id)),
                Sense::click(),
            );
            painter.text(
                chevron.center(),
                Align2::CENTER_CENTER,
                chevron_glyph,
                font.clone(),
                color,
            );
            chevron_hit.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Button,
                    true,
                    format!("{chevron_glyph} {name}"),
                )
            });
            let text = painter.text(
                pos2(rect.left() + 20.0, mid),
                Align2::LEFT_CENTER,
                *name,
                font.clone(),
                color,
            );
            let mut cursor = text.right() + 8.0;
            if let Some(wr) = root_repo {
                if wr.parent_repo {
                    cursor = paint_badge(&painter, cursor, mid, &small, t.gw_kind_containing);
                }
                paint_git_status(&painter, rect, cursor, mid, &small, wr.state);
            } else if !*scanned && !*scanning {
                painter.text(
                    pos2(text.right() + 10.0, mid),
                    Align2::LEFT_CENTER,
                    t.gw_not_scanned,
                    small,
                    theme::text_muted(),
                );
            } else if *scanning && !*scanned {
                painter.text(
                    pos2(text.right() + 10.0, mid),
                    Align2::LEFT_CENTER,
                    t.gw_scanning,
                    small,
                    theme::text_muted(),
                );
            }
            if chevron_hit.clicked() {
                if !*scanned && !*scanning {
                    vm.open_ws.insert(*id);
                    vm.closed_ws.remove(id);
                    return Some(GitAction::Scan(*id));
                }
                vm.toggle_ws(*id, *selected);
                return None;
            }
            if resp.clicked() {
                if !*scanned && !*scanning {
                    vm.open_ws.insert(*id);
                    vm.closed_ws.remove(id);
                    return Some(GitAction::Scan(*id));
                }
                if root_repo.is_some() {
                    return Some(GitAction::OpenRepo(path.to_path_buf()));
                }
                vm.toggle_ws(*id, *selected);
            }
            None
        }
        Line::Repo(r) => paint_repo(ui, vm, r, rect, &resp, &painter, &font, &small),
        Line::File {
            repo,
            rel,
            letter,
            trail,
        } => {
            let x = tree_lines(&painter, rect, trail, true, false);
            let color = letter_color(*letter);
            painter.text(
                pos2(x, mid),
                Align2::LEFT_CENTER,
                letter.to_string(),
                TextStyle::Monospace.resolve(ui.style()),
                color,
            );
            painter.text(
                pos2(x + 16.0, mid),
                Align2::LEFT_CENTER,
                rel.display().to_string(),
                font,
                theme::text(),
            );
            resp.clicked().then(|| {
                GitAction::OpenFile(repo.to_path_buf(), rel.to_string_lossy().into_owned())
            })
        }
        Line::More { trail } => {
            let x = tree_lines(&painter, rect, trail, true, false);
            painter.text(
                pos2(x, mid),
                Align2::LEFT_CENTER,
                format!("\u{2026} {}", t.gw_more_files),
                font,
                theme::text_muted(),
            );
            None
        }
        Line::External { rel } => {
            let text = painter.text(
                pos2(rect.left() + 2.0, mid),
                Align2::LEFT_CENTER,
                format!("{}  [{}]", rel.display(), t.gw_kind_symlink),
                font,
                theme::text_muted(),
            );
            painter.text(
                pos2(text.right() + 10.0, mid),
                Align2::LEFT_CENTER,
                t.gw_external_link,
                small,
                theme::text_muted(),
            );
            None
        }
        Line::Note(text) => {
            painter.text(
                pos2(rect.left() + 2.0, mid),
                Align2::LEFT_CENTER,
                *text,
                font,
                theme::text_muted(),
            );
            None
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_repo(
    ui: &egui::Ui,
    vm: &mut GitWindowVm,
    r: &RepoLine,
    rect: Rect,
    resp: &egui::Response,
    painter: &egui::Painter,
    font: &egui::FontId,
    small: &egui::FontId,
) -> Option<GitAction> {
    let t = &crate::i18n::t().windows;
    let mid = rect.center().y;
    let x = tree_lines(painter, rect, &r.trail, r.last, !r.trail.is_empty());
    let dirty = counts(r.state).is_some_and(|(s, m, u)| s + m + u > 0);
    // The chevron opens the changed files; the rest of the row opens the dialog.
    let chevron = Rect::from_min_size(pos2(x, rect.top()), vec2(18.0, ROW_H));
    let mut action = None;
    if dirty {
        let hit = ui.interact(
            chevron,
            egui::Id::unique(("git_repo_chevron", r.path)),
            Sense::click(),
        );
        let glyph = if r.open {
            icons::EXPANDED
        } else {
            icons::COLLAPSED
        };
        painter.text(
            chevron.center(),
            Align2::CENTER_CENTER,
            glyph,
            font.clone(),
            theme::text_muted(),
        );
        hit.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{glyph} {}", r.label))
        });
        if hit.clicked() {
            if !vm.expanded.remove(r.path) {
                vm.expanded.insert(r.path.to_path_buf());
            }
            return None;
        }
    }
    let name = painter.text(
        pos2(x + 20.0, mid),
        Align2::LEFT_CENTER,
        &r.label,
        font.clone(),
        theme::text(),
    );
    let mut cursor = name.right() + 8.0;
    let mut badges = Vec::new();
    if r.parent_repo {
        badges.push(t.gw_kind_containing);
    }
    match r.kind {
        Some(RepoKind::Submodule) => badges.push(t.gw_kind_submodule),
        Some(RepoKind::Worktree) => badges.push(t.gw_kind_worktree),
        Some(RepoKind::Nested) => badges.push(t.gw_kind_nested),
        Some(RepoKind::Root) | None => {}
    }
    if r.is_symlink {
        badges.push(t.gw_kind_symlink);
    }
    for b in badges {
        cursor = paint_badge(painter, cursor, mid, small, b);
    }
    paint_git_status(painter, rect, cursor, mid, small, r.state);
    if resp.clicked() && action.is_none() {
        action = Some(GitAction::OpenRepo(r.path.to_path_buf()));
    }
    action
}

fn paint_badge(
    painter: &egui::Painter,
    cursor: f32,
    mid: f32,
    small: &egui::FontId,
    label: &str,
) -> f32 {
    let galley = painter.layout_no_wrap(label.to_string(), small.clone(), theme::text_muted());
    let pill = Rect::from_min_size(pos2(cursor, mid - 8.0), vec2(galley.size().x + 10.0, 16.0));
    painter.rect_stroke(
        pill,
        CornerRadius::ZERO,
        Stroke::new(1.0, theme::border()),
        egui::StrokeKind::Inside,
    );
    painter.galley(
        pos2(pill.left() + 5.0, mid - galley.size().y / 2.0),
        galley,
        theme::text_muted(),
    );
    pill.right() + 6.0
}

fn paint_git_status(
    painter: &egui::Painter,
    rect: Rect,
    cursor: f32,
    mid: f32,
    small: &egui::FontId,
    state: Option<&GitState>,
) {
    let t = &crate::i18n::t().windows;
    let dirty = counts(state).is_some_and(|(s, m, u)| s + m + u > 0);
    match state {
        Some(GitState::Repo {
            branch,
            detached_sha,
            ahead,
            behind,
            staged,
            modified,
            untracked,
            ..
        }) => {
            let mut head = branch
                .clone()
                .or_else(|| detached_sha.clone())
                .unwrap_or_default();
            if *ahead > 0 {
                head.push_str(&format!(" \u{2191}{ahead}"));
            }
            if *behind > 0 {
                head.push_str(&format!(" \u{2193}{behind}"));
            }
            painter.text(
                pos2(cursor, mid),
                Align2::LEFT_CENTER,
                head,
                small.clone(),
                theme::text_muted(),
            );
            // Right-aligned: the counts, and the bar left of them.
            let label = if *staged + *modified + *untracked == 0 {
                t.gw_clean.to_string()
            } else {
                let mut parts = Vec::new();
                for (n, word) in [
                    (*staged, t.bar_git_staged),
                    (*modified, t.bar_git_modified),
                    (*untracked, t.bar_git_untracked),
                ] {
                    if n > 0 {
                        parts.push(format!("{n} {word}"));
                    }
                }
                parts.join(" \u{00b7} ")
            };
            let text = painter.text(
                pos2(rect.right() - 6.0, mid),
                Align2::RIGHT_CENTER,
                label,
                small.clone(),
                if dirty {
                    theme::text()
                } else {
                    theme::text_muted()
                },
            );
            let bar = Rect::from_min_size(
                pos2(text.left() - 10.0 - BAR_W, mid - BAR_H / 2.0),
                vec2(BAR_W, BAR_H),
            );
            segment_bar(painter, bar, (*staged, *modified, *untracked));
        }
        Some(GitState::NotARepo | GitState::GitMissing | GitState::TimedOut) => {
            painter.text(
                pos2(rect.right() - 6.0, mid),
                Align2::RIGHT_CENTER,
                t.bar_git_missing,
                small.clone(),
                theme::warn(),
            );
        }
        None => {
            painter.text(
                pos2(rect.right() - 6.0, mid),
                Align2::RIGHT_CENTER,
                t.gw_loading,
                small.clone(),
                theme::text_muted(),
            );
        }
    }
}

/// Staged (green), modified (amber) and untracked (grey) as shares of one square bar.
fn segment_bar(painter: &egui::Painter, bar: Rect, (staged, modified, untracked): (u32, u32, u32)) {
    painter.rect_filled(bar, CornerRadius::ZERO, theme::border());
    let total = (staged + modified + untracked) as f32;
    if total == 0.0 {
        return;
    }
    let mut left = bar.left();
    for (n, color) in [
        (staged, theme::ok()),
        (modified, theme::warn()),
        (untracked, theme::text_muted()),
    ] {
        if n == 0 {
            continue;
        }
        let w = (bar.width() * n as f32 / total)
            .max(2.0)
            .min(bar.right() - left);
        painter.rect_filled(
            Rect::from_min_size(pos2(left, bar.top()), vec2(w, bar.height())),
            CornerRadius::ZERO,
            color,
        );
        left += w;
    }
}

fn letter_color(letter: char) -> egui::Color32 {
    match letter {
        'A' => theme::ok(),
        'D' | 'U' => theme::danger(),
        '?' => theme::text_muted(),
        _ => theme::warn(),
    }
}

/// Draws the connector lines of a tree row (a vertical line for each ancestor with more
/// siblings, an elbow `├` or `└` at the row's own level) and returns where its content starts.
fn tree_lines(painter: &egui::Painter, rect: Rect, trail: &[bool], last: bool, elbow: bool) -> f32 {
    let stroke = Stroke::new(1.0, theme::border_strong());
    let mid = rect.center().y;
    let mut x = rect.left() + 8.0;
    for more in trail {
        if *more {
            painter.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], stroke);
        }
        x += INDENT;
    }
    if elbow {
        let bottom = if last { mid } else { rect.bottom() };
        painter.line_segment(
            [pos2(x - INDENT, rect.top()), pos2(x - INDENT, bottom)],
            stroke,
        );
        painter.line_segment([pos2(x - INDENT, mid), pos2(x - 4.0, mid)], stroke);
    }
    x
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::workspace::git::discover::RepoInfo;
    use time::OffsetDateTime;

    type Text = (String, Rect, egui::Color32);

    struct Fixture {
        workspaces: Vec<Workspace>,
        scans: HashMap<WorkspaceId, GitScan>,
        git: HashMap<PathBuf, GitState>,
        main: WorkspaceId,
        other: WorkspaceId,
    }

    fn workspace(id: WorkspaceId, root: &str, name: &str) -> Workspace {
        Workspace {
            id,
            root_path: root.into(),
            display_name: name.into(),
            last_opened_at: OffsetDateTime::now_utc(),
            is_open: true,
        }
    }

    fn state(files: &[(&str, char)], counts: (u32, u32, u32)) -> GitState {
        GitState::Repo {
            branch: Some("main".into()),
            detached_sha: None,
            has_upstream: true,
            ahead: 1,
            behind: 0,
            staged: counts.0,
            modified: counts.1,
            untracked: counts.2,
            changed: HashSet::new(),
            files: files.iter().map(|(p, c)| (PathBuf::from(p), *c)).collect(),
            files_truncated: false,
            head_oid: None,
        }
    }

    fn fixture() -> Fixture {
        let (main, other) = (WorkspaceId::new(), WorkspaceId::new());
        let repo = |p: &str, kind| RepoInfo {
            path: PathBuf::from(p),
            kind,
            is_symlink: false,
        };
        let mut scans = HashMap::new();
        scans.insert(
            main,
            GitScan {
                gen: 1,
                scanning: false,
                discovery: Some(Discovery {
                    repos: vec![
                        repo("/w/main", RepoKind::Root),
                        repo("/w/main/apps/web", RepoKind::Nested),
                        repo("/w/main/libs/sub", RepoKind::Submodule),
                    ],
                    external_symlinks: vec![PathBuf::from("elsewhere")],
                    partial: false,
                    containing_repo: None,
                }),
            },
        );
        let mut git = HashMap::new();
        git.insert(
            PathBuf::from("/w/main"),
            // The submodule's own path is listed too: it is a child repo, not a file.
            state(&[("src/a.rs", 'M'), ("libs/sub", 'M')], (0, 2, 0)),
        );
        git.insert(
            PathBuf::from("/w/main/apps/web"),
            state(&[("index.html", '?')], (0, 0, 1)),
        );
        git.insert(PathBuf::from("/w/main/libs/sub"), state(&[], (0, 0, 0)));
        Fixture {
            workspaces: vec![
                workspace(other, "/w/other", "other"),
                workspace(main, "/w/main", "main"),
            ],
            scans,
            git,
            main,
            other,
        }
    }

    /// One frame of the window at the smallest window size; the texts it painted and what a
    /// click asked.
    fn frame(
        ctx: &egui::Context,
        vm: &mut GitWindowVm,
        f: &Fixture,
        events: Vec<egui::Event>,
    ) -> (Vec<Text>, Option<GitAction>) {
        let view = GitView {
            workspaces: &f.workspaces,
            scope: Some(f.main),
            scans: &f.scans,
            git: &f.git,
        };
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(crate::MIN_WINDOW_SIZE[0], crate::MIN_WINDOW_SIZE[1]),
            )),
            events,
            ..Default::default()
        };
        let mut action = None;
        let out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| action = show(ui, vm, &view).git);
        });
        fn walk(s: &egui::Shape, v: &mut Vec<Text>) {
            match s {
                egui::Shape::Text(t) => v.push((
                    t.galley.text().to_string(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                    t.galley
                        .job
                        .sections
                        .first()
                        .map_or(egui::Color32::PLACEHOLDER, |s| s.format.color),
                )),
                egui::Shape::Vec(l) => l.iter().for_each(|s| walk(s, v)),
                _ => {}
            }
        }
        let mut texts = Vec::new();
        out.shapes.iter().for_each(|c| walk(&c.shape, &mut texts));
        out.drop_without_applying_deltas();
        (texts, action)
    }

    fn click(
        ctx: &egui::Context,
        vm: &mut GitWindowVm,
        f: &Fixture,
        at: egui::Pos2,
    ) -> Option<GitAction> {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(ctx, vm, f, vec![egui::Event::PointerMoved(at)]);
        frame(ctx, vm, f, vec![button(true)]);
        frame(ctx, vm, f, vec![button(false)]).1
    }

    fn at<'a>(texts: &'a [Text], what: &str) -> &'a Text {
        texts
            .iter()
            .find(|(t, _, _)| t.contains(what))
            .unwrap_or_else(|| panic!("{what:?} not drawn in {texts:?}"))
    }

    fn window() -> (egui::Context, GitWindowVm, Fixture) {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut vm = GitWindowVm::default();
        let f = fixture();
        // Fonts and sizes settle on the first frames.
        frame(&ctx, &mut vm, &f, vec![]);
        frame(&ctx, &mut vm, &f, vec![]);
        (ctx, vm, f)
    }

    #[test]
    fn the_tree_shows_each_repo_with_its_kind_the_summary_and_a_muted_other_workspace() {
        let (ctx, mut vm, f) = window();
        let (texts, _) = frame(&ctx, &mut vm, &f, vec![]);
        let t = &crate::i18n::t().windows;
        at(&texts, &(t.gw_summary)(3, 2, 3));
        for want in [
            "main",
            "apps/web",
            "libs/sub",
            t.gw_kind_nested,
            t.gw_kind_submodule,
            t.gw_clean,
            "2 modified",
            "1 untracked",
            "elsewhere",
            t.gw_external_link,
        ] {
            at(&texts, want);
        }
        // The other workspace is muted and offers a scan.
        let (_, _, color) = at(&texts, "other");
        assert_eq!(*color, theme::text_muted());
        at(&texts, t.gw_not_scanned);
        let (_, _, main) = at(&texts, "main");
        assert_ne!(
            *main,
            theme::text_muted(),
            "the selected workspace is not muted"
        );
        // Everything fits the smallest window, and the sub repo hangs below the root row.
        assert!(texts
            .iter()
            .all(|(_, r, _)| r.right() <= crate::MIN_WINDOW_SIZE[0]));
        assert!(at(&texts, "libs/sub").1.top() > at(&texts, "main").1.top());
    }

    #[test]
    fn clicking_an_unscanned_workspace_asks_for_a_scan() {
        let (ctx, mut vm, f) = window();
        let (texts, _) = frame(&ctx, &mut vm, &f, vec![]);
        let row = at(&texts, "other").1.center();
        assert_eq!(
            click(&ctx, &mut vm, &f, row),
            Some(GitAction::Scan(f.other))
        );
        assert!(vm.open_ws.contains(&f.other));
    }

    #[test]
    fn clicking_a_repo_opens_its_changes_and_a_file_opens_with_itself_selected() {
        let (ctx, mut vm, f) = window();
        let (texts, _) = frame(&ctx, &mut vm, &f, vec![]);
        // A workspace that is itself a git repo draws once, not duplicated as a child row.
        assert_eq!(
            texts.iter().filter(|(t, _, _)| t == "main").count(),
            1,
            "workspace root repo must not be duplicated: {texts:?}"
        );
        let web = at(&texts, "apps/web").1.center();
        assert_eq!(
            click(&ctx, &mut vm, &f, web),
            Some(GitAction::OpenRepo(PathBuf::from("/w/main/apps/web")))
        );
        // The root repo's own changed files appear directly under it (minus the child repo).
        let (texts, _) = frame(&ctx, &mut vm, &f, vec![]);
        let file = at(&texts, "src/a.rs").1.center();
        assert_eq!(
            texts.iter().filter(|(t, _, _)| t == "libs/sub").count(),
            1,
            "the submodule shows once, as a repo, not again as a changed file"
        );
        assert_eq!(
            click(&ctx, &mut vm, &f, file),
            Some(GitAction::OpenFile(
                PathBuf::from("/w/main"),
                "src/a.rs".into()
            ))
        );
        // Clicking the selected workspace's chevron collapses it like any other workspace.
        let (texts, _) = frame(&ctx, &mut vm, &f, vec![]);
        let chevron = texts
            .iter()
            .filter(|(t, _, _)| t == icons::EXPANDED)
            .map(|(_, r, _)| r.center())
            .min_by(|a, b| a.y.total_cmp(&b.y))
            .expect("expanded chevron on the selected workspace");
        assert_eq!(click(&ctx, &mut vm, &f, chevron), None);
        assert!(vm.closed_ws.contains(&f.main));
        let (texts, _) = frame(&ctx, &mut vm, &f, vec![]);
        assert!(
            !texts.iter().any(|(t, _, _)| t == "apps/web"),
            "collapsing the selected workspace hides its repos"
        );
        // Clicking the chevron again expands it.
        let collapsed = texts
            .iter()
            .filter(|(t, _, _)| t == icons::COLLAPSED)
            .map(|(_, r, _)| r.center())
            .min_by(|a, b| a.y.total_cmp(&b.y))
            .expect("collapsed chevron on the selected workspace");
        assert_eq!(click(&ctx, &mut vm, &f, collapsed), None);
        assert!(!vm.closed_ws.contains(&f.main));
    }

    #[test]
    fn a_scan_in_flight_and_an_empty_workspace_say_so() {
        let (ctx, mut vm, mut f) = window();
        f.scans.get_mut(&f.main).unwrap().scanning = true;
        let (texts, _) = frame(&ctx, &mut vm, &f, vec![]);
        let t = &crate::i18n::t().windows;
        at(&texts, t.gw_scanning);
        f.scans.get_mut(&f.main).unwrap().scanning = false;
        f.scans.get_mut(&f.main).unwrap().discovery = Some(Discovery {
            partial: true,
            ..Default::default()
        });
        let (texts, _) = frame(&ctx, &mut vm, &f, vec![]);
        at(&texts, t.gw_empty);
        at(&texts, t.gw_partial);
    }
}
