#!/usr/bin/env bash
# Cluster mock-peer E2E harness (host only; proves routing logic,
# NOTHING about a real phone/USB/ADB — see docs/USB_CLUSTERING.md §7).
#
# Topology, exactly the design contract's mock mode:
#   local runner   seedcore-lab --serve 127.0.0.1:8765
#   mock node      seedcore-lab --serve 127.0.0.1:18765   (labelled mock)
#   appliance API  stanbeyond-ai-appliance --api 7870
#                  STANBEYOND_CLUSTER_NODE_URL=http://127.0.0.1:18765
#
# Assertions (real curl output printed per assertion):
#   1. standalone baseline: no node configured -> /v1/cluster says
#      standalone; generation-capable chat routed_to local.
#   2. cluster routing: mock node up -> /v1/cluster labels it mock;
#      generation-capable chat routed_to cluster + orion_synthexis
#      tier attribution present.
#   3. pseudo stays local: orion-synthexis-pseudo routed_to local
#      even with a healthy node.
#   4. node killed -> one local fallback, fallback:true, one answer.
#   5. both down -> honest 503, no fabricated answer.
#
# Prerequisites: built appliance + synthexis binaries. Overrides:
#   SYNTHEXIS_BINARY, SYNTHEXIS_CHECKPOINT (as in run-synthexis-smoke.sh)
#   APPLIANCE_BINARY (default target/release, then target/debug)
#   CLUSTER_MOCK_LOCAL_PORT / CLUSTER_MOCK_NODE_PORT /
#   CLUSTER_MOCK_API_PORT (defaults are the contract ports 8765/18765/7870;
#   override only to dodge a busy host port — the run is then off-contract
#   port-wise and says so).
set -uo pipefail
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
binary="${SYNTHEXIS_BINARY:-$repo_root/local/synthexis/seedcore-lab}"
checkpoint="${SYNTHEXIS_CHECKPOINT:-$repo_root/local/synthexis/keimkern-scaled.ckpt}"
appliance="${APPLIANCE_BINARY:-}"
if [[ -z "$appliance" ]]; then
    for cand in "$repo_root/target/release/stanbeyond-ai-appliance" \
                "$repo_root/target/debug/stanbeyond-ai-appliance"; do
        [[ -x "$cand" ]] && { appliance="$cand"; break; }
    done
fi
local_port="${CLUSTER_MOCK_LOCAL_PORT:-8765}"
node_port="${CLUSTER_MOCK_NODE_PORT:-18765}"
api_port="${CLUSTER_MOCK_API_PORT:-7870}"
api="http://127.0.0.1:$api_port"

for f in "$binary" "$checkpoint"; do
    if [[ ! -f "$f" ]]; then
        echo "Missing $f — run scripts/stage-synthexis-runner.sh first" >&2
        echo "(or set SYNTHEXIS_BINARY / SYNTHEXIS_CHECKPOINT)." >&2
        exit 2
    fi
done
if [[ -z "$appliance" || ! -x "$appliance" ]]; then
    echo "Missing appliance binary — cargo build first (or set APPLIANCE_BINARY)." >&2
    exit 2
fi
command -v curl >/dev/null || { echo "curl is required" >&2; exit 2; }
if [[ "$local_port/$node_port/$api_port" != "8765/18765/7870" ]]; then
    echo "NOTE: non-contract ports $local_port/$node_port/$api_port (host dodge)."
fi
echo "MOCK MODE: node is a second seedcore-lab on this host, labelled mock."
echo "This proves routing/fallback/attribution only — not a real device."

