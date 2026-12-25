//! Pure diff model for the review modal: rows are built from old/new text or from `structuredPatch` hunks.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;
use similar::{capture_diff_slices_deadline, Algorithm, DiffOp, DiffTag, TextDiff};

/// Past this many lines on either side the modal says "File too large to diff".
pub const MAX_LINES: usize = 5_000;
/// Files bigger than this are never read from disk for a pending diff.
const MAX_READ_BYTES: u64 = 2_000_000;
/// Skip the inline word diff on very long (e.g. minified) lines.
const MAX_INLINE_BYTES: usize = 500;
/// Skip it too when the changed words cover more than this share (percent) of either line: the
/// whole-line tint already says it.
const MAX_INLINE_CHANGED_PERCENT: usize = 60;
/// Time budget of one inline word diff.
const INLINE_TIMEOUT: Duration = Duration::from_millis(5);

pub fn is_code_change(tool: &str) -> bool {
    matches!(
        tool,
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" | "edit_file"
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Same,
    Del,
    Add,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    pub line_no: usize,
    pub text: String,
    pub kind: Kind,
    /// Byte ranges in `text` (on char boundaries) of the words that changed relative to the
    /// paired line, or trailing whitespace on an unpaired added/deleted line; computed once when
    /// the diff is built and emphasized in the diff viewer with visible whitespace.
    pub highlights: Vec<Range<usize>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    /// Section label between edits or hunks.
    Sep(String),
    Pair(Option<Cell>, Option<Cell>),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiffData {
    /// Absolute path of the changed file.
    pub path: PathBuf,
    pub language: &'static str,
    pub rows: Vec<Row>,
    /// Line (in the new text) of the first change; 1 when there is none.
    pub first_changed_line: usize,
    pub too_large: bool,
    /// Add and Del cells, counted before a too-large diff drops its rows.
    pub added: usize,
    pub removed: usize,
}

impl DiffData {
    /// Builds the diff of a code-change tool. `result_json` is the stored `tool_use_result`, when the tool has finished.
    pub fn build(
        tool: &str,
        input_json: &str,
        result_json: Option<&str>,
        cwd: &Path,
    ) -> Option<DiffData> {
        Self::build_with(tool, input_json, result_json, cwd, true)
    }

    /// Like `build` but never reads the file, so line numbers may restart at 1; for counting.
    pub fn build_offline(
        tool: &str,
        input_json: &str,
        result_json: Option<&str>,
        cwd: &Path,
    ) -> Option<DiffData> {
        Self::build_with(tool, input_json, result_json, cwd, false)
    }

    /// The diff of a whole file from `old` to `new` text.
    pub fn from_texts(path: &Path, old: &str, new: &str) -> DiffData {
        let rows = collapse_unchanged(rows_from_text(old, new, 1));
        let too_large = rows.len() > 2 * MAX_LINES;
        let first_changed_line = first_changed(&rows);
        let (added, removed) = count_changes(&rows);
        DiffData {
            language: crate::chat::rich::tool_card::language_from_path(&path.to_string_lossy()),
            path: path.to_path_buf(),
            rows: if too_large { Vec::new() } else { rows },
            first_changed_line,
            too_large,
            added,
            removed,
        }
    }

    /// One diff of several edits to the same file, in order, a `Row::Sep` section per part.
    pub fn merge(mut parts: Vec<DiffData>) -> Option<DiffData> {
        if parts.len() < 2 {
            return parts.pop();
        }
        let total = parts.len();
        let mut merged = DiffData {
            path: parts[0].path.clone(),
            language: parts[0].language,
            first_changed_line: parts[0].first_changed_line,
            ..DiffData::default()
        };
        for (i, p) in parts.into_iter().enumerate() {
            merged.too_large |= p.too_large;
            merged.added += p.added;
            merged.removed += p.removed;
            merged
                .rows
                .push(Row::Sep((crate::i18n::t().workspace.diff_edit_of)(
                    i + 1,
                    total,
                )));
            merged
                .rows
                .extend(p.rows.into_iter().filter(|r| !matches!(r, Row::Sep(_))));
        }
        merged.too_large |= merged.rows.len() > 2 * MAX_LINES;
        if merged.too_large {
            merged.rows.clear();
        }
        Some(merged)
    }

    fn build_with(
        tool: &str,
        input_json: &str,
        result_json: Option<&str>,
        cwd: &Path,
        disk: bool,
    ) -> Option<DiffData> {
        let read = |p: &Path| if disk { read_capped(p) } else { None };
        let input: Value = serde_json::from_str(input_json).ok()?;
        let result: Option<Value> = result_json.and_then(|s| serde_json::from_str(s).ok());
        let key = match tool {
            "NotebookEdit" => "notebook_path",
            "edit_file" => "Path",
            _ => "file_path",
        };
        let path = PathBuf::from(input.get(key)?.as_str()?);
        let abs = if path.is_absolute() {
            path.clone()
        } else {
            cwd.join(&path)
        };
        let patch = result
            .as_ref()
            .and_then(|r| r.get("structuredPatch"))
            .or_else(|| input.get("structuredPatch"))
            .and_then(Value::as_array)
            .filter(|h| !h.is_empty());
        let rows = if let Some(hunks) = patch {
            rows_from_hunks(hunks)
        } else {
            match tool {
                "Edit" => {
                    let old = str_of(&input, "old_string");
                    let start = read(&abs).and_then(|f| start_line(&f, &old)).unwrap_or(1);
                    rows_from_text(&old, &str_of(&input, "new_string"), start)
                }
                "edit_file" => {
                    let old = str_of(&input, "Target");
                    let start = read(&abs).and_then(|f| start_line(&f, &old)).unwrap_or(1);
                    rows_from_text(&old, &str_of(&input, "Replacement"), start)
                }
                "MultiEdit" => multi_edit_rows(&input, read(&abs)),
                "Write" => {
                    let old = match &result {
                        Some(r) => str_of(r, "originalFile"),
                        None => read(&abs).unwrap_or_default(),
                    };
                    rows_from_text(&old, &str_of(&input, "content"), 1)
                }
                "NotebookEdit" => {
                    let old = result
                        .as_ref()
                        .map(|r| str_of(r, "old_source"))
                        .unwrap_or_default();
                    rows_from_text(&old, &str_of(&input, "new_source"), 1)
                }
                _ => return None,
            }
        };
        let too_large = rows.len() > 2 * MAX_LINES;
        let first_changed_line = first_changed(&rows);
        let (added, removed) = count_changes(&rows);
        Some(DiffData {
            language: crate::chat::rich::tool_card::language_from_path(&path.to_string_lossy()),
            path: abs,
            rows: if too_large { Vec::new() } else { rows },
            first_changed_line,
            too_large,
            added,
            removed,
        })
    }
}

fn str_of(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn read_capped(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > MAX_READ_BYTES {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// 1-based line where `needle` starts, only when it occurs exactly once.
pub fn start_line(file: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() || file.matches(needle).count() != 1 {
        return None;
    }
    let at = file.find(needle)?;
    Some(file[..at].matches('\n').count() + 1)
}

fn multi_edit_rows(input: &Value, file: Option<String>) -> Vec<Row> {
    let edits = input
        .get("edits")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let total = edits.len();
    let mut rows = Vec::new();
    for (i, e) in edits.iter().enumerate() {
        let old = str_of(e, "old_string");
        let start = file
            .as_deref()
            .and_then(|f| start_line(f, &old))
            .unwrap_or(1);
        rows.push(Row::Sep((crate::i18n::t().workspace.diff_edit_of)(
            i + 1,
            total,
        )));
        rows.extend(rows_from_text(&old, &str_of(e, "new_string"), start));
    }
    rows
}

/// Unchanged lines kept around each change in a whole-file diff.
const CONTEXT: usize = 3;

/// Replaces long runs of unchanged rows with a `Sep`, so a change deep in a file is on screen.
fn collapse_unchanged(rows: Vec<Row>) -> Vec<Row> {
    let same = |r: &Row| matches!(r, Row::Pair(Some(l), Some(r)) if l.kind == Kind::Same && r.kind == Kind::Same);
    let mut out = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        if !same(&rows[i]) {
            out.push(rows[i].clone());
            i += 1;
            continue;
        }
        let end = (i..rows.len())
            .find(|&j| !same(&rows[j]))
            .unwrap_or(rows.len());
        let keep_head = if i == 0 { 0 } else { CONTEXT };
        let keep_tail = if end == rows.len() { 0 } else { CONTEXT };
        let hidden = (end - i).saturating_sub(keep_head + keep_tail);
        if hidden < 2 {
            out.extend(rows[i..end].iter().cloned());
        } else {
            out.extend(rows[i..i + keep_head].iter().cloned());
            out.push(Row::Sep((crate::i18n::t().workspace.diff_unchanged)(
                hidden,
            )));
            out.extend(rows[end - keep_tail..end].iter().cloned());
        }
        i = end;
    }
    out
}

fn count_changes(rows: &[Row]) -> (usize, usize) {
    let (mut added, mut removed) = (0, 0);
    for cell in rows.iter().flat_map(|r| match r {
        Row::Pair(l, r) => [l, r],
        Row::Sep(_) => [&None, &None],
    }) {
        match cell.as_ref().map(|c| c.kind) {
            Some(Kind::Add) => added += 1,
            Some(Kind::Del) => removed += 1,
            _ => {}
        }
    }
    (added, removed)
}

fn first_changed(rows: &[Row]) -> usize {
    rows.iter()
        .find_map(|r| match r {
            Row::Pair(l, r) => [r, l]
                .into_iter()
                .flatten()
                .find(|c| c.kind != Kind::Same)
                .map(|c| c.line_no),
            Row::Sep(_) => None,
        })
        .unwrap_or(1)
}

fn cell(line_no: usize, text: &str, kind: Kind) -> Cell {
    let text = match kind {
        Kind::Same => text.trim_end_matches(['\n', '\r']),
        // Keep '\r' on changed lines so CRLF-vs-LF differences stay visible.
        Kind::Del | Kind::Add => text.strip_suffix('\n').unwrap_or(text),
    };
    Cell {
        line_no,
        text: text.to_string(),
        kind,
        highlights: Vec::new(),
    }
}

/// Side-by-side rows; `start` is the line number of the first line on both sides.
pub fn rows_from_text(old: &str, new: &str, start: usize) -> Vec<Row> {
    let diff = TextDiff::from_lines(old, new);
    let a = |i: usize| diff.old_slice(i).unwrap_or_default();
    let b = |i: usize| diff.new_slice(i).unwrap_or_default();
    let off = start.saturating_sub(1);
    let dels = |at: usize, n: usize| -> Vec<Cell> {
        (0..n)
            .map(|i| cell(off + at + i + 1, a(at + i), Kind::Del))
            .collect()
    };
    let adds = |at: usize, n: usize| -> Vec<Cell> {
        (0..n)
            .map(|i| cell(off + at + i + 1, b(at + i), Kind::Add))
            .collect()
    };
    let mut rows = Vec::new();
    for op in diff.ops() {
        match *op {
            DiffOp::Equal {
                old_index,
                new_index,
                len,
            } => {
                for i in 0..len {
                    rows.push(Row::Pair(
                        Some(cell(off + old_index + i + 1, a(old_index + i), Kind::Same)),
                        Some(cell(off + new_index + i + 1, b(new_index + i), Kind::Same)),
                    ));
                }
            }
            DiffOp::Delete {
                old_index, old_len, ..
            } => pair_runs(&mut rows, dels(old_index, old_len), Vec::new()),
            DiffOp::Insert {
                new_index, new_len, ..
            } => pair_runs(&mut rows, Vec::new(), adds(new_index, new_len)),
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => pair_runs(
                &mut rows,
                dels(old_index, old_len),
                adds(new_index, new_len),
            ),
        }
    }
    rows
}

/// Aligns a run of removed lines with the run of added lines that replaces it, computing
/// character-level highlights for paired lines and trailing-whitespace highlights for unpaired ones.
fn pair_runs(rows: &mut Vec<Row>, dels: Vec<Cell>, adds: Vec<Cell>) {
    let n = dels.len().max(adds.len());
    let (mut d, mut a) = (dels.into_iter(), adds.into_iter());
    for _ in 0..n {
        let (mut left, mut right) = (d.next(), a.next());
        match (left.as_mut(), right.as_mut()) {
            (Some(l), Some(r)) => {
                // If both sides share a CRLF ending, strip '\r' so only actual CRLF changes show.
                if l.text.ends_with('\r') && r.text.ends_with('\r') {
                    l.text.pop();
                    r.text.pop();
                }
                let (lh, rh) = inline_highlights(&l.text, &r.text);
                l.highlights = lh;
                r.highlights = rh;
            }
            (Some(c), None) | (None, Some(c)) => {
                if c.text.ends_with('\r') {
                    c.text.pop();
                }
                if let Some(ws) = trailing_ws_range(&c.text) {
                    c.highlights.push(ws);
                }
            }
            (None, None) => {}
        }
        rows.push(Row::Pair(left, right));
    }
}

/// Changed byte ranges, by word, for a paired `(old, new)` line; empty when the line is too long
/// or mostly rewritten, since the whole-line tint says it already.
fn inline_highlights(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let none = || {
        (
            trailing_ws_range(old).into_iter().collect(),
            trailing_ws_range(new).into_iter().collect(),
        )
    };
    if old.len() > MAX_INLINE_BYTES || new.len() > MAX_INLINE_BYTES {
        return (Vec::new(), Vec::new());
    }
    let (old_starts, new_starts) = (token_starts(old), token_starts(new));
    let (old_tokens, new_tokens) = (tokens(old, &old_starts), tokens(new, &new_starts));
    let ops = capture_diff_slices_deadline(
        Algorithm::Myers,
        &old_tokens,
        &new_tokens,
        Some(Instant::now() + INLINE_TIMEOUT),
    );
    let (mut old_ranges, mut new_ranges) = (Vec::new(), Vec::new());
    for op in ops.iter().filter(|op| op.tag() != DiffTag::Equal) {
        let (o, n) = (op.old_range(), op.new_range());
        if !o.is_empty() {
            push_range(&mut old_ranges, old_starts[o.start]..old_starts[o.end]);
        }
        if !n.is_empty() {
            push_range(&mut new_ranges, new_starts[n.start]..new_starts[n.end]);
        }
    }
    let covered = |ranges: &[Range<usize>], len: usize| {
        ranges.iter().map(|r| r.len()).sum::<usize>() * 100 > len * MAX_INLINE_CHANGED_PERCENT
    };
    let both_ws_only = old.trim().is_empty() && new.trim().is_empty();
    if !both_ws_only && (covered(&old_ranges, old.len()) || covered(&new_ranges, new.len())) {
        return none();
    }
    (old_ranges, new_ranges)
}

/// Byte offset of every token of `s`, then `s.len()`: token `i` is `s[starts[i]..starts[i + 1]]`.
/// Tokens are a run of word characters (letters, digits, `_`), a run of whitespace, or one
/// punctuation character, so a renamed identifier is one token.
fn token_starts(s: &str) -> Vec<usize> {
    #[derive(PartialEq)]
    enum Class {
        Word,
        Space,
        Other,
    }
    let class = |c: char| {
        if c.is_alphanumeric() || c == '_' {
            Class::Word
        } else if c.is_whitespace() {
            Class::Space
        } else {
            Class::Other
        }
    };
    let mut starts = Vec::new();
    let mut prev = Class::Other;
    for (i, c) in s.char_indices() {
        let cur = class(c);
        if cur == Class::Other || cur != prev {
            starts.push(i);
        }
        prev = cur;
    }
    starts.push(s.len());
    starts
}

fn tokens<'a>(s: &'a str, starts: &[usize]) -> Vec<&'a str> {
    starts.windows(2).map(|w| &s[w[0]..w[1]]).collect()
}

fn push_range(ranges: &mut Vec<Range<usize>>, r: Range<usize>) {
    if r.is_empty() {
        return;
    }
    if let Some(last) = ranges.last_mut() {
        if last.end == r.start {
            last.end = r.end;
            return;
        }
    }
    ranges.push(r);
}

/// Trailing spaces/tabs at the end of a line (including a whitespace-only line).
fn trailing_ws_range(s: &str) -> Option<Range<usize>> {
    let trimmed = s.trim_end_matches([' ', '\t']);
    (trimmed.len() < s.len()).then_some(trimmed.len()..s.len())
}

/// Rows from the CLI's `structuredPatch` (`oldStart`, `newStart`, `lines` prefixed ' ', '-', '+').
pub fn rows_from_hunks(hunks: &[Value]) -> Vec<Row> {
    let mut rows = Vec::new();
    for (i, h) in hunks.iter().enumerate() {
        let num = |k: &str| h.get(k).and_then(Value::as_u64).unwrap_or(1) as usize;
        let (mut old_no, mut new_no) = (num("oldStart"), num("newStart"));
        if hunks.len() > 1 {
            rows.push(Row::Sep((crate::i18n::t().workspace.diff_hunk_of)(
                i + 1,
                hunks.len(),
            )));
        }
        let (mut dels, mut adds) = (Vec::new(), Vec::new());
        let lines = h
            .get("lines")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for line in lines.iter().filter_map(Value::as_str) {
            let (mark, text) = line.split_at(line.chars().next().map_or(0, char::len_utf8));
            match mark {
                "-" => {
                    dels.push(cell(old_no, text, Kind::Del));
                    old_no += 1;
                }
                "+" => {
                    adds.push(cell(new_no, text, Kind::Add));
                    new_no += 1;
                }
                "\\" => {}
                _ => {
                    pair_runs(
                        &mut rows,
                        std::mem::take(&mut dels),
                        std::mem::take(&mut adds),
                    );
                    rows.push(Row::Pair(
                        Some(cell(old_no, text, Kind::Same)),
                        Some(cell(new_no, text, Kind::Same)),
                    ));
                    old_no += 1;
                    new_no += 1;
                }
            }
        }
        pair_runs(&mut rows, dels, adds);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type C<'a> = Option<(usize, &'a str, Kind)>;

    fn pair(r: &Row) -> (C<'_>, C<'_>) {
        let Row::Pair(l, r) = r else {
            panic!("not a pair")
        };
        fn f(c: &Option<Cell>) -> C<'_> {
            c.as_ref().map(|c| (c.line_no, c.text.as_str(), c.kind))
        }
        (f(l), f(r))
    }

    #[test]
    fn text_diff_aligns_replace_and_numbers_from_start() {
        let rows = rows_from_text("a\nb\nc\n", "a\nB\nc\nd\n", 10);
        assert_eq!(rows.len(), 4);
        assert_eq!(
            pair(&rows[0]),
            (Some((10, "a", Kind::Same)), Some((10, "a", Kind::Same)))
        );
        assert_eq!(
            pair(&rows[1]),
            (Some((11, "b", Kind::Del)), Some((11, "B", Kind::Add)))
        );
        assert_eq!(pair(&rows[3]), (None, Some((13, "d", Kind::Add))));
        assert_eq!(first_changed(&rows), 11);
    }

    #[test]
    fn a_whole_file_diff_hides_far_unchanged_lines() {
        let old: String = (1..=100).map(|i| format!("l{i}\n")).collect();
        let new = old.replace("l50\n", "changed\n");
        let d = DiffData::from_texts(Path::new("/w/a.txt"), &old, &new);
        assert_eq!((d.added, d.removed, d.first_changed_line), (1, 1, 50));
        assert!(d.rows.len() < 15, "{}", d.rows.len());
        assert!(matches!(&d.rows[0], Row::Sep(t) if t == "46 unchanged lines"));
    }

    #[test]
    fn pure_delete_leaves_filler_on_the_right() {
        let rows = rows_from_text("x\ny\n", "x\n", 1);
        assert_eq!(pair(&rows[1]), (Some((2, "y", Kind::Del)), None));
    }

    #[test]
    fn hunks_use_real_line_numbers_and_skip_markers() {
        let hunks = vec![json!({
            "oldStart": 5, "newStart": 5, "oldLines": 3, "newLines": 3,
            "lines": [" keep", "-old one", "-old two", "+new one", "\\ No newline at end of file"]
        })];
        let rows = rows_from_hunks(&hunks);
        assert_eq!(rows.len(), 3);
        assert_eq!(
            pair(&rows[0]),
            (Some((5, "keep", Kind::Same)), Some((5, "keep", Kind::Same)))
        );
        assert_eq!(
            pair(&rows[1]),
            (
                Some((6, "old one", Kind::Del)),
                Some((6, "new one", Kind::Add))
            )
        );
        assert_eq!(pair(&rows[2]), (Some((7, "old two", Kind::Del)), None));
    }

    #[test]
    fn two_hunks_get_separators() {
        let h = json!({"oldStart": 1, "newStart": 1, "lines": ["-a", "+b"]});
        let rows = rows_from_hunks(&[h.clone(), h]);
        assert!(matches!(rows[0], Row::Sep(_)));
        assert_eq!(rows.len(), 4);
    }

    #[test]
    fn start_line_requires_a_unique_match() {
        assert_eq!(start_line("a\nb\nc\n", "c"), Some(3));
        assert_eq!(start_line("x\nx\n", "x"), None);
        assert_eq!(start_line("a", "z"), None);
    }

    #[test]
    fn build_prefers_stored_patch_then_falls_back() {
        let input = r#"{"file_path":"/nonexistent/f.rs","old_string":"a","new_string":"b"}"#;
        let patch = r#"{"structuredPatch":[{"oldStart":7,"newStart":7,"lines":["-a","+b"]}]}"#;
        let d = DiffData::build("Edit", input, Some(patch), Path::new("/")).unwrap();
        assert_eq!(d.first_changed_line, 7);
        assert_eq!(d.language, "rust");
        let d = DiffData::build("Edit", input, None, Path::new("/")).unwrap();
        assert_eq!(d.first_changed_line, 1);

        // Pending Codex fileChange approval carries `structuredPatch` on input (no result yet).
        let codex_pending = r#"{"file_path":"/tmp/notes.txt","structuredPatch":[{"oldStart":1,"newStart":1,"lines":[" alpha","-beta","+BETA"," gamma"]}]}"#;
        let d = DiffData::build("Edit", codex_pending, None, Path::new("/")).unwrap();
        assert_eq!((d.added, d.removed), (1, 1));
        assert_eq!(d.first_changed_line, 2);
    }

    #[test]
    fn write_uses_original_file_when_patch_is_empty() {
        let input = r#"{"file_path":"/nonexistent/n.txt","content":"hi\n"}"#;
        let res = r#"{"type":"update","structuredPatch":[],"originalFile":"yo\n"}"#;
        let d = DiffData::build("Write", input, Some(res), Path::new("/")).unwrap();
        assert_eq!(
            pair(&d.rows[0]),
            (Some((1, "yo", Kind::Del)), Some((1, "hi", Kind::Add)))
        );
        let created = r#"{"type":"create","structuredPatch":[],"originalFile":null}"#;
        let d = DiffData::build("Write", input, Some(created), Path::new("/")).unwrap();
        assert_eq!(pair(&d.rows[0]), (None, Some((1, "hi", Kind::Add))));
    }

    #[test]
    fn antigravity_edit_file_uses_its_path_target_and_replacement() {
        assert!(is_code_change("edit_file"));
        let input = r#"{"Path":"/nonexistent/readme.txt","Target":"a sample file","Replacement":"a example file"}"#;
        let d = DiffData::build("edit_file", input, None, Path::new("/")).unwrap();
        assert_eq!(d.path, PathBuf::from("/nonexistent/readme.txt"));
        assert_eq!(d.language, "");
        assert_eq!(
            pair(&d.rows[0]),
            (
                Some((1, "a sample file", Kind::Del)),
                Some((1, "a example file", Kind::Add))
            )
        );
        assert_eq!((d.added, d.removed), (1, 1));
    }

    #[test]
    fn multi_edit_has_one_section_per_edit() {
        let input = r#"{"file_path":"/nonexistent/m.rs","edits":[{"old_string":"a","new_string":"b"},{"old_string":"c","new_string":"d"}]}"#;
        let d = DiffData::build("MultiEdit", input, None, Path::new("/")).unwrap();
        let seps = d.rows.iter().filter(|r| matches!(r, Row::Sep(_))).count();
        assert_eq!(seps, 2);
    }

    #[test]
    fn counts_and_merge_cover_every_edit() {
        let input = r#"{"file_path":"/nonexistent/m.rs","edits":[{"old_string":"a","new_string":"b\nc"},{"old_string":"x\ny","new_string":"z"}]}"#;
        let d = DiffData::build_offline("MultiEdit", input, None, Path::new("/")).unwrap();
        assert_eq!((d.added, d.removed), (3, 3));
        let m = DiffData::merge(vec![d.clone(), d]).unwrap();
        assert_eq!((m.added, m.removed), (6, 6));
        let seps: Vec<_> = m.rows.iter().filter(|r| matches!(r, Row::Sep(_))).collect();
        assert_eq!(seps.len(), 2);
        assert_eq!(m.rows[0], Row::Sep("Edit 1 of 2".into()));
    }

    #[test]
    fn inline_highlights_mark_spaces_tabs_crlf_and_trailing_ws() {
        let d = DiffData::from_texts(Path::new("a.rs"), "foo\r\n  bar\n", "foo \n\tbar\nbaz  \n");
        let Row::Pair(Some(l0), Some(r0)) = &d.rows[0] else {
            panic!("expected paired line 0");
        };
        assert_eq!(l0.text, "foo\r");
        assert_eq!(r0.text, "foo ");
        assert_eq!(l0.highlights, vec![3..4]);
        assert_eq!(r0.highlights, vec![3..4]);

        let Row::Pair(Some(l1), Some(r1)) = &d.rows[1] else {
            panic!("expected paired line 1");
        };
        assert_eq!(l1.highlights, vec![0..2]);
        assert_eq!(r1.highlights, vec![0..1]);

        let Row::Pair(None, Some(r2)) = &d.rows[2] else {
            panic!("expected unpaired added line 2");
        };
        assert_eq!(r2.highlights, vec![3..5]);
    }

    fn marks(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
        let rows = rows_from_text(old, new, 1);
        let Row::Pair(Some(l), Some(r)) = &rows[0] else {
            panic!("expected a paired row")
        };
        (l.highlights.clone(), r.highlights.clone())
    }

    #[test]
    fn a_renamed_identifier_highlights_only_that_word_on_both_sides() {
        let (old, new) = (
            "let total_count = items.len();\n",
            "let item_count = items.len();\n",
        );
        let (l, r) = marks(old, new);
        assert_eq!(l, vec![4..15]);
        assert_eq!(&old[l[0].clone()], "total_count");
        assert_eq!(r, vec![4..14]);
        assert_eq!(&new[r[0].clone()], "item_count");
    }

    #[test]
    fn hunk_pairs_get_word_ranges_too() {
        let hunks = vec![json!({
            "oldStart": 1, "newStart": 1,
            "lines": ["-call(alpha, beta, gamma)", "+call(alpha, delta, gamma)"]
        })];
        let rows = rows_from_hunks(&hunks);
        let Row::Pair(Some(l), Some(r)) = &rows[0] else {
            panic!("expected a paired row")
        };
        assert_eq!(&l.text[l.highlights[0].clone()], "beta");
        assert_eq!(&r.text[r.highlights[0].clone()], "delta");
        assert_eq!((l.highlights.len(), r.highlights.len()), (1, 1));
    }

    #[test]
    fn identical_text_and_unpaired_lines_have_no_word_ranges() {
        assert_eq!(marks("same line\n", "same line\n"), (vec![], vec![]));
        let rows = rows_from_text("keep\n", "keep\nadded line\n", 1);
        let Row::Pair(None, Some(r)) = &rows[1] else {
            panic!("expected an added line")
        };
        assert!(r.highlights.is_empty());
    }

    #[test]
    fn a_fully_rewritten_line_has_no_word_ranges() {
        let (l, r) = marks("alpha beta gamma\n", "one two three four\n");
        assert!(l.is_empty() && r.is_empty());
        // One short word swapped in a short line is most of it.
        let (l, r) = marks("x\n", "y\n");
        assert!(l.is_empty() && r.is_empty());
    }

    #[test]
    fn a_very_long_line_has_no_word_ranges() {
        let long = "word ".repeat(MAX_INLINE_BYTES / 5 + 1);
        let (old, new) = (format!("{long}a\n"), format!("{long}b\n"));
        let (l, r) = marks(&old, &new);
        assert!(l.is_empty() && r.is_empty());
        // The same edit in a line under the cap is highlighted.
        let (l, r) = marks("word word a\n", "word word b\n");
        assert_eq!((l.len(), r.len()), (1, 1));
        assert_eq!((l[0].clone(), r[0].clone()), (10..11, 10..11));
    }

    #[test]
    fn word_ranges_sit_on_char_boundaries_for_non_ascii_text() {
        let (old, new) = (
            "let café = résumé(\"naïve 🎉 ok\");\n",
            "let café = résumé(\"naïve 🚀 ok\");\n",
        );
        let (l, r) = marks(old, new);
        assert_eq!(&old[l[0].clone()], "🎉");
        assert_eq!(&new[r[0].clone()], "🚀");
        let (old, new) = ("let niño = año(1);\n", "let niña = año(1);\n");
        let (l, r) = marks(old, new);
        assert_eq!(&old[l[0].clone()], "niño");
        assert_eq!(&new[r[0].clone()], "niña");
        for (text, ranges) in [(old, &l), (new, &r)] {
            for range in ranges {
                assert!(text.is_char_boundary(range.start) && text.is_char_boundary(range.end));
            }
        }
    }
}
