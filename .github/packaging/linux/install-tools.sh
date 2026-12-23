#!/usr/bin/env bash
set -euo pipefail

# 下载打包所需的固定版本工具（nfpm 与 appimagetool），并校验 SHA-256。
#
# 用法：install-tools.sh [安装目录]
# 默认安装到 ~/.local/bin；CI 传入 $RUNNER_TEMP/tools 并加入 PATH。

dest="${1:-$HOME/.local/bin}"
mkdir -p "$dest"

case "$(uname -m)" in
  x86_64 | amd64)
    nfpm_arch=x86_64
    nfpm_sha256=494554fc9105c0bcea5c5e8e6cb9b4ac155ff5b22f27501c9e9e8d8803ca1c15
    appimage_arch=x86_64
    appimage_sha256=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
    ;;
  aarch64 | arm64)
    nfpm_arch=arm64
    nfpm_sha256=c8fbda66464c76d0dff238ac6edbca5d818c14b333a10611f7dd9a492b7cefde
    appimage_arch=aarch64
    appimage_sha256=f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158
    ;;
  *)
    echo "::error::unsupported architecture for packaging tools: $(uname -m)"
    exit 1
    ;;
esac

nfpm_version=2.49.2
appimagetool_version=1.9.1

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

download_checked() {
  local url="$1" output="$2" expected="$3"
  curl -fsSL --retry 3 --retry-delay 2 --connect-timeout 30 "$url" -o "$output"
  printf '%s  %s\n' "$expected" "$output" | sha256sum -c -
}

download_checked \
  "https://github.com/goreleaser/nfpm/releases/download/v${nfpm_version}/nfpm_${nfpm_version}_Linux_${nfpm_arch}.tar.gz" \
  "$tmp/nfpm.tar.gz" "$nfpm_sha256"
tar -xzf "$tmp/nfpm.tar.gz" -C "$tmp" nfpm
install -m 0755 "$tmp/nfpm" "$dest/nfpm"

download_checked \
  "https://github.com/AppImage/appimagetool/releases/download/${appimagetool_version}/appimagetool-${appimage_arch}.AppImage" \
  "$tmp/appimagetool.AppImage" "$appimage_sha256"
install -m 0755 "$tmp/appimagetool.AppImage" "$dest/appimagetool"

echo "installed nfpm ${nfpm_version} and appimagetool ${appimagetool_version} into ${dest}"
