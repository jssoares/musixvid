//! SceneState -> GPU: packs one evaluated scene frame into the plain
//! `#[repr(C)]` structs the shaders read.
//!
//! The scene file decides *what* happens (scene_file/); this module only
//! turns its answer into bytes. Every struct here must match its WGSL twin
//! byte for byte; tests in shaders.rs compare the sizes with naga.

use bytemuck::{Pod, Zeroable};
use glam::Vec3;

use crate::camera::{Camera, DepthParams, Projection};
use crate::scene_file::{self, SceneState};

/// Limits of scene format v1 (also the WGSL array sizes).
pub const MAX_EMITTERS: usize = 32;
pub const MAX_SINKS: usize = 8;
pub const MAX_VORTICES: usize = 8;
/// At most this many spawners (a scene-format limit; checked in validate).
pub const MAX_SPAWNERS: usize = 16;

/// One emitter on the GPU (6 x vec4 = 96 bytes). Matches `Emitter` in particles.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct GpuEmitter {
    /// xyz position, w = particle shape id (`ParticleShape::gpu_id`).
    pub pos: [f32; 4],
    /// xyz unit direction (zero = all directions), w = cos(half spread).
    pub dir: [f32; 4],
    /// speed min, speed max, life min, life max (seconds).
    pub speed_life: [f32; 4],
    /// rgb = linear colour already multiplied by intensity, w = size.
    pub color: [f32; 4],
    /// x = burst particles this frame (the rest of the budget is continuous
    /// emission), y = burst velocity 0..1, z = burst pitch 0..1 or -1, w = the
    /// frame's whole budget (burst + continuous).
    pub burst: [f32; 4],
    /// x = particle weight (mass it adds to a sink), y = first ring slot of
    /// this step's spawns, z = 1 grounded, w = starting matter state + 1.
    pub extra: [f32; 4],
}

/// One sink (4 x vec4). Matches `Sink` in particles.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct GpuSink {
    /// xyz position, w = strength (negative repels).
    pub pos: [f32; 4],
    /// x = radius, y = hold seconds if it absorbs (0 = doesn't), z = release force this frame (0 = none),
    /// w = where the particles held in this slot LAST frame go now (j + 1 =
    /// slot j, 0 = their sink is gone: release them).
    pub params: [f32; 4],
    /// Accretion disc: x = radius (0 = no disc), y = spin (radians per
    /// second), z = share of antiparticles (0..1), w = radius of the solid
    /// ball (body `sphere: true`) that hides particles behind it, 0 = none.
    pub disc: [f32; 4],
    /// xyz = how fast the sink moves (scene units per second), so its disc
    /// can travel with it; w = radius of its eating core (0 = eats nothing).
    pub vel: [f32; 4],
}

/// One vortex (2 x vec4). Matches `Vortex` in particles.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct GpuVortex {
    /// xyz position, w = strength (sign = spin direction).
    pub pos: [f32; 4],
    /// xyz unit spin axis, w = radius.
    pub axis: [f32; 4],
}

/// Everything the particle shaders need per frame. Matches `Params` in
/// particles.wgsl byte for byte.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct SimParams {
    pub dt: f32,
    pub flow_time: f32,
    pub aspect: f32,
    pub count: u32,

    pub emitter_count: u32,
    pub sink_count: u32,
    pub vortex_count: u32,
    pub frame_seed: f32,

    /// x = noise scale, y = strength, z = depth (0 = flat 2D swirl), w = drag.
    pub flow: [f32; 4],
    /// xyz = gravity, w = particle gain (brightness per particle).
    pub gravity: [f32; 4],

    pub resolution: [f32; 2],
    pub point_size: f32,
    pub streak: f32,

    pub emitters: [GpuEmitter; MAX_EMITTERS],
    pub sinks: [GpuSink; MAX_SINKS],
    pub vortices: [GpuVortex; MAX_VORTICES],
}

impl Default for SimParams {
    fn default() -> Self {
        SimParams {
            flow: [1.4, 0.0, 0.0, 1.8],
            point_size: 0.004,
            streak: 0.04,
            resolution: [1280.0, 720.0],
            aspect: 16.0 / 9.0,
            ..Zeroable::zeroed()
        }
    }
}

/// A matter state id -> its slot + 1 as the GPU wants it (0 = none).
fn matter_slot(ids: &[String], id: &str) -> f32 {
    ids.iter().position(|s| s == id).map_or(0.0, |i| (i + 1) as f32)
}

