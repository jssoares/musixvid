//! Evaluating one `Value` for this frame (source, then operators in order).

use std::collections::HashMap;

use super::grid::Grid;
use super::model::*;
use crate::frame::FrameContext;

/// Everything a value may read this frame.
pub struct Ctx<'a> {
    pub frame: &'a FrameContext,
    pub grid: &'a Grid,
    /// Scene signals computed so far this frame.
    pub scene_signals: &'a HashMap<String, f32>,
    /// Latest MIDI note number per voice, held between events.
    pub notes: &'a HashMap<String, f32>,
    /// Strength of the event being spawned (bursts only).
    pub velocity: f32,
    /// Output width / height.
    pub aspect: f32,
    /// The spawned instance being evaluated (templates only).
    pub inst: Option<Inst>,
    /// Normalised mass per fixed sink id (read by `mass: <sink-id>`).
    pub masses: &'a HashMap<String, f32>,
    /// The land (`lattice.terrain`) this frame, for `valley:` / `ground:`
    /// positions. None while the land itself is being worked out.
    pub land: Option<&'a crate::terrain::Land>,
}

/// Per-instance values read by `age`, `age_s`, `strength`, `seed`, `seed2`,
/// `arrival`, `to_event`
/// and `mass` (fixed sinks get an `Inst` too, with only `mass` set).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Inst {
    pub age: f32,
    pub age_s: f32,
    pub strength: f32,
    pub seed: f32,
    pub seed2: f32,
    pub mass: f32,
    pub arrival: f32,
    pub to_event: f32,
    /// Share of a spawner's `store` left (1 full .. 0 empty; 1 without a store).
    pub store: f32,
    /// Spawn time of a spawned instance (None for fixed sinks): where an
    /// `accumulate` inside a template starts counting.
    pub born: Option<f64>,
}

impl Inst {
    fn get(&self, name: &str) -> Option<f32> {
        match name {
            "age" => Some(self.age),
            "age_s" => Some(self.age_s),
            "strength" => Some(self.strength),
            "seed" => Some(self.seed),
            "seed2" => Some(self.seed2),
            "mass" => Some(self.mass),
            "arrival" => Some(self.arrival),
            "to_event" => Some(self.to_event),
            "store" => Some(self.store),
            _ => None,
        }
    }
}

/// The `steps` source at time `t`: count the events so far (binary search
/// in the sorted `times`), pick `vals[k % len]`, and if `glide` > 0 ease
/// from the previous step, measured from the time of the event that made
/// this step. No state is kept, so any `t` gives the same answer.
pub fn step_value(times: &[f64], every: u32, glide: f32, vals: &[f32], t: f64) -> f32 {
    if vals.is_empty() {
        return 0.0;
    }
    let every = every.max(1) as usize;
    let k = times.partition_point(|&e| e <= t) / every;
    let cur = vals[k % vals.len()];
    if glide <= 0.0 || k == 0 {
        return cur;
    }
    let prev = vals[(k - 1) % vals.len()];
    let since = (t - times[k * every - 1]) as f32;
    let p = (since / glide).clamp(0.0, 1.0);
    // Smoothstep: starts and ends gently.
    prev + (cur - prev) * p * p * (3.0 - 2.0 * p)
}

/// Evaluate `v`, updating its operator state (and remembering the result).
pub fn eval(v: &mut Value, cx: &Ctx) -> f32 {
    let x = eval_inner(v, cx);
    v.last = x;
    x
}

