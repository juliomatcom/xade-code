//! Turns file paths in message markdown into links that open the file in Xade Code's editor.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use egui_commonmark::CommonMarkCache;
use pulldown_cmark::utils::TextMergeWithOffset;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use uuid::Uuid;

use super::markdown::markdown_with_find;
use crate::workspace::find::ChatFind;

/// Link destinations with this prefix are link hooks, never URLs.
const SCHEME: &str = "xade-file:";

/// A file link clicked in chat: the file, and the line it names (`a.rs:12`, `#L12`), 1-based.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatLink {
    pub path: PathBuf,
    pub line: Option<usize>,
}

impl ChatLink {
    fn new(path: PathBuf, line: Option<usize>) -> Self {
        Self { path, line }
    }
}

struct Linked {
    text: String,
    /// `(link destination in markdown, what it opens)` for every hooked file link.
    hooks: Vec<(String, ChatLink)>,
}

/// Linked markdown per message, so paths are checked on disk once, not every frame.
#[derive(Default)]
pub struct PathLinks {
    linked: HashMap<(Uuid, usize, usize), Linked>,
}

impl PathLinks {
    /// Forgets the messages `ids` (erased by a rewind).
    pub fn forget(&mut self, ids: &std::collections::HashSet<Uuid>) {
        self.linked.retain(|(id, _, _), _| !ids.contains(id));
    }

    /// Renders `text` (message `id`) with existing file paths as links; returns a clicked link.
    pub fn markdown(
        &mut self,
        ui: &mut egui::Ui,
        cache: &mut CommonMarkCache,
        cwd: &Path,
        id: Uuid,
        text: &str,
        find: Option<&mut ChatFind>,
    ) -> Option<ChatLink> {
        self.markdown_block(ui, cache, cwd, (id, 0), text, find)
    }

    /// Like `markdown`, for one of the several blocks a message is drawn as; `block` tells them
    /// apart.
    pub fn markdown_block(
        &mut self,
        ui: &mut egui::Ui,
        cache: &mut CommonMarkCache,
        cwd: &Path,
        (id, block): (Uuid, usize),
        text: &str,
        find: Option<&mut ChatFind>,
    ) -> Option<ChatLink> {
        let key = (id, block, text.len());
        let linked = self.linked.entry(key).or_insert_with(|| {
            let (text, hooks) = linkify(text, cwd, |p| {
                crate::workspace::scope::may_read(p, cwd) && p.is_file()
            });
            Linked { text, hooks }
        });
        // The hooks live only while this block draws: every viewer walks all of the cache's
        // hooks, so hooks left behind made each block cost more the longer the chat.
        for (dest, _) in &linked.hooks {
            cache.add_link_hook(dest.clone());
        }
        markdown_with_find(ui, cache, (id, block), &linked.text, find);
        let mut clicked = None;
        for (dest, link) in &linked.hooks {
            if cache.remove_link_hook(dest) == Some(true) {
                clicked = Some(link.clone());
            }
        }
        clicked
    }
}

