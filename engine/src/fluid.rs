//! The flow field and matter states on the GPU (see shaders/fluid.wgsl).
//!
//! A 2D fluid lives on a plane in the 3D world. Every simulation step it is
//! advected, pushed by the scene's wells, swirls, emitters and wind, and
//! made incompressible; particles then ride it. Particles also add
//! themselves to a "look" grid on the same plane, which is drawn as one soft
//! continuous mass (clouds, accretion swirls) and tells the matter changes
//! how crowded it is.

use bytemuck::{Pod, Zeroable};

use crate::quality::REFERENCE_PARTICLES;
use crate::scene_file::{Facing, MAX_CHANGES, MAX_STATES, SceneState};

/// Jacobi pressure iterations per step (even: the result ends in layer 0).
/// The pressure is kept between steps, so few are needed.
pub const JACOBI_ITERATIONS: u32 = 20;
/// Channels per look cell in the matter sums; must equal CHANNELS in fluid.wgsl.
const CHANNELS: u64 = 6;
/// Look cells per flow cell along each side: the look is drawn finer than
/// the flow is solved.
const LOOK_PER_CELL: u32 = 1;

/// One matter state (4 x vec4). Matches `MatterState` in fluid.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct GpuState {
    pub color: [f32; 4],
    pub look: [f32; 4],
    pub motion: [f32; 4],
    pub more: [f32; 4],
}

/// One matter change (2 x vec4). Matches `Change` in fluid.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct GpuChange {
    pub a: [f32; 4],
    pub b: [f32; 4],
}

/// Matches `FluidParams` in fluid.wgsl byte for byte.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct GpuFluid {
    pub centre: [f32; 4],
    pub axis_u: [f32; 4],
    pub axis_v: [f32; 4],
    pub grid: [f32; 4],
    pub forces: [f32; 4],
    pub wind: [f32; 4],
    pub misc: [f32; 4],
    pub flags: [f32; 4],
    /// x = wells spin the flow, y = matter sinks into the wells' dents,
    /// z = how high matter floats above the dents, w = how fast matter far off the sheet glides onto it (0 = at once).
    pub dents: [f32; 4],
    pub states: [GpuState; MAX_STATES],
    pub changes: [GpuChange; MAX_CHANGES],
    /// White-hole spikes in the grid (`emitters[].spike`): [x, y, height,
    /// push]; height 0 = unused. Matter lying in the dents rides up them.
    pub spikes: [[f32; 4]; crate::lattice::MAX_BUMPS],
    /// Matter shading (all 0 = off): x = doppler, y = doppler speed,
    /// z = glow cap, w = horizon fade.
    pub shade: [f32; 4],
    /// x, y = horizon fade start, end distance; zw unused.
    pub horizon: [f32; 4],
    /// White holes that steer passing matter round them (`emitters[].deflect`):
    /// [x, y, strength, reach]; strength 0 = unused. Used by the particles
    /// and the flow even without a `fluid:` block.
    pub deflects: [[f32; 4]; crate::lattice::MAX_BUMPS],
    /// Galaxies round strong wells (all 0 = off): x = keep swirl, y = disc
    /// size, z = arms, w = arm strength.
    pub galaxy: [f32; 4],
    /// x = how tightly the arms wind, y = the arm pattern's angle; zw unused.
    pub arms: [f32; 4],
}

impl Default for GpuFluid {
    fn default() -> Self {
        // A tiny valid plane, so the shader never divides by zero.
        GpuFluid {
            axis_u: [1.0, 0.0, 0.0, 1.0],
            axis_v: [0.0, 1.0, 0.0, 1.0],
            grid: [1.0, 1.0, 1.0, 1.0],
            ..Zeroable::zeroed()
        }
    }
}

/// Flow cells along each side of the plane for a quality's `fluid_cells`
/// (the long side) and the plane's width / height.
pub fn grid_size(cells: u32, size: [f32; 2]) -> [u32; 2] {
    let cells = cells.max(8);
    let aspect = (size[0] / size[1].max(1e-3)).clamp(0.05, 20.0);
    if aspect >= 1.0 {
        [cells, ((cells as f32 / aspect).round() as u32).max(4)]
    } else {
        [((cells as f32 * aspect).round() as u32).max(4), cells]
    }
}

