//! `camera.moves`: the camera visits the side the stereo leans, then comes
//! home to the middle.
//!
//! Each frame: compare the pan now (smoothed 0.5 s) with its recent average
//! (smoothed `compare_over` s). A lean past `sensitivity` means "left" or
//! "right", else "centre". Decisions are made only on the first frame of each
//! `every` slot (bar line...), and the camera then glides to the new view.
//! Every excursion (banked or straight across) returns to a flat home view
//! (top-down or edge-on) and stays there a while, so the middle gets most of
//! the screen time. `spin` adds full 360° turns on big moments.
//! WHY glides and spins are computed from the time of the last change (not a
//! running smoother): the same music time always gives the same picture.

use std::collections::HashMap;

use glam::Vec3;

use super::eval::hash01;
use super::grid::Grid;
use super::model::{Moves, Spin, Views};
use crate::frame::FrameContext;

/// How fast "pan now" follows the pan, seconds.
const PAN_NOW: f32 = 0.5;

/// The glide's dials (0 = top-down home):
/// [banked lane -1..1, banked side 0..1, straight lane -1..1, edge-on -1..1,
/// sideways home -1..1 (which way `across` turns the picture)].
type Pose = [f32; 5];

/// Smoothers, the current view and the last change. Kept between frames.
#[derive(Debug, Default, Clone)]
pub struct MovesState {
    pan_now: Option<f32>,
    pan_avg: Option<f32>,
    energy: Option<f32>,
    feel: Option<f32>,
    /// The `every` slot the choice was last made in.
    slot: Option<i64>,
    /// Current side: -1 left, 0 home, 1 right.
    side: i32,
    /// The lean that started the current excursion.
    cause: i32,
    /// Slots spent in the current view so far.
    held: i64,
    /// Home: stay at least until this slot. Excursion: its length so far.
    home_until: i64,
    /// How many times it has come home (alternates top-down / edge-on).
    homecomings: u32,
    /// Edge-on visits so far (alternates which way it tips).
    edge_visits: u32,
    /// Where the glide heads, where it started, and when.
    aim: Pose,
    from: Pose,
    since: f64,
    last_t: f64,
    /// Spin start times for this `spin` setting (built once).
    spins: Option<(Spin, Vec<f64>)>,
    /// Seconds spent on the left / right so far (to keep them even).
    away_time: [f64; 2],
    /// Direction (+1 / -1) of each spin started so far.
    spin_dirs: Vec<f32>,
}

/// This frame's result.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct MovesNow {
    /// Banked view: -1 left .. 1 right, already scaled by the feel.
    pub bank_lane: f32,
    /// Banked view: 0 home .. 1 fully banked, scaled by the feel.
    pub bank_side: f32,
    /// Straight-across view: -1 left .. 1 right (always a full roll).
    pub straight: f32,
    /// Edge-on view: 0 top-down .. -1 / 1 level with the grid, tipped to
    /// one side or the other (alternating per visit).
    pub edge: f32,
    /// Spin roll, degrees. Only ever grows away from 0 (0, 360, 720...).
    pub spin: f32,
    /// Spin orbit, degrees (0 unless `spin.orbit`).
    pub spin_orbit: f32,
    /// Sideways home: -1 / 1, which way `across` turns the picture
    /// (alternates each time it comes home).
    pub across: f32,
}

impl MovesNow {
    /// `moves.lane`: -1 left .. 1 right, whichever side view it is in.
    pub fn lane(&self) -> f32 {
        (self.bank_lane + self.straight).clamp(-1.0, 1.0)
    }
    /// `moves.side`: 0 at home .. 1 fully turned to a side.
    pub fn side(&self) -> f32 {
        (self.bank_side + self.straight.abs()).clamp(0.0, 1.0)
    }
}

