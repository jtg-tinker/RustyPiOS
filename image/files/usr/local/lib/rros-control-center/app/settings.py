"""Read/write ~/.config/rros/settings.conf and its companion files.

settings.conf is a simple `key=value` file consumed by rros-shell. We preserve
key order and unknown keys. All writes are atomic (tmp file + rename) so the
shell never observes a partially written file.
"""

import configparser
import math
import os
import tempfile
from pathlib import Path

CONFIG_DIR = Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config"))
RROS_DIR = CONFIG_DIR / "rros"
SETTINGS_FILE = RROS_DIR / "settings.conf"
DARK_MODE_FILE = RROS_DIR / "dark-mode"
GTK3_INI = CONFIG_DIR / "gtk-3.0" / "settings.ini"
GTK4_INI = CONFIG_DIR / "gtk-4.0" / "settings.ini"

VALID_ACCENTS = range(0, 10)      # freedesktop accent-color enum
MAX_WALLPAPER = 5                  # images compiled into rros-shell


def _atomic_write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=path.parent, prefix=path.name, suffix=".tmp")
    try:
        with os.fdopen(fd, "w") as f:
            f.write(text)
        os.rename(tmp, path)
    except BaseException:
        try:
            os.unlink(tmp)
        except OSError:
            pass
        raise


def load() -> dict:
    out = {}
    try:
        for line in SETTINGS_FILE.read_text().splitlines():
            line = line.strip()
            if line and not line.startswith("#") and "=" in line:
                k, v = line.split("=", 1)
                out[k.strip()] = v.strip()
    except FileNotFoundError:
        pass
    return out


def save(values: dict) -> None:
    _atomic_write(
        SETTINGS_FILE,
        "".join(f"{k}={v}\n" for k, v in values.items()),
    )


def get(key: str, default: str = "") -> str:
    return load().get(key, default)


def get_int(key: str, default: int = 0) -> int:
    try:
        return int(get(key, str(default)))
    except ValueError:
        return default


def get_float(key: str, default: float = 0.0) -> float:
    try:
        value = float(get(key, str(default)))
    except ValueError:
        return default
    return value if math.isfinite(value) else default


def get_bool(key: str, default: bool = False) -> bool:
    return get(key, "1" if default else "0") == "1"


def set(key: str, value) -> None:
    values = load()
    if isinstance(value, bool):
        value = "1" if value else "0"
    values[key] = str(value)
    save(values)


def set_dark(dark: bool) -> None:
    """Mirror rros-shell's dark-mode writes: the rros flag file plus the
    GTK3/GTK4 settings.ini keys so GTK apps follow the desktop."""
    set("dark", dark)
    _atomic_write(DARK_MODE_FILE, "1\n" if dark else "0\n")

    def write_ini(path: Path, key: str, val: str) -> None:
        cfg = configparser.ConfigParser()
        cfg.optionxform = str
        if path.exists():
            cfg.read(path)
        if not cfg.has_section("Settings"):
            cfg.add_section("Settings")
        cfg.set("Settings", key, val)
        path.parent.mkdir(parents=True, exist_ok=True)
        fd, tmp = tempfile.mkstemp(dir=path.parent, prefix=path.name, suffix=".tmp")
        try:
            with os.fdopen(fd, "w") as f:
                cfg.write(f, space_around_delimiters=False)
            os.rename(tmp, path)
        except BaseException:
            try:
                os.unlink(tmp)
            except OSError:
                pass
            raise

    write_ini(GTK3_INI, "gtk-application-prefer-dark-theme", "1" if dark else "0")
    write_ini(GTK4_INI, "color-scheme", "prefer-dark" if dark else "prefer-light")


def mtime() -> float:
    try:
        return SETTINGS_FILE.stat().st_mtime
    except OSError:
        return 0.0
