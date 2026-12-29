use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use jpeg_encoder::{ColorType, Encoder};

use crate::capture::{start_capture, CaptureSession, RawFrame, SharedCapture};
use crate::events::{
    CoreEvent, LogLevel, PreviewFrame, StreamStats,
};
use crate::protocol::{
    clear_message, display_power_message, draw_direct_jpeg_message, swap_message, Info,
};
use crate::usb::{send_video_messages, Inner};

pub struct StreamConfig {
    pub max_quality: AtomicU8,
    pub auto_quality: AtomicBool,
    pub target_mbps: AtomicU32,
    pub show_preview: AtomicBool,
    pub force_redraw: AtomicBool,
}

impl StreamConfig {
    pub fn new(max_quality: u8, auto_quality: bool, target_mbps: u32, show_preview: bool) -> Self {
        Self {
            max_quality: AtomicU8::new(max_quality.clamp(20, 95)),
            auto_quality: AtomicBool::new(auto_quality),
            target_mbps: AtomicU32::new(target_mbps.clamp(1, 30)),
            show_preview: AtomicBool::new(show_preview),
            force_redraw: AtomicBool::new(false),
        }
    }
}

pub struct ActiveStream {
    stop: Arc<AtomicBool>,
    capture: Option<CaptureSession>,
    worker: Option<JoinHandle<()>>,
    inner: Arc<Inner>,
    stopped: bool,
}

