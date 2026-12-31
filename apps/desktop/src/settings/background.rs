//! The picture behind windows (`background_image` in a theme block): where it comes from, how it
//! is made readable and how a window paints it. Loading blocks, so `App` runs it off the UI thread.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use egui::{Color32, ColorImage, CornerRadius, Rect, TextureHandle};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::chat::media;
use crate::settings::theme::{self, Mode};
use crate::ui::effects;

/// The picture shipped with the Abyss theme, as `background_image` names it.
pub const BUILTIN_ABYSS: &str = "builtin:abyss";
const ABYSS: &[u8] = include_bytes!("../../../../assets/backgrounds/abyss.jpg");

/// The picture shipped with the Sunset theme.
pub const BUILTIN_SUNSET: &str = "builtin:sunset";
const SUNSET: &[u8] = include_bytes!("../../../../assets/backgrounds/sunset.svg");

/// The picture shipped with the Blood theme.
pub const BUILTIN_BLOOD: &str = "builtin:blood";
const BLOOD: &[u8] = include_bytes!("../../../../assets/backgrounds/blood.svg");

/// The picture shipped with the Circuit theme, a still of its effect.
pub const BUILTIN_CIRCUIT: &str = "builtin:circuit";
const CIRCUIT: &[u8] = include_bytes!("../../../../assets/backgrounds/circuit.webp");

/// The folder beside `settings.json` that keeps downloaded and drawn pictures.
const FOLDER: &str = "backgrounds";
/// What every GPU holds, and enough for a window.
const MAX_SIDE: u32 = 2048;
/// The longest side of the picture in a theme preview.
const PREVIEW_SIDE: u32 = 200;
const JPEG_QUALITY: u8 = 88;
const MAX_SVG_BYTES: usize = 256 * 1024;

/// What a background is made from; a loaded one is dropped when this is no longer current.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    /// `background_image` as written.
    pub source: String,
    /// The folder of `settings.json`.
    pub data_dir: PathBuf,
    pub window: Color32,
    pub text: Color32,
    /// The user's own messages.
    pub user: Color32,
    pub muted: Color32,
}

/// Blocking: reads or downloads the picture and makes it readable.
pub fn load(request: &Request) -> Result<ColorImage, String> {
    load_with(request, MAX_SIDE, true)
}

/// Blocking: the picture of a theme preview, small, and never downloaded (one not kept yet is an
/// error), since a menu hover must not start a transfer.
pub fn load_preview(request: &Request) -> Result<ColorImage, String> {
    load_with(request, PREVIEW_SIDE, false)
}

fn load_with(request: &Request, max_side: u32, may_download: bool) -> Result<ColorImage, String> {
    let source = request.source.trim();
    let mut image = if source == BUILTIN_ABYSS {
        media::decode_picture(ABYSS, false, max_side)?
    } else if source == BUILTIN_SUNSET {
        media::decode_picture(SUNSET, true, max_side)?
    } else if source == BUILTIN_BLOOD {
        media::decode_picture(BLOOD, true, max_side)?
    } else if source == BUILTIN_CIRCUIT {
        media::decode_picture(CIRCUIT, false, max_side)?
    } else {
        let path = if media::is_web_url(source) {
            let kept = cached(&request.data_dir, source);
            match kept {
                Some(path) => path,
                None if may_download => request.data_dir.join(download(&request.data_dir, source)?),
                None => return Err(format!("{source} is not downloaded")),
            }
        } else {
            request.data_dir.join(xade_core::proc::expand_home(source))
        };
        let bytes = media::read_picture(&path)?;
        media::decode_picture(&bytes, is_svg(&path), max_side)?
    };
    make_readable(
        &mut image,
        request.window,
        [request.text, request.user],
        request.muted,
    );
    Ok(image)
}

fn is_svg(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
}

// ----- readability -----

const TEXT_CONTRAST: f32 = 4.5;
const MUTED_CONTRAST: f32 = 3.0;
/// How much of the window color always covers the picture.
const MIN_VEIL: f32 = 0.05;
/// How much of the window color covers the picture in a window whose text is everywhere.
pub(crate) const READING_VEIL: f32 = 0.4;
/// How much of their own color covers the picture around the windows: little, so that it visibly
/// runs on from one window to the next. The picture alone is already readable.
pub(crate) const CANVAS_VEIL: f32 = 0.12;
pub(crate) const SIDEBAR_VEIL: f32 = 0.3;
/// The same over a bright scene (`theme::bright_scene`).
pub(crate) const SIDEBAR_VEIL_BRIGHT: f32 = 0.68;

