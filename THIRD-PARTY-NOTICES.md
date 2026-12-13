# Third-party notices and license boundaries

The project `LICENSE` applies to project-authored source code; it does not replace or relicense any dependency, Debian package, firmware, or other third-party component distributed in a built image.

## Rust dependencies

`Cargo.lock` pins the crate versions used by the project. The current Cargo metadata inventory records 326 registry packages, with a declared SPDX license expression or `license_file` field for each. This inventory includes optional-feature dependencies, including Cera, and does not mean every listed crate is linked into the default GUI binary. The license expressions include MIT, Apache-2.0, BSD, ISC, BSL-1.0, CC0-1.0, Unicode-3.0, OFL-1.1, Zlib and other terms. See [`docs/DEPENDENCY-LICENSE-INVENTORY.md`](docs/DEPENDENCY-LICENSE-INVENTORY.md) for package metadata and [`LICENSES/CARGO-CRATES.md`](LICENSES/CARGO-CRATES.md) for links to the bundled texts.

An automated scan found obvious license/notice-named files at the root of 267 of those 326 cached crate source directories; 59 had no such root-level file, although every package had license metadata. That scan is not a legal conclusion that a notice is missing or that an obligation is satisfied. Crate license expressions and their source-distribution notices remain authoritative; review the exact versions in `Cargo.lock` before redistributing binaries.

## Bundled Rust crate license texts

The repository now includes [`LICENSES/README.md`](LICENSES/README.md) and the files it indexes. The bundle contains 500 license/notice-named text files copied verbatim from 268 of the 326 lockfile-pinned registry crate source archives, including nested font notices. The other 58 archives yielded no matching text file under the bundler's filename rules; their declared license metadata is still listed in the index. This filename-based result may miss files stored under other names or notices embedded in source/assets.

The bundle also includes 14 canonical SPDX license texts and one SPDX exception text for identifiers declared in the crate metadata, sourced from the pinned [SPDX License List data v3.29.0](https://github.com/spdx/license-list-data/tree/v3.29.0/text). These canonical texts are supplemental references, not files claimed to have been shipped by each corresponding crate. Original Cargo license expressions are preserved in the index; `OR` choices remain choices, while `AND` expressions identify cumulative terms. To regenerate the bundle, run `cargo fetch --locked` followed by `scripts/bundle-cargo-licenses.py`.

The Rust bundle covers registry packages in `Cargo.lock`, including optional and platform-specific packages; it does not assert that every listed package is linked into the default binary. It is not a complete license bundle for a built OS image and does not include Debian package copyright files, Intel firmware terms, or every build-time/toolchain component. Image-specific Debian copyright and license information remains in the image under `/usr/share/doc/<package>/copyright`; the Synthexis runner stages its MIT license and build info as described below. The bundle is an aid to review, not a legal opinion or certification of compliance.

## Inference runtime

The image's only AI runner is Synthexis KeimKern Studio's
`seedcore-lab`, built at image-build time from pinned source
(v0.2.0, commit `ec5df829f57489e37bff8c4e65ce71f58a6420a9`) by
`scripts/stage-synthexis-runner.sh` with
`-C target-cpu=goldmont-plus` (the Celeron N4000 has no AVX) and
`--no-default-features`. Synthexis is MIT-licensed; its `LICENSE`
and a `BUILD-INFO.txt` recording the pin, flags, and checkpoint
sha256 are staged under
`/usr/share/doc/stanbeyond-ai-appliance/synthexis/`. The only model
data shipped is the KeimKern core checkpoint
(`keimkern-scaled.ckpt`, 626279 bytes). Seeded flagship weights,
their sources, and seeded-model licenses are held back and are not
in the image; users seedify their own models, and the source
model's license travels with their seed.

## Debian image components

Each installed Debian package retains its own copyright and license information under `/usr/share/doc/<package>/copyright` in the image. The Wayland kiosk variant adds Debian’s `cage` and `greetd` packages; they remain under their respective package licenses and notices.

Upstream/package references: [Cera v0.7.5 manifest](https://github.com/hyeons-lab/cera/blob/v0.7.5/Cargo.toml), [Debian Cage](https://packages.debian.org/trixie/amd64/cage), [Debian greetd](https://packages.debian.org/trixie/greetd), and [Debian Intel graphics firmware](https://packages.debian.org/trixie/firmware-intel-graphics). For the exact package license texts shipped in a particular image, use the corresponding package copyright files inside that image.

The standard and Wayland images include `firmware-intel-graphics` from Debian’s `non-free-firmware` archive. This Intel firmware is **not project-authored MIT code and should not be described as open-source software under the project license**. Its package copyright file and redistribution terms are included in the image. The N4000-focused image may use a different firmware selection; check its package manifest and included notices.

## Scope

No GGUF, Safetensors, seeded-expert, or other third-party model-weight files are bundled; the only model data is the KeimKern core checkpoint above. This notice is an inventory and disclosure, not a legal opinion or certification. The full image is a Debian-based collection of components with separate licenses; only the project-authored code is offered under this repository’s MIT license.
