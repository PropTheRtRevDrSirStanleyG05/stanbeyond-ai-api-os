#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

base_iso="$repo_root/stanbeyond-appliance-amd64.hybrid.iso"
variant_iso="$repo_root/stanbeyond-appliance-n4000-amd64.hybrid.iso"
pending_iso="$repo_root/.stanbeyond-appliance-n4000-validation-pending.iso"
manifest_prefix="$repo_root/stanbeyond-appliance-n4000-amd64"

if [[ "$EUID" -eq 0 ]]; then
    echo "Run this script as a regular user; it invokes sudo only for live-build." >&2
    exit 2
fi
for tool in cargo lb sudo xorriso unsquashfs; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "Missing required command: $tool" >&2
        exit 2
    fi
done
if [[ ! -f "$base_iso" ]]; then
    echo "The verified source ISO is missing: $base_iso" >&2
    exit 1
fi
if [[ -e "$variant_iso" || -e "$pending_iso" || -e "${manifest_prefix}.files" || -e "${manifest_prefix}.packages" || -e "${manifest_prefix}.contents" ]]; then
    echo "Refusing to overwrite an existing N4000 ISO, validation-pending image, or manifest." >&2
    exit 1
fi

base_sha256="$(sha256sum "$base_iso" | awk '{print $1}')"
build_dir="$(mktemp -d "$repo_root/.n4000-build.XXXXXX")"
cleanup() {
    if [[ -n "${build_dir:-}" && -d "$build_dir" ]]; then
        case "$build_dir" in
            "$repo_root"/.n4000-build.*) sudo rm -rf -- "$build_dir" ;;
            *) echo "Refusing to remove unexpected build path: $build_dir" >&2 ;;
        esac
    fi
}
trap cleanup EXIT

# Copy only reproducible build inputs and reusable compiler/package archives.
# The permission-restricted bootstrap cache, verified ISO, extracted chroot,
# binary output tree, debug Rust tree, and path-bound CMake outputs are omitted.
for item in Cargo.toml Cargo.lock LICENSE auto config docs scripts src local synthexis-cluster-worker; do
    if [[ -e "$repo_root/$item" ]]; then
        cp -a -- "$repo_root/$item" "$build_dir/"
    fi
done
mkdir -p "$build_dir/target"
cp -a -- "$repo_root/target/release" "$build_dir/target/"
for metadata in CACHEDIR.TAG .rustc_info.json; do
    if [[ -f "$repo_root/target/$metadata" ]]; then
        cp -a -- "$repo_root/target/$metadata" "$build_dir/target/"
    fi
done
mkdir -p "$build_dir/cache"
for package_cache in packages.bootstrap packages.chroot packages.binary; do
    if [[ -d "$repo_root/cache/$package_cache" ]]; then
        cp -a -- "$repo_root/cache/$package_cache" "$build_dir/cache/"
    fi
done
sudo chown -R "$(id -u):$(id -g)" "$build_dir"
chmod -R u+rwX "$build_dir/auto" "$build_dir/cache" "$build_dir/config" "$build_dir/docs" "$build_dir/scripts" "$build_dir/src" "$build_dir/target" 2>/dev/null || true

# The isolated tree has no sibling Synthexis checkout, but local/ is
# copied above, so scripts/stage-synthexis-runner.sh takes its reuse
# path: it re-validates the pin-verified staged seedcore-lab (ELF,
# no-AVX) and checkpoint (sha256) from local/synthexis/ instead of
# rebuilding, and scripts/stage-synthexis-cluster-worker.sh likewise
# reuses the pin-verified Android cluster worker from
# local/synthexis-cluster/ (aarch64 ELF + checkpoint sha256). Fail
# here, before live-build, if that staged runner or worker is absent
# or off-pin, with instructions to stage it in the main checkout
# first. Only this preflight is added; the generic build procedure
# in the isolated tree is otherwise unchanged.
# (STANBEYOND_SKIP_CLUSTER_WORKER=1 skips the worker preflight too,
# matching the staging opt-out; verifiers then fail by design.)
for staged in \
    "$build_dir/local/synthexis/seedcore-lab" \
    "$build_dir/local/synthexis/keimkern-scaled.ckpt" \
    "$build_dir/local/synthexis/BUILD-INFO.txt" \
    "$build_dir/local/synthexis/LICENSE"; do
    if [[ ! -f "$staged" ]]; then
        echo "Missing staged Synthexis runner file: $staged" >&2
        echo "Stage it in the main checkout first: scripts/stage-synthexis-runner.sh" >&2
        exit 1
    fi
