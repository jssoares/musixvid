//! Spawners: short-lived instances of a template entity, created when a
//! musical event happens (see `Spawner` and docs/scene-format.md).
//!
//! WHY a replay design: which instances are alive at time `t` depends only
//! on the trigger times before `t` (threshold, cooldown, max, life). So when
//! the playhead jumps backwards we simply clear everything and replay the
//! triggers from the start. Playing, seeking and restarting therefore always
//! give the same set of instances.
//!
//! With `lead`, each instance is created `lead` BEFORE its event. Creation
//! times are in the same order as event times, so we simply walk the triggers
//! by creation time: a trigger is "reached" once its creation time has passed,
//! which may be up to `lead` before the event itself (the look-ahead).

use super::eval::{Inst, acc_at, hash01};
use super::grid::Grid;
use super::model::*;

/// One live instance.
#[derive(Debug, Clone)]
pub struct Instance {
    /// When it was spawned (seconds).
    pub spawn_t: f64,
    /// When its musical event happens (= `spawn_t` unless the spawner has a `lead`).
    pub event_t: f64,
    /// Which trigger spawned it (seeds come from this, not a global RNG).
    pub index: usize,
    /// Strength of the spawning event, frozen.
    pub strength: f32,
    /// Its own copy of the template (so smoothers etc. are per instance);
    /// made on first evaluation, so replays after a seek stay cheap.
    pub entity: Option<Template>,
    /// Its mass key (`instance_key`), made once on first evaluation rather
    /// than formatted again every frame.
    pub key: Option<String>,
    /// Extra offset from wells pulling on each other (see `wells.rs`),
    /// added on top of the template's `pos`.
    pub drift: glam::Vec3,
    /// Swallowed by another well: ends early (dropped on the next advance).
    pub merged: bool,
    /// `swallow`: being drawn into the well that swallowed it (it shrinks
    /// on the way and is gone `swallow` seconds after `t0`).
    pub swallowed: Option<Swallowed>,
    /// `swallow`: holes this one has swallowed; it grows by each over
    /// `swallow` seconds, with a ringdown wobble.
    pub grows: Vec<Grow>,
}

/// A hole being swallowed (see `Instance::swallowed`).
#[derive(Debug, Clone, PartialEq)]
pub struct Swallowed {
    /// When its rim touched the bigger one's.
    pub t0: f64,
    /// The survivor's mass key.
    pub into: String,
}

/// What a hole gains from one it swallowed (see `Instance::grows`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grow {
    pub t0: f64,
    /// Pull added (the swallowed hole's, when they touched).
    pub strength: f32,
    /// Reach added, so the areas add up: sqrt(r1^2 + r2^2) - r1.
    pub radius: f32,
}

