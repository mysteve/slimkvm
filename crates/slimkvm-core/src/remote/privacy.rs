//! Remote Privacy Screen curtain using Windows DWM `WDA_EXCLUDEFROMCAPTURE` (Windows 10 2004+ / 11).
//!
//! Covers the entire physical virtual desktop with an opaque matte-black click-through topmost
//! window (`WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`),
//! while `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` instructs DWM to exclude the curtain
//! from DXGI Desktop Duplication and GDI screen capture so the remote operator still sees the real desktop.
//!
//! Safety invariant: the window is created hidden and ONLY shown if `SetWindowDisplayAffinity`
//! returns `TRUE` (non-zero). If unsupported (older Windows or DWM disabled), it is destroyed
//! immediately so the remote operator is never shown a black screen.

use core::ffi::c_void;
use core::mem::size_of;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW,
    EndPaint, FillRect, PAINTSTRUCT, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, GetSystemMetrics,
    HWND_TOPMOST, HTTRANSPARENT, IsWindow, KillTimer, LWA_ALPHA, MSG, PostMessageW,
    PostQuitMessage, RegisterClassExW, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetLayeredWindowAttributes, SetTimer, SetWindowPos,
    ShowWindow, TranslateMessage, UnregisterClassW, WM_APP, WM_DISPLAYCHANGE, WM_ERASEBKGND,
    WM_NCHITTEST, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::remote::{get_proc, load_dll};
use crate::sys::sync::{Event, SrwLock};
use crate::sys::{thread, wstr};
use crate::ui::i18n;

const PRIVACY_WND_CLASS: &str = "SlimKVMPrivacyCurtain";
const WDA_EXCLUDEFROMCAPTURE: u32 = 0x0000_0011;
const WM_PRIVACY_STOP: u32 = WM_APP + 50;
const WM_PRIVACY_REFRESH: u32 = WM_APP + 51;
const IDT_TOPMOST_KEEP: usize = 1;

type SetWindowDisplayAffinityFn = unsafe extern "system" fn(HWND, u32) -> i32;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PrivacyResult {
    Off,
    Active,
    Unsupported,
}

static PRIVACY_LOCK: SrwLock<()> = SrwLock::new(());
static PRIVACY_HWND: AtomicUsize = AtomicUsize::new(0);
static PRIVACY_ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn is_active() -> bool {
    if !PRIVACY_ACTIVE.load(Ordering::Acquire) {
        return false;
    }
    let h = PRIVACY_HWND.load(Ordering::Acquire) as HWND;
    !h.is_null() && unsafe { IsWindow(h) } != 0
}

/// Enable or disable the local physical privacy curtain.
/// Safe to call from any thread; returns `PrivacyResult::Unsupported` (with no black window shown)
/// if the host Windows build / DWM rejects `WDA_EXCLUDEFROMCAPTURE`.
pub fn set_enabled(enable: bool) -> PrivacyResult {
    let _guard = PRIVACY_LOCK.lock();

    if !enable {
        stop_locked();
        return PrivacyResult::Off;
    }

    if is_active() {
        refresh_bounds_unlocked();
        return PrivacyResult::Active;
    }

    // Ensure any stale handle is cleaned up first
    stop_locked();

    let Some(set_affinity) = load_set_affinity_fn() else {
        return PrivacyResult::Unsupported;
    };
    let Some(ready_ev) = Event::new(true, false) else {
        return PrivacyResult::Unsupported;
    };
    let ready_ev = alloc::sync::Arc::new(ready_ev);
    let outcome = alloc::sync::Arc::new(AtomicU8::new(0)); // 0=pending, 1=active, 2=unsupported

    let ev_c = ready_ev.clone();
    let out_c = outcome.clone();
    if thread::spawn(move || run_privacy_thread(set_affinity, ev_c, out_c)).is_err() {
        return PrivacyResult::Unsupported;
    }

    let _ = ready_ev.wait(2_500);
    match outcome.load(Ordering::Acquire) {
        1 => PrivacyResult::Active,
        _ => {
            stop_locked();
            PrivacyResult::Unsupported
        }
    }
}

/// Re-fit the active privacy curtain if monitor layout or resolution changed.
pub fn refresh_bounds() {
    refresh_bounds_unlocked();
}

fn refresh_bounds_unlocked() {
    let h = PRIVACY_HWND.load(Ordering::Acquire) as HWND;
    if !h.is_null() && unsafe { IsWindow(h) } != 0 {
        unsafe { PostMessageW(h, WM_PRIVACY_REFRESH, 0, 0) };
    }
}

fn stop_locked() {
    PRIVACY_ACTIVE.store(false, Ordering::Release);
    let h = PRIVACY_HWND.load(Ordering::Acquire) as HWND;
    if !h.is_null() && unsafe { IsWindow(h) } != 0 {
        unsafe { PostMessageW(h, WM_PRIVACY_STOP, 0, 0) };
        for _ in 0..40 {
            if PRIVACY_HWND.load(Ordering::Acquire) == 0 {
                break;
            }
            thread::sleep_ms(15);
        }
    }
}

fn load_set_affinity_fn() -> Option<SetWindowDisplayAffinityFn> {
    let u32_mod = load_dll("user32.dll");
    let p = unsafe { get_proc(u32_mod, b"SetWindowDisplayAffinity\0") }?;
    Some(unsafe { core::mem::transmute::<*const c_void, SetWindowDisplayAffinityFn>(p) })
}

