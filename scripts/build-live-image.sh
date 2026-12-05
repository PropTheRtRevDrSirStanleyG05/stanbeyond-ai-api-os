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
runtime="config/includes.chroot/usr/local/bin/llama-cli"
lightdm_conf="config/includes.chroot/etc/lightdm/lightdm.conf.d/50-stanbeyond-appliance.conf"
openbox_autostart="config/includes.chroot/etc/xdg/openbox/autostart"
profile_doc="config/includes.chroot/usr/share/doc/stanbeyond-ai-appliance/MODEL_PROFILES.md"
mkdir -p "$(dirname "$app")"
mkdir -p "$(dirname "$profile_doc")"
find config/includes.chroot -type d -exec chmod 0755 {} +
chmod 0644 "$lightdm_conf" "$openbox_autostart"
install -m 0755 target/release/stanbeyond-ai-appliance "$app"
install -m 0644 docs/MODEL_PROFILES.md "$profile_doc"
cleanup() {
    rm -f "$app"
    # The worker is staged into the chroot tree for the build only;
    # it is rebuilt/staged fresh by scripts/stage-ai-worker.sh and
    # must not linger in the checkout (local/ stays gitignored).
    rm -f "$repo_root/config/includes.chroot/usr/share/stanbeyond/ai_worker"
}
trap cleanup EXIT
# Android worker binary for USB clustering. scripts/stage-ai-worker.sh
# builds it on demand when local/ai_worker is missing and FAILS the
# image build rather than shipping without it (unless the operator
# explicitly opts out with STANBEYOND_SKIP_AI_WORKER=1). When this
# script runs inside the isolated N4000 build directory, the worker
# crate is not copied there, so an unstaged worker fails here with
# instructions to stage it in the main checkout first.
# (The cleanup trap above is armed before this call so a staging
# failure still removes the app binary from the checkout tree.)
"$repo_root/scripts/stage-ai-worker.sh" "$repo_root" "$repo_root/config/includes.chroot"

scripts/build-cpu-runtime.sh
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
printf 'Bundled CPU runtime: %s/%s\n' "$repo_root" "$runtime"
printf 'Run scripts/verify-live-image.sh %q to inspect its boot catalog and included app/session files.\n' "$iso"
