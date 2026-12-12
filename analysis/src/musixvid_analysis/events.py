"""Note-like events per voice: [time_s, strength 0..1, pitch_hz or None].

Onsets come from peaks in each voice's onset-strength curve. Pitch comes from
pYIN (a monophonic pitch tracker) for the pitched voices; it is only reported
when the note is clearly voiced, otherwise None (JSON null).
"""

import librosa
import numpy as np

from .audio_io import resample
from .features import ANALYSIS_SR, HOP, SIGNAL_RATE_HZ, fit_length

# Pitch range and analysis rate per pitched voice. A lower sample rate keeps pYIN
# fast; each rate is a multiple of 100 so one hop is one 100 Hz frame.
PITCH_SETTINGS = {
    "bass": {"sr": 8000, "fmin": 30.0, "fmax": 400.0, "frame_length": 1024},
    "vocals": {"sr": 16000, "fmin": 70.0, "fmax": 1100.0, "frame_length": 1024},
    "other": {"sr": 16000, "fmin": 50.0, "fmax": 2000.0, "frame_length": 1024},
}
MIN_STRENGTH = 0.05     # ignore onsets weaker than this (normalised onset strength)
MIN_LOUDNESS = 0.05     # ignore onsets where the voice is near-silent (stem bleed)
PITCH_WINDOW = (3, 15)  # frames after the onset to read pitch from (30..150 ms)
MIN_VOICED_FRACTION = 0.5


def pitch_track(mono: np.ndarray, voice: str, frames: int) -> np.ndarray | None:
    """f0 in Hz per 100 Hz frame (NaN where unvoiced), or None if the voice is unpitched."""
    settings = PITCH_SETTINGS.get(voice)
    if settings is None:
        return None
    sr = settings["sr"]
    audio = resample(mono, ANALYSIS_SR, sr)
    f0, _, _ = librosa.pyin(
        audio,
        fmin=settings["fmin"],
        fmax=settings["fmax"],
        sr=sr,
        frame_length=settings["frame_length"],
        hop_length=sr // SIGNAL_RATE_HZ,
    )
    return fit_length(f0, frames)


def detect_events(
    onset_raw: np.ndarray,
    onset_norm: np.ndarray,
    loudness_norm: np.ndarray,
    f0: np.ndarray | None,
) -> list[list]:
    """Turn a voice's onset curve into a list of [time_s, strength, pitch_hz|None]."""
    peaks = librosa.onset.onset_detect(
        onset_envelope=onset_raw, sr=ANALYSIS_SR, hop_length=HOP, units="frames"
    )
    events = []
    for frame in peaks:
        strength = float(onset_norm[frame])
        # Check loudness a little after the onset, where the note has built up.
        loudness = float(loudness_norm[frame: frame + 5].max())
        if strength < MIN_STRENGTH or loudness < MIN_LOUDNESS:
            continue
        pitch = _pitch_at(f0, frame) if f0 is not None else None
        events.append([round(frame / SIGNAL_RATE_HZ, 3), round(strength, 3), pitch])
    return events


def _pitch_at(f0: np.ndarray, frame: int) -> float | None:
    """Median f0 shortly after the onset, or None if mostly unvoiced there."""
    start, end = frame + PITCH_WINDOW[0], frame + PITCH_WINDOW[1]
    window = f0[start:end]
    if window.size == 0:
        return None
    voiced = window[~np.isnan(window)]
    if voiced.size < MIN_VOICED_FRACTION * window.size:
        return None
    return round(float(np.median(voiced)), 2)
