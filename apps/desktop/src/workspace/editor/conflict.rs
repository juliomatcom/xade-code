//! Git merge conflict blocks in a file's text, and resolving one of them.

use std::ops::Range;

use super::MAX_FILE_BYTES;

/// One `<<<<<<<` … `=======` … `>>>>>>>` block, as byte ranges of the text it was parsed from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    /// The whole block, markers included, up to the end of the `>>>>>>>` line.
    pub range: Range<usize>,
    /// The lines between `<<<<<<<` and `|||||||` (diff3 base) or `=======`: the HEAD side.
    pub current: Range<usize>,
    /// The lines between `=======` and `>>>>>>>`.
    pub incoming: Range<usize>,
}

/// Which side of a block replaces it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Current,
    Incoming,
    Both,
}

/// Whether `line` (without its line ending) is the 7-char `marker`, alone or followed by a space.
fn is_marker(line: &str, marker: &str) -> bool {
    line.strip_prefix(marker)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
}

enum State {
    Idle,
    /// Inside the current side, since the `<<<<<<<` line at `start`.
    Current {
        start: usize,
        from: usize,
    },
    /// Inside a diff3 base section; the current side was `current`.
    Base {
        start: usize,
        current: Range<usize>,
    },
    /// Inside the incoming side.
    Incoming {
        start: usize,
        current: Range<usize>,
        from: usize,
    },
    /// Inside a nested block, ignored until its markers balance out.
    Nested(usize),
}

/// The well-formed conflict blocks of `text`, in order. Unterminated, out-of-order and nested
/// blocks are left out; a text without `<<<<<<<`, or larger than a file Xade opens, has none.
pub fn parse(text: &str) -> Vec<Block> {
    if text.len() as u64 > MAX_FILE_BYTES || !text.contains("<<<<<<<") {
        return Vec::new();
    }
    let mut blocks = Vec::new();
    let mut state = State::Idle;
    let mut at = 0;
    for raw in text.split_inclusive('\n') {
        let (start, next) = (at, at + raw.len());
        at = next;
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        let line = line.strip_suffix('\r').unwrap_or(line);
        let open = is_marker(line, "<<<<<<<");
        let base = is_marker(line, "|||||||");
        let split = line == "=======";
        let close = is_marker(line, ">>>>>>>");
        state = match state {
            State::Idle if open => State::Current { start, from: next },
            State::Idle => State::Idle,
            State::Nested(depth) if open => State::Nested(depth + 1),
            State::Nested(depth) if close => match depth - 1 {
                0 => State::Idle,
                depth => State::Nested(depth),
            },
            nested @ State::Nested(_) => nested,
            State::Current { .. } | State::Base { .. } | State::Incoming { .. } if open => {
                State::Nested(2)
            }
            State::Current { start: s, from } if base => State::Base {
                start: s,
                current: from..start,
            },
            State::Current { start: s, from } if split => State::Incoming {
                start: s,
                current: from..start,
                from: next,
            },
            State::Base { start: s, current } if split => State::Incoming {
                start: s,
                current,
                from: next,
            },
            State::Incoming {
                start: s,
                current,
                from,
            } if close => {
                blocks.push(Block {
                    range: s..next,
                    current,
                    incoming: from..start,
                });
                State::Idle
            }
            // A marker out of order: the block is malformed.
            State::Current { .. } | State::Base { .. } | State::Incoming { .. }
                if base || split || close =>
            {
                State::Idle
            }
            open_block => open_block,
        };
    }
    blocks
}

/// The text that replaces `block` for `choice`. A block that ends the file without a final line
/// ending gives text without one too, so the file keeps that.
pub fn replacement(text: &str, block: &Block, choice: Choice) -> String {
    let current = &text[block.current.clone()];
    let incoming = &text[block.incoming.clone()];
    let mut out = match choice {
        Choice::Current => current.to_owned(),
        Choice::Incoming => incoming.to_owned(),
        Choice::Both => format!("{current}{incoming}"),
    };
    if block.range.end == text.len() && !text.ends_with('\n') {
        if out.ends_with("\r\n") {
            out.truncate(out.len() - 2);
        } else if out.ends_with('\n') {
            out.pop();
        }
    }
    out
}

/// `text` with `block` replaced for `choice`.
#[cfg(test)]
pub fn resolve(text: &str, block: &Block, choice: Choice) -> String {
    let mut out = text.to_owned();
    out.replace_range(block.range.clone(), &replacement(text, block, choice));
    out
}

/// A block with its char positions, which the text box and its galley count in.
#[derive(Clone, Debug)]
pub struct Located {
    pub block: Block,
    /// Char index of the `<<<<<<<` line's start.
    pub start: usize,
    /// Char index just past the block.
    pub end: usize,
    /// Chars of the `<<<<<<<` line and the current side, up to the next marker.
    pub current: Range<usize>,
    /// Chars of the `=======` line's end through the `>>>>>>>` line.
    pub incoming: Range<usize>,
}

/// The blocks of an editor's text, parsed again only when its revision changes.
#[derive(Default)]
pub struct Conflicts {
    key: Option<(u64, usize)>,
    blocks: Vec<Located>,
}

impl Conflicts {
    /// The blocks of `text` at `revision`.
    pub fn of(&mut self, text: &str, revision: u64) -> &[Located] {
        let key = (revision, text.len());
        if self.key != Some(key) {
            self.key = Some(key);
            self.blocks = locate(text, parse(text));
        }
        &self.blocks
    }
}

