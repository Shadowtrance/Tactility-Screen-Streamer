# Tactility Screen Streamer

Self-contained pure-Rust desktop companion for the **Screen Streamer** app on Tactility
(M5Stack Tab5). It streams your PC display to the Tab5 over USB using the Tab5 Screen
Streamer protocol: native USB access via `nusb`, Windows Graphics Capture on Windows, X11 /
Wayland portal capture on Linux, 4-band JPEG encoding, touch/keyboard input, and optional USB
audio.

No Electron, no Node/Vite runtime, no WebView/WebKit and no extra runtime files: the release
build is a single executable for Windows or Linux.

## Download

Prebuilt binaries are attached to [GitHub releases](https://github.com/Shadowtrance/Tactility-Screen-Streamer/releases):

- **Windows:** `TactilityScreenStreamer-windows-x64.exe` — run it directly.
- **Linux:** `TactilityScreenStreamer-linux-x64` — `chmod +x` and run it. Runtime needs
  `libpipewire-0.3` and `libxcb` (standard on KDE/GNOME desktops).

See [docs/pc-app.md](docs/pc-app.md) for setup instructions. USB Monitor (DisplayLink / GUD)
instructions are in [docs/usb-monitor.md](docs/usb-monitor.md).

## Status

Implemented:

- Native USB access via `nusb` (no WebUSB):
  - Finds the Tab5 Screen Streamer device `f055:1118`, discovers/claims interfaces, control
    IN/OUT and video OUT endpoints.
  - `OPEN` → `INFO`, keepalive, `CLOSE`, event parsing (`INFO`, `CLOSED`, `ERROR`,
    `SWAP_DONE`, `MAX_FPS`, `FORMAT`, `ORIENTATION`, `OVERLAY`, `DAMAGE`, `BRIGHTNESS`,
    `INPUT_MODE`, `TOUCH`, `KEY`), 512-byte packet framing and ZLP handling.
- Native display capture:
  - **Windows:** Windows Graphics Capture (`windows-capture`) with monitor enumeration,
    cursor, rotation/letterboxing to the panel orientation.
  - **Linux:** `xcap` (X11 and Wayland/KWin/portal capture), vendored with a small patch for
    KDE Plasma 6 Wayland portal fallback; see limitations below.
- 4-band JPEG encoding (`jpeg-encoder`), `CLEAR` + `DRAW_DIRECT` + `SWAP` + `DISPLAY_POWER`,
  swap-window pipelining, frame pacing from `maxFps`, adaptive quality with configurable
  target MB/s, plus force-redraw on device damage/overlay/format/orientation events.
- Automatic USB reconnect + stream restart after repeated `SWAP_DONE` timeouts.
- UI (`egui`/`eframe`):
  - Dark purple theme, two-column layout, system Segoe UI/DejaVu fonts when available.
  - Connect/disconnect, display thumbnails + refresh/select, quality slider, auto-quality +
    target MB/s, start/stop, live stats (FPS, MB/s, quality, frames, capture FPS, encode ms,
    swap ms).
  - Device info grid, brightness slider (throttled), Event-input checkboxes with platform
    capability hints, upright captured display preview with show/hide, wall-clock colored
    scrollback log + clear.
  - Portable settings: `settings.json` next to the executable (Windows and Linux). If the
    executable's directory is not writable (e.g. Program Files, `/usr/bin`), saves fall back
    to `%APPDATA%\TactilityScreenStreamer\settings.json` (Windows) or
    `$XDG_CONFIG_HOME/tactility-screen-streamer/settings.json` /
    `~/.config/tactility-screen-streamer/settings.json` (Linux). If no sidecar file exists,
    an existing user-config file is still loaded.
- Windows Event-mode input injection (same mapping as the Tab5 Screen Streamer protocol):
  single-contact touch as absolute pointer + left click, HID usage → virtual key + modifier
  bitmask via `mouse_event`/`keybd_event`. HID trackpad/keyboard stays active when unchecked.
- System tray with **Show Tactility Screen Streamer** / **Quit**, left-click restores the
  window, closing the window hides to tray and keeps streaming, minimize still minimizes to
  taskbar. The first time the window X is clicked, a small dialog asks **Minimize to tray** or
  **Quit** with a **Remember my choice** checkbox (saved to settings); after that the chosen
  action is used directly. Tray uses `ksni` (StatusNotifierItem) on Linux to avoid GTK deps.
  On Linux Wayland desktops with XWayland (`DISPLAY` set) the window uses winit's X11 backend
  so hide/show works reliably; screen capture still uses the Wayland portal/PipeWire.
- Windows single-instance mutex; launching a second copy restores/focuses the existing window.
- Graceful shutdown sends USB `CLOSE` and releases input; app icon embedded in the Windows
  executable and window/tray icons loaded from embedded PNGs.
- Rust protocol unit tests (5 tests).

Measured on Windows with a Tab5 over USB:

- **Single executable** (`target/release/tactility-screen-streamer.exe`) — no DLL/runtime
  files next to it on Windows beyond the OS-provided desktop stack.
- 2560×1440 primary display → 720×1280 portrait panel: **~59–60 fps at ~3.5–4.2 MB/s**,
  ~4.3 ms average JPEG encode per frame, ~11 ms swap latency in live GUI testing.

## Known limitations

- **Linux Wayland capture:** `xcap` 0.11 is vendored in `vendor/xcap` with a small patch.
  KDE Plasma 6 no longer exposes the private KWin native screencast interface to normal apps,
  so `xcap` falls back to the standard `xdg-desktop-portal` ScreenCast + PipeWire path.
  Starting the stream therefore shows the desktop's screen-sharing permission dialog (choose
  the monitor and approve). Thumbnail screenshots never open that interactive portal.
  X11 sessions capture directly via xcap without a prompt.
