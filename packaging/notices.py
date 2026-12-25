"""Writes THIRD-PARTY-NOTICES.txt: every library in the programs with its licence text.

Usage: python packaging/notices.py <output file>
Needs only cargo and the sources that cargo has downloaded for the build.
"""

import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGET = "x86_64-pc-windows-msvc"
PROGRAMS = ["temp-monitor", "temp-monitor-stress"]
OWN = {"temp-monitor", "temp-monitor-stress", "temp-sensors"}

# Libraries that forgot to include their licence text. The value names a library of the same
# author under the same licence.
TEXT_FROM = {"clipboard-win": "error-code"}

HEAD = """Temp Monitor contains the software listed here. Thank you to everyone who wrote it.

Slint is used under the Slint Royalty-free Desktop, Mobile, and Web Applications License 2.0.
Where a library offers several licences, each of them applies at your choice.

PawnIO modules
  Files:   AMDFamily17.bin, IntelMSR.bin, LpcIO.bin, Nvidia.bin, RyzenSMU.bin (inside the program)
  Version: 0.2.12, unmodified
  License: LGPL-2.1-or-later, text at the end of this file
  Source:  https://github.com/namazso/PawnIO.Modules/tree/0.2.12

AMD Display Library
  The program uses structures and numbers from the headers of ADL SDK 18.0.
  License: MIT, Copyright (c) 2016 - 2022 Advanced Micro Devices, Inc.
  Source:  https://github.com/GPUOpen-LibrariesAndSDKs/display-library

Rust standard library
  License: MIT OR Apache-2.0
  Source:  https://github.com/rust-lang/rust
"""


def cargo(*arguments):
    return subprocess.run(
        ["cargo", *arguments], cwd=ROOT, check=True, capture_output=True, encoding="utf-8"
    ).stdout


def used_packages():
    """Names and versions that really end up in the programs."""
    used = set()
    for program in PROGRAMS:
        tree = cargo("tree", "-p", program, "-e", "normal", "--target", TARGET,
                     "--prefix", "none", "--format", "{p}")
        for line in tree.splitlines():
            name, version = line.split()[:2]
            if name not in OWN:
                used.add((name, version.removeprefix("v")))
    return used


def licence_files(folder):
    names = re.compile(r"^(licen[cs]e|copying|notice|unlicense)", re.IGNORECASE)
    files = [file for file in folder.iterdir() if names.match(file.name)]
    texts = [file for file in files if file.is_file()]
    for file in files:
        if file.is_dir():
            texts += [inner for inner in file.iterdir() if inner.is_file()]
    return sorted(texts)


def main():
    used = used_packages()
    metadata = json.loads(cargo("metadata", "--format-version", "1", "--filter-platform", TARGET))
    packages = sorted(
        (p for p in metadata["packages"] if (p["name"], p["version"]) in used),
        key=lambda p: (p["name"], p["version"]),
    )
    folders = {p["name"]: Path(p["manifest_path"]).parent for p in metadata["packages"]}

    texts = {}
    listing = []
    without = []
    for package in packages:
        name = package["name"]
        files = licence_files(folders[name] if name in folders else Path())
        if not files and TEXT_FROM.get(name) in folders:
            files = licence_files(folders[TEXT_FROM[name]])
        numbers = []
        for file in files:
            text = file.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip()
            key = " ".join(text.split())
            numbers.append(texts.setdefault(key, (len(texts) + 1, text))[0])
        if not numbers:
            without.append(f"{name} {package['version']}: {package['license']}")
        listing.append(
            f"{name} {package['version']}\n"
            f"  License: {package['license']}\n"
            f"  Source:  {package['repository'] or package['homepage'] or 'https://crates.io/crates/' + name}\n"
            f"  Texts:   {', '.join(map(str, sorted(set(numbers)))) or 'standard text of the licence'}\n"
        )

    line = "=" * 80
    parts = [HEAD, line, "Rust libraries", line, "", *listing]
    for number, text in texts.values():
        parts += [line, f"Text {number}", line, "", text, ""]
    copying = (ROOT / "crates/sensors/modules/COPYING").read_text(encoding="utf-8")
    parts += [line, "PawnIO modules: LGPL-2.1", line, "", copying.strip(), ""]
    result = "\n".join(parts).replace("\n", "\r\n")
    Path(sys.argv[1]).write_bytes(b"\xef\xbb\xbf" + result.encode("utf-8"))
    print(f"{len(packages)} libraries, {len(texts)} texts")
    for entry in without:
        print(f"no text: {entry}")


main()