fn eval_inner(v: &mut Value, cx: &Ctx) -> f32 {
    let t = cx.frame.t;
    let dt = cx.frame.dt.max(0.0);
    let mut x = match &mut v.source {
        Source::Const(c) => *c,
        // Inside a template, instance names win over analysis signals.
        Source::Signal(name) => match (cx.inst.and_then(|i| i.get(name)), cx.scene_signals.get(name)) {
            (Some(x), _) | (None, Some(&x)) => x,
            (None, None) => cx.frame.value(name),
        },
        Source::Hits(voice) => cx.frame.events.iter().filter(|e| &e.voice == voice).map(|e| e.strength).sum(),
        // Pitch class 0..1 (C = 0) of the held note.
        Source::Pitch(voice) => note_of(cx, voice).rem_euclid(12.0) / 12.0,
        Source::Note(voice) => note_of(cx, voice),
        Source::Mass(id) => cx.masses.get(id).copied().unwrap_or(0.0),
        Source::Lfo { shape, period, phase } => {
            let cycles = cx.grid.cycles(*period, t) + *phase as f64;
            lfo(*shape, cycles.rem_euclid(1.0) as f32, cycles)
        }
        Source::Time => t as f32,
        Source::BeatPhase => cx.grid.beat_pos(t).rem_euclid(1.0) as f32,
        Source::BarPhase => cx.grid.bar_pos(t).rem_euclid(1.0) as f32,
        Source::SectionProgress => cx.grid.section_progress(t),
        Source::SectionIndex => cx.grid.section_index(t).map_or(0.0, |i| i as f32),
        Source::SectionLast => cx.grid.section_last(t),
        Source::SongProgress => cx.grid.song_progress(t),
        Source::Tempo => cx.grid.beats_per_second(t),
        // The label is used by the `map` operator below.
        Source::Section | Source::Orientation => 0.0,
        Source::Aspect => cx.aspect,
        Source::Velocity => cx.velocity,
        Source::Steps(s) => {
            // Evaluate every step (so their own smoothers keep ticking).
            let vals: Vec<f32> = s.values.iter_mut().map(|i| eval(i, cx)).collect();
            step_value(&s.times, s.every, s.glide, &vals, t)
        }
        Source::Accumulate(a) => {
            let total = acc_at(&a.table, a.decay, t);
            match cx.inst.and_then(|i| i.born) {
                // Inside a template: only what came in since this instance
                // was born. The total at birth has leaked away since then
                // just as the instance's own total would have, so subtract
                // it decayed (exact, because the sum is linear).
                Some(born) => total - acc_at(&a.table, a.decay, born) * (-a.decay * (t - born).max(0.0) as f32).exp(),
                None => total,
            }
        }
        Source::Combine(op, items) => {
            let vals = items.iter_mut().map(|i| eval(i, cx));
            match op {
                Combine::Sum => vals.sum(),
                Combine::Mul => vals.product(),
                Combine::Max => vals.fold(f32::NEG_INFINITY, f32::max),
                Combine::Min => vals.fold(f32::INFINITY, f32::min),
            }
        }
    };
    let orientation = if cx.aspect < 1.0 { "portrait" } else { "landscape" };
    let label = match v.source {
        Source::Section => Some(cx.frame.section_label.as_str()),
        Source::Orientation => Some(orientation),
        _ => None,
    };
    for (op, st) in v.ops.iter_mut().zip(v.state.iter_mut()) {
        x = match op {
            Op::Envelope { attack, release } => {
                let prev = st.value.unwrap_or(x);
                let tau = if x > prev { *attack } else { *release };
                follow(prev, x, tau, dt, st)
            }
            Op::Smooth(tau) => {
                let prev = st.value.unwrap_or(x);
                follow(prev, x, *tau, dt, st)
            }
            Op::Curve(k) => x.max(0.0).powf(*k),
            Op::Range(lo, hi) => *lo + (*hi - *lo) * x.clamp(0.0, 1.0),
            Op::Notes(lo, hi) => notes_to_unit(x, *lo, *hi),
            Op::Scale(k) => x * eval(k, cx),
            Op::Offset(k) => x + eval(k, cx),
            Op::Clamp(lo, hi) => x.clamp(lo.min(*hi), hi.max(*lo)),
            Op::Map { keys, default } => map_lookup(keys, *default, x, label),
            Op::Quantize(period) => {
                let slot = cx.grid.cycles(*period, t).floor() as i64;
                if st.slot != Some(slot) || st.value.is_none() {
                    st.slot = Some(slot);
                    st.value = Some(x);
                }
                st.value.unwrap_or(x)
            }
            Op::Invert => 1.0 - x,
            Op::Below(k) => f32::from(u8::from(x < *k)),
            Op::Above(k) => f32::from(u8::from(x > *k)),
        };
    }
    if x.is_finite() { x } else { 0.0 }
}

