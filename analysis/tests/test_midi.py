"""MIDI tests on a small file built by hand, where every time is known exactly."""

import mido
import numpy as np
import soundfile as sf

from musixvid_analysis.midi import load_midi, midi_events, midi_signals, pitch_to_hz
from musixvid_analysis.pipeline import analyse
from musixvid_analysis.rhythm import GridFit, Rhythm, grid_rhythm
from musixvid_analysis.validate import validate_bundle

TPB = 480  # ticks per quarter note


def make_midi(path, numerator=4):
    """Tempo track: 120 BPM for 4 beats, then 60 BPM. Notes live in two other tracks (ch1, ch2).

    Expected times: beat b is at 0.5*b s for b <= 4, then 2.0 + (b - 4) s.
    """
    midi = mido.MidiFile(ticks_per_beat=TPB)
    tempo = mido.MidiTrack([
        mido.MetaMessage("time_signature", numerator=numerator, denominator=4, time=0),
        mido.MetaMessage("set_tempo", tempo=500_000, time=0),
        mido.MetaMessage("set_tempo", tempo=1_000_000, time=4 * TPB),  # at beat 4 = 2.0 s
        mido.MetaMessage("end_of_track", time=4 * TPB),  # file ends at beat 8 = 6.0 s
    ])
    lead = absolute_track("Lead", 0, [(1, "on", 69, 127), (2, "off", 69, 0),
                                      (4.5, "on", 69, 64), (5, "on", 69, 100),
                                      (5.5, "off", 69, 0), (6, "off", 69, 0)])
    bass = absolute_track("", 1, [(0, "on", 40, 90), (3, "off", 40, 0),
                                  (7, "on", 45, 80)])  # never released: closed at end of file (6.0 s)
    midi.tracks += [tempo, lead, bass]
    midi.save(path)


def absolute_track(name, channel, events):
    """Build a track from (beat, on/off, pitch, velocity) with absolute beat positions."""
    track = mido.MidiTrack()
    if name:
        track.append(mido.MetaMessage("track_name", name=name, time=0))
    last = 0
    for beat, kind, pitch, velocity in events:
        tick = int(beat * TPB)
        msg_type = "note_on" if kind == "on" else "note_off"
        track.append(mido.Message(msg_type, channel=channel, note=pitch, velocity=velocity, time=tick - last))
        last = tick
    return track


def beat_time(beat):
    return 0.5 * beat if beat <= 4 else 2.0 + (beat - 4)


def test_note_times_follow_the_merged_tempo_map(tmp_path):
    path = tmp_path / "song.mid"
    make_midi(path)
    midi = load_midi(path)

    assert midi.channel_names == {1: "Lead", 2: None}
    assert not midi.tempo_constant
    assert [round(bpm, 3) for _, bpm in midi.tempo_changes] == [120.0, 60.0]
    assert abs(midi.length_s - 6.0) < 1e-3

    lead = [n for n in midi.notes if n.channel == 1]
    expected = [(1, 2), (4.5, 5.5), (5, 6)]  # (start beat, end beat)
    assert len(lead) == 3
    for note, (start, end) in zip(lead, expected):
        assert abs(note.start_s - beat_time(start)) < 1e-3
        assert abs(note.end_s - beat_time(end)) < 1e-3

    bass = [n for n in midi.notes if n.channel == 2]
    assert abs(bass[0].start_s - 0.0) < 1e-3 and abs(bass[0].end_s - 1.5) < 1e-3
    assert abs(bass[1].start_s - 5.0) < 1e-3 and abs(bass[1].end_s - 6.0) < 1e-3  # held to the end

    events = midi_events(lead, duration_s=10.0)
    assert events[0] == [0.5, 1.0, 440.0, 0.5]
    assert abs(pitch_to_hz(40) - 82.407) < 1e-3


def test_beats_and_offset(tmp_path):
    path = tmp_path / "song.mid"
    make_midi(path)
    midi = load_midi(path, offset_s=0.25)
    expected = [beat_time(b) + 0.25 for b in range(9)]
    assert np.allclose(midi.beats_s, expected, atol=1e-3)
    assert np.allclose(midi.downbeats_s, [0.25, beat_time(4) + 0.25, beat_time(8) + 0.25], atol=1e-3)
    assert abs(midi.notes[0].start_s - 0.25) < 1e-3


def test_three_four_downbeats_every_three_beats(tmp_path):
    path = tmp_path / "waltz.mid"
    make_midi(path, numerator=3)
    midi = load_midi(path)
    assert np.allclose(midi.downbeats_s, [beat_time(b) for b in (0, 3, 6)], atol=1e-3)
    # --beats-per-bar wins over the time signature.
    assert np.allclose(load_midi(path, beats_per_bar=2).downbeats_s, [beat_time(b) for b in (0, 2, 4, 6, 8)],
                       atol=1e-3)


def test_gate_and_velocity_signals(tmp_path):
    path = tmp_path / "song.mid"
    make_midi(path)
    lead = [n for n in load_midi(path).notes if n.channel == 1]
    gate, velocity = midi_signals(lead, frames=700, rate=100)
    assert gate[40] == 0 and velocity[40] == 0  # before the first note
    assert gate[70] == 0.5 and velocity[70] == 1.0  # one note held of max two
    assert gate[110] == 0 and velocity[110] == 0  # released
    assert gate[310] == 1.0 and abs(velocity[310] - 100 / 127) < 1e-6  # both overlapping notes held
    assert gate[360] == 0.5 and abs(velocity[360] - 100 / 127) < 1e-6  # most recent note's velocity stays
    assert gate[650] == 0


def test_pipeline_with_midi_is_valid(tmp_path):
    path = tmp_path / "song.mid"
    make_midi(path)
    wav = tmp_path / "song.wav"
    sf.write(wav, np.zeros(int(7 * 22050), dtype=np.float32) + 1e-4, 22050)
    manifest = analyse(wav, tmp_path / "song.analysis", use_stems=False, midi_path=path)
    assert [v["id"] for v in manifest["voices"]] == ["mix", "midi.ch1", "midi.ch2"]
    assert manifest["midi"]["file"] == "song.mid" and manifest["midi"]["offset_s"] == 0.0
    assert manifest["tempo_constant"] is False
    assert len(manifest["events"]["midi.ch1"][0]) == 4
    assert validate_bundle(tmp_path / "song.analysis") == []


def test_grid_offset_moves_beats_and_bars():
    fit = GridFit(offset_s=0.5, period_s=0.5, median_residual_s=0, max_residual_s=0, inlier_fraction=1)
    tracked = Rhythm(120, np.arange(0.5, 10, 0.5), np.arange(0.5, 10, 2.0))
    plain = grid_rhythm(fit, tracked, 10.0)
    shifted = grid_rhythm(fit, tracked, 10.0, grid_offset_s=0.5)
    assert np.isclose(plain.downbeats_s[0], 0.5) and np.isclose(shifted.downbeats_s[0], 1.0)
    assert np.isclose(shifted.beats_s[0], 0.0)  # grid still starts at the first beat >= 0
    three = grid_rhythm(fit, tracked, 10.0, per_bar=3)
    assert np.allclose(np.diff(three.downbeats_s), 1.5)
