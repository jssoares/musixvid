// Background lattice: a grid of vertical and horizontal lines that sway with
// the music and dent towards the scene's sinks ("gravity wells").
//
// There is no vertex buffer. Every vertex works out where it is from its
// index alone: which line, which segment along it, and which end of that
// segment. Lines are drawn as a line list (2 vertices per segment) and
// added (additive blending) into the HDR scene before the particles.

struct LatticeSink {
    pos_strength: vec4f, // xyz = position, w = strength (negative pushes)
    radius: vec4f,       // x = radius; `inflow`: y = squeeze (halvings at the core), w = reach
}

struct LatticeParams {
    center: vec4f,       // xyz = grid centre, w = spacing
    half: vec4f,         // x, y = half width / height, z = time (s), w = wells
    color: vec4f,        // rgb = colour * intensity, a = scroll x (lines, 0..1)
    wave: vec4f,         // x = amplitude, y = speed (rad/s), z = 2*pi / wavelength, w = scroll y (lines)
    terrain: vec4f,      // x = height, y = roughness, z = valley width, w = wind
    terrain2: vec4f,     // x = bend every, y = seed, z = snow line, w = 1 if terrain is on
    land_offset: vec4f,  // xy = scroll so far (scene units): land point = world xy - this; z = thin (0 = off)
    low: vec4f,          // rgb = low land colour * intensity
    high: vec4f,         // rgb = high land colour * intensity
    snow: vec4f,         // rgb = snow colour * intensity
    lines_x: u32,        // vertical lines either side of the centre one
    lines_y: u32,        // horizontal lines either side of the centre one
    segments: u32,       // segments per line
    sink_count: u32,
    sinks: array<LatticeSink, 8>,
    // `lattice.feed`: finer grid round fed wells. x = number of spots,
    // y = fine lines either side of a spot's centre (quarter spacing),
    // z = segments per fine line, w unused.
    // `feed.wide` instead: x = 0, y = fronts, z = 0, w = finer lines per
    // normal cell over the whole plane (1 = halves, 3 = + quarters);
    // the plane-wide fed level is land_offset.w.
    fine: vec4u,
    // Two per spot: [xyz = centre, w = fed 0..2], [x = reach, y = glow,
    // z = front width (`feed.wide` only), w unused].
    spots: array<vec4f, 16>,
    // `lattice.feed.inflow`: x = wells that squeeze the grid (0 = off),
    // y = 1 for `lattice.thin_even` (fade by the cell's smaller side), z, w unused.
    // Per well, sinks[i].radius = [radius, squeeze, 0, reach].
    flow: vec4u,
    // White holes: hills in the grid, xy = centre, z = height (0 = unused).
    bumps: array<vec4f, 4>,
    // White holes: spikes in the grid, xy = centre, z = height, w = push
    // (0..1); both 0 = unused.
    spikes: array<vec4f, 4>,
    // `lattice.hole_tint`: rgb = colour at the bottom of a well / the tip
    // of a spike (x intensity), w = how much (0 = off).
    tint_well: vec4f,
    tint_spike: vec4f,
    // `container.grid_fade`: x = how much the far grid fades into the
    // background haze (0 = off).
    haze: vec4f,
}

// White holes (`emitters[].spike` / `push`): how wide a spike's base is
// for its height (scene units), and how far past that its push reaches.
fn spike_base(h: f32) -> f32 {
    return 0.35 + 0.6 * h;
}
const PUSH_REACH: f32 = 1.3;
// Most halvings undone at a pushing hole's core. The push map
// rho -> rho 2^(a^2 v) stays monotonic (no folds) for v < ~1.33.
const PUSH_MAX: f32 = 1.2;

// White holes (`emitters[].bump`): a gentle round hill towards the viewer,
// the opposite of a well's dent. Height 0 slots add nothing.
fn hills(w: vec3f) -> vec3f {
    var offset = vec3f(0.0);
    for (var i = 0u; i < 4u; i++) {
        let b = L.bumps[i];
        if (b.z > 0.0) {
            let r = 0.25 + 1.5 * b.z;
            let d = w.xy - b.xy;
            let f = exp(-dot(d, d) / (r * r));
            offset += vec3f(d * (0.3 * b.z * f), b.z * f);
        }
    }
    // Spikes: the mirror of a well's funnel, pointing up. Height
    // z = H (1 - rho/base)^3: sharp at the tip (a cusp), flat with zero
    // slope and curvature at the base, so no edge shows.
    for (var i = 0u; i < 4u; i++) {
        let b = L.spikes[i];
        if (b.z > 0.0) {
            let x = min(length(w.xy - b.xy) / spike_base(b.z), 1.0);
            let k = 1.0 - x;
            offset.z += b.z * k * k * k;
        }
    }
    return offset;
}

