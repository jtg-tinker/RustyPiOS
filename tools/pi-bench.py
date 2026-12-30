#!/usr/bin/env python3
"""Repeatable desktop benchmark for a Pi running RustyPiOS. Run it on the Pi.

Drives the pointer through the compositor's built-in VNC server (it must be
enabled) and reads per-thread CPU time from /proc/<pid>/task/*/schedstat.

  pi-bench.py bench [label]      idle, pointer-motion, title-churn and launcher-open measurements
  pi-bench.py shot <file.png>    screenshot through VNC
  pi-bench.py click <x> <y> [left|right]
  pi-bench.py key <keysym-hex>
  pi-bench.py windows            window list from the shell IPC socket
"""

import glob
import json
import math
import os
import socket
import statistics
import struct
import subprocess
import sys
import time
import zlib

RUNTIME = os.environ.get("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}")
BUTTONS = {"left": 0x01, "middle": 0x02, "right": 0x04}


def pid_of(name):
    out = subprocess.run(["pgrep", "-x", name], capture_output=True, text=True).stdout.split()
    if not out:
        sys.exit(f"{name} is not running")
    return int(out[0])


def cpu_ns(pid, main_only=False):
    """On-CPU nanoseconds of every thread of `pid` (or just its main thread)."""
    paths = [f"/proc/{pid}/task/{pid}/schedstat"] if main_only else glob.glob(f"/proc/{pid}/task/*/schedstat")
    total = 0
    for path in paths:
        try:
            with open(path) as f:
                total += int(f.read().split()[0])
        except OSError:
            pass
    return total


def memory_kb(pid):
    out = {}
    with open(f"/proc/{pid}/status") as f:
        for line in f:
            key, _, value = line.partition(":")
            if key in ("VmRSS", "RssAnon", "RssFile", "VmSwap"):
                out[key] = int(value.split()[0])
    return out


def wayland_display():
    for path in sorted(glob.glob(f"{RUNTIME}/rros-*.sock")):
        return os.path.basename(path)[len("rros-"):-len(".sock")]
    sys.exit("no rros ipc socket found")


class Ipc:
    def __init__(self):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.connect(f"{RUNTIME}/rros-{wayland_display()}.sock")
        self.sock.settimeout(0.3)
        self.buffer = ""
        self.latest = []

    def windows(self, settle=0.5):
        """Latest window list as (id, state, app_id, title) tuples."""
        deadline = time.monotonic() + settle
        while time.monotonic() < deadline:
            try:
                data = self.sock.recv(65536)
            except socket.timeout:
                continue
            if not data:
                break
            self.buffer += data.decode(errors="replace")
        *snapshots, self.buffer = self.buffer.split("E\n")
        if snapshots:
            self.latest = [tuple(line.split("\t")[1:5]) for line in snapshots[-1].splitlines() if line.startswith("W\t")]
        return self.latest

    def send(self, command):
        self.sock.sendall(command.encode() + b"\n")


class Vnc:
    """Client for the compositor's RFB server, following its message layout."""

    def __init__(self, host="127.0.0.1", port=5900):
        self.sock = socket.create_connection((host, port), timeout=10)
        self._read(12)
        self.sock.sendall(b"RFB 003.008\n")
        self._read(2)
        self.sock.sendall(b"\x01")
        self._read(4)
        self.sock.sendall(b"\x01")
        header = self._read(24)
        self.width, self.height = struct.unpack(">HH", header[:4])
        self._read(struct.unpack(">I", header[20:24])[0])

    def _read(self, n):
        data = b""
        while len(data) < n:
            chunk = self.sock.recv(n - len(data))
            if not chunk:
                raise ConnectionError("vnc closed")
            data += chunk
        return data

    def pointer(self, x, y, mask=0):
        self.sock.sendall(struct.pack(">BBHH", 5, mask, int(x), int(y)))

    def click(self, x, y, button="left"):
        self.pointer(x, y)
        time.sleep(0.05)
        self.pointer(x, y, BUTTONS[button])
        time.sleep(0.05)
        self.pointer(x, y)

    def key(self, keysym):
        for down in (1, 0):
            self.sock.sendall(struct.pack(">BBHI", 4, down, 0, keysym))
            time.sleep(0.03)

    def screenshot(self, path):
        self.sock.sendall(struct.pack(">BBHHHH", 3, 0, 0, 0, self.width, self.height))
        _, _, count = struct.unpack(">BBH", self._read(4))
        pixels = bytearray(self.width * self.height * 4)
        for _ in range(count):
            x, y, w, h, _ = struct.unpack(">HHHHi", self._read(12))
            data = self._read(w * h * 4)
            for row in range(h):
                start = ((y + row) * self.width + x) * 4
                pixels[start:start + w * 4] = data[row * w * 4:(row + 1) * w * 4]
        raw = b"".join(
            b"\x00" + bytes(pixels[row * self.width * 4:(row + 1) * self.width * 4]) for row in range(self.height)
        )

        def chunk(kind, body):
            return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))

        with open(path, "wb") as f:
            f.write(b"\x89PNG\r\n\x1a\n")
            f.write(chunk(b"IHDR", struct.pack(">IIBBBBB", self.width, self.height, 8, 6, 0, 0, 0)))
            f.write(chunk(b"IDAT", zlib.compress(raw, 6)))
            f.write(chunk(b"IEND", b""))


