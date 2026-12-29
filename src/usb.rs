use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use nusb::descriptors::TransferType;
use nusb::transfer::{Bulk, Direction, In, Out};
use nusb::{DeviceInfo, Endpoint, Interface, MaybeFuture};

use crate::events::{CoreEvent, LogLevel, Rect, TouchPoint};
use crate::protocol::{
    channel_name, close_message, error_code_name, keep_alive_message, message_type, open_message,
    parse_info, parse_messages, set_brightness_message, set_input_mode_message, Info,
};

pub const VENDOR_ID: u16 = 0xf055;
pub const PRODUCT_ID: u16 = 0x1118;

const CONTROL_LENGTH: usize = 512;

pub type WakeFn = Arc<dyn Fn() + Send + Sync>;

pub struct Link {
    inner: Arc<Inner>,
    read_thread: Mutex<Option<JoinHandle<()>>>,
    keepalive_thread: Mutex<Option<JoinHandle<()>>>,
    interfaces: Mutex<Vec<Interface>>,
    closed: AtomicBool,
}

pub(crate) struct Inner {
    events: Sender<CoreEvent>,
    wake: WakeFn,
    running: AtomicBool,
    session_open: AtomicBool,
    info: Mutex<Option<Info>>,
    pending_open: (Mutex<Option<u32>>, Condvar),
    swap_waiters: Mutex<HashMap<u32, Sender<Instant>>>,
    control_seq: AtomicU32,
    video_seq: AtomicU32,
    last_activity_ms: AtomicU64,
    started: Instant,
    control_out: Mutex<Endpoint<Bulk, Out>>,
    video_out: Mutex<Endpoint<Bulk, Out>>,
    control_packet: usize,
    video_packet: usize,
}