done
grep -Fq 'Pinned commit: ec5df829f57489e37bff8c4e65ce71f58a6420a9' \
    "$build_dir/local/synthexis/BUILD-INFO.txt"
if [[ "${STANBEYOND_SKIP_CLUSTER_WORKER:-0}" != "1" ]]; then
    for staged in \
        "$build_dir/local/synthexis-cluster/seedcore-lab-android" \
        "$build_dir/local/synthexis-cluster/BUILD-INFO.txt" \
        "$build_dir/local/synthexis-cluster/LICENSE"; do
        if [[ ! -f "$staged" ]]; then
            echo "Missing staged Synthexis cluster worker file: $staged" >&2
            echo "Stage it in the main checkout first: scripts/build-synthexis-android-worker.sh" >&2
            exit 1
        fi
    done
    grep -Fq 'Pinned commit: ec5df829f57489e37bff8c4e65ce71f58a6420a9' \
        "$build_dir/local/synthexis-cluster/BUILD-INFO.txt"
fi

# Give the derivative an unambiguous volume/application label. The filename is
# assigned by this wrapper after live-build finishes in the staging tree.
python3 - "$build_dir/auto/config" <<'PY'
from pathlib import Path
import sys
path = Path(sys.argv[1])
text = path.read_text()
replacements = {
    '--iso-application "StanBeyond AI Appliance"': '--iso-application "StanBeyond AI Appliance N4000 Focused"',
    '--iso-volume "STANBEYOND_AI"': '--iso-volume "STANBEYOND_N4000"',
    # N4000 tuning flags on the kernel command line (Chat 1 plan):
    # transparent hugepages always, Intel GuC submission on the UHD 600,
    # CPU mitigations off. The standard image's flags are untouched; only
    # this derivative's staging auto/config is patched.
    # i915.enable_rc6=0 is deliberately NOT here: the chats do not call
    # for it as a default and it raises idle power draw.
    '--bootappend-live "boot=live components live-config.username=appliance live-config.user-fullname=Appliance live-config.nocomponents=sudo union=overlay"': '--bootappend-live "boot=live components live-config.username=appliance live-config.user-fullname=Appliance live-config.nocomponents=sudo union=overlay transparent_hugepage=always i915.enable_guc=2 mitigations=off"',
}
for old, new in replacements.items():
    if text.count(old) != 1:
        raise SystemExit(f"Expected exactly one occurrence of {old!r} in {path}")
    text = text.replace(old, new, 1)
path.write_text(text)
PY

install -m 0755 "$repo_root/scripts/n4000-trim-firmware.hook.chroot" \
    "$build_dir/config/hooks/live/0800-trim-n4000-firmware.hook.chroot"

# N4000 tuning: install the same files the Wayland kiosk image carries
# into the staging includes.chroot, so the standard image stays
# unchanged. The boot chain (greetd/lightdm) is not touched here.
for tuned in \
    etc/default/stanbeyond-n4000-tune \
    etc/default/zramswap \
    etc/sysctl.d/99-n4000.conf \
    etc/systemd/system/n4000-tune.service \
    etc/systemd/system/stanbeyond-tiered-swap.service \
    etc/systemd/system/stanbeyond-sd-swap.service \
    etc/systemd/system/stanbeyond-usb-mount@.service \
    etc/udev/rules.d/99-stanbeyond-sd-swap.rules \
    etc/udev/rules.d/99-stanbeyond-usb-models.rules \
    etc/udev/rules.d/99-stanbeyond-adb-detection.rules; do
    install -D -m 0644 \
        "$repo_root/variants/wayland-kiosk/files/$tuned" \
        "$build_dir/config/includes.chroot/$tuned"
