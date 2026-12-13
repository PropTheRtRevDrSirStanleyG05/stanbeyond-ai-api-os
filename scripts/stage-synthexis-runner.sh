#!/usr/bin/env bash
# Stage the Synthexis KeimKern runner (seedcore-lab) into an image's
# includes.chroot tree. Synthexis is THE AI runner for STANBEYOND AI
# API OS (Stanley, 2026-12-13); the OS ships no other inference
# runtime. This script is the single place that rule is enforced for
# image builds:
#
#   * Source is pinned: synthexis-keimkern-studio v0.2.0, commit
#     ec5df829f57489e37bff8c4e65ce71f58a6420a9. A checkout at any other
#     commit fails the build unless SYNTHEXIS_ALLOW_UNPINNED=1 is set
#     explicitly (recorded in BUILD-INFO.txt).
#   * The binary is built from source at image-build time with
#     -C target-cpu=goldmont-plus and explicit
#     -C target-feature=-avx,-avx2,-fma,-f16c. The Celeron N4000
#     (Goldmont Plus) has NO AVX: an unconditional AVX/VEX instruction
#     would fault on the target CPU.
#   * No-AVX gate, measured reality (2026-12-13): an objdump scan of
#     the goldmont-plus build finds ~1.8k VEX instructions, all from
#     runtime-dispatched SIMD in dependencies (zune-jpeg, moxcms,
#     pxfm, memchr, simd-adler32, crc32fast — each gates its AVX
#     paths behind CPUID detection, verified in their sources).
#     Zero VEX in the file is not achievable without dropping the
#     GUI/image dependency stack, and presence in the file is not
#     execution on the N4000. So the gate is: (1) goldmont-plus +
#     -avx compile flags above, so no unconditional AVX is emitted
#     for project code; (2) the objdump VEX count is measured and
#     recorded in BUILD-INFO.txt on every staging; (3) when
#     qemu-x86_64 is available on the build host, the staged binary
#     must pass a --serve /health smoke under a no-AVX CPU model
#     (goldmont-plus feature set minus AVX) or staging fails. The
#     Actions workflow installs qemu-user so CI gets gate (3); a
#     local build without qemu prints a loud warning instead.
#   * --no-default-features drops the wgpu GPU kernels and the
#     tree-sitter C grammars: the headless --serve runner is CPU-only
#     pseudo-AI + KeimKern core, so no Vulkan stack ships for it.
#   * Only the KeimKern core checkpoint ships
#     (keimkern-scaled.ckpt, 626279 bytes, sha256 pinned below).
#     Seeded flagship weights/sources/licenses are HELD BACK and must
#     never be staged; users seedify their own models into the
#     runner library directory at runtime.
#   * The checkpoint is NOT in the Synthexis git tag (*.ckpt is
#     gitignored there), so a fresh clone does not contain it. It is
#     taken, in order, from $SYNTHEXIS_CHECKPOINT,
#     $SYNTHEXIS_SRC/keimkern-scaled.ckpt, or
#     local/synthexis/keimkern-scaled.ckpt, and its sha256 must match
#     the pin (override only via SYNTHEXIS_CHECKPOINT_SHA256, e.g.
#     after a deliberate core retrain). Missing or mismatched fails
#     loudly; an image without the runner is never shipped silently.
#
# How the image build obtains Synthexis source (build time only; the
# ISO runtime needs no network):
#   1. $SYNTHEXIS_SRC, if set (the Actions workflow checks the pinned
#      commit out and points this at it).
#   2. A sibling checkout: ../synthexis-keimkern-studio next to this
#      repo, or ~/workspace/research/synthexis-keimkern-studio.
#   3. local/synthexis-src inside this repo.
#   4. SYNTHEXIS_CLONE=1: clone the pinned tag from GitHub into
#      local/synthexis-src (build-host network only).
#   5. A previously staged local/synthexis/seedcore-lab + checkpoint
#      + BUILD-INFO.txt whose recorded pin matches: reuse after
#      re-validating ELF, no-AVX, and checkpoint sha256, unless
#      SYNTHEXIS_SRC is set explicitly or SYNTHEXIS_REBUILD=1. This
#      is also the N4000 derivative path (its isolated build tree
#      copies local/ but has no sibling checkout).
#
# Staged layout in the image:
#   /usr/local/bin/seedcore-lab
#   /usr/share/stanbeyond/synthexis/keimkern-scaled.ckpt
#   /usr/share/doc/stanbeyond-ai-appliance/synthexis/{BUILD-INFO.txt,LICENSE}
#   /usr/share/stanbeyond/synthexis-cluster/seedcore-lab-android
#     (+ BUILD-INFO.txt, LICENSE) — the Android USB-cluster worker,
#     staged by scripts/stage-synthexis-cluster-worker.sh, which this
#     script calls after installing the runner + checkpoint (the
#     worker reuses that checkpoint; no second copy ships). A missing
#     worker fails staging unless STANBEYOND_SKIP_CLUSTER_WORKER=1 is
#     set explicitly (documented there; verifiers then fail by design).
# The systemd unit stanbeyond-synthexis.service (config/includes.chroot
# and variants/wayland-kiosk/files, kept identical) runs it loopback-only
# on 127.0.0.1:8765 with --library /var/lib/stanbeyond/synthexis/library.
#
# Usage:
#   scripts/stage-synthexis-runner.sh [REPO_ROOT] [INCLUDES_DIR]
# Defaults: this repo, and its config/includes.chroot.
set -euo pipefail

