//! Editor windows: one text file per window, tiled in the workspace grid beside the sessions.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant, SystemTime};

use egui::{RichText, TextStyle};
use egui_commonmark::CommonMarkCache;
use egui_extras::syntax_highlighting::SyntectSettings;

mod highlight;
use highlight::{syntax_token, HighlightKey, TextGalley};
pub use highlight::{HighlightJob, Highlighted, Loaded};

use crate::chat::rich::markdown::preview_virtual;
use crate::chat::rich::tool_card::language_from_path;
use crate::settings::keymap::{self, Action};
use crate::settings::theme;
use crate::ui::controls;
use crate::ui::scroll_list::VirtualHeights;
use crate::windows::header;
use crate::windows::session::ViewOut;

mod conflict;
mod disk;
pub mod marks;
#[cfg(test)]
mod tests;
mod view;

pub use conflict::Choice as ConflictChoice;
pub use disk::*;
pub use view::*;

/// Larger text files are refused.
pub const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;
/// Larger image files are refused.
pub const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
/// How often open files are compared with their mtime on disk.
pub const DISK_POLL: Duration = Duration::from_secs(2);
const IMAGE_EXTS: [&str; 7] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "ico"];

/// Whether `path` has a raster image extension supported by the file window.
pub fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| IMAGE_EXTS.iter().any(|ext| ext.eq_ignore_ascii_case(e)))
}

/// Content read off the UI thread when opening a file.
pub enum FileContent {
    Text(String),
    Image(egui::ColorImage),
}

/// Picture state when a file window displays an image instead of text.
pub struct ImageState {
    /// Decoded pixels waiting for GPU upload on the next frame; cleared right after upload.
    pending: Option<egui::ColorImage>,
    texture: Option<egui::TextureHandle>,
    /// Pixel dimensions `[width, height]`.
    pub size: [usize; 2],
    /// `false` fits to the window; `true` shows 1:1 pixels inside a scroll area.
    pub actual_size: bool,
    /// A disk check that may decode this image is in flight.
    pub reloading: bool,
}

impl ImageState {
    fn new(pixels: egui::ColorImage) -> Self {
        let size = pixels.resolution();
        ImageState {
            pending: Some(pixels),
            texture: None,
            size,
            actual_size: false,
            reloading: false,
        }
    }
}

/// The theme egui picks on a light background; replaced with Xade Code's, which reads better there.
const EGUI_LIGHT_THEME: &str = "Solarized (light)";

/// bat's syntax set (two-face): far more languages than syntect's defaults. One static, since
/// egui memoizes highlighting by the settings' address.
pub static SYNTAX: LazyLock<SyntectSettings> = LazyLock::new(|| {
    let mut settings = SyntectSettings {
        ps: two_face::syntax::extra_newlines(),
        ts: two_face::re_exports::syntect::highlighting::ThemeSet::load_defaults(),
    };
    if let Some(theme) =
        crate::chat::rich::markdown::load_code_theme(crate::settings::theme::Mode::Light)
    {
        settings.ts.themes.insert(EGUI_LIGHT_THEME.into(), theme);
    }
    settings
});

/// Loads `SYNTAX` on a background worker once per process so the first opened editor or diff
/// modal never stalls a frame.
pub fn warm_syntax(rt: &tokio::runtime::Handle) {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        rt.spawn_blocking(|| {
            LazyLock::force(&SYNTAX);
        });
    });
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct EditorId(pub u32);

/// Persistent egui id for an editor window's multiline `TextEdit`.
pub(crate) fn editor_text_id(id: EditorId) -> egui::Id {
    egui::Id::unique(("editor_text", id))
}

fn range_of(start: usize, end: usize) -> egui::text::CCursorRange {
    egui::text::CCursorRange::two(
        egui::text::CCursor::new(start),
        egui::text::CCursor::new(end),
    )
}

