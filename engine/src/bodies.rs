//! Bodies: the visible shapes of emitters, sinks and vortices (`body:`).
//!
//! One camera-facing quad per body; `bodies.wgsl` draws the shape inside it
//! with a signed distance function, so every shape shares one pipeline and
//! there is no mesh. Drawn into the HDR scene after the lattice and before
//! the particles: rims glow (and bloom), `shade` darkens the grid behind a
//! body, and particles still show on top.

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::camera::{Camera, DepthParams, ViewUniform};
use crate::gpu::HDR_FORMAT;
use crate::particles::uniform_entry;
use crate::scene_file::{BodyState, Shape};
use crate::shaders::{self, Shaders};

/// The shader has room for this many bodies (32 emitters + 8 sinks + 8
/// vortices, so every entity can have one).
pub const MAX_BODIES: usize = 48;

/// One body as the shader sees it. Must match `Body` in bodies.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct GpuBody {
    /// xyz = position, w = size.
    pub pos_size: [f32; 4],
    /// rgb = rim colour * intensity, a = fill.
    pub color_fill: [f32; 4],
    /// x = shape id, y = sides, z = rotation (radians), w = line width.
    pub shape: [f32; 4],
    /// x = wobble, y = wobble phase (radians), z = shade, w = 1 for a solid sphere.
    pub morph: [f32; 4],
    /// Plants: rgb = trunk colour * intensity, a = morph towards the other plant (0..1).
    pub trunk: [f32; 4],
    /// Plants: x = variant, y = the other plant's variant (for morph), zw unused.
    pub plant: [f32; 4],
}

/// The bodies uniform. Must match `BodyParams` in bodies.wgsl byte for byte
/// (checked by a test in shaders.rs).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct BodyParams {
    pub aspect: f32,
    pub count: u32,
    pub _pad0: u32,
    pub _pad1: u32,
    pub bodies: [GpuBody; MAX_BODIES],
}

impl Default for BodyParams {
    fn default() -> Self {
        Self::zeroed()
    }
}

fn shape_id(shape: Shape) -> f32 {
    match shape {
        Shape::Circle => 0.0,
        Shape::Polygon => 1.0,
        Shape::Star => 2.0,
        Shape::Blob => 3.0,
        Shape::Tree => 4.0,
        Shape::Cactus => 5.0,
        Shape::Cloud => 6.0,
    }
}

/// Turn this frame's bodies into the shader uniform. `phases` holds each
/// body's wobble phase between frames: it is advanced by `speed * dt` rather
/// than computed as `time * speed`, so a bound speed changes how fast the
/// outline morphs without making it jump.
pub fn pack(bodies: &[BodyState], phases: &mut Vec<f32>, dt: f32, aspect: f32) -> BodyParams {
    let count = bodies.len().min(MAX_BODIES);
    phases.resize(count, 0.0);
    let mut params = BodyParams { aspect, count: count as u32, ..BodyParams::default() };
    for ((slot, b), phase) in params.bodies.iter_mut().zip(bodies).zip(phases.iter_mut()) {
        // Wrap so the phase never grows large enough to lose precision.
        *phase = (*phase + b.wobble_speed * std::f32::consts::TAU * dt).rem_euclid(std::f32::consts::TAU * 100.0);
        *slot = GpuBody {
            pos_size: [b.pos.x, b.pos.y, b.pos.z, b.size],
            color_fill: [b.color[0], b.color[1], b.color[2], b.fill],
            shape: [shape_id(b.shape), b.sides, b.rotation.to_radians(), b.line_width],
            morph: [b.wobble, *phase, b.shade, if b.sphere { 1.0 } else { 0.0 }],
            trunk: [b.trunk_color[0], b.trunk_color[1], b.trunk_color[2], b.morph],
            plant: [b.variant as f32, b.morph_variant as f32, 0.0, 0.0],
        };
    }
    params
}

