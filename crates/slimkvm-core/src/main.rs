#![no_std]
#![no_main]

extern crate alloc;

mod rt;

use core::mem::size_of;
use core::ptr;
use windows_sys::Win32::System::Ole::{OleInitialize, OleSetClipboard, OleUninitialize};
use windows_sys::Win32::System::Threading::ExitProcess;
use windows_sys::Win32::UI::Controls::{
    ICC_PROGRESS_CLASS, ICC_STANDARD_CLASSES, ICC_TAB_CLASSES, INITCOMMONCONTROLSEX,
    InitCommonControlsEx,
};

use slimkvm::sys::net::wsa_init;
use slimkvm::sys::sync::NamedMutex;
use slimkvm::ui::tray::notify_existing_instance;

#[unsafe(no_mangle)]
pub extern "C" fn mainCRTStartup() -> ! {
    // Enforce single instance (Section 11)
    let (_guard, already_exists) = NamedMutex::create("Local\\SlimKVM");
    if already_exists {
        notify_existing_instance();
        unsafe { ExitProcess(0) };
    }

    // Initialize Common Controls v6, Winsock2, and OLE STA (required for OleSetClipboard)
    let icc = INITCOMMONCONTROLSEX {
        dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_TAB_CLASSES | ICC_PROGRESS_CLASS | ICC_STANDARD_CLASSES,
    };
    unsafe {
        InitCommonControlsEx(&icc);
    }
    wsa_init();
    let ole_ok = unsafe { OleInitialize(ptr::null()) } >= 0;

    slimkvm::app::run();

    if ole_ok {
        unsafe {
            let _ = OleSetClipboard(ptr::null_mut());
            OleUninitialize();
        }
    }
    unsafe { ExitProcess(0) }
}
