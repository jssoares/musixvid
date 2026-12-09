//! `lattice.feed`: wells that swallow matter make the grid grow finer.
//!
//! Each well that pulls (strength > 0) "feeds" at `rate x strength` per
//! second. WHY the pull and not a count of swallowed grains: the GPU does not
//! tell the CPU which grains fell in, and how hard a well pulls is what
//! decides how much matter it drinks. So the pull is a stand-in for "matter
//! swallowed per second".
//!
//! Every fed well leaves a "spot" (a patch of finer grid) that:
//! - grows its `fed` amount while the well feeds (1 = cells split in two,
//!   2 = split in four),
//! - spreads outward at `spread` units per second, up to `radius`,
//! - glows while it is growing (`bright`), then settles,
//! - once the well stops feeding (or is gone), keeps gliding with the grid
//!   and fades back over `fade` seconds.
//!
//! With `wide` > 0 the finer grid is not a patch: each spot's reach is a
//! front that keeps moving out at `wide` units per second while its well
//! feeds (and on after, like a ripple), over the whole grid plane. Behind the front the grid is as fine as
//! the spot is fed, ramping up over `FRONT` units (so half lines lead and
//! quarter lines follow). While any well feeds, the whole plane also gets
//! finer, slowly (a plane-wide level). Once a spot's well stops, the spot
//! relaxes back over `relax` seconds (its front still moving out); with no
//! feeding at all the plane-wide level relaxes the same way. A spot no finer
//! than the whole plane is forgotten.
//!
//! The spots are sent to the grid shader (`lattice.wgsl`), which draws the
//! extra lines. They also re-emit faint grains (`radiate`), see
//! `radiation_emitters`.

use glam::Vec3;

use super::model::Feed;
use super::state::{EmitterState, FeedSpot, SinkState};

/// The shader has room for this many spots (same as the sinks).
pub const MAX_SPOTS: usize = 8;
/// Seconds the glow takes to settle after growth.
const SETTLE: f32 = 2.0;
/// `wide`: scene units over which the grid goes from normal (at the front)
/// to as fine as the spot is fed (behind it). Fed 2 is reached 2 x this
/// behind the front: the quarter lines trail the half lines.
pub const FRONT: f32 = 2.5;
/// `wide`: a front stops this far out (well past any grid's edge).
const ACROSS: f32 = 60.0;
/// `wide`: while wells feed, the whole plane gets finer as fast as a front
/// would cross this many units (so about as slowly as the fronts spread).
const PLANE: f32 = 15.0;

/// One spot, kept between frames.
#[derive(Debug, Clone)]
struct Spot {
    /// The well that feeds it (`SinkState::key`).
    key: String,
    pos: Vec3,
    /// How far it moved per second last frame (keeps it gliding with the
    /// grid after its well is gone).
    vel: Vec3,
    fed: f32,
    /// Lags behind `fed`: the difference is fresh growth, which glows.
    settled: f32,
    radius: f32,
    /// Still being fed this frame.
    feeding: bool,
}

/// All spots, kept between frames.
#[derive(Debug, Default, Clone)]
pub struct FeedState {
    spots: Vec<Spot>,
    last_t: f64,
    /// `wide`: how fed the whole plane is (0..2), from fronts that have
    /// crossed it all.
    plane: f32,
}

impl FeedState {
    /// `wide`: how fed the whole grid plane is, 0..2.
    pub fn plane_level(&self) -> f32 {
        self.plane
    }

