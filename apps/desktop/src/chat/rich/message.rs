//! Draws assistant text as its blocks: markdown, inline SVGs and images (with the lightbox that
//! zooms them) and canvas cards. Shared by single and multi-session chats.

use std::borrow::Cow;
use std::fmt::Debug;
use std::hash::Hash;
use std::path::Path;

use egui::{RichText, Vec2};
use egui_commonmark::CommonMarkCache;
use uuid::Uuid;

use super::blocks::{
    format_bytes, parse_streaming, streaming_card, CachedBlock, RichBlock, RichBlocksCache,
    StreamKind,
};
use super::markdown::markdown;
use super::path_links::{ChatLink, PathLinks};
use crate::chat::canvas::{Canvases, Status, OPENED_FOR};
use crate::chat::media::{self, MediaCache, MediaKey, MediaState, Zoom};
use crate::chat::shader::{self, ShaderOwner};
use crate::settings::theme;
use crate::ui::controls;
use crate::workspace::find;

/// The placeholder a loading picture holds its place with.
const SKELETON: Vec2 = egui::vec2(240.0, 120.0);
/// An attached picture of a user message is a thumbnail: smaller than an assistant's image.
const MAX_ATTACH_W: f32 = 280.0;
const MAX_ATTACH_H: f32 = 180.0;
const ATTACH_SKELETON: Vec2 = egui::vec2(160.0, 96.0);
/// Space between the thumbnails of a strip.
const ATTACH_GAP: f32 = 8.0;
/// Margin around an SVG on its background.
const VECTOR_MARGIN: i8 = 8;
/// Share of the window the lightbox takes.
const LIGHTBOX_SHARE: f32 = 0.9;
const LIGHTBOX_MIN_WIDTH: f32 = 320.0;
/// Height of the lightbox's title row.
const LIGHTBOX_HEADER: f32 = 36.0;
/// Longer than any fence a shown source is likely to hold.
const SOURCE_FENCE: &str = "~~~~~~~~";

/// What drawing a message needs from its window.
pub struct RichView<'a> {
    pub md_cache: &'a mut CommonMarkCache,
    pub links: &'a mut PathLinks,
    pub blocks: &'a mut RichBlocksCache,
    pub media: &'a MediaCache,
    pub cwd: &'a Path,
    /// The search to mark in this message, when it holds the current match. Only markdown is
    /// counted and marked: pictures and cards are not text.
    pub find: Option<&'a mut find::ChatFind>,
    /// The session or multi-session window this view belongs to.
    pub shader_owner: ShaderOwner,
}

/// `text` as drawn: a scheduled run's `<schedule_status>` verdict is for the app, not the reader.
/// Only the drawing changes; the stored message keeps the tag. Cheap for the usual text, which
/// has no tag, because it runs for every message on every frame.
pub(crate) fn displayed(text: &str) -> Cow<'_, str> {
    const TAG: &[u8] = b"<schedule_status>";
    let has_tag = text.match_indices('<').any(|(i, _)| {
        text.as_bytes()
            .get(i..i + TAG.len())
            .is_some_and(|w| w.eq_ignore_ascii_case(TAG))
    });
    if has_tag {
        Cow::Owned(xade_core::strip_schedule_status(text))
    } else {
        Cow::Borrowed(text)
    }
}

impl RichView<'_> {
    /// A finished message (`id` names its text); returns a clicked file link.
    pub fn message(&mut self, ui: &mut egui::Ui, id: Uuid, text: &str) -> Option<ChatLink> {
        let text = &*displayed(text);
        let mut clicked = None;
        let blocks = self.blocks.blocks(id, text);
        let mut i = 0;
        while i < blocks.len() {
            // Two or more pictures in a row sit side by side.
            let (run, consumed) = picture_run(blocks, text, i);
            if run.len() > 1 {
                let pictures = run.iter().enumerate().map(|(n, &(alt, dest))| {
                    let picture = Picture {
                        key: MediaKey::image(dest, self.cwd),
                        title: if alt.is_empty() { dest } else { alt },
                        source: None,
                        attachment: false,
                        strip: true,
                    };
                    (egui::Id::unique(("rich_img", id, i, n)), picture)
                });
                show_picture_strip(
                    ui,
                    self.md_cache,
                    self.media,
                    ("rich_img_strip", id, i),
                    pictures,
                );
                i += consumed;
                continue;
            }
            match blocks[i].view(text) {
                RichBlock::Markdown(md) => {
                    let find = self.find.as_deref_mut();
                    let link =
                        self.links
                            .markdown_block(ui, self.md_cache, self.cwd, (id, i), md, find);
                    clicked = clicked.or(link);
                }
                rich => {
                    let id = egui::Id::unique(("rich_block", self.shader_owner, id, i));
                    draw(
                        ui,
                        self.md_cache,
                        self.media,
                        self.cwd,
                        id,
                        rich,
                        self.shader_owner,
                        false,
                    );
                }
            }
            i += 1;
        }
        clicked
    }

    /// The text streamed so far; `salt` names the stream.
    pub fn live(&mut self, ui: &mut egui::Ui, salt: impl Hash + Debug + Copy, text: &str) {
        let text = &*displayed(text);
        for (i, block) in parse_streaming(text).into_iter().enumerate() {
            let id = egui::Id::unique(("rich_live", self.shader_owner, salt, i));
            draw(
                ui,
                self.md_cache,
                self.media,
                self.cwd,
                id,
                block,
                self.shader_owner,
                true,
            );
        }
    }
}

