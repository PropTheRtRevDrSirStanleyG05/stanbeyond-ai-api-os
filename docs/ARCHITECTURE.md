# Architecture — OS + hardware here, AI in Synthexis

Decision (Stanley, 2026-12-13): **synthexis-keimkern-studio is THE AI
runner for STANBEYOND AI API OS.** This repo's scope is only the OS
and hardware optimizations. Anything that thinks lives in Synthexis;
anything that boots, displays, swaps, or tunes the N4000 lives here.

## Shape

```
HP Stream (Celeron N4000, UHD 600, 4 GB RAM)
└─ Debian 13 live image (volatile default, opt-in persistence)
   ├─ greetd (tty1) → Cage (Wayland kiosk) → kiosk GUI (appliance user)
   ├─ seedcore-lab --serve 127.0.0.1:8765
   │    --checkpoint keimkern-scaled.ckpt        [Synthexis runner]
   ├─ n4000-tune.service        governor + UHD 600 @ 650 MHz
   ├─ ZRAM zstd 2 GB (prio 100) → eMMC overflow (50) → microSD raw-block (10)
   └─ USB clustering: phone node = seedcore-lab on device loopback
        127.0.0.1:8765 via ADB push + adb forward tcp:18765
        (wired only; see USB_CLUSTERING.md)
```

The GUI is a client of the runner over loopback HTTP. It holds no
inference code of its own: chat, model listing, and health all come
from `127.0.0.1:8765`. If the runner is down, the GUI must say so
(runner-health check, `GET /health`) rather than answering locally.

## Runner interface (owned by Synthexis)

- Bind: `127.0.0.1:8765` only. Loopback-only is a hard rule for the
  image: no LAN bind, no token-based remote mode, no tunnel, no
  reverse proxy. (Synthexis can bind LAN with a bearer token on other
  setups; the appliance does not use that mode.)
- `GET /health` — status, checkpoint, learned bytes, state
  bytes/agent.
- `GET /v1/models` — includes `orion-synthexis` (default) and
  `orion-synthexis-pseudo` (never generates), plus KeimKern role ids.
- `POST /v1/chat/completions` — OpenAI chat shape; `"stream": true`
  for SSE chunks ending `data: [DONE]`. Sampling fields honored:
  `temperature`, `top_p`, `max_tokens` / `max_completion_tokens`,
  `stop`, `seed`.
- **Tier attribution on every answer:** pseudo-AI tiers (cache,
  rules, symbolic, conversational, tool routing, extractive
  summaries) answer first, exact where they answer and declining
  honestly outside coverage; only open-ended work escalates to the
  KeimKern core. Responses carry the tier/mechanism/confidence and
  expert-wake count, and the GUI surfaces them — an answer without
  attribution is a bug, not a style choice.
- Checkpoint `keimkern-scaled.ckpt`: scaled KeimKern core (hidden
  192, vocab 2048, basis_k 3, rank 12; 582,436 B learned payload,
  122,944 B state/agent, measured in the Synthexis repo on its build
  host). BPE token-level; the full Chimera recurrence stack
  (State Matrix / LIV / TTT-E2E Hidden State / SuLoRA / ROSA /
  Gated DeltaNet) is Synthexis-internal and documented there.
- Seeded experts: held back. No seeded weights, sources, or
  seeded-model licenses ship in the image. A user who seedifies
  their own model (source license travels with the seed) can add it
  to the runner's library; inactive experts cost no RAM/VRAM and
  active parameters are capped (1–2B) by Synthexis policy,
  single-best first, blend only on demonstrated need.

Live receipts for this interface, built the way the image builds it:
[`SYNTHEXIS_RUNNER_SMOKE.md`](SYNTHEXIS_RUNNER_SMOKE.md).

## OS layer (owned here)

- Debian 13 (trixie) amd64 hybrid live image, BIOS/UEFI entries,
  distribution kernel — an appliance userspace, not a custom kernel,
  installer, or direct DRM/KMS app. Volatile default; opt-in
  persistence retains only `/home/appliance`
  ([`BOOT_IMAGE.md`](BOOT_IMAGE.md)).
