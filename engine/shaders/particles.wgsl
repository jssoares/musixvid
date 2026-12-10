// GPU particles: a compute pass moves them, a render pass draws them.
// Edit and save while the engine runs: it hot-reloads this file.

// A vec3f is 16-byte aligned in WGSL, so each vec3f is paired with a
// 4-byte scalar that fills the rest of its row: 80 bytes in total.
struct Particle {
    pos: vec3f,     // scene units: y in [-1, 1] at the default framing, z towards the viewer
    life: f32,      // 1 at birth -> 0 at death
    vel: vec3f,     // own velocity (impulses + forces), excludes flow
    seed: f32,      // per-particle random in (0, 1]; 0 means "never spawned"
    motion: vec3f,  // total velocity last step (for streaks + glow)
    decay: f32,     // life lost per second (1 / lifetime)
    color_rg: u32,  // linear colour as half floats: pack2x16float(r, g)
    color_b: u32,   // pack2x16float(b, size multiplier)
    sink: u32,      // 0 = free; k + 1 = captured by sink k
    shape: u32,     // look AND weight packed together: use shape_look() / shape_weight(),
                    // never read this directly (see pack_shape below)
    matter: u32,    // matter state + the one before (see matter_state in fluid.wgsl)
    age: f32,       // seconds in its current matter state
    hold: vec2f,    // `formation:` figures (src/formation.rs): x = seconds left holding
                    // its form (0 = a normal particle), y = how fast it diffuses
                    // (-1 after the hold: was a figure; age counts the hold)
}

// Slot counts. Must equal MAX_EMITTERS / MAX_SINKS / MAX_VORTICES in
// src/scene.rs (a test in src/shaders.rs checks this).
const MAX_EMITTERS: u32 = 32u;
const MAX_SINKS: u32 = 8u;
const MAX_VORTICES: u32 = 8u;

// Weight is stored in 1/256 steps. Must equal WEIGHT_STEPS in src/particles.rs.
const WEIGHT_STEPS: f32 = 256.0;

// The particle struct is exactly 64 bytes with no spare field, so `shape`
// carries three things: the look in its low 15 bits, the grounded flag in
// bit 15 and the weight (mass it adds to a sink, in 1/256 steps,
// 0..255.99) in its high 16 bits.
// These helpers are the only place that knows the layout.
fn pack_shape(look: u32, weight: f32, grounded: bool) -> u32 {
    let w = u32(clamp(weight, 0.0, 255.99) * WEIGHT_STEPS + 0.5);
    return (look & 0x7fffu) | select(0u, 0x8000u, grounded) | (min(w, 65535u) << 16u);
}
fn shape_look(shape: u32) -> u32 {
    return shape & 0x7fffu;
}
// Grounded: wells, swirls and the wind leave it alone (rivers, moss).
fn shape_grounded(shape: u32) -> bool {
    return (shape & 0x8000u) != 0u;
}
// Weight in 1/256 steps (an integer, so atomics can sum it exactly).
fn shape_weight_steps(shape: u32) -> u32 {
    return shape >> 16u;
}

// Must match `GpuEmitter` in src/scene.rs.
struct Emitter {
    pos: vec4f,         // xyz, w = particle shape id
    dir: vec4f,         // xyz unit direction (zero = all directions), w = cos(half spread)
    speed_life: vec4f,  // speed min/max, life min/max (seconds)
    color: vec4f,       // rgb * intensity, w = size
    burst: vec4f,       // x = burst particles this step, y = velocity, z = pitch (-1 none), w = total budget
    extra: vec4f,       // x = particle weight (mass it adds to a sink), y = first ring slot, z = 1 grounded
}

// Must match `GpuSink` in src/scene.rs.
struct Sink {
    pos: vec4f,     // xyz, w = strength (negative repels)
    params: vec4f,  // x = radius, y = hold seconds (0 = doesn't absorb), z = release force this frame,
                    // w = where last frame's slot went (k + 1 = slot k, 0 = gone)
    disc: vec4f,    // accretion disc: x = radius (0 = none), y = spin rad/s, z = antiparticle share,
                    // w = solid ball radius (0 = none): particles behind it are hidden
    vel: vec4f,     // xyz = the sink's own velocity (its disc travels with it)
}

// Must match `GpuVortex` in src/scene.rs.
struct Vortex {
    pos: vec4f,   // xyz, w = strength (sign = direction)
    axis: vec4f,  // xyz unit axis, w = radius
}

// Must match `SimParams` in src/scene.rs byte for byte.
struct Params {
    dt: f32,
    flow_time: f32,
    aspect: f32,
    count: u32,
    emitter_count: u32,
    sink_count: u32,
    vortex_count: u32,
    frame_seed: f32,
    flow: vec4f,      // x = scale, y = strength, z = depth (0 = flat), w = drag
    gravity: vec4f,   // xyz, w = particle gain
    resolution: vec2f,
    point_size: f32,
    streak: f32,
    emitters: array<Emitter, MAX_EMITTERS>,
    sinks: array<Sink, MAX_SINKS>,
    vortices: array<Vortex, MAX_VORTICES>,
}

