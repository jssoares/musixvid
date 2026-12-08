"""Reading a MIDI file: notes per channel, the tempo map, and the beat grid.

Why one merged pass: a MIDI file can keep its tempo changes in one track and
its notes in others. Each tick only becomes a time in seconds once you know
every tempo change before it, from whatever track. So all tracks are merged
into one time-ordered stream first (mido.merge_tracks) and walked once,
keeping the current tempo as we go. Computing times track by track with
"the last tempo this track saw" gives wrong times after a tempo change.
"""

from dataclasses import dataclass, field
from pathlib import Path

import mido
import numpy as np

DEFAULT_TEMPO = 500_000  # microseconds per quarter note = 120 BPM, MIDI's default


@dataclass
class Note:
    channel: int  # 1..16, as musicians count them
    pitch: int  # MIDI note number, 69 = A4 = 440 Hz
    velocity: int  # 1..127
    start_s: float
    end_s: float


@dataclass
class MidiData:
    notes: list[Note]
    channel_names: dict[int, str | None]  # channel -> name of the track its notes came from
    tempo_changes: list[tuple[float, float]]  # (time_s, bpm), first one at time 0
    time_signatures: list[tuple[float, int, int]]  # (time_s, numerator, denominator)
    beats_s: np.ndarray
    downbeats_s: np.ndarray
    length_s: float
    tempo_constant: bool = field(default=True)


def pitch_to_hz(pitch: int) -> float:
    return 440.0 * 2.0 ** ((pitch - 69) / 12.0)


def load_midi(path: Path, offset_s: float = 0.0, beats_per_bar: int | None = None) -> MidiData:
    """Read every note, the tempo map and the beat grid. offset_s is added to every time.

    beats_per_bar: if given, a downbeat every N beats instead of following the time signature.
    """
    midi = mido.MidiFile(str(path))
    ticks_per_beat = midi.ticks_per_beat

    notes: list[Note] = []
    open_notes: dict[tuple[int, int], list[tuple[float, int]]] = {}  # (channel, pitch) -> [(start, velocity)]
    tempo_changes: list[tuple[int, float, int]] = [(0, 0.0, DEFAULT_TEMPO)]  # (tick, time_s, tempo)
    signatures: list[tuple[int, int, int]] = []  # (tick, numerator, denominator)

    tick, seconds, tempo = 0, 0.0, DEFAULT_TEMPO
    for message in mido.merge_tracks(midi.tracks):
        # message.time is the delta in ticks since the previous message (of any track).
        tick += message.time
        seconds += mido.tick2second(message.time, ticks_per_beat, tempo)
        if message.type == "set_tempo":
            tempo = message.tempo
            if tempo_changes[-1][0] == tick:
                tempo_changes[-1] = (tick, seconds, tempo)  # several at the same tick: the last wins
            else:
                tempo_changes.append((tick, seconds, tempo))
        elif message.type == "time_signature":
            if signatures and signatures[-1][0] == tick:
                signatures.pop()
            signatures.append((tick, message.numerator, message.denominator))
        elif message.type == "note_on" and message.velocity > 0:
            open_notes.setdefault((message.channel, message.note), []).append((seconds, message.velocity))
        elif message.type == "note_off" or (message.type == "note_on" and message.velocity == 0):
            # note_on with velocity 0 means note_off. If the same pitch is held
            # twice (overlapping notes), the oldest one ends first.
            held = open_notes.get((message.channel, message.note))
            if held:
                start, velocity = held.pop(0)
                notes.append(Note(message.channel + 1, message.note, velocity, start, seconds))
    end_tick, length_s = tick, seconds

    # Notes never released are closed at the end of the file.
    for (channel, pitch), held in open_notes.items():
        for start, velocity in held:
            notes.append(Note(channel + 1, pitch, velocity, start, length_s))
    notes.sort(key=lambda n: (n.start_s, n.channel, n.pitch))
    for note in notes:
        note.start_s += offset_s
        note.end_s += offset_s

    if not signatures or signatures[0][0] != 0:
        signatures.insert(0, (0, 4, 4))  # MIDI's default is 4/4
    beat_ticks, downbeat_ticks = beat_grid_ticks(signatures, end_tick, ticks_per_beat, beats_per_bar)

    def to_seconds(ticks: np.ndarray) -> np.ndarray:
        return ticks_to_seconds(ticks, tempo_changes, ticks_per_beat) + offset_s

    return MidiData(
        notes=notes,
        channel_names=channel_track_names(midi),
        tempo_changes=[(t + offset_s, mido.tempo2bpm(tempo)) for _, t, tempo in tempo_changes],
        time_signatures=[(float(to_seconds(np.array([t]))[0]), num, den) for t, num, den in signatures],
        beats_s=to_seconds(beat_ticks),
        downbeats_s=to_seconds(downbeat_ticks),
        length_s=length_s + offset_s,
        tempo_constant=len({tempo for _, _, tempo in tempo_changes}) == 1,
    )


