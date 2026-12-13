# ISO build runbook — Wayland kiosk image with Synthexis runner

Target: **Debian Trixie Wayland kiosk ISO for the HP Stream / Intel
Celeron N4000**, built by `scripts/build-wayland-kiosk-image.sh`,
verified by `scripts/verify-wayland-kiosk-image.sh`. The AI runner in
the image is Synthexis KeimKern Studio's `seedcore-lab` (loopback
`127.0.0.1:8765`, checkpoint `keimkern-scaled.ckpt`, default model
`orion-synthexis`); this repo builds the OS around it.

## 1. Host requirements

- x86_64 machine (the script refuses anything else).
- Debian Trixie (13) preferred; Ubuntu 24.04 works for the toolchain
  with the quirks in §5.
- A **regular (non-root) user** with passwordless sudo for `lb` — the
  build script refuses to run as root and runs `sudo -n true` up front.
- Network access to `https://deb.debian.org/debian/` and
  `https://security.debian.org/debian-security/` (live-build pulls
  Trixie). The runner is built from a local Synthexis checkout; no
  model weights are downloaded and seeded weights are never staged.
- Disk: allow **~15 GB free** (chroot + squashfs + ISO + Rust
  `target/` trees for GUI and runner). RAM: 8 GB works; set
  `BUILD_JOBS=2` on 4 GB hosts.
- Rust toolchain on PATH (`cargo`, `~/.cargo/bin`).

## 2. Install the toolchain (Debian Trixie host)

```sh
sudo apt update
sudo apt install -y live-build debootstrap qemu-utils xorriso \
    squashfs-tools git python3
```

- `squashfs-tools` provides `mksquashfs` (live-build) and
  `unsquashfs` (verify script).
- No C++ compiler, CMake, or Vulkan shader toolchain is needed for
  the runner: `seedcore-lab` is a Rust binary. (GPU kernels in
  Synthexis are optional and unproven on real adapters; the appliance
  runs the CPU path and claims no iGPU inference.)

## 3. Build the runner the way the image does

The N4000 (Goldmont Plus) has **no AVX** — SSE4.2/AES/SHA is the
ceiling — so the runner is compiled for that CPU explicitly:

```sh
cd synthexis-keimkern-studio
RUSTFLAGS="-C target-cpu=goldmont-plus" \
  cargo build --release --bin seedcore-lab
```

`goldmont-plus` is a valid rustc `target-cpu` (check:
`rustc --print target-cpus | grep goldmont`), so Rust codegen for the
runner and its Rust dependencies emits no AVX. After building, scan
the binary for VEX-encoded instructions as an audit:

```sh
objdump -d target/release/seedcore-lab | grep -cE '%ymm|%zmm'
objdump -d target/release/seedcore-lab | grep -cE '\bv[a-z0-9]+(ps|pd|ss|sd)\b'
```

Do **not** expect zero: the 2026-12-13 smoke binary contains VEX
instructions (982 `%ymm`/`%zmm` operand lines) from
runtime-dispatched SIMD variants in dependencies/std (compiled with
explicit AVX target features, selected only after CPU feature
detection) — normal for a Rust binary, and not by itself proof the
binary would fault on the N4000. It is also not proof it would not:
the staging gate is executing the exact staged binary with AVX
absent (QEMU Goldmont model or the laptop itself), not a grep count.
See the smoke doc for the measured scan.

Exact commands, build time, binary size, scan result, and live API
receipts from the 2026-12-13 host smoke:
[`SYNTHEXIS_RUNNER_SMOKE.md`](SYNTHEXIS_RUNNER_SMOKE.md). Stage
`seedcore-lab` and `keimkern-scaled.ckpt` into the image; never stage
seeded expert weights, sources, or seeded-model licenses (held back;
users seedify their own).

## 4. Build the Wayland kiosk ISO

From a clean checkout of this repo, as the regular user:

```sh
cd stanbeyond-ai-api-os
git log --oneline -1            # confirm the head you are building
scripts/build-wayland-kiosk-image.sh
```

What the script does, in order:

1. Builds/stages the kiosk GUI and the Synthexis runner (§3) with the
   checkpoint.
2. Copies `config/`, `auto/`, `local/` (if present) into a temp
   workdir and stages the kiosk files (greetd config + override,
   kiosk launcher, N4000 tuning, tiered swap, SD-format helper +
   sudoers, USB-ADB udev rules for clustering node detection;
   design: [`USB_CLUSTERING.md`](USB_CLUSTERING.md)).
3. Patches `auto/config` in the workdir only (ISO volume
   `STANBEYOND_WL_KIOSK`, N4000 kernel flags
   `transparent_hugepage=always i915.enable_guc=2 mitigations=off`,
   kiosk user groups incl. `render,input`). Each replacement is
   asserted to occur exactly once.
4. `sudo lb config && sudo lb build` in the workdir.
5. Runs `scripts/verify-wayland-kiosk-image.sh` on the built ISO,
   then moves it to
   `stanbeyond-appliance-wayland-kiosk-amd64.hybrid.iso` in the repo
   root (refuses to overwrite an existing output).

