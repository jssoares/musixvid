//! The beat grid: turns seconds into beat / bar / section positions, so
//! musical periods (`1beat`, `4bars`) stay locked to the music.

use super::model::Period;
use crate::analysis::Manifest;

#[derive(Debug, Clone, Default)]
pub struct Grid {
    beats: Vec<f64>,
    /// (start, end) of each section.
    sections: Vec<(f64, f64)>,
    /// Used when there are fewer than two beats.
    bpm: f64,
    beats_per_bar: u32,
    /// Beat number (counted like `beat_pos`) of the first bar line.
    bar_offset: f64,
    /// Track length in seconds (0 = unknown), for `song.progress`.
    duration: f64,
}

impl Grid {
    /// A steady grid with no beat list (tests).
    #[cfg(test)]
    pub fn fixed(bpm: f64, beats_per_bar: u32) -> Grid {
        Grid { beats: Vec::new(), sections: Vec::new(), bpm, beats_per_bar, bar_offset: 0.0, duration: 0.0 }
    }

    pub fn from_manifest(m: &Manifest) -> Grid {
        let bpm = m.tempo_bpm.unwrap_or(120.0).max(1.0);
        let beats_per_bar = beats_per_bar(m);
        // Bars are counted in beats from the first downbeat, so bar lines
        // always sit exactly on beats (one grid, never two that disagree).
        let bar_offset = m.downbeats_s.first().map_or(0.0, |&d| beat_pos(&m.beats_s, bpm, d).round());
        Grid {
            beats: m.beats_s.clone(),
            sections: m.sections.iter().map(|s| (s.start_s, s.end_s)).collect(),
            bpm,
            beats_per_bar,
            bar_offset,
            duration: m.duration_s(),
        }
    }

    pub fn beats_per_bar(&self) -> u32 {
        self.beats_per_bar
    }

    /// Fractional beat count at `t` (beat 0 is the first detected beat).
    pub fn beat_pos(&self, t: f64) -> f64 {
        beat_pos(&self.beats, self.bpm, t)
    }

    /// Fractional bar count at `t` (bar 0 starts on the first downbeat).
    pub fn bar_pos(&self, t: f64) -> f64 {
        (self.beat_pos(t) - self.bar_offset) / self.beats_per_bar as f64
    }

    /// How many whole-or-fractional `period`s have passed at `t`.
    pub fn cycles(&self, period: Period, t: f64) -> f64 {
        match period {
            Period::Seconds(s) => t / s.max(1e-6) as f64,
            Period::Beats(n) => self.beat_pos(t) / n.max(1e-6) as f64,
            Period::Bars(n) => self.bar_pos(t) / n.max(1e-6) as f64,
        }
    }

    /// The time one `period` before `t` (the inverse step of `cycles`), so
    /// `cycles(period, before(period, t)) == cycles(period, t) - 1`.
    /// WHY: a spawner's `lead: 7bars` must follow tempo changes too.
    pub fn before(&self, period: Period, t: f64) -> f64 {
        match period {
            Period::Seconds(s) => t - s as f64,
            Period::Beats(n) => self.time_at_beat(self.beat_pos(t) - n as f64),
            Period::Bars(n) => self.time_at_beat(self.beat_pos(t) - (n * self.beats_per_bar as f32) as f64),
        }
    }

    /// The time at which `beat_pos` equals `pos` (the inverse of `beat_pos`).
    pub fn time_at_beat(&self, pos: f64) -> f64 {
        let b = &self.beats;
        let period = 60.0 / self.bpm;
        match b.len() {
            0 => pos * period,
            1 => b[0] + pos * period,
            n => {
                // Same segment choice as `beat_pos`, so the two round-trip.
                let i = (pos.floor().max(0.0) as usize).min(n - 2);
                b[i] + (pos - i as f64) * (b[i + 1] - b[i])
            }
        }
    }

    /// Times of every beat (`bars` false) or bar line (`bars` true) from 0 to
    /// `until` seconds, including ones extrapolated outside the detected
    /// beats (the same grid `beat.phase` / `bar.phase` follow).
    pub fn beat_times(&self, bars: bool, until: f64) -> Vec<f64> {
        let step = if bars { self.beats_per_bar as f64 } else { 1.0 };
        let offset = if bars { self.bar_offset } else { 0.0 };
        let first = ((self.beat_pos(0.0) - offset) / step).ceil() as i64;
        let last = ((self.beat_pos(until) - offset) / step).floor() as i64;
        (first..=last).map(|k| self.time_at_beat(offset + k as f64 * step)).collect()
    }

