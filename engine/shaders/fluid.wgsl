// The flow field and matter states. This file is appended to particles.wgsl
// (one shader module), so it can use Params, the noise and the particles.
//
// The fluid is a "stable fluids" solver on a 2D grid lying on a plane in the
// 3D world: move the velocity along itself (advect), add forces, then make
// it incompressible (pressure projection, solved with Jacobi iterations).
// Incompressible flow can't pile up or thin out, so it swirls: that is what
// makes matter carried by it look like smoke, cloud or a whirlpool.

// Must equal MAX_STATES / MAX_CHANGES in src/scene_file/matter.rs.
const MAX_STATES: u32 = 8u;
const MAX_CHANGES: u32 = 16u;
// Jacobi pressure iterations per step: more = stiffer, rounder swirls.
// (The count is set by the Rust side's dispatches, this is only a note.)

// Fixed-point scale for the matter sums (atomics only add integers).
const FIXED: f32 = 64.0;
// Channels per look cell in `accum`: crowd, soft, r, g, b, glow.
const CHANNELS: u32 = 6u;

// Must match `GpuState` in src/fluid.rs.
struct MatterState {
    color: vec4f,   // rgb, w = glow
    look: vec4f,    // x = size, y = soft, z = carry, w = life (0 = keep)
    motion: vec4f,  // x = gravity, y = lift, z = drag, w = wander
    more: vec4f,    // x = gather, y = stretch, z = churn, w = churn size
}

// Must match `GpuChange` in src/fluid.rs.
struct Change {
    a: vec4f,  // x = from, y = to, z = condition id, w = 1 above / 0 below
    b: vec4f,  // x = limit, y = chance per second
}

// Must match `GpuFluid` in src/fluid.rs byte for byte.
struct FluidParams {
    centre: vec4f,  // plane centre xyz, w = carry (how much particles ride the flow)
    axis_u: vec4f,  // plane x axis (unit), w = width
    axis_v: vec4f,  // plane y axis (unit), w = height
    grid: vec4f,    // flow cells x, y; look cells x, y
    forces: vec4f,  // x = curl, y = calm, z = wells, w = swirls
    wind: vec4f,    // xy = steady push, z = gusts, w = emitter push
    misc: vec4f,    // x = lift, y = ground height, z = 1 has ground, w = crowd gain
    flags: vec4f,   // x = states, y = changes, z = 1 fluid runs, w = thickness
    dents: vec4f,   // x = wells spin the flow, y = matter sinks into the dents, z = hover height, w = settle speed (0 = at once)
    states: array<MatterState, MAX_STATES>,
    changes: array<Change, MAX_CHANGES>,
    // White-hole spikes (see lattice.wgsl): xy = centre, z = height, w = push.
    spikes: array<vec4f, 4>,
    // Matter shading, all 0 = off: x = doppler, y = doppler speed,
    // z = glow cap, w = horizon fade. horizon.xy = fade start, end distance.
    shade: vec4f,
    horizon: vec4f,
    // White holes that steer passing matter round them: xy = centre,
    // z = strength (0 = unused), w = reach.
    deflects: array<vec4f, 4>,
    // Galaxies round strong wells (all 0 = off): x = keep swirl, y = disc
    // size, z = arms, w = arm strength. arms: x = winding, y = pattern angle.
    galaxy: vec4f,
    arms: vec4f,
}

// The spike shape in lattice.wgsl (spike_base, (1 - rho/base)^3).
fn spike_base(h: f32) -> f32 {
    return 0.35 + 0.6 * h;
}
// White holes: matter on a spike slides down it, this hard per unit of slope.
// White holes (`emitters[].deflect`) steer passing matter round themselves,
// like water round a post: the part of a motion that heads into the hole
// turns sideways by the share `f` (0..1), at the same speed, so nothing is
// flung away. Outward motion (the hole's own spray) is left alone.
fn deflect_turn(m: vec2f, n: vec2f, f: f32) -> vec2f {
    let vr = dot(m, n);
    if (vr >= 0.0 || f <= 0.0) {
        return m;
    }
    let t = vec2f(-n.y, n.x);
    let side = select(-1.0, 1.0, dot(m, t) >= 0.0);
    let radial = vr * (1.0 - f);
    return n * radial + t * side * sqrt(max(dot(m, m) - radial * radial, 0.0));
}
// How hard deflect hole b acts at offset d from it (strongest at the
// spike, gone by about twice its reach).
fn deflect_fall(b: vec4f, d: vec2f) -> f32 {
    let x = length(d) / max(b.w, 1e-3);
    return b.z * exp(-x * x);
}
const SPIKE_SLIDE: f32 = 0.25;

@group(0) @binding(5) var<uniform> F: FluidParams;
// Velocity: [cells] = the flow (A), then [cells] = a scratch copy (B).
@group(0) @binding(6) var<storage, read_write> vel: array<vec2f>;
// Three f32 layers: pressure, pressure (ping-pong), curl / divergence.
@group(0) @binding(7) var<storage, read_write> scratch: array<f32>;
// Matter sums per look cell (see CHANNELS), filled by cs_update.
@group(0) @binding(8) var<storage, read_write> accum: array<atomic<u32>>;
// Resolved look: [look cells] = (rgb colour, glow), then
// [look cells] = (soft thickness, crowd, 0, 0).
@group(0) @binding(9) var<storage, read_write> look: array<vec4f>;
// The same look buffer, read-only for the drawing.
@group(0) @binding(10) var<storage, read> look_ro: array<vec4f>;

