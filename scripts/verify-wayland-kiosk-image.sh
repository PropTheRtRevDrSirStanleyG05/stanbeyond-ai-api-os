#!/usr/bin/env bash
set -euo pipefail
if [[ $# -ne 1 || ! -f "$1" ]]; then
    echo "Usage: $0 PATH_TO_WAYLAND_KIOSK_ISO" >&2
    exit 2
fi
iso="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
for tool in xorriso unsquashfs awk; do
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
    usr/local/bin/stanbeyond-wayland-kiosk \
    usr/local/bin/llama-cli \
    usr/local/bin/llama-cli-sse42 \
    usr/bin/cage \
    usr/sbin/greetd \
    usr/sbin/agreety \
    usr/share/doc/cage/copyright \
    usr/share/doc/greetd/copyright \
    usr/share/doc/firmware-intel-graphics/copyright \
    etc/greetd/config.toml \
    etc/systemd/system/greetd.service.d/override.conf \
    etc/systemd/system/graphical.target.wants/greetd.service \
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
for package in cage greetd xwayland; do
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
unsquashfs -cat "$tmpdir/filesystem.squashfs" usr/local/bin/stanbeyond-wayland-kiosk >"$tmpdir/kiosk-launcher"
grep -Fq 'XDG_SESSION_TYPE=wayland' "$tmpdir/kiosk-launcher"
grep -Fq 'exec /usr/bin/cage -s -- /usr/local/bin/stanbeyond-ai-appliance' "$tmpdir/kiosk-launcher"
unsquashfs -cat "$tmpdir/filesystem.squashfs" etc/systemd/system/greetd.service.d/override.conf >"$tmpdir/greetd-override.conf"
grep -Fq 'Conflicts=getty@tty1.service' "$tmpdir/greetd-override.conf"

unsquashfs -cat "$tmpdir/filesystem.squashfs" usr/share/doc/stanbeyond-ai-appliance/llama.cpp/BUILD-INFO.txt >"$tmpdir/llama-build-info.txt"
grep -Fq 'Bundled runtime: llama.cpp v1.1.0' "$tmpdir/llama-build-info.txt"
grep -Fq '171527522610996f5f0acf12334e185156ca8f44' "$tmpdir/llama-build-info.txt"
grep -Fq 'Portable fallback: generic x86-64/SSE2 CLI at /usr/local/bin/llama-cli' "$tmpdir/llama-build-info.txt"
grep -Fq 'Optional x86 variant: /usr/local/bin/llama-cli-sse42' "$tmpdir/llama-build-info.txt"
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
printf 'The inference/API/MCP app, model/profile files, llama.cpp runtimes and notices are present.\n'
printf 'The Xorg/LightDM/Openbox desktop packages are absent; Debian Cage retains its XWayland dependency.\n'
printf 'No GGUF, safetensors, or GGML model-weight files were found in the embedded filesystem.\n'
printf 'Boot metadata:\n'
cat "$tmpdir/boot-report.txt"
