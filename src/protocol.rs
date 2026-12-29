//! Wire protocol for Tactility Screen Streamer's PC App mode.
//! Mirrors the Screen Streamer app's `common/screenstreamer_protocol.hpp` and the upstream
//! Tab5-Screen-Streamer protocol documentation.

#![allow(dead_code)]

use serde::Serialize;

pub const MAGIC: u16 = 0x3554;
pub const HEADER_BYTES: usize = 16;

pub mod message_type {
    pub const OPEN: u8 = 0x01;
    pub const CLOSE: u8 = 0x02;
    pub const KEEP_ALIVE: u8 = 0x03;
    pub const SET_INPUT_MODE: u8 = 0x04;
    pub const SET_VOLUME: u8 = 0x05;
    pub const SET_BRIGHTNESS: u8 = 0x06;

    pub const INFO: u8 = 0x81;
    pub const CLOSED: u8 = 0x82;
    pub const ERROR: u8 = 0x83;
    pub const SWAP_DONE: u8 = 0x84;
    pub const MAX_FPS: u8 = 0x85;
    pub const FORMAT: u8 = 0x86;
    pub const ORIENTATION: u8 = 0x87;
    pub const OVERLAY: u8 = 0x88;
    pub const DAMAGE: u8 = 0x89;
    pub const TOUCH: u8 = 0x8a;
    pub const KEY: u8 = 0x8b;
    pub const INPUT_MODE: u8 = 0x8c;
    pub const VOLUME: u8 = 0x8d;
    pub const AUDIO: u8 = 0x8e;
    pub const BRIGHTNESS: u8 = 0x8f;

    pub const DRAW_DIRECT: u8 = 0x10;
    pub const DRAW_BLIT: u8 = 0x11;
    pub const FILL: u8 = 0x12;
    pub const SWAP: u8 = 0x13;
    pub const CLEAR: u8 = 0x14;
    pub const DISPLAY_POWER: u8 = 0x15;
    pub const AUDIO_FORMAT: u8 = 0x20;
    pub const AUDIO_DATA: u8 = 0x21;
}

pub mod encoding {
    pub const JPEG: u8 = 0;
    pub const RAW: u8 = 1;
    pub const LZ4: u8 = 2;
}

pub mod target {
    pub const FRONT: u8 = 0;
    pub const BACK: u8 = 1;
}

pub mod input_target {
    pub const TOUCH: u8 = 0;
    pub const KEYBOARD: u8 = 1;
}

pub mod input_mode {
    pub const NONE: u8 = 0;
    pub const EVENT: u8 = 1;
    pub const HID: u8 = 2;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub magic: u16,
    pub kind: u8,
    pub flags: u8,
    pub length: u32,
    pub seq: u32,
    pub epoch: u32,
}

#[derive(Clone, Debug)]
pub struct Message {
    pub header: Header,
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    pub protocol_version: u16,
    pub panel_width: u16,
    pub panel_height: u16,
    pub framebuffers: u8,
    pub swap_window: u8,
    pub max_message: [u32; 3],
    pub audio_max_rate: u32,
    pub encodings: u32,
    pub direct_align: u16,
    pub blit_max_width: u16,
    pub blit_max_height: u16,
    pub pixel_format: u8,
    pub orientation: u8,
    pub epoch: u32,
    pub max_fps: u16,
    pub input_mode: [u8; 2],
    pub brightness: u8,
    pub overlay_visible: bool,
}

fn read_u16(data: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([data[offset], data[offset + 1]])
}

fn read_u32(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ])
}

pub fn pack_message(kind: u8, seq: u32, epoch: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_BYTES + payload.len());
    out.extend_from_slice(&MAGIC.to_le_bytes());
    out.push(kind);
    out.push(0);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&epoch.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

pub fn parse_messages(data: &[u8]) -> Vec<Message> {
    let mut result = Vec::new();
    let mut pos = 0usize;
    while pos + HEADER_BYTES <= data.len() {
        if read_u16(data, pos) != MAGIC {
            break;
        }
        let kind = data[pos + 2];
        let flags = data[pos + 3];
        let length = read_u32(data, pos + 4);
        let seq = read_u32(data, pos + 8);
        let epoch = read_u32(data, pos + 12);
        pos += HEADER_BYTES;
        let length_usize = length as usize;
        if length_usize > data.len() - pos {
            break;
        }
        let payload = data[pos..pos + length_usize].to_vec();
        pos += length_usize;
        result.push(Message {
            header: Header {
                magic: MAGIC,
                kind,
                flags,
                length,
                seq,
                epoch,
            },
            payload,
        });
    }
    result
}

