//! The wgpu side of effects: compiling one, and drawing it on a surface.

use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use eframe::egui::{self, Color32, Rect, Shape};
use eframe::egui_wgpu::{self, wgpu, Callback, CallbackResources, ScreenDescriptor};

use super::feed::{self, Feed};
use super::{Surface, MAX_SURFACES};

const SURFACE_FLOATS: usize = 8;
/// Floats before the surfaces: time to is_srgb, the host, four colors and the count.
const HEAD_FLOATS: usize = 4 + SURFACE_FLOATS + 4 * 4 + 4;
/// Where what `Feed` tells starts.
const FEED_AT: usize = HEAD_FLOATS + MAX_SURFACES * SURFACE_FLOATS;
pub(super) const FLOATS: usize = FEED_AT + feed::FLOATS;

pub(super) struct Pipeline {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// The logos, the board and the light of `harness.wgsl`.
    pictures: [Still; 3],
    format: wgpu::TextureFormat,
    behind: Behind,
    /// Most pixels to draw the background with, for the graphics card to keep up.
    pub(super) behind_pixels: f32,
}

/// The fewest pixels a slow computer may draw the background with, per point and in all, to be
/// enlarged: with fewer it would look blurred.
const LEAST_SCALE: f32 = 1.5;
const LEAST_PIXELS: f32 = 6_000_000.0;

/// How many pixels per point the background is drawn with on an app of `points`, in at most
/// `most` pixels.
pub(super) fn behind_scale(points: egui::Vec2, pixels_per_point: f32, most: f32) -> f32 {
    let area = (points.x * points.y).max(1.0);
    pixels_per_point.min((most / area).sqrt())
}

/// The fewest pixels the background may be drawn with on a screen.
pub(super) fn least_pixels(points: egui::Vec2, pixels_per_point: f32) -> f32 {
    let scale = pixels_per_point.min(LEAST_SCALE);
    (points.x * points.y * scale * scale).min(LEAST_PIXELS)
}

/// A picture an effect reads, as rows of RGBA. A copy shares them.
#[derive(Clone, Default)]
pub(super) struct Pixels {
    pub(super) size: [u32; 2],
    pub(super) rgba: Arc<Vec<u8>>,
}

impl Pixels {
    /// A dot nothing shows of, for an effect without that picture.
    fn or_dot(self) -> Self {
        if self.rgba.is_empty() {
            return Self {
                size: [1, 1],
                rgba: vec![0; 4].into(),
            };
        }
        self
    }
}

/// One on the graphics card, sent there by the first draw: only that has a queue it may use.
struct Still {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    unsent: Mutex<Option<Pixels>>,
}

impl Still {
    fn new(device: &wgpu::Device, pixels: Pixels) -> Self {
        let pixels = pixels.or_dot();
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("theme effect picture"),
            size: extent(pixels.size),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        Self {
            view: texture.create_view(&wgpu::TextureViewDescriptor::default()),
            texture,
            unsent: Mutex::new(Some(pixels)),
        }
    }

    fn view(&self, queue: &wgpu::Queue) -> &wgpu::TextureView {
        let mut unsent = self.unsent.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(Pixels { size, rgba }) = unsent.take() {
            queue.write_texture(
                self.texture.as_image_copy(),
                &rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size[0] * 4),
                    rows_per_image: None,
                },
                extent(size),
            );
        }
        &self.view
    }
}

fn extent([width, height]: [u32; 2]) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    }
}

/// Draws an effect behind the app once, for every region to copy its part.
struct Behind {
    copy: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    picture: Mutex<Option<Picture>>,
}

struct Picture {
    view: wgpu::TextureView,
    size: [u32; 2],
    /// What it was drawn with; the same again needs no drawing.
    floats: [f32; FLOATS],
}

impl Behind {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("theme effect behind"),
            source: wgpu::ShaderSource::Wgsl(include_str!("behind.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("theme effect behind"),
            entries: &[entry(0, UNIFORM), entry(1, TEXTURE), entry(2, SAMPLER)],
        });
        Self {
            copy: pipeline(device, &shader, ["vs", "fs"], &layout, format),
            layout,
            sampler: smooth(device),
            picture: Mutex::default(),
        }
    }
}

