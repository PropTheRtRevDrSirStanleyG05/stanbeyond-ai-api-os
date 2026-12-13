#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 1 || ! -f "$1" ]]; then
    echo "Usage: $0 PATH_TO_HYBRID_ISO" >&2
    exit 2
fi
iso="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
for tool in xorriso unsquashfs file sha256sum; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "Missing required command: $tool" >&2
        exit 2
    fi
done

tmpdir="$(mktemp -d)"
trap 'rm -rf "$tmpdir"' EXIT

# Listing the El Torito entries validates BIOS/UEFI boot metadata.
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
if grep -Eq '(^|[[:space:]])persistence([[:space:]]|$)' <<<"$default_entry"; then
    echo "The default live entry unexpectedly enables persistence." >&2
    exit 1
fi

persistent_entry="$(extract_entry 'Live system (amd64, persistent data)')"
if [[ -z "$persistent_entry" ]] || ! grep -Eq '^[[:space:]]*linux[/[:space:]].*boot=live.*live-config.username=appliance.*union=overlay.*persistence persistence-label=STANBEYOND_DATA' <<<"$persistent_entry"; then
    echo "The opt-in persistent-data entry or its expected label is missing." >&2
    exit 1
fi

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
    usr/bin/curl \
    etc/lightdm/lightdm.conf.d/50-stanbeyond-appliance.conf \
    etc/xdg/openbox/autostart \
    usr/lib/x86_64-linux-gnu/libxkbcommon-x11.so.0 \
    usr/lib/python3/dist-packages/xdg/__init__.py \
    etc/initramfs-tools/modules; do
    if ! grep -Fq "$expected" "$tmpdir/rootfs-list.txt"; then
        echo "Expected live-root file is missing: $expected" >&2
        exit 1
    fi
done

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
unsquashfs -cat "$tmpdir/filesystem.squashfs" etc/lightdm/lightdm.conf.d/50-stanbeyond-appliance.conf >"$tmpdir/lightdm.conf"
grep -Fq 'autologin-user=appliance' "$tmpdir/lightdm.conf"
grep -Fq 'autologin-session=openbox' "$tmpdir/lightdm.conf"
unsquashfs -cat "$tmpdir/filesystem.squashfs" etc/xdg/openbox/autostart >"$tmpdir/openbox-autostart"
grep -Fq '/usr/local/bin/stanbeyond-ai-appliance' "$tmpdir/openbox-autostart"
unsquashfs -cat "$tmpdir/filesystem.squashfs" etc/initramfs-tools/modules >"$tmpdir/initramfs-modules"
grep -Eq '^[[:space:]]*ata_piix([[:space:]]|$)' "$tmpdir/initramfs-modules"
grep -Eq '^[[:space:]]*sr_mod([[:space:]]|$)' "$tmpdir/initramfs-modules"

printf 'ISO has BIOS/UEFI boot metadata, the volatile default entry, and an opt-in persistent-data entry.\n'
printf 'Embedded root includes the Rust GUI and the Synthexis KeimKern runner (seedcore-lab v0.2.0, goldmont-plus/no-AVX, loopback 127.0.0.1:8765) with the core checkpoint and MIT license.\n'
printf 'Android USB-cluster worker present (aarch64 seedcore-lab, pinned v0.2.0, wired ADB only); no llama-era, GGUF/safetensors, or seeded-expert files were found in the embedded filesystem.\n'
printf 'Boot metadata:\n'
cat "$tmpdir/boot-report.txt"
