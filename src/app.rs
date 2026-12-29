use std::collections::HashMap;
use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
};

use eframe::egui::{
    self, Align, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame,
    Layout, Margin, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextStyle,
    TextureHandle, TextureOptions, Ui, Vec2,
};
use serde::{Deserialize, Serialize};

use crate::capture::{self, DisplayInfo};
use crate::events::{CoreEvent, LogLevel, PreviewFrame, StreamStats};
use crate::input::InputInjector;
use crate::protocol::{input_mode, Info};
use crate::stream::{
    map_panel_to_source, ActiveStream, StreamConfig,
};
use crate::usb::Link;

const BG: Color32 = Color32::from_rgb(15, 19, 25);
const CARD: Color32 = Color32::from_rgb(23, 29, 38);
const CARD_ALT: Color32 = Color32::from_rgb(29, 37, 48);
const BORDER: Color32 = Color32::from_rgb(43, 54, 69);
const TEXT: Color32 = Color32::from_rgb(230, 237, 245);
const MUTED: Color32 = Color32::from_rgb(147, 161, 179);
const ACCENT: Color32 = Color32::from_rgb(139, 123, 255);
const ACCENT_DARK: Color32 = Color32::from_rgb(111, 93, 242);
const GOOD: Color32 = Color32::from_rgb(73, 209, 138);
const WARN: Color32 = Color32::from_rgb(242, 184, 75);
const ERROR: Color32 = Color32::from_rgb(255, 107, 107);
const TILE_BG: Color32 = Color32::from_rgb(18, 24, 34);
const LOG_TEXT: Color32 = Color32::from_rgb(194, 206, 221);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CloseAction {
    HideToTray,
    Quit,
}

#[derive(Clone, Serialize, Deserialize, Default)]
struct SavedSettings {
    display_index: Option<usize>,
    quality: Option<u8>,
    show_preview: Option<bool>,
    auto_quality: Option<bool>,
    target_mbps: Option<u32>,
    touch_inject: Option<bool>,
    keyboard_inject: Option<bool>,
    close_action: Option<CloseAction>,
}

struct LogLine {
    level: LogLevel,
    timestamp: String,
    message: String,
}

#[derive(Clone, Copy, Debug)]
enum TrayAction {
    Show,
    Quit,
}

pub struct ScreenStreamerApp {
    event_tx: Sender<CoreEvent>,
    event_rx: Receiver<CoreEvent>,
    wake: crate::usb::WakeFn,
    connect_rx: Option<Receiver<Result<Link, String>>>,
    link: Option<Link>,
    info: Option<Info>,
    connecting: bool,

    displays: Vec<DisplayInfo>,
    display_thumbnails: HashMap<usize, TextureHandle>,
    selected_display_index: Option<usize>,
    displays_error: Option<String>,

    stream: Option<ActiveStream>,
    stream_config: Option<Arc<StreamConfig>>,
    stats: Option<StreamStats>,
    last_stats_text: String,

    quality: u8,
    auto_quality: bool,
    target_mbps: u32,
    show_preview: bool,
    preview_texture: Option<TextureHandle>,
    pending_preview: Option<PreviewFrame>,

    brightness: u8,
    pending_brightness: Option<u8>,
    brightness_dragging: bool,
    last_brightness_send: Instant,

    input_injector: InputInjector,
    touch_inject: bool,
    keyboard_inject: bool,
    applied_input_modes: [u8; 2],

    logs: Vec<LogLine>,
    settings_dirty: bool,
    restart_stream_after_events: bool,
    resume_stream_after_connect: bool,

    tray: Option<TrayIcon>,
    tray_rx: Option<Receiver<TrayAction>>,
    hidden_to_tray: bool,
    close_action: Option<CloseAction>,
    close_prompt_open: bool,
    close_remember: bool,
    quitting: bool,
}