- **Linux window/tray:** native Wayland windows cannot be hidden or unminimized through winit,
  so when XWayland is available (`DISPLAY` is set — standard on KDE/GNOME Wayland) the window
  runs on winit's X11 backend while capture stays on the Wayland portal. Closing then hides to
  the StatusNotifier tray and **Show** restores it. On Wayland-only sessions without XWayland,
  closing minimizes the window instead of hiding it.
- **Linux Event-mode injection** is not implemented (HID trackpad/keyboard works unchanged).
- **Linux single-instance** is not implemented yet; each launch opens a window.
- Linux first-run USB permissions require a udev rule. The Device card shows a
  **USB permissions** button on Linux that installs the rule via `pkexec` (polkit password
  prompt); manual rule: `linux/99-tactility-screen-streamer.rules`.
- Linux runtime needs `libpipewire-0.3` and `libxcb` (standard on KDE/GNOME desktops); building
  from source may need development packages (`libpipewire-0.3-dev`, `libxcb1-dev`, etc.).
  Wayland/X11/OpenGL are loaded through the desktop stack.
- **macOS** is not implemented (no hardware to test; `.app` bundle/permissions needed).
- Scaling is currently nearest-neighbour; could move to bilinear/SIMD or TurboJPEG if visual
  quality or CPU needs improvement.
- No automated UI/E2E tests; smoke tests below cover the native core.

## Build

Windows (tested with Rust GNU target + MSYS2 MinGW64, and MSVC):

```powershell
cargo build --release
# single file: target\release\tactility-screen-streamer.exe
```

- `winresource` embeds `assets/icon.ico` into the executable. For MinGW builds make sure
  `gcc`/`windres` are in `PATH`.

Linux (Ubuntu 24.04 / Fedora):

```sh
cargo build --release
# single file: target/release/tactility-screen-streamer
```

Ubuntu/Debian build dependencies used by CI:

```sh
sudo apt-get install -y pkg-config libpipewire-0.3-dev libxcb1-dev libx11-dev \
  libxcursor-dev libxi-dev libxrandr-dev libxinerama-dev libxfixes-dev \
  libxkbcommon-dev libwayland-dev libgl1-mesa-dev libegl1-mesa-dev
```

Runtime dependencies are much smaller: libc, libgcc, libpipewire-0.3, libxcb and the desktop's
Wayland/X11/GL stack.

## CI and releases

`.github/workflows/build.yml` runs the Rust tests and builds the Windows and Linux release
binaries on pushes, pull requests and manual dispatches. Pushing a tag such as `v0.1.0`
publishes a GitHub release with both binaries attached:

```sh
git tag v0.1.0
git push origin v0.1.0
```

## Command-line smoke tests

These run headless without opening the GUI (useful in CI or when no desktop is attached):

```powershell
.\target\release\tactility-screen-streamer.exe --smoke-connect
.\target\release\tactility-screen-streamer.exe --smoke-stream-ms 3000
```

- `--smoke-connect` connects, prints `SMOKE_OK: <INFO JSON>`, disconnects and exits.
- `--smoke-stream-ms <ms>` connects, streams the primary display for the given time, prints
  `STREAM_STATS: ...` lines and exits.

Example output from a release build:

```text
STREAM_STATS: fps=54.3 mbps=2.38 quality=70 frames=59 encode_ms=4.3 capture_fps=54.3
```

## Layout

- `src/main.rs` — app entry, eframe setup, window icon, single-instance, smoke tests.
- `src/app.rs` — egui UI, settings, tray/close-to-tray, event handling, input/stream control.
- `src/protocol.rs` — wire protocol structs/builders + unit tests.
- `src/usb.rs` — `nusb` link, control read/keepalive threads, events, swap waiters, video send.
- `src/capture.rs` — per-OS display enumeration + capture (`windows-capture`, `xcap`).
- `src/stream.rs` — compositing/JPEG/band streaming worker, adaptive quality, preview, stats.
- `src/input.rs` — Windows input injection (`user32` via `windows` crate); Linux stub.
- `src/events.rs` — internal event/stat structures shared by workers and UI.
- `assets/` — embedded window/tray icons and Windows `.ico`.
- `linux/99-tactility-screen-streamer.rules` — udev rule for non-root USB access.
- `vendor/xcap/` — vendored xcap 0.11.0 (Apache-2.0) with the KDE portal fallback patch; see
  `vendor/xcap/LOCAL-CHANGES.md`.
- `docs/` — setup guides linked from the Tab5 Screen Streamer app.

## License

GPL-3.0-only (see `LICENSE.md`). Wire protocol compatibility with the MIT-licensed upstream
Tab5-Screen-Streamer docs; see `THIRD-PARTY-NOTICES.md` and
`LICENSE-Tab5-Screen-Streamer.txt`.
