# Third-party license and notice texts

This directory collects third-party license and notice texts for source components pinned by this repository. It supplements—not replaces—the project license and is not a complete license bundle for every possible built image.

## Rust crates

[`CARGO-CRATES.md`](CARGO-CRATES.md) indexes all 326 registry packages in `Cargo.lock`, including optional-feature and platform-specific crates. It links to 500 license/notice-named text files copied verbatim from the fetched crate archives (268 packages). The script found no matching license/notice text file in the other 58 archives; those packages remain listed with their declared Cargo license metadata.

The `spdx/` directory contains 14 canonical license texts plus one exception text from the pinned [SPDX License List data v3.29.0](https://github.com/spdx/license-list-data/tree/v3.29.0/text), for identifiers declared by the crate metadata. These official SPDX texts are supplemental references, not a claim that each crate shipped that exact file. Refer to each crate's original license expression in the index; do not treat `OR` alternatives as cumulative terms.

## llama.cpp runtime

[`llama.cpp/README.md`](llama.cpp/README.md) indexes the 14 license/notice filename matches from the exact llama.cpp commit pinned by `scripts/build-cpu-runtime.sh`. The image build stages the same matches under its `/usr/share/doc/stanbeyond-ai-appliance/llama.cpp/third-party/` directory. The indexed set includes one CMake helper, `cmake/license.cmake`, because the build's current file-name filter copies it; the component index labels this accurately. Some other files can pertain to source-tree components that are disabled in a particular build.

## Regeneration

For the Cargo bundle, run:

```sh
cargo fetch --locked
scripts/bundle-cargo-licenses.py
```

For the pinned llama.cpp source bundle, run:

```sh
scripts/bundle-llama-license-files.py
```

The llama.cpp script checks the commit against the pin in `scripts/build-cpu-runtime.sh` before copying files.

## Limits

These source bundles do not contain the package-specific license/copyright files for Debian packages in a built image, all firmware redistribution terms, every build tool or system library, or model licenses for weights a user may download. Debian package copyright files remain in each built image under `/usr/share/doc/<package>/copyright`; image contents can vary with build configuration and package repository state. Filename scans can miss unusually named or embedded notices. Review the exact components and applicable terms before redistribution; this index is not a legal opinion or compliance certification. Project-authored source code remains under the repository's root [`LICENSE`](../LICENSE); third-party terms are not changed by it.
