# CPUI 0.4.3 integration notes

Status: Phase 0A verified integration notes.
Scope: `cpui 0.4.3`, `cpui-desktop 0.4.3`, `cpui-test 0.4.3` on Linux (Wayland and X11).

These notes come from the vendored crate sources in the Cargo registry after
`cargo fetch`, plus a temporary probe project at `/tmp/opencode/cpui-probe`.
Nothing in this phase depends on guessing API names.

Verification split used below:

- **[V]** verified by compiling/running the probe (`cpui-probe`, Rust 1.100.1,
  10 `cpui-test` tests passed, `cargo check` and `cargo build` passed).
- **[R]** read from the 0.4.3 crate sources/docs; not exercised on a live display.

The probe's GUI binary was type-checked and built, but not launched against a
display server. Tray runtime behavior and real portal dialogs remain manual
verification items (see "Open gaps / risks").

---

## 1. Cargo setup, MSRV, Linux dependencies, runtimes

### Cargo dependencies [V]

The probe compiled with exactly:

```toml
[dependencies]
cpui = "0.4.3"
cpui-desktop = "0.4.3"

[dev-dependencies]
cpui-test = "0.4.3"
```

- `cpui` has `default = []`. No default features are required for RunDrive.
  PNG decoding (`Bitmap::from_png`) is always built in. Optional features:
  - `jpeg` (`Bitmap::from_jpeg`, pulls `zune-jpeg`)
  - `webp` (`Bitmap::from_webp`, pulls `image-webp`)
  - `word-break` (Thai/Lao/Khmer/Myanmar dictionary breaking, ~1.1 MB)
  - `i18n` (Fluent translations; not needed for the current English UI)
  - `png = []` is a no-op kept for compatibility (PNG is always available)
- `cpui-desktop` has no features. `cpui-test` has no features.
- `cpui` depends on `cpui-icons = 0.4.3` with `default-features = false`,
  `cpui-render = 0.4.3`, `accesskit = 0.25`, `accesskit_winit = 0.34.3`
  (default features: `accesskit_unix`, `async-io`, `rwh_06`, `winit/x11`,
  `winit/wayland`), `winit = 0.30.13`, `wayland-backend = 0.3.17` with
  `client_system`, `wayland-client = 31`, `wayland-protocols = 0.32`,
  `x11rb = 0.13.2` (`dl-libxcb`), `zed-xim = 0.4.0-zed`, `encoding_rs`,
  `icu_segmenter = 2`, `sys-locale`, `unicode-bidi`, `unicode-segmentation`.
- `cpui-desktop` on Linux adds `zbus = 5.19` with `async-io`,
  `async-channel = 2`, `futures-lite = 2`, `x11rb` with `xkb`, `libc`.
- `cpui-test` adds only `cpui` and `cpui-render` (dev-only), and embeds
  Inter/Geist Mono fonts under OFL-1.1.

### MSRV

- `cpui`, `cpui-desktop`, `cpui-test`, `cpui-render`, `cpui-icons` all declare
  `rust-version = "1.89"` and `edition = "2024"`.
- The workspace's `rust-version = "1.100"` and Rust 1.100.1 already satisfy
  that. No MSRV change is needed.

### Linux build/runtime dependencies [V compile; R packaging details]

The probe compiled on Arch Linux with `pkg-config`, `wayland-client` 1.26.0,
`xkbcommon` 1.13.3, `x11` 1.8.14 and fontconfig present.

- Build time:
  - `yeslogic-fontconfig-sys` (via `cpui-render`) calls
    `pkg_config::find_library("fontconfig").unwrap()` in `build.rs`; `pkg-config`
    and the fontconfig `.pc`/headers are required to compile.
  - `wayland-backend` uses the `client_system` feature; the existing workflow
    dev packages (`libwayland-dev`, `libxkbcommon-dev`, `libxkbcommon-x11-dev`,
    `libx11-dev`, `libx11-xcb-dev`, `libxcb1-dev`, `libfontconfig1-dev`,
    `libfreetype-dev`) match what was present for the probe.
- Runtime:
  - CPUI is a CPU/software renderer; the probe dependency tree contains no
    Vulkan crate or Vulkan requirement.
  - `cpui` supports both Wayland and X11 via winit; X11 uses `x11rb` and
    `softbuffer` (`dl-libxcb`), Wayland uses `wayland-client`/`wayland-protocols`.
  - Linux file dialogs use `xdg-desktop-portal` over D-Bus (hand-rolled D-Bus in
    `cpui`, not `ashpd`), falling back to `zenity` or `kdialog`; if none work the
    dialog reports `FileDialogOutcome::Unavailable`.
  - Desktop appearance/text settings use the portal on Wayland and XSETTINGS on
    X11.
  - The `.github/packaging/metadata.py` runtime deps (libwayland, libx11,
    libx11-xcb, libxcb, libXcursor, libXi, libxkbcommon, libxkbcommon-x11,
    fontconfig, freetype, xdg-desktop-portal) cover CPUI/winit's observed needs:
    winit's X11 backend also dlopens `libXcursor.so.1` and `libXi.so.6`.
    `xdg-desktop-portal-gtk` / `-kde` remain optdepends.
- Licenses: `cpui`, `cpui-desktop`, `cpui-notify` are Apache-2.0.
  `cpui-test` is Apache-2.0 AND OFL-1.1 (test fonts only). Packages currently
  ship the project `LICENSE` only; the separate third-party notice file was
  removed on 2026-12-25 per follow-up request, so CPUI's Apache-2.0
  redistribution/NOTICE obligations should be reviewed before release.

### zbus / async runtime interaction [V from probe graph and current workspace]

Phase 0 probe observations (`cargo tree -e features -i zbus`, `-i accesskit_unix`):

- CPUI pulled `zbus 5.19.0` with the **`async-io`** feature from two places:
  - `cpui-desktop` (direct `zbus` dependency, features `["async-io"]`);
  - `accesskit_unix` (via `accesskit_winit` default `async-io` feature).
- The probe graph contained **no** `ashpd`, **no** `tokio` (as a CPUI
  dependency), and **no** `async-std`. CPUI does not require a Tokio runtime
  inside its event loop.
- RunDrive already pins `oo7 = { default-features = false, features = ["async-std", "native_crypto"] }`.
  `oo7`'s `async-std` feature enables `zbus/default-rt` (async-io) and
  `ashpd/async-io`; CPUI also stays on async-io. This is compatible.
- **Do not** enable `oo7`'s `tokio` feature (or `accesskit_winit`'s `tokio`
  feature) while both `oo7/async-std` and CPUI's `accesskit_winit/async-io`
  are present: that mixes `zbus`/`ashpd` runtimes. Keep `oo7` on `async-std`.
  CPUI itself always uses accesskit's async-io path and has no feature switch
  to disable it.
- `cpui-desktop`'s tray uses `zbus::block_on` for setup and spawns its own
  `cpui-tray` thread with `zbus::block_on`; it does not consume RunDrive's
  Tokio runtime.

Verified current workspace facts (2026-12-25 review, `cargo tree -e features -i
zbus@5.19.0`, `-i zbus@6.6.0`, `-i ashpd`):

- CPUI/accesskit/cpui-desktop still resolve `zbus 5.19.0` with **`async-io`**
  enabled (via `cpui`, `cpui-desktop`, and `accesskit_unix`).
- RunDrive's `oo7` stack resolves `ashpd 0.14.3` and `zbus 6.6.0`, also on the
  **`async-io`** path (`oo7/async-std` → `zbus/default-rt` and
  `ashpd/async-io`); no `tokio` zbus/ashpd runtime feature is enabled.
- Cargo can carry both zbus major versions in one graph because neither enables
  a conflicting Tokio runtime; there is no tokio feature conflict. The combined
  workspace builds and the automated test suite pass with this graph. Keep
  `oo7` on `async-std` and do not enable `oo7`/`accesskit` `tokio` features.

---

## 2. `cpui::App`, `Options`, `run`/`run_in_background`, windows

### `App` trait (exact, `src/app.rs`) [R + V]

```rust
pub trait App: 'static {
    /// Required: declare this frame's interface.
    fn ui(&mut self, ui: &mut Ui<'_>);

    /// Optional: paint `Ui::custom_area` tags. Default is empty.
    fn paint(&mut self, tag: u32, frame: &mut Frame<'_>, rect: Rect) {}

    /// Optional: called when the user closes a window; `false` keeps it open.
    /// Default returns true.
    fn close_requested(&mut self, window: Window) -> bool { true }

    /// Optional: runs at start, on every Waker wake, and after a window closes,
    /// before any window draws, and also while no window is open.
    /// Default quits when no window is open.
    fn update(&mut self, app: &mut AppControl<'_>) {
        if app.windows().is_empty() {
            app.quit();
        }
    }
}
```

There is no `init`/`on_start` method: do startup work in the first `update`
(where `AppControl` and `app.waker()` are available). `ui` is the only required
method.

### `Options` (exact builder + defaults) [R + V]

```rust
pub struct Options {
    pub title: String,                 // default "CPUI"
    pub size: (f32, f32),              // default (800.0, 600.0)
    pub position: Option<(f32, f32)>,
    pub centered: bool,
    pub min_size: Option<(f32, f32)>,
    pub max_size: Option<(f32, f32)>,
    pub resizable: bool,               // default true
    pub fullscreen: bool,
    pub maximized: bool,
    pub always_on_top: bool,
    pub decorations: bool,             // default true
    pub transparent: bool,
    pub click_through: bool,
    pub focused: bool,                 // default true
    pub visible: bool,                 // default true
    pub skip_taskbar: bool,
    pub parent: Option<Window>,
    pub integrated_title_bar: bool,
    pub icon: Option<Bitmap>,
    pub app_id: Option<String>,
    pub appearance: Appearance,        // default Appearance::System
    pub text_scale: TextScale,         // default TextScale::System
    pub themes: (Theme, Theme),        // default (Theme::light(), Theme::dark())
    pub fonts: FontSet,
    pub keymap: Keymap,
    pub locale: Locale,                // default Locale::en()
    pub zoom: f32,                     // default 1.0
}
```