impl ActiveStream {
    pub fn start(
        inner: Arc<Inner>,
        display_index: usize,
        config: Arc<StreamConfig>,
    ) -> Result<Self, String> {
        let info = inner
            .current_info()
            .ok_or_else(|| "device info is not available".to_string())?;
        if !inner.is_running() {
            return Err("USB link is not active".to_string());
        }

        let shared = SharedCapture::new();
        let capture = start_capture(display_index, shared.clone())?;
        let stop = Arc::new(AtomicBool::new(false));

        let worker_inner = inner.clone();
        let worker_shared = shared;
        let worker_stop = stop.clone();
        let worker = thread::spawn(move || {
            stream_loop(worker_inner, worker_shared, worker_stop, config, info);
        });

        Ok(Self {
            stop,
            capture: Some(capture),
            worker: Some(worker),
            inner,
            stopped: false,
        })
    }

    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        self.stop.store(true, Ordering::SeqCst);
        if let Some(capture) = self.capture.take() {
            if let Err(error) = capture.stop() {
                self.inner.emit_log(LogLevel::Warn, error);
            }
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for ActiveStream {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn stream_loop(
    inner: Arc<Inner>,
    shared: Arc<SharedCapture>,
    stop: Arc<AtomicBool>,
    config: Arc<StreamConfig>,
    info: Info,
) {
    let panel_w = info.panel_width.max(2) as usize;
    let panel_h = info.panel_height.max(2) as usize;
    let align = info.direct_align.max(1) as usize;
    let max_fps = info.max_fps.clamp(1, 60) as u32;
    let swap_window = info.swap_window.max(1) as usize;

    let bands = build_bands(panel_h, align);
    inner.emit_log(
        LogLevel::Info,
        format!(
            "layout {panel_w}x{panel_h}, orientation {}, {} JPEG bands",
            info.orientation % 4,
            bands.len()
        ),
    );

    let clear_seq = inner.next_video_seq();
    if let Err(error) =
        send_video_messages(&inner, &[clear_message(clear_seq, info.epoch)])
    {
        let message = format!("stream start failed: {error}");
        inner.emit_log(LogLevel::Error, &message);
        inner.send_event(CoreEvent::StreamStopped(message));
        return;
    }

    let mut rgb = vec![0u8; panel_w * panel_h * 3];
    let mut has_frame = false;
    let mut mapping: Vec<u32> = Vec::new();
    let mut mapped_source = (0u32, 0u32);
    let mut outstanding: VecDeque<(u32, Receiver<Instant>, Instant)> = VecDeque::new();
    let mut consecutive_swap_timeouts = 0u32;
    let mut need_power_on = true;

    let mut quality = config.max_quality.load(Ordering::Relaxed).clamp(20, 95);
    let min_interval = Duration::from_secs_f64(1.0 / max_fps as f64 * 0.9);

    let mut rate_bytes = 0u64;
    let mut rate_start = Instant::now();
    let mut stats_start = Instant::now();
    let mut stats_frames = 0u64;
    let mut stats_bytes = 0u64;
    let mut stats_encode_ms = 0.0f64;
    let mut stats_encode_count = 0u64;
    let mut stats_swap_ms = 0.0f64;
    let mut stats_swap_count = 0u64;
    let mut total_frames = 0u64;
    let mut last_frame_start: Option<Instant> = None;
    let mut last_capture_count = shared.frame_count();
    let mut last_preview_at = Instant::now();
    let mut stop_reason = String::from("stopped");

    let result = 'outer: loop {
        if stop.load(Ordering::SeqCst) || !inner.is_running() {
            break Ok(());
        }

        let stats_elapsed = stats_start.elapsed().as_secs_f64();
        if stats_elapsed >= 1.0 {
            let capture_count = shared.frame_count();
            let capture_fps =
                capture_count.saturating_sub(last_capture_count) as f64 / stats_elapsed;
            last_capture_count = capture_count;
            let stats = StreamStats {
                fps: stats_frames as f64 / stats_elapsed,
                mbps: stats_bytes as f64 / stats_elapsed / 1_000_000.0,
                quality,
                frames: total_frames,
                encode_ms: stats_encode_ms / stats_encode_count.max(1) as f64,
                swap_ms: stats_swap_ms / stats_swap_count.max(1) as f64,
                capture_fps,
            };
            inner.send_event(CoreEvent::StreamStats(stats));
            stats_start = Instant::now();
            stats_frames = 0;
            stats_bytes = 0;
            stats_encode_ms = 0.0;
            stats_encode_count = 0;
            stats_swap_ms = 0.0;
            stats_swap_count = 0;
        }

        while outstanding.len() >= swap_window
            && !stop.load(Ordering::SeqCst)
            && inner.is_running()
        {
            match wait_for_swap_slot(&inner, &mut outstanding, &stop) {
                SwapWait::Completed(swap_ms) => {
                    consecutive_swap_timeouts = 0;
                    stats_swap_ms += swap_ms;
                    stats_swap_count += 1;
                }
                SwapWait::TimedOut => {
                    consecutive_swap_timeouts += 1;
                    if consecutive_swap_timeouts >= 3 {
                        let message = "SWAP_DONE timeout (3/3)".to_string();
                        inner.emit_log(LogLevel::Error, &message);
                        break 'outer Err(message);
                    }
                    inner.emit_log(
                        LogLevel::Warn,
                        format!(
                            "SWAP_DONE timeout ({}/3), continuing",
                            consecutive_swap_timeouts
                        ),
                    );
                }
                SwapWait::Stopped => break,
            }
        }
        if stop.load(Ordering::SeqCst) || !inner.is_running() {
            break Ok(());
        }

        let force_redraw = config.force_redraw.swap(false, Ordering::SeqCst);
        let new_frame = shared.take_latest();
        if new_frame.is_none() && (!force_redraw || !has_frame) {
            thread::sleep(Duration::from_millis(2));
            continue;
        }

        if let Some(last) = last_frame_start {
            if let Some(remaining) = min_interval.checked_sub(last.elapsed()) {
                thread::sleep(remaining);
            }
        }
        last_frame_start = Some(Instant::now());

        if let Some(frame) = new_frame {
            if mapped_source != (frame.width, frame.height) {
                mapping = build_mapping(
                    panel_w,
                    panel_h,
                    frame.width as usize,
                    frame.height as usize,
                    info.orientation,
                );
                mapped_source = (frame.width, frame.height);
            }
            composite_rgba_to_rgb(&frame.rgba, &mapping, &mut rgb);
            has_frame = true;
            if config.show_preview.load(Ordering::Relaxed)
                && last_preview_at.elapsed() >= Duration::from_millis(100)
            {
                send_preview(&inner, &frame);
                last_preview_at = Instant::now();
            }
        }

        let max_quality = config.max_quality.load(Ordering::Relaxed).clamp(20, 95);
        let auto_quality = config.auto_quality.load(Ordering::Relaxed);
        if !auto_quality {
            quality = max_quality;
        } else if quality > max_quality {
            quality = max_quality;
        } else if quality < 20 {
            quality = 20;
        }

        let encode_start = Instant::now();
        let mut band_jpegs: Vec<(u16, u16, Vec<u8>)> = Vec::with_capacity(bands.len());
        for &(y, rows) in &bands {
            let mut out = Vec::new();
            let start = y as usize * panel_w * 3;
            let end = (y + rows) as usize * panel_w * 3;
            match Encoder::new(&mut out, quality).encode(
                &rgb[start..end],
                panel_w as u16,
                rows as u16,
                ColorType::Rgb,
            ) {
                Ok(()) => band_jpegs.push((y, rows, out)),
                Err(error) => {
                    let message = format!("JPEG encode failed: {error}");
                    inner.emit_log(LogLevel::Error, &message);
                    break 'outer Err(message);
                }
            }
        }
        let encode_ms = encode_start.elapsed().as_secs_f64() * 1000.0;

        let mut messages = Vec::with_capacity(band_jpegs.len() + 2);
        let mut frame_bytes = 0usize;
        for (y, rows, jpeg) in &band_jpegs {
            messages.push(draw_direct_jpeg_message(
                inner.next_video_seq(),
                info.epoch,
                crate::protocol::target::BACK,
                *y,
                *rows,
                jpeg,
            ));
            frame_bytes += jpeg.len();
        }

        let swap_seq = inner.next_video_seq();
        messages.push(swap_message(swap_seq, info.epoch));
        if need_power_on {
            messages.push(display_power_message(
                inner.next_video_seq(),
                info.epoch,
                true,
            ));
            need_power_on = false;
        }

        let swap_receiver = inner.register_swap_waiter(swap_seq);
        if let Err(error) = send_video_messages(&inner, &messages) {
            inner.remove_swap_waiter(swap_seq);
            let message = format!("video send failed: {error}");
            inner.emit_log(LogLevel::Error, &message);
            break 'outer Err(message);
        }
        outstanding.push_back((swap_seq, swap_receiver, Instant::now()));

        if auto_quality {
            rate_bytes += frame_bytes as u64;
            let rate_elapsed = rate_start.elapsed().as_secs_f64();
            if rate_elapsed >= 0.5 {
                let target_bps =
                    config.target_mbps.load(Ordering::Relaxed).clamp(1, 30) as f64 * 1_000_000.0;
                let bytes_per_second = rate_bytes as f64 / rate_elapsed;
                if bytes_per_second > target_bps {
                    let reduce =
                        (((bytes_per_second / target_bps) - 1.0) * 20.0).ceil() as u8;
                    quality = quality.saturating_sub(reduce.max(1));
                } else if bytes_per_second < target_bps * 0.8 {
                    quality = quality.saturating_add(
                        if bytes_per_second < target_bps * 0.5 { 5 } else { 1 },
                    );
                }
                quality = quality.clamp(20, max_quality);
                rate_bytes = 0;
                rate_start = Instant::now();
            }
        } else {
            rate_bytes = 0;
            rate_start = Instant::now();
        }

        stats_frames += 1;
        stats_bytes += frame_bytes as u64;
        stats_encode_ms += encode_ms;
        stats_encode_count += 1;
        total_frames += 1;
    };

    if let Err(error) = result {
        stop_reason = error;
    }
    for (seq, _receiver, _sent) in outstanding.drain(..) {
        inner.remove_swap_waiter(seq);
    }
    inner.send_event(CoreEvent::StreamStopped(stop_reason));
}

enum SwapWait {
    Completed(f64),
    TimedOut,
    Stopped,
}

fn wait_for_swap_slot(
    inner: &Inner,
    outstanding: &mut VecDeque<(u32, Receiver<Instant>, Instant)>,
    stop: &AtomicBool,
) -> SwapWait {
    while let Some((seq, receiver, since)) = outstanding.front() {
        if stop.load(Ordering::SeqCst) || !inner.is_running() {
            return SwapWait::Stopped;
        }
        match receiver.recv_timeout(Duration::from_millis(50)) {
            Ok(done_at) => {
                let sent_at = *since;
                outstanding.pop_front();
                let swap_ms = done_at
                    .saturating_duration_since(sent_at)
                    .as_secs_f64()
                    * 1000.0;
                return SwapWait::Completed(swap_ms);
            }
            Err(RecvTimeoutError::Disconnected) => {
                outstanding.pop_front();
                return SwapWait::TimedOut;
            }
            Err(RecvTimeoutError::Timeout) => {
                if since.elapsed() >= Duration::from_secs(2) {
                    let seq = *seq;
                    outstanding.pop_front();
                    inner.remove_swap_waiter(seq);
                    return SwapWait::TimedOut;
                }
            }
        }
    }
    SwapWait::Completed(0.0)
}

fn build_bands(panel_h: usize, align: usize) -> Vec<(u16, u16)> {
    let count = 4usize;
    let step = align.max(((panel_h + count - 1) / count).div_ceil(align) * align);
    let mut bands = Vec::new();
    let mut y = 0usize;
    while y < panel_h {
        let rows = step.min(((panel_h - y) / align) * align);
        if rows == 0 {
            break;
        }
        bands.push((y as u16, rows as u16));
        y += step;
    }
    bands
}

fn build_mapping(
    panel_w: usize,
    panel_h: usize,
    src_w: usize,
    src_h: usize,
    orientation: u8,
) -> Vec<u32> {
    let rotation = orientation % 4;
    let rotated_w = if rotation % 2 == 1 { src_h } else { src_w };
    let rotated_h = if rotation % 2 == 1 { src_w } else { src_h };
    let scale = (panel_w as f64 / rotated_w as f64).min(panel_h as f64 / rotated_h as f64);
    let mut width = ((rotated_w as f64 * scale) / 2.0).floor() as isize * 2;
    let mut height = ((rotated_h as f64 * scale) / 2.0).floor() as isize * 2;
    width = width.max(2).min(panel_w as isize);
    height = height.max(2).min(panel_h as isize);
    let origin_x = (((panel_w as isize - width) / 2) / 2 * 2).max(0);
    let origin_y = (((panel_h as isize - height) / 2) / 2 * 2).max(0);

    let mut map = vec![u32::MAX; panel_w * panel_h];
    if src_w == 0 || src_h == 0 || width <= 0 || height <= 0 {
        return map;
    }

    let width_usize = width as usize;
    let height_usize = height as usize;
    for dy in 0..height_usize {
        let v = (dy as f64 + 0.5) / height_usize as f64;
        for dx in 0..width_usize {
            let u = (dx as f64 + 0.5) / width_usize as f64;
            let (su, sv) = match rotation {
                1 => (1.0 - v, u),
                2 => (1.0 - u, 1.0 - v),
                3 => (v, 1.0 - u),
                _ => (u, v),
            };
            let sx = ((su * src_w as f64).floor() as isize).clamp(0, src_w as isize - 1) as usize;
            let sy = ((sv * src_h as f64).floor() as isize).clamp(0, src_h as isize - 1) as usize;
            let dest_x = origin_x as usize + dx;
            let dest_y = origin_y as usize + dy;
            map[dest_y * panel_w + dest_x] = (sy * src_w + sx) as u32;
        }
    }
    map
}

fn composite_rgba_to_rgb(src_rgba: &[u8], map: &[u32], rgb: &mut [u8]) {
    let max_source = (src_rgba.len() / 4) as u32;
    for (index, &mapped) in map.iter().enumerate() {
        let dst = index * 3;
        if mapped == u32::MAX || mapped >= max_source {
            rgb[dst] = 0;
            rgb[dst + 1] = 0;
            rgb[dst + 2] = 0;
        } else {
            let src = mapped as usize * 4;
            rgb[dst] = src_rgba[src];
            rgb[dst + 1] = src_rgba[src + 1];
            rgb[dst + 2] = src_rgba[src + 2];
        }
    }
}

pub fn map_panel_to_source(
    info: &Info,
    src_w: u32,
    src_h: u32,
    panel_x: u16,
    panel_y: u16,
) -> Option<(f32, f32)> {
    if src_w == 0 || src_h == 0 {
        return None;
    }
    let rotation = info.orientation % 4;
    let src_w_f = src_w as f64;
    let src_h_f = src_h as f64;
    let rotated_w = if rotation % 2 == 1 { src_h_f } else { src_w_f };
    let rotated_h = if rotation % 2 == 1 { src_w_f } else { src_h_f };
    let scale = (info.panel_width as f64 / rotated_w).min(info.panel_height as f64 / rotated_h);
    let mut width = ((rotated_w * scale) / 2.0).floor() * 2.0;
    let mut height = ((rotated_h * scale) / 2.0).floor() * 2.0;
    width = width.max(2.0).min(info.panel_width as f64);
    height = height.max(2.0).min(info.panel_height as f64);
    let origin_x = (((info.panel_width as f64 - width) / 2.0) / 2.0).floor() * 2.0;
    let origin_y = (((info.panel_height as f64 - height) / 2.0) / 2.0).floor() * 2.0;
    let mut u = (panel_x as f64 + 0.5 - origin_x) / width;
    let mut v = (panel_y as f64 + 0.5 - origin_y) / height;
    u = u.clamp(0.0, 1.0);
    v = v.clamp(0.0, 1.0);
    let (su, sv) = match rotation {
        1 => (1.0 - v, u),
        2 => (1.0 - u, 1.0 - v),
        3 => (v, 1.0 - u),
        _ => (u, v),
    };
    Some((su as f32, sv as f32))
}

fn send_preview(inner: &Inner, frame: &RawFrame) {
    let src_w = frame.width as usize;
    let src_h = frame.height as usize;
    if src_w == 0 || src_h == 0 || frame.rgba.len() < src_w * src_h * 4 {
        return;
    }
    // Preview mirrors the raw captured display (upright), like the Electron video preview.
    let max_width = 480usize;
    let max_height = 270usize;
    let scale = (max_width as f64 / src_w as f64)
        .min(max_height as f64 / src_h as f64)
        .min(1.0);
    let thumb_w = ((src_w as f64 * scale).round() as usize).max(2);
    let thumb_h = ((src_h as f64 * scale).round() as usize).max(2);
    let mut rgba = vec![0u8; thumb_w * thumb_h * 4];
    for ty in 0..thumb_h {
        let sy = (ty * src_h / thumb_h).min(src_h - 1);
        for tx in 0..thumb_w {
            let sx = (tx * src_w / thumb_w).min(src_w - 1);
            let src = (sy * src_w + sx) * 4;
            let dst = (ty * thumb_w + tx) * 4;
            rgba[dst] = frame.rgba[src];
            rgba[dst + 1] = frame.rgba[src + 1];
            rgba[dst + 2] = frame.rgba[src + 2];
            rgba[dst + 3] = 255;
        }
    }
    inner.send_event(CoreEvent::Preview(PreviewFrame {
        width: thumb_w as u32,
        height: thumb_h as u32,
        rgba,
    }));
}
