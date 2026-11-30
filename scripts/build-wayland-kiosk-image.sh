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