Builders used by the probe (compile-verified):
`Options::new(title)`, `.size(w, h)`, `.min_size(w, h)`, `.max_size(w, h)`,
`.resizable(bool)`, `.fullscreen(bool)`, `.maximized(bool)`,
`.always_on_top(bool)`, `.decorations(bool)`, `.transparent(bool)`,
`.click_through(bool)`, `.focused(bool)`, `.visible(bool)`,
`.skip_taskbar(bool)`, `.parent(Window)`, `.integrated_title_bar(bool)`,
`.app_id(id)`, `.icon(Bitmap)`, `.appearance(Appearance)`,
`.text_scale(TextScale)`, `.theme(Theme)`, `.themes(light, dark)`,
`.keymap(Keymap)`, `.locale(Locale)`, `.zoom(f32)`, `.font(FontSpec)`,
`.mono_font(FontSpec)`, `.fonts(FontSet)`, `.position(x, y)`, `.centered()`.

Important: `app_id` is taken from the **initial** options and shared by all
windows; per-window `open_window` options only change window-level settings
(title/size/decorations/etc.). Theme/appearance/fonts/keymap/locale are shared
across windows too.

### Entry points [V compile]

```rust
pub fn run(options: Options, app: impl App) -> Result<(), Error>;
pub fn run_in_background(options: Options, app: impl App) -> Result<(), Error>; // not Android/iOS/wasm
```

- `run`: creates and shows the main window `Window::MAIN`, then enters the
  event loop.
- `run_in_background`: creates **no window**; runs `update` once at startup.
  With the default `update`, it quits immediately (no windows). Use this for a
  tray-first app, override `update`, and open `Window::MAIN` yourself when
  needed.
- `cpui::Error` is a `Display + Error` wrapper around the event
  loop/window/renderer failure string.

### Window identity and `Ui` window methods [R + V]

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Window(/* private */);

impl Window {
    pub const MAIN: Window;
    pub fn named(key: impl Hash) -> Window;
}
```

On `Ui<'_>`:
- `ui.window() -> Window`
- `ui.open_window(window: Window, options: Options)` — opens after this frame;
  if already open, raises and shows it if hidden.
- `ui.close_window()` — closes this window without asking `close_requested`.
- `ui.request_close()` — asks `close_requested` first (like the system close
  button).
- `ui.hide_window()` — ignored on Wayland once shown.
- `ui.is_window_open(window) -> bool`
- `ui.focus_window()` — focus this window; on Wayland asks for attention
  instead unless an activation token is used.
- `ui.focus_window()` / `ui.request_attention(Attention::Informational|Critical)`
- `ui.set_title(impl Display)`
- `ui.window_size() -> (f32, f32)`, `ui.window_focused() -> bool`,
  `ui.window_maximized() -> bool`, `ui.set_window_size(w,h)`,
  `ui.set_window_position(x,y)`, `ui.minimize_window()`,
  `ui.set_window_maximized(bool)`, `ui.set_decorations(bool)`,
  `ui.set_click_through(bool)`, `ui.set_fullscreen(bool)`.
- `HasWindowHandle` / `HasDisplayHandle` are implemented for `Ui<'_>`.

### `AppControl<'_>` (exact, usable in `update`) [R + V]

```rust
impl<'a> AppControl<'a> {
    pub fn windows(&self) -> &[Window];
    pub fn is_window_visible(&self, window: Window) -> bool;
    pub fn is_window_minimized(&self, window: Window) -> bool;
    pub fn reopened(&self) -> bool; // macOS Dock reopen; false elsewhere
    pub fn open_window(&mut self, window: Window, options: Options);
    pub fn close_window(&mut self, window: Window);       // no close_requested
    pub fn request_close(&mut self, window: Window);      // asks close_requested
    pub fn hide_window(&mut self, window: Window);
    pub fn show_window(&mut self, window: Window);
    pub fn focus_window(&mut self, window: Window);
    pub fn focus_window_with_token(&mut self, window: Window, token: Option<&str>);
    pub fn minimize_window(&mut self, window: Window);
    pub fn quit(&mut self);
    pub fn waker(&self) -> Waker;
}
```

`AppControl` is `Send + Sync` as a frame-scoped borrow. Requests are carried
out after `update` returns. `AppControl::open_window` on an already-open window
raises/focuses it instead of creating a duplicate.

### Close / quit lifecycle (important for tray apps) [R]

- System window close button: `CloseRequested` → `App::close_requested(window)`
  (and child windows over it first). If `true`, the window is removed and
  `App::update` is then called automatically.
- `App::close_requested` is **not** called for `app.quit()` / `ui.quit()` /
  `Ui::close_window()` / `AppControl::close_window()`; quit exits the event loop
  directly and drops windows.
- `quit_requested` (macOS Quit / Dock) asks `close_requested` for every open
  window and exits only if all agree.
- After the last window closes, default `update` quits. A tray app overrides
  `update` to keep running when no window is open and calls `app.quit()` only
  for explicit Quit / when no tray is available.
- `hide_window` is ignored on Wayland once the window has shown
  (`platform::can_hide` returns false for Wayland). Therefore a tray app that
  must work on both Wayland and X11 should **close** the main window on close
  request and **reopen** it from the tray, rather than hiding it. State lives in
  `App`, so it survives the window being closed/reopened; per-window scroll/focus
  state is lost.
- On Wayland `focus_window` asks for attention instead of raising unless a
  compositor-accepted activation token is supplied. For a reopened window,
  `open_window(Window::MAIN, options)` creates and shows/focuses it; use
  `focus_window_with_token` only with `cpui_desktop::Activation::activation_token()`.

Proven tray lifecycle shape (type-checked in probe; source-read semantics):

```rust
impl App for RunDriveApp {
    fn ui(&mut self, ui: &mut Ui<'_>) { /* draw active screen from UiState */ }

    fn close_requested(&mut self, _window: Window) -> bool {
        true // allow the window to close; update decides whether the app quits
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        // 1. create tray once, on the UI thread, in update (not in ui)
        if !self.tray_tried {
            self.tray_tried = true;
            match Tray::new(APP_ID, &app_icon()) {
                Ok(tray) => {
                    tray.wake_with(app.waker());
                    tray.set_tooltip("RunDrive");
                    tray.set_menu(&self.tray_menu());
                    self.tray = Some(tray);
                }
                Err(error) => {
                    tracing::warn!(%error, "tray unavailable");
                    // fallback: no tray => normal last-window-closed quit
                    app.open_window(Window::MAIN, self.main_window_options());
                }
            }
        }

        // 2. drain tray events (collect first: events() borrows the tray)
        let events: Vec<_> = self.tray.iter().flat_map(Tray::events).collect();
        for event in events {
            match event {
                TrayEvent::Clicked => self.show_or_open_main(app),
                TrayEvent::Menu(id) if id == "show" => self.show_or_open_main(app),
                TrayEvent::Menu(id) if id == "quit" => { app.quit(); return; }
                _ => {}
            }
        }

        // 3. quit policy
        if self.tray.is_none() && app.windows().is_empty() {
            app.quit();
        }
    }
}

fn show_or_open_main(&self, app: &mut AppControl<'_>) {
    if app.windows().contains(&Window::MAIN) {
        app.focus_window(Window::MAIN); // shows if hidden, raises on X11; attention on Wayland
    } else {
        app.open_window(Window::MAIN, self.main_window_options());
    }
}
```

---

## 3. `Waker` and draining background results [V compile + R]

```rust
#[derive(Clone)]
pub struct Waker(/* Arc<dyn Fn() + Send + Sync> */);

impl Waker {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Waker;
    pub fn wake(&self);
}
```

- `ui.waker()` and `app.waker()` return the same runtime waker (a winit event
  loop proxy). It is `Clone + Send + Sync`; call `wake()` from Tokio tasks or
  any background thread.
- `wake()` posts an `Event::Wake`; the runner runs `App::update` and then
  redraws all open windows. Coalescing of multiple wakes is safe.
- Store/drain results with `std::sync::mpsc`, `tokio::sync::mpsc::unbounded_channel`,
  or `async_channel` and `try_iter`/`try_recv` on the UI thread. `std::sync::mpsc`
  was compile/test-verified; `tokio::sync::mpsc::UnboundedReceiver::try_recv`
  works without a Tokio runtime inside CPUI.
- Pattern [V, harness simulation verified]:
  ```rust
  fn ui(&mut self, ui: &mut Ui<'_>) {
      // Drain before reading state/drawing. Safe in `ui` because ui may be called
      // more than once per frame while CPUI settles, but try_iter empties once.
      for action in self.rx.try_iter() {
          self.state.apply(action);
      }
      // draw from self.state
  }
  fn update(&mut self, app: &mut AppControl<'_>) {
      // Also drain/handle window-level results here if no window is open.
      // A wake runs update before redraw; drain is idempotent.
  }
  ```
  In the probe, a channel result was delivered to `ui` and applied via
  `harness.frame()` (the harness does not invoke `update`).
- **Gotcha:** `cpui-test`'s `Harness` constructs its `Context` with a no-op
  `Waker::new(|| {})` (`Context::new`), so `ui.waker()` in a test does nothing;
  tests must mutate `harness.app`/`harness.ctx` and call `harness.frame()` or
  deliver channel results before `frame()`.
- Do not call a `Waker` before the event loop has started; obtain it in
  `update` (stored from `app.waker()`) or during `ui`.
- `ui.request_repaint_after(Duration)` / `ui.request_repaint()` exist for timed
  or immediate redraws; spinner/progress indeterminate already request repaint
  every frame. `ui.progress(None)` is the indeterminate bar; `ui.progress(Some(fraction))`
  is determinate.

---

## 4. Basic `Ui`, state, accessibility, theme, URL, icons [V compile; R details]

### Immediate-mode basics [V]

