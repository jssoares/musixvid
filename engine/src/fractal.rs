//! `fractal:`: full-screen escape-time fractals (see fractal.wgsl), drawn
//! as a `Layer` just after the haze. Up to `MAX_FRACTALS` stack, in order.

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::gpu::HDR_FORMAT;
use crate::layer::{Layer, LayerCtx};
use crate::particles::uniform_entry;
use crate::scene_file::{FractalState, MAX_TONES};
use crate::shaders::{self, Shaders};

/// How many `fractal:` entries a scene may have.
pub const MAX_FRACTALS: usize = 4;

/// Mirrors `FractalParams` in fractal.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct FractalParams {
    /// xy = centre, z = half the screen height in plane units, w = rotation.
    pub view: [f32; 4],
    /// xy = Julia c, z = power, w = iterations.
    pub julia: [f32; 4],
    /// x = strength, y = colour cycle, z = edge glow, w = interior darkness.
    pub look: [f32; 4],
    /// x = kind, y = 1 for blend over, z = 1 for smooth, w = colour count.
    pub mode: [f32; 4],
    /// x = aspect, y = colour density, z = 2 / height in pixels.
    pub screen: [f32; 4],
    pub colors: [[f32; 4]; MAX_TONES],
}

/// Turn one evaluated fractal into the shader's numbers.
pub fn pack(f: &FractalState, aspect: f32, height: u32) -> FractalParams {
    let mut colors = [[0.0; 4]; MAX_TONES];
    for (slot, c) in colors.iter_mut().zip(&f.colors) {
        *slot = [c[0], c[1], c[2], 0.0];
    }
    // zoom 0 shows 1.5 units above and below the centre; each +1 halves it.
    let half_height = 1.5 * 0.5f32.powf(f.zoom);
    let flag = |b: bool| if b { 1.0 } else { 0.0 };
    FractalParams {
        view: [f.center[0], f.center[1], half_height, f.rotation],
        julia: [f.c[0], f.c[1], f.power, f.iterations.round()],
        look: [f.strength, f.color_cycle, f.edge_glow, f.interior],
        mode: [f.kind as f32, flag(f.over), flag(f.smooth), f.colors.len().clamp(1, MAX_TONES) as f32],
        screen: [aspect, f.color_density, 2.0 / height.max(1) as f32, 0.0],
        colors,
    }
}

pub(crate) fn fractal_params_fields() -> Vec<(&'static str, usize)> {
    use std::mem::offset_of;
    vec![
        ("view", offset_of!(FractalParams, view)),
        ("julia", offset_of!(FractalParams, julia)),
        ("look", offset_of!(FractalParams, look)),
        ("mode", offset_of!(FractalParams, mode)),
        ("screen", offset_of!(FractalParams, screen)),
        ("colors", offset_of!(FractalParams, colors)),
    ]
}

fn expected_bindings() -> [shaders::ExpectedBinding; 1] {
    [shaders::ExpectedBinding { group: 0, binding: 0, size: std::mem::size_of::<FractalParams>() as u64, name: "FractalParams", fields: fractal_params_fields() }]
}

/// One uniform buffer (and its bind group) per fractal slot.
struct Slot {
    params: wgpu::Buffer,
    group: wgpu::BindGroup,
}

pub struct FractalLayer {
    layout: wgpu::BindGroupLayout,
    slots: Vec<Slot>,
    /// Adds light (`blend: add`).
    add: wgpu::RenderPipeline,
    /// Paints over (`blend: over`).
    over: wgpu::RenderPipeline,
    /// This frame: which pipeline each drawn slot uses (true = over).
    drawn: Vec<bool>,
}

impl FractalLayer {
    pub fn new(device: &wgpu::Device, shaders: &Shaders) -> FractalLayer {
        let size = std::mem::size_of::<FractalParams>() as u64;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fractal layout"),
            entries: &[uniform_entry(0, wgpu::ShaderStages::FRAGMENT, size)],
        });
        let slots = (0..MAX_FRACTALS)
            .map(|_| {
                let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("fractal params"),
                    contents: bytemuck::bytes_of(&FractalParams::default()),
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                });
                let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("fractal group"),
                    layout: &layout,
                    entries: &[wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() }],
                });
                Slot { params, group }
            })
            .collect();
        let (add, over) = shaders::build_at_startup("fractal.wgsl", shaders, |s| build_pipelines(device, s, &layout));
        FractalLayer { layout, slots, add, over, drawn: Vec::new() }
    }
}

impl Layer for FractalLayer {
    fn name(&self) -> &str {
        "fractal"
    }

    fn prepare(&mut self, ctx: &LayerCtx) {
        self.drawn.clear();
        for (slot, f) in self.slots.iter().zip(&ctx.state.fractals) {
            ctx.queue.write_buffer(&slot.params, 0, bytemuck::bytes_of(&pack(f, ctx.aspect, ctx.height)));
            self.drawn.push(f.over);
        }
    }

    fn encode(&self, pass: &mut wgpu::RenderPass) {
        for (slot, &over) in self.slots.iter().zip(&self.drawn) {
            pass.set_pipeline(if over { &self.over } else { &self.add });
            pass.set_bind_group(0, &slot.group, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    fn reload(&mut self, device: &wgpu::Device, shaders: &Shaders) -> Result<(), String> {
        (self.add, self.over) = build_pipelines(device, shaders, &self.layout)?;
        Ok(())
    }
}

/// The two pipelines (add and over); they differ only in how they blend.
fn build_pipelines(device: &wgpu::Device, shaders: &Shaders, layout: &wgpu::BindGroupLayout) -> Result<(wgpu::RenderPipeline, wgpu::RenderPipeline), String> {
    let source = shaders.load("fractal.wgsl");
    shaders::check_bindings("fractal.wgsl", &source, &expected_bindings())?;
    shaders::checked(device, || {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("fractal.wgsl"), source: wgpu::ShaderSource::Wgsl(source.into()) });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("fractal"), bind_group_layouts: &[Some(layout)], immediate_size: 0 });
        let blend_comp = |src, dst| wgpu::BlendComponent { src_factor: src, dst_factor: dst, operation: wgpu::BlendOperation::Add };
        use wgpu::BlendFactor as F;
        // add: light on top. over: mix by the alpha (strength); keep the alpha below.
        let add = wgpu::BlendState { color: blend_comp(F::One, F::One), alpha: blend_comp(F::Zero, F::One) };
        let over = wgpu::BlendState { color: blend_comp(F::SrcAlpha, F::OneMinusSrcAlpha), alpha: blend_comp(F::Zero, F::One) };
        let pipeline = |blend: wgpu::BlendState| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("fractal"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_fractal"), buffers: &[], compilation_options: Default::default() },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_fractal"),
                    targets: &[Some(wgpu::ColorTargetState { format: HDR_FORMAT, blend: Some(blend), write_mask: wgpu::ColorWrites::ALL })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        (pipeline(add), pipeline(over))
    })
}
