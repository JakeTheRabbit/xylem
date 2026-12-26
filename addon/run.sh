#!/bin/sh
set -eu
options=/data/options.json

if [ -f "$options" ] && [ "$(jq -r '.shadow' "$options")" = "false" ]; then
    XYLEM_SHADOW=false
else
    XYLEM_SHADOW=true
fi
RUST_LOG=$(jq -r '.log_level // "info"' "$options" 2>/dev/null || echo "info")
export XYLEM_SHADOW RUST_LOG
echo "Xylem $(cat /etc/xylem-commit 2>/dev/null || echo dev), shadow: $XYLEM_SHADOW"

chown -R app /data
exec setpriv --reuid=app --regid=app --init-groups --no-new-privs xylem