// Must match `ViewUniform` in src/camera.rs byte for byte.
struct View {
    view_proj: mat4x4f,  // world -> clip
    cam_pos: vec4f,      // xyz
    cam_forward: vec4f,  // xyz = view direction, w = distance to the target
    fog_color: vec4f,    // rgb
    fog_density: f32,
    proj_scale: f32,     // clip y units per scene unit at clip w = 1
    size_ref_w: f32,     // 0: size by each particle's own w; else this w
    core_count: f32,  // `lattice.core`: cores in `cores`
    bend: vec4f,  // world.bend: x = bend / (2 radius), yz = axis that bends up, w = lattice.core.fade_grid
    cores: array<vec4f, 24>,  // `lattice.core`: per core [xyz centre (bent), w radius], [rgb ring, w glow width], [rgb glow, w spin x lopsided]
}

@group(0) @binding(0) var<uniform> P: Params;
// The compute pass writes the buffer; the vertex stage may only read storage
// buffers, so the same buffer is bound twice with different access modes.
@group(0) @binding(1) var<storage, read_write> particles_rw: array<Particle>;
@group(0) @binding(2) var<storage, read> particles_ro: array<Particle>;
@group(0) @binding(3) var<uniform> V: View;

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
// Entries 0..MAX_SINKS sum what each sink slot ate (swallowed, `feed.give_back`),
// cleared by the CPU after each readback; the rest up to MAX_EMITTERS are unused.
// Entries MAX_EMITTERS.. count the particles each sink slot holds this frame (zeroed
// by the CPU, read back as the sinks' `mass`, see src/mass.rs).
@group(0) @binding(4) var<storage, read_write> budget: array<atomic<i32>, MAX_EMITTERS + MAX_SINKS>;

// ---------------------------------------------------------------- noise ---

fn hash_u32(x_in: u32) -> u32 {
    // PCG-style integer hash: cheap, good enough for visuals.
    var x = x_in * 747796405u + 2891336453u;
    x = ((x >> ((x >> 28u) + 4u)) ^ x) * 277803737u;
    return (x >> 22u) ^ x;
}

fn rand(i: u32, salt: f32) -> f32 {
    let h = hash_u32(i ^ hash_u32(bitcast<u32>(salt)));
    return f32(h) / 4294967295.0;
}

fn hash3(p: vec3f) -> f32 {
    var q = fract(p * 0.1031);
    q += dot(q, q.zyx + 31.32);
    return fract((q.x + q.y) * q.z) * 2.0 - 1.0;
}

// Smooth 3D value noise in [-1, 1].
fn noise3(p: vec3f) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let a = mix(hash3(i + vec3f(0.0, 0.0, 0.0)), hash3(i + vec3f(1.0, 0.0, 0.0)), u.x);
    let b = mix(hash3(i + vec3f(0.0, 1.0, 0.0)), hash3(i + vec3f(1.0, 1.0, 0.0)), u.x);
    let c = mix(hash3(i + vec3f(0.0, 0.0, 1.0)), hash3(i + vec3f(1.0, 0.0, 1.0)), u.x);
    let d = mix(hash3(i + vec3f(0.0, 1.0, 1.0)), hash3(i + vec3f(1.0, 1.0, 1.0)), u.x);
    return mix(mix(a, b, u.y), mix(c, d, u.y), u.z);
}

// One smooth scalar field. Time slides the field along the noise's z, so at
// z = 0 this is exactly the old 2D field; scene z just adds to that offset.
fn potential(p: vec3f, t: f32) -> f32 {
    // `p` is already multiplied by the flow scale.
    return noise3(vec3f(p.xy, p.z + t))
        + 0.5 * noise3(vec3f(p.xy * 2.2 + 17.0, p.z * 2.2 + t * 1.7));
}

// 3D curl noise: velocity = curl of a vector potential psi = (psi_x, psi_y,
// psi_z). A curl has no sources or sinks, so particles swirl instead of
// clumping. With only psi_z (flow_depth = 0) the curl is
// (d psi_z/dy, -d psi_z/dx, 0): the classic flat 2D flow, no z motion.
fn curl(p: vec3f, t: f32, depth: f32) -> vec3f {
    let e = 0.01;
    // psi_z and its finite-difference slopes along x and y.
    let n = potential(p, t);
    let dz_dx = (potential(p + vec3f(e, 0.0, 0.0), t) - n) / e;
    let dz_dy = (potential(p + vec3f(0.0, e, 0.0), t) - n) / e;
    var v = vec3f(dz_dy, -dz_dx, 0.0);
    if (depth > 0.0) {
        // psi_x and psi_y: the same field shifted far away, so independent.
        let ox = vec3f(31.7, -12.3, 7.1);
        let oy = vec3f(-5.9, 23.4, -17.8);
        let nx = potential(p + ox, t);
        let ny = potential(p + oy, t);
        let dx_dy = (potential(p + ox + vec3f(0.0, e, 0.0), t) - nx) / e;
        let dx_dz = (potential(p + ox + vec3f(0.0, 0.0, e), t) - nx) / e;
        let dy_dx = (potential(p + oy + vec3f(e, 0.0, 0.0), t) - ny) / e;
        let dy_dz = (potential(p + oy + vec3f(0.0, 0.0, e), t) - ny) / e;
        // Full curl = (dψz/dy - dψy/dz, dψx/dz - dψz/dx, dψy/dx - dψx/dy);
        // the psi_z-only part is already in v.
        v += depth * vec3f(-dy_dz, dx_dz, dy_dx - dx_dy);
    }
    return v;
}

