//! Snapshot mode (`--snapshot 30,1:45,end-10 --out dir`): render chosen song
//! times to PNG files, with no window, no audio and no overlay.
//!
//! It runs the same fixed simulation steps as live playback (see
//! sim_clock.rs) from the start of the track up to the last requested time,
//! as fast as the GPU allows, and draws the scene only at the requested
//! times. The sinks' mass readback is ignored (as `--deterministic` does), so
//! the same scene and bundle always give the same pictures. Uses the
//! scene's own camera: there is no user steering here.

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};

use crate::analysis::Analysis;
use crate::app::{output_aspect, tonemap_params};
use crate::bodies::Bodies;
use crate::camera::ViewUniform;
use crate::frame::FrameBuilder;
use crate::gpu::Gpu;
use crate::lattice::{self, Lattice};
use crate::particles::Particles;
use crate::post::{Bloom, SceneTarget, Tonemap};
use crate::quality::{PRESETS, REFERENCE_PARTICLES};
use crate::scene::{ScenePacker, camera_from_state, depth_from_state};
use crate::scene_file::{Names, SceneRuntime, SceneWatcher};
use crate::shaders::Shaders;
use crate::sim_clock::SUBSTEP;

/// The PNG format: plain 8-bit, so the tonemap shader applies the sRGB curve
/// itself, exactly as it does for the (non-sRGB) swapchain.
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Bodies wobble by the time between draws; live they are written once a
/// frame. Here once every this many steps (= 30 fps), drawn or not.
const BODY_EVERY: u64 = 4;

pub struct SnapshotOptions {
    pub bundle: PathBuf,
    pub scene: PathBuf,
    /// Times as given (`30`, `1:45`, `end-10`); resolved against the track.
    pub times: Vec<String>,
    pub out: PathBuf,
    pub size: (u32, u32),
    pub preset: usize,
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

pub fn run(options: &SnapshotOptions) -> Result<()> {
    let started = Instant::now();
    let analysis = Analysis::load(&options.bundle)?;
    let duration = analysis.duration_s();
    let mut times = Vec::new();
    for text in &options.times {
        let Some(t) = parse_time(text, duration) else {
            bail!("--snapshot: can't read '{text}' (seconds, m:ss, end or end-N)")
        };
        times.push(t);
    }
    times.sort_by(f64::total_cmp);
    times.dedup();
    let Some(&last) = times.last() else { bail!("--snapshot wants at least one time") };
    std::fs::create_dir_all(&options.out).with_context(|| format!("creating {}", options.out.display()))?;

    let names = Names::from_manifest(&analysis.manifest);
    let watcher = SceneWatcher::new(&options.scene, names)
        .with_context(|| format!("loading scene {}", options.scene.display()))?;
    for w in watcher.warnings() {
        println!("scene warning: {w}");
    }
    let mut runtime = SceneRuntime::new(watcher.scene().clone(), &analysis)
        .with_context(|| format!("scene {}", watcher.path().display()))?;

    let gpu = Gpu::headless()?;
    let (device, queue) = (&gpu.device, &gpu.queue);
    let shaders = Shaders::new();
    let quality = &PRESETS[options.preset];
    let (w, h) = options.size;
    let scale = quality.render_scale;
    let scene = SceneTarget::new(device, ((w as f32 * scale).round() as u32).max(16), ((h as f32 * scale).round() as u32).max(16));
    let bloom = Bloom::new(device, &shaders, &scene, quality.bloom_levels);
    let particles = Particles::new(device, &shaders, quality.particle_count);
    let mut lattice_gpu = Lattice::new(device, &shaders);
    let mut bodies = Bodies::new(device, &shaders);
    let tonemap = Tonemap::new(device, &shaders, FORMAT, &scene.view, bloom.output());
    let target = Target::new(device, w, h);
    println!(
        "snapshot: {} on {} at {w}x{h} ({}, {} particles), {} picture(s) up to {last:.2} s",
        watcher.path().display(),
        gpu.adapter.get_info().name,
        quality.name,
        particles.count,
        times.len()
    );

    let (aspect, _) = output_aspect(scene.width, scene.height);
    let mut frames = FrameBuilder::default();
    let mut packer = ScenePacker::default();
    let mut pending = times.iter().copied().peekable();
    // Step 0 is never simulated live either (the clock starts there).
    let mut step: u64 = 0;
    while let Some(&want) = pending.peek() {
        step += 1;
        let t = step as f64 * SUBSTEP;
        let ctx = frames.build(&analysis, t, SUBSTEP as f32, true);
        let state = runtime.evaluate(&ctx, aspect);
        let (mut params, _) = packer.pack(&state, SUBSTEP as f32, aspect, step as u32, particles.count);
        params.gravity[3] = 0.05 * REFERENCE_PARTICLES / particles.count as f32;
        params.resolution = [scene.width as f32, scene.height as f32];
        particles.write_params(queue, &params);
        particles.reset_counters(queue);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("step") });
        particles.encode_update(&mut encoder);
        queue.submit([encoder.finish()]);

