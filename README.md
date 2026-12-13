# STANBEYOND AI API OS

A Debian-based Wayland kiosk appliance for the Intel Celeron N4000
(HP Stream, UHD Graphics 600, 4 GB RAM), whose AI runner is
**Synthexis KeimKern Studio** (`seedcore-lab`). Stanley approved this
split on 2026-12-13:

- **This repo (the OS):** the Debian live image, the Wayland kiosk
  session and boot fix, and hardware optimizations for the N4000 —
  CPU/GPU tuning, ZRAM and tiered swap, the safe microSD format, and
  wired USB clustering (a phone as a second Synthexis node over ADB;
  [`docs/USB_CLUSTERING.md`](docs/USB_CLUSTERING.md)).
- **Synthexis KeimKern Studio (the AI runner):** all intelligence —
  the Orion-Synthexis pseudo-AI-first cascade, the KeimKern core, and
  seeded experts. This repo does not implement inference; it packages
  and supervises the runner.

## The runner

The image runs the Synthexis `seedcore-lab` binary headless:

```sh
seedcore-lab --serve 127.0.0.1:8765 --checkpoint keimkern-scaled.ckpt
```

- **Loopback only.** The API binds `127.0.0.1:8765` and nothing else.
  No LAN bind, no tunnel, no reverse proxy. Localhost has no auth by
  design; that is only safe because it never leaves the machine.
- **Default model: `orion-synthexis`** — deterministic pseudo-AI tiers
  answer first (cache, rules, symbolic math/units/dates,
  conversational dialogue, tool routing, extractive summaries);
  genuinely open-ended work escalates to the KeimKern core.
  `orion-synthexis-pseudo` never generates. Every response carries
  tier attribution (`tier` / mechanism / confidence / expert wakes),
  so the GUI can show *which* tier answered.
- **Checkpoint:** `keimkern-scaled.ckpt` (scaled core: hidden 192,
  vocab 2048, basis_k 3, rank 12; 582,436 B learned payload as
  measured in the Synthexis repo).
- **Seeded weights are held back.** No seeded flagship models, sources,
  or seeded-model licenses ship in the image (project MIT only).
  Users seedify their own models on their own machine; the source
  model's license travels with the seed. See the Synthexis repo's
  `docs/seedify-your-own.md`.

Endpoints used by the kiosk GUI: `GET /health`, `GET /v1/models`,
`POST /v1/chat/completions` (OpenAI chat shape, SSE streaming
supported). Live host smoke receipts:
[`docs/SYNTHEXIS_RUNNER_SMOKE.md`](docs/SYNTHEXIS_RUNNER_SMOKE.md).

## The OS

- Debian 13 (trixie) amd64 hybrid live image; BIOS/UEFI boot entries;
  volatile by default, opt-in persistence for `/home/appliance`
  ([`docs/BOOT_IMAGE.md`](docs/BOOT_IMAGE.md)).
- Single Wayland kiosk: greetd + Cage presenting one maximized GUI,
  with the 2026-12-04 boot fix (`_greetd` fallback user, greetd
  ordered after logind/D-Bus, `render`/`input` groups, seatd,
  launcher diagnostics). If it hangs, follow
  [`docs/WAYLAND_BOOT_DIAGNOSTICS.md`](docs/WAYLAND_BOOT_DIAGNOSTICS.md).