/// Maps a char cursor through formatting: it stays on the same line (clamped to the formatted
/// line count) and within the line keeps its place beside unchanged text or in the changed run.
fn format_caret(old: &str, new: &str, cursor: usize) -> usize {
    let (line, col) = cursor_line_col(old, cursor.min(old.chars().count()));
    let old_lines: Vec<&str> = old.split('\n').collect();
    let new_lines: Vec<&str> = new.split('\n').collect();
    let new_line = line.min(new_lines.len().saturating_sub(1));
    let old_line = old_lines.get(line).copied().unwrap_or("");
    let new_line_text = new_lines.get(new_line).copied().unwrap_or("");
    let new_col = map_line_col(old_line, new_line_text, col);
    let start: usize = new_lines
        .iter()
        .take(new_line)
        .map(|l| l.chars().count() + 1)
        .sum();
    start + new_col
}

fn cursor_line_col(text: &str, cursor: usize) -> (usize, usize) {
    let mut line = 0;
    let mut col = 0;
    for c in text.chars().take(cursor) {
        if c == '\n' {
            line += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    (line, col)
}

fn map_line_col(old: &str, new: &str, col: usize) -> usize {
    let old: Vec<char> = old.chars().collect();
    let new: Vec<char> = new.chars().collect();
    let col = col.min(old.len());
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    if col <= prefix {
        return col.min(new.len());
    }
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(|(a, b)| a == b)
        .count()
        .min(old.len() - prefix)
        .min(new.len() - prefix);
    if col >= old.len() - suffix {
        return new.len() - (old.len() - col);
    }
    let changed = new.len() - suffix - prefix;
    prefix + (col - prefix).min(changed)
}

pub struct EditorVm {
    pub id: EditorId,
    pub path: Option<PathBuf>,
    /// A name for an in-memory scratch window (such as a check's `script.sh`) while `path` is
    /// `None`.
    pub scratch_name: Option<String>,
    /// The N of "Untitled-N.md" while there is no path.
    pub untitled: u32,
    pub text: String,
    pub dirty: bool,
    /// Bumped on every edit; a save clears `dirty` only if it saw the latest one.
    pub revision: u64,
    /// A save is in flight.
    pub busy: bool,
    pub close_after_save: bool,
    pub preview: bool,
    /// The file is still being read: nothing to show, edit or save yet.
    pub loading: bool,
    /// The frame a switch between preview and source was asked in, until it is made.
    switching: Option<u64>,
    /// A 1-based line to scroll the source to as soon as it is laid out, asked for by a link; the
    /// view takes it once, so later frames never fight the user's own scrolling.
    pub pending_line: Option<usize>,
    pub disk_mtime: Option<SystemTime>,
    /// The file changed on disk while this editor had unsaved edits.
    pub disk_changed: bool,
    /// 1-based inclusive lines of the last non-empty selection; kept while focus is elsewhere.
    pub selection: Option<(usize, usize)>,
    /// Present when this window displays an image rather than text.
    pub image: Option<ImageState>,
    /// The line numbers, rebuilt only when the line count changes.
    gutter: Gutter,
    /// Cached syntax-highlighted text galley, reused in O(1) when unchanged.
    text_galley: TextGalley,
    /// The text edit's cursor last frame, so the selection is worked out only when it moves.
    last_cursor: Option<egui::text::CCursorRange>,
    /// Heights of top-level blocks in Markdown Preview, so only visible blocks are drawn.
    preview_heights: VirtualHeights,
    /// Lines changed since the last commit, for the gutter.
    pub marks: marks::ChangeMarks,
    /// Git conflict blocks in the text, parsed again only after an edit.
    conflicts: conflict::Conflicts,
}

/// Line numbers of a text, and their laid-out galley.
/// egui drops every layout when it rebuilds the font atlas (a theme switch, other fonts, a full
/// atlas), and a galley kept across that draws the wrong glyphs. egui hands back this same
/// one-letter galley exactly as long as the atlas lasts, so a kept galley is stored with it.
/// The app asks for it in every frame, so it also outlasts frames that draw no editor.
pub(crate) fn atlas_stamp(ui: &egui::Ui) -> Arc<egui::Galley> {
    let font = egui::FontId::monospace(10.0);
    ui.fonts_mut(|f| f.layout_no_wrap("x".to_owned(), font, egui::Color32::WHITE))
}

#[derive(Default)]
struct Gutter {
    /// `(revision, text length)` the line count was taken at.
    key: Option<(u64, usize)>,
    lines: usize,
    numbers: String,
    galley_key: Option<(usize, u32, egui::Color32, u32)>,
    galley: Option<Arc<egui::Galley>>,
    /// The `atlas_stamp` `galley` was laid out under.
    atlas: Option<Arc<egui::Galley>>,
    /// With word wrap: the text galley the numbers follow, their color, and their galley.
    wrapped: Option<(Arc<egui::Galley>, egui::Color32, Arc<egui::Galley>)>,
    /// With word wrap: the row each line of that text galley starts on, then its row count.
    line_rows: Vec<usize>,
}

impl Gutter {
    /// Counts the lines in `text` at `revision` (only after an edit or reload) and returns the
    /// width of the widest line number.
    fn line_count(&mut self, text: &str, revision: u64) -> usize {
        let key = (revision, text.len());
        if self.key != Some(key) {
            self.key = Some(key);
            let lines = text.split('\n').count();
            if lines != self.lines {
                self.lines = lines;
                self.numbers.clear();
            }
        }
        self.lines
    }

    /// The numbers for `text` at `revision`: the lines are counted only after an edit (or a
    /// reload, which changes the length), and the numbers rebuilt only when that count changed.
    fn numbers(&mut self, text: &str, revision: u64) -> &str {
        let lines = self.line_count(text, revision);
        if self.numbers.is_empty() {
            let digits = lines.to_string().len().max(2);
            self.numbers = (1..=lines)
                .map(|n| format!("{n:>digits$}"))
                .collect::<Vec<_>>()
                .join("\n");
        }
        &self.numbers
    }

    /// Width of the widest line number in `font`, without laying out the full gutter.
    fn width(&mut self, ui: &egui::Ui, text: &str, revision: u64, font: &egui::FontId) -> f32 {
        let digits = self.line_count(text, revision).to_string().len().max(2);
        let sample = "8".repeat(digits);
        ui.fonts_mut(|f| {
            f.layout_no_wrap(sample, font.clone(), egui::Color32::TRANSPARENT)
                .size()
                .x
        })
    }

    /// The numbers beside a wrapped text: each on the first row of its line, in step with
    /// `rows`. Rebuilt only when that galley is laid out again.
    fn wrapped_galley(
        &mut self,
        ui: &egui::Ui,
        rows: &Arc<egui::Galley>,
        font: egui::FontId,
        color: egui::Color32,
    ) -> Arc<egui::Galley> {
        if let Some((of, in_color, galley)) = &self.wrapped {
            if Arc::ptr_eq(of, rows) && *in_color == color {
                return Arc::clone(galley);
            }
        }
        let lines = rows.rows.iter().filter(|r| r.ends_with_newline).count()
            + usize::from(!rows.rows.is_empty());
        let digits = lines.to_string().len().max(2);
        let mut numbers = String::new();
        let (mut line, mut starts) = (0, true);
        self.line_rows.clear();
        for (i, row) in rows.rows.iter().enumerate() {
            if i > 0 {
                numbers.push('\n');
            }
            if starts {
                line += 1;
                numbers.push_str(&format!("{line:>digits$}"));
                self.line_rows.push(i);
            }
            starts = row.ends_with_newline;
        }
        self.line_rows.push(rows.rows.len());
        let job = egui::text::LayoutJob::simple(numbers, font, color, f32::INFINITY);
        let galley = ui.fonts_mut(|f| f.layout_job(job));
        self.wrapped = Some((Arc::clone(rows), color, Arc::clone(&galley)));
        galley
    }

    fn galley(
        &mut self,
        ui: &egui::Ui,
        text: &str,
        revision: u64,
        font: egui::FontId,
        color: egui::Color32,
    ) -> Arc<egui::Galley> {
        self.numbers(text, revision);
        let gkey = (
            self.lines,
            font.size.to_bits(),
            color,
            ui.ctx().pixels_per_point().to_bits(),
        );
        let atlas = atlas_stamp(ui);
        let same_atlas = self.atlas.as_ref().is_some_and(|a| Arc::ptr_eq(a, &atlas));
        if same_atlas && self.galley_key == Some(gkey) {
            if let Some(g) = &self.galley {
                return Arc::clone(g);
            }
        }
        let job = egui::text::LayoutJob::simple(self.numbers.clone(), font, color, f32::INFINITY);
        let g = ui.fonts_mut(|f| f.layout_job(job));
        self.galley_key = Some(gkey);
        self.galley = Some(Arc::clone(&g));
        self.atlas = Some(atlas);
        g
    }
}

impl EditorVm {
    pub fn title(&self) -> String {
        match &self.path {
            Some(p) => p
                .file_name()
                .map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into()),
            None => self
                .scratch_name
                .clone()
                .unwrap_or_else(|| format!("Untitled-{}.md", self.untitled)),
        }
    }

    fn language(&self) -> &'static str {
        if let Some(path) = self.path.as_deref() {
            language_from_path(&path.to_string_lossy())
        } else if let Some(name) = self.scratch_name.as_deref() {
            language_from_path(name)
        } else {
            "md"
        }
    }

    fn syntax_path(&self) -> Option<&Path> {
        self.path
            .as_deref()
            .or_else(|| self.scratch_name.as_deref().map(Path::new))
    }

    fn is_markdown(&self) -> bool {
        self.language() == "md"
    }

    /// Whether the file is open in editable text mode (not loading, image, or Markdown Preview).
    pub fn is_editable(&self) -> bool {
        !self.loading && !self.is_image() && !(self.preview && self.is_markdown())
    }

    /// Removes the last selected range from the text, marks the file dirty, collapses the text
    /// edit's cursor to the cut point, and returns the removed text.
    pub fn cut_selection(&mut self, ctx: &egui::Context) -> Option<String> {
        if !self.is_editable() {
            return None;
        }
        let range = self.last_cursor?.as_sorted_char_range();
        let (start, end) = (range.start.0, range.end.0);
        if start >= end {
            return None;
        }
        let byte_at = |char_idx: usize| {
            self.text
                .char_indices()
                .nth(char_idx)
                .map_or(self.text.len(), |(b, _)| b)
        };
        let (lo, hi) = (byte_at(start), byte_at(end));
        if lo >= hi {
            return None;
        }
        let removed = self.text[lo..hi].to_string();
        self.splice(ctx, range_of(start, end), lo..hi, "", start);
        Some(removed)
    }

    /// Inserts `text` at the last cursor (replacing any selection), records an undo entry, marks
    /// the file dirty, and moves the caret after the pasted text.
    pub fn paste_text(&mut self, ctx: &egui::Context, text: &str) -> bool {
        if !self.is_editable() || text.is_empty() {
            return false;
        }
        let clean = text.replace("\r\n", "\n").replace('\r', "\n");
        let total_chars = self.text.chars().count();
        let (start, end) = self.last_cursor.map_or((total_chars, total_chars), |r| {
            let r = r.as_sorted_char_range();
            (r.start.0.min(total_chars), r.end.0.min(total_chars))
        });
        let byte_at = |char_idx: usize| {
            self.text
                .char_indices()
                .nth(char_idx)
                .map_or(self.text.len(), |(b, _)| b)
        };
        let (lo, hi) = (byte_at(start), byte_at(end));
        let caret = start + clean.chars().count();
        self.splice(ctx, range_of(start, end), lo..hi, &clean, caret);
        true
    }

    /// Formats the Markdown buffer with the same formatter as `xade fmt` as one undo step,
    /// keeping the cursor near the same line and column, and never saving the file. Returns
    /// whether the text changed; text already formatted is left untouched and clean.
    pub fn format_markdown(&mut self, ctx: &egui::Context) -> Result<bool, xade_tools::ToolsError> {
        if !self.is_editable() || !self.is_markdown() {
            return Ok(false);
        }
        let formatted = xade_tools::format_markdown(&self.text)?;
        if formatted == self.text {
            return Ok(false);
        }
        self.apply_formatted(ctx, &formatted);
        ctx.memory_mut(|m| m.request_focus(editor_text_id(self.id)));
        Ok(true)
    }

    /// Swaps the text for its `formatted` version as one undo step, keeping the cursor on its
    /// line. Does not take the focus: a save can end while another window has it.
    pub fn apply_formatted(&mut self, ctx: &egui::Context, formatted: &str) {
        let before = self.last_cursor.unwrap_or_else(|| range_of(0, 0));
        let caret = format_caret(&self.text, formatted, before.primary.index.into());
        self.replace(ctx, before, 0..self.text.len(), formatted, caret);
    }

    /// Replaces the conflict block that starts at char `start` with the side `choice` keeps, as
    /// one undo step, and puts the caret where the block was. Never saves or stages anything.
    pub fn resolve_conflict(
        &mut self,
        ctx: &egui::Context,
        start: usize,
        choice: ConflictChoice,
    ) -> bool {
        if !self.is_editable() {
            return false;
        }
        let Some(found) = self
            .conflicts
            .of(&self.text, self.revision)
            .iter()
            .find(|c| c.start == start)
        else {
            return false;
        };
        let bytes = found.block.range.clone();
        let with = conflict::replacement(&self.text, &found.block, choice);
        self.splice(ctx, range_of(start, start), bytes, &with, start);
        true
    }

    /// The conflict blocks of the text as it is now, when it is shown as editable text.
    fn conflict_count(&mut self) -> usize {
        if !self.is_editable() {
            return 0;
        }
        self.conflicts.of(&self.text, self.revision).len()
    }

    /// Replaces the `bytes` of the text with `with` as an edit of the text box: the text as it
    /// was, with the `before` cursor, is saved for Ctrl+Z (the text box only records edits it
    /// makes itself); then the file is dirty and the caret sits at char `caret`.
    fn splice(
        &mut self,
        ctx: &egui::Context,
        before: egui::text::CCursorRange,
        bytes: std::ops::Range<usize>,
        with: &str,
        caret: usize,
    ) {
        self.replace(ctx, before, bytes, with, caret);
        ctx.memory_mut(|m| m.request_focus(editor_text_id(self.id)));
    }

    /// `splice` without taking the focus.
    fn replace(
        &mut self,
        ctx: &egui::Context,
        before: egui::text::CCursorRange,
        bytes: std::ops::Range<usize>,
        with: &str,
        caret: usize,
    ) {
        let edit_id = editor_text_id(self.id);
        let mut state = egui::TextEdit::load_state(ctx, edit_id).unwrap_or_default();
        let mut undoer = state.undoer();
        undoer.add_undo(&(before, self.text.clone()));
        state.set_undoer(undoer);
        self.text.replace_range(bytes, with);
        self.dirty = true;
        self.revision += 1;
        self.text_galley.set_revision(self.revision);
        self.selection = None;
        let caret = egui::text::CCursorRange::one(egui::text::CCursor::new(caret));
        self.last_cursor = Some(caret);
        state.cursor.set_char_range(Some(caret));
        state.store(ctx, edit_id);
    }

    /// Fills a loading editor with what was read.
    pub fn finish_loading(&mut self, loaded: Loaded) {
        self.loading = false;
        self.disk_mtime = loaded.mtime;
        self.revision += 1;
        match loaded.content {
            FileContent::Text(text) => self.text = text,
            FileContent::Image(pixels) => {
                // No lines to go to in a picture.
                self.pending_line = None;
                self.set_image(pixels);
            }
        }
        if let Some(mut highlighted) = loaded.highlighted {
            highlighted.set_revision(self.revision);
            self.text_galley.replace(highlighted);
        }
    }

    /// Takes the highlighting a `HighlightJob` of this editor computed.
    pub fn highlighted(&mut self, done: Highlighted) {
        self.text_galley.receive(done);
    }

    /// Whether the source can be drawn in this frame. A large text that must be highlighted from
    /// scratch (first draw without `Loaded`, another theme or font size, another language) first
    /// waits for `job`, set here once.
    fn highlight_ready(&mut self, style: &egui::Style, job: &mut Option<HighlightJob>) -> bool {
        let language = syntax_token(self.syntax_path());
        self.text_galley
            .ensure_ready(self.id, &self.text, self.revision, language, style, job)
    }

    /// Schedules an off-thread continuation if an incremental edit left tail lines unpropagated.
    fn poll_highlight_continuation(&mut self, style: &egui::Style, job: &mut Option<HighlightJob>) {
        self.text_galley.poll_continuation(self.id, style, job);
    }

    /// Replaces the text with the file's current content.
    pub fn reload(&mut self) -> Result<(), String> {
        let path = self
            .path
            .clone()
            .ok_or(crate::i18n::t().workspace.editor_no_file_to_reload)?;
        self.apply_disk_text(read_file(&path)?, mtime(&path));
        Ok(())
    }

    /// Takes `text` read from disk as the content; `mtime` is the file's modified time.
    pub fn apply_disk_text(&mut self, text: String, mtime: Option<SystemTime>) {
        self.text = text;
        self.dirty = false;
        self.revision += 1;
        self.disk_changed = false;
        self.disk_mtime = mtime;
    }

    pub fn is_image(&self) -> bool {
        self.image.is_some()
    }

    /// Asks the view to scroll to the 1-based `line` (`None` asks nothing). Lines exist in the
    /// source, so a Markdown file shown as a preview, or about to be, goes back to source first.
    pub fn go_to_line(&mut self, line: Option<usize>) {
        let Some(line) = line.filter(|_| !self.is_image()) else {
            return;
        };
        self.pending_line = Some(line);
        self.preview = false;
        self.switching = None;
    }

    /// Replaces the displayed image after an off-thread reload, keeping the zoom choice. The
    /// caller records the file's mtime.
    pub fn set_image(&mut self, pixels: egui::ColorImage) {
        let size = pixels.resolution();
        if let Some(img) = self.image.as_mut() {
            img.size = size;
            img.pending = Some(pixels);
            img.reloading = false;
        } else {
            self.image = Some(ImageState::new(pixels));
        }
        self.revision += 1;
        self.disk_changed = false;
    }
}