/// Per-emitter spawn count for this step. Each emitter gets a contiguous
/// range of particle slots (see `ScenePacker::pack`), so which slot gets which
/// spawn is decided on the CPU, not by the GPU's thread order.
pub type SpawnBudget = [i32; MAX_EMITTERS];

/// Turns a `SceneState` into GPU structs. Holds the little state that must
/// carry over between frames (fractional continuous emission, flow time).
#[derive(Default)]
pub struct ScenePacker {
    /// Continuous emission left over from previous frames (fractions of a particle).
    carry: [f32; MAX_EMITTERS],
    flow_time: f32,
    /// Next free slot of the particle ring: spawns are handed out in order
    /// around the particle buffer, like seats on a carousel.
    ring: u32,
    /// Which sink (`SinkState::key`) sat in each GPU slot last frame, so held
    /// particles can follow their sink to its new slot (see `mass::slot_remap`).
    /// WHY Arc: the GPU readback keeps this frame's list while in flight;
    /// sharing it avoids copying every key String each frame.
    slot_keys: std::sync::Arc<[String]>,
    /// Where the sink in each GPU slot was last frame (for `GpuSink::vel`).
    slot_pos: [Vec3; MAX_SINKS],
    /// `formation:` figures packed this step: (first ring slot, particles),
    /// for `Particles::write_formations` to copy into the buffer.
    pub formations: Vec<(u32, Vec<crate::formation::GpuParticle>)>,
}

impl ScenePacker {
    /// This frame's sinks by GPU slot (valid after `pack`), for the readback.
    pub fn slot_keys(&self) -> std::sync::Arc<[String]> {
        self.slot_keys.clone()
    }

