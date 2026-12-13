#!/usr/bin/env bash
# Build the Android USB-cluster worker: the full Synthexis KeimKern
# runner (seedcore_lab::api::serve) as an aarch64-linux-android
# executable, staged at local/synthexis-cluster/seedcore-lab-android
# for scripts/stage-synthexis-cluster-worker.sh to install into an
# image at /usr/share/stanbeyond/synthexis-cluster/seedcore-lab-android.
#
# Design contract (Stanley, 2026-12-13, "Keep working on USB
# clustering"): a cluster node is the full Synthexis runner on
# Android, pushed ephemerally via wired ADB to
# /data/local/tmp/stanbeyond-synthexis/, serving on the device's
# 127.0.0.1:8765, reached from the appliance through
# `adb forward tcp:18765`. Wired only, never Wi-Fi (the worker
# refuses non-loopback binds). The KeimKern core checkpoint is NOT
# baked in or staged here; the image reuses
# /usr/share/stanbeyond/synthexis/keimkern-scaled.ckpt. Seeded
# weights/GGUF/safetensors never ship.
#
# Why not `cargo ndk build --bin seedcore-lab` in the Synthexis tree:
# at the pinned commit that bin's Android main is empty
# (src/main.rs: #[cfg(target_os = "android")] fn main() {}) and the
# --serve CLI (desktop_main) is cfg(not(target_os = "android")); the
# lib's Android entry point is the eframe GUI (android_main, for the
# APK). So the stock bin cannot serve on Android. Instead this
# script builds the minimal dedicated crate in
# synthexis-cluster-worker/, whose only job is argument parsing
# (mirroring desktop_main's --serve branch) plus a loopback-only
# gate, over the lib's public api::serve surface.
#
# Pinning: Synthexis source is pinned to v0.2.0, commit
# ec5df829f57489e37bff8c4e65ce71f58a6420a9 — the same pin as the
# appliance runner (scripts/stage-synthexis-runner.sh). Source is
# located the same way (in order): $SYNTHEXIS_SRC, a sibling
# ../synthexis-keimkern-studio checkout, local/synthexis-src,
# ~/workspace/research/synthexis-keimkern-studio, or
# SYNTHEXIS_CLONE=1 to clone the pinned tag into local/synthexis-src
# (build-host network only). If the located checkout is a git repo
# whose HEAD is not the pin but which contains the pin commit, the
# pinned tree is exported with `git archive` to
# local/synthexis-cluster/synthexis-src-pinned and built from there,
# so the worker always matches the appliance runner exactly.
# SYNTHEXIS_ALLOW_UNPINNED=1 builds the located tree as-is instead
# (recorded in BUILD-INFO.txt). The worker crate's path dependency
# (../local/synthexis-src) is pointed at the verified source via
# symlink before building.
#
# Toolchain: cargo + cargo-ndk, the aarch64-linux-android Rust
# target, and an Android NDK (discovered via $ANDROID_NDK_HOME,
# $ANDROID_NDK_ROOT, $ANDROID_HOME/ndk/*, ~/Android/Sdk/ndk/* —
# newest wins). Platform/API level 23, matching Synthexis'
# min_sdk_version. --no-default-features matches the appliance
# runner (no wgpu, no tree-sitter). The binary is stripped with the
# NDK's llvm-strip (the release profile also strips) and validated
# as an ARM aarch64 ELF before staging. Nothing is installed by
# this script; missing pieces fail loudly with instructions.
#
# The built binary is never committed (local/ is gitignored). It
# cannot run on the build host (no Android device/qemu here);
# running it on real Android hardware is a separate proof.
#
# Usage:
#   scripts/build-synthexis-android-worker.sh
#   ANDROID_NDK_HOME=/path/to/ndk scripts/build-synthexis-android-worker.sh
set -euo pipefail

readonly synthexis_tag="v0.2.0"
readonly synthexis_commit="ec5df829f57489e37bff8c4e65ce71f58a6420a9"
readonly android_platform="23"

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
stage_dir="$repo_root/local/synthexis-cluster"
worker_crate="$repo_root/synthexis-cluster-worker"

for tool in file sha256sum install stat; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "ERROR: required command missing: $tool." >&2
        exit 2
    fi
