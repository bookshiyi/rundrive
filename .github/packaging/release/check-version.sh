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

# Cargo.lock pins the workspace crate versions too; a --locked release build
# fails if the lockfile was not refreshed after bumping Cargo.toml.
if [ ! -r Cargo.lock ]; then
    echo "::error::Cargo.lock is missing or unreadable; run cargo update --workspace and commit Cargo.lock"
    exit 1
fi
if ! lock_errors="$(
    awk -v expected="$version" '
        function check() {
            if (name in wanted) {
                if (name in seen) {
                    dup[name] = 1
                }
                seen[name] = 1
                if (ver == expected) {
                    good[name] = 1
                } else {
                    bad[name] = ver
                }
            }
        }
        BEGIN {
            count = split("rundrive rundrive-domain rundrive-application rundrive-infrastructure rundrive-ui", names, " ")
            for (i = 1; i <= count; i++) {
                wanted[names[i]] = 1
            }
        }
        /^\[\[package\]\]/ { check(); name = ""; ver = ""; next }
        name == "" && /^name = "/ {
            name = $0; sub(/^name = "/, "", name); sub(/"$/, "", name)
        }
        name != "" && ver == "" && /^version = "/ {
            ver = $0; sub(/^version = "/, "", ver); sub(/"$/, "", ver)
        }
        END {
            check()
            failed = 0
            for (n in wanted) {
                if ((n in dup) || (n in bad) || !(n in good)) {
                    if (n in bad) {
                        printf "%s=%s ", n, (bad[n] == "" ? "missing-version" : bad[n])
                    } else if (n in dup) {
                        printf "%s=duplicate ", n
                    } else {
                        printf "%s=missing ", n
                    }
                    failed = 1
                }
            }
            exit failed
        }
    ' Cargo.lock
)"; then
    echo "::error::Cargo.lock workspace versions do not match Cargo.toml ($version); run cargo update --workspace and commit Cargo.lock: $lock_errors"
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
