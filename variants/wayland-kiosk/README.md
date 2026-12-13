# Wayland kiosk variant — the appliance session

This is the appliance image: Debian live boot, unprivileged
`appliance` account, greetd + Cage presenting the kiosk GUI, and the
Synthexis KeimKern Studio runner (`seedcore-lab --serve
127.0.0.1:8765 --checkpoint keimkern-scaled.ckpt`, default model
`orion-synthexis`, tier attribution on every answer) as the only AI
engine. This repo owns the OS and hardware optimizations; Synthexis
owns intelligence. The runner binds loopback only — never LAN, tunnel,
or proxy. Seeded weights are held back (seedify your own; the source
license travels with the seed). The N4000 has **no AVX**; the runner
is built `target-cpu=goldmont-plus` and VEX-scanned
([`docs/SYNTHEXIS_RUNNER_SMOKE.md`](../../docs/SYNTHEXIS_RUNNER_SMOKE.md)).

## Startup design

`greetd` takes over tty1 and starts the GUI through `Cage`, a Wayland kiosk compositor that presents one maximized application. The app runs as the existing `appliance` user. If the kiosk session exits, `greetd` falls back to its included text greeter (as the `_greetd` user — the account Debian's greetd package actually creates). This remains a normal compositor-based GUI session; it is not a framebuffer-only or direct DRM/KMS application.

## Boot fix (2026-12-04)

The first real-hardware boot reached `graphical.target` and started
`greetd.service`, then stayed on the boot log with no GUI and no login
prompt. The audit found four stacked faults in the startup chain, all
fixed in this variant:

1. **Fallback user did not exist.** `config.toml` named `greeter`; no
   such user exists on Debian, so the agreety fallback could never
   start. Fixed to `_greetd`.
2. **greetd raced logind.** The upstream unit only orders after
   `systemd-user-sessions.service`, and greetd was observed starting
   before `systemd-logind.service` finished, so the session could
   launch with no registered logind seat for Cage/libseat. The
   override now orders after logind and D-Bus (and resets the upstream
   tty7 ordering to tty1).
3. **Live user lacked device groups.** live-config's default groups
   omit `render` and `input`, so Cage could not open
   `/dev/dri/renderD128` or `/dev/input/*` without a logind seat
   handing it descriptors. The kiosk build now adds both groups via
   `live-config.user-default-groups` on the kernel command line.
4. **No diagnostics.** The launcher now guarantees `XDG_RUNTIME_DIR`
   exists, checks for `/dev/dri/card0` and the GUI binary, and logs
   every attempt to `~/stanbeyond-kiosk.log` and the journal. `seatd`,
   `libpam-systemd`, and `libwayland-egl1` are now explicit packages.

If the rebuilt image still hangs, follow
[`docs/WAYLAND_BOOT_DIAGNOSTICS.md`](../../docs/WAYLAND_BOOT_DIAGNOSTICS.md)
on the laptop; it has the exact commands and what each answer means.
A boot on the N4000 is only established by booting there — the QEMU
result below and static verification do not prove it.

## N4000 hardware tuning and tiered swap (2026-12-05)

For the HP Stream target (Celeron N4000, UHD 600, 4GB RAM). All of
this is **unmeasured on the N4000**: no laptop test has happened, so
no speed or token result is claimed.

**Applied at boot:**

- `n4000-tune.service` runs `/usr/local/bin/stanbeyond-n4000-tune`:
  performance governor on every core, and the UHD 600 locked to
  650MHz (`gt_min_freq_mhz` and `gt_boost_freq_mhz`). Best-effort only;
  a missing sysfs path is logged and the unit still exits 0.
- Kernel command line (kiosk and N4000 images only; the standard image
  is unchanged): `transparent_hugepage=always i915.enable_guc=2
  mitigations=off`.
- `etc/sysctl.d/99-n4000.conf`: `vm.swappiness=20`,
  `vm.page-cluster=0`. Transparent hugepages are a kernel-command-line
  setting, not a sysctl, which is why they live in the GRUB flags.
- ZRAM via Debian Trixie's `zram-tools`: zstd, 50% of RAM (2GB on
  4GB), priority **100** — the first swap tier.

**Tiered disk-backed swap** (`stanbeyond-tiered-swap.service`, plus a
udev rule that re-runs it when a microSD card is inserted):

