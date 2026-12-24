#!/usr/bin/env python3
"""Generate the AUR PKGBUILD and .SRCINFO for the prebuilt binary package.

Usage: gen_pkgbuild.py <dist-dir> <version> <out-dir> [owner/repo]
"""

from __future__ import annotations

import hashlib
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import metadata  # noqa: E402

STABLE_VERSION = re.compile(r"^[0-9A-Za-z._+]+$")
NIGHTLY_VERSION = re.compile(
    r"^(?P<base>[0-9]+\.[0-9]+\.[0-9]+)-nightly\.(?P<date>[0-9]{8})\.(?P<run>[0-9]+)$"
)
REPO = metadata.REPO
TARGETS = {target["arch_arch"]: target["triple"] for target in metadata.TARGETS}
DESCRIPTION = metadata.DESCRIPTION
URL = metadata.HOMEPAGE
DEPENDS = metadata.PACKAGE_DEPENDS["archlinux"]
OPTDEPENDS = metadata.AUR_OPTDEPENDS


def package_identity(version: str) -> tuple[str, str, str, bool]:
    """Return (pkgname, arch_pkgver, release_tag, nightly)."""
    nightly = NIGHTLY_VERSION.fullmatch(version)
    if nightly:
        pkgver = (
            f"{nightly.group('base')}.nightly."
            f"{nightly.group('date')}.{nightly.group('run')}"
        )
        return metadata.AUR_NIGHTLY_PKGNAME, pkgver, "nightly", True
    if STABLE_VERSION.fullmatch(version):
        return metadata.AUR_PKGNAME, version, f"v{version}", False
    sys.exit(f"invalid package version: {version!r}")


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as file:
        for chunk in iter(lambda: file.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def archive_name(version: str, target: str, nightly: bool) -> str:
    if nightly:
        return f"rundrive-{version}-{target}.tar.gz"
    return f"rundrive-{target}.tar.gz"


def archive_info(
    dist: Path, version: str, repo: str, tag: str, nightly: bool
) -> dict[str, tuple[str, str]]:
    info: dict[str, tuple[str, str]] = {}
    for arch, target in TARGETS.items():
        name = archive_name(version, target, nightly)
        path = dist / name
        if not path.is_file():
            sys.exit(f"missing release archive: {path}")
        url = f"https://github.com/{repo}/releases/download/{tag}/{name}"
        info[arch] = (f"{name}::{url}", sha256(path))
    return info


def render_pkgbuild(
    pkgname: str, version: str, info: dict[str, tuple[str, str]]
) -> str:
    sources = "\n".join(
        f"source_{arch}=('{info[arch][0]}')" for arch in TARGETS
    )
    sums = "\n".join(
        f"sha256sums_{arch}=('{info[arch][1]}')" for arch in TARGETS
    )
    depends = " ".join(f"'{dep}'" for dep in DEPENDS)
    optdepends = "\n         ".join(f"'{dep}'" for dep in OPTDEPENDS)
    return f"""# Maintainer: bookshiyi
pkgname={pkgname}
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
  install -Dm644 "$srcdir/THIRD_PARTY_NOTICES.md" "$pkgdir/usr/share/licenses/$pkgname/THIRD_PARTY_NOTICES.md"
  install -Dm644 "$srcdir/README.md" "$pkgdir/usr/share/doc/$pkgname/README.md"
  install -Dm644 "$srcdir/INSTALL.txt" "$pkgdir/usr/share/doc/$pkgname/INSTALL.txt"
}}
"""


def render_srcinfo(
    pkgname: str, version: str, info: dict[str, tuple[str, str]]
) -> str:
    lines = [
        f"pkgbase = {pkgname}",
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
    lines.extend(["", f"pkgname = {pkgname}", ""])
    return "\n".join(lines)


def main() -> None:
    if len(sys.argv) not in (4, 5):
        sys.exit("usage: gen_pkgbuild.py <dist-dir> <version> <out-dir> [owner/repo]")

    dist = Path(sys.argv[1])
    version = sys.argv[2]
    out = Path(sys.argv[3])
    repo = sys.argv[4] if len(sys.argv) == 5 else REPO

    pkgname, pkgver, tag, nightly = package_identity(version)
    info = archive_info(dist, version, repo, tag, nightly)
    out.mkdir(parents=True, exist_ok=True)
    (out / "PKGBUILD").write_text(render_pkgbuild(pkgname, pkgver, info))
    (out / ".SRCINFO").write_text(render_srcinfo(pkgname, pkgver, info))
    print(f"wrote PKGBUILD and .SRCINFO for {pkgname} {pkgver} in {out}")


if __name__ == "__main__":
    main()
