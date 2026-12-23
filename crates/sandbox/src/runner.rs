//! Child-side offscreen shader runner.
//!
//! The child owns the wgpu device and speaks only the binary protocol on stdout. All diagnostics go
//! to stderr. It uses fullscreen fragment passes only, with ping-pong `rgba32uint` state, so every
//! code path works under `Limits::downlevel_webgl2_defaults()`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wgpu::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
    BindGroupLayoutEntry, BindingType, Buffer, BufferAsyncError, BufferBindingType,
    BufferDescriptor, BufferUsages, Color, ColorTargetState, ColorWrites, CommandEncoder,
    CommandEncoderDescriptor, Device, DeviceDescriptor, DeviceType, ErrorFilter, ErrorScopeGuard,
    Extent3d, Features, FragmentState, Instance, InstanceDescriptor, Limits, LoadOp, MapMode,
    MultisampleState, Operations, PipelineLayout, PipelineLayoutDescriptor, PollType,
    PrimitiveState, Queue, RenderPassColorAttachment, RenderPassDescriptor, RenderPipeline,
    RenderPipelineDescriptor, RequestAdapterOptions, ShaderModule, ShaderModuleDescriptor,
    ShaderSource, ShaderStages, StoreOp, TexelCopyBufferInfo, TexelCopyBufferLayout, Texture,
    TextureDescriptor, TextureDimension, TextureFormat, TextureSampleType, TextureUsages,
    TextureView, TextureViewDescriptor, TextureViewDimension, VertexState,
};

use crate::protocol::{
    read_frame_req, read_init_shader, write_frame, write_init_result, write_runtime_error,
    FrameReq, Hello, InitResult, InitShader, ProtocolError,
};
use crate::shader::{
    params_buffer_size, UNIFORM_BYTES, UNIFORM_DT_OFFSET, UNIFORM_FRAME_OFFSET,
    UNIFORM_MOUSE_CELL_OFFSET, UNIFORM_MOUSE_DOWN_OFFSET, UNIFORM_MOUSE_OFFSET,
    UNIFORM_SIZE_OFFSET, UNIFORM_STATE_SIZE_OFFSET, UNIFORM_TIME_OFFSET,
};
use crate::{SandboxError, SandboxTimeouts};

/// Fixed simulation timestep: 60 Hz.
pub const FIXED_DT: f32 = 1.0 / 60.0;
/// Maximum simulation substeps processed for one rendered frame.
pub const MAX_STEPS_PER_FRAME: u32 = 4;
/// Maximum incoming frame dt accepted for simulation: 4 / 60 s.
pub const MAX_FRAME_DT: f32 = FIXED_DT * 4.0;

const STATE_FORMAT: TextureFormat = TextureFormat::Rgba32Uint;
const OUTPUT_FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;
const WATCHDOG_IDLE: u64 = u64::MAX;

/// Runs the shader child with default timeouts.
pub fn run_shader_child() -> Result<(), SandboxError> {
    run_shader_child_with_timeouts(SandboxTimeouts::default())
}

/// Runs the shader child: GPU init, `Hello`, `InitShader`/`InitResult`, then frames until EOF.
pub fn run_shader_child_with_timeouts(timeouts: SandboxTimeouts) -> Result<(), SandboxError> {
    let watchdog = ChildWatchdog::start(&timeouts)?;
    let (adapter, device, queue) = {
        let _guard = watchdog.begin(timeouts.child_init);
        pollster::block_on(create_device())?
    };
    let hello = hello_from_adapter(adapter.get_info());
    let uncaptured: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    install_uncaptured_error_handler(&device, uncaptured.clone());

    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let stdout = std::io::stdout();
    let mut output = stdout.lock();

    hello.write_to(&mut output)?;
    let Some(init) = read_init_shader(&mut input)? else {
        return Ok(());
    };
    let renderer = {
        let _guard = watchdog.begin(timeouts.child_init);
        match ShaderRenderer::new(&device, &queue, &init, uncaptured.clone()) {
            Ok(renderer) => {
                write_init_result(&mut output, &InitResult::Ok)?;
                Some(renderer)
            }
            Err(message) => {
                write_init_result(&mut output, &InitResult::Err(message))?;
                None
            }
        }
    };
    let Some(mut renderer) = renderer else {
        return Ok(());
    };

    let expected_sliders = usize::from(init.slider_count);
    let mut first_frame = true;
    while let Some(req) = read_frame_req(&mut input)? {
        let limit = if first_frame {
            timeouts.child_first_frame
        } else {
            timeouts.child_frame
        };
        let _guard = watchdog.begin(limit);
        if req.sliders.len() != expected_sliders {
            return Err(SandboxError::Protocol(ProtocolError::SliderCountMismatch {
                expected: expected_sliders,
                got: req.sliders.len(),
            }));
        }
        match renderer.render(&device, &queue, &req) {
            Ok(rgba) => {
                write_frame(&mut output, req.width, req.height, &rgba)?;
                first_frame = false;
            }
            Err(error) => {
                write_runtime_error(&mut output, &error.to_string())?;
                return Ok(());
            }
        }
    }
    Ok(())
}

