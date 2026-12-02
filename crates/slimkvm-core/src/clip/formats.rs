use alloc::string::String;
use alloc::vec::Vec;
use core::ptr;
use core::sync::atomic::{AtomicU32, Ordering};
use windows_sys::Win32::Foundation::{HGLOBAL, HWND};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW,
};
use windows_sys::Win32::System::Memory::{
    GLOBAL_ALLOC_FLAGS, GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT};
use windows_sys::Win32::UI::Shell::{DragQueryFileW, HDROP};

use crate::config::Options;
use crate::net::crypto::sha256;
use crate::net::frame::ClipFormatDesc;
use crate::sys::compress::compress_xpress_huff;
use crate::sys::{thread, wstr};

pub const INLINE_TEXT_LIMIT: usize = 64 * 1024;
pub const FMT_NAME_TEXT: &str = "CF_UNICODETEXT";
pub const FMT_NAME_HTML: &str = "HTML Format";
pub const FMT_NAME_RTF: &str = "Rich Text Format";
pub const FMT_NAME_PNG: &str = "PNG";
pub const FMT_NAME_FILES: &str = "SlimKVM.Files";

pub struct ClipFormatIds {
    pub html: u32,
    pub rtf: u32,
    pub png: u32,
    pub origin: u32,
    pub exclude_monitor: u32,
    pub can_history: u32,
    pub preferred_drop_effect: u32,
    pub performed_drop_effect: u32,
    pub paste_succeeded: u32,
    pub file_descriptor_w: u32,
    pub file_contents: u32,
}

static CF_HTML: AtomicU32 = AtomicU32::new(0);
static CF_RTF: AtomicU32 = AtomicU32::new(0);
static CF_PNG: AtomicU32 = AtomicU32::new(0);
static CF_ORIGIN: AtomicU32 = AtomicU32::new(0);
static CF_EXCLUDE: AtomicU32 = AtomicU32::new(0);
static CF_CAN_HIST: AtomicU32 = AtomicU32::new(0);
static CF_PREF_DROP: AtomicU32 = AtomicU32::new(0);
static CF_PERF_DROP: AtomicU32 = AtomicU32::new(0);
static CF_PASTE_OK: AtomicU32 = AtomicU32::new(0);
static CF_FGD_W: AtomicU32 = AtomicU32::new(0);
static CF_FCONT: AtomicU32 = AtomicU32::new(0);

fn reg_fmt(slot: &AtomicU32, name: &str) -> u32 {
    let v = slot.load(Ordering::Relaxed);
    if v != 0 {
        return v;
    }
    let w = wstr::to_wide(name);
    let id = unsafe { RegisterClipboardFormatW(w.as_ptr()) };
    slot.store(id, Ordering::Relaxed);
    id
}

pub fn format_ids() -> ClipFormatIds {
    ClipFormatIds {
        html: reg_fmt(&CF_HTML, "HTML Format"),
        rtf: reg_fmt(&CF_RTF, "Rich Text Format"),
        png: reg_fmt(&CF_PNG, "PNG"),
        origin: reg_fmt(&CF_ORIGIN, "SlimKVM.Origin"),
        exclude_monitor: reg_fmt(&CF_EXCLUDE, "ExcludeClipboardContentFromMonitorProcessing"),
        can_history: reg_fmt(&CF_CAN_HIST, "CanIncludeInClipboardHistory"),
        preferred_drop_effect: reg_fmt(&CF_PREF_DROP, "Preferred DropEffect"),
        performed_drop_effect: reg_fmt(&CF_PERF_DROP, "Performed DropEffect"),
        paste_succeeded: reg_fmt(&CF_PASTE_OK, "Paste Succeeded"),
        file_descriptor_w: reg_fmt(&CF_FGD_W, "FileGroupDescriptorW"),
        file_contents: reg_fmt(&CF_FCONT, "FileContents"),
    }
}

/// Open clipboard with up to 10 retries, 50 ms apart (Section 12 #10).
pub fn open_clipboard_retry(hwnd: HWND) -> bool {
    for _ in 0..10 {
        if unsafe { OpenClipboard(hwnd) } != 0 {
            return true;
        }
        thread::sleep_ms(50);
    }
    false
}

pub fn read_hglobal(h: HGLOBAL) -> Option<Vec<u8>> {
    if h.is_null() {
        return None;
    }
    let sz = unsafe { GlobalSize(h) };
    if sz == 0 {
        return Some(Vec::new());
    }
    let p = unsafe { GlobalLock(h) as *const u8 };
    if p.is_null() {
        return None;
    }
    let out = unsafe { core::slice::from_raw_parts(p, sz).to_vec() };
    unsafe { GlobalUnlock(h) };
    Some(out)
}