fn virtual_bounds() -> (i32, i32, i32, i32) {
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if vw > 0 && vh > 0 {
            (vx, vy, vw, vh)
        } else {
            (
                0,
                0,
                GetSystemMetrics(SM_CXSCREEN).max(640),
                GetSystemMetrics(SM_CYSCREEN).max(480),
            )
        }
    }
}

fn run_privacy_thread(
    set_affinity: SetWindowDisplayAffinityFn,
    ready_ev: alloc::sync::Arc<Event>,
    outcome: alloc::sync::Arc<AtomicU8>,
) {
    let hinst = unsafe { GetModuleHandleW(ptr::null()) };
    let cls = wstr::to_wide(PRIVACY_WND_CLASS);
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(privacy_wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: ptr::null_mut(),
        hCursor: ptr::null_mut(),
        hbrBackground: ptr::null_mut(),
        lpszMenuName: ptr::null(),
        lpszClassName: cls.as_ptr(),
        hIconSm: ptr::null_mut(),
    };
    unsafe { RegisterClassExW(&wc) };

    let (vx, vy, vw, vh) = virtual_bounds();
    // Created HIDDEN (no WS_VISIBLE) so it is never displayed unless WDA_EXCLUDEFROMCAPTURE succeeds
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_TRANSPARENT
                | WS_EX_NOACTIVATE
                | WS_EX_LAYERED,
            cls.as_ptr(),
            wstr::to_wide("SlimKVM Privacy Screen").as_ptr(),
            WS_POPUP,
            vx,
            vy,
            vw,
            vh,
            ptr::null_mut(),
            ptr::null_mut(),
            hinst,
            ptr::null(),
        )
    };
    if hwnd.is_null() {
        outcome.store(2, Ordering::Release);
        ready_ev.set();
        unsafe { UnregisterClassW(cls.as_ptr(), hinst) };
        return;
    }

    unsafe {
        SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
    }

    // Critical safety check: ONLY show curtain if DWM excludes it from DXGI/GDI capture!
    let ok = unsafe { set_affinity(hwnd, WDA_EXCLUDEFROMCAPTURE) };
    if ok == 0 {
        crate::log_warn!("Privacy Screen unsupported: SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) returned FALSE");
        unsafe {
            DestroyWindow(hwnd);
            UnregisterClassW(cls.as_ptr(), hinst);
        }
        outcome.store(2, Ordering::Release);
        ready_ev.set();
        return;
    }

    PRIVACY_HWND.store(hwnd as usize, Ordering::Release);
    PRIVACY_ACTIVE.store(true, Ordering::Release);

    unsafe {
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            vx,
            vy,
            vw,
            vh,
            SWP_NOACTIVATE,
        );
        SetTimer(hwnd, IDT_TOPMOST_KEEP, 1000, None);
    }

    outcome.store(1, Ordering::Release);
    ready_ev.set();

    let mut msg: MSG = unsafe { core::mem::zeroed() };
    while unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    PRIVACY_ACTIVE.store(false, Ordering::Release);
    PRIVACY_HWND.store(0, Ordering::Release);
    unsafe { UnregisterClassW(cls.as_ptr(), hinst) };
}

unsafe extern "system" fn privacy_wndproc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => return HTTRANSPARENT as LRESULT,
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = unsafe { core::mem::zeroed() };
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            if !hdc.is_null() {
                let (vx, vy, vw, vh) = virtual_bounds();
                let full_rc = RECT {
                    left: 0,
                    top: 0,
                    right: vw,
                    bottom: vh,
                };
                // Deep matte obsidian black curtain
                let brush = unsafe { CreateSolidBrush(0x000A_0706) };
                unsafe {
                    FillRect(hdc, &full_rc, brush);
                    DeleteObject(brush);
                }

                // Subtle low-luminance notice centered on primary monitor (invisible from afar,
                // tells local owner how to dismiss in an emergency)
                let pw = unsafe { GetSystemMetrics(SM_CXSCREEN).max(640) };
                let ph = unsafe { GetSystemMetrics(SM_CYSCREEN).max(480) };
                let mut text_rc = RECT {
                    left: -vx,
                    top: -vy,
                    right: -vx + pw,
                    bottom: -vy + ph,
                };
                let label = if i18n::is_zh() {
                    "SlimKVM 隐私保护中 · 断开远程或按 Ctrl+Alt+Home 退出"
                } else {
                    "SlimKVM Privacy Screen Active · Disconnect or press Ctrl+Alt+Home to exit"
                };
                let wtxt = wstr::to_wide(label);
                unsafe {
                    SetBkMode(hdc, TRANSPARENT as i32);
                    SetTextColor(hdc, 0x0052_4844); // Ultra-subtle dark slate gray
                    DrawTextW(
                        hdc,
                        wtxt.as_ptr(),
                        (wtxt.len() - 1) as i32,
                        &mut text_rc,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    );
                    EndPaint(hwnd, &ps);
                }
            }
            return 0;
        }
        WM_DISPLAYCHANGE | WM_PRIVACY_REFRESH => {
            let (vx, vy, vw, vh) = virtual_bounds();
            unsafe {
                SetWindowPos(hwnd, HWND_TOPMOST, vx, vy, vw, vh, SWP_NOACTIVATE);
            }
            return 0;
        }
        WM_TIMER if wp == IDT_TOPMOST_KEEP => {
            unsafe {
                SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                );
            }
            return 0;
        }
        WM_PRIVACY_STOP => {
            unsafe {
                KillTimer(hwnd, IDT_TOPMOST_KEEP);
                DestroyWindow(hwnd);
                PostQuitMessage(0);
            }
            return 0;
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}
