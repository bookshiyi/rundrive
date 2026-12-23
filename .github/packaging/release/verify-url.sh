#!/usr/bin/env bash
set -euo pipefail

# 轮询验证一个已发布 URL 上的 update manifest 与所有资产。
# 用法：verify-url.sh <manifest-url> <expected-version> <expected-tag>

url="${1:?manifest url required}"
version="${2:?version required}"
tag="${3:?tag required}"

for attempt in 1 2 3 4 5 6 7 8 9 10; do
    if python3 .github/packaging/release/verify_manifest.py "$url" "$version" "$tag"; then
        exit 0
    fi
    echo "manifest not ready (attempt ${attempt}/10), retrying…"
    sleep 3
done

echo "::error::published update manifest did not become available: ${url}"
exit 1