/// Pure adapter guard used by the CPU-only endless fixture tests.
#[cfg(test)]
fn endless_allowed_for_device(device_type: DeviceType) -> bool {
    device_type == DeviceType::Cpu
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
            label: Some("xade-sandbox"),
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

fn install_uncaptured_error_handler(device: &Device, slot: Arc<Mutex<Option<String>>>) {
    let handler: Arc<dyn wgpu::UncapturedErrorHandler> = Arc::new(move |error: wgpu::Error| {
        let text = error.to_string();
        eprintln!("sandbox child wgpu error: {text}");
        if let Ok(mut guard) = slot.lock() {
            *guard = Some(text);
        }
    });
    device.on_uncaptured_error(handler);
}

fn take_uncaptured(slot: &Arc<Mutex<Option<String>>>) -> Option<String> {
    slot.lock().ok().and_then(|mut guard| guard.take())
}

struct ChildWatchdog {
    deadline: Arc<AtomicU64>,
    origin: Instant,
}

impl ChildWatchdog {
    fn start(timeouts: &SandboxTimeouts) -> Result<Self, SandboxError> {
        let deadline = Arc::new(AtomicU64::new(WATCHDOG_IDLE));
        let origin = Instant::now();
        let thread_deadline = deadline.clone();
        let thread_origin = origin;
        let min = timeouts
            .child_init
            .min(timeouts.child_first_frame)
            .min(timeouts.child_frame);
        let interval = (min / 4).clamp(Duration::from_millis(10), Duration::from_millis(100));
        std::thread::Builder::new()
            .name("xade-sandbox-watchdog".into())
            .spawn(move || loop {
                std::thread::sleep(interval);
                let deadline = thread_deadline.load(Ordering::Relaxed);
                if deadline == WATCHDOG_IDLE {
                    continue;
                }
                let now = thread_origin
                    .elapsed()
                    .as_millis()
                    .min(u128::from(u64::MAX)) as u64;
                if now >= deadline {
                    eprintln!(
                        "sandbox child watchdog: in-flight work exceeded its timeout; exiting"
                    );
                    std::process::exit(1);
                }
            })
            .map_err(SandboxError::Io)?;
        Ok(Self { deadline, origin })
    }

    fn begin(&self, limit: Duration) -> InFlightGuard {
        let now = self.origin.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        let limit_ms = limit.as_millis().min(u128::from(u64::MAX)) as u64;
        self.deadline
            .store(now.saturating_add(limit_ms), Ordering::Relaxed);
        InFlightGuard {
            deadline: self.deadline.clone(),
        }
    }
}

struct InFlightGuard {
    deadline: Arc<AtomicU64>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.deadline.store(WATCHDOG_IDLE, Ordering::Relaxed);
    }
}

