# Bootable live-image milestone

This milestone produces a Debian 13 (`trixie`) amd64 hybrid live image. The ISO has BIOS/UEFI boot entries, the Rust GUI, a pinned llama.cpp CPU CLI, the runtime dependencies and license notices, and an unprivileged `appliance` graphical session. A Sandbox-only QEMU TCG boot previously mounted the live filesystem and launched the GUI; that test used QEMU's Denverton CPU model, not the target laptop. This remains an appliance-style userspace on Debian's distribution kernel, not a custom kernel, installer, or direct DRM/KMS application.

The library-enabled image was rebuilt on 2026-11-30 after the private prompt-file and local GGUF library/import changes. `scripts/verify-live-image.sh stanbeyond-appliance-amd64.hybrid.iso` passed, checking BIOS/UEFI boot metadata, the volatile default and opt-in persistence entries, and packaged application/runtime/session files. The refreshed image also reached the graphical AI Appliance Console in Sandbox-only QEMU 8.2.2 using TCG, a virtual Denverton CPU, 4 GiB RAM, and two vCPUs after about 5½ minutes. A kernel backtrace/watchdog diagnostic and slow `live-config` startup appeared before the guest recovered; the desktop reported llvmpipe. This confirms boot-to-GUI in that virtual configuration only, not the N4000 laptop or Intel UHD 600 hardware. Static verification remains a separate packaging check, not a runtime boot test.

After adding the Qwen3-0.6B Q8_0 support profile, the live ISO was rebuilt successfully on 2026-11-30. `scripts/verify-live-image.sh stanbeyond-appliance-amd64.hybrid.iso` passed again: it confirmed BIOS/UEFI metadata and both boot entries, the profile-enabled Rust GUI and profile documentation, and the pinned llama.cpp CPU runtime. It found no `.gguf`, `.safetensors`, or `.ggml` model-weight files in the embedded filesystem. This current profile-enabled ISO was then booted through QEMU's BIOS path in sandbox-only QEMU 8.2.2 using TCG, 4 GiB RAM, two virtual Denverton CPUs, a read-only ISO, no virtual hard disk, and networking disabled. The GRUB menu has no automatic timeout, so Enter selected the default volatile live entry. A screen capture about 380 seconds after selection showed the AI Appliance Console running on Debian 13 with the guest reporting an Intel Atom Denverton CPU and llvmpipe graphics; QEMU's TCG log contained unsupported CPUID-feature warnings that did not prevent boot. This demonstrates BIOS-path boot-to-GUI only in that virtual configuration; UEFI boot remains statically verified only. It does not validate the N4000/UHD 600 hardware, model inference, or performance; no model weights were downloaded or loaded, and the owner's N4000 laptop was not accessed or tested.

## Build and verify in the Sandbox

On a Debian/Ubuntu build host, use a current Trixie-compatible `live-build` plus `debootstrap`, `debian-archive-keyring`, `xorriso`, `squashfs-tools`, `e2fsprogs`, Rust/Cargo, CMake, Git, and a C++ compiler. The configuration hook checks for the current `--bootloaders` option and refuses older builders that use Debian's obsolete `trixie/updates` security path; it keeps the Trixie security repository enabled and does not relax apt signature verification. The image build needs network access to Debian package mirrors and GitHub and root privileges for `live-build`; compilation of the Rust and llama.cpp applications is done as the invoking non-root user. The configuration pins both the target and bootstrap parent suite to `trixie` and uses Debian HTTPS mirrors.

```sh
scripts/build-live-image.sh
scripts/verify-live-image.sh stanbeyond-appliance-amd64.hybrid.iso
```

The builder uses `Cargo.lock`, builds the Rust GUI and pinned llama.cpp v1.1.0 CPU CLI, stages the binaries and backend license notices, runs `lb config` and `lb build` with `sudo`, and makes the resulting ISO user-owned. The llama.cpp build uses a generic x86-64/SSE2 baseline with OpenMP and no GPU backend; model weights are not packaged. A local GRUB template override adds a second entry using live-build's generated kernel and boot-argument substitutions; the default entry remains the first choice. The verifier checks the ISO boot catalog, both boot entries, GUI and CPU CLI, llama.cpp version/commit and MIT notice, C++/OpenMP runtime libraries, LightDM autologin/Openbox startup, X11 and PyXDG runtime dependencies, and the initramfs module list. The generated initrd was previously inspected to confirm `ata_piix` and `sr_mod` are included and preloaded so live-boot can see IDE/ATAPI media before searching for `/live/filesystem.squashfs`. `lb build` may produce a differently suffixed ISO filename on another `live-build` version; use the path printed by the builder.