impl ScreenStreamerApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        configure_fonts_and_style(&cc.egui_ctx);
        let (event_tx, event_rx) = mpsc::channel();
        let wake: crate::usb::WakeFn = {
            let ctx = cc.egui_ctx.clone();
            Arc::new(move || ctx.request_repaint())
        };
        let settings = load_settings();
        let input_injector = InputInjector::new();
        let caps = input_injector.capabilities().clone();

        let mut app = Self {
            event_tx,
            event_rx,
            wake,
            connect_rx: None,
            link: None,
            info: None,
            connecting: false,
            displays: Vec::new(),
            display_thumbnails: HashMap::new(),
            selected_display_index: None,
            displays_error: None,
            stream: None,
            stream_config: None,
            stats: None,
            last_stats_text: String::new(),
            quality: settings.quality.unwrap_or(70).clamp(20, 95),
            auto_quality: settings.auto_quality.unwrap_or(true),
            target_mbps: settings.target_mbps.unwrap_or(10).clamp(1, 30),
            show_preview: settings.show_preview.unwrap_or(true),
            preview_texture: None,
            pending_preview: None,
            brightness: 80,
            pending_brightness: None,
            brightness_dragging: false,
            last_brightness_send: Instant::now() - Duration::from_secs(1),
            input_injector,
            touch_inject: caps.touch && settings.touch_inject.unwrap_or(false),
            keyboard_inject: caps.keyboard && settings.keyboard_inject.unwrap_or(false),
            applied_input_modes: [input_mode::HID, input_mode::HID],
            logs: Vec::new(),
            settings_dirty: false,
            restart_stream_after_events: false,
            resume_stream_after_connect: false,
            tray: None,
            tray_rx: None,
            hidden_to_tray: false,
            close_action: settings.close_action,
            close_prompt_open: false,
            close_remember: false,
            quitting: false,
        };

        if let Some(index) = settings.display_index {
            app.selected_display_index = Some(index);
        }

        let (tray, tray_rx) = create_tray(&cc.egui_ctx);
        app.tray = tray;
        app.tray_rx = tray_rx;
        if app.tray.is_none() {
            app.log(
                LogLevel::Warn,
                "system tray unavailable; closing the window will quit",
            );
        } else if !can_hide_window() {
            app.log(
                LogLevel::Warn,
                "native Wayland cannot hide windows; closing will minimize instead",
            );
        }

        let caps = app.input_injector.capabilities().clone();
        app.log(
            LogLevel::Info,
            format!(
                "input injection: touch={}, keyboard={}{}",
                caps.touch,
                caps.keyboard,
                caps.reason
                    .as_ref()
                    .map(|reason| format!(" ({reason})"))
                    .unwrap_or_default()
            ),
        );
        app.refresh_displays(&cc.egui_ctx);
        app
    }

    fn log(&mut self, level: LogLevel, message: impl Into<String>) {
        self.logs.push(LogLine {
            level,
            timestamp: local_time_hms(),
            message: message.into(),
        });
        if self.logs.len() > 400 {
            let remove = self.logs.len() - 400;
            self.logs.drain(0..remove);
        }
    }

    fn save_settings(&mut self) {
        self.settings_dirty = true;
        let settings = SavedSettings {
            display_index: self.selected_display_index,
            quality: Some(self.quality),
            show_preview: Some(self.show_preview),
            auto_quality: Some(self.auto_quality),
            target_mbps: Some(self.target_mbps),
            touch_inject: Some(self.touch_inject),
            keyboard_inject: Some(self.keyboard_inject),
            close_action: self.close_action,
        };
        let Ok(json) = serde_json::to_string_pretty(&settings) else {
            return;
        };
        // Portable first: keep settings.json next to the executable. If that
        // directory is read-only (Program Files, /usr/bin, ...), fall back to
        // the per-user config directory instead.
        for path in [portable_settings_path(), user_settings_path()]
            .into_iter()
            .flatten()
        {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if fs::write(&path, &json).is_ok() {
                self.settings_dirty = false;
                break;
            }
        }
    }

    fn refresh_displays(&mut self, ctx: &egui::Context) {
        match capture::list_displays() {
            Ok(mut displays) => {
                displays.sort_by_key(|display| display.index);
                let still_valid = self
                    .selected_display_index
                    .map(|index| displays.iter().any(|display| display.index == index))
                    .unwrap_or(false);
                if !still_valid {
                    self.selected_display_index = displays
                        .iter()
                        .find(|display| display.primary)
                        .or_else(|| displays.first())
                        .map(|display| display.index);
                }
                self.display_thumbnails.clear();
                for display in &displays {
                    if let Some(thumb) = capture::capture_display_thumbnail(display) {
                        let image = egui::ColorImage::from_rgba_unmultiplied(
                            [thumb.width as usize, thumb.height as usize],
                            &thumb.rgba,
                        );
                        let texture = ctx.load_texture(
                            format!("display-thumb-{}", display.index),
                            image,
                            TextureOptions::LINEAR,
                        );
                        self.display_thumbnails.insert(display.index, texture);
                    }
                }
                let count = displays.len();
                self.displays = displays;
                self.displays_error = None;
                self.log(LogLevel::Info, format!("found {count} display(s)"));
            }
            Err(error) => {
                self.displays_error = Some(error.clone());
                self.displays.clear();
                self.display_thumbnails.clear();
                self.log(LogLevel::Error, format!("display list failed: {error}"));
            }
        }
    }

    fn selected_display(&self) -> Option<&DisplayInfo> {
        let index = self.selected_display_index?;
        self.displays.iter().find(|display| display.index == index)
    }

    fn select_display(&mut self, index: usize) {
        if self.selected_display_index == Some(index) {
            return;
        }
        self.selected_display_index = Some(index);
        let name = self
            .selected_display()
            .map(|display| display.name.clone())
            .unwrap_or_else(|| format!("Display {index}"));
        self.save_settings();
        self.log(LogLevel::Info, format!("capture source: {name}"));
        let was_streaming = self.stream.is_some();
        if was_streaming {
            self.stop_stream();
            self.start_stream();
        }
    }

    fn apply_input_modes(&mut self) {
        let Some(link) = self.link.as_ref() else {
            return;
        };
        let caps = self.input_injector.capabilities().clone();
        let touch_mode = if self.touch_inject && caps.touch {
            input_mode::EVENT
        } else {
            input_mode::HID
        };
        let keyboard_mode = if self.keyboard_inject && caps.keyboard {
            input_mode::EVENT
        } else {
            input_mode::HID
        };
        let mut messages = Vec::new();
        if self.applied_input_modes[0] != touch_mode {
            match link.set_input_mode(0, touch_mode) {
                Ok(()) => {
                    self.applied_input_modes[0] = touch_mode;
                    messages.push(format!(
                        "touch input mode: {}",
                        if touch_mode == input_mode::EVENT {
                            "Event (inject)"
                        } else {
                            "HID trackpad"
                        }
                    ));
                }
                Err(error) => messages.push(format!("warn:set input mode failed: {error}")),
            }
        }
        if self.applied_input_modes[1] != keyboard_mode {
            match link.set_input_mode(1, keyboard_mode) {
                Ok(()) => {
                    self.applied_input_modes[1] = keyboard_mode;
                    messages.push(format!(
                        "keyboard input mode: {}",
                        if keyboard_mode == input_mode::EVENT {
                            "Event (inject)"
                        } else {
                            "HID"
                        }
                    ));
                }
                Err(error) => messages.push(format!("warn:set input mode failed: {error}")),
            }
        }
        if touch_mode != input_mode::EVENT || keyboard_mode != input_mode::EVENT {
            self.input_injector.release();
        }
        // `link` borrow ends here.
        for message in messages {
            if let Some(rest) = message.strip_prefix("warn:") {
                self.log(LogLevel::Warn, rest.to_string());
            } else {
                self.log(LogLevel::Info, message);
            }
        }
    }

    fn start_connect(&mut self, ctx: &egui::Context) {
        if self.connecting || self.link.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.connect_rx = Some(rx);
        self.connecting = true;
        self.log(LogLevel::Info, "requesting Tab5 USB device…");
        let events = self.event_tx.clone();
        let wake = self.wake.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let result = Link::connect(events, wake);
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    fn disconnect(&mut self) {
        self.stop_stream();
        self.input_injector.release();
        self.applied_input_modes = [input_mode::HID, input_mode::HID];
        if let Some(link) = self.link.take() {
            link.shutdown();
        }
        self.info = None;
        self.stats = None;
        self.last_stats_text.clear();
        self.preview_texture = None;
        self.pending_preview = None;
        self.brightness_dragging = false;
        self.pending_brightness = None;
        self.log(LogLevel::Info, "USB disconnected");
    }

    fn start_stream(&mut self) {
        if self.link.is_none() {
            self.log(LogLevel::Warn, "connect the Tab5 first");
            return;
        }
        let Some(info) = self.info.clone() else {
            self.log(LogLevel::Warn, "device info is not available");
            return;
        };
        let Some(display) = self.selected_display().cloned() else {
            self.log(LogLevel::Warn, "select a display first");
            return;
        };
        let config = Arc::new(StreamConfig::new(
            self.quality,
            self.auto_quality,
            self.target_mbps,
            self.show_preview,
        ));
        let link = self.link.as_ref().unwrap();
        match ActiveStream::start(link.inner(), display.index, config.clone()) {
            Ok(active) => {
                self.stream = Some(active);
                self.stream_config = Some(config);
                self.stats = None;
                self.last_stats_text.clear();
                self.log(
                    LogLevel::Info,
                    format!(
                        "streaming started ({} — {}×{})",
                        display.name, display.width, display.height
                    ),
                );
            }
            Err(error) => {
                self.log(LogLevel::Error, format!("streaming failed: {error}"));
            }
        }
        let _ = info;
    }

    fn stop_stream(&mut self) {
        if let Some(active) = self.stream.take() {
            active.stop();
        }
        self.stream_config = None;
    }

    fn sync_stream_config(&self) {
        if let Some(config) = &self.stream_config {
            config
                .max_quality
                .store(self.quality, std::sync::atomic::Ordering::Relaxed);
            config
                .auto_quality
                .store(self.auto_quality, std::sync::atomic::Ordering::Relaxed);
            config
                .target_mbps
                .store(self.target_mbps, std::sync::atomic::Ordering::Relaxed);
            config
                .show_preview
                .store(self.show_preview, std::sync::atomic::Ordering::Relaxed);
        }
    }

    fn drain_events(&mut self, ctx: &egui::Context) {
        loop {
            match self.event_rx.try_recv() {
                Ok(event) => self.handle_event(ctx, event),
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
            }
        }

        if let Some(receiver) = &self.connect_rx {
            match receiver.try_recv() {
                Ok(result) => {
                    self.connect_rx = None;
                    self.connecting = false;
                    match result {
                        Ok(link) => {
                            self.link = Some(link);
                            if self.resume_stream_after_connect {
                                self.log(LogLevel::Info, "USB session recovered");
                                if self.info.is_some() {
                                    self.resume_stream_after_connect = false;
                                    self.start_stream();
                                }
                            } else {
                                self.log(LogLevel::Info, "USB connected");
                            }
                            if let Some(info) = self.info.clone() {
                                self.applied_input_modes = info.input_mode;
                                self.brightness = info.brightness;
                            }
                            self.apply_input_modes();
                            self.save_settings();
                        }
                        Err(error) => {
                            self.resume_stream_after_connect = false;
                            self.log(LogLevel::Error, format!("connect failed: {error}"));
                        }
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.connect_rx = None;
                    self.connecting = false;
                }
            }
        }

        if self.restart_stream_after_events {
            self.restart_stream_after_events = false;
            if self.stream.is_some() {
                self.stop_stream();
                self.start_stream();
            }
        }

        if let Some(preview) = self.pending_preview.take() {
            if !self.hidden_to_tray {
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [preview.width as usize, preview.height as usize],
                    &preview.rgba,
                );
                let texture = ctx.load_texture("preview", image, TextureOptions::LINEAR);
                self.preview_texture = Some(texture);
            }
        }
    }

    fn handle_event(&mut self, ctx: &egui::Context, event: CoreEvent) {
        match event {
            CoreEvent::Log(level, message) => self.log(level, message),
            CoreEvent::Info(info) => {
                let layout_changed = self
                    .info
                    .as_ref()
                    .map(|previous| {
                        previous.panel_width != info.panel_width
                            || previous.panel_height != info.panel_height
                            || previous.orientation != info.orientation
                            || previous.pixel_format != info.pixel_format
                            || previous.epoch != info.epoch
                            || previous.direct_align != info.direct_align
                    })
                    .unwrap_or(false);
                if self.pending_brightness.is_none() && !self.brightness_dragging {
                    self.brightness = info.brightness;
                }
                self.info = Some(info);
                if let Some(info) = self.info.clone() {
                    self.applied_input_modes = info.input_mode;
                }
                if self.link.is_some() {
                    self.apply_input_modes();
                }
                if layout_changed && self.stream.is_some() {
                    self.restart_stream_after_events = true;
                }
                if self.resume_stream_after_connect
                    && self.link.is_some()
                    && self.info.is_some()
                    && self.stream.is_none()
                {
                    self.resume_stream_after_connect = false;
                    self.start_stream();
                }
            }
            CoreEvent::Closed(reason) => {
                self.log(LogLevel::Warn, format!("usb: session closed: {reason}"));
                self.stop_stream();
                self.input_injector.release();
                self.applied_input_modes = [input_mode::HID, input_mode::HID];
                if let Some(link) = self.link.take() {
                    link.shutdown();
                }
                self.info = None;
                self.log(LogLevel::Info, "USB disconnected");
            }
            CoreEvent::Damage(rect) => {
                self.log(
                    LogLevel::Info,
                    format!(
                        "device damage {}x{} at {},{}",
                        rect.w, rect.h, rect.x, rect.y
                    ),
                );
                if let Some(config) = &self.stream_config {
                    config
                        .force_redraw
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }
            CoreEvent::Overlay { visible, rect } => {
                if visible {
                    self.log(
                        LogLevel::Info,
                        format!("device overlay visible ({}x{})", rect.w, rect.h),
                    );
                } else {
                    self.log(LogLevel::Info, "device overlay hidden");
                }
            }
            CoreEvent::Brightness(value) => {
                if self.pending_brightness.is_none() && !self.brightness_dragging {
                    self.brightness = value;
                }
            }
            CoreEvent::Touch(points) => {
                let caps = self.input_injector.capabilities().clone();
                if !self.touch_inject || !caps.touch {
                    return;
                }
                let Some(info) = self.info.as_ref() else {
                    return;
                };
                let Some(display) = self.selected_display().cloned() else {
                    return;
                };
                if points.is_empty() {
                    self.input_injector.touch(&[]);
                    return;
                }
                let mut mapped = Vec::new();
                for point in points {
                    if let Some((u, v)) = map_panel_to_source(
                        info,
                        display.width,
                        display.height,
                        point.x,
                        point.y,
                    ) {
                        let x = display.x as f32 + u * display.width as f32;
                        let y = display.y as f32 + v * display.height as f32;
                        mapped.push((x.round() as i32, y.round() as i32));
                    }
                }
                self.input_injector.touch(&mapped);
            }
            CoreEvent::Key { modifiers, keys } => {
                let caps = self.input_injector.capabilities().clone();
                if self.keyboard_inject && caps.keyboard {
                    self.input_injector.key(modifiers, &keys);
                }
            }
            CoreEvent::StreamStats(stats) => {
                self.last_stats_text = format!(
                    "{:.1} fps · {:.2} MB/s · Q{} · {} frames · cap {:.0} · enc {:.1}ms · swap {:.1}ms",
                    stats.fps,
                    stats.mbps,
                    stats.quality,
                    stats.frames,
                    stats.capture_fps,
                    stats.encode_ms,
                    stats.swap_ms
                );
                self.stats = Some(stats);
            }
            CoreEvent::Preview(preview) => {
                self.pending_preview = Some(preview);
            }
            CoreEvent::StreamStopped(reason) => {
                if self.stream.is_some() {
                    self.stop_stream();
                }
                if reason == "stopped" {
                    self.log(LogLevel::Info, "streaming stopped");
                } else if self.link.is_some() && !self.connecting {
                    self.log(
                        LogLevel::Warn,
                        format!("stream error: {reason}; reconnecting USB session…"),
                    );
                    self.input_injector.release();
                    self.applied_input_modes = [input_mode::HID, input_mode::HID];
                    if let Some(link) = self.link.take() {
                        link.shutdown();
                    }
                    self.info = None;
                    self.resume_stream_after_connect = true;
                    self.start_connect(ctx);
                } else {
                    self.log(LogLevel::Error, format!("stream stopped: {reason}"));
                }
            }
            CoreEvent::RedrawRequested => {
                if let Some(config) = &self.stream_config {
                    config
                        .force_redraw
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }
        }
    }

    fn shutdown(&mut self) {
        self.stop_stream();
        self.input_injector.release();
        if let Some(link) = self.link.take() {
            link.shutdown();
        }
        self.tray = None;
        self.tray_rx = None;
    }

    fn process_tray_actions(&mut self, ctx: &egui::Context) {
        let mut actions = Vec::new();
        if let Some(receiver) = &self.tray_rx {
            while let Ok(action) = receiver.try_recv() {
                actions.push(action);
            }
        }
        for action in actions {
            match action {
                TrayAction::Show => {
                    self.hidden_to_tray = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                TrayAction::Quit => self.quit_app(ctx),
            }
        }
    }

    fn hide_to_tray(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        self.hidden_to_tray = true;
    }

    fn quit_app(&mut self, ctx: &egui::Context) {
        if !self.quitting {
            self.quitting = true;
            self.shutdown();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn handle_close_request(&mut self, ctx: &egui::Context) {
        let close_requested = ctx.input(|input| input.viewport().close_requested());
        if !close_requested || self.quitting {
            return;
        }
        if self.tray.is_none() {
            self.quitting = true;
            self.shutdown();
            return;
        }
        if !can_hide_window() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            // Native Wayland has no window hide/unmap; minimize is the closest signal.
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            return;
        }
        match self.close_action {
            Some(CloseAction::HideToTray) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.hide_to_tray(ctx);
            }
            Some(CloseAction::Quit) => {
                // Let this close request through.
                self.quitting = true;
                self.shutdown();
            }
            None => {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                if !self.close_prompt_open {
                    self.close_prompt_open = true;
                    self.close_remember = false;
                }
            }
        }
    }

    fn draw_close_prompt(&mut self, ctx: &egui::Context) {
        if !self.close_prompt_open {
            return;
        }
        let frame = Frame::new()
            .fill(CARD)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(20));
        let mut chosen = None;
        let response = egui::Modal::new(egui::Id::unique("close-action-prompt"))
            .backdrop_color(Color32::from_black_alpha(140))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(
                    RichText::new("Minimize to tray or quit?")
                        .font(FontId::new(17.0, FontFamily::Name("semibold".into())))
                        .color(TEXT),
                );
                ui.add_space(8.0);
                ui.label(
                    RichText::new(
                        "Closing the window hides Tactility Screen Streamer in the system tray and keeps the stream running. Choose Quit to stop streaming and exit.",
                    )
                    .size(13.0)
                    .color(MUTED),
                );
                ui.add_space(12.0);
                ui.checkbox(&mut self.close_remember, "Remember my choice");
                ui.add_space(14.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if primary_button(ui, "Minimize to tray", true, 150.0).clicked() {
                        chosen = Some(CloseAction::HideToTray);
                    }
                    if small_button(ui, "Quit").clicked() {
                        chosen = Some(CloseAction::Quit);
                    }
                });
            });
        if let Some(action) = chosen {
            self.close_prompt_open = false;
            if self.close_remember {
                self.close_action = Some(action);
                self.save_settings();
            }
            match action {
                CloseAction::HideToTray => self.hide_to_tray(ctx),
                CloseAction::Quit => self.quit_app(ctx),
            }
        } else if response.should_close() {
            self.close_prompt_open = false;
        }
    }

    fn draw_ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();

        // Header
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("Tactility Screen Streamer")
                        .font(FontId::new(23.0, FontFamily::Name("semibold".into())))
                        .color(TEXT),
                );
                ui.add_space(1.0);
                ui.label(
                    RichText::new("Stream your PC screen to Tactility on Tab5")
                        .size(13.0)
                        .color(MUTED),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let connected = self.link.is_some() && self.info.is_some();
                let streaming = self.stream.is_some();
                let status = if self.connecting {
                    "Connecting…"
                } else if connected && streaming {
                    "Streaming"
                } else if connected {
                    "Connected"
                } else {
                    "Disconnected"
                };
                let (badge_bg, badge_fg, badge_border) = if connected && streaming {
                    (
                        Color32::from_rgb(33, 27, 66),
                        Color32::from_rgb(185, 176, 255),
                        Color32::from_rgb(75, 63, 143),
                    )
                } else if connected {
                    (
                        Color32::from_rgb(20, 41, 31),
                        GOOD,
                        Color32::from_rgb(36, 90, 64),
                    )
                } else {
                    (
                        Color32::from_rgb(42, 48, 58),
                        MUTED,
                        BORDER,
                    )
                };
                let connect_label = if self.link.is_some() {
                    "Disconnect"
                } else if self.connecting {
                    "Connecting…"
                } else {
                    "Connect Tab5"
                };
                let connect_enabled = !self.connecting;
                let connect_clicked =
                    primary_button(ui, connect_label, connect_enabled, 112.0).clicked();
                ui.add_space(8.0);
                Frame::new()
                    .fill(badge_bg)
                    .stroke(Stroke::new(1.0, badge_border))
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(Margin::symmetric(11, 4))
                    .show(ui, |ui| {
                        ui.label(RichText::new(status).size(12.0).strong().color(badge_fg));
                    });
                if connect_clicked {
                    if self.link.is_some() {
                        self.disconnect();
                    } else {
                        self.start_connect(&ctx);
                    }
                }
            });
        });

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(12.0);

        // Two-column layout
        ScrollArea::vertical()
            .id_salt("main_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let full_width = ui.available_width();
                let column_gap = 16.0;
                let left_width = ((full_width - column_gap) * 0.41).clamp(310.0, 390.0);
                let right_width = (full_width - column_gap - left_width).max(320.0);

                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(left_width, 0.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(left_width);
                            self.draw_left_column(ui);
                        },
                    );
                    ui.add_space(column_gap);
                    ui.allocate_ui_with_layout(
                        Vec2::new(right_width, 0.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(right_width);
                            self.draw_right_column(ui);
                        },
                    );
                });
            });

        self.flush_brightness();

        let repaint_delay = if self.stream.is_some() || self.connecting {
            Duration::from_millis(30)
        } else if self.link.is_some() {
            Duration::from_millis(120)
        } else {
            Duration::from_millis(400)
        };
        ctx.request_repaint_after(repaint_delay);
    }

    fn draw_left_column(&mut self, ui: &mut Ui) {
        card(ui, |ui| {
            card_header(ui, "Display", |ui| {
                #[cfg(target_os = "linux")]
                if small_button(ui, "USB permissions")
                    .on_hover_text("Install the udev rule for Tab5 USB access")
                    .clicked()
                {
                    self.install_udev_rule();
                }
                if small_button(ui, "Refresh").clicked() {
                    let ctx = ui.ctx().clone();
                    self.refresh_displays(&ctx);
                }
            });

            if let Some(error) = self.displays_error.clone() {
                ui.label(RichText::new(error).size(12.5).color(WARN));
                return;
            }
            if self.displays.is_empty() {
                ui.label(RichText::new("No displays found").size(12.5).color(MUTED));
                return;
            }

            let displays = self.displays.clone();
            let selected_index = self.selected_display_index;
            let tiles: Vec<(usize, DisplayInfo, Option<egui::TextureId>, bool)> = displays
                .iter()
                .map(|display| {
                    (
                        display.index,
                        display.clone(),
                        self.display_thumbnails
                            .get(&display.index)
                            .map(|texture| texture.id()),
                        selected_index == Some(display.index),
                    )
                })
                .collect();
            let gap = 10.0;
            let cell_w = ((ui.available_width() - gap) * 0.5).max(110.0);
            let thumb_h = (((cell_w - 12.0) * 9.0) / 16.0).max(40.0);
            let tile_h = 6.0 + thumb_h + 5.0 + 18.0 + 6.0;
            let mut clicked: Option<usize> = None;
            let mut position = 0usize;
            while position < tiles.len() {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for column in 0..2 {
                        let Some((index, display, texture, selected)) =
                            tiles.get(position + column)
                        else {
                            continue;
                        };
                        let (rect, response) =
                            ui.allocate_exact_size(Vec2::new(cell_w, tile_h), Sense::click());
                        let response = response.on_hover_text(format!(
                            "{}  ·  {}×{}{}",
                            display.name,
                            display.width,
                            display.height,
                            if display.primary { " · Primary" } else { "" }
                        ));
                        let stroke = if *selected {
                            Stroke::new(1.5, ACCENT)
                        } else if response.hovered() {
                            Stroke::new(1.0, Color32::from_rgb(69, 85, 108))
                        } else {
                            Stroke::new(1.0, BORDER)
                        };
                        ui.painter().rect(
                            rect,
                            CornerRadius::same(8),
                            TILE_BG,
                            stroke,
                            StrokeKind::Inside,
                        );
                        let inner = rect.shrink(6.0);
                        let thumb_rect =
                            Rect::from_min_size(inner.min, Vec2::new(inner.width(), thumb_h));
                        ui.painter().rect(
                            thumb_rect,
                            CornerRadius::same(4),
                            Color32::BLACK,
                            Stroke::NONE,
                            StrokeKind::Inside,
                        );
                        if let Some(texture) = texture {
                            ui.painter().image(
                                *texture,
                                thumb_rect,
                                Rect::from_min_max(
                                    egui::pos2(0.0, 0.0),
                                    egui::pos2(1.0, 1.0),
                                ),
                                Color32::WHITE,
                            );
                        } else {
                            ui.painter().text(
                                thumb_rect.center(),
                                egui::Align2::CENTER_CENTER,
                                format!("{}×{}", display.width, display.height),
                                FontId::new(11.5, FontFamily::Proportional),
                                MUTED,
                            );
                        }
                        ui.painter().text(
                            egui::pos2(inner.left() + 1.0, thumb_rect.bottom() + 5.0),
                            egui::Align2::LEFT_TOP,
                            format!("Screen {index}"),
                            FontId::new(12.0, FontFamily::Proportional),
                            TEXT,
                        );
                        if response.clicked() {
                            clicked = Some(*index);
                        }
                    }
                });
                position += 2;
            }
            if let Some(index) = clicked {
                self.select_display(index);
            }
        });

        ui.add_space(10.0);

        card(ui, |ui| {
            card_header(ui, "Streaming", |_ui| {});

            let mut quality_changed = false;
            ui.horizontal(|ui| {
                ui.label(RichText::new("JPEG quality").size(12.5).color(MUTED));
                quality_changed = ui
                    .add(
                        egui::Slider::new(&mut self.quality, 20..=95)
                            .show_value(true)
                            .trailing_fill(true),
                    )
                    .changed();
            });
            if quality_changed {
                self.save_settings();
                self.sync_stream_config();
            }

            let auto_before = self.auto_quality;
            let target_before = self.target_mbps;
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.auto_quality, "Auto quality");
                ui.add_enabled(
                    self.auto_quality,
                    egui::DragValue::new(&mut self.target_mbps)
                        .range(1..=30)
                        .speed(0.2)
                        .suffix(" MB/s"),
                );
            });
            if auto_before != self.auto_quality || target_before != self.target_mbps {
                self.save_settings();
                self.sync_stream_config();
            }

            ui.add_space(6.0);
            let streaming = self.stream.is_some();
            let can_stream = self.link.is_some()
                && self.info.is_some()
                && self.selected_display_index.is_some()
                && !self.connecting;
            let button_text = if streaming {
                "Stop Streaming"
            } else {
                "Start Streaming"
            };
            if primary_button(
                ui,
                button_text,
                can_stream,
                ui.available_width(),
            )
            .clicked()
            {
                if streaming {
                    self.stop_stream();
                } else {
                    self.start_stream();
                }
            }

            ui.add_space(5.0);
            let stats_text = if self.last_stats_text.is_empty() {
                "Idle"
            } else {
                &self.last_stats_text
            };
            ui.label(
                RichText::new(stats_text)
                    .font(FontId::new(12.0, FontFamily::Monospace))
                    .color(LOG_TEXT),
            );
        });

        ui.add_space(10.0);

        let caps = self.input_injector.capabilities().clone();
        card(ui, |ui| {
            card_header(ui, "Device", |_ui| {});

            let info = self.info.clone();
            egui::Grid::new("device_info_grid")
                .num_columns(2)
                .spacing([18.0, 5.0])
                .show(ui, |ui| {
                    grid_row(ui, "Status", &self.device_status_text());
                    grid_row(
                        ui,
                        "Panel",
                        &info
                            .as_ref()
                            .map(|info| {
                                format!(
                                    "{} × {} ({})",
                                    info.panel_width,
                                    info.panel_height,
                                    if info.pixel_format == 1 {
                                        "RGB565".to_string()
                                    } else {
                                        format!("format {}", info.pixel_format)
                                    }
                                )
                            })
                            .unwrap_or_else(|| "-".to_string()),
                    );
                    grid_row(
                        ui,
                        "Orientation",
                        &info
                            .as_ref()
                            .map(|info| format!("{} (CCW quarter turns)", info.orientation))
                            .unwrap_or_else(|| "-".to_string()),
                    );
                    grid_row(
                        ui,
                        "Framebuffers",
                        &info
                            .as_ref()
                            .map(|info| {
                                format!("{} (swap window {})", info.framebuffers, info.swap_window)
                            })
                            .unwrap_or_else(|| "-".to_string()),
                    );
                    grid_row(
                        ui,
                        "Max FPS",
                        &info
                            .as_ref()
                            .map(|info| format!("{} fps max, align {}", info.max_fps, info.direct_align))
                            .unwrap_or_else(|| "-".to_string()),
                    );
                    grid_row(
                        ui,
                        "Epoch",
                        &info
                            .as_ref()
                            .map(|info| info.epoch.to_string())
                            .unwrap_or_else(|| "-".to_string()),
                    );
                });

            ui.add_space(5.0);
            ui.separator();
            ui.add_space(4.0);
            let brightness_enabled = self.link.is_some();
            let mut brightness_changed = false;
            let mut brightness_dragging = false;
            let mut brightness_drag_stopped = false;
            ui.horizontal(|ui| {
                ui.label(RichText::new("Brightness").size(12.5).color(MUTED));
                let slider = egui::Slider::new(&mut self.brightness, 0..=100)
                    .show_value(true)
                    .trailing_fill(true);
                let response = ui.add_enabled(brightness_enabled, slider);
                brightness_changed = response.changed();
                brightness_dragging = response.dragged();
                brightness_drag_stopped = response.drag_stopped();
            });
            if brightness_changed {
                self.pending_brightness = Some(self.brightness);
            }
            self.brightness_dragging = brightness_dragging;
            if brightness_drag_stopped {
                self.brightness_dragging = false;
            }

            ui.add_space(4.0);
            ui.separator();
            ui.add_space(2.0);
            let touch_before = self.touch_inject;
            let keyboard_before = self.keyboard_inject;
            ui.horizontal(|ui| {
                ui.label(RichText::new("Event input").size(12.5).color(MUTED));
                ui.add_enabled_ui(caps.touch, |ui| {
                    ui.checkbox(&mut self.touch_inject, "Touch");
                });
                ui.add_enabled_ui(caps.keyboard, |ui| {
                    ui.checkbox(&mut self.keyboard_inject, "Keyboard");
                });
            });
            if touch_before != self.touch_inject || keyboard_before != self.keyboard_inject {
                self.save_settings();
                self.apply_input_modes();
            }
            let hint = if caps.touch && caps.keyboard {
                "Checked: app injects Event touch/keyboard. Unchecked: device HID trackpad/keyboard stays active (if enabled in Tactility)."
            } else {
                caps.reason.as_deref().unwrap_or(
                    "Event-mode input injection is unavailable on this platform; HID mode still works.",
                )
            };
            ui.label(RichText::new(hint).size(11.5).color(MUTED));
        });
    }

    #[cfg(target_os = "linux")]
    fn install_udev_rule(&mut self) {
        let rule = "SUBSYSTEM==\"usb\", ATTR{idVendor}==\"f055\", ATTR{idProduct}==\"1118\", MODE=\"0666\", TAG+=\"uaccess\"\n";
        let temp = std::env::temp_dir().join("99-tactility-screen-streamer.rules");
        if let Err(error) = fs::write(&temp, rule) {
            self.log(LogLevel::Error, format!("failed to write udev rule: {error}"));
            return;
        }
        let command = format!(
            "install -m 644 '{}' /etc/udev/rules.d/99-tactility-screen-streamer.rules && udevadm control --reload-rules && udevadm trigger",
            temp.display()
        );
        match std::process::Command::new("pkexec")
            .arg("sh")
            .arg("-c")
            .arg(&command)
            .status()
        {
            Ok(status) if status.success() => {
                self.log(
                    LogLevel::Info,
                    "USB udev rule installed; reconnect the Tab5 if it is already plugged in",
                );
            }
            Ok(status) => {
                self.log(
                    LogLevel::Warn,
                    format!("USB rule install cancelled or failed (exit {status})"),
                );
            }
            Err(error) => {
                self.log(
                    LogLevel::Error,
                    format!(
                        "could not run pkexec ({error}); install linux/99-tactility-screen-streamer.rules manually"
                    ),
                );
            }
        }
    }

    fn device_status_text(&self) -> String {
        if self.connecting {
            "Connecting…".to_string()
        } else if self.info.is_some() && self.stream.is_some() {
            "Streaming".to_string()
        } else if self.info.is_some() {
            "Connected".to_string()
        } else {
            "Not connected".to_string()
        }
    }

    fn draw_right_column(&mut self, ui: &mut Ui) {
        card(ui, |ui| {
            let auto_before = self.show_preview;
            card_header(ui, "Preview", |ui| {
                ui.checkbox(&mut self.show_preview, RichText::new("Show preview").size(12.5))
                    .on_hover_text("Hide preview while capturing the app's own display");
                ui.label(RichText::new("Captured display").size(11.5).color(MUTED));
            });
            if auto_before != self.show_preview {
                self.save_settings();
                self.sync_stream_config();
            }

            let placeholder = if !self.show_preview {
                "Preview hidden"
            } else if self.stream.is_some() && self.preview_texture.is_none() {
                "Waiting for frames…"
            } else if !self.stream.is_some() {
                "Start streaming to see a preview"
            } else {
                ""
            };

            let box_height = 260.0;
            if self.show_preview {
                if let Some(texture) = &self.preview_texture {
                    let available = ui.available_width().max(120.0);
                    let tex_size = texture.resolution_vec2();
                    let scale = (available / tex_size.x.max(1.0))
                        .min(box_height / tex_size.y.max(1.0));
                    let size = Vec2::new(
                        (tex_size.x * scale).max(2.0),
                        (tex_size.y * scale).max(2.0),
                    );
                    let (rect, _response) = ui.allocate_exact_size(
                        Vec2::new(available, box_height),
                        Sense::hover(),
                    );
                    ui.painter().rect(
                        rect,
                        CornerRadius::same(8),
                        Color32::BLACK,
                        Stroke::new(1.0, BORDER),
                        StrokeKind::Inside,
                    );
                    let image_rect = Rect::from_center_size(rect.center(), size);
                    ui.painter().image(
                        texture.id(),
                        image_rect,
                        Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                } else {
                    preview_placeholder(ui, placeholder, box_height);
                }
            } else {
                preview_placeholder(ui, placeholder, box_height);
            }
        });

        ui.add_space(12.0);

        card(ui, |ui| {
            card_header(ui, "Log", |ui| {
                if small_button(ui, "Clear").clicked() {
                    self.logs.clear();
                }
            });
            Frame::new()
                .fill(Color32::from_rgb(12, 17, 23))
                .stroke(Stroke::new(1.0, BORDER))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ScrollArea::vertical()
                        .id_salt("log_scroll")
                        .stick_to_bottom(true)
                        .min_scrolled_height(300.0)
                        .max_height(330.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if self.logs.is_empty() {
                                ui.label(RichText::new("No log messages").size(12.5).color(MUTED));
                                return;
                            }
                            for line in &self.logs {
                                let color = match line.level {
                                    LogLevel::Info => LOG_TEXT,
                                    LogLevel::Warn => WARN,
                                    LogLevel::Error => ERROR,
                                };
                                ui.label(
                                    RichText::new(format!("[{}] {}", line.timestamp, line.message))
                                        .font(FontId::new(12.0, FontFamily::Monospace))
                                        .color(color),
                                );
                            }
                        });
                });
        });
    }

    fn flush_brightness(&mut self) {
        let Some(percent) = self.pending_brightness else {
            return;
        };
        let due = !self.brightness_dragging
            || self.last_brightness_send.elapsed() >= Duration::from_millis(100);
        if !due {
            return;
        }
        if let Some(link) = self.link.as_ref() {
            if let Err(error) = link.set_brightness(percent) {
                self.log(LogLevel::Warn, format!("brightness failed: {error}"));
            } else {
                self.last_brightness_send = Instant::now();
                if !self.brightness_dragging {
                    self.pending_brightness = None;
                }
            }
        } else {
            self.pending_brightness = None;
        }
    }
}

