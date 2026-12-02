use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, VK_CAPITAL, VK_CONTROL, VK_END, VK_HOME, VK_LEFT, VK_LWIN,
    VK_MENU, VK_NUMLOCK, VK_RIGHT, VK_RWIN, VK_SCROLL, VK_SHIFT,
};

/// Magic tag placed in `dwExtraInfo` of every `SendInput` call so our own hooks pass it through.
pub const SLIMKVM_MAGIC: usize = 0x534C_4B56_4D31;
/// Probe magic tag used by the 2-second hook liveness self-check (Section 12 #3).
pub const SLIMKVM_PROBE_MAGIC: usize = 0x534C_4B56_5052;

/// Hotkey actions intercepted globally by `WH_KEYBOARD_LL`.
#[derive(Copy, Clone, PartialEq, Eq)]
pub enum HotkeyAction {
    ReturnLocal,
    SwitchLeft,
    SwitchRight,
    SwitchSlot(u8), // 1..=8
    SendSas,
    DownloadAndCopy,
    ScreenshotToTarget,
    ToggleLockLocal,
}

/// 256-bit scancode state table + 8-bit mouse button state table to guarantee zero stuck keys.
pub struct PressedState {
    keys: [u64; 4], // index = (scan & 0x7F) | (if ext { 0x80 } else { 0 })
    buttons: u8,    // bit0=L, bit1=R, bit2=M, bit3=X1, bit4=X2
}

impl PressedState {
    pub const fn new() -> Self {
        Self {
            keys: [0; 4],
            buttons: 0,
        }
    }

    #[inline]
    fn key_index(scancode: u16, extended: bool) -> usize {
        ((scancode as usize) & 0x7F) | if extended { 0x80 } else { 0 }
    }

    pub fn set_key(&mut self, scancode: u16, extended: bool, down: bool) {
        let idx = Self::key_index(scancode, extended);
        let word = idx / 64;
        let bit = 1u64 << (idx % 64);
        if down {
            self.keys[word] |= bit;
        } else {
            self.keys[word] &= !bit;
        }
    }

    pub fn set_button(&mut self, button: u8, down: bool) {
        if button < 5 {
            let bit = 1u8 << button;
            if down {
                self.buttons |= bit;
            } else {
                self.buttons &= !bit;
            }
        }
    }

    pub fn take_all_pressed_keys(&mut self) -> alloc::vec::Vec<(u16, bool)> {
        let mut out = alloc::vec::Vec::new();
        for w in 0..4 {
            let mut bits = self.keys[w];
            self.keys[w] = 0;
            while bits != 0 {
                let tz = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let idx = w * 64 + tz;
                let scan = (idx & 0x7F) as u16;
                let ext = (idx & 0x80) != 0;
                out.push((scan, ext));
            }
        }
        out
    }

    pub fn take_all_pressed_buttons(&mut self) -> alloc::vec::Vec<u8> {
        let mut out = alloc::vec::Vec::new();
        let mut b = self.buttons;
        self.buttons = 0;
        for i in 0..5u8 {
            if (b & (1 << i)) != 0 {
                out.push(i);
                b &= !(1 << i);
            }
        }
        out
    }
}

pub fn get_local_modifiers() -> u16 {
    let mut m = 0u16;
    unsafe {
        if (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0 {
            m |= 1 << 0;
        }
        if (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0 {
            m |= 1 << 1;
        }
        if (GetAsyncKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0 {
            m |= 1 << 2;
        }
        if (GetAsyncKeyState(VK_LWIN as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_RWIN as i32) as u16 & 0x8000) != 0
        {
            m |= 1 << 3;
        }
    }
    m
}

pub fn is_vk_down(vk: u16) -> bool {
    if vk == 0 {
        return true;
    }
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

/// Bit 0 = Caps Lock, Bit 1 = Num Lock, Bit 2 = Scroll Lock.
pub fn get_local_lock_keys() -> u8 {
    let mut l = 0u8;
    unsafe {
        if (GetKeyState(VK_CAPITAL as i32) & 1) != 0 {
            l |= 1 << 0;
        }
        if (GetKeyState(VK_NUMLOCK as i32) & 1) != 0 {
            l |= 1 << 1;
        }
        if (GetKeyState(VK_SCROLL as i32) & 1) != 0 {
            l |= 1 << 2;
        }
    }
    l
}

/// Detect global SlimKVM hotkeys on key-down (`Ctrl+Alt+...`).
pub fn match_hotkey(vk: u32, ctrl: bool, alt: bool, shift: bool) -> Option<HotkeyAction> {
    if ctrl && alt && !shift {
        match vk as u16 {
            VK_HOME => return Some(HotkeyAction::ReturnLocal),
            VK_LEFT => return Some(HotkeyAction::SwitchLeft),
            VK_RIGHT => return Some(HotkeyAction::SwitchRight),
            VK_END => return Some(HotkeyAction::SendSas),
            0x31..=0x38 => return Some(HotkeyAction::SwitchSlot((vk as u8) - 0x30)), // '1'..'8'
            0x56 => return Some(HotkeyAction::DownloadAndCopy),                      // 'V'
            0x53 => return Some(HotkeyAction::ScreenshotToTarget),                   // 'S'
            VK_SCROLL => return Some(HotkeyAction::ToggleLockLocal),
            _ => {}
        }
    }
    None
}
