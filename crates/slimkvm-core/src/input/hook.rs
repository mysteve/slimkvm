use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::size_of;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering};
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    GetCurrentThreadId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput, VK_CONTROL, VK_MENU,
    VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetClassNameW, GetCursorPos, GetForegroundWindow, GetMessageW, GetWindowRect,
    GetWindowThreadProcessId, HHOOK, HTCLIENT, HWND_MESSAGE, HWND_TOPMOST, KBDLLHOOKSTRUCT,
    LLKHF_EXTENDED, LLKHF_INJECTED, LLMHF_INJECTED, LWA_ALPHA, MSG, MSLLHOOKSTRUCT, PostMessageW,
    PostQuitMessage, RegisterClassExW, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SetCursor, SetCursorPos, SetForegroundWindow, SetLayeredWindowAttributes, SetTimer,
    SetWindowPos, SetWindowsHookExW, ShowWindow, TranslateMessage, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP, WM_ERASEBKGND, WM_INPUT, WM_KEYDOWN, WM_KEYUP,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_NCHITTEST, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SYSKEYDOWN,
    WM_SYSKEYUP, WM_TIMER, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::input::edge::EdgeDetector;
use crate::input::keymap::{
    HotkeyAction, SLIMKVM_MAGIC, SLIMKVM_PROBE_MAGIC, is_vk_down, match_hotkey,
};
use crate::input::rawinput::{read_raw_mouse_delta, register_raw_mouse};
use crate::input::ring::{InputEvent, SpscRing};
use crate::layout::{primary_screen_center, virtual_desktop_rect};
use crate::net::frame::Edge;
use crate::sys::sync::{Event, SrwLock};
use crate::sys::{thread, win, wstr};

const MODE_LOCAL: u8 = 0;
const MODE_REMOTE: u8 = 1;

const WM_HOOK_ENTER_REMOTE: u32 = WM_APP + 10;
const WM_HOOK_LEAVE_REMOTE: u32 = WM_APP + 11;
const WM_HOOK_EDGE_HIT: u32 = WM_APP + 12;
const WM_HOOK_HOTKEY: u32 = WM_APP + 13;
const WM_HOOK_LOCAL_YIELD: u32 = WM_APP + 14;
const WM_HOOK_STOP: u32 = WM_APP + 15;
const WM_HOOK_REINSTALL: u32 = WM_APP + 16;

const IDT_HOOK_WATCHDOG: usize = 1;
/// Stop sending synthetic liveness probes after 15s without real physical input so
/// Windows' idle timer, display turn-off, sleep, and hibernation work unimpeded.
pub const WATCHDOG_IDLE_CUTOFF_MS: u64 = 15_000;

/// Minimum accumulated physical mouse movement (Manhattan pixels) on a remotely
/// controlled machine required to trigger Local Priority Yield, filtering out
/// optical-sensor micro-jitter and desk vibrations while keeping intentional grabs instant.
pub const LOCAL_YIELD_MOVE_PX: i32 = 24;
pub const LOCAL_YIELD_WINDOW_MS: u64 = 500;

pub struct LocalYieldTracker {
    last_pos: Option<(i32, i32)>,
    accum_px: i32,
    last_ms: u64,
}

impl LocalYieldTracker {
    pub const fn new() -> Self {
        Self {
            last_pos: None,
            accum_px: 0,
            last_ms: 0,
        }
    }

    pub fn reset(&mut self) {
        self.last_pos = None;
        self.accum_px = 0;
        self.last_ms = 0;
    }

    pub fn record_injected_pos(&mut self, x: i32, y: i32) {
        self.last_pos = Some((x, y));
        self.accum_px = 0;
    }

    pub fn on_physical_move(&mut self, x: i32, y: i32, now_ms: u64) -> bool {
        if self.last_ms != 0 && now_ms.saturating_sub(self.last_ms) > LOCAL_YIELD_WINDOW_MS {
            self.accum_px = 0;
        }
        self.last_ms = now_ms;
        if let Some((px, py)) = self.last_pos {
            let dist = (x - px).abs().saturating_add((y - py).abs());
            self.accum_px = self.accum_px.saturating_add(dist);
        }
        self.last_pos = Some((x, y));
        if self.accum_px >= LOCAL_YIELD_MOVE_PX {
            self.reset();
            true
        } else {
            false
        }
    }
}

pub fn should_send_watchdog_probe(now_ms: u64, last_real_input_ms: u64) -> bool {
    last_real_input_ms != 0 && now_ms.saturating_sub(last_real_input_ms) < WATCHDOG_IDLE_CUTOFF_MS
}

