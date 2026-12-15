"""Refresh the desktop licence notices after changing Cargo.lock or app features."""

import json
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DESKTOP = ROOT / "desktop"
OUTPUT = DESKTOP / "THIRD-PARTY-NOTICES.txt"
TARGETS = (
    "aarch64-apple-darwin", "x86_64-apple-darwin",
    "aarch64-pc-windows-msvc", "x86_64-pc-windows-msvc",
    "aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu",
)


def cargo(command, *args):
    return subprocess.check_output(
        ["cargo", command, "--locked", *args], cwd=DESKTOP, encoding="utf-8"
    )


def dependencies():
    packages = json.loads(cargo("metadata", "--format-version=1"))["packages"]
    # Include every desktop platform, even when generating the file on a Mac.
    wanted = set()
    for target in TARGETS:
        tree = cargo("tree", "--offline", "--target", target, "--edges=normal", "--prefix=none")
        for line in tree.splitlines():
            name, version, *_ = line.split()
            wanted.add((name, version.removeprefix("v")))
    for package in packages:
        key = package["name"], package["version"]
        if key in wanted:
            wanted.remove(key)
            yield package
    if wanted:
        raise ValueError(f"Missing metadata for {sorted(wanted)}")


def read(path):
    return "\n".join(line.rstrip() for line in path.read_text(encoding="utf-8").strip().splitlines())


def notices():
    groups = defaultdict(list)
    apache = read(ROOT / "LICENSE-APACHE")
    mit = read(ROOT / "LICENSE-MIT")
    for package in dependencies():
        name = package["name"]
        label = f"{name} {package['version']}"
        directory = Path(package["manifest_path"]).parent
        license = package["license"] or ""
        choices = license.split(" AND ")[0].strip("()").replace("/", " OR ")
        options = {item.strip() for item in choices.split(" OR ")}
        if name in ("emulsion", "nkscan"):
            groups[mit].append(label)
            groups[apache].append(label)
        elif name == "dpi":
            groups[apache].append(label)
            groups[read(directory / "LICENSE-LIBM-MIT")].append("libm in " + label)
        elif "Apache-2.0" in options:
            groups[apache].append(label)
            if license == "(MIT OR Apache-2.0) AND Unicode-3.0":
                groups[read(directory / "LICENSE-UNICODE")].append(label)
            elif " AND " in license and name != "epaint_default_fonts":
                raise ValueError(f"Check additional terms for {label}: {license}")
        elif license in ("MIT", "Unlicense OR MIT"):
            path = next((directory / file for file in
                         ("LICENSE-MIT", "LICENSE-MIT.md", "LICENSE", "LICENSE.txt", "LICENSE.md")
                         if (directory / file).is_file()), None)
            if path:
                groups[read(path)].append(label)
            elif name in {
                "block2", "dispatch", "objc-sys", "objc2", "objc2-app-kit",
                "objc2-encode", "objc2-foundation",
            }:
                # The archives omit the MIT text. Steven Sheldon authored dispatch
                # and the original objc crates. See madsmtm/objc2@4fc083f LICENSE.txt.
                groups["Copyright (c) Steven Sheldon\n\n" + mit].append(label)
            else:
                raise ValueError(f"Missing MIT notice for {label}")
        elif license in ("Zlib", "ISC", "Unicode-3.0"):
            groups[read(directory / "LICENSE")].append(label)
        else:
            raise ValueError(f"Review {label}: {license}")
        if name == "epaint_default_fonts":
            for font, file in [
                ("Hack", "Hack-Regular.txt"),
                ("Emoji Icon Font and egui icons", "emoji-icon-font-mit-license.txt"),
                ("Noto Emoji — Copyright 2013 Google Inc. All Rights Reserved.", "OFL.txt"),
                ("Ubuntu Light — Copyright 2011 Canonical Ltd.", "UFL.txt"),
            ]:
                groups[read(directory / "fonts" / file)].append(font)
        for path in sorted(directory.glob("NOTICE*")):
            if path.is_file():
                groups[read(path)].append(label)

    sections = [
        "Emulsion • Licences and acknowledgements\n\n"
        "Emulsion by Adrian Stepien is based on nkscan 0.21.1 by Kira Shila and contributors.\n"
        "https://github.com/activexray/nkscan/tree/v0.21.1\n\n"
        "Emulsion and nkscan are available under MIT or Apache 2.0. The notices below\n"
        "cover the desktop builds for macOS, Windows and Linux. Each section lists\n"
        "the components that share its terms."
    ]
    for text, names in sorted(groups.items(), key=lambda item: min(item[1]).lower()):
        sections.append("\n".join(sorted(names)) + "\n\n" + text)
    return ("\n\n" + "-" * 72 + "\n\n").join(sections) + "\n"


if __name__ == "__main__":
    contents = notices()
    if sys.argv[1:] == ["--check"]:
        if contents != OUTPUT.read_text(encoding="utf-8"):
            sys.exit("Refresh the notices with python3 scripts/notices.py")
    elif sys.argv[1:]:
        sys.exit("Usage: python3 scripts/notices.py [--check]")
    else:
        OUTPUT.write_bytes(contents.encode("utf-8"))
