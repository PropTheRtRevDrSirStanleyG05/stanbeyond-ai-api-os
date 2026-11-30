# What is feasible for the AI appliance?

The useful version of this project is feasible: a small Linux appliance with a real Rust GUI, a local inference path with a larger LFM2.5-1.2B profile candidate, and the ability to use a stronger PC as a separate network inference server. The Qwen3 0.6B profile is retained only for backend smoke tests; it is not representative of the owner's intended model targets. The proposal's 42 pillars are retained as roadmap ideas, but not treated as verified build instructions. Several central claims are wrong or unmeasured, so each path must be gated by real device/kernel/driver probes and controlled tests before it is enabled. See [`ROADMAP.md`](ROADMAP.md) and [`MODEL_PROFILES.md`](MODEL_PROFILES.md).

## The biggest correction: the N4000 has no AVX

Intel lists SSE4.2—not AVX—as the Celeron N4000's instruction-set extension. The proposal's AVX1 kernels, `+avx` compiler flags, and AVX-based performance plan therefore do not target this CPU. The application should probe the machine and select a runtime built for the instructions it actually supports. Intel's 2.6 GHz figure is a burst frequency, not a guarantee of sustained speed; the listed 6 W is TDP, not proof that a custom OS can override platform and thermal behavior. [1]

A custom OS can reduce background activity. It cannot add instructions, physical RAM, memory bandwidth, or thermal capacity. Nor can the app assume all 4 GB are available for model weights: the kernel, graphics, runtime, activations and context also need memory. Measure usable memory on the actual laptop.

## Storage is not extra RAM

`O_DIRECT` and `io_uring` are useful Linux storage mechanisms, but they do not turn eMMC, SD, or an SSD into RAM. Direct I/O can bypass the page cache; its alignment and performance behavior depend on the filesystem and device. Asynchronous reads can overlap other work when there is useful work to overlap, but they do not guarantee a zero-stall handoff or remove storage latency. [2] [3]

For dense token-by-token generation, model weights are reused across every generated token. If the working weights do not stay in RAM, repeatedly reading them from storage can make generation extremely slow. Selective expert streaming may be a research experiment for a particular sparse model/runtime, but an MoE's active-parameter count does not mean its full set of expert weights disappears. Keep the first local model and its active context resident; compare ordinary runtime loading against any streaming idea on the target device.

The proposal also overstates what tiny quantizations can fit. As a raw bit-count, 30 billion weights at one bit each occupy about **3.49 GiB** before scale values, metadata, embeddings, runtime, KV cache or the operating system. At 1.58 bits per weight, the raw size is about **5.52 GiB**. Specialized BitNet/ternary models can be real, useful targets when their weights and runtime are designed for that quantization; this is not a way to convert any 30B model into a usable 3.2 GB model without cost. [10]

## CPU plus UHD 600 is a benchmark question

The UHD Graphics 600 is an integrated GPU, not a separate pool of VRAM. Linux Vulkan support through Mesa's Intel driver makes GPU experiments plausible, but does not establish that a specific N4000 laptop exposes all required features or that GPU offload will be faster. Host-memory import is conditional on driver/API support and synchronization; it does not guarantee zero-copy inference. Compare CPU-only, GPU offload, and hybrid settings on the actual machine, separating prompt processing from token generation. [6] [7]

The project will not start by forcing clocks, raising power limits, disabling kernel security mitigations, or isolating a core. Those settings are platform-specific and can reduce stability or security. First record what the machine already does under a repeatable workload.

## Remote devices are workers, not pooled RAM

A phone, tablet, N4000 and RTX 3070 do not become one transparent memory space. A distributed runtime can place model shards on separate devices and pass activations between them, but this requires compatible implementations and explicit network transfers. Latency, throughput, worker imbalance and failures matter. The practical first use of the i9/RTX 3070 is a separate inference service on a trusted local network, with the appliance as a client. The `llama.cpp` RPC backend, for example, describes itself as a proof of concept and warns against exposing it on open networks. [4] [5]

“Free internet compute” should not be treated as an always-available memory tier: hosted services and notebook environments have separate accounts, limits, privacy terms, network latency and availability.

