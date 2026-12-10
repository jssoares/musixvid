// Bodies: the visible shapes of emitters, sinks and vortices.
//
// Every body is one camera-facing quad (6 vertices, one instance per body).
// The fragment shader draws the shape with a signed distance function
// (SDF): `d` < 0 inside the outline, > 0 outside, 0 on it. One SDF per
// shape, so all shapes share this single pipeline.
//
// Blending is premultiplied alpha: rgb is added (so rims glow and bloom),
// alpha darkens what is already there (so `shade` makes a dark well).

struct Body {
    pos_size: vec4f,     // xyz = position, w = size (radius, scene units)
    color_fill: vec4f,   // rgb = rim colour * intensity, a = fill
    shape: vec4f,        // x = shape id (0 circle, 1 polygon, 2 star, 3 blob, 4 tree, 5 cactus, 6 cloud), y = sides, z = rotation (rad), w = line width
    morph: vec4f,        // x = wobble, y = wobble phase (rad), z = shade, w = 1 for a solid sphere
    trunk: vec4f,        // plants: rgb = trunk colour * intensity, a = morph towards the other plant (0..1)
    plant: vec4f,        // plants: x = variant, y = the other plant's variant, zw unused
}

struct BodyParams {
    aspect: f32,         // output width / height
    count: u32,
    _pad0: u32,
    _pad1: u32,
    bodies: array<Body, 48>,
}

// Same camera uniform as particles.wgsl (the Rust `ViewUniform`).
struct View {
    view_proj: mat4x4f,
    cam_pos: vec4f,
    cam_forward: vec4f,
    fog_color: vec4f,
    fog_density: f32,
    proj_scale: f32,
    size_ref_w: f32,
    core_count: f32,  // `lattice.core`: cores in `cores`
    bend: vec4f,  // world.bend: x = bend / (2 radius), yz = axis that bends up, w = lattice.core.fade_grid
    cores: array<vec4f, 24>,  // `lattice.core`: per core [xyz centre (bent), w radius], [rgb ring, w glow width], [rgb glow, w spin x lopsided]
}

@group(0) @binding(0) var<uniform> P: BodyParams;
@group(0) @binding(1) var<uniform> V: View;

// `world.bend`: the whole world drawn on a very big saddle (the curved-world
// trick). Up towards the camera side (+z) along the axis V.bend.yz, down
// across it, centred on the camera's ground position so it looks the same
// wherever it travels. Applied only at the world -> clip step: the
// simulation stays flat. Off (x = 0): the point is untouched.
fn bend(p: vec3f) -> vec3f {
    if (V.bend.x == 0.0) {
        return p;
    }
    let d = p.xy - V.cam_pos.xy;
    let a = dot(d, V.bend.yz);
    let b = dot(d, vec2f(V.bend.z, -V.bend.y));
    return vec3f(p.xy, p.z + V.bend.x * (a * a - b * b));
}

const PI: f32 = 3.14159265;

struct VOut {
    @builtin(position) clip: vec4f,
    @location(0) local: vec2f,                         // shape space: the outline sits near radius 1
    @location(1) @interpolate(flat) index: u32,
    @location(2) @interpolate(flat) fog: f32,
}

// Plants (tree, cactus) stand on the body's position: shape space y = 0 is
// their base and they reach up to y = 2 (so a plant is 2 * size tall, about
// as big as a circle of the same size).
fn is_plant(b: Body) -> bool {
    return b.shape.x > 3.5 && b.shape.x < 5.5;
}

fn is_cloud(b: Body) -> bool {
    return b.shape.x > 5.5;
}

// How far the quad reaches in shape space: room for wobble, star tips and
// the rim's thickness. A plant only uses the top half of its quad (the
// quad stays centred on the position, which keeps the vertex code simple).
fn reach(b: Body) -> f32 {
    if (is_plant(b)) {
        return 2.1 + b.morph.x + b.shape.w;
    }
    return (1.0 + b.morph.x) * 1.1 + b.shape.w;
}

