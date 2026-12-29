use std::collections::HashSet;

#[derive(Clone, Debug)]
pub struct InputCapabilities {
    pub touch: bool,
    pub keyboard: bool,
    pub reason: Option<String>,
}

pub struct InputInjector {
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pointer_down: bool,
    active_keys: HashSet<u32>,
    capabilities: InputCapabilities,
}

impl InputInjector {
    pub fn new() -> Self {
        #[cfg(target_os = "windows")]
        let capabilities = InputCapabilities {
            touch: true,
            keyboard: true,
            reason: None,
        };
        #[cfg(not(target_os = "windows"))]
        let capabilities = InputCapabilities {
            touch: false,
            keyboard: false,
            reason: Some(
                "PC input injection is currently implemented on Windows only; HID trackpad/keyboard still work."
                    .to_string(),
            ),
        };
        Self {
            pointer_down: false,
            active_keys: HashSet::new(),
            capabilities,
        }
    }

    pub fn capabilities(&self) -> &InputCapabilities {
        &self.capabilities
    }

    pub fn touch(&mut self, points: &[(i32, i32)]) {
        if !self.capabilities.touch {
            return;
        }
        platform_touch(self, points);
    }

    pub fn key(&mut self, modifiers: u8, keys: &[u8]) {
        if !self.capabilities.keyboard {
            return;
        }
        let mut desired = HashSet::new();
        if modifiers & 0x11 != 0 {
            desired.insert(0x11u32); // VK_CONTROL
        }
        if modifiers & 0x22 != 0 {
            desired.insert(0x10u32); // VK_SHIFT
        }
        if modifiers & 0x44 != 0 {
            desired.insert(0x12u32); // VK_MENU
        }
        if modifiers & 0x08 != 0 {
            desired.insert(0x5bu32); // VK_LWIN
        }
        if modifiers & 0x80 != 0 {
            desired.insert(0x5cu32); // VK_RWIN
        }
        for &key in keys {
            if key == 0 {
                continue;
            }
            let vk = hid_to_virtual_key(key);
            if vk != 0 {
                desired.insert(vk);
            }
        }
        platform_sync_keys(self, &desired);
    }

    pub fn release(&mut self) {
        if self.capabilities.touch {
            platform_touch(self, &[]);
        }
        if self.capabilities.keyboard && !self.active_keys.is_empty() {
            platform_sync_keys(self, &HashSet::new());
        }
    }
}

impl Drop for InputInjector {
    fn drop(&mut self) {
        self.release();
    }
}

pub fn hid_to_virtual_key(usage: u8) -> u32 {
    if (0x04..=0x1d).contains(&usage) {
        return 0x41 + (usage - 0x04) as u32;
    }
    if (0x1e..=0x27).contains(&usage) {
        return if usage == 0x27 {
            0x30
        } else {
            0x31 + (usage - 0x1e) as u32
        };
    }
    match usage {
        0x28 => 0x0d,
        0x29 => 0x1b,
        0x2a => 0x08,
        0x2b => 0x09,
        0x2c => 0x20,
        0x2d => 0xbd,
        0x2e => 0xbb,
        0x2f => 0xdb,
        0x30 => 0xdd,
        0x31 => 0xdc,
        0x33 => 0xba,
        0x34 => 0xde,
        0x35 => 0xc0,
        0x36 => 0xbc,
        0x37 => 0xbe,
        0x38 => 0xbf,
        0x39 => 0x14,
        0x3a..=0x45 => 0x70 + (usage - 0x3a) as u32,
        0x49 => 0x2d,
        0x4a => 0x24,
        0x4b => 0x21,
        0x4c => 0x2e,
        0x4d => 0x23,
        0x4e => 0x22,
        0x4f => 0x27,
        0x50 => 0x25,
        0x51 => 0x28,
        0x52 => 0x26,
        0x53 => 0x90,
        0x54 => 0x6f,
        0x55 => 0x6a,
        0x56 => 0x6d,
        0x57 => 0x6b,
        0x58 => 0x0d,
        0x59 => 0x61,
        0x5a => 0x62,
        0x5b => 0x63,
        0x5c => 0x64,
        0x5d => 0x65,
        0x5e => 0x66,
        0x5f => 0x67,
        0x60 => 0x68,
        0x61 => 0x69,
        0x62 => 0x60,
        _ => 0,
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use std::collections::HashSet;

    use windows::Win32::UI::Input::KeyboardAndMouse::{
        keybd_event, mouse_event, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, MOUSEEVENTF_ABSOLUTE,
        MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SetCursorPos, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };

    use super::InputInjector;

    pub fn platform_touch(injector: &mut InputInjector, points: &[(i32, i32)]) {
        if points.is_empty() {
            if injector.pointer_down {
                unsafe {
                    mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0);
                }
                injector.pointer_down = false;
            }
            return;
        }
        // Firmware Event mode only forwards single-finger touches; map the first contact.
        let (x, y) = points[0];
        unsafe {
            let _ = SetCursorPos(x, y);
        }
        move_absolute(x, y);
        if !injector.pointer_down {
            unsafe {
                mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, 0);
            }
            injector.pointer_down = true;
        }
    }

    fn move_absolute(x: i32, y: i32) {
        unsafe {
            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
            let nx = (((x - vx) * 65535) / (vw - 1).max(1)).clamp(0, 65535);
            let ny = (((y - vy) * 65535) / (vh - 1).max(1)).clamp(0, 65535);
            mouse_event(
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                nx,
                ny,
                0,
                0,
            );
        }
    }

    pub fn platform_sync_keys(injector: &mut InputInjector, desired: &HashSet<u32>) {
        for &vk in &injector.active_keys {
            if !desired.contains(&vk) {
                unsafe {
                    keybd_event(vk as u8, 0, KEYEVENTF_KEYUP, 0);
                }
            }
        }
        for &vk in desired {
            if !injector.active_keys.contains(&vk) {
                unsafe {
                    keybd_event(vk as u8, 0, KEYBD_EVENT_FLAGS(0), 0);
                }
            }
        }
        injector.active_keys = desired.clone();
    }
}

#[cfg(not(target_os = "windows"))]
mod platform {
    use std::collections::HashSet;

    use super::InputInjector;

    pub fn platform_touch(_injector: &mut InputInjector, _points: &[(i32, i32)]) {}

    pub fn platform_sync_keys(_injector: &mut InputInjector, _desired: &HashSet<u32>) {}
}

use platform::{platform_sync_keys, platform_touch};