pub fn make_hglobal(data: &[u8]) -> HGLOBAL {
    let sz = data.len().max(1);
    let h = unsafe { GlobalAlloc(GMEM_MOVEABLE as GLOBAL_ALLOC_FLAGS, sz) };
    if h.is_null() {
        return ptr::null_mut();
    }
    let p = unsafe { GlobalLock(h) as *mut u8 };
    if !p.is_null() {
        if data.is_empty() {
            unsafe { *p = 0 };
        } else {
            unsafe { ptr::copy_nonoverlapping(data.as_ptr(), p, data.len()) };
        }
        unsafe { GlobalUnlock(h) };
    }
    h
}

pub fn make_hglobal_u32(val: u32) -> HGLOBAL {
    make_hglobal(&val.to_le_bytes())
}

/// Local clipboard snapshot kept on source machine to serve lazy `ClipFetch` requests.
#[derive(Clone)]
pub struct LocalClipSnapshot {
    pub seq: u64,
    pub text_utf16: Option<Vec<u8>>,
    pub html: Option<Vec<u8>>,
    pub rtf: Option<Vec<u8>>,
    pub png: Option<Vec<u8>>,
    /// Raw DIB/DIBV5 kept unencoded until someone actually fetches PNG (Section 6.1 lazy WIC encode).
    pub raw_dib: Option<Vec<u8>>,
    pub hdrop_paths: Vec<String>,
    pub is_cut: bool,
}

pub struct CapturedOffer {
    pub snapshot: LocalClipSnapshot,
    pub formats: Vec<ClipFormatDesc>,
}

