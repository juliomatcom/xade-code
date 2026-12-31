//! Pictures the phone may load, kept behind opaque ids so the phone never sends a path or URL.
//! Reading, fetching, rasterizing and encoding happen off the UI thread.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine;
use image::imageops::FilterType;
use image::{ExtendedColorType, ImageEncoder, RgbaImage};
use tokio::sync::mpsc::UnboundedSender;
use xade_remote::HostMsg;

use crate::chat::canvas::SnapshotPixels;
use crate::chat::media::{self, MediaKey};
use crate::settings::theme;

/// Most image ids the relay keeps for one subscription; older entries drop off first.
pub(crate) const MAX_IMAGES: usize = 512;
/// Long side of the inline preview, in pixels.
pub(crate) const PREVIEW_SIDE: u32 = 900;
/// Long side of the full-screen view, in pixels.
pub(crate) const FULL_SIDE: u32 = 2400;
/// Largest encoded preview (base64 stays well under one frame).
pub(crate) const PREVIEW_BYTES: usize = 1024 * 1024;
/// Largest encoded full-screen picture.
pub(crate) const FULL_BYTES: usize = 2 * 1024 * 1024;
/// Jobs waiting behind the one active picture load; more are refused at once.
pub(crate) const MAX_IMAGE_QUEUE: usize = 8;

#[derive(Clone)]
pub(crate) struct ImageEntry {
    pub key: MediaKey,
    /// The source of an `svg` fence, drawn to pixels; never sent as SVG.
    pub source: Option<String>,
    pub cwd: PathBuf,
}

/// Bounded map of opaque ids to what they name.
#[derive(Default)]
pub(crate) struct ImageMap {
    by_id: HashMap<String, ImageEntry>,
    by_key: HashMap<MediaKey, String>,
    order: VecDeque<String>,
    next: u64,
}

impl ImageMap {
    pub fn clear(&mut self) {
        self.by_id.clear();
        self.by_key.clear();
        self.order.clear();
    }

    /// Registers `key` and returns its opaque id, reusing it for the same key while held.
    pub fn add(&mut self, key: MediaKey, source: Option<String>, cwd: &Path) -> String {
        if let Some(id) = self.by_key.get(&key) {
            if self.by_id.contains_key(id) {
                return id.clone();
            }
        }
        while self.order.len() >= MAX_IMAGES {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            if let Some(entry) = self.by_id.remove(&old) {
                self.by_key.remove(&entry.key);
            }
        }
        self.next += 1;
        let id = format!("i{}", self.next);
        self.by_id.insert(
            id.clone(),
            ImageEntry {
                key: key.clone(),
                source,
                cwd: cwd.to_path_buf(),
            },
        );
        self.by_key.insert(key, id.clone());
        self.order.push_back(id.clone());
        id
    }

    pub fn get(&self, id: &str) -> Option<ImageEntry> {
        self.by_id.get(id).cloned()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.by_id.len()
    }
}

/// A finished picture, tagged with the subscription generation that asked for it.
#[derive(Debug)]
pub(crate) struct ImageDelivery {
    pub generation: u64,
    pub msg: HostMsg,
}

struct ImageJob {
    image_id: String,
    full: bool,
    entry: ImageEntry,
}

struct ServiceState {
    generation: u64,
    queue: VecDeque<ImageJob>,
    active: bool,
    closed: bool,
}

struct ServiceShared {
    state: Mutex<ServiceState>,
    tx: UnboundedSender<ImageDelivery>,
    snapshots: SnapshotPixels,
}

/// One load at a time off the UI thread, with a bounded queue. Cleared with the subscription;
/// late results of an older generation are dropped before they reach the link.
#[derive(Clone)]
pub(crate) struct ImageService {
    shared: Arc<ServiceShared>,
}

impl ImageService {
    pub fn new(tx: UnboundedSender<ImageDelivery>, snapshots: SnapshotPixels) -> Self {
        Self {
            shared: Arc::new(ServiceShared {
                state: Mutex::new(ServiceState {
                    generation: 0,
                    queue: VecDeque::new(),
                    active: false,
                    closed: false,
                }),
                tx,
                snapshots,
            }),
        }
    }

    pub fn enqueue(&self, image_id: String, full: bool, entry: ImageEntry) -> Result<(), ()> {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed || state.queue.len() >= MAX_IMAGE_QUEUE {
            return Err(());
        }
        state.queue.push_back(ImageJob {
            image_id,
            full,
            entry,
        });
        drop(state);
        pump(&self.shared);
        Ok(())
    }

