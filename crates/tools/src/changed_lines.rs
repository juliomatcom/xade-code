//! Formats only the lines of a Markdown text that differ from an earlier version of it.

use std::ops::Range;
use std::time::{Duration, Instant};

use pulldown_cmark::{Event, Options, Parser};
use similar::{capture_diff_slices_deadline, Algorithm, DiffOp};

use crate::{format_markdown, ToolsError};

/// Past this a diff settles for a coarser answer.
const DIFF_BUDGET: Duration = Duration::from_millis(500);
/// The most edits tried one by one when applying them together would change the document.
const MAX_SINGLE_TRIES: usize = 64;

/// The largest text, and the largest part of it around a change, that is formatted; past either the
/// text stays as typed. They hold a save under 10 MB of memory (`tests/memory.rs`).
const MAX_TEXT_BYTES: usize = 220 * 1024;
const MAX_PART_BYTES: usize = 40 * 1024;

/// One formatter edit: these lines of the text become those lines of the formatted text.
struct Edit {
    old: Range<usize>,
    new: Range<usize>,
}

/// Formats the lines of `text` that are not in `before`, leaving every other line byte for byte.
/// An edit that would need an untouched line too (a list's marker, say) is left out, so the
/// document always reads the same. Only the blocks around the change are formatted, so the cost
/// follows the edit and not the file; a very large file or edit is returned as it is.
pub fn format_markdown_changes(before: &str, text: &str) -> Result<String, ToolsError> {
    if text.len() > MAX_TEXT_BYTES {
        return Ok(text.to_owned());
    }
    let (was, now) = (lines(before), lines(text));
    let mut changed = vec![false; now.len()];
    for op in diff(&was, &now) {
        if !matches!(op, DiffOp::Equal { .. }) {
            changed[op.new_range()].fill(true);
        }
    }
    let Some(window) = window(text, &now, &changed) else {
        return Ok(text.to_owned());
    };
    if now[window.clone()].iter().map(|l| l.len()).sum::<usize>() > MAX_PART_BYTES {
        return Ok(text.to_owned());
    }
    let part = format_part(&now[window.clone()], &changed[window.clone()])?;
    Ok([
        now[..window.start].concat(),
        part,
        now[window.end..].concat(),
    ]
    .concat())
}

/// The lines to format: the top-level blocks holding every changed line and one more on each
/// side, whose spacing the change may touch. `None` when no line changed.
fn window(text: &str, now: &[&str], changed: &[bool]) -> Option<Range<usize>> {
    let first = changed.iter().position(|c| *c)?;
    let last = changed.iter().rposition(|c| *c)?;
    // A directive reaches past its own block.
    if text.contains("dprint-ignore") {
        return Some(0..now.len());
    }
    let mut starts = Vec::with_capacity(now.len());
    let mut at = 0;
    for line in now {
        starts.push(at);
        at += line.len();
    }
    let line_of = |byte: usize| starts.partition_point(|s| *s <= byte).saturating_sub(1);
    let (mut start, mut before_start) = (0, 0);
    let (mut end, mut past) = (now.len(), 0);
    let mut depth = 0usize;
    for (event, bytes) in Parser::new_ext(text, Options::all()).into_offset_iter() {
        let top = depth == 0;
        match event {
            Event::Start(_) => depth += 1,
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                continue;
            }
            _ => {}
        }
        if !top {
            continue;
        }
        let line = line_of(bytes.start);
        if line <= first {
            before_start = start;
            start = line;
        }
        if line > last {
            past += 1;
            // The block after the change is in; this next one is not.
            if past == 2 {
                end = line;
                break;
            }
        }
    }
    start = before_start;
    // On its own a leading rule would read as front matter.
    if now[start].trim_end() == "---" {
        start = 0;
    }
    // The blank lines after the last block separate it from what follows.
    while end < now.len() && end > last + 1 && now[end - 1].trim().is_empty() {
        end -= 1;
    }
    Some(start..end)
}

