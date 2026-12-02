use alloc::vec;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::mem::size_of;
use core::ptr;
use windows_sys::Win32::Foundation::{POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC,
    DeleteObject, DIB_RGB_COLORS, GetDC, HALFTONE, HBITMAP, HDC, HGDIOBJ, ReleaseDC, SRCCOPY,
    SelectObject, SetStretchBltMode, StretchBlt,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, DI_NORMAL, DrawIconEx, GetCursorInfo, GetIconInfo, HCURSOR,
    ICONINFO,
};
use windows_sys::core::{GUID, HRESULT};

use crate::layout::{enum_local_monitors, virtual_desktop_rect};
use crate::remote::{ComObj, ComPtr, com_qi, get_proc, load_dll};

// SDK-verified DXGI / D3D11 IIDs (Windows SDK 10.0.26100.0)
const IID_IDXGIFACTORY1: GUID = GUID::from_u128(0x770aae78_f26f_4dba_a829_253c83d1b387);
const IID_IDXGIOUTPUT1: GUID = GUID::from_u128(0x00cddea8_939b_4b83_a340_a685226666cc);
const IID_ID3D11TEXTURE2D: GUID = GUID::from_u128(0x6f15aaf2_d208_4e89_9ab4_489535d34f9c);

const DXGI_ERROR_ACCESS_LOST: HRESULT = 0x887A0026u32 as i32;
const DXGI_ERROR_WAIT_TIMEOUT: HRESULT = 0x887A0027u32 as i32;

const D3D_DRIVER_TYPE_UNKNOWN: u32 = 0;
const D3D11_SDK_VERSION: u32 = 7;
const D3D11_USAGE_STAGING: u32 = 3;
const D3D11_CPU_ACCESS_READ: u32 = 0x20000;
const D3D11_MAP_READ: u32 = 1;

#[repr(C)]
#[derive(Copy, Clone)]
struct DxgiSampleDesc {
    count: u32,
    quality: u32,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct D3d11Texture2dDesc {
    width: u32,
    height: u32,
    mip_levels: u32,
    array_size: u32,
    format: u32,
    sample_desc: DxgiSampleDesc,
    usage: u32,
    bind_flags: u32,
    cpu_access_flags: u32,
    misc_flags: u32,
}

#[repr(C)]
struct D3d11MappedSubresource {
    data: *mut u8,
    row_pitch: u32,
    depth_pitch: u32,
}

#[repr(C)]
struct DxgiOutputDesc {
    device_name: [u16; 32],
    desktop_coords: RECT,
    attached_to_desktop: i32,
    rotation: u32,
    monitor: isize,
}

#[repr(C)]
struct DxgiOutduplPointerPosition {
    position: POINT,
    visible: i32,
}

#[repr(C)]
struct DxgiOutduplFrameInfo {
    last_present_time: i64,
    last_mouse_update_time: i64,
    accumulated_frames: u32,
    rects_coalesced: i32,
    protected_content_masked_out: i32,
    pointer_position: DxgiOutduplPointerPosition,
    total_metadata_buffer_size: u32,
    pointer_shape_buffer_size: u32,
}

type FnCreateDxgiFactory1 = unsafe extern "system" fn(*const GUID, *mut *mut c_void) -> HRESULT;
type FnD3d11CreateDevice = unsafe extern "system" fn(
    *mut c_void, // pAdapter
    u32,         // DriverType
    *mut c_void, // Software
    u32,         // Flags
    *const u32,  // pFeatureLevels
    u32,         // FeatureLevels
    u32,         // SDKVersion
    *mut *mut c_void,
    *mut u32,
    *mut *mut c_void,
) -> HRESULT;

pub enum CaptureStatus {
    NewFrame,
    Unchanged,
    NeedReset,
}

/// Cached 32x32..64x64 hardware cursor BGRA sprite (re-rendered only when HCURSOR handle changes).
struct CursorSpriteCache {
    last_handle: usize,
    w: i32,
    h: i32,
    hx: i32,
    hy: i32,
    /// Premultiplied/alpha BGRA pixels (`w * h * 4`)
    rgba: Vec<u8>,
    last_cx: i32,
    last_cy: i32,
    last_visible: bool,
}

impl CursorSpriteCache {
    fn new() -> Self {
        Self {
            last_handle: 0,
            w: 0,
            h: 0,
            hx: 0,
            hy: 0,
            rgba: Vec::new(),
            last_cx: i32::MIN,
            last_cy: i32::MIN,
            last_visible: false,
        }
    }