/// The images a user message attaches with `@path` or `@"path with spaces"`, in order and
/// without repeats. An `@` counts at the start or after whitespace (so an email does not), and
/// only paths with an image extension. Never touches the disk.
pub fn attached_images(text: &str) -> Vec<&str> {
    let is_image = |p: &str| {
        let path = Path::new(p);
        crate::workspace::editor::is_image_path(path)
            || path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
    };
    let mut found: Vec<&str> = Vec::new();
    let mut prev_space = true;
    for (i, c) in text.char_indices() {
        let starts = c == '@' && prev_space;
        prev_space = c.is_whitespace();
        if !starts {
            continue;
        }
        let rest = &text[i + 1..];
        let path = if let Some(quoted) = rest.strip_prefix('"') {
            quoted.split_once('"').map(|(p, _)| p)
        } else {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            Some(rest[..end].trim_end_matches([',', ';', ')', ']', '.', ':', '!', '?']))
        };
        if let Some(path) = path.filter(|p| !p.is_empty() && is_image(p)) {
            if !found.contains(&path) {
                found.push(path);
            }
        }
    }
    found
}

/// Previews under a user message of the images it attaches. A path Xade Code may not read is
/// skipped (its `@path` text is already in the message); one that is gone shows a quiet note.
pub fn attached_image_previews(
    ui: &mut egui::Ui,
    cache: &mut CommonMarkCache,
    media: &MediaCache,
    cwd: &Path,
    message_id: Uuid,
    text: &str,
) {
    let items: Vec<_> = attached_images(text)
        .into_iter()
        .enumerate()
        .filter_map(|(idx, dest)| {
            let key = MediaKey::image(dest, cwd);
            (!matches!(key, MediaKey::Outside(_))).then_some((idx, dest, key))
        })
        .collect();
    if items.is_empty() {
        return;
    }
    ui.add_space(4.0);
    let strip = items.len() > 1;
    let pictures = items.into_iter().map(|(idx, dest, key)| {
        (
            egui::Id::unique(("user_attach_img", message_id, idx)),
            Picture {
                key,
                title: dest,
                source: None,
                attachment: true,
                strip,
            },
        )
    });
    if !strip {
        for (id, picture) in pictures {
            picture.show(ui, cache, media, id);
        }
        return;
    }
    show_picture_strip(
        ui,
        cache,
        media,
        ("user_attach_strip", message_id),
        pictures,
    );
}

/// The pictures that start at block `start`, as (alt, dest), and how many blocks they take;
/// blank text between two of them does not break the run. Empty when `start` is not a picture.
fn picture_run<'a>(
    blocks: &'a [CachedBlock],
    text: &'a str,
    start: usize,
) -> (Vec<(&'a str, &'a str)>, usize) {
    let mut run = Vec::new();
    let mut consumed = 0;
    for (n, block) in blocks[start..].iter().enumerate() {
        match block.view(text) {
            RichBlock::Image { alt, dest } => {
                run.push((alt, dest));
                consumed = n + 1;
            }
            RichBlock::Markdown(md) if md.trim().is_empty() => {}
            _ => break,
        }
    }
    (run, consumed)
}

/// Pictures side by side, scrolling sideways however many there are. Each has a fixed width,
/// since the room left in the row shrinks with every picture.
fn show_picture_strip<'a>(
    ui: &mut egui::Ui,
    cache: &mut CommonMarkCache,
    media: &MediaCache,
    salt: impl Hash + Debug,
    pictures: impl Iterator<Item = (egui::Id, Picture<'a>)>,
) {
    egui::ScrollArea::horizontal()
        .id_salt(salt)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = ATTACH_GAP;
                for (id, picture) in pictures {
                    ui.vertical(|ui| picture.show(ui, cache, media, id));
                }
            });
            // Room for the floating scrollbar under the thumbnails.
            let scroll = &ui.spacing().scroll;
            ui.add_space(scroll.bar_width + scroll.bar_outer_margin + 4.0);
        });
}

#[allow(clippy::too_many_arguments)]
fn draw(
    ui: &mut egui::Ui,
    cache: &mut CommonMarkCache,
    media: &MediaCache,
    cwd: &Path,
    id: egui::Id,
    block: RichBlock<'_>,
    owner: ShaderOwner,
    streaming: bool,
) {
    match block {
        RichBlock::Markdown(text) => markdown(ui, cache, id, text),
        RichBlock::Svg { source, hash } => {
            let picture = Picture {
                key: MediaKey::Svg(hash),
                title: "SVG",
                source: Some(source),
                attachment: false,
                strip: false,
            };
            picture.show(ui, cache, media, id);
        }
        RichBlock::Image { alt, dest } => {
            let picture = Picture {
                key: MediaKey::image(dest, cwd),
                title: if alt.is_empty() { dest } else { alt },
                source: None,
                attachment: false,
                strip: false,
            };
            picture.show(ui, cache, media, id);
        }
        RichBlock::Math { tex, hash } => {
            draw_math(ui, media, id, tex, hash);
        }
        RichBlock::Canvas {
            title,
            source,
            hash,
        } => {
            let card = Canvas {
                title,
                source,
                hash,
            };
            card.show(ui, cache, &media.canvases, id);
        }
        RichBlock::Shader {
            title,
            source,
            hash,
        } => {
            if !shader::has_image_function(source) {
                shader::show_source(ui, cache, id, source);
            } else if streaming {
                let t = &crate::i18n::t().chat;
                let title = (title != t.rich_shader_title).then_some(title);
                streaming_card(ui, StreamKind::Shader, title, source.len());
            } else {
                media
                    .shaders
                    .show_card(ui, cache, title, source, hash, owner, id);
            }
        }
        RichBlock::Streaming { kind, title, bytes } => streaming_card(ui, kind, title, bytes),
    }
}