struct ShaderRenderer {
    simulate_pipeline: Option<RenderPipeline>,
    image_pipeline: RenderPipeline,
    _bind_group_layout: BindGroupLayout,
    uniform: Buffer,
    params: Buffer,
    params_size: usize,
    slider_count: usize,
    _state_textures: Vec<Texture>,
    state_views: Vec<TextureView>,
    bind_groups: Vec<BindGroup>,
    has_simulate: bool,
    current: usize,
    state_width: u32,
    state_height: u32,
    output: Option<OutputTarget>,
    accumulator: f32,
    sim_frame: u32,
    render_frame: u32,
    uncaptured: Arc<Mutex<Option<String>>>,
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

impl ShaderRenderer {
    fn new(
        device: &Device,
        queue: &Queue,
        init: &InitShader,
        uncaptured: Arc<Mutex<Option<String>>>,
    ) -> Result<Self, String> {
        let slider_count = usize::from(init.slider_count);
        let params_size = params_buffer_size(slider_count);

        let oom_scope = device.push_error_scope(ErrorFilter::OutOfMemory);
        let internal_scope = device.push_error_scope(ErrorFilter::Internal);
        let validation_scope = device.push_error_scope(ErrorFilter::Validation);

        let uniform = device.create_buffer(&BufferDescriptor {
            label: Some("sandbox-uniform"),
            size: UNIFORM_BYTES as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let params = device.create_buffer(&BufferDescriptor {
            label: Some("sandbox-params"),
            size: params_size as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let (layout_bgl, pipeline_layout) = shader_pipeline_layout(device);

        let module = shader_module(device, "sandbox-shader", &init.wgsl);
        let simulate_pipeline = init.has_simulate.then(|| {
            make_pipeline(
                device,
                &module,
                &pipeline_layout,
                "sandbox-simulate",
                "_xade_fs_simulate",
                STATE_FORMAT,
            )
        });
        let image_pipeline = make_pipeline(
            device,
            &module,
            &pipeline_layout,
            "sandbox-image",
            "_xade_fs_image",
            OUTPUT_FORMAT,
        );

        let mut state_textures = Vec::new();
        let mut state_views = Vec::new();
        if init.has_simulate {
            for index in 0..2 {
                let texture = device.create_texture(&TextureDescriptor {
                    label: Some(if index == 0 {
                        "sandbox-state-0"
                    } else {
                        "sandbox-state-1"
                    }),
                    size: Extent3d {
                        width: init.state_width,
                        height: init.state_height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: STATE_FORMAT,
                    usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                let view = texture.create_view(&TextureViewDescriptor::default());
                state_textures.push(texture);
                state_views.push(view);
            }
        } else {
            let texture = device.create_texture(&TextureDescriptor {
                label: Some("sandbox-state-dummy"),
                size: Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: STATE_FORMAT,
                usage: TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = texture.create_view(&TextureViewDescriptor::default());
            state_textures.push(texture);
            state_views.push(view);
        }
        let bind_groups = state_views
            .iter()
            .map(|view| shader_bind_group(device, &layout_bgl, &uniform, &params, view))
            .collect::<Vec<_>>();

        let errors = pop_error_scopes(validation_scope, internal_scope, oom_scope);
        if !errors.is_empty() {
            return Err(errors.join("\n"));
        }

        if init.has_simulate {
            clear_state_textures(device, queue, &state_views);
        }

        Ok(Self {
            simulate_pipeline,
            image_pipeline,
            _bind_group_layout: layout_bgl,
            uniform,
            params,
            params_size,
            slider_count,
            _state_textures: state_textures,
            state_views,
            bind_groups,
            has_simulate: init.has_simulate,
            current: 0,
            state_width: init.state_width,
            state_height: init.state_height,
            output: None,
            accumulator: 0.0,
            sim_frame: 0,
            render_frame: 0,
            uncaptured,
        })
    }

    fn ensure_output(
        &mut self,
        device: &Device,
        width: u32,
        height: u32,
        rgba_len: usize,
    ) -> Result<(), SandboxError> {
        if let Some(output) = &self.output {
            if output.width == width && output.height == height {
                return Ok(());
            }
        }
        let row_bytes = width
            .checked_mul(4)
            .ok_or_else(|| SandboxError::Wgpu(format!("width {width} overflows a row")))?;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let bytes_per_row = row_bytes
            .checked_add(align - 1)
            .map(|value| value / align * align)
            .ok_or_else(|| SandboxError::Wgpu(format!("width {width} overflows row padding")))?;
        let buffer_size = u64::from(bytes_per_row)
            .checked_mul(u64::from(height))
            .ok_or_else(|| SandboxError::Wgpu("readback buffer size overflow".into()))?;
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("sandbox-output"),
            size: Extent3d {
                width,
                height,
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
            width,
            height,
            bytes_per_row,
            rgba_len,
        });
        Ok(())
    }

    fn render(
        &mut self,
        device: &Device,
        queue: &Queue,
        req: &FrameReq,
    ) -> Result<Vec<u8>, SandboxError> {
        req.validate()?;
        if req.sliders.len() != self.slider_count {
            return Err(SandboxError::Wgpu(format!(
                "expected {} slider values, got {}",
                self.slider_count,
                req.sliders.len()
            )));
        }
        let rgba_len = req.expected_len()?;
        self.ensure_output(device, req.width, req.height, rgba_len)?;
        write_params(queue, &self.params, self.params_size, &req.sliders);

        let steps = if self.has_simulate {
            self.advance_simulation(req.dt)
        } else {
            0
        };
        for _ in 0..steps {
            let next = 1 - self.current;
            let uniform = encode_uniform(
                req,
                self.sim_frame,
                FIXED_DT,
                self.sim_frame as f32 * FIXED_DT,
                self.state_width,
                self.state_height,
            );
            queue.write_buffer(&self.uniform, 0, &uniform);
            let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
                label: Some("sandbox-simulate"),
            });
            {
                let Some(target) = self.state_views.get(next) else {
                    return Err(SandboxError::Wgpu("missing state texture".into()));
                };
                let Some(pipeline) = &self.simulate_pipeline else {
                    return Err(SandboxError::Wgpu("missing simulate pipeline".into()));
                };
                let Some(bind_group) = self.bind_groups.get(self.current) else {
                    return Err(SandboxError::Wgpu("missing state bind group".into()));
                };
                let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                    label: Some("sandbox-simulate"),
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view: target,
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations {
                            load: LoadOp::Clear(Color::TRANSPARENT),
                            store: StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
            let _submission = queue.submit(Some(encoder.finish()));
            self.current = next;
            self.sim_frame = self.sim_frame.wrapping_add(1);
        }

        let image_dt = req.dt.clamp(0.0, MAX_FRAME_DT);
        let uniform = encode_uniform(
            req,
            self.render_frame,
            image_dt,
            req.time,
            self.state_width,
            self.state_height,
        );
        queue.write_buffer(&self.uniform, 0, &uniform);

        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("sandbox-image"),
        });
        {
            let output = self
                .output
                .as_ref()
                .ok_or_else(|| SandboxError::Wgpu("output target was not created".into()))?;
            let Some(bind_group) = self.bind_groups.get(self.current) else {
                return Err(SandboxError::Wgpu("missing state bind group".into()));
            };
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("sandbox-image"),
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
            pass.set_pipeline(&self.image_pipeline);
            pass.set_bind_group(0, bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        let output = self
            .output
            .as_ref()
            .ok_or_else(|| SandboxError::Wgpu("output target was not created".into()))?;
        let read_result = finish_read(device, queue, output, encoder);
        let uncaptured = take_uncaptured(&self.uncaptured);
        self.render_frame = self.render_frame.wrapping_add(1);
        if let Some(error) = uncaptured {
            return Err(SandboxError::Wgpu(error));
        }
        read_result
    }

    fn advance_simulation(&mut self, dt: f32) -> u32 {
        if self.sim_frame == 0 {
            // The first request always seeds simulation once and never catches up.
            self.accumulator = 0.0;
            return 1;
        }
        if !dt.is_finite() {
            return 0;
        }
        self.accumulator += dt.clamp(0.0, MAX_FRAME_DT);
        let mut steps = (self.accumulator / FIXED_DT).floor() as u32;
        if steps > MAX_STEPS_PER_FRAME {
            steps = MAX_STEPS_PER_FRAME;
            self.accumulator = 0.0;
        } else {
            self.accumulator -= steps as f32 * FIXED_DT;
            if self.accumulator < 0.0 {
                self.accumulator = 0.0;
            }
        }
        steps
    }
}

fn write_params(queue: &Queue, params: &Buffer, size: usize, values: &[f32]) {
    let mut bytes = vec![0u8; size];
    for (index, value) in values.iter().enumerate() {
        let offset = index * 4;
        if offset + 4 <= bytes.len() {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
    queue.write_buffer(params, 0, &bytes);
}

fn encode_uniform(
    req: &FrameReq,
    frame: u32,
    dt: f32,
    time: f32,
    state_width: u32,
    state_height: u32,
) -> [u8; UNIFORM_BYTES] {
    let mut bytes = [0u8; UNIFORM_BYTES];
    bytes[UNIFORM_TIME_OFFSET..UNIFORM_TIME_OFFSET + 4].copy_from_slice(&time.to_le_bytes());
    bytes[UNIFORM_DT_OFFSET..UNIFORM_DT_OFFSET + 4].copy_from_slice(&dt.to_le_bytes());
    bytes[UNIFORM_FRAME_OFFSET..UNIFORM_FRAME_OFFSET + 4].copy_from_slice(&frame.to_le_bytes());
    let mouse_down = u32::from(req.mouse_down);
    bytes[UNIFORM_MOUSE_DOWN_OFFSET..UNIFORM_MOUSE_DOWN_OFFSET + 4]
        .copy_from_slice(&mouse_down.to_le_bytes());
    let width = req.width as f32;
    let height = req.height as f32;
    let state_w = state_width as f32;
    let state_h = state_height as f32;
    bytes[UNIFORM_SIZE_OFFSET..UNIFORM_SIZE_OFFSET + 4].copy_from_slice(&width.to_le_bytes());
    bytes[UNIFORM_SIZE_OFFSET + 4..UNIFORM_SIZE_OFFSET + 8].copy_from_slice(&height.to_le_bytes());
    bytes[UNIFORM_STATE_SIZE_OFFSET..UNIFORM_STATE_SIZE_OFFSET + 4]
        .copy_from_slice(&state_w.to_le_bytes());
    bytes[UNIFORM_STATE_SIZE_OFFSET + 4..UNIFORM_STATE_SIZE_OFFSET + 8]
        .copy_from_slice(&state_h.to_le_bytes());
    bytes[UNIFORM_MOUSE_OFFSET..UNIFORM_MOUSE_OFFSET + 4]
        .copy_from_slice(&req.mouse_x.to_le_bytes());
    bytes[UNIFORM_MOUSE_OFFSET + 4..UNIFORM_MOUSE_OFFSET + 8]
        .copy_from_slice(&req.mouse_y.to_le_bytes());
    let cell_x = req.mouse_x * state_w / width;
    let cell_y = req.mouse_y * state_h / height;
    bytes[UNIFORM_MOUSE_CELL_OFFSET..UNIFORM_MOUSE_CELL_OFFSET + 4]
        .copy_from_slice(&cell_x.to_le_bytes());
    bytes[UNIFORM_MOUSE_CELL_OFFSET + 4..UNIFORM_MOUSE_CELL_OFFSET + 8]
        .copy_from_slice(&cell_y.to_le_bytes());
    bytes
}

fn clear_state_textures(device: &Device, queue: &Queue, views: &[TextureView]) {
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("sandbox-clear-state"),
    });
    for view in views {
        let _pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("sandbox-clear-state"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::TRANSPARENT),
                    store: StoreOp::Store,
                },
            })],
            ..Default::default()
        });
    }
    let _submission = queue.submit(Some(encoder.finish()));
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

fn shader_pipeline_layout(device: &Device) -> (BindGroupLayout, PipelineLayout) {
    let entries = [
        BindGroupLayoutEntry {
            binding: 0,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 1,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 2,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Uint,
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
    ];
    let bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("sandbox-shader-bgl"),
        entries: &entries,
    });
    let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("sandbox-shader-layout"),
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });
    (bgl, layout)
}

fn shader_bind_group(
    device: &Device,
    layout: &BindGroupLayout,
    uniform: &Buffer,
    params: &Buffer,
    state_view: &TextureView,
) -> BindGroup {
    let entries = [
        BindGroupEntry {
            binding: 0,
            resource: uniform.as_entire_binding(),
        },
        BindGroupEntry {
            binding: 1,
            resource: params.as_entire_binding(),
        },
        BindGroupEntry {
            binding: 2,
            resource: wgpu::BindingResource::TextureView(state_view),
        },
    ];
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("sandbox-shader-bg"),
        layout,
        entries: &entries,
    })
}

fn make_pipeline(
    device: &Device,
    module: &ShaderModule,
    layout: &PipelineLayout,
    label: &str,
    fragment_entry: &str,
    format: TextureFormat,
) -> RenderPipeline {
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: VertexState {
            module,
            entry_point: Some("_xade_vs"),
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

fn pop_error_scopes(
    validation: ErrorScopeGuard,
    internal: ErrorScopeGuard,
    oom: ErrorScopeGuard,
) -> Vec<String> {
    let mut errors = Vec::new();
    if let Some(error) = pollster::block_on(validation.pop()) {
        errors.push(error.to_string());
    }
    if let Some(error) = pollster::block_on(internal.pop()) {
        errors.push(error.to_string());
    }
    if let Some(error) = pollster::block_on(oom.pop()) {
        errors.push(error.to_string());
    }
    errors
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
}