/// Adds char positions to `blocks`, counting the text once.
fn locate(text: &str, blocks: Vec<Block>) -> Vec<Located> {
    let (mut byte, mut chars) = (0, 0);
    let mut char_at = |b: usize| {
        chars += text[byte..b].chars().count();
        byte = b;
        chars
    };
    blocks
        .into_iter()
        .map(|block| {
            let start = char_at(block.range.start);
            let current_end = char_at(block.current.end);
            let incoming_start = char_at(block.incoming.start);
            let end = char_at(block.range.end);
            Located {
                start,
                end,
                current: start..current_end,
                // The `=======` line is left untinted: from the incoming side on.
                incoming: incoming_start..end,
                block,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(text: &str) -> Block {
        let blocks = parse(text);
        assert_eq!(blocks.len(), 1, "{text:?}");
        blocks.into_iter().next().unwrap()
    }

    #[test]
    fn text_without_markers_has_no_blocks() {
        assert!(parse("").is_empty());
        assert!(parse("fn main() {}\n=======\n>>>>>>> x\n").is_empty());
    }

    #[test]
    fn finds_two_blocks_and_resolves_each_side() {
        let text =
            "a\n<<<<<<< HEAD\nb\n=======\nc\n>>>>>>> topic\nd\n<<<<<<<\ne\n=======\n>>>>>>>\n";
        let blocks = parse(text);
        assert_eq!(blocks.len(), 2);
        assert_eq!(&text[blocks[0].current.clone()], "b\n");
        assert_eq!(&text[blocks[0].incoming.clone()], "c\n");
        assert_eq!(&text[blocks[1].current.clone()], "e\n");
        assert_eq!(&text[blocks[1].incoming.clone()], "");
        assert_eq!(
            resolve(text, &blocks[0], Choice::Current),
            "a\nb\nd\n<<<<<<<\ne\n=======\n>>>>>>>\n"
        );
        assert_eq!(
            resolve(text, &blocks[1], Choice::Incoming),
            "a\n<<<<<<< HEAD\nb\n=======\nc\n>>>>>>> topic\nd\n"
        );
    }

    #[test]
    fn a_diff3_base_section_is_left_out_of_every_choice() {
        let text = "<<<<<<< HEAD\nours\n||||||| base\nold\n=======\ntheirs\n>>>>>>> b\nend\n";
        let block = one(text);
        assert_eq!(resolve(text, &block, Choice::Current), "ours\nend\n");
        assert_eq!(resolve(text, &block, Choice::Incoming), "theirs\nend\n");
        assert_eq!(resolve(text, &block, Choice::Both), "ours\ntheirs\nend\n");
    }

    #[test]
    fn crlf_line_endings_are_kept() {
        let text = "x\r\n<<<<<<< HEAD\r\nours\r\n=======\r\ntheirs\r\n>>>>>>> b\r\ny\r\n";
        let block = one(text);
        assert_eq!(
            resolve(text, &block, Choice::Both),
            "x\r\nours\r\ntheirs\r\ny\r\n"
        );
    }

    #[test]
    fn a_block_at_the_end_keeps_whether_the_file_ends_with_a_newline() {
        let with = "a\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> b\n";
        assert_eq!(resolve(with, &one(with), Choice::Incoming), "a\ntheirs\n");
        let without = "a\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> b";
        assert_eq!(
            resolve(without, &one(without), Choice::Incoming),
            "a\ntheirs"
        );
        assert_eq!(
            resolve(without, &one(without), Choice::Both),
            "a\nours\ntheirs"
        );
        let crlf = "a\r\n<<<<<<< HEAD\r\nours\r\n=======\r\ntheirs\r\n>>>>>>> b";
        assert_eq!(resolve(crlf, &one(crlf), Choice::Current), "a\r\nours");
    }

    #[test]
    fn malformed_unterminated_and_nested_blocks_are_ignored() {
        // No separator.
        assert!(parse("<<<<<<< HEAD\na\n>>>>>>> b\n").is_empty());
        // Unterminated.
        assert!(parse("<<<<<<< HEAD\na\n=======\nb\n").is_empty());
        // Two separators.
        assert!(parse("<<<<<<< HEAD\na\n=======\nb\n=======\nc\n>>>>>>> x\n").is_empty());
        // A longer run is not a marker.
        assert!(parse("<<<<<<<< HEAD\na\n=======\nb\n>>>>>>> x\n").is_empty());
        // Nested: neither block counts, and the text after them still does.
        let nested =
            "<<<<<<< HEAD\n<<<<<<< inner\na\n=======\nb\n>>>>>>> x\n=======\nc\n>>>>>>> y\n\
                      <<<<<<< HEAD\nd\n=======\ne\n>>>>>>> z\n";
        let blocks = parse(nested);
        assert_eq!(blocks.len(), 1);
        assert_eq!(&nested[blocks[0].current.clone()], "d\n");
        // A malformed block does not hide a good one after it.
        let after = "<<<<<<< HEAD\na\n>>>>>>> b\n<<<<<<< HEAD\nc\n=======\nd\n>>>>>>> e\n";
        assert_eq!(&after[one(after).incoming.clone()], "d\n");
    }

    #[test]
    fn char_positions_count_multibyte_text() {
        let text = "é\n<<<<<<< HEAD\nñ\n=======\nü\n>>>>>>> b\n";
        let mut conflicts = Conflicts::default();
        let blocks = conflicts.of(text, 1);
        assert_eq!(blocks.len(), 1);
        let b = &blocks[0];
        assert_eq!(b.start, 2);
        assert_eq!(b.end, text.chars().count());
        let chars: Vec<char> = text.chars().collect();
        let incoming: String = chars[b.incoming.clone()].iter().collect();
        assert_eq!(incoming, "ü\n>>>>>>> b\n");
    }
}
