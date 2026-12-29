"""The analysis pipeline: audio file in, bundle folder out.

Each stage is timed so slow steps are easy to spot.
"""

import os
import shutil
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path

import numpy as np

from . import __version__
from .audio_io import decode_audio, load_audio, resample, sha256_file, to_mono, to_stereo, write_flac
from .bundle import FORMAT_NAME, FORMAT_VERSION, Signal, write_bundle
from .events import detect_events, pitch_track
from .features import (
    ANALYSIS_SR,
    SIGNAL_RATE_HZ,
    frame_count,
    mfcc,
    mix_spectral_features,
    normalise,
    normalise_centroid,
    pan,
    percentile_scale,
    raw_onset,
    raw_rms,
)
from .midi import load_midi, midi_events, midi_rhythm_tempo, midi_signals
from .rhythm import Rhythm, track_rhythm
from .rhythm import beats_per_bar as count_beats_per_bar
from .stems import STEM_VOICES, cached_stems_valid, keep_stems, separate, stem_paths
from .structure import analyse_structure

STEM_FLOOR = 0.03  # a stem quieter than ~-30 dB relative to the mix is not stretched to full range
TIMINGS: dict[str, float] = {}


# Rough share of the total run time of each stage (CPU, with stems). Only used
# to turn "which stage are we in" into a percentage for the engine's progress bar.
STAGE_WEIGHTS = {"decode": 3, "stems": 60, "load stems": 2, "features": 6, "midi": 1, "rhythm": 15,
                 "structure": 4, "events": 8, "write": 1}
# Stage name -> percentage at which it starts, for the run in progress.
_PROGRESS_PLAN: dict[str, int] = {}


def progress_plan(stages: list[str]) -> dict[str, int]:
    """Percentage (0-100) at which each of these stages starts, weighted by STAGE_WEIGHTS."""
    total = sum(STAGE_WEIGHTS[s] for s in stages)
    plan, done = {}, 0
    for s in stages:
        plan[s] = round(100 * done / total)
        done += STAGE_WEIGHTS[s]
    return plan


def progress_line(stage_name: str, percent: int) -> str:
    """One machine-readable line, e.g. "PROGRESS load_stems 64".

    The engine reads these from our stdout to draw its progress bar. The stage
    is one word (spaces become underscores) so the line is easy to split.
    """
    return f"PROGRESS {stage_name.replace(' ', '_')} {max(0, min(100, int(percent)))}"


def stage_progress(name: str):
    """A callback taking 0..1 within stage `name`; prints a PROGRESS line each time the
    whole-run percentage moves on by at least one."""
    stages = list(_PROGRESS_PLAN)
    if name not in _PROGRESS_PLAN:
        return None
    start = _PROGRESS_PLAN[name]
    following = stages.index(name) + 1
    end = _PROGRESS_PLAN[stages[following]] if following < len(stages) else 100
    last = [start]

    def report(fraction: float) -> None:
        percent = start + int((end - start) * max(0.0, min(1.0, fraction)))
        if percent > last[0]:
            last[0] = percent
            print(progress_line(name, percent), flush=True)

    return report


@contextmanager
def stage(name: str):
    """Print and record how long a stage took."""
    if name in _PROGRESS_PLAN:
        print(progress_line(name, _PROGRESS_PLAN[name]), flush=True)
    print(f"[{name}] ...", flush=True)
    start = time.perf_counter()
    yield
    TIMINGS[name] = time.perf_counter() - start
    print(f"[{name}] done in {TIMINGS[name]:.1f} s", flush=True)


