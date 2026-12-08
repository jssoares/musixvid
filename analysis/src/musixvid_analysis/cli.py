"""Command line entry point.

    musixvid-analyze <audio-file> [-o OUTDIR] [--name NAME] [--no-stems] [--keep-stems] [--force] [--tmp-dir DIR]
                     [--beat-tracker {beat_this,librosa}] [--tempo {auto,constant,variable}] [--bpm BPM]
                     [--midi FILE] [--midi-offset SECONDS] [--beats-per-bar N] [--grid-offset SECONDS]
    musixvid-analyze validate <bundle-dir>
    musixvid-analyze clicks <bundle-dir> [-o OUT.flac] [--tmp-dir DIR]
    musixvid-analyze prune <bundle-dir>

Temporary files go to --tmp-dir, else $MUSIXVID_TMP, else the user cache folder
(e.g. ~/.cache/musixvid).
"""

import argparse
import sys
from pathlib import Path

from .tmpdir import ENV_VAR, choose_tmp_dir

DEFAULT_OUTPUT_ROOT = Path(__file__).resolve().parents[2] / "output"  # analysis/output/


def main(argv: list[str] | None = None) -> int:
    argv = sys.argv[1:] if argv is None else argv
    # "validate" is a subcommand; anything else is treated as an audio file to analyse.
    if argv and argv[0] == "validate":
        return run_validate(argv[1:])
    if argv and argv[0] == "clicks":
        return run_clicks(argv[1:])
    if argv and argv[0] == "prune":
        return run_prune(argv[1:])
    return run_analyse(argv)


def run_analyse(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(prog="musixvid-analyze", description="Analyse a track into a musixvid bundle.")
    parser.add_argument("audio_file", type=Path)
    parser.add_argument("-o", "--outdir", type=Path, default=DEFAULT_OUTPUT_ROOT,
                        help="folder to put <track>.analysis/ in (default: analysis/output/)")
    parser.add_argument("--name", default=None,
                        help="name of the bundle folder, without .analysis (default: the audio file's name)")
    parser.add_argument("--no-stems", action="store_true", help="skip Demucs; analyse the mix only")
    parser.add_argument("--keep-stems", action="store_true",
                        help="save the separated stems in the bundle (stems/*.flac); by default they are deleted")
    parser.add_argument("--force", action="store_true", help="re-run Demucs even if kept stems match")
    add_tmp_dir_option(parser)
    parser.add_argument("--beat-tracker", choices=["beat_this", "librosa"], default="beat_this",
                        help="beat/downbeat tracker (default beat_this; falls back to librosa if it fails)")
    parser.add_argument("--tempo", choices=["auto", "constant", "variable"], default="auto",
                        help="auto: use a fixed beat grid if the beats are steady; constant: always; variable: never")
    parser.add_argument("--bpm", type=float, default=None, help="tempo hint for the fixed-grid fit, e.g. 120")
    parser.add_argument("--midi", type=Path, default=None,
                        help="MIDI file for the same track: adds note voices and takes beats from its tempo map")
    parser.add_argument("--midi-offset", type=float, default=0.0,
                        help="seconds added to every MIDI time to line it up with the audio (default 0)")
    parser.add_argument("--beats-per-bar", type=int, default=None,
                        help="downbeat every N beats (audio grids: overrides the tracker; MIDI: overrides "
                             "the time signature)")
    parser.add_argument("--grid-offset", type=float, default=0.0,
                        help="shift a fitted constant audio beat grid by this many seconds (fixes bar-1 phase)")
    args = parser.parse_args(argv)
    if args.beats_per_bar is not None and args.beats_per_bar < 1:
        parser.error("--beats-per-bar must be at least 1")

    # Imported here so `validate` and `--help` start fast (torch is slow to import).
    from .pipeline import TIMINGS, analyse, progress_line
    from .validate import validate_bundle

    tmp_dir = use_tmp_dir(args.tmp_dir)
    source = args.audio_file.resolve()
    bundle_dir = args.outdir.resolve() / f"{args.name or source.stem}.analysis"
    manifest = analyse(source, bundle_dir, use_stems=not args.no_stems,
                       keep_stems_in_bundle=args.keep_stems and not args.no_stems, tmp_dir=tmp_dir, force=args.force,
                       beat_tracker=args.beat_tracker, tempo_mode=args.tempo, bpm_hint=args.bpm,
                       midi_path=args.midi.resolve() if args.midi else None, midi_offset_s=args.midi_offset,
                       beats_per_bar=args.beats_per_bar, grid_offset_s=args.grid_offset)

    # Machine-readable lines for the engine's "Open track" (see pipeline.progress_line).
    print(progress_line("done", 100))
    print(f"BUNDLE {bundle_dir}", flush=True)
    print(f"\nWrote {bundle_dir}")
    print(f"tempo {manifest['tempo_bpm']} BPM, {len(manifest['beats_s'])} beats, "
          f"{len(manifest['downbeats_s'])} downbeats, {len(manifest['sections'])} sections")
    print("timings: " + ", ".join(f"{k} {v:.1f}s" for k, v in TIMINGS.items()))
    return report(validate_bundle(bundle_dir))


def run_validate(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(prog="musixvid-analyze validate", description="Check a bundle against the spec.")
    parser.add_argument("bundle_dir", type=Path)
    args = parser.parse_args(argv)
    from .validate import validate_bundle

    return report(validate_bundle(args.bundle_dir))


def run_clicks(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(prog="musixvid-analyze clicks",
                                     description="Mix beat clicks over a bundle's audio to check beats by ear.")
    parser.add_argument("bundle_dir", type=Path)
    parser.add_argument("-o", "--output", type=Path, default=None,
                        help="output file (default: <temp dir>/<name>.clicks.flac)")
    add_tmp_dir_option(parser)
    args = parser.parse_args(argv)
    from .clicks import make_clicks_file

    bundle_dir = args.bundle_dir.resolve()
    # Outside the bundle on purpose: the engine should never pick it up.
    name = bundle_dir.name.removesuffix(".analysis")
    output = args.output or use_tmp_dir(args.tmp_dir) / f"{name}.clicks.flac"
    print(f"Wrote {make_clicks_file(bundle_dir, output)}")
    return 0


def run_prune(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(prog="musixvid-analyze prune",
                                     description="Delete a bundle's kept stems to save disk space.")
    parser.add_argument("bundle_dir", type=Path)
    args = parser.parse_args(argv)
    from .bundle import prune_bundle
    from .validate import validate_bundle

    freed = prune_bundle(args.bundle_dir)
    print(f"Removed stems from {args.bundle_dir} ({freed / 1e6:.1f} MB freed)")
    return report(validate_bundle(args.bundle_dir))


def add_tmp_dir_option(parser: argparse.ArgumentParser) -> None:
    parser.add_argument("--tmp-dir", type=Path, default=None,
                        help=f"folder for temporary files (default: ${ENV_VAR}, else the user cache folder)")


def use_tmp_dir(option: Path | None) -> Path:
    """Choose the temp folder and say which one, so big files never land somewhere unexpected."""
    tmp_dir = choose_tmp_dir(option)
    print(f"temp dir: {tmp_dir}")
    return tmp_dir


def report(problems: list[str]) -> int:
    """Print validation results; return a process exit code."""
    if problems:
        print("INVALID bundle:")
        for problem in problems:
            print(f"  - {problem}")
        return 1
    print("bundle is valid")
    return 0


if __name__ == "__main__":
    sys.exit(main())