    /// Drops queued jobs and invalidates the active one's result (a new or cleared subscription).
    pub fn clear(&self) {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        state.generation = state.generation.wrapping_add(1);
        state.queue.clear();
    }

    /// Stops accepting and delivering work (the sharing run or link ended).
    pub fn close(&self) {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        state.generation = state.generation.wrapping_add(1);
        state.queue.clear();
        state.closed = true;
    }

    /// Whether a result still belongs to the current subscription.
    pub fn accepts(&self, generation: u64) -> bool {
        let state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        !state.closed && state.generation == generation
    }
}

fn pump(shared: &Arc<ServiceShared>) {
    let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    if state.active || state.closed || state.queue.is_empty() {
        return;
    }
    let Some(job) = state.queue.pop_front() else {
        return;
    };
    let generation = state.generation;
    state.active = true;
    drop(state);
    let shared = Arc::clone(shared);
    tokio::spawn(async move {
        let snapshots = shared.snapshots.clone();
        let fallback_id = job.image_id.clone();
        let fallback_full = job.full;
        let msg = match tokio::task::spawn_blocking(move || {
            load(job.image_id, job.full, &job.entry, &snapshots)
        })
        .await
        {
            Ok(msg) => msg,
            Err(_) => HostMsg::ImageFailed {
                image_id: fallback_id,
                full: fallback_full,
            },
        };
        let deliver = {
            let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.active = false;
            if !state.closed && state.generation == generation {
                Some(msg)
            } else {
                None
            }
        };
        if let Some(msg) = deliver {
            let _ = shared.tx.send(ImageDelivery { generation, msg });
        }
        pump(&shared);
    });
}

fn failed(image_id: String, full: bool) -> HostMsg {
    HostMsg::ImageFailed { image_id, full }
}

/// Loads, rasterizes and encodes `entry`; blocking, so run it off the UI thread.
pub(crate) fn load(
    image_id: String,
    full: bool,
    entry: &ImageEntry,
    snapshots: &SnapshotPixels,
) -> HostMsg {
    let result = load_inner(full, entry, snapshots);
    match result {
        Ok((width, height, mime, data)) => HostMsg::Image {
            image_id,
            full,
            width,
            height,
            mime,
            data,
        },
        Err(error) => {
            tracing::debug!(%image_id, %error, "remote: image not loaded");
            failed(image_id, full)
        }
    }
}

fn load_inner(
    full: bool,
    entry: &ImageEntry,
    snapshots: &SnapshotPixels,
) -> Result<(u32, u32, String, String), String> {
    let side = if full { FULL_SIDE } else { PREVIEW_SIDE };
    let limit = if full { FULL_BYTES } else { PREVIEW_BYTES };
    match &entry.key {
        MediaKey::Outside(_) => Err("image is outside the session folder".into()),
        MediaKey::File(path) => {
            if entry.cwd.as_os_str().is_empty() || !entry.cwd.is_absolute() {
                return Err("session folder is unknown".into());
            }
            // Resolve links in both the file and the session folder, then check again right
            // before reading: the file may have moved or become a link outside the folder.
            let cwd = std::fs::canonicalize(&entry.cwd).map_err(|e| e.to_string())?;
            let resolved = std::fs::canonicalize(path).map_err(|e| e.to_string())?;
            if !crate::workspace::scope::may_read(&resolved, &cwd) {
                return Err("image is outside the session folder".into());
            }
            let svg = resolved
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("svg"));
            let bytes = media::read_chat_image(&resolved)?;
            render_bytes(&bytes, svg, side, limit)
        }
        MediaKey::Url(url) => {
            let (bytes, svg) = media::fetch_chat_image(url)?;
            render_bytes(&bytes, svg, side, limit)
        }
        MediaKey::Svg(_) => {
            let source = entry.source.as_deref().ok_or("SVG source is missing")?;
            render_bytes(source.as_bytes(), true, side, limit)
        }
        MediaKey::Snapshot(key) => {
            let image = snapshots
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(key)
                .cloned()
                .ok_or("snapshot is not cached")?;
            encode_color(&image, side, limit, None)
        }
        _ => Err("unsupported image kind".into()),
    }
}

fn render_bytes(
    bytes: &[u8],
    svg: bool,
    side: u32,
    limit: usize,
) -> Result<(u32, u32, String, String), String> {
    let image = media::decode_chat_image(bytes, svg, side)?;
    let background = svg.then(|| theme::media_bg().to_srgba_unmultiplied());
    encode_color(&image, side, limit, background)
}

