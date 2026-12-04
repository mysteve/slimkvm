use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::size_of;
use core::ptr;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    FindWindowW, GetCursorPos, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, MF_CHECKED, MF_SEPARATOR,
    MF_STRING, MF_UNCHECKED, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND,
    PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SendMessageW,
    SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TrackPopupMenu, WM_APP, WM_COMMAND,
    WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_LBUTTONDBLCLK, WM_POWERBROADCAST,
    WM_RBUTTONUP, WNDCLASSEXW,
};

use crate::clip::image::CapturedScreenFrame;
use crate::config::{Language, NodeId, Options, PairedPeer};
use crate::layout::MachineNode;
use crate::net::discovery::DiscoveredPeer;
use crate::sys::perf::PerfSnapshot;
use crate::sys::sync::{Event, SrwLock};
use crate::sys::wstr;
use crate::ui::i18n;
use crate::ui::pair::show_pair_dialog;
use crate::ui::res_ids::{
    IDI_TRAY_BLUE, IDI_TRAY_GRAY, IDI_TRAY_GREEN, IDI_TRAY_RED, IDM_DL_COPY, IDM_DL_FOLDER,
    IDM_EXIT, IDM_LOCK_LOCAL, IDM_OPEN_LOG, IDM_PAUSE, IDM_RECONNECT, IDM_SETTINGS,
    IDM_TOGGLE_LANG, make_int_resource,
};

pub const TRAY_WND_CLASS: &str = "SlimKVMTrayWnd";

const WM_TRAY_ICON: u32 = WM_APP + 1;
const WM_TRAY_UPDATE_STATE: u32 = WM_APP + 2;
const WM_TRAY_BALLOON: u32 = WM_APP + 3;
const WM_TRAY_PAIR_PROMPT: u32 = WM_APP + 4;
const WM_TRAY_OPEN_SETTINGS: u32 = WM_APP + 5;

#[derive(Copy, Clone, PartialEq, Eq)]
#[repr(u8)]
pub enum TrayStatus {
    Disconnected = 0,
    ConnectedLocal = 1,
    ControllingRemote = 2,
    Error = 3,
}

pub struct UiSnapshot {
    pub local_node_id: NodeId,
    pub local_name: String,
    pub ctrl_port: u16,
    pub data_port: u16,
    pub discovery_port: u16,
    pub portable: bool,
    pub status: TrayStatus,
    pub active_target_name: String,
    pub layout_version: u64,
}

#[derive(Clone)]
pub enum RemoteInputCmd {
    AbsMouse { norm_x: u16, norm_y: u16, monitor_idx: u8 },
    Button { button: u8, down: bool },
    Wheel { horizontal: bool, delta: i16 },
    Key { scancode: u16, extended: bool, up: bool },
    ReleaseAll,
    Sas,
    PrivacyScreen { enabled: bool },
}

#[derive(Clone)]
pub struct TransferRecord {
    pub id: u64,
    pub peer_name: String,
    pub file_name: String,
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub is_upload: bool,
    pub status: u8, // 0=in_progress, 1=done, 2=failed
    pub speed_bps: u64,
    pub saved_path: String,
}

#[derive(Clone)]
pub struct ClipboardPreview {
    pub kind: &'static str, // "empty" | "text" | "image" | "files"
    pub origin_name: String,
    pub size_bytes: u64,
    pub text_snippet: String,
    pub file_count: usize,
}

#[derive(Copy, Clone)]
pub struct StreamConfig {
    pub monitor_idx: u8,
    pub max_width: u16,
    pub bitrate_kbps: u32,
    pub fps: u8,
    pub codec: u8, // 0=JPEG, 1=H.264 Annex-B
}

pub struct VideoFramePacket {
    pub codec: u8, // 0=JPEG, 1=H.264 SW, 2=H.264 HW
    pub flags: u8, // bit0=keyframe, bit1=dxgi
    pub width: u16,
    pub height: u16,
    pub encode_us: u32,
    pub seq: u32,
    pub rtt_us: u32,
    pub data: Vec<u8>,
}

pub trait RemoteStreamControl: Send + Sync {
    fn reconfigure(&self, cfg: StreamConfig);
    fn request_keyframe(&self);
    fn stop(&self);
}