/// Pack this step's fluid and matter. `cells` is the quality's grid size,
/// `count` the particle buffer size (for the crowd scale).
pub fn pack(state: &SceneState, cells: u32, count: u32) -> GpuFluid {
    let mut g = GpuFluid::default();
    let m = &state.matter;
    for (slot, s) in g.states.iter_mut().zip(&m.states) {
        *slot = GpuState {
            color: [s.color[0], s.color[1], s.color[2], s.glow],
            look: [s.size, s.soft, s.carry, s.life],
            motion: [s.gravity, s.lift, s.drag, s.wander],
            more: [s.gather, s.stretch, s.churn, s.churn_size],
        };
    }
    for (slot, c) in g.changes.iter_mut().zip(&m.changes) {
        *slot = GpuChange {
            a: [c.from as f32, c.to as f32, c.when.gpu_id() as f32, if c.above { 1.0 } else { 0.0 }],
            b: [c.limit, c.chance, 0.0, 0.0],
        };
    }
    g.flags[0] = m.states.len().min(MAX_STATES) as f32;
    g.flags[1] = m.changes.len().min(MAX_CHANGES) as f32;
    for (slot, e) in g.deflects.iter_mut().zip(state.emitters.iter().filter(|e| e.deflect > 0.0)) {
        *slot = [e.pos.x, e.pos.y, e.deflect, e.deflect_radius];
    }
    let Some(f) = &state.fluid else { return g };
    let (u, v) = match f.facing {
        Facing::Front => ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        // Lying flat; its "up" points away from the default camera.
        Facing::Up => ([1.0, 0.0, 0.0], [0.0, 0.0, -1.0]),
    };
    let [nx, ny] = grid_size(cells, f.size);
    let look = [nx * LOOK_PER_CELL, ny * LOOK_PER_CELL];
    g.centre = [f.centre[0], f.centre[1], f.centre[2], f.carry];
    g.axis_u = [u[0], u[1], u[2], f.size[0]];
    g.axis_v = [v[0], v[1], v[2], f.size[1]];
    g.grid = [nx as f32, ny as f32, look[0] as f32, look[1] as f32];
    g.forces = [f.curl, f.calm, f.wells, f.swirls];
    g.wind = [f.wind[0], f.wind[1], f.gusts, f.push];
    g.misc = [f.lift, f.ground.unwrap_or(0.0), if f.ground.is_some() { 1.0 } else { 0.0 }, crowd_gain(look, f.size, count)];
    g.flags[2] = 1.0;
    g.flags[3] = f.thickness;
    // Dents follow the grid, which lies in the x-y plane: only a plane
    // facing front can follow them.
    let dent = if f.facing == Facing::Front { f.dent } else { 0.0 };
    g.dents = [f.spin, dent, f.hover, f.settle];
    g.shade = [f.doppler, f.doppler_speed, f.glow_cap, f.horizon_fade];
    g.horizon = [f.horizon_start, f.horizon_end.max(f.horizon_start + 0.01), 0.0, 0.0];
    g.galaxy = [f.keep_swirl, f.swirl_size, f.arms, f.arm_strength];
    g.arms = [f.arm_wind, f.arm_angle, 0.0, 0.0];
    if dent != 0.0 {
        if let Some(l) = &state.lattice {
            for (slot, s) in g.spikes.iter_mut().zip(&l.spikes) {
                *slot = *s;
            }
        }
    }
    g
}

/// Scale from "particles in a look cell" to crowd. The same matter gives the
/// same crowd whatever the particle count, grid size or plane size: 1 means
/// about the density of all reference particles spread over 10 square units.
fn crowd_gain(look: [u32; 2], size: [f32; 2], count: u32) -> f32 {
    let cell_area = (size[0] / look[0] as f32) * (size[1] / look[1] as f32);
    let per_area = REFERENCE_PARTICLES / count.max(1) as f32 / cell_area;
    per_area / (REFERENCE_PARTICLES / 10.0)
}

/// The fluid's GPU buffers, sized for the largest grid a quality allows
/// (a square of `cells` x `cells`), so a scene edit never reallocates.
pub struct FluidBuffers {
    pub cells: u32,
    pub params: wgpu::Buffer,
    pub vel: wgpu::Buffer,
    pub scratch: wgpu::Buffer,
    pub accum: wgpu::Buffer,
    pub look: wgpu::Buffer,
}

impl FluidBuffers {
    pub fn new(device: &wgpu::Device, cells: u32) -> FluidBuffers {
        let cells = cells.max(8);
        let n = (cells * cells) as u64;
        let look_n = n * (LOOK_PER_CELL * LOOK_PER_CELL) as u64;
        let storage = |label, size: u64, extra| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | extra,
                mapped_at_creation: false,
            })
        };
        FluidBuffers {
            cells,
            params: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("fluid params"),
                size: std::mem::size_of::<GpuFluid>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            // Two velocity layers (vec2f each), three scalar layers.
            vel: storage("fluid velocity", n * 2 * 8, wgpu::BufferUsages::empty()),
            scratch: storage("fluid scratch", n * 3 * 4, wgpu::BufferUsages::empty()),
            accum: storage("matter sums", look_n * CHANNELS * 4, wgpu::BufferUsages::empty()),
            // Two look layers + the row-blurred sums (3 vec4 per cell).
            look: storage("matter look", look_n * 5 * 16, wgpu::BufferUsages::empty()),
        }
    }

    /// Calm water, no matter (a seek).
    pub fn clear(&self, encoder: &mut wgpu::CommandEncoder) {
        for b in [&self.vel, &self.scratch, &self.accum, &self.look] {
            encoder.clear_buffer(b, 0, None);
        }
    }
}

