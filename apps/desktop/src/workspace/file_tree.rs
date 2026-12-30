//! Sidebar file tree: lazy `read_dir` per expanded folder, re-read every few seconds while expanded.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use egui::text::{LayoutJob, TextWrapping};
use egui::{Sense, TextStyle};
use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::settings::theme;
use crate::ui::icons;

/// Entries shown per folder; the rest collapse into a "… N more" row.
pub const MAX_ENTRIES: usize = 2000;
const INDENT: f32 = 14.0;
const CHEVRON_W: f32 = 14.0;
/// Room for the icon beside the field of a row being renamed.
const ICON_W: f32 = 16.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File,
    /// A symlink to a folder: expands in the tree like a folder.
    SymlinkDir,
    /// A symlink to a file, or a broken one: opens like a file.
    SymlinkFile,
}

impl Kind {
    /// Folders and symlinks to folders expand.
    pub fn is_dir(self) -> bool {
        matches!(self, Self::Dir | Self::SymlinkDir)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub kind: Kind,
    /// Excluded by the repo's ignore rules (itself or a parent folder); drawn dimmer.
    pub ignored: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    pub entries: Vec<Entry>,
    /// Entries beyond the cap.
    pub more: usize,
}

enum Node {
    Loading,
    Loaded(Listing),
    Failed(String),
}

/// What a click on a row, or its right-click menu, asks the app to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeAction {
    Toggle(PathBuf),
    Open(PathBuf),
    /// Open the file in a window of its own instead of as a tab.
    OpenInNewWindow(PathBuf),
    /// Mention this entry in the current session's message box.
    Attach(PathBuf),
    /// Show this folder in the system file manager.
    Reveal(PathBuf),
    /// Review the uncommitted changes at or below this folder.
    GitChanges(PathBuf),
    /// Open a terminal window in this folder.
    OpenTerminal(PathBuf),
    /// Ask for the name of a new file in this folder.
    NewFile(PathBuf),
    /// Ask for the name of a new folder in this folder.
    NewFolder(PathBuf),
    /// Put this entry on the clipboard, to be moved by the next Paste.
    Cut(PathBuf),
    /// Put this entry on the clipboard.
    Copy(PathBuf),
    /// Copy (after Cut, move) the clipboard's files into this folder.
    Paste(PathBuf),
    /// Edit this entry's name in its row, in the tree of the workspace at `root`.
    Rename {
        root: PathBuf,
        path: PathBuf,
    },
    /// Give this entry the name typed in its row.
    RenameTo {
        path: PathBuf,
        name: String,
    },
    /// Ask before moving to the Trash.
    Delete(PathBuf),
    /// Start dragging this file or folder onto a chat's composer.
    DragStart {
        path: PathBuf,
        name: String,
    },
}

/// The row whose name is being edited.
#[derive(Debug)]
pub struct Renaming {
    /// Nested workspaces show the same path in two trees; only this one's row is edited.
    root: PathBuf,
    path: PathBuf,
    name: String,
    /// The field still has to take focus.
    focus: bool,
    /// The row was found this frame; one that is gone ends the edit.
    drawn: bool,
}

/// A folder is expanded exactly when it has a node.
#[derive(Default)]
pub struct FileTree {
    nodes: HashMap<PathBuf, Node>,
    renaming: Option<Renaming>,
    /// File row waiting to be scrolled into view once its parent folder loads.
    scroll_to: Option<PathBuf>,
}

impl FileTree {
    pub fn is_expanded(&self, path: &Path) -> bool {
        self.nodes.contains_key(path)
    }

    pub fn has_expanded(&self) -> bool {
        !self.nodes.is_empty()
    }

    /// Turns the row of `path`, in the tree of `root`, into a field with its name.
    pub fn start_rename(&mut self, root: PathBuf, path: PathBuf) {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.renaming = Some(Renaming {
            root,
            path,
            name,
            focus: true,
            drawn: false,
        });
    }

    /// Takes the edit out while the rows are drawn; `put_renaming` gives it back.
    pub fn take_renaming(&mut self) -> Option<Renaming> {
        let mut renaming = self.renaming.take()?;
        renaming.drawn = false;
        Some(renaming)
    }

    /// Keeps an edit whose row was drawn, unless another one started meanwhile.
    pub fn put_renaming(&mut self, renaming: Option<Renaming>) {
        if self.renaming.is_none() {
            self.renaming = renaming.filter(|r| r.drawn);
        }
    }

    pub fn scroll_target(&self) -> Option<&Path> {
        self.scroll_to.as_deref()
    }

    /// Marks `path` to be scrolled into view once its parent folder is drawn.
    pub fn set_scroll_target(&mut self, path: PathBuf) {
        self.scroll_to = Some(path);
    }

    pub fn clear_scroll(&mut self) {
        self.scroll_to = None;
    }

    /// Collapses `path` and every folder below it, clearing a reveal scroll inside them.
    pub fn collapse(&mut self, path: &Path) {
        self.nodes.retain(|p, _| !p.starts_with(path));
        if self
            .scroll_to
            .as_deref()
            .is_some_and(|p| p.starts_with(path))
        {
            self.scroll_to = None;
        }
    }

    /// Collapses every expanded folder and clears any pending reveal scroll.
    pub fn collapse_all(&mut self) {
        self.nodes.clear();
        self.scroll_to = None;
    }

    /// Every expanded folder, with the listing it shows once loaded.
    pub fn expanded(&self) -> Vec<(PathBuf, Option<Listing>)> {
        self.nodes
            .iter()
            .map(|(p, n)| {
                let shown = match n {
                    Node::Loaded(l) => Some(l.clone()),
                    Node::Loading | Node::Failed(_) => None,
                };
                (p.clone(), shown)
            })
            .collect()
    }