/// Darkens the picture (lightens it in a light theme) until text is readable on every pixel of it:
/// evenly by what suits 95% of it, then more on the pixels that still need it.
fn make_readable(image: &mut ColorImage, window: Color32, texts: [Color32; 2], muted: Color32) {
    let linear: Vec<f32> = (0..=255u8).map(theme::linear_channel).collect();
    let luminance = |c: Color32| {
        0.2126 * linear[usize::from(c.r())]
            + 0.7152 * linear[usize::from(c.g())]
            + 0.0722 * linear[usize::from(c.b())]
    };
    let contrast = |a: f32, b: f32| (a.max(b) + 0.05) / (a.min(b) + 0.05);
    let own = luminance(window);
    let lighter = luminance(texts[0]) > own;
    // A theme whose own window color misses the target is not asked for more than it has. A color
    // that is not on the text's side of the window color is left out: no exposure suits both.
    let wants: Vec<(f32, f32)> = [
        (texts[0], TEXT_CONTRAST),
        (texts[1], TEXT_CONTRAST),
        (muted, MUTED_CONTRAST),
    ]
    .into_iter()
    .map(|(fg, target)| (luminance(fg), target))
    .filter(|(fg, _)| if lighter { *fg > own } else { *fg < own })
    .map(|(fg, target)| (fg, target.min(contrast(fg, own)) - 0.01))
    .collect();
    let readable = |c: Color32| {
        let l = luminance(c);
        wants
            .iter()
            .all(|(fg, target)| lighter == (*fg > l) && contrast(*fg, l) >= *target)
    };
    // Toward black (white in a light theme), like a change of exposure: hues and shapes stay.
    let end = if lighter {
        Color32::BLACK
    } else {
        Color32::WHITE
    };
    let needed = |c: Color32| {
        if readable(c) {
            return 0.0;
        }
        let (mut low, mut high) = (0.0, 1.0);
        for _ in 0..7 {
            let mid = (low + high) / 2.0;
            if readable(blend(c, end, mid)) {
                high = mid;
            } else {
                low = mid;
            }
        }
        high
    };
    for pixel in image.pixels_mut() {
        // See-through parts show the window color.
        let solid = if pixel.a() < 255 {
            window.blend(*pixel)
        } else {
            *pixel
        };
        *pixel = blend(solid, window, MIN_VEIL);
    }
    let step = (image.pixels().len() / 20_000).max(1);
    let sample = image.pixels().iter().step_by(step);
    let mut sample: Vec<f32> = sample.map(|c| needed(*c)).collect();
    sample.sort_by(f32::total_cmp);
    let shared = sample
        .get(sample.len() * 95 / 100)
        .copied()
        .unwrap_or_default();
    for pixel in image.pixels_mut() {
        let exposed = blend(*pixel, end, shared);
        *pixel = blend(exposed, end, needed(exposed));
    }
}

fn blend(from: Color32, to: Color32, amount: f32) -> Color32 {
    let channel =
        |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * amount).round() as u8;
    Color32::from_rgb(
        channel(from.r(), to.r()),
        channel(from.g(), to.g()),
        channel(from.b(), to.b()),
    )
}

// ----- painting -----

fn slot() -> egui::Id {
    egui::Id::unique("window_background")
}

/// How long a picture takes to fade in, in seconds.
const FADE_IN: f32 = 0.35;

#[derive(Clone)]
struct Shown {
    texture: TextureHandle,
    /// From 0, the plain colors, to 1, the picture; and the frame it last moved in.
    faded_in: f32,
    frame: u64,
}

/// Fades `image` in behind every window; `None` goes back to the plain color.
pub fn set(ctx: &egui::Context, image: Option<ColorImage>) {
    put(ctx, image, 0.0);
}

/// Shows `image` behind every window with no fade, for a change that is covered anyway.
pub fn set_at_once(ctx: &egui::Context, image: ColorImage) {
    put(ctx, Some(image), 1.0);
}

fn put(ctx: &egui::Context, image: Option<ColorImage>, faded_in: f32) {
    theme::set_picture(image.is_some());
    // The widgets' own fills follow.
    theme::refresh(ctx);
    let shown = image.map(|image| Shown {
        texture: ctx.load_texture("window_background", image, Default::default()),
        faded_in,
        frame: ctx.cumulative_frame_nr(),
    });
    ctx.data_mut(|d| d.insert_temp::<Option<Shown>>(slot(), shown));
}

/// How far the picture has faded in, moved on once per frame. It counts frames, not the clock, so
/// that a slow first frame, which uploads the picture, does not swallow the fade.
fn faded_in(ctx: &egui::Context) -> f32 {
    const LONGEST_STEP: f32 = 0.05;
    let (frame, step) = (
        ctx.cumulative_frame_nr(),
        ctx.input(|i| i.stable_dt).min(LONGEST_STEP) / FADE_IN,
    );
    let now = ctx.data_mut(|d| {
        let Some(shown) = d.get_temp_mut_or_default::<Option<Shown>>(slot()) else {
            return 1.0;
        };
        if shown.frame != frame {
            shown.frame = frame;
            shown.faded_in = (shown.faded_in + step).min(1.0);
        }
        shown.faded_in
    });
    if now < 1.0 {
        ctx.request_repaint();
    }
    now
}

fn current(ctx: &egui::Context) -> Option<TextureHandle> {
    ctx.data(|d| d.get_temp::<Option<Shown>>(slot()))
        .flatten()
        .map(|shown| shown.texture)
}

