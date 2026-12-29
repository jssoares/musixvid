"""Tempo, beats and downbeats.

track_rhythm() is the single seam for beat tracking. Two trackers are available:

- "beat_this" (default): a neural network from CPJKU that finds beats AND
  downbeats directly from the audio. Much better at bar lines than a guess.
- "librosa": classic onset-based beat tracking plus a 4/4 downbeat guess.
  Used as a fallback if beat_this is missing or fails.

After tracking, fit_grid() can replace the tracked beats with a perfectly
regular grid when the music has a fixed tempo (drum machines, pocket synths).
"""

import warnings
from dataclasses import dataclass

import librosa
import numpy as np

from .features import HOP, SIGNAL_RATE_HZ, ANALYSIS_SR

BEATS_PER_BAR = 4  # used only by the librosa fallback, which cannot find bars itself
GRID_MAX_MEDIAN_RESIDUAL_S = 0.020  # tracked beats this close to a grid count as "fixed tempo"
GRID_MIN_INLIER_FRACTION = 0.6  # ...and most of them must be on it
GRID_OUTLIER_S = 0.060  # beats further than this from the grid are ignored while fitting


@dataclass
class Rhythm:
    tempo_bpm: float | None  # None when there are too few beats to tell
    beats_s: np.ndarray
    downbeats_s: np.ndarray
    tracker: str = ""
    tempo_constant: bool = False


@dataclass
class GridFit:
    """A fixed-tempo grid: beat n sits at offset_s + n * period_s."""

    offset_s: float
    period_s: float
    median_residual_s: float  # median |tracked beat - grid beat| over the beats used
    max_residual_s: float
    inlier_fraction: float  # share of tracked beats that sit on the grid


def track_rhythm(
    mix_mono: np.ndarray,
    onset_envelope: np.ndarray,
    accent_envelope: np.ndarray,
    duration_s: float,
    tracker: str = "beat_this",
    tempo_mode: str = "auto",
    bpm_hint: float | None = None,
    beats_per_bar_override: int | None = None,
    grid_offset_s: float = 0.0,
) -> Rhythm:
    """Estimate tempo, beat times and downbeat times.

    mix_mono: the mix at ANALYSIS_SR, for beat_this.
    onset_envelope / accent_envelope: 100 Hz envelopes, for the librosa fallback.
    tempo_mode: "auto" snaps to a fixed grid if the beats are steady enough,
    "constant" always does, "variable" never does.
    beats_per_bar_override: downbeat every N beats on a fitted grid (and in the librosa fallback).
    grid_offset_s: shift a fitted grid by hand, e.g. to put bar 1 on the right beat.
    """
    rhythm = None
    if tracker == "beat_this":
        try:
            rhythm = track_with_beat_this(mix_mono, ANALYSIS_SR)
        except Exception as error:  # missing package, failed model download, ...
            warnings.warn(f"beat_this failed ({error}); falling back to librosa")
    if rhythm is None:
        rhythm = track_with_librosa(onset_envelope, accent_envelope, beats_per_bar_override or BEATS_PER_BAR)
    print(f"  {rhythm.tracker}: {len(rhythm.beats_s)} beats, {len(rhythm.downbeats_s)} downbeats", flush=True)

    if tempo_mode != "variable" and len(rhythm.beats_s) >= 8:
        fit = fit_grid(rhythm.beats_s, bpm_hint)
        print(f"  grid fit: {60 / fit.period_s:.3f} BPM, median residual {fit.median_residual_s * 1000:.1f} ms, "
              f"max {fit.max_residual_s * 1000:.1f} ms, {fit.inlier_fraction:.1%} of beats on grid", flush=True)
        steady = (fit.median_residual_s < GRID_MAX_MEDIAN_RESIDUAL_S
                  and fit.inlier_fraction >= GRID_MIN_INLIER_FRACTION)
        if tempo_mode == "constant" and not steady:
            warnings.warn("--tempo constant: beats are not steady, using the fitted grid anyway")
        if steady or tempo_mode == "constant":
            rhythm = grid_rhythm(fit, rhythm, duration_s, beats_per_bar_override, grid_offset_s)
    return rhythm