    /// Ensures `path` is expanded without collapsing an already-expanded folder. Returns `true`
    /// when newly marked loading and the caller should read the directory.
    pub fn expand(&mut self, path: &Path) -> bool {
        if self.is_expanded(path) {
            false
        } else {
            self.nodes.insert(path.to_path_buf(), Node::Loading);
            true
        }
    }

    /// Collapses an expanded folder (dropping its cache and its subfolders') and returns
    /// `false`; otherwise marks it loading and returns `true`: the caller reads the directory.
    pub fn toggle(&mut self, path: &Path) -> bool {
        if self.is_expanded(path) {
            self.nodes.retain(|p, _| !p.starts_with(path));
            if self
                .scroll_to
                .as_deref()
                .is_some_and(|p| p.starts_with(path))
            {
                self.scroll_to = None;
            }
            false
        } else {
            self.nodes.insert(path.to_path_buf(), Node::Loading);
            true
        }
    }

    /// Stores a read result; dropped when the folder was collapsed meanwhile.
    pub fn loaded(&mut self, path: &Path, result: Result<Listing, String>) {
        if let Some(node) = self.nodes.get_mut(path) {
            let clear_scroll = self.scroll_to.as_deref().is_some_and(|target| {
                target.parent() == Some(path)
                    && match &result {
                        Ok(l) => !l.entries.iter().any(|e| e.path == target),
                        Err(_) => true,
                    }
            });
            *node = match result {
                Ok(l) => Node::Loaded(l),
                Err(e) => Node::Failed(e),
            };
            if clear_scroll {
                self.scroll_to = None;
            }
        }
    }
}

/// Resolves `.` and `..` components: when `..` is present (which can follow a symlink on Unix),
/// prefers `std::fs::canonicalize` and falls back to lexical normalization if the path is not on
/// disk. Paths without `.` or `..` are returned unchanged without touching the filesystem.
pub fn normalize_path(path: &Path) -> PathBuf {
    let has_parent = path.components().any(|c| matches!(c, Component::ParentDir));
    if has_parent {
        return std::fs::canonicalize(path).unwrap_or_else(|_| normalize_lexical(path));
    }
    if path.components().any(|c| matches!(c, Component::CurDir)) {
        return normalize_lexical(path);
    }
    path.to_path_buf()
}

/// Resolves `.` and `..` components lexically without touching the filesystem.
pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(comp),
            },
            _ => out.push(comp),
        }
    }
    out
}

/// Every folder from `root` down to `file`'s parent (inclusive), in root-to-leaf order.
/// Returns `None` when `file` is not inside `root` (after resolving `.` / `..`).
pub fn ancestors_within(root: &Path, file: &Path) -> Option<Vec<PathBuf>> {
    let root = normalize_lexical(root);
    let file = normalize_lexical(file);
    let rel = file.strip_prefix(&root).ok()?;
    let mut dirs = vec![root.clone()];
    let mut cur = root;
    if let Some(parent) = rel.parent() {
        for comp in parent.components() {
            cur.push(comp);
            dirs.push(cur.clone());
        }
    }
    Some(dirs)
}

/// Plans a sidebar reveal of `file` inside `root`: returns `(dirs_to_expand, scroll_row)`.
/// Expands every ancestor folder, symlinked ones included (they expand on click too), and
/// scrolls to the file's own row.
pub fn reveal_plan(root: &Path, file: &Path) -> Option<(Vec<PathBuf>, PathBuf)> {
    let file = normalize_lexical(file);
    let ancestors = ancestors_within(root, &file)?;
    Some((ancestors, file))
}

/// Folders first, then case-insensitive by name; at most `max` entries kept.
pub fn sort_and_cap(mut entries: Vec<Entry>, max: usize) -> Listing {
    entries.sort_by_cached_key(|e| (!e.kind.is_dir(), e.name.to_lowercase()));
    let more = entries.len().saturating_sub(max);
    entries.truncate(max);
    Listing { entries, more }
}

/// Reads one directory level (blocking). Unreadable entries are skipped.
pub fn read_listing(dir: &Path) -> Result<Listing, String> {
    read_listing_inner(dir, true)
}

fn read_listing_inner(dir: &Path, include_global: bool) -> Result<Listing, String> {
    let rd = std::fs::read_dir(dir).map_err(|e| {
        let s = e.to_string();
        s.split(" (os error").next().unwrap_or(&s).to_string()
    })?;
    let mut unreadable = 0;
    let entries: Vec<Entry> = rd
        .filter_map(|e| e.map_err(|_| unreadable += 1).ok())
        .map(|e| {
            // `DirEntry::file_type` does not follow symlinks.
            let kind = match e.file_type() {
                Ok(t) if t.is_symlink() => {
                    if std::fs::metadata(e.path()).is_ok_and(|m| m.is_dir()) {
                        Kind::SymlinkDir
                    } else {
                        Kind::SymlinkFile
                    }
                }
                Ok(t) if t.is_dir() => Kind::Dir,
                _ => Kind::File,
            };
            Entry {
                name: e.file_name().to_string_lossy().into_owned(),
                path: e.path(),
                kind,
                ignored: false,
            }
        })
        .collect();
    if unreadable > 0 {
        tracing::warn!(dir = %dir.display(), unreadable, "skipped unreadable directory entries");
    }
    let mut listing = sort_and_cap(entries, MAX_ENTRIES);
    mark_ignored(dir, &mut listing.entries, include_global);
    Ok(listing)
}

type FileStamp = (u64, SystemTime);
type GlobalIgnore = Option<(Instant, Arc<Gitignore>)>;
type IgnoreCache = HashMap<PathBuf, (FileStamp, Arc<Gitignore>)>;
const GLOBAL_IGNORE_TTL: Duration = Duration::from_secs(30);
const MAX_CACHED_IGNORES: usize = 256;