fn encode_color(
    image: &egui::ColorImage,
    side: u32,
    limit: usize,
    background: Option<[u8; 4]>,
) -> Result<(u32, u32, String, String), String> {
    let [w, h] = image.resolution();
    let mut rgba = RgbaImage::new(w as u32, h as u32);
    for (i, pixel) in image.pixels().iter().enumerate() {
        let [mut r, mut g, mut b, mut a] = pixel.to_srgba_unmultiplied();
        if let Some([br, bg, bb, _]) = background {
            let alpha = u32::from(a);
            let blend = |fg: u8, bg: u8| {
                ((u32::from(fg) * alpha + u32::from(bg) * (255 - alpha)) / 255) as u8
            };
            r = blend(r, br);
            g = blend(g, bg);
            b = blend(b, bb);
            a = 255;
        }
        rgba.put_pixel((i % w) as u32, (i / w) as u32, image::Rgba([r, g, b, a]));
    }
    let rgba = fit_side(rgba, side);
    encode_within(rgba, limit)
}

fn fit_side(image: RgbaImage, side: u32) -> RgbaImage {
    let (w, h) = (image.width(), image.height());
    let long = w.max(h);
    if long == 0 || long <= side {
        return image;
    }
    let scale = f64::from(side) / f64::from(long);
    let nw = ((f64::from(w) * scale).round() as u32).max(1);
    let nh = ((f64::from(h) * scale).round() as u32).max(1);
    image::imageops::resize(&image, nw, nh, FilterType::Triangle)
}

fn encode_png(image: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(
            image.as_raw(),
            image.width(),
            image.height(),
            ExtendedColorType::Rgba8,
        )
        .map_err(|e| e.to_string())?;
    Ok(out)
}

fn encode_jpeg(image: &RgbaImage) -> Result<Vec<u8>, String> {
    let rgb = image::DynamicImage::ImageRgba8(image.clone()).to_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82)
        .write_image(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            ExtendedColorType::Rgb8,
        )
        .map_err(|e| e.to_string())?;
    Ok(out)
}

