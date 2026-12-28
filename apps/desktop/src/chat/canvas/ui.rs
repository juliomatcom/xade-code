//! Shared controls and actions of a canvas card and its preview window.

use egui::RichText;

use crate::chat::canvas::live::LiveCardKey;
use crate::chat::canvas::{Canvases, SnapshotKey, Status, OPENED_FOR};
use crate::chat::media::{MediaCache, MediaKey, Zoom};
use crate::chat::shader::ShaderOwner;
use crate::settings::theme;
use crate::ui::{controls, icons};
use crate::windows::preview::PreviewContent;

fn secondary_button(label: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).color(theme::text()))
        .corner_radius(egui::CornerRadius::same(theme::CHIP_RADIUS))
}

/// The height of a canvas card's text control row; all text buttons share it.
pub(crate) fn card_control_height(ui: &egui::Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Button) + 2.0 * ui.spacing().button_padding.y
}

/// A canvas card text button matching the row height.
pub(crate) fn card_button<'a>(ui: &egui::Ui, label: &'a str) -> egui::Button<'a> {
    secondary_button(label).min_size(egui::vec2(0.0, card_control_height(ui)))
}

/// Height of the icon controls in a preview window header.
pub(crate) fn window_control_height(ui: &egui::Ui) -> f32 {
    controls::icon_button_size(ui, icons::MENU).y
}

/// Row height that puts a preview header's title text on the icon buttons' center line.
pub(crate) fn window_header_height(ui: &egui::Ui) -> f32 {
    window_control_height(ui) + 4.0
}

fn add_control(ui: &mut egui::Ui, icon_controls: bool, glyph: &str, label: &str) -> bool {
    if icon_controls {
        controls::labeled_icon_button(ui, glyph, label).clicked()
    } else {
        ui.add(card_button(ui, label)).clicked()
    }
}

/// Everything the shared canvas controls need from the card or window drawing them.
pub(crate) struct CanvasControlCtx<'a> {
    pub owner: ShaderOwner,
    pub title: &'a str,
    pub source: &'a str,
    pub hash: u64,
    pub snapshot_key: SnapshotKey,
    pub snapshots_on: bool,
    pub live_active: bool,
    pub ready: bool,
    pub preview_open: bool,
    /// Card shows Open in window / Show window; the window itself does not.
    pub open_window_button: bool,
    /// Card toggles its source block; the window has none.
    pub show_source: Option<bool>,
    /// Preview window header uses ghost icon buttons; cards keep text buttons.
    pub icon_controls: bool,
    /// The snapshot key currently drawn, for Point & Fix fallback.
    pub displayed_key: Option<SnapshotKey>,
}

#[derive(Default)]
pub(crate) struct CanvasControlOut {
    pub source_toggle: bool,
}

/// Draws the shared canvas control row in a right-to-left ui: Interact/Freeze, Point & Fix,
/// Open in window (card) and the overflow menu with Restart, Show source and Open in browser.
pub(crate) fn controls(
    ui: &mut egui::Ui,
    media: &MediaCache,
    view: CanvasControlCtx<'_>,
) -> CanvasControlOut {
    let t = &crate::i18n::t().chat;
    let mut out = CanvasControlOut::default();

    let menu = menu_button(ui, t.rich_more, view.icon_controls);

    if view.open_window_button && view.snapshots_on {
        let label = if view.preview_open {
            t.rich_canvas_show_window
        } else {
            t.rich_canvas_open_window
        };
        if ui.add(card_button(ui, label)).clicked() {
            media.open_preview(PreviewContent::Canvas {
                owner: view.owner,
                title: view.title.to_string(),
                source: view.source.to_string(),
                source_hash: view.hash,
            });
            ui.ctx().request_repaint();
        }
    }

    if view.owner != ShaderOwner::None
        && view.snapshots_on
        && (view.live_active || view.ready)
        && add_control(ui, view.icon_controls, icons::COMPUTER, t.point_and_fix)
    {
        if view.live_active {
            let card = LiveCardKey::new(view.owner, view.hash);
            if let Some(image) = media.canvases.live.last_good(card) {
                media
                    .canvases
                    .store_live_frame(ui.ctx(), view.snapshot_key, image);
                point_and_fix_snapshot(ui, media, view.title, view.owner, view.snapshot_key);
            } else if let Some(key) = view.displayed_key {
                point_and_fix_snapshot(ui, media, view.title, view.owner, key);
            }
        } else {
            let key = view.displayed_key.unwrap_or(view.snapshot_key);
            point_and_fix_snapshot(ui, media, view.title, view.owner, key);
        }
    }

    if view.snapshots_on {
        if view.live_active {
            if add_control(ui, view.icon_controls, icons::PAUSE, t.rich_canvas_freeze) {
                media.canvases.live.freeze(ui.ctx(), view.owner, view.hash);
            }
        } else if view.ready
            && add_control(ui, view.icon_controls, icons::AUTO, t.rich_canvas_interact)
        {
            interact(
                ui,
                media,
                view.owner,
                view.hash,
                view.snapshot_key,
                view.source,
            );
        }
    }

    egui::Popup::menu(&menu).show(|ui| {
        if view.live_active && ui.button(t.rich_canvas_restart).clicked() {
            media
                .canvases
                .live
                .restart(ui.ctx(), view.owner, view.snapshot_key, view.source);
            ui.ctx().request_repaint();
            ui.close();
        }
        if let Some(open) = view.show_source {
            let label = if open {
                t.rich_hide_source
            } else {
                t.rich_show_source
            };
            if ui.button(label).clicked() {
                out.source_toggle = true;
                ui.close();
            }
        }
        open_in_browser_menu(ui, &media.canvases, view.title, view.source, view.hash);
    });
    out
}