impl eframe::App for ScreenStreamerApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.process_tray_actions(ctx);
        // Also runs while the window is hidden/minimized, unlike `ui`.
        self.handle_close_request(ctx);
        self.drain_events(ctx);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.process_tray_actions(&ctx);
        self.drain_events(&ctx);

        let panel_frame = Frame::new()
            .fill(BG)
            .inner_margin(Margin::same(20));
        egui::CentralPanel::default()
            .frame(panel_frame)
            .show(ui, |ui| {
                self.draw_ui(ui);
            });

        self.draw_close_prompt(&ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.shutdown();
    }
}

impl Drop for ScreenStreamerApp {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

fn card_header(ui: &mut Ui, title: &str, right: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(title.to_uppercase())
                .font(FontId::new(12.5, FontFamily::Name("semibold".into())))
                .color(MUTED),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            right(ui);
        });
    });
    ui.add_space(8.0);
}

fn small_button(ui: &mut Ui, text: &str) -> egui::Response {
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = Vec2::new(8.0, 4.0);
        ui.add(
            egui::Button::new(RichText::new(text).size(12.0).color(TEXT))
                .fill(CARD_ALT)
                .stroke(Stroke::new(1.0, BORDER))
                .corner_radius(CornerRadius::same(6)),
        )
    })
    .inner
}