impl MovesNow {
    /// How to turn the authored camera: [orbit angle, elevation, sideways
    /// look, roll], degrees (look in scene units). Banked: swing, tilt and
    /// roll. Straight: a quarter-turn roll, level. Edge-on: a quarter turn
    /// down, level with the grid. Spins add on top.
    /// `across` (degrees) turns everything sideways, e.g. 90 so the stream
    /// crosses a landscape screen instead of running down it.
    pub fn turn(&self, swing: f32, tilt: f32, shift: f32, roll: f32, across: f32) -> [f32; 4] {
        let r = roll * self.bank_lane + 90.0 * self.straight + across * self.across;
        // WHY tilt follows the side's sign but swing and shift don't: with the
        // orbit's z axis, elevation is the camera's screen-sideways move and
        // the angle its screen-up/down move. Mirror leans must mirror on screen.
        [swing * self.bank_side + self.spin_orbit, -tilt * self.bank_lane - 90.0 * self.edge, shift * self.bank_side, self.spin - r]
    }
}

/// One-pole smoother (the same maths as the `smooth:` operator).
fn smooth(state: &mut Option<f32>, x: f32, tau: f32, dt: f32) -> f32 {
    let prev = state.unwrap_or(x);
    let a = if tau <= 0.0 { 1.0 } else { 1.0 - (-dt / tau).exp() };
    let y = prev + (x - prev) * a;
    *state = Some(y);
    y
}

/// Overall stem energy: every voice's loudness (not the full mix), or the
/// mix alone when there are no stems.
fn stem_energy(frame: &FrameContext) -> f32 {
    let mut names: Vec<&String> = frame.signal_index.keys().filter(|n| n.ends_with(".rms") && *n != "mix.rms").collect();
    names.sort(); // WHY: add in a fixed order, so the sum is always identical
    let sum: f32 = if names.is_empty() { frame.value("mix.rms") } else { names.iter().map(|n| frame.value(n)).sum() };
    (sum * 0.4).max(0.0).powf(1.5)
}

/// Smoothstep: starts and ends gently.
fn ease(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    p * p * (3.0 - 2.0 * p)
}

/// When spins start: section changes and/or strong hits, at most one per
/// `cooldown`. Fixed by the analysis, so the same for every playback.
pub fn spin_times(s: &Spin, grid: &Grid, voice_events: &HashMap<String, Vec<(f64, f32)>>) -> Vec<f64> {
    let mut all: Vec<f64> = Vec::new();
    if s.on_sections {
        all.extend(grid.section_starts().into_iter().filter(|&t| t > 0.5));
    }
    if let Some(events) = s.voice.as_ref().and_then(|v| voice_events.get(v)) {
        all.extend(events.iter().filter(|(_, strength)| *strength >= s.threshold).map(|(t, _)| *t));
    }
    all.sort_by(f64::total_cmp);
    let mut out: Vec<f64> = Vec::new();
    for t in all {
        if out.last().is_none_or(|&last| grid.cycles(s.cooldown, t) - grid.cycles(s.cooldown, last) >= 1.0) {
            out.push(t);
        }
    }
    out
}

impl MovesState {
    /// Advance to `frame.t` and return where the camera should be.
    pub fn step(&mut self, m: &Moves, frame: &FrameContext, grid: &Grid, voice_events: &HashMap<String, Vec<(f64, f32)>>) -> MovesNow {
        let (t, dt) = (frame.t, frame.dt.max(0.0));
        // Jumped back (seek or loop): start afresh.
        if t < self.last_t {
            let spins = self.spins.take();
            *self = MovesState { spins, ..MovesState::default() };
        }
        self.last_t = t;

        // The feel of the track: 0 calm .. 1 intense.
        let feel = if m.calm_with_energy {
            let e = smooth(&mut self.energy, stem_energy(frame), 0.8, dt);
            smooth(&mut self.feel, e, 3.0, dt).clamp(0.0, 1.0)
        } else {
            1.0
        };

        // Lean = pan now minus its recent average, so an off-centre or
        // near-mono mix still leans both ways about equally.
        let lean = match &m.steer_by {
            Some(voice) => {
                let pan = frame.value(&format!("{voice}.pan"));
                let now = smooth(&mut self.pan_now, pan, PAN_NOW, dt);
                let avg = smooth(&mut self.pan_avg, pan, m.compare_over, dt);
                now - avg
            }
            None => 0.0,
        };
        let want = if lean > m.sensitivity {
            1
        } else if lean < -m.sensitivity {
            -1
        } else {
            0
        };

        if self.side != 0 {
            self.away_time[usize::from(self.side > 0)] += f64::from(dt);
        }

        // Start sideways one way; each homecoming flips it.
        if self.slot.is_none() && m.across != 0.0 {
            (self.aim[4], self.from[4]) = (1.0, 1.0);
        }
        // Decide only on the first frame of each slot (bar line etc.).
        let slot = grid.cycles(m.every, t).floor() as i64;
        if self.slot != Some(slot) {
            self.slot = Some(slot);
            self.choose(m, want, feel, slot, t);
        }

        let p = self.pose_at(m.turn_time, t);
        // Calm passages bank less: 1 - calmness when calm, 1 when intense.
        let scale = 1.0 - m.calmness + m.calmness * feel;
        let (spin, spin_orbit) = match &m.spin {
            Some(s) => {
                let a = self.spin_at(s, grid, voice_events, t);
                (a, if s.orbit { a } else { 0.0 })
            }
            None => (0.0, 0.0),
        };
        MovesNow { bank_lane: p[0] * scale, bank_side: p[1] * scale, straight: p[2], edge: p[3], spin, spin_orbit, across: p[4] }
    }

