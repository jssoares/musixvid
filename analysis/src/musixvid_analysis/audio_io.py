"""Audio file helpers: decoding, resampling, mono/stereo views and hashing.

Source files are decoded with ffmpeg so every format producers use works
(WAV/BWF/RF64, AIFF, FLAC, ALAC, AAC/M4A, MP3, Ogg Vorbis, Opus, WMA).
Our own files (audio.flac, stems) are read and written with soundfile.
"""

import hashlib
import json
import shutil
import subprocess
from math import gcd
from pathlib import Path

import numpy as np
import soundfile as sf
from scipy.signal import resample_poly


def sha256_file(path: Path) -> str:
    """Hash the source file so we can tell when a cached bundle is stale."""
    digest = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def _require(tool: str) -> str:
    """Path to an ffmpeg tool, or a clear error telling the user to install it."""
    found = shutil.which(tool)
    if found is None:
        raise RuntimeError(f"{tool} not found: install ffmpeg (e.g. `sudo apt install ffmpeg`) to decode source audio")
    return found


def probe_audio(path: Path) -> tuple[int, int]:
    """(sample_rate, channels) of the first audio stream, via ffprobe."""
    result = subprocess.run(
        [_require("ffprobe"), "-v", "error", "-select_streams", "a:0",
         "-show_entries", "stream=sample_rate,channels", "-of", "json", str(path)],
        capture_output=True, text=True,
    )
    streams = json.loads(result.stdout or "{}").get("streams") if result.returncode == 0 else None
    if not streams:
        raise RuntimeError(f"ffprobe found no audio stream in {path}: {result.stderr.strip()}")
    return int(streams[0]["sample_rate"]), int(streams[0]["channels"])


def decode_audio(path: Path) -> tuple[np.ndarray, int]:
    """Decode any source file with ffmpeg to float32 (channels, samples) at its own rate.

    ffmpeg writes raw little-endian float32 to a pipe; we keep the source sample
    rate and channel count so nothing is changed before analysis.
    """
    sample_rate, channels = probe_audio(path)
    result = subprocess.run(
        [_require("ffmpeg"), "-v", "error", "-nostdin", "-i", str(path), "-map", "0:a:0",
         "-f", "f32le", "-acodec", "pcm_f32le", "-ar", str(sample_rate), "-ac", str(channels), "-"],
        capture_output=True,
    )
    if result.returncode != 0:
        raise RuntimeError(f"ffmpeg could not decode {path}: {result.stderr.decode(errors='replace').strip()}")
    samples = np.frombuffer(result.stdout, dtype="<f4").reshape(-1, channels)
    return np.ascontiguousarray(samples.T), sample_rate


def write_flac(path: Path, audio: np.ndarray, sample_rate: int) -> None:
    """Write (channels, samples) audio as 24-bit FLAC: lossless playback copy for the engine."""
    path.parent.mkdir(parents=True, exist_ok=True)
    sf.write(str(path), np.clip(audio, -1.0, 1.0).T, sample_rate, format="FLAC", subtype="PCM_24")


def load_audio(path: Path) -> tuple[np.ndarray, int]:
    """Load one of our own WAV/FLAC files as float32 with shape (channels, samples).

    Channels-first matches what Demucs and librosa expect.
    """
    data, sample_rate = sf.read(str(path), dtype="float32", always_2d=True)
    return np.ascontiguousarray(data.T), int(sample_rate)


def resample(audio: np.ndarray, sr_from: int, sr_to: int) -> np.ndarray:
    """Resample along the last axis using a polyphase filter (exact ratio, good quality)."""
    if sr_from == sr_to:
        return audio
    divisor = gcd(sr_from, sr_to)
    up, down = sr_to // divisor, sr_from // divisor
    return resample_poly(audio, up, down, axis=-1).astype(np.float32)


def to_stereo(audio: np.ndarray) -> np.ndarray:
    """Return a (2, samples) array: mono is duplicated, extra channels are dropped."""
    if audio.shape[0] == 1:
        return np.concatenate([audio, audio], axis=0)
    return audio[:2]


def to_mono(audio: np.ndarray) -> np.ndarray:
    """Average all channels into one."""
    return audio.mean(axis=0)


def write_wav(path: Path, audio: np.ndarray, sample_rate: int) -> None:
    """Write (channels, samples) audio as 16-bit WAV.

    We clip first: 16-bit files cannot hold values outside [-1, 1] and the
    separated stems can overshoot slightly.
    """
    path.parent.mkdir(parents=True, exist_ok=True)
    clipped = np.clip(audio, -1.0, 1.0).T
    sf.write(str(path), clipped, sample_rate, subtype="PCM_16")
