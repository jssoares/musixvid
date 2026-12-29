//! Reading an analysis bundle (see docs/analysis-format.md).
//!
//! A bundle is a directory with a `manifest.json` plus one raw little-endian
//! `f32` file per dense signal. Everything is looked up *by name* from the
//! manifest, and unknown JSON fields are ignored (serde does that by default),
//! so newer producers keep working with this reader.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// The only format version this reader understands.
pub const FORMAT_VERSION: u32 = 1;

/// Length of the silent clock while no track is open (it loops).
pub const NO_TRACK_LOOP_S: f64 = 60.0;

#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    pub format: String,
    pub version: u32,
    #[serde(default)]
    pub generator: String,
    pub source: Source,
    /// The decoded audio to play, sample-aligned with the analysis.
    #[serde(default)]
    pub audio: Option<AudioInfo>,
    pub signal_rate_hz: f64,
    pub frames: usize,
    #[serde(default)]
    pub tempo_bpm: Option<f64>,
    #[serde(default)]
    pub beats_s: Vec<f64>,
    #[serde(default)]
    pub downbeats_s: Vec<f64>,
    /// Beats in one bar (3 for a waltz). Older bundles lack it; the beat
    /// grid then infers it from the downbeats (see scene_file/grid.rs).
    #[serde(default)]
    pub beats_per_bar: Option<u32>,
    #[serde(default)]
    pub sections: Vec<Section>,
    /// True when `beats_s` is a fixed grid (no tempo changes). Optional.
    #[serde(default)]
    pub tempo_constant: Option<bool>,
    #[serde(default)]
    pub voices: Vec<Voice>,
    #[serde(default)]
    pub signals: Vec<SignalInfo>,
    /// voice id -> list of `[time_s, strength, pitch_hz or null, duration_s?]`.
    #[serde(default)]
    pub events: HashMap<String, Vec<EventRow>>,
    /// Present when the analysis used a MIDI file.
    #[serde(default)]
    pub midi: Option<MidiInfo>,
    /// True only for the stand-in made by `Analysis::no_track` (never read
    /// from a file): the scene may then name any sound, which stays silent.
    #[serde(skip)]
    pub no_track: bool,
}

/// One entry of the manifest's `voices` list.
#[derive(Debug, Clone, Deserialize)]
pub struct Voice {
    pub id: String,
    /// "mix", "stem" or "midi" (empty if the producer left it out).
    #[serde(default)]
    pub source: String,
    /// MIDI channel, only for `source == "midi"`.
    #[serde(default)]
    pub channel: Option<u32>,
    /// MIDI track name, if the file had one.
    #[serde(default)]
    pub name: Option<String>,
}

