use alloc::string::String;
use core::fmt::Write as _;
use core::ptr;
use windows_sys::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{CreateFontW, DeleteObject, FW_BOLD, HFONT};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DialogBoxParamW, EndDialog, GetDlgItem, GetWindowLongPtrW, GWLP_USERDATA, IDYES, KillTimer,
    MB_ICONQUESTION, MB_TOPMOST, MB_YESNO, MessageBoxW, SendMessageW, SetDlgItemTextW,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowTextW, WM_CLOSE, WM_COMMAND,
    WM_DESTROY, WM_INITDIALOG, WM_SETFONT, WM_TIMER,
};

use crate::sys::wstr;
use crate::ui::i18n;
use crate::ui::res_ids::{
    IDC_PAIR_CODE, IDC_PAIR_CONFIRM, IDC_PAIR_DESC, IDC_PAIR_REJECT, IDC_PAIR_TIMER, IDD_PAIR,
    apply_win11_window_style, make_int_resource,
};

const IDT_PAIR_COUNTDOWN: usize = 1;

struct PairDialogCtx {
    sas_code: u32,
    remote_name: String,
    remaining_sec: i32,
    big_font: HFONT,
}

/// Show modal 6-digit SAS pairing dialog on the UI thread (60-second timeout, live bilingual).
pub fn show_pair_dialog(owner: HWND, sas_code: u32, remote_name: &str) -> bool {
    let mut ctx = PairDialogCtx {
        sas_code,
        remote_name: String::from(remote_name),
        remaining_sec: 60,
        big_font: ptr::null_mut(),
    };
    let hinst = unsafe { GetModuleHandleW(ptr::null()) };
    let res = unsafe {
        DialogBoxParamW(
            hinst,
            make_int_resource(IDD_PAIR),
            owner,
            Some(pair_dlg_proc),
            &mut ctx as *mut PairDialogCtx as LPARAM,
        )
    };
    if res == -1 {
        // Fallback when running inside an external host binary (e.g. Tauri v2) without IDD_PAIR resource
        let hi = sas_code / 1000;
        let lo = sas_code % 1000;
        let mut msg = String::new();
        let _ = write!(msg, "[{}] {}\n\n{:03} {:03}", remote_name, i18n::pair_desc_prefix(), hi, lo);
        let wmsg = wstr::to_wide(&msg);
        let wtitle = wstr::to_wide(i18n::pair_title());
        return unsafe {
            MessageBoxW(owner, wmsg.as_ptr(), wtitle.as_ptr(), MB_YESNO | MB_ICONQUESTION | MB_TOPMOST)
        } == IDYES;
    }
    res == 1
}

unsafe extern "system" fn pair_dlg_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> isize {
    match msg {
        WM_INITDIALOG => {
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, lp) };
            apply_win11_window_style(hwnd);
            let ctx = unsafe { &mut *(lp as *mut PairDialogCtx) };

            let wtitle = wstr::to_wide(i18n::pair_title());
            let wconfirm = wstr::to_wide(i18n::pair_btn_confirm());
            let wreject = wstr::to_wide(i18n::pair_btn_reject());
            unsafe {
                SetWindowTextW(hwnd, wtitle.as_ptr());
                SetDlgItemTextW(hwnd, IDC_PAIR_CONFIRM, wconfirm.as_ptr());
                SetDlgItemTextW(hwnd, IDC_PAIR_REJECT, wreject.as_ptr());
            }

            let mut desc = String::new();
            let _ = write!(desc, "[{}] {}", ctx.remote_name, i18n::pair_desc_prefix());
            let wdesc = wstr::to_wide(&desc);
            unsafe { SetDlgItemTextW(hwnd, IDC_PAIR_DESC, wdesc.as_ptr()) };

            let hi = ctx.sas_code / 1000;
            let lo = ctx.sas_code % 1000;
            let mut code_str = String::new();
            let _ = write!(code_str, "{:03} {:03}", hi, lo);
            let wcode = wstr::to_wide(&code_str);
            unsafe { SetDlgItemTextW(hwnd, IDC_PAIR_CODE, wcode.as_ptr()) };

            let face = wstr::to_wide("Segoe UI");
            let font = unsafe {
                CreateFontW(
                    36,
                    0,
                    0,
                    0,
                    FW_BOLD as i32,
                    0,
                    0,
                    0,
                    1,
                    0,
                    0,
                    5,
                    0,
                    face.as_ptr(),
                )
            };
            if !font.is_null() {
                ctx.big_font = font;
                let hctrl = unsafe { GetDlgItem(hwnd, IDC_PAIR_CODE) };
                unsafe { SendMessageW(hctrl, WM_SETFONT, font as usize, 1) };
            }

            update_timer_label(hwnd, ctx.remaining_sec);
            unsafe {
                SetTimer(hwnd, IDT_PAIR_COUNTDOWN, 1000, None);
                SetForegroundWindow(hwnd);
            }
            return 1;
        }
        WM_TIMER if wp == IDT_PAIR_COUNTDOWN => {
            let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
            if p != 0 {
                let ctx = unsafe { &mut *(p as *mut PairDialogCtx) };
                ctx.remaining_sec -= 1;
                if ctx.remaining_sec <= 0 {
                    unsafe {
                        KillTimer(hwnd, IDT_PAIR_COUNTDOWN);
                        EndDialog(hwnd, 0);
                    }
                    return 1;
                }
                update_timer_label(hwnd, ctx.remaining_sec);
            }
            return 1;
        }
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            if id == IDC_PAIR_CONFIRM {
                unsafe {
                    KillTimer(hwnd, IDT_PAIR_COUNTDOWN);
                    EndDialog(hwnd, 1);
                }
                return 1;
            } else if id == IDC_PAIR_REJECT || id == 2 {
                unsafe {
                    KillTimer(hwnd, IDT_PAIR_COUNTDOWN);
                    EndDialog(hwnd, 0);
                }
                return 1;
            }
        }
        WM_CLOSE => {
            unsafe {
                KillTimer(hwnd, IDT_PAIR_COUNTDOWN);
                EndDialog(hwnd, 0);
            }
            return 1;
        }
        WM_DESTROY => {
            let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
            if p != 0 {
                let ctx = unsafe { &mut *(p as *mut PairDialogCtx) };
                if !ctx.big_font.is_null() {
                    unsafe { DeleteObject(ctx.big_font) };
                    ctx.big_font = ptr::null_mut();
                }
            }
        }
        _ => {}
    }
    0
}

fn update_timer_label(hwnd: HWND, secs: i32) {
    let mut s = String::new();
    let _ = write!(s, "{}{}", secs, i18n::pair_remaining_suffix());
    let w = wstr::to_wide(&s);
    unsafe { SetDlgItemTextW(hwnd, IDC_PAIR_TIMER, w.as_ptr()) };
}
