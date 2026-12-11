//! `formation:` figures: improbable shapes the improbability drive throws
//! out of the camera lens (see `Formation` in scene_file/model.rs).
//!
//! The CPU builds each figure's particles straight into ring slots of the
//! particle buffer. A held particle (`hold.x` = seconds left to hold,
//! `hold.y` = break-up speed) flies in a straight line, ignoring every
//! force, so the figure keeps its form; then it gets a small random kick
//! and becomes an ordinary particle (particles.wgsl, `cs_update`).
//! Everything is seeded from the spawning hit, so renders are repeatable.

use glam::Vec3;

mod shapes;

/// Every shape name a `formation.shapes` list may use (the first eight
/// are the old set, also used when a scene gives no list).
pub const SHAPES: &[&str] = &[
    "mobius", "trefoil", "penrose", "klein", "impossible_cube", "key", "chair", "teacup",
    "planet", "moon", "galaxy", "comet", "star",
    "cell", "dna", "leaf", "tree", "flower", "jellyfish", "fish", "bird", "whale", "hand", "human", "eye",
    "clock", "lamp", "umbrella",
];

/// The shapes picked from when a scene gives no `shapes` list.
const OLD_SHAPES: &[&str] = &["mobius", "trefoil", "penrose", "klein", "impossible_cube", "key", "chair", "teacup"];

/// Group names a `shapes` list may use instead of single shapes
/// (`all` means every shape).
pub const GROUPS: &[(&str, &[&str])] = &[
    ("cosmos", &["planet", "moon", "galaxy", "comet", "star"]),
    ("life", &["cell", "dna", "leaf", "tree", "flower", "jellyfish", "fish", "bird", "whale", "hand", "human", "eye"]),
    ("things", &["key", "chair", "teacup", "clock", "lamp", "umbrella"]),
    ("impossible", &["mobius", "trefoil", "penrose", "klein", "impossible_cube"]),
];

/// True for a shape name, a group name or `all`.
pub fn known_name(name: &str) -> bool {
    name == "all" || SHAPES.contains(&name) || GROUPS.iter().any(|(g, _)| *g == name)
}

/// The shapes a `shapes` list stands for, groups opened up, each once.
/// An empty list means the old eight.
pub fn expand(names: &[String]) -> Vec<&'static str> {
    if names.is_empty() {
        return OLD_SHAPES.to_vec();
    }
    let mut out: Vec<&'static str> = Vec::new();
    for name in names {
        let members: Vec<&'static str> = if name == "all" {
            SHAPES.to_vec()
        } else if let Some((_, m)) = GROUPS.iter().find(|(g, _)| *g == name) {
            m.to_vec()
        } else {
            SHAPES.iter().copied().filter(|s| *s == name).collect()
        };
        for m in members {
            if !out.contains(&m) {
                out.push(m);
            }
        }
    }
    out
}

/// The shortest list for a set of chosen shapes: whole groups by their
/// name, `all` when everything is chosen (used by the card).
pub fn tidy(chosen: &[&str]) -> Vec<String> {
    if SHAPES.iter().all(|s| chosen.contains(s)) {
        return vec!["all".into()];
    }
    let mut out: Vec<String> = Vec::new();
    for (g, members) in GROUPS {
        if members.iter().all(|m| chosen.contains(m)) {
            out.push(g.to_string());
        }
    }
    let covered = expand(&out);
    for s in SHAPES {
        if chosen.contains(s) && !covered.contains(s) {
            out.push(s.to_string());
        }
    }
    out
}

/// A tiny deterministic random source (splitmix64).
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed ^ 0x9E37_79B9_7F4A_7C15)
    }
    pub fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        (z >> 40) as f32 / (1u64 << 24) as f32
    }
    pub fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.next()
    }
}

/// A point on a polyline (list of 2D points, x right, y up), picked at a
/// uniform spot along its length.
fn on_polyline(pts: &[[f32; 2]], r: f32) -> Vec3 {
    let seg = |i: usize| Vec3::new(pts[i][0], pts[i][1], 0.0);
    let total: f32 = (1..pts.len()).map(|i| (seg(i) - seg(i - 1)).length()).sum();
    let mut left = r * total;
    for i in 1..pts.len() {
        let (a, b) = (seg(i - 1), seg(i));
        let l = (b - a).length();
        if left <= l || i + 1 == pts.len() {
            return a.lerp(b, (left / l.max(1e-6)).clamp(0.0, 1.0));
        }
        left -= l;
    }
    seg(0)
}

