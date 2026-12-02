use alloc::boxed::Box;
use alloc::string::String;
use core::ffi::c_void;
use core::mem::size_of;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use windows_sys::Win32::Foundation::{
    E_NOINTERFACE, HWND, LPARAM, LRESULT, RECT, S_OK, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, GetMonitorInfoW, HDC, MONITOR_DEFAULTTONEAREST,
    MONITORINFO, MonitorFromWindow, UpdateWindow,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FindClose, FindFirstFileW, FindNextFileW, WIN32_FIND_DATAW,
};
use windows_sys::Win32::System::Environment::GetEnvironmentVariableW;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW, LoadLibraryW,
};
use windows_sys::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, REG_DWORD, REG_SZ, RegCloseKey,
    RegOpenKeyExW, RegQueryValueExW,
};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, VK_LBUTTON,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWL_STYLE, GetClientRect,
    GetMessageW, GetSystemMetrics, GetWindowPlacement, HTCAPTION, IDC_ARROW,
    IMAGE_ICON, IsIconic, IsWindow, IsZoomed, LR_DEFAULTCOLOR, LoadCursorW, LoadImageW, MINMAXINFO,
    MSG, NCCALCSIZE_PARAMS, PostMessageW, PostQuitMessage, RegisterClassExW, SM_CXSIZEFRAME,
    SM_CXPADDEDBORDER, SPI_GETWORKAREA, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOW,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
    SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPlacement, SetWindowPos,
    ShowWindow, SystemParametersInfoW, TranslateMessage, UnregisterClassW, WINDOWPLACEMENT,
    WM_ACTIVATE, WM_APP, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_MOVE,
    WM_NCCALCSIZE, WM_NCLBUTTONDOWN, WM_SIZE, WNDCLASSEXW, WS_CAPTION, WS_CLIPCHILDREN,
    WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_POPUP, WS_SYSMENU, WS_THICKFRAME, WS_VISIBLE,
};
use windows_sys::core::{BOOL, GUID, HRESULT};

use crate::files::stream::{IID_IUNKNOWN, com_release_raw, guid_eq};
use crate::sys::sync::{Event, SrwLock};
use crate::sys::{fs, thread, win, wstr};
use crate::ui::res_ids::{IDI_TRAY_GREEN, make_int_resource};

const MAIN_WND_CLASS: &str = "SlimKVMFramelessWnd";
const WM_APP_WIN_CMD: u32 = WM_APP + 41;

const CMD_DRAG: usize = 1;
const CMD_RESIZE: usize = 2;
const CMD_MIN: usize = 3;
const CMD_TOGGLE_MAX: usize = 4;
const CMD_FULLSCREEN: usize = 5;
const CMD_THEME: usize = 6;

const BASE_WINDOW_STYLE: u32 =
    WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_CLIPCHILDREN;

// Verified Microsoft WebView2.h COM IIDs
const IID_ENV_COMPLETED: GUID = GUID::from_u128(0x4e8a3389_c9d8_4bd2_b6b5_124fee6cc14d);
const IID_CTRL_COMPLETED: GUID = GUID::from_u128(0x6c4819f3_c9b7_4260_8127_c9f5bde7f68c);
const IID_CONTROLLER2: GUID = GUID::from_u128(0xc979903e_d4ca_4228_92eb_47ee3fa96eab);

static ACTIVE_HWND: AtomicUsize = AtomicUsize::new(0);
static IS_FULLSCREEN: AtomicBool = AtomicBool::new(false);
static WEBVIEW_DLL_PROC: AtomicUsize = AtomicUsize::new(0);
static LAST_INIT_STAGE: AtomicU32 = AtomicU32::new(0);
static LAST_INIT_HR: AtomicU32 = AtomicU32::new(0);
static LAUNCH_LOCK: SrwLock<()> = SrwLock::new(());

pub fn last_init_diag() -> (u32, u32) {
    (LAST_INIT_STAGE.load(Ordering::Acquire), LAST_INIT_HR.load(Ordering::Acquire))
}

