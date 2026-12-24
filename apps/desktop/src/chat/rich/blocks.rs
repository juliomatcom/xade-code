//! Splits assistant markdown into the blocks chat draws itself (SVGs, canvases, standalone
//! images) and the markdown between them. Blocks are byte ranges of the message, so a split
//! copies no text and a finalized message is parsed and hashed once.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use uuid::Uuid;

#[cfg(test)]
const FALLBACK_TITLE: &str = "Interactive Canvas";

#[derive(Debug, PartialEq, Eq)]
pub enum RichBlock<'a> {
    /// Regular markdown.
    Markdown(&'a str),
    /// A finished `svg` fence; `hash` names its content.
    Svg { source: &'a str, hash: u64 },
    /// A finished `canvas [Title]` fence.
    Canvas {
        title: &'a str,
        source: &'a str,
        hash: u64,
    },
    /// A finished `shader [Title]` fence.
    Shader {
        title: &'a str,
        source: &'a str,
        hash: u64,
    },
    /// A valid `checks` report fence.
    Checks { source: &'a str },
    /// A paragraph that is one image.
    Image { alt: &'a str, dest: &'a str },
    /// A display math paragraph (`$$...$$` or `\[...\]`).
    Math { tex: &'a str, hash: u64 },
    /// An `svg` or `canvas` fence still being streamed; `bytes` of its content so far.
    Streaming {
        kind: StreamKind,
        title: Option<&'a str>,
        bytes: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamKind {
    Svg,
    Canvas,
    Shader,
    Checks,
}

/// A `RichBlock` as ranges of its message.
#[derive(Debug)]
pub enum CachedBlock {
    Markdown(Range<usize>),
    Svg {
        source: Range<usize>,
        hash: u64,
    },
    Canvas {
        title: Option<Range<usize>>,
        source: Range<usize>,
        hash: u64,
    },
    Shader {
        title: Option<Range<usize>>,
        source: Range<usize>,
        hash: u64,
    },
    Checks {
        source: Range<usize>,
    },
    Image {
        alt: Range<usize>,
        /// Owned: the parser decodes escapes and entities.
        dest: String,
    },
    Math {
        tex: Range<usize>,
        hash: u64,
    },
}

impl CachedBlock {
    /// The block over `text`, the message it was split from.
    pub fn view<'a>(&'a self, text: &'a str) -> RichBlock<'a> {
        match self {
            CachedBlock::Markdown(r) => RichBlock::Markdown(&text[r.clone()]),
            CachedBlock::Svg { source, hash } => RichBlock::Svg {
                source: &text[source.clone()],
                hash: *hash,
            },
            CachedBlock::Canvas {
                title,
                source,
                hash,
            } => RichBlock::Canvas {
                title: title
                    .clone()
                    .map_or(crate::i18n::t().chat.rich_canvas_title, |r| &text[r]),
                source: &text[source.clone()],
                hash: *hash,
            },
            CachedBlock::Shader {
                title,
                source,
                hash,
            } => RichBlock::Shader {
                title: title
                    .clone()
                    .map_or(crate::i18n::t().chat.rich_shader_title, |r| &text[r]),
                source: &text[source.clone()],
                hash: *hash,
            },
            CachedBlock::Checks { source } => RichBlock::Checks {
                source: &text[source.clone()],
            },
            CachedBlock::Image { alt, dest } => RichBlock::Image {
                alt: &text[alt.clone()],
                dest,
            },
            CachedBlock::Math { tex, hash } => RichBlock::Math {
                tex: &text[tex.clone()],
                hash: *hash,
            },
        }
    }
}

/// The split of each finalized message, made the first time it is drawn.
#[derive(Default)]
pub struct RichBlocksCache {
    split: HashMap<(Uuid, usize), Vec<CachedBlock>>,
}

impl RichBlocksCache {
    /// Forgets the messages `ids` (erased by a rewind).
    pub fn forget(&mut self, ids: &std::collections::HashSet<Uuid>) {
        self.split.retain(|(id, _), _| !ids.contains(id));
    }

    /// The blocks of message `id`; view each over the same `text`.
    pub fn blocks(&mut self, id: Uuid, text: &str) -> &[CachedBlock] {
        self.split
            .entry((id, text.len()))
            .or_insert_with(|| split_finalized(text))
    }
}

/// The blocks of the text streamed so far: only top-level `svg` and `canvas` fences are split
/// out (images wait for the finished message). Cheap enough for every frame.
pub fn parse_streaming(live_text: &str) -> Vec<RichBlock<'_>> {
    if !has_rich_fence(live_text) {
        return vec![RichBlock::Markdown(live_text)];
    }
    let mut out = Vec::new();
    // End of the last rich block: markdown from here is not emitted yet.
    let mut done = 0;
    let mut open: Option<OpenFence> = None;
    let mut at = 0;
    for line in live_text.split_inclusive('\n') {
        let start = at;
        at += line.len();
        let found = fence(line);
        match &open {
            None => {
                open = found.map(|(ch, len, info)| OpenFence {
                    ch,
                    len,
                    rich: rich_info(info),
                    start,
                    content: at,
                });
            }
            Some(o) => {
                let closes = found
                    .is_some_and(|(ch, len, info)| ch == o.ch && len >= o.len && info.is_empty());
                if !closes {
                    continue;
                }
                if let Some((kind, title)) = o.rich {
                    let source = live_text[o.content..start].trim();
                    let valid = !source.is_empty()
                        && (kind != StreamKind::Checks
                            || crate::chat::checks::parse_checks(source).is_some());
                    if valid {
                        push_markdown_str(&mut out, &live_text[done..o.start]);
                        out.push(finished(kind, title, source));
                        done = at;
                    }
                }
                open = None;
            }
        }
    }
    match open.and_then(|o| o.rich.map(|rich| (o.start, o.content, rich))) {
        Some((start, content, (kind, title))) => {
            push_markdown_str(&mut out, &live_text[done..start]);
            out.push(RichBlock::Streaming {
                kind,
                title,
                bytes: live_text.len() - content,
            });
        }
        None => push_markdown_str(&mut out, &live_text[done..]),
    }
    out
}

/// The square card standing in for a block that is still streaming.
pub fn streaming_card(ui: &mut egui::Ui, kind: StreamKind, title: Option<&str>, bytes: usize) {
    let t = &crate::i18n::t().chat;
    let label: Cow<'_, str> = match (kind, title) {
        (StreamKind::Svg, _) => t.rich_drawing_visual.into(),
        (StreamKind::Canvas, None) => t.rich_building_canvas.into(),
        (StreamKind::Canvas, Some(title)) => (t.rich_building_canvas_titled)(title).into(),
        (StreamKind::Shader, None) => t.rich_building_shader.into(),
        (StreamKind::Shader, Some(title)) => (t.rich_building_shader_titled)(title).into(),
        (StreamKind::Checks, _) => t.rich_reading_checks.into(),
    };
    egui::Frame::new()
        .fill(crate::settings::theme::glass(
            crate::settings::theme::bg_raised(),
        ))
        .corner_radius(crate::settings::theme::CARD_RADIUS)
        .inner_margin(8)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                crate::ui::spinner(ui, 12.0);
                ui.label(label);
                ui.colored_label(crate::settings::theme::text_muted(), format_bytes(bytes));
            });
        });
}

