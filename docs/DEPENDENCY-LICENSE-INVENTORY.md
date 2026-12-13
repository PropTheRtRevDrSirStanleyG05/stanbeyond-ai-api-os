# Cargo dependency license metadata inventory

> Scope note (2026-12-13): this inventory covers the OS/kiosk GUI's
> Cargo dependencies. The AI runner is Synthexis KeimKern Studio
> (`seedcore-lab`, MIT, project notices only — seeded-model licenses
> are held back and never shipped); its dependency notices live in
> the Synthexis repo and must be staged with the runner binary.
> Regenerate this inventory when the GUI's Cargo.lock changes.


Generated 2026-11-30 from the locked Cargo package metadata by `scripts/generate-dependency-license-inventory.py`. The script invokes `cargo metadata --format-version=1 --locked`; it does not rewrite `Cargo.lock`.

The inventory contains 326 external packages: 326 registry packages and 0 Git-sourced packages. Optional-feature dependencies may appear even when they are not linked into the default binary.
Packages without a declared `license` or `license_file` field: 0. Packages without an obvious license/notice-named file at the root of the cached source directory: 59.

The root-filename scan is only a triage aid: a package may store notices elsewhere, declare a license expression without shipping its text, or rely on metadata. It is not a legal review or a statement that an obligation is satisfied. Check each exact upstream crate/source distribution and the relevant license terms before redistributing a binary.

