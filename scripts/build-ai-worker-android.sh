#!/usr/bin/env bash
# Build the ephemeral Android worker (worker/src/main.rs) for
# aarch64 Android and stage it at local/ai_worker, where
# scripts/build-wayland-kiosk-image.sh picks it up for the image
# (as /usr/share/stanbeyond/ai_worker).
#
# The worker is a separate workspace member with only serde_json as
# a dependency, so this build never compiles the GUI's eframe/winit
# tree for Android (android-activity does not compile for
# aarch64-linux-android with this toolchain).
#
# Needs: cargo-ndk and the aarch64-linux-android Rust target, plus
# an Android NDK (cargo-ndk finds it via ANDROID_NDK_HOME or the
# SDK's ndk/ directory). Fails cleanly with instructions when any
# piece is missing; nothing is installed by this script.
#
# Usage:
#   scripts/build-ai-worker-android.sh            # stages local/ai_worker
#   ANDROID_NDK_HOME=/path/to/ndk scripts/build-ai-worker-android.sh
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

if ! command -v cargo-ndk >/dev/null 2>&1; then
    echo "ERROR: cargo-ndk is not installed." >&2
    echo "Install it with: cargo install cargo-ndk" >&2
    exit 1
fi

if ! rustup target list --installed 2>/dev/null | grep -qx "aarch64-linux-android"; then
    echo "ERROR: the aarch64-linux-android Rust target is not installed." >&2
    echo "Install it with: rustup target add aarch64-linux-android" >&2
    exit 1
fi

# cargo-ndk locates the NDK itself (ANDROID_NDK_HOME, or
# $ANDROID_HOME/ndk/*, or ~/Android/Sdk/ndk/*). If it cannot, it
# says so; this script does not guess paths.
echo "Building ai_worker for aarch64-linux-android (release)…"
cargo ndk -t aarch64-linux-android build --release --manifest-path "$repo_root/worker/Cargo.toml"

built="$repo_root/target/aarch64-linux-android/release/ai_worker"
if [[ ! -x "$built" ]]; then
    echo "ERROR: expected binary not found at $built" >&2
    exit 1
fi

mkdir -p "$repo_root/local"
cp "$built" "$repo_root/local/ai_worker"
chmod 0755 "$repo_root/local/ai_worker"

size="$(stat -c%s "$repo_root/local/ai_worker")"
echo "Staged $repo_root/local/ai_worker (${size} bytes, aarch64 Android)."
echo "Next: rebuild the kiosk image (scripts/build-wayland-kiosk-image.sh)"
echo "to ship it as /usr/share/stanbeyond/ai_worker, or copy"
echo "local/ai_worker to the appliance by hand."
