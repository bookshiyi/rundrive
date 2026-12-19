"""Tests for the release packaging helper scripts."""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import threading
import unittest
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
GEN_PKGBUILD = ROOT / ".github/packaging/aur/gen_pkgbuild.py"
GEN_MANIFEST = ROOT / ".github/packaging/release/gen_manifest.py"
VERIFY_MANIFEST = ROOT / ".github/packaging/release/verify_manifest.py"
PACKAGE_SH = ROOT / ".github/packaging/linux/package.sh"
RESOLVE_NIGHTLY = ROOT / ".github/packaging/nightly/resolve-nightly.sh"
MARKER_SH = ROOT / ".github/packaging/nightly/marker.sh"
PUBLISH_NIGHTLY = ROOT / ".github/packaging/nightly/publish-nightly.sh"


def run_script(script: Path, *args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, str(script), *args],
        cwd=ROOT,
        text=True,
        capture_output=True,
        check=False,
    )


def write_archive(path: Path, content: bytes) -> str:
    path.write_bytes(content)
    return hashlib.sha256(content).hexdigest()


class GenPkgbuildTests(unittest.TestCase):
    def test_generates_pkgbuild_and_srcinfo_for_both_arches(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            dist = tmp_path / "dist"
            out = tmp_path / "aur"
            dist.mkdir()
            x86_64_sha = write_archive(
                dist / "rundrive-x86_64-unknown-linux-gnu.tar.gz", b"x86_64"
            )
            aarch64_sha = write_archive(
                dist / "rundrive-aarch64-unknown-linux-gnu.tar.gz", b"aarch64"
            )

            result = run_script(
                GEN_PKGBUILD,
                str(dist),
                "1.2.3",
                str(out),
                "bookshiyi/rundrive",
            )
            self.assertEqual(result.returncode, 0, result.stderr)

            pkgbuild = (out / "PKGBUILD").read_text()
            srcinfo = (out / ".SRCINFO").read_text()

            self.assertIn("pkgname=rundrive-bin", pkgbuild)
            self.assertIn("pkgver=1.2.3", pkgbuild)
            self.assertIn("arch=('x86_64' 'aarch64')", pkgbuild)
            self.assertIn(
                "source_x86_64=('rundrive-x86_64-unknown-linux-gnu.tar.gz::"
                "https://github.com/bookshiyi/rundrive/releases/download/"
                "v1.2.3/rundrive-x86_64-unknown-linux-gnu.tar.gz')",
                pkgbuild,
            )
            self.assertIn(f"sha256sums_x86_64=('{x86_64_sha}')", pkgbuild)
            self.assertIn(f"sha256sums_aarch64=('{aarch64_sha}')", pkgbuild)
            self.assertIn('$srcdir/rundrive.png', pkgbuild)
            self.assertIn('$srcdir/LICENSE', pkgbuild)

            self.assertIn("pkgbase = rundrive-bin", srcinfo)
            self.assertIn("\tpkgver = 1.2.3", srcinfo)
            self.assertIn("\tarch = x86_64", srcinfo)
            self.assertIn("\tarch = aarch64", srcinfo)
            self.assertIn(f"\tsha256sums_x86_64 = {x86_64_sha}", srcinfo)
            self.assertIn(f"\tsha256sums_aarch64 = {aarch64_sha}", srcinfo)

    def test_missing_archive_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            dist = tmp_path / "dist"
            dist.mkdir()
            write_archive(
                dist / "rundrive-x86_64-unknown-linux-gnu.tar.gz", b"x86_64"
            )

            result = run_script(GEN_PKGBUILD, str(dist), "1.2.3", str(tmp_path / "aur"))
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("missing release archive", result.stderr)

    def test_invalid_version_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            dist = tmp_path / "dist"
            dist.mkdir()
            write_archive(
                dist / "rundrive-x86_64-unknown-linux-gnu.tar.gz", b"x86_64"
            )
            write_archive(
                dist / "rundrive-aarch64-unknown-linux-gnu.tar.gz", b"aarch64"
            )

            result = run_script(GEN_PKGBUILD, str(dist), "1.2.3-1", str(tmp_path / "aur"))
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("invalid package version", result.stderr)


class GenManifestTests(unittest.TestCase):
    def test_manifest_ignores_non_tarball_linux_packages(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            dist = Path(tmp) / "dist"
            dist.mkdir()
            write_archive(
                dist / "rundrive-x86_64-unknown-linux-gnu.tar.gz", b"x86_64"
            )
            write_archive(
                dist / "rundrive-aarch64-unknown-linux-gnu.tar.gz", b"aarch64"
            )
            for extra in (
                "rundrive_1.2.3_amd64.deb",
                "rundrive-1.2.3-1.x86_64.rpm",
                "rundrive-1.2.3-1-x86_64.pkg.tar.zst",
                "rundrive-1.2.3-x86_64.AppImage",
            ):
                (dist / extra).write_bytes(b"extra")

            result = run_script(
                GEN_MANIFEST, str(dist), "1.2.3", "v1.2.3", "bookshiyi/rundrive"
            )
            self.assertEqual(result.returncode, 0, result.stderr)

            manifest = json.loads((dist / "latest.json").read_text())
            release = manifest["releases"][0]
            self.assertEqual(release["version"], "1.2.3")
            self.assertEqual(
                release["notes_url"],
                "https://github.com/bookshiyi/rundrive/releases/tag/v1.2.3",
            )
            assets = release["assets"]
            self.assertEqual(
                sorted(asset["name"] for asset in assets),
                [
                    "rundrive-aarch64-unknown-linux-gnu.tar.gz",
                    "rundrive-x86_64-unknown-linux-gnu.tar.gz",
                ],
            )
            for asset in assets:
                self.assertIn(
                    "/releases/download/v1.2.3/", asset["url"]
                )

    def test_nightly_manifest_uses_injected_version_and_versioned_assets(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            dist = Path(tmp) / "dist"
            dist.mkdir()
            version = "0.1.0-nightly.20261219.42"
            x86_name = f"rundrive-{version}-x86_64-unknown-linux-gnu.tar.gz"
            arm_name = f"rundrive-{version}-aarch64-unknown-linux-gnu.tar.gz"
            write_archive(dist / x86_name, b"x86_64")
            write_archive(dist / arm_name, b"aarch64")

            result = run_script(
                GEN_MANIFEST, str(dist), version, "nightly", "bookshiyi/rundrive"
            )
            self.assertEqual(result.returncode, 0, result.stderr)

            manifest = json.loads((dist / "latest.json").read_text())
            release = manifest["releases"][0]
            self.assertEqual(release["version"], version)
            self.assertEqual(
                release["notes_url"],
                "https://github.com/bookshiyi/rundrive/releases/tag/nightly",
            )
            self.assertEqual(
                sorted(asset["name"] for asset in release["assets"]),
                sorted([x86_name, arm_name]),
            )
            for asset in release["assets"]:
                self.assertIn("/releases/download/nightly/", asset["url"])

    def test_stable_tag_must_match_version(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            dist = Path(tmp) / "dist"
            dist.mkdir()
            write_archive(
                dist / "rundrive-x86_64-unknown-linux-gnu.tar.gz", b"x86_64"
            )
            write_archive(
                dist / "rundrive-aarch64-unknown-linux-gnu.tar.gz", b"aarch64"
            )
            result = run_script(
                GEN_MANIFEST, str(dist), "1.2.3", "v1.2.4", "bookshiyi/rundrive"
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("does not match version", result.stderr)

    def test_manifest_requires_both_archives(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            dist = Path(tmp) / "dist"
            dist.mkdir()
            write_archive(
                dist / "rundrive-x86_64-unknown-linux-gnu.tar.gz", b"x86_64"
            )

            result = run_script(
                GEN_MANIFEST, str(dist), "1.2.3", "v1.2.3", "bookshiyi/rundrive"
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("missing=", result.stderr)


class VerifyManifestTests(unittest.TestCase):
    def test_verifies_manifest_assets_and_tag(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            dist = Path(tmp) / "dist"
            dist.mkdir()
            write_archive(
                dist / "rundrive-x86_64-unknown-linux-gnu.tar.gz", b"x86_64"
            )
            write_archive(
                dist / "rundrive-aarch64-unknown-linux-gnu.tar.gz", b"aarch64"
            )
            result = run_script(
                GEN_MANIFEST, str(dist), "1.2.3", "v1.2.3", "bookshiyi/rundrive"
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            manifest = json.loads((dist / "latest.json").read_text())
            # Point asset URLs at the local server while keeping the manifest
            # validation semantics.
            class Quiet(SimpleHTTPRequestHandler):
                def log_message(self, *args):
                    pass
            server = ThreadingHTTPServer(
                ("127.0.0.1", 0), lambda *a, **kw: Quiet(*a, directory=dist, **kw)
            )
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            try:
                base = f"http://127.0.0.1:{server.server_port}"
                for asset in manifest["releases"][0]["assets"]:
                    asset["url"] = f"{base}/{asset['name']}"
                (dist / "latest.json").write_text(json.dumps(manifest))
                url = f"{base}/latest.json"
                ok = run_script(
                    VERIFY_MANIFEST, url, "1.2.3", "v1.2.3"
                )
                self.assertEqual(ok.returncode, 0, ok.stderr)
                wrong_tag = run_script(
                    VERIFY_MANIFEST, url, "1.2.3", "v9.9.9"
                )
                self.assertNotEqual(wrong_tag.returncode, 0)
                manifest["releases"][0]["assets"].append(
                    {"name": "extra.tar.gz", "url": f"{base}/extra.tar.gz", "digest": "sha256:00"}
                )
                (dist / "latest.json").write_text(json.dumps(manifest))
                extra = run_script(VERIFY_MANIFEST, url, "1.2.3", "v1.2.3")
                self.assertNotEqual(extra.returncode, 0)
            finally:
                server.shutdown()
                server.server_close()


class PackageScriptTests(unittest.TestCase):
    def test_archives_only_mode_produces_only_tarball(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            binary = tmp_path / "rundrive-bin"
            shutil.copy2("/bin/true", binary)
            out = tmp_path / "dist"
            env = os.environ.copy()
            env["RUNDRIVE_ARCHIVES_ONLY"] = "1"
            env.pop("RUNDRIVE_BUILD_VERSION", None)
            result = subprocess.run(
                [
                    "bash",
                    str(PACKAGE_SH),
                    "x86_64-unknown-linux-gnu",
                    str(binary),
                    str(out),
                ],
                cwd=ROOT,
                env=env,
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            files = sorted(path.name for path in out.iterdir())
            self.assertEqual(
                files, ["rundrive-x86_64-unknown-linux-gnu.tar.gz"]
            )
            with tarfile.open(out / files[0], "r:gz") as archive:
                names = sorted(archive.getnames())
            self.assertEqual(
                names,
                [
                    "INSTALL.txt",
                    "LICENSE",
                    "README.md",
                    "rundrive",
                    "rundrive.desktop",
                    "rundrive.png",
                ],
            )


class NightlyScriptTests(unittest.TestCase):
    def test_marker_round_trip_replaces_old_marker(self) -> None:
        old = "a" * 40
        new = "b" * 40
        script = (
            f'source "{MARKER_SH}"; '
            f'body="notes\n<!-- nightly-commit: {old} -->"; '
            f'printf "%s\n" "$body" | nightly_marker_append "{new}" | nightly_marker_read'
        )
        result = subprocess.run(
            ["bash", "-c", script], text=True, capture_output=True, check=False
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), new)

    def test_publish_nightly_rejects_invalid_version(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            dist = Path(tmp) / "dist"
            dist.mkdir()
            (dist / "latest.json").write_text("{}")
            result = subprocess.run(
                [
                    "bash",
                    str(PUBLISH_NIGHTLY),
                    "nightly",
                    str(dist),
                    "bookshiyi/rundrive",
                    "1.2.3",
                    "a" * 40,
                ],
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("invalid nightly version", result.stderr)

    def _nightly_repo(self, tmp: Path) -> Path:
        repo = tmp / "repo"
        nightly = repo / ".github/packaging/nightly"
        release = repo / ".github/packaging/release"
        nightly.mkdir(parents=True)
        release.mkdir(parents=True)
        for source in (RESOLVE_NIGHTLY, MARKER_SH):
            dst = nightly / source.name
            shutil.copy2(source, dst)
            dst.chmod(0o755)
        shutil.copy2(ROOT / ".github/packaging/release/check-version.sh", release / "check-version.sh")
        (release / "check-version.sh").chmod(0o755)
        (repo / "Cargo.toml").write_text(
            '[workspace.package]\nversion = "0.1.0"\n'
        )
        subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
        subprocess.run(["git", "config", "user.name", "test"], cwd=repo, check=True)
        subprocess.run(["git", "config", "user.email", "test@example.com"], cwd=repo, check=True)
        subprocess.run(["git", "add", "."], cwd=repo, check=True)
        subprocess.run(["git", "commit", "-qm", "init"], cwd=repo, check=True)
        return repo

    def test_resolve_nightly_gates_on_commit_marker(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            repo = self._nightly_repo(tmp_path)
            sha = subprocess.check_output(
                ["git", "rev-parse", "HEAD"], cwd=repo, text=True
            ).strip()
            bin_dir = tmp_path / "bin"
            bin_dir.mkdir()
            curl = bin_dir / "curl"
            curl.write_text(
                "#!/usr/bin/env bash\n"
                "out=\"\"\n"
                "while [ $# -gt 0 ]; do\n"
                "  if [ \"$1\" = \"-o\" ]; then out=\"$2\"; shift 2; else shift; fi\n"
                "done\n"
                "if [ \"${FAKE_CURL_CODE:-404}\" = \"200\" ]; then\n"
                "  printf '%s' \"${FAKE_CURL_BODY:-}\" > \"$out\"\n"
                "  printf '200'\n"
                "else\n"
                "  : > \"$out\"\n"
                "  printf '404'\n"
                "fi\n"
            )
            curl.chmod(0o755)

            def resolve(force: str, code: str, body: str):
                output = tmp_path / "github-output"
                output.write_text("")
                env = os.environ.copy()
                env.update(
                    {
                        "PATH": f"{bin_dir}:{env['PATH']}",
                        "GITHUB_REF": "refs/heads/main",
                        "GITHUB_RUN_ID": "42",
                        "GITHUB_OUTPUT": str(output),
                        "GH_REPO": "bookshiyi/rundrive",
                        "GH_TOKEN": "token",
                        "FAKE_CURL_CODE": code,
                        "FAKE_CURL_BODY": body,
                    }
                )
                env.pop("GITHUB_STEP_SUMMARY", None)
                result = subprocess.run(
                    ["bash", str(repo / ".github/packaging/nightly/resolve-nightly.sh"), force],
                    cwd=repo,
                    env=env,
                    text=True,
                    capture_output=True,
                    check=False,
                )
                return result, output.read_text()
            # Note: helper returns tuple; split below for clarity.
            result, out = resolve("false", "404", "")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("build=true", out)
            self.assertIn("version=0.1.0-nightly.", out)
            self.assertIn(f"sha={sha}", out)

            body = json.dumps({"body": f"notes\n<!-- nightly-commit: {sha} -->"})
            result, out = resolve("false", "200", body)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("build=false", out)

            result, out = resolve("true", "200", body)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("build=true", out)


if __name__ == "__main__":
    unittest.main()
