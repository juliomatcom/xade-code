//! Point & Fix on pictures: drag a box or click a point to crop it into a composer draft.

use std::cell::RefCell;
use std::sync::Arc;

use egui::{Color32, ColorImage, Pos2, Rect, Sense, Stroke, StrokeKind};

use crate::chat::shader::ShaderOwner;
use crate::settings::theme;

/// A rectangle or point in image coordinates, normalized to `0.0..=1.0`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NormalizedRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl NormalizedRect {
    fn clamped(self) -> Self {
        Self {
            x: clamp01(self.x),
            y: clamp01(self.y),
            w: clamp01(self.w),
            h: clamp01(self.h),
        }
    }
}

/// What a completed pick asks the app to draft.
#[derive(Clone, Debug)]
pub enum PointAction {
    Draft {
        owner: ShaderOwner,
        crop: Arc<ColorImage>,
        rect: NormalizedRect,
        is_pin: bool,
    },
}

/// The one active pick target plus its actions for the frame.
#[derive(Default)]
pub struct PointHost {
    inner: RefCell<HostInner>,
}

#[derive(Default)]
struct HostInner {
    active: Option<egui::Id>,
    /// The press position in image-local pixels.
    drag_start: Option<Pos2>,
    actions: Vec<PointAction>,
}

impl PointHost {
    pub fn is_active(&self, id: egui::Id) -> bool {
        self.inner.borrow().active == Some(id)
    }

    pub fn toggle(&self, id: egui::Id) {
        let mut inner = self.inner.borrow_mut();
        if inner.active == Some(id) {
            inner.active = None;
        } else {
            inner.active = Some(id);
        }
        inner.drag_start = None;
    }

    pub fn cancel(&self) {
        let mut inner = self.inner.borrow_mut();
        inner.active = None;
        inner.drag_start = None;
    }

    pub fn take_actions(&self) -> Vec<PointAction> {
        std::mem::take(&mut self.inner.borrow_mut().actions)
    }

    fn drag_start(&self, id: egui::Id) -> Option<Pos2> {
        let inner = self.inner.borrow();
        (inner.active == Some(id))
            .then_some(inner.drag_start)
            .flatten()
    }

    fn begin_drag(&self, id: egui::Id, pos: Pos2) {
        let mut inner = self.inner.borrow_mut();
        if inner.active == Some(id) {
            inner.drag_start = Some(pos);
        }
    }

    fn take_drag_start(&self, id: egui::Id) -> Option<Pos2> {
        let mut inner = self.inner.borrow_mut();
        if inner.active == Some(id) {
            inner.drag_start.take()
        } else {
            None
        }
    }

    fn complete(&self, id: egui::Id, action: PointAction) {
        let mut inner = self.inner.borrow_mut();
        inner.actions.push(action);
        if inner.active == Some(id) {
            inner.active = None;
        }
        inner.drag_start = None;
    }
}

fn clamp01(v: f32) -> f32 {
    if v.is_nan() {
        0.0
    } else {
        v.clamp(0.0, 1.0)
    }
}

/// Copies the pixels covered by `rect` out of `image`, clamped to image bounds and at least 1×1.
pub fn crop_box(image: &ColorImage, rect: NormalizedRect) -> ColorImage {
    let w = image.size[0].max(1);
    let h = image.size[1].max(1);
    let r = rect.clamped();
    // The tiny epsilon keeps exact edges from gaining a pixel to float rounding.
    let x0 = ((r.x * w as f32 + 1e-4).floor() as usize).min(w - 1);
    let y0 = ((r.y * h as f32 + 1e-4).floor() as usize).min(h - 1);
    let x1 = (((r.x + r.w).min(1.0) * w as f32 - 1e-4).ceil() as usize).clamp(x0 + 1, w);
    let y1 = (((r.y + r.h).min(1.0) * h as f32 - 1e-4).ceil() as usize).clamp(y0 + 1, h);
    let cw = x1 - x0;
    let ch = y1 - y0;
    let mut pixels = Vec::with_capacity(cw * ch);
    for y in y0..y1 {
        let row = y * w + x0;
        pixels.extend_from_slice(&image.pixels[row..row + cw]);
    }
    ColorImage::new([cw, ch], pixels)
}

