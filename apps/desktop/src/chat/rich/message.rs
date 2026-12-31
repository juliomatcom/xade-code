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
use crate::chat::canvas::live::LiveCardKey;
use crate::chat::canvas::ui::{self as canvas_ui, CanvasControlCtx};
use crate::chat::canvas::SnapshotKey;
use crate::chat::media::{self, MediaCache, MediaKey, MediaState, Zoom};
use crate::chat::result_card::{replay_control, save_picture_button};
use crate::chat::shader::{self, ShaderOwner};
use crate::settings::theme;
use crate::ui::controls;
use crate::ui::icons;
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
    /// Pictures already shown by an open result card, skipped in the message body.
    pub skip_media: &'a [MediaKey],
    /// The result card is open and already shows the checks block.
    pub hide_checks: bool,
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
            let skipped = |dest: &str| {
                let key = MediaKey::image(dest, self.cwd);
                self.skip_media.contains(&key)
            };
            let kept: Vec<(&str, &str)> = run
                .iter()
                .copied()
                .filter(|(_, dest)| !skipped(dest))
                .collect();
            if !run.is_empty() && kept.len() != run.len() {
                if kept.len() > 1 {
                    let pictures = kept.iter().enumerate().map(|(n, &(alt, dest))| {
                        let picture = Picture {
                            key: MediaKey::image(dest, self.cwd),
                            title: if alt.is_empty() { dest } else { alt },
                            source: None,
                            attachment: false,
                            strip: true,
                            owner: self.shader_owner,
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
                } else if let Some(&(alt, dest)) = kept.first() {
                    let picture = Picture {
                        key: MediaKey::image(dest, self.cwd),
                        title: if alt.is_empty() { dest } else { alt },
                        source: None,
                        attachment: false,
                        strip: false,
                        owner: self.shader_owner,
                    };
                    picture.show(
                        ui,
                        self.md_cache,
                        self.media,
                        egui::Id::unique(("rich_img", id, i, 0)),
                    );
                }
                i += consumed;
                continue;
            }
            if run.len() > 1 {
                let pictures = kept.iter().enumerate().map(|(n, &(alt, dest))| {
                    let picture = Picture {
                        key: MediaKey::image(dest, self.cwd),
                        title: if alt.is_empty() { dest } else { alt },
                        source: None,
                        attachment: false,
                        strip: true,
                        owner: self.shader_owner,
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
                RichBlock::Checks { source } => {
                    let marker = matches!(
                        xade_proof::parse_checks(source),
                        Some(xade_proof::ChecksBlock::View | xade_proof::ChecksBlock::Off)
                    );
                    if !marker && !self.hide_checks {
                        let block_id = egui::Id::unique(("rich_checks", self.shader_owner, id, i));
                        draw_checks(ui, source, block_id);
                    }
                }
                RichBlock::Svg { hash, .. } if self.skip_media.contains(&MediaKey::Svg(hash)) => {}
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

/// The images a user message attaches with `#path` / `#"path with spaces"` or an old chat's
/// `@path` / `@"path with spaces"`, in order and without repeats. The symbol counts at the start
/// or after whitespace (so an email does not), and only paths with an image extension. Never
/// touches the disk.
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
        let starts = matches!(c, '#' | '@') && prev_space;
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

/// Whether `text` names pictures that show under it.
pub fn has_attached_images(text: &str) -> bool {
    !attached_images(text).is_empty()
}

/// Previews under a user message of the images it attaches. A path Xade Code may not read is
/// skipped (its `#path` text is already in the message); one that is gone shows a quiet note.
pub fn attached_image_previews(
    ui: &mut egui::Ui,
    cache: &mut CommonMarkCache,
    media: &MediaCache,
    cwd: &Path,
    owner: ShaderOwner,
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
                owner,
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
                owner,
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
                owner,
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
                owner,
                streaming,
            };
            card.show(ui, cache, media, id);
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
        RichBlock::Checks { source } => draw_checks(ui, source, id),
        RichBlock::Streaming { kind, title, bytes } => streaming_card(ui, kind, title, bytes),
    }
}

fn draw_checks(ui: &mut egui::Ui, source: &str, id: egui::Id) {
    let Some(xade_proof::ChecksBlock::Report(report)) = xade_proof::parse_checks(source) else {
        return;
    };
    let rows = xade_proof::reported_rows(&report);
    crate::chat::checks::show_rows_with_cut(
        ui,
        &rows,
        report.cut,
        None,
        time::OffsetDateTime::UNIX_EPOCH,
        None,
        id,
    );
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
    secondary_button(label)
}

/// Fixed body height so placeholder and snapshot do not jump when it lands.
const CANVAS_SNAPSHOT_HEIGHT: f32 = 280.0;

/// A `canvas` block: its card, with an inline snapshot when Chromium is available and the
/// unchanged Open-in-browser fallback otherwise.
#[derive(Clone, Copy)]
struct Canvas<'a> {
    title: &'a str,
    source: &'a str,
    hash: u64,
    owner: ShaderOwner,
    streaming: bool,
}

impl Canvas<'_> {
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
        media.canvases.drain_snapshot_results(ui.ctx());
        media.canvases.drain_live(ui.ctx());
        let snapshots_on = !self.streaming && !media.canvases.snapshot_unavailable();
        let snap_key = crate::chat::canvas::snapshot_key(self.hash, ui.ctx().pixels_per_point());
        let live_card = LiveCardKey::new(self.owner, self.hash);
        let live_active = snapshots_on && media.canvases.live.is_live(live_card);
        let live_error = media.canvases.live.ended_error(live_card);
        let preview_open = snapshots_on && media.canvases.live.preview_open(live_card);
        if preview_open
            && !matches!(
                media.canvases.snapshot_state(&snap_key),
                Some(MediaState::Ready { .. })
            )
        {
            if let Some(image) = media.canvases.live.last_good(live_card) {
                media.canvases.store_live_frame(ui.ctx(), snap_key, image);
            }
        }
        let current = snapshots_on
            .then(|| media.canvases.snapshot_state(&snap_key))
            .flatten();
        let fallback = snapshots_on
            .then(|| media.canvases.snapshot_fallback(self.hash, &snap_key))
            .flatten();
        let displayed: Option<(SnapshotKey, MediaState)> = match &current {
            Some(state @ MediaState::Ready { .. }) => Some((snap_key, state.clone())),
            _ => fallback.clone(),
        };
        let ready = displayed
            .as_ref()
            .is_some_and(|(_, state)| matches!(state, MediaState::Ready { .. }));
        let needs_preview = snapshots_on
            && media
                .canvases
                .snapshot_needs_preview(self.hash, self.source);
        let mut preview_clicked = false;
        let mut interact_clicked = false;
        let frame = egui::Frame::new()
            .fill(theme::glass(theme::bg_raised()))
            .corner_radius(theme::CARD_RADIUS)
            .inner_margin(egui::Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.push_id(id, |ui| {
                    egui::Sides::new()
                        .height(canvas_ui::card_control_height(ui))
                        .shrink_left()
                        .truncate()
                        .show(
                            ui,
                            |ui| {
                                controls::badge(ui, t.rich_canvas_badge, theme::accent());
                                if live_active {
                                    controls::badge(ui, t.rich_canvas_live, theme::ok());
                                }
                                ui.label(RichText::new(self.title).strong());
                                let size = format_bytes(self.source.len());
                                ui.colored_label(theme::text_muted(), size);
                            },
                            // Laid out from the right.
                            |ui| {
                                let controls = canvas_ui::controls(
                                    ui,
                                    media,
                                    CanvasControlCtx {
                                        owner: self.owner,
                                        title: self.title,
                                        source: self.source,
                                        hash: self.hash,
                                        snapshot_key: snap_key,
                                        snapshots_on,
                                        live_active,
                                        ready,
                                        preview_open,
                                        open_window_button: true,
                                        show_source: Some(open),
                                        icon_controls: false,
                                        displayed_key: displayed.as_ref().map(|(key, _)| *key),
                                    },
                                );
                                if controls.source_toggle {
                                    open = !open;
                                }
                            },
                        );
                    if snapshots_on {
                        ui.add_space(6.0);
                        if live_active {
                            if preview_open {
                                if let Some((shown_key, state)) = &displayed {
                                    media
                                        .canvases
                                        .touch_snapshot(shown_key, ui.ctx().cumulative_pass_nr());
                                    self.snapshot_picture(ui, media, *shown_key, state, false);
                                } else {
                                    self.loading_placeholder(ui);
                                }
                            } else {
                                self.live_body(ui, media, live_card, displayed.as_ref());
                            }
                        } else if needs_preview && displayed.is_none() {
                            ui.horizontal_wrapped(|ui| {
                                if ui
                                    .add(canvas_ui::card_button(ui, t.rich_canvas_show_preview))
                                    .clicked()
                                {
                                    media.canvases.allow_snapshot_preview(self.hash);
                                    preview_clicked = true;
                                }
                                if ui
                                    .add(canvas_ui::card_button(ui, t.rich_canvas_interact))
                                    .clicked()
                                {
                                    interact_clicked = true;
                                }
                            });
                            if let Some(error) = &live_error {
                                self.live_error_row(ui, media, snap_key, error);
                            }
                        } else {
                            self.snapshot_body(
                                ui,
                                media,
                                &snap_key,
                                current.as_ref(),
                                displayed.as_ref(),
                                true,
                            );
                            if let Some(error) = &live_error {
                                self.live_error_row(ui, media, snap_key, error);
                            }
                        }
                    }
                });
            });
        if open != was_open {
            ui.data_mut(|d| d.insert_temp(open_id, open));
        }
        let visible = ui.is_rect_visible(frame.response.rect);
        if interact_clicked {
            canvas_ui::interact(ui, media, self.owner, self.hash, snap_key, self.source);
        }
        if open {
            code(ui, cache, id.with("code"), "html", self.source);
        }
        if snapshots_on && visible {
            if live_active {
                if preview_open {
                    if !needs_preview || preview_clicked {
                        media
                            .canvases
                            .request_snapshot(ui.ctx(), snap_key, self.source);
                    }
                } else {
                    media.canvases.live.card_drawn(ui.ctx(), live_card);
                }
            } else if !needs_preview || preview_clicked {
                media
                    .canvases
                    .request_snapshot(ui.ctx(), snap_key, self.source);
            }
        }
    }

    fn live_body(
        &self,
        ui: &mut egui::Ui,
        media: &MediaCache,
        card: LiveCardKey,
        displayed: Option<&(SnapshotKey, MediaState)>,
    ) {
        let t = &crate::i18n::t().chat;
        if !media
            .canvases
            .live
            .show_live_picture(ui, card, self.title, media.points.any_active())
        {
            if let Some((key, state)) = displayed {
                self.snapshot_picture(ui, media, *key, state, false);
            } else {
                self.loading_placeholder(ui);
            }
        }
        if let Some(reading) = media.canvases.live.low_memory() {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                let free = reading.available_mb.to_string();
                let message = match reading.browser_mb {
                    Some(browser) => {
                        (t.rich_canvas_low_memory_browser)(&free, &browser.to_string())
                    }
                    None => (t.rich_canvas_low_memory)(&free),
                };
                ui.colored_label(theme::warn(), message);
                if ui
                    .add(canvas_ui::card_button(ui, t.rich_canvas_freeze))
                    .clicked()
                {
                    media.canvases.live.freeze(ui.ctx(), self.owner, self.hash);
                }
            });
        }
    }

    fn live_error_row(
        &self,
        ui: &mut egui::Ui,
        media: &MediaCache,
        snap_key: SnapshotKey,
        error: &str,
    ) {
        canvas_ui::live_error_row(ui, media, self.owner, snap_key, self.source, error);
    }

    fn loading_placeholder(&self, ui: &mut egui::Ui) {
        let t = &crate::i18n::t().chat;
        egui::Frame::new()
            .fill(theme::glass(theme::bg_terminal()))
            .corner_radius(theme::CARD_RADIUS)
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), CANVAS_SNAPSHOT_HEIGHT - 16.0),
                    egui::Layout::centered_and_justified(egui::Direction::TopDown),
                    |ui| {
                        ui.label(RichText::new(t.rich_canvas_loading).color(theme::text_muted()));
                    },
                );
            });
    }

    fn snapshot_body(
        &self,
        ui: &mut egui::Ui,
        media: &MediaCache,
        key: &SnapshotKey,
        current: Option<&MediaState>,
        displayed: Option<&(SnapshotKey, MediaState)>,
        wake_live: bool,
    ) {
        let t = &crate::i18n::t().chat;
        if let Some((shown_key, state)) = displayed {
            media
                .canvases
                .touch_snapshot(shown_key, ui.ctx().cumulative_pass_nr());
            self.snapshot_picture(ui, media, *shown_key, state, wake_live);
        }
        match current {
            Some(MediaState::Ready { .. }) => {}
            Some(MediaState::Failed(reason)) => {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(theme::danger(), (t.rich_canvas_failed)(reason));
                    if ui.add(canvas_ui::card_button(ui, t.rich_retry)).clicked() {
                        media.canvases.retry_snapshot(key);
                    }
                });
            }
            None | Some(MediaState::Loading) => {
                if displayed.is_none() {
                    self.loading_placeholder(ui);
                }
            }
        }
    }

    fn snapshot_picture(
        &self,
        ui: &mut egui::Ui,
        media: &MediaCache,
        key: SnapshotKey,
        state: &MediaState,
        wake_live: bool,
    ) {
        let MediaState::Ready { texture, size, .. } = state else {
            return;
        };
        let room = egui::vec2(ui.available_width().min(560.0), CANVAS_SNAPSHOT_HEIGHT);
        let fitted = fit(*size, room);
        let response = ui.add(
            egui::Image::new((texture.id(), fitted))
                .fit_to_exact_size(fitted)
                .alt_text(self.title)
                .sense(if wake_live {
                    egui::Sense::click()
                } else {
                    egui::Sense::hover()
                }),
        );
        if wake_live
            && response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
        {
            canvas_ui::interact(ui, media, self.owner, self.hash, key, self.source);
        }
    }
}