fn code(ui: &mut egui::Ui, cache: &mut CommonMarkCache, id: egui::Id, lang: &str, source: &str) {
    let fenced = format!("{SOURCE_FENCE}{lang}\n{source}\n{SOURCE_FENCE}");
    markdown(ui, cache, id, &fenced);
}

fn draw_math(ui: &mut egui::Ui, media: &MediaCache, id: egui::Id, tex: &str, hash: u64) {
    let [r, g, b, _] = theme::text().to_srgba_unmultiplied();
    let key = MediaKey::Math {
        hash,
        color: [r, g, b],
    };
    // As wide as the chat at most.
    let fitted = |ui: &egui::Ui, size: Vec2| {
        let max_w = ui.available_width().max(40.0);
        if size.x > max_w && size.x > 0.0 {
            size * (max_w / size.x)
        } else {
            size
        }
    };
    let rect = ui
        .push_id(id, |ui| {
            ui.add_space(4.0);
            ui.vertical_centered(|ui| match media.state(&key, false) {
                Some(MediaState::Ready { texture, size, .. }) => {
                    let shown = fitted(ui, size);
                    ui.add(egui::Image::from_texture((texture.id(), shown)))
                        .on_hover_text(tex);
                }
                // Seen before: its room, so the chat does not jump when it lands again.
                None | Some(MediaState::Loading) => match media.known_size(&key) {
                    Some((size, _)) => {
                        let shown = fitted(ui, size);
                        ui.allocate_space(shown);
                    }
                    None => {
                        ui.label(RichText::new(tex).monospace().color(theme::text_muted()));
                    }
                },
                Some(MediaState::Failed(_)) => {
                    ui.label(RichText::new(tex).monospace());
                }
            });
            ui.add_space(4.0);
        })
        .response
        .rect;
    // Only what is on screen is rendered, and stays cached.
    if ui.is_rect_visible(rect) {
        media.show(ui.ctx(), &key, false, Some(tex));
    }
}

fn secondary_button(label: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).color(theme::text()))
        .corner_radius(egui::CornerRadius::same(theme::CHIP_RADIUS))
}

fn secondary_small_button(label: &str) -> egui::Button<'_> {
    secondary_button(label).small()
}

/// A `canvas` block: its card, which opens it in the browser.
struct Canvas<'a> {
    title: &'a str,
    source: &'a str,
    hash: u64,
}

impl Canvas<'_> {
    fn show(
        self,
        ui: &mut egui::Ui,
        cache: &mut CommonMarkCache,
        canvases: &Canvases,
        id: egui::Id,
    ) {
        let t = &crate::i18n::t().chat;
        let open_id = id.with("source");
        let was_open = ui.data(|d| d.get_temp::<bool>(open_id)).unwrap_or(false);
        let mut open = was_open;
        egui::Frame::new()
            .fill(theme::glass(theme::bg_raised()))
            .corner_radius(theme::CARD_RADIUS)
            .inner_margin(egui::Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.push_id(id, |ui| {
                    egui::Sides::new().shrink_left().truncate().show(
                        ui,
                        |ui| {
                            controls::badge(ui, t.rich_canvas_badge, theme::accent());
                            ui.label(RichText::new(self.title).strong());
                            let size = format_bytes(self.source.len());
                            ui.colored_label(theme::text_muted(), size);
                        },
                        // Laid out from the right.
                        |ui| {
                            let label = if open {
                                t.rich_hide_source
                            } else {
                                t.rich_show_source
                            };
                            if ui.add(secondary_button(label)).clicked() {
                                open = !open;
                            }
                            self.open_button(ui, canvases);
                        },
                    );
                });
            });
        if open != was_open {
            ui.data_mut(|d| d.insert_temp(open_id, open));
        }
        if open {
            code(ui, cache, id.with("code"), "html", self.source);
        }
    }

    fn open_button(&self, ui: &mut egui::Ui, canvases: &Canvases) {
        let t = &crate::i18n::t().chat;
        let label = match canvases.status(self.hash) {
            None => {
                if ui.add(secondary_button(t.rich_open)).clicked() {
                    canvases.open(self.title, self.source, self.hash);
                }
                return;
            }
            Some(Status::Opening) => t.rich_opening,
            Some(Status::Opened(at)) => {
                // Back to "Open" on time even when nothing else repaints.
                ui.ctx()
                    .request_repaint_after(OPENED_FOR.saturating_sub(at.elapsed()));
                t.rich_opened
            }
        };
        ui.add_enabled(false, secondary_button(label));
    }
}

/// One inline SVG or image.
struct Picture<'a> {
    key: MediaKey,
    title: &'a str,
    /// Of an `svg` block.
    source: Option<&'a str>,
    /// Attached to a user message: a file that is gone is a quiet note, not an error.
    attachment: bool,
    /// One of several pictures laid out side by side (see `show_picture_strip`).
    strip: bool,
}

