use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayInfo {
    /// One-based monitor index, matching the Windows monitor enumeration order.
    pub index: usize,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
    pub primary: bool,
}

pub struct RawFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub struct DisplayThumbnail {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

fn make_thumbnail_from_rgba(width: u32, height: u32, rgba: &[u8]) -> Option<DisplayThumbnail> {
    if width == 0 || height == 0 || rgba.len() < (width as usize * height as usize * 4) {
        return None;
    }
    let target_w = 320usize;
    let target_h = 180usize;
    let target_aspect = target_w as f64 / target_h as f64;
    let src_w = width as f64;
    let src_h = height as f64;
    let (crop_w, crop_h) = if src_w / src_h > target_aspect {
        (src_h * target_aspect, src_h)
    } else {
        (src_w, src_w / target_aspect)
    };
    let crop_x = (src_w - crop_w) * 0.5;
    let crop_y = (src_h - crop_h) * 0.5;
    let mut out = vec![0u8; target_w * target_h * 4];
    for ty in 0..target_h {
        let sy = ((crop_y + (ty as f64 + 0.5) * crop_h / target_h as f64).floor() as usize)
            .min(height as usize - 1);
        for tx in 0..target_w {
            let sx = ((crop_x + (tx as f64 + 0.5) * crop_w / target_w as f64).floor() as usize)
                .min(width as usize - 1);
            let src = (sy * width as usize + sx) * 4;
            let dst = (ty * target_w + tx) * 4;
            out[dst] = rgba[src];
            out[dst + 1] = rgba[src + 1];
            out[dst + 2] = rgba[src + 2];
            out[dst + 3] = 255;
        }
    }
    Some(DisplayThumbnail {
        width: target_w as u32,
        height: target_h as u32,
        rgba: out,
    })
}

pub struct SharedCapture {
    latest: Mutex<Option<Arc<RawFrame>>>,
    frames: AtomicU64,
}

impl SharedCapture {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            latest: Mutex::new(None),
            frames: AtomicU64::new(0),
        })
    }

    pub fn take_latest(&self) -> Option<Arc<RawFrame>> {
        self.latest.lock().ok().and_then(|mut latest| latest.take())
    }

    pub fn frame_count(&self) -> u64 {
        self.frames.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use std::error::Error;
    use std::mem::size_of;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use std::time::Duration;

    use windows_capture::capture::{
        CaptureControl, Context, GraphicsCaptureApiHandler,
    };
    use windows_capture::frame::Frame;
    use windows_capture::graphics_capture_api::InternalCaptureControl;
    use windows_capture::monitor::Monitor;
    use windows_capture::settings::{
        ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
        MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
    };
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM, RECT, TRUE};
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
        EnumDisplayMonitors, GetDIBits, GetMonitorInfoW, GetWindowDC, ReleaseDC, SelectObject,
        BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
        SRCCOPY,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetDesktopWindow;

    use super::{DisplayInfo, DisplayThumbnail, RawFrame, SharedCapture};

    struct WgCapture {
        shared: Arc<SharedCapture>,
    }

    impl GraphicsCaptureApiHandler for WgCapture {
        type Flags = Arc<SharedCapture>;
        type Error = Box<dyn Error + Send + Sync>;

        fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
            Ok(Self { shared: ctx.flags })
        }

        fn on_frame_arrived(
            &mut self,
            frame: &mut Frame,
            _capture_control: InternalCaptureControl,
        ) -> Result<(), Self::Error> {
            let frame_buffer = frame.buffer()?;
            let width = frame_buffer.width();
            let height = frame_buffer.height();
            let mut padding = Vec::new();
            let data = frame_buffer.as_nopadding_buffer(&mut padding);
            let rgba = data.to_vec();
            if let Ok(mut latest) = self.shared.latest.lock() {
                *latest = Some(Arc::new(RawFrame {
                    width,
                    height,
                    rgba,
                }));
            }
            self.shared.frames.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }

        fn on_closed(&mut self) -> Result<(), Self::Error> {
            Ok(())
        }
    }

    pub struct CaptureSession {
        control: CaptureControl<WgCapture, Box<dyn Error + Send + Sync>>,
    }

    impl CaptureSession {
        pub fn stop(self) -> Result<(), String> {
            self.control
                .stop()
                .map_err(|error| format!("stop Windows capture failed: {error}"))
        }
    }

    pub fn start_capture(
        display_index: usize,
        shared: Arc<SharedCapture>,
    ) -> Result<CaptureSession, String> {
        // Seed the stream with one immediate GDI frame. WGC only emits updates when the
        // desktop changes, so without this a static desktop can stay blank until something moves.
        if let Ok(display) = list_displays()
            .and_then(|displays| {
                displays
                    .into_iter()
                    .find(|display| display.index == display_index)
                    .ok_or_else(|| format!("display {display_index} not found"))
            })
            .and_then(|display| grab_screen_frame(display.x, display.y, display.width, display.height))
        {
            if let Ok(mut latest) = shared.latest.lock() {
                *latest = Some(Arc::new(display));
            }
            shared.frames.fetch_add(1, Ordering::Relaxed);
        }

        let monitor = Monitor::from_index(display_index)
            .map_err(|error| format!("display {display_index} not found: {error}"))?;
        let settings = Settings::new(
            monitor,
            CursorCaptureSettings::WithCursor,
            DrawBorderSettings::WithoutBorder,
            SecondaryWindowSettings::Exclude,
            MinimumUpdateIntervalSettings::Custom(Duration::from_millis(16)),
            DirtyRegionSettings::Default,
            ColorFormat::Rgba8,
            shared,
        );
        let control = WgCapture::start_free_threaded(settings)
            .map_err(|error| format!("Windows Graphics Capture failed: {error}"))?;
        Ok(CaptureSession { control })
    }

    struct EnumState {
        displays: Vec<DisplayInfo>,
    }

    unsafe extern "system" fn enum_monitor_callback(
        monitor: HMONITOR,
        _hdc: HDC,
        _clip: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        let state = &mut *(data.0 as *mut EnumState);
        let mut info = MONITORINFOEXW {
            monitorInfo: MONITORINFO {
                cbSize: size_of::<MONITORINFOEXW>() as u32,
                rcMonitor: RECT::default(),
                rcWork: RECT::default(),
                dwFlags: 0,
            },
            szDevice: [0; 32],
        };
        if GetMonitorInfoW(monitor, &mut info.monitorInfo as *mut MONITORINFO).as_bool() {
            let rect = info.monitorInfo.rcMonitor;
            let name_len = info
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(info.szDevice.len());
            let device_name = String::from_utf16_lossy(&info.szDevice[..name_len]);
            let index = state.displays.len() + 1;
            let primary = (info.monitorInfo.dwFlags & 1) != 0; // MONITORINFOF_PRIMARY
            state.displays.push(DisplayInfo {
                index,
                name: device_name,
                width: (rect.right - rect.left).max(0) as u32,
                height: (rect.bottom - rect.top).max(0) as u32,
                x: rect.left,
                y: rect.top,
                primary,
            });
        }
        TRUE
    }

    fn grab_screen_frame(x: i32, y: i32, width: u32, height: u32) -> Result<RawFrame, String> {
        if width == 0 || height == 0 {
            return Err("empty display bounds".to_string());
        }
        let width_i = width as i32;
        let height_i = height as i32;
        let buffer_size = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| "display too large".to_string())?;
        let mut rgba = vec![0u8; buffer_size];

        unsafe {
            let desktop: HWND = GetDesktopWindow();
            let screen_dc = GetWindowDC(Some(desktop));
            if screen_dc.0.is_null() {
                return Err("GetWindowDC failed".to_string());
            }
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            if mem_dc.0.is_null() {
                let _ = ReleaseDC(Some(desktop), screen_dc);
                return Err("CreateCompatibleDC failed".to_string());
            }
            let bitmap = CreateCompatibleBitmap(screen_dc, width_i, height_i);
            if bitmap.0.is_null() {
                let _ = DeleteDC(mem_dc);
                let _ = ReleaseDC(Some(desktop), screen_dc);
                return Err("CreateCompatibleBitmap failed".to_string());
            }
            let old_object = SelectObject(mem_dc, bitmap.into());
            let copy_result = BitBlt(
                mem_dc,
                0,
                0,
                width_i,
                height_i,
                Some(screen_dc),
                x,
                y,
                SRCCOPY,
            );
            let mut result = Err("BitBlt failed".to_string());
            if copy_result.is_ok() {
                let mut bitmap_info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: width_i,
                        biHeight: -height_i,
                        biPlanes: 1,
                        biBitCount: 32,
                        biSizeImage: buffer_size as u32,
                        biCompression: 0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let lines = GetDIBits(
                    mem_dc,
                    bitmap,
                    0,
                    height,
                    Some(rgba.as_mut_ptr().cast()),
                    &mut bitmap_info,
                    DIB_RGB_COLORS,
                );
                if lines > 0 {
                    for pixel in rgba.chunks_exact_mut(4) {
                        pixel.swap(0, 2);
                        pixel[3] = 255;
                    }
                    result = Ok(RawFrame {
                        width,
                        height,
                        rgba,
                    });
                }
            }
            if !old_object.0.is_null() {
                SelectObject(mem_dc, old_object);
            }
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(Some(desktop), screen_dc);
            result
        }
    }

    pub fn list_displays() -> Result<Vec<DisplayInfo>, String> {
        let mut state = EnumState {
            displays: Vec::new(),
        };
        unsafe {
            EnumDisplayMonitors(
                None,
                None,
                Some(enum_monitor_callback),
                LPARAM((&mut state as *mut EnumState) as isize),
            )
            .ok()
            .map_err(|error| format!("display enumeration failed: {error}"))?;
        }
        for display in &mut state.displays {
            if let Ok(monitor) = Monitor::from_index(display.index) {
                if let Ok(friendly) = monitor.name() {
                    if !friendly.trim().is_empty() {
                        display.name = friendly;
                    }
                }
            }
        }
        Ok(state.displays)
    }

    pub fn capture_display_thumbnail(display: &DisplayInfo) -> Option<DisplayThumbnail> {
        let frame = grab_screen_frame(display.x, display.y, display.width, display.height).ok()?;
        super::make_thumbnail_from_rgba(frame.width, frame.height, &frame.rgba)
    }
}

