"""Subprocess backends for system settings: nmcli, bluetoothctl,
timedatectl, hostnamectl, systemctl. Everything is best-effort: failures
return friendly fallback values instead of raising into the UI."""

import os
import re
import shutil
import socket
import subprocess
from dataclasses import dataclass, field
from pathlib import Path

TIMEOUT = 8


def _run(args: list, timeout: int = TIMEOUT, sudo: bool = False) -> str:
    if sudo:
        args = ["sudo", "-n"] + args
    try:
        out = subprocess.run(
            args, capture_output=True, text=True, timeout=timeout
        )
        return out.stdout.strip()
    except Exception:
        return ""


def _have(tool: str) -> bool:
    return shutil.which(tool) is not None


# ---------------- Network ----------------

def net_status() -> str:
    if not _have("nmcli"):
        return "NetworkManager not available"
    out = _run(["nmcli", "-t", "general", "status"])
    # format: "STATE:CONNECTIVITY:..." -> e.g. "connected:full:..."
    parts = out.splitlines()
    if parts:
        f = parts[0].split(":")
        if len(f) >= 2:
            state, conn = f[0], f[1]
            return f"{state.capitalize()} ({conn})" if conn else state.capitalize()
    return "Unknown"


def wifi_enabled() -> bool:
    out = _run(["nmcli", "-t", "radio", "wifi"])
    return out.strip().lower() == "enabled"


def set_wifi(on: bool) -> None:
    _run(["nmcli", "radio", "wifi", "on" if on else "off"])


def active_connections() -> list:
    out = _run(["nmcli", "-t", "-f", "NAME,TYPE,DEVICE", "connection", "show", "--active"])
    conns = []
    for line in out.splitlines():
        parts = line.split(":")
        if len(parts) >= 3 and parts[0]:
            conns.append({"name": parts[0], "kind": parts[1], "device": parts[2]})
    return conns


def ipv4_addresses() -> str:
    try:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.connect(("8.8.8.8", 80))
        ip = s.getsockname()[0]
        s.close()
        return ip
    except Exception:
        pass
    # fallback: parse `ip -4 -o addr`
    out = _run(["ip", "-4", "-o", "addr", "show", "scope", "global"])
    return " ".join(sorted(set(re.findall(r"inet (\d+\.\d+\.\d+\.\d+)", out))))


def open_nmtui() -> None:
    # Mirror rros-shell: spawn nmtui inside lxterminal, detached.
    if _have("lxterminal") and _have("nmtui"):
        subprocess.Popen(
            ["lxterminal", "-e", "nmtui"],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            start_new_session=True,
        )


# ---------------- Bluetooth ----------------

@dataclass
class BtDevice:
    mac: str
    name: str
    paired: bool = False
    connected: bool = False


def bt_powered() -> bool:
    out = _run(["bluetoothctl", "show"])
    return re.search(r"Powered:\s*yes", out) is not None


def set_bt_power(on: bool) -> None:
    _run(["bluetoothctl", "power", "on" if on else "off"])


def _parse_devices(out: str, paired: bool) -> list:
    devs = []
    for line in out.splitlines():
        m = re.match(r"Device ([0-9A-F:]{17})\s+(.*)", line.strip())
        if m:
            devs.append(BtDevice(mac=m.group(1), name=m.group(2).strip(), paired=paired))
    return devs


def bt_devices() -> list:
    """Paired devices first, then freshly discovered (unpaired) ones."""
    paired = _parse_devices(_run(["bluetoothctl", "devices", "Paired"]), True)
    seen = {d.mac for d in paired}
    other = [d for d in _parse_devices(_run(["bluetoothctl", "devices"]), False)
             if d.mac not in seen]
    devs = paired + other
    # mark connected
    for d in devs:
        info = _run(["bluetoothctl", "info", d.mac])
        d.connected = "Connected: yes" in info
    return devs


