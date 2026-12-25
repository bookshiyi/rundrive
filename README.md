# RunDrive

RunDrive is a Linux client that works with Microsoft OneDrive.

It is a Linux desktop app (Wayland and X11 through CPUI) for a single personal
Microsoft account. Phase 1 is a remote file browser with on-demand upload and
download. Phase 2 adds an independent OneDrive sync engine; S0 (a read-only
remote→local mirror) is implemented and tested, but it is not yet exposed in the
UI or started in the background. Built with Rust, CPUI, and Microsoft Graph
v1.0.

RunDrive is an independent project by bookshiyi. It is not affiliated with or
endorsed by Microsoft.

## Status

Phase 1 is implemented: OAuth + Secret Service session persistence, Microsoft
Graph v1.0 browsing with pagination, on-demand download/upload (including
resumable upload sessions), transfer queue, onboarding, remote browser, transfer
panel, settings, and a StatusNotifierItem tray. Sync S0 adds Graph delta + a
SQLite state database, a pure mirror planner, `.partial` downloads, local
overwrite backups, and a safe no-local-delete rule. The automated suite is green.
The user confirmed sign-in, browse, download/upload, large upload, create
folder, restart restore, and sign-out on Wayland.

No tagged release has been published yet; the release workflow and update
manifest are in place but have not been exercised against a real tag.

Project docs:

- `GOAL.md` — phases, definition of done, and non-goals
- `docs/PLAN.md` — architecture and API plan
- `docs/SYNC_PLAN.md` — sync engine architecture, safety rules, S0–S3
- `docs/SYNC_ENGINE_RESEARCH.md` — upstream engine survey and Graph facts
- `docs/CPUI_MIGRATION_PLAN.md` — completed CPUI migration plan, phases, and remaining manual checks
- `docs/cpui-integration.md` — CPUI 0.4.x integration notes
- `docs/microsoft-app-registration.md` — public client registration and `config/app.toml`
- `docs/VERIFICATION.md` — manual live-account verification checklist
- `docs/PROGRESS.md` — current status, API, and verification
- `docs/HISTORY.md` — archived phase/TDD log

Development follows TDD: non-trivial domain/application/infrastructure logic
gets failing tests first, then the smallest implementation that passes.

## Build

Linux packages (Arch):

```bash
sudo pacman -S --needed base-devel pkgconf clang cmake lld fontconfig \
  wayland libxkbcommon libx11 libxcb libxkbcommon-x11 libxcursor libxi
```

Ubuntu/Debian (the same set CI installs; add `squashfs-tools` when building
the AppImage locally):

```bash
sudo apt install -y build-essential pkg-config clang libclang-dev cmake lld \
  libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libx11-dev \
  libx11-xcb-dev libxcb1-dev libxcursor-dev libxi-dev \
  libfontconfig1-dev libfreetype-dev
```

```bash
cargo build
cargo run -p rundrive
```

Both Wayland and X11 are supported through CPUI.

## Updates

Packaged builds check the public GitHub release manifest at startup and show an
update entry in the sidebar and Settings when a newer version exists.
`Download and update` verifies the archive's SHA-256, replaces the running
binary, and restarts RunDrive. Both manifests are static JSON files served from
GitHub Releases, so checks need no GitHub account, token, or API quota:

- **Stable** follows `.../releases/latest/download/latest.json`.
- **Nightly** follows the rolling `nightly` pre-release at
  `.../releases/download/nightly/latest.json`.

Settings has an **Update channel** selector for Stable or Nightly. Saving a
channel switch clears the stale update and immediately checks the target
channel, so Nightly → Stable can install a lower version. Nightly builds inject
a version like `0.1.0-nightly.20261219.42`, which also determines the default
channel when no preference is saved.

Debug builds disable all update checks (including manual checks) unless
`RUNDRIVE_UPDATE_DEV=1` is set; that opt-in also accepts the runtime
`RUNDRIVE_UPDATE_MANIFEST=<url>` for local testing. Release builds ignore the
runtime manifest override; a compile-time `RUNDRIVE_UPDATE_MANIFEST` still
overrides the Stable manifest URL at build time.

## CI, packaging, and releases

GitHub Actions (`.github/workflows/`) supports Linux (x86_64 and aarch64;
Wayland and X11 are both supported through CPUI):

