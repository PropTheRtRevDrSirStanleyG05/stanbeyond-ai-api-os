# STANBEYOND AI Appliance (working title)

A Rust-first userspace prototype for a dedicated local-AI appliance. The required graphical interface is a first-class part of the application, not a terminal-only workflow.

## Current milestone

The native GUI reports CPU features, memory, Linux DRM nodes, Vulkan devices/compute queues/extensions, and available storage, thermal, power, and `io_uring` observations. These are read-only host probes, not inference benchmarks. For a selected GGUF, it reads the fixed-size header, bounded selected metadata, and a bounded histogram of tensor descriptor type IDs without reading model weights; it can also attempt one aligned, read-only 4 KiB `O_DIRECT` read. A model can be dropped onto the window or its local path can be entered.

The GUI keeps llama.cpp as the default CPU runtime and fallback. An opt-in Rust `cera-backend` feature adds an experimental Cera v0.7.5 in-process path for a narrow architecture/tensor-ID metadata-gated subset; both backends now stream generated assistant text to the window while generation is underway. Unsupported, incomplete, and uninspected GGUFs use llama.cpp. This gate does not establish that a particular checkpoint loads, fits, or runs correctly. Cera uses its own auto-configured CPU thread pool, so the UI thread slider directly controls llama.cpp only. The optional build disables Cera's default feature set, enables `mmap` and `parallel`, and does not use Candle. The prototype is not included in the default live ISO. All llama.cpp runs request the asymmetric `iq4_nl` K / `q4_0` V cache pair (with `q4_0`/`q4_0` kept as a safe fallback the user can select) and context shifting with one leading token retained; the pinned runtime can disable shifting for model contexts that do not support it. Cera remains automatically selected by its metadata gate, but Cera 0.7.5 has no Q4 cache mode, so it uses shift-capable F16 with one prefix token retained where supported. Cache quantization and rolling context are therefore best-effort across models/backends, not universal guarantees. In the default build, the GUI invokes a CLI built from the pinned [llama.cpp v1.1.0 source tag](https://github.com/ggml-org/llama.cpp/releases/tag/v1.1.0) as a separate process; that binary reports `1.1.0-dev` for this commit. Prompt text is passed through a mode-0600 temporary file rather than a command-line argument. The stdout reader waits for and removes llama.cpp's startup text and exact echoed prompt boundary, then forwards assistant output chunks as they arrive and strips the CLI exit footer; stderr remains separate for diagnostics. Output is capped at 1 MiB, and Stop terminates the CLI child. The prompt file is removed when the run ends; no response file is needed. The GUI now keeps completed turns in a bounded in-memory chat history with a 256 KiB message-text cap; it includes the newest complete turns that fit under the existing 16 KiB prompt-byte limit as a plain-text transcript in the next user prompt. When the transcript would overflow, older turns are first compressed (redundant whitespace, filler words and repeated boilerplate, at most 25% removed) instead of being dropped silently, and evicted older turns are covered by a short extractive rolling summary (about 200 tokens) pinned immediately after the context header when it fits; the newest turn and the current message are never compressed or summarised. The first message remains unchanged, and only successful, non-truncated responses are kept in session history. This provides cross-turn text continuity, not native multi-message template handling or a persistent runtime/KV session; app restarts clear history and changing the selected model path starts a fresh chat. No chat history is written to disk. The appliance build keeps a generic x86-64/SSE2 CLI and, on x86-64, also ships an SSE4.2-only sibling and a Goldmont Plus sibling (`llama-cli-goldmont`, `-march=goldmont-plus -O3`, SSE4.2 on), plus a separate Vulkan-enabled sibling (`llama-cli-vulkan`, `-DGGML_VULKAN=ON` on the generic baseline). The app selects the CPU binaries in the order goldmont, then SSE4.2, then generic, each only after a runtime CPU feature check and only when the file exists. Correction: Goldmont Plus has no AVX — GCC 13 leaves `-mavx` disabled for `-march=goldmont-plus` and the N4000 feature list has no AVX — so the goldmont build keeps AVX, AVX2, FMA and AVX512 off; enabling AVX would fault on the target CPU. The Vulkan sibling is NOT auto-selected: it is manual-use only via `STANBEYOND_LLAMA_CLI=/usr/local/bin/llama-cli-vulkan`, because GPU offload on the UHD 600 shares the 4 GB memory budget and is unmeasured on the N4000. Building the Vulkan variant needs `libvulkan-dev`, `shaderc` (`glslc` on Ubuntu 24.04 — there is no `shaderc` package there) and `spirv-headers` on the build host; the script fails with those package names if they are missing (the `spirv-headers` check was added after the Vulkan configure step failed on a host that had `glslc` and the Vulkan headers but no SPIRV-Headers CMake config). Compile-tested 2026-12-05 on Ubuntu 24.04 (GCC 13.3.0, CMake 3.28.3, `BUILD_JOBS=4`, 4 vCPU / 7.7 GB RAM host, loaded): all four variants built from pinned llama.cpp v1.1.0 commit `1715275` and report `version: 1.1.0-dev (build 1, commit 1715275)` — generic 18,560,600 B, SSE4.2 18,560,600 B, Goldmont Plus 18,994,784 B (build 14m36s), Vulkan 54,096,080 B (build 17m59s, links `libvulkan.so.1`). The Goldmont Plus binary contains no VEX/AVX instructions (objdump scan: 0 VEX-mnemonic lines) and runs on the build host; the N4000 still needs its own boot/run test — no speed claim. Full build log kept at `~/workspace/runtime-build-2026-12-05.log` (scratch-copy run; the main clone was not rebuilt). The image already ships `libvulkan1` and `mesa-vulkan-drivers` (ANV) at runtime. All of this is capability-gated, not a measured speedup claim. The runtime, C++/OpenMP libraries, and upstream license/notice files are packaged in the live image; model weights are not included. The current catalog, descriptor inspection, and runtime validation did not download or load model weights and establish neither arbitrary GGUF compatibility nor performance on the N4000 target.

