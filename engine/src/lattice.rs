//! Background lattice: a faint grid of lines drawn into the HDR scene before
//! the particles (so it blooms and tonemaps like everything else).
//!
//! The grid has no mesh: `lattice.wgsl` builds every vertex from its index.
//! The CPU only fills one small uniform per frame (`pack`) and says how many
//! vertices to draw.

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::camera::{Camera, DepthParams, Projection, ViewUniform};
use crate::gpu::HDR_FORMAT;
use crate::particles::uniform_entry;
use crate::scene_file::{LatticeState, SinkState};
use crate::haze::Haze;
use crate::shaders::{self, Shaders};

/// Straight pieces per line; enough for smooth bends around the wells.
pub const SEGMENTS: u32 = 96;
/// Lines on each side of the centre line, at most (keeps a tiny spacing
/// from asking for millions of vertices).
pub const MAX_LINES_PER_SIDE: u32 = 150;
/// The shader has room for this many sinks (the same limit as the
/// particle shader, so it is defined once, in scene.rs).
pub use crate::scene::MAX_SINKS;
/// ... and this many patches of finer grid round fed wells (`lattice.feed`).
/// scene_file/feed.rs uses this one too.
pub const MAX_SPOTS: usize = 8;
/// Fine lines either side of a patch's centre, at most (quarter spacing).
pub const FINE_LINES: u32 = 64;
/// Straight pieces per fine line (they are short).
pub const FINE_SEGMENTS: u32 = 32;

/// One sink as the shader sees it. Must match `LatticeSink` in lattice.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct LatticeSink {
    /// xyz = position, w = strength.
    pub pos_strength: [f32; 4],
    /// x = radius, rest unused (uniform arrays step in 16 bytes).
    pub radius: [f32; 4],
}

/// The lattice uniform. Must match `LatticeParams` in lattice.wgsl byte for
/// byte (checked by a test in shaders.rs).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct LatticeParams {
    /// xyz = centre, w = spacing.
    pub center: [f32; 4],
    /// x, y = half width / height, z = time in seconds, w = wells.
    pub half: [f32; 4],
    /// rgb = colour * intensity, a = scroll x (lines, 0..1).
    pub color: [f32; 4],
    /// x = amplitude, y = speed (rad/s), z = 2*pi / wavelength, w = scroll y (lines).
    pub wave: [f32; 4],
    /// x = mountain height, y = roughness, z = valley width, w = wind.
    pub terrain: [f32; 4],
    /// x = bend every, y = seed, z = snow line, w = 1 if terrain is on.
    pub terrain2: [f32; 4],
    /// xy = how far the land has scrolled (scene units), z = `thin` (0 = off).
    pub land_offset: [f32; 4],
    /// rgb = low land / high land / snow colour * intensity.
    pub low: [f32; 4],
    pub high: [f32; 4],
    pub snow: [f32; 4],
    pub lines_x: u32,
    pub lines_y: u32,
    pub segments: u32,
    pub sink_count: u32,
    pub sinks: [LatticeSink; MAX_SINKS],
    /// `lattice.feed`: x = spots, y = fine lines either side of a spot,
    /// z = segments per fine line, w unused. All 0 = no fine lines.
    /// `feed.wide` instead: x = 0, y = fronts, z = 0, w = finer lines drawn
    /// per normal cell over the whole plane (1 = halves, 3 = halves and
    /// quarters, 0 = none); the plane-wide level rides in `land_offset.w`.
    pub fine: [u32; 4],
    /// Two per spot: [xyz = centre, w = fed], [x = reach, y = glow, 0, 0].
    pub spots: [[f32; 4]; 2 * MAX_SPOTS],
    /// `lattice.feed.inflow`: x = wells that squeeze the grid (0 = off),
    /// y = 1 for `lattice.thin_even`, z, w unused. Per well, `sinks[i].radius` carries
    /// [radius, squeeze (halvings at the core), 0, reach].
    pub flow: [u32; 4],
    /// White holes: hills in the grid, [x, y, height, 0] (height 0 = unused).
    pub bumps: [[f32; 4]; MAX_BUMPS],
    /// White holes: spikes in the grid, [x, y, height, push] (both 0 = unused).
    pub spikes: [[f32; 4]; MAX_BUMPS],
    /// `lattice.hole_tint`: rgb = colour down a well (x intensity), w = how
    /// much (0 = off, the shader skips it).
    pub tint_well: [f32; 4],
    /// rgb = colour at a spike's tip (x intensity), w = how much.
    pub tint_spike: [f32; 4],
    /// `container.grid_fade`: x = how much the far grid fades into the
    /// haze (0 = off, the shader skips it); yzw unused.
    pub haze: [f32; 4],
}

