//! How long an effect takes the GPU, tried off screen before it is shown. The app waits for the
//! GPU to finish a frame, so an effect too heavy for this computer would make all of it lag.
//!
//! Runs on the loading thread, with a device of its own ([`gpu::own_device`]): work sent over the
//! app's from here would make wgpu fail when the window is resized meanwhile.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{pos2, Color32, Pos2, Rect, Vec2};
use eframe::egui_wgpu::wgpu;

use super::feed::Feed;
use super::gpu::{self, Pipeline};
use super::program::{Host, Pace};
use super::{Kind, Surface};

/// The most an effect may take of a frame, which has 16 ms at 60 fps.
const LIMIT: Duration = Duration::from_millis(8);
/// Over this, the background is drawn with fewer pixels.
const GOOD: Duration = Duration::from_millis(6);
/// The side of the square a try fills, over and over in one go until that takes `ENOUGH`: a GPU at
/// rest runs slowly, and only a longer try wakes it. Each go is at most about twice as long, so
/// the app's own frames never wait long behind one.
const SIDE: u32 = 512;
/// The same behind the app: about as many pixels to a point as a screen has. Squeezed into fewer, a
/// scene is all edges and small details, and looks more than twice as slow as it is.
const SIDE_BEHIND: u32 = 1536;
const ENOUGH: Duration = Duration::from_millis(4);
const MOST_TIMES: u32 = 256;
/// The best of these counts, as other work on the GPU only makes it look slower.
const TRIES: usize = 3;
/// A slow result is tried again, in case the computer was busy.
const ROUNDS: usize = 3;
const NO_ANSWER: Duration = Duration::from_secs(2);

/// How many pixels the background may be drawn with for the effect to fill `screen` (its points,
/// and the pixels in each) in time, or why it is too slow for this computer.
pub(super) fn try_on(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    format: wgpu::TextureFormat,
    pipeline: &Pipeline,
    on: &[Host],
    screen: (Vec2, f32),
) -> Result<f32, String> {
    let square = |side| {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("theme effect try"),
            size: wgpu::Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        texture.create_view(&wgpu::TextureViewDescriptor::default())
    };
    let has = |behind| on.iter().any(|h| (h.kind == Kind::Background) == behind);
    let views = [
        has(false).then(|| square(SIDE)),
        has(true).then(|| square(SIDE_BEHIND)),
    ];
    let (points, pixels_per_point) = screen;
    let full = points.x * points.y * pixels_per_point * pixels_per_point;
    let mut least = (Duration::MAX, Duration::ZERO);
    for round in 0..ROUNDS {
        if round > 0 {
            std::thread::sleep(Duration::from_millis(100));
        }
        let Some((rest, behind)) = cost(device, queue, pipeline, on, full, &views) else {
            return Err("the graphics card did not finish drawing it".into());
        };
        if rest + behind < least.0.saturating_add(least.1) {
            least = (rest, behind);
        }
        if rest + behind <= GOOD {
            break;
        }
    }
    let (rest, behind) = least;
    let fewest = gpu::least_pixels(points, pixels_per_point) / full;
    let left = GOOD.saturating_sub(rest).as_secs_f32();
    let share = (left / behind.as_secs_f32().max(1e-9)).clamp(fewest, 1.0);
    let all = rest + behind.mul_f32(share);
    tracing::debug!(?all, share, "tried the theme effect");
    if all <= LIMIT {
        return Ok(full * share);
    }
    Err(format!(
        "it is too slow for this computer: about {} ms of every frame, of at most {}",
        all.as_millis(),
        LIMIT.as_millis()
    ))
}

/// About how long filling a screen of `pixels` with it takes, and how long behind the app: `None` when the GPU never ended.
fn cost(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipeline: &Pipeline,
    on: &[Host],
    pixels: f32,
    views: &[Option<wgpu::TextureView>; 2],
) -> Option<(Duration, Duration)> {
    // All of them may run in the same frame.
    let (mut rest, mut behind) = (Duration::ZERO, Duration::ZERO);
    for host in on {
        let view = views[usize::from(host.kind == Kind::Background)].as_ref()?;
        let side = side(host.kind);
        let mut worst = Duration::ZERO;
        for part in [0.15, 0.4, 0.65, 0.9] {
            let time = match host.pace {
                Pace::Every { lasts, .. } => part * lasts,
                Pace::Always => part * 60.0,
            };
            let floats = scene(host.kind, time as f32);
            let go = |times| draw(device, queue, pipeline, view, &floats, times);
            let (mut times, mut took) = (1, go(1)?);
            while took < ENOUGH && times < MOST_TIMES {
                times *= 2;
                took = go(times)?;
            }
            for _ in 1..TRIES {
                took = took.min(go(times)?);
            }
            worst = worst.max(took / times);
        }
        let all = worst.mul_f32(share(host.kind) * pixels / side.pow(2) as f32);
        if host.kind == Kind::Background {
            behind += all;
        } else {
            rest += all;
        }
    }
    Some((rest, behind))
}