/// Crops a square around pixel `(x, y)` with a high-contrast ring/crosshair at the pin.
/// When `bg` is given, flattens the cropped square over it before choosing the ring ink.
/// Returns the crop and the exact pin location normalized to the source image.
pub fn crop_pin(
    image: &ColorImage,
    x: f32,
    y: f32,
    bg: Option<Color32>,
) -> (ColorImage, NormalizedRect) {
    let w = image.size[0].max(1);
    let h = image.size[1].max(1);
    let side = ((w.min(h) as f32 * 0.25).round() as usize)
        .clamp(96, 320)
        .min(w)
        .min(h)
        .max(1);
    let px = if x.is_finite() {
        x.clamp(0.0, (w - 1) as f32)
    } else {
        0.0
    };
    let py = if y.is_finite() {
        y.clamp(0.0, (h - 1) as f32)
    } else {
        0.0
    };
    let center_x = px.round() as isize;
    let center_y = py.round() as isize;
    let left = (center_x - (side as isize) / 2).clamp(0, (w - side) as isize) as usize;
    let top = (center_y - (side as isize) / 2).clamp(0, (h - side) as isize) as usize;
    let mut pixels = Vec::with_capacity(side * side);
    for row in 0..side {
        let src = (top + row) * w + left;
        pixels.extend_from_slice(&image.pixels[src..src + side]);
    }
    let pin_x = (center_x.clamp(left as isize, (left + side - 1) as isize) as usize) - left;
    let pin_y = (center_y.clamp(top as isize, (top + side - 1) as isize) as usize) - top;

    let mut crop = ColorImage::new([side, side], pixels);
    if let Some(bg) = bg {
        crop = flatten_on(&crop, bg);
    }
    let pin_pixel = crop.pixels[pin_y * side + pin_x];
    let light = {
        let [r, g, b, _] = pin_pixel.to_srgba_unmultiplied();
        (u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114) / 1000 > 150
    };
    let ink = if light {
        Color32::from_rgba_unmultiplied(0, 0, 0, 230)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 230)
    };
    let radius = (side as f32 * 0.12).clamp(5.0, 14.0);
    let arm_in = radius + 2.0;
    let arm_out = radius + 7.0;
    let cx = pin_x as f32 + 0.5;
    let cy = pin_y as f32 + 0.5;
    for yy in 0..side {
        for xx in 0..side {
            let dx = xx as f32 + 0.5 - cx;
            let dy = yy as f32 + 0.5 - cy;
            let d = (dx * dx + dy * dy).sqrt();
            let ring = (d - radius).abs() <= 1.1;
            let vertical = dx.abs() <= 0.7 && dy.abs() >= arm_in && dy.abs() <= arm_out;
            let horizontal = dy.abs() <= 0.7 && dx.abs() >= arm_in && dx.abs() <= arm_out;
            if ring || vertical || horizontal {
                let base = crop.pixels[yy * side + xx];
                crop.pixels[yy * side + xx] = blend_pixel(base, ink, 0.85);
            }
        }
    }
    (
        crop,
        NormalizedRect {
            x: clamp01(px / w as f32),
            y: clamp01(py / h as f32),
            w: 0.0,
            h: 0.0,
        },
    )
}

fn blend_pixel(base: Color32, ink: Color32, alpha: f32) -> Color32 {
    let [br, bg, bb, ba] = base.to_srgba_unmultiplied();
    let [ir, ig, ib, ia] = ink.to_srgba_unmultiplied();
    let a = (alpha * (f32::from(ia) / 255.0)).clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (f32::from(x) * (1.0 - a) + f32::from(y) * a).round() as u8;
    let out_a = (f32::from(ba) * (1.0 - a) + 255.0 * a).round() as u8;
    Color32::from_rgba_unmultiplied(mix(br, ir), mix(bg, ig), mix(bb, ib), out_a)
}

