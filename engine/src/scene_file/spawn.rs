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

use super::eval::{Inst, hash01};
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
        // FNV-1a: a tiny stable string hash (std's hasher may change between versions).
        let id_hash = sp.id.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
        SpawnerRun { triggers, next: 0, last_t: f64::NEG_INFINITY, last_spawn: None, id_hash, instances: Vec::new() }
    }

    /// Move the playhead to `t`: spawn from triggers passed, drop expired.
    pub fn advance(&mut self, sp: &Spawner, grid: &Grid, t: f64) {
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
            self.admit(sp, grid, te, strength, self.next);
            self.next += 1;
        }
        self.instances.retain(|i| !i.merged && age(sp, grid, i.spawn_t, t) < 1.0);
        self.last_t = t;
    }

    /// Apply threshold, cooldown and max to one trigger (event at `te`).
    /// Cooldown is measured between event times; `max` counts instances
    /// alive when the new one would be created.
    fn admit(&mut self, sp: &Spawner, grid: &Grid, te: f64, strength: f32, index: usize) {
        let ts = created_at(sp, grid, te);
        if strength < sp.threshold {
            return;
        }
        if let (Some(cd), Some(last)) = (sp.cooldown, self.last_spawn)
            && grid.cycles(cd, te) - grid.cycles(cd, last) < 1.0
        {
            return;
        }
        self.instances.retain(|i| !i.merged && age(sp, grid, i.spawn_t, ts) < 1.0);
        if self.instances.len() >= sp.max {
            if !sp.replace_oldest {
                return;
            }
            self.instances.remove(0);
        }
        self.last_spawn = Some(te);
        self.instances.push(Instance { spawn_t: ts, event_t: te, index, strength, entity: None, key: None, drift: glam::Vec3::ZERO, merged: false });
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
            born: Some(inst.spawn_t),
        }
    }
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
