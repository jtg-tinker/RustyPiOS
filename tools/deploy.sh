#!/usr/bin/env bash
# Copy ./dist binaries to a Pi over SSH.
# Usage: tools/deploy.sh [user@pi-host] [remote-dir]   (defaults: $RROS_PI or user@pi-host, /usr/local/bin)
# The SSH key defaults to ~/.ssh/id_ed25519_rros; override with RROS_SSH_KEY.
set -euo pipefail
cd "$(dirname "$0")/.."

HOST=${1:-${RROS_PI:-user@pi-host}}
DIR=${2:-rros/bin}
OPTS=(-i "${RROS_SSH_KEY:-$HOME/.ssh/id_ed25519_rros}" -o IdentitiesOnly=yes)
ssh "${OPTS[@]}" "$HOST" "mkdir -p '$DIR'"
scp "${OPTS[@]}" dist/rros-* "$HOST:$DIR/"
