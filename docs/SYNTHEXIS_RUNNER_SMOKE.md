# Synthexis runner smoke — live receipts (2026-12-13)

Host smoke of the AI runner exactly as the appliance will run it:
Synthexis KeimKern Studio `seedcore-lab`, built for the N4000's CPU,
serving on loopback `127.0.0.1:8765` with `keimkern-scaled.ckpt`,
default model `orion-synthexis`. **All timings are build-host timings
under parallel load — not N4000 numbers.** No boot or speed claim for
the laptop follows from this page.

## Build

`goldmont-plus` is a valid rustc target-cpu on this toolchain
(rustc 1.100.1), so no fallback baseline was needed. The N4000
(Goldmont Plus) has **no AVX** (SSE4.2/AES/SHA ceiling); this flag
keeps Rust codegen inside that ceiling.

```sh
cd synthexis-keimkern-studio
export PATH="$HOME/.cargo/bin:$PATH"
CARGO_TARGET_DIR=<scratch>/target \
RUSTFLAGS="-C target-cpu=goldmont-plus" \
  cargo build --release --bin seedcore-lab
```

- Attempt 1 (target dir on the 512 MiB `/tmp` tmpfs): failed after
  **565 s** with `No space left on device` while compiling `epaint`.
  Partial artifacts were moved to disk-backed scratch and the build
  resumed; no source or flag change.
- Resumed build: **exit 0, wall 1,706 s** (`Finished release profile
  in 28m 24s`), under heavy parallel load from other workstreams on
  a 4-core host. Treat build time as load-bound, not a benchmark.
- Binary: **19,623,688 bytes**, ELF x86-64 PIE, stripped,
  SHA-256 `f76449bd04bd7552412920b70f49b88764b0913032ac553f3e38a6828ad5f519`.
  Default features (includes the GUI/wgpu dependency tree); if image
  staging trims features, that binary differs and needs its own scan.
- Checkpoint: `keimkern-scaled.ckpt`, 626,279 bytes on disk;
  `learned_bytes: 582436`, `state_bytes_per_agent: 122944` per
  `/health` below.

## VEX/AVX scan (objdump)

```sh
objdump -d seedcore-lab > disasm.txt        # 3,581,111 lines
grep -cE '%ymm|%zmm' disasm.txt             # 982
grep -cE '\bv[a-z0-9]+(ps|pd|ss|sd)\b' disasm.txt   # 138
grep -c '%xmm' disasm.txt                   # 272655 (SSE, fine on N4000)
```

