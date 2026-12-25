# RunDrive MVP — manual verification checklist

Use this after the automated suite passes. The automated tests do not need a Microsoft account; the live flow does.

## Prerequisites

- Linux desktop running Wayland or X11 (CPUI supports both).
- `xdg-desktop-portal` and a file-chooser portal backend (or zenity/kdialog where
  CPUI falls back to them).
- A Secret Service provider (GNOME Keyring, KWallet, etc.); RunDrive talks to it
  through `oo7`.
- On X11, `libXcursor` and `libXi` are required in addition to the X11/xcb
  libraries because winit's X11 backend loads them dynamically.
- A personal Microsoft account for the live flow. No Microsoft developer setup
  is required; the public client registration is compiled into the binary.

## Build and automated checks

```bash
cargo fmt --all --check
cargo check --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
RUSTDOCFLAGS='-D warnings' cargo doc --workspace --no-deps --locked
cargo test --workspace --all-targets --locked   # includes the crate-boundary tests
python3 -m unittest discover -s .github/packaging/tests -v
```

Expected: all pass. The Secret Service live test remains ignored unless explicitly run.

CPUI dependency checks:

```bash
cargo tree -i cpui --locked          # CPUI must be present
! cargo tree -i gpui --locked        # GPUI must be gone
```

## Tray smoke test (no Microsoft account needed)

The tray can be verified over D-Bus while the app is running:

```bash
./target/debug/rundrive >/tmp/rundrive.log 2>&1 &
pid=$!
sleep 4

name=$(busctl --user list --no-pager | awk -v pid="$pid" '$0 ~ "StatusNotifierItem-" pid "-" {print $1; exit}')
echo "$name"
gdbus introspect --session --dest "$name" --object-path /StatusNotifierItem | head
gdbus call --session --dest "$name" --object-path /StatusNotifierItem \
  --method org.kde.StatusNotifierItem.Activate 0 0

# observed D-Bus menu ids on 2026-12-25: 1=Show, 2=separator, 3=Quit
# (app-side item ids are "show" and "quit")
gdbus call --session --dest "$name" --object-path /MenuBar \
  --method com.canonical.dbusmenu.GetLayout -- 0 -1 "[]"

# click Quit
gdbus call --session --dest "$name" --object-path /MenuBar \
  --method com.canonical.dbusmenu.Event -- 3 clicked "<''>" 0
sleep 2
ps -p "$pid" >/dev/null && echo STILL_RUNNING || echo EXITED
```

Observed on 2026-12-14 (GPUI/ksni, Plasma 6 Wayland): the SNI name was
`org.kde.StatusNotifierItem-<pid>-1`, `Activate` returned `()`, process stayed
alive, and clicking the `Quit` menu item exited the process cleanly.

Observed on 2026-12-25 (CPUI/cpui-desktop, Plasma Wayland): the SNI registered
as `org.kde.StatusNotifierItem-<pid>-1` with title/id
`io.github.bookshiyi.rundrive`, tooltip `RunDrive`, and menu ids
1 = `Show RunDrive`, 2 = separator, 3 = `Quit`. Clicking Quit over D-Bus made
the process exit with status 0.

## Live flow

1. Start the app:
   ```bash
   cargo run -p rundrive
   ```
2. Click **Sign in with Microsoft**.
3. The system browser opens the Microsoft consent page. Sign in with a personal account and consent.
4. The browser returns to the loopback callback; the app shows the account name and drive quota.
5. Quit and restart the app. It should restore the session without a browser prompt (refresh token in Secret Service).
6. Browse:
   - open a folder by double-clicking;
   - use the breadcrumb and Up;
   - press Refresh;
   - load more than one page if the folder has enough items;
   - type in search to filter the current folder.
7. Download a small file:
   - select a file and choose Download;
   - pick a destination in the save dialog;
   - verify progress, completion, and that the final file exists;
   - verify no `.partial` file remains;
   - cancel another download mid-flight and verify the `.partial` is removed.
8. Download a large file (>10 MiB or at least several MiB) and verify streaming/progress.
9. Upload a small file (<10 MiB):
   - choose Upload;
   - pick one or more local files;
   - verify they appear in the current folder after refresh.
10. Upload a large file (>10 MiB):
    - verify it uses an upload session (run with
      `RUST_LOG=rundrive_application=debug,rundrive_infrastructure=debug` to see
      debug logs);
    - verify completion and the remote size.
11. Create a folder:
    - use New folder, enter a name, verify it appears.
