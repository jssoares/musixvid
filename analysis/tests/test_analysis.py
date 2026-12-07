"""Tests on synthetic audio, where we know the right answers."""

import json
import warnings
import subprocess

import numpy as np
import pytest
import soundfile as sf

from musixvid_analysis.bundle import Signal, read_manifest, read_signal, write_bundle
from musixvid_analysis.pipeline import analyse
from musixvid_analysis.rhythm import Rhythm, estimate_downbeats, fit_grid, grid_rhythm
from musixvid_analysis.validate import validate_bundle

SR = 44100


def click_track(bpm: float, seconds: float, sr: int = SR) -> np.ndarray:
    """Mono clicks on every beat; every 4th beat is a louder, lower 'kick'."""
    audio = np.zeros(int(seconds * sr), dtype=np.float32)
    t = np.arange(int(0.05 * sr)) / sr
    decay = np.exp(-t * 60)
    for i, start in enumerate(np.arange(0.5, seconds - 0.1, 60.0 / bpm)):
        freq, gain = (60.0, 0.9) if i % 4 == 0 else (2000.0, 0.3)
        n = int(start * sr)
        audio[n:n + len(t)] += gain * decay * np.sin(2 * np.pi * freq * t)
    return audio


def beat_this_available() -> bool:
    """True if beat_this is installed and its model can be loaded (downloaded on first use)."""
    try:
        from beat_this.inference import Audio2Beats

        Audio2Beats(checkpoint_path="final0", device="cpu")
        return True
    except Exception:
        return False


TRACKERS = [
    pytest.param("beat_this", marks=pytest.mark.skipif(not beat_this_available(),
                                                       reason="beat_this model not available")),
    "librosa",
]


@pytest.mark.parametrize("tracker", TRACKERS)
@pytest.mark.parametrize("tempo_mode", ["auto", "variable"])
@pytest.mark.parametrize("bpm", [120, 128])
def test_tempo_and_downbeats_from_click_track(tmp_path, tracker, tempo_mode, bpm):
    wav = tmp_path / "clicks.wav"
    sf.write(wav, np.stack([click_track(bpm, 40)] * 2, axis=1), SR)

    with warnings.catch_warnings():
        warnings.simplefilter("error")  # a silent fallback to librosa would make this test meaningless
        manifest = analyse(wav, tmp_path / "clicks.analysis", use_stems=False,
                           beat_tracker=tracker, tempo_mode=tempo_mode)

    assert abs(manifest["tempo_bpm"] - bpm) < 1
    assert manifest["tempo_constant"] == (tempo_mode == "auto")
    # Kicks are on every 4th click, starting at 0.5 s: downbeats should land on them.
    bar = 4 * 60.0 / bpm
    downbeats = np.array(manifest["downbeats_s"])
    assert len(downbeats) >= 15
    assert np.all(np.abs(((downbeats - 0.5) + bar / 2) % bar - bar / 2) < 0.05)
    assert validate_bundle(tmp_path / "clicks.analysis") == []


def test_fit_grid_ignores_jitter_gaps_and_strays():
    rng = np.random.default_rng(0)
    beats = 0.37 + np.arange(200) * 0.5001  # slightly fast recorder clock
    beats = beats + rng.normal(0, 0.005, len(beats))
    beats = np.delete(beats, range(50, 90))  # a beatless passage
    beats = np.sort(np.append(beats, [10.2, 61.1]))  # two stray beats off the grid
    fit = fit_grid(beats, bpm_hint=120)
    assert abs(fit.period_s - 0.5001) < 1e-4
    assert abs(fit.offset_s - 0.37) < 0.01
    assert fit.median_residual_s < 0.01


def test_grid_rhythm_fills_gaps_and_votes_bar_phase():
    fit = fit_grid(np.arange(0, 40) * 0.5 + 0.25)
    # Tracked downbeats mostly on beat numbers 1, 5, 9, ... with one wrong vote.
    tracked_beats = 0.25 + np.arange(40) * 0.5
    tracked = Rhythm(120.0, tracked_beats, np.append(tracked_beats[1::4], tracked_beats[2]))
    rhythm = grid_rhythm(fit, tracked, duration_s=60.0)
    assert rhythm.tempo_constant
    assert len(rhythm.beats_s) == 120  # grid covers the whole track, not just the tracked part
    assert np.allclose(rhythm.downbeats_s[:2], [0.75, 2.75])