// ----------------------------------------------------------- geometry ---

fn flow_on() -> bool {
    return F.flags.z > 0.5;
}
fn n_cells() -> vec2u {
    return vec2u(F.grid.xy);
}
fn n_look() -> vec2u {
    return vec2u(F.grid.zw);
}
fn plane_size() -> vec2f {
    return vec2f(F.axis_u.w, F.axis_v.w);
}
// World position -> plane position in scene units, (0, 0) at the corner.
fn to_plane(pos: vec3f) -> vec2f {
    let d = pos - F.centre.xyz;
    return vec2f(dot(d, F.axis_u.xyz), dot(d, F.axis_v.xyz)) + 0.5 * plane_size();
}
fn inside_plane(q: vec2f) -> bool {
    return all(q >= vec2f(0.0)) && all(q <= plane_size());
}
// A direction in the world -> the same direction on the plane.
fn dir_on_plane(d: vec3f) -> vec2f {
    return vec2f(dot(d, F.axis_u.xyz), dot(d, F.axis_v.xyz));
}
fn cell_size() -> f32 {
    return F.axis_u.w / F.grid.x;
}
fn cell_index(c: vec2i) -> u32 {
    let n = vec2i(n_cells());
    let k = clamp(c, vec2i(0), n - 1);
    return u32(k.y * n.x + k.x);
}
fn total_cells() -> u32 {
    return n_cells().x * n_cells().y;
}

// The flow's velocity (on the plane) at a plane position, blended between
// the four nearest cells. `layer` 0 = A, 1 = B.
fn sample_vel(q: vec2f, layer: u32) -> vec2f {
    let g = q / cell_size() - 0.5;
    let i = vec2i(floor(g));
    let f = g - floor(g);
    let base = layer * total_cells();
    let a = vel[base + cell_index(i)];
    let b = vel[base + cell_index(i + vec2i(1, 0))];
    let c = vel[base + cell_index(i + vec2i(0, 1))];
    let d = vel[base + cell_index(i + vec2i(1, 1))];
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}

// The flow at a world position, as a world velocity (zero off the plane).
fn flow_at(pos: vec3f) -> vec3f {
    if (!flow_on()) {
        return vec3f(0.0);
    }
    // Just off the plane the edge's flow still carries (fading out), so
    // matter blown off an edge keeps going instead of piling up there.
    let q = to_plane(pos);
    let edge = clamp(q, vec2f(0.0), plane_size());
    let fade = exp(-length(q - edge) / (0.1 * F.axis_u.w));
    let v = sample_vel(edge, 0u) * fade;
    return F.axis_u.xyz * v.x + F.axis_v.xyz * v.y;
}

fn look_index(pos: vec3f) -> i32 {
    let q = to_plane(pos);
    if (!inside_plane(q)) {
        return -1;
    }
    let n = n_look();
    let c = min(vec2u(q / plane_size() * vec2f(n)), n - 1u);
    return i32(c.y * n.x + c.x);
}

// How crowded it is at a world position (last step's matter), 0 off the plane.
fn crowd_at(pos: vec3f) -> f32 {
    let k = look_index(pos);
    if (k < 0) {
        return 0.0;
    }
    return look[n_look().x * n_look().y + u32(k)].y;
}
// The same, blurred wide (a few cells): the large-scale shape of the matter.
fn crowd_wide_at(pos: vec3f) -> f32 {
    let k = look_index(pos);
    if (k < 0) {
        return 0.0;
    }
    return look[n_look().x * n_look().y + u32(k)].z;
}

// ------------------------------------------------------------- matter ---

// `matter` packs the state (low 8 bits) and the state before it (next 8),
// each as index + 1 (0 = no state). See src/fluid.rs pack_matter.
fn matter_state(m: u32) -> u32 {
    return m & 0xffu;
}
fn matter_prev(m: u32) -> u32 {
    return (m >> 8u) & 0xffu;
}
fn state_slot(s: u32) -> MatterState {
    return F.states[min(max(s, 1u) - 1u, MAX_STATES - 1u)];
}

// Seconds a colour change takes, so states melt into each other.
const STATE_BLEND: f32 = 0.4;

// The look of a particle with a state: rgb, glow, size, soft (blended from
// the previous state over STATE_BLEND seconds).
struct Look {
    color: vec3f,
    glow: f32,
    size: f32,
    soft: f32,
}
fn matter_look(m: u32, age: f32) -> Look {
    let now = state_slot(matter_state(m));
    var before = now;
    if (matter_prev(m) > 0u) {
        before = state_slot(matter_prev(m));
    }
    let t = smoothstep(0.0, STATE_BLEND, age);
    var l: Look;
    l.color = mix(before.color.rgb, now.color.rgb, t);
    l.glow = mix(before.color.w, now.color.w, t);
    l.size = mix(before.look.x, now.look.x, t);
    l.soft = mix(before.look.y, now.look.y, t);
    return l;
}

// Mirrors `change_passes` / `step_chance` in src/scene_file/matter.rs.
fn change_passes(above: bool, limit: f32, x: f32) -> bool {
    return select((x < limit), (x > limit), above);
}
fn step_chance(chance: f32, dt: f32) -> f32 {
    if (chance >= 1.0) {
        return 1.0;
    }
    return 1.0 - pow(1.0 - max(chance, 0.0), dt);
}