// `hole_tint`: how far up the highest spike a point sits, 0 at the base ..
// 1 at the tip, eased so the flanks (not just the tip) take the colour.
// A spike still rising (height < 0.3) tints less.
fn spike_up(w: vec2f) -> f32 {
    var up = 0.0;
    for (var i = 0u; i < 4u; i++) {
        let b = L.spikes[i];
        if (b.z > 0.0) {
            let k = 1.0 - min(length(w - b.xy) / spike_base(b.z), 1.0);
            up = max(up, pow(k, SPIKE_TINT_EASE) * min(b.z / 0.3, 1.0));
        }
    }
    return up;
}
const SPIKE_TINT_EASE: f32 = 1.0;
// `hole_tint`: spike flanks also brighten by up to this much (x hole_tint):
// steep lines there are thinned by the crowd fade and hard to see.
const SPIKE_LIFT: f32 = 0.8;

// `hole_tint` mixes colours in Oklab: blue -> amber then passes through a
// soft grey, not the violet a plain RGB mix gives. Linear RGB in and out.
fn to_oklab(c: vec3f) -> vec3f {
    let l = 0.4122214708 * c.r + 0.5363325363 * c.g + 0.0514459929 * c.b;
    let m = 0.2119034982 * c.r + 0.6806995451 * c.g + 0.1073969566 * c.b;
    let s = 0.0883024619 * c.r + 0.2817188376 * c.g + 0.6299787005 * c.b;
    let q = pow(max(vec3f(l, m, s), vec3f(0.0)), vec3f(1.0 / 3.0));
    return vec3f(
        0.2104542553 * q.x + 0.7936177850 * q.y - 0.0040720468 * q.z,
        1.9779984951 * q.x - 2.4285922050 * q.y + 0.4505937099 * q.z,
        0.0259040371 * q.x + 0.7827717662 * q.y - 0.8086757660 * q.z,
    );
}
fn from_oklab(c: vec3f) -> vec3f {
    let l = c.x + 0.3963377774 * c.y + 0.2158037573 * c.z;
    let m = c.x - 0.1055613458 * c.y - 0.0638541728 * c.z;
    let s = c.x - 0.0894841775 * c.y - 1.2914855480 * c.z;
    let q = vec3f(l * l * l, m * m * m, s * s * s);
    return max(vec3f(
        4.0767416621 * q.x - 3.3077108236 * q.y + 0.2309691193 * q.z,
        -1.2684380046 * q.x + 2.6097574011 * q.y - 0.3413193965 * q.z,
        -0.0041960863 * q.x - 0.7034186147 * q.y + 1.7076147010 * q.z,
    ), vec3f(0.0));
}
// `keep` (0..1): how much of a's lightness to keep. The redshift keeps it
// (only the hue warms: the funnel's bunched lines would otherwise add up
// to white); the blueshift doesn't (the tip whitens).
fn mix_oklab(a: vec3f, b: vec3f, t: f32, keep: f32) -> vec3f {
    let la = to_oklab(a);
    var m = mix(la, to_oklab(b), t);
    m.x = mix(m.x, la.x, keep);
    return from_oklab(m);
}
// The redshift down a well: blue -> a desaturated warm -> `b`, in Oklab,
// never through purple (a > 0 while b < 0 is the violet/lilac quarter, so
// a is held at 0 until b has turned warm). Lightness: `keep` of a's.
fn mix_warm(a: vec3f, b: vec3f, t: f32, keep: f32) -> vec3f {
    let la = to_oklab(a);
    let lb = to_oklab(b);
    let mid = vec2f(min(lb.y, 0.0), lb.z) * 0.35;
    var ab = select(mix(mid, lb.yz, 2.0 * t - 1.0), mix(la.yz, mid, 2.0 * t), t < 0.5);
    if (ab.y < 0.0) {
        ab.x = min(ab.x, 0.0);
    }
    let l = mix(mix(la.x, lb.x, t), la.x, keep);
    return from_oklab(vec3f(l, ab));
}
// `hole_tint`: a well's dent tints by smoothstep(FROM, TO, pull / most
// pull): the rim stays grid blue, the colour turns quickly part way down
// and is fully warm below. GAIN: hole_tint 0.75 already reaches full warm
// down the well (the spike keeps hole_tint as it is). KEEP: how much of the
// line's own lightness the warm keeps (all of it: bunched funnel lines
// would add up to white; none: as light as the well colour).
const WELL_TINT_FROM: f32 = 0.12;
const WELL_TINT_TO: f32 = 0.6;
const WELL_TINT_GAIN: f32 = 1.35;
const WELL_TINT_KEEP: f32 = 0.6;