// -------------------------------------------------------------- compute ---

// A random unit vector (uniform over the sphere).
fn random_dir(a: f32, b: f32) -> vec3f {
    let z = a * 2.0 - 1.0;
    let phi = b * 6.2831853;
    let r = sqrt(max(1.0 - z * z, 0.0));
    return vec3f(r * cos(phi), r * sin(phi), z);
}

// A random direction inside a cone around `dir` (cos_half = cos of the
// cone's half angle). `flat` keeps it in the z = 0 plane for 2D scenes.
fn cone_dir(dir: vec3f, cos_half: f32, a: f32, b: f32, flat: bool) -> vec3f {
    if (flat) {
        // In-plane: rotate the direction by a random angle within the spread.
        let d = dir.xy;
        if (dot(d, d) < 1e-8) {
            // No direction: anywhere in the plane.
            let full = b * 6.2831853;
            return vec3f(cos(full), sin(full), 0.0);
        }
        let half = acos(clamp(cos_half, -1.0, 1.0));
        let t = (a * 2.0 - 1.0) * half + atan2(d.y, d.x);
        return vec3f(cos(t), sin(t), 0.0);
    }
    if (dot(dir, dir) < 1e-8) {
        return random_dir(a, b);
    }
    // Uniform in the cone: cos(theta) uniform in [cos_half, 1].
    let cos_t = mix(cos_half, 1.0, a);
    let sin_t = sqrt(max(1.0 - cos_t * cos_t, 0.0));
    let phi = b * 6.2831853;
    // Any two vectors perpendicular to `dir` and to each other.
    let helper = select(vec3f(0.0, 0.0, 1.0), vec3f(1.0, 0.0, 0.0), abs(dir.z) > 0.9);
    let u = normalize(cross(dir, helper));
    let v = cross(dir, u);
    return dir * cos_t + (u * cos(phi) + v * sin(phi)) * sin_t;
}

// Try to bring a dead particle to life. The CPU gave each emitter a range of
// slots (start = extra.y, length = burst.w, wrapping around the buffer); a
// dead particle inside a range spawns from that emitter. No atomics, so the
// result does not depend on the order the GPU happens to run threads in.
// Returns true if it spawned.
fn try_spawn(i: u32, p: ptr<function, Particle>) -> bool {
    let flat = P.flow.z == 0.0;
    for (var k = 0u; k < P.emitter_count; k++) {
        let e = P.emitters[k];
        // How far slot i sits after this emitter's first slot (wrapping).
        let offset = (i + P.count - u32(e.extra.y) % P.count) % P.count;
        if (f32(offset) >= e.burst.w) {
            continue;
        }
        // The first `burst.x` slots of the range belong to this step's
        // burst, the rest are the continuous trickle.
        let is_burst = f32(offset) < e.burst.x;
        let velocity = select(0.0, e.burst.y, is_burst);
        let r1 = rand(i, P.frame_seed + 1.0);
        let r2 = rand(i, P.frame_seed + 2.0);
        let r3 = rand(i, P.frame_seed + 3.0);
        let r4 = rand(i, P.frame_seed + 4.0);
        let dir = cone_dir(e.dir.xyz, e.dir.w, r1, r2, flat);
        // Louder notes fling particles faster and make them bigger.
        let speed = mix(e.speed_life.x, e.speed_life.y, r3) * (1.0 + velocity);
        var color = e.color.rgb;
        if (is_burst && e.burst.z >= 0.0) {
            // A light tint from the note's pitch on top of the scene colour.
            let lum = dot(color, vec3f(0.2126, 0.7152, 0.0722));
            color = mix(color, hue_rgb(e.burst.z) * lum * 1.5, 0.15);
        }
        let size = e.color.w * (1.0 + velocity);
        (*p).pos = e.pos.xyz;
        (*p).vel = dir * speed;
        (*p).seed = max(r4, 1e-6);
        (*p).decay = 1.0 / mix(e.speed_life.z, e.speed_life.w, rand(i, P.frame_seed + 5.0));
        (*p).color_rg = pack2x16float(color.rg);
        (*p).color_b = pack2x16float(vec2f(color.b, size));
        (*p).sink = 0u;
        (*p).shape = pack_shape(u32(e.pos.w + 0.5), e.extra.x, e.extra.z > 0.5);
        (*p).life = 1.0;
        // extra.w = starting matter state + 1 (0 = none); "before" = the same.
        let m = u32(e.extra.w + 0.5);
        (*p).matter = m | (m << 8u);
        (*p).age = 0.0;
        (*p).hold = vec2f(0.0);
        return true;
    }
    return false;
}