done
if ! command -v cargo >/dev/null 2>&1; then
    echo "ERROR: cargo is not installed (expected on PATH, e.g. ~/.cargo/bin)." >&2
    exit 2
fi
if ! command -v cargo-ndk >/dev/null 2>&1; then
    echo "ERROR: cargo-ndk is not installed." >&2
    echo "ERROR: install it with: cargo install cargo-ndk" >&2
    exit 2
fi
if command -v rustup >/dev/null 2>&1 \
    && ! rustup target list --installed 2>/dev/null | grep -qx "aarch64-linux-android"; then
    echo "ERROR: the aarch64-linux-android Rust target is not installed." >&2
    echo "ERROR: install it with: rustup target add aarch64-linux-android" >&2
    exit 2
fi

# --- Locate the Android NDK -------------------------------------------
ndk_home=""
for candidate in "${ANDROID_NDK_HOME:-}" "${ANDROID_NDK_ROOT:-}"; do
    if [[ -n "$candidate" && -d "$candidate/toolchains/llvm/prebuilt" ]]; then
        ndk_home="$candidate"
        break
    fi
done
if [[ -z "$ndk_home" ]]; then
    for sdk in "${ANDROID_HOME:-}" "${ANDROID_SDK_ROOT:-}" "$HOME/Android/Sdk"; do
        if [[ -n "$sdk" && -d "$sdk/ndk" ]]; then
            # Newest NDK in the SDK wins (version-sorted directory names).
            ndk_home="$(find "$sdk/ndk" -mindepth 1 -maxdepth 1 -type d \
                | sort -V | tail -n 1)"
            [[ -n "$ndk_home" ]] && break
        fi
    done
fi
if [[ -z "$ndk_home" || ! -d "$ndk_home/toolchains/llvm/prebuilt" ]]; then
    echo "ERROR: no Android NDK found." >&2
    echo "ERROR: set ANDROID_NDK_HOME=/path/to/ndk, or install one under" >&2
    echo "ERROR: ~/Android/Sdk/ndk/<version> (26.3.11579264 is known good)." >&2
    exit 2
fi
export ANDROID_NDK_HOME="$ndk_home"
echo "Android NDK: $ndk_home (platform/API $android_platform)"

# --- Locate Synthexis source ------------------------------------------
synthexis_src=""
for candidate in \
    "${SYNTHEXIS_SRC:-}" \
    "$repo_root/../synthexis-keimkern-studio" \
    "$repo_root/local/synthexis-src" \
    "$HOME/workspace/research/synthexis-keimkern-studio"; do
    if [[ -n "$candidate" && -f "$candidate/Cargo.toml" ]]; then
        # Physical path: local/synthexis-src may be our symlink to
        # the pinned-tree export, and pin detection compares paths.
        synthexis_src="$(cd "$candidate" && pwd -P)"
        break
    fi
done
if [[ -z "$synthexis_src" && "${SYNTHEXIS_CLONE:-0}" == "1" ]]; then
    if ! command -v git >/dev/null 2>&1; then
        echo "ERROR: SYNTHEXIS_CLONE=1 but git is missing." >&2
        exit 2
    fi
    echo "Cloning pinned Synthexis $synthexis_tag into $repo_root/local/synthexis-src (build-host network only)…" >&2
    mkdir -p "$repo_root/local"
    git clone --depth 1 --branch "$synthexis_tag" \
        https://github.com/PropTheRtRevDrSirStanleyG05/synthexis-keimkern-studio.git \
        "$repo_root/local/synthexis-src"
    synthexis_src="$repo_root/local/synthexis-src"
fi
if [[ -z "$synthexis_src" ]]; then
    echo "ERROR: Synthexis source not found; refusing to build the cluster worker without it." >&2
    echo "ERROR: provide it one of these ways, then re-run:" >&2
    echo "ERROR:   SYNTHEXIS_SRC=/path/to/synthexis-keimkern-studio  (pinned $synthexis_tag / $synthexis_commit)" >&2
    echo "ERROR:   a sibling checkout at ../synthexis-keimkern-studio" >&2
    echo "ERROR:   SYNTHEXIS_CLONE=1  (clones the pinned tag; build-host network only)" >&2
    exit 1
fi

