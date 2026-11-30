#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [[ $# -ne 1 || ! -f "$1" ]]; then
    echo "Usage: $0 PATH_TO_LOCAL_GGUF" >&2
    exit 2
fi
model_path="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
cli="${STANBEYOND_LLAMA_CLI:-$repo_root/target/llama.cpp-build/bin/llama-cli}"
if [[ ! -x "$cli" ]]; then
    echo "llama-cli not found or not executable: $cli" >&2
    echo "Build it with scripts/build-cpu-runtime.sh or set STANBEYOND_LLAMA_CLI." >&2
    exit 2
fi

cd "$repo_root"
STANBEYOND_LLAMA_CLI="$cli" \
STANBEYOND_SMOKE_MODEL="$model_path" \
    cargo test --locked gui::inference_smoke_tests::generation_smoke_updates_gui_output_state_when_configured -- --exact --nocapture