/// Alpha-composites a cropped picture over an opaque background (SVGs carry transparency).
fn flatten_on(image: &ColorImage, bg: Color32) -> ColorImage {
    let [br, bgc, bb, _] = bg.to_srgba_unmultiplied();
    let mut pixels = Vec::with_capacity(image.pixels.len());
    for pixel in &image.pixels {
        let [r, g, b, a] = pixel.to_srgba_unmultiplied();
        let alpha = f32::from(a) / 255.0;
        let mix = |src: u8, dst: u8| {
            (f32::from(src) * alpha + f32::from(dst) * (1.0 - alpha)).round() as u8
        };
        pixels.push(Color32::from_rgba_unmultiplied(
            mix(r, br),
            mix(g, bgc),
            mix(b, bb),
            255,
        ));
    }
    ColorImage::new(image.size, pixels)
}

fn percent(v: f32) -> u32 {
    (clamp01(v) * 100.0).round() as u32
}

/// Appends a plain-language Point & Fix draft prefix to `input`.
pub fn append_point_draft(input: &mut String, rect: NormalizedRect, is_pin: bool) {
    let r = rect.clamped();
    let draft = if is_pin {
        format!("Pinned point (x={}%, y={}%): ", percent(r.x), percent(r.y))
    } else {
        format!(
            "Pinned area (x={}%, y={}%, w={}%, h={}%): ",
            percent(r.x),
            percent(r.y),
            percent(r.w),
            percent(r.h)
        )
    };
    if input.chars().last().is_some_and(|c| !c.is_whitespace()) {
        input.push(' ');
    }
    input.push_str(&draft);
}

fn screen_to_local(rect: Rect, image: &ColorImage, pos: Pos2) -> Pos2 {
    let w = image.size[0].max(1) as f32;
    let h = image.size[1].max(1) as f32;
    let nx = ((pos.x - rect.min.x) / rect.width().max(1e-6)).clamp(0.0, 1.0);
    let ny = ((pos.y - rect.min.y) / rect.height().max(1e-6)).clamp(0.0, 1.0);
    Pos2::new(nx * w, ny * h)
}

fn local_to_screen(rect: Rect, image: &ColorImage, local: Pos2) -> Pos2 {
    let w = image.size[0].max(1) as f32;
    let h = image.size[1].max(1) as f32;
    Pos2::new(
        rect.min.x + (local.x / w) * rect.width(),
        rect.min.y + (local.y / h) * rect.height(),
    )
}

fn screen_to_norm(rect: Rect, image: &ColorImage, pos: Pos2) -> Pos2 {
    let local = screen_to_local(rect, image, pos);
    let w = image.size[0].max(1) as f32;
    let h = image.size[1].max(1) as f32;
    Pos2::new(clamp01(local.x / w), clamp01(local.y / h))
}

fn clamp_to_rect(rect: Rect, pos: Pos2) -> Pos2 {
    Pos2::new(
        pos.x.clamp(rect.min.x, rect.max.x),
        pos.y.clamp(rect.min.y, rect.max.y),
    )
}

/// Consumes Esc for an active pick so the lightbox underneath does not close on the same press.
pub fn cancel_on_escape(ui: &egui::Ui, host: &PointHost, id: egui::Id) -> bool {
    if host.is_active(id)
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        host.cancel();
        true
    } else {
        false
    }
}

