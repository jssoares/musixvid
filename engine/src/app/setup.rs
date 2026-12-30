//! Startup: build the Engine (GPU, windows, scene, audio) and the
//! size/aspect helpers it needs. Also rebuilds GPU targets when the quality
//! preset or the window size changes.

// `use super::*` pulls in everything app/mod.rs imports, so each file
// here can name Engine, Gpu, SceneState, ... without repeating the list.
use super::*;
use super::track_io;

impl Engine {
    pub(super) fn new(event_loop: &ActiveEventLoop, options: &Options) -> Result<Engine> {
        let analysis = match &options.bundle {
            Some(bundle) => Analysis::load(bundle)?,
            // No track yet: run the scene on a silent clock and wait for one.
            None => Analysis::no_track(),
        };
        if analysis.has_track() {
            println!(
                "bundle: {} ({:.1} s, {} signals, {} sections)",
                analysis.dir.display(),
                analysis.duration_s(),
                analysis.signals.len(),
                analysis.manifest.sections.len()
            );
        } else {
            println!("no track yet: drop an audio file on the window, or press \"Open track…\"");
        }
        let audio = find_audio(&analysis, options.audio.clone());
        match &audio {
            Some(path) => println!("audio: {}", path.display()),
            None if analysis.has_track() => println!("audio: none found, using a silent clock (pass --audio <file>)"),
            None => {}
        }
        let mut playback = Playback::new(audio.as_deref(), analysis.duration_s())?;

        let mut attributes = Window::default_attributes()
            .with_title(track_io::window_title(&analysis))
            .with_inner_size(window_size(event_loop, options.output_size));
        if options.fullscreen {
            // Borderless on the current monitor: no video-mode switch.
            attributes = attributes.with_fullscreen(Some(winit::window::Fullscreen::Borderless(None)));
        }
        let window = Arc::new(event_loop.create_window(attributes).context("creating window")?);

        // Giving wgpu the display connection up front lets it pick the right
        // platform path (Wayland/X11).
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(Box::new(
            event_loop.owned_display_handle(),
        )));
        // `Arc<Window>` lets the surface own a handle to the window, so the
        // surface can be `'static` and live in our struct.
        let surface = instance.create_surface(window.clone()).context("creating surface")?;
        let gpu = Gpu::new(instance, &surface)?;
        let shaders = Shaders::new();

        let mut quality = PRESETS[options.preset].clone();
        if options.bench_secs.is_some() {
            quality.fps_cap = 0;
        }
        let size = window.inner_size();
        let (base_w, base_h) = options.output_size.unwrap_or((size.width, size.height));
        let (sw, sh) = scene_size(base_w, base_h, quality.render_scale);
        let scene = SceneTarget::new(&gpu.device, sw, sh);
        let bloom = Bloom::new(&gpu.device, &shaders, &scene, quality.bloom_levels);
        let particles = Particles::new(&gpu.device, &shaders, quality.particle_count, quality.fluid_cells);
        let mass = MassReadback::new(&gpu.device);
        let eaten = MassReadback::summing(&gpu.device);
        let lattice = Lattice::new(&gpu.device, &shaders);
        let layers = crate::layer::Layers::new(&gpu.device, &shaders);
        let bodies = Bodies::new(&gpu.device, &shaders);

        let output = OutputWindow::new(&gpu, &shaders, window, surface, &scene.view, bloom.output());
        let mut overlay = Overlay::new(&gpu.device, &output.window, output.format());
        overlay.timeline = crate::timeline::Timeline::new(&analysis);

        // Play straight away (benchmarks always play) unless asked to start paused.
        if options.bench_secs.is_some() || !options.paused {
            playback.toggle();
        }
        let bench = options.bench_secs.map(|secs| {
            Bench { secs, preset: options.preset, started: Instant::now(), frames: 0, results: Vec::new() }
        });

        // The scene file: validated against the bundle's signal/voice names.
        let names = Names::from_manifest(&analysis.manifest);
        let watcher = SceneWatcher::new(&options.scene, names)
            .with_context(|| format!("loading scene {}", options.scene.display()))?;
        let runtime = SceneRuntime::new(watcher.scene().clone(), &analysis)
            .with_context(|| format!("scene {}", watcher.path().display()))?;
        // Something to draw before the first simulation step: a throwaway
        // runtime, so the real one starts untouched at step 1.
        let (aspect, _) = output_aspect(scene.width, scene.height);
        let last_state = SceneRuntime::new(watcher.scene().clone(), &analysis)
            .with_context(|| format!("scene {}", watcher.path().display()))?
            .evaluate(&FrameContext::default(), aspect);
        println!("scene: {}", watcher.path().display());
        for w in watcher.warnings() {
            println!("scene warning: {w}");
        }

