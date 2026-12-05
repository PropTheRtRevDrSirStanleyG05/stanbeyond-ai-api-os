#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

for tool in cmake git c++; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "Missing required command: $tool" >&2
        exit 2
    fi
done

readonly llama_tag="v1.1.0"
readonly llama_commit="171527522610996f5f0acf12334e185156ca8f44"
source_dir="$repo_root/target/llama.cpp-source"
generic_build_dir="$repo_root/target/llama.cpp-build"
sse42_build_dir="$repo_root/target/llama.cpp-build-sse42"
goldmont_build_dir="$repo_root/target/llama.cpp-build-goldmont"
vulkan_build_dir="$repo_root/target/llama.cpp-build-vulkan"
target_sse42_binary="$generic_build_dir/bin/llama-cli-sse42"
target_goldmont_binary="$generic_build_dir/bin/llama-cli-goldmont"
target_vulkan_binary="$generic_build_dir/bin/llama-cli-vulkan"
staged_binary="$repo_root/config/includes.chroot/usr/local/bin/llama-cli"
staged_sse42_binary="$repo_root/config/includes.chroot/usr/local/bin/llama-cli-sse42"
staged_goldmont_binary="$repo_root/config/includes.chroot/usr/local/bin/llama-cli-goldmont"
staged_vulkan_binary="$repo_root/config/includes.chroot/usr/local/bin/llama-cli-vulkan"
doc_dir="$repo_root/config/includes.chroot/usr/share/doc/stanbeyond-ai-appliance/llama.cpp"

if [[ ! -d "$source_dir/.git" ]] || [[ "$(git -C "$source_dir" rev-parse HEAD 2>/dev/null || true)" != "$llama_commit" ]]; then
    if [[ -e "$source_dir" ]]; then
        rm -rf -- "$source_dir"
    fi
    mkdir -p "$(dirname "$source_dir")"
    git clone --depth 1 --branch "$llama_tag" https://github.com/ggml-org/llama.cpp.git "$source_dir"
fi
actual_commit="$(git -C "$source_dir" rev-parse HEAD)"
if [[ "$actual_commit" != "$llama_commit" ]]; then
    echo "Pinned llama.cpp commit mismatch: expected $llama_commit, got $actual_commit" >&2
    exit 1
fi

build_jobs="${BUILD_JOBS:-4}"
if ! [[ "$build_jobs" =~ ^[1-9][0-9]*$ ]]; then
    echo "BUILD_JOBS must be a positive integer." >&2
    exit 2
fi

# The Vulkan runtime variant (x86-64 only, built below) needs the Vulkan
# headers/loader and the SPIR-V shader compiler on the build host. Fail here
# with the package names instead of failing obscurely inside the CMake build.
if [[ "$(uname -m)" == "x86_64" ]]; then
    if ! command -v glslc >/dev/null 2>&1; then
        echo "Missing required command for the Vulkan runtime variant: glslc (Debian package: shaderc; Ubuntu 24.04 package: glslc)." >&2
        echo "Install the Vulkan build prerequisites with: apt install libvulkan-dev shaderc spirv-headers (Debian) or apt install libvulkan-dev glslc spirv-headers (Ubuntu 24.04)" >&2
        exit 2
    fi
    if ! printf '#include <vulkan/vulkan.h>\nint main(void) { return 0; }\n' | c++ -x c++ - -fsyntax-only 2>/dev/null; then
        echo "Missing Vulkan headers for the Vulkan runtime variant (Debian package: libvulkan-dev)." >&2
        echo "Install the Vulkan build prerequisites with: apt install libvulkan-dev shaderc spirv-headers (Debian) or apt install libvulkan-dev glslc spirv-headers (Ubuntu 24.04)" >&2
        exit 2
    fi
    # ggml-vulkan's CMakeLists calls find_package(SPIRV-Headers), which
    # needs the package's CMake config file, not just the headers. Without
    # it the Vulkan configure step fails with "Could not find a package
    # configuration file provided by SPIRV-Headers" even when glslc and the
    # Vulkan headers are present (proven 2026-12-05 on Ubuntu 24.04).
    # Package name is spirv-headers on both Debian and Ubuntu.
    if [[ ! -f /usr/lib/cmake/SPIRV-Headers/SPIRV-HeadersConfig.cmake ]] && [[ ! -f /usr/share/cmake/SPIRV-Headers/SPIRV-HeadersConfig.cmake ]]; then
        echo "Missing SPIRV-Headers CMake config for the Vulkan runtime variant (package: spirv-headers)." >&2
        echo "Install the Vulkan build prerequisites with: apt install libvulkan-dev shaderc spirv-headers (Debian) or apt install libvulkan-dev glslc spirv-headers (Ubuntu 24.04)" >&2
        exit 2
    fi
fi