    /// Start time of every section.
    pub fn section_starts(&self) -> Vec<f64> {
        self.sections.iter().map(|s| s.0).collect()
    }

    pub fn section_index(&self, t: f64) -> Option<usize> {
        self.sections.iter().position(|&(a, b)| t >= a && t < b)
    }

    /// 0..1 through the current section (0 outside any section).
    pub fn section_progress(&self, t: f64) -> f32 {
        match self.section_index(t) {
            Some(i) => {
                let (a, b) = self.sections[i];
                ((t - a) / (b - a).max(1e-9)) as f32
            }
            None => 0.0,
        }
    }

    /// 1 from the start of the last section onwards (also past its end),
    /// else 0. No sections: 0. Pure function of `t`, so seeking just works.
    pub fn section_last(&self, t: f64) -> f32 {
        match self.sections.last() {
            Some(&(start, _)) if t >= start => 1.0,
            _ => 0.0,
        }
    }

    /// Beats per second at `t` (the `tempo` source): how far the beat grid
    /// moves over half a second around `t`. Follows tempo changes; a fixed
    /// 120 bpm gives 2.0.
    pub fn beats_per_second(&self, t: f64) -> f32 {
        ((self.beat_pos(t + 0.25) - self.beat_pos(t - 0.25)) / 0.5) as f32
    }

    /// 0..1 through the whole track (0 if the length is unknown).
    pub fn song_progress(&self, t: f64) -> f32 {
        if self.duration <= 0.0 {
            return 0.0;
        }
        (t / self.duration).clamp(0.0, 1.0) as f32
    }
}

/// Beats per bar: the manifest's `beats_per_bar`, else inferred from how
/// many beats sit between downbeats (older bundles), else 4.
fn beats_per_bar(m: &Manifest) -> u32 {
    if let Some(n) = m.beats_per_bar.filter(|n| *n > 0) {
        return n;
    }
    let bpm = m.tempo_bpm.unwrap_or(120.0).max(1.0);
    // Beats between consecutive downbeats; take the most common count.
    let mut counts = [0usize; 13];
    for w in m.downbeats_s.windows(2) {
        let n = (beat_pos(&m.beats_s, bpm, w[1]) - beat_pos(&m.beats_s, bpm, w[0])).round();
        if (1.0..=12.0).contains(&n) {
            counts[n as usize] += 1;
        }
    }
    match (1..=12).max_by_key(|&n| (counts[n], n == 4)) {
        Some(n) if counts[n] > 0 => n as u32,
        _ => 4,
    }
}

