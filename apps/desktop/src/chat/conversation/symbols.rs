//! Provider symbols and their tints.

use super::*;

// 80x80 PNGs (4x the avatar) pre-rendered from the unmodified SVG beside each in `assets/`
// (except `anomaly-symbol.png`, fetched directly as an 80x80 PNG); the marks are their owners'
// trademarks (sources: wiki-llm/ui.md).
pub(super) const ANTHROPIC_SYMBOL: &[u8] =
    include_bytes!("../../../../../assets/anthropic-symbol.png");

pub(super) const GOOGLE_SYMBOL: &[u8] = include_bytes!("../../../../../assets/google-symbol.png");

pub(super) const CLAUDE_CODE_SYMBOL: &[u8] =
    include_bytes!("../../../../../assets/claude-code-symbol.png");

pub(super) const ANTIGRAVITY_SYMBOL: &[u8] =
    include_bytes!("../../../../../assets/antigravity-symbol.png");

pub(super) const OPENAI_SYMBOL: &[u8] = include_bytes!("../../../../../assets/openai-symbol.png");

pub(super) const ANOMALY_SYMBOL: &[u8] = include_bytes!("../../../../../assets/anomaly-symbol.png");

pub(super) const OPENCODE_SYMBOL: &[u8] =
    include_bytes!("../../../../../assets/opencode-symbol.png");

pub(super) const XAI_SYMBOL: &[u8] = include_bytes!("../../../../../assets/xai-symbol.png");

pub(super) const GROK_SYMBOL: &[u8] = include_bytes!("../../../../../assets/grok-symbol.png");

pub(super) const GITHUB_SYMBOL: &[u8] = include_bytes!("../../../../../assets/github-symbol.png");

pub(super) const COPILOT_SYMBOL: &[u8] = include_bytes!("../../../../../assets/copilot-symbol.png");

pub(super) const XADE_SYMBOL: &[u8] = include_bytes!("../../../../../assets/xade-symbol.png");

pub(super) const LOCAL_SYMBOL: &[u8] = include_bytes!("../../../../../assets/local-symbol.png");

/// Tint applied when drawing a provider's company symbol: Anomaly's PNG is white on opaque black,
/// so only the white-on-transparent marks (OpenAI, xAI, GitHub) are tinted, and on the light theme Anthropic's
/// off-white one.
pub(crate) fn company_symbol_tint(provider: ProviderId) -> egui::Color32 {
    match provider {
        ProviderId::Codex | ProviderId::Grok | ProviderId::Copilot | ProviderId::Local => {
            theme::text()
        }
        ProviderId::Claude if theme::mode() == theme::Mode::Light => theme::text(),
        ProviderId::Claude | ProviderId::Antigravity | ProviderId::OpenCode => egui::Color32::WHITE,
    }
}

fn company_source(provider: ProviderId) -> (&'static str, &'static str, &'static [u8]) {
    match provider {
        ProviderId::Claude => (
            "anthropic_symbol",
            "anthropic_symbol_mono",
            ANTHROPIC_SYMBOL,
        ),
        ProviderId::Antigravity => ("google_symbol", "google_symbol_mono", GOOGLE_SYMBOL),
        ProviderId::Codex => ("openai_symbol", "openai_symbol_mono", OPENAI_SYMBOL),
        ProviderId::OpenCode => ("anomaly_symbol", "anomaly_symbol_mono", ANOMALY_SYMBOL),
        ProviderId::Grok => ("xai_symbol", "xai_symbol_mono", XAI_SYMBOL),
        ProviderId::Copilot => ("github_symbol", "github_symbol_mono", GITHUB_SYMBOL),
        // Local has no company behind it: its own mark serves both.
        ProviderId::Local => ("local_symbol", "local_symbol_mono", LOCAL_SYMBOL),
    }
}

/// The logo of the company behind a provider, for window headers and the top bar.
pub(crate) fn company_symbol(
    ctx: &egui::Context,
    provider: ProviderId,
) -> Option<egui::TextureHandle> {
    let (name, _, png) = company_source(provider);
    symbol(ctx, name, png)
}

