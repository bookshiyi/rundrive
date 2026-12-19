#!/usr/bin/env python3
"""Generate the AUR PKGBUILD and .SRCINFO for the prebuilt binary package.

Usage: gen_pkgbuild.py <dist-dir> <version> <out-dir> [owner/repo]
"""

from __future__ import annotations

import hashlib
import re
import sys
from pathlib import Path

PKGNAME = "rundrive-bin"
REPO = "bookshiyi/rundrive"
TARGETS = {
    "x86_64": "x86_64-unknown-linux-gnu",
    "aarch64": "aarch64-unknown-linux-gnu",
}
DESCRIPTION = "RunDrive is a Linux client that works with Microsoft OneDrive."
URL = "https://github.com/bookshiyi/rundrive"
DEPENDS = (
    "glibc",
    "gcc-libs",
    "wayland",
    "libxkbcommon",
    "fontconfig",
    "freetype2",
    "vulkan-icd-loader",
    "xdg-desktop-portal",
)
OPTDEPENDS = (
    "xdg-desktop-portal-gtk: portal backend for GNOME",
    "xdg-desktop-portal-kde: portal backend for KDE",
)


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as file:
        for chunk in iter(lambda: file.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def archive_info(dist: Path, version: str, repo: str) -> dict[str, tuple[str, str]]:
    info: dict[str, tuple[str, str]] = {}
    for arch, target in TARGETS.items():
        name = f"rundrive-{target}.tar.gz"
        path = dist / name
        if not path.is_file():
            sys.exit(f"missing release archive: {path}")
        url = f"https://github.com/{repo}/releases/download/v{version}/{name}"
        info[arch] = (f"{name}::{url}", sha256(path))
    return info


def render_pkgbuild(version: str, info: dict[str, tuple[str, str]]) -> str:
    sources = "\n".join(
        f"source_{arch}=('{info[arch][0]}')" for arch in TARGETS
    )
    sums = "\n".join(
        f"sha256sums_{arch}=('{info[arch][1]}')" for arch in TARGETS
    )
    depends = " ".join(f"'{dep}'" for dep in DEPENDS)
    optdepends = "\n         ".join(f"'{dep}'" for dep in OPTDEPENDS)
    return f"""# Maintainer: bookshiyi
pkgname={PKGNAME}
pkgver={version}
pkgrel=1
pkgdesc="{DESCRIPTION}"
arch=({' '.join(repr(arch) for arch in TARGETS)})
url="{URL}"
license=('MIT')
depends=({depends})
optdepends=({optdepends})
provides=('rundrive')
conflicts=('rundrive')
options=('!lto')
{sources}
{sums}

package() {{
  install -Dm755 "$srcdir/rundrive" "$pkgdir/usr/bin/rundrive"
  install -Dm644 "$srcdir/rundrive.desktop" "$pkgdir/usr/share/applications/rundrive.desktop"
  install -Dm644 "$srcdir/rundrive.png" "$pkgdir/usr/share/icons/hicolor/256x256/apps/rundrive.png"
  install -Dm644 "$srcdir/LICENSE" "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
  install -Dm644 "$srcdir/README.md" "$pkgdir/usr/share/doc/$pkgname/README.md"
  install -Dm644 "$srcdir/INSTALL.txt" "$pkgdir/usr/share/doc/$pkgname/INSTALL.txt"
}}
"""


def render_srcinfo(version: str, info: dict[str, tuple[str, str]]) -> str:
    lines = [
        f"pkgbase = {PKGNAME}",
        f"\tpkgdesc = {DESCRIPTION}",
        f"\tpkgver = {version}",
        "\tpkgrel = 1",
        f"\turl = {URL}",
    ]
    lines.extend(f"\tarch = {arch}" for arch in TARGETS)
    lines.append("\tlicense = MIT")
    lines.extend(f"\tdepends = {dep}" for dep in DEPENDS)
    lines.extend(f"\toptdepends = {dep}" for dep in OPTDEPENDS)
    lines.append("\tprovides = rundrive")
    lines.append("\tconflicts = rundrive")
    lines.append("\toptions = !lto")
    for arch, (source, digest) in info.items():
        lines.append(f"\tsource_{arch} = {source}")
        lines.append(f"\tsha256sums_{arch} = {digest}")
    lines.extend(["", f"pkgname = {PKGNAME}", ""])
    return "\n".join(lines)


def main() -> None:
    if len(sys.argv) not in (4, 5):
        sys.exit("usage: gen_pkgbuild.py <dist-dir> <version> <out-dir> [owner/repo]")

    dist = Path(sys.argv[1])
    version = sys.argv[2]
    out = Path(sys.argv[3])
    repo = sys.argv[4] if len(sys.argv) == 5 else REPO

    if not re.fullmatch(r"[0-9A-Za-z._+]+", version):
        sys.exit(f"invalid package version: {version!r}")

    info = archive_info(dist, version, repo)
    out.mkdir(parents=True, exist_ok=True)
    (out / "PKGBUILD").write_text(render_pkgbuild(version, info))
    (out / ".SRCINFO").write_text(render_srcinfo(version, info))
    print(f"wrote PKGBUILD and .SRCINFO for {PKGNAME} {version} in {out}")


if __name__ == "__main__":
    main()
