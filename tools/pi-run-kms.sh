#!/bin/sh
# Runs ON THE PI: starts rros-compositor directly on the screen (VT 8) for a few seconds,
# captures /tmp/rros-kms.png, then returns to the desktop on VT 7. Log: /tmp/rros-comp.log
# usage: pi-run-kms.sh <seconds> [client command]   (run via sudo on the Pi)
SECS=${1:-12}; CLIENT=${2:-/usr/local/bin/rros-shell}
USER_NAME=${SUDO_USER:?run this script with sudo}
sudo systemctl stop rros-test 2>/dev/null; sudo rm -f /tmp/rros-comp.log /tmp/rros-kms.png
sudo chvt 8; sleep 1
sudo systemd-run --quiet --unit=rros-test --collect -p PAMName=login -p User=$USER_NAME -p TTYPath=/dev/tty8 -p StandardInput=tty -p StandardOutput=file:/tmp/rros-comp.log -p StandardError=file:/tmp/rros-comp.log -p UtmpIdentifier=tty8 -p UtmpMode=user -E XDG_SESSION_TYPE=wayland -E XDG_SEAT=seat0 -E NO_COLOR=1 -E RROS_LINEAR_SCANOUT=1 /usr/local/bin/rros-compositor --kms -c "$CLIENT"
sleep "$SECS"
echo "service: $(systemctl is-active rros-test)"
for n in rros-compositor rros-shell; do P=$(pgrep -x $n | head -1); echo "$n pid=$P $( [ -n "$P" ] && grep -E "VmRSS|RssAnon" /proc/$P/status | tr "\n" " ")"; done
top -bn2 -d 3 -w 120 | grep -E "rros" | tail -2
sudo ffmpeg -loglevel error -y -device /dev/dri/card0 -f kmsgrab -i - -vf hwdownload,format=bgra -frames:v 1 /tmp/rros-kms.png 2>&1 | tail -2
sudo systemctl stop rros-test 2>/dev/null; sudo chvt 7
sudo chmod 644 /tmp/rros-kms.png /tmp/rros-comp.log 2>/dev/null
grep -vE "XKB-542|extensions:|Compose|add_keyboard" /tmp/rros-comp.log | sed "s/\x1b\[[0-9;]*m//g" | cut -c1-200 | tail -${LOGLINES:-18}
