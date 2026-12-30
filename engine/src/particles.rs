//! GPU particle system: one storage buffer of particles, updated by a compute
//! shader and drawn as additive glowing quads into the HDR scene texture.

use wgpu::util::DeviceExt;

use crate::bodies::Bodies;
use crate::lattice::Lattice;
use crate::camera::{Camera, DepthParams, ViewUniform};
use crate::fluid::{self, FluidBuffers, FluidPipelines, GpuFluid};
use crate::gpu::HDR_FORMAT;
use crate::mass::MassReadback;
use crate::scene::{MAX_EMITTERS, MAX_SINKS, SimParams};
use crate::shaders::{self, Shaders};

/// Bytes per particle; must match `struct Particle` in particles.wgsl.
/// (3 x vec3 + 1 float each, then packed colour/size, sink index, shape id,
/// then matter state, age and two spare floats: 80.)
pub(crate) const PARTICLE_SIZE: u64 = 80;
const WORKGROUP_SIZE: u32 = 256;
/// Bytes of the shader's `budget` array: one i32 per emitter, then one per sink.
const COUNTERS_SIZE: u64 = ((MAX_EMITTERS + MAX_SINKS) * 4) as u64;

pub struct Particles {
    pub count: u32,
    buffer: wgpu::Buffer,
    params: wgpu::Buffer,
    view: wgpu::Buffer,
    /// Per-emitter slots (unused since spawning uses ring slots, kept so the
    /// layout stays put), followed by per-sink held-particle counters (see `mass.rs`).
    budget: wgpu::Buffer,
    compute_layout: wgpu::BindGroupLayout,
    render_layout: wgpu::BindGroupLayout,
    compute_group: wgpu::BindGroup,
    render_group: wgpu::BindGroup,
    compute_pipeline: wgpu::ComputePipeline,
    render_pipeline: wgpu::RenderPipeline,
    /// The flow field and the matter look (see fluid.rs).
    fluid: FluidBuffers,
    fluid_pipelines: FluidPipelines,
    /// Draws soft matter as one mass on the fluid's plane.
    plane_pipeline: wgpu::RenderPipeline,
    /// The last view written had `world.bend` on.
    bent: std::cell::Cell<bool>,
    /// The fluid packed last (its grid sizes, whether it runs).
    fluid_params: GpuFluid,
}

/// Everything built from the particle shader module.
struct Pipelines {
    compute: wgpu::ComputePipeline,
    render: wgpu::RenderPipeline,
    fluid: FluidPipelines,
    plane: wgpu::RenderPipeline,
}