@compute @workgroup_size(256)
fn cs_update(@builtin(global_invocation_id) gid: vec3u) {
    let i = gid.x;
    if (i >= P.count) {
        return;
    }
    var p = particles_rw[i];
    let dt = P.dt;

    if (p.life <= 0.0) {
        // Dead particles wait in a pool until an emitter needs them.
        if (!try_spawn(i, &p)) {
            p.seed = 0.0; // invisible
            particles_rw[i] = p;
            return;
        }
    }

    if (p.hold.x > 0.0) {
        // A `formation:` figure: no forces, but each speck drifts off along
        // its own fixed direction, ever faster, so the figure melts into
        // dust smoothly over the hold (no moment of breaking).
        p.hold.x -= dt;
        p.age += dt;
        let away = random_dir(fract(p.seed * 91.7), fract(p.seed * 37.3)) * (0.3 + 0.7 * fract(p.seed * 13.7));
        p.vel += away * p.hold.y * 4.0 * dt;
        if (p.hold.x > 0.0) {
            p.motion = p.vel;
            p.pos += p.vel * dt;
            p.life -= dt * p.decay;
            particles_rw[i] = p;
            return;
        }
        // Time's up: it keeps its drift and from here on it's ordinary matter.
        p.hold = vec2f(0.0, -1.0);
        p.age = 0.0;
    }

    if (p.sink > 0u) {
        // Spawned sinks change slots as they come and go: params.w says where
        // last frame's slot went (k + 1 = slot k, 0 = the sink is gone, so the
        // particle goes free and drifts off). Keeps a hoard with its owner.
        p.sink = u32(P.sinks[min(p.sink - 1u, MAX_SINKS - 1u)].params.w + 0.5);
    }

    if (p.sink > 0u) {
        // Captured: held in a tight orbit inside the sink until released.
        let s = P.sinks[min(p.sink - 1u, MAX_SINKS - 1u)];
        let to = s.pos.xyz - p.pos;
        let r = length(to) + 1e-5;
        if (s.params.z > 0.0) {
            // Release: fling outward from the centre, varied per particle.
            let out_dir = select(-to / r, random_dir(p.seed, fract(p.seed * 13.7)), r < 1e-3);
            p.vel = out_dir * s.params.z * (0.5 + rand(i, P.frame_seed + 7.0));
            if (s.disc.x > 0.0) {
                // Disc matter keeps its orbital swing: it spirals out.
                p.vel += p.motion;
            }
            p.sink = 0u;
        } else if (s.disc.x > 0.0) {
            // Accretion disc: orbit flat in the sink's xy plane (the grid),
            // in a band around the disc radius. Placed directly (not by
            // force) so the disc stays tidy while the sink glides along.
            // Offset from where the sink was last step, so the disc moves with it.
            let off = p.pos - (s.pos.xyz - s.vel.xyz * dt);
            let anti = fract(p.seed * 7.13) < s.disc.z;
            let band = s.disc.x * (0.8 + 0.4 * fract(p.seed * 5.31));
            // Settle onto the band and into the plane over a fraction of a second.
            let ease = 1.0 - exp(-3.0 * dt);
            let rad = mix(length(off.xy), band, ease);
            let z = mix(off.z, 0.0, ease);
            // Inner matter goes round faster (Kepler: speed ~ r^-1.5);
            // antiparticles go the other way.
            let omega = s.disc.y * pow(s.disc.x / band, 1.5) * select(1.0, -1.0, anti);
            let ang = atan2(off.y, off.x) + omega * dt;
            let goal = s.pos.xyz + vec3f(cos(ang) * rad, sin(ang) * rad, z);
            p.vel = select(vec3f(0.0), (goal - p.pos) / max(dt, 1e-6), dt > 0.0);
        } else {
            // Spring towards a small shell around the centre + a swirl, with
            // heavy damping so the hoard stays compact.
            let hold_r = s.params.x * (0.05 + 0.15 * fract(p.seed * 5.31));
            let axis = normalize(vec3f(fract(p.seed * 3.7) - 0.5, 1.0, fract(p.seed * 9.1) - 0.5));
            let swirl = cross(axis, -to / r);
            p.vel += ((to / r) * (r - hold_r) * 30.0 + swirl * 2.0) * dt;
            p.vel *= exp(-4.0 * dt);
        }
    } else {
        // Free: sinks pull (or push), vortices spin, then global fields.
        // Grounded particles skip the sinks and vortices (and the wind
        // below): only gravity and drag move them, so they stay on the land.
        let grounded = shape_grounded(p.shape);
        for (var k = 0u; k < select(P.sink_count, 0u, grounded); k++) {
            let s = P.sinks[k];
            let to = s.pos.xyz - p.pos;
            let r = length(to) + 1e-4;
            let radius = s.params.x;
            // Smooth falloff with distance; fades near the centre to avoid a
            // singularity.
            let falloff = 1.0 / (1.0 + (r / radius) * (r / radius));
            let near = smoothstep(0.0, 0.1 * radius, r);
            p.vel += (to / r) * s.pos.w * falloff * near * dt;
            // With a disc, matter is caught as it reaches the disc's outer
            // edge, so it never has to fall through the rim first.
            let catch_r = select(0.15 * radius, 1.2 * s.disc.x, s.disc.x > 0.0);
            if (s.params.y > 0.0 && s.pos.w > 0.0 && r < catch_r) {
                p.sink = k + 1u;
                if (s.disc.x > 0.0 && fract(p.seed * 7.13) < s.disc.z) {
                    // An antiparticle: the opposite hue at the same brightness
                    // (mirror each channel around the middle of its range).
                    let c = vec3f(unpack2x16float(p.color_rg), unpack2x16float(p.color_b).x);
                    let inv = vec3f(max(c.r, max(c.g, c.b)) + min(c.r, min(c.g, c.b))) - c;
                    p.color_rg = pack2x16float(inv.rg);
                    p.color_b = pack2x16float(vec2f(inv.b, unpack2x16float(p.color_b).y));
                }
            }
        }
        for (var k = 0u; k < select(P.vortex_count, 0u, grounded); k++) {
            let v = P.vortices[k];
            let d = p.pos - v.pos.xyz;
            // Distance from the spin axis (not from the centre point).
            let radial = d - v.axis.xyz * dot(d, v.axis.xyz);
            let r = length(radial) + 1e-4;
            let tangent = cross(v.axis.xyz, radial / r);
            let falloff = exp(-(r * r) / (v.axis.w * v.axis.w)) * smoothstep(0.0, 0.05, r);
            p.vel += tangent * v.pos.w * falloff * dt;
        }
        p.vel += P.gravity.xyz * dt;
        p.vel *= exp(-P.flow.w * dt); // drag, frame-rate independent
    }

    let calm = p.sink > 0u || shape_grounded(p.shape);
    let flow = curl(p.pos * P.flow.x, P.flow_time, P.flow.z) * P.flow.y * select(1.0, 0.0, calm);
    // Ride the fluid (fluid.wgsl): it carries particles like a current.
    // Midpoint step: a plain step drifts outwards in every eddy, which
    // emptied small round holes into the matter at the eddies' cores.
    let carry = select(carry_of(p), 0.0, calm);
    let half = p.pos + flow_at(p.pos) * carry * 0.5 * dt;
    let fluid = flow_at(half) * carry;
    p.motion = p.vel + flow + fluid;
    // Galaxies (`fluid.keep_swirl`, `fluid.arms`; all 0 = off): inside a
    // strong well's disc, matter loses most of its inward fall (seen from
    // the well, which drifts too) and keeps circling; a slowly turning
    // log-spiral pattern herds it onto `arms` arms.
    if ((F.galaxy.x > 0.0 || F.galaxy.w > 0.0) && !calm) {
        for (var k = 0u; k < P.sink_count; k++) {
            let s = P.sinks[k];
            if (s.pos.w <= 0.0) {
                continue;
            }
            let disc_r = F.galaxy.y * s.params.x * sqrt(s.pos.w) + 1e-4;
            let d = p.pos.xy - s.pos.xy;
            let r = length(d) + 1e-4;
            if (r > 2.5 * disc_r) {
                continue;
            }
            let n = d / r;
            let tng = vec2f(-n.y, n.x);
            let fall = exp(-(r * r) / (disc_r * disc_r));
            // Keep the swirl: drop that share of the inward motion.
            let rel = p.motion.xy - s.vel.xy;
            let inward = min(dot(rel, n), 0.0);
            p.motion = vec3f(p.motion.xy - n * inward * F.galaxy.x * fall, p.motion.z);
            let vin = min(dot(p.vel.xy, n), 0.0);
            p.vel = vec3f(p.vel.xy - n * vin * (1.0 - exp(-6.0 * F.galaxy.x * fall * dt)), p.vel.z);
            // Spiral arms: towards the nearest crest of
            // cos(arms * (angle - pattern) + wind * ln(r / disc)), trailing.
            if (F.galaxy.z > 0.0 && F.galaxy.w > 0.0) {
                let phase = F.galaxy.z * (atan2(d.y, d.x) - F.arms.y) + F.arms.x * log(r / disc_r);
                let grad = (F.arms.x * n + F.galaxy.z * tng) / length(vec2f(F.arms.x, F.galaxy.z));
                let a = F.galaxy.w * fall * smoothstep(0.1 * disc_r, 0.35 * disc_r, r) * min(s.pos.w, 1.5);
                p.motion = vec3f(p.motion.xy - grad * sin(phase) * a, p.motion.z);
            }
        }
    }
    // White holes (`deflect`): passing matter curves round them instead of
    // crossing; the particle's own velocity turns too, so a well's pull
    // doesn't pile up against the hole. Grounded / held particles skip it.
    for (var k = 0u; k < select(4u, 0u, calm); k++) {
        let b = F.deflects[k];
        if (b.z > 0.0) {
            let d = p.pos.xy - b.xy;
            let n = d / max(length(d), 1e-4);
            let fall = deflect_fall(b, d);
            p.motion = vec3f(deflect_turn(p.motion.xy, n, min(fall, 1.0)), p.motion.z);
            p.vel = vec3f(deflect_turn(p.vel.xy, n, 1.0 - exp(-8.0 * fall * dt)), p.vel.z);
            // Nothing rests inside: a slow outward seep near the core.
            p.motion += vec3f(n * 0.05 * fall * fall, 0.0);
        }
    }
    p.pos += p.motion * dt;
    if (p.sink == 0u) {
        step_matter(i, &p, dt);
    }

    // Held particles age slowly, so a hoard can build up; but never stay
    // longer than the sink's `hold` seconds (life 1 -> 0 in at most `hold`).
    var aging = p.decay;
    if (p.sink > 0u) {
        aging = max(0.2 * p.decay, 1.0 / max(P.sinks[min(p.sink - 1u, MAX_SINKS - 1u)].params.y, 0.1));
    }
    p.life -= dt * aging;
    // Kill what wanders far off.
    if (length(p.pos) > 8.0) {
        p.life = 0.0;
    }
    // Mass: sum the weights (in 1/256 steps, see pack_shape) of what each sink holds.
    if (p.sink > 0u && p.life > 0.0) {
        atomicAdd(&budget[MAX_EMITTERS + min(p.sink - 1u, MAX_SINKS - 1u)], i32(shape_weight_steps(p.shape)));
    }
    // `lattice.feed.give_back`: a sink with an eating core (vel.w = its
    // radius, 0 = none) swallows the free matter that reaches it. budget[k]
    // sums the weight it ate since the last readback (src/mass.rs).
    if (p.sink == 0u && p.life > 0.0) {
        for (var k = 0u; k < P.sink_count; k++) {
            let s = P.sinks[k];
            if (s.vel.w > 0.0 && s.pos.w > 0.0 && length(s.pos.xy - p.pos.xy) < s.vel.w) {
                p.life = 0.0;
                atomicAdd(&budget[k], i32(shape_weight_steps(p.shape)));
                break;
            }
        }
    }
    add_matter(p);
    particles_rw[i] = p;
}

