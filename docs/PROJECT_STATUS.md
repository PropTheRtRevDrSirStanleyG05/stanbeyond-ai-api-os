# STANBEYOND AI API OS — project status

Updated 2026-12-13: **Synthexis KeimKern Studio is now THE AI runner
for this OS** (Stanley's decision). This repo's scope is only the OS
and hardware optimizations; all inference, pseudo-AI, and seeded-model
work lives in synthexis-keimkern-studio. Architecture:
[`ARCHITECTURE.md`](ARCHITECTURE.md).

## Current architecture (2026-12-13)

- **Runner:** Synthexis `seedcore-lab --serve 127.0.0.1:8765
  --checkpoint keimkern-scaled.ckpt`, loopback only. Default model
  `orion-synthexis` (pseudo-AI tiers first, KeimKern core on
  escalation); `orion-synthexis-pseudo` never generates. Every
  response carries tier attribution. Seeded weights/sources/licenses
  are held back — users seedify their own; the source license travels
  with the seed.
- **OS:** Debian 13 Wayland kiosk (greetd + Cage, one maximized GUI,
  `appliance` user), volatile live default with opt-in
  `/home/appliance` persistence. Boot fix of 2026-12-04 in place
  (`_greetd` fallback, greetd after logind/D-Bus, `render`/`input`
  groups, seatd, launcher diagnostics).
- **Hardware:** N4000 tuning (governor, UHD 600 @ 650 MHz, kernel
  flags, sysctls), ZRAM/tiered swap (100/50/10), safe one-click
  microSD raw-block format, wired USB clustering (below). All
  unmeasured on the N4000; no boot claim, no speed claim.
- **CPU truth:** the N4000 (Goldmont Plus) has **no AVX** (SSE4.2 /
  AES / SHA ceiling). Runner built
  `RUSTFLAGS="-C target-cpu=goldmont-plus"`, VEX-scanned — receipts in
  [`SYNTHEXIS_RUNNER_SMOKE.md`](SYNTHEXIS_RUNNER_SMOKE.md).

## Status of the pieces

- Runner live smoke on the build host: done 2026-12-13, receipts in
  [`SYNTHEXIS_RUNNER_SMOKE.md`](SYNTHEXIS_RUNNER_SMOKE.md) (host
  numbers, not N4000 numbers).
- USB clustering: design contract settled 2026-12-13 (Stanley: "Keep
  working on USB clustering") — phone as a full Synthexis runner node
  over wired ADB zero-install ephemeral push
  (`/data/local/tmp/stanbeyond-synthexis/`, device `127.0.0.1:8765`,
  `adb forward tcp:18765`); pseudo stays local, generation-capable
  requests prefer a healthy node, one pre-response fallback, honest
  503 both-down, `cluster` attribution + tier block, `GET
  /v1/cluster`, Standalone/Cluster·N/pending badge, deferred switch.
  Design: [`USB_CLUSTERING.md`](USB_CLUSTERING.md) (supersedes the
  detection-only `USB_ADB_DETECTION.md`); mock-peer harness
  `smoke/cluster-mock-peer.sh` (mock labelled mock, loopback only).
  Implementation lands in separate streams; **no real phone has run
  it** — on-device checklist is USB_CLUSTERING.md §9.
- Docs sweep to the Synthexis-runner architecture: done 2026-12-13
  (this file, README, ARCHITECTURE, BOOT_IMAGE, ISO_BUILD_RUNBOOK,
  kiosk variant README rewritten; superseded docs retired — see
  history note).
- Image/runner integration (staging `seedcore-lab` +
  `keimkern-scaled.ckpt` into the kiosk image, GUI pointed at
  `127.0.0.1:8765`, supervision/health surfacing) is code work in
  `src/`/`scripts/`/`config/`, tracked separately from this docs
  sweep. Until a rebuilt image is verified and booted on the laptop,
  do not claim the appliance runs the new runner on hardware.
- Wayland kiosk ISO from the previous architecture was built and
  statically verified 2026-12-05 (757,428,224 B, SHA-256
  `a50f3a762da21bc3be96b60b23f650cf5ce683037caed6858fdbca51c556bfba`).
  Static verification is a packaging check, not a boot test; the
  N4000 boot remains unproven until Stanley boots an image there.
- Still needs Stanley on real hardware: boot the kiosk image on the
  HP Stream (checklist:
  [`WAYLAND_BOOT_DIAGNOSTICS.md`](WAYLAND_BOOT_DIAGNOSTICS.md)),
  confirm runner `/health` + a chat turn on the laptop, and run the
  on-device measurements in [`BENCHMARK_PLAN.md`](BENCHMARK_PLAN.md).

## Limits that stay true

- Loopback only: the runner API has no auth on localhost and must
  never be exposed to a LAN, tunnel, or reverse proxy from the image.
- 4 GB RAM is shared by Linux, graphics, GUI, and runner; ZRAM/swap
  tiers help, they are not extra RAM. Silicon caches are not RAM.
- Pseudo-AI answers are exact inside their coverage and decline
  outside it; KeimKern core generation quality is the small scaled
  checkpoint's. Combined flagship seeded intelligence is not claimed
  (Synthexis states its own limits; seeded mixing is still research).
- Numbers here are measured-only and labeled by where they were
  measured. Host and QEMU numbers never stand in for N4000 numbers.

## History note (superseded 2026-12-13)

> **History — v0.1.0 llama era, superseded 2026-12-13.** Through
> v0.1.0 this repo shipped its own inference stack: a pinned
> llama.cpp CPU runtime (generic/SSE4.2/goldmont-plus/Vulkan
> `llama-cli` variants), GGUF model profiles and library/mounted-drive
> discovery, generation controls/token compression/context backend,
> experimental pillars and their smoke results, and wired USB-ADB
> clustering with an Android worker and llama.cpp RPC inference
> offload. Stanley replaced all of that on 2026-12-13: Synthexis
> KeimKern Studio is the runner, and this repo is OS + hardware only.
> The llama-era docs (MODEL_PROFILES, EXPERIMENTAL_PILLARS,
> PILLAR_SMOKE_RESULTS, USB_CLUSTERING) were retired in the sweep;
> their content remains in git history. Nothing in that era —
> llama/GGUF/pillar/RPC claims included — describes the current
> architecture, and the v0.1.0 release assets predate the switch.
