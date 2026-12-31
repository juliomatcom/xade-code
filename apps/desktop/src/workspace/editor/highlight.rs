//! Incremental line-based syntax highlighting and per-line galley caching for open editors.
//!
//! Each line stores its styled spans, the syntect parser/highlighter state at line end, and its
//! laid-out single-paragraph `Galley`. On an edit, only the changed lines (and any suffix lines
//! whose entry state changed) are re-highlighted and re-laid out, then stitched with
//! `egui::Galley::concat`. When a multiline delimiter (e.g. `/*` or `` ``` ``) or huge paste
//! exceeds the per-frame budget, remaining lines finish off the UI thread without showing a
//! loading overlay.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use egui::text::{ByteIndex, LayoutJob, LayoutSection, TextFormat};
use egui::{Color32, FontId, Stroke, TextStyle};
use two_face::re_exports::syntect::highlighting::{
    FontStyle, HighlightIterator, HighlightState, Highlighter, Theme,
};
use two_face::re_exports::syntect::parsing::{ParseState, ScopeStack, SyntaxReference};
use two_face::re_exports::syntect::util::LinesWithEndings;

use super::{atlas_stamp, mtime, read_entry, EditorId, FileContent, EGUI_LIGHT_THEME, SYNTAX};

/// Text up to this size is highlighted on the UI thread when a full pass is needed (initial open,
/// theme switch): it takes no noticeable time, and a loading overlay would only flash.
pub(super) const INLINE_HIGHLIGHT_BYTES: usize = 8 * 1024;

/// Dark syntect theme matching `egui_extras`'s default (`SyntectTheme::Base16MochaDark`).
const EGUI_DARK_THEME: &str = "base16-mocha.dark";

/// Maximum time spent synchronously highlighting during an interactive edit before deferring the
/// remaining tail lines to a background continuation job.
const INLINE_EDIT_BUDGET: Duration = Duration::from_millis(6);

/// Minimum edited lines highlighted inline before checking `INLINE_EDIT_BUDGET`, so single-line
/// keystrokes and Enter always recolor immediately even under heavy load or in debug builds.
const INLINE_MIN_LINES: usize = 4;

/// Check cancellation every N lines in off-thread highlighting loops.
const CANCEL_CHECK_INTERVAL: usize = 16;

/// Visual parameters that determine syntax colors and layout (everything except the text itself).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StyleKey {
    pub(super) language: String,
    pub(super) dark: bool,
    pub(super) font_size_bits: u32,
}

impl StyleKey {
    pub(super) fn new(style: &egui::Style, language: String) -> Self {
        StyleKey {
            language,
            dark: style.visuals.dark_mode,
            font_size_bits: TextStyle::Monospace.resolve(style).size.to_bits(),
        }
    }

    fn font_id(&self) -> FontId {
        FontId::monospace(f32::from_bits(self.font_size_bits))
    }
}

/// Identifies a specific version of highlighted text for matching off-thread results.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HighlightKey {
    pub(super) revision: u64,
    pub(super) len: usize,
    pub(super) style: StyleKey,
}

impl HighlightKey {
    pub(super) fn new(style: &egui::Style, revision: u64, len: usize, language: String) -> Self {
        HighlightKey {
            revision,
            len,
            style: StyleKey::new(style, language),
        }
    }
}

/// What syntect matches a syntax by: the extension, else the file name (`Dockerfile`).
pub(super) fn syntax_token(path: Option<&Path>) -> String {
    let Some(path) = path else {
        return "md".into();
    };
    path.extension()
        .or_else(|| path.file_name())
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned())
}

fn find_syntax(language: &str) -> Option<&'static SyntaxReference> {
    SYNTAX
        .ps
        .find_syntax_by_name(language)
        .or_else(|| SYNTAX.ps.find_syntax_by_extension(language))
}

fn find_theme(dark: bool) -> Option<&'static Theme> {
    let name = if dark {
        EGUI_DARK_THEME
    } else {
        EGUI_LIGHT_THEME
    };
    SYNTAX.ts.themes.get(name)
}