# Refuse to run against strangers already on our ports.
port_busy() { (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null; }
for p in "$local_port" "$node_port" "$api_port"; do
    if port_busy "$p"; then
        echo "Port $p already in use; refusing to test against an unknown process." >&2
        exit 2
    fi
done

work="$(mktemp -d)"
pids=()
cleanup() {
    local pid
    for pid in "${pids[@]:-}"; do
        [[ -n "$pid" ]] && kill "$pid" 2>/dev/null || true
    done
    for pid in "${pids[@]:-}"; do
        [[ -n "$pid" ]] && wait "$pid" 2>/dev/null || true
    done
    rm -rf "$work"
}
trap cleanup EXIT

pass=0 fail=0
check() { # check <name> <ok:0/1> <evidence>
    if [[ "$2" -eq 0 ]]; then
        echo "PASS: $1"; pass=$((pass + 1))
    else
        echo "FAIL: $1"; fail=$((fail + 1))
    fi
    echo "  evidence: $3"
}
has() { grep -Eq "$1" <<<"$2"; } # has <extended-regex> <body>

wait_health() { # wait_health <port> <pid> <name>
    local i
    for i in $(seq 1 100); do
        curl -sf "http://127.0.0.1:$1/health" >/dev/null 2>&1 && return 0
        kill -0 "$2" 2>/dev/null || { echo "$3 exited during startup:" >&2; return 1; }
        sleep 0.2
    done
    echo "$3 did not become healthy on port $1" >&2
    return 1
}
start_runner() { # start_runner <port> <name>; echoes pid
    mkdir -p "$work/lib-$2"
    "$binary" --serve "127.0.0.1:$1" --checkpoint "$checkpoint" \
        --library "$work/lib-$2" >"$work/$2.log" 2>&1 &
    echo $!
}
start_appliance() { # start_appliance <with-node:0/1>; echoes pid
    if [[ "$1" -eq 1 ]]; then
        STANBEYOND_SYNTHEXIS_URL="http://127.0.0.1:$local_port" \
        STANBEYOND_CLUSTER_NODE_URL="http://127.0.0.1:$node_port" \
            "$appliance" --api "$api_port" >"$work/appliance.log" 2>&1 &
    else
        STANBEYOND_SYNTHEXIS_URL="http://127.0.0.1:$local_port" \
            env -u STANBEYOND_CLUSTER_NODE_URL \
            "$appliance" --api "$api_port" >"$work/appliance.log" 2>&1 &
    fi
    echo $!
}
chat() { # chat <model> <prompt>; sets BODY and CODE
    local out
    out="$(curl -s -w $'\n%{http_code}' -X POST "$api/v1/chat/completions" \
        -H 'Content-Type: application/json' --max-time 120 \
        -d "{\"model\":\"$1\",\"messages\":[{\"role\":\"user\",\"content\":\"$2\"}],\"max_tokens\":16}")"
    CODE="${out##*$'\n'}"; BODY="${out%$'\n'*}"
}
GEN_PROMPT="Write a short original story opening about a lighthouse keeper who finds a door in the sea."
routed() { has "\"routed_to\"[[:space:]]*:[[:space:]]*\"$1\"" "$BODY"; }

# --- Phase 1: standalone baseline (no node process, no env) ---------
local_pid="$(start_runner "$local_port" local)"; pids+=("$local_pid")
wait_health "$local_port" "$local_pid" "local runner" || { cat "$work/local.log" >&2; exit 1; }
api_pid="$(start_appliance 0)"; pids+=("$api_pid")
wait_health "$api_port" "$api_pid" "appliance API" || { cat "$work/appliance.log" >&2; exit 1; }

body="$(curl -s "$api/v1/cluster")"; echo "GET /v1/cluster (standalone): $body"
has '"standalone"' "$body"; check "standalone: /v1/cluster reports standalone" $? "$body"
chat "orion-synthexis" "$GEN_PROMPT"; echo "chat (standalone): HTTP $CODE $BODY"
ok=1; [[ "$CODE" == 200 ]] && routed local && has '"orion_synthexis"' "$BODY" && ok=0
check "standalone: generation-capable chat routed_to local + tier attribution" $ok "HTTP $CODE"

# --- Phase 2: mock node up, appliance restarted with mock env -------
kill "$api_pid" 2>/dev/null; wait "$api_pid" 2>/dev/null
node_pid="$(start_runner "$node_port" node)"; pids+=("$node_pid")
wait_health "$node_port" "$node_pid" "mock node runner" || { cat "$work/node.log" >&2; exit 1; }
api_pid="$(start_appliance 1)"; pids+=("$api_pid")
wait_health "$api_port" "$api_pid" "appliance API (mock mode)" || { cat "$work/appliance.log" >&2; exit 1; }

# Node health may be polled in the background; give /v1/cluster a
# bounded window to flip to cluster/mock before asserting.
body=""
for _ in $(seq 1 50); do
    body="$(curl -s "$api/v1/cluster")"
    has '"cluster"' "$body" && has 'mock' "$body" && break
    sleep 0.2
done
echo "GET /v1/cluster (mock node): $body"
ok=1; has '"cluster"' "$body" && has 'mock' "$body" && ok=0
check "cluster: /v1/cluster reports cluster node labelled mock" $ok "$body"

chat "orion-synthexis" "$GEN_PROMPT"; echo "chat (cluster): HTTP $CODE $BODY"
ok=1; [[ "$CODE" == 200 ]] && routed cluster && has '"orion_synthexis"' "$BODY" \
    && has '"tier"[[:space:]]*:' "$BODY" && ok=0
check "cluster: generation-capable chat routed_to cluster + tier attribution" $ok "HTTP $CODE"

# --- Phase 3: pseudo stays local ------------------------------------
chat "orion-synthexis-pseudo" "15% of 200"; echo "chat (pseudo): HTTP $CODE $BODY"
ok=1; [[ "$CODE" == 200 ]] && routed local && has '"orion_synthexis"' "$BODY" && ok=0
check "pseudo: orion-synthexis-pseudo stays local with healthy node" $ok "HTTP $CODE"

# --- Phase 4: node killed -> one local fallback ---------------------
kill "$node_pid" 2>/dev/null; wait "$node_pid" 2>/dev/null
chat "orion-synthexis" "$GEN_PROMPT"; echo "chat (node killed): HTTP $CODE $BODY"
ok=1; [[ "$CODE" == 200 ]] && routed local \
    && has '"fallback"[[:space:]]*:[[:space:]]*true' "$BODY" && ok=0
check "fallback: node killed -> local answer with fallback:true" $ok "HTTP $CODE"

# --- Phase 5: both down -> honest 503 -------------------------------
kill "$local_pid" 2>/dev/null; wait "$local_pid" 2>/dev/null
chat "orion-synthexis" "$GEN_PROMPT"; echo "chat (both down): HTTP $CODE $BODY"
ok=1; [[ "$CODE" == 503 ]] && ! has '"choices"' "$BODY" && ok=0
check "both down: honest 503, no fabricated answer" $ok "HTTP $CODE"

echo "cluster-mock-peer: $pass passed, $fail failed"
[[ "$fail" -eq 0 ]]