impl Particles {
    /// `fluid_cells`: the quality's flow grid size (see `Quality::fluid_cells`).
    pub fn new(device: &wgpu::Device, shaders: &Shaders, count: u32, fluid_cells: u32) -> Particles {
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("particle params"),
            contents: bytemuck::bytes_of(&SimParams::default()),
            // UNIFORM: read by shaders; COPY_DST: we overwrite it every frame.
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        // Camera + depth cues; starts as the default flat 2D view.
        let default_view = ViewUniform::new(&Camera::default(), &DepthParams::default(), 16.0 / 9.0);
        let view = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("particle view"),
            contents: bytemuck::bytes_of(&default_view),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let budget = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("spawn budget"),
            size: COUNTERS_SIZE,
            // COPY_SRC: the sink counters are copied out for the mass readback.
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });

        // A bind group layout says *what kind* of resources a shader expects
        // at each binding slot; a bind group then plugs in actual resources.
        let compute_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("particle compute layout"),
            entries: &[
                params_entry(wgpu::ShaderStages::COMPUTE),
                storage_entry(1, false),
                budget_entry(),
                fluid_params_entry(),
                buffer_entry(6, wgpu::ShaderStages::COMPUTE, false, 8),
                buffer_entry(7, wgpu::ShaderStages::COMPUTE, false, 4),
                buffer_entry(8, wgpu::ShaderStages::COMPUTE, false, 4),
                buffer_entry(9, wgpu::ShaderStages::COMPUTE, false, 16),
            ],
        });
        let render_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("particle render layout"),
            entries: &[
                params_entry(wgpu::ShaderStages::VERTEX),
                storage_entry(2, true),
                uniform_entry(3, wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT, std::mem::size_of::<ViewUniform>() as u64),
                fluid_params_entry(),
                buffer_entry(10, wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT, true, 16),
            ],
        });

        let fluid = FluidBuffers::new(device, fluid_cells);
        let buffer = create_particle_buffer(device, count);
        let (compute_group, render_group) =
            create_groups(device, &compute_layout, &render_layout, [&buffer, &params, &view, &budget], &fluid);
        let pipelines = shaders::build_at_startup("particles.wgsl", shaders, |s| {
            build_pipelines(device, s, &compute_layout, &render_layout)
        });

        Particles {
            count,
            buffer,
            params,
            view,
            budget,
            compute_layout,
            render_layout,
            compute_group,
            render_group,
            compute_pipeline: pipelines.compute,
            render_pipeline: pipelines.render,
            fluid,
            fluid_pipelines: pipelines.fluid,
            plane_pipeline: pipelines.plane,
            bent: std::cell::Cell::new(false),
            fluid_params: GpuFluid::default(),
        }
    }

    /// Flow cells along the long side (the quality's `fluid_cells`).
    pub fn fluid_cells(&self) -> u32 {
        self.fluid.cells
    }

    /// Upload this step's fluid and matter (call before `encode_update`).
    pub fn write_fluid(&mut self, queue: &wgpu::Queue, params: GpuFluid) {
        queue.write_buffer(&self.fluid.params, 0, bytemuck::bytes_of(&params));
        self.fluid_params = params;
    }

    fn fluid_runs(&self) -> bool {
        self.fluid_params.flags[2] > 0.5
    }

    /// Reallocate for a new particle count and flow grid size (quality
    /// change). Particles respawn from scratch and the flow starts calm,
    /// which takes a couple of seconds to settle.
    pub fn set_size(&mut self, device: &wgpu::Device, count: u32, fluid_cells: u32) {
        // FluidBuffers::new never makes fewer than 8 cells; compare the same way.
        let new_fluid = fluid_cells.max(8) != self.fluid.cells;
        if count == self.count && !new_fluid {
            return;
        }
        if count != self.count {
            self.count = count;
            self.buffer = create_particle_buffer(device, count);
        }
        if new_fluid {
            // New, empty flow buffers; the fluid settings are written into
            // them again every frame (write_fluid).
            self.fluid = FluidBuffers::new(device, fluid_cells);
        }
        // The bind groups point at the buffers, so they are made again too.
        let (c, r) = create_groups(
            device,
            &self.compute_layout,
            &self.render_layout,
            [&self.buffer, &self.params, &self.view, &self.budget],
            &self.fluid,
        );
        self.compute_group = c;
        self.render_group = r;
    }

    /// Rebuild the pipelines from the (edited) shader on disk. On any error
    /// the old pipelines stay in use and the error is returned for logging.
    pub fn reload(&mut self, device: &wgpu::Device, shaders: &Shaders) -> Result<(), String> {
        let p = build_pipelines(device, shaders, &self.compute_layout, &self.render_layout)?;
        self.compute_pipeline = p.compute;
        self.render_pipeline = p.render;
        self.fluid_pipelines = p.fluid;
        self.plane_pipeline = p.plane;
        Ok(())
    }

    pub fn write_params(&self, queue: &wgpu::Queue, params: &SimParams) {
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(params));
    }

    /// Zero the counters before each simulation step. The spawn part is kept
    /// for the buffer layout but unused; the sink mass counters start afresh.
    /// (The eaten counters at the start are only cleared after a readback
    /// copy, see `copy_eaten`, so they sum over all the steps between.)
    pub fn reset_counters(&self, queue: &wgpu::Queue) {
        let mass = [0i32; MAX_SINKS];
        queue.write_buffer(&self.budget, (MAX_EMITTERS * 4) as u64, bytemuck::cast_slice(&mass));
    }

    /// Record a copy of what each sink ate (swallowed, `feed.give_back`)
    /// since the last copy, then clear those counters. If no staging buffer
    /// is free they keep counting until the next try.
    pub fn copy_eaten(&self, encoder: &mut wgpu::CommandEncoder, eaten: &mut MassReadback, keys: std::sync::Arc<[String]>) {
        if eaten.copy(encoder, &self.budget, 0, keys) {
            encoder.clear_buffer(&self.budget, 0, Some((MAX_SINKS * 4) as u64));
        }
    }

    /// Record a copy of this frame's sink mass counters for the readback.
    /// Call after `encode_update` (the counters are filled by the compute pass).
    pub fn copy_mass(&self, encoder: &mut wgpu::CommandEncoder, mass: &mut MassReadback, keys: std::sync::Arc<[String]>) {
        mass.copy(encoder, &self.budget, (MAX_EMITTERS * 4) as u64, keys);
    }

    /// Copy `formation:` figures (ScenePacker::formations) into their ring
    /// slots, splitting where the ring wraps.
    pub fn write_formations(&self, queue: &wgpu::Queue, figures: &[(u32, Vec<crate::formation::GpuParticle>)]) {
        let size = std::mem::size_of::<crate::formation::GpuParticle>() as u64;
        for (first, parts) in figures {
            let head = (self.count - first.min(&self.count)) as usize;
            let (a, b) = parts.split_at(head.min(parts.len()));
            queue.write_buffer(&self.buffer, *first as u64 * size, bytemuck::cast_slice(a));
            if !b.is_empty() {
                queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(b));
            }
        }
    }

    pub fn write_view(&self, queue: &wgpu::Queue, view: &ViewUniform) {
        queue.write_buffer(&self.view, 0, bytemuck::bytes_of(view));
        self.bent.set(view.bend[0] != 0.0);
    }

    /// Kill every particle (a seek): all-zero bytes mean "dead, never spawned".
    pub fn clear(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.clear_buffer(&self.buffer, 0, None);
        self.fluid.clear(encoder);
    }

    /// Record one simulation step (uses the params written last).
    /// With a fluid: first the flow moves on, then the particles ride it and
    /// add their matter, then the matter look is resolved.
    pub fn encode_update(&self, encoder: &mut wgpu::CommandEncoder) {
        let runs = self.fluid_runs();
        if runs {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("fluid"), timestamp_writes: None });
            pass.set_bind_group(0, &self.compute_group, &[]);
            self.fluid_pipelines.encode_flow(&mut pass, fluid::flow_size(&self.fluid_params));
            drop(pass);
            // This step's matter sums start from zero.
            encoder.clear_buffer(&self.fluid.accum, 0, None);
        }
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("particles update"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.compute_pipeline);
        pass.set_bind_group(0, &self.compute_group, &[]);
        // One GPU thread per particle, grouped 256 at a time.
        pass.dispatch_workgroups(self.count.div_ceil(WORKGROUP_SIZE), 1, 1);
        if runs {
            self.fluid_pipelines.encode_resolve(&mut pass, fluid::look_size(&self.fluid_params));
        }
    }

    /// Record the draw. `target` is the HDR scene, cleared to `background`
    /// (linear RGB) first; the lattice (if any) is drawn in the same pass,
    /// then the bodies, then the particles.
    pub fn encode_draw(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        background: [f32; 3],
        lattice: &Lattice,
        layers: &crate::layer::Layers,
        bodies: &Bodies,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("particles draw"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: background[0] as f64,
                        g: background[1] as f64,
                        b: background[2] as f64,
                        a: 0.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        // `container:`: the background haze behind everything.
        lattice.haze.draw(&mut pass);
        // The layer slot (`fractal:` for now): just after the haze.
        layers.encode(&mut pass);
        // `lattice.core`: black-hole cores first; the rest skips what they hide.
        bodies.draw_cores(&mut pass);
        lattice.draw(&mut pass);
        // Bodies after the grid (their shade darkens it), before the particles.
        bodies.draw(&mut pass);
        // Soft matter as one mass, under the sprites (which add light on top).
        if self.fluid_runs() && self.fluid_params.flags[0] > 0.0 {
            pass.set_pipeline(&self.plane_pipeline);
            pass.set_bind_group(0, &self.render_group, &[]);
            // `world.bend`: the plane as PLANE_TILES^2 quads (fluid.wgsl).
            pass.draw(0..6, 0..if self.bent.get() { 48 * 48 } else { 1 });
        }
        pass.set_pipeline(&self.render_pipeline);
        pass.set_bind_group(0, &self.render_group, &[]);
        // 6 vertices (two triangles) per instance, one instance per particle.
        pass.draw(0..6, 0..self.count);
    }
}