## Model formats and “making models smarter”

GGUF and Safetensors are storage formats, not promises that every model architecture, tokenizer, quantization and compute backend will work. GGUF is not automatically sector-aligned for `O_DIRECT`, and direct-I/O use would need explicit runtime support and device-specific validation. Check the exact model ID and the selected runtime's supported operations before implementing a model loader. [8]

Combining unrelated model layers is not a dependable way to create a smarter model. A safer experiment is merging compatible adapters trained from the same base, while testing task gains and regressions. Procrustes/CKA/optimal-transport ideas are not universal, drop-in alignment for arbitrary language models. Speculative decoding can sometimes accelerate generation when a target model verifies drafts; it does not increase the target model's knowledge or intelligence. [11] [12] [14]

## The GUI requirement is achievable without a custom OS

A dedicated graphical application can run full-screen on a maintained minimal Linux installation. The prototype uses a native Rust `egui` window through the host's normal Linux display system. That keeps the GUI a first-class feature without writing a graphics driver, compositor, kernel, or boot stack. Direct DRM/KMS rendering can be explored later, but it is a separate integration project and not a shortcut to more model memory. Debian's stable amd64 base is a reasonable path to validate first; Weston also documents a single-app kiosk shell. [15] [16]

## Build plan

1. **Started here:** a separate Rust project with a native dashboard, read-only host CPU/memory/DRM probe, SSE4.2/AVX detection, Vulkan device/queue/extension enumeration, an `io_uring` queue-creation probe, a GGUF header inspector, and a per-file aligned `O_DIRECT` read-only check. The app labels itself as a host prototype; it does not claim the Sandbox is the N4000.
2. **Current milestone:** build and inspect the Debian 13 amd64 live ISO in the Sandbox, then boot it in a virtual machine if one is available. This validates the generic bootloader-to-GUI path without using the physical target.
3. **Separate future validation:** only if the owner chooses to authorize it, inventory the target laptop's usable RAM, graphics driver/Vulkan capabilities, storage devices, and thermal/power behavior. Probe results are availability evidence only, not speed results.
4. **Then:** validate the exact intended larger-model GGUF against a runtime built for the N4000's actual ISA. Keep the Qwen3 0.6B smoke-test result separate from target-model memory, quality, and throughput measurements.
5. **Only after a baseline:** compare Vulkan offload, alternative context/KV settings, storage-prefetch experiments, and a PC-hosted inference service one at a time. Keep whichever setup measurably improves the desired workload. Avoid a custom kernel/OS unless measurements show a concrete benefit that a minimal existing Linux install cannot provide.

The prototype's current model-size warning is deliberately coarse: a file smaller than currently available RAM is not automatically runnable, because runtime memory, context/KV cache and graphics allocations are not included.

## References

[1]: https://www.intel.com/content/www/us/en/products/sku/128988/intel-celeron-processor-n4000-4m-cache-up-to-2-60-ghz/specifications.html "Intel® Celeron® Processor N4000 Product Specifications"
[2]: https://man7.org/linux/man-pages/man2/open.2.html "open(2) — Linux manual page"
[3]: https://docs.kernel.org/userspace-api/io_uring.html "io_uring — Linux kernel documentation"
[4]: https://github.com/ggml-org/llama.cpp "llama.cpp: LLM inference in C/C++"
[5]: https://github.com/ggml-org/llama.cpp/blob/master/tools/rpc/README.md "llama.cpp RPC backend"
[6]: https://docs.mesa3d.org/drivers/anv.html "ANV — Mesa Intel Vulkan driver"
[7]: https://registry.khronos.org/Vulkan/specs/latest/man/html/VK_EXT_external_memory_host.html "VK_EXT_external_memory_host — Vulkan specification"
[8]: https://github.com/ggml-org/ggml/blob/master/docs/gguf.md "GGUF File Format"
[9]: https://deepmind.google/models/gemma/diffusiongemma/ "DiffusionGemma — Google DeepMind"
[10]: https://arxiv.org/abs/2504.12285 "BitNet b1.58 2B4T Technical Report"
[11]: https://huggingface.co/docs/peft/en/developer_guides/model_merging "PEFT: Model merging"
[12]: https://proceedings.neurips.cc/paper_files/paper/2023/hash/1644c9af28ab7916874f6fd6228a9bcf-Abstract.html "TIES-Merging: Resolving Interference When Merging Models"
[13]: https://arxiv.org/abs/2209.04836 "Git Re-Basin: Merging Models modulo Permutation Symmetries"
[14]: https://proceedings.mlr.press/v202/leviathan23a "Fast Inference from Transformers via Speculative Decoding"
[15]: https://www.debian.org/releases/stable/amd64/ "Debian GNU/Linux Installation Guide (stable amd64)"
[16]: https://wayland.pages.freedesktop.org/weston/toc/kiosk-shell.html "Weston kiosk-shell"