/// `swallow`: how far (0..1, smooth) a swallow that started at `t0` is.
pub fn swallow_ease(sp: &Spawner, t0: f64, t: f64) -> f32 {
    let u = (((t - t0) / sp.swallow.max(1e-3) as f64) as f32).clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

/// `swallow`: a survivor's (pull added, reach added, wobble) at `t` from its
/// swallows: each gain eases in over `swallow` seconds, and each merge
/// rings it like a struck bell (`ringdown` x `ring_freq`, or a gentle
/// default), starting from zero so nothing jumps.
pub fn growth(sp: &Spawner, grows: &[Grow], t: f64) -> (f32, f32, f32) {
    let (ring, freq) = if sp.ringdown > 0.0 { (sp.ringdown, sp.ring_freq.max(0.5)) } else { (0.3, 1.0) };
    let mut out = (0.0, 0.0, 0.0);
    for g in grows.iter().filter(|g| t >= g.t0) {
        let e = swallow_ease(sp, g.t0, t);
        let s = (t - g.t0) as f32;
        out.0 += g.strength * e;
        out.1 += g.radius * e;
        out.2 += ring * (std::f32::consts::TAU * freq * s).sin() * (-1.5 * s / sp.swallow.max(1e-3)).exp();
    }
    out.2 = out.2.clamp(-1.0, 1.0);
    out
}

/// The running state of one spawner.
#[derive(Debug, Clone)]
pub struct SpawnerRun {
    /// (time, strength) of every possible trigger, sorted by time.
    triggers: Vec<(f64, f32)>,
    /// Next trigger not yet looked at.
    next: usize,
    /// Playhead seen last frame (to spot backwards seeks).
    last_t: f64,
    /// Time of the latest spawn (for `cooldown`).
    last_spawn: Option<f64>,
    /// Hash of the spawner id, mixed into each instance's seeds.
    id_hash: u64,
    pub instances: Vec<Instance>,
}

impl SpawnerRun {
    pub fn new(sp: &Spawner, mut triggers: Vec<(f64, f32)>) -> SpawnerRun {
        triggers.sort_by(|a, b| a.0.total_cmp(&b.0));
        if let Some(f) = &sp.formation
            && f.charge > 0.0
        {
            let hits = triggers.iter().filter(|t| t.1 >= sp.threshold).count();
            triggers = build_up(&triggers, sp.threshold, f);
            // MUSIXVID_RELEASES=1: print when the drive releases (for tuning).
            if std::env::var_os("MUSIXVID_RELEASES").is_some() {
                let at: Vec<String> = triggers.iter().map(|t| format!("{:.2}s@{:.2}", t.0, t.1)).collect();
                eprintln!("formation {}: {hits} hits -> {} releases: {}", sp.id, triggers.len(), at.join(" "));
            }
        }
        // FNV-1a: a tiny stable string hash (std's hasher may change between versions).
        let id_hash = sp.id.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
        SpawnerRun { triggers, next: 0, last_t: f64::NEG_INFINITY, last_spawn: None, id_hash, instances: Vec::new() }
    }

    /// After a live edit (e.g. a slider on a card): take over the running
    /// state of the same spawner from before the edit, so the things it
    /// made keep their drift, swallows and growth, and a hole that was
    /// swallowed stays gone. Only done when the triggers are exactly the
    /// same (otherwise the old state doesn't fit; returns false and the
    /// spawner replays from its triggers as before). Each kept thing copies
    /// the (maybe edited) template again on its next frame, so the edit
    /// shows on it straight away.
    pub fn carry_from(&mut self, old: SpawnerRun) -> bool {
        if old.triggers != self.triggers || old.id_hash != self.id_hash {
            return false;
        }
        self.next = old.next;
        self.last_t = old.last_t;
        self.last_spawn = old.last_spawn;
        self.instances = old.instances;
        for inst in &mut self.instances {
            inst.entity = None;
        }
        true
    }

    /// Move the playhead to `t`: spawn from triggers passed, drop expired.
    pub fn advance(&mut self, sp: &Spawner, grid: &Grid, t: f64) {
        self.advance_gated(sp, grid, t, &mut |_, _| true);
    }

    /// `advance`, but each new instance must also pass `gate` (given its
    /// source values and `wander` offset at creation; `min_gap`).
    pub fn advance_gated(&mut self, sp: &Spawner, grid: &Grid, t: f64, gate: &mut dyn FnMut(&Inst, glam::Vec3) -> bool) {
        if t < self.last_t {
            // Seek backwards (or restart): forget everything and replay.
            self.next = 0;
            self.last_spawn = None;
            self.instances.clear();
        }
        // Look ahead: admit every event whose instance should already have
        // been created, i.e. events up to `lead` in the future.
        while let Some(&(te, strength)) = self.triggers.get(self.next)
            && created_at(sp, grid, te) <= t
        {
            self.admit(sp, grid, te, strength, self.next, gate);
            self.next += 1;
        }
        self.instances.retain(|i| alive(sp, grid, i, t));
        self.last_t = t;
    }

    /// Event times of every instance this spawner makes over the whole
    /// track (threshold, cooldown and max applied, as `advance` would).
    /// For the timeline's markers; leaves `self` untouched.
    pub fn spawn_times(&self, sp: &Spawner, grid: &Grid) -> Vec<f64> {
        let mut dry = SpawnerRun { triggers: Vec::new(), next: 0, last_t: f64::NEG_INFINITY, last_spawn: None, id_hash: self.id_hash, instances: Vec::new() };
        let mut out = Vec::new();
        for (i, &(te, strength)) in self.triggers.iter().enumerate() {
            let before = dry.last_spawn;
            dry.admit(sp, grid, te, strength, i, &mut |_, _| true);
            if dry.last_spawn != before {
                out.push(te);
            }
        }
        out
    }

    /// Apply threshold, cooldown and max to one trigger (event at `te`).
    /// Cooldown is measured between event times; `max` counts instances
    /// alive when the new one would be created.
    fn admit(&mut self, sp: &Spawner, grid: &Grid, te: f64, strength: f32, index: usize, gate: &mut dyn FnMut(&Inst, glam::Vec3) -> bool) {
        let ts = created_at(sp, grid, te);
        if strength < sp.threshold {
            return;
        }
        if let (Some(cd), Some(last)) = (sp.cooldown, self.last_spawn)
            && grid.cycles(cd, te) - grid.cycles(cd, last) < 1.0
        {
            return;
        }
        self.instances.retain(|i| alive(sp, grid, i, ts));
        if self.instances.len() >= sp.max {
            if !sp.replace_oldest {
                return;
            }
            self.instances.remove(0);
        }
        let inst = Instance { spawn_t: ts, event_t: te, index, strength, entity: None, key: None, drift: glam::Vec3::ZERO, merged: false, swallowed: None, grows: Vec::new() };
        if sp.min_gap > 0.0 && !gate(&self.inst_values(sp, grid, &inst, ts), self.roam(sp, &inst, ts)) {
            return;
        }
        self.last_spawn = Some(te);
        self.instances.push(inst);
    }

    /// The per-instance source values for `inst` at time `t`.
    pub fn inst_values(&self, sp: &Spawner, grid: &Grid, inst: &Instance, t: f64) -> Inst {
        let seed = |k: u64| hash01(self.id_hash.wrapping_add((inst.index as u64) * 2 + k) as i64);
        Inst {
            age: age(sp, grid, inst.spawn_t, t).clamp(0.0, 1.0) as f32,
            age_s: (t - inst.spawn_t).max(0.0) as f32,
            strength: inst.strength,
            seed: seed(0),
            seed2: seed(1),
            mass: 0.0, // filled in by the runtime (it owns the GPU readback)
            arrival: arrival(sp, grid, inst, t) as f32,
            to_event: (inst.event_t - t) as f32,
            store: store_left(sp, inst.spawn_t, t),
            born: Some(inst.spawn_t),
        }
    }

    /// `wander`/`reach`: where the instance has strayed to from its `pos`
    /// at `t` (xy; zero when `wander` is 0). Its own smooth path: three
    /// slow sines per axis with frequencies and phases from its seed, so
    /// no two instances move alike and the path never repeats in a song.
    /// A pure function of time, so seeking gives the same place.
    pub fn roam(&self, sp: &Spawner, inst: &Instance, t: f64) -> glam::Vec3 {
        if sp.wander <= 0.0 || sp.reach <= 0.0 {
            return glam::Vec3::ZERO;
        }
        // Distance travelled along the path, in units of `reach`.
        let s = (t - inst.spawn_t).max(0.0) as f32 * sp.wander / sp.reach;
        let r = |k: u64| hash01(self.id_hash.wrapping_add((inst.index as u64) * 16 + 100 + k) as i64);
        let axis = |o: u64| {
            [(0.5, 0.55), (0.3, 1.13), (0.2, 1.91)]
                .iter()
                .enumerate()
                .map(|(j, &(amp, f))| {
                    let freq = f * (0.75 + 0.5 * r(o + 2 * j as u64));
                    let phase = std::f32::consts::TAU * r(o + 2 * j as u64 + 1);
                    // Each sine starts at 0 so the instance is born at `pos`.
                    amp * ((freq * s + phase).sin() - phase.sin())
                })
                .sum::<f32>()
        };
        glam::Vec3::new(axis(0), axis(8), 0.0) * sp.reach
    }
}

/// Share of the spawner's `store` an instance born at `spawn_t` still holds
/// at `t` (1 full .. 0 empty; always 1 without a store).
/// `formation.charge`: hits (at or above `threshold`) fill a store by
/// `charge * strength`; it leaks `leak` per second; when it reaches
/// `release`, one release fires at that hit and the store empties. The
/// release's strength grows with how far the store overshot. Pure over
/// the trigger list, so live, `--snapshot` and `--video` agree.
pub fn build_up(triggers: &[(f64, f32)], threshold: f32, f: &super::model::Formation) -> Vec<(f64, f32)> {
    let (mut store, mut last, mut out) = (0.0f32, f64::NEG_INFINITY, Vec::new());
    for &(t, s) in triggers {
        if s < threshold {
            continue;
        }
        if last.is_finite() {
            store = (store - f.leak * (t - last) as f32).max(0.0);
        }
        last = t;
        store += f.charge * s;
        if store >= f.release {
            let over = store / f.release - 1.0;
            out.push((t, (0.4 + 0.3 * s + 1.5 * over).clamp(threshold.max(0.3), 1.0)));
            store = 0.0;
        }
    }
    out
}

pub fn store_left(sp: &Spawner, spawn_t: f64, t: f64) -> f32 {
    if sp.store <= 0.0 {
        return 1.0;
    }
    let used = match sp.drain.as_ref().map(|d| &d.source) {
        Some(Source::Accumulate(a)) => acc_at(&a.table, 0.0, t) - acc_at(&a.table, 0.0, spawn_t),
        _ => (t - spawn_t).max(0.0) as f32,
    };
    (1.0 - used / sp.store).clamp(0.0, 1.0)
}

/// Still around at `t`: not swallowed, within its life, store not empty.
fn alive(sp: &Spawner, grid: &Grid, i: &Instance, t: f64) -> bool {
    !i.merged && (age(sp, grid, i.spawn_t, t) < 1.0 || dying(sp, grid, i, t).is_some()) && (sp.store <= 0.0 || t < i.spawn_t || store_left(sp, i.spawn_t, t) > 0.0)
}

/// `fade_out`: how far through dying away the instance is at `t` (0 when
/// its `life` ends .. 1 when it is gone), or None while it is still in its
/// life, already gone, or the spawner has no `fade_out`. A pure function
/// of the playhead (seek-safe).
pub fn dying(sp: &Spawner, grid: &Grid, i: &Instance, t: f64) -> Option<f32> {
    if sp.fade_out <= 0.0 || age(sp, grid, i.spawn_t, t) < 1.0 {
        return None;
    }
    // When its life ended: bisect (age only grows with time).
    let (mut lo, mut hi) = (i.spawn_t, t);
    for _ in 0..40 {
        let mid = 0.5 * (lo + hi);
        if age(sp, grid, i.spawn_t, mid) < 1.0 { lo = mid } else { hi = mid }
    }
    let tau = ((t - hi) / sp.fade_out as f64) as f32;
    (tau < 1.0).then_some(tau.max(0.0))
}

/// `fade_out`/`ringdown`/`ring_freq`: what a dying black hole's pull and
/// reach are multiplied by, `tau` (0..1) through dying away, `bounce`
/// 0..1 how strong the hole is (weak holes just fade). (pull, reach):
/// a smooth fall to nothing (flat at both ends) with decaying wobbles that
/// start from zero, so nothing jumps.
pub fn death_shape(sp: &Spawner, tau: f32, bounce: f32) -> (f32, f32) {
    let tau = tau.clamp(0.0, 1.0);
    let env = 1.0 - tau * tau * (3.0 - 2.0 * tau);
    let s = tau * sp.fade_out;
    let wob = sp.ringdown * bounce.clamp(0.0, 1.0) * (std::f32::consts::TAU * sp.ring_freq * s).sin() * (-3.0 * tau).exp();
    (env * (1.0 + 0.6 * wob), (1.0 - 0.3 * tau) * (1.0 + 0.25 * wob))
}

/// The name a spawned instance's mass is stored under (see `SinkState::key`).
pub fn instance_key(spawner_id: &str, index: usize) -> String {
    format!("{spawner_id}#{index}")
}

/// How far through its life an instance spawned at `spawn_t` is at `t`
/// (musical lives follow the beat grid, so `8bars` bends with the tempo).
fn age(sp: &Spawner, grid: &Grid, spawn_t: f64, t: f64) -> f64 {
    grid.cycles(sp.life, t) - grid.cycles(sp.life, spawn_t)
}

/// When the instance for an event at `te` is created: `lead` earlier.
fn created_at(sp: &Spawner, grid: &Grid, te: f64) -> f64 {
    if lead_is_zero(sp.lead) { te } else { grid.before(sp.lead, te) }
}

fn lead_is_zero(lead: Period) -> bool {
    matches!(lead, Period::Seconds(n) | Period::Beats(n) | Period::Bars(n) if n <= 0.0)
}

/// 0 at creation, 1 on the event, then keeps rising at the same pace (in
/// `lead` units, so a 7-bar lead reaches 2 seven bars after the hit).
/// Without a lead the instance is "already there": always 1.
fn arrival(sp: &Spawner, grid: &Grid, inst: &Instance, t: f64) -> f64 {
    if lead_is_zero(sp.lead) {
        return 1.0;
    }
    // WHY cycles: they are linear in the lead's unit and differ by exactly
    // 1 between creation and event (see `Grid::before`).
    (grid.cycles(sp.lead, t) - grid.cycles(sp.lead, inst.spawn_t)).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_file::parse_scene;

    fn white(extra: &str) -> Spawner {
        let text = format!(
            "spawners:\n  - id: white\n    on: beat\n    life: 60s\n    max: 3\n    store: 4\n    wander: 0.1\n    reach: 1.0\n{extra}    make: emitter\n    template:\n      pos: [0, 0, 0]\n      rate: {{ from: store, range: [0, 500] }}\n"
        );
        parse_scene(&text, "scene.yaml").unwrap().0.spawners.remove(0)
    }

    /// A live edit keeps what each instance went through: one that was
    /// swallowed (removed) stays gone, and drift is kept.
    #[test]
    fn edit_keeps_instance_state() {
        let sp = white("");
        let grid = Grid::default();
        let triggers = vec![(1.0, 1.0), (2.0, 1.0)];
        let mut run = SpawnerRun::new(&sp, triggers.clone());
        run.advance(&sp, &grid, 2.5);
        assert_eq!(run.instances.len(), 2);
        // The first one was swallowed (the runtime removes merged ones)...
        run.instances.remove(0);
        // ...and the second has drifted.
        run.instances[0].drift = glam::Vec3::X;
        // A slider edit builds a fresh run; it takes over the old state.
        let mut fresh = SpawnerRun::new(&sp, triggers);
        assert!(fresh.carry_from(run));
        fresh.advance(&sp, &grid, 2.6);
        assert_eq!(fresh.instances.len(), 1, "the swallowed one came back");
        assert_eq!(fresh.instances[0].index, 1);
        assert_eq!(fresh.instances[0].drift, glam::Vec3::X);
        // Different triggers: nothing is carried over.
        let mut other = SpawnerRun::new(&sp, vec![(1.5, 1.0)]);
        assert!(!other.carry_from(fresh));
    }

    /// The store empties at the drain rate, then the instance retires
    /// (long before its 60 s life); the level left only ever falls.
    #[test]
    fn store_drains_to_zero_and_retires() {
        let sp = white("");
        let grid = Grid::default();
        let mut run = SpawnerRun::new(&sp, vec![(1.0, 1.0)]);
        run.advance(&sp, &grid, 1.0);
        assert_eq!(run.instances.len(), 1);
        let mut last = 1.0;
        for k in 0..30 {
            let t = 1.0 + k as f64 * 0.1;
            run.advance(&sp, &grid, t);
            if let Some(i) = run.instances.first() {
                let left = run.inst_values(&sp, &grid, i, t).store;
                assert!(left <= last && left > 0.0, "t {t}: {left}");
                last = left;
            }
        }
        assert!((store_left(&sp, 1.0, 3.0) - 0.5).abs() < 1e-5);
        assert_eq!(store_left(&sp, 1.0, 5.0), 0.0);
        run.advance(&sp, &grid, 5.01);
        assert!(run.instances.is_empty(), "an empty white hole retires");

        // A music-driven drain: twice as fast where the table climbs at 2/s.
        let mut sp = white("    drain: { from: level }\n");
        let Some(Source::Accumulate(a)) = sp.drain.as_mut().map(|d| &mut d.source) else { panic!("drain is an accumulate") };
        a.table = (0..600).map(|i| 2.0 * i as f32 * ACC_STEP as f32).collect();
        assert!((store_left(&sp, 1.0, 2.0) - 0.5).abs() < 1e-4);
        assert_eq!(store_left(&sp, 1.0, 3.5), 0.0);

        // Without a store: always full, and no wandering without `wander`.
        let mut plain = white("");
        plain.store = 0.0;
        assert_eq!(store_left(&plain, 0.0, 100.0), 1.0);
        plain.wander = 0.0;
        let inst = &run_one(&plain).instances[0];
        assert_eq!(SpawnerRun::new(&plain, vec![]).roam(&plain, inst, 30.0), glam::Vec3::ZERO);
    }

    #[test]
    fn build_up_releases_only_past_the_threshold_and_leaks() {
        let f = crate::scene_file::model::Formation { charge: 1.0, leak: 0.5, release: 3.0, ..Default::default() };
        // Quick full hits: three minus the leak fall just short, the fourth
        // releases; the store then starts again from empty.
        let quick: Vec<(f64, f32)> = (0..6).map(|i| (i as f64 * 0.1, 1.0)).collect();
        let out = build_up(&quick, 0.2, &f);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, quick[3].0);
        // Sparse hits leak away before they add up; weak ones don't count.
        let sparse: Vec<(f64, f32)> = (0..20).map(|i| (i as f64 * 3.0, if i % 2 == 0 { 1.0 } else { 0.1 })).collect();
        assert!(build_up(&sparse, 0.2, &f).is_empty());
    }

    fn run_one(sp: &Spawner) -> SpawnerRun {
        let mut run = SpawnerRun::new(sp, vec![(0.0, 1.0)]);
        run.advance(sp, &Grid::default(), 0.0);
        run
    }

    /// Wandering starts at `pos`, stays within about `reach`, moves smoothly.
    #[test]
    fn roam_is_smooth_and_bounded() {
        let sp = white("");
        let run = run_one(&sp);
        let inst = &run.instances[0];
        assert!(run.roam(&sp, inst, 0.0).length() < 1e-6);
        let mut prev = glam::Vec3::ZERO;
        for k in 1..2000 {
            let p = run.roam(&sp, inst, k as f64 * 0.05);
            assert!(p.length() <= 2.0 * 1.5 + 1e-3);
            assert!((p - prev).length() < 0.05 * 0.1 * 3.0, "step {k}");
            prev = p;
        }
    }

    /// `fade_out`: a dying hole starts whole, ends at nothing, never jumps
    /// between frames, and a weak one does not wobble.
    #[test]
    fn swallow_grows_smoothly_and_rings() {
        let sp = Spawner { swallow: 1.5, ringdown: 0.45, ring_freq: 0.9, ..white("") };
        let g = [Grow { t0: 10.0, strength: 0.4, radius: 0.2 }];
        assert_eq!(growth(&sp, &g, 9.0), (0.0, 0.0, 0.0));
        assert_eq!(growth(&sp, &g, 10.0), (0.0, 0.0, 0.0));
        let (ds, dr, _) = growth(&sp, &g, 11.5);
        assert!((ds - 0.4).abs() < 1e-6 && (dr - 0.2).abs() < 1e-6);
        // No jumps frame to frame (120 Hz), and the wobble dies away.
        for k in 1..1200 {
            let (a, b) = (growth(&sp, &g, 10.0 + k as f64 / 120.0), growth(&sp, &g, 10.0 + (k - 1) as f64 / 120.0));
            assert!((a.0 - b.0).abs() < 0.01 && (a.2 - b.2).abs() < 0.03, "{k}");
        }
        assert!(growth(&sp, &g, 20.0).2.abs() < 0.001);
        assert!((swallow_ease(&sp, 10.0, 10.75) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn death_shape_is_smooth() {
        let sp = Spawner { fade_out: 5.0, ringdown: 1.0, ring_freq: 1.0, ..white("") };
        assert_eq!(death_shape(&sp, 0.0, 1.0), (1.0, 1.0));
        assert!(death_shape(&sp, 1.0, 1.0).0.abs() < 1e-6);
        let mut prev = 1.0;
        for k in 1..=300 {
            let (p, r) = death_shape(&sp, k as f32 / 300.0, 1.0);
            assert!(p >= 0.0 && r > 0.0 && (p - prev).abs() < 0.08, "frame {k}");
            prev = p;
            let weak = death_shape(&sp, k as f32 / 300.0, 0.0).0;
            assert!(weak <= death_shape(&sp, (k - 1) as f32 / 300.0, 0.0).0);
        }
    }
}
