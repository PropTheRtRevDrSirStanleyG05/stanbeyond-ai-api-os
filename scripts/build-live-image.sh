#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

if [[ "$EUID" -eq 0 ]]; then
    echo "Run this script as a regular user; it invokes sudo only for live-build." >&2
    exit 2
fi
for tool in cargo lb sudo; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "Missing required command: $tool" >&2
        exit 2
    fi
done

cargo build --locked --release
app="config/includes.chroot/usr/local/bin/stanbeyond-ai-appliance"
runner="config/includes.chroot/usr/local/bin/seedcore-lab"
lightdm_conf="config/includes.chroot/etc/lightdm/lightdm.conf.d/50-stanbeyond-appliance.conf"
openbox_autostart="config/includes.chroot/etc/xdg/openbox/autostart"
mkdir -p "$(dirname "$app")"
find config/includes.chroot -type d -exec chmod 0755 {} +
chmod 0644 "$lightdm_conf" "$openbox_autostart"
install -m 0755 target/release/stanbeyond-ai-appliance "$app"
cleanup() {
    rm -f "$app"
    # The Synthexis runner is staged into the chroot tree for the build
    # only; it is rebuilt/staged fresh by
    # scripts/stage-synthexis-runner.sh and must not linger in the
    # checkout (local/synthexis/ stays gitignored).
    rm -f "$repo_root/$runner" \
        "$repo_root/config/includes.chroot/usr/share/stanbeyond/synthexis/keimkern-scaled.ckpt" \
        "$repo_root/config/includes.chroot/usr/share/doc/stanbeyond-ai-appliance/synthexis/BUILD-INFO.txt" \
        "$repo_root/config/includes.chroot/usr/share/doc/stanbeyond-ai-appliance/synthexis/LICENSE" \
        "$repo_root/config/includes.chroot/usr/share/stanbeyond/synthexis-cluster/seedcore-lab-android" \
        "$repo_root/config/includes.chroot/usr/share/stanbeyond/synthexis-cluster/BUILD-INFO.txt" \
        "$repo_root/config/includes.chroot/usr/share/stanbeyond/synthexis-cluster/LICENSE"
}
trap cleanup EXIT
# Synthexis KeimKern runner: the image's only AI runtime, built from
# pinned source (v0.2.0) with -C target-cpu=goldmont-plus (N4000 has
# NO AVX) and staged with the KeimKern core checkpoint, plus the
# Android USB-cluster worker (aarch64, same pin) at
# /usr/share/stanbeyond/synthexis-cluster/seedcore-lab-android.
# Fails the image build rather than shipping without them
# (STANBEYOND_SKIP_CLUSTER_WORKER=1 is the explicit worker opt-out).
# The ADB uaccess udev rule is committed in config/includes.chroot.
# When this script runs
# inside the isolated N4000 build directory, local/synthexis/ is
# copied there and the staging script reuses the pin-verified staged
# runner. (The cleanup trap above is armed before this call so a
# staging failure still removes the app binary from the checkout.)
scripts/stage-synthexis-runner.sh "$repo_root" "$repo_root/config/includes.chroot"
# Enable the runner service in the image. The wants symlink is also
# committed in the tree, but snapshot pushes cannot carry symlinks, so
# recreate it here to keep a fresh remote checkout buildable.
install -d config/includes.chroot/etc/systemd/system/multi-user.target.wants
ln -sf ../stanbeyond-synthexis.service \
    config/includes.chroot/etc/systemd/system/multi-user.target.wants/stanbeyond-synthexis.service
sudo lb config
# Reset stage markers and generated outputs so changed staged inputs are used.
# --all keeps package caches while rebuilding bootstrap, chroot and binary stages.
sudo lb clean --all
sudo lb build

iso=""
if [[ -f binary.hybrid.iso ]]; then
    iso="stanbeyond-appliance-amd64.hybrid.iso"
    sudo mv -- binary.hybrid.iso "$iso"
fi
for candidate in stanbeyond-appliance-amd64.hybrid.iso stanbeyond-appliance*.iso; do
    if [[ -f "$candidate" ]]; then
        iso="$candidate"
        break
    fi
done
if [[ -z "$iso" ]]; then
    echo "live-build completed but no stanbeyond-appliance ISO was found in $repo_root" >&2
    exit 1
fi
sudo chown "$(id -u):$(id -g)" "$iso"
chmod 0644 "$iso"
printf 'Built live image: %s/%s\n' "$repo_root" "$iso"
printf 'Bundled AI runner: %s/%s (Synthexis seedcore-lab, loopback 127.0.0.1:8765)\n' "$repo_root" "$runner"
printf 'Run scripts/verify-live-image.sh %q to inspect its boot catalog and included app/session files.\n' "$iso"
