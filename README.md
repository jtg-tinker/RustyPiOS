# RustyPiOS

A lightweight desktop OS for Raspberry Pi — Debian arm64 base, own Wayland
compositor (Smithay), shell and apps in Rust with Slint.

First target is the Pi 3B (1 GB RAM); the same arm64 image should also boot
Pi 4 and Pi 5. Both HDMI and DSI displays are supported.

## Features

- Custom Smithay-based Wayland compositor (`rros-compositor`) with KMS/libinput
  and nested (winit) backends
- Slint desktop shell (`rros-shell`): panel, launcher, settings, on-screen keyboard
- Window management: move/resize/minimize, taskbar, focus-follows-mouse
- Live wallpaper presets, accent theming, dark/light mode propagated to GTK
  and Chromium apps
- WiFi status popup (nmcli/iw), VNC screen sharing with remote input
- Flashable arm64 SD-card image build (`tools/build-image.sh`)

## Build & deploy

See `AGENTS.md` for the full dev workflow: Docker cross-build via
`tools/build.sh`, deploy to a Pi with `tools/deploy.sh <user@pi-host>`,
and image builds with `tools/build-image.sh`.