readonly synthexis_tag="v0.2.0"
readonly synthexis_commit="ec5df829f57489e37bff8c4e65ce71f58a6420a9"
readonly checkpoint_sha256_pin="d9afb762af1e33033362f030b8eeec5736775f78a264e1560016847ac40013cf"
readonly checkpoint_bytes_pin="626279"
readonly target_cpu="goldmont-plus"

script_repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
repo_root="${1:-$script_repo_root}"
includes="${2:-$repo_root/config/includes.chroot}"
stage_dir="$repo_root/local/synthexis"
checkpoint_sha256="${SYNTHEXIS_CHECKPOINT_SHA256:-$checkpoint_sha256_pin}"

for tool in file sha256sum objdump install stat; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "ERROR: required command missing: $tool (objdump is in binutils)." >&2
        exit 2
    fi
done

vex_count=0
validate_runner_binary() {
    local binary="$1"
    local file_output
    file_output="$(file "$binary")"
    if ! grep -Fq "ELF 64-bit" <<<"$file_output" || ! grep -Fq "x86-64" <<<"$file_output"; then
        echo "ERROR: staged Synthexis runner is not an x86-64 ELF: $binary" >&2
        echo "ERROR: file reports: $file_output" >&2
        exit 1
    fi
    # Objdump VEX scan: count, do not zero-fail (see header: the hits
    # are runtime-dispatched dependency SIMD). The count is recorded
    # in BUILD-INFO.txt so a jump is visible in review.
    vex_count="$(objdump -d "$binary" | grep -cE '%ymm|%zmm|[[:space:]]v[a-z][a-z0-9]*[[:space:]]' || true)"
    printf 'Objdump VEX scan: %s VEX/AVX instruction(s) in %s (runtime-dispatched dependency SIMD; compile target is %s with -avx)\n' \
        "$vex_count" "$binary" "$target_cpu"
}

# No-AVX runtime gate: run the staged binary's --serve /health under
# qemu-x86_64 with a Goldmont-Plus-like CPU model that has NO AVX.
# An unconditional AVX instruction on the exercised path SIGILLs and
# fails staging. Skipped with a loud warning when qemu/curl are absent
# (the Actions workflow installs qemu-user, so CI always runs it).
noavx_smoke() {
    local binary="$1" checkpoint="$2"
    if ! command -v qemu-x86_64 >/dev/null 2>&1 || ! command -v curl >/dev/null 2>&1; then
        echo "WARNING: qemu-x86_64/curl not available; no-AVX runtime smoke SKIPPED." >&2
        echo "WARNING: install qemu-user to gate the runner on a no-AVX CPU model." >&2
        return 0
    fi
    local cpu="${SYNTHEXIS_NOAVX_QEMU_CPU:-qemu64,+ssse3,+sse4.1,+sse4.2,+popcnt,+aes,+pclmulqdq,+rdrand,+rdseed,+movbe}"
    local port="${SYNTHEXIS_SMOKE_PORT:-18766}"
    local library log pid ok=0 i
    library="$(mktemp -d)"; log="$(mktemp)"
    qemu-x86_64 -cpu "$cpu" "$binary" --serve "127.0.0.1:$port" \
        --checkpoint "$checkpoint" --library "$library" >"$log" 2>&1 &
    pid=$!
    for i in $(seq 1 100); do
        if curl -sf "http://127.0.0.1:$port/health" >/dev/null 2>&1; then ok=1; break; fi
        kill -0 "$pid" 2>/dev/null || break
        sleep 0.2
    done
    kill "$pid" 2>/dev/null || true
    if [[ "$ok" != "1" ]]; then
        echo "ERROR: Synthexis runner failed the no-AVX qemu smoke (cpu: $cpu):" >&2
        cat "$log" >&2
        rm -rf "$library" "$log"
        exit 1
    fi
    rm -rf "$library" "$log"
    printf 'No-AVX qemu smoke passed (cpu: %s, /health ok)\n' "$cpu"
}

