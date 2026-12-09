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
}

impl FeedState {
    /// Advance by `dt` seconds (playhead `t`) and return the spots to draw.
    pub fn step(&mut self, feed: &Feed, sinks: &[SinkState], t: f64, dt: f32) -> Vec<FeedSpot> {
        // Jumped back (seek or loop): start afresh.
        if t < self.last_t {
            self.spots.clear();
        }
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
        for s in &mut self.spots {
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
            let reach = 0.35 + 0.3 * s.radius;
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