// Distance to the nearest well that pulls (far away if there is none).
fn nearest_well(pos: vec3f) -> f32 {
    var best = 1e6;
    for (var k = 0u; k < P.sink_count; k++) {
        if (P.sinks[k].pos.w > 0.0) {
            var d = P.sinks[k].pos.xyz - pos;
            if (F.dents.y != 0.0) {
                // Matter lying in a dent sits below the well's centre:
                // measure along the sheet, so depth doesn't count.
                d.z = 0.0;
            }
            best = min(best, length(d));
        }
    }
    return best;
}

// Where this particle rests on the ground: each at its own small height,
// so landed matter lies as a shallow layer, not a single line.
fn ground_at(seed: f32) -> f32 {
    return F.misc.y + 0.04 * fract(seed * 17.3);
}

// How deep the grid dips at a world position: the same dent the lattice
// draws under each well (see lattice.wgsl), with `fluid.dent` in place of
// `lattice.wells`. Positive = down, away from the viewer.
fn dent_depth(pos: vec3f) -> f32 {
    var depth = 0.0;
    for (var k = 0u; k < P.sink_count; k++) {
        let s = P.sinks[k];
        let r = max(s.params.x, 1e-3);
        let d = s.pos.xy - pos.xy;
        let fall = exp(-dot(d, d) / (r * r));
        depth += clamp(F.dents.y * s.pos.w, -0.9, 0.9) * fall * r;
    }
    // White holes lift the sheet into a spike (as the lattice draws it).
    for (var k = 0u; k < 4u; k++) {
        let b = F.spikes[k];
        if (b.z > 0.0) {
            let x = min(length(pos.xy - b.xy) / spike_base(b.z), 1.0);
            depth -= b.z * (1.0 - x) * (1.0 - x) * (1.0 - x);
        }
    }
    return depth;
}

// The measure a change looks at (ids follow `Condition::ALL`).
fn measure(kind: u32, p: Particle) -> f32 {
    switch kind {
        case 0u: { return p.pos.y; }
        case 1u: { return length(p.motion); }
        case 2u: { return p.age; }
        case 3u: { return crowd_at(p.pos); }
        case 4u: { return nearest_well(p.pos); }
        case 5u: { return select(1e6, p.pos.y - ground_at(p.seed), F.misc.z > 0.5); }
        default: { return 1.0; }
    }
}