#[repr(C)]
#[derive(Copy, Clone)]
struct Margins {
    left: i32,
    right: i32,
    top: i32,
    bottom: i32,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct CoreWebView2Color {
    a: u8,
    r: u8,
    g: u8,
    b: u8,
}

type DwmExtendFrameFn = unsafe extern "system" fn(HWND, *const Margins) -> HRESULT;
type DwmSetAttrFn = unsafe extern "system" fn(HWND, u32, *const c_void, u32) -> HRESULT;
type CreateWebViewEnvInternalFn = unsafe extern "system" fn(
    check_thread: bool,
    runtime_type: i32,
    user_data_folder: *const u16,
    environment_options: *mut c_void,
    handler: *mut c_void,
) -> HRESULT;

// ---------- Minimal Verified WebView2 COM Vtables ----------

#[repr(C)]
struct IUnknownVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct ICoreWebView2EnvVtbl {
    base: IUnknownVtbl,
    // Slot 3
    create_controller: unsafe extern "system" fn(*mut c_void, HWND, *mut c_void) -> HRESULT,
}

#[repr(C)]
struct ICoreWebView2ControllerVtbl {
    base: IUnknownVtbl,
    get_is_visible: unsafe extern "system" fn(*mut c_void, *mut BOOL) -> HRESULT,        // 3
    put_is_visible: unsafe extern "system" fn(*mut c_void, BOOL) -> HRESULT,             // 4
    get_bounds: unsafe extern "system" fn(*mut c_void, *mut RECT) -> HRESULT,            // 5
    put_bounds: unsafe extern "system" fn(*mut c_void, RECT) -> HRESULT,                 // 6
    _pad7_22: [*const c_void; 16],                                                        // 7..22
    notify_parent_pos_changed: unsafe extern "system" fn(*mut c_void) -> HRESULT,        // 23
    close: unsafe extern "system" fn(*mut c_void) -> HRESULT,                            // 24
    get_core_webview2: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT, // 25
}

#[repr(C)]
struct ICoreWebView2Controller2Vtbl {
    base: ICoreWebView2ControllerVtbl,
    get_default_bg: unsafe extern "system" fn(*mut c_void, *mut CoreWebView2Color) -> HRESULT, // 26
    put_default_bg: unsafe extern "system" fn(*mut c_void, CoreWebView2Color) -> HRESULT,      // 27
}

#[repr(C)]
struct ICoreWebView2Vtbl {
    base: IUnknownVtbl,
    get_settings: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT, // 3
    _get_source: *const c_void,                                                         // 4
    navigate: unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT,           // 5
}

#[repr(C)]
struct ICoreWebView2SettingsVtbl {
    base: IUnknownVtbl,
    _pad3_10: [*const c_void; 8],                                                        // 3..10
    _get_ctx_menu: *const c_void,                                                        // 11
    put_are_default_context_menus_enabled: unsafe extern "system" fn(*mut c_void, BOOL) -> HRESULT, // 12
    _get_zoom: *const c_void,                                                            // 13
    put_is_zoom_control_enabled: unsafe extern "system" fn(*mut c_void, BOOL) -> HRESULT, // 14
    _get_status_bar: *const c_void,                                                      // 15
    put_is_status_bar_enabled: unsafe extern "system" fn(*mut c_void, BOOL) -> HRESULT,  // 16
}

// ---------- Per-Window STA State ----------

struct WindowState {
    hwnd: HWND,
    url: String,
    dark: bool,
    fullscreen: bool,
    saved_placement: WINDOWPLACEMENT,
    env: *mut c_void,
    controller: *mut c_void,
    controller2: *mut c_void,
    webview: *mut c_void,
    bg_brush: *mut c_void,
    ready_ev: Option<alloc::sync::Arc<Event>>,
    ready_ok: Option<alloc::sync::Arc<AtomicBool>>,
}

static WND_STATE: SrwLock<usize> = SrwLock::new(0);

fn current_state_mut() -> Option<&'static mut WindowState> {
    let ptr = *WND_STATE.lock() as *mut WindowState;
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { &mut *ptr })
    }
}

// ---------- COM Completion Handlers ----------

#[repr(C)]
struct HandlerVtbl {
    base: IUnknownVtbl,
    invoke: unsafe extern "system" fn(*mut c_void, HRESULT, *mut c_void) -> HRESULT,
}

#[repr(C)]
struct ComHandler {
    vtbl: *const HandlerVtbl,
    ref_count: AtomicU32,
    iid: GUID,
    is_env: bool,
    hwnd: HWND,
}

static HANDLER_VTBL: HandlerVtbl = HandlerVtbl {
    base: IUnknownVtbl {
        query_interface: handler_qi,
        add_ref: handler_add_ref,
        release: handler_release,
    },
    invoke: handler_invoke,
};

impl ComHandler {
    fn create(iid: GUID, is_env: bool, hwnd: HWND) -> *mut c_void {
        Box::into_raw(Box::new(Self {
            vtbl: &HANDLER_VTBL,
            ref_count: AtomicU32::new(1),
            iid,
            is_env,
            hwnd,
        })) as *mut c_void
    }
}

unsafe extern "system" fn handler_qi(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || riid.is_null() {
        return E_NOINTERFACE;
    }
    let obj = unsafe { &*(this as *const ComHandler) };
    let req = unsafe { *riid };
    if guid_eq(&req, &IID_IUNKNOWN) || guid_eq(&req, &obj.iid) {
        obj.ref_count.fetch_add(1, Ordering::Relaxed);
        unsafe { *ppv = this };
        S_OK
    } else {
        unsafe { *ppv = ptr::null_mut() };
        E_NOINTERFACE
    }
}

