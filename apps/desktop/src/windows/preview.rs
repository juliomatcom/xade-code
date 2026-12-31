//! Preview windows: a canvas (snapshot or live, sharing the card's one live tab) or a picture,
//! shown in an Xade window of its own.

use egui::{Align, Layout, RichText, Sense, Vec2};

use crate::chat::canvas::live::LiveCardKey;
use crate::chat::canvas::ui::{self as canvas_ui, CanvasControlCtx};
use crate::chat::canvas::{self, SnapshotKey, SNAPSHOT_H, SNAPSHOT_W};
use crate::chat::media::{MediaCache, MediaKey, MediaState};
use crate::chat::point;
use crate::chat::result_card::replay_control;
use crate::chat::shader::ShaderOwner;
use crate::settings::theme;
use crate::ui::{controls, icons};
use crate::windows::header;

/// Which preview window: any number can be open.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct PreviewId(pub u64);

/// What a preview window shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewContent {
    Canvas {
        owner: ShaderOwner,
        title: String,
        source: String,
        source_hash: u64,
    },
    Picture {
        owner: ShaderOwner,
        title: String,
        current: MediaKey,
        before_after: Option<(MediaKey, MediaKey)>,
    },
}

impl PreviewContent {
    pub fn owner(&self) -> ShaderOwner {
        match self {
            PreviewContent::Canvas { owner, .. } | PreviewContent::Picture { owner, .. } => *owner,
        }
    }

    pub fn title(&self) -> &str {
        match self {
            PreviewContent::Canvas { title, .. } | PreviewContent::Picture { title, .. } => title,
        }
    }

    /// Whether `other` asks for the same preview, so clicking its button focuses this window.
    pub fn same_preview(&self, other: &Self) -> bool {
        match (self, other) {
            (
                PreviewContent::Canvas {
                    owner: a,
                    source_hash: h1,
                    ..
                },
                PreviewContent::Canvas {
                    owner: b,
                    source_hash: h2,
                    ..
                },
            ) => a == b && h1 == h2,
            (
                PreviewContent::Picture {
                    owner: a,
                    current: c1,
                    before_after: ba1,
                    ..
                },
                PreviewContent::Picture {
                    owner: b,
                    current: c2,
                    before_after: ba2,
                    ..
                },
            ) => {
                a == b
                    && match (ba1, ba2) {
                        (Some((b1, a1)), Some((b2, a2))) => b1 == b2 && a1 == a2,
                        (None, None) => c1 == c2,
                        _ => false,
                    }
            }
            _ => false,
        }
    }

    pub(crate) fn canvas_card_key(&self) -> Option<LiveCardKey> {
        match self {
            PreviewContent::Canvas {
                owner, source_hash, ..
            } => Some(LiveCardKey::new(*owner, *source_hash)),
            PreviewContent::Picture { .. } => None,
        }
    }
}

/// What a preview window remembers between frames.
pub struct PreviewVm {
    pub content: PreviewContent,
    /// For a Before/After picture: true shows Before, false After.
    show_before: bool,
}

impl PreviewVm {
    fn initial_show_before(content: &PreviewContent) -> bool {
        match content {
            PreviewContent::Picture {
                current,
                before_after: Some((before, after)),
                ..
            } => current == before && before != after,
            _ => false,
        }
    }

    pub fn new(content: PreviewContent) -> Self {
        let show_before = Self::initial_show_before(&content);
        Self {
            content,
            show_before,
        }
    }

    /// Points an already-open preview at a newer request for the same content, updating which
    /// side of a Before/After pair is selected.
    pub fn update_content(&mut self, content: PreviewContent) {
        self.show_before = Self::initial_show_before(&content);
        self.content = content;
    }
}

pub fn show(ui: &mut egui::Ui, vm: &mut PreviewVm, media: &MediaCache) {
    match &vm.content {
        PreviewContent::Canvas {
            owner,
            title,
            source,
            source_hash,
        } => show_canvas(ui, media, *owner, title, source, *source_hash),
        PreviewContent::Picture {
            owner,
            title,
            current,
            before_after,
        } => show_picture(
            ui,
            media,
            *owner,
            title,
            current,
            before_after.as_ref(),
            &mut vm.show_before,
        ),
    }
}