# The server dependency always runs the UI asset target; avoid reusing stale web assets.
rm -rf -- "$generic_build_dir/ui/apps/chat/dist" "$generic_build_dir/ui/apps/chat/.ui-stamp"
rm -rf -- "$sse42_build_dir/ui/apps/chat/dist" "$sse42_build_dir/ui/apps/chat/.ui-stamp"
rm -rf -- "$goldmont_build_dir/ui/apps/chat/dist" "$goldmont_build_dir/ui/apps/chat/.ui-stamp"
rm -rf -- "$vulkan_build_dir/ui/apps/chat/dist" "$vulkan_build_dir/ui/apps/chat/.ui-stamp"
mkdir -p "$(dirname "$staged_binary")" "$doc_dir"
rm -f -- "$staged_sse42_binary" "$target_sse42_binary" \
    "$staged_goldmont_binary" "$target_goldmont_binary" \
    "$staged_vulkan_binary" "$target_vulkan_binary"

common_options=(
    -DCMAKE_BUILD_TYPE=Release
    -DBUILD_SHARED_LIBS=OFF
    -DGGML_NATIVE=OFF
    -DGGML_AVX2=OFF
    -DGGML_AVX_VNNI=OFF
    -DGGML_FMA=OFF
    -DGGML_F16C=OFF
    -DGGML_BMI2=OFF
    -DGGML_AVX512=OFF
    -DGGML_CPU_ALL_VARIANTS=OFF
    -DGGML_OPENMP=ON
    -DGGML_CUDA=OFF
    -DGGML_SYCL=OFF
    -DGGML_METAL=OFF
    -DGGML_OPENCL=OFF
    -DGGML_BLAS=OFF
    -DLLAMA_OPENSSL=OFF
    -DLLAMA_USE_PREBUILT_UI=OFF
    -DLLAMA_BUILD_UI=OFF
    -DLLAMA_BUILD_TESTS=OFF
    -DLLAMA_BUILD_EXAMPLES=OFF
    -DLLAMA_BUILD_TOOLS=ON
    -DLLAMA_BUILD_SERVER=ON
    -DLLAMA_BUILD_APP=OFF
)

# build_runtime <build-dir> <sse42 ON|OFF> <avx ON|OFF> <vulkan ON|OFF> <march flags> <output-path>
# GGML_AVX and GGML_VULKAN are per-variant options, not common options: the
# Goldmont Plus and Vulkan variants need different values from the baseline.
build_runtime() {
    local build_dir="$1"
    local sse42="$2"
    local avx="$3"
    local vulkan="$4"
    local march_flags="$5"
    local output_path="$6"
    cmake -S "$source_dir" -B "$build_dir" \
        "${common_options[@]}" \
        "-DGGML_SSE42=$sse42" \
        "-DGGML_AVX=$avx" \
        "-DGGML_VULKAN=$vulkan" \
        "-DCMAKE_C_FLAGS=$march_flags" \
        "-DCMAKE_CXX_FLAGS=$march_flags"
    cmake --build "$build_dir" --config Release --target llama-cli --parallel "$build_jobs"
    local built_binary="$build_dir/bin/llama-cli"
    if [[ ! -x "$built_binary" ]]; then
        echo "Expected llama.cpp CLI was not produced: $built_binary" >&2
        exit 1
    fi
    install -m 0755 "$built_binary" "$output_path"
}

# Always ship the generic x86-64/SSE2-capable portable baseline.
build_runtime "$generic_build_dir" OFF OFF OFF "" "$staged_binary"
if [[ "$(uname -m)" == "x86_64" ]]; then
    # This sibling is selected only after the app's runtime SSE4.2 feature check.
    # AVX, FMA, F16C and BMI2 remain disabled; the baseline is never replaced.
    build_runtime "$sse42_build_dir" ON OFF OFF "" "$staged_sse42_binary"
    install -m 0755 "$sse42_build_dir/bin/llama-cli" "$target_sse42_binary"
    # Goldmont Plus sibling for the Celeron N4000 target. Correction: Goldmont
    # Plus has NO AVX — GCC 13 leaves -mavx disabled for -march=goldmont-plus
    # and the N4000 feature list has no AVX — so AVX stays OFF here; enabling
    # it (GGML_AVX=ON or -mavx) would build a binary that faults with an
    # illegal instruction on the target CPU. The gain over the SSE4.2 sibling
    # is Goldmont Plus scheduling plus the AES/PCLMULQDQ/SHA/RDRAND/RDSEED/
    # MOVBE instruction set the compiler may use. Selected only after the
    # app's runtime Goldmont Plus feature check; the baseline is never replaced.
    build_runtime "$goldmont_build_dir" ON OFF OFF "-march=goldmont-plus" "$staged_goldmont_binary"
    install -m 0755 "$goldmont_build_dir/bin/llama-cli" "$target_goldmont_binary"
    # Vulkan sibling: the same pinned commit with the Vulkan backend enabled,
    # on the generic x86-64/SSE2 baseline (AVX off) so it stays portable. It
    # is NOT auto-selected by the app; it is for manual use via
    # STANBEYOND_LLAMA_CLI=/usr/local/bin/llama-cli-vulkan. GPU offload on
    # the UHD 600 shares the 4 GB memory budget and is unmeasured on the
    # N4000, so no speed or fit claim is made for it.
    build_runtime "$vulkan_build_dir" OFF OFF ON "" "$staged_vulkan_binary"
    install -m 0755 "$vulkan_build_dir/bin/llama-cli" "$target_vulkan_binary"