unsafe extern "system" fn handler_add_ref(this: *mut c_void) -> u32 {
    let obj = unsafe { &*(this as *const ComHandler) };
    obj.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn handler_release(this: *mut c_void) -> u32 {
    let obj = unsafe { &*(this as *const ComHandler) };
    let prev = obj.ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = unsafe { Box::from_raw(this as *mut ComHandler) };
        0
    } else {
        prev - 1
    }
}

unsafe extern "system" fn handler_invoke(
    this: *mut c_void,
    result: HRESULT,
    iface: *mut c_void,
) -> HRESULT {
    let obj = unsafe { &*(this as *const ComHandler) };
    let Some(st) = current_state_mut() else {
        return S_OK;
    };
    if st.hwnd != obj.hwnd {
        return S_OK;
    }

    if result < 0 || iface.is_null() {
        LAST_INIT_STAGE.store(if obj.is_env { 3 } else { 5 }, Ordering::Release);
        LAST_INIT_HR.store(result as u32, Ordering::Release);
        crate::log_warn!("WebView2 init callback failed: hr=0x{:08x}", result as u32);
        signal_ready(st, false);
        unsafe { PostMessageW(st.hwnd, WM_CLOSE, 0, 0) };
        return S_OK;
    }

    if obj.is_env {
        // Hold reference to ICoreWebView2Environment
        unsafe {
            let vtbl = &*(*(iface as *const *const ICoreWebView2EnvVtbl));
            (vtbl.base.add_ref)(iface);
            st.env = iface;
            let ctrl_handler = ComHandler::create(IID_CTRL_COMPLETED, false, st.hwnd);
            let hr = (vtbl.create_controller)(iface, st.hwnd, ctrl_handler);
            com_release_raw(ctrl_handler);
            if hr < 0 {
                LAST_INIT_STAGE.store(4, Ordering::Release);
                LAST_INIT_HR.store(hr as u32, Ordering::Release);
                crate::log_warn!("CreateCoreWebView2Controller failed: hr=0x{:08x}", hr as u32);
                signal_ready(st, false);
                PostMessageW(st.hwnd, WM_CLOSE, 0, 0);
            }
        }
    } else {
        // Received ICoreWebView2Controller
        unsafe {
            let ctrl_vtbl = &*(*(iface as *const *const ICoreWebView2ControllerVtbl));
            (ctrl_vtbl.base.add_ref)(iface);
            st.controller = iface;

            // Optional ICoreWebView2Controller2 for dark/light initial background
            let mut ctrl2: *mut c_void = ptr::null_mut();
            if (ctrl_vtbl.base.query_interface)(iface, &IID_CONTROLLER2, &mut ctrl2) >= 0 && !ctrl2.is_null() {
                st.controller2 = ctrl2;
                apply_webview_bg(ctrl2, st.dark);
            }

            let mut wv: *mut c_void = ptr::null_mut();
            if (ctrl_vtbl.get_core_webview2)(iface, &mut wv) >= 0 && !wv.is_null() {
                st.webview = wv;
                let wv_vtbl = &*(*(wv as *const *const ICoreWebView2Vtbl));

                // Configure clean desktop-app WebView2 settings
                let mut settings: *mut c_void = ptr::null_mut();
                if (wv_vtbl.get_settings)(wv, &mut settings) >= 0 && !settings.is_null() {
                    let s_vtbl = &*(*(settings as *const *const ICoreWebView2SettingsVtbl));
                    let _ = (s_vtbl.put_are_default_context_menus_enabled)(settings, 0);
                    let _ = (s_vtbl.put_is_zoom_control_enabled)(settings, 0);
                    let _ = (s_vtbl.put_is_status_bar_enabled)(settings, 0);
                    com_release_raw(settings);
                }

                // Size controller to fill the frameless window client area
                let mut rc: RECT = core::mem::zeroed();
                GetClientRect(st.hwnd, &mut rc);
                let _ = (ctrl_vtbl.put_bounds)(iface, rc);
                let _ = (ctrl_vtbl.put_is_visible)(iface, 1);

                let wurl = wstr::to_wide(&st.url);
                let _ = (wv_vtbl.navigate)(wv, wurl.as_ptr());

                ShowWindow(st.hwnd, SW_SHOW);
                UpdateWindow(st.hwnd);
                SetForegroundWindow(st.hwnd);
                signal_ready(st, true);
            } else {
                signal_ready(st, false);
                PostMessageW(st.hwnd, WM_CLOSE, 0, 0);
            }
        }
    }
    S_OK
}

fn signal_ready(st: &mut WindowState, ok: bool) {
    if let Some(flag) = st.ready_ok.take() {
        flag.store(ok, Ordering::Release);
    }
    if let Some(ev) = st.ready_ev.take() {
        ev.set();
    }
}

unsafe fn apply_webview_bg(ctrl2: *mut c_void, dark: bool) {
    if ctrl2.is_null() {
        return;
    }
    let color = if dark {
        CoreWebView2Color { a: 255, r: 16, g: 16, b: 19 }
    } else {
        CoreWebView2Color { a: 255, r: 249, g: 249, b: 251 }
    };
    unsafe {
        let vtbl = &*(*(ctrl2 as *const *const ICoreWebView2Controller2Vtbl));
        let _ = (vtbl.put_default_bg)(ctrl2, color);
    }
}