/// The sizes the Rust side binds, per binding slot of particles.wgsl.
/// For the particle array it is the size of one element.
pub(crate) fn expected_bindings() -> [shaders::ExpectedBinding; 11] {
    use shaders::ExpectedBinding as B;
    [
        B { group: 0, binding: 0, size: std::mem::size_of::<SimParams>() as u64, name: "SimParams", fields: sim_params_fields() },
        B { group: 0, binding: 1, size: PARTICLE_SIZE, name: "Particle", fields: vec![] },
        B { group: 0, binding: 2, size: PARTICLE_SIZE, name: "Particle", fields: vec![] },
        B { group: 0, binding: 3, size: std::mem::size_of::<ViewUniform>() as u64, name: "ViewUniform", fields: vec![] },
        // Spawn budget (one i32 per emitter) followed by the sink mass counters.
        B { group: 0, binding: 4, size: COUNTERS_SIZE, name: "SpawnBudget + sink counters", fields: vec![] },
        B { group: 0, binding: 5, size: std::mem::size_of::<GpuFluid>() as u64, name: "FluidParams", fields: vec![] },
        B { group: 0, binding: 6, size: 8, name: "fluid velocity (vec2f)", fields: vec![] },
        B { group: 0, binding: 7, size: 4, name: "fluid scratch (f32)", fields: vec![] },
        B { group: 0, binding: 8, size: 4, name: "matter sums (u32)", fields: vec![] },
        B { group: 0, binding: 9, size: 16, name: "matter look (vec4f)", fields: vec![] },
        B { group: 0, binding: 10, size: 16, name: "matter look (vec4f)", fields: vec![] },
    ]
}

