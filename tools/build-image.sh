#!/usr/bin/env bash
# Build a flashable RaspberryRustOS SD-card image for arm64.
# Downloads/verifies the Raspberry Pi OS Lite base, then customizes it inside a
# privileged container (loop-mount + chroot). Output: dist/raspberryrustos-*.img.xz
#
# Requires: Docker (via Colima), dist/rros-compositor and dist/rros-shell
# (run tools/build.sh first; this script does it for you unless SKIP_BUILD=1).
set -euo pipefail
cd "$(dirname "$0")/.."

CACHE=dist/cache
BASE_URL=https://downloads.raspberrypi.com/raspios_lite_arm64/images/raspios_lite_arm64-2026-12-09
BASE_FILE=2026-12-09-raspios-trixie-arm64-lite.img.xz

mkdir -p "$CACHE"
if [ ! -f "$CACHE/$BASE_FILE" ]; then
    echo ">> downloading base image"
    curl -fsSL -o "$CACHE/$BASE_FILE" "$BASE_URL/$BASE_FILE"
    curl -fsSL -o "$CACHE/$BASE_FILE.sha256" "$BASE_URL/$BASE_FILE.sha256"
fi
echo ">> verifying base image checksum"
(cd "$CACHE" && shasum -a 256 -c "$BASE_FILE.sha256")

if [ "${SKIP_BUILD:-0}" != 1 ]; then
    tools/build.sh
fi
for b in dist/rros-compositor dist/rros-shell; do
    [ -x "$b" ] || { echo "missing $b"; exit 1; }
done

docker run --rm --privileged \
    -v "$PWD":/src \
    -v "$PWD/dist":/dist \
    debian:trixie bash /src/image/inner-build.sh