static GLOBAL_IGNORE: LazyLock<Mutex<GlobalIgnore>> = LazyLock::new(|| Mutex::new(None));
static IGNORE_CACHE: LazyLock<Mutex<IgnoreCache>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Global gitignore, cached for `GLOBAL_IGNORE_TTL` so 3 s tree polls do not re-read `~/.gitconfig`.
fn global_ignore() -> Arc<Gitignore> {
    let mut guard = GLOBAL_IGNORE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, cached)) = guard.as_ref() {
        if at.elapsed() < GLOBAL_IGNORE_TTL {
            return Arc::clone(cached);
        }
    }
    let built = Arc::new(Gitignore::global().0);
    *guard = Some((Instant::now(), Arc::clone(&built)));
    built
}

/// Compiles `file` anchored at `root`, reusing the cached matcher while `(len, mtime)` is unchanged.
/// Partial syntax errors on individual lines are ignored so valid rules in the same file still apply.
fn load_ignore_file(root: &Path, file: &Path) -> Option<Arc<Gitignore>> {
    let meta = std::fs::metadata(file).ok()?;
    if !meta.is_file() {
        return None;
    }
    let stamp = (meta.len(), meta.modified().ok()?);
    if let Some((s, cached)) = IGNORE_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(file)
    {
        if *s == stamp {
            return Some(Arc::clone(cached));
        }
    }
    let mut b = GitignoreBuilder::new(root);
    // `add` returns `Some` even on a single invalid glob while keeping every valid line.
    let _ = b.add(file);
    let built = Arc::new(b.build().ok()?);
    let mut cache = IGNORE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= MAX_CACHED_IGNORES {
        cache.clear();
    }
    cache.insert(file.to_path_buf(), (stamp, Arc::clone(&built)));
    Some(built)
}

/// The deepest rule that matches decides; a `!` rule un-ignores.
fn layers_ignore(layers: &[Arc<Gitignore>], path: &Path, is_dir: bool) -> bool {
    for layer in layers.iter().rev() {
        match layer.matched(path, is_dir) {
            ignore::Match::Ignore(_) => return true,
            ignore::Match::Whitelist(_) => return false,
            ignore::Match::None => {}
        }
    }
    false
}

/// How the repo's ignore rules apply inside `dir`, walking top-down so a child `.gitignore` never
/// applies to an ancestor folder or un-ignores an already-excluded directory.
enum DirIgnore {
    /// `dir` itself (or one of its ancestors) is ignored, so every entry inside it is ignored.
    Whole,
    Layers(Vec<Arc<Gitignore>>),
}

fn rules_for_dir(dir: &Path, include_global: bool) -> Option<DirIgnore> {
    let top = dir
        .ancestors()
        .find(|a| a.join(".git").exists())?
        .to_path_buf();
    let mut layers = Vec::new();
    if include_global {
        layers.push(global_ignore());
    }
    if let Some(ex) = load_ignore_file(&top, &top.join(".git/info/exclude")) {
        layers.push(ex);
    }
    if let Some(root_gi) = load_ignore_file(&top, &top.join(".gitignore")) {
        layers.push(root_gi);
    }
    let rel = dir.strip_prefix(&top).ok()?;
    let mut here = top;
    for comp in rel.components() {
        here.push(comp);
        if layers_ignore(&layers, &here, true) {
            return Some(DirIgnore::Whole);
        }
        if let Some(gi) = load_ignore_file(&here, &here.join(".gitignore")) {
            layers.push(gi);
        }
    }
    Some(DirIgnore::Layers(layers))
}

/// Sets `ignored` on the entries of `dir` that the repo's ignore rules exclude.
fn mark_ignored(dir: &Path, entries: &mut [Entry], include_global: bool) {
    match rules_for_dir(dir, include_global) {
        None => {}
        Some(DirIgnore::Whole) => {
            for e in entries {
                e.ignored = true;
            }
        }
        Some(DirIgnore::Layers(layers)) => {
            for e in entries {
                e.ignored = layers_ignore(&layers, &e.path, e.kind == Kind::Dir);
            }
        }
    }
}

pub fn click_action(e: &Entry) -> TreeAction {
    if e.kind.is_dir() {
        TreeAction::Toggle(e.path.clone())
    } else {
        TreeAction::Open(e.path.clone())
    }
}

/// "View in explorer": a folder shows itself; a file or symlink its parent.
pub fn reveal_action(e: &Entry) -> TreeAction {
    let dir = match e.kind {
        Kind::Dir => &e.path,
        Kind::File | Kind::SymlinkDir | Kind::SymlinkFile => e.path.parent().unwrap_or(&e.path),
    };
    TreeAction::Reveal(dir.to_path_buf())
}

/// Where Paste and New on an entry put files: a folder takes them, anything else its parent.
fn target_dir(e: &Entry) -> PathBuf {
    if e.kind.is_dir() {
        e.path.clone()
    } else {
        e.path.parent().unwrap_or(&e.path).to_path_buf()
    }
}

/// Draws the children of the expanded folder `dir` at `depth`, walking only expanded folders.
/// `dir` is the workspace root: the right-click menu copies paths relative to it. The row of
/// `selected`, the focused window's file, is highlighted with `theme::bg_row_selected()`.
/// Returns `true` when `tree.scroll_target()` was drawn and scrolled into view.
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut egui::Ui,
    tree: &FileTree,
    dir: &Path,
    depth: usize,
    changed: Option<&HashSet<PathBuf>>,
    selected: Option<&Path>,
    renaming: &mut Option<Renaming>,
    out: &mut Vec<TreeAction>,
) -> bool {
    let mut scrolled = false;
    show_in(
        ui,
        tree,
        dir,
        dir,
        depth,
        changed,
        selected,
        renaming,
        out,
        &mut scrolled,
    );
    scrolled
}