impl Inner {
    fn next_control_seq(&self) -> u32 {
        self.control_seq.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(crate) fn next_video_seq(&self) -> u32 {
        self.video_seq.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(crate) fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub(crate) fn current_info(&self) -> Option<Info> {
        self.info.lock().ok().and_then(|info| info.clone())
    }

    pub(crate) fn send_event(&self, event: CoreEvent) {
        let _ = self.events.send(event);
        (self.wake)();
    }

    pub(crate) fn emit_log(&self, level: LogLevel, message: impl Into<String>) {
        self.send_event(CoreEvent::Log(level, message.into()));
    }

    pub(crate) fn register_swap_waiter(&self, seq: u32) -> Receiver<Instant> {
        let (sender, receiver) = mpsc::channel();
        if let Ok(mut waiters) = self.swap_waiters.lock() {
            waiters.insert(seq, sender);
        }
        receiver
    }

    pub(crate) fn remove_swap_waiter(&self, seq: u32) {
        if let Ok(mut waiters) = self.swap_waiters.lock() {
            waiters.remove(&seq);
        }
    }

    fn touch_activity(&self) {
        self.last_activity_ms
            .store(self.started.elapsed().as_millis() as u64, Ordering::Relaxed);
    }

    fn emit_info_update(&self) {
        if let Some(info) = self.current_info() {
            self.send_event(CoreEvent::Info(info));
        }
    }

    fn handle_control_data(&self, data: &[u8]) {
        for message in parse_messages(data) {
            match message.header.kind {
                message_type::INFO => match parse_info(&message.payload) {
                    Ok(info) => {
                        let matched_open = {
                            let (lock, cvar) = &self.pending_open;
                            let mut pending = lock.lock().unwrap();
                            if *pending == Some(message.header.seq) {
                                *pending = None;
                                cvar.notify_all();
                                true
                            } else {
                                false
                            }
                        };
                        if let Ok(mut slot) = self.info.lock() {
                            *slot = Some(info.clone());
                        }
                        if matched_open {
                            self.session_open.store(true, Ordering::SeqCst);
                            self.emit_log(
                                LogLevel::Info,
                                format!(
                                    "session open: panel {}x{}, orientation {}, {} fbs, swap window {}, max fps {}, epoch {}",
                                    info.panel_width,
                                    info.panel_height,
                                    info.orientation,
                                    info.framebuffers,
                                    info.swap_window,
                                    info.max_fps,
                                    info.epoch
                                ),
                            );
                        } else {
                            self.emit_log(
                                LogLevel::Info,
                                format!("INFO seq {}", message.header.seq),
                            );
                        }
                        self.send_event(CoreEvent::Info(info));
                    }
                    Err(error) => {
                        self.emit_log(LogLevel::Error, format!("invalid INFO: {error}"));
                    }
                },
                message_type::CLOSED => {
                    if self.session_open.swap(false, Ordering::SeqCst) {
                        self.send_event(CoreEvent::Closed(
                            "device closed the session".to_string(),
                        ));
                    } else {
                        self.emit_log(
                            LogLevel::Info,
                            "ignored EV_CLOSED from an earlier session",
                        );
                    }
                }
                message_type::ERROR => {
                    if message.payload.len() >= 4 {
                        self.emit_log(
                            LogLevel::Warn,
                            format!(
                                "device error: {} on {}, seq {}",
                                error_code_name(message.payload[1]),
                                channel_name(message.payload[0]),
                                message.header.seq
                            ),
                        );
                    }
                }
                message_type::SWAP_DONE => {
                    let done_at = Instant::now();
                    if let Ok(mut waiters) = self.swap_waiters.lock() {
                        if let Some(sender) = waiters.remove(&message.header.seq) {
                            let _ = sender.send(done_at);
                        }
                    }
                }
                message_type::MAX_FPS => {
                    if message.payload.len() >= 2 {
                        if let Ok(mut slot) = self.info.lock() {
                            if let Some(info) = slot.as_mut() {
                                info.max_fps =
                                    u16::from_le_bytes([message.payload[0], message.payload[1]]);
                                let max_fps = info.max_fps;
                                drop(slot);
                                self.emit_log(LogLevel::Info, format!("device max fps: {max_fps}"));
                                self.emit_info_update();
                            }
                        }
                    }
                }
                message_type::FORMAT => {
                    if let Some(&format) = message.payload.first() {
                        if let Ok(mut slot) = self.info.lock() {
                            if let Some(info) = slot.as_mut() {
                                info.pixel_format = format;
                                info.epoch = message.header.epoch;
                                drop(slot);
                                self.emit_log(
                                    LogLevel::Info,
                                    format!(
                                        "pixel format changed to {format}, epoch {}",
                                        message.header.epoch
                                    ),
                                );
                                self.emit_info_update();
                                self.send_event(CoreEvent::RedrawRequested);
                            }
                        }
                    }
                }
                message_type::ORIENTATION => {
                    if let Some(&orientation) = message.payload.first() {
                        if let Ok(mut slot) = self.info.lock() {
                            if let Some(info) = slot.as_mut() {
                                info.orientation = orientation;
                                drop(slot);
                                self.emit_log(
                                    LogLevel::Info,
                                    format!("orientation changed to {orientation}"),
                                );
                                self.emit_info_update();
                                self.send_event(CoreEvent::RedrawRequested);
                            }
                        }
                    }
                }
                message_type::OVERLAY => {
                    if message.payload.len() >= 10 {
                        let visible = message.payload[0] != 0;
                        let rect = Rect {
                            x: u16::from_le_bytes([message.payload[2], message.payload[3]]),
                            y: u16::from_le_bytes([message.payload[4], message.payload[5]]),
                            w: u16::from_le_bytes([message.payload[6], message.payload[7]]),
                            h: u16::from_le_bytes([message.payload[8], message.payload[9]]),
                        };
                        if let Ok(mut slot) = self.info.lock() {
                            if let Some(info) = slot.as_mut() {
                                info.overlay_visible = visible;
                                drop(slot);
                                self.emit_log(
                                    LogLevel::Info,
                                    format!(
                                        "device overlay {}",
                                        if visible {
                                            format!("visible ({}x{})", rect.w, rect.h)
                                        } else {
                                            "hidden".to_string()
                                        }
                                    ),
                                );
                                self.emit_info_update();
                                self.send_event(CoreEvent::Overlay { visible, rect });
                                if !visible {
                                    self.send_event(CoreEvent::RedrawRequested);
                                }
                            }
                        }
                    }
                }
                message_type::DAMAGE => {
                    if message.payload.len() >= 8 {
                        let rect = Rect {
                            x: u16::from_le_bytes([message.payload[0], message.payload[1]]),
                            y: u16::from_le_bytes([message.payload[2], message.payload[3]]),
                            w: u16::from_le_bytes([message.payload[4], message.payload[5]]),
                            h: u16::from_le_bytes([message.payload[6], message.payload[7]]),
                        };
                        self.emit_log(
                            LogLevel::Info,
                            format!(
                                "device damage {}x{} at {},{}",
                                rect.w, rect.h, rect.x, rect.y
                            ),
                        );
                        self.send_event(CoreEvent::Damage(rect));
                        self.send_event(CoreEvent::RedrawRequested);
                    }
                }
                message_type::BRIGHTNESS => {
                    if let Some(&brightness) = message.payload.first() {
                        if let Ok(mut slot) = self.info.lock() {
                            if let Some(info) = slot.as_mut() {
                                info.brightness = brightness;
                            }
                        }
                        self.send_event(CoreEvent::Brightness(brightness));
                        self.emit_info_update();
                    }
                }
                message_type::INPUT_MODE => {
                    if message.payload.len() >= 2 {
                        let target = message.payload[0];
                        let mode = message.payload[1];
                        if let Ok(mut slot) = self.info.lock() {
                            if let Some(info) = slot.as_mut() {
                                if (target as usize) < 2 {
                                    info.input_mode[target as usize] = mode;
                                    let mode_name = match mode {
                                        1 => "event",
                                        2 => "hid",
                                        _ => "none",
                                    };
                                    drop(slot);
                                    self.emit_log(
                                        LogLevel::Info,
                                        format!(
                                            "device input mode {}: {}",
                                            if target == 0 { "touch" } else { "keyboard" },
                                            mode_name
                                        ),
                                    );
                                    self.emit_info_update();
                                }
                            }
                        }
                    }
                }
                message_type::TOUCH => {
                    if message.payload.len() < 4 {
                        continue;
                    }
                    let count = message.payload[0].min(10) as usize;
                    let mut points = Vec::with_capacity(count);
                    for i in 0..count {
                        let offset = 4 + i * 8;
                        if offset + 8 > message.payload.len() {
                            break;
                        }
                        points.push(TouchPoint {
                            id: message.payload[offset],
                            x: u16::from_le_bytes([
                                message.payload[offset + 2],
                                message.payload[offset + 3],
                            ]),
                            y: u16::from_le_bytes([
                                message.payload[offset + 4],
                                message.payload[offset + 5],
                            ]),
                        });
                    }
                    self.send_event(CoreEvent::Touch(points));
                }
                message_type::KEY => {
                    if message.payload.len() < 8 {
                        continue;
                    }
                    let modifiers = message.payload[0];
                    let mut keys = Vec::new();
                    for &key in &message.payload[2..8] {
                        if key != 0 {
                            keys.push(key);
                        }
                    }
                    self.send_event(CoreEvent::Key { modifiers, keys });
                }
                _ => {}
            }
        }
    }
}

impl Link {
    pub fn connect(events: Sender<CoreEvent>, wake: WakeFn) -> Result<Self, String> {
        let candidates: Vec<DeviceInfo> = nusb::list_devices()
            .wait()
            .map_err(|error| format!("USB enumeration failed: {error}"))?
            .filter(|device| device.vendor_id() == VENDOR_ID && device.product_id() == PRODUCT_ID)
            .collect();

        let Some(device_info) = candidates.into_iter().next() else {
            return Err("Tactility Screen Streamer USB device (f055:1118) not found".to_string());
        };

        let device = device_info
            .open()
            .wait()
            .map_err(|error| format!("failed to open Tab5 USB device: {error}"))?;

        let interface_numbers = discover_interface_numbers(&device);
        let mut interfaces = Vec::new();
        for interface_number in &interface_numbers {
            let interface = device
                .claim_interface(*interface_number)
                .wait()
                .map_err(|error| {
                    format!("failed to claim USB interface {interface_number}: {error}")
                })?;
            interfaces.push(interface);
        }

        let control_out_intf = find_interface_for_endpoint(&interfaces, 0x01, Direction::Out)
            .ok_or_else(|| "USB interface with control OUT endpoint not found".to_string())?;
        let control_in_intf = find_interface_for_endpoint(&interfaces, 0x81, Direction::In)
            .ok_or_else(|| "USB interface with control IN endpoint not found".to_string())?;
        let video_out_intf = find_interface_for_endpoint(&interfaces, 0x02, Direction::Out)
            .ok_or_else(|| "USB interface with video OUT endpoint not found".to_string())?;

        let control_out = control_out_intf
            .endpoint::<Bulk, Out>(0x01)
            .map_err(|error| format!("failed to open control OUT endpoint: {error}"))?;
        let control_in = control_in_intf
            .endpoint::<Bulk, In>(0x81)
            .map_err(|error| format!("failed to open control IN endpoint: {error}"))?;
        let video_out = video_out_intf
            .endpoint::<Bulk, Out>(0x02)
            .map_err(|error| format!("failed to open video OUT endpoint: {error}"))?;

        let control_packet = control_out.max_packet_size();
        let video_packet = video_out.max_packet_size();

        let inner = Arc::new(Inner {
            events: events.clone(),
            wake,
            running: AtomicBool::new(true),
            session_open: AtomicBool::new(false),
            info: Mutex::new(None),
            pending_open: (Mutex::new(None), Condvar::new()),
            swap_waiters: Mutex::new(HashMap::new()),
            control_seq: AtomicU32::new(0),
            video_seq: AtomicU32::new(0),
            last_activity_ms: AtomicU64::new(0),
            started: Instant::now(),
            control_out: Mutex::new(control_out),
            video_out: Mutex::new(video_out),
            control_packet,
            video_packet,
        });

        inner.emit_log(
            LogLevel::Info,
            format!(
                "USB device opened ({}), interfaces {:?}, control EP 0x01/0x81, video EP 0x02, packet sizes {}/{}",
                device_info.product_string().unwrap_or("Tab5"),
                interface_numbers,
                control_packet,
                video_packet
            ),
        );

        let read_inner = inner.clone();
        let read_thread = thread::spawn(move || control_read_loop(read_inner, control_in));
        let keepalive_inner = inner.clone();
        let keepalive_thread = thread::spawn(move || keepalive_loop(keepalive_inner));

        let link = Self {
            inner,
            read_thread: Mutex::new(Some(read_thread)),
            keepalive_thread: Mutex::new(Some(keepalive_thread)),
            interfaces: Mutex::new(interfaces),
            closed: AtomicBool::new(false),
        };

        match open_session(&link.inner) {
            Ok(_) => Ok(link),
            Err(error) => {
                link.shutdown();
                Err(error)
            }
        }
    }

    pub fn inner(&self) -> Arc<Inner> {
        self.inner.clone()
    }

    pub fn set_brightness(&self, percent: u8) -> Result<(), String> {
        let seq = self.inner.next_control_seq();
        send_control(
            &self.inner,
            &set_brightness_message(seq, percent),
            Duration::from_millis(1000),
        )
    }

    pub fn set_input_mode(&self, target: u8, mode: u8) -> Result<(), String> {
        let seq = self.inner.next_control_seq();
        send_control(
            &self.inner,
            &set_input_mode_message(seq, target, mode),
            Duration::from_millis(1000),
        )
    }

    pub fn shutdown(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.inner.session_open.store(false, Ordering::SeqCst);
        self.inner.running.store(false, Ordering::SeqCst);
        let seq = self.inner.next_control_seq();
        let _ = send_control(
            &self.inner,
            &close_message(seq),
            Duration::from_millis(500),
        );

        if let Ok(mut slot) = self.read_thread.lock() {
            if let Some(thread) = slot.take() {
                let _ = thread.join();
            }
        }
        if let Ok(mut slot) = self.keepalive_thread.lock() {
            if let Some(thread) = slot.take() {
                let _ = thread.join();
            }
        }
        if let Ok(mut waiters) = self.inner.swap_waiters.lock() {
            waiters.clear();
        }
        if let Ok(mut interfaces) = self.interfaces.lock() {
            interfaces.clear();
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn open_session(inner: &Arc<Inner>) -> Result<Info, String> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut last_error = None;
    while Instant::now() < deadline {
        let seq = inner.next_control_seq();
        {
            let (lock, _) = &inner.pending_open;
            *lock.lock().unwrap() = Some(seq);
        }

        if let Err(error) = send_control(
            inner,
            &open_message(seq),
            Duration::from_millis(750),
        ) {
            let (lock, _) = &inner.pending_open;
            *lock.lock().unwrap() = None;
            last_error = Some(error);
            thread::sleep(Duration::from_millis(100));
            continue;
        }

        let (lock, cvar) = &inner.pending_open;
        let pending = lock.lock().unwrap();
        let (guard, timeout_result) = cvar
            .wait_timeout_while(pending, Duration::from_millis(200), |pending| {
                *pending == Some(seq)
            })
            .unwrap();
        let mut pending = guard;
        if *pending != Some(seq) {
            drop(pending);
            if let Some(info) = inner.current_info() {
                return Ok(info);
            }
        } else if timeout_result.timed_out() {
            *pending = None;
        }
    }
    Err(last_error.unwrap_or_else(|| "no INFO response from device".to_string()))
}

fn discover_interface_numbers(device: &nusb::Device) -> Vec<u8> {
    let Ok(active) = device.active_configuration() else {
        return vec![0, 1, 2];
    };

    let mut control_interface = None;
    let mut video_interface = None;
    let mut audio_interface = None;

    for interface_group in active.interfaces() {
        let alt = interface_group.first_alt_setting();
        let interface_number = alt.interface_number();
        let mut out1 = false;
        let mut in1 = false;
        let mut out2 = false;
        let mut out3 = false;
        for endpoint in alt.endpoints() {
            if endpoint.transfer_type() != TransferType::Bulk {
                continue;
            }
            match endpoint.address() {
                0x01 => out1 = true,
                0x81 => in1 = true,
                0x02 => out2 = true,
                0x03 => out3 = true,
                _ => {}
            }
        }
        if out1 && in1 {
            control_interface = Some(interface_number);
        }
        if out2 {
            video_interface = Some(interface_number);
        }
        if out3 {
            audio_interface = Some(interface_number);
        }
    }

    match (control_interface, video_interface, audio_interface) {
        (Some(control), Some(video), Some(audio)) => {
            let mut numbers = vec![control, video, audio];
            numbers.sort_unstable();
            numbers.dedup();
            numbers
        }
        _ => vec![0, 1, 2],
    }
}

fn find_interface_for_endpoint<'a>(
    interfaces: &'a [Interface],
    address: u8,
    direction: Direction,
) -> Option<&'a Interface> {
    interfaces.iter().find(|interface| {
        interface
            .descriptor()
            .map(|descriptor| {
                descriptor.endpoints().any(|endpoint| {
                    endpoint.address() == address && endpoint.direction() == direction
                })
            })
            .unwrap_or(false)
    })
}

fn control_read_loop(inner: Arc<Inner>, mut endpoint: Endpoint<Bulk, In>) {
    let buffer = endpoint.allocate(CONTROL_LENGTH);
    endpoint.submit(buffer);

    while inner.running.load(Ordering::SeqCst) {
        let Some(completion) = endpoint.wait_next_complete(Duration::from_millis(100)) else {
            continue;
        };

        match completion.status {
            Ok(()) => {
                let data = completion.buffer[..].to_vec();
                let next_buffer = completion.buffer;
                endpoint.submit(next_buffer);
                inner.handle_control_data(&data);
            }
            Err(error) => {
                if inner.running.load(Ordering::SeqCst) {
                    inner.running.store(false, Ordering::SeqCst);
                    inner.emit_log(LogLevel::Error, format!("control read failed: {error}"));
                    inner.send_event(CoreEvent::Closed(format!("control read failed: {error}")));
                }
                break;
            }
        }
    }
}

fn keepalive_loop(inner: Arc<Inner>) {
    while inner.running.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(100));
        if !inner.running.load(Ordering::SeqCst) {
            break;
        }
        let now = inner.started.elapsed().as_millis() as u64;
        let last = inner.last_activity_ms.load(Ordering::Relaxed);
        if now.saturating_sub(last) >= 1000 {
            let seq = inner.next_control_seq();
            if let Err(error) = send_control(
                &inner,
                &keep_alive_message(seq),
                Duration::from_millis(500),
            ) {
                inner.emit_log(LogLevel::Warn, format!("keepalive failed: {error}"));
            }
        }
    }
}