fn primary_button(ui: &mut Ui, text: &str, enabled: bool, width: f32) -> egui::Response {
    let button = egui::Button::new(
        RichText::new(text)
            .font(FontId::new(13.0, FontFamily::Name("semibold".into())))
            .color(Color32::WHITE),
    )
    .fill(if enabled {
        ACCENT_DARK
    } else {
        Color32::from_rgb(42, 35, 82)
    })
    .stroke(Stroke::new(
        1.0,
        if enabled {
            Color32::from_rgb(132, 117, 255)
        } else {
            BORDER
        },
    ))
    .corner_radius(CornerRadius::same(8))
    .min_size(Vec2::new(width, 34.0));
    ui.add_enabled(enabled, button)
}

fn grid_row(ui: &mut Ui, label: &str, value: &str) {
    ui.label(RichText::new(label).size(12.5).color(MUTED));
    ui.label(RichText::new(value).size(12.5).color(TEXT));
    ui.end_row();
}

fn preview_placeholder(ui: &mut Ui, text: &str, height: f32) {
    let (rect, _response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), height),
        Sense::hover(),
    );
    ui.painter().rect(
        rect,
        CornerRadius::same(8),
        Color32::from_rgb(12, 17, 23),
        Stroke::new(1.0, BORDER),
        StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        FontId::new(13.0, FontFamily::Proportional),
        MUTED,
    );
}