/// Inspect current clipboard under OpenClipboard, honoring password-manager exclusion markers (Section 5.1).
pub fn capture_local_clipboard(hwnd: HWND, seq: u64, opts: &Options) -> Option<CapturedOffer> {
    let ids = format_ids();

    // Quick lock-free check before opening clipboard
    if unsafe { IsClipboardFormatAvailable(ids.origin) } != 0 {
        return None; // Loop prevention (Section 5.3)
    }
    if unsafe { IsClipboardFormatAvailable(ids.exclude_monitor) } != 0 {
        return None; // Password manager exclusion (Section 5.1)
    }

    if !open_clipboard_retry(hwnd) {
        return None;
    }

    let result = (|| -> Option<CapturedOffer> {
        // Re-check origin and CanIncludeInClipboardHistory == 0 inside lock
        if unsafe { IsClipboardFormatAvailable(ids.origin) } != 0
            || unsafe { IsClipboardFormatAvailable(ids.exclude_monitor) } != 0
        {
            return None;
        }
        if unsafe { IsClipboardFormatAvailable(ids.can_history) } != 0 {
            let h = unsafe { GetClipboardData(ids.can_history) };
            if let Some(b) = read_hglobal(h) {
                if b.len() >= 4 && u32::from_le_bytes([b[0], b[1], b[2], b[3]]) == 0 {
                    return None; // Password manager / sensitive data (Section 5.1)
                }
            }
        }

        let max_bytes = (opts.clip_max_mb as usize).max(1) * 1024 * 1024;
        let mut formats = Vec::new();
        let mut snap = LocalClipSnapshot {
            seq,
            text_utf16: None,
            html: None,
            rtf: None,
            png: None,
            raw_dib: None,
            hdrop_paths: Vec::new(),
            is_cut: false,
        };

        // 1. Check CF_HDROP (Files) first if enabled
        if opts.clip_files && unsafe { IsClipboardFormatAvailable(CF_HDROP as u32) } != 0 {
            let h = unsafe { GetClipboardData(CF_HDROP as u32) };
            let paths = extract_hdrop_paths(h as HDROP);
            if !paths.is_empty() {
                if unsafe { IsClipboardFormatAvailable(ids.preferred_drop_effect) } != 0 {
                    let he = unsafe { GetClipboardData(ids.preferred_drop_effect) };
                    if let Some(b) = read_hglobal(he) {
                        if b.len() >= 4 {
                            let eff = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                            snap.is_cut = (eff & 2) != 0; // DROPEFFECT_MOVE = 2
                        }
                    }
                }
                snap.hdrop_paths = paths;
                formats.push(ClipFormatDesc {
                    format_id: CF_HDROP as u32,
                    name: String::from(FMT_NAME_FILES),
                    size: snap.hdrop_paths.len() as u64,
                    hash: [0u8; 32],
                    compressed: false,
                    inline_payload: None,
                });
                return Some(CapturedOffer {
                    snapshot: snap,
                    formats,
                });
            }
        }

        // 2. Check Image (PNG preferred over DIBV5/DIB, Section 6.1)
        if opts.clip_image {
            if unsafe { IsClipboardFormatAvailable(ids.png) } != 0 {
                let h = unsafe { GetClipboardData(ids.png) };
                if let Some(png) = read_hglobal(h) {
                    if !png.is_empty() && png.len() <= max_bytes {
                        let hash = sha256(&png);
                        formats.push(ClipFormatDesc {
                            format_id: ids.png,
                            name: String::from(FMT_NAME_PNG),
                            size: png.len() as u64,
                            hash,
                            compressed: false,
                            inline_payload: None,
                        });
                        snap.png = Some(png);
                    }
                }
            } else if unsafe { IsClipboardFormatAvailable(CF_DIBV5 as u32) } != 0
                || unsafe { IsClipboardFormatAvailable(CF_DIB as u32) } != 0
            {
                let cf = if unsafe { IsClipboardFormatAvailable(CF_DIBV5 as u32) } != 0 {
                    CF_DIBV5 as u32
                } else {
                    CF_DIB as u32
                };
                let h = unsafe { GetClipboardData(cf) };
                if let Some(dib) = read_hglobal(h) {
                    if !dib.is_empty() && dib.len() <= max_bytes.saturating_mul(4) {
                        // Do NOT run WIC encode now; keep raw DIB and encode lazily on ClipFetch (Section 6.1)
                        let hash = sha256(&dib);
                        formats.push(ClipFormatDesc {
                            format_id: ids.png,
                            name: String::from(FMT_NAME_PNG),
                            size: (dib.len() / 4).max(1) as u64, // estimated PNG size
                            hash,
                            compressed: false,
                            inline_payload: None,
                        });
                        snap.raw_dib = Some(dib);
                    }
                }
            }
        }

        // 3. Text / HTML / RTF (Section 5.1)
        if opts.clip_text {
            if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT as u32) } != 0 {
                let h = unsafe { GetClipboardData(CF_UNICODETEXT as u32) };
                if let Some(text) = read_hglobal(h) {
                    if !text.is_empty() && text.len() <= max_bytes {
                        let hash = sha256(&text);
                        let (compressed, inline_payload) = if text.len() <= INLINE_TEXT_LIMIT {
                            if let Some(c) = compress_xpress_huff(&text) {
                                if c.len() < text.len() {
                                    (true, Some(c))
                                } else {
                                    (false, Some(text.clone()))
                                }
                            } else {
                                (false, Some(text.clone()))
                            }
                        } else {
                            (false, None)
                        };
                        formats.push(ClipFormatDesc {
                            format_id: CF_UNICODETEXT as u32,
                            name: String::from(FMT_NAME_TEXT),
                            size: text.len() as u64,
                            hash,
                            compressed,
                            inline_payload,
                        });
                        snap.text_utf16 = Some(text);
                    }
                }
            }
            if unsafe { IsClipboardFormatAvailable(ids.html) } != 0 {
                let h = unsafe { GetClipboardData(ids.html) };
                if let Some(html) = read_hglobal(h) {
                    if !html.is_empty() && html.len() <= max_bytes {
                        let hash = sha256(&html);
                        formats.push(ClipFormatDesc {
                            format_id: ids.html,
                            name: String::from(FMT_NAME_HTML),
                            size: html.len() as u64,
                            hash,
                            compressed: false,
                            inline_payload: None,
                        });
                        snap.html = Some(html);
                    }
                }
            }
            if unsafe { IsClipboardFormatAvailable(ids.rtf) } != 0 {
                let h = unsafe { GetClipboardData(ids.rtf) };
                if let Some(rtf) = read_hglobal(h) {
                    if !rtf.is_empty() && rtf.len() <= max_bytes {
                        let hash = sha256(&rtf);
                        formats.push(ClipFormatDesc {
                            format_id: ids.rtf,
                            name: String::from(FMT_NAME_RTF),
                            size: rtf.len() as u64,
                            hash,
                            compressed: false,
                            inline_payload: None,
                        });
                        snap.rtf = Some(rtf);
                    }
                }
            }
        }

        if formats.is_empty() {
            None
        } else {
            Some(CapturedOffer {
                snapshot: snap,
                formats,
            })
        }
    })();

    unsafe { CloseClipboard() };
    result
}

pub fn extract_hdrop_paths(hdrop: HDROP) -> Vec<String> {
    if hdrop.is_null() {
        return Vec::new();
    }
    let count = unsafe { DragQueryFileW(hdrop, u32::MAX, ptr::null_mut(), 0) };
    let mut paths = Vec::with_capacity(count.min(4096) as usize);
    for i in 0..count {
        let len = unsafe { DragQueryFileW(hdrop, i, ptr::null_mut(), 0) };
        if len == 0 || len > 32768 {
            continue;
        }
        let mut buf = alloc::vec![0u16; (len + 1) as usize];
        let got = unsafe { DragQueryFileW(hdrop, i, buf.as_mut_ptr(), len + 1) };
        if got > 0 {
            paths.push(wstr::from_wide(&buf[..got as usize]));
        }
    }
    paths
}
