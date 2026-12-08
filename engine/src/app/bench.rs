//! Frame-time statistics and the `--bench` mode that cycles every
//! quality preset.

// `use super::*` pulls in everything app/mod.rs imports, so each file
// here can name Engine, Gpu, SceneState, ... without repeating the list.
use super::*;

/// Rolling frame-time statistics for the overlay.
pub(super) struct FrameStats {
    pub(super) window_start: Instant,
    pub(super) frames: u32,
    pub(super) fps: f32,
    pub(super) frame_ms: f32,
}

/// Benchmark bookkeeping: cycles through every preset.
pub(super) struct Bench {
    pub(super) secs: f64,
    pub(super) preset: usize,
    pub(super) started: Instant,
    pub(super) frames: u32,
    pub(super) results: Vec<(String, f64)>,
}

impl Engine {
    pub(super) fn update_stats(&mut self, now: Instant) {
        self.stats.frames += 1;
        let elapsed = (now - self.stats.window_start).as_secs_f32();
        if elapsed >= 0.5 {
            self.stats.fps = self.stats.frames as f32 / elapsed;
            self.stats.frame_ms = 1000.0 * elapsed / self.stats.frames as f32;
            self.stats.frames = 0;
            self.stats.window_start = now;
        }
        if let Some(b) = &mut self.bench {
            b.frames += 1;
        }
    }

    /// Advance the benchmark; returns true when it is finished.
    pub(super) fn bench_step(&mut self) -> bool {
        let Some(b) = &mut self.bench else { return false };
        let elapsed = b.started.elapsed().as_secs_f64();
        if elapsed < b.secs {
            return false;
        }
        let fps = b.frames as f64 / elapsed;
        let name = PRESETS[b.preset].name.to_string();
        println!(
            "bench: {:<9} {:>7.1} fps  {:>6.2} ms  (scene {}x{}, {} particles)",
            name,
            fps,
            1000.0 / fps,
            self.scene.width,
            self.scene.height,
            self.particles.count
        );
        b.results.push((name, fps));
        b.preset += 1;
        if b.preset >= PRESETS.len() {
            return true;
        }
        let next = b.preset;
        b.frames = 0;
        b.started = Instant::now();
        self.preset = next;
        let mut q = PRESETS[next].clone();
        q.fps_cap = 0;
        self.apply_quality(q);
        false
    }
}