#[allow(clippy::too_many_arguments)]
fn show_in(
    ui: &mut egui::Ui,
    tree: &FileTree,
    root: &Path,
    dir: &Path,
    depth: usize,
    changed: Option<&HashSet<PathBuf>>,
    selected: Option<&Path>,
    renaming: &mut Option<Renaming>,
    out: &mut Vec<TreeAction>,
    scrolled: &mut bool,
) {
    match tree.nodes.get(dir) {
        None => {}
        Some(Node::Loading) => note(ui, depth, "…"),
        Some(Node::Failed(e)) => note(ui, depth, e),
        Some(Node::Loaded(l)) => {
            for e in &l.entries {
                let open = e.kind.is_dir() && tree.is_expanded(&e.path);
                let dirty = changed.is_some_and(|c| c.contains(&e.path));
                let highlighted = selected == Some(e.path.as_path());
                let scroll_to = tree.scroll_target() == Some(e.path.as_path());
                let edited = renaming
                    .as_ref()
                    .is_some_and(|r| r.path == e.path && r.root == root);
                if edited {
                    out.extend(rename_row(ui, depth, e, open, renaming));
                } else {
                    let (action, did_scroll) =
                        row(ui, root, depth, e, open, dirty, highlighted, scroll_to);
                    *scrolled |= did_scroll;
                    out.extend(action);
                }
                if open {
                    show_in(
                        ui,
                        tree,
                        root,
                        &e.path,
                        depth + 1,
                        changed,
                        selected,
                        renaming,
                        out,
                        scrolled,
                    );
                }
            }
            if l.more > 0 {
                note(ui, depth, &(crate::i18n::t().workspace.tree_more)(l.more));
            }
        }
    }
}

fn row_rect(ui: &mut egui::Ui, sense: Sense) -> (egui::Rect, egui::Response) {
    let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
    ui.allocate_exact_size(size, sense)
}

fn paint_text(ui: &egui::Ui, rect: egui::Rect, x: f32, text: &str, color: egui::Color32) {
    let font = TextStyle::Body.resolve(ui.style());
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping::truncate_at_width((rect.right() - x).max(0.0));
    let galley = ui.painter().layout_job(job);
    let pos = egui::pos2(x, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(pos, galley, color);
}

fn note(ui: &mut egui::Ui, depth: usize, text: &str) {
    let (rect, _) = row_rect(ui, Sense::hover());
    if ui.is_rect_visible(rect) {
        let x = rect.left() + INDENT * depth as f32 + CHEVRON_W;
        paint_text(ui, rect, x, text, theme::text_muted());
    }
}

/// One painted tree row: a chevron and folder icon when `dir` is `Some(open)`, else a file icon,
/// then `name` in `color`, and an optional right-aligned `badge`. The sidebar and the git
/// modal draw their trees through this, so both look alike.
#[allow(clippy::too_many_arguments)]
pub fn paint_row(
    ui: &mut egui::Ui,
    depth: usize,
    name: &str,
    dir: Option<bool>,
    color: egui::Color32,
    highlighted: bool,
    badge: Option<(&str, egui::Color32)>,
    scroll_to: bool,
    sense: Sense,
) -> egui::Response {
    let (rect, resp) = row_rect(ui, sense);
    if scroll_to {
        resp.scroll_to_me(Some(egui::Align::Center));
    }
    if ui.is_rect_visible(rect) {
        if highlighted {
            ui.painter()
                .rect_filled(rect, theme::BUTTON_RADIUS, theme::bg_row_selected());
        } else if resp.hovered() || resp.has_focus() {
            ui.painter()
                .rect_filled(rect, theme::BUTTON_RADIUS, theme::bg_hover());
        }
        let x = rect.left() + INDENT * depth as f32;
        let icon = match dir {
            Some(true) => icons::FOLDER_OPEN,
            Some(false) => icons::FOLDER,
            None => icons::for_file(name),
        };
        if let Some(open) = dir {
            let chevron = if open {
                icons::EXPANDED
            } else {
                icons::COLLAPSED
            };
            paint_text(ui, rect, x, chevron, theme::text_muted());
        }
        let mut text_rect = rect;
        if let Some((text, badge_color)) = badge {
            let font = TextStyle::Body.resolve(ui.style());
            let galley = ui
                .painter()
                .layout_no_wrap(text.to_owned(), font, badge_color);
            let pos = egui::pos2(
                rect.right() - galley.size().x - 6.0,
                rect.center().y - galley.size().y / 2.0,
            );
            text_rect.set_right(pos.x - 4.0);
            ui.painter().galley(pos, galley, badge_color);
        }
        paint_text(
            ui,
            text_rect,
            x + CHEVRON_W,
            &icons::with(icon, name),
            color,
        );
    }
    // The row is painted text, so name it for screen readers (and the e2e tests).
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TreeItem, true, name));
    resp
}

/// How many characters of `name` a rename selects: a file's extension is left out.
fn stem_chars(name: &str, is_dir: bool) -> usize {
    let stem = Path::new(name).file_stem().filter(|_| !is_dir);
    stem.map_or(name.chars().count(), |s| {
        s.to_string_lossy().chars().count()
    })
}

