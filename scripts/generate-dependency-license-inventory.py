#!/usr/bin/env python3
"""Generate a license-metadata inventory for all external Cargo packages."""
from __future__ import annotations

import json
import re
import subprocess
import sys
from datetime import date
from pathlib import Path


def md(value: str) -> str:
    return value.replace("|", r"\|").replace("\n", " ")


def main() -> int:
    output = Path(sys.argv[1]) if len(sys.argv) > 1 else Path("docs/DEPENDENCY-LICENSE-INVENTORY.md")
    result = subprocess.run(
        ["cargo", "metadata", "--format-version=1", "--locked"],
        check=True,
        capture_output=True,
        text=True,
    )
    metadata = json.loads(result.stdout)
    external = [p for p in metadata["packages"] if p.get("source")]
    registry = [p for p in external if (p.get("source") or "").startswith("registry+")]
    git = [p for p in external if (p.get("source") or "").startswith("git+")]
    no_license_metadata: list[dict] = []
    no_root_notice: list[dict] = []
    rows: list[str] = []
    notice_pattern = re.compile(r"^(license|licence|copying|notice|copyright|unlicense)([-_.].*)?$", re.I)

    for package in sorted(external, key=lambda p: (p["name"].casefold(), p["version"], p.get("source", ""))):
        license_expr = package.get("license")
        license_file = package.get("license_file")
        if license_expr:
            declared = license_expr
        elif license_file:
            declared = f"license-file: {license_file}"
        else:
            declared = "NOT DECLARED"
            no_license_metadata.append(package)

        manifest = Path(package["manifest_path"])
        root = manifest.parent
        root_notice_files = sorted(
            p.name for p in root.iterdir()
            if p.is_file() and notice_pattern.match(p.name)
        ) if root.is_dir() else []
        if not root_notice_files:
            no_root_notice.append(package)
        rows.append(
            "| {name} | {version} | {license} | {source} |".format(
                name=md(package["name"]),
                version=md(package["version"]),
                license=md(declared),
                source=md(package.get("source", "")),
            )
        )

    lines = [
        "# Cargo dependency license metadata inventory",
        "",
        f"Generated {date.today().isoformat()} from the locked Cargo package metadata by `scripts/generate-dependency-license-inventory.py`. The script invokes `cargo metadata --format-version=1 --locked`; it does not rewrite `Cargo.lock`.",
        "",
        f"The inventory contains {len(external)} external packages: {len(registry)} registry packages and {len(git)} Git-sourced packages. Optional-feature dependencies may appear even when they are not linked into the default binary.",
        f"Packages without a declared `license` or `license_file` field: {len(no_license_metadata)}. Packages without an obvious license/notice-named file at the root of the cached source directory: {len(no_root_notice)}.",
        "",
        "The root-filename scan is only a triage aid: a package may store notices elsewhere, declare a license expression without shipping its text, or rely on metadata. It is not a legal review or a statement that an obligation is satisfied. Check each exact upstream crate/source distribution and the relevant license terms before redistributing a binary.",
        "",
        "| Package | Version | Cargo license metadata | Source |",
        "|---|---:|---|---|",
        *rows,
        "",
    ]
    if no_license_metadata:
        lines.extend(["## Packages missing license metadata", ""])
        lines.extend(f"- `{p['name']} {p['version']}` ({p.get('source', 'no source')})" for p in no_license_metadata)
        lines.append("")
    if no_root_notice:
        lines.extend(["## Packages without an obvious root-level license/notice file", ""])
        lines.extend(f"- `{p['name']} {p['version']}` — metadata: `{p.get('license') or p.get('license_file') or 'not declared'}`" for p in no_root_notice)
        lines.append("")

    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text("\n".join(lines), encoding="utf-8")
    print(f"Wrote {output}: {len(external)} packages; {len(no_license_metadata)} without license metadata; {len(no_root_notice)} without an obvious root-level notice file.")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except subprocess.CalledProcessError as exc:
        sys.stderr.write(exc.stderr or str(exc))
        raise