# --- Verify the pin; export the pinned tree if HEAD has moved on ------
actual_commit="unknown"
if [[ "$synthexis_src" == "$stage_dir/synthexis-src-pinned" ]]; then
    # Our own pinned-tree export (local/synthexis-src symlink from a
    # previous run resolves here); it is the pin by construction.
    actual_commit="$synthexis_commit"
elif command -v git >/dev/null 2>&1 \
    && [[ "$(git -C "$synthexis_src" rev-parse --show-toplevel 2>/dev/null)" == "$synthexis_src" ]]; then
    # Only trust HEAD when the source is its own repo root; a plain
    # directory inside another checkout would report that repo's HEAD.
    actual_commit="$(git -C "$synthexis_src" rev-parse HEAD)"
fi
build_src="$synthexis_src"
pin_note="pinned"
if [[ "$actual_commit" != "$synthexis_commit" ]]; then
    if [[ "${SYNTHEXIS_ALLOW_UNPINNED:-0}" == "1" ]]; then
        pin_note="UNPINNED (SYNTHEXIS_ALLOW_UNPINNED=1)"
        echo "WARNING: Synthexis source at $synthexis_src is $actual_commit," >&2
        echo "WARNING: not the pin $synthexis_commit ($synthexis_tag). Building anyway" >&2
        echo "WARNING: because SYNTHEXIS_ALLOW_UNPINNED=1; recorded in BUILD-INFO.txt." >&2
    elif [[ "$actual_commit" != "unknown" ]] \
        && git -C "$synthexis_src" cat-file -e "$synthexis_commit^{commit}" 2>/dev/null; then
        # The checkout contains the pin but HEAD has moved past it
        # (e.g. the research checkout). Export exactly the pinned
        # tree so the worker matches the appliance runner bit-for-
        # source; never build an unpinned tree silently.
        build_src="$stage_dir/synthexis-src-pinned"
        echo "NOTE: Synthexis checkout HEAD is $actual_commit, not the pin." >&2
        echo "NOTE: exporting pinned tree $synthexis_commit ($synthexis_tag) to $build_src" >&2
        rm -rf -- "$build_src"
        mkdir -p "$build_src"
        git -C "$synthexis_src" archive "$synthexis_commit" | tar -x -C "$build_src"
        actual_commit="$synthexis_commit"
    else
        echo "ERROR: Synthexis source pin mismatch: $synthexis_src" >&2
        echo "ERROR: expected $synthexis_commit ($synthexis_tag), got $actual_commit," >&2
        echo "ERROR: and the pin commit is not present in that checkout." >&2
        echo "ERROR: check out the pin, fetch it, or set SYNTHEXIS_ALLOW_UNPINNED=1 deliberately." >&2
        exit 1
    fi
fi
if [[ ! -f "$build_src/src/api.rs" || ! -f "$build_src/LICENSE" ]]; then
    echo "ERROR: $build_src does not look like the Synthexis tree (src/api.rs, LICENSE)." >&2
    exit 1
fi

# --- Point the worker crate's path dependency at the verified source --
# synthexis-cluster-worker/Cargo.toml depends on ../local/synthexis-src.
link_path="$repo_root/local/synthexis-src"
mkdir -p "$repo_root/local"
if [[ -L "$link_path" ]]; then
    ln -sfn "$build_src" "$link_path"
elif [[ -e "$link_path" ]]; then
    if [[ "$(cd "$link_path" && pwd -P)" != "$build_src" ]]; then
        echo "ERROR: $link_path exists and is not the verified source $build_src." >&2
        echo "ERROR: move it aside (it is gitignored build state) and re-run." >&2
        exit 1
    fi
else
    ln -s "$build_src" "$link_path"
fi

# --- Build --------------------------------------------------------------
build_jobs="${BUILD_JOBS:-2}"
if ! [[ "$build_jobs" =~ ^[1-9][0-9]*$ ]]; then
    echo "BUILD_JOBS must be a positive integer." >&2
    exit 2
fi
target_dir="$repo_root/target/synthexis-cluster-worker"
if [[ ! -f "$worker_crate/Cargo.lock" ]]; then
    echo "NOTE: no synthexis-cluster-worker/Cargo.lock yet; generating one." >&2
    echo "NOTE: commit it so later builds are --locked reproducible." >&2
    cargo generate-lockfile --manifest-path "$worker_crate/Cargo.toml"
