//! Child-side offscreen renderer for the Phase 0 spike.
//!
//! The child owns the wgpu device and speaks only the binary protocol on stdout. All diagnostics go
//! to stderr. It uses fullscreen fragment passes only, with ping-pong `rgba32uint` state, so every
//! code path works under `Limits::downlevel_webgl2_defaults()`.

use std::str::FromStr;

use wgpu::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
    BindGroupLayoutEntry, BindingType, Buffer, BufferAsyncError, BufferBindingType,
    BufferDescriptor, BufferUsages, Color, ColorTargetState, ColorWrites, CommandEncoder,
    CommandEncoderDescriptor, Device, DeviceDescriptor, DeviceType, Extent3d, Features,
    FragmentState, Instance, InstanceDescriptor, Limits, LoadOp, MapMode, MultisampleState,
    Operations, PipelineLayout, PipelineLayoutDescriptor, PollType, PrimitiveState, Queue,
    RenderPassColorAttachment, RenderPassDescriptor, RenderPipeline, RenderPipelineDescriptor,
    RequestAdapterOptions, ShaderModule, ShaderModuleDescriptor, ShaderSource, ShaderStages,
    StoreOp, TexelCopyBufferInfo, TexelCopyBufferLayout, Texture, TextureDescriptor,
    TextureDimension, TextureFormat, TextureSampleType, TextureUsages, TextureView,
    TextureViewDescriptor, TextureViewDimension, VertexState,
};

use crate::protocol::{write_frame, FrameReq, Hello, ProtocolError};
use crate::SandboxError;

const RIPPLE_STATE_SIZE: u32 = 256;
const MAX_FRAME_WIDTH: u32 = 1280;
const MAX_FRAME_HEIGHT: u32 = 720;
const UNIFORM_BYTES: usize = 16;
const STATE_FORMAT: TextureFormat = TextureFormat::Rgba32Uint;
const OUTPUT_FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;

const RIPPLE_WGSL: &str = r#"
struct VOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    var v: VOut;
    v.pos = vec4f(p * 2.0 - 1.0, 0.0, 1.0);
    v.uv = p;
    return v;
}

@group(0) @binding(0) var prev_t: texture_2d<u32>;

fn prev_at(c: vec2i) -> vec4f {
    return bitcast<vec4f>(textureLoad(prev_t, clamp(c, vec2i(0), vec2i(255)), 0));
}

fn step(c: vec2i) -> vec4f {
    let a = prev_at(c);
    let n = (prev_at(c + vec2i(1, 0)).x
        + prev_at(c - vec2i(1, 0)).x
        + prev_at(c + vec2i(0, 1)).x
        + prev_at(c - vec2i(0, 1)).x) * 0.5
        - a.y;
    var h = n * 0.99;
    if (all(c == vec2i(128))) {
        h = 1.0;
    }
    return vec4f(h, a.x, a.z + 0.0001, 1.0);
}

@fragment
fn fs_step(@builtin(position) p: vec4f) -> @location(0) vec4u {
    return bitcast<vec4u>(step(vec2i(p.xy)));
}

fn sample_state(uv: vec2f) -> vec4f {
    let q = uv * 256.0 - 0.5;
    let i = vec2i(floor(q));
    let f = fract(q);
    return mix(
        mix(prev_at(i), prev_at(i + vec2i(1, 0)), f.x),
        mix(prev_at(i + vec2i(0, 1)), prev_at(i + vec2i(1, 1)), f.x),
        f.y,
    );
}

@fragment
fn fs_img(in: VOut) -> @location(0) vec4f {
    let s = sample_state(in.uv);
    return vec4f(s.x * 0.5 + 0.5, s.z, 0.5, 1.0);
}
"#;

const RAYMARCH_WGSL: &str = r#"
struct Uniforms {
    time: f32,
    frame: f32,
    pad0: f32,
    pad1: f32,
};

@group(0) @binding(0) var<uniform> u: Uniforms;

struct VOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    var v: VOut;
    v.pos = vec4f(p * 2.0 - 1.0, 0.0, 1.0);
    v.uv = p;
    return v;
}

