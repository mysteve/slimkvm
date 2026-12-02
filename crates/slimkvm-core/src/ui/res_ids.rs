use core::ffi::c_void;
use core::mem::size_of;
use core::ptr;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
};

use crate::sys::wstr;

// Icons (must match res/resource.h)
pub const IDI_TRAY_GRAY: u16 = 101;
pub const IDI_TRAY_GREEN: u16 = 102;
pub const IDI_TRAY_BLUE: u16 = 103;
pub const IDI_TRAY_RED: u16 = 104;

// Native modal/modeless dialogs (kept ultra-fast for Pairing & File Progress)
pub const IDD_PAIR: u16 = 205;
pub const IDD_PROGRESS: u16 = 206;

pub const IDC_PAIR_DESC: i32 = 1401;
pub const IDC_PAIR_CODE: i32 = 1402;
pub const IDC_PAIR_TIMER: i32 = 1403;
pub const IDC_PAIR_CONFIRM: i32 = 1404;
pub const IDC_PAIR_REJECT: i32 = 1405;

pub const IDC_PROG_FILE: i32 = 1501;
pub const IDC_PROG_BAR: i32 = 1502;
pub const IDC_PROG_SPEED: i32 = 1503;
pub const IDC_PROG_CANCEL: i32 = 1504;

// Context menu command IDs
pub const IDM_SETTINGS: u32 = 3001;
pub const IDM_PAUSE: u32 = 3002;
pub const IDM_LOCK_LOCAL: u32 = 3003;
pub const IDM_DL_COPY: u32 = 3004;
pub const IDM_DL_FOLDER: u32 = 3005;
pub const IDM_RECONNECT: u32 = 3006;
pub const IDM_OPEN_LOG: u32 = 3007;
pub const IDM_EXIT: u32 = 3008;
pub const IDM_TOGGLE_LANG: u32 = 3009;

#[inline]
pub fn make_int_resource(id: u16) -> *const u16 {
    id as usize as *const u16
}

fn is_system_dark_mode() -> bool {
    let subkey = wstr::to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let val_name = wstr::to_wide("AppsUseLightTheme");
    let mut hkey: HKEY = ptr::null_mut();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_QUERY_VALUE, &mut hkey) }
        != 0
    {
        return false;
    }
    let mut val: u32 = 1;
    let mut cb: u32 = size_of::<u32>() as u32;
    let mut ty: u32 = 0;
    let ok = unsafe {
        RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            ptr::null_mut(),
            &mut ty,
            &mut val as *mut u32 as *mut u8,
            &mut cb,
        ) == 0
    };
    unsafe { RegCloseKey(hkey) };
    ok && val == 0
}

/// Apply Win11 rounded corners + immersive dark titlebar when system is in dark mode.
pub fn apply_win11_window_style(hwnd: HWND) {
    let dll = wstr::to_wide("dwmapi.dll");
    let hmod = unsafe { LoadLibraryW(dll.as_ptr()) };
    if hmod.is_null() {
        return;
    }
    let sym = b"DwmSetWindowAttribute\0";
    let fp = unsafe { GetProcAddress(hmod, sym.as_ptr()) };
    if let Some(f) = fp {
        let dwm_set: unsafe extern "system" fn(HWND, u32, *const c_void, u32) -> i32 =
            unsafe { core::mem::transmute(f) };
        // DWMWA_WINDOW_CORNER_PREFERENCE = 33, DWMWCP_ROUND = 2
        let corner: u32 = 2;
        unsafe { dwm_set(hwnd, 33, &corner as *const u32 as *const c_void, 4) };
        if is_system_dark_mode() {
            // DWMWA_USE_IMMERSIVE_DARK_MODE = 20
            let dark: i32 = 1;
            unsafe { dwm_set(hwnd, 20, &dark as *const i32 as *const c_void, 4) };
        }
    }
}
