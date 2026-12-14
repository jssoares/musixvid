//! Offline rendering, with no window and no overlay:
//!
//! - `--snapshot 30,1:45,end-10 --out dir`: chosen song times as PNGs.
//! - `--video out.mp4 [--fps 60]`: the whole song as a video with its audio
//!   (frames piped to `ffmpeg`, which must be installed).
//!
//! Both run the same fixed simulation steps as live playback (see
//! sim_clock.rs) from the start of the track, as fast as the GPU allows,
//! and draw the scene's own camera (no user steering).
//!
//! WHY a "frame" every `STEPS_PER_FRAME` steps even for snapshots: live, the
//! sinks' mass is read back from the GPU once a frame and arrives a frame
//! or two late. Here it is read back at the same cadence but waited for, so
//! wells grow just as they do live and the result is still exactly
//! repeatable (same scene + bundle = same pictures).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use anyhow::{Context, Result, bail};

use crate::analysis::Analysis;
use crate::app::{output_aspect, tonemap_params};
use crate::bodies::Bodies;
use crate::camera::ViewUniform;
use crate::frame::{FrameBuilder, FrameContext};
use crate::gpu::Gpu;
use crate::lattice::{self, Lattice};
use crate::mass::MassReadback;
use crate::particles::Particles;
use crate::post::{Bloom, SceneTarget, Tonemap};
use crate::quality::{PRESETS, REFERENCE_PARTICLES};
use crate::scene::{ScenePacker, camera_from_state, depth_from_state};
use crate::scene_file::{Names, SceneRuntime, SceneState, SceneWatcher};
use crate::shaders::Shaders;
use crate::sim_clock::SUBSTEP;

/// 8-bit RGBA: the tonemap shader applies the sRGB curve itself, exactly as
/// it does for the (non-sRGB) swapchain.
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Snapshot mode's frame cadence: 2 steps = 60 fps (see the module notes).
const SNAPSHOT_STEPS_PER_FRAME: u64 = 2;

pub enum Output {
    /// Song times as given (`30`, `1:45`, `end-10`) and the folder for PNGs.
    Snapshots { times: Vec<String>, out: PathBuf },
    /// The whole song as a video file.
    Video { out: PathBuf, fps: u32 },
}

pub struct RenderOptions {
    pub bundle: PathBuf,
    pub scene: PathBuf,
    /// `--audio`; otherwise the bundle's own audio (video only).
    pub audio: Option<PathBuf>,
    pub size: (u32, u32),
    pub preset: usize,
    pub output: Output,
}

/// One time from the command line, in seconds: `90`, `90.5`, `1:30`,
/// `end` or `end-40` (40 s before the end of the track).
pub fn parse_time(text: &str, duration: f64) -> Option<f64> {
    let text = text.trim();
    let t = if let Some(rest) = text.strip_prefix("end") {
        let rest = rest.trim();
        if rest.is_empty() { duration } else { duration - parse_clock(rest.strip_prefix('-')?)? }
    } else {
        parse_clock(text)?
    };
    (t.is_finite() && t >= 0.0).then_some(t.min(duration))
}

/// `90.5` or `1:30.5` -> seconds.
fn parse_clock(text: &str) -> Option<f64> {
    match text.split_once(':') {
        Some((m, s)) => Some(m.trim().parse::<u32>().ok()? as f64 * 60.0 + s.trim().parse::<f64>().ok()?),
        None => text.trim().parse().ok(),
    }
}

/// `0095.50s.png`: sorts by time in a file list.
pub fn file_name(t: f64) -> String {
    format!("{t:07.2}s.png")
}

/// `95.5` -> `1:35.5`.
fn clock(t: f64) -> String {
    format!("{}:{:04.1}", (t / 60.0).floor() as u32, t % 60.0)
}

pub fn run(options: &RenderOptions) -> Result<()> {
    let started = Instant::now();
    let analysis = Analysis::load(&options.bundle)?;
    let mut r = Renderer::new(options, &analysis)?;
    match &options.output {
        Output::Snapshots { times, out } => snapshots(&mut r, &analysis, times, out)?,
        Output::Video { out, fps } => video(&mut r, &analysis, options, out, *fps)?,
    }
    println!("done in {:.1} s", started.elapsed().as_secs_f64());
    Ok(())
}