pub trait UiBridge: Send + Sync + 'static {
    fn get_ui_snapshot(&self) -> UiSnapshot;
    fn open_control_panel(&self);
    fn set_language(&self, lang: Language);
    fn get_layout_nodes(&self) -> Vec<MachineNode>;
    fn apply_layout_nodes(&self, nodes: Vec<MachineNode>);
    fn reset_layout_grid(&self);
    fn get_discovered_peers(&self) -> Vec<DiscoveredPeer>;
    fn get_paired_peers_status(&self) -> Vec<(PairedPeer, bool, u32)>;
    fn trigger_discovery_refresh(&self);
    fn start_pair_with(&self, ip: [u8; 4], ctrl_port: u16);
    fn unpair_peer(&self, node_id: NodeId);
    fn set_peer_allow_control(&self, node_id: NodeId, allow: bool);
    fn get_options(&self) -> Options;
    fn save_options(&self, opts: Options);
    fn recv_dir_size_bytes(&self) -> u64;
    fn clean_recv_dir(&self);
    fn is_paused(&self) -> bool;
    fn toggle_pause(&self);
    fn is_locked_local(&self) -> bool;
    fn toggle_lock_local(&self);
    fn trigger_download_and_copy(&self, owner: HWND);
    fn trigger_download_to_folder(&self, owner: HWND);
    fn reconnect_now(&self);
    fn open_log(&self);
    fn on_display_change(&self);
    fn on_power_suspend(&self);
    fn on_power_resume(&self);
    fn on_shutdown(&self);
    fn fetch_remote_screen(
        &self,
        peer_id: NodeId,
        monitor_idx: u8,
        max_width: u16,
        quality: u8,
        last_hash: u64,
    ) -> Option<CapturedScreenFrame>;
    fn send_remote_input(&self, peer_id: NodeId, cmd: RemoteInputCmd) -> bool;
    fn push_file_stream(
        &self,
        peer_id: NodeId,
        file_name: &str,
        total_size: u64,
        read_chunk: &mut dyn FnMut(&mut [u8]) -> Option<usize>,
    ) -> Option<String>;
    fn get_transfer_history(&self) -> Vec<TransferRecord>;
    fn get_clipboard_preview(&self) -> ClipboardPreview;
    fn push_text_clipboard(&self, peer_id: Option<NodeId>, text: &str) -> bool;
    fn get_perf_telemetry(&self, remote_peer: Option<NodeId>) -> (PerfSnapshot, Option<PerfSnapshot>);
    fn start_remote_stream(
        &self,
        peer_id: NodeId,
        cfg: StreamConfig,
        on_frame: Arc<dyn Fn(VideoFramePacket) -> bool + Send + Sync>,
    ) -> Option<Arc<dyn RemoteStreamControl>>;
}

struct PairPromptReq {
    sas_code: u32,
    remote_name: String,
    done: Arc<Event>,
    accepted: Arc<core::sync::atomic::AtomicBool>,
}

struct TrayGlobal {
    hwnd: usize,
    status: TrayStatus,
    tip_extra: String,
    balloon_title: String,
    balloon_text: String,
    bridge: Option<Arc<dyn UiBridge>>,
    pair_req: Option<PairPromptReq>,
    wm_taskbar_created: u32,
    wm_show_settings: u32,
}

static TRAY_STATE: SrwLock<TrayGlobal> = SrwLock::new(TrayGlobal {
    hwnd: 0,
    status: TrayStatus::Disconnected,
    tip_extra: String::new(),
    balloon_title: String::new(),
    balloon_text: String::new(),
    bridge: None,
    pair_req: None,
    wm_taskbar_created: 0,
    wm_show_settings: 0,
});

/// Signal an already-running instance of SlimKVM to open its Control Panel (Section 11).
pub fn notify_existing_instance() {
    let cls = wstr::to_wide(TRAY_WND_CLASS);
    let hwnd = unsafe { FindWindowW(cls.as_ptr(), ptr::null()) };
    if !hwnd.is_null() {
        let msg_name = wstr::to_wide("SlimKVM.ShowSettings");
        let wm = unsafe { RegisterWindowMessageW(msg_name.as_ptr()) };
        if wm != 0 {
            unsafe { PostMessageW(hwnd, wm, 0, 0) };
        }
    }
}

