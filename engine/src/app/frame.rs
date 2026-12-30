//! One frame: clock -> FrameContext -> SceneState -> GPU passes ->
//! present; plus the overlay/inspector/marker data each frame shows.

// `use super::*` pulls in everything app/mod.rs imports, so each file
// here can name Engine, Gpu, SceneState, ... without repeating the list.
use super::*;

/// Scene look + post effects -> the tonemap pass's uniform. `exposure_trim`
/// and `bloom_trim` are the overlay sliders, `time` in seconds.
pub fn tonemap_params(state: &SceneState, exposure_trim: f32, bloom_trim: f32, time: f32, aspect: f32) -> TonemapParams {
    let post = &state.post;
    // Shake: a smooth wobble from a few unrelated sines, so it never repeats
    // visibly. `shake` 1 = up to 2% of the screen.
    let amount = post.shake.max(0.0) * 0.02;
    let shake = [
        amount * ((time * 23.0).sin() * 0.6 + (time * 37.3 + 1.0).sin() * 0.4),
        amount * ((time * 29.1 + 2.0).sin() * 0.6 + (time * 41.7 + 3.0).sin() * 0.4),
    ];
    let [dark, mid, high] = state.palette;
    TonemapParams {
        exposure: state.render.exposure.max(0.0) * exposure_trim,
        bloom_intensity: state.render.bloom_intensity.max(0.0) * bloom_trim,
        encode_srgb: 0.0, // set per output by Tonemap::encode
        time,
        vignette: post.vignette.max(0.0),
        chromatic: post.chromatic.max(0.0),
        grain: post.grain.max(0.0),
        palette_mix: PALETTE_MIX,
        shake,
        aspect,
        _pad: 0.0,
        palette: [[dark[0], dark[1], dark[2], 0.0], [mid[0], mid[1], mid[2], 0.0], [high[0], high[1], high[2], 0.0]],
    }
}

