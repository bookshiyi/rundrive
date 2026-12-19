#!/usr/bin/env python3
"""Verify the published update manifest and every asset URL it points at."""

from __future__ import annotations

import hashlib
import json
import sys
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import metadata  # noqa: E402

TARGETS = metadata.UPDATE_TARGETS


def sha256_url(url: str) -> str:
    digest = hashlib.sha256()
    with urllib.request.urlopen(url, timeout=120) as response:
        if response.status != 200:
            sys.exit(f"asset is not reachable: {url} (HTTP {response.status})")
        for chunk in iter(lambda: response.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def main() -> None:
    if len(sys.argv) not in (3, 4):
        sys.exit(
            "usage: verify_manifest.py <manifest-url> <expected-version> [expected-tag]"
        )

    manifest_url, expected_version = sys.argv[1], sys.argv[2]
    expected_tag = sys.argv[3] if len(sys.argv) == 4 else None
    with urllib.request.urlopen(manifest_url, timeout=30) as response:
        manifest = json.load(response)

    if manifest.get("schema") != 1:
        sys.exit(f"unexpected manifest schema: {manifest.get('schema')!r}")

    releases = manifest.get("releases")
    if not isinstance(releases, list) or len(releases) != 1:
        sys.exit("manifest must contain exactly one release")

    release = releases[0]
    if release.get("version") != expected_version:
        sys.exit(
            f"manifest version {release.get('version')!r} != expected {expected_version!r}"
        )

    notes_url = release.get("notes_url", "")
    if "/releases/tag/" not in notes_url:
        sys.exit(f"notes_url must point at a version page, got: {notes_url!r}")
    if expected_tag is not None and not notes_url.endswith(f"/releases/tag/{expected_tag}"):
        sys.exit(
            f"notes_url must point at tag {expected_tag!r}, got: {notes_url!r}"
        )

    assets = release.get("assets")
    if not isinstance(assets, list):
        sys.exit("manifest release has no assets list")
    found_targets: list[str] = []
    for asset in assets:
        name = asset.get("name", "")
        target = next(
            (
                candidate
                for candidate in TARGETS
                if name.endswith(f"-{candidate}.tar.gz")
            ),
            None,
        )
        if target is None:
            sys.exit(f"unexpected update asset: {name!r}")
        found_targets.append(target)
    if sorted(found_targets) != sorted(TARGETS):
        sys.exit(
            f"manifest assets must cover exactly {list(TARGETS)}, got {sorted(found_targets)}"
        )

    for asset in assets:
        expected = asset.get("digest", "")
        if not expected.startswith("sha256:"):
            sys.exit(f"asset has no sha256 digest: {asset.get('name')!r}")
        actual = "sha256:" + sha256_url(asset["url"])
        if actual != expected:
            sys.exit(
                f"asset digest mismatch for {asset['name']!r}: "
                f"manifest says {expected}, downloaded {actual}"
            )

    print(f"manifest ok: {release['version']} ({len(assets)} assets)")


if __name__ == "__main__":
    main()