/// The shader has room for this many hills (`emitters[].bump`).
pub const MAX_BUMPS: usize = 4;

/// `inflow`: a well squeezes the grid out to this many times its radius
/// (the dent is all but flat there).
pub const FLOW_REACH: f32 = 2.5;
/// `inflow`: the squeezed lines bend round the wells, so every line gets
/// this many times more segments.
const SQUEEZE_SEGMENTS: u32 = 3;

impl LatticeParams {
    /// Vertices to draw: two per segment, `SEGMENTS` per line.
    pub fn vertex_count(&self) -> u32 {
        let lines = (2 * self.lines_x + 1) + (2 * self.lines_y + 1);
        // Fine lines round fed wells: per spot, (2n + 1) each way.
        let [spots, n, fine_segments, _] = self.fine;
        let fine = spots * 2 * (2 * n + 1) * fine_segments * 2;
        // `feed.wide`: finer lines over the whole plane, like the normal ones.
        let plane = self.fine[3] * lines * self.segments * 2;
        lines * self.segments * 2 + fine + plane
    }
}

/// Turn the scene's lattice into the shader uniform. `time` drives the
/// sway; `aspect` is output width / height.
pub fn pack(l: &LatticeState, sinks: &[SinkState], camera: &Camera, aspect: f32, time: f32) -> LatticeParams {
    // Too small a spacing would mean a solid sheet of lines.
    let spacing = l.spacing.max(0.005);
    let [half_w, half_h] = half_extent(l, camera, aspect);
    let lines = |half: f32| ((half / spacing) as u32).min(MAX_LINES_PER_SIDE);
    // A wavelength near 0 would be a huge phase step: treat it as "all
    // lines sway together" instead.
    let k = if l.wavelength.abs() > 1e-3 { std::f32::consts::TAU / l.wavelength } else { 0.0 };

    let mut params = LatticeParams {
        center: [l.pos.x, l.pos.y, l.pos.z, spacing],
        half: [half_w, half_h, time, l.wells],
        // The spare `w`s carry the scroll (in lines) for x and y.
        color: [l.color[0], l.color[1], l.color[2], l.scroll[0]],
        wave: [l.wave_amplitude, l.wave_speed, k, l.scroll[1]],
        lines_x: lines(half_w),
        lines_y: lines(half_h),
        segments: SEGMENTS,
        sink_count: sinks.len().min(MAX_SINKS) as u32,
        ..LatticeParams::default()
    };
    // No terrain: all zero, and terrain2.w = 0 tells the shader to skip it.
    if let Some(t) = &l.terrain {
        // Mountains need finer lines than a flat grid's gentle dents.
        params.segments = SEGMENTS * 2;
        let (shape, rgb) = (&t.land.terrain, |c: [f32; 3]| [c[0], c[1], c[2], 0.0]);
        params.terrain = [shape.height, shape.roughness, shape.valley_width, shape.wind];
        params.terrain2 = [shape.bend_every, shape.seed, t.snow_line, 1.0];
        params.land_offset = [t.land.offset[0], t.land.offset[1], 0.0, 0.0];
        params.low = rgb(t.low);
        params.high = rgb(t.high);
        params.snow = rgb(t.snow);
    }
    for (slot, b) in params.bumps.iter_mut().zip(&l.bumps) {
        *slot = *b;
    }
    for (slot, b) in params.spikes.iter_mut().zip(&l.spikes) {
        *slot = *b;
    }
    // `lattice.hole_tint`: the colour shift down wells and up spikes.
    if l.hole_tint > 0.0 {
        let [r, g, b] = l.well_color;
        params.tint_well = [r, g, b, l.hole_tint];
        let [r, g, b] = l.spike_color;
        params.tint_spike = [r, g, b, l.hole_tint];
    }
    params.haze[0] = l.haze_fade;
    // `lattice.thin` rides in the spare z (0 = off: the shader skips it).
    params.land_offset[2] = l.thin;
    for (slot, s) in params.sinks.iter_mut().zip(sinks) {
        slot.pos_strength = [s.pos.x, s.pos.y, s.pos.z, s.strength];
        slot.radius = [s.radius, 0.0, 0.0, 0.0];
    }
    // `inflow`: each well squeezes the grid's own lines in towards its
    // core (see lattice.wgsl); nothing extra is drawn.
    if !l.inflow.is_empty() {
        params.flow = [sinks.len().min(MAX_SINKS) as u32, 0, 0, 0];
        params.segments *= SQUEEZE_SEGMENTS;
        for (slot, (s, &u)) in params.sinks.iter_mut().zip(sinks.iter().zip(&l.inflow)) {
            slot.radius = [s.radius, u, 0.0, s.radius * FLOW_REACH];
        }
    }
    // `lattice.thin_even`: fade by the cell's smaller on-screen side.
    params.flow[1] = l.thin_even as u32;
    // Fine lines round fed wells: every patch is as big as the widest
    // reach, in quarter spacings (at least one line, at most FINE_LINES).
    let spots = &l.feed[..l.feed.len().min(MAX_SPOTS)];
    if let Some(level) = l.feed_plane {
        // `feed.wide`: one set of finer lines over the whole grid; each
        // spot is a front. Only draw them while something is fed, and the
        // quarter lines only once something is fed past halves.
        let most = spots.iter().map(|s| s.fed).fold(level, f32::max);
        let per_cell = if most > 1.0 { 3 } else if most > 0.0 { 1 } else { 0 };
        params.fine = [0, spots.len() as u32, 0, per_cell];
        params.land_offset[3] = level;
        for (i, s) in spots.iter().enumerate() {
            params.spots[2 * i] = [s.pos.x, s.pos.y, s.pos.z, s.fed];
            params.spots[2 * i + 1] = [s.radius, s.glow, crate::scene_file::FEED_FRONT, 0.0];
        }
    } else if !spots.is_empty() && l.inflow.is_empty() {
        // (With `inflow` and no `wide`, the squeezed lines are the finer
        // grid: no square patches on top of it.)
        let reach = spots.iter().map(|s| s.radius).fold(0.0, f32::max);
        let n = ((reach / (spacing * 0.25)).ceil() as u32).clamp(1, FINE_LINES);
        params.fine = [spots.len() as u32, n, FINE_SEGMENTS, 0];
        for (i, s) in spots.iter().enumerate() {
            params.spots[2 * i] = [s.pos.x, s.pos.y, s.pos.z, s.fed];
            params.spots[2 * i + 1] = [s.radius, s.glow, 0.0, 0.0];
        }
    }
    params
}