def analyse(
    source: Path,
    bundle_dir: Path,
    use_stems: bool = True,
    keep_stems_in_bundle: bool = False,
    tmp_dir: Path | None = None,
    force: bool = False,
    beat_tracker: str = "beat_this",
    tempo_mode: str = "auto",
    bpm_hint: float | None = None,
    midi_path: Path | None = None,
    midi_offset_s: float = 0.0,
    beats_per_bar: int | None = None,
    grid_offset_s: float = 0.0,
) -> dict:
    """Run every stage and write the bundle. Returns the manifest that was written.

    beat_tracker / tempo_mode / bpm_hint / beats_per_bar / grid_offset_s are passed to
    rhythm.track_rhythm(). With a MIDI file the beats come from its tempo map instead,
    because a sequencer's own grid is exact.

    Intermediate files go into a scratch folder inside tmp_dir (default: the
    system temp folder) that is deleted at the end. Stems are only written into
    the bundle when keep_stems_in_bundle is True.

    The new bundle is built completely inside the scratch folder and only swapped
    into place at the very end. WHY: if anything fails halfway, the old bundle
    (if any) is left exactly as it was, instead of a new audio.flac sitting next
    to an old manifest.json.
    """
    with tempfile.TemporaryDirectory(prefix="musixvid-", dir=tmp_dir) as work:
        work_dir = Path(work)
        new_bundle = work_dir / "bundle"
        new_bundle.mkdir()
        manifest = _analyse(source, bundle_dir, new_bundle, work_dir, use_stems, keep_stems_in_bundle, force,
                            beat_tracker, tempo_mode, bpm_hint, midi_path, midi_offset_s, beats_per_bar,
                            grid_offset_s)
        # Check the new bundle BEFORE it replaces the old one: a bundle that
        # fails the check must never take the place of a good one.
        from .validate import validate_bundle
        problems = validate_bundle(new_bundle)
        if problems:
            raise RuntimeError("the new analysis failed its check (the old one was kept): " + "; ".join(problems))
        swap_into_place(new_bundle, bundle_dir)
        return manifest


def swap_into_place(new_bundle: Path, bundle_dir: Path) -> None:
    """Replace bundle_dir with new_bundle so readers never see a half-old, half-new bundle.

    Steps: move the old bundle aside, rename the new one in, then delete the old one.
    A rename is instant and all-or-nothing, but only works within one filesystem.
    """
    bundle_dir = bundle_dir.absolute()
    bundle_dir.parent.mkdir(parents=True, exist_ok=True)
    staged = bundle_dir.with_name(f".{bundle_dir.name}.new-{os.getpid()}")
    old = bundle_dir.with_name(f".{bundle_dir.name}.old-{os.getpid()}")
    try:
        try:
            os.rename(new_bundle, staged)
        except OSError:
            # The temp folder is on a different disk, so rename is impossible.
            # Copy next to the target first (slow, not atomic, but the real bundle
            # is untouched while we copy), then the step below is a quick rename.
            shutil.copytree(new_bundle, staged)
        if bundle_dir.exists():
            os.rename(bundle_dir, old)
        try:
            os.rename(staged, bundle_dir)
        except OSError:
            if old.exists():
                os.rename(old, bundle_dir)  # put the old bundle back
            raise
    finally:
        shutil.rmtree(staged, ignore_errors=True)
    shutil.rmtree(old, ignore_errors=True)


def clean_times(times: np.ndarray, duration_s: float) -> list[float]:
    """Beat times as the engine needs them: finite, inside the track, sorted, no duplicates.

    Rounding to 1 ms first, so two beats that round to the same value become one.
    """
    times = np.asarray(times, dtype=float)
    times = times[np.isfinite(times) & (times >= 0) & (times <= duration_s)]
    return [float(t) for t in np.unique(np.round(times, 3))]