/// A point on one of several polylines, weighted by length.
fn on_polylines(lines: &[Vec<[f32; 2]>], rng: &mut Rng) -> Vec3 {
    let len = |l: &Vec<[f32; 2]>| l.windows(2).map(|w| ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt()).sum::<f32>();
    let total: f32 = lines.iter().map(len).sum();
    let mut pick = rng.next() * total;
    for l in lines {
        let ll = len(l);
        if pick <= ll {
            return on_polyline(l, rng.next());
        }
        pick -= ll;
    }
    on_polyline(&lines[0], rng.next())
}

fn circle(cx: f32, cy: f32, rx: f32, ry: f32, a0: f32, a1: f32, n: usize) -> Vec<[f32; 2]> {
    (0..=n).map(|i| {
        let a = a0 + (a1 - a0) * i as f32 / n as f32;
        [cx + rx * a.cos(), cy + ry * a.sin()]
    }).collect()
}

/// One point of `shape`, roughly inside [-1, 1] on each axis (x right,
/// y up, z towards the viewer).
pub fn point(shape: &str, rng: &mut Rng) -> Vec3 {
    use std::f32::consts::TAU;
    match shape {
        "mobius" => {
            // Mostly its single edge (one long loop), plus a few rungs.
            let u = rng.next() * TAU;
            let v = if rng.next() < 0.75 { if rng.next() < 0.5 { -0.45 } else { 0.45 } } else { rng.range(-0.45, 0.45) };
            let r = 1.0 + v * (u * 0.5).cos();
            // Tipped back so the twist faces the viewer.
            glam::Quat::from_rotation_x(0.6) * Vec3::new(r * u.cos(), r * u.sin(), v * (u * 0.5).sin()) * 0.65
        }
        "trefoil" => {
            let t = rng.next() * TAU;
            // The (2, 3) torus knot: three clear lobes seen from the front.
            let r = 2.0 + (3.0 * t).cos();
            Vec3::new(r * (2.0 * t).cos(), r * (2.0 * t).sin(), (3.0 * t).sin()) / 3.0
        }
        "klein" => {
            // Figure-8 immersion, as a wireframe of u- and v-lines.
            let (u, v) = if rng.next() < 0.5 {
                (rng.next() * TAU, (rng.next() * 6.0).floor() / 6.0 * TAU)
            } else {
                ((rng.next() * 10.0).floor() / 10.0 * TAU, rng.next() * TAU)
            };
            let r = 2.0 + (u * 0.5).cos() * v.sin() - (u * 0.5).sin() * (2.0 * v).sin();
            Vec3::new(r * u.cos(), r * u.sin(), (u * 0.5).sin() * v.sin() + (u * 0.5).cos() * (2.0 * v).sin()) / 3.2
        }
        "planet" => planet(rng),
        "galaxy" => galaxy(rng),
        "dna" => dna(rng),
        _ => on_polylines(&flat_lines(shape).0, rng),
    }
}

/// A ringed planet: a ball (its rim shows brightest) and a tipped ring.
fn planet(rng: &mut Rng) -> Vec3 {
    use std::f32::consts::TAU;
    let a = rng.next() * TAU;
    let pick = rng.next();
    if pick < 0.2 {
        // Its rim as seen from the front: a clean round outline.
        return Vec3::new(a.cos(), a.sin(), 0.0) * 0.48;
    }
    if pick < 0.55 {
        let z = rng.range(-1.0, 1.0);
        let r = (1.0 - z * z).sqrt();
        return Vec3::new(r * a.cos(), r * a.sin(), z) * 0.48;
    }
    // Mostly the ring's two edges, some specks between them.
    let r = match rng.next() {
        x if x < 0.35 => 0.72,
        x if x < 0.7 => 0.95,
        _ => rng.range(0.72, 0.95),
    };
    glam::Quat::from_rotation_x(0.85) * glam::Quat::from_rotation_z(0.3) * Vec3::new(r * a.cos(), r * a.sin(), 0.0)
}

