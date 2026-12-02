use alloc::string::String;
use alloc::sync::Arc;
use core::fmt::Write as _;
use core::ptr;
use core::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{PBM_SETPOS, PBM_SETRANGE32};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateDialogParamW, DestroyWindow, GetDlgItem, GetWindowLongPtrW, GWLP_USERDATA, PostMessageW,
    SW_SHOW, SendMessageW, SetDlgItemTextW, SetWindowLongPtrW, SetWindowTextW, ShowWindow, WM_APP,
    WM_CLOSE, WM_COMMAND, WM_INITDIALOG,
};

use crate::files::recv::DownloadProgress;
use crate::sys::sync::SrwLock;
use crate::sys::wstr;
use crate::ui::i18n;
use crate::ui::res_ids::{
    IDC_PROG_BAR, IDC_PROG_CANCEL, IDC_PROG_FILE, IDC_PROG_SPEED, IDD_PROGRESS,
    apply_win11_window_style, make_int_resource,
};

const WM_PROG_UPDATE: u32 = WM_APP + 60;
const WM_PROG_CLOSE: u32 = WM_APP + 61;

struct ProgShared {
    cancelled: Arc<AtomicBool>,
    latest: SrwLock<Option<DownloadProgress>>,
}

pub struct ProgressDialog {
    hwnd: usize,
    shared: Arc<ProgShared>,
}

unsafe impl Send for ProgressDialog {}
unsafe impl Sync for ProgressDialog {}

impl ProgressDialog {
    pub fn create(owner: HWND, cancelled: Arc<AtomicBool>) -> Option<Self> {
        let shared = Arc::new(ProgShared {
            cancelled,
            latest: SrwLock::new(None),
        });
        let raw_arc = Arc::into_raw(shared.clone());
        let hinst = unsafe { GetModuleHandleW(ptr::null()) };
        let hwnd = unsafe {
            CreateDialogParamW(
                hinst,
                make_int_resource(IDD_PROGRESS),
                owner,
                Some(prog_dlg_proc),
                raw_arc as LPARAM,
            )
        };
        if hwnd.is_null() {
            unsafe { drop(Arc::from_raw(raw_arc)) };
            return None;
        }
        unsafe { ShowWindow(hwnd, SW_SHOW) };
        Some(Self {
            hwnd: hwnd as usize,
            shared,
        })
    }

    pub fn update(&self, p: DownloadProgress) {
        *self.shared.latest.lock() = Some(p);
        unsafe { PostMessageW(self.hwnd as HWND, WM_PROG_UPDATE, 0, 0) };
    }

    pub fn close(&self) {
        unsafe { PostMessageW(self.hwnd as HWND, WM_PROG_CLOSE, 0, 0) };
    }
}

unsafe extern "system" fn prog_dlg_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> isize {
    match msg {
        WM_INITDIALOG => {
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, lp) };
            apply_win11_window_style(hwnd);
            let wtitle = wstr::to_wide(i18n::prog_title());
            let wprep = wstr::to_wide(i18n::prog_preparing());
            let wcancel = wstr::to_wide(i18n::prog_cancel());
            unsafe {
                SetWindowTextW(hwnd, wtitle.as_ptr());
                SetDlgItemTextW(hwnd, IDC_PROG_FILE, wprep.as_ptr());
                SetDlgItemTextW(hwnd, IDC_PROG_CANCEL, wcancel.as_ptr());
            }
            let bar = unsafe { GetDlgItem(hwnd, IDC_PROG_BAR) };
            unsafe { SendMessageW(bar, PBM_SETRANGE32, 0, 1000) };
            return 1;
        }
        WM_PROG_UPDATE => {
            let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
            if p != 0 {
                let sh = unsafe { &*(p as *const ProgShared) };
                let prog = sh.latest.lock().take();
                if let Some(prog) = prog {
                    let wf = wstr::to_wide(&prog.current_file);
                    unsafe { SetDlgItemTextW(hwnd, IDC_PROG_FILE, wf.as_ptr()) };

                    let pct = if prog.bytes_total > 0 {
                        crate::sys::win::mul_div_u64(prog.bytes_done, 1000, prog.bytes_total)
                            .min(1000) as usize
                    } else {
                        1000
                    };
                    let bar = unsafe { GetDlgItem(hwnd, IDC_PROG_BAR) };
                    unsafe { SendMessageW(bar, PBM_SETPOS, pct, 0) };

                    let mb_s_10 = crate::sys::win::mul_div_u64(prog.speed_bps, 10, 1024 * 1024);
                    let done_10 = crate::sys::win::mul_div_u64(prog.bytes_done, 10, 1024 * 1024);
                    let tot_10 = crate::sys::win::mul_div_u64(prog.bytes_total, 10, 1024 * 1024);
                    let mut txt = String::new();
                    let _ = write!(
                        txt,
                        "{}.{} / {}.{} MB ({}.{} MB/s)",
                        done_10 / 10,
                        done_10 % 10,
                        tot_10 / 10,
                        tot_10 % 10,
                        mb_s_10 / 10,
                        mb_s_10 % 10
                    );
                    let wt = wstr::to_wide(&txt);
                    unsafe { SetDlgItemTextW(hwnd, IDC_PROG_SPEED, wt.as_ptr()) };
                }
            }
            return 1;
        }
        WM_PROG_CLOSE => {
            let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
            if p != 0 {
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Arc::from_raw(p as *const ProgShared));
                }
            }
            unsafe { DestroyWindow(hwnd) };
            return 1;
        }
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            if id == IDC_PROG_CANCEL || id == 2 {
                let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
                if p != 0 {
                    let sh = unsafe { &*(p as *const ProgShared) };
                    sh.cancelled.store(true, Ordering::Release);
                }
                return 1;
            }
        }
        WM_CLOSE => {
            let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
            if p != 0 {
                let sh = unsafe { &*(p as *const ProgShared) };
                sh.cancelled.store(true, Ordering::Release);
            }
            return 1;
        }
        _ => {}
    }
    0
}
