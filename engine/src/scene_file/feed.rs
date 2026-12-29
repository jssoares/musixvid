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
//! With `wide` > 0 the finer grid is not a patch but a wave: each spot's
//! reach is a front moving out at `wide` units per second over the whole
//! grid plane (and on once its well is gone, still as fed, so no patch is
//! left behind). Behind the front the grid is as fine as the spot is fed,
//! half lines first and quarter lines `FRONT` units behind; the front's edge
//! glows (`bright`). Once a front has crossed the visible grid (`COVER`) it
//! hands its level to the plane-wide level and is forgotten (a well still
//! feeding then starts a new wave). The plane-wide level always relaxes,
//! everywhere at once, over `relax` seconds; wells only start a new wave
//! once it is back down to `WAIT`, so every wave is seen dividing the grid.

//! The spots are sent to the grid shader (`lattice.wgsl`), which draws the
//! extra lines. They also re-emit faint grains (`radiate`), see
//! `radiation_emitters`.

use std::collections::HashMap;

use glam::Vec3;

use super::model::Feed;
use super::state::{EmitterState, FeedSpot, SinkState};

/// The shader has room for this many spots (defined in lattice.rs).
use crate::lattice::MAX_SPOTS;
/// Seconds the glow takes to settle after growth.
const SETTLE: f32 = 2.0;
/// `wide`: scene units over which the grid goes from normal (at the front)
/// to as fine as the spot is fed (behind it). Fed 2 is reached 2 x this
/// behind the front: the quarter lines trail the half lines.
pub const FRONT: f32 = 1.0;
/// `wide`: once a front is this far out it has crossed all of the grid the
/// camera sees, and hands its level over to the plane-wide level.
const COVER: f32 = 12.0;
/// `wide`: wells start a new wave once the plane-wide level is down to this.
const WAIT: f32 = 0.25;
/// `give_back`: radius of a pulling well's eating core, as a share of the
/// well's radius. Free matter that reaches it is swallowed (killed on the
/// GPU and counted, see particles.wgsl).
pub const EAT_CORE: f32 = 0.15;
/// `give_back`: seconds over which a well sends back what it has stored.
const GIVE_SECONDS: f32 = 1.0;
/// `inflow`: halvings of the grid at a hungry well's core per unit of
/// `inflow` (0.5 -> 2 halvings: cells a quarter as wide).
const SQUEEZE_HALVINGS: f32 = 4.0;
/// `inflow`: seconds a hungry well takes to squeeze its grid all the way.
const SQUEEZE_TIGHTEN: f32 = 2.5;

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
    /// `give_back`: weight of swallowed matter the well may still send back
    /// out (`give_back` x what it ate, less what it already sent).
    store: f32,
    /// `fade_out`: how much of its dying well was left last frame (1 = whole).
    fade: f32,
    /// `core.glow`: weight swallowed per second, smoothed (EAT_SMOOTH).
    rate: f32,
}

/// `core.glow`: seconds over which the swallow rate is smoothed (the GPU
/// counter arrives in uneven lumps, a frame or two late).
const EAT_SMOOTH: f32 = 0.8;
/// `core.glow`: swallow rate (weight / s) at which a hole glows ~63 %
/// (KO2REC04 cruise-fluid holes eat at most ~50/s, mostly far less).
const EAT_GLOW: f32 = 20.0;

/// All spots, kept between frames.
#[derive(Debug, Default, Clone)]
pub struct FeedState {
    spots: Vec<Spot>,
    last_t: f64,
    /// `wide`: how fed the whole plane is (0..2), from fronts that have
    /// crossed it all.
    plane: f32,
    /// `inflow`: per well (by key) how hard it squeezes the grid now
    /// (halvings at its core) and whether it was seen this frame.
    flows: Vec<(String, f32, bool)>,
    flow_t: f64,
    /// Weight each well (by key) swallowed since the last step, read back
    /// from the GPU.
    eaten: HashMap<String, f32>,
    /// Some swallow counts have ever arrived (not in --deterministic).
    measured: bool,
}

impl FeedState {
    /// Matter the wells swallowed (weight by `SinkState::key`), read back
    /// from the GPU; stored on the next `step`.
    pub fn eat(&mut self, eaten: &HashMap<String, f32>) {
        self.measured |= !eaten.is_empty();
        for (k, &w) in eaten {
            *self.eaten.entry(k.clone()).or_insert(0.0) += w;
        }
    }

