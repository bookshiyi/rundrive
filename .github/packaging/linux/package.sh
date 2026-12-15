#!/usr/bin/env bash
set -euo pipefail

# 用法：package.sh <target-triple> <binary> [out-dir]
#
# 把一个 Linux 二进制打成可解压即用的 tar.gz：
#   rundrive-<target>.tar.gz
#     rundrive            二进制
#     rundrive.desktop    XDG 桌面入口
#     INSTALL.txt         安装/配置说明
#     README.md LICENSE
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

name="rundrive-${target}"
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT

install -m 0755 "$binary" "$stage/rundrive"
install -m 0644 README.md LICENSE .github/packaging/linux/INSTALL.txt "$stage/"
install -m 0644 .github/packaging/linux/rundrive.desktop "$stage/"

# 只剥离发布副本：本地构建产物不受影响，归档体积能小很多。
if command -v strip >/dev/null 2>&1; then
    strip --strip-unneeded "$stage/rundrive"
else
    echo "::warning::strip not found; shipping an unstripped binary"
fi

mkdir -p "$out"
# 只打包这五个文件，避免把 staging 目录本身（带 mktemp 的 0700 权限）
# 写进归档。固定 mtime、排序和 gzip 头里的时间戳，使同样的二进制得到
# 字节一致的归档（SOURCE_DATE_EPOCH 可由发布流程覆盖）。
epoch="${SOURCE_DATE_EPOCH:-0}"
find "$stage" -exec touch -h -d "@${epoch}" {} +
tar -C "$stage" \
    --owner=0 --group=0 --numeric-owner \
    --mtime="@${epoch}" --sort=name \
    -cf - rundrive rundrive.desktop INSTALL.txt README.md LICENSE \
    | gzip -n -9 >"${out}/${name}.tar.gz"

echo "packaged ${out}/${name}.tar.gz"