// ---------- DWM Helpers (Dynamic dwmapi.dll) ----------

fn apply_dwm_frame(hwnd: HWND, dark: bool) {
    let wlib = wstr::to_wide("dwmapi.dll");
    let hmod = unsafe { LoadLibraryW(wlib.as_ptr()) };
    if hmod.is_null() {
        return;
    }
    unsafe {
        if let Some(f) = GetProcAddress(hmod, b"DwmExtendFrameIntoClientArea\0".as_ptr()) {
            let extend: DwmExtendFrameFn = core::mem::transmute(f);
            let m = Margins { left: 0, right: 0, top: 1, bottom: 0 };
            let _ = extend(hwnd, &m);
        }
        if let Some(f) = GetProcAddress(hmod, b"DwmSetWindowAttribute\0".as_ptr()) {
            let set_attr: DwmSetAttrFn = core::mem::transmute(f);
            let round: u32 = 2; // DWMWCP_ROUND (Windows 11 rounded corners)
            let _ = set_attr(hwnd, 33, &round as *const u32 as *const c_void, 4);
            let dark_val: u32 = if dark { 1 } else { 0 };
            // 20 = DWMWA_USE_IMMERSIVE_DARK_MODE (Win10 2004+ / Win11)
            let _ = set_attr(hwnd, 20, &dark_val as *const u32 as *const c_void, 4);
        }
    }
}

fn system_prefers_dark() -> bool {
    let sub = wstr::to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let val = wstr::to_wide("AppsUseLightTheme");
    let mut key: HKEY = ptr::null_mut();
    let ok = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_QUERY_VALUE, &mut key) };
    if ok != 0 || key.is_null() {
        return false;
    }
    let mut data: u32 = 1;
    let mut ty: u32 = 0;
    let mut cb: u32 = 4;
    let res = unsafe {
        RegQueryValueExW(
            key,
            val.as_ptr(),
            ptr::null(),
            &mut ty,
            &mut data as *mut u32 as *mut u8,
            &mut cb,
        )
    };
    unsafe { RegCloseKey(key) };
    res == 0 && ty == REG_DWORD && data == 0
}

// ---------- Edge WebView2 Runtime Discovery (Zero WebView2Loader.dll!) ----------

