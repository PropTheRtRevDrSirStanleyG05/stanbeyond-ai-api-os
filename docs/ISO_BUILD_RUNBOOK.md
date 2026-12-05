# STANBEYOND AI API OS — Debian-host ISO build runbook

Target image: **Debian Trixie Wayland kiosk ISO for the HP Stream / Intel
Celeron N4000**, built by `scripts/build-wayland-kiosk-image.sh`, verified by
`scripts/verify-wayland-kiosk-image.sh`.

Status of this host (2026-12-05): **no ISO was built here.** The original
blocker ("Ubuntu host, no live-build/debootstrap/QEMU") is now PARTLY
resolved: the toolchain installs and a Debian Trixie base system
debootstraps successfully on this host (see §5). The full
`build-wayland-kiosk-image.sh` run was NOT attempted — usage wrap-up at 85%
stopped new work. The remaining unknowns are the live-build chroot stage
and the four llama.cpp variant builds, not the bootstrap.

## 1. Host requirements

- x86_64 machine (the script refuses anything else).
- Debian Trixie (13) preferred. Ubuntu 24.04 also works for the toolchain,
  but see §5 for the two host quirks found here.
- A **regular (non-root) user** with passwordless sudo for `lb` — the build
  script refuses to run as root (`EUID 0` check) and runs
  `sudo -n true` up front.
- Network access to `https://deb.debian.org/debian/` and
  `https://security.debian.org/debian-security/` (live-build pulls Trixie),
  plus `https://github.com/ggml-org/llama.cpp.git` (the runtime build clones
  llama.cpp v1.1.0, pinned commit
  `171527522610996f5f0acf12334e185156ca8f44`).
- Disk: allow **~15 GB free** (chroot + squashfs + ISO + four llama.cpp
  build trees + the Rust `target/` tree). RAM: 8 GB works; set
  `BUILD_JOBS=2` on 4 GB hosts.
- The Android worker binary is REQUIRED by the image builders (since
  commit 64e6617): `scripts/stage-ai-worker.sh` auto-builds it from
  `scripts/build-ai-worker-android.sh` when `local/ai_worker` is missing
  (Android NDK must be present), validates it is a stripped ARM aarch64
  ELF, and stages it at `usr/share/stanbeyond/ai_worker`. If the build
  fails, the image build fails loudly with instructions instead of
  shipping a worker-less image; the only escape hatch is the explicit
  operator opt-out `STANBEYOND_SKIP_AI_WORKER=1`. The verify scripts
  require the staged worker and check it is a stripped aarch64 ELF.

## 2. Install the toolchain (Debian Trixie host)

```sh
sudo apt update
sudo apt install -y live-build debootstrap qemu-utils xorriso \
    squashfs-tools cmake git g++ libvulkan-dev shaderc spirv-headers \
    python3
```

Notes:

- `squashfs-tools` provides `mksquashfs` (needed by `lb build`) and
  `unsquashfs` (needed by `scripts/verify-wayland-kiosk-image.sh`).
- On Ubuntu 24.04 the Vulkan shader compiler package is `glslc`, not
  `shaderc`; everything else is the same name. `spirv-headers` is required
  on both: ggml-vulkan's CMake needs its CMake config file, not just the
  headers (proven 2026-12-05: without it the Vulkan configure step fails
  with `Could not find a package configuration file provided by
  SPIRV-Headers`).
- Rust: `cargo` must be on PATH (`cargo build --locked --release` runs
  first). The repo's `Cargo.lock` is pinned.