@vertex
fn vs_body(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VOut {
    var corners = array<vec2f, 6>(
        vec2f(-1.0, -1.0), vec2f(1.0, -1.0), vec2f(1.0, 1.0),
        vec2f(-1.0, -1.0), vec2f(1.0, 1.0), vec2f(-1.0, 1.0),
    );
    let b = P.bodies[min(ii, 47u)];
    let local = corners[vi] * reach(b);

    var out: VOut;
    out.local = local;
    out.index = ii;
    let clip = V.view_proj * vec4f(bend(b.pos_size.xyz), 1.0);
    if (clip.w <= 1e-4 || ii >= P.count) {
        // Behind the camera (or unused): park the vertex off screen.
        out.clip = vec4f(2.0, 2.0, 2.0, 1.0);
        out.fog = 0.0;
        return out;
    }
    // A body is an object in the scene, so it always shrinks with distance:
    // one scene unit covers proj_scale / w NDC units vertically. NDC x is
    // squeezed by the aspect ratio, so divide it back out.
    let scale = b.pos_size.w * V.proj_scale / clip.w;
    let ndc = clip.xy / clip.w + local * scale / vec2f(P.aspect, 1.0);
    out.clip = vec4f(ndc, clip.z / clip.w, 1.0);

    // Same exponential depth fog as the particles and lattice.
    let depth = dot(b.pos_size.xyz - V.cam_pos.xyz, V.cam_forward.xyz);
    out.fog = exp(-V.fog_density * max(depth - V.cam_forward.w, 0.0));
    return out;
}

// Floor-based modulo (WGSL's % keeps the sign of x).
fn fmod(x: f32, y: f32) -> f32 {
    return x - y * floor(x / y);
}

// Regular polygon with n corners, corner radius 1, a corner pointing up.
fn sd_polygon(p: vec2f, n: f32) -> f32 {
    let an = PI / n;
    let acs = vec2f(cos(an), sin(an));
    let bn = fmod(atan2(p.x, p.y), 2.0 * an) - an;
    var q = length(p) * vec2f(cos(bn), abs(sin(bn)));
    q -= acs;
    q.y += clamp(-q.y, 0.0, acs.y);
    return length(q) * sign(q.x);
}

// Star with n points of radius 1; m (2..n) sets how deep the valleys are.
fn sd_star(p: vec2f, n: f32, m: f32) -> f32 {
    let an = PI / n;
    let en = PI / m;
    let acs = vec2f(cos(an), sin(an));
    let ecs = vec2f(cos(en), sin(en));
    let bn = fmod(atan2(p.x, p.y), 2.0 * an) - an;
    var q = length(p) * vec2f(cos(bn), abs(sin(bn)));
    q -= acs;
    q += ecs * clamp(-dot(q, ecs), 0.0, acs.y / ecs.y);
    return length(q) * sign(q.x);
}

// Distance to the line segment a-b (a capsule when you subtract a radius).
fn sd_segment(p: vec2f, a: vec2f, b: vec2f) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let h = clamp(dot(pa, ba) / dot(ba, ba), 0.0, 1.0);
    return length(pa - ba * h);
}

// Axis-aligned box centred at the origin with half-size `half`.
fn sd_box(p: vec2f, half: vec2f) -> f32 {
    let d = abs(p) - half;
    return length(max(d, vec2f(0.0))) + min(max(d.x, d.y), 0.0);
}

// Isosceles triangle: tip at the origin, base `q.y` below it (in +y of
// `p`), half as wide as `q.x`. (Inigo Quilez's exact version.)
fn sd_triangle(p_in: vec2f, q: vec2f) -> f32 {
    let p = vec2f(abs(p_in.x), p_in.y);
    let a = p - q * clamp(dot(p, q) / dot(q, q), 0.0, 1.0);
    let b = p - q * vec2f(clamp(p.x / q.x, 0.0, 1.0), 1.0);
    let s = -sign(q.y);
    let d = min(vec2f(dot(a, a), s * (p.x * q.y - p.y * q.x)), vec2f(dot(b, b), s * (p.y - q.y)));
    return -sqrt(d.x) * sign(d.y);
}

// Capsule whose radius goes from `ra` at a to `rb` at b: a tapering
// stroke, for palm fronds and trunks. (Close enough to a true distance.)
fn sd_taper(p: vec2f, a: vec2f, b: vec2f, ra: f32, rb: f32) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let h = clamp(dot(pa, ba) / dot(ba, ba), 0.0, 1.0);
    return length(pa - ba * h) - mix(ra, rb, h);
}