    /// One decision per slot: leave home for the leaning side, or come home.
    fn choose(&mut self, m: &Moves, want: i32, feel: f32, slot: i64, t: f64) {
        let v = &m.views;
        self.held += 1;
        let next = if self.side == 0 {
            // Home: leave once the home stay is over and the sound leans.
            let can_leave = slot >= self.home_until && (v.banked || v.straight);
            if want == 0 || !can_leave {
                return;
            }
            // Banked or straight? Both on: a fixed coin flip per slot, where
            // intense passages favour straight (25 % calm .. 75 % intense).
            let straight = match (v.banked, v.straight) {
                (true, true) => hash01(slot) < 0.25 + 0.5 * feel,
                (b, _) => !b,
            };
            // Keep both edges even: a side that already had well over half
            // of the away time is visited mirrored. WHY: many mixes lean one
            // way more often, yet the stream should come from both edges.
            let [l, r] = self.away_time;
            let mine = if want > 0 { r } else { l };
            self.cause = want;
            let want = if l + r > 8.0 && mine > 0.55 * (l + r) { -want } else { want };
            self.side = want;
            let d = want as f32;
            // Excursions keep the current sideways direction.
            let a = self.aim[4];
            if straight { [0.0, 0.0, d, 0.0, a] } else { [d, d.abs(), 0.0, 0.0, a] }
        } else {
            // Away: come home when the lean fades or flips (always via the
            // middle), or after a few slots anyway.
            let tired = self.held >= 2 && hash01(slot.wrapping_mul(7).wrapping_add(3)) < 0.5;
            if want == self.cause && !tired {
                return;
            }
            // Stay home for (flat share / away share) times as long as the
            // excursion lasted, at least one slot.
            let f = m.flat.clamp(0.0, 0.95);
            let stay = ((self.held as f32) * f / (1.0 - f)).round().max(1.0) as i64;
            self.home_until = slot + stay;
            self.side = 0;
            self.homecomings += 1;
            // Alternate the two flat views (when both are on).
            let edge = v.edge_on && (!v.top_down || self.homecomings.is_multiple_of(2));
            // WHY alternate: tipping the same way every time made the stream
            // always flow from the centre to the left.
            let tip = if !edge {
                0.0
            } else {
                self.edge_visits += 1;
                if self.edge_visits % 2 == 1 { 1.0 } else { -1.0 }
            };
            // WHY flip: a sideways stream always flowing one way would favour
            // one side; alternating keeps both even.
            [0.0, 0.0, 0.0, tip, -self.aim[4]]
        };
        self.held = 0;
        self.from = self.pose_at(m.turn_time, t);
        self.aim = next;
        self.since = t;
    }

