# Experimental pillars audit — Chat 1 + Chat 2

Analysis and documentation only. No Rust, build-script, variant, or config
change is made or proposed here. Nothing in this document is a measured speed
or N4000 result, and no claim here says a pillar runs on the N4000.

## Scope and sources

- Chat 1 (Nov 30–Dec 1): Wayland kiosk, Vulkan, goldmont-plus, tiered swap,
  USB clustering, token compression + rolling window + Q4 KV.
- Chat 2 (Nov 29–Dec 3): the experimental pillars, retained in the repo as
  roadmap families in `docs/ROADMAP.md` (pillars 1–6 foundation/hardware,
  7–24 inference/context/reasoning, 25–36 model-family execution, 37–42
  storage/adapters/caching/external compute).
- Pinned runtime: llama.cpp v1.1.0, commit
  `171527522610996f5f0acf12334e185156ca8f44`
  (`scripts/build-cpu-runtime.sh:14-15`). CLI flags below were verified
  against the pinned
  [llama.cpp v1.1.0 CLI README](https://github.com/ggml-org/llama.cpp/blob/v1.1.0/tools/cli/README.md),
  read 2026-12-05. A flag is only listed as existing if it appears there.
- App facts were checked against this copy: `src/inference.rs`
  (`configure_generation_command`, `src/inference.rs:740`), `src/gguf.rs`,
  `src/model_profiles.rs`, `src/hardware.rs`, `docs/ARCHITECTURE.md`,
  `docs/PROJECT_STATUS.md`, `docs/ROADMAP.md`, `docs/MODEL_PROFILES.md`.

## Count reconciliation

The repo's own docs number the Chat 2 proposal at **42** pillars
(`docs/FEASIBILITY.md`: "The proposal's 42 pillars are retained as roadmap
ideas"). The audit brief counts **43**. This audit enumerates **43 rows
(P01–P43)** covering every named idea in the brief and in `docs/ROADMAP.md`;
closely related sub-ideas that the roadmap groups together share one row and
are named in that row, and the idea-to-row index at the end of the table
section shows that nothing named was dropped. The extra row against the
repo's 42 is P43 ("use 100% of CPU/GPU/RAM" literally), split out as its own
ambiguous item instead of being folded into another row. Row numbers here
are this audit's own numbering, not the original chat numbering.

## Categories

- **(a) Already present** — in the app or the pinned backend now, with a
  `file:line` citation.
- **(b) Implementable** — via an existing llama.cpp v1.1.0 CLI flag or a
  small Rust change. The exact flag / function is given. NOT implemented
  here; another stream or the coordinator applies it.
- **(c) Not feasible in this appliance** — one-line reason (needs training,
  a different backend, hardware that does not exist here, or a subsystem
  the app does not have).
- **(d) Ambiguous — needs Stanley to pick it** — one-line reason.

Ownership note: other workstreams in this round already own N4000 tuning,
tiered swap, Vulkan, goldmont-plus, GUI controls, token compression, and
the context backend. Rows touching those areas are marked "owned elsewhere"
and this audit duplicates none of their work.

## The table

| # | Pillar | Cat | Evidence / exact flag or function |
|---|---|---|---|
| P01 | Dedicated GUI + lightweight Linux appliance, Rust control plane | (a) | Present: native `eframe`/`egui` GUI, Wayland kiosk variant; `docs/PROJECT_STATUS.md:7`, `docs/ARCHITECTURE.md:5`. |
| P02 | CPU + UHD 600 acceleration (Vulkan inference) | (b) | Vulkan devices/queues/extensions are enumerated (`src/hardware.rs`), inference itself is disabled and unmeasured. Implementable only by enabling a Vulkan build + `--device`; **owned by the Vulkan stream — do not duplicate**. |
| P03 | Tiered storage by latency (RAM / USB SSD / eMMC / SD) | (b) | Model files are already used in place on mounted drives (`docs/PROJECT_STATUS.md`, mounted-models API). Placing files by latency tier is a small Rust change in `src/mounted_models.rs` / `src/model_library.rs`; the swap half is **owned by the tiered-swap stream**. |
| P04 | Direct I/O + `io_uring` layer streaming | (b) | Probe half present: read-only 4 KiB `O_DIRECT` probe (`src/gguf.rs:577`), `io_uring` queue-creation probe (`src/hardware.rs:301`). Loading half is one flag: `--load-mode dio` plus `--lazy-mode on` (v1.1.0 CLI) in `configure_generation_command` (`src/inference.rs:740`); GGUF files are not guaranteed sector-aligned, so verify per file. |
| P05 | Zone A/B/C 3-tier arena (hot/warm/cold memory zones) | (c) | Needs a custom allocator/arena in the backend; llama.cpp exposes no arena concept or flag for it. |
| P06 | GGUF-first, pre-quantised GGUF only (no Safetensors-first) | (a) | Present: the app handles `.gguf` only, never converts or quantises on the fly (`docs/PROJECT_STATUS.md`, `src/gguf.rs:93`); Safetensors-first/on-the-fly quantisation is overruled (see do-not-build). |
| P07 | Universal import-time topology/model profiler | (b) | Small Rust change: extend the bounded GGUF scan (`src/gguf.rs:107`, `inspect_file_with_tensor_type_counts`) plus `src/model_profiles.rs` into a per-file topology report (layers, heads, experts, tensor types). |
| P08 | Layer-recurrent looping + `context.kv4` / `.clm` recurrent-state file | (c) | Needs a recurrent architecture and a disk-backed KV/state format the pinned backends do not implement; the app keeps only a bounded in-memory text transcript, not persistent KV state. |
| P09 | Q4 KV cache + rolling window / context shift (+ Gemma K=V / sliding-window handling) | (a) | Present: every llama.cpp invocation passes `--cache-type-k q4_0 --cache-type-v q4_0 --context-shift --keep 1` (`src/inference.rs:759-765`); best-effort only, runtime may disable shifting for unsupported contexts (`docs/ARCHITECTURE.md:58`). Gemma SWA half is one flag away (`--swa-full`, v1.1.0 CLI) and belongs to the **context-backend stream**. |
| P10 | Model prefix / subtree cache | (c) | No `--prompt-cache` flag exists in the v1.1.0 CLI and each run is a fresh single-shot process (`src/inference.rs:740`); prefix caching needs a persistent server/session, not this CLI path. |
| P11 | Semantic prompt compression | (c) | Needs a compressor model plus quality evaluation; no CLI flag and no compressor in the app. |
| P12 | Persistent episodic / temporal memory graphs | (c) | Needs a new storage + retrieval subsystem and a model to use it; the app has only a bounded in-memory text transcript that clears on exit. |
| P13 | Bandwidth-aware routing across CPU/GPU caches, RAM, USB SSD, eMMC, SD | (c) | Needs a custom scheduler that routes tensors by measured bandwidth; no such routing exists in the CLI or the app. |
| P14 | Speculative decoding with a small drafter | (b) | **Verified in v1.1.0 — see the dedicated section below.** `--spec-draft-model` / `--model-draft` / `-md` + `--spec-type draft-simple` + `--spec-draft-n-max`. Drafter must be a smaller same-vocab GGUF. |
| P15 | Medusa / Hydra multi-head drafting | (b) | `--spec-type draft-mtp` and `--spec-type draft-eagle3` exist in v1.1.0; needs a matching MTP/EAGLE draft-head model file. A true Medusa-head checkpoint is untested here and is not the same as these two types. |
| P16 | Speculative N-gram suffix caching | (b) | `--spec-type ngram-simple` / `ngram-mod` / `ngram-map-k` / `ngram-cache` exist in v1.1.0; no draft model file needed. |
| P17 | Asymmetric reverse drafting + speculative pre-tokenization / prefill pipelining | (c) | No reverse-draft or prefill-pipeline mode exists in the v1.1.0 CLI; `--batch-size` / `--ubatch-size` only tune batch sizes, they are not a pipeline. |
| P18 | Grammar / CFG / DFA constrained decoding | (b) | JSON-schema half already present: `--json-schema-file` (`src/inference.rs:769`). General CFG/DFA half is one flag: `--grammar` / `--grammar-file` (v1.1.0 CLI) in `configure_generation_command`. |
| P19 | MCTS / test-time compute | (c) | Needs a search harness plus a verifier/reward model; no CLI flag and no search loop in the app. |
| P20 | Activation steering | (b) | `--control-vector` / `--control-vector-scaled` / `--control-vector-layer-range` exist in v1.1.0; needs a steering-vector file for the target model. |
| P21 | Contrastive decoding: DoLa + Devil's Advocate logit subtraction | (c) | No DoLa or two-model logit-contrast mode exists in the v1.1.0 CLI; `--logit-bias` is a static per-token bias, not contrast between two models' logits. |
| P22 | Entropy-guided temperature / top-p | (c) | Needs a custom sampler that adapts per-token entropy; the CLI exposes fixed samplers (`--temp`, `--top-p`, `--top-k`, `--top-n-sigma`) but no entropy-adaptive sampler. |
| P23 | kNN-LM retrieval-augmented decoding | (c) | Needs a token datastore plus retrieval wired into decoding; no CLI flag and no datastore in the app. |
| P24 | Asymmetric vocabulary pruning | (c) | Needs a pruned-vocabulary model build; it is a model-side rebuild, not a runtime flag (`docs/FEASIBILITY.md:79`). |
| P25 | Context-aware hot/cold mixed precision | (b) | Static half is one flag: `--override-tensor <pattern>=<buffer type>` (v1.1.0 CLI) in `configure_generation_command`. The dynamic context-aware switching half is not expressible and stays (c). |
| P26 | Hardware-matched block sparsity / zero-skipping + bit-plane progressive inference | (c) | Needs sparse / bit-plane kernels in the backend; the pinned CPU build exposes no sparsity or bit-plane flag. |
| P27 | Sub-byte codebook vector quantization | (c) | Needs training-time codebooks and matching kernels; existing IQ formats in GGUF files are not codebook VQ. |
| P28 | Flash-Decoding / online-softmax tiling | (b) | `--flash-attn [on\|off\|auto]` exists in v1.1.0; one flag in `configure_generation_command`. That is the exposed control — full Flash-Decoding internals remain inside the backend. |
| P29 | Cache-line / KV-landmark stride skipping | (c) | Needs a custom KV layout in the backend; no CLI flag exposes KV stride control. |
| P30 | Cross-layer activation reuse | (c) | Needs an architecture change (shared/cached activations across layers); no CLI flag and no such path in either backend. |
| P31 | Adaptive top-k MoE throttling + hot-expert pinning / lookahead prefetch (MoE expert streaming) | (b) | Placement/streaming half is flags: `--cpu-moe`, `--n-cpu-moe N`, `--moe-cache-mib N`, `--moe-cache-cpu-share F` (v1.1.0 CLI) in `configure_generation_command`. Adaptive top-k throttling itself has no sampler flag and stays unimplemented. |
| P32 | DiffusionGemma canvas-wide expert batching + progressive canvas freezing + on-demand vision-encoder streaming | (c) | Pinned runtime lacks the diffusion architecture and sampler (`docs/MODEL_PROFILES.md`, DiffusionGemma gate: MetadataOnly); the app is text-only with no multimodal/vision path. |
| P33 | Model-family execution paths: LFM2.5/Maple/Bonsai native binary–ternary, SenseNova Loop recursion/early exit, Qwen/Mellum DeltaNet or linear attention | (c) | Each needs exact architecture verification plus runtime support the pinned v1.1.0 build does not have (SenseNova Loop/MTP predates it; native binary/ternary formats unresolved — `docs/MODEL_PROFILES.md`). |
| P34 | Dense Muse Glimmer 30B evaluation | (c) | A 30B dense model does not fit the 4 GB target; needs hardware that does not exist here. Catalog entry is evaluation-only (`src/model_profiles.rs`, `RuntimeCodePresentUnverified`). |
| P35 | Stochastic weight-free reservoir / random-projection expansion | (c) | Needs a custom architecture (reservoir wired into the model); no CLI flag and no such path in either backend. |
| P36 | MeZO idle training | (c) | Needs training; this appliance is inference-only and ships no trainer. |
| P37 | WASM tool sandbox | (c) | Needs a WASM sandbox runtime plus tool calling; the app has no tool calling at all (text-only completions, `docs/ARCHITECTURE.md`). |
| P38 | iGPU aperture / GTT tuning | (c) | A firmware/driver setting (BIOS DVMT), not an app setting; no CLI flag and the app applies no privileged tuning (`docs/PROJECT_STATUS.md`, Current boundaries). |
| P39 | Compatible same-base adapter / model-merge experiments | (b) | Adapter half is one flag: `--lora` / `--lora-scaled` (v1.1.0 CLI) in `configure_generation_command`. A full weight merge is offline tooling, not a runtime flag. Same-base only; cross-model merges are not dependable (`docs/FEASIBILITY.md:35`). |
| P40 | Asynchronous tool / I/O prefetch | (c) | Needs tool use plus a prefetch harness; the app has no tool calling. (Assistant-text streaming into the GUI is already present and is not this pillar.) |
| P41 | USB / LAN distributed workers | (b) | Mechanism exists: `--rpc SERVERS` (v1.1.0 CLI) in `configure_generation_command`, plus a paired llama.cpp RPC server. Design constraint: explicitly paired wired workers only — generic Wi-Fi/RPC clustering is overruled (see do-not-build). |
| P42 | Internet offload — local-draft/remote-verify, complexity escalation router, remote vector/knowledge reads, P2P layer sharing (Tier 6 free-internet elastic compute) | (d) | Needs Stanley to pick it: depends on "free" remote services that are not a capability guarantee, plus cost/terms/availability and security review (`docs/ROADMAP.md`, pillars 37–42). |
| P43 | "Use 100% of CPU/GPU/RAM" literally | (d) | Needs Stanley to pick the literal meaning: 100% use conflicts with keeping the GUI, OS, and safety headroom alive; the bounded reading is "use what is safe", which is a tuning decision, not a pillar. |

## Idea-to-row index

Every named idea from the brief and `docs/ROADMAP.md` appears in exactly one
row above: Direct I/O / layer streaming → P04; Zone A/B/C arena → P05;
`context.kv4` + `.clm` → P08; GGUF-first → P06; speculative decoding →
P14; vocab pruning → P24; MoE expert streaming → P31; DoLa → P21;
activation steering → P20; CFG/DFA masking → P18; MCTS/test-time compute →
P19; kNN-LM → P23; MeZO idle training → P36; WASM tool sandbox → P37;
bit-plane slicing → P26; reservoir projection → P35; Devil's Advocate logit
subtraction → P21; cache-line stride skipping → P29; cross-layer activation
caching → P30; layer-recurrent looping → P08; grammar decoding → P18;
hot/cold mixed precision → P25; persistent memory graphs → P12;
block sparsity/zero-skipping → P26; sub-byte codebook VQ → P27;
entropy-guided temperature/top-p → P22; Flash-Decoding → P28; speculative
N-gram suffix caching → P16; reverse drafting → P17; pre-tokenization /
prefill pipelining → P17; DiffusionGemma canvas batching/freezing → P32;
adaptive top-k MoE throttling → P31; Zipfian hot-expert pinning / lookahead
prefetch → P31; Gemma K=V/global + sliding-window cache → P09;
on-demand vision-encoder streaming → P32; LFM2.5/Maple/Bonsai convolution,
MoE-state, native binary/ternary → P33; SenseNova Loop recursion/early exit
→ P33; Qwen/Mellum DeltaNet/linear-attention → P33; Spark X2.6 as
draft/verification model → P14; dense Muse Glimmer 30B evaluation → P34;
universal import-time topology/model profiler → P07; bandwidth-aware routing
→ P13; model prefix/subtree cache → P10; semantic prompt compression →
P11; Medusa/Hydra multi-head drafting → P15; async tool/I/O prefetch →
P40; iGPU aperture/GTT tuning → P38; adapter/model-merge → P39; USB/LAN
distributed workers → P41; internet offload / Tier 6 → P42; tiered storage
→ P03; Vulkan/UHD 600 → P02; dedicated GUI / Rust control plane → P01.

## Chat-1 experimental ideas (cross-reference)

These five are the Chat-1 framing of ideas already classified above; they
are not double-counted in the P01–P43 totals.

| Chat-1 idea | Row | Cat | Note |
|---|---|---|---|
| Speculative decoding with a small drafter | P14 | (b) | See the verified invocation below. |
| Vocab pruning | P24 | (c) | Model-side rebuild, not a flag. |
| MoE expert streaming | P31 | (b) | `--cpu-moe` / `--moe-cache-mib` family. |
| Gemma 4 A4B Top-K throttling | P31 | (b) | Placement half via the MoE flags; adaptive throttling itself has no flag. |
| Hot-expert pinning | P31 | (b) | `--moe-cache-mib` / `--cpu-moe`; pinning is placement, not a sampler flag. |

## Speculative decoding in pinned llama.cpp v1.1.0 — verified

**The old flag names do NOT exist in v1.1.0.** `--draft-model`,
`--draft-max`, and `--draft-min` were removed; the v1.1.0 CLI README says of
each: "the argument has been removed. use `--spec-draft-n-max` or
`--spec-ngram-mod-n-max`". Do not use the old names.

The v1.1.0 names, all verified in the pinned CLI README:

| Flag | Meaning |
|---|---|
| `--spec-draft-model FNAME`, `-md`, `--model-draft FNAME` | Draft model for speculative decoding (env `LLAMA_ARG_SPEC_DRAFT_MODEL`). |
| `--spec-type TYPES` | Comma-separated speculative types; `draft-simple` is the draft-model type; default `none`. Other values include `draft-eagle3`, `draft-mtp`, `ngram-simple`, `ngram-mod`, `ngram-map-k`, `ngram-cache`. |
| `--spec-draft-n-max N` | Tokens to draft (default 3). |
| `--spec-draft-n-min N` | Minimum draft tokens (default 0). |
| `--spec-draft-p-min P` | Minimum speculative probability, greedy (default 0.00). |
| `--spec-draft-p-split P` | Split probability (default 0.10). |
| `--spec-draft-sampling {greedy,probabilistic}` | Draft sampling (default greedy). |
| `--spec-draft-type-k/v` | Draft-model KV cache types (same value set as `--cache-type-k/v`). |
| `--spec-default` | Enable default speculative decoding config. |

Exact invocation shape (target verified by the draft model):

```sh
llama-cli -m <target.gguf> \
  --spec-draft-model <draft.gguf> \
  --spec-type draft-simple \
  --spec-draft-n-max 3
```

Drafter-model requirement: the draft model must be a smaller GGUF sharing
the target's vocabulary/tokenizer (a same-family small model, e.g. the
Qwen3 0.6B smoke-test profile already in `src/model_profiles.rs`, or Spark
X2.6 4B as a draft/verification model per P14). The target model verifies
each drafted token; acceptance depends on draft/target agreement and is not
guaranteed. Cost: the draft model and its KV cache are extra resident
memory on top of the target on a 4 GB device, so this must be measured
against the non-speculative baseline before it becomes a default. In this
app the flags belong in `configure_generation_command`
(`src/inference.rs:740`), behind a per-request opt-in, not unconditionally.

## Category counts

- (a) Already present: **3** (P01, P06, P09)
- (b) Implementable via a v1.1.0 CLI flag or a small Rust change: **14**
  (P02, P03, P04, P07, P14, P15, P16, P18, P20, P25, P28, P31, P39, P41)
- (c) Not feasible in this appliance: **24** (P05, P08, P10, P11, P12, P13,
  P17, P19, P21, P22, P23, P24, P26, P27, P29, P30, P32, P33, P34, P35, P36,
  P37, P38, P40)
- (d) Ambiguous — needs Stanley to pick it: **2** (P42, P43)
- Total: **43**. Every pillar is in exactly one category.

## Implementation status (pillars stream, 2026-12-05)

All 14 category-(b) pillars were worked in audit order. 12 are implemented,
1 was already present from the earlier GUI-controls round, 1 is skipped
(owned by another stream). No category-(c) or (d) pillar was implemented.
All flags were re-verified against the pinned llama.cpp v1.1.0 CLI README
before wiring; `scripts/verify-pillar-flags.sh` re-checks the spellings
statically. Every new option is opt-in and off by default, individually
toggleable through the GUI, the HTTP API, and MCP `complete_local_model`,
and validated before any backend starts. If the backend rejects a pillar
flag outright (`error: invalid argument: --flag`), the run is retried once
without any pillar option; a non-pillar failure is never retried. No
N4000 speed or token result is claimed: no model was loaded here and no
hardware test ran.

| # | Pillar | Status | What was built / why skipped |
|---|---|---|---|
| P02 | Vulkan / UHD 600 | SKIPPED | Owned by the Vulkan stream — do not duplicate. |
| P03 | Tiered storage by latency | DONE (labelling half) | `StorageTier` classification from `/dev` node names (internal eMMC `mmcblk0` / SD `mmcblk1+` / USB `sd*`/`nvme*` / unknown), attached to `MountedVolume` and `ModelEntry`, exposed in `GET /v1/models`, `GET /v1/mounted-models`, and the GUI drive list. Choosing where a file lives by tier (placement) is NOT implemented — labelling only. |
| P04 | Direct I/O layer streaming | DONE | `--load-mode dio`, requested only when the read-only O_DIRECT probe succeeds for the model file; otherwise skipped with a log line. Deviation from the audit: `--lazy-mode on` is NOT paired with it — the v1.1.0 README says lazy mode requires mmap, and dio takes precedence over mmap, so the combination is contradictory; dio already reads without the page cache. Load behaviour per file still needs an on-laptop check. |
| P07 | Topology profiler | DONE | `profile_topology` (`src/gguf.rs`): one bounded scan (header, metadata, tensor descriptors; weights never read) reporting layers, heads, tensor-type counts, data-section offset/alignment, the O_DIRECT probe result, and an MoE expert-count estimate from `*_exps*` tensor names/dimensions. Shown in `POST /v1/inspect` (`topology`) and the GUI inspection panel; noted in MCP `inspect_local_model`. |
| P14 | Draft-model speculative decoding | DONE | `--spec-draft-model` + `--spec-type draft-simple` + `--spec-draft-n-max` (1..=16, default 3) + draft KV `--spec-draft-type-k/v q4_0`. Draft model must exist and be a `.gguf` file; same-vocabulary match is NOT checked by the app. |
| P15 | Medusa / Hydra multi-head drafting | DONE (flag wiring) | `--spec-type draft-mtp` / `draft-eagle3` through the same draft-model path. Needs a matching MTP/EAGLE3 draft-head file; none is present here. A true Medusa-head checkpoint remains untested and is not the same as these two types. |
| P16 | N-gram speculative decoding | DONE | `--spec-type ngram-simple`; no draft model file needed. |
| P18 | Grammar / CFG constrained decoding | DONE | `--grammar-file` (regular file, at most 64 KiB). |
| P20 | Activation steering | DONE (flag wiring) | `--control-vector` / `--control-vector-scaled FILE:SCALE` (scale 0..=10). Needs a steering-vector file for the target model; none is present here. |
| P25 | Hot/cold mixed precision | DONE (static half) | `--override-tensor <pattern>=<buffer type>,...`, shape-validated (at most 1024 chars, each entry `pattern=type` with a plain buffer-type name such as `CPU`). The buffer-type name itself is validated by the backend against its enumerated devices. Dynamic context-aware switching stays unimplemented (no flag expresses it). |
| P28 | Flash-Decoding | DONE (already present) | `-fa on`/`off` was already wired by the earlier GUI-controls round; no new flag was added for this pillar. |
| P31 | MoE throttling / expert streaming | DONE (placement half) | `--cpu-moe`, `--n-cpu-moe` (0..=999), `--moe-cache-mib` (0..=65536), `--moe-cache-cpu-share` (0..=1). Adaptive top-k throttling has no sampler flag and stays unimplemented. |
| P39 | Adapter / model-merge | DONE (adapter half) | `--lora` / `--lora-scaled FILE:SCALE` (scale 0..=10); same-base adapters only. A full weight merge remains offline tooling, not a runtime flag. |
| P41 | USB / LAN distributed workers | DONE (mechanism) | `--rpc host:port,...` (at most 8 servers, validated shape, IPv6 literals not accepted). Explicitly paired wired workers only; generic Wi-Fi/RPC clustering stays overruled. No worker was contacted here. |

Verification in this round: `cargo test --locked` 139 passed / 0 failed
(126 before this stream + 13 new: flag wiring per pillar, validation,
the dio gate, the topology profiler incl. MoE detection, the storage-tier
classifier, API parsing, and the retry — a fake CLI that rejects
`--spec-type` is retried once without pillars and completes, while a
non-pillar load failure is not retried). `bash
scripts/verify-pillar-flags.sh` passes (18 flags present, 7 forbidden
flags absent, retry detector present). `cargo fmt --check` clean;
clippy reports only pre-existing warnings plus one fixed in this stream.

What this round could not verify (same gaps as the audit, still open):
no draft-model, MoE, EAGLE/MTP, steering-vector, LoRA, grammar, or RPC
worker file is present here, so acceptance behaviour, load behaviour,
and fit in 4 GB are all unmeasured; no model was loaded and no N4000
run happened. Each option still needs a smoke run with a real file
before it becomes a default — and none of them is a default now.

## Do-not-build

Restated from Stanley's rulings; none of these is implemented, and this
audit does not re-propose any of them:

- Separate images / a full GUI Debian / dual-boot — one Wayland kiosk
  appliance only.
- microSD as a filesystem — raw-block swap / eMMC overflow only (tiered-swap
  stream owns the live form of this).
- L caches as extra RAM — caches are never counted as addressable memory.
- Safetensors-first / on-the-fly quantisation — pre-quantised GGUF only
  (P06).
- SD fully isolated — allocate SD by latency/workload instead of excluding
  it (P03).
- ZLUDA.
- Wi-Fi / generic RPC clustering — superseded by wired clustering, then ADB
  zero-install mobile clustering. (P41's `--rpc` is a mechanism for an
  explicitly paired wired worker only, not a generic cluster.)
- Chat 2's Wayland rejection — the Wayland kiosk is the appliance.
- CLM-for-all — a unified backend instead; `.clm`/recurrent-state files are
  not a universal backend (P08).
- Chat 2's no-swap / no-ZRAM — swap and ZRAM stay in play (tiered-swap
  stream).
