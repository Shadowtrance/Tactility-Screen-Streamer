#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod capture;
mod events;
mod input;
mod protocol;
mod stream;
mod usb;

use std::io::Cursor;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use events::CoreEvent;
use stream::{ActiveStream, StreamConfig};
use usb::Link;

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|arg| arg == "--smoke-connect") {
        std::process::exit(smoke_connect());
    }
    if let Some(index) = args.iter().position(|arg| arg == "--smoke-stream-ms") {
        let ms = args
            .get(index + 1)
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(3000);
        std::process::exit(smoke_stream(ms));
    }

    let _instance_guard = match acquire_single_instance() {
        Some(guard) => guard,
        None => return Ok(()),
    };

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Tactility Screen Streamer")
        .with_inner_size([1020.0, 960.0])
        .with_min_inner_size([860.0, 620.0]);
    if let Some(icon) = load_icon() {
        viewport = viewport.with_icon(icon);
    }

    #[allow(unused_mut)]
    let mut options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    // winit's native Wayland backend cannot hide/show or unminimize a window
    // (`set_visible` is a no-op), which breaks hide-to-tray and restoring from
    // the tray icon. Under Wayland desktops that provide XWayland (KDE, GNOME),
    // use the X11 backend so hide/show works; screen capture still goes through
    // the Wayland portal/PipeWire path and is unaffected.
    #[cfg(target_os = "linux")]
    if has_x11_display() {
        options.event_loop_builder = Some(Box::new(|builder| {
            use winit::platform::x11::EventLoopBuilderExtX11;
            builder.with_x11();
        }));
    }

    eframe::run_native(
        "Tactility Screen Streamer",
        options,
        Box::new(|cc| Ok(Box::new(app::ScreenStreamerApp::new(cc)))),
    )
}

#[cfg(target_os = "linux")]
fn has_x11_display() -> bool {
    std::env::var_os("DISPLAY").is_some_and(|value| !value.is_empty())
}

fn load_icon() -> Option<Arc<egui::IconData>> {
    let bytes = include_bytes!("../assets/icon.png");
    let decoder = png::Decoder::new(Cursor::new(bytes));
    let mut reader = decoder.read_info().ok()?;
    let mut buffer = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buffer).ok()?;
    let raw = &buffer[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for chunk in raw.chunks_exact(3) {
                out.extend_from_slice(chunk);
                out.push(255);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for &g in raw {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for chunk in raw.chunks_exact(2) {
                out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
            }
            out
        }
        png::ColorType::Indexed => {
            return None;
        }
    };
    Some(Arc::new(egui::IconData {
        rgba,
        width: info.width,
        height: info.height,
    }))
}

fn smoke_connect() -> i32 {
    let (tx, rx) = mpsc::channel();
    match Link::connect(tx, Arc::new(|| {})) {
        Ok(link) => {
            while let Ok(event) = rx.try_recv() {
                print_smoke_event(&event);
            }
            let info = link.inner().current_info();
            match info {
                Some(info) => {
                    println!(
                        "SMOKE_OK: {}",
                        serde_json::to_string(&info).expect("serialize INFO")
                    );
                }
                None => {
                    eprintln!("SMOKE_ERR: no INFO after connect");
                    link.shutdown();
                    return 1;
                }
            }
            link.shutdown();
            0
        }
        Err(error) => {
            eprintln!("SMOKE_ERR: {error}");
            1
        }
    }
}

fn smoke_stream(ms: u64) -> i32 {
    let (tx, rx) = mpsc::channel();
    let link = match Link::connect(tx, Arc::new(|| {})) {
        Ok(link) => link,
        Err(error) => {
            eprintln!("STREAM_SMOKE_ERR: connect: {error}");
            return 1;
        }
    };
    let info = match link.inner().current_info() {
        Some(info) => info,
        None => {
            eprintln!("STREAM_SMOKE_ERR: no INFO");
            link.shutdown();
            return 1;
        }
    };
    println!(
        "STREAM_SMOKE_INFO: {}",
        serde_json::to_string(&info).expect("serialize INFO")
    );

    let display_index = match capture::list_displays() {
        Ok(displays) => displays
            .iter()
            .find(|display| display.primary)
            .or_else(|| displays.first())
            .map(|display| display.index)
            .unwrap_or(1),
        Err(error) => {
            eprintln!("STREAM_SMOKE_ERR: displays: {error}");
            link.shutdown();
            return 1;
        }
    };
    let config = Arc::new(StreamConfig::new(70, true, 10, false));
    let active = match ActiveStream::start(link.inner(), display_index, config) {
        Ok(active) => active,
        Err(error) => {
            eprintln!("STREAM_SMOKE_ERR: start: {error}");
            link.shutdown();
            return 1;
        }
    };

    let start = Instant::now();
    let mut failed = false;
    while start.elapsed() < Duration::from_millis(ms) {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(CoreEvent::StreamStats(stats)) => {
                println!(
                    "STREAM_STATS: fps={:.1} mbps={:.2} quality={} frames={} encode_ms={:.1} swap_ms={:.1} capture_fps={:.1}",
                    stats.fps,
                    stats.mbps,
                    stats.quality,
                    stats.frames,
                    stats.encode_ms,
                    stats.swap_ms,
                    stats.capture_fps
                );
            }
            Ok(CoreEvent::StreamStopped(reason)) => {
                eprintln!("STREAM_SMOKE_ERR: stopped: {reason}");
                failed = true;
                break;
            }
            Ok(other) => print_smoke_event(&other),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    active.stop();
    let end = Instant::now();
    while end.elapsed() < Duration::from_millis(100) {
        match rx.try_recv() {
            Ok(CoreEvent::StreamStopped(_)) => break,
            Ok(event) => print_smoke_event(&event),
            Err(_) => break,
        }
    }
    link.shutdown();
    if failed {
        1
    } else {
        println!("STREAM_SMOKE_DONE");
        0
    }
}

struct SingleInstanceGuard {
    #[cfg(target_os = "windows")]
    _handle: windows::Win32::Foundation::HANDLE,
}

#[cfg(target_os = "windows")]
fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };

    let mutex_name: Vec<u16> = "Local\\TactilityScreenStreamer.SingleInstance\0"
        .encode_utf16()
        .collect();
    let handle = unsafe { CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr())) }.ok()?;
    let already_running = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if already_running {
        unsafe {
            let _ = CloseHandle(handle);
        }
        let title: Vec<u16> = "Tactility Screen Streamer\0".encode_utf16().collect();
        if let Ok(hwnd) = unsafe { FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) } {
            if !hwnd.0.is_null() {
                unsafe {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    let _ = ShowWindow(hwnd, SW_SHOW);
                    let _ = SetForegroundWindow(hwnd);
                }
            }
        }
        None
    } else {
        Some(SingleInstanceGuard { _handle: handle })
    }
}

#[cfg(not(target_os = "windows"))]
fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    Some(SingleInstanceGuard {})
}

fn print_smoke_event(event: &CoreEvent) {
    if let CoreEvent::Log(level, message) = event {
        match level {
            events::LogLevel::Info => eprintln!("info: {message}"),
            events::LogLevel::Warn => eprintln!("warn: {message}"),
            events::LogLevel::Error => eprintln!("error: {message}"),
        }
    }
}