const UNIFORM: wgpu::BindingType = wgpu::BindingType::Buffer {
    ty: wgpu::BufferBindingType::Uniform,
    has_dynamic_offset: false,
    min_binding_size: None,
};

const TEXTURE: wgpu::BindingType = wgpu::BindingType::Texture {
    sample_type: wgpu::TextureSampleType::Float { filterable: true },
    view_dimension: wgpu::TextureViewDimension::D2,
    multisampled: false,
};
const SAMPLER: wgpu::BindingType = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);

fn entry(binding: u32, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty,
        count: None,
    }
}

fn smooth(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    })
}

fn uniform_buffer(device: &wgpu::Device, queue: &wgpu::Queue, floats: &[f32]) -> wgpu::Buffer {
    let bytes: Vec<u8> = floats.iter().flat_map(|f| f.to_ne_bytes()).collect();
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("theme effect"),
        size: bytes.len() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&buffer, 0, &bytes);
    buffer
}

impl Pipeline {
    pub(super) fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        bind_group: &wgpu::BindGroup,
        times: u32,
    ) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.draw(0..3, 0..times);
    }
}

/// What one draw with `floats` needs.
pub(super) fn bind(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipeline: &Pipeline,
    floats: &[f32; FLOATS],
) -> wgpu::BindGroup {
    let buffer = uniform_buffer(device, queue, floats);
    let [logos, board, light] = &pipeline.pictures;
    let resources = [
        buffer.as_entire_binding(),
        wgpu::BindingResource::Sampler(&pipeline.sampler),
        wgpu::BindingResource::TextureView(logos.view(queue)),
        wgpu::BindingResource::TextureView(board.view(queue)),
        wgpu::BindingResource::TextureView(light.view(queue)),
    ];
    let entries: Vec<_> = (0..)
        .zip(resources)
        .map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("theme effect"),
        layout: &pipeline.layout,
        entries: &entries,
    })
}

fn pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    [vertex, fragment]: [&str; 2],
    layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("theme effect"),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("theme effect"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(vertex),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fragment),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// Blocking: compiles `wgsl`, checked before, to be drawn with `pictures`: the logos, the board and
/// the light.
pub(super) fn compile(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    wgsl: &str,
    pictures: [Pixels; 3],
) -> Result<Pipeline, String> {
    let scopes = [
        wgpu::ErrorFilter::Validation,
        wgpu::ErrorFilter::Internal,
        wgpu::ErrorFilter::OutOfMemory,
    ]
    .map(|filter| device.push_error_scope(filter));
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("theme effect"),
        source: wgpu::ShaderSource::Wgsl(wgsl.into()),
    });
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("theme effect"),
        entries: &[
            entry(0, UNIFORM),
            entry(1, SAMPLER),
            entry(2, TEXTURE),
            entry(3, TEXTURE),
            entry(4, TEXTURE),
        ],
    });
    let made = pipeline(device, &shader, ["_fx_vs", "_fx_fs"], &layout, format);
    let behind = Behind::new(device, format);
    let pictures = pictures.map(|pixels| Still::new(device, pixels));
    let mut failure = None;
    for scope in scopes.into_iter().rev() {
        failure = failure.or(crate::chat::vessel::scope_failure(scope.pop(), || {
            // Never waiting in the driver, where the UI thread could get stuck behind it.
            std::thread::sleep(std::time::Duration::from_millis(1));
            device.poll(wgpu::PollType::Poll).is_ok()
        }));
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(Pipeline {
            pipeline: made,
            layout,
            sampler: smooth(device),
            pictures,
            format,
            behind,
            behind_pixels: f32::INFINITY,
        }),
    }
}

/// Whether a second device leaves the app's alone. With OpenGL all devices draw in one context, and
/// closing one deletes the vertex array bound for all: nothing of the app would be drawn again.
pub(super) fn may_open_another(backend: wgpu::Backend) -> Result<(), String> {
    if backend == wgpu::Backend::Gl {
        return Err("it needs Vulkan, and this computer draws with OpenGL".into());
    }
    Ok(())
}

