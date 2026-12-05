# Pillar smoke results — real files, Round 3 Stream 3

Date: 2026-12-05. Host: this VM (AMD EPYC, 4 vCPUs visible, 7.7 GiB RAM).
**Host correctness smoke tests only. Nothing here is an N4000 speed, fit, or
quality claim.** Timings are host timings measured while a sibling build and
a release `cargo test` build were competing for the same 4 CPUs, so they are
pessimistic and noisy; they are recorded only to prove the runs completed.

## Smoke model

- Repo-documented source only: `Qwen/Qwen3-0.6B-GGUF`, file
  `Qwen3-0.6B-Q8_0.gguf`, downloaded 2026-12-05 from
  `https://huggingface.co/Qwen/Qwen3-0.6B-GGUF/resolve/main/Qwen3-0.6B-Q8_0.gguf`
- Size: 639,446,688 bytes (matches the repo's "639 MB" listing)
- SHA-256: `9465e63a22add5354d9bb4b99e90117043c7124007664907259bd16d043bb031`
- Local path in this copy: `models/` (gitignored, never committed)
- Independent header parse + `POST /v1/inspect`: architecture `qwen3`,
  name "Qwen3 0.6B Instruct", 28 blocks, 16 heads / 8 KV heads, embedding
  1024, 310 tensors (113×F32, 197×Q8_0), GGUF v3, data start offset 5,951,136
  (not 4096-aligned), not MoE.

## Runtime binary

- Built here from the repo script: `bash scripts/build-cpu-runtime.sh`
  (started 10:41, generic variant staged 11:11; build killed at ~11:13 while
  on variant 2 of 4 to free CPU for the smoke runs — see below).
- Binary used for every run: `config/includes.chroot/usr/local/bin/llama-cli`
  (generic x86-64/SSE2 build, 18,552,408 bytes).
- `llama-cli --version`: `version: 1.1.0-dev (build 1, commit 1715275)`,
  built with GNU 13.3.0 for Linux x86_64. Pinned commit matches the repo's
  `171527522610996f5f0acf12334e185156ca8f44`.
- **Goldmont / SSE4.2 / Vulkan binaries were NOT produced in this copy.**
  The build script builds generic → sse42 → goldmont → vulkan sequentially;
  only the generic variant finished before the script was stopped. The
  goldmont generation test (f) is therefore **untested**, not failed.
  Re-run `bash scripts/build-cpu-runtime.sh` to completion to get them.

## Invocation note (found by failing first)

`llama-cli` v1.1.0 defaults to interactive chat mode: a first run with
`-p "..." -n 32` (no `--single-turn`) generated one turn and then sat at the
`> ` prompt waiting on stdin forever. The fix is `--single-turn`, which the
app already passes (`src/inference.rs:1306`) — this was a smoke-script
mistake, not an app bug. Every run below used:
`-m <model> -p "<prompt>" -n 16 -t 4 --temp 0 -c 2048 --single-turn
--no-display-prompt -s 42` plus the pillar flags shown.

## Results

| # | Pillar / test | Verdict | Exact command (flags added to the base above) | Prompt | Output (verbatim, generated part) | llama perf line |
|---|---|---|---|---|---|---|
| (a) | P16 n-gram speculative `--spec-type ngram-simple` | **PROVEN** — flag accepted, exit 0, generation completed | `--spec-type ngram-simple` | `The capital of France is` | `[Start thinking] Okay, the user is asking about the capital of France. Let me` (16 tokens, cut off by `-n 16`) | Prompt 1.2 t/s, Generation 0.1 t/s |
| (a2) | n-gram, repetitive prompt (gives the n-gram table real hits) | **PROVEN** — exit 0 | `--spec-type ngram-simple`, `-n 32` | `one two three four five six seven eight one two three four five six seven eight one two three` | `[Start thinking] Okay, let's see. The user provided a sequence: one two three four five six seven eight one two three four five six seven eight one two` (32 tokens) | Prompt 1.7 t/s, Generation 0.5 t/s |
| (b) | P14 draft-model `--spec-type draft-simple --spec-draft-model …` | **PROVEN (degenerate drafter)** — flag accepted, exit 0, generation completed | `--spec-type draft-simple --spec-draft-model models/Qwen3-0.6B-Q8_0.gguf --spec-draft-n-max 8 --spec-draft-type-k q4_0 --spec-draft-type-v q4_0` | `The capital of France is` | Same deterministic text as baseline: `[Start thinking] Okay, the user is asking about the capital of France. Let me` | Prompt 0.7 t/s, Generation 0.2 t/s |
| (b) note | Smaller same-family drafter | **UNTESTED** — no smaller Qwen3 GGUF exists to download. `Qwen/Qwen3-0.6B-GGUF` ships only the Q8_0 file (no Q4_K_M); `Qwen/Qwen3-0.6B-Base-GGUF` is gated (HTTP 401, login required). The draft run above used the target model itself as its own drafter, which proves the flag path works but proves nothing about draft acceptance or speedup. A real smaller-drafter test needs a smaller same-vocab model (e.g. a future Qwen3-0.6B Q4 quant, or a larger target with this 0.6B as drafter). | | | | |
| (c) | P18 grammar `--grammar-file` | **PROVEN** — flag accepted, exit 0, output constrained to the grammar | `--grammar-file smoke/yes-no.gbnf` (`root ::= "yes" \| "no"`) | `Answer yes or no: Is the sky blue?` | `no` (exactly one token, grammar-satisfying) | Prompt 1.4 t/s, Generation 0.1 t/s |
| (c) note | The model answered `no` to "Is the sky blue?" — factually wrong, but the constraint held: the output is exactly one grammar-legal token. This is a 0.6B-model quirk, not a flag failure. | | | | | |
| (d) | P04 Direct I/O `--load-mode dio` | **PROVEN** — flag accepted, exit 0, model loaded and generated | `--load-mode dio` | `The capital of France is` | Same deterministic text as baseline | Prompt 1.2 t/s, Generation 0.1 t/s |
| (e) | P07 topology profiler, `POST /v1/inspect` | **PROVEN** — HTTP 200, real file | `curl -X POST http://127.0.0.1:18131/v1/inspect -d '{"model": "<abs path>/models/Qwen3-0.6B-Q8_0.gguf"}'` against `target/release/stanbeyond-ai-appliance --api 18131` | — | Full JSON in `smoke/results/inspect.json`. Topology: block_count 28, heads 16/8, embedding 1024, context 40960, tensor_count 310, data_start_offset 5951136, data_start_aligned_4096 false, is_moe false, expert_count_estimate null, expert_tensor_count 0, **direct_io_probe.available true** ("A read-only 4 KiB O_DIRECT read succeeded for this model file"). | — |
| (f) | Goldmont binary generating text | **UNTESTED** — binary was never built in this copy (see "Runtime binary"). Round 2's compile test (goldmont 18,994,784 B, 0 VEX/AVX instructions) stands; generation with it was not exercised. | | | | |
| — | Baseline (no pillar flags) | **PROVEN** — exit 0 | (base invocation only) | `The capital of France is` | `[Start thinking] Okay, the user is asking about the capital of France. Let me` | Prompt 1.8 t/s, Generation 0.2 t/s |

No flag was rejected by the real CLI in any run: `--spec-type`,
`--spec-draft-model`, `--spec-draft-n-max`, `--spec-draft-type-k/v`,
`--grammar-file`, `--load-mode dio` were all accepted. The flag spellings in
`src/inference.rs` match the pinned v1.1.0 CLI README (also re-checked
statically: `bash scripts/verify-pillar-flags.sh` — see Verification).

Determinism check: baseline, ngram, dio and draft-self runs produced
byte-identical generated text at `--temp 0 -s 42`, as expected.

## Corrections made in this copy

1. **`src/model_profiles.rs` — smoke-test profile context length 32768 → 40960.**
   The repo claimed the Qwen3-0.6B smoke model has upstream context 32768
   (from the model card), and `identify()` required `context_length ==
   32768`. The real file declares `qwen3.context_length = 40960`
   (confirmed two ways: the app's own `/v1/inspect` and an independent
   Python GGUF header parse). With the old value, `identify()` would have
   returned `None` for the actual downloaded smoke model — the profile
   would never have matched the file it describes. Fix: profile
   `upstream_context_length` is now 40_960, and the unit-test fixture
   matches the real file. Side effect: the GUI context slider max for this
   profile becomes 40960 (`src/gui.rs:2237` uses `upstream_context_length`);
   the default test context stays 2048 and `MAX_CONTEXT_SIZE` (32768) is
   untouched — that cap is a separate policy, not a file fact.
2. **`smoke/run-smoke.sh`** — wall-clock math used `bc`, which is not
   installed on this host; switched to `awk`. (Wall times were empty in the
   first run's log; per-run llama perf lines above are unaffected.)
3. **`.gitignore`** — added `/models/` so downloaded smoke-test weights
   (639 MB) can never be committed by accident.

No other flag or wiring changes were needed: every pillar flag the repo
wires was accepted by the real v1.1.0 CLI. The SD-format safety gate, the
goldmont no-AVX gate, and the boot fix were not touched.

## Reproducing (host)

```bash
cd ~/workspace/r3-smoke   # or the main clone after these commits land
# 1. Model (639,446,688 bytes; SHA-256 above):
curl -sL -o models/Qwen3-0.6B-Q8_0.gguf \
  https://huggingface.co/Qwen/Qwen3-0.6B-GGUF/resolve/main/Qwen3-0.6B-Q8_0.gguf
sha256sum models/Qwen3-0.6B-Q8_0.gguf
# 2. Runtime (builds generic, sse42, goldmont, vulkan in sequence; ~30-45 min
#    on 4 cores — let it finish if you want the goldmont binary):
bash scripts/build-cpu-runtime.sh
# 3. Smoke runs (results land in smoke/results/):
bash smoke/run-smoke.sh
# 4. Topology profiler (needs the release app binary):
cargo test --release topology -- --test-threads 2   # fixture tests
target/release/stanbeyond-ai-appliance --api 18131 &
curl -s -X POST http://127.0.0.1:18131/v1/inspect \
  -H 'Content-Type: application/json' \
  -d "{\"model\": \"$PWD/models/Qwen3-0.6B-Q8_0.gguf\"}"
```

## On-laptop test steps for Stanley (HP Stream, N4000, Wayland kiosk)

Prerequisites: the rebuilt image booted, the same smoke model downloaded to
the laptop (639 MB; same URL and SHA-256 as above — check with
`sha256sum`), and the image's staged runtimes present
(`/usr/local/bin/llama-cli`, `-sse42`, `-goldmont`).

1. Baseline (generic fallback):
   `llama-cli -m <model> -p "The capital of France is" -n 32 -t 2 --temp 0 -c 2048 --single-turn --no-display-prompt`
   Expect: exit 0 and a thinking block starting "Okay, the user is asking
   about the capital of France." (Use `-t 2`: the N4000 has 2 threads.)
2. Goldmont binary (the test this round could not run here):
   `/usr/local/bin/llama-cli-goldmont --version` then the same command with
   `llama-cli-goldmont` in place of `llama-cli`. Expect: exit 0, same text.
   If it faults with illegal instruction, the goldmont build is wrong — fall
   back to `llama-cli-sse42`, then generic `llama-cli`, and report it.
3. N-gram speculative:
   add `--spec-type ngram-simple`. Expect exit 0, same text.
4. Grammar:
   save `root ::= "yes" | "no"` as `yes-no.gbnf`, then add
   `--grammar-file yes-no.gbnf` with prompt `Answer yes or no: Is the sky blue?`
   Expect output exactly `yes` or `no` and nothing else.
5. Direct I/O:
   add `--load-mode dio`. Expect exit 0, same text as baseline. (If the
   laptop's filesystem refuses O_DIRECT, llama.cpp falls back — note it and
   check the app's inspect `direct_io_probe` for that file.)
6. Draft-model (needs a smaller same-vocab drafter; none is downloadable
   right now): skip until one exists, or use the 0.6B file as its own
   drafter exactly as in run (b) above — flag-path only, no speedup claim.
7. Topology profiler (in the appliance GUI/API, no CLI needed):
   `POST /v1/inspect` with `{"model": "<path to the .gguf>"}`.
   Expect HTTP 200 with `topology.block_count` 28, `attention_head_count`
   16, `tensor_count` 310, `direct_io_probe.available` true on the laptop's
   filesystem. If `available` is false there, Direct I/O is not usable for
   that file on that filesystem — that is a real result, report it.
8. Timings on the laptop are the first real N4000 numbers for these flags:
   record the `[ Prompt: … | Generation: … ]` line from each run. Do not
   compare them to the host numbers in this file.

## Files added / changed in this copy

- `docs/PILLAR_SMOKE_RESULTS.md` (this file)
- `smoke/run-smoke.sh` — the six runs, reproducible
- `smoke/yes-no.gbnf` — grammar used by run (c)
- `smoke/results/` — raw stdout/stderr per run + `summary.txt` + `inspect.json`
- `src/model_profiles.rs` — upstream context length 32768 → 40960 + test fixture
- `.gitignore` — `/models/` (weights never committed)
- Not committed, intentionally: `models/Qwen3-0.6B-Q8_0.gguf` (639 MB),
  `logs/build-cpu-runtime.log`, `target/` (llama.cpp source + builds),
  staged `config/includes.chroot/usr/local/bin/llama-cli` (already gitignored).