def track_with_beat_this(mix_mono: np.ndarray, sample_rate: int) -> Rhythm:
    """Run the beat_this network on the CPU. The model is downloaded once and cached by torch."""
    from beat_this.inference import Audio2Beats  # imported here: it is slow and optional

    audio_to_beats = Audio2Beats(checkpoint_path="final0", device="cpu", dbn=False)
    beats, downbeats = audio_to_beats(np.asarray(mix_mono, dtype=np.float32), sample_rate)
    beats_s = np.asarray(beats, dtype=np.float64)
    downbeats_s = snap_to_beats(np.asarray(downbeats, dtype=np.float64), beats_s)
    return Rhythm(tempo_from_beats(beats_s), beats_s, downbeats_s, tracker="beat_this")


def track_with_librosa(onset_envelope: np.ndarray, accent_envelope: np.ndarray, per_bar: int = BEATS_PER_BAR) -> Rhythm:
    """Classic beat tracking; downbeats are a 4/4 guess from where the low end hits hardest."""
    _, beat_frames = librosa.beat.beat_track(
        onset_envelope=onset_envelope, sr=ANALYSIS_SR, hop_length=HOP, units="frames"
    )
    beats_s = beat_frames.astype(np.float64) / SIGNAL_RATE_HZ
    downbeats_s = estimate_downbeats(beats_s, accent_envelope, per_bar)
    return Rhythm(tempo_from_beats(beats_s), beats_s, downbeats_s, tracker="librosa")


def tempo_from_beats(beats_s: np.ndarray) -> float | None:
    """Tempo from the median gap between beats: robust to a few missed or extra beats.

    The gaps within 10% of the median are then averaged, because beat_this
    rounds times to 20 ms frames: at 128 BPM every gap is 0.46 or 0.48 s, and
    only their average gives the true 0.469 s.
    """
    if len(beats_s) < 2:
        # No gap to measure: say "unknown" (null in the manifest) rather
        # than 0, so the engine uses its default tempo.
        return None
    gaps = np.diff(beats_s)
    median = np.median(gaps)
    return float(60.0 / gaps[np.abs(gaps - median) <= 0.1 * median].mean())


def snap_to_beats(times_s: np.ndarray, beats_s: np.ndarray) -> np.ndarray:
    """Move each time onto its nearest beat (downbeats must be beats), dropping duplicates."""
    if len(times_s) == 0 or len(beats_s) == 0:
        return np.array([], dtype=np.float64)
    nearest = np.abs(beats_s[None, :] - times_s[:, None]).argmin(axis=1)
    return beats_s[np.unique(nearest)]


def beats_per_bar(beats_s: np.ndarray, downbeats_s: np.ndarray) -> int:
    """How many beats usually sit between two downbeats (4 for 4/4, 3 for 3/4, ...)."""
    counts = np.diff(np.searchsorted(beats_s, downbeats_s))
    counts = counts[(counts >= 2) & (counts <= 12)]  # 1 = tracker glitch (two downbeats in a row)
    if len(counts) == 0:
        return BEATS_PER_BAR
    values, votes = np.unique(counts, return_counts=True)
    return int(values[np.argmax(votes)])


def fit_grid(beats_s: np.ndarray, bpm_hint: float | None = None) -> GridFit:
    """Fit beat_n = offset + n * period to the tracked beats.

    Why: a drum machine never drifts, so a straight line through all beats is
    more accurate than any single tracked beat, and it also fills gaps where the
    tracker found nothing (quiet or beatless passages).

    1. Search: try many periods within +-1.5% of the first guess (the --bpm hint,
       or the tracked tempo) and keep the one where the beats line up best
       (see grid_alignment). Stray or missing beats barely affect this.
    2. Refine: beats within GRID_OUTLIER_S of that grid get a least-squares
       line fit; repeat a couple of times. The period is fitted, not fixed,
       so a slightly fast/slow recorder clock is fine.
    """
    guess = 60.0 / (bpm_hint or tempo_from_beats(beats_s))
    # Step size: small enough that the grid drifts < 5 ms over the whole track.
    periods_in_track = (beats_s[-1] - beats_s[0]) / guess
    step = 0.005 / max(periods_in_track, 1.0)
    candidates = np.arange(0.985 * guess, 1.015 * guess, step)
    scores = [grid_alignment(beats_s, p)[0] for p in candidates]
    period = float(candidates[int(np.argmax(scores))])
    offset = grid_alignment(beats_s, period)[1]
    for _ in range(3):
        n = np.round((beats_s - offset) / period)
        keep = np.abs(beats_s - (offset + n * period)) < GRID_OUTLIER_S
        if keep.sum() < 2:
            return GridFit(offset, period, np.inf, np.inf, 0.0)  # hopeless: will not be used
        period, offset = np.polyfit(n[keep], beats_s[keep], 1)
    n = np.round((beats_s - offset) / period)
    residuals = np.abs(beats_s - (offset + n * period))
    used = residuals[residuals < GRID_OUTLIER_S]
    return GridFit(
        offset_s=float(offset),
        period_s=float(period),
        median_residual_s=float(np.median(used)) if len(used) else np.inf,
        max_residual_s=float(used.max()) if len(used) else np.inf,
        inlier_fraction=float(len(used) / len(beats_s)),
    )