// Moves a particle with a state on by one step: its own gravity, lift and
// drag, landing on the ground, then the first change whose test passes.
fn step_matter(i: u32, p: ptr<function, Particle>, dt: f32) {
    let s = matter_state((*p).matter);
    if (s == 0u) {
        return;
    }
    let st = state_slot(s);
    (*p).vel.y += (st.motion.y - st.motion.x) * dt;
    (*p).vel *= exp(-st.motion.z * dt);
    if (st.motion.w > 0.0) {
        // Wander: small random kicks along the plane (a random walk), which
        // spreads thin threads of matter into soft volumes.
        let a = rand(i, P.frame_seed + 21.0) * 6.2831853;
        let kick = vec2f(cos(a), sin(a)) * st.motion.w * sqrt(dt) * 4.0;
        (*p).vel += F.axis_u.xyz * kick.x + F.axis_v.xyz * kick.y;
    }
    if (st.more.x != 0.0) {
        // Gather: move up the slope of log(crowd), so matter drifts towards
        // where there is more of it, whatever the overall amount. Thin
        // patches empty into dense ones: separate masses with gaps.
        // Measured over a large distance on the wide crowd: measured finely,
        // matter clumps into many tiny beads instead of a few big masses.
        let h = 8.0 * cell_size();
        let here = crowd_at((*p).pos);
        let u = F.axis_u.xyz * h;
        let v = F.axis_v.xyz * h;
        let gu = log(crowd_wide_at((*p).pos + u) + 0.05) - log(crowd_wide_at((*p).pos - u) + 0.05);
        let gv = log(crowd_wide_at((*p).pos + v) + 0.05) - log(crowd_wide_at((*p).pos - v) + 0.05);
        let g = vec2f(gu, gv) / (2.0 * h);
        // Capped, so the edge of a mass doesn't fling matter.
        // It stops once the matter is crowded (crowd ~1), so masses stay
        // soft volumes instead of collapsing into points.
        let full = 1.0 - smoothstep(0.2, 0.8, here);
        let pull = g * min(1.0, 4.0 / max(length(g), 1e-4)) * st.more.x * full;
        (*p).vel += (F.axis_u.xyz * pull.x + F.axis_v.xyz * pull.y) * dt;
    }
    if (st.more.z > 0.0) {
        // Churn: small eddies of the matter's own, from the same curl noise
        // as the scene's flow field but at the state's eddy size. Curl
        // noise swirls without bunching up, so it tears smooth arcs into
        // curls and clumps; `gather` then pulls those into balls.
        // Worked out on the plane, so it works whichever way the plane faces.
        let q = to_plane((*p).pos) / st.more.w;
        let n = curl(vec3f(q, 7.3), P.flow_time * 3.0, 0.0).xy * st.more.z;
        (*p).pos += (F.axis_u.xyz * n.x + F.axis_v.xyz * n.y) * dt;
    }
    if (F.dents.y != 0.0) {
        // Lie in the grid's dents: each particle floats at its own small
        // height above the dented sheet, so matter reads as a thin layer
        // that follows the funnel down. Eased, so it never jumps.
        let goal = F.centre.z - dent_depth((*p).pos) + F.dents.z * fract((*p).seed * 23.17);
        var z = mix(goal, (*p).pos.z, exp(-8.0 * dt));
        if (F.dents.w > 0.0) {
            // `settle`: far off the sheet it glides in at this speed at most.
            let most = F.dents.w * dt;
            z = clamp(z, (*p).pos.z - most, (*p).pos.z + most);
        }
        (*p).pos.z = z;
        (*p).vel.z = 0.0;
        // ...and slides down the white holes' spikes, outward.
        for (var k = 0u; k < 4u; k++) {
            let b = F.spikes[k];
            if (b.z > 0.0) {
                let d = (*p).pos.xy - b.xy;
                let base = spike_base(b.z);
                let x = length(d) / base;
                if (x < 1.0) {
                    let slope = 3.0 * b.z / base * (1.0 - x) * (1.0 - x);
                    (*p).vel += vec3f(d / max(length(d), 1e-4) * SPIKE_SLIDE * slope * dt, 0.0);
                }
            }
        }
    }
    (*p).age += dt;

    if (F.misc.z > 0.5 && (*p).pos.y < ground_at((*p).seed) && st.motion.x <= st.motion.y) {
        // Matter that doesn't fall (vapour, cloud) bounces off the ground
        // instead of lying on it.
        (*p).pos.y = ground_at((*p).seed);
        (*p).vel.y = abs((*p).vel.y);
    } else if (F.misc.z > 0.5 && (*p).pos.y < ground_at((*p).seed)) {
        // Landed: stay on the ground. The fall's speed turns sideways, so
        // matter splashes and runs off instead of stacking up.
        (*p).pos.y = ground_at((*p).seed);
        let fall = max(-(*p).vel.y, 0.0);
        let side = select(-1.0, 1.0, fract((*p).seed * 31.7) > 0.5);
        (*p).vel.y = 0.0;
        (*p).vel.x += side * fall * 0.4;
    }

    for (var k = 0u; k < u32(F.flags.y); k++) {
        let c = F.changes[k];
        if (u32(c.a.x) + 1u != s) {
            continue;
        }
        if (!change_passes(c.a.w > 0.5, c.b.x, measure(u32(c.a.z), *p))) {
            continue;
        }
        if (rand(i, P.frame_seed + 11.0 + f32(k)) >= step_chance(c.b.y, dt)) {
            continue;
        }
        let next = u32(c.a.y) + 1u;
        (*p).matter = next | (s << 8u);
        (*p).age = 0.0;
        let life = state_slot(next).look.w;
        if (life > 0.0) {
            // A fresh life. Just under 1: the sprite fades in over the last
            // 5 % of life, which would make it blink out for a moment.
            (*p).life = 0.94;
            (*p).decay = 0.94 / life;
        }
        break;
    }
}

// How strongly the flow carries this particle.
fn carry_of(p: Particle) -> f32 {
    let s = matter_state(p.matter);
    if (s == 0u) {
        return F.centre.w;
    }
    return F.centre.w * state_slot(s).look.z;
}

// Add this particle to the matter sums of its look cell.
fn add_matter(p: Particle) {
    if (!flow_on() || p.life <= 0.0) {
        return;
    }
    let k = look_index(p.pos);
    if (k < 0) {
        return;
    }
    let base = u32(k) * CHANNELS;
    atomicAdd(&accum[base], u32(FIXED));
    let s = matter_state(p.matter);
    if (s == 0u) {
        return;
    }
    let l = matter_look(p.matter, p.age);
    let w = l.soft * FIXED;
    if (w <= 0.0) {
        return;
    }
    atomicAdd(&accum[base + 1u], u32(w));
    atomicAdd(&accum[base + 2u], u32(l.color.r * w));
    atomicAdd(&accum[base + 3u], u32(l.color.g * w));
    atomicAdd(&accum[base + 4u], u32(l.color.b * w));
    atomicAdd(&accum[base + 5u], u32(l.glow * w));
}

// ---------------------------------------------------------- fluid steps ---

fn cell_of(gid: vec3u) -> vec2i {
    return vec2i(gid.xy);
}
fn in_grid(c: vec2i) -> bool {
    return all(c < vec2i(n_cells()));
}
// Centre of a cell, as a plane position.
fn cell_centre(c: vec2i) -> vec2f {
    return (vec2f(c) + 0.5) * cell_size();
}
fn plane_to_world(q: vec2f) -> vec3f {
    let o = q - 0.5 * plane_size();
    return F.centre.xyz + F.axis_u.xyz * o.x + F.axis_v.xyz * o.y;
}

