//! The images and SVGs chat shows: a cache of textures the views read and fill with requests.
//! Reading, fetching and decoding are `Job`s that `App` runs off the UI thread.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use egui::{SizeHint, Vec2};
use image::{DynamicImage, ImageDecoder};
use resvg::usvg;

use crate::chat::canvas::{Canvases, SnapshotKey};
use crate::chat::media::animation::Gif;
use crate::chat::shader::ShaderOwner;
use crate::settings::config;

mod animation;

const MAX_BYTES: usize = 10 * 1024 * 1024;
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_REDIRECTS: u32 = 5;
const USER_AGENT: &str = "Xade";
/// The box an inline image fits in, in points.
pub const MAX_INLINE_W: f32 = 560.0;
pub const MAX_INLINE_H: f32 = 420.0;
const MAX_TEXTURE_CAP: usize = 4096;
const MAX_CACHE_ENTRIES: usize = 128;
/// Texture memory kept: large images reach this long before the entry cap.
const MAX_CACHE_BYTES: usize = 256 * 1024 * 1024;
/// Pixels a raster may decode into, so a small file cannot exhaust memory.
const MAX_DECODE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_DECODE_SIDE: u32 = 16_384;

/// What a texture is made from.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub enum MediaKey {
    /// An `svg` block, by the hash of its source.
    Svg(u64),
    /// A display LaTeX math block, by the hash of its TeX and foreground RGB.
    Math {
        hash: u64,
        color: [u8; 3],
    },
    File(PathBuf),
    /// A file outside the session folder and temp: never read, so it raises no macOS prompt.
    Outside(PathBuf),
    Url(String),
    /// An inline canvas snapshot, keyed by source, theme and quantized scale.
    Snapshot(SnapshotKey),
}

impl MediaKey {
    /// The key of a markdown image's destination in a session working in `cwd`. Never touches
    /// the disk.
    pub fn image(dest: &str, cwd: &Path) -> MediaKey {
        if let Some(path) = dest.strip_prefix("file://") {
            return MediaKey::file(path.into(), cwd);
        }
        if has_scheme(dest) {
            return MediaKey::Url(dest.to_string());
        }
        let path = match (dest.strip_prefix("~/"), dirs::home_dir()) {
            (Some(rest), Some(home)) => home.join(rest),
            _ => cwd.join(dest),
        };
        MediaKey::file(path, cwd)
    }

    /// `File`, or `Outside` when Xade Code may not read `path` (`scope::may_read`).
    fn file(path: PathBuf, cwd: &Path) -> MediaKey {
        if crate::workspace::scope::may_read(&path, cwd) {
            MediaKey::File(path)
        } else {
            MediaKey::Outside(path)
        }
    }
}

/// `scheme:`, one letter excluded: that is a Windows drive.
fn has_scheme(dest: &str) -> bool {
    dest.split_once(':').is_some_and(|(scheme, _)| {
        scheme.len() > 1
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    })
}

/// Whether `url` is one the viewer may fetch or hand to the browser.
pub fn is_web_url(url: &str) -> bool {
    ["http://", "https://"].into_iter().any(|scheme| {
        url.get(..scheme.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(scheme))
    })
}

/// A cache entry: SVGs are drawn again, larger, for the lightbox.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Slot {
    key: MediaKey,
    zoomed: bool,
}

impl Slot {
    fn new(key: &MediaKey, zoomed: bool) -> Slot {
        Slot {
            key: key.clone(),
            zoomed,
        }
    }
}

#[derive(Clone)]
pub enum MediaState {
    Loading,
    Ready {
        /// The pixels on screen, kept for Point & Fix crops.
        image: Arc<egui::ColorImage>,
        texture: egui::TextureHandle,
        /// Points at 1:1.
        size: Vec2,
        /// An SVG: painted on `theme::media_bg`.
        vector: bool,
    },
    Failed(Arc<str>),
}

/// The pixels a job produced.
#[derive(Debug)]
pub struct Decoded {
    image: egui::ColorImage,
    size: Vec2,
    vector: bool,
    /// Of a GIF, what plays it on from `image`.
    gif: Option<Gif>,
}

/// What the window can show, read on the UI thread for the decoder.
#[derive(Clone, Copy, Debug)]
struct Limits {
    max_side: u32,
    pixels_per_point: f32,
}

impl Limits {
    /// The width an SVG is rasterized at.
    fn svg_width(self, zoomed: bool) -> u32 {
        if zoomed {
            return self.max_side;
        }
        self.inline_side(MAX_INLINE_W)
    }

    /// `points` of the inline preview, in device pixels.
    fn inline_side(self, points: f32) -> u32 {
        let pixels = (points * self.pixels_per_point).round() as u32;
        pixels.max(256).min(self.max_side)
    }
}

#[derive(Debug)]
enum Source {
    Svg(Arc<str>),
    Math {
        tex: Arc<str>,
        color: [u8; 3],
    },
    File(PathBuf),
    Url(String),
    /// The file of a GIF already shown inline, for a large copy that opens on the same frame.
    Gif {
        file: Arc<[u8]>,
        frame: usize,
        mtime: Option<SystemTime>,
    },
}

/// One blocking load, made by `MediaCache` and run by the app.
#[derive(Debug)]
pub struct Job {
    slot: Slot,
    source: Source,
    limits: Limits,
    /// A refresh: skip the load while the file's mtime is still this.
    unless: Option<Option<SystemTime>>,
}

/// A finished job.
#[derive(Debug)]
pub struct Loaded {
    slot: Slot,
    result: Result<Decoded, String>,
    /// Of a file, read before its bytes, so a later change is never missed.
    mtime: Option<SystemTime>,
}

impl Job {
    /// Blocking: disk, network and decoding. `None` when a refresh found nothing new. A panic in
    /// a decoder becomes a failure, never an endless spinner.
    pub fn run(self) -> Option<Loaded> {
        let mtime = match &self.source {
            Source::File(path) => crate::workspace::editor::mtime(path),
            Source::Gif { mtime, .. } => *mtime,
            Source::Svg(_) | Source::Math { .. } | Source::Url(_) => None,
        };
        if self.unless == Some(mtime) {
            return None;
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            load(&self.source, &self.slot, self.limits)
        }))
        .unwrap_or_else(|_| Err(crate::i18n::t().chat.media_decoder_crashed.into()));
        if let Err(e) = &result {
            tracing::debug!(error = %e, "media not loaded");
        }
        Some(Loaded {
            slot: self.slot,
            result,
            mtime,
        })
    }
}