- Ambiguous until Stanley picks them: Tier 6 free-internet elastic compute
  (P42), "use 100% of CPU/GPU/RAM" literally (P43), and the most speculative
  pillars (the (c) rows whose only path is new research or new hardware).

## Recommended next picks (at most 5)

All five were category (b) and verifiable here without new hardware, new
weights beyond files already in the catalog, or a second machine. **All
five are now implemented** — see the implementation status table above
(P16, P14, P18, P04, P07). "Verifiable here" meant: a unit test asserting
the exact flags in `configure_generation_command` (the existing pattern at
`src/inference.rs:1243-1263`) plus a smoke run where the required file is
already present; no speed claim until a baseline comparison exists. The
unit-test half is done (13 new tests, 139 passed); the smoke-run half
still needs real files on the laptop — no draft model, grammar file, or
other pillar file was present here.

1. **P16 — N-gram speculative decoding** (`--spec-type ngram-simple`).
   No draft model file needed, so it is the cheapest speculative-decoding
   experiment; one flag, verifiable with the existing smoke-test model.
2. **P14 — Draft-model speculative decoding**
   (`--spec-draft-model` + `--spec-type draft-simple`). Use the Qwen3 0.6B
   smoke-test GGUF as the drafter for a larger same-family target; verify
   flag wiring by unit test and acceptance behaviour by smoke run only.