    /// Sample live Win32 cursor state relative to monitor `(mon_l, mon_t, mon_w, mon_h)` and
    /// return `(moved_or_changed, visible, scaled_x, scaled_y)`.
    fn poll_cursor(
        &mut self,
        mon_l: i32,
        mon_t: i32,
        mon_w: i32,
        mon_h: i32,
        dst_w: u32,
        dst_h: u32,
    ) -> (bool, bool, i32, i32) {
        let mut ci: CURSORINFO = unsafe { core::mem::zeroed() };
        ci.cbSize = size_of::<CURSORINFO>() as u32;
        let ok = unsafe { GetCursorInfo(&mut ci) != 0 };
        if !ok || (ci.flags & CURSOR_SHOWING) == 0 || ci.hCursor.is_null() {
            let changed = self.last_visible;
            self.last_visible = false;
            return (changed, false, 0, 0);
        }
        let cx = ci.ptScreenPos.x - mon_l;
        let cy = ci.ptScreenPos.y - mon_t;
        let visible = cx >= -32 && cy >= -32 && cx <= mon_w + 32 && cy <= mon_h + 32;
        let h_id = ci.hCursor as usize;
        if visible && h_id != self.last_handle {
            self.rasterize_cursor(ci.hCursor);
            self.last_handle = h_id;
        }
        let changed =
            visible != self.last_visible || (visible && (cx != self.last_cx || cy != self.last_cy));
        self.last_visible = visible;
        self.last_cx = cx;
        self.last_cy = cy;
        if !visible || self.w == 0 {
            return (changed, false, 0, 0);
        }
        let sx = (((cx - self.hx) as i64 * dst_w as i64) / mon_w.max(1) as i64) as i32;
        let sy = (((cy - self.hy) as i64 * dst_h as i64) / mon_h.max(1) as i64) as i32;
        (changed, true, sx, sy)
    }

    #[inline(never)]
    fn rasterize_cursor(&mut self, hcur: HCURSOR) {
        let mut ii: ICONINFO = unsafe { core::mem::zeroed() };
        let (hx, hy) = if unsafe { GetIconInfo(hcur, &mut ii) != 0 } {
            unsafe {
                if !ii.hbmMask.is_null() {
                    DeleteObject(ii.hbmMask);
                }
                if !ii.hbmColor.is_null() {
                    DeleteObject(ii.hbmColor);
                }
            }
            (ii.xHotspot as i32, ii.yHotspot as i32)
        } else {
            (0, 0)
        };
        self.hx = hx;
        self.hy = hy;
        let sz = 32i32;
        self.w = sz;
        self.h = sz;
        self.rgba.resize((sz * sz * 4) as usize, 0);

        // Render icon twice (on black & white backgrounds) to recover true per-pixel alpha even for XOR/monochrome cursors!
        unsafe {
            let sdc = GetDC(ptr::null_mut());
            if sdc.is_null() {
                return;
            }
            let mdc = CreateCompatibleDC(sdc);
            let mut bmi: BITMAPINFO = core::mem::zeroed();
            bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = sz;
            bmi.bmiHeader.biHeight = -sz;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB;

            let mut bits_b: *mut c_void = ptr::null_mut();
            let bmp_b = CreateDIBSection(mdc, &bmi, DIB_RGB_COLORS, &mut bits_b, ptr::null_mut(), 0);
            let mut bits_w: *mut c_void = ptr::null_mut();
            let bmp_w = CreateDIBSection(mdc, &bmi, DIB_RGB_COLORS, &mut bits_w, ptr::null_mut(), 0);

            if !bmp_b.is_null() && !bits_b.is_null() && !bmp_w.is_null() && !bits_w.is_null() {
                let nbytes = (sz * sz * 4) as usize;
                ptr::write_bytes(bits_b as *mut u8, 0x00, nbytes);
                let old = SelectObject(mdc, bmp_b as HGDIOBJ);
                let _ = DrawIconEx(mdc, 0, 0, hcur, sz, sz, 0, ptr::null_mut(), DI_NORMAL);

                ptr::write_bytes(bits_w as *mut u8, 0xFF, nbytes);
                SelectObject(mdc, bmp_w as HGDIOBJ);
                let _ = DrawIconEx(mdc, 0, 0, hcur, sz, sz, 0, ptr::null_mut(), DI_NORMAL);
                SelectObject(mdc, old);

                let sb = core::slice::from_raw_parts(bits_b as *const u8, nbytes);
                let sw = core::slice::from_raw_parts(bits_w as *const u8, nbytes);
                for i in (0..nbytes).step_by(4) {
                    // Difference between white-bg and black-bg gives exact transparency: (1 - alpha) * 255
                    let db = sw[i].saturating_sub(sb[i]);
                    let dg = sw[i + 1].saturating_sub(sb[i + 1]);
                    let dr = sw[i + 2].saturating_sub(sb[i + 2]);
                    let inv_a = db.max(dg).max(dr);
                    let alpha = 255u8.saturating_sub(inv_a);
                    self.rgba[i] = sb[i];
                    self.rgba[i + 1] = sb[i + 1];
                    self.rgba[i + 2] = sb[i + 2];
                    self.rgba[i + 3] = alpha;
                }
            }
            if !bmp_b.is_null() {
                DeleteObject(bmp_b as HGDIOBJ);
            }
            if !bmp_w.is_null() {
                DeleteObject(bmp_w as HGDIOBJ);
            }
            DeleteDC(mdc);
            ReleaseDC(ptr::null_mut(), sdc);
        }
    }

