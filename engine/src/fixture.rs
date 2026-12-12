//! A tiny synthetic "track" and its analysis bundle, for tests and for working
//! on the engine without the real analysis tool.
//!
//! 12 s at 120 bpm, sections A (0-4 s) B (4-8 s) A (8-12 s): kick on every
//! beat, hi-hats on eighths, a bass note per beat, and a pad in the A parts.
//! Signals are measured from the generated audio, like the real tool would.
//!
//! It also carries two MIDI voices (as if a MIDI file came with the audio):
//! `midi.ch0` plays a short note on every beat (C E G A), `midi.ch1` holds long
//! notes in the B part, so gates overlap and then all drop to zero.

use std::f32::consts::TAU;
use std::path::Path;

use anyhow::Result;
use serde_json::json;

const SAMPLE_RATE: u32 = 22_050;
const DURATION_S: f32 = 12.0;
const BPM: f32 = 120.0;
const SIGNAL_RATE: u32 = 100;

/// Write the bundle `<dir>/synth.analysis/`, including its `audio.wav`.
pub fn write_fixture(dir: &Path) -> Result<()> {
    let n = (SAMPLE_RATE as f32 * DURATION_S) as usize;
    let beat = 60.0 / BPM;
    let beats: Vec<f32> = (0..(DURATION_S / beat) as usize).map(|i| i as f32 * beat).collect();
    let in_b = |t: f32| (4.0..8.0).contains(&t);

    // --- render each voice separately -----------------------------------
    let mut kick = vec![0.0f32; n];
    let mut hats = vec![0.0f32; n];
    let mut bass = vec![0.0f32; n];
    let mut other = vec![0.0f32; n];
    let mut noise_state = 1u32;
    for i in 0..n {
        let t = i as f32 / SAMPLE_RATE as f32;
        let since_beat = t % beat;
        // Kick: a sine that drops in pitch, fast decay.
        let f = 50.0 + 120.0 * (-since_beat * 30.0).exp();
        kick[i] = (TAU * f * since_beat).sin() * (-since_beat * 12.0).exp() * 0.9;
        // Hi-hat: white noise bursts on eighth notes.
        noise_state = noise_state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let white = (noise_state >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0;
        let since_eighth = t % (beat / 2.0);
        hats[i] = white * (-since_eighth * 60.0).exp() * 0.25;
        // Bass: A1 (55 Hz), louder and longer in section B.
        let (amp, decay) = if in_b(t) { (0.6, 3.0) } else { (0.35, 6.0) };
        bass[i] = (TAU * 55.0 * t).sin() * amp * (-since_beat * decay).exp();
        // Pad: A minor chord (A C E) in the A sections.
        if !in_b(t) {
            other[i] = ((TAU * 220.0 * t).sin() + (TAU * 261.6 * t).sin() + (TAU * 329.6 * t).sin()) * 0.08;
        }
    }
    let drums: Vec<f32> = kick.iter().zip(&hats).map(|(k, h)| k + h).collect();
    let vocals = vec![0.0f32; n];
    let mix: Vec<f32> = (0..n).map(|i| (drums[i] + bass[i] + other[i]) * 0.7).collect();

    // --- measure signals ---------------------------------------------------
    let frames = (DURATION_S * SIGNAL_RATE as f32) as usize;
    let mut signals: Vec<(String, usize, Vec<f32>, [f32; 2])> = Vec::new();
    let voices = [("mix", &mix), ("drums", &drums), ("bass", &bass), ("vocals", &vocals), ("other", &other)];
    for (name, audio) in voices {
        let rms = normalise(rms_frames(audio, frames));
        let onset = normalise(onset_from(&rms));
        signals.push((format!("{name}.rms"), 1, rms, [0.0, 1.0]));
        signals.push((format!("{name}.onset"), 1, onset, [0.0, 1.0]));
        signals.push((format!("{name}.pan"), 1, vec![0.0; frames], [-1.0, 1.0]));
    }
    let low = rms_frames(&kick, frames).iter().zip(rms_frames(&bass, frames)).map(|(a, b)| a + b).collect::<Vec<_>>();
    let mid = rms_frames(&other, frames);
    let high = rms_frames(&hats, frames);
    let centroid: Vec<f32> = (0..frames).map(|i| high[i] / (low[i] + mid[i] + high[i] + 1e-6)).collect();
    signals.push(("mix.band.low".into(), 1, normalise(low), [0.0, 1.0]));
    signals.push(("mix.band.mid".into(), 1, normalise(mid.clone()), [0.0, 1.0]));
    signals.push(("mix.band.high".into(), 1, normalise(high), [0.0, 1.0]));
    signals.push(("mix.centroid".into(), 1, normalise(centroid), [0.0, 1.0]));
    // Chroma: A always (bass); C and E only while the pad plays.
    let mut chroma = vec![0.0f32; frames * 12];
    for i in 0..frames {
        let t = i as f32 / SIGNAL_RATE as f32;
        chroma[i * 12 + 9] = 1.0;
        if !in_b(t) {
            chroma[i * 12] = 0.6;
            chroma[i * 12 + 4] = 0.6;
        }
    }
    signals.push(("mix.chroma".into(), 12, chroma, [0.0, 1.0]));
    let novelty: Vec<f32> = (0..frames)
        .map(|i| {
            let t = i as f32 / SIGNAL_RATE as f32;
            [4.0f32, 8.0].iter().map(|b| (-((t - b) * 4.0).powi(2)).exp()).fold(0.0, f32::max)
        })
        .collect();
    signals.push(("mix.novelty".into(), 1, novelty, [0.0, 1.0]));

    // --- MIDI voices: (channel, name, notes as (start, velocity, hz, length)) --
    let lead: Vec<(f32, f32, f32, f32)> = beats
        .iter()
        .enumerate()
        .map(|(i, &t)| (t, 0.5 + 0.1 * (i % 4) as f32, [261.63, 329.63, 392.0, 440.0][i % 4], 0.25))
        .collect();
    let pad = vec![(4.0, 0.9, 110.0, 1.5), (6.0, 0.7, 98.0, 1.5)];
    let midi_voices = [(0u32, "Lead", lead), (1, "Pad", pad)];
    for (channel, _, notes) in &midi_voices {
        // gate = 1 while a note is held (one note at a time here, so the
        // normalised held-note count is just 0 or 1); velocity holds the
        // last note's velocity while it sounds.
        let mut gate = vec![0.0f32; frames];
        let mut velocity = vec![0.0f32; frames];
        for &(start, vel, _, len) in notes {
            let first = (start * SIGNAL_RATE as f32).round() as usize;
            let last = (((start + len) * SIGNAL_RATE as f32).round() as usize).min(frames);
            for i in first..last {
                gate[i] = 1.0;
                velocity[i] = vel;
            }
        }
        signals.push((format!("midi.ch{channel}.gate"), 1, gate, [0.0, 1.0]));
        signals.push((format!("midi.ch{channel}.velocity"), 1, velocity, [0.0, 1.0]));
    }

    // --- write files -------------------------------------------------------
    let bundle = dir.join("synth.analysis");
    std::fs::create_dir_all(bundle.join("signals"))?;
    write_wav(&bundle.join("audio.wav"), &mix)?;
    let mut signal_entries = Vec::new();
    for (name, channels, data, range) in &signals {
        let file = format!("signals/{name}.f32");
        let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_le_bytes()).collect();
        std::fs::write(bundle.join(&file), bytes)?;
        signal_entries.push(json!({
            "name": name, "file": file, "channels": channels, "range": range,
            "description": "synthetic fixture signal"
        }));
    }

    let r3 = |x: f32| (x * 1000.0).round() / 1000.0;
    let drum_events: Vec<_> = (0..beats.len() * 2)
        .map(|i| {
            let t = i as f32 * beat / 2.0;
            let strength = if i % 2 == 0 { if i % 8 == 0 { 1.0 } else { 0.85 } } else { 0.3 };
            json!([r3(t), strength, null])
        })
        .collect();
    let bass_events: Vec<_> = beats.iter().map(|&t| json!([r3(t), if in_b(t) { 0.9 } else { 0.6 }, 55.0])).collect();
    let mut events = json!({ "drums": drum_events, "bass": bass_events });
    let mut voice_entries = vec![
        json!({ "id": "mix", "source": "mix" }),
        json!({ "id": "drums", "source": "mix" }),
        json!({ "id": "bass", "source": "mix" }),
        json!({ "id": "vocals", "source": "mix" }),
        json!({ "id": "other", "source": "mix" }),
    ];
    for (channel, name, notes) in &midi_voices {
        let id = format!("midi.ch{channel}");
        // MIDI events have a 4th element: the note length.
        let rows: Vec<_> = notes.iter().map(|&(t, v, hz, len)| json!([r3(t), r3(v), hz, len])).collect();
        events[&id] = json!(rows);
        voice_entries.push(json!({ "id": id, "source": "midi", "channel": channel, "name": name }));
    }
    let downbeats: Vec<f32> = beats.iter().step_by(4).copied().collect();

    let manifest = json!({
        "format": "musixvid-analysis",
        "version": 1,
        "generator": "musixvid-engine fixture",
        "source": {
            "file": "synth.wav", "sha256": "", "duration_s": DURATION_S,
            "sample_rate": SAMPLE_RATE, "channels": 1
        },
        "audio": {
            "file": "audio.wav", "sample_rate": SAMPLE_RATE, "channels": 1,
            "duration_s": DURATION_S
        },
        "signal_rate_hz": SIGNAL_RATE,
        "frames": frames,
        "tempo_bpm": BPM,
        "beats_s": beats,
        "downbeats_s": downbeats,
        "sections": [
            { "start_s": 0.0, "end_s": 4.0, "label": "A" },
            { "start_s": 4.0, "end_s": 8.0, "label": "B" },
            { "start_s": 8.0, "end_s": DURATION_S, "label": "A" }
        ],
        "tempo_constant": true,
        "voices": voice_entries,
        "signals": signal_entries,
        "events": events,
        "midi": { "file": "synth.mid", "sha256": "", "offset_s": 0.0 }
    });
    std::fs::write(bundle.join("manifest.json"), serde_json::to_string_pretty(&manifest)?)?;
    Ok(())
}

