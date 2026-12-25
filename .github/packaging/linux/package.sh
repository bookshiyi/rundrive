#!/usr/bin/env bash
set -euo pipefail

# 用法：package.sh <target-triple> <binary> [out-dir]
#
# 把一个 Linux 二进制打成所有支持的发行格式：
#   rundrive-<target>.tar.gz              便携包，也是应用内更新使用的格式
#   rundrive_<version>_<arch>.deb         Debian/Ubuntu
#   rundrive-<version>-1.<arch>.rpm       Fedora/RHEL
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

target_info="$(python3 .github/packaging/metadata.py target-shell "$target")" || exit 1
eval "$target_info"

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
desktop_file="$(python3 .github/packaging/metadata.py desktop-file)" || exit 1

install -m 0644 README.md LICENSE .github/packaging/linux/INSTALL.txt "$stage/"
install -m 0644 ".github/packaging/linux/${desktop_file}" "$stage/"
install -m 0644 .github/packaging/linux/rundrive.png "$stage/"

# 只剥离发布副本：本地构建产物不受影响，归档体积能小很多。
if command -v strip >/dev/null 2>&1; then
    strip --strip-unneeded "$stage/rundrive"
else
    echo "::warning::strip not found; shipping an unstripped binary"
fi

mkdir -p "$out"
mapfile -t tar_files < <(python3 .github/packaging/metadata.py tarball-files)
epoch="${SOURCE_DATE_EPOCH:-0}"
find "$stage" -maxdepth 1 -type f -exec touch -h -d "@${epoch}" {} +
tar -C "$stage" \
    --owner=0 --group=0 --numeric-owner \
    --mtime="@${epoch}" --sort=name \
    -cf - "${tar_files[@]}" \
    | gzip -n -9 >"${out}/${name}.tar.gz"
echo "packaged ${out}/${name}.tar.gz"

if [ "$archives_only" = "1" ]; then
    echo "archives-only mode: skipping deb, rpm, Arch package, and AppImage"
    exit 0
fi

nfpm_config="$stage/nfpm.yaml"
python3 .github/packaging/linux/prepare_linux_package.py \
    "$version" "$nfpm_arch" "$stage/rundrive" "$stage" "$nfpm_config"

nfpm package --config "$nfpm_config" --packager deb \
    --target "${out}/rundrive_${version}_${deb_arch}.deb"
nfpm package --config "$nfpm_config" --packager rpm \
    --target "${out}/rundrive-${version}-1.${rpm_arch}.rpm"
nfpm package --config "$nfpm_config" --packager archlinux \
    --target "${out}/rundrive-${version}-1-${arch_arch}.pkg.tar.zst"
echo "packaged deb, rpm, and Arch Linux packages for ${target}"

APPIMAGE_EXTRACT_AND_RUN=1 ARCH="$appimage_arch" \
    appimagetool --no-appstream "$stage/AppDir" \
    "${out}/rundrive-${version}-${appimage_arch}.AppImage"
echo "packaged ${out}/rundrive-${version}-${appimage_arch}.AppImage"