    /// `core.glow`: how fed the well `key` is right now, 0..1. Measured:
    /// from its smoothed swallow rate (GPU counter). Unmeasured (no counts
    /// ever arrived (--deterministic), or no eating core): its feed level
    /// (grows while it feeds, 0..1) x `pull` (how hard it drinks now, 0..1).
    /// `eats`: the holes have eating cores (`radiate` and `give_back` > 0),
    /// so the counts mean something.
    pub fn core_fed(&self, key: &str, pull: f32, eats: bool) -> f32 {
        let measured = self.measured && eats;
        let spot = self.spots.iter().find(|s| s.key == key && s.feeding);
        match spot {
            Some(s) if measured => 1.0 - (-s.rate / EAT_GLOW).exp(),
            Some(s) => s.fed.min(1.0) * pull,
            None if measured => 0.0,
            None => pull,
        }
    }

    /// `wide`: how fed the whole grid plane is, 0..2.
    pub fn plane_level(&self) -> f32 {
        self.plane
    }

    /// `inflow`: advance each well's squeeze by `dt` seconds and return how
    /// hard each sink squeezes the grid (halvings at its core), in the order
    /// of `sinks`. A well's hunger is its grid dent (`wells` x strength, as
    /// in lattice.wgsl): a hungry well tightens towards SQUEEZE_HALVINGS x
    /// `inflow` (a weak one less) over SQUEEZE_TIGHTEN s, so the lines slide
    /// in; once it stops feeding it lets go over `letgo` seconds.
    pub fn inflow(&mut self, feed: &Feed, sinks: &[SinkState], wells: f32, t: f64, dt: f32) -> Vec<f32> {
        if feed.inflow <= 0.0 {
            return Vec::new();
        }
        if t < self.flow_t {
            self.flows.clear();
        }
        self.flow_t = t;
        let dt = dt.max(0.0);
        let full = SQUEEZE_HALVINGS * feed.inflow;
        let tighten = full / SQUEEZE_TIGHTEN;
        let letgo = if feed.letgo > 0.0 { full / feed.letgo } else { f32::INFINITY };
        for f in &mut self.flows {
            f.2 = false;
        }
        let out = sinks
            .iter()
            .map(|sink| {
                let hunger = (wells * sink.strength).clamp(0.0, 0.9) / 0.9;
                let i = match self.flows.iter().position(|f| f.0 == sink.key) {
                    Some(i) => i,
                    None => {
                        self.flows.push((sink.key.clone(), 0.0, false));
                        self.flows.len() - 1
                    }
                };
                let f = &mut self.flows[i];
                f.2 = true;
                // Half the dent already squeezes all the way.
                let want = full * (2.0 * hunger).min(1.0);
                f.1 = if want > f.1 { (f.1 + tighten * dt).min(want) } else { (f.1 - letgo * dt).max(want) };
                // A dying hole (`fade_out`) lets the grid go as it shrinks,
                // so nothing springs back when it is gone.
                if sink.fade < 1.0 {
                    f.1 = f.1.min(full * sink.fade);
                }
                f.1
            })
            .collect();
        self.flows.retain(|f| f.2);
        out
    }

    /// Advance by `dt` seconds (playhead `t`) and return the spots to draw.
    pub fn step(&mut self, feed: &Feed, sinks: &[SinkState], t: f64, dt: f32) -> Vec<FeedSpot> {
        // Jumped back (seek or loop): start afresh.
        if t < self.last_t {
            self.spots.clear();
            self.plane = 0.0;
            self.eaten.clear();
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
                        store: 0.0,
                        fade: 1.0,
                        rate: 0.0,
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
            // A dying hole (`fade_out`) gives back less and less as it
            // shrinks, so its radiation dies away with it.
            if sink.fade < s.fade {
                s.store *= sink.fade / s.fade.max(1e-6);
            }
            s.fade = sink.fade;
            // `wide`: a new wave only starts once the whole plane has
            // relaxed back (nearly) to the normal grid, so each wave is seen
            // dividing the grid afresh rather than adding to a grid that
            // is already as fine as it gets.
            if !wide || s.fed > 0.0 || self.plane <= WAIT {
                s.fed = (s.fed + feed.rate * sink.strength * dt).min(2.0);
            }
        }

        // What each well swallowed goes into its store (a share of it); a
        // well that is gone (died or swallowed) takes its store with it.
        for s in &mut self.spots {
            let ate = self.eaten.remove(&s.key).unwrap_or(0.0);
            if dt > 0.0 {
                s.rate += (ate / dt - s.rate) * (1.0 - (-dt / EAT_SMOOTH).exp());
            }
            s.store = if s.feeding { s.store + feed.give_back * ate } else { 0.0 };
        }
        self.eaten.clear();

        // Spread while feeding, glide and fade once it stops.
        let fade_rate = if feed.fade > 0.0 { 2.0 / feed.fade } else { f32::INFINITY };
        let settle_k = 1.0 - (-dt / SETTLE).exp();
        if wide {
            let relax_rate = if feed.relax > 0.0 { 2.0 / feed.relax } else { f32::INFINITY };
            // The plane-wide level always relaxes, smoothly and everywhere
            // at once; only fronts that have crossed the plane raise it.
            self.plane = (self.plane - relax_rate * dt).max(0.0);
            for s in &mut self.spots {
                // The front keeps moving out, like a ripple, even once the
                // well is gone, still as fed as it was (no patch left behind).
                if s.fed > 0.0 {
                    s.radius += feed.wide * dt;
                }
                if !s.feeding {
                    s.pos += s.vel * dt;
                }
                s.settled += (s.fed - s.settled) * settle_k;
                if s.radius >= COVER {
                    // Crossed the whole visible plane: hand it over to the
                    // plane-wide level. A well still feeding starts a new
                    // wave; a dead one's spot is done.
                    self.plane = self.plane.max(s.fed);
                    s.fed = 0.0;
                    s.settled = 0.0;
                    s.radius = 0.0;
                }
            }
            self.spots.retain(|s| s.feeding || s.radius > 0.0);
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
                // `wide`: the front's edge glows instead (see lattice.wgsl).
                glow: if wide { feed.bright } else { feed.bright * ((s.fed - s.settled) * 2.0).clamp(0.0, 1.0) },
            })
            .collect()
    }
}

