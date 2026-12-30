//! Scene file actions: save (with the conflict check), seek, reset and
//! rebuild of the runtime after the file changes.

// `use super::*` pulls in everything app/mod.rs imports, so each file
// here can name Engine, Gpu, SceneState, ... without repeating the list.
use super::*;

impl Engine {
    /// Write the inspector's edits into the scene file, in place (only the
    /// edited values change; comments and layout stay).
    pub(super) fn save_scene(&mut self) {
        let path = self.watcher.path().to_path_buf();
        let result = std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|text| {
                let dirty: Vec<_> = self.overlay.inspector.dirty.values().cloned().collect();
                save_scene_text(&text, self.runtime.scene(), &dirty, &self.overlay.inspector.lists)
            })
            .and_then(|(out, skipped)| {
                // The first save keeps the file as it was as the scene's
                // original (what Reset goes back to); later saves leave it.
                let before = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
                if crate::scene_file::reset::keep_original(&path, &before).map_err(|e| format!("cannot keep the original: {e}"))? {
                    println!("kept the original: {}", crate::scene_file::reset::original_path(&path).display());
                }
                // Tell the watcher first, so our own write isn't taken for a hand edit.
                self.watcher.mark_saved(out.clone());
                // Re-parses `out` first (refuses broken output), then writes
                // via a temp file + rename, so the file is never half-written.
                write_checked(&path, &out)?;
                Ok(skipped)
            });
        // Added or removed things shift every index path, so load the saved
        // file again to get fresh ones (the next save then lines up).
        let structural = !self.overlay.inspector.lists.is_empty();
        match result {
            Ok(skipped) => {
                println!("scene saved: {}", path.display());
                self.overlay.inspector.saved(skipped);
                if structural && self.watcher.reload().is_some() {
                    self.rebuild_runtime();
                }
            }
            Err(e) => self.overlay.inspector.message = Some(format!("save failed: {e}")),
        }
    }

    /// Jump the music to `t` (clamped to the track) and restart the
    /// simulation there.
    pub(super) fn seek(&mut self, t: f64) {
        if let Err(e) = self.playback.seek(t) {
            eprintln!("seek failed: {e:#}");
        }
        self.reset_simulation();
    }

    /// Start the simulation again at the playback time. The scene side
    /// (spawned holes and their drift, merges and growth, smoothers,
    /// envelopes, camera follow) is replayed on the CPU from the start of
    /// the song, or from the nearest saved checkpoint before the seek time,
    /// up to the new time, so it is just as if the song had played there
    /// (see replay.rs). Uses the runtime's current scene, so live edits are
    /// kept.
    ///
    /// What is NOT replayed: the particles (they live on the GPU) start
    /// empty and fill up again; and how much matter each well held (read
    /// back from the particles) starts at zero.
    /// (Card edits don't reset anything: see `SceneRuntime::replace_scene`.)
    pub(super) fn reset_simulation(&mut self) {
        let t = self.playback.time();
        self.sim.seek(t);
        let target = grid_index(t);
        self.packer = ScenePacker::default();
        let start = match self.checkpoints.before(target) {
            Some(copy) => Ok(copy),
            None => CpuSim::fresh(&self.runtime, &self.analysis),
        };
        match start {
            Ok(mut sim) => {
                let (aspect, _) = output_aspect(self.scene.width, self.scene.height);
                // (The next frame's steps give the state to draw.)
                sim.run_to(&self.analysis, target, aspect, Some(&mut self.checkpoints));
                self.clean_step = Some(sim.step);
                self.runtime = sim.runtime;
                self.frame_builder = sim.frames;
            }
            Err(e) => self.runtime_error = Some(e.to_string()),
        }
        let mut encoder =
            self.gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("seek") });
        self.particles.clear(&mut encoder);
        self.gpu.queue.submit([encoder.finish()]);
    }

    /// A new scene was loaded: build its runtime. If that fails (e.g. it
    /// needs something this bundle lacks) keep the old one.
    pub(super) fn rebuild_runtime(&mut self) {
        match SceneRuntime::new(self.watcher.scene().clone(), &self.analysis) {
            Ok(runtime) => {
                self.runtime = runtime;
                self.runtime_error = None;
                // Starting afresh at time 0 (the clock is not moved, as
                // before); saved copies belong to the old scene.
                self.checkpoints.clear();
                self.clean_step = None;
                // Fresh from the file: no live edits any more.
                self.overlay.inspector.clear();
                // Forget the cards' copy of the old scene so they show the
                // values from the file (the new runtime's generation is new
                // too, so this is belt and braces).
                self.insp_cache = None;
                // The file may have fewer things now: close the open card
                // if what it shows is gone.
                self.overlay.cards.close_if_gone(self.runtime.scene());
                println!("scene reloaded: {}", self.watcher.path().display());
            }
            Err(e) => self.runtime_error = Some(e.to_string()),
        }
    }
}