/// Formats the `changed` lines of `now`, whole blocks on their own.
fn format_part(now: &[&str], changed: &[bool]) -> Result<String, ToolsError> {
    let text = now.concat();
    let formatted = format_markdown(&text)?;
    if formatted == text {
        return Ok(text);
    }
    let target = lines(&formatted);
    let edits = edits_on(changed, &diff(now, &target));
    let meaning = meaning(&text);
    let all = apply(now, &target, edits.iter());
    if self::meaning(&all) == meaning {
        return Ok(all);
    }
    let mut kept: Vec<&Edit> = Vec::new();
    for edit in edits.iter().take(MAX_SINGLE_TRIES) {
        kept.push(edit);
        if self::meaning(&apply(now, &target, kept.iter().copied())) != meaning {
            kept.pop();
        }
    }
    Ok(apply(now, &target, kept.into_iter()))
}

fn lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

fn diff(old: &[&str], new: &[&str]) -> Vec<DiffOp> {
    let deadline = Instant::now() + DIFF_BUDGET;
    capture_diff_slices_deadline(Algorithm::Myers, old, new, Some(deadline))
}

/// The formatter's edits that touch only `changed` lines. Lines replaced one for one are separate
/// edits; blank lines added count when a line beside them changed.
fn edits_on(changed: &[bool], ops: &[DiffOp]) -> Vec<Edit> {
    let mut edits = Vec::new();
    for op in ops {
        let (old, new) = (op.old_range(), op.new_range());
        match op {
            DiffOp::Equal { .. } => {}
            DiffOp::Replace { .. } if old.len() == new.len() => {
                edits.extend(
                    old.zip(new)
                        .filter(|(o, _)| changed[*o])
                        .map(|(o, n)| Edit {
                            old: o..o + 1,
                            new: n..n + 1,
                        }),
                );
            }
            DiffOp::Insert { .. } => {
                let above = old.start.checked_sub(1).is_some_and(|i| changed[i]);
                if above || changed.get(old.start) == Some(&true) {
                    edits.push(Edit { old, new });
                }
            }
            DiffOp::Replace { .. } | DiffOp::Delete { .. } => {
                if changed[old.clone()].iter().all(|c| *c) {
                    edits.push(Edit { old, new });
                }
            }
        }
    }
    edits
}

fn apply<'a>(text: &[&str], target: &[&str], edits: impl Iterator<Item = &'a Edit>) -> String {
    let mut out = String::with_capacity(text.iter().map(|l| l.len()).sum());
    let mut at = 0;
    for edit in edits {
        out.extend(text[at..edit.old.start].iter().copied());
        out.extend(target[edit.new.clone()].iter().copied());
        at = edit.old.end;
    }
    out.extend(text[at..].iter().copied());
    out
}

/// What a text says as Markdown: its structure, and its words with runs of whitespace as one.
fn meaning(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut words = String::new();
    for event in Parser::new_ext(text, Options::all()) {
        match event {
            Event::Text(t) => words.push_str(&t),
            Event::SoftBreak => words.push(' '),
            other => {
                push_words(&mut out, &mut words);
                out.push(format!("{other:?}"));
            }
        }
    }
    push_words(&mut out, &mut words);
    out
}

