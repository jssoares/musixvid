//! `FrameContext`: everything the visuals may know about the music *right now*.
//!
//! Built once per simulation step (see sim_clock.rs) from the music time and the analysis bundle, so
//! scene code never touches files, clocks or audio directly.

use std::collections::HashMap;
use std::sync::Arc;

use crate::analysis::Analysis;

/// An event that happened between the previous frame and this one.
#[derive(Debug, Clone)]
pub struct FiredEvent {
    pub voice: String,
    pub time_s: f64,
    pub strength: f32,
    pub pitch_hz: Option<f64>,
}

#[derive(Debug, Clone, Default)]
pub struct FrameContext {
    /// Musical time in seconds (playback position).
    pub t: f64,
    /// Seconds since the previous simulation step: always the fixed
    /// `sim_clock::SUBSTEP`, never the wall clock, so smoothing behaves the
    /// same at any frame rate. Idle steps keep things moving while paused.
    pub dt: f32,
    pub playing: bool,
    /// Channel 0 of every signal at `t`, in the order of `signal_index`.
    /// WHY a list plus a shared name->slot map: rebuilding a map of
    /// String keys every frame cost dozens of allocations for nothing.
    pub signals: Vec<f32>,
    pub signal_index: Arc<HashMap<String, usize>>,
    pub events: Vec<FiredEvent>,
    pub section_index: Option<usize>,
    pub section_label: String,
    /// True on the first frame of a new section.
    pub section_changed: bool,
    pub beat_phase: f32,
}

impl FrameContext {
    /// Channel 0 of a signal, or 0.0 when the bundle does not have it.
    pub fn value(&self, name: &str) -> f32 {
        self.signal_index.get(name).and_then(|&i| self.signals.get(i).copied()).unwrap_or(0.0)
    }

    /// Strongest event of `voice` this frame (0.0 if none fired).
    pub fn strongest_event(&self, voice: &str) -> f32 {
        self.events
            .iter()
            .filter(|e| e.voice == voice)
            .map(|e| e.strength)
            .fold(0.0, f32::max)
    }

    /// The strongest event of `voice` this frame, if any fired.
    pub fn strongest(&self, voice: &str) -> Option<&FiredEvent> {
        self.events
            .iter()
            .filter(|e| e.voice == voice)
            .max_by(|a, b| a.strength.total_cmp(&b.strength))
    }
}

/// Remembers the previous frame so events and section changes fire once.
#[derive(Default, Clone)]
pub struct FrameBuilder {
    last_t: Option<f64>,
    last_section: Option<usize>,
    /// Signal name -> slot, built once per analysis bundle (see `build`).
    signal_index: Arc<HashMap<String, usize>>,
}

impl FrameBuilder {
    pub fn build(&mut self, analysis: &Analysis, t: f64, dt: f32, playing: bool) -> FrameContext {
        // Rebuild the name -> slot map only when the bundle's signals change.
        let same = self.signal_index.len() == analysis.signals.len()
            && analysis.signals.keys().all(|n| self.signal_index.contains_key(n));
        if !same {
            let index = analysis.signals.keys().enumerate().map(|(i, n)| (n.clone(), i)).collect();
            self.signal_index = Arc::new(index);
        }
        let mut signals = vec![0.0; self.signal_index.len()];
        for (name, &i) in self.signal_index.iter() {
            signals[i] = analysis.signals[name].sample(t, 0);
        }

        // Events in (last_t, t]. On the very first frame nothing fires.
        let mut events = Vec::new();
        let t0 = self.last_t.unwrap_or(t);
        for voice in analysis.events.keys() {
            for e in analysis.events_between(voice, t0, t) {
                events.push(FiredEvent {
                    voice: voice.clone(),
                    time_s: e.time_s,
                    strength: e.strength,
                    pitch_hz: e.pitch_hz,
                });
            }
        }
        self.last_t = Some(t);

        let section_index = analysis.section_at(t);
        let section_changed = section_index != self.last_section;
        self.last_section = section_index;
        let section_label = section_index
            .map(|i| analysis.manifest.sections[i].label.clone())
            .unwrap_or_default();

        FrameContext {
            t,
            dt,
            playing,
            signals,
            signal_index: self.signal_index.clone(),
            events,
            section_index,
            section_label,
            section_changed,
            beat_phase: analysis.beat_phase(t),
        }
    }
}