fn scene(p: vec3f) -> f32 {
    let a = length(p - vec3f(0.0, 0.55, 0.0)) - 0.55;
    let b = length(p - vec3f(0.95, 0.25, -0.25)) - 0.35;
    let c = length(p + vec3f(0.9, 0.05, 0.35)) - 0.4;
    let ground = p.y + 0.55;
    return min(min(a, b), min(c, ground));
}

fn calc_normal(p: vec3f) -> vec3f {
    let eps = 0.002;
    return normalize(
        vec3f(1.0, -1.0, -1.0) * scene(p + vec3f(1.0, -1.0, -1.0) * eps)
        + vec3f(-1.0, -1.0, 1.0) * scene(p + vec3f(-1.0, -1.0, 1.0) * eps)
        + vec3f(-1.0, 1.0, -1.0) * scene(p + vec3f(-1.0, 1.0, -1.0) * eps)
        + vec3f(1.0, 1.0, 1.0) * scene(p + vec3f(1.0, 1.0, 1.0) * eps)
    );
}

@fragment
fn fs_img(in: VOut) -> @location(0) vec4f {
    let uv = (in.uv * 2.0 - 1.0) * vec2f(1.7777778, 1.0);
    let angle = u.time * 0.35;
    let ro = vec3f(sin(angle) * 3.2, 1.0, cos(angle) * 3.2);
    let focus = vec3f(0.0, 0.35, 0.0);
    let forward = normalize(focus - ro);
    let right = normalize(cross(forward, vec3f(0.0, 1.0, 0.0)));
    let up = cross(right, forward);
    let rd = normalize(forward * 1.6 + right * uv.x + up * uv.y);

    var t = 0.0;
    var hit = 0.0;
    for (var i = 0; i < 64; i = i + 1) {
        let p = ro + rd * t;
        let d = scene(p);
        if (d < 0.001) {
            hit = 1.0;
            break;
        }
        t = t + d;
        if (t > 24.0) {
            break;
        }
    }

    let p = ro + rd * t;
    var shade = 0.04;
    if (hit > 0.5) {
        let n = calc_normal(p);
        let light = normalize(vec3f(0.6, 0.9, 0.4));
        let diffuse = max(dot(n, light), 0.0);
        let rim = pow(1.0 - max(dot(n, -rd), 0.0), 3.0);
        shade = 0.15 + 0.8 * diffuse + 0.25 * rim;
    }
    return vec4f(shade * 0.95, shade * 0.8, shade * 0.65, 1.0);
}
"#;

const ENDLESS_WGSL: &str = r#"
struct Uniforms {
    time: f32,
    frame: f32,
    pad0: f32,
    pad1: f32,
};

@group(0) @binding(0) var<uniform> u: Uniforms;

struct VOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    var v: VOut;
    v.pos = vec4f(p * 2.0 - 1.0, 0.0, 1.0);
    v.uv = p;
    return v;
}

@fragment
fn fs_img(in: VOut) -> @location(0) vec4f {
    var v = in.uv;
    loop {
        v = fract(v + vec2f(0.01, 0.02));
        if (v.x < u.pad0) {
            break;
        }
    }
    return vec4f(v, 0.0, 1.0);
}
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpikeShader {
    Ripple,
    Raymarch,
    Endless,
}

impl SpikeShader {
    pub const ALL: [Self; 3] = [Self::Ripple, Self::Raymarch, Self::Endless];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ripple => "ripple",
            Self::Raymarch => "raymarch",
            Self::Endless => "endless",
        }
    }
}

impl FromStr for SpikeShader {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "ripple" => Ok(Self::Ripple),
            "raymarch" => Ok(Self::Raymarch),
            "endless" => Ok(Self::Endless),
            other => Err(format!(
                "unknown spike shader '{other}' (expected ripple, raymarch or endless)"
            )),
        }
    }
}

