"""Re-read a bundle from disk and check it against the v1 spec.

Returns a list of human-readable problems; an empty list means the bundle is valid.
"""

from pathlib import Path

import numpy as np
import soundfile as sf

from .bundle import FORMAT_NAME, FORMAT_VERSION, read_manifest, read_signal

REQUIRED_PER_VOICE = ["rms", "onset", "pan"]
REQUIRED_PER_MIDI_VOICE = ["gate", "velocity"]
REQUIRED_MIX = ["mix.band.low", "mix.band.mid", "mix.band.high", "mix.centroid", "mix.chroma", "mix.novelty"]


def validate_bundle(bundle_dir: Path) -> list[str]:
    problems: list[str] = []
    m = read_manifest(bundle_dir)

    if m.get("format") != FORMAT_NAME:
        problems.append(f"format is {m.get('format')!r}, expected {FORMAT_NAME!r}")
    if m.get("version") != FORMAT_VERSION:
        problems.append(f"version is {m.get('version')!r}, expected {FORMAT_VERSION}")

    # The engine divides by the channel count, so 0 (or a missing value) would break it.
    for block in ("source", "audio"):
        channels = (m.get(block) or {}).get("channels")
        if not isinstance(channels, int) or channels < 1:
            problems.append(f"{block}.channels is {channels!r}, expected a whole number >= 1")

    frames, rate = m["frames"], m["signal_rate_hz"]
    duration = m["source"]["duration_s"]
    if abs(frames / rate - duration) > 1.0 / rate:
        problems.append(f"frames {frames} at {rate} Hz does not match duration {duration}")

    # Signals: right size, inside their declared range, and the required set is present.
    names = set()
    for entry in m["signals"]:
        names.add(entry["name"])
        try:
            data = read_signal(bundle_dir, entry, frames)
        except (ValueError, FileNotFoundError) as err:
            problems.append(str(err))
            continue
        lo, hi = entry["range"]
        if not np.all(np.isfinite(data)):
            problems.append(f"{entry['name']}: non-finite values")
        elif data.min() < lo or data.max() > hi:
            problems.append(f"{entry['name']}: values {data.min():.3f}..{data.max():.3f} outside {lo}..{hi}")
    # Audio voices need rms/onset/pan; MIDI voices need gate/velocity instead.
    required = list(REQUIRED_MIX)
    for voice in m["voices"]:
        kinds = REQUIRED_PER_MIDI_VOICE if voice["source"] == "midi" else REQUIRED_PER_VOICE
        required += [f"{voice['id']}.{kind}" for kind in kinds]
    for name in required:
        if name not in names:
            problems.append(f"missing signal {name}")

    # The playback copy exists and matches what the manifest says.
    audio = m.get("audio")
    if audio is None:
        problems.append("missing audio block")
    elif not (bundle_dir / audio["file"]).exists():
        problems.append(f"missing {audio['file']}")
    else:
        info = sf.info(str(bundle_dir / audio["file"]))
        if info.samplerate != audio["sample_rate"] or info.channels != audio["channels"]:
            problems.append(f"{audio['file']}: {info.samplerate} Hz x{info.channels} does not match manifest")
        if abs(info.duration - audio["duration_s"]) > 1e-3:
            problems.append(f"{audio['file']}: duration {info.duration} does not match manifest")

    # Stems are optional (only kept with --keep-stems), but a listed stem_file must exist.
    for voice in m["voices"]:
        if "stem_file" in voice and not (bundle_dir / voice["stem_file"]).exists():
            problems.append(f"voice {voice['id']}: missing {voice['stem_file']}")
        if voice["source"] == "midi":
            channel = voice.get("channel")
            if not isinstance(channel, int) or not 1 <= channel <= 16 or voice["id"] != f"midi.ch{channel}":
                problems.append(f"voice {voice['id']}: MIDI voices need id midi.ch<N> and channel N in 1..16")
            if "name" not in voice:
                problems.append(f"voice {voice['id']}: missing name (may be null)")
    midi_voices = {v["id"] for v in m["voices"] if v["source"] == "midi"}
    if midi_voices:
        block = m.get("midi")
        if not isinstance(block, dict) or not {"file", "sha256", "offset_s"} <= set(block):
            problems.append("MIDI voices present but the midi block {file, sha256, offset_s} is missing")

    # Beats: finite, strictly increasing, inside the track; downbeats are a subset of beats.
    # (The engine searches these lists by time, which only works if they are sorted.)
    beats = np.array(m["beats_s"], dtype=float)
    downbeats = np.array(m["downbeats_s"], dtype=float)
    if not (np.all(np.isfinite(beats)) and np.all(np.isfinite(downbeats))):
        problems.append("beats_s and downbeats_s must not contain NaN or infinity")
    elif beats.size and (np.any(np.diff(beats) <= 0) or beats[0] < 0 or beats[-1] > duration):
        problems.append("beats_s must be strictly increasing and within the track")
    if downbeats.size and np.any(np.diff(downbeats) <= 0):
        problems.append("downbeats_s must be strictly increasing")
    per_bar = m.get("beats_per_bar")
    if not isinstance(per_bar, int) or isinstance(per_bar, bool) or per_bar < 1:
        problems.append(f"beats_per_bar is {per_bar!r}, expected a whole number >= 1")
    if not set(np.round(downbeats, 6)) <= set(np.round(beats, 6)):
        problems.append("downbeats_s should all be beats")

    # Sections: contiguous, start at 0, end at the duration.
    sections = m["sections"]
    if not sections:
        problems.append("no sections")
    else:
        if sections[0]["start_s"] != 0.0:
            problems.append("first section must start at 0")
        if abs(sections[-1]["end_s"] - duration) > 1e-3:
            problems.append("last section must end at duration_s")
        for a, b in zip(sections[:-1], sections[1:]):
            if a["end_s"] != b["start_s"]:
                problems.append(f"gap/overlap between sections at {a['end_s']}")
        for s in sections:
            if s["end_s"] <= s["start_s"] or not s.get("label"):
                problems.append(f"bad section {s}")

    # Events: [time, strength 0..1, pitch or null], sorted by time.
    # MIDI voices add a 4th element, the note duration (>= 0).
    for voice in midi_voices:
        if voice not in m["events"]:
            problems.append(f"events.{voice}: missing")
    for voice, events in m["events"].items():
        size = 4 if voice in midi_voices else 3
        times = [e[0] for e in events]
        if any(b < a for a, b in zip(times[:-1], times[1:])):
            problems.append(f"events.{voice}: not sorted by time")
        for e in events:
            if len(e) != size or not (0 <= e[0] <= duration) or not (0 <= e[1] <= 1) or not (e[2] is None or e[2] > 0):
                problems.append(f"events.{voice}: bad event {e}")
                break
            if size == 4 and (e[2] is None or not e[3] >= 0):
                problems.append(f"events.{voice}: MIDI event needs a pitch and a duration >= 0: {e}")
                break
    return problems