/// Fractional beat count at `t` among sorted `beats`. Outside the detected
/// beats it keeps going at the first/last beat interval, so the count never
/// jumps. With fewer than two beats it runs at `bpm`.
/// WHY a free function: `Analysis::beat_phase` uses it too, so there is one
/// beat grid in the whole engine.
pub fn beat_pos(beats: &[f64], bpm: f64, t: f64) -> f64 {
    let period = 60.0 / bpm.max(1.0);
    match beats.len() {
        0 => t / period,
        1 => (t - beats[0]) / period,
        n => {
            // Index of the last beat <= t, clamped so there is a next beat.
            let i = beats.partition_point(|&b| b <= t).saturating_sub(1).min(n - 2);
            let span = (beats[i + 1] - beats[i]).max(1e-9);
            i as f64 + (t - beats[i]) / span
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::parse_manifest;

    /// A manifest with the given beats/downbeats and optional beats_per_bar.
    fn manifest(beats: &str, downbeats: &str, bpb: Option<u32>) -> Manifest {
        let bpb = bpb.map_or(String::new(), |n| format!(r#""beats_per_bar": {n},"#));
        parse_manifest(&format!(
            r#"{{"format": "musixvid-analysis", "version": 1,
            "source": {{"file": "x.wav", "sha256": "a", "duration_s": 10.0, "sample_rate": 48000, "channels": 2}},
            "signal_rate_hz": 100, "frames": 1000, "tempo_bpm": 100.0, {bpb}
            "beats_s": {beats}, "downbeats_s": {downbeats}}}"#
        ))
        .unwrap()
    }

    #[test]
    fn analysis_and_scene_agree_across_the_whole_song() {
        // Uneven beats starting late, so both edges extrapolate.
        let m = manifest("[1.0, 1.5, 2.1, 2.6, 3.0, 3.5, 4.1, 4.6]", "[1.0, 3.0]", None);
        let g = Grid::from_manifest(&m);
        let a = crate::analysis::Analysis {
            dir: Default::default(),
            manifest: m,
            signals: Default::default(),
            events: Default::default(),
        };
        let mut t = 0.0;
        while t < 10.0 {
            let d = (a.beat_phase(t) - g.beat_pos(t).rem_euclid(1.0) as f32).abs();
            assert!(d < 1e-4 || d > 0.9999, "t={t}");
            t += 0.01;
        }
        // Every spawner beat/bar lands where the phase wraps to 0.
        for bars in [false, true] {
            for bt in g.beat_times(bars, 10.0) {
                let p = if bars { g.bar_pos(bt) } else { g.beat_pos(bt) };
                assert!((p - p.round()).abs() < 1e-6, "bars={bars} t={bt}");
            }
        }
    }

    #[test]
    fn extrapolates_before_the_first_and_after_the_last_beat() {
        let g = Grid::from_manifest(&manifest("[1.0, 1.5, 2.0]", "[1.0]", None));
        assert!((g.beat_pos(0.0) + 2.0).abs() < 1e-9);
        assert!((g.beat_pos(3.0) - 4.0).abs() < 1e-9);
        let times = g.beat_times(false, 3.0);
        assert_eq!(times, vec![0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0]);
        // No beats at all: steps at the tempo (100 bpm = 0.6 s).
        let g = Grid::from_manifest(&manifest("[]", "[]", None));
        assert!((g.beat_pos(1.2) - 2.0).abs() < 1e-9);
        assert_eq!(g.beats_per_bar(), 4);
    }

    #[test]
    fn three_four_from_the_manifest() {
        let beats = "[0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0]";
        let g = Grid::from_manifest(&manifest(beats, "[0.5]", Some(3)));
        assert_eq!(g.beats_per_bar(), 3);
        // Bar 0 starts at the first downbeat (0.5 s); bars every 1.5 s.
        assert!((g.bar_pos(0.5)).abs() < 1e-9);
        assert!((g.bar_pos(2.0) - 1.0).abs() < 1e-9);
        assert!((g.cycles(Period::Bars(1.0), 1.25) - 0.5).abs() < 1e-9);
        assert_eq!(g.beat_times(true, 3.5), vec![0.5, 2.0, 3.5]);
    }

    #[test]
    fn two_four_inferred_from_downbeats() {
        let beats = "[0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0]";
        let g = Grid::from_manifest(&manifest(beats, "[0.0, 1.0, 2.0, 3.0]", None));
        assert_eq!(g.beats_per_bar(), 2);
        assert!((g.bar_pos(1.5) - 1.5).abs() < 1e-9);
        assert_eq!(g.beat_times(true, 3.0), vec![0.0, 1.0, 2.0, 3.0]);
    }

    #[test]
    fn song_progress_and_last_section() {
        let mut m = manifest("[]", "[]", None);
        let sec = |a: f64, b: f64| crate::analysis::Section { start_s: a, end_s: b, label: "A".into() };
        m.sections = vec![sec(0.0, 4.0), sec(4.0, 9.0)];
        let g = Grid::from_manifest(&m);
        // The track is 10 s long (source.duration_s).
        assert_eq!(g.song_progress(0.0), 0.0);
        assert!((g.song_progress(2.5) - 0.25).abs() < 1e-6);
        assert_eq!(g.song_progress(12.0), 1.0);
        assert_eq!(g.song_progress(-1.0), 0.0);
        // Last section from 4 s on, and still "last" after it ends (9.5 s).
        assert_eq!(g.section_last(3.9), 0.0);
        assert_eq!(g.section_last(4.0), 1.0);
        assert_eq!(g.section_last(9.5), 1.0);
        // Pure functions of time: jumping back gives the same answers (seeking).
        assert_eq!(g.section_last(1.0), 0.0);
        // No sections: never "last"; unknown length: progress 0.
        assert_eq!(Grid::fixed(120.0, 4).section_last(5.0), 0.0);
        assert_eq!(Grid::fixed(120.0, 4).song_progress(5.0), 0.0);
    }
}
