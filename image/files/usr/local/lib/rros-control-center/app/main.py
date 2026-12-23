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
    ("Network", f"{ADW}/legacy/preferences-system-network-symbolic.svg"),
    ("Bluetooth", f"{ADW}/status/bluetooth-active-symbolic.svg"),
    ("Sharing", f"{ADW}/legacy/preferences-system-sharing-symbolic.svg"),
    ("Date & Time", f"{ADW}/legacy/preferences-system-time-symbolic.svg"),
    ("System", f"{ADW}/legacy/preferences-system-details-symbolic.svg"),
]

jobs = queue.Queue()


def run_bg(fn):
    threading.Thread(target=fn, daemon=True).start()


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
        self.dark_mode = s.get("dark", "0") == "1"
        self.accent = int(s.get("accent", "0") or 0)
        self.wallpaper = int(s.get("wallpaper", "1") or 1)
        self.focus_follows_mouse = s.get("focus_follows_mouse", "0") == "1"
        self.vnc_enabled = s.get("vnc", "0") == "1"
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
