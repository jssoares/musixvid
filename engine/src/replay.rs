//! Replaying the song on the CPU only, for seeking.
//!
//! Spawned black holes have a history: they drift when other wells pull on
//! them, they swallow each other and grow. That history lives in the
//! `SceneRuntime` and only builds up by stepping through the song. So when
//! you seek, we step the runtime from the start (or from a saved copy, a
//! "checkpoint") up to the new time, exactly like normal playback does,
//! but without any GPU work: no particles, no drawing. That is quick, and
//! the holes end up where they would have been.

use crate::analysis::Analysis;
use crate::frame::{FrameBuilder, FrameContext};
use crate::scene_file::{SceneRuntime, SceneState, clear_state};
use crate::sim_clock::SUBSTEP;

/// Save a checkpoint every this many steps (10 s of music).
pub const CHECKPOINT_EVERY: i64 = (10.0 / SUBSTEP) as i64;

/// Keep at most this many checkpoints (100 x 10 s = about 16 minutes of
/// music). Each one is roughly 1 MB, so this caps them near 100 MB. Past
/// the last one a seek replays from there, which is just slower.
pub const MAX_CHECKPOINTS: usize = 100;

/// Everything the CPU side of the simulation remembers between steps.
#[derive(Clone)]
pub struct CpuSim {
    pub runtime: SceneRuntime,
    pub frames: FrameBuilder,
    /// Grid index of the last step simulated (0 = nothing yet, like a
    /// fresh `SimClock`).
    pub step: i64,
}

impl CpuSim {
    /// A fresh start at time 0: the runtime's scene with all smoother and
    /// envelope memory wiped, as if just loaded from its file.
    pub fn fresh(runtime: &SceneRuntime, analysis: &Analysis) -> Result<CpuSim, crate::scene_file::SceneErrors> {
        let mut scene = runtime.scene().clone();
        clear_state(&mut scene);
        let runtime = SceneRuntime::new(scene, analysis)?;
        Ok(CpuSim { runtime, frames: FrameBuilder::default(), step: 0 })
    }

    /// Simulate the music grid step `step` (at `step * SUBSTEP` seconds).
    /// The same CPU work normal playback and offline rendering do each step.
    pub fn step_at(&mut self, analysis: &Analysis, step: i64, aspect: f32) -> (FrameContext, SceneState) {
        let ctx = self.frames.build(analysis, step as f64 * SUBSTEP, SUBSTEP as f32, true);
        let state = self.runtime.evaluate(&ctx, aspect);
        self.step = step;
        (ctx, state)
    }

    /// Step on until grid step `to` (nothing happens if we are already
    /// there). Every `CHECKPOINT_EVERY` steps a copy is added to
    /// `checkpoints` (when given). Returns the last step's context and state.
    pub fn run_to(
        &mut self,
        analysis: &Analysis,
        to: i64,
        aspect: f32,
        mut checkpoints: Option<&mut Checkpoints>,
    ) -> Option<(FrameContext, SceneState)> {
        let mut last = None;
        while self.step < to {
            last = Some(self.step_at(analysis, self.step + 1, aspect));
            if let Some(c) = checkpoints.as_deref_mut()
                && c.wants(self.step)
            {
                c.add(self.clone());
            }
        }
        last
    }
}

/// Saved copies of the CPU simulation, every 10 s of music, so a seek only
/// has to replay a few seconds. Only valid for one scene and one track.
#[derive(Default)]
pub struct Checkpoints {
    /// Sorted by step.
    list: Vec<CpuSim>,
}

impl Checkpoints {
    /// Forget them all (new scene, new track, or an edit changed things).
    pub fn clear(&mut self) {
        self.list.clear();
    }

    /// Should a copy be kept after grid step `step`? Yes on every
    /// checkpoint step we don't have yet (while there is room). Asked before
    /// copying, because copying every step would be slow.
    pub fn wants(&self, step: i64) -> bool {
        step > 0
            && step % CHECKPOINT_EVERY == 0
            && self.list.len() < MAX_CHECKPOINTS
            && self.list.binary_search_by_key(&step, |c| c.step).is_err()
    }

    /// Keep this copy (call `wants` first).
    pub fn add(&mut self, sim: CpuSim) {
        // Normally new ones come at the end; after a seek back they may not.
        if let Err(i) = self.list.binary_search_by_key(&sim.step, |c| c.step) {
            self.list.insert(i, sim);
        }
    }

    /// A copy of the latest checkpoint at or before grid step `step`.
    pub fn before(&self, step: i64) -> Option<CpuSim> {
        self.list.iter().rev().find(|c| c.step <= step).cloned()
    }
}