def grid_alignment(beats_s: np.ndarray, period: float) -> tuple[float, float]:
    """How well the beats line up on a grid with this period, and where that grid sits.

    Each beat is turned into an angle on a circle one period long. If the beats
    are on a grid, the angles bunch together and their average vector is long
    (score near 1); random beats cancel out (score near 0). The average angle
    gives the grid's offset.
    """
    vectors = np.exp(2j * np.pi * beats_s / period)
    mean = vectors.mean()
    return float(abs(mean)), float((np.angle(mean) / (2 * np.pi)) % 1.0 * period)


def grid_rhythm(
    fit: GridFit, tracked: Rhythm, duration_s: float, per_bar: int | None = None, grid_offset_s: float = 0.0
) -> Rhythm:
    """Lay the fitted grid over the whole track; pick the bar phase by majority vote.

    Every tracked downbeat votes for "which beat number modulo beats-per-bar is
    the one"; the most popular answer wins, so a few wrong downbeats don't matter.
    per_bar overrides the beats-per-bar the tracker suggests. grid_offset_s then
    moves the whole grid (beats and bars together), so a hand-picked shift of
    one beat really moves bar 1 by one beat instead of being voted back.
    """
    numbers = np.arange(np.ceil(-fit.offset_s / fit.period_s), np.floor((duration_s - fit.offset_s) / fit.period_s) + 1)
    beats_s = fit.offset_s + numbers * fit.period_s
    inside = (beats_s >= 0) & (beats_s <= duration_s)
    numbers, beats_s = numbers[inside].astype(int), beats_s[inside]

    per_bar = per_bar or beats_per_bar(tracked.beats_s, tracked.downbeats_s)
    phase = 0
    if len(tracked.downbeats_s):
        votes = np.round((tracked.downbeats_s - fit.offset_s) / fit.period_s).astype(int) % per_bar
        phase = int(np.bincount(votes, minlength=per_bar).argmax())
    downbeats_s = beats_s[numbers % per_bar == phase]
    if grid_offset_s:
        # Shift, then extend/trim so the grid still covers exactly 0..duration.
        first, step = beats_s[0] + grid_offset_s, fit.period_s
        down_numbers = np.round((downbeats_s + grid_offset_s - first) / step).astype(int)
        all_beats = np.arange(first % step, duration_s, step)  # first beat at or after 0
        all_numbers = np.round((all_beats - first) / step).astype(int)
        down_phase = down_numbers[0] % per_bar if len(down_numbers) else 0
        beats_s = all_beats
        downbeats_s = all_beats[(all_numbers - down_phase) % per_bar == 0]
    return Rhythm(60.0 / fit.period_s, beats_s, downbeats_s, tracker=tracked.tracker, tempo_constant=True)


def estimate_downbeats(beats_s: np.ndarray, accent_envelope: np.ndarray, beats_per_bar: int = BEATS_PER_BAR) -> np.ndarray:
    """Pick every `beats_per_bar`-th beat, choosing the starting phase with the most accent energy.

    In most popular music the kick drum / bass hits hardest on beat one, so the
    phase whose beats carry the most low-frequency onset energy is our best guess.
    """
    if len(beats_s) < beats_per_bar:
        return beats_s.copy()
    frames = np.clip(np.round(beats_s * SIGNAL_RATE_HZ).astype(int), 0, len(accent_envelope) - 1)
    # Look at a small window (+-30 ms) around each beat: tracked beats are not sample-exact.
    window = 3
    strengths = np.array([accent_envelope[max(f - window, 0): f + window + 1].max() for f in frames])
    # Mean (not sum) so phases with one fewer beat are not penalised.
    phase_scores = [strengths[phase::beats_per_bar].mean() for phase in range(beats_per_bar)]
    best_phase = int(np.argmax(phase_scores))
    return beats_s[best_phase::beats_per_bar].copy()
