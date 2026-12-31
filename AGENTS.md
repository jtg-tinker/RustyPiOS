# RustyPiOS

Lightweight Raspberry Pi desktop OS: Debian arm64 base, own Wayland compositor (Smithay),
shell and apps in Rust with Slint. First target is the Pi 3B (1 GB RAM); one arm64 image
should also boot Pi 4 and Pi 5. Displays: both HDMI and DSI must work.

## Layout
- `crates/rros-compositor` - Wayland compositor (Smithay; Linux only, stub on macOS). Started from
  Smithay's `smallvil` example (MIT, see `LICENSE-smithay.txt`). Two backends: `winit.rs` (nested window,
  default when `WAYLAND_DISPLAY`/`DISPLAY` is set, or `--nested`) and `kms.rs` (direct DRM/KMS + libinput via
  libseat, `--kms`). KMS backend drives one output (first connected connector) for now
- `crates/rros-shell` - taskbar/launcher/OSK (Slint)
- `crates/rros-ipc` - line protocol between compositor and shell over `$XDG_RUNTIME_DIR/rros-<WAYLAND_DISPLAY>.sock`
  (window list snapshots out, `activate`/`toggle`/`minimize`/`close <id>` and `popup-x <px>` in). Has unit tests
- `crates/rros-theme` - shared `ui/theme.slint` (dark/light, mouse/touch metrics); other crates
  add `rros_theme::UI_DIR` to their slint-build include paths
- `image/` - OS image build: `packages.txt` (bundled packages), `inner-build.sh` (chroot customization,
  runs inside a privileged debian:trixie container), `files/` (session script, systemd units,
  chromium drop-in — copied verbatim into the image root)
- `tools/` - build container, build and deploy scripts (`build-image.sh` produces the flashable image)

## Dev environment
- Desktop (e.g. macOS) is fine for UI iteration: `cargo build`, `cargo run -p rros-shell`.
- The Linux/arm64 build runs in the `rros-build` Docker image (`tools/Dockerfile`);
  any Docker provider works (Docker Desktop, Colima, Lima, ...).

## Commands
- Native check (UI iteration on a desktop): `cargo build`, `cargo run -p rros-shell`
- Lint: `cargo fmt --check`; clippy must run in the container to cover Linux-only code:
  `docker run --rm -v "$PWD":/src -v rros-target:/target -v rros-cargo-registry:/opt/cargo/registry rros-build cargo clippy --workspace -- -D warnings`
- Linux arm64 build (for the Pi): `tools/build.sh` -> binaries in `dist/`
- Deploy to the Pi: `tools/deploy.sh <user@pi-host>` (or set `RROS_PI`); binaries land in
  `/usr/local/bin` and `rros-session.service` restarts. SSH key via `RROS_SSH_KEY`.
- Run directly on the Pi's screen: copy `tools/pi-run-kms.sh` to the Pi and run
  `sudo sh pi-run-kms.sh 12`. It switches
  to VT 8, starts the compositor as a logind session via `systemd-run -p PAMName=login -p TTYPath=/dev/tty8`,
  captures `/tmp/rros-kms.png` with ffmpeg kmsgrab, then returns to the desktop on VT 7. The VT must be active
  before the compositor starts or it cannot become DRM master.
- `RROS_LINEAR_SCANOUT=1` forces linear scanout buffers; needed for kmsgrab screenshots (VC4's default tiled
  buffers capture as garbage). Not for normal use.
- In the compositor: Ctrl+Alt+Backspace quits, Ctrl+Alt+Fn switches VT.

## Test Pi
- Pi 3B Rev 1.2, **running the RustyPiOS image** (boots straight to our
  desktop on tty7). Reachable over SSH — host/user/key are whatever you configure for
  `tools/deploy.sh` (`RROS_PI`, `RROS_SSH_KEY`), passwordless sudo, ssh enabled.
- Iterate on it: `tools/build.sh && tools/deploy.sh` → binaries land in /usr/local/bin and
  `rros-session.service` restarts (Ctrl+Alt+Backspace also respawns it via Restart=on-failure).
  TODO: wire up SSH key auth (or fold the SSH_ASKPASS helper) into deploy.sh — the test Pi's
  account currently authenticates by password, so deploys need an askpass helper.
- Perf notes: CPU governor is pinned to `performance` (tmpfiles.d rros-cpu.conf — Pi3B idled at
  600 MHz under ondemand, doubling launch latency). earlyoom guards the 1 GB RAM. The compositor
  render loop backs off to ~4 Hz when idle (was a fixed 60 Hz timer; `last_damage` tracks damage
  AND input so interactions stay at 60 Hz, with input events triggering render_kms directly).
  Slow-boot services masked: NetworkManager-wait-online, console-setup, e2scrub_reap.
