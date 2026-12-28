//! The one markdown helper every message text goes through.

use std::borrow::Cow;
use std::fmt::Debug;
use std::hash::Hash;
use std::sync::{Arc, LazyLock};

use egui::text::LayoutJob;
use egui::Color32;
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use two_face::re_exports::syntect::easy::HighlightLines;
use two_face::re_exports::syntect::highlighting::{Theme, ThemeSet};
use two_face::re_exports::syntect::util::LinesWithEndings;

use crate::settings::theme::Mode;
use crate::ui::scroll_list::{self, RowSpec, VirtualHeights};
use crate::workspace::find::{ChatFind, FindMark};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

const CODE_BLOCK_OVERSHOOT: f32 = 16.0;
/// Narrowest a table column gets before its text wraps word by word.
const TABLE_MIN_COL: f32 = 80.0;
/// Absolute floor when even the minimum widths do not fit the window.
const TABLE_FLOOR_COL: f32 = 24.0;
/// Space between table columns.
const TABLE_GAP_X: f32 = 16.0;
/// Padding inside a table row, around its cells.
const TABLE_PAD_X: f32 = 6.0;
const TABLE_PAD_Y: f32 = 5.0;
/// Code block themes: the default dark one paints blocks a bluish gray, lighter than the window.
const CODE_THEME: &str = "xade-code";
const CODE_THEME_FILE: &[u8] = include_bytes!("../../../../../assets/xade-code.tmTheme");
const CODE_THEME_LIGHT: &str = "xade-code-light";
const CODE_THEME_LIGHT_FILE: &[u8] =
    include_bytes!("../../../../../assets/xade-code-light.tmTheme");

/// A markdown cache that knows the code block theme; use it wherever a message is rendered.
pub fn new_cache() -> CommonMarkCache {
    let mut cache = CommonMarkCache::default();
    for (name, file) in [
        (CODE_THEME, CODE_THEME_FILE),
        (CODE_THEME_LIGHT, CODE_THEME_LIGHT_FILE),
    ] {
        if let Err(e) = cache.add_syntax_theme_from_bytes(name, file) {
            tracing::warn!("code theme not loaded: {e}");
        }
    }
    cache
}

/// Renders `text` as markdown. An unclosed fence renders as code to the end of the text.
/// Top-level tables and fenced code blocks are laid out here (tables wrapped to the window, code
/// highlighted once, not every frame); the rest goes to the viewer.
pub fn markdown(ui: &mut egui::Ui, cache: &mut CommonMarkCache, id: impl Hash + Debug, text: &str) {
    markdown_with_find(ui, cache, id, text, None);
}

/// `markdown`, marking the matches of a search when `find` is set: the chat's current message.
/// Matches are the viewer's, tables' cells and code lines, so none depends on what is on screen,
/// and the current one is scrolled to when asked. `find.seen` moves past this text's matches.
pub fn markdown_with_find(
    ui: &mut egui::Ui,
    cache: &mut CommonMarkCache,
    id: impl Hash + Debug,
    text: &str,
    find: Option<&mut ChatFind>,
) {
    ui.push_id(id, |ui| {
        prepare(ui);
        let Some(find) = find else {
            if !text.contains('|') && !text.contains("```") && !text.contains("~~~") {
                viewer(ui, cache, 0, text);
                return;
            }
            let blocks = ui.memory_mut(|m| m.caches.cache::<BlockCache>().get(text).clone());
            for (i, block) in blocks.iter().enumerate() {
                match block {
                    Block::Text(range) => viewer(ui, cache, i, &text[range.clone()]),
                    Block::Table(t) => {
                        table_view(ui, t, None);
                    }
                    Block::Code { lang, code } => {
                        ui.push_id(i, |ui| code_view(ui, lang, code, None));
                    }
                }
            }
            return;
        };
        let from = crate::workspace::find::next_shape(ui);
        let blocks = ui.memory_mut(|m| m.caches.cache::<BlockCache>().get(text).clone());
        for (i, block) in blocks.iter().enumerate() {
            let at = BlockFind {
                query: &find.query,
                len: find.len,
                current: find.nth,
                before: find.seen,
                jump: find.jump,
            };
            find.seen += match block {
                Block::Text(range) => {
                    let body = &text[range.clone()];
                    // One scratch state per block place: only the current message is searched.
                    let sid = egui::Id::unique(("chat_find_active", i));
                    let n = crate::workspace::find::sync_chat_text(cache, sid, body, find);
                    ui.push_id(i, |ui| search_viewer(ui, cache, sid, body));
                    n
                }
                Block::Table(t) => table_view(ui, t, Some(at)),
                Block::Code { lang, code } => {
                    ui.push_id(i, |ui| code_view(ui, lang, code, Some(at)));
                    let body = code.strip_suffix('\n').unwrap_or(code);
                    crate::workspace::find::find_chars(body, &find.query).len()
                }
            };
        }
        crate::workspace::find::blacken_current(ui, from);
    });
}

/// How `markdown` and `preview` draw a text: viewer markdown (its source range), tables and code
/// blocks.
#[derive(Debug, PartialEq)]
pub enum Block {
    Text(std::ops::Range<usize>),
    Table(Table),
    /// A top-level fenced code block: its info string and its code.
    Code {
        lang: String,
        code: String,
    },
}

#[derive(Default)]
struct Splitter;

impl egui::cache::ComputerMut<&str, Arc<Vec<Block>>> for Splitter {
    fn compute(&mut self, text: &str) -> Arc<Vec<Block>> {
        Arc::new(blocks(text))
    }
}

/// Split texts, kept while drawn: `markdown` parses a message once, not every frame.
type BlockCache = egui::cache::FrameCache<Arc<Vec<Block>>, Splitter>;

#[derive(Default)]
struct PreviewSplitter;

impl egui::cache::ComputerMut<&str, Arc<Vec<Block>>> for PreviewSplitter {
    fn compute(&mut self, text: &str) -> Arc<Vec<Block>> {
        Arc::new(preview_blocks(text))
    }
}

/// Split preview documents, kept while drawn: `preview` parses a file once, not every frame.
type PreviewBlockCache = egui::cache::FrameCache<Arc<Vec<Block>>, PreviewSplitter>;

pub(crate) fn blocks(text: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut at = 0;
    for (range, block) in top_level(text, true) {
        if range.start > at {
            out.push(Block::Text(at..range.start));
        }
        out.push(block);
        at = range.end;
    }
    if at < text.len() || out.is_empty() {
        out.push(Block::Text(at..text.len()));
    }
    out
}

/// Token colors of code blocks on the `mode` preset; no background, the block keeps its own.
pub fn load_code_theme(mode: Mode) -> Option<Theme> {
    let file = match mode {
        Mode::Dark | Mode::Abyss | Mode::Blood | Mode::Circuit | Mode::Custom => CODE_THEME_FILE,
        Mode::Light | Mode::Sunset => CODE_THEME_LIGHT_FILE,
    };
    ThemeSet::load_from_reader(&mut std::io::Cursor::new(file))
        .map_err(|e| tracing::warn!("code theme not loaded: {e}"))
        .ok()
}

