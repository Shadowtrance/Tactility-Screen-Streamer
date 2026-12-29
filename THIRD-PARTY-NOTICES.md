# Third-party notices

Tactility Screen Streamer is licensed under GPL-3.0-only (see `LICENSE.md`).

Direct runtime components:

- **eframe / egui** — MIT OR Apache-2.0, Copyright (c) 2018-2026 Emil Ernerfeldt and contributors.
- **winit / glow / glutin** — Apache-2.0 OR MIT (Rust windowing/OpenGL stack).
- **nusb** — Apache-2.0 OR MIT, Copyright (c) 2023 Kevin Mehall. Used for native USB access.
- **jpeg-encoder** — (MIT OR Apache-2.0) AND IJG, Copyright (c) 2020-2026 Vincent Ströbel;
  derived from the IJG JPEG reference implementation.
- **png** — MIT OR Apache-2.0, Copyright (c) 2018 The png crate developers.
- **tray-icon / muda** — MIT OR Apache-2.0, Copyright (c) Tauri Programme within The Commons
  Conservancy.
- **ksni** — MIT, Copyright (c) 2022 Szymon P. (Linux StatusNotifierItem tray backend).
- **windows / windows-sys** — MIT OR Apache-2.0, Copyright (c) Microsoft Corporation.
- **windows-capture** — MIT, Copyright (c) NiiightmareXD (Windows Graphics Capture).
- **winresource** — MIT (Windows icon/resource embedding).
- **xcap** — Apache-2.0, Copyright (c) nashaofu (Linux X11/Wayland screen capture).
  Vendored in `vendor/xcap` (see `vendor/xcap/LICENSE`) with a small local patch: fall back to
  the XDG desktop portal + PipeWire when KWin's private screencast protocol is unavailable, and
  skip the interactive portal for thumbnail captures. Details in `vendor/xcap/LOCAL-CHANGES.md`.
- **pipewire / libspa (Rust bindings)** — MIT, Copyright (c) PipeWire authors.
- **serde / serde_json** — MIT OR Apache-2.0, Copyright (c) Eryn Wells and contributors.
- **Tab5-Screen-Streamer protocol documentation** — MIT, Copyright (c) 2026 Hiroki Kawakami.
  The wire protocol implemented in `src/protocol.rs` is compatible with the upstream protocol;
  see `LICENSE-Tab5-Screen-Streamer.txt`.

Transitive Rust dependencies are pinned in `Cargo.lock`; their license texts are available from
their respective crates and are compatible with GPL-3.0-only distribution. If you distribute a
compiled binary, include this notice, `LICENSE.md`, and `LICENSE-Tab5-Screen-Streamer.txt`.