fn side(kind: Kind) -> u32 {
    if kind == Kind::Background {
        SIDE_BEHIND
    } else {
        SIDE
    }
}

/// How much of the screen an effect on `kind` fills at most.
fn share(kind: Kind) -> f32 {
    match kind {
        // It cannot be made wider.
        Kind::Sidebar => 0.4,
        // For each chart a column and where it lands, about 0.3 of a large screen. Two at once are
        // common; a third still fits between `GOOD` and `LIMIT`.
        Kind::Quota => 0.6,
        _ => 1.0,
    }
}

/// A screen with every kind of surface the host may have, squeezed into the square.
fn scene(kind: Kind, time: f32) -> [f32; gpu::FLOATS] {
    const WIDTH: f32 = 1440.0;
    let surface = |kind, min: Pos2, max: Pos2| Surface {
        kind,
        rect: Rect::from_min_max(min, max),
        radius: 8.0,
        active: true,
    };
    let host = surface(kind, Pos2::ZERO, pos2(WIDTH, WIDTH));
    let mut surfaces = vec![
        host,
        surface(Kind::Tab, pos2(300.0, 10.0), pos2(440.0, 40.0)),
        surface(Kind::Quota, pos2(1000.0, 8.0), pos2(1140.0, 36.0)),
        surface(Kind::Sidebar, pos2(12.0, 48.0), pos2(280.0, 1400.0)),
        surface(Kind::Project, pos2(20.0, 60.0), pos2(260.0, 90.0)),
        surface(Kind::Session, pos2(30.0, 100.0), pos2(260.0, 142.0)),
        surface(Kind::MessageBox, pos2(300.0, 1200.0), pos2(1420.0, 1300.0)),
        surface(Kind::StatusBar, pos2(0.0, 1410.0), pos2(WIDTH, WIDTH)),
    ];
    if kind == Kind::Background {
        surfaces.retain(|s| matches!(s.kind, Kind::Background | Kind::Sidebar));
    }
    if kind == Kind::Quota {
        // An effect there gets the chart, not all it may draw on.
        surfaces.remove(0);
    }
    let most = if kind == Kind::Background {
        0
    } else {
        super::MAX_SURFACES
    };
    for n in surfaces.len()..most {
        let y = 200.0 + 30.0 * n as f32;
        surfaces.push(surface(
            Kind::Message,
            pos2(400.0, y),
            pos2(1400.0, y + 20.0),
        ));
    }
    let colors = [Color32::RED, Color32::RED, Color32::WHITE, Color32::BLACK];
    let mut floats = gpu::uniforms(time, 1.0, colors, &host, &surfaces, &Feed::full());
    floats[2] = side(kind) as f32 / WIDTH;
    floats
}

/// How long drawing it `times` times on `view` took; `None` when it never ended.
fn draw(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipeline: &Pipeline,
    view: &wgpu::TextureView,
    floats: &[f32; gpu::FLOATS],
    times: u32,
) -> Option<Duration> {
    let bind_group = gpu::bind(device, queue, pipeline, floats);
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("theme effect try"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pipeline.draw(&mut pass, &bind_group, times);
    }
    let done = Arc::new(AtomicBool::new(false));
    let started = Instant::now();
    queue.submit([encoder.finish()]);
    let tell = Arc::clone(&done);
    queue.on_submitted_work_done(move || tell.store(true, Ordering::Release));
    while !done.load(Ordering::Acquire) {
        if started.elapsed() > NO_ANSWER || device.poll(wgpu::PollType::Poll).is_err() {
            return None;
        }
        std::thread::sleep(Duration::from_micros(10));
    }
    Some(started.elapsed())
}