    /// The glide at `t`: covers ~63 % of the way in `turn` seconds and
    /// settles over about three times that.
    fn pose_at(&self, turn: f32, t: f64) -> Pose {
        let k = if turn <= 0.0 { 0.0 } else { (-((t - self.since).max(0.0) as f32) / turn).exp() };
        std::array::from_fn(|i| self.aim[i] + (self.from[i] - self.aim[i]) * k)
    }

    /// Total spin roll at `t`, degrees. WHY it only accumulates: a finished
    /// turn is already back where it started (360° later), so it never has
    /// to unwind, and each new turn starts from there.
    fn spin_at(&mut self, s: &Spin, grid: &Grid, voice_events: &HashMap<String, Vec<(f64, f32)>>, t: f64) -> f32 {
        if self.spins.as_ref().is_none_or(|(old, _)| old != s) {
            self.spins = Some((s.clone(), spin_times(s, grid, voice_events)));
            self.spin_dirs.clear();
        }
        let times = &self.spins.as_ref().expect("just built").1;
        let started = times.partition_point(|&x| x <= t);
        // Direction: always the other way from last time. WHY not the stereo
        // side: most mixes lean one way, so spins kept turning the same way
        // and the picture always seemed to swing off to the left.
        while self.spin_dirs.len() < started {
            let last = self.spin_dirs.last().copied().unwrap_or(-1.0);
            self.spin_dirs.push(-last);
        }
        let mut total = 0.0;
        for (i, dir) in self.spin_dirs.iter().take(started).enumerate() {
            let p = (grid.cycles(s.time, t) - grid.cycles(s.time, times[i])) as f32;
            total += dir * 360.0 * ease(p);
        }
        total
    }
}

/// Turn a camera offset (eye minus target) like an orbit about the z axis:
/// `angle` walks around it, `elevation` lifts towards it (degrees).
/// Used when `camera.pos` is a plain point rather than an orbit.
pub fn turn_offset(o: Vec3, angle: f32, elevation: f32) -> Vec3 {
    let r = o.length();
    if r < 1e-6 {
        return o;
    }
    let a = o.y.atan2(o.x) + angle.to_radians();
    let e = (o.z / r).clamp(-1.0, 1.0).asin() + elevation.to_radians();
    Vec3::new(e.cos() * a.cos(), e.cos() * a.sin(), e.sin()) * r
}

