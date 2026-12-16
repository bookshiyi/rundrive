#!/usr/bin/env python3
"""Verify the published update manifest and every asset URL it points at."""

from __future__ import annotations

import hashlib
import json
import sys
import urllib.request


def sha256_url(url: str) -> str:
    digest = hashlib.sha256()
    with urllib.request.urlopen(url, timeout=120) as response:
        if response.status != 200:
            sys.exit(f"asset is not reachable: {url} (HTTP {response.status})")
        for chunk in iter(lambda: response.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def main() -> None:
    if len(sys.argv) != 3:
        sys.exit("usage: verify_manifest.py <manifest-url> <expected-version>")

    manifest_url, expected_version = sys.argv[1], sys.argv[2]
    with urllib.request.urlopen(manifest_url, timeout=30) as response:
        manifest = json.load(response)

    if manifest.get("schema") != 1:
        sys.exit(f"unexpected manifest schema: {manifest.get('schema')!r}")

    release = manifest["releases"][0]
    if release["version"] != expected_version:
        sys.exit(
            f"manifest version {release['version']} != expected {expected_version}"
        )

    notes_url = release.get("notes_url", "")
    if "/releases/tag/" not in notes_url:
        sys.exit(f"notes_url must point at a version page, got: {notes_url!r}")

    for asset in release["assets"]:
        expected = asset.get("digest", "")
        if not expected.startswith("sha256:"):
            sys.exit(f"asset has no sha256 digest: {asset.get('name')!r}")
        actual = "sha256:" + sha256_url(asset["url"])
        if actual != expected:
            sys.exit(
                f"asset digest mismatch for {asset['name']!r}: "
                f"manifest says {expected}, downloaded {actual}"
            )

    print(f"manifest ok: {release['version']} ({len(release['assets'])} assets)")


if __name__ == "__main__":
    main()