validate_checkpoint() {
    local checkpoint="$1"
    local actual_sha256 actual_bytes
    actual_sha256="$(sha256sum "$checkpoint" | awk '{print $1}')"
    actual_bytes="$(stat -c%s "$checkpoint")"
    if [[ "$actual_sha256" != "$checkpoint_sha256" ]]; then
        echo "ERROR: KeimKern core checkpoint sha256 mismatch: $checkpoint" >&2
        echo "ERROR: expected $checkpoint_sha256 ($checkpoint_bytes_pin bytes pinned), got $actual_sha256 ($actual_bytes bytes)." >&2
        echo "ERROR: refusing to ship an unverified checkpoint. If the core was deliberately" >&2
        echo "ERROR: retrained, re-run with SYNTHEXIS_CHECKPOINT_SHA256=<new sha256>." >&2
        exit 1
    fi
    printf 'Checkpoint verified: %s (%s bytes, sha256 %s)\n' "$checkpoint" "$actual_bytes" "$actual_sha256"
}

install_staged() {
    install -D -m 0755 "$stage_dir/seedcore-lab" \
        "$includes/usr/local/bin/seedcore-lab"
    install -D -m 0644 "$stage_dir/keimkern-scaled.ckpt" \
        "$includes/usr/share/stanbeyond/synthexis/keimkern-scaled.ckpt"
    install -D -m 0644 "$stage_dir/BUILD-INFO.txt" \
        "$includes/usr/share/doc/stanbeyond-ai-appliance/synthexis/BUILD-INFO.txt"
    install -D -m 0644 "$stage_dir/LICENSE" \
        "$includes/usr/share/doc/stanbeyond-ai-appliance/synthexis/LICENSE"
    printf 'Staged Synthexis runner: %s (%s bytes)\n' \
        "$includes/usr/local/bin/seedcore-lab" \
        "$(stat -c%s "$includes/usr/local/bin/seedcore-lab")"
    printf 'Staged KeimKern core checkpoint: %s (%s bytes)\n' \
        "$includes/usr/share/stanbeyond/synthexis/keimkern-scaled.ckpt" \
        "$(stat -c%s "$includes/usr/share/stanbeyond/synthexis/keimkern-scaled.ckpt")"
}

# Android USB-cluster worker: staged after the runner + checkpoint
# above because it reuses that checkpoint (no second copy ships).
# Hard-fails staging if the worker is missing and cannot be built,
# unless STANBEYOND_SKIP_CLUSTER_WORKER=1 (see that script).
stage_cluster_worker() {
    "$repo_root/scripts/stage-synthexis-cluster-worker.sh" \
        "$repo_root" "$includes"
}

# --- Locate Synthexis source -------------------------------------------
synthexis_src=""
for candidate in \
    "${SYNTHEXIS_SRC:-}" \
    "$repo_root/../synthexis-keimkern-studio" \
    "$repo_root/local/synthexis-src" \
    "$HOME/workspace/research/synthexis-keimkern-studio"; do
    if [[ -n "$candidate" && -f "$candidate/Cargo.toml" ]]; then
        synthexis_src="$(cd "$candidate" && pwd)"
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

