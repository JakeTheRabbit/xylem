#!/bin/sh
set -eu
options=/data/options.json

if [ -f "$options" ] && [ "$(jq -r '.shadow' "$options")" = "false" ]; then
    XYLEM_SHADOW=false
else
    XYLEM_SHADOW=true
fi
RUST_LOG=$(jq -r '.log_level // "info"' "$options" 2>/dev/null || echo "info")
XYLEM_AI_PROVIDER=$(jq -r '.ai_provider // "anthropic"' "$options" 2>/dev/null || echo "anthropic")
XYLEM_AI_MODEL=$(jq -r '.ai_model // ""' "$options" 2>/dev/null || echo "")
XYLEM_AI_BASE_URL=$(jq -r '.ai_base_url // ""' "$options" 2>/dev/null || echo "")
XYLEM_AI_API_KEY=$(jq -r '.ai_api_key // ""' "$options" 2>/dev/null || echo "")
export XYLEM_SHADOW RUST_LOG XYLEM_AI_PROVIDER XYLEM_AI_MODEL XYLEM_AI_BASE_URL XYLEM_AI_API_KEY
echo "Xylem $(cat /etc/xylem-commit 2>/dev/null || echo dev), shadow: $XYLEM_SHADOW, ai: $XYLEM_AI_PROVIDER"

chown -R app /data
exec setpriv --reuid=app --regid=app --init-groups --no-new-privs xylem