fn secondary_button(label: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).color(theme::text()))
        .corner_radius(egui::CornerRadius::same(theme::CHIP_RADIUS))
}

fn secondary_small_button(label: &str) -> egui::Button<'_> {
    secondary_button(label)
}

fn fit_canvas(room: Vec2) -> Vec2 {
    let size = egui::vec2(SNAPSHOT_W as f32, SNAPSHOT_H as f32);
    let room = room.max(Vec2::splat(1.0));
    size * (room.x / size.x).min(room.y / size.y)
}

fn draw_centered(ui: &mut egui::Ui, size: Vec2, body: impl FnOnce(&mut egui::Ui)) {
    let avail = ui.available_rect_before_wrap();
    let (outer, _) = ui.allocate_exact_size(avail.size(), Sense::hover());
    let rect = egui::Rect::from_center_size(outer.center(), size);
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
    );
    body(&mut child);
}

fn centered_label(ui: &mut egui::Ui, text: &str, muted: bool) {
    ui.allocate_ui_with_layout(
        ui.available_size(),
        Layout::centered_and_justified(egui::Direction::TopDown),
        |ui| {
            let text = RichText::new(text);
            if muted {
                ui.label(text.color(theme::text_muted()));
            } else {
                ui.label(text);
            }
        },
    );
}

fn show_canvas(
    ui: &mut egui::Ui,
    media: &MediaCache,
    owner: ShaderOwner,
    title: &str,
    source: &str,
    hash: u64,
) {
    let t = &crate::i18n::t().chat;
    media.canvases.drain_snapshot_results(ui.ctx());
    media.canvases.drain_live(ui.ctx());
    let snapshots_on = !media.canvases.snapshot_unavailable();
    let snap_key = canvas::snapshot_key(hash, ui.ctx().pixels_per_point());
    let live_card = LiveCardKey::new(owner, hash);
    let live_active = snapshots_on && media.canvases.live.is_live(live_card);
    let live_error = media.canvases.live.ended_error(live_card);
    let preview_open = media.canvases.live.preview_open(live_card);
    let current = snapshots_on
        .then(|| media.canvases.snapshot_state(&snap_key))
        .flatten();
    let fallback = snapshots_on
        .then(|| media.canvases.snapshot_fallback(hash, &snap_key))
        .flatten();
    let displayed: Option<(SnapshotKey, MediaState)> = match &current {
        Some(state @ MediaState::Ready { .. }) => Some((snap_key, state.clone())),
        _ => fallback.clone(),
    };
    let ready = displayed
        .as_ref()
        .is_some_and(|(_, state)| matches!(state, MediaState::Ready { .. }));
    let needs_preview = snapshots_on && media.canvases.snapshot_needs_preview(hash, source);
    let mut preview_clicked = false;

    header::header(
        ui,
        &|ui| controls::header_badge(ui, t.rich_canvas_badge),
        |ui| {
            egui::Sides::new()
                .height(canvas_ui::window_header_height(ui))
                .shrink_left()
                .truncate()
                .show(
                    ui,
                    |ui| {
                        if live_active {
                            controls::badge(ui, t.rich_canvas_live, theme::ok());
                        }
                        ui.add(egui::Label::new(RichText::new(title).strong()).truncate());
                    },
                    |ui| {
                        canvas_ui::controls(
                            ui,
                            media,
                            CanvasControlCtx {
                                owner,
                                title,
                                source,
                                hash,
                                snapshot_key: snap_key,
                                snapshots_on,
                                live_active,
                                ready,
                                preview_open,
                                open_window_button: false,
                                show_source: None,
                                icon_controls: true,
                                displayed_key: displayed.as_ref().map(|(key, _)| *key),
                            },
                        );
                    },
                );
        },
    );

    egui::Frame::new()
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            if !snapshots_on {
                return;
            }
            if needs_preview && displayed.is_none() {
                let mut clicked = false;
                ui.allocate_ui_with_layout(
                    ui.available_size(),
                    Layout::centered_and_justified(egui::Direction::TopDown),
                    |ui| {
                        clicked = ui
                            .add(secondary_button(t.rich_canvas_show_preview))
                            .clicked();
                    },
                );
                if clicked {
                    media.canvases.allow_snapshot_preview(hash);
                    preview_clicked = true;
                }
                if let Some(error) = &live_error {
                    canvas_ui::live_error_row(ui, media, owner, snap_key, source, error);
                }
                return;
            }
            if live_active {
                if let Some(reading) = media.canvases.live.low_memory() {
                    low_memory_banner(ui, media, owner, hash, reading);
                }
                let fitted = fit_canvas(ui.available_size());
                draw_centered(ui, fitted, |ui| {
                    media.canvases.live.show_live_picture_in(
                        ui,
                        live_card,
                        title,
                        fitted,
                        media.points.any_active(),
                    );
                });
                media.canvases.live.card_drawn(ui.ctx(), live_card);
            } else {
                if let Some((shown_key, state)) = &displayed {
                    media
                        .canvases
                        .touch_snapshot(shown_key, ui.ctx().cumulative_pass_nr());
                    if let MediaState::Ready { texture, .. } = state {
                        let fitted = fit_canvas(ui.available_size());
                        draw_centered(ui, fitted, |ui| {
                            ui.add(
                                egui::Image::new((texture.id(), fitted))
                                    .fit_to_exact_size(fitted)
                                    .alt_text(title),
                            );
                        });
                    }
                }
                match &current {
                    Some(MediaState::Ready { .. }) => {}
                    Some(MediaState::Failed(reason)) => {
                        ui.horizontal_wrapped(|ui| {
                            ui.colored_label(theme::danger(), (t.rich_canvas_failed)(reason));
                            if ui.add(secondary_small_button(t.rich_retry)).clicked() {
                                media.canvases.retry_snapshot(&snap_key);
                            }
                        });
                    }
                    None | Some(MediaState::Loading) => {
                        if displayed.is_none() {
                            centered_label(ui, t.rich_canvas_loading, true);
                        }
                    }
                }
                if let Some(error) = &live_error {
                    canvas_ui::live_error_row(ui, media, owner, snap_key, source, error);
                }
            }
        });

    if snapshots_on && !live_active && (!needs_preview || preview_clicked) {
        media.canvases.request_snapshot(ui.ctx(), snap_key, source);
    }
}

