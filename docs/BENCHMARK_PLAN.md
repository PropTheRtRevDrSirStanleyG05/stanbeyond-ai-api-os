# N4000 validation plan

Do not infer target performance from Sandbox results. When the physical device is available, capture its exact board, firmware, RAM type/channel configuration, storage devices, cooling state, kernel, Mesa/Vulkan stack, and power-source conditions first.

## Public reference points (context only)

Public N4000 references currently include Geekbench 6 aggregate values of 322/528 on the live page (earlier supplied notes captured 380/565), one Geekbench 5 HP Stream result of 471/868 with ML-subtest rates of 7.42/13.0 images/s, and one Nero AI-tagging report near 2 photos/s. These are user-submitted, version- and workload-specific results; the image-tagging figures are not LLM throughput. No cited public result establishes N4000 LLM tokens/s. Source links and caveats are in [`PUBLIC_BENCHMARKS.md`](PUBLIC_BENCHMARKS.md).

## Baselines

For each test, record a cold run and a repeat run after warm-up. Keep model revision, quantization, prompt, context length, batch size, thread count, and power state constant.

1. Measure CPU-only prompt processing and token generation on the exact selected larger-model GGUF candidate; record the Qwen3 0.6B backend smoke test separately and never use it as a target-model proxy.
2. Measure the same workload with each supported Vulkan offload setting; include zero GPU layers as the control.
3. Record peak resident memory, available memory, CPU/GPU utilization where observable, temperature/frequency, and any throttling.
4. Compare model-in-RAM/mmap behavior with any proposed explicit streaming implementation on internal storage, SD, and external SSD separately.
5. Compare prompt prefill and token generation independently; do not combine them into a single speed claim.
6. Repeat long-context tests while recording KV-cache size, latency, storage reads/writes, and whether quality changes.

7. Before enabling any proposal path, save the CPU ISA, Vulkan device/queue/extensions, io_uring probe, selected-file direct-I/O result, and model/runtime compatibility alongside the benchmark record. Availability is a gate, not evidence of speed.

## Safety and reporting

Do not disable security mitigations or force power/clock limits as a default performance step. Do not write test data to the target's internal storage without an explicit user-approved test plan. Report measured throughput, latency, memory use, power/thermal behavior, and exact settings; keep theoretical ceilings labelled as estimates.
