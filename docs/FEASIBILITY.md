# Feasibility — what this appliance can and cannot promise

## The CPU correction that shapes everything

The Celeron N4000 (Goldmont Plus) has **no AVX**. Intel lists SSE4.2
(not AVX) as its instruction-set extension; public CPU-flag records
agree (SSE4.2/AES/SHA, no AVX). Any AVX kernel, `+avx` flag, or
AVX-based speed plan does not target this CPU. The runner is built
`RUSTFLAGS="-C target-cpu=goldmont-plus"` and VEX-scanned before
staging ([`SYNTHEXIS_RUNNER_SMOKE.md`](SYNTHEXIS_RUNNER_SMOKE.md)).
Intel's 2.6 GHz is burst, not sustained; 6 W TDP is a thermal design
point a fanless laptop enforces, not a limit software overrides.

## Why Synthexis fits the envelope (design, not a speed claim)

- Pseudo-AI tiers answer first from kilobytes of resident state,
  exact inside coverage, declining outside it — most appliance
  queries should never wake generation at all. Tier attribution on
  every answer makes that auditable on-device.
- The KeimKern core checkpoint is small (`keimkern-scaled.ckpt`,
  582,436 B learned payload, 122,944 B state/agent as measured in
  the Synthexis repo) with constant-size state — no growing KV
  cache eating the shared 4 GB.
- Seeded experts are held back and user-supplied; inactive experts
  cost no RAM/VRAM, active parameters are capped, single-best first.
  Whether a given user seed is usable on the N4000 is a measurement,
  not a promise.
- Host receipts prove build + API behavior only. N4000 latency,
  tokens/s, and thermals are unmeasured until
  [`BENCHMARK_PLAN.md`](BENCHMARK_PLAN.md) runs on the laptop.

## Storage and memory honesty

- ZRAM + tiered swap (eMMC overflow, microSD raw-block) relieve
  pressure; they are not extra RAM, and microSD swap is slow storage
  by nature. Silicon caches are never addressable RAM.
- microSD is raw-block swap only here, never a filesystem; the safe
  format can only ever select a removable MMC card, never the eMMC.
- The UHD 600 shares system memory; the appliance claims no iGPU
  inference. GPU paths in Synthexis are unproven on real adapters.

## Session feasibility

A single Wayland kiosk (greetd + Cage) on Debian's kernel is the
proven-shape part: no custom kernel or direct DRM/KMS needed. The
2026-12-04 boot fix addressed the four stacked startup faults; the
rebuilt image still has to boot on the actual HP Stream to count as
proven ([`WAYLAND_BOOT_DIAGNOSTICS.md`](WAYLAND_BOOT_DIAGNOSTICS.md)).

## References

- [Intel Celeron N4000 specifications](https://www.intel.com/content/www/us/en/products/sku/128988/intel-celeron-processor-n4000-4m-cache-up-to-2-60-ghz/specifications.html)
- [`PUBLIC_BENCHMARKS.md`](PUBLIC_BENCHMARKS.md) — public reference points and their limits