fn push_words(out: &mut Vec<String>, words: &mut String) {
    let text = words.split_whitespace().collect::<Vec<_>>().join(" ");
    if !text.is_empty() {
        out.push(text);
    }
    words.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changes(before: &str, text: &str) -> String {
        format_markdown_changes(before, text).expect("format")
    }

    #[test]
    fn only_changed_lines_are_formatted() {
        let before = "#  Title\n\nOld    words\n\nLast    line\n";
        let text = "#  Title\n\nNew    words\n\nLast    line\n";
        assert_eq!(
            changes(before, text),
            "#  Title\n\nNew words\n\nLast    line\n"
        );
        assert_eq!(changes(text, text), text, "nothing changed");
        assert_eq!(
            changes("", text),
            format_markdown(text).unwrap(),
            "a new file"
        );
        assert_eq!(
            changes(before, "#  Title\n\nLast    line\n"),
            "#  Title\n\nLast    line\n",
            "lines taken out format nothing"
        );
    }

    #[test]
    fn line_endings_and_a_missing_last_one_are_kept_to_changed_lines() {
        assert_eq!(
            changes("a    b\r\n\r\nc\r\n", "a    b\r\n\r\nc    d\r\n"),
            "a    b\r\n\r\nc d\r\n"
        );
        assert_eq!(changes("a\n\nend", "a    b\n\nend"), "a b\n\nend");
        assert_eq!(changes("a\n\n", "a\n\nend"), "a\n\nend\n");
    }

    #[test]
    fn a_list_is_not_split_by_a_new_marker() {
        let before = "* one\n* two\n* three\n";
        let text = "* one\n* 2    two\n* three\n";
        assert_eq!(changes(before, text), text);
        let all = "* one    1\n* two    2\n";
        assert_eq!(changes("", all), "- one 1\n- two 2\n");
    }

    #[test]
    fn a_blank_line_is_added_beside_a_new_heading_only() {
        let before = "# A\ntext\n\nmore\n";
        let text = "# A\ntext\n\n## B\nmore\n";
        assert_eq!(changes(before, text), "# A\ntext\n\n## B\n\nmore\n");
    }

    #[test]
    fn conflict_markers_the_user_did_not_type_stay() {
        let before = "<<<<<<< a\nmine\n=======\ntheirs\n>>>>>>> b\n";
        let text = "<<<<<<< a\nmine    now\n=======\ntheirs\n>>>>>>> b\n";
        let out = changes(before, text);
        assert!(out.contains("\n=======\n"), "{out:?}");
    }

    #[test]
    fn tables_stay_as_written() {
        let text = "#  T\n\n|a|b|\n|--|--|\n|1|2    x|\n";
        assert_eq!(changes("", text), "# T\n\n|a|b|\n|--|--|\n|1|2    x|\n");
    }

    #[test]
    fn an_edit_between_others_reads_as_in_the_whole_file() {
        // Every block edited in turn, in a text with each kind of block: the rest never moves.
        let blocks = [
            "---\ntitle:   x\n---\n",
            "Title\n=====\n",
            "* a\n* b\n\n  more    text\n",
            "1) x\n2) y\n",
            "---\n",
            "> quote    here\n",
            "```sh\nls    -la\n```\n",
            "| a|b |\n|--|--|\n| 1|2 |\n",
            "text    with *x*  \nsecond [r]\n",
            "[r]: http://x.y\n",
        ];
        let before = blocks.join("\n");
        for i in 0..=blocks.len() {
            let mut edited: Vec<&str> = blocks.to_vec();
            edited.insert(i, "A    new *paragraph*   here\n");
            // Front matter is only that at the top.
            if i == 0 {
                continue;
            }
            let text = edited.join("\n");
            let out = changes(&before, &text);
            let want = text.replace("A    new *paragraph*   here", "A new _paragraph_ here");
            assert_eq!(out, want, "inserted at {i}");
            assert_eq!(changes(&before, &out), out, "stable at {i}");
        }
    }

    #[test]
    fn a_huge_edit_stays_as_typed() {
        let edit = "Some    words\n\n".repeat(MAX_PART_BYTES / 10);
        assert_eq!(changes("", &edit), edit);
    }

    #[test]
    fn extra_blank_lines_never_join_blocks() {
        let before = "- a\n\npara\n\nend\n";
        let out = changes(before, "- a\n\n\n\npara\n\nend\n");
        assert_eq!(meaning(&out), meaning(before), "{out:?}");
        assert!(out.contains("- a\n\n"), "{out:?}");
    }
}