pub fn create_tray_window(bridge: Arc<dyn UiBridge>) -> Option<HWND> {
    let hinst = unsafe { GetModuleHandleW(ptr::null()) };
    let cls = wstr::to_wide(TRAY_WND_CLASS);
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(tray_wndproc),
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

    let wm_tb = unsafe { RegisterWindowMessageW(wstr::to_wide("TaskbarCreated").as_ptr()) };
    let wm_show = unsafe { RegisterWindowMessageW(wstr::to_wide("SlimKVM.ShowSettings").as_ptr()) };

    let hwnd = unsafe {
        CreateWindowExW(
            0,
            cls.as_ptr(),
            wstr::to_wide("SlimKVM").as_ptr(),
            0,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            hinst,
            ptr::null(),
        )
    };
    if hwnd.is_null() {
        return None;
    }

    {
        let mut g = TRAY_STATE.lock();
        g.hwnd = hwnd as usize;
        g.bridge = Some(bridge);
        g.wm_taskbar_created = wm_tb;
        g.wm_show_settings = wm_show;
    }

    add_or_update_tray_icon(hwnd, TrayStatus::Disconnected, "", true);
    Some(hwnd)
}

pub fn tray_hwnd() -> HWND {
    TRAY_STATE.lock().hwnd as HWND
}

pub fn set_tray_status(status: TrayStatus, extra: &str) {
    let hwnd = {
        let mut g = TRAY_STATE.lock();
        g.status = status;
        g.tip_extra = String::from(extra);
        g.hwnd as HWND
    };
    if !hwnd.is_null() {
        unsafe { PostMessageW(hwnd, WM_TRAY_UPDATE_STATE, 0, 0) };
    }
}

pub fn show_balloon(title: &str, text: &str) {
    let hwnd = {
        let mut g = TRAY_STATE.lock();
        g.balloon_title = String::from(title);
        g.balloon_text = String::from(text);
        g.hwnd as HWND
    };
    if !hwnd.is_null() {
        unsafe { PostMessageW(hwnd, WM_TRAY_BALLOON, 0, 0) };
    }
}

pub fn refresh_tray_tooltip() {
    let hwnd = tray_hwnd();
    if !hwnd.is_null() {
        unsafe { PostMessageW(hwnd, WM_TRAY_UPDATE_STATE, 0, 0) };
    }
}

pub fn open_settings_async() {
    let hwnd = tray_hwnd();
    if !hwnd.is_null() {
        unsafe { PostMessageW(hwnd, WM_TRAY_OPEN_SETTINGS, 0, 0) };
    }
}

/// Marshal a 6-digit pairing confirmation dialog from a background network thread onto the UI thread.
pub fn prompt_pair_blocking(sas_code: u32, remote_name: &str) -> bool {
    let Some(done) = Event::new(true, false) else {
        return false;
    };
    let done = Arc::new(done);
    let accepted = Arc::new(core::sync::atomic::AtomicBool::new(false));
    let hwnd = {
        let mut g = TRAY_STATE.lock();
        g.pair_req = Some(PairPromptReq {
            sas_code,
            remote_name: String::from(remote_name),
            done: done.clone(),
            accepted: accepted.clone(),
        });
        g.hwnd as HWND
    };
    if hwnd.is_null() {
        return false;
    }
    unsafe { PostMessageW(hwnd, WM_TRAY_PAIR_PROMPT, 0, 0) };
    let _ = done.wait(65_000);
    accepted.load(core::sync::atomic::Ordering::Acquire)
}

pub fn destroy_tray_window() {
    let hwnd = {
        let mut g = TRAY_STATE.lock();
        let h = g.hwnd as HWND;
        g.hwnd = 0;
        h
    };
    if !hwnd.is_null() {
        let mut nid: NOTIFYICONDATAW = unsafe { core::mem::zeroed() };
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &nid);
            DestroyWindow(hwnd);
        }
    }
}