fn load(source: &Source, slot: &Slot, limits: Limits) -> Result<Decoded, String> {
    let width = limits.svg_width(slot.zoomed);
    // The lightbox keeps what the GPU holds; the inline preview only what it can show.
    let (max_w, max_h) = if slot.zoomed {
        (limits.max_side, limits.max_side)
    } else {
        (
            limits.inline_side(MAX_INLINE_W),
            limits.inline_side(MAX_INLINE_H),
        )
    };
    let (bytes, svg) = match source {
        Source::Svg(text) => return decode_svg(text.as_bytes(), width, limits),
        Source::Math { tex, color } => return decode_math(tex, *color, limits),
        Source::Gif { file, frame, .. } => {
            return decode_gif(Arc::clone(file), *frame, max_w, max_h);
        }
        Source::File(path) => {
            let svg = path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("svg"));
            (read_file(path, MAX_BYTES)?, svg)
        }
        Source::Url(url) => fetch(url, MAX_BYTES, HTTP_TIMEOUT)?,
    };
    if svg {
        decode_svg(&bytes, width, limits)
    } else if image::guess_format(&bytes).ok() == Some(image::ImageFormat::Gif) {
        decode_gif(bytes.into(), 0, max_w, max_h)
    } else {
        decode_raster(&bytes, max_w, max_h)
    }
}

/// At most `max` bytes of `reader`; more is an error.
fn read_capped(reader: impl Read, max: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    reader
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > max {
        return Err((crate::i18n::t().chat.media_too_large)(max / (1024 * 1024)));
    }
    Ok(bytes)
}

fn read_file(path: &Path, max: usize) -> Result<Vec<u8>, String> {
    // Checked before opening: a pipe or a device would block or never end.
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err(crate::i18n::t().chat.media_not_a_file.into());
    }
    if meta.len() > max as u64 {
        return Err((crate::i18n::t().chat.media_too_large)(max / (1024 * 1024)));
    }
    read_capped(std::fs::File::open(path).map_err(|e| e.to_string())?, max)
}

/// The body of a web address and whether it is an SVG.
fn fetch(url: &str, max: usize, timeout: Duration) -> Result<(Vec<u8>, bool), String> {
    if !is_web_url(url) {
        return Err(crate::i18n::t().chat.media_http_only.into());
    }
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    let agent = AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .max_redirects(MAX_REDIRECTS)
            .user_agent(USER_AGENT)
            .build()
            .into()
    });
    let mut response = agent
        .get(url)
        .config()
        .timeout_global(Some(timeout))
        .build()
        .call()
        .map_err(|e| e.to_string())?;
    let typed_svg = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("svg"));
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let named_svg = path.to_ascii_lowercase().ends_with(".svg");
    let bytes = read_capped(response.body_mut().as_reader(), max)?;
    Ok((bytes, typed_svg || named_svg))
}

/// Originals of window backgrounds are photos larger than what chat shows.
const PICTURE_BYTES: usize = 30 * 1024 * 1024;
const PICTURE_TIMEOUT: Duration = Duration::from_secs(30);

/// `fetch` with the limits of a window background. Blocking.
pub(crate) fn fetch_picture(url: &str) -> Result<(Vec<u8>, bool), String> {
    fetch(url, PICTURE_BYTES, PICTURE_TIMEOUT)
}

/// Fetches a chat image with chat's own size and timeout limits. Blocking.
pub(crate) fn fetch_chat_image(url: &str) -> Result<(Vec<u8>, bool), String> {
    fetch(url, MAX_BYTES, HTTP_TIMEOUT)
}

/// Reads a chat image file with chat's own size limit. Blocking.
pub(crate) fn read_chat_image(path: &Path) -> Result<Vec<u8>, String> {
    read_file(path, MAX_BYTES)
}

/// Decodes chat raster or SVG bytes to pixels at most `max_side` long, without a background.
/// Blocking.
pub(crate) fn decode_chat_image(
    bytes: &[u8],
    svg: bool,
    max_side: u32,
) -> Result<egui::ColorImage, String> {
    decode_picture(bytes, svg, max_side)
}

/// The bytes of a window background's file. Blocking.
pub(crate) fn read_picture(path: &Path) -> Result<Vec<u8>, String> {
    read_file(path, PICTURE_BYTES)
}

/// A window background's pixels, at most `max_side` wide or tall; an SVG is drawn that wide.
/// A panic in a decoder becomes an error. Blocking.
pub(crate) fn decode_picture(
    bytes: &[u8],
    svg: bool,
    max_side: u32,
) -> Result<egui::ColorImage, String> {
    let limits = Limits {
        max_side,
        pixels_per_point: 1.0,
    };
    catch_unwind(AssertUnwindSafe(|| {
        if svg {
            decode_svg(bytes, max_side, limits)
        } else {
            decode_raster(bytes, max_side, max_side)
        }
    }))
    .unwrap_or_else(|_| Err(crate::i18n::t().chat.media_decoder_crashed.into()))
    .map(|decoded| decoded.image)
}

/// System fonts plus the bundled one. Built on first use, on a worker thread: scanning the
/// fonts is slow.
fn svg_options() -> &'static usvg::Options<'static> {
    static OPTIONS: OnceLock<usvg::Options<'static>> = OnceLock::new();
    OPTIONS.get_or_init(|| {
        let mut options = usvg::Options {
            font_family: config::MONO_FONT.to_string(),
            ..usvg::Options::default()
        };
        // An SVG reads nothing outside itself.
        options.image_href_resolver.resolve_string = Box::new(|_, _| None);
        let fonts = options.fontdb_mut();
        fonts.load_system_fonts();
        fonts.load_font_source(usvg::fontdb::Source::Binary(Arc::new(
            config::MONO_FONT_DATA,
        )));
        use usvg::fontdb::{Family, Query};
        let missing = |fonts: &usvg::fontdb::Database, family| {
            fonts
                .query(&Query {
                    families: &[family],
                    ..Query::default()
                })
                .is_none()
        };
        // Text in a generic family this machine lacks would not be drawn at all.
        if missing(fonts, Family::Serif) {
            fonts.set_serif_family(config::MONO_FONT);
        }
        if missing(fonts, Family::SansSerif) {
            fonts.set_sans_serif_family(config::MONO_FONT);
        }
        if missing(fonts, Family::Monospace) {
            fonts.set_monospace_family(config::MONO_FONT);
        }
        options
    })
}

/// For an SVG with no text: no slow font scan.
fn svg_options_without_fonts() -> &'static usvg::Options<'static> {
    static OPTIONS: OnceLock<usvg::Options<'static>> = OnceLock::new();
    OPTIONS.get_or_init(|| {
        let mut options = usvg::Options::default();
        // An SVG reads nothing outside itself.
        options.image_href_resolver.resolve_string = Box::new(|_, _| None);
        options
    })
}