fi
echo "Building seedcore-lab-android from $build_src ($actual_commit, $pin_note)"
echo "  cargo ndk -t arm64-v8a --platform $android_platform build --release --no-default-features"
CARGO_TARGET_DIR="$target_dir" \
    cargo ndk -t arm64-v8a --platform "$android_platform" \
        build --locked --release --no-default-features \
        --jobs "$build_jobs" \
        --manifest-path "$worker_crate/Cargo.toml"

built_binary="$target_dir/aarch64-linux-android/release/seedcore-lab-android"
if [[ ! -x "$built_binary" ]]; then
    echo "ERROR: Android worker build did not produce $built_binary" >&2
    exit 1
fi

# --- Strip + validate ---------------------------------------------------
mkdir -p "$stage_dir"
install -m 0755 "$built_binary" "$stage_dir/seedcore-lab-android"
# (llvm-strip is a symlink to llvm-objcopy in the NDK; no -type f.)
llvm_strip="$(find "$ndk_home/toolchains/llvm/prebuilt" -maxdepth 3 \
    -path '*/bin/llvm-strip' | head -n 1)"
if [[ -n "$llvm_strip" ]]; then
    "$llvm_strip" "$stage_dir/seedcore-lab-android"
else
    echo "WARNING: llvm-strip not found under $ndk_home; relying on the" >&2
    echo "WARNING: release profile's strip = true." >&2
fi
file_output="$(file "$stage_dir/seedcore-lab-android")"
if ! grep -Fq "ELF 64-bit" <<<"$file_output" \
    || ! grep -Fq "ARM aarch64" <<<"$file_output"; then
    echo "ERROR: built cluster worker is not an ARM aarch64 ELF:" >&2
    echo "ERROR: file reports: $file_output" >&2
    exit 1
fi
worker_bytes="$(stat -c%s "$stage_dir/seedcore-lab-android")"
worker_sha256="$(sha256sum "$stage_dir/seedcore-lab-android" | awk '{print $1}')"

install -m 0644 "$build_src/LICENSE" "$stage_dir/LICENSE"
cat > "$stage_dir/BUILD-INFO.txt" <<EOF
Bundled USB cluster worker: Synthexis KeimKern Studio seedcore-lab $synthexis_tag (Android)
Pinned commit: $synthexis_commit
Source commit built: $actual_commit ($pin_note)
Binary: /usr/share/stanbeyond/synthexis-cluster/seedcore-lab-android
Target: aarch64-linux-android (arm64-v8a), platform/API $android_platform, stripped
Binary bytes: $worker_bytes
Binary sha256: $worker_sha256
Build: cargo ndk -t arm64-v8a --platform $android_platform build --locked --release --no-default-features (crate synthexis-cluster-worker/)
Why a dedicated crate: Synthexis' own --bin seedcore-lab has an empty
Android main and its --serve CLI is cfg(not(target_os = "android"));
the worker crate is the minimal headless entry point over the lib's
public api::serve surface, mirroring desktop_main's --serve parsing.
Features: default features off (no wgpu GPU kernels, no tree-sitter
grammars); CPU pseudo-AI tiers + KeimKern core only.
Runtime contract: pushed ephemerally over wired ADB to
/data/local/tmp/stanbeyond-synthexis/ on an attached Android device,
serving on the device's 127.0.0.1:8765, reached through
adb forward tcp:18765. Wired only, never Wi-Fi: the worker refuses
non-loopback binds. Nothing is installed on the device.
Checkpoint: reused from /usr/share/stanbeyond/synthexis/keimkern-scaled.ckpt
(sha256-pinned by scripts/stage-synthexis-runner.sh); no checkpoint or
seeded weights are staged with the worker. Seeded flagship weights,
sources, and seeded-model licenses are held back and are NOT in this
image; users seedify their own models.
License: MIT (see LICENSE alongside this file).
EOF

printf 'Staged Android cluster worker: %s (%s bytes, sha256 %s)\n' \
    "$stage_dir/seedcore-lab-android" "$worker_bytes" "$worker_sha256"
printf 'file: %s\n' "$file_output"
printf 'Next: rebuild an image (the staging step installs it at /usr/share/stanbeyond/synthexis-cluster/seedcore-lab-android).\n'
