// Background lattice: a grid of vertical and horizontal lines that sway with
// the music and dent towards the scene's sinks ("gravity wells").
//
// There is no vertex buffer. Every vertex works out where it is from its
// index alone: which line, which segment along it, and which end of that
// segment. Lines are drawn as a line list (2 vertices per segment) and
// added (additive blending) into the HDR scene before the particles.

struct LatticeSink {
    pos_strength: vec4f, // xyz = position, w = strength (negative pushes)
    radius: vec4f,       // x = radius, yzw unused
}

struct LatticeParams {
    center: vec4f,       // xyz = grid centre, w = spacing
    half: vec4f,         // x, y = half width / height, z = time (s), w = wells
    color: vec4f,        // rgb = colour * intensity, a = scroll x (lines, 0..1)
    wave: vec4f,         // x = amplitude, y = speed (rad/s), z = 2*pi / wavelength, w = scroll y (lines)
    lines_x: u32,        // vertical lines either side of the centre one
    lines_y: u32,        // horizontal lines either side of the centre one
    segments: u32,       // segments per line
    sink_count: u32,
    sinks: array<LatticeSink, 8>,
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

@group(0) @binding(0) var<uniform> L: LatticeParams;
@group(0) @binding(1) var<uniform> V: View;

struct VOut {
    @builtin(position) clip: vec4f,
    @location(0) color: vec3f,
}

@vertex
fn vs_lattice(@builtin(vertex_index) vi: u32) -> VOut {
    // Which line, which segment, which end of the segment.
    let per_line = L.segments * 2u;
    let line = vi / per_line;
    let segment = (vi % per_line) / 2u;
    let end = vi % 2u;
    // 0..1 along the line.
    let t = f32(segment + end) / f32(L.segments);

    let nx = 2u * L.lines_x + 1u;
    let spacing = L.center.w;
    let time = L.half.z;
    let amp = L.wave.x;
    let speed = L.wave.y;
    let k = L.wave.z;

    // Local grid position (relative to the centre) before any bending.
    // The sway follows the original: each line slides sideways as a whole,
    // its phase set by where the line sits, so neighbours ripple in turn.
    var p: vec2f;
    if (line < nx) {
        // Vertical line.
        // `+ L.color.a` slides every line by the scroll (a fraction of a
        // spacing); the edge fade hides lines coming and going.
        let base = (f32(line) - f32(L.lines_x) + L.color.a) * spacing;
        p = vec2f(base + sin(time * speed + base * k) * amp, mix(-L.half.y, L.half.y, t));
    } else {
        // Horizontal line.
        let base = (f32(line - nx) - f32(L.lines_y) + L.wave.w) * spacing;
        p = vec2f(mix(-L.half.x, L.half.x, t), base + sin(time * speed + base * k) * amp);
    }

    // Fade towards the edges so the grid has no hard border.
    let edge = max(abs(p.x) / max(L.half.x, 1e-4), abs(p.y) / max(L.half.y, 1e-4));
    let edge_fade = 1.0 - smoothstep(0.75, 1.0, edge);

    // Gravity wells: each sink pulls nearby grid points towards itself (in
    // the grid's plane) and sinks them away from the viewer. The pull is a
    // fraction of the distance (< 1), so lines bunch up but never cross.
    var world = L.center.xyz + vec3f(p, 0.0);
    var offset = vec3f(0.0);
    var glow = 0.0;
    for (var i = 0u; i < min(L.sink_count, 8u); i++) {
        let s = L.sinks[i];
        let r = max(s.radius.x, 1e-3);
        let d = s.pos_strength.xy - world.xy;
        let falloff = exp(-dot(d, d) / (r * r));
        let pull = clamp(L.half.w * s.pos_strength.w, -0.9, 0.9) * falloff;
        offset += vec3f(d * pull, -pull * r);
        glow += abs(pull);
    }
    world += offset;

    var out: VOut;
    // Lines are clipped by the GPU in clip space, so no divide-by-w here:
    // that keeps lines that pass behind a perspective camera correct.
    out.clip = V.view_proj * vec4f(world, 1.0);

    // Same exponential depth fog as the particles, as plain dimming: a
    // faint line blended towards the fog colour would just tint the screen.
    let depth = dot(world - V.cam_pos.xyz, V.cam_forward.xyz);
    let fog = exp(-V.fog_density * max(depth - V.cam_forward.w, 0.0));
    // Lines brighten a little inside a well, so the dent reads at a glance.
    out.color = L.color.rgb * edge_fade * (1.0 + glow) * fog;
    return out;
}

@fragment
fn fs_lattice(in: VOut) -> @location(0) vec4f {
    return vec4f(in.color, 0.0);
}
