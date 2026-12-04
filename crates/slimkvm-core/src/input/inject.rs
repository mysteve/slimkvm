use core::mem::size_of;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreatePen, CreateSolidBrush, DeleteObject, EndPaint, PAINTSTRUCT, PS_SOLID,
    Polygon, SelectObject,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT, SendInput, VK_CAPITAL,
    VK_NUMLOCK, VK_SCROLL,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, HWND_TOPMOST, LWA_COLORKEY,
    RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOSIZE,
    SetLayeredWindowAttributes, SetWindowPos, ShowWindow, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::input::keymap::{PressedState, SLIMKVM_MAGIC, get_local_lock_keys};
use crate::layout::{DesktopRect, calc_edge_ratio, map_edge_entry, virtual_desktop_rect};
use crate::net::frame::Edge;
use crate::sys::sync::SrwLock;
use crate::sys::{win, wstr};

const XBUTTON1_DATA: u32 = 0x0001;
const XBUTTON2_DATA: u32 = 0x0002;
pub const ENTRY_BOUNCE_GRACE_MS: u64 = 120;
pub const EDGE_HIT_COOLDOWN_MS: u64 = 150;
const INJECT_IDLE_SYNC_MS: u64 = 40;

struct InjectInner {
    cur_x: i32,
    cur_y: i32,
    move_count: u32,
    in_flight_abs: u32,
    last_inject_ms: u64,
    entry_edge: Option<Edge>,
    entry_grace_until_ms: u64,
    edge_hit_cooldown_until_ms: u64,
    relative_mode: bool,
    pressed: PressedState,
    desktop: DesktopRect,
}

pub struct Injector {
    inner: SrwLock<InjectInner>,
    controlled: AtomicBool,
    sw_cursor_enabled: AtomicBool,
    sw_cursor_hwnd: AtomicI32, // stored as isize via SrwLock below for 64-bit safety
    sw_hwnd: SrwLock<usize>,
}