/// Runs the child loop: initialize GPU, send [`Hello`], then answer frame requests until stdin EOF.
pub fn run_child(kind: SpikeShader) -> Result<(), SandboxError> {
    let (adapter, device, queue) = pollster::block_on(create_device())?;
    let info = adapter.get_info();
    if kind == SpikeShader::Endless && !endless_allowed_for_device(info.device_type) {
        return Err(SandboxError::Wgpu(format!(
            "refusing to run the endless shader on non-CPU adapter '{}' ({:?})",
            info.name, info.device_type
        )));
    }
    let hello = hello_from_adapter(info);

    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let stdout = std::io::stdout();
    let mut output = stdout.lock();

    hello.write_to(&mut output)?;
    let mut renderer = None;
    while let Some(req) = FrameReq::read_from(&mut input)? {
        validate_request_size(req)?;
        if renderer.is_none() {
            renderer = Some(Renderer::new(kind, &device)?);
        }
        let rgba = renderer
            .as_mut()
            .ok_or_else(|| SandboxError::Wgpu("renderer was not initialized".into()))?
            .render(&device, &queue, req)?;
        write_frame(&mut output, req, &rgba)?;
    }
    Ok(())
}

/// The endless shader is allowed only on a CPU adapter (e.g. llvmpipe / WARP).
fn endless_allowed_for_device(device_type: DeviceType) -> bool {
    device_type == DeviceType::Cpu
}

/// Validates child request dimensions and checked RGBA length arithmetic.
fn validate_request_size(req: FrameReq) -> Result<(), ProtocolError> {
    if req.width == 0 || req.height == 0 {
        return Err(ProtocolError::InvalidDimensions);
    }
    if req.width > MAX_FRAME_WIDTH || req.height > MAX_FRAME_HEIGHT {
        return Err(ProtocolError::DimensionsTooLarge {
            width: req.width,
            height: req.height,
            max_width: MAX_FRAME_WIDTH,
            max_height: MAX_FRAME_HEIGHT,
        });
    }
    req.expected_len().map(|_| ())
}

async fn create_device() -> Result<(wgpu::Adapter, Device, Queue), SandboxError> {
    let instance = Instance::new(InstanceDescriptor::new_without_display_handle());
    let mut failures = Vec::new();
    for force_fallback in [false, true] {
        let options = RequestAdapterOptions {
            force_fallback_adapter: force_fallback,
            ..Default::default()
        };
        let adapter = match instance.request_adapter(&options).await {
            Ok(adapter) => adapter,
            Err(e) => {
                failures.push(format!("force_fallback={force_fallback} adapter: {e}"));
                continue;
            }
        };
        let descriptor = DeviceDescriptor {
            label: Some("xade-sandbox-phase0"),
            required_features: Features::empty(),
            required_limits: Limits::downlevel_webgl2_defaults(),
            ..Default::default()
        };
        match adapter.request_device(&descriptor).await {
            Ok((device, queue)) => return Ok((adapter, device, queue)),
            Err(e) => failures.push(format!("force_fallback={force_fallback} device: {e}")),
        }
    }
    Err(SandboxError::Wgpu(format!(
        "no usable adapter ({}): {}",
        if cfg!(target_os = "linux") {
            "default and force_fallback tried; parent may retry with LIBGL_ALWAYS_SOFTWARE=1"
        } else {
            "default and force_fallback tried"
        },
        failures.join("; ")
    )))
}

fn hello_from_adapter(info: wgpu::AdapterInfo) -> Hello {
    let driver = match (info.driver.as_str(), info.driver_info.as_str()) {
        ("", "") => String::new(),
        ("", detail) => detail.to_owned(),
        (name, "") => name.to_owned(),
        (name, detail) => format!("{name} ({detail})"),
    };
    let device_type = match info.device_type {
        DeviceType::Other => "Other",
        DeviceType::IntegratedGpu => "IntegratedGpu",
        DeviceType::DiscreteGpu => "DiscreteGpu",
        DeviceType::VirtualGpu => "VirtualGpu",
        DeviceType::Cpu => "Cpu",
    };
    Hello {
        name: info.name,
        backend: info.backend.to_string(),
        device_type: device_type.to_owned(),
        driver,
    }
}

struct Renderer {
    kind: Kind,
    output: Option<OutputTarget>,
}