/// Half width and height of the grid. A `size` of 0 means "fill the frame":
/// cover what the camera sees at the grid's depth, with a margin so camera
/// roll and the edge fade never show a border.
fn half_extent(l: &LatticeState, camera: &Camera, aspect: f32) -> [f32; 2] {
    // Visible half height of the SHORT side of the output at the grid.
    let (short, margin) = match camera.projection {
        // Orthographic: the short side always spans -1..1.
        Projection::Orthographic => (1.0, 1.3),
        // Perspective: `fov` is across the short side; a tilted camera
        // sees further along the plane, hence the bigger margin.
        Projection::Perspective => {
            let distance = (camera.pos - l.pos).length();
            (distance * (camera.fov.to_radians() * 0.5).tan(), 1.6)
        }
    };
    let long = short * aspect.max(1.0 / aspect.max(1e-3));
    // Square, so a rolling camera never sees a corner.
    let auto = long * margin;
    let pick = |size: f32| if size > 0.0 { size * 0.5 } else { auto };
    [pick(l.size[0]), pick(l.size[1])]
}

/// The sizes the Rust side binds, per binding slot of lattice.wgsl.
pub(crate) fn expected_bindings() -> [shaders::ExpectedBinding; 2] {
    use shaders::ExpectedBinding as B;
    [
        B { group: 0, binding: 0, size: std::mem::size_of::<LatticeParams>() as u64, name: "LatticeParams", fields: lattice_params_fields() },
        B { group: 0, binding: 1, size: std::mem::size_of::<ViewUniform>() as u64, name: "ViewUniform", fields: vec![] },
    ]
}