fn params_entry(visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    uniform_entry(0, visibility, std::mem::size_of::<SimParams>() as u64)
}

pub(crate) fn uniform_entry(binding: u32, visibility: wgpu::ShaderStages, size: u64) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            // Declaring the size makes wgpu compare it with the shader when
            // the *pipeline* is built (inside our error scope), instead of
            // panicking later at draw time if they disagree.
            min_binding_size: wgpu::BufferSize::new(size),
        },
        count: None,
    }
}

fn storage_entry(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    let visibility = if read_only { wgpu::ShaderStages::VERTEX } else { wgpu::ShaderStages::COMPUTE };
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            // At least one particle; checked against the shader like above.
            min_binding_size: wgpu::BufferSize::new(PARTICLE_SIZE),
        },
        count: None,
    }
}

fn fluid_params_entry() -> wgpu::BindGroupLayoutEntry {
    let stages = wgpu::ShaderStages::COMPUTE | wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT;
    uniform_entry(5, stages, std::mem::size_of::<GpuFluid>() as u64)
}

/// A storage buffer of `element`-byte items.
fn buffer_entry(binding: u32, visibility: wgpu::ShaderStages, read_only: bool, element: u64) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(element),
        },
        count: None,
    }
}

/// The spawn counters: compute only, read-write (atomics).
fn budget_entry() -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding: 4,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: false },
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(COUNTERS_SIZE),
        },
        count: None,
    }
}

fn create_particle_buffer(device: &wgpu::Device, count: u32) -> wgpu::Buffer {
    // wgpu zero-fills new buffers; life = 0 makes every particle spawn on the
    // first compute step, so no CPU-side initialisation is needed.
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("particles"),
        size: count as u64 * PARTICLE_SIZE,
        // COPY_DST so `clear` can zero it on a seek.
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn create_groups(
    device: &wgpu::Device,
    compute_layout: &wgpu::BindGroupLayout,
    render_layout: &wgpu::BindGroupLayout,
    // particles, params, view, budget
    [buffer, params, view, budget]: [&wgpu::Buffer; 4],
    fluid: &FluidBuffers,
) -> (wgpu::BindGroup, wgpu::BindGroup) {
    let compute = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("particle compute group"),
        layout: compute_layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: buffer.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 4, resource: budget.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 5, resource: fluid.params.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 6, resource: fluid.vel.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 7, resource: fluid.scratch.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 8, resource: fluid.accum.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 9, resource: fluid.look.as_entire_binding() },
        ],
    });
    let render = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("particle render group"),
        layout: render_layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 2, resource: buffer.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 3, resource: view.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 5, resource: fluid.params.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 10, resource: fluid.look.as_entire_binding() },
        ],
    });
    (compute, render)
}

fn build_pipelines(
    device: &wgpu::Device,
    shaders: &Shaders,
    compute_layout: &wgpu::BindGroupLayout,
    render_layout: &wgpu::BindGroupLayout,
) -> Result<Pipelines, String> {
    let source = shaders.load("particles.wgsl");
    // Cheap CPU check first (parse + compare struct sizes with Rust), so the
    // common mistakes give a clear message; the error scope catches the rest.
    shaders::check_bindings("particles.wgsl", &source, &expected_bindings())?;
    shaders::checked(device, || {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("particles.wgsl"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });

        let compute_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("particle compute"),
            bind_group_layouts: &[Some(compute_layout)],
            immediate_size: 0,
        });
        let compute = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("particle compute"),
            layout: Some(&compute_pl),
            module: &module,
            entry_point: Some("cs_update"),
            compilation_options: Default::default(),
            cache: None,
        });

        let render_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("particle render"),
            bind_group_layouts: &[Some(render_layout)],
            immediate_size: 0,
        });
        // Additive blending: each particle's light is added to what is
        // already there, so dense areas glow far above 1.0 in the HDR target.
        let additive = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let render = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("particle render"),
            layout: Some(&render_pl),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_particle"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_particle"),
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
        });
        // Soft matter: premultiplied "over" blending, so thick matter hides
        // what is behind it while its glow still adds light.
        let over = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        };
        let plane = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("matter plane"),
            layout: Some(&render_pl),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_plane"), buffers: &[], compilation_options: Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_plane"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: HDR_FORMAT,
                    blend: Some(wgpu::BlendState { color: over, alpha: additive }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let fluid = FluidPipelines::new(device, &module, &compute_pl);
        Pipelines { compute, render, fluid, plane }
    })
}

