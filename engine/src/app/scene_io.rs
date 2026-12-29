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

    /// Start the simulation afresh at the playback time. Particles are
    /// cleared; spawner instances come back by themselves (they are a pure
    /// function of time); smoothers, envelopes and camera follow are RESET
    /// (not warmed up by a pre-roll), so they settle again over their time
    /// constants. Rebuilding from the runtime's current scene keeps live edits.
    ///
    /// Known limit: what happened to spawned holes while the song played
    /// (being pulled around by other wells, swallowing each other, growing)
    /// is not replayed. After a seek, every hole that should be alive at that
    /// time is back at its own path and full size, even one that was
    /// swallowed before that point in normal playback. Playing on from the
    /// seek point, the wells pull and swallow each other again as usual.
    /// (Card edits don't reset anything: see `SceneRuntime::replace_scene`.)
    pub(super) fn reset_simulation(&mut self) {
        self.sim.seek(self.playback.time());
        self.frame_builder = FrameBuilder::default();
        self.packer = ScenePacker::default();
        match SceneRuntime::new(self.runtime.scene().clone(), &self.analysis) {
            Ok(runtime) => self.runtime = runtime,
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