/// Rewrites plain-text and inline-code paths that `exists` accepts (resolved against `cwd`)
/// into links, and hooks markdown links to local files so they open in Xade Code's editor instead of
/// the system browser: every absolute one, and relative ones that `exists` accepts.
fn linkify(
    text: &str,
    cwd: &Path,
    exists: impl Fn(&Path) -> bool,
) -> (String, Vec<(String, ChatLink)>) {
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut seen: HashMap<String, Option<PathBuf>> = HashMap::new();
    let mut resolve = |token: &str| -> Option<PathBuf> {
        seen.entry(token.to_string())
            .or_insert_with(|| {
                let path = candidate(token, cwd)?;
                exists(&path).then_some(path)
            })
            .clone()
    };
    // (source range, link text, destination, what it opens when hooked)
    let mut edits: Vec<(Range<usize>, String, String, Option<ChatLink>)> = Vec::new();
    let mut hooks: Vec<(String, ChatLink)> = Vec::new();
    let mut push_hook = |dest: String, link: ChatLink| {
        if !hooks.iter().any(|(d, _)| d == &dest) {
            hooks.push((dest, link));
        }
    };
    let mut skip = 0usize;
    for (event, range) in TextMergeWithOffset::new(Parser::new_ext(text, opts).into_offset_iter()) {
        match event {
            Event::Start(Tag::Link { dest_url, .. }) => {
                if skip == 0 {
                    // A click is the user's own action, so an absolute file link needs no
                    // check: the browser could not open it, and the editor reports a bad path.
                    let link = link_dest(&dest_url, cwd)
                        .filter(|l| is_absolute_link(&dest_url, &l.path) || exists(&l.path));
                    if let Some(link) = link {
                        push_hook(dest_url.into_string(), link);
                    }
                }
                skip += 1;
            }
            Event::Start(Tag::CodeBlock(_) | Tag::Image { .. }) | Event::Start(Tag::HtmlBlock) => {
                skip += 1;
            }
            Event::End(TagEnd::CodeBlock | TagEnd::Link | TagEnd::Image | TagEnd::HtmlBlock) => {
                skip = skip.saturating_sub(1);
            }
            Event::Code(code) if skip == 0 => {
                let (token, line) = split_line_suffix(code.trim());
                if token.contains(char::is_whitespace) {
                    continue;
                }
                if let Some(path) = resolve(token) {
                    let label = text[range.clone()].to_string();
                    let d = dest(&path, line);
                    edits.push((range, label, d, Some(ChatLink::new(path, line))));
                }
            }
            // Only text that is its own source, so byte offsets map 1:1.
            Event::Text(t) if skip == 0 && text.get(range.clone()) == Some(&*t) => {
                for (start, word) in words(&t) {
                    let (lead, core) = trim_punct(word);
                    if is_url(core) {
                        let at = range.start + start + lead;
                        edits.push((at..at + core.len(), escape(core), core.to_string(), None));
                        continue;
                    }
                    let (token, line) = split_line_suffix(core);
                    if let Some(path) = resolve(token) {
                        let at = range.start + start + lead;
                        let d = dest(&path, line);
                        // The whole `a.rs:12` is the link, so a click anywhere on it counts.
                        edits.push((
                            at..at + core.len(),
                            escape(core),
                            d,
                            Some(ChatLink::new(path, line)),
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (range, label, dest, link) in edits {
        if range.start < at {
            continue;
        }
        out.push_str(&text[at..range.start]);
        out.push_str(&format!("[{label}](<{dest}>)"));
        // Web links open in the browser by themselves; only file links are hooks.
        if let Some(link) = link {
            push_hook(dest, link);
        }
        at = range.end;
    }
    out.push_str(&text[at..]);
    (out, hooks)
}

/// Resolves an existing markdown link destination (`file://` URL or relative/absolute local path,
/// with optional `#L...` fragment or `:line` suffix) to the file and line it names. Returns
/// `None` for web URLs or any other scheme.
fn link_dest(dest_url: &str, cwd: &Path) -> Option<ChatLink> {
    let (raw, fragment) = match dest_url.split_once('#') {
        Some((raw, fragment)) => (raw.trim(), Some(fragment)),
        None => (dest_url.trim(), None),
    };
    if raw.is_empty() {
        return None;
    }
    let fragment_line = fragment.and_then(fragment_line);
    if let Some(rest) = raw
        .strip_prefix("file://localhost")
        .or_else(|| raw.strip_prefix("file://"))
    {
        let decoded = percent_decode(rest);
        let (stripped, line) = split_line_suffix(&decoded);
        let path_str = match stripped.as_bytes() {
            // Windows file URL: `file:///C:/...` -> `C:/...`
            [b'/', drive, b':', ..] if drive.is_ascii_alphabetic() => &stripped[1..],
            _ => stripped,
        };
        return (!path_str.is_empty())
            .then(|| ChatLink::new(PathBuf::from(path_str), line.or(fragment_line)));
    }
    if raw.contains("://") || raw.starts_with("mailto:") {
        return None;
    }
    let decoded = percent_decode(raw);
    let (token, line) = split_line_suffix(&decoded);
    if token.is_empty() {
        return None;
    }
    let line = line.or(fragment_line);
    if let Some(rest) = token.strip_prefix("~/") {
        return dirs::home_dir().map(|h| ChatLink::new(h.join(rest), line));
    }
    Some(ChatLink::new(cwd.join(token), line))
}

/// Whether a link destination names a file by its full path (`file://`, `~/` or absolute), not one
/// relative to the session folder. Network shares are not: opening one signs in to its server.
fn is_absolute_link(dest_url: &str, path: &Path) -> bool {
    let dest = dest_url.trim();
    let written =
        dest.starts_with("file://") || dest.starts_with("~/") || Path::new(dest).is_absolute();
    let shared = path.to_string_lossy();
    written && path.is_absolute() && !shared.starts_with("//") && !shared.starts_with("\\\\")
}

/// The line a `#L12`, `#L12-L20` or `#L12C3` fragment names; `None` for any other fragment.
fn fragment_line(fragment: &str) -> Option<usize> {
    let digits = fragment.strip_prefix('L')?;
    line_number(digits)
}

/// The leading number of `s` as a 1-based line; `0` and non-numbers are no line.
fn line_number(s: &str) -> Option<usize> {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    s[..end].parse().ok().filter(|&n| n > 0)
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// A bare web address; the viewer opens its link in the default browser.
fn is_url(token: &str) -> bool {
    (token.starts_with("https://") || token.starts_with("http://"))
        && token.len() > 8
        && !token.contains(['<', '>', '`'])
}

/// The path a token names, when it looks like one; never touches the disk.
fn candidate(token: &str, cwd: &Path) -> Option<PathBuf> {
    let looks_like_path = (token.contains('/') || token.contains('.'))
        && !token.contains("://")
        && !token
            .chars()
            .any(|c| matches!(c, '<' | '>' | '[' | ']' | '\\' | '&' | '`'))
        && token.chars().any(char::is_alphanumeric)
        && token.len() <= 1024;
    if !looks_like_path {
        return None;
    }
    if let Some(rest) = token.strip_prefix("~/") {
        return dirs::home_dir().map(|h| h.join(rest));
    }
    Some(cwd.join(token))
}

/// The hook of a link: the line is part of it, so `a.rs:10` and `a.rs:200` in one message are two
/// hooks and a click on one never opens the other.
fn dest(path: &Path, line: Option<usize>) -> String {
    match line {
        Some(n) => format!("{SCHEME}{}#L{n}", path.display()),
        None => format!("{SCHEME}{}", path.display()),
    }
}

/// Backslash-escapes markdown punctuation so link text renders as typed.
fn escape(token: &str) -> String {
    let mut s = String::with_capacity(token.len());
    for c in token.chars() {
        if matches!(c, '*' | '_' | '~' | '|') {
            s.push('\\');
        }
        s.push(c);
    }
    s
}

/// Whitespace-separated words with their byte offsets.
fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.split(char::is_whitespace)
        .filter(|w| !w.is_empty())
        .map(move |w| (w.as_ptr() as usize - text.as_ptr() as usize, w))
}

/// Drops quotes, brackets and sentence punctuation around a word; returns the bytes cut in front.
fn trim_punct(word: &str) -> (usize, &str) {
    let lead = |c: char| matches!(c, '"' | '\'' | '(' | '[' | '{' | '<');
    let trail = |c: char| {
        matches!(
            c,
            '"' | '\'' | ')' | ']' | '}' | '>' | ',' | ';' | ':' | '.' | '!' | '?'
        )
    };
    let core = word.trim_start_matches(lead);
    let cut = word.len() - core.len();
    (cut, core.trim_end_matches(trail))
}

/// `src/a.rs:12`, `src/a.rs:12:4` and `src/a.rs:12-20` name `src/a.rs` and line 12 (`:0` is no
/// line).
fn split_line_suffix(token: &str) -> (&str, Option<usize>) {
    let mut t = token;
    let mut line = None;
    for _ in 0..2 {
        match t.rsplit_once(':') {
            Some((head, n)) if is_line_segment(n) => {
                line = line_number(n);
                t = head;
            }
            _ => break,
        }
    }
    (t, line)
}

/// `12` or a range `12-20`.
fn is_line_segment(s: &str) -> bool {
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    match s.split_once('-') {
        Some((a, b)) => digits(a) && digits(b),
        None => digits(s),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn run(text: &str) -> (String, Vec<(String, ChatLink)>) {
        let files = [
            "/w/src/main.rs",
            "/w/Cargo.toml",
            "/abs/x.md",
            "/w/my_mod.rs",
            "/w/my file.md",
        ];
        linkify(text, Path::new("/w"), |p| {
            files.iter().any(|f| Path::new(f) == p)
        })
    }

    fn link(path: &str, line: Option<usize>) -> ChatLink {
        ChatLink::new(PathBuf::from(path), line)
    }

    #[test]
    fn bare_web_addresses_become_links_without_file_hooks() {
        let (out, hooks) = run("Open (https://example.com/a?b=1), then src/main.rs.");
        assert_eq!(
            out,
            "Open ([https://example.com/a?b=1](<https://example.com/a?b=1>)), then [src/main.rs](<xade-file:/w/src/main.rs>)."
        );
        assert_eq!(
            hooks,
            vec![(
                "xade-file:/w/src/main.rs".to_string(),
                link("/w/src/main.rs", None)
            )]
        );
    }

    #[test]
    fn links_existing_paths_in_text_and_inline_code() {
        let (out, hooks) = run("See src/main.rs:12, `Cargo.toml` and (/abs/x.md).");
        assert_eq!(
            out,
            "See [src/main.rs:12](<xade-file:/w/src/main.rs#L12>), [`Cargo.toml`](<xade-file:/w/Cargo.toml>) and ([/abs/x.md](<xade-file:/abs/x.md>))."
        );
        assert_eq!(hooks.len(), 3);
        assert_eq!(hooks[0].0, "xade-file:/w/src/main.rs#L12");
        assert_eq!(hooks[0].1, link("/w/src/main.rs", Some(12)));
    }

    #[test]
    fn a_line_comes_from_a_colon_suffix_a_range_or_an_l_fragment() {
        let cases = [
            ("src/main.rs:137", Some(137)),
            ("src/main.rs:42:10", Some(42)),
            ("src/main.rs:10-20", Some(10)),
            ("src/main.rs:0", None),
            ("src/main.rs", None),
        ];
        for (token, line) in cases {
            // Plain text and inline code read the same.
            for text in [format!("see {token} now"), format!("see `{token}` now")] {
                let (_, hooks) = run(&text);
                assert_eq!(hooks.len(), 1, "{text}");
                assert_eq!(hooks[0].1, link("/w/src/main.rs", line), "{text}");
            }
        }
        let md = [
            ("file:///w/src/main.rs#L137", Some(137)),
            ("file:///w/src/main.rs#L137-L145", Some(137)),
            ("file:///w/src/main.rs#L12C3", Some(12)),
            ("file:///w/src/main.rs#L0", None),
            ("file:///w/src/main.rs#top", None),
            ("file:///w/src/main.rs:88", Some(88)),
            ("src/main.rs:137", Some(137)),
            ("src/main.rs#L7", Some(7)),
        ];
        for (dest, line) in md {
            let (out, hooks) = run(&format!("[x]({dest})"));
            assert_eq!(out, format!("[x]({dest})"), "left as written");
            assert_eq!(
                hooks,
                vec![(dest.to_string(), link("/w/src/main.rs", line))]
            );
        }
    }

    #[test]
    fn two_links_to_one_file_at_different_lines_are_two_hooks() {
        let (out, mut hooks) =
            run("a src/main.rs:10, b src/main.rs:200, c src/main.rs and [d](src/main.rs:10)");
        hooks.sort_by(|a, b| a.0.cmp(&b.0));
        // Four destinations, each opening its own line: none shares a hook with another.
        assert_eq!(
            hooks,
            vec![
                (
                    "src/main.rs:10".to_string(),
                    link("/w/src/main.rs", Some(10))
                ),
                (
                    "xade-file:/w/src/main.rs".to_string(),
                    link("/w/src/main.rs", None)
                ),
                (
                    "xade-file:/w/src/main.rs#L10".to_string(),
                    link("/w/src/main.rs", Some(10))
                ),
                (
                    "xade-file:/w/src/main.rs#L200".to_string(),
                    link("/w/src/main.rs", Some(200))
                ),
            ]
        );
        assert!(out.contains("(<xade-file:/w/src/main.rs#L200>)"), "{out}");
    }

    #[test]
    fn hooks_existing_markdown_file_links_without_rewriting_them() {
        let text =
            "See [Cargo.toml](file:///w/Cargo.toml), [main](file:///w/src/main.rs#L10-L20), \
                    [spaced](file:///w/my%20file.md), [rel](src/main.rs:12), [abs](/abs/x.md#top).";
        let (out, hooks) = run(text);
        assert_eq!(out, text);
        assert_eq!(
            hooks,
            vec![
                ("file:///w/Cargo.toml".into(), link("/w/Cargo.toml", None)),
                (
                    "file:///w/src/main.rs#L10-L20".into(),
                    link("/w/src/main.rs", Some(10))
                ),
                ("file:///w/my%20file.md".into(), link("/w/my file.md", None)),
                ("src/main.rs:12".into(), link("/w/src/main.rs", Some(12))),
                ("/abs/x.md#top".into(), link("/abs/x.md", None)),
            ]
        );
    }

    /// The session folder may be spelled differently from the link (macOS letter case, symlinks).
    #[cfg(unix)]
    #[test]
    fn full_path_links_open_in_the_editor_even_outside_the_session_folder() {
        for (dest, path) in [
            ("/W/src/main.rs", "/W/src/main.rs"),
            ("file:///elsewhere/a.rs", "/elsewhere/a.rs"),
        ] {
            let (_, hooks) = run(&format!("[x]({dest})"));
            assert_eq!(hooks, vec![(dest.to_string(), link(path, None))]);
        }
    }

    #[test]
    fn parses_windows_file_urls() {
        assert_eq!(
            link_dest("file:///C:/Users/me/notes.md#L5", Path::new("/w")),
            Some(link("C:/Users/me/notes.md", Some(5)))
        );
        assert_eq!(link_dest("mailto:a@b.com", Path::new("/w")), None);
        assert_eq!(link_dest("conversation://abc", Path::new("/w")), None);
    }

    #[test]
    fn leaves_missing_paths_code_blocks_and_web_links_alone() {
        for text in [
            "and/or e.g. src/nope.rs",
            "```\nsrc/main.rs\n```",
            "[src/main.rs](https://x.y)",
            "[missing](src/nope.rs)",
            "[share](//server/share/a.rs)",
        ] {
            let (out, hooks) = run(text);
            assert_eq!(out, text);
            assert!(hooks.is_empty(), "{text}");
        }
    }

    #[test]
    fn escapes_markdown_in_link_text() {
        let (out, _) = run("edit my_mod.rs now");
        assert_eq!(out, "edit [my\\_mod.rs](<xade-file:/w/my_mod.rs>) now");
    }

    #[test]
    fn blocks_of_one_message_keep_their_own_links() {
        let ctx = egui::Context::default();
        let mut cache = CommonMarkCache::default();
        let mut links = PathLinks::default();
        let dir = std::env::temp_dir();
        let id = Uuid::new_v4();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            // Same message and length: only the block tells them apart.
            links.markdown_block(ui, &mut cache, &dir, (id, 0), "first", None);
            links.markdown_block(ui, &mut cache, &dir, (id, 1), "other", None);
        })
        .drop_without_applying_deltas();
        assert_eq!(links.linked[&(id, 0, 5)].text, "first");
        assert_eq!(links.linked[&(id, 1, 5)].text, "other");
    }

    #[test]
    fn link_hooks_live_only_while_their_block_draws() {
        let ctx = egui::Context::default();
        let mut cache = CommonMarkCache::default();
        let mut links = PathLinks::default();
        let dir = tempfile_dir();
        let file = dir.join("a.rs");
        std::fs::write(&file, "").unwrap();
        let id = Uuid::new_v4();
        let text = format!("see a.rs and [a](file://{})", file.display());
        ctx.run_ui(egui::RawInput::default(), |ui| {
            links.markdown(ui, &mut cache, &dir, id, &text, None);
        })
        .drop_without_applying_deltas();
        assert_eq!(
            links.linked[&(id, 0, text.len())].hooks.len(),
            2,
            "both plain path and file:// markdown link are hooked"
        );
        assert!(cache.link_hooks().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn tempfile_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("xade-links-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn linked_markdown_renders_and_registers_hooks() {
        let ctx = egui::Context::default();
        let mut cache = CommonMarkCache::default();
        let mut links = PathLinks::default();
        let dir = std::env::temp_dir();
        let id = Uuid::new_v4();
        for _ in 0..2 {
            ctx.run_ui(egui::RawInput::default(), |ui| {
                assert!(links
                    .markdown(ui, &mut cache, &dir, id, "plain `text`", None)
                    .is_none());
            })
            .drop_without_applying_deltas();
        }
    }
}