/// Rasterizes at `width` pixels, narrower when that would be taller than the window can hold.
fn decode_svg(bytes: &[u8], width: u32, limits: Limits) -> Result<Decoded, String> {
    let hint = SizeHint::Size {
        width,
        height: limits.max_side,
        maintain_aspect_ratio: true,
    };
    // Compressed or not UTF-8, the text would not be seen here, so those get the fonts too.
    let has_text = std::str::from_utf8(bytes).map_or(true, |svg| svg.contains("text"));
    let options = if has_text {
        svg_options()
    } else {
        svg_options_without_fonts()
    };
    let image = egui_extras::image::load_svg_bytes_with_size(bytes, hint, options)?;
    let size = Vec2::new(image.width() as f32, image.height() as f32) / limits.pixels_per_point;
    Ok(Decoded {
        image,
        size,
        vector: true,
        gif: None,
    })
}

fn math_font() -> Result<&'static latex_rust::MathFont, String> {
    static FONT: OnceLock<Result<latex_rust::MathFont, String>> = OnceLock::new();
    FONT.get_or_init(|| latex_rust::MathFont::stix_two_math().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(Clone::clone)
}

/// Renders display LaTeX math into transparent HiDPI pixels in `color`, at natural typographic size.
fn decode_math(tex: &str, color: [u8; 3], limits: Limits) -> Result<Decoded, String> {
    let font = math_font()?;
    let mut opt = latex_rust::SvgOptions::new();
    opt.font_size_pt = latex_rust::Dim::from_i64(16);
    opt.color = latex_rust::Color::rgb(color[0], color[1], color[2]);
    opt.display = true;
    let svg = latex_rust::latex_to_svg(tex, font, &opt).map_err(|e| e.to_string())?;
    // Glyphs are pure `<path>` outlines; default usvg options need no system font scan.
    let opts = usvg::Options::default();
    let hint = SizeHint::Scale(limits.pixels_per_point.into());
    let mut image = egui_extras::image::load_svg_bytes_with_size(svg.as_bytes(), hint, &opts)?;
    if image.width().max(image.height()) > limits.max_side as usize {
        let capped = SizeHint::Size {
            width: limits.max_side,
            height: limits.max_side,
            maintain_aspect_ratio: true,
        };
        image = egui_extras::image::load_svg_bytes_with_size(svg.as_bytes(), capped, &opts)?;
    }
    let size = Vec2::new(image.width() as f32, image.height() as f32) / limits.pixels_per_point;
    Ok(Decoded {
        image,
        size,
        vector: false,
        gif: None,
    })
}

fn decode_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_SIDE);
    limits.max_image_height = Some(MAX_DECODE_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    limits
}

/// The pixels of `image`, shrunk to fit `max_w` x `max_h` when larger.
fn shrunk(mut image: DynamicImage, max_w: u32, max_h: u32) -> egui::ColorImage {
    if image.width() > max_w || image.height() > max_h {
        image = image.resize(max_w, max_h, image::imageops::FilterType::Triangle);
    }
    let rgba = image.into_rgba8();
    let pixels = [rgba.width() as usize, rgba.height() as usize];
    egui::ColorImage::from_rgba_unmultiplied(pixels, rgba.as_raw())
}

/// A raster image, shrunk to fit `max_w` x `max_h` when larger; `Decoded::size` stays the
/// image's own size. Of an animated one, its first frame.
fn decode_raster(bytes: &[u8], max_w: u32, max_h: u32) -> Result<Decoded, String> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    reader.limits(decode_limits());
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    if decoder.total_bytes() > MAX_DECODE_BYTES {
        return Err(crate::i18n::t().chat.media_too_many_pixels.into());
    }
    let orientation = decoder.orientation().map_err(|e| e.to_string())?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    image.apply_orientation(orientation);
    let size = Vec2::new(image.width() as f32, image.height() as f32);
    Ok(Decoded {
        image: shrunk(image, max_w, max_h),
        size,
        vector: false,
        gif: None,
    })
}

/// A GIF on its frame `frame`, ready to play on from there; on its first one if it is shorter.
fn decode_gif(file: Arc<[u8]>, frame: usize, max_w: u32, max_h: u32) -> Result<Decoded, String> {
    let mut decoded = decode_raster(&file, max_w, max_h)?;
    let mut gif = Gif::new(file, (max_w, max_h));
    if frame > 0 {
        if let Some(image) = gif.open_on(frame) {
            decoded.image = image;
        }
    }
    decoded.gif = Some(gif);
    Ok(decoded)
}

struct Entry {
    state: MediaState,
    gif: Option<Gif>,
    mtime: Option<SystemTime>,
    limits: Limits,
    /// The last pass that drew it.
    used: u64,
}

impl Entry {
    /// The memory it holds: the pixels and their texture; of a GIF also its file and, only while
    /// it plays, the frames ahead and the full-size canvas they are drawn on.
    fn bytes(&self) -> usize {
        let MediaState::Ready { image, size, .. } = &self.state else {
            return 0;
        };
        let frame = image.pixels().len() * 4;
        let gif = self.gif.as_ref().map_or(0, |gif| {
            let canvas = (size.x * size.y) as usize * 4;
            let ahead = animation::FRAMES_AHEAD * frame + canvas;
            gif.file().len() + if gif.playing() { ahead } else { 0 }
        });
        2 * frame + gif
    }

    /// Moves a GIF on to the frame due at `now` and asks to be drawn again at the next one.
    fn play(&mut self, ctx: &egui::Context, now: Instant) {
        let (Some(gif), MediaState::Ready { image, texture, .. }) =
            (&mut self.gif, &mut self.state)
        else {
            return;
        };
        let Some((frame, wait)) = gif.advance(ctx, now) else {
            return;
        };
        if let Some(frame) = frame {
            *image = Arc::new(frame);
            texture.set(Arc::clone(image), egui::TextureOptions::LINEAR);
        }
        ctx.request_repaint_after(wait);
    }
}

/// The media shown in the lightbox.
#[derive(Clone)]
pub struct Zoom {
    pub key: MediaKey,
    pub title: String,
    /// Of an `svg` block, to draw it larger.
    pub source: Option<Arc<str>>,
    /// The chat window that opened the lightbox.
    pub owner: ShaderOwner,
}

/// A picture the user asked to save, taken from where chat got it.
pub struct SaveImage {
    title: String,
    from: SaveFrom,
}

enum SaveFrom {
    Svg(Arc<str>),
    File(PathBuf),
    Url(String),
    /// A picture only Xade Code has, such as a canvas snapshot.
    Pixels(Arc<egui::ColorImage>),
}