def beat_grid_ticks(
    signatures: list[tuple[int, int, int]], end_tick: int, ticks_per_beat: int, beats_per_bar: int | None
) -> tuple[np.ndarray, np.ndarray]:
    """Tick of every beat and every downbeat, following the time signatures.

    A beat is one denominator note (a quarter in 3/4, an eighth in 6/8); a bar
    is `numerator` beats and restarts at each time signature change.
    """
    beats, downbeats = [], []
    for i, (start, numerator, denominator) in enumerate(signatures):
        stop = signatures[i + 1][0] if i + 1 < len(signatures) else end_tick + 1
        beat_len = ticks_per_beat * 4 / denominator
        per_bar = beats_per_bar or numerator
        number = 0
        while start + number * beat_len < stop:
            beats.append(start + number * beat_len)
            if number % per_bar == 0:
                downbeats.append(start + number * beat_len)
            number += 1
    return np.array(beats), np.array(downbeats)


def ticks_to_seconds(ticks: np.ndarray, tempo_changes: list[tuple[int, float, int]], ticks_per_beat: int) -> np.ndarray:
    """Convert tick positions to seconds with the tempo map: find the last tempo change before each tick."""
    change_ticks = np.array([t for t, _, _ in tempo_changes])
    which = np.searchsorted(change_ticks, ticks, side="right") - 1
    base_s = np.array([s for _, s, _ in tempo_changes])[which]
    tempo = np.array([tempo for _, _, tempo in tempo_changes], dtype=np.float64)[which]
    return base_s + (ticks - change_ticks[which]) * tempo / 1e6 / ticks_per_beat


def channel_track_names(midi: mido.MidiFile) -> dict[int, str | None]:
    """Name each channel after the first track that plays notes on it (None if that track has no name)."""
    names: dict[int, str | None] = {}
    for track in midi.tracks:
        for message in track:
            if message.type == "note_on" and message.channel + 1 not in names:
                names[message.channel + 1] = track.name.strip() or None
    return names


def midi_rhythm_tempo(midi: MidiData) -> float:
    """One global tempo: the single tempo, or the one that lasts longest."""
    if midi.tempo_constant:
        return midi.tempo_changes[0][1]
    times = [t for t, _ in midi.tempo_changes] + [midi.length_s]
    lasting = np.diff(times)
    return midi.tempo_changes[int(np.argmax(lasting))][1]


def midi_events(notes: list[Note], duration_s: float) -> list[list]:
    """[time_s, velocity/127, pitch_hz, duration_s] rows, clipped to the audio."""
    events = []
    for note in notes:
        if note.start_s < 0 or note.start_s > duration_s:
            continue
        end = min(note.end_s, duration_s)
        events.append([round(note.start_s, 4), round(note.velocity / 127, 4),
                       round(pitch_to_hz(note.pitch), 3), round(max(end - note.start_s, 0.0), 4)])
    return events


def midi_signals(notes: list[Note], frames: int, rate: float) -> tuple[np.ndarray, np.ndarray]:
    """Per-frame gate (held-note count / max count) and velocity (most recent note, 0 when nothing is held).

    A note shorter than one frame still lights up the frame it starts in, so no note is invisible.
    """
    count = np.zeros(frames, dtype=np.float64)
    latest = np.full(frames, -1, dtype=np.int64)  # index of the most recent note starting in each frame
    for i, note in enumerate(sorted(notes, key=lambda n: n.start_s)):
        first = int(np.floor(note.start_s * rate))
        last = max(int(np.ceil(note.end_s * rate)), first + 1)
        first, last = max(first, 0), min(last, frames)
        if first >= last:
            continue
        count[first:last] += 1
        latest[first] = i
    # Carry the most recent note forward until another one starts.
    latest = np.maximum.accumulate(latest)
    velocities = np.array([n.velocity / 127 for n in sorted(notes, key=lambda n: n.start_s)] + [0.0])
    velocity = np.where((count > 0) & (latest >= 0), velocities[latest], 0.0)
    gate = count / count.max() if count.max() > 0 else count
    return gate.astype(np.float32), velocity.astype(np.float32)
