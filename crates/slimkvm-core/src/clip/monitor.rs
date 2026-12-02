use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::size_of;
use core::ptr;
use core::sync::atomic::{AtomicU64, Ordering};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, GetClipboardOwner, RemoveClipboardFormatListener,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, HWND_MESSAGE, KillTimer, PostMessageW,
    RegisterClassExW, SetTimer, WM_APP, WM_CLIPBOARDUPDATE, WM_DESTROYCLIPBOARD,
    WM_RENDERALLFORMATS, WM_RENDERFORMAT, WM_TIMER, WNDCLASSEXW,
};

use crate::clip::formats::{
    CapturedOffer, FMT_NAME_HTML, FMT_NAME_PNG, FMT_NAME_RTF, FMT_NAME_TEXT, LocalClipSnapshot,
    capture_local_clipboard,
};
use crate::clip::image::dib_to_png;
use crate::clip::render::{ActiveRemoteClip, DelayedRenderer};
use crate::config::Options;
use crate::sys::compress::compress_xpress_huff;
use crate::sys::sync::SrwLock;
use crate::sys::wstr;

const IDT_CLIP_DEBOUNCE: usize = 1;
const DEBOUNCE_MS: u32 = 300; // Section 5.1

pub const WM_CLIP_APPLY_REMOTE: u32 = WM_APP + 30;
pub const WM_CLIP_APPLY_FILES: u32 = WM_APP + 31;

pub trait ClipMonitorCallback: Send + Sync + 'static {
    fn get_options(&self) -> Options;
    fn is_paused(&self) -> bool;
    fn on_local_clipboard_captured(&self, captured: CapturedOffer);
    fn on_install_remote_file_object(&self, hwnd: HWND);
}

struct ClipMonitorGlobal {
    hwnd: usize,
    renderer: Option<Arc<DelayedRenderer>>,
    cb: Option<Arc<dyn ClipMonitorCallback>>,
    pending_remote: Option<ActiveRemoteClip>,
    local_snapshot: Option<LocalClipSnapshot>,
}

static MONITOR_STATE: SrwLock<ClipMonitorGlobal> = SrwLock::new(ClipMonitorGlobal {
    hwnd: 0,
    renderer: None,
    cb: None,
    pending_remote: None,
    local_snapshot: None,
});
static LOCAL_SEQ: AtomicU64 = AtomicU64::new(1);

/// Create the hidden `HWND_MESSAGE` clipboard monitor on the UI (STA) thread (Section 16.1).
pub fn create_clipboard_window(
    renderer: Arc<DelayedRenderer>,
    cb: Arc<dyn ClipMonitorCallback>,
) -> Option<HWND> {
    let hinst = unsafe { GetModuleHandleW(ptr::null()) };
    let cls = wstr::to_wide("SlimKVMClip");
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(clip_wndproc),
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

    let hwnd = unsafe {
        CreateWindowExW(
            0,
            cls.as_ptr(),
            ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            ptr::null_mut(),
            hinst,
            ptr::null(),
        )
    };
    if hwnd.is_null() {
        return None;
    }

    {
        let mut g = MONITOR_STATE.lock();
        g.hwnd = hwnd as usize;
        g.renderer = Some(renderer);
        g.cb = Some(cb);
    }

    unsafe { AddClipboardFormatListener(hwnd) };
    Some(hwnd)
}

pub fn destroy_clipboard_window() {
    let hwnd = {
        let mut g = MONITOR_STATE.lock();
        let h = g.hwnd as HWND;
        g.hwnd = 0;
        h
    };
    if !hwnd.is_null() {
        unsafe {
            RemoveClipboardFormatListener(hwnd);
            DestroyWindow(hwnd);
        }
    }
}

/// Post remote text/html/rtf/image offer to UI thread to install delayed rendering.
pub fn post_apply_remote_clip(offer: ActiveRemoteClip) {
    let hwnd = {
        let mut g = MONITOR_STATE.lock();
        g.pending_remote = Some(offer);
        g.hwnd as HWND
    };
    if !hwnd.is_null() {
        unsafe { PostMessageW(hwnd, WM_CLIP_APPLY_REMOTE, 0, 0) };
    }
}

/// Post remote file offer installation (`OleSetClipboard`) onto STA UI thread.
pub fn post_install_remote_files() {
    let hwnd = MONITOR_STATE.lock().hwnd as HWND;
    if !hwnd.is_null() {
        unsafe { PostMessageW(hwnd, WM_CLIP_APPLY_FILES, 0, 0) };
    }
}