/// The fill of a panel in a window's body: none while a picture or a theme effect shows behind it
/// (the window's frame has the plain color then).
pub fn body_fill(ctx: &egui::Context) -> Color32 {
    if effects::drawing() {
        return Color32::TRANSPARENT;
    }
    fill_or_clear(ctx, theme::bg_window())
}

/// The fill of a bar or panel that has the canvas's own color: none while a picture or an effect
/// shows on the canvas.
pub fn canvas_fill(ctx: &egui::Context) -> Color32 {
    if effects::on_canvas() {
        return Color32::TRANSPARENT;
    }
    fill_or_clear(ctx, theme::bg_app())
}

/// `fill` for a bar or panel on the canvas: none while `paint_canvas` shows the picture there.
pub fn fill_or_clear(ctx: &egui::Context, fill: Color32) -> Color32 {
    if current(ctx).is_some() {
        Color32::TRANSPARENT
    } else {
        fill
    }
}

const BACKING_MARGIN: egui::Vec2 = egui::vec2(6.0, 4.0);

/// In a theme without message containers: how much of what is behind a message is dimmed away, and
/// how far that takes to fade out around it, so it has no edge to see.
const DIMMED: f32 = 0.5;
const DIM_FADE: f32 = 20.0;

/// How far a [`backed`] box reaches left of its text: nothing while no picture shows, or in a theme
/// without them.
pub fn backing_reach(ctx: &egui::Context) -> f32 {
    if current(ctx).is_some() && theme::message_containers() {
        BACKING_MARGIN.x
    } else {
        0.0
    }
}

/// Draws `body` on a soft backing while a picture or an effect shows, for text that has no card of its own; the
/// picture stays clear around it.
pub fn backed<R>(ui: &mut egui::Ui, body: impl FnOnce(&mut egui::Ui) -> R) -> R {
    if !theme::message_containers() {
        return dimmed(ui, body);
    }
    let backing = ui.painter().add(egui::Shape::Noop);
    let drawn = ui.vertical(body);
    if shows_behind(ui.ctx()) && drawn.response.rect.height() > 0.0 {
        ui.painter().set(
            backing,
            egui::epaint::RectShape::filled(
                drawn.response.rect.expand2(BACKING_MARGIN),
                CornerRadius::same(theme::CARD_RADIUS),
                theme::bg_window().gamma_multiply(theme::glass_strength()),
            ),
        );
    }
    drawn.inner
}

fn shows_behind(ctx: &egui::Context) -> bool {
    current(ctx).is_some() || effects::behind()
}

/// Draws `body`, a message without a container: a moving effect behind it is dimmed softly, to keep
/// its text readable. A still picture already is, everywhere (`make_readable`).
pub fn dimmed<R>(ui: &mut egui::Ui, body: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let drawn = ui.vertical(body);
    if effects::behind() && drawn.response.rect.height() > 0.0 {
        let dim = dim_shape(drawn.response.rect);
        ui.data_mut(|d| {
            if let Some(dims) = d.get_temp_mut_or_default::<Option<Vec<egui::Shape>>>(dims_id()) {
                dims.push(dim.into());
            }
        });
    }
    drawn.inner
}

fn dims_id() -> egui::Id {
    egui::Id::unique("message_dims")
}

/// Keeps a place under all of a chat for what [`dimmed`] draws, which reaches past its message and
/// would darken what is around it. Give it to [`end_dims`] once the chat is drawn.
pub fn begin_dims(ui: &egui::Ui) -> egui::layers::ShapeIdx {
    ui.data_mut(|d| d.insert_temp(dims_id(), Some(Vec::<egui::Shape>::new())));
    ui.painter().add(egui::Shape::Noop)
}

pub fn end_dims(ui: &egui::Ui, place: egui::layers::ShapeIdx) {
    let dims = ui.data_mut(|d| {
        d.get_temp_mut_or_default::<Option<Vec<egui::Shape>>>(dims_id())
            .take()
    });
    if let Some(dims) = dims.filter(|dims| !dims.is_empty()) {
        ui.painter().set(place, egui::Shape::Vec(dims));
    }
}

fn dim_shape(text: Rect) -> egui::epaint::RectShape {
    // egui fades half inside the edge and half outside: the text keeps all of it.
    let rect = text.expand2(BACKING_MARGIN).expand(DIM_FADE * 0.5);
    let color = theme::bg_window().gamma_multiply(DIMMED);
    egui::epaint::RectShape::filled(rect, CornerRadius::same(theme::CARD_RADIUS), color)
        .with_blur_width(DIM_FADE)
}

/// Covers the app window with the picture, under a see-through layer of the canvas color for the
/// bars and the Home grid.
pub fn paint_canvas(ui: &egui::Ui, rect: Rect) {
    cover(
        ui,
        rect,
        0,
        Some(theme::bg_app().gamma_multiply(CANVAS_VEIL)),
    );
}

/// The veil of a window whose text is everywhere.
pub fn reading_veil() -> Color32 {
    theme::bg_window().gamma_multiply(READING_VEIL)
}