12. Transfer panel:
    - pause/resume the queue;
    - cancel a running transfer;
    - retry a failed transfer (e.g. temporarily disconnect the network);
    - clear finished transfers.
13. Tray:
    - tray icon is visible;
    - **Show RunDrive** activates the existing window;
    - closing the window does not exit the process;
    - **Quit** exits cleanly.
14. Settings (click the bottom-left account/avatar; there is no sidebar Settings
    or Quit item):
    - theme switches;
    - Update channel has Stable / Nightly buttons; saving a channel switch marks
      settings dirty, clears stale update info, and immediately checks the target
      channel;
    - while an update check/install is in progress, channel buttons are disabled;
      a pending unsaved channel change does not affect installs or status text;
    - saving only the theme does not write an explicit `update_channel` key when
      the selection matches the build channel;
    - theme and update_channel persist after restart; no client-id information is
      shown in the GUI;
    - sign out returns to onboarding and removes the stored token;
    - about shows RunDrive, bookshiyi, MIT, and the non-affiliation notice.
15. In-app update (packaged release build only):
    - install an older `v*` release archive, launch it, and confirm the sidebar
      shows the newer version after the delayed startup check;
    - Settings → Updates shows the version, `View release notes` opens the tag
      page, and `Download and update` shows progress;
    - the app restarts into the new version and the update entry disappears;
    - as a non-root install, verify a read-only install location reports a clear
      permission message instead of replacing anything;
    - switch to Nightly and save: verify it checks the Nightly manifest and, when
      installed, restarts with a `-nightly.*` version; switch back to Stable and
      confirm the lower stable version is offered as `Switch and update`;
    - wait until a channel check is running, save a different channel only after
      the check ends (the UI blocks changing channels during an active update),
      and confirm results from the previous channel are discarded.
    - debug builds disable all update checks; set `RUNDRIVE_UPDATE_DEV=1` (and
      optionally `RUNDRIVE_UPDATE_MANIFEST=<url>`) to exercise checks locally.
16. Multi-format packages and AUR (release artifacts):
    - install the `.deb` on Debian/Ubuntu, `.rpm` on Fedora/RHEL, Arch
      `.pkg.tar.zst` or `rundrive-nightly-bin` from AUR, and run the AppImage
      with and without `APPIMAGE_EXTRACT_AND_RUN=1`;
    - verify the binary starts on Wayland and X11, desktop entry/icon are installed,
      and `xdg-desktop-portal` plus a portal backend are present;
    - confirm `latest.json` lists the two tar.gz assets with matching SHA-256 and
      both stable and Nightly channels reject a manifest from the wrong channel;
    - after a Nightly release, verify the rolling `nightly` manifest URL works,
      a new version is offered, and the previous versioned archive remains
      downloadable during the grace period.
## Expected limitations

- The OAuth loopback listener binds IPv4 (`127.0.0.1`) only. If the browser resolves `localhost` to `::1` and does not fall back to IPv4, the callback never arrives; dual-stack binding is intentionally out of scope for the MVP.
- Wayland compositors may only mark the window as demanding attention on tray “Show”; forced focus is not guaranteed (X11 focus behavior follows CPUI).
- Phase 1 is a remote browser with on-demand transfers. Phase 2 adds an
  independent sync engine; S0 (read-only mirror) is implemented but not started
  by the UI yet.
- Business/SharePoint, shared folders, multi-account, FUSE, and autostart are out of scope.
- If the app is sandboxed (Flatpak), Secret Service may need the portal backend; native builds are the primary target.

## Record results

Append the date, app commit/version, account type, and observed results to `docs/PROGRESS.md`. Do not paste tokens, authorization codes, or full download URLs.


## Sync S0 read-only rehearsal (opt-in, not yet automated)

Only run this after the user explicitly approves a real-account read-only test.

1. Create a dedicated empty directory, never `$HOME` or an existing populated
   folder; the engine writes `.rundrive-sync:root` there.
2. Sign in normally and note the drive root item id.
3. Call `AppServices::run_sync_once(root_id, sync_root)` once (future S0.5 UI
   will expose this); do not enable any background loop.
4. Verify the report shows only expected downloads/faults, the marker exists,
   and a second pass downloads nothing.
5. Edit a file locally; run again and confirm the original bytes are preserved
   under `.pre-sync-*` before the remote copy is written.
6. Delete a file remotely; run again and confirm the local file is **not**
   deleted (S0 records a tombstone only).
7. Never log file contents, tokens, authorization codes, or pre-signed URLs.