static CODE_THEME_DARK_SET: LazyLock<Option<Theme>> = LazyLock::new(|| load_code_theme(Mode::Dark));
static CODE_THEME_LIGHT_SET: LazyLock<Option<Theme>> =
    LazyLock::new(|| load_code_theme(Mode::Light));

#[derive(Default)]
struct Highlighter;

impl egui::cache::ComputerMut<(&egui::FontId, Color32, Mode, &str, &str), Arc<LayoutJob>>
    for Highlighter
{
    fn compute(
        &mut self,
        (font, plain, mode, lang, code): (&egui::FontId, Color32, Mode, &str, &str),
    ) -> Arc<LayoutJob> {
        Arc::new(highlight(font, plain, mode, lang, code))
    }
}

/// Highlighted code blocks, kept while drawn.
type HighlightCache = egui::cache::FrameCache<Arc<LayoutJob>, Highlighter>;

/// Cached syntax-highlighted `LayoutJob` for `code` in `lang` (for example `"sh"`).
fn highlight_code(
    ui: &egui::Ui,
    font: &egui::FontId,
    plain: Color32,
    lang: &str,
    code: &str,
) -> Arc<LayoutJob> {
    ui.memory_mut(|m| {
        m.caches
            .cache::<HighlightCache>()
            .get((font, plain, crate::settings::theme::mode(), lang, code))
            .clone()
    })
}

/// `code` colored as `lang` (by syntax name or file extension, like the viewer does), in the
/// code theme; `plain` when either is unknown.
fn highlight(font: &egui::FontId, plain: Color32, mode: Mode, lang: &str, code: &str) -> LayoutJob {
    let mut job = LayoutJob::default();
    let format = |color| egui::TextFormat::simple(font.clone(), color);
    let ps = &crate::workspace::editor::SYNTAX.ps;
    let token = lang
        .split(|c: char| c.is_whitespace() || c == ',')
        .next()
        .unwrap_or("");
    let syntax = ps.find_syntax_by_token(token);
    let theme = match mode {
        Mode::Dark | Mode::Abyss | Mode::Blood | Mode::Circuit | Mode::Custom => {
            CODE_THEME_DARK_SET.as_ref()
        }
        Mode::Light | Mode::Sunset => CODE_THEME_LIGHT_SET.as_ref(),
    };
    let (Some(theme), Some(syntax)) = (theme, syntax) else {
        job.append(code, 0.0, format(plain));
        return job;
    };
    let mut h = HighlightLines::new(syntax, theme);
    for line in LinesWithEndings::from(code) {
        match h.highlight_line(line, ps) {
            Ok(ranges) => {
                for (style, piece) in ranges {
                    let c = style.foreground;
                    job.append(piece, 0.0, format(Color32::from_rgb(c.r, c.g, c.b)));
                }
            }
            Err(e) => {
                tracing::debug!("highlighting stopped: {e}");
                job.append(line, 0.0, format(plain));
            }
        }
    }
    job
}

/// A fenced code block as the viewer draws one (a read-only text edit on `extreme_bg_color` with a
/// copy button), from a cached highlight. When `find` is set (Markdown Preview), matches inside
/// the code block are tinted and the current one is scrolled to on `jump`.
#[allow(clippy::disallowed_methods)] // The copy icon has no frame, so it is no pill.
fn code_view(ui: &mut egui::Ui, lang: &str, code: &str, find: Option<BlockFind<'_>>) {
    let mut text = code.strip_suffix('\n').unwrap_or(code);
    // The code font itself, not chat's inline one: its rows are taller, for prose lines.
    let font = egui::FontId::monospace(egui::TextStyle::Monospace.resolve(ui.style()).size);
    let plain = ui.visuals().text_color();
    let job = highlight_code(ui, &font, plain, lang, text);
    let mut layouter = |ui: &egui::Ui, _: &dyn egui::TextBuffer, wrap: f32| {
        let mut job = (*job).clone();
        job.wrap.max_width = wrap;
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let background = ui.painter().add(egui::Shape::Noop);
    let output = egui::TextEdit::multiline(&mut text)
        .layouter(&mut layouter)
        .desired_width(ui.available_width())
        .desired_rows(1)
        .show(ui);
    if output.response.has_focus() && output.cursor_range.is_some_and(|r| !r.is_empty()) {
        crate::ui::selection_menu::mark_code_selection(ui);
    }
    if output.response.dragged() {
        crate::ui::selection_menu::mark_code_drag(ui.ctx());
    }
    let rect = output.response.rect;
    ui.painter().set(
        background,
        egui::epaint::RectShape::new(
            rect,
            egui::CornerRadius::same(crate::settings::theme::CARD_RADIUS),
            ui.visuals().extreme_bg_color,
            egui::Stroke::NONE,
            egui::StrokeKind::Outside,
        ),
    );
    if let Some(f) = &find {
        for (seen, start) in crate::workspace::find::find_chars(text, f.query)
            .into_iter()
            .enumerate()
        {
            let current = f.before + seen == f.current;
            crate::workspace::find::paint_word(
                ui.painter(),
                &output.galley,
                output.galley_pos,
                start,
                f.len,
                current,
            );
            if current && f.jump {
                let a = output
                    .galley
                    .pos_from_cursor(egui::text::CCursor::new(start));
                let b = output
                    .galley
                    .pos_from_cursor(egui::text::CCursor::new(start + f.len));
                let target = egui::Rect::from_min_max(
                    output.galley_pos + a.min.to_vec2(),
                    output.galley_pos + b.max.to_vec2(),
                );
                ui.scroll_to_rect(target, Some(egui::Align::Center));
            }
        }
    }
    let spacing = &ui.style().spacing;
    let at = egui::pos2(
        rect.right_top().x - spacing.icon_width * 0.5 - spacing.button_padding.x,
        rect.right_top().y + spacing.button_padding.y * 2.0,
    );
    let copied_id = ui.make_persistent_id(output.response.id);
    let copied = ui.data(|d| d.get_temp::<bool>(copied_id).unwrap_or(false));
    let copy = ui
        .put(
            egui::Rect::from_min_max(at, at),
            egui::Button::new(if copied { "✔" } else { "🗐" })
                .small()
                .frame(false)
                .fill(Color32::TRANSPARENT),
        )
        .on_hover_cursor(
            ui.visuals()
                .interact_cursor
                .unwrap_or(egui::CursorIcon::Default),
        );
    if copied && !copy.hovered() {
        ui.data_mut(|d| d.insert_temp(copied_id, false));
    }
    if copy.clicked() {
        ui.data_mut(|d| d.insert_temp(copied_id, true));
        let selected = output.cursor_range.map(|c| {
            use egui::TextBuffer as _;
            text.char_range(c.as_sorted_char_range()).to_owned()
        });
        ui.copy_text(
            selected
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| text.to_owned()),
        );
    }
}