Then record size + hash; do NOT commit the ISO to git:

```sh
ls -lh stanbeyond-appliance-wayland-kiosk-amd64.hybrid.iso
sha256sum stanbeyond-appliance-wayland-kiosk-amd64.hybrid.iso
```

## 5. What was proven on the sandbox (Ubuntu 24.04) host, 2026-12-05

1. `apt-get install -y live-build debootstrap qemu-utils xorriso
   squashfs-tools python3` — OK.
2. `bash -n` on the build/verify scripts — OK.
3. `auto/config` patch simulation — all replacements occur exactly
   once; patched config carries `STANBEYOND_WL_KIOSK` and the
   `render,input` user-default-groups.
4. `debootstrap --variant=minbase --arch=amd64 trixie <target>
   https://deb.debian.org/debian/` — failed twice, then succeeded
   (§6.1): 220 MB target, `Base system installed successfully.`,
   `dpkg 1.22.22`, `/etc/debian_version` = `13.8`.

A Wayland kiosk ISO was subsequently built and statically verified
2026-12-05 (757,428,224 B, SHA-256
`a50f3a762da21bc3be96b60b23f650cf5ce683037caed6858fdbca51c556bfba`)
under the previous architecture. That proves packaging, not boot:
**no N4000 boot or speed claim** until Stanley boots an image on the
laptop.

## 6. Known failure modes and fixes

### 6.1 `chown: changing ownership of '/var/mail': Operation not permitted` during debootstrap

Sandbox-specific: the `/home/hatch` overlay refuses `chown` under
setgid directories, and `~/workspace` is mode `2770`, so a debootstrap
target created under it is poisoned all the way down. Fix: build
under a non-setgid directory — set `TMPDIR` accordingly (the script
creates its workdir with `mktemp -d` under `${TMPDIR:-/tmp}`):

```sh
mkdir -p ~/no-sgid-tmp
chmod g-s ~/no-sgid-tmp
stat -c '%a %n' ~/no-sgid-tmp   # must print 755, NOT 2755
TMPDIR=~/no-sgid-tmp scripts/build-wayland-kiosk-image.sh
```

On a normal Debian host this quirk does not exist; if you see the
`/var/mail` chown failure, check `stat -c '%a'` on the target chain.

### 6.2 `/dev/null` is a regular file inside the chroot

`mknod` is blocked in the sandbox, so debootstrap cannot create
device nodes; `/dev/null` ended up a regular file (writes accumulate
instead of discarding). live-build bind-mounts host `/dev` for its
chroot stages, which should shadow this; if a stage misbehaves,
check `stat -c '%F' <chroot>/dev/null`. Normal Debian hosts with
`CAP_MKNOD` are unaffected.

### 6.3 Script refuses to run as root; `sudo` may be unusable

The script exits 2 as root by design. In the sandbox `sudo` is also
broken by the `no new privileges` flag. On a normal host, run as a
regular user with passwordless sudo. Do not "fix" this by editing the
script on the build host; a sandbox-only root build must patch a
throwaway copy and record that the ISO came from a modified script.

### 6.4 `chown` of a repo copy fails under `/home/hatch`

Same overlay cause as §6.1. Build as the owning user, or copy per-file
to a non-tainted location; do not fight `chown -R` on the copied tree.

### 6.5 Missing tools

- `Missing required command: cargo` — install Rust / put
  `~/.cargo/bin` on PATH.
- `unsquashfs` not found (verify script) — install `squashfs-tools`.
- `rustc --print target-cpus` has no `goldmont-plus` — toolchain too
  old; update Rust rather than falling back to an AVX-capable
  baseline (the N4000 cannot run it).

## 7. Troubleshooting checklist

| Symptom | Check / fix |
|---|---|
| `This live-build is too old ...` | Upgrade `live-build` (needs `--bootloaders`) |
| `Missing required command: lb` | `apt install live-build` |
| `chown ... /var/mail: Operation not permitted` | §6.1 — non-setgid `TMPDIR` |
| Verify: `Expected live-root file is missing: ...` | Check the `lb build` log for the failed install/staging step (runner binary + checkpoint included) |
| Verify: `Old desktop/session file unexpectedly remains` | LightDM/Openbox file leaked into `config/includes.chroot`; check for a stale `local/` overlay |
| Runner VEX scan nonzero (§3) | Expected from runtime-dispatched dependency variants; gate is executing the staged binary with AVX absent (QEMU Goldmont / laptop), not a zero grep |
| GUI up, chat dead | Runner health: `curl http://127.0.0.1:8765/health` on the device; see WAYLAND_BOOT_DIAGNOSTICS.md |

## 8. After a successful build

1. Keep the verify script's full output; record ISO path, size,
   SHA-256.
2. Flash to USB (`sudo dd if=<iso> of=/dev/sdX bs=4M status=progress
   conv=fsync`, or Balena Etcher) and boot the HP Stream. Boot is
   only proven when the laptop reaches the GUI and
   `curl http://127.0.0.1:8765/health` answers there.
3. Do not push/tag/release unless Stanley says so.
