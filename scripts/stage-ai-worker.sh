#!/usr/bin/env bash
# Stage the Android cluster worker binary (aarch64) into an image's
# includes.chroot tree, at usr/share/stanbeyond/ai_worker.
#
# The binary itself is never committed to git (local/ is gitignored):
# it is built on demand by scripts/build-ai-worker-android.sh and
# staged at local/ai_worker. This helper is the single place that
# rule is enforced for image builds:
#
#   * local/ai_worker missing  -> try to build it now.
#   * build fails              -> FAIL LOUDLY (exit 1) with instructions.
#                                 Never silently ship an image without it.
#   * STANBEYOND_SKIP_AI_WORKER=1 -> explicit operator opt-out: print a
#                                 loud warning and ship without it. The
#                                 GUI then reports "worker not installed".
#   * staged binary            -> verified to be an ARM aarch64 ELF
#                                 before it is installed; a wrong-arch
#                                 binary fails the build.
#
# Usage:
#   scripts/stage-ai-worker.sh REPO_ROOT INCLUDES_DIR
set -euo pipefail

if [[ $# -ne 2 ]]; then
    echo "Usage: $0 REPO_ROOT INCLUDES_DIR" >&2
    exit 2
fi
repo_root="$1"
includes="$2"
worker="$repo_root/local/ai_worker"

if [[ ! -f "$worker" ]]; then
    if [[ "${STANBEYOND_SKIP_AI_WORKER:-0}" == "1" ]]; then
        echo "WARNING: STANBEYOND_SKIP_AI_WORKER=1 — shipping the image WITHOUT the Android worker binary." >&2
        echo "WARNING: USB clustering will detect devices but the GUI will report \"worker not installed\" and push nothing." >&2
        exit 0
    fi
    echo "Android worker binary not staged at $worker; attempting to build it now…" >&2
    if ! "$repo_root/scripts/build-ai-worker-android.sh"; then
        echo "ERROR: could not build the Android worker binary, and no staged copy exists at $worker." >&2
        echo "ERROR: refusing to build an image that would ship without it." >&2
        echo "ERROR: fix the Android toolchain (cargo-ndk, the aarch64-linux-android Rust target, an Android NDK — see scripts/build-ai-worker-android.sh), then run:" >&2
        echo "ERROR:   scripts/build-ai-worker-android.sh" >&2
        echo "ERROR: and re-run the image build. To deliberately ship without the worker instead, re-run with STANBEYOND_SKIP_AI_WORKER=1." >&2
        exit 1
    fi
fi

if ! command -v file >/dev/null 2>&1; then
    echo "ERROR: the 'file' command is required to validate the staged worker binary ($worker)." >&2
    exit 1
fi
file_output="$(file "$worker")"
if ! grep -Fq "ARM aarch64" <<<"$file_output"; then
    echo "ERROR: staged worker binary is not an ARM aarch64 ELF: $worker" >&2
    echo "ERROR: file reports: $file_output" >&2
    echo "ERROR: rebuild it with scripts/build-ai-worker-android.sh (do not stage a host-arch binary)." >&2
    exit 1
fi

install -D -m 0755 "$worker" "$includes/usr/share/stanbeyond/ai_worker"
size="$(stat -c%s "$worker")"
sha256="$(sha256sum "$worker" | awk '{print $1}')"
printf 'Staged Android worker: %s (%s bytes, sha256 %s)\n' \
    "$includes/usr/share/stanbeyond/ai_worker" "$size" "$sha256"