/// Code blocks are text edits that overshoot the width they are given by their frame, and the
/// code theme sets no background, so blocks take egui's `extreme_bg_color`.
fn prepare(ui: &mut egui::Ui) {
    ui.set_max_width((ui.available_width() - CODE_BLOCK_OVERSHOOT).max(40.0));
    ui.visuals_mut().extreme_bg_color =
        crate::settings::theme::glass(crate::settings::theme::bg_terminal());
    // Code blocks drawn by the viewer: rounded cards without an outline.
    ui.visuals_mut().widgets.noninteractive.corner_radius =
        egui::CornerRadius::same(crate::settings::theme::CARD_RADIUS);
    ui.visuals_mut().widgets.noninteractive.bg_stroke = egui::Stroke::NONE;
    // A read-only TextEdit (the code block itself) draws `inactive.bg_stroke`.
    ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::NONE;
}

/// A markdown file's preview, searchable (draws every block; used by non-scrolling tests).
#[cfg(test)]
pub fn preview(
    ui: &mut egui::Ui,
    cache: &mut CommonMarkCache,
    id: egui::Id,
    text: &str,
    mark: Option<&FindMark>,
    jump: bool,
) {
    ui.push_id(id, |ui| {
        prepare(ui);
        let blocks = ui.memory_mut(|m| m.caches.cache::<PreviewBlockCache>().get(text).clone());
        let search = mark.map(|mark| PreviewSearch { mark, jump });
        for (k, block) in blocks.iter().enumerate() {
            draw_preview_block(ui, cache, id, k, block, text, search);
        }
    });
}

/// A markdown file's preview inside a `ScrollArea::show_viewport`: only top-level blocks near
/// `viewport` (plus the active search match block) are drawn, and code blocks reuse the highlight
/// cache.
#[allow(clippy::too_many_arguments)]
pub fn preview_virtual(
    ui: &mut egui::Ui,
    cache: &mut CommonMarkCache,
    heights: &mut VirtualHeights,
    origin_y: f32,
    viewport: egui::Rect,
    id: egui::Id,
    text: &str,
    mark: Option<&FindMark>,
    jump: bool,
) {
    ui.push_id(id, |ui| {
        prepare(ui);
        let width = ui.available_width();
        let blocks = ui.memory_mut(|m| m.caches.cache::<PreviewBlockCache>().get(text).clone());
        let active = mark.and_then(|m| m.matches.get(m.current).copied());
        let search = mark.map(|mark| PreviewSearch { mark, jump });
        let mut rows = heights.begin(ui, origin_y, viewport);
        for (k, block) in blocks.iter().enumerate() {
            let spec = RowSpec {
                key: scroll_list::key((id, k)),
                estimate: preview_estimate(block, width),
                force: active == Some(k),
            };
            rows.row(ui, spec, |ui| {
                ui.scope(|ui| {
                    draw_preview_block(ui, cache, id, k, block, text, search);
                })
                .response
                .rect
            });
        }
        rows.end(ui, jump);
    });
}

#[derive(Clone, Copy)]
struct PreviewSearch<'a> {
    mark: &'a FindMark,
    jump: bool,
}

fn draw_preview_block(
    ui: &mut egui::Ui,
    cache: &mut CommonMarkCache,
    id: egui::Id,
    k: usize,
    block: &Block,
    text: &str,
    search: Option<PreviewSearch<'_>>,
) {
    let sid = id.with(k);
    // `mark.matches` holds one block index per match in document order, so matches before block
    // `k` are found in O(log M) even when earlier blocks were culled off screen.
    let before = search.map_or(0, |s| s.mark.matches.partition_point(|&b| b < k));
    let find = search.map(|s| BlockFind {
        query: &s.mark.query,
        len: s.mark.len,
        current: s.mark.current,
        before,
        jump: s.jump,
    });
    match block {
        Block::Text(r) => {
            crate::workspace::find::sync_text(
                cache,
                sid,
                search.map(|s| s.mark),
                before,
                search.is_some_and(|s| s.jump),
            );
            search_viewer(ui, cache, sid, &text[r.clone()]);
        }
        Block::Table(t) => {
            table_view(ui, t, find);
        }
        Block::Code { lang, code } => {
            ui.push_id(k, |ui| code_view(ui, lang, code, find));
        }
    }
}

fn preview_estimate(block: &Block, width: f32) -> f32 {
    match block {
        Block::Text(r) => {
            let lines = (r.len() as f32 / (width / 8.0).max(20.0)).max(1.0);
            (22.0 + lines * 18.0).clamp(24.0, 400.0)
        }
        Block::Table(t) => (24.0 + t.len() as f32 * 28.0).clamp(48.0, 600.0),
        Block::Code { code, .. } => {
            let lines = code.lines().count().max(1) as f32;
            (20.0 + lines * 16.0).clamp(36.0, 600.0)
        }
    }
}

/// Holds the place of a line break `break_list_blocks` adds. Invisible, and dropped from copies.
pub const BREAK_MARK: char = '\u{2063}';

#[derive(Default)]
struct ListBreaker;

impl egui::cache::ComputerMut<&str, Arc<str>> for ListBreaker {
    fn compute(&mut self, text: &str) -> Arc<str> {
        break_list_blocks(text).into()
    }
}

/// Texts ready for the viewer, kept while drawn.
type ListBreaks = egui::cache::FrameCache<Arc<str>, ListBreaker>;

/// What the viewer is given for `text`. Inside a list item it lays out a quote or a second
/// paragraph right after what precedes it, on the same line, so each gets a hard line break
/// first. A search must run on this text too: its matches are byte ranges of it.
pub fn break_list_blocks(text: &str) -> Cow<'_, str> {
    struct Container {
        quote: bool,
        /// Something was drawn before that does not end its own line.
        open_line: bool,
    }
    let mut out = String::new();
    let mut at = 0;
    let mut stack: Vec<Container> = Vec::new();
    for (event, range) in Parser::new_ext(text, Options::ENABLE_TABLES).into_offset_iter() {
        let after_block = stack.last().is_some_and(|c| c.open_line);
        let in_quote = stack.iter().any(|c| c.quote);
        let in_item = stack.iter().any(|c| !c.quote);
        match &event {
            Event::Start(Tag::Paragraph) if after_block && in_item => {
                out.push_str(&text[at..range.start]);
                out.push(BREAK_MARK);
                out.push_str("  \n");
                at = range.start;
            }
            Event::Start(Tag::BlockQuote(_)) if after_block && !in_quote => {
                // A paragraph of its own, so it joins neither the text before nor a nested list.
                let line = text[..range.start].rfind('\n').map_or(0, |i| i + 1);
                let indent = &text[line..range.start];
                if indent.chars().all(|c| c == ' ' || c == '\t') {
                    out.push_str(&text[at..range.start]);
                    out.push_str(&format!(
                        "\n{indent}{BREAK_MARK}  \n{indent}{BREAK_MARK}\n{indent}"
                    ));
                    at = range.start;
                }
            }
            _ => {}
        }
        match event {
            Event::Start(Tag::Item) => stack.push(Container {
                quote: false,
                open_line: false,
            }),
            Event::Start(Tag::BlockQuote(_)) => stack.push(Container {
                quote: true,
                open_line: false,
            }),
            Event::End(tag) => {
                if matches!(tag, TagEnd::Item | TagEnd::BlockQuote(_)) {
                    stack.pop();
                }
                if let Some(c) = stack.last_mut() {
                    // The viewer ends the line of a code block and a table itself.
                    c.open_line = !matches!(tag, TagEnd::CodeBlock | TagEnd::Table);
                }
            }
            Event::Text(_) | Event::Code(_) | Event::InlineHtml(_) => {
                if let Some(c) = stack.last_mut() {
                    c.open_line = true;
                }
            }
            _ => {}
        }
    }
    if at == 0 {
        return Cow::Borrowed(text);
    }
    out.push_str(&text[at..]);
    Cow::Owned(out)
}

