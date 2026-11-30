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
target_sse42_binary="$generic_build_dir/bin/llama-cli-sse42"
staged_binary="$repo_root/config/includes.chroot/usr/local/bin/llama-cli"
staged_sse42_binary="$repo_root/config/includes.chroot/usr/local/bin/llama-cli-sse42"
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

# The server dependency always runs the UI asset target; avoid reusing stale web assets.
rm -rf -- "$generic_build_dir/ui/apps/chat/dist" "$generic_build_dir/ui/apps/chat/.ui-stamp"
rm -rf -- "$sse42_build_dir/ui/apps/chat/dist" "$sse42_build_dir/ui/apps/chat/.ui-stamp"
mkdir -p "$(dirname "$staged_binary")" "$doc_dir"
rm -f -- "$staged_sse42_binary" "$target_sse42_binary"

common_options=(
    -DCMAKE_BUILD_TYPE=Release
    -DBUILD_SHARED_LIBS=OFF
    -DGGML_NATIVE=OFF
    -DGGML_AVX=OFF
    -DGGML_AVX2=OFF
    -DGGML_AVX_VNNI=OFF
    -DGGML_FMA=OFF
    -DGGML_F16C=OFF
    -DGGML_BMI2=OFF
    -DGGML_AVX512=OFF
    -DGGML_CPU_ALL_VARIANTS=OFF
    -DGGML_OPENMP=ON
    -DGGML_CUDA=OFF
    -DGGML_VULKAN=OFF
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

build_runtime() {
    local build_dir="$1"
    local sse42="$2"
    local output_path="$3"
    cmake -S "$source_dir" -B "$build_dir" \
        "${common_options[@]}" \
        "-DGGML_SSE42=$sse42"
    cmake --build "$build_dir" --config Release --target llama-cli --parallel "$build_jobs"
    local built_binary="$build_dir/bin/llama-cli"
    if [[ ! -x "$built_binary" ]]; then
        echo "Expected llama.cpp CLI was not produced: $built_binary" >&2
        exit 1
    fi
    install -m 0755 "$built_binary" "$output_path"
}

# Always ship the generic x86-64/SSE2-capable portable baseline.
build_runtime "$generic_build_dir" OFF "$staged_binary"
if [[ "$(uname -m)" == "x86_64" ]]; then
    # This sibling is selected only after the app's runtime SSE4.2 feature check.
    # AVX, FMA, F16C and BMI2 remain disabled; the baseline is never replaced.
    build_runtime "$sse42_build_dir" ON "$staged_sse42_binary"
    install -m 0755 "$sse42_build_dir/bin/llama-cli" "$target_sse42_binary"
else
    rm -f -- "$staged_sse42_binary" "$target_sse42_binary"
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
Project libraries are statically linked. License and notice files: third-party/ mirrors matching files from the pinned source tree.
The application invokes this CLI as a separate process. No model weights are included.
EOF

if [[ -x "$staged_sse42_binary" ]]; then
    printf 'Optional runtime-checked SSE4.2 variant: %s\n' "$staged_sse42_binary"
fi

printf 'Built and staged llama.cpp %s (%s): %s\n' "$llama_tag" "$llama_commit" "$staged_binary"
printf 'Third-party license/notice files staged under: %s\n' "$doc_dir"