pub trait HookCallback: Send + Sync + 'static {
    fn on_local_edge_hit(&self, edge: Edge, ratio_u16: u16);
    fn on_hotkey(&self, action: HotkeyAction);
    fn on_input_event(&self, ev: InputEvent);
    fn on_local_priority_yield(&self);
    fn on_self_injected_cursor(&self, x: i32, y: i32);
}

// Lock-free globals accessed strictly from the dedicated hook thread / callbacks.
static HOOK_MODE: AtomicU8 = AtomicU8::new(MODE_LOCAL);
static HOOK_PAUSED: AtomicBool = AtomicBool::new(false);
static HOOK_LOCKED_LOCAL: AtomicBool = AtomicBool::new(false);
static HOOK_RAW_MODE: AtomicBool = AtomicBool::new(false);
static HOOK_FORCE_RAW_DELTA: AtomicBool = AtomicBool::new(false);
static HOOK_REMOTE_CONTROLLING_US: AtomicBool = AtomicBool::new(false);
static HOOK_CENTER_X: AtomicI32 = AtomicI32::new(960);
static HOOK_CENTER_Y: AtomicI32 = AtomicI32::new(540);
static HOOK_EDGE_MOD_VK: AtomicU32 = AtomicU32::new(0);
static HOOK_MSG_HWND: AtomicU32 = AtomicU32::new(0); // low32 check; full HWND stored in MSG_HWND_PTR
static HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);
static PROBE_SEEN: AtomicU32 = AtomicU32::new(0);
static LAST_REAL_INPUT_MS: AtomicU64 = AtomicU64::new(0);

static RING: SpscRing = SpscRing::new();
static EDGE_DET: SrwLock<EdgeDetector> = SrwLock::new(EdgeDetector::new());
static YIELD_TRACKER: SrwLock<LocalYieldTracker> = SrwLock::new(LocalYieldTracker::new());
static HOOK_SETTINGS: SrwLock<HookRuntimeConfig> = SrwLock::new(HookRuntimeConfig::const_default());
static CALLBACK_SLOT: SrwLock<Option<Arc<dyn HookCallback>>> = SrwLock::new(None);
static RING_WAKE: SrwLock<Option<Arc<Event>>> = SrwLock::new(None);
static MSG_HWND_PTR: SrwLock<usize> = SrwLock::new(0);

#[derive(Clone)]
pub struct HookRuntimeConfig {
    pub disable_in_fullscreen: bool,
    pub focus_steal_on_leave: bool,
    pub cursor_hide_edge_fallback: bool,
    pub raw_input_mode: bool,
    pub edge_delay_ms: u32,
    pub dead_corner_px: i32,
    pub edge_modifier_vk: u16,
    pub fullscreen_whitelist: Vec<String>,
}

impl HookRuntimeConfig {
    const fn const_default() -> Self {
        Self {
            disable_in_fullscreen: true,
            focus_steal_on_leave: false,
            cursor_hide_edge_fallback: false,
            raw_input_mode: false,
            edge_delay_ms: 0,
            dead_corner_px: 16,
            edge_modifier_vk: 0,
            fullscreen_whitelist: Vec::new(),
        }
    }
}

pub struct HookController {
    stop: Arc<AtomicBool>,
    wake_ev: Arc<Event>,
}

impl HookController {
    pub fn start(cb: Arc<dyn HookCallback>, cfg: HookRuntimeConfig) -> Option<Self> {
        let wake_ev = Arc::new(Event::new(false, false)?);
        *CALLBACK_SLOT.lock() = Some(cb.clone());
        *RING_WAKE.lock() = Some(wake_ev.clone());
        let stop = Arc::new(AtomicBool::new(false));

        let ctrl = Self {
            stop: stop.clone(),
            wake_ev: wake_ev.clone(),
        };
        ctrl.update_config(cfg);
        ctrl.refresh_desktop(0);

        // Consumer thread: drains lock-free SPSC ring with MouseMove coalescing
        let stop_c = stop.clone();
        let wake_c = wake_ev.clone();
        let cb_c = cb.clone();
        let _ = thread::spawn(move || {
            while !stop_c.load(Ordering::Acquire) {
                wake_c.wait(50);
                let mut acc_dx: i32 = 0;
                let mut acc_dy: i32 = 0;
                while let Some(ev) = RING.pop() {
                    match ev {
                        InputEvent::MouseMove { dx, dy } => {
                            acc_dx += dx as i32;
                            acc_dy += dy as i32;
                        }
                        other => {
                            if acc_dx != 0 || acc_dy != 0 {
                                cb_c.on_input_event(InputEvent::MouseMove {
                                    dx: acc_dx.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                                    dy: acc_dy.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                                });
                                acc_dx = 0;
                                acc_dy = 0;
                            }
                            cb_c.on_input_event(other);
                        }
                    }
                }
                if acc_dx != 0 || acc_dy != 0 {
                    cb_c.on_input_event(InputEvent::MouseMove {
                        dx: acc_dx.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                        dy: acc_dy.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                    });
                }
            }
        });

        // Dedicated hook thread (Section 4.3)
        let stop_h = stop.clone();
        let _ = thread::spawn(move || {
            run_hook_thread(stop_h);
        });

        Some(ctrl)
    }