pub(crate) fn lightbox_point_id(key: &MediaKey) -> egui::Id {
    egui::Id::unique(("media_lightbox_point", key))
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
    /// The chat window that owns Point & Fix.
    owner: ShaderOwner,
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
                    ..
                }) => {
                    // Never larger than 1:1.
                    let fitted = fit(*size, room - padding(*vector)).min(*size);
                    let framed = framed(ui, *vector, |ui| {
                        let image = egui::Image::new((texture.id(), fitted))
                            .fit_to_exact_size(fitted)
                            .alt_text(self.title)
                            .sense(egui::Sense::click());
                        let picture = ui.add(image).on_hover_cursor(egui::CursorIcon::ZoomIn);
                        replay_control(ui, media, &self.key, false, &picture);
                        picture.clicked()
                    });
                    let save_id = id.with("save");
                    if save_picture_button(ui, framed.response.rect, save_id) {
                        media.save(&self.key, self.title, self.source);
                    }
                    ui.horizontal(|ui| {
                        let zoom = ui.add(secondary_small_button(t.rich_zoom)).clicked();
                        if zoom || framed.inner {
                            media.zoom(Zoom {
                                key: self.key.clone(),
                                title: self.title.to_string(),
                                source: self.source.map(Into::into),
                                owner: self.owner,
                            });
                        }
                        if self.owner != ShaderOwner::None
                            && ui
                                .add(secondary_small_button(t.point_and_fix))
                                .on_hover_text(t.point_and_fix)
                                .clicked()
                        {
                            media.zoom_to_point(Zoom {
                                key: self.key.clone(),
                                title: self.title.to_string(),
                                source: self.source.map(Into::into),
                                owner: self.owner,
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
            media.play(ui.ctx(), &self.key, false);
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
    let mut large_shown = false;
    // A small raster already at 1:1 has nothing more to give: no second read or decode.
    let sharper = match &shown {
        Some(MediaState::Ready {
            texture,
            size,
            vector,
            ..
        }) => {
            let [w, h] = texture.resolution();
            *vector || w < size.x as usize || h < size.y as usize
        }
        _ => false,
    };
    if sharper {
        media.show(ctx, &zoom.key, true, source);
        match media.state(&zoom.key, true) {
            Some(large @ MediaState::Ready { .. }) => {
                shown = Some(large);
                large_shown = true;
            }
            Some(MediaState::Failed(_)) => {}
            None | Some(MediaState::Loading) => upgrading = true,
        }
    }
    media.play(ctx, &zoom.key, large_shown);
    let known = media.known_size(&zoom.key);
    let margins = Vec2::splat(2.0 * f32::from(crate::ui::MODAL_MARGIN));
    let room = ctx.content_rect().size() * LIGHTBOX_SHARE - margins;
    let room = room - egui::vec2(0.0, LIGHTBOX_HEADER);
    let point_id = lightbox_point_id(&zoom.key);
    let live_source = match (&zoom.key, zoom.owner) {
        (MediaKey::Snapshot(key), owner) if owner != ShaderOwner::None => {
            let card = crate::chat::canvas::live::LiveCardKey::new(owner, key.source_hash);
            media.canvases.live.is_live(card).then_some(key.source_hash)
        }
        _ => None,
    };
    let mut close = false;
    let modal = crate::ui::modal(ctx, egui::Id::unique("media_lightbox"))
        .plain()
        .show(ctx, |ui| {
            let _ = crate::chat::point::cancel_on_escape(ui, &media.points, point_id);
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
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&zoom.title).strong());
                                if media.points.is_active(point_id) {
                                    ui.label(
                                        RichText::new(t.point_picking_hint)
                                            .small()
                                            .color(theme::text_muted()),
                                    );
                                }
                            });
                        },
                        |ui| {
                            // Right to left: the X sits at the far right.
                            close = controls::window_button(ui, icons::CLOSE, t.rich_close, "")
                                .clicked();
                            if matches!(shown, Some(MediaState::Ready { .. }))
                                && controls::window_button(
                                    ui,
                                    icons::DOWNLOAD,
                                    t.rich_save_image,
                                    "",
                                )
                                .clicked()
                            {
                                media.save(&zoom.key, &zoom.title, source);
                            }
                            if zoom.owner != ShaderOwner::None
                                && controls::window_button_active(
                                    ui,
                                    icons::COMPUTER,
                                    t.point_and_fix,
                                    "",
                                    media.points.is_active(point_id),
                                )
                                .clicked()
                            {
                                media.points.toggle(point_id);
                            }
                        },
                    );
                })
                .response
                .rect;
            if upgrading {
                // At the top center, so the Close button never moves. It asks for every frame, so it
                // turns smoothly here.
                // A backing keeps it clear of a long title running under it.
                ui.painter().rect_filled(
                    egui::Rect::from_center_size(header.center(), egui::vec2(22.0, 18.0)),
                    egui::CornerRadius::ZERO,
                    theme::bg_raised(),
                );
                crate::ui::paint_spinner(
                    ui.painter(),
                    egui::Rect::from_center_size(header.center(), egui::vec2(14.0, 14.0)),
                );
                ui.ctx().request_repaint();
            }
            ui.vertical_centered(|ui| match &shown {
                Some(MediaState::Ready {
                    image,
                    texture,
                    vector,
                    ..
                }) => {
                    let mut image_rect = egui::Rect::NOTHING;
                    framed(ui, *vector, |ui| {
                        let response = ui.add(
                            egui::Image::new((texture.id(), fitted))
                                .fit_to_exact_size(fitted)
                                .alt_text(&zoom.title),
                        );
                        replay_control(ui, media, &zoom.key, large_shown, &response);
                        image_rect = response.rect;
                    });
                    if !upgrading
                        && media.points.is_active(point_id)
                        && crate::chat::point::show_overlay(
                            ui,
                            image_rect,
                            image.as_ref(),
                            *vector,
                            zoom.owner,
                            &media.points,
                            point_id,
                            live_source,
                        )
                    {
                        close = true;
                    }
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
        media.points.cancel();
        media.close_zoom();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::canvas::Job;
    use crate::chat::media::tests::{gif, BLUE, RED};
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;

    struct Chat {
        md_cache: CommonMarkCache,
        links: PathLinks,
        blocks: RichBlocksCache,
        media: MediaCache,
        id: Uuid,
        text: &'static str,
        owner: ShaderOwner,
    }

    fn chat(text: &'static str) -> Harness<'static, Chat> {
        chat_owned(text, ShaderOwner::None)
    }

    fn chat_owned(text: &'static str, owner: ShaderOwner) -> Harness<'static, Chat> {
        let state = Chat {
            md_cache: CommonMarkCache::default(),
            links: PathLinks::default(),
            blocks: RichBlocksCache::default(),
            media: MediaCache::default(),
            id: Uuid::new_v4(),
            text,
            owner,
        };
        let mut harness = Harness::builder()
            .with_context_setup(crate::settings::theme::apply)
            .with_size([800.0, 700.0])
            .build_ui_state(
                |ui, chat: &mut Chat| {
                    let mut view = RichView {
                        md_cache: &mut chat.md_cache,
                        links: &mut chat.links,
                        blocks: &mut chat.blocks,
                        media: &chat.media,
                        cwd: Path::new("/no/such/dir"),
                        find: None,
                        shader_owner: chat.owner,
                        skip_media: &[],
                        hide_checks: false,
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

    /// Runs the pending loads here, as `App` does on a worker.
    fn run_jobs(harness: &mut Harness<'static, Chat>) -> usize {
        let jobs = harness.state().media.take_jobs();
        let n = jobs.len();
        for loaded in jobs.into_iter().filter_map(|job| job.run()) {
            harness.state().media.on_loaded(&harness.ctx, loaded);
        }
        n
    }

    /// Runs the pending loads and draws the result.
    fn load(harness: &mut Harness<'static, Chat>) -> usize {
        let n = run_jobs(harness);
        harness.run_steps(2);
        n
    }

    fn click(harness: &mut Harness<'static, Chat>, label: &str) {
        harness.get_by_label(label).click();
        harness.run_steps(3);
    }

    #[test]
    fn every_picture_has_a_save_button_that_does_not_open_the_lightbox() {
        let save = crate::i18n::EN.chat.rich_save_image;
        let svg = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 300 160'><rect width='300' height='160' fill='red'/></svg>";
        let text: &'static str = format!("```svg\n{svg}\n```").leak();
        let mut h = chat(text);
        assert!(h.query_by_label(save).is_none(), "nothing to save yet");
        load(&mut h);
        let picture = h.get_by_label("SVG").rect();
        let button = h.get_by_label(save).rect();
        assert!(picture.expand(12.0).contains_rect(button));
        assert!(button.center().x > picture.center().x && button.center().y < picture.center().y);
        click(&mut h, save);
        assert!(h.state().media.zoomed().is_none());
        let mut saves = h.state().media.take_saves();
        assert_eq!(saves.len(), 1);
        let (name, bytes) = saves.remove(0).read().unwrap();
        assert_eq!(name, "image.svg");
        assert!(String::from_utf8(bytes).unwrap().contains("fill='red'"));

        // The full-size view has its own.
        click(&mut h, "Zoom");
        assert_eq!(h.query_all_by_label(save).count(), 2);
        h.query_all_by_label(save).last().unwrap().click();
        h.run_steps(3);
        assert_eq!(h.state().media.take_saves().len(), 1);

        // A picture attached to a prompt saves under its own name, byte for byte.
        let dir = std::env::temp_dir().join(format!("xade-save-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shot.PNG");
        std::fs::write(&path, media::tests::png(40, 24)).unwrap();
        let mut h = attached(format!("see #{}", path.display()));
        load_attached(&mut h);
        h.get_by_label(save).click();
        h.run_steps(3);
        let (name, bytes) = h.state().media.take_saves().remove(0).read().unwrap();
        assert_eq!(name, "shot.PNG");
        assert_eq!(bytes, std::fs::read(&path).unwrap());
        let _ = std::fs::remove_dir_all(dir);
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
        let text = "look #/tmp/xade-attachments/pasted-1234.png and #\"my dir/shot.WEBP\", \
                    also #docs/ui.svg; mail user@example.png, code #src/main.rs, \
                    old @/tmp/xade-attachments/pasted-1234.png or @old.png \
                    again #/tmp/xade-attachments/pasted-1234.png (see #a.png)";
        assert_eq!(
            attached_images(text),
            [
                "/tmp/xade-attachments/pasted-1234.png",
                "my dir/shot.WEBP",
                "docs/ui.svg",
                "old.png",
                "a.png"
            ]
        );
        assert!(attached_images("#\"unclosed.png and # alone @").is_empty());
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
        let mut harness = Harness::builder()
            .with_context_setup(crate::settings::theme::apply)
            .with_size([800.0, 700.0])
            .build_ui_state(
                |ui, a: &mut Attached| {
                    attached_image_previews(
                        ui,
                        &mut a.md_cache,
                        &a.media,
                        Path::new("/no/such/dir"),
                        ShaderOwner::None,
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

    fn canvas_hash(text: &'static str) -> u64 {
        let mut blocks = crate::chat::rich::blocks::RichBlocksCache::default();
        let id = Uuid::nil();
        for block in blocks.blocks(id, text) {
            if let crate::chat::rich::blocks::RichBlock::Canvas { hash, .. } = block.view(text) {
                return hash;
            }
        }
        panic!("no canvas block");
    }

    fn unstepped_chat(
        text: &'static str,
        owner: ShaderOwner,
        media: MediaCache,
    ) -> Harness<'static, Chat> {
        let state = Chat {
            md_cache: CommonMarkCache::default(),
            links: PathLinks::default(),
            blocks: RichBlocksCache::default(),
            media,
            id: Uuid::new_v4(),
            text,
            owner,
        };
        Harness::builder()
            .with_size([800.0, 700.0])
            .with_context_setup(crate::settings::theme::apply)
            .build_ui_state(
                |ui, chat: &mut Chat| {
                    let mut view = RichView {
                        md_cache: &mut chat.md_cache,
                        links: &mut chat.links,
                        blocks: &mut chat.blocks,
                        media: &chat.media,
                        cwd: Path::new("/no/such/dir"),
                        find: None,
                        shader_owner: chat.owner,
                        skip_media: &[],
                        hide_checks: false,
                    };
                    view.message(ui, chat.id, chat.text);
                    lightbox(ui.ctx(), &chat.media);
                },
                state,
            )
    }

    #[test]
    fn a_canvas_snapshot_renders_inline_and_point_and_fix_opens_pick_mode() {
        use crate::chat::canvas::snapshot_key;
        let owner = ShaderOwner::Session(xade_core::SessionId::new());
        let text = "```canvas Demo\n<p>hi</p>\n```";
        let hash = canvas_hash(text);
        let mut h = unstepped_chat(
            text,
            owner,
            crate::chat::canvas::media_without_browser_for_test(),
        );
        let key = snapshot_key(hash, h.ctx.pixels_per_point());
        h.state().media.canvases.install_snapshot_for_test(
            &h.ctx,
            key,
            std::sync::Arc::new(egui::ColorImage::filled(
                [4, 2],
                egui::Color32::from_rgb(10, 20, 30),
            )),
        );
        h.step();
        h.run_steps(2);
        assert!(h.query_by_label("Rendering canvas…").is_none());
        assert!(h
            .query_by_label(crate::i18n::EN.chat.point_and_fix)
            .is_some());
        assert!(h.query_by_label("Interact").is_some());
        assert!(h.query_by_label("Open in window").is_some());
        assert!(h.query_by_label("Open in browser").is_none());
        assert!(h.query_by_label("Show source").is_none());
        assert!(h.query_by_label("More").is_some());

        click(&mut h, crate::i18n::EN.chat.point_and_fix);
        assert!(h.query_by_label("Close").is_some(), "lightbox opened");
        let media_key = MediaKey::Snapshot(key);
        assert!(h
            .state()
            .media
            .zoomed()
            .is_some_and(|zoom| zoom.key == media_key));
        assert!(h
            .state()
            .media
            .points
            .is_active(lightbox_point_id(&media_key)));
    }

    #[test]
    fn a_canvas_snapshot_failure_shows_an_error_and_retry() {
        use crate::chat::canvas::snapshot_key;
        let text = "```canvas Demo\n<p>hi</p>\n```";
        let hash = canvas_hash(text);
        let mut h = unstepped_chat(
            text,
            ShaderOwner::None,
            crate::chat::canvas::media_without_browser_for_test(),
        );
        let key = snapshot_key(hash, h.ctx.pixels_per_point());
        h.state()
            .media
            .canvases
            .fail_snapshot_for_test(key, "timed out");
        h.step();
        h.run_steps(2);
        assert!(h
            .query_by_label_contains("Could not render canvas")
            .is_some());
        assert!(h.query_by_label("Retry").is_some());
    }

    #[test]
    fn a_heavy_canvas_waits_for_show_preview_before_queueing() {
        let text = "```canvas Heavy\n<canvas id=\"c\"></canvas><script>document.getElementById('c').getContext('webgl');</script>\n```";
        let mut h = unstepped_chat(text, ShaderOwner::None, MediaCache::default());
        h.step();
        h.run_steps(2);
        assert!(h.query_by_label("Show preview").is_some());
        assert!(h.query_by_label("Interact").is_some());
        assert!(h.query_by_label("Rendering canvas…").is_none());
        assert!(
            !h.state().media.canvases.snapshot_worker_started(),
            "a heavy card does not start the snapshot worker before the click"
        );
        click(&mut h, "Show preview");
        h.run_steps(1);
        assert!(
            h.state().media.canvases.snapshot_worker_started(),
            "the click queues the preview"
        );
        assert!(h.query_by_label("Show preview").is_none());
    }

    #[test]
    fn a_live_canvas_card_shows_controls_memory_banner_and_point_and_fix() {
        use crate::chat::canvas::snapshot_key;
        let owner = ShaderOwner::Session(xade_core::SessionId::new());
        let text = "```canvas Demo\n<p>hi</p>\n```";
        let hash = canvas_hash(text);
        let media = crate::chat::canvas::media_without_browser_for_test();
        let mut h = unstepped_chat(text, owner, media);
        let key = snapshot_key(hash, h.ctx.pixels_per_point());
        let image = std::sync::Arc::new(egui::ColorImage::filled(
            [8, 5],
            egui::Color32::from_rgb(10, 20, 30),
        ));
        h.state()
            .media
            .canvases
            .live
            .simulate_live_for_test(&h.ctx, owner, key, image);
        h.state().media.canvases.live.simulate_memory_for_test(Some(
            crate::chat::canvas::memory::MemoryReading {
                available_mb: 1000,
                browser_mb: Some(42),
            },
        ));
        h.step();
        h.run_steps(2);
        for label in [
            "LIVE",
            crate::i18n::EN.chat.point_and_fix,
            "Open in window",
            "More",
        ] {
            assert!(
                h.query_by_label(label).is_some(),
                "{label} on live canvas card"
            );
        }
        for label in ["Restart", "Open in browser", "Show source"] {
            assert!(
                h.query_by_label(label).is_none(),
                "{label} moved into the overflow menu"
            );
        }
        assert!(
            h.get_all_by_label("Freeze").count() >= 2,
            "one Freeze in the header and one in the low-memory banner"
        );
        let header_freeze = h
            .get_all_by_label("Freeze")
            .map(|node| node.rect())
            .min_by(|a, b| a.min.y.total_cmp(&b.min.y))
            .expect("header Freeze");
        let row = [
            header_freeze,
            h.get_by_label(crate::i18n::EN.chat.point_and_fix).rect(),
            h.get_by_label("Open in window").rect(),
            h.get_by_label("More").rect(),
        ];
        let height = row[0].height();
        let center_y = row[0].center().y;
        for rect in row {
            assert!(
                (rect.height() - height).abs() < 1.0,
                "card text controls share one height: {row:?}"
            );
            assert!(
                (rect.center().y - center_y).abs() < 1.0,
                "card controls share a center line: {row:?}"
            );
        }
        assert!(h
            .query_by_label_contains("Low memory: 1000 MB free")
            .is_some());
        assert!(h.query_by_label_contains("browser 42 MB").is_some());

        click(&mut h, "More");
        for label in ["Restart", "Open in browser", "Show source"] {
            assert!(
                h.query_by_label(label).is_some(),
                "{label} in the overflow menu"
            );
        }
        h.key_press(egui::Key::Escape);
        h.run_steps(2);

        click(&mut h, crate::i18n::EN.chat.point_and_fix);
        let media_key = MediaKey::Snapshot(key);
        assert!(h
            .state()
            .media
            .zoomed()
            .is_some_and(|zoom| zoom.key == media_key));
        assert!(h.state().media.state(&media_key, false).is_some());
        assert!(h
            .state()
            .media
            .points
            .is_active(lightbox_point_id(&media_key)));
    }

    #[test]
    fn a_live_canvas_card_click_focuses_unless_point_pick_is_active() {
        use crate::chat::canvas::snapshot_key;
        let owner = ShaderOwner::Session(xade_core::SessionId::new());
        let text = "```canvas Demo\n<p>hi</p>\n```";
        let hash = canvas_hash(text);
        let media = crate::chat::canvas::media_without_browser_for_test();
        let mut h = unstepped_chat(text, owner, media);
        let key = snapshot_key(hash, h.ctx.pixels_per_point());
        let card = crate::chat::canvas::live::LiveCardKey::new(owner, hash);
        let image = std::sync::Arc::new(egui::ColorImage::filled(
            [8, 5],
            egui::Color32::from_rgb(10, 20, 30),
        ));
        h.state()
            .media
            .canvases
            .live
            .simulate_live_for_test(&h.ctx, owner, key, image);
        h.step();
        h.run_steps(2);
        let picture = h
            .get_all_by_label("Demo")
            .map(|node| node.rect())
            .max_by(|a, b| {
                (a.width() * a.height())
                    .partial_cmp(&(b.width() * b.height()))
                    .unwrap()
            })
            .expect("live picture");
        let pos = picture.center();
        click_pos(&mut h, pos);
        assert!(
            h.state().media.canvases.live.is_focused(card),
            "a click focuses the live tab with no pick active"
        );
        h.state().media.canvases.live.release_focus();
        h.state()
            .media
            .points
            .toggle(egui::Id::unique("pick-active-test"));
        assert!(h.state().media.points.any_active());
        click_pos(&mut h, pos);
        assert!(
            !h.state().media.canvases.live.is_focused(card),
            "an active Point & Fix pick must not focus the live tab"
        );
    }

    #[test]
    fn a_live_canvas_card_shows_last_picture_and_show_window_while_preview_is_open() {
        use crate::chat::canvas::snapshot_key;
        let owner = ShaderOwner::Session(xade_core::SessionId::new());
        let text = "```canvas Demo\n<p>hi</p>\n```";
        let hash = canvas_hash(text);
        let media = crate::chat::canvas::media_without_browser_for_test();
        let mut h = unstepped_chat(text, owner, media);
        let key = snapshot_key(hash, h.ctx.pixels_per_point());
        let image = std::sync::Arc::new(egui::ColorImage::filled(
            [8, 5],
            egui::Color32::from_rgb(10, 20, 30),
        ));
        h.state().media.canvases.install_snapshot_for_test(
            &h.ctx,
            key,
            std::sync::Arc::clone(&image),
        );
        h.state()
            .media
            .canvases
            .live
            .simulate_live_for_test(&h.ctx, owner, key, image);
        h.state()
            .media
            .canvases
            .live
            .set_preview_open(LiveCardKey::new(owner, hash), true);
        h.step();
        h.run_steps(2);
        assert!(h.query_by_label("LIVE").is_some());
        assert!(h.query_by_label("Show window").is_some());
        assert!(h.query_by_label("Open in window").is_none());
        assert!(h.query_by_label("Restart").is_none());
        let card_key = LiveCardKey::new(owner, hash);
        let picture = h
            .get_all_by_label("Demo")
            .map(|node| node.rect())
            .max_by(|a, b| {
                (a.width() * a.height())
                    .partial_cmp(&(b.width() * b.height()))
                    .unwrap()
            })
            .expect("last picture");
        h.get_all_by_label("Demo")
            .find(|node| node.rect() == picture)
            .unwrap()
            .click();
        h.run_steps(2);
        assert!(
            !h.state().media.canvases.live.is_focused(card_key),
            "the chat card neither draws nor sends input while the preview owns the page"
        );
        click(&mut h, "Show window");
        let requests = h.state().media.take_preview_requests();
        assert!(matches!(
            requests.as_slice(),
            [crate::windows::preview::PreviewContent::Canvas {
                owner: got,
                source_hash,
                ..
            }] if *got == owner && *source_hash == hash
        ));
    }

    #[test]
    fn a_failed_live_canvas_shows_the_error_banner_and_restart() {
        use crate::chat::canvas::snapshot_key;
        let owner = ShaderOwner::Session(xade_core::SessionId::new());
        let text = "```canvas Demo\n<p>hi</p>\n```";
        let hash = canvas_hash(text);
        let mut h = unstepped_chat(
            text,
            owner,
            crate::chat::canvas::media_without_browser_for_test(),
        );
        let key = snapshot_key(hash, h.ctx.pixels_per_point());
        h.state().media.canvases.install_snapshot_for_test(
            &h.ctx,
            key,
            std::sync::Arc::new(egui::ColorImage::filled(
                [4, 2],
                egui::Color32::from_rgb(10, 20, 30),
            )),
        );
        h.state().media.canvases.live.simulate_ended_for_test(
            owner,
            hash,
            "the page stopped responding",
        );
        h.step();
        h.run_steps(2);
        assert!(h
            .query_by_label_contains("Could not render canvas: the page stopped responding")
            .is_some());
        assert!(h.query_by_label("Restart").is_some());
        assert!(h.query_by_label("Interact").is_some());
    }

    #[test]
    fn a_canvas_without_chromium_keeps_the_browser_card_unchanged() {
        let media = MediaCache::default();
        media.canvases.mark_snapshots_unavailable_for_test();
        let text = "```canvas Demo\n<p>hi</p>\n```";
        let mut h = unstepped_chat(text, ShaderOwner::None, media);
        h.step();
        assert!(h.query_by_label("Rendering canvas…").is_none());
        for label in ["CANVAS", "Demo", "9 B", "More"] {
            assert!(h.query_by_label(label).is_some(), "{label}");
        }
        click(&mut h, "More");
        for label in ["Open in browser", "Show source"] {
            assert!(h.query_by_label(label).is_some(), "{label}");
        }
    }

    #[test]
    fn a_canvas_card_shows_its_source_and_follows_the_open() {
        let text = "```canvas Demo\n<p>hi</p>\n```";
        let mut h = chat(text);
        for label in ["CANVAS", "Demo", "9 B", "More"] {
            assert!(h.query_by_label(label).is_some(), "{label}");
        }
        click(&mut h, "More");
        click(&mut h, "Show source");
        click(&mut h, "More");
        assert!(h.query_by_label("Hide source").is_some());
        click(&mut h, "Hide source");
        click(&mut h, "More");
        assert!(h.query_by_label("Show source").is_some());

        click(&mut h, "Open in browser");
        click(&mut h, "More");
        assert!(h.query_by_label("Opening…").is_some());
        assert!(h.query_by_label("Open in browser").is_none());
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        let jobs = h.state().media.canvases.take_jobs();
        let [Job::Canvas { hash, title, .. }] = jobs.as_slice() else {
            panic!("one canvas job, got {jobs:?}");
        };
        assert_eq!(title, "Demo");
        // The browser is not started here: the result is what `App` would deliver.
        h.state().media.canvases.finished(*hash, true);
        h.run_steps(2);
        click(&mut h, "More");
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
    fn many_shader_sliders_wrap_inside_the_card() {
        use egui::accesskit::Role;
        let names = [
            "speed".to_owned(),
            "block_style".to_owned(),
            "gpu_memory".to_owned(),
            "wide_range".to_owned(),
            "temperature".to_owned(),
            "a_very_long_name_".repeat(12),
        ];
        let directives: String = names
            .iter()
            .map(|name| format!("// @slider {name} -1000.0 1000.0 -999.5\n"))
            .collect();
        let text = format!(
            "```shader\n{directives}fn image(pixel: vec2f) -> vec4f {{ return vec4f(params.speed); }}\n```\n\n{}",
            "after ".repeat(80)
        );
        let mut h = chat(Box::leak(text.into_boxed_str()));
        for width in [800.0, 420.0] {
            h.set_size(egui::vec2(width, 900.0));
            h.run_steps(3);
            let sliders: Vec<_> = h.get_all_by_role(Role::Slider).map(|n| n.rect()).collect();
            assert_eq!(sliders.len(), names.len());
            let fields = h.get_all_by_role(Role::SpinButton).map(|n| n.rect());
            let after = h.get_by_label_contains("after after").rect();
            for rect in sliders.iter().copied().chain(fields).chain([after]) {
                assert!(rect.right() <= width, "{rect:?} leaves a {width} wide chat");
            }
            assert!(sliders[5].top() > sliders[0].bottom(), "they wrap");
        }
    }

    #[test]
    fn a_picture_off_screen_is_not_loaded() {
        let text = Box::leak(format!("{}![x](x.png)", "line\n\n".repeat(80)).into_boxed_str());
        let h = chat(text);
        assert!(h.state().media.take_jobs().is_empty());
    }

    fn large_picture(
        text_owner: ShaderOwner,
    ) -> (std::path::PathBuf, Harness<'static, Chat>, MediaKey) {
        let dir = std::env::temp_dir().join(format!("xade-point-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shot.png");
        image::RgbaImage::new(1000, 1000).save(&path).unwrap();
        let text: &'static str = Box::leak(format!("![shot]({})", path.display()).into_boxed_str());
        let mut h = chat_owned(text, text_owner);
        assert_eq!(load(&mut h), 1, "inline preview");
        let key = MediaKey::File(path);
        click(&mut h, crate::i18n::EN.chat.point_and_fix);
        (dir, h, key)
    }

    fn lightbox_image_rect(h: &Harness<'static, Chat>) -> egui::Rect {
        h.get_all_by_label("shot")
            .map(|node| node.rect())
            .max_by(|a, b| {
                (a.width() * a.height())
                    .partial_cmp(&(b.width() * b.height()))
                    .unwrap()
            })
            .expect("lightbox image")
    }

    fn click_pos(h: &mut Harness<'static, Chat>, pos: egui::Pos2) {
        h.hover_at(pos);
        h.drag_at(pos);
        h.run_steps(1);
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(2);
    }

    /// A message with a GIF of `size` that can be picked, on its first frame, and its key.
    fn gif_chat(
        size: [u32; 2],
        frames: &[(egui::Color32, u32)],
    ) -> (std::path::PathBuf, Harness<'static, Chat>, MediaKey) {
        let dir = std::env::temp_dir().join(format!("xade-gif-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shot.gif");
        std::fs::write(&path, gif(size, frames)).unwrap();
        let text: &'static str = Box::leak(format!("![shot]({})", path.display()).into_boxed_str());
        let mut h = chat_owned(text, ShaderOwner::Session(xade_core::SessionId::new()));
        assert_eq!(run_jobs(&mut h), 1, "inline preview");
        (dir, h, MediaKey::File(path))
    }

    /// Draws until the GIF stops; the colors it showed.
    fn play_out(h: &mut Harness<'static, Chat>, key: &MediaKey, large: bool) -> Vec<egui::Color32> {
        media::tests::play_out(h, |h| &h.state().media, key, large, |h| h.step())
    }

    /// Clicks the large view's picture and draws that once.
    fn click_lightbox_image(h: &mut Harness<'static, Chat>) {
        let rect = lightbox_image_rect(h);
        h.get_all_by_label("shot")
            .find(|node| node.rect() == rect)
            .unwrap()
            .click();
        h.step();
    }

    #[test]
    fn a_gif_plays_once_then_rests_as_a_still_until_a_click_plays_it_again() {
        let again = crate::i18n::EN.chat.rich_replay;
        let (dir, mut h, key) = gif_chat([200, 100], &[(RED, 20), (BLUE, 20)]);
        assert_eq!(play_out(&mut h, &key, false), [RED, BLUE]);
        h.run_steps(3);
        assert!(!h.ctx.has_requested_repaint(), "as a still picture");

        // The picture itself, then its icon.
        for label in ["shot", again] {
            h.get_by_label(label).click();
            h.step();
            assert!(play_out(&mut h, &key, false).ends_with(&[RED, BLUE]));
            assert!(h.state().media.zoomed().is_none(), "{label}");
            h.run_steps(3);
        }
        let _ = std::fs::remove_dir_all(&dir);

        let minute = 60_000;
        let (dir, mut h, key) = gif_chat([200, 100], &[(RED, minute), (BLUE, minute)]);
        h.run_steps(3);
        assert!(h.query_by_label(again).is_none(), "it plays");
        h.get_by_label("shot").click();
        h.run_steps(2);
        assert!(h.state().media.zoomed().is_some_and(|zoom| zoom.key == key));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_large_view_plays_a_gif_once_and_a_click_plays_it_again() {
        // One with a sharper copy of its own, and one already shown in full.
        for (size, large) in [([1000, 500], true), ([200, 100], false)] {
            let (dir, mut h, key) = gif_chat(size, &[(RED, 20), (BLUE, 20)]);
            play_out(&mut h, &key, false);
            for _ in 0..2 {
                h.run_steps(2);
                h.get_by_label("Zoom").click();
                h.run_steps(usize::from(large) + 1);
                assert_eq!(run_jobs(&mut h), usize::from(large));
                assert!(play_out(&mut h, &key, large).ends_with(&[RED, BLUE]));

                h.run_steps(2);
                click_lightbox_image(&mut h);
                assert!(play_out(&mut h, &key, large).ends_with(&[RED, BLUE]));
                assert!(h.state().media.zoomed().is_some(), "still open");
                play_out(&mut h, &key, false);
                h.run_steps(3);
                assert!(!h.ctx.has_requested_repaint(), "as a still picture");
                click(&mut h, "Close");
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn point_and_fix_opens_a_gif_on_the_frame_shown_in_the_chat() {
        let t = &crate::i18n::EN.chat;
        let stopped = vec![(RED, 20), (BLUE, 20)];
        let playing = vec![(RED, 20), (BLUE, 60_000), (RED, 20)];
        for frames in [stopped, playing] {
            // Larger than its preview, so the large view decodes a copy of its own.
            let (dir, mut h, key) = gif_chat([1000, 1000], &frames);
            let color = |h: &Harness<'static, Chat>, large| match h.state().media.state(&key, large)
            {
                Some(MediaState::Ready { image, .. }) => image.pixels()[0],
                _ => egui::Color32::TRANSPARENT,
            };
            if frames.len() == 2 {
                play_out(&mut h, &key, false);
            }
            while color(&h, false) != BLUE {
                std::thread::sleep(std::time::Duration::from_millis(1));
                h.step();
            }
            click(&mut h, t.point_and_fix);
            assert_eq!(load(&mut h), 1, "sharp decode");
            assert_eq!(color(&h, true), BLUE);
            assert!(h.query_by_label(t.rich_replay).is_none(), "a click picks");

            let pos = lightbox_image_rect(&h).center();
            click_pos(&mut h, pos);
            let actions = h.state().media.points.take_actions();
            let [crate::chat::point::PointAction::Draft { crop, .. }] = actions.as_slice() else {
                panic!("one draft, got {actions:?}");
            };
            assert_eq!(crop.pixels()[0], BLUE);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn point_and_fix_opens_the_lightbox_and_esc_cancels_then_closes() {
        let owner = ShaderOwner::Session(xade_core::SessionId::new());
        let (dir, mut h, key) = large_picture(owner);
        let point_id = lightbox_point_id(&key);
        assert!(h.query_by_label("Close").is_some(), "lightbox opened");
        assert!(h.state().media.points.is_active(point_id));
        assert_eq!(load(&mut h), 1, "sharp decode");
        h.run_steps(2);

        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert!(
            h.query_by_label("Close").is_some(),
            "first Esc cancels the pick, not the lightbox"
        );
        assert!(!h.state().media.points.is_active(point_id));
        assert!(h.state().media.take_jobs().is_empty(), "no pick draft");

        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert!(h.query_by_label("Close").is_none(), "second Esc closes");
        assert!(h.state().media.zoomed().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_lightbox_x_is_at_the_far_right_level_with_the_mark_button() {
        let owner = ShaderOwner::Session(xade_core::SessionId::new());
        let (dir, mut h, _) = large_picture(owner);
        assert_eq!(load(&mut h), 1, "sharp decode");
        h.run_steps(2);
        let close = h.get_by_label("Close").rect();
        let picture = lightbox_image_rect(&h);
        // The picture's own Mark button in the chat behind has the same label.
        let mark = h
            .get_all_by_label(crate::i18n::EN.chat.point_and_fix)
            .map(|n| n.rect())
            .find(|r| (r.center().y - close.center().y).abs() < 0.5)
            .expect("Mark button level with the X");
        assert_eq!(mark.size(), close.size());
        assert!(mark.right() <= close.left(), "{mark:?} {close:?}");
        assert!(
            close.right() >= picture.right() - 1.0,
            "{close:?} {picture:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn closing_the_lightbox_clears_pick_mode() {
        let owner = ShaderOwner::Session(xade_core::SessionId::new());
        let (dir, mut h, key) = large_picture(owner);
        let point_id = lightbox_point_id(&key);
        assert!(h.state().media.points.is_active(point_id));
        click(&mut h, "Close");
        assert!(h.query_by_label("Close").is_none());
        assert!(h.state().media.zoomed().is_none());
        assert!(!h.state().media.points.is_active(point_id));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_completed_lightbox_pick_closes_and_queues_one_draft_for_its_owner() {
        let owner = ShaderOwner::Session(xade_core::SessionId::new());
        let (dir, mut h, key) = large_picture(owner);
        let point_id = lightbox_point_id(&key);
        let pos = lightbox_image_rect(&h).center();

        // While upgrading to the sharp image, picks are not accepted yet.
        click_pos(&mut h, pos);
        assert!(h.state().media.points.take_actions().is_empty());
        assert!(h.state().media.points.is_active(point_id));
        assert!(h.query_by_label("Close").is_some());

        assert_eq!(load(&mut h), 1, "sharp decode");
        h.run_steps(2);
        click_pos(&mut h, pos);
        assert!(h.query_by_label("Close").is_none(), "pick closes lightbox");
        assert!(h.state().media.zoomed().is_none());
        assert!(!h.state().media.points.is_active(point_id));
        let actions = h.state().media.points.take_actions();
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            crate::chat::point::PointAction::Draft {
                owner: got,
                crop,
                rect,
                is_pin,
                ..
            } => {
                assert_eq!(*got, owner);
                assert!(*is_pin);
                assert_eq!((rect.w, rect.h), (0.0, 0.0));
                assert!((rect.x - 0.5).abs() < 0.03 && (rect.y - 0.5).abs() < 0.03);
                assert_eq!(crop.resolution()[0], crop.resolution()[1]);
            }
        }
        assert!(h.state().media.points.take_actions().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