```rust
ui.container(Style::column().p(24).gap(12)).children(|ui| {
    ui.heading("RunDrive");
    if ui.button("Save").primary().clicked() { /* mutate state */ }
    ui.text(format_args!("Count {}", self.count)).muted().text_sm();
    ui.text_input(&mut self.query).placeholder("Search").icon(IconName::Search);
});
```

- Common `Ui` methods: `ui.column()`, `ui.row()`, `ui.container(Style)`,
  `ui.scroll()`, `ui.spacer()`, `ui.separator()`, `ui.text(impl Display)`,
  `ui.heading(impl Display)`, `ui.title(impl Display)`, `ui.button(impl Display)`,
  `ui.icon(IconName)`, `ui.checkbox(&mut bool, label)`,
  `ui.switch(&mut bool, label)`, `ui.select(&mut V, &[(V, label)])`,
  `ui.radio`, `ui.tabs`, `ui.sidebar_item`, `ui.breadcrumb()`, `ui.field(label)`,
  `ui.form()`, `ui.empty(title)`, `ui.alert(text)`, `ui.badge(text)`,
  `ui.spinner()`, `ui.progress(fraction: impl Into<Option<f64>>)`,
  `ui.scroll_into_view(&response)`.
- Containers use `.children(|ui| ...)` / `.children_with_response(|ui| ...)`.
  Styling chains on `Style`/`Container`/`Element`: `.w_fill()`, `.h_fill()`,
  `.fill()`, `.w(..)`, `.h(..)`, `.p(..)`, `.px(..)`, `.py(..)`, `.gap(..)`,
  `.bg(color)`, `.bg_surface()`, `.bg_muted()`, `.rounded(..)`,
  `.border(1, color)`, `.items_center()`, `.justify_between()`, `.center()`,
  `.muted()`, `.text_sm()`, `.font_bold()`, `.font_semibold()`, `.truncate()`,
  `.tooltip(text)`, `.disabled(bool)`, `.when(cond, f)`, `.when_some(opt, f)`.
- `ui.theme() -> Theme` (Copy) gives current palette (`background`, `foreground`,
  `muted_foreground`, `border`, `accent`, `danger`, `success`, `warning`,
  `radius`, `spacing`, `row_height`, etc.). `ui.with_theme(theme, |ui| ...)`
  scopes a theme.
- Keyed lists: `ui.key(key, |ui| ...)`. Dynamic lists without keys can reuse
  widget state incorrectly.
- `Ui` exposes `ui.input() -> &Input` for raw key/text input (e.g.
  `ui.key_pressed(Key::Escape)`, `ui.take_key(Key::Enter)`,
  `ui.shortcut_pressed(Shortcut::command('f'))`).
- `Ui::custom_area` + `App::paint` exist for custom painting; RunDrive should
  not need them for normal views.

### Accessibility naming (used by `cpui-test`) [R + V]

- `ui.text("...")` → `accesskit::Role::Label` named by its words;
  `ui.heading`/`title` → `Role::Heading`.
- `ui.button("Save")` → `Role::Button` named "Save".
- `ui.field("Name").children(|ui| ui.text_input(&mut s))` names the
  `Role::TextInput` "Name" and clicking the label focuses the control.
  Standalone inputs need `.aria_label("...")`.
- `Element` builders: `.aria_label(impl Display)`, `.aria_description(impl Display)`,
  `.aria_role(accesskit::Role)`, `.aria_value(impl Display)`,
  `.aria_range(value, min, max)`.
- Dialog title names the `Role::Dialog`; alert title likewise. Toast title is a
  `Role::Status` with live region (Assertive for danger, Polite otherwise) and
  label/description.
- Table is `Role::Table`; rows are `Role::Row` with selected state; cells are
  normal labels/controls; sortable headers are `Role::ColumnHeader`.

### Theme / appearance [R + V]

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Appearance { #[default] System, Light, Dark }
```

- `Options::new("RunDrive").appearance(Appearance::System)` sets the initial
  mode for all windows. `Options::themes(Theme::light(), Theme::dark())` sets
  both palettes; `Options::theme(theme)` sets one for both.
- Runtime (every frame, or when the choice changes):
  - `ui.set_themes(light, dark)` — immediate, both palettes.
  - `ui.set_appearance(appearance)` — immediate, effective for all windows;
    Runner mirrors style changes to every window and updates the window title
    bar theme.
  - `ui.set_theme(theme)` — sets **both** light and dark to the same theme
    (use `set_themes` + `set_appearance` for Light/Dark/System).
  - `ui.set_text_scale(TextScale)`, `ui.set_zoom(f32)`, `ui.set_theme`.
- Following system appearance: `Options::appearance(Appearance::System)` is
  default and `Context` reads system dark from the platform portal/XSETTINGS
  on Linux (`platform::watch_appearance` posts `Event::Settings`, which updates
  every view's `system_dark` and redraws). You do **not** need to poll; just set
  `Appearance::System` and use `Theme::light()/Theme::dark()`.
- Built-in `Theme::light()` / `Theme::dark()` are complete; customize with
  `.with_accent(Color)`, `.with_base_color(BaseColor)`, `.with_font_size(..)`,
  `.with_radius(..)`, `.compact()`, or struct update `Theme { ..Theme::light() }`.
- RunDrive `ThemeChoice` maps directly: `System -> Appearance::System`,
  `Light -> Appearance::Light`, `Dark -> Appearance::Dark`. Store the choice in
  `UiState`; call `ui.set_appearance(...)` on each frame (or when changed).
  Apply the initial choice through `Options::appearance`.

### Opening external URLs (release notes) [R: API absent; fallback recommendation]

- **No `open_url`/`open_uri` API exists in `cpui 0.4.3` or `cpui-desktop 0.4.3`**
  (searched crate sources; CPUI has copy-to-clipboard and drag-out but no URL
  opener). At Phase 0, RunDrive called `cx.open_url(&url)` (GPUI-only; now
  removed in favor of `open::that_detached`).
- Fallback: keep using the workspace's existing `open` crate:
  `open::that_detached(url)` (also used in
  `crates/infrastructure/src/auth/oauth.rs`;
  workspace pins `open = "5.3.2"`, lock has 5.4.5). It shells out to the desktop
  opener (`xdg-open` on Linux). Alternative if avoiding the dep:
  `std::process::Command::new("xdg-open").arg(url).spawn()`. Map errors to the
  existing UI error/notification path. This fallback was not compiled in the
  probe; it is already a workspace dependency.

### Icons and assets [V compile; R inventory]

- `cpui::IconName` re-exports `cpui_icons::IconName` (Apache-2.0, 24×24 stroke
  geometry, no font/asset files). `IconName::ALL` lists all icons;
  `IconName::category() -> IconCategory` groups them.
- Widgets accept `impl Into<IconSource>`:
  ```rust
  pub enum IconSource { Named(IconName), Bitmap(Bitmap) }
  ```
  `IconName` and `&Bitmap` convert into it.
- `ui.icon(IconName) -> Element<Icon>` with `.size(impl Length)`,
  `.text_color(Color)`, `.tooltip(..)`.
- Useful RunDrive icon names present in 0.4.3:
  - files: `Folder`, `FolderOpen`, `FolderPlus`, `File`, `FileText`,
    `FileImage`, `FileArchive`, `FileCode`, `FileAudio`, `FileVideo`, `Files`;
  - actions/transfers: `Upload`, `UploadLine`, `Download`, `DownloadLine`,
    `Refresh`, `Sync`, `Search`, `Settings`, `LogOut`, `LogIn`, `Plus`,
    `Minus`, `Close`, `Trash`, `Pause`, `Play`, `Stop`, `RotateCcw`,
    `ExternalLink`, `Copy`, `More`, `Sidebar`, `SidebarCollapsed`, `ChevronLeft`,
    `ChevronRight`, `ChevronDown`, `ChevronUp`, `ArrowLeft`, `ArrowRight`,
    `ArrowUp`, `ArrowDown`;
  - status: `Info`, `Success`, `Warning`, `Error`, `Help`, `Loader`, `Clock`;
  - account/places: `User`, `Users`, `Lock`, `Shield`, `Globe`, `Home`, `Cloud`,
    `Sun`, `Moon`.
  (GPUI Kit names such as `CircleAlert`, `FolderClosed` must be remapped.)
- `Bitmap`:
  - `Bitmap::from_rgba(width: u32, height: u32, rgba: impl Into<Arc<[u8]>>) -> Option<Bitmap>`
  - `Bitmap::from_png(bytes: &[u8]) -> Result<Bitmap, ImageError>` (always built in)
  - `Bitmap::from_jpeg` / `from_webp` require `jpeg` / `webp` features
  - `bitmap.size() -> (u32, u32)`
  - Used for `Options::icon`, `Tray::new`, `IconSource::Bitmap`, `ui.image`.
- CPUI has **no SVG runtime loader**. `cpui-icons` can write SVG text
  (`IconName::to_svg`) but CPUI draws named icons natively as strokes. For a
  custom app icon, embed rasterized RGBA/PNG and build `Bitmap`; there is no
  arbitrary custom stroke icon registration. The existing `rundrive.png` asset
  can be embedded with `Bitmap::from_png(include_bytes!(...))` or decoded at
  startup; the probe's test app generated a 64×64 RGBA bitmap for the tray.
- `cpui-test` bundles Inter/Geist Mono fonts for tests; production CPUI uses
  platform fonts unless `Options::font(s)` embeds custom ones (CJK fallback
  relies on system fonts by default).

---

## 5. `FileDialog` [V compile + harness result simulation; R Linux behavior]

Exact API:

```rust
#[non_exhaustive]
pub enum FileDialogKind { OpenFile, OpenFiles, OpenFolder, SaveFile }

#[non_exhaustive]
pub struct FileFilter { pub name: String, pub extensions: Vec<String> }

#[non_exhaustive]
pub struct FileDialog {
    pub kind: FileDialogKind,
    pub title: Option<String>,
    pub directory: Option<PathBuf>,
    pub file_name: Option<String>,
    pub filters: Vec<FileFilter>,
}

impl FileDialog {
    pub fn open_file() -> FileDialog;
    pub fn open_files() -> FileDialog;
    pub fn open_folder() -> FileDialog;
    pub fn save_file() -> FileDialog;
    pub fn title(self, title: impl Into<String>) -> FileDialog;
    pub fn directory(self, directory: impl Into<PathBuf>) -> FileDialog;
    pub fn file_name(self, name: impl Into<String>) -> FileDialog;
    pub fn filter(self, name: impl Into<String>, extensions: &[&str]) -> FileDialog;
}

#[non_exhaustive]
pub enum FileDialogOutcome<'a> {
    Chosen(&'a [PathBuf]),
    Cancelled,
    Unavailable,
}

impl Ui<'_> {
    pub fn show_file_dialog(&mut self, key: impl Hash, dialog: FileDialog);
    pub fn file_dialog_result(&self, key: impl Hash) -> Option<&[PathBuf]>;
    pub fn file_dialog_outcome(&self, key: impl Hash) -> Option<FileDialogOutcome<'_>>;
}
```

Usage pattern (read result in later frame; key is any stable `Hash`):

```rust
// inside ui():
if ui.button("Download").clicked() {
    ui.show_file_dialog(
        "download-save",
        FileDialog::save_file()
            .title("Save download")
            .directory(&self.download_dir)
            .file_name(item.name().to_string()),
    );
}
match ui.file_dialog_outcome("download-save") {
    Some(FileDialogOutcome::Chosen(paths)) => { /* one path for save */ }
    Some(FileDialogOutcome::Cancelled) => { /* ignore */ }
    Some(FileDialogOutcome::Unavailable) => { /* report "The save dialog failed" */ }
    _ => {}
}
```

Upload/multi-select:

```rust
ui.show_file_dialog(
    "upload-picker",
    FileDialog::open_files().title("Upload to OneDrive"),
);
if let Some(paths) = ui.file_dialog_result("upload-picker") {
    self.enqueue_uploads(paths.to_vec(), parent_id);
}
```

New-folder input does not use `FileDialog`; it uses `Dialog` + `TextInput`
(see section 7). `FileDialog::open_folder()` exists if a folder picker is ever
needed.

Gotchas:

- Non-blocking: `show_file_dialog` requests the dialog after the frame; result
  arrives in a later frame. There is **no** `.await`/receiver as in GPUI.
- One dialog per window at a time: a request while another is open is ignored
  (`dialog_open.is_some()`). Multiple `show_file_dialog` calls in the same frame
  overwrite the pending request; only one survives. Do not call it every frame,
  only on the triggering event.
- The result is delivered for exactly **one frame** (`file_dialog_outcome`
  reads per-frame `Input`); poll it every frame in `ui`. `file_dialog_result`
  returns `None` for both Cancelled and Unavailable — use
  `file_dialog_outcome` to distinguish failure from cancel.
- Cancellation returns `Cancelled` (empty path list); `Chosen` has one path for
  save/open-file/open-folder and one or more for open-files. `Unavailable`
  means the system could not show it **or it failed**; CPUI exposes no error
  detail string, unlike GPUI's channel error. Log/report a generic failure.
- Save dialog: the system asks before overwriting in portal/zenity; CPUI does
  not create the file. Prefill with `.file_name(...)`, start directory with
  `.directory(...)`, filter with `.filter("Name", &["ext"])`.
- On Linux (`src/platform/linux/file_dialog.rs`):
  - Runs on a background thread; portal first via
    `org.freedesktop.portal.FileChooser` (`SaveFile`/`OpenFile` with
    `multiple`/`directory`/`filters`/`current_folder`/`current_name`), with
    window parent handle (X11 id or Wayland exported handle); startup wait up
    to 25 s.
  - Falls back to `zenity`, then `kdialog` (KDE tries `kdialog` first) if the
    portal fails/unavailable. Exit code 1 = cancelled; missing/failing program
    skipped; both unavailable → `Unavailable`.
  - If `title` is `None`, CPUI fills it from its `Locale` on Unix
    ("Open File"/"Save File"/"Open Folder").
  - Portal/zenity/kdialog must be installed at runtime for dialogs to work;
    keep `xdg-desktop-portal` dependency (and optionally portal backends).
- `cpui-test` can simulate results [V]: after the click, capture
  `let (id, dialog) = harness.output().file_dialog.clone().expect(...)`;
  then set `harness.ctx.input.file_dialog = Some((id, vec![path]))` (or
  `harness.ctx.input.file_dialog_unavailable = Some(id)`) and call
  `harness.frame()`. The probe verified `SaveFile` request capture and result
  delivery this way.

---

## 6. `Table` [V compile + harness interaction tests; R source details]

Exact API:

```rust
pub struct TableColumn<'c> { /* private */ }
impl<'c> TableColumn<'c> {
    pub fn new(title: &'c str) -> TableColumn<'c>;
    pub fn w(self, width: impl Into<Sizing>) -> TableColumn<'c>;
    pub fn w_fill(self) -> TableColumn<'c>;
    pub fn align(self, align: Align) -> TableColumn<'c>;
    pub fn sortable(self) -> TableColumn<'c>;
    pub fn resizable(self) -> TableColumn<'c>;
}

impl Ui<'_> {
    pub fn table<'u>(&'u mut self, columns: &'u [TableColumn<'u>], rows: usize)
        -> Table<'u, 'a>;
}