fn menu_button(ui: &mut egui::Ui, tip: &str, icon_controls: bool) -> egui::Response {
    if icon_controls {
        let resp = ui.add(controls::icon_button(ui, icons::MENU));
        controls::paint_menu_dots(ui.painter(), resp.rect.center());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
        resp.on_hover_text(tip)
    } else {
        menu_dots(ui, tip)
    }
}

fn menu_dots(ui: &mut egui::Ui, tip: &str) -> egui::Response {
    let size = egui::vec2(22.0, card_control_height(ui));
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let radius = egui::CornerRadius::same(theme::BUTTON_RADIUS);
        let fill = if resp.is_pointer_button_down_on() {
            theme::active_fill()
        } else if resp.hovered() {
            theme::bg_hover()
        } else {
            egui::Color32::TRANSPARENT
        };
        let painter = ui.painter();
        painter.rect_filled(rect, radius, fill);
        if resp.has_focus() {
            painter.rect_stroke(
                rect,
                radius,
                egui::Stroke::new(1.0, theme::accent()),
                egui::StrokeKind::Inside,
            );
        }
        controls::paint_menu_dots(painter, rect.center());
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    resp.on_hover_text(tip)
}

fn open_in_browser_menu(
    ui: &mut egui::Ui,
    canvases: &Canvases,
    title: &str,
    source: &str,
    hash: u64,
) {
    let t = &crate::i18n::t().chat;
    match canvases.status(hash) {
        None => {
            if ui.button(t.rich_open_in_browser).clicked() {
                canvases.open(title, source, hash);
                ui.close();
            }
        }
        Some(Status::Opening) => {
            ui.add_enabled(false, egui::Button::new(t.rich_opening));
        }
        Some(Status::Opened(at)) => {
            ui.ctx()
                .request_repaint_after(OPENED_FOR.saturating_sub(at.elapsed()));
            ui.add_enabled(false, egui::Button::new(t.rich_opened));
        }
    }
}

pub(crate) fn interact(
    ui: &mut egui::Ui,
    media: &MediaCache,
    owner: ShaderOwner,
    hash: u64,
    snapshot_key: SnapshotKey,
    source: &str,
) {
    media.canvases.allow_snapshot_preview(hash);
    media
        .canvases
        .live
        .interact(ui.ctx(), owner, snapshot_key, source);
    ui.ctx().request_repaint();
}

pub(crate) fn point_and_fix_snapshot(
    ui: &mut egui::Ui,
    media: &MediaCache,
    title: &str,
    owner: ShaderOwner,
    key: SnapshotKey,
) {
    let media_key = MediaKey::Snapshot(key);
    media.zoom(Zoom {
        key: media_key.clone(),
        title: title.to_string(),
        source: None,
        owner,
    });
    let point_id = crate::chat::rich::message::lightbox_point_id(&media_key);
    if !media.points.is_active(point_id) {
        media.points.toggle(point_id);
    }
    ui.ctx().request_repaint();
}

pub(crate) fn live_error_row(
    ui: &mut egui::Ui,
    media: &MediaCache,
    owner: ShaderOwner,
    snapshot_key: SnapshotKey,
    source: &str,
    error: &str,
) {
    let t = &crate::i18n::t().chat;
    ui.horizontal_wrapped(|ui| {
        ui.colored_label(theme::danger(), (t.rich_canvas_failed)(error));
        if ui.add(card_button(ui, t.rich_canvas_restart)).clicked() {
            media
                .canvases
                .live
                .restart(ui.ctx(), owner, snapshot_key, source);
        }
    });
}
