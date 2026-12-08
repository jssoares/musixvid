//! Land under the lattice: a winding valley with mountains either side.
//!
//! The height is a pure function of a point on the land, so the same point
//! always gets the same height (seeking and replaying look the same).
//!
//! WHY this file has a twin: the GPU draws the grid from `lattice.wgsl`,
//! which has its own copy of `valley_x` and `height` (shaders can't call
//! Rust). The CPU copy places things on the ground and steers the camera.
//! The two must stay identical: if you change one, change the other the
//! same way. A test below checks that the shader still has the same magic
//! numbers.

use std::f32::consts::{PI, TAU};

/// The shape of the land, as plain numbers (see `model::Terrain`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Terrain {
    /// How tall the mountains get (scene units). 0 = flat.
    pub height: f32,
    /// 0 = smooth hills, 1 = jagged.
    pub roughness: f32,
    /// Width of the flat valley floor.
    pub valley_width: f32,
    /// How far the valley swings sideways from the middle.
    pub wind: f32,
    /// Typical distance between two bends.
    pub bend_every: f32,
    /// Picks a different (but always the same) landscape.
    pub seed: f32,
}

impl Default for Terrain {
    fn default() -> Terrain {
        Terrain { height: 1.0, roughness: 0.5, valley_width: 1.0, wind: 1.0, bend_every: 6.0, seed: 1.0 }
    }
}

/// The two sines the valley is made of: (angle 1, angle 2), already wrapped
/// to 0..2pi. WHY wrap: far along the song the angle gets big, and GPU `sin`
/// is only accurate for small angles.
fn valley_angles(t: &Terrain, ty: f32) -> (f32, f32) {
    // A sine has a bend every half period, hence pi (not 2 pi).
    let w = PI / t.bend_every.max(0.1);
    let seed = seed_bits(t.seed);
    let p1 = hash(1, 2, seed) * TAU;
    let p2 = hash(3, 4, seed) * TAU;
    (wrap(ty * w + p1), wrap(ty * w * 1.618 + p2))
}

/// Sideways position of the valley's centre line at distance `ty` along
/// the land (land coordinates, see `Land`).
pub fn valley_x(t: &Terrain, ty: f32) -> f32 {
    let (a1, a2) = valley_angles(t, ty);
    t.wind * (0.7 * a1.sin() + 0.3 * a2.sin())
}

/// Height of the land at (tx, ty). 0 on the valley floor.
pub fn height(t: &Terrain, tx: f32, ty: f32) -> f32 {
    if t.height <= 0.0 {
        return 0.0;
    }
    let (a1, a2) = valley_angles(t, ty);
    let xc = t.wind * (0.7 * a1.sin() + 0.3 * a2.sin());
    // Which way the valley is bending here, -1..1 (its second derivative,
    // scaled). WHY: the mountain on the INSIDE of a bend is made taller,
    // so the route visibly curves around a peak.
    let bend = -(0.7 * a1.sin() + 0.785 * a2.sin()) / 1.485;
    let side = tx - xc;
    let d = side.abs();
    let half = t.valley_width.max(0.0) * 0.5;
    let shoulder = 0.3 + 0.6 * t.valley_width.max(0.1);
    // 0 on the floor, rising to 1 over the shoulder.
    let rise = smoothstep(half, half + shoulder, d);
    let inside = (side * bend / d.max(1e-4)).clamp(0.0, 1.0);
    let seed = seed_bits(t.seed);
    let n1 = noise(tx * 0.3, ty * 0.3, seed);
    let n2 = noise(tx * 0.8 + 17.0, ty * 0.8 + 5.0, seed);
    let mass = 0.45 + 0.35 * n1 + 0.6 * inside;
    let detail = t.roughness * (n2 - 0.5) * 0.8;
    t.height * rise * (mass + detail).max(0.0)
}

/// The land as placed in the scene this frame: the terrain plus how far
/// we have travelled. Scene point (x, y) sits on land point (x - offset.x,
/// y - offset.y), so the land glides past exactly like the grid lines.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Land {
    pub terrain: Terrain,
    /// Scroll so far in scene units (x, y), same direction as `lattice.scroll`.
    pub offset: [f32; 2],
    /// The grid's own height (`lattice.pos` z).
    pub base_z: f32,
}

impl Land {
    /// The valley's centre (scene x) at scene distance `y`.
    pub fn valley_x(&self, y: f32) -> f32 {
        valley_x(&self.terrain, y - self.offset[1]) + self.offset[0]
    }

    /// The ground's height (scene z) under scene point (x, y).
    pub fn ground(&self, x: f32, y: f32) -> f32 {
        self.base_z + height(&self.terrain, x - self.offset[0], y - self.offset[1])
    }
}

fn wrap(a: f32) -> f32 {
    a - TAU * (a / TAU).floor()
}

/// Same as WGSL's `smoothstep`.
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn mix(a: f32, b: f32, t: f32) -> f32 {
    a * (1.0 - t) + b * t
}

/// The seed as whole-number bits (the fraction is ignored).
fn seed_bits(seed: f32) -> u32 {
    seed.floor() as i32 as u32
}

