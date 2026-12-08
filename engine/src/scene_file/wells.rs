//! Wells (sinks) acting on each other, on the CPU, once per frame:
//! - `attract`: each well drifts towards the others;
//! - `merge`: event horizons (rims) never overlap.
//!
//! WHY a drift *offset*: a well's `pos` is an authored expression (spawned
//! wells glide down their lanes with the grid). The pull is kept as an extra
//! offset in runtime state and added on top, so authored motion still works.
//!
//! WHY overdamped (velocity = force, no momentum): it can't overshoot or
//! orbit wildly, needs no velocity state, and is exactly repeatable with the
//! fixed-step clock.

use glam::Vec3;

use crate::scene::MAX_SINKS;

/// Softening length (scene units): the pull stays finite when wells are close.
const SOFT: f32 = 0.1;
/// Fastest a well may drift (scene units per second), so a near miss can't
/// fling it off screen.
const MAX_DRIFT_SPEED: f32 = 2.0;

/// One well as the step below sees it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Well {
    /// Where its `pos` puts it (without the drift).
    pub pos: Vec3,
    /// The drift offset so far; updated by `step`.
    pub drift: Vec3,
    pub strength: f32,
    /// Event horizon radius (the body's size); 0 = none, never merges.
    pub rim: f32,
    pub mass: f32,
    pub attract: f32,
    pub merge: bool,
    /// Spawned wells may be merged away; authored ones never are.
    pub spawned: bool,
    /// Set by `step` when this well was swallowed by well `n`.
    pub gone_into: Option<usize>,
}

impl Well {
    /// Where the well really is: authored position plus drift.
    pub fn at(&self) -> Vec3 {
        self.pos + self.drift
    }
}

/// Advance all wells by `dt` seconds: mutual pull, then horizon overlaps.
pub fn step(wells: &mut [Well], dt: f32) {
    let n = wells.len().min(MAX_SINKS);
    let wells = &mut wells[..n];
    pull(wells, dt);
    resolve_overlaps(wells);
}

/// Each well drifts towards the others: velocity = attract x sum of
/// (other's strength x softened inverse-square pull). Negative strength pushes.
fn pull(wells: &mut [Well], dt: f32) {
    // Velocities from this frame's positions first, so the result does not
    // depend on which well is moved first. Fixed array: no allocation.
    let mut vel = [Vec3::ZERO; MAX_SINKS];
    for (i, w) in wells.iter().enumerate() {
        if w.attract == 0.0 {
            continue;
        }
        let mut v = Vec3::ZERO;
        for (j, o) in wells.iter().enumerate() {
            if i == j {
                continue;
            }
            let d = o.at() - w.at();
            let r2 = d.length_squared() + SOFT * SOFT;
            // d / r^3 = direction / r^2 (inverse square), softened.
            v += d * (o.strength / (r2 * r2.sqrt()));
        }
        vel[i] = (v * w.attract).clamp_length_max(MAX_DRIFT_SPEED);
    }
    for (w, v) in wells.iter_mut().zip(vel) {
        w.drift += v * dt;
    }
}

/// Where rims touch (and either well has `merge`): a spawned well is
/// swallowed by the bigger one (which takes its mass); two authored wells
/// are pushed apart instead (authored things are never deleted).
fn resolve_overlaps(wells: &mut [Well]) {
    let n = wells.len();
    for i in 0..n {
        for j in i + 1..n {
            let (a, b) = (wells[i], wells[j]);
            if a.gone_into.is_some() || b.gone_into.is_some() || !(a.merge || b.merge) {
                continue;
            }
            let touch = a.rim + b.rim;
            let d = b.at() - a.at();
            let dist = d.length();
            if a.rim <= 0.0 || b.rim <= 0.0 || dist >= touch {
                continue;
            }
            if !a.spawned && !b.spawned {
                // Push apart, half each, along the line between them.
                let dir = if dist > 1e-6 { d / dist } else { Vec3::X };
                let half = 0.5 * (touch - dist);
                wells[i].drift -= dir * half;
                wells[j].drift += dir * half;
                continue;
            }
            let (big, small) = if keeps(&a, &b) { (i, j) } else { (j, i) };
            wells[small].gone_into = Some(big);
            wells[big].mass += wells[small].mass;
        }
    }
    // A well swallowed by one that was swallowed later in the same step:
    // point it at the final survivor.
    for i in 0..n {
        let mut t = wells[i].gone_into;
        for _ in 0..n {
            match t.and_then(|k| wells[k].gone_into) {
                Some(next) => t = Some(next),
                None => break,
            }
        }
        wells[i].gone_into = t;
    }
}

/// Does `a` survive a merge with `b`? Authored beats spawned; then the
/// bigger rim, then more mass; a full tie keeps `a` (the older one).
fn keeps(a: &Well, b: &Well) -> bool {
    if a.spawned != b.spawned {
        return !a.spawned;
    }
    if a.rim != b.rim {
        return a.rim > b.rim;
    }
    a.mass >= b.mass
}

#[cfg(test)]
mod tests {
    use super::*;

