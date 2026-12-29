"""Stems are opt-in: deleted by default, kept as FLAC with --keep-stems, removable with prune.

Demucs is slow, so a fake separate() writes scaled copies of the mix instead.
"""

import json

import numpy as np
import pytest
import soundfile as sf

from musixvid_analysis import pipeline
from musixvid_analysis.audio_io import write_wav
from musixvid_analysis.bundle import prune_bundle, read_manifest
from musixvid_analysis.cli import main
from musixvid_analysis.stems import STEM_VOICES, stem_paths
from musixvid_analysis.tmpdir import ENV_VAR, choose_tmp_dir
from musixvid_analysis.validate import validate_bundle

from test_analysis import SR, click_track


@pytest.fixture
def fake_demucs(monkeypatch):
    """Replace Demucs; record which work folders it wrote into."""
    calls = []

    def fake_separate(audio, sample_rate, work_dir, on_progress=None):
        calls.append(work_dir)
        if on_progress is not None:
            on_progress(0.5)
        paths = stem_paths(work_dir, "wav")
        for i, path in enumerate(paths.values()):
            write_wav(path, audio * (0.2 + 0.1 * i), sample_rate)
        return paths

    monkeypatch.setattr(pipeline, "separate", fake_separate)
    return calls


@pytest.fixture
def track(tmp_path):
    wav = tmp_path / "track.wav"
    sf.write(wav, np.stack([click_track(120, 8)] * 2, axis=1), SR)
    return wav


def run(track, bundle, tmp_dir, keep):
    return pipeline.analyse(track, bundle, use_stems=True, keep_stems_in_bundle=keep, tmp_dir=tmp_dir,
                            beat_tracker="librosa")


def test_stems_deleted_by_default(tmp_path, track, fake_demucs):
    bundle, scratch = tmp_path / "track.analysis", tmp_path / "scratch"
    scratch.mkdir()
    manifest = run(track, bundle, scratch, keep=False)
    assert not (bundle / "stems").exists()
    stem_voices = [v for v in manifest["voices"] if v["source"] == "stem"]
    assert [v["id"] for v in stem_voices] == STEM_VOICES
    assert all("stem_file" not in v for v in stem_voices)
    assert fake_demucs[0].parent == scratch  # Demucs worked inside the temp dir...
    assert list(scratch.iterdir()) == []  # ...which was cleaned up afterwards
    assert validate_bundle(bundle) == []


def test_keep_stems_writes_flac_and_reuses_cache(tmp_path, track, fake_demucs):
    bundle = tmp_path / "track.analysis"
    manifest = run(track, bundle, tmp_path, keep=True)
    for voice in manifest["voices"][1:]:
        assert voice["stem_file"] == f"stems/{voice['id']}.flac"
        info = sf.info(bundle / voice["stem_file"])
        assert info.format == "FLAC" and info.subtype == "PCM_16"
    assert validate_bundle(bundle) == []
    run(track, bundle, tmp_path, keep=True)
    assert len(fake_demucs) == 1  # second run used the kept stems
    run(track, bundle, tmp_path, keep=False)
    assert not (bundle / "stems").exists()  # stale stems removed when not kept


def test_prune(tmp_path, track, fake_demucs):
    bundle = tmp_path / "track.analysis"
    run(track, bundle, tmp_path, keep=True)
    assert prune_bundle(bundle) > 0
    assert not (bundle / "stems").exists()
    assert all("stem_file" not in v for v in read_manifest(bundle)["voices"])
    assert validate_bundle(bundle) == []
    assert main(["prune", str(bundle)]) == 0  # pruning twice is harmless


def test_missing_listed_stem_is_invalid(tmp_path, track, fake_demucs):
    bundle = tmp_path / "track.analysis"
    run(track, bundle, tmp_path, keep=True)
    (bundle / "stems" / "bass.flac").unlink()
    assert any("bass" in p for p in validate_bundle(bundle))


def test_tmp_dir_choice(tmp_path, monkeypatch):
    monkeypatch.setenv(ENV_VAR, str(tmp_path / "env"))
    assert choose_tmp_dir(tmp_path / "opt") == tmp_path / "opt"
    assert choose_tmp_dir() == tmp_path / "env"
    monkeypatch.delenv(ENV_VAR)
    monkeypatch.setenv("XDG_CACHE_HOME", str(tmp_path / "cache"))
    assert choose_tmp_dir() == tmp_path / "cache" / "musixvid"