fn search_viewer(ui: &mut egui::Ui, cache: &mut CommonMarkCache, id: egui::Id, text: &str) {
    if text.trim().is_empty() {
        return;
    }
    let shown = ui.memory_mut(|m| m.caches.cache::<ListBreaks>().get(text).clone());
    let from = crate::workspace::find::next_shape(ui);
    CommonMarkViewer::new()
        .syntax_theme_dark(CODE_THEME)
        .syntax_theme_light(CODE_THEME_LIGHT)
        .search_match_color(crate::settings::theme::find_match())
        .search_active_match_color(crate::settings::theme::find_current())
        .show_with_id(id, ui, cache, &shown);
    tidy_selection(ui, from);
    crate::ui::image_placeholder::explain_on_hover(ui, from);
    crate::ui::selection_menu::note_markdown_link(ui, text, from);
}

fn viewer(ui: &mut egui::Ui, cache: &mut CommonMarkCache, id: impl Hash + Debug, text: &str) {
    if text.trim().is_empty() {
        return;
    }
    let shown = ui.memory_mut(|m| m.caches.cache::<ListBreaks>().get(text).clone());
    let from = crate::workspace::find::next_shape(ui);
    ui.push_id(id, |ui| {
        // Its own id keeps the viewer's layout cache: under the shared default one, every block
        // of another width cleared and rebuilt it.
        let id = ui.make_persistent_id("viewer");
        CommonMarkViewer::new()
            .syntax_theme_dark(CODE_THEME)
            .syntax_theme_light(CODE_THEME_LIGHT)
            .show_with_id(id, ui, cache, &shown);
    });
    tidy_selection(ui, from);
    crate::ui::image_placeholder::explain_on_hover(ui, from);
    crate::ui::selection_menu::note_markdown_link(ui, text, from);
}

/// Makes a selection read as one even highlight over the text alone. The viewer draws a line as
/// several labels, with line breaks and indents as labels of their own, and egui highlights each
/// by itself. Copied text does not depend on what is painted. Looks at what was drawn since
/// `from` (a `next_shape` taken before).
fn tidy_selection(ui: &egui::Ui, from: usize) {
    let selection = ui
        .ctx()
        .plugin::<egui::text_selection::LabelSelectionState>();
    if !selection.lock().has_selection() {
        return;
    }
    let highlight = ui.visuals().selection.bg_fill;
    ui.ctx().graphics_mut(|g| {
        let Some(list) = g.get_mut(ui.layer_id()) else {
            return;
        };
        for i in from..list.next_idx().0 {
            list.mutate_shape(egui::layers::ShapeIdx(i), |clipped| {
                if let egui::Shape::Text(shape) = &mut clipped.shape {
                    tidy_label_selection(&mut shape.galley, highlight);
                }
            });
        }
    });
}

/// `tidy_selection` for one label.
fn tidy_label_selection(galley: &mut Arc<egui::Galley>, highlight: Color32) {
    // Where the label starts on its first line: after the one before it, or at the left edge.
    let start = galley.job.sections.first().map_or(0.0, |s| s.leading_space);
    let text = galley.text();
    // Line breaks and indents are not text: their blocks would cover the line's first letters,
    // stick out past its end or float on blank lines. A lone space inside a line joins two words.
    if text.trim().is_empty() && (start <= 0.0 || text.contains('\n')) {
        if galley.rows.iter().any(|r| !r.visuals.mesh.is_empty()) {
            for row in &mut Arc::make_mut(galley).rows {
                Arc::make_mut(&mut row.row).visuals.mesh.clear();
            }
        }
        return;
    }
    // The highlight starts at the first glyph, which is snapped to a pixel, while the label before
    // ends at a fraction of one: start where that ends, or a thin line shows between the two.
    let Some(row) = galley.rows.first() else {
        return;
    };
    let Some(first) = row.glyphs.first().map(|g| g.pos.x) else {
        return;
    };
    // egui adds the highlight's four corners last.
    let corners = row.visuals.mesh.vertices.len().saturating_sub(4);
    let gap = start > 0.0
        && first > start
        && row.visuals.mesh.vertices[corners..]
            .iter()
            .any(|v| v.color == highlight && v.pos.x == first);
    if gap {
        let row = &mut Arc::make_mut(galley).rows[0];
        for v in &mut Arc::make_mut(&mut row.row).visuals.mesh.vertices[corners..] {
            if v.pos.x == first {
                v.pos.x = start;
            }
        }
    }
}

/// A table's cells as plain text: header row first.
type Table = Vec<Vec<String>>;