/// The same logo as an image, for a picture made of several. Blocking: it is decoded every time.
pub(crate) fn company_image(provider: ProviderId) -> Option<egui::ColorImage> {
    let (name, _, png) = company_source(provider);
    decode(name, png)
}

/// A provider's company symbol as a white alpha mask, for tinting single-tone.
pub(crate) fn company_symbol_mono(
    ctx: &egui::Context,
    provider: ProviderId,
) -> Option<egui::TextureHandle> {
    let (_, name, png) = company_source(provider);
    mono_symbol(ctx, name, png)
}

/// GitHub's mark, white on transparent, for the link to the repository.
pub(crate) fn github_mark(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    symbol(ctx, "github_symbol", GITHUB_SYMBOL)
}

/// The logo of a provider's CLI, the avatar of its messages, with a thin black outline on every
/// theme: it reads on every background picture and is drawn without a tint.
pub(crate) fn cli_symbol(ctx: &egui::Context, provider: ProviderId) -> Option<egui::TextureHandle> {
    let (name, png) = match provider {
        ProviderId::Claude => ("claude_code_symbol", CLAUDE_CODE_SYMBOL),
        ProviderId::Antigravity => ("antigravity_symbol", ANTIGRAVITY_SYMBOL),
        ProviderId::Codex => ("openai_symbol", OPENAI_SYMBOL),
        ProviderId::OpenCode => ("opencode_symbol", OPENCODE_SYMBOL),
        ProviderId::Grok => ("grok_symbol", GROK_SYMBOL),
        ProviderId::Copilot => ("copilot_symbol", COPILOT_SYMBOL),
        // Local has no company behind it: its own mark serves both.
        ProviderId::Local => ("local_symbol", LOCAL_SYMBOL),
    };
    outlined_symbol(ctx, name, png)
}

/// [`cli_symbol`] sharp at larger sizes: drawn from the SVG where there is one.
pub(crate) fn cli_symbol_large(
    ctx: &egui::Context,
    provider: ProviderId,
) -> Option<egui::TextureHandle> {
    let (name, svg): (_, &[u8]) = match provider {
        ProviderId::Claude => (
            "claude_code_symbol_large",
            include_bytes!("../../../../../assets/claude-code-symbol.svg"),
        ),
        ProviderId::Antigravity => (
            "antigravity_symbol_large",
            include_bytes!("../../../../../assets/antigravity-symbol.svg"),
        ),
        ProviderId::Codex => (
            "openai_symbol_large",
            include_bytes!("../../../../../assets/openai-symbol.svg"),
        ),
        ProviderId::OpenCode => (
            "opencode_symbol_large",
            include_bytes!("../../../../../assets/opencode-symbol.svg"),
        ),
        ProviderId::Grok => (
            "grok_symbol_large",
            include_bytes!("../../../../../assets/grok-symbol.svg"),
        ),
        ProviderId::Local => (
            "local_symbol_large",
            include_bytes!("../../../../../assets/local-symbol.svg"),
        ),
        ProviderId::Copilot => return cli_symbol(ctx, provider),
    };
    let id = egui::Id::unique(("symbol_outlined", name));
    if let Some(tex) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return Some(tex);
    }
    let Some(image) = large_image(provider, svg) else {
        return cli_symbol(ctx, provider);
    };
    let image = outlined(&image, egui::Color32::BLACK, LARGE);
    let tex = ctx.load_texture(name, image, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
    Some(tex)
}

fn large_image(provider: ProviderId, svg: &[u8]) -> Option<egui::ColorImage> {
    let mut image = render_svg(svg, 80 * LARGE)?;
    // Its SVG is black; the symbol is white, like the PNG.
    if provider == ProviderId::Grok {
        for pixel in image.pixels_mut() {
            *pixel = egui::Color32::from_white_alpha(pixel.a());
        }
    }
    Some(image)
}