// White holes: the reverse of the `inflow` squeeze. A grid point q goes to
// c + (q - c) 2^(+a^2 v), a = 1 - smoothstep(SQUEEZE_CORE R, R, rho),
// R = PUSH_REACH x the spike's base, v = PUSH_MAX x push: cells near the
// tip get wider (spacetime pouring out), the far grid is untouched.
fn push(q: vec2f) -> vec2f {
    var p = q;
    for (var i = 0u; i < 4u; i++) {
        let b = L.spikes[i];
        if (b.w > 0.0) {
            let reach = PUSH_REACH * spike_base(b.z);
            let a = 1.0 - smoothstep(SQUEEZE_CORE * reach, reach, length(p - b.xy));
            p = b.xy + (p - b.xy) * exp2(a * a * PUSH_MAX * min(b.w, 1.0));
        }
    }
    return p;
}

// `inflow`: inside SQUEEZE_CORE x reach a well squeezes the grid evenly
// (by its whole squeeze); from there out to its reach the squeeze eases off.
const SQUEEZE_CORE: f32 = 0.15;
// `inflow` with `thin` off: lines fade once closer than this on screen.
const SQUEEZE_THIN: f32 = 0.006;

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

@group(0) @binding(0) var<uniform> L: LatticeParams;
@group(0) @binding(1) var<uniform> V: View;

// `lattice.core`: is the world point `p` (already bent) hidden by a black
// hole's core? There is no depth buffer, so every pass tests itself against
// the cores' spheres (V.cores): hidden if the straight line from the camera
// to `p` enters a sphere before reaching `p`, i.e. `p` lies inside a core or
// behind it from this camera. Cores are drawn first (bodies.wgsl), so what
// survives in front of one is simply drawn over its black.
fn core_hides(p: vec3f) -> bool {
    let n = u32(V.core_count);
    if (n == 0u) {
        return false;
    }
    let c = V.cam_pos.xyz;
    let d = p - c;
    let a = dot(d, d);
    for (var k = 0u; k < min(n, 8u); k++) {
        let s = V.cores[3u * k];
        let f = c - s.xyz;
        let cc = dot(f, f) - s.w * s.w;
        if (cc <= 0.0) {
            continue; // the camera is inside this core: it hides nothing
        }
        let b = dot(f, d);
        let disc = b * b - a * cc;
        if (disc <= 0.0) {
            continue;
        }
        let t = (-b - sqrt(disc)) / a; // where the line first enters it
        if (t > 0.0 && t < 1.0) {
            return true;
        }
    }
    return false;
}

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

// ---------------------------------------------------------------------------
// Terrain: a winding valley with mountains either side.
// A COPY of engine/src/terrain.rs (the CPU uses it to put things on the
// ground and steer the camera). Change both the same way; a Rust test
// checks the magic numbers still match.

const PI: f32 = 3.14159265;
const TAU: f32 = 6.28318531;

struct Terrain {
    height: f32,
    roughness: f32,
    valley_width: f32,
    wind: f32,
    bend_every: f32,
    seed: f32,
}

fn wrap_angle(a: f32) -> f32 {
    return a - TAU * floor(a / TAU);
}

fn seed_bits(seed: f32) -> u32 {
    return bitcast<u32>(i32(floor(seed)));
}

// A repeatable random number 0..1 for a grid cell (integer maths: the same
// on every GPU and on the CPU).
fn hash(ix: i32, iy: i32, seed: u32) -> f32 {
    var h: u32 = bitcast<u32>(ix) * 0x8da6b343u;
    h = h ^ (bitcast<u32>(iy) * 0xd8163841u);
    h = h ^ (seed * 0xcb1ab31fu);
    h = h ^ (h >> 16u);
    h = h * 0x7feb352du;
    h = h ^ (h >> 15u);
    h = h * 0x846ca68bu;
    h = h ^ (h >> 16u);
    return f32(h >> 8u) / 16777216.0;
}

