#!/usr/bin/env bash
# Verify the experimental-pillar llama.cpp flags wired in src/inference.rs
# against the pinned llama.cpp v1.1.0 CLI README
# (tools/cli/README.md at v1.1.0, read 2026-12-05). This is a static
# spelling check only: it proves the flag names match the pinned
# version's documented names, not that any model loads or runs on the
# N4000. Run from the repository root: bash scripts/verify-pillar-flags.sh
set -euo pipefail
repo_root="$(cd "$(dirname "$0")/.." && pwd)"
source_file="$repo_root/src/inference.rs"
failures=0

check_present() {
    local flag="$1"
    local pillar="$2"
    if grep -Fq "\"$flag\"" "$source_file"; then
        echo "ok: $flag ($pillar)"
    else
        echo "MISSING: $flag ($pillar) not found in src/inference.rs" >&2
        failures=$((failures + 1))
    fi
}

check_absent_arg() {
    local flag="$1"
    local reason="$2"
    if grep -Fq ".arg(\"$flag\")" "$source_file"; then
        echo "FORBIDDEN: $flag is passed to llama-cli ($reason)" >&2
        failures=$((failures + 1))
    else
        echo "ok: $flag is never passed as a CLI argument ($reason)"
    fi
}

# P16/P14/P15 — speculative decoding (verified v1.1.0 names; the old
# --draft-model / --draft-max / --draft-min were removed upstream).
check_present "--spec-type" "P16/P14/P15 speculative type"
check_present "--spec-draft-model" "P14/P15 draft model"
check_present "--spec-draft-n-max" "P14/P15 draft tokens"
check_present "--spec-draft-type-k" "P14 draft KV cache type K"
check_present "--spec-draft-type-v" "P14 draft KV cache type V"
# P18 — grammar-constrained decoding.
check_present "--grammar-file" "P18 grammar file"
# P04 — Direct I/O layer streaming.
check_present "--load-mode" "P04 load mode (dio)"
# P20 — activation steering.
check_present "--control-vector" "P20 control vector"
check_present "--control-vector-scaled" "P20 scaled control vector"
# P25 — static hot/cold mixed precision.
check_present "--override-tensor" "P25 tensor buffer override"
# P31 — MoE expert placement.
check_present "--cpu-moe" "P31 CPU MoE"
check_present "--n-cpu-moe" "P31 CPU MoE layers"
check_present "--moe-cache-mib" "P31 MoE cache size"
check_present "--moe-cache-cpu-share" "P31 MoE cache CPU share"
# P39 — LoRA adapters.
check_present "--lora" "P39 LoRA adapter"
check_present "--lora-scaled" "P39 scaled LoRA adapter"
# P41 — paired wired RPC workers.
check_present "--rpc" "P41 RPC workers"
# P28 — Flash attention was already present from the GUI-controls round.
check_present "-fa" "P28 flash attention (already present)"

# Forbidden: llama-server-only flags must never reach llama-cli, and the
# removed draft flags must never be used.
check_absent_arg "--cache-reuse" "llama-server-only; see docs/EXPERIMENTAL_PILLARS.md"
check_absent_arg "--slot-save-path" "llama-server-only; see docs/EXPERIMENTAL_PILLARS.md"
check_absent_arg "--draft-model" "removed in v1.1.0; use --spec-draft-model"
check_absent_arg "--draft-max" "removed in v1.1.0; use --spec-draft-n-max"
check_absent_arg "--draft-min" "removed in v1.1.0; use --spec-draft-n-min"
check_absent_arg "--direct-io" "removed in favour of --load-mode dio"
check_absent_arg "--lazy-mode" "not paired with dio: lazy mode requires mmap and dio takes precedence over mmap"

# The pillar retry must strip every pillar flag: each flag in the
# PILLAR_FLAGS list must also be recognised by the retry detector.
if grep -Fq "const PILLAR_FLAGS" "$source_file" \
    && grep -Fq "fn backend_rejected_pillar_flag" "$source_file"; then
    echo "ok: pillar-flag retry detector is present"
else
    echo "MISSING: pillar-flag retry detector (PILLAR_FLAGS / backend_rejected_pillar_flag)" >&2
    failures=$((failures + 1))
fi

if [[ "$failures" -gt 0 ]]; then
    echo "verify-pillar-flags.sh: $failures check(s) failed." >&2
    exit 1
fi
echo "verify-pillar-flags.sh: all pillar flag checks passed."