fn encode_within(mut image: RgbaImage, limit: usize) -> Result<(u32, u32, String, String), String> {
    let transparent = image.pixels().any(|p| p[3] < 255);
    let mime = if transparent {
        "image/png"
    } else {
        "image/jpeg"
    };
    loop {
        let bytes = if transparent {
            encode_png(&image)?
        } else {
            encode_jpeg(&image)?
        };
        let (w, h) = (image.width(), image.height());
        if bytes.len() <= limit {
            let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
            return Ok((w, h, mime.to_string(), data));
        }
        if w <= 1 && h <= 1 {
            return Err(format!("could not encode under {limit} bytes"));
        }
        let ratio = ((limit as f64 / bytes.len() as f64).sqrt() * 0.9).clamp(0.1, 0.9);
        let nw = ((f64::from(w) * ratio).floor() as u32).max(1);
        let nh = ((f64::from(h) * ratio).floor() as u32).max(1);
        let (nw, nh) = if nw == w && nh == h {
            ((w / 2).max(1), (h / 2).max(1))
        } else {
            (nw, nh)
        };
        image = image::imageops::resize(&image, nw, nh, FilterType::Triangle);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use base64::Engine;

    fn png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, image::Rgba(rgba));
        encode_png(&img).unwrap()
    }

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    /// A temp folder outside the system temp roots (where `may_read` would allow anything).
    fn outside_dir() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("xade-outside-")
            .tempdir_in("/var/tmp")
            .or_else(|_| {
                let home = dirs::home_dir().unwrap();
                tempfile::Builder::new()
                    .prefix("xade-outside-")
                    .tempdir_in(home)
            })
            .unwrap()
    }

    #[test]
    fn opaque_pictures_encode_as_jpeg_and_transparent_ones_as_png() {
        let d = dir();
        let opaque = d.path().join("a.png");
        std::fs::write(&opaque, png(20, 10, [10, 20, 30, 255])).unwrap();
        let clear = d.path().join("b.png");
        std::fs::write(&clear, png(20, 10, [10, 20, 30, 120])).unwrap();
        let snapshots: SnapshotPixels = Default::default();
        let key = |p: &Path| MediaKey::image(p.to_string_lossy().as_ref(), d.path());
        let entry = |p: &Path| ImageEntry {
            key: key(p),
            source: None,
            cwd: d.path().to_path_buf(),
        };
        let HostMsg::Image {
            mime,
            width,
            height,
            ..
        } = load("i1".into(), false, &entry(&opaque), &snapshots)
        else {
            panic!("opaque failed");
        };
        assert_eq!((mime.as_str(), width, height), ("image/jpeg", 20, 10));
        let HostMsg::Image { mime, .. } = load("i2".into(), false, &entry(&clear), &snapshots)
        else {
            panic!("transparent failed");
        };
        assert_eq!(mime, "image/png");
    }

    #[test]
    fn previews_and_full_views_respect_their_long_side_and_byte_caps() {
        // A noisy picture compresses poorly, so it has to shrink to fit the cap.
        let mut img = RgbaImage::new(2400, 1200);
        for (x, y, p) in img.enumerate_pixels_mut() {
            let v = ((x * 31 + y * 17) % 256) as u8;
            *p = image::Rgba([v, v.wrapping_mul(3), v.wrapping_mul(7), 255]);
        }
        let preview = encode_within(fit_side(img.clone(), PREVIEW_SIDE), PREVIEW_BYTES).unwrap();
        assert!(preview.0.max(preview.1) <= PREVIEW_SIDE);
        let preview_bytes = base64::engine::general_purpose::STANDARD
            .decode(&preview.3)
            .unwrap();
        assert!(preview_bytes.len() <= PREVIEW_BYTES);
        let full = encode_within(fit_side(img, FULL_SIDE), FULL_BYTES).unwrap();
        assert!(full.0.max(full.1) <= FULL_SIDE);
        let full_bytes = base64::engine::general_purpose::STANDARD
            .decode(&full.3)
            .unwrap();
        assert!(full_bytes.len() <= FULL_BYTES);
    }

    #[test]
    fn svgs_render_on_media_bg_pixels_never_as_source() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 4 2"><rect width="1" height="1"/></svg>"#;
        let (_, _, mime, data) = render_bytes(svg, true, PREVIEW_SIDE, PREVIEW_BYTES).unwrap();
        assert_eq!(mime, "image/jpeg");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .unwrap();
        assert_ne!(bytes, svg.to_vec());
        let decoded = image::load_from_memory(&bytes).unwrap().to_rgba8();
        let bg = theme::media_bg();
        let [r, g, b, _] = bg.to_srgba_unmultiplied();
        // The empty corner of the SVG is media_bg, not transparent black.
        let corner = decoded.get_pixel(decoded.width() - 1, decoded.height() - 1);
        assert!(
            (i16::from(corner[0]) - i16::from(r)).abs() <= 12
                && (i16::from(corner[1]) - i16::from(g)).abs() <= 12
                && (i16::from(corner[2]) - i16::from(b)).abs() <= 12,
            "{corner:?} vs {:?}",
            [r, g, b]
        );
    }

    #[test]
    fn an_outside_path_and_a_symlink_escaping_the_folder_are_refused() {
        let d = dir();
        let snapshots: SnapshotPixels = Default::default();
        let outside = ImageEntry {
            key: MediaKey::Outside(PathBuf::from("/etc/hosts")),
            source: None,
            cwd: d.path().to_path_buf(),
        };
        assert!(matches!(
            load("i1".into(), false, &outside, &snapshots),
            HostMsg::ImageFailed { .. }
        ));
        // A symlink that resolves outside the session folder fails before reading.
        let outside = outside_dir();
        let secret = outside.path().join("secret.png");
        std::fs::write(&secret, png(4, 4, [1, 2, 3, 255])).unwrap();
        let link = d.path().join("link.png");
        std::os::unix::fs::symlink(&secret, &link).unwrap();
        let entry = ImageEntry {
            key: MediaKey::File(link),
            source: None,
            cwd: d.path().to_path_buf(),
        };
        assert!(matches!(
            load("i2".into(), false, &entry, &snapshots),
            HostMsg::ImageFailed { .. }
        ));
    }

    #[test]
    fn an_empty_or_relative_session_folder_refuses_an_absolute_file_outside_temp() {
        let outside = outside_dir();
        let secret = outside.path().join("secret.png");
        std::fs::write(&secret, png(4, 4, [1, 2, 3, 255])).unwrap();
        let snapshots: SnapshotPixels = Default::default();
        for cwd in [PathBuf::new(), PathBuf::from("repo")] {
            let entry = ImageEntry {
                key: MediaKey::File(secret.clone()),
                source: None,
                cwd,
            };
            assert!(matches!(
                load("i1".into(), false, &entry, &snapshots),
                HostMsg::ImageFailed { .. }
            ));
        }
    }

    #[test]
    fn a_session_folder_reached_through_a_link_loads_its_pictures() {
        let real = outside_dir();
        let pic = real.path().join("pic.png");
        std::fs::write(&pic, png(4, 3, [1, 2, 3, 255])).unwrap();
        let holder = dir();
        let linked = holder.path().join("linked");
        std::os::unix::fs::symlink(real.path(), &linked).unwrap();
        let entry = ImageEntry {
            key: MediaKey::File(linked.join("pic.png")),
            source: None,
            cwd: linked,
        };
        let snapshots: SnapshotPixels = Default::default();
        assert!(matches!(
            load("i1".into(), false, &entry, &snapshots),
            HostMsg::Image {
                width: 4,
                height: 3,
                ..
            }
        ));
    }

    #[test]
    fn a_cached_snapshot_loads_and_a_missing_one_fails() {
        let snapshots: SnapshotPixels = Default::default();
        let key = crate::chat::canvas::SnapshotKey {
            source_hash: 1,
            theme_hash: 2,
            scale_q: 100,
        };
        let entry = ImageEntry {
            key: MediaKey::Snapshot(key),
            source: None,
            cwd: PathBuf::new(),
        };
        assert!(matches!(
            load("i1".into(), false, &entry, &snapshots),
            HostMsg::ImageFailed { .. }
        ));
        snapshots.lock().unwrap().insert(
            key,
            Arc::new(egui::ColorImage::new(
                [2, 2],
                vec![egui::Color32::from_rgb(1, 2, 3); 4],
            )),
        );
        assert!(matches!(
            load("i1".into(), false, &entry, &snapshots),
            HostMsg::Image { .. }
        ));
    }

    #[test]
    fn the_id_map_is_bounded_and_clear_forgets_every_id() {
        let mut map = ImageMap::default();
        for i in 0..MAX_IMAGES + 5 {
            map.add(
                MediaKey::File(PathBuf::from(format!("/w/{i}.png"))),
                None,
                Path::new("/w"),
            );
        }
        assert_eq!(map.len(), MAX_IMAGES);
        assert!(map.get("i1").is_none());
        let id = map.add(
            MediaKey::File(PathBuf::from("/w/x.png")),
            None,
            Path::new("/w"),
        );
        assert!(map.get(&id).is_some());
        map.clear();
        assert!(map.get(&id).is_none());
        assert_eq!(map.len(), 0);
    }

    fn serve_png() -> (String, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/pic", listener.local_addr().unwrap());
        let body = png(5, 3, [40, 80, 120, 255]);
        let thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream
                .write_all(head.as_bytes())
                .and_then(|()| stream.write_all(&body));
        });
        (url, thread)
    }

    #[test]
    fn remote_image_urls_load_only_through_the_desktop_fetcher() {
        let (url, server) = serve_png();
        let snapshots: SnapshotPixels = Default::default();
        let entry = ImageEntry {
            key: MediaKey::Url(url),
            source: None,
            cwd: PathBuf::new(),
        };
        let HostMsg::Image {
            width,
            height,
            mime,
            ..
        } = load("i1".into(), false, &entry, &snapshots)
        else {
            panic!("URL image failed");
        };
        assert_eq!((width, height, mime.as_str()), (5, 3, "image/jpeg"));
        server.join().unwrap();
        let entry = ImageEntry {
            key: MediaKey::Url("ftp://example.invalid/a.png".into()),
            source: None,
            cwd: PathBuf::new(),
        };
        assert!(matches!(
            load("i2".into(), false, &entry, &snapshots),
            HostMsg::ImageFailed { .. }
        ));
    }

    #[test]
    fn encoding_shrinks_until_the_byte_cap_is_met() {
        let mut img = RgbaImage::new(900, 450);
        for (x, y, p) in img.enumerate_pixels_mut() {
            let v = ((x * 71 + y * 37) % 256) as u8;
            *p = image::Rgba([v, v.wrapping_mul(5), v.wrapping_mul(11), 255]);
        }
        let (w, h, _, data) = encode_within(img, 40_000).unwrap();
        assert!(w < 900 && h < 450, "shrank: {w}x{h}");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .unwrap();
        assert!(bytes.len() <= 40_000, "{} bytes", bytes.len());
    }

    #[test]
    fn a_ready_canvas_snapshot_is_shared_with_the_relay_map() {
        let media = crate::chat::media::MediaCache::default();
        let key = crate::chat::canvas::SnapshotKey {
            source_hash: 9,
            theme_hash: 3,
            scale_q: 100,
        };
        media.canvases.install_snapshot_for_test(
            &egui::Context::default(),
            key,
            Arc::new(egui::ColorImage::new(
                [1, 1],
                vec![egui::Color32::from_rgb(1, 2, 3)],
            )),
        );
        assert!(media.snapshot_pixels().lock().unwrap().contains_key(&key));
    }
}
