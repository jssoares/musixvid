"""Writing and reading the analysis bundle (see docs/analysis-format.md, v1).

Signal files are raw little-endian float32 with no header; multi-channel
signals are interleaved per frame. The manifest describes everything else.
"""

import json
import shutil
from dataclasses import dataclass
from pathlib import Path

import numpy as np

FORMAT_NAME = "musixvid-analysis"
FORMAT_VERSION = 1
LITTLE_ENDIAN_F32 = np.dtype("<f4")


@dataclass
class Signal:
    """One dense signal. data has shape (frames,) or (frames, channels)."""
    name: str
    data: np.ndarray
    value_range: tuple[float, float]
    description: str

    @property
    def channels(self) -> int:
        return 1 if self.data.ndim == 1 else self.data.shape[1]


def signal_path(name: str) -> str:
    """Relative path of a signal file inside the bundle."""
    return f"signals/{name}.f32"


def write_signal(path: Path, data: np.ndarray, frames: int, channels: int) -> None:
    """Write one signal file and check it holds exactly frames * channels values.

    Row-major flattening of a (frames, channels) array is exactly the
    interleaved layout the spec asks for.
    """
    flat = np.ascontiguousarray(data, dtype=LITTLE_ENDIAN_F32).reshape(-1)
    assert flat.size == frames * channels, f"{path.name}: {flat.size} values, expected {frames * channels}"
    assert np.all(np.isfinite(flat)), f"{path.name}: contains NaN or infinity"
    path.parent.mkdir(parents=True, exist_ok=True)
    flat.tofile(path)


def write_bundle(bundle_dir: Path, manifest: dict, signals: list[Signal]) -> Path:
    """Write every signal plus manifest.json. The manifest's "signals" list is filled in here."""
    frames = manifest["frames"]
    entries = []
    for signal in signals:
        lo, hi = signal.value_range
        assert signal.data.min() >= lo and signal.data.max() <= hi, f"{signal.name}: values outside {signal.value_range}"
        write_signal(bundle_dir / signal_path(signal.name), signal.data, frames, signal.channels)
        entries.append({
            "name": signal.name,
            "file": signal_path(signal.name),
            "channels": signal.channels,
            "range": [lo, hi],
            "description": signal.description,
        })
    manifest = {**manifest, "signals": entries}
    manifest_path = bundle_dir / "manifest.json"
    # allow_nan=False: JSON has no NaN; a missing pitch must be None (null).
    manifest_path.write_text(json.dumps(manifest, indent=1, allow_nan=False))
    return manifest_path


def read_manifest(bundle_dir: Path) -> dict:
    return json.loads((bundle_dir / "manifest.json").read_text())


def read_signal(bundle_dir: Path, entry: dict, frames: int) -> np.ndarray:
    """Load a signal as (frames,) or (frames, channels) float32."""
    data = np.fromfile(bundle_dir / entry["file"], dtype=LITTLE_ENDIAN_F32)
    channels = entry["channels"]
    if data.size != frames * channels:
        raise ValueError(f"{entry['file']}: {data.size} values, expected {frames * channels}")
    return data if channels == 1 else data.reshape(frames, channels)


def prune_bundle(bundle_dir: Path) -> int:
    """Delete a bundle's stems/ folder and drop stem_file from its manifest.

    Stems are only needed to re-run the analysis quickly; the engine works
    without them. Returns how many bytes were freed.
    """
    stems_dir = bundle_dir / "stems"  # also holds the .source_sha256 cache marker
    freed = 0
    if stems_dir.exists():
        freed = sum(f.stat().st_size for f in stems_dir.rglob("*") if f.is_file())
        shutil.rmtree(stems_dir)
    manifest_path = bundle_dir / "manifest.json"
    manifest = read_manifest(bundle_dir)
    for voice in manifest["voices"]:
        voice.pop("stem_file", None)
    manifest_path.write_text(json.dumps(manifest, indent=1, allow_nan=False))
    return freed
