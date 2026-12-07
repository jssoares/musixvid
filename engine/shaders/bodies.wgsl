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
    shape: vec4f,        // x = shape id (0 circle, 1 polygon, 2 star, 3 blob, 4 tree, 5 cactus), y = sides, z = rotation (rad), w = line width
    morph: vec4f,        // x = wobble, y = wobble phase (rad), z = shade, w = 1 for a solid sphere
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
    _pad: f32,
}

@group(0) @binding(0) var<uniform> P: BodyParams;
@group(0) @binding(1) var<uniform> V: View;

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
    return b.shape.x > 3.5;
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
    let b = P.bodies[min(ii, 31u)];
    let local = corners[vi] * reach(b);

    var out: VOut;
    out.local = local;
    out.index = ii;
    let clip = V.view_proj * vec4f(b.pos_size.xyz, 1.0);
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

// Tree: a narrow trunk from the base and a crown on top. Fewer than 5
// `sides` makes a pine (a triangle crown), otherwise the crown is round.
fn sd_tree(p: vec2f, n: f32) -> f32 {
    if (n < 5.0) {
        let trunk = sd_box(p - vec2f(0.0, 0.3), vec2f(0.11, 0.3));
        let crown = sd_triangle(vec2f(p.x, 2.0 - p.y), vec2f(0.7, 1.5));
        return min(trunk, crown);
    }
    let trunk = sd_box(p - vec2f(0.0, 0.4), vec2f(0.11, 0.4));
    let crown = length(p - vec2f(0.0, 1.3)) - 0.7;
    return min(trunk, crown);
}

// Saguaro cactus: a round-topped column, flat on the ground, with `n`
// (0, 1 or 2) arms bending upwards at different heights.
fn sd_cactus(p: vec2f, n: f32) -> f32 {
    // Cut at y = 0 so the column stands flat instead of on a round end.
    var d = max(sd_segment(p, vec2f(0.0, 0.0), vec2f(0.0, 1.75)) - 0.24, -p.y);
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
    return d;
}

@fragment
fn fs_body(in: VOut) -> @location(0) vec4f {
    let b = P.bodies[min(in.index, 31u)];

    // Rotate shape space (counter-clockwise rotation of the shape).
    let rot = b.shape.z;
    let c = cos(rot);
    let s = sin(rot);
    var p = vec2f(c * in.local.x + s * in.local.y, -s * in.local.x + c * in.local.y);

    let ph = b.morph.y;
    let n = round(b.shape.y);
    var d: f32;
    let id = u32(b.shape.x + 0.5);
    if (is_plant(b)) {
        // Sway: bend sideways, more the higher up (squared, like a stem
        // flexing), so the base stays put and the top moves `wobble`.
        let h = clamp(p.y * 0.5, 0.0, 1.0);
        p.x -= b.morph.x * h * h * (0.7 * sin(ph) + 0.3 * sin(2.3 * ph + 1.0));
        if (id == 4u) {
            d = sd_tree(p, n);
        } else {
            d = sd_cactus(p, n);
        }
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
    let rim = 1.0 - smoothstep(half_width - aa, half_width + aa, abs(d));
    let inside = 1.0 - smoothstep(-aa, aa, d);

    var rgb = b.color_fill.rgb * (rim + b.color_fill.a * inside) * in.fog;
    var shade = b.morph.z * inside * in.fog;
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