**Result: nonzero.** First hit:
`4cbc25: vandps %xmm4,%xmm5,%xmm4`. This does not mean the
goldmont-plus flag failed: Rust crates and std ship
runtime-dispatched SIMD variants compiled with explicit AVX target
features and selected only after CPU feature detection, and those
variants are present in any such binary. Presence in the file is
therefore not proof the binary faults on an AVX-less CPU — and this
host (which has AVX-512) cannot prove it does not. The honest gate
before shipping: execute the exact staged binary with AVX absent
(QEMU Goldmont CPU model or Stanley's laptop) and run the requests
below there. Until then, "AVX-free execution on the N4000" is
**unverified**, and these docs do not claim it.

## Run

```sh
./seedcore-lab --serve 127.0.0.1:8765 --checkpoint keimkern-scaled.ckpt
# KeimKern API serving checkpoint keimkern-scaled.ckpt at http://127.0.0.1:8765
```

Port 8765 was free; no substitute port needed. The server
auto-resolved a seeded-expert library at `~/workspace/seedify-library`
on this host (23 experts, 20,951,213,846 bytes, header scan only) —
the appliance image ships **no** seeded weights, so on-device
`expert_count` will differ until a user adds their own seed. RSS:
8,708 KiB at startup, 10,776 KiB after the requests below (host
measurement).

### GET /health

```json
{"checkpoint":"keimkern-scaled.ckpt","expert_count":23,"expert_wakes":0,"experts_url":"/v1/orion-synthexis/experts","learned_bytes":582436,"library_bytes":20951213846,"library_dir":"/home/hatch/workspace/seedify-library","library_error":null,"pseudo_resident_bytes":72747,"requests":0,"service":"orion-synthexis-api","state_bytes_per_agent":122944,"status":"ok","tiers":{}}
```
HTTP 200, 0.000946 s.

### GET /v1/models

```json
{"data":[{"created":1797159241,"id":"orion-synthexis","object":"model","owned_by":"orion-synthexis"},{"created":1797159241,"id":"orion-synthexis-pseudo","object":"model","owned_by":"orion-synthexis"},{"created":1797159241,"id":"keimkern","object":"model","owned_by":"orion-synthexis"},{"created":1797159241,"id":"keimkern-chat","object":"model","owned_by":"orion-synthexis"},{"created":1797159241,"id":"keimkern-code","object":"model","owned_by":"orion-synthexis"},{"created":1797159241,"id":"keimkern-tool","object":"model","owned_by":"orion-synthexis"},{"created":1797159241,"id":"keimkern-text","object":"model","owned_by":"orion-synthexis"}],"object":"list"}
```
HTTP 200, 0.003963 s. `orion-synthexis` is the default;
`orion-synthexis-pseudo` never generates.

### POST /v1/chat/completions — symbolic, model orion-synthexis

Request: `{"model":"orion-synthexis","messages":[{"role":"user","content":"15% of 200"}]}`

```json
{"choices":[{"finish_reason":"stop","index":0,"message":{"content":"30","role":"assistant"}}],"created":1797159241,"id":"chatcmpl-orion-synthexis-1797159241","model":"orion-synthexis","object":"chat.completion","orion_synthexis":{"bytes_touched":72747,"confidence":1.0,"expert_wakes":0,"latency_us":2128,"mechanism":"symbolic-math","resident_bytes":72807,"service":"orion-synthexis","session":{"chimera_bytes":123164,"chimera_tokens_absorbed":12,"facts":0,"generated_turns":0,"model_id":"orion-synthexis","pseudo_turns":1,"resident_bytes":123789,"session_id":"default","verified_qa":1},"tier":"pseudo-ai"},"usage":{"completion_tokens":0,"prompt_tokens":0,"total_tokens":0}}
```

Tier attribution verbatim: `"tier":"pseudo-ai"`,
`"mechanism":"symbolic-math"`, `"confidence":1.0`,
`"expert_wakes":0`, `"latency_us":2128`. Answer `30`, exact, no
generation. Curl wall time 0.919 s under parallel host load (most of
it session-state absorption/scheduling, not the 2.1 ms tier answer).

### POST /v1/chat/completions — conversational, two turns (session smoke-c)

Turn 1 `Hello, my name is Stanley` → `Nice to meet you, Stanley.
I'll remember that for this conversation.` Attribution:
`"tier":"conversational"`, `"mechanism":"slot-capture:name-capture"`,
`"confidence":0.9700000286102295`, `"expert_wakes":0`,
`"latency_us":910`.

Turn 2 `What is my name?` → `You're Stanley.` Attribution:
`"tier":"conversational"`, `"mechanism":"slot-recall:name-recall"`,
`"confidence":0.9800000190734863`, `"expert_wakes":0`,
`"latency_us":385`.

Honest miss recorded: asking both in one message (`Hello, my name is
Stanley. What is my name?`, default session) answered `You haven't
told me your name yet` via `slot-recall:name-recall` at confidence
0.95 — the capture did not fire within the same turn. Receipt kept;
not smoothed over.

### POST /v1/chat/completions — model orion-synthexis-pseudo

Same symbolic query → `30`, attribution `"tier":"cache"`,
`"mechanism":"exact-cache"`, `"confidence":1.0`, `"expert_wakes":0`,
`"latency_us":12`. The pseudo-only model answered without generating,
as designed.

### GET /health after (tier counters)

```json
{"checkpoint":"keimkern-scaled.ckpt","expert_count":23,"expert_wakes":0,"experts_url":"/v1/orion-synthexis/experts","learned_bytes":582436,"library_bytes":20951213846,"library_dir":"/home/hatch/workspace/seedify-library","library_error":null,"pseudo_resident_bytes":72807,"requests":3,"service":"orion-synthexis-api","state_bytes_per_agent":122944,"status":"ok","tiers":{"cache":1,"conversational":1,"pseudo-ai":1}}
```

Server then killed cleanly (`kill <pid>`); process gone and port
8765 closed, verified by a refused `/health` curl.

## Caveats

- Host timings under parallel load; internal `latency_us` is the
  tier's own measure, curl wall time includes session absorption and
  scheduling. Neither is an N4000 number.
- AVX-less execution unverified (scan section above) — QEMU Goldmont
  or the laptop is the gate.
- Expert library present on this host only; image ships none.
- Generation tier (KeimKern core escalation) was not exercised here;
  every smoke query was answered by pseudo/conversational/cache
  tiers with `expert_wakes: 0`, which is the design intent for such
  queries, not evidence about generation quality.