enum Kind {
    Ripple(Box<RippleRenderer>),
    Raymarch(UniformRenderer),
    Endless(UniformRenderer),
}

struct RippleRenderer {
    step_pipeline: RenderPipeline,
    display_pipeline: RenderPipeline,
    _state_textures: [Texture; 2],
    state_views: [TextureView; 2],
    bind_groups: [BindGroup; 2],
    current: usize,
}

struct UniformRenderer {
    pipeline: RenderPipeline,
    _uniform: Buffer,
    bind_group: BindGroup,
}

struct OutputTarget {
    texture: Texture,
    view: TextureView,
    readback: Buffer,
    width: u32,
    height: u32,
    bytes_per_row: u32,
    rgba_len: usize,
}

impl Renderer {
    fn new(kind: SpikeShader, device: &Device) -> Result<Self, SandboxError> {
        let kind = match kind {
            SpikeShader::Ripple => Kind::Ripple(Box::new(RippleRenderer::new(device))),
            SpikeShader::Raymarch => {
                Kind::Raymarch(uniform_renderer(device, "raymarch", RAYMARCH_WGSL))
            }
            SpikeShader::Endless => {
                Kind::Endless(uniform_renderer(device, "endless", ENDLESS_WGSL))
            }
        };
        Ok(Self { kind, output: None })
    }

    fn render(
        &mut self,
        device: &Device,
        queue: &Queue,
        req: FrameReq,
    ) -> Result<Vec<u8>, SandboxError> {
        let rgba_len = req.expected_len()?;
        self.ensure_output(device, req, rgba_len)?;
        let output = self
            .output
            .as_ref()
            .ok_or_else(|| SandboxError::Wgpu("output target was not created".into()))?;
        match &mut self.kind {
            Kind::Ripple(ripple) => ripple.render(device, queue, output, req.frame),
            Kind::Raymarch(raymarch) => raymarch.render(device, queue, output, req.frame),
            Kind::Endless(endless) => endless.render(device, queue, output, req.frame),
        }
    }

    fn ensure_output(
        &mut self,
        device: &Device,
        req: FrameReq,
        rgba_len: usize,
    ) -> Result<(), SandboxError> {
        if let Some(output) = &self.output {
            if output.width == req.width && output.height == req.height {
                return Ok(());
            }
        }
        let row_bytes = req
            .width
            .checked_mul(4)
            .ok_or_else(|| SandboxError::Wgpu(format!("width {} overflows a row", req.width)))?;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let bytes_per_row = row_bytes
            .checked_add(align - 1)
            .map(|value| value / align * align)
            .ok_or_else(|| {
                SandboxError::Wgpu(format!("width {} overflows row padding", req.width))
            })?;
        let buffer_size = u64::from(bytes_per_row)
            .checked_mul(u64::from(req.height))
            .ok_or_else(|| SandboxError::Wgpu("readback buffer size overflow".into()))?;
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("sandbox-output"),
            size: Extent3d {
                width: req.width,
                height: req.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: OUTPUT_FORMAT,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&TextureViewDescriptor::default());
        let readback = device.create_buffer(&BufferDescriptor {
            label: Some("sandbox-readback"),
            size: buffer_size,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        self.output = Some(OutputTarget {
            texture,
            view,
            readback,
            width: req.width,
            height: req.height,
            bytes_per_row,
            rgba_len,
        });
        Ok(())
    }
}

impl RippleRenderer {
    fn new(device: &Device) -> Self {
        let module = shader_module(device, "ripple", RIPPLE_WGSL);
        let (texture_bgl, layout) = texture_pipeline_layout(device);
        let step_pipeline = make_pipeline(
            device,
            &module,
            &layout,
            "fs_step",
            STATE_FORMAT,
            "ripple-step",
        );
        let display_pipeline = make_pipeline(
            device,
            &module,
            &layout,
            "fs_img",
            OUTPUT_FORMAT,
            "ripple-display",
        );
        let state_textures = [
            state_texture(device, "sandbox-state-0"),
            state_texture(device, "sandbox-state-1"),
        ];
        let state_views = [
            state_textures[0].create_view(&TextureViewDescriptor::default()),
            state_textures[1].create_view(&TextureViewDescriptor::default()),
        ];
        let bind_groups = [
            texture_bind_group(device, &texture_bgl, &state_views[0]),
            texture_bind_group(device, &texture_bgl, &state_views[1]),
        ];
        Self {
            step_pipeline,
            display_pipeline,
            _state_textures: state_textures,
            state_views,
            bind_groups,
            current: 0,
        }
    }

    fn render(
        &mut self,
        device: &Device,
        queue: &Queue,
        output: &OutputTarget,
        _frame: u32,
    ) -> Result<Vec<u8>, SandboxError> {
        let next = 1 - self.current;
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("ripple"),
        });
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("ripple-step"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &self.state_views[next],
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.step_pipeline);
            pass.set_bind_group(0, &self.bind_groups[self.current], &[]);
            pass.draw(0..3, 0..1);
        }
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("ripple-display"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &output.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.display_pipeline);
            pass.set_bind_group(0, &self.bind_groups[next], &[]);
            pass.draw(0..3, 0..1);
        }
        self.current = next;
        finish_read(device, queue, output, encoder)
    }
}