/// Another connection to the graphics card, for work of our own. wgpu fails to set up the window's
/// surface while any thread sends work over the same one, so only the UI thread may submit to the
/// app's. Compiling for it is fine anywhere: that submits nothing, and error scopes are per thread.
pub(super) fn own_device(
    adapter: &wgpu::Adapter,
    like: &wgpu::Device,
) -> Result<(wgpu::Device, wgpu::Queue), String> {
    may_open_another(adapter.get_info().backend)?;
    let descriptor = wgpu::DeviceDescriptor {
        label: Some("theme effect try"),
        required_features: like.features(),
        required_limits: like.limits(),
        ..Default::default()
    };
    let mut asked = std::pin::pin!(adapter.request_device(&descriptor));
    // Ready at once outside a browser.
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    match asked.as_mut().poll(&mut context) {
        std::task::Poll::Ready(Ok((device, queue))) => {
            device.on_uncaptured_error(Arc::new(|error: wgpu::Error| {
                tracing::warn!(%error, "trying the theme effect failed");
            }));
            Ok((device, queue))
        }
        std::task::Poll::Ready(Err(error)) => Err(error.to_string()),
        std::task::Poll::Pending => Err("the graphics card did not answer".into()),
    }
}

struct Draw {
    pipeline: Arc<Pipeline>,
    floats: [f32; FLOATS],
    bind_group: OnceLock<wgpu::BindGroup>,
}

impl egui_wgpu::CallbackTrait for Draw {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        _resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let mut floats = self.floats;
        floats[2] = screen.pixels_per_point;
        floats[3] = if self.pipeline.format.is_srgb() {
            1.0
        } else {
            0.0
        };
        let _ = self
            .bind_group
            .set(bind(device, queue, &self.pipeline, &floats));
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::epaint::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        _resources: &CallbackResources,
    ) {
        if let Some(bind_group) = self.bind_group.get() {
            self.pipeline.draw(pass, bind_group, 1);
        }
    }
}

/// The part of the background on `region`.
struct DrawBehind {
    pipeline: Arc<Pipeline>,
    /// For the whole background, whatever the region.
    floats: [f32; FLOATS],
    span: egui::Vec2,
    region: Rect,
    radius: f32,
    fade: f32,
    bind_group: OnceLock<wgpu::BindGroup>,
}

