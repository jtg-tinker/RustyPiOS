# RaspberryRustOS

Lightweight Raspberry Pi desktop OS: Debian arm64 base, own Wayland compositor (Smithay),
shell and apps in Rust with Slint. First target is the Pi 3B (1 GB RAM); one arm64 image
should also boot Pi 4 and Pi 5. Displays: both HDMI and DSI must work.

## Layout
- `crates/rros-compositor` - Wayland compositor (Smithay; Linux only, stub on macOS)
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
- Lint: `cargo clippy --workspace -- -D warnings`, `cargo fmt --check`
- Linux arm64 build (for the Pi): `tools/build.sh` -> binaries in `dist/`
- Deploy to a Pi: `tools/deploy.sh user@pi-host`

## Decisions
- Slint has no built-in wlr-layer-shell. Shell surfaces are ordinary xdg toplevels that the
  compositor recognises by app ID (`org.rros.*`) and places itself.
- New system libraries needed at build time go in `tools/Dockerfile`.