/// The fluid's compute pipelines, one per pass, in the order they run.
pub struct FluidPipelines {
    pub advect: wgpu::ComputePipeline,
    pub curl: wgpu::ComputePipeline,
    pub confine: wgpu::ComputePipeline,
    pub divergence: wgpu::ComputePipeline,
    pub jacobi_ab: wgpu::ComputePipeline,
    pub jacobi_ba: wgpu::ComputePipeline,
    pub project: wgpu::ComputePipeline,
    pub blur_rows: wgpu::ComputePipeline,
    pub resolve: wgpu::ComputePipeline,
}

impl FluidPipelines {
    pub fn new(device: &wgpu::Device, module: &wgpu::ShaderModule, layout: &wgpu::PipelineLayout) -> FluidPipelines {
        let make = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(layout),
                module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        FluidPipelines {
            advect: make("cs_advect"),
            curl: make("cs_curl"),
            confine: make("cs_confine"),
            divergence: make("cs_divergence"),
            jacobi_ab: make("cs_jacobi_ab"),
            jacobi_ba: make("cs_jacobi_ba"),
            project: make("cs_project"),
            blur_rows: make("cs_blur_rows"),
            resolve: make("cs_resolve"),
        }
    }

    /// Record one fluid step into `pass` (the bind group is already set).
    pub fn encode_flow(&self, pass: &mut wgpu::ComputePass, grid: [u32; 2]) {
        let groups = |p: &mut wgpu::ComputePass, pipe| {
            p.set_pipeline(pipe);
            p.dispatch_workgroups(grid[0].div_ceil(8), grid[1].div_ceil(8), 1);
        };
        groups(pass, &self.advect);
        groups(pass, &self.curl);
        groups(pass, &self.confine);
        groups(pass, &self.divergence);
        for _ in 0..JACOBI_ITERATIONS / 2 {
            groups(pass, &self.jacobi_ab);
            groups(pass, &self.jacobi_ba);
        }
        groups(pass, &self.project);
    }

    /// Record the look resolve (after the particles added their matter).
    pub fn encode_resolve(&self, pass: &mut wgpu::ComputePass, look: [u32; 2]) {
        for pipe in [&self.blur_rows, &self.resolve] {
            pass.set_pipeline(pipe);
            pass.dispatch_workgroups(look[0].div_ceil(8), look[1].div_ceil(8), 1);
        }
    }
}

/// Look grid size for a packed fluid.
pub fn look_size(g: &GpuFluid) -> [u32; 2] {
    [g.grid[2] as u32, g.grid[3] as u32]
}

/// Flow grid size for a packed fluid.
pub fn flow_size(g: &GpuFluid) -> [u32; 2] {
    [g.grid[0] as u32, g.grid[1] as u32]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_fluid_layout() {
        // 9 vec4 header + states + changes + spikes, all 16-byte rows.
        assert_eq!(std::mem::size_of::<GpuState>(), 64);
        assert_eq!(std::mem::size_of::<GpuChange>(), 32);
        assert_eq!(std::mem::size_of::<GpuFluid>(), 9 * 16 + MAX_STATES * 64 + MAX_CHANGES * 32 + crate::lattice::MAX_BUMPS * 16 + 2 * 16 + crate::lattice::MAX_BUMPS * 16 + 2 * 16);
    }

    #[test]
    fn grid_follows_the_plane_shape() {
        assert_eq!(grid_size(256, [4.0, 2.0]), [256, 128]);
        assert_eq!(grid_size(256, [2.0, 4.0]), [128, 256]);
        assert_eq!(grid_size(256, [3.0, 3.0]), [256, 256]);
    }

    #[test]
    fn crowd_does_not_depend_on_resolution_or_count() {
        let a = crowd_gain([256, 128], [4.0, 2.0], 400_000);
        // Twice the cells per side: each cell holds a quarter as many particles.
        let b = crowd_gain([512, 256], [4.0, 2.0], 400_000);
        assert!((b / a - 4.0).abs() < 1e-4);
        // Twice the particles: each counts half.
        let c = crowd_gain([256, 128], [4.0, 2.0], 800_000);
        assert!((a / c - 2.0).abs() < 1e-4);
    }
}