impl Injector {
    pub fn new() -> Self {
        let mut pt = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut pt) };
        Self {
            inner: SrwLock::new(InjectInner {
                cur_x: pt.x,
                cur_y: pt.y,
                move_count: 0,
                in_flight_abs: 0,
                last_inject_ms: 0,
                entry_edge: None,
                entry_grace_until_ms: 0,
                edge_hit_cooldown_until_ms: 0,
                relative_mode: false,
                pressed: PressedState::new(),
                desktop: virtual_desktop_rect(),
            }),
            controlled: AtomicBool::new(false),
            sw_cursor_enabled: AtomicBool::new(false),
            sw_cursor_hwnd: AtomicI32::new(0),
            sw_hwnd: SrwLock::new(0),
        }
    }

    pub fn is_controlled(&self) -> bool {
        self.controlled.load(Ordering::Acquire)
    }

    pub fn set_software_cursor_enabled(&self, enabled: bool) {
        self.sw_cursor_enabled.store(enabled, Ordering::Release);
        if !enabled {
            self.hide_sw_cursor();
        }
    }

    pub fn refresh_desktop(&self) {
        self.inner.lock().desktop = virtual_desktop_rect();
    }

    /// Called from low-level mouse hook when it observes our own `SLIMKVM_MAGIC` absolute move,
    /// syncing `cur_x/cur_y` to OS-clamped coordinates (e.g. L-shaped multi-monitor setups) only
    /// once no newer injected moves are still in flight, preventing stale callbacks from
    /// rubber-banding rapid mouse bursts backward.
    pub fn on_self_injected_pos(&self, x: i32, y: i32) {
        if !self.controlled.load(Ordering::Relaxed) {
            return;
        }
        let now = win::tick_ms();
        let mut inner = self.inner.lock();
        if now.saturating_sub(inner.last_inject_ms) >= INJECT_IDLE_SYNC_MS {
            inner.in_flight_abs = 0;
        } else {
            inner.in_flight_abs = inner.in_flight_abs.saturating_sub(1);
        }
        if inner.in_flight_abs == 0 {
            inner.cur_x = x;
            inner.cur_y = y;
        }
    }

    pub fn inject_enter(
        &self,
        edge: Edge,
        ratio_u16: u16,
        lock_keys: u8,
        relative_mode: bool,
        proportional: bool,
        pixel_offset_y: i32,
    ) {
        let desktop = virtual_desktop_rect();
        let (x, y) = map_edge_entry(edge, ratio_u16, proportional, pixel_offset_y, desktop);
        let now = win::tick_ms();
        {
            let mut inner = self.inner.lock();
            inner.desktop = desktop;
            inner.cur_x = x;
            inner.cur_y = y;
            inner.move_count = 0;
            inner.in_flight_abs = 1;
            inner.last_inject_ms = now;
            inner.entry_edge = Some(edge);
            inner.entry_grace_until_ms = now.saturating_add(ENTRY_BOUNCE_GRACE_MS);
            inner.edge_hit_cooldown_until_ms = 0;
            inner.relative_mode = relative_mode;
        }
        self.controlled.store(true, Ordering::Release);
        win::set_display_required(true);
        send_mouse_abs(x, y, desktop);
        sync_lock_keys(lock_keys);
        self.update_sw_cursor(x, y, true);
    }

    /// Inject mouse movement. Returns `Some((edge, ratio))` if cursor crossed out to a neighbor.
    pub fn inject_move(&self, dx: i32, dy: i32, neighbor_mask: u8) -> Option<(Edge, u16)> {
        let now = win::tick_ms();
        let mut inner = self.inner.lock();
        let d = inner.desktop;

        if inner.relative_mode {
            // Relative injection (Raw Input or Game mode): let target OS apply acceleration.
            let mut pt = POINT { x: 0, y: 0 };
            unsafe { GetCursorPos(&mut pt) };
            let predicted_x = pt.x + dx;
            let predicted_y = pt.y + dy;
            if let Some(hit) = check_target_edge_exit(
                predicted_x,
                predicted_y,
                d,
                neighbor_mask,
                now,
                inner.entry_edge,
                inner.entry_grace_until_ms,
                &mut inner.edge_hit_cooldown_until_ms,
            ) {
                return Some(hit);
            }
            send_mouse_rel(dx, dy);
            unsafe { GetCursorPos(&mut pt) };
            inner.cur_x = pt.x;
            inner.cur_y = pt.y;
            let (cx, cy) = (inner.cur_x, inner.cur_y);
            drop(inner);
            self.update_sw_cursor(cx, cy, true);
            return None;
        }

        // Default absolute injection (avoids double mouse acceleration per Section 4.4).
        // Only resync from GetCursorPos after an idle pause so rapid bursts never read back
        // a lagging cursor coordinate.
        inner.move_count = inner.move_count.wrapping_add(1);
        if inner.move_count % 64 == 0
            && now.saturating_sub(inner.last_inject_ms) >= INJECT_IDLE_SYNC_MS
        {
            let mut pt = POINT { x: 0, y: 0 };
            if unsafe { GetCursorPos(&mut pt) } != 0 {
                inner.cur_x = pt.x;
                inner.cur_y = pt.y;
            }
        }

        let nx = inner.cur_x + dx;
        let ny = inner.cur_y + dy;
        if let Some(hit) = check_target_edge_exit(
            nx,
            ny,
            d,
            neighbor_mask,
            now,
            inner.entry_edge,
            inner.entry_grace_until_ms,
            &mut inner.edge_hit_cooldown_until_ms,
        ) {
            return Some(hit);
        }

        let clamped_x = nx.clamp(d.x, d.right() - 1);
        let clamped_y = ny.clamp(d.y, d.bottom() - 1);
        inner.cur_x = clamped_x;
        inner.cur_y = clamped_y;
        inner.in_flight_abs = inner.in_flight_abs.saturating_add(1);
        inner.last_inject_ms = now;
        drop(inner);

        send_mouse_abs(clamped_x, clamped_y, d);
        self.update_sw_cursor(clamped_x, clamped_y, true);
        None
    }

    pub fn inject_button(&self, button: u8, down: bool) {
        self.inner.lock().pressed.set_button(button, down);
        send_mouse_button(button, down);
    }

    pub fn inject_wheel(&self, horizontal: bool, delta: i16) {
        let mut inp: INPUT = unsafe { core::mem::zeroed() };
        inp.r#type = INPUT_MOUSE;
        inp.Anonymous = INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: delta as i32 as u32,
                dwFlags: if horizontal {
                    MOUSEEVENTF_HWHEEL
                } else {
                    MOUSEEVENTF_WHEEL
                },
                time: 0,
                dwExtraInfo: SLIMKVM_MAGIC,
            },
        };
        unsafe { SendInput(1, &inp, size_of::<INPUT>() as i32) };
    }

    pub fn inject_key(&self, scancode: u16, extended: bool, up: bool) {
        self.inner.lock().pressed.set_key(scancode, extended, !up);
        send_key_scancode(scancode, extended, up);
    }

    /// Inject exact pixel-normalized mouse coordinate onto a specific monitor (for P2P Remote Desktop viewer).
    pub fn inject_abs_on_monitor(&self, norm_x: u16, norm_y: u16, monitor_idx: u8) {
        let desktop = virtual_desktop_rect();
        let (ml, mt, mw, mh) = if monitor_idx == 255 {
            (desktop.x, desktop.y, desktop.w, desktop.h)
        } else {
            let mons = crate::layout::enum_local_monitors();
            if let Some(m) = mons.get(monitor_idx as usize).or_else(|| mons.first()) {
                (m.left, m.top, (m.right - m.left).max(1), (m.bottom - m.top).max(1))
            } else {
                (desktop.x, desktop.y, desktop.w, desktop.h)
            }
        };
        let x = ml + (((norm_x as i64) * ((mw - 1).max(1) as i64) + 32767) / 65535) as i32;
        let y = mt + (((norm_y as i64) * ((mh - 1).max(1) as i64) + 32767) / 65535) as i32;
        {
            let mut inner = self.inner.lock();
            inner.desktop = desktop;
            inner.cur_x = x;
            inner.cur_y = y;
            inner.in_flight_abs = 1;
            inner.last_inject_ms = win::tick_ms();
        }
        self.controlled.store(true, Ordering::Release);
        win::set_display_required(true);
        send_mouse_abs(x, y, desktop);
        self.update_sw_cursor(x, y, true);
    }

    /// Release every currently pressed key & mouse button to guarantee zero stuck keys (Section 4.4).
    pub fn release_all(&self) {
        let (keys, buttons) = {
            let mut inner = self.inner.lock();
            inner.in_flight_abs = 0;
            inner.entry_edge = None;
            inner.entry_grace_until_ms = 0;
            inner.edge_hit_cooldown_until_ms = 0;
            (
                inner.pressed.take_all_pressed_keys(),
                inner.pressed.take_all_pressed_buttons(),
            )
        };
        for b in buttons {
            send_mouse_button(b, false);
        }
        for (scan, ext) in keys {
            send_key_scancode(scan, ext, true);
        }
        self.controlled.store(false, Ordering::Release);
        win::set_display_required(false);
        self.hide_sw_cursor();
    }

    fn update_sw_cursor(&self, x: i32, y: i32, visible: bool) {
        if !self.sw_cursor_enabled.load(Ordering::Relaxed) {
            return;
        }
        let mut h_guard = self.sw_hwnd.lock();
        if *h_guard == 0 && visible {
            if let Some(hwnd) = create_sw_cursor_window() {
                *h_guard = hwnd as usize;
                self.sw_cursor_hwnd.store(1, Ordering::Relaxed);
            }
        }
        let hwnd = *h_guard as HWND;
        if !hwnd.is_null() {
            unsafe {
                SetWindowPos(hwnd, HWND_TOPMOST, x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
                ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
        }
    }

    fn hide_sw_cursor(&self) {
        if self.sw_cursor_hwnd.load(Ordering::Relaxed) == 0 {
            return;
        }
        let hwnd = *self.sw_hwnd.lock() as HWND;
        if !hwnd.is_null() {
            unsafe { ShowWindow(hwnd, SW_HIDE) };
        }
    }

    pub fn destroy_sw_cursor(&self) {
        let mut guard = self.sw_hwnd.lock();
        if *guard != 0 {
            let hwnd = *guard as HWND;
            *guard = 0;
            self.sw_cursor_hwnd.store(0, Ordering::Relaxed);
            unsafe { DestroyWindow(hwnd) };
        }
    }
}

fn detect_outside(x: i32, y: i32, d: DesktopRect, neighbor_mask: u8) -> Option<(Edge, u16)> {
    if x < d.x && (neighbor_mask & (1 << 0)) != 0 {
        Some((Edge::Left, calc_edge_ratio(Edge::Left, x, y, d)))
    } else if x >= d.right() && (neighbor_mask & (1 << 1)) != 0 {
        Some((Edge::Right, calc_edge_ratio(Edge::Right, x, y, d)))
    } else if y < d.y && (neighbor_mask & (1 << 2)) != 0 {
        Some((Edge::Top, calc_edge_ratio(Edge::Top, x, y, d)))
    } else if y >= d.bottom() && (neighbor_mask & (1 << 3)) != 0 {
        Some((Edge::Bottom, calc_edge_ratio(Edge::Bottom, x, y, d)))
    } else {
        None
    }
}

/// Evaluate whether an injected move crossed out of the target desktop into a neighbor,
/// applying a brief grace window on the entry edge (preventing immediate wobble bounce-back)
/// and throttling duplicate `EdgeHit` reports while `Leave` is in flight.
#[allow(clippy::too_many_arguments)]
pub fn check_target_edge_exit(
    x: i32,
    y: i32,
    d: DesktopRect,
    neighbor_mask: u8,
    now_ms: u64,
    entry_edge: Option<Edge>,
    entry_grace_until_ms: u64,
    edge_hit_cooldown_until_ms: &mut u64,
) -> Option<(Edge, u16)> {
    let (hit_edge, ratio) = detect_outside(x, y, d, neighbor_mask)?;
    if now_ms < *edge_hit_cooldown_until_ms {
        return None;
    }
    if entry_edge == Some(hit_edge) && now_ms < entry_grace_until_ms {
        return None;
    }
    *edge_hit_cooldown_until_ms = now_ms.saturating_add(EDGE_HIT_COOLDOWN_MS);
    Some((hit_edge, ratio))
}

/// Exact pixel-centered normalization onto Win32 `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`
/// `[0..=65535]`, guaranteeing exact pixel round-trip across `(nx * w) >> 16` without off-by-one drift.
pub fn abs_mouse_norm(x: i32, y: i32, d: DesktopRect) -> (i32, i32) {
    let w = d.w.max(1) as i64;
    let h = d.h.max(1) as i64;
    let rx = (x - d.x).clamp(0, d.w.max(1) - 1) as i64;
    let ry = (y - d.y).clamp(0, d.h.max(1) - 1) as i64;
    let nx = (((rx * 2 + 1) * 65536) / (w * 2)).clamp(0, 65535) as i32;
    let ny = (((ry * 2 + 1) * 65536) / (h * 2)).clamp(0, 65535) as i32;
    (nx, ny)
}

pub fn send_mouse_abs(x: i32, y: i32, d: DesktopRect) {
    let (nx, ny) = abs_mouse_norm(x, y, d);
    let mut inp: INPUT = unsafe { core::mem::zeroed() };
    inp.r#type = INPUT_MOUSE;
    inp.Anonymous = INPUT_0 {
        mi: MOUSEINPUT {
            dx: nx,
            dy: ny,
            mouseData: 0,
            dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            time: 0,
            dwExtraInfo: SLIMKVM_MAGIC,
        },
    };
    unsafe { SendInput(1, &inp, size_of::<INPUT>() as i32) };
}

fn send_mouse_rel(dx: i32, dy: i32) {
    let mut inp: INPUT = unsafe { core::mem::zeroed() };
    inp.r#type = INPUT_MOUSE;
    inp.Anonymous = INPUT_0 {
        mi: MOUSEINPUT {
            dx,
            dy,
            mouseData: 0,
            dwFlags: MOUSEEVENTF_MOVE,
            time: 0,
            dwExtraInfo: SLIMKVM_MAGIC,
        },
    };
    unsafe { SendInput(1, &inp, size_of::<INPUT>() as i32) };
}

fn send_mouse_button(button: u8, down: bool) {
    let (flags, data) = match (button, down) {
        (0, true) => (MOUSEEVENTF_LEFTDOWN, 0),
        (0, false) => (MOUSEEVENTF_LEFTUP, 0),
        (1, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
        (1, false) => (MOUSEEVENTF_RIGHTUP, 0),
        (2, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
        (2, false) => (MOUSEEVENTF_MIDDLEUP, 0),
        (3, true) => (MOUSEEVENTF_XDOWN, XBUTTON1_DATA),
        (3, false) => (MOUSEEVENTF_XUP, XBUTTON1_DATA),
        (4, true) => (MOUSEEVENTF_XDOWN, XBUTTON2_DATA),
        (4, false) => (MOUSEEVENTF_XUP, XBUTTON2_DATA),
        _ => return,
    };
    let mut inp: INPUT = unsafe { core::mem::zeroed() };
    inp.r#type = INPUT_MOUSE;
    inp.Anonymous = INPUT_0 {
        mi: MOUSEINPUT {
            dx: 0,
            dy: 0,
            mouseData: data,
            dwFlags: flags,
            time: 0,
            dwExtraInfo: SLIMKVM_MAGIC,
        },
    };
    unsafe { SendInput(1, &inp, size_of::<INPUT>() as i32) };
}

fn send_key_scancode(scancode: u16, extended: bool, up: bool) {
    let mut flags = KEYEVENTF_SCANCODE;
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    let mut inp: INPUT = unsafe { core::mem::zeroed() };
    inp.r#type = INPUT_KEYBOARD;
    inp.Anonymous = INPUT_0 {
        ki: KEYBDINPUT {
            wVk: 0,
            wScan: scancode,
            dwFlags: flags,
            time: 0,
            dwExtraInfo: SLIMKVM_MAGIC,
        },
    };
    unsafe { SendInput(1, &inp, size_of::<INPUT>() as i32) };
}

fn sync_lock_keys(desired: u8) {
    let local = get_local_lock_keys();
    let pairs = [
        (0u8, VK_CAPITAL),
        (1u8, VK_NUMLOCK),
        (2u8, VK_SCROLL),
    ];
    for (bit, vk) in pairs {
        if ((local >> bit) & 1) != ((desired >> bit) & 1) {
            let mut down: INPUT = unsafe { core::mem::zeroed() };
            down.r#type = INPUT_KEYBOARD;
            down.Anonymous = INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: 0,
                    time: 0,
                    dwExtraInfo: SLIMKVM_MAGIC,
                },
            };
            let mut up = down;
            up.Anonymous.ki.dwFlags = KEYEVENTF_KEYUP;
            let seq = [down, up];
            unsafe { SendInput(2, seq.as_ptr(), size_of::<INPUT>() as i32) };
        }
    }
}

// ---------- Software Cursor Overlay for Headless Machines (Section 4.4) ----------

const SW_CURSOR_KEY: u32 = 0x00FF00FF; // magenta colorkey

unsafe extern "system" fn sw_cursor_wndproc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    if msg == windows_sys::Win32::UI::WindowsAndMessaging::WM_PAINT {
        let mut ps: PAINTSTRUCT = unsafe { core::mem::zeroed() };
        let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
        let bg = unsafe { CreateSolidBrush(SW_CURSOR_KEY) };
        let rect = windows_sys::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: 24,
            bottom: 24,
        };
        unsafe { windows_sys::Win32::Graphics::Gdi::FillRect(hdc, &rect, bg) };
        unsafe { DeleteObject(bg) };

        // Draw crisp classic white arrow with black border
        let pts = [
            POINT { x: 0, y: 0 },
            POINT { x: 0, y: 18 },
            POINT { x: 4, y: 14 },
            POINT { x: 8, y: 21 },
            POINT { x: 11, y: 20 },
            POINT { x: 7, y: 13 },
            POINT { x: 13, y: 13 },
        ];
        let pen = unsafe { CreatePen(PS_SOLID, 1, 0x00000000) };
        let brush = unsafe { CreateSolidBrush(0x00FFFFFF) };
        let old_p = unsafe { SelectObject(hdc, pen) };
        let old_b = unsafe { SelectObject(hdc, brush) };
        unsafe {
            Polygon(hdc, pts.as_ptr(), pts.len() as i32);
            SelectObject(hdc, old_p);
            SelectObject(hdc, old_b);
            DeleteObject(pen);
            DeleteObject(brush);
            EndPaint(hwnd, &ps);
        }
        return 0;
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn create_sw_cursor_window() -> Option<HWND> {
    let hinst = unsafe { GetModuleHandleW(ptr::null()) };
    let cls = wstr::to_wide("SlimKVMSwCursor");
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(sw_cursor_wndproc),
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
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            cls.as_ptr(),
            ptr::null(),
            WS_POPUP,
            0,
            0,
            24,
            24,
            ptr::null_mut(),
            ptr::null_mut(),
            hinst,
            ptr::null(),
        )
    };
    if hwnd.is_null() {
        return None;
    }
    unsafe { SetLayeredWindowAttributes(hwnd, SW_CURSOR_KEY, 0, LWA_COLORKEY) };
    Some(hwnd)
}