pub fn parse_info(payload: &[u8]) -> Result<Info, String> {
    if payload.len() < 76 {
        return Err(format!("INFO payload too short: {}", payload.len()));
    }
    Ok(Info {
        protocol_version: read_u16(payload, 0),
        panel_width: read_u16(payload, 2),
        panel_height: read_u16(payload, 4),
        framebuffers: payload[6],
        swap_window: payload[7],
        max_message: [
            read_u32(payload, 8),
            read_u32(payload, 12),
            read_u32(payload, 16),
        ],
        audio_max_rate: read_u32(payload, 20),
        encodings: read_u32(payload, 24),
        direct_align: read_u16(payload, 28),
        blit_max_width: read_u16(payload, 30),
        blit_max_height: read_u16(payload, 32),
        pixel_format: payload[34],
        orientation: payload[35],
        epoch: read_u32(payload, 36),
        max_fps: read_u16(payload, 40),
        input_mode: [payload[42], payload[43]],
        brightness: payload[74],
        overlay_visible: payload[64] != 0,
    })
}

pub fn open_message(seq: u32) -> Vec<u8> {
    pack_message(message_type::OPEN, seq, 0, &[])
}

pub fn close_message(seq: u32) -> Vec<u8> {
    pack_message(message_type::CLOSE, seq, 0, &[])
}

pub fn keep_alive_message(seq: u32) -> Vec<u8> {
    pack_message(message_type::KEEP_ALIVE, seq, 0, &[])
}

pub fn set_brightness_message(seq: u32, brightness: u8) -> Vec<u8> {
    pack_message(
        message_type::SET_BRIGHTNESS,
        seq,
        0,
        &[brightness.min(100), 0, 0, 0],
    )
}

pub fn set_input_mode_message(seq: u32, target: u8, mode: u8) -> Vec<u8> {
    pack_message(
        message_type::SET_INPUT_MODE,
        seq,
        0,
        &[target, mode, 0, 0],
    )
}

pub fn clear_message(seq: u32, epoch: u32) -> Vec<u8> {
    pack_message(message_type::CLEAR, seq, epoch, &[0, 0, 0, 0])
}

pub fn swap_message(seq: u32, epoch: u32) -> Vec<u8> {
    pack_message(message_type::SWAP, seq, epoch, &[0, 0, 0, 0])
}

pub fn display_power_message(seq: u32, epoch: u32, on: bool) -> Vec<u8> {
    pack_message(
        message_type::DISPLAY_POWER,
        seq,
        epoch,
        &[u8::from(on), 0, 0, 0],
    )
}

pub fn draw_direct_jpeg_message(
    seq: u32,
    epoch: u32,
    target: u8,
    y: u16,
    height: u16,
    jpeg: &[u8],
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(6 + jpeg.len());
    payload.push(target);
    payload.push(encoding::JPEG);
    payload.extend_from_slice(&y.to_le_bytes());
    payload.extend_from_slice(&height.to_le_bytes());
    payload.extend_from_slice(jpeg);
    pack_message(message_type::DRAW_DIRECT, seq, epoch, &payload)
}

pub fn error_code_name(code: u8) -> &'static str {
    match code {
        1 => "malformed",
        2 => "too-large",
        3 => "unsupported",
        4 => "out-of-bounds",
        5 => "decode-failed",
        _ => "unknown",
    }
}