# --- Reuse path: previously staged + pin-verified ---------------------
# Reuse wins unless the operator explicitly points SYNTHEXIS_SRC at a
# checkout or sets SYNTHEXIS_REBUILD=1. This keeps image rebuilds fast
# and lets the N4000 derivative (isolated tree, local/ copied, no
# sibling checkout) stage the exact pin-verified binary instead of
# rebuilding — or worse, finding an unpinned sibling checkout.
if [[ -z "${SYNTHEXIS_SRC:-}" && "${SYNTHEXIS_REBUILD:-0}" != "1" \
    && -x "$stage_dir/seedcore-lab" && -f "$stage_dir/keimkern-scaled.ckpt" \
    && -f "$stage_dir/BUILD-INFO.txt" && -f "$stage_dir/LICENSE" ]] \
    && grep -Fq "Pinned commit: $synthexis_commit" "$stage_dir/BUILD-INFO.txt" \
    && grep -Fq "Source commit built: $synthexis_commit (pinned)" "$stage_dir/BUILD-INFO.txt"; then
    echo "NOTE: reusing pin-verified staged runner in local/synthexis/ after" >&2
    echo "NOTE: re-validation (pin $synthexis_commit; SYNTHEXIS_REBUILD=1 to rebuild)." >&2
    validate_runner_binary "$stage_dir/seedcore-lab"
    validate_checkpoint "$stage_dir/keimkern-scaled.ckpt"
    noavx_smoke "$stage_dir/seedcore-lab" "$stage_dir/keimkern-scaled.ckpt"
    install_staged
    stage_cluster_worker
    exit 0
fi
if [[ -z "$synthexis_src" ]]; then
    echo "ERROR: Synthexis source not found and no pin-verified staged runner exists." >&2
    echo "ERROR: Synthexis is the image's only AI runner; refusing to build without it." >&2
    echo "ERROR: provide it one of these ways, then re-run:" >&2
    echo "ERROR:   SYNTHEXIS_SRC=/path/to/synthexis-keimkern-studio  (pinned $synthexis_tag / $synthexis_commit)" >&2
    echo "ERROR:   a sibling checkout at ../synthexis-keimkern-studio" >&2
    echo "ERROR:   SYNTHEXIS_CLONE=1  (clones the pinned tag; build-host network only)" >&2
    exit 1
fi

# --- Verify the pin -----------------------------------------------------
actual_commit="unknown"
if command -v git >/dev/null 2>&1 && git -C "$synthexis_src" rev-parse HEAD >/dev/null 2>&1; then
    actual_commit="$(git -C "$synthexis_src" rev-parse HEAD)"
fi
pin_note="pinned"
if [[ "$actual_commit" != "$synthexis_commit" ]]; then
    if [[ "${SYNTHEXIS_ALLOW_UNPINNED:-0}" == "1" ]]; then
        pin_note="UNPINNED (SYNTHEXIS_ALLOW_UNPINNED=1)"
        echo "WARNING: Synthexis source at $synthexis_src is $actual_commit," >&2
        echo "WARNING: not the pin $synthexis_commit ($synthexis_tag). Building anyway" >&2
        echo "WARNING: because SYNTHEXIS_ALLOW_UNPINNED=1; recorded in BUILD-INFO.txt." >&2
    else
        echo "ERROR: Synthexis source pin mismatch: $synthexis_src" >&2
        echo "ERROR: expected $synthexis_commit ($synthexis_tag), got $actual_commit." >&2
        echo "ERROR: check out the pin, or set SYNTHEXIS_ALLOW_UNPINNED=1 deliberately." >&2
        exit 1
    fi
fi

# --- Locate + verify the core checkpoint --------------------------------
checkpoint=""
for candidate in \
    "${SYNTHEXIS_CHECKPOINT:-}" \
    "$synthexis_src/keimkern-scaled.ckpt" \
    "$stage_dir/keimkern-scaled.ckpt"; do
    if [[ -n "$candidate" && -f "$candidate" ]]; then
        checkpoint="$candidate"
        break
    fi
done
if [[ -z "$checkpoint" ]]; then
    echo "ERROR: KeimKern core checkpoint keimkern-scaled.ckpt not found." >&2
    echo "ERROR: it is gitignored in the Synthexis repo (*.ckpt), so the $synthexis_tag" >&2
    echo "ERROR: tag does not contain it; a fresh clone alone is not enough." >&2
    echo "ERROR: supply the core checkpoint (sha256 $checkpoint_sha256) via" >&2
    echo "ERROR: SYNTHEXIS_CHECKPOINT=/path/to/keimkern-scaled.ckpt, or place it at" >&2
    echo "ERROR: $synthexis_src/keimkern-scaled.ckpt or $stage_dir/keimkern-scaled.ckpt." >&2
    echo "ERROR: seeded flagship weights are held back and must never be substituted." >&2
    exit 1