// Two circles joined by straight sides: radius r1 at the origin, r2 at
// (0, h). A flame or teardrop. (Inigo Quilez's exact version.)
fn sd_uneven_capsule(p_in: vec2f, r1: f32, r2: f32, h: f32) -> f32 {
    let p = vec2f(abs(p_in.x), p_in.y);
    let b = (r1 - r2) / h;
    let a = sqrt(1.0 - b * b);
    let k = dot(p, vec2f(-b, a));
    if (k < 0.0) {
        return length(p) - r1;
    }
    if (k > a * h) {
        return length(p - vec2f(0.0, h)) - r2;
    }
    return dot(p, vec2f(a, b)) - r1;
}

// Union that rounds the joint over about `k`, so parts grow into each
// other like one plant instead of meeting at a sharp notch.
fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = clamp(0.5 + 0.5 * (b - a) / k, 0.0, 1.0);
    return mix(b, a, h) - k * h * (1.0 - h);
}

// Plants come in two parts so they can have two colours: x = distance to
// the trunk, y = distance to the crown (or the whole cactus). A plant
// without a trunk returns NO_PART for it.
const NO_PART: f32 = 1000.0;

// Trees, by variant: 0 round, 1 pine, 2 palm, 3 bush, 4 willow, 5 poplar.
fn tree_parts(p: vec2f, v: u32) -> vec2f {
    switch v {
        case 1u: { // pine: a tall triangle crown
            let trunk = sd_box(p - vec2f(0.0, 0.3), vec2f(0.11, 0.3));
            let crown = sd_triangle(vec2f(p.x, 2.0 - p.y), vec2f(0.7, 1.5));
            return vec2f(trunk, crown);
        }
        case 2u: { // palm: a thin bending trunk and four drooping fronds
            let trunk = min(sd_taper(p, vec2f(0.0, 0.0), vec2f(0.08, 0.8), 0.09, 0.07),
                            sd_taper(p, vec2f(0.08, 0.8), vec2f(0.22, 1.55), 0.07, 0.05));
            let c = vec2f(0.22, 1.6);
            var crown = length(p - c) - 0.11;
            crown = min(crown, min(sd_taper(p, c, vec2f(-0.2, 1.88), 0.09, 0.07), sd_taper(p, vec2f(-0.2, 1.88), vec2f(-0.65, 1.5), 0.07, 0.02)));
            crown = min(crown, min(sd_taper(p, c, vec2f(0.6, 1.9), 0.09, 0.07), sd_taper(p, vec2f(0.6, 1.9), vec2f(0.95, 1.45), 0.07, 0.02)));
            crown = min(crown, min(sd_taper(p, c, vec2f(-0.2, 1.62), 0.08, 0.06), sd_taper(p, vec2f(-0.2, 1.62), vec2f(-0.5, 1.15), 0.06, 0.02)));
            crown = min(crown, min(sd_taper(p, c, vec2f(0.6, 1.62), 0.08, 0.06), sd_taper(p, vec2f(0.6, 1.62), vec2f(0.8, 1.15), 0.06, 0.02)));
            return vec2f(trunk, crown);
        }
        case 3u: { // bush: three round clumps sitting on the ground, no trunk
            var crown = smin(length(p - vec2f(-0.42, 0.38)) - 0.38, length(p - vec2f(0.42, 0.38)) - 0.38, 0.1);
            crown = smin(crown, length(p - vec2f(0.0, 0.62)) - 0.5, 0.1);
            return vec2f(NO_PART, max(crown, -p.y));
        }
        case 4u: { // willow: a dome with a curtain of hanging strands
            let trunk = sd_box(p - vec2f(0.0, 0.45), vec2f(0.1, 0.45));
            var crown = length(p - vec2f(0.0, 1.4)) - 0.6;
            var xs = array<f32, 5>(-0.5, -0.25, 0.0, 0.25, 0.5);
            var low = array<f32, 5>(0.55, 0.75, 0.9, 0.7, 0.5);
            for (var i = 0; i < 5; i++) {
                let strand = sd_segment(p, vec2f(xs[i], 1.35), vec2f(xs[i], low[i])) - 0.14;
                crown = smin(crown, strand, 0.08);
            }
            return vec2f(trunk, crown);
        }
        case 5u: { // poplar / cypress: a tall narrow flame
            let trunk = sd_box(p - vec2f(0.0, 0.2), vec2f(0.07, 0.2));
            let crown = sd_uneven_capsule(p - vec2f(0.0, 0.65), 0.32, 0.05, 1.27);
            return vec2f(trunk, crown);
        }
        default: { // round: a trunk under a round crown
            let trunk = sd_box(p - vec2f(0.0, 0.4), vec2f(0.11, 0.4));
            let crown = length(p - vec2f(0.0, 1.3)) - 0.7;
            return vec2f(trunk, crown);
        }
    }
}