/// RMS over each 10 ms frame.
fn rms_frames(audio: &[f32], frames: usize) -> Vec<f32> {
    let hop = (SAMPLE_RATE / SIGNAL_RATE) as usize;
    (0..frames)
        .map(|i| {
            let chunk = &audio[(i * hop).min(audio.len())..((i + 1) * hop).min(audio.len())];
            if chunk.is_empty() {
                return 0.0;
            }
            (chunk.iter().map(|x| x * x).sum::<f32>() / chunk.len() as f32).sqrt()
        })
        .collect()
}

/// Positive change in loudness: a crude onset strength.
fn onset_from(rms: &[f32]) -> Vec<f32> {
    let mut out = vec![0.0; rms.len()];
    for i in 1..rms.len() {
        out[i] = (rms[i] - rms[i - 1]).max(0.0);
    }
    out
}

/// Scale to 0..1 per track, as the format requires.
fn normalise(mut v: Vec<f32>) -> Vec<f32> {
    let max = v.iter().copied().fold(0.0, f32::max);
    if max > 0.0 {
        v.iter_mut().for_each(|x| *x /= max);
    }
    v
}

/// Minimal 16-bit mono PCM WAV writer.
fn write_wav(path: &Path, samples: &[f32]) -> Result<()> {
    let data_len = (samples.len() * 2) as u32;
    let mut b = Vec::with_capacity(44 + data_len as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    b.extend_from_slice(&1u16.to_le_bytes()); // PCM
    b.extend_from_slice(&1u16.to_le_bytes()); // mono
    b.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    b.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // byte rate
    b.extend_from_slice(&2u16.to_le_bytes()); // block align
    b.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        b.extend_from_slice(&v.to_le_bytes());
    }
    std::fs::write(path, b)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Analysis;
    use crate::frame::FrameBuilder;

    #[test]
    fn fixture_round_trips_through_the_loader() {
        let dir = std::env::temp_dir().join(format!("musixvid-fixture-{}", std::process::id()));
        write_fixture(&dir).unwrap();
        let a = Analysis::load(&dir.join("synth.analysis")).unwrap();
        assert_eq!(a.manifest.frames, 1200);
        assert!(a.dir.join(&a.manifest.audio.as_ref().unwrap().file).is_file());
        assert_eq!(a.signals["mix.chroma"].channels, 12);
        assert!(a.signals.contains_key("bass.rms"));
        assert_eq!(a.events["drums"].len(), 48);

        // MIDI: two voices, 4-element events with a duration, gate signals.
        let ids: Vec<&str> = a.midi_voices().iter().map(|v| v.id.as_str()).collect();
        assert_eq!(ids, ["midi.ch0", "midi.ch1"]);
        assert_eq!(a.events["midi.ch1"][0].duration_s, Some(1.5));
        assert_eq!(a.events["drums"][0].duration_s, None);
        assert_eq!(a.value("midi.ch1.gate", 4.5), 1.0);
        assert_eq!(a.value("midi.ch1.gate", 5.8), 0.0);
        assert!(a.signals.contains_key("midi.ch0.velocity"));

        // Walk through the track at ~60 fps: every drum event fires exactly
        // once, and we see the two section changes after the start.
        let mut builder = FrameBuilder::default();
        let (mut fired, mut changes) = (0, 0);
        let mut t = 0.0;
        let mut first = true;
        while t <= 12.0 {
            let ctx = builder.build(&a, t, 1.0 / 60.0, true);
            fired += ctx.events.iter().filter(|e| e.voice == "drums").count();
            if ctx.section_changed && !first {
                changes += 1;
            }
            first = false;
            t += 1.0 / 60.0;
        }
        // The event at exactly t = 0 is "before" the first frame.
        assert_eq!(fired, 47);
        assert_eq!(changes, 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