/// Covers `rect`, a terminal's pane, with its part of the picture or of the effect behind the app
/// under the terminal's own color, letting `transparency` percent through.
pub fn paint_terminal(ui: &egui::Ui, rect: Rect, transparency: u8) {
    let keep = 1.0 - f32::from(transparency.min(100)) / 100.0;
    let veil = theme::terminal_bg().gamma_multiply(keep);
    cover(ui, rect, theme::PANE_RADIUS - 1, Some(veil));
}

/// Shows the effect behind the app on `rect`, a bar with a color of its own. Under a picture the
/// bar has none, and the canvas shows.
pub fn paint_bar(ui: &egui::Ui, rect: Rect) {
    if current(ui.ctx()).is_none() {
        effects::paint_behind(ui, rect, 0);
    }
}

/// Covers `rect`, a pane, with its part of the picture under `veil`, a see-through color.
pub fn paint(ui: &egui::Ui, rect: Rect, veil: Option<Color32>) {
    cover(ui, rect, theme::PANE_RADIUS - 1, veil);
}

/// Covers `rect`, the sidebar panel, with its part of the picture under a see-through layer of its own color.
/// Its frame's own fill is the plain color, which stays when there is no picture.
pub fn paint_sidebar(ui: &egui::Ui, rect: Rect) {
    effects::mark_sidebar(rect, theme::PANE_RADIUS);
    let veil = if theme::bright_scene() {
        SIDEBAR_VEIL_BRIGHT
    } else {
        SIDEBAR_VEIL
    };
    let veil = theme::bg_sidebar().gamma_multiply(veil);
    cover(ui, rect, theme::PANE_RADIUS, Some(veil));
}

/// Draws the part of the picture that falls on `rect`. One picture spans the whole app window, so
/// what each region paints joins up, also where panes overlap. The effect behind the app
/// goes over the picture or the region's plain color.
fn cover(ui: &egui::Ui, rect: Rect, corner: u8, veil: Option<Color32>) {
    let moving = effects::behind();
    let Some(texture) = current(ui.ctx()) else {
        if moving {
            effects::paint_behind(ui, rect, corner);
            if let Some(veil) = veil {
                ui.painter().rect_filled(rect, corner, veil);
            }
        }
        return;
    };
    let Some(uv) = part(rect, ui.ctx().viewport_rect(), texture.resolution_vec2()) else {
        return;
    };
    let radius = CornerRadius::same(corner);
    // The region's plain color, which its veil is made of.
    let plain = veil
        .filter(|c| c.a() > 0)
        .map_or(theme::bg_window(), |c| c.to_opaque());
    let replaced = effects::replaced_picture();
    if replaced < 1.0 {
        ui.painter().add(
            egui::epaint::RectShape::filled(rect, radius, Color32::WHITE)
                .with_texture(texture.id(), uv),
        );
    }
    if replaced > 0.0 {
        ui.painter()
            .rect_filled(rect, radius, plain.gamma_multiply(replaced));
    }
    if moving {
        effects::paint_behind(ui, rect, corner);
    }
    if let Some(veil) = veil {
        ui.painter().rect_filled(rect, radius, veil);
    }
    let left = 1.0 - faded_in(ui.ctx());
    if left > 0.0 {
        // It gives way to the picture.
        ui.painter()
            .rect_filled(rect, radius, plain.gamma_multiply(left));
    }
}

/// A nearly solid backing for a bar at `rect` that floats over scrolling content: its part of the
/// picture, or the window color. It fades out below the bar instead of ending on a hard line.
pub fn bar_veil(ctx: &egui::Context, rect: Rect) -> egui::Mesh {
    const FADE: f32 = 18.0;
    let white = Rect::from_min_max(egui::epaint::WHITE_UV, egui::epaint::WHITE_UV);
    let below = Rect::from_min_size(rect.left_bottom(), egui::vec2(rect.width(), FADE));
    let whole = rect.union(below);
    let shown = current(ctx).filter(|_| effects::replaced_picture() < 0.5);
    let picture = shown.and_then(|texture| {
        let uv = part(whole, ctx.viewport_rect(), texture.resolution_vec2())?;
        Some((texture.id(), uv, Color32::WHITE))
    });
    let (texture, uv, color) =
        picture.unwrap_or((egui::TextureId::default(), white, theme::bg_window()));
    let solid = color.gamma_multiply(0.9 * faded_in(ctx));
    let turn = egui::lerp(uv.y_range(), rect.height() / whole.height());
    let mut mesh = egui::Mesh::with_texture(texture);
    for (y, v, color) in [
        (rect.top(), uv.top(), solid),
        (rect.bottom(), turn, solid),
        (whole.bottom(), uv.bottom(), Color32::TRANSPARENT),
    ] {
        for (x, u) in [(rect.left(), uv.left()), (rect.right(), uv.right())] {
            mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(x, y),
                uv: egui::pos2(u, v),
                color,
            });
        }
    }
    for row in [0, 2] {
        mesh.add_triangle(row, row + 1, row + 2);
        mesh.add_triangle(row + 1, row + 3, row + 2);
    }
    mesh
}