/// Splits a markdown file into top-level blocks (`Text`, `Table`, `Code`) for virtualized Preview
/// and `find::preview_matches`. When the document defines reference-style links (`[id]: url`),
/// text between tables/code stays together so link labels resolve across paragraphs.
pub fn preview_blocks(text: &str) -> Vec<Block> {
    let parser = Parser::new_ext(text, Options::ENABLE_TABLES);
    if parser.reference_definitions().iter().next().is_some() {
        return blocks(text);
    }
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut text_start: Option<usize> = None;
    let mut table: Option<Table> = None;
    let mut cell = String::new();
    let mut fence: Option<(String, String)> = None;
    for (event, range) in parser.into_offset_iter() {
        match event {
            Event::Start(Tag::Table(_)) if depth == 0 => {
                table = Some(Vec::new());
                depth = 1;
            }
            Event::Start(Tag::TableHead | Tag::TableRow) if table.is_some() => {
                depth += 1;
                if let Some(rows) = &mut table {
                    rows.push(Vec::new());
                }
            }
            Event::Start(Tag::TableCell) if table.is_some() => {
                depth += 1;
                cell.clear();
            }
            Event::End(TagEnd::TableCell) if table.is_some() => {
                depth = depth.saturating_sub(1);
                if let Some(row) = table.as_mut().and_then(|rows| rows.last_mut()) {
                    row.push(std::mem::take(&mut cell));
                }
            }
            Event::End(TagEnd::Table) if depth == 1 && table.is_some() => {
                depth = 0;
                if let Some(rows) = table.take() {
                    out.push(Block::Table(rows));
                }
            }
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) if depth == 0 => {
                fence = Some((info.to_string(), String::new()));
                depth = 1;
            }
            Event::Text(t) if fence.is_some() => {
                if let Some((_, body)) = &mut fence {
                    body.push_str(&t);
                }
            }
            Event::End(TagEnd::CodeBlock) if depth == 1 && fence.is_some() => {
                depth = 0;
                if let Some((lang, code)) = fence.take() {
                    out.push(Block::Code { lang, code });
                }
            }
            Event::Text(t) | Event::Code(t) if table.is_some() => cell.push_str(&t),
            Event::SoftBreak if table.is_some() => cell.push(' '),
            Event::Start(_) => {
                if depth == 0 {
                    text_start = Some(range.start);
                }
                depth += 1;
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    if let Some(start) = text_start.take() {
                        if !text[start..range.end].trim().is_empty() {
                            out.push(Block::Text(start..range.end));
                        }
                    }
                }
            }
            Event::Rule | Event::Html(_) | Event::InlineHtml(_)
                if depth == 0 && !text[range.clone()].trim().is_empty() =>
            {
                out.push(Block::Text(range));
            }
            _ => {}
        }
    }
    out
}

/// How many times `query` is in the table's cells.
pub fn table_matches(table: &Table, query: &str) -> usize {
    let cells = table.iter().flatten();
    cells
        .map(|c| crate::workspace::find::find_chars(c, query).len())
        .sum()
}

/// The search a table or code block marks: the matches in blocks before it, and whether to scroll.
struct BlockFind<'a> {
    query: &'a str,
    /// Chars in the query.
    len: usize,
    /// Which match of the whole text is the current one.
    current: usize,
    before: usize,
    jump: bool,
}

/// Tables (and fenced code blocks when `code`) that are not nested in a list or quote, with
/// their source range.
fn top_level(text: &str, code: bool) -> Vec<(std::ops::Range<usize>, Block)> {
    let mut found = Vec::new();
    let mut depth = 0;
    let mut cell = String::new();
    let mut table: Option<(usize, Table)> = None;
    let mut fence: Option<(usize, String, String)> = None;
    for (event, range) in Parser::new_ext(text, Options::ENABLE_TABLES).into_offset_iter() {
        match event {
            Event::Start(Tag::Table(_)) if depth == 0 => table = Some((range.start, Vec::new())),
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) if code && depth == 0 => {
                fence = Some((range.start, info.to_string(), String::new()));
            }
            Event::Start(Tag::List(_) | Tag::BlockQuote(_)) => depth += 1,
            Event::End(TagEnd::List(_) | TagEnd::BlockQuote(_)) => depth -= 1,
            Event::Start(Tag::TableHead | Tag::TableRow) => {
                if let Some((_, rows)) = &mut table {
                    rows.push(Vec::new());
                }
            }
            Event::Start(Tag::TableCell) => cell.clear(),
            Event::Text(t) if fence.is_some() => {
                if let Some((_, _, body)) = &mut fence {
                    body.push_str(&t);
                }
            }
            Event::Text(t) | Event::Code(t) if table.is_some() => cell.push_str(&t),
            Event::SoftBreak if table.is_some() => cell.push(' '),
            Event::End(TagEnd::TableCell) => {
                if let Some(row) = table.as_mut().and_then(|(_, rows)| rows.last_mut()) {
                    row.push(std::mem::take(&mut cell));
                }
            }
            Event::End(TagEnd::Table) => {
                if let Some((start, rows)) = table.take() {
                    found.push((start..range.end, Block::Table(rows)));
                }
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some((start, lang, code)) = fence.take() {
                    found.push((start..range.end, Block::Code { lang, code }));
                }
            }
            _ => {}
        }
    }
    found
}

/// Column widths: natural width when it all fits, else every column keeps at least
/// `TABLE_MIN_COL` and the rest of the window is shared by how much each column wants.
fn column_widths(natural: &[f32], avail: f32) -> Vec<f32> {
    if natural.iter().sum::<f32>() <= avail {
        return natural.to_vec();
    }
    let min: Vec<f32> = natural.iter().map(|n| n.min(TABLE_MIN_COL)).collect();
    let spare = avail - min.iter().sum::<f32>();
    if spare <= 0.0 {
        let each = (avail / natural.len() as f32).max(TABLE_FLOOR_COL);
        return min.iter().map(|m| m.min(each)).collect();
    }
    let want: f32 = natural.iter().zip(&min).map(|(n, m)| n - m).sum();
    natural
        .iter()
        .zip(&min)
        .map(|(n, m)| m + spare * (n - m) / want)
        .collect()
}

/// A table whose rows are laid out by hand: `egui::Grid` keeps last frame's column widths,
/// which stops a session window from getting narrower than its table.
fn table_view(ui: &mut egui::Ui, table: &Table, find: Option<BlockFind<'_>>) -> usize {
    let cols = table.iter().map(Vec::len).max().unwrap_or(0);
    if cols == 0 {
        return 0;
    }
    let mut seen = 0;
    let jobs: Vec<Vec<LayoutJob>> = table
        .iter()
        .enumerate()
        .map(|(r, row)| {
            let color = if r == 0 {
                ui.visuals().strong_text_color()
            } else {
                ui.visuals().text_color()
            };
            let font = egui::TextStyle::Body.resolve(ui.style());
            row.iter()
                .map(|c| LayoutJob::simple(c.clone(), font.clone(), color, f32::INFINITY))
                .collect()
        })
        .collect();
    let frame = egui::Frame::group(ui.style());
    let gaps = TABLE_GAP_X * (cols - 1) as f32 + 2.0 * TABLE_PAD_X;
    let avail = ui.available_width() - frame.total_margin().sum().x - gaps;
    let mut natural = vec![0.0_f32; cols];
    for row in &jobs {
        for (c, job) in row.iter().enumerate() {
            let mut line = job.clone();
            line.wrap.max_width = f32::INFINITY;
            let w = ui.fonts_mut(|f| f.layout_job(line)).size().x;
            natural[c] = natural[c].max(w.ceil() + 1.0);
        }
    }
    let widths = column_widths(&natural, avail.max(TABLE_FLOOR_COL * cols as f32));
    let stripe = crate::settings::theme::glass(ui.visuals().faint_bg_color);
    frame.show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (r, row) in jobs.iter().enumerate() {
            let galleys: Vec<_> = widths
                .iter()
                .enumerate()
                .map(|(c, w)| {
                    let mut job = row.get(c).cloned().unwrap_or_default();
                    job.wrap.max_width = *w;
                    ui.fonts_mut(|f| f.layout_job(job))
                })
                .collect();
            let height = galleys.iter().map(|g| g.size().y).fold(0.0, f32::max);
            let size = egui::vec2(
                widths.iter().sum::<f32>() + gaps,
                height + 2.0 * TABLE_PAD_Y,
            );
            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            if r % 2 == 1 {
                ui.painter().rect_filled(rect, 0.0, stripe);
            }
            let mut x = rect.min.x + TABLE_PAD_X;
            for (galley, w) in galleys.into_iter().zip(&widths) {
                // The slot is exactly the column wide, so a word wider than it can neither
                // stretch the table nor keep the window from shrinking.
                let slot = egui::Rect::from_min_size(
                    egui::pos2(x, rect.min.y + TABLE_PAD_Y),
                    egui::vec2(*w, height),
                );
                let mut cell = ui.new_child(egui::UiBuilder::new().max_rect(slot));
                cell.set_clip_rect(slot.intersect(ui.clip_rect()));
                cell.add(
                    egui::Label::new(egui::WidgetText::Galley(galley.clone())).selectable(true),
                );
                if let Some(f) = &find {
                    for start in crate::workspace::find::find_chars(galley.text(), f.query) {
                        let current = f.before + seen == f.current;
                        seen += 1;
                        crate::workspace::find::paint_word(
                            &cell.painter().clone(),
                            &galley,
                            slot.min,
                            start,
                            f.len,
                            current,
                        );
                        if current && f.jump {
                            ui.scroll_to_rect(slot, Some(egui::Align::Center));
                        }
                    }
                }
                x += w + TABLE_GAP_X;
            }
        }
    });
    seen
}

