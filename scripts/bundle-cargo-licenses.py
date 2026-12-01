#!/usr/bin/env python3
"""Bundle license and notice texts for locked external Cargo packages.

The source crate files are copied verbatim from Cargo's verified registry cache.
Canonical SPDX texts are fetched from a pinned SPDX License List release for
identifiers declared by the crate manifests; they are kept separate so they
are not misrepresented as files shipped by a particular crate.
"""
from __future__ import annotations

import json
import re
import shutil
import subprocess
import sys
import urllib.error
import urllib.request
from pathlib import Path

SPDX_VERSION = "v3.29.0"
SPDX_RAW = f"https://raw.githubusercontent.com/spdx/license-list-data/{SPDX_VERSION}/text"
OUTPUT = Path("LICENSES")
ROOT_NOTICE = re.compile(r"^(?:license|licence|copying|notice|copyright|unlicense)(?:[-_.].*)?$", re.I)
NESTED_NOTICE = re.compile(r"(?:license|licence|copying|notice|copyright|unlicense|ofl)", re.I)
TEXT_SUFFIXES = {"", ".txt", ".md", ".rst", ".text", ".html", ".xml"}
EXPRESSION_TOKEN = re.compile(r"[A-Za-z0-9][A-Za-z0-9.-]*")
OPERATORS = {"AND", "OR", "WITH"}


def get_metadata() -> dict:
    result = subprocess.run(
        ["cargo", "metadata", "--format-version=1", "--locked"],
        check=True,
        capture_output=True,
        text=True,
    )
    return json.loads(result.stdout)


def package_license_files(root: Path) -> list[Path]:
    files: set[Path] = set()
    for child in root.iterdir():
        if child.is_file() and not child.is_symlink() and ROOT_NOTICE.match(child.name):
            files.add(child)

    # Preserve nested text notices as well (for example bundled-font licenses),
    # without copying source code or binary files merely named "copying".
    for child in root.rglob("*"):
        if not child.is_file() or child.is_symlink():
            continue
        relative = child.relative_to(root)
        suffix = child.suffix.lower()
        if suffix not in TEXT_SUFFIXES or not NESTED_NOTICE.search(child.name):
            continue
        try:
            if child.stat().st_size > 2_000_000:
                continue
        except OSError:
            continue
        files.add(child)
    return sorted(files, key=lambda p: p.relative_to(root).as_posix().casefold())


def fetch_spdx_text(identifier: str, is_exception: bool) -> bytes:
    url = f"{SPDX_RAW}/{identifier}.txt"
    request = urllib.request.Request(url, headers={"User-Agent": "STANBEYOND-Cargo-License-Bundler/1.0"})
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            return response.read()
    except (urllib.error.URLError, TimeoutError) as exc:
        kind = "exception" if is_exception else "license"
        raise RuntimeError(f"Could not fetch SPDX {kind} {identifier} from {url}: {exc}") from exc


def markdown(value: str) -> str:
    return value.replace("|", r"\|").replace("\n", " ")