    /// Pack one simulation step. `dt` in seconds, `seed` the step's seed
    /// (`sim_clock::Substep::seed`), `count` the particle buffer size.
    /// Returns the uniform and the spawn budget (burst + continuous particles
    /// per emitter).
    pub fn pack(&mut self, state: &SceneState, dt: f32, aspect: f32, seed: u32, count: u32) -> (SimParams, SpawnBudget) {
        // Slots travel to the GPU as f32, exact only below 2^24.
        let count = count.clamp(1, 1 << 24);
        self.ring %= count;
        let f = &state.fields;
        // Flow speed animates the noise; integrating here keeps it smooth
        // when the speed itself changes.
        self.flow_time = (self.flow_time + f.flow_speed * dt) % 1000.0;
        let flat = state.camera.projection == scene_file::Projection::Orthographic;

        let mut p = SimParams {
            dt,
            flow_time: self.flow_time,
            aspect,
            count,
            // Keyed by the step, never the frame count: the same music time
            // gives the same random numbers at any frame rate.
            frame_seed: (seed % 10_000) as f32 * 0.618_034,
            flow: [f.flow_scale.max(0.0), f.flow_strength, if flat { 0.0 } else { 1.0 }, f.drag.max(0.0)],
            gravity: [f.gravity.x, f.gravity.y, f.gravity.z, 0.0],
            ..SimParams::default()
        };

        // Bursts: add up all of an emitter's events this frame; the strongest
        // one sets velocity and pitch.
        let mut burst_count = [0u32; MAX_EMITTERS];
        let mut burst_velocity = [0f32; MAX_EMITTERS];
        let mut burst_pitch = [-1f32; MAX_EMITTERS];
        for b in &state.bursts {
            if b.emitter >= MAX_EMITTERS {
                continue;
            }
            burst_count[b.emitter] += b.count;
            if b.velocity >= burst_velocity[b.emitter] {
                burst_velocity[b.emitter] = b.velocity;
                burst_pitch[b.emitter] = b.pitch.unwrap_or(-1.0);
            }
        }

        // `formation:` figures take the next ring slots, written by the CPU.
        self.formations.clear();
        for b in &state.formations {
            let parts = crate::formation::build(b, &state.camera, aspect, matter_slot(&state.matter.ids, &b.matter));
            let n = (parts.len() as u32).min(count);
            let first = take_slots(&mut self.ring, n, count);
            self.formations.push((first, parts.into_iter().take(n as usize).collect()));
        }

        let mut budget = [0i32; MAX_EMITTERS];
        let emitters = state.emitters.iter().take(MAX_EMITTERS);
        p.emitter_count = emitters.len() as u32;
        for (k, e) in emitters.enumerate() {
            // Continuous emission: rate * dt is usually fractional, so keep
            // the remainder for the next frame.
            self.carry[k] += e.rate.max(0.0) * dt;
            let continuous = self.carry[k].floor();
            self.carry[k] -= continuous;
            budget[k] = (burst_count[k] as f32 + continuous).min(count as f32) as i32;
            // This emitter owns slots ring..ring+budget (wrapping). A slot that
            // is still alive is skipped, so the budget is an upper bound.
            let first_slot = take_slots(&mut self.ring, budget[k] as u32, count);

            let dir = e.direction.normalize_or_zero();
            let half_spread = (e.spread.clamp(0.0, 360.0) * 0.5).to_radians();
            let rgb = hsv_to_rgb(e.color.hue, e.color.sat, e.color.value);
            let i = e.color.intensity.max(0.0);
            p.emitters[k] = GpuEmitter {
                // The shape rides in the spare w slot, so the layout stays the same.
                pos: [e.pos.x, e.pos.y, e.pos.z, e.shape.gpu_id() as f32],
                dir: [dir.x, dir.y, dir.z, half_spread.cos()],
                speed_life: [e.speed[0], e.speed[1], e.life[0].max(0.05), e.life[1].max(0.05)],
                color: [rgb[0] * i, rgb[1] * i, rgb[2] * i, e.size.max(0.0)],
                burst: [burst_count[k] as f32, burst_velocity[k], burst_pitch[k], budget[k] as f32],
                // A plain f32 holds every whole number below 2^24 (16.7 M)
                // exactly, far above our particle counts.
                // z: 1 = grounded (wells, swirls and wind leave it alone).
                // w: starting matter state + 1 (0 = none).
                extra: [e.weight, first_slot as f32, if e.grounded { 1.0 } else { 0.0 }, matter_slot(&state.matter.ids, &e.matter)],
            };
        }
        // Emitters beyond those in the scene keep their carry at zero.
        for c in self.carry.iter_mut().skip(state.emitters.len()) {
            *c = 0.0;
        }

        // Usually the same sinks as last frame: then reuse the list as is.
        let same = state.sinks.len().min(MAX_SINKS) == self.slot_keys.len()
            && state.sinks.iter().zip(self.slot_keys.iter()).all(|(s, k)| s.key == *k);
        let keys: std::sync::Arc<[String]> = if same {
            self.slot_keys.clone()
        } else {
            state.sinks.iter().take(MAX_SINKS).map(|s| s.key.clone()).collect()
        };
        let mut remap = crate::mass::slot_remap(&self.slot_keys, &keys);
        // Each sink's last position, found via its old slot (same key).
        let mut prev_pos: [Option<Vec3>; MAX_SINKS] = [None; MAX_SINKS];
        for (j, r) in remap.iter().enumerate() {
            if *r > 0.0 {
                prev_pos[*r as usize - 1] = Some(self.slot_pos[j]);
            }
        }
        // A merged-away well's particles go to the well that swallowed it.
        for (j, old) in self.slot_keys.iter().enumerate().take(MAX_SINKS) {
            if remap[j] == 0.0
                && let Some((_, into)) = state.merges.iter().find(|(from, _)| from == old)
                && let Some(k) = keys.iter().position(|key| key == into)
            {
                remap[j] = (k + 1) as f32;
            }
        }
        // Every slot gets its remap, also slots beyond `sink_count` (an
        // instance that died there may still hold particles).
        for (k, r) in remap.iter().enumerate() {
            p.sinks[k].params[3] = *r;
        }
        self.slot_keys = keys;
        let sinks = state.sinks.iter().take(MAX_SINKS);
        p.sink_count = sinks.len() as u32;
        for (k, s) in sinks.enumerate() {
            let release: f32 = state.releases.iter().filter(|r| r.sink == k).map(|r| r.force).sum();
            let (disc_r, spin) = s.disc_orbit().unwrap_or((0.0, 0.0));
            let anti = s.disc.map_or(0.0, |d| d.anti);
            let vel = match prev_pos[k] {
                Some(was) if dt > 0.0 => (s.pos - was) / dt,
                _ => Vec3::ZERO,
            };
            self.slot_pos[k] = s.pos;
            p.sinks[k] = GpuSink {
                pos: [s.pos.x, s.pos.y, s.pos.z, s.strength],
                params: [s.radius.max(1e-3), if s.absorb { s.hold.max(0.1) } else { 0.0 }, release.max(0.0), remap[k]],
                // w: the solid ball's radius, so the particle shader can hide
                // what is behind it.
                disc: [disc_r, spin, anti, s.ball],
                // w: the eating core's radius (`lattice.feed.give_back`), 0 = none.
                vel: [vel.x, vel.y, vel.z, if s.strength > 0.0 { state.eat_core * s.radius } else { 0.0 }],
            };
        }

        let vortices = state.vortices.iter().take(MAX_VORTICES);
        p.vortex_count = vortices.len() as u32;
        for (k, v) in vortices.enumerate() {
            let axis = v.axis.normalize_or(Vec3::Z);
            p.vortices[k] = GpuVortex {
                pos: [v.pos.x, v.pos.y, v.pos.z, v.strength],
                axis: [axis.x, axis.y, axis.z, v.radius.max(1e-3)],
            };
        }
        (p, budget)
    }
}

