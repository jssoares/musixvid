"""Song structure: a novelty curve and labelled sections.

Method (classic Foote 2000):
1. Average chroma (harmony) and MFCC (timbre) over each beat.
2. Build a self-similarity matrix: how alike is beat i to beat j.
3. Slide a checkerboard kernel along the diagonal: it scores high where the
   music before a point is self-similar, the music after is self-similar, but
   the two differ -> a section boundary.
4. Peaks of that novelty curve become boundaries (at least ~8 bars apart).
5. Sections are clustered by their average features so repeats share a label.
"""

from dataclasses import dataclass

import numpy as np
from scipy.cluster.hierarchy import fcluster, linkage
from scipy.signal import find_peaks

from .features import SIGNAL_RATE_HZ
from .rhythm import BEATS_PER_BAR

MIN_SECTION_BARS = 8
MIN_SECTION_BEATS = MIN_SECTION_BARS * BEATS_PER_BAR
KERNEL_BEATS = 32            # checkerboard half-width 16 beats = 4 bars each side
PEAK_PROMINENCE = 0.3        # on a 0..1 novelty curve; lower -> more, shorter sections
LABEL_DISTANCE = 0.5         # cosine distance under which two sections count as "the same"


@dataclass
class Section:
    start_s: float
    end_s: float
    label: str


def beat_sync(features: np.ndarray, beat_frames: np.ndarray) -> np.ndarray:
    """Median of each feature between consecutive beats. features: (frames, dims)."""
    edges = np.concatenate([[0], beat_frames, [len(features)]])
    edges = np.unique(np.clip(edges, 0, len(features)))
    rows = [np.median(features[a:b], axis=0) for a, b in zip(edges[:-1], edges[1:]) if b > a]
    return np.array(rows)


def standardise(features: np.ndarray) -> np.ndarray:
    """Zero mean, unit variance per dimension, so chroma and MFCC weigh equally."""
    return (features - features.mean(axis=0)) / (features.std(axis=0) + 1e-8)


def self_similarity(features: np.ndarray) -> np.ndarray:
    """Cosine similarity between every pair of rows."""
    unit = features / (np.linalg.norm(features, axis=1, keepdims=True) + 1e-8)
    return unit @ unit.T


def checkerboard_kernel(size: int) -> np.ndarray:
    """A +/- checkerboard tapered by a Gaussian so distant beats count less."""
    half = size // 2
    axis = np.arange(-half, half) + 0.5
    sign = np.sign(axis)
    gauss = np.exp(-0.5 * (axis / (half / 2.0)) ** 2)
    return np.outer(sign * gauss, sign * gauss)


def novelty_curve(similarity: np.ndarray, kernel_size: int = KERNEL_BEATS) -> np.ndarray:
    """Correlate the kernel along the main diagonal; result is normalised to 0..1."""
    n = len(similarity)
    kernel = checkerboard_kernel(kernel_size)
    half = kernel_size // 2
    padded = np.pad(similarity, half, mode="edge")
    novelty = np.array([np.sum(padded[i:i + kernel_size, i:i + kernel_size] * kernel) for i in range(n)])
    novelty = np.maximum(novelty, 0.0)
    peak = novelty.max()
    return novelty / peak if peak > 0 else novelty


def pick_boundaries(novelty: np.ndarray, min_beats: int) -> np.ndarray:
    """Indices (in beats) of novelty peaks at least `min_beats` apart and away from the ends."""
    peaks, _ = find_peaks(novelty, distance=min_beats, prominence=PEAK_PROMINENCE)
    keep = (peaks >= min_beats) & (peaks <= len(novelty) - min_beats)
    return peaks[keep]


def label_sections(segment_features: list[np.ndarray]) -> list[str]:
    """Cluster sections by mean feature vector; label in order of first appearance (A, B, C...)."""
    if len(segment_features) == 1:
        return ["A"]
    means = np.array([seg.mean(axis=0) for seg in segment_features])
    tree = linkage(means, method="average", metric="cosine")
    clusters = fcluster(tree, t=LABEL_DISTANCE, criterion="distance")
    names: dict[int, str] = {}
    labels = []
    for cluster in clusters:
        if cluster not in names:
            names[cluster] = _label_name(len(names))
        labels.append(names[cluster])
    return labels


def _label_name(index: int) -> str:
    """A, B, ..., Z, then AA, AB, ... (very unlikely, but never crash)."""
    letters = "ABCDEFGHIJKLMNOPQRSTUVWXYZ"
    if index < 26:
        return letters[index]
    return letters[index // 26 - 1] + letters[index % 26]


def analyse_structure(
    chroma: np.ndarray,
    mfcc: np.ndarray,
    beats_s: np.ndarray,
    downbeats_s: np.ndarray,
    duration_s: float,
    frames: int,
) -> tuple[np.ndarray, list[Section]]:
    """Return (novelty at 100 Hz in 0..1, sections covering 0..duration)."""
    if len(beats_s) < 2 * MIN_SECTION_BEATS:
        # Too short to have structure: one section, flat novelty.
        return np.zeros(frames, dtype=np.float32), [Section(0.0, duration_s, "A")]

    beat_frames = np.round(beats_s * SIGNAL_RATE_HZ).astype(int)
    features = np.hstack([standardise(beat_sync(chroma, beat_frames)), standardise(beat_sync(mfcc, beat_frames))])
    # beat_sync row k covers [edge_k, edge_k+1): row 0 is before the first beat.
    row_times = np.concatenate([[0.0], beats_s])[: len(features)]

    novelty_beats = novelty_curve(self_similarity(features))
    frame_times = np.arange(frames) / SIGNAL_RATE_HZ
    novelty = np.interp(frame_times, row_times, novelty_beats).astype(np.float32)

    boundary_rows = pick_boundaries(novelty_beats, MIN_SECTION_BEATS)
    # Structure changes land on bar lines, so each boundary moves to the nearest
    # downbeat. The track start (0.0) and end stay where they are; a boundary
    # that snaps onto either of them is dropped rather than making an empty section.
    boundary_times = {_snap(row_times[r], downbeats_s) for r in boundary_rows}
    edges = [0.0] + sorted(t for t in boundary_times if 0.0 < t < duration_s) + [duration_s]

    segments = []
    for start, end in zip(edges[:-1], edges[1:]):
        rows = (row_times >= start) & (row_times < end)
        segments.append(features[rows] if rows.any() else features[:1])
    labels = label_sections(segments)
    sections = [Section(float(s), float(e), lab) for s, e, lab in zip(edges[:-1], edges[1:], labels)]
    return novelty, merge_repeats(sections)


def merge_repeats(sections: list[Section]) -> list[Section]:
    """Join neighbouring sections with the same label: they are one longer section."""
    merged = [sections[0]]
    for section in sections[1:]:
        if section.label == merged[-1].label:
            merged[-1] = Section(merged[-1].start_s, section.end_s, section.label)
        else:
            merged.append(section)
    return merged


def _snap(time_s: float, downbeats_s: np.ndarray) -> float:
    """Move a boundary to the nearest downbeat: sections start on bar lines."""
    if len(downbeats_s) == 0:
        return float(time_s)
    return float(downbeats_s[np.argmin(np.abs(downbeats_s - time_s))])
