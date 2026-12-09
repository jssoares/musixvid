// Background lattice: a grid of vertical and horizontal lines that sway with
// the music and dent towards the scene's sinks ("gravity wells").
//
// There is no vertex buffer. Every vertex works out where it is from its
// index alone: which line, which segment along it, and which end of that
// segment. Lines are drawn as a line list (2 vertices per segment) and
// added (additive blending) into the HDR scene before the particles.

struct LatticeSink {
    pos_strength: vec4f, // xyz = position, w = strength (negative pushes)
    radius: vec4f,       // x = radius; `inflow`: y = phase, z = amount, w = reach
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
    // `lattice.feed.inflow`: x = wells with a flowing grid (0 = off),
    // y = finer lines either side of a well's centre, z = levels drawn
    // (finer lines 2^-z spacings apart), w = `finer`.
    // Per well, sinks[i].radius = [radius, phase 0..1, amount 0..1, reach].
    flow: vec4u,
    // White holes: hills in the grid, xy = centre, z = height (0 = unused).
    bumps: array<vec4f, 4>,
}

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
    return offset;
}

// `inflow` (see lattice.rs): segments per flowing line; inside FLOW_CORE x
// reach the zoom is whole; the normal grid hands over from FLOW_RIM x reach.
const FLOW_SEGMENTS: u32 = 40u;
const FLOW_CORE: f32 = 0.15;
const FLOW_RIM: f32 = 0.85;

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
    var flow_normal = 0.0;

    var p: vec2f;
    var main_step = vec3f(0.0); // world offset to the neighbouring normal line (for `thin`)
    // `inflow`: the flowing grids round the wells come after everything else.
    let flow_v0 = base_lines * per_line * (1u + L.fine.w) + L.fine.x * 2u * (2u * L.fine.y + 1u) * L.fine.z * 2u;
    // (the flowing grids: wells x 2 copies x 2 directions x lines x segments)
    let flow = L.flow.x > 0u && vi >= flow_v0;
    if (flow) {
        let f = flow_line(vi - flow_v0);
        p = f.p;
        fine_gain = f.gain;
        fine_step = f.step;
        flow_normal = f.normal;
    } else if (fine && L.fine.w > 0u) {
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
    // `inflow`: the normal (and finer) lines hand over to each well's
    // flowing grid near its rim, where both draw the same lines.
    var flow_mask = 1.0;
    if (L.flow.x > 0u && !flow) {
        for (var i = 0u; i < min(L.flow.x, 8u); i++) {
            let s = L.sinks[i];
            let reach = max(s.radius.w, 1e-3);
            let d = length(s.pos_strength.xy - world.xy);
            flow_mask = min(flow_mask, 1.0 - flow_rim(d, reach));
        }
    }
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
    world += offset + hills(world);

    var out: VOut;
    // Lines are clipped by the GPU in clip space, so no divide-by-w here:
    // that keeps lines that pass behind a perspective camera correct.
    out.clip = V.view_proj * vec4f(world, 1.0);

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
    out.color = color * edge_fade * (1.0 + glow) * fog * flow_mask;
    if (flow) {
        // Fade where neighbouring lines would be closer than a few pixels
        // (the very core, far away, squeezed by a dent: the neighbour is
        // dented too); unused slots draw nothing.
        let undented = world - offset;
        let other = V.view_proj * vec4f(undented + fine_step + dent(undented + fine_step), 1.0);
        var footprint = 0.0;
        if (out.clip.w > 1e-4 && other.w > 1e-4) {
            footprint = length(out.clip.xy / out.clip.w - other.xy / other.w) * 0.5;
        }
        // The normal grid's own lines fade just as they do outside (so the
        // hand-over near the rim can't be seen); finer ones a little sooner.
        var normal = 1.0;
        if (L.land_offset.z > 0.0) {
            normal = smoothstep(0.4 * L.land_offset.z, L.land_offset.z, footprint);
        }
        let crowd = mix(smoothstep(0.003, 0.008, footprint), normal, flow_normal);
        out.color *= fine_gain * crowd;
        if (fine_gain < 0.0) {
            out.clip = vec4f(0.0, 0.0, 0.0, 1.0);
        }
    } else if (fine) {
        // Fade fine lines out where they would be closer than a few pixels
        // on screen (far away or seen at a grazing angle): no shimmer.
        let other = V.view_proj * vec4f(world + fine_step, 1.0);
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
    } else if (L.land_offset.z > 0.0) {
        // `lattice.thin`: the same for the normal lines. Far away at a
        // grazing angle many lines share a pixel row and add up to a
        // bright band; dim them as their gap shrinks below `thin`.
        let other = V.view_proj * vec4f(world + main_step, 1.0);
        var footprint = 0.0;
        if (out.clip.w > 1e-4 && other.w > 1e-4) {
            footprint = length(out.clip.xy / out.clip.w - other.xy / other.w) * 0.5;
        }
        out.color *= smoothstep(0.4 * L.land_offset.z, L.land_offset.z, footprint);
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
    normal: f32,    // `inflow`: 1 = a normal grid line out by the rim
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

// `inflow`: one vertex of the square grid as it flows into a well. There is
// one grid: inside a well's reach R its lines are the same lattice lines
// as outside (plus finer levels between them), only pulled in. A lattice
// point q goes to  c + (q - c) * 2^(-w(rho) * u)  (rho = |q - c|): w is 1
// at the core and eases to 0 (zero slope) at R, so the far grid is
// untouched and every line runs on unbroken; u grows with the well's
// phase, so the lines slide in, one halving per unit of u. The finer
// levels fade in towards the core (by w) and out where they come too close
// (by their spacing on the plane), so the pattern repeats itself every
// halving: an endless zoom into the hole. Two copies half a period apart
// (u = 2 phase and 2 phase + 1) cross-fade so neither wraps while seen;
// they are the same picture at the core and far out.
// gain < 0 = unused slot (nothing drawn).
fn flow_w(rho: f32, reach: f32) -> f32 {
    let a = 1.0 - smoothstep(FLOW_CORE * reach, reach, rho);
    return a * a;
}

fn flow_warp(q: vec2f, c: vec2f, reach: f32, u: f32) -> vec2f {
    return c + (q - c) * exp2(-flow_w(length(q - c), reach) * u);
}

fn flow_line(fi: u32) -> FineVertex {
    let n = L.flow.y;
    let drawn = L.flow.z;   // levels drawn (lines 2^-drawn spacings apart)
    let finest = L.flow.w;  // `finer`
    let lines = 2u * n + 1u;
    let per_dir = lines * FLOW_SEGMENTS * 2u;
    let per_copy = 2u * per_dir;
    let s = L.sinks[fi / (2u * per_copy)];
    let copy = (fi / per_copy) % 2u;
    let local = fi % per_copy;
    let vertical = local < per_dir;
    let li = local % per_dir;
    let line = li / (FLOW_SEGMENTS * 2u);
    let t = f32((li / 2u) % FLOW_SEGMENTS + li % 2u) / f32(FLOW_SEGMENTS);

    let spacing = L.center.w;
    let reach = max(s.radius.w, 1e-3);
    let amount = s.radius.z;
    let sub = f32(1u << drawn);
    let step = spacing / sub;
    let time = L.half.z;
    var scroll = vec2f(L.color.a, L.wave.w);
    // The zoom's centre sits on a node one level finer than drawn, so the
    // two copies (a halving apart) draw the very same lines at the core.
    let c0 = s.pos_strength.xy - L.center.xy;
    let c = (round((c0 / spacing - scroll) * sub * 2.0) / (sub * 2.0) + scroll) * spacing;

    // Which lattice line: k counts finer spacings from the grid's lines.
    var across_c = c.x;
    var along_c = c.y;
    var sc = scroll.x;
    if (!vertical) {
        across_c = c.y;
        along_c = c.x;
        sc = scroll.y;
    }
    let k = i32(round((across_c / spacing - sc) * sub)) + i32(line) - i32(n);
    let base = (f32(k) / sub + sc) * spacing;
    let across = base + sin(time * L.wave.y + base * L.wave.z) * L.wave.x;
    let dx = across - across_c;
    var out: FineVertex;
    if (abs(dx) >= reach) {
        out.gain = -1.0;
        out.p = c;
        return out;
    }
    // Only the chord inside the reach (the grid outside is the normal one).
    let half = sqrt(reach * reach - dx * dx);
    let along = along_c + mix(-half, half, t);
    var q = vec2f(across, along);
    var dir = vec2f(1.0, 0.0);
    if (!vertical) {
        q = vec2f(along, across);
        dir = vec2f(0.0, 1.0);
    }
    // Level: 0 = a normal line, `drawn` = the finest drawn.
    var level = 0u;
    let ku = u32(abs(k));
    if (k != 0 && (ku & (u32(sub) - 1u)) != 0u) {
        level = drawn - countTrailingZeros(ku);
    }
    let lstep = spacing / exp2(f32(level));

    var u = 2.0 * s.radius.y;
    if (copy == 1u) {
        u = 2.0 * fract(s.radius.y + 0.5);
    }
    let weight = 1.0 - abs(u - 1.0);
    u *= amount;
    out.p = flow_warp(q, c, reach, u);
    let next = flow_warp(q + dir * lstep, c, reach, u);
    out.step = vec3f(next - out.p, 0.0);

    let rho = length(q - c);
    let w = flow_w(rho, reach) * amount;
    // Out near the rim the normal lines crowd-fade like the normal grid's.
    out.normal = select(0.0, 1.0 - saturate(4.0 * w), level == 0u);
    var gain = weight;
    // Finer levels: in towards the core (by w), out where their lines
    // would come closer than the finest wanted cells.
    if (level > 0u) {
        gain *= saturate(f32(finest + 1u) * w - f32(level) + 1.0);
    }
    let gap = length(next - out.p);
    let finest_gap = spacing / exp2(f32(finest));
    gain *= smoothstep(0.5 * finest_gap, finest_gap, gap);
    // The normal grid hands over to this one (same lines there) near the
    // rim, and the lines vanish into the core.
    gain *= flow_rim(rho, reach) * smoothstep(0.02 * reach, 0.1 * reach, length(out.p - c));
    out.gain = gain;
    return out;
}

// `inflow`: how much of the grid at distance `d` from a well its flowing
// grid draws (the normal lines draw the rest; both are the same there).
fn flow_rim(d: f32, reach: f32) -> f32 {
    return 1.0 - smoothstep(FLOW_RIM * reach, reach, d);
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
    return vec4f(in.color, 0.0);
}
