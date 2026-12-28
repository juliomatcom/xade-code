//! The git changes modal: the repo's changed files as a tree on the left, one file's diff on
//! the right. Opened from the status bar, View menu, or sidebar context menus.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use egui::{Align, Layout, RichText};

use crate::app::App;
use crate::settings::theme;
use crate::ui::controls;
use crate::ui::icons;
use crate::windows::status_bar::GIT_DOWNLOAD_URL;
use crate::workspace::diff::modal;
use crate::workspace::diff::model::DiffData;
use crate::workspace::file_tree::{self, TreeAction};
use crate::workspace::git::changes::{ChangedFile, Changes, ListError, Scope, Status};
use xade_core::{ProviderId, SessionId};

const TREE_WIDTH: f32 = 280.0;

#[derive(Default)]
pub struct Dir {
    dirs: BTreeMap<String, Dir>,
    /// File name and its index in `files`.
    files: Vec<(String, usize)>,
}

pub enum LoadState {
    Loading,
    Ready {
        top: PathBuf,
        base: String,
        base_label: Option<String>,
        files: Vec<ChangedFile>,
        /// Working-tree (uncommitted + both) files, prebuilt once when `files` arrive.
        uncommitted_tree: Dir,
        uncommitted_count: usize,
        /// Unpushed committed-only files (clean in the working tree).
        committed_tree: Dir,
        committed_count: usize,
    },
    Error(ListError),
}

pub struct GitModal {
    pub dir: PathBuf,
    pub state: LoadState,
    /// Path (relative to the repo root) of the file whose diff shows.
    pub selected: Option<String>,
    /// Folders (`a/b/`, relative to `dir`) the user collapsed; all start open.
    pub collapsed: HashSet<String>,
    /// The loaded diff of `selected`, or why there is none.
    pub diff: Option<(String, Result<DiffData, String>)>,
}

impl GitModal {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            state: LoadState::Loading,
            selected: None,
            collapsed: HashSet::new(),
            diff: None,
        }
    }

    /// Stores a listing result, builds the tree once, and returns the file to select next.
    pub fn apply_changes(&mut self, result: Result<Changes, ListError>) -> Option<String> {
        self.diff = None;
        match result {
            Ok(c) => {
                let keep = self
                    .selected
                    .clone()
                    .filter(|rel| c.files.iter().any(|f| &f.rel == rel));
                let next = keep.or_else(|| {
                    c.files
                        .iter()
                        .find(|f| f.scope != Scope::Committed)
                        .or_else(|| c.files.first())
                        .map(|f| f.rel.clone())
                });
                let uncommitted_tree =
                    build_filtered(&c.files, &c.prefix, |f| f.scope != Scope::Committed);
                let committed_tree =
                    build_filtered(&c.files, &c.prefix, |f| f.scope == Scope::Committed);
                let uncommitted_count = c
                    .files
                    .iter()
                    .filter(|f| f.scope != Scope::Committed)
                    .count();
                let committed_count = c.files.len() - uncommitted_count;
                self.state = LoadState::Ready {
                    top: c.top,
                    base: c.base,
                    base_label: c.base_label,
                    files: c.files,
                    uncommitted_tree,
                    uncommitted_count,
                    committed_tree,
                    committed_count,
                };
                self.selected = None;
                next
            }
            Err(e) => {
                self.state = LoadState::Error(e);
                self.selected = None;
                None
            }
        }
    }

    /// Looks up a changed file by its repo-relative path, returning `(repo_root, base_rev, file)`.
    pub fn lookup_file(&self, rel: &str) -> Option<(PathBuf, String, ChangedFile)> {
        let LoadState::Ready {
            top, base, files, ..
        } = &self.state
        else {
            return None;
        };
        let file = files.iter().find(|f| f.rel == rel)?.clone();
        Some((top.clone(), base.clone(), file))
    }

    fn selected_file(&self) -> Option<&ChangedFile> {
        let rel = self.selected.as_deref()?;
        let LoadState::Ready { files, .. } = &self.state else {
            return None;
        };
        files.iter().find(|f| f.rel == rel)
    }
}

enum Action {
    None,
    Close,
    Refresh,
    Select(String),
    Toggle(String),
    OpenInXade(PathBuf),
    /// Review the uncommitted changes of this session with this provider.
    Review(SessionId, ProviderId),
}

