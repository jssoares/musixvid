# musixvid

Music visualisation: an offline **analysis** (Python, `analysis/`) turns a track into an
analysis bundle (beats, sections, loudness, separated instruments…), and a real-time
**engine** (Rust, `engine/`) plays the track and drives a particle scene from it.
Scenes are YAML files in `scenes/` (see `docs/scene-format.md`); the bundle format is in
`docs/analysis-format.md`.

## Quick start: open a track in the engine

```sh
cd engine
cargo run --release                          # opens on the default scene and waits for a track
cargo run --release -- ~/Music/song.wav      # opens this track straight away
cargo run --release -- --scene ../scenes/water
```

Then **drop an audio file on the window**, or press **🎵 Open track…** (bottom left).
WAV, AIFF, FLAC, ALAC, M4A/AAC, MP3, Ogg, Opus and WMA all work. To use the notes and tempo
from your sequencer, drop the song's `.mid` file together with the audio (or choose both in
the file chooser).

The first time, the track is analysed in the background: a card shows the step it is on and
a rough percentage, and **Cancel** stops it. The picture keeps running meanwhile. When it is
done the track loads into the current scene and starts playing; no restart needed. The
result is saved in `analysis/output/<name>.analysis`, and the next time you open the same
audio (even renamed or from another folder) it loads at once.

Notes:

- The analysis runs through `uv` from the `analysis/` folder (or `musixvid-analyze` if it is
  on your PATH). It needs `ffmpeg` installed.
- Separating the instruments is the slow step: a few minutes for a song on a laptop CPU.
- On Wayland desktops the window is a native Wayland window and dropping files works there;
  set `MUSIXVID_X11=1` to open it through X11 (XWayland) instead (on GNOME, files dragged
  from the file manager don't reach XWayland windows, but **Open track…** always works). The file chooser uses `zenity` or `kdialog`.
- Without a window: `cargo run --release --example open_track -- song.wav [song.mid]` gets a
  track ready the same way and prints where its bundle is.

## Other ways to run

```sh
# Analyse by hand (see musixvid-analyze --help for the options)
cd analysis && uv run musixvid-analyze ~/Music/song.wav [--midi song.mid]

# Play an existing bundle
cd engine && cargo run --release -- ../analysis/output/song.analysis [--scene <dir>]

# Pictures or a video, no window (these need a bundle)
cargo run --release -- ../analysis/output/song.analysis --snapshot 30,1:45,end-10 --out shots
cargo run --release -- ../analysis/output/song.analysis --video song.mp4
```

Keys: SPACE play/pause, ←/→ seek 5 s, TAB hide the overlay, ESC quit.

## Checks

```sh
cd engine && cargo test --release && cargo clippy --release --all-targets
cd analysis && uv run pytest
```
