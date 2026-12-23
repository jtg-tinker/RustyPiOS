"""Subprocess backends for system settings: nmcli, bluetoothctl,
timedatectl, hostnamectl, systemctl. Everything is best-effort: failures
return friendly fallback values instead of raising into the UI."""

import re
import shutil
import socket
import subprocess
from dataclasses import dataclass, field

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
        # loginctl terminate-user works for self via session leader; systemctl
        # power actions go through sudo (passwordless on this system).
        subprocess.Popen(
            (["sudo", "-n"] if cmd[0] == "systemctl" else []) + cmd,
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            start_new_session=True,
        )


def _username() -> str:
    import getpass
    return getpass.getuser()
