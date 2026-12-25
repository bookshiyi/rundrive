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
VERSION_ARCHIVES = ROOT / ".github/packaging/nightly/version-archives.sh"
AUR_PUBLISH = ROOT / ".github/packaging/aur/publish.sh"
AUR_SETUP_SSH = ROOT / ".github/packaging/aur/setup-ssh.sh"
INSTALL_TOOLS = ROOT / ".github/packaging/linux/install-tools.sh"
METADATA_PY = ROOT / ".github/packaging/metadata.py"

sys.path.insert(0, str(ROOT / ".github/packaging"))
import metadata  # noqa: E402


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


class MetadataCliTests(unittest.TestCase):
    def test_tarball_files_accepts_zero_or_one_extra_arg(self) -> None:
        expected = list(metadata.TARBALL_FILES)
        for extra in ((), ("x86_64-unknown-linux-gnu",)):
            result = run_script(METADATA_PY, "tarball-files", *extra)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.splitlines(), expected)

    def test_tarball_files_rejects_too_many_args(self) -> None:
        result = run_script(METADATA_PY, "tarball-files", "x86_64", "extra")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("usage:", result.stderr)

    def test_update_targets_lists_every_archive_target(self) -> None:
        result = run_script(METADATA_PY, "update-targets")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), list(metadata.UPDATE_TARGETS))

    def test_x11_runtime_dependencies_include_xcursor_and_xi(self) -> None:
        # winit's X11 backend dlopens libXcursor and libXi in addition to the
        # X11/xcb libraries; these names are an independent curated list so a
        # metadata edit cannot silently drop them or make the test tautological.
        required = {
            "deb": {"libxcursor1", "libxi6", "libx11-6", "libxkbcommon-x11-0"},
            "rpm": {"libXcursor", "libXi", "libX11", "libxkbcommon-x11"},
            "archlinux": {"libxcursor", "libxi", "libx11", "libxkbcommon-x11"},
        }
        for packager, names in required.items():
            deps = set(metadata.PACKAGE_DEPENDS[packager])
            missing = names - deps
            self.assertFalse(missing, f"{packager} is missing {sorted(missing)}")

    def test_desktop_entry_matches_cpui_app_id(self) -> None:
        self.assertEqual(metadata.DESKTOP_FILE, f"{metadata.APP_ID}.desktop")
        self.assertIn(
            ("desktop", f"usr/share/applications/{metadata.DESKTOP_FILE}", 0o644),
            metadata.PACKAGE_LAYOUT,
        )
        desktop = (
            ROOT / ".github/packaging/linux" / metadata.DESKTOP_FILE
        ).read_text()
        self.assertIn(f"StartupWMClass={metadata.APP_ID}", desktop)
        self.assertIn("Exec=rundrive", desktop)
        self.assertIn("Icon=rundrive", desktop)
        rust = (ROOT / "crates/ui/src/lib.rs").read_text()
        self.assertIn(f'pub const APP_ID: &str = "{metadata.APP_ID}";', rust)
        cli = run_script(METADATA_PY, "desktop-file")
        self.assertEqual(cli.returncode, 0, cli.stderr)
        self.assertEqual(cli.stdout.strip(), metadata.DESKTOP_FILE)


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
            self.assertIn(
                f'$srcdir/{metadata.DESKTOP_FILE}', pkgbuild
            )
            self.assertIn(
                f'$pkgdir/usr/share/applications/{metadata.DESKTOP_FILE}', pkgbuild
            )
            for dep in metadata.PACKAGE_DEPENDS["archlinux"]:
                self.assertIn(f"'{dep}'", pkgbuild)
            for opt in metadata.AUR_OPTDEPENDS:
                self.assertIn(f"'{opt}'", pkgbuild)

            self.assertIn("pkgbase = rundrive-bin", srcinfo)
            self.assertIn("\tpkgver = 1.2.3", srcinfo)
            self.assertIn("\tarch = x86_64", srcinfo)
            self.assertIn("\tarch = aarch64", srcinfo)
            self.assertIn(f"\tsha256sums_x86_64 = {x86_64_sha}", srcinfo)
            self.assertIn(f"\tsha256sums_aarch64 = {aarch64_sha}", srcinfo)

    def test_default_repo_comes_from_shared_metadata(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            dist = tmp_path / "dist"
            out = tmp_path / "aur"
            dist.mkdir()
            write_archive(
                dist / "rundrive-x86_64-unknown-linux-gnu.tar.gz", b"x86_64"
            )
            write_archive(
                dist / "rundrive-aarch64-unknown-linux-gnu.tar.gz", b"aarch64"
            )

            result = run_script(GEN_PKGBUILD, str(dist), "1.2.3", str(out))
            self.assertEqual(result.returncode, 0, result.stderr)
            pkgbuild = (out / "PKGBUILD").read_text()
            self.assertIn("pkgname=" + metadata.AUR_PKGNAME, pkgbuild)
            self.assertIn(
                f"https://github.com/{metadata.REPO}/releases/download/v1.2.3/",
                pkgbuild,
            )

    def test_generates_nightly_pkgbuild_for_rolling_release(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            dist = tmp_path / "dist"
            out = tmp_path / "aur"
            dist.mkdir()
            version = "0.1.0-nightly.20261219.42"
            x86_name = f"rundrive-{version}-x86_64-unknown-linux-gnu.tar.gz"
            arm_name = f"rundrive-{version}-aarch64-unknown-linux-gnu.tar.gz"
            x86_64_sha = write_archive(dist / x86_name, b"nightly x86_64")
            aarch64_sha = write_archive(dist / arm_name, b"nightly aarch64")

            result = run_script(
                GEN_PKGBUILD,
                str(dist),
                version,
                str(out),
                "bookshiyi/rundrive",
            )
            self.assertEqual(result.returncode, 0, result.stderr)

            pkgbuild = (out / "PKGBUILD").read_text()
            srcinfo = (out / ".SRCINFO").read_text()

            self.assertIn(
                f"pkgname={metadata.AUR_NIGHTLY_PKGNAME}", pkgbuild
            )
            self.assertIn("pkgver=0.1.0.nightly.20261219.42", pkgbuild)
            self.assertIn(
                f"source_x86_64=('{x86_name}::"
                "https://github.com/bookshiyi/rundrive/releases/download/"
                f"nightly/{x86_name}')",
                pkgbuild,
            )
            self.assertIn(
                f"source_aarch64=('{arm_name}::"
                "https://github.com/bookshiyi/rundrive/releases/download/"
                f"nightly/{arm_name}')",
                pkgbuild,
            )
            self.assertIn(f"sha256sums_x86_64=('{x86_64_sha}')", pkgbuild)
            self.assertIn(f"sha256sums_aarch64=('{aarch64_sha}')", pkgbuild)

            self.assertIn(
                f"pkgbase = {metadata.AUR_NIGHTLY_PKGNAME}", srcinfo
            )
            self.assertIn("\tpkgver = 0.1.0.nightly.20261219.42", srcinfo)
            self.assertIn(f"\tsource_x86_64 = {x86_name}::", srcinfo)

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
                    "io.github.bookshiyi.rundrive.desktop",
                    "rundrive",
                    "rundrive.png",
                ],
            )

    def test_all_formats_use_shared_metadata(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            binary = tmp_path / "rundrive-bin"
            shutil.copy2("/bin/true", binary)
            out = tmp_path / "dist"
            fake_bin = tmp_path / "bin"
            fake_bin.mkdir()
            tool_log = tmp_path / "tools.log"
            config_copy = tmp_path / "nfpm.yaml"
            appdir_copy = tmp_path / "AppDir"
            nfpm = fake_bin / "nfpm"
            nfpm.write_text(
                "#!/usr/bin/env bash\n"
                "set -euo pipefail\n"
                "echo \"nfpm $*\" >> \"$FAKE_TOOL_LOG\"\n"
                "config=\"\"; target=\"\"\n"
                "while [ $# -gt 0 ]; do\n"
                "  case \"$1\" in\n"
                "    --config) config=\"$2\"; shift 2;;\n"
                "    --target) target=\"$2\"; shift 2;;\n"
                "    *) shift;;\n"
                "  esac\n"
                "done\n"
                "cp \"$config\" \"$FAKE_CONFIG_COPY\"\n"
                "mkdir -p \"$(dirname \"$target\")\"\n"
                "touch \"$target\"\n"
            )
            nfpm.chmod(0o755)
            appimagetool = fake_bin / "appimagetool"
            appimagetool.write_text(
                "#!/usr/bin/env bash\n"
                "set -euo pipefail\n"
                "echo \"appimagetool $*\" >> \"$FAKE_TOOL_LOG\"\n"
                "appdir=\"${@: -2:1}\"\n"
                "target=\"${@: -1}\"\n"
                "rm -rf \"$FAKE_APPDIR_COPY\"\n"
                "cp -a \"$appdir\" \"$FAKE_APPDIR_COPY\"\n"
                "mkdir -p \"$(dirname \"$target\")\"\n"
                "touch \"$target\"\n"
            )
            appimagetool.chmod(0o755)
            env = os.environ.copy()
            env.update(
                {
                    "PATH": f"{fake_bin}:{env['PATH']}",
                    "RUNDRIVE_ARCHIVES_ONLY": "0",
                    "RUNDRIVE_BUILD_VERSION": "1.2.3",
                    "FAKE_TOOL_LOG": str(tool_log),
                    "FAKE_CONFIG_COPY": str(config_copy),
                    "FAKE_APPDIR_COPY": str(appdir_copy),
                }
            )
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
            self.assertEqual(
                sorted(path.name for path in out.iterdir()),
                sorted(
                    [
                        "rundrive-x86_64-unknown-linux-gnu.tar.gz",
                        "rundrive_1.2.3_amd64.deb",
                        "rundrive-1.2.3-1.x86_64.rpm",
                        "rundrive-1.2.3-1-x86_64.pkg.tar.zst",
                        "rundrive-1.2.3-x86_64.AppImage",
                    ]
                ),
            )
            config = config_copy.read_text()
            self.assertIn('version: "1.2.3"', config)
            self.assertIn("arch: amd64", config)
            self.assertIn("usr/share/doc/rundrive/LICENSE", config)
            for deps in metadata.PACKAGE_DEPENDS.values():
                for dep in deps:
                    self.assertIn(f"- {dep}", config)
            log = tool_log.read_text()
            for packager in ("deb", "rpm", "archlinux"):
                self.assertIn(f"nfpm package --config", log)
                self.assertIn(f"--packager {packager}", log)
            self.assertIn("appimagetool --no-appstream", log)
            self.assertTrue(
                (appdir_copy / "usr/share/doc/rundrive/LICENSE").is_file()
            )


class CheckVersionTests(unittest.TestCase):
    def make_tree(self, tmp: Path, version: str, lock_version: str | None = None) -> Path:
        script = tmp / ".github/packaging/release/check-version.sh"
        script.parent.mkdir(parents=True)
        shutil.copy2(
            ROOT / ".github/packaging/release/check-version.sh", script
        )
        members = [
            ("crates/app", "rundrive"),
            ("crates/application", "rundrive-application"),
            ("crates/domain", "rundrive-domain"),
            ("crates/infrastructure", "rundrive-infrastructure"),
            ("crates/ui", "rundrive-ui"),
        ]
        member_list = ", ".join(f'"{path}"' for path, _ in members)
        (tmp / "Cargo.toml").write_text(
            f"[workspace]\nmembers = [{member_list}]\n\n"
            f'[workspace.package]\nversion = "{version}"\n'
        )
        for path, name in members:
            crate_dir = tmp / path
            crate_dir.mkdir(parents=True, exist_ok=True)
            (crate_dir / "Cargo.toml").write_text(
                f'[package]\nname = "{name}"\nversion.workspace = true\n'
            )
        lock_version = lock_version or version
        packages = []
        for _, name in members:
            packages.append(
                f'[[package]]\nname = "{name}"\nversion = "{lock_version}"\n'
            )
        (tmp / "Cargo.lock").write_text("\n".join(packages))
        return script

    def run_script(
        self, script: Path, tmp: Path, *args: str, tag: str | None = "v1.2.3"
    ) -> subprocess.CompletedProcess[str]:
        env = os.environ.copy()
        if tag is None:
            env.pop("GITHUB_REF_NAME", None)
        else:
            env["GITHUB_REF_NAME"] = tag
        return subprocess.run(
            ["bash", str(script), *args],
            cwd=tmp,
            env=env,
            text=True,
            capture_output=True,
            check=False,
        )

    def test_matching_tag_version_and_lock_succeeds(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            script = self.make_tree(tmp_path, "1.2.3")
            result = self.run_script(script, tmp_path)
            self.assertEqual(result.returncode, 0, result.stderr)
            printed = self.run_script(script, tmp_path, "--print", tag=None)
            self.assertEqual(printed.returncode, 0, printed.stderr)
            self.assertEqual(printed.stdout.strip(), "1.2.3")

    def test_tag_mismatch_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            script = self.make_tree(tmp_path, "1.2.3")
            result = self.run_script(script, tmp_path, tag="v1.2.4")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("does not match tag", result.stdout)

    def test_stale_lockfile_version_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            script = self.make_tree(tmp_path, "1.2.3", lock_version="1.2.2")
            result = self.run_script(script, tmp_path)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("Cargo.lock", result.stdout)
            self.assertIn("1.2.2", result.stdout)

    def test_missing_lockfile_fails_with_actionable_message(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            script = self.make_tree(tmp_path, "1.2.3")
            (tmp_path / "Cargo.lock").unlink()
            result = self.run_script(script, tmp_path)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("Cargo.lock is missing", result.stdout)

    def test_duplicate_workspace_entry_fails_even_if_one_matches(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            script = self.make_tree(tmp_path, "1.2.3")
            lock = tmp_path / "Cargo.lock"
            lock.write_text(
                lock.read_text()
                + '[[package]]\nname = "rundrive-ui"\nversion = "1.2.3"\n'
            )
            result = self.run_script(script, tmp_path)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("rundrive-ui=duplicate", result.stdout)

    def test_missing_workspace_package_in_lockfile_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            script = self.make_tree(tmp_path, "1.2.3")
            lock = tmp_path / "Cargo.lock"
            lock.write_text(
                lock.read_text().replace(
                    '[[package]]\nname = "rundrive-ui"\nversion = "1.2.3"\n', ""
                )
            )
            result = self.run_script(script, tmp_path)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("rundrive-ui=missing", result.stdout)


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
        members = (
            ("crates/app", "rundrive"),
            ("crates/application", "rundrive-application"),
            ("crates/domain", "rundrive-domain"),
            ("crates/infrastructure", "rundrive-infrastructure"),
            ("crates/ui", "rundrive-ui"),
        )
        (repo / "Cargo.toml").write_text(
            "[workspace]\nmembers = ["
            + ", ".join(f'"{path}"' for path, _ in members)
            + ']\n\n[workspace.package]\nversion = "0.1.0"\n'
        )
        for path, name in members:
            crate_dir = repo / path
            crate_dir.mkdir(parents=True, exist_ok=True)
            (crate_dir / "Cargo.toml").write_text(
                f'[package]\nname = "{name}"\nversion.workspace = true\n'
            )
        lock = "".join(
            f'[[package]]\nname = "{name}"\nversion = "0.1.0"\n'
            for _, name in members
        )
        (repo / "Cargo.lock").write_text(lock)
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


class NightlyVersionArchivesTests(unittest.TestCase):
    def test_renames_unversioned_archives_once(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            dist = tmp_path / "dist"
            dist.mkdir()
            version = "0.1.0-nightly.20261219.42"
            targets = list(metadata.UPDATE_TARGETS)
            for target in targets:
                (dist / f"rundrive-{target}.tar.gz").write_bytes(
                    target.encode()
                )
            for _ in range(2):
                result = subprocess.run(
                    ["bash", str(VERSION_ARCHIVES), str(dist), version],
                    text=True,
                    capture_output=True,
                    check=False,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(
                sorted(path.name for path in dist.iterdir()),
                sorted(f"rundrive-{version}-{target}.tar.gz" for target in targets),
            )

    def test_missing_archive_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            dist = Path(tmp) / "dist"
            dist.mkdir()
            (dist / "rundrive-x86_64-unknown-linux-gnu.tar.gz").write_bytes(b"x")
            result = subprocess.run(
                [
                    "bash",
                    str(VERSION_ARCHIVES),
                    str(dist),
                    "0.1.0-nightly.20261219.42",
                ],
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("missing nightly archive", result.stderr)

    def test_invalid_nightly_version_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            dist = Path(tmp) / "dist"
            dist.mkdir()
            result = subprocess.run(
                ["bash", str(VERSION_ARCHIVES), str(dist), "1.2.3"],
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("invalid nightly version", result.stderr)


class AurScriptTests(unittest.TestCase):
    def _staging(self, tmp: Path) -> Path:
        staging = tmp / "staging"
        staging.mkdir()
        (staging / "PKGBUILD").write_text("pkgname=rundrive-bin\n")
        (staging / ".SRCINFO").write_text("pkgbase = rundrive-bin\n")
        return staging

    def _fake_git(self, tmp: Path) -> Path:
        bin_dir = tmp / "bin"
        bin_dir.mkdir(exist_ok=True)
        git = bin_dir / "git"
        git.write_text(
            "#!/usr/bin/env bash\n"
            "set -euo pipefail\n"
            "echo \"$*\" >> \"$FAKE_GIT_LOG\"\n"
            "if [ \"$1\" = \"clone\" ]; then\n"
            "  case \"${FAKE_GIT_MODE:-existing}\" in\n"
            "    authfail) echo 'Permission denied (publickey).' >&2; exit 1;;\n"
            "    newrepo) echo \"remote: fatal: repository 'rundrive-bin.git' not found\" >&2; exit 1;;\n"
            "    existing) mkdir -p \"${@: -1}\"; exit 0;;\n"
            "  esac\n"
            "fi\n"
            "if [ \"$1\" = \"-C\" ] && [ \"$3\" = \"diff\" ]; then\n"
            "  if [ \"${FAKE_GIT_HAS_CHANGES:-1}\" = \"1\" ]; then exit 1; else exit 0; fi\n"
            "fi\n"
            "exit 0\n"
        )
        git.chmod(0o755)
        return bin_dir

    def _run(self, tmp: Path, mode: str, has_changes: str = "1"):
        staging = self._staging(tmp)
        bin_dir = self._fake_git(tmp)
        log = tmp / "git.log"
        env = os.environ.copy()
        env.update(
            {
                "PATH": f"{bin_dir}:{env['PATH']}",
                "AUR_USERNAME": "bookshiyi",
                "AUR_EMAIL": "aur@example.com",
                "FAKE_GIT_LOG": str(log),
                "FAKE_GIT_MODE": mode,
                "FAKE_GIT_HAS_CHANGES": has_changes,
            }
        )
        result = subprocess.run(
            ["bash", str(AUR_PUBLISH), str(staging), "rundrive-bin", "1.2.3"],
            env=env,
            text=True,
            capture_output=True,
            check=False,
        )
        return result, log.read_text() if log.exists() else ""

    def test_publish_auth_failure_is_not_treated_as_new_repo(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            result, log = self._run(Path(tmp), "authfail")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("Permission denied", result.stderr)
            self.assertNotIn(" init", log)

    def test_publish_creates_new_aur_repo(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            result, log = self._run(Path(tmp), "newrepo")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("init", log)
            self.assertIn("remote add origin ssh://aur@aur.archlinux.org/rundrive-bin.git", log)
            self.assertIn("push --quiet origin HEAD:master", log)

    def test_publish_existing_repo_pushes_changes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            result, log = self._run(Path(tmp), "existing", "1")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("commit --quiet -m Update to 1.2.3", log)
            self.assertIn("push --quiet origin HEAD:master", log)

    def test_publish_existing_repo_skips_when_unchanged(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            result, log = self._run(Path(tmp), "existing", "0")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("already up to date", result.stdout)
            self.assertNotIn("push", log)

    def test_setup_ssh_writes_key_config_and_pinned_known_hosts(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            home = tmp_path / "home"
            home.mkdir()
            bin_dir = tmp_path / "bin"
            bin_dir.mkdir()
            keyscan_marker = tmp_path / "keyscan-called"
            keyscan = bin_dir / "ssh-keyscan"
            keyscan.write_text(
                "#!/usr/bin/env bash\n"
                f"touch '{keyscan_marker}'\n"
                "echo 'aur.example ssh-ed25519 AAAA'\n"
            )
            keyscan.chmod(0o755)
            env = os.environ.copy()
            env.update(
                {
                    "HOME": str(home),
                    "PATH": f"{bin_dir}:{env['PATH']}",
                    "AUR_SSH_PRIVATE_KEY": "-----BEGIN KEY-----\nabc\n-----END KEY-----",
                    "AUR_KNOWN_HOSTS": "aur.pinned ssh-ed25519 BBBB\n",
                }
            )
            result = subprocess.run(
                ["bash", str(AUR_SETUP_SSH)],
                env=env,
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertFalse(keyscan_marker.exists())
            ssh_dir = home / ".ssh"
            key = ssh_dir / "aur_key"
            self.assertIn("BEGIN KEY", key.read_text())
            self.assertEqual(key.stat().st_mode & 0o777, 0o600)
            config = (ssh_dir / "config").read_text()
            self.assertIn("Host aur.archlinux.org", config)
            self.assertIn("StrictHostKeyChecking yes", config)
            known_hosts = (ssh_dir / "known_hosts").read_text()
            self.assertIn("aur.pinned", known_hosts)
            self.assertNotIn("aur.example", known_hosts)

    def test_setup_ssh_requires_known_hosts_without_keyscan(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            home = tmp_path / "home"
            home.mkdir()
            bin_dir = tmp_path / "bin"
            bin_dir.mkdir()
            keyscan_marker = tmp_path / "keyscan-called"
            keyscan = bin_dir / "ssh-keyscan"
            keyscan.write_text(
                "#!/usr/bin/env bash\n"
                f"touch '{keyscan_marker}'\n"
                "echo 'aur.example ssh-ed25519 AAAA'\n"
            )
            keyscan.chmod(0o755)
            env = os.environ.copy()
            env.pop("AUR_KNOWN_HOSTS", None)
            env.update(
                {
                    "HOME": str(home),
                    "PATH": f"{bin_dir}:{env['PATH']}",
                    "AUR_SSH_PRIVATE_KEY": "-----BEGIN KEY-----\nabc\n-----END KEY-----",
                }
            )
            result = subprocess.run(
                ["bash", str(AUR_SETUP_SSH)],
                env=env,
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("AUR_KNOWN_HOSTS", result.stderr)
            self.assertFalse(keyscan_marker.exists())
            self.assertFalse((home / ".ssh" / "known_hosts").exists())

    def test_setup_ssh_requires_private_key(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp) / "home"
            home.mkdir()
            env = os.environ.copy()
            env.update(
                {
                    "HOME": str(home),
                    "AUR_SSH_PRIVATE_KEY": "",
                    "AUR_KNOWN_HOSTS": "aur.pinned ssh-ed25519 BBBB",
                    "PATH": "/usr/bin:/bin",
                }
            )
            result = subprocess.run(
                ["bash", str(AUR_SETUP_SSH)],
                env=env,
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("AUR_SSH_PRIVATE_KEY", result.stderr)


class ToolingTests(unittest.TestCase):
    def test_install_tools_rejects_bad_checksum(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            bin_dir = tmp_path / "bin"
            bin_dir.mkdir()
            curl = bin_dir / "curl"
            curl.write_text(
                "#!/usr/bin/env bash\n"
                "out=\"\"\n"
                "while [ $# -gt 0 ]; do\n"
                "  if [ \"$1\" = \"-o\" ]; then out=\"$2\"; shift 2; else shift; fi\n"
                "done\n"
                "printf 'not the real artifact' > \"$out\"\n"
            )
            curl.chmod(0o755)
            env = os.environ.copy()
            env["PATH"] = f"{bin_dir}:{env['PATH']}"
            result = subprocess.run(
                ["bash", str(INSTALL_TOOLS), str(tmp_path / "tools")],
                env=env,
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse((tmp_path / "tools" / "nfpm").exists())


class PublishNightlyTests(unittest.TestCase):
    def _fake_bin(self, tmp: Path) -> Path:
        bin_dir = tmp / "bin"
        bin_dir.mkdir()
        curl = bin_dir / "curl"
        curl.write_text(
            "#!/usr/bin/env bash\n"
            "if [ \"${FAKE_CURL_CODE:-404}\" = \"200\" ]; then printf '200'; else printf '404'; fi\n"
        )
        curl.chmod(0o755)
        gh = bin_dir / "gh"
        gh.write_text(
            "#!/usr/bin/env bash\n"
            "set -euo pipefail\n"
            "echo \"$*\" >> \"$FAKE_GH_LOG\"\n"
            "if [ \"$1\" = \"release\" ] && [ \"$2\" = \"view\" ]; then\n"
            "  if [[ \"$*\" == *\"--json body,assets\"* ]]; then\n"
            "    printf '%s' '{\"body\":\"\",\"assets\":[{\"name\":\"latest.json\"}]}'\n"
            "  elif [[ \"$*\" == *\"--json assets --jq\"* ]]; then\n"
            "    printf 'rundrive-0.1.0-nightly.20261217.9-x86_64-unknown-linux-gnu.tar.gz\\n'\n"
            "    printf 'rundrive-0.1.0-nightly.20261218.1-x86_64-unknown-linux-gnu.tar.gz\\n'\n"
            "  elif [[ \"$*\" == *\"--json url\"* ]]; then\n"
            "    echo https://example.test/release\n"
            "  fi\n"
            "  exit 0\n"
            "fi\n"
            "if [ \"$1\" = \"release\" ] && [ \"$2\" = \"download\" ]; then\n"
            "  dir=\"\"\n"
            "  while [ $# -gt 0 ]; do if [ \"$1\" = \"-D\" ]; then dir=\"$2\"; shift 2; else shift; fi; done\n"
            "  mkdir -p \"$dir\"\n"
            "  printf '{\"releases\":[{\"version\":\"0.1.0-nightly.20261218.1\"}]}' > \"$dir/latest.json\"\n"
            "  exit 0\n"
            "fi\n"
            "exit 0\n"
        )
        gh.chmod(0o755)
        return bin_dir

    def _dist(self, tmp: Path) -> tuple[Path, str]:
        version = "0.1.0-nightly.20261219.42"
        dist = tmp / "dist"
        dist.mkdir()
        for target in metadata.UPDATE_TARGETS:
            (dist / f"rundrive-{version}-{target}.tar.gz").write_bytes(target.encode())
        (dist / "SHA256SUMS").write_text("sums\n")
        (dist / "latest.json").write_text("{}")
        return dist, version

    def test_new_release_uploads_manifest_last(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            dist, version = self._dist(tmp_path)
            bin_dir = self._fake_bin(tmp_path)
            log = tmp_path / "gh.log"
            env = os.environ.copy()
            env.update(
                {
                    "PATH": f"{bin_dir}:{env['PATH']}",
                    "FAKE_GH_LOG": str(log),
                    "FAKE_CURL_CODE": "404",
                    "GH_TOKEN": "token",
                }
            )
            result = subprocess.run(
                [
                    "bash",
                    str(PUBLISH_NIGHTLY),
                    "nightly",
                    str(dist),
                    "bookshiyi/rundrive",
                    version,
                    "a" * 40,
                ],
                env=env,
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            lines = log.read_text().splitlines()
            uploads = [line for line in lines if "release upload" in line]
            self.assertTrue(uploads)
            self.assertIn("latest.json", uploads[-1])
            self.assertTrue(any("release create nightly" in line for line in lines))

    def test_existing_release_keeps_previous_version_assets(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            dist, version = self._dist(tmp_path)
            bin_dir = self._fake_bin(tmp_path)
            log = tmp_path / "gh.log"
            env = os.environ.copy()
            env.update(
                {
                    "PATH": f"{bin_dir}:{env['PATH']}",
                    "FAKE_GH_LOG": str(log),
                    "FAKE_CURL_CODE": "200",
                    "GH_TOKEN": "token",
                }
            )
            result = subprocess.run(
                [
                    "bash",
                    str(PUBLISH_NIGHTLY),
                    "nightly",
                    str(dist),
                    "bookshiyi/rundrive",
                    version,
                    "a" * 40,
                ],
                env=env,
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            text = log.read_text()
            self.assertIn(
                "delete-asset nightly rundrive-0.1.0-nightly.20261217.9-x86_64-unknown-linux-gnu.tar.gz",
                text,
            )
            self.assertNotIn(
                "delete-asset nightly rundrive-0.1.0-nightly.20261218.1-x86_64-unknown-linux-gnu.tar.gz",
                text,
            )
