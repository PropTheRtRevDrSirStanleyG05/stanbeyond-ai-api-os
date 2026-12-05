#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 1 || ! -f "$1" ]]; then
    echo "Usage: $0 PATH_TO_HYBRID_ISO" >&2
    exit 2
fi
iso="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
for tool in xorriso unsquashfs file; do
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
if grep -Eiq '\.(gguf|safetensors|ggml)([[:space:]]|$)' "$tmpdir/rootfs-list.txt"; then
    echo "Model-weight files are unexpectedly packaged in the live image:" >&2
    grep -Ei '\.(gguf|safetensors|ggml)([[:space:]]|$)' "$tmpdir/rootfs-list.txt" >&2
    exit 1
fi
for expected in \
    usr/local/bin/stanbeyond-ai-appliance \
    usr/local/bin/llama-cli \
    usr/local/bin/llama-cli-sse42 \
    usr/local/bin/llama-cli-goldmont \
    usr/local/bin/llama-cli-vulkan \
    usr/share/stanbeyond/ai_worker \
    usr/bin/curl \
    usr/share/doc/stanbeyond-ai-appliance/MODEL_PROFILES.md \
    usr/share/doc/stanbeyond-ai-appliance/llama.cpp/BUILD-INFO.txt \
    usr/share/doc/stanbeyond-ai-appliance/llama.cpp/third-party/LICENSE \
    etc/lightdm/lightdm.conf.d/50-stanbeyond-appliance.conf \
    etc/xdg/openbox/autostart \
    usr/lib/x86_64-linux-gnu/libstdc++.so.6 \
    usr/lib/x86_64-linux-gnu/libgomp.so.1 \
    usr/lib/x86_64-linux-gnu/libxkbcommon-x11.so.0 \
    usr/lib/python3/dist-packages/xdg/__init__.py \
    etc/initramfs-tools/modules; do
    if ! grep -Fq "$expected" "$tmpdir/rootfs-list.txt"; then
        echo "Expected live-root file is missing: $expected" >&2
        exit 1
    fi
done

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
    'Gemma 4 26B A4B' \
    'DiffusionGemma 26B A4B' \
    'LFM2.5 24B A2B' \
    'Qwen3.5-9B' \
    'Use the existing file path directly; keep the drive mounted while using it.' \
    'llama-cli-sse42' \
    'llama-cli-goldmont' \
    'Confirm local model deletion' \
    'This removes only this regular .gguf file directly inside the app library.' \
    'Save to existing folder you choose' \
    'Check chosen-folder space' \
    'Download selected GGUF' \
    'no local file is copied into the app library.' \
    'Preferred: Unsloth UD' \
    'Qwen3 0.6B (Q8_0)'; do
    if ! grep -aFq "$expected" "$tmpdir/appliance-binary"; then
        echo "The compiled appliance GUI is missing expected feature/profile text: $expected" >&2
        exit 1
    fi
done
if grep -aFq 'Copy into library' "$tmpdir/appliance-binary"; then
    echo "The compiled appliance GUI still contains the removed local-copy control." >&2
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
printf 'Embedded root includes the Rust GUI, selectable target registry, public HF browser and curl, mounted-drive/direct-use without a copy control, chosen-folder download flow, confirmed library deletion, pinned llama.cpp CPU CLI and license notices.\n'
printf 'No GGUF, safetensors, or GGML model-weight files were found in the embedded filesystem.\n'
printf 'Boot metadata:\n'
cat "$tmpdir/boot-report.txt"
