#!/usr/bin/env bash
# Stage the Android USB-cluster worker (aarch64 seedcore-lab) into an
# image's includes.chroot tree, at
# usr/share/stanbeyond/synthexis-cluster/seedcore-lab-android.
#
# Design contract (Stanley, 2026-12-13): a cluster node is the full
# Synthexis runner on Android, pushed ephemerally via wired ADB to
# /data/local/tmp/stanbeyond-synthexis/, serving on the device's
# 127.0.0.1:8765, reached through `adb forward tcp:18765`. Wired
# only, never Wi-Fi. The KeimKern core checkpoint is reused from
# /usr/share/stanbeyond/synthexis/keimkern-scaled.ckpt (staged by
# scripts/stage-synthexis-runner.sh, which calls this script after
# installing the runner + checkpoint); no second copy ships.
# Seeded weights/GGUF/safetensors must never ship.
#
# The binary itself is never committed to git (local/ is gitignored):
# it is built by scripts/build-synthexis-android-worker.sh from
# pinned Synthexis source (v0.2.0,
# ec5df829f57489e37bff8c4e65ce71f58a6420a9) and staged at
# local/synthexis-cluster/seedcore-lab-android. This helper is the
# single place the staging rule is enforced for image builds:
#
#   * Previously staged worker whose BUILD-INFO.txt records the pin
#     -> reused after re-validating the aarch64 ELF and the reused
#     checkpoint's sha256 pin (same reuse pattern as the runner;
#     this is also the N4000 derivative path, whose isolated build
#     tree copies local/ but has no Android toolchain/checkout).
#     SYNTHEXIS_REBUILD=1 forces a rebuild instead.
#   * Worker missing or off-pin -> try to build it now.
#   * Build fails -> FAIL LOUDLY (exit 1) with instructions. Never
#     silently ship an image without the cluster worker.
#   * STANBEYOND_SKIP_CLUSTER_WORKER=1 -> explicit operator opt-out:
#     print a loud warning and ship without it. USB clustering then
#     detects devices but has no worker to push; the image verifiers
#     require the worker and will fail such an image by design.
#   * Wrong-arch binary or checkpoint sha256 mismatch -> fail.
#
# Usage:
#   scripts/stage-synthexis-cluster-worker.sh [REPO_ROOT] [INCLUDES_DIR]
# Defaults: this repo, and its config/includes.chroot. The checkpoint
# must already be staged in INCLUDES_DIR (stage-synthexis-runner.sh
# does that first) or present at local/synthexis/keimkern-scaled.ckpt.
set -euo pipefail

readonly synthexis_commit="ec5df829f57489e37bff8c4e65ce71f58a6420a9"
readonly checkpoint_sha256_pin="d9afb762af1e33033362f030b8eeec5736775f78a264e1560016847ac40013cf"

script_repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
repo_root="${1:-$script_repo_root}"
includes="${2:-$repo_root/config/includes.chroot}"
stage_dir="$repo_root/local/synthexis-cluster"
worker="$stage_dir/seedcore-lab-android"
checkpoint_sha256="${SYNTHEXIS_CHECKPOINT_SHA256:-$checkpoint_sha256_pin}"

if [[ "${STANBEYOND_SKIP_CLUSTER_WORKER:-0}" == "1" ]]; then
    echo "WARNING: STANBEYOND_SKIP_CLUSTER_WORKER=1 — shipping the image WITHOUT the Android cluster worker." >&2
    echo "WARNING: USB clustering will detect devices but have no worker to push; image verifiers require the worker and will fail this image." >&2
    exit 0
fi

for tool in file sha256sum install stat; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "ERROR: required command missing: $tool." >&2
        exit 2
    fi
done

validate_worker_binary() {
    local binary="$1"
    local file_output
    file_output="$(file "$binary")"
    if ! grep -Fq "ELF 64-bit" <<<"$file_output" \
        || ! grep -Fq "ARM aarch64" <<<"$file_output"; then
        echo "ERROR: staged cluster worker is not an ARM aarch64 ELF: $binary" >&2
        echo "ERROR: file reports: $file_output" >&2
        echo "ERROR: rebuild it with scripts/build-synthexis-android-worker.sh" >&2
        echo "ERROR: (do not stage a host-arch binary)." >&2
        exit 1
    fi
}