def test_clicks_file(tmp_path):
    from musixvid_analysis.clicks import make_clicks_file

    wav = tmp_path / "clicks.wav"
    sf.write(wav, np.stack([click_track(120, 12)] * 2, axis=1), SR)
    analyse(wav, tmp_path / "clicks.analysis", use_stems=False, beat_tracker="librosa")
    out = make_clicks_file(tmp_path / "clicks.analysis", tmp_path / "out.flac")
    info = sf.info(out)
    assert info.channels == 2 and abs(info.duration - 12) < 0.01


def test_estimate_downbeats_picks_accented_phase():
    beats = np.arange(0, 16) * 0.5
    accent = np.zeros(1000)
    accent[np.round(beats[2::4] * 100).astype(int)] = 1.0  # accent on beat index 2
    assert np.allclose(estimate_downbeats(beats, accent), beats[2::4])


def test_bundle_round_trip(tmp_path):
    frames = 50
    mono = np.linspace(0, 1, frames, dtype=np.float32)
    chroma = np.random.default_rng(0).random((frames, 12)).astype(np.float32)
    manifest = {"format": "musixvid-analysis", "version": 1, "frames": frames}
    write_bundle(tmp_path, manifest, [
        Signal("mix.rms", mono, (0, 1), "loudness"),
        Signal("mix.chroma", chroma, (0, 1), "chroma"),
    ])

    loaded = read_manifest(tmp_path)
    entries = {e["name"]: e for e in loaded["signals"]}
    assert entries["mix.chroma"]["channels"] == 12
    assert np.array_equal(read_signal(tmp_path, entries["mix.rms"], frames), mono)
    assert np.array_equal(read_signal(tmp_path, entries["mix.chroma"], frames), chroma)
    # Interleaved and little-endian: the 2nd value on disk is frame 0, channel 1.
    raw = (tmp_path / "signals/mix.chroma.f32").read_bytes()
    assert len(raw) == frames * 12 * 4
    assert np.frombuffer(raw[4:8], dtype="<f4")[0] == chroma[0, 1]
    json.loads((tmp_path / "manifest.json").read_text())


# (file name, extra ffmpeg encoder options). Each is a format producers commonly send.
FFMPEG_FORMATS = [
    ("tone.wav", ["-c:a", "pcm_s24le"]),
    ("tone_rf64.wav", ["-c:a", "pcm_s16le", "-rf64", "always"]),
    ("tone.aiff", ["-c:a", "pcm_s16be"]),
    ("tone.flac", ["-c:a", "flac"]),
    ("tone_alac.m4a", ["-c:a", "alac"]),
    ("tone.m4a", ["-c:a", "aac"]),
    ("tone.mp3", ["-c:a", "libmp3lame"]),
    ("tone.ogg", ["-c:a", "libvorbis"]),
    ("tone.opus", ["-c:a", "libopus"]),
    ("tone.wma", ["-c:a", "wmav2"]),
]


@pytest.mark.parametrize("name,codec", FFMPEG_FORMATS)
def test_ffmpeg_decodes_producer_formats(tmp_path, name, codec):
    """A 2-second stereo tone in each format decodes to ~2 s of stereo audio."""
    from musixvid_analysis.audio_io import decode_audio

    path = tmp_path / name
    made = subprocess.run(
        ["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "sine=frequency=440:duration=2:sample_rate=48000",
         "-ac", "2", *codec, str(path)],
        capture_output=True, text=True,
    )
    if made.returncode != 0:
        pytest.skip(f"local ffmpeg cannot encode {name}: {made.stderr.strip()[:200]}")

    audio, sr = decode_audio(path)
    assert audio.shape[0] == 2
    assert sr == 48000
    # Lossy codecs add a little padding (encoder delay): allow 5%.
    assert abs(audio.shape[1] / sr - 2.0) < 0.1
    assert np.abs(audio).max() > 0.05  # not silence


def test_manifest_keeps_input_extension(tmp_path):
    for name, subtype in [("clicks.flac", "PCM_16"), ("clicks.mp3", "MPEG_LAYER_III")]:
        path = tmp_path / name
        sf.write(path, click_track(120, 20), SR, subtype=subtype)
        manifest = analyse(path, tmp_path / f"{name}.analysis", use_stems=False)
        assert manifest["source"]["file"] == name
        assert manifest["audio"]["file"] == "audio.flac"
        assert validate_bundle(tmp_path / f"{name}.analysis") == []