def bt_scan(seconds: int = 8) -> None:
    _run(["bluetoothctl", "--timeout", str(seconds), "scan", "on"],
         timeout=seconds + TIMEOUT)


def bt_connect(mac: str) -> None:
    _run(["bluetoothctl", "connect", mac], timeout=15)


def bt_disconnect(mac: str) -> None:
    _run(["bluetoothctl", "disconnect", mac])


def bt_forget(mac: str) -> None:
    _run(["bluetoothctl", "remove", mac])


# ---------------- Date & Time ----------------

def clock_info() -> dict:
    out = _run(["timedatectl", "show", "-p", "Timezone", "-p", "NTS",
                "-p", "TimeUSec", "--value"])
    vals = out.splitlines()
    info = {"timezone": "", "ntp": False}
    if len(vals) >= 1:
        info["timezone"] = vals[0]
    if len(vals) >= 3:
        info["ntp"] = vals[2].lower() in ("yes", "1", "true")
    return info


def list_timezones() -> list:
    return [z for z in _run(["timedatectl", "list-timezones"], timeout=15).splitlines() if z]


def set_timezone(tz: str) -> bool:
    if not re.fullmatch(r"[A-Za-z0-9_+\-./]+", tz):
        return False
    _run(["timedatectl", "set-timezone", tz], sudo=True)
    return clock_info()["timezone"] == tz


def set_ntp(on: bool) -> None:
    _run(["timedatectl", "set-ntp", "true" if on else "false"], sudo=True)


# ---------------- System ----------------