/// A spiral galaxy: a bright core and two arms, tipped towards the viewer.
fn galaxy(rng: &mut Rng) -> Vec3 {
    let p = if rng.next() < 0.2 {
        let a = rng.next() * std::f32::consts::TAU;
        let r = 0.2 * rng.next().sqrt();
        Vec3::new(r * a.cos(), r * a.sin(), rng.range(-0.06, 0.06))
    } else {
        let s = rng.next();
        let t = s * 4.0 + if rng.next() < 0.5 { 0.0 } else { std::f32::consts::PI };
        let r = 0.15 + 0.8 * s;
        let w = 0.07 * s * rng.range(-1.0, 1.0);
        Vec3::new((r + w) * t.cos(), (r + w) * t.sin(), rng.range(-0.03, 0.03))
    };
    glam::Quat::from_rotation_x(0.7) * p
}

/// A DNA double helix: two strands winding round each other, with rungs.
fn dna(rng: &mut Rng) -> Vec3 {
    let strand = |y: f32, phase: f32| {
        let t = y * 7.0 + phase;
        Vec3::new(0.38 * t.cos(), y, 0.38 * t.sin())
    };
    if rng.next() < 0.75 {
        let y = rng.range(-0.95, 0.95);
        strand(y, if rng.next() < 0.5 { 0.0 } else { std::f32::consts::PI })
    } else {
        let y = -0.9 + 1.8 * (rng.next() * 15.0).floor() / 14.0;
        strand(y, 0.0).lerp(strand(y, std::f32::consts::PI), rng.next())
    }
}

/// A flat shape's lines, and the areas its inside fill may use (its
/// closed lines and any `ghost` areas).
fn flat_lines(shape: &str) -> (Vec<Vec<[f32; 2]>>, Vec<Vec<[f32; 2]>>) {
    let (lines, ghost) = match shapes::flat(shape) {
        Some(f) => (f.lines, f.ghost),
        None => (outline(shape), Vec::new()),
    };
    let mut areas: Vec<Vec<[f32; 2]>> = lines.iter().filter(|l| l.len() > 3 && l[0] == l[l.len() - 1]).cloned().collect();
    areas.extend(ghost);
    (lines, areas)
}

/// True if `q` is inside the closed line `poly` (even-odd rule).
fn inside_polygon(poly: &[[f32; 2]], q: [f32; 2]) -> bool {
    let mut inside = false;
    for w in poly.windows(2) {
        let (a, b) = (w[0], w[1]);
        if (a[1] > q[1]) != (b[1] > q[1]) && q[0] < a[0] + (q[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]) {
            inside = !inside;
        }
    }
    inside
}

/// A random direction times a random length up to 1.
fn in_ball(rng: &mut Rng) -> Vec3 {
    let v = Vec3::new(rng.range(-1.0, 1.0), rng.range(-1.0, 1.0), rng.range(-1.0, 1.0));
    v.normalize_or(Vec3::X) * rng.next()
}

/// One point of `shape` in a formation's look. `edge` (0..1) is the share
/// of points on the outline; the rest sit sparsely inside. `fuzz` lets
/// outline points stray a little past the edge (a faint halo).
/// edge 1, fuzz 0 is the old look (exactly `point`).
pub fn point_look(shape: &str, edge: f32, fuzz: f32, rng: &mut Rng) -> Vec3 {
    if edge >= 1.0 && fuzz <= 0.0 {
        return point(shape, rng);
    }
    if rng.next() >= edge {
        return inside(shape, rng);
    }
    let p = point(shape, rng);
    // Cubed: most stay on the line, a few drift out.
    let r = rng.next();
    p + in_ball(rng) * (fuzz * 0.3 * r * r * r)
}

/// A point inside a shape, for the soft fill.
fn inside(shape: &str, rng: &mut Rng) -> Vec3 {
    let areas = flat_lines(shape).1;
    if !areas.is_empty() && !matches!(shape, "mobius" | "trefoil" | "klein" | "planet" | "galaxy" | "dna") {
        for _ in 0..40 {
            let q = [rng.range(-1.0, 1.0), rng.range(-1.0, 1.0)];
            if areas.iter().any(|a| inside_polygon(a, q)) {
                return Vec3::new(q[0], q[1], 0.0);
            }
        }
    }
    // No closed outline (3D shapes, line drawings): a loose cloud round the line.
    point(shape, rng) + in_ball(rng) * 0.18
}