## Disposition of the other proposal ideas

Some ideas are legitimate techniques but their promised effects are overstated. Quantized KV caches and sliding windows can reduce active context memory when the chosen runtime supports them; longer context still has model-specific memory and quality trade-offs. RAG can retrieve useful external information, while grammar-constrained decoding can enforce formats such as JSON. Neither makes a small model automatically equivalent to a frontier model. Speculative decoding is a measurable speed optimization, not an intelligence upgrade. [14]

Cache-aware kernels, huge pages, CPU affinity, Vulkan work placement and parallel storage reads belong in an experiment plan, not in fixed boot flags or fixed memory zones. CPU caches are not extra addressable RAM. Large pages and isolated cores can consume scarce memory or scheduling capacity, so compare each change with a baseline. [17]

Low-bit BitNet/Bonsai-style inference is only relevant when there is a compatible low-bit model and runtime; quantizing an arbitrary dense checkpoint to one bit is not equivalent. Dynamic expert routing, diffusion-model batching and specialized model kernels need the exact model architecture and an implementation that supports it. The names in the proposed model lineup should be checked against canonical model cards and current runtime support before any import or performance promise. [8] [9] [10]

Arbitrary cross-model layer swaps, universal Procrustes/CKA alignment, weight-free hidden-width expansion, stale-activation reuse, universal zero-skipping, generic vocabulary pruning, and unattended self-training are not MVP defaults. They remain on the roadmap as gated research experiments because they can change outputs or quality and require controlled evaluation. Model merging should start with compatible adapters from the same base and a regression test set. [11] [12] [13]

Likewise, phones/tablets and public endpoints remain optional worker/service ideas, not assumed always-on accelerators. Start with one explicit PC worker on a trusted LAN; add another device only if a supported runtime can use it and an end-to-end test improves the task that matters. [5]

## Public benchmark evidence

The live Geekbench Browser N4000 aggregate currently displays **322 / 528** in Geekbench 6, while earlier supplied notes captured **380 / 565** from that user-submitted aggregate; the public page can change, so neither is a fixed device guarantee. A specific HP Stream N4000 result reports **471 / 868** in Geekbench 5 and **7.42 / 13.0 images/s** on its Machine Learning subtest. OpenBenchmarking shows SSE4.2 and no AVX in an N4000 flags line. One Nero Score Lenovo N4000 AI Tagging result reports about **2 photos/s**, which is image tagging, not LLM generation. None of these sources establishes N4000 LLM tokens/s; details and limits are in [`PUBLIC_BENCHMARKS.md`](PUBLIC_BENCHMARKS.md). [18] [19] [20] [21]

[17]: https://docs.kernel.org/admin-guide/mm/transhuge.html "Transparent Hugepage Support — Linux kernel documentation"
[18]: https://browser.geekbench.com/processors/intel-celeron-n4000 "Geekbench Browser — Intel Celeron N4000 Geekbench 6 aggregate"
[19]: https://browser.geekbench.com/v5/cpu/17644698 "Geekbench 5 — HP Stream Laptop 11-ak0xxx, Ubuntu 22.04.1 LTS"
[20]: https://openbenchmarking.org/s/Intel+Celeron+N4000 "OpenBenchmarking.org — Intel Celeron N4000"
[21]: https://score.nero.com/benchmark/6a3024d38559fc0297ed0d06 "Nero Score — Lenovo 81WT N4000 AI Tagging result"