fn noise(x: f32, y: f32, seed: u32) -> f32 {
    let fx = floor(x);
    let fy = floor(y);
    var u = x - fx;
    var v = y - fy;
    u = u * u * (3.0 - 2.0 * u);
    v = v * v * (3.0 - 2.0 * v);
    let ix = i32(fx);
    let iy = i32(fy);
    let a = hash(ix, iy, seed);
    let b = hash(ix + 1, iy, seed);
    let c = hash(ix, iy + 1, seed);
    let d = hash(ix + 1, iy + 1, seed);
    return mix(mix(a, b, u), mix(c, d, u), v);
}

fn valley_angles(t: Terrain, ty: f32) -> vec2f {
    let w = PI / max(t.bend_every, 0.1);
    let seed = seed_bits(t.seed);
    let p1 = hash(1, 2, seed) * TAU;
    let p2 = hash(3, 4, seed) * TAU;
    return vec2f(wrap_angle(ty * w + p1), wrap_angle(ty * w * 1.618 + p2));
}

fn terrain_height(t: Terrain, tx: f32, ty: f32) -> f32 {
    if (t.height <= 0.0) {
        return 0.0;
    }
    let a = valley_angles(t, ty);
    let xc = t.wind * (0.7 * sin(a.x) + 0.3 * sin(a.y));
    // The mountain on the inside of a bend is taller (see terrain.rs).
    let bend = -(0.7 * sin(a.x) + 0.785 * sin(a.y)) / 1.485;
    let side = tx - xc;
    let d = abs(side);
    let half = max(t.valley_width, 0.0) * 0.5;
    let shoulder = 0.3 + 0.6 * max(t.valley_width, 0.1);
    let rise = smoothstep(half, half + shoulder, d);
    let inside = clamp(side * bend / max(d, 1e-4), 0.0, 1.0);
    let seed = seed_bits(t.seed);
    let n1 = noise(tx * 0.3, ty * 0.3, seed);
    let n2 = noise(tx * 0.8 + 17.0, ty * 0.8 + 5.0, seed);
    let mass = 0.45 + 0.35 * n1 + 0.6 * inside;
    let detail = t.roughness * (n2 - 0.5) * 0.8;
    return t.height * rise * max(mass + detail, 0.0);
}
// ---------------------------------------------------------------------------

struct VOut {
    @builtin(position) clip: vec4f,
    @location(0) color: vec3f,
    @location(1) wpos: vec3f,  // bent world position (`lattice.core` test)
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
    // With terrain, slide the points ALONG each line with the land too
    // (by less than one segment, so the line itself doesn't move): then each
    // point stays on the same spot of the land and mountains don't shimmer
    // as they glide past. The edge fade hides the ends.
    var along = vec2f(0.0);
    if (L.terrain2.w > 0.5) {
        let seg = vec2f(2.0 * L.half.x, 2.0 * L.half.y) / f32(L.segments);
        along = L.land_offset.xy - seg * floor(L.land_offset.xy / seg);
    }

    // Every vertex after the normal grid's belongs to the finer patches
    // round fed wells (`lattice.feed`): see `fine_line` below.
    let base_lines = nx + 2u * L.lines_y + 1u;
    let fine = line >= base_lines;
    var fine_gain = 1.0;
    var fine_step = vec3f(0.0); // world offset to the neighbouring fine line

    var p: vec2f;
    var main_step = vec3f(0.0); // world offset to the neighbouring normal line (for `thin`)
    if (fine && L.fine.w > 0u) {
        let f = plane_line(vi - base_lines * per_line, t, (f32(segment) + 0.5) / f32(L.segments), along);
        p = f.p;
        fine_gain = f.gain;
        fine_step = f.step;
    } else if (fine) {
        let f = fine_line(vi - base_lines * per_line);
        p = f.p;
        fine_gain = f.gain;
        fine_step = f.step;
    } else if (line < nx) {
        // Vertical line.
        // `+ L.color.a` slides every line by the scroll (a fraction of a
        // spacing); the edge fade hides lines coming and going.
        let base = (f32(line) - f32(L.lines_x) + L.color.a) * spacing;
        p = vec2f(base + sin(time * speed + base * k) * amp, mix(-L.half.y, L.half.y, t) + along.y);
        main_step = vec3f(spacing, 0.0, 0.0);
    } else {
        // Horizontal line.
        let base = (f32(line - nx) - f32(L.lines_y) + L.wave.w) * spacing;
        p = vec2f(mix(-L.half.x, L.half.x, t) + along.x, base + sin(time * speed + base * k) * amp);
        main_step = vec3f(0.0, spacing, 0.0);
    }