/// The scene's camera as an engine `Camera`.
/// Hand out `n` slots of a ring of `count` particles: returns the first one
/// and moves the ring on past them.
fn take_slots(ring: &mut u32, n: u32, count: u32) -> u32 {
    let first = *ring;
    *ring = (*ring + n) % count;
    first
}

pub fn camera_from_state(state: &SceneState) -> Camera {
    let c = &state.camera;
    let projection = match c.projection {
        scene_file::Projection::Orthographic => Projection::Orthographic,
        scene_file::Projection::Perspective => Projection::Perspective,
    };
    // Keep the far plane well behind the target, whatever the distance.
    let distance = (c.target - c.pos).length();
    Camera {
        pos: c.pos,
        target: c.target,
        roll: c.roll,
        up: c.up,
        fov: c.fov.clamp(1.0, 170.0),
        projection,
        far: (distance * 4.0).max(20.0),
        ortho_scale: c.view_scale,
        ..Camera::default()
    }
}

pub fn depth_from_state(state: &SceneState) -> DepthParams {
    DepthParams {
        fog_density: state.depth.fog_density.max(0.0),
        fog_color: state.depth.fog_color,
        size_attenuation: state.depth.size_attenuation,
        bend: state.depth.bend,
        bend_radius: state.depth.bend_radius,
        bend_angle: state.depth.bend_angle,
    }
}

/// HSV (all 0..1, hue wraps) -> linear RGB.
pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [f32; 3] {
    let h = h.rem_euclid(1.0) * 6.0;
    let s = s.clamp(0.0, 1.0);
    let v = v.max(0.0);
    // Each channel is a triangle wave over the hue circle.
    let channel = |n: f32| {
        let k = (n + h) % 6.0;
        v - v * s * (k.min(4.0 - k).clamp(0.0, 1.0))
    };
    [channel(5.0), channel(3.0), channel(1.0)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsv_primaries() {
        let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5);
        assert!(close(hsv_to_rgb(0.0, 1.0, 1.0), [1.0, 0.0, 0.0]));
        assert!(close(hsv_to_rgb(1.0 / 3.0, 1.0, 1.0), [0.0, 1.0, 0.0]));
        assert!(close(hsv_to_rgb(2.0 / 3.0, 1.0, 1.0), [0.0, 0.0, 1.0]));
        assert!(close(hsv_to_rgb(0.5, 0.0, 0.5), [0.5, 0.5, 0.5]));
    }

    /// Fixed sizes the WGSL arrays rely on (array strides are 16-byte rows).
    #[test]
    fn gpu_struct_sizes() {
        assert_eq!(std::mem::size_of::<GpuEmitter>(), 96);
        assert_eq!(std::mem::size_of::<GpuSink>(), 64);
        assert_eq!(std::mem::size_of::<GpuVortex>(), 32);
        assert_eq!(std::mem::size_of::<SimParams>() % 16, 0);
    }

    /// Each emitter gets the next contiguous run of ring slots, wrapping.
    #[test]
    fn spawn_slots_are_contiguous() {
        let mut ring = 95;
        assert_eq!(take_slots(&mut ring, 10, 100), 95);
        assert_eq!(take_slots(&mut ring, 3, 100), 5);
        assert_eq!(ring, 8);
    }
}
