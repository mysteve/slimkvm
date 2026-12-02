use alloc::boxed::Box;
use core::ffi::c_void;
use core::ptr;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    CreateThread, GetCurrentThreadId, INFINITE, Sleep, WaitForSingleObject,
};

pub struct ThreadHandle {
    handle: HANDLE,
    id: u32,
}

unsafe impl Send for ThreadHandle {}

impl ThreadHandle {
    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn join(mut self) -> bool {
        if self.handle.is_null() {
            return false;
        }
        let ok = unsafe { WaitForSingleObject(self.handle, INFINITE) == WAIT_OBJECT_0 };
        unsafe { CloseHandle(self.handle) };
        self.handle = ptr::null_mut();
        ok
    }

    pub fn detach(mut self) {
        if !self.handle.is_null() {
            unsafe { CloseHandle(self.handle) };
            self.handle = ptr::null_mut();
        }
    }
}

impl Drop for ThreadHandle {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { CloseHandle(self.handle) };
        }
    }
}

pub fn spawn<F>(f: F) -> Result<ThreadHandle, u32>
where
    F: FnOnce() + Send + 'static,
{
    unsafe extern "system" fn trampoline<F: FnOnce()>(param: *mut c_void) -> u32 {
        let f = unsafe { Box::from_raw(param as *mut F) };
        f();
        0
    }

    let boxed = Box::new(f);
    let raw = Box::into_raw(boxed) as *mut c_void;
    let mut tid: u32 = 0;
    let handle = unsafe { CreateThread(ptr::null(), 0, Some(trampoline::<F>), raw, 0, &mut tid) };
    if handle.is_null() {
        let err = unsafe { GetLastError() };
        unsafe {
            let _ = Box::from_raw(raw as *mut F);
        }
        Err(err)
    } else {
        Ok(ThreadHandle { handle, id: tid })
    }
}

pub fn sleep_ms(ms: u32) {
    unsafe { Sleep(ms) };
}

pub fn current_thread_id() -> u32 {
    unsafe { GetCurrentThreadId() }
}