    // Fade towards the edges so the grid has no hard border.
    let edge = max(abs(p.x) / max(L.half.x, 1e-4), abs(p.y) / max(L.half.y, 1e-4));
    let edge_fade = 1.0 - smoothstep(0.75, 1.0, edge);

    // Gravity wells: each sink pulls nearby grid points towards itself (in
    // the grid's plane) and sinks them away from the viewer. The pull is a
    // fraction of the distance (< 1), so lines bunch up but never cross.
    var world = L.center.xyz + vec3f(p, 0.0);
    // `inflow`: each pulling well squeezes the grid in towards its core.
    let pre = world;
    // White holes push it outward first (nothing without `push`).
    world = vec3f(push(world.xy), world.z);
    if (L.flow.x > 0u) {
        world = vec3f(squeeze(world.xy), world.z);
    }
    // Land: lift the grid into mountains around a winding valley. The land
    // glides past with the scroll (land point = world xy - offset).
    var h = 0.0;
    let terrain_on = L.terrain2.w > 0.5;
    if (terrain_on) {
        let t = Terrain(L.terrain.x, L.terrain.y, L.terrain.z, L.terrain.w, L.terrain2.x, L.terrain2.y);
        let land = world.xy - L.land_offset.xy;
        h = terrain_height(t, land.x, land.y);
        world.z += h;
    }
    var offset = vec3f(0.0);
    var glow = 0.0;
    var sunk = 0.0; // `hole_tint`: how deep into the dents, 0..1
    for (var i = 0u; i < min(L.sink_count, 8u); i++) {
        let s = L.sinks[i];
        let r = max(s.radius.x, 1e-3);
        let d = s.pos_strength.xy - world.xy;
        let falloff = exp(-dot(d, d) / (r * r));
        let pull = clamp(L.half.w * s.pos_strength.w, -0.9, 0.9) * falloff;
        offset += vec3f(d * pull, -pull * r);
        glow += abs(pull);
        sunk += max(pull, 0.0);
    }
    var up = 0.0;
    if (L.tint_well.w > 0.0) {
        up = spike_up(world.xy);
    }
    world += offset + hills(world);

    var out: VOut;
    // Lines are clipped by the GPU in clip space, so no divide-by-w here:
    // that keeps lines that pass behind a perspective camera correct.
    out.wpos = bend(world);
    out.clip = V.view_proj * vec4f(out.wpos, 1.0);