        let now = Instant::now();
        let mut engine = Engine {
            gpu,
            shaders,
            analysis,
            playback,
            frame_builder: FrameBuilder::default(),
            watcher,
            runtime,
            runtime_error: None,
            packer: ScenePacker::default(),
            sim: SimClock::new(0.0),
            checkpoints: Checkpoints::default(),
            clean_step: Some(0),
            deterministic: options.deterministic,
            last_state,
            mass,
            eaten,
            last_ctx: FrameContext::default(),
            preset: options.preset,
            output_size: options.output_size,
            quality,
            exposure: 1.0,
            bloom_intensity: 1.0,
            scene,
            bloom,
            particles,
            lattice,
            layers,
            bodies,
            outputs: vec![output],
            overlay,
            last_frame: now,
            next_frame: now,
            stats: FrameStats { window_start: now, frames: 0, fps: 0.0, frame_ms: 0.0 },
            bench,
            fly: Fly::default(),
            cursor: [0.0; 2],
            drag: None,
            last_press: None,
            shift: false,
            last_markers: Vec::new(),
            insp_cache: None,
            quit_asked_at: None,
            open_track: Default::default(),
            // Wayland drag-and-drop starts a second after now, once egui's
            // clipboard has set itself up (see `poll_wayland_drop`).
            #[cfg(target_os = "linux")]
            wayland_drop: None,
            #[cfg(target_os = "linux")]
            wayland_drop_at: Some(now + Duration::from_secs(1)),
        };
        if !options.open.is_empty() {
            engine.open_files(&options.open);
        }
        Ok(engine)
    }

    /// Recreate everything whose size depends on the scene resolution.
    pub(super) fn rebuild_scene_targets(&mut self) {
        let (w, h) = self.output_size.unwrap_or_else(|| self.outputs[0].size());
        let (sw, sh) = scene_size(w, h, self.quality.render_scale);
        self.scene = SceneTarget::new(&self.gpu.device, sw, sh);
        self.bloom.resize(&self.gpu.device, &self.scene, self.quality.bloom_levels);
        for o in &mut self.outputs {
            o.tonemap.rebind(&self.gpu.device, &self.scene.view, self.bloom.output());
        }
    }

    pub(super) fn apply_quality(&mut self, quality: Quality) {
        let resize = quality.render_scale != self.quality.render_scale
            || quality.bloom_levels != self.quality.bloom_levels;
        self.particles.set_size(&self.gpu.device, quality.particle_count, quality.fluid_cells);
        self.quality = quality;
        if resize {
            self.rebuild_scene_targets();
        }
    }

    pub(super) fn reload_shaders(&mut self) {
        let device = &self.gpu.device;
        let mut errors = Vec::new();
        errors.extend(self.particles.reload(device, &self.shaders).err());
        errors.extend(self.lattice.reload(device, &self.shaders).err());
        errors.extend(self.layers.reload(device, &self.shaders).err());
        errors.extend(self.bodies.reload(device, &self.shaders).err());
        errors.extend(self.bloom.reload(device, &self.shaders).err());
        for o in &mut self.outputs {
            errors.extend(o.tonemap.reload(device, &self.shaders).err());
        }
        if errors.is_empty() {
            println!("shaders reloaded");
        } else {
            // Keep running with the previous pipelines.
            for e in errors {
                eprintln!("shader error (keeping previous version):\n{e}");
            }
        }
    }
}

/// Initial window size: 1280x720 by default; with a fixed output size, the
/// largest size with the same aspect that fits in 90% of the monitor (never
/// upscaled past the output size itself).
pub(super) fn window_size(event_loop: &ActiveEventLoop, output: Option<(u32, u32)>) -> winit::dpi::PhysicalSize<u32> {
    let Some((w, h)) = output else { return winit::dpi::PhysicalSize::new(1280, 720) };
    let (mw, mh) = event_loop
        .primary_monitor()
        .or_else(|| event_loop.available_monitors().next())
        .map(|m| (m.size().width, m.size().height))
        .unwrap_or((1920, 1080));
    let (fw, fh) = fit_within(w, h, mw * 9 / 10, mh * 9 / 10);
    winit::dpi::PhysicalSize::new(fw, fh)
}