| Workflow | Trigger | What it does |
|---|---|---|
| `integrity.yml` | called by CI/release/nightly | packaging-script tests, `fmt --check`, CPUI dependency check, `clippy -- -D warnings`, `doc` with denied warnings, `test --workspace --all-targets` |
| `build.yml` | called by CI/release/nightly | Linux x86_64/aarch64 matrix; release builds package every format (Nightly calls it in archives-only mode) |
| `ci.yml` | every branch/PR | integrity and debug builds run in parallel |
| `release.yml` | `v*` tags | tag/version check + release builds/packaging + checksums + `latest.json` + GitHub Release + stable `rundrive-bin` AUR publish |
| `nightly.yml` | daily UTC 00:00 schedule / manual | rebuilds main when it has new commits, gates publishing on integrity, injects a nightly version, publishes rolling `nightly` Release + `latest.json`, and publishes `rundrive-nightly-bin` to AUR |

Release artifacts for both architectures:

- `rundrive-<target>.tar.gz` — portable archive (also used by in-app updates);
- `rundrive_<version>_<arch>.deb` — Debian/Ubuntu;
- `rundrive-<version>-1.<arch>.rpm` — Fedora/RHEL;
- `rundrive-<version>-1-<arch>.pkg.tar.zst` — Arch Linux;
- `rundrive-<version>-<arch>.AppImage` — AppImage;
- `SHA256SUMS`, `latest.json`, and SLSA build provenance.

Arch Linux users can install the Nightly package `rundrive-nightly-bin` from
the AUR. Nightly builds are published there automatically every day at UTC
00:00 after the rolling GitHub pre-release succeeds. Stable `rundrive-bin` AUR
publishing runs only for pushed `v*` tags (the `release.yml` workflow), never
from branch or Nightly builds.

Both AUR jobs use the repository secrets `AUR_USERNAME`, `AUR_EMAIL`,
`AUR_SSH_PRIVATE_KEY`, and `AUR_KNOWN_HOSTS`; they skip with a notice when
`AUR_SSH_PRIVATE_KEY` is empty. When a key is configured, `AUR_KNOWN_HOSTS` is
required and must pin the AUR SSH host key (for example the output of
`ssh-keyscan aur.archlinux.org`); publishing fails closed instead of scanning
the host at publish time. Nightly PKGBUILDs normalize the version for Arch
(`0.1.0.nightly.YYYYMMDD.RUN`) and use the versioned nightly tar.gz archives as
sources.

Nightly builds are rolling pre-releases at the fixed `nightly` tag. They contain
only the versioned x86_64/aarch64 tar.gz archives used by the in-app updater
(the current version, plus the previous version during the retention grace
period), `SHA256SUMS`, and `latest.json`.

Cut a release by bumping `[workspace.package] version` in `Cargo.toml`, running
`cargo update --workspace` to refresh the pinned workspace versions in
`Cargo.lock`, committing both files, and pushing a matching tag:

```bash
git tag v0.1.0
git push origin v0.1.0
```

Tarballs are named after the target triple, for example
`rundrive-x86_64-unknown-linux-gnu.tar.gz`, and contain the binary, a
`.desktop` file, the application icon, `INSTALL.txt`, `README.md`, and
`LICENSE`. Verify downloads with `SHA256SUMS` or:

```bash
gh attestation verify rundrive-x86_64-unknown-linux-gnu.tar.gz --repo bookshiyi/rundrive
```

The local equivalent of the gating checks:

```bash
python3 -m unittest discover -s .github/packaging/tests -v
cargo fmt --all --check
cargo check --workspace --all-targets --locked
cargo tree -i cpui --locked
! cargo tree -i gpui --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
RUSTDOCFLAGS='-D warnings' cargo doc --workspace --no-deps --locked
cargo test --workspace --all-targets --locked   # includes the crate-boundary tests
```

## Security

- Authorization Code + PKCE, system browser, loopback listener on `127.0.0.1`
  with redirect `http://localhost/callback`.
- Refresh tokens are stored only in Secret Service / the desktop secret portal.
- Access tokens are kept in memory.
- Microsoft Graph v1.0 only; no beta endpoints.
- Logs never include tokens, authorization codes, or pre-authenticated URLs.
  Debug logs for a live check can be enabled with `RUST_LOG` (for example
  `RUST_LOG=rundrive_application=debug,rundrive_infrastructure=debug`); the log
  file keeps 7 daily files under the XDG state/`logs` directory.
- In-app updates verify the SHA-256 digest from the static GitHub manifest over
  HTTPS; release signature verification is not integrated yet.

## License

MIT. See `LICENSE`.
