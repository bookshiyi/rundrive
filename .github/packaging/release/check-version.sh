#!/usr/bin/env bash
set -euo pipefail

# 读取 workspace 版本；带 --print 时只打印版本，否则校验 tag 与版本一致。
#
# 用法：
#   check-version.sh --print        # CI 里获取版本号
#   GITHUB_REF_NAME=v0.1.0 check-version.sh

root="$(cd "$(dirname "$0")/../../.." && pwd)"
cd "$root"

version="$(
    awk '
        /^\[workspace\.package\]/ { in_section = 1; next }
        /^\[/ { in_section = 0 }
        in_section && /^version[[:space:]]*=/ {
            sub(/^version[[:space:]]*=[[:space:]]*"/, "")
            sub(/".*$/, "")
            print
            exit
        }
    ' Cargo.toml
)"

if [ -z "$version" ]; then
    echo "::error::could not read [workspace.package] version from Cargo.toml"
    exit 1
fi

if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "::error::Cargo.toml version ($version) must be a plain X.Y.Z release version"
    exit 1
fi

if [ "${1:-}" = "--print" ]; then
    echo "$version"
    exit 0
fi

tag="${GITHUB_REF_NAME:?GITHUB_REF_NAME is required}"
if [ "${tag#v}" != "$version" ]; then
    echo "::error::Cargo.toml version ($version) does not match tag ($tag)"
    exit 1
fi

echo "version $version matches tag $tag"