    /// Overlay cached 32x32 BGRA cursor sprite directly onto an NV12 frame in ~10 microseconds.
    #[inline(never)]
    fn stamp_onto_nv12(&self, nv12: &mut [u8], w: u32, h: u32, ox: i32, oy: i32) {
        if self.w <= 0 || self.h <= 0 {
            return;
        }
        let wi = w as i32;
        let hi = h as i32;
        let y_plane_len = (w * h) as usize;
        for py in 0..self.h {
            let dy = oy + py;
            if dy < 0 || dy >= hi {
                continue;
            }
            for px in 0..self.w {
                let dx = ox + px;
                if dx < 0 || dx >= wi {
                    continue;
                }
                let si = ((py * self.w + px) * 4) as usize;
                let a = self.rgba[si + 3] as i32;
                if a < 16 {
                    continue;
                }
                let b = self.rgba[si] as i32;
                let g = self.rgba[si + 1] as i32;
                let r = self.rgba[si + 2] as i32;
                let cy = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
                let y_idx = (dy as usize) * (w as usize) + (dx as usize);
                if a >= 240 {
                    nv12[y_idx] = cy.clamp(16, 235) as u8;
                } else {
                    let old_y = nv12[y_idx] as i32;
                    let blended = (cy * a + old_y * (255 - a)) >> 8;
                    nv12[y_idx] = blended.clamp(16, 235) as u8;
                }
                if (dx & 1) == 0 && (dy & 1) == 0 {
                    let cu = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
                    let cv = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
                    let uv_idx = y_plane_len + ((dy as usize >> 1) * (w as usize)) + (dx as usize);
                    if uv_idx + 1 < nv12.len() {
                        if a >= 240 {
                            nv12[uv_idx] = cu.clamp(16, 240) as u8;
                            nv12[uv_idx + 1] = cv.clamp(16, 240) as u8;
                        } else {
                            let ou = nv12[uv_idx] as i32;
                            let ov = nv12[uv_idx + 1] as i32;
                            nv12[uv_idx] = ((cu * a + ou * (255 - a)) >> 8).clamp(16, 240) as u8;
                            nv12[uv_idx + 1] = ((cv * a + ov * (255 - a)) >> 8).clamp(16, 240) as u8;
                        }
                    }
                }
            }
        }
    }
}

/// Fast integer BT.601 2x2-block BGRA -> NV12 converter with optional precomputed scaling LUT.
#[inline(never)]
pub fn bgra_to_nv12(
    src: &[u8],
    src_pitch: usize,
    src_w: u32,
    src_h: u32,
    dst_nv12: &mut [u8],
    dst_w: u32,
    dst_h: u32,
) {
    let dw = (dst_w & !1) as usize;
    let dh = (dst_h & !1) as usize;
    let y_len = dw * dh;
    if dst_nv12.len() < y_len + (y_len >> 1) || src_w < 2 || src_h < 2 {
        return;
    }
    let (y_plane, uv_plane) = dst_nv12.split_at_mut(y_len);

    if src_w as usize == dw && src_h as usize == dh {
        // Fast 1:1 path (no scaling lookup overhead)
        let mut y = 0usize;
        while y < dh {
            let row0 = &src[y * src_pitch..y * src_pitch + dw * 4];
            let row1 = &src[(y + 1) * src_pitch..(y + 1) * src_pitch + dw * 4];
            let (yrow0, yrow1) = y_plane[y * dw..(y + 2) * dw].split_at_mut(dw);
            let uvrow = &mut uv_plane[(y >> 1) * dw..(y >> 1) * dw + dw];

            let mut x = 0usize;
            while x < dw {
                let p0 = x * 4;
                let p1 = p0 + 4;

                let b00 = row0[p0] as i32;
                let g00 = row0[p0 + 1] as i32;
                let r00 = row0[p0 + 2] as i32;
                let b01 = row0[p1] as i32;
                let g01 = row0[p1 + 1] as i32;
                let r01 = row0[p1 + 2] as i32;

                let b10 = row1[p0] as i32;
                let g10 = row1[p0 + 1] as i32;
                let r10 = row1[p0 + 2] as i32;
                let b11 = row1[p1] as i32;
                let g11 = row1[p1 + 1] as i32;
                let r11 = row1[p1 + 2] as i32;

                yrow0[x] = (((66 * r00 + 129 * g00 + 25 * b00 + 128) >> 8) + 16) as u8;
                yrow0[x + 1] = (((66 * r01 + 129 * g01 + 25 * b01 + 128) >> 8) + 16) as u8;
                yrow1[x] = (((66 * r10 + 129 * g10 + 25 * b10 + 128) >> 8) + 16) as u8;
                yrow1[x + 1] = (((66 * r11 + 129 * g11 + 25 * b11 + 128) >> 8) + 16) as u8;

                let ar = (r00 + r01 + r10 + r11 + 2) >> 2;
                let ag = (g00 + g01 + g10 + g11 + 2) >> 2;
                let ab = (b00 + b01 + b10 + b11 + 2) >> 2;
                uvrow[x] = (((-38 * ar - 74 * ag + 112 * ab + 128) >> 8) + 128) as u8;
                uvrow[x + 1] = (((112 * ar - 94 * ag - 18 * ab + 128) >> 8) + 128) as u8;
                x += 2;
            }
            y += 2;
        }
    } else {
        // Scaled path with precomputed column byte offsets (zero inner-loop division)
        let mut x_off = Vec::with_capacity(dw);
        for x in 0..dw {
            let sx = ((x as u64 * src_w as u64) / dw as u64).min((src_w - 1) as u64) as usize;
            x_off.push(sx * 4);
        }
        let mut y = 0usize;
        while y < dh {
            let sy0 = ((y as u64 * src_h as u64) / dh as u64).min((src_h - 1) as u64) as usize;
            let sy1 = (((y + 1) as u64 * src_h as u64) / dh as u64).min((src_h - 1) as u64) as usize;
            let row0 = &src[sy0 * src_pitch..sy0 * src_pitch + (src_w as usize) * 4];
            let row1 = &src[sy1 * src_pitch..sy1 * src_pitch + (src_w as usize) * 4];
            let (yrow0, yrow1) = y_plane[y * dw..(y + 2) * dw].split_at_mut(dw);
            let uvrow = &mut uv_plane[(y >> 1) * dw..(y >> 1) * dw + dw];

            let mut x = 0usize;
            while x < dw {
                let p0 = x_off[x];
                let p1 = x_off[x + 1];

                let b00 = row0[p0] as i32;
                let g00 = row0[p0 + 1] as i32;
                let r00 = row0[p0 + 2] as i32;
                let b01 = row0[p1] as i32;
                let g01 = row0[p1 + 1] as i32;
                let r01 = row0[p1 + 2] as i32;

                let b10 = row1[p0] as i32;
                let g10 = row1[p0 + 1] as i32;
                let r10 = row1[p0 + 2] as i32;
                let b11 = row1[p1] as i32;
                let g11 = row1[p1 + 1] as i32;
                let r11 = row1[p1 + 2] as i32;

                yrow0[x] = (((66 * r00 + 129 * g00 + 25 * b00 + 128) >> 8) + 16) as u8;
                yrow0[x + 1] = (((66 * r01 + 129 * g01 + 25 * b01 + 128) >> 8) + 16) as u8;
                yrow1[x] = (((66 * r10 + 129 * g10 + 25 * b10 + 128) >> 8) + 16) as u8;
                yrow1[x + 1] = (((66 * r11 + 129 * g11 + 25 * b11 + 128) >> 8) + 16) as u8;

                let ar = (r00 + r01 + r10 + r11 + 2) >> 2;
                let ag = (g00 + g01 + g10 + g11 + 2) >> 2;
                let ab = (b00 + b01 + b10 + b11 + 2) >> 2;
                uvrow[x] = (((-38 * ar - 74 * ag + 112 * ab + 128) >> 8) + 128) as u8;
                uvrow[x + 1] = (((112 * ar - 94 * ag - 18 * ab + 128) >> 8) + 128) as u8;
                x += 2;
            }
            y += 2;
        }
    }
}

/// GPU-native DXGI Desktop Duplication capturer.
struct DxgiBackend {
    device: ComPtr,
    context: ComPtr,
    dupl: ComPtr,
    staging: Option<ComPtr>,
    staging_w: u32,
    staging_h: u32,
    mon_l: i32,
    mon_t: i32,
    mon_w: i32,
    mon_h: i32,
}

impl DxgiBackend {
    #[inline(never)]
    fn create(monitor_idx: u8) -> Option<Self> {
        let dxgi_dll = load_dll("dxgi.dll");
        let d3d11_dll = load_dll("d3d11.dll");
        let create_factory: FnCreateDxgiFactory1 = unsafe {
            core::mem::transmute(get_proc(dxgi_dll, b"CreateDXGIFactory1\0")?)
        };
        let create_device: FnD3d11CreateDevice = unsafe {
            core::mem::transmute(get_proc(d3d11_dll, b"D3D11CreateDevice\0")?)
        };

        let mut fac_ptr: *mut c_void = ptr::null_mut();
        if unsafe { create_factory(&IID_IDXGIFACTORY1, &mut fac_ptr) } < 0 || fac_ptr.is_null() {
            return None;
        }
        let factory = ComPtr(fac_ptr);

        // Determine desired target monitor rect from EnumDisplayMonitors so index matches UI
        let mons = enum_local_monitors();
        let wanted = mons.get(monitor_idx as usize).or_else(|| mons.first()).cloned();

        // Walk adapters & outputs to find matching monitor (supports hybrid iGPU + dGPU laptops)
        let mut chosen_adapter: Option<ComPtr> = None;
        let mut chosen_output: Option<ComPtr> = None;
        let mut chosen_rect = (0i32, 0i32, 1920i32, 1080i32);
        let mut fallback_pair: Option<(ComPtr, ComPtr, (i32, i32, i32, i32))> = None;

        for a_idx in 0u32..8 {
            // IDXGIFactory1[7] = EnumAdapters
            let mut adp_ptr: *mut c_void = ptr::null_mut();
            let hr = unsafe {
                let vtbl = (*(factory.0 as *const ComObj)).vtbl;
                let enum_adp: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
                    core::mem::transmute(*vtbl.add(7));
                enum_adp(factory.0, a_idx, &mut adp_ptr)
            };
            if hr < 0 || adp_ptr.is_null() {
                break;
            }
            let adapter = ComPtr(adp_ptr);

            for o_idx in 0u32..8 {
                // IDXGIAdapter[7] = EnumOutputs
                let mut out_ptr: *mut c_void = ptr::null_mut();
                let hr = unsafe {
                    let vtbl = (*(adapter.0 as *const ComObj)).vtbl;
                    let enum_out: unsafe extern "system" fn(
                        *mut c_void,
                        u32,
                        *mut *mut c_void,
                    ) -> HRESULT = core::mem::transmute(*vtbl.add(7));
                    enum_out(adapter.0, o_idx, &mut out_ptr)
                };
                if hr < 0 || out_ptr.is_null() {
                    break;
                }
                let output = ComPtr(out_ptr);
                // IDXGIOutput[7] = GetDesc
                let mut desc: DxgiOutputDesc = unsafe { core::mem::zeroed() };
                let hr = unsafe {
                    let vtbl = (*(output.0 as *const ComObj)).vtbl;
                    let get_desc: unsafe extern "system" fn(*mut c_void, *mut DxgiOutputDesc) -> HRESULT =
                        core::mem::transmute(*vtbl.add(7));
                    get_desc(output.0, &mut desc)
                };
                if hr < 0 || desc.attached_to_desktop == 0 {
                    continue;
                }
                let r = (
                    desc.desktop_coords.left,
                    desc.desktop_coords.top,
                    (desc.desktop_coords.right - desc.desktop_coords.left).max(1),
                    (desc.desktop_coords.bottom - desc.desktop_coords.top).max(1),
                );
                let matched = match &wanted {
                    Some(w) => w.left == r.0 && w.top == r.1,
                    None => o_idx == monitor_idx as u32,
                };
                if matched {
                    // AddRef adapter so we can move a handle out cleanly
                    unsafe {
                        let vtbl = (*(adapter.0 as *const ComObj)).vtbl;
                        let add_ref: unsafe extern "system" fn(*mut c_void) -> u32 =
                            core::mem::transmute(*vtbl.add(1));
                        add_ref(adapter.0);
                    }
                    chosen_adapter = Some(ComPtr(adapter.0));
                    chosen_output = Some(output);
                    chosen_rect = r;
                    break;
                }
                if fallback_pair.is_none() {
                    unsafe {
                        let vtbl = (*(adapter.0 as *const ComObj)).vtbl;
                        let add_ref: unsafe extern "system" fn(*mut c_void) -> u32 =
                            core::mem::transmute(*vtbl.add(1));
                        add_ref(adapter.0);
                    }
                    fallback_pair = Some((ComPtr(adapter.0), output, r));
                }
            }
            if chosen_output.is_some() {
                break;
            }
        }

        let (adapter, output, rect) = match (chosen_adapter, chosen_output) {
            (Some(a), Some(o)) => (a, o, chosen_rect),
            _ => fallback_pair?,
        };

        let mut dev_ptr: *mut c_void = ptr::null_mut();
        let mut ctx_ptr: *mut c_void = ptr::null_mut();
        let mut fl: u32 = 0;
        let hr = unsafe {
            create_device(
                adapter.0,
                D3D_DRIVER_TYPE_UNKNOWN,
                ptr::null_mut(),
                0,
                ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev_ptr,
                &mut fl,
                &mut ctx_ptr,
            )
        };
        if hr < 0 || dev_ptr.is_null() || ctx_ptr.is_null() {
            return None;
        }
        let device = ComPtr(dev_ptr);
        let context = ComPtr(ctx_ptr);

        let output1 = unsafe { com_qi(output.0, &IID_IDXGIOUTPUT1)? };

        // IDXGIOutput1[22] = DuplicateOutput
        let mut dupl_ptr: *mut c_void = ptr::null_mut();
        let hr = unsafe {
            let vtbl = (*(output1.0 as *const ComObj)).vtbl;
            let dup: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT =
                core::mem::transmute(*vtbl.add(22));
            dup(output1.0, device.0, &mut dupl_ptr)
        };
        if hr < 0 || dupl_ptr.is_null() {
            return None;
        }

        Some(Self {
            device,
            context,
            dupl: ComPtr(dupl_ptr),
            staging: None,
            staging_w: 0,
            staging_h: 0,
            mon_l: rect.0,
            mon_t: rect.1,
            mon_w: rect.2,
            mon_h: rect.3,
        })
    }