/// Handles the active Point & Fix overlay over a drawn picture. True when the pick completed.
pub fn show_overlay(
    ui: &mut egui::Ui,
    rect: Rect,
    image: &ColorImage,
    vector: bool,
    owner: ShaderOwner,
    host: &PointHost,
    id: egui::Id,
) -> bool {
    if !host.is_active(id) {
        return false;
    }
    if cancel_on_escape(ui, host, id) {
        return false;
    }
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return false;
    }
    let response = ui.interact(rect, id, Sense::click_and_drag());
    if response.contains_pointer() || response.dragged_by(egui::PointerButton::Primary) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    }
    let current = response.interact_pointer_pos();

    if response.drag_started_by(egui::PointerButton::Primary) {
        if let Some(origin) = ui.input(|i| i.pointer.press_origin()) {
            let origin = clamp_to_rect(rect, origin);
            host.begin_drag(id, screen_to_local(rect, image, origin));
        }
    }

    if response.dragged_by(egui::PointerButton::Primary) {
        if let Some(start_local) = host.drag_start(id) {
            if let Some(pos) = current {
                let current = clamp_to_rect(rect, pos);
                let start_screen = local_to_screen(rect, image, start_local);
                if start_screen.distance(current) > 6.0 {
                    let selection = Rect::from_two_pos(start_screen, current);
                    ui.painter().rect_filled(
                        selection,
                        egui::CornerRadius::ZERO,
                        theme::accent().gamma_multiply(0.18),
                    );
                    ui.painter().rect_stroke(
                        selection,
                        egui::CornerRadius::ZERO,
                        Stroke::new(1.5, theme::accent()),
                        StrokeKind::Inside,
                    );
                }
            }
        }
    }

    if response.drag_stopped_by(egui::PointerButton::Primary) {
        if let Some(start_local) = host.take_drag_start(id) {
            let start_screen = local_to_screen(rect, image, start_local);
            let release = current
                .map(|p| clamp_to_rect(rect, p))
                .unwrap_or(start_screen);
            let distance = start_screen.distance(release);
            let action = if distance > 6.0 {
                let a = screen_to_norm(rect, image, start_screen);
                let b = screen_to_norm(rect, image, release);
                let normalized = NormalizedRect {
                    x: a.x.min(b.x),
                    y: a.y.min(b.y),
                    w: (a.x - b.x).abs(),
                    h: (a.y - b.y).abs(),
                }
                .clamped();
                let bg = vector.then(theme::media_bg);
                let crop = crop_box(image, normalized);
                let crop = if let Some(bg) = bg {
                    flatten_on(&crop, bg)
                } else {
                    crop
                };
                PointAction::Draft {
                    owner,
                    crop: Arc::new(crop),
                    rect: normalized,
                    is_pin: false,
                }
            } else {
                let local = screen_to_local(rect, image, release);
                let bg = vector.then(theme::media_bg);
                let (crop, normalized) = crop_pin(image, local.x, local.y, bg);
                PointAction::Draft {
                    owner,
                    crop: Arc::new(crop),
                    rect: normalized,
                    is_pin: true,
                }
            };
            host.complete(id, action);
            ui.ctx().request_repaint();
            return true;
        }
    }

    if response.clicked_by(egui::PointerButton::Primary) {
        if let Some(pos) = current {
            let local = screen_to_local(rect, image, clamp_to_rect(rect, pos));
            let bg = vector.then(theme::media_bg);
            let (crop, normalized) = crop_pin(image, local.x, local.y, bg);
            host.complete(
                id,
                PointAction::Draft {
                    owner,
                    crop: Arc::new(crop),
                    rect: normalized,
                    is_pin: true,
                },
            );
            ui.ctx().request_repaint();
            return true;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use xade_core::SessionId;

    fn image(w: usize, h: usize) -> ColorImage {
        let mut pixels = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                pixels.push(Color32::from_rgb(
                    (x % 256) as u8,
                    (y % 256) as u8,
                    ((x + y) % 256) as u8,
                ));
            }
        }
        ColorImage::new([w, h], pixels)
    }

    #[test]
    fn crop_box_clamps_pixel_bounds_and_is_at_least_one_pixel() {
        let img = image(200, 100);
        let full = crop_box(
            &img,
            NormalizedRect {
                x: 0.0,
                y: 0.0,
                w: 1.0,
                h: 1.0,
            },
        );
        assert_eq!(full.size, [200, 100]);
        assert_eq!(full.pixels, img.pixels);

        let part = crop_box(
            &img,
            NormalizedRect {
                x: 0.25,
                y: 0.5,
                w: 0.5,
                h: 0.5,
            },
        );
        assert_eq!(part.size, [100, 50]);
        assert_eq!(part.pixels[0], img.pixels[50 * 200 + 50]);

        for rect in [
            NormalizedRect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            },
            NormalizedRect {
                x: 1.0,
                y: 1.0,
                w: 0.0,
                h: 0.0,
            },
            NormalizedRect {
                x: -2.0,
                y: -2.0,
                w: 0.0,
                h: 0.0,
            },
            NormalizedRect {
                x: 0.5,
                y: 0.5,
                w: 99.0,
                h: 99.0,
            },
        ] {
            let out = crop_box(&img, rect);
            assert!(out.size[0] >= 1 && out.size[1] >= 1, "{:?}", out.size);
            assert!(out.size[0] <= 200 && out.size[1] <= 100);
            assert_eq!(out.pixels.len(), out.size[0] * out.size[1]);
        }
    }

    #[test]
    fn crop_pin_returns_a_ringed_square_and_the_normalized_pin() {
        let img = image(400, 200);
        let (crop, pin) = crop_pin(&img, 200.0, 100.0, None);
        assert_eq!(crop.size, [96, 96]);
        assert_eq!(pin.x, 0.5);
        assert_eq!(pin.y, 0.5);
        assert_eq!((pin.w, pin.h), (0.0, 0.0));

        let original = crop_box(
            &img,
            NormalizedRect {
                x: 152.0 / 400.0,
                y: 52.0 / 200.0,
                w: 96.0 / 400.0,
                h: 96.0 / 200.0,
            },
        );
        assert!(
            crop.pixels
                .iter()
                .zip(&original.pixels)
                .any(|(a, b)| a != b),
            "the ring/crosshair was not drawn"
        );

        let small = image(40, 20);
        let (crop, pin) = crop_pin(&small, 0.0, 0.0, None);
        assert_eq!(crop.size, [20, 20]);
        assert_eq!((pin.x, pin.y), (0.0, 0.0));

        let (_, edge) = crop_pin(&img, 9999.0, -50.0, None);
        assert!(edge.x <= 1.0 && edge.y >= 0.0);
    }

    #[test]
    fn append_point_draft_writes_plain_percentages_and_spaces() {
        let point = NormalizedRect {
            x: 0.42,
            y: 0.18,
            w: 0.0,
            h: 0.0,
        };
        let mut input = String::new();
        append_point_draft(&mut input, point, true);
        assert_eq!(input, "Pinned point (x=42%, y=18%): ");

        let area = NormalizedRect {
            x: 0.42,
            y: 0.18,
            w: 0.24,
            h: 0.16,
        };
        let mut input = String::from("Fix this");
        append_point_draft(&mut input, area, false);
        assert_eq!(input, "Fix this Pinned area (x=42%, y=18%, w=24%, h=16%): ");

        let mut input = String::from("line\n");
        append_point_draft(&mut input, point, true);
        assert_eq!(input, "line\nPinned point (x=42%, y=18%): ");

        let mut input = String::from("already ");
        append_point_draft(&mut input, point, true);
        assert_eq!(input, "already Pinned point (x=42%, y=18%): ");
    }

    #[test]
    fn point_host_toggles_one_target_cancels_and_drains_actions() {
        let host = PointHost::default();
        let a = egui::Id::unique("point-test-a");
        let b = egui::Id::unique("point-test-b");
        assert!(!host.is_active(a));
        host.toggle(a);
        assert!(host.is_active(a));
        host.toggle(a);
        assert!(!host.is_active(a));
        host.toggle(a);
        host.toggle(b);
        assert!(host.is_active(b));
        assert!(!host.is_active(a));
        host.cancel();
        assert!(!host.is_active(b));

        host.toggle(a);
        host.complete(
            a,
            PointAction::Draft {
                owner: ShaderOwner::Session(SessionId::new()),
                crop: Arc::new(image(4, 4)),
                rect: NormalizedRect {
                    x: 0.1,
                    y: 0.2,
                    w: 0.3,
                    h: 0.4,
                },
                is_pin: false,
            },
        );
        assert!(!host.is_active(a));
        assert_eq!(host.take_actions().len(), 1);
        assert!(host.take_actions().is_empty());
    }

    fn pointer_input(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 300.0))),
            events,
            ..Default::default()
        }
    }

    fn pointer_button(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn run_overlay(
        ctx: &egui::Context,
        host: &PointHost,
        image: &ColorImage,
        vector: bool,
        events: Vec<egui::Event>,
    ) -> bool {
        let mut picked = false;
        let output = ctx.run_ui(pointer_input(events), |ui| {
            let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(200.0, 100.0));
            picked = show_overlay(
                ui,
                rect,
                image,
                vector,
                ShaderOwner::Session(SessionId::new()),
                host,
                egui::Id::unique("overlay-test"),
            );
        });
        output.drop_without_applying_deltas();
        picked
    }

    fn prime_overlay(ctx: &egui::Context, host: &PointHost, image: &ColorImage, vector: bool) {
        let _ = run_overlay(ctx, host, image, vector, vec![]);
    }

    #[test]
    fn overlay_click_pins_and_drag_selects_an_area_then_clears_active() {
        let ctx = egui::Context::default();
        let image = image(200, 100);
        let id = egui::Id::unique("overlay-test");
        let host = PointHost::default();
        let pos = Pos2::new(100.0, 50.0);
        host.toggle(id);
        prime_overlay(&ctx, &host, &image, false);
        let _ = run_overlay(
            &ctx,
            &host,
            &image,
            false,
            vec![egui::Event::PointerMoved(pos), pointer_button(pos, true)],
        );
        assert!(host.take_actions().is_empty(), "no action before release");
        let _ = run_overlay(&ctx, &host, &image, false, vec![pointer_button(pos, false)]);
        let actions = host.take_actions();
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            PointAction::Draft {
                rect, is_pin, crop, ..
            } => {
                assert!(is_pin);
                assert_eq!((rect.x, rect.y, rect.w, rect.h), (0.5, 0.5, 0.0, 0.0));
                assert_eq!(crop.size, [96, 96]);
            }
        }
        assert!(!host.is_active(id));

        host.toggle(id);
        prime_overlay(&ctx, &host, &image, false);
        let start = Pos2::new(20.0, 20.0);
        let end = Pos2::new(120.0, 70.0);
        let _ = run_overlay(
            &ctx,
            &host,
            &image,
            false,
            vec![
                egui::Event::PointerMoved(start),
                pointer_button(start, true),
            ],
        );
        let _ = run_overlay(
            &ctx,
            &host,
            &image,
            false,
            vec![egui::Event::PointerMoved(end)],
        );
        let _ = run_overlay(&ctx, &host, &image, false, vec![pointer_button(end, false)]);
        let actions = host.take_actions();
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            PointAction::Draft {
                rect, is_pin, crop, ..
            } => {
                assert!(!is_pin);
                assert_eq!(rect.x, 0.1);
                assert_eq!(rect.y, 0.2);
                assert_eq!(rect.w, 0.5);
                assert_eq!(rect.h, 0.5);
                assert_eq!(crop.size, [100, 50]);
            }
        }

        // Esc cancels an active pick without creating an action.
        host.toggle(id);
        prime_overlay(&ctx, &host, &image, false);
        let _ = run_overlay(
            &ctx,
            &host,
            &image,
            false,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(!host.is_active(id));
        assert!(host.take_actions().is_empty());
    }

    #[test]
    fn overlay_drag_released_outside_clamps_to_the_edge() {
        let ctx = egui::Context::default();
        let image = image(200, 100);
        let id = egui::Id::unique("overlay-test");
        let host = PointHost::default();
        host.toggle(id);
        prime_overlay(&ctx, &host, &image, false);
        let start = Pos2::new(100.0, 50.0);
        let outside = Pos2::new(900.0, 900.0);
        let _ = run_overlay(
            &ctx,
            &host,
            &image,
            false,
            vec![
                egui::Event::PointerMoved(start),
                pointer_button(start, true),
            ],
        );
        let _ = run_overlay(
            &ctx,
            &host,
            &image,
            false,
            vec![egui::Event::PointerMoved(outside)],
        );
        let _ = run_overlay(
            &ctx,
            &host,
            &image,
            false,
            vec![pointer_button(outside, false)],
        );
        let actions = host.take_actions();
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            PointAction::Draft {
                rect, is_pin, crop, ..
            } => {
                assert!(!is_pin);
                assert_eq!((rect.x, rect.y, rect.w, rect.h), (0.5, 0.5, 0.5, 0.5));
                assert_eq!(crop.size, [100, 50]);
            }
        }
    }

    #[test]
    fn svg_crops_are_composited_over_the_media_background() {
        let ctx = egui::Context::default();
        // Transparent left half, opaque red right half.
        let pixels = (0..100 * 50)
            .map(|i| {
                let x = i % 100;
                if x < 50 {
                    Color32::from_rgba_unmultiplied(0, 0, 0, 0)
                } else {
                    Color32::from_rgb(255, 0, 0)
                }
            })
            .collect();
        let image = ColorImage::new([100, 50], pixels);
        let id = egui::Id::unique("overlay-test");
        let host = PointHost::default();
        host.toggle(id);
        prime_overlay(&ctx, &host, &image, true);
        let pos = Pos2::new(10.0, 20.0);
        let _ = run_overlay(
            &ctx,
            &host,
            &image,
            true,
            vec![egui::Event::PointerMoved(pos), pointer_button(pos, true)],
        );
        let _ = run_overlay(&ctx, &host, &image, true, vec![pointer_button(pos, false)]);
        let actions = host.take_actions();
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            PointAction::Draft { crop, .. } => {
                assert!(crop.pixels.iter().all(|p| p.a() == 255));
                let [br, bg, bb, _] = theme::media_bg().to_srgba_unmultiplied();
                let [r, g, b, _] = crop.pixels[0].to_srgba_unmultiplied();
                assert_eq!((r, g, b), (br, bg, bb));
                assert!(
                    crop.pixels.iter().any(|p| {
                        let [r, g, b, _] = p.to_srgba_unmultiplied();
                        [r, g, b] != [br, bg, bb]
                    }),
                    "the pin ring is drawn over the composited background"
                );
            }
        }
    }

    fn run_overlay_with_clip(
        ctx: &egui::Context,
        host: &PointHost,
        image: &ColorImage,
        clip: Rect,
        events: Vec<egui::Event>,
    ) -> bool {
        let mut picked = false;
        let output = ctx.run_ui(pointer_input(events), |ui| {
            ui.set_clip_rect(clip);
            let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(200.0, 100.0));
            picked = show_overlay(
                ui,
                rect,
                image,
                false,
                ShaderOwner::Session(SessionId::new()),
                host,
                egui::Id::unique("overlay-test"),
            );
        });
        output.drop_without_applying_deltas();
        picked
    }

    fn run_overlay_with_cover(
        ctx: &egui::Context,
        host: &PointHost,
        image: &ColorImage,
        events: Vec<egui::Event>,
    ) -> bool {
        let mut picked = false;
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(200.0, 100.0));
        let output = ctx.run_ui(pointer_input(events), |ui| {
            picked = show_overlay(
                ui,
                rect,
                image,
                false,
                ShaderOwner::Session(SessionId::new()),
                host,
                egui::Id::unique("overlay-test"),
            );
            let _ = egui::Area::new(egui::Id::unique("cover-test"))
                .order(egui::Order::Foreground)
                .fixed_pos(Pos2::ZERO)
                .show(ui.ctx(), |ui| {
                    ui.allocate_exact_size(egui::vec2(200.0, 100.0), Sense::click_and_drag());
                });
        });
        output.drop_without_applying_deltas();
        picked
    }

    #[test]
    fn overlay_ignores_clicks_outside_its_clip_rect_and_under_another_layer() {
        let ctx = egui::Context::default();
        let image = image(200, 50);
        let id = egui::Id::unique("overlay-test");
        let pos = Pos2::new(100.0, 25.0);

        // Outside the clip rect (50×50) but inside the image rect (200×100).
        let host = PointHost::default();
        host.toggle(id);
        let clip = Rect::from_min_size(Pos2::ZERO, egui::vec2(50.0, 50.0));
        let _ = run_overlay_with_clip(&ctx, &host, &image, clip, vec![]);
        let _ = run_overlay_with_clip(
            &ctx,
            &host,
            &image,
            clip,
            vec![egui::Event::PointerMoved(pos), pointer_button(pos, true)],
        );
        let _ = run_overlay_with_clip(&ctx, &host, &image, clip, vec![pointer_button(pos, false)]);
        assert!(host.take_actions().is_empty());
        assert!(host.is_active(id));

        // Covered by a foreground layer.
        let ctx = egui::Context::default();
        let host = PointHost::default();
        host.toggle(id);
        let _ = run_overlay_with_cover(&ctx, &host, &image, vec![]);
        let _ = run_overlay_with_cover(&ctx, &host, &image, vec![]);
        let _ = run_overlay_with_cover(
            &ctx,
            &host,
            &image,
            vec![egui::Event::PointerMoved(pos), pointer_button(pos, true)],
        );
        let _ = run_overlay_with_cover(&ctx, &host, &image, vec![pointer_button(pos, false)]);
        assert!(host.take_actions().is_empty());
        assert!(host.is_active(id));
    }

    #[test]
    fn a_pin_on_a_transparent_svg_draws_a_dark_ring_on_media_bg() {
        let ctx = egui::Context::default();
        let image = ColorImage::new(
            [100, 100],
            vec![Color32::from_rgba_unmultiplied(0, 0, 0, 0); 100 * 100],
        );
        let id = egui::Id::unique("overlay-test");
        let host = PointHost::default();
        host.toggle(id);
        prime_overlay(&ctx, &host, &image, true);
        let pos = Pos2::new(100.0, 50.0);
        let _ = run_overlay(
            &ctx,
            &host,
            &image,
            true,
            vec![egui::Event::PointerMoved(pos), pointer_button(pos, true)],
        );
        let _ = run_overlay(&ctx, &host, &image, true, vec![pointer_button(pos, false)]);
        let actions = host.take_actions();
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            PointAction::Draft { crop, .. } => {
                assert!(crop.pixels.iter().all(|p| p.a() == 255));
                let [br, bg, bb, _] = theme::media_bg().to_srgba_unmultiplied();
                let dark = crop
                    .pixels
                    .iter()
                    .filter(|p| {
                        let [r, g, b, _] = p.to_srgba_unmultiplied();
                        r < 100 && g < 100 && b < 100
                    })
                    .count();
                assert!(dark > 0, "ring should be dark over media_bg");
                assert!(crop.pixels.iter().any(|p| {
                    let [r, g, b, _] = p.to_srgba_unmultiplied();
                    [r, g, b] == [br, bg, bb]
                }));
            }
        }
    }

    #[test]
    fn a_drag_ending_within_six_points_still_pins() {
        let ctx = egui::Context::default();
        let image = image(200, 100);
        let id = egui::Id::unique("overlay-test");
        let host = PointHost::default();
        host.toggle(id);
        prime_overlay(&ctx, &host, &image, false);
        let start = Pos2::new(100.0, 50.0);
        let far = Pos2::new(150.0, 50.0);
        let near = Pos2::new(102.0, 51.0);
        let _ = run_overlay(
            &ctx,
            &host,
            &image,
            false,
            vec![
                egui::Event::PointerMoved(start),
                pointer_button(start, true),
            ],
        );
        let _ = run_overlay(
            &ctx,
            &host,
            &image,
            false,
            vec![egui::Event::PointerMoved(far)],
        );
        let _ = run_overlay(
            &ctx,
            &host,
            &image,
            false,
            vec![egui::Event::PointerMoved(near)],
        );
        let _ = run_overlay(
            &ctx,
            &host,
            &image,
            false,
            vec![pointer_button(near, false)],
        );
        let actions = host.take_actions();
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            PointAction::Draft {
                rect, is_pin, crop, ..
            } => {
                assert!(is_pin);
                assert_eq!((rect.w, rect.h), (0.0, 0.0));
                assert_eq!(crop.size, [96, 96]);
            }
        }
    }
}