/// The sizes the Rust side binds, per binding slot of bodies.wgsl.
pub(crate) fn expected_bindings() -> [shaders::ExpectedBinding; 2] {
    use shaders::ExpectedBinding as B;
    [
        B { group: 0, binding: 0, size: std::mem::size_of::<BodyParams>() as u64, name: "BodyParams", fields: body_params_fields() },
        B { group: 0, binding: 1, size: std::mem::size_of::<ViewUniform>() as u64, name: "ViewUniform", fields: vec![] },
    ]
}

pub struct Bodies {
    params: wgpu::Buffer,
    view: wgpu::Buffer,
    layout: wgpu::BindGroupLayout,
    group: wgpu::BindGroup,
    pipeline: wgpu::RenderPipeline,
    /// `lattice.core`: the black-hole cores (vs_core / fs_core).
    core_pipeline: wgpu::RenderPipeline,
    count: u32,
    /// Black-hole cores in this frame's view (`ViewUniform::core_count`).
    cores: u32,
    /// Wobble phase per body slot (see `pack`).
    phases: Vec<f32>,
    /// Track time of the previous frame, for the wobble's time step.
    last_time: Option<f32>,
}

impl Bodies {
    pub fn new(device: &wgpu::Device, shaders: &Shaders) -> Bodies {
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("body params"),
            contents: bytemuck::bytes_of(&BodyParams::default()),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let default_view = ViewUniform::new(&Camera::default(), &DepthParams::default(), 16.0 / 9.0);
        let view = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("body view"),
            contents: bytemuck::bytes_of(&default_view),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        // The fragment shader reads the body too (shape, colour), not just the vertex shader.
        let both = wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("body layout"),
            entries: &[
                uniform_entry(0, both, std::mem::size_of::<BodyParams>() as u64),
                uniform_entry(1, both, std::mem::size_of::<ViewUniform>() as u64),
            ],
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("body group"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: view.as_entire_binding() },
            ],
        });
        let pipeline = shaders::build_at_startup("bodies.wgsl", shaders, |s| build_pipeline(device, s, &layout, "vs_body", "fs_body"));
        let core_pipeline = shaders::build_at_startup("bodies.wgsl", shaders, |s| build_pipeline(device, s, &layout, "vs_core", "fs_core"));
        Bodies { params, view, layout, group, pipeline, core_pipeline, count: 0, cores: 0, phases: Vec::new(), last_time: None }
    }

    /// Rebuild the pipeline from the (edited) shader on disk. On any error
    /// the old pipeline stays in use and the error is returned for logging.
    pub fn reload(&mut self, device: &wgpu::Device, shaders: &Shaders) -> Result<(), String> {
        let pipeline = build_pipeline(device, shaders, &self.layout, "vs_body", "fs_body")?;
        self.core_pipeline = build_pipeline(device, shaders, &self.layout, "vs_core", "fs_core")?;
        self.pipeline = pipeline;
        Ok(())
    }

    /// Upload this frame's bodies. `time` is the track position, so the
    /// wobble pauses with playback; a seek is treated as no time passing.
    pub fn write(&mut self, queue: &wgpu::Queue, bodies: &[BodyState], view: &ViewUniform, aspect: f32, time: f32) {
        let dt = self.last_time.map_or(0.0, |last| time - last);
        let dt = if (0.0..0.25).contains(&dt) { dt } else { 0.0 };
        self.last_time = Some(time);
        let params = pack(bodies, &mut self.phases, dt, aspect);
        self.count = params.count;
        self.cores = view.core_count as u32;
        if self.count > 0 {
            queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
        }
        if self.count > 0 || self.cores > 0 {
            queue.write_buffer(&self.view, 0, bytemuck::bytes_of(view));
        }
    }

    /// Draw into an already open pass on the HDR scene texture.
    pub fn draw(&self, pass: &mut wgpu::RenderPass) {
        if self.count == 0 {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.draw(0..6, 0..self.count);
    }

    /// `lattice.core`: draw the black-hole cores, FIRST in the pass (before
    /// the grid): opaque black discs plus their photon rings. Everything
    /// drawn after tests itself against the same spheres and skips what lies
    /// inside or behind one, so only what is in front shows over a core.
    pub fn draw_cores(&self, pass: &mut wgpu::RenderPass) {
        if self.cores == 0 {
            return;
        }
        pass.set_pipeline(&self.core_pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.draw(0..6, 0..self.cores);
    }
}

fn build_pipeline(
    device: &wgpu::Device,
    shaders: &Shaders,
    layout: &wgpu::BindGroupLayout,
    vs: &str,
    fs: &str,
) -> Result<wgpu::RenderPipeline, String> {
    let source = shaders.load("bodies.wgsl");
    // Same two-step safety net as the particles: CPU check, then error scope.
    shaders::check_bindings("bodies.wgsl", &source, &expected_bindings())?;
    shaders::checked(device, || {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("bodies.wgsl"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("bodies"),
            bind_group_layouts: &[Some(layout)],
            immediate_size: 0,
        });
        // Premultiplied alpha: the shader's rgb is added (glow), its alpha
        // darkens what is behind (shade).
        let blend = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        };
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("bodies"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some(vs),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(fs),
                targets: &[Some(wgpu::ColorTargetState {
                    format: HDR_FORMAT,
                    blend: Some(wgpu::BlendState { color: blend, alpha: blend }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    })
}

/// Byte offset of each `BodyParams` field, by its WGSL name.
/// Checked against the shader at load time (see `shaders::check_bindings`).
pub(crate) fn body_params_fields() -> Vec<(&'static str, usize)> {
    use std::mem::offset_of;
    vec![
        ("aspect", offset_of!(BodyParams, aspect)),
        ("count", offset_of!(BodyParams, count)),
        ("bodies", offset_of!(BodyParams, bodies)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    fn body(i: usize) -> BodyState {
        BodyState {
            shape: Shape::Star,
            pos: Vec3::new(i as f32, 0.5, -1.0),
            sides: 5.0,
            size: 0.1,
            rotation: 90.0,
            color: [1.0, 0.5, 0.25],
            trunk_color: [0.3, 0.2, 0.1],
            variant: 2,
            morph: 0.25,
            morph_variant: 3,
            fill: 0.2,
            shade: 0.8,
            line_width: 0.1,
            wobble: 0.3,
            wobble_speed: 0.5,
            sphere: i % 2 == 1,
        }
    }

    #[test]
    fn packs_fields_and_caps_the_count() {
        let bodies: Vec<BodyState> = (0..60).map(body).collect();
        let mut phases = Vec::new();
        let p = pack(&bodies, &mut phases, 0.0, 1.5);
        assert_eq!((p.count, p.aspect, phases.len()), (48, 1.5, 48));
        let b = p.bodies[31];
        assert_eq!(b.pos_size, [31.0, 0.5, -1.0, 0.1]);
        assert_eq!(b.color_fill, [1.0, 0.5, 0.25, 0.2]);
        assert_eq!(b.shape[0], 2.0);
        assert!((b.shape[2] - std::f32::consts::FRAC_PI_2).abs() < 1e-6);
        assert_eq!([b.morph[0], b.morph[2], b.morph[3]], [0.3, 0.8, 1.0]);
        assert_eq!(p.bodies[0].morph[3], 0.0);
        assert_eq!(b.trunk, [0.3, 0.2, 0.1, 0.25]);
        assert_eq!([b.plant[0], b.plant[1]], [2.0, 3.0]);
    }

    #[test]
    fn wobble_phase_accumulates_with_speed() {
        let bodies = [body(0)];
        let mut phases = Vec::new();
        pack(&bodies, &mut phases, 1.0, 1.0);
        let p = pack(&bodies, &mut phases, 1.0, 1.0);
        // 0.5 cycles per second for 2 seconds = 2 pi radians.
        assert!((p.bodies[0].morph[1] - std::f32::consts::TAU).abs() < 1e-4);
    }
}
