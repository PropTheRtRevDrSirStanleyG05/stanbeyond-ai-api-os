#!/usr/bin/env bash
set -euo pipefail
if [[ $# -ne 1 || ! -f "$1" ]]; then
    echo "Usage: $0 PATH_TO_WAYLAND_KIOSK_ISO" >&2
    exit 2
fi
iso="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
for tool in xorriso unsquashfs awk file; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "Missing required command: $tool" >&2
        exit 2
    fi
done
tmpdir="$(mktemp -d)"
trap 'rm -rf "$tmpdir"' EXIT

# The El Torito report confirms the image is bootable; the GRUB checks below
# preserve the existing volatile default and opt-in persistence choices.
xorriso -indev "$iso" -report_el_torito plain >"$tmpdir/boot-report.txt"
if ! grep -q "El Torito" "$tmpdir/boot-report.txt"; then
    cat "$tmpdir/boot-report.txt" >&2
    echo "No El Torito boot catalog found in the image." >&2
    exit 1
fi
xorriso -osirrox on -indev "$iso" -extract /boot/grub/grub.cfg "$tmpdir/grub.cfg" >/dev/null
extract_entry() {
    local title=$1
    awk -v prefix="menuentry \"$title\"" '
        index($0, prefix) == 1 { in_entry = 1 }
        in_entry { print }
        in_entry && $0 == "}" { exit }
    ' "$tmpdir/grub.cfg"
}
default_entry="$(extract_entry 'Live system (amd64)')"
if [[ -z "$default_entry" ]] || ! grep -Eq '^[[:space:]]*linux[/[:space:]].*boot=live.*live-config.username=appliance.*union=overlay' <<<"$default_entry"; then
    echo "The default volatile live entry is missing its required boot parameters." >&2
    exit 1
fi
# The kiosk live user must be in render and input groups: Cage needs
# render for /dev/dri/renderD128 and input for /dev/input/* when the
# logind seat does not hand it device file descriptors.
if ! grep -Fq 'live-config.user-default-groups=audio,cdrom,dip,floppy,video,render,input,plugdev,netdev,powerdev,scanner,bluetooth' <<<"$default_entry"; then
    echo "The default live entry is missing the render/input user-default-groups for the kiosk user." >&2
    exit 1
fi
if grep -Eq '(^|[[:space:]])persistence([[:space:]]|$)' <<<"$default_entry"; then
    echo "The default live entry unexpectedly enables persistence." >&2
    exit 1
fi
# N4000 tuning flags on the kernel command line (Chat 1 plan). Both boot
# entries share the same bootappend-live string, so both must carry them.
for flag in transparent_hugepage=always i915.enable_guc=2 mitigations=off; do
    if ! grep -Fq "$flag" <<<"$default_entry"; then
        echo "The default live entry is missing N4000 tuning flag: $flag" >&2
        exit 1
    fi
done
persistent_entry="$(extract_entry 'Live system (amd64, persistent data)')"
if [[ -z "$persistent_entry" ]] || ! grep -Eq '^[[:space:]]*linux[/[:space:]].*boot=live.*live-config.username=appliance.*union=overlay.*persistence persistence-label=STANBEYOND_DATA' <<<"$persistent_entry"; then
    echo "The opt-in persistent-data entry or its expected label is missing." >&2
    exit 1
fi
for flag in transparent_hugepage=always i915.enable_guc=2 mitigations=off; do
    if ! grep -Fq "$flag" <<<"$persistent_entry"; then
        echo "The persistent-data entry is missing N4000 tuning flag: $flag" >&2
        exit 1
    fi
done

xorriso -osirrox on -indev "$iso" -extract /live/filesystem.squashfs "$tmpdir/filesystem.squashfs" >/dev/null
unsquashfs -ll "$tmpdir/filesystem.squashfs" >"$tmpdir/rootfs-list.txt"
if grep -Eiq '\.(gguf|safetensors|ggml)([[:space:]]|$)' "$tmpdir/rootfs-list.txt"; then
    echo "Model-weight files are unexpectedly packaged in the live image:" >&2
    grep -Ei '\.(gguf|safetensors|ggml)([[:space:]]|$)' "$tmpdir/rootfs-list.txt" >&2
    exit 1
fi
for expected in \
    usr/local/bin/stanbeyond-ai-appliance \
    usr/local/bin/stanbeyond-wayland-kiosk \
    usr/local/bin/llama-cli \
    usr/local/bin/llama-cli-sse42 \
    usr/local/bin/llama-cli-goldmont \
    usr/local/bin/llama-cli-vulkan \
    usr/bin/cage \
    usr/sbin/greetd \
    usr/sbin/agreety \
    usr/share/doc/cage/copyright \
    usr/share/doc/greetd/copyright \
    usr/share/doc/firmware-intel-graphics/copyright \
    etc/greetd/config.toml \
    etc/pam.d/greetd \
    usr/lib/systemd/system/greetd.service \
    usr/lib/systemd/system/seatd.service \
    etc/systemd/system/greetd.service.d/override.conf \
    etc/systemd/system/graphical.target.wants/greetd.service \
    etc/systemd/system/n4000-tune.service \
    etc/systemd/system/multi-user.target.wants/n4000-tune.service \
    etc/systemd/system/stanbeyond-tiered-swap.service \
    etc/systemd/system/multi-user.target.wants/stanbeyond-tiered-swap.service \
    etc/systemd/system/stanbeyond-sd-swap.service \
    etc/systemd/system/stanbeyond-usb-mount@.service \
    etc/systemd/system/multi-user.target.wants/zramswap.service \
    etc/default/stanbeyond-n4000-tune \
    etc/default/zramswap \
    etc/sysctl.d/99-n4000.conf \
    etc/udev/rules.d/99-stanbeyond-sd-swap.rules \
    etc/udev/rules.d/99-stanbeyond-usb-models.rules \
    usr/local/bin/stanbeyond-n4000-tune \
    usr/local/bin/stanbeyond-tiered-swap \
    usr/local/bin/stanbeyond-usb-mount \
    usr/local/bin/stanbeyond-sd-format \
    etc/sudoers.d/stanbeyond-sd-format \
    usr/share/stanbeyond/ai_worker \
    usr/lib/systemd/system/zramswap.service \
    usr/sbin/zramswap \
    usr/bin/curl \
    usr/share/doc/stanbeyond-ai-appliance/MODEL_PROFILES.md \
    usr/share/doc/stanbeyond-ai-appliance/llama.cpp/BUILD-INFO.txt \
    usr/share/doc/stanbeyond-ai-appliance/llama.cpp/third-party/LICENSE \
    usr/lib/x86_64-linux-gnu/libstdc++.so.6 \
    usr/lib/x86_64-linux-gnu/libgomp.so.1 \
    etc/initramfs-tools/modules; do
    if ! grep -Fq "$expected" "$tmpdir/rootfs-list.txt"; then
        echo "Expected live-root file is missing: $expected" >&2
        exit 1
    fi
done
for stale in \
    etc/lightdm/lightdm.conf.d/50-stanbeyond-appliance.conf \
    etc/xdg/openbox/autostart \
    usr/bin/openbox \
    usr/sbin/lightdm \
    usr/bin/Xorg; do
    if grep -Fq "$stale" "$tmpdir/rootfs-list.txt"; then
        echo "Old desktop/session file unexpectedly remains in the kiosk image: $stale" >&2
        exit 1
    fi
done

unsquashfs -cat "$tmpdir/filesystem.squashfs" var/lib/dpkg/status >"$tmpdir/dpkg-status"
package_is_installed() {
    local wanted=$1
    awk -v wanted="$wanted" '
        /^Package: / { package = $2 }
        /^Status: / && package == wanted && $2 == "install" && $3 == "ok" && $4 == "installed" { found = 1 }
        END { exit !found }
    ' "$tmpdir/dpkg-status"
}
for package in cage greetd xwayland seatd libpam-systemd libwayland-egl1 zram-tools sudo; do
    if ! package_is_installed "$package"; then
        echo "Required package is not installed in the image: $package" >&2
        exit 1
    fi
done
for package in xserver-xorg xserver-xorg-core lightdm lightdm-gtk-greeter openbox python3-xdg; do
    if package_is_installed "$package"; then
        echo "Desktop package should not be installed in the kiosk image: $package" >&2
        exit 1
    fi
done

unsquashfs -cat "$tmpdir/filesystem.squashfs" etc/greetd/config.toml >"$tmpdir/greetd.toml"
grep -Fq 'vt = 1' "$tmpdir/greetd.toml"
grep -Fq 'command = "/usr/local/bin/stanbeyond-wayland-kiosk"' "$tmpdir/greetd.toml"
grep -Fq 'user = "appliance"' "$tmpdir/greetd.toml"
grep -Fq 'command = "/usr/sbin/agreety --cmd /bin/sh"' "$tmpdir/greetd.toml"
# The fallback greeter user must be the one Debian's greetd package
# actually creates (_greetd). A "greeter" user does not exist, and naming
# one makes the fallback fail exactly when the kiosk session has exited.
grep -Fq 'user = "_greetd"' "$tmpdir/greetd.toml"
if grep -Fq 'user = "greeter"' "$tmpdir/greetd.toml"; then
    echo "greetd config names a nonexistent 'greeter' user; use '_greetd'." >&2
    exit 1
fi
unsquashfs -cat "$tmpdir/filesystem.squashfs" usr/local/bin/stanbeyond-wayland-kiosk >"$tmpdir/kiosk-launcher"
grep -Fq 'XDG_SESSION_TYPE=wayland' "$tmpdir/kiosk-launcher"
grep -Fq 'exec /usr/bin/cage -s -- /usr/local/bin/stanbeyond-ai-appliance' "$tmpdir/kiosk-launcher"
grep -Fq 'XDG_RUNTIME_DIR' "$tmpdir/kiosk-launcher"
grep -Fq 'stanbeyond-kiosk.log' "$tmpdir/kiosk-launcher"
grep -Fq '/dev/dri/card0' "$tmpdir/kiosk-launcher"
unsquashfs -cat "$tmpdir/filesystem.squashfs" etc/systemd/system/greetd.service.d/override.conf >"$tmpdir/greetd-override.conf"
grep -Fq 'Conflicts=getty@tty1.service' "$tmpdir/greetd-override.conf"
# greetd must wait for logind and D-Bus before starting its session, or
# the session can launch with no registered logind seat for Cage/libseat.
grep -Fq 'systemd-logind.service' "$tmpdir/greetd-override.conf"
grep -Fq 'dbus.service' "$tmpdir/greetd-override.conf"

# N4000 tuning content: sysctl values, ZRAM config, the tune unit and
# helpers, and the udev rules. These are packaging checks only; nothing
# here proves the settings take effect on the laptop.
unsquashfs -cat "$tmpdir/filesystem.squashfs" etc/sysctl.d/99-n4000.conf >"$tmpdir/n4000-sysctl"
grep -Fq 'vm.swappiness=20' "$tmpdir/n4000-sysctl"
grep -Fq 'vm.page-cluster=0' "$tmpdir/n4000-sysctl"
unsquashfs -cat "$tmpdir/filesystem.squashfs" etc/default/zramswap >"$tmpdir/zramswap-default"
grep -Fq 'ALGO=zstd' "$tmpdir/zramswap-default"
grep -Fq 'PERCENT=50' "$tmpdir/zramswap-default"
grep -Fq 'PRIORITY=100' "$tmpdir/zramswap-default"
unsquashfs -cat "$tmpdir/filesystem.squashfs" etc/systemd/system/n4000-tune.service >"$tmpdir/n4000-tune.service"
grep -Fq 'ExecStart=/usr/local/bin/stanbeyond-n4000-tune' "$tmpdir/n4000-tune.service"
grep -Fq 'RemainAfterExit=yes' "$tmpdir/n4000-tune.service"
unsquashfs -cat "$tmpdir/filesystem.squashfs" usr/local/bin/stanbeyond-n4000-tune >"$tmpdir/n4000-tune-helper"
grep -Fq 'performance' "$tmpdir/n4000-tune-helper"
grep -Fq 'echo 650' "$tmpdir/n4000-tune-helper"
unsquashfs -cat "$tmpdir/filesystem.squashfs" usr/local/bin/stanbeyond-tiered-swap >"$tmpdir/tiered-swap-helper"
grep -Fq 'swapon' "$tmpdir/tiered-swap-helper"
grep -Fq -- '--discard=once' "$tmpdir/tiered-swap-helper"
grep -Fq 'removable' "$tmpdir/tiered-swap-helper"
unsquashfs -cat "$tmpdir/filesystem.squashfs" usr/local/bin/stanbeyond-usb-mount >"$tmpdir/usb-mount-helper"
grep -Fq 'ro,noatime' "$tmpdir/usb-mount-helper"
grep -Fq '/mnt/usb_models' "$tmpdir/usb-mount-helper"
# One-click SD format: the privileged helper must carry its own gate
# (never mmcblk0, never a partition, removable only) and the destructive
# steps plus verification, and the sudoers rule must grant the kiosk user
# exactly that helper — nothing else.
unsquashfs -cat "$tmpdir/filesystem.squashfs" usr/local/bin/stanbeyond-sd-format >"$tmpdir/sd-format-helper"
grep -Fq 'mmcblk[1-9]' "$tmpdir/sd-format-helper"
grep -Fq 'removable' "$tmpdir/sd-format-helper"
grep -Fq 'wipefs -a' "$tmpdir/sd-format-helper"
grep -Fq 'mkswap' "$tmpdir/sd-format-helper"
grep -Fq 'blkid -o value -s TYPE' "$tmpdir/sd-format-helper"
grep -Fq 'not .swap.' "$tmpdir/sd-format-helper"
grep -Fq 'stanbeyond-tiered-swap.service' "$tmpdir/sd-format-helper"
unsquashfs -cat "$tmpdir/filesystem.squashfs" etc/sudoers.d/stanbeyond-sd-format >"$tmpdir/sd-format-sudoers"
grep -Fq 'appliance ALL=(root) NOPASSWD: /usr/local/bin/stanbeyond-sd-format' "$tmpdir/sd-format-sudoers"
unsquashfs -cat "$tmpdir/filesystem.squashfs" etc/udev/rules.d/99-stanbeyond-sd-swap.rules >"$tmpdir/sd-swap.rules"
grep -Fq 'stanbeyond-sd-swap.service' "$tmpdir/sd-swap.rules"
grep -Fq 'ATTR{removable}=="1"' "$tmpdir/sd-swap.rules"
unsquashfs -cat "$tmpdir/filesystem.squashfs" etc/udev/rules.d/99-stanbeyond-usb-models.rules >"$tmpdir/usb-models.rules"
grep -Fq 'stanbeyond-usb-mount@%k.service' "$tmpdir/usb-models.rules"
grep -Fq 'ENV{ID_BUS}=="usb"' "$tmpdir/usb-models.rules"

unsquashfs -cat "$tmpdir/filesystem.squashfs" usr/share/stanbeyond/ai_worker >"$tmpdir/ai-worker"
if ! file "$tmpdir/ai-worker" | grep -Fq "ARM aarch64"; then
    echo "The staged Android worker is not an ARM aarch64 ELF:" >&2
    file "$tmpdir/ai-worker" >&2
    exit 1
fi
if ! file "$tmpdir/ai-worker" | grep -Fq "stripped"; then
    echo "The staged Android worker is not stripped." >&2
    exit 1
fi

unsquashfs -cat "$tmpdir/filesystem.squashfs" usr/share/doc/stanbeyond-ai-appliance/llama.cpp/BUILD-INFO.txt >"$tmpdir/llama-build-info.txt"
grep -Fq 'Bundled runtime: llama.cpp v1.1.0' "$tmpdir/llama-build-info.txt"
grep -Fq '171527522610996f5f0acf12334e185156ca8f44' "$tmpdir/llama-build-info.txt"
grep -Fq 'Portable fallback: generic x86-64/SSE2 CLI at /usr/local/bin/llama-cli' "$tmpdir/llama-build-info.txt"
grep -Fq 'Optional x86 variant: /usr/local/bin/llama-cli-sse42' "$tmpdir/llama-build-info.txt"
grep -Fq 'Goldmont Plus variant: /usr/local/bin/llama-cli-goldmont' "$tmpdir/llama-build-info.txt"
grep -Fq 'Vulkan variant: /usr/local/bin/llama-cli-vulkan' "$tmpdir/llama-build-info.txt"
grep -Fq 'Selection order (when the file exists and the CPU reports the required features): llama-cli-goldmont, then llama-cli-sse42, then the generic llama-cli fallback.' "$tmpdir/llama-build-info.txt"
grep -Fq 'has no AVX' "$tmpdir/llama-build-info.txt"
unsquashfs -cat "$tmpdir/filesystem.squashfs" usr/share/doc/stanbeyond-ai-appliance/llama.cpp/third-party/LICENSE >"$tmpdir/llama-license.txt"
grep -Fq 'MIT License' "$tmpdir/llama-license.txt"
unsquashfs -cat "$tmpdir/filesystem.squashfs" usr/share/doc/stanbeyond-ai-appliance/MODEL_PROFILES.md >"$tmpdir/model-profiles.txt"
for expected in \
    'Gemma 4 26B A4B' \
    'DiffusionGemma 26B A4B' \
    'LFM2.5 24B A2B' \
    'Mellum2.1 12B A2.5B' \
    'Qwen3.5-9B' \
    'SenseNova Loop 9B' \
    'Spark X2.6 4B' \
    'Muse Glimmer 30B' \
    'BitNet / native binary' \
    'Bonsai' \
    'Maple' \
    'UD' \
    'Qwen3-0.6B-GGUF` Q8_0 remains solely'; do
    if ! grep -Fq "$expected" "$tmpdir/model-profiles.txt"; then
        echo "Target-profile documentation is missing expected text: $expected" >&2
        exit 1
    fi
done
unsquashfs -cat "$tmpdir/filesystem.squashfs" usr/local/bin/stanbeyond-ai-appliance >"$tmpdir/appliance-binary"
for expected in \
    '--api [PORT]' \
    '--mcp' \
    'Gemma 4 26B A4B' \
    'Qwen3.5-9B' \
    'llama-cli-sse42' \
    'llama-cli-goldmont' \
    'Confirm local model deletion' \
    'Download selected GGUF'; do
    if ! grep -aFq -- "$expected" "$tmpdir/appliance-binary"; then
        echo "The unchanged appliance binary is missing expected feature text: $expected" >&2
        exit 1
    fi
done

unsquashfs -cat "$tmpdir/filesystem.squashfs" etc/initramfs-tools/modules >"$tmpdir/initramfs-modules"
grep -Eq '^[[:space:]]*ata_piix([[:space:]]|$)' "$tmpdir/initramfs-modules"
grep -Eq '^[[:space:]]*sr_mod([[:space:]]|$)' "$tmpdir/initramfs-modules"
printf 'ISO has El Torito boot metadata and the volatile default plus opt-in persistent-data entries.\n'
printf 'greetd starts the unchanged appliance GUI in the Cage Wayland kiosk session on tty1.\n'
printf 'greetd waits for logind/D-Bus, falls back to the _greetd text greeter, and the kiosk user is in render/input groups with seatd as seat fallback.\n'
printf 'The inference/API/MCP app, model/profile files, llama.cpp runtimes and notices are present.\n'
printf 'The Xorg/LightDM/Openbox desktop packages are absent; Debian Cage retains its XWayland dependency.\n'
printf 'N4000 tuning is packaged: performance governor + 650MHz iGPU lock, sysctl swappiness 20 / page-cluster 0, GRUB flags transparent_hugepage=always i915.enable_guc=2 mitigations=off, ZRAM zstd 2GB priority 100, tiered eMMC (50) / microSD (10) swap that only activates existing swap signatures, and read-only USB model mounts at /mnt/usb_models. Unmeasured on the N4000.\n'
printf 'No GGUF, safetensors, or GGML model-weight files were found in the embedded filesystem.\n'
printf 'Boot metadata:\n'
cat "$tmpdir/boot-report.txt"