- Wayland kiosk: greetd on tty1 starts the GUI through Cage as the
  unprivileged `appliance` user; fallback is agreety as `_greetd`.
  Boot fix (2026-12-04): `_greetd` fallback user (the old name did
  not exist on Debian), greetd ordered after `systemd-logind` and
  D-Bus, `render`+`input` groups via
  `live-config.user-default-groups`, explicit `seatd` /
  `libpam-systemd` / `libwayland-egl1`, launcher guarantees
  `XDG_RUNTIME_DIR`, checks `/dev/dri/card0` and the GUI binary, and
  logs to `~/stanbeyond-kiosk.log`. On-laptop checklist:
  [`WAYLAND_BOOT_DIAGNOSTICS.md`](WAYLAND_BOOT_DIAGNOSTICS.md).
- Runner supervision is an OS responsibility: start `seedcore-lab`
  on loopback before/with the GUI, restart on crash, and expose
  `/health` failure in the GUI. The runner must never be reachable
  off-box.

## Hardware layer (owned here)

Target: Celeron N4000 (Goldmont Plus), UHD Graphics 600, 4 GB RAM
shared with Linux, graphics, and the runner.

- **No AVX.** Goldmont Plus tops out at SSE4.2/AES/SHA. Everything
  shipped for this CPU is built without AVX-family instructions; the
  runner build uses `RUSTFLAGS="-C target-cpu=goldmont-plus"` and is
  VEX-scanned (smoke doc). Silicon caches are never counted as RAM.
- Tuning (best-effort, never fails boot, unmeasured on the N4000):
  performance governor; UHD 600 locked to 650 MHz; kernel cmdline
  `transparent_hugepage=always i915.enable_guc=2 mitigations=off`
  (`i915.enable_rc6=0` deliberately not a default — idle power);
  `vm.swappiness=20`, `vm.page-cluster=0`; RAPL limits not raised by
  default (6 W fanless part), opt-in only.
- Swap tiers: ZRAM zstd 2 GB priority 100 → eMMC overflow partition
  50 → dedicated microSD raw-block swap 10. The tiered-swap helper
  only activates devices already carrying a swap signature and never
  formats; absent devices are logged and skipped, exit 0.
- Safe microSD format: removable MMC whole disk only
  (`/dev/mmcblkN`, N ≥ 1), never internal eMMC (`mmcblk0`), never
  USB/NVMe, never a partition/mounted/partitioned card; two-step
  confirm in the GUI; privileged helper re-checks the gate,
  `wipefs -a` + `mkswap` (raw block, no filesystem), verifies
  `blkid TYPE=swap`, fail closed. Detail in
  [`../variants/wayland-kiosk/README.md`](../variants/wayland-kiosk/README.md).
- USB clustering (design contract 2026-12-13,
  [`USB_CLUSTERING.md`](USB_CLUSTERING.md)): an Android phone on a USB
  data cable becomes a second full Synthexis runner node — ADB
  zero-install ephemeral push to
  `/data/local/tmp/stanbeyond-synthexis/{seedcore-lab,keimkern-scaled.ckpt,library/}`,
  device loopback `127.0.0.1:8765`, `adb forward tcp:18765`, laptop
  node URL `http://127.0.0.1:18765`. Wired only (Wi-Fi overruled), no
  installed app, process dies on unplug (inert files remain in
  `/data/local/tmp`), no seeded weights pushed. The appliance API
  (`127.0.0.1:7870`) routes: `orion-synthexis-pseudo` stays local
  unless local is down; other chat/completions prefer a healthy
  node, one local fallback on pre-response failure, no duplicated
  output, honest 503 when both are down; `cluster:{routed_to,
  node_serial, node_label, fallback, reason}` attribution beside the
  runner's `orion_synthexis` tier block; `GET /v1/cluster`; badge
  Standalone/Cluster·N/pending with deferred switch (routing
  snapshot at request start). Mock mode
  `STANBEYOND_CLUSTER_NODE_URL` (loopback only, labelled mock) +
  `smoke/cluster-mock-peer.sh` prove routing logic on one host; no
  real-phone proof or speed claim yet. Detection (udev `ff/42/01`,
  `adb devices -l`) is step 1 of the node lifecycle, no longer the
  whole scope — `USB_ADB_DETECTION.md` is superseded.

## Boundaries

- No N4000 boot claim and no N4000 speed claim anywhere in this repo:
  only Stanley booting the image on the laptop establishes boot, and
  only measurements on that laptop establish speed
  ([`BENCHMARK_PLAN.md`](BENCHMARK_PLAN.md)).
- Host/QEMU results are labeled as such and never presented as
  target-device results.
- The runner's intelligence limits are Synthexis's to state; this
  repo repeats only its measured, attributed numbers.