/// A table whose cells are long sentences, as a model writes them (for the views' tests).
#[cfg(test)]
pub(crate) fn wide_table() -> String {
    let cell = "a sentence that is long enough to need several lines in a narrow window ";
    format!(
        "Results:\n\n| Use case | Status | Evidence |\n|---|---|---|\n| {} | PASS | {} |\n| short | NOT COMPLETED | {} |",
        cell.repeat(6),
        cell.repeat(6),
        cell.repeat(3),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(text: &str) {
        let ctx = egui::Context::default();
        let mut cache = CommonMarkCache::default();
        for _ in 0..2 {
            let out = ctx.run_ui(egui::RawInput::default(), |ui| {
                markdown(ui, &mut cache, 1, text);
            });
            out.drop_without_applying_deltas();
        }
    }

    #[test]
    fn the_code_theme_file_parses() {
        let mut cache = CommonMarkCache::default();
        cache
            .add_syntax_theme_from_bytes(CODE_THEME, CODE_THEME_FILE)
            .expect("assets/xade-code.tmTheme must be a valid tmTheme");
    }

    #[test]
    fn unclosed_fence_does_not_panic() {
        render("Here:\n\n```rust\nfn main() {\n    let x = 1;");
        render("```");
        render("");
    }

    #[test]
    fn table_list_and_inline_code_render() {
        render("# T\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n- one\n- `two`\n\n> quote\n\n[l](https://x.y)");
    }

    #[test]
    fn code_blocks_are_rounded_borderless_cards() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut cache = new_cache();
        let text = "```rust\nfn main() {}\n```";
        let mut out = None;
        for _ in 0..2 {
            let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| {
                markdown(ui, &mut cache, 1, text);
            });
            frame.textures_delta.clear();
            out = Some(frame);
        }
        let out = out.expect("ran");
        let bg = crate::settings::theme::bg_terminal();
        let mut block_rounded = false;
        fn walk(s: &egui::Shape, bg: egui::Color32, block: &mut bool) {
            match s {
                egui::Shape::Rect(r) => {
                    if r.fill == bg
                        && r.stroke == egui::Stroke::NONE
                        && r.corner_radius
                            == egui::CornerRadius::same(crate::settings::theme::CARD_RADIUS)
                    {
                        *block = true;
                    }
                }
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, bg, block)),
                _ => {}
            }
        }
        out.shapes
            .iter()
            .for_each(|c| walk(&c.shape, bg, &mut block_rounded));
        assert!(
            block_rounded,
            "code block is not a rounded, borderless card"
        );
    }

    #[test]
    fn tables_are_found_at_top_level_only() {
        let text = "intro\n\n| a | `b` |\n|---|---|\n| long cell | 2 |\n\nafter\n\n- | x |\n  |---|\n  | y |";
        let tables = top_level(text, false);
        assert_eq!(tables.len(), 1);
        assert_eq!(
            tables[0].1,
            Block::Table(vec![
                vec!["a".into(), "b".into()],
                vec!["long cell".into(), "2".into()]
            ])
        );
        assert!(text[tables[0].0.clone()].starts_with("| a"));
    }

    #[test]
    fn top_level_fences_split_out_and_nested_ones_stay_with_the_viewer() {
        let code = |lang: &str, code: &str| Block::Code {
            lang: lang.into(),
            code: code.into(),
        };
        let text = "intro\n\n```rust\nfn main() {}\n```\n\nafter";
        let b = blocks(text);
        assert_eq!(b.len(), 3, "{b:?}");
        assert_eq!(b[0], Block::Text(0.."intro\n\n".len()));
        assert_eq!(b[1], code("rust", "fn main() {}\n"));
        assert!(matches!(&b[2], Block::Text(r) if text[r.clone()].trim() == "after"));

        // Streaming: an unclosed fence is code to the end of the text.
        assert_eq!(blocks("```sh\nls"), vec![code("sh", "ls")]);
        // In a list the fence keeps the list's indentation, so the viewer draws it.
        let nested = "- item\n\n  ```rust\n  x\n  ```\n";
        assert_eq!(blocks(nested), vec![Block::Text(0..nested.len())]);
        assert_eq!(blocks(""), vec![Block::Text(0..0)]);
    }

    #[test]
    fn preview_blocks_splits_top_level_elements_and_keeps_ref_links_together() {
        let doc = "# Title\n\nPara one\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n```rust\nlet x = 1;\n```\n\n- item";
        let pb = preview_blocks(doc);
        assert_eq!(pb.len(), 5, "{pb:?}");
        assert!(matches!(&pb[0], Block::Text(r) if doc[r.clone()].trim() == "# Title"));
        assert!(matches!(&pb[1], Block::Text(r) if doc[r.clone()].trim() == "Para one"));
        assert!(matches!(&pb[2], Block::Table(_)));
        assert!(matches!(&pb[3], Block::Code { lang, .. } if lang == "rust"));
        assert!(matches!(&pb[4], Block::Text(r) if doc[r.clone()].trim() == "- item"));

        // Reference-style link definitions stay in the same text block so labels resolve.
        let with_ref = "See [home][h].\n\nMore text.\n\n[h]: https://example.com\n";
        let pb = preview_blocks(with_ref);
        assert_eq!(pb, vec![Block::Text(0..with_ref.len())]);
    }

    #[test]
    fn a_code_block_is_highlighted_once_while_it_stays_on_screen() {
        let ctx = egui::Context::default();
        let mut cache = CommonMarkCache::default();
        let text = "```rust\nfn main() { let x = 1; }\n```";
        let mut jobs = Vec::new();
        for _ in 0..3 {
            ctx.run_ui(egui::RawInput::default(), |ui| {
                markdown(ui, &mut cache, 1, text);
                let font = egui::TextStyle::Monospace.resolve(ui.style());
                let plain = ui.visuals().text_color();
                jobs.push(ui.memory_mut(|m| {
                    m.caches
                        .cache::<HighlightCache>()
                        .get((&font, plain, Mode::Dark, "rust", "fn main() { let x = 1; }"))
                        .clone()
                }));
            })
            .drop_without_applying_deltas();
        }
        assert!(
            Arc::ptr_eq(&jobs[0], &jobs[2]),
            "cached, not re-highlighted"
        );
        let colors: std::collections::HashSet<_> =
            jobs[0].sections.iter().map(|s| s.format.color).collect();
        assert!(
            colors.len() > 2,
            "highlighted in the code theme: {colors:?}"
        );
    }

    #[test]
    fn columns_fit_the_window_and_keep_a_minimum() {
        assert_eq!(column_widths(&[50.0, 60.0], 400.0), vec![50.0, 60.0]);
        let w = column_widths(&[40.0, 900.0, 600.0], 500.0);
        assert!((w.iter().sum::<f32>() - 500.0).abs() < 0.01);
        assert_eq!(w[0], 40.0);
        assert!(w[1] > w[2] && w[2] > TABLE_MIN_COL);
        let tight = column_widths(&[300.0, 300.0, 300.0, 300.0], 200.0);
        assert!(tight.iter().all(|w| *w >= TABLE_FLOOR_COL));
    }

    #[test]
    fn a_wide_table_renders_within_the_window() {
        let ctx = egui::Context::default();
        let mut cache = CommonMarkCache::default();
        let text = format!("| a | b |\n|---|---|\n| {} | short |", "word ".repeat(200));
        let mut size = egui::Vec2::ZERO;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(500.0, 800.0),
            )),
            ..Default::default()
        };
        for _ in 0..2 {
            let out = ctx.run_ui(input.clone(), |ui| {
                let r = ui.scope(|ui| markdown(ui, &mut cache, 1, &text));
                size = r.response.rect.size();
            });
            out.drop_without_applying_deltas();
        }
        assert!(
            size.x <= ctx.content_rect().width() + 1.0,
            "table is {} wide",
            size.x
        );
        assert!(
            size.y > 100.0,
            "the long cell did not wrap: {} high",
            size.y
        );
    }

    /// One frame of a resizable window holding `text`; returns the window's rect.
    fn window_frame(
        ctx: &egui::Context,
        cache: &mut CommonMarkCache,
        text: &str,
        events: Vec<egui::Event>,
    ) -> egui::Rect {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let mut rect = egui::Rect::NOTHING;
        let out = ctx.run_ui(input, |ui| {
            let shown = egui::Window::new("session")
                .id(egui::Id::unique("window"))
                .title_bar(false)
                .min_size([100.0, 80.0])
                .default_size([700.0, 400.0])
                .default_pos([10.0, 10.0])
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| markdown(ui, cache, 1, text));
                });
            rect = shown.map_or(rect, |s| s.response.rect);
        });
        out.drop_without_applying_deltas();
        rect
    }

    #[test]
    fn a_table_does_not_stop_the_window_from_shrinking() {
        let ctx = egui::Context::default();
        let mut cache = CommonMarkCache::default();
        let text = format!(
            "| Use case | Status | Evidence |\n|---|---|---|\n| {} | PASS | {} |",
            "word ".repeat(30),
            "other ".repeat(30)
        );
        let mut rect = egui::Rect::NOTHING;
        for _ in 0..4 {
            rect = window_frame(&ctx, &mut cache, &text, vec![]);
        }
        // Drag the bottom-right corner 400px to the left, 40px a frame.
        let corner = rect.right_bottom() - egui::vec2(2.0, 2.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        window_frame(
            &ctx,
            &mut cache,
            &text,
            vec![egui::Event::PointerMoved(corner)],
        );
        window_frame(&ctx, &mut cache, &text, vec![button(corner, true)]);
        for step in 1..=10 {
            let to = corner - egui::vec2(40.0 * step as f32, 0.0);
            rect = window_frame(&ctx, &mut cache, &text, vec![egui::Event::PointerMoved(to)]);
        }
        assert!(
            rect.width() < 350.0,
            "the window stopped at {} wide",
            rect.width()
        );
    }

    #[test]
    fn a_preview_table_wraps_to_the_window_too() {
        let ctx = egui::Context::default();
        let mut cache = CommonMarkCache::default();
        let text = format!("| a | b |\n|---|---|\n| {} | short |", "word ".repeat(200));
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(500.0, 800.0),
            )),
            ..Default::default()
        };
        let mut size = egui::Vec2::ZERO;
        for _ in 0..2 {
            let out = ctx.run_ui(input.clone(), |ui| {
                let shown = ui
                    .scope(|ui| preview(ui, &mut cache, egui::Id::unique("p"), &text, None, false));
                size = shown.response.rect.size();
            });
            out.drop_without_applying_deltas();
        }
        assert!(size.x <= 501.0, "table is {} wide", size.x);
        assert!(
            size.y > 100.0,
            "the long cell did not wrap: {} high",
            size.y
        );
    }

    /// Drags over all of `text`. Returns every label drawn, its place and its highlight, and what
    /// a copy then gives.
    fn select_all(find: bool, text: &str) -> (Vec<(String, f32, Vec<egui::Rect>)>, String) {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut cache = CommonMarkCache::default();
        let mut copied = String::new();
        let mut frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 900.0),
                )),
                events,
                ..Default::default()
            };
            let mut highlight = Color32::TRANSPARENT;
            let mut out = ctx.run_ui(input, |ui| {
                highlight = ui.visuals().selection.bg_fill;
                if find {
                    search_viewer(ui, &mut cache, egui::Id::unique("s"), text);
                } else {
                    viewer(ui, &mut cache, 0, text);
                }
            });
            for command in &out.platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    copied.clone_from(text);
                }
            }
            let shapes = std::mem::take(&mut out.shapes);
            out.drop_without_applying_deltas();
            let mut labels = Vec::new();
            for clipped in &shapes {
                let egui::Shape::Text(t) = &clipped.shape else {
                    continue;
                };
                let mut marks = Vec::new();
                for row in &t.galley.rows {
                    let mut mark = egui::Rect::NOTHING;
                    for v in &row.visuals.mesh.vertices {
                        if v.color == highlight {
                            mark.extend_with(t.pos + row.pos.to_vec2() + v.pos.to_vec2());
                        }
                    }
                    if mark.is_positive() {
                        marks.push(mark);
                    }
                }
                labels.push((t.galley.text().to_owned(), t.pos.y, marks));
            }
            labels
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(vec![]);
        let labels = frame(vec![]);
        let last = labels.iter().rfind(|l| !l.0.trim().is_empty()).unwrap().1;
        let from = egui::pos2(1.0, 5.0);
        let to = egui::pos2(30.0, last + 5.0);
        frame(vec![egui::Event::PointerMoved(from)]);
        frame(vec![button(from, true)]);
        frame(vec![egui::Event::PointerMoved(to)]);
        frame(vec![button(to, false)]);
        let labels = frame(vec![egui::Event::Copy]);
        (labels, copied)
    }

    #[test]
    fn a_selection_highlights_text_and_not_the_breaks_and_indents_around_it() {
        let text = "first line\n\nsecond  \nthird\n\n- item that is long enough to wrap onto \
                    a second line of the window\n  - nested\n\n- loose\n\n> quoted\n\nthe last line";
        for find in [false, true] {
            let (labels, copied) = select_all(find, text);
            for (text, _, marks) in &labels {
                assert_eq!(
                    marks.is_empty(),
                    text.trim().is_empty(),
                    "{text:?} is highlighted at {marks:?}"
                );
            }
            for part in ["irst line\n", "second", "third", "nested", "quoted"] {
                assert!(copied.contains(part), "{part:?} is not in {copied:?}");
            }
        }
    }

    #[test]
    fn a_selected_line_of_several_labels_has_no_gap_in_its_highlight() {
        let text: String = ["i", "fig", "lll", "Tom", "zeta", "agent's"]
            .iter()
            .map(|w| format!("{w}\n#one: you **{w}** then *{w}* end\n\n"))
            .chain(["the last line".to_string()])
            .collect();
        for find in [false, true] {
            let (labels, _) = select_all(find, &text);
            let marks: Vec<egui::Rect> = labels.into_iter().flat_map(|l| l.2).collect();
            let mut joined = 0;
            for pair in marks.windows(2) {
                if pair[0].center().y == pair[1].center().y {
                    joined += 1;
                    let gap = pair[1].left() - pair[0].right();
                    assert!(gap < 0.05, "a gap of {gap} after {:?}", pair[0]);
                }
            }
            assert!(joined > 20, "only {joined} labels share a line");
        }
    }

    /// Where each word of `text` is drawn, by the label that starts with it.
    fn places(text: &str) -> Vec<(String, egui::Pos2)> {
        let ctx = egui::Context::default();
        let mut cache = CommonMarkCache::default();
        let mut found = Vec::new();
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            };
            let out = ctx.run_ui(input, |ui| markdown(ui, &mut cache, 1, text));
            found.clear();
            for clipped in &out.shapes {
                if let egui::Shape::Text(t) = &clipped.shape {
                    let shown = t.galley.text().replace(BREAK_MARK, "");
                    if !shown.trim().is_empty() {
                        // A wrapped label's box starts at the margin; its first glyph tells.
                        let row = t.galley.rows[0].rect_without_leading_space();
                        found.push((shown.trim().to_owned(), t.pos + row.min.to_vec2()));
                    }
                }
            }
            out.drop_without_applying_deltas();
        }
        found
    }

    #[test]
    fn blocks_inside_a_list_item_start_on_their_own_line() {
        for (text, order) in [
            (
                "- alpha:\n  > quote\n- next",
                vec!["alpha:", "quote", "next"],
            ),
            (
                "1. alpha:\n   > quote\n2. next",
                vec!["alpha:", "quote", "next"],
            ),
            (
                "- alpha:\n\n  > quote\n\n  omega\n- next",
                vec!["alpha:", "quote", "omega", "next"],
            ),
            (
                "- **alpha**\n  > quote\n  >\n  > more\n- next",
                vec!["alpha", "quote", "more", "next"],
            ),
            ("- alpha\n\n  beta\n- next", vec!["alpha", "beta", "next"]),
            (
                "- alpha\n  - sub\n\n  beta\n- next",
                vec!["alpha", "sub", "beta", "next"],
            ),
            (
                "- alpha\n  - sub\n\n  > quote\n- next",
                vec!["alpha", "sub", "quote", "next"],
            ),
            (
                "- alpha\n  - sub\n    > quote\n- next",
                vec!["alpha", "sub", "quote", "next"],
            ),
            (
                "- alpha\n  ```\n  code\n  ```\n\n  beta\n- next",
                vec!["alpha", "code", "beta", "next"],
            ),
            ("- > quote\n- next", vec!["quote", "next"]),
        ] {
            let drawn = places(text);
            let at: Vec<egui::Pos2> = order
                .iter()
                .map(|word| {
                    let hit = drawn.iter().find(|(shown, _)| shown == word);
                    hit.unwrap_or_else(|| panic!("{word} not drawn in {text:?}: {drawn:?}"))
                        .1
                })
                .collect();
            for (pair, words) in at.windows(2).zip(order.windows(2)) {
                let step = pair[1].y - pair[0].y;
                assert!(
                    (10.0..45.0).contains(&step),
                    "{words:?} are {step} apart in {text:?}: {drawn:?}"
                );
            }
            assert!(
                at.iter().all(|p| p.x < 60.0),
                "pushed to the right in {text:?}: {drawn:?}"
            );
        }
    }

    #[test]
    fn only_list_items_that_need_a_break_are_changed() {
        for text in [
            "plain\n\n> quote\n\nafter",
            "- one\n- two\n  - three\n\n- four",
            "- alpha\n  ```\n  code\n  ```",
            "> - one\n> - two",
            "",
        ] {
            assert!(matches!(break_list_blocks(text), Cow::Borrowed(t) if t == text));
        }
    }

    #[test]
    fn a_search_marks_the_right_words_after_a_list_break() {
        use egui::epaint::text::ByteRangeExt as _;
        let text = "- alpha:\n  > some quote here\n\n  another quote\n- last quote";
        let ctx = egui::Context::default();
        let mut cache = CommonMarkCache::default();
        let mut marked = Vec::new();
        for _ in 0..3 {
            let mut find = ChatFind {
                query: "quote".into(),
                len: 5,
                nth: 1,
                seen: 0,
                jump: false,
            };
            let out = ctx.run_ui(egui::RawInput::default(), |ui| {
                markdown_with_find(ui, &mut cache, 1, text, Some(&mut find));
            });
            assert_eq!(find.seen, 3);
            marked.clear();
            for clipped in &out.shapes {
                if let egui::Shape::Text(t) = &clipped.shape {
                    for section in &t.galley.job.sections {
                        if section.format.background != Color32::TRANSPARENT {
                            let range = section.byte_range.as_usize();
                            marked.push(t.galley.text()[range].to_owned());
                        }
                    }
                }
            }
            out.drop_without_applying_deltas();
        }
        // Three matches; the current one is drawn again in black.
        assert_eq!(marked, ["quote"; 4]);
    }
}
