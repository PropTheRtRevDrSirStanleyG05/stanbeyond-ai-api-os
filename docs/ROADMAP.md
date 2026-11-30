# Capability-gated roadmap

The proposal's ideas remain on the roadmap. This project will probe whether a capability is present, then decide whether to implement or benchmark it. An absent probe disables only that path on the current machine; it does not erase the idea or claim universal support. No probe should silently change firmware, kernel security settings, power limits, storage contents or model weights.

## Probe gate

Before an experimental path can be enabled, record the exact device/kernel/driver and confirm its prerequisites. The current prototype observes CPU SIMD flags/cache sizes, system memory, Linux DRM nodes, Vulkan devices/queues/extensions, `io_uring` queue-creation availability, kernel-exposed block-device capacity/removable/rotational fields, thermal zones and power supplies, and (for a selected GGUF) a read-only aligned `O_DIRECT` test. These inventories may be incomplete or unavailable on a host and are not performance results:

- **CPU:** CPUID-reported SSE4.2, AVX, AVX2, FMA and other relevant features, plus cache sizes where readable. Select a kernel only when the actual CPU reports its required ISA.
- **GPU:** Vulkan loader, enumerated physical devices, API/driver identifiers, compute queues and optional extensions such as host external memory and timeline semaphores. Enumeration proves availability only; benchmarks decide whether the path is useful.
- **Kernel/I/O:** whether an `io_uring` ring can be created on this running kernel, and whether a selected model file supports a read-only aligned `O_DIRECT` probe. Report unsupported versus unavailable/unknown distinctly.
- **Model/runtime:** the GUI's bounded GGUF scan surfaces selected file-declared name/architecture/context/dimension fields and tensor descriptor type counts without reading tensor weights. The selected-model panel can show nominal Q4/FP16 K/V payload estimates from those shape fields, alongside current-host RAM probe values; resident weights, runtime allocations, actual cache format, and per-file context behavior can remain unknown. These estimates are not fit tests. The scanner does not inspect tokenizer contents, licenses, or backend support. A baseline one-shot CPU path delegates actual model loading and generation to the pinned llama.cpp CLI; the GUI does not preflight compatibility. A successful run proves only that specific file/runtime/host combination worked, while metadata alone is not proof that a model can run.
- **Worker:** explicitly paired service, supported model/backend, network latency/bandwidth and security policy. Report remote memory as separate, not pooled local RAM.

All probes are host-specific. The Sandbox result is not the N4000 target result.

The current CPU baseline is a single text-only process per request, built for generic x86-64/SSE2 with OpenMP; assistant text streams into the GUI for both the default CLI path and opt-in Cera path. The opt-in local JSON API exposes stateless completions and text-only OpenAI-compatible chat completions on loopback and shares the same backend router. A separate MCP stdio mode exposes app-managed model listing, bounded read-only GGUF header/metadata/tensor-type inspection, and stateless local completion; both inspection responses include the shared nominal Q4/FP16 K/V payload estimates when metadata permits, while resident memory remains unknown and no fit verdict is returned. Neither integration keeps conversation state, downloads or copies models, or opens a remote worker/cloud path. The GUI's bounded, memory-only chat history remains a separate convenience, not an API dependency. Vulkan inference, storage/KV streaming, remote workers, specialized CPU/GPU kernels, and every proposal below remain separate capability-gated work. No N4000 tokens-per-second or usable-speed claim is established.

MCP completion now supports request-scoped progress notifications and cancellation over the existing stdio transport. Progress is cumulative output bytes rather than token counts; generation remains single-admission, completion text remains buffered, and cancellation uses the existing backend Stop mechanism.

## Retained idea families

### Foundation and hardware — proposal pillars 1–6

Keep the dedicated GUI, lightweight Linux appliance, Rust control plane, CPU and UHD 600 acceleration options, tiered storage, compression, context handling, local inference, and optional USB/LAN `rkyv` worker/cluster roles. Probe actual ISA, GPU/driver, RAM, device topology, storage, kernel and thermal/power information first. The proposal's AVX path is retained only as a dispatch option for CPUs that actually report AVX; it will not be selected on an N4000 without that feature. Keep L1/L2 CPU and L3/SLM GPU cache-aware tiling as an experiment, but never count silicon caches as extra addressable RAM.

Kernel boot tuning (huge pages, CPU isolation, governors, RAPL/frequency/power limits and mitigations) remains an opt-in benchmark track. The app does not apply those settings automatically. A normal minimal Linux install and the dedicated GUI remain the initial delivery route; direct KMS/DRM stays a later display-backend experiment. BIOS DVMT and Intel iGPU GTT/aperture changes remain separately gated firmware/driver experiments, never automatic tweaks.

### Inference, context and reasoning — proposal pillars 7–24

