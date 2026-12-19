#!/usr/bin/env bash
# 在 Nightly 的线上清单回验成功后，把本次提交写进 Release body。
#
# 用法：mark-nightly.sh <tag> <owner/repo> <sha>
set -euo pipefail

tag="${1:?usage: mark-nightly.sh <tag> <owner/repo> <sha>}"
repo="${2:?usage: mark-nightly.sh <tag> <owner/repo> <sha>}"
sha="${3:?usage: mark-nightly.sh <tag> <owner/repo> <sha>}"

export GH_REPO="$repo"
die() { echo "::error::$*" >&2; exit 1; }

# shellcheck source=marker.sh
. "$(dirname "$0")/marker.sh"

[[ "$sha" =~ ^[0-9a-f]{40}$ ]] || die "invalid commit sha: $sha"

body="$(gh release view "$tag" --json body --jq .body)" \
    || die "cannot read release $tag"

notes="$(mktemp)"
trap 'rm -f "$notes"' EXIT
printf '%s\n' "$body" | nightly_marker_append "$sha" > "$notes"

attempt=0
until gh release edit "$tag" --notes-file "$notes" >/dev/null; do
    attempt=$((attempt + 1))
    if [ "$attempt" -ge 3 ]; then
        die "cannot mark release $tag after 3 attempts"
    fi
    echo "mark release $tag failed (attempt ${attempt}/3), retrying…" >&2
    sleep 5
done
echo "marked release $tag as built from $sha" >&2
