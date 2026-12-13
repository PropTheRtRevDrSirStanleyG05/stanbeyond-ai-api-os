# Boot image — Debian Wayland kiosk + Synthexis runner

The image is a Debian 13 (`trixie`) amd64 hybrid live ISO: BIOS/UEFI
boot entries, the Wayland kiosk session (greetd + Cage, one maximized
GUI as the unprivileged `appliance` user), the Synthexis runner
(`seedcore-lab` on loopback `127.0.0.1:8765`, checkpoint
`keimkern-scaled.ckpt`, default model `orion-synthexis`), N4000
tuning, and tiered swap. It is an appliance userspace on Debian's
distribution kernel — not a custom kernel, installer, or direct
DRM/KMS application. Seeded model weights are not packaged (held
back; seedify your own — the source license travels with the seed).

**No boot claim:** static verification and host/QEMU results do not
prove the image boots on the HP Stream / N4000. Only booting it there
does. If it hangs after `graphical.target`, follow
[`WAYLAND_BOOT_DIAGNOSTICS.md`](WAYLAND_BOOT_DIAGNOSTICS.md).

## Build and verify

On a Debian/Ubuntu x86-64 build host (prerequisites and failure modes:
[`ISO_BUILD_RUNBOOK.md`](ISO_BUILD_RUNBOOK.md)):

```sh
scripts/build-wayland-kiosk-image.sh
scripts/verify-wayland-kiosk-image.sh stanbeyond-appliance-wayland-kiosk-amd64.hybrid.iso
```

The builder stages the kiosk GUI, the `seedcore-lab` runner built
with `RUSTFLAGS="-C target-cpu=goldmont-plus"` (the N4000 has **no
AVX**; SSE4.2/AES/SHA is its ceiling — the runner binary is
VEX-scanned, see [`SYNTHEXIS_RUNNER_SMOKE.md`](SYNTHEXIS_RUNNER_SMOKE.md)),
`keimkern-scaled.ckpt`, greetd/Cage session files, N4000 tuning,
tiered-swap and safe-SD-format helpers, and license notices, then
runs live-build and the verifier. The runner binds loopback only;
the image must never expose it to a LAN, tunnel, or reverse proxy.

## Boot behavior

- greetd takes tty1 and starts the GUI through Cage; if the session
  exits, greetd falls back to its text greeter as `_greetd`.
- Boot fix (2026-12-04): `_greetd` fallback user (the previously
  configured name does not exist on Debian); greetd ordered after
  `systemd-logind.service` and D-Bus; live user in `render` and
  `input` groups (`live-config.user-default-groups`); `seatd`,
  `libpam-systemd`, `libwayland-egl1` explicit; launcher guarantees
  `XDG_RUNTIME_DIR`, checks `/dev/dri/card0` and the GUI binary, logs
  every attempt to `~/stanbeyond-kiosk.log`.
- The runner starts headless on `127.0.0.1:8765`; the GUI checks
  `GET /health` and surfaces runner failure instead of answering
  locally. Every chat answer carries tier attribution from the
  runner (pseudo-AI tier vs KeimKern core escalation).
- Kiosk/demo setup with automatic local login; no passwords, network
  credentials, or seeded weights embedded. The live session has no
  `sudo` except the single-purpose SD-format helper rule.

## Optional persistent data

The default GRUB choice, **Live system (amd64)**, is volatile. To
retain the appliance user's files, create a separate ext4 filesystem
labeled `STANBEYOND_DATA` with `persistence.conf` in its root:

```text
/home/appliance
```

and choose **Live system (amd64, persistent data)** at boot. Only
`/home/appliance` is retained; the base OS stays ephemeral. The data
volume is **not encrypted**. Helper for a test image file (refuses to
overwrite; default 2048 MiB):

```sh
scripts/create-persistence-image.sh ./stanbeyond-data.img 8192
```

The helper does not repartition or format physical devices.

## N4000 tuning and tiered swap (unmeasured on the N4000)

All of this is **unmeasured on the target laptop** — no speed result
is claimed. Full detail:
[`../variants/wayland-kiosk/README.md`](../variants/wayland-kiosk/README.md).

- `n4000-tune.service` (best-effort, never fails boot): performance
  governor on every core; UHD 600 locked to 650 MHz. RAPL PL1/PL2 not
  raised by default (6 W fanless part); opt-in via
  `/etc/default/stanbeyond-n4000-tune` after checking temperatures.
- Kernel command line: `transparent_hugepage=always i915.enable_guc=2
  mitigations=off`. `i915.enable_rc6=0` is deliberately not a default
  (raises idle power draw).
- `vm.swappiness=20`, `vm.page-cluster=0`.
- Swap tiers: ZRAM zstd 2 GB priority **100** → eMMC overflow
  partition **50** → dedicated microSD raw-block swap **10**. The
  tiered-swap helper only activates devices already carrying a swap
  signature and never formats anything; absent devices are skipped
  with exit 0, so swap can never fail the boot. No swap on USB.

## Safe microSD format (one-time, destroys card data)

Use the GUI panel **"Format SD card for swap (destroys all data on
the card)"**. Eligible only: removable MMC whole disk `/dev/mmcblkN`
with N ≥ 1 (usually `mmcblk1` on the HP Stream), unmounted,
unpartitioned, 4 GiB–1 TiB. Never eligible: internal eMMC
(`mmcblk0`), USB disks, NVMe, partitions, mounted or partitioned
cards. Two clicks required (**Prepare format…**, then **FORMAT
/dev/mmcblkN — destroy all data**); nothing is auto-picked or
formatted on insert/boot. The privileged helper re-checks the gate,
deactivates swap on only that device, runs `wipefs -a` + `mkswap`
(raw-block swap, no filesystem — microSD is never used as a
filesystem here), verifies `blkid TYPE=swap`, restarts tiered swap.
Fail closed: a failed verification is reported as failure.

Manual fallback (same destruction warning):

```sh
lsblk -o NAME,SIZE,TYPE,RM,MOUNTPOINT   # card must show RM=1
sudo mkswap /dev/mmcblk1
```

Never point `mkswap` at the eMMC or the boot USB stick.

## Hardware and licensing notes

Debian `linux-image-amd64`, Mesa, and `firmware-intel-graphics`
(non-free-firmware; separately licensed binary firmware, notices at
`/usr/share/doc/firmware-intel-graphics/copyright` in the image).
QEMU/llvmpipe results do not test UHD 600 hardware. Project source is
MIT; Debian packages and the Synthexis runner keep their own licenses
and notices. See [`../THIRD-PARTY-NOTICES.md`](../THIRD-PARTY-NOTICES.md)
and [`DEPENDENCY-LICENSE-INVENTORY.md`](DEPENDENCY-LICENSE-INVENTORY.md).

## References

- [Debian Live Manual: local customization](https://live-team.pages.debian.net/live-manual/html/live-manual/customizing-contents.en.html)
- [Debian `live-boot(7)` for Trixie](https://manpages.debian.org/trixie/live-boot-doc/live-boot.7.en.html)
- [Debian `persistence.conf(5)` for Trixie](https://manpages.debian.org/trixie/live-boot-doc/persistence.conf.5.en.html)
- [Debian `lb_config(1)`](https://manpages.debian.org/trixie/live-build/lb_config.1.en.html)
- [Intel Celeron N4000 specifications](https://www.intel.com/content/www/us/en/products/sku/128988/intel-celeron-processor-n4000-4m-cache-up-to-2-60-ghz/specifications.html) — SSE4.2 listed, no AVX