/// The texture coordinates of `rect` when a picture of `size` fills `app`, centered and cropped
/// to its shape.
fn part(rect: Rect, app: Rect, size: egui::Vec2) -> Option<Rect> {
    let scale = (app.width() / size.x).max(app.height() / size.y);
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let whole = Rect::from_center_size(app.center(), size * scale);
    let at = |p: egui::Pos2| ((p - whole.min) / whole.size()).to_pos2();
    Some(Rect::from_min_max(at(rect.min), at(rect.max)))
}

// ----- theme previews -----

/// The small pictures of the Theme menu's previews, by `preview_key`; `None` while loading or when
/// it could not be had. Kept for the session: a few hundred KB at most.
#[derive(Clone, Default)]
struct Previews(HashMap<u64, Option<TextureHandle>>);

/// What a preview picture is made from: the picture and the colors it is made readable for.
pub fn preview_key(request: &Request) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    request.source.hash(&mut hasher);
    [request.window, request.text, request.user, request.muted].hash(&mut hasher);
    hasher.finish()
}

/// The loaded picture of a preview.
pub fn preview(ctx: &egui::Context, key: u64) -> Option<TextureHandle> {
    ctx.data(|d| d.get_temp::<Previews>(slot()))
        .and_then(|p| p.0.get(&key).cloned().flatten())
}

/// True the first time `key` is asked, which is when the caller loads it; later calls say false.
pub fn preview_ask(ctx: &egui::Context, key: u64) -> bool {
    ctx.data_mut(|d| {
        let previews = d.get_temp_mut_or_default::<Previews>(slot());
        let asked = previews.0.contains_key(&key);
        previews.0.entry(key).or_default();
        !asked
    })
}

/// Keeps the loaded picture of a preview; a failure leaves it without one.
pub fn set_preview(ctx: &egui::Context, key: u64, image: Option<ColorImage>) {
    let texture = image.map(|image| ctx.load_texture("theme_preview", image, Default::default()));
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Previews>(slot())
            .0
            .insert(key, texture);
    });
}

// ----- pictures a Configure with AI reply asks for -----

#[derive(Clone, Debug, PartialEq)]
struct Found {
    url: String,
    credit: String,
}

/// The image searches of one Configure with AI panel: results are kept, since the service allows
/// few searches a day, and a picture already offered is not offered again.
#[derive(Default)]
pub struct Searches {
    results: HashMap<String, Vec<Found>>,
    offered: HashSet<String>,
}