| Tier | Device | Priority |
| --- | --- | --- |
| ZRAM (zstd, 2GB) | RAM | 100 |
| eMMC overflow | existing swap partition on the non-removable MMC device | 50 |
| Dedicated microSD, raw block | removable MMC device with a swap signature | 10 |

The helper **never formats anything**: a device is only swapped on if
`blkid` already reports a swap signature on it. A card with a
filesystem, or an eMMC with no swap partition, is logged and skipped,
and every swap service exits 0 when its device is absent, so swap can
never fail the boot.

**One-time microSD preparation** — use the GUI, not the terminal. In
the appliance console, open **"Format SD card for swap (destroys all
data on the card)"**. The panel lists eligible cards only, shows the
device path, vendor/model, size, and current filesystem, and requires
two clicks: **Prepare format…**, then **FORMAT /dev/mmcblkN — destroy
all data**. Nothing is formatted on insert, on boot, or on selection.

Which cards can be formatted, and which can never be:

- **Eligible:** a removable MMC whole disk, `/dev/mmcblkN` with `N >= 1`
  (on the HP Stream the card is usually `/dev/mmcblk1`), unmounted,
  unpartitioned, 4 GiB–1 TiB. A card with a filesystem but no partitions
  is fine — the format wipes it.
- **Never eligible:** the internal eMMC (`/dev/mmcblk0`, even if its
  removable flag reads oddly), any USB disk (`sda`, `sdb`, … — so an
  external SSD can never be selected), any NVMe drive, any partition
  (`mmcblk1p1`), any mounted device, and any partitioned card. If two
  cards are inserted, both are listed and you must pick one by exact
  device path — the panel never auto-picks.
- **Telling eMMC from SD:** `lsblk -o NAME,SIZE,TYPE,RM,MOUNTPOINT`
  shows the eMMC as `mmcblk0` with `RM=0` and the card as `mmcblk1`
  (or higher) with `RM=1`. When in doubt, remove the card, run `lsblk`
  again, and confirm the entry that disappeared is the one you format.

What the format does, once confirmed: the privileged helper
(`/usr/local/bin/stanbeyond-sd-format`, run as root via a sudoers rule
that permits the kiosk user exactly that helper) re-checks the gate,
deactivates swap on ONLY that device if it is active, runs `wipefs -a`
then `mkswap` on the whole device (raw-block swap, no filesystem),
verifies with `blkid TYPE=swap`, and restarts the tiered-swap service
so the card is picked up at priority 10. Every step is logged in the
panel. If verification fails, the panel reports failure and the card
must not be treated as swap.

Manual fallback (same result, same destruction warning) if the GUI
action is unavailable:

```sh
lsblk -o NAME,SIZE,TYPE,RM,MOUNTPOINT
sudo mkswap /dev/mmcblk1
```

Check `lsblk` shows `RM=1` for that device before running `mkswap`;
never point it at the eMMC or the boot USB stick. An eMMC overflow
partition, if wanted, must likewise be created by hand — the image
never repartitions a disk.

**USB storage:** a udev rule mounts USB block partitions
read-only (`ro,noatime`) at `/mnt/usb_models` for user files (e.g. a
seeded-expert library the user seedified themselves), first device
only. No swap or page pool is ever written to the USB SSD.

## Synthexis KeimKern runner (2026-12-13)

Synthexis KeimKern Studio is the image's only AI runner; the OS scope
is the OS plus hardware optimizations. `stanbeyond-synthexis.service`
runs `seedcore-lab --serve 127.0.0.1:8765` (loopback only) as the
dedicated `stanbeyond-synthexis` system user, with the KeimKern core
checkpoint at `/usr/share/stanbeyond/synthexis/keimkern-scaled.ckpt`
and the user-seeded-expert library at
`/var/lib/stanbeyond/synthexis/library` — volatile on the live overlay
by default, persistent when booted with the opt-in `STANBEYOND_DATA`
entry. Seeded flagship weights/sources/licenses are held back and
never ship; users seedify their own models into the library. The
kiosk does not depend on the runner: greetd/Cage and the GUI boot
whether or not it is up. The binary is built at image-build time from
pinned Synthexis v0.2.0 source with `-C target-cpu=goldmont-plus`
(the N4000 has no AVX; the staging script records an objdump VEX
count — hits are runtime-dispatched dependency SIMD — and, when
qemu-x86_64 is present, gates on a no-AVX CPU-model smoke)
and `--no-default-features` (no wgpu/tree-sitter). See
`scripts/stage-synthexis-runner.sh`. Wired USB clustering (below) is
the current design; the llama-era RPC worker stays gone.