    // Same exponential depth fog as the particles, as plain dimming: a
    // faint line blended towards the fog colour would just tint the screen.
    let depth = dot(world - V.cam_pos.xyz, V.cam_forward.xyz);
    let fog = exp(-V.fog_density * max(depth - V.cam_forward.w, 0.0));
    // Lines brighten a little inside a well, so the dent reads at a glance.
    var color = L.color.rgb;
    if (terrain_on) {
        // Sea colour on the valley floor, then low -> high colour up the
        // slopes, white above the snow line (if there is one).
        let snow_line = L.terrain2.z;
        let up = smoothstep(0.0, select(L.terrain.x, snow_line, snow_line > 0.0), h);
        let land_color = mix(L.low.rgb, L.high.rgb, up);
        color = mix(color, land_color, smoothstep(0.0, 0.03, h));
        if (snow_line > 0.0) {
            color = mix(color, L.snow.rgb, smoothstep(snow_line * 0.92, snow_line, h));
        }
    }
    if (L.tint_well.w > 0.0) {
        // `hole_tint`: redshift down a well's funnel (towards the warm dust),
        // blueshift up a white hole's spike (towards the icy flash).
        // A sharp turn with depth: plain at the rim, fully warm well down.
        let down = smoothstep(WELL_TINT_FROM, WELL_TINT_TO, sunk / 0.9);
        color = mix_warm(color, L.tint_well.rgb, min(L.tint_well.w * WELL_TINT_GAIN, 1.0) * down, WELL_TINT_KEEP);
        color = mix_oklab(color, L.tint_spike.rgb, L.tint_spike.w * up, 0.0)
            * (1.0 + SPIKE_LIFT * L.tint_spike.w * up);
    }
    out.color = color * edge_fade * (1.0 + glow) * fog;
    if (L.haze.x > 0.0) {
        // Far lines dissolve into the haze: from a little before the focus
        // out to the grid's far reach, so the grid never ends at an edge.
        let reach = V.cam_forward.w + 0.5 * max(L.half.x, L.half.y);
        out.color *= 1.0 - L.haze.x * smoothstep(V.cam_forward.w * 0.8, reach, depth);
    }
    if (fine) {
        // Fade fine lines out where they would be closer than a few pixels
        // on screen (far away or seen at a grazing angle): no shimmer.
        let other = V.view_proj * vec4f(bend(neighbour(world, pre, h, fine_step)), 1.0);
        var footprint = 0.0;
        if (out.clip.w > 1e-4 && other.w > 1e-4) {
            let a = out.clip.xy / out.clip.w;
            let b = other.xy / other.w;
            // Half the NDC distance: a fraction of the screen's height.
            footprint = length(a - b) * 0.5;
        }
        var crowd = smoothstep(0.002, 0.005, footprint);
        if (L.fine.w > 0u && L.land_offset.z > 0.0) {
            // `feed.wide` with `thin`: the finer lines over the whole plane
            // dissolve into the distance like the normal ones.
            // Kept down to half the normal lines' gap: a split cell has
            // to show wherever the normal lines are seen at all.
            crowd = smoothstep(0.2 * L.land_offset.z, 0.5 * L.land_offset.z, footprint);
        }
        out.color *= fine_gain * crowd;
        if (L.fine.w > 0u && fine_gain <= 0.0) {
            // `feed.wide`, not fed here (judged per segment, so both ends
            // agree): a zero-length line, nothing to rasterise.
            out.clip = vec4f(0.0, 0.0, 0.0, 1.0);
        }
    } else if (L.land_offset.z > 0.0 || L.flow.x > 0u) {
        // `lattice.thin`: the same for the normal lines. Far away at a
        // grazing angle many lines share a pixel row and add up to a
        // bright band; dim them as their gap shrinks below `thin`.
        // With `inflow` the same fade keeps a squeezed core from turning
        // into a solid blob (lines fade as the squeeze bunches them).
        let other = V.view_proj * vec4f(bend(neighbour(world, pre, h, main_step)), 1.0);
        var footprint = 0.0;
        if (out.clip.w > 1e-4 && other.w > 1e-4) {
            footprint = length(out.clip.xy / out.clip.w - other.xy / other.w) * 0.5;
        }
        if (L.flow.y > 0u) {
            // `lattice.thin_even`: judge by the cell, not the line. Also
            // measure one step ALONG the line (to the next crossing) and
            // keep the smaller gap, so lines towards the horizon fade where
            // the lines across the view do: far cells fade out as squares.
            let along_step = vec3f(spacing, spacing, 0.0) - main_step;
            let next = V.view_proj * vec4f(bend(neighbour(world, pre, h, along_step)), 1.0);
            var gap = 0.0;
            if (out.clip.w > 1e-4 && next.w > 1e-4) {
                gap = length(out.clip.xy / out.clip.w - next.xy / next.w) * 0.5;
            }
            footprint = min(footprint, gap);
        }
        let thin = select(SQUEEZE_THIN, L.land_offset.z, L.land_offset.z > 0.0);
        out.color *= smoothstep(0.4 * thin, thin, footprint);
    }
    return out;
}

// One vertex of a fine line round a fed well. `fi` counts from the first
// fine vertex. Each spot has (2n + 1) vertical then (2n + 1) horizontal
// lines a quarter spacing apart, centred on the spot and snapped to the
// scrolling grid, so they sit exactly between the normal lines.
struct FineVertex {
    p: vec2f,       // grid-local position (like `p` in vs_lattice)
    gain: f32,      // brightness: 0 = invisible
    step: vec3f,    // world offset to the neighbouring line of this level
}