/// The largest rect with width / height `aspect` that fits inside `area`
/// (`[x, y, width, height]`), centred: "contain" fitting, leaving bars on
/// two sides. Rounded to whole pixels so edges stay crisp.
pub fn contain_rect(area: [f32; 4], aspect: f32) -> [f32; 4] {
    let [x, y, w, h] = area;
    let (w, h) = (w.max(1.0), h.max(1.0));
    // Try full width; if that is too tall, use full height instead.
    let (fw, fh) = if w / aspect <= h { (w, w / aspect) } else { (h * aspect, h) };
    let (fw, fh) = (fw.round().max(1.0), fh.round().max(1.0));
    [(x + (w - fw) / 2.0).round(), (y + (h - fh) / 2.0).round(), fw, fh]
}

/// `area` (`[x, y, width, height]`) cut down to a `w x h` window.
pub(super) fn clamp_area(area: [f32; 4], w: f32, h: f32) -> [f32; 4] {
    let x0 = area[0].clamp(0.0, w);
    let y0 = area[1].clamp(0.0, h);
    let x1 = (area[0] + area[2]).clamp(x0, w);
    let y1 = (area[1] + area[3]).clamp(y0, h);
    [x0, y0, x1 - x0, y1 - y0]
}

/// Scale `w x h` down (keeping its aspect) until it fits in `max_w x max_h`.
pub(super) fn fit_within(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let scale = (max_w as f32 / w as f32).min(max_h as f32 / h as f32).min(1.0);
    (((w as f32 * scale).round() as u32).max(1), ((h as f32 * scale).round() as u32).max(1))
}

/// Width / height of the output, and whether it is portrait. For the scene
/// wiring's `aspect` / `orientation` sources.
pub fn output_aspect(width: u32, height: u32) -> (f32, bool) {
    let aspect = width as f32 / height.max(1) as f32;
    (aspect, aspect < 1.0)
}

pub(super) fn scene_size(w: u32, h: u32, scale: f32) -> (u32, u32) {
    let sw = ((w as f32 * scale).round() as u32).max(16);
    let sh = ((h as f32 * scale).round() as u32).max(16);
    (sw, sh)
}

/// `--audio` wins; otherwise play the bundle's own decoded audio
/// (`manifest.audio.file`, relative to the bundle).
pub(super) fn find_audio(analysis: &Analysis, explicit: Option<PathBuf>) -> Option<PathBuf> {
    if explicit.is_some() {
        return explicit;
    }
    let audio = analysis.manifest.audio.as_ref()?;
    let path = analysis.dir.join(&audio.file);
    if path.is_file() {
        Some(path)
    } else {
        eprintln!("warning: bundle audio {} not found", path.display());
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn portrait_output_fits_a_1080p_monitor() {
        let (w, h) = super::fit_within(1080, 1920, 1728, 972);
        assert_eq!(h, 972);
        assert!((w as f32 / h as f32 - 0.5625).abs() < 0.01);
        assert_eq!(super::fit_within(1280, 720, 1728, 972), (1280, 720));
        assert!(super::output_aspect(1080, 1920).1);
    }

    #[test]
    fn contain_rect_letterboxes_16_9_into_a_narrower_area() {
        // 1920x1080 window with a 370 px panel on the left: 1550x1080 free.
        let r = super::contain_rect([370.0, 0.0, 1550.0, 1080.0], 16.0 / 9.0);
        // Full width, shorter height, centred vertically (bars top/bottom).
        assert_eq!(r, [370.0, 104.0, 1550.0, 872.0]);
    }

    #[test]
    fn contain_rect_pillarboxes_portrait_into_landscape() {
        let r = super::contain_rect([0.0, 0.0, 1600.0, 900.0], 9.0 / 16.0);
        // Full height, narrow width, centred horizontally (bars left/right).
        assert_eq!(r, [547.0, 0.0, 506.0, 900.0]);
    }

    #[test]
    fn contain_rect_same_aspect_fills_and_clamp_keeps_inside() {
        assert_eq!(super::contain_rect([10.0, 20.0, 160.0, 90.0], 16.0 / 9.0), [10.0, 20.0, 160.0, 90.0]);
        assert_eq!(super::clamp_area([100.0, -5.0, 2000.0, 500.0], 800.0, 400.0), [100.0, 0.0, 700.0, 400.0]);
    }
}