Retain layer-recurrent looping; grammar/CFG/DFA decoding; activation steering; context-aware hot/cold mixed precision; persistent episodic/temporal memory graphs; asymmetric vocabulary pruning and speculative N-gram suffix caching; hardware-matched block sparsity/zero-skipping; sub-byte codebook vector quantization; layer-contrast decoding (DoLa); entropy-guided temperature/top-p; Flash-Decoding/online-softmax tiling; speculative pre-tokenization and prefill pipelining; bit-plane progressive inference; stochastic weight-free reservoir/random-projection expansion; asymmetric reverse drafting; cache-line/KV-landmark stride skipping; cross-layer activation reuse; and adversarial logit subtraction.

These paths require model-specific interfaces and quality/speed tests. They are not assumed universal. Tests must compare output quality and regression as well as latency, memory and compute; any method that skips or alters computation must be explicitly labelled experimental.

### Model-family-specific execution — proposal pillars 25–36

Keep DiffusionGemma canvas-wide expert batching and progressive canvas freezing; adaptive top-k MoE throttling and Zipfian hot-expert pinning/lookahead prefetch; Gemma K=V/global and sliding-window cache handling; on-demand vision-encoder streaming and vocabulary-pruning experiments; LFM2.5/Maple/Bonsai convolution, MoE-state and native binary/ternary paths; SenseNova Loop recursion/early exit; possible Qwen/Mellum DeltaNet or linear-attention experiments, pending exact model-architecture verification; Spark X2.6 as a possible draft/verification model; dense Muse Glimmer 30B evaluation; and a universal import-time topology/model profiler.

The model catalog now records Stanley’s exact intended target families and the best currently checked public checkpoint candidates: Gemma 4 26B A4B, DiffusionGemma 26B A4B, LFM2.5 24B A2B, Gemma 4 12B, Mellum2.1 12B A2.5B, Qwen3.5-9B as the latest official Qwen candidate found within the requested 9B–12B range, SenseNova Loop 9B, Spark X2.6 4B, optional Muse Glimmer 30B, BitNet/native binary–ternary examples, Bonsai, Maple, and rolling local-coding discovery. This registry is a list of targets and public metadata, not a claim that any target fits or runs well. DiffusionGemma, SenseNova Loop, native binary/ternary checkpoints, and ambiguous Bonsai/Maple targets remain metadata-only or otherwise gated where runtime compatibility is unresolved. Qwen3 0.6B remains solely a backend-plumbing smoke-test profile and is not representative of the intended targets. See [`MODEL_PROFILES.md`](MODEL_PROFILES.md) for checkpoint sources, quantization preferences, license notes, and runtime caveats.

Each path is gated by the exact canonical model ID, published architecture/config, tokenizer, tensor layout, supported runtime operators, compatible quantization, and a correct reference implementation. MoE active parameters do not equal total model storage. Low-bit inference requires compatible weights and kernels; it is not a universal conversion of arbitrary models.

### Storage, adapters, caching and external compute — proposal pillars 37–42

Keep bandwidth-aware routing across CPU/GPU caches and RAM, USB SSD, internal eMMC and SD (allocate the SD card by latency/workload instead of excluding it); direct-I/O/io_uring model-layer, KV/context and recurrent-state experiments; a model prefix/subtree cache; semantic prompt compression; Medusa/Hydra multi-head drafting; eager assistant-text streaming into the GUI is implemented for the current runtimes, while asynchronous tool/I/O prefetch remains proposed; iGPU aperture/GTT tuning; compatible same-base adapter/model-merge experiments; USB/LAN distributed workers; and internet offload ideas including local-draft/remote-verify, a complexity escalation router, remote vector/knowledge reads, and optional peer-to-peer layer sharing.

Probe each actual device and file system before storage use. Active model/context data may still need RAM; disk capacity is not RAM. Keep networked workers as separate services with explicit shards and transfers, not a transparent memory pool. Remote services require user configuration, security, cost/terms and availability checks; “free” is not a capability guarantee.

## Acceptance rule

A feature advances from roadmap to supported path only when: (1) prerequisite probe passes on that machine, (2) a correct baseline exists, (3) an isolated test demonstrates a reproducible benefit or required function, (4) quality/stability/security regressions are recorded, and (5) the UI reports the detected capability and status honestly. A failed or inconclusive probe leaves the feature in the roadmap and shows why it is unavailable on this host.


## Mounted-drive model discovery

The local API now provides `GET /v1/mounted-models`, and the stdio MCP server provides `list_mounted_models`, for bounded, metadata-only discovery on already-mounted user-media block devices. Both return existing local paths for in-place use, skip symlinks and nested mountpoints, expose explicit scan limits and incomplete status, and neither copies nor loads weights. This is host-side file discovery only; it is not an N4000 performance or compatibility test.
