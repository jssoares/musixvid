//! The one simulation clock.
//!
//! The simulation (scene evaluation, smoothing, particle physics, spawn
//! randomness) never looks at the wall clock. It advances in FIXED steps of
//! `SUBSTEP` seconds of *music time*, on a grid: step `n` simulates the music
//! at `t = n * SUBSTEP`. Each frame we run the steps between the last one we
//! simulated and the current playback time. So the same music gives the same
//! steps whatever the frame rate, which is what a deterministic video export
//! needs (and what `tests/determinism.rs` checks).
//!
//! While paused the music time stands still, but the visuals should keep
//! moving (handy for editing). Those "idle" steps follow the wall clock and
//! are not deterministic; they never touch the music grid.

/// Length of one simulation step in seconds (120 steps per second).
pub const SUBSTEP: f64 = 1.0 / 120.0;

/// Never simulate more than this many steps in one frame (= 1/20 s). If we
/// fall further behind (window drag, slow frame), the rest is skipped instead
/// of spawning a flood of particles all at once.
pub const MAX_SUBSTEPS: usize = 6;

/// Longest frame time we accept from the wall clock, in seconds.
pub const MAX_DT: f64 = 1.0 / 20.0;

/// Clamp a wall-clock frame time to `0..=MAX_DT`. The first frame (which
/// includes startup), window drags and shader reloads can report huge gaps.
pub fn clamp_dt(dt: f64) -> f64 {
    if dt.is_finite() { dt.clamp(0.0, MAX_DT) } else { 0.0 }
}

/// One fixed simulation step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Substep {
    /// Music time of this step.
    pub t: f64,
    /// Seconds this step simulates (always `SUBSTEP`).
    pub dt: f32,
    /// Seed for this step's randomness: the grid index while playing, so it
    /// depends only on the music time, never on how many frames were drawn.
    pub seed: u32,
    pub playing: bool,
}

pub struct SimClock {
    /// Grid index of the last simulated step.
    last: i64,
    /// Paused: wall time not yet turned into idle steps.
    idle_acc: f64,
    idle_count: u32,
}

impl SimClock {
    /// A clock whose last simulated step is the one at (or just before) `t`.
    pub fn new(t: f64) -> SimClock {
        SimClock { last: grid_index(t), idle_acc: 0.0, idle_count: 0 }
    }

    /// Jump to `t` (seek or restart): the next step continues from there.
    pub fn seek(&mut self, t: f64) {
        *self = SimClock::new(t);
    }

    /// Music time of the last simulated step.
    pub fn time(&self) -> f64 {
        self.last as f64 * SUBSTEP
    }

    /// The steps to simulate this frame. `t` is the playback time,
    /// `wall_dt` the (unclamped) wall time since the last frame.
    pub fn advance(&mut self, t: f64, playing: bool, wall_dt: f64) -> Vec<Substep> {
        if !playing {
            return self.idle(wall_dt);
        }
        self.idle_acc = 0.0;
        let target = grid_index(t);
        if target < self.last {
            // Time went backwards without a seek (audio resync): start over there.
            self.last = target;
            return Vec::new();
        }
        // Behind by more than the cap: skip the oldest steps.
        let first = (self.last + 1).max(target - MAX_SUBSTEPS as i64 + 1);
        self.last = target;
        (first..=target)
            .map(|n| Substep { t: n as f64 * SUBSTEP, dt: SUBSTEP as f32, seed: n as u32, playing: true })
            .collect()
    }

    /// Paused: keep the particles moving at the last simulated music time.
    fn idle(&mut self, wall_dt: f64) -> Vec<Substep> {
        self.idle_acc += clamp_dt(wall_dt);
        let n = ((self.idle_acc / SUBSTEP) as usize).min(MAX_SUBSTEPS);
        self.idle_acc = (self.idle_acc - n as f64 * SUBSTEP).max(0.0);
        let t = self.time();
        (0..n)
            .map(|_| {
                self.idle_count = self.idle_count.wrapping_add(1);
                // Seeds far away from the playing ones, so idle bursts differ.
                Substep { t, dt: SUBSTEP as f32, seed: 0x8000_0000 | self.idle_count, playing: false }
            })
            .collect()
    }
}

/// Index of the last grid step at or before `t`. The tiny epsilon keeps
/// `n * SUBSTEP` itself from rounding down to `n - 1`.
pub fn grid_index(t: f64) -> i64 {
    (t.max(0.0) / SUBSTEP + 1e-6).floor() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dt_is_clamped() {
        assert_eq!(clamp_dt(5.0), MAX_DT);
        assert_eq!(clamp_dt(-1.0), 0.0);
        assert_eq!(clamp_dt(f64::NAN), 0.0);
        assert_eq!(clamp_dt(0.01), 0.01);
    }

    /// Stepping at 30 fps and at 144 fps visits exactly the same steps.
    #[test]
    fn steps_do_not_depend_on_frame_rate() {
        let run = |fps: f64| {
            let mut clock = SimClock::new(0.0);
            let mut steps = Vec::new();
            for f in 1..=(2.0 * fps) as usize {
                steps.extend(clock.advance(f as f64 / fps, true, 1.0 / fps));
            }
            steps
        };
        let (a, b) = (run(30.0), run(144.0));
        assert_eq!(a.len(), 240);
        assert_eq!(a, b);
        assert!(a.windows(2).all(|w| w[1].seed == w[0].seed + 1));
    }

    #[test]
    fn a_long_frame_is_capped() {
        let mut clock = SimClock::new(0.0);
        let steps = clock.advance(3.0, true, 3.0);
        assert_eq!(steps.len(), MAX_SUBSTEPS);
        assert!((steps.last().unwrap().t - 3.0).abs() < 1e-9);
        // Paused: a huge wall gap still gives at most the cap, at a fixed time.
        let idle = clock.advance(3.0, false, 10.0);
        assert!(idle.len() <= MAX_SUBSTEPS && idle.iter().all(|s| s.t == clock.time() && !s.playing));
    }

    #[test]
    fn seek_restarts_the_grid() {
        let mut clock = SimClock::new(0.0);
        clock.advance(1.0, true, 0.05);
        clock.seek(10.0);
        let steps = clock.advance(10.0 + 2.0 * SUBSTEP, true, 0.016);
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].seed, 1201);
        // Seeking back works too.
        clock.seek(0.0);
        assert_eq!(clock.time(), 0.0);
        assert_eq!(clock.advance(SUBSTEP, true, 0.016).len(), 1);
    }
}