def main() -> int:
    metadata = get_metadata()
    external = [p for p in metadata["packages"] if p.get("source")]
    registry = [p for p in external if (p.get("source") or "").startswith("registry+")]
    git = [p for p in external if (p.get("source") or "").startswith("git+")]
    if git:
        raise RuntimeError("This bundler handles registry crates only; Git-sourced packages need a manual license review: " + ", ".join(f"{p['name']} {p['version']}" for p in git))

    for managed_path in (
        OUTPUT / "rust-crates",
        OUTPUT / "spdx" / "licenses",
        OUTPUT / "spdx" / "exceptions",
    ):
        if managed_path.exists():
            shutil.rmtree(managed_path)
    crate_output = OUTPUT / "rust-crates"
    spdx_license_output = OUTPUT / "spdx" / "licenses"
    spdx_exception_output = OUTPUT / "spdx" / "exceptions"
    crate_output.mkdir(parents=True, exist_ok=True)

    license_ids: set[str] = set()
    exception_ids: set[str] = set()
    for package in registry:
        expression = package.get("license") or ""
        tokens = [token for token in EXPRESSION_TOKEN.findall(expression) if token not in OPERATORS]
        license_ids.update(tokens)
        exception_ids.update(re.findall(r"\bWITH\s+([A-Za-z0-9][A-Za-z0-9.-]*)", expression))
    license_ids.difference_update(exception_ids)

    for identifier in sorted(license_ids):
        destination = spdx_license_output / f"{identifier}.txt"
        destination.parent.mkdir(parents=True, exist_ok=True)
        destination.write_bytes(fetch_spdx_text(identifier, False))
    for identifier in sorted(exception_ids):
        destination = spdx_exception_output / f"{identifier}.txt"
        destination.parent.mkdir(parents=True, exist_ok=True)
        destination.write_bytes(fetch_spdx_text(identifier, True))

    rows: list[str] = []
    packages_with_files = 0
    copied_files = 0
    for package in sorted(registry, key=lambda p: (p["name"].casefold(), p["version"])):
        source_root = Path(package["manifest_path"]).parent
        if not source_root.is_dir():
            raise RuntimeError(f"Cargo source is missing for {package['name']} {package['version']}; run cargo fetch --locked first")
        dirname = f"{package['name']}-{package['version']}"
        destination_root = crate_output / dirname
        listed: list[str] = []
        for source_file in package_license_files(source_root):
            relative = source_file.relative_to(source_root)
            destination = destination_root / relative
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source_file, destination)
            listed.append((Path("rust-crates") / dirname / relative).as_posix())
            copied_files += 1
        if listed:
            packages_with_files += 1
            files_cell = "<br>".join(f"[`{Path(path).name}`]({path})" for path in listed)
        else:
            files_cell = "No license/notice-named text file found in the fetched crate source; metadata only"
        rows.append(
            "| `{name}` | `{version}` | `{license}` | {files} | [crates.io]({url}) |".format(
                name=markdown(package["name"]),
                version=markdown(package["version"]),
                license=markdown(package.get("license") or ("license-file: " + package.get("license_file", ""))),
                files=files_cell,
                url=f"https://crates.io/crates/{package['name']}/{package['version']}",
            )
        )

    index = [
        "# Locked Cargo crate license and notice files",
        "",
        "This index is generated by `scripts/bundle-cargo-licenses.py` from `cargo metadata --locked`. It covers all registry packages in the current lockfile, including optional-feature and platform-specific packages; inclusion does not imply every package is linked into the default target binary.",
        "",
        f"External Cargo packages: {len(external)} total; {len(registry)} registry packages. Crate source files copied verbatim: {copied_files} files from {packages_with_files} package archives. SPDX license texts bundled: {len(license_ids)}; SPDX exception texts bundled: {len(exception_ids)}.",
        "",
        "Files under `rust-crates/` are copied from the exact crate source directories selected by the lockfile after `cargo fetch --locked`. A row saying metadata only means no relevant license/notice-named text file was found by the script; it does not prove that no notice exists elsewhere in the distribution. The separate `spdx/` files are canonical texts from the pinned SPDX License List release and are not represented as crate-provided files or a substitute for crate-specific notices.",
        "",
        "| Package | Version | Cargo license metadata | Crate-provided license/notice files copied | Upstream package |",
        "|---|---:|---|---|---|",
        *rows,
        "",
        f"SPDX text source: [SPDX License List data {SPDX_VERSION}](https://github.com/spdx/license-list-data/tree/{SPDX_VERSION}/text). License texts are stored in `spdx/licenses/`; exception texts (such as `LLVM-exception`) are stored in `spdx/exceptions/`.",
        "",
    ]
    (OUTPUT / "CARGO-CRATES.md").write_text("\n".join(index), encoding="utf-8")
    print(f"Wrote {OUTPUT}: {len(registry)} registry packages, {packages_with_files} with source texts, {copied_files} copied files, {len(license_ids)} SPDX licenses, {len(exception_ids)} exceptions.")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (subprocess.CalledProcessError, RuntimeError, OSError, urllib.error.URLError) as exc:
        print(exc, file=sys.stderr)
        raise SystemExit(1)