// --------------------------------------------------------------- render ---

struct VOut {
    @builtin(position) clip: vec4f,
    @location(0) uv: vec2f,
    @location(1) color: vec3f,
    // Integers can't be blended between corners, so `flat` passes them as is.
    @location(2) @interpolate(flat) shape: u32,
    // Quad length / width: how much the quad is stretched along its motion.
    @location(3) ratio: f32,
}

// Shape ids; must match `ParticleShape::ALL` order in scene_file/model.rs.
const SHAPE_DOT = 0u;
const SHAPE_CHEVRON = 1u;
const SHAPE_SQUARE = 2u;
const SHAPE_TRIANGLE = 3u;
const SHAPE_RING = 4u;
const SHAPE_STREAK = 5u;
const SHAPE_DROP = 6u;

// Two triangles making a quad, corners in [-1, 1].
const CORNERS = array<vec2f, 6>(
    vec2f(-1.0, -1.0), vec2f(1.0, -1.0), vec2f(1.0, 1.0),
    vec2f(-1.0, -1.0), vec2f(1.0, 1.0), vec2f(-1.0, 1.0),
);

// A smooth colour wheel (cosine palette): hue 0 red, 1/3 green, 2/3 blue.
fn hue_rgb(h: f32) -> vec3f {
    return clamp(0.5 + 0.5 * cos(6.2831853 * (h + vec3f(0.0, -1.0 / 3.0, -2.0 / 3.0))), vec3f(0.0), vec3f(1.0));
}