impl Voice {
    pub fn is_midi(&self) -> bool {
        self.source == "midi"
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct MidiInfo {
    pub file: String,
    #[serde(default)]
    pub offset_s: f64,
}

/// One raw event row as written in the JSON: `[time_s, strength, pitch_hz
/// or null]` or, for MIDI notes, `[..., duration_s]`. A tuple struct reads
/// a JSON array in order; `#[serde(default)]` on the last field lets the
/// 4th element be missing (it then becomes `None`).
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct EventRow(f64, f32, Option<f64>, #[serde(default)] Option<f64>);

impl From<EventRow> for Event {
    fn from(row: EventRow) -> Event {
        let EventRow(time_s, strength, pitch_hz, duration_s) = row;
        Event { time_s, strength, pitch_hz, duration_s }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Source {
    pub file: String,
    #[serde(default)]
    pub duration_s: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AudioInfo {
    /// Relative to the bundle directory.
    pub file: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Section {
    pub start_s: f64,
    pub end_s: f64,
    pub label: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SignalInfo {
    pub name: String,
    pub file: String,
    #[serde(default = "one")]
    pub channels: usize,
}

fn one() -> usize {
    1
}

/// A note-like event (drum hit, bass note, ...).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Event {
    pub time_s: f64,
    pub strength: f32,
    pub pitch_hz: Option<f64>,
    /// Note length; only MIDI notes have one.
    pub duration_s: Option<f64>,
}

/// A dense signal held in memory: `frames * channels` interleaved values.
#[derive(Debug, Clone)]
pub struct Signal {
    pub channels: usize,
    pub rate_hz: f64,
    pub data: Vec<f32>,
}

impl Signal {
    pub fn frames(&self) -> usize {
        self.data.len() / self.channels
    }

    /// Value of `channel` at time `t` seconds, linearly interpolated between
    /// the two neighbouring frames. Times outside the signal clamp to the ends.
    pub fn sample(&self, t: f64, channel: usize) -> f32 {
        let frames = self.frames();
        if frames == 0 || channel >= self.channels {
            return 0.0;
        }
        let pos = (t * self.rate_hz).clamp(0.0, (frames - 1) as f64);
        let i0 = pos.floor() as usize;
        let i1 = (i0 + 1).min(frames - 1);
        let frac = (pos - i0 as f64) as f32;
        let a = self.data[i0 * self.channels + channel];
        let b = self.data[i1 * self.channels + channel];
        a + (b - a) * frac
    }
}

/// A fully loaded bundle. WHY `Arc`: the scene runtime keeps a cheap copy
/// (to precompute `accumulate` values), and the signal data is large.
#[derive(Clone)]
pub struct Analysis {
    pub dir: PathBuf,
    pub manifest: Manifest,
    pub signals: Arc<HashMap<String, Signal>>,
    /// voice id -> events sorted by time.
    pub events: Arc<HashMap<String, Vec<Event>>>,
}

impl Analysis {
    pub fn load(dir: &Path) -> Result<Analysis> {
        let manifest_path = dir.join("manifest.json");
        let text = std::fs::read_to_string(&manifest_path)
            .with_context(|| format!("reading {}", manifest_path.display()))?;
        let manifest = parse_manifest(&text)?;

        let mut signals = HashMap::new();
        for info in &manifest.signals {
            let path = dir.join(&info.file);
            // A listed-but-missing file is reported but not fatal: a live show
            // should still run with whatever signals are present.
            match load_signal_file(&path, info.channels, manifest.frames) {
                Ok(data) => {
                    let signal = Signal {
                        channels: info.channels,
                        rate_hz: manifest.signal_rate_hz,
                        data,
                    };
                    signals.insert(info.name.clone(), signal);
                }
                Err(e) => eprintln!("warning: skipping signal '{}': {e:#}", info.name),
            }
        }

        let mut events = HashMap::new();
        for (voice, rows) in &manifest.events {
            let mut list: Vec<Event> = rows.iter().map(|&row| Event::from(row)).collect();
            list.sort_by(|a, b| a.time_s.total_cmp(&b.time_s));
            events.insert(voice.clone(), list);
        }

        Ok(Analysis { dir: dir.to_path_buf(), manifest, signals: Arc::new(signals), events: Arc::new(events) })
    }

    /// A silent stand-in used before any track is opened: the scene runs on
    /// its own clock (looping every `NO_TRACK_LOOP_S`) and every sound in it
    /// reads as silence, so the window shows the scene while it waits.
    pub fn no_track() -> Analysis {
        // The usual sounds of a bundle with stems, so the cards' "Reacts to"
        // lists are not empty while waiting.
        let voices: Vec<serde_json::Value> = ["mix", "drums", "bass", "vocals", "other"]
            .iter()
            .map(|id| serde_json::json!({ "id": id, "source": if *id == "mix" { "mix" } else { "stem" } }))
            .collect();
        let manifest = serde_json::json!({
            "format": "musixvid-analysis",
            "version": FORMAT_VERSION,
            "source": { "file": "", "duration_s": NO_TRACK_LOOP_S },
            "signal_rate_hz": 100.0,
            "frames": 0,
            "voices": voices,
        });
        let mut manifest: Manifest = serde_json::from_value(manifest).expect("the built-in manifest is valid");
        manifest.no_track = true;
        Analysis { dir: PathBuf::new(), manifest, signals: Arc::default(), events: Arc::default() }
    }

    /// False for the silent stand-in shown before a track is opened.
    pub fn has_track(&self) -> bool {
        !self.manifest.no_track
    }

    /// The MIDI voices of the bundle, sorted by channel (empty without MIDI).
    pub fn midi_voices(&self) -> Vec<&Voice> {
        let mut voices: Vec<&Voice> = self.manifest.voices.iter().filter(|v| v.is_midi()).collect();
        voices.sort_by_key(|v| v.channel.unwrap_or(u32::MAX));
        voices
    }

    pub fn duration_s(&self) -> f64 {
        self.manifest.duration_s()
    }

    /// Channel 0 of a signal at time `t`, or 0.0 if the bundle lacks it.
    pub fn value(&self, name: &str, t: f64) -> f32 {
        self.signals.get(name).map_or(0.0, |s| s.sample(t, 0))
    }

    /// Events of `voice` with `t0 < time <= t1` (half-open, so an event on a
    /// frame boundary fires exactly once). Empty if time went backwards.
    pub fn events_between(&self, voice: &str, t0: f64, t1: f64) -> &[Event] {
        let Some(list) = self.events.get(voice) else {
            return &[];
        };
        if t1 <= t0 {
            return &[];
        }
        // partition_point = binary search for the first index where the
        // predicate turns false; works because the list is sorted.
        let start = list.partition_point(|e| e.time_s <= t0);
        let end = list.partition_point(|e| e.time_s <= t1);
        &list[start..end]
    }

    /// Index of the section containing `t`, if any.
    pub fn section_at(&self, t: f64) -> Option<usize> {
        self.manifest
            .sections
            .iter()
            .position(|s| t >= s.start_s && t < s.end_s)
    }

    /// Position within the current beat, 0..1. Uses the same beat grid as
    /// the scene's `beat.phase` (scene_file/grid.rs), so the two agree.
    pub fn beat_phase(&self, t: f64) -> f32 {
        let bpm = self.manifest.bpm();
        crate::scene_file::grid::beat_pos(&self.manifest.beats_s, bpm, t).rem_euclid(1.0) as f32
    }
}

impl Manifest {
    /// The track's tempo in beats per minute. A missing, zero, negative or
    /// broken value (older bundles wrote 0 when there were too few beats)
    /// counts as unknown and gives 120.
    pub fn bpm(&self) -> f64 {
        self.tempo_bpm.filter(|b| b.is_finite() && *b > 0.0).unwrap_or(120.0)
    }

    /// Track length in seconds: the source's, else counted from the signal frames.
    pub fn duration_s(&self) -> f64 {
        if self.source.duration_s > 0.0 {
            self.source.duration_s
        } else {
            self.frames as f64 / self.signal_rate_hz
        }
    }
}

pub fn parse_manifest(text: &str) -> Result<Manifest> {
    let manifest: Manifest = serde_json::from_str(text).context("parsing manifest.json")?;
    if manifest.format != "musixvid-analysis" {
        bail!("not a musixvid analysis bundle (format = '{}')", manifest.format);
    }
    if manifest.version != FORMAT_VERSION {
        bail!(
            "unsupported bundle version {} (this engine reads v{FORMAT_VERSION})",
            manifest.version
        );
    }
    if manifest.signal_rate_hz <= 0.0 {
        bail!("signal_rate_hz must be positive");
    }
    Ok(manifest)
}

/// Read a headerless little-endian f32 file and check its length.
pub fn load_signal_file(path: &Path, channels: usize, frames: usize) -> Result<Vec<f32>> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let expected = frames * channels;
    if bytes.len() != expected * 4 {
        bail!(
            "{}: expected {expected} f32 values ({} bytes), found {} bytes",
            path.display(),
            expected * 4,
            bytes.len()
        );
    }
    // from_le_bytes makes the byte order explicit (the format is little-endian
    // regardless of the machine), and avoids alignment issues of a raw cast.
    let data = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&c| f32::from_le_bytes(c))
        .collect();
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"{
        "format": "musixvid-analysis", "version": 1, "generator": "test",
        "source": { "file": "x.wav", "sha256": "abc", "duration_s": 2.0,
                    "sample_rate": 48000, "channels": 2 },
        "audio": { "file": "audio.flac", "sample_rate": 48000, "channels": 2, "duration_s": 2.0 },
        "signal_rate_hz": 100, "frames": 200, "tempo_bpm": 120.0,
        "beats_s": [0.5, 1.0, 1.5], "downbeats_s": [0.5],
        "sections": [ {"start_s": 0.0, "end_s": 1.0, "label": "A"},
                      {"start_s": 1.0, "end_s": 2.0, "label": "B"} ],
        "voices": [ {"id": "mix", "source": "mix"} ],
        "signals": [ {"name": "mix.rms", "file": "signals/mix.rms.f32",
                      "channels": 1, "range": [0, 1], "description": "d"} ],
        "events": { "drums": [[0.5, 0.9, null], [1.0, 0.5, null]],
                    "bass": [[0.25, 0.7, 55.0]] },
        "some_future_field": {"ignored": true}
    }"#;

    fn analysis_with_events() -> Analysis {
        let manifest = parse_manifest(MANIFEST).unwrap();
        let mut events = HashMap::new();
        for (voice, rows) in &manifest.events {
            let list = rows.iter().map(|&row| Event::from(row)).collect();
            events.insert(voice.clone(), list);
        }
        Analysis { dir: PathBuf::new(), manifest, signals: Default::default(), events: Arc::new(events) }
    }

    #[test]
    fn zero_or_missing_tempo_means_120() {
        let mut m = parse_manifest(MANIFEST).unwrap();
        assert_eq!(m.bpm(), 120.0);
        m.tempo_bpm = Some(90.0);
        assert_eq!(m.bpm(), 90.0);
        for bad in [None, Some(0.0), Some(-5.0), Some(f64::NAN)] {
            m.tempo_bpm = bad;
            assert_eq!(m.bpm(), 120.0);
        }
    }

    #[test]
    fn parses_manifest_and_ignores_unknown_fields() {
        let m = parse_manifest(MANIFEST).unwrap();
        assert_eq!(m.frames, 200);
        assert_eq!(m.source.file, "x.wav");
        assert_eq!(m.audio.unwrap().file, "audio.flac");
        assert_eq!(m.sections[1].label, "B");
        assert_eq!(m.signals[0].name, "mix.rms");
        assert_eq!(Event::from(m.events["bass"][0]).pitch_hz, Some(55.0));
        assert_eq!(Event::from(m.events["drums"][0]).pitch_hz, None);
    }

    #[test]
    fn parses_three_and_four_element_events() {
        let text = MANIFEST.replace(
            r#""bass": [[0.25, 0.7, 55.0]]"#,
            r#""bass": [[0.25, 0.7, 55.0]], "midi.ch2": [[0.5, 0.8, 261.63, 0.25], [0.75, 0.4, null]]"#,
        );
        let m = parse_manifest(&text).unwrap();
        let three = Event::from(m.events["bass"][0]);
        assert_eq!(three, Event { time_s: 0.25, strength: 0.7, pitch_hz: Some(55.0), duration_s: None });
        let four = Event::from(m.events["midi.ch2"][0]);
        assert_eq!(four, Event { time_s: 0.5, strength: 0.8, pitch_hz: Some(261.63), duration_s: Some(0.25) });
        // A 3-element row next to 4-element rows in the same voice is fine too.
        assert_eq!(Event::from(m.events["midi.ch2"][1]).duration_s, None);
    }

    #[test]
    fn detects_midi_voices_sorted_by_channel() {
        let text = MANIFEST.replace(
            r#""voices": [ {"id": "mix", "source": "mix"} ]"#,
            r#""voices": [ {"id": "mix", "source": "mix"},
                {"id": "midi.ch3", "source": "midi", "channel": 3, "name": null},
                {"id": "midi.ch0", "source": "midi", "channel": 0, "name": "Lead"} ],
               "midi": {"file": "x.mid", "sha256": "", "offset_s": 0.0}, "tempo_constant": true"#,
        );
        let mut a = analysis_with_events();
        a.manifest = parse_manifest(&text).unwrap();
        let ids: Vec<&str> = a.midi_voices().iter().map(|v| v.id.as_str()).collect();
        assert_eq!(ids, ["midi.ch0", "midi.ch3"]);
        assert_eq!(a.midi_voices()[0].name.as_deref(), Some("Lead"));
        assert_eq!(a.manifest.midi.as_ref().unwrap().file, "x.mid");
        assert_eq!(a.manifest.tempo_constant, Some(true));
        // The plain fixture manifest has no MIDI voices.
        assert!(analysis_with_events().midi_voices().is_empty());
    }

    #[test]
    fn rejects_wrong_version() {
        let text = MANIFEST.replace("\"version\": 1", "\"version\": 2");
        assert!(parse_manifest(&text).is_err());
    }

    #[test]
    fn signal_interpolates_linearly_and_clamps() {
        // 2 channels, 3 frames at 10 Hz.
        let s = Signal { channels: 2, rate_hz: 10.0, data: vec![0.0, 1.0, 10.0, 2.0, 20.0, 3.0] };
        assert_eq!(s.frames(), 3);
        assert!((s.sample(0.05, 0) - 5.0).abs() < 1e-5);
        assert!((s.sample(0.15, 1) - 2.5).abs() < 1e-5);
        assert_eq!(s.sample(-1.0, 0), 0.0);
        assert_eq!(s.sample(99.0, 0), 20.0);
        assert_eq!(s.sample(0.0, 5), 0.0);
    }

    #[test]
    fn loads_little_endian_file_and_checks_length() {
        let dir = std::env::temp_dir().join(format!("musixvid-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sig.f32");
        let values = [0.25f32, -1.0, 3.5];
        let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(load_signal_file(&path, 1, 3).unwrap(), values);
        assert!(load_signal_file(&path, 1, 4).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn event_window_is_half_open() {
        let a = analysis_with_events();
        assert_eq!(a.events_between("drums", 0.0, 0.5).len(), 1);
        // The event at 0.5 must not fire again in the next window.
        assert_eq!(a.events_between("drums", 0.5, 0.9).len(), 0);
        assert_eq!(a.events_between("drums", 0.5, 1.0).len(), 1);
        assert_eq!(a.events_between("drums", 0.0, 2.0).len(), 2);
        // Seeking backwards fires nothing; unknown voices are empty.
        assert_eq!(a.events_between("drums", 1.0, 0.0).len(), 0);
        assert_eq!(a.events_between("vocals", 0.0, 2.0).len(), 0);
    }

    #[test]
    fn sections_and_beat_phase() {
        let a = analysis_with_events();
        assert_eq!(a.section_at(0.5), Some(0));
        assert_eq!(a.section_at(1.0), Some(1));
        assert_eq!(a.section_at(5.0), None);
        assert!((a.beat_phase(0.75) - 0.5).abs() < 1e-5);
        assert!((a.beat_phase(1.25) - 0.5).abs() < 1e-5);
        // After the last beat, extrapolate at 120 bpm (0.5 s period).
        assert!((a.beat_phase(1.75) - 0.5).abs() < 1e-5);
    }
}
