# PC App Streaming setup

Stream your computer's display to a Tab5 running Tactility's **Screen Streamer** app over USB.

## 1. Install Tactility Screen Streamer on your computer

Download the latest release for your OS from
[Tactility Screen Streamer releases](https://github.com/Shadowtrance/Tactility-Screen-Streamer/releases):

- **Windows:** download `TactilityScreenStreamer-windows-x64.exe` and run it. No installer or
  runtime is needed.
- **Linux:** download `TactilityScreenStreamer-linux-x64`, make it executable
  (`chmod +x TactilityScreenStreamer-linux-x64`) and run it. The desktop needs PipeWire
  (`libpipewire-0.3`) and `libxcb`, which are standard on KDE and GNOME.
  - First run on Linux needs USB access permission. Click **USB permissions** in the
    app's Device card and enter your password, or copy
    [`linux/99-tactility-screen-streamer.rules`](../linux/99-tactility-screen-streamer.rules)
    to `/etc/udev/rules.d/` and reconnect the Tab5.

## 2. Connect the Tab5

Connect the Tab5 to your computer with a USB-A to USB-A cable using the Tab5's USB-A port
(the port is switched into device mode while streaming).

## 3. Start streaming

1. On the Tab5, open **Screen Streamer**, choose **PC App Streaming** and tap **Start**.
   The Tab5 shows a waiting screen.
2. On the computer, open **Tactility Screen Streamer**, click **Connect Tab5**, choose the
   display to capture and click **Start Streaming**.
3. To stop, click **Stop Streaming** on the computer, or exit from the Tab5's bottom-right
   corner menu / three-finger hold.

## Notes

- **Linux Wayland (KDE Plasma 6 / GNOME):** starting the stream opens the desktop's
  screen-sharing portal dialog. Choose the monitor and approve it. The window runs under
  XWayland when available so hide-to-tray and tray restore work.
- **Tray:** closing the window asks **Minimize to tray** or **Quit** the first time (with a
  **Remember my choice** checkbox). The app keeps streaming while hidden in the tray.
- **Input:** the Tab5's touch screen works as a trackpad and a connected Tab5 Keyboard works
  as a keyboard by default. On Windows, enable **Touch** / **Keyboard** under Event input to
  inject input into the PC instead (Linux supports HID mode only).
- **USB Audio:** enable **USB Audio** on the Tab5 to expose the Tab5 as a USB speaker.
- **Settings:** stored as `settings.json` next to the executable when that folder is
  writable, otherwise in the per-user config folder.