/// How many times the size of a normal symbol a large one is.
const LARGE: usize = 2;

/// An SVG centered in a square image of `side` pixels.
fn render_svg(svg: &[u8], side: usize) -> Option<egui::ColorImage> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_data(svg, &usvg::Options::default())
        .map_err(|e| tracing::warn!("symbol not drawn: {e}"))
        .ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(side as u32, side as u32)?;
    let (w, h, side_f) = (tree.size().width(), tree.size().height(), side as f32);
    let scale = side_f / w.max(h);
    let at = tiny_skia::Transform::from_row(
        scale,
        0.0,
        0.0,
        scale,
        (side_f - w * scale) / 2.0,
        (side_f - h * scale) / 2.0,
    );
    resvg::render(&tree, at, &mut pixmap.as_mut());
    Some(egui::ColorImage::from_rgba_premultiplied(
        [side, side],
        pixmap.data(),
    ))
}

/// Xade's own mark, outlined like a CLI's: the checker's avatar.
pub(crate) fn xade_symbol(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    outlined_symbol(ctx, "xade_symbol", XADE_SYMBOL)
}

fn outlined_symbol(
    ctx: &egui::Context,
    name: &'static str,
    png: &[u8],
) -> Option<egui::TextureHandle> {
    let id = egui::Id::unique(("symbol_outlined", name));
    if let Some(tex) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return Some(tex);
    }
    let image = outlined(&decode(name, png)?, egui::Color32::BLACK, 1);
    let tex = ctx.load_texture(name, image, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
    Some(tex)
}

/// How far the outline reaches past the symbol, and the room the image gets for it on each side,
/// in pixels of the symbol's image.
const OUTLINE: f32 = 4.0;
const OUTLINE_MARGIN: usize = 5;

/// `symbol`, `scale` times the normal size, with a `fill` outline that follows its shape; the
/// holes inside it are filled too.
fn outlined(symbol: &egui::ColorImage, fill: egui::Color32, scale: usize) -> egui::ColorImage {
    let margin = OUTLINE_MARGIN * scale;
    let [w, h] = [symbol.width() + 2 * margin, symbol.height() + 2 * margin];
    // How much of each pixel the outline covers: the symbol's own shape, grown by a round brush.
    let mut cover = vec![0.0_f32; w * h];
    let reach = margin as isize;
    for dy in -reach..=reach {
        for dx in -reach..=reach {
            let brush =
                (OUTLINE * scale as f32 + 0.5 - (dx as f32).hypot(dy as f32)).clamp(0.0, 1.0);
            if brush == 0.0 {
                continue;
            }
            for y in 0..symbol.height() {
                for x in 0..symbol.width() {
                    let alpha = f32::from(symbol[(x, y)].a()) / 255.0;
                    let at =
                        (y as isize + reach + dy) as usize * w + (x as isize + reach + dx) as usize;
                    cover[at] = cover[at].max(alpha * brush);
                }
            }
        }
    }
    // What the outside reaches from a corner keeps its soft edge; the rest is inside.
    let mut outside = vec![false; w * h];
    let mut next = vec![0];
    while let Some(at) = next.pop() {
        if std::mem::replace(&mut outside[at], true) || cover[at] >= 0.5 {
            continue;
        }
        let (x, y) = (at % w, at / w);
        next.extend((x > 0).then(|| at - 1));
        next.extend((x + 1 < w).then(|| at + 1));
        next.extend((y > 0).then(|| at - w));
        next.extend((y + 1 < h).then(|| at + w));
    }
    let mut image = egui::ColorImage::filled([w, h], egui::Color32::TRANSPARENT);
    for (at, pixel) in image.pixels_mut().iter_mut().enumerate() {
        *pixel = fill.gamma_multiply(if outside[at] { cover[at] } else { 1.0 });
    }
    for y in 0..symbol.height() {
        for x in 0..symbol.width() {
            let at = (x + margin, y + margin);
            image[at] = image[at].blend(symbol[(x, y)]);
        }
    }
    image
}