fn load_tray_icon(status: TrayStatus) -> windows_sys::Win32::UI::WindowsAndMessaging::HICON {
    let hinst = unsafe { GetModuleHandleW(ptr::null()) };
    let id = match status {
        TrayStatus::Disconnected => IDI_TRAY_GRAY,
        TrayStatus::ConnectedLocal => IDI_TRAY_GREEN,
        TrayStatus::ControllingRemote => IDI_TRAY_BLUE,
        TrayStatus::Error => IDI_TRAY_RED,
    };
    let h = unsafe {
        LoadImageW(
            hinst,
            make_int_resource(id),
            IMAGE_ICON,
            16,
            16,
            LR_DEFAULTCOLOR,
        )
    };
    if !h.is_null() {
        return h;
    }
    // Fallback for external hosts (e.g. Tauri v2) whose embedded main icon uses ID 32512
    let h_tauri = unsafe {
        LoadImageW(
            hinst,
            make_int_resource(32512),
            IMAGE_ICON,
            16,
            16,
            LR_DEFAULTCOLOR,
        )
    };
    if !h_tauri.is_null() {
        return h_tauri;
    }
    unsafe {
        LoadImageW(
            ptr::null_mut(),
            make_int_resource(32512),
            IMAGE_ICON,
            16,
            16,
            LR_DEFAULTCOLOR,
        )
    }
}

fn add_or_update_tray_icon(hwnd: HWND, status: TrayStatus, extra: &str, add: bool) {
    let mut nid: NOTIFYICONDATAW = unsafe { core::mem::zeroed() };
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY_ICON;
    nid.hIcon = load_tray_icon(status);

    let mut tip = String::from(match status {
        TrayStatus::Disconnected => i18n::tray_disconnected(),
        TrayStatus::ConnectedLocal => i18n::tray_local(),
        TrayStatus::ControllingRemote => i18n::tray_remote(),
        TrayStatus::Error => i18n::tray_error(),
    });
    if !extra.is_empty() {
        tip.push_str(" (");
        tip.push_str(extra);
        tip.push(')');
    }
    wstr::copy_wide_fixed(&mut nid.szTip, &tip);
    unsafe {
        Shell_NotifyIconW(if add { NIM_ADD } else { NIM_MODIFY }, &nid);
    }
}