impl Table<'u, 'a> {
    pub fn row_height(self, row_height: impl Length) -> Self;
    pub fn h(self, height: impl Into<Sizing>) -> Self;
    pub fn h_fill(self) -> Self;
    pub fn scrollbar(self, show: Scrollbar) -> Self;
    pub fn scrollbar_gutter(self) -> Self;
    pub fn selected(self, row: &'u mut Option<usize>) -> Self;
    pub fn selection(self, rows: &'u mut BTreeSet<usize>) -> Self;
    pub fn column_widths(self, widths: &'u mut Vec<f32>) -> Self;
    pub fn sort(self, sort: &'u mut Option<Sort>) -> Self;
    pub fn show(self, row: impl FnMut(&mut TableRow<'_, 'a>, usize)) -> TableResponse;
}

#[derive(Clone, Copy, PartialEq)]
pub struct TableResponse { /* private: response, activated, hovered, sort_changed */ }
impl TableResponse {
    pub fn response(&self) -> Response;        // whole table; clicks, changed, secondary_clicked, etc.
    pub fn activated(&self) -> Option<usize>;  // row double-clicked or Enter-activated
    pub fn changed(&self) -> bool;             // user changed selection this frame
    pub fn hovered(&self) -> Option<usize>;    // row under pointer
    pub fn sort_changed(&self) -> bool;        // bound Sort changed this frame
}

impl TableRow<'_, '_> {
    pub fn text(&mut self, text: impl Display) -> Element<'_, 'a, Text>;
    pub fn cell<R>(&mut self, f: impl FnOnce(&mut Ui<'a>) -> R) -> R;
    pub fn response(&self) -> Response;
    pub fn tooltip(&mut self, text: impl Display);
}
```

Verified usage (probe tests):

```rust
let columns = [
    TableColumn::new("Name").w_fill(),
    TableColumn::new("Size").w(80).align(Align::End),
];
let table = ui
    .table(&columns, self.rows.len())
    .selected(&mut self.selected)       // Option<usize>
    .show(|row, i| {
        row.text(&self.rows[i]);
        row.text("1 KB");
    });
if let Some(i) = table.activated() {
    self.open_row(i);                    // double-click or Enter on focused table
}
```

Multi-selection:

```rust
let mut picked = std::mem::take(&mut self.multi); // BTreeSet<usize>
ui.table(&columns, self.rows.len()).selection(&mut picked).show(|row, i| {
    row.text(format!("multi {}", self.rows[i]));
    row.text("2 KB");
});
self.multi = picked;
```

(Do not hold a `&mut` to a field across other borrows of `self`; taking/putting
the `BTreeSet` as above is straightforward, or keep it in a separate local.)

Behavior and gotchas:

- **Selection**:
  - `.selected(&mut Option<usize>)`: single selection; click (or secondary
    click) selects, arrows change it. Clicking the already-selected row does
    not report `changed()`. Out-of-range selection is cleared and reports
    `changed()`.
  - `.selection(&mut BTreeSet<usize>)`: multi-select. Click selects one;
    Command-click (Control on X11/Linux) toggles; Shift-click selects a range
    from anchor; focused arrows move; Shift+arrows extend; Command/Ctrl+A
    selects all. Secondary click on a row inside the current selection keeps it
    (useful for context menus). The single `.selected` is still the last chosen
    if both are bound.
- **Double-click / activation**: `TableResponse::activated()` returns
  `Some(row)` for a row double-click or Enter while the table has keyboard
  focus. It is independent of `changed()`. In the probe,
  `harness.double_click(Role::Label, "beta.txt")` yielded `selected == Some(1)`
  and `activated == Some(1)`. Rows are virtualized; the closure runs only for
  visible rows.
- **Keyboard**: table is a Tab stop/focusable unless disabled; clicking a row
  focuses the table. Focused keys: Up/Down, PageUp/PageDown, Home/End move
  selection; Enter activates; SelectAll for multi; Left/Right scroll across if
  columns overflow. Other keys are readable via `ui.key_pressed`/`take_key`
  (e.g. Delete/refresh shortcuts) after the table claims its navigation keys.
- **Cells**: the closure **must emit exactly one cell per column** (debug
  asserts panic with "a table row has fewer/more cells than columns"). `row.text`
  returns the text `Element` so `.muted()`, `.mono()`, `.text_sm()` etc. can be
  chained; use `row.cell(|ui| ...)` for icon + text composition. Use
  `row.response()` for drag-out etc. `row.tooltip(...)`.
- **Headers**: `TableColumn::new` titles; `.w_fill()` shares remaining width
  (min 40 px); `.w(80)` fixed; `.align(Align::End)` right-aligns; `.sortable()`
  turns header into button; bind `.sort(&mut Option<Sort>)` and call
  `table.sort_changed()` to re-sort the app's rows yourself (`Sort::ascending(col)`
  / `Sort::descending(col)`, `Sort::order(Ordering)`).
  `.resizable()` allows dragging header edge; bind `.column_widths(&mut Vec<f32>)`
  to persist widths (`-1.0` = declared). Without `sort` binding `.sortable()` is
  ignored.
- **Height/scroll**: default table height fits rows up to 240 logical px
  (header included) and scrolls beyond; `h(160)` fixed height, `h_fill()` takes
  remaining height in a sized parent; `row_height(24)` custom row height;
  `scrollbar(Scrollbar::{Hover(default), Scroll, Auto, Never})`,
  `.scrollbar_gutter()` reserves strip so rows don't shift under the bar. Put
  `.h_fill()` table inside `ui.column().w_fill().h_fill()`/sized container for a
  full-height file list.
- **Empty state**: `Table` has **no empty-state callback/slot**. With `rows == 0`
  it still draws the header and an empty body. For RunDrive's "Nothing here
  yet / This folder is empty." render `ui.empty(...)` instead of the table when
  `items.is_empty()` (and keep loading/error blocks separate).
- **Accessibility/testing**: table is `Role::Table`, rows are `Role::Row`
  (selected state via `row.node.is_selected() == Some(true)` — verified), cells
  expose their text as `Role::Label`. A test can click/double-click a cell label
  or use `Role::Row`/`all`. There is no per-row accessible name on `Role::Row`;
  name assertions should target cell labels or add `.aria_label` on cell
  content/buttons.

---

## 7. `Dialog`, `AlertDialog`, `TextInput`, focus/submit/escape/validation

### Dialog [V compile dialog + typing/escape test]

```rust
impl Ui<'_> {
    pub fn open_dialog(&mut self, key: impl Hash);
    pub fn close_dialog(&mut self, key: impl Hash);
    pub fn dialog_dismissed(&self, key: impl Hash) -> bool;
    pub fn is_dialog_open(&self, key: impl Hash) -> bool;
    pub fn dialog(&mut self, key: impl Hash) -> Dialog<'_, 'a>;
    pub fn alert_dialog(&mut self, key: impl Hash, title: impl Display) -> AlertDialog<'_, 'a>;
    pub fn sheet(&mut self, key: impl Hash) -> Sheet<'_, 'a>;
    pub fn drawer(&mut self, key: impl Hash) -> Drawer<'_, 'a>;
}

impl Dialog<'_, '_> {
    pub fn title(self, title: impl Display) -> Self;
    pub fn children<R>(self, f: impl FnOnce(&mut Ui<'a>) -> R) -> Option<R>;
    pub fn children_with_viewport<R>(self, f: impl FnOnce(&mut Ui<'a>, Option<Rect>) -> R) -> Option<R>;
}

impl AlertDialog<'_, '_> {
    pub fn description(self, text: impl Display) -> Self;
    pub fn cancel(self, text: impl Display) -> Self;   // default Locale::cancel ("Cancel")
    pub fn confirm(self, text: impl Display) -> Self;  // default Locale::ok ("OK")
    pub fn danger(self) -> Self;
    pub fn confirmed(self) -> bool;                    // shows dialog; true when confirmed this frame
}
```

New-folder pattern:

```rust
if ui.button("New folder").clicked() {
    ui.open_dialog("new-folder");
}
ui.dialog("new-folder").title("New folder").children(|ui| {
    ui.text("Create a folder in the current folder.");
    let input = ui.field("Folder name").children(|ui| {
        ui.text_input(&mut self.new_folder_name)
            .placeholder("Folder name")
            .autofocus()
            .response()
    });
    let submit = input.submitted();
    let valid = !self.new_folder_name.trim().is_empty();
    let create = ui.button("Create").primary().disabled(!valid).clicked() || (submit && valid);
    if create {
        ui.close_dialog("new-folder");
        // call self.create_folder(...) after dialog closes (or via deferred action)
    } else if ui.button("Cancel").ghost().clicked() || submit && !valid {
        if submit && !valid { /* keep open, show error via field.error */ }
        else { ui.close_dialog("new-folder"); }
    }
});
if ui.dialog_dismissed("new-folder") {
    self.new_folder_name.clear(); // Escape/scrim dismissal hook
}
```

Exact focus/close semantics [R + V escape test]:

- Declare `ui.dialog(key)` every frame (or at least while open); state is kept
  in `Context::dialogs` and pruned one frame after it stops being declared.
  `open_dialog` inserts state; the dialog itself appears from the next frame.
- Escape or a click on the scrim closes `Dialog` (scrim closes; `AlertDialog`
  uses `scrim_closes = false`, so outside clicks do nothing). Closing sets
  `dialog_dismissed(key) == true` for that frame. `close_dialog` closes without
  setting `dialog_dismissed`.
- Focus is restored to the opener when the dialog closes, if still present.
  Initial focus: `ui.focus_on_open(&response)` nominates a control (last
  nomination on opening wins), or `.autofocus()` on a `TextInput`; otherwise no
  control is auto-focused. `ui.focus(&response)` moves focus programmatically.
- `Dialog::children` returns `Some(result)` while open, `None` when closed; the
  closure may still run during fade-out frames but its contents are inert.
  `children_with_viewport` passes clip rect for scroll-into-view work.
- Tab/Shift+Tab cycles focus inside the modal; background widgets are not in
  the accessibility tree while a modal is open (verified in test: dialog input
  receives typing without explicit click).
- There is no async dialog/on_confirm callback: use immediate-mode state and
  poll `.clicked()` / `.submitted()` / `.confirmed()` each frame.

### AlertDialog [R]

```rust
if ui.button("Delete").danger().clicked() {
    ui.open_dialog("delete");
}
if ui
    .alert_dialog("delete", "Delete \"Notes\"?")
    .description("You cannot undo this.")
    .cancel("Cancel")
    .confirm("Delete")
    .danger()
    .confirmed()
{
    // Delete.
}
```

- Confirm button closes the dialog automatically and returns `true` for that
  frame. Cancel/Escape dismisses (does not return `true`); ask
  `ui.dialog_dismissed("delete")` if needed.
- Initial focus is confirm by default; `.danger()` puts initial focus on cancel
  and styles confirm as danger.
- Confirmed/cancel buttons use locale defaults unless overridden.

### TextInput / focus / form validation [V compile + submit/typing; R details]

```rust
impl Ui<'_> {
    pub fn text_input<'u>(&'u mut self, value: &'u mut String) -> Element<'u, 'a, TextInput<'u>>;
    pub fn textarea<'u>(&'u mut self, value: &'u mut String) -> Element<'u, 'a, TextInput<'u>>;
    pub fn focus(&mut self, response: &Response);
    pub fn focus_on_open(&mut self, response: &Response);
    pub fn clear_focus(&mut self);
    pub fn replace_text(&mut self, input: &Response, range: Range<usize>, text: &str);
    pub fn select_text(&mut self, input: &Response, range: Range<usize>);
    pub fn text_selection(&self, input: &Response) -> Option<TextSelection>;
}
```

- `TextInput` builders: `.placeholder(impl Display)`, `.w(..)`, `.w_fill()`,
  `.h(..)`, `.h_fill()`, `.small()`, `.large()`, `.multiline(rows)`,
  `.max_rows(rows)`, `.mono()`, `.no_wrap()`, `.autofocus()`, `.unframed()`,
  `.password()`, `.revealable()`, `.read_only()`, `.max_length(usize)`,
  `.icon(IconSource)`, `.icon_end(IconSource)`, `.clearable()`,
  `.highlight(range, Color)`.
- Immediate result on `Element`/`Response`: `.changed()`, `.submitted()`,
  `.lost_focus()`, `.focused()`, `.clicked()`, `.double_clicked()`,
  `.secondary_clicked()`, `.pasted()`, `.closed()`, `.hovered()`, `.pressed()`,
  `.rect()`, `.id()`; `.response()` converts `Element` to `Response` and places
  the widget.
- Enter in a **single-line** input sets `submitted()`; Enter in a multiline
  `textarea` inserts a newline. Escape is not consumed by the input; in a
  dialog/popup Escape closes the topmost closer; otherwise use
  `ui.key_pressed(Key::Escape)`/`take_key`.
- `value` is `&mut String`; CPUI edits it in place (type, paste, clear button,
  IME), tracks undo/selection/caret; `.changed()` covers typing/clearing.
- Validation pattern:
  ```rust
  let invalid = self.new_folder_name.trim().is_empty();
  ui.field("Folder name")
      .required()
      .when(invalid, |f| f.error("Enter a folder name."))
      .children(|ui| {
          ui.text_input(&mut self.new_folder_name)
      });
  ```
  `Field` methods: `description(impl Display)`, `error(impl Display)`,
  `error_frame(bool)`, `required()`, `when(cond, f)`, `when_some(value, f)`,
  `children(f)`. `.error` shows danger text below, marks the control invalid
  in accessibility, and frames inputs/selects/comboboxes in danger color unless
  `error_frame(false)`. CPUI only displays/reports validity; the app still
  decides whether to accept/submit.
- Use `.lost_focus()` to commit/validate on blur; `.submitted()` for Enter.
- Search field: use `ui.field("Search")` or `.aria_label("Search")` so tests can
  `click(Role::TextInput, "Search")` and `type_text`/`key(Key::Enter)`.

---

## 8. Toast / in-window notifications [V compile; R source]

```rust
impl Ui<'_> {
    pub fn toast(&mut self, text: impl Display) -> Toast<'_, 'a>;
    pub fn close_toast(&mut self, key: impl Hash);
    pub fn set_toast_position(&mut self, position: ToastPosition);
    pub fn set_toast_insets(&mut self, insets: Edges);
}

impl Toast<'_, '_> {
    pub fn description(self, text: impl Display) -> Self;
    pub fn tone(self, tone: Tone) -> Self; // Tone::{Neutral, Accent, Success, Warning, Danger}
    pub fn primary(self) -> Self;
    pub fn success(self) -> Self;
    pub fn warning(self) -> Self;
    pub fn danger(self) -> Self;
    pub fn icon(self, icon: impl Into<IconSource>) -> Self;
    pub fn action<A: Action>(self, label: impl Display, action: A) -> Self;
    pub fn key(self, key: impl Hash) -> Self;
    pub fn duration(self, duration: Duration) -> Self;
    pub fn persistent(self) -> Self;
}
```

Usage:

```rust
if ui.button("Save").clicked() {
    ui.toast("Saved").success();
    // or: ui.toast("Download queued").description(format!("Downloading {}", name)).success();
}
```

- Appears as a card at the window edge (`ToastPosition`, default `BottomRight`),
  width 360 logical px (fills narrow window <480 px), with tone icon, title,
  optional description, optional action button, hover close button. Newest
  three form a stack (newest in front, older edges peek behind); pointer/focus
  opens the stack in full and pauses timers. Default duration 4 s (8 s with an
  action); `persistent()` stays until closed/`close_toast`.
- Reusing the same key (default: title text) updates/restarts the existing toast;
  this makes it safe to drive from state each frame or for progress updates
  (`ui.toast(format_args!("Uploading {pct}%")).key("upload").persistent()`).
- Accessibility: `Role::Status` named by title, live region (Assertive for
  `danger`, otherwise Polite). Harness can find the toast as
  `Role::Status` with its title. Callbacks via `.action(...)` use `cpui::Action`
  (`cpui::actions!` macro) — if RunDrive only needs transient success/warning
  messages, plain toast + `close_toast`/state is enough.
- `cpui-notify` is a separate official optional crate (`cpui-notify 0.4.3`,
  "System notifications for CPUI applications"). It is **not required** for
  RunDrive: the current application only displays in-window notifications/toasts
  and session/queue banners. Skip `cpui-notify`; keep banners as in-window
  `ui.alert(...)`/containers and transient messages as `ui.toast(...)`.
- Existing in-window banners (message/queue/retry) can remain drawn as ordinary
  containers/alerts rather than toasts; `ui.alert(text)` gives a full-width
  tinted box with `.title`, `.success/.warning/.danger`, `.closable()` and
  `.closed()`.

---

## 9. `cpui-desktop::Tray` and lifecycle [V compile/type-check; R runtime/Linux]

Exact API:

```rust
use cpui::{Bitmap, Waker};
use cpui_desktop::{Error, Tray, TrayEvent, TrayItem, TrayMenu};

impl Tray {
    pub fn new(app_id: &str, icon: &Bitmap) -> Result<Tray, Error>;
    pub fn set_icon(&self, icon: &Bitmap);
    pub fn set_tooltip(&self, tooltip: &str);
    pub fn set_menu(&self, menu: &TrayMenu);
    pub fn wake_with(&self, waker: Waker);
    pub fn events(&self) -> impl Iterator<Item = TrayEvent> + use<>;
}

#[non_exhaustive]
pub enum TrayEvent {
    Clicked,
    Menu(String), // item id
}

impl TrayMenu {
    pub fn new() -> TrayMenu;
    pub fn item(self, item: TrayItem) -> TrayMenu;
    pub fn separator(self) -> TrayMenu;
    pub fn submenu(self, label: impl Display, menu: TrayMenu) -> TrayMenu;
}

impl TrayItem {
    pub fn new(id: impl Display, label: impl Display) -> TrayItem;
    pub fn checked(self, checked: bool) -> TrayItem;
    pub fn disabled(self, disabled: bool) -> TrayItem;
}
```

- `Tray` is `!Send` (thread-bound `PhantomData`) and must be created and
  dropped on the thread running the CPUI event loop, in `App::update` (not in a
  Tokio task or UI helper spawned elsewhere; docs specifically call out macOS
  main-thread requirement, and Linux uses `zbus::block_on` in `Tray::new`).
  Keep it in app state for as long as the icon should stay; dropping `Tray`
  removes the icon (joins the `cpui-tray` thread on Linux).
- `tray.wake_with(app.waker())` (or `ui.waker()`) installs the waker used when
  the tray mailbox receives an event; the first waker is kept, so it can be
  called repeatedly/safely. `tray.events()` drains oldest-first; collect into a
  `Vec` before calling `app.open_window`/`app.quit` or mutating the tray menu
  because `events()` borrows the tray.
- `Tray::new(app_id, &icon)`: `app_id` identifies the app to the desktop like
  `Options::app_id` (use RunDrive's `io.github.bookshiyi.rundrive` consistently).
  Icon should be at least 32×32 (64×64 for retina); Linux builds ARGB pixmaps at
  16/22/24/32/48/64. Use `set_tooltip("RunDrive")`, `set_menu(...)`,
  `set_menu` again whenever checked/disabled state changes (menu is a value
  description; the item click does not auto-toggle).
- Events: `TrayEvent::Clicked` = icon activation (or keyboard activation where
  it does not open the menu). On some desktops (macOS; GNOME/panels that open
  the menu on click) a click opens the menu instead of emitting `Clicked`;
  docs advise handling "show" in the menu as well as `Clicked`. `Menu(id)`
  carries the item id exactly as passed to `TrayItem::new`.
- Error handling: `Tray::new` returns `Err(cpui_desktop::Error::Unavailable(reason))`
  when there is no tray host: on Linux, no `org.kde.StatusNotifierWatcher` on
  the session bus (GNOME requires its AppIndicator extension; KDE/others
  normally provide it). On failure, RunDrive should log a warning and fall back
  to "closing the last window quits" (open the main window, don't keep a
  headless process).
- Linux implementation details [R]: registers a `StatusNotifierItem`
  (`org.kde.StatusNotifierItem-<pid>-<n>` on the session bus) and a
  `com.canonical.dbusmenu` object; works identically on Wayland and X11 because
  it is D-Bus-based. Watches `StatusNotifierWatcher` name owner changes and
  re-registers if the shell restarts. `TrayItem` supports label, checked,
  disabled; submenu/separator; tooltip is a plain string (no separate title /
  description like ksni).
- Startup/quit combination:
  - Launch with `cpui::run_in_background(Options::new("RunDrive").app_id("io.github.bookshiyi.rundrive")..., app)`
    and create the tray in the first `update`, opening `Window::MAIN` yourself.
  - Or launch with `cpui::run(...)` (main window first) and create the tray in
    first `update` while the main window exists; still handle close/reopen with
    tray. `run_in_background` more closely matches tray-first behavior and
    avoids a throwaway main window if the tray is available; either works as
    long as `update` never quits while tray + no window.
  - Quit: `app.quit()` closes all windows and returns from `run`/
    `run_in_background`; the tray's `Drop` joins its thread and unregisters the
    item. `close_requested` is not called on `quit()`.
  - Window close: default `close_requested` returns true; `update()` then runs
    and decides. With a tray, leave app running with no windows; on tray
    Show/Clicked, `open_window(Window::MAIN, options)` if closed, or
    `focus_window(Window::MAIN)` if open. Avoid `hide_window` on Wayland (it is
    ignored after the window has shown).
- `cpui-desktop` also provides `SingleInstance` (`SingleInstance::acquire(app_id)`
  returning `Acquired::{Held(SingleInstance), Forwarded}`, `wake_with`,
  `activations()` with `args()` and `activation_token()`), optional for RunDrive
  Phase 1 if single-instance forwarding is desired. Not compiled in the probe.

---

## 10. `cpui-test` headless testing [V — 10 probe tests pass]

Dependency:

```toml
[dev-dependencies]
cpui-test = "0.4.3"
```

Exact public API (from `cpui-test-0.4.3/src`):

```rust
use cpui_test::{Element, Harness, Role, Setup, fonts};
// `Role` is re-exported from cpui::accesskit::Role.

#[derive(Debug, Clone)]
pub struct Setup { /* private */ }
impl Setup {
    pub fn new() -> Setup;                    // 800x600, scale 1, Theme::light(), bundled fonts, motion off
    pub fn size(self, width: impl Length, height: impl Length) -> Setup;
    pub fn scale(self, scale: f32) -> Setup;
    pub fn theme(self, theme: Theme) -> Setup;
    pub fn fonts(self, fonts: FontSet) -> Setup;
    pub fn motion(self, motion: bool) -> Setup;
}

pub struct Harness<A: App> {
    pub app: A,
    pub ctx: cpui::Context,
    /* private target, size, scale, fonts, now, output */
}
impl<A: App> Harness<A> {
    pub fn new(app: A) -> Harness<A>;
    pub fn with(setup: Setup, app: A) -> Harness<A>;
    pub fn frame(&mut self) -> FrameOutput;
    pub fn now(&self) -> Instant;
    pub fn output(&self) -> &FrameOutput;
    pub fn resize(&mut self, width: impl Length, height: impl Length) -> FrameOutput;
    pub fn advance(&mut self, time: Duration) -> FrameOutput;
    pub fn settle(&mut self) -> FrameOutput;
    pub fn snapshot(&self) -> &Snapshot;
    pub fn assert_snapshot(&self, name: &str);

    // finding widgets
    pub fn get(&self, role: Role, name: &str) -> Element;      // panics if none/multiple
    pub fn find(&self, role: Role, name: &str) -> Option<Element>;
    pub fn only(&self, role: Role) -> Element;                 // panics unless exactly one
    pub fn all(&self, role: Role) -> Vec<Element>;
    pub fn focused(&self) -> Option<Element>;

    // pointer
    pub fn click(&mut self, role: Role, name: &str) -> FrameOutput;
    pub fn double_click(&mut self, role: Role, name: &str) -> FrameOutput;
    pub fn secondary_click(&mut self, role: Role, name: &str) -> FrameOutput;
    pub fn hover(&mut self, role: Role, name: &str) -> FrameOutput;
    pub fn click_at(&mut self, at: (f32, f32)) -> FrameOutput;
    pub fn secondary_click_at(&mut self, at: (f32, f32)) -> FrameOutput;
    pub fn press_at(&mut self, at: (f32, f32)) -> FrameOutput;
    pub fn move_to(&mut self, at: (f32, f32)) -> FrameOutput;
    pub fn release_at(&mut self, at: (f32, f32)) -> FrameOutput;
    pub fn press(&mut self) -> FrameOutput;
    pub fn release(&mut self) -> FrameOutput;
    pub fn drag_at(&mut self, from: (f32, f32), to: (f32, f32)) -> FrameOutput;
    pub fn middle_click_at(&mut self, at: (f32, f32)) -> FrameOutput;
    pub fn leave(&mut self) -> FrameOutput;
    pub fn scroll_at(&mut self, at: (f32, f32), dx: f32, dy: f32) -> FrameOutput;

    // keyboard
    pub fn key(&mut self, key: Key) -> FrameOutput;
    pub fn shortcut(&mut self, shortcut: Shortcut) -> FrameOutput;
    pub fn hold_shift(&mut self, held: bool);
    pub fn hold_command(&mut self, held: bool);
    pub fn compose(&mut self, preedit: &str) -> FrameOutput;
    pub fn type_text(&mut self, text: &str) -> FrameOutput;
}

pub struct Element {
    pub id: NodeId,
    pub node: cpui::accesskit::Node,
}
impl Element {
    pub fn name(&self) -> Option<&str>;
    pub fn rect(&self) -> Rect;
    pub fn center(&self) -> (f32, f32);
}
```

- Can tests drive an app whose `ui` uses `&mut` state? **Yes** — verified.
  `Harness` owns `pub app: A` and calls `ctx.frame(&mut target, &mut self.app)`
  with `&mut A`; `ui` mutates fields directly, and tests inspect
  `harness.app.<field>`. Mutating `harness.app` directly requires
  `harness.frame()` before asserting rendered widgets.
- `click(role, name)` finds by accessibility role/name (as assistive technology
  sees it), presses in one frame and releases in the next; `double_click` clicks
  twice at the same point with no time between. Probe verified
  table single-selection, double-click activation, multi-select with
  `hold_shift`/click, text input focus + `type_text` + `key(Key::Enter)`
  (`submitted` true), dialog open/title/typing/Escape close, toast? (toast not
  asserted in probe but source says `Role::Status`). `type_text` does not emit
  key events (use `key`/`shortcut` for Enter/Tab/Ctrl+A etc.).
- Assertions: `harness.get(Role::Button, "Save")` (presence, panics if
  missing/ambiguous), `harness.find(Role::Label, "Text").is_some()`,
  `harness.all(Role::Row)` with `row.node.is_selected() == Some(true)`,
  `element.node.value()`, `element.node.toggled()`, etc. Widgets hidden behind
  an open modal are not in accessibility tree, so dialog assertions work.
- Time: harness clock starts at creation and only moves with `advance`/`settle`;
  transitions are off unless `Setup::motion(true)`. `settle()` panics if a
  spinner/progress keeps requesting repaint after 10 s; use `advance` for
  indefinite spinners or avoid `settle` with loading spinners.
- **Limitation: `Harness` never calls `App::update` or `App::close_requested`,
  and never constructs `AppControl`.** Verified from `harness.rs` (`frame()`
  only calls `ctx.frame(&mut target, &mut self.app)`). So:
  - Put action draining/state reduction in a helper called from both `update`
    and `ui`, or drain in `ui` as the migration plan specifies; otherwise a test
    driving channels/background results will see nothing until `update` runs in
    the real app.
  - Tray creation/events, window open/close/quit policy, `close_requested`, and
    `Waker::wake` cannot be exercised end-to-end through `Harness`. Test pure
    policy helpers (e.g. `should_quit(tray_available, windows_empty)`,
    `tray_action_to_ui_action`) as ordinary unit tests, and cover views/widgets
    with `Harness`. `FrameOutput` does expose `quit`, `open_windows`,
    `file_dialog`, etc., so view-level requests can be asserted (`ui.quit()`
    verified sets `output().quit`), but no `AppControl` is produced.
  - `Harness` `Context` waker is a no-op; background threads waking a stored
    waker have no effect on tests. Deliver channel messages manually and call
    `frame()` (probe verified).
  - File dialog results can be injected using the `Id` from
    `harness.output().file_dialog` and `harness.ctx.input.file_dialog` (probe
    verified); there is no fake OS dialog/portal in `cpui-test`.
- Minimal compiling test probe [V] (saved in `/tmp/opencode/cpui-probe/tests/harness.rs`):

```rust
use cpui::{App, Ui};
use cpui_test::{Harness, Role};

struct Counter(u32);

impl App for Counter {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        if ui.button("Add one").clicked() {
            self.0 += 1;
        }
        ui.text(format!("Count {}", self.0));
    }
}

#[test]
fn the_button_counts() {
    let mut harness = Harness::new(Counter(0));
    harness.click(Role::Button, "Add one");
    assert_eq!(harness.app.0, 1);
    assert!(harness.find(Role::Label, "Count 1").is_some());
}
```

Probe tests run: 10 passed (`button_and_label_state`,
`table_single_select_and_double_click_activate`,
`table_keyboard_and_multi_select`, `text_input_submit`,
`dialog_and_typing`, `background_result_via_channel_and_frame`,
`window_and_quit_outputs`, `quit_button_sets_output_quit`,
`file_dialog_request_and_result_in_harness`,
`table_rows_show_selected_accessible_state`).

---

## 11. RunDrive mapping notes (Phase 0 guidance; see code for final choices)

| Current RunDrive need | CPUI 0.4.3 mapping | Notes / gaps |
|---|---|---|
| `cpui::App` shell / `RunDriveApp` | `impl cpui::App` with `ui(&mut self, &mut Ui)` + `update(&mut self, &mut AppControl)`; startup in first `update`; `close_requested` controls close | Implemented with `cpui::run(main_window_options, app)` (main window first) and tray creation in the first `update`. `UiState` stays pure; `Ui` drawing functions take `&mut Ui` + state; no GPUI entities/window handles |
| Main window launch | `cpui::run_in_background` (tray-first) with `Options::new("RunDrive").size(1120, 760).min_size(..).app_id("io.github.bookshiyi.rundrive").appearance(theme)`; open `Window::MAIN` in first `update` or via tray | If tray unavailable, open main window and use last-window-closed quit; `Options::app_id` shared |
| Old `crates/app/src/tray.rs` (`ksni`) | `cpui-desktop::{Tray, TrayMenu, TrayItem, TrayEvent}` in `crates/ui` app state; create in `App::update`, keep alive until quit; `Show RunDrive` + separator + `Quit` menu; handle `Clicked` like Show | `Tray::new` fails on no StatusNotifierWatcher (GNOME without AppIndicator extension); log & fallback; `Tray` must stay on UI thread; menu is immutable description, call `set_menu` again if state changes; drop removes icon |
| Close-window-to-tray / reopen / focus | Default `close_requested -> true`; in `update`, if tray exists don't quit when `app.windows().is_empty()`; tray Show: `focus_window(Window::MAIN)` if `windows().contains(&Window::MAIN)` else `open_window(Window::MAIN, options)`; Quit: `app.quit()` | Avoid `hide_window` for tray (ignored on Wayland after shown). On Wayland `focus_window` asks attention unless activation token; close/reopen works on both Wayland/X11. Per-window focus/scroll is lost on close (state preserved in `RunDriveApp`). |
| Save download dialog (`prompt_for_new_path`) | `ui.show_file_dialog("download-save", FileDialog::save_file().directory(&download_dir).file_name(suggested))`; poll `ui.file_dialog_outcome("download-save")` each frame; `Chosen([path])` enqueue; `Cancelled` ignore; `Unavailable` report "The save dialog failed" | No `Result<Option<PathBuf>, String>` channel; one dialog per window; result one frame; `Unavailable` has no error text; use `file_dialog_result` only when you don't need to distinguish cancel vs unavailable |
| Upload picker (`prompt_for_paths` multiple files) | `FileDialog::open_files().title("Upload to OneDrive")`; poll `file_dialog_result`/`file_dialog_outcome`; enqueue valid names, toasts for skipped/queued counts | `open_files` returns `Vec<PathBuf>` in system order; filter validation stays `plan_uploads` pure logic |
| New folder dialog (`window.open_dialog` + `InputState`) | `Dialog` with `open_dialog("new-folder")`, `field("Folder name").required().error(...)`, `text_input(&mut name).placeholder(...).autofocus()`, Cancel/Create buttons, `submitted()`/Enter, `close_dialog`, `dialog_dismissed` reset | Escape/scrim closes and calls `dialog_dismissed`; validation is app-owned; keep invalid name error in state/banner |
| File table (`DataTable` delegate) | `TableColumn` (Name w_fill, Size 110 right, Modified 170), `ui.table(&columns, items.len()).selected(&mut selected).h_fill()...show(|row, i| ...)` | Single selection binding; double-click/Enter via `table.activated()`; single click/selection via `.selected` (do not rely on `changed()` for same-row click); empty/loading/error use `ui.empty`/`alert`/`spinner` instead of table; closure must emit exactly 3 cells; use `row.cell` for icon+name; table virtualizes visible rows |
| Table cell double-click / activation | `TableResponse::activated() -> Option<usize>` (double-click or Enter while focused) | No callback builder; poll per frame; focus table on row press internally; test with `harness.double_click(Role::Label, name)` or `key(Key::Enter)` after click |
| Table selection / keyboard | `.selected(&mut Option<usize>)` (single) or `.selection(&mut BTreeSet<usize>)`; built-in arrows/PageUp/PageDown/Home/End/Enter/Ctrl+A; table is focusable; `Role::Row` selected state | Current RunDrive single selection maps to `Option<usize>`; preserve selection across `sync_table` by tracking item id → row index if rows reorder |
| Toolbar refresh/search/breadcrumb/sidebar | `ui.text_input(&mut query).placeholder("Search")...submitted()/.changed()`, `ui.button(...).icon(IconName::...)`, `ui.breadcrumb()` (`path.item/current`), `ui.sidebar_item(&mut page, value, label).icon(...)`, `ui.tooltip(...)` | Collapsed sidebar icon-only: use `.icon_only().aria_label(...).tooltip(...)`; keep labels/accessibility names for tests |
| Transfers queue progress/pause/resume/cancel/retry/clear | `ui.progress(Some(done/total))` / `ui.progress(None)` indeterminate; `Button`s with icons `Pause`, `Play`, `Close`/`Stop`, `RotateCcw`, `Trash`; `ui.alert`/`ui.empty` for states; `ui.row().w_fill().gap(..)` per row | Transfer list can be ordinary immediate-mode rows/scroll (or Table); preserve exact labels/accessibility names |
| Toasts / in-window notifications | `ui.toast(title).description(...).success()/warning()/danger()/primary()`, `.duration`, `.key`, `.persistent()`, `ui.set_toast_position(ToastPosition::TopRight)` / `ui.set_toast_insets(Edges)`; banners via `ui.alert(...)` | No `cpui-notify` needed (in-window only). Toast stack max 3 visible; reusing key updates/restarts; pointer/focus pauses. For persistent queue/session banners prefer in-layout `ui.alert`/containers; transient confirmations can use toast |
| Alert confirm dialogs (sign-out/quit/delete if any) | `ui.open_dialog("...")` + `ui.alert_dialog("...", title).description(...).confirm(...).cancel(...).danger().confirmed()`; `ui.dialog_dismissed(...)` for cancel | `.danger()` puts initial focus on Cancel; Escape cancels; confirm closes automatically |
| Theme settings System/Light/Dark | `ThemeChoice -> cpui::Appearance`; call `ui.set_appearance(...)` (and `Options::appearance(initial)` on startup); `ui.set_themes(Theme::light(), Theme::dark())` only if customizing palette; `ui.theme()` for palette colors | `Appearance::System` follows Linux portal/XSETTINGS automatically; persist existing `ThemeChoice` settings unchanged; `ui.set_theme(t)` overrides both palettes (avoid for 3-way choice) |
| Release notes "View release notes" URL | No CPUI URL API. Use existing workspace `open` crate: `open::that_detached(&url)` and report error via toast/banner | GPUI `cx.open_url` was removed in Phase 1; do not add a CPUI dependency for this. Implemented detached so the UI thread never waits on the launcher. |
| App/window icon, file/folder/action icons | `Bitmap::from_png(include_bytes!(...))` for app/tray icon; `Options::icon(bitmap)` and `Tray::new(...,&bitmap)`; `IconName::{Folder, FolderOpen, FileText, ...}` for UI; `IconSource::Bitmap` only for custom bitmaps | No runtime SVG loader/custom stroke icon registration; map old GPUI Kit icon names to CPUI names; embed existing `rundrive.png` as PNG/RGBA |
| Async bridge (`TaskSpawner` -> UI) | Keep Tokio runtime outside CPUI; in `update` capture `app.waker()` (or `ui.waker()`), clone into spawned task; send results over `tokio::sync::mpsc`/channel, call `waker.wake()`; drain in `ui` (and `update` for no-window case), apply pure `UiState` reducer | No Tokio runtime inside CPUI event loop; wake runs `update` then redraws windows. Do not lose actions when window closed: drain/apply in `update` too, or keep receiver on App state and apply even with no window; reopen shows state. |
| Headless smoke tests (replace 16 GPUI tests) | Replace `#[gpui_kit::test]` with `#[test]` + `cpui_test::Harness::new/with`; test view rendering/labels/roles, button clicks, table row selection/double-click via `Role::Label`/`Role::Row`, text input typing/Enter, dialogs via `Role::Dialog`/Escape, toasts via `Role::Status`; inspect `harness.app` state | Harness does not call `update`/`close_requested`/waker; keep state reducer calls in `ui` or shared helper; test tray/quit policy as plain unit tests; no pixel snapshots required |
| Window geometry/close behavior | `Options::size(1120, 760).min_size(..).centered()`; `close_requested`; `AppControl::{windows, open_window, focus_window, quit}` | `centered` ignored on Wayland; window position hints ignored on Wayland; `hide_window` ignored on Wayland after shown |
| Single instance (optional) | `cpui_desktop::SingleInstance::acquire("io.github.bookshiyi.rundrive")` in `main`, `Acquired::Held`/`Forwarded`, `activation_token()` -> `app.focus_window_with_token(Window::MAIN, token)` | Not required by current RunDrive behavior; optional Phase 1/2 enhancement. Read from docs/source, not compiled in probe. |

### RunDrive source touchpoints (for Phase 1/2 agents)

Phase 0 snapshot: these touchpoints have since been migrated to CPUI (see
`docs/PROGRESS.md`); the notes below are kept as the original migration
reference, so verbs like "currently" refer to the pre-migration tree.

- `crates/app/src/main.rs`: currently starts GPUI, sets app identity/theme/quit
  mode, spawns `ksni` tray, opens main window, handles `TrayAction::Show/Quit`.
  Move tray/window policy into `crates/ui`'s `RunDriveApp::update`; `main`
  builds services/runtime and calls `rundrive_ui::run(...)`/launch entry point
  with `Options::app_id("io.github.bookshiyi.rundrive")`; remove
  `crates/app/src/tray.rs` and `ksni`.
- `crates/ui/src/app/mod.rs` + `plumbing.rs`: `RunDriveApp` becomes
  `cpui::App`; `sync_table` copies rows into state used by immediate-mode table
  (no Entity/TableState); `spawn_actions`/`forward_actions` use channel + stored
  `Waker`; `apply_ui_action` drains in `ui`/update. Preserve `UiState` reducer
  and tests.
- `crates/ui/src/theme.rs`: `apply(choice)` -> `Appearance` mapping; use
  `ui.set_appearance`; keep pure `ThemeChoice` unchanged.
- `crates/ui/src/app/transfers.rs`: `prompt_download` -> `show_file_dialog` +
  outcome handling; `prompt_upload` -> `FileDialog::open_files`; new folder ->
  `Dialog` + `TextField` validation; notifications -> `ui.toast`.
- `crates/ui/src/components/files_table.rs`: replace `TableDelegate` with a
  `files_table(ui, state, &mut selected)` drawing helper using `Table`; preserve
  columns Name/Size/Modified, sort icons, right alignment, folder/file icons
  (`IconName::Folder`/`FileText`), empty/loading/error state helpers.
- `crates/ui/src/views/settings.rs`: theme buttons -> `ui.set_appearance`
  (System/Light/Dark); release notes button -> `open::that_detached(url)`; update
  progress uses `ui.progress(Some(percent/100))` / `ui.progress(None)`; about
  card retains labels.
- `crates/ui/src/views/shell.rs` / `files.rs`: banners as `ui.alert`/containers;
  sidebar items via `ui.sidebar_item`/icon-only buttons; breadcrumb via
  `ui.breadcrumb()`; keep exact labels/accessibility names for parity tests.

---

## 12. Open gaps / risks / APIs not found

- **URL opening**: no CPUI API found in `cpui 0.4.3` or `cpui-desktop 0.4.3`.
  Use the workspace `open` crate fallback; not compiled in the probe.
- **Table empty state / row activation callback**: not provided; use
  `ui.empty`/`ui.alert` for zero-row states and poll `TableResponse::activated()`.
  Table row requires exact column-count cells.
- **FileDialog failure detail**: `FileDialogOutcome::Unavailable` has no error
  message; cannot preserve GPUI's exact dialog error string. Cancellation is
  distinguishable via `file_dialog_outcome` (empty paths vs unavailable).
- **File dialog and modal interaction in tests**: `cpui-test` has no OS dialog
  mock; simulate via `Input::file_dialog` with the captured request `Id`.
  Real portal/zenity/kdialog behavior needs manual Linux verification.
- **Tray lifecycle runtime**: tray code type-checks and uses documented API, but
  actual StatusNotifierItem registration/click/reopen/quit on Wayland and X11
  could not be exercised headlessly. Linux requires a StatusNotifierWatcher
  (GNOME needs AppIndicator extension); `Tray::new` returns `Unavailable`
  otherwise. Wayland cannot hide a shown window; use close/reopen and expect
  focus-request/attention behavior instead of forced raise.
- **Harness limitations**: no `App::update`, no `AppControl`, no
  `close_requested`, no functional `Waker`. Design RunDrive so state draining
  happens in `ui` (or shared helper called in both `ui` and `update`) for test
  coverage; unit-test tray/window policy separately.
- **Runtime conflict**: CPUI pulls zbus 5.19 with async-io (via cpui-desktop and
  accesskit_unix) and no ashpd/tokio. RunDrive's `oo7` stack resolves ashpd
  0.14.3 / zbus 6.6.0, also on async-io; there is no tokio feature conflict, and
  the combined workspace builds and automated tests pass (the Phase 0 probe
  itself only checked the CPUI graph; current workspace facts were verified in
  the 2026-12-25 review). Keep oo7 on `async-std` and do not enable
  oo7/accesskit `tokio` features.
- **Display verification**: GUI rendering, window title bar/close integration,
  tray show/quit, real file dialogs, and theme switching on a live session still
  need manual verification (Phase 4 / `docs/VERIFICATION.md`).
- **`cpui-notify`**: exists (0.4.3) for system notifications but is not needed
  for current RunDrive in-window notification behavior; not added.
- **Icons**: built-in `cpui-icons` set is broad but GPUI Kit names differ
  (e.g. `CircleAlert`/`FolderClosed` absent → map to `Error`/`Folder` etc.);
  custom SVG runtime icons are not supported directly (use `Bitmap` from PNG or
  rasterized RGBA).
- **`cargo info`/source versions**: observed in probe lockfile: `cpui 0.4.3`,
  `cpui-icons 0.4.3`, `cpui-render 0.4.3`, `cpui-desktop 0.4.3`,
  `cpui-test 0.4.3`, `zbus 5.19.0`, `winit 0.30.13`,
  `accesskit_winit 0.34.3`, `accesskit_unix 0.24.2`, `wayland-backend 0.3.17`,
  `wayland-client 0.31.15`, `x11rb 0.13.2`. Pin `0.4.3` in workspace manifests and
  commit `Cargo.lock` as planned.