    fn well(x: f32, strength: f32, rim: f32) -> Well {
        Well { pos: Vec3::new(x, 0.0, 0.0), strength, rim, attract: 0.1, merge: true, spawned: true, ..Well::default() }
    }

    /// Two wells drift towards each other; the stronger one pulls harder,
    /// so the weaker one moves more. Without `attract` nothing moves.
    #[test]
    fn wells_pull_each_other() {
        let mut w = [well(0.0, 1.0, 0.0), well(1.0, 3.0, 0.0)];
        step(&mut w, 0.1);
        assert!(w[0].drift.x > 0.0 && w[1].drift.x < 0.0);
        assert!(w[0].drift.x > -w[1].drift.x);
        assert_eq!(w[0].drift.y, 0.0);
        let mut still = [well(0.0, 1.0, 0.0), well(1.0, 3.0, 0.0)];
        still[0].attract = 0.0;
        still[1].attract = 0.0;
        step(&mut still, 0.1);
        assert_eq!(still[0].drift, Vec3::ZERO);
    }

    /// Softening and the speed cap keep the step finite even on top of each other.
    #[test]
    fn pull_is_softened_and_capped() {
        let mut w = [well(0.0, 100.0, 0.0), well(1e-4, 100.0, 0.0)];
        w[0].attract = 1000.0;
        step(&mut w, 0.5);
        assert!(w[0].drift.is_finite() && w[0].drift.length() <= MAX_DRIFT_SPEED * 0.5 + 1e-4);
    }

    /// Touching rims: the bigger keeps going and takes the mass.
    #[test]
    fn touching_spawned_wells_merge_into_the_bigger() {
        let mut w = [well(0.0, 1.0, 0.1), well(0.15, 1.0, 0.2), well(2.0, 1.0, 0.1)];
        w[0].mass = 0.3;
        w[1].mass = 0.5;
        w.iter_mut().for_each(|x| x.attract = 0.0);
        step(&mut w, 0.0);
        assert_eq!(w[0].gone_into, Some(1));
        assert_eq!(w[1].gone_into, None);
        assert_eq!(w[2].gone_into, None);
        assert!((w[1].mass - 0.8).abs() < 1e-6);
        // Apart (gap between rims), or no `merge` on either: untouched.
        let mut apart = [well(0.0, 1.0, 0.1), well(0.25, 1.0, 0.1)];
        step(&mut apart, 0.0);
        assert_eq!(apart[0].gone_into, None);
        let mut off = [well(0.0, 1.0, 0.1), well(0.1, 1.0, 0.1)];
        off.iter_mut().for_each(|x| x.merge = false);
        step(&mut off, 0.0);
        assert_eq!(off[0].gone_into, None);
    }

    /// An authored well is never deleted: it swallows a spawned one even if
    /// smaller, and two authored wells are pushed apart until rims just touch.
    #[test]
    fn authored_wells_are_never_merged_away() {
        let mut w = [well(0.0, 1.0, 0.05), well(0.1, 1.0, 0.2)];
        w[0].spawned = false;
        step(&mut w, 0.0);
        assert_eq!(w[1].gone_into, Some(0));
        let mut both = [well(0.0, 1.0, 0.1), well(0.1, 1.0, 0.1)];
        both.iter_mut().for_each(|x| (x.spawned, x.attract) = (false, 0.0));
        step(&mut both, 0.0);
        assert!(both.iter().all(|x| x.gone_into.is_none()));
        assert!(((both[1].at() - both[0].at()).length() - 0.2).abs() < 1e-5);
    }

    /// A chain (a into b, b into c in one step) ends up pointing at c.
    #[test]
    fn chained_merges_point_at_the_survivor() {
        let mut w = [well(0.0, 1.0, 0.1), well(0.15, 1.0, 0.2), well(0.4, 1.0, 0.3)];
        w.iter_mut().for_each(|x| x.attract = 0.0);
        w[0].mass = 1.0;
        step(&mut w, 0.0);
        assert_eq!(w[0].gone_into, Some(2));
        assert_eq!(w[1].gone_into, Some(2));
        assert!((w[2].mass - 1.0).abs() < 1e-6);
    }
}

#[cfg(test)]
mod disc_tests {
    use super::super::model::Disc;
    use super::super::state::SinkState;
    use glam::Vec3;

    /// The disc sits at `radius` x rim and grows and spins faster with mass.
    #[test]
    fn disc_scales_with_rim_and_mass() {
        let mut s = SinkState::plain("w", "w", Vec3::ZERO, 1.0, 0.5);
        assert_eq!(s.disc_orbit(), None);
        s.disc = Some(Disc { radius: 2.0, spin: 1.0, anti: 0.0 });
        s.rim = 0.1;
        let (r0, w0) = s.disc_orbit().unwrap();
        assert!((r0 - 0.2).abs() < 1e-6 && (w0 - std::f32::consts::TAU).abs() < 1e-5);
        s.mass = 1.0;
        let (r1, w1) = s.disc_orbit().unwrap();
        assert!(r1 > r0 && w1 > w0);
        // No body: measured from the capture zone (0.15 x radius).
        s.rim = 0.0;
        s.mass = 0.0;
        assert!((s.disc_orbit().unwrap().0 - 0.15).abs() < 1e-6);
    }
}
