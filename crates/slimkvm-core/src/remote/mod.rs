pub mod capture;
pub mod h264;
pub mod privacy;

use core::ffi::c_void;
use core::ptr;
use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use crate::sys::wstr;

#[repr(C)]
pub(crate) struct ComObj {
    pub vtbl: *const *const c_void,
}

pub(crate) struct ComPtr(pub *mut c_void);

unsafe impl Send for ComPtr {}

impl Drop for ComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { com_release(self.0) };
            self.0 = ptr::null_mut();
        }
    }
}

#[inline]
pub(crate) unsafe fn com_release(p: *mut c_void) {
    if !p.is_null() {
        unsafe {
            let vtbl = (*(p as *const ComObj)).vtbl;
            let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                core::mem::transmute(*vtbl.add(2));
            release(p);
        }
    }
}

pub(crate) unsafe fn com_qi(p: *mut c_void, iid: &windows_sys::core::GUID) -> Option<ComPtr> {
    if p.is_null() {
        return None;
    }
    let mut out: *mut c_void = ptr::null_mut();
    let hr = unsafe {
        let vtbl = (*(p as *const ComObj)).vtbl;
        let qi: unsafe extern "system" fn(
            *mut c_void,
            *const windows_sys::core::GUID,
            *mut *mut c_void,
        ) -> i32 = core::mem::transmute(*vtbl.add(0));
        qi(p, iid, &mut out)
    };
    if hr >= 0 && !out.is_null() {
        Some(ComPtr(out))
    } else {
        None
    }
}

pub(crate) fn load_dll(name: &str) -> HMODULE {
    let w = wstr::to_wide(name);
    unsafe { LoadLibraryW(w.as_ptr()) }
}

pub(crate) unsafe fn get_proc(dll: HMODULE, name_nul: &[u8]) -> Option<*const c_void> {
    if dll.is_null() {
        return None;
    }
    let f = unsafe { GetProcAddress(dll, name_nul.as_ptr())? };
    Some(f as *const c_void)
}