/// `views:` written out by name (for saving).
pub fn view_names(v: &Views) -> Vec<&'static str> {
    [(v.top_down, "top_down"), (v.banked, "banked"), (v.straight, "straight"), (v.edge_on, "edge_on")]
        .into_iter()
        .filter(|(on, _)| *on)
        .map(|(_, n)| n)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_file::model::{Moves, Period};
    use std::sync::Arc;

    fn moves() -> Moves {
        Moves { every: Period::Seconds(1.0), flat: 0.0, ..Moves::default() }
    }

    fn frame(t: f64, dt: f32, pan: f32, rms: f32) -> FrameContext {
        let index: HashMap<String, usize> = [("mix.pan".to_string(), 0), ("bass.rms".to_string(), 1)].into();
        FrameContext { t, dt, signals: vec![pan, rms], signal_index: Arc::new(index), ..FrameContext::default() }
    }

    /// Run 0..`until` s at `fps`; pan steps to `pan` at 4 s. Returns the
    /// result at every whole tenth of a second.
    fn run(m: &Moves, fps: f32, pan: f32, rms: f32, until: f64) -> Vec<MovesNow> {
        let (grid, events) = (Grid::fixed(120.0, 4), HashMap::new());
        let mut st = MovesState::default();
        let mut out = Vec::new();
        for i in 0..=(until * fps as f64) as usize {
            let t = i as f64 / fps as f64;
            let r = st.step(m, &frame(t, 1.0 / fps, if t >= 4.0 { pan } else { 0.0 }, rms), &grid, &events);
            let tenths = t * 10.0;
            if (tenths - tenths.round()).abs() < 1e-6 {
                out.push(r);
            }
        }
        out
    }

    /// `across` flips the sideways direction on each homecoming, so a
    /// landscape stream flows each way for about the same time.
    #[test]
    fn across_alternates_evenly() {
        let m = Moves { calmness: 0.0, across: 90.0, flat: 0.6, turn_time: 0.5, ..moves() };
        let (grid, events) = (Grid::fixed(120.0, 4), HashMap::new());
        let mut st = MovesState::default();
        let (mut ways, mut flips, mut last) = ([0.0f64; 2], 0, 1.0f32);
        for i in 0..(240 * 30) {
            let t = i as f64 / 30.0;
            // The sound swings left and right every 3 s.
            let pan = if (t / 3.0) as i64 % 2 == 0 { 0.3 } else { -0.3 };
            let r = st.step(&m, &frame(t, 1.0 / 30.0, pan, 1.0), &grid, &events);
            if r.across.abs() > 0.9 {
                ways[usize::from(r.across > 0.0)] += 1.0 / 30.0;
                if r.across.signum() != last {
                    (flips, last) = (flips + 1, r.across.signum());
                }
            }
        }
        assert!(flips >= 4, "flips {flips}");
        let share = ways[1] / (ways[0] + ways[1]);
        assert!((0.35..0.65).contains(&share), "{ways:?}");
    }

    #[test]
    fn leans_choose_left_centre_right() {
        let m = Moves { calmness: 0.0, ..moves() };
        let at = |pan| run(&m, 60.0, pan, 1.0, 6.5)[65];
        assert!(at(0.2).bank_lane > 0.3, "right");
        assert!(at(-0.2).bank_lane < -0.3, "left");
        assert_eq!(at(0.0), MovesNow::default(), "centre");
        // A lean smaller than the sensitivity counts as centred.
        let deaf = Moves { sensitivity: 0.5, ..m.clone() };
        assert_eq!(run(&deaf, 60.0, 0.2, 1.0, 6.5)[65], MovesNow::default());
    }

    #[test]
    fn changes_wait_for_the_slot_then_glide() {
        let m = Moves { calmness: 0.0, every: Period::Seconds(2.0), ..moves() };
        let r = run(&m, 60.0, 0.2, 1.0, 9.0);
        // The pan moves at 4.0 s, but the lean needs a moment to pass the
        // threshold, so nothing happens until the next slot line at 6 s...
        assert_eq!(r[59], MovesNow::default());
        // ...then it glides: ~1/3 of the way after 1 s, ~2/3 after 2.5 s.
        let (a, b) = (r[70].bank_lane, r[85].bank_lane);
        assert!(a > 0.2 && a < 0.5, "{a}");
        assert!(b > 0.6 && b < 0.7, "{b}");
    }

    #[test]
    fn calm_passages_bank_less() {
        let m = Moves { calmness: 0.8, ..moves() };
        let calm = run(&m, 60.0, 0.2, 0.0, 6.5)[65].bank_lane;
        let loud = run(&m, 60.0, 0.2, 5.0, 6.5)[65].bank_lane;
        assert!((calm / loud - 0.2).abs() < 0.02, "{calm} {loud}"); // 1 - 0.8
        let ignore = Moves { calmness: 0.0, ..m.clone() };
        assert!((run(&ignore, 60.0, 0.2, 0.0, 6.5)[65].bank_lane - loud).abs() < 0.01);
    }

    #[test]
    fn straight_view_rolls_fully_and_comes_home_flat() {
        let views = Views { top_down: false, banked: false, straight: true, edge_on: true };
        let m = Moves { views, turn_time: 0.5, ..moves() };
        let r = run(&m, 60.0, -0.2, 0.0, 26.0);
        assert!(r.iter().any(|x| x.straight < -0.9), "full roll even when calm");
        // The lean fades as the average catches up: back home, edge-on.
        let end = r.last().unwrap();
        assert!(end.straight.abs() < 0.05 && end.edge.abs() > 0.95, "{end:?}");
    }

    #[test]
    fn spins_accumulate_and_alternate() {
        let s = Spin { on_sections: false, voice: Some("drums".into()), threshold: 0.5, cooldown: Period::Seconds(4.0), time: Period::Seconds(2.0), orbit: true };
        let m = Moves { spin: Some(s.clone()), steer_by: None, ..moves() };
        let events: HashMap<String, Vec<(f64, f32)>> = [("drums".into(), vec![(1.0, 0.9), (2.0, 0.9), (6.0, 0.2), (7.0, 0.9)])].into();
        let grid = Grid::fixed(120.0, 4);
        // Too soon (2 s) and too weak (6 s) hits are skipped.
        assert_eq!(spin_times(&s, &grid, &events), vec![1.0, 7.0]);
        let mut st = MovesState::default();
        let mut at = |t: f64| st.step(&m, &frame(t, 0.1, 0.0, 0.0), &grid, &events);
        assert_eq!(at(0.5).spin, 0.0);
        assert_eq!(at(3.5).spin.abs(), 360.0); // one whole turn
        let back = at(9.5);
        assert_eq!(back.spin, 0.0, "no clear side: the second turn goes the other way");
        assert_eq!(back.spin_orbit, back.spin);
    }

    #[test]
    fn same_at_any_frame_rate() {
        let m = Moves { flat: 0.6, ..moves() };
        let (a, b) = (run(&m, 60.0, 0.2, 1.0, 12.0), run(&m, 240.0, 0.2, 1.0, 12.0));
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(&b) {
            assert!((x.lane() - y.lane()).abs() < 0.03 && (x.edge - y.edge).abs() < 0.03, "{x:?} {y:?}");
        }
        assert_eq!(run(&m, 60.0, 0.2, 1.0, 12.0), a, "same input, same output");
    }

    /// Where the stream (travelling world -y, down the grid) enters the
    /// screen from, for cruise's camera: -1 left edge, 1 right edge.
    fn entry_edge(n: MovesNow) -> Vec3 {
        use crate::camera::{Camera, Projection};
        use glam::Quat;
        let [angle, elev, shift, roll] = n.turn(25.0, 35.0, 0.9, 70.0, 0.0);
        let (a, e) = (angle.to_radians(), elev.to_radians());
        // The same orbit maths as `runtime::position_turned` (axis z).
        let centre = Vec3::new(0.0, 0.3, 0.0);
        let local = Vec3::new(e.cos() * a.cos(), e.cos() * a.sin(), e.sin()) * 2.8;
        let pos = centre + Quat::from_rotation_arc(Vec3::Z, Vec3::Z) * local;
        let target = centre + Vec3::X * shift;
        let cam = Camera { pos, target, roll, fov: 55.0, projection: Projection::Perspective, ..Camera::default() };
        let vp = cam.view_proj(16.0 / 9.0);
        let p0 = vp.project_point3(target);
        let p1 = vp.project_point3(target - Vec3::Y * 0.3);
        // It enters from the side opposite to where it travels on screen.
        -(p1 - p0)
    }

    #[test]
    fn right_lean_enters_from_the_right_on_screen() {
        let bank = |d: f32| MovesNow { bank_lane: d, bank_side: d.abs(), ..MovesNow::default() };
        let straight = |d: f32| MovesNow { straight: d, ..MovesNow::default() };
        for view in [bank, straight] {
            let (r, l) = (entry_edge(view(1.0)), entry_edge(view(-1.0)));
            assert!(r.x > 0.0 && r.x > r.y.abs() * 0.5, "right lean: from the right edge {r}");
            // Mirror images: same strength, opposite side.
            assert!((r.x + l.x).abs() < 0.02 && (r.y - l.y).abs() < 0.02, "{r} {l}");
        }
    }

    /// The two edge-on tips are mirror images on screen, so alternating
    /// them balances left and right.
    #[test]
    fn edge_on_tips_mirror_on_screen() {
        let tip = |e: f32| entry_edge(MovesNow { edge: e, ..MovesNow::default() });
        let (a, b) = (tip(1.0), tip(-1.0));
        assert!((a.x + b.x).abs() < 0.02 && (a.y - b.y).abs() < 0.02, "{a} {b}");
    }

    #[test]
    fn turning_a_point_matches_an_orbit() {
        let o = turn_offset(Vec3::new(2.0, 0.0, 0.0), 90.0, 0.0);
        assert!((o - Vec3::new(0.0, 2.0, 0.0)).length() < 1e-5);
    }
}

