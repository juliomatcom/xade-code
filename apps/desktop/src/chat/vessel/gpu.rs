//! wgpu rendering of the crystal vessel.

use std::sync::OnceLock;

use eframe::egui::{self, Color32, Rect, Shape};
use eframe::egui_wgpu::{self, wgpu, Callback, CallbackResources, ScreenDescriptor};

use crate::settings::theme;

use super::{color_for, set_gpu_available, Motion};

const SHADER: &str = include_str!("vessel.wgsl");
/// 6 groups of four f32 fields = 16 bytes each.
const UNIFORM_SIZE: usize = 96;

/// The per-draw uniforms. Field order matches `Uniforms` in `vessel.wgsl`; every 16 bytes is
/// one vec4-aligned group.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub(super) struct Uniforms {
    pub rect_min: [f32; 2],
    pub size: [f32; 2],
    pub pixels_per_point: f32,
    pub time: f32,
    pub level: f32,
    pub flow_in: f32,
    pub hover: f32,
    pub mix_t: f32,
    pub is_light: f32,
    pub has_liquid: f32,
    pub opacity: f32,
    pub forward: f32,
    pub rush: f32,
    pub is_srgb: f32,
    pub color_from: [f32; 4],
    pub color_to: [f32; 4],
}

impl Uniforms {
    /// The uniform bytes, 16-byte group by 16-byte group, native-endian.
    pub(super) fn to_bytes(self) -> [u8; UNIFORM_SIZE] {
        let values = [
            self.rect_min[0],
            self.rect_min[1],
            self.size[0],
            self.size[1],
            self.pixels_per_point,
            self.time,
            self.level,
            self.flow_in,
            self.hover,
            self.mix_t,
            self.is_light,
            self.has_liquid,
            self.opacity,
            self.forward,
            self.rush,
            self.is_srgb,
            self.color_from[0],
            self.color_from[1],
            self.color_from[2],
            self.color_from[3],
            self.color_to[0],
            self.color_to[1],
            self.color_to[2],
            self.color_to[3],
        ];
        let mut bytes = [0u8; UNIFORM_SIZE];
        for (index, value) in values.iter().enumerate() {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&value.to_ne_bytes());
        }
        bytes
    }
}

struct VesselGpu {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    srgb: bool,
}

/// Installs the vessel GPU pipeline for `render_state`; false disables vessels.
pub(crate) fn init_gpu(render_state: &egui_wgpu::RenderState) -> bool {
    install_pipeline(render_state, SHADER)
}

fn install_pipeline(render_state: &egui_wgpu::RenderState, source: &str) -> bool {
    if render_state
        .renderer
        .read()
        .callback_resources
        .get::<VesselGpu>()
        .is_some()
    {
        return true;
    }
    let device = &render_state.device;
    // A driver that rejects the shader reports it as an internal error, not a validation one.
    let scopes = [
        wgpu::ErrorFilter::Validation,
        wgpu::ErrorFilter::Internal,
        wgpu::ErrorFilter::OutOfMemory,
    ]
    .map(|filter| device.push_error_scope(filter));
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("vessel shader"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("vessel layout"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("vessel pipeline layout"),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("vessel pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: render_state.target_format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let mut failure = None;
    for scope in scopes.into_iter().rev() {
        failure = failure.or(scope_failure(scope.pop(), || {
            device.poll(wgpu::PollType::wait_indefinitely()).is_ok()
        }));
    }
    if let Some(error) = failure {
        tracing::warn!(%error, "vessel GPU pipeline unavailable; hiding vessels");
        set_gpu_available(false);
        return false;
    }
    let gpu = VesselGpu {
        pipeline,
        layout,
        srgb: render_state.target_format.is_srgb(),
    };
    render_state.renderer.write().callback_resources.insert(gpu);
    true
}

/// Why the work inside an error scope failed; a scope that never answers counts as a failure.
fn scope_failure(
    scope: impl std::future::Future<Output = Option<wgpu::Error>>,
    mut poll_device: impl FnMut() -> bool,
) -> Option<String> {
    use std::task::{Context, Poll, Waker};

    let mut context = Context::from_waker(Waker::noop());
    let mut scope = std::pin::pin!(scope);
    for _ in 0..32 {
        if let Poll::Ready(error) = scope.as_mut().poll(&mut context) {
            return error.map(|error| error.to_string());
        }
        if !poll_device() {
            break;
        }
    }
    Some("the graphics device did not answer".to_owned())
}

struct VesselCallback {
    uniforms: Uniforms,
    bind_group: OnceLock<wgpu::BindGroup>,
}

impl egui_wgpu::CallbackTrait for VesselCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen_descriptor: &ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(gpu) = callback_resources.get::<VesselGpu>() else {
            return Vec::new();
        };
        let mut uniforms = self.uniforms;
        uniforms.pixels_per_point = screen_descriptor.pixels_per_point;
        uniforms.is_srgb = if gpu.srgb { 1.0 } else { 0.0 };
        let bytes = uniforms.to_bytes();
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vessel uniform"),
            size: UNIFORM_SIZE as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&buffer, 0, &bytes);
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vessel bind group"),
            layout: &gpu.layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        let _ = self.bind_group.set(bind_group);
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::epaint::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        callback_resources: &CallbackResources,
    ) {
        let Some(gpu) = callback_resources.get::<VesselGpu>() else {
            return;
        };
        let Some(bind_group) = self.bind_group.get() else {
            return;
        };
        render_pass.set_pipeline(&gpu.pipeline);
        render_pass.set_bind_group(0, bind_group, &[]);
        render_pass.draw(0..3, 0..1);
    }
}

