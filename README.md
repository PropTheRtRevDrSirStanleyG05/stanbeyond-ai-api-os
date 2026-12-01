# STANBEYOND AI API OS

A Debian-based live appliance for local AI workflows, built around a dedicated Rust GUI and local inference interfaces.

## Design goal

**Designed to maximize practical AI capability on Intel Celeron N4000 systems with Intel UHD Graphics 600 and 4 GB of RAM.** The project uses capability checks and low-overhead Linux components rather than assuming hardware features that the target does not have.

That is a design goal, not a measured performance claim. The N4000 laptop has not been accessed or tested. Public benchmark references in [`docs/PUBLIC_BENCHMARKS.md`](docs/PUBLIC_BENCHMARKS.md) cover specific CPU or image-tagging workloads; they do not establish LLM tokens per second, model fit, or this appliance’s performance on the target device.

## What it includes

- A native Rust `eframe`/`egui` GUI for local model selection, metadata inspection, chat, hardware observations, and Hugging Face browsing.
- A pinned llama.cpp CPU runtime with a generic x86-64/SSE2 fallback and an optional SSE4.2-only executable selected only when the running CPU reports support. This is capability-gated, not a measured speedup.
- An optional stateless HTTP API bound only to `127.0.0.1`, plus a separate opt-in MCP server over local standard input/output.
- Direct use of GGUF files on already-mounted drives; existing files are used in place rather than copied into the app library.
- A separate experimental Wayland kiosk image using greetd and Cage instead of the full Xorg/LightDM/Openbox desktop stack.

The current llama.cpp build has Vulkan inference disabled. The UHD 600 is probed for graphics/Vulkan capabilities, but it is **not used for model inference in these images** and no iGPU acceleration result is claimed. No model weights are bundled. The live images are demos, not an installer; the default boot is volatile, with a separate opt-in persistence choice documented in [`docs/BOOT_IMAGE.md`](docs/BOOT_IMAGE.md).

## Images and building

Prebuilt OS images and companion licensing documents are distributed as assets on this repository’s GitHub Releases page. ISO files are kept out of the source tree and are not committed to Git.

To build the standard image on a Debian/Ubuntu x86-64 host with the prerequisites described in [`docs/BOOT_IMAGE.md`](docs/BOOT_IMAGE.md):

```sh
scripts/build-live-image.sh
scripts/verify-live-image.sh stanbeyond-appliance-amd64.hybrid.iso
```

To build the separate Wayland kiosk image without using or overwriting the existing images:

```sh
scripts/build-wayland-kiosk-image.sh
scripts/verify-wayland-kiosk-image.sh stanbeyond-appliance-wayland-kiosk-amd64.hybrid.iso
```

The N4000-focused image has its own build and verification scripts; see [`docs/BOOT_IMAGE.md`](docs/BOOT_IMAGE.md) and `scripts/build-n4000-image.sh`. Do not treat a successful build or a virtual-machine smoke test as a hardware-performance result.

## Hardware and safety limits

- The standard image previously reached its GUI in Sandbox-only QEMU using a virtual CPU and llvmpipe. This is not an N4000/UHD 600 test. The separate kiosk image passed static verification, including BIOS/UEFI boot-entry checks, but was not runtime-boot-tested.
- No target-device LLM throughput, model compatibility, or GPU acceleration is established. Four gigabytes of system memory are shared with Linux, graphics, runtime, and model context.
- The HTTP API has no authentication, so keep it on loopback and do not expose it to a LAN, tunnel, or reverse proxy.
- The MCP process can inspect and run inference against local model paths available to the user; use it only with a trusted local client.
- Read [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md), [`docs/FEASIBILITY.md`](docs/FEASIBILITY.md), and [`docs/PROJECT_STATUS.md`](docs/PROJECT_STATUS.md) for implementation details and current limits.

## License

Project-authored source code is released under the MIT License, Copyright (c) 2026 Stanley F. Garland; see [`LICENSE`](LICENSE). This statement does **not** relicense the operating-system images or third-party components. The source tree includes a bundled Rust crate license/notice collection in [`LICENSES/README.md`](LICENSES/README.md). The images also contain Debian packages under their respective licenses, llama.cpp and its bundled notices, and (in the standard and Wayland images) Intel graphics firmware from Debian’s `non-free-firmware` archive. See [`THIRD-PARTY-NOTICES.md`](THIRD-PARTY-NOTICES.md), [`docs/DEPENDENCY-LICENSE-INVENTORY.md`](docs/DEPENDENCY-LICENSE-INVENTORY.md), and the package copyright files in each image under `/usr/share/doc/`.
