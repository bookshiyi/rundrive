#!/usr/bin/env bash
set -euo pipefail

# 用法：package.sh <target-triple> <binary> [out-dir]
#
# 把一个 Linux 二进制打成所有支持的发行格式：
#   rundrive-<target>.tar.gz              便携包，也是应用内更新使用的格式
#   rundrive_<version>_<arch>.deb         Debian/Ubuntu
#   rundrive-<version>-1.<arch>.rpm       Fedora/RHEL/openSUSE
#   rundrive-<version>-1-<arch>.pkg.tar.zst  Arch Linux
#   rundrive-<version>-<arch>.AppImage    AppImage
#
# 归档名使用 target triple，和 artifact 名一致，发布时不再重命名。

target="${1:?target triple required, e.g. x86_64-unknown-linux-gnu}"
binary="${2:?path to the built rundrive binary is required}"
out="${3:-dist}"

root="$(cd "$(dirname "$0")/../../.." && pwd)"
cd "$root"

if [ ! -f "$binary" ]; then
    echo "::error::binary not found: $binary"
    exit 1
fi

case "$target" in
    x86_64-unknown-linux-gnu)
        nfpm_arch=amd64
        deb_arch=amd64
        rpm_arch=x86_64
        arch_arch=x86_64
        appimage_arch=x86_64
        ;;
    aarch64-unknown-linux-gnu)
        nfpm_arch=arm64
        deb_arch=arm64
        rpm_arch=aarch64
        arch_arch=aarch64
        appimage_arch=aarch64
        ;;
    *)
        echo "::error::unsupported Linux target: $target"
        exit 1
        ;;
esac

archives_only="${RUNDRIVE_ARCHIVES_ONLY:-0}"

if [ "$archives_only" != "1" ]; then
    for tool in nfpm appimagetool; do
        if ! command -v "$tool" >/dev/null 2>&1; then
            echo "::error::$tool not found; run .github/packaging/linux/install-tools.sh and add it to PATH"
            exit 1
        fi
    done
fi

