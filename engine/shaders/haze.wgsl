// `container:`: a soft procedural haze behind everything, computed per pixel
// from the viewing direction (no sprites), drawn first into the HDR scene
// (additive over the background colour). N tones (swirls) wrap round the
// camera; fbm noise makes it fuzzy and lets it drift. Kept faint: it is the
// thing the world is held inside, not a subject.

struct HazeParams {
    inv_view_proj: mat4x4f,
    up: vec4f,       // xyz = world up (unit), w = strength x presence
    look: vec4f,     // x = scale, y = drift so far (turns), z = softness 0..1, w = tone count
    mode: vec4f,     // x = wrap (0 horizon, 1 above_below, 2 sphere), y = 1 for rainbow
    tones: array<vec4f, 8>,
}

@group(0) @binding(0) var<uniform> H: HazeParams;

const PI: f32 = 3.14159265;
const TAU: f32 = 6.2831853;

struct VOut {
    @builtin(position) pos: vec4f,
    @location(0) ndc: vec2f,
}

// One triangle that covers the screen.
@vertex
fn vs_haze(@builtin(vertex_index) i: u32) -> VOut {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    let ndc = uv * 2.0 - 1.0;
    var o: VOut;
    o.pos = vec4f(ndc, 0.0, 1.0);
    o.ndc = ndc;
    return o;
}

fn hash3(p: vec3f) -> f32 {
    var q = fract(p * 0.1031);
    q += dot(q, q.zyx + 31.32);
    return fract((q.x + q.y) * q.z);
}

fn vnoise(p: vec3f) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = mix(hash3(i), hash3(i + vec3f(1.0, 0.0, 0.0)), u.x);
    let b = mix(hash3(i + vec3f(0.0, 1.0, 0.0)), hash3(i + vec3f(1.0, 1.0, 0.0)), u.x);
    let c = mix(hash3(i + vec3f(0.0, 0.0, 1.0)), hash3(i + vec3f(1.0, 0.0, 1.0)), u.x);
    let d = mix(hash3(i + vec3f(0.0, 1.0, 1.0)), hash3(i + vec3f(1.0, 1.0, 1.0)), u.x);
    return mix(mix(a, b, u.y), mix(c, d, u.y), u.z);
}

fn fbm(p: vec3f) -> f32 {
    var s = 0.0;
    var a = 0.5;
    var q = p;
    for (var o = 0; o < 5; o++) {
        s += a * vnoise(q);
        q = q * 2.03 + vec3f(1.7, 9.2, 3.1);
        a *= 0.5;
    }
    return s / 0.96875;
}

fn hue_rgb(h: f32) -> vec3f {
    let k = abs(fract(h + vec3f(0.0, 2.0 / 3.0, 1.0 / 3.0)) * 6.0 - 3.0) - 1.0;
    return clamp(k, vec3f(0.0), vec3f(1.0));
}

@fragment
fn fs_haze(in: VOut) -> @location(0) vec4f {
    // The viewing direction through this pixel (world space).
    let a = H.inv_view_proj * vec4f(in.ndc, 0.0, 1.0);
    let b = H.inv_view_proj * vec4f(in.ndc, 0.5, 1.0);
    let d = normalize(b.xyz / b.w - a.xyz / a.w);
    // A fixed frame round `up` (the world's, not the camera's): the pattern
    // stays put while the camera turns inside it.
    let up = H.up.xyz;
    var e1 = cross(up, vec3f(0.0, 0.0, 1.0));
    if (length(e1) < 0.1) {
        e1 = cross(up, vec3f(1.0, 0.0, 0.0));
    }
    e1 = normalize(e1);
    let e2 = cross(up, e1);
    let h = clamp(dot(d, up), -1.0, 1.0);
    let az = atan2(dot(d, e2), dot(d, e1)) / TAU;

    let scale = H.look.x;
    let drift = H.look.y;
    let soft = H.look.z;
    let n = max(H.look.w, 1.0);
    // Domain-warped noise on the sphere of directions: soft, slow, fuzzy.
    let p = d * 1.5 * scale;
    let q = vec3f(fbm(p + vec3f(0.0, 0.0, drift * 2.0)), fbm(p + vec3f(5.2, 1.3, 2.8 - drift * 2.0)), fbm(p + vec3f(2.1, 7.7, 4.4)));
    let warp = fbm(p + 1.8 * q) - 0.5;

    // The tone coordinate: periodic round the camera, except above_below.
    var t = 0.0;
    var periodic = true;
    let wobble = warp * (0.15 + 0.35 * soft);
    if (H.mode.x < 0.5) {
        // horizon: the tones chase each other round the horizon, their
        // borders leaning with height (a yin-yang seen edge-on from inside).
        t = az + drift + 0.18 * h + 0.1 * sin(PI * h + TAU * az) + wobble;
    } else if (H.mode.x < 1.5) {
        // above_below: light above, dark below, an S-shaped border.
        let s = h + 0.35 * sin(TAU * (az + drift)) * (1.0 - h * h) + 2.0 * wobble;
        t = clamp(0.5 + 0.5 * s, 0.0, 1.0);
        periodic = false;
    } else {
        // sphere: spirals that wind towards two poles.
        let hc = clamp(h, -0.97, 0.97);
        t = az + drift + 0.3 * log((1.0 + hc) / (1.0 - hc)) + wobble;
    }

    var col = vec3f(0.0);
    if (H.mode.y > 0.5) {
        col = hue_rgb(fract(t)) * 0.8 + 0.2;
    } else {
        // Each tone is a soft bump round its own share of t.
        let sig = 0.18 + 0.5 * soft;
        var sum = 0.0;
        for (var k = 0; k < 8; k++) {
            if (f32(k) >= n) {
                break;
            }
            var dd = t - (f32(k) + 0.5) / n;
            if (periodic) {
                dd -= round(dd);
            }
            let x = dd * n / sig;
            let w = exp(-0.5 * x * x);
            col += w * H.tones[k].rgb;
            sum += w;
        }
        col /= max(sum, 1e-4);
    }
    // Mostly near-black: brighter wisps where the noise gathers.
    let wisp = smoothstep(0.3, 0.8, fbm(p * 1.3 + vec3f(warp * 2.0, -drift, drift)));
    let lum = H.up.w * (0.15 + 1.35 * wisp * wisp);
    return vec4f(col * lum, 0.0);
}