/// Flat shapes as outline polylines.
fn outline(shape: &str) -> Vec<Vec<[f32; 2]>> {
    match shape {
        "penrose" => {
            // Three bars, each an L-shaped band; the classic tribar outline.
            let s3 = 3f32.sqrt();
            let tri = |r: f32| -> [[f32; 2]; 3] {
                [[0.0, r], [-r * s3 / 2.0, -r / 2.0], [r * s3 / 2.0, -r / 2.0]]
            };
            let (o, m, i) = (tri(1.0), tri(0.62), tri(0.28));
            let mut lines = Vec::new();
            for k in 0..3 {
                let n = (k + 1) % 3;
                let p = (k + 2) % 3;
                // Outer edge of bar k, its step in to the middle line, and
                // the inner edge that crosses "behind" the next bar.
                lines.push(vec![o[k], o[n]]);
                lines.push(vec![o[k], m[p]]);
                lines.push(vec![m[k], i[n]]);
                lines.push(vec![i[k], i[n]]);
                lines.push(vec![m[k], m[n]]);
            }
            lines
        }
        "impossible_cube" => {
            // Two squares and four struts; one strut drawn crossing in front
            // where it should pass behind (the gap makes the lie).
            let (a, d) = (0.6, 0.35);
            let f = [[-a, -a], [a, -a], [a, a], [-a, a], [-a, -a]];
            let b: Vec<[f32; 2]> = f.iter().map(|p| [p[0] + d, p[1] + d]).collect();
            let mut back_top = b.clone();
            // Break the back square where the front-right strut crosses it.
            back_top.truncate(3);
            vec![
                f.to_vec(),
                back_top,
                vec![[a + d, a + d], [-a + d, a + d - 0.0], [-a + d, -a + d + 0.12]],
                vec![[-a + d, -a + d - 0.12], [-a + d, -a + d], [a + d - 0.12, -a + d]],
                vec![[-a, -a], [-a + d, -a + d]],
                vec![[a, -a], [a + d, -a + d]],
                vec![[a, a], [a + d, a + d]],
                vec![[-a, a], [-a + d, a + d]],
            ]
        }
        "key" => vec![
            circle(-0.6, 0.0, 0.32, 0.32, 0.0, std::f32::consts::TAU, 40),
            circle(-0.6, 0.0, 0.12, 0.12, 0.0, std::f32::consts::TAU, 20),
            vec![[-0.28, 0.07], [0.9, 0.07], [0.9, -0.07], [-0.28, -0.07]],
            vec![[0.5, -0.07], [0.5, -0.3], [0.6, -0.3], [0.6, -0.2], [0.7, -0.2], [0.7, -0.32], [0.8, -0.32], [0.8, -0.07]],
        ],
        "chair" => vec![
            vec![[-0.5, 1.0], [-0.5, -1.0]],
            vec![[-0.35, 1.0], [-0.35, 0.0]],
            vec![[-0.5, 1.0], [-0.35, 1.0]],
            vec![[-0.5, 0.6], [-0.35, 0.6]],
            vec![[-0.5, 0.0], [0.55, 0.0], [0.55, -0.1], [-0.5, -0.1]],
            vec![[0.45, -0.1], [0.45, -1.0]],
            vec![[-0.2, -0.1], [-0.2, -0.85]],
            vec![[0.25, -0.1], [0.25, -0.85]],
            vec![[-0.5, -0.6], [0.45, -0.6]],
        ],
        _ => vec![
            // teacup: rim, bowl, handle, saucer
            circle(0.0, 0.35, 0.6, 0.12, 0.0, std::f32::consts::TAU, 40),
            circle(0.0, 0.35, 0.6, 0.85, std::f32::consts::PI, std::f32::consts::TAU, 30),
            circle(0.68, 0.0, 0.22, 0.22, -1.3, 1.3, 16),
            circle(0.0, -0.55, 0.95, 0.14, 0.0, std::f32::consts::TAU, 40),
        ],
    }
}

/// One figure, decided on the instance's first frame (scene_file/runtime.rs).
#[derive(Debug, Clone, PartialEq)]
pub struct FormationBurst {
    pub shape: String,
    pub seed: u64,
    pub count: u32,
    /// Size as a share of the picture's height.
    pub size: f32,
    /// Where it starts on screen, -1..1 on each axis.
    pub screen: [f32; 2],
    pub hold_s: f32,
    pub speed: f32,
    pub scatter: f32,
    /// Cone half-angle (degrees) of its flight direction around the view.
    pub spread: f32,
    /// Linear rgb * intensity, already faint.
    pub color: [f32; 3],
    pub point_size: f32,
    pub life: [f32; 2],
    pub look: u32,
    /// Share of specks on the outline (1 = all; see `point_look`).
    pub edge: f32,
    /// How far outline specks may stray past the edge (0 = none).
    pub fuzz: f32,
    pub weight: f32,
    pub grounded: bool,
    /// The matter state id its particles start in ("" = none).
    pub matter: String,
}