version="${RUNDRIVE_BUILD_VERSION:-}"
version="${version#"${version%%[![:space:]]*}"}"
version="${version%"${version##*[![:space:]]}"}"
if [ -z "$version" ]; then
    version="$(bash .github/packaging/release/check-version.sh --print)"
fi
if [[ ! "$version" =~ ^[0-9A-Za-z._+~-]+$ ]]; then
    echo "::error::invalid package version: $version"
    exit 1
fi
if [ "$archives_only" != "1" ] && [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "::error::deb/rpm/Arch/AppImage packages require a stable X.Y.Z version (got $version); use archives-only for nightly"
    exit 1
fi
name="rundrive-${target}"
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT

install -m 0755 "$binary" "$stage/rundrive"
install -m 0644 README.md LICENSE .github/packaging/linux/INSTALL.txt "$stage/"
install -m 0644 .github/packaging/linux/rundrive.desktop "$stage/"
install -m 0644 .github/packaging/linux/rundrive.png "$stage/"

# 只剥离发布副本：本地构建产物不受影响，归档体积能小很多。
if command -v strip >/dev/null 2>&1; then
    strip --strip-unneeded "$stage/rundrive"
else
    echo "::warning::strip not found; shipping an unstripped binary"
fi

mkdir -p "$out"
# 只打包这些文件，避免把 staging 目录本身（带 mktemp 的 0700 权限）
# 写进归档。固定 mtime、排序和 gzip 头里的时间戳，使同样的二进制得到
# 字节一致的归档（SOURCE_DATE_EPOCH 可由发布流程覆盖）。
epoch="${SOURCE_DATE_EPOCH:-0}"
find "$stage" -exec touch -h -d "@${epoch}" {} +
tar -C "$stage" \
    --owner=0 --group=0 --numeric-owner \
    --mtime="@${epoch}" --sort=name \
    -cf - rundrive rundrive.desktop rundrive.png INSTALL.txt README.md LICENSE \
    | gzip -n -9 >"${out}/${name}.tar.gz"
echo "packaged ${out}/${name}.tar.gz"

if [ "$archives_only" = "1" ]; then
    echo "archives-only mode: skipping deb, rpm, Arch package, and AppImage"
    exit 0
fi

# 发行版包统一用 nfpm 生成，文件布局一致，只按打包器覆盖依赖名。
pkgroot="$stage/pkgroot"
install -d "$pkgroot/usr/bin" \
    "$pkgroot/usr/share/applications" \
    "$pkgroot/usr/share/icons/hicolor/256x256/apps" \
    "$pkgroot/usr/share/doc/rundrive"
install -m 0755 "$stage/rundrive" "$pkgroot/usr/bin/rundrive"
install -m 0644 .github/packaging/linux/rundrive.desktop "$pkgroot/usr/share/applications/rundrive.desktop"
install -m 0644 .github/packaging/linux/rundrive.png "$pkgroot/usr/share/icons/hicolor/256x256/apps/rundrive.png"
install -m 0644 README.md LICENSE .github/packaging/linux/INSTALL.txt "$pkgroot/usr/share/doc/rundrive/"

nfpm_config="$stage/nfpm.yaml"
cat >"$nfpm_config" <<EOF
name: rundrive
arch: ${nfpm_arch}
platform: linux
version: ${version}
release: 1
section: net
priority: optional
maintainer: bookshiyi
vendor: bookshiyi
homepage: https://github.com/bookshiyi/rundrive
license: MIT
description: RunDrive is a Linux client that works with Microsoft OneDrive.
contents:
  - src: ${pkgroot}/usr/bin/rundrive
    dst: /usr/bin/rundrive
    file_info:
      mode: 0755
  - src: ${pkgroot}/usr/share/applications/rundrive.desktop
    dst: /usr/share/applications/rundrive.desktop
    file_info:
      mode: 0644
  - src: ${pkgroot}/usr/share/icons/hicolor/256x256/apps/rundrive.png
    dst: /usr/share/icons/hicolor/256x256/apps/rundrive.png
    file_info:
      mode: 0644
  - src: ${pkgroot}/usr/share/doc/rundrive/README.md
    dst: /usr/share/doc/rundrive/README.md
    file_info:
      mode: 0644
  - src: ${pkgroot}/usr/share/doc/rundrive/LICENSE
    dst: /usr/share/doc/rundrive/LICENSE
    file_info:
      mode: 0644
  - src: ${pkgroot}/usr/share/doc/rundrive/INSTALL.txt
    dst: /usr/share/doc/rundrive/INSTALL.txt
    file_info:
      mode: 0644
overrides:
  deb:
    depends:
      - libc6
      - libgcc-s1
      - libwayland-client0
      - libxkbcommon0
      - libfontconfig1
      - libfreetype6
      - libvulkan1
      - xdg-desktop-portal
  rpm:
    depends:
      - glibc
      - libgcc
      - libwayland-client
      - libxkbcommon
      - fontconfig
      - freetype
      - vulkan-loader
      - xdg-desktop-portal
  archlinux:
    depends:
      - glibc
      - gcc-libs
      - wayland
      - libxkbcommon
      - fontconfig
      - freetype2
      - vulkan-icd-loader
      - xdg-desktop-portal
EOF

nfpm package --config "$nfpm_config" --packager deb \
    --target "${out}/rundrive_${version}_${deb_arch}.deb"
nfpm package --config "$nfpm_config" --packager rpm \
    --target "${out}/rundrive-${version}-1.${rpm_arch}.rpm"
nfpm package --config "$nfpm_config" --packager archlinux \
    --target "${out}/rundrive-${version}-1-${arch_arch}.pkg.tar.zst"
echo "packaged deb, rpm, and Arch Linux packages for ${target}"

# AppImage：AppDir 里放二进制、桌面入口、图标和 AppRun。
appdir="$stage/AppDir"
install -d "$appdir/usr/bin" \
    "$appdir/usr/share/applications" \
    "$appdir/usr/share/icons/hicolor/256x256/apps"
install -m 0755 "$stage/rundrive" "$appdir/usr/bin/rundrive"
install -m 0644 .github/packaging/linux/rundrive.desktop "$appdir/rundrive.desktop"
install -m 0644 .github/packaging/linux/rundrive.desktop "$appdir/usr/share/applications/rundrive.desktop"
install -m 0644 .github/packaging/linux/rundrive.png "$appdir/rundrive.png"
install -m 0644 .github/packaging/linux/rundrive.png "$appdir/usr/share/icons/hicolor/256x256/apps/rundrive.png"
install -m 0644 LICENSE "$appdir/LICENSE"
cat >"$appdir/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
export APPDIR="${APPDIR:-$HERE}"
export PATH="$HERE/usr/bin:$PATH"
exec "$HERE/usr/bin/rundrive" "$@"
EOF
chmod 0755 "$appdir/AppRun"

APPIMAGE_EXTRACT_AND_RUN=1 ARCH="$appimage_arch" \
    appimagetool --no-appstream "$appdir" \
    "${out}/rundrive-${version}-${appimage_arch}.AppImage"
echo "packaged ${out}/rundrive-${version}-${appimage_arch}.AppImage"