/// Draws the modal while `app.git_modal` is set.
pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(modal) = app.git_modal.as_ref() else {
        return;
    };
    let mut action = Action::None;
    let review = app.review_target().map(|id| (id, app.review_targets()));
    let size = ctx.content_rect().size() * 0.8
        - egui::Vec2::splat(2.0 * f32::from(crate::ui::MODAL_MARGIN));
    let resp = crate::ui::modal(ctx, egui::Id::unique("git_modal")).show(ctx, |ui| {
        ui.set_min_size(size);
        ui.set_max_size(size);
        header(ui, modal, review.as_ref(), &mut action);
        ui.separator();
        ui.horizontal_top(|ui| {
            let height = ui.available_height();
            // Top-down on purpose: a scroll area takes its parent's layout, and this row is
            // horizontal, which would lay the tree rows side by side.
            ui.allocate_ui_with_layout(
                egui::vec2(TREE_WIDTH, height),
                egui::Layout::top_down(Align::Min),
                |ui| {
                    ui.set_min_size(egui::vec2(TREE_WIDTH, height));
                    ui.set_max_size(egui::vec2(TREE_WIDTH, height));
                    tree(ui, modal, height, &mut action);
                },
            );
            ui.separator();
            ui.vertical(|ui| detail(ui, modal, &mut action));
        });
    });
    if matches!(action, Action::None) && resp.should_close() {
        action = Action::Close;
    }
    match action {
        Action::None => {}
        Action::Close => app.git_modal = None,
        Action::Refresh => app.refresh_git_changes(),
        Action::Select(rel) => app.select_git_file(rel),
        Action::Toggle(dir) => {
            if let Some(m) = app.git_modal.as_mut() {
                if !m.collapsed.remove(&dir) {
                    m.collapsed.insert(dir);
                }
            }
        }
        Action::Review(session, by) => {
            app.git_modal = None;
            app.open_review_for(session, by);
        }
        Action::OpenInXade(path) => {
            app.git_modal = None;
            app.tree_action(TreeAction::Open(path));
        }
    }
}