// 1. Advect A into B and add the forces.
@compute @workgroup_size(8, 8)
fn cs_advect(@builtin(global_invocation_id) gid: vec3u) {
    let c = cell_of(gid);
    if (!in_grid(c)) {
        return;
    }
    let dt = P.dt;
    let q = cell_centre(c);
    // Where the matter now here came from (semi-Lagrangian: always stable).
    var v = sample_vel(q - dt * vel[cell_index(c)], 0u);
    let world = plane_to_world(q);
    let normal = cross(F.axis_u.xyz, F.axis_v.xyz);

    // Swirls spin the flow around them.
    for (var k = 0u; k < P.vortex_count; k++) {
        let s = P.vortices[k];
        let d = q - to_plane(s.pos.xyz);
        let r = length(d) + 1e-4;
        let spin = s.pos.w * sign(dot(s.axis.xyz, normal) + 1e-6);
        let fall = exp(-(r * r) / (s.axis.w * s.axis.w));
        v += vec2f(-d.y, d.x) / r * spin * fall * F.forces.w * dt;
    }
    // Wells spin the flow around themselves too (`fluid.spin`), so matter
    // circles each well instead of only falling in. Stronger wells spin
    // harder; the spin reaches a bit past the well's radius.
    if (F.dents.x != 0.0) {
        for (var k = 0u; k < P.sink_count; k++) {
            let s = P.sinks[k];
            if (s.pos.w <= 0.0) {
                continue;
            }
            let d = q - to_plane(s.pos.xyz);
            let r = length(d) + 1e-4;
            let reach = 1.5 * max(s.params.x, 0.05);
            let fall = exp(-(r * r) / (reach * reach));
            v += vec2f(-d.y, d.x) / r * F.dents.x * s.pos.w * fall * dt;
        }
    }
    // Emitters blow along their direction while they emit.
    for (var k = 0u; k < P.emitter_count; k++) {
        let e = P.emitters[k];
        if (e.burst.w <= 0.0) {
            continue;
        }
        let d = q - to_plane(e.pos.xyz);
        let fall = exp(-dot(d, d) / (0.08 * 0.08));
        let speed = 0.5 * (e.speed_life.x + e.speed_life.y) * (1.0 + e.burst.y);
        v += dir_on_plane(e.dir.xyz) * speed * fall * F.wind.w * 10.0 * dt;
    }
    // Crowded matter rises (warm air): this is what makes clouds billow.
    if (F.misc.x != 0.0) {
        v += dir_on_plane(vec3f(0.0, 1.0, 0.0)) * F.misc.x * crowd_at(world) * dt;
    }
    // Calm: the flow settles back towards the wind plus its gusts (the
    // scene's flow noise), so the wind sets a speed, not an endless push.
    var breeze = F.wind.xy;
    if (F.wind.z != 0.0) {
        breeze += dir_on_plane(curl(world * P.flow.x, P.flow_time, 0.0)) * F.wind.z;
    }
    v = mix(breeze, v, exp(-F.forces.y * dt));
    // White holes are posts in the stream: the flow turns round them
    // (the pressure step then smooths it into a flow round a cylinder).
    for (var k = 0u; k < 4u; k++) {
        let b = F.deflects[k];
        if (b.z > 0.0) {
            let d = q - to_plane(vec3f(b.xy, F.centre.z));
            v = deflect_turn(v, d / max(length(d), 1e-4), 1.0 - exp(-20.0 * deflect_fall(b, d) * dt));
        }
    }
    vel[total_cells() + cell_index(c)] = v;
}

// 2. The curl of B (how much each cell spins), into scratch layer 2.
@compute @workgroup_size(8, 8)
fn cs_curl(@builtin(global_invocation_id) gid: vec3u) {
    let c = cell_of(gid);
    if (!in_grid(c)) {
        return;
    }
    let b = total_cells();
    let h = cell_size();
    let dvy_dx = vel[b + cell_index(c + vec2i(1, 0))].y - vel[b + cell_index(c - vec2i(1, 0))].y;
    let dvx_dy = vel[b + cell_index(c + vec2i(0, 1))].x - vel[b + cell_index(c - vec2i(0, 1))].x;
    scratch[2u * b + cell_index(c)] = (dvy_dx - dvx_dy) / (2.0 * h);
}

// 3. Vorticity confinement: push each cell round its nearby spin, so small
// curls keep turning instead of being smoothed away. B -> A.
@compute @workgroup_size(8, 8)
fn cs_confine(@builtin(global_invocation_id) gid: vec3u) {
    let c = cell_of(gid);
    if (!in_grid(c)) {
        return;
    }
    let b = total_cells();
    let w = 2u * b;
    let h = cell_size();
    let here = scratch[w + cell_index(c)];
    let grad = vec2f(
        abs(scratch[w + cell_index(c + vec2i(1, 0))]) - abs(scratch[w + cell_index(c - vec2i(1, 0))]),
        abs(scratch[w + cell_index(c + vec2i(0, 1))]) - abs(scratch[w + cell_index(c - vec2i(0, 1))]),
    );
    let n = grad / (length(grad) + 1e-5);
    let force = F.forces.x * h * vec2f(n.y, -n.x) * here;
    vel[cell_index(c)] = vel[b + cell_index(c)] + force * P.dt * 40.0;
}

