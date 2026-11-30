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
for item in Cargo.toml Cargo.lock LICENSE auto config docs scripts src local; do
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

# Reuse the already-verified pinned runtime binaries and notices from the source
# image. Only the isolated build script is patched; the project's generic build
# procedure remains unchanged.
python3 - "$build_dir/scripts/build-live-image.sh" <<'PY'
from pathlib import Path
import sys
path = Path(sys.argv[1])
text = path.read_text()
old = "scripts/build-cpu-runtime.sh\n"
new = '''# N4000 derivative: reuse the already-verified pinned runtime in includes.chroot.
for runtime_binary in "$runtime" "$repo_root/config/includes.chroot/usr/local/bin/llama-cli-sse42"; do
    if [[ ! -x "$runtime_binary" ]]; then
        echo "Missing verified CPU runtime binary: $runtime_binary" >&2
        exit 1
    fi
done
runtime_info="$repo_root/config/includes.chroot/usr/share/doc/stanbeyond-ai-appliance/llama.cpp/BUILD-INFO.txt"
grep -Fq 'Pinned commit: 171527522610996f5f0acf12334e185156ca8f44' "$runtime_info"
'''
if text.count(old) != 1:
    raise SystemExit(f"Expected exactly one runtime-build invocation in {path}")
path.write_text(text.replace(old, new, 1))
PY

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
}
for old, new in replacements.items():
    if text.count(old) != 1:
        raise SystemExit(f"Expected exactly one occurrence of {old!r} in {path}")
    text = text.replace(old, new, 1)
path.write_text(text)
PY

install -m 0755 "$repo_root/scripts/n4000-trim-firmware.hook.chroot" \
    "$build_dir/config/hooks/live/0800-trim-n4000-firmware.hook.chroot"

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
