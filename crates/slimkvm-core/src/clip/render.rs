use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ptr;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, SetClipboardData};
use windows_sys::Win32::System::Ole::{CF_DIBV5, CF_UNICODETEXT};

use crate::clip::formats::{
    FMT_NAME_HTML, FMT_NAME_PNG, FMT_NAME_RTF, FMT_NAME_TEXT, format_ids, make_hglobal,
    make_hglobal_u32, open_clipboard_retry,
};
use crate::clip::image::png_to_dibv5;
use crate::config::NodeId;
use crate::net::frame::ClipFormatDesc;
use crate::sys::compress::decompress_xpress_huff;
use crate::sys::sync::SrwLock;
use crate::sys::thread;

const IMAGE_PREFETCH_LIMIT: u64 = 20 * 1024 * 1024; // 20 MB per Section 6.3
const MAX_CLIP_DECOMPRESS: usize = 64 * 1024 * 1024;

pub trait ClipFetcher: Send + Sync + 'static {
    fn fetch_clip_format(
        &self,
        origin: NodeId,
        seq: u64,
        format_name: &str,
        timeout_ms: u32,
    ) -> Option<Vec<u8>>;
    fn on_source_unreachable(&self);
}

#[derive(Clone)]
pub struct ActiveRemoteClip {
    pub origin: NodeId,
    pub seq: u64,
    pub timestamp: u64,
    pub formats: Vec<ClipFormatDesc>,
}

struct ImageCache {
    origin: NodeId,
    seq: u64,
    png: Vec<u8>,
}

pub struct DelayedRenderer {
    active: SrwLock<Option<ActiveRemoteClip>>,
    image_cache: SrwLock<Option<ImageCache>>,
    fetcher: SrwLock<Option<Arc<dyn ClipFetcher>>>,
}