## USB clustering (wired ADB node)

Design contract: [`docs/USB_CLUSTERING.md`](../../docs/USB_CLUSTERING.md)
(supersedes the old detection-only scope). A udev rule tags the ADB
interface (`ff/42/01`) `uaccess`; the appliance polls `adb devices -l`
(only state `device` usable; detection can never fail the boot) and
brings an authorized phone up as a full Synthexis runner node: ADB
zero-install ephemeral push to
`/data/local/tmp/stanbeyond-synthexis/{seedcore-lab,keimkern-scaled.ckpt,library/}`,
device loopback `127.0.0.1:8765`, `adb forward tcp:18765`, laptop node
URL `http://127.0.0.1:18765`. Wired only, no installed app, worker
process dies on unplug (inert files remain in `/data/local/tmp`), no
seeded weights pushed, no pooled memory. Routing: pseudo stays local,
generation-capable requests prefer a healthy node, one pre-response
fallback, honest 503 both-down, `cluster` attribution, badge
Standalone/Cluster·N/pending. No real-phone proof yet.

**Deliberately not enabled by default:**

- `i915.enable_rc6=0` — the chats do not call for it as a default, and
  disabling RC6 raises idle power draw. Opt-in only: append it to the
  `bootappend-live` string in the builder if on-laptop testing shows a
  reason.
- RAPL PL1/PL2 raise — the N4000 is a 6W fanless part and the chats
  give no values, so no limit is raised. The tune helper logs the
  current limits; an owner who has checked temperatures can opt in via
  `/etc/default/stanbeyond-n4000-tune` (`STANBEYOND_RAPL_PL1_UW` /
  `STANBEYOND_RAPL_PL2_UW`, microwatts).

The N4000-focused image (built by `scripts/build-n4000-image.sh`)
carries the same tuning files and GRUB flags, installed into its
staging tree; the standard image is unchanged.

The variant removes the Xorg server, LightDM, its GTK greeter, Openbox, and the Openbox-only `python3-xdg` helper. The GUI binary keeps its Wayland and X11 support enabled, and the X11 keymap runtime library stays available. Debian Trixie's `cage` package depends on XWayland, so this removes the full Xorg desktop stack, not every X protocol component.

Configuration sources live under this directory. The package list is a variant copy of the existing appliance list with only the desktop/session choices changed. The base `config/`, both existing ISO files, and the N4000-focused build are not used as the variant's live-build workspace.

## Build and verify

From the project root, run:

```sh
scripts/build-wayland-kiosk-image.sh
scripts/verify-wayland-kiosk-image.sh stanbeyond-appliance-wayland-kiosk-amd64.hybrid.iso
```

The builder creates a disposable isolated live-build workspace, uses the already-built GUI/runner when present (otherwise it builds them — runner with `target-cpu=goldmont-plus`, VEX-scanned), verifies the resulting image, and only then moves it to the distinct output name. It refuses to overwrite any existing output and explicitly rejects either protected ISO path. The build still requires the normal Trixie live-build prerequisites, network access to Debian package mirrors if packages are not cached, and `sudo` for live-build.

Static ISO verification checks BIOS/UEFI boot metadata, the default volatile and opt-in persistence entries, the kiosk startup files, required GUI/runner artifacts (seedcore-lab + keimkern-scaled.ckpt, no seeded weights) and license notices, and the absence of the full Xorg/LightDM/Openbox desktop packages. It does not prove the image boots on a particular physical device. Any runtime boot test must be done in a separate virtual machine; do not use the N4000 laptop as a test target.

## Design references

- [Debian Trixie Cage package](https://packages.debian.org/trixie/amd64/cage): describes Cage as a single-application Wayland kiosk compositor; its package depends on XWayland.
- [Cage manual for Trixie](https://manpages.debian.org/trixie/cage/cage.1.en.html): documents `-s` for allowing VT switching and the application command syntax.
- [greetd configuration manual for Trixie](https://manpages.debian.org/trixie/greetd/greetd.5.en.html): documents tty selection, greeter and one-time initial auto-login session.
- [greetd text greeter manual for Trixie](https://manpages.debian.org/trixie/greetd/agreety.1.en.html): documents its text fallback and `--cmd` option.
