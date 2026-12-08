// Bloom: blur the bright parts of the HDR image by walking down a chain of
// half-size textures (downsample) and back up (upsample, added together).
// Each level is cheap because it has a quarter of the pixels of the last.

struct BloomParams {
    threshold: f32,
    knee: f32,
    _pad0: f32,
    _pad1: f32,
}

@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var<uniform> B: BloomParams;

struct VOut {
    @builtin(position) clip: vec4f,
    @location(0) uv: vec2f,
}

// A single triangle that covers the whole screen (cheaper than a quad).
@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> VOut {
    let xy = vec2f(f32((vi << 1u) & 2u), f32(vi & 2u));
    var out: VOut;
    out.clip = vec4f(xy * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2f(xy.x, 1.0 - xy.y);
    return out;
}

fn s(uv: vec2f) -> vec3f {
    return textureSample(src, samp, uv).rgb;
}

// 13-tap downsample (as in Call of Duty: Advanced Warfare): smooth and stable,
// avoids the shimmering a plain 2x2 box gives on moving particles.
fn downsample13(uv: vec2f) -> vec3f {
    let t = 1.0 / vec2f(textureDimensions(src));
    let a = s(uv + t * vec2f(-2.0, -2.0));
    let b = s(uv + t * vec2f(0.0, -2.0));
    let c = s(uv + t * vec2f(2.0, -2.0));
    let d = s(uv + t * vec2f(-2.0, 0.0));
    let e = s(uv);
    let f = s(uv + t * vec2f(2.0, 0.0));
    let g = s(uv + t * vec2f(-2.0, 2.0));
    let h = s(uv + t * vec2f(0.0, 2.0));
    let i = s(uv + t * vec2f(2.0, 2.0));
    let j = s(uv + t * vec2f(-1.0, -1.0));
    let k = s(uv + t * vec2f(1.0, -1.0));
    let l = s(uv + t * vec2f(-1.0, 1.0));
    let m = s(uv + t * vec2f(1.0, 1.0));
    var o = e * 0.125;
    o += (a + c + g + i) * 0.03125;
    o += (b + d + f + h) * 0.0625;
    o += (j + k + l + m) * 0.125;
    return o;
}

// Keep only light above the threshold, with a soft knee instead of a hard cut.
fn prefilter(c: vec3f) -> vec3f {
    let brightness = max(c.r, max(c.g, c.b));
    var soft = brightness - B.threshold + B.knee;
    soft = clamp(soft, 0.0, 2.0 * B.knee);
    soft = soft * soft / (4.0 * B.knee + 1e-4);
    let contrib = max(soft, brightness - B.threshold) / max(brightness, 1e-4);
    return c * contrib;
}

@fragment
fn fs_downsample_first(in: VOut) -> @location(0) vec4f {
    return vec4f(prefilter(downsample13(in.uv)), 1.0);
}

@fragment
fn fs_downsample(in: VOut) -> @location(0) vec4f {
    return vec4f(downsample13(in.uv), 1.0);
}

// 3x3 tent filter; the result is *added* onto the next larger level by the
// pipeline's blend state.
@fragment
fn fs_upsample(in: VOut) -> @location(0) vec4f {
    let t = 1.0 / vec2f(textureDimensions(src));
    var o = s(uv_off(in.uv, t, -1.0, -1.0)) + s(uv_off(in.uv, t, 1.0, -1.0))
          + s(uv_off(in.uv, t, -1.0, 1.0)) + s(uv_off(in.uv, t, 1.0, 1.0));
    o += 2.0 * (s(uv_off(in.uv, t, 0.0, -1.0)) + s(uv_off(in.uv, t, 0.0, 1.0))
              + s(uv_off(in.uv, t, -1.0, 0.0)) + s(uv_off(in.uv, t, 1.0, 0.0)));
    o += 4.0 * s(in.uv);
    return vec4f(o / 16.0, 1.0);
}

fn uv_off(uv: vec2f, t: vec2f, x: f32, y: f32) -> vec2f {
    return uv + t * vec2f(x, y);
}
