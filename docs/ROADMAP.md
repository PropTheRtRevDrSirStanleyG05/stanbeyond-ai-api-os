# Roadmap — OS + hardware only

Scope fixed 2026-12-13: this repo is the OS and hardware
optimizations; Synthexis KeimKern Studio is the AI runner
(`seedcore-lab`, loopback `127.0.0.1:8765`, default model
`orion-synthexis`, checkpoint `keimkern-scaled.ckpt`). Intelligence
roadmap items belong in the Synthexis repo, not here.

## Done / in place

- Debian 13 Wayland kiosk image (greetd + Cage), boot fix 2026-12-04,
  static verification; volatile default + opt-in persistence.
- N4000 tuning, ZRAM/tiered swap (100/50/10), safe microSD format,
  wired USB clustering design + mock-peer harness
  ([`USB_CLUSTERING.md`](USB_CLUSTERING.md)) — all unmeasured on
  hardware; no real phone has run the node yet.
- Docs sweep to the Synthexis-runner architecture + live runner
  smoke receipts (2026-12-13).

## Next (in order)

1. **Runner integration in the image:** stage `seedcore-lab`
   (built `target-cpu=goldmont-plus`, VEX-scanned) +
   `keimkern-scaled.ckpt`; supervision (start/restart, loopback
   only); GUI as a `127.0.0.1:8765` client surfacing `/health`
   failure and per-answer tier attribution.
2. **Rebuild + verify the kiosk ISO** with the runner staged;
   verifier checks runner binary, checkpoint, session files, tuning,
   and absence of seeded weights.
3. **Stanley boots it on the HP Stream** — the only boot proof.
   Checklist: [`WAYLAND_BOOT_DIAGNOSTICS.md`](WAYLAND_BOOT_DIAGNOSTICS.md).
4. **On-device measurements** per [`BENCHMARK_PLAN.md`](BENCHMARK_PLAN.md):
   boot/health timing, pseudo-tier latency, core tokens/s, RSS vs
   4 GB, thermals, swap behavior.
5. **User-seeded experts on device:** a seed the user made themselves
   (source license travels) added to the runner library within the
   4 GB budget; inactive experts cost no RAM. Seeded weights are
   never shipped by us.

## Rules that do not change

- N4000 has no AVX; nothing shipped for it may contain AVX-family
  instructions.
- Runner loopback-only; no LAN/tunnel/proxy exposure from the image.
- Measured-only numbers, labeled by where measured; no N4000 boot or
  speed claim without the laptop.
- Swap/format safety: helper never formats on its own; safe SD
  format is removable-MMC-only, two-step confirm, fail closed.
