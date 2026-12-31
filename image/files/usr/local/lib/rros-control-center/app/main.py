#!/usr/bin/env python3
"""rros Control Center - Ubuntu-style settings app for the rros desktop.

Edits ~/.config/rros/settings.conf (the rros-shell settings store) and
system settings via nmcli / bluetoothctl / timedatectl / hostnamectl.
"""

import os
import queue
import socket
import sys
import threading
import time
from datetime import datetime
from pathlib import Path

import slint

sys.path.insert(0, str(Path(__file__).resolve().parent))
import backends
import settings

APP_DIR = Path(__file__).resolve().parent
ADW = "/usr/share/icons/Adwaita/symbolic"
VNC_PORT = os.environ.get("RROS_VNC", "5900")

PANELS = [
    ("Appearance", f"{ADW}/legacy/preferences-desktop-wallpaper-symbolic.svg"),
    ("Displays", f"{ADW}/legacy/preferences-desktop-display-symbolic.svg"),
    ("Brightness", f"{ADW}/status/display-brightness-symbolic.svg"),
    ("Network", f"{ADW}/legacy/preferences-system-network-symbolic.svg"),
    ("Bluetooth", f"{ADW}/status/bluetooth-active-symbolic.svg"),
    ("Sharing", f"{ADW}/legacy/preferences-system-sharing-symbolic.svg"),
    ("Date & Time", f"{ADW}/legacy/preferences-system-time-symbolic.svg"),
    ("System", f"{ADW}/legacy/preferences-system-details-symbolic.svg"),
]

# Keep these orders in sync with the ComboBox models in ui.slint.
TASKBAR_HEIGHTS = [0, 32, 40, 48, 56, 64, 72, 80]
TASKBAR_TEXT_SCALES = [0.75, 0.9, 1.0, 1.1, 1.25, 1.5]
TASKBAR_FALLBACK_ICONS = ["Window", "Terminal", "Globe", "Document", "Gear"]
TASKBAR_STYLES = ["Flat", "Raised 3D"]

jobs = queue.Queue()


def run_bg(fn):
    threading.Thread(target=fn, daemon=True).start()


def nearest_index(values, value):
    return min(range(len(values)), key=lambda i: abs(values[i] - value))


def load_icon(path):
    try:
        return slint.Image.load_from_path(path)
    except Exception:
        return slint.Image()