fn low_memory_banner(
    ui: &mut egui::Ui,
    media: &MediaCache,
    owner: ShaderOwner,
    hash: u64,
    reading: crate::chat::canvas::memory::MemoryReading,
) {
    let t = &crate::i18n::t().chat;
    ui.horizontal_wrapped(|ui| {
        let free = reading.available_mb.to_string();
        let message = match reading.browser_mb {
            Some(browser) => (t.rich_canvas_low_memory_browser)(&free, &browser.to_string()),
            None => (t.rich_canvas_low_memory)(&free),
        };
        ui.colored_label(theme::warn(), message);
        if ui
            .add(secondary_small_button(t.rich_canvas_freeze))
            .clicked()
        {
            media.canvases.live.freeze(ui.ctx(), owner, hash);
        }
    });
}

fn show_picture(
    ui: &mut egui::Ui,
    media: &MediaCache,
    owner: ShaderOwner,
    title: &str,
    current: &MediaKey,
    before_after: Option<&(MediaKey, MediaKey)>,
    show_before: &mut bool,
) {
    let t = &crate::i18n::t().chat;
    let mut key = current.clone();
    let mut selected = 0;
    if let Some((before, after)) = before_after {
        selected = if *show_before { 0 } else { 1 };
        key = if *show_before {
            before.clone()
        } else {
            after.clone()
        };
    }
    let point_id = crate::chat::rich::message::lightbox_point_id(&key);
    let point_active = owner != ShaderOwner::None && media.points.is_active(point_id);

    header::header(
        ui,
        &|ui| controls::header_badge(ui, t.preview_badge),
        |ui| {
            egui::Sides::new()
                .height(canvas_ui::window_header_height(ui))
                .shrink_left()
                .truncate()
                .show(
                    ui,
                    |ui| {
                        ui.add(egui::Label::new(RichText::new(title).strong()).truncate());
                    },
                    |ui| {
                        if owner != ShaderOwner::None
                            && controls::labeled_icon_button_active(
                                ui,
                                icons::COMPUTER,
                                t.point_and_fix,
                                point_active,
                            )
                            .clicked()
                        {
                            media.points.toggle(point_id);
                            ui.ctx().request_repaint();
                        }
                    },
                );
        },
    );

    egui::Frame::new()
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            if let Some((before, after)) = before_after {
                let labels = [t.result_before, t.result_after];
                if let Some(choice) = controls::segmented(ui, &labels, selected) {
                    *show_before = choice == 0;
                    media.points.cancel();
                    key = if *show_before {
                        before.clone()
                    } else {
                        after.clone()
                    };
                }
                ui.add_space(8.0);
            }
            let point_id = crate::chat::rich::message::lightbox_point_id(&key);
            let _ = point::cancel_on_escape(ui, &media.points, point_id);
            media.show(ui.ctx(), &key, false, None);
            media.play(ui.ctx(), &key, false);
            let state = media.state(&key, false);
            match state {
                Some(MediaState::Ready {
                    image,
                    texture,
                    size,
                    vector,
                }) => {
                    let room = ui.available_size();
                    let fitted = fit(size, room);
                    let mut image_rect = egui::Rect::NOTHING;
                    ui.allocate_ui_with_layout(
                        room,
                        Layout::centered_and_justified(egui::Direction::TopDown),
                        |ui| {
                            let response = ui.add(
                                egui::Image::new((texture.id(), fitted))
                                    .fit_to_exact_size(fitted)
                                    .alt_text(title),
                            );
                            replay_control(ui, media, &key, false, &response);
                            image_rect = response.rect;
                        },
                    );
                    if owner != ShaderOwner::None
                        && media.points.is_active(point_id)
                        && point::show_overlay(
                            ui,
                            image_rect,
                            image.as_ref(),
                            vector,
                            owner,
                            &media.points,
                            point_id,
                            None,
                        )
                    {
                        ui.ctx().request_repaint();
                    }
                }
                Some(MediaState::Failed(reason)) => {
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(theme::danger(), (t.rich_image_failed)(&reason));
                        if ui.add(secondary_small_button(t.rich_retry)).clicked() {
                            media.retry(&key);
                        }
                    });
                }
                None | Some(MediaState::Loading) => {
                    ui.allocate_ui_with_layout(
                        ui.available_size(),
                        Layout::centered_and_justified(egui::Direction::TopDown),
                        |ui| {
                            let _ = crate::ui::spinner(ui, 14.0);
                            ui.label(
                                RichText::new(t.rich_loading_image).color(theme::text_muted()),
                            );
                        },
                    );
                }
            }
        });
}