// Is this particle hidden behind a well's solid ball (body `sphere: true`)?
// There is no depth buffer, so each particle checks itself against the
// balls: is it inside a ball's circle on screen, and further from the camera
// than the ball's front surface there? The ball's screen circle is worked out
// exactly as bodies.wgsl draws it, so the two always line up.
fn behind_ball(pos: vec3f, clip: vec4f) -> bool {
    let here = clip.xy / clip.w * vec2f(P.aspect, 1.0);
    let depth = dot(pos - V.cam_pos.xyz, V.cam_forward.xyz);
    for (var k = 0u; k < min(P.sink_count, MAX_SINKS); k++) {
        let s = P.sinks[k];
        let r = s.disc.w;
        if (r <= 0.0) {
            continue;
        }
        let sc = V.view_proj * vec4f(bend(s.pos.xyz), 1.0);
        if (sc.w <= 1e-4) {
            continue; // the ball is behind the camera
        }
        let screen_r = r * V.proj_scale / sc.w;
        let off = length(here - sc.xy / sc.w * vec2f(P.aspect, 1.0)) / screen_r;
        if (off < 1.0) {
            // Front surface of a sphere: nearer than its centre by r at the
            // middle, by 0 at the edge.
            let front = dot(s.pos.xyz - V.cam_pos.xyz, V.cam_forward.xyz) - r * sqrt(1.0 - off * off);
            if (depth > front) {
                return true;
            }
        }
    }
    return false;
}