// Cacti, by variant: 0 saguaro (`n` = 0..2 arms), 1 barrel, 2 prickly
// pear, 3 organ pipe. All one part (no trunk colour).
fn cactus_parts(p: vec2f, v: u32, n: f32) -> vec2f {
    var d: f32;
    switch v {
        case 1u: { // barrel: a squat rounded drum with a flower on top
            d = sd_box(p - vec2f(0.0, 0.5), vec2f(0.52 - 0.4, 0.55 - 0.4)) - 0.4;
            d = min(max(d, -p.y), length(p - vec2f(0.0, 1.08)) - 0.13);
        }
        case 2u: { // prickly pear: flat oval paddles stacked on each other
            d = sd_segment(p, vec2f(0.0, 0.32), vec2f(0.0, 0.5)) - 0.3;
            d = smin(d, sd_segment(p, vec2f(-0.28, 0.92), vec2f(-0.4, 1.15)) - 0.24, 0.08);
            d = smin(d, sd_segment(p, vec2f(0.3, 1.0), vec2f(0.42, 1.3)) - 0.22, 0.08);
            d = smin(d, sd_segment(p, vec2f(-0.5, 1.55), vec2f(-0.55, 1.72)) - 0.18, 0.08);
            d = max(d, -p.y);
        }
        case 3u: { // organ pipe: several columns rising from one base
            d = sd_segment(p, vec2f(-0.35, 0.05), vec2f(0.35, 0.05)) - 0.2;
            var xs = array<f32, 4>(-0.42, -0.14, 0.14, 0.42);
            var tops = array<f32, 4>(1.12, 1.67, 1.47, 0.97);
            for (var i = 0; i < 4; i++) {
                d = smin(d, sd_segment(p, vec2f(xs[i], 0.0), vec2f(xs[i], tops[i])) - 0.13, 0.06);
            }
            d = max(d, -p.y);
        }
        default: { // saguaro: a round-topped column with `n` arms bending up
            // Cut at y = 0 so the column stands flat instead of on a round end.
            d = max(sd_segment(p, vec2f(0.0, 0.0), vec2f(0.0, 1.75)) - 0.24, -p.y);
            if (n >= 0.5) {
                let elbow = vec2f(0.6, 0.75);
                let arm = min(sd_segment(p, vec2f(0.0, 0.75), elbow), sd_segment(p, elbow, vec2f(0.6, 1.3)));
                d = min(d, arm - 0.15);
            }
            if (n >= 1.5) {
                let elbow = vec2f(-0.55, 1.0);
                let arm = min(sd_segment(p, vec2f(0.0, 1.0), elbow), sd_segment(p, elbow, vec2f(-0.55, 1.45)));
                d = min(d, arm - 0.15);
            }
        }
    }
    return vec2f(NO_PART, d);
}

// Clouds, by variant: 0 cumulus, 1 towering, 2 flat (stratocumulus),
// 3 twin heaps. Five round puffs (x, y, radius) melted together on a long
// base, cut flat underneath at y = -0.3. Centred on the position, about
// 2 wide and 0.8 tall, so `size` is half the width (the rim `merge` uses).
// `wobble` makes each puff swell and shrink on its own slow beat
// (`ph` is the wobble phase), so the cloud billows instead of stretching.
const CLOUD_BOTTOM: f32 = -0.3;