/// `812 B`, `1.4 KB`, `2.0 MB`.
pub fn format_bytes(bytes: usize) -> String {
    const KB: usize = 1024;
    const MB: usize = KB * KB;
    if bytes < KB {
        format!("{bytes} B")
    } else if bytes < MB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    }
}

struct OpenFence<'a> {
    ch: u8,
    len: usize,
    rich: Option<(StreamKind, Option<&'a str>)>,
    /// Byte offset of the opening line.
    start: usize,
    /// Byte offset after the opening line.
    content: usize,
}

/// A code fence line: its character, run length and trimmed info string.
fn fence(line: &str) -> Option<(u8, usize, &str)> {
    let body = line.trim_start_matches(' ');
    if line.len() - body.len() > 3 {
        return None;
    }
    let ch = *body.as_bytes().first()?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let len = body.bytes().take_while(|b| *b == ch).count();
    let info = body[len..].trim();
    if len < 3 || (ch == b'`' && info.contains('`')) {
        return None;
    }
    Some((ch, len, info))
}

/// The kind and title of a fence whose info string names a rich block.
fn rich_info(info: &str) -> Option<(StreamKind, Option<&str>)> {
    let (lang, rest) = info.split_once(char::is_whitespace).unwrap_or((info, ""));
    let kind = if lang.eq_ignore_ascii_case("svg") {
        StreamKind::Svg
    } else if lang.eq_ignore_ascii_case("canvas") {
        StreamKind::Canvas
    } else if lang.eq_ignore_ascii_case("shader") {
        StreamKind::Shader
    } else if lang.eq_ignore_ascii_case("checks") {
        return Some((StreamKind::Checks, None));
    } else {
        return None;
    };
    let title = rest.trim();
    Some((kind, (!title.is_empty()).then_some(title)))
}

