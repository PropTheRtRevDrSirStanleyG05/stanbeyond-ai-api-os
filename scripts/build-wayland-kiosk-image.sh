#!/usr/bin/env bash
set -euo pipefail
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [[ "$EUID" -eq 0 ]]; then
    echo "Run this script as a regular user; it invokes sudo only for live-build." >&2
    exit 2
fi
if [[ $# -gt 1 ]]; then
    echo "Usage: $0 [OUTPUT_ISO_PATH]" >&2
    exit 2
fi
if [[ "$(uname -m)" != "x86_64" ]]; then
    echo "The Rust GUI and bundled CPU runtime are built for amd64; use an x86_64 build host." >&2
    exit 2
fi
for tool in cargo lb sudo; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "Missing required command: $tool" >&2
        exit 2
    fi
done

requested_output="${1:-$repo_root/stanbeyond-appliance-wayland-kiosk-amd64.hybrid.iso}"
if [[ "$requested_output" != /* ]]; then
    requested_output="$PWD/$requested_output"
fi
output_parent="$(dirname "$requested_output")"
mkdir -p -- "$output_parent"
output="$(cd "$output_parent" && pwd)/$(basename "$requested_output")"
protected_base="$repo_root/stanbeyond-appliance-amd64.hybrid.iso"
protected_n4000="$repo_root/stanbeyond-appliance-n4000-amd64.hybrid.iso"
if [[ "$output" == "$protected_base" || "$output" == "$protected_n4000" ]]; then
    echo "Refusing to use a protected existing ISO path: $output" >&2
    exit 2
fi
if [[ -e "$output" ]]; then
    echo "Refusing to overwrite an existing output: $output" >&2
    exit 2
fi

# Fail fast unless non-interactive sudo is available for the live-build stages
# and cleanup; avoid prompting for a password before any build work begins.
sudo -n true
(cd "$repo_root" && cargo build --locked --release)
app="$repo_root/target/release/stanbeyond-ai-appliance"
if [[ ! -x "$app" ]]; then
    echo "The Rust GUI build did not produce $app" >&2
    exit 1
fi

workdir="$(mktemp -d "${TMPDIR:-/tmp}/stanbeyond-wayland-kiosk.XXXXXX")"
cleanup() {
    local status=$?
    if [[ -n "${workdir:-}" && -d "$workdir" ]]; then
        if ! sudo -n rm -rf -- "$workdir"; then
            echo "Temporary build workspace could not be removed: $workdir" >&2
        fi
    fi
    exit "$status"
}
trap cleanup EXIT

# Copy only build inputs. Never run live-build in the project root, where the
# verified ISO and the separate N4000 ISO already live.
cp -a "$repo_root/config" "$workdir/config"
cp -a "$repo_root/auto" "$workdir/auto"
if [[ -d "$repo_root/local" ]]; then
    cp -a "$repo_root/local" "$workdir/local"
else
    mkdir -p "$workdir/local"
fi
cp "$repo_root/variants/wayland-kiosk/appliance.list.chroot" \
    "$workdir/config/package-lists/appliance.list.chroot"

includes="$workdir/config/includes.chroot"
rm -rf -- \
    "$includes/etc/lightdm" \
    "$includes/etc/xdg/openbox"
install -d \
    "$includes/etc/greetd" \
    "$includes/etc/systemd/system/greetd.service.d" \
    "$includes/etc/systemd/system/graphical.target.wants" \
    "$includes/usr/local/bin" \
    "$includes/usr/share/doc/stanbeyond-ai-appliance"
install -m 0644 \
    "$repo_root/variants/wayland-kiosk/files/etc/greetd/config.toml" \
    "$includes/etc/greetd/config.toml"
install -m 0644 \
    "$repo_root/variants/wayland-kiosk/files/etc/systemd/system/greetd.service.d/override.conf" \
    "$includes/etc/systemd/system/greetd.service.d/override.conf"
install -m 0755 \
    "$repo_root/variants/wayland-kiosk/files/usr/local/bin/stanbeyond-wayland-kiosk" \
    "$includes/usr/local/bin/stanbeyond-wayland-kiosk"
# N4000 tuning and tiered swap files. The boot chain above (greetd
# config/override, kiosk launcher) is untouched by this block.
install -D -m 0644 \
    "$repo_root/variants/wayland-kiosk/files/etc/systemd/system/n4000-tune.service" \
    "$includes/etc/systemd/system/n4000-tune.service"
install -D -m 0644 \
    "$repo_root/variants/wayland-kiosk/files/etc/default/stanbeyond-n4000-tune" \
    "$includes/etc/default/stanbeyond-n4000-tune"
install -D -m 0644 \
    "$repo_root/variants/wayland-kiosk/files/etc/sysctl.d/99-n4000.conf" \
    "$includes/etc/sysctl.d/99-n4000.conf"
install -D -m 0644 \
    "$repo_root/variants/wayland-kiosk/files/etc/default/zramswap" \
    "$includes/etc/default/zramswap"
install -D -m 0644 \
    "$repo_root/variants/wayland-kiosk/files/etc/systemd/system/stanbeyond-tiered-swap.service" \
    "$includes/etc/systemd/system/stanbeyond-tiered-swap.service"
install -D -m 0644 \
    "$repo_root/variants/wayland-kiosk/files/etc/systemd/system/stanbeyond-sd-swap.service" \
    "$includes/etc/systemd/system/stanbeyond-sd-swap.service"
install -D -m 0644 \
    "$repo_root/variants/wayland-kiosk/files/etc/systemd/system/stanbeyond-usb-mount@.service" \
    "$includes/etc/systemd/system/stanbeyond-usb-mount@.service"
install -D -m 0644 \
    "$repo_root/variants/wayland-kiosk/files/etc/udev/rules.d/99-stanbeyond-sd-swap.rules" \
    "$includes/etc/udev/rules.d/99-stanbeyond-sd-swap.rules"
install -D -m 0644 \
    "$repo_root/variants/wayland-kiosk/files/etc/udev/rules.d/99-stanbeyond-usb-models.rules" \
    "$includes/etc/udev/rules.d/99-stanbeyond-usb-models.rules"
install -D -m 0755 \
    "$repo_root/variants/wayland-kiosk/files/usr/local/bin/stanbeyond-n4000-tune" \
    "$includes/usr/local/bin/stanbeyond-n4000-tune"
install -D -m 0755 \
    "$repo_root/variants/wayland-kiosk/files/usr/local/bin/stanbeyond-tiered-swap" \
    "$includes/usr/local/bin/stanbeyond-tiered-swap"
install -D -m 0755 \
    "$repo_root/variants/wayland-kiosk/files/usr/local/bin/stanbeyond-usb-mount" \
    "$includes/usr/local/bin/stanbeyond-usb-mount"
# USB clustering (wired ADB / USB net): udev rules, oneshot units,
# and the link/rescan helper. The boot chain above (greetd config/
# override, kiosk launcher) is untouched by this block. The units
# are oneshot and the helper always exits 0, so a missing device or
# a missing helper cannot fail the boot.
install -D -m 0644 \
    "$repo_root/variants/wayland-kiosk/files/etc/udev/rules.d/99-stanbeyond-cluster.rules" \
    "$includes/etc/udev/rules.d/99-stanbeyond-cluster.rules"
install -D -m 0644 \
    "$repo_root/variants/wayland-kiosk/files/etc/systemd/system/stanbeyond-cluster-link@.service" \
    "$includes/etc/systemd/system/stanbeyond-cluster-link@.service"
install -D -m 0644 \
    "$repo_root/variants/wayland-kiosk/files/etc/systemd/system/stanbeyond-cluster-scan.service" \
    "$includes/etc/systemd/system/stanbeyond-cluster-scan.service"
install -D -m 0755 \
    "$repo_root/variants/wayland-kiosk/files/usr/local/bin/stanbeyond-cluster-net" \
    "$includes/usr/local/bin/stanbeyond-cluster-net"
# Android worker binary. scripts/stage-ai-worker.sh builds it on
# demand when local/ai_worker is missing and FAILS the image build
# rather than shipping without it (unless the operator explicitly
# opts out with STANBEYOND_SKIP_AI_WORKER=1). The boot chain above
# (greetd config/override, kiosk launcher) is untouched by this block.
"$repo_root/scripts/stage-ai-worker.sh" "$repo_root" "$includes"
# llama.cpp RPC server binary (aarch64 Android), staged only if
# present. Build it with scripts/build-rpc-server-android.sh, which
# stages local/llama-rpc-server; without it the appliance still
# boots and clusters, but reports "rpc server not installed" and
# inference offload is unavailable.
if [[ -f "$repo_root/local/llama-rpc-server" ]]; then
    install -D -m 0755 \
        "$repo_root/local/llama-rpc-server" \
        "$includes/usr/share/stanbeyond/llama-rpc-server"
else
    echo "NOTE: local/llama-rpc-server not staged; the image will ship without the Android RPC server binary (inference offload unavailable). Build it with scripts/build-rpc-server-android.sh." >&2
fi
# One-click SD-format helper (root, via sudo) and its sudoers rule.
# The helper re-validates the eligibility gate itself; the sudoers
# drop-in grants the kiosk user NOPASSWD for exactly that helper.
install -D -m 0755 \
    "$repo_root/variants/wayland-kiosk/files/usr/local/bin/stanbeyond-sd-format" \
    "$includes/usr/local/bin/stanbeyond-sd-format"
install -D -m 0440 \
    "$repo_root/variants/wayland-kiosk/files/etc/sudoers.d/stanbeyond-sd-format" \
    "$includes/etc/sudoers.d/stanbeyond-sd-format"
install -d "$includes/etc/systemd/system/multi-user.target.wants"
ln -s /etc/systemd/system/n4000-tune.service \
    "$includes/etc/systemd/system/multi-user.target.wants/n4000-tune.service"
ln -s /etc/systemd/system/stanbeyond-tiered-swap.service \
    "$includes/etc/systemd/system/multi-user.target.wants/stanbeyond-tiered-swap.service"
ln -s /usr/lib/systemd/system/zramswap.service \
    "$includes/etc/systemd/system/multi-user.target.wants/zramswap.service"
install -m 0755 "$app" "$includes/usr/local/bin/stanbeyond-ai-appliance"
install -m 0644 "$repo_root/docs/MODEL_PROFILES.md" \
    "$includes/usr/share/doc/stanbeyond-ai-appliance/MODEL_PROFILES.md"
rm -f -- \
    "$includes/etc/systemd/system/display-manager.service" \
    "$includes/etc/systemd/system/graphical.target.wants/lightdm.service" \
    "$includes/etc/systemd/system/graphical.target.wants/greetd.service"
ln -s /usr/lib/systemd/system/greetd.service \
    "$includes/etc/systemd/system/graphical.target.wants/greetd.service"

# Rebuild the pinned backend only for a source checkout with no complete staged
# runtime. Existing verified runtime files are copied forward unchanged.
runtime_complete=1
for required in \
    "$includes/usr/local/bin/llama-cli" \
    "$includes/usr/local/bin/llama-cli-sse42" \
    "$includes/usr/local/bin/llama-cli-goldmont" \
    "$includes/usr/local/bin/llama-cli-vulkan" \
    "$includes/usr/share/doc/stanbeyond-ai-appliance/llama.cpp/BUILD-INFO.txt" \
    "$includes/usr/share/doc/stanbeyond-ai-appliance/llama.cpp/third-party/LICENSE"; do
    if [[ ! -f "$required" ]]; then
        runtime_complete=0
    fi
done
if [[ "$runtime_complete" -ne 1 ]]; then
    install -d "$workdir/scripts"
    cp "$repo_root/scripts/build-cpu-runtime.sh" "$workdir/scripts/build-cpu-runtime.sh"
    (cd "$workdir" && BUILD_JOBS="${BUILD_JOBS:-4}" scripts/build-cpu-runtime.sh)
fi

# Give this image distinct ISO volume/application metadata and output name.
python3 - "$workdir/auto/config" <<'PY'
from pathlib import Path
import sys
path = Path(sys.argv[1])
text = path.read_text()
replacements = {
    '--iso-application "StanBeyond AI Appliance"': '--iso-application "StanBeyond AI Appliance Wayland Kiosk"',
    '--iso-volume "STANBEYOND_AI"': '--iso-volume "STANBEYOND_WL_KIOSK"',
    '--image-name stanbeyond-appliance': '--image-name stanbeyond-appliance-wayland-kiosk',
    # N4000 tuning flags on the kernel command line (Chat 1 plan):
    # transparent hugepages always, Intel GuC submission on the UHD 600,
    # CPU mitigations off. This replacement MUST come before the
    # live-config.username replacement below, which mutates the same
    # bootappend-live string; the username replacement still matches
    # afterwards because it only touches its own substring.
    # i915.enable_rc6=0 is deliberately NOT here: the chats do not call
    # for it as a default and it raises idle power draw; see the kiosk
    # README for the opt-in note.
    '--bootappend-live "boot=live components live-config.username=appliance live-config.user-fullname=Appliance live-config.nocomponents=sudo union=overlay"': '--bootappend-live "boot=live components live-config.username=appliance live-config.user-fullname=Appliance live-config.nocomponents=sudo union=overlay transparent_hugepage=always i915.enable_guc=2 mitigations=off"',
    # live-config's default groups (audio cdrom dip floppy video plugdev
    # netdev powerdev scanner bluetooth) omit render and input. Cage needs
    # render for /dev/dri/renderD128 and input for /dev/input/* when the
    # logind seat does not hand it device file descriptors, so add both
    # groups for the kiosk image only; the standard image is untouched.
    'live-config.username=appliance': 'live-config.username=appliance live-config.user-default-groups=audio,cdrom,dip,floppy,video,render,input,plugdev,netdev,powerdev,scanner,bluetooth',
}
for old, new in replacements.items():
    if text.count(old) != 1:
        raise SystemExit(f"Expected exactly one {old!r} in {path}")
    text = text.replace(old, new, 1)
path.write_text(text)
PY

(cd "$workdir" && sudo lb config && sudo lb build)
built_iso="$workdir/stanbeyond-appliance-wayland-kiosk-amd64.hybrid.iso"
if [[ ! -f "$built_iso" && -f "$workdir/binary.hybrid.iso" ]]; then
    sudo mv -- "$workdir/binary.hybrid.iso" "$built_iso"
fi
if [[ ! -f "$built_iso" ]]; then
    echo "live-build completed but the expected separate kiosk ISO was not found." >&2
    find "$workdir" -maxdepth 1 -type f -name '*.iso' -printf '%f\n' >&2
    exit 1
fi
sudo chown "$(id -u):$(id -g)" "$built_iso"
chmod 0644 "$built_iso"
"$repo_root/scripts/verify-wayland-kiosk-image.sh" "$built_iso"
if [[ -e "$output" ]]; then
    echo "Refusing to overwrite an output created during the build: $output" >&2
    exit 2
fi
mv -- "$built_iso" "$output"
chmod 0644 "$output"
printf 'Built separate Wayland kiosk image: %s\n' "$output"
printf 'Existing general-purpose and N4000-focused ISO paths were not used as build outputs.\n'