fn decode(name: &str, png: &[u8]) -> Option<egui::ColorImage> {
    let icon = eframe::icon_data::from_png_bytes(png)
        .map_err(|e| tracing::warn!("{name} not loaded: {e}"))
        .ok()?;
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [icon.width as usize, icon.height as usize],
        &icon.rgba,
    ))
}

/// A symbol as a texture, decoded and uploaded on first use.
pub(super) fn symbol(
    ctx: &egui::Context,
    name: &'static str,
    png: &[u8],
) -> Option<egui::TextureHandle> {
    let id = egui::Id::unique(("symbol_texture", name));
    if let Some(tex) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return Some(tex);
    }
    let image = decode(name, png)?;
    let tex = ctx.load_texture(name, image, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
    Some(tex)
}

/// A white mask of a symbol, cached like [`symbol`], for single-tone tinting.
fn mono_symbol(ctx: &egui::Context, name: &'static str, png: &[u8]) -> Option<egui::TextureHandle> {
    let id = egui::Id::unique(("symbol_texture", name));
    if let Some(tex) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return Some(tex);
    }
    let image = monochrome_image(name, png)?;
    let tex = ctx.load_texture(name, image, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
    Some(tex)
}

/// Converts a symbol PNG into a white alpha mask. Symbols on a transparent background use
/// their alpha (colors such as Google's G become one solid mark); opaque dark-background marks
/// (Anomaly) use luminance.
fn monochrome_image(name: &str, png: &[u8]) -> Option<egui::ColorImage> {
    let icon = eframe::icon_data::from_png_bytes(png)
        .map_err(|e| tracing::warn!("{name} not loaded: {e}"))
        .ok()?;
    let (pixels, _) = icon.rgba.as_chunks::<4>();
    let transparent = pixels.iter().any(|p| p[3] < 250);
    let mut rgba = Vec::with_capacity(icon.rgba.len());
    for p in pixels {
        let mask = if transparent {
            f32::from(p[3]) / 255.0
        } else {
            (0.2126 * f32::from(p[0]) + 0.7152 * f32::from(p[1]) + 0.0722 * f32::from(p[2])) / 255.0
        };
        rgba.extend([255, 255, 255, (mask.clamp(0.0, 1.0) * 255.0).round() as u8]);
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [icon.width as usize, icon.height as usize],
        &rgba,
    ))
}

#[cfg(test)]
mod symbol_tests {
    use xade_core::ProviderId;

    #[test]
    fn every_company_symbol_has_a_cached_single_tone_mask() {
        let ctx = egui::Context::default();
        for p in [
            ProviderId::Claude,
            ProviderId::Antigravity,
            ProviderId::Codex,
            ProviderId::OpenCode,
            ProviderId::Grok,
            ProviderId::Copilot,
            ProviderId::Local,
        ] {
            let tex = super::company_symbol_mono(&ctx, p).expect("mono symbol");
            assert_eq!(tex.resolution(), [80, 80]);
            let again = super::company_symbol_mono(&ctx, p).expect("cached mono symbol");
            assert_eq!(tex.id(), again.id(), "mono symbol is cached");
            let (_, name, png) = super::company_source(p);
            let image = super::monochrome_image(name, png).expect("mono image");
            assert!(
                image.pixels().iter().all(|p| {
                    let [r, g, b, _] = p.to_array();
                    r == g && g == b
                }),
                "{p:?} mask is not single-tone"
            );
            assert!(
                image.pixels().iter().any(|p| p.a() > 0),
                "{p:?} mask is empty"
            );
            assert!(
                image.pixels().iter().any(|p| p.a() == 0),
                "{p:?} mask has no transparent background"
            );
        }
    }