    pub fn update_config(&self, cfg: HookRuntimeConfig) {
        HOOK_RAW_MODE.store(cfg.raw_input_mode, Ordering::Release);
        HOOK_EDGE_MOD_VK.store(cfg.edge_modifier_vk as u32, Ordering::Release);
        {
            let mut det = EDGE_DET.lock();
            det.delay_ms = cfg.edge_delay_ms;
            det.dead_corner_px = cfg.dead_corner_px;
        }
        *HOOK_SETTINGS.lock() = cfg;
    }

    pub fn refresh_desktop(&self, neighbor_mask: u8) {
        let d = virtual_desktop_rect();
        let mut det = EDGE_DET.lock();
        det.desktop = d;
        det.neighbor_mask = neighbor_mask;
    }

    pub fn set_neighbor_mask(&self, neighbor_mask: u8) {
        EDGE_DET.lock().neighbor_mask = neighbor_mask;
    }

    pub fn set_paused(&self, paused: bool) {
        HOOK_PAUSED.store(paused, Ordering::Release);
    }

    pub fn set_locked_local(&self, locked: bool) {
        HOOK_LOCKED_LOCAL.store(locked, Ordering::Release);
    }

    pub fn set_remote_controlling_us(&self, active: bool) {
        YIELD_TRACKER.lock().reset();
        HOOK_REMOTE_CONTROLLING_US.store(active, Ordering::Release);
    }

    pub fn is_remote(&self) -> bool {
        HOOK_MODE.load(Ordering::Acquire) == MODE_REMOTE
    }

    pub fn enter_remote(&self) {
        let cur_tid = unsafe { GetCurrentThreadId() };
        if cur_tid != 0 && cur_tid == HOOK_THREAD_ID.load(Ordering::Acquire) {
            enter_remote_on_hook_thread();
            return;
        }
        let hwnd = *MSG_HWND_PTR.lock() as HWND;
        if !hwnd.is_null() {
            unsafe { PostMessageW(hwnd, WM_HOOK_ENTER_REMOTE, 0, 0) };
        }
    }

    pub fn leave_remote(&self, restore_pos: Option<(i32, i32)>) {
        let cur_tid = unsafe { GetCurrentThreadId() };
        if cur_tid != 0 && cur_tid == HOOK_THREAD_ID.load(Ordering::Acquire) {
            leave_remote_on_hook_thread(restore_pos);
            return;
        }
        let hwnd = *MSG_HWND_PTR.lock() as HWND;
        if !hwnd.is_null() {
            let (wp, lp) = match restore_pos {
                Some((x, y)) => (1usize, (((y as u16) as usize) << 16) | ((x as u16) as usize)),
                None => (0usize, 0usize),
            };
            unsafe { PostMessageW(hwnd, WM_HOOK_LEAVE_REMOTE, wp, lp as isize) };
        } else {
            HOOK_MODE.store(MODE_LOCAL, Ordering::Release);
        }
    }

    pub fn reinstall_hooks(&self) {
        let hwnd = *MSG_HWND_PTR.lock() as HWND;
        if !hwnd.is_null() {
            unsafe { PostMessageW(hwnd, WM_HOOK_REINSTALL, 0, 0) };
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        self.wake_ev.set();
        let hwnd = *MSG_HWND_PTR.lock() as HWND;
        if !hwnd.is_null() {
            unsafe { PostMessageW(hwnd, WM_HOOK_STOP, 0, 0) };
        }
    }
}

// ---------- Hook Thread State & Callbacks ----------

struct HookThreadState {
    mouse_hook: usize,
    kbd_hook: usize,
    hide_hwnd: usize,
    saved_pos: POINT,
    last_probe_count: u32,
    missed_probes: u32,
    probe_pending: bool,
}

static THREAD_STATE: SrwLock<Option<HookThreadState>> = SrwLock::new(None);

fn install_hooks() -> (usize, usize) {
    let hinst = unsafe { GetModuleHandleW(ptr::null()) };
    let mh = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), hinst, 0) };
    let kh = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(kbd_proc), hinst, 0) };
    (mh as usize, kh as usize)
}

fn uninstall_hooks(mh: usize, kh: usize) {
    unsafe {
        if mh != 0 {
            UnhookWindowsHookEx(mh as HHOOK);
        }
        if kh != 0 {
            UnhookWindowsHookEx(kh as HHOOK);
        }
    }
}

