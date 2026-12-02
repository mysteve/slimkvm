use core::mem::size_of;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, MOUSE_MOVE_ABSOLUTE, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RID_INPUT, RIDEV_INPUTSINK, RIM_TYPEMOUSE, RegisterRawInputDevices,
};

/// Register message window to receive raw unaccelerated mouse deltas (Section 4.3).
pub fn register_raw_mouse(hwnd: HWND) -> bool {
    let rid = RAWINPUTDEVICE {
        usUsagePage: 0x01, // HID_USAGE_PAGE_GENERIC
        usUsage: 0x02,     // HID_USAGE_GENERIC_MOUSE
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: hwnd,
    };
    unsafe { RegisterRawInputDevices(&rid, 1, size_of::<RAWINPUTDEVICE>() as u32) != 0 }
}

/// Extract relative `(dx, dy)` from `WM_INPUT` `lparam`.
pub fn read_raw_mouse_delta(lparam: isize) -> Option<(i32, i32)> {
    let hraw = lparam as HRAWINPUT;
    let mut raw: RAWINPUT = unsafe { core::mem::zeroed() };
    let mut size = size_of::<RAWINPUT>() as u32;
    let got = unsafe {
        GetRawInputData(
            hraw,
            RID_INPUT,
            &mut raw as *mut RAWINPUT as *mut core::ffi::c_void,
            &mut size,
            size_of::<RAWINPUTHEADER>() as u32,
        )
    };
    if got == u32::MAX || raw.header.dwType != RIM_TYPEMOUSE {
        return None;
    }
    let mouse = unsafe { &raw.data.mouse };
    // Ignore absolute devices (tablets / SendInput absolute)
    if (mouse.usFlags & MOUSE_MOVE_ABSOLUTE as u16) != 0 {
        return None;
    }
    let dx = mouse.lLastX;
    let dy = mouse.lLastY;
    if dx == 0 && dy == 0 {
        return None;
    }
    Some((dx, dy))
}
