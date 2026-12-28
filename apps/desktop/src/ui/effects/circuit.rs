//! What the scene of the Circuit theme is drawn with besides its code: the picture of all that
//! stands still, made beforehand.
//!
//! The ignored test `bake_the_board` makes that picture by following paths of light through the
//! thousands of parts of `circuit/model.rs`, and keeps it in `assets/effects/circuit/`: `board.webp`
//! is the board in the light of the room, opaque where it is bare, and `light.webp` holds four gray
//! pictures in twos, one for each live part that shines on it. Run it after any change to the
//! model, `scene.wgsl` or `bake.wgsl`.

use super::gpu::Pixels;

#[cfg(test)]
mod model;

const BOARD: &[u8] = include_bytes!("../../../../../assets/effects/circuit/board.webp");
const LIGHT: &[u8] = include_bytes!("../../../../../assets/effects/circuit/light.webp");

/// Blocking: the board and the light on it.
pub(super) fn pictures() -> Result<[Pixels; 2], String> {
    Ok([board()?, light()?])
}

/// The colors, with where the board is bare as how opaque they are.
fn board() -> Result<Pixels, String> {
    let all = image::load_from_memory(BOARD)
        .map_err(|e| e.to_string())?
        .into_rgba8();
    Ok(Pixels {
        size: [all.width(), all.height()],
        rgba: all.into_raw().into(),
    })
}

