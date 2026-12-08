// Final step for each output window: HDR scene + bloom -> filmic tonemap ->
// 8-bit swapchain image.

// Must match `TonemapParams` in src/post.rs byte for byte.
struct TonemapParams {
    exposure: f32,
    bloom_intensity: f32,
    encode_srgb: f32, // 1 if the swapchain format does not do it for us
    time: f32,
    vignette: f32,    // 0 = off
    chromatic: f32,   // colour fringe width, in UV units at the edges
    grain: f32,       // film grain amount
    palette_mix: f32, // how strongly the section palette grades the image
    shake: vec2f,     // screen offset in UV units
    aspect: f32,
    _pad: f32,
    palette: array<vec4f, 3>, // dark, mid, highlight (linear RGB)
}

@group(0) @binding(0) var scene_tex: texture_2d<f32>;
@group(0) @binding(1) var bloom_tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@group(0) @binding(3) var<uniform> T: TonemapParams;

struct VOut {
    @builtin(position) clip: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> VOut {
    let xy = vec2f(f32((vi << 1u) & 2u), f32(vi & 2u));
    var out: VOut;
    out.clip = vec4f(xy * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2f(xy.x, 1.0 - xy.y);
    return out;
}

// ACES filmic curve (Krzysztof Narkowicz's fit). Crushes the toe for deep
// blacks and rolls highlights off smoothly so they "blow out" to white.
fn aces(x: vec3f) -> vec3f {
    return clamp((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14), vec3f(0.0), vec3f(1.0));
}

fn linear_to_srgb(c: vec3f) -> vec3f {
    let lo = c * 12.92;
    let hi = 1.055 * pow(c, vec3f(1.0 / 2.4)) - 0.055;
    return select(hi, lo, c <= vec3f(0.0031308));
}

fn hash12(p: vec2f) -> f32 {
    var p3 = fract(vec3f(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

// Scene + bloom at one UV, before tonemapping.
fn hdr_at(uv: vec2f) -> vec3f {
    return textureSample(scene_tex, samp, uv).rgb
         + textureSample(bloom_tex, samp, uv).rgb * T.bloom_intensity;
}

fn luminance(c: vec3f) -> f32 {
    return dot(c, vec3f(0.2126, 0.7152, 0.0722));
}

@fragment
fn fs_tonemap(in: VOut) -> @location(0) vec4f {
    // Camera shake: just move the whole picture a little.
    let uv = in.uv + T.shake;
    // Chromatic aberration: red and blue sampled slightly apart, more
    // towards the edges (like a cheap lens).
    let from_centre = uv - 0.5;
    let offset = from_centre * T.chromatic * 2.0;
    var hdr: vec3f;
    if (T.chromatic > 0.0) {
        hdr = vec3f(hdr_at(uv + offset).r, hdr_at(uv).g, hdr_at(uv - offset).b);
    } else {
        hdr = hdr_at(uv);
    }
    var c = aces(hdr * T.exposure);

    // Palette grade: tint by the section's colours according to brightness.
    // Each palette colour is divided by its own brightness, so a grey
    // palette leaves the image untouched; the dark colour also lifts shadows.
    let lum = luminance(c);
    let dark = T.palette[0].rgb;
    let mid = T.palette[1].rgb;
    let high = T.palette[2].rgb;
    let ramp = mix(mix(dark, mid, smoothstep(0.0, 0.5, lum)), high, smoothstep(0.5, 1.0, lum));
    let tint = ramp / max(luminance(ramp), 1e-3);
    c = mix(c, c * tint, T.palette_mix) + dark * (1.0 - lum) * T.palette_mix;

    // Vignette pulls the eye to the centre (aspect-corrected, so round).
    let v = from_centre * vec2f(max(T.aspect, 1.0), max(1.0 / T.aspect, 1.0));
    c *= clamp(1.0 - dot(v, v) * T.vignette * 1.5, 0.0, 1.0);

    // Film grain: signed noise, stronger in the mid-tones.
    if (T.grain > 0.0) {
        let n = hash12(in.clip.xy * 1.37 + fract(T.time * 0.618) * 400.0) - 0.5;
        c += n * T.grain * (0.3 + lum);
    }
    c = max(c, vec3f(0.0));
    if (T.encode_srgb > 0.5) {
        c = linear_to_srgb(c);
    }
    // Tiny noise breaks up banding in dark gradients on 8-bit outputs.
    c += (hash12(in.clip.xy + T.time) - 0.5) / 255.0;
    return vec4f(c, 1.0);
}
