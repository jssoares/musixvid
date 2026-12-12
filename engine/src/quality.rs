//! Quality settings: how much *detail* we render. They must never change
//! musical behaviour (timing, which events react, motion), only fidelity.

#[derive(Debug, Clone, PartialEq)]
pub struct Quality {
    pub name: &'static str,
    /// Scene resolution relative to the primary output window.
    pub render_scale: f32,
    pub particle_count: u32,
    /// Number of bloom mip levels (more = wider, softer glow).
    pub bloom_levels: u32,
    /// Frames per second limit; 0 = uncapped.
    pub fps_cap: u32,
    /// Flow cells along the long side of the `fluid:` plane.
    pub fluid_cells: u32,
}

pub const PRESETS: [Quality; 4] = [
    Quality { name: "Low/iGPU", render_scale: 0.5, particle_count: 200_000, bloom_levels: 4, fps_cap: 60, fluid_cells: 128 },
    Quality { name: "Medium", render_scale: 0.75, particle_count: 400_000, bloom_levels: 5, fps_cap: 60, fluid_cells: 192 },
    Quality { name: "High", render_scale: 1.0, particle_count: 1_000_000, bloom_levels: 6, fps_cap: 120, fluid_cells: 256 },
    Quality { name: "Ultra/4K", render_scale: 1.0, particle_count: 2_000_000, bloom_levels: 7, fps_cap: 120, fluid_cells: 384 },
];

/// Particles the look is tuned for. Per-particle brightness is scaled by
/// `REFERENCE_PARTICLES / count`, so more particles means finer detail, not a
/// brighter image.
pub const REFERENCE_PARTICLES: f32 = 400_000.0;

impl Default for Quality {
    fn default() -> Self {
        PRESETS[0].clone()
    }
}
