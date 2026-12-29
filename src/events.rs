use crate::protocol::Info;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TouchPoint {
    pub id: u8,
    pub x: u16,
    pub y: u16,
}

#[derive(Clone, Debug)]
pub struct StreamStats {
    pub fps: f64,
    pub mbps: f64,
    pub quality: u8,
    pub frames: u64,
    pub encode_ms: f64,
    pub swap_ms: f64,
    pub capture_fps: f64,
}

#[derive(Clone, Debug)]
pub struct PreviewFrame {
    pub width: u32,
    pub height: u32,
    /// RGBA pixels.
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug)]
pub enum CoreEvent {
    Log(LogLevel, String),
    Info(Info),
    Closed(String),
    Damage(Rect),
    Overlay { visible: bool, rect: Rect },
    Brightness(u8),
    Touch(Vec<TouchPoint>),
    Key { modifiers: u8, keys: Vec<u8> },
    StreamStats(StreamStats),
    Preview(PreviewFrame),
    StreamStopped(String),
    RedrawRequested,
}