def _analyse(source, bundle_dir, new_bundle, work_dir, use_stems, keep_stems_in_bundle, force, beat_tracker,
             tempo_mode, bpm_hint, midi_path, midi_offset_s, beats_per_bar, grid_offset_s) -> dict:
    """The body of analyse(). Reads cached stems from bundle_dir (the old bundle) but
    writes only into new_bundle; work_dir is a scratch folder deleted afterwards."""
    TIMINGS.clear()
    stages = ["decode"] + (["stems", "load stems"] if use_stems else []) + ["features"]
    stages += (["midi"] if midi_path is not None else []) + ["rhythm", "structure", "events", "write"]
    _PROGRESS_PLAN.clear()
    _PROGRESS_PLAN.update(progress_plan(stages))

    with stage("decode"):
        # Decode once with ffmpeg, save the samples as audio.flac (what the engine
        # plays) and analyse exactly those samples, so playback and analysis line up.
        audio, sample_rate = decode_audio(source)
        source_sha = sha256_file(source)
        channels, num_samples = audio.shape
        # WHY: the engine divides by the channel count; an empty file is useless anyway.
        if channels < 1 or num_samples == 0:
            raise ValueError(f"{source}: no audio (channels={channels}, samples={num_samples})")
        write_flac(new_bundle / "audio.flac", audio, sample_rate)
        duration_s = num_samples / sample_rate
        frames = frame_count(num_samples, sample_rate)

    # Voice name -> stereo audio at ANALYSIS_SR. The mix is always a voice.
    voices: dict[str, np.ndarray] = {"mix": resample(to_stereo(audio), sample_rate, ANALYSIS_SR)}
    voice_entries = [{"id": "mix", "source": "mix"}]

    old_stems_dir = bundle_dir / "stems"
    stems_dir = new_bundle / "stems"
    if use_stems:
        with stage("stems"):
            if keep_stems_in_bundle and not force and cached_stems_valid(old_stems_dir, source_sha):
                print("  using cached stems", flush=True)
                # Copy them into the new bundle; the old bundle is deleted at the swap.
                shutil.copytree(old_stems_dir, stems_dir)
                paths = stem_paths(stems_dir)
            else:
                paths = separate(audio, sample_rate, work_dir, on_progress=stage_progress("stems"))
                if keep_stems_in_bundle:
                    paths = keep_stems(paths, stems_dir, source_sha)
        with stage("load stems"):
            for voice, path in paths.items():
                stem, stem_sr = load_audio(path)
                voices[voice] = resample(to_stereo(stem), stem_sr, ANALYSIS_SR)
                entry = {"id": voice, "source": "stem"}
                if keep_stems_in_bundle:
                    entry["stem_file"] = f"stems/{voice}.flac"
                voice_entries.append(entry)
    # (Stems from an earlier run are not copied over, so they vanish at the swap.)
    del audio

    signals: list[Signal] = []
    with stage("features"):
        raw = {}
        for voice, stereo in voices.items():
            mono = to_mono(stereo)
            raw[voice] = {"rms": raw_rms(mono, frames), "onset": raw_onset(mono, frames)}
            raw[voice]["pan"] = pan(stereo, frames)

        # Stems are normalised on their own scale, but never more than STEM_FLOOR
        # below the mix: an almost-empty stem should stay almost empty.
        norm = {}
        for voice in voices:
            floors = {"rms": 1e-9, "onset": 1e-9}
            if voice != "mix":
                # max(..., 1e-9): a silent mix gives a floor of 0, and 0/0 would be NaN.
                floors = {k: max(STEM_FLOOR * percentile_scale(raw["mix"][k]), 1e-9) for k in floors}
            norm[voice] = {k: normalise(raw[voice][k], floor=floors[k]) for k in ("rms", "onset")}
            signals += [
                Signal(f"{voice}.rms", norm[voice]["rms"], (0, 1), "loudness envelope"),
                Signal(f"{voice}.onset", norm[voice]["onset"], (0, 1), "onset strength (spectral flux)"),
                Signal(f"{voice}.pan", raw[voice]["pan"], (-1, 1), "stereo position, -1 left, +1 right"),
            ]

        mix_mono = to_mono(voices["mix"])
        spectral = mix_spectral_features(mix_mono, frames)
        for band, label in [("low", "<250 Hz"), ("mid", "250-4000 Hz"), ("high", ">4000 Hz")]:
            signals.append(Signal(f"mix.band.{band}", normalise(spectral[f"band.{band}"]), (0, 1), f"band energy {label}"))
        signals.append(Signal("mix.centroid", normalise_centroid(spectral["centroid"], norm["mix"]["rms"]), (0, 1),
                              "spectral centroid (brightness)"))
        chroma = spectral["chroma"].astype(np.float32)
        chroma[norm["mix"]["rms"] < 0.02] = 0.0  # chroma of silence is just noise
        signals.append(Signal("mix.chroma", chroma, (0, 1), "pitch-class energy, C..B"))
        mix_mfcc = mfcc(mix_mono, frames)

    midi = None
    if midi_path is not None:
        with stage("midi"):
            midi = load_midi(midi_path, midi_offset_s, beats_per_bar)
            print_midi_summary(midi, duration_s)

    with stage("rhythm"):
        # Downbeat accent: drum onsets if we have a drum stem, plus low-band flux of the mix.
        low_flux = np.maximum(np.diff(spectral["band.low"], prepend=spectral["band.low"][0]), 0.0)
        accent = normalise(low_flux)
        if "drums" in norm:
            accent = accent + norm["drums"]["onset"]
        if midi is not None:
            inside = (midi.beats_s >= 0) & (midi.beats_s <= duration_s)
            down_inside = (midi.downbeats_s >= 0) & (midi.downbeats_s <= duration_s)
            rhythm = Rhythm(midi_rhythm_tempo(midi), midi.beats_s[inside], midi.downbeats_s[down_inside],
                            tracker="midi", tempo_constant=midi.tempo_constant)
            print(f"  midi: {len(rhythm.beats_s)} beats, {len(rhythm.downbeats_s)} downbeats", flush=True)
        else:
            rhythm = track_rhythm(
                mix_mono, raw["mix"]["onset"], accent, duration_s,
                tracker=beat_tracker, tempo_mode=tempo_mode, bpm_hint=bpm_hint,
                beats_per_bar_override=beats_per_bar, grid_offset_s=grid_offset_s,
            )

    with stage("structure"):
        novelty, sections = analyse_structure(
            spectral["chroma"], mix_mfcc, rhythm.beats_s, rhythm.downbeats_s, duration_s, frames
        )
        signals.append(Signal("mix.novelty", novelty, (0, 1), "structural novelty (peaks at section changes)"))

    events: dict[str, list] = {}
    with stage("events"):
        event_voices = [v for v in voices if v != "mix"] or ["mix"]
        for voice in event_voices:
            f0 = pitch_track(to_mono(voices[voice]), voice, frames)
            events[voice] = detect_events(raw[voice]["onset"], norm[voice]["onset"], norm[voice]["rms"], f0)
            print(f"  {voice}: {len(events[voice])} events", flush=True)
        if midi is not None:
            for channel in sorted({n.channel for n in midi.notes}):
                voice = f"midi.ch{channel}"
                notes = [n for n in midi.notes if n.channel == channel]
                events[voice] = midi_events(notes, duration_s)
                gate, velocity = midi_signals(notes, frames, SIGNAL_RATE_HZ)
                signals += [
                    Signal(f"{voice}.gate", gate, (0, 1), "held-note count, normalised"),
                    Signal(f"{voice}.velocity", velocity, (0, 1), "velocity of the most recent held note"),
                ]
                voice_entries.append({"id": voice, "source": "midi", "channel": channel,
                                      "name": midi.channel_names.get(channel)})

    with stage("write"):
        manifest = {
            "format": FORMAT_NAME,
            "version": FORMAT_VERSION,  # single source of truth, shared with validate
            "generator": f"musixvid-analysis {__version__}",
            "source": {
                "file": source.name,
                "sha256": source_sha,
                "duration_s": round(duration_s, 4),
                "sample_rate": sample_rate,
                "channels": int(channels),
            },
            "audio": {
                "file": "audio.flac",
                "sample_rate": sample_rate,
                "channels": int(channels),
                "duration_s": round(duration_s, 4),
            },
            "signal_rate_hz": SIGNAL_RATE_HZ,
            "frames": frames,
            # null when the tempo is unknown (fewer than two beats).
            "tempo_bpm": None if rhythm.tempo_bpm is None else round(rhythm.tempo_bpm, 3),
            "tempo_constant": rhythm.tempo_constant,
            "beats_s": clean_times(rhythm.beats_s, duration_s),
            "downbeats_s": clean_times(rhythm.downbeats_s, duration_s),
            # The engine counts bars with this; an explicit choice wins over the estimate.
            "beats_per_bar": int(beats_per_bar or count_beats_per_bar(rhythm.beats_s, rhythm.downbeats_s)),
            "sections": [
                {"start_s": round(s.start_s, 3), "end_s": round(s.end_s, 3), "label": s.label} for s in sections
            ],
            "voices": voice_entries,
            "events": events,
        }
        if midi_path is not None:
            manifest["midi"] = {"file": midi_path.name, "sha256": sha256_file(midi_path),
                                "offset_s": midi_offset_s}
        # Keep the last section ending exactly at the stored duration.
        manifest["sections"][-1]["end_s"] = manifest["source"]["duration_s"]
        write_bundle(new_bundle, manifest, signals)

    return manifest



def print_midi_summary(midi, duration_s: float) -> None:
    """A few lines that make it easy to check the MIDI lines up with the audio."""
    tempos = ", ".join(f"{bpm:.3f} BPM @ {t:.2f}s" for t, bpm in midi.tempo_changes)
    signatures = ", ".join(f"{num}/{den} @ {t:.2f}s" for t, num, den in midi.time_signatures)
    first = midi.notes[0].start_s if midi.notes else None
    print(f"  tempo: {tempos}; time signature: {signatures}", flush=True)
    print(f"  length {midi.length_s:.3f}s (audio {duration_s:.3f}s), first note at {first}", flush=True)
    for channel in sorted({n.channel for n in midi.notes}):
        count = sum(1 for n in midi.notes if n.channel == channel)
        print(f"  ch{channel} ({midi.channel_names.get(channel)}): {count} notes", flush=True)