/// Whether any fence run in `text` is followed by `svg`, `canvas` or `shader`.
fn has_rich_fence(text: &str) -> bool {
    ["```", "~~~"].into_iter().any(|run| {
        text.match_indices(run).any(|(at, _)| {
            let info = text[at..]
                .trim_start_matches(['`', '~', ' ', '\t'])
                .as_bytes();
            [&b"svg"[..], b"canvas", b"shader", b"checks"]
                .into_iter()
                .any(|lang| {
                    info.get(..lang.len())
                        .is_some_and(|head| head.eq_ignore_ascii_case(lang))
                })
        })
    })
}

/// A finished fence. `source` is trimmed by both parsers, so a block hashes the same while it
/// streams and once its message is stored.
fn finished<'a>(kind: StreamKind, title: Option<&'a str>, source: &'a str) -> RichBlock<'a> {
    let hash = fnv1a(source.as_bytes());
    match kind {
        StreamKind::Svg => RichBlock::Svg { source, hash },
        StreamKind::Canvas => RichBlock::Canvas {
            title: title.unwrap_or(crate::i18n::t().chat.rich_canvas_title),
            source,
            hash,
        },
        StreamKind::Shader => RichBlock::Shader {
            title: title.unwrap_or(crate::i18n::t().chat.rich_shader_title),
            source,
            hash,
        },
        StreamKind::Checks => RichBlock::Checks { source },
    }
}

fn push_markdown_str<'a>(out: &mut Vec<RichBlock<'a>>, text: &'a str) {
    if !text.trim().is_empty() {
        out.push(RichBlock::Markdown(text));
    }
}

/// Hash of an `svg` fence's source, naming its picture.
pub(crate) fn source_hash(source: &str) -> u64 {
    fnv1a(source.as_bytes())
}