impl Engine {
    pub(super) fn frame(&mut self) {
        let now = Instant::now();
        // Clamped: the first frame (startup), window drags, saves and shader
        // reloads can report huge gaps.
        let dt = clamp_dt((now - self.last_frame).as_secs_f64());
        self.last_frame = now;
        if self.quality.fps_cap > 0 {
            let period = Duration::from_secs_f64(1.0 / self.quality.fps_cap as f64);
            // Schedule from the previous target (not from `now`) so the
            // average rate is exact; resync if we fell far behind.
            self.next_frame = (self.next_frame + period).max(now - period);
        }
        self.update_stats(now);

        if self.shaders.changed() {
            self.reload_shaders();
        }
        // Dropped files, the file chooser and a finished analysis.
        self.poll_open_track();

        // 1. music -> scene state. A changed scene file is re-parsed; if it
        // fails, the previous scene keeps running and the overlay shows why.
        if self.watcher.poll().is_some() {
            // Never silently throw away unsaved panel edits: ask instead.
            let insp = &mut self.overlay.inspector;
            match on_disk_change(insp.dirty.len() + insp.lists.len()) {
                DiskChange::Reload => self.rebuild_runtime(),
                DiskChange::Ask(_) => insp.disk_changed = true,
            }
        }
        self.playback.update(dt);
        // The playback jumped back on its own (silent mode loops): start over.
        if self.playback.time() + 0.5 < self.sim.time() {
            self.reset_simulation();
        }
        let (aspect, _) = output_aspect(self.scene.width, self.scene.height);
        // Sink masses arrive a frame or two late, depending on timing. Live
        // mode uses the newest we have (close to repeatable); deterministic
        // mode ignores them (exactly repeatable).
        if let Some(weights) = self.mass.poll(&self.gpu.device)
            && !self.deterministic
        {
            self.runtime.set_sink_weights(&weights);
        }
        if let Some(eaten) = self.eaten.poll(&self.gpu.device)
            && !self.deterministic
        {
            self.runtime.add_sink_eaten(&eaten);
        }

        // The inspector's copy of the scene (taken here, before the GPU
        // borrows below; its live numbers are at most one frame old).
        let inspector = self.inspector_data();

        // 2. run the fixed simulation steps up to the playback time. Each
        // step evaluates the scene, packs it and runs the particle update on
        // the GPU (one submit each, so each sees its own params).
        let device = &self.gpu.device;
        let queue = &self.gpu.queue;
        let steps = self.sim.advance(self.playback.time(), self.playback.is_playing(), dt);
        for (i, step) in steps.iter().enumerate() {
            let ctx = self.frame_builder.build(&self.analysis, step.t, step.dt, step.playing);
            let state = self.runtime.evaluate(&ctx, aspect);
            let (mut params, _) = self.packer.pack(&state, step.dt, aspect, step.seed, self.particles.count);
            params.gravity[3] = 0.05 * REFERENCE_PARTICLES / self.particles.count as f32;
            params.resolution = [self.scene.width as f32, self.scene.height as f32];
            self.particles.write_params(queue, &params);
            self.particles.write_formations(queue, &self.packer.formations);
            let fluid = crate::fluid::pack(&state, self.particles.fluid_cells(), self.particles.count);
            self.particles.write_fluid(queue, fluid);
            self.particles.reset_counters(queue);
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("step") });
            self.particles.encode_update(&mut encoder);
            let last = i + 1 == steps.len();
            if last {
                self.particles.copy_mass(&mut encoder, &mut self.mass, self.packer.slot_keys());
                self.particles.copy_eaten(&mut encoder, &mut self.eaten, self.packer.slot_keys());
            }
            queue.submit([encoder.finish()]);
            if last {
                self.mass.after_submit();
                self.eaten.after_submit();
            }
            self.last_ctx = ctx;
            self.last_state = state;
            // Still an exact replay of the song if this step follows the
            // last one with the music playing; then keep a checkpoint now
            // and then, so a later seek back here is quick.
            let n = step.seed as i64;
            self.clean_step = match self.clean_step {
                Some(prev) if step.playing && n == prev + 1 => Some(n),
                _ => None,
            };
            if self.clean_step.is_some() && self.checkpoints.wants(n) {
                let copy = CpuSim { runtime: self.runtime.clone(), frames: self.frame_builder.clone(), step: n };
                self.checkpoints.add(copy);
            }
        }
        let state = self.last_state.clone();
        // The user's camera (if they steered) wins over the authored one.
        let camera = self.fly.camera(camera_from_state(&state), dt as f32, aspect);
        let depth = depth_from_state(&state);

        // 3. record the drawing. A command encoder collects commands; nothing
        // runs on the GPU until the finished buffer is submitted to the queue.
        let mut view = ViewUniform::new(&camera, &depth, aspect);
        lattice::add_cores(&mut view, state.lattice.as_ref(), &state.sinks);
        self.particles.write_view(queue, &view);
        let time = self.last_ctx.t as f32;
        let lattice = state.lattice.as_ref().map(|l| lattice::pack(l, &state.sinks, &camera, aspect, time));
        self.lattice.write(queue, lattice.as_ref(), &view);
        self.lattice.haze.write(queue, crate::haze::pack(state.container.as_ref(), &camera, aspect).as_ref());
        self.bodies.write(queue, &state.bodies, &view, aspect, time);
        self.bloom.set_threshold(queue, state.render.bloom_threshold);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
        self.layers.prepare(&crate::layer::LayerCtx { queue, state: &state, aspect, height: self.scene.height });
        self.particles.encode_draw(&mut encoder, &self.scene.view, state.render.background, &self.lattice, &self.layers, &self.bodies);
        self.bloom.encode(&mut encoder);

        // 4. each output tonemaps the shared scene into its own swapchain.
        let tonemap = tonemap_params(&state, self.exposure, self.bloom_intensity, time, aspect);
        let mut frames = Vec::new();
        let mut extra_buffers = Vec::new();
        let mut overlay_data = self.overlay_data();
        // Timeline event marks follow the scene's spawners (rebuilt on edits).
        if self.overlay.visible && self.overlay.timeline.marks_gen != Some(self.runtime.generation()) {
            let marks = self.runtime.spawn_marks();
            self.overlay.timeline.set_marks(self.runtime.generation(), marks);
        }
        overlay_data.inspector = inspector;
        overlay_data.markers = self.markers(&state, &camera, aspect);
        overlay_data.manual_camera = self.fly.is_manual();
        self.last_markers.clone_from(&overlay_data.markers);
        overlay_data.centre = camera.target.to_array();
        for (i, output) in self.outputs.iter_mut().enumerate() {
            let Some(frame) = output.acquire(device) else { continue };
            let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
            // With the overlay open, show the scene beside the side panel
            // (letterboxed) instead of under it. Only where it is shown
            // changes; the scene itself renders exactly as before.
            let viewport = match self.overlay.scene_area {
                Some(area) if i == 0 && self.overlay.visible => {
                    // The area is from last frame; keep it inside the window
                    // in case it was resized since (wgpu rejects viewports
                    // outside the target).
                    let (ww, wh) = output.size();
                    let area = clamp_area(area, ww as f32, wh as f32);
                    Some(contain_rect(area, self.scene.width as f32 / self.scene.height.max(1) as f32))
                }
                _ => None,
            };
            output.tonemap.encode(queue, &mut encoder, &view, tonemap, viewport);
            if i == 0 {
                extra_buffers = self.overlay.draw(
                    device,
                    queue,
                    &mut encoder,
                    &output.window,
                    &view,
                    output.size(),
                    &mut overlay_data,
                );
            }
            frames.push((i, frame));
        }
        queue.submit(extra_buffers.into_iter().chain([encoder.finish()]));
        for (i, frame) in frames {
            // On Wayland this also throttles redraws to the compositor's
            // refresh; skip it when uncapped so we can measure headroom.
            if self.quality.fps_cap > 0 {
                self.outputs[i].window.pre_present_notify();
            }
            queue.present(frame);
        }

        // 5. apply anything changed in the overlay.
        if let Some(t) = overlay_data.seek_to {
            self.seek(t);
        }
        if overlay_data.toggle_play {
            if self.playback.finished() {
                self.seek(0.0);
            }
            self.playback.toggle();
        }
        if (overlay_data.reload_scene || overlay_data.inspector.revert) && self.watcher.reload().is_some() {
            self.rebuild_runtime();
        } else if !overlay_data.inspector.changed
            && let Some(scene) = overlay_data.inspector.scene.take()
        {
            // Unchanged: keep the copy for next frame (see `inspector_data`).
            self.insp_cache = Some((self.runtime.generation(), scene));
        } else if overlay_data.inspector.changed
            && let Some(scene) = overlay_data.inspector.scene.take()
        {
            // Live edit: swap in the edited copy (state is kept; a bad edit
            // is refused and the running scene stays as it was).
            match self.runtime.replace_scene(scene) {
                Ok(()) => {
                    self.overlay.inspector.accept();
                    // The song's history would now go differently: forget
                    // the saved copies (the next seek replays from the start).
                    self.checkpoints.clear();
                    self.clean_step = None;
                }
                Err(e) => self.overlay.inspector.reject(e.to_string()),
            }
        }
        if overlay_data.inspector.release_view {
            self.fly.release();
        }
        if overlay_data.inspector.save {
            self.save_scene();
        }
        self.apply_track_panel(&overlay_data.track);
        self.exposure = overlay_data.exposure;
        self.bloom_intensity = overlay_data.bloom_intensity;
        if overlay_data.preset != self.preset {
            self.preset = overlay_data.preset;
            self.apply_quality(PRESETS[self.preset].clone());
        } else if overlay_data.quality.fps_cap != self.quality.fps_cap {
            self.quality.fps_cap = overlay_data.quality.fps_cap;
        }
    }

    /// Frame pacing: ask for the next redraw now, or sleep until it's due.
    pub(super) fn schedule_next_frame(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        if self.quality.fps_cap == 0 || now >= self.next_frame {
            for o in &self.outputs {
                o.window.request_redraw();
            }
            event_loop.set_control_flow(ControlFlow::Poll);
        } else {
            event_loop.set_control_flow(ControlFlow::WaitUntil(self.next_frame));
        }
    }

    pub(super) fn overlay_data(&self) -> OverlayData {
        OverlayData {
            fps: self.stats.fps,
            frame_ms: self.stats.frame_ms,
            time_s: self.playback.time(),
            duration_s: self.analysis.duration_s(),
            playing: self.playback.is_playing(),
            has_audio: self.playback.has_audio(),
            section: self.last_ctx.section_label.clone(),
            beat_phase: self.last_ctx.beat_phase,
            scene_size: (self.scene.width, self.scene.height),
            gpu_name: self.gpu.adapter.get_info().name,
            preset: self.preset,
            quality: self.quality.clone(),
            exposure: self.exposure,
            bloom_intensity: self.bloom_intensity,
            scene_path: self.watcher.path().display().to_string(),
            scene_error: self.watcher.error().map(str::to_string).or_else(|| self.runtime_error.clone()),
            scene_warnings: self
                .watcher
                .warnings()
                .iter()
                .map(|w| w.to_string())
                // Spawned things that did not fit in the GPU lists this frame.
                .chain((self.runtime.dropped() > 0).then(|| {
                    format!("spawners: {} instance(s) dropped (GPU limits: 8 sinks, 32 emitters, 8 vortices, 48 bodies)", self.runtime.dropped())
                }))
                .collect(),
            reload_scene: false,
            inspector: InspectorData::default(),
            markers: Vec::new(),
            centre: [0.0; 3],
            manual_camera: false,
            track: self.track_panel(),
            seek_to: None,
            toggle_play: false,
        }
    }

    pub(super) fn markers(&self, state: &SceneState, camera: &crate::camera::Camera, aspect: f32) -> Vec<Marker> {
        if !self.overlay.visible {
            return Vec::new();
        }
        let window = &self.outputs[0].window;
        let rect = self.scene_rect(aspect);
        let scale = window.scale_factor() as f32;
        let vp = camera.view_proj(aspect);
        let mut things: Vec<(Thing, glam::Vec3)> = Vec::new();
        // Spawned instances come after the fixed things in each list; they
        // pick as their spawner (see `cards::thing_at`).
        let scene = self.runtime.scene();
        things.extend(state.sinks.iter().enumerate().filter(|(_, s)| !s.is_pull()).filter_map(|(i, s)| Some((thing_at(scene, "sinks", i, &s.key)?, s.pos))));
        things.extend(state.emitters.iter().enumerate().filter_map(|(i, e)| Some((thing_at(scene, "emitters", i, "")?, e.pos))));
        things.extend(state.vortices.iter().enumerate().filter_map(|(i, v)| Some((thing_at(scene, "vortices", i, "")?, v.pos))));
        if let Some(l) = &state.lattice {
            things.push((Thing::Grid, l.pos));
        }
        things
            .into_iter()
            .filter_map(|(thing, p)| {
                let [x, y] = project_to_screen(vp, p, [rect[2], rect[3]])?;
                // Physical pixels -> egui points.
                Some(Marker { thing, pos: [(rect[0] + x) / scale, (rect[1] + y) / scale] })
            })
            .collect()
    }

    /// Inspector input: a copy of the running scene (only while the overlay
    /// is shown) plus the names a binding may use.
    pub(super) fn inspector_data(&mut self) -> InspectorData {
        if !self.overlay.visible {
            self.insp_cache = None;
            return InspectorData::default();
        }
        // WHY the cache: copying the whole scene every frame is wasteful;
        // reuse last frame's copy unless the scene has changed since
        // (the runtime bumps `generation` on every swap).
        let scene = match self.insp_cache.take() {
            Some((generation, mut copy)) if generation == self.runtime.generation() => {
                self.runtime.copy_live_values(&mut copy);
                copy
            }
            _ => self.runtime.scene().clone(),
        };
        let names = self.runtime.names();
        let mut signals: Vec<String> = names.signals.iter().cloned().collect();
        signals.extend(scene.signals.iter().map(|(n, _)| n.clone()));
        signals.sort();
        signals.dedup();
        let mut voices: Vec<String> = names.voices.iter().cloned().collect();
        voices.sort();
        InspectorData { scene: Some(scene), signals, voices, sounds: names.sounds.clone(), changed: false, revert: false, save: false, release_view: false, path: Some(self.watcher.path().to_path_buf()) }
    }
}
