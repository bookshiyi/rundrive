#!/usr/bin/env bash
# 创建或更新固定的 `nightly` 预发布 Release。
#
# 用法：publish-nightly.sh <tag> <dist-dir> <owner/repo> <version> <sha>
#
# `nightly` 是一个滚动 tag：资产每天被覆盖，下载地址保持稳定。
set -euo pipefail

usage="usage: publish-nightly.sh <tag> <dist-dir> <owner/repo> <version> <sha>"
tag="${1:?$usage}"
dist="${2:?$usage}"
repo="${3:?$usage}"
version="${4:?$usage}"
sha="${5:?$usage}"

export GH_REPO="$repo"

die() { echo "::error::$*" >&2; exit 1; }

# shellcheck source=marker.sh
. "$(dirname "$0")/marker.sh"

if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+-nightly\.([0-9]{8})\.[0-9]+$ ]]; then
    die "invalid nightly version: $version (expected X.Y.Z-nightly.YYYYMMDD.RUN)"
fi
date="${BASH_REMATCH[1]}"

shopt -s nullglob
files=("$dist"/*)
if [ "${#files[@]}" -eq 0 ]; then
    die "no nightly assets in $dist"
fi
[ -f "$dist/latest.json" ] || die "missing update manifest in $dist"

# 资产先传，latest.json 最后传，避免清单短暂指向未上传完的归档。
assets=()
for file in "${files[@]}"; do
    [ "$(basename "$file")" = "latest.json" ] || assets+=("$file")
done

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
notes="$work/notes.md"
placeholder="$work/placeholder.md"
previous_version=""

cat > "$notes" <<EOF
main 分支的每日构建（${date}）。

- 版本：\`${version}\`
- 提交：\`${sha}\`

该 Release 每天滚动更新，资产会被下一次构建覆盖。Nightly 可能不稳定，适合想提前体验新功能的用户。
EOF

# 先放占位说明，构建标记等线上回验成功后才由 mark-nightly.sh 写入。
printf 'Nightly build in progress for %s.\n' "$sha" > "$placeholder"

token="${GH_TOKEN:?GH_TOKEN is required}"
if ! code="$(curl -sS --max-time 30 --retry 3 --retry-all-errors -o /dev/null \
    -w '%{http_code}' \
    -H "Authorization: Bearer $token" \
    -H 'Accept: application/vnd.github+json' \
    "https://api.github.com/repos/$repo/releases/tags/$tag")"; then
    die "network error while querying release $tag"
fi

case "$code" in
    200)
        gh release view "$tag" --json body,assets > "$work/release.json" \
            || die "cannot read release $tag"

        last="$(jq -r '.body // ""' "$work/release.json" | nightly_marker_read)"
        if [ -n "$last" ] && [ "$last" != "$sha" ]; then
            status="$(gh api "repos/$repo/compare/$sha...$last" --jq .status)" \
                || die "cannot compare $sha with the current nightly commit $last"
            if [ "$status" = "ahead" ]; then
                die "refusing to replace nightly built from $last with older commit $sha"
            fi
        fi

        if jq -e '.assets | any(.name == "latest.json")' "$work/release.json" >/dev/null; then
            current_dir="$work/current"
            mkdir -p "$current_dir"
            gh release download "$tag" -p latest.json -D "$current_dir" >/dev/null \
                || die "cannot download the current nightly manifest"
            current_version="$(python3 -c \
                'import json, sys; print(json.load(open(sys.argv[1]))["releases"][0]["version"])' \
                "$current_dir/latest.json")" \
                || die "cannot read the current nightly manifest version"
            previous_version="$current_version"
            if [ "$current_version" != "$version" ]; then
                newest="$(printf '%s\n%s\n' "$current_version" "$version" | sort -V | tail -n1)"
                if [ "$newest" != "$version" ]; then
                    die "refusing to downgrade nightly from $current_version to $version"
                fi
            fi
        else
            echo "release $tag has no latest.json; allowing repair publish" >&2
        fi

        # 先保留旧 body/marker 和旧资产；新版本化资产与 latest.json 都上传
        # 成功后才替换说明，避免失败窗口破坏上一次成功发布。
        echo "release $tag already exists; adding new nightly assets" >&2
        ;;
    404)
        draft="$(gh release list --limit 1000 --json tagName,isDraft \
            --jq "[.[] | select(.tagName == \"$tag\")] | first | .isDraft // empty")" \
            || die "cannot list releases while looking for a draft of $tag"
        if [ "$draft" = "true" ]; then
            echo "release $tag exists as a draft; resuming it" >&2
            gh release edit "$tag" --target "$sha" >/dev/null
        else
            echo "creating release $tag at $sha" >&2
            gh release create "$tag" \
                --draft \
                --prerelease \
                --title "Nightly ${date}" \
                --notes-file "$placeholder" \
                --target "$sha"
        fi
        ;;
    *)
        die "cannot query release $tag (HTTP $code)"
        ;;
esac

if [ "${#assets[@]}" -gt 0 ]; then
    gh release upload "$tag" "${assets[@]}" --clobber
fi
# latest.json 最后覆盖：此时新 tar.gz 已经全部到位。
gh release upload "$tag" "$dist/latest.json" --clobber

gh release edit "$tag" \
    --title "Nightly ${date}" \
    --notes-file "$notes" \
    --draft=false \
    --prerelease \
    --latest=false

# 清理旧版本化资产，但保留当前版本和上一版本（宽限期），避免刚拿到旧
# manifest 的客户端下载中断。
keep_file="$work/keep.txt"
for file in "$dist"/*; do
    basename "$file"
done | LC_ALL=C sort > "$keep_file"
gh release view "$tag" --json assets --jq '.assets[].name' > "$work/remote-assets.txt" \
    || true
while IFS= read -r old_asset; do
    [ -n "$old_asset" ] || continue
    if grep -Fxq "$old_asset" "$keep_file"; then
        continue
    fi
    if [ -n "$previous_version" ] && [[ "$old_asset" == "rundrive-${previous_version}-"* ]]; then
        continue
    fi
    echo "removing old nightly asset: $old_asset" >&2
    if ! gh release delete-asset "$tag" "$old_asset" --yes >/dev/null 2>&1; then
        echo "::warning::could not remove old nightly asset: $old_asset" >&2
    fi
done < "$work/remote-assets.txt"

gh release view "$tag" --json url --jq .url >&2 || true