pub fn channel_name(channel: u8) -> &'static str {
    match channel {
        0 => "control",
        1 => "video",
        2 => "audio",
        _ => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_round_trip() {
        let a = pack_message(message_type::KEEP_ALIVE, 7, 3, &[1, 2, 3]);
        let b = pack_message(message_type::SWAP, 8, 4, &[9, 0]);
        let mut stream = a.clone();
        stream.extend_from_slice(&b);
        let messages = parse_messages(&stream);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].header.kind, message_type::KEEP_ALIVE);
        assert_eq!(messages[0].header.seq, 7);
        assert_eq!(messages[0].header.epoch, 3);
        assert_eq!(messages[0].payload, [1, 2, 3]);
        assert_eq!(messages[1].header.kind, message_type::SWAP);
        assert_eq!(messages[1].payload, [9, 0]);
    }

    #[test]
    fn truncated_messages_are_ignored() {
        let msg = pack_message(message_type::KEEP_ALIVE, 1, 0, &[1, 2, 3]);
        assert!(parse_messages(&msg[..msg.len() - 1]).is_empty());
    }

    #[test]
    fn info_fields_parse() {
        let mut payload = vec![0u8; 76];
        payload[0..2].copy_from_slice(&1u16.to_le_bytes());
        payload[2..4].copy_from_slice(&720u16.to_le_bytes());
        payload[4..6].copy_from_slice(&1280u16.to_le_bytes());
        payload[6] = 2;
        payload[7] = 2;
        payload[8..12].copy_from_slice(&512u32.to_le_bytes());
        payload[12..16].copy_from_slice(&(16u32 * 65024).to_le_bytes());
        payload[16..20].copy_from_slice(&16384u32.to_le_bytes());
        payload[20..24].copy_from_slice(&44100u32.to_le_bytes());
        payload[24..28].copy_from_slice(&0b111u32.to_le_bytes());
        payload[28..30].copy_from_slice(&16u16.to_le_bytes());
        payload[30..32].copy_from_slice(&1280u16.to_le_bytes());
        payload[32..34].copy_from_slice(&1280u16.to_le_bytes());
        payload[34] = 1;
        payload[35] = 1;
        payload[36..40].copy_from_slice(&1u32.to_le_bytes());
        payload[40..42].copy_from_slice(&60u16.to_le_bytes());
        payload[42] = 2;
        payload[43] = 2;
        payload[64] = 1;
        payload[74] = 80;
        let info = parse_info(&payload).unwrap();
        assert_eq!(info.protocol_version, 1);
        assert_eq!(info.panel_width, 720);
        assert_eq!(info.panel_height, 1280);
        assert_eq!(info.framebuffers, 2);
        assert_eq!(info.swap_window, 2);
        assert_eq!(info.max_message, [512, 16 * 65024, 16384]);
        assert_eq!(info.audio_max_rate, 44100);
        assert_eq!(info.encodings, 0b111);
        assert_eq!(info.direct_align, 16);
        assert_eq!(info.blit_max_width, 1280);
        assert_eq!(info.blit_max_height, 1280);
        assert_eq!(info.pixel_format, 1);
        assert_eq!(info.orientation, 1);
        assert_eq!(info.epoch, 1);
        assert_eq!(info.max_fps, 60);
        assert_eq!(info.input_mode, [2, 2]);
        assert_eq!(info.brightness, 80);
        assert!(info.overlay_visible);
    }

    #[test]
    fn control_builders_match_protocol() {
        assert_eq!(open_message(5).len(), HEADER_BYTES);
        assert_eq!(keep_alive_message(6).len(), HEADER_BYTES);
        let brightness = set_brightness_message(3, 150);
        assert_eq!(brightness.len(), HEADER_BYTES + 4);
        assert_eq!(parse_messages(&brightness)[0].payload[0], 100);
        let input = set_input_mode_message(4, input_target::TOUCH, input_mode::EVENT);
        assert_eq!(parse_messages(&input)[0].payload, [0, 1, 0, 0]);
        assert_eq!(clear_message(1, 1).len(), HEADER_BYTES + 4);
        assert_eq!(swap_message(2, 1).len(), HEADER_BYTES + 4);
        let power = display_power_message(3, 1, true);
        assert_eq!(parse_messages(&power)[0].payload, [1, 0, 0, 0]);
    }

    #[test]
    fn draw_direct_jpeg_payload_matches_protocol() {
        let jpeg = [0xff, 0xd8, 0xff, 0xd9];
        let msg = draw_direct_jpeg_message(11, 2, target::BACK, 320, 160, &jpeg);
        assert_eq!(msg.len(), HEADER_BYTES + 6 + jpeg.len());
        let parsed = parse_messages(&msg).into_iter().next().unwrap();
        assert_eq!(parsed.header.kind, message_type::DRAW_DIRECT);
        assert_eq!(parsed.header.seq, 11);
        assert_eq!(parsed.header.epoch, 2);
        assert_eq!(parsed.header.length, 10);
        assert_eq!(parsed.payload[0], target::BACK);
        assert_eq!(parsed.payload[1], encoding::JPEG);
        assert_eq!(u16::from_le_bytes([parsed.payload[2], parsed.payload[3]]), 320);
        assert_eq!(u16::from_le_bytes([parsed.payload[4], parsed.payload[5]]), 160);
        assert_eq!(&parsed.payload[6..], &jpeg);
    }
}