fn fine_line(fi: u32) -> FineVertex {
    let segs = L.fine.z;
    let n = L.fine.y;
    let per_line = segs * 2u;
    let lines_per_dir = 2u * n + 1u;
    let line = fi / per_line;
    let t = f32((fi % per_line) / 2u + fi % 2u) / f32(segs);
    let spot = min(line / (2u * lines_per_dir), 7u);
    let in_spot = line % (2u * lines_per_dir);
    let vertical = in_spot < lines_per_dir;
    let j = i32(in_spot % lines_per_dir) - i32(n);

    let centre = L.spots[2u * spot];
    let more = L.spots[2u * spot + 1u];
    let fed = centre.w;
    let reach = more.x;
    let glow = more.y;
    let q = L.center.w * 0.25; // quarter spacing
    let c = centre.xy - L.center.xy; // spot centre, grid-local
    let half = f32(n) * q;
    let time = L.half.z;

    // Which quarter line: k counts quarter spacings, the scroll included.
    var scroll = L.color.a;
    var across = c.x;
    var along_c = c.y;
    if (!vertical) {
        scroll = L.wave.w;
        across = c.y;
        along_c = c.x;
    }
    let k = i32(round(across / q - 4.0 * scroll)) + j;
    let kind = ((k % 4) + 4) % 4; // 0 = a normal line, 2 = half, 1 / 3 = quarter
    let base = (f32(k) + 4.0 * scroll) * q;
    let pos = base + sin(time * L.wave.y + base * L.wave.z) * L.wave.x;
    let along = along_c + mix(-half, half, t);

    var out: FineVertex;
    if (vertical) {
        out.p = vec2f(pos, along);
        out.step = vec3f(q, 0.0, 0.0);
    } else {
        out.p = vec2f(along, pos);
        out.step = vec3f(0.0, q, 0.0);
    }
    // Half lines come in with fed 0..1, quarter lines with fed 1..2.
    var level = smoothstep(1.0, 2.0, fed);
    if (kind == 2) {
        level = smoothstep(0.0, 1.0, fed);
        out.step *= 2.0;
    }
    if (kind == 0) {
        level = 0.0; // already drawn by the normal grid
    }
    // Soft round edge, out to the current reach.
    let d = length(out.p - c);
    let falloff = 1.0 - smoothstep(0.5 * reach, reach, d);
    // ...and thin out right at the centre, where the dent bunches every
    // line together (otherwise the core turns into a solid bright blob).
    let core = smoothstep(0.05, 0.4, d);
    out.gain = level * falloff * core * (1.0 + glow);
    return out;
}

// `inflow`: how the wells move a grid point (the same as in vs_lattice).
fn dent(w: vec3f) -> vec3f {
    var offset = vec3f(0.0);
    for (var i = 0u; i < min(L.sink_count, 8u); i++) {
        let s = L.sinks[i];
        let r = max(s.radius.x, 1e-3);
        let d = s.pos_strength.xy - w.xy;
        let pull = clamp(L.half.w * s.pos_strength.w, -0.9, 0.9) * exp(-dot(d, d) / (r * r));
        offset += vec3f(d * pull, -pull * r);
    }
    return offset + hills(w);
}

// `inflow`: ONE grid, its own lines squeezed in towards each pulling well.
// A grid point q goes to  c + (q - c) * 2^(-a^2 u)  (rho = |q - c|, R = the
// well's reach, a = 1 - smoothstep(SQUEEZE_CORE R, R, rho)): the core is
// squeezed evenly by u halvings, and the squeeze eases off to nothing (with
// zero slope) at R, so the far grid is untouched. rho -> rho 2^(-a^2 u)
// only grows with rho, so lines bunch up but never cross; u follows the
// well's feeding (feed.rs), so the lines slide in and later let go.
fn squeeze(q: vec2f) -> vec2f {
    var p = q;
    for (var i = 0u; i < min(L.flow.x, 8u); i++) {
        let s = L.sinks[i];
        let u = s.radius.y;
        if (u > 0.0) {
            let c = s.pos_strength.xy;
            let reach = max(s.radius.w, 1e-3);
            let a = 1.0 - smoothstep(SQUEEZE_CORE * reach, reach, length(p - c));
            p = c + (p - c) * exp2(-a * a * u);
        }
    }
    return p;
}

// Where the neighbouring line's point is (for the crowd fades): `step`
// past this point on the flat grid, then moved like this one. Without
// `inflow` the old shortcut (this point + step).
fn neighbour(world: vec3f, pre: vec3f, h: f32, step: vec3f) -> vec3f {
    if (L.flow.x == 0u) {
        return world + step;
    }
    let q = vec3f(squeeze(push(pre.xy + step.xy)), pre.z + h);
    return q + dent(q);
}