fn fit(size: Vec2, room: Vec2) -> Vec2 {
    let size = size.max(Vec2::splat(1.0));
    let room = room.max(Vec2::splat(1.0));
    size * (room.x / size.x).min(room.y / size.y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::canvas::snapshot_key;
    use crate::chat::media::MediaKey;
    use crate::chat::shader::ShaderOwner;
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;
    use std::path::Path;
    use std::sync::Arc;

    struct PreviewState {
        vm: PreviewVm,
        media: MediaCache,
    }

    fn preview_harness(vm: PreviewVm, media: MediaCache) -> Harness<'static, PreviewState> {
        let state = PreviewState { vm, media };
        let mut harness = Harness::builder()
            .with_size([900.0, 650.0])
            .with_context_setup(crate::settings::theme::apply)
            .build_ui_state(
                |ui, st: &mut PreviewState| {
                    show(ui, &mut st.vm, &st.media);
                },
                state,
            );
        harness.step();
        harness
    }

    fn load_media(harness: &mut Harness<'static, PreviewState>, key: &MediaKey) {
        harness.state().media.show(&harness.ctx, key, false, None);
        for _ in 0..4 {
            let jobs = harness.state().media.take_jobs();
            if jobs.is_empty() {
                harness.run_steps(1);
                continue;
            }
            let loaded: Vec<_> = jobs.into_iter().filter_map(|job| job.run()).collect();
            let ctx = harness.ctx.clone();
            for loaded in loaded {
                harness.state().media.on_loaded(&ctx, loaded);
            }
            harness.run_steps(1);
        }
        harness.run_steps(2);
    }

    fn click_pos(harness: &mut Harness<'static, PreviewState>, pos: egui::Pos2) {
        harness.hover_at(pos);
        harness.drag_at(pos);
        harness.run_steps(1);
        harness.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        harness.run_steps(2);
    }

    #[test]
    fn opening_a_heavy_canvas_window_starts_nothing_until_show_preview() {
        let owner = ShaderOwner::Session(xade_core::SessionId::new());
        let source = r#"<canvas id="c"></canvas><script>document.getElementById('c').getContext('webgl');</script>"#;
        let hash = 77u64;
        let vm = PreviewVm::new(PreviewContent::Canvas {
            owner,
            title: "Heavy".into(),
            source: source.into(),
            source_hash: hash,
        });
        let mut h = preview_harness(vm, MediaCache::default());
        h.run_steps(2);
        assert!(h.query_by_label("Show preview").is_some());
        assert!(
            !h.state().media.canvases.snapshot_worker_started(),
            "no snapshot before the click"
        );
        assert!(
            !h.state()
                .media
                .canvases
                .live
                .is_live(LiveCardKey::new(owner, hash)),
            "no page on open"
        );
        assert_eq!(h.state().media.canvases.live.active_pid(), 0);
        // Starting the preview only snapshots; the live page still waits for Interact.
        h.get_by_label("Show preview").click();
        h.run_steps(2);
        assert!(h.state().media.canvases.snapshot_worker_started());
        assert_eq!(h.state().media.canvases.live.active_pid(), 0);
        assert!(!h
            .state()
            .media
            .canvases
            .live
            .is_live(LiveCardKey::new(owner, hash)));
    }

    #[test]
    fn a_live_canvas_window_draws_and_sends_input_for_its_card() {
        let owner = ShaderOwner::Session(xade_core::SessionId::new());
        let hash = 82u64;
        let vm = PreviewVm::new(PreviewContent::Canvas {
            owner,
            title: "Demo".into(),
            source: "<p>hi</p>".into(),
            source_hash: hash,
        });
        let mut h = preview_harness(vm, crate::chat::canvas::media_without_browser_for_test());
        let key = snapshot_key(hash, h.ctx.pixels_per_point());
        let card = LiveCardKey::new(owner, hash);
        h.state().media.canvases.live.simulate_live_for_test(
            &h.ctx,
            owner,
            key,
            Arc::new(egui::ColorImage::filled([8, 5], egui::Color32::RED)),
        );
        h.run_steps(2);
        let image = h
            .get_all_by_label("Demo")
            .map(|node| node.rect())
            .max_by(|a, b| {
                (a.width() * a.height())
                    .partial_cmp(&(b.width() * b.height()))
                    .unwrap()
            })
            .expect("live picture");
        click_pos(&mut h, image.center());
        assert!(
            h.state().media.canvases.live.is_focused(card),
            "the window forwards input to the shared live tab"
        );
    }

    #[test]
    fn a_picture_window_opens_on_the_selected_pair_side() {
        let before = MediaKey::Url("https://example.invalid/before.png".into());
        let after = MediaKey::Url("https://example.invalid/after.png".into());
        let content = |current: MediaKey| PreviewContent::Picture {
            owner: ShaderOwner::Session(xade_core::SessionId::new()),
            title: "shot".into(),
            current,
            before_after: Some((before.clone(), after.clone())),
        };
        let vm = PreviewVm::new(content(before.clone()));
        assert!(vm.show_before, "the selected Before side opens first");
        let mut h = preview_harness(vm, MediaCache::default());
        h.get_by_label(crate::i18n::EN.chat.result_after).click();
        h.run_steps(2);
        assert!(!h.state().vm.show_before, "After switches the preview");
        let after_vm = PreviewVm::new(content(after.clone()));
        assert!(!after_vm.show_before, "the selected After side opens first");
    }

    #[test]
    fn a_gif_in_a_picture_window_plays_once_and_a_click_plays_it_again() {
        use crate::chat::media::tests::{gif, play_out, BLUE, RED};
        let dir = std::env::temp_dir().join(format!("xade-preview-gif-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shot.gif");
        std::fs::write(&path, gif([400, 200], &[(RED, 20), (BLUE, 20)])).unwrap();
        let key = MediaKey::image(&path.display().to_string(), Path::new("/tmp"));
        let vm = PreviewVm::new(PreviewContent::Picture {
            owner: ShaderOwner::Session(xade_core::SessionId::new()),
            title: "shot".into(),
            current: key.clone(),
            before_after: None,
        });
        let mut h = preview_harness(vm, MediaCache::default());
        load_media(&mut h, &key);
        let play = |h: &mut Harness<'static, PreviewState>| {
            play_out(h, |h| &h.state().media, &key, false, |h| h.step())
        };
        play(&mut h);
        h.run_steps(3);
        assert!(!h.ctx.has_requested_repaint(), "as a still picture");
        let icon = h.get_by_label(crate::i18n::EN.chat.rich_replay).rect();
        let picture = h
            .get_all_by_label("shot")
            .find(|node| node.rect().contains_rect(icon))
            .expect("the picture, with the icon on it");
        picture.click();
        h.step();
        assert!(play(&mut h).ends_with(&[RED, BLUE]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_window_header_controls_share_a_center_line() {
        use egui_kittest::kittest::NodeT as _;
        let owner = ShaderOwner::Session(xade_core::SessionId::new());
        let hash = 84u64;
        let vm = PreviewVm::new(PreviewContent::Canvas {
            owner,
            title: "Demo".into(),
            source: "<p>hi</p>".into(),
            source_hash: hash,
        });
        let mut h = preview_harness(vm, crate::chat::canvas::media_without_browser_for_test());
        let key = snapshot_key(hash, h.ctx.pixels_per_point());
        let image = Arc::new(egui::ColorImage::filled(
            [8, 5],
            egui::Color32::from_rgb(10, 20, 30),
        ));
        h.state()
            .media
            .canvases
            .install_snapshot_for_test(&h.ctx, key, Arc::clone(&image));
        h.run_steps(2);
        let title = h
            .query_all_by_role(egui::accesskit::Role::Label)
            .find(|node| node.accesskit_node().value().as_deref() == Some("Demo"))
            .expect("title")
            .rect();
        let labels = ["Interact", crate::i18n::EN.chat.point_and_fix, "More"];
        let rects: Vec<egui::Rect> = labels
            .iter()
            .map(|label| h.get_by_label(label).rect())
            .collect();
        let row_y = rects[0].center().y;
        assert!(
            (title.center().y - row_y).abs() < 1.0,
            "snapshot header controls sit on the title center line: {title:?} {rects:?}"
        );
        for rect in &rects {
            assert!(
                (rect.center().y - row_y).abs() < 1.0,
                "header controls share a center line: {rect:?}"
            );
            assert!(
                (rect.height() - rects[0].height()).abs() < 1.0,
                "header icon controls have one height: {rect:?}"
            );
        }

        h.state()
            .media
            .canvases
            .live
            .simulate_live_for_test(&h.ctx, owner, key, image);
        h.run_steps(2);
        let title = h
            .query_all_by_role(egui::accesskit::Role::Label)
            .find(|node| node.accesskit_node().value().as_deref() == Some("Demo"))
            .expect("title")
            .rect();
        let labels = [
            crate::i18n::EN.chat.rich_canvas_freeze,
            crate::i18n::EN.chat.point_and_fix,
            "More",
        ];
        let rects: Vec<egui::Rect> = labels
            .iter()
            .map(|label| h.get_by_label(label).rect())
            .collect();
        let row_y = rects[0].center().y;
        assert!(
            (title.center().y - row_y).abs() < 1.0,
            "live header controls sit on the title center line: {title:?} {rects:?}"
        );
        for rect in &rects {
            assert!((rect.center().y - row_y).abs() < 1.0, "{rect:?}");
            assert!(
                (rect.height() - rects[0].height()).abs() < 1.0,
                "header icon controls have one height: {rect:?}"
            );
        }
    }

    #[test]
    fn a_canvas_window_shows_the_scaled_snapshot_and_interact() {
        let owner = ShaderOwner::Session(xade_core::SessionId::new());
        let source = "<p>hi</p>";
        let hash = 81u64;
        let vm = PreviewVm::new(PreviewContent::Canvas {
            owner,
            title: "Demo".into(),
            source: source.into(),
            source_hash: hash,
        });
        let mut h = preview_harness(vm, crate::chat::canvas::media_without_browser_for_test());
        let key = snapshot_key(hash, h.ctx.pixels_per_point());
        h.state().media.canvases.install_snapshot_for_test(
            &h.ctx,
            key,
            Arc::new(egui::ColorImage::filled(
                [8, 5],
                egui::Color32::from_rgb(10, 20, 30),
            )),
        );
        h.run_steps(2);
        assert!(h.query_by_label("Interact").is_some());
        assert!(h.query_by_label("Open in window").is_none());
        assert!(h.query_by_label("Open in browser").is_none());
        h.get_by_label("More").click();
        h.run_steps(2);
        assert!(h.query_by_label("Open in browser").is_some());
        assert!(h.query_by_label("Show source").is_none());
        let image = h
            .get_all_by_label("Demo")
            .map(|node| node.rect())
            .max_by(|a, b| {
                (a.width() * a.height())
                    .partial_cmp(&(b.width() * b.height()))
                    .unwrap()
            })
            .expect("snapshot picture");
        assert!(
            (image.width() / image.height() - 800.0 / 500.0).abs() < 0.02,
            "keeps the 800x500 aspect: {image:?}"
        );
    }

    #[test]
    fn picture_window_point_and_fix_drafts_into_the_owner_composer() {
        let dir = std::env::temp_dir().join(format!("xade-preview-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shot.png");
        image::RgbaImage::new(400, 200).save(&path).unwrap();
        let key = MediaKey::image(&path.display().to_string(), Path::new("/tmp"));
        let sid = xade_core::SessionId::new();
        let owner = ShaderOwner::Session(sid);
        let vm = PreviewVm::new(PreviewContent::Picture {
            owner,
            title: "shot".into(),
            current: key.clone(),
            before_after: None,
        });
        let mut h = preview_harness(vm, MediaCache::default());
        load_media(&mut h, &key);
        assert!(h
            .query_by_label(crate::i18n::EN.chat.point_and_fix)
            .is_some());
        use egui_kittest::kittest::NodeT as _;
        let title = h
            .query_all_by_role(egui::accesskit::Role::Label)
            .find(|node| node.accesskit_node().value().as_deref() == Some("shot"))
            .expect("title")
            .rect();
        let point = h.get_by_label(crate::i18n::EN.chat.point_and_fix).rect();
        assert!(
            (title.center().y - point.center().y).abs() < 1.0,
            "picture header Point & Fix sits on the title center line: {title:?} {point:?}"
        );
        h.get_by_label(crate::i18n::EN.chat.point_and_fix).click();
        h.run_steps(2);
        let image = h
            .get_all_by_label("shot")
            .map(|node| node.rect())
            .max_by(|a, b| {
                (a.width() * a.height())
                    .partial_cmp(&(b.width() * b.height()))
                    .unwrap()
            })
            .expect("preview picture");
        click_pos(&mut h, image.center());
        let actions = h.state().media.points.take_actions();
        let [action] = actions.as_slice() else {
            panic!("one pick action, got {actions:?}");
        };
        match action {
            crate::chat::point::PointAction::Draft {
                owner: got,
                is_pin,
                rect,
                ..
            } => {
                assert_eq!(*got, owner);
                assert!(*is_pin);
                assert!((rect.x - 0.5).abs() < 0.03 && (rect.y - 0.5).abs() < 0.03);
            }
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let ctx = egui::Context::default();
        let mut app =
            crate::app::App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        let mut own = crate::chat::composer::test_support::vm(String::new());
        own.session.id = sid;
        let session = own.session.clone();
        app.insert_vm(session, Vec::new());
        app.apply_point_action(action.clone());
        let vm = &app.sessions[&sid];
        assert!(vm.input.starts_with("Pinned point (x=50%, y=50%): "));
        assert!(vm.focus_input);
        assert_eq!(vm.attaching, 1, "the crop is attached to the owner");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