fn configure_fonts_and_style(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let mut proportional = Vec::new();
    let mut semibold = Vec::new();
    let mut monospace = Vec::new();

    let font_files: &[(&str, &[&str])] = &[
        (
            "body",
            &[
                "C:\\Windows\\Fonts\\segoeui.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
                "/usr/share/fonts/TTF/DejaVuSans.ttf",
            ],
        ),
        (
            "semibold",
            &[
                "C:\\Windows\\Fonts\\seguisb.ttf",
                "C:\\Windows\\Fonts\\segoeuib.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
                "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
                "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
            ],
        ),
        (
            "mono",
            &[
                "C:\\Windows\\Fonts\\consola.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
                "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
                "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
            ],
        ),
    ];

    for (name, candidates) in font_files {
        for path in *candidates {
            if let Ok(bytes) = fs::read(path) {
                fonts
                    .font_data
                    .insert((*name).to_string(), FontData::from_owned(bytes).into());
                match *name {
                    "body" => proportional.push((*name).to_string()),
                    "semibold" => semibold.push((*name).to_string()),
                    "mono" => monospace.push((*name).to_string()),
                    _ => {}
                }
                break;
            }
        }
    }

    if !proportional.is_empty() {
        // Keep default fonts as fallback for glyphs missing from the system font.
        if let Some(existing) = fonts.families.get(&FontFamily::Proportional) {
            proportional.extend(existing.iter().cloned());
        }
        fonts
            .families
            .insert(FontFamily::Proportional, proportional.clone());
    }
    if !monospace.is_empty() {
        if let Some(existing) = fonts.families.get(&FontFamily::Monospace) {
            monospace.extend(existing.iter().cloned());
        }
        fonts
            .families
            .insert(FontFamily::Monospace, monospace);
    }
    let semibold_family = FontFamily::Name("semibold".into());
    if !semibold.is_empty() {
        if let Some(existing) = fonts.families.get(&FontFamily::Proportional) {
            semibold.extend(existing.iter().cloned());
        }
    } else if let Some(fallback) = fonts.families.get(&FontFamily::Proportional) {
        semibold = fallback.clone();
    }
    fonts.families.insert(semibold_family, semibold);
    ctx.set_fonts(fonts);

    ctx.set_theme(egui::Theme::Dark);
    let mut style = (*ctx.style_of(egui::Theme::Dark)).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 5.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.interact_size.y = 28.0;
    style.spacing.slider_width = 165.0;
    style.text_styles.insert(
        TextStyle::Body,
        FontId::new(14.0, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Button,
        FontId::new(13.5, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Heading,
        FontId::new(20.0, FontFamily::Name("semibold".into())),
    );
    style.text_styles.insert(
        TextStyle::Monospace,
        FontId::new(12.0, FontFamily::Monospace),
    );
    style.text_styles.insert(
        TextStyle::Small,
        FontId::new(11.5, FontFamily::Proportional),
    );

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = CARD;
    visuals.extreme_bg_color = Color32::from_rgb(15, 19, 25);
    visuals.faint_bg_color = CARD_ALT;
    visuals.override_text_color = Some(TEXT);
    visuals.widgets.noninteractive.bg_fill = CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);
    visuals.widgets.inactive.bg_fill = CARD_ALT;
    visuals.widgets.inactive.weak_bg_fill = CARD_ALT;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(34, 45, 59);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(34, 45, 59);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(69, 85, 108));
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);
    visuals.widgets.active.bg_fill = ACCENT_DARK;
    visuals.widgets.active.weak_bg_fill = ACCENT_DARK;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.active.corner_radius = CornerRadius::same(8);
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.window_corner_radius = CornerRadius::same(10);
    style.visuals = visuals;

    ctx.set_style_of(egui::Theme::Dark, style);
}