- Hardware optimizations, all **unmeasured on the N4000** (no boot or
  speed claim — only booting the image on the laptop proves boot):
  performance governor + UHD 600 locked to 650 MHz
  (`n4000-tune.service`, best-effort, never fails boot);
  `transparent_hugepage=always i915.enable_guc=2 mitigations=off`;
  `vm.swappiness=20`, `vm.page-cluster=0`; ZRAM zstd 2 GB at swap
  priority 100, eMMC overflow at 50, dedicated microSD raw-block swap
  at 10 (the helper never formats; only devices already carrying a
  swap signature are activated); safe one-click microSD format
  (removable MMC only, never the internal eMMC `mmcblk0`, never
  USB/NVMe, two-step confirm, fail closed); wired USB clustering —
  an Android phone attached by USB cable becomes a full Synthexis
  runner node via ADB zero-install ephemeral push
  (`/data/local/tmp/stanbeyond-synthexis/`, device loopback
  `127.0.0.1:8765`, `adb forward tcp:18765`), generation-capable
  requests prefer the node, `orion-synthexis-pseudo` stays local,
  one pre-response fallback, honest 503 if both are down, badge
  Standalone/Cluster·N/pending. Wired only, no installed app, no
  seeded weights pushed; design + on-device checklist:
  [`docs/USB_CLUSTERING.md`](docs/USB_CLUSTERING.md), mock-peer
  harness `smoke/cluster-mock-peer.sh`. Not yet proven on a real
  phone.
  Detail: [`variants/wayland-kiosk/README.md`](variants/wayland-kiosk/README.md).

## Hardware truth

The Celeron N4000 (Goldmont Plus) has **no AVX** — SSE4.2/AES/SHA are
its ceiling. The runner is therefore built with
`RUSTFLAGS="-C target-cpu=goldmont-plus"`, and the smoke receipts
include an objdump VEX/AVX scan of the resulting binary. Any claim
that this CPU supports AVX is wrong; do not build or document an AVX
path for it. Numbers in these docs are measured-only and labeled with
where they were measured; host numbers are not N4000 numbers.

## Building the image

```sh
scripts/build-wayland-kiosk-image.sh
scripts/verify-wayland-kiosk-image.sh stanbeyond-appliance-wayland-kiosk-amd64.hybrid.iso
```

Host prerequisites, failure modes, and the runner-staging step are in
[`docs/ISO_BUILD_RUNBOOK.md`](docs/ISO_BUILD_RUNBOOK.md). ISO files are
kept out of the source tree and are not committed to Git.

## Docs map

- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) — OS/runner split and interfaces
- [`docs/PROJECT_STATUS.md`](docs/PROJECT_STATUS.md) — status, limits, history note
- [`docs/BOOT_IMAGE.md`](docs/BOOT_IMAGE.md) — image, persistence, tuning, SD format
- [`docs/ISO_BUILD_RUNBOOK.md`](docs/ISO_BUILD_RUNBOOK.md) — building on a Debian host
- [`docs/SYNTHEXIS_RUNNER_SMOKE.md`](docs/SYNTHEXIS_RUNNER_SMOKE.md) — live runner receipts
- [`docs/WAYLAND_BOOT_DIAGNOSTICS.md`](docs/WAYLAND_BOOT_DIAGNOSTICS.md) — on-laptop boot checklist
- [`docs/USB_CLUSTERING.md`](docs/USB_CLUSTERING.md) — wired USB clustering design (supersedes USB_ADB_DETECTION.md)
- [`docs/BENCHMARK_PLAN.md`](docs/BENCHMARK_PLAN.md) /
  [`docs/PUBLIC_BENCHMARKS.md`](docs/PUBLIC_BENCHMARKS.md) — measuring on the real N4000

## License

Project-authored source code is MIT, Copyright (c) 2026 Stanley F.
Garland; see [`LICENSE`](LICENSE). That does not relicense the OS
images or third-party components: Debian packages keep their licenses
(`/usr/share/doc/` in the image), `firmware-intel-graphics` is
separately licensed binary firmware, and the Synthexis runner is MIT
with its own notices. Seeded-model licenses are not shipped; a seed
you make carries its source model's license. See
[`THIRD-PARTY-NOTICES.md`](THIRD-PARTY-NOTICES.md) and
[`docs/DEPENDENCY-LICENSE-INVENTORY.md`](docs/DEPENDENCY-LICENSE-INVENTORY.md).