    fn ensure_staging(&mut self, src_desc: &D3d11Texture2dDesc) -> bool {
        if self.staging.is_some()
            && self.staging_w == src_desc.width
            && self.staging_h == src_desc.height
        {
            return true;
        }
        let mut st_desc = *src_desc;
        st_desc.mip_levels = 1;
        st_desc.array_size = 1;
        st_desc.usage = D3D11_USAGE_STAGING;
        st_desc.bind_flags = 0;
        st_desc.cpu_access_flags = D3D11_CPU_ACCESS_READ;
        st_desc.misc_flags = 0;

        // ID3D11Device[5] = CreateTexture2D
        let mut st_ptr: *mut c_void = ptr::null_mut();
        let hr = unsafe {
            let vtbl = (*(self.device.0 as *const ComObj)).vtbl;
            let create_tex: unsafe extern "system" fn(
                *mut c_void,
                *const D3d11Texture2dDesc,
                *const c_void,
                *mut *mut c_void,
            ) -> HRESULT = core::mem::transmute(*vtbl.add(5));
            create_tex(self.device.0, &st_desc, ptr::null(), &mut st_ptr)
        };
        if hr < 0 || st_ptr.is_null() {
            return false;
        }
        self.staging = Some(ComPtr(st_ptr));
        self.staging_w = src_desc.width;
        self.staging_h = src_desc.height;
        true
    }

