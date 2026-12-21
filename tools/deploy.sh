#!/usr/bin/env bash
# Deploy ./dist binaries to a Pi running the RaspberryRustOS image and restart
# the desktop session so the new binaries take effect.
# Usage: tools/deploy.sh <user@pi-host> [--no-restart]
#   or set RROS_PI=user@pi-host to make it the default.
# The SSH key defaults to ~/.ssh/id_ed25519_rros; override with RROS_SSH_KEY.
set -euo pipefail
cd "$(dirname "$0")/.."

RESTART=1
ARGS=()
for a in "$@"; do
    case "$a" in
        --no-restart) RESTART=0 ;;
        *) ARGS+=("$a") ;;
    esac
done
HOST=${ARGS[0]:-${RROS_PI:-}}
if [ -z "$HOST" ]; then
    echo "usage: $0 <user@pi-host> [--no-restart]  (or set RROS_PI)" >&2
    exit 1
fi

OPTS=(-i "${RROS_SSH_KEY:-$HOME/.ssh/id_ed25519_rros}" -o IdentitiesOnly=yes)
ssh "${OPTS[@]}" "$HOST" "mkdir -p /tmp/rros-deploy"
scp "${OPTS[@]}" dist/rros-* "$HOST:/tmp/rros-deploy/"
ssh "${OPTS[@]}" "$HOST" "sudo install -m 755 /tmp/rros-deploy/rros-* /usr/local/bin/ && rm -rf /tmp/rros-deploy"

if [ "$RESTART" = 1 ]; then
    ssh "${OPTS[@]}" "$HOST" "sudo systemctl restart rros-session.service"
    echo "deployed and restarted rros-session on $HOST"
else
    echo "deployed to $HOST (session not restarted)"
fi
