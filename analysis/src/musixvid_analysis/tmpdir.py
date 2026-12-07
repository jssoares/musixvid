"""Where musixvid keeps its temporary and cache files.

Demucs stems and other intermediate files can be large, so the location is
configurable instead of always using the home disk:

    1. the --tmp-dir command line option, else
    2. the MUSIXVID_TMP environment variable, else
    3. the platform's cache folder (e.g. ~/.cache/musixvid on Linux).
"""

import os
import sys
import tempfile
from pathlib import Path

ENV_VAR = "MUSIXVID_TMP"


def default_cache_dir() -> Path:
    """The usual per-user cache folder for this operating system."""
    home = Path.home()
    if sys.platform == "win32":
        base = Path(os.environ.get("LOCALAPPDATA", home / "AppData" / "Local"))
    elif sys.platform == "darwin":
        base = home / "Library" / "Caches"
    else:
        base = Path(os.environ.get("XDG_CACHE_HOME") or home / ".cache")
    return base / "musixvid"


def choose_tmp_dir(option: Path | None = None) -> Path:
    """Pick the temp folder (option > environment > cache dir), create it and return it.

    We also point Python's tempfile module at it, so libraries that make their
    own temporary files put them there too.
    """
    if option is not None:
        path = option
    elif os.environ.get(ENV_VAR):
        path = Path(os.environ[ENV_VAR])
    else:
        path = default_cache_dir()
    path = path.expanduser().resolve()
    path.mkdir(parents=True, exist_ok=True)
    tempfile.tempdir = str(path)
    return path