/// All editors plus the state around them.
#[derive(Default)]
pub struct Editors {
    pub map: HashMap<EditorId, EditorVm>,
    next_id: u32,
    next_untitled: u32,
    /// The editor the "Save changes?" modal is about.
    pub pending_close: Option<EditorId>,
    pub checked: Option<Instant>,
    /// A disk check is running off the UI thread.
    pub checking: bool,
    /// The editor window focused most recently; sessions are told about its file.
    pub last_focused: Option<EditorId>,
}

impl Editors {
    /// A window for `path` shown while the file is read; `finish_loading` fills it.
    pub fn create_loading(&mut self, path: PathBuf) -> EditorId {
        let id = self.create(Some(path), String::new());
        if let Some(vm) = self.map.get_mut(&id) {
            vm.loading = true;
        }
        id
    }

    /// The window still waiting for `path` to be read.
    pub fn find_loading(&self, path: &Path) -> Option<EditorId> {
        self.find_path(path)
            .filter(|id| self.map.get(id).is_some_and(|vm| vm.loading))
    }

    pub fn create(&mut self, path: Option<PathBuf>, text: String) -> EditorId {
        self.next_id += 1;
        let id = EditorId(self.next_id);
        let untitled = if path.is_none() {
            self.next_untitled += 1;
            self.next_untitled
        } else {
            0
        };
        let disk_mtime = path.as_deref().and_then(mtime);
        self.map.insert(
            id,
            EditorVm {
                id,
                path,
                scratch_name: None,
                untitled,
                text,
                dirty: false,
                revision: 0,
                busy: false,
                close_after_save: false,
                preview: false,
                loading: false,
                switching: None,
                pending_line: None,
                disk_mtime,
                disk_changed: false,
                selection: None,
                image: None,
                gutter: Gutter::default(),
                text_galley: TextGalley::default(),
                last_cursor: None,
                preview_heights: VirtualHeights::default(),
                marks: marks::ChangeMarks::default(),
                conflicts: conflict::Conflicts::default(),
            },
        );
        id
    }