/// Whether `ViewportCommand::Visible(false/true)` can actually hide/show this window.
///
/// On Linux we force winit's X11 backend whenever `DISPLAY` is present (see main.rs);
/// native Wayland windows cannot be hidden or restored through winit.
fn can_hide_window() -> bool {
    if cfg!(target_os = "linux") {
        std::env::var_os("DISPLAY").is_some_and(|value| !value.is_empty())
    } else {
        true
    }
}

fn create_tray(ctx: &egui::Context) -> (Option<TrayIcon>, Option<Receiver<TrayAction>>) {
    let (sender, receiver) = mpsc::channel::<TrayAction>();
    let sender = Arc::new(Mutex::new(sender));

    let click_sender = sender.clone();
    let click_ctx = ctx.clone();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        let clicked = matches!(
            event,
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } | TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            }
        );
        if clicked {
            if let Ok(sender) = click_sender.lock() {
                let _ = sender.send(TrayAction::Show);
            }
            click_ctx.request_repaint();
        }
    }));

    let menu_sender = sender;
    let menu_ctx = ctx.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        let action = match event.id.0.as_str() {
            "show" => Some(TrayAction::Show),
            "quit" => Some(TrayAction::Quit),
            _ => None,
        };
        if let Some(action) = action {
            if let Ok(sender) = menu_sender.lock() {
                let _ = sender.send(action);
            }
            menu_ctx.request_repaint();
        }
    })));

    let menu = Menu::new();
    let show_item = MenuItem::with_id("show", "Show Tactility Screen Streamer", true, None);
    let quit_item = MenuItem::with_id("quit", "Quit", true, None);
    let separator = PredefinedMenuItem::separator();
    if let Err(error) = menu.append_items(&[&show_item, &separator, &quit_item]) {
        eprintln!("tray menu setup failed: {error}");
        return (None, None);
    }

    let mut builder = TrayIconBuilder::new()
        .with_tooltip("Tactility Screen Streamer")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_menu_on_right_click(true);
    if let Some(icon) = load_tray_icon() {
        builder = builder.with_icon(icon);
    }
    match builder.build() {
        Ok(tray) => (Some(tray), Some(receiver)),
        Err(error) => {
            eprintln!("tray icon creation failed: {error}");
            (None, None)
        }
    }
}

