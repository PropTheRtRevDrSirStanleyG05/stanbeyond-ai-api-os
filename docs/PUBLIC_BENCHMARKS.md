# Public N4000 benchmark reference points

Public, workload-specific reference points — not guaranteed results
for Stanley's laptop, and not convertible into runner tokens/s or
capacity claims. The appliance's AI runner is Synthexis
`seedcore-lab`; nothing below measures it.

## CPU results

- Geekbench Browser's Intel Celeron N4000 page displays **322
  single-core / 528 multi-core in Geekbench 6** (user-submitted
  aggregate; an earlier note captured 380/565 — it moves, so record
  the snapshot). [1]
- One HP Stream Laptop 11-ak0xxx (Ubuntu 22.04.1) Geekbench 5.4.5
  result: **471 / 868**, Machine Learning subtest **7.42 images/s
  single-core, 13.0 multi-core**, 3.65 GB system memory. Geekbench 5
  scores compare only with Geekbench 5; not an LLM benchmark. [2]
- OpenBenchmarking's N4000 page (~1,593 public records, varied
  systems/tests) shows CPU flags with **SSE4.2 and no AVX** —
  independent support for the hard rule: **the N4000 has no AVX**;
  build for Goldmont Plus (`target-cpu=goldmont-plus`), never AVX. [3]
- Nero Score, Lenovo 81WT (N4000 + UHD 600): AI Tagging CPU result
  **57**, ~**2 photos/s** — image tagging on that system, not text
  generation. [4]

## What these numbers can and cannot do

Rough context for how modest the processor is, and benchmark-specific
rates for those workloads only. None establishes runner throughput,
model fit in 4 GB, UHD 600 compute performance, or storage speed on
the target. That takes controlled measurement on the laptop itself:
[`BENCHMARK_PLAN.md`](BENCHMARK_PLAN.md). Intel's specification lists
2 cores/threads, SSE4.2, UHD Graphics 600 [5]; the iGPU shares the
4 GB memory budget, and the appliance claims no iGPU inference.

## References

[1]: https://browser.geekbench.com/processors/intel-celeron-n4000 "Geekbench Browser — Intel Celeron N4000 Geekbench 6 aggregate"
[2]: https://browser.geekbench.com/v5/cpu/17644698 "Geekbench 5 — HP Stream Laptop 11-ak0xxx, Ubuntu 22.04.1 LTS"
[3]: https://openbenchmarking.org/s/Intel+Celeron+N4000 "OpenBenchmarking.org — Intel Celeron N4000"
[4]: https://score.nero.com/benchmark/6a3024d38559fc0297ed0d06 "Nero Score — Lenovo 81WT N4000 AI Tagging result"
[5]: https://www.intel.com/content/www/us/en/products/sku/128988/intel-celeron-processor-n4000-4m-cache-up-to-2-60-ghz/specifications.html "Intel — Celeron N4000 specifications"