3. **P18 — Grammar-file constrained decoding** (`--grammar-file`). Same
   one-flag pattern as the already-present `--json-schema-file`; verifiable
   with a small BNF grammar file and no model change.
4. **P04 — Direct I/O layer streaming** (`--load-mode dio`,
   `--lazy-mode on`). The probes already exist (`src/gguf.rs:577`,
   `src/hardware.rs:301`); verify load behaviour per file, since GGUF files
   are not guaranteed sector-aligned. Implemented as `--load-mode dio`
   only: `--lazy-mode on` was not paired with it, because the v1.1.0 README
   says lazy mode requires mmap and dio takes precedence over mmap.
5. **P07 — Universal import-time topology profiler.** Small Rust change
   extending `src/gguf.rs:107` and `src/model_profiles.rs`; verifiable by
   unit test alone, and it feeds every other model-family decision.

Not picked, with reason: P20 activation steering needs a steering-vector
file that does not exist here; P31 MoE placement needs an MoE GGUF loaded
to verify; P41 `--rpc` workers need a second machine; P02 Vulkan is owned
by the Vulkan stream.

## What this audit could not verify from the repo alone

- Whether any draft-model, MoE, EAGLE/MTP, steering-vector, or LoRA file
  matching the (b) flags is actually present on disk or downloadable — the
  repo contains no weights, and no download was attempted. Each (b) flag
  still needs a smoke run with a real file before it becomes a default.
- Whether `--spec-type draft-simple` accepts drafts at a useful rate on the
  N4000, and whether the extra draft-model memory fits in 4 GB — no
  N4000 measurement exists in this repo and none is claimed here.
- The original Chat 2 numbering of the 43 pillars: the repo's docs number
  42 (`docs/FEASIBILITY.md`), so this audit's P01–P43 numbering is its own
  (see Count reconciliation). If Stanley's original list numbers a pillar
  differently, the row contents above still cover it via the idea-to-row
  index.