impl Picture<'_> {
    /// The most a picture takes, frame included.
    fn room(&self, ui: &egui::Ui) -> Vec2 {
        if self.strip {
            egui::vec2(MAX_ATTACH_W, MAX_ATTACH_H)
        } else if self.attachment {
            egui::vec2(ui.available_width().min(MAX_ATTACH_W), MAX_ATTACH_H)
        } else {
            egui::vec2(
                ui.available_width().min(media::MAX_INLINE_W),
                media::MAX_INLINE_H,
            )
        }
    }

    fn show(
        self,
        ui: &mut egui::Ui,
        cache: &mut CommonMarkCache,
        media: &MediaCache,
        id: egui::Id,
    ) {
        let t = &crate::i18n::t().chat;
        let open_id = id.with("source");
        let was_open = ui.data(|d| d.get_temp::<bool>(open_id)).unwrap_or(false);
        let mut open = was_open;
        let state = media.state(&self.key, false);
        let room = self.room(ui);
        let rect = ui
            .push_id(id, |ui| match &state {
                None | Some(MediaState::Loading) => {
                    let blank = if self.attachment {
                        ATTACH_SKELETON
                    } else {
                        SKELETON
                    };
                    skeleton(
                        ui,
                        self.source.is_some(),
                        media.known_size(&self.key),
                        room,
                        blank,
                    )
                }
                Some(MediaState::Ready {
                    texture,
                    size,
                    vector,
                }) => {
                    // Never larger than 1:1.
                    let fitted = fit(*size, room - padding(*vector)).min(*size);
                    let framed = framed(ui, *vector, |ui| {
                        let image = egui::Image::new((texture.id(), fitted))
                            .fit_to_exact_size(fitted)
                            .alt_text(self.title)
                            .sense(egui::Sense::click());
                        ui.add(image)
                            .on_hover_cursor(egui::CursorIcon::ZoomIn)
                            .clicked()
                    });
                    ui.horizontal(|ui| {
                        let zoom = ui.add(secondary_small_button(t.rich_zoom)).clicked();
                        if zoom || framed.inner {
                            media.zoom(Zoom {
                                key: self.key.clone(),
                                title: self.title.to_string(),
                                source: self.source.map(Into::into),
                            });
                        }
                        self.actions(ui, &mut open);
                    });
                    framed.response.rect
                }
                Some(MediaState::Failed(_)) if self.attachment => {
                    let name = Path::new(self.title)
                        .file_name()
                        .map_or(self.title.into(), |n| n.to_string_lossy());
                    egui::Frame::new()
                        .fill(theme::glass(theme::bg_panel()))
                        .corner_radius(theme::CARD_RADIUS)
                        .inner_margin(8)
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new((t.attachment_image_missing)(&name))
                                    .small()
                                    .color(theme::text_muted()),
                            );
                        })
                        .response
                        .rect
                }
                Some(MediaState::Failed(reason)) => {
                    egui::Frame::new()
                        .fill(theme::glass(theme::bg_raised()))
                        .corner_radius(theme::CARD_RADIUS)
                        .inner_margin(8)
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.colored_label(theme::danger(), (t.rich_image_failed)(reason));
                                if ui.add(secondary_small_button(t.rich_retry)).clicked() {
                                    media.retry(&self.key);
                                }
                                self.actions(ui, &mut open);
                            });
                        })
                        .response
                        .rect
                }
            })
            .inner;
        if open != was_open {
            ui.data_mut(|d| d.insert_temp(open_id, open));
        }
        // Only what is on screen is loaded, and stays cached.
        if ui.is_rect_visible(rect) {
            media.show(ui.ctx(), &self.key, false, self.source);
        }
        if let (true, Some(source)) = (open, self.source) {
            code(ui, cache, id.with("code"), "xml", source);
        }
    }

    /// "Show source" for an SVG block, "Open URL" for a web image.
    fn actions(&self, ui: &mut egui::Ui, open: &mut bool) {
        let t = &crate::i18n::t().chat;
        if self.source.is_some() {
            let label = if *open {
                t.rich_hide_source
            } else {
                t.rich_show_source
            };
            if ui.add(secondary_small_button(label)).clicked() {
                *open = !*open;
            }
        }
        if let MediaKey::Url(url) = &self.key {
            if media::is_web_url(url) && ui.add(secondary_small_button(t.rich_open_url)).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(url));
            }
        }
    }
}

/// The placeholder of a picture while it loads: as large as it will be when it was seen before
/// (`known`: its 1:1 size and whether vector), so the chat does not jump when it lands.
fn skeleton(
    ui: &mut egui::Ui,
    svg: bool,
    known: Option<(Vec2, bool)>,
    room: Vec2,
    blank: Vec2,
) -> egui::Rect {
    let t = &crate::i18n::t().chat;
    let label = if svg {
        t.rich_rendering_svg
    } else {
        t.rich_loading_image
    };
    let size = known.map_or(blank, |(size, vector)| {
        // As `Picture::show` lays it out, with the row of buttons below it.
        let fitted = fit(size, room - padding(vector)).min(size) + padding(vector);
        fitted
            + egui::vec2(
                0.0,
                ui.spacing().item_spacing.y + ui.spacing().interact_size.y,
            )
    });
    egui::Frame::new()
        .fill(theme::glass(theme::bg_raised()))
        .corner_radius(theme::CARD_RADIUS)
        .show(ui, |ui| {
            let layout = egui::Layout::top_down(egui::Align::Center);
            ui.allocate_ui_with_layout(size, layout, |ui| {
                ui.set_min_size(size);
                ui.add_space((size.y / 2.0 - 18.0).max(0.0));
                crate::ui::spinner(ui, 12.0);
                ui.label(RichText::new(label).color(theme::text_muted()));
            });
        })
        .response
        .rect
}

/// What `framed` adds around a picture, in both directions.
fn padding(vector: bool) -> Vec2 {
    if vector {
        Vec2::splat(2.0 * (f32::from(VECTOR_MARGIN) + 1.0))
    } else {
        Vec2::ZERO
    }
}

