# RunDrive

RunDrive is a Linux client that works with Microsoft OneDrive.

It is a Wayland-only desktop app for a single personal Microsoft account. The
MVP is a remote file browser with on-demand upload and download (not a full
sync client). Built with Rust, GPUI Kit, and Microsoft Graph v1.0.

RunDrive is an independent project by bookshiyi. It is not affiliated with or
endorsed by Microsoft.

## Status

The MVP is implemented: OAuth + Secret Service session persistence, Microsoft
Graph v1.0 browsing with pagination, on-demand download/upload (including
resumable upload sessions), transfer queue, onboarding, remote browser, transfer
panel, settings, and a StatusNotifierItem tray. The automated suite is green.
The user confirmed sign-in, browse, download/upload, large upload, create
folder, restart restore, and sign-out on Wayland.

No tagged release has been published yet; the release workflow and update
manifest are in place but have not been exercised against a real tag.

Project docs:

- `GOAL.md` — MVP definition of done
- `docs/PLAN.md` — architecture and API plan
- `docs/gpui-kit-integration.md` — GPUI Kit 0.13 / Wayland notes
- `docs/VERIFICATION.md` — manual live-account verification checklist
- `docs/microsoft-app-registration.md` — Entra app registration guide
- `docs/PROGRESS.md` — current status, API, and verification
- `docs/HISTORY.md` — archived phase/TDD log

Development follows TDD: non-trivial domain/application/infrastructure logic
gets failing tests first, then the smallest implementation that passes.

## Build

Linux packages (Arch):

```bash
sudo pacman -S --needed base-devel pkgconf clang cmake lld fontconfig \
  wayland libxkbcommon vulkan-icd-loader
```

Ubuntu/Debian (the same set CI installs):

```bash
sudo apt install -y build-essential pkg-config clang libclang-dev cmake lld \
  libwayland-dev libxkbcommon-dev libfontconfig1-dev libfreetype-dev \
  libvulkan-dev
```

```bash
cargo build
cargo run -p rundrive
```

X11 is not supported and is not compiled in.

## Updates

Packaged builds check the public GitHub release manifest at startup and show an
update entry in the sidebar and Settings when a newer version exists.
`Download and update` verifies the archive's SHA-256, replaces the running
binary, and restarts RunDrive. The check uses the static
`.../releases/latest/download/latest.json` URL, so it needs no GitHub account,
token, or API quota.

Development builds skip automatic checks; set `RUNDRIVE_UPDATE_DEV=1` and
optionally `RUNDRIVE_UPDATE_MANIFEST=<url>` to exercise the flow locally.

## CI, packaging, and releases

GitHub Actions (`.github/workflows/`) treats Linux/Wayland as the only gating
platform:

| Workflow | Trigger | What it does |
|---|---|---|
| `integrity.yml` | called by CI/release | `fmt --check`, Wayland-only feature check, `clippy -D warnings`, `doc` with denied warnings, `test --workspace --all-targets` |
| `build.yml` | called by CI/release | multi-platform matrix: Linux x86_64/aarch64 gating, Windows/macOS experimental; release builds produce `rundrive-<target>.tar.gz` |
| `ci.yml` | every branch/PR | integrity + multi-platform debug build |
| `release.yml` | `v*` tags | integrity + tag/version check + release build/packaging + checksums + `latest.json` + GitHub Release |

Windows and macOS are compile-only smoke jobs for now: they live in the same
`build.yml` matrix with `experimental: true`, so a failure there is reported but
never gates a merge or a release.

Cut a release by bumping `[workspace.package] version` in `Cargo.toml` and
pushing a matching tag:

```bash
git tag v0.1.0
git push origin v0.1.0
```

Archives are named after the target triple, for example
`rundrive-x86_64-unknown-linux-gnu.tar.gz`, and contain the binary, a
`.desktop` file, `INSTALL.txt`, `README.md`, and `LICENSE`. The release also
carries `SHA256SUMS`, `latest.json`, and SLSA build provenance:

```bash
gh attestation verify rundrive-x86_64-unknown-linux-gnu.tar.gz --repo bookshiyi/rundrive
```

The local equivalent of the gating checks:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
RUSTDOCFLAGS='-D warnings' cargo doc --workspace --no-deps --locked
cargo test --workspace --all-targets --locked   # includes the crate-boundary tests
```

## Microsoft app registration

RunDrive is a desktop public client and never uses a client secret.

1. Register a public client in Microsoft Entra with supported account type
   **Personal Microsoft accounts only**.
2. Add a redirect URI of type **Mobile and desktop applications**:
   `http://localhost/callback` (the path must match; Entra ignores the port).
3. Use the least-privilege delegated scopes
   `Files.ReadWrite offline_access User.Read`.
4. Put the application (client) id in `~/.config/rundrive/config.toml`:

   ```toml
   client_id = "your-public-client-id"
   tenant = "consumers"
   ```

   or set `RUNDRIVE_CLIENT_ID=your-public-client-id`.

No client id is baked into this repository yet, so the app launches and shows a
generic sign-in configuration message instead of starting the browser until one
is supplied. The GUI never displays client-id details.

## Security

- Authorization Code + PKCE, system browser, loopback listener on `127.0.0.1`
  with redirect `http://localhost/callback`.
- Refresh tokens are stored only in Secret Service / the desktop secret portal.
- Access tokens are kept in memory.
- Microsoft Graph v1.0 only; no beta endpoints.
- Logs never include tokens, authorization codes, or pre-authenticated URLs.

## License

MIT. See `LICENSE`.
