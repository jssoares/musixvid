// `fractal:`: one full-screen escape-time fractal (Julia, Mandelbrot or
// Burning Ship), drawn into the HDR scene just after the haze.
//
// Each pixel is a point of the complex plane. We repeat z -> z^power + c
// until z flies away (|z| > 256) or we run out of steps. How many steps it
// took ("escape time") picks the colour. Points that never escape are
// "inside" the set.
//
// Precision: everything is float32 (about 7 digits). Each +1 of zoom halves
// the view, so past zoom ~15-16 neighbouring pixels land on the same float
// and the picture turns blocky. That is the honest depth limit here.

struct FractalParams {
    // xy = centre of the view, z = half the screen height in plane units,
    // w = rotation (radians).
    view: vec4<f32>,
    // xy = the Julia c, z = power, w = iterations.
    julia: vec4<f32>,
    // x = strength, y = colour cycle, z = edge glow, w = interior darkness.
    look: vec4<f32>,
    // x = kind (0 julia, 1 mandelbrot, 2 burning ship), y = 1 for blend over,
    // z = 1 for smooth colouring, w = colour count.
    mode: vec4<f32>,
    // x = aspect (width / height), y = colour density, z = pixel height
    // (2 / screen height in pixels), w unused.
    screen: vec4<f32>,
    colors: array<vec4<f32>, 8>,
};

@group(0) @binding(0) var<uniform> P: FractalParams;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    // -1..1 across the screen (y up).
    @location(0) ndc: vec2<f32>,
};

// One triangle that covers the whole screen.
@vertex
fn vs_fractal(@builtin(vertex_index) i: u32) -> VsOut {
    let xy = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    var o: VsOut;
    o.pos = vec4<f32>(xy, 0.0, 1.0);
    o.ndc = xy;
    return o;
}

// Complex multiply.
fn cmul(a: vec2<f32>, b: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x);
}

// z^p for any real p (polar form); p = 2 takes the fast way.
fn cpow(z: vec2<f32>, p: f32) -> vec2<f32> {
    if (abs(p - 2.0) < 1e-4) {
        return cmul(z, z);
    }
    let r = length(z);
    if (r == 0.0) {
        return vec2<f32>(0.0);
    }
    let a = atan2(z.y, z.x) * p;
    return pow(r, p) * vec2<f32>(cos(a), sin(a));
}

// The colour list as a loop: t = 0..1 goes once round all colours, smoothly.
fn palette(t: f32) -> vec3<f32> {
    let n = max(P.mode.w, 1.0);
    let x = fract(t) * n;
    let i = u32(floor(x)) % u32(n);
    let j = (i + 1u) % u32(n);
    let k = smoothstep(0.0, 1.0, fract(x));
    return mix(P.colors[i].rgb, P.colors[j].rgb, k);
}

struct Escape {
    // Smooth escape count (or -1 for inside).
    nu: f32,
    // Distance to the set's edge, in plane units (rough).
    dist: f32,
};

// Iterate one point of the plane.
fn escape(p: vec2<f32>) -> Escape {
    let kind = u32(P.mode.x + 0.5);
    let power = P.julia.z;
    let max_iter = u32(P.julia.w);
    var z = p;
    var c = P.julia.xy;
    // dz = how fast z changes as the pixel moves (for the edge distance).
    var dz = vec2<f32>(1.0, 0.0);
    if (kind != 0u) {
        z = vec2<f32>(0.0);
        c = p;
        dz = vec2<f32>(0.0);
    }
    var n = 0u;
    var r2 = dot(z, z);
    loop {
        if (n >= max_iter || r2 > 65536.0) {
            break;
        }
        // Chain rule: d(z^p + c) = p z^(p-1) dz (+1 when c is the pixel).
        dz = power * cmul(cpow(z, power - 1.0), dz);
        if (kind != 0u) {
            dz = dz + vec2<f32>(1.0, 0.0);
        }
        if (kind == 2u) {
            // Burning ship: fold z into the first quarter first.
            z = abs(z);
        }
        z = cpow(z, power) + c;
        r2 = dot(z, z);
        n = n + 1u;
    }
    var e: Escape;
    if (r2 <= 65536.0) {
        e.nu = -1.0;
        e.dist = 0.0;
        return e;
    }
    let r = sqrt(r2);
    // Smooth count: removes the steps between whole escape counts.
    var nu = f32(n);
    if (P.mode.z > 0.5) {
        nu = f32(n) + 1.0 - log(log(r)) / log(power);
    }
    e.nu = max(nu, 0.0);
    e.dist = 0.5 * r * log(r) / max(length(dz), 1e-30);
    return e;
}

// The colour of one point of the plane.
fn shade(p: vec2<f32>, pixel: f32) -> vec3<f32> {
    let e = escape(p);
    if (e.nu < 0.0) {
        // Inside the set: the darkest colour, dimmed by `interior`.
        return P.colors[0].rgb * (1.0 - P.look.w);
    }
    let t = e.nu * P.screen.y + P.look.y;
    // Far outside is dark; it brightens towards the set.
    let fade = 1.0 - exp(-e.nu / 10.0);
    // Glow on the fine filaments: strongest within a few pixels of the edge.
    let glow = P.look.z * exp(-e.dist / (pixel * 3.0));
    return palette(t) * fade * (1.0 + glow * 2.0) + vec3<f32>(glow * 0.15);
}

@fragment
fn fs_fractal(in: VsOut) -> @location(0) vec4<f32> {
    let half_h = P.view.z;
    let pixel = P.screen.z * half_h;
    let cs = vec2<f32>(cos(P.view.w), sin(P.view.w));
    // Four samples per pixel (a rotated grid): smooth edges, no sparkle.
    let offsets = array<vec2<f32>, 4>(
        vec2<f32>(0.125, 0.375), vec2<f32>(-0.375, 0.125),
        vec2<f32>(-0.125, -0.375), vec2<f32>(0.375, -0.125));
    var sum = vec3<f32>(0.0);
    for (var s = 0; s < 4; s = s + 1) {
        let q = vec2<f32>(in.ndc.x * P.screen.x, in.ndc.y) * half_h + offsets[s] * pixel;
        // Rotate, then move to the centre.
        let p = vec2<f32>(q.x * cs.x - q.y * cs.y, q.x * cs.y + q.y * cs.x) + P.view.xy;
        sum = sum + shade(p, pixel);
    }
    let col = sum * 0.25;
    let strength = P.look.x;
    if (P.mode.y > 0.5) {
        // Paint over: strength is how opaque.
        return vec4<f32>(col, clamp(strength, 0.0, 1.0));
    }
    return vec4<f32>(col * strength, 0.0);
}