impl egui_wgpu::CallbackTrait for DrawBehind {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &ScreenDescriptor,
        encoder: &mut wgpu::CommandEncoder,
        _resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Pipeline { format, behind, .. } = &*self.pipeline;
        let most = device.limits().max_texture_dimension_2d;
        let scale = behind_scale(
            self.span,
            screen.pixels_per_point,
            self.pipeline.behind_pixels,
        )
        .min(most as f32 / self.span.max_elem().max(1.0));
        let size = [self.span.x, self.span.y].map(|s| ((s * scale).ceil() as u32).clamp(1, most));
        let mut floats = self.floats;
        floats[2] = scale;
        floats[3] = if format.is_srgb() { 1.0 } else { 0.0 };
        let mut picture = behind
            .picture
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let kept = picture.take().filter(|p| p.size == size);
        let fresh = kept.as_ref().is_some_and(|p| p.floats == floats);
        let view = kept.map_or_else(
            || {
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("theme effect behind"),
                    size: wgpu::Extent3d {
                        width: size[0],
                        height: size[1],
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: *format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                texture.create_view(&wgpu::TextureViewDescriptor::default())
            },
            |p| p.view,
        );
        if !fresh {
            let bind_group = bind(device, queue, &self.pipeline, &floats);
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("theme effect behind"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            self.pipeline.draw(&mut pass, &bind_group, 1);
        }
        // In the order of `Part`, and as long.
        let Rect { min, max } = self.region;
        let part = [
            min.x,
            min.y,
            max.x,
            max.y,
            size[0] as f32 / scale,
            size[1] as f32 / scale,
            self.radius,
            screen.pixels_per_point,
            self.fade,
            0.0,
        ];
        let buffer = uniform_buffer(device, queue, &part);
        let _ = self
            .bind_group
            .set(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("theme effect behind"),
                layout: &behind.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&behind.sampler),
                    },
                ],
            }));
        *picture = Some(Picture { view, size, floats });
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::epaint::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        _resources: &CallbackResources,
    ) {
        if let Some(bind_group) = self.bind_group.get() {
            pass.set_pipeline(&self.pipeline.behind.copy);
            pass.set_bind_group(0, bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

fn color(color: Color32) -> [f32; 4] {
    color.to_srgba_unmultiplied().map(|c| f32::from(c) / 255.0)
}

fn floats_of(s: &Surface) -> [f32; SURFACE_FLOATS] {
    let active = if s.active { 1.0 } else { 0.0 };
    let Rect { min, max } = s.rect;
    [
        min.x,
        min.y,
        max.x,
        max.y,
        s.kind.code(),
        active,
        s.radius,
        0.0,
    ]
}

/// The uniforms, in the order of `_FxUniforms`; `prepare` fills in the two the screen decides.
pub(super) fn uniforms(
    time: f32,
    cycle: f32,
    colors: [Color32; 4],
    host: &Surface,
    surfaces: &[Surface],
    feed: &Feed,
) -> [f32; FLOATS] {
    let surfaces = &surfaces[..surfaces.len().min(MAX_SURFACES)];
    let head = [time, cycle, 1.0, 0.0]
        .into_iter()
        .chain(floats_of(host))
        .chain(colors.into_iter().flat_map(color))
        .chain([surfaces.len() as f32, feed.core_count(), 0.0, 0.0]);
    let mut floats = [0.0; FLOATS];
    for (to, from) in floats
        .iter_mut()
        .zip(head.chain(surfaces.iter().flat_map(floats_of)))
    {
        *to = from;
    }
    floats[FEED_AT..].copy_from_slice(&feed.floats());
    floats
}

/// The shape that draws the effect on the surface `host`, with `floats` from [`uniforms`].
pub(super) fn shape(pipeline: &Arc<Pipeline>, host: Rect, floats: [f32; FLOATS]) -> Shape {
    Shape::Callback(Callback::new_paint_callback(
        host,
        Draw {
            pipeline: Arc::clone(pipeline),
            floats,
            bind_group: OnceLock::new(),
        },
    ))
}

/// The shape that draws the part of the background on `region`, of an app as large as `span`.
pub(super) fn shape_behind(
    pipeline: &Arc<Pipeline>,
    span: egui::Vec2,
    region: Rect,
    radius: f32,
    fade: f32,
    floats: [f32; FLOATS],
) -> Shape {
    Shape::Callback(Callback::new_paint_callback(
        region,
        DrawBehind {
            pipeline: Arc::clone(pipeline),
            floats,
            span,
            region,
            radius,
            fade,
            bind_group: OnceLock::new(),
        },
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_uniforms_match_the_shader() {
        let source =
            super::super::program::load("builtin:blood", std::path::Path::new("")).unwrap();
        let module = wgpu::naga::front::wgsl::parse_str(&source.wgsl).unwrap();
        let members = module
            .types
            .iter()
            .find_map(|(_, ty)| match &ty.inner {
                wgpu::naga::TypeInner::Struct { members, span }
                    if ty.name.as_deref() == Some("_FxUniforms") =>
                {
                    assert_eq!(*span as usize, FLOATS * 4);
                    Some(members.clone())
                }
                _ => None,
            })
            .unwrap();
        let offset = |name: &str| {
            let member = members.iter().find(|m| m.name.as_deref() == Some(name));
            member.unwrap().offset as usize / 4
        };
        assert_eq!((offset("pixels_per_point"), offset("is_srgb")), (2, 3));
        assert_eq!((offset("host"), offset("accent")), (4, 12));
        assert_eq!(offset("count"), 28);
        assert_eq!(offset("surfaces"), HEAD_FLOATS);
        assert_eq!((offset("load"), offset("flow")), (FEED_AT, FEED_AT + 4));
        assert_eq!(offset("_fx_cores"), FEED_AT + 8);
        assert_eq!(offset("providers"), FEED_AT + 8 + 64);
    }
}
