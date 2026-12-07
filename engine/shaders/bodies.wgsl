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
    shape: vec4f,        // x = shape id (0 circle, 1 polygon, 2 star, 3 blob), y = sides, z = rotation (rad), w = line width
    morph: vec4f,        // x = wobble, y = wobble phase (rad), z = shade, w unused
}

struct BodyParams {
    aspect: f32,         // output width / height
    count: u32,
    _pad0: u32,
    _pad1: u32,
    bodies: array<Body, 32>,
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

// How far the quad reaches in shape space: room for wobble, star tips and
// the rim's thickness.
fn reach(b: Body) -> f32 {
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

@fragment
fn fs_body(in: VOut) -> @location(0) vec4f {
    let b = P.bodies[min(in.index, 31u)];

    // Rotate shape space (counter-clockwise rotation of the shape).
    let rot = b.shape.z;
    let c = cos(rot);
    let s = sin(rot);
    var p = vec2f(c * in.local.x + s * in.local.y, -s * in.local.x + c * in.local.y);

    // Morph: stretch the outline by an amount that varies around it and
    // drifts with the phase, like a slowly breathing membrane. Three
    // unrelated sine waves keep it from looking mechanical.
    let a = atan2(p.y, p.x);
    let ph = b.morph.y;
    let w = b.morph.x * (0.5 * sin(3.0 * a + ph) + 0.3 * sin(5.0 * a - 1.7 * ph + 1.0) + 0.2 * sin(2.0 * a + 2.3 * ph + 2.0));
    let stretch = max(1.0 + w, 0.05);
    p = p / stretch;

    let n = round(b.shape.y);
    var d: f32;
    let id = u32(b.shape.x + 0.5);
    if (id == 1u) {
        d = sd_polygon(p, n);
    } else if (id == 2u) {
        d = sd_star(p, n, max(2.0, n * 0.6));
    } else {
        d = length(p) - 1.0; // circle and blob
    }
    d = d * stretch;

    // Antialias over about one pixel, whatever the body's on-screen size.
    let aa = max(fwidth(d), 1e-4);
    // The rim is at least ~1.5 pixels so a thin outline never vanishes.
    let half_width = max(b.shape.w * 0.5, aa * 0.75);
    let rim = 1.0 - smoothstep(half_width - aa, half_width + aa, abs(d));
    let inside = 1.0 - smoothstep(-aa, aa, d);

    let rgb = b.color_fill.rgb * (rim + b.color_fill.a * inside) * in.fog;
    let shade = b.morph.z * inside * in.fog;
    return vec4f(rgb, shade);
}