# The worker reuses the runner's checkpoint; verify the exact file
# the image will carry (already installed into the includes tree by
# stage-synthexis-runner.sh) against the sha256 pin. Standalone use
# falls back to the runner's staged copy in local/synthexis/.
validate_reused_checkpoint() {
    local checkpoint=""
    for candidate in \
        "$includes/usr/share/stanbeyond/synthexis/keimkern-scaled.ckpt" \
        "$repo_root/local/synthexis/keimkern-scaled.ckpt"; do
        if [[ -f "$candidate" ]]; then
            checkpoint="$candidate"
            break
        fi
    done
    if [[ -z "$checkpoint" ]]; then
        echo "ERROR: KeimKern core checkpoint not staged; the cluster worker reuses" >&2
        echo "ERROR: /usr/share/stanbeyond/synthexis/keimkern-scaled.ckpt and ships no copy." >&2
        echo "ERROR: stage the runner first: scripts/stage-synthexis-runner.sh" >&2
        exit 1
    fi
    local actual_sha256
    actual_sha256="$(sha256sum "$checkpoint" | awk '{print $1}')"
    if [[ "$actual_sha256" != "$checkpoint_sha256" ]]; then
        echo "ERROR: reused KeimKern core checkpoint sha256 mismatch: $checkpoint" >&2
        echo "ERROR: expected $checkpoint_sha256, got $actual_sha256." >&2
        echo "ERROR: refusing to ship a cluster worker against an unverified checkpoint." >&2
        exit 1
    fi
    printf 'Cluster worker checkpoint verified (reused): %s (sha256 %s)\n' \
        "$checkpoint" "$actual_sha256"
}

install_staged() {
    install -D -m 0755 "$worker" \
        "$includes/usr/share/stanbeyond/synthexis-cluster/seedcore-lab-android"
    install -D -m 0644 "$stage_dir/BUILD-INFO.txt" \
        "$includes/usr/share/stanbeyond/synthexis-cluster/BUILD-INFO.txt"
    install -D -m 0644 "$stage_dir/LICENSE" \
        "$includes/usr/share/stanbeyond/synthexis-cluster/LICENSE"
    printf 'Staged Android cluster worker: %s (%s bytes, sha256 %s)\n' \
        "$includes/usr/share/stanbeyond/synthexis-cluster/seedcore-lab-android" \
        "$(stat -c%s "$worker")" \
        "$(sha256sum "$worker" | awk '{print $1}')"
}

# --- Reuse path: previously staged + pin-verified ---------------------
if [[ "${SYNTHEXIS_REBUILD:-0}" != "1" \
    && -x "$worker" && -f "$stage_dir/BUILD-INFO.txt" \
    && -f "$stage_dir/LICENSE" ]] \
    && grep -Fq "Pinned commit: $synthexis_commit" "$stage_dir/BUILD-INFO.txt" \
    && grep -Fq "Source commit built: $synthexis_commit (pinned)" "$stage_dir/BUILD-INFO.txt"; then
    echo "NOTE: reusing pin-verified staged cluster worker in local/synthexis-cluster/" >&2
    echo "NOTE: after re-validation (pin $synthexis_commit; SYNTHEXIS_REBUILD=1 to rebuild)." >&2
    validate_worker_binary "$worker"
    validate_reused_checkpoint
    install_staged
    exit 0
fi

# --- Build path ---------------------------------------------------------
echo "Android cluster worker not staged (or off-pin / SYNTHEXIS_REBUILD=1); building it now…" >&2
if ! "$repo_root/scripts/build-synthexis-android-worker.sh"; then
    echo "ERROR: could not build the Android cluster worker, and no pin-verified staged copy exists at $worker." >&2
    echo "ERROR: refusing to build an image that would ship without it." >&2
    echo "ERROR: fix the Android toolchain (cargo-ndk, the aarch64-linux-android Rust target, an Android NDK — see scripts/build-synthexis-android-worker.sh), then run:" >&2
    echo "ERROR:   scripts/build-synthexis-android-worker.sh" >&2
    echo "ERROR: and re-run the image build. To deliberately ship without the worker instead, re-run with STANBEYOND_SKIP_CLUSTER_WORKER=1 (image verifiers will then fail by design)." >&2
    exit 1
fi

validate_worker_binary "$worker"
validate_reused_checkpoint
install_staged