fn run_hook_thread(_stop: Arc<AtomicBool>) {
    HOOK_THREAD_ID.store(unsafe { GetCurrentThreadId() }, Ordering::Release);
    let hinst = unsafe { GetModuleHandleW(ptr::null()) };

    // Register cursor-hiding 32x32 layered window class (hCursor = NULL, NO WS_EX_TRANSPARENT!)
    let hide_cls = wstr::to_wide("SlimKVMHideCursor");
    let wc_hide = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(hide_wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: ptr::null_mut(),
        hCursor: ptr::null_mut(),
        hbrBackground: ptr::null_mut(),
        lpszMenuName: ptr::null(),
        lpszClassName: hide_cls.as_ptr(),
        hIconSm: ptr::null_mut(),
    };
    unsafe { RegisterClassExW(&wc_hide) };

    // Register message-only window for hook control, Raw Input, and 2s watchdog
    let msg_cls = wstr::to_wide("SlimKVMHookMsg");
    let wc_msg = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(hook_msg_wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: ptr::null_mut(),
        hCursor: ptr::null_mut(),
        hbrBackground: ptr::null_mut(),
        lpszMenuName: ptr::null(),
        lpszClassName: msg_cls.as_ptr(),
        hIconSm: ptr::null_mut(),
    };
    unsafe { RegisterClassExW(&wc_msg) };

    let msg_hwnd = unsafe {
        CreateWindowExW(
            0,
            msg_cls.as_ptr(),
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
    if msg_hwnd.is_null() {
        crate::log_err!("Failed to create hook message window");
        return;
    }
    *MSG_HWND_PTR.lock() = msg_hwnd as usize;
    HOOK_MSG_HWND.store(1, Ordering::Release);

    let _ = register_raw_mouse(msg_hwnd);
    let (mh, kh) = install_hooks();
    *THREAD_STATE.lock() = Some(HookThreadState {
        mouse_hook: mh,
        kbd_hook: kh,
        hide_hwnd: 0,
        saved_pos: POINT { x: 0, y: 0 },
        last_probe_count: 0,
        missed_probes: 0,
        probe_pending: false,
    });
    unsafe {
        SetTimer(msg_hwnd, IDT_HOOK_WATCHDOG, 2000, None);
    }

    let mut msg: MSG = unsafe { core::mem::zeroed() };
    while unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    if let Some(st) = THREAD_STATE.lock().take() {
        uninstall_hooks(st.mouse_hook, st.kbd_hook);
        if st.hide_hwnd != 0 {
            unsafe { DestroyWindow(st.hide_hwnd as HWND) };
        }
    }
    unsafe {
        DestroyWindow(msg_hwnd);
    }
    *MSG_HWND_PTR.lock() = 0;
    HOOK_MSG_HWND.store(0, Ordering::Release);
    HOOK_THREAD_ID.store(0, Ordering::Release);
}

unsafe extern "system" fn hide_wndproc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    match msg {
        WM_SETCURSOR => {
            unsafe { SetCursor(ptr::null_mut()) };
            return 1;
        }
        WM_NCHITTEST => {
            return HTCLIENT as LRESULT;
        }
        WM_ERASEBKGND => {
            return 1;
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

unsafe extern "system" fn hook_msg_wndproc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    match msg {
        WM_INPUT => {
            if HOOK_MODE.load(Ordering::Relaxed) == MODE_REMOTE
                && (HOOK_RAW_MODE.load(Ordering::Relaxed)
                    || HOOK_FORCE_RAW_DELTA.load(Ordering::Relaxed))
            {
                if let Some((dx, dy)) = read_raw_mouse_delta(lp) {
                    RING.push(InputEvent::MouseMove {
                        dx: dx.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                        dy: dy.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                    });
                    if let Some(ref ev) = *RING_WAKE.lock() {
                        ev.set();
                    }
                }
            }
            return 0;
        }
        WM_HOOK_ENTER_REMOTE => {
            enter_remote_on_hook_thread();
            return 0;
        }
        WM_HOOK_LEAVE_REMOTE => {
            let restore = if wp != 0 {
                let x = (lp as usize & 0xFFFF) as i16 as i32;
                let y = ((lp as usize >> 16) & 0xFFFF) as i16 as i32;
                Some((x, y))
            } else {
                None
            };
            leave_remote_on_hook_thread(restore);
            return 0;
        }
        WM_HOOK_EDGE_HIT => {
            if HOOK_MODE.load(Ordering::Relaxed) == MODE_LOCAL {
                let cfg = HOOK_SETTINGS.lock().clone();
                if cfg.disable_in_fullscreen && is_foreground_fullscreen(&cfg.fullscreen_whitelist) {
                    return 0;
                }
                if let Some(edge) = Edge::from_u8(wp as u8) {
                    let ratio = lp as u16;
                    let cb = CALLBACK_SLOT.lock().clone();
                    if let Some(cb) = cb {
                        cb.on_local_edge_hit(edge, ratio);
                    }
                }
            }
            return 0;
        }
        WM_HOOK_HOTKEY => {
            let action = decode_hotkey_wparam(wp);
            let cb = CALLBACK_SLOT.lock().clone();
            if let (Some(act), Some(cb)) = (action, cb) {
                cb.on_hotkey(act);
            }
            return 0;
        }
        WM_HOOK_LOCAL_YIELD => {
            let cb = CALLBACK_SLOT.lock().clone();
            if let Some(cb) = cb {
                cb.on_local_priority_yield();
            }
            return 0;
        }
        WM_TIMER if wp == IDT_HOOK_WATCHDOG => {
            // 2-second hook liveness self-check (only while user was recently active,
            // so idle Windows systems can turn off display, sleep, and hibernate normally)
            let now = win::tick_ms();
            let last_real = LAST_REAL_INPUT_MS.load(Ordering::Relaxed);
            let active = should_send_watchdog_probe(now, last_real);
            let mut should_probe = false;
            if let Some(ref mut st) = *THREAD_STATE.lock() {
                if st.probe_pending {
                    let seen = PROBE_SEEN.load(Ordering::Relaxed);
                    if seen == st.last_probe_count {
                        st.missed_probes += 1;
                        if st.missed_probes >= 2 {
                            crate::log_warn!("Low-level hook evicted by OS; reinstalling");
                            uninstall_hooks(st.mouse_hook, st.kbd_hook);
                            let (mh, kh) = install_hooks();
                            st.mouse_hook = mh;
                            st.kbd_hook = kh;
                            st.missed_probes = 0;
                        }
                    } else {
                        st.missed_probes = 0;
                    }
                    st.probe_pending = false;
                }
                if active {
                    st.last_probe_count = PROBE_SEEN.load(Ordering::Relaxed);
                    st.probe_pending = true;
                    should_probe = true;
                }
            }
            if should_probe {
                // Send harmless zero-delta tagged mouse probe only while user is active
                let mut inp: INPUT = unsafe { core::mem::zeroed() };
                inp.r#type = INPUT_MOUSE;
                inp.Anonymous = INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_MOVE,
                        time: 0,
                        dwExtraInfo: SLIMKVM_PROBE_MAGIC,
                    },
                };
                unsafe { SendInput(1, &inp, size_of::<INPUT>() as i32) };
            }
            return 0;
        }
        WM_HOOK_REINSTALL => {
            if let Some(ref mut st) = *THREAD_STATE.lock() {
                uninstall_hooks(st.mouse_hook, st.kbd_hook);
                let (mh, kh) = install_hooks();
                st.mouse_hook = mh;
                st.kbd_hook = kh;
                st.missed_probes = 0;
                st.probe_pending = false;
            }
            return 0;
        }
        WM_HOOK_STOP => {
            leave_remote_on_hook_thread(None);
            unsafe { PostQuitMessage(0) };
            return 0;
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn enter_remote_on_hook_thread() {
    if HOOK_MODE.load(Ordering::Acquire) == MODE_REMOTE {
        return;
    }
    let cfg = HOOK_SETTINGS.lock().clone();
    let desktop = virtual_desktop_rect();
    EDGE_DET.lock().desktop = desktop;

    let (cx, cy) = if cfg.cursor_hide_edge_fallback {
        (desktop.right() - 1, desktop.y)
    } else {
        primary_screen_center()
    };

    unsafe {
        if let Some(ref mut st) = *THREAD_STATE.lock() {
            GetCursorPos(&mut st.saved_pos);
            if !cfg.cursor_hide_edge_fallback {
                if st.hide_hwnd == 0 {
                    let hinst = GetModuleHandleW(ptr::null());
                    let cls = wstr::to_wide("SlimKVMHideCursor");
                    // 32x32 topmost layered window WITHOUT WS_EX_TRANSPARENT (Section 4.3)
                    let h = CreateWindowExW(
                        WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                        cls.as_ptr(),
                        ptr::null(),
                        WS_POPUP,
                        cx - 16,
                        cy - 16,
                        32,
                        32,
                        ptr::null_mut(),
                        ptr::null_mut(),
                        hinst,
                        ptr::null(),
                    );
                    if !h.is_null() {
                        SetLayeredWindowAttributes(h, 0, 1, LWA_ALPHA);
                        st.hide_hwnd = h as usize;
                    }
                }
                if st.hide_hwnd != 0 {
                    let hh = st.hide_hwnd as HWND;
                    SetWindowPos(
                        hh,
                        HWND_TOPMOST,
                        cx - 16,
                        cy - 16,
                        32,
                        32,
                        SWP_NOACTIVATE,
                    );
                    ShowWindow(
                        hh,
                        if cfg.focus_steal_on_leave {
                            SW_SHOW
                        } else {
                            SW_SHOWNOACTIVATE
                        },
                    );
                    if cfg.focus_steal_on_leave {
                        SetForegroundWindow(hh);
                    }
                }
                // Jog by 1px before settling at (cx, cy) so Windows reliably delivers WM_SETCURSOR
                // to hide_hwnd even if the cursor was already near (cx, cy).
                let jog_x = if cx + 1 < desktop.right() { cx + 1 } else { cx - 1 };
                SetCursorPos(jog_x, cy);
            }
            SetCursorPos(cx, cy);
        }

        // Read back the actual parked cursor position so delta math never drifts even if
        // SetCursorPos was constrained by ClipCursor or UIPI. If the parked cursor sits on
        // a virtual desktop boundary (or edge fallback is active), switch to Raw Input deltas
        // because Windows clamps WH_MOUSE_LL coordinates at screen edges.
        let mut actual = POINT { x: cx, y: cy };
        if GetCursorPos(&mut actual) == 0 {
            actual = POINT { x: cx, y: cy };
        }
        HOOK_CENTER_X.store(actual.x, Ordering::Relaxed);
        HOOK_CENTER_Y.store(actual.y, Ordering::Relaxed);
        let on_boundary = actual.x <= desktop.x
            || actual.x >= desktop.right() - 1
            || actual.y <= desktop.y
            || actual.y >= desktop.bottom() - 1;
        HOOK_FORCE_RAW_DELTA.store(cfg.cursor_hide_edge_fallback || on_boundary, Ordering::Release);
    }
    RING.clear();
    HOOK_MODE.store(MODE_REMOTE, Ordering::Release);
}

fn leave_remote_on_hook_thread(restore_pos: Option<(i32, i32)>) {
    HOOK_MODE.store(MODE_LOCAL, Ordering::Release);
    HOOK_FORCE_RAW_DELTA.store(false, Ordering::Release);
    RING.clear();
    {
        let mut det = EDGE_DET.lock();
        det.desktop = virtual_desktop_rect();
        det.set_cooldown(win::tick_ms(), 120);
    }
    unsafe {
        if let Some(ref mut st) = *THREAD_STATE.lock() {
            if st.hide_hwnd != 0 {
                ShowWindow(st.hide_hwnd as HWND, SW_HIDE);
            }
            let (rx, ry) = restore_pos.unwrap_or((st.saved_pos.x, st.saved_pos.y));
            SetCursorPos(rx, ry);
        }
    }
}

unsafe extern "system" fn mouse_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code < 0 {
        return unsafe { CallNextHookEx(ptr::null_mut(), code, wp, lp) };
    }
    let m = unsafe { &*(lp as *const MSLLHOOKSTRUCT) };

    // Liveness watchdog probe
    if m.dwExtraInfo == SLIMKVM_PROBE_MAGIC {
        PROBE_SEEN.fetch_add(1, Ordering::Relaxed);
        return unsafe { CallNextHookEx(ptr::null_mut(), code, wp, lp) };
    }

    // Pass through our own injected events (and calibrate absolute position on WM_MOUSEMOVE)
    if m.dwExtraInfo == SLIMKVM_MAGIC {
        if wp as u32 == WM_MOUSEMOVE {
            if HOOK_REMOTE_CONTROLLING_US.load(Ordering::Relaxed) {
                YIELD_TRACKER.lock().record_injected_pos(m.pt.x, m.pt.y);
            }
            if let Some(cb) = CALLBACK_SLOT.lock().as_ref() {
                cb.on_self_injected_cursor(m.pt.x, m.pt.y);
            }
        }
        return unsafe { CallNextHookEx(ptr::null_mut(), code, wp, lp) };
    }

    let is_injected = (m.flags & LLMHF_INJECTED) != 0;
    let now = win::tick_ms();

    // Record real physical mouse input timestamp so watchdog pauses cleanly when idle
    if !is_injected {
        LAST_REAL_INPUT_MS.store(now, Ordering::Relaxed);
    }

    // Local physical input while being controlled remotely -> Local Priority Yield (Section 12 #4)
    // Ignore unrelated synthetic/injected mouse events and optical-sensor micro-jitter (< 24px).
    if !is_injected && HOOK_REMOTE_CONTROLLING_US.load(Ordering::Relaxed) {
        let should_yield = if wp as u32 == WM_MOUSEMOVE {
            YIELD_TRACKER.lock().on_physical_move(m.pt.x, m.pt.y, now)
        } else {
            YIELD_TRACKER.lock().reset();
            true
        };
        if should_yield {
            HOOK_REMOTE_CONTROLLING_US.store(false, Ordering::Release);
            post_to_hook(WM_HOOK_LOCAL_YIELD, 0, 0);
        }
    }

    if HOOK_MODE.load(Ordering::Relaxed) == MODE_LOCAL {
        if wp as u32 == WM_MOUSEMOVE
            && !HOOK_PAUSED.load(Ordering::Relaxed)
            && !HOOK_LOCKED_LOCAL.load(Ordering::Relaxed)
        {
            let mod_vk = HOOK_EDGE_MOD_VK.load(Ordering::Relaxed) as u16;
            let mod_ok = is_vk_down(mod_vk);
            let hit = {
                let mut det = EDGE_DET.lock();
                let res = det.check(m.pt.x, m.pt.y, now, mod_ok);
                if res.is_some() {
                    det.set_cooldown(now, 150);
                }
                res
            };
            if let Some((edge, ratio)) = hit {
                post_to_hook(WM_HOOK_EDGE_HIT, edge as usize, ratio as isize);
            }
        }
        return unsafe { CallNextHookEx(ptr::null_mut(), code, wp, lp) };
    }

    // REMOTE mode: enqueue to lock-free SPSC ring & swallow (return 1)
    let ev = match wp as u32 {
        WM_MOUSEMOVE => {
            if is_injected
                || HOOK_RAW_MODE.load(Ordering::Relaxed)
                || HOOK_FORCE_RAW_DELTA.load(Ordering::Relaxed)
            {
                None // Raw Input WM_INPUT handles relative deltas; ignore synthetic moves
            } else {
                let cx = HOOK_CENTER_X.load(Ordering::Relaxed);
                let cy = HOOK_CENTER_Y.load(Ordering::Relaxed);
                let dx = m.pt.x - cx;
                let dy = m.pt.y - cy;
                if dx != 0 || dy != 0 {
                    Some(InputEvent::MouseMove {
                        dx: dx.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                        dy: dy.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                    })
                } else {
                    None
                }
            }
        }
        WM_LBUTTONDOWN => Some(InputEvent::MouseButton { button: 0, down: true }),
        WM_LBUTTONUP => Some(InputEvent::MouseButton { button: 0, down: false }),
        WM_RBUTTONDOWN => Some(InputEvent::MouseButton { button: 1, down: true }),
        WM_RBUTTONUP => Some(InputEvent::MouseButton { button: 1, down: false }),
        WM_MBUTTONDOWN => Some(InputEvent::MouseButton { button: 2, down: true }),
        WM_MBUTTONUP => Some(InputEvent::MouseButton { button: 2, down: false }),
        WM_XBUTTONDOWN => {
            let xbtn = (m.mouseData >> 16) as u16;
            let b = if xbtn == 2 { 4 } else { 3 };
            Some(InputEvent::MouseButton { button: b, down: true })
        }
        WM_XBUTTONUP => {
            let xbtn = (m.mouseData >> 16) as u16;
            let b = if xbtn == 2 { 4 } else { 3 };
            Some(InputEvent::MouseButton { button: b, down: false })
        }
        WM_MOUSEWHEEL => {
            let delta = (m.mouseData >> 16) as i16;
            Some(InputEvent::MouseWheel {
                horizontal: false,
                delta,
            })
        }
        WM_MOUSEHWHEEL => {
            let delta = (m.mouseData >> 16) as i16;
            Some(InputEvent::MouseWheel {
                horizontal: true,
                delta,
            })
        }
        _ => None,
    };

    if let Some(e) = ev {
        RING.push(e);
        if let Some(ref wake) = *RING_WAKE.lock() {
            wake.set();
        }
    }
    1
}

unsafe extern "system" fn kbd_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code < 0 {
        return unsafe { CallNextHookEx(ptr::null_mut(), code, wp, lp) };
    }
    let k = unsafe { &*(lp as *const KBDLLHOOKSTRUCT) };
    if k.dwExtraInfo == SLIMKVM_MAGIC {
        return unsafe { CallNextHookEx(ptr::null_mut(), code, wp, lp) };
    }

    // Record real physical keyboard input timestamp so watchdog pauses cleanly when idle
    let is_injected = (k.flags & LLKHF_INJECTED) != 0;
    if !is_injected {
        LAST_REAL_INPUT_MS.store(win::tick_ms(), Ordering::Relaxed);
    }

    if !is_injected && HOOK_REMOTE_CONTROLLING_US.load(Ordering::Relaxed) {
        YIELD_TRACKER.lock().reset();
        HOOK_REMOTE_CONTROLLING_US.store(false, Ordering::Release);
        post_to_hook(WM_HOOK_LOCAL_YIELD, 0, 0);
    }

    let up = wp as u32 == WM_KEYUP || wp as u32 == WM_SYSKEYUP;
    let down = wp as u32 == WM_KEYDOWN || wp as u32 == WM_SYSKEYDOWN;

    if down {
        let ctrl = is_vk_down(VK_CONTROL);
        let alt = is_vk_down(VK_MENU);
        let shift = is_vk_down(VK_SHIFT);
        if let Some(act) = match_hotkey(k.vkCode, ctrl, alt, shift) {
            post_to_hook(WM_HOOK_HOTKEY, encode_hotkey_wparam(act), 0);
            return 1;
        }
    }

    if HOOK_MODE.load(Ordering::Relaxed) == MODE_LOCAL {
        return unsafe { CallNextHookEx(ptr::null_mut(), code, wp, lp) };
    }

    // REMOTE mode: swallow all local keys (including Win, Alt+Tab, Ctrl+Esc) and forward scancode
    let extended = (k.flags & LLKHF_EXTENDED) != 0;
    RING.push(InputEvent::Key {
        scancode: k.scanCode as u16,
        extended,
        up,
    });
    if let Some(ref wake) = *RING_WAKE.lock() {
        wake.set();
    }
    1
}

fn post_to_hook(msg: u32, wp: WPARAM, lp: LPARAM) {
    if HOOK_MSG_HWND.load(Ordering::Relaxed) == 0 {
        return;
    }
    let hwnd = *MSG_HWND_PTR.lock() as HWND;
    if !hwnd.is_null() {
        unsafe { PostMessageW(hwnd, msg, wp, lp) };
    }
}

fn encode_hotkey_wparam(act: HotkeyAction) -> usize {
    match act {
        HotkeyAction::ReturnLocal => 1,
        HotkeyAction::SwitchLeft => 2,
        HotkeyAction::SwitchRight => 3,
        HotkeyAction::SendSas => 4,
        HotkeyAction::DownloadAndCopy => 5,
        HotkeyAction::ScreenshotToTarget => 6,
        HotkeyAction::ToggleLockLocal => 7,
        HotkeyAction::SwitchSlot(n) => 100 + n as usize,
    }
}

fn decode_hotkey_wparam(wp: usize) -> Option<HotkeyAction> {
    match wp {
        1 => Some(HotkeyAction::ReturnLocal),
        2 => Some(HotkeyAction::SwitchLeft),
        3 => Some(HotkeyAction::SwitchRight),
        4 => Some(HotkeyAction::SendSas),
        5 => Some(HotkeyAction::DownloadAndCopy),
        6 => Some(HotkeyAction::ScreenshotToTarget),
        7 => Some(HotkeyAction::ToggleLockLocal),
        101..=108 => Some(HotkeyAction::SwitchSlot((wp - 100) as u8)),
        _ => None,
    }
}

fn is_foreground_fullscreen(whitelist: &[String]) -> bool {
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_null() {
        return false;
    }
    // Exclude desktop / shell windows
    let mut cls_buf = [0u16; 64];
    let n = unsafe { GetClassNameW(fg, cls_buf.as_mut_ptr(), cls_buf.len() as i32) };
    if n > 0 {
        let cls = wstr::from_wide(&cls_buf[..n as usize]);
        if cls == "Progman" || cls == "WorkerW" || cls == "Shell_TrayWnd" {
            return false;
        }
    }
    let mut wrect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if unsafe { GetWindowRect(fg, &mut wrect) } == 0 {
        return false;
    }
    let hmon = unsafe { MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) };
    let mut mi: MONITORINFO = unsafe { core::mem::zeroed() };
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    if unsafe { GetMonitorInfoW(hmon, &mut mi) } == 0 {
        return false;
    }
    let covers = wrect.left <= mi.rcMonitor.left
        && wrect.top <= mi.rcMonitor.top
        && wrect.right >= mi.rcMonitor.right
        && wrect.bottom >= mi.rcMonitor.bottom;
    if !covers {
        return false;
    }
    // Check user whitelist (e.g. "mstsc.exe")
    if !whitelist.is_empty() {
        let mut pid: u32 = 0;
        unsafe { GetWindowThreadProcessId(fg, &mut pid) };
        if pid != 0 {
            let hp = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            if !hp.is_null() {
                let mut buf = [0u16; 260];
                let mut len = buf.len() as u32;
                let ok = unsafe { QueryFullProcessImageNameW(hp, 0, buf.as_mut_ptr(), &mut len) };
                unsafe { CloseHandle(hp) };
                if ok != 0 {
                    let full = wstr::from_wide(&buf[..len as usize]);
                    let exe = full.rsplit('\\').next().unwrap_or(&full);
                    for item in whitelist {
                        if exe.eq_ignore_ascii_case(item) {
                            return false;
                        }
                    }
                }
            }
        }
    }
    true
}