/// `size` scaled to the largest that fits `room`.
fn fit(size: Vec2, room: Vec2) -> Vec2 {
    let size = size.max(Vec2::splat(1.0));
    let room = room.max(Vec2::splat(1.0));
    size * (room.x / size.x).min(room.y / size.y)
}

/// SVGs sit on a light card, so dark strokes stay readable.
fn framed<R>(
    ui: &mut egui::Ui,
    vector: bool,
    body: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    let frame = if vector {
        egui::Frame::new()
            .fill(theme::media_bg())
            .corner_radius(theme::CARD_RADIUS)
            .inner_margin(VECTOR_MARGIN)
    } else {
        egui::Frame::new()
    };
    frame.show(ui, body)
}

/// The zoomed picture over the whole window; Esc, Close or a click outside ends it.
pub fn lightbox(ctx: &egui::Context, media: &MediaCache) {
    let t = &crate::i18n::t().chat;
    let Some(zoom) = media.zoomed() else {
        return;
    };
    let source = zoom.source.as_deref();
    // The inline picture stands in while the one at the window's size is decoded, with a
    // spinner in the header; a failed second decode keeps the inline one.
    media.show(ctx, &zoom.key, false, source);
    let mut shown = media.state(&zoom.key, false);
    let mut upgrading = false;
    // A small raster already at 1:1 has nothing more to give: no second read or decode.
    let sharper = match &shown {
        Some(MediaState::Ready {
            texture,
            size,
            vector,
        }) => {
            let [w, h] = texture.size();
            *vector || w < size.x as usize || h < size.y as usize
        }
        _ => false,
    };
    if sharper {
        media.show(ctx, &zoom.key, true, source);
        match media.state(&zoom.key, true) {
            Some(large @ MediaState::Ready { .. }) => shown = Some(large),
            Some(MediaState::Failed(_)) => {}
            None | Some(MediaState::Loading) => upgrading = true,
        }
    }
    let known = media.known_size(&zoom.key);
    let margins = Vec2::splat(2.0 * f32::from(crate::ui::MODAL_MARGIN));
    let room = ctx.content_rect().size() * LIGHTBOX_SHARE - margins;
    let room = room - egui::vec2(0.0, LIGHTBOX_HEADER);
    let mut close = false;
    let modal = crate::ui::modal(ctx, egui::Id::unique("media_lightbox"))
        .plain()
        .show(ctx, |ui| {
            let sized = match (&shown, known) {
                (Some(MediaState::Ready { size, vector, .. }), _) => Some((*size, *vector)),
                (None | Some(MediaState::Loading), known) => known,
                _ => None,
            };
            let (fitted, around) = match sized {
                Some((size, vector)) => {
                    let around = padding(vector);
                    (fit(size, room - around), around)
                }
                None => (SKELETON, Vec2::ZERO),
            };
            ui.set_width((fitted.x + around.x).max(LIGHTBOX_MIN_WIDTH).min(room.x));
            let header = ui
                .scope(|ui| {
                    egui::Sides::new().shrink_left().truncate().show(
                        ui,
                        |ui| {
                            ui.label(RichText::new(&zoom.title).strong());
                        },
                        |ui| close = ui.button(t.rich_close).clicked(),
                    );
                })
                .response
                .rect;
            if upgrading {
                // At the top center, so the Close button never moves. egui's own spinner repaints
                // every frame, so it turns smoothly.
                // A backing keeps it clear of a long title running under it.
                ui.painter().rect_filled(
                    egui::Rect::from_center_size(header.center(), egui::vec2(22.0, 18.0)),
                    egui::CornerRadius::ZERO,
                    theme::bg_raised(),
                );
                egui::Spinner::new()
                    .size(14.0)
                    .color(theme::accent())
                    .paint_at(
                        ui,
                        egui::Rect::from_center_size(header.center(), egui::vec2(14.0, 14.0)),
                    );
            }
            ui.vertical_centered(|ui| match &shown {
                Some(MediaState::Ready {
                    texture, vector, ..
                }) => {
                    framed(ui, *vector, |ui| {
                        ui.add(
                            egui::Image::new((texture.id(), fitted))
                                .fit_to_exact_size(fitted)
                                .alt_text(&zoom.title),
                        );
                    });
                }
                Some(MediaState::Failed(reason)) => {
                    ui.colored_label(theme::danger(), (t.rich_image_failed)(reason));
                }
                None | Some(MediaState::Loading) => {
                    let size = ui.spacing().interact_size.y;
                    ui.allocate_ui_with_layout(
                        fitted + around,
                        egui::Layout::centered_and_justified(egui::Direction::TopDown),
                        |ui| crate::ui::spinner(ui, size),
                    );
                }
            });
        });
    if close || modal.should_close() {
        media.close_zoom();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::canvas::Job;
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;

    struct Chat {
        md_cache: CommonMarkCache,
        links: PathLinks,
        blocks: RichBlocksCache,
        media: MediaCache,
        id: Uuid,
        text: &'static str,
    }

    fn chat(text: &'static str) -> Harness<'static, Chat> {
        let state = Chat {
            md_cache: CommonMarkCache::default(),
            links: PathLinks::default(),
            blocks: RichBlocksCache::default(),
            media: MediaCache::default(),
            id: Uuid::new_v4(),
            text,
        };
        let mut harness = Harness::builder().with_size([800.0, 700.0]).build_ui_state(
            |ui, chat: &mut Chat| {
                let mut view = RichView {
                    md_cache: &mut chat.md_cache,
                    links: &mut chat.links,
                    blocks: &mut chat.blocks,
                    media: &chat.media,
                    cwd: Path::new("/no/such/dir"),
                    find: None,
                    shader_owner: ShaderOwner::None,
                };
                view.message(ui, chat.id, chat.text);
                lightbox(ui.ctx(), &chat.media);
            },
            state,
        );
        // The spinners repaint forever, so `run` would never settle.
        harness.step();
        harness
    }

    /// Runs the pending loads here, as `App` does on a worker, and draws the result.
    fn load(harness: &mut Harness<'static, Chat>) -> usize {
        let jobs = harness.state().media.take_jobs();
        let n = jobs.len();
        for loaded in jobs.into_iter().filter_map(|job| job.run()) {
            harness.state().media.on_loaded(&harness.ctx, loaded);
        }
        harness.run_steps(2);
        n
    }

    fn click(harness: &mut Harness<'static, Chat>, label: &str) {
        harness.get_by_label(label).click();
        harness.run_steps(3);
    }

    #[test]
    fn a_schedule_status_tag_is_hidden_outside_code_and_kept_inside() {
        assert_eq!(displayed("plain <b> text"), "plain <b> text");
        assert!(matches!(displayed("no tag"), Cow::Borrowed(_)));
        assert_eq!(
            displayed("Done.\n\n<schedule_status>success</schedule_status>"),
            "Done."
        );
        let code = "Reply with `<schedule_status>blocked</schedule_status>`.";
        assert_eq!(displayed(code), code);

        let h = chat("Report ready.\n\n<schedule_status>blocked</schedule_status>");
        assert!(h.query_by_label_contains("Report ready.").is_some());
        assert!(h.query_by_label_contains("schedule_status").is_none());
        let h = chat("Tell it: `<schedule_status>success</schedule_status>`");
        assert!(h.query_by_label_contains("schedule_status").is_some());
    }

    #[test]
    fn attached_images_are_the_image_mentions_in_order_without_repeats() {
        let text = "look @/tmp/xade-attachments/pasted-1234.png and @\"my dir/shot.WEBP\", \
                    also @docs/ui.svg; mail user@example.png, code @src/main.rs, \
                    again @/tmp/xade-attachments/pasted-1234.png (see @a.png)";
        assert_eq!(
            attached_images(text),
            [
                "/tmp/xade-attachments/pasted-1234.png",
                "my dir/shot.WEBP",
                "docs/ui.svg",
                "a.png"
            ]
        );
        assert!(attached_images("@\"unclosed.png and @ alone @").is_empty());
        assert!(attached_images("").is_empty());
    }

    struct Attached {
        md_cache: CommonMarkCache,
        media: MediaCache,
        text: String,
    }

    fn attached(text: String) -> Harness<'static, Attached> {
        let state = Attached {
            md_cache: CommonMarkCache::default(),
            media: MediaCache::default(),
            text,
        };
        let mut harness = Harness::builder().with_size([800.0, 700.0]).build_ui_state(
            |ui, a: &mut Attached| {
                attached_image_previews(
                    ui,
                    &mut a.md_cache,
                    &a.media,
                    Path::new("/no/such/dir"),
                    Uuid::nil(),
                    &a.text,
                );
            },
            state,
        );
        harness.step();
        harness
    }

    /// Runs the pending loads and draws the result; how many there were.
    fn load_attached(harness: &mut Harness<'static, Attached>) -> usize {
        let jobs = harness.state().media.take_jobs();
        let n = jobs.len();
        for loaded in jobs.into_iter().filter_map(|job| job.run()) {
            harness.state().media.on_loaded(&harness.ctx, loaded);
        }
        harness.run_steps(2);
        n
    }

    #[test]
    fn an_attached_image_previews_and_a_removed_one_is_a_quiet_note() {
        let dir = std::env::temp_dir().join(format!("xade-attach-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (here, gone) = (dir.join("here.png"), dir.join("gone.png"));
        image::RgbaImage::new(4, 4).save(&here).unwrap();

        let mut h = attached(format!("see @{}", here.display()));
        assert!(h.query_by_label("Loading image…").is_some());
        assert_eq!(load_attached(&mut h), 1);
        assert!(h.query_by_label("Zoom").is_some(), "the picture is drawn");
        assert!(h.query_by_label_contains("no longer available").is_none());

        let mut h = attached(format!("see @{}", gone.display()));
        assert_eq!(load_attached(&mut h), 1);
        assert!(h
            .query_by_label_contains("gone.png \u{2014} image no longer available")
            .is_some());
        assert!(h.query_by_label_contains("Could not load image").is_none());
        assert!(h.query_by_label("Retry").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn attach_images(sizes: &[(u32, u32)]) -> (std::path::PathBuf, Vec<String>) {
        let dir = std::env::temp_dir().join(format!("xade-strip-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = sizes
            .iter()
            .enumerate()
            .map(|(i, &(w, h))| {
                let path = dir.join(format!("shot{i}.png"));
                image::RgbaImage::new(w, h).save(&path).unwrap();
                path.display().to_string()
            })
            .collect();
        (dir, paths)
    }

    #[test]
    fn one_attached_picture_is_a_capped_thumbnail() {
        let (dir, paths) = attach_images(&[(2000, 1000)]);
        let mut h = attached(format!("see @{}", paths[0]));
        assert_eq!(load_attached(&mut h), 1);
        let size = h.get_by_label(&paths[0]).rect().size();
        assert!(size.x <= MAX_ATTACH_W && size.y <= MAX_ATTACH_H, "{size:?}");
        assert!(
            size.x > 200.0,
            "scaled down to the cap, not to a dot: {size:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn several_attached_pictures_sit_side_by_side_in_one_band() {
        let (dir, paths) = attach_images(&[(2000, 500), (1000, 1000), (800, 400)]);
        let text = paths
            .iter()
            .map(|p| format!("@{p}"))
            .collect::<Vec<_>>()
            .join(" ");
        let mut h = attached(format!("see {text}"));
        assert_eq!(load_attached(&mut h), 3);
        assert_eq!(
            h.get_all_by_label("Zoom").count(),
            3,
            "every picture is drawn"
        );
        let pictures: Vec<_> = paths.iter().map(|p| h.get_by_label(p).rect()).collect();
        for pair in pictures.windows(2) {
            assert!(pair[1].min.x > pair[0].max.x, "left to right: {pictures:?}");
            assert!(
                (pair[1].min.y - pair[0].min.y).abs() < 1.0,
                "one band, not stacked: {pictures:?}"
            );
        }
        let tallest = pictures.iter().map(|r| r.height()).fold(0.0, f32::max);
        let band = pictures[0].min.y..pictures[0].min.y + MAX_ATTACH_H + 1.0;
        assert!(band.contains(&(pictures[0].min.y + tallest)), "{tallest}");
        // Each is a thumbnail of its own, never crushed by the room the row has left.
        for path in &paths {
            let size = h.get_by_label(path).rect().size();
            assert!(size.x <= MAX_ATTACH_W && size.y <= MAX_ATTACH_H, "{size:?}");
            assert!(size.x > 100.0, "not squeezed: {size:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn consecutive_assistant_images_sit_side_by_side_and_a_single_one_stays_large() {
        let (dir, paths) = attach_images(&[(2000, 500), (1000, 1000), (2000, 1000)]);
        let leak = |text: String| -> &'static str { Box::leak(text.into_boxed_str()) };

        let mut h = chat(leak(format!(
            "![first]({})\n\n![second]({})\n\n![third]({})",
            paths[0], paths[1], paths[2]
        )));
        assert_eq!(load(&mut h), 3);
        let rects: Vec<_> = ["first", "second", "third"]
            .iter()
            .map(|alt| h.get_by_label(alt).rect())
            .collect();
        for pair in rects.windows(2) {
            assert!(pair[1].min.x > pair[0].max.x, "left to right: {rects:?}");
            assert!(
                (pair[1].min.y - pair[0].min.y).abs() < 1.0,
                "one band, not stacked: {rects:?}"
            );
        }
        for r in &rects {
            assert!(
                r.width() <= MAX_ATTACH_W && r.height() <= MAX_ATTACH_H,
                "{r:?}"
            );
        }

        // A lone picture keeps the full inline size.
        let mut h = chat(leak(format!("![alone]({})", paths[2])));
        assert_eq!(load(&mut h), 1);
        let size = h.get_by_label("alone").rect().size();
        assert!(size.x > MAX_ATTACH_W, "{size:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_attached_image_outside_the_folder_and_temp_is_never_read() {
        let mut h = attached("see @/etc/xade-secret.png".into());
        assert_eq!(load_attached(&mut h), 0, "nothing is loaded");
        assert!(h.query_by_label("Loading image…").is_none());
        assert!(h.query_by_label_contains("no longer available").is_none());
        assert!(h.query_by_label_contains("Could not load image").is_none());
    }

    const SVG: &str = "```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 4 2\">\
                       <rect width=\"4\" height=\"2\"/></svg>\n```";

    #[test]
    fn an_svg_loads_into_a_picture_with_its_source_and_a_lightbox() {
        let mut h = chat(SVG);
        assert!(h.query_by_label("Rendering SVG…").is_some());
        assert_eq!(load(&mut h), 1);
        assert!(h.query_by_label("Rendering SVG…").is_none());

        click(&mut h, "Show source");
        assert!(h.query_by_label("Hide source").is_some());
        click(&mut h, "Hide source");
        assert!(h.query_by_label("Show source").is_some());

        assert!(h.query_by_label("Close").is_none());
        click(&mut h, "Zoom");
        assert!(h.query_by_label("Close").is_some());
        assert_eq!(load(&mut h), 1, "drawn again at the window's size");
        click(&mut h, "Close");
        assert!(h.query_by_label("Close").is_none());
        assert_eq!(load(&mut h), 0);
    }

    #[test]
    fn the_lightbox_shows_the_thumbnail_with_a_spinner_until_the_sharp_picture_lands() {
        let dir = std::env::temp_dir().join(format!("xade-lightbox-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("big.png");
        image::RgbaImage::new(3000, 1500).save(&path).unwrap();
        let text: &'static str = Box::leak(format!("![shot]({})", path.display()).into_boxed_str());
        let mut h = chat(text);
        assert_eq!(load(&mut h), 1, "the inline preview");
        let key = MediaKey::File(path.clone());
        let pictures = |h: &Harness<'static, Chat>| h.get_all_by_label("shot").count();
        assert_eq!(pictures(&h), 1, "the thumbnail");
        h.run_steps(2);
        assert!(
            !h.ctx.has_requested_repaint(),
            "nothing animates before the zoom"
        );

        click(&mut h, "Zoom");
        assert!(h.query_by_label("Close").is_some());
        let state = h.state().media.state(&key, true);
        assert!(matches!(state, Some(MediaState::Loading)), "decoding");
        // The title, the chat's picture and the lightbox's thumbnail; the spinner turns
        // every frame.
        assert_eq!(pictures(&h), 3);
        h.step();
        assert!(h.ctx.has_requested_repaint(), "a smooth spinner");

        assert_eq!(load(&mut h), 1, "the full-size decode");
        let state = h.state().media.state(&key, true);
        assert!(matches!(state, Some(MediaState::Ready { .. })));
        // The sharp picture replaces the lightbox's thumbnail.
        assert_eq!(pictures(&h), 3);
        h.run_steps(2);
        assert!(!h.ctx.has_requested_repaint(), "the spinner is gone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_small_image_already_at_native_size_is_not_decoded_again_for_the_lightbox() {
        let dir = std::env::temp_dir().join(format!("xade-lightbox-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("small.png");
        image::RgbaImage::new(40, 20).save(&path).unwrap();
        let text: &'static str = Box::leak(format!("![tiny]({})", path.display()).into_boxed_str());
        let mut h = chat(text);
        assert_eq!(load(&mut h), 1, "the inline preview");

        click(&mut h, "Zoom");
        assert!(h.query_by_label("Close").is_some());
        assert!(h.state().media.state(&MediaKey::File(path), true).is_none());
        assert_eq!(load(&mut h), 0, "no second job");
        h.run_steps(2);
        assert!(!h.ctx.has_requested_repaint(), "no spinner");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_image_says_why_and_retries() {
        let mut h = chat("![chart](chart.png)");
        assert!(h.query_by_label("Loading image…").is_some());
        assert_eq!(load(&mut h), 1);
        assert!(h.query_by_label_contains("Could not load image").is_some());
        assert!(h.query_by_label("Show source").is_none());
        assert!(h.query_by_label("Open URL").is_none());
        click(&mut h, "Retry");
        assert!(h.query_by_label("Loading image…").is_some());
        assert_eq!(load(&mut h), 1);
    }

    #[test]
    fn a_web_image_offers_its_address_and_other_schemes_are_refused() {
        let mut h = chat("![x](ftp://example.invalid/x.png)");
        load(&mut h);
        assert!(h.query_by_label_contains("only http and https").is_some());
        assert!(h.query_by_label("Open URL").is_none());
    }

    #[test]
    fn a_canvas_card_shows_its_source_and_follows_the_open() {
        let text = "```canvas Demo\n<p>hi</p>\n```";
        let mut h = chat(text);
        for label in ["CANVAS", "Demo", "9 B", "Open"] {
            assert!(h.query_by_label(label).is_some(), "{label}");
        }
        click(&mut h, "Show source");
        click(&mut h, "Hide source");
        assert!(h.query_by_label("Show source").is_some());

        click(&mut h, "Open");
        assert!(h.query_by_label("Opening…").is_some());
        assert!(h.query_by_label("Open").is_none());
        let jobs = h.state().media.canvases.take_jobs();
        let [Job::Canvas { hash, title, .. }] = jobs.as_slice() else {
            panic!("one canvas job, got {jobs:?}");
        };
        assert_eq!(title, "Demo");
        // The browser is not started here: the result is what `App` would deliver.
        h.state().media.canvases.finished(*hash, true);
        h.run_steps(2);
        assert!(h.query_by_label("Opened in browser").is_some());
    }

    #[test]
    fn a_failed_shader_shows_its_source_by_default_and_can_hide_it() {
        let text = "```shader Broken\n// unique-source-marker\nfn image(pixel: vec2f) -> vec4f { return nope; }\n```";
        let mut h = chat(text);
        assert!(h.query_by_label("Hide source").is_some());
        assert!(h
            .query_by_role(egui::accesskit::Role::MultilineTextInput)
            .is_some());
        click(&mut h, "Hide source");
        assert!(h
            .query_by_role(egui::accesskit::Role::MultilineTextInput)
            .is_none());
        assert!(h.query_by_label("Show source").is_some());
        click(&mut h, "Show source");
        assert!(h
            .query_by_role(egui::accesskit::Role::MultilineTextInput)
            .is_some());
    }

    #[test]
    fn a_shader_error_ends_without_blank_lines() {
        use egui_kittest::kittest::NodeT as _;
        let h = chat("```shader\nfn image(pixel: vec2f) -> vec4f { return nope; }\n```");
        let error = h.get_by_label_contains("nope").accesskit_node().value();
        let error = error.expect("error text");
        assert_eq!(error, error.trim_end());
    }

    #[test]
    fn shader_code_without_an_image_function_is_a_plain_code_block() {
        let h = chat("```shader\nvoid mainImage(out vec4 c, in vec2 p) {}\n```");
        assert!(h.query_by_label("Run").is_none());
        assert!(h.query_by_label("SHADER").is_none());
        assert!(h
            .query_by_role(egui::accesskit::Role::MultilineTextInput)
            .is_some());
    }

    #[test]
    fn a_shader_card_fits_a_laptop_window() {
        let mut h = chat("```shader\n// @slider gain 0.0 1.0 0.5\nfn image(pixel: vec2f) -> vec4f { return vec4f(params.gain); }\n```\n\nafter");
        h.set_size(egui::vec2(1280.0, 800.0));
        h.run_steps(3);
        assert!(h.get_by_label("Run").rect().top() >= 0.0);
        // The app's header and composer take the rest of an 800-point-tall window.
        let bottom = h.get_by_label("after").rect().bottom();
        assert!(bottom < 500.0, "card and next line end at {bottom}");
    }

    #[test]
    fn a_picture_off_screen_is_not_loaded() {
        let text = Box::leak(format!("{}![x](x.png)", "line\n\n".repeat(80)).into_boxed_str());
        let h = chat(text);
        assert!(h.state().media.take_jobs().is_empty());
    }
}