    pub fn create_image(&mut self, path: PathBuf, pixels: egui::ColorImage) -> EditorId {
        self.next_id += 1;
        let id = EditorId(self.next_id);
        let disk_mtime = mtime(&path);
        self.map.insert(
            id,
            EditorVm {
                id,
                path: Some(path),
                scratch_name: None,
                untitled: 0,
                text: String::new(),
                dirty: false,
                revision: 0,
                busy: false,
                close_after_save: false,
                preview: false,
                loading: false,
                switching: None,
                pending_line: None,
                disk_mtime,
                disk_changed: false,
                selection: None,
                image: Some(ImageState::new(pixels)),
                gutter: Gutter::default(),
                text_galley: TextGalley::default(),
                last_cursor: None,
                preview_heights: VirtualHeights::default(),
                marks: marks::ChangeMarks::default(),
                conflicts: conflict::Conflicts::default(),
            },
        );
        id
    }

    /// An in-memory editor window named `name`, with no file on disk.
    pub fn create_scratch(&mut self, name: String, text: String) -> EditorId {
        self.next_id += 1;
        let id = EditorId(self.next_id);
        self.map.insert(
            id,
            EditorVm {
                id,
                path: None,
                scratch_name: Some(name),
                untitled: 0,
                text,
                dirty: false,
                revision: 0,
                busy: false,
                close_after_save: false,
                preview: false,
                loading: false,
                switching: None,
                pending_line: None,
                disk_mtime: None,
                disk_changed: false,
                selection: None,
                image: None,
                gutter: Gutter::default(),
                text_galley: TextGalley::default(),
                last_cursor: None,
                preview_heights: VirtualHeights::default(),
                marks: marks::ChangeMarks::default(),
                conflicts: conflict::Conflicts::default(),
            },
        );
        id
    }

    /// The open in-memory window named `name` holding exactly `text`.
    pub fn find_scratch(&self, name: &str, text: &str) -> Option<EditorId> {
        self.map
            .values()
            .find(|e| e.path.is_none() && e.scratch_name.as_deref() == Some(name) && e.text == text)
            .map(|e| e.id)
    }

    /// The context tag for the most recently focused editor that has a file; `None` when that
    /// editor was closed or never saved.
    pub fn ide_context(&self) -> Option<String> {
        let vm = self.map.get(&self.last_focused?)?;
        Some(ide_context(vm.path.as_deref()?, vm.selection))
    }

    pub fn find_path(&self, path: &Path) -> Option<EditorId> {
        self.map
            .values()
            .find(|e| e.path.as_deref() == Some(path))
            .map(|e| e.id)
    }
}
