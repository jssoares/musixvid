"""Dense per-frame features at 100 Hz: loudness, onsets, panning, bands, brightness, chroma.

All analysis runs at ANALYSIS_SR so that one hop is exactly one 100 Hz frame.
Values are normalised per track (see normalise()) so quiet and loud tracks both
use the full 0..1 range.
"""

import librosa
import numpy as np

SIGNAL_RATE_HZ = 100
ANALYSIS_SR = 24000                      # 24 kHz / 100 Hz = 240 samples per frame
HOP = ANALYSIS_SR // SIGNAL_RATE_HZ
N_FFT = 2048                             # ~85 ms window: good for bands and onsets
CHROMA_N_FFT = 8192                      # longer window: needed to resolve low notes
CHROMA_HOP = 10 * HOP                    # chroma is measured 10 times a second (see mix_spectral_features)
BAND_EDGES_HZ = (250.0, 4000.0)


def frame_count(num_samples: int, sample_rate: int) -> int:
    """Number of 100 Hz frames needed to cover the whole source."""
    return int(np.ceil(num_samples * SIGNAL_RATE_HZ / sample_rate))


def fit_length(values: np.ndarray, frames: int) -> np.ndarray:
    """Pad (with the last value) or trim the first axis to exactly `frames` rows.

    librosa's frame counts differ by one or two from ours depending on padding,
    and the bundle requires an exact length.
    """
    if len(values) >= frames:
        return values[:frames]
    pad = [(0, frames - len(values))] + [(0, 0)] * (values.ndim - 1)
    return np.pad(values, pad, mode="edge")


def upsample_frames(coarse: np.ndarray, step: float, frames: int) -> np.ndarray:
    """Fill in `frames` rows from coarse rows `step` apart (in coarse rows), by
    drawing a straight line between neighbours. Values stay within the range of
    the coarse rows, so 0..1 stays 0..1."""
    positions = np.arange(frames) * step
    rows = np.arange(len(coarse))
    if len(coarse) == 0:
        return np.zeros((frames, coarse.shape[1]), dtype=np.float32)
    return np.stack([np.interp(positions, rows, coarse[:, k]) for k in range(coarse.shape[1])], axis=1)


def normalise(values: np.ndarray, floor: float = 1e-9, percentile: float = 99.0) -> np.ndarray:
    """Scale so the `percentile`-th value maps to 1, then clip to 0..1.

    A high percentile (instead of the max) stops one loud spike from squashing
    the rest. `floor` is the smallest allowed scale: it stops an almost-silent
    stem (e.g. faint bleed in a vocal stem of an instrumental) being blown up to
    full range.
    """
    scale = max(percentile_scale(values, percentile), floor)
    return np.clip(values / scale, 0.0, 1.0).astype(np.float32)


def percentile_scale(values: np.ndarray, percentile: float = 99.0) -> float:
    """A robust "loud" level: the percentile over frames that are not near-silent.

    Ignoring near-silent frames means a track with long quiet passages is not
    judged by its silence.
    """
    loud = values[values > 0.01 * values.max()] if values.max() > 0 else values
    return float(np.percentile(loud, percentile)) if loud.size else 0.0


def raw_rms(mono: np.ndarray, frames: int) -> np.ndarray:
    """Un-normalised RMS loudness per frame."""
    rms = librosa.feature.rms(y=mono, frame_length=N_FFT // 2, hop_length=HOP)[0]
    return fit_length(rms, frames)


def raw_onset(mono: np.ndarray, frames: int) -> np.ndarray:
    """Un-normalised onset strength (spectral flux on a mel spectrogram)."""
    onset = librosa.onset.onset_strength(y=mono, sr=ANALYSIS_SR, hop_length=HOP, n_fft=N_FFT)
    return fit_length(onset, frames)


def pan(stereo: np.ndarray, frames: int) -> np.ndarray:
    """Stereo position per frame: (R - L) / (R + L), from -1 (left) to +1 (right).

    This is already in -1..1, so it is not stretched: stretching would make a
    nearly-centred voice look hard-panned. Silent frames read as centre (0).
    """
    left = raw_rms(stereo[0], frames)
    right = raw_rms(stereo[1], frames)
    total = left + right
    silent = total < 1e-4
    position = np.where(silent, 0.0, (right - left) / np.maximum(total, 1e-12))
    # Light smoothing (~50 ms) so the value does not jitter frame to frame.
    kernel = np.ones(5) / 5
    return np.clip(np.convolve(position, kernel, mode="same"), -1.0, 1.0).astype(np.float32)


def mix_spectral_features(mono: np.ndarray, frames: int) -> dict[str, np.ndarray]:
    """Band energies, spectral centroid and chroma for the full mix (raw, before normalising)."""
    power = np.abs(librosa.stft(mono, n_fft=N_FFT, hop_length=HOP)) ** 2
    freqs = librosa.fft_frequencies(sr=ANALYSIS_SR, n_fft=N_FFT)
    low_edge, high_edge = BAND_EDGES_HZ

    def band(mask: np.ndarray) -> np.ndarray:
        # sqrt turns summed power back into an amplitude, which reads more naturally.
        return fit_length(np.sqrt(power[mask].sum(axis=0)), frames)

    features = {
        "band.low": band(freqs < low_edge),
        "band.mid": band((freqs >= low_edge) & (freqs < high_edge)),
        "band.high": band(freqs >= high_edge),
        "centroid": fit_length(librosa.feature.spectral_centroid(S=np.sqrt(power), sr=ANALYSIS_SR)[0], frames),
    }
    del power

    # Chroma from its own, longer STFT so bass notes land in the right pitch class.
    # librosa already scales each frame so its loudest pitch class is 1.
    # WHY a 10x larger hop: an 8192-point STFT every 240 samples needs ~3 GB
    # for 10 minutes of audio. Harmony changes slowly, so chroma is measured
    # 10 times a second and then smoothly filled in to the 100 Hz frames.
    chroma = librosa.feature.chroma_stft(y=mono, sr=ANALYSIS_SR, n_fft=CHROMA_N_FFT, hop_length=CHROMA_HOP)
    features["chroma"] = fit_length(upsample_frames(chroma.T, HOP / CHROMA_HOP, frames), frames)  # (frames, 12)
    return features


def normalise_centroid(centroid_hz: np.ndarray, loudness: np.ndarray) -> np.ndarray:
    """Map the centroid onto 0..1 on a log-frequency scale between this track's 2nd and 98th percentiles.

    Centroid is meaningless in silence, so silent frames are ignored when picking
    the range and set to 0.
    """
    audible = loudness > 0.02
    log_c = np.log2(np.maximum(centroid_hz, 20.0))
    reference = log_c[audible] if audible.any() else log_c
    low, high = np.percentile(reference, [2, 98])
    scaled = (log_c - low) / max(high - low, 1e-6)
    scaled[~audible] = 0.0
    return np.clip(scaled, 0.0, 1.0).astype(np.float32)


def mfcc(mono: np.ndarray, frames: int) -> np.ndarray:
    """MFCCs (timbre) at frame rate, used together with chroma for structure analysis."""
    mfcc = librosa.feature.mfcc(y=mono, sr=ANALYSIS_SR, n_mfcc=13, n_fft=N_FFT, hop_length=HOP)
    return fit_length(mfcc.T, frames)  # (frames, 13)