type ReviewTarget = (SessionId, Vec<(ProviderId, &'static str)>);

fn header(ui: &mut egui::Ui, modal: &GitModal, review: Option<&ReviewTarget>, action: &mut Action) {
    let t = &crate::i18n::t().workspace;
    ui.horizontal(|ui| {
        let name = modal.dir.file_name().map_or_else(
            || modal.dir.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        ui.label(theme::title((t.git_title)(&name), 16.0))
            .on_hover_text(modal.dir.display().to_string());
        if let LoadState::Ready {
            files, base_label, ..
        } = &modal.state
        {
            let summary = match base_label {
                Some(label) => (t.git_summary_vs)(files.len(), label),
                None => (t.git_summary)(files.len()),
            };
            ui.label(RichText::new(summary).color(theme::text_muted()));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if controls::window_button(ui, icons::CLOSE, t.diff_close, "").clicked() {
                *action = Action::Close;
            }
            if ui
                .button(icons::with(icons::RETRY, t.git_refresh))
                .clicked()
            {
                *action = Action::Refresh;
            }
            if let Some((session, providers)) = review.filter(|(_, p)| !p.is_empty()) {
                if let Some(by) = crate::windows::session::review_menu_button(ui, providers) {
                    *action = Action::Review(*session, by);
                }
            }
        });
    });
}

#[cfg(test)]
fn build(files: &[ChangedFile], prefix: &str) -> Dir {
    build_filtered(files, prefix, |_| true)
}

/// The tree of `files` matching `keep`, each shown by its path below `prefix`.
fn build_filtered(files: &[ChangedFile], prefix: &str, keep: impl Fn(&ChangedFile) -> bool) -> Dir {
    let mut root = Dir::default();
    for (index, f) in files.iter().enumerate() {
        if !keep(f) {
            continue;
        }
        let shown = f
            .rel
            .strip_prefix(prefix)
            .unwrap_or(&f.rel)
            .trim_end_matches('/');
        if shown.is_empty() {
            continue;
        }
        let mut parts: Vec<&str> = shown.split('/').collect();
        let name = parts.pop().unwrap_or_default().to_string();
        let mut node = &mut root;
        for part in parts {
            node = node.dirs.entry(part.to_string()).or_default();
        }
        node.files.push((name, index));
    }
    root
}

fn status_color(status: Status) -> egui::Color32 {
    match status {
        Status::Deleted | Status::Conflict => theme::danger(),
        Status::Added | Status::Untracked => theme::ok(),
        Status::Modified | Status::Renamed => theme::warn(),
    }
}

fn display_label(file: &ChangedFile) -> String {
    match &file.from {
        Some(from) => format!("{from} \u{2192} {}", file.rel),
        None => file.rel.clone(),
    }
}

fn tree(ui: &mut egui::Ui, modal: &GitModal, height: f32, action: &mut Action) {
    let t = &crate::i18n::t().workspace;
    let (files, uncommitted_tree, uncommitted_count, committed_tree, committed_count) =
        match &modal.state {
            LoadState::Loading => {
                ui.horizontal(|ui| {
                    crate::ui::spinner(ui, 12.0);
                    ui.label(RichText::new(t.git_loading).color(theme::text_muted()));
                });
                return;
            }
            LoadState::Error(ListError::GitMissing) => {
                let hint = RichText::new(t.git_missing_hint).color(theme::warn());
                let resp = ui
                    .add(
                        egui::Label::new(hint)
                            .selectable(false)
                            .sense(egui::Sense::click()),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text((t.git_missing_tip)(GIT_DOWNLOAD_URL));
                if resp.clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(GIT_DOWNLOAD_URL));
                }
                return;
            }
            LoadState::Error(ListError::NotARepo) => {
                ui.label(RichText::new(t.git_not_a_repo).color(theme::text_muted()));
                return;
            }
            LoadState::Error(ListError::Failed(why)) => {
                ui.label(RichText::new(why).color(theme::danger()));
                return;
            }
            LoadState::Ready {
                files,
                uncommitted_tree,
                uncommitted_count,
                committed_tree,
                committed_count,
                ..
            } => (
                files,
                uncommitted_tree,
                *uncommitted_count,
                committed_tree,
                *committed_count,
            ),
        };
    if files.is_empty() {
        ui.label(RichText::new(t.git_no_changes).color(theme::text_muted()));
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("git_modal_tree")
        .max_height(height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let ctx = Ctx {
                files,
                collapsed: &modal.collapsed,
                selected: modal.selected.as_deref(),
            };
            if committed_count == 0 {
                draw_dir(ui, uncommitted_tree, "", 0, &ctx, action);
            } else {
                if uncommitted_count > 0 {
                    section_heading(ui, &(t.git_section_uncommitted)(uncommitted_count));
                    draw_dir(ui, uncommitted_tree, "", 0, &ctx, action);
                    ui.add_space(8.0);
                }
                section_heading(ui, &(t.git_section_unpushed)(committed_count));
                draw_dir(ui, committed_tree, "c:", 0, &ctx, action);
            }
        });
}

fn section_heading(ui: &mut egui::Ui, label: &str) {
    ui.add_space(2.0);
    ui.label(
        RichText::new(label)
            .small()
            .strong()
            .color(theme::text_muted()),
    );
    ui.add_space(2.0);
}

/// What every row of the tree reads.
struct Ctx<'a> {
    files: &'a [ChangedFile],
    collapsed: &'a HashSet<String>,
    selected: Option<&'a str>,
}

/// Folders first, then files, one flat column like the sidebar tree; a collapsed folder hides
/// its rows.
fn draw_dir(
    ui: &mut egui::Ui,
    dir: &Dir,
    prefix: &str,
    depth: usize,
    ctx: &Ctx,
    action: &mut Action,
) {
    for (name, sub) in &dir.dirs {
        let path = format!("{prefix}{name}/");
        let open = !ctx.collapsed.contains(&path);
        let resp = file_tree::paint_row(
            ui,
            depth,
            name,
            Some(open),
            theme::warn(),
            false,
            None,
            false,
            egui::Sense::click(),
        );
        if resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            *action = Action::Toggle(path.clone());
        }
        if open {
            draw_dir(ui, sub, &path, depth + 1, ctx, action);
        }
    }
    for (name, index) in &dir.files {
        let file = &ctx.files[*index];
        let color = status_color(file.status);
        let selected = ctx.selected == Some(file.rel.as_str());
        let resp = file_tree::paint_row(
            ui,
            depth,
            name,
            None,
            color,
            selected,
            Some((file.status.letter(), color)),
            false,
            egui::Sense::click(),
        );
        let resp = resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(display_label(file));
        if resp.clicked() && !selected {
            *action = Action::Select(file.rel.clone());
        }
    }
}