fn plain_color(style: &egui::Style) -> Color32 {
    style.visuals.text_color()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TokenSpan {
    len: usize,
    color: Color32,
    italics: bool,
    underline: bool,
}

fn plain_spans(len: usize, color: Color32) -> Vec<TokenSpan> {
    if len == 0 {
        Vec::new()
    } else {
        vec![TokenSpan {
            len,
            color,
            italics: false,
            underline: false,
        }]
    }
}

/// Cached per-line syntax highlight and single-paragraph galley.
#[derive(Clone)]
struct LineData {
    /// Byte length of this line in `text` (including trailing `\n`, if any).
    byte_len: usize,
    /// Relative-length styled spans covering `0..byte_len`.
    spans: Vec<TokenSpan>,
    /// Syntect parser + highlighter state after this line (`None` for plain text or pending lines).
    end_state: Option<(ParseState, HighlightState)>,
    /// Cached single-paragraph galley for this line, paired with whether the trailing `\n` was
    /// included in that galley (`true` only when this was the last line and ended with `\n`).
    galley: Option<(Arc<egui::Galley>, bool)>,
}

fn highlight_one_line(
    line: &str,
    parse_state: &mut ParseState,
    highlight_state: &mut HighlightState,
    highlighter: &Highlighter<'_>,
    fallback: Color32,
) -> Vec<TokenSpan> {
    let Ok(ops) = parse_state.parse_line(line, &SYNTAX.ps) else {
        return plain_spans(line.len(), fallback);
    };
    let mut spans: Vec<TokenSpan> = Vec::new();
    let mut covered = 0usize;
    for (style, slice) in HighlightIterator::new(highlight_state, &ops[..], line, highlighter) {
        if slice.is_empty() {
            continue;
        }
        let fg = style.foreground;
        let color = Color32::from_rgb(fg.r, fg.g, fg.b);
        let italics = style.font_style.contains(FontStyle::ITALIC);
        let underline = style.font_style.contains(FontStyle::UNDERLINE);
        let len = slice.len();
        covered += len;
        if let Some(last) = spans.last_mut() {
            if last.color == color && last.italics == italics && last.underline == underline {
                last.len += len;
                continue;
            }
        }
        spans.push(TokenSpan {
            len,
            color,
            italics,
            underline,
        });
    }
    if covered != line.len() {
        return plain_spans(line.len(), fallback);
    }
    spans
}

fn highlight_slice_lines(
    text: &str,
    syntax: Option<&SyntaxReference>,
    theme: Option<&Theme>,
    initial_state: Option<(ParseState, HighlightState)>,
    fallback: Color32,
    cancel: Option<&AtomicBool>,
) -> Option<Vec<LineData>> {
    let mut lines = Vec::new();
    match (syntax, theme) {
        (Some(syntax), Some(theme)) => {
            let highlighter = Highlighter::new(theme);
            let (mut ps, mut hs) = initial_state.unwrap_or_else(|| {
                (
                    ParseState::new(syntax),
                    HighlightState::new(&highlighter, ScopeStack::new()),
                )
            });
            for (i, line) in LinesWithEndings::from(text).enumerate() {
                if i % CANCEL_CHECK_INTERVAL == 0
                    && cancel.is_some_and(|c| c.load(Ordering::Relaxed))
                {
                    return None;
                }
                let spans = highlight_one_line(line, &mut ps, &mut hs, &highlighter, fallback);
                lines.push(LineData {
                    byte_len: line.len(),
                    spans,
                    end_state: Some((ps.clone(), hs.clone())),
                    galley: None,
                });
            }
        }
        _ => {
            for line in LinesWithEndings::from(text) {
                lines.push(LineData {
                    byte_len: line.len(),
                    spans: plain_spans(line.len(), fallback),
                    end_state: None,
                    galley: None,
                });
            }
        }
    }
    Some(lines)
}

/// Complete highlighted state of a document, kept on the editor and updated incrementally on edits.
struct HighlightedDoc {
    key: HighlightKey,
    text: String,
    lines: Vec<LineData>,
    /// First line index whose highlight still needs to propagate from `lines[dirty_from - 1]`
    /// (or file start if 0). `None` when every line in the file is up to date.
    dirty_from: Option<usize>,
}

impl HighlightedDoc {
    fn full(
        text: String,
        key: HighlightKey,
        fallback: Color32,
        cancel: Option<&AtomicBool>,
    ) -> Option<Self> {
        let syntax = find_syntax(&key.style.language);
        let theme = find_theme(key.style.dark);
        let lines = highlight_slice_lines(&text, syntax, theme, None, fallback, cancel)?;
        Some(HighlightedDoc {
            key,
            text,
            lines,
            dirty_from: None,
        })
    }

    fn full_off_thread(
        text: String,
        key: HighlightKey,
        fallback: Color32,
        cancel: Option<&AtomicBool>,
    ) -> Option<Self> {
        let fallback_text = text.clone();
        let fallback_key = key.clone();
        match catch_unwind(AssertUnwindSafe(move || {
            Self::full(text, key, fallback, cancel)
        })) {
            Ok(doc) => doc,
            Err(_) => {
                tracing::warn!("highlighting panicked; showing plain text");
                let lines = LinesWithEndings::from(fallback_text.as_str())
                    .map(|line| LineData {
                        byte_len: line.len(),
                        spans: plain_spans(line.len(), fallback),
                        end_state: None,
                        galley: None,
                    })
                    .collect();
                Some(HighlightedDoc {
                    key: fallback_key,
                    text: fallback_text,
                    lines,
                    dirty_from: None,
                })
            }
        }
    }

    fn byte_offset_of_line(&self, target: usize) -> usize {
        self.lines[..target].iter().map(|l| l.byte_len).sum()
    }

    /// Incrementally updates `self` for `new_text` (same `StyleKey`), re-highlighting only edited
    /// lines and any suffix lines whose entry state changed, up to `budget`.
    fn apply_edit(&mut self, new_text: &str, fallback: Color32, budget: Duration) {
        if self.text == new_text {
            return;
        }
        let old = self.text.as_str();
        let (start_line, start_byte, old_edit_end, new_edit_end_byte) =
            diff_line_range(old, &self.lines, new_text);
        let new_edit_lines: Vec<&str> =
            LinesWithEndings::from(&new_text[start_byte..new_edit_end_byte]).collect();
        let old_edit_count = old_edit_end - start_line;
        let new_edit_count = new_edit_lines.len();

        let prior_dirty = self.dirty_from.map(|d| {
            if d < start_line {
                d
            } else if d < old_edit_end {
                start_line
            } else {
                d - old_edit_count + new_edit_count
            }
        });

        let (Some(syntax), Some(theme)) = (
            find_syntax(&self.key.style.language),
            find_theme(self.key.style.dark),
        ) else {
            let replacement = new_edit_lines.into_iter().map(|line| LineData {
                byte_len: line.len(),
                spans: plain_spans(line.len(), fallback),
                end_state: None,
                galley: None,
            });
            self.lines.splice(start_line..old_edit_end, replacement);
            self.text = new_text.to_owned();
            self.key.len = self.text.len();
            self.dirty_from = None;
            return;
        };

        let highlighter = Highlighter::new(theme);
        let tail_was_clean = self.dirty_from.is_none_or(|d| d >= old_edit_end);
        let prev_tail_entry = if tail_was_clean {
            if old_edit_end == 0 {
                Some((
                    ParseState::new(syntax),
                    HighlightState::new(&highlighter, ScopeStack::new()),
                ))
            } else {
                self.lines[old_edit_end - 1].end_state.clone()
            }
        } else {
            None
        };

        let entry_is_clean = prior_dirty.is_none_or(|d| d >= start_line);
        let (mut ps, mut hs) = if start_line == 0 {
            (
                ParseState::new(syntax),
                HighlightState::new(&highlighter, ScopeStack::new()),
            )
        } else {
            self.lines[start_line - 1]
                .end_state
                .clone()
                .unwrap_or_else(|| {
                    (
                        ParseState::new(syntax),
                        HighlightState::new(&highlighter, ScopeStack::new()),
                    )
                })
        };

        let started = Instant::now();
        let mut replacement = Vec::with_capacity(new_edit_count);
        let mut budget_hit = None;
        for (idx, line) in new_edit_lines.into_iter().enumerate() {
            let within_budget =
                budget_hit.is_none() && (idx < INLINE_MIN_LINES || started.elapsed() < budget);
            if within_budget {
                let spans = highlight_one_line(line, &mut ps, &mut hs, &highlighter, fallback);
                replacement.push(LineData {
                    byte_len: line.len(),
                    spans,
                    end_state: Some((ps.clone(), hs.clone())),
                    galley: None,
                });
            } else {
                budget_hit.get_or_insert(start_line + idx);
                replacement.push(LineData {
                    byte_len: line.len(),
                    spans: plain_spans(line.len(), fallback),
                    end_state: None,
                    galley: None,
                });
            }
        }

        self.lines.splice(start_line..old_edit_end, replacement);
        self.text = new_text.to_owned();
        self.key.len = self.text.len();

        if !entry_is_clean {
            // An earlier unfinished dirty region sits above this edit; keep it as the resume point.
            self.dirty_from = prior_dirty;
            return;
        }
        if let Some(at) = budget_hit {
            self.dirty_from = Some(at);
            return;
        }

        let tail_start = start_line + new_edit_count;
        if tail_start >= self.lines.len() {
            self.dirty_from = None;
            return;
        }
        if prev_tail_entry
            .as_ref()
            .is_some_and(|(pps, phs)| *pps == ps && *phs == hs)
        {
            self.dirty_from = prior_dirty.filter(|&d| d > tail_start);
            return;
        }

        // Parser state changed across the edit boundary: propagate down the suffix until states
        // converge or the per-frame budget runs out.
        let mut byte_off = new_edit_end_byte;
        for idx in tail_start..self.lines.len() {
            if idx > tail_start && started.elapsed() >= budget {
                self.dirty_from = Some(idx);
                return;
            }
            let line_was_clean = prior_dirty.is_none_or(|d| idx < d);
            let old_end = if line_was_clean {
                self.lines[idx].end_state.take()
            } else {
                None
            };
            let line_len = self.lines[idx].byte_len;
            let line_str = &self.text[byte_off..byte_off + line_len];
            let spans = highlight_one_line(line_str, &mut ps, &mut hs, &highlighter, fallback);
            if spans != self.lines[idx].spans {
                self.lines[idx].spans = spans;
                self.lines[idx].galley = None;
            }
            let converged = old_end
                .as_ref()
                .is_some_and(|(ops, ohs)| *ops == ps && *ohs == hs);
            self.lines[idx].end_state = Some((ps.clone(), hs.clone()));
            byte_off += line_len;
            if converged {
                self.dirty_from = prior_dirty.filter(|&d| d > idx + 1);
                return;
            }
        }
        self.dirty_from = None;
    }

    fn clear_line_galleys(&mut self) {
        for line in &mut self.lines {
            line.galley = None;
        }
    }

    /// Forgets the line galleys that would be laid out differently at `wrap`: those over
    /// several rows, or wider than it. The rest are reused, so a resize costs the long lines only.
    fn clear_rewrapped_galleys(&mut self, wrap: f32) {
        for line in &mut self.lines {
            if line.galley.as_ref().is_some_and(|(g, includes_nl)| {
                g.rows.len() > 1 + usize::from(*includes_nl) || g.size().x > wrap
            }) {
                line.galley = None;
            }
        }
    }

    /// Builds or updates the whole-file `Galley` by laying out only lines whose cached galley is
    /// missing (or whose trailing-newline status flipped) and stitching them with `Galley::concat`.
    /// Lines wrap at `wrap` points (infinite for none).
    fn build_galley(&mut self, ui: &egui::Ui, ppp: f32, wrap: f32) -> Arc<egui::Galley> {
        let font = self.key.style.font_id();
        let fallback = plain_color(ui.style());

        if self.lines.len() <= 1 {
            let job = match self.lines.first() {
                Some(line) => line_layout_job(&self.text, &line.spans, &font, fallback, wrap),
                None => LayoutJob::simple(String::new(), font, fallback, wrap),
            };
            return ui.fonts_mut(|f| f.layout_job(job));
        }

        let count = self.lines.len();
        let mut child_galleys = Vec::with_capacity(count);
        let mut offset = 0usize;
        for i in 0..count {
            let byte_len = self.lines[i].byte_len;
            let line_text = &self.text[offset..offset + byte_len];
            offset += byte_len;

            let is_last = i + 1 == count;
            let ends_nl = line_text.ends_with('\n');
            let include_nl = is_last && ends_nl;

            if let Some((cached, cached_inc)) = &self.lines[i].galley {
                if *cached_inc == include_nl {
                    child_galleys.push(Arc::clone(cached));
                    continue;
                }
            }

            let para_text = if ends_nl && !include_nl {
                &line_text[..line_text.len() - 1]
            } else {
                line_text
            };
            let job = line_layout_job(para_text, &self.lines[i].spans, &font, fallback, wrap);
            let g = ui.fonts_mut(|f| f.layout_job(job));
            self.lines[i].galley = Some((Arc::clone(&g), include_nl));
            child_galleys.push(g);
        }

        let full_job = LayoutJob::simple(self.text.clone(), font, fallback, wrap);
        Arc::new(egui::Galley::concat(
            Arc::new(full_job),
            &child_galleys,
            ppp,
        ))
    }
}

/// Builds a `LayoutJob` for a single paragraph (`para_text` may have its trailing `\n` stripped
/// relative to `spans`).
fn line_layout_job(
    para_text: &str,
    spans: &[TokenSpan],
    font: &FontId,
    fallback: Color32,
    wrap: f32,
) -> LayoutJob {
    if para_text.is_empty() {
        let color = spans.first().map_or(fallback, |s| s.color);
        return LayoutJob::simple(String::new(), font.clone(), color, wrap);
    }
    let mut job = LayoutJob {
        text: para_text.to_owned(),
        // Spaces typed at the end of a row stay where the cursor can reach them.
        keep_trailing_whitespace: true,
        ..Default::default()
    };
    job.wrap.max_width = wrap;
    let limit = para_text.len();
    let mut pos = 0usize;
    for span in spans {
        if pos >= limit {
            break;
        }
        let end = (pos + span.len).min(limit);
        if end > pos {
            let underline = if span.underline {
                Stroke::new(1.0, span.color)
            } else {
                Stroke::NONE
            };
            job.sections.push(LayoutSection {
                leading_space: 0.0,
                wrap_indent: 0.0,
                byte_range: ByteIndex(pos)..ByteIndex(end),
                format: TextFormat {
                    font_id: font.clone(),
                    color: span.color,
                    italics: span.italics,
                    underline,
                    ..Default::default()
                },
            });
            pos = end;
        }
    }
    if pos < limit {
        job.sections.push(LayoutSection {
            leading_space: 0.0,
            wrap_indent: 0.0,
            byte_range: ByteIndex(pos)..ByteIndex(limit),
            format: TextFormat::simple(font.clone(), fallback),
        });
    }
    job
}

/// Finds the minimal line range in `old` (with line lengths in `old_lines`) that differs from
/// `new`. Returns `(start_line, start_byte, old_edit_end, new_edit_end_byte)` such that:
/// - `old[0..start_byte] == new[0..start_byte]` (lines `0..start_line`),
/// - `old[old_tail_byte..] == new[new_edit_end_byte..]` (lines `old_edit_end..old_lines.len()`),
/// - both `start_byte` and `new_edit_end_byte` sit on exact line boundaries in `new`.
fn diff_line_range(old: &str, old_lines: &[LineData], new: &str) -> (usize, usize, usize, usize) {
    let old_b = old.as_bytes();
    let new_b = new.as_bytes();

    // 1. Common prefix aligned to complete `\n`-terminated lines.
    let prefix_bytes = old_b
        .iter()
        .zip(new_b.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let mut start_line = 0usize;
    let mut start_byte = 0usize;
    for line in old_lines {
        let end = start_byte + line.byte_len;
        if end <= prefix_bytes && old_b.get(end.wrapping_sub(1)) == Some(&b'\n') {
            start_line += 1;
            start_byte = end;
        } else {
            break;
        }
    }

    // 2. Common suffix in the remaining slices, aligned to complete lines in both `old` and `new`.
    let old_rem = &old_b[start_byte..];
    let new_rem = &new_b[start_byte..];
    let mut rem_suffix = old_rem
        .iter()
        .rev()
        .zip(new_rem.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();

    let mut old_edit_end = old_lines.len();
    let mut new_edit_end_byte = new_b.len();
    while old_edit_end > start_line {
        let len = old_lines[old_edit_end - 1].byte_len;
        if len > rem_suffix {
            break;
        }
        let candidate_new_start = new_edit_end_byte - len;
        if candidate_new_start < start_byte {
            break;
        }
        // A suffix line is only a standalone line in `new` if preceded by start-of-text or `\n`.
        if candidate_new_start > 0 && new_b[candidate_new_start - 1] != b'\n' {
            break;
        }
        old_edit_end -= 1;
        new_edit_end_byte = candidate_new_start;
        rem_suffix -= len;
    }

    (start_line, start_byte, old_edit_end, new_edit_end_byte)
}

/// Completed highlighting produced off the UI thread (either a whole file or a tail continuation).
pub struct Highlighted {
    kind: HighlightedKind,
}

enum HighlightedKind {
    Full(HighlightedDoc),
    Tail {
        key: HighlightKey,
        from_line: usize,
        lines: Vec<LineData>,
    },
}

impl Highlighted {
    /// Highlights a full document off the UI thread (blocking).
    fn off_thread_full(
        text: String,
        key: HighlightKey,
        fallback: Color32,
        cancel: Option<&AtomicBool>,
    ) -> Option<Self> {
        HighlightedDoc::full_off_thread(text, key, fallback, cancel).map(|doc| Highlighted {
            kind: HighlightedKind::Full(doc),
        })
    }

    /// Highlights a tail slice starting at `from_line` off the UI thread (blocking).
    fn off_thread_tail(
        tail_text: String,
        key: HighlightKey,
        from_line: usize,
        entry_state: Option<(ParseState, HighlightState)>,
        fallback: Color32,
        cancel: &AtomicBool,
    ) -> Option<Self> {
        let syntax = find_syntax(&key.style.language);
        let theme = find_theme(key.style.dark);
        let fallback_text = tail_text.clone();
        let res = catch_unwind(AssertUnwindSafe(move || {
            highlight_slice_lines(
                &tail_text,
                syntax,
                theme,
                entry_state,
                fallback,
                Some(cancel),
            )
        }));
        let lines = match res {
            Ok(Some(lines)) => lines,
            Ok(None) => return None,
            Err(_) => {
                tracing::warn!("highlighting panicked; showing plain text");
                LinesWithEndings::from(fallback_text.as_str())
                    .map(|line| LineData {
                        byte_len: line.len(),
                        spans: plain_spans(line.len(), fallback),
                        end_state: None,
                        galley: None,
                    })
                    .collect()
            }
        };
        Some(Highlighted {
            kind: HighlightedKind::Tail {
                key,
                from_line,
                lines,
            },
        })
    }

    pub(super) fn set_revision(&mut self, revision: u64) {
        match &mut self.kind {
            HighlightedKind::Full(doc) => doc.key.revision = revision,
            HighlightedKind::Tail { key, .. } => key.revision = revision,
        }
    }
}

/// A highlighting an editor waits for; `App` runs it off the UI thread and hands it back.
pub struct HighlightJob {
    pub id: EditorId,
    kind: JobKind,
    cancel: Arc<AtomicBool>,
}

enum JobKind {
    Full {
        key: HighlightKey,
        text: String,
        fallback: Color32,
    },
    Tail {
        key: HighlightKey,
        from_line: usize,
        tail_text: String,
        entry_state: Option<(ParseState, HighlightState)>,
        fallback: Color32,
    },
}

impl HighlightJob {
    /// Blocking. Returns `None` if cancelled before completion.
    pub fn run(self) -> Option<Highlighted> {
        match self.kind {
            JobKind::Full {
                key,
                text,
                fallback,
            } => Highlighted::off_thread_full(text, key, fallback, Some(&self.cancel)),
            JobKind::Tail {
                key,
                from_line,
                tail_text,
                entry_state,
                fallback,
            } => Highlighted::off_thread_tail(
                tail_text,
                key,
                from_line,
                entry_state,
                fallback,
                &self.cancel,
            ),
        }
    }
}

/// A file read for an editor, its text already highlighted.
pub struct Loaded {
    pub(super) content: FileContent,
    pub(super) mtime: Option<SystemTime>,
    pub(super) highlighted: Option<Highlighted>,
}

impl Loaded {
    /// Reads and highlights `path` in `style`. Blocking.
    pub fn read(path: &Path, style: &egui::Style) -> Result<Loaded, String> {
        // Taken first, so a change made during the read is picked up by the next disk check.
        let mtime = mtime(path);
        let content = read_entry(path)?;
        let highlighted = match &content {
            FileContent::Text(text) => {
                let key = HighlightKey::new(style, 0, text.len(), syntax_token(Some(path)));
                Highlighted::off_thread_full(text.clone(), key, plain_color(style), None)
            }
            FileContent::Image(_) => None,
        };
        Ok(Loaded {
            content,
            mtime,
            highlighted,
        })
    }
}

#[cfg(test)]
impl From<FileContent> for Loaded {
    fn from(content: FileContent) -> Self {
        Loaded {
            content,
            mtime: None,
            highlighted: None,
        }
    }
}

/// Cached syntax-highlighted galley for an open editor, updated incrementally on edits so typing
/// in a large file re-highlights and re-lays out only the affected lines.
#[derive(Default)]
pub(super) struct TextGalley {
    /// Per-line highlight & galley state, kept across edits and atlas rebuilds.
    doc: Option<HighlightedDoc>,
    /// Key of the off-thread job currently in flight, if any.
    asked: Option<HighlightKey>,
    /// Cancellation flag for the currently in-flight off-thread job.
    cancel: Option<Arc<AtomicBool>>,
    /// Cached stitched whole-file galley for unchanged frames.
    pub(super) galley: Option<Arc<egui::Galley>>,
    /// The pixels per point, wrap width and `atlas_stamp` `galley` and the line galleys were
    /// laid out under.
    laid: Option<(u32, u32, Arc<egui::Galley>)>,
}

impl TextGalley {
    /// Returns the laid-out galley for `buf`, incrementally updating only edited lines when
    /// possible.
    pub(super) fn layout(
        &mut self,
        ui: &egui::Ui,
        key: HighlightKey,
        focused: bool,
        buf: &str,
        wrap: f32,
    ) -> Arc<egui::Galley> {
        let ppp_f32 = ui.ctx().pixels_per_point();
        let ppp = ppp_f32.to_bits();
        let atlas = atlas_stamp(ui);
        let same_atlas = self
            .laid
            .as_ref()
            .is_some_and(|(at, _, stamp)| *at == ppp && Arc::ptr_eq(stamp, &atlas));
        let same_wrap = self
            .laid
            .as_ref()
            .is_some_and(|(_, at, _)| *at == wrap.to_bits());

        let style_matches = self
            .doc
            .as_ref()
            .is_some_and(|doc| doc.key.style == key.style);

        if style_matches {
            let text_unchanged = self
                .doc
                .as_ref()
                .is_some_and(|doc| doc.key == key && (!focused || doc.text == buf));
            if text_unchanged && same_atlas && same_wrap {
                if let Some(g) = &self.galley {
                    return Arc::clone(g);
                }
            }
            if let Some(doc) = &mut self.doc {
                if !same_atlas {
                    doc.clear_line_galleys();
                } else if !same_wrap {
                    doc.clear_rewrapped_galleys(wrap);
                }
                if !text_unchanged {
                    doc.apply_edit(buf, plain_color(ui.style()), INLINE_EDIT_BUDGET);
                    doc.key = key;
                }
                let g = doc.build_galley(ui, ppp_f32, wrap);
                self.galley = Some(Arc::clone(&g));
                self.laid = Some((ppp, wrap.to_bits(), atlas));
                return g;
            }
        }

        // First layout or style changed (small file, or tests): full inline highlight.
        let fallback = plain_color(ui.style());
        let mut doc =
            HighlightedDoc::full(buf.to_owned(), key, fallback, None).unwrap_or_else(|| {
                HighlightedDoc {
                    key: HighlightKey::new(ui.style(), 0, buf.len(), String::new()),
                    text: buf.to_owned(),
                    lines: Vec::new(),
                    dirty_from: None,
                }
            });
        let g = doc.build_galley(ui, ppp_f32, wrap);
        self.doc = Some(doc);
        self.galley = Some(Arc::clone(&g));
        self.laid = Some((ppp, wrap.to_bits(), atlas));
        g
    }

    /// Whether the source can be drawn in this frame. A large file that has never been highlighted
    /// yet, or whose style (theme, font size, language) changed, waits for a full off-thread `job`.
    /// A file that already has a matching style stays interactive even after an edit or disk
    /// reload; any pending tail continuation is scheduled without hiding the editor.
    pub(super) fn ensure_ready(
        &mut self,
        id: EditorId,
        text: &str,
        revision: u64,
        language: String,
        style: &egui::Style,
        job: &mut Option<HighlightJob>,
    ) -> bool {
        if text.len() <= INLINE_HIGHLIGHT_BYTES {
            return true;
        }
        let key = HighlightKey::new(style, revision, text.len(), language);
        if self.doc.as_ref().is_some_and(|d| d.key.style == key.style) {
            return true;
        }
        if self.asked.as_ref() != Some(&key) {
            let cancel = self.start_job(key.clone());
            *job = Some(HighlightJob {
                id,
                kind: JobKind::Full {
                    key,
                    text: text.to_owned(),
                    fallback: plain_color(style),
                },
                cancel,
            });
        }
        false
    }

    /// If an incremental edit left tail lines unpropagated (`dirty_from.is_some()`), schedules a
    /// cancellable background continuation job (without hiding the editor).
    pub(super) fn poll_continuation(
        &mut self,
        id: EditorId,
        style: &egui::Style,
        job: &mut Option<HighlightJob>,
    ) {
        if job.is_some() {
            return;
        }
        let Some(doc) = &self.doc else {
            return;
        };
        let Some(from_line) = doc.dirty_from else {
            return;
        };
        let key = doc.key.clone();
        if self.asked.as_ref() == Some(&key) {
            return;
        }
        let from_byte = doc.byte_offset_of_line(from_line);
        let tail_text = doc.text[from_byte..].to_owned();
        let entry_state = if from_line == 0 {
            None
        } else {
            doc.lines[from_line - 1].end_state.clone()
        };
        let cancel = self.start_job(key.clone());
        *job = Some(HighlightJob {
            id,
            kind: JobKind::Tail {
                key,
                from_line,
                tail_text,
                entry_state,
                fallback: plain_color(style),
            },
            cancel,
        });
    }

    fn start_job(&mut self, key: HighlightKey) -> Arc<AtomicBool> {
        if let Some(prev) = self.cancel.take() {
            prev.store(true, Ordering::Relaxed);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.asked = Some(key);
        self.cancel = Some(Arc::clone(&cancel));
        cancel
    }

    /// Takes a highlighting computed off the UI thread, unless another was asked for since.
    pub(super) fn receive(&mut self, done: Highlighted) {
        match done.kind {
            HighlightedKind::Full(doc) => {
                if self.asked.as_ref() == Some(&doc.key) {
                    self.asked = None;
                    self.cancel = None;
                    self.doc = Some(doc);
                    self.galley = None;
                }
            }
            HighlightedKind::Tail {
                key,
                from_line,
                lines,
            } => {
                if self.asked.as_ref() != Some(&key) {
                    return;
                }
                self.asked = None;
                self.cancel = None;
                let Some(doc) = &mut self.doc else {
                    return;
                };
                if doc.key != key || doc.lines.len() != from_line + lines.len() {
                    return;
                }
                for (dst, src) in doc.lines[from_line..].iter_mut().zip(lines) {
                    if dst.spans != src.spans {
                        dst.spans = src.spans;
                        dst.galley = None;
                    }
                    dst.end_state = src.end_state;
                }
                doc.dirty_from = None;
                self.galley = None;
            }
        }
    }

    pub(super) fn replace(&mut self, highlighted: Highlighted) {
        if let Some(prev) = self.cancel.take() {
            prev.store(true, Ordering::Relaxed);
        }
        self.asked = None;
        if let HighlightedKind::Full(doc) = highlighted.kind {
            self.doc = Some(doc);
            self.galley = None;
        }
    }

    pub(super) fn set_revision(&mut self, revision: u64) {
        if let Some(doc) = &mut self.doc {
            doc.key.revision = revision;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn full_spans(text: &str, lang: &str, dark: bool) -> Vec<Vec<TokenSpan>> {
        let style = if dark {
            egui::Style {
                visuals: egui::Visuals::dark(),
                ..Default::default()
            }
        } else {
            egui::Style {
                visuals: egui::Visuals::light(),
                ..Default::default()
            }
        };
        let key = HighlightKey::new(&style, 0, text.len(), lang.into());
        let doc = HighlightedDoc::full(text.to_owned(), key, plain_color(&style), None).unwrap();
        doc.lines.into_iter().map(|l| l.spans).collect()
    }

    fn make_doc(text: &str, lang: &str, dark: bool) -> (HighlightedDoc, egui::Style) {
        let style = if dark {
            egui::Style {
                visuals: egui::Visuals::dark(),
                ..Default::default()
            }
        } else {
            egui::Style {
                visuals: egui::Visuals::light(),
                ..Default::default()
            }
        };
        let key = HighlightKey::new(&style, 0, text.len(), lang.into());
        let doc = HighlightedDoc::full(text.to_owned(), key, plain_color(&style), None).unwrap();
        (doc, style)
    }

    #[test]
    fn incremental_edits_match_full_highlight_across_edge_cases() {
        let edits: &[(&str, &str, &str)] = &[
            ("rs", "", "fn main() {}\n"),
            ("rs", "fn main() {}\n", ""),
            ("rs", "fn main() {}", "fn main() { let x = 1; }"),
            (
                "rs",
                "let a = 1;\nlet b = 2;\n",
                "let a = 1;\nlet b = 2;\nlet c = 3;",
            ),
            (
                "rs",
                "let a = 1;\nlet b = 2;\nlet c = 3;",
                "let a = 1;\nlet b = 2;\n",
            ),
            // Split line with Enter and join with Backspace
            (
                "rs",
                "fn main() { let x = 1; }\n",
                "fn main() {\n    let x = 1;\n}\n",
            ),
            (
                "rs",
                "fn main() {\n    let x = 1;\n}\n",
                "fn main() {    let x = 1;\n}\n",
            ),
            // Replace newline with non-newline (tricky suffix boundary)
            ("rs", "foo\nbar\n", "fooxbar\n"),
            // Insert blank lines and delete them
            ("md", "# Title\n\nBody\n", "# Title\n\n\n\nBody\n"),
            ("md", "# Title\n\n\n\nBody\n", "# Title\nBody\n"),
            // Multiline block comment open & close
            (
                "rs",
                "let a = 1;\nlet b = 2;\nlet c = 3;\nlet d = 4;\n",
                "let a = 1;\n/* let b = 2;\nlet c = 3;\nlet d = 4;\n",
            ),
            (
                "rs",
                "let a = 1;\n/* let b = 2;\nlet c = 3;\nlet d = 4;\n",
                "let a = 1;\n/* let b = 2; */\nlet c = 3;\nlet d = 4;\n",
            ),
            // Markdown fenced code block open & close
            (
                "md",
                "# H\n\nfn foo() {}\n\nend\n",
                "# H\n\n```rust\nfn foo() {}\n\nend\n",
            ),
            (
                "md",
                "# H\n\n```rust\nfn foo() {}\n\nend\n",
                "# H\n\n```rust\nfn foo() {}\n```\n\nend\n",
            ),
            // Unicode and CRLF
            (
                "rs",
                "fn café() {\r\n    // 日本語\r\n}\r\n",
                "fn café_2() {\r\n    // 日本語 🚀\r\n}\r\n",
            ),
            // Unknown extension (plain text)
            ("unknownext", "hello\nworld\n", "hello!\nworld\n"),
        ];

        for &(lang, before, after) in edits {
            for dark in [true, false] {
                let (mut doc, style) = make_doc(before, lang, dark);
                doc.apply_edit(after, plain_color(&style), Duration::from_secs(5));
                assert_eq!(doc.dirty_from, None, "lang={lang} after={after:?}");
                let actual: Vec<Vec<TokenSpan>> =
                    doc.lines.iter().map(|l| l.spans.clone()).collect();
                let expected = full_spans(after, lang, dark);
                assert_eq!(
                    actual, expected,
                    "mismatch for lang={lang} dark={dark} before={before:?} after={after:?}"
                );
            }
        }
    }

    #[test]
    fn single_line_edit_reuses_unchanged_line_galleys() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let text: String = (0..100)
            .map(|i| format!("let var_{i} = {i}; // line {i}\n"))
            .collect();
        let mut edited = text.clone();
        let needle = "let var_50 = 50;";
        let pos = edited.find(needle).unwrap();
        edited.replace_range(pos..pos + needle.len(), "let var_50 = 999;");

        let mut tg = TextGalley::default();
        let mut before_ptrs = Vec::new();
        let mut after_ptrs = Vec::new();

        ctx.run_ui(egui::RawInput::default(), |ui| {
            let key = HighlightKey::new(ui.style(), 0, text.len(), "rs".into());
            let _ = tg.layout(ui, key, true, &text, f32::INFINITY);
            before_ptrs = tg
                .doc
                .as_ref()
                .unwrap()
                .lines
                .iter()
                .map(|l| Arc::as_ptr(&l.galley.as_ref().unwrap().0) as usize)
                .collect();

            let key2 = HighlightKey::new(ui.style(), 0, edited.len(), "rs".into());
            let g2 = tg.layout(ui, key2, true, &edited, f32::INFINITY);
            assert_eq!(g2.text(), edited);
            after_ptrs = tg
                .doc
                .as_ref()
                .unwrap()
                .lines
                .iter()
                .map(|l| Arc::as_ptr(&l.galley.as_ref().unwrap().0) as usize)
                .collect();
        })
        .drop_without_applying_deltas();

        assert_eq!(before_ptrs.len(), 100);
        assert_eq!(after_ptrs.len(), 100);
        let changed: Vec<usize> = before_ptrs
            .iter()
            .zip(&after_ptrs)
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(changed, vec![50], "only line 50 should re-layout");
    }

    #[test]
    fn a_new_wrap_width_lays_out_only_the_lines_it_changes() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let text = format!("short\n{}\nend\n", "word ".repeat(60));
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut tg = TextGalley::default();
            let key = HighlightKey::new(ui.style(), 0, text.len(), "txt".into());
            let lines = |tg: &TextGalley| {
                let doc = tg.doc.as_ref().unwrap();
                doc.lines
                    .iter()
                    .map(|l| Arc::clone(&l.galley.as_ref().unwrap().0))
                    .collect::<Vec<_>>()
            };
            let wide = tg.layout(ui, key.clone(), false, &text, 400.0);
            let before = lines(&tg);
            let narrow = tg.layout(ui, key.clone(), false, &text, 200.0);
            let after = lines(&tg);
            assert!(narrow.rows.len() > wide.rows.len());
            assert!(Arc::ptr_eq(&before[0], &after[0]), "a short line");
            assert!(!Arc::ptr_eq(&before[1], &after[1]), "the long line");
            assert!(Arc::ptr_eq(&before[2], &after[2]), "the last line");
            let unwrapped = tg.layout(ui, key, false, &text, f32::INFINITY);
            assert_eq!(unwrapped.rows.len(), 4);
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn budget_exceeded_defers_tail_to_background_continuation() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let style = ctx.global_style();

        let text: String = (0..80).map(|i| format!("let x_{i} = {i};\n")).collect();
        let edited = format!("/* open comment\n{text}");
        let mut tg = TextGalley::default();
        let key0 = HighlightKey::new(&style, 1, text.len(), "rs".into());
        tg.doc = Some(HighlightedDoc::full(text, key0, plain_color(&style), None).unwrap());

        // Zero budget forces multiline state propagation to stop right after the edited line and
        // leave the remaining lines for a background continuation job.
        let doc = tg.doc.as_mut().unwrap();
        doc.apply_edit(&edited, plain_color(&style), Duration::ZERO);
        doc.key.revision = 2;
        assert!(doc.dirty_from.is_some(), "should defer remaining lines");

        let mut job = None;
        tg.poll_continuation(EditorId(1), &style, &mut job);
        let job = job.expect("continuation job scheduled");
        let done = job.run().expect("job completed");
        tg.receive(done);

        let doc = tg.doc.as_ref().unwrap();
        assert_eq!(doc.dirty_from, None);
        let actual: Vec<Vec<TokenSpan>> = doc.lines.iter().map(|l| l.spans.clone()).collect();
        let expected = full_spans(&edited, "rs", style.visuals.dark_mode);
        assert_eq!(actual, expected);
    }

    #[test]
    fn superseded_continuation_job_is_cancelled_before_running() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let style = ctx.global_style();

        let text: String = (0..80).map(|i| format!("let x_{i} = {i};\n")).collect();
        let edited1 = format!("/* first\n{text}");
        let edited2 = format!("/* second\n{text}");
        let mut tg = TextGalley::default();
        let key0 = HighlightKey::new(&style, 1, text.len(), "rs".into());
        tg.doc = Some(HighlightedDoc::full(text, key0, plain_color(&style), None).unwrap());

        tg.doc
            .as_mut()
            .unwrap()
            .apply_edit(&edited1, plain_color(&style), Duration::ZERO);
        tg.set_revision(2);
        let mut job1 = None;
        tg.poll_continuation(EditorId(1), &style, &mut job1);
        let job1 = job1.expect("first continuation scheduled");

        // Second edit supersedes the first job before it runs.
        tg.doc
            .as_mut()
            .unwrap()
            .apply_edit(&edited2, plain_color(&style), Duration::ZERO);
        tg.set_revision(3);
        let mut job2 = None;
        tg.poll_continuation(EditorId(1), &style, &mut job2);
        let job2 = job2.expect("second continuation scheduled");

        assert!(job1.run().is_none(), "cancelled job should bail out early");
        let done2 = job2.run().expect("latest job should complete");
        tg.receive(done2);
        assert_eq!(tg.doc.as_ref().unwrap().dirty_from, None);
        let actual: Vec<Vec<TokenSpan>> = tg
            .doc
            .as_ref()
            .unwrap()
            .lines
            .iter()
            .map(|l| l.spans.clone())
            .collect();
        assert_eq!(actual, full_spans(&edited2, "rs", style.visuals.dark_mode));
    }

    #[test]
    fn concatenated_galley_matches_single_layout_for_newline_shapes() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let samples = [
            "",
            "\n",
            "\n\n\n",
            "hello",
            "hello\n",
            "a\nb\nc",
            "a\nb\nc\n",
            "a\n\nb\n\n",
            "fn main() {\n    let x = 1;\n}\n",
        ];
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let font = TextStyle::Monospace.resolve(ui.style());
            let fallback = plain_color(ui.style());
            for text in samples {
                let mut tg = TextGalley::default();
                let key = HighlightKey::new(ui.style(), 0, text.len(), "rs".into());
                let split = tg.layout(ui, key, false, text, f32::INFINITY);
                let whole = ui.fonts_mut(|f| {
                    f.layout_job(LayoutJob::simple(
                        text.to_owned(),
                        font.clone(),
                        fallback,
                        f32::INFINITY,
                    ))
                });
                assert_eq!(split.text(), whole.text(), "text for {text:?}");
                assert_eq!(split.rows.len(), whole.rows.len(), "rows for {text:?}");
                for (i, (s, w)) in split.rows.iter().zip(&whole.rows).enumerate() {
                    assert_eq!(
                        s.ends_with_newline, w.ends_with_newline,
                        "row {i} newline flag for {text:?}"
                    );
                    assert_eq!(
                        s.glyphs.len(),
                        w.glyphs.len(),
                        "row {i} glyphs for {text:?}"
                    );
                    assert!(
                        (s.pos.y - w.pos.y).abs() < 1.0,
                        "row {i} y {} vs {} for {text:?}",
                        s.pos.y,
                        w.pos.y
                    );
                }
            }
        })
        .drop_without_applying_deltas();
    }
}
