"""Mix a click track over a bundle's audio, to check beats and downbeats by ear.

Downbeats get a higher, louder click; other beats a lower, quieter one. If the
clicks sit on the music's pulse and the high click lands on the "one" of every
bar, the beat tracking is right.
"""

from pathlib import Path

import numpy as np

from .audio_io import load_audio, write_flac
from .bundle import read_manifest

DOWNBEAT_CLICK = (1760.0, 0.6)  # (frequency Hz, gain): high and loud
BEAT_CLICK = (880.0, 0.3)  # low and quiet
CLICK_SECONDS = 0.03
MUSIC_GAIN = 0.7  # turn the music down a little so the clicks stand out


def click_sound(frequency: float, gain: float, sample_rate: int) -> np.ndarray:
    """A short sine 'tick' that dies away quickly."""
    t = np.arange(int(CLICK_SECONDS * sample_rate)) / sample_rate
    return (gain * np.exp(-t * 150) * np.sin(2 * np.pi * frequency * t)).astype(np.float32)


def add_clicks(audio: np.ndarray, sample_rate: int, beats_s, downbeats_s) -> np.ndarray:
    """Return (channels, samples) audio with clicks added on every beat."""
    out = audio * MUSIC_GAIN
    downbeats = set(np.round(downbeats_s, 3))
    sounds = {True: click_sound(*DOWNBEAT_CLICK, sample_rate), False: click_sound(*BEAT_CLICK, sample_rate)}
    for beat in beats_s:
        sound = sounds[round(beat, 3) in downbeats]
        start = int(round(beat * sample_rate))
        end = min(start + len(sound), out.shape[1])
        if start < end:
            out[:, start:end] += sound[: end - start]
    return out


def make_clicks_file(bundle_dir: Path, output: Path) -> Path:
    """Read the bundle's audio.flac and beats, write the clicked mix to `output`."""
    manifest = read_manifest(bundle_dir)
    audio, sample_rate = load_audio(bundle_dir / manifest["audio"]["file"])
    mixed = add_clicks(audio, sample_rate, manifest["beats_s"], manifest["downbeats_s"])
    write_flac(output, mixed, sample_rate)
    return output