fn env_str(name: &str) -> String {
    let w = wstr::to_wide(name);
    let mut buf = [0u16; 512];
    let n = unsafe { GetEnvironmentVariableW(w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if n == 0 || n as usize >= buf.len() {
        String::new()
    } else {
        wstr::from_wide(&buf[..n as usize])
    }
}

fn reg_read_sz(root: HKEY, subkey: &str, value_name: &str) -> Option<String> {
    let sub = wstr::to_wide(subkey);
    let val = wstr::to_wide(value_name);
    let mut key: HKEY = ptr::null_mut();
    let ok = unsafe { RegOpenKeyExW(root, sub.as_ptr(), 0, KEY_QUERY_VALUE, &mut key) };
    if ok != 0 || key.is_null() {
        return None;
    }
    let mut buf = [0u16; 512];
    let mut ty: u32 = 0;
    let mut cb: u32 = (buf.len() * 2) as u32;
    let res = unsafe {
        RegQueryValueExW(
            key,
            val.as_ptr(),
            ptr::null(),
            &mut ty,
            buf.as_mut_ptr() as *mut u8,
            &mut cb,
        )
    };
    unsafe { RegCloseKey(key) };
    if res != 0 || ty != REG_SZ || cb < 2 {
        return None;
    }
    let mut n = (cb as usize) / 2;
    while n > 0 && buf[n - 1] == 0 {
        n -= 1;
    }
    Some(wstr::from_wide(&buf[..n]))
}

fn arch_subdir() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else if cfg!(target_arch = "x86") {
        "x86"
    } else {
        "x64"
    }
}

fn find_dll_in_app_dir(app_dir: &str) -> Option<String> {
    let mut pat = String::from(app_dir);
    if !pat.ends_with('\\') {
        pat.push('\\');
    }
    pat.push('*');
    let wpat = wstr::to_wide(&pat);
    let mut fd: WIN32_FIND_DATAW = unsafe { core::mem::zeroed() };
    let h = unsafe { FindFirstFileW(wpat.as_ptr(), &mut fd) };
    if h.is_null() || h == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
        return None;
    }
    let mut best_ver = String::new();
    let mut best_dll: Option<String> = None;
    loop {
        if (fd.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0 {
            let name = unsafe { wstr::from_wide_ptr(fd.cFileName.as_ptr()) };
            if name.as_bytes().first().is_some_and(|b| b.is_ascii_digit()) {
                let mut cand = String::from(app_dir);
                if !cand.ends_with('\\') {
                    cand.push('\\');
                }
                cand.push_str(&name);
                cand.push_str("\\EBWebView\\");
                cand.push_str(arch_subdir());
                cand.push_str("\\EmbeddedBrowserWebView.dll");
                if fs::path_exists(&cand) && name > best_ver {
                    best_ver = name;
                    best_dll = Some(cand);
                }
            }
        }
        if unsafe { FindNextFileW(h, &mut fd) } == 0 {
            break;
        }
    }
    unsafe { FindClose(h) };
    best_dll
}

pub fn find_webview2_dll() -> Option<String> {
    const WV2_REG_PATHS: &[(HKEY, &str)] = &[
        (
            HKEY_LOCAL_MACHINE,
            "SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
        ),
        (
            HKEY_LOCAL_MACHINE,
            "SOFTWARE\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
        ),
        (
            HKEY_CURRENT_USER,
            "Software\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
        ),
    ];

    for &(root, sub) in WV2_REG_PATHS {
        if let (Some(loc), Some(pv)) = (reg_read_sz(root, sub, "location"), reg_read_sz(root, sub, "pv")) {
            let mut p = loc;
            if !p.ends_with('\\') {
                p.push('\\');
            }
            p.push_str(&pv);
            p.push_str("\\EBWebView\\");
            p.push_str(arch_subdir());
            p.push_str("\\EmbeddedBrowserWebView.dll");
            if fs::path_exists(&p) {
                return Some(p);
            }
        }
    }

    let pf86 = env_str("ProgramFiles(x86)");
    let pf = env_str("ProgramFiles");
    let local = env_str("LOCALAPPDATA");
    let roots = [
        (&pf86, "\\Microsoft\\EdgeWebView\\Application"),
        (&pf, "\\Microsoft\\EdgeWebView\\Application"),
        (&local, "\\Microsoft\\EdgeWebView\\Application"),
        (&pf86, "\\Microsoft\\Edge\\Application"),
        (&pf, "\\Microsoft\\Edge\\Application"),
        (&local, "\\Microsoft\\Edge\\Application"),
    ];
    for (base, rel) in roots {
        if base.is_empty() {
            continue;
        }
        let mut dir = base.clone();
        dir.push_str(rel);
        if let Some(found) = find_dll_in_app_dir(&dir) {
            return Some(found);
        }
    }
    None
}

fn load_create_env_proc() -> Option<CreateWebViewEnvInternalFn> {
    let cached = WEBVIEW_DLL_PROC.load(Ordering::Acquire);
    if cached != 0 {
        return Some(unsafe { core::mem::transmute(cached) });
    }
    let dll_path = find_webview2_dll()?;
    let wpath = wstr::to_wide(&dll_path);
    let hmod = unsafe { LoadLibraryExW(wpath.as_ptr(), ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
    if hmod.is_null() {
        return None;
    }
    let proc = unsafe {
        GetProcAddress(
            hmod,
            b"CreateWebViewEnvironmentWithOptionsInternal\0".as_ptr(),
        )
    }?;
    let addr = proc as usize;
    WEBVIEW_DLL_PROC.store(addr, Ordering::Release);
    Some(unsafe { core::mem::transmute(addr) })
}

fn user_data_dir() -> String {
    let exe_d = win::exe_dir();
    let mut portable_flag = exe_d.clone();
    portable_flag.push_str("\\portable.ini");
    let mut base = if fs::path_exists(&portable_flag) {
        exe_d
    } else {
        let local = env_str("LOCALAPPDATA");
        if !local.is_empty() {
            let mut p = local;
            p.push_str("\\SlimKVM");
            p
        } else {
            let tmp = env_str("TEMP");
            if !tmp.is_empty() { tmp } else { exe_d }
        }
    };
    base.push_str("\\WebView2");
    fs::ensure_dir_all(&base);
    base
}

// ---------- Frameless Window Procedure ----------

unsafe extern "system" fn frameless_wndproc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCCALCSIZE => {
            if wp != 0 {
                // Remove entire native Windows titlebar banner while keeping resize/snap/rounded corners
                if unsafe { IsZoomed(hwnd) } != 0 && !IS_FULLSCREEN.load(Ordering::Acquire) {
                    let params = unsafe { &mut *(lp as *mut NCCALCSIZE_PARAMS) };
                    let pad = unsafe {
                        GetSystemMetrics(SM_CXSIZEFRAME) + GetSystemMetrics(SM_CXPADDEDBORDER)
                    };
                    params.rgrc[0].left += pad;
                    params.rgrc[0].top += pad;
                    params.rgrc[0].right -= pad;
                    params.rgrc[0].bottom -= pad;
                }
                return 0;
            }
        }
        WM_GETMINMAXINFO => {
            let mmi = unsafe { &mut *(lp as *mut MINMAXINFO) };
            let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as i32;
            mmi.ptMinTrackSize.x = (740 * dpi) / 96;
            mmi.ptMinTrackSize.y = (520 * dpi) / 96;
            return 0;
        }
        WM_SIZE => {
            if let Some(st) = current_state_mut() {
                if !st.controller.is_null() {
                    let mut rc: RECT = unsafe { core::mem::zeroed() };
                    unsafe {
                        GetClientRect(hwnd, &mut rc);
                        let vtbl = &*(*(st.controller as *const *const ICoreWebView2ControllerVtbl));
                        let _ = (vtbl.put_bounds)(st.controller, rc);
                    }
                }
            }
            return 0;
        }
        WM_MOVE => {
            if let Some(st) = current_state_mut() {
                if !st.controller.is_null() {
                    unsafe {
                        let vtbl = &*(*(st.controller as *const *const ICoreWebView2ControllerVtbl));
                        let _ = (vtbl.notify_parent_pos_changed)(st.controller);
                    }
                }
            }
            return 0;
        }
        WM_ERASEBKGND => {
            if let Some(st) = current_state_mut() {
                if !st.bg_brush.is_null() {
                    let mut rc: RECT = unsafe { core::mem::zeroed() };
                    unsafe {
                        GetClientRect(hwnd, &mut rc);
                        FillRect(wp as HDC, &rc, st.bg_brush);
                    }
                    return 1;
                }
            }
        }
        WM_ACTIVATE => {
            if let Some(st) = current_state_mut() {
                apply_dwm_frame(hwnd, st.dark);
            }
        }
        WM_APP_WIN_CMD => {
            match wp {
                CMD_DRAG => {
                    if ((unsafe { GetAsyncKeyState(VK_LBUTTON as i32) } as u16) & 0x8000) != 0 {
                        unsafe {
                            ReleaseCapture();
                            SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, 0);
                        }
                    }
                }
                CMD_RESIZE => {
                    let ht = lp as usize;
                    if (10..=17).contains(&ht)
                        && ((unsafe { GetAsyncKeyState(VK_LBUTTON as i32) } as u16) & 0x8000) != 0
                    {
                        unsafe {
                            ReleaseCapture();
                            SendMessageW(hwnd, WM_NCLBUTTONDOWN, ht as WPARAM, 0);
                        }
                    }
                }
                CMD_MIN => {
                    unsafe { ShowWindow(hwnd, SW_MINIMIZE) };
                }
                CMD_TOGGLE_MAX => {
                    if let Some(st) = current_state_mut() {
                        if st.fullscreen {
                            apply_fullscreen(st, false);
                        } else if unsafe { IsZoomed(hwnd) } != 0 {
                            unsafe { ShowWindow(hwnd, SW_RESTORE) };
                        } else {
                            unsafe { ShowWindow(hwnd, SW_MAXIMIZE) };
                        }
                    }
                }
                CMD_FULLSCREEN => {
                    if let Some(st) = current_state_mut() {
                        apply_fullscreen(st, lp != 0);
                    }
                }
                CMD_THEME => {
                    if let Some(st) = current_state_mut() {
                        st.dark = lp != 0;
                        let new_color: u32 = if st.dark { 0x00131010 } else { 0x00FBF9F9 };
                        unsafe {
                            if !st.bg_brush.is_null() {
                                DeleteObject(st.bg_brush);
                            }
                            st.bg_brush = CreateSolidBrush(new_color);
                        }
                        apply_dwm_frame(hwnd, st.dark);
                        unsafe { apply_webview_bg(st.controller2, st.dark) };
                    }
                }
                _ => {}
            }
            return 0;
        }
        WM_CLOSE => {
            unsafe { DestroyWindow(hwnd) };
            return 0;
        }
        WM_DESTROY => {
            IS_FULLSCREEN.store(false, Ordering::Release);
            ACTIVE_HWND.store(0, Ordering::Release);
            let raw = {
                let mut g = WND_STATE.lock();
                let p = *g;
                *g = 0;
                p as *mut WindowState
            };
            if !raw.is_null() {
                let mut st = unsafe { Box::from_raw(raw) };
                signal_ready(&mut st, false);
                unsafe {
                    if !st.controller.is_null() {
                        let vtbl = &*(*(st.controller as *const *const ICoreWebView2ControllerVtbl));
                        let _ = (vtbl.close)(st.controller);
                    }
                    com_release_raw(st.webview);
                    com_release_raw(st.controller2);
                    com_release_raw(st.controller);
                    com_release_raw(st.env);
                    if !st.bg_brush.is_null() {
                        DeleteObject(st.bg_brush);
                    }
                }
            }
            unsafe { PostQuitMessage(0) };
            return 0;
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn apply_fullscreen(st: &mut WindowState, on: bool) {
    if st.fullscreen == on {
        return;
    }
    let hwnd = st.hwnd;
    if on {
        st.saved_placement.length = size_of::<WINDOWPLACEMENT>() as u32;
        unsafe { GetWindowPlacement(hwnd, &mut st.saved_placement) };
        let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        let mut mi: MONITORINFO = unsafe { core::mem::zeroed() };
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        if unsafe { GetMonitorInfoW(hmon, &mut mi) } != 0 {
            st.fullscreen = true;
            IS_FULLSCREEN.store(true, Ordering::Release);
            let r = mi.rcMonitor;
            unsafe {
                SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN) as isize);
                SetWindowPos(
                    hwnd,
                    ptr::null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
                );
            }
        }
    } else {
        st.fullscreen = false;
        IS_FULLSCREEN.store(false, Ordering::Release);
        unsafe {
            SetWindowLongPtrW(hwnd, GWL_STYLE, (BASE_WINDOW_STYLE | WS_VISIBLE) as isize);
            SetWindowPlacement(hwnd, &st.saved_placement);
            SetWindowPos(
                hwnd,
                ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_FRAMECHANGED | SWP_NOACTIVATE,
            );
        }
    }
}

// ---------- Public Control API ----------

/// Launch (or focus existing) native frameless WebView2 control panel window.
/// Returns `false` if Edge WebView2 Runtime is unavailable so caller can fall back to Edge `--app`.
pub fn open_or_focus(url: &str) -> bool {
    let _guard = LAUNCH_LOCK.lock();
    let existing = ACTIVE_HWND.load(Ordering::Acquire) as HWND;
    if !existing.is_null() && unsafe { IsWindow(existing) } != 0 {
        unsafe {
            if IsIconic(existing) != 0 {
                ShowWindow(existing, SW_RESTORE);
            } else {
                ShowWindow(existing, SW_SHOW);
            }
            SetForegroundWindow(existing);
        }
        return true;
    }

    let Some(create_env) = load_create_env_proc() else {
        return false;
    };

    let Some(ready_ev) = Event::new(true, false) else {
        return false;
    };
    let ready_ev = alloc::sync::Arc::new(ready_ev);
    let ready_ok = alloc::sync::Arc::new(AtomicBool::new(false));

    let mut full_url = String::from(url);
    if !full_url.contains("native=1") {
        full_url.push_str(if full_url.contains('?') { "&native=1" } else { "?native=1" });
    }

    let ev_clone = ready_ev.clone();
    let ok_clone = ready_ok.clone();
    let spawned = thread::spawn(move || {
        run_window_thread(full_url, create_env, ev_clone, ok_clone);
    });
    if spawned.is_err() {
        return false;
    }

    // Wait up to 4 seconds for WebView2 controller creation; fall back cleanly on failure
    let _ = ready_ev.wait(4_000);
    ready_ok.load(Ordering::Acquire)
}

fn run_window_thread(
    url: String,
    create_env: CreateWebViewEnvInternalFn,
    ready_ev: alloc::sync::Arc<Event>,
    ready_ok: alloc::sync::Arc<AtomicBool>,
) {
    let ole_hr = unsafe { OleInitialize(ptr::null()) };
    let dark = system_prefers_dark();
    let bg_color: u32 = if dark { 0x00131010 } else { 0x00FBF9F9 };
    let bg_brush = unsafe { CreateSolidBrush(bg_color) };

    let hinst = unsafe { GetModuleHandleW(ptr::null()) };
    let cls = wstr::to_wide(MAIN_WND_CLASS);
    let icon = unsafe {
        LoadImageW(
            hinst,
            make_int_resource(IDI_TRAY_GREEN),
            IMAGE_ICON,
            32,
            32,
            LR_DEFAULTCOLOR,
        )
    };
    let icon_sm = unsafe {
        LoadImageW(
            hinst,
            make_int_resource(IDI_TRAY_GREEN),
            IMAGE_ICON,
            16,
            16,
            LR_DEFAULTCOLOR,
        )
    };
    let cursor = unsafe { LoadCursorW(ptr::null_mut(), IDC_ARROW) };

    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(frameless_wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: icon,
        hCursor: cursor,
        hbrBackground: ptr::null_mut(),
        lpszMenuName: ptr::null(),
        lpszClassName: cls.as_ptr(),
        hIconSm: icon_sm,
    };
    unsafe { RegisterClassExW(&wc) };

    // Center 1080x720 (work-area clamped) cleanly on primary monitor
    let mut wa = RECT { left: 0, top: 0, right: 1280, bottom: 800 };
    unsafe {
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut RECT as *mut c_void, 0);
    }
    let ww = (1080).min((wa.right - wa.left - 40).max(760));
    let wh = (720).min((wa.bottom - wa.top - 40).max(540));
    let wx = wa.left + ((wa.right - wa.left) - ww) / 2;
    let wy = wa.top + ((wa.bottom - wa.top) - wh) / 2;

    let hwnd = unsafe {
        CreateWindowExW(
            0,
            cls.as_ptr(),
            wstr::to_wide("SlimKVM").as_ptr(),
            BASE_WINDOW_STYLE,
            wx,
            wy,
            ww,
            wh,
            ptr::null_mut(),
            ptr::null_mut(),
            hinst,
            ptr::null(),
        )
    };
    if hwnd.is_null() {
        unsafe {
            if !bg_brush.is_null() {
                DeleteObject(bg_brush);
            }
            if ole_hr >= 0 {
                OleUninitialize();
            }
        }
        ready_ev.set();
        return;
    }

    let st = Box::into_raw(Box::new(WindowState {
        hwnd,
        url,
        dark,
        fullscreen: false,
        saved_placement: unsafe { core::mem::zeroed() },
        env: ptr::null_mut(),
        controller: ptr::null_mut(),
        controller2: ptr::null_mut(),
        webview: ptr::null_mut(),
        bg_brush,
        ready_ev: Some(ready_ev),
        ready_ok: Some(ready_ok),
    }));
    *WND_STATE.lock() = st as usize;
    ACTIVE_HWND.store(hwnd as usize, Ordering::Release);

    apply_dwm_frame(hwnd, dark);
    // Trigger initial WM_NCCALCSIZE and show window before creating WebView2 controller (avoids 0x80070578)
    unsafe {
        SetWindowPos(
            hwnd,
            ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED | SWP_NOACTIVATE,
        );
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
    }

    let udf = user_data_dir();
    let wudf = wstr::to_wide(&udf);
    let env_handler = ComHandler::create(IID_ENV_COMPLETED, true, hwnd);
    LAST_INIT_STAGE.store(1, Ordering::Release);
    let hr = unsafe { create_env(true, 0, wudf.as_ptr(), ptr::null_mut(), env_handler) };
    LAST_INIT_HR.store(hr as u32, Ordering::Release);
    unsafe { com_release_raw(env_handler) };
    if hr < 0 {
        LAST_INIT_STAGE.store(2, Ordering::Release);
        crate::log_warn!(
            "CreateWebViewEnvironmentWithOptionsInternal failed: hr=0x{:08x}",
            hr as u32
        );
        unsafe { DestroyWindow(hwnd) };
    }

    let mut msg: MSG = unsafe { core::mem::zeroed() };
    while unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    unsafe { UnregisterClassW(cls.as_ptr(), hinst) };
    if ole_hr >= 0 {
        unsafe { OleUninitialize() };
    }
}