        // The first step at or past the wanted time (the grid is 1/120 s).
        let draw = t + 1e-9 >= want;
        if step.is_multiple_of(BODY_EVERY) || draw {
            let camera = camera_from_state(&state);
            let view = ViewUniform::new(&camera, &depth_from_state(&state), aspect);
            bodies.write(queue, &state.bodies, &view, aspect, t as f32);
            if draw {
                particles.write_view(queue, &view);
                let packed = state.lattice.as_ref().map(|l| lattice::pack(l, &state.sinks, &camera, aspect, t as f32));
                lattice_gpu.write(queue, packed.as_ref(), &view);
                bloom.set_threshold(queue, state.render.bloom_threshold);
                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("snapshot") });
                particles.encode_draw(&mut encoder, &scene.view, state.render.background, &lattice_gpu, &bodies);
                bloom.encode(&mut encoder);
                tonemap.encode(queue, &mut encoder, &target.view, tonemap_params(&state, 1.0, 1.0, t as f32, aspect), None);
                target.copy(&mut encoder);
                queue.submit([encoder.finish()]);
                let path = options.out.join(file_name(want));
                target.save(device, &path)?;
                println!("  {} [{}] -> {}", clock(want), ctx.section_label, path.display());
                pending.next();
                // Two times on the same grid step: one draw each, same picture.
                while pending.peek().is_some_and(|&next| t + 1e-9 >= next) {
                    let next = pending.next().unwrap_or(want);
                    let copy = options.out.join(file_name(next));
                    std::fs::copy(&path, &copy).with_context(|| format!("writing {}", copy.display()))?;
                }
            }
        }
        // Don't let thousands of steps queue up ahead of the GPU.
        if step.is_multiple_of(240) {
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        }
    }
    println!("snapshot: done in {:.1} s", started.elapsed().as_secs_f64());
    Ok(())
}

/// `95.5` -> `1:35.5`.
fn clock(t: f64) -> String {
    format!("{}:{:04.1}", (t / 60.0).floor() as u32, t % 60.0)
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
            label: Some("snapshot"),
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
            label: Some("snapshot readback"),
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

    /// Wait for the copy, then write it out as an RGB PNG.
    fn save(&self, device: &wgpu::Device, path: &Path) -> Result<()> {
        let slice = self.buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device.poll(wgpu::PollType::wait_indefinitely()).context("waiting for the GPU")?;
        rx.recv().context("snapshot readback")?.context("mapping the snapshot")?;
        let mut rgb = Vec::with_capacity((self.width * self.height * 3) as usize);
        {
            let data = slice.get_mapped_range().context("reading the snapshot")?;
            for row in data.chunks_exact(self.padded_row as usize) {
                for px in row[..(self.width * 4) as usize].as_chunks::<4>().0 {
                    rgb.extend_from_slice(&px[..3]);
                }
            }
        }
        self.buffer.unmap();
        write_png(path, self.width, self.height, &rgb)
    }
}

fn write_png(path: &Path, width: u32, height: u32, rgb: &[u8]) -> Result<()> {
    let file = std::fs::File::create(path).with_context(|| format!("creating {}", path.display()))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(rgb)?;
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