- `lb config --usage` must list `--bootloaders`; `auto/config` aborts
  otherwise ("This live-build is too old for Debian Trixie's
  trixie-security archive layout").

## 3. Build the Wayland kiosk ISO

From a clean checkout of this repo, as the regular user:

```sh
cd stanbeyond-ai-api-os
git log --oneline -1            # confirm the head you are building
scripts/build-wayland-kiosk-image.sh
```

What the script does, in order:

1. `cargo build --locked --release` (produces
   `target/release/stanbeyond-ai-appliance`).
2. Copies `config/`, `auto/`, `local/` (if present) into a temp workdir and
   stages the kiosk files (greetd config + override, kiosk launcher,
   N4000 tuning, tiered swap, USB clustering, SD-format helper + sudoers).
3. If the four staged llama.cpp runtimes are not already present in
   `config/includes.chroot/usr/local/bin/` it runs
   `scripts/build-cpu-runtime.sh` (clones llama.cpp v1.1.0, builds generic,
   SSE4.2, goldmont-plus and Vulkan `llama-cli` variants; honour
   `BUILD_JOBS`).
4. Patches `auto/config` in the workdir only (Python: ISO volume
   `STANBEYOND_WL_KIOSK`, N4000 kernel flags `transparent_hugepage=always
   i915.enable_guc=2 mitigations=off`, kiosk user groups incl.
   `render,input`). The patch asserts each replaced string occurs exactly
   once — verified 2026-12-05 by simulation (all 5 replacements count 1).
5. `sudo lb config && sudo lb build` in the workdir.
6. Runs `scripts/verify-wayland-kiosk-image.sh` on the built ISO, then
   moves it to `stanbeyond-appliance-wayland-kiosk-amd64.hybrid.iso` in
   the repo root (it refuses to overwrite an existing output, and refuses
   the protected base/N4000 ISO paths).

Expected outputs on success: the verify script prints the El Torito /
greetd / N4000-tuning / runtime summary lines and the final
`Boot metadata:` report, and the script prints
`Built separate Wayland kiosk image: <path>`.

Then record size + hash:

```sh
ls -lh stanbeyond-appliance-wayland-kiosk-amd64.hybrid.iso
sha256sum stanbeyond-appliance-wayland-kiosk-amd64.hybrid.iso
```

Do NOT commit the ISO to git.

## 4. The N4000 image

`scripts/build-n4000-image.sh` is a DIFFERENT script family: it starts from
the already-built general-purpose
`stanbeyond-appliance-amd64.hybrid.iso` (built by
`scripts/build-live-image.sh`) and derives the N4000 variant from it. It
was NOT attempted here — there is no base ISO on this host. Build the
Wayland kiosk ISO first; the N4000 variant needs the base live image
built separately.

## 5. What was proven on this (Ubuntu 24.04) host, 2026-12-05

All commands below were run as root in this sandbox. Results, in order:

1. `apt-get install -y live-build debootstrap qemu-utils xorriso` — OK.
   Also installed: `cmake git g++ libvulkan-dev glslc spirv-headers
   python3 squashfs-tools`.
2. `bash -n` on `scripts/build-wayland-kiosk-image.sh`,
   `verify-wayland-kiosk-image.sh`, `build-n4000-image.sh`,
   `verify-n4000-image.sh` — all OK.
3. `auto/config` Python patch simulation — all 5 replacements occur
   exactly once; patched config carries `STANBEYOND_WL_KIOSK` and the
   `render,input` user-default-groups.
4. `debootstrap --variant=minbase --arch=amd64 trixie <target>
   https://deb.debian.org/debian/` — **FAILED twice, then SUCCEEDED**
   (see §6 for why). Successful target:
   `~/workspace/r3-iso/deb-test3`, 220 MB, `I: Base system installed
   successfully.`, `dpkg 1.22.22`, `/etc/debian_version` = `13.8`.
   `chroot <target> /bin/true` works.

The full `build-wayland-kiosk-image.sh` was NOT run here.

## 6. Known failure modes and fixes

### 6.1 `chown: changing ownership of '/var/mail': Operation not permitted` during debootstrap

Symptom: debootstrap extracts all packages, then fails at
`chroot ... dpkg --force-depends --install
.../base-files_13.8+deb13u8_amd64.deb` with
`chown: changing ownership of '/var/mail': Operation not permitted`
(the base-files postinst chowns `/var/mail`).

Cause on this host: the sandbox's `/home/hatch` overlay mount refuses
`chown` on (a) any file carrying `user.hatch_tainted.*` xattrs and (b) any
file under a directory with the setgid bit set. `~/workspace` itself is
mode `2770` (setgid), and every directory created under it with plain
`mkdir` inherits setgid (`2755`/`2700`), so a debootstrap target created
with `mkdir -p` under it is poisoned all the way down.

Fix: put the build workdir under a directory WITHOUT the setgid bit.
Verified: a target created with `mkdir` inside a `770` (non-setgid)
directory debootstrapped cleanly, while the identical command into a
`2700` directory failed at base-files. For the build script this means
setting `TMPDIR` to a non-setgid directory, because the script creates
its workdir with `mktemp -d "${TMPDIR:-/tmp}/stanbeyond-wayland-kiosk.XXXXXX"`
and `mktemp` inherits setgid from its parent:

```sh
mkdir -p ~/no-sgid-tmp        # create it, then:
chmod g-s ~/no-sgid-tmp       # make sure no setgid bit (mkdir under a
                              # setgid parent inherits it — check with stat)
stat -c '%a %n' ~/no-sgid-tmp # must print 755, NOT 2755
TMPDIR=~/no-sgid-tmp scripts/build-wayland-kiosk-image.sh
```

On a normal Debian host this quirk does not exist — `~/workspace`-style
setgid parents and the taint xattrs are sandbox-specific — but if you ever
see the `/var/mail` chown failure, check `stat -c '%a'` on the target
directory chain first.

### 6.2 `/dev/null` is a regular file inside the chroot, not a device node

`mknod` is blocked in this sandbox (`mknod /tmp/x c 1 3` →
`Operation not permitted`, even inside `unshare -rm`). debootstrap
therefore cannot create `/dev/null`, `/dev/zero`, etc.; in the successful
run `/dev/null` ended up as a regular empty file and `/dev/console` is
absent. The base system still installed, and `chroot ... echo hi >
/dev/null` works — but writes to that fake `/dev/null` accumulate in a
regular file instead of being discarded, and reads from a fake
`/dev/zero` return EOF instead of zeros. live-build bind-mounts the host
`/dev` into the chroot for its own chroot stages, which should shadow
this, but if a later stage misbehaves, check
`stat -c '%F' <chroot>/dev/null` first. On a normal Debian host with
`CAP_MKNOD` this does not happen.

### 6.3 Script refuses to run as root; `sudo` may be unusable

`scripts/build-wayland-kiosk-image.sh` exits 2 as root
(`Run this script as a regular user; it invokes sudo only for
live-build`). In this sandbox `sudo` is additionally broken by the
`no new privileges` flag (`sudo: The "no new privileges" flag is set`).
On a normal host, run as a regular user with passwordless sudo. Do NOT
"fix" this by editing the script on the build host — if you must run as
root (sandbox only), patch the EUID check in a throwaway copy and
replace the `sudo -n` calls with direct invocations, and record that the
ISO was built from a modified script.

### 6.4 `chown` of the repo copy to another user fails under `/home/hatch`

`chown -R builder <copy>` fails on the copied tree here (taint xattrs, §6.1).
Do not fight it: either build as root per §6.3 (sandbox only) or create
the build user's copy with a method that does not carry the xattrs
(plain per-file `cp` to a non-tainted location worked; `cp -r` of a
directory under `/home/hatch` did not).

### 6.5 Missing tools

- `Missing required command: cargo` — install Rust / put
  `~/.cargo/bin` on PATH.
- `Missing required command for the Vulkan runtime variant: glslc` /
  SPIRV-Headers CMake config — install `libvulkan-dev glslc
  spirv-headers` (Ubuntu) or `libvulkan-dev shaderc spirv-headers`
  (Debian); see §2.
- `unsquashfs` not found (verify script) — install `squashfs-tools`.

## 7. Troubleshooting checklist (Debian host)

| Symptom | Check / fix |
|---|---|
| `This live-build is too old ...` | Upgrade `live-build` (needs `--bootloaders` support) |
| `Missing required command: lb` | `apt install live-build` |
| `chown ... /var/mail: Operation not permitted` | §6.1 — target under a setgid directory; use a non-setgid `TMPDIR` |
| `Could not create /dev/ptmx, falling back to symlink` | Harmless warning if the build completes; see §6.2 if later stages fail |
| `Could not find a package configuration file provided by SPIRV-Headers` | `apt install spirv-headers` (§6.5) |
| `Pinned llama.cpp commit mismatch` | `build-cpu-runtime.sh` re-clones; check network to github.com |
| Verify script: `Expected live-root file is missing: ...` | The ISO built but is missing a staged file — check the `lb build` log for the failed `install` step |
| Verify script: `Old desktop/session file unexpectedly remains` | A LightDM/Openbox file leaked into `config/includes.chroot` — the build script removes them; check for a stale `local/` overlay |

## 8. After a successful build

1. Run the verify script end-to-end (the build script already does) and
   keep its full output.
2. Record ISO path, size, SHA-256.
3. Flash to USB (e.g. `sudo dd if=<iso> of=/dev/sdX bs=4M
   status=progress conv=fsync`, or Balena Etcher) and boot the HP Stream.
   The boot fix (greetd `_greetd` fallback user, logind/D-Bus ordering,
   `render`/`input` groups, kiosk launcher preflight + log at
   `~/stanbeyond-kiosk.log`) is only PROVEN when the laptop reaches the
   GUI — no claim of a working boot until Stanley boots it on the laptop.
4. Do NOT push/tag/release from the build host unless Stanley says so.