impl UniformRenderer {
    fn render(
        &self,
        device: &Device,
        queue: &Queue,
        output: &OutputTarget,
        frame: u32,
    ) -> Result<Vec<u8>, SandboxError> {
        let time = frame as f32 * (1.0 / 60.0);
        let mut uniform = [0u8; UNIFORM_BYTES];
        uniform[0..4].copy_from_slice(&time.to_le_bytes());
        uniform[4..8].copy_from_slice(&(frame as f32).to_le_bytes());
        queue.write_buffer(&self._uniform, 0, &uniform);
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("uniform-frame"),
        });
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("uniform-display"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &output.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        finish_read(device, queue, output, encoder)
    }
}

fn uniform_renderer(device: &Device, label: &str, source: &str) -> UniformRenderer {
    let module = shader_module(device, label, source);
    let (uniform_bgl, layout) = uniform_pipeline_layout(device);
    let pipeline = make_pipeline(device, &module, &layout, "fs_img", OUTPUT_FORMAT, label);
    let uniform = device.create_buffer(&BufferDescriptor {
        label: Some("sandbox-uniform"),
        size: UNIFORM_BYTES as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group = uniform_bind_group(device, &uniform_bgl, &uniform);
    UniformRenderer {
        pipeline,
        _uniform: uniform,
        bind_group,
    }
}

fn finish_read(
    device: &Device,
    queue: &Queue,
    output: &OutputTarget,
    mut encoder: CommandEncoder,
) -> Result<Vec<u8>, SandboxError> {
    encoder.copy_texture_to_buffer(
        output.texture.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &output.readback,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(output.bytes_per_row),
                rows_per_image: None,
            },
        },
        Extent3d {
            width: output.width,
            height: output.height,
            depth_or_array_layers: 1,
        },
    );
    let _submission = queue.submit(Some(encoder.finish()));
    read_back(device, output)
}

fn read_back(device: &Device, output: &OutputTarget) -> Result<Vec<u8>, SandboxError> {
    let (tx, rx) = std::sync::mpsc::channel();
    output.readback.slice(..).map_async(
        MapMode::Read,
        move |result: Result<(), BufferAsyncError>| {
            let _ = tx.send(result);
        },
    );
    device
        .poll(PollType::wait_indefinitely())
        .map_err(|e| SandboxError::Wgpu(format!("device poll failed: {e}")))?;
    let map_result = rx
        .recv()
        .map_err(|_| SandboxError::Wgpu("readback map callback dropped".into()))?;
    map_result.map_err(|e| SandboxError::Wgpu(format!("readback map failed: {e:?}")))?;

    let mapped = output
        .readback
        .slice(..)
        .get_mapped_range()
        .map_err(|e| SandboxError::Wgpu(format!("get_mapped_range failed: {e:?}")))?;
    let row_bytes = output.width as usize * 4;
    let padded_row = output.bytes_per_row as usize;
    let mut rgba = vec![0u8; output.rgba_len];
    for y in 0..output.height as usize {
        let src = y * padded_row;
        let dst = y * row_bytes;
        rgba[dst..dst + row_bytes].copy_from_slice(&mapped[src..src + row_bytes]);
    }
    drop(mapped);
    output.readback.unmap();
    Ok(rgba)
}

