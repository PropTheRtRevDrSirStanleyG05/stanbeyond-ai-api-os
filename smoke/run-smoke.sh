#!/usr/bin/env bash
# Pillar smoke runs — STANBEYOND AI API OS, Round 3 Stream 3.
# Host correctness smoke tests ONLY. Timings are host timings (this VM,
# under CPU contention from a sibling build) and say nothing about N4000
# speed. llama-cli v1.1.0 needs --single-turn or it drops into interactive
# chat mode and waits on stdin (proven 2026-12-05: first baseline run hung
# at the "> " prompt without it; the app already passes --single-turn).
set -u
cd "$(dirname "$0")/.."
CLI="config/includes.chroot/usr/local/bin/llama-cli"
MODEL="models/Qwen3-0.6B-Q8_0.gguf"
OUT="smoke/results"
mkdir -p "$OUT"
PROMPT="The capital of France is"
NGPROMPT="one two three four five six seven eight one two three four five six seven eight one two three"

run() { # run <name> <extra args...>
    local name="$1"; shift
    local start end
    start=$(date +%s.%N)
    "$CLI" -m "$MODEL" -p "${PROMPT_OVERRIDE:-$PROMPT}" -n 16 -t 4 --temp 0 -c 2048 \
        --single-turn --no-display-prompt -s 42 "$@" \
        >"$OUT/$name.stdout" 2>"$OUT/$name.stderr"
    local rc=$?
    end=$(date +%s.%N)
    echo "[$name] exit=$rc wall_s=$(awk -v s="$start" -v e="$end" 'BEGIN {printf "%.1f", e-s}')"
    echo "[$name] perf: $(grep -o 'llama_perf.*' "$OUT/$name.stderr" | tail -1)"
    echo "[$name] output: $(tr '\n' ' ' < "$OUT/$name.stdout" | sed 's/  */ /g')"
}

run baseline
run ngram --spec-type ngram-simple
PROMPT_OVERRIDE="Answer yes or no: Is the sky blue?" run grammar --grammar-file smoke/yes-no.gbnf
run dio --load-mode dio
run draft-self --spec-type draft-simple --spec-draft-model "$MODEL" --spec-draft-n-max 8 --spec-draft-type-k q4_0 --spec-draft-type-v q4_0
# ngram with a repetitive prompt so the n-gram table actually has hits
start=$(date +%s.%N)
"$CLI" -m "$MODEL" -p "$NGPROMPT" -n 32 -t 4 --temp 0 -c 2048 --single-turn --no-display-prompt -s 42 \
    --spec-type ngram-simple >"$OUT/ngram-repeat.stdout" 2>"$OUT/ngram-repeat.stderr"
rc=$?
end=$(date +%s.%N)
echo "[ngram-repeat] exit=$rc wall_s=$(awk -v s="$start" -v e="$end" 'BEGIN {printf "%.1f", e-s}')"
echo "[ngram-repeat] output: $(tr '\n' ' ' < "$OUT/ngram-repeat.stdout" | sed 's/  */ /g')"
echo "SMOKE DONE"
