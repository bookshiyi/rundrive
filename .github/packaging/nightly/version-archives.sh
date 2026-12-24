#!/usr/bin/env bash
# 把 Nightly 构建出的未带版本 tar.gz 改成带版本号的文件名。
#
# 用法：version-archives.sh <dist-dir> <version>
#
# 发布时资产文件名包含完整版本号，避免新清单切换前旧清单指向被覆盖的资产。
set -euo pipefail

dist="${1:?usage: version-archives.sh <dist-dir> <version>}"
version="${2:?usage: version-archives.sh <dist-dir> <version>}"

if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+-nightly\.[0-9]{8}\.[0-9]+$ ]]; then
    echo "::error::invalid nightly version: $version (expected X.Y.Z-nightly.YYYYMMDD.RUN)" >&2
    exit 1
fi

root="$(cd "$(dirname "$0")/../../.." && pwd)"
mapfile -t targets < <(python3 -c '
import sys
sys.path.insert(0, sys.argv[1])
import metadata
print("\n".join(metadata.UPDATE_TARGETS))
' "$root/.github/packaging")

for target in "${targets[@]}"; do
    versioned="$dist/rundrive-${version}-${target}.tar.gz"
    if [ -f "$versioned" ]; then
        continue
    fi
    plain="$dist/rundrive-${target}.tar.gz"
    if [ ! -f "$plain" ]; then
        echo "::error::missing nightly archive for ${target} in ${dist}" >&2
        exit 1
    fi
    mv "$plain" "$versioned"
done