| Package | Version | Cargo license metadata | Source |
|---|---:|---|---|
| ab_glyph | 0.2.32 | Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| ab_glyph_rasterizer | 0.1.10 | Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| adler2 | 2.0.1 | 0BSD OR MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| ahash | 0.8.15 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| android-activity | 0.6.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| android-properties | 0.2.2 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| android_system_properties | 0.1.6 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| arboard | 3.7.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| arrayvec | 0.7.9 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| as-raw-xcb-connection | 1.0.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| ascii | 1.1.0 | Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| ash | 0.38.0+1.3.281 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| atomic-waker | 1.1.2 | Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| autocfg | 1.5.1 | Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| bit-set | 0.8.0 | Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| bit-vec | 0.8.0 | Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| bitflags | 1.3.2 | MIT/Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| bitflags | 2.13.2 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| block | 0.1.6 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| block2 | 0.5.1 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| bumpalo | 3.20.4 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| bytemuck | 1.25.2 | Zlib OR Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| bytemuck_derive | 1.12.1 | Zlib OR Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| byteorder-lite | 0.1.0 | Unlicense OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| bytes | 1.12.2 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| calloop | 0.13.0 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| calloop | 0.14.5 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| calloop-wayland-source | 0.3.0 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| calloop-wayland-source | 0.4.1 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| cc | 1.12.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| cfg-if | 1.0.5 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| cfg_aliases | 0.2.2 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| cgl | 0.3.2 | MIT / Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| chunked_transfer | 1.5.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| clipboard-win | 5.4.3 | BSL-1.0 | registry+https://github.com/rust-lang/crates.io-index |
| codespan-reporting | 0.11.1 | Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| combine | 4.6.9 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| concurrent-queue | 2.5.0 | Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| core-foundation | 0.9.4 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| core-foundation-sys | 0.8.7 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| core-graphics | 0.23.2 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| core-graphics-types | 0.1.3 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| crc32fast | 1.5.6 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| crossbeam-utils | 0.8.23 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| crunchy | 0.2.4 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| cursor-icon | 1.2.0 | MIT OR Apache-2.0 OR Zlib | registry+https://github.com/rust-lang/crates.io-index |
| dispatch | 0.2.0 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| dispatch2 | 0.3.1 | Zlib OR Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| displaydoc | 0.2.7 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| dlib | 0.5.3 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| document-features | 0.2.12 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| downcast-rs | 1.2.1 | MIT/Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| dpi | 0.1.2 | Apache-2.0 AND MIT | registry+https://github.com/rust-lang/crates.io-index |
| ecolor | 0.31.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| eframe | 0.31.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| egui | 0.31.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| egui-wgpu | 0.31.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| egui-winit | 0.31.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| egui_glow | 0.31.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| emath | 0.31.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| epaint | 0.31.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| epaint_default_fonts | 0.31.1 | (MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0 | registry+https://github.com/rust-lang/crates.io-index |
| equivalent | 1.0.3 | Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| errno | 0.3.15 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| error-code | 3.4.0 | BSL-1.0 | registry+https://github.com/rust-lang/crates.io-index |
| fax | 0.2.7 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| fdeflate | 0.3.7 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| find-msvc-tools | 0.1.16 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| flate2 | 1.1.11 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| foldhash | 0.1.5 | Zlib | registry+https://github.com/rust-lang/crates.io-index |
| foreign-types | 0.5.0 | MIT/Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| foreign-types-macros | 0.2.4 | MIT/Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| foreign-types-shared | 0.3.1 | MIT/Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| form_urlencoded | 1.2.3 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| futures-core | 0.3.34 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| futures-task | 0.3.34 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| futures-util | 0.3.34 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| gethostname | 1.1.0 | Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| getrandom | 0.4.3 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| gl_generator | 0.14.0 | Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| glow | 0.16.0 | MIT OR Apache-2.0 OR Zlib | registry+https://github.com/rust-lang/crates.io-index |
| glutin | 0.32.3 | Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| glutin-winit | 0.5.0 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| glutin_egl_sys | 0.7.1 | Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| glutin_glx_sys | 0.6.1 | Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| glutin_wgl_sys | 0.6.1 | Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| gpu-alloc | 0.6.2 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| gpu-alloc-types | 0.3.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| gpu-descriptor | 0.3.2 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| gpu-descriptor-types | 0.2.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| half | 2.7.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| hashbrown | 0.15.5 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| hashbrown | 0.17.2 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| heck | 0.5.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| hermit-abi | 0.5.3 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| hexf-parse | 0.2.1 | CC0-1.0 | registry+https://github.com/rust-lang/crates.io-index |
| httpdate | 1.0.3 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| icu_collections | 2.4.0 | Unicode-3.0 | registry+https://github.com/rust-lang/crates.io-index |
| icu_locale_core | 2.4.0 | Unicode-3.0 | registry+https://github.com/rust-lang/crates.io-index |
| icu_normalizer | 2.4.0 | Unicode-3.0 | registry+https://github.com/rust-lang/crates.io-index |
| icu_normalizer_data | 2.4.0 | Unicode-3.0 | registry+https://github.com/rust-lang/crates.io-index |
| icu_properties | 2.4.0 | Unicode-3.0 | registry+https://github.com/rust-lang/crates.io-index |
| icu_properties_data | 2.4.0 | Unicode-3.0 | registry+https://github.com/rust-lang/crates.io-index |
| icu_provider | 2.4.0 | Unicode-3.0 | registry+https://github.com/rust-lang/crates.io-index |
| idna | 1.1.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| idna_adapter | 1.2.2 | Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| image | 0.25.10 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| indexmap | 2.14.2 | Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| io-uring | 0.7.16 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| itoa | 1.0.19 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| jni | 0.22.4 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| jni-macros | 0.22.4 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| jni-sys | 0.3.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| jni-sys | 0.4.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| jni-sys-macros | 0.4.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| jobserver | 0.1.35 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| js-sys | 0.3.107 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| khronos-egl | 6.0.0 | MIT/Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| khronos_api | 3.1.0 | Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| libc | 0.2.191 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| libloading | 0.8.9 | ISC | registry+https://github.com/rust-lang/crates.io-index |
| libredox | 0.1.25 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| linux-raw-sys | 0.12.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| linux-raw-sys | 0.4.15 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| litemap | 0.8.3 | Unicode-3.0 | registry+https://github.com/rust-lang/crates.io-index |
| litrs | 1.1.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| lock_api | 0.4.14 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| log | 0.4.35 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| malloc_buf | 0.0.6 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| memchr | 2.8.3 | Unlicense OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| memmap2 | 0.9.12 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| memoffset | 0.9.1 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| metal | 0.31.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| miniz_oxide | 0.8.9 | MIT OR Zlib OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| miniz_oxide | 0.9.1 | MIT OR Zlib OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| moxcms | 0.8.1 | BSD-3-Clause OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| naga | 24.0.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| ndk | 0.9.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| ndk-context | 0.1.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| ndk-sys | 0.5.0+25.2.9519653 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| ndk-sys | 0.6.0+11769913 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| nohash-hasher | 0.2.0 | Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| num-traits | 0.2.19 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| num_enum | 0.7.6 | BSD-3-Clause OR MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| num_enum_derive | 0.7.6 | BSD-3-Clause OR MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| objc | 0.2.7 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc-sys | 0.3.5 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2 | 0.5.3 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2 | 0.6.5 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2-app-kit | 0.2.2 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2-app-kit | 0.3.2 | Zlib OR Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2-cloud-kit | 0.2.2 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2-contacts | 0.2.2 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2-core-data | 0.2.2 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2-core-foundation | 0.3.2 | Zlib OR Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2-core-graphics | 0.3.2 | Zlib OR Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2-core-image | 0.2.2 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2-core-location | 0.2.2 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2-encode | 4.1.0 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2-foundation | 0.2.2 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2-foundation | 0.3.2 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2-io-surface | 0.3.2 | Zlib OR Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2-link-presentation | 0.2.2 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2-metal | 0.2.2 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2-quartz-core | 0.2.2 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2-symbols | 0.2.2 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2-ui-kit | 0.2.2 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2-uniform-type-identifiers | 0.2.2 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| objc2-user-notifications | 0.2.2 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| once_cell | 1.21.4 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| orbclient | 0.3.55 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| ordered-float | 4.6.0 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| owned_ttf_parser | 0.25.1 | Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| parking_lot | 0.12.5 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| parking_lot_core | 0.9.12 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| paste | 1.0.15 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| percent-encoding | 2.3.2 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| pin-project | 1.2.0 | Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| pin-project-internal | 1.2.0 | Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| pin-project-lite | 0.2.18 | Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| pkg-config | 0.3.34 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| plain | 0.2.3 | MIT/Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| png | 0.18.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| polling | 3.11.0 | Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| potential_utf | 0.1.6 | Unicode-3.0 | registry+https://github.com/rust-lang/crates.io-index |
| proc-macro-crate | 3.5.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| proc-macro2 | 1.0.107 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| profiling | 1.0.18 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| pxfm | 0.1.30 | BSD-3-Clause OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| quick-error | 2.0.1 | MIT/Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| quick-xml | 0.41.0 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| quote | 1.0.47 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| r-efi | 6.0.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later | registry+https://github.com/rust-lang/crates.io-index |
| raw-window-handle | 0.6.2 | MIT OR Apache-2.0 OR Zlib | registry+https://github.com/rust-lang/crates.io-index |
| redox_syscall | 0.4.1 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| redox_syscall | 0.5.18 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| redox_syscall | 0.9.5 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| renderdoc-sys | 1.1.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| rustc-hash | 1.1.0 | Apache-2.0/MIT | registry+https://github.com/rust-lang/crates.io-index |
| rustc-hash | 2.1.3 | Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| rustc_version | 0.4.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| rustix | 0.38.44 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| rustix | 1.1.6 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| rustversion | 1.0.23 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| same-file | 1.0.6 | Unlicense/MIT | registry+https://github.com/rust-lang/crates.io-index |
| scoped-tls | 1.0.1 | MIT/Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| scopeguard | 1.2.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| semver | 1.0.28 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| serde | 1.0.229 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| serde_core | 1.0.229 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| serde_derive | 1.0.229 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| serde_json | 1.0.154 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| shlex | 2.0.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| simd-adler32 | 0.3.10 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| simd_cesu8 | 1.2.0 | Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| simdutf8 | 0.1.5 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| slab | 0.4.12 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| slotmap | 1.1.1 | Zlib | registry+https://github.com/rust-lang/crates.io-index |
| smallvec | 1.16.6 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| smithay-client-toolkit | 0.19.2 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| smithay-client-toolkit | 0.20.0 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| smithay-clipboard | 0.7.3 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| smol_str | 0.2.2 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| spirv | 0.3.0+sdk-1.3.268.0 | Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| stable_deref_trait | 1.2.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| static_assertions | 1.1.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| strum | 0.26.3 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| strum_macros | 0.26.4 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| syn | 2.0.119 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| syn | 3.0.10 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| synstructure | 0.14.0 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| termcolor | 1.4.1 | Unlicense OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| thiserror | 1.0.69 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| thiserror | 2.0.21 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| thiserror-impl | 1.0.69 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| thiserror-impl | 2.0.21 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| tiff | 0.11.3 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| tiny_http | 0.12.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| tinystr | 0.8.5 | Unicode-3.0 | registry+https://github.com/rust-lang/crates.io-index |
| tokio | 1.54.1 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| toml_datetime | 1.1.3+spec-1.1.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| toml_edit | 0.25.21+spec-1.1.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| toml_parser | 1.1.7+spec-1.1.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| tracing | 0.1.44 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| tracing-core | 0.1.36 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| ttf-parser | 0.25.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| type-map | 0.5.1 | MIT/Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| unicode-ident | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 | registry+https://github.com/rust-lang/crates.io-index |
| unicode-segmentation | 1.13.3 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| unicode-width | 0.1.14 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| unicode-xid | 0.2.6 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| url | 2.5.9 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| utf8_iter | 1.1.0 | Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| utf_types | 1.0.0 | Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| version_check | 0.9.5 | MIT/Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| walkdir | 2.5.1 | Unlicense/MIT | registry+https://github.com/rust-lang/crates.io-index |
| wasm-bindgen | 0.2.130 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| wasm-bindgen-futures | 0.4.80 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| wasm-bindgen-macro | 0.2.130 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| wasm-bindgen-macro-support | 0.2.130 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| wasm-bindgen-shared | 0.2.130 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| wayland-backend | 0.3.17 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| wayland-client | 0.31.15 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| wayland-csd-frame | 0.3.0 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| wayland-cursor | 0.31.14 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| wayland-protocols | 0.32.13 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| wayland-protocols-experimental | 20250721.0.1 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| wayland-protocols-misc | 0.3.12 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| wayland-protocols-plasma | 0.3.12 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| wayland-protocols-wlr | 0.3.12 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| wayland-scanner | 0.31.11 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| wayland-sys | 0.31.11 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| web-sys | 0.3.107 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| web-time | 1.1.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| webbrowser | 1.2.8 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| weezl | 0.1.12 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| wgpu | 24.0.5 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| wgpu-core | 24.0.5 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| wgpu-hal | 24.0.4 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| wgpu-types | 24.0.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| winapi | 0.3.9 | MIT/Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| winapi-i686-pc-windows-gnu | 0.4.0 | MIT/Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| winapi-util | 0.1.11 | Unlicense OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| winapi-x86_64-pc-windows-gnu | 0.4.0 | MIT/Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| windows | 0.58.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| windows-core | 0.58.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| windows-implement | 0.58.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| windows-interface | 0.58.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| windows-link | 0.2.1 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| windows-result | 0.2.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| windows-strings | 0.1.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| windows-sys | 0.52.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| windows-sys | 0.59.0 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| windows-sys | 0.61.2 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| windows-targets | 0.52.6 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| windows_aarch64_gnullvm | 0.52.6 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| windows_aarch64_msvc | 0.52.6 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| windows_i686_gnu | 0.52.6 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| windows_i686_gnullvm | 0.52.6 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| windows_i686_msvc | 0.52.6 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| windows_x86_64_gnu | 0.52.6 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| windows_x86_64_gnullvm | 0.52.6 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| windows_x86_64_msvc | 0.52.6 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| winit | 0.30.13 | Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| winnow | 1.0.5 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| writeable | 0.6.4 | Unicode-3.0 | registry+https://github.com/rust-lang/crates.io-index |
| x11-dl | 2.21.0 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| x11rb | 0.13.2 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| x11rb-protocol | 0.13.2 | MIT OR Apache-2.0 | registry+https://github.com/rust-lang/crates.io-index |
| xcursor | 0.3.11 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| xkbcommon-dl | 0.4.2 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| xkeysym | 0.2.1 | MIT OR Apache-2.0 OR Zlib | registry+https://github.com/rust-lang/crates.io-index |
| xml-rs | 0.8.29 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| yoke | 0.8.4 | Unicode-3.0 | registry+https://github.com/rust-lang/crates.io-index |
| yoke-derive | 0.8.4 | Unicode-3.0 | registry+https://github.com/rust-lang/crates.io-index |
| zerocopy | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| zerocopy-derive | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT | registry+https://github.com/rust-lang/crates.io-index |
| zerofrom | 0.1.8 | Unicode-3.0 | registry+https://github.com/rust-lang/crates.io-index |
| zerofrom-derive | 0.1.8 | Unicode-3.0 | registry+https://github.com/rust-lang/crates.io-index |
| zerotrie | 0.2.5 | Unicode-3.0 | registry+https://github.com/rust-lang/crates.io-index |
| zerovec | 0.11.9 | Unicode-3.0 | registry+https://github.com/rust-lang/crates.io-index |
| zerovec-derive | 0.11.7 | Unicode-3.0 | registry+https://github.com/rust-lang/crates.io-index |
| zlib-rs | 0.6.9 | Zlib | registry+https://github.com/rust-lang/crates.io-index |
| zmij | 1.0.23 | MIT | registry+https://github.com/rust-lang/crates.io-index |
| zune-core | 0.5.4 | MIT OR Apache-2.0 OR Zlib | registry+https://github.com/rust-lang/crates.io-index |
| zune-jpeg | 0.5.15 | MIT OR Apache-2.0 OR Zlib | registry+https://github.com/rust-lang/crates.io-index |

## Packages without an obvious root-level license/notice file

- `block 0.1.6` — metadata: `MIT`
- `block2 0.5.1` — metadata: `MIT`
- `clipboard-win 5.4.3` — metadata: `BSL-1.0`
- `codespan-reporting 0.11.1` — metadata: `Apache-2.0`
- `dispatch 0.2.0` — metadata: `MIT`
- `dispatch2 0.3.1` — metadata: `Zlib OR Apache-2.0 OR MIT`
- `ecolor 0.31.1` — metadata: `MIT OR Apache-2.0`
- `eframe 0.31.1` — metadata: `MIT OR Apache-2.0`
- `egui 0.31.1` — metadata: `MIT OR Apache-2.0`
- `egui-wgpu 0.31.1` — metadata: `MIT OR Apache-2.0`
- `egui-winit 0.31.1` — metadata: `MIT OR Apache-2.0`
- `egui_glow 0.31.1` — metadata: `MIT OR Apache-2.0`
- `emath 0.31.1` — metadata: `MIT OR Apache-2.0`
- `epaint 0.31.1` — metadata: `MIT OR Apache-2.0`
- `epaint_default_fonts 0.31.1` — metadata: `(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0`
- `gl_generator 0.14.0` — metadata: `Apache-2.0`
- `gpu-alloc 0.6.2` — metadata: `MIT OR Apache-2.0`
- `gpu-alloc-types 0.3.1` — metadata: `MIT OR Apache-2.0`
- `gpu-descriptor 0.3.2` — metadata: `MIT OR Apache-2.0`
- `gpu-descriptor-types 0.2.0` — metadata: `MIT OR Apache-2.0`
- `hexf-parse 0.2.1` — metadata: `CC0-1.0`
- `jni 0.22.4` — metadata: `MIT OR Apache-2.0`
- `jni-macros 0.22.4` — metadata: `MIT OR Apache-2.0`
- `jni-sys-macros 0.4.1` — metadata: `MIT OR Apache-2.0`
- `khronos_api 3.1.0` — metadata: `Apache-2.0`
- `malloc_buf 0.0.6` — metadata: `MIT`
- `naga 24.0.0` — metadata: `MIT OR Apache-2.0`
- `ndk 0.9.0` — metadata: `MIT OR Apache-2.0`
- `ndk-context 0.1.1` — metadata: `MIT OR Apache-2.0`
- `ndk-sys 0.5.0+25.2.9519653` — metadata: `MIT OR Apache-2.0`
- `ndk-sys 0.6.0+11769913` — metadata: `MIT OR Apache-2.0`
- `objc-sys 0.3.5` — metadata: `MIT`
- `objc2 0.5.3` — metadata: `MIT`
- `objc2 0.6.5` — metadata: `MIT`
- `objc2-app-kit 0.2.2` — metadata: `MIT`
- `objc2-app-kit 0.3.2` — metadata: `Zlib OR Apache-2.0 OR MIT`
- `objc2-cloud-kit 0.2.2` — metadata: `MIT`
- `objc2-contacts 0.2.2` — metadata: `MIT`
- `objc2-core-data 0.2.2` — metadata: `MIT`
- `objc2-core-foundation 0.3.2` — metadata: `Zlib OR Apache-2.0 OR MIT`
- `objc2-core-graphics 0.3.2` — metadata: `Zlib OR Apache-2.0 OR MIT`
- `objc2-core-image 0.2.2` — metadata: `MIT`
- `objc2-core-location 0.2.2` — metadata: `MIT`
- `objc2-encode 4.1.0` — metadata: `MIT`
- `objc2-foundation 0.2.2` — metadata: `MIT`
- `objc2-foundation 0.3.2` — metadata: `MIT`
- `objc2-io-surface 0.3.2` — metadata: `Zlib OR Apache-2.0 OR MIT`
- `objc2-link-presentation 0.2.2` — metadata: `MIT`
- `objc2-metal 0.2.2` — metadata: `MIT`
- `objc2-quartz-core 0.2.2` — metadata: `MIT`
- `objc2-symbols 0.2.2` — metadata: `MIT`
- `objc2-ui-kit 0.2.2` — metadata: `MIT`
- `objc2-uniform-type-identifiers 0.2.2` — metadata: `MIT`
- `objc2-user-notifications 0.2.2` — metadata: `MIT`
- `profiling 1.0.18` — metadata: `MIT OR Apache-2.0`
- `r-efi 6.0.0` — metadata: `MIT OR Apache-2.0 OR LGPL-2.1-or-later`
- `spirv 0.3.0+sdk-1.3.268.0` — metadata: `Apache-2.0`
- `winapi-i686-pc-windows-gnu 0.4.0` — metadata: `MIT/Apache-2.0`
- `winapi-x86_64-pc-windows-gnu 0.4.0` — metadata: `MIT/Apache-2.0`