// 4. Divergence of A minus the wells' drain, into scratch layer 2.
// Pressure then makes the flow's divergence equal the drain: fluid flows
// into a well from all sides (a plain pull would be cancelled by pressure).
@compute @workgroup_size(8, 8)
fn cs_divergence(@builtin(global_invocation_id) gid: vec3u) {
    let c = cell_of(gid);
    if (!in_grid(c)) {
        return;
    }
    let h = cell_size();
    let q = cell_centre(c);
    let div = (vel[cell_index(c + vec2i(1, 0))].x - vel[cell_index(c - vec2i(1, 0))].x
        + vel[cell_index(c + vec2i(0, 1))].y - vel[cell_index(c - vec2i(0, 1))].y) / (2.0 * h);
    var drain = 0.0;
    for (var k = 0u; k < P.sink_count; k++) {
        let s = P.sinks[k];
        let d = q - to_plane(s.pos.xyz);
        let core = 0.3 * s.params.x;
        drain += s.pos.w * exp(-dot(d, d) / (core * core)) / max(core, 0.02);
    }
    scratch[2u * total_cells() + cell_index(c)] = div + drain * F.forces.z;
}

// 5. One Jacobi step of the pressure equation. Outside the grid pressure is
// 0 (open edges: the flow can leave and come in).
fn pressure(layer: u32, c: vec2i) -> f32 {
    if (any(c < vec2i(0)) || any(c >= vec2i(n_cells()))) {
        return 0.0;
    }
    return scratch[layer * total_cells() + cell_index(c)];
}
fn jacobi(gid: vec3u, src: u32, dst: u32) {
    let c = cell_of(gid);
    if (!in_grid(c)) {
        return;
    }
    let h = cell_size();
    let around = pressure(src, c + vec2i(1, 0)) + pressure(src, c - vec2i(1, 0))
        + pressure(src, c + vec2i(0, 1)) + pressure(src, c - vec2i(0, 1));
    let rhs = scratch[2u * total_cells() + cell_index(c)];
    scratch[dst * total_cells() + cell_index(c)] = (around - h * h * rhs) * 0.25;
}
@compute @workgroup_size(8, 8)
fn cs_jacobi_ab(@builtin(global_invocation_id) gid: vec3u) {
    jacobi(gid, 0u, 1u);
}
@compute @workgroup_size(8, 8)
fn cs_jacobi_ba(@builtin(global_invocation_id) gid: vec3u) {
    jacobi(gid, 1u, 0u);
}

// 6. Subtract the pressure slope: A becomes (nearly) incompressible.
@compute @workgroup_size(8, 8)
fn cs_project(@builtin(global_invocation_id) gid: vec3u) {
    let c = cell_of(gid);
    if (!in_grid(c)) {
        return;
    }
    let h = cell_size();
    let g = vec2f(pressure(0u, c + vec2i(1, 0)) - pressure(0u, c - vec2i(1, 0)),
        pressure(0u, c + vec2i(0, 1)) - pressure(0u, c - vec2i(0, 1))) / (2.0 * h);
    // Never faster than ~2 cells per step: keeps a wild force from blowing up.
    var v = vel[cell_index(c)] - g;
    let top = 2.0 * h / max(P.dt, 1e-4);
    v *= min(1.0, top / (length(v) + 1e-6));
    vel[cell_index(c)] = v;
}

// 7. Turn the matter sums into the look (slightly blurred, so it reads as
// one mass, not a grid of cells). Runs after cs_update.
fn sum_at(c: vec2i, ch: u32) -> f32 {
    let n = vec2i(n_look());
    let k = clamp(c, vec2i(0), n - 1);
    return f32(atomicLoad(&accum[u32(k.y * n.x + k.x) * CHANNELS + ch]));
}

// Taps each side of the wide blur.
const WIDE_R: i32 = 8;
// Gaussian weight of a tap `d` cells away (sums to ~1 over the taps).
fn blur_weight(d: i32, sigma: f32) -> f32 {
    return exp(-f32(d * d) / (2.0 * sigma * sigma)) / (2.5066283 * sigma);
}
// The row-blurred sums live after the look's two layers in `look`: per cell
// 3 vec4s = 6 channels x (narrow, wide).
fn rows_index(c: vec2i) -> u32 {
    let n = vec2i(n_look());
    let k = clamp(c, vec2i(0), n - 1);
    return u32(k.y * n.x + k.x);
}
fn rows_at(k: u32, ch: u32) -> vec2f {
    let v = look[2u * total_look() + k * 3u + ch / 2u];
    return select(v.xy, v.zw, ch % 2u == 1u);
}
fn total_look() -> u32 {
    return n_look().x * n_look().y;
}