fn sd_cloud(p: vec2f, v: u32, wobble: f32, ph: f32) -> f32 {
    var puffs: array<vec3f, 5>;
    switch v {
        case 1u: { // towering: one tall heap in the middle
            puffs = array<vec3f, 5>(vec3f(-0.62, -0.1, 0.25), vec3f(-0.25, 0.12, 0.36), vec3f(0.12, 0.3, 0.38), vec3f(0.5, 0.04, 0.32), vec3f(0.8, -0.12, 0.2));
        }
        case 2u: { // flat: a long low row of small puffs
            puffs = array<vec3f, 5>(vec3f(-0.78, -0.14, 0.18), vec3f(-0.44, -0.04, 0.25), vec3f(-0.05, 0.02, 0.27), vec3f(0.35, -0.02, 0.26), vec3f(0.74, -0.13, 0.2));
        }
        case 3u: { // twin heaps with a dip between them
            puffs = array<vec3f, 5>(vec3f(-0.72, -0.1, 0.22), vec3f(-0.38, 0.1, 0.34), vec3f(0.0, -0.06, 0.22), vec3f(0.38, 0.12, 0.35), vec3f(0.74, -0.1, 0.23));
        }
        default: { // cumulus: rising to a round top just off centre
            puffs = array<vec3f, 5>(vec3f(-0.68, -0.08, 0.25), vec3f(-0.32, 0.08, 0.36), vec3f(0.1, 0.12, 0.4), vec3f(0.52, 0.0, 0.32), vec3f(0.8, -0.1, 0.2));
        }
    }
    // The base: a flat slab the puffs sit on.
    var d = sd_segment(p, vec2f(-0.72, -0.14), vec2f(0.78, -0.14)) - 0.16;
    for (var i = 0; i < 5; i++) {
        let f = f32(i);
        // Each puff breathes at its own speed and moment (WHY: in step it
        // would look like the whole cloud pulsing).
        let breathe = 1.0 + 0.6 * wobble * sin(ph * (1.0 + 0.37 * f) + 1.9 * f);
        let c = puffs[i].xy + vec2f(0.1 * wobble * sin(ph * 0.7 + 2.3 * f), 0.0);
        d = smin(d, length(p - c) - puffs[i].z * breathe, 0.1);
    }
    return max(d, CLOUD_BOTTOM - p.y);
}

fn plant_parts(p: vec2f, tree: bool, v: u32, n: f32) -> vec2f {
    if (tree) {
        return tree_parts(p, v);
    }
    return cactus_parts(p, v, n);
}

// How much a point belongs to the trunk (1) rather than the crown (0):
// whichever part is nearer, softened over a small band.
fn trunk_share(parts: vec2f) -> f32 {
    return 1.0 - smoothstep(-0.03, 0.03, parts.x - parts.y);
}