/// Serve a remote `ClipFetch` request from our latest local clipboard snapshot.
/// Returns `(compressed, payload_bytes)`.
pub fn serve_local_clip_fetch(seq: u64, format_name: &str) -> Option<(bool, Vec<u8>)> {
    let snap = MONITOR_STATE.lock().local_snapshot.clone()?;
    if snap.seq != seq {
        return None;
    }
    match format_name {
        FMT_NAME_TEXT => {
            let raw = snap.text_utf16?;
            compress_if_smaller(&raw)
        }
        FMT_NAME_HTML => {
            let raw = snap.html?;
            compress_if_smaller(&raw)
        }
        FMT_NAME_RTF => {
            let raw = snap.rtf?;
            compress_if_smaller(&raw)
        }
        FMT_NAME_PNG => {
            if let Some(png) = snap.png {
                // PNG is already compressed (Section 8.3)
                Some((false, png))
            } else if let Some(dib) = snap.raw_dib {
                // Lazy DIB -> PNG WIC conversion only when requested (Section 6.1)
                let png = dib_to_png(&dib)?;
                // Cache encoded PNG on snapshot for any second fetch
                if let Some(ref mut cur) = MONITOR_STATE.lock().local_snapshot {
                    if cur.seq == seq {
                        cur.png = Some(png.clone());
                    }
                }
                Some((false, png))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Store a synthetic PNG snapshot (used by built-in Ctrl+Alt+S screenshot feature F8).
pub fn set_synthetic_png_snapshot(png: Vec<u8>) -> u64 {
    let seq = LOCAL_SEQ.fetch_add(1, Ordering::Relaxed);
    let snap = LocalClipSnapshot {
        seq,
        text_utf16: None,
        html: None,
        rtf: None,
        png: Some(png),
        raw_dib: None,
        hdrop_paths: Vec::new(),
        is_cut: false,
    };
    MONITOR_STATE.lock().local_snapshot = Some(snap);
    seq
}

/// Store a synthetic UTF-16 text snapshot (used by Web UI direct clipboard push).
pub fn set_synthetic_text_snapshot(text_utf16: Vec<u8>) -> u64 {
    let seq = LOCAL_SEQ.fetch_add(1, Ordering::Relaxed);
    let snap = LocalClipSnapshot {
        seq,
        text_utf16: Some(text_utf16),
        html: None,
        rtf: None,
        png: None,
        raw_dib: None,
        hdrop_paths: Vec::new(),
        is_cut: false,
    };
    MONITOR_STATE.lock().local_snapshot = Some(snap);
    seq
}

fn compress_if_smaller(raw: &[u8]) -> Option<(bool, Vec<u8>)> {
    if raw.len() >= 256 {
        if let Some(c) = compress_xpress_huff(raw) {
            if c.len() < raw.len() {
                return Some((true, c));
            }
        }
    }
    Some((false, raw.to_vec()))
}

unsafe extern "system" fn clip_wndproc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLIPBOARDUPDATE => {
            // Ignore updates caused by ourselves (Section 5.1 / 5.3)
            if unsafe { GetClipboardOwner() } == hwnd {
                return 0;
            }
            // Debounce rapid multi-write copies (300 ms, Section 5.1)
            unsafe { SetTimer(hwnd, IDT_CLIP_DEBOUNCE, DEBOUNCE_MS, None) };
            return 0;
        }
        WM_TIMER if wp == IDT_CLIP_DEBOUNCE => {
            unsafe { KillTimer(hwnd, IDT_CLIP_DEBOUNCE) };
            let cb = MONITOR_STATE.lock().cb.clone();
            if let Some(cb) = cb {
                if !cb.is_paused() {
                    let opts = cb.get_options();
                    let seq = LOCAL_SEQ.fetch_add(1, Ordering::Relaxed);
                    if let Some(captured) = capture_local_clipboard(hwnd, seq, &opts) {
                        MONITOR_STATE.lock().local_snapshot = Some(captured.snapshot.clone());
                        cb.on_local_clipboard_captured(captured);
                    }
                }
            }
            return 0;
        }
        WM_RENDERFORMAT => {
            let renderer = MONITOR_STATE.lock().renderer.clone();
            if let Some(r) = renderer {
                r.render_one(wp as u32);
            }
            return 0;
        }
        WM_RENDERALLFORMATS => {
            let renderer = MONITOR_STATE.lock().renderer.clone();
            if let Some(r) = renderer {
                r.render_all(hwnd);
            }
            return 0;
        }
        WM_DESTROYCLIPBOARD => {
            let renderer = MONITOR_STATE.lock().renderer.clone();
            if let Some(r) = renderer {
                r.on_lost_ownership();
            }
            return 0;
        }
        WM_CLIP_APPLY_REMOTE => {
            let (offer, renderer, exclude_hist) = {
                let mut g = MONITOR_STATE.lock();
                let o = g.pending_remote.take();
                let r = g.renderer.clone();
                let ex = g
                    .cb
                    .as_ref()
                    .map(|c| c.get_options().clip_exclude_history)
                    .unwrap_or(false);
                (o, r, ex)
            };
            if let (Some(offer), Some(renderer)) = (offer, renderer) {
                renderer.apply_offer(hwnd, offer, exclude_hist);
            }
            return 0;
        }
        WM_CLIP_APPLY_FILES => {
            let cb = MONITOR_STATE.lock().cb.clone();
            if let Some(cb) = cb {
                cb.on_install_remote_file_object(hwnd);
            }
            return 0;
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}
