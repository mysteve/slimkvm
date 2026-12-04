use alloc::string::String;
use alloc::vec::Vec;
use core::ptr;
use windows_sys::Win32::Foundation::{
    CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows_sys::Win32::System::Environment::GetEnvironmentVariableW;
use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, SetThreadExecutionState,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::System::SystemInformation::{
    GetLocalTime, GetSystemTimeAsFileTime, GetTickCount64,
};
use windows_sys::Win32::System::WindowsProgramming::GetComputerNameW;
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_MOUSEPRESENT, SW_SHOWNORMAL,
};

use crate::sys::wstr;

/// RAII wrapper for generic Win32 HANDLE.
pub struct Handle(pub HANDLE);

unsafe impl Send for Handle {}

impl Handle {
    pub fn is_valid(&self) -> bool {
        !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if self.is_valid() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

pub fn tick_ms() -> u64 {
    unsafe { GetTickCount64() }
}

/// Overflow-safe pure 64-bit `(a * b) / d` (avoids pulling 128-bit `__udivti3` into `#![no_std]`).
#[inline]
pub fn mul_div_u64(a: u64, b: u64, d: u64) -> u64 {
    if d == 0 {
        return 0;
    }
    let q = a / d;
    let r = a % d;
    q.saturating_mul(b).saturating_add(r.saturating_mul(b) / d)
}

pub fn now_us() -> u64 {
    let mut freq: i64 = 1;
    let mut counter: i64 = 0;
    unsafe {
        QueryPerformanceFrequency(&mut freq);
        QueryPerformanceCounter(&mut counter);
    }
    if freq <= 0 || counter < 0 {
        return tick_ms() * 1000;
    }
    mul_div_u64(counter as u64, 1_000_000, freq as u64)
}

pub fn unix_time_secs() -> u64 {
    let mut ft = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    unsafe { GetSystemTimeAsFileTime(&mut ft) };
    let ticks = ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64);
    // 100-ns intervals between 1601-01-01 and 1970-01-01
    const EPOCH_DIFF: u64 = 116_444_736_000_000_000;
    ticks.saturating_sub(EPOCH_DIFF) / 10_000_000
}

pub fn today_ymd() -> String {
    let mut st = windows_sys::Win32::Foundation::SYSTEMTIME {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    unsafe { GetLocalTime(&mut st) };
    let mut s = String::with_capacity(10);
    push_dec(&mut s, st.wYear as u32, 4);
    s.push('-');
    push_dec(&mut s, st.wMonth as u32, 2);
    s.push('-');
    push_dec(&mut s, st.wDay as u32, 2);
    s
}

fn push_dec(out: &mut String, mut val: u32, width: usize) {
    let mut digits = [b'0'; 10];
    let mut i = 0;
    while val > 0 && i < 10 {
        digits[i] = b'0' + (val % 10) as u8;
        val /= 10;
        i += 1;
    }
    let count = i.max(width);
    for pos in (0..count).rev() {
        out.push(digits[pos] as char);
    }
}

pub fn computer_name() -> String {
    let mut buf = [0u16; 64];
    let mut len = buf.len() as u32;
    let ok = unsafe { GetComputerNameW(buf.as_mut_ptr(), &mut len) };
    if ok != 0 && len > 0 {
        wstr::from_wide(&buf[..len as usize])
    } else {
        String::from("PC")
    }
}

pub fn exe_path() -> String {
    let mut buf = [0u16; 1024];
    let len = unsafe { GetModuleFileNameW(ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32) };
    if len == 0 {
        String::new()
    } else {
        wstr::from_wide(&buf[..len as usize])
    }
}

pub fn exe_dir() -> String {
    let p = exe_path();
    if let Some(pos) = p.rfind('\\') {
        String::from(&p[..pos])
    } else {
        String::from(".")
    }
}

fn env_var(name: &str) -> String {
    let wname = wstr::to_wide(name);
    let mut buf = [0u16; 1024];
    let len = unsafe { GetEnvironmentVariableW(wname.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if len == 0 || len as usize >= buf.len() {
        String::new()
    } else {
        wstr::from_wide(&buf[..len as usize])
    }
}

pub fn appdata_dir() -> String {
    env_var("APPDATA")
}

pub fn local_appdata_dir() -> String {
    env_var("LOCALAPPDATA")
}

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "SlimKVM";

pub fn set_autostart(enable: bool) -> bool {
    let subkey = wstr::to_wide(RUN_SUBKEY);
    let val_name = wstr::to_wide(RUN_VALUE);
    let mut hkey: HKEY = ptr::null_mut();
    let st = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if st != 0 {
        return false;
    }
    let ok = if enable {
        let mut cmd = String::from("\"");
        cmd.push_str(&exe_path());
        cmd.push('"');
        let wcmd = wstr::to_wide(&cmd);
        let bytes = (wcmd.len() * 2) as u32;
        unsafe {
            RegSetValueExW(
                hkey,
                val_name.as_ptr(),
                0,
                REG_SZ,
                wcmd.as_ptr() as *const u8,
                bytes,
            ) == 0
        }
    } else {
        unsafe { RegDeleteValueW(hkey, val_name.as_ptr()) == 0 }
    };
    unsafe { RegCloseKey(hkey) };
    ok
}

pub fn is_autostart() -> bool {
    let subkey = wstr::to_wide(RUN_SUBKEY);
    let val_name = wstr::to_wide(RUN_VALUE);
    let mut hkey: HKEY = ptr::null_mut();
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        )
    } != 0
    {
        return false;
    }
    let mut ty: u32 = 0;
    let mut cb: u32 = 0;
    let exists = unsafe {
        RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            ptr::null_mut(),
            &mut ty,
            ptr::null_mut(),
            &mut cb,
        ) == 0
    };
    unsafe { RegCloseKey(hkey) };
    exists
}

pub fn open_file_in_shell(path: &str) {
    let verb = wstr::to_wide("open");
    let wpath = wstr::to_wide(path);
    unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb.as_ptr(),
            wpath.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Emit a one-shot display wake pulse when remote input arrives, without holding
/// `ES_CONTINUOUS | ES_SYSTEM_REQUIRED`, so Windows can still turn off the display,
/// sleep, and hibernate normally whenever the user is idle.
pub fn set_display_required(active: bool) {
    let flags = if active {
        ES_DISPLAY_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    unsafe {
        SetThreadExecutionState(flags);
    }
}

pub fn has_physical_mouse() -> bool {
    unsafe { GetSystemMetrics(SM_MOUSEPRESENT) != 0 }
}

/// Ensure the process runs under Per-Monitor V2 DPI awareness before any Win32 window,
/// virtual desktop metric, or low-level mouse hook is initialized.
/// Without this, hosts that embed `slimkvm-core` without a PerMonitorV2 manifest (such as
/// Tauri v2 initializing DPI awareness later on its UI thread) cache DPI-virtualized screen
/// dimensions (e.g. 1536x864 on 1920x1080@125%) while `WH_MOUSE_LL` delivers physical
/// coordinates, triggering phantom edge hits and snapping the cursor back to screen center.
pub fn enable_per_monitor_dpi_awareness() {
    unsafe {
        if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) == 0 {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE);
        }
    }
}

/// Protect secrets (X25519 private key) using Windows DPAPI tied to current user.
pub fn dpapi_protect(plaintext: &[u8]) -> Option<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: plaintext.len() as u32,
        pbData: plaintext.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    let desc = wstr::to_wide("SlimKVM Identity Key");
    let ok = unsafe {
        CryptProtectData(
            &input,
            desc.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 || output.pbData.is_null() {
        return None;
    }
    let slice = unsafe { core::slice::from_raw_parts(output.pbData, output.cbData as usize) };
    let res = slice.to_vec();
    unsafe { LocalFree(output.pbData as *mut core::ffi::c_void) };
    Some(res)
}

pub fn dpapi_unprotect(ciphertext: &[u8]) -> Option<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: ciphertext.len() as u32,
        pbData: ciphertext.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            ptr::null_mut(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 || output.pbData.is_null() {
        return None;
    }
    let slice = unsafe { core::slice::from_raw_parts(output.pbData, output.cbData as usize) };
    let res = slice.to_vec();
    unsafe { LocalFree(output.pbData as *mut core::ffi::c_void) };
    Some(res)
}