impl SaveImage {
    /// The name to suggest and the file's bytes: the original, never the scaled preview.
    /// Blocking.
    pub fn read(self) -> Result<(String, Vec<u8>), String> {
        let (name, bytes, svg) = match self.from {
            // An `svg` block has no name of its own.
            SaveFrom::Svg(text) => ("image".into(), text.as_bytes().to_vec(), true),
            SaveFrom::File(path) => {
                let bytes = read_chat_image(&path)?;
                let name = path
                    .file_name()
                    .map_or(self.title, |n| n.to_string_lossy().into_owned());
                // Its own name, extension included.
                return Ok((name, bytes));
            }
            SaveFrom::Url(url) => {
                let (bytes, svg) = fetch_chat_image(&url)?;
                (url_name(&url).unwrap_or(self.title), bytes, svg)
            }
            SaveFrom::Pixels(image) => (self.title, encode_png(&image)?, false),
        };
        let ext = if svg {
            "svg"
        } else {
            image::guess_format(&bytes)
                .ok()
                .and_then(|format| format.extensions_str().first().copied())
                .unwrap_or("png")
        };
        Ok((image_name(&name, ext), bytes))
    }
}

/// The last part of a web address's path.
fn url_name(url: &str) -> Option<String> {
    let path = url.split(['?', '#']).next()?;
    let (_, rest) = path.split_once("://")?;
    let (_, name) = rest.rsplit_once('/')?;
    (!name.is_empty()).then(|| name.to_string())
}

/// `title` as a file name every system takes, ending in `ext`.
fn image_name(title: &str, ext: &str) -> String {
    const MAX_CHARS: usize = 80;
    let stem = match title.rsplit_once('.') {
        Some((stem, old))
            if old.eq_ignore_ascii_case(ext)
                || image::ImageFormat::from_extension(old).is_some() =>
        {
            stem
        }
        _ => title,
    };
    let clean: String = stem
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '-'
            } else {
                c
            }
        })
        .take(MAX_CHARS)
        .collect();
    let clean = clean.trim_matches([' ', '.', '-']);
    let stem = if clean.is_empty() { "image" } else { clean };
    format!("{stem}.{ext}")
}