/// The row being renamed: its icon and a field with the name. Enter or a click elsewhere renames,
/// Esc cancels, and a blank or unchanged name does nothing.
fn rename_row(
    ui: &mut egui::Ui,
    depth: usize,
    e: &Entry,
    open: bool,
    renaming: &mut Option<Renaming>,
) -> Option<TreeAction> {
    let edit = renaming.as_mut()?;
    edit.drawn = true;
    let (rect, _) = row_rect(ui, Sense::hover());
    let x = rect.left() + INDENT * depth as f32;
    let icon = if e.kind.is_dir() {
        let (chevron, icon) = if open {
            (icons::EXPANDED, icons::FOLDER_OPEN)
        } else {
            (icons::COLLAPSED, icons::FOLDER)
        };
        paint_text(ui, rect, x, chevron, theme::text_muted());
        icon
    } else {
        icons::for_file(&e.name)
    };
    paint_text(ui, rect, x + CHEVRON_W, icon, theme::text());

    let id = egui::Id::unique(("tree_rename", &edit.root, &edit.path));
    if std::mem::take(&mut edit.focus) {
        let end = stem_chars(&edit.name, e.kind.is_dir());
        let mut state = egui::text_edit::TextEditState::default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(end),
            )));
        state.store(ui.ctx(), id);
        ui.memory_mut(|m| m.request_focus(id));
    }
    let field = egui::Rect::from_min_max(
        egui::pos2(x + CHEVRON_W + ICON_W, rect.top()),
        rect.right_bottom(),
    );
    let resp = ui.put(
        field,
        egui::TextEdit::singleline(&mut edit.name)
            .id(id)
            .margin(egui::Margin::symmetric(4, 0))
            .align(egui::Align2::LEFT_CENTER)
            .min_size(field.size())
            .desired_width(f32::INFINITY),
    );
    if resp.has_focus() {
        return None;
    }
    // Focus lost without `lost_focus`: the row was hidden meanwhile, so the edit is off.
    let confirmed = resp.lost_focus() && !ui.input(|i| i.key_pressed(egui::Key::Escape));
    let Renaming { path, name, .. } = renaming.take()?;
    (confirmed && !name.trim().is_empty() && name != e.name)
        .then_some(TreeAction::RenameTo { path, name })
}