/// A repeatable random number 0..1 for a grid cell. Integer maths, so CPU
/// and GPU get exactly the same answer.
fn hash(ix: i32, iy: i32, seed: u32) -> f32 {
    let mut h = (ix as u32).wrapping_mul(0x8da6_b343);
    h ^= (iy as u32).wrapping_mul(0xd816_3841);
    h ^= seed.wrapping_mul(0xcb1a_b31f);
    h ^= h >> 16;
    h = h.wrapping_mul(0x7feb_352d);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846c_a68b);
    h ^= h >> 16;
    (h >> 8) as f32 / 16_777_216.0
}

/// Smooth value noise 0..1: random heights at whole numbers, eased between.
fn noise(x: f32, y: f32, seed: u32) -> f32 {
    let (fx, fy) = (x.floor(), y.floor());
    let (u, v) = (x - fx, y - fy);
    let (u, v) = (u * u * (3.0 - 2.0 * u), v * v * (3.0 - 2.0 * v));
    let (ix, iy) = (fx as i32, fy as i32);
    let a = hash(ix, iy, seed);
    let b = hash(ix + 1, iy, seed);
    let c = hash(ix, iy + 1, seed);
    let d = hash(ix + 1, iy + 1, seed);
    mix(mix(a, b, u), mix(c, d, u), v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floor_is_flat_and_mountains_rise_outside() {
        let t = Terrain::default();
        for i in 0..200 {
            let ty = i as f32 * 0.37 - 30.0;
            let xc = valley_x(&t, ty);
            assert!(xc.abs() <= t.wind + 1e-4);
            // Anywhere on the floor: exactly 0.
            assert_eq!(height(&t, xc + 0.45, ty), 0.0);
            assert_eq!(height(&t, xc - 0.45, ty), 0.0);
            // Well outside: land.
            assert!(height(&t, xc + 2.5, ty) > 0.2 || height(&t, xc - 2.5, ty) > 0.2);
        }
        let flat = Terrain { height: 0.0, ..t };
        assert_eq!(height(&flat, 3.0, 4.0), 0.0);
    }

    /// Where the valley swings furthest one way, the mountain on the inside
    /// of the bend (the side it curves around) is taller on average.
    #[test]
    fn peaks_sit_inside_the_bends() {
        let t = Terrain { roughness: 0.0, ..Terrain::default() };
        let (mut inside, mut outside) = (0.0, 0.0);
        for i in 0..4000 {
            let ty = i as f32 * 0.05;
            let xc = valley_x(&t, ty);
            let (a1, a2) = valley_angles(&t, ty);
            let bend = -(0.7 * a1.sin() + 0.785 * a2.sin());
            if bend.abs() < 0.8 {
                continue;
            }
            let s = bend.signum(); // the inside is on this side
            inside += height(&t, xc + s * 1.6, ty);
            outside += height(&t, xc - s * 1.6, ty);
        }
        assert!(inside > outside * 1.4, "{inside} vs {outside}");
    }

    #[test]
    fn same_seed_same_land_other_seed_other_land() {
        let t = Terrain::default();
        let other = Terrain { seed: 2.0, ..t };
        assert_eq!(height(&t, 1.7, 9.3), height(&t, 1.7, 9.3));
        assert_eq!(valley_x(&t, 9.3), valley_x(&Terrain { seed: 1.9, ..t }, 9.3));
        assert_ne!(valley_x(&t, 9.3), valley_x(&other, 9.3));
        // Values pinned so a change to the maths shows up (and reminds you
        // to change lattice.wgsl the same way).
        assert!((hash(1, 2, 1) - 0.328_515_3).abs() < 1e-6, "{}", hash(1, 2, 1));
    }

    #[test]
    fn land_follows_the_scroll() {
        let land = Land { terrain: Terrain::default(), offset: [0.0, -5.0], base_z: 0.1 };
        assert_eq!(land.valley_x(0.0), valley_x(&land.terrain, 5.0));
        assert_eq!(land.ground(land.valley_x(2.0), 2.0), 0.1);
    }

    /// The shader's copy uses the same numbers (see the module comment).
    #[test]
    fn shader_copy_has_the_same_numbers() {
        let wgsl = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/shaders/lattice.wgsl")).unwrap();
        for needle in [
            "0x8da6b343u",
            "0xd8163841u",
            "0xcb1ab31fu",
            "0x7feb352du",
            "0x846ca68bu",
            "16777216.0",
            "hash(1, 2, seed)",
            "hash(3, 4, seed)",
            "1.618",
            "0.7 * sin(a.x) + 0.3 * sin(a.y)",
            "-(0.7 * sin(a.x) + 0.785 * sin(a.y)) / 1.485",
            "0.3 + 0.6 * max(t.valley_width, 0.1)",
            "noise(tx * 0.3, ty * 0.3, seed)",
            "noise(tx * 0.8 + 17.0, ty * 0.8 + 5.0, seed)",
            "0.45 + 0.35 * n1 + 0.6 * inside",
            "t.roughness * (n2 - 0.5) * 0.8",
        ] {
            assert!(wgsl.contains(needle), "lattice.wgsl lost `{needle}`: keep it in step with terrain.rs");
        }
    }
}