- VNC screen sharing: built-in RFB 3.8 server in rros-compositor (`--vnc[=PORT]` or `RROS_VNC` env),
  enabled at :5900 via the vnc.conf drop-in. No auth yet — LAN use only. Frame capture uses
  glReadPixels on the bound FBO (renderer.copy_framebuffer needs PBO/GLES3, absent on vc4's GLES2)
  and only runs on damage or a new client, ~3 fps max (VNC_MIN_INTERVAL 300ms). Pixels are
  R,G,B,A memory order (declared shifts 0/8/16 in ServerInit). Works with macOS Screen Sharing
  (`open vnc://<pi-host>:5900`). Remote pointer/key input injects via the seat.
  Client-to-server messages use standard RFB numbering (2=SetEncodings, 3=FramebufferUpdateRequest,
  4=KeyEvent, 5=PointerEvent, 6=ClientCutText; SetPixelFormat is 3 pad + 16-byte pixfmt) — an early
  version used shifted numbering that only tools/pi-bench.py spoke.
  IMPORTANT for testing: captures only happen while a client is connected. pi-bench.py connects
  per command and disconnects, so between commands the published frame goes stale — `screenshot`
  used to return an old buffer and misreport what was on the physical screen. Fix: `vnc_dirty`
  marks frames skipped by the throttle and forces one render+capture on the next quiet tick; a
  client connect sends `VncEvent::ClientConnected` through input_tx (wakes the loop, marks dirty,
  forces a capture); and a client's first FramebufferUpdateRequest waits ~600ms for a frame whose
  seq postdates its connect. Verify on the physical display (pi-run-kms.sh screenshot or eyes)
  before trusting "nothing changed" from a VNC shot.
- Flashing the image: Raspberry Pi Imager or `dd` in Terminal both work; raw SD-card
  writes may require Full Disk Access on macOS.

## Decisions
- Slint has no built-in wlr-layer-shell. Shell surfaces are ordinary xdg toplevels that the
  compositor recognises by app ID (`org.rros.*`) and places itself.
- New system libraries needed at build time go in `tools/Dockerfile`.
- Browser: Chromium (from archive.raspberrypi.com) — user picked it after both were measured on the Pi 3B:
  ~7.6 s warm start (13.3 s cold) vs Firefox ~15 s warm (22 s first run); Chromium also leaves ~100 MB more
  memory free. Runs natively on Wayland with no extra flags.
- Chromium's GNOME-keyring unlock prompt (caused by autologin) is disabled on the test Pi with
  `/etc/chromium.d/90-rros-password-store` (`--password-store=basic`; saved passwords are not encrypted).
- Shell surfaces: all rros-shell windows use app ID `org.rros.Shell` (Slint's app ID is per process) and the
  compositor picks the role by title: `rros-panel` (full width, bottom edge, height from xdg max_size) or
  `rros-launcher` (fills the area above the panel). Shell windows stay stacked above apps and are excluded from
  the taskbar list and IPC commands. Slint resizes itself back to its preferred size after mapping, so the
  compositor re-sends the configure when the committed size differs (bounded by `MAX_FIXUPS`).
- Clicking the panel does not move keyboard focus, so taskbar `toggle` can tell which app is active.
- `~/.config/rros/settings.conf` is shared with the Control Center. `rros-shell` preserves unknown keys and reads
  `taskbar_height` (`0` = automatic), `taskbar_text_scale` and `taskbar_style` (`0` flat / `1` raised 3D) when the
  shell starts. The 3D look is border + 1px edge rectangles only — no gradients, drop-shadows or hover repaints —
  so it costs nothing per frame; brushes are `Theme.bevel-hi`/`bevel-lo` in theme.slint.
- Control Center app files ship in `image/files/usr/local/lib/rros-control-center/` (Slint UI + Python; the
  Slint venv is built in inner-build.sh). The Displays panel's resolution helper `apply-display-mode` is
  installed alongside, and `firstboot-setup` writes `/etc/sudoers.d/rros-display-mode` (NOPASSWD, autologin
  user only) — the same rule `rros-cc-update/install.sh` writes on live systems.
- Launcher reads `.desktop` files (skips NoDisplay/Hidden/OnlyShowIn) and PNG icons only (no SVG renderer, to
  save memory). `rros-shell --open-launcher` opens it on start, used for screenshot tests.
- Taskbar entries are icon-only, grouped by app (one icon per app, indicator bar under running apps). Right-click
  opens the shared popup in mode 2 (Maximize/Unmaximize + Minimize/Restore + Close + Pin/Unpin); the launcher
  offers Pin/Unpin the same way. Pins persist as `taskbar_pins` (comma-separated desktop IDs) in `settings.conf`;
  pinned-not-running apps stay as launchable icons. `taskbar_fallback_icon` (0-4: window/terminal/globe/document/gear,
  drawn in `crates/rros-shell/src/icons.rs`) is the icon for app IDs matching no .desktop file; apps are matched
  against a shared `AppIndex` (built on a background thread at shell start, also used by the launcher) by desktop ID,
  case-insensitive ID, then `StartupWMClass`. In-place edits to a `.desktop` file need a shell restart; the index
  only watches directory mtimes.
- Perf rules the shell relies on: `role()` must stay allocation-free (it runs per commit/frame/input event);
  `publish_windows` early-exits on an unchanged window hash before building the list; the shell ignores window-list
  updates where only titles changed (icon taskbar doesn't use them); the taskbar model is a persistent
  `VecModel<TaskItem>` updated with `set_row_data`; `Image::load_from_path` already goes through Slint's icon
  cache, so don't add a second one. The popup's position is set with `popup-x <px>` (centre x, output pixels —
  assumes panel scale factor 1; -1 = default right edge, -2 = park off-screen).
- The shared popup is never `hide()`n — that destroys the Wayland surface and costs ~2 s to recreate on the
  Pi 3B. Instead `popup-x -2` parks it (compositor maps it off-screen at `y = -(h+200)`; it stays in
  `space.elements` so commits still reach `arrange_toplevel`), and re-shows are instant. Outside-dismiss has two
  halves: the compositor sends a `D` line over the IPC socket when a press lands on an app surface or bare
  desktop (shell surfaces are excluded — clicks there are the shell's own business), and a background TouchArea
  in `panel.slint` covers the empty stretch so presses on the panel's own dead space close it too. Both end in
  the shell's `close_popup`. Keep `RefCell` borrows out of `if let` scrutinees that call `rebuild_tasks` —
  a held `borrow()` + `borrow_mut()` panics and kills the shell (looked like "the taskbar was deleted").
- IPC can be exercised on the Pi with `tools/pi-ipc-test.py` while the compositor runs.
- Shell windows use Slint `no-frame: true`; ordinary apps draw their own title bars (no xdg-decoration yet).
- Wallpaper is a gradient drawn by the compositor from a 1x256 texture (`render.rs`), not a client surface, to
  save memory. Render order is built by hand in `output_elements`: cursor, windows, wallpaper.
- Test a normal app inside the compositor on the Pi with e.g.
  `sudo sh tools/pi-run-kms.sh 14 "/usr/local/bin/rros-shell & sleep 3; GDK_BACKEND=wayland lxterminal"`.
- Target is arm64 (matches the test Pi). 32-bit armhf cross-build was tried and works but is not used.
- Pi 3B GPU (VC4) is OpenGL ES 2.0 only: always request GLES (2, 0) contexts, never Smithay's default (3, 0).
- `slint::set_xdg_app_id` must be called after the first component is created.
- Clients only get GPU rendering if the compositor offers linux-dmabuf with feedback (KMS backend does; the
  nested backend is shm-only, so clients fall back to software GL and use far more memory).
- Memory on the Pi under the KMS backend: rros-shell ~103 MB RSS (40 MB private; ~121/60 MB with the launcher
  open), rros-compositor ~82 MB RSS
  (21 MB private), idle CPU ~1%. Shell still needs trimming (renderer choice, client-side decorations).

## Image build
- `tools/build-image.sh` downloads+verifies `2026-12-09-raspios-trixie-arm64-lite.img.xz` (cached in
  `dist/cache`), then runs `image/inner-build.sh` in a privileged container: grows the image to 5 GB, loop-mounts
  it (offset mounts — no partscan needed), chroot-installs `image/packages.txt`, copies `image/files/` in, and
  writes `dist/rustypios-<date>-arm64.img.xz` (~1.1 GB). `SKIP_BUILD=1` skips the rust rebuild.
- The base image keeps its stock first-boot machinery: `rpi-resize` expands rootfs to fill the SD card,
  `rpi-swap` provides zram swap, cloud-init applies Raspberry Pi Imager customization (user/wifi/hostname/ssh),
  and `userconfig.service` shows the create-user wizard on tty8 when no user was configured. Imager customization
  is supported; flash with "Use custom" and pick the .img.xz.
- Session startup: `rros-firstboot.service` (after userconfig + cloud-init) picks the first uid>=1000 user with a
  login shell (fallback: creates locked `rros` user) and writes `rros-session.service.d/user.conf`.
  `rros-session.service` then autologins that user on tty7 as a logind/PAM session (same `systemd-run` pattern as
  pi-run-kms.sh — no greetd dependency) and runs `/usr/local/bin/rros-session`, which execs
  `rros-compositor --kms -c rros-shell`. Restart=on-failure.
- Audio: PulseAudio (`pulseaudio` + `pulseaudio-utils` + `alsa-utils` in packages.txt). `/etc/asound.conf`
  routes ALSA clients through Pulse; `rros-session` runs `pulseaudio --start` per login; `dtparam=audio=on`
  is ensured in inner-build.sh (snd_bcm2835 → headphone + HDMI sinks). The shell polls `pactl` for the
  tray speaker icon/percent and a volume popup (slider/mute/sink picker) — `crates/rros-shell/src/volume.rs`.
- Not in the image yet: XWayland, a real greeter/lock screen, on-screen
  keyboard, multi-output.
