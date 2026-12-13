#!/usr/bin/env bash
# Synthexis runner smoke test (host only; says nothing about N4000
# speed). Starts the staged seedcore-lab headless on a scratch
# loopback port with the staged KeimKern core checkpoint and an
# empty library, then checks /health and one pseudo-AI chat turn.
#
# Prerequisite: scripts/stage-synthexis-runner.sh has staged
# local/synthexis/{seedcore-lab,keimkern-scaled.ckpt}.
set -euo pipefail
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
binary="${SYNTHEXIS_BINARY:-$repo_root/local/synthexis/seedcore-lab}"
checkpoint="${SYNTHEXIS_CHECKPOINT:-$repo_root/local/synthexis/keimkern-scaled.ckpt}"
port="${SYNTHEXIS_SMOKE_PORT:-18765}"
for f in "$binary" "$checkpoint"; do
    if [[ ! -f "$f" ]]; then
        echo "Missing $f — run scripts/stage-synthexis-runner.sh first." >&2
        exit 2
    fi
done
library="$(mktemp -d)"
log="$(mktemp)"
"$binary" --serve "127.0.0.1:$port" --checkpoint "$checkpoint" \
    --library "$library" >"$log" 2>&1 &
server_pid=$!
cleanup() {
    kill "$server_pid" 2>/dev/null || true
    rm -rf "$library" "$log"
}
trap cleanup EXIT
for _ in $(seq 1 50); do
    if curl -sf "http://127.0.0.1:$port/health" >/dev/null 2>&1; then
        break
    fi
    if ! kill -0 "$server_pid" 2>/dev/null; then
        echo "seedcore-lab exited during startup:" >&2
        cat "$log" >&2
        exit 1
    fi
    sleep 0.2
done
echo "GET /health:"
curl -sf "http://127.0.0.1:$port/health"
echo
echo "POST /v1/chat/completions (pseudo-AI symbolic query):"
curl -sf -X POST "http://127.0.0.1:$port/v1/chat/completions" \
    -H 'Content-Type: application/json' \
    -d '{"model":"orion-synthexis","messages":[{"role":"user","content":"15% of 200"}],"max_tokens":32}'
echo
echo "SMOKE DONE"
