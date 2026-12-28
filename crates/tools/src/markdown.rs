//! Markdown: YAML frontmatter (only with a closing `---`) and offline relative local links.

use std::path::Path;

use pulldown_cmark::{Event, Options, Parser, Tag};

use crate::{lexical_normalize, Finding, LineIndex, Pos};

pub(crate) fn check(root: &Path, abs_path: &Path, text: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    let frontmatter = frontmatter(text);
    if let Some(meta) = &frontmatter {
        let yaml = text[meta.content_start..meta.content_end].trim_end_matches(['\r', '\n']);
        findings.extend(crate::yaml::check_with_offset(yaml, 1));
    }
    let link_skip_end = frontmatter.as_ref().map_or(0, |meta| meta.end);
    let parent = abs_path.parent().unwrap_or(root);
    let line_index = LineIndex::new(text);
    let mut previous_position: Option<(usize, Pos)> = None;
    for (event, range) in Parser::new_ext(text, Options::ENABLE_FOOTNOTES).into_offset_iter() {
        if range.start < link_skip_end {
            continue;
        }
        match event {
            Event::Start(Tag::Link { dest_url, .. })
            | Event::Start(Tag::Image { dest_url, .. }) => {
                if let Some(message) = broken_link(root, parent, dest_url.as_ref()) {
                    let pos = line_index.position(range.start, previous_position);
                    previous_position = Some((range.start, pos));
                    findings.push(Finding::at(pos, message));
                }
            }
            _ => {}
        }
    }
    findings
}

struct Frontmatter {
    content_start: usize,
    content_end: usize,
    end: usize,
}

fn frontmatter(text: &str) -> Option<Frontmatter> {
    let first = line_at(text, 0)?;
    let first_content = first
        .content
        .strip_prefix('\u{feff}')
        .unwrap_or(first.content);
    if first_content != "---" {
        return None;
    }
    let mut offset = first.end;
    while offset < text.len() {
        let line = line_at(text, offset)?;
        if line.content == "---" {
            return Some(Frontmatter {
                content_start: first.end,
                content_end: line.start,
                end: line.end,
            });
        }
        offset = line.end;
    }
    None
}

struct LineAt<'a> {
    start: usize,
    end: usize,
    content: &'a str,
}

fn line_at(text: &str, start: usize) -> Option<LineAt<'_>> {
    if start >= text.len() {
        return None;
    }
    let newline = text[start..].find('\n').map(|index| start + index);
    let end = newline.map_or(text.len(), |index| index + 1);
    let raw = &text[start..end];
    let content = raw.trim_end_matches('\n').trim_end_matches('\r');
    Some(LineAt {
        start,
        end,
        content,
    })
}

fn broken_link(root: &Path, parent: &Path, target: &str) -> Option<String> {
    if target.is_empty() || target.starts_with('/') || target.starts_with('\\') {
        return None;
    }
    if has_scheme(target) {
        return None;
    }
    let path_part = target.split(['?', '#']).next().unwrap_or(target);
    if path_part.is_empty() {
        return None;
    }
    let decoded = percent_decode(path_part);
    if decoded.is_empty() || decoded.starts_with('/') || decoded.starts_with('\\') {
        return None;
    }
    let joined = lexical_normalize(&parent.join(&decoded));
    if !joined.starts_with(root) {
        return None;
    }
    match std::fs::metadata(&joined) {
        Ok(_) => {
            if let Ok(canonical) = std::fs::canonicalize(&joined) {
                if !canonical.starts_with(root) {
                    return None;
                }
            }
            None
        }
        Err(_) => Some(format!("broken local link: {decoded}")),
    }
}

fn has_scheme(target: &str) -> bool {
    let Some(colon) = target.find(':') else {
        return false;
    };
    let prefix = &target[..colon];
    if prefix.is_empty() {
        return false;
    }
    if prefix.contains(['/', '?', '#']) {
        return false;
    }
    let mut chars = prefix.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_alphabetic());
    first_ok && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2])) {
                out.push((high << 4) | low);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
