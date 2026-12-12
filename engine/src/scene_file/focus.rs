//! The `focus.*` sources ("where is the action?") and the `camera.follow`
//! maths that uses them.
//!
//! Focus is measured from the entities' values at the END of a frame and
//! read by values in the NEXT frame. That one-frame lag avoids a cycle:
//! an entity bound to `focus.x` would otherwise depend on itself.

use glam::Vec3;

use super::state::{BodyState, Burst, EmitterState, SinkState, VortexState};

/// The scene origin always counts a little, so an empty scene has a focus.
pub const ORIGIN_WEIGHT: f32 = 0.05;
/// Emitter rates are particles/second (hundreds); divide to make them
/// comparable with sink/vortex strengths (around 1).
const RATE_UNIT: f32 = 500.0;
/// Same idea for burst particle counts.
const BURST_UNIT: f32 = 100.0;
/// Burst marks fade with this half-life (seconds).
const BURST_HALF_LIFE: f32 = 0.6;
/// `activity` is the total weight over its recent peak; the peak falls back
/// with this half-life so a quiet song still gets a full 0..1 range.
const PEAK_HALF_LIFE: f32 = 20.0;
/// The peak never drops below this, so near-silence stays near 0.
const PEAK_FLOOR: f32 = 0.5;
/// Smoothing time constant for `activity`, seconds.
const ACTIVITY_SMOOTH: f32 = 0.4;
/// Extra room around the focus region when framing it (1.25 = 25% margin).
pub const FRAME_MARGIN: f32 = 1.25;

/// Weighted centre and weighted RMS radius of `points` (position, weight),
/// with the origin added at `ORIGIN_WEIGHT`. Returns (centre, spread, total
/// weight of `points` alone).
pub fn weighted_focus(points: &[(Vec3, f32)]) -> (Vec3, f32, f32) {
    let total: f32 = points.iter().map(|(_, w)| w.max(0.0)).sum();
    // Origin contributes weight but no position (it is at zero).
    let all = total + ORIGIN_WEIGHT;
    let centre = points.iter().map(|(p, w)| *p * w.max(0.0)).sum::<Vec3>() / all;
    let var = points.iter().map(|(p, w)| (*p - centre).length_squared() * w.max(0.0)).sum::<f32>()
        + centre.length_squared() * ORIGIN_WEIGHT;
    (centre, (var / all).sqrt(), total)
}

/// Exponential smoothing factor for a step of `dt` with time constant `tau`.
pub fn smooth_k(dt: f32, tau: f32) -> f32 {
    if tau <= 1e-4 { 1.0 } else { 1.0 - (-dt.max(0.0) / tau).exp() }
}

/// Running focus state, kept by the runtime between frames.
#[derive(Debug, Clone, Default)]
pub struct Focus {
    pub centre: Vec3,
    pub spread: f32,
    pub activity: f32,
    peak: f32,
    /// Recent bursts as (position, weight); weights fade every frame.
    burst_marks: Vec<(Vec3, f32)>,
}

