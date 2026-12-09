#!/usr/bin/env bash
# Copy ./dist binaries to a Pi over SSH.
# Usage: tools/deploy.sh user@pi-host [remote-dir]   (default remote dir: /usr/local/bin)
set -euo pipefail
cd "$(dirname "$0")/.."

HOST=${1:?usage: tools/deploy.sh user@pi-host [remote-dir]}
DIR=${2:-rros/bin}
ssh "$HOST" "mkdir -p '$DIR'"
scp dist/rros-* "$HOST:$DIR/"