/// The precomputed running total at time `t` (linear between table
/// entries; before the start 0; after the end it only decays).
pub fn acc_at(table: &[f32], decay: f32, t: f64) -> f32 {
    let Some(&last) = table.last() else { return 0.0 };
    let pos = t / ACC_STEP;
    if pos <= 0.0 {
        return 0.0;
    }
    let end = (table.len() - 1) as f64;
    if pos >= end {
        return last * (-decay * ((pos - end) * ACC_STEP) as f32).exp();
    }
    let i = pos.floor() as usize;
    let f = (pos - i as f64) as f32;
    table[i] + (table[i + 1] - table[i]) * f
}

/// Latest note of `voice`; middle C (60) before its first pitched event.
fn note_of(cx: &Ctx, voice: &str) -> f32 {
    cx.notes.get(voice).copied().unwrap_or(60.0)
}

/// Frequency in Hz -> continuous MIDI note number (A4 = 440 Hz = 69).
pub fn hz_to_note(hz: f32) -> f32 {
    69.0 + 12.0 * (hz / 440.0).log2()
}

/// Map note `x` from lo..hi to 0..1, clamped. An empty range gives 0.
pub fn notes_to_unit(x: f32, lo: f32, hi: f32) -> f32 {
    if hi == lo {
        return 0.0;
    }
    ((x - lo) / (hi - lo)).clamp(0.0, 1.0)
}

/// One-pole follower towards `target` with time constant `tau` seconds.
fn follow(prev: f32, target: f32, tau: f32, dt: f32, st: &mut OpState) -> f32 {
    let a = if tau <= 0.0 { 1.0 } else { 1.0 - (-dt / tau).exp() };
    let y = prev + (target - prev) * a;
    st.value = Some(y);
    y
}

/// Section label lookup, or nearest numeric key for numeric inputs.
fn map_lookup(keys: &[(String, f32)], default: Option<f32>, x: f32, label: Option<&str>) -> f32 {
    let fallback = default.unwrap_or(0.0);
    if let Some(label) = label {
        return keys.iter().find(|(k, _)| k == label).map_or(fallback, |(_, v)| *v);
    }
    keys.iter()
        .filter_map(|(k, v)| k.parse::<f32>().ok().map(|kn| ((kn - x).abs(), *v)))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map_or(fallback, |(_, v)| v)
}

/// Oscillator output 0..1 for `phase` 0..1 (`cycles` seeds the noise).
fn lfo(shape: LfoShape, phase: f32, cycles: f64) -> f32 {
    use std::f32::consts::TAU;
    match shape {
        LfoShape::Sine => 0.5 - 0.5 * (phase * TAU).cos(),
        LfoShape::Tri => 1.0 - (2.0 * phase - 1.0).abs(),
        LfoShape::Saw => phase,
        LfoShape::Square => f32::from(u8::from(phase < 0.5)),
        LfoShape::Noise => {
            // Smooth value noise: a random level per cycle, eased between.
            let i = cycles.floor() as i64;
            let (a, b) = (hash01(i), hash01(i + 1));
            let s = phase * phase * (3.0 - 2.0 * phase);
            a + (b - a) * s
        }
    }
}

pub fn hash01(i: i64) -> f32 {
    let mut x = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 31;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 29;
    (x >> 40) as f32 / (1u64 << 24) as f32
}