fn send_control(inner: &Inner, data: &[u8], timeout: Duration) -> Result<(), String> {
    inner.touch_activity();
    send_bulk_out(&inner.control_out, inner.control_packet, data, timeout)
}

fn send_bulk_out(
    endpoint: &Mutex<Endpoint<Bulk, Out>>,
    packet_size: usize,
    data: &[u8],
    timeout: Duration,
) -> Result<(), String> {
    let mut endpoint = endpoint
        .lock()
        .map_err(|_| "USB endpoint mutex poisoned".to_string())?;
    let completion = endpoint.transfer_blocking(data.to_vec().into(), timeout);
    completion
        .status
        .map_err(|error| format!("USB OUT failed: {error}"))?;

    if !data.is_empty() && packet_size > 0 && data.len() % packet_size == 0 {
        let zlp = endpoint.transfer_blocking(Vec::<u8>::new().into(), timeout);
        zlp.status
            .map_err(|error| format!("USB OUT ZLP failed: {error}"))?;
    }
    Ok(())
}

pub(crate) fn send_video_messages(
    inner: &Inner,
    messages: &[Vec<u8>],
) -> Result<(), String> {
    let limit = inner
        .current_info()
        .map(|info| info.max_message[1] as usize)
        .unwrap_or(32768)
        .max(4096);
    let mut batch = Vec::new();
    let flush = |batch: &mut Vec<u8>| -> Result<(), String> {
        if batch.is_empty() {
            return Ok(());
        }
        let data = std::mem::take(batch);
        send_bulk_out(
            &inner.video_out,
            inner.video_packet,
            &data,
            Duration::from_millis(1000),
        )
    };
    for message in messages {
        if message.len() > limit {
            return Err(format!(
                "video message {} exceeds limit {}",
                message.len(),
                limit
            ));
        }
        if batch.len() + message.len() > limit {
            flush(&mut batch)?;
        }
        batch.extend_from_slice(message);
    }
    flush(&mut batch)
}