// 7a. Blur the matter sums along rows (narrow and wide).
@compute @workgroup_size(8, 8)
fn cs_blur_rows(@builtin(global_invocation_id) gid: vec3u) {
    let c = vec2i(gid.xy);
    let n = vec2i(n_look());
    if (any(c >= n)) {
        return;
    }
    var out = array<vec2f, 6>(vec2f(0.0), vec2f(0.0), vec2f(0.0), vec2f(0.0), vec2f(0.0), vec2f(0.0));
    for (var d = -WIDE_R; d <= WIDE_R; d++) {
        let wn = blur_weight(d, 1.0);
        let ww = blur_weight(d, 3.0);
        for (var ch = 0u; ch < CHANNELS; ch++) {
            let x = sum_at(c + vec2i(d, 0), ch);
            out[ch] += vec2f(wn, ww) * x;
        }
    }
    let base = 2u * total_look() + u32(c.y * n.x + c.x) * 3u;
    for (var i = 0u; i < 3u; i++) {
        look[base + i] = vec4f(out[2u * i], out[2u * i + 1u]);
    }
}
@compute @workgroup_size(8, 8)
fn cs_resolve(@builtin(global_invocation_id) gid: vec3u) {
    let c = vec2i(gid.xy);
    let n = vec2i(n_look());
    if (any(c >= n)) {
        return;
    }
    // Separable blurs, the rows done by cs_blur_rows: a narrow one (sigma
    // 1 cell) and a wide one (sigma 3). Thin matter has few particles per
    // cell and takes the wide one, so it is smooth, not grainy; dense
    // matter keeps the narrow one's detail.
    var sums = array<f32, 6>(0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    var wide = array<f32, 6>(0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    for (var d = -WIDE_R; d <= WIDE_R; d++) {
        let k = rows_index(c + vec2i(0, d));
        let wn = blur_weight(d, 1.0);
        let ww = blur_weight(d, 3.0);
        for (var ch = 0u; ch < CHANNELS; ch++) {
            let r = rows_at(k, ch);
            sums[ch] += wn * r.x;
            wide[ch] += ww * r.y;
        }
    }
    let gain = F.misc.w / FIXED;
    // Thickness as fs_plane sees it: below about 1 it is thin haze.
    let dense = smoothstep(0.2, 1.2, sums[1] * gain * F.flags.w * 4.0);
    // The wide crowd is kept as well: `gather` follows its slope.
    let crowd_wide = wide[0] * gain;
    for (var ch = 0u; ch < CHANNELS; ch++) {
        sums[ch] = mix(wide[ch], sums[ch], dense);
    }
    let soft = sums[1];
    let k = u32(c.y * n.x + c.x);
    let colour = select(vec4f(0.0), vec4f(sums[2], sums[3], sums[4], sums[5]) / soft, soft > 0.0);
    look[k] = colour;
    look[u32(n.x * n.y) + k] = vec4f(soft * gain, sums[0] * gain, crowd_wide, 0.0);
}

// ------------------------------------------------------ matter shading ---
// `fluid.doppler`, `fluid.glow_cap`, `fluid.horizon_fade`: colour and
// brightness only. The shift colours come from the scene's palette: the
// icy flash (#e8f0ff) and the warm embers (#ff9050), in linear RGB.
const SHIFT_BLUE: vec3f = vec3f(0.807, 0.871, 1.0);
const SHIFT_RED: vec3f = vec3f(1.0, 0.279, 0.080);
// How deep in a well (scene units) the gravitational redshift is full.
const REDSHIFT_DEPTH: f32 = 0.3;

fn luma(c: vec3f) -> f32 {
    return dot(c, vec3f(0.2126, 0.7152, 0.0722));
}
// Turn `c` towards the hue of `to` by `t`, keeping its brightness (so the
// mix never passes through a purple: blue -> grey -> amber).
fn shift_to(c: vec3f, to: vec3f, t: f32) -> vec3f {
    return mix(c, to * (luma(c) / luma(to)), clamp(t, 0.0, 1.0));
}
// Soft knee: x up to 1 kept, above it grows ever slower (never past 1.5).
fn knee(x: f32) -> f32 {
    let e = max(x - 1.0, 0.0);
    return min(x, 1.0) + 0.5 * e / (0.5 + e);
}
// The horizon fade: 1 near the camera, 1 - horizon_fade far away.
fn horizon_keep(dist: f32) -> f32 {
    return 1.0 - F.shade.w * smoothstep(F.horizon.x, F.horizon.y, dist);
}
// How crowded it is at a world position, from the read-only look.
fn crowd_ro(pos: vec3f) -> f32 {
    let k = look_index(pos);
    if (k < 0) {
        return 0.0;
    }
    return look_ro[n_look().x * n_look().y + u32(k)].y;
}
// The colour and a brightness factor of one particle of matter.
fn shade_matter(p: Particle, c_in: vec3f) -> vec4f {
    var c = c_in;
    var gain = 1.0;
    let to_cam = V.cam_pos.xyz - p.pos;
    if (F.shade.x > 0.0) {
        // Doppler: the speed towards the camera, measured against the
        // drifting flow (otherwise all the drift would read as "coming").
        let frame = F.axis_u.xyz * F.wind.x + F.axis_v.xyz * F.wind.y;
        let towards = dot(p.motion - frame, normalize(to_cam)) / F.shade.y;
        let s = clamp(towards, -1.0, 1.0) * F.shade.x;
        // Gravity: deep in a well's dent it reddens and fades; up a white
        // hole's spike (negative depth) it cools a little.
        let depth = dent_depth(p.pos) / REDSHIFT_DEPTH;
        let well = clamp(depth, 0.0, 1.0) * F.shade.x;
        let spike = clamp(-depth, 0.0, 1.0) * F.shade.x * 0.35;
        let blue = clamp(max(s, 0.0) + spike, 0.0, 1.0);
        let red = clamp(max(-s, 0.0) + well, 0.0, 1.0);
        c = shift_to(shift_to(c, SHIFT_BLUE, blue), SHIFT_RED, red);
        gain *= (1.0 + 0.35 * blue) * (1.0 - 0.5 * max(-s, 0.0)) * (1.0 - 0.6 * well);
    }
    if (F.shade.z > 0.0) {
        // Each grain is dimmed so the pile's total follows a soft knee: the
        // stronger the cap, the lower the knee.
        let t = 3.0 * exp(-3.75 * F.shade.z);
        let n = crowd_ro(p.pos) / t;
        if (n > 1.0) {
            gain *= knee(n) / n;
        }
    }
    if (F.shade.w > 0.0) {
        gain *= horizon_keep(length(to_cam));
    }
    return vec4f(c, gain);
}

// ------------------------------------------------------- matter drawing ---

struct PlaneOut {
    @builtin(position) clip: vec4f,
    @location(0) q: vec2f,  // plane position
    @location(1) to_cam: vec3f,  // world offset to the camera (horizon fade)
    @location(2) wpos: vec3f,    // bent world position (`lattice.core` test)
}

// One quad covering the plane. With `world.bend` on, the plane is drawn as
// PLANE_TILES x PLANE_TILES quads (one instance each), so it follows the
// saddle like the grid's segmented lines.
const PLANE_TILES: u32 = 48u;
@vertex
fn vs_plane(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> PlaneOut {
    var corner = CORNERS[vi] * 0.5 + 0.5;
    if (V.bend.x != 0.0) {
        corner = (vec2f(f32(ii % PLANE_TILES), f32(ii / PLANE_TILES)) + corner) / f32(PLANE_TILES);
    }
    var out: PlaneOut;
    out.q = corner * plane_size();
    let world = bend(plane_to_world(out.q));
    out.clip = V.view_proj * vec4f(world, 1.0);
    out.to_cam = V.cam_pos.xyz - world;
    out.wpos = world;
    return out;
}

fn look_cell(c: vec2i, layer: u32) -> vec4f {
    let n = vec2i(n_look());
    let k = clamp(c, vec2i(0), n - 1);
    return look_ro[layer * u32(n.x * n.y) + u32(k.y * n.x + k.x)];
}
// Look at a plane position, blended between the four nearest cells.
fn look_at(q: vec2f, layer: u32) -> vec4f {
    let g = q / plane_size() * vec2f(n_look()) - 0.5;
    let f = fract(g);
    let i = vec2i(floor(g));
    let a = mix(look_cell(i, layer), look_cell(i + vec2i(1, 0), layer), f.x);
    let b = mix(look_cell(i + vec2i(0, 1), layer), look_cell(i + vec2i(1, 1), layer), f.x);
    return mix(a, b, f.y);
}

// Soft matter as one continuous mass: thickness -> coverage with smooth
// edges, the thickness slope -> a surface that catches light from above,
// glowing matter adds light instead of hiding what is behind it.
// Premultiplied alpha: rgb is already multiplied by the coverage.
@fragment
fn fs_plane(in: PlaneOut) -> @location(0) vec4f {
    let cell = plane_size() / vec2f(n_look());
    let t = look_at(in.q, 1u).x;
    if (t <= 1e-4 || core_hides(in.wpos)) {
        discard;
    }
    let colour = look_at(in.q, 0u);
    let k = F.flags.w * 4.0;
    // Smooth but definite edges: thin haze stays clear, then it closes in.
    let cover = smoothstep(0.05, 0.75, 1.0 - exp(-t * k));
    // Fade out well before the plane's border along a rounded outline
    // (a superellipse), so neither its edges nor its corners ever show.
    let e = abs(in.q / plane_size() * 2.0 - 1.0);
    let e2 = e * e;
    let round = sqrt(sqrt(e2.x * e2.x + e2.y * e2.y));
    let border = 1.0 - smoothstep(0.55, 0.95, round);
    let faded = cover * border;
    // Surface slope from neighbouring thickness (two cells apart, smoother).
    let dx = look_at(in.q + vec2f(2.0 * cell.x, 0.0), 1u).x - look_at(in.q - vec2f(2.0 * cell.x, 0.0), 1u).x;
    let dy = look_at(in.q + vec2f(0.0, 2.0 * cell.y), 1u).x - look_at(in.q - vec2f(0.0, 2.0 * cell.y), 1u).x;
    // The slope is capped: a thin band of thick matter (water on the ground)
    // would otherwise shade like a glass tube.
    let slope = vec2f(dx, dy) * k;
    let normal = normalize(vec3f(-slope * min(1.0, 0.5 / max(length(slope), 1e-4)), 1.0));
    // Light from up the plane and a little in front.
    let light = normalize(vec3f(-0.3, 0.8, 0.6));
    let lit = 0.55 + 0.6 * max(dot(normal, light), 0.0);
    // Thick parts are darker inside (light is scattered away before it gets out).
    let inner = mix(1.0, 0.8, smoothstep(0.5, 4.0, t * k));
    let glow = colour.w;
    let albedo = colour.rgb * lit * inner;
    var rgb = (albedo + colour.rgb * glow) * faded;
    // Glowing matter mostly adds light; plain matter hides what's behind.
    var alpha = faded / (1.0 + glow);
    if (F.shade.z > 0.0) {
        // `glow_cap`: a soft knee on the mass's brightness.
        let t = 4.0 * exp(-3.75 * F.shade.z);
        let n = luma(rgb) / t;
        if (n > 1.0) {
            rgb *= knee(n) / n;
        }
    }
    if (F.shade.w > 0.0) {
        let keep = horizon_keep(length(in.to_cam));
        rgb *= keep;
        alpha *= keep;
    }
    return vec4f(rgb, alpha);
}
