#!/usr/bin/env bash
# Build all crates for Linux arm64 (the Pi) inside the build container.
# Output binaries land in ./dist. Extra args are passed to `cargo build`.
set -euo pipefail
cd "$(dirname "$0")/.."

IMAGE=rros-build
docker build -q -t "$IMAGE" -f tools/Dockerfile . >/dev/null

docker run --rm \
    -v "$PWD":/src \
    -v rros-target:/target \
    -v rros-cargo-registry:/opt/cargo/registry \
    "$IMAGE" \
    bash -c 'cargo build --release "$@" && mkdir -p dist && \
        find /target/release -maxdepth 1 -type f -perm -u+x -name "rros-*" -exec cp {} dist/ \;' _ "$@"

ls -lh dist