    /// Acquire GPU frame via DXGI Desktop Duplication and convert straight to NV12 `base_nv12`.
    #[inline(never)]
    fn acquire_into_nv12(
        &mut self,
        timeout_ms: u32,
        base_nv12: &mut [u8],
        dst_w: u32,
        dst_h: u32,
    ) -> CaptureStatus {
        let mut info: DxgiOutduplFrameInfo = unsafe { core::mem::zeroed() };
        let mut res_ptr: *mut c_void = ptr::null_mut();
        // IDXGIOutputDuplication[8] = AcquireNextFrame
        let hr = unsafe {
            let vtbl = (*(self.dupl.0 as *const ComObj)).vtbl;
            let acq: unsafe extern "system" fn(
                *mut c_void,
                u32,
                *mut DxgiOutduplFrameInfo,
                *mut *mut c_void,
            ) -> HRESULT = core::mem::transmute(*vtbl.add(8));
            acq(self.dupl.0, timeout_ms, &mut info, &mut res_ptr)
        };
        if hr == DXGI_ERROR_WAIT_TIMEOUT {
            return CaptureStatus::Unchanged;
        }
        if hr == DXGI_ERROR_ACCESS_LOST || hr < 0 || res_ptr.is_null() {
            return CaptureStatus::NeedReset;
        }
        let desktop_res = ComPtr(res_ptr);

        let tex = unsafe { com_qi(desktop_res.0, &IID_ID3D11TEXTURE2D) };
        let mut ok = false;
        if let Some(tex) = tex {
            let mut desc: D3d11Texture2dDesc = unsafe { core::mem::zeroed() };
            // ID3D11Texture2D[10] = GetDesc
            unsafe {
                let vtbl = (*(tex.0 as *const ComObj)).vtbl;
                let get_desc: unsafe extern "system" fn(*mut c_void, *mut D3d11Texture2dDesc) =
                    core::mem::transmute(*vtbl.add(10));
                get_desc(tex.0, &mut desc);
            }
            if self.ensure_staging(&desc) {
                if let Some(ref st) = self.staging {
                    // ID3D11DeviceContext[47] = CopyResource
                    unsafe {
                        let vtbl = (*(self.context.0 as *const ComObj)).vtbl;
                        let copy_res: unsafe extern "system" fn(
                            *mut c_void,
                            *mut c_void,
                            *mut c_void,
                        ) = core::mem::transmute(*vtbl.add(47));
                        copy_res(self.context.0, st.0, tex.0);
                    }
                    ok = true;
                }
            }
        }
        drop(desktop_res);

        // Release DWM frame immediately BEFORE CPU Map + NV12 conversion so desktop stays 100% smooth!
        unsafe {
            let vtbl = (*(self.dupl.0 as *const ComObj)).vtbl;
            let rel_frm: unsafe extern "system" fn(*mut c_void) -> HRESULT =
                core::mem::transmute(*vtbl.add(14));
            rel_frm(self.dupl.0);
        }

        if !ok {
            return CaptureStatus::NeedReset;
        }
        let Some(ref st) = self.staging else {
            return CaptureStatus::NeedReset;
        };

        // ID3D11DeviceContext[14] = Map
        let mut mapped: D3d11MappedSubresource = unsafe { core::mem::zeroed() };
        let hr = unsafe {
            let vtbl = (*(self.context.0 as *const ComObj)).vtbl;
            let map_fn: unsafe extern "system" fn(
                *mut c_void,
                *mut c_void,
                u32,
                u32,
                u32,
                *mut D3d11MappedSubresource,
            ) -> HRESULT = core::mem::transmute(*vtbl.add(14));
            map_fn(self.context.0, st.0, 0, D3D11_MAP_READ, 0, &mut mapped)
        };
        if hr < 0 || mapped.data.is_null() {
            return CaptureStatus::NeedReset;
        }

        let total_src_bytes = (mapped.row_pitch as usize) * (self.staging_h as usize);
        let src_slice = unsafe { core::slice::from_raw_parts(mapped.data, total_src_bytes) };
        bgra_to_nv12(
            src_slice,
            mapped.row_pitch as usize,
            self.staging_w,
            self.staging_h,
            base_nv12,
            dst_w,
            dst_h,
        );

        // ID3D11DeviceContext[15] = Unmap
        unsafe {
            let vtbl = (*(self.context.0 as *const ComObj)).vtbl;
            let unmap_fn: unsafe extern "system" fn(*mut c_void, *mut c_void, u32) =
                core::mem::transmute(*vtbl.add(15));
            unmap_fn(self.context.0, st.0, 0);
        }

        CaptureStatus::NewFrame
    }
}

/// Persistent CreateDIBSection GDI fallback capturer (zero per-frame allocations!).
struct GdiBackend {
    screen_dc: HDC,
    mem_dc: HDC,
    bmp: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut u8,
    mon_l: i32,
    mon_t: i32,
    mon_w: i32,
    mon_h: i32,
    dst_w: u32,
    dst_h: u32,
    last_hash: u64,
}

unsafe impl Send for GdiBackend {}

impl GdiBackend {
    #[inline(never)]
    fn create(mon_l: i32, mon_t: i32, mon_w: i32, mon_h: i32, dst_w: u32, dst_h: u32) -> Option<Self> {
        unsafe {
            let screen_dc = GetDC(ptr::null_mut());
            if screen_dc.is_null() {
                return None;
            }
            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.is_null() {
                ReleaseDC(ptr::null_mut(), screen_dc);
                return None;
            }
            let mut bmi: BITMAPINFO = core::mem::zeroed();
            bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = dst_w as i32;
            bmi.bmiHeader.biHeight = -(dst_h as i32); // top-down BGRA
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB;

            let mut bits_ptr: *mut c_void = ptr::null_mut();
            let bmp = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, ptr::null_mut(), 0);
            if bmp.is_null() || bits_ptr.is_null() {
                DeleteDC(mem_dc);
                ReleaseDC(ptr::null_mut(), screen_dc);
                return None;
            }
            let old_obj = SelectObject(mem_dc, bmp as HGDIOBJ);
            SetStretchBltMode(mem_dc, HALFTONE as i32);
            Some(Self {
                screen_dc,
                mem_dc,
                bmp,
                old_obj,
                bits: bits_ptr as *mut u8,
                mon_l,
                mon_t,
                mon_w,
                mon_h,
                dst_w,
                dst_h,
                last_hash: 0,
            })
        }
    }

