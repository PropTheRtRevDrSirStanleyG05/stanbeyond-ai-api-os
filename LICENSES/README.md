# Third-party license and notice texts

This directory collects third-party license and notice texts for source components pinned by this repository. It supplements—not replaces—the project license and is not a complete license bundle for every possible built image.

## Rust crates

[`CARGO-CRATES.md`](CARGO-CRATES.md) indexes all 326 registry packages in `Cargo.lock`, including optional-feature and platform-specific crates. It links to 500 license/notice-named text files copied verbatim from the fetched crate archives (268 packages). The script found no matching license/notice text file in the other 58 archives; those packages remain listed with their declared Cargo license metadata.

The `spdx/` directory contains 14 canonical license texts plus one exception text from the pinned [SPDX License List data v3.29.0](https://github.com/spdx/license-list-data/tree/v3.29.0/text), for identifiers declared by the crate metadata. These official SPDX texts are supplemental references, not a claim that each crate shipped that exact file. Refer to each crate's original license expression in the index; do not treat `OR` alternatives as cumulative terms.

## Synthexis runner

The bundled AI runner is Synthexis KeimKern Studio's `seedcore-lab`
(MIT), built from pinned v0.2.0 source by
`scripts/stage-synthexis-runner.sh`. Its MIT `LICENSE` and
`BUILD-INFO.txt` (pin, build flags, checkpoint sha256) are staged
into the image under
`/usr/share/doc/stanbeyond-ai-appliance/synthexis/`; they are not
duplicated in this directory. Seeded flagship weights, sources, and
seeded-model licenses are held back and never ship.

## Limits

These source bundles do not contain the package-specific license/copyright files for Debian packages in a built image, all firmware redistribution terms, every build tool or system library, or model licenses for weights a user may download. Debian package copyright files remain in each built image under `/usr/share/doc/<package>/copyright`; image contents can vary with build configuration and package repository state. Filename scans can miss unusually named or embedded notices. Review the exact components and applicable terms before redistribution; this index is not a legal opinion or compliance certification. Project-authored source code remains under the repository's root [`LICENSE`](../LICENSE); third-party terms are not changed by it.