fi
validate_checkpoint "$checkpoint"

# --- Build ---------------------------------------------------------------
if ! command -v cargo >/dev/null 2>&1; then
    echo "ERROR: cargo is required to build the Synthexis runner from source." >&2
    exit 2
fi
if [[ "$(uname -m)" != "x86_64" ]]; then
    echo "ERROR: the Synthexis runner is built for amd64; use an x86_64 build host." >&2
    exit 2
fi
build_jobs="${BUILD_JOBS:-4}"
if ! [[ "$build_jobs" =~ ^[1-9][0-9]*$ ]]; then
    echo "BUILD_JOBS must be a positive integer." >&2
    exit 2
fi

echo "Building seedcore-lab from $synthexis_src ($actual_commit, $pin_note)"
echo "  RUSTFLAGS=-C target-cpu=$target_cpu -C target-feature=-avx,-avx2,-fma,-f16c, --no-default-features (no wgpu/tree-sitter)"
# CFLAGS/CXXFLAGS cover any C dependencies so no AVX sneaks in through
# a cc-built crate either; -mno-avx makes that explicit.
RUSTFLAGS="-C target-cpu=$target_cpu -C target-feature=-avx,-avx2,-fma,-f16c" \
CFLAGS="-march=$target_cpu -mno-avx" \
CXXFLAGS="-march=$target_cpu -mno-avx" \
CARGO_TARGET_DIR="$repo_root/target/synthexis-runner" \
    cargo build --locked --release --no-default-features \
        --bin seedcore-lab --jobs "$build_jobs" \
        --manifest-path "$synthexis_src/Cargo.toml"

built_binary="$repo_root/target/synthexis-runner/release/seedcore-lab"
if [[ ! -x "$built_binary" ]]; then
    echo "ERROR: Synthexis build did not produce $built_binary" >&2
    exit 1
fi
validate_runner_binary "$built_binary"
noavx_smoke "$built_binary" "$checkpoint"

mkdir -p "$stage_dir"
install -m 0755 "$built_binary" "$stage_dir/seedcore-lab"
install -m 0644 "$checkpoint" "$stage_dir/keimkern-scaled.ckpt"
install -m 0644 "$synthexis_src/LICENSE" "$stage_dir/LICENSE"
cat > "$stage_dir/BUILD-INFO.txt" <<EOF
Bundled AI runner: Synthexis KeimKern Studio seedcore-lab $synthexis_tag
Pinned commit: $synthexis_commit
Source commit built: $actual_commit ($pin_note)
Binary: /usr/local/bin/seedcore-lab (headless --serve; loopback 127.0.0.1:8765)
Build: cargo build --locked --release --no-default-features --bin seedcore-lab
Target CPU: $target_cpu (RUSTFLAGS -C target-cpu=$target_cpu -C target-feature=-avx,-avx2,-fma,-f16c; CFLAGS/CXXFLAGS -march=$target_cpu -mno-avx)
No AVX: the Celeron N4000 (Goldmont Plus) has no AVX. The staged ELF was
disassembled with objdump and scanned for VEX/AVX encodings: $vex_count
hit(s), from runtime-dispatched SIMD in dependencies (zune-jpeg, moxcms,
pxfm, memchr, simd-adler32, crc32fast — AVX paths gated behind CPUID
detection), not unconditional project code (compile target above). When
qemu-x86_64 is present at staging time, the binary must also pass a
--serve /health smoke under a no-AVX CPU model.
Features: default features off (no wgpu GPU kernels, no tree-sitter
grammars); CPU pseudo-AI tiers + KeimKern core only.
Checkpoint: /usr/share/stanbeyond/synthexis/keimkern-scaled.ckpt
Checkpoint sha256: $checkpoint_sha256
Library: /var/lib/stanbeyond/synthexis/library (user-seeded experts;
volatile by default, persistent on the STANBEYOND_DATA boot entry)
Seeded flagship weights, sources, and seeded-model licenses are held
back and are NOT in this image; users seedify their own models.
License: MIT (see LICENSE alongside this file).
EOF

install_staged
stage_cluster_worker
printf 'Synthexis runner staged from %s (%s).\n' "$synthexis_src" "$actual_commit"