/// Blocking: turns what the reply `raw` says for `background_image` (`search:<words>`, a web
/// address or an SVG) into a picture in the data folder, named by its path. One that cannot be had
/// is left out and the note says why. A reply that is not JSON comes back as it is.
pub fn resolve_reply(raw: String, data_dir: &Path, searches: &Arc<Mutex<Searches>>) -> String {
    let Ok(mut reply) = serde_json::from_str::<Value>(crate::settings::ai::extract_json(&raw))
    else {
        return raw;
    };
    let mut notes = Vec::new();
    for mode in Mode::ALL {
        let Some(block) = reply
            .get_mut("changes")
            .and_then(|c| c.get_mut(mode.block()))
            .and_then(Value::as_object_mut)
        else {
            continue;
        };
        let Some(source) = block.get(theme::BACKGROUND_KEY).and_then(Value::as_str) else {
            continue;
        };
        match obtain(source.trim(), data_dir, searches) {
            Ok((path, credit)) => {
                block.insert(theme::BACKGROUND_KEY.into(), path.into());
                notes.extend(credit);
            }
            Err(e) => {
                tracing::warn!(error = %e, "background image not loaded");
                block.remove(theme::BACKGROUND_KEY);
                notes.push((crate::i18n::t().settings.ai_background_failed)(&e));
            }
        }
        if block.is_empty() {
            if let Some(changes) = reply.get_mut("changes").and_then(Value::as_object_mut) {
                changes.remove(mode.block());
            }
        }
    }
    if notes.is_empty() {
        return reply.to_string();
    }
    if let Some(reply) = reply.as_object_mut() {
        let note = reply.get("note").and_then(Value::as_str).unwrap_or("");
        let note = std::iter::once(note.to_string())
            .chain(notes)
            .filter(|n| !n.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        reply.insert("note".into(), note.into());
    }
    reply.to_string()
}

/// The `background_image` value for `source`, and the picture's credit when it was searched for.
fn obtain(
    source: &str,
    data_dir: &Path,
    searches: &Arc<Mutex<Searches>>,
) -> Result<(String, Option<String>), String> {
    if let Some(query) = source.strip_prefix("search:") {
        return find(query.trim(), data_dir, searches).map(|(path, credit)| (path, Some(credit)));
    }
    if source.starts_with("<svg") || source.starts_with("<?xml") {
        return keep_svg(source, data_dir).map(|path| (path, None));
    }
    if media::is_web_url(source) {
        return download(data_dir, source).map(|path| (path, None));
    }
    Ok((source.to_string(), None))
}

fn keep_svg(svg: &str, data_dir: &Path) -> Result<String, String> {
    if svg.len() > MAX_SVG_BYTES {
        return Err((crate::i18n::t().chat.media_too_large)(1));
    }
    // Drawn once, small, so a broken one is never saved.
    media::decode_picture(svg.as_bytes(), true, 64)?;
    keep_file(data_dir, FOLDER, "svg", svg)
}

/// The first picture for `query` not offered yet that downloads.
fn find(
    query: &str,
    data_dir: &Path,
    searches: &Arc<Mutex<Searches>>,
) -> Result<(String, String), String> {
    const TRIES: usize = 4;
    let t = &crate::i18n::t().settings;
    let lock = || searches.lock().unwrap_or_else(|e| e.into_inner());
    let known = lock().results.get(query).cloned();
    let results = match known {
        Some(results) => results,
        None => {
            let results = search(query)?;
            lock().results.insert(query.to_string(), results.clone());
            results
        }
    };
    let mut failure = None;
    for _ in 0..TRIES {
        let next = {
            let mut searches = lock();
            let next = results
                .iter()
                .find(|f| !searches.offered.contains(&f.url))
                .cloned();
            if let Some(found) = &next {
                searches.offered.insert(found.url.clone());
            }
            next
        };
        let Some(found) = next else { break };
        match download(data_dir, &found.url) {
            Ok(path) => return Ok((path, found.credit)),
            Err(e) => failure = Some(e),
        }
    }
    Err(failure.unwrap_or_else(|| (t.ai_background_none)(query)))
}

/// Openly licensed pictures from Openverse (no account or key): wide, large ones first.
fn search(query: &str) -> Result<Vec<Found>, String> {
    let url = format!(
        "https://api.openverse.org/v1/images/?q={}&aspect_ratio=wide&size=large&page_size=20",
        crate::app::errors::percent_encode(query)
    );
    let (bytes, _) = media::fetch_picture(&url)?;
    parse_search(&bytes)
}

fn parse_search(bytes: &[u8]) -> Result<Vec<Found>, String> {
    let value: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let results = value.get("results").and_then(Value::as_array);
    Ok(results
        .into_iter()
        .flatten()
        .filter(|r| r.get("mature").and_then(Value::as_bool) != Some(true))
        .filter_map(|r| {
            let text = |key| {
                r.get(key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            };
            let url = text("url").filter(|url| media::is_web_url(url))?;
            let license = match text("license").unwrap_or_default() {
                "cc0" => "CC0".to_string(),
                "pdm" => "public domain".to_string(),
                other => format!(
                    "CC {} {}",
                    other.to_uppercase(),
                    text("license_version").unwrap_or_default()
                ),
            };
            let credit = (crate::i18n::t().settings.ai_background_credit)(
                &plain(text("title").unwrap_or("Untitled")),
                &plain(text("creator").unwrap_or("unknown")),
                license.trim(),
            );
            Some(Found {
                url: url.to_string(),
                credit,
            })
        })
        .collect())
}

/// `text` without the HTML tags some titles and names carry.
fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in text.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.trim().to_string()
}

// ----- files -----

fn hash(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The kept download of `url`, if there is one.
fn cached(data_dir: &Path, url: &str) -> Option<PathBuf> {
    ["jpg", "svg"]
        .iter()
        .map(|ext| data_dir.join(FOLDER).join(format!("{}.{ext}", hash(url))))
        .find(|path| path.is_file())
}

/// Downloads `url` into the data folder, no larger than a window needs, and returns its path
/// relative to that folder.
fn download(data_dir: &Path, url: &str) -> Result<String, String> {
    let (bytes, svg) = media::fetch_picture(url)?;
    let picture = media::decode_picture(&bytes, svg, MAX_SIDE)?;
    if svg {
        return keep(data_dir, &format!("{}.svg", hash(url)), &bytes);
    }
    let rgb: Vec<u8> = picture
        .pixels()
        .iter()
        .flat_map(|c| [c.r(), c.g(), c.b()])
        .collect();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY)
        .encode(
            &rgb,
            picture.width() as u32,
            picture.height() as u32,
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| e.to_string())?;
    keep(data_dir, &format!("{}.jpg", hash(url)), &jpeg)
}

/// Keeps `text`, which a model wrote, in `folder` of the data folder, named by its content.
pub(crate) fn keep_file(
    data_dir: &Path,
    folder: &str,
    extension: &str,
    text: &str,
) -> Result<String, String> {
    let name = format!("{}.{extension}", hash(text));
    keep_in(data_dir, folder, &name, text.as_bytes())
}

fn keep(data_dir: &Path, name: &str, bytes: &[u8]) -> Result<String, String> {
    keep_in(data_dir, FOLDER, name, bytes)
}

fn keep_in(data_dir: &Path, within: &str, name: &str, bytes: &[u8]) -> Result<String, String> {
    let folder = data_dir.join(within);
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    // Through a temp file, so a stopped write never leaves half a picture under the name.
    let tmp = folder.join(format!("{name}.{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, folder.join(name)).map_err(|e| e.to_string())?;
    Ok(format!("{within}/{name}"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::settings::theme::Palette;

    fn contrast(a: Color32, b: Color32) -> f32 {
        let l = |c: Color32| {
            0.2126 * theme::linear_channel(c.r())
                + 0.7152 * theme::linear_channel(c.g())
                + 0.0722 * theme::linear_channel(c.b())
        };
        (l(a).max(l(b)) + 0.05) / (l(a).min(l(b)) + 0.05)
    }

    #[test]
    fn text_is_readable_on_every_pixel_in_every_theme() {
        let mut pixels = Vec::new();
        for r in (0..=255).step_by(15) {
            for g in (0..=255).step_by(15) {
                for b in (0..=255).step_by(15) {
                    pixels.push(Color32::from_rgb(r as u8, g as u8, b as u8));
                }
            }
        }
        pixels.push(Color32::TRANSPARENT);
        for mode in Mode::ALL {
            let p = Palette::preset(mode);
            let mut image = ColorImage::new([pixels.len(), 1], pixels.clone());
            make_readable(&mut image, p.bg_window, [p.text, p.text_user], p.text_muted);
            for c in image.pixels() {
                assert!(contrast(p.text, *c) >= 4.4, "{mode:?} text on {c:?}");
                assert!(contrast(p.text_muted, *c) >= 2.9, "{mode:?} muted on {c:?}");
            }
        }
    }

    #[test]
    fn a_picture_already_calm_keeps_most_of_itself() {
        let p = Palette::preset(Mode::Dark);
        let deep = Color32::from_rgb(5, 30, 40);
        let mut image = ColorImage::new([4, 4], vec![deep; 16]);
        make_readable(&mut image, p.bg_window, [p.text, p.text_user], p.text_muted);
        assert_eq!(image.pixels()[0], blend(deep, p.bg_window, MIN_VEIL));
    }

    #[test]
    fn a_color_no_exposure_can_suit_does_not_wash_the_picture_out() {
        let picture = [
            Color32::from_rgb(200, 90, 40),
            Color32::from_rgb(20, 60, 120),
        ];
        for mode in [Mode::Dark, Mode::Light] {
            let p = Palette::preset(mode);
            let made = |user, muted| {
                let mut image = ColorImage::new([2, 1], picture.to_vec());
                make_readable(&mut image, p.bg_window, [p.text, user], muted);
                image.pixels().to_vec()
            };
            let usual = made(p.text, p.text);
            // The window's own color, and one on its other side.
            let beyond = if mode == Mode::Dark {
                Color32::BLACK
            } else {
                Color32::WHITE
            };
            for odd in [p.bg_window, beyond] {
                assert_eq!(made(odd, p.text), usual, "{mode:?} user {odd:?}");
                assert_eq!(made(p.text, odd), usual, "{mode:?} muted {odd:?}");
            }
            assert_ne!(usual[0], usual[1]);
        }
    }

    #[test]
    fn a_preview_is_made_again_for_every_color_it_depends_on() {
        let p = Palette::preset(Mode::Abyss);
        let request = Request {
            source: BUILTIN_ABYSS.into(),
            data_dir: PathBuf::new(),
            window: p.bg_window,
            text: p.text,
            user: p.text_user,
            muted: p.text_muted,
        };
        let key = preview_key(&request);
        let changes: [fn(&mut Request); 4] = [
            |r| r.window = Color32::RED,
            |r| r.text = Color32::RED,
            |r| r.user = Color32::RED,
            |r| r.muted = Color32::RED,
        ];
        for change in changes {
            let mut other = request.clone();
            change(&mut other);
            assert_ne!(preview_key(&other), key);
        }
    }

    #[test]
    fn regions_share_one_picture_that_fills_the_app_window() {
        let rect = |x0, y0, x1, y1| Rect::from_min_max(egui::pos2(x0, y0), egui::pos2(x1, y1));
        let size = egui::vec2(200.0, 100.0);
        // A square window crops the sides of a wide picture.
        let app = rect(0.0, 0.0, 400.0, 400.0);
        assert_eq!(part(app, app, size), Some(rect(0.25, 0.0, 0.75, 1.0)));
        let left = part(rect(0.0, 0.0, 100.0, 400.0), app, size).unwrap();
        let right = part(rect(100.0, 0.0, 400.0, 400.0), app, size).unwrap();
        assert_eq!(left.right(), right.left());
        assert_eq!(part(app, Rect::ZERO, size), None);
    }

    #[test]
    fn the_shipped_pictures_load() {
        for mode in [Mode::Abyss, Mode::Sunset, Mode::Blood, Mode::Circuit] {
            let p = Palette::preset(mode);
            let image = load(&Request {
                source: p.background_image.unwrap(),
                data_dir: PathBuf::new(),
                window: p.bg_window,
                text: p.text,
                user: p.text_user,
                muted: p.text_muted,
            })
            .unwrap();
            assert!(image.width() >= 1600, "{mode:?}");
            // The user's own messages may lie right on it.
            let least = image.pixels().iter().step_by(7);
            let least = least.map(|c| contrast(p.text_user, *c));
            let least = least.fold(f32::MAX, f32::min);
            assert!(least > TEXT_CONTRAST - 0.2, "{mode:?}: {least}");
        }
    }

    #[test]
    fn a_drawn_background_is_kept_in_the_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 10"><rect width="16" height="10" fill="#012"/></svg>"##;
        let raw = serde_json::json!({
            "changes": {"theme": {"background_image": svg, "text": "#ffffff"}}, "note": "Done."
        });
        let out = resolve_reply(raw.to_string(), dir.path(), &Default::default());
        let out: Value = serde_json::from_str(&out).unwrap();
        let path = out["changes"]["theme"]["background_image"]
            .as_str()
            .unwrap();
        assert!(path.starts_with("backgrounds/") && path.ends_with(".svg"));
        assert_eq!(std::fs::read_to_string(dir.path().join(path)).unwrap(), svg);
        assert_eq!(out["changes"]["theme"]["text"], "#ffffff");
        assert_eq!(out["note"], "Done.");
    }

    #[test]
    fn a_background_that_fails_leaves_the_rest_of_the_reply() {
        let dir = tempfile::tempdir().unwrap();
        let raw = r##"{"changes":{"theme":{"background_image":"<svg broken","text":"#ffffff"},"theme_light":{"background_image":"<svg broken"}},"note":"Done."}"##;
        let out = resolve_reply(raw.into(), dir.path(), &Default::default());
        let out: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            out["changes"],
            serde_json::json!({"theme": {"text": "#ffffff"}})
        );
        assert!(out["note"].as_str().unwrap().starts_with("Done.\n"));
        assert_eq!(
            resolve_reply("no json".into(), dir.path(), &Default::default()),
            "no json"
        );
    }

    #[test]
    fn search_results_carry_their_credit_and_skip_mature_ones() {
        let found = parse_search(
            br#"{"results":[
            {"url":"https://x.test/a.jpg","title":"<div class='fn'> Deep</div>","creator":"Ana","license":"by-sa","license_version":"4.0","mature":false},
            {"url":"https://x.test/b.jpg","title":"No","license":"cc0","mature":true},
            {"url":"file:///etc/passwd","title":"No","license":"cc0"}]}"#,
        )
        .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].url, "https://x.test/a.jpg");
        for part in ["\"Deep\"", "Ana", "CC BY-SA 4.0"] {
            assert!(found[0].credit.contains(part), "{}", found[0].credit);
        }
    }

    /// Searches Openverse for real; run by hand. `XADE_SHOT_DIR` keeps the readable pictures.
    #[test]
    #[ignore = "uses the network"]
    fn a_search_downloads_a_new_picture_each_time() {
        let dir = tempfile::tempdir().unwrap();
        let searches = Default::default();
        let mut seen = HashSet::new();
        for i in 0..2 {
            let raw = r#"{"changes":{"theme":{"background_image":"search:misty forest"}},"note":"Found one."}"#;
            let out = resolve_reply(raw.into(), dir.path(), &searches);
            let out: Value = serde_json::from_str(&out).unwrap();
            let source = out["changes"]["theme"]["background_image"]
                .as_str()
                .unwrap_or_else(|| panic!("{out}"))
                .to_string();
            println!("{}", out["note"]);
            assert!(seen.insert(source.clone()));
            let p = Palette::preset(Mode::Dark);
            let image = load(&Request {
                source,
                data_dir: dir.path().into(),
                window: p.bg_window,
                text: p.text,
                user: p.text_user,
                muted: p.text_muted,
            })
            .unwrap();
            if let Some(shots) = std::env::var_os("XADE_SHOT_DIR") {
                let rgba: Vec<u8> = image.pixels().iter().flat_map(|c| c.to_array()).collect();
                let (w, h) = (image.width() as u32, image.height() as u32);
                image::RgbaImage::from_raw(w, h, rgba)
                    .unwrap()
                    .save(Path::new(&shots).join(format!("search_{i}.png")))
                    .unwrap();
            }
        }
    }

    #[test]
    fn a_picture_fades_in_over_several_frames() {
        let ctx = egui::Context::default();
        // Not through `set`, which tells every test that a picture shows.
        let show = |faded_in| {
            let image = ColorImage::filled([4, 4], Color32::RED);
            let shown = Shown {
                texture: ctx.load_texture("picture", image, Default::default()),
                faded_in,
                frame: ctx.cumulative_frame_nr(),
            };
            ctx.data_mut(|d| d.insert_temp(slot(), Some(shown)));
        };
        let frame = || {
            let mut now = 0.0;
            ctx.run_ui(egui::RawInput::default(), |ui| now = faded_in(ui.ctx()))
                .textures_delta
                .clear();
            now
        };
        show(0.0);
        let steps: Vec<f32> = (0..60).map(|_| frame()).collect();
        assert!(steps[0] < 0.5 && steps.is_sorted(), "{steps:?}");
        assert_eq!(steps[59], 1.0);
        show(1.0);
        assert_eq!(frame(), 1.0);
    }
}
