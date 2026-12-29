# Local changes to xcap 0.11.0

Source: `xcap` 0.11.0 from crates.io (Apache-2.0, see `LICENSE`). Only `src/` and the
manifest/build files are kept from the crate; examples and CI scripts were omitted.

Changes made for Tab5 Streamer PC:

1. **KDE Plasma 6 Wayland fallback** (`src/linux/wayland/video_recorder.rs`):
   Under a KDE session, try the native `zkde_screencast_unstable_v1` stream first. If KWin
   does not expose that private protocol (Plasma 6), log and fall through to the existing
   XDG desktop portal + PipeWire path instead of failing with
   `KWin native screencast interface unavailable to this application`.
   `is_kde_session()` is made `pub(super)` for the next change.

2. **No interactive portal for screenshots/thumbnails** (`src/linux/wayland/capture.rs`):
   If `ext-image-copy-capture` fails on KDE, return the screencopy error instead of falling
   back to `WaylandVideoRecorder` (which would open an interactive portal screen-sharing
   prompt just to render a window-selector thumbnail).