#[cfg(target_os = "linux")]
mod platform_linux {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use xcap::{Monitor, VideoRecorder};

    use super::{DisplayInfo, DisplayThumbnail, RawFrame, SharedCapture};

    pub struct CaptureSession {
        stop: Arc<AtomicBool>,
        thread: Mutex<Option<JoinHandle<()>>>,
    }

    impl CaptureSession {
        pub fn stop(self) -> Result<(), String> {
            self.stop.store(true, Ordering::SeqCst);
            if let Ok(mut slot) = self.thread.lock() {
                if let Some(thread) = slot.take() {
                    let _ = thread.join();
                }
            }
            Ok(())
        }
    }

    pub fn list_displays() -> Result<Vec<DisplayInfo>, String> {
        let monitors = Monitor::all().map_err(|error| format!("display enumeration failed: {error}"))?;
        let mut result = Vec::with_capacity(monitors.len());
        for (position, monitor) in monitors.iter().enumerate() {
            let name = monitor
                .friendly_name()
                .or_else(|_| monitor.name())
                .unwrap_or_else(|_| format!("Display {}", position + 1));
            result.push(DisplayInfo {
                index: position + 1,
                name,
                width: monitor.width().unwrap_or(0),
                height: monitor.height().unwrap_or(0),
                x: monitor.x().unwrap_or(0),
                y: monitor.y().unwrap_or(0),
                primary: monitor.is_primary().unwrap_or(false),
            });
        }
        Ok(result)
    }

