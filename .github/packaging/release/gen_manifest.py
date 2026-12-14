#!/usr/bin/env python3
"""Generate the in-app update manifest from the packaged Linux archives.

Artifacts already use target-triple names, e.g.
`rundrive-x86_64-unknown-linux-gnu.tar.gz`. This script hashes the archives and
writes `latest.json`; it never renames the assets.

The client reads the manifest from the stable release URL
`https://github.com/<owner>/<repo>/releases/latest/download/latest.json`,
so every asset URL must be absolute and point at the tagged release.
"""

from __future__ import annotations

import hashlib
import json
import sys
from datetime import datetime, timezone
from pathlib import Path

TARGETS = ("x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu")


def split_archive(name: str) -> str | None:
    prefix = "rundrive-"
    suffix = ".tar.gz"
    if not name.startswith(prefix) or not name.endswith(suffix):
        return None
    return name[len(prefix) : -len(suffix)]


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as file:
        for chunk in iter(lambda: file.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def main() -> None:
    if len(sys.argv) != 4:
        sys.exit("usage: gen_manifest.py <dist-dir> <tag> <owner/repo>")

    dist = Path(sys.argv[1])
    tag = sys.argv[2]
    repo = sys.argv[3]
    version = tag.removeprefix("v")

    archives: dict[str, Path] = {}
    for path in sorted(dist.iterdir()):
        target = split_archive(path.name)
        if target is not None:
            archives[target] = path

    missing = set(TARGETS) - set(archives)
    unexpected = set(archives) - set(TARGETS)
    if missing or unexpected:
        sys.exit(
            f"expected exactly {list(TARGETS)}, "
            f"missing={sorted(missing)} unexpected={sorted(unexpected)}"
        )

    assets = [
        {
            "name": archives[target].name,
            "url": f"https://github.com/{repo}/releases/download/{tag}/{archives[target].name}",
            "digest": f"sha256:{sha256(archives[target])}",
        }
        for target in TARGETS
    ]

    manifest = {
        "schema": 1,
        "releases": [
            {
                "version": version,
                "date": datetime.now(timezone.utc)
                .replace(microsecond=0)
                .isoformat()
                .replace("+00:00", "Z"),
                # Release notes are the tagged release page; no separate notes file.
                "notes_url": f"https://github.com/{repo}/releases/tag/{tag}",
                "assets": assets,
            }
        ],
    }

    output = dist / "latest.json"
    output.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n")
    print(f"wrote {output} with {len(assets)} assets for v{version}")


if __name__ == "__main__":
    main()