/// How far in front of the lens a figure starts (scene units): just past
/// the near plane (0.05), so it's big on screen.
const START: f32 = 0.35;

/// One particle as the GPU stores it (`Particle` in particles.wgsl, 80 bytes).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GpuParticle {
    pub pos: [f32; 3],
    pub life: f32,
    pub vel: [f32; 3],
    pub seed: f32,
    pub motion: [f32; 3],
    pub decay: f32,
    pub color_rg: u32,
    pub color_b: u32,
    pub sink: u32,
    pub shape: u32,
    pub matter: u32,
    pub age: f32,
    pub hold: [f32; 2],
}

/// The particles of one figure for this camera.
pub fn build(b: &FormationBurst, cam: &crate::scene_file::CameraState, aspect: f32, matter: f32) -> Vec<GpuParticle> {
    let mut rng = Rng::new(b.seed);
    let fwd = (cam.target - cam.pos).normalize_or(Vec3::Y);
    let world_up = cam.up.normalize_or(Vec3::Z);
    let right = fwd.cross(world_up).normalize_or(Vec3::X);
    let up = right.cross(fwd);
    // Half the picture's height at START (orthographic: a fixed scale).
    let half_h = START * (cam.fov.clamp(1.0, 170.0).to_radians() * 0.5).tan();
    let centre = cam.pos + fwd * START + right * b.screen[0] * half_h * aspect + up * b.screen[1] * half_h;
    let scale = b.size * half_h;
    // Forward, and gently down towards the grid.
    let mut dir = fwd;
    if b.spread > 0.0 {
        // A seeded direction in a cone around the view: left, right, up,
        // down, diagonals; never back towards the camera (spread <= 80).
        let off = b.spread.min(80.0).to_radians() * rng.next().sqrt();
        let az = rng.next() * std::f32::consts::TAU;
        dir = fwd * off.cos() + (right * az.cos() + up * az.sin()) * off.sin();
    }
    let vel = (dir - world_up * 0.2).normalize_or(dir) * b.speed;
    // A slow tumble: a common spin, as velocities (small over one hold).
    let axis = Vec3::new(rng.range(-1.0, 1.0), rng.range(-1.0, 1.0), rng.range(-1.0, 1.0)).normalize_or(Vec3::Y);
    let spin = axis * rng.range(0.3, 0.7);
    let tilt = glam::Quat::from_axis_angle(axis, rng.range(-0.5, 0.5));
    (0..b.count)
        .map(|_| {
            let local = tilt * point_look(&b.shape, b.edge, b.fuzz, &mut rng) * scale;
            // A slight per-speck blur, so it is soft from the start.
            let blur = Vec3::new(rng.range(-1.0, 1.0), rng.range(-1.0, 1.0), rng.range(-1.0, 1.0)) * (0.04 * scale);
            let off = right * local.x + up * local.y - fwd * local.z + blur;
            let v = vel + spin.cross(off);
            let life = rng.range(b.life[0].max(0.05), b.life[1].max(0.05));
            let m = matter.round() as u32;
            GpuParticle {
                pos: (centre + off).into(),
                life: 1.0,
                vel: v.into(),
                seed: rng.next().max(1e-6),
                motion: v.into(),
                decay: 1.0 / life,
                color_rg: pack2x16(b.color[0], b.color[1]),
                color_b: pack2x16(b.color[2], b.point_size),
                sink: 0,
                shape: crate::particles::pack_shape(b.look, b.weight, b.grounded),
                matter: m | (m << 8),
                age: 0.0,
                hold: [b.hold_s.max(1e-3), b.scatter],
            }
        })
        .collect()
}

/// WGSL's `pack2x16float`.
fn pack2x16(a: f32, b: f32) -> u32 {
    f16_bits(a) as u32 | ((f16_bits(b) as u32) << 16)
}