## Optional persistent data

The first/default GRUB choice, **Live system (amd64)**, remains volatile: it does not enable live-boot persistence. To retain the appliance user's files and settings, create a separate ext4 filesystem labeled `STANBEYOND_DATA`, put this line in its root-level `persistence.conf`, and choose **Live system (amd64, persistent data)** at boot:

```text
/home/appliance
```

The helper below creates a *new sparse image file* for Sandbox/QEMU testing. It refuses to overwrite an existing path; its default size is 2048 MiB, or pass a larger size for model files.

```sh
scripts/create-persistence-image.sh ./stanbeyond-data.img 8192
```

Attach that image as a second virtual disk when testing in QEMU. For physical use, the persistence volume must be an ext4 filesystem on a separate partition or device with the exact label and `persistence.conf` above; the helper does not repartition or format physical devices. Keep the image/volume separate from the boot medium and do not overwrite a disk containing data.

Only `/home/appliance` is retained, so files placed there—including models and GUI settings—can survive a reboot. The base operating system, system packages, and files outside that home directory remain ephemeral. No persistence is selected unless the user chooses the second boot entry and the matching volume is present. The data volume is **not encrypted**; anyone with access to it can read its contents. This is a data-retention option, not installation, updates, recovery, or a hardened multi-user setup.

## Boot behavior and limits

The live session uses the username `appliance`. The initramfs preloads IDE/ATAPI media drivers before live-boot searches for the filesystem; LightDM/Openbox then starts `stanbeyond-ai-appliance` as the ordinary user. The account is not root; the image does not add `sudo` to the live session. This is a kiosk/demo setup with automatic local login. No passwords, network credentials, or model files are embedded.

The GUI still needs X11 and the usual userspace graphics stack; this does not test or imply a framebuffer-only boot path. Persistence covers only the chosen home directory, not system state, and the persistence device must be attached at boot with a correctly labeled filesystem and configuration file.

## Hardware and driver choices

The image uses Debian's `linux-image-amd64`, Xorg's normal modesetting path, Mesa OpenGL and Vulkan packages, and `firmware-intel-graphics` from the `non-free-firmware` archive. The Sandbox guest used QEMU's generic VGA and reported Mesa `llvmpipe`, so this did not test Intel UHD 600 hardware or hardware acceleration. The TCG boot also emitted nonfatal RCU-stall diagnostics before eventually reaching the GUI; it is not a speed test. These results do not prove that a particular laptop's display, Vulkan path, Wi-Fi, audio, or power management works. The app continues to probe whichever host actually boots it; absence of Vulkan remains an unavailable/unknown result rather than an inference claim.

`firmware-intel-graphics` is a separately licensed binary-firmware package. Debian includes its package notices at `/usr/share/doc/firmware-intel-graphics/copyright`; review those terms before redistributing a built image. The Rust application remains under this repository's MIT license. The llama.cpp binary is under its upstream MIT license, and source-tree license/notice files are packaged under `/usr/share/doc/stanbeyond-ai-appliance/llama.cpp/`; Debian's `libstdc++6` and `libgomp1` package notices also apply.

## References

- [Debian Live Manual: local customization](https://live-team.pages.debian.net/live-manual/html/live-manual/customizing-contents.en.html) explains live-build customization locations; this project overrides the GRUB template in `config/bootloaders/grub-pc/grub.cfg`.
- [Debian `live-boot(7)` for Trixie](https://manpages.debian.org/trixie/live-boot-doc/live-boot.7.en.html) documents `persistence`, `persistence-label`, and the supported persistence storage types.
- [Debian `persistence.conf(5)` for Trixie](https://manpages.debian.org/trixie/live-boot-doc/persistence.conf.5.en.html) defines custom mount points and the `/home/appliance` bind-mount behavior.
- [Debian `lb_config(1)`](https://manpages.debian.org/trixie/live-build/lb_config.1.en.html) documents hybrid ISO, architecture, distribution, bootloader, and image options.
- [Debian `live-config(7)`](https://manpages.debian.org/trixie/live-config-doc/live-config.7.en.html) documents the `username` boot parameter used for the live autologin account.
- [Debian `firmware-intel-graphics`](https://packages.debian.org/trixie/firmware-intel-graphics) describes the Intel iGPU/IPU firmware package and its archive section.
- [llama.cpp v1.1.0 release](https://github.com/ggml-org/llama.cpp/releases/tag/v1.1.0), [CPU build guide](https://github.com/ggml-org/llama.cpp/blob/v1.1.0/docs/build.md), and [MIT license](https://github.com/ggml-org/llama.cpp/blob/v1.1.0/LICENSE) document the pinned external CPU backend.