fn detail(ui: &mut egui::Ui, modal: &GitModal, action: &mut Action) {
    let t = &crate::i18n::t().workspace;
    let Some(rel) = modal.selected.as_deref() else {
        if matches!(&modal.state, LoadState::Ready { files, .. } if !files.is_empty()) {
            ui.label(RichText::new(t.git_select_file).color(theme::text_muted()));
        }
        return;
    };
    let file = modal.selected_file();
    let deleted = file.is_some_and(|f| f.status == Status::Deleted);
    let title = file.map_or_else(|| rel.to_string(), display_label);
    let shown = modal.diff.as_ref().filter(|(r, _)| r == rel);
    // One line tall, laid out right-to-left first so long paths truncate without pushing buttons
    // away, and without stretching vertically over the diff body.
    crate::ui::result_line(ui, |ui| {
        if let Some((_, Ok(data))) = shown {
            ui.label(
                RichText::new(format!("+{}  \u{2212}{}", data.added, data.removed))
                    .color(theme::text_muted()),
            );
            if !deleted
                && ui
                    .button(icons::with(icons::FILE, t.diff_open_in_xade))
                    .clicked()
            {
                *action = Action::OpenInXade(data.path.clone());
            }
        }
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            if let (
                Some(f),
                LoadState::Ready {
                    base_label: Some(_),
                    ..
                },
            ) = (file, &modal.state)
            {
                let (label, color) = match f.scope {
                    Scope::Uncommitted => (t.git_scope_uncommitted, theme::warn()),
                    Scope::Committed => (t.git_scope_unpushed, theme::text_muted()),
                    Scope::Both => (t.git_scope_both, theme::warn()),
                };
                controls::badge(ui, label, color);
            }
            ui.add(egui::Label::new(RichText::new(&title).strong()).truncate())
                .on_hover_text(&title);
        });
    });
    ui.separator();
    match shown {
        None => {
            ui.horizontal(|ui| {
                crate::ui::spinner(ui, 12.0);
                ui.label(RichText::new(t.git_loading).color(theme::text_muted()));
            });
        }
        Some((_, Err(why))) => {
            ui.label(RichText::new(why).color(theme::text_muted()));
        }
        Some((_, Ok(data))) if data.too_large => {
            ui.label(RichText::new(t.diff_too_large).color(theme::text_muted()));
        }
        Some((_, Ok(data))) if data.rows.is_empty() => {
            ui.label(RichText::new(t.git_no_diff).color(theme::text_muted()));
        }
        Some((_, Ok(data))) => modal::body(ui, data),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn file(rel: &str, status: Status) -> ChangedFile {
        ChangedFile {
            rel: rel.into(),
            status,
            from: None,
            scope: Scope::Uncommitted,
            base_override: None,
        }
    }

    #[test]
    fn a_folder_scope_roots_the_tree_at_that_folder() {
        let files = [
            file("src/ui/a.rs", Status::Modified),
            file("src/b.rs", Status::Added),
            file("src/nested/", Status::Untracked),
        ];
        let root = build(&files, "src/");
        assert_eq!(root.dirs.keys().collect::<Vec<_>>(), ["ui"]);
        assert_eq!(
            root.files,
            [("b.rs".to_string(), 1), ("nested".to_string(), 2)]
        );
        let whole = build(&files, "");
        assert_eq!(whole.dirs.keys().collect::<Vec<_>>(), ["src"]);
        assert!(whole.files.is_empty());
    }

    #[test]
    fn tree_lists_files_and_the_selected_diff_and_esc_closes() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("xade-gitmodal-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        let mut modal = GitModal::new(dir.clone());
        let files = vec![
            file("src/main.rs", Status::Modified),
            file("README.md", Status::Untracked),
            file("gone.rs", Status::Deleted),
            ChangedFile {
                rel: "moved.rs".into(),
                status: Status::Renamed,
                from: Some("orig.rs".into()),
                scope: Scope::Uncommitted,
                base_override: None,
            },
        ];
        modal.apply_changes(Ok(Changes {
            top: dir.clone(),
            prefix: String::new(),
            base: "HEAD".into(),
            base_label: None,
            files,
        }));
        modal.selected = Some("src/main.rs".into());
        modal.diff = Some((
            "src/main.rs".into(),
            Ok(DiffData::from_texts(
                &dir.join("src/main.rs"),
                "fn old() {}\n",
                "fn brand_new() {}\n",
            )),
        ));
        app.git_modal = Some(modal);

        let frame = |app: &mut App, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                events,
                ..Default::default()
            };
            let out = ctx.run_pass(input, |ctx| show(app, ctx));
            fn walk(s: &egui::Shape, v: &mut Vec<(String, egui::Rect)>) {
                match s {
                    egui::Shape::Text(t) => v.push((
                        t.galley.text().to_string(),
                        t.galley.rect.translate(t.pos.to_vec2()),
                    )),
                    egui::Shape::Vec(l) => l.iter().for_each(|s| walk(s, v)),
                    _ => {}
                }
            }
            let mut texts = Vec::new();
            out.shapes.iter().for_each(|c| walk(&c.shape, &mut texts));
            out.drop_without_applying_deltas();
            let text: String = texts.iter().map(|(t, _)| format!("{t}\n")).collect();
            (text, texts)
        };
        frame(&mut app, vec![]);
        let (text, rects) = frame(&mut app, vec![]);
        for want in [
            "README.md",
            "main.rs",
            "fn brand_new() {}",
            "fn old() {}",
            "Open in Xade Code",
        ] {
            assert!(text.contains(want), "missing {want:?} in {text}");
        }
        let row =
            |text: &str, name: &str| text.lines().any(|l| l.ends_with(name) && !l.contains('/'));
        assert!(row(&text, "main.rs"), "file row under its folder: {text}");
        // One column: each row sits below the one before, inside the tree's width.
        let at = |name: &str| {
            rects
                .iter()
                .find(|(t, _)| t.ends_with(name) && !t.contains('/'))
                .map(|(_, r)| *r)
                .unwrap_or_else(|| panic!("{name} not drawn: {text}"))
        };
        let (src, main, readme) = (at("src"), at("main.rs"), at("README.md"));
        assert!(src.bottom() <= main.top() + 1.0, "{src:?} {main:?}");
        assert!(main.bottom() <= readme.top() + 1.0, "{main:?} {readme:?}");
        assert!(
            main.left() > src.left(),
            "files are indented under the folder"
        );
        let letters: Vec<_> = rects
            .iter()
            .filter(|(t, _)| matches!(t.as_str(), "M" | "U" | "D" | "R"))
            .collect();
        assert!(
            letters.len() == 4
                && letters
                    .iter()
                    .all(|(_, r)| r.right() < src.left() + TREE_WIDTH + 8.0),
            "status letters stay inside the tree column: {rects:?}"
        );
        // The detail header sits near the top of the modal, aligned with the top of the tree.
        let detail_title = rects
            .iter()
            .find(|(t, _)| t == "src/main.rs")
            .map(|(_, r)| *r)
            .expect("detail header drawn");
        assert!(
            (detail_title.top() - src.top()).abs() < 32.0,
            "detail header must sit at the top, not vertically centered: {detail_title:?} vs {src:?}"
        );

        // Deleted file hides Open in Xade Code.
        {
            let m = app.git_modal.as_mut().unwrap();
            m.selected = Some("gone.rs".into());
            m.diff = Some((
                "gone.rs".into(),
                Ok(DiffData::from_texts(&dir.join("gone.rs"), "bye\n", "")),
            ));
        }
        frame(&mut app, vec![]);
        let (del_text, _) = frame(&mut app, vec![]);
        assert!(
            !del_text.contains("Open in Xade Code"),
            "deleted file must not offer Open in Xade Code: {del_text}"
        );

        // Renamed file shows its origin, and an empty diff explains itself.
        {
            let m = app.git_modal.as_mut().unwrap();
            m.selected = Some("moved.rs".into());
            m.diff = Some((
                "moved.rs".into(),
                Ok(DiffData::from_texts(&dir.join("moved.rs"), "", "")),
            ));
        }
        frame(&mut app, vec![]);
        let (ren_text, _) = frame(&mut app, vec![]);
        assert!(
            ren_text.contains("orig.rs \u{2192} moved.rs")
                && ren_text.contains("No content differences"),
            "rename origin and empty-diff note missing: {ren_text}"
        );

        // Collapsing a folder hides its rows.
        app.git_modal
            .as_mut()
            .unwrap()
            .collapsed
            .insert("src/".into());
        frame(&mut app, vec![]);
        let (text, _) = frame(&mut app, vec![]);
        assert!(
            !row(&text, "main.rs"),
            "collapsed folder hides its rows: {text}"
        );
        assert!(row(&text, "README.md") && row(&text, "src"), "{text}");

        // Missing git shows an install hint without a bogus "0 files" count.
        app.git_modal
            .as_mut()
            .unwrap()
            .apply_changes(Err(ListError::GitMissing));
        frame(&mut app, vec![]);
        let (missing_text, _) = frame(&mut app, vec![]);
        assert!(
            missing_text.contains("Git is not installed"),
            "{missing_text}"
        );
        assert!(
            !missing_text.contains("0 files"),
            "error state must not show 0 files: {missing_text}"
        );

        frame(
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(app.git_modal.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn many_changed_files_scroll_inside_the_modal_instead_of_overflowing_it() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("xade-gitmodal-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        let mut modal = GitModal::new(dir.clone());
        let files: Vec<_> = (0..50)
            .map(|i| file(&format!("f{i:02}.rs"), Status::Modified))
            .collect();
        modal.apply_changes(Ok(Changes {
            top: dir.clone(),
            prefix: String::new(),
            base: "HEAD".into(),
            base_label: None,
            files,
        }));
        // A long diff beside the list must not stretch the modal either.
        let old: String = (0..400).map(|i| format!("line {i}\n")).collect();
        let new: String = (0..400).map(|i| format!("LINE {i}\n")).collect();
        modal.selected = Some("f00.rs".into());
        modal.diff = Some((
            "f00.rs".into(),
            Ok(DiffData::from_texts(&dir.join("f00.rs"), &old, &new)),
        ));
        app.git_modal = Some(modal);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
        let frame = |app: &mut App, scroll: f32| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::PointerMoved(egui::pos2(200.0, 400.0)),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        source: egui::MouseWheelSource::Wheel,
                        delta: egui::vec2(0.0, -scroll),
                        phase: egui::TouchPhase::Move,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            };
            let out = ctx.run_pass(input, |ctx| show(app, ctx));
            fn walk(s: &egui::Shape, v: &mut Vec<(String, egui::Rect)>) {
                match s {
                    egui::Shape::Text(t) => v.push((
                        t.galley.text().to_string(),
                        t.galley.rect.translate(t.pos.to_vec2()),
                    )),
                    egui::Shape::Vec(l) => l.iter().for_each(|s| walk(s, v)),
                    _ => {}
                }
            }
            let mut texts = Vec::new();
            out.shapes.iter().for_each(|c| walk(&c.shape, &mut texts));
            out.drop_without_applying_deltas();
            texts
        };
        frame(&mut app, 0.0);
        let texts = frame(&mut app, 0.0);
        // The list's own rows: the diff's header on the right names the file too.
        let list_right = screen.width() * 0.1 + TREE_WIDTH + 40.0;
        let row = |texts: &[(String, egui::Rect)], name: &str| {
            texts
                .iter()
                .find(|(t, r)| t.ends_with(name) && !t.contains('/') && r.right() < list_right)
                .map(|(_, r)| *r)
        };
        let first = row(&texts, "f00.rs").expect("the first file is drawn");
        // The modal is 80% of the window and centred: nothing may reach past its bottom edge.
        let bottom = screen.center().y + screen.height() * 0.4;
        assert!(
            texts.iter().all(|(_, r)| r.bottom() <= bottom + 1.0),
            "text past the modal's bottom edge ({bottom}): {:?}",
            texts
                .iter()
                .map(|(t, r)| (t, r.bottom()))
                .collect::<Vec<_>>()
        );
        assert!(
            row(&texts, "f49.rs").is_none(),
            "the last file waits below the fold"
        );
        // Scrolling the list brings it up and moves the first one out.
        for _ in 0..40 {
            frame(&mut app, 400.0);
        }
        let texts = frame(&mut app, 0.0);
        assert!(row(&texts, "f49.rs").is_some(), "scrolled to the end");
        assert!(
            row(&texts, "f00.rs").is_none_or(|r| r.top() < first.top()),
            "the first file scrolled away"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
