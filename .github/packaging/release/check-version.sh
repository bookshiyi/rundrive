#!/usr/bin/env bash
set -euo pipefail

# 读取 workspace 版本；带 --print 时只打印版本，否则校验 tag 与版本一致。
#
# 用法：
#   check-version.sh --print        # CI 里获取版本号
#   GITHUB_REF_NAME=v0.1.0 check-version.sh

root="$(cd "$(dirname "$0")/../../.." && pwd)"
cd "$root"

python3 - "$root" "$@" <<'PY'
from __future__ import annotations

import os
import re
import sys
import tomllib
from pathlib import Path


def fail(message: str) -> "NoReturn":
    print(f"::error::{message}")
    raise SystemExit(1)


root = Path(sys.argv[1])
args = sys.argv[2:]

try:
    workspace = tomllib.loads((root / "Cargo.toml").read_text())
except (OSError, tomllib.TOMLDecodeError) as error:
    fail(f"could not read Cargo.toml: {error}")

version = workspace.get("workspace", {}).get("package", {}).get("version")
if not isinstance(version, str) or not version:
    fail("could not read [workspace.package] version from Cargo.toml")
if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
    fail(f"Cargo.toml version ({version}) must be a plain X.Y.Z release version")

names: list[str] = []
for member in workspace.get("workspace", {}).get("members", []):
    manifest = root / member / "Cargo.toml"
    if not manifest.is_file():
        fail(f"workspace member {member} has no Cargo.toml")
    try:
        name = tomllib.loads(manifest.read_text()).get("package", {}).get("name")
    except (OSError, tomllib.TOMLDecodeError) as error:
        fail(f"could not read {member}/Cargo.toml: {error}")
    if not isinstance(name, str) or not name:
        fail(f"workspace member {member} has no package.name")
    names.append(name)
if not names:
    fail("[workspace] members must list the workspace crates")

lock_path = root / "Cargo.lock"
if not lock_path.is_file():
    fail(
        "Cargo.lock is missing or unreadable; run cargo update --workspace and commit Cargo.lock"
    )
try:
    lock = tomllib.loads(lock_path.read_text())
except (OSError, tomllib.TOMLDecodeError) as error:
    fail(f"Cargo.lock is not valid TOML: {error}")

wanted = set(names)
found: dict[str, list[str]] = {}
for package in lock.get("package", []):
    name = package.get("name")
    if name in wanted:
        found.setdefault(name, []).append(package.get("version", ""))

errors: list[str] = []
for name in names:
    versions = found.get(name, [])
    if not versions:
        errors.append(f"{name}=missing")
    elif len(versions) > 1:
        errors.append(f"{name}=duplicate")
    elif versions[0] != version:
        errors.append(f"{name}={versions[0] or 'missing-version'}")
if errors:
    fail(
        f"Cargo.lock workspace versions do not match Cargo.toml ({version}); "
        f"run cargo update --workspace and commit Cargo.lock: {' '.join(errors)}"
    )

if args == ["--print"]:
    print(version)
    raise SystemExit(0)
if args:
    fail("usage: check-version.sh [--print]")

tag = os.environ.get("GITHUB_REF_NAME")
if not tag:
    fail("GITHUB_REF_NAME is required")
if tag.removeprefix("v") != version:
    fail(f"Cargo.toml version ({version}) does not match tag ({tag})")
print(f"version {version} matches tag {tag}")
PY
