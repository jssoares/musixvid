//! `container:`: the background haze, one full-screen triangle drawn first
//! into the HDR scene (see haze.wgsl). Off (no draw at all) unless the
//! scene's container shows this frame.

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::camera::Camera;
use crate::gpu::HDR_FORMAT;
use crate::particles::uniform_entry;
use crate::scene_file::{ContainerState, MAX_TONES};
use crate::shaders::{self, Shaders};

/// Mirrors `HazeParams` in haze.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct HazeParams {
    pub inv_view_proj: [[f32; 4]; 4],
    /// xyz = world up, w = strength x presence.
    pub up: [f32; 4],
    /// x = scale, y = drift (turns), z = softness, w = tone count.
    pub look: [f32; 4],
    /// x = wrap, y = 1 for rainbow.
    pub mode: [f32; 4],
    pub tones: [[f32; 4]; MAX_TONES],
}

/// This frame's haze, or None when it does not show.
pub fn pack(c: Option<&ContainerState>, camera: &Camera, aspect: f32) -> Option<HazeParams> {
    let c = c.filter(|c| c.strength > 0.0)?;
    let mut tones = [[0.0; 4]; MAX_TONES];
    for (slot, t) in tones.iter_mut().zip(&c.tones) {
        *slot = [t[0], t[1], t[2], 0.0];
    }
    let up = camera.up.normalize_or(glam::Vec3::Z);
    Some(HazeParams {
        inv_view_proj: camera.view_proj(aspect).inverse().to_cols_array_2d(),
        up: [up.x, up.y, up.z, c.strength],
        look: [c.scale, c.phase, c.softness, c.tones.len().min(MAX_TONES) as f32],
        mode: [c.wrap as f32, if c.rainbow { 1.0 } else { 0.0 }, 0.0, 0.0],
        tones,
    })
}

pub(crate) fn haze_params_fields() -> Vec<(&'static str, usize)> {
    use std::mem::offset_of;
    vec![
        ("inv_view_proj", offset_of!(HazeParams, inv_view_proj)),
        ("up", offset_of!(HazeParams, up)),
        ("look", offset_of!(HazeParams, look)),
        ("mode", offset_of!(HazeParams, mode)),
        ("tones", offset_of!(HazeParams, tones)),
    ]
}

fn expected_bindings() -> [shaders::ExpectedBinding; 1] {
    [shaders::ExpectedBinding { group: 0, binding: 0, size: std::mem::size_of::<HazeParams>() as u64, name: "HazeParams", fields: haze_params_fields() }]
}

pub struct Haze {
    params: wgpu::Buffer,
    layout: wgpu::BindGroupLayout,
    group: wgpu::BindGroup,
    pipeline: wgpu::RenderPipeline,
    on: bool,
}

impl Haze {
    pub fn new(device: &wgpu::Device, shaders: &Shaders) -> Haze {
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("haze params"),
            contents: bytemuck::bytes_of(&HazeParams::default()),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("haze layout"),
            entries: &[uniform_entry(0, wgpu::ShaderStages::FRAGMENT, std::mem::size_of::<HazeParams>() as u64)],
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("haze group"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() }],
        });
        let pipeline = shaders::build_at_startup("haze.wgsl", shaders, |s| build_pipeline(device, s, &layout));
        Haze { params, layout, group, pipeline, on: false }
    }

    pub fn reload(&mut self, device: &wgpu::Device, shaders: &Shaders) -> Result<(), String> {
        self.pipeline = build_pipeline(device, shaders, &self.layout)?;
        Ok(())
    }

    /// Upload this frame's haze; None turns drawing off.
    pub fn write(&mut self, queue: &wgpu::Queue, params: Option<&HazeParams>) {
        self.on = params.is_some();
        if let Some(p) = params {
            queue.write_buffer(&self.params, 0, bytemuck::bytes_of(p));
        }
    }

    /// Draw into an already open pass on the HDR scene texture (first).
    pub fn draw(&self, pass: &mut wgpu::RenderPass) {
        if !self.on {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.draw(0..3, 0..1);
    }
}

fn build_pipeline(device: &wgpu::Device, shaders: &Shaders, layout: &wgpu::BindGroupLayout) -> Result<wgpu::RenderPipeline, String> {
    let source = shaders.load("haze.wgsl");
    shaders::check_bindings("haze.wgsl", &source, &expected_bindings())?;
    shaders::checked(device, || {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("haze.wgsl"), source: wgpu::ShaderSource::Wgsl(source.into()) });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("haze"), bind_group_layouts: &[Some(layout)], immediate_size: 0 });
        // Additive over the cleared background colour.
        let additive = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add };
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("haze"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_haze"), buffers: &[], compilation_options: Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_haze"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: HDR_FORMAT,
                    blend: Some(wgpu::BlendState { color: additive, alpha: additive }),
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
