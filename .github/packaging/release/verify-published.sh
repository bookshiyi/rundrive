#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/../../.." && pwd)"
cd "$root"

tag="${GITHUB_REF_NAME:?GITHUB_REF_NAME is required}"
version="${tag#v}"
url="https://github.com/bookshiyi/rundrive/releases/latest/download/latest.json"

# GitHub needs a moment to serve the just-published release assets.
bash .github/packaging/release/verify-url.sh "$url" "$version" "$tag"