fn rgba(color: Option<Color32>) -> [f32; 4] {
    match color {
        Some(color) => {
            let [r, g, b, a] = color.to_srgba_unmultiplied();
            [
                f32::from(r) / 255.0,
                f32::from(g) / 255.0,
                f32::from(b) / 255.0,
                f32::from(a) / 255.0,
            ]
        }
        None => [0.0, 0.0, 0.0, 0.0],
    }
}

/// The old and new colors of the vessel's on-screen mix.
pub(super) fn color_pair(motion: &Motion) -> ([f32; 4], [f32; 4]) {
    let current = color_for(motion.status);
    let previous = motion.prev_status.and_then(color_for);
    (rgba(previous.or(current)), rgba(current.or(previous)))
}

/// The shader's time in seconds, wrapped to one whole cycle.
fn time_uniform(now: f64) -> f32 {
    (now % 3600.0) as f32
}

/// Queues the GPU callback for `slot`.
pub(super) fn paint(ui: &egui::Ui, slot: Rect, motion: Motion) {
    let now = ui.input(|i| i.time);
    let (color_from, color_to) = color_pair(&motion);
    let is_light = if theme::is_light(theme::bg_window()) {
        1.0
    } else {
        0.0
    };
    let has_liquid = if motion.is_empty() { 0.0 } else { 1.0 };
    let forward = motion.moving && motion.target > motion.level;
    let uniforms = Uniforms {
        rect_min: [slot.min.x, slot.min.y],
        size: [slot.width(), slot.height()],
        pixels_per_point: 0.0,
        time: time_uniform(now),
        level: motion.level,
        flow_in: motion.flow_in,
        hover: motion.hover,
        mix_t: motion.mix_t,
        is_light,
        has_liquid,
        opacity: ui.opacity(),
        forward: if forward { 1.0 } else { 0.0 },
        rush: ((motion.target - motion.level) * 4.0).clamp(0.0, 1.0),
        is_srgb: 0.0,
        color_from,
        color_to,
    };
    let callback = Callback::new_paint_callback(
        slot,
        VesselCallback {
            uniforms,
            bind_group: OnceLock::new(),
        },
    );
    ui.painter().add(Shape::Callback(callback));
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn validated_module() -> wgpu::naga::Module {
        let module = wgpu::naga::front::wgsl::parse_str(SHADER).expect("valid WGSL");
        let mut validator = wgpu::naga::valid::Validator::new(
            wgpu::naga::valid::ValidationFlags::all(),
            wgpu::naga::valid::Capabilities::all(),
        );
        validator.validate(&module).expect("validated WGSL");
        module
    }

    #[test]
    fn shader_parses_and_validates() {
        let module = validated_module();
        assert!(module
            .entry_points
            .iter()
            .any(|entry| entry.name == "vs_main"));
        assert!(module
            .entry_points
            .iter()
            .any(|entry| entry.name == "fs_main"));
    }

    #[test]
    fn uniform_layout_matches_wgsl() {
        let module = validated_module();
        let (handle, uniform) = module
            .types
            .iter()
            .find(|(_, ty)| {
                matches!(&ty.inner, wgpu::naga::TypeInner::Struct { .. })
                    && ty.name.as_deref() == Some("Uniforms")
            })
            .expect("Uniforms struct");
        let wgpu::naga::TypeInner::Struct { members, .. } = &uniform.inner else {
            unreachable!()
        };
        let mut layouter = wgpu::naga::proc::Layouter::default();
        layouter
            .update(wgpu::naga::proc::GlobalCtx {
                types: &module.types,
                constants: &module.constants,
                overrides: &module.overrides,
                global_expressions: &module.global_expressions,
            })
            .expect("uniform layout");
        assert_eq!(layouter[handle].size as usize, UNIFORM_SIZE);
        let expected = [
            ("rect_min", std::mem::offset_of!(Uniforms, rect_min)),
            ("size", std::mem::offset_of!(Uniforms, size)),
            (
                "pixels_per_point",
                std::mem::offset_of!(Uniforms, pixels_per_point),
            ),
            ("time", std::mem::offset_of!(Uniforms, time)),
            ("level", std::mem::offset_of!(Uniforms, level)),
            ("flow_in", std::mem::offset_of!(Uniforms, flow_in)),
            ("hover", std::mem::offset_of!(Uniforms, hover)),
            ("mix_t", std::mem::offset_of!(Uniforms, mix_t)),
            ("is_light", std::mem::offset_of!(Uniforms, is_light)),
            ("has_liquid", std::mem::offset_of!(Uniforms, has_liquid)),
            ("opacity", std::mem::offset_of!(Uniforms, opacity)),
            ("forward", std::mem::offset_of!(Uniforms, forward)),
            ("rush", std::mem::offset_of!(Uniforms, rush)),
            ("is_srgb", std::mem::offset_of!(Uniforms, is_srgb)),
            ("color_from", std::mem::offset_of!(Uniforms, color_from)),
            ("color_to", std::mem::offset_of!(Uniforms, color_to)),
        ];
        assert_eq!(members.len(), expected.len());
        let actual: Vec<(&str, usize)> = members
            .iter()
            .map(|member| (member.name.as_deref().unwrap_or(""), member.offset as usize))
            .collect();
        assert_eq!(actual, expected);
        assert_eq!(std::mem::size_of::<Uniforms>(), UNIFORM_SIZE);
        let uniforms = Uniforms {
            rect_min: [1.0, 2.0],
            size: [3.0, 4.0],
            pixels_per_point: 5.0,
            time: 6.0,
            level: 7.0,
            flow_in: 8.0,
            hover: 9.0,
            mix_t: 10.0,
            is_light: 11.0,
            has_liquid: 12.0,
            opacity: 13.0,
            forward: 14.0,
            rush: 15.0,
            is_srgb: 16.0,
            color_from: [0.1, 0.2, 0.3, 0.4],
            color_to: [0.5, 0.6, 0.7, 0.8],
        };
        assert_eq!(uniforms.to_bytes().len(), UNIFORM_SIZE);
    }

    fn test_motion(
        status: xade_proof::CheckStatus,
        prev: Option<xade_proof::CheckStatus>,
        level: f32,
        mix_t: f32,
    ) -> Motion {
        Motion {
            status,
            prev_status: prev,
            level,
            target: level,
            moving: false,
            flow_in: 1.0,
            mix_t,
            hover: 0.0,
        }
    }

    fn gpu_harness(
        width: f32,
        height: f32,
        mode: theme::Mode,
        draw: impl FnMut(&mut egui::Ui) + 'static,
    ) -> egui_kittest::Harness<'static, ()> {
        gpu_harness_at(1.0, width, height, mode, draw)
    }

    fn gpu_harness_at(
        pixels_per_point: f32,
        width: f32,
        height: f32,
        mode: theme::Mode,
        mut draw: impl FnMut(&mut egui::Ui) + 'static,
    ) -> egui_kittest::Harness<'static, ()> {
        let render_state = egui_kittest::wgpu::create_render_state(
            egui_kittest::wgpu::default_wgpu_setup(),
            egui_wgpu::RendererOptions::PREDICTABLE,
        );
        assert!(init_gpu(&render_state), "vessel GPU pipeline installs");
        let renderer = egui_kittest::wgpu::WgpuTestRenderer::from_render_state(render_state);
        theme::set_palette(mode, theme::Palette::preset(mode));
        let mut harness = egui_kittest::Harness::builder()
            .with_size([width, height])
            .with_pixels_per_point(pixels_per_point)
            .with_context_setup(theme::apply)
            .renderer(renderer)
            .build_ui_state(
                move |ui, _| {
                    draw(ui);
                },
                (),
            );
        harness.run_steps(2);
        harness
    }

    fn mean_rgba(image: &image::RgbaImage, rect: egui::Rect) -> [f64; 4] {
        let mut sum = [0.0; 4];
        let mut count = 0.0;
        let x0 = rect.left().ceil().max(0.0) as u32;
        let y0 = rect.top().ceil().max(0.0) as u32;
        let x1 = rect.right().floor().min(image.width() as f32) as u32;
        let y1 = rect.bottom().floor().min(image.height() as f32) as u32;
        for y in y0..y1 {
            for x in x0..x1 {
                let p = image.get_pixel(x, y);
                for i in 0..4 {
                    sum[i] += f64::from(p[i]);
                }
                count += 1.0;
            }
        }
        if count > 0.0 {
            for item in &mut sum {
                *item /= count;
            }
        }
        sum
    }

    #[test]
    fn two_gpu_vessels_keep_their_own_colors() {
        use xade_proof::CheckStatus;
        let slot_a = Rect::from_min_size(
            egui::pos2(10.0, 10.0),
            egui::vec2(230.0, super::super::SPACE),
        );
        let slot_b = Rect::from_min_size(
            egui::pos2(270.0, 10.0),
            egui::vec2(230.0, super::super::SPACE),
        );
        let mut harness = gpu_harness(520.0, 60.0, theme::Mode::Dark, move |ui| {
            super::super::paint(ui, slot_a, test_motion(CheckStatus::Passed, None, 1.0, 0.0));
            super::super::paint(ui, slot_b, test_motion(CheckStatus::Failed, None, 1.0, 0.0));
        });
        let image = harness.render().unwrap();
        let band = |slot: Rect| {
            Rect::from_min_size(
                egui::pos2(slot.left() + slot.width() * 0.2, slot.top() + 2.0),
                egui::vec2(slot.width() * 0.6, slot.height() - 4.0),
            )
        };
        let green = mean_rgba(&image, band(slot_a));
        let red = mean_rgba(&image, band(slot_b));
        assert!(
            green[3] > 10.0 && red[3] > 10.0,
            "vessels are drawn: {green:?} {red:?}"
        );
        assert!(
            green[1] > green[0],
            "left vessel is green: {green:?} (red {red:?})"
        );
        assert!(
            red[0] > red[1],
            "right vessel is red: {red:?} (green {green:?})"
        );
    }

    #[test]
    fn a_vessel_half_outside_the_window_is_cut_not_stretched() {
        use xade_proof::CheckStatus;
        let slot = Rect::from_min_size(
            egui::pos2(-80.0, 10.0),
            egui::vec2(200.0, super::super::SPACE),
        );
        let mut harness = gpu_harness(130.0, 60.0, theme::Mode::Dark, move |ui| {
            super::super::paint(ui, slot, test_motion(CheckStatus::Passed, None, 1.0, 0.0));
        });
        let image = harness.render().unwrap();
        let y = 10 + (super::super::SPACE / 2.0) as u32;
        assert!(image.get_pixel(0, y)[3] > 128, "cut off at the left edge");
        assert!(
            image.get_pixel(125, y)[3] < 32,
            "not stretched to the right edge: {:?}",
            image.get_pixel(125, y)
        );
    }

    #[test]
    fn invalid_shader_disables_vessels_without_panicking() {
        let render_state = egui_kittest::wgpu::create_render_state(
            egui_kittest::wgpu::default_wgpu_setup(),
            egui_wgpu::RendererOptions::PREDICTABLE,
        );
        crate::chat::vessel::set_gpu_available(true);
        assert!(!install_pipeline(
            &render_state,
            "@vertex fn broken( -> vec4f { return vec4f(); }"
        ));
        assert!(!crate::chat::vessel::gpu_available());
        assert!(render_state
            .renderer
            .read()
            .callback_resources
            .get::<VesselGpu>()
            .is_none());
        crate::chat::vessel::set_gpu_available(true);
    }

    #[test]
    fn a_scope_that_never_answers_counts_as_a_failure() {
        assert!(scope_failure(std::future::ready(None), || true).is_none());
        assert!(scope_failure(std::future::pending(), || true).is_some());
        assert!(scope_failure(std::future::pending(), || false).is_some());
    }

    #[test]
    fn a_vessel_fills_its_slot_at_any_width() {
        use xade_proof::CheckStatus;
        for width in [120.0, 300.0, 720.0] {
            let slot = Rect::from_min_size(
                egui::pos2(10.0, 10.0),
                egui::vec2(width, super::super::SPACE),
            );
            let mut harness = gpu_harness(width + 20.0, 40.0, theme::Mode::Dark, move |ui| {
                super::super::paint(ui, slot, test_motion(CheckStatus::Passed, None, 1.0, 0.0));
            });
            let image = harness.render().unwrap();
            let y = slot.center().y as u32;
            for x in [slot.left() + 4.0, slot.right() - 5.0] {
                let pixel = image.get_pixel(x as u32, y);
                assert!(
                    pixel[3] > 200 && pixel[1] > pixel[0],
                    "green up to the end at {x} of {width}: {pixel:?}"
                );
            }
        }
    }

    #[test]
    fn a_color_mix_has_no_black_band() {
        use xade_proof::CheckStatus;
        let slot = |row: usize| {
            Rect::from_min_size(
                egui::pos2(10.0, 10.0 + 30.0 * row as f32),
                egui::vec2(400.0, super::super::SPACE),
            )
        };
        let mut harness = gpu_harness(420.0, 100.0, theme::Mode::Dark, move |ui| {
            for (row, mix_t) in [0.0, 0.5, 1.0].into_iter().enumerate() {
                super::super::paint(
                    ui,
                    slot(row),
                    test_motion(CheckStatus::Passed, Some(CheckStatus::Failed), 1.0, mix_t),
                );
            }
        });
        let image = harness.render().unwrap();
        let brightest = |row: usize, x: f32| {
            let center = slot(row).center();
            let column = Rect::from_center_size(egui::pos2(x, center.y), egui::vec2(6.0, 4.0));
            let mean = mean_rgba(&image, column);
            mean[0].max(mean[1])
        };
        for step in 0..60 {
            let x = slot(0).left() + 20.0 + step as f32 * 6.0;
            let floor = brightest(0, x).min(brightest(2, x)) * 0.5;
            let mixed = brightest(1, x);
            assert!(mixed >= floor, "dark band at {x}: {mixed} under {floor}");
        }
    }

    #[test]
    fn shader_time_wraps_after_one_whole_cycle() {
        assert_eq!(time_uniform(0.0), 0.0);
        assert_eq!(time_uniform(3599.5), 3599.5);
        assert_eq!(time_uniform(3600.0), 0.0);
        assert!((time_uniform(7200.25) - 0.25).abs() < 1e-4);
    }

    #[test]
    fn gpu_color_mix_starts_old_and_ends_new() {
        use xade_proof::CheckStatus;
        let slot_old = Rect::from_min_size(
            egui::pos2(10.0, 10.0),
            egui::vec2(230.0, super::super::SPACE),
        );
        let slot_new = Rect::from_min_size(
            egui::pos2(270.0, 10.0),
            egui::vec2(230.0, super::super::SPACE),
        );
        let mut harness = gpu_harness(520.0, 60.0, theme::Mode::Dark, move |ui| {
            super::super::paint(
                ui,
                slot_old,
                test_motion(CheckStatus::Passed, Some(CheckStatus::Failed), 1.0, 0.0),
            );
            super::super::paint(
                ui,
                slot_new,
                test_motion(CheckStatus::Passed, Some(CheckStatus::Failed), 1.0, 1.0),
            );
        });
        let image = harness.render().unwrap();
        let band = |slot: Rect| {
            Rect::from_min_size(
                egui::pos2(slot.left() + slot.width() * 0.2, slot.top() + 2.0),
                egui::vec2(slot.width() * 0.6, slot.height() - 4.0),
            )
        };
        let old = mean_rgba(&image, band(slot_old));
        let new = mean_rgba(&image, band(slot_new));
        assert!(old[3] > 10.0 && new[3] > 10.0, "{old:?} {new:?}");
        assert!(old[0] > old[1], "mix_t 0 is the old red: {old:?}");
        assert!(new[1] > new[0], "mix_t 1 is the new green: {new:?}");
    }

    #[test]
    fn gpu_vessel_honours_egui_opacity() {
        use xade_proof::CheckStatus;
        let slot = Rect::from_min_size(
            egui::pos2(10.0, 10.0),
            egui::vec2(300.0, super::super::SPACE),
        );
        let render = |opacity: f32| {
            let mut harness = gpu_harness(320.0, 40.0, theme::Mode::Dark, move |ui| {
                ui.set_opacity(opacity);
                super::super::paint(ui, slot, test_motion(CheckStatus::Passed, None, 1.0, 0.0));
            });
            let image = harness.render().unwrap();
            mean_rgba(&image, slot)
        };
        let opaque = render(1.0);
        let faded = render(0.25);
        assert!(opaque[3] > 50.0, "opaque vessel: {opaque:?}");
        assert!(
            faded[3] > 0.0 && faded[3] < opaque[3] * 0.5,
            "opacity scales the callback: {opaque:?} vs {faded:?}"
        );
    }

    #[test]
    #[ignore = "writes vessel screenshots when XADE_SHOT_DIR is set"]
    fn vessel_gpu_screenshots() {
        use xade_proof::CheckStatus;
        let Some(dir) = std::env::var_os("XADE_SHOT_DIR").map(std::path::PathBuf::from) else {
            return;
        };
        std::fs::create_dir_all(&dir).unwrap();
        let mut cases: Vec<(&str, Motion)> = vec![
            ("green", test_motion(CheckStatus::Passed, None, 1.0, 0.0)),
            ("red", test_motion(CheckStatus::Failed, None, 1.0, 0.0)),
            ("half", test_motion(CheckStatus::Passed, None, 0.5, 0.0)),
            ("empty", test_motion(CheckStatus::NotRun, None, 0.0, 0.0)),
        ];
        for (name, mix_t) in [
            ("mix 10%", 0.1),
            ("mix 25%", 0.25),
            ("mix 50%", 0.5),
            ("mix 75%", 0.75),
            ("mix 90%", 0.9),
        ] {
            cases.push((
                name,
                test_motion(CheckStatus::Passed, Some(CheckStatus::Failed), 1.0, mix_t),
            ));
        }
        let mut filling = test_motion(CheckStatus::Passed, None, 0.6, 0.0);
        filling.target = 1.0;
        filling.moving = true;
        cases.push(("filling", filling));
        for (mode_name, mode) in [("dark", theme::Mode::Dark), ("light", theme::Mode::Light)] {
            let row = 32.0;
            let height = row * cases.len() as f32 + 24.0;
            let motions: Vec<(&str, Motion)> = cases
                .iter()
                .map(|(name, motion)| (*name, *motion))
                .collect();
            let mut harness = gpu_harness_at(2.0, 1160.0, height, mode, move |ui| {
                ui.painter()
                    .rect_filled(ui.max_rect(), 0.0, theme::card_fill());
                for (i, (name, motion)) in motions.iter().enumerate() {
                    let y = 12.0 + i as f32 * row;
                    ui.painter().text(
                        egui::pos2(20.0, y + super::super::SPACE * 0.5),
                        egui::Align2::LEFT_CENTER,
                        *name,
                        egui::FontId::proportional(11.0),
                        theme::text_muted(),
                    );
                    for (x, width) in [(90.0, 720.0), (840.0, 300.0)] {
                        let slot = egui::Rect::from_min_size(
                            egui::pos2(x, y),
                            egui::vec2(width, super::super::SPACE),
                        );
                        super::super::paint(ui, slot, *motion);
                    }
                }
            });
            let image = harness.render().unwrap();
            image
                .save(dir.join(format!("vessel-{mode_name}.png")))
                .unwrap();
        }
        theme::set_palette(theme::Mode::Dark, theme::Palette::preset(theme::Mode::Dark));
    }
}