fn snapshots(r: &mut Renderer, analysis: &Analysis, texts: &[String], out: &Path) -> Result<()> {
    let duration = analysis.duration_s();
    let mut times = Vec::new();
    for text in texts {
        let Some(t) = parse_time(text, duration) else {
            bail!("--snapshot: can't read '{text}' (seconds, m:ss, end or end-N)")
        };
        times.push(t);
    }
    times.sort_by(f64::total_cmp);
    times.dedup();
    if times.is_empty() {
        bail!("--snapshot wants at least one time");
    }
    std::fs::create_dir_all(out).with_context(|| format!("creating {}", out.display()))?;
    println!("snapshot: {} picture(s) up to {:.2} s", times.len(), times[times.len() - 1]);
    for want in times {
        // The first grid step at or past the wanted time.
        let step = ((want / SUBSTEP) - 1e-6).ceil().max(1.0) as u64;
        r.advance_to(analysis, step, SNAPSHOT_STEPS_PER_FRAME);
        let rgba = r.draw();
        let path = out.join(file_name(want));
        write_png(&path, r.width, r.height, &rgba)?;
        println!("  {} [{}] -> {}", clock(want), r.ctx.section_label, path.display());
    }
    Ok(())
}

fn video(r: &mut Renderer, analysis: &Analysis, options: &RenderOptions, out: &Path, fps: u32) -> Result<()> {
    if fps == 0 || 120 % fps != 0 {
        bail!("--fps must divide 120 (e.g. 24, 30, 60, 120)");
    }
    let steps_per_frame = 120 / fps as u64;
    let duration = analysis.duration_s();
    let frames = (duration * fps as f64).ceil() as u64;
    let audio = options.audio.clone().or_else(|| {
        let a = analysis.manifest.audio.as_ref()?;
        Some(analysis.dir.join(&a.file)).filter(|p| p.is_file())
    });
    match &audio {
        Some(a) => println!("video: {frames} frames at {fps} fps, audio {}", a.display()),
        None => println!("video: {frames} frames at {fps} fps, NO audio (none in the bundle; pass --audio)"),
    }
    if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }

    let mut ffmpeg = Command::new("ffmpeg");
    ffmpeg.args(["-hide_banner", "-loglevel", "error", "-y"]);
    ffmpeg.args(["-f", "rawvideo", "-pix_fmt", "rgba", "-s", &format!("{}x{}", r.width, r.height), "-r", &fps.to_string(), "-i", "-"]);
    if let Some(a) = &audio {
        ffmpeg.arg("-i").arg(a);
    }
    // H.264 High, 4:2:0, BT.709 tags, a key frame every half second, the
    // index at the front (YouTube's recommended upload settings).
    ffmpeg.args(["-vf", "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p"]);
    ffmpeg.args(["-c:v", "libx264", "-preset", "slow", "-crf", "18", "-profile:v", "high", "-bf", "2"]);
    ffmpeg.args(["-g", &(fps / 2).max(1).to_string()]);
    ffmpeg.args(["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709"]);
    if audio.is_some() {
        ffmpeg.args(["-c:a", "aac", "-b:a", "320k", "-ar", "48000"]);
    }
    ffmpeg.args(["-movflags", "+faststart", "-shortest"]).arg(out);
    let mut child = ffmpeg.stdin(Stdio::piped()).spawn().context("starting ffmpeg (is it installed?)")?;
    let mut stdin = child.stdin.take().context("ffmpeg stdin")?;

    let started = Instant::now();
    let mut last_report = 0.0;
    for n in 0..frames {
        // Frame n shows the music at n / fps (step 0 is never simulated).
        r.advance_to(analysis, (n * steps_per_frame).max(1), steps_per_frame);
        let rgba = r.draw();
        if stdin.write_all(&rgba).is_err() {
            break; // ffmpeg died: its exit status below says why
        }
        let t = n as f64 / fps as f64;
        if t - last_report >= 10.0 || n + 1 == frames {
            last_report = t;
            let rate = (n + 1) as f64 / started.elapsed().as_secs_f64();
            let left = (frames - n - 1) as f64 / rate;
            println!("  {} / {} [{}]  {rate:.1} fps, ~{:.0} s left", clock(t), clock(duration), r.ctx.section_label, left);
        }
    }
    drop(stdin);
    let status = child.wait().context("waiting for ffmpeg")?;
    if !status.success() {
        bail!("ffmpeg failed ({status})");
    }
    println!("video: {}", out.display());
    Ok(())
}

/// The simulation and GPU passes of the live engine, minus window and audio.
struct Renderer {
    gpu: Gpu,
    runtime: SceneRuntime,
    frames: FrameBuilder,
    packer: ScenePacker,
    particles: Particles,
    mass: MassReadback,
    /// What each sink ate since the last copy (`lattice.feed.give_back`).
    eaten: MassReadback,
    lattice: Lattice,
    layers: crate::layer::Layers,
    bodies: Bodies,
    scene: SceneTarget,
    bloom: Bloom,
    tonemap: Tonemap,
    target: Target,
    aspect: f32,
    width: u32,
    height: u32,
    /// Last simulated step and its context / state.
    step: u64,
    ctx: FrameContext,
    state: SceneState,
}