## Generation controls, token compression and unified context backend

All of the following are **requests to the runtime, not guarantees** — the pinned llama.cpp CLI or the selected model may ignore them, and nothing here is a measured speed, memory, or quality result on the N4000 (no llama.cpp run, ISO, or N4000 test was performed for this change).

**Generation controls** (GUI sliders/controls, HTTP API and MCP `complete_local_model` accept the same optional fields, defaulting to the GUI defaults):

| Control | CLI flag (llama.cpp v1.1.0 CLI) | Default | Notes |
|---|---|---|---|
| GPU layers requested | `--ngl N` | `0` (CPU only) | 0–99. The appliance has no GPU backend; this is a request the CPU build may ignore. |
| Micro-batch | `--ub N` | `64` | Only 64 or 128 are exposed, the sizes that fit N4000-sized contexts without a large RAM spike. |
| Flash attention | `-fa on` / `-fa off` | on | Spelled as the pinned CLI documents it (`-fa, --flash-attn [on\|off\|auto]`). |
| K cache type | `--cache-type-k` | `iq4_nl` | Any type in the pinned CLI's allowed list. |
| V cache type | `--cache-type-v` | `q4_0` | Any type in the pinned CLI's allowed list. |
| Safe cache types | — | off | When on, the CLI receives `q4_0`/`q4_0` instead of the requested asymmetric pair. Use it if `iq4_nl` fails. |
| Prompt-cache reuse | — | `256` | **llama-server-only.** `--cache-reuse` exists in the pinned v1.1.0 server README but not in the CLI README; passing it to `llama-cli` would make the subprocess exit with an unknown-argument error, so it is validated and held for a future server mode and never passed to the CLI. Upstream server default is 0 (disabled). |
| Context-state folder | — | app data `context-state/` | **llama-server-only as a CLI flag.** `--slot-save-path` exists only in the pinned v1.1.0 server README. The app validates the directory (absolute, under the user's home folder, never a system path) and uses it as the context-backend state location; it is never passed to `llama-cli`. |

**Experimental pillars** (GUI "Experimental pillars" group, HTTP API and MCP `complete_local_model` accept the same optional fields; `GET /v1/capabilities` lists them under `experimental_pillars`). All are **off by default, individually toggleable, and requests to the runtime, not guarantees** — see `docs/EXPERIMENTAL_PILLARS.md` for the per-pillar status. Implemented: n-gram and draft-model speculative decoding (`--spec-type ngram-simple` / `draft-simple` / `draft-mtp` / `draft-eagle3`, `--spec-draft-model`, `--spec-draft-n-max` 1–16, draft KV `q4_0`/`q4_0`); grammar-file constrained decoding (`--grammar-file`, at most 64 KiB); Direct I/O load (`--load-mode dio`, only sent when the read-only O_DIRECT probe succeeds for the model file — `--lazy-mode on` is deliberately not paired with it, because it requires mmap and dio takes precedence over mmap); activation steering (`--control-vector` / `--control-vector-scaled`); static tensor placement (`--override-tensor <pattern>=<buffer type>,...`); MoE expert placement (`--cpu-moe`, `--n-cpu-moe`, `--moe-cache-mib`, `--moe-cache-cpu-share`); LoRA adapters (`--lora` / `--lora-scaled`, same-base only); paired wired RPC workers (`--rpc host:port,...`, at most 8). Flash attention (`-fa`) was already present. If the backend rejects a pillar flag outright, the run is retried once without any pillar option; other failures are not retried. The import-time topology profiler (`POST /v1/inspect` `topology`, GUI inspection panel) reports layers, heads, tensor-type counts, data-section alignment, the O_DIRECT probe result, and an MoE expert-count estimate from `*_exps*` tensor names/dimensions — weights are never read. Mounted volumes and model listings now also carry a storage tier (`internal` / `sd_card` / `usb` / `unknown`, classified from the `/dev` node name) for latency-tier placement decisions; choosing where a file lives by tier is not implemented. No pillar option is a default, and none of them was verified with a real model file here — each still needs a smoke run with a real file on the laptop before it becomes a default. `bash scripts/verify-pillar-flags.sh` statically re-checks the flag spellings against the pinned v1.1.0 CLI README.

**Token compression + rolling context** (`src/context.rs`, wired into `src/chat.rs`): before a prompt is built, older turns — never the newest turn or the current message — are compressed by trimming redundant whitespace, filler words and repeated boilerplate, with a hard cap of 25% removal. Turns that still do not fit are evicted, and a short extractive rolling summary of the evicted turns (about 200 tokens, first-fragment recap per turn, labelled as not model output) is pinned immediately after the context header when it fits. All caps stay: 16 KiB prompt, 1 MiB output, 256 KiB in-memory history.

**Unified context backend** (`src/context.rs`): the backend is chosen automatically from the model architecture and shown in the GUI ("Context backend") and in API/MCP `cache_context_policy` (`requested.context_backend`) and `GET /v1/capabilities` (`context_backends`).

- **Kv4** — transformers, and any unrecognised architecture: Q4 KV cache streamed to a pre-allocated, 4 KiB-aligned disk file under the context-state folder. This is config and file-path plumbing in the app; the actual KV streaming is done by llama.cpp.
- **Clm** — RWKV, Mamba, Chimera-type and LFM2 (hybrid-recurrent) models: a fixed-size recurrent-state file (`recurrent-state.clm`) under the context-state folder. The state file is config/plumbing only; the recurrent runtime owns the state format.

No on-the-fly quantisation and no Safetensors-first loading are implemented. A read-only GGUF aligner helper (`gguf_alignment_report` in `src/context.rs`, using the tensor-layout scan in `src/gguf.rs`) reports whether a GGUF file's tensors are 4 KiB-aligned for O_DIRECT streaming and what a one-time offline repack would do; it never modifies the model file.

The rebuilt Debian 13 amd64 hybrid ISO passed the static checks in `bash scripts/verify-live-image.sh stanbeyond-appliance-amd64.hybrid.iso`. The verifier confirms BIOS/UEFI boot metadata; the volatile default and opt-in persistent-data GRUB entries; the embedded GUI, generic and SSE4.2 CPU CLI files, runtime notices and required libraries; the target catalog and public Hugging Face workflow; direct-use/no-copy and confirmed, library-confined deletion safeguards; and absence of `.gguf`, `.safetensors`, and `.ggml` weights in the embedded filesystem. The ISO is **1,124,503,552 bytes**. A BIOS-path QEMU 8.2.2 TCG smoke test reached the AI Appliance Console with a virtual Intel Atom Denverton CPU, 4 GiB RAM, two vCPUs, a read-only ISO, no virtual hard disk, and networking disabled. The GRUB menu has no automatic timeout, so Enter selected the default volatile live entry; the guest displayed llvmpipe graphics. This verifies boot-to-GUI only in that virtual configuration—not N4000/UHD 600 compatibility or performance. UEFI boot remains statically verified only. The N4000 laptop was not accessed or tested. The default boot remains ephemeral, with an additional GRUB choice for `/home/appliance` on a separately prepared ext4 volume labeled `STANBEYOND_DATA`. See [`docs/BOOT_IMAGE.md`](docs/BOOT_IMAGE.md) for image details.

No claim is made that any model runs at a usable speed on the N4000. No work or test is performed on that laptop.

## Build and run

The Rust GUI and unit tests use Cargo:

```sh
cargo test --workspace --locked
cargo run --release
```

(The `--workspace` flag matters: the repo is a workspace with the
GUI package and the `ai_worker` member crate, and a plain
`cargo test` only runs the current package's tests.)

For local generation on a Linux development host, build the pinned CPU runtime and point the GUI at its built CLI (or have a compatible `llama-cli` on `PATH`):

```sh
scripts/build-cpu-runtime.sh
STANBEYOND_LLAMA_CLI="$PWD/target/llama.cpp-build/bin/llama-cli" cargo run --release
```

## Local inference API

The API is an opt-in alternative entry point; the normal launch still opens the GUI. Build the pinned CPU runtime (or provide a compatible `llama-cli` on `PATH`) and start the API on loopback port 7870 with:

```sh
scripts/build-cpu-runtime.sh
STANBEYOND_LLAMA_CLI="$PWD/target/llama.cpp-build/bin/llama-cli" cargo run --release -- --api
# choose another local port with: --api 7871
```

It listens only on `127.0.0.1` and has no authentication, so do not expose it through a reverse proxy, tunnel, or LAN bind. The stateless API exposes `GET /health`, `GET /v1/models` (the app-managed library), `GET /v1/mounted-models` (bounded mounted-drive discovery), `GET /v1/profiles` (the built-in target profile catalog), `GET /v1/capabilities`, `POST /v1/inspect`, `POST /v1/completions`, and the text-only OpenAI-compatible `POST /v1/chat/completions`. `/v1/capabilities` returns fresh observations from the same read-only host probes used by the GUI: CPU features and caches, memory, DRM/Vulkan enumeration, block-device attributes, thermal zones, power supplies, and `io_uring` queue-creation status. Unknown probe values remain `null` or empty; the endpoint describes the host running the API, not the N4000 or any other target, and is not a performance benchmark or compatibility verdict. Vulkan enumeration submits no compute work, and the `io_uring` probe submits no I/O. `/v1/inspect` accepts a local GGUF path and returns the bounded header, selected metadata, and tensor-type counts without returning the path or reading tensor weights. Its `file_size_bytes` remains the on-disk size; `memory_estimate` separately reports nominal Q4/FP16 K/V payload bytes at the declared context when shape metadata is sufficient, while resident memory is explicitly unknown. These are payload estimates, not memory-fit verdicts. The chat route accepts a `messages` array with string content, converts the roles into a bounded plain-text transcript, and returns OpenAI-style `chat.completion` JSON or `chat.completion.chunk` SSE; `max_completion_tokens` and the legacy `max_tokens` are accepted. It is not a model-native chat-template path and does not support tool calling, multimodal content, or multiple choices. For both generation routes, `model` is a local GGUF path; an explicit path can point to a mounted drive and is used in place without copying. No weights are downloaded, no conversation history is retained, and only one generation runs at a time.

Discover the built-in target profiles with:
```sh
curl http://127.0.0.1:7870/v1/profiles
```
The response reuses the static profile catalog, including checkpoint references, quantization preferences, and each profile's capability-gate note. Profile metadata does not establish checkpoint availability, runtime compatibility, memory/device fit, correctness, or speed; discovery does not load or download model weights.
The local stdio MCP server exposes the same catalog through `list_target_model_profiles`; current protocol clients receive `structuredContent`, while legacy clients receive the JSON in a text block.

Discover GGUFs on already-mounted user-media drives with:
```sh
curl http://127.0.0.1:7870/v1/mounted-models
```
Each result's `id` is the existing local path to pass directly to `/v1/inspect`, `/v1/completions`, or `/v1/chat/completions`; discovery never copies or downloads it. The scan is limited to `/dev` block-device mounts beneath `/media`, `/mnt`, and `/run/media`. It skips symlinks, every nested mountpoint (including same-device bind mounts), other-device filesystem boundaries, and paths longer than 4096 bytes. Limits are 16 mounted volumes, depth 4 below each mount root, 256 directories, 4096 directory entries, and 32 returned GGUFs. The response includes these limits, counts, filesystem-error count, and `scan.incomplete`; treat results as partial when that flag is true, including when a nested mountpoint is skipped. Only listed paths and filenames are exposed, and no model weights are opened.

Read current host observations with:
```sh
curl http://127.0.0.1:7870/v1/capabilities
```

Inspect a model in place (including a file on a mounted drive) with:
```sh
curl http://127.0.0.1:7870/v1/inspect \
  -H 'Content-Type: application/json' \
  -d '{"model":"/path/to/model.gguf"}'
```
The JSON request uses the same bounded body limit as other API requests; inspection accepts only the `model` field and does not load weights or establish runtime compatibility, memory fit, output quality, or speed. If the declared context or required shape fields are missing or inconsistent, the K/V estimate status is `unknown` and payload byte values are `null`. The response always reports resident memory as unknown; its exact on-disk file size is not a RAM requirement.

```sh
curl http://127.0.0.1:7870/v1/completions \
  -H 'Content-Type: application/json' \
  -d '{"model":"/path/to/model.gguf","prompt":"Write one short sentence.","max_tokens":64,"temperature":0.8,"top_p":0.95,"top_k":40}'
```
For incremental SSE output, use `curl -N` and opt in with `stream:true`:
```sh
curl -N http://127.0.0.1:7870/v1/completions \
  -H 'Content-Type: application/json' \
  -d '{"model":"/path/to/model.gguf","prompt":"Write one short sentence.","max_tokens":64,"stream":true}'
```

Chat clients can use the same local model path and opt into streaming:
```sh
curl -N http://127.0.0.1:7870/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -d '{"model":"/path/to/model.gguf","messages":[{"role":"user","content":"Write one short sentence."}],"max_completion_tokens":64,"stream":true}'
```
On `/v1/completions`, each `data:` event carries text in `choices[0].text`; on `/v1/chat/completions`, generated text is in `choices[0].delta.content`. Both streams end with a finish event and `data: [DONE]`. The formatted prompt remains capped at 16 KiB, generated output at 1 MiB, and supported generation limits are validated before runtime launch. The server accepts at most eight concurrent HTTP handlers, with one active generation. See [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) for API scope and limitations.

Buffered API responses include a top-level `cache_context_policy`; SSE responses include it on the terminal completion chunk, leaving intermediate text chunks unchanged. It distinguishes the requested KV pair (default `iq4_nl` K / `q4_0` V, or `q4_0`/`q4_0` when the safe fallback is selected) and rolling-context settings, the chosen unified context backend (`kv4` or `clm`, with its state location), backend expressibility/configuration, unsupported settings, and runtime effects that remain unknown. llama.cpp receives the cache-type and context-shift flags, but the response does not claim the runtime/model honored them. `cache_reuse` and `slot_save_path` are llama-server-only settings and are never passed to the llama-cli subprocess. Cera v0.7.5 cannot express Q4, so its adapter uses shift-capable F16 with one prefix token retained; model/context behavior remains unverified. If Cera falls back before output, the response reports llama.cpp. MCP `complete_local_model` returns this status in `structuredContent` for protocol `2025-06-18`; legacy `2024-11-05` clients receive it as an additional JSON text block.

Chat requests may set `response_format` to `{"type":"json_object"}` or strict `{"type":"json_schema","json_schema":{"name":"answer","schema":{"type":"object"}}}`; schemas are limited to 8 KiB. The pinned llama.cpp CLI applies its JSON-Schema-to-grammar converter, so only the schema features supported by that converter are available. Cera 0.7.5 does not support constrained JSON: if the automatic metadata gate selects Cera, the API rejects the request before generation rather than silently weakening the constraint. JSON response-format requests are available on `/v1/chat/completions`, not `/v1/completions`; streamed responses may be incomplete when a generation limit is reached.

For example, to require a JSON object:
```sh
curl http://127.0.0.1:7870/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -d '{"model":"/path/to/model.gguf","messages":[{"role":"user","content":"Return a short answer."}],"response_format":{"type":"json_object"}}'
```

## Optional local MCP interface

The optional MCP server is a separate stdio mode; it does not open an HTTP or other network listener. Build the app, then register the executable as a local MCP subprocess in a trusted MCP client:

```sh
cargo build --release
```

Example client configuration (replace the executable path with this checkout's absolute path):

```json
{
  "mcpServers": {
    "stanbeyond-ai-appliance": {
      "command": "/absolute/path/to/stanbeyond-ai-appliance/target/release/stanbeyond-ai-appliance",
      "args": ["--mcp"]
    }
  }
}
```

The server speaks MCP JSON-RPC over newline-delimited stdin/stdout and writes no startup banner to stdout. It exposes `list_local_models` for direct `.gguf` files in the app-managed library, `inspect_local_model` for bounded inspection of an explicitly supplied `.gguf` path, `complete_local_model` for one bounded completion, and `get_host_capabilities` for the same fresh read-only host snapshot returned by `GET /v1/capabilities`. Capability observations are not a performance benchmark or a model/runtime compatibility result; unknown probe values remain unknown. Inspection reads the GGUF header, selected metadata, and tensor descriptors only—not tensor weights. Its response separates on-disk size from the same nominal Q4/FP16 K/V payload estimates and explicitly unknown resident memory returned by HTTP inspection; neither transport reports a fit verdict. Mounted-drive paths are used in place; weights are not copied or downloaded, and no conversation state is retained. Completion uses the same validation, 16 KiB prompt cap, 1 MiB output cap, llama.cpp default/fallback, and optional Cera routing as the HTTP API. It also accepts optional `response_format` values `text`, `json_object`, or strict `json_schema` (object schema up to 8 KiB). JSON-constrained output is rejected before generation when automatic routing selects Cera 0.7.5; llama.cpp supports its converter subset, and successful buffered output is checked for valid JSON but not full JSON Schema conformance. Ensure a compatible `llama-cli` is on `PATH`, or set `STANBEYOND_LLAMA_CLI` in the MCP client's server `env` to the path built by `scripts/build-cpu-runtime.sh`. Keep the MCP client local and trusted: a client that can invoke this process can inspect and request inference using local model paths accessible to the user. This mode is opt-in with `--mcp`; the normal launch still opens the GUI, and `--api` remains a separate loopback-only mode.

For long completions, a request may include `_meta.progressToken`; the server then sends `notifications/progress` with cumulative output-byte counts (not token estimates and without a total). A matching `notifications/cancelled` stops the active backend run and completes the JSON-RPC request with cancellation error `-32800`. Completion text remains buffered until the final tool result, and MCP admits only one generation at a time.

To compile and run the optional Cera prototype, use the explicit Cargo feature (Cera v0.7.5 requires Rust 1.94 or newer). Keep a compatible `llama-cli` available for unsupported models and recoverable Cera setup failures:

```sh
cargo test --workspace --locked --features cera-backend
STANBEYOND_LLAMA_CLI="$PWD/target/llama.cpp-build/bin/llama-cli" cargo run --release --features cera-backend
```

Cera is selected only for the exact architecture/tensor-ID allowlist documented in [`docs/MODEL_PROFILES.md`](docs/MODEL_PROFILES.md); its compatibility gate does not load weights or guarantee fit. Cera is licensed Apache-2.0 OR MIT and its v0.7.5 manifest has no Candle dependency. See [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) for adapter limits and fallback behavior.

Choose a model from the local library, drop a `.gguf` file onto the window, or enter its path; then enter a prompt and start generation. Completed turns are shown in the chat panel and supplied on later sends as bounded plain-text context; each send still starts a fresh runtime run. A successful metadata inspection alone does not imply runtime support. The window uses `eframe`/`egui` with its glow renderer and needs a working X11 or Wayland session; it is not a direct DRM/KMS application.

The built-in model catalog provides selectable profiles for Stanley’s intended larger targets: Gemma 4 26B A4B, DiffusionGemma 26B A4B, LFM2.5 24B A2B, Gemma 4 12B, Mellum2.1 12B A2.5B, the latest official Qwen found in the 9B–12B range (Qwen3.5-9B), SenseNova Loop 9B, Spark X2.6 4B, optional Muse Glimmer 30B, BitNet/native binary–ternary examples, Bonsai, Maple, and rolling local-coding discovery. Ambiguous or unsupported targets stay labeled and capability-gated; a catalog profile does not imply fit, correctness, or speed. Qwen3 0.6B Q8_0 is strictly a backend-plumbing smoke test and is not representative of these targets.

The Hugging Face browser reads public model-card and GGUF metadata only. It shows repository license, quantization, listed file size, and file role; it ranks Unsloth UD first and verified i1/IQ importance-matrix alternatives next, with other quantizations clearly labeled. UD and i1 are separate formats. MTP, projector/mmproj, and imatrix sidecars are marked auxiliary. Weights are never fetched automatically: selecting a standalone file, passing the available-space preflight, and choosing **Download selected GGUF** are all required. See [`docs/MODEL_PROFILES.md`](docs/MODEL_PROFILES.md) for public sources and runtime limits.

## Local model library

The GUI scans direct `.gguf` files already present in `${XDG_DATA_HOME:-$HOME/.local/share}/stanbeyond-ai-appliance/models`; it does not copy existing files into this directory. The mounted-drive browser lists mounted user-media volumes and selects a regular `.gguf` at its existing path for direct inference; keep that drive mounted while using it. Dropped files and entered paths are also inspected and used in place. **Delete** opens an in-app confirmation and is restricted to regular `.gguf` files that are direct children of the app-managed library; mounted-drive files and other paths cannot be deleted through this control. If you choose to download a public Hugging Face GGUF, enter an existing destination folder path of your choice, pass the free-space check, and explicitly start the save; the file is downloaded directly there, with no second library copy. The destination is never created by preflight, and existing files are not overwritten. In the live image the app library is normally under `/home/appliance`; its existing files survive reboot only when the opt-in persistent-data boot and separately prepared volume cover that home directory. The default live boot remains ephemeral.

To build a bootable live ISO on a Debian/Ubuntu build host, install a current Trixie-compatible `live-build`, `debootstrap`, `debian-archive-keyring`, `xorriso`, `squashfs-tools`, `e2fsprogs`, Rust/Cargo, CMake, Git, and a C++ compiler, then run:

```sh
scripts/build-live-image.sh
scripts/verify-live-image.sh stanbeyond-appliance-amd64.hybrid.iso
```

The ISO build fetches the pinned llama.cpp source from GitHub, builds the generic CPU CLI and the optional SSE4.2, Goldmont Plus, and Vulkan siblings, includes `curl` for public Hugging Face metadata and user-triggered downloads, includes the runtime’s MIT and bundled component notices, and stages these for live-build. Automatic Vulkan inference remains disabled: the Vulkan sibling ships only for manual use via `STANBEYOND_LLAMA_CLI`, because the exact UHD Graphics 600 driver/backend path and any benefit under the shared 4 GB memory budget are unverified. The Vulkan build needs `libvulkan-dev`, `shaderc` (`glslc` on Ubuntu 24.04) and `spirv-headers` on the build host (see the runtime paragraph above). It needs network access to GitHub and Debian package mirrors. See [`docs/PUBLIC_BENCHMARKS.md`](docs/PUBLIC_BENCHMARKS.md) for the public hardware evidence and caveats, and the pinned [upstream build guide](https://github.com/ggml-org/llama.cpp/blob/v1.1.0/docs/build.md), [CLI guide](https://github.com/ggml-org/llama.cpp/blob/v1.1.0/tools/cli/README.md), and [MIT license](https://github.com/ggml-org/llama.cpp/blob/v1.1.0/LICENSE).

To create a non-destructive ext4 image file for a Sandbox/QEMU persistence test, run `scripts/create-persistence-image.sh ./stanbeyond-data.img 8192`. It refuses to overwrite an existing path. See the boot-image guide before preparing a physical persistence volume.

## USB clustering (wired ADB, ephemeral worker push)

The GUI discovers USB network interfaces and ADB devices, pushes a
small static Rust worker (`worker/src/main.rs`) to an authorized
Android/ChromeOS device at `/data/local/tmp/ai_worker`, forwards
`tcp:18080`, and runs it in the foreground of an `adb shell` session
so it dies when the cable is unplugged. The header badge shows
Standalone vs Cluster (with node count), and a mode switch is
deferred — never applied mid-generation — until the generation
finishes or is stopped. `GET /v1/cluster` returns the live snapshot;
`GET /v1/capabilities` carries cheap cluster observations. The
Wayland kiosk variant adds a udev rule (ADB interface + USB-net),
two oneshot units, a link/rescan helper that always exits 0, and
the `android-sdk-platform-tools` package. The worker binary is
never committed to git (`local/` is gitignored); the image build
stages it as `/usr/share/stanbeyond/ai_worker` via
`scripts/stage-ai-worker.sh`, which builds it on demand with
`scripts/build-ai-worker-android.sh` when `local/ai_worker` is
missing and FAILS the build rather than shipping an image without
it (explicit opt-out only: `STANBEYOND_SKIP_AI_WORKER=1`). The
reference build (2026-12-05) is a stripped aarch64 ELF, 429,120
bytes, sha256
`1b067ce6dd3d1e2818756387f51225480ee386d9ece812eaf8c26fdcc72c07e9`.
Generation still runs locally in both modes:
the worker protocol (v1) is ping/info/shutdown only, and no
inference offload or N4000 speed claim is made. Wi-Fi clustering
was overruled and is not implemented; the companion APK is a
documented fallback only and is not built. See
[`docs/USB_CLUSTERING.md`](docs/USB_CLUSTERING.md) for the full
design, on-laptop test steps, and what could not be verified
without real devices.

## Current boundaries

- Rust owns the GUI, hardware observations, bounded GGUF header/metadata/tensor-descriptor inspection, and backend control. llama.cpp performs model loading and CPU token generation in its own process; the optional Cera feature performs in-process model loading and generation.
- The Cera metadata gate accepts only `gemma4` or `qwen35` plus tensor IDs mapped in Cera v0.7.5. It is only a coarse preflight, not proof of exact checkpoint compatibility, memory fit, quality, or speed. Cera setup/load errors can fall back to llama.cpp before output; after partial output an error is reported to avoid duplicated text. Files outside or missing the gate use llama.cpp, whose compatibility is decided when its runtime attempts to load the model. The opt-in API is loopback-only, stateless and supports buffered JSON or opt-in SSE streaming; the separate opt-in MCP stdio mode exposes local model listing and bounded completion without opening a socket, with request-scoped progress and cancellation. Both accept local GGUF paths and retain no conversation state. The existing GUI chat retains a memory-only history capped at 256 KiB of message text and includes newest complete turns fitting the 16 KiB prompt cap, but it is not native multi-message or persistent runtime/KV state, and clears on app exit or model-path change. The unified context backend is config and file-path plumbing only: the Kv4 disk-file location and the `.clm` state path are selected by architecture, while the actual KV streaming is done by llama.cpp and no persistent runtime session exists. MCP resources, prompts, incremental MCP text streaming, automatic Vulkan inference selection, CUDA, CPU+iGPU scheduler, model stitching, network worker inference offload, and cloud service are not implemented. (USB clustering exists as discovery + ephemeral worker push + mode switching; the worker answers ping/info only and no generation is offloaded to it.)
- The appliance always retains a generic x86-64/SSE2 runtime fallback with OpenMP. An optional SSE4.2-only sibling is selected only when the running CPU reports that feature and the sibling exists; a Goldmont Plus sibling is selected first when the CPU reports SSSE3, SSE4.1, SSE4.2, POPCNT, AES, PCLMULQDQ, RDRAND, RDSEED, SHA, XSAVE and MOVBE and that sibling exists. AVX-family instructions remain disabled in every shipped CPU binary (Goldmont Plus has no AVX; enabling it would fault on the N4000). The Vulkan sibling is never auto-selected. This is capability-gated, has no N4000 performance measurement, and makes no speed claim.
- Hardware values are observations from the current host and are not copied from a machine profile. The current Sandbox result is not an N4000 result.
- Storage, temperature, and power readings are opportunistic, read-only kernel inventory. Missing values remain unknown; reported capacity does not imply throughput, and sensor coverage depends on the host and driver.
- GGUF inspection reads the header and selected metadata values, then scans bounded tensor descriptors for type-ID counts while seeking past weight payloads; it does not parse tokenizer contents or tensor weights. Metadata is file-declared and does not establish runtime support or model compatibility.
- The O_DIRECT check reads only the first 4 KiB of the selected file and never writes; `io_uring` is only checked by creating and dropping a queue. No privileged tuning of power limits, security mitigations, governors, huge pages, or swap settings is applied.
- The live image is an ephemeral kiosk/demo boot by default with automatic local login. The opt-in persistence entry covers only `/home/appliance` on a separate labeled ext4 volume; it does not install to internal storage or provide persistent system updates, recovery, encryption, or a hardened multi-user setup.

See [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) for design boundaries, [`docs/ROADMAP.md`](docs/ROADMAP.md) for retained capability-gated ideas, [`docs/PUBLIC_BENCHMARKS.md`](docs/PUBLIC_BENCHMARKS.md) for public reference results, and [`docs/BENCHMARK_PLAN.md`](docs/BENCHMARK_PLAN.md) for target-device validation planning.

## Upstream references: cache and context settings

- The pinned [llama.cpp v1.1.0 CLI documentation](https://github.com/ggml-org/llama.cpp/blob/v1.1.0/tools/cli/README.md) documents the K/V cache type and context-shifting options requested by the default backend.
- The pinned [Cera v0.7.5 session configuration](https://github.com/hyeons-lab/cera/blob/v0.7.5/cera/src/session.rs) and [cache implementation](https://github.com/hyeons-lab/cera/blob/v0.7.5/cera/src/kv_cache.rs) inform the automatic Cera path's F16 cache and context-retention requests. Runtime/model support is not universal, so these remain best-effort requests rather than guarantees.
The server speaks MCP JSON-RPC over newline-delimited stdin/stdout and writes no startup banner to stdout. It exposes `list_local_models` for direct `.gguf` files in the app-managed library; `list_mounted_models` for bounded metadata-only discovery on already-mounted user-media drives; `inspect_local_model` for bounded inspection of an explicitly supplied `.gguf` path; `complete_local_model` for one bounded completion; `get_host_capabilities` for the same fresh read-only host snapshot returned by `GET /v1/capabilities`; and `list_target_model_profiles` for the static target catalog. `list_mounted_models` returns existing local paths for in-place use, skips symlinks and nested filesystems on another device, and reports explicit caps and whether its scan is incomplete; it does not load weights. Capability observations are not a performance benchmark or a model/runtime compatibility result; unknown probe values remain unknown. Inspection reads the GGUF header, selected metadata, and tensor descriptors only—not tensor weights. Its response separates on-disk size from the same nominal Q4/FP16 K/V payload estimates and explicitly unknown resident memory returned by HTTP inspection; neither transport reports a fit verdict. Mounted-drive paths are used in place; weights are not copied or downloaded, and no conversation state is retained. Completion uses the same validation, 16 KiB prompt cap, 1 MiB output cap, llama.cpp default/fallback, and optional Cera routing as the HTTP API. It also accepts optional `response_format` values `text`, `json_object`, or strict `json_schema` (object schema up to 8 KiB). JSON-constrained output is rejected before generation when automatic routing selects Cera 0.7.5; llama.cpp supports its converter subset, and successful buffered output is checked for valid JSON but not full JSON Schema conformance. Ensure a compatible `llama-cli` is on `PATH`, or set `STANBEYOND_LLAMA_CLI` in the MCP client's server `env` to the path built by `scripts/build-cpu-runtime.sh`. Keep the MCP client local and trusted: a client that can invoke this process can inspect and request inference using local model paths accessible to the user. This mode is opt-in with `--mcp`; the normal launch still opens the GUI, and `--api` remains a separate loopback-only mode.
Each result's `id` is the existing local path to pass directly to `/v1/inspect`, `/v1/completions`, or `/v1/chat/completions`; discovery never copies or downloads it. The scan is limited to `/dev` block-device mounts beneath `/media`, `/mnt`, and `/run/media`. It skips symlinks, every nested mountpoint (including same-device bind mounts), other-device filesystem boundaries, and paths longer than 4096 bytes. Limits are 16 mounted volumes, depth 4 below each mount root, 256 directories, 4096 directory entries, and 32 returned GGUFs. The response includes these limits, counts, filesystem-error count, and `scan.incomplete`; treat results as partial when that flag is true, including when a nested mountpoint is skipped. Only listed paths and filenames are exposed, and no model weights are opened.

## Round 3 — 2026-12-05 (wrap-up at 85% usage, tree ready to push)

- **Inference offload via llama.cpp RPC — host side landed, NOT proven end-to-end.** `src/cluster.rs` now pushes/starts/probes a llama-rpc-server (aarch64 Android) alongside the Rust worker: single `tcp:50052` forward slot, loopback only, real ggml RPC HELLO handshake probe (protocol v10.0), per-node RPC state, offload block in the cluster snapshot/badge, and `resolve_offload()` shared by GUI/API. `src/inference.rs` retries once locally (dropping only `--rpc`) when the peer fails before any output; a mid-generation peer loss fails cleanly with a peer-drop note instead of retrying (which would duplicate output). The image build stages `local/llama-rpc-server` at `usr/share/stanbeyond/llama-rpc-server` when present. **Not done:** the pinned runtime builds do NOT enable `GGML_RPC` (default OFF), so `--rpc` is dead until `scripts/build-cpu-runtime.sh` gains `-DGGML_RPC=ON`; there is no Android rpc-server cross-build script yet and no GUI/API offload toggle yet. A host `ggml-rpc-server` + `llama-cli` pair built with `-DGGML_RPC=ON` exists in the stream copy only, and the end-to-end mock-peer run (host rpc-server + `llama-cli --rpc` + Qwen3-0.6B smoke model) was NOT run. No real-phone run. Never over Wi-Fi; never exposed beyond the USB interface / loopback.
- **Android worker binary — built and shipping wired.** Reference build (NDK 26.3.11579264, cargo-ndk): stripped aarch64 ELF, 429,120 bytes, SHA-256 `1b067ce6dd3d1e2818756387f51225480ee386d9ece812eaf8c26fdcc72c07e9`, reproducible here (two builds byte-identical). The binary stays out of git (`local/` gitignored); both image builders stage it at `usr/share/stanbeyond/ai_worker` via `scripts/stage-ai-worker.sh` (auto-builds when missing, validates ARM aarch64 ELF, hard-fails with instructions on failure, explicit opt-out only via `STANBEYOND_SKIP_AI_WORKER=1`). Verifiers require it and check it is a stripped aarch64 ELF. The worker has never run on real Android hardware.
- **Pillar smoke runs with a real model — done for 5 of 7.** Model: `Qwen/Qwen3-0.6B-GGUF`, `Qwen3-0.6B-Q8_0.gguf`, 639,446,688 bytes, SHA-256 `9465e63a22add5354d9bb4b99e90117043c7124007664907259bd16d043bb031`. Proven (exit 0, real CLI, host timings under CPU contention — NOT N4000 numbers): baseline, n-gram speculative (`--spec-type ngram-simple`, incl. a repetitive-prompt run), draft-model with the target as its own drafter (degenerate — proves the flag path only), grammar (`--grammar-file smoke/yes-no.gbnf`, output exactly `no`), Direct I/O (`--load-mode dio`), topology profiler (`POST /v1/inspect`: block_count 28, tensor_count 310, `direct_io_probe.available` true). No flag was rejected by the real v1.1.0 CLI. Untested: goldmont binary generating text (binary was never built in the smoke copy — round 2's compile test still stands) and draft-model with a genuinely smaller drafter (no smaller Qwen3 GGUF exists; the Base variant is gated). Full results in `docs/PILLAR_SMOKE_RESULTS.md`, reproducer in `smoke/run-smoke.sh`. One real bug found and fixed: the smoke profile claimed upstream context 32768, but the real file declares 40960 — `src/model_profiles.rs` now uses 40960.
- **ISO — NOT built.** live-build/debootstrap/qemu-utils/xorriso now install cleanly on this Ubuntu host, and a debootstrap of Trixie `--variant=minbase` succeeded — but only into a non-setgid directory (the setgid `~/workspace` refuses the `chown` debootstrap needs). The full image build (30–60+ min) was never started. See `docs/ISO_BUILD_RUNBOOK.md` for the exact Debian-host commands and the sandbox quirks. A release is therefore source-only unless an ISO is built on a Debian host first.
- **Verification at wrap-up:** `cargo test --workspace --locked`: 202 passed, 0 failed (196 main + 6 worker). `cargo fmt --check` clean. All `scripts/*.sh` pass `bash -n`. Boot fix re-checked intact (`_greetd`, logind/D-Bus ordering, `render,input` groups, `XDG_RUNTIME_DIR`, `seatd`). Nothing pushed, no tag, no release.