// `feed.wide`: one vertex of the finer lines over the whole plane. They
// sit between the normal lines (same sway, same scroll), `L.fine.w` per
// normal cell: 1 = the half line, 3 = the quarter, half, quarter lines.
// How fine the grid is at a point: the plane-wide level, or behind a
// spot's front (reach) as fed as that spot, ramping up over the front's
// width, whichever is more.
fn plane_line(pi: u32, t: f32, t_mid: f32, along: vec2f) -> FineVertex {
    let per_line = L.segments * 2u;
    let per_cell = L.fine.w;
    let line_p = pi / per_line;
    let cell = line_p / per_cell;
    var o = 2.0; // in quarter spacings past the normal line
    if (per_cell == 3u) {
        o = f32(line_p % per_cell + 1u);
    }
    let kind = u32(o);
    let spacing = L.center.w;
    let time = L.half.z;
    let nx = 2u * L.lines_x + 1u;
    var out: FineVertex;
    // `mid`: the middle of this vertex's segment. How fed the grid is gets
    // measured there, so both ends of a segment agree (a segment is either
    // drawn or collapsed whole).
    var mid: vec2f;
    if (cell < nx) {
        let base = (f32(cell) - f32(L.lines_x) + L.color.a + o * 0.25) * spacing;
        let x = base + sin(time * L.wave.y + base * L.wave.z) * L.wave.x;
        out.p = vec2f(x, mix(-L.half.y, L.half.y, t) + along.y);
        mid = vec2f(x, mix(-L.half.y, L.half.y, t_mid) + along.y);
        out.step = vec3f(spacing * 0.25, 0.0, 0.0);
    } else {
        let base = (f32(cell - nx) - f32(L.lines_y) + L.wave.w + o * 0.25) * spacing;
        let y = base + sin(time * L.wave.y + base * L.wave.z) * L.wave.x;
        out.p = vec2f(mix(-L.half.x, L.half.x, t) + along.x, y);
        mid = vec2f(mix(-L.half.x, L.half.x, t_mid) + along.x, y);
        out.step = vec3f(0.0, spacing * 0.25, 0.0);
    }
    let w = L.center.xy + mid; // world xy before the wells bend it
    var fed = L.land_offset.w;
    var glow = 0.0;
    var core = 1.0;
    for (var i = 0u; i < min(L.fine.y, 8u); i++) {
        let c = L.spots[2u * i];
        let m = L.spots[2u * i + 1u];
        let d = length(w - c.xy);
        let behind = max(m.x - d, 0.0) / max(m.z, 1e-3);
        fed = max(fed, min(c.w, behind));
        // The front's edge glows (only where it makes the grid finer than
        // the plane already is), so the division is seen travelling.
        let edge = smoothstep(0.0, 0.4, behind) * (1.0 - smoothstep(0.8, 2.0, behind));
        glow = max(glow, m.y * edge * step(L.land_offset.w + 0.1, c.w));
        // Thin out right at a well, where the dent bunches every line.
        core = min(core, smoothstep(0.05, 0.4, d));
    }
    // Half lines come in with fed 0..1, quarter lines with fed 1..2.
    var level = smoothstep(1.0, 2.0, fed);
    if (kind == 2u) {
        level = smoothstep(0.0, 1.0, fed);
        out.step *= 2.0;
    }
    // A little fainter than the normal lines (a plane full of them must not
    // just turn the whole grid brighter), but bright enough to read as
    // real grid lines once fully in.
    let faint = select(0.8, 0.9, kind == 2u);
    out.gain = level * faint * core * (1.0 + glow);
    return out;
}

@fragment
fn fs_lattice(in: VOut) -> @location(0) vec4f {
    // `lattice.core`: lines inside or behind a black hole's core are hidden.
    if (core_hides(in.wpos)) {
        discard;
    }
    // `core.fade_grid`: lines fade out as they near a core, over that
    // share of its radius, so the funnel ends in the dark rather than in a
    // bright squeezed circle in front of the sphere.
    if (V.bend.w > 0.0) {
        var f = 1.0;
        for (var k = 0u; k < min(u32(V.core_count), 8u); k++) {
            let s = V.cores[3u * k];
            f = min(f, smoothstep(s.w, s.w * (1.0 + V.bend.w), length(in.wpos - s.xyz)));
        }
        return vec4f(in.color * f, 0.0);
    }
    return vec4f(in.color, 0.0);
}