/// 64-bit FNV-1a: stable across runs, unlike the std hasher.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, b| {
        (hash ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The range of `part`, a slice of `text`.
fn range_in(text: &str, part: &str) -> Range<usize> {
    let start = part.as_ptr() as usize - text.as_ptr() as usize;
    start..start + part.len()
}

/// A top-level block being read.
enum Pending {
    Fence {
        kind: StreamKind,
        title: Option<Range<usize>>,
        content: Option<Range<usize>>,
    },
    Paragraph {
        image: Option<(String, Option<Range<usize>>)>,
        /// It holds something besides one image.
        mixed: bool,
    },
}

fn split_finalized(text: &str) -> Vec<CachedBlock> {
    if !text.contains("```")
        && !text.contains("~~~")
        && !text.contains("![")
        && !text.contains("$$")
        && !text.contains("\\[")
    {
        return vec![CachedBlock::Markdown(0..text.len())];
    }
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut out = Vec::new();
    let mut done = 0;
    let mut depth = 0usize;
    let mut pending: Option<Pending> = None;
    for (event, range) in Parser::new_ext(text, opts).into_offset_iter() {
        match event {
            Event::Start(tag) => {
                if depth == 0 {
                    pending = match &tag {
                        Tag::CodeBlock(CodeBlockKind::Fenced(_)) => text[range.clone()]
                            .lines()
                            .next()
                            .and_then(fence)
                            .and_then(|(_, _, info)| rich_info(info))
                            .map(|(kind, title)| Pending::Fence {
                                kind,
                                title: title.map(|t| range_in(text, t)),
                                content: None,
                            }),
                        Tag::Paragraph => Some(Pending::Paragraph {
                            image: None,
                            mixed: false,
                        }),
                        _ => None,
                    };
                } else if let Some(Pending::Paragraph { image, mixed }) = &mut pending {
                    match tag {
                        Tag::Image { dest_url, .. } if depth == 1 && image.is_none() => {
                            *image = Some((dest_url.into_string(), None));
                        }
                        // Formatting inside the alt text.
                        _ if depth > 1 => {
                            if let Some((_, alt)) = image {
                                extend(alt, range);
                            }
                        }
                        _ => *mixed = true,
                    }
                }
                depth += 1;
            }
            Event::End(end) => {
                depth = depth.saturating_sub(1);
                if depth > 0 {
                    continue;
                }
                let block = match (pending.take(), end) {
                    (
                        Some(Pending::Fence {
                            kind,
                            title,
                            content: Some(content),
                        }),
                        TagEnd::CodeBlock,
                    ) => {
                        let source = text[content].trim();
                        let valid = !source.is_empty()
                            && (kind != StreamKind::Checks
                                || crate::chat::checks::parse_checks(source).is_some());
                        valid.then(|| {
                            let hash = fnv1a(source.as_bytes());
                            let source = range_in(text, source);
                            match kind {
                                StreamKind::Svg => CachedBlock::Svg { source, hash },
                                StreamKind::Canvas => CachedBlock::Canvas {
                                    title,
                                    source,
                                    hash,
                                },
                                StreamKind::Shader => CachedBlock::Shader {
                                    title,
                                    source,
                                    hash,
                                },
                                StreamKind::Checks => CachedBlock::Checks { source },
                            }
                        })
                    }
                    (
                        Some(Pending::Paragraph {
                            image: Some((dest, alt)),
                            mixed: false,
                        }),
                        TagEnd::Paragraph,
                    ) if !dest.is_empty() => Some(CachedBlock::Image {
                        alt: alt.unwrap_or(range.start..range.start),
                        dest,
                    }),
                    (Some(Pending::Paragraph { image: None, .. }), TagEnd::Paragraph) => {
                        display_math(&text[range.clone()]).map(|tex| CachedBlock::Math {
                            hash: fnv1a(tex.as_bytes()),
                            tex: range_in(text, tex),
                        })
                    }
                    _ => None,
                };
                if let Some(block) = block {
                    push_markdown(&mut out, text, done..range.start);
                    out.push(block);
                    done = range.end;
                }
            }
            event => match &mut pending {
                Some(Pending::Fence { content, .. }) => extend(content, range),
                Some(Pending::Paragraph { image, mixed }) => {
                    if depth > 1 {
                        if let Some((_, alt)) = image {
                            extend(alt, range);
                        }
                    } else {
                        let blank = match &event {
                            Event::SoftBreak | Event::HardBreak => true,
                            Event::Text(t) => t.trim().is_empty(),
                            _ => false,
                        };
                        *mixed |= !blank;
                    }
                }
                None => {}
            },
        }
    }
    push_markdown(&mut out, text, done..text.len());
    out
}

fn extend(span: &mut Option<Range<usize>>, range: Range<usize>) {
    match span {
        Some(span) => span.end = span.end.max(range.end),
        None => *span = Some(range),
    }
}

fn push_markdown(out: &mut Vec<CachedBlock>, text: &str, range: Range<usize>) {
    if !text[range.clone()].trim().is_empty() {
        out.push(CachedBlock::Markdown(range));
    }
}

/// Extracts display math from a standalone paragraph (`$$...$$` or `\[...\]`).
fn display_math(para: &str) -> Option<&str> {
    let trimmed = para.trim();
    let inner = if let Some(rest) = trimmed
        .strip_prefix("$$")
        .and_then(|s| s.strip_suffix("$$"))
    {
        if rest.contains("$$") {
            return None;
        }
        rest.trim()
    } else {
        let rest = trimmed
            .strip_prefix("\\[")
            .and_then(|s| s.strip_suffix("\\]"))?;
        if rest.contains("\\]") {
            return None;
        }
        rest.trim()
    };
    (!inner.is_empty()).then_some(inner)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;
    use RichBlock::{Canvas, Checks, Image, Markdown, Shader, Streaming, Svg};

    const SVG: &str = "<svg viewBox=\"0 0 1 1\"/>";

    fn svg(source: &str) -> RichBlock<'_> {
        Svg {
            source,
            hash: fnv1a(source.as_bytes()),
        }
    }

    fn canvas<'a>(title: &'a str, source: &'a str) -> RichBlock<'a> {
        Canvas {
            title,
            source,
            hash: fnv1a(source.as_bytes()),
        }
    }

    fn image<'a>(alt: &'a str, dest: &'a str) -> RichBlock<'a> {
        Image { alt, dest }
    }

    fn shader<'a>(title: &'a str, source: &'a str) -> RichBlock<'a> {
        Shader {
            title,
            source,
            hash: fnv1a(source.as_bytes()),
        }
    }

    #[track_caller]
    fn assert_split(text: &str, want: &[RichBlock<'_>]) {
        let blocks = split_finalized(text);
        let got: Vec<_> = blocks.iter().map(|b| b.view(text)).collect();
        assert_eq!(got, want, "{text:?}");
    }

    #[test]
    fn fnv1a_matches_the_published_vectors() {
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn plain_text_and_other_languages_stay_one_markdown_block() {
        for text in [
            "just *text*",
            "```html\n<p>hi</p>\n```",
            "```rust\nlet svg = 1;\n```\ndone",
            "````md\n```svg\n<svg/>\n```\n````",
            "- item\n\n  ```svg\n  <svg/>\n  ```",
            "> ```canvas\n> x\n> ```",
            "```svg\n```",
        ] {
            assert_split(text, &[Markdown(text)]);
        }
    }

    #[test]
    fn svg_and_canvas_fences_are_split_out_with_their_titles() {
        assert_split(&format!("```svg\n{SVG}\n```"), &[svg(SVG)]);
        assert_split(
            "```canvas\n<b>a</b>\n```\n~~~Canvas  My Chart \n<i>b</i>\n~~~\n",
            &[
                canvas(FALLBACK_TITLE, "<b>a</b>"),
                canvas("My Chart", "<i>b</i>"),
            ],
        );
        assert_split(
            "````canvas\n```\ninner\n```\n````",
            &[canvas(FALLBACK_TITLE, "```\ninner\n```")],
        );
    }

    #[test]
    fn checks_fences_parse_split_and_stream_until_valid() {
        let source =
            "pass | tests | Result card works | cargo test\nfail | e2e | Opens a session | npm run e2e";
        assert_split(&format!("```checks\n{source}\n```"), &[Checks { source }]);
        assert_eq!(
            parse_streaming(&format!("```checks\n{source}\n```")),
            [Checks { source }]
        );
        assert_split("```checks\nview\n```", &[Checks { source: "view" }]);

        // While open, a streaming placeholder hides the raw text.
        assert_eq!(
            parse_streaming("Waiting:\n```checks\npass | lint | A"),
            [
                Markdown("Waiting:\n"),
                Streaming {
                    kind: StreamKind::Checks,
                    title: None,
                    bytes: 15
                }
            ]
        );
        // A block with no valid line is ordinary markdown, finalized and streamed.
        let invalid = "```checks\nnot | a | valid line\n```\nafter";
        assert_split(invalid, &[Markdown(invalid)]);
        assert_eq!(
            parse_streaming("```checks\nnot a check\n```\n"),
            [Markdown("```checks\nnot a check\n```\n")]
        );
    }

    #[test]
    fn shader_fences_parse_split_and_stream_with_titles() {
        let source =
            "// @slider gain 0.0 1.0 0.5\nfn image(pixel: vec2f) -> vec4f { return vec4f(0.0); }";
        assert_split(
            &format!("```shader\n{source}\n```"),
            &[shader(crate::i18n::t().chat.rich_shader_title, source)],
        );
        assert_split(
            &format!("~~~SHADER  My Shader \n{source}\n~~~\n"),
            &[shader("My Shader", source)],
        );
        // A closed fence inside a streaming message is already split out, mirroring canvas;
        // the view shows a placeholder for it until the message finalizes.
        let closed = format!("```shader Live\n{source}\n```");
        assert_eq!(parse_streaming(&closed), [shader("Live", source)]);
        assert_eq!(
            parse_streaming("```shader Live\n// @state"),
            [Streaming {
                kind: StreamKind::Shader,
                title: Some("Live"),
                bytes: 9,
            }]
        );
        let quoted = "````md\n```shader\nfn image() {}\n```\n````";
        assert_eq!(parse_streaming(quoted), [Markdown(quoted)]);
        assert_split(quoted, &[Markdown(quoted)]);
    }

    #[test]
    fn only_a_paragraph_that_is_one_image_is_an_image() {
        assert_split(
            "![a *bold* chart](out/chart.png)\n",
            &[image("a *bold* chart", "out/chart.png")],
        );
        assert_split(
            "![**all** *marked*](<my chart.png>)",
            &[image("**all** *marked*", "my chart.png")],
        );
        assert_split(
            "![](https://x.y/i?a=1&amp;b=2)",
            &[image("", "https://x.y/i?a=1&b=2")],
        );
        for text in [
            "See ![a](b.png) here",
            "![a](b.png) ![c](d.png)",
            "[![a](b.png)](https://x.y)",
            "- ![a](b.png)",
            "![a]()",
        ] {
            assert_split(text, &[Markdown(text)]);
        }
    }

    #[test]
    fn mixed_content_keeps_its_order_and_its_tables() {
        let text = format!(
            "Intro\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n```svg\n{SVG}\n```\nBetween\n\n![c](c.png)\n\n```canvas Demo\n<p/>\n```\nEnd"
        );
        assert_split(
            &text,
            &[
                Markdown("Intro\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n"),
                svg(SVG),
                Markdown("\nBetween\n\n"),
                image("c", "c.png"),
                canvas("Demo", "<p/>"),
                Markdown("\nEnd"),
            ],
        );
    }

    #[test]
    fn the_cache_splits_a_message_once() {
        let mut cache = RichBlocksCache::default();
        let id = Uuid::new_v4();
        let text = format!("a\n\n```svg\n{SVG}\n```");
        let first = cache.blocks(id, &text).as_ptr();
        let again = cache.blocks(id, &text);
        assert_eq!(again.as_ptr(), first);
        let views: Vec<_> = again.iter().map(|b| b.view(&text)).collect();
        assert_eq!(views, [Markdown("a\n\n"), svg(SVG)]);
    }

    #[test]
    fn streaming_text_without_a_rich_fence_is_markdown() {
        for text in ["", "svg and canvas", "```rust\nfn a() {}", "```", "``` sv"] {
            assert_eq!(parse_streaming(text), [Markdown(text)], "{text}");
        }
    }

    #[test]
    fn an_open_rich_fence_is_streaming() {
        assert_eq!(
            parse_streaming("Look:\n``` SVG\n<svg>"),
            [
                Markdown("Look:\n"),
                Streaming {
                    kind: StreamKind::Svg,
                    title: None,
                    bytes: 5
                }
            ]
        );
        // A shorter or different fence does not close it.
        assert_eq!(
            parse_streaming("````canvas My App\n```\n~~~~\n"),
            [Streaming {
                kind: StreamKind::Canvas,
                title: Some("My App"),
                bytes: 9
            }]
        );
    }

    #[test]
    fn a_closed_fence_is_drawn_while_the_turn_still_streams() {
        let text = format!("```svg\n{SVG}\n```");
        assert_eq!(parse_streaming(&text), [svg(SVG)]);
        assert_eq!(
            parse_streaming("```canvas A\n<p/>\n```\nand then\n```svg\n<s"),
            [
                canvas("A", "<p/>"),
                Markdown("and then\n"),
                Streaming {
                    kind: StreamKind::Svg,
                    title: None,
                    bytes: 2
                }
            ]
        );
        // A rich fence quoted inside another block is that block's text.
        let quoted = "````md\n```svg\n<svg/>\n```\n````";
        assert_eq!(parse_streaming(quoted), [Markdown(quoted)]);
    }

    #[test]
    fn both_parsers_hash_a_block_alike() {
        for text in [
            "```svg\n<svg>\n  <g/>\n</svg>\n```\n",
            "  ```svg\n  <svg>\n    <g/>\n  </svg>\n  ```",
            "```canvas T\r\n<p>\r\n</p>\r\n```\r\n",
            "```canvas never closed\n<p>",
        ] {
            // A finished message may end inside a fence; the stream needs it closed.
            let live = if text.ends_with("<p>") {
                Cow::Owned(format!("{text}\n```"))
            } else {
                Cow::Borrowed(text)
            };
            let streamed = parse_streaming(&live);
            assert_split(text, &streamed);
        }
    }

    #[test]
    fn byte_counts_read_in_the_nearest_unit() {
        assert_eq!(format_bytes(812), "812 B");
        assert_eq!(format_bytes(1434), "1.4 KB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0 MB");
    }

    #[test]
    fn display_math_paragraphs_split_out_without_touching_code_or_dollars() {
        let eq = r"\zeta(s) = 1 + \frac{1}{2^s} + \frac{1}{3^s} + \cdots";
        let text = format!("Intro\n\n$${eq}$$\n\nAfter $PATH and $100.");
        assert_split(
            &text,
            &[
                Markdown("Intro\n\n"),
                RichBlock::Math {
                    tex: eq,
                    hash: fnv1a(eq.as_bytes()),
                },
                Markdown("\nAfter $PATH and $100."),
            ],
        );
        let multiline = "$$\n\\sum_{n=1}^{\\infty} \\frac{1}{n^s}\n$$";
        let inner = r"\sum_{n=1}^{\infty} \frac{1}{n^s}";
        assert_split(
            multiline,
            &[RichBlock::Math {
                tex: inner,
                hash: fnv1a(inner.as_bytes()),
            }],
        );
        let bracketed = r"\[E = mc^2\]";
        assert_split(
            bracketed,
            &[RichBlock::Math {
                tex: "E = mc^2",
                hash: fnv1a(b"E = mc^2"),
            }],
        );
        let fenced = "```tex\n$$x^2$$\n```";
        assert_split(fenced, &[Markdown(fenced)]);
    }

    #[test]
    fn the_streaming_card_says_what_is_being_built() {
        let mut harness = egui_kittest::Harness::new_ui(|ui| {
            streaming_card(ui, StreamKind::Svg, None, 1434);
            streaming_card(ui, StreamKind::Canvas, Some("Demo"), 3);
            streaming_card(ui, StreamKind::Canvas, None, 3);
            streaming_card(ui, StreamKind::Shader, Some("Waves"), 3);
            streaming_card(ui, StreamKind::Shader, None, 3);
            streaming_card(ui, StreamKind::Checks, None, 12);
        });
        // The spinners repaint forever, so `run` would never settle.
        harness.step();
        for label in [
            "Drawing visual…",
            "1.4 KB",
            "Building canvas: Demo…",
            "Building canvas…",
            "Building shader: Waves…",
            "Building shader…",
            "Reading checks…",
        ] {
            assert!(harness.query_by_label(label).is_some(), "{label}");
        }
    }
}
