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
panel, settings, and a StatusNotifierItem tray. Automated verification is green
(250 tests). The user confirmed sign-in, browse, download/upload, large upload,
create folder, restart restore, and sign-out on Wayland.

Project docs:

- `GOAL.md` — MVP definition of done
- `docs/PLAN.md` — architecture and API plan
- `docs/gpui-kit-integration.md` — GPUI Kit 0.13 / Wayland notes
- `docs/UI_TASKS.md` — UI phases and acceptance criteria
- `docs/VERIFICATION.md` — manual live-account verification checklist
- `docs/microsoft-app-registration.md` — Entra app registration guide
- `docs/PROGRESS.md` — implementation and TDD log

Development follows TDD: non-trivial domain/application/infrastructure logic
gets failing tests first, then the smallest implementation that passes.

## Build

Linux packages (Arch):

```bash
sudo pacman -S --needed base-devel pkgconf fontconfig wayland libxkbcommon \
  vulkan-icd-loader
```

Ubuntu/Debian:

```bash
sudo apt install -y build-essential pkg-config libfontconfig-dev \
  libwayland-dev libxkbcommon-dev libvulkan1
```

```bash
cargo build
cargo run -p rundrive
```

X11 is not supported and is not compiled in.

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
