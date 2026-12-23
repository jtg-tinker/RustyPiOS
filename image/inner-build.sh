#!/usr/bin/env bash
# Runs INSIDE a privileged debian:trixie container (see tools/build-image.sh).
# Customizes the Raspberry Pi OS Lite base image into a RustyPiOS image:
# grows it, loop-mounts root+ boot, chroot-installs packages, installs the rros
# binaries + session/autologin units, then compresses the result to /dist.
set -euo pipefail

SRC=/src
DIST=/dist
CACHE="$DIST/cache"
BASE_XZ=$(ls "$CACHE"/*-raspios-*-arm64-lite.img.xz | head -1)
BASE_NAME=$(basename "$BASE_XZ" .img.xz)
WORK=/tmp/rros.img
IMG_SIZE=5G
MNT=/r

apt-get update -qq
apt-get install -y -qq --no-install-recommends xz-utils fdisk e2fsprogs >/dev/null

echo ">> decompressing $BASE_NAME"
xz -dc "$BASE_XZ" > "$WORK"

echo ">> growing image to $IMG_SIZE"
truncate -s "$IMG_SIZE" "$WORK"
echo ',+,' | sfdisk -N 2 --no-reread "$WORK" >/dev/null

# Loop-mount partition 2 (root) at an offset — the container kernel has loop.
P2_START=$(sfdisk -d "$WORK" | awk '/img2/ {print $4}' | tr -d ,)
P1_START=$(sfdisk -d "$WORK" | awk '/img1/ {print $4}' | tr -d ,)
ROOT_LOOP=$(losetup -f --show -o $((P2_START * 512)) "$WORK")
BOOT_LOOP=$(losetup -f --show -o $((P1_START * 512)) "$WORK")

cleanup() {
    set +e
    umount "$MNT/boot/firmware" "$MNT/dev/pts" "$MNT/dev" "$MNT/proc" "$MNT/sys" "$MNT" 2>/dev/null
    losetup -d "$ROOT_LOOP" "$BOOT_LOOP" 2>/dev/null
}
trap cleanup EXIT

mkdir -p "$MNT"
mount "$ROOT_LOOP" "$MNT"
resize2fs "$ROOT_LOOP"
mkdir -p "$MNT/boot/firmware"
mount "$BOOT_LOOP" "$MNT/boot/firmware"

# --- chroot environment -----------------------------------------------------
# If the container isn't running arm64 (e.g. Intel host), register qemu.
if [ "$(uname -m)" != aarch64 ]; then
    apt-get install -y -qq --no-install-recommends qemu-user-static >/dev/null
    mount -t binfmt_misc none /proc/sys/fs/binfmt_misc 2>/dev/null || true
    cp -f /usr/bin/qemu-aarch64-static "$MNT/usr/bin/"
fi

mount --bind /dev "$MNT/dev"
mount --bind /dev/pts "$MNT/dev/pts"
mount --bind /proc "$MNT/proc"
mount --bind /sys "$MNT/sys"
cp -fL /etc/resolv.conf "$MNT/etc/resolv.conf"

# Don't let package postinst hooks start services inside the chroot.
printf '#!/bin/sh\nexit 101\n' > "$MNT/usr/sbin/policy-rc.d"
chmod +x "$MNT/usr/sbin/policy-rc.d"

PACKAGES=$(grep -vE '^\s*(#|$)' "$SRC/image/packages.txt" | tr '\n' ' ')
echo ">> apt install: $PACKAGES"
chroot "$MNT" /usr/bin/env DEBIAN_FRONTEND=noninteractive \
    apt-get update -qq
chroot "$MNT" /usr/bin/env DEBIAN_FRONTEND=noninteractive \
    apt-get install -y --no-install-recommends $PACKAGES

rm -f "$MNT/usr/sbin/policy-rc.d"

# --- install rros -----------------------------------------------------------
install -m 755 "$DIST/rros-compositor" "$DIST/rros-shell" "$MNT/usr/local/bin/"
cp -a "$SRC/image/files/." "$MNT/"
chmod 755 "$MNT/usr/local/bin/rros-session" "$MNT/usr/local/lib/rros/firstboot-setup"

# Control-center venv: Debian doesn't package the Slint Python bindings, so
# the app's only third-party dep (the slint wheel) is installed into a venv
# here at image build time. Matches the layout the app expects on the Pi.
chroot "$MNT" /usr/bin/python3 -m venv /usr/local/lib/rros-control-center/venv
chroot "$MNT" /usr/local/lib/rros-control-center/venv/bin/pip install \
    --no-cache-dir --quiet slint
chmod 755 "$MNT/usr/local/bin/rros-control-center"

# Audio: recent Raspberry Pi OS images already ship dtparam=audio=on, but
# make sure the headphone/HDMI sound cards are enabled regardless.
if ! grep -qE '^[[:space:]]*dtparam=audio=on' "$MNT/boot/firmware/config.txt"; then
    echo 'dtparam=audio=on' >> "$MNT/boot/firmware/config.txt"
fi

mkdir -p "$MNT/etc/systemd/system/multi-user.target.wants"
for u in rros-firstboot rros-session; do
    ln -sf "/etc/systemd/system/$u.service" \
        "$MNT/etc/systemd/system/multi-user.target.wants/$u.service"
done

# --- verify ------------------------------------------------------------------
echo ">> checking dynamic deps of installed binaries"
MISSING=$(chroot "$MNT" sh -c '
    ldd /usr/local/bin/rros-compositor /usr/local/bin/rros-shell \
        | grep "not found"' || true)
if [ -n "$MISSING" ]; then
    echo "MISSING LIBRARIES:"; echo "$MISSING"; exit 1
fi
chroot "$MNT" sh -c 'which chromium lxterminal'

# Reclaim space: package lists and cache aren't needed in the shipped image.
chroot "$MNT" apt-get clean
rm -rf "$MNT"/var/lib/apt/lists/* "$MNT"/var/cache/apt/*.bin 2>/dev/null || true

df -h "$MNT"

echo ">> unmounting and compressing"
umount "$MNT/boot/firmware"
umount "$MNT/dev/pts" "$MNT/dev" "$MNT/proc" "$MNT/sys" "$MNT"
losetup -d "$ROOT_LOOP" "$BOOT_LOOP"
trap - EXIT

OUT="$DIST/rustypios-$(date +%Y%m%d)-arm64.img.xz"
xz -T0 -3 -c "$WORK" > "$OUT"
ls -lh "$OUT"
