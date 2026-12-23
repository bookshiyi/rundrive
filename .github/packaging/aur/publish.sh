#!/usr/bin/env bash
set -euo pipefail

# 把已经生成好的 PKGBUILD/.SRCINFO 提交并推送到 AUR。
#
# 用法：publish.sh <staging-dir> <pkgname> <version>
# 需要：AUR_SSH_PRIVATE_KEY 已经由 workflow 配置到 SSH；AUR_USERNAME/AUR_EMAIL
#       用于 git 提交身份。

staging="${1:?staging dir with PKGBUILD and .SRCINFO required}"
pkgname="${2:-rundrive-bin}"
version="${3:?version required}"

remote="ssh://aur@aur.archlinux.org/${pkgname}.git"
workdir="$(mktemp -d)"
trap 'rm -rf "$workdir"' EXIT
repo="$workdir/repo"

clone_log="$workdir/clone.err"
if git clone --quiet "$remote" "$repo" 2>"$clone_log"; then
    :
else
    # 只有仓库尚不存在时走初始化分支；网络/认证错误必须原样暴露。
    if ! grep -qiE "not found|cannot find repository|does not exist|does not appear to be a git repository" "$clone_log"; then
        cat "$clone_log" >&2
        echo "::error::could not clone AUR repository $remote" >&2
        exit 1
    fi
    echo "AUR repository $remote does not exist yet; initializing" >&2
    rm -rf "$repo"
    mkdir -p "$repo"
    git -C "$repo" init --quiet
    git -C "$repo" remote add origin "$remote"
    git -C "$repo" checkout --quiet -b master
fi

cp "$staging/PKGBUILD" "$staging/.SRCINFO" "$repo/"
git -C "$repo" config user.name "${AUR_USERNAME:?AUR_USERNAME is required}"
git -C "$repo" config user.email "${AUR_EMAIL:?AUR_EMAIL is required}"
git -C "$repo" add PKGBUILD .SRCINFO

if git -C "$repo" diff --cached --quiet; then
    echo "${pkgname} is already up to date at ${version}"
    exit 0
fi

git -C "$repo" commit --quiet -m "Update to ${version}"
git -C "$repo" push --quiet origin HEAD:master
echo "published ${pkgname} ${version} to AUR"