/// The four gray pictures as the four channels of one.
fn light() -> Result<Pixels, String> {
    let all = image::load_from_memory(LIGHT)
        .map_err(|e| e.to_string())?
        .into_luma8();
    let (width, height) = (all.width() / 2, all.height() / 2);
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            for (right, below) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                rgba.push(all.get_pixel(x + right * width, y + below * height)[0]);
            }
        }
    }
    Ok(Pixels {
        size: [width, height],
        rgba: rgba.into(),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use eframe::egui::{pos2, Color32, Rect};
    use eframe::egui_wgpu::wgpu;

    use super::super::feed::{Feed, Provider, LOGO, PROVIDERS};
    use super::super::program::BUILTIN_CIRCUIT;
    use super::super::{gpu, pictures, program, tests::render_state, Kind, Surface};
    use super::*;
    use crate::settings::theme::{Mode, Palette};

    const ASSETS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets");
    /// In the shape of `LIGHT_SIZE`. The light is kept at half of this.
    const SIZE: [u32; 2] = [3320, 1920];
    /// `LIGHT_MOST` of `scene.wgsl`.
    const BRIGHTEST: f32 = 4.0;

    #[test]
    fn the_scene_has_its_light_and_every_logo() {
        let [logos, board, light] = pictures(BUILTIN_CIRCUIT, true).unwrap();
        assert_eq!((board.size, light.size), (SIZE, SIZE.map(|s| s / 2)));
        // Each light shines somewhere, and none is the same as another.
        let sum = |n: usize| light.rgba.iter().skip(n).step_by(4).map(|v| u64::from(*v));
        let sums: Vec<u64> = (0..4).map(|n| sum(n).sum()).collect();
        assert!(sums.iter().all(|s| *s > 100_000), "{sums:?}");
        for n in 0..PROVIDERS {
            let mut own =
                (0..LOGO * LOGO).map(|i| (i / LOGO) * LOGO * PROVIDERS + n * LOGO + i % LOGO);
            assert!(own.any(|at| logos.rgba[at * 4 + 3] > 200), "logo {n}");
        }
        let none = pictures("builtin:blood", false).unwrap();
        assert!(none.iter().all(|p| p.rgba.is_empty()));
    }

    fn wait(device: &wgpu::Device) {
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    }

    fn read(device: &wgpu::Device, queue: &wgpu::Queue, from: &wgpu::Buffer) -> Vec<u8> {
        let to = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: from.size(),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(from, 0, &to, 0, from.size());
        queue.submit([encoder.finish()]);
        to.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        wait(device);
        let bytes = to.slice(..).get_mapped_range().unwrap().to_vec();
        bytes
    }

    /// As a lossy WebP, which the `image` crate can read but not write.
    fn save(picture: &image::DynamicImage, path: &Path) {
        let whole = std::env::temp_dir().join("xade-circuit.png");
        picture.save(&whole).unwrap();
        // `-exact` keeps the colors where nothing is opaque.
        let done = std::process::Command::new("cwebp")
            .args(["-quiet", "-exact", "-m", "6", "-q", "85"])
            .arg(&whole)
            .arg("-o")
            .arg(path)
            .status();
        assert!(done.unwrap().success());
        std::fs::remove_file(whole).unwrap();
    }

    /// What is printed on the board and its parts, as rows of RGBA.
    fn sheet(svg: &str) -> Vec<u8> {
        let mut options = resvg::usvg::Options::default();
        options.fontdb_mut().load_system_fonts();
        let tree = resvg::usvg::Tree::from_str(svg, &options).unwrap();
        let mut pixels = resvg::tiny_skia::Pixmap::new(model::SHEET, model::SHEET).unwrap();
        resvg::render(&tree, Default::default(), &mut pixels.as_mut());
        pixels.take()
    }

    /// `cargo test -p xade --lib -- --ignored bake_the_board`, on a real graphics card and with
    /// `cwebp` installed. It works for `BAKE_SECONDS`, 45 unless set, and rests as long: longer is
    /// smoother.
    #[test]
    #[ignore = "writes the board of the Circuit theme into assets/"]
    fn bake_the_board() {
        let seconds = std::env::var("BAKE_SECONDS").map_or(45, |s| s.parse().unwrap());
        let rs = render_state();
        let (device, queue) = (&rs.device, &rs.queue);
        let folder = Path::new(ASSETS).join("effects/circuit");
        let of = |name: &str| std::fs::read_to_string(folder.join(name)).unwrap();
        let model = model::Model::new();
        let (parts, nodes) = model.tree();
        println!("{} parts", parts.len() / 24);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl((of("scene.wgsl") + &of("bake.wgsl")).into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &shader,
            entry_point: Some("bake"),
            compilation_options: Default::default(),
            cache: None,
        });
        let buffer = |size: u64, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let filled = |floats: &[f32]| {
            let bytes: Vec<u8> = floats.iter().flat_map(|f| f.to_ne_bytes()).collect();
            let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
            let made = buffer(bytes.len() as u64, usage);
            queue.write_buffer(&made, 0, &bytes);
            made
        };
        let job = buffer(
            16,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let [room, own] = [(); 2].map(|()| {
            buffer(
                u64::from(SIZE[0] * SIZE[1]) * 16,
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            )
        });
        let (parts, nodes) = (filled(&parts), filled(&nodes));
        let side = wgpu::Extent3d {
            width: model::SHEET,
            height: model::SHEET,
            depth_or_array_layers: 1,
        };
        let prints = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: side,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            prints.as_image_copy(),
            &sheet(&model.svg()),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(model::SHEET * 4),
                rows_per_image: None,
            },
            side,
        );
        let smooth = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let view = prints.create_view(&Default::default());
        let resources = [
            job.as_entire_binding(),
            room.as_entire_binding(),
            parts.as_entire_binding(),
            nodes.as_entire_binding(),
            wgpu::BindingResource::TextureView(&view),
            wgpu::BindingResource::Sampler(&smooth),
            own.as_entire_binding(),
        ];
        let entries: Vec<_> = (0..)
            .zip(resources)
            .map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource })
            .collect();
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        let mut worked = Duration::ZERO;
        let mut paths = 0u32;
        while worked < Duration::from_secs(seconds) {
            // Short turns with a rest after each, so the computer stays in use meanwhile.
            let started = Instant::now();
            let numbers = [SIZE[0], SIZE[1], paths, 1];
            let bytes: Vec<u8> = numbers.iter().flat_map(|n| n.to_ne_bytes()).collect();
            queue.write_buffer(&job, 0, &bytes);
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.dispatch_workgroups(SIZE[0].div_ceil(8), SIZE[1].div_ceil(8), 1);
            }
            queue.submit([encoder.finish()]);
            wait(device);
            paths += 1;
            let turn = started.elapsed();
            worked += turn;
            std::thread::sleep(turn);
        }
        println!("{paths} paths for each pixel");
        let sums = [room, own].map(|sums| {
            let bytes = read(device, queue, &sums);
            let numbers = bytes.as_chunks().0.iter().map(|b| f32::from_ne_bytes(*b));
            numbers.collect::<Vec<f32>>()
        });
        let at = |x: u32, y: u32, n: usize| {
            sums[n / 4][(y * SIZE[0] + x) as usize * 4 + n % 4] / paths as f32
        };
        let kept = |light: f32| ((light / BRIGHTEST).clamp(0.0, 1.0).cbrt() * 255.0).round() as u8;
        let mut board = image::RgbaImage::new(SIZE[0], SIZE[1]);
        let mut light = image::GrayImage::new(SIZE[0], SIZE[1]);
        for (x, y) in (0..SIZE[1]).flat_map(|y| (0..SIZE[0]).map(move |x| (x, y))) {
            let [r, g, b] = [0, 1, 2].map(|n| kept(at(x, y, n)));
            let bare = (at(x, y, 3) * 255.0).round() as u8;
            board.put_pixel(x, y, image::Rgba([r, g, b, bare]));
        }
        let half = SIZE.map(|s| s / 2);
        for (x, y) in (0..half[1]).flat_map(|y| (0..half[0]).map(move |x| (x, y))) {
            for n in 0..4u32 {
                let four = [(0, 0), (1, 0), (0, 1), (1, 1)];
                let sum: f32 = four
                    .iter()
                    .map(|(r, d)| at(2 * x + r, 2 * y + d, 4 + n as usize))
                    .sum();
                let place = (x + n % 2 * half[0], y + n / 2 * half[1]);
                light.put_pixel(place.0, place.1, image::Luma([kept(sum * 0.25)]));
            }
        }
        save(&board.into(), &folder.join("board.webp"));
        save(&light.into(), &folder.join("light.webp"));
    }

    /// The scene alone, as large as an app of 1440 by 900 points with a sidebar.
    fn draw(feed: &Feed, scale: f32) -> image::RgbaImage {
        let rs = render_state();
        let (device, queue) = (&rs.device, &rs.queue);
        let source = program::load(BUILTIN_CIRCUIT, Path::new("")).unwrap();
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let pictures = pictures(BUILTIN_CIRCUIT, true).unwrap();
        let pipeline = gpu::compile(device, format, &source.wgsl, pictures).unwrap();
        let surface = |kind, rect| Surface {
            kind,
            rect,
            radius: 0.0,
            active: true,
        };
        let app = surface(
            Kind::Background,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1440.0, 900.0)),
        );
        let side = Rect::from_min_max(pos2(12.0, 48.0), pos2(280.0, 864.0));
        let p = Palette::preset(Mode::Dark);
        let colors = [p.accent, p.danger, p.text, p.bg_window];
        let all = [app, surface(Kind::Sidebar, side)];
        let mut floats = gpu::uniforms(100.0, 0.0, colors, &app, &all, feed);
        floats[2] = scale;
        // A row of a copied texture is a multiple of 256 bytes.
        let width = ((1440.0 * scale) as u32).next_multiple_of(64);
        let size = wgpu::Extent3d {
            width,
            height: (900.0 * scale) as u32,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let bytes = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(size.width * size.height * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let bind_group = gpu::bind(device, queue, &pipeline, &floats);
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &texture.create_view(&Default::default()),
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pipeline.draw(&mut pass, &bind_group, 1);
        }
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &bytes,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size.width * 4),
                    rows_per_image: None,
                },
            },
            size,
        );
        queue.submit([encoder.finish()]);
        image::RgbaImage::from_raw(size.width, size.height, read(device, queue, &bytes)).unwrap()
    }

    fn feed(load: f32, providers: usize) -> Feed {
        let mut feed = Feed::default();
        let reading = crate::metrics::Reading {
            cores: (0..18).map(|n| load * (0.5 + 0.06 * n as f32)).collect(),
            memory: Some(load),
            gpu: Some(load),
            gpu_memory: Some(load * 0.8),
        };
        let now = std::array::from_fn(|n| Provider {
            connected: n < providers,
            busy: n % 2 == 0,
            quota: (n < 3).then_some(0.3 * n as f32 + 0.35),
        });
        for _ in 0..100 {
            feed.advance(0.1, &reading, &now);
        }
        feed
    }

    /// Messages, cards and the sidebar lie on it, whatever is at full load: their text is
    /// readable on every pixel. The rest keeps its full light.
    #[test]
    fn text_is_readable_on_every_part_of_the_scene() {
        let p = Palette::preset(Mode::Circuit);
        let light = |c: Color32| {
            let of = crate::settings::theme::linear_channel;
            0.2126 * of(c.r()) + 0.7152 * of(c.g()) + 0.0722 * of(c.b())
        };
        for load in [0.3, 0.7, 1.0] {
            let picture = draw(&feed(load, PROVIDERS), 0.5);
            // As much of it as shows behind the app: `BEHIND_APP`.
            let shown = picture.pixels().map(|pixel| {
                let [r, g, b, _] = pixel.0;
                p.bg_window.lerp_to_gamma(Color32::from_rgb(r, g, b), 0.85)
            });
            let shown: Vec<Color32> = shown.collect();
            let brightest = shown.iter().map(|c| light(*c)).fold(0.0, f32::max);
            assert!(brightest > 0.3, "muted at {load}: {brightest:.2}");
            use crate::settings::{background::SIDEBAR_VEIL_BRIGHT, theme::GLASS_BRIGHT};
            for (fill, keeps) in [
                (p.bg_window, GLASS_BRIGHT),
                (p.bg_hover, GLASS_BRIGHT),
                (p.bg_sidebar, SIDEBAR_VEIL_BRIGHT),
            ] {
                let behind = shown.iter().map(|c| light(c.lerp_to_gamma(fill, keeps)));
                let behind = behind.fold(0.0, f32::max);
                for (name, color, least) in [
                    ("text", p.text, 7.0),
                    ("text_user", p.text_user, 7.0),
                    ("text_muted", p.text_muted, 4.5),
                    ("ok", p.ok, 4.5),
                    ("warn", p.warn, 4.5),
                ] {
                    let contrast = (light(color) + 0.05) / (behind + 0.05);
                    assert!(
                        contrast >= least,
                        "{name} at {load} on {fill:?}: {contrast:.2}"
                    );
                }
            }
        }
    }

    /// After baking: the still picture shown where effects are off.
    #[test]
    #[ignore = "writes the picture of the Circuit theme into assets/"]
    fn take_the_still_picture() {
        let picture = draw(&feed(0.35, 0), 4.0 / 3.0);
        let picture = image::DynamicImage::from(picture).into_rgb8();
        save(
            &picture.into(),
            &Path::new(ASSETS).join("backgrounds/circuit.webp"),
        );
    }

    /// Pictures to look at, in the folder `XADE_EFFECT_PICTURES`.
    #[test]
    #[ignore = "makes pictures to look at"]
    fn look_at_the_scene() {
        let dir = std::env::var("XADE_EFFECT_PICTURES").unwrap();
        for (name, load, providers) in [("calm", 0.3, 1), ("busy", 0.95, 3), ("all", 0.65, 6)] {
            let path = Path::new(&dir).join(format!("scene-{name}.png"));
            draw(&feed(load, providers), 1.5).save(path).unwrap();
        }
    }
}