/// Particle weights are stored in 1/256 steps. Must equal WEIGHT_STEPS in
/// particles.wgsl (checked by a test).
pub(crate) const WEIGHT_STEPS: f32 = 256.0;

// The GPU particle is exactly 64 bytes with no spare field, so its `shape`
// u32 holds three values: the look in the low 15 bits, the grounded flag in
// bit 15, the weight (in 1/256 steps, 0..255.99) in the high 16 bits. These mirror pack_shape /
// shape_look / shape_weight_steps in particles.wgsl; keep them in step.

/// Look + weight -> the packed `shape` value (same maths as the shader).
/// Also used for `formation:` figures, which the CPU writes directly.
pub(crate) fn pack_shape(look: u32, weight: f32, grounded: bool) -> u32 {
    let steps = (weight.clamp(0.0, 255.99) * WEIGHT_STEPS + 0.5) as u32;
    (look & 0x7fff) | if grounded { 0x8000 } else { 0 } | (steps.min(65535) << 16)
}

/// The look (dot, chevron, ...) from a packed `shape`.
#[allow(dead_code)] // the GPU does the unpacking; this copy is for tests
pub(crate) fn shape_look(shape: u32) -> u32 {
    shape & 0x7fff
}

/// Whether wells, swirls and the wind leave this particle alone.
#[allow(dead_code)] // the GPU does the unpacking; this copy is for tests
pub(crate) fn shape_grounded(shape: u32) -> bool {
    shape & 0x8000 != 0
}

/// The weight from a packed `shape`.
#[allow(dead_code)] // the GPU does the unpacking; this copy is for tests
pub(crate) fn shape_weight(shape: u32) -> f32 {
    weight_from_steps(shape >> 16)
}

/// A count in 1/256 steps (one particle, or a sink's summed counter) -> weight.
pub(crate) fn weight_from_steps(steps: u32) -> f32 {
    steps as f32 / WEIGHT_STEPS
}

/// Byte offset of each `SimParams` field, by its WGSL name.
/// Checked against the shader at load time (see `shaders::check_bindings`).
pub(crate) fn sim_params_fields() -> Vec<(&'static str, usize)> {
    use std::mem::offset_of;
    vec![
        ("dt", offset_of!(SimParams, dt)),
        ("flow_time", offset_of!(SimParams, flow_time)),
        ("count", offset_of!(SimParams, count)),
        ("emitter_count", offset_of!(SimParams, emitter_count)),
        ("sink_count", offset_of!(SimParams, sink_count)),
        ("vortex_count", offset_of!(SimParams, vortex_count)),
        ("frame_seed", offset_of!(SimParams, frame_seed)),
        ("flow", offset_of!(SimParams, flow)),
        ("gravity", offset_of!(SimParams, gravity)),
        ("resolution", offset_of!(SimParams, resolution)),
        ("point_size", offset_of!(SimParams, point_size)),
        ("streak", offset_of!(SimParams, streak)),
        ("emitters", offset_of!(SimParams, emitters)),
        ("sinks", offset_of!(SimParams, sinks)),
        ("vortices", offset_of!(SimParams, vortices)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Packing a look and a weight into `shape` and reading them back gives
    /// the same look and (to the nearest 1/256) the same weight.
    #[test]
    fn shape_weight_round_trip() {
        for look in [0, 1, 6, 0x7fff] {
            for weight in [0.0, 0.25, 1.0, 3.7, 255.99] {
                for grounded in [false, true] {
                    let packed = pack_shape(look, weight, grounded);
                    assert_eq!(shape_look(packed), look);
                    assert_eq!(shape_grounded(packed), grounded);
                    assert!((shape_weight(packed) - weight).abs() <= 0.5 / WEIGHT_STEPS, "{weight}");
                }
            }
        }
        // Out of range weights are clamped, never spill into the look bits.
        assert_eq!(shape_look(pack_shape(2, 1000.0, false)), 2);
        assert!(!shape_grounded(pack_shape(2, 1000.0, false)));
        assert_eq!(shape_weight(pack_shape(2, -5.0, true)), 0.0);
    }
}