fn encode_png(image: &egui::ColorImage) -> Result<Vec<u8>, String> {
    let [w, h] = image.resolution();
    let pixels: Vec<u8> = image
        .pixels()
        .iter()
        .flat_map(|p| p.to_srgba_unmultiplied())
        .collect();
    let mut out = Cursor::new(Vec::new());
    image::write_buffer_with_format(
        &mut out,
        &pixels,
        w as u32,
        h as u32,
        image::ExtendedColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

#[derive(Default)]
struct Inner {
    entries: HashMap<Slot, Entry>,
    jobs: Vec<Job>,
    zoom: Option<Zoom>,
    /// The 1:1 size (and whether vector) of each picture once loaded, kept after its texture is
    /// evicted, so a reload takes the same room and the chat does not jump.
    known: HashMap<MediaKey, (Vec2, bool)>,
}

impl Inner {
    /// The inline entry of `key`, when it is a GIF.
    fn inline_gif(&self, key: &MediaKey) -> Option<(&Entry, &Gif)> {
        let entry = self.entries.get(&Slot::new(key, false))?;
        Some((entry, entry.gif.as_ref()?))
    }
}

/// Remembered picture sizes; a few floats each.
const MAX_KNOWN_SIZES: usize = 1024;

/// Shared by every chat window; views only read it and ask, so no frame waits.
#[derive(Default)]
pub struct MediaCache {
    /// The pages chat opens in the browser, shared the same way.
    pub canvases: Canvases,
    /// Shader cards and their one live sandbox worker.
    pub shaders: crate::chat::shader::ShaderHost,
    /// Point & Fix picks on pictures.
    pub points: crate::chat::point::PointHost,
    /// Preview windows asked for during the frame, drained by `App`.
    previews: RefCell<Vec<crate::windows::preview::PreviewContent>>,
    /// Pictures asked to be saved during the frame, drained by `App`.
    saves: RefCell<Vec<SaveImage>>,
    inner: RefCell<Inner>,
}

impl MediaCache {
    /// Ready canvas snapshot pixels, read off the UI thread only when already cached.
    pub(crate) fn snapshot_pixels(&self) -> crate::chat::canvas::SnapshotPixels {
        self.canvases.snapshot_pixels()
    }

    /// Asks `App` to open (or focus) the preview window for `content`. A GIF that has stopped
    /// plays again there.
    pub fn open_preview(&self, content: crate::windows::preview::PreviewContent) {
        if let crate::windows::preview::PreviewContent::Picture { current, .. } = &content {
            self.replay(current, false);
        }
        self.previews.borrow_mut().push(content);
    }

    /// Takes the preview requests made since the last call.
    pub fn take_preview_requests(&self) -> Vec<crate::windows::preview::PreviewContent> {
        std::mem::take(&mut *self.previews.borrow_mut())
    }

    /// Asks `App` to save the picture of `key`; `source` is the text of an `svg` block.
    pub fn save(&self, key: &MediaKey, title: &str, source: Option<&str>) {
        let from = match (key, source) {
            (MediaKey::Svg(_), Some(text)) => SaveFrom::Svg(text.into()),
            (MediaKey::File(path), _) => SaveFrom::File(path.clone()),
            (MediaKey::Url(url), _) => SaveFrom::Url(url.clone()),
            _ => match self.state(key, false) {
                Some(MediaState::Ready { image, .. }) => SaveFrom::Pixels(image),
                _ => return,
            },
        };
        self.saves.borrow_mut().push(SaveImage {
            title: title.to_string(),
            from,
        });
    }

    /// Takes the saves asked for since the last call.
    pub fn take_saves(&self) -> Vec<SaveImage> {
        std::mem::take(&mut *self.saves.borrow_mut())
    }

    /// The entry of `key`, `None` until requested (or once evicted).
    pub fn state(&self, key: &MediaKey, zoomed: bool) -> Option<MediaState> {
        if let MediaKey::Snapshot(key) = key {
            return self.canvases.snapshot_state(key);
        }
        self.inner
            .borrow()
            .entries
            .get(&Slot::new(key, zoomed))
            .map(|e| e.state.clone())
    }

    /// Marks `key` as on screen, loading it when it is not there yet. `source` is the text of
    /// an `svg` block; files and addresses need none.
    pub fn show(&self, ctx: &egui::Context, key: &MediaKey, zoomed: bool, source: Option<&str>) {
        if let MediaKey::Snapshot(key) = key {
            self.canvases.touch_snapshot(key, ctx.cumulative_pass_nr());
            return;
        }
        let pass = ctx.cumulative_pass_nr();
        let slot = Slot::new(key, zoomed);
        let mut inner = self.inner.borrow_mut();
        if let Some(entry) = inner.entries.get_mut(&slot) {
            entry.used = pass;
            return;
        }
        let limits = Limits {
            max_side: ctx.input(|i| i.max_texture_side).min(MAX_TEXTURE_CAP) as u32,
            pixels_per_point: ctx.pixels_per_point(),
        };
        if let MediaKey::Outside(_) = key {
            let reason = crate::i18n::t().chat.media_outside_workspace;
            let entry = Entry {
                state: MediaState::Failed(reason.into()),
                gif: None,
                mtime: None,
                limits,
                used: pass,
            };
            inner.entries.insert(slot, entry);
            return;
        }
        let from = match (key, source) {
            (MediaKey::Svg(_), Some(text)) => Source::Svg(text.into()),
            (MediaKey::Svg(_), None) => return,
            (MediaKey::Math { color, .. }, Some(tex)) => Source::Math {
                tex: tex.into(),
                color: *color,
            },
            (MediaKey::Math { .. }, None) => return,
            (MediaKey::File(path), _) => Source::File(path.clone()),
            (MediaKey::Url(url), _) => Source::Url(url.clone()),
            (MediaKey::Outside(_) | MediaKey::Snapshot(_), _) => return,
        };
        let from = match inner.inline_gif(key) {
            Some((entry, gif)) if zoomed => Source::Gif {
                file: gif.file(),
                frame: gif.frame(),
                mtime: entry.mtime,
            },
            _ => from,
        };
        inner.entries.insert(
            slot.clone(),
            Entry {
                state: MediaState::Loading,
                gif: None,
                mtime: None,
                limits,
                used: pass,
            },
        );
        inner.jobs.push(Job {
            slot,
            source: from,
            limits,
            unless: None,
        });
    }

    /// Keeps `key` moving when it is a GIF, until it has played once. Only for a picture that can
    /// be seen: each frame draws the app again.
    pub fn play(&self, ctx: &egui::Context, key: &MediaKey, zoomed: bool) {
        let mut inner = self.inner.borrow_mut();
        // Held still while a spot of it is being picked, or while the large copy that goes on
        // from the frame shown inline loads.
        let large = inner.entries.get(&Slot::new(key, true));
        let enlarging = !zoomed && large.is_some_and(|e| matches!(e.state, MediaState::Loading));
        if enlarging || self.picking(key) {
            return;
        }
        if let Some(entry) = inner.entries.get_mut(&Slot::new(key, zoomed)) {
            entry.play(ctx, Instant::now());
        }
    }

    fn picking(&self, key: &MediaKey) -> bool {
        let point = crate::chat::rich::message::lightbox_point_id(key);
        self.points.is_active(point)
    }

    /// Whether `key` is a GIF that has stopped, so a click on it plays it again.
    pub fn can_replay(&self, key: &MediaKey, zoomed: bool) -> bool {
        let inner = self.inner.borrow();
        let entry = inner.entries.get(&Slot::new(key, zoomed));
        let stopped = entry
            .and_then(|e| e.gif.as_ref())
            .is_some_and(Gif::can_replay);
        stopped && !self.picking(key)
    }

    /// Plays `key` once more when it is a GIF that has stopped.
    pub fn replay(&self, key: &MediaKey, zoomed: bool) {
        let mut inner = self.inner.borrow_mut();
        let entry = inner.entries.get_mut(&Slot::new(key, zoomed));
        if let Some(gif) = entry.and_then(|e| e.gif.as_mut()) {
            gif.replay();
        }
    }

    /// Forgets a failed load, so the next frame asks again.
    pub fn retry(&self, key: &MediaKey) {
        if let MediaKey::Snapshot(key) = key {
            self.canvases.retry_snapshot(key);
            return;
        }
        self.inner
            .borrow_mut()
            .entries
            .retain(|slot, e| slot.key != *key || !matches!(e.state, MediaState::Failed(_)));
    }

    /// Asks to read again every file that changed since it was loaded. The old picture stays
    /// until the new one is ready.
    pub fn refresh_files(&self) {
        let mut inner = self.inner.borrow_mut();
        let Inner { entries, jobs, .. } = &mut *inner;
        for (slot, entry) in entries.iter() {
            let MediaKey::File(path) = &slot.key else {
                continue;
            };
            if matches!(entry.state, MediaState::Loading) {
                continue;
            }
            jobs.push(Job {
                slot: slot.clone(),
                source: Source::File(path.clone()),
                limits: entry.limits,
                unless: Some(entry.mtime),
            });
        }
    }

    /// The loads asked for since the last call.
    pub fn take_jobs(&self) -> Vec<Job> {
        std::mem::take(&mut self.inner.borrow_mut().jobs)
    }

    /// Uploads a finished job and evicts what was drawn longest ago beyond the caps.
    pub fn on_loaded(&self, ctx: &egui::Context, loaded: Loaded) {
        let Loaded {
            slot,
            result,
            mtime,
        } = loaded;
        let (state, gif) = match result {
            Ok(Decoded {
                image,
                size,
                vector,
                gif,
            }) => {
                let image = Arc::new(image);
                let texture =
                    ctx.load_texture("media", Arc::clone(&image), egui::TextureOptions::LINEAR);
                let state = MediaState::Ready {
                    image,
                    texture,
                    size,
                    vector,
                };
                (state, gif)
            }
            Err(e) => (MediaState::Failed(e.into()), None),
        };
        let mut inner = self.inner.borrow_mut();
        // Evicted or retried while it loaded: nothing waits for it.
        let Some(entry) = inner.entries.get_mut(&slot) else {
            return;
        };
        // A refresh that failed (a half-written or deleted file) keeps the picture and old mtime.
        if matches!(state, MediaState::Failed(_)) && matches!(entry.state, MediaState::Ready { .. })
        {
            return;
        }
        if let MediaState::Ready { size, vector, .. } = &state {
            if inner.known.len() >= MAX_KNOWN_SIZES {
                inner.known.clear();
            }
            inner.known.insert(slot.key.clone(), (*size, *vector));
        }
        let Some(entry) = inner.entries.get_mut(&slot) else {
            return;
        };
        entry.mtime = mtime;
        entry.state = state;
        entry.gif = gif;
        evict(&mut inner, &slot);
    }

    /// The 1:1 size of `key` and whether it is vector, once it has loaded.
    pub fn known_size(&self, key: &MediaKey) -> Option<(Vec2, bool)> {
        self.inner.borrow().known.get(key).copied()
    }

    /// Opens the large view. A GIF that has stopped plays again there.
    pub fn zoom(&self, zoom: Zoom) {
        self.replay(&zoom.key, false);
        self.set_zoom(Some(zoom));
    }

    /// Opens the large view to pick a spot of the picture, as it is shown now.
    pub fn zoom_to_point(&self, zoom: Zoom) {
        let point = crate::chat::rich::message::lightbox_point_id(&zoom.key);
        self.set_zoom(Some(zoom));
        self.points.toggle(point);
    }

    fn set_zoom(&self, zoom: Option<Zoom>) {
        self.points.cancel();
        let mut inner = self.inner.borrow_mut();
        if let Some(last) = std::mem::replace(&mut inner.zoom, zoom) {
            // The large copy of a GIF is not kept: the next one opens on the frame shown by then.
            if inner.inline_gif(&last.key).is_some() {
                inner.entries.remove(&Slot::new(&last.key, true));
            }
        }
    }

    pub fn zoomed(&self) -> Option<Zoom> {
        self.inner.borrow().zoom.clone()
    }

    pub fn close_zoom(&self) {
        self.set_zoom(None);
    }
}

/// Drops the entries drawn longest ago while over a cap; never `keep`, the one in the lightbox,
/// or one still loading.
fn evict(inner: &mut Inner, keep: &Slot) {
    let Inner { entries, zoom, .. } = inner;
    let zoomed = zoom.as_ref().map(|z| &z.key);
    let mut bytes: usize = entries.values().map(Entry::bytes).sum();
    while entries.len() > MAX_CACHE_ENTRIES || bytes > MAX_CACHE_BYTES {
        let oldest = entries
            .iter()
            .filter(|(slot, e)| {
                *slot != keep
                    && Some(&slot.key) != zoomed
                    && !matches!(e.state, MediaState::Loading)
            })
            .min_by_key(|(_, e)| e.used)
            .map(|(slot, _)| slot.clone());
        let Some(oldest) = oldest else {
            return;
        };
        if let Some(entry) = entries.remove(&oldest) {
            bytes -= entry.bytes();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    pub(crate) use super::animation::tests::{gif, BLUE, RED};

    const LIMITS: Limits = Limits {
        max_side: 2048,
        pixels_per_point: 1.0,
    };

    pub(crate) fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(width, height, image::Rgba([20, 140, 220, 255]))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    fn temp_file(name: &str, bytes: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("xade-media-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn load_path(path: &Path) -> Result<Decoded, String> {
        let slot = Slot {
            key: MediaKey::File(path.into()),
            zoomed: false,
        };
        load(&Source::File(path.into()), &slot, LIMITS)
    }

    #[test]
    fn a_saved_picture_gets_a_name_every_system_takes() {
        assert_eq!(image_name("Q3: sales/costs", "svg"), "Q3- sales-costs.svg");
        assert_eq!(image_name("photo.jpeg", "jpg"), "photo.jpg");
        assert_eq!(image_name("v1.2 plan", "png"), "v1.2 plan.png");
        assert_eq!(image_name("../..", "png"), "image.png");
        assert_eq!(image_name(&"x".repeat(300), "png").len(), 84);
        let name = |url| url_name(url);
        assert_eq!(name("https://x.y/a/cat.png?w=2#t").unwrap(), "cat.png");
        assert_eq!(name("https://x.y/a/"), None);
        assert_eq!(name("https://x.y"), None);

        // One only Xade Code has is written as a PNG with the same pixels.
        let pixels = egui::ColorImage::filled([3, 2], egui::Color32::from_rgb(10, 20, 30));
        let save = SaveImage {
            title: "Demo".into(),
            from: SaveFrom::Pixels(Arc::new(pixels)),
        };
        let (name, bytes) = save.read().unwrap();
        assert_eq!(name, "Demo.png");
        let back = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert_eq!(back.dimensions(), (3, 2));
        assert_eq!(back.get_pixel(2, 1).0, [10, 20, 30, 255]);
    }

    #[test]
    fn destinations_become_files_or_addresses() {
        let cwd = Path::new("/w");
        let key = |dest| MediaKey::image(dest, cwd);
        assert_eq!(key("a/b.png"), MediaKey::File("/w/a/b.png".into()));
        assert_eq!(key("/w/abs.png"), MediaKey::File("/w/abs.png".into()));
        assert_eq!(
            key("file:///w/abs.png"),
            MediaKey::File("/w/abs.png".into())
        );
        assert_eq!(key("/abs.png"), MediaKey::Outside("/abs.png".into()));
        assert_eq!(
            key("HTTPS://x.y/a.png"),
            MediaKey::Url("HTTPS://x.y/a.png".into())
        );
        assert!(matches!(key("data:image/png;base64,x"), MediaKey::Url(_)));
        assert!(matches!(key("C:\\a.png"), MediaKey::File(_)));
        let home = dirs::home_dir().unwrap();
        let outside = home.join("Downloads/a.png");
        assert_eq!(key("~/Downloads/a.png"), MediaKey::Outside(outside.clone()));
        let in_workspace = MediaKey::image("a.png", &home.join("Downloads"));
        assert_eq!(in_workspace, MediaKey::File(outside));
        assert!(is_web_url("HTTPS://x.y") && !is_web_url("data:x") && !is_web_url("ftp://x"));
        assert!(fetch("ftp://x.y/a.png", MAX_BYTES, HTTP_TIMEOUT)
            .unwrap_err()
            .contains("http"));
    }

    #[test]
    fn an_svg_with_text_draws_pixels_at_the_inline_width() {
        for family in ["", " font-family=\"NoSuchFont, sans-serif\""] {
            let svg = format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 100 50\">\
                 <text x=\"5\" y=\"35\" font-size=\"30\"{family}>Hi</text></svg>"
            );
            let out = decode_svg(svg.as_bytes(), LIMITS.svg_width(false), LIMITS).unwrap();
            assert_eq!(out.image.resolution(), [560, 280]);
            assert!(out.vector);
            assert!(out.image.pixels().iter().any(|p| p.a() > 0), "{family}");
        }
    }

    #[test]
    fn a_tall_svg_is_bounded_before_it_is_drawn() {
        let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 1000\"/>";
        let out = decode_svg(svg, 560, LIMITS).unwrap();
        assert_eq!(out.image.resolution(), [20, 2048]);
        assert!(decode_svg(b"<svg", 560, LIMITS).is_err());
    }

    #[test]
    fn local_images_are_decoded_and_downscaled_to_the_window_limit() {
        let path = temp_file("a.png", &png(40, 20));
        let out = load_path(&path).unwrap();
        assert_eq!((out.image.resolution(), out.vector), ([40, 20], false));
        let small = decode_raster(&png(400, 100), 200, 200).unwrap();
        assert_eq!(small.image.resolution(), [200, 50]);
        assert_eq!(small.size, Vec2::new(400.0, 100.0), "keeps its own size");
        assert!(decode_raster(b"not an image", 200, 200).is_err());
    }

    #[test]
    fn an_inline_preview_is_cut_to_its_frame_and_the_lightbox_keeps_more() {
        let path = temp_file("wide.png", &png(3000, 1500));
        let load_with = |zoomed, limits| {
            let slot = Slot {
                key: MediaKey::File(path.clone()),
                zoomed,
            };
            load(&Source::File(path.clone()), &slot, limits).unwrap()
        };
        let own = Vec2::new(3000.0, 1500.0);

        let inline = load_with(false, LIMITS);
        assert_eq!(
            inline.image.resolution(),
            [560, 280],
            "the frame, in pixels"
        );
        assert_eq!(inline.size, own);
        let zoomed = load_with(true, LIMITS);
        assert_eq!(
            zoomed.image.resolution(),
            [2048, 1024],
            "up to the GPU's side"
        );
        assert_eq!(zoomed.size, own);

        // A sharp screen needs twice the pixels inline.
        let retina = Limits {
            pixels_per_point: 2.0,
            ..LIMITS
        };
        assert_eq!(load_with(false, retina).image.resolution(), [1120, 560]);
        // A small image is never enlarged.
        let tiny = temp_file("tiny.png", &png(40, 20));
        let slot = Slot {
            key: MediaKey::File(tiny.clone()),
            zoomed: false,
        };
        let out = load(&Source::File(tiny), &slot, LIMITS).unwrap();
        assert_eq!(out.image.resolution(), [40, 20]);
    }

    #[test]
    fn missing_huge_and_odd_files_are_errors() {
        let path = temp_file("a.png", &png(1, 1));
        let dir = path.parent().unwrap();
        assert!(load_path(&dir.join("none.png")).is_err());
        assert_eq!(load_path(dir).unwrap_err(), "not a file");
        let big = temp_file("big.png", &vec![0; MAX_BYTES + 1]);
        assert_eq!(load_path(&big).unwrap_err(), "larger than 10 MB");
    }

    /// Answers one request with `body`; returns the address and the request it got.
    fn serve(content_type: &str, body: Vec<u8>) -> (String, std::thread::JoinHandle<String>) {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/pic", listener.local_addr().unwrap());
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n",
            body.len()
        );
        let thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 2048];
            let n = stream.read(&mut request).unwrap();
            // The client may hang up before the whole body, as it does beyond the cap.
            let _ = stream
                .write_all(head.as_bytes())
                .and_then(|()| stream.write_all(&body));
            String::from_utf8_lossy(&request[..n]).to_lowercase()
        });
        (url, thread)
    }

    #[test]
    fn web_images_are_fetched_capped_and_typed() {
        let (url, server) = serve("image/png", png(3, 2));
        let (bytes, svg) = fetch(&url, MAX_BYTES, HTTP_TIMEOUT).unwrap();
        assert_eq!((bytes, svg), (png(3, 2), false));
        assert!(server.join().unwrap().contains("user-agent: xade\r\n"));
        let (url, _server) = serve("image/svg+xml", b"<svg/>".to_vec());
        assert!(fetch(&url, MAX_BYTES, HTTP_TIMEOUT).unwrap().1);
        let (url, _server) = serve("image/png", vec![0; MAX_BYTES + 1]);
        assert_eq!(
            fetch(&url, MAX_BYTES, HTTP_TIMEOUT).unwrap_err(),
            "larger than 10 MB"
        );
    }

    fn run_jobs(cache: &MediaCache, ctx: &egui::Context) -> usize {
        let done: Vec<Loaded> = cache.take_jobs().into_iter().filter_map(Job::run).collect();
        let n = done.len();
        for loaded in done {
            cache.on_loaded(ctx, loaded);
        }
        n
    }

    #[test]
    fn a_key_is_loaded_once_and_a_failure_again_only_on_retry() {
        let ctx = egui::Context::default();
        let cache = MediaCache::default();
        let key = MediaKey::File("/no/such.png".into());
        cache.show(&ctx, &key, false, None);
        cache.show(&ctx, &key, false, None);
        assert!(matches!(
            cache.state(&key, false),
            Some(MediaState::Loading)
        ));
        assert_eq!(run_jobs(&cache, &ctx), 1);
        cache.show(&ctx, &key, false, None);
        assert!(matches!(
            cache.state(&key, false),
            Some(MediaState::Failed(_))
        ));
        assert_eq!(run_jobs(&cache, &ctx), 0);
        cache.retry(&key);
        assert!(cache.state(&key, false).is_none());
        cache.show(&ctx, &key, false, None);
        assert_eq!(run_jobs(&cache, &ctx), 1);
    }

    #[test]
    fn a_refresh_reloads_only_changed_files_and_keeps_the_picture_when_it_fails() {
        let ctx = egui::Context::default();
        let cache = MediaCache::default();
        let path = temp_file("chart.png", &png(4, 4));
        let key = MediaKey::File(path.clone());
        let width = |cache: &MediaCache| match cache.state(&key, false) {
            Some(MediaState::Ready { size, .. }) => size.x,
            _ => 0.0,
        };
        cache.show(&ctx, &key, false, None);
        run_jobs(&cache, &ctx);
        cache.refresh_files();
        assert_eq!(run_jobs(&cache, &ctx), 0, "unchanged");

        let later = SystemTime::now() + Duration::from_secs(5);
        let rewrite = |bytes: &[u8], at| {
            std::fs::write(&path, bytes).unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(at).unwrap();
        };
        rewrite(&png(8, 8), later);
        cache.refresh_files();
        assert_eq!(width(&cache), 4.0, "the old picture stays meanwhile");
        assert_eq!(run_jobs(&cache, &ctx), 1);
        assert_eq!(width(&cache), 8.0);

        rewrite(b"half", later + Duration::from_secs(5));
        cache.refresh_files();
        assert_eq!(run_jobs(&cache, &ctx), 1);
        assert_eq!(width(&cache), 8.0);
    }

    /// Runs `draw` until the GIF of `key` stops; the colors it showed, the one it had included.
    pub(crate) fn play_out<S>(
        state: &mut S,
        media: impl Fn(&S) -> &MediaCache,
        key: &MediaKey,
        zoomed: bool,
        mut draw: impl FnMut(&mut S),
    ) -> Vec<egui::Color32> {
        let give_up = Instant::now() + Duration::from_secs(10);
        let mut colors = Vec::new();
        loop {
            let Some(MediaState::Ready { image, .. }) = media(state).state(key, zoomed) else {
                panic!("not loaded");
            };
            if colors.last() != Some(&image.pixels()[0]) {
                colors.push(image.pixels()[0]);
            }
            if media(state).can_replay(key, zoomed) {
                return colors;
            }
            assert!(Instant::now() < give_up, "it still plays: {colors:?}");
            std::thread::sleep(Duration::from_millis(1));
            draw(state);
        }
    }

    #[test]
    fn a_gif_plays_once_while_it_is_seen_and_stands_still_while_a_spot_is_picked() {
        let ctx = egui::Context::default();
        let mut cache = MediaCache::default();
        let file = gif([40, 20], &[(RED, 20), (BLUE, 20), (RED, 20), (BLUE, 20)]);
        let key = MediaKey::File(temp_file("moving.gif", &file));
        let color = |cache: &MediaCache| match cache.state(&key, false) {
            Some(MediaState::Ready { image, .. }) => image.pixels()[0],
            _ => egui::Color32::TRANSPARENT,
        };
        let play = |cache: &mut MediaCache| {
            play_out(cache, |c| c, &key, false, |c| c.play(&ctx, &key, false))
        };
        let held = |cache: &MediaCache| -> usize {
            cache
                .inner
                .borrow()
                .entries
                .values()
                .map(Entry::bytes)
                .sum()
        };
        cache.show(&ctx, &key, false, None);
        run_jobs(&cache, &ctx);
        assert_eq!(color(&cache), RED, "the first frame shows at once");
        std::thread::sleep(Duration::from_millis(50));
        cache.show(&ctx, &key, false, None);
        assert_eq!(color(&cache), RED, "nobody sees it");

        let point = crate::chat::rich::message::lightbox_point_id(&key);
        cache.points.toggle(point);
        for _ in 0..10 {
            cache.play(&ctx, &key, false);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(color(&cache), RED, "picking");
        cache.points.cancel();

        // Its pixels and their texture, two frames ahead and the canvas they are drawn on.
        cache.play(&ctx, &key, false);
        let frame = 40 * 20 * 4;
        assert_eq!(held(&cache), 5 * frame + file.len());
        assert_eq!(play(&mut cache), [RED, BLUE, RED, BLUE]);
        assert_eq!(held(&cache), 2 * frame + file.len(), "as a still picture");

        cache.points.toggle(point);
        assert!(!cache.can_replay(&key, false), "picking");
        cache.points.cancel();
        cache.replay(&key, false);
        assert!(play(&mut cache).ends_with(&[RED, BLUE, RED, BLUE]));
    }

    fn zoom(key: &MediaKey) -> Zoom {
        Zoom {
            key: key.clone(),
            title: String::new(),
            source: None,
            owner: ShaderOwner::None,
        }
    }

    #[test]
    fn a_gif_goes_on_in_its_large_copy_from_the_frame_it_was_on() {
        let ctx = egui::Context::default();
        let mut cache = MediaCache::default();
        let file = gif([40, 20], &[(RED, 20), (BLUE, 20), (RED, 20)]);
        let key = MediaKey::File(temp_file("moving.gif", &file));
        let color = |cache: &MediaCache, zoomed| match cache.state(&key, zoomed) {
            Some(MediaState::Ready { image, .. }) => image.pixels()[0],
            _ => egui::Color32::TRANSPARENT,
        };
        cache.show(&ctx, &key, false, None);
        run_jobs(&cache, &ctx);
        while color(&cache, false) != BLUE {
            cache.play(&ctx, &key, false);
            std::thread::sleep(Duration::from_millis(1));
        }
        cache.zoom(zoom(&key));
        cache.show(&ctx, &key, true, None);
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(5));
            cache.play(&ctx, &key, false);
        }
        assert_eq!(color(&cache, false), BLUE, "it waits for the large copy");
        assert_eq!(run_jobs(&cache, &ctx), 1);
        let play = |c: &mut MediaCache| c.play(&ctx, &key, true);
        assert_eq!(play_out(&mut cache, |c| c, &key, true, play), [BLUE, RED]);
    }

    #[test]
    fn the_large_copy_is_kept_when_closed_except_of_a_gif() {
        let ctx = egui::Context::default();
        let moving = gif([40, 20], &[(RED, 20), (BLUE, 20)]);
        for (name, file, kept) in [("a.png", png(40, 20), true), ("a.gif", moving, false)] {
            let cache = MediaCache::default();
            let key = MediaKey::File(temp_file(name, &file));
            cache.show(&ctx, &key, false, None);
            run_jobs(&cache, &ctx);
            cache.zoom(zoom(&key));
            cache.show(&ctx, &key, true, None);
            // Closed before it is loaded.
            cache.close_zoom();
            assert_eq!(run_jobs(&cache, &ctx), 1);
            assert_eq!(cache.state(&key, true).is_some(), kept, "{name}");
            assert!(cache.state(&key, false).is_some());
        }
    }

    #[test]
    fn the_oldest_entries_are_evicted_beyond_the_cap() {
        let ctx = egui::Context::default();
        let cache = MediaCache::default();
        let key = |i: usize| MediaKey::File(format!("/no/{i}.png").into());
        for i in 0..MAX_CACHE_ENTRIES + 2 {
            // One pass each, so their ages differ.
            ctx.run_ui(egui::RawInput::default(), |ui| {
                cache.show(ui.ctx(), &key(i), false, None);
            })
            .drop_without_applying_deltas();
            run_jobs(&cache, &ctx);
        }
        assert_eq!(cache.inner.borrow().entries.len(), MAX_CACHE_ENTRIES);
        assert!(cache.state(&key(0), false).is_none());
        assert!(cache.state(&key(1), false).is_none());
        assert!(cache.state(&key(2), false).is_some());
    }

    #[test]
    fn display_math_renders_transparent_pixels_in_the_requested_color() {
        let limits = Limits {
            max_side: 2048,
            pixels_per_point: 1.0,
        };
        let tex = r"\zeta(s) = \sum_{n=1}^{\infty} \frac{1}{n^s} = 1 + \frac{1}{2^s} + \cdots";
        let decoded = decode_math(tex, [214, 218, 225], limits).unwrap();
        assert!(!decoded.vector, "math blends transparently into dark chat");
        assert!(decoded.size.x > 40.0 && decoded.size.y > 10.0);
        let has_ink = decoded.image.pixels().iter().any(|p| p.a() > 0);
        let has_transparent = decoded.image.pixels().iter().any(|p| p.a() == 0);
        assert!(has_ink && has_transparent);
        assert!(decode_math(r"\definitely_not_a_macro_xyz", [255, 255, 255], limits).is_err());
    }
}