fn show_tray_balloon_now(hwnd: HWND, title: &str, text: &str) {
    let mut nid: NOTIFYICONDATAW = unsafe { core::mem::zeroed() };
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_INFO;
    nid.dwInfoFlags = NIIF_INFO;
    wstr::copy_wide_fixed(&mut nid.szInfoTitle, title);
    wstr::copy_wide_fixed(&mut nid.szInfo, text);
    unsafe {
        Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

fn show_context_menu(hwnd: HWND, bridge: &Arc<dyn UiBridge>) {
    let hmenu = unsafe { CreatePopupMenu() };
    if hmenu.is_null() {
        return;
    }
    let add_item = |id: u32, text: &str, checked: bool| {
        let w = wstr::to_wide(text);
        let flags = MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED };
        unsafe { AppendMenuW(hmenu, flags, id as usize, w.as_ptr()) };
    };

    add_item(IDM_SETTINGS, i18n::menu_settings(), false);
    unsafe { AppendMenuW(hmenu, MF_SEPARATOR, 0, ptr::null()) };
    add_item(IDM_PAUSE, i18n::menu_pause(), bridge.is_paused());
    add_item(IDM_LOCK_LOCAL, i18n::menu_lock_local(), bridge.is_locked_local());
    unsafe { AppendMenuW(hmenu, MF_SEPARATOR, 0, ptr::null()) };
    add_item(IDM_DL_COPY, i18n::menu_dl_copy(), false);
    add_item(IDM_DL_FOLDER, i18n::menu_dl_folder(), false);
    unsafe { AppendMenuW(hmenu, MF_SEPARATOR, 0, ptr::null()) };
    add_item(IDM_TOGGLE_LANG, i18n::menu_lang_toggle(), false);
    add_item(IDM_RECONNECT, i18n::menu_reconnect(), false);
    add_item(IDM_OPEN_LOG, i18n::menu_open_log(), false);
    unsafe { AppendMenuW(hmenu, MF_SEPARATOR, 0, ptr::null()) };
    add_item(IDM_EXIT, i18n::menu_exit(), false);

    let mut pt = POINT { x: 0, y: 0 };
    unsafe {
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        TrackPopupMenu(
            hmenu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            0,
            hwnd,
            ptr::null(),
        );
        SendMessageW(hwnd, 0, 0, 0);
        DestroyMenu(hmenu);
    }
}

unsafe extern "system" fn tray_wndproc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let (wm_tb, wm_show) = {
        let g = TRAY_STATE.lock();
        (g.wm_taskbar_created, g.wm_show_settings)
    };
    if wm_tb != 0 && msg == wm_tb {
        let (st, extra) = {
            let g = TRAY_STATE.lock();
            (g.status, g.tip_extra.clone())
        };
        add_or_update_tray_icon(hwnd, st, &extra, true);
        return 0;
    }
    if wm_show != 0 && msg == wm_show {
        let bridge = TRAY_STATE.lock().bridge.clone();
        if let Some(b) = bridge {
            b.open_control_panel();
        }
        return 0;
    }

    match msg {
        WM_TRAY_ICON => {
            let ev = (lp & 0xFFFF) as u32;
            if ev == WM_RBUTTONUP {
                let bridge = TRAY_STATE.lock().bridge.clone();
                if let Some(b) = bridge {
                    show_context_menu(hwnd, &b);
                }
            } else if ev == WM_LBUTTONDBLCLK {
                let bridge = TRAY_STATE.lock().bridge.clone();
                if let Some(b) = bridge {
                    b.open_control_panel();
                }
            }
            return 0;
        }
        WM_TRAY_OPEN_SETTINGS => {
            let bridge = TRAY_STATE.lock().bridge.clone();
            if let Some(b) = bridge {
                b.open_control_panel();
            }
            return 0;
        }
        WM_TRAY_UPDATE_STATE => {
            let (st, extra) = {
                let g = TRAY_STATE.lock();
                (g.status, g.tip_extra.clone())
            };
            add_or_update_tray_icon(hwnd, st, &extra, false);
            return 0;
        }
        WM_TRAY_BALLOON => {
            let (title, text) = {
                let g = TRAY_STATE.lock();
                (g.balloon_title.clone(), g.balloon_text.clone())
            };
            let t = if title.is_empty() {
                String::from(i18n::app_title())
            } else {
                title
            };
            show_tray_balloon_now(hwnd, &t, &text);
            return 0;
        }
        WM_TRAY_PAIR_PROMPT => {
            let req = TRAY_STATE.lock().pair_req.take();
            if let Some(r) = req {
                let ok = show_pair_dialog(hwnd, r.sas_code, &r.remote_name);
                r.accepted.store(ok, core::sync::atomic::Ordering::Release);
                r.done.set();
            }
            return 0;
        }
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as u32;
            let bridge = TRAY_STATE.lock().bridge.clone();
            if let Some(b) = bridge {
                match id {
                    IDM_SETTINGS => b.open_control_panel(),
                    IDM_PAUSE => b.toggle_pause(),
                    IDM_LOCK_LOCAL => b.toggle_lock_local(),
                    IDM_DL_COPY => b.trigger_download_and_copy(hwnd),
                    IDM_DL_FOLDER => b.trigger_download_to_folder(hwnd),
                    IDM_TOGGLE_LANG => {
                        let next = if i18n::is_zh() {
                            Language::EnUs
                        } else {
                            Language::ZhCn
                        };
                        b.set_language(next);
                    }
                    IDM_RECONNECT => b.reconnect_now(),
                    IDM_OPEN_LOG => b.open_log(),
                    IDM_EXIT => {
                        b.on_shutdown();
                        unsafe { PostQuitMessage(0) };
                    }
                    _ => {}
                }
            }
            return 0;
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            let bridge = TRAY_STATE.lock().bridge.clone();
            if let Some(b) = bridge {
                b.on_display_change();
            }
            return 0;
        }
        WM_POWERBROADCAST => {
            let bridge = TRAY_STATE.lock().bridge.clone();
            if let Some(b) = bridge {
                if wp as u32 == PBT_APMSUSPEND {
                    b.on_power_suspend();
                } else if wp as u32 == PBT_APMRESUMEAUTOMATIC || wp as u32 == PBT_APMRESUMESUSPEND {
                    b.on_power_resume();
                }
            }
            return 1;
        }
        WM_DESTROY => {
            return 0;
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}