def measure(pids, seconds, action=None):
    """CPU milliseconds per second of wall time for each process while `action` runs."""
    before = {name: cpu_ns(pid) for name, pid in pids.items()}
    start = time.monotonic()
    if action:
        action()
    remaining = seconds - (time.monotonic() - start)
    if remaining > 0:
        time.sleep(remaining)
    elapsed = time.monotonic() - start
    return {name: round((cpu_ns(pid) - before[name]) / 1e6 / elapsed, 2) for name, pid in pids.items()}


def spawn(command):
    env = dict(os.environ, WAYLAND_DISPLAY=wayland_display(), XDG_RUNTIME_DIR=RUNTIME, GDK_BACKEND="wayland")
    subprocess.Popen(command, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)


def bench(label):
    pids = {"compositor": pid_of("rros-compositor"), "shell": pid_of("rros-shell")}
    ipc = Ipc()
    existing = {w[0] for w in ipc.windows(1.0)}
    result = {"label": label, "windows_before": len(existing)}

    # Three extra terminals so the window list has a realistic size.
    for _ in range(3):
        spawn(["lxterminal"])
        time.sleep(1.5)
    time.sleep(2)
    opened = [w[0] for w in ipc.windows(1.0) if w[0] not in existing]
    result["windows_during"] = len(existing) + len(opened)

    try:
        result["idle_ms_per_s"] = measure(pids, 20)

        vnc = Vnc()
        time.sleep(1)
        cx, cy, radius = vnc.width / 2, (vnc.height - 60) / 2, min(vnc.width, vnc.height) / 3
        events = 0

        def sweep():
            nonlocal events
            end = time.monotonic() + 15
            while time.monotonic() < end:
                angle = events / 40
                vnc.pointer(cx + radius * math.cos(angle), cy + radius * math.sin(angle))
                events += 1
                time.sleep(1 / 120)

        motion = measure(pids, 15, sweep)
        result["motion_ms_per_s"] = motion
        result["motion_events"] = events
        result["motion_compositor_us_per_event"] = round(motion["compositor"] * 15 * 1000 / events, 1)
        vnc.sock.close()
        time.sleep(1)

        # Title churn: a terminal that retitles itself 10x a second for 10 s.
        titles = {w[3] for w in ipc.windows(0.5)}
        spawn([
            "lxterminal", "-e", "sh", "-c",
            'sleep 2; i=0; while [ $i -lt 100 ]; do printf "\\033]0;bench %d\\007" $i; i=$((i+1)); sleep 0.1; done; sleep 3',
        ])
        time.sleep(1.5)
        result["title_churn_ms_per_s"] = measure(pids, 11)
        seen = {w[3] for w in ipc.windows(0.5)} - titles
        result["title_churn_titles_seen"] = sorted(seen)[:3]
        time.sleep(4)

        # Launcher open: UI-thread CPU time consumed by each open.
        shell = pids["shell"]
        vnc = Vnc()
        time.sleep(1)
        before = cpu_ns(shell, True)
        time.sleep(2.5)
        idle_main = (cpu_ns(shell, True) - before) / 1e6
        opens_main, opens_all = [], []
        for _ in range(6):
            main, everything = cpu_ns(shell, True), cpu_ns(shell)
            vnc.click(25, vnc.height - 12)
            time.sleep(2.5)
            opens_main.append((cpu_ns(shell, True) - main) / 1e6)
            opens_all.append((cpu_ns(shell) - everything) / 1e6)
            vnc.click(25, vnc.height - 12)
            time.sleep(1.5)
        vnc.sock.close()
        result["launcher_open_ui_thread_ms"] = {
            "median": round(statistics.median(opens_main), 1),
            "min": round(min(opens_main), 1),
            "max": round(max(opens_main), 1),
            "idle_2.5s": round(idle_main, 1),
        }
        result["launcher_open_all_threads_ms_median"] = round(statistics.median(opens_all), 1)
    finally:
        for window in ipc.windows(0.5):
            if window[0] not in existing:
                ipc.send(f"close {window[0]}")
        time.sleep(1)

    result["memory_kb"] = {name: memory_kb(pid) for name, pid in pids.items()}
    result["threads"] = {name: len(os.listdir(f"/proc/{pid}/task")) for name, pid in pids.items()}
    print(json.dumps(result, indent=2))


def main():
    command = sys.argv[1] if len(sys.argv) > 1 else ""
    args = sys.argv[2:]
    if command == "bench":
        bench(args[0] if args else "run")
    elif command == "shot" and args:
        Vnc().screenshot(args[0])
    elif command == "click" and len(args) >= 2:
        Vnc().click(int(args[0]), int(args[1]), args[2] if len(args) > 2 else "left")
        time.sleep(0.2)
    elif command == "key" and args:
        Vnc().key(int(args[0], 16))
        time.sleep(0.2)
    elif command == "windows":
        for window in Ipc().windows(1.0):
            print("\t".join(window))
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main()