    pub fn capture_display_thumbnail(display: &DisplayInfo) -> Option<DisplayThumbnail> {
        let monitors = Monitor::all().ok()?;
        let monitor = monitors.get(display.index.saturating_sub(1))?;
        let image = monitor.capture_image().ok()?;
        super::make_thumbnail_from_rgba(image.width(), image.height(), image.as_raw())
    }

    pub fn start_capture(
        display_index: usize,
        shared: Arc<SharedCapture>,
    ) -> Result<CaptureSession, String> {
        let monitors = Monitor::all().map_err(|error| format!("display enumeration failed: {error}"))?;
        let monitor = monitors
            .get(display_index.saturating_sub(1))
            .cloned()
            .ok_or_else(|| format!("display {display_index} not found"))?;
        let (recorder, receiver) = monitor
            .video_recorder()
            .map_err(|error| format!("screen capture setup failed: {error}"))?;
        recorder
            .start()
            .map_err(|error| format!("screen capture start failed: {error}"))?;

        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let thread_shared = shared;
        let thread = thread::spawn(move || {
            capture_thread(thread_stop, thread_shared, recorder, receiver);
        });

        Ok(CaptureSession {
            stop,
            thread: Mutex::new(Some(thread)),
        })
    }

    fn capture_thread(
        stop: Arc<AtomicBool>,
        shared: Arc<SharedCapture>,
        recorder: VideoRecorder,
        receiver: xcap::FrameReceiver,
    ) {
        while !stop.load(Ordering::SeqCst) {
            match receiver.recv_timeout(Duration::from_millis(100)) {
                Ok(frame) => {
                    if frame.width > 0 && frame.height > 0 && !frame.raw.is_empty() {
                        if let Ok(mut latest) = shared.latest.lock() {
                            *latest = Some(Arc::new(RawFrame {
                                width: frame.width,
                                height: frame.height,
                                rgba: frame.raw,
                            }));
                        }
                        shared.frames.fetch_add(1, Ordering::Relaxed);
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        let _ = recorder.stop();
    }
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
mod platform_fallback {
    use std::sync::Arc;

    use super::{DisplayInfo, DisplayThumbnail, SharedCapture};

    pub struct CaptureSession;

    impl CaptureSession {
        pub fn stop(self) -> Result<(), String> {
            Ok(())
        }
    }

    pub fn start_capture(
        _display_index: usize,
        _shared: Arc<SharedCapture>,
    ) -> Result<CaptureSession, String> {
        Err("native screen capture is not implemented for this OS yet".to_string())
    }

    pub fn list_displays() -> Result<Vec<DisplayInfo>, String> {
        Err("native display enumeration is not implemented for this OS yet".to_string())
    }

    pub fn capture_display_thumbnail(_display: &DisplayInfo) -> Option<DisplayThumbnail> {
        None
    }
}

#[cfg(target_os = "windows")]
pub use platform::{
    capture_display_thumbnail, list_displays, start_capture, CaptureSession,
};
#[cfg(target_os = "linux")]
pub use platform_linux::{
    capture_display_thumbnail, list_displays, start_capture, CaptureSession,
};
#[cfg(not(any(target_os = "windows", target_os = "linux")))]
pub use platform_fallback::{
    capture_display_thumbnail, list_displays, start_capture, CaptureSession,
};