pub fn is_open() -> bool {
    let h = ACTIVE_HWND.load(Ordering::Acquire) as HWND;
    !h.is_null() && unsafe { IsWindow(h) } != 0
}

pub fn is_maximized() -> bool {
    let h = ACTIVE_HWND.load(Ordering::Acquire) as HWND;
    !h.is_null() && unsafe { IsWindow(h) } != 0 && unsafe { IsZoomed(h) } != 0
}

pub fn is_fullscreen() -> bool {
    IS_FULLSCREEN.load(Ordering::Acquire)
}

pub fn send_drag() {
    let h = ACTIVE_HWND.load(Ordering::Acquire) as HWND;
    if !h.is_null() {
        unsafe { PostMessageW(h, WM_APP_WIN_CMD, CMD_DRAG, 0) };
    }
}

pub fn send_resize(ht: usize) {
    let h = ACTIVE_HWND.load(Ordering::Acquire) as HWND;
    if !h.is_null() && (10..=17).contains(&ht) {
        unsafe { PostMessageW(h, WM_APP_WIN_CMD, CMD_RESIZE, ht as LPARAM) };
    }
}

pub fn minimize() {
    let h = ACTIVE_HWND.load(Ordering::Acquire) as HWND;
    if !h.is_null() {
        unsafe { PostMessageW(h, WM_APP_WIN_CMD, CMD_MIN, 0) };
    }
}

pub fn toggle_maximize() -> bool {
    let h = ACTIVE_HWND.load(Ordering::Acquire) as HWND;
    if !h.is_null() {
        let next = !is_maximized();
        unsafe { PostMessageW(h, WM_APP_WIN_CMD, CMD_TOGGLE_MAX, 0) };
        next
    } else {
        false
    }
}

pub fn set_fullscreen(on: bool) {
    let h = ACTIVE_HWND.load(Ordering::Acquire) as HWND;
    if !h.is_null() {
        unsafe { PostMessageW(h, WM_APP_WIN_CMD, CMD_FULLSCREEN, on as LPARAM) };
    }
}

pub fn set_theme(dark: bool) {
    let h = ACTIVE_HWND.load(Ordering::Acquire) as HWND;
    if !h.is_null() {
        unsafe { PostMessageW(h, WM_APP_WIN_CMD, CMD_THEME, dark as LPARAM) };
    }
}

pub fn close_if_open() {
    let h = ACTIVE_HWND.load(Ordering::Acquire) as HWND;
    if !h.is_null() && unsafe { IsWindow(h) } != 0 {
        unsafe { PostMessageW(h, WM_CLOSE, 0, 0) };
    }
}