done
for helper in stanbeyond-n4000-tune stanbeyond-tiered-swap stanbeyond-usb-mount stanbeyond-sd-format; do
    install -D -m 0755 \
        "$repo_root/variants/wayland-kiosk/files/usr/local/bin/$helper" \
        "$build_dir/config/includes.chroot/usr/local/bin/$helper"
done
# One-click SD-format sudoers rule (same file the kiosk image carries).
install -D -m 0440 \
    "$repo_root/variants/wayland-kiosk/files/etc/sudoers.d/stanbeyond-sd-format" \
    "$build_dir/config/includes.chroot/etc/sudoers.d/stanbeyond-sd-format"
install -d "$build_dir/config/includes.chroot/etc/systemd/system/multi-user.target.wants"
ln -s /etc/systemd/system/n4000-tune.service \
    "$build_dir/config/includes.chroot/etc/systemd/system/multi-user.target.wants/n4000-tune.service"
ln -s /etc/systemd/system/stanbeyond-tiered-swap.service \
    "$build_dir/config/includes.chroot/etc/systemd/system/multi-user.target.wants/stanbeyond-tiered-swap.service"
ln -s /usr/lib/systemd/system/zramswap.service \
    "$build_dir/config/includes.chroot/etc/systemd/system/multi-user.target.wants/zramswap.service"
# zram-tools only for this derivative; the standard package list is untouched.
printf '%s\n' 'zram-tools' >> "$build_dir/config/package-lists/appliance.list.chroot"
# sudo only for the SD-format helper (NOPASSWD for exactly that helper;
# see variants/wayland-kiosk/files/etc/sudoers.d/stanbeyond-sd-format).
printf '%s\n' 'sudo' >> "$build_dir/config/package-lists/appliance.list.chroot"

"$build_dir/scripts/build-live-image.sh"
source_built_iso="$build_dir/stanbeyond-appliance-amd64.hybrid.iso"
if [[ ! -f "$source_built_iso" ]]; then
    echo "The isolated build did not produce an ISO: $source_built_iso" >&2
    exit 1
fi
mv -- "$source_built_iso" "$pending_iso"

# Preserve the ISO at the pending path if static verification finds a problem,
# so a verifier correction can be rechecked without repeating live-build.
if ! "$build_dir/scripts/verify-n4000-image.sh" "$pending_iso"; then
    echo "Verification failed; the built image is retained for review at: $pending_iso" >&2
    exit 1
fi

current_base_sha256="$(sha256sum "$base_iso" | awk '{print $1}')"
if [[ "$current_base_sha256" != "$base_sha256" ]]; then
    echo "The verified source ISO changed during the derivative build; leaving the new image pending at $pending_iso." >&2
    exit 1
fi

mv -- "$pending_iso" "$variant_iso"
for suffix in files packages contents; do
    source_manifest="$build_dir/stanbeyond-appliance-amd64.$suffix"
    if [[ -f "$source_manifest" ]]; then
        cp -- "$source_manifest" "${manifest_prefix}.$suffix"
    fi
done
"$repo_root/scripts/verify-n4000-image.sh" "$variant_iso"

final_base_sha256="$(sha256sum "$base_iso" | awk '{print $1}')"
if [[ "$final_base_sha256" != "$base_sha256" ]]; then
    echo "The verified source ISO changed; the new derivative is at $variant_iso but needs review." >&2
    exit 1
fi

printf 'Built and verified N4000-focused live image: %s\n' "$variant_iso"
printf 'The original verified ISO remains unchanged: %s\n' "$base_iso"
printf 'The N4000 laptop was not accessed or tested.\n'