    #[inline(never)]
    fn capture_into_nv12(&mut self, base_nv12: &mut [u8], force: bool) -> CaptureStatus {
        let ok = unsafe {
            if self.dst_w as i32 == self.mon_w && self.dst_h as i32 == self.mon_h {
                BitBlt(
                    self.mem_dc,
                    0,
                    0,
                    self.mon_w,
                    self.mon_h,
                    self.screen_dc,
                    self.mon_l,
                    self.mon_t,
                    SRCCOPY,
                ) != 0
            } else {
                StretchBlt(
                    self.mem_dc,
                    0,
                    0,
                    self.dst_w as i32,
                    self.dst_h as i32,
                    self.screen_dc,
                    self.mon_l,
                    self.mon_t,
                    self.mon_w,
                    self.mon_h,
                    SRCCOPY,
                ) != 0
            }
        };
        if !ok {
            return CaptureStatus::NeedReset;
        }
        let pitch = (self.dst_w as usize) * 4;
        let raw = unsafe { core::slice::from_raw_parts(self.bits, pitch * (self.dst_h as usize)) };

        // Fast strided FNV-1a hash to skip idle GDI frames
        let mut h: u64 = 0xcbf29ce484222325;
        let step = (raw.len() / 2048).max(32);
        let mut i = 0usize;
        while i + 8 <= raw.len() {
            let w = u64::from_le_bytes([
                raw[i],
                raw[i + 1],
                raw[i + 2],
                raw[i + 3],
                raw[i + 4],
                raw[i + 5],
                raw[i + 6],
                raw[i + 7],
            ]);
            h ^= w;
            h = h.wrapping_mul(0x100000001b3);
            i += step;
        }
        if !force && h == self.last_hash {
            return CaptureStatus::Unchanged;
        }
        self.last_hash = h;

        bgra_to_nv12(raw, pitch, self.dst_w, self.dst_h, base_nv12, self.dst_w, self.dst_h);
        CaptureStatus::NewFrame
    }
}

