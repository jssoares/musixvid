# musixvid analysis bundle — format v1

The analysis bundle is the contract between the offline analysis tool (`analysis/`, Python)
and the engine (`engine/`, Rust). Either side may be rewritten; this format is what stays.
Any breaking change bumps `version`.

## Layout

```
<track-stem>.analysis/
  manifest.json
  audio.flac                the decoded source, the audio the engine plays
  signals/<name>.f32        one file per signal
  stems/<voice>.flac        separated stems — only when analysed with --keep-stems; a voice lists
                            `stem_file` only if its stem was kept
```

## Source formats and playback audio

The analysis tool accepts any format producers commonly use, decoding through ffmpeg:
WAV/BWF/RF64, AIFF/AIFC, FLAC, ALAC, AAC/M4A, MP3, Ogg Vorbis, Opus, WMA.

It writes the decoded samples to `audio.flac` (24-bit, source sample rate and channel count)
and analyses **those same samples**. The engine plays `audio.flac`, not the original file, so:

- the engine only needs FLAC (and WAV) decoding, whatever the source format was;
- analysis and playback are sample-aligned. Lossy decoders disagree about encoder delay and
  padding (MP3, AAC), which would otherwise shift every beat by tens of milliseconds.

## Finding a bundle again: the source hash

`source.sha256` is the sha256 of the original audio file (and `midi.sha256` of the MIDI file,
when one was used). The engine's **Open track** hashes a dropped file and looks through
`analysis/output/*.analysis/manifest.json` for a bundle with the same hash (and the same MIDI
hash, or no MIDI if none was dropped). A match is loaded as is, so a track is only analysed
once, whatever its file is called. Bundles without a hash still load; they are just never
matched. The field has been written since the first version, so no change to the format was
needed.

A bundle folder is named after the audio file (`<track-stem>.analysis`). `--name NAME` picks
another name; the engine uses `<stem>-<first 8 hex digits of the hash>` when the plain name is
already taken by a different song (every project has a `Master.wav`).

## Progress lines (for programs running the analysis)

While it runs, `musixvid-analyze` prints machine-readable lines on stdout, mixed with its
normal output:

```
PROGRESS <stage> <percent>      e.g. PROGRESS stems 38
BUNDLE <folder>                 once, at the end: where the bundle was written
```

`<stage>` is one word: `decode`, `stems`, `load_stems`, `features`, `midi`, `rhythm`,
`structure`, `events`, `write`, then `done` at 100. `<percent>` (0–100) is a rough share of the
whole run (stage shares come from typical timings; Demucs, the slow part, reports per chunk).
It only ever goes up. Ignore lines that don't start with `PROGRESS ` or `BUNDLE `.
Ctrl+C (SIGINT) stops the analysis cleanly: temporary files are removed and any old bundle of
the same name is left untouched.

## Time base

- All event times are seconds from the start of the source audio, as JSON numbers.
- Dense signals are sampled at `signal_rate_hz` (v1: 100 Hz). Frame `i` covers time `i / signal_rate_hz`.
- Every signal file holds exactly `frames * channels` values.

## Signal files

- Raw little-endian IEEE-754 `f32`, no header.
- Multi-channel signals (e.g. 12-bin chroma) are interleaved per frame: `[f0c0, f0c1, ..., f0c11, f1c0, ...]`.
- Values are normalised **per track** to the declared `range` (so quiet and loud tracks both use the full range).

## manifest.json

```jsonc
{
  "format": "musixvid-analysis",
  "version": 1,
  "generator": "musixvid-analysis 0.1.0",
  "source": {
    "file": "KO2REC12.WAV",          // file name only, not a full path
    "sha256": "…",                   // of the source file, to detect stale bundles
    "duration_s": 755.22,
    "sample_rate": 48000,
    "channels": 2
  },
  "audio": {
    "file": "audio.flac",            // relative to the bundle; what the engine plays
    "sample_rate": 48000,
    "channels": 2,
    "duration_s": 755.22
  },
  "signal_rate_hz": 100,
  "frames": 75522,

  "tempo_bpm": 122.0,                // global estimate
  "tempo_constant": true,            // optional; true = beats_s is a fitted fixed grid (no tempo changes)
  "beats_s": [0.48, 0.97, …],
  "downbeats_s": [0.48, 2.45, …],    // may be estimated (assumes 4/4 in v1)
  "sections": [
    { "start_s": 0.0, "end_s": 64.2, "label": "A" }   // labels: repeated material shares a label
  ],

  "voices": [
    { "id": "mix",    "source": "mix" },
    { "id": "drums",  "source": "stem", "stem_file": "stems/drums.flac" },
    { "id": "bass",   "source": "stem", "stem_file": "stems/bass.flac" },
    { "id": "vocals", "source": "stem", "stem_file": "stems/vocals.flac" },
    { "id": "other",  "source": "stem", "stem_file": "stems/other.flac" }
  ],

  "signals": [
    { "name": "drums.rms", "file": "signals/drums.rms.f32", "channels": 1, "range": [0, 1],
      "description": "loudness envelope" }
  ],

  // Note-like events per voice: [time_s, strength 0..1, pitch_hz or null, duration_s?]
  // The 4th element is optional: present for MIDI notes (note length), absent for audio onsets.
  "events": {
    "drums":     [[0.481, 0.92, null], …],
    "bass":      [[0.502, 0.71, 55.0], …],
    "midi.ch2":  [[0.500, 0.80, 261.63, 0.25], …]
  }
}
```

## MIDI (optional)

When a MIDI file is supplied with the audio, the analysis adds:

- **One voice per used MIDI channel**: `{ "id": "midi.ch<N>", "source": "midi", "channel": N, "name": "<track name or null>" }`.
  Events carry velocity/127 as strength, the note's pitch in Hz, and its duration.
- **Per MIDI voice signals**: `midi.ch<N>.gate` (0..1, held-note count, normalised per track; drops to 0 when nothing is held)
  and `midi.ch<N>.velocity` (0..1, velocity of the most recent note, held while notes are held).
- **Rhythm from the MIDI tempo map** when present: `beats_s`, `downbeats_s` (from the time signature) and `tempo_bpm`
  come from the MIDI file instead of audio tracking; `tempo_constant` is true when the file has a single tempo.
- `"midi": { "file": "Odin.mid", "sha256": "…", "offset_s": 0.0 }` in the manifest. `offset_s` is added to every MIDI time
  to align it with the audio (0 when the MIDI was exported from the same session as the audio).

MIDI times are computed with the file's full tempo map (all tempo changes, merged across tracks).

## Signals in v1

For each voice `<v>` in `mix, drums, bass, vocals, other`:

| name | channels | range | meaning |
|---|---|---|---|
| `<v>.rms` | 1 | 0..1 | loudness envelope |
| `<v>.onset` | 1 | 0..1 | onset strength (spectral flux) |
| `<v>.pan` | 1 | -1..1 | stereo position, -1 left, +1 right |

Mix only:

| name | channels | range | meaning |
|---|---|---|---|
| `mix.band.low` / `mix.band.mid` / `mix.band.high` | 1 | 0..1 | band energy (<250 Hz, 250–4000 Hz, >4000 Hz) |
| `mix.centroid` | 1 | 0..1 | spectral centroid (brightness) |
| `mix.chroma` | 12 | 0..1 | pitch-class energy, C..B |
| `mix.novelty` | 1 | 0..1 | structural novelty (peaks at section changes) |

Consumers must look signals up by `name` from the manifest, never by assuming files exist.
Unknown fields and signals must be ignored, so v1 readers keep working when producers add more.