impl Focus {
    /// The values `focus.*` sources read, by name.
    pub fn signals(&self) -> [(&'static str, f32); 5] {
        [
            ("focus.x", self.centre.x),
            ("focus.y", self.centre.y),
            ("focus.z", self.centre.z),
            ("focus.spread", self.spread),
            ("focus.activity", self.activity),
        ]
    }

    /// Measure this frame's entities (fixed and spawned) and update.
    pub fn update(
        &mut self,
        dt: f32,
        emitters: &[EmitterState],
        sinks: &[SinkState],
        vortices: &[VortexState],
        bodies: &[BodyState],
        bursts: &[Burst],
    ) {
        let fade = 0.5f32.powf(dt.max(0.0) / BURST_HALF_LIFE);
        self.burst_marks.iter_mut().for_each(|m| m.1 *= fade);
        self.burst_marks.retain(|m| m.1 > 1e-3);
        for b in bursts {
            if let Some(e) = emitters.get(b.emitter) {
                self.burst_marks.push((e.pos, b.count as f32 / BURST_UNIT));
            }
        }

        let mut points: Vec<(Vec3, f32)> = Vec::new();
        points.extend(sinks.iter().map(|s| (s.pos, s.strength.abs())));
        points.extend(vortices.iter().map(|v| (v.pos, v.strength.abs())));
        // White holes (emitters that raise the grid) don't count: the
        // camera follows the wells, not where the matter comes from.
        let white = |e: &&EmitterState| e.bump > 0.0 || e.spike > 0.0 || e.push > 0.0;
        points.extend(emitters.iter().filter(|e| !white(e)).map(|e| (e.pos, e.rate.max(0.0) / RATE_UNIT)));
        // Colour is already multiplied by intensity, so its brightest channel
        // stands in for the body's intensity.
        points.extend(bodies.iter().map(|b| (b.pos, b.color.iter().cloned().fold(0.0, f32::max))));
        points.extend(self.burst_marks.iter().copied());

        let (centre, spread, total) = weighted_focus(&points);
        self.centre = centre;
        self.spread = spread;
        self.peak = (self.peak * 0.5f32.powf(dt.max(0.0) / PEAK_HALF_LIFE)).max(total).max(PEAK_FLOOR);
        let raw = (total / self.peak).clamp(0.0, 1.0);
        self.activity += (raw - self.activity) * smooth_k(dt, ACTIVITY_SMOOTH);
    }
}

/// How much to scale the authored framing (1 = home shot) for `camera.follow`.
///
/// `home_half` is the half-height visible at the target in the authored
/// shot; `offset` is how far the focus centre stays from the new target.
/// Zooms in (towards `zoom_in`) when activity is high and the spread is
/// small next to the home framing; the focus region (plus a margin) always
/// fits, but the zoom never goes past `home` (the authored framing).
pub fn follow_zoom(zoom_in: f32, home: f32, activity: f32, spread: f32, offset: f32, home_half: f32) -> f32 {
    let home_half = home_half.max(1e-3);
    let tight = (1.0 - spread / home_half).clamp(0.0, 1.0);
    let close = (activity.clamp(0.0, 1.0) * tight).clamp(0.0, 1.0);
    let z = home + (zoom_in - home) * close;
    // Smallest zoom at which centre ± spread (with margin) is still visible.
    let fit = FRAME_MARGIN * (spread + offset) / home_half;
    z.max(fit).min(home.max(zoom_in))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_scene_focuses_on_origin() {
        let (c, spread, total) = weighted_focus(&[]);
        assert_eq!(c, Vec3::ZERO);
        assert_eq!(spread, 0.0);
        assert_eq!(total, 0.0);
    }

    #[test]
    fn heavier_points_pull_the_centre() {
        let pts = [(Vec3::new(1.0, 0.0, 0.0), 3.0), (Vec3::new(-1.0, 0.0, 0.0), 1.0)];
        let (c, _, total) = weighted_focus(&pts);
        assert_eq!(total, 4.0);
        // (3 - 1) / (4 + origin weight)
        assert!((c.x - 2.0 / (4.0 + ORIGIN_WEIGHT)).abs() < 1e-5);
        // Negative weights are ignored, not subtracted.
        let (c2, _, _) = weighted_focus(&[(Vec3::X, 1.0), (Vec3::NEG_X, -5.0)]);
        assert!(c2.x > 0.9);
    }

    #[test]
    fn spread_is_the_weighted_radius() {
        let pts = [(Vec3::new(2.0, 0.0, 0.0), 100.0), (Vec3::new(-2.0, 0.0, 0.0), 100.0)];
        let (c, spread, _) = weighted_focus(&pts);
        assert!(c.length() < 1e-4);
        assert!((spread - 2.0).abs() < 0.01);
        let (_, tight, _) = weighted_focus(&[(Vec3::new(3.0, 1.0, 0.0), 100.0)]);
        assert!(tight < 0.1);
    }

    #[test]
    fn activity_rises_with_busy_scenes_and_stays_in_range() {
        let mut f = Focus::default();
        f.update(1.0 / 60.0, &[], &[], &[], &[], &[]);
        assert_eq!(f.activity, 0.0);
        let sink = SinkState::plain("s", "s", Vec3::new(0.5, 1.0, 0.0), -2.0, 0.3);
        for _ in 0..120 {
            f.update(1.0 / 60.0, &[], std::slice::from_ref(&sink), &[], &[], &[]);
        }
        assert!(f.activity > 0.9 && f.activity <= 1.0);
        assert!((f.centre - sink.pos).length() < 0.05);
    }

    #[test]
    fn follow_zoom_blends_and_clamps() {
        // Calm: stays home.
        assert_eq!(follow_zoom(0.5, 1.0, 0.0, 0.1, 0.0, 1.0), 1.0);
        // Busy and tight: close in, but not past the fit.
        let z = follow_zoom(0.5, 1.0, 1.0, 0.0, 0.0, 1.0);
        assert!((z - 0.5).abs() < 1e-5);
        // Busy but wide: the region must fit, so it pulls back.
        let z = follow_zoom(0.5, 1.0, 1.0, 0.6, 0.0, 1.0);
        assert!(z >= FRAME_MARGIN * 0.6 - 1e-5);
        // Never further out than home, even for a huge region.
        assert_eq!(follow_zoom(0.5, 1.0, 1.0, 10.0, 0.0, 1.0), 1.0);
    }
}

#[cfg(test)]
mod scene_tests {
    #[test]
    fn cruise_scene_parses_with_follow() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../scenes/cruise/scene.yaml");
        let text = std::fs::read_to_string(path).unwrap();
        let (scene, _) = super::super::parse_scene(&text, "scene.yaml").unwrap_or_else(|e| panic!("{e}"));
        assert!(scene.camera.follow.is_some());
    }
}