impl Drop for GdiBackend {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem_dc, self.old_obj);
            DeleteObject(self.bmp as HGDIOBJ);
            DeleteDC(self.mem_dc);
            ReleaseDC(ptr::null_mut(), self.screen_dc);
        }
    }
}

enum Backend {
    Dxgi(DxgiBackend),
    Gdi(GdiBackend),
}

/// High-performance screen capturer: DXGI Desktop Duplication primary + persistent GDI DIBSection fallback.
pub struct ScreenCapturer {
    monitor_idx: u8,
    max_width: u16,
    pub enc_w: u32,
    pub enc_h: u32,
    pub is_dxgi: bool,
    mon_l: i32,
    mon_t: i32,
    mon_w: i32,
    mon_h: i32,
    backend: Option<Backend>,
    base_nv12: Vec<u8>,
    has_base: bool,
    cursor: CursorSpriteCache,
}

impl ScreenCapturer {
    #[inline(never)]
    pub fn new(monitor_idx: u8, max_width: u16) -> Option<Self> {
        let (mon_l, mon_t, mon_w, mon_h) = if monitor_idx == 255 {
            let d = virtual_desktop_rect();
            (d.x, d.y, d.w, d.h)
        } else {
            let mons = enum_local_monitors();
            let m = mons.get(monitor_idx as usize).or_else(|| mons.first())?;
            (m.left, m.top, (m.right - m.left).max(2), (m.bottom - m.top).max(2))
        };

        let raw_w = if max_width == 0 || (mon_w as u32) <= (max_width as u32) {
            mon_w as u32
        } else {
            (max_width as u32).max(320)
        };
        let raw_h = (((mon_h as u64) * (raw_w as u64)) / (mon_w as u64)).max(180) as u32;
        // H.264 NV12 requires even dimensions
        let enc_w = (raw_w & !1).max(320);
        let enc_h = (raw_h & !1).max(180);

        let (backend, is_dxgi, ml, mt, mw, mh) = if monitor_idx != 255 {
            if let Some(dx) = DxgiBackend::create(monitor_idx) {
                let r = (dx.mon_l, dx.mon_t, dx.mon_w, dx.mon_h);
                (Backend::Dxgi(dx), true, r.0, r.1, r.2, r.3)
            } else {
                let gdi = GdiBackend::create(mon_l, mon_t, mon_w, mon_h, enc_w, enc_h)?;
                (Backend::Gdi(gdi), false, mon_l, mon_t, mon_w, mon_h)
            }
        } else {
            let gdi = GdiBackend::create(mon_l, mon_t, mon_w, mon_h, enc_w, enc_h)?;
            (Backend::Gdi(gdi), false, mon_l, mon_t, mon_w, mon_h)
        };

        let nv12_len = (enc_w as usize) * (enc_h as usize) * 3 / 2;
        Some(Self {
            monitor_idx,
            max_width,
            enc_w,
            enc_h,
            is_dxgi,
            mon_l: ml,
            mon_t: mt,
            mon_w: mw,
            mon_h: mh,
            backend: Some(backend),
            base_nv12: vec![0u8; nv12_len],
            has_base: false,
            cursor: CursorSpriteCache::new(),
        })
    }

