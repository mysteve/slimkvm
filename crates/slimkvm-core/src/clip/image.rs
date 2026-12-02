use alloc::vec;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::mem::size_of;
use core::ptr;
use windows_sys::Win32::Foundation::{HGLOBAL, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BI_BITFIELDS, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BITMAPV5HEADER, BitBlt,
    CreateCompatibleBitmap, CreateCompatibleDC, CreatePen, CreateSolidBrush, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GetDC, GetDIBits, HALFTONE, InvalidateRect, PAINTSTRUCT, PS_SOLID,
    Rectangle, ReleaseDC, SRCCOPY, SelectObject, SetStretchBltMode, StretchBlt, BeginPaint,
    EndPaint, FillRect,
};
use windows_sys::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize, STATFLAG_NONAME, STATSTG,
};
use windows_sys::Win32::System::Com::StructuredStorage::{
    CreateStreamOnHGlobal, GetHGlobalFromStream,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{
    GLOBAL_ALLOC_FLAGS, GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CURSORINFO, CURSOR_SHOWING, CreateWindowExW, DI_NORMAL, DefWindowProcW, DestroyWindow,
    DispatchMessageW, DrawIconEx, GetCursorInfo, GetIconInfo, GetMessageW, GetSystemMetrics,
    ICONINFO, IDC_CROSS, LWA_ALPHA, LoadCursorW, MSG, PostQuitMessage, RegisterClassExW,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOW,
    SetLayeredWindowAttributes, ShowWindow, TranslateMessage, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows_sys::core::{BOOL, GUID, HRESULT};

use crate::layout::{enum_local_monitors, virtual_desktop_rect};
use crate::sys::{perf, win, wstr};

// Verified Windows SDK 10.0.26100.0 WIC GUIDs
const CLSID_WIC_IMAGING_FACTORY: GUID = GUID::from_u128(0xcacaf262_9370_4615_a13b_9f5539da4c0a);
const IID_IWIC_IMAGING_FACTORY: GUID = GUID::from_u128(0xec5ec8a9_c395_4314_9c77_54d7a935ff70);
const GUID_CONTAINER_FORMAT_PNG: GUID = GUID::from_u128(0x1b7cfaf4_713f_473c_bbcd_6137425faeaf);
const GUID_CONTAINER_FORMAT_JPEG: GUID = GUID::from_u128(0x19e4a5aa_5662_4fc5_a0c0_1758028e1057);
const GUID_WIC_PIXEL_FORMAT_32BPP_BGRA: GUID = GUID::from_u128(0x6fddc324_4e03_4bfe_b185_3d77768dc90f);
const GUID_WIC_PIXEL_FORMAT_24BPP_BGR: GUID = GUID::from_u128(0x6fddc324_4e03_4bfe_b185_3d77768dc90c);

const WIC_BITMAP_ENCODER_NO_CACHE: u32 = 2;
const WIC_DECODE_METADATA_CACHE_ON_DEMAND: u32 = 0;
const LCS_SRGB: u32 = 0x73524742;
const LCS_GM_IMAGES: u32 = 4;

#[repr(C)]
struct ComObj {
    vtbl: *const *const c_void,
}

#[inline]
unsafe fn com_release(obj: *mut c_void) {
    if !obj.is_null() {
        unsafe {
            let vtbl = (*(obj as *const ComObj)).vtbl;
            let f: unsafe extern "system" fn(*mut c_void) -> u32 =
                core::mem::transmute(*vtbl.add(2));
            f(obj);
        }
    }
}

struct ComPtr(*mut c_void);
impl Drop for ComPtr {
    fn drop(&mut self) {
        unsafe { com_release(self.0) };
    }
}

fn create_wic_factory() -> Option<ComPtr> {
    let mut ptr: *mut c_void = ptr::null_mut();
    let hr = unsafe {
        CoCreateInstance(
            &CLSID_WIC_IMAGING_FACTORY,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_IWIC_IMAGING_FACTORY,
            &mut ptr,
        )
    };
    if hr < 0 || ptr.is_null() {
        None
    } else {
        Some(ComPtr(ptr))
    }
}

#[repr(C)]
struct PropBag2 {
    dw_type: u32,
    vt: u16,
    cf_type: u16,
    dw_hint: u32,
    pstr_name: *mut u16,
    clsid: GUID,
}

#[repr(C)]
struct VariantR4 {
    vt: u16,
    r1: u16,
    r2: u16,
    r3: u16,
    val: f32,
    pad: [u8; 12],
}

/// Encode raw top-down 32bpp BGRA or 24bpp BGR pixels to PNG bytes via WIC (`windowscodecs.dll`).
pub fn encode_pixels_to_png(
    width: u32,
    height: u32,
    pixels: &[u8],
    has_alpha: bool,
) -> Option<Vec<u8>> {
    encode_pixels_wic(
        width,
        height,
        pixels,
        if has_alpha { width * 4 } else { width * 3 },
        has_alpha,
        &GUID_CONTAINER_FORMAT_PNG,
        None,
    )
}

/// Encode raw top-down 24bpp BGR pixels (arbitrary 4-byte aligned stride) to JPEG via WIC.
pub fn encode_pixels_to_jpeg(
    width: u32,
    height: u32,
    stride: u32,
    pixels_bgr24: &[u8],
    quality_pct: u8,
) -> Option<Vec<u8>> {
    let q = (quality_pct.clamp(25, 95) as f32) / 100.0;
    encode_pixels_wic(
        width,
        height,
        pixels_bgr24,
        stride,
        false,
        &GUID_CONTAINER_FORMAT_JPEG,
        Some(q),
    )
}

fn encode_pixels_wic(
    width: u32,
    height: u32,
    pixels: &[u8],
    stride: u32,
    has_alpha: bool,
    container_fmt: &GUID,
    jpeg_quality: Option<f32>,
) -> Option<Vec<u8>> {
    if width == 0 || height == 0 {
        return None;
    }
    let expected = (stride as usize).checked_mul(height as usize)?;
    if pixels.len() < expected {
        return None;
    }

    let co_hr = unsafe { CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) };
    let need_uninit = co_hr == 0 || co_hr == 1;

    let res = (|| -> Option<Vec<u8>> {
        let factory = create_wic_factory()?;
        let mut istream: *mut c_void = ptr::null_mut();
        if unsafe { CreateStreamOnHGlobal(ptr::null_mut(), 1, &mut istream) } < 0 || istream.is_null() {
            return None;
        }
        let istream = ComPtr(istream);

        // IWICImagingFactory[8] = CreateEncoder
        let mut encoder_ptr: *mut c_void = ptr::null_mut();
        let hr: HRESULT = unsafe {
            let vtbl = (*(factory.0 as *const ComObj)).vtbl;
            let create_encoder: unsafe extern "system" fn(
                *mut c_void,
                *const GUID,
                *const GUID,
                *mut *mut c_void,
            ) -> HRESULT = core::mem::transmute(*vtbl.add(8));
            create_encoder(factory.0, container_fmt, ptr::null(), &mut encoder_ptr)
        };
        if hr < 0 || encoder_ptr.is_null() {
            return None;
        }
        let encoder = ComPtr(encoder_ptr);

        // IWICBitmapEncoder[3] = Initialize
        let hr: HRESULT = unsafe {
            let vtbl = (*(encoder.0 as *const ComObj)).vtbl;
            let init: unsafe extern "system" fn(*mut c_void, *mut c_void, u32) -> HRESULT =
                core::mem::transmute(*vtbl.add(3));
            init(encoder.0, istream.0, WIC_BITMAP_ENCODER_NO_CACHE)
        };
        if hr < 0 {
            return None;
        }

        // IWICBitmapEncoder[10] = CreateNewFrame
        let mut frame_ptr: *mut c_void = ptr::null_mut();
        let mut props_ptr: *mut c_void = ptr::null_mut();
        let hr: HRESULT = unsafe {
            let vtbl = (*(encoder.0 as *const ComObj)).vtbl;
            let create_frame: unsafe extern "system" fn(
                *mut c_void,
                *mut *mut c_void,
                *mut *mut c_void,
            ) -> HRESULT = core::mem::transmute(*vtbl.add(10));
            create_frame(encoder.0, &mut frame_ptr, &mut props_ptr)
        };
        if hr < 0 || frame_ptr.is_null() {
            unsafe { com_release(props_ptr) };
            return None;
        }
        let frame = ComPtr(frame_ptr);
        let props = ComPtr(props_ptr);

        // Set JPEG ImageQuality property via IPropertyBag2[4] Write when encoding JPEG
        if let Some(q) = jpeg_quality {
            if !props.0.is_null() {
                let mut wname = wstr::to_wide("ImageQuality");
                let mut pb = PropBag2 {
                    dw_type: 0,
                    vt: 0,
                    cf_type: 0,
                    dw_hint: 0,
                    pstr_name: wname.as_mut_ptr(),
                    clsid: GUID::from_u128(0),
                };
                let mut var = VariantR4 {
                    vt: 4, // VT_R4
                    r1: 0,
                    r2: 0,
                    r3: 0,
                    val: q,
                    pad: [0; 12],
                };
                unsafe {
                    let vtbl = (*(props.0 as *const ComObj)).vtbl;
                    let write_prop: unsafe extern "system" fn(
                        *mut c_void,
                        u32,
                        *mut PropBag2,
                        *mut VariantR4,
                    ) -> HRESULT = core::mem::transmute(*vtbl.add(4));
                    let _ = write_prop(props.0, 1, &mut pb, &mut var);
                }
            }
        }

        // IWICBitmapFrameEncode[3] = Initialize
        let hr: HRESULT = unsafe {
            let vtbl = (*(frame.0 as *const ComObj)).vtbl;
            let f_init: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT =
                core::mem::transmute(*vtbl.add(3));
            f_init(frame.0, props.0)
        };
        if hr < 0 {
            return None;
        }

        // IWICBitmapFrameEncode[4] = SetSize
        let hr: HRESULT = unsafe {
            let vtbl = (*(frame.0 as *const ComObj)).vtbl;
            let set_size: unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT =
                core::mem::transmute(*vtbl.add(4));
            set_size(frame.0, width, height)
        };
        if hr < 0 {
            return None;
        }

        // IWICBitmapFrameEncode[6] = SetPixelFormat
        let mut fmt = if has_alpha {
            GUID_WIC_PIXEL_FORMAT_32BPP_BGRA
        } else {
            GUID_WIC_PIXEL_FORMAT_24BPP_BGR
        };
        let hr: HRESULT = unsafe {
            let vtbl = (*(frame.0 as *const ComObj)).vtbl;
            let set_fmt: unsafe extern "system" fn(*mut c_void, *mut GUID) -> HRESULT =
                core::mem::transmute(*vtbl.add(6));
            set_fmt(frame.0, &mut fmt)
        };
        if hr < 0 {
            return None;
        }

        // IWICBitmapFrameEncode[10] = WritePixels
        let hr: HRESULT = unsafe {
            let vtbl = (*(frame.0 as *const ComObj)).vtbl;
            let write_px: unsafe extern "system" fn(
                *mut c_void,
                u32,
                u32,
                u32,
                *const u8,
            ) -> HRESULT = core::mem::transmute(*vtbl.add(10));
            write_px(frame.0, height, stride, expected as u32, pixels.as_ptr())
        };
        if hr < 0 {
            return None;
        }

        // IWICBitmapFrameEncode[12] = Commit
        let hr: HRESULT = unsafe {
            let vtbl = (*(frame.0 as *const ComObj)).vtbl;
            let commit: unsafe extern "system" fn(*mut c_void) -> HRESULT =
                core::mem::transmute(*vtbl.add(12));
            commit(frame.0)
        };
        if hr < 0 {
            return None;
        }

        // IWICBitmapEncoder[11] = Commit
        let hr: HRESULT = unsafe {
            let vtbl = (*(encoder.0 as *const ComObj)).vtbl;
            let commit: unsafe extern "system" fn(*mut c_void) -> HRESULT =
                core::mem::transmute(*vtbl.add(11));
            commit(encoder.0)
        };
        if hr < 0 {
            return None;
        }

        // Query exact stream size via IStream[12] Stat
        let mut stat: STATSTG = unsafe { core::mem::zeroed() };
        let exact_len = unsafe {
            let vtbl = (*(istream.0 as *const ComObj)).vtbl;
            let stat_fn: unsafe extern "system" fn(*mut c_void, *mut STATSTG, u32) -> HRESULT =
                core::mem::transmute(*vtbl.add(12));
            if stat_fn(istream.0, &mut stat, STATFLAG_NONAME as u32) >= 0 {
                stat.cbSize as usize
            } else {
                0
            }
        };

        let mut hglob: HGLOBAL = ptr::null_mut();
        if unsafe { GetHGlobalFromStream(istream.0, &mut hglob) } < 0 || hglob.is_null() {
            return None;
        }
        let gsz = unsafe { GlobalSize(hglob) };
        let len = if exact_len > 0 && exact_len <= gsz {
            exact_len
        } else {
            gsz
        };
        if len == 0 {
            return None;
        }
        let p = unsafe { GlobalLock(hglob) as *const u8 };
        if p.is_null() {
            return None;
        }
        let out = unsafe { core::slice::from_raw_parts(p, len).to_vec() };
        unsafe { GlobalUnlock(hglob) };
        Some(out)
    })();

    if need_uninit {
        unsafe { CoUninitialize() };
    }
    res
}

pub struct CapturedScreenFrame {
    pub width: u16,
    pub height: u16,
    pub monitor_left: i32,
    pub monitor_top: i32,
    pub monitor_w: i32,
    pub monitor_h: i32,
    pub frame_hash: u64,
    pub unchanged: bool,
    pub encode_us: u32,
    pub jpeg_data: Vec<u8>,
}

/// Capture a monitor (or full virtual desktop if `monitor_idx == 255`), overlay real mouse cursor,
/// skip JPEG encoding when pixel hash matches `last_hash`, and encode via WIC JPEG.
pub fn capture_monitor_jpeg(
    monitor_idx: u8,
    max_width: u16,
    quality: u8,
    last_hash: u64,
) -> Option<CapturedScreenFrame> {
    let t0 = win::now_us();
    let (mon_l, mon_t, mon_w, mon_h) = if monitor_idx == 255 {
        let d = virtual_desktop_rect();
        (d.x, d.y, d.w, d.h)
    } else {
        let mons = enum_local_monitors();
        let m = mons.get(monitor_idx as usize).or_else(|| mons.first())?;
        (m.left, m.top, (m.right - m.left).max(1), (m.bottom - m.top).max(1))
    };

    let cap_w = if max_width == 0 || (mon_w as u32) <= (max_width as u32) {
        mon_w as u32
    } else {
        (max_width as u32).max(320)
    };
    let cap_h = (((mon_h as u64) * (cap_w as u64)) / (mon_w as u64)).max(180) as u32;
    let stride = ((cap_w * 3 + 3) / 4) * 4;

    let mut pixels = vec![0u8; (stride as usize) * (cap_h as usize)];
    let captured_ok = unsafe {
        let screen_dc = GetDC(ptr::null_mut());
        if screen_dc.is_null() {
            return None;
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        let bmp = CreateCompatibleBitmap(screen_dc, cap_w as i32, cap_h as i32);
        let old = SelectObject(mem_dc, bmp);

        let ok = if cap_w as i32 == mon_w && cap_h as i32 == mon_h {
            BitBlt(mem_dc, 0, 0, mon_w, mon_h, screen_dc, mon_l, mon_t, SRCCOPY) != 0
        } else {
            SetStretchBltMode(mem_dc, HALFTONE as i32);
            StretchBlt(
                mem_dc,
                0,
                0,
                cap_w as i32,
                cap_h as i32,
                screen_dc,
                mon_l,
                mon_t,
                mon_w,
                mon_h,
                SRCCOPY,
            ) != 0
        };

        // Overlay current hardware cursor so viewer sees live pointer shape
        if ok {
            let mut ci: CURSORINFO = core::mem::zeroed();
            ci.cbSize = size_of::<CURSORINFO>() as u32;
            if GetCursorInfo(&mut ci) != 0 && (ci.flags & CURSOR_SHOWING) != 0 && !ci.hCursor.is_null() {
                let cx = ci.ptScreenPos.x - mon_l;
                let cy = ci.ptScreenPos.y - mon_t;
                if cx >= -32 && cy >= -32 && cx <= mon_w + 32 && cy <= mon_h + 32 {
                    let mut ii: ICONINFO = core::mem::zeroed();
                    let (hx, hy) = if GetIconInfo(ci.hCursor, &mut ii) != 0 {
                        if !ii.hbmMask.is_null() {
                            DeleteObject(ii.hbmMask);
                        }
                        if !ii.hbmColor.is_null() {
                            DeleteObject(ii.hbmColor);
                        }
                        (ii.xHotspot as i32, ii.yHotspot as i32)
                    } else {
                        (0, 0)
                    };
                    let dx = (((cx - hx) as i64 * cap_w as i64) / mon_w as i64) as i32;
                    let dy = (((cy - hy) as i64 * cap_h as i64) / mon_h as i64) as i32;
                    let _ = DrawIconEx(mem_dc, dx, dy, ci.hCursor, 0, 0, 0, ptr::null_mut(), DI_NORMAL);
                }
            }

            let mut bmi: BITMAPINFO = core::mem::zeroed();
            bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = cap_w as i32;
            bmi.bmiHeader.biHeight = -(cap_h as i32); // top-down
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 24;
            bmi.bmiHeader.biCompression = BI_RGB;
            GetDIBits(
                mem_dc,
                bmp,
                0,
                cap_h,
                pixels.as_mut_ptr() as *mut c_void,
                &mut bmi,
                DIB_RGB_COLORS,
            );
        }

        SelectObject(mem_dc, old);
        DeleteObject(bmp);
        DeleteDC(mem_dc);
        ReleaseDC(ptr::null_mut(), screen_dc);
        ok
    };
    if !captured_ok {
        return None;
    }

    // Fast strided 64-bit FNV-1a diff hash to skip unchanged frames (saves CPU & LAN bandwidth)
    let mut h: u64 = 0xcbf29ce484222325;
    let step = (pixels.len() / 4096).max(16);
    let mut i = 0usize;
    while i + 8 <= pixels.len() {
        let word = u64::from_le_bytes([
            pixels[i],
            pixels[i + 1],
            pixels[i + 2],
            pixels[i + 3],
            pixels[i + 4],
            pixels[i + 5],
            pixels[i + 6],
            pixels[i + 7],
        ]);
        h ^= word;
        h = h.wrapping_mul(0x100000001b3);
        i += step;
    }
    if h == 0 {
        h = 1;
    }

    if last_hash != 0 && h == last_hash {
        let elapsed = win::now_us().saturating_sub(t0) as u32;
        return Some(CapturedScreenFrame {
            width: cap_w as u16,
            height: cap_h as u16,
            monitor_left: mon_l,
            monitor_top: mon_t,
            monitor_w: mon_w,
            monitor_h: mon_h,
            frame_hash: h,
            unchanged: true,
            encode_us: elapsed,
            jpeg_data: Vec::new(),
        });
    }

    let jpeg = encode_pixels_to_jpeg(cap_w, cap_h, stride, &pixels, quality)?;
    let elapsed = win::now_us().saturating_sub(t0) as u32;
    perf::record_encode_us(elapsed);
    Some(CapturedScreenFrame {
        width: cap_w as u16,
        height: cap_h as u16,
        monitor_left: mon_l,
        monitor_top: mon_t,
        monitor_w: mon_w,
        monitor_h: mon_h,
        frame_hash: h,
        unchanged: false,
        encode_us: elapsed,
        jpeg_data: jpeg,
    })
}

/// Convert Windows CF_DIB / CF_DIBV5 bytes into lossless PNG bytes (Section 6.1).
/// Handles 24-bit and 32-bit, BI_RGB and BI_BITFIELDS, bottom-up and top-down, and alpha preservation.
pub fn dib_to_png(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < size_of::<BITMAPINFOHEADER>() {
        return None;
    }
    let hdr = unsafe { ptr::read_unaligned(dib.as_ptr() as *const BITMAPINFOHEADER) };
    let hdr_size = hdr.biSize as usize;
    if hdr_size < size_of::<BITMAPINFOHEADER>() || hdr_size > dib.len() {
        return None;
    }
    if hdr.biWidth <= 0 || hdr.biHeight == 0 {
        return None;
    }
    let width = hdr.biWidth as u32;
    let top_down = hdr.biHeight < 0;
    let height = hdr.biHeight.unsigned_abs();
    if width > 16384 || height > 16384 {
        return None;
    }
    let bpp = hdr.biBitCount;
    let comp = hdr.biCompression;

    let mut r_mask: u32 = 0x00FF_0000;
    let mut g_mask: u32 = 0x0000_FF00;
    let mut b_mask: u32 = 0x0000_00FF;
    let mut a_mask: u32 = 0xFF00_0000;

    let mut pixel_off = hdr_size;
    if comp == BI_BITFIELDS {
        if hdr_size >= size_of::<BITMAPV5HEADER>() {
            let v5 = unsafe { ptr::read_unaligned(dib.as_ptr() as *const BITMAPV5HEADER) };
            r_mask = v5.bV5RedMask;
            g_mask = v5.bV5GreenMask;
            b_mask = v5.bV5BlueMask;
            a_mask = v5.bV5AlphaMask;
        } else if hdr_size == size_of::<BITMAPINFOHEADER>() && dib.len() >= hdr_size + 12 {
            r_mask = u32::from_le_bytes(dib[hdr_size..hdr_size + 4].try_into().ok()?);
            g_mask = u32::from_le_bytes(dib[hdr_size + 4..hdr_size + 8].try_into().ok()?);
            b_mask = u32::from_le_bytes(dib[hdr_size + 8..hdr_size + 12].try_into().ok()?);
            a_mask = 0;
            pixel_off += 12;
        }
    } else if comp != BI_RGB {
        return None;
    }

    if hdr.biClrUsed > 0 && bpp <= 8 {
        pixel_off += (hdr.biClrUsed as usize) * 4;
    } else if bpp <= 8 {
        pixel_off += (1usize << bpp) * 4;
    }

    let src_stride = (((width as usize) * (bpp as usize) + 31) / 32) * 4;
    let needed = pixel_off.checked_add(src_stride.checked_mul(height as usize)?)?;
    if dib.len() < needed {
        return None;
    }

    match bpp {
        24 => {
            let dst_stride = (width as usize) * 3;
            let mut out = vec![0u8; dst_stride * (height as usize)];
            for y in 0..height as usize {
                let src_y = if top_down { y } else { (height as usize) - 1 - y };
                let src_row = &dib[pixel_off + src_y * src_stride..pixel_off + src_y * src_stride + dst_stride];
                let dst_row = &mut out[y * dst_stride..(y + 1) * dst_stride];
                dst_row.copy_from_slice(src_row);
            }
            encode_pixels_to_png(width, height, &out, false)
        }
        32 => {
            let dst_stride = (width as usize) * 4;
            let mut out = vec![0u8; dst_stride * (height as usize)];
            let standard_bgra = r_mask == 0x00FF_0000 && g_mask == 0x0000_FF00 && b_mask == 0x0000_00FF;
            let mut any_nonzero_alpha = false;

            let (r_sh, r_max) = mask_shift_max(r_mask);
            let (g_sh, g_max) = mask_shift_max(g_mask);
            let (b_sh, b_max) = mask_shift_max(b_mask);
            let (a_sh, a_max) = mask_shift_max(a_mask);

            for y in 0..height as usize {
                let src_y = if top_down { y } else { (height as usize) - 1 - y };
                let src_row = &dib[pixel_off + src_y * src_stride..pixel_off + src_y * src_stride + dst_stride];
                let dst_row = &mut out[y * dst_stride..(y + 1) * dst_stride];
                if standard_bgra && (a_mask == 0xFF00_0000 || a_mask == 0) {
                    dst_row.copy_from_slice(src_row);
                    if a_mask != 0 {
                        for px in dst_row.chunks_exact(4) {
                            if px[3] != 0 {
                                any_nonzero_alpha = true;
                                break;
                            }
                        }
                    }
                } else {
                    for x in 0..width as usize {
                        let word = u32::from_le_bytes([
                            src_row[x * 4],
                            src_row[x * 4 + 1],
                            src_row[x * 4 + 2],
                            src_row[x * 4 + 3],
                        ]);
                        let r = extract_chan(word, r_mask, r_sh, r_max);
                        let g = extract_chan(word, g_mask, g_sh, g_max);
                        let b = extract_chan(word, b_mask, b_sh, b_max);
                        let a = if a_mask != 0 {
                            let av = extract_chan(word, a_mask, a_sh, a_max);
                            if av != 0 {
                                any_nonzero_alpha = true;
                            }
                            av
                        } else {
                            255
                        };
                        dst_row[x * 4] = b;
                        dst_row[x * 4 + 1] = g;
                        dst_row[x * 4 + 2] = r;
                        dst_row[x * 4 + 3] = a;
                    }
                }
            }
            // Many legacy apps write 32-bit BI_RGB DIB with all-zero alpha channel (opaque BGRX).
            if !any_nonzero_alpha {
                for px in out.chunks_exact_mut(4) {
                    px[3] = 255;
                }
            }
            encode_pixels_to_png(width, height, &out, true)
        }
        _ => None,
    }
}

fn mask_shift_max(mask: u32) -> (u32, u32) {
    if mask == 0 {
        return (0, 1);
    }
    let sh = mask.trailing_zeros();
    let max = (mask >> sh).max(1);
    (sh, max)
}

#[inline]
fn extract_chan(word: u32, mask: u32, shift: u32, max: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let v = (word & mask) >> shift;
    if max == 255 {
        v as u8
    } else {
        ((v * 255 + max / 2) / max).min(255) as u8
    }
}

/// Decode PNG bytes to Windows CF_DIBV5 bytes via WIC (`windowscodecs.dll`) (Section 6.2).
pub fn png_to_dibv5(png: &[u8]) -> Option<Vec<u8>> {
    if png.len() < 8 {
        return None;
    }
    let co_hr = unsafe { CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) };
    let need_uninit = co_hr == 0 || co_hr == 1;

    let res = (|| -> Option<Vec<u8>> {
        let factory = create_wic_factory()?;
        let hglob = unsafe { GlobalAlloc(GMEM_MOVEABLE as GLOBAL_ALLOC_FLAGS, png.len()) };
        if hglob.is_null() {
            return None;
        }
        let p = unsafe { GlobalLock(hglob) as *mut u8 };
        if p.is_null() {
            return None;
        }
        unsafe {
            ptr::copy_nonoverlapping(png.as_ptr(), p, png.len());
            GlobalUnlock(hglob);
        }

        let mut istream_ptr: *mut c_void = ptr::null_mut();
        if unsafe { CreateStreamOnHGlobal(hglob, 1, &mut istream_ptr) } < 0 || istream_ptr.is_null() {
            return None;
        }
        let istream = ComPtr(istream_ptr);

        // IWICImagingFactory[4] = CreateDecoderFromStream
        let mut dec_ptr: *mut c_void = ptr::null_mut();
        let hr: HRESULT = unsafe {
            let vtbl = (*(factory.0 as *const ComObj)).vtbl;
            let create_dec: unsafe extern "system" fn(
                *mut c_void,
                *mut c_void,
                *const GUID,
                u32,
                *mut *mut c_void,
            ) -> HRESULT = core::mem::transmute(*vtbl.add(4));
            create_dec(
                factory.0,
                istream.0,
                ptr::null(),
                WIC_DECODE_METADATA_CACHE_ON_DEMAND,
                &mut dec_ptr,
            )
        };
        if hr < 0 || dec_ptr.is_null() {
            return None;
        }
        let decoder = ComPtr(dec_ptr);

        // IWICBitmapDecoder[13] = GetFrame
        let mut frame_ptr: *mut c_void = ptr::null_mut();
        let hr: HRESULT = unsafe {
            let vtbl = (*(decoder.0 as *const ComObj)).vtbl;
            let get_frame: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
                core::mem::transmute(*vtbl.add(13));
            get_frame(decoder.0, 0, &mut frame_ptr)
        };
        if hr < 0 || frame_ptr.is_null() {
            return None;
        }
        let frame = ComPtr(frame_ptr);

        // IWICImagingFactory[10] = CreateFormatConverter
        let mut conv_ptr: *mut c_void = ptr::null_mut();
        let hr: HRESULT = unsafe {
            let vtbl = (*(factory.0 as *const ComObj)).vtbl;
            let create_conv: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                core::mem::transmute(*vtbl.add(10));
            create_conv(factory.0, &mut conv_ptr)
        };
        if hr < 0 || conv_ptr.is_null() {
            return None;
        }
        let conv = ComPtr(conv_ptr);

        // IWICFormatConverter[8] = Initialize
        let hr: HRESULT = unsafe {
            let vtbl = (*(conv.0 as *const ComObj)).vtbl;
            let init: unsafe extern "system" fn(
                *mut c_void,
                *mut c_void,
                *const GUID,
                u32,
                *mut c_void,
                f64,
                u32,
            ) -> HRESULT = core::mem::transmute(*vtbl.add(8));
            init(
                conv.0,
                frame.0,
                &GUID_WIC_PIXEL_FORMAT_32BPP_BGRA,
                0,
                ptr::null_mut(),
                0.0,
                0,
            )
        };
        if hr < 0 {
            return None;
        }

        // IWICFormatConverter[3] = GetSize
        let mut w: u32 = 0;
        let mut h: u32 = 0;
        let hr: HRESULT = unsafe {
            let vtbl = (*(conv.0 as *const ComObj)).vtbl;
            let get_sz: unsafe extern "system" fn(*mut c_void, *mut u32, *mut u32) -> HRESULT =
                core::mem::transmute(*vtbl.add(3));
            get_sz(conv.0, &mut w, &mut h)
        };
        if hr < 0 || w == 0 || h == 0 || w > 16384 || h > 16384 {
            return None;
        }

        let stride = w.checked_mul(4)?;
        let img_bytes = (stride as usize).checked_mul(h as usize)?;
        let mut top_down = vec![0u8; img_bytes];

        // IWICFormatConverter[7] = CopyPixels
        let hr: HRESULT = unsafe {
            let vtbl = (*(conv.0 as *const ComObj)).vtbl;
            let copy_px: unsafe extern "system" fn(
                *mut c_void,
                *const c_void,
                u32,
                u32,
                *mut u8,
            ) -> HRESULT = core::mem::transmute(*vtbl.add(7));
            copy_px(conv.0, ptr::null(), stride, img_bytes as u32, top_down.as_mut_ptr())
        };
        if hr < 0 {
            return None;
        }

        // Build bottom-up 32bpp BITMAPV5HEADER + pixel data
        let hdr_sz = size_of::<BITMAPV5HEADER>();
        let mut out = vec![0u8; hdr_sz + img_bytes];
        let mut v5: BITMAPV5HEADER = unsafe { core::mem::zeroed() };
        v5.bV5Size = hdr_sz as u32;
        v5.bV5Width = w as i32;
        v5.bV5Height = h as i32; // positive = bottom-up
        v5.bV5Planes = 1;
        v5.bV5BitCount = 32;
        v5.bV5Compression = BI_BITFIELDS;
        v5.bV5SizeImage = img_bytes as u32;
        v5.bV5RedMask = 0x00FF_0000;
        v5.bV5GreenMask = 0x0000_FF00;
        v5.bV5BlueMask = 0x0000_00FF;
        v5.bV5AlphaMask = 0xFF00_0000;
        v5.bV5CSType = LCS_SRGB;
        v5.bV5Intent = LCS_GM_IMAGES;

        unsafe {
            ptr::copy_nonoverlapping(
                &v5 as *const BITMAPV5HEADER as *const u8,
                out.as_mut_ptr(),
                hdr_sz,
            );
        }
        let s = stride as usize;
        for y in 0..h as usize {
            let dst_y = (h as usize) - 1 - y;
            out[hdr_sz + dst_y * s..hdr_sz + (dst_y + 1) * s]
                .copy_from_slice(&top_down[y * s..(y + 1) * s]);
        }
        Some(out)
    })();

    if need_uninit {
        unsafe { CoUninitialize() };
    }
    res
}

/// Capture a screen rectangle via GDI `BitBlt` and encode directly to PNG (Section 6.3 P2).
pub fn capture_screen_rect_png(left: i32, top: i32, right: i32, bottom: i32) -> Option<Vec<u8>> {
    let w = (right - left).max(0) as u32;
    let h = (bottom - top).max(0) as u32;
    if w == 0 || h == 0 || w > 16384 || h > 16384 {
        return None;
    }
    unsafe {
        let screen_dc = GetDC(ptr::null_mut());
        if screen_dc.is_null() {
            return None;
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        let bmp = CreateCompatibleBitmap(screen_dc, w as i32, h as i32);
        let old = SelectObject(mem_dc, bmp);
        let ok = BitBlt(mem_dc, 0, 0, w as i32, h as i32, screen_dc, left, top, SRCCOPY) != 0;
        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
        if ok {
            let mut bmi: BITMAPINFO = core::mem::zeroed();
            bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w as i32;
            bmi.bmiHeader.biHeight = -(h as i32); // top-down
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB;
            GetDIBits(
                mem_dc,
                bmp,
                0,
                h,
                pixels.as_mut_ptr() as *mut c_void,
                &mut bmi,
                DIB_RGB_COLORS,
            );
            for px in pixels.chunks_exact_mut(4) {
                px[3] = 255;
            }
        }
        SelectObject(mem_dc, old);
        DeleteObject(bmp);
        DeleteDC(mem_dc);
        ReleaseDC(ptr::null_mut(), screen_dc);
        if ok {
            encode_pixels_to_png(w, h, &pixels, true)
        } else {
            None
        }
    }
}

/// Interactive translucent region selector overlay (F8 / Ctrl+Alt+S, Section 6.3).
pub fn capture_interactive_region_png() -> Option<Vec<u8>> {
    struct SelState {
        vx: i32,
        vy: i32,
        dragging: bool,
        start: POINT,
        cur: POINT,
        result: Option<(i32, i32, i32, i32)>,
    }

    unsafe extern "system" fn sel_wndproc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        let ptr_val = unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
                hwnd,
                windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            )
        };
        let st = if ptr_val != 0 {
            Some(unsafe { &mut *(ptr_val as *mut SelState) })
        } else {
            None
        };
        match msg {
            WM_LBUTTONDOWN => {
                if let Some(s) = st {
                    s.dragging = true;
                    s.start = POINT {
                        x: (lp & 0xFFFF) as i16 as i32,
                        y: ((lp >> 16) & 0xFFFF) as i16 as i32,
                    };
                    s.cur = s.start;
                    unsafe { SetCapture(hwnd) };
                }
                return 0;
            }
            WM_MOUSEMOVE => {
                if let Some(s) = st {
                    if s.dragging {
                        s.cur = POINT {
                            x: (lp & 0xFFFF) as i16 as i32,
                            y: ((lp >> 16) & 0xFFFF) as i16 as i32,
                        };
                        unsafe { InvalidateRect(hwnd, ptr::null(), 1) };
                    }
                }
                return 0;
            }
            WM_LBUTTONUP => {
                if let Some(s) = st {
                    if s.dragging {
                        s.dragging = false;
                        unsafe { ReleaseCapture() };
                        let l = s.start.x.min(s.cur.x) + s.vx;
                        let t = s.start.y.min(s.cur.y) + s.vy;
                        let r = s.start.x.max(s.cur.x) + s.vx;
                        let b = s.start.y.max(s.cur.y) + s.vy;
                        if r - l >= 4 && b - t >= 4 {
                            s.result = Some((l, t, r, b));
                        }
                        unsafe { PostQuitMessage(0) };
                    }
                }
                return 0;
            }
            WM_RBUTTONDOWN => {
                unsafe { PostQuitMessage(0) };
                return 0;
            }
            WM_KEYDOWN if wp == 0x1B => {
                // VK_ESCAPE cancels
                unsafe { PostQuitMessage(0) };
                return 0;
            }
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = unsafe { core::mem::zeroed() };
                let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
                let bg = unsafe { CreateSolidBrush(0x00181818) };
                unsafe { FillRect(hdc, &ps.rcPaint, bg) };
                unsafe { DeleteObject(bg) };
                if let Some(s) = st {
                    if s.dragging {
                        let pen = unsafe { CreatePen(PS_SOLID, 2, 0x00FFAA22) };
                        let brush = unsafe { CreateSolidBrush(0x00404040) };
                        let op = unsafe { SelectObject(hdc, pen) };
                        let ob = unsafe { SelectObject(hdc, brush) };
                        unsafe {
                            Rectangle(
                                hdc,
                                s.start.x.min(s.cur.x),
                                s.start.y.min(s.cur.y),
                                s.start.x.max(s.cur.x),
                                s.start.y.max(s.cur.y),
                            );
                            SelectObject(hdc, op);
                            SelectObject(hdc, ob);
                            DeleteObject(pen);
                            DeleteObject(brush);
                        }
                    }
                }
                unsafe { EndPaint(hwnd, &ps) };
                return 0;
            }
            _ => {}
        }
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
    let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };

    let mut state = SelState {
        vx,
        vy,
        dragging: false,
        start: POINT { x: 0, y: 0 },
        cur: POINT { x: 0, y: 0 },
        result: None,
    };

    let hinst = unsafe { GetModuleHandleW(ptr::null()) };
    let cls = wstr::to_wide("SlimKVMShotOverlay");
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(sel_wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: ptr::null_mut(),
        hCursor: unsafe { LoadCursorW(ptr::null_mut(), IDC_CROSS) },
        hbrBackground: ptr::null_mut(),
        lpszMenuName: ptr::null(),
        lpszClassName: cls.as_ptr(),
        hIconSm: ptr::null_mut(),
    };
    unsafe { RegisterClassExW(&wc) };

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            cls.as_ptr(),
            ptr::null(),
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
        return None;
    }
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            &mut state as *mut SelState as isize,
        );
        SetLayeredWindowAttributes(hwnd, 0, 72, LWA_ALPHA);
        ShowWindow(hwnd, SW_SHOW);
    }

    let mut msg: MSG = unsafe { core::mem::zeroed() };
    while unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    unsafe { DestroyWindow(hwnd) };
    // Let desktop repaint without overlay before BitBlt
    crate::sys::thread::sleep_ms(30);

    let (l, t, r, b) = state.result?;
    capture_screen_rect_png(l, t, r, b)
}

#[allow(dead_code)]
fn _unused_bool(_: BOOL) {}