    #[test]
    fn an_outline_follows_the_shape_of_a_symbol_and_fills_its_holes() {
        use egui::Color32;
        // An L (a column and a foot) with a hole in the foot.
        let mut symbol = egui::ColorImage::filled([80, 80], Color32::TRANSPARENT);
        for y in 0..80 {
            for x in 0..80 {
                let hole = (30..50).contains(&x) && (50..70).contains(&y);
                if (x < 20 || y >= 40) && !hole {
                    symbol[(x, y)] = Color32::RED;
                }
            }
        }
        for fill in [Color32::BLACK, Color32::WHITE] {
            let image = super::outlined(&symbol, fill, 1);
            assert_eq!(image.resolution(), [90, 90]);
            assert_eq!(image[(10, 45)], Color32::RED);
            assert_eq!(image[(27, 20)], fill, "beside the column");
            assert_eq!(image[(60, 20)], Color32::TRANSPARENT, "the open corner");
            assert_eq!(image[(45, 65)], fill, "the hole");
        }
    }

    #[test]
    fn a_large_symbol_looks_like_the_normal_one() {
        let mean = |image: &egui::ColorImage| {
            let mut sum = [0.0_f32; 4];
            for pixel in image.pixels() {
                for (total, part) in sum.iter_mut().zip(pixel.to_array()) {
                    *total += f32::from(part);
                }
            }
            sum.map(|total| total / image.pixels().len() as f32)
        };
        let svg = |name: &str| {
            let assets = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets");
            std::fs::read(format!("{assets}/{name}-symbol.svg")).unwrap()
        };
        for (provider, name, png) in [
            (ProviderId::Claude, "claude-code", super::CLAUDE_CODE_SYMBOL),
            (
                ProviderId::Antigravity,
                "antigravity",
                super::ANTIGRAVITY_SYMBOL,
            ),
            (ProviderId::Codex, "openai", super::OPENAI_SYMBOL),
            (ProviderId::OpenCode, "opencode", super::OPENCODE_SYMBOL),
            (ProviderId::Grok, "grok", super::GROK_SYMBOL),
            (ProviderId::Local, "local", super::LOCAL_SYMBOL),
        ] {
            let large = mean(&super::large_image(provider, &svg(name)).unwrap());
            let normal = mean(&super::decode(name, png).unwrap());
            for (a, b) in large.iter().zip(normal) {
                // OpenCode and Local are #EEE in their SVG and white in their PNG.
                assert!((a - b).abs() < 12.0, "{name}: {large:?} {normal:?}");
            }
        }
    }

    #[test]
    fn every_company_and_cli_symbol_decodes_into_its_own_cached_texture() {
        let ctx = egui::Context::default();
        let mut ids = std::collections::HashSet::new();
        for p in [
            ProviderId::Claude,
            ProviderId::Antigravity,
            ProviderId::Codex,
            ProviderId::OpenCode,
            ProviderId::Grok,
            ProviderId::Copilot,
            ProviderId::Local,
        ] {
            for (load, side) in [
                (super::company_symbol as fn(&_, _) -> _, 80),
                (super::cli_symbol, 90),
            ] {
                let tex: egui::TextureHandle = load(&ctx, p).expect("symbol");
                assert_eq!(tex.resolution(), [side, side]);
                let again = load(&ctx, p).expect("cached second call");
                assert_eq!(tex.id(), again.id(), "cached, not reloaded");
                ids.insert(tex.id());
            }
        }
        // One company mark and one CLI mark each.
        assert_eq!(ids.len(), 14);
        assert_eq!(
            super::company_symbol_tint(ProviderId::Copilot),
            crate::settings::theme::text()
        );
        assert_eq!(
            super::company_symbol_tint(ProviderId::Grok),
            crate::settings::theme::text()
        );
        assert_eq!(
            super::company_symbol_tint(ProviderId::OpenCode),
            egui::Color32::WHITE
        );
        assert_eq!(
            super::company_symbol_tint(ProviderId::Local),
            crate::settings::theme::text()
        );
        assert_eq!(
            super::company_symbol_tint(ProviderId::Codex),
            crate::settings::theme::text()
        );
    }
}