def about_rows() -> list:
    rows = []

    def add(label, value):
        rows.append({"label": label, "value": value or "—"})

    model = ""
    try:
        model = open("/proc/device-tree/model", "rb").read().rstrip(b"\x00").decode(errors="replace").strip()
    except OSError:
        pass
    add("Device", model)

    try:
        for line in open("/etc/os-release"):
            if line.startswith("PRETTY_NAME="):
                add("Operating System", line.split("=", 1)[1].strip().strip('"'))
                break
    except OSError:
        pass

    add("Desktop", "rros (RaspberryRustOS)")
    add("Kernel", _run(["uname", "-r"]))
    add("Hostname", socket.gethostname())

    mem = ""
    try:
        for line in open("/proc/meminfo"):
            if line.startswith("MemTotal:"):
                mem = f"{int(line.split()[1]) / 1048576:.1f} GiB"
                break
    except OSError:
        pass
    add("Memory", mem)

    disk = _run(["df", "-h", "--output=size,used,avail,pcent", "/"])
    dlines = disk.splitlines()
    if len(dlines) >= 2:
        f = dlines[1].split()
        if len(f) >= 4:
            add("Disk", f"{f[1]} used of {f[0]} ({f[3]}), {f[2]} free")

    try:
        secs = float(open("/proc/uptime").read().split()[0])
        days, rem = divmod(int(secs), 86400)
        hours, mins = divmod(rem // 60, 60)
        add("Uptime", f"{days}d {hours}h {mins}m" if days else f"{hours}h {mins}m")
    except (OSError, ValueError):
        pass

    return rows


def set_hostname(name: str) -> bool:
    name = name.strip()
    if not re.fullmatch(r"[a-zA-Z0-9]([a-zA-Z0-9\-]{0,61}[a-zA-Z0-9])?", name):
        return False
    _run(["hostnamectl", "set-hostname", name], sudo=True)
    return socket.gethostname() == name


# ---------------- Brightness ----------------

BACKLIGHT_DIR = Path("/sys/class/backlight")


def _backlight_device() -> Path | None:
    try:
        for dev in sorted(BACKLIGHT_DIR.iterdir()):
            try:
                if int((dev / "max_brightness").read_text()) > 0:
                    return dev
            except (OSError, ValueError):
                continue
    except OSError:
        pass
    return None


def brightness_info() -> tuple:
    """Return (brightness percent 0-100, available)."""
    dev = _backlight_device()
    if not dev:
        return 0.0, False
    try:
        maxb = int((dev / "max_brightness").read_text())
        cur = int((dev / "brightness").read_text())
        return round(cur / maxb * 100), True
    except (OSError, ValueError):
        return 0.0, False


def set_brightness(pct: float) -> bool:
    dev = _backlight_device()
    if not dev:
        return False
    try:
        maxb = int((dev / "max_brightness").read_text())
        # clamp to >=1 so the screen can never be driven fully black
        raw = max(1, min(maxb, round(maxb * pct / 100)))
        (dev / "brightness").write_text(str(raw))
        return True
    except (OSError, ValueError):
        return False


# ---------------- Displays ----------------

DRM_DIR = Path("/sys/class/drm")
CMDLINE_FILE = Path("/boot/firmware/cmdline.txt")
DRI_STATE = Path("/sys/kernel/debug/dri/0/state")
DISPLAY_HELPER = "/usr/local/lib/rros-control-center/apply-display-mode"


def _connectors() -> list:
    """All DRM connector dirs, e.g. /sys/class/drm/card0-HDMI-A-1."""
    try:
        return sorted(
            (p for p in DRM_DIR.iterdir()
             if "-" in p.name and "Writeback" not in p.name),
            key=lambda p: p.name,
        )
    except OSError:
        return []


def _read(path: Path, binary: bool = False):
    try:
        return path.read_bytes() if binary else path.read_text().strip()
    except OSError:
        return b"" if binary else ""


def _parse_edid(raw: bytes) -> dict:
    """Pull monitor name, physical size (mm) and native mode from EDID 1.x."""
    info = {"name": "", "phys_mm": None, "native": ""}
    if len(raw) < 128 or raw[:8] != b"\x00\xff\xff\xff\xff\xff\xff\x00":
        return info
    if raw[21] and raw[22]:
        info["phys_mm"] = (raw[21] * 10, raw[22] * 10)
    dtd = raw[38:56]
    if dtd[0] or dtd[1]:
        hactive = dtd[2] | ((dtd[4] & 0xF0) << 4)
        hblank = dtd[3] | ((dtd[4] & 0x0F) << 8)
        vactive = dtd[5] | ((dtd[7] & 0xF0) << 4)
        vblank = dtd[6] | ((dtd[7] & 0x0F) << 8)
        khz = int.from_bytes(dtd[0:2], "little") * 10
        total = (hactive + hblank) * (vactive + vblank)
        hz = round(khz * 1000 / total) if total else 0
        info["native"] = f"{hactive}x{vactive}" + (f"@{hz}" if hz else "")
    for off in range(54, 126, 18):
        d = raw[off:off + 18]
        if len(d) == 18 and d[3] == 0xFC:
            info["name"] = (d[5:].split(b"\n")[0]
                            .decode("ascii", "replace").strip())
    return info


def _live_modes() -> dict:
    """connector name -> (mode, refresh Hz) for active CRTCs, from the
    kernel DRM state dump (world-readable debugfs)."""
    state = _read(DRI_STATE)
    if not state:
        return {}
    connectors = re.findall(r"^connector\[\d+\]:\s*(\S+)", state, re.M)
    out = {}
    for block in re.finditer(
            r"^crtc\[\d+\]:.*?(?=^crtc\[|^connector\[|\Z)",
            state, re.M | re.S):
        b = block.group(0)
        if "enable=1" not in b:
            continue
        m = re.search(r'mode: "([^"]+)":\s*(\d+)', b)
        cm = re.search(r"connector_mask=(\d+)", b)
        if not (m and cm):
            continue
        mask = int(cm.group(1))
        for i, name in enumerate(connectors):
            if mask & (1 << i):
                out[name] = (m.group(1), int(m.group(2)))
    return out


def displays() -> list:
    """Detected displays (connected connectors), with EDID + live mode."""
    live = _live_modes()
    out = []
    for d in _connectors():
        conn = d.name.split("-", 1)[1]
        entry = {
            "connector": conn,
            "connected": _read(d / "status") == "connected",
            "modes": _read(d / "modes").splitlines(),
            "live": live.get(conn, ("", 0)),
        }
        entry.update(_parse_edid(_read(d / "edid", binary=True)))
        out.append(entry)
    return out


def boot_video_params() -> dict:
    """connector -> video= mode already queued in the kernel cmdline."""
    out = {}
    for tok in _read(CMDLINE_FILE).split():
        if tok.startswith("video=") and ":" in tok:
            conn, mode = tok[6:].split(":", 1)
            out[conn] = mode
    return out


def display_status() -> dict:
    """Everything the Displays panel needs, in UI-ready form."""
    rows, primary, connected = [], None, 0
    for c in displays():
        if not c["connected"]:
            continue
        connected += 1
        primary = primary or c
        name = c["name"] or (
            "Built-in panel" if c["connector"].startswith("DSI")
            else c["connector"])
        rows.append({"label": "Display", "value": f"{c['connector']} — {name}"})
        mode, hz = c["live"]
        native = c["native"].split("@")[0]
        cur = mode or (c["modes"][0] if c["modes"] else "—")
        label = f"{cur.replace('x', ' × ')}"
        if hz:
            label += f" @ {hz} Hz"
        if native and mode == native:
            label += " (native)"
        rows.append({"label": "Resolution", "value": label})
        if c["phys_mm"]:
            w, h = c["phys_mm"]
            diag = (w ** 2 + h ** 2) ** 0.5 / 25.4
            rows.append({"label": "Screen size",
                         "value": f"{w} × {h} mm ({diag:.1f}\")"})
        else:
            rows.append({"label": "Screen size", "value": "Unknown (no EDID)"})
    modes = primary["modes"] if primary else []
    live = primary["live"][0] if primary else ""
    note = ""
    if not primary:
        note = "No display detected."
    elif len(modes) <= 1:
        note = "This display reports a single fixed mode."
    return {
        "rows": rows,
        "connector": primary["connector"] if primary else "",
        "modes": modes,
        "native": primary["native"].split("@")[0] if primary else "",
        "current": live,
        "connected": connected,
        "note": note,
    }


def apply_display_mode(connector: str, mode: str) -> bool:
    """Persist video=<connector>:<mode> in the kernel cmdline via the
    root helper (NOPASSWD sudo rule installed by install-display-helper).
    mode 'auto' removes the override. Takes effect on next boot."""
    if mode != "auto":
        if not re.fullmatch(r"[A-Za-z0-9-]+", connector or ""):
            return False
        if not re.fullmatch(r"\d+x\d+(@\d+(\.\d+)?[a-zA-Z]*)?", mode or ""):
            return False
    if not os.access(DISPLAY_HELPER, os.X_OK):
        return False
    try:
        out = subprocess.run(
            ["sudo", "-n", DISPLAY_HELPER, connector or "-", mode],
            capture_output=True, text=True, timeout=TIMEOUT)
        return out.returncode == 0
    except Exception:
        return False


# ---------------- Power ----------------

def power_action(action: str) -> None:
    cmds = {
        "shutdown": ["systemctl", "poweroff"],
        "reboot": ["systemctl", "reboot"],
        "suspend": ["systemctl", "suspend"],
        "logout": ["loginctl", "terminate-user", _username()],
    }
    cmd = cmds.get(action)
    if cmd:
        # loginctl terminate-user works for self via session leader; the
        # systemctl power actions are granted to the active local session
        # by polkit (org.freedesktop.login1), so no sudo is needed.
        subprocess.Popen(
            cmd,
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            start_new_session=True,
        )


def _username() -> str:
    import getpass
    return getpass.getuser()