    /// Advance by `dt` seconds (playhead `t`) and return the spots to draw.
    pub fn step(&mut self, feed: &Feed, sinks: &[SinkState], t: f64, dt: f32) -> Vec<FeedSpot> {
        // Jumped back (seek or loop): start afresh.
        if t < self.last_t {
            self.spots.clear();
            self.plane = 0.0;
        }
        let wide = feed.wide > 0.0;
        self.last_t = t;
        let dt = dt.max(0.0);

        for s in &mut self.spots {
            s.feeding = false;
        }
        for sink in sinks.iter().filter(|s| s.strength > 0.0) {
            let i = match self.spots.iter().position(|s| s.key == sink.key) {
                Some(i) => i,
                // A new well: a new spot, if there is room.
                None if self.spots.len() < MAX_SPOTS => {
                    self.spots.push(Spot {
                        key: sink.key.clone(),
                        pos: sink.pos,
                        vel: Vec3::ZERO,
                        fed: 0.0,
                        settled: 0.0,
                        radius: 0.0,
                        feeding: false,
                    });
                    self.spots.len() - 1
                }
                None => continue,
            };
            let s = &mut self.spots[i];
            if dt > 0.0 {
                s.vel = (sink.pos - s.pos) / dt;
            }
            s.pos = sink.pos;
            s.feeding = true;
            s.fed = (s.fed + feed.rate * sink.strength * dt).min(2.0);
        }

        // Spread while feeding, glide and fade once it stops.
        let fade_rate = if feed.fade > 0.0 { 2.0 / feed.fade } else { f32::INFINITY };
        let settle_k = 1.0 - (-dt / SETTLE).exp();
        if wide {
            let relax_rate = if feed.relax > 0.0 { 2.0 / feed.relax } else { f32::INFINITY };
            // The plane-wide level: rises while any well feeds (as if a
            // front had crossed `PLANE` units), relaxes once none does.
            let feeding: f32 = sinks.iter().map(|s| s.strength.max(0.0)).sum::<f32>().min(1.0);
            self.plane = if feeding > 0.0 {
                (self.plane + feed.wide / PLANE * feeding * dt).min(2.0)
            } else {
                (self.plane - relax_rate * dt).max(0.0)
            };
            for s in &mut self.spots {
                // The front keeps moving out, like a ripple, even once the
                // well stops: what it fed spreads thinner as it relaxes.
                s.radius = (s.radius + feed.wide * dt).min(ACROSS);
                if !s.feeding {
                    s.pos += s.vel * dt;
                    s.fed = (s.fed - relax_rate * dt).max(0.0);
                }
                s.settled += (s.fed - s.settled) * settle_k;
            }
            // Forget spots that add nothing to the plane-wide level (frees
            // room for new wells once the whole plane is fine).
            let plane = self.plane;
            self.spots.retain(|s| s.feeding || s.fed > plane);
        }
        for s in self.spots.iter_mut().filter(|_| !wide) {
            if s.feeding {
                // Reach grows with how much it has eaten (full reach at fed 1).
                let goal = feed.radius * s.fed.min(1.0);
                s.radius = (s.radius + feed.spread * dt).min(goal.max(s.radius));
            } else {
                s.pos += s.vel * dt;
                s.fed = (s.fed - fade_rate * dt).max(0.0);
            }
            s.settled += (s.fed - s.settled) * settle_k;
        }
        // Forget spots that have faded right out.
        self.spots.retain(|s| s.feeding || s.fed > 0.0);

        self.spots
            .iter()
            .map(|s| FeedSpot {
                pos: s.pos,
                fed: s.fed,
                radius: s.radius,
                // Fresh growth glows; nothing glows once it has settled.
                glow: feed.bright * ((s.fed - s.settled) * 2.0).clamp(0.0, 1.0),
            })
            .collect()
    }
}

/// Grains sent back out by the fed spots (Hawking-like): each spot becomes a
/// slow, sparse emitter that circles just outside its well and sends faint
/// grains outward. `like` is copied for the look (colour, size, shape...).
/// Returns nothing when `radiate` is 0.
pub fn radiation_emitters(feed: &Feed, spots: &[FeedSpot], like: Option<&EmitterState>, t: f64) -> Vec<EmitterState> {
    let Some(like) = like else { return Vec::new() };
    if feed.radiate <= 0.0 {
        return Vec::new();
    }
    spots
        .iter()
        .enumerate()
        .map(|(i, s)| {
            // Circle round the well (once every ~6 s, each spot at its own
            // angle), so grains leave on every side over time.
            let a = (t as f32) * 1.05 + i as f32 * 2.4;
            let out = Vec3::new(a.cos(), a.sin(), 0.0);
            // Just outside the finer patch's centre: far enough that the
            // grains start as ordinary dust, not as the well's hot disc.
            let reach = 0.35 + 0.3 * s.radius.min(feed.radius); // `wide` fronts run far out
            EmitterState {
                id: format!("radiate{i}"),
                pos: s.pos + out * reach,
                rate: feed.radiate * (s.fed * 0.5).min(1.0),
                direction: out,
                spread: 120.0,
                speed: [0.05, 0.15],
                life: [6.0, 10.0],
                size: like.size * 0.6, // tiny
                pull: 0.0,
                pull_radius: 0.0,
                matter: feed.matter.clone(),
                ..like.clone()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide() -> Feed {
        Feed { rate: 0.5, radius: 1.0, spread: 0.3, fade: 6.0, bright: 0.0, radiate: 0.0, matter: String::new(), wide: 0.5, relax: 20.0 }
    }

    #[test]
    fn wide_front_spreads_then_the_plane_relaxes() {
        let (feed, mut st) = (wide(), FeedState::default());
        let well = [SinkState::plain("w", "w", Vec3::ZERO, 1.0, 0.5)];
        let mut t = 0.0;
        let mut spots = Vec::new();
        for _ in 0..600 {
            t += 0.05;
            spots = st.step(&feed, &well, t, 0.05);
        }
        // 30 s of feeding: fed to quarters, front 15 units out, plane finer.
        assert_eq!(spots.len(), 1);
        assert!((spots[0].fed - 2.0).abs() < 1e-3 && (spots[0].radius - 15.0).abs() < 0.1);
        assert!(st.plane_level() > 0.9);
        let before = st.plane_level();
        for _ in 0..100 {
            t += 0.05;
            st.step(&feed, &[], t, 0.05);
        }
        // 5 s without wells: everything relaxes slowly (2 per `relax` s).
        assert!((st.plane_level() - (before - 0.5)).abs() < 1e-3);
        for _ in 0..400 {
            t += 0.05;
            st.step(&feed, &[], t, 0.05);
        }
        assert_eq!(st.plane_level(), 0.0);
        assert!(st.step(&feed, &[], t + 0.05, 0.05).is_empty());
    }
}