/// One entry row and what the user asked of it. Rows scrolled out of view are allocated, not
/// painted. `dirty`: the entry (or a file inside it) has uncommitted changes.
#[allow(clippy::too_many_arguments)]
fn row(
    ui: &mut egui::Ui,
    root: &Path,
    depth: usize,
    e: &Entry,
    open: bool,
    dirty: bool,
    highlighted: bool,
    scroll_to: bool,
) -> (Option<TreeAction>, bool) {
    let t = &crate::i18n::t().workspace;
    let color = if dirty {
        theme::warn()
    } else if e.ignored {
        theme::text_ignored()
    } else {
        theme::text()
    };
    let dir = e.kind.is_dir().then_some(open);
    let resp = paint_row(
        ui,
        depth,
        &e.name,
        dir,
        color,
        highlighted,
        None,
        scroll_to,
        Sense::click_and_drag(),
    );
    let rename = || TreeAction::Rename {
        root: root.to_path_buf(),
        path: e.path.clone(),
    };
    let mut action = None;
    if resp.drag_started_by(egui::PointerButton::Primary) {
        action = Some(TreeAction::DragStart {
            path: e.path.clone(),
            name: e.name.clone(),
        });
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let resp = if resp.dragged() {
        resp
    } else {
        resp.on_hover_text(&e.name)
    };
    resp.context_menu(|ui| {
        if !e.kind.is_dir() {
            if ui
                .button(icons::with(
                    icons::EXTERNAL_LINK,
                    crate::i18n::t().windows.open_in_new_window,
                ))
                .clicked()
            {
                action = Some(TreeAction::OpenInNewWindow(e.path.clone()));
                ui.close();
            }
            ui.separator();
        }
        if ui
            .button(icons::with(icons::ATTACH, t.tree_attach))
            .clicked()
        {
            action = Some(TreeAction::Attach(e.path.clone()));
            ui.close();
        }
        ui.separator();
        if ui
            .button(icons::with(icons::FOLDER_OPEN, t.path_view_in_explorer))
            .clicked()
        {
            action = Some(reveal_action(e));
            ui.close();
        }
        if e.kind == Kind::Dir
            && ui
                .button(icons::with(icons::DIFF_REVIEW, t.tree_git_changes))
                .clicked()
        {
            action = Some(TreeAction::GitChanges(e.path.clone()));
            ui.close();
        }
        if e.kind == Kind::Dir
            && ui
                .button(icons::with(icons::TERMINAL, t.tree_open_terminal))
                .clicked()
        {
            action = Some(TreeAction::OpenTerminal(e.path.clone()));
            ui.close();
        }
        ui.separator();
        if ui
            .button(icons::with(icons::NEW_FILE, t.tree_new_file))
            .clicked()
        {
            action = Some(TreeAction::NewFile(target_dir(e)));
            ui.close();
        }
        if ui
            .button(icons::with(icons::ADD_DIR, t.tree_new_folder))
            .clicked()
        {
            action = Some(TreeAction::NewFolder(target_dir(e)));
            ui.close();
        }
        ui.separator();
        if ui.button(icons::with(icons::CUT, t.tree_cut)).clicked() {
            action = Some(TreeAction::Cut(e.path.clone()));
            ui.close();
        }
        if ui.button(icons::with(icons::COPY, t.tree_copy)).clicked() {
            action = Some(TreeAction::Copy(e.path.clone()));
            ui.close();
        }
        if ui.button(icons::with(icons::PASTE, t.tree_paste)).clicked() {
            action = Some(TreeAction::Paste(target_dir(e)));
            ui.close();
        }
        ui.separator();
        let (relative, full) = path_texts(root, &e.path);
        if ui
            .button(icons::with(icons::LINK, t.path_copy_relative))
            .clicked()
        {
            ui.ctx().copy_text(relative);
            ui.close();
        }
        if ui
            .button(icons::with(icons::LINK, t.path_copy_full))
            .clicked()
        {
            ui.ctx().copy_text(full);
            ui.close();
        }
        ui.separator();
        if ui
            .button(icons::with(icons::RENAME, t.tree_rename))
            .clicked()
        {
            action = Some(rename());
            ui.close();
        }
        if ui
            .button(icons::with(icons::TRASH, t.tree_delete))
            .clicked()
        {
            action = Some(TreeAction::Delete(e.path.clone()));
            ui.close();
        }
    });
    // As in Finder. egui also reports Enter on a focused row as a click, so this goes first.
    let mac = cfg!(target_os = "macos");
    let rename_key = resp.has_focus()
        && ui.input(|i| {
            i.key_pressed(egui::Key::F2)
                || (mac && i.modifiers.is_none() && i.key_pressed(egui::Key::Enter))
        });
    if rename_key || (mac && !e.kind.is_dir() && resp.double_clicked()) {
        action = Some(rename());
    } else if resp.clicked() {
        // The row keeps the keyboard, so the rename keys work on it.
        resp.request_focus();
        action = Some(click_action(e));
    }
    (action, scroll_to)
}

/// `(relative to root, full)` text of an entry's path.
fn path_texts(root: &Path, path: &Path) -> (String, String) {
    let relative = path.strip_prefix(root).unwrap_or(path);
    (relative.display().to_string(), path.display().to_string())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn entry(name: &str, kind: Kind) -> Entry {
        Entry {
            name: name.into(),
            path: PathBuf::from("/r").join(name),
            kind,
            ignored: false,
        }
    }

    fn names(l: &Listing) -> Vec<&str> {
        l.entries.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn listing_marks_entries_the_gitignore_excludes() {
        let dir = std::env::temp_dir().join(format!("xade-ignored-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::create_dir_all(dir.join("target/debug")).unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        // Includes a malformed glob (`[unclosed`): valid lines must still take effect.
        std::fs::write(
            dir.join(".gitignore"),
            "[unclosed\ntarget/\n*.log\n!keep.log\n",
        )
        .unwrap();
        // A child rule naming its own parent (`src/`) must never mark `src` itself as ignored.
        std::fs::write(dir.join("src/.gitignore"), "src/\ngen.rs\n").unwrap();
        // A negation inside an already-ignored folder cannot un-ignore it.
        std::fs::write(dir.join("target/.gitignore"), "!*\n!target/\n").unwrap();
        for f in ["a.log", "keep.log", "main.rs", "src/gen.rs", "src/lib.rs"] {
            std::fs::write(dir.join(f), "").unwrap();
        }
        // Hermetic: skip the host machine's global gitignore.
        let flags = |d: &Path| -> Vec<(String, bool)> {
            read_listing_inner(d, false)
                .unwrap()
                .entries
                .into_iter()
                .map(|e| (e.name, e.ignored))
                .collect()
        };
        let root = flags(&dir);
        let get = |l: &[(String, bool)], n: &str| l.iter().find(|(x, _)| x == n).unwrap().1;
        assert!(get(&root, "target") && get(&root, "a.log"));
        assert!(!get(&root, "keep.log") && !get(&root, "main.rs") && !get(&root, "src"));
        let src = flags(&dir.join("src"));
        assert!(get(&src, "gen.rs") && !get(&src, "lib.rs"));
        assert!(
            get(&flags(&dir.join("target")), "debug"),
            "inside an ignored folder, even with !* inside it"
        );
        let outside = std::env::temp_dir().join(format!("xade-noignore-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("a.log"), "").unwrap();
        assert!(!flags(&outside)[0].1, "no repo, no rules");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn a_rename_selects_the_name_without_its_extension() {
        for (name, is_dir, chars) in [
            ("a.txt", false, 1),
            ("a.tar.gz", false, 5),
            (".env", false, 4),
            ("Makefile", false, 8),
            ("año.md", false, 3),
            ("my.dir", true, 6),
        ] {
            assert_eq!(stem_chars(name, is_dir), chars, "{name}");
        }
    }

    #[test]
    fn a_rename_ends_when_its_row_is_gone() {
        let mut tree = FileTree::default();
        tree.start_rename("/r".into(), "/r/a.txt".into());
        let mut edit = tree.take_renaming();
        edit.as_mut().unwrap().drawn = true;
        tree.put_renaming(edit);
        assert!(tree.renaming.is_some(), "its row was drawn");
        let edit = tree.take_renaming();
        tree.put_renaming(edit);
        assert!(tree.renaming.is_none(), "its row was not");
    }

    #[test]
    fn copied_paths_are_relative_to_the_workspace_root_or_full() {
        let (rel, full) = path_texts(Path::new("/w/proj"), Path::new("/w/proj/src/a.rs"));
        assert_eq!(
            (rel.as_str(), full.as_str()),
            ("src/a.rs", "/w/proj/src/a.rs")
        );
        let (rel, _) = path_texts(Path::new("/w/proj"), Path::new("/elsewhere/b.rs"));
        assert_eq!(
            rel, "/elsewhere/b.rs",
            "outside the root there is nothing to cut"
        );
    }

    #[test]
    fn sorts_folders_first_then_case_insensitive_and_keeps_dotfiles() {
        let l = sort_and_cap(
            vec![
                entry("b.txt", Kind::File),
                entry(".env", Kind::File),
                entry("Zed", Kind::Dir),
                entry("A.md", Kind::File),
                entry(".git", Kind::Dir),
                entry("alpha", Kind::Dir),
                entry("link", Kind::SymlinkFile),
                entry("dirlink", Kind::SymlinkDir),
            ],
            MAX_ENTRIES,
        );
        assert_eq!(
            names(&l),
            [".git", "alpha", "dirlink", "Zed", ".env", "A.md", "b.txt", "link"]
        );
        assert_eq!(l.more, 0);
    }

    #[test]
    fn cap_keeps_the_first_entries_and_counts_the_rest() {
        let many: Vec<Entry> = (0..MAX_ENTRIES + 5)
            .map(|i| entry(&format!("f{i:05}"), Kind::File))
            .collect();
        let l = sort_and_cap(many, MAX_ENTRIES);
        assert_eq!((l.entries.len(), l.more), (MAX_ENTRIES, 5));
        assert_eq!(l.entries[0].name, "f00000");
    }

    #[cfg(unix)]
    #[test]
    fn read_listing_handles_nested_dotfile_symlink_and_unreadable_dir() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let root = std::env::temp_dir().join(format!("xade-tree-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("src/nested")).unwrap();
        std::fs::write(root.join("src/nested/deep.rs"), "").unwrap();
        std::fs::write(root.join(".hidden"), "").unwrap();
        std::fs::write(root.join("a.txt"), "").unwrap();
        symlink(root.join("src"), root.join("to_src")).unwrap();
        symlink(root.join("a.txt"), root.join("to_file")).unwrap();
        symlink(root.join("gone"), root.join("broken")).unwrap();
        let locked = root.join("locked");
        std::fs::create_dir(&locked).unwrap();

        let top = read_listing(&root).unwrap();
        assert_eq!(
            names(&top),
            ["locked", "src", "to_src", ".hidden", "a.txt", "broken", "to_file"]
        );
        let kind = |n: &str| top.entries.iter().find(|e| e.name == n).unwrap().kind;
        assert_eq!(kind("to_src"), Kind::SymlinkDir);
        assert_eq!(kind("to_file"), Kind::SymlinkFile);
        assert_eq!(kind("broken"), Kind::SymlinkFile);
        let through_link = read_listing(&root.join("to_src")).unwrap();
        assert_eq!(names(&through_link), ["nested"]);
        let nested = read_listing(&root.join("src")).unwrap();
        assert_eq!(names(&nested), ["nested"]);
        assert_eq!(
            names(&read_listing(&root.join("src/nested")).unwrap()),
            ["deep.rs"]
        );

        // Skipped when chmod does not take effect (running as root, odd filesystems).
        if std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).is_ok() {
            if let Err(e) = read_listing(&locked) {
                assert!(e.contains("Permission denied"), "{e}");
            }
            let _ = std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755));
        }
        assert!(read_listing(&root.join("missing")).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn toggle_collapses_with_descendants_and_late_results_are_dropped() {
        let mut t = FileTree::default();
        let (root, sub) = (PathBuf::from("/r"), PathBuf::from("/r/sub"));
        assert!(t.toggle(&root) && t.toggle(&sub));
        assert!(!t.toggle(&root));
        assert!(!t.is_expanded(&root) && !t.is_expanded(&sub));
        t.loaded(&root, Ok(Listing::default()));
        assert!(!t.is_expanded(&root));
    }

    #[test]
    fn clicks_toggle_folders_and_open_files() {
        assert_eq!(
            click_action(&entry("d", Kind::Dir)),
            TreeAction::Toggle(PathBuf::from("/r/d"))
        );
        assert_eq!(
            click_action(&entry("f.rs", Kind::File)),
            TreeAction::Open(PathBuf::from("/r/f.rs"))
        );
        assert_eq!(
            click_action(&entry("l", Kind::SymlinkDir)),
            TreeAction::Toggle(PathBuf::from("/r/l"))
        );
        assert_eq!(
            click_action(&entry("l.rs", Kind::SymlinkFile)),
            TreeAction::Open(PathBuf::from("/r/l.rs"))
        );
    }

    #[test]
    fn view_in_explorer_shows_a_folder_itself_and_a_file_or_link_by_its_parent() {
        let reveal = |kind| reveal_action(&entry("x", kind));
        assert_eq!(reveal(Kind::Dir), TreeAction::Reveal("/r/x".into()));
        assert_eq!(reveal(Kind::File), TreeAction::Reveal("/r".into()));
        assert_eq!(reveal(Kind::SymlinkFile), TreeAction::Reveal("/r".into()));
        assert_eq!(reveal(Kind::SymlinkDir), TreeAction::Reveal("/r".into()));
    }

    /// A real pointer click on the first row of an expanded tree yields its action.
    #[test]
    fn clicking_a_file_row_emits_open() {
        let mut tree = FileTree::default();
        let root = PathBuf::from("/r");
        tree.toggle(&root);
        let file = entry("a.txt", Kind::File);
        tree.loaded(
            &root,
            Ok(Listing {
                entries: vec![file.clone()],
                more: 0,
            }),
        );
        let ctx = egui::Context::default();
        let frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(300.0, 200.0),
                )),
                events,
                ..Default::default()
            };
            let mut out = Vec::new();
            let mut full = ctx.run_ui(input, |ui| {
                show(ui, &tree, &root, 0, None, None, &mut None, &mut out);
            });
            full.textures_delta.clear();
            out
        };
        let pos = egui::pos2(40.0, 8.0);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![]);
        frame(vec![egui::Event::PointerMoved(pos)]);
        frame(vec![button(true)]);
        let out = frame(vec![button(false)]);
        assert_eq!(out, vec![TreeAction::Open(file.path)]);
    }

    /// Moving past the drag threshold on a row starts a file drag, not an open.
    #[test]
    fn dragging_a_file_row_emits_drag_start() {
        let mut tree = FileTree::default();
        let root = PathBuf::from("/r");
        tree.toggle(&root);
        let file = entry("a.txt", Kind::File);
        tree.loaded(
            &root,
            Ok(Listing {
                entries: vec![file.clone()],
                more: 0,
            }),
        );
        let ctx = egui::Context::default();
        let frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(300.0, 200.0),
                )),
                events,
                ..Default::default()
            };
            let mut out = Vec::new();
            let mut full = ctx.run_ui(input, |ui| {
                show(ui, &tree, &root, 0, None, None, &mut None, &mut out);
            });
            full.textures_delta.clear();
            out
        };
        let pos = egui::pos2(40.0, 8.0);
        let button = |at, pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![]);
        frame(vec![egui::Event::PointerMoved(pos)]);
        frame(vec![button(pos, true)]);
        let mut out = Vec::new();
        for step in 1..=3 {
            let at = pos + egui::vec2(20.0 * step as f32, 0.0);
            out.extend(frame(vec![egui::Event::PointerMoved(at)]));
        }
        let end = pos + egui::vec2(60.0, 0.0);
        out.extend(frame(vec![button(end, false)]));
        assert_eq!(
            out,
            vec![TreeAction::DragStart {
                path: file.path,
                name: file.name,
            }]
        );
    }

    /// A plain click on a folder row still toggles it.
    #[test]
    fn clicking_a_folder_row_emits_toggle() {
        let mut tree = FileTree::default();
        let root = PathBuf::from("/r");
        tree.toggle(&root);
        let dir = entry("sub", Kind::Dir);
        tree.loaded(
            &root,
            Ok(Listing {
                entries: vec![dir.clone()],
                more: 0,
            }),
        );
        let ctx = egui::Context::default();
        let frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(300.0, 200.0),
                )),
                events,
                ..Default::default()
            };
            let mut out = Vec::new();
            let mut full = ctx.run_ui(input, |ui| {
                show(ui, &tree, &root, 0, None, None, &mut None, &mut out);
            });
            full.textures_delta.clear();
            out
        };
        let pos = egui::pos2(40.0, 8.0);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![]);
        frame(vec![egui::Event::PointerMoved(pos)]);
        frame(vec![button(true)]);
        let out = frame(vec![button(false)]);
        assert_eq!(out, vec![TreeAction::Toggle(dir.path)]);
    }

    #[test]
    fn ancestors_within_walks_root_to_parent_and_rejects_outside() {
        let root = Path::new("/w/proj");
        assert_eq!(
            ancestors_within(root, Path::new("/w/proj/a/b/c.rs")),
            Some(vec![
                PathBuf::from("/w/proj"),
                PathBuf::from("/w/proj/a"),
                PathBuf::from("/w/proj/a/b"),
            ])
        );
        assert_eq!(
            ancestors_within(root, Path::new("/w/proj/README.md")),
            Some(vec![PathBuf::from("/w/proj")])
        );
        // Lexical `..` normalization: escaping root is rejected; staying inside resolves cleanly.
        assert_eq!(
            ancestors_within(root, Path::new("/w/proj/../other/c.rs")),
            None
        );
        assert_eq!(
            ancestors_within(root, Path::new("/w/proj/sub/../c.rs")),
            Some(vec![PathBuf::from("/w/proj")])
        );
        assert_eq!(ancestors_within(root, Path::new("/elsewhere/c.rs")), None);
    }

    #[cfg(unix)]
    #[test]
    fn reveal_plan_expands_through_symlinked_ancestor() {
        let root = std::env::temp_dir().join(format!("xade-reveal-sym-{}", uuid::Uuid::new_v4()));
        let target_dir = root.join("real/deep");
        std::fs::create_dir_all(&target_dir).unwrap();
        std::fs::write(target_dir.join("a.rs"), "").unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(root.join("real"), &link).unwrap();

        let (expand, row) = reveal_plan(&root, &link.join("deep/a.rs")).unwrap();
        assert_eq!(expand, vec![root.clone(), link.clone(), link.join("deep")]);
        assert_eq!(row, link.join("deep/a.rs"));

        // `..` after a symlink resolves through the symlink target via canonicalize.
        let sibling = root.join("real/sibling.rs");
        std::fs::write(&sibling, "").unwrap();
        assert_eq!(
            normalize_path(&link.join("deep/../sibling.rs")),
            std::fs::canonicalize(&sibling).unwrap()
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn expand_reveal_and_collapse_all_manage_nodes_and_targets() {
        let mut t = FileTree::default();
        let root = PathBuf::from("/r");
        let sub = root.join("sub");
        let file = sub.join("a.rs");
        assert!(t.expand(&root));
        assert!(!t.expand(&root), "expand must not collapse an open folder");
        assert!(t.expand(&sub));
        assert!(t.has_expanded());

        t.set_scroll_target(file.clone());
        assert_eq!(t.scroll_target(), Some(file.as_path()));

        // Missing file in parent listing clears pending scroll.
        t.loaded(&sub, Ok(Listing::default()));
        assert_eq!(t.scroll_target(), None);

        // Collapse clears everything.
        t.set_scroll_target(file.clone());
        t.collapse_all();
        assert!(!t.has_expanded());
        assert_eq!(t.scroll_target(), None);
    }

    #[test]
    fn opened_file_row_is_highlighted_distinctly_from_hover_in_both_themes() {
        let mut tree = FileTree::default();
        let root = PathBuf::from("/r");
        tree.toggle(&root);
        let open_file = entry("open.rs", Kind::File);
        let other_file = entry("other.rs", Kind::File);
        tree.loaded(
            &root,
            Ok(Listing {
                entries: vec![open_file.clone(), other_file],
                more: 0,
            }),
        );
        for mode in theme::Mode::ALL {
            let palette = theme::Palette::preset(mode);
            assert_ne!(
                palette.bg_row_selected, palette.bg_hover,
                "opened highlight must differ from hover in {mode:?}"
            );
            assert_ne!(
                palette.bg_row_selected, palette.bg_sidebar,
                "opened highlight must differ from sidebar fill in {mode:?}"
            );
        }
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(300.0, 200.0),
            )),
            ..Default::default()
        };
        let mut out = Vec::new();
        let full = ctx.run_ui(input, |ui| {
            let selected = Some(open_file.path.as_path());
            show(ui, &tree, &root, 0, None, selected, &mut None, &mut out);
        });
        fn has_fill(s: &egui::Shape, color: egui::Color32) -> bool {
            match s {
                egui::Shape::Rect(r) => r.fill == color,
                egui::Shape::Vec(v) => v.iter().any(|c| has_fill(c, color)),
                _ => false,
            }
        }
        assert!(
            full.shapes
                .iter()
                .any(|c| has_fill(&c.shape, theme::bg_row_selected())),
            "opened file row fill missing"
        );
        full.drop_without_applying_deltas();
    }
}