impl Renderer {
    fn new(options: &RenderOptions, analysis: &Analysis) -> Result<Renderer> {
        let names = Names::from_manifest(&analysis.manifest);
        let watcher = SceneWatcher::new(&options.scene, names)
            .with_context(|| format!("loading scene {}", options.scene.display()))?;
        for w in watcher.warnings() {
            println!("scene warning: {w}");
        }
        let runtime = SceneRuntime::new(watcher.scene().clone(), analysis)
            .with_context(|| format!("scene {}", watcher.path().display()))?;

        let gpu = Gpu::headless()?;
        let device = &gpu.device;
        let shaders = Shaders::new();
        let quality = &PRESETS[options.preset];
        let (w, h) = options.size;
        let scale = quality.render_scale;
        let scene = SceneTarget::new(device, ((w as f32 * scale).round() as u32).max(16), ((h as f32 * scale).round() as u32).max(16));
        let bloom = Bloom::new(device, &shaders, &scene, quality.bloom_levels);
        let particles = Particles::new(device, &shaders, quality.particle_count, quality.fluid_cells);
        let tonemap = Tonemap::new(device, &shaders, FORMAT, &scene.view, bloom.output());
        println!(
            "render: {} on {} at {w}x{h} ({}, {} particles)",
            watcher.path().display(),
            gpu.adapter.get_info().name,
            quality.name,
            particles.count
        );
        let (aspect, _) = output_aspect(scene.width, scene.height);
        // Replaced by the first step before anything is drawn; a throwaway
        // runtime so the real one starts untouched (as the live engine does).
        let state = SceneRuntime::new(watcher.scene().clone(), analysis)
            .with_context(|| format!("scene {}", watcher.path().display()))?
            .evaluate(&FrameContext::default(), aspect);
        Ok(Renderer {
            runtime,
            frames: FrameBuilder::default(),
            packer: ScenePacker::default(),
            mass: MassReadback::new(device),
            eaten: MassReadback::summing(device),
            lattice: Lattice::new(device, &shaders),
            layers: crate::layer::Layers::new(device, &shaders),
            bodies: Bodies::new(device, &shaders),
            target: Target::new(device, w, h),
            particles,
            scene,
            bloom,
            tonemap,
            aspect,
            width: w,
            height: h,
            step: 0,
            ctx: FrameContext::default(),
            state,
            gpu,
        })
    }

    /// Simulate up to grid step `to`. Every `per_frame` steps is a "frame"
    /// boundary: the sinks' mass is read back (and waited for) and the
    /// bodies' wobble advances, as the live engine does once a frame.
    fn advance_to(&mut self, analysis: &Analysis, to: u64, per_frame: u64) {
        let (device, queue) = (&self.gpu.device, &self.gpu.queue);
        while self.step < to {
            self.step += 1;
            let t = self.step as f64 * SUBSTEP;
            let ctx = self.frames.build(analysis, t, SUBSTEP as f32, true);
            let state = self.runtime.evaluate(&ctx, self.aspect);
            let (mut params, _) = self.packer.pack(&state, SUBSTEP as f32, self.aspect, self.step as u32, self.particles.count);
            params.gravity[3] = 0.05 * REFERENCE_PARTICLES / self.particles.count as f32;
            params.resolution = [self.scene.width as f32, self.scene.height as f32];
            self.particles.write_params(queue, &params);
            self.particles.write_formations(queue, &self.packer.formations);
            let fluid = crate::fluid::pack(&state, self.particles.fluid_cells(), self.particles.count);
            self.particles.write_fluid(queue, fluid);
            self.particles.reset_counters(queue);
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("step") });
            self.particles.encode_update(&mut encoder);
            let frame_end = self.step.is_multiple_of(per_frame) || self.step == to;
            if frame_end {
                self.particles.copy_mass(&mut encoder, &mut self.mass, self.packer.slot_keys());
                self.particles.copy_eaten(&mut encoder, &mut self.eaten, self.packer.slot_keys());
            }
            queue.submit([encoder.finish()]);
            if frame_end {
                self.mass.after_submit();
                self.eaten.after_submit();
                let _ = device.poll(wgpu::PollType::wait_indefinitely());
                if let Some(weights) = self.mass.poll(device) {
                    self.runtime.set_sink_weights(&weights);
                }
                if let Some(eaten) = self.eaten.poll(device) {
                    self.runtime.add_sink_eaten(&eaten);
                }
                let mut view = ViewUniform::new(&camera_from_state(&state), &depth_from_state(&state), self.aspect);
                lattice::add_cores(&mut view, state.lattice.as_ref(), &state.sinks);
                self.bodies.write(queue, &state.bodies, &view, self.aspect, t as f32);
            }
            self.ctx = ctx;
            self.state = state;
        }
    }

    /// Draw the last simulated state; returns the picture as tight RGBA rows.
    fn draw(&mut self) -> Vec<u8> {
        let (device, queue) = (&self.gpu.device, &self.gpu.queue);
        let state = &self.state;
        let t = self.ctx.t as f32;
        let camera = camera_from_state(state);
        let mut view = ViewUniform::new(&camera, &depth_from_state(state), self.aspect);
        lattice::add_cores(&mut view, state.lattice.as_ref(), &state.sinks);
        self.particles.write_view(queue, &view);
        let packed = state.lattice.as_ref().map(|l| lattice::pack(l, &state.sinks, &camera, self.aspect, t));
        self.lattice.write(queue, packed.as_ref(), &view);
        self.lattice.haze.write(queue, crate::haze::pack(state.container.as_ref(), &camera, self.aspect).as_ref());
        self.bloom.set_threshold(queue, state.render.bloom_threshold);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("offline frame") });
        self.layers.prepare(&crate::layer::LayerCtx { queue, state, aspect: self.aspect, height: self.scene.height });
        self.particles.encode_draw(&mut encoder, &self.scene.view, state.render.background, &self.lattice, &self.layers, &self.bodies);
        self.bloom.encode(&mut encoder);
        self.tonemap.encode(queue, &mut encoder, &self.target.view, tonemap_params(state, 1.0, 1.0, t, self.aspect), None);
        self.target.copy(&mut encoder);
        queue.submit([encoder.finish()]);
        self.target.read(device)
    }
}