class SettingsApp(slint.load_file(APP_DIR / "ui.slint").SettingsWindow):
    def __init__(self):
        super().__init__()
        self._tz_all = []
        self._settings_mtime = 0.0
        self._notice_ticks = 0
        self._bt_scan_deadline = 0.0

        self.panels = slint.ListModel(
            [{"title": t, "icon": load_icon(i)} for t, i in PANELS]
        )

        self.reload_settings()
        self.refresh_network_ui()
        self.clock = self._now()
        info = backends.clock_info()
        self.tz_current = info["timezone"]
        self.ntp_enabled = info["ntp"]
        self.hostname_current = socket.gethostname()
        self.about_rows = slint.ListModel(backends.about_rows())
        self.bt_powered = backends.bt_powered()

        self._disp_connector = ""
        self._disp_modes = []
        self._disp_current = ""
        self.refresh_display_ui()

        bri, avail = backends.brightness_info()
        self.brightness = bri
        self.brightness_available = avail
        self.brightness_icon = load_icon(
            f"{ADW}/status/display-brightness-symbolic.svg")
        self._bri_set_at = 0.0

        run_bg(self._load_timezones)
        run_bg(self._load_bt_devices)

    # ---------------- helpers ----------------

    def _now(self):
        return datetime.now().strftime("%a %d %b %Y  %H:%M:%S")

    def _notice(self, msg):
        self.notice = msg
        self._notice_ticks = 4  # cleared by tick()

    def reload_settings(self):
        s = settings.load()
        self.dark_mode = s.get("dark", "1") == "1"
        self.accent = int(s.get("accent", "0") or 0)
        self.wallpaper = int(s.get("wallpaper", "1") or 1)
        self.focus_follows_mouse = s.get("focus_follows_mouse", "0") == "1"
        self.vnc_enabled = s.get("vnc", "0") == "1"
        self.taskbar_height_index = nearest_index(
            TASKBAR_HEIGHTS, settings.get_float("taskbar_height", 0.0)
        )
        self.taskbar_text_index = nearest_index(
            TASKBAR_TEXT_SCALES, settings.get_float("taskbar_text_scale", 1.0)
        )
        self.taskbar_fallback_index = max(
            0, min(int(s.get("taskbar_fallback_icon", "0") or 0),
                   len(TASKBAR_FALLBACK_ICONS) - 1))
        self.taskbar_style_index = max(
            0, min(int(s.get("taskbar_style", "0") or 0),
                   len(TASKBAR_STYLES) - 1))
        ip = backends.ipv4_addresses().split()
        self.vnc_address = f"{ip[0]}:{VNC_PORT}" if ip else f"localhost:{VNC_PORT}"
        self._settings_mtime = settings.mtime()

    def refresh_network_ui(self):
        self.net_status = backends.net_status()
        self.net_ip = backends.ipv4_addresses() or "—"
        self.net_wifi = backends.wifi_enabled()
        self.conns = slint.ListModel(backends.active_connections())

    def _load_timezones(self):
        self._tz_all = backends.list_timezones()
        jobs.put(("tz", self._tz_all[:400]))

    def _load_bt_devices(self):
        devs = backends.bt_devices()
        jobs.put(("bt", [
            {"mac": d.mac, "name": d.name or d.mac,
             "connected": d.connected, "paired": d.paired} for d in devs
        ]))

    def _bt_refresh_later(self, delay=1.0):
        def work():
            time.sleep(delay)
            self._load_bt_devices()
        run_bg(work)

    # ---------------- timers ----------------

    @slint.callback
    def tick(self):
        self.clock = self._now()
        if self._notice_ticks > 0:
            self._notice_ticks -= 1
            if self._notice_ticks == 0:
                self.notice = ""
        if self.bt_scanning and time.monotonic() > self._bt_scan_deadline:
            self.bt_scanning = False
            run_bg(self._load_bt_devices)
        if self.brightness_available and \
                time.monotonic() - self._bri_set_at > 2.0:
            bri, _ = backends.brightness_info()
            if abs(bri - self.brightness) > 1:
                self.brightness = bri
        try:
            while True:
                kind, data = jobs.get_nowait()
                if kind == "tz":
                    self.timezones = slint.ListModel(data)
                elif kind == "bt":
                    self.bt_devices = slint.ListModel(data)
                elif kind == "notice":
                    self._notice(data)
        except queue.Empty:
            pass

    @slint.callback
    def reload(self):
        if settings.mtime() != self._settings_mtime:
            self.reload_settings()

    # ---------------- appearance ----------------

    @slint.callback
    def set_accent(self, i):
        settings.set("accent", int(i))
        self.accent = int(i)
        self._settings_mtime = settings.mtime()

    @slint.callback
    def set_wallpaper(self, i):
        settings.set("wallpaper", int(i))
        self.wallpaper = int(i)
        self._settings_mtime = settings.mtime()

    @slint.callback
    def set_taskbar_height_index(self, index):
        index = int(index)
        if not 0 <= index < len(TASKBAR_HEIGHTS):
            return
        settings.set("taskbar_height", TASKBAR_HEIGHTS[index])
        self.taskbar_height_index = index
        self._settings_mtime = settings.mtime()

    @slint.callback
    def set_taskbar_text_index(self, index):
        index = int(index)
        if not 0 <= index < len(TASKBAR_TEXT_SCALES):
            return
        settings.set("taskbar_text_scale", TASKBAR_TEXT_SCALES[index])
        self.taskbar_text_index = index
        self._settings_mtime = settings.mtime()

    @slint.callback
    def set_taskbar_fallback_index(self, index):
        index = int(index)
        if not 0 <= index < len(TASKBAR_FALLBACK_ICONS):
            return
        settings.set("taskbar_fallback_icon", index)
        self.taskbar_fallback_index = index
        self._settings_mtime = settings.mtime()

    @slint.callback
    def set_taskbar_style_index(self, index):
        index = int(index)
        if not 0 <= index < len(TASKBAR_STYLES):
            return
        settings.set("taskbar_style", index)
        self.taskbar_style_index = index
        self._settings_mtime = settings.mtime()

    @slint.callback
    def set_dark(self, on):
        settings.set_dark(bool(on))
        self.dark_mode = bool(on)
        self._settings_mtime = settings.mtime()

    @slint.callback
    def set_focus_follows_mouse(self, on):
        settings.set("focus_follows_mouse", bool(on))
        self.focus_follows_mouse = bool(on)
        self._settings_mtime = settings.mtime()

    # ---------------- network ----------------

    @slint.callback
    def refresh_network(self):
        self.refresh_network_ui()

    @slint.callback
    def set_wifi(self, on):
        backends.set_wifi(bool(on))
        self.net_wifi = bool(on)

    @slint.callback
    def open_nmtui(self):
        backends.open_nmtui()

    # ---------------- displays ----------------

    def refresh_display_ui(self):
        info = backends.display_status()
        self._disp_connector = info["connector"]
        self._disp_modes = info["modes"]
        self._disp_current = info["current"]
        self.disp_rows = slint.ListModel(info["rows"])
        native = info["native"] or info["current"]
        auto = (f"Automatic ({native.replace('x', ' × ')})"
                if native else "Automatic")
        self.disp_modes = slint.ListModel([auto] + info["modes"])
        saved = settings.get("resolution")
        if saved and saved != "auto" and saved in info["modes"]:
            self.disp_mode_index = info["modes"].index(saved) + 1
        else:
            self.disp_mode_index = 0
        pending = backends.boot_video_params().get(info["connector"])
        target = pending or (saved if saved != "auto" else "")
        self.disp_restart_needed = bool(target and target != info["current"])
        self.disp_note = info["note"]

    @slint.callback
    def refresh_displays(self):
        self.refresh_display_ui()
        self._notice("Displays detected")

    @slint.callback
    def set_resolution(self, i):
        i = int(i)
        modes = self._disp_modes
        if not self._disp_connector or i < 0 or i > len(modes):
            return
        mode = "auto" if i == 0 else modes[i - 1]
        settings.set("display", self._disp_connector)
        settings.set("resolution", mode)
        self._settings_mtime = settings.mtime()
        ok = backends.apply_display_mode(self._disp_connector, mode)
        self.disp_mode_index = i
        pending = backends.boot_video_params().get(self._disp_connector)
        self.disp_restart_needed = (
            (mode == "auto" and bool(pending))
            or (mode != "auto" and mode != self._disp_current))
        if ok:
            self._notice(
                "Resolution will apply after restart" if mode != "auto"
                else "Automatic resolution — applies after restart")
        else:
            self._notice(
                "Saved preference; the root display helper is not installed")

    # ---------------- brightness ----------------

    @slint.callback
    def set_brightness(self, pct):
        pct = max(0.0, min(100.0, float(pct)))
        self._bri_set_at = time.monotonic()
        if not backends.set_brightness(pct):
            self._notice("Couldn't change display brightness")

    # ---------------- bluetooth ----------------

    @slint.callback
    def refresh_bluetooth(self):
        self.bt_powered = backends.bt_powered()
        run_bg(self._load_bt_devices)

    @slint.callback
    def set_bt_power(self, on):
        backends.set_bt_power(bool(on))
        self.bt_powered = bool(on)
        if on:
            run_bg(self._load_bt_devices)

    @slint.callback
    def bt_scan(self):
        self.bt_scanning = True
        self._bt_scan_deadline = time.monotonic() + 10
        run_bg(lambda: backends.bt_scan(8))

    @slint.callback
    def bt_connect(self, mac):
        def work():
            backends.bt_connect(mac)
            self._load_bt_devices()
        run_bg(work)

    @slint.callback
    def bt_disconnect(self, mac):
        backends.bt_disconnect(mac)
        self._bt_refresh_later()

    @slint.callback
    def bt_forget(self, mac):
        backends.bt_forget(mac)
        self._bt_refresh_later()

    # ---------------- date & time ----------------

    @slint.callback
    def filter_timezones(self, text):
        t = text.strip().lower()
        if not t:
            self.timezones = slint.ListModel(self._tz_all[:400])
            return
        self.timezones = slint.ListModel(
            [z for z in self._tz_all if t in z.lower()][:400]
        )

    @slint.callback
    def set_timezone(self, tz):
        def work():
            ok = backends.set_timezone(tz)
            jobs.put(("notice", f"Time zone set to {tz}" if ok
                      else f"Failed to set time zone to {tz}"))
        run_bg(work)
        self.tz_current = tz

    @slint.callback
    def set_ntp(self, on):
        backends.set_ntp(bool(on))
        self.ntp_enabled = bool(on)

    # ---------------- system ----------------

    @slint.callback
    def set_hostname(self, name):
        def work():
            ok = backends.set_hostname(name)
            jobs.put(("notice", f"Hostname set to {name}" if ok
                      else "Invalid hostname"))
        run_bg(work)

    @slint.callback
    def request_power(self, action):
        self.pending_power = action

    @slint.callback
    def confirm_power(self):
        action = self.pending_power
        self.pending_power = ""
        if action:
            backends.power_action(action)


def main():
    slint.set_xdg_app_id("rros-control-center")
    app = SettingsApp()
    app.run()


if __name__ == "__main__":
    main()
