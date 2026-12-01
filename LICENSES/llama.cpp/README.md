# llama.cpp source-tree license and notice files

Copied from [ggml-org/llama.cpp v1.1.0](https://github.com/ggml-org/llama.cpp/tree/v1.1.0) at commit `171527522610996f5f0acf12334e185156ca8f44`, the exact commit pinned by `scripts/build-cpu-runtime.sh`.

This directory contains 14 files matching the image build's `LICENSE*`, `COPYING*`, and `NOTICE*` filename filter. The image build stages the same source-tree matches under `/usr/share/doc/stanbeyond-ai-appliance/llama.cpp/third-party/`.

The match includes `cmake/license.cmake`, which is a CMake helper rather than a license text; it is present here because the image build's current filename filter stages it. The remaining matched files are upstream or vendored license text files. The set also includes files for source-tree components that may not be enabled in every build configuration; inclusion alone does not claim that each component is linked into the shipped binary.

Regenerate with `scripts/bundle-llama-license-files.py` (it clones the pinned tag and checks the commit), or pass an existing llama.cpp checkout as its argument.

| Source path | Bundled path |
|---|---|
| `cmake/license.cmake` | [`cmake/license.cmake`](cmake/license.cmake) |
| `gguf-py/LICENSE` | [`gguf-py/LICENSE`](gguf-py/LICENSE) |
| `LICENSE` | [`LICENSE`](LICENSE) |
| `ui/apps/chat/alias/LICENSE` | [`ui/apps/chat/alias/LICENSE`](ui/apps/chat/alias/LICENSE) |
| `ui/apps/chat/LICENSE` | [`ui/apps/chat/LICENSE`](ui/apps/chat/LICENSE) |
| `ui/apps/chat/src/lib/vendors/big-integer/LICENSE` | [`ui/apps/chat/src/lib/vendors/big-integer/LICENSE`](ui/apps/chat/src/lib/vendors/big-integer/LICENSE) |
| `ui/apps/chat/src/lib/vendors/nerdamer-prime/LICENSE` | [`ui/apps/chat/src/lib/vendors/nerdamer-prime/LICENSE`](ui/apps/chat/src/lib/vendors/nerdamer-prime/LICENSE) |
| `ui/lib/harness/LICENSE` | [`ui/lib/harness/LICENSE`](ui/lib/harness/LICENSE) |
| `ui/lib/ui/LICENSE` | [`ui/lib/ui/LICENSE`](ui/lib/ui/LICENSE) |
| `ui/lib/voice/LICENSE` | [`ui/lib/voice/LICENSE`](ui/lib/voice/LICENSE) |
| `vendor/cpp-httplib/LICENSE` | [`vendor/cpp-httplib/LICENSE`](vendor/cpp-httplib/LICENSE) |
| `vendor/hash/rotate-bits/LICENSE.md` | [`vendor/hash/rotate-bits/LICENSE.md`](vendor/hash/rotate-bits/LICENSE.md) |
| `vendor/hash/sha256/LICENSE` | [`vendor/hash/sha256/LICENSE`](vendor/hash/sha256/LICENSE) |
| `vendor/hash/xxhash/LICENSE` | [`vendor/hash/xxhash/LICENSE`](vendor/hash/xxhash/LICENSE) |
