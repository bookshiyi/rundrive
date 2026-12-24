#!/usr/bin/env python3
"""Prepare nfpm metadata/config and the AppDir from shared package metadata.

Usage: prepare_linux_package.py <version> <nfpm-arch> <binary> <stage-dir> <config-out>
"""

from __future__ import annotations

import json
import shutil
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import metadata  # noqa: E402


def copy_layout(source_map: dict[str, Path], root: Path) -> list[tuple[str, Path, int]]:
    entries: list[tuple[str, Path, int]] = []
    for kind, relative, mode in metadata.PACKAGE_LAYOUT:
        src = source_map[kind]
        dst = root / relative
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(src, dst)
        dst.chmod(mode)
        entries.append((kind, dst, mode))
    return entries


def prepare_nfpm(
    version: str,
    arch: str,
    binary: Path,
    stage: Path,
    config_out: Path,
) -> None:
    source_map = {
        "binary": binary,
        "desktop": ROOT / ".github/packaging/linux/rundrive.desktop",
        "icon": ROOT / ".github/packaging/linux/rundrive.png",
        "readme": ROOT / "README.md",
        "license": ROOT / "LICENSE",
        "notices": ROOT / "THIRD_PARTY_NOTICES.md",
        "install": ROOT / ".github/packaging/linux/INSTALL.txt",
    }
    root = stage / "pkgroot"
    entries = copy_layout(source_map, root)
    lines = [
        "name: rundrive",
        f"arch: {arch}",
        "platform: linux",
        f"version: {json.dumps(version)}",
        "release: 1",
        "section: net",
        "priority: optional",
        f"maintainer: {json.dumps(metadata.MAINTAINER)}",
        f"vendor: {json.dumps(metadata.MAINTAINER)}",
        f"homepage: {json.dumps(metadata.HOMEPAGE)}",
        f"license: {json.dumps(metadata.LICENSE_ID)}",
        f"description: {json.dumps(metadata.DESCRIPTION)}",
        "contents:",
    ]
    for _kind, dst, mode in entries:
        lines.extend(
            [
                f"  - src: {json.dumps(str(dst))}",
                f"    dst: /{dst.relative_to(root).as_posix()}",
                "    file_info:",
                f"      mode: 0{mode:o}",
            ]
        )
    lines.append("overrides:")
    for packager, deps in metadata.PACKAGE_DEPENDS.items():
        lines.append(f"  {packager}:")
        lines.append("    depends:")
        lines.extend(f"      - {dep}" for dep in deps)
    config_out.write_text("\n".join(lines) + "\n")


def prepare_appdir(binary: Path, stage: Path) -> None:
    appdir = stage / "AppDir"
    source_map = {
        "binary": binary,
        "desktop": ROOT / ".github/packaging/linux/rundrive.desktop",
        "icon": ROOT / ".github/packaging/linux/rundrive.png",
        "readme": ROOT / "README.md",
        "license": ROOT / "LICENSE",
        "notices": ROOT / "THIRD_PARTY_NOTICES.md",
        "install": ROOT / ".github/packaging/linux/INSTALL.txt",
    }
    copy_layout(source_map, appdir)
    shutil.copyfile(
        ROOT / ".github/packaging/linux/rundrive.desktop",
        appdir / "rundrive.desktop",
    )
    shutil.copyfile(
        ROOT / ".github/packaging/linux/rundrive.png",
        appdir / "rundrive.png",
    )
    apprun = appdir / "AppRun"
    apprun.write_text(
        "#!/bin/sh\n"
        'HERE="$(dirname "$(readlink -f "$0")")"\n'
        'export APPDIR="${APPDIR:-$HERE}"\n'
        'export PATH="$HERE/usr/bin:$PATH"\n'
        'exec "$HERE/usr/bin/rundrive" "$@"\n'
    )
    apprun.chmod(0o755)


def main() -> None:
    if len(sys.argv) != 6:
        sys.exit(
            "usage: prepare_linux_package.py <version> <nfpm-arch> <binary> <stage-dir> <config-out>"
        )
    version, arch = sys.argv[1], sys.argv[2]
    binary = Path(sys.argv[3]).resolve()
    stage = Path(sys.argv[4]).resolve()
    config_out = Path(sys.argv[5]).resolve()
    stage.mkdir(parents=True, exist_ok=True)
    prepare_nfpm(version, arch, binary, stage, config_out)
    prepare_appdir(binary, stage)


if __name__ == "__main__":
    main()