// One instance per particle; no vertex buffer, the shader reads the
// particle straight out of the storage buffer.
@vertex
fn vs_particle(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VOut {
    let p = particles_ro[ii];
    let corner = CORNERS[vi];
    // Colour (rgb) and size multiplier, unpacked from half floats.
    let rg = unpack2x16float(p.color_rg);
    let b_size = unpack2x16float(p.color_b);
    var size_mul = b_size.y;
    var base_color = vec3f(rg, b_size.x);
    // Matter with a state takes its state's look; soft matter is mostly
    // drawn as one mass by fs_plane, so its dots fade out.
    var dots = 1.0;
    var stretch = 1.0;
    if (matter_state(p.matter) > 0u) {
        let l = matter_look(p.matter, p.age);
        size_mul *= l.size;
        base_color = l.color * l.glow;
        dots = 1.0 - l.soft;
        // The state's `stretch`: how long its dots are drawn along the motion.
        stretch = state_slot(matter_state(p.matter)).more.y;
    }
    if (p.hold.x > 0.0) {
        // A `formation:` figure: its own faint colour, turning into its
        // matter's look as it melts (age = seconds held so far).
        let k = smoothstep(0.0, 1.0, p.age / (p.age + p.hold.x));
        base_color = mix(vec3f(rg, b_size.x), base_color, k);
    }
    var shade_gain = 1.0;
    if (matter_state(p.matter) > 0u && any(F.shade.xzw > vec3f(0.0))) {
        var q = p;
        if (p.hold.x > 0.0 || p.hold.y < 0.0) {
            // Figures fly away fast: no doppler for them (a blue speck half
            // turned amber reads mauve), so they stay in the palette.
            q.motion = F.axis_u.xyz * F.wind.x + F.axis_v.xyz * F.wind.y;
        }
        let sh = shade_matter(q, base_color);
        base_color = sh.rgb;
        shade_gain = sh.w;
    }
    var out: VOut;
    out.uv = corner;
    out.shape = shape_look(p.shape);
    out.ratio = 1.0;

    // Project the particle centre: world -> clip -> NDC (divide by w).
    let clip = V.view_proj * vec4f(bend(p.pos), 1.0);
    // Behind a perspective camera, or hidden behind a solid ball (so the far
    // side of an accretion disc goes behind its black hole): emit a
    // degenerate, off-screen quad.
    let fade = smoothstep(0.0, 0.2, p.life) * (1.0 - smoothstep(0.95, 1.0, p.life));
    let alive = select(0.0, 1.0, p.seed > 0.0);
    // Invisible quads (dead, or matter drawn only as the soft mass) are
    // skipped: rasterising them cost most of the frame in overdraw.
    if (clip.w <= 1e-4 || fade * alive * dots <= 0.0 || behind_ball(p.pos, clip) || core_hides(bend(p.pos))) {
        out.clip = vec4f(2.0, 2.0, 2.0, 1.0);
        out.color = vec3f(0.0);
        return out;
    }
    // NDC x is squeezed by the aspect ratio; multiply it back so 1 unit
    // means the same length horizontally and vertically ("iso" space).
    let aspect = P.aspect;
    let centre = clip.xy / clip.w * vec2f(aspect, 1.0);

    // Streak direction: project a point a little ahead along the motion and
    // take the on-screen difference. Works for any camera angle.
    let speed = length(p.motion);
    let ahead = V.view_proj * vec4f(bend(p.pos + p.motion * (P.streak * stretch)), 1.0);
    var tail = vec2f(0.0);
    if (ahead.w > 1e-4) {
        tail = (ahead.xy / ahead.w * vec2f(aspect, 1.0)) - centre;
    }
    var tail_len = length(tail);
    var dir = select(vec2f(1.0, 0.0), tail / max(tail_len, 1e-6), tail_len > 1e-6);
    if (shape_look(p.shape) == SHAPE_SQUARE || shape_look(p.shape) == SHAPE_RING) {
        // No "front": keep them upright and unstretched.
        dir = vec2f(1.0, 0.0);
        tail_len = 0.0;
    } else if (shape_look(p.shape) != SHAPE_DOT && shape_look(p.shape) != SHAPE_STREAK) {
        // Chevron, triangle, drop: turned to face the way they fly, but kept
        // in proportion (a stretched arrowhead stops reading as one).
        tail_len = 0.0;
    }

    // Perspective: a scene-unit size covers proj_scale / w NDC units, so
    // dividing by the particle's own w makes far particles smaller.
    // size_ref_w > 0 freezes w (orthographic, or attenuation switched off).
    let w_for_size = select(clip.w, V.size_ref_w, V.size_ref_w > 0.0);
    // Never smaller than ~1 pixel, otherwise particles flicker in and out.
    let pixel = 2.0 / P.resolution.y;
    let size = max(P.point_size * size_mul * V.proj_scale / w_for_size, 1.0 * pixel);
    var length_along = size + tail_len;
    if (shape_look(p.shape) == SHAPE_STREAK) {
        // A streak is always at least 4x longer than wide, even when slow.
        length_along = max(length_along, size * 4.0);
    }
    out.ratio = length_along / size;
    let local = dir * corner.x * length_along + vec2f(-dir.y, dir.x) * corner.y * size;
    let ndc = (centre + local) / vec2f(aspect, 1.0);
    // Depth (z / w) is kept so the near/far planes still clip.
    out.clip = vec4f(ndc, clip.z / clip.w, 1.0);

    // Faster particles glow hotter; stretched quads are dimmed so a streak
    // carries the same energy as a dot.
    let weight = P.gravity.w * (1.0 + speed * 1.5) * (size / length_along) * fade * alive * dots;

    // Exponential depth fog, starting at the camera target: particles at the
    // target keep full strength, each scene unit further back keeps only
    // exp(-density) of the light. Additive blending can't hide what is
    // behind, so "fading into fog" = blending this particle's own light
    // towards the fog colour (black fog = simply dimmer).
    let depth = dot(p.pos - V.cam_pos.xyz, V.cam_forward.xyz);
    let fog = exp(-V.fog_density * max(depth - V.cam_forward.w, 0.0));
    out.color = mix(V.fog_color.rgb, base_color, fog) * weight * shade_gain;
    return out;
}

// ------------------------------------------------------------- shapes ---
// Signed distance functions: negative inside the outline, positive outside.
// `p` is in particle space: x points along the motion, the quad spans -1..1.

const PI = 3.14159265;

fn fmod(x: f32, y: f32) -> f32 {
    return x - y * floor(x / y);
}

// Regular polygon with n corners, corner radius 1, a corner pointing up.
// (Copied from bodies.wgsl.)
fn sd_polygon(p: vec2f, n: f32) -> f32 {
    let an = PI / n;
    let acs = vec2f(cos(an), sin(an));
    let bn = fmod(atan2(p.x, p.y), 2.0 * an) - an;
    var q = length(p) * vec2f(cos(bn), abs(sin(bn)));
    q -= acs;
    q.y += clamp(-q.y, 0.0, acs.y);
    return length(q) * sign(q.x);
}

// Distance to the line segment a-b.
fn sd_segment(p: vec2f, a: vec2f, b: vec2f) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let h = clamp(dot(pa, ba) / dot(ba, ba), 0.0, 1.0);
    return length(pa - ba * h);
}