else
    rm -f -- "$staged_sse42_binary" "$target_sse42_binary" \
        "$staged_goldmont_binary" "$target_goldmont_binary" \
        "$staged_vulkan_binary" "$target_vulkan_binary"
fi

# Preserve upstream and vendored component license/notice files with their source paths.
find "$source_dir" -type f \
    \( -iname 'LICENSE' -o -iname 'LICENSE.*' -o -iname 'COPYING' -o -iname 'COPYING.*' -o -iname 'NOTICE' -o -iname 'NOTICE.*' \) \
    -print0 | while IFS= read -r -d '' notice; do
        relative="${notice#"$source_dir/"}"
        destination="$doc_dir/third-party/$relative"
        mkdir -p "$(dirname "$destination")"
        install -m 0644 "$notice" "$destination"
    done
cat > "$doc_dir/BUILD-INFO.txt" <<EOF
Bundled runtime: llama.cpp $llama_tag
Upstream: https://github.com/ggml-org/llama.cpp
Pinned commit: $llama_commit
Portable fallback: generic x86-64/SSE2 CLI at /usr/local/bin/llama-cli; OpenMP enabled; AVX, GPU backends and host-native tuning disabled.
Optional x86 variant: /usr/local/bin/llama-cli-sse42 is compiled with SSE4.2 only (all AVX-family flags disabled). The app selects it only after a runtime SSE4.2 CPU feature check and only when the file exists; otherwise it uses the generic fallback. This is capability-gated, not a measured performance claim.
Goldmont Plus variant: /usr/local/bin/llama-cli-goldmont is compiled with -march=goldmont-plus -O3 (Release build type; SSE4.2 on; AVX, AVX2, FMA and AVX512 off). Correction: the Celeron N4000 / Goldmont Plus has no AVX — GCC 13 leaves -mavx disabled for -march=goldmont-plus and the N4000 feature list has no AVX — so this build does NOT enable AVX; enabling it would fault on the target CPU. Its edge over the SSE4.2 sibling is Goldmont Plus scheduling plus the AES/PCLMULQDQ/SHA/RDRAND/RDSEED/MOVBE instruction set the compiler may use. The app selects it only after a runtime check for SSSE3, SSE4.1, SSE4.2, POPCNT, AES, PCLMULQDQ, RDRAND, RDSEED, SHA, XSAVE and MOVBE, and only when the file exists; otherwise it falls back to the SSE4.2 or generic binary. This is capability-gated, not a measured performance claim.
Vulkan variant: /usr/local/bin/llama-cli-vulkan is a separate build of the same pinned commit with -DGGML_VULKAN=ON on the generic x86-64/SSE2 baseline (AVX off). It is NOT auto-selected by the app; use it manually with STANBEYOND_LLAMA_CLI=/usr/local/bin/llama-cli-vulkan. GPU offload on the UHD 600 shares the 4 GB memory budget and is unmeasured on the N4000; no speed or fit claim is made. The image already ships libvulkan1 and mesa-vulkan-drivers (ANV); the build host needs libvulkan-dev, shaderc (glslc on Ubuntu 24.04) and spirv-headers to build it.
Selection order (when the file exists and the CPU reports the required features): llama-cli-goldmont, then llama-cli-sse42, then the generic llama-cli fallback. The generic fallback is always built and always the default when no optimized binary matches.
Project libraries are statically linked. License and notice files: third-party/ mirrors matching files from the pinned source tree.
The application invokes this CLI as a separate process. No model weights are included.
EOF

if [[ -x "$staged_sse42_binary" ]]; then
    printf 'Optional runtime-checked SSE4.2 variant: %s\n' "$staged_sse42_binary"
fi
if [[ -x "$staged_goldmont_binary" ]]; then
    printf 'Optional runtime-checked Goldmont Plus variant: %s\n' "$staged_goldmont_binary"
fi
if [[ -x "$staged_vulkan_binary" ]]; then
    printf 'Manual-use Vulkan variant (not auto-selected): %s\n' "$staged_vulkan_binary"
fi

printf 'Built and staged llama.cpp %s (%s): %s\n' "$llama_tag" "$llama_commit" "$staged_binary"
printf 'Third-party license/notice files staged under: %s\n' "$doc_dir"