/// Grains sent back out by the wells (Hawking-like), only from matter they
/// have actually swallowed: each well with a store becomes a slow, sparse
/// emitter that circles just outside it and sends faint grains outward, at
/// up to `radiate` a second, so that its store lasts about GIVE_SECONDS.
/// What it sends is taken from its store, so a well never gives back more
/// than `give_back` of what it ate. `like` is copied for the look (colour,
/// size, shape...). Nothing when `radiate` is 0. Call after `step`.
impl FeedState {
    pub fn radiation(&mut self, feed: &Feed, like: Option<&EmitterState>, t: f64, dt: f32) -> Vec<EmitterState> {
        let Some(like) = like else { return Vec::new() };
        if feed.radiate <= 0.0 {
            return Vec::new();
        }
        let grain = like.weight.max(1e-3);
        let mut out = Vec::new();
        for (i, s) in self.spots.iter_mut().enumerate() {
            let rate = feed.radiate.min(s.store / (grain * GIVE_SECONDS));
            if rate <= 0.0 {
                continue;
            }
            s.store = (s.store - rate * grain * dt.max(0.0)).max(0.0);
            // Circle round the well (once every ~6 s, each spot at its own
            // angle), so grains leave on every side over time.
            let a = (t as f32) * 1.05 + i as f32 * 2.4;
            let dir = Vec3::new(a.cos(), a.sin(), 0.0);
            // Just outside the finer patch's centre: far enough that the
            // grains start as ordinary dust, not as the well's hot disc.
            let reach = 0.35 + 0.3 * s.radius.min(feed.radius); // `wide` fronts run far out
            out.push(EmitterState {
                id: format!("radiate{i}"),
                pos: s.pos + dir * reach,
                rate,
                direction: dir,
                spread: 120.0,
                speed: [0.05, 0.15],
                life: [6.0, 10.0],
                size: like.size * 0.6, // tiny
                pull: 0.0,
                pull_radius: 0.0,
                bump: 0.0,
                spike: 0.0,
                push: 0.0,
                deflect: 0.0,
                matter: feed.matter.clone(),
                ..like.clone()
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide() -> Feed {
        Feed { rate: 0.5, radius: 1.0, spread: 0.3, fade: 6.0, bright: 0.0, radiate: 0.0, matter: String::new(), wide: 0.5, relax: 20.0, inflow: 0.0, letgo: 8.0, give_back: 0.1 }
    }

    #[test]
    fn inflow_squeeze_tightens_while_feeding_then_lets_go() {
        let feed = Feed { inflow: 0.5, wide: 0.0, letgo: 4.0, ..wide() };
        let mut st = FeedState::default();
        // wells 1.5: strength 0.6 = full dent, 0.06 = a tenth of it.
        let sinks = [SinkState::plain("a", "a", Vec3::ZERO, 0.6, 0.5), SinkState::plain("b", "b", Vec3::X, 0.06, 0.5)];
        let mut out = Vec::new();
        for i in 1..=10 {
            out = st.inflow(&feed, &sinks, 1.5, i as f64 * 0.1, 0.1);
        }
        // 1 s: the hungry well is 0.8 halvings in (2 in 2.5 s), the quiet one capped low.
        assert!((out[0] - 0.8).abs() < 1e-4 && (out[1] - 0.4).abs() < 1e-3, "{out:?}");
        for i in 11..=40 {
            out = st.inflow(&feed, &sinks, 1.5, i as f64 * 0.1, 0.1);
        }
        assert!((out[0] - 2.0).abs() < 1e-4, "{out:?}");
        // It stops feeding: lets go at 2 halvings per 4 s.
        let quiet = [SinkState::plain("a", "a", Vec3::ZERO, 0.0, 0.5)];
        for i in 41..=50 {
            out = st.inflow(&feed, &quiet, 1.5, i as f64 * 0.1, 0.1);
        }
        assert!((out[0] - 1.5).abs() < 1e-4, "{out:?}");
        // Off: nothing.
        assert!(st.inflow(&wide(), &sinks, 1.5, 6.0, 0.1).is_empty());
    }

    #[test]
    fn wide_front_spreads_then_the_plane_relaxes() {
        let (feed, mut st) = (wide(), FeedState::default());
        let well = [SinkState::plain("w", "w", Vec3::ZERO, 1.0, 0.5)];
        let mut t = 0.0;
        let mut spots = Vec::new();
        for _ in 0..320 {
            t += 0.05;
            spots = st.step(&feed, &well, t, 0.05);
        }
        // 16 s of feeding: fed to quarters, front 8 units out, plane untouched.
        assert_eq!(spots.len(), 1);
        assert!((spots[0].fed - 2.0).abs() < 1e-3 && (spots[0].radius - 8.0).abs() < 0.1);
        assert_eq!(st.plane_level(), 0.0);
        // The well is gone: its front keeps going, still fed (no patch).
        for _ in 0..40 {
            t += 0.05;
            spots = st.step(&feed, &[], t, 0.05);
        }
        assert!((spots[0].fed - 2.0).abs() < 1e-3 && (spots[0].radius - 9.0).abs() < 0.1);
        // Crosses the plane at COVER (6 s on): handed over, spot forgotten.
        for _ in 0..121 {
            t += 0.05;
            spots = st.step(&feed, &[], t, 0.05);
        }
        assert!(spots.is_empty(), "{spots:?}");
        assert!(st.plane_level() > 1.9);
        // Then the whole plane relaxes (2 per `relax` s).
        for _ in 0..500 {
            t += 0.05;
            st.step(&feed, &[], t, 0.05);
        }
        assert_eq!(st.plane_level(), 0.0);
    }
}

#[cfg(test)]
mod give_back_tests {
    use super::*;


    #[test]
    fn a_well_only_gives_back_what_it_ate() {
        let feed = Feed { rate: 0.5, radius: 1.0, spread: 0.3, fade: 6.0, bright: 0.0, radiate: 400.0, matter: String::new(), wide: 0.0, relax: 20.0, inflow: 0.0, letgo: 8.0, give_back: 0.5 };
        let like = EmitterState {
            id: "dust".into(), pos: Vec3::ZERO, rate: 0.0, direction: Vec3::ZERO, spread: 0.0, speed: [0.0; 2], life: [1.0; 2], size: 1.0,
            weight: 1.0, pull: 0.0, pull_radius: 0.0, color: Default::default(), shape: Default::default(), grounded: false,
            matter: String::new(), bump: 0.0, spike: 0.0, push: 0.0, deflect: 0.0, deflect_radius: 0.3,
        };
        let mut st = FeedState::default();
        let sinks = [SinkState::plain("w", "w", Vec3::ZERO, 1.0, 0.5)];
        let dt = 1.0 / 30.0;
        // A fresh well, fed for 5 s, but nothing has reached it: no grains.
        for f in 0..150 {
            let t = f as f64 * dt as f64;
            st.step(&feed, &sinks, t, dt);
            assert!(st.radiation(&feed, Some(&like), t, dt).is_empty());
        }
        // It swallows 100: it sends back 50 in all, and no more.
        st.eat(&HashMap::from([("w".to_string(), 100.0)]));
        let mut sent = 0.0;
        for f in 150..600 {
            let t = f as f64 * dt as f64;
            st.step(&feed, &sinks, t, dt);
            sent += st.radiation(&feed, Some(&like), t, dt).iter().map(|e| e.rate * dt).sum::<f32>();
        }
        assert!((sent - 50.0).abs() < 1.0, "{sent}");
        // A gone well takes its store with it.
        st.eat(&HashMap::from([("w".to_string(), 100.0)]));
        st.step(&feed, &sinks, 20.0, dt);
        st.step(&feed, &[], 20.0 + dt as f64, dt);
        assert!(st.radiation(&feed, Some(&like), 20.1, dt).is_empty());
    }
}