fn load_tray_icon() -> Option<Icon> {
    let (width, height, rgba) = decode_png_rgba(include_bytes!("../assets/tray.png"))?;
    Icon::from_rgba(rgba, width, height).ok()
}

fn decode_png_rgba(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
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
            for &gray in raw {
                out.extend_from_slice(&[gray, gray, gray, 255]);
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
        png::ColorType::Indexed => return None,
    };
    Some((info.width, info.height, rgba))
}

fn local_time_hms() -> String {
    #[cfg(target_os = "windows")]
    {
        let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        format!("{:02}:{:02}:{:02}", now.wHour, now.wMinute, now.wSecond)
    }
    #[cfg(target_os = "linux")]
    {
        unsafe {
            let mut tm: libc::tm = std::mem::zeroed();
            let now = libc::time(std::ptr::null_mut());
            libc::localtime_r(&now, &mut tm);
            format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec)
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        "--:--:--".to_string()
    }
}

fn portable_settings_path() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()?
        .parent()
        .map(|dir| dir.join("settings.json"))
}

fn user_settings_path() -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .map(|base| base.join("TactilityScreenStreamer").join("settings.json"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .map(|home| home.join(".config"))
            })
            .map(|base| base.join("tactility-screen-streamer").join("settings.json"))
    }
}

fn load_settings() -> SavedSettings {
    for path in [portable_settings_path(), user_settings_path()]
        .into_iter()
        .flatten()
    {
        let Ok(raw) = fs::read_to_string(path) else {
            continue;
        };
        if let Ok(settings) = serde_json::from_str(&raw) {
            return settings;
        }
    }
    SavedSettings::default()
}
