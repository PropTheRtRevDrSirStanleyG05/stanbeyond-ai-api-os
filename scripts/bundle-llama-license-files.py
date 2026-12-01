#!/usr/bin/env python3
"""Copy license/notice-named files from the exact llama.cpp image source pin."""
from __future__ import annotations

import fnmatch
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

REPOSITORY = "https://github.com/ggml-org/llama.cpp.git"
TAG = "v1.1.0"
COMMIT = "171527522610996f5f0acf12334e185156ca8f44"
OUTPUT = Path("LICENSES/llama.cpp/third-party")
PATTERNS = ("LICENSE", "LICENSE.*", "COPYING", "COPYING.*", "NOTICE", "NOTICE.*")


def matching_files(root: Path) -> list[Path]:
    matches: list[Path] = []
    for path in root.rglob("*"):
        if not path.is_file() or path.is_symlink() or ".git" in path.parts:
            continue
        if any(fnmatch.fnmatchcase(path.name.casefold(), pattern.casefold()) for pattern in PATTERNS):
            matches.append(path)
    return sorted(matches, key=lambda path: path.relative_to(root).as_posix().casefold())


def main() -> int:
    if len(sys.argv) > 2:
        print("Usage: scripts/bundle-llama-license-files.py [existing-llama.cpp-source-directory]", file=sys.stderr)
        return 2

    temporary = None
    if len(sys.argv) == 2:
        source = Path(sys.argv[1]).resolve()
    else:
        temporary = tempfile.TemporaryDirectory(prefix="llama-license-source-")
        source = Path(temporary.name) / "llama.cpp"
        subprocess.run(
            ["git", "clone", "--depth", "1", "--branch", TAG, REPOSITORY, str(source)],
            check=True,
        )

    actual = subprocess.run(
        ["git", "-C", str(source), "rev-parse", "HEAD"],
        check=True,
        capture_output=True,
        text=True,
    ).stdout.strip()
    if actual != COMMIT:
        raise RuntimeError(f"llama.cpp pin mismatch: expected {COMMIT}, got {actual}")

    files = matching_files(source)
    if not files:
        raise RuntimeError(f"No license/notice-named files found in {source}")
    if OUTPUT.exists():
        shutil.rmtree(OUTPUT)
    OUTPUT.mkdir(parents=True, exist_ok=True)
    for file in files:
        destination = OUTPUT / file.relative_to(source)
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(file, destination)

    note = [
        "# llama.cpp source-tree license and notice files",
        "",
        f"Copied from [ggml-org/llama.cpp {TAG}](https://github.com/ggml-org/llama.cpp/tree/{TAG}) at commit `{COMMIT}`, the exact commit pinned by `scripts/build-cpu-runtime.sh`.",
        "",
        f"This directory contains {len(files)} files matching the image build's `LICENSE*`, `COPYING*`, and `NOTICE*` filename filter. The image build stages the same source-tree matches under `/usr/share/doc/stanbeyond-ai-appliance/llama.cpp/third-party/`.",
        "",
        "The match includes `cmake/license.cmake`, which is a CMake helper rather than a license text; it is present here because the image build's current filename filter stages it. The remaining matched files are upstream or vendored license text files. The set also includes files for source-tree components that may not be enabled in every build configuration; inclusion alone does not claim that each component is linked into the shipped binary.",
        "",
        "Regenerate with `scripts/bundle-llama-license-files.py` (it clones the pinned tag and checks the commit), or pass an existing llama.cpp checkout as its argument.",
        "",
        "| Source path | Bundled path |",
        "|---|---|",
    ]
    note.extend(f"| `{file.relative_to(source).as_posix()}` | [`{file.relative_to(source).as_posix()}`]({file.relative_to(source).as_posix()}) |" for file in files)
    (OUTPUT.parent / "README.md").write_text("\n".join(note) + "\n", encoding="utf-8")
    print(f"Copied {len(files)} llama.cpp files from {actual} to {OUTPUT}.")
    if temporary is not None:
        temporary.cleanup()
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (OSError, RuntimeError, subprocess.CalledProcessError) as exc:
        print(exc, file=sys.stderr)
        raise SystemExit(1)
