# RaspberryRustOS

Lightweight Raspberry Pi desktop OS: Debian arm64 base, own Wayland compositor (Smithay),
shell and apps in Rust with Slint. First target is the Pi 3B (1 GB RAM); one arm64 image
should also boot Pi 4 and Pi 5. Displays: both HDMI and DSI must work.

## Layout
- `crates/rros-compositor` - Wayland compositor (Smithay; Linux only, stub on macOS). Started from
  Smithay's `smallvil` example (MIT, see `LICENSE-smithay.txt`); currently nested (winit) backend only
- `crates/rros-shell` - taskbar/launcher/OSK (Slint)
- `crates/rros-theme` - shared `ui/theme.slint` (dark/light, mouse/touch metrics); other crates
  add `rros_theme::UI_DIR` to their slint-build include paths
- `image/` - OS image build (not started)
- `tools/` - build container, build and deploy scripts

## Dev environment
- Rust via rustup.
- Docker via Colima, Lima, or Docker Desktop.


## Commands
- Native check (UI iteration on a desktop): `cargo build`, `cargo run -p rros-shell`
- Lint: `cargo fmt --check`; clippy must run in the container to cover Linux-only code:
  `docker run --rm -v "$PWD":/src -v rros-target:/target -v rros-cargo-registry:/opt/cargo/registry rros-build cargo clippy --workspace -- -D warnings`
- Linux arm64 build (for the Pi): `tools/build.sh` -> binaries in `dist/`
- Deploy to the Pi: `tools/deploy.sh` (defaults to `user@pi-host`, key `~/.ssh/id_ed25519_rros`,
  remote dir `/usr/local/bin`)
- Run nested on the Pi's existing desktop (labwc) over SSH and screenshot it:
  `export XDG_RUNTIME_DIR=/run/user/1000 WAYLAND_DISPLAY=wayland-0; /usr/local/bin/rros-compositor -c /usr/local/bin/rros-shell`
  then `grim /tmp/shot.png`

## Test Pi
- Pi 3B Rev 1.2, Raspberry Pi OS desktop 64-bit (Debian 13 trixie, arm64), HDMI 1920x1080, passwordless sudo.


## Decisions
- Slint has no built-in wlr-layer-shell. Shell surfaces are ordinary xdg toplevels that the
  compositor recognises by app ID (`org.rros.*`) and places itself.
- New system libraries needed at build time go in `tools/Dockerfile`.
- Target is arm64 (matches the test Pi). 32-bit armhf cross-build was tried and works but is not used.
- Pi 3B GPU (VC4) is OpenGL ES 2.0 only: always request GLES (2, 0) contexts, never Smithay's default (3, 0).
- `slint::set_xdg_app_id` must be called after the first component is created.
- Memory watch: nested on the Pi, rros-shell was ~150 MB RSS (76 MB private) and rros-compositor ~77 MB RSS
  (20 MB private). Shell needs trimming (renderer choice, client-side decorations).