fn sd_box(p: vec2f, half: f32) -> f32 {
    let d = abs(p) - vec2f(half);
    return length(max(d, vec2f(0.0))) + min(max(d.x, d.y), 0.0);
}

// A round body at the back and a point at the front (x = 0.65).
fn sd_drop(p: vec2f) -> f32 {
    let q = vec2f(p.x, abs(p.y)); // the shape is mirror-symmetric
    let body = length(q - vec2f(-0.15, 0.0)) - 0.4;
    // The cone from the tip back to where it touches the circle: inside both
    // the slanted edge (outward normal (0.5, 0.866)) and x >= 0.05.
    let cone = max(dot(q - vec2f(0.65, 0.0), vec2f(0.5, 0.866)), 0.05 - q.x);
    return min(body, cone);
}

@fragment
fn fs_particle(in: VOut) -> @location(0) vec4f {
    // Undo the stretch so shapes keep their proportions.
    let p = vec2f(in.uv.x * in.ratio, in.uv.y);
    var d: f32;
    var gain = 1.0;
    switch in.shape {
        case SHAPE_CHEVRON: {
            // Two thick strokes meeting at the front: ">".
            d = sd_segment(vec2f(p.x, abs(p.y)), vec2f(0.5, 0.0), vec2f(-0.25, 0.5)) - 0.13;
        }
        case SHAPE_SQUARE: {
            d = sd_box(p, 0.5);
        }
        case SHAPE_TRIANGLE: {
            // sd_polygon's corner points up (+y); swap axes so it points along x.
            d = sd_polygon(vec2f(p.y, p.x) / 0.65, 3.0) * 0.65;
        }
        case SHAPE_RING: {
            d = abs(length(p) - 0.55) - 0.1;
        }
        case SHAPE_STREAK: {
            // A thin line through the quad, brightest at the head.
            let reach = max(in.ratio - 0.3, 0.0);
            d = sd_segment(p, vec2f(-reach, 0.0), vec2f(reach, 0.0)) - 0.12;
            gain = mix(0.25, 1.0, in.uv.x * 0.5 + 0.5);
        }
        case SHAPE_DROP: {
            d = sd_drop(p);
        }
        default: {
            d = 1.0; // dot: drawn above, distance unused
        }
    }
    // A crisp body plus a soft halo, so shapes still glow and bloom.
    // fwidth = how much d changes per pixel: about one pixel of antialiasing.
    // (fwidth must run before any early return: the GPU needs all pixels of a
    // 2x2 block to take the same path to compare neighbours.)
    let aa = max(fwidth(d), 0.02);
    if (in.shape == SHAPE_DOT) {
        // The original soft point, untouched.
        let d2 = dot(in.uv, in.uv);
        let a = max(0.0, 1.0 - d2);
        return vec4f(in.color * a * a, 0.0);
    }
    let core = 1.0 - smoothstep(-aa, aa, d);
    let halo = exp(-max(d, 0.0) * 9.0);
    return vec4f(in.color * gain * (0.8 * core + 0.3 * halo), 0.0);
}
