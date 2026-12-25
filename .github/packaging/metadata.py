#!/usr/bin/env python3
"""Single source of truth for Linux packaging metadata shared by scripts."""

from __future__ import annotations

import sys

DESCRIPTION = "RunDrive is a Linux client that works with Microsoft OneDrive."
HOMEPAGE = "https://github.com/bookshiyi/rundrive"
REPO = "bookshiyi/rundrive"
MAINTAINER = "bookshiyi"
LICENSE_ID = "MIT"
AUR_PKGNAME = "rundrive-bin"
AUR_NIGHTLY_PKGNAME = "rundrive-nightly-bin"
APP_ID = "io.github.bookshiyi.rundrive"
DESKTOP_FILE = f"{APP_ID}.desktop"

TARGETS = (
    {
        "triple": "x86_64-unknown-linux-gnu",
        "nfpm_arch": "amd64",
        "deb_arch": "amd64",
        "rpm_arch": "x86_64",
        "arch_arch": "x86_64",
        "appimage_arch": "x86_64",
    },
    {
        "triple": "aarch64-unknown-linux-gnu",
        "nfpm_arch": "arm64",
        "deb_arch": "arm64",
        "rpm_arch": "aarch64",
        "arch_arch": "aarch64",
        "appimage_arch": "aarch64",
    },
)
UPDATE_TARGETS = tuple(target["triple"] for target in TARGETS)

PACKAGE_DEPENDS = {
    "deb": (
        "libc6",
        "libgcc-s1",
        "libwayland-client0",
        "libx11-6",
        "libx11-xcb1",
        "libxcb1",
        "libxcursor1",
        "libxi6",
        "libxkbcommon0",
        "libxkbcommon-x11-0",
        "libfontconfig1",
        "libfreetype6",
        "xdg-desktop-portal",
    ),
    "rpm": (
        "glibc",
        "libgcc",
        "libwayland-client",
        "libX11",
        "libX11-xcb",
        "libxcb",
        "libXcursor",
        "libXi",
        "libxkbcommon",
        "libxkbcommon-x11",
        "fontconfig",
        "freetype",
        "xdg-desktop-portal",
    ),
    "archlinux": (
        "glibc",
        "gcc-libs",
        "wayland",
        "libx11",
        "libxcb",
        "libxcursor",
        "libxi",
        "libxkbcommon",
        "libxkbcommon-x11",
        "fontconfig",
        "freetype2",
        "xdg-desktop-portal",
    ),
}

AUR_OPTDEPENDS = (
    "xdg-desktop-portal-gtk: portal backend for GNOME",
    "xdg-desktop-portal-kde: portal backend for KDE",
)

TARBALL_FILES = (
    "rundrive",
    DESKTOP_FILE,
    "rundrive.png",
    "INSTALL.txt",
    "README.md",
    "LICENSE",
)

# (source key, path inside package root, octal mode)
PACKAGE_LAYOUT = (
    ("binary", "usr/bin/rundrive", 0o755),
    ("desktop", f"usr/share/applications/{DESKTOP_FILE}", 0o644),
    ("icon", "usr/share/icons/hicolor/256x256/apps/rundrive.png", 0o644),
    ("readme", "usr/share/doc/rundrive/README.md", 0o644),
    ("license", "usr/share/doc/rundrive/LICENSE", 0o644),
    ("install", "usr/share/doc/rundrive/INSTALL.txt", 0o644),
)


def target_for(triple: str) -> dict[str, str]:
    for target in TARGETS:
        if target["triple"] == triple:
            return target
    raise SystemExit(f"unsupported Linux target: {triple}")


USAGE = (
    "usage: metadata.py target-shell <target>\n"
    "       metadata.py tarball-files [ignored-arg]\n"
    "       metadata.py desktop-file\n"
    "       metadata.py update-targets"
)


def main() -> None:
    args = sys.argv[1:]
    if not args:
        sys.exit(USAGE)

    command = args[0]
    if command == "target-shell":
        if len(args) != 2:
            sys.exit("usage: metadata.py target-shell <target>")
        target = target_for(args[1])
        for key in (
            "triple",
            "nfpm_arch",
            "deb_arch",
            "rpm_arch",
            "arch_arch",
            "appimage_arch",
        ):
            print(f"{key}={target[key]}")
    elif command == "tarball-files":
        # Historical callers pass an ignored target-triple argument; accept
        # zero or one extra arg.
        if len(args) > 2:
            sys.exit("usage: metadata.py tarball-files [ignored-arg]")
        for name in TARBALL_FILES:
            print(name)
    elif command == "desktop-file":
        if len(args) != 1:
            sys.exit("usage: metadata.py desktop-file")
        print(DESKTOP_FILE)
    elif command == "update-targets":
        if len(args) != 1:
            sys.exit("usage: metadata.py update-targets")
        for target in UPDATE_TARGETS:
            print(target)
    else:
        sys.exit(f"unknown command: {command}")


if __name__ == "__main__":
    main()
