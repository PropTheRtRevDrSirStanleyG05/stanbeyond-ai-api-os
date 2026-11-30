# Public N4000 benchmark reference points

These are public, workload-specific reference points, not guaranteed results for the user's laptop. They should anchor expectations where relevant, but must not be converted into unsupported LLM tokens-per-second or model-capacity claims.

## CPU results

The live Geekbench Browser product page for the Intel Celeron N4000 currently displays **322 single-core / 528 multi-core in Geekbench 6**. The page says its chart uses user-submitted results. A previously supplied note captured **380 / 565** for that same public aggregate; the currently displayed values differ, so treat this listing as a moving aggregate and record the page snapshot instead of assuming a fixed score. [1]

One specific HP Stream Laptop 11-ak0xxx running Ubuntu 22.04.1 LTS has a public **Geekbench 5.4.5** result of **471 single-core / 868 multi-core**. The same run reports **7.42 images/s single-core and 13.0 images/s multi-core** on Geekbench 5's Machine Learning subtest. It reports 3.65 GB of system memory. Geekbench 5 scores are legacy-version results and must only be compared with other Geekbench 5 results; these are not LLM benchmarks. [2]

OpenBenchmarking's N4000 page reports approximately **1,593 public result records** and shows an N4000 CPU flags line with **SSE4.2** and no AVX flag. This independently supports using feature detection rather than building an AVX path for every N4000. The result count includes varied systems and tests, not 1,593 equivalent AI runs. [3]

## AI-adjacent result

A public Nero Score result for a Lenovo system type 81WT with an N4000 and UHD Graphics 600 rates its AI Tagging CPU result **57** and estimates about **2 photos per second** for Nero AI Photo Tagger. This is a workload-specific image-tagging estimate from that system, not text generation or an LLM throughput result. [4]

## What these numbers can and cannot do

Use the CPU scores as rough context for how modest the processor is. Use the benchmark-specific image rates only for those benchmark workloads. None of these references establishes N4000 LLM tokens/s, support for a specific model/runtime, the user's memory channel configuration, Vulkan performance, or direct-I/O throughput. The target laptop still needs a controlled test with its exact model, quantization, context, runtime, software stack and thermal conditions.

## Capability-gated CPU and iGPU work

Intel's [N4000 specification](https://www.intel.com/content/www/us/en/products/sku/128988/intel-celeron-processor-n4000-4m-cache-up-to-2-60-ghz/specifications.html) lists two CPU cores/threads, SSE4.2, and UHD Graphics 600. OpenBenchmarking's public [N4000 CPU flags](https://openbenchmarking.org/s/Intel+Celeron+N4000) also show SSE4.2 and do not list AVX. In the pinned [llama.cpp CPU CMake source](https://github.com/ggml-org/llama.cpp/blob/171527522610996f5f0acf12334e185156ca8f44/ggml/src/ggml-cpu/CMakeLists.txt#L345-L352), `GGML_SSE42` maps to `-msse4.2`; this supports compiling a separate SSE4.2 CLI without enabling AVX-family instructions.

The appliance now keeps the generic x86-64/SSE2 `llama-cli` as its portable baseline and can additionally ship `llama-cli-sse42`. The Rust app checks the current CPU's SSE4.2 feature at runtime and selects that sibling only if both the feature and executable are present; otherwise it uses the generic CLI. The explicit `STANBEYOND_LLAMA_CLI` override still takes precedence. This is a safe capability-gated build choice, **not a measured speedup claim**: the Sandbox can validate compilation, selection, and fallback logic, but cannot establish performance on the owner's N4000.

For the iGPU, [Mesa documents Intel's ANV Vulkan driver for Gen 7 and newer](https://mesa3d.org/). The exact HP Stream device/driver path and llama.cpp Vulkan execution on it have not been validated, and an integrated GPU shares the system's limited memory budget. The appliance therefore keeps the llama.cpp Vulkan backend disabled by default; a Vulkan build remains an optional experiment rather than an assumed acceleration. Neither the public references nor this build establish that any requested model fits in 4 GB.

## References

[1]: https://browser.geekbench.com/processors/intel-celeron-n4000 "Geekbench Browser — Intel Celeron N4000 Geekbench 6 aggregate"
[2]: https://browser.geekbench.com/v5/cpu/17644698 "Geekbench 5 — HP Stream Laptop 11-ak0xxx, Ubuntu 22.04.1 LTS"
[3]: https://openbenchmarking.org/s/Intel+Celeron+N4000 "OpenBenchmarking.org — Intel Celeron N4000"
[4]: https://score.nero.com/benchmark/6a3024d38559fc0297ed0d06 "Nero Score — Lenovo 81WT N4000 AI Tagging result"
[5]: https://www.intel.com/content/www/us/en/products/sku/128988/intel-celeron-processor-n4000-4m-cache-up-to-2-60-ghz/specifications.html "Intel — Celeron N4000 specifications"
[6]: https://github.com/ggml-org/llama.cpp/blob/171527522610996f5f0acf12334e185156ca8f44/docs/build.md "llama.cpp — pinned build documentation"
[7]: https://github.com/ggml-org/llama.cpp/blob/171527522610996f5f0acf12334e185156ca8f44/ggml/src/ggml-cpu/CMakeLists.txt "llama.cpp — pinned CPU CMake options"
[8]: https://mesa3d.org/ "Mesa — supported graphics drivers"