@fragment
fn fs_body(in: VOut) -> @location(0) vec4f {
    let b = P.bodies[min(in.index, 47u)];

    // Rotate shape space (counter-clockwise rotation of the shape).
    let rot = b.shape.z;
    let c = cos(rot);
    let s = sin(rot);
    var p = vec2f(c * in.local.x + s * in.local.y, -s * in.local.x + c * in.local.y);

    let ph = b.morph.y;
    let n = round(b.shape.y);
    var d: f32;
    var trunk_w = 0.0; // 0 = `color`, 1 = trunk colour (plants only)
    let id = u32(b.shape.x + 0.5);
    if (is_plant(b)) {
        // Sway: bend sideways, more the higher up (squared, like a stem
        // flexing), so the base stays put and the top moves `wobble`.
        let h = clamp(p.y * 0.5, 0.0, 1.0);
        p.x -= b.morph.x * h * h * (0.7 * sin(ph) + 0.3 * sin(2.3 * ph + 1.0));
        // Morph: blend the two outlines' distances, which melts one shape
        // smoothly into the other; the trunk colour share blends the same way.
        let tree = id == 4u;
        let own = plant_parts(p, tree, u32(b.plant.x), n);
        d = min(own.x, own.y);
        trunk_w = trunk_share(own);
        let m = clamp(b.trunk.a, 0.0, 1.0);
        if (m > 0.0) {
            let other = plant_parts(p, !tree, u32(b.plant.y), n);
            d = mix(d, min(other.x, other.y), m);
            trunk_w = mix(trunk_w, trunk_share(other), m);
        }
    } else if (is_cloud(b)) {
        d = sd_cloud(p, u32(b.plant.x), b.morph.x, ph);
    } else {
        // Morph: stretch the outline by an amount that varies around it and
        // drifts with the phase, like a slowly breathing membrane. Three
        // unrelated sine waves keep it from looking mechanical.
        let a = atan2(p.y, p.x);
        let w = b.morph.x * (0.5 * sin(3.0 * a + ph) + 0.3 * sin(5.0 * a - 1.7 * ph + 1.0) + 0.2 * sin(2.0 * a + 2.3 * ph + 2.0));
        let stretch = max(1.0 + w, 0.05);
        p = p / stretch;
        if (id == 1u) {
            d = sd_polygon(p, n);
        } else if (id == 2u) {
            d = sd_star(p, n, max(2.0, n * 0.6));
        } else {
            d = length(p) - 1.0; // circle and blob
        }
        d = d * stretch;
    }

    // Antialias over about one pixel, whatever the body's on-screen size.
    let aa = max(fwidth(d), 1e-4);
    // The rim is at least ~1.5 pixels so a thin outline never vanishes.
    let half_width = max(b.shape.w * 0.5, aa * 0.75);
    var rim = 1.0 - smoothstep(half_width - aa, half_width + aa, abs(d));
    if (is_cloud(b) && b.shape.w <= 0.0) {
        rim = 0.0; // a cloud with line_width 0 has no outline at all, only its soft edge
    }
    let inside = 1.0 - smoothstep(-aa, aa, d);

    var base = mix(b.color_fill.rgb, b.trunk.rgb, trunk_w);
    var fill_in = inside;
    if (is_cloud(b)) {
        // Soft-ish edge: the fill fades in over a band instead of one
        // pixel, like vapour thinning out at the edge of a cloud.
        fill_in = 1.0 - smoothstep(-0.08, aa, d);
        // Mass: darker towards the flat bottom, brightest at the tops,
        // the way sunlight falls on a real cumulus.
        base *= mix(0.62, 1.0, smoothstep(CLOUD_BOTTOM, 0.45, p.y));
    }
    var rgb = base * (rim + b.color_fill.a * fill_in) * in.fog;
    var shade = b.morph.z * fill_in * in.fog;
    if (b.morph.w > 0.5) {
        // Solid sphere: an opaque dark ball (alpha 1 wipes out the grid and
        // glow behind it; particles behind it are hidden in particles.wgsl).
        // Shade it like a ball seen face-on: `facing` is 1 at the centre and
        // falls to 0 at the (wobbling) edge, so a faint glow gathers at the
        // limb, like light bending round a black hole, and the middle stays
        // near black.
        let r = clamp(1.0 + d, 0.0, 1.0); // 0 at the centre, 1 at the edge
        let facing = sqrt(1.0 - r * r);
        let limb = pow(1.0 - facing, 3.0);
        rgb += b.color_fill.rgb * (0.005 + 0.12 * limb) * inside * in.fog;
        shade = inside * in.fog;
    }
    return vec4f(rgb, shade);
}

// `lattice.core`: a black hole's core, one instance per V.cores entry.
// Drawn FIRST in the pass, as an exact sphere silhouette: the quad lies in
// the plane of the circle where the camera's sight lines just graze the
// sphere (centre S - n r^2/d, radius r sqrt(d^2 - r^2)/d), so `local`
// length 1 is the true outline from any angle and perspective. Inside it is
// opaque black (alpha 1 wipes the background); the passes drawn after test
// themselves against the same sphere (core_hides) and skip what it hides.
// Just outside the edge: a thin photon ring (V.cores[3k + 1].rgb), and/or
// the glow of a feeding hole (V.cores[3k + 2], `core.glow`): a soft warm
// halo, brighter where the swirling matter comes towards the camera.
struct CoreOut {
    @builtin(position) clip: vec4f,
    @location(0) local: vec2f,
    @location(1) @interpolate(flat) ring: vec3f,
    // `core.glow`: rgb = colour x brightness x fed, w = width (radii).
    @location(2) @interpolate(flat) glow: vec4f,
    // How fast the matter at `local` direction (x, y) comes towards the
    // camera (dot with the unit direction; spin sense and `lopsided` in).
    @location(3) @interpolate(flat) beam: vec2f,
}

const CORE_REACH: f32 = 1.6; // quad half-size in silhouette radii (room for the ring)