/// The offscreen picture and the buffer it is copied into for reading.
struct Target {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    buffer: wgpu::Buffer,
    width: u32,
    height: u32,
    /// Bytes per row in the buffer: padded to the 256 bytes copies need.
    padded_row: u32,
}

impl Target {
    fn new(device: &wgpu::Device, width: u32, height: u32) -> Target {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offline target"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let padded_row = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("offline readback"),
            size: padded_row as u64 * height as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Target { texture, view, buffer, width, height, padded_row }
    }

    fn copy(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &self.buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(self.padded_row), rows_per_image: None },
            },
            wgpu::Extent3d { width: self.width, height: self.height, depth_or_array_layers: 1 },
        );
    }

    /// Wait for the copy and return tight RGBA rows (no padding).
    fn read(&self, device: &wgpu::Device) -> Vec<u8> {
        let slice = self.buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let row = (self.width * 4) as usize;
        let mut rgba = Vec::with_capacity(row * self.height as usize);
        if let Ok(data) = slice.get_mapped_range() {
            for padded in data.chunks_exact(self.padded_row as usize) {
                rgba.extend_from_slice(&padded[..row]);
            }
        }
        self.buffer.unmap();
        // A failed map leaves it short: black, rather than a torn stream.
        rgba.resize(row * self.height as usize, 0);
        rgba
    }
}

fn write_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<()> {
    let file = std::fs::File::create(path).with_context(|| format!("creating {}", path.display()))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(rgba)?;
    writer.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_as_seconds_clock_or_from_the_end() {
        assert_eq!(parse_time("90", 200.0), Some(90.0));
        assert_eq!(parse_time(" 1:30.5 ", 200.0), Some(90.5));
        assert_eq!(parse_time("end", 200.0), Some(200.0));
        assert_eq!(parse_time("end-40", 200.0), Some(160.0));
        assert_eq!(parse_time("end-0:40", 200.0), Some(160.0));
        // Past the end is clamped; before the start or nonsense is refused.
        assert_eq!(parse_time("500", 200.0), Some(200.0));
        assert_eq!(parse_time("end-300", 200.0), None);
        assert_eq!(parse_time("-5", 200.0), None);
        assert_eq!(parse_time("soon", 200.0), None);
        assert_eq!(parse_time("end+5", 200.0), None);
    }

    #[test]
    fn file_names_sort_by_time() {
        assert_eq!(file_name(5.0), "0005.00s.png");
        assert_eq!(file_name(95.5), "0095.50s.png");
        assert!(file_name(9.0) < file_name(10.0) && file_name(99.0) < file_name(100.0));
        assert_eq!(clock(95.5), "1:35.5");
    }
}