/// f32 -> IEEE half (round to nearest even; too big = inf, tiny = 0).
fn f16_bits(x: f32) -> u16 {
    let b = x.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xff) as i32 - 127 + 15;
    let man = b & 0x7f_ffff;
    if exp >= 31 {
        return sign | 0x7c00;
    }
    if exp <= 0 {
        if exp < -10 {
            return sign;
        }
        let m = (man | 0x80_0000) >> (1 - exp);
        let half = m >> 13;
        let rest = m & 0x1fff;
        let round = (rest > 0x1000 || (rest == 0x1000 && half & 1 == 1)) as u32;
        return sign | (half + round) as u16;
    }
    let half = ((exp as u32) << 10) | (man >> 13);
    let rest = man & 0x1fff;
    let round = (rest > 0x1000 || (rest == 0x1000 && half & 1 == 1)) as u32;
    sign | (half + round).min(0x7c00) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shape_stays_in_bounds_and_is_repeatable() {
        for s in SHAPES {
            let mut r = Rng::new(7);
            let a: Vec<Vec3> = (0..500).map(|_| point(s, &mut r)).collect();
            assert!(a.iter().all(|p| p.abs().max_element() <= 1.3 && p.is_finite()), "{s}");
            let mut r = Rng::new(7);
            assert_eq!(a[17], (0..18).map(|_| point(s, &mut r)).last().unwrap(), "{s}");
            // The ghostly look stays near the frame too.
            let b: Vec<Vec3> = (0..500).map(|_| point_look(s, 0.7, 1.0, &mut r)).collect();
            assert!(b.iter().all(|p| p.abs().max_element() <= 1.6 && p.is_finite()), "{s} look");
        }
        assert_eq!(SHAPES.len(), 28);
        assert_eq!(std::mem::size_of::<GpuParticle>(), 80);
        assert_eq!((f16_bits(1.0), f16_bits(0.5), f16_bits(-2.0)), (0x3c00, 0x3800, 0xc000));
    }

    #[test]
    fn shape_lists_open_groups_and_tidy_back() {
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(expand(&[]), OLD_SHAPES);
        assert_eq!(expand(&names(&["all"])).len(), SHAPES.len());
        assert_eq!(expand(&names(&["cosmos", "key", "planet"])), ["planet", "moon", "galaxy", "comet", "star", "key"]);
        assert_eq!(tidy(&expand(&names(&["life", "key"]))), names(&["life", "key"]));
        assert_eq!(tidy(SHAPES), names(&["all"]));
        // Every shape belongs to a group, and every group name is known.
        for s in SHAPES {
            assert!(GROUPS.iter().any(|(_, m)| m.contains(s)), "{s}");
        }
        assert!(known_name("things") && known_name("whale") && !known_name("dragon"));
    }
}

/// Draws every shape's points (front view) into a PGM strip for a look:
/// `FORMATION_SHEET=out.pgm cargo test formation_sheet -- --ignored`.
#[cfg(test)]
#[test]
#[ignore]
fn formation_sheet() {
    let Ok(out) = std::env::var("FORMATION_SHEET") else { return };
    // `FORMATION_LOOK=edge,fuzz` draws in that look (default: the old one).
    let look: Vec<f32> = std::env::var("FORMATION_LOOK").unwrap_or("1,0".into()).split(',').map(|x| x.parse().unwrap()).collect();
    let (w, h, cols) = (200usize, 200usize, 7usize);
    let rows = SHAPES.len().div_ceil(cols);
    let width = w * cols;
    let mut img = vec![0u8; width * h * rows];
    for (k, s) in SHAPES.iter().enumerate() {
        let (cx, cy) = ((k % cols) * w, (k / cols) * h);
        let mut rng = Rng::new(3);
        let tilt = glam::Quat::from_euler(glam::EulerRot::XYZ, 0.35, 0.25, 0.0);
        for _ in 0..1200 {
            let p = tilt * point_look(s, look[0], look[1], &mut rng);
            let (x, y) = ((p.x * 80.0 + 100.0) as usize, (100.0 - p.y * 80.0) as usize);
            if x < w && y < h {
                let i = (cy + y) * width + cx + x;
                img[i] = img[i].saturating_add(90);
            }
        }
    }
    let mut f = format!("P5\n{width} {}\n255\n", h * rows).into_bytes();
    f.extend(img);
    std::fs::write(out, f).unwrap();
}