def snapshot(folder):
    """Every file under folder with its bytes, to check nothing changed."""
    return {p.relative_to(folder): p.read_bytes() for p in sorted(folder.rglob("*")) if p.is_file()}


def test_crash_leaves_old_bundle_untouched(tmp_path, track, fake_demucs, monkeypatch):
    bundle, scratch = tmp_path / "track.analysis", tmp_path / "scratch"
    scratch.mkdir()
    run(track, bundle, scratch, keep=True)
    before = snapshot(bundle)

    def boom(*args, **kwargs):
        raise RuntimeError("simulated crash")

    monkeypatch.setattr(pipeline, "analyse_structure", boom)  # fails after audio + stems are done
    with pytest.raises(RuntimeError, match="simulated crash"):
        run(track, bundle, scratch, keep=False)
    assert snapshot(bundle) == before  # old audio, stems and manifest all still there
    assert list(scratch.iterdir()) == []  # the work dir was cleaned up
    assert sorted(p.name for p in tmp_path.iterdir()) == ["scratch", "track.analysis", "track.wav"]
    assert validate_bundle(bundle) == []


def test_version_comes_from_format_version(tmp_path, track, fake_demucs, monkeypatch):
    monkeypatch.setattr(pipeline, "FORMAT_VERSION", 7)
    # The new bundle is checked before it is swapped in, so the check must
    # expect the same version.
    from musixvid_analysis import validate
    monkeypatch.setattr(validate, "FORMAT_VERSION", 7)
    manifest = run(track, tmp_path / "track.analysis", tmp_path, keep=False)
    assert manifest["version"] == 7
    assert read_manifest(tmp_path / "track.analysis")["version"] == 7


def test_a_bundle_that_fails_the_check_keeps_the_old_one(tmp_path, track, fake_demucs, monkeypatch):
    bundle = tmp_path / "track.analysis"
    run(track, bundle, tmp_path, keep=False)
    # Make the check fail for the next analysis: it must not replace the old bundle.
    from musixvid_analysis import validate
    monkeypatch.setattr(validate, "FORMAT_VERSION", 7)
    with pytest.raises(RuntimeError, match="failed its check"):
        run(track, bundle, tmp_path, keep=False)
    assert read_manifest(bundle)["version"] == 1


def edit_manifest(bundle, change):
    path = bundle / "manifest.json"
    manifest = json.loads(path.read_text())
    change(manifest)
    path.write_text(json.dumps(manifest))


def test_validate_rejects_bad_beats_and_channels(tmp_path, track, fake_demucs):
    bundle = tmp_path / "track.analysis"
    manifest = run(track, bundle, tmp_path, keep=False)
    assert isinstance(manifest["beats_per_bar"], int) and manifest["beats_per_bar"] >= 1
    assert manifest["beats_s"] == sorted(manifest["beats_s"])
    assert validate_bundle(bundle) == []

    edit_manifest(bundle, lambda m: m["beats_s"].reverse())
    assert any("beats_s" in p for p in validate_bundle(bundle))
    edit_manifest(bundle, lambda m: m["beats_s"].reverse())  # back to normal

    edit_manifest(bundle, lambda m: m["audio"].update(channels=0))
    assert any("audio.channels" in p for p in validate_bundle(bundle))

    edit_manifest(bundle, lambda m: m.pop("beats_per_bar"))
    assert any("beats_per_bar" in p for p in validate_bundle(bundle))


def test_progress_lines(tmp_path, track, fake_demucs, capsys):
    """The engine draws its progress bar from these stdout lines."""
    from musixvid_analysis.pipeline import progress_line, progress_plan

    plan = progress_plan(["decode", "stems", "load stems", "features", "rhythm", "structure", "events", "write"])
    assert plan["decode"] == 0
    assert list(plan.values()) == sorted(plan.values())  # always moving forward
    assert plan["write"] < 100
    assert progress_line("load stems", 64) == "PROGRESS load_stems 64"
    assert progress_line("done", 140) == "PROGRESS done 100"

    run(track, tmp_path / "t.analysis", tmp_path, keep=False)
    lines = [line.split() for line in capsys.readouterr().out.splitlines() if line.startswith("PROGRESS ")]
    stages = [stage for _, stage, _ in lines]
    percents = [int(p) for _, _, p in lines]
    assert stages[0] == "decode" and "stems" in stages and stages[-1] == "write"
    assert percents == sorted(percents)
    # The fake Demucs reported half way: a line inside the stems stage.
    assert stages.count("stems") == 2