@vertex
fn vs_core(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> CoreOut {
    var corners = array<vec2f, 6>(
        vec2f(-1.0, -1.0), vec2f(1.0, -1.0), vec2f(1.0, 1.0),
        vec2f(-1.0, -1.0), vec2f(1.0, 1.0), vec2f(-1.0, 1.0),
    );
    let k = min(ii, 7u);
    let s = V.cores[3u * k];
    var out: CoreOut;
    out.local = corners[vi] * CORE_REACH;
    out.ring = V.cores[3u * k + 1u].rgb;
    let g = V.cores[3u * k + 2u];
    out.glow = vec4f(g.rgb, V.cores[3u * k + 1u].w);
    out.beam = vec2f(0.0);
    let v = s.xyz - V.cam_pos.xyz;
    let d = length(v);
    if (d <= s.w * 1.001 || ii >= u32(V.core_count)) {
        out.clip = vec4f(2.0, 2.0, 2.0, 1.0); // camera inside, or unused
        return out;
    }
    let n = v / d;
    let up = select(vec3f(0.0, 0.0, 1.0), vec3f(0.0, 1.0, 0.0), abs(n.z) > 0.9);
    let u = normalize(cross(n, up));
    let w = cross(u, n);
    let centre = s.xyz - n * (s.w * s.w / d);
    let rho = s.w * sqrt(d * d - s.w * s.w) / d;
    let world = centre + rho * (out.local.x * u + out.local.y * w);
    out.clip = V.view_proj * vec4f(world, 1.0);
    // Doppler: matter at the edge in direction e = x u + y w circles the
    // well's z axis (velocity along z x e, w = spin sense x lopsided); its
    // speed towards the camera is that along -n, linear in (x, y). From
    // straight above the orbit is across the view: no lopsidedness.
    let zx = vec3f(0.0, 0.0, 1.0);
    out.beam = g.w * vec2f(dot(cross(zx, u), -n), dot(cross(zx, w), -n));
    return out;
}

@fragment
fn fs_core(in: CoreOut) -> @location(0) vec4f {
    let l = length(in.local);
    let aa = max(fwidth(l), 1e-4);
    // Opaque black up to the outline (antialiased over about a pixel).
    let inside = 1.0 - smoothstep(1.0 - aa, 1.0 + 0.5 * aa, l);
    // Photon ring: a thin gaussian band just outside the outline, 3 % of the
    // radius wide but never under ~a pixel (so it never flickers away) nor
    // over ~3 pixels (a huge core still gets a hairline). When a pixel is
    // wider than 3 %, the band dims by as much: a small (far) core gets a
    // faint hairline, not a fat bright circle.
    let rw = max(0.8 * aa, min(0.03, 3.0 * aa));
    let x = (l - 1.0 - rw) / rw;
    let ring = exp(-x * x) * min(1.0, 0.03 / rw) * (1.0 - smoothstep(CORE_REACH - 0.3, CORE_REACH, l));
    var rgb = in.ring * ring * (1.0 - inside);
    // `core.glow`: hot matter just outside the edge of a feeding hole. A
    // soft halo fading outwards over `width` radii, with a brighter inner
    // rim hugging the silhouette; amber-gold, warm white at the very edge;
    // beamed: brighter where the matter comes towards us (a crescent).
    if (in.glow.r + in.glow.g + in.glow.b > 0.0) {
        let gw = max(in.glow.w, aa);
        let o = max(l - 1.0, 0.0) / gw;
        let rim = exp(-o * o * 16.0);
        let halo = 0.7 * exp(-2.0 * o) + 0.3 * rim;
        let dop = dot(in.local / max(l, 1e-4), in.beam);
        let beam = pow(max(1.0 + 0.5 * dop, 0.0), 3.0);
        let lum = max(in.glow.r, max(in.glow.g, in.glow.b));
        // Only the inner rim on the bright side turns towards a warm white
        // (a bit brighter than the amber, never a neutral grey).
        let hot = clamp(0.4 * rim * min(beam, 1.5), 0.0, 1.0);
        let col = mix(in.glow.rgb, vec3f(1.0, 0.86, 0.62) * lum * 1.3, hot);
        // A small (far) core: a pixel is wider than the halo, so dim it by
        // as much (a faint warm point, not a fat disc).
        let far = min(1.0, in.glow.w / aa) * (1.0 - smoothstep(CORE_REACH - 0.3, CORE_REACH, l));
        rgb += col * halo * beam * far * (1.0 - inside);
    }
    return vec4f(rgb, inside);
}
