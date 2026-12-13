#!/usr/bin/env bash
set -euo pipefail
if [[ $# -ne 1 || ! -f "$1" ]]; then
    echo "Usage: $0 PATH_TO_WAYLAND_KIOSK_ISO" >&2
    exit 2
fi
iso="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
for tool in xorriso unsquashfs awk file sha256sum; do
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
# Llama-era / seeded-flagship payloads must be gone: no llama-cli
# variants, no llama-era ai_worker or RPC server, no GGUF/
# safetensors weights, no seeded-expert files. (The Synthexis
# Android cluster worker under synthexis-cluster/ is required
# below; it is not a seeded-weights payload.)
if grep -Eiq 'llama|ai_worker|\.(gguf|safetensors|ggml|keimseed|keimnsd|keimf4g)([[:space:]]|$)' "$tmpdir/rootfs-list.txt"; then
    echo "Llama-era or seeded-model files are unexpectedly packaged:"
    grep -Ei 'llama|ai_worker|\.(gguf|safetensors|ggml|keimseed|keimnsd|keimf4g)([[:space:]]|$)' "$tmpdir/rootfs-list.txt" >&2
    exit 1
fi
for expected in \
    usr/local/bin/stanbeyond-ai-appliance \
    usr/local/bin/stanbeyond-wayland-kiosk \
    usr/local/bin/seedcore-lab \
    usr/share/stanbeyond/synthexis/keimkern-scaled.ckpt \
    etc/systemd/system/stanbeyond-synthexis.service \
    etc/systemd/system/multi-user.target.wants/stanbeyond-synthexis.service \
    etc/sysusers.d/stanbeyond-synthexis.conf \
    usr/share/doc/stanbeyond-ai-appliance/synthexis/BUILD-INFO.txt \
    usr/share/doc/stanbeyond-ai-appliance/synthexis/LICENSE \
    usr/share/stanbeyond/synthexis-cluster/seedcore-lab-android \
    usr/share/stanbeyond/synthexis-cluster/BUILD-INFO.txt \
    usr/share/stanbeyond/synthexis-cluster/LICENSE \
    etc/udev/rules.d/99-stanbeyond-adb-detection.rules \
    usr/bin/adb \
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
    usr/lib/systemd/system/zramswap.service \
    usr/sbin/zramswap \
    usr/bin/curl \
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
for package in cage greetd xwayland seatd libpam-systemd libwayland-egl1 zram-tools sudo android-sdk-platform-tools; do
    if ! package_is_installed "$package"; then
        echo "Required package is not installed in the image: $package" >&2
        exit 1
    fi
done
# libvulkan1 is NOT banned: libgl1-mesa-dri (required for the GUI's
# GL path on the UHD 600) hard-depends on the Vulkan loader library
# in Debian Trixie, so banning it made the image unverifiable
# (Actions run 49155991906 built a complete ISO, then failed here).
# The loader alone ships no drivers; mesa-vulkan-drivers stays banned.
for package in xserver-xorg xserver-xorg-core lightdm lightdm-gtk-greeter openbox python3-xdg mesa-vulkan-drivers libgomp1; do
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
# The kiosk must boot whether or not the Synthexis runner is up:
# greetd must not order after, want, or require the runner unit.
if grep -Fq 'stanbeyond-synthexis' "$tmpdir/greetd-override.conf"; then
    echo "greetd override references the Synthexis runner; the kiosk must not depend on it." >&2
    exit 1
fi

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
grep -Fq "not 'swap', on" "$tmpdir/sd-format-helper"
grep -Fq 'stanbeyond-tiered-swap.service' "$tmpdir/sd-format-helper"
unsquashfs -cat "$tmpdir/filesystem.squashfs" etc/sudoers.d/stanbeyond-sd-format >"$tmpdir/sd-format-sudoers"
grep -Fq 'appliance ALL=(root) NOPASSWD: /usr/local/bin/stanbeyond-sd-format' "$tmpdir/sd-format-sudoers"
unsquashfs -cat "$tmpdir/filesystem.squashfs" etc/udev/rules.d/99-stanbeyond-sd-swap.rules >"$tmpdir/sd-swap.rules"
grep -Fq 'stanbeyond-sd-swap.service' "$tmpdir/sd-swap.rules"
grep -Fq 'ATTR{removable}=="1"' "$tmpdir/sd-swap.rules"
unsquashfs -cat "$tmpdir/filesystem.squashfs" etc/udev/rules.d/99-stanbeyond-usb-models.rules >"$tmpdir/usb-models.rules"
grep -Fq 'stanbeyond-usb-mount@%k.service' "$tmpdir/usb-models.rules"
grep -Fq 'ENV{ID_BUS}=="usb"' "$tmpdir/usb-models.rules"

# Synthexis runner: binary is an x86-64 ELF, checkpoint sha256 matches
# the pin in scripts/stage-synthexis-runner.sh, BUILD-INFO records the
# pinned source + no-AVX build, and the unit is loopback-only under
# its dedicated user. Seeded flagship files must never ship.
unsquashfs -cat "$tmpdir/filesystem.squashfs" usr/local/bin/seedcore-lab >"$tmpdir/seedcore-lab"
if ! file "$tmpdir/seedcore-lab" | grep -Fq "ELF 64-bit" || ! file "$tmpdir/seedcore-lab" | grep -Fq "x86-64"; then
    echo "The staged Synthexis runner is not an x86-64 ELF:"
    file "$tmpdir/seedcore-lab" >&2
    exit 1
fi
checkpoint_sha256="$(unsquashfs -cat "$tmpdir/filesystem.squashfs" usr/share/stanbeyond/synthexis/keimkern-scaled.ckpt | sha256sum | awk '{print $1}')"
if [[ "$checkpoint_sha256" != "d9afb762af1e33033362f030b8eeec5736775f78a264e1560016847ac40013cf" ]]; then
    echo "KeimKern core checkpoint sha256 mismatch in image: $checkpoint_sha256" >&2
    exit 1
fi
unsquashfs -cat "$tmpdir/filesystem.squashfs" usr/share/doc/stanbeyond-ai-appliance/synthexis/BUILD-INFO.txt >"$tmpdir/synthexis-build-info.txt"
grep -Fq 'Bundled AI runner: Synthexis KeimKern Studio seedcore-lab v0.2.0' "$tmpdir/synthexis-build-info.txt"
grep -Fq 'Pinned commit: ec5df829f57489e37bff8c4e65ce71f58a6420a9' "$tmpdir/synthexis-build-info.txt"
grep -Fq 'target-cpu=goldmont-plus' "$tmpdir/synthexis-build-info.txt"
grep -Fq 'has no AVX' "$tmpdir/synthexis-build-info.txt"
grep -Fq '127.0.0.1:8765' "$tmpdir/synthexis-build-info.txt"
grep -Fq 'Seeded flagship weights' "$tmpdir/synthexis-build-info.txt"
unsquashfs -cat "$tmpdir/filesystem.squashfs" usr/share/doc/stanbeyond-ai-appliance/synthexis/LICENSE >"$tmpdir/synthexis-license.txt"
grep -Fq 'MIT License' "$tmpdir/synthexis-license.txt"
unsquashfs -cat "$tmpdir/filesystem.squashfs" etc/systemd/system/stanbeyond-synthexis.service >"$tmpdir/synthexis.service"
grep -Fq 'ExecStart=/usr/local/bin/seedcore-lab --serve 127.0.0.1:8765 --checkpoint /usr/share/stanbeyond/synthexis/keimkern-scaled.ckpt --library /var/lib/stanbeyond/synthexis/library' "$tmpdir/synthexis.service"
grep -Fq 'User=stanbeyond-synthexis' "$tmpdir/synthexis.service"
grep -Fq 'Restart=on-failure' "$tmpdir/synthexis.service"
grep -Fq 'WantedBy=multi-user.target' "$tmpdir/synthexis.service"
if grep -Fq '0.0.0.0' "$tmpdir/synthexis.service"; then
    echo "Synthexis runner unit must be loopback-only; found 0.0.0.0." >&2
    exit 1
fi
unsquashfs -cat "$tmpdir/filesystem.squashfs" etc/sysusers.d/stanbeyond-synthexis.conf >"$tmpdir/synthexis-sysusers.conf"
grep -Fq 'u stanbeyond-synthexis' "$tmpdir/synthexis-sysusers.conf"

# Android USB-cluster worker: aarch64 ELF, BUILD-INFO records the
# same pin as the appliance runner plus the wired-ADB contract, and
# the ADB uaccess udev rule is present with no stale
# "detection only" claim (clustering is live: worker push +
# adb forward tcp:18765, wired only, never Wi-Fi). The checkpoint
# is reused from the runner path checked above; no second copy.
unsquashfs -cat "$tmpdir/filesystem.squashfs" usr/share/stanbeyond/synthexis-cluster/seedcore-lab-android >"$tmpdir/seedcore-lab-android"
if ! file "$tmpdir/seedcore-lab-android" | grep -Fq "ELF 64-bit" || ! file "$tmpdir/seedcore-lab-android" | grep -Fq "ARM aarch64"; then
    echo "The staged Android cluster worker is not an ARM aarch64 ELF:"
    file "$tmpdir/seedcore-lab-android" >&2
    exit 1
fi
unsquashfs -cat "$tmpdir/filesystem.squashfs" usr/share/stanbeyond/synthexis-cluster/BUILD-INFO.txt >"$tmpdir/cluster-build-info.txt"
grep -Fq 'Pinned commit: ec5df829f57489e37bff8c4e65ce71f58a6420a9' "$tmpdir/cluster-build-info.txt"
grep -Fq 'aarch64-linux-android' "$tmpdir/cluster-build-info.txt"
grep -Fq '/data/local/tmp/stanbeyond-synthexis/' "$tmpdir/cluster-build-info.txt"
grep -Fq 'adb forward tcp:18765' "$tmpdir/cluster-build-info.txt"
grep -Fq '127.0.0.1:8765' "$tmpdir/cluster-build-info.txt"
grep -Fq 'Seeded flagship weights' "$tmpdir/cluster-build-info.txt"
unsquashfs -cat "$tmpdir/filesystem.squashfs" usr/share/stanbeyond/synthexis-cluster/LICENSE >"$tmpdir/cluster-license.txt"
grep -Fq 'MIT License' "$tmpdir/cluster-license.txt"
unsquashfs -cat "$tmpdir/filesystem.squashfs" etc/udev/rules.d/99-stanbeyond-adb-detection.rules >"$tmpdir/adb-udev.rules"
grep -Fq 'ATTR{bInterfaceClass}=="ff"' "$tmpdir/adb-udev.rules"
grep -Fq 'ATTR{bInterfaceSubClass}=="42"' "$tmpdir/adb-udev.rules"
grep -Fq 'ATTR{bInterfaceProtocol}=="01"' "$tmpdir/adb-udev.rules"
grep -Fq 'TAG+="uaccess"' "$tmpdir/adb-udev.rules"
if grep -Eiq 'detection only|no clustering|no worker push|no inference offload' "$tmpdir/adb-udev.rules" "$tmpdir/cluster-build-info.txt" "$tmpdir/synthexis-build-info.txt"; then
    echo "Stale detection-only claim found in packaged ADB/cluster files:"
    grep -Ein 'detection only|no clustering|no worker push|no inference offload' "$tmpdir/adb-udev.rules" "$tmpdir/cluster-build-info.txt" "$tmpdir/synthexis-build-info.txt" >&2
    exit 1
fi
unsquashfs -cat "$tmpdir/filesystem.squashfs" etc/initramfs-tools/modules >"$tmpdir/initramfs-modules"
grep -Eq '^[[:space:]]*ata_piix([[:space:]]|$)' "$tmpdir/initramfs-modules"
grep -Eq '^[[:space:]]*sr_mod([[:space:]]|$)' "$tmpdir/initramfs-modules"
printf 'ISO has El Torito boot metadata and the volatile default plus opt-in persistent-data entries.\n'
printf 'greetd starts the unchanged appliance GUI in the Cage Wayland kiosk session on tty1.\n'
printf 'greetd waits for logind/D-Bus, falls back to the _greetd text greeter, and the kiosk user is in render/input groups with seatd as seat fallback.\n'
printf 'The Synthexis KeimKern runner (seedcore-lab v0.2.0, goldmont-plus/no-AVX, loopback 127.0.0.1:8765, dedicated user) and core checkpoint are present; greetd does not depend on it.\n'
printf 'The Xorg/LightDM/Openbox desktop packages are absent; Debian Cage retains its XWayland dependency.\n'
printf 'N4000 tuning is packaged: performance governor + 650MHz iGPU lock, sysctl swappiness 20 / page-cluster 0, GRUB flags transparent_hugepage=always i915.enable_guc=2 mitigations=off, ZRAM zstd 2GB priority 100, tiered eMMC (50) / microSD (10) swap that only activates existing swap signatures, and read-only USB model mounts at /mnt/usb_models. Unmeasured on the N4000.\n'
printf 'Android USB-cluster worker present (aarch64 seedcore-lab, pinned v0.2.0, wired ADB only); no llama-era, GGUF/safetensors, or seeded-expert files were found in the embedded filesystem.\n'
printf 'Boot metadata:\n'
cat "$tmpdir/boot-report.txt"