fn shader_module(device: &Device, label: &str, source: &str) -> ShaderModule {
    device.create_shader_module(ShaderModuleDescriptor {
        label: Some(label),
        source: ShaderSource::Wgsl(source.into()),
    })
}

fn state_texture(device: &Device, label: &str) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d {
            width: RIPPLE_STATE_SIZE,
            height: RIPPLE_STATE_SIZE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: STATE_FORMAT,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

fn texture_pipeline_layout(device: &Device) -> (BindGroupLayout, PipelineLayout) {
    let entries = [BindGroupLayoutEntry {
        binding: 0,
        visibility: ShaderStages::FRAGMENT,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Uint,
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }];
    let bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("sandbox-texture-bgl"),
        entries: &entries,
    });
    let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("sandbox-texture-layout"),
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });
    (bgl, layout)
}

fn uniform_pipeline_layout(device: &Device) -> (BindGroupLayout, PipelineLayout) {
    let entries = [BindGroupLayoutEntry {
        binding: 0,
        visibility: ShaderStages::FRAGMENT,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }];
    let bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("sandbox-uniform-bgl"),
        entries: &entries,
    });
    let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("sandbox-uniform-layout"),
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });
    (bgl, layout)
}

fn texture_bind_group(device: &Device, layout: &BindGroupLayout, view: &TextureView) -> BindGroup {
    let entries = [BindGroupEntry {
        binding: 0,
        resource: wgpu::BindingResource::TextureView(view),
    }];
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("sandbox-texture-bg"),
        layout,
        entries: &entries,
    })
}

fn uniform_bind_group(device: &Device, layout: &BindGroupLayout, buffer: &Buffer) -> BindGroup {
    let entries = [BindGroupEntry {
        binding: 0,
        resource: buffer.as_entire_binding(),
    }];
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("sandbox-uniform-bg"),
        layout,
        entries: &entries,
    })
}

fn make_pipeline(
    device: &Device,
    module: &ShaderModule,
    layout: &PipelineLayout,
    fragment_entry: &str,
    format: TextureFormat,
    label: &str,
) -> RenderPipeline {
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: VertexState {
            module,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: PrimitiveState::default(),
        depth_stencil: None,
        multisample: MultisampleState::default(),
        fragment: Some(FragmentState {
            module,
            entry_point: Some(fragment_entry),
            compilation_options: Default::default(),
            targets: &[Some(ColorTargetState {
                format,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endless_requires_cpu_adapter() {
        assert!(endless_allowed_for_device(DeviceType::Cpu));
        assert!(!endless_allowed_for_device(DeviceType::Other));
        assert!(!endless_allowed_for_device(DeviceType::IntegratedGpu));
        assert!(!endless_allowed_for_device(DeviceType::DiscreteGpu));
        assert!(!endless_allowed_for_device(DeviceType::VirtualGpu));
    }

    #[test]
    fn request_size_validation() -> Result<(), Box<dyn std::error::Error>> {
        validate_request_size(FrameReq::new(1280, 720, 0))?;
        assert!(matches!(
            validate_request_size(FrameReq::new(0, 1, 0)),
            Err(ProtocolError::InvalidDimensions)
        ));
        assert!(matches!(
            validate_request_size(FrameReq::new(1, 0, 0)),
            Err(ProtocolError::InvalidDimensions)
        ));
        assert!(matches!(
            validate_request_size(FrameReq::new(1281, 720, 0)),
            Err(ProtocolError::DimensionsTooLarge { .. })
        ));
        assert!(matches!(
            validate_request_size(FrameReq::new(1280, 721, 0)),
            Err(ProtocolError::DimensionsTooLarge { .. })
        ));
        Ok(())
    }
}