impl DelayedRenderer {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            active: SrwLock::new(None),
            image_cache: SrwLock::new(None),
            fetcher: SrwLock::new(None),
        })
    }

    pub fn set_fetcher(&self, f: Arc<dyn ClipFetcher>) {
        *self.fetcher.lock() = Some(f);
    }

    /// Check if incoming offer is newer using (timestamp, origin_id) tie-breaking (Section 5.3).
    pub fn should_accept(&self, origin: NodeId, seq: u64, timestamp: u64) -> bool {
        let guard = self.active.lock();
        if let Some(ref cur) = *guard {
            if cur.origin == origin {
                return seq > cur.seq;
            }
            return (timestamp, origin) >= (cur.timestamp, cur.origin);
        }
        true
    }

    /// Register remote non-file clipboard offer on Windows clipboard with delayed rendering (Section 5.2 & 6.2).
    pub fn apply_offer(
        &self,
        hwnd: HWND,
        offer: ActiveRemoteClip,
        exclude_from_history: bool,
    ) -> bool {
        let ids = format_ids();
        // Drop any cached image from previous clipboard offer immediately (Section 6.3)
        *self.image_cache.lock() = None;

        if !open_clipboard_retry(hwnd) {
            return false;
        }
        unsafe { EmptyClipboard() };

        let mut has_image = false;
        for f in &offer.formats {
            let local_cf = match f.name.as_str() {
                FMT_NAME_TEXT => CF_UNICODETEXT as u32,
                FMT_NAME_HTML => ids.html,
                FMT_NAME_RTF => ids.rtf,
                FMT_NAME_PNG => {
                    has_image = true;
                    ids.png
                }
                _ => continue,
            };
            if let Some(ref inline) = f.inline_payload {
                let raw = if f.compressed {
                    decompress_xpress_huff(inline, MAX_CLIP_DECOMPRESS).unwrap_or_default()
                } else {
                    inline.clone()
                };
                if !raw.is_empty() {
                    let h = make_hglobal(&raw);
                    unsafe { SetClipboardData(local_cf, h) };
                }
            } else {
                // Delayed render: pass NULL handle so Windows sends WM_RENDERFORMAT on paste!
                unsafe { SetClipboardData(local_cf, ptr::null_mut()) };
            }
        }

        // For images, ALSO advertise CF_DIBV5 lazily (never CF_BITMAP, Section 6.2)
        if has_image {
            unsafe { SetClipboardData(CF_DIBV5 as u32, ptr::null_mut()) };
        }

        // Set SlimKVM.Origin marker (origin_id + seq) for anti-loop (Section 5.2)
        let mut marker = [0u8; 16];
        marker[..8].copy_from_slice(&offer.origin.0);
        marker[8..16].copy_from_slice(&offer.seq.to_le_bytes());
        unsafe { SetClipboardData(ids.origin, make_hglobal(&marker)) };

        if exclude_from_history {
            unsafe { SetClipboardData(ids.can_history, make_hglobal_u32(0)) };
        }

        unsafe { CloseClipboard() };
        *self.active.lock() = Some(offer);
        true
    }

    /// Background prefetch for images <= 20 MB when cursor enters this PC (Section 6.3).
    pub fn prefetch_image_if_applicable(self: &Arc<Self>) {
        let offer = match self.active.lock().clone() {
            Some(o) => o,
            None => return,
        };
        let img = offer
            .formats
            .iter()
            .find(|f| f.name == FMT_NAME_PNG && f.size <= IMAGE_PREFETCH_LIMIT);
        if img.is_none() {
            return;
        }
        // Already cached?
        if let Some(ref c) = *self.image_cache.lock() {
            if c.origin == offer.origin && c.seq == offer.seq {
                return;
            }
        }
        let this = self.clone();
        let origin = offer.origin;
        let seq = offer.seq;
        let _ = thread::spawn(move || {
            let Some(fetcher) = this.fetcher.lock().clone() else {
                return;
            };
            if let Some(png) = fetcher.fetch_clip_format(origin, seq, FMT_NAME_PNG, 5000) {
                if png.len() as u64 <= IMAGE_PREFETCH_LIMIT {
                    // Only cache if offer hasn't changed while fetching
                    let still_same = this
                        .active
                        .lock()
                        .as_ref()
                        .is_some_and(|a| a.origin == origin && a.seq == seq);
                    if still_same {
                        *this.image_cache.lock() = Some(ImageCache { origin, seq, png });
                    }
                }
            }
        });
    }

    /// Handle `WM_RENDERFORMAT` (MUST NOT call OpenClipboard/CloseClipboard!).
    pub fn render_one(&self, fmt: u32) {
        let ids = format_ids();
        let offer = match self.active.lock().clone() {
            Some(o) => o,
            None => return,
        };
        let fetcher = match self.fetcher.lock().clone() {
            Some(f) => f,
            None => return,
        };

        let data: Option<Vec<u8>> = if fmt == ids.png {
            self.get_or_fetch_png(&offer, &fetcher)
        } else if fmt == CF_DIBV5 as u32 {
            self.get_or_fetch_png(&offer, &fetcher)
                .and_then(|png| png_to_dibv5(&png))
        } else {
            let name: Option<&str> = if fmt == CF_UNICODETEXT as u32 {
                Some(FMT_NAME_TEXT)
            } else if fmt == ids.html {
                Some(FMT_NAME_HTML)
            } else if fmt == ids.rtf {
                Some(FMT_NAME_RTF)
            } else {
                None
            };
            name.and_then(|n| fetcher.fetch_clip_format(offer.origin, offer.seq, n, 5000))
        };

        match data {
            Some(bytes) if !bytes.is_empty() => {
                let h = make_hglobal(&bytes);
                unsafe { SetClipboardData(fmt, h) };
            }
            _ => {
                fetcher.on_source_unreachable();
                // Provide empty data so pasting app doesn't hang
                let empty = if fmt == CF_UNICODETEXT as u32 {
                    make_hglobal(&[0, 0])
                } else {
                    ptr::null_mut()
                };
                if !empty.is_null() {
                    unsafe { SetClipboardData(fmt, empty) };
                }
            }
        }
    }

    /// Handle `WM_RENDERALLFORMATS` before application exits (Section 5.2).
    pub fn render_all(&self, hwnd: HWND) {
        let offer = match self.active.lock().clone() {
            Some(o) => o,
            None => return,
        };
        let ids = format_ids();
        if !open_clipboard_retry(hwnd) {
            return;
        }
        for f in &offer.formats {
            if f.inline_payload.is_some() {
                continue;
            }
            match f.name.as_str() {
                FMT_NAME_TEXT => self.render_one(CF_UNICODETEXT as u32),
                FMT_NAME_HTML => self.render_one(ids.html),
                FMT_NAME_RTF => self.render_one(ids.rtf),
                FMT_NAME_PNG => {
                    self.render_one(ids.png);
                    self.render_one(CF_DIBV5 as u32);
                }
                _ => {}
            }
        }
        unsafe { CloseClipboard() };
    }

    pub fn on_lost_ownership(&self) {
        *self.active.lock() = None;
        *self.image_cache.lock() = None;
    }

    fn get_or_fetch_png(&self, offer: &ActiveRemoteClip, fetcher: &Arc<dyn ClipFetcher>) -> Option<Vec<u8>> {
        if let Some(ref c) = *self.image_cache.lock() {
            if c.origin == offer.origin && c.seq == offer.seq {
                return Some(c.png.clone());
            }
        }
        let png = fetcher.fetch_clip_format(offer.origin, offer.seq, FMT_NAME_PNG, 5000)?;
        if png.len() as u64 <= IMAGE_PREFETCH_LIMIT {
            *self.image_cache.lock() = Some(ImageCache {
                origin: offer.origin,
                seq: offer.seq,
                png: png.clone(),
            });
        }
        Some(png)
    }

    pub fn format_name_for_cf(cf: u32) -> Option<String> {
        let ids = format_ids();
        if cf == CF_UNICODETEXT as u32 {
            Some(String::from(FMT_NAME_TEXT))
        } else if cf == ids.html {
            Some(String::from(FMT_NAME_HTML))
        } else if cf == ids.rtf {
            Some(String::from(FMT_NAME_RTF))
        } else if cf == ids.png {
            Some(String::from(FMT_NAME_PNG))
        } else {
            None
        }
    }
}
