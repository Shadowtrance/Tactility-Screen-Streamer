# USB Monitor setup

Use the Tab5 as a regular secondary display with no streaming app or driver to install on the
Tab5 side. The USB Monitor modes are part of Tactility's **Screen Streamer** app and use the
same USB-A to USB-A cable connection.

## 1. Choose the adapter on the Tab5

Open **Screen Streamer** on the Tab5, choose **USB Monitor** and select the adapter for your
computer under **Options**:

- **DisplayLink** — Windows and Linux. Uses the standard DisplayLink driver, which Windows
  installs automatically (Linux needs the in-kernel `udl`/DisplayLink support).
- **Generic USB Display (GUD)** — Linux only. Uses the `gud` driver built into Linux kernels.

## 2. Connect the Tab5

Connect the Tab5 to your computer with a USB-A to USB-A cable using the Tab5's USB-A port.

## 3. Start

1. Tap **Start** on the Tab5. It shows a waiting screen.
2. The Tab5 appears on your computer as a USB display adapter. Add/enable it as a display in
   your operating system's display settings (for example **Settings → Display** on Windows or
   **System Settings → Display Configuration** on KDE Plasma).

To stop, open the bottom-right corner menu on the Tab5 and choose **Close** or **Exit**, or
hold three fingers on the screen.

If your computer does not see the display, try a different USB cable/port and make sure the
adapter option matches your OS (GUD is Linux-only).