    pub fn nv12_len(&self) -> usize {
        self.base_nv12.len()
    }

    /// Capture into `out_nv12` (with live cursor overlaid). Returns `true` if a frame should be encoded.
    #[inline(never)]
    pub fn capture_nv12(&mut self, timeout_ms: u32, force: bool, out_nv12: &mut Vec<u8>) -> bool {
        if out_nv12.len() != self.base_nv12.len() {
            out_nv12.resize(self.base_nv12.len(), 0);
        }

        let mut need_dxgi_reset = false;
        let mut st = match self.backend.as_mut() {
            Some(Backend::Dxgi(dx)) => {
                let s = dx.acquire_into_nv12(timeout_ms, &mut self.base_nv12, self.enc_w, self.enc_h);
                if matches!(s, CaptureStatus::NeedReset) {
                    need_dxgi_reset = true;
                }
                s
            }
            Some(Backend::Gdi(gdi)) => gdi.capture_into_nv12(&mut self.base_nv12, force || !self.has_base),
            None => CaptureStatus::NeedReset,
        };

        if need_dxgi_reset {
            // Drop old DXGI duplication BEFORE recreating (Windows limits concurrent duplications)
            self.backend = None;
            if let Some(new_dx) = DxgiBackend::create(self.monitor_idx) {
                self.backend = Some(Backend::Dxgi(new_dx));
                self.is_dxgi = true;
                if let Some(Backend::Dxgi(dx2)) = self.backend.as_mut() {
                    st = dx2.acquire_into_nv12(timeout_ms, &mut self.base_nv12, self.enc_w, self.enc_h);
                }
            } else if let Some(gdi) = GdiBackend::create(
                self.mon_l, self.mon_t, self.mon_w, self.mon_h, self.enc_w, self.enc_h,
            ) {
                self.backend = Some(Backend::Gdi(gdi));
                self.is_dxgi = false;
                if let Some(Backend::Gdi(g)) = self.backend.as_mut() {
                    st = g.capture_into_nv12(&mut self.base_nv12, true);
                }
            }
        }

        let frame_updated = matches!(st, CaptureStatus::NewFrame);
        if frame_updated {
            self.has_base = true;
        }
        let (cur_moved, cur_vis, cx, cy) = self.cursor.poll_cursor(
            self.mon_l,
            self.mon_t,
            self.mon_w,
            self.mon_h,
            self.enc_w,
            self.enc_h,
        );

        // If DXGI timed out before first frame arrived, grab one GDI seed frame immediately so viewer isn't blank!
        if !self.has_base {
            if let Some(mut seed) = GdiBackend::create(
                self.mon_l, self.mon_t, self.mon_w, self.mon_h, self.enc_w, self.enc_h,
            ) {
                if matches!(seed.capture_into_nv12(&mut self.base_nv12, true), CaptureStatus::NewFrame) {
                    self.has_base = true;
                }
            }
        }
        if !self.has_base {
            return false;
        }
        if !force && !frame_updated && !cur_moved {
            return false;
        }

        out_nv12.copy_from_slice(&self.base_nv12);
        if cur_vis {
            self.cursor.stamp_onto_nv12(out_nv12, self.enc_w, self.enc_h, cx, cy);
        }
        let _ = self.max_width;
        true
    }
}