pub struct Lattice {
    params: wgpu::Buffer,
    view: wgpu::Buffer,
    layout: wgpu::BindGroupLayout,
    group: wgpu::BindGroup,
    pipeline: wgpu::RenderPipeline,
    /// 0 when the scene has no lattice (nothing is drawn).
    vertices: u32,
    /// `container:`: the background haze (drawn first, see `particles`).
    pub haze: Haze,
}

impl Lattice {
    pub fn new(device: &wgpu::Device, shaders: &Shaders) -> Lattice {
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("lattice params"),
            contents: bytemuck::bytes_of(&LatticeParams::default()),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let default_view = ViewUniform::new(&Camera::default(), &DepthParams::default(), 16.0 / 9.0);
        let view = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("lattice view"),
            contents: bytemuck::bytes_of(&default_view),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lattice layout"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX, std::mem::size_of::<LatticeParams>() as u64),
                uniform_entry(1, wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT, std::mem::size_of::<ViewUniform>() as u64),
            ],
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lattice group"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: view.as_entire_binding() },
            ],
        });
        let pipeline = shaders::build_at_startup("lattice.wgsl", shaders, |s| build_pipeline(device, s, &layout));
        Lattice { params, view, layout, group, pipeline, vertices: 0, haze: Haze::new(device, shaders) }
    }

    /// Rebuild the pipeline from the (edited) shader on disk. On any error
    /// the old pipeline stays in use and the error is returned for logging.
    pub fn reload(&mut self, device: &wgpu::Device, shaders: &Shaders) -> Result<(), String> {
        self.pipeline = build_pipeline(device, shaders, &self.layout)?;
        self.haze.reload(device, shaders)
    }

    /// Upload this frame's lattice; `None` (no `lattice:` in the scene)
    /// turns drawing off.
    pub fn write(&mut self, queue: &wgpu::Queue, params: Option<&LatticeParams>, view: &ViewUniform) {
        self.vertices = params.map_or(0, |p| p.vertex_count());
        if let Some(p) = params {
            queue.write_buffer(&self.params, 0, bytemuck::bytes_of(p));
            queue.write_buffer(&self.view, 0, bytemuck::bytes_of(view));
        }
    }

    /// Draw into an already open pass on the HDR scene texture.
    pub fn draw(&self, pass: &mut wgpu::RenderPass) {
        if self.vertices == 0 {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.draw(0..self.vertices, 0..1);
    }
}

