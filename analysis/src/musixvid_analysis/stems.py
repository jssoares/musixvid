"""Source separation with Demucs (htdemucs): mix -> drums, bass, vocals, other.

Demucs writes its stems as WAV files into a temporary working folder. By
default they are deleted once the analysis is done (stems are big). With
--keep-stems they are copied into the bundle's stems/ folder as 16-bit FLAC,
together with the sha256 of the source; only then can a later run reuse them.
"""

from collections.abc import Callable
from pathlib import Path

import numpy as np
import torch
from demucs.apply import apply_model
from demucs.pretrained import get_model

import soundfile as sf

from .audio_io import load_audio, resample, to_stereo, write_wav

STEM_VOICES = ["drums", "bass", "vocals", "other"]
MODEL_NAME = "htdemucs"
HASH_FILE = ".source_sha256"


def stem_paths(stems_dir: Path, extension: str = "flac") -> dict[str, Path]:
    """Where each stem lives: FLAC inside a bundle, WAV in the temp working folder."""
    return {voice: stems_dir / f"{voice}.{extension}" for voice in STEM_VOICES}


def keep_stems(work_paths: dict[str, Path], stems_dir: Path, source_sha256: str) -> dict[str, Path]:
    """Copy the working WAV stems into the bundle as 16-bit FLAC (lossless, about half the size)."""
    paths = stem_paths(stems_dir)
    for voice, wav_path in work_paths.items():
        audio, sample_rate = load_audio(wav_path)
        paths[voice].parent.mkdir(parents=True, exist_ok=True)
        sf.write(str(paths[voice]), audio.T, sample_rate, format="FLAC", subtype="PCM_16")
    # Hash last: if we crash halfway, the cache is not considered valid.
    (stems_dir / HASH_FILE).write_text(source_sha256 + "\n")
    return paths


def cached_stems_valid(stems_dir: Path, source_sha256: str) -> bool:
    """True if every stem exists and was made from this exact source file."""
    hash_file = stems_dir / HASH_FILE
    if not hash_file.exists():
        return False
    if hash_file.read_text().strip() != source_sha256:
        return False
    return all(p.exists() for p in stem_paths(stems_dir).values())


def separate(audio: np.ndarray, sample_rate: int, work_dir: Path,
             on_progress: Callable[[float], None] | None = None) -> dict[str, Path]:
    """Run Demucs on (channels, samples) audio and write one WAV per stem into work_dir.

    on_progress, if given, is called with 0..1 as Demucs works through the track
    (this is by far the slowest stage, so a progress bar needs to see inside it).

    Stems are written at the source sample rate so they line up sample-for-sample
    with the original file.
    """
    model = get_model(MODEL_NAME)
    model.eval()

    # Demucs expects stereo at its own sample rate (44.1 kHz).
    stereo = to_stereo(audio)
    model_input = resample(stereo, sample_rate, model.samplerate)

    # Same normalisation as the official demucs command line tool.
    wav = torch.from_numpy(model_input)
    reference = wav.mean(0)
    mean, std = reference.mean(), reference.std() + 1e-8
    wav = (wav - mean) / std

    # split=True processes the track in short overlapping chunks, which keeps
    # memory bounded for long tracks.
    length = wav.shape[-1]

    def callback(info: dict) -> None:
        # Demucs reports each chunk it finishes: which model of the bag (it may
        # run several) and where in the track the chunk starts, in samples.
        if on_progress is not None and info.get("state") == "end":
            models = max(1, info.get("models", 1))
            within = min(1.0, info.get("segment_offset", 0) / max(1, length))
            on_progress((info.get("model_idx_in_bag", 0) + within) / models)

    with torch.no_grad():
        sources = apply_model(model, wav[None], split=True, overlap=0.25, progress=True, device="cpu",
                              callback=callback)[0]
    sources = sources * std + mean

    paths = stem_paths(work_dir, "wav")
    for index, name in enumerate(model.sources):
        if name not in paths:
            continue
        stem = resample(sources[index].numpy(), model.samplerate, sample_rate)
        write_wav(paths[name], stem, sample_rate)
    return paths