fn build_pipeline(
    device: &wgpu::Device,
    shaders: &Shaders,
    layout: &wgpu::BindGroupLayout,
) -> Result<wgpu::RenderPipeline, String> {
    let source = shaders.load("lattice.wgsl");
    // Same two-step safety net as the particles: CPU check, then error scope.
    shaders::check_bindings("lattice.wgsl", &source, &expected_bindings())?;
    shaders::checked(device, || {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("lattice.wgsl"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("lattice"),
            bind_group_layouts: &[Some(layout)],
            immediate_size: 0,
        });
        // Additive, like the particles: overlapping lines glow brighter.
        let additive = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("lattice"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_lattice"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_lattice"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: HDR_FORMAT,
                    blend: Some(wgpu::BlendState { color: additive, alpha: additive }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::LineList, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    })
}

/// Byte offset of each `LatticeParams` field, by its WGSL name.
/// Checked against the shader at load time (see `shaders::check_bindings`).
pub(crate) fn lattice_params_fields() -> Vec<(&'static str, usize)> {
    use std::mem::offset_of;
    vec![
        ("center", offset_of!(LatticeParams, center)),
        ("half", offset_of!(LatticeParams, half)),
        ("color", offset_of!(LatticeParams, color)),
        ("wave", offset_of!(LatticeParams, wave)),
        ("terrain", offset_of!(LatticeParams, terrain)),
        ("terrain2", offset_of!(LatticeParams, terrain2)),
        ("land_offset", offset_of!(LatticeParams, land_offset)),
        ("low", offset_of!(LatticeParams, low)),
        ("high", offset_of!(LatticeParams, high)),
        ("snow", offset_of!(LatticeParams, snow)),
        ("lines_x", offset_of!(LatticeParams, lines_x)),
        ("lines_y", offset_of!(LatticeParams, lines_y)),
        ("segments", offset_of!(LatticeParams, segments)),
        ("sink_count", offset_of!(LatticeParams, sink_count)),
        ("sinks", offset_of!(LatticeParams, sinks)),
        ("fine", offset_of!(LatticeParams, fine)),
        ("spots", offset_of!(LatticeParams, spots)),
        ("flow", offset_of!(LatticeParams, flow)),
        ("tint_well", offset_of!(LatticeParams, tint_well)),
        ("tint_spike", offset_of!(LatticeParams, tint_spike)),
        ("haze", offset_of!(LatticeParams, haze)),
    ]
}

/// `lattice.core`: one solid black sphere per black hole (a sink that pulls
/// and dents the grid), centred on the bottom of its funnel, its radius
/// `core.size` x the funnel's depth, so it grows and shrinks with the hole.
/// The funnel bottom is the same dent the shader works out (every sink's
/// pull, at this sink's centre). Nothing is added when `core.size` is 0.
pub fn add_cores(view: &mut ViewUniform, l: Option<&LatticeState>, sinks: &[SinkState]) {
    let Some(l) = l else { return };
    if l.core_size <= 0.0 || l.wells == 0.0 {
        return;
    }
    let sinks = &sinks[..sinks.len().min(MAX_SINKS)];
    let pull = |s: &SinkState| (l.wells * s.strength).clamp(-0.9, 0.9);
    // Photon ring: a warm white, towards amber.
    let ring = [1.0, 0.78, 0.5].map(|c| c * l.core_ring);
    view.bend[3] = l.core_fade_grid;
    for s in sinks.iter().filter(|s| pull(s) > 0.0) {
        let (p, r) = (pull(s), s.radius.max(1e-3));
        let radius = l.core_size * p * r;
        // The ball rests in the funnel like a marble in a cone: its centre
        // sits where the funnel wall is as wide as the ball. A grid point at
        // distance q from the centre is pulled in to q (1 - p g) and down by
        // p r g (g = exp(-q^2 / r^2)); that only grows with q, so bisect.
        // (Not the very tip: the lines fade out before they reach it, so a
        // ball there would sit below the funnel you can see.)
        let (mut lo, mut hi) = (0.0f32, 3.0 * r);
        for _ in 0..30 {
            let q = 0.5 * (lo + hi);
            if q * (1.0 - p * (-(q * q) / (r * r)).exp()) < radius {
                lo = q;
            } else {
                hi = q;
            }
        }
        let mut z = l.pos.z - p * r * (-(lo * lo) / (r * r)).exp();
        // The other wells' dents there.
        for o in sinks.iter().filter(|o| !std::ptr::eq(*o, s)) {
            let rr = o.radius.max(1e-3);
            let d = o.pos.truncate() - s.pos.truncate();
            z -= pull(o) * (-d.length_squared() / (rr * rr)).exp() * rr;
        }
        // `core.glow`: the disc matter's colour, as bright as the hole is
        // fed now (a starving hole: no glow at all).
        let glow = if l.core_glow > 0.0 {
            let fed = l.core_fed.iter().find(|(k, _)| *k == s.key).map_or(0.0, |(_, f)| *f);
            let [r, g, b] = l.core_glow_color.map(|c| c * l.core_glow * fed);
            [r, g, b, l.core_spin * l.core_lopsided, l.core_width.max(1e-3)]
        } else {
            [0.0; 5]
        };
        view.add_core(glam::Vec3::new(s.pos.x, s.pos.y, z), radius, ring, glow);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    fn state() -> LatticeState {
        LatticeState { spacing: 0.2, color: [1.0; 3], wavelength: 8.0, wave_speed: 1.5, ..LatticeState::default() }
    }

    #[test]
    fn fills_the_frame_in_landscape_and_portrait() {
        let cam = Camera::default(); // orthographic
        for aspect in [16.0 / 9.0, 9.0 / 16.0] {
            let p = pack(&state(), &[], &cam, aspect, 0.0);
            // The long side of the frame is 1.78 at both orientations.
            assert!(p.half[0] >= 1.78 && p.half[1] >= 1.78, "{aspect}: {:?}", p.half);
            assert_eq!(p.lines_x, (p.half[0] / 0.2) as u32);
        }
    }

    #[test]
    fn explicit_size_and_line_cap() {
        let mut l = state();
        l.size = [2.0, 1.0];
        let p = pack(&l, &[], &Camera::default(), 1.78, 0.0);
        assert_eq!([p.half[0], p.half[1]], [1.0, 0.5]);
        assert_eq!((p.lines_x, p.lines_y), (5, 2));
        assert_eq!(p.vertex_count(), (11 + 5) * SEGMENTS * 2);

        l.spacing = 0.0; // a bound spacing can reach 0: clamped, then capped
        let p = pack(&l, &[], &Camera::default(), 1.78, 0.0);
        assert!(p.center[3] > 0.0 && p.lines_x == MAX_LINES_PER_SIDE);
    }

    #[test]
    fn packs_the_terrain_only_when_there_is_one() {
        let p = pack(&state(), &[], &Camera::default(), 1.0, 0.0);
        assert_eq!(p.terrain2[3], 0.0); // flat: the shader skips the land
        let land = crate::terrain::Land { terrain: crate::terrain::Terrain::default(), offset: [0.0, -3.0], base_z: 0.0 };
        let t = crate::scene_file::TerrainState { land, snow_line: 0.8, low: [0.1; 3], high: [0.2; 3], snow: [1.0; 3] };
        let p = pack(&LatticeState { terrain: Some(t), ..state() }, &[], &Camera::default(), 1.0, 0.0);
        assert_eq!(p.terrain2, [6.0, 1.0, 0.8, 1.0]);
        assert_eq!(p.land_offset[1], -3.0);
        assert_eq!(p.snow[..3], [1.0; 3]);
    }

    #[test]
    fn packs_at_most_eight_sinks() {
        let sink = |i: usize| SinkState::plain(&format!("s{i}"), &format!("s{i}"), Vec3::new(i as f32, 0.5, 0.0), 1.0, 0.3);
        let sinks: Vec<SinkState> = (0..10).map(sink).collect();
        let p = pack(&state(), &sinks, &Camera::default(), 1.0, 0.0);
        assert_eq!(p.sink_count, 8);
        assert_eq!(p.sinks[7].pos_strength, [7.0, 0.5, 0.0, 1.0]);
        assert_eq!(p.sinks[7].radius[0], 0.3);
    }
}
