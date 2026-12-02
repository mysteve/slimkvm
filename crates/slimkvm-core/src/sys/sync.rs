use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::ptr;
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    AcquireSRWLockExclusive, CONDITION_VARIABLE, CreateEventW, CreateMutexW,
    ReleaseSRWLockExclusive, ResetEvent, SRWLOCK, SRWLOCK_INIT, SetEvent,
    SleepConditionVariableSRW, WaitForSingleObject, WakeAllConditionVariable,
    WakeConditionVariable, CONDITION_VARIABLE_INIT,
};

use crate::sys::wstr;

/// Lightweight non-recursive mutex backed by Win32 SRWLOCK (1 pointer size, zero heap alloc).
pub struct SrwLock<T> {
    lock: UnsafeCell<SRWLOCK>,
    data: UnsafeCell<T>,
}

unsafe impl<T: Send> Sync for SrwLock<T> {}
unsafe impl<T: Send> Send for SrwLock<T> {}

impl<T> SrwLock<T> {
    pub const fn new(val: T) -> Self {
        Self {
            lock: UnsafeCell::new(SRWLOCK_INIT),
            data: UnsafeCell::new(val),
        }
    }

    pub fn lock(&self) -> SrwGuard<'_, T> {
        unsafe { AcquireSRWLockExclusive(self.lock.get()) };
        SrwGuard { owner: self }
    }
}

pub struct SrwGuard<'a, T> {
    owner: &'a SrwLock<T>,
}

impl<T> Deref for SrwGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.owner.data.get() }
    }
}

impl<T> DerefMut for SrwGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.owner.data.get() }
    }
}

impl<T> Drop for SrwGuard<'_, T> {
    fn drop(&mut self) {
        unsafe { ReleaseSRWLockExclusive(self.owner.lock.get()) };
    }
}

/// Condition variable paired with `SrwLock`.
pub struct CondVar {
    cv: UnsafeCell<CONDITION_VARIABLE>,
}

unsafe impl Sync for CondVar {}
unsafe impl Send for CondVar {}

impl CondVar {
    pub const fn new() -> Self {
        Self {
            cv: UnsafeCell::new(CONDITION_VARIABLE_INIT),
        }
    }

    /// Wait with timeout in milliseconds (`u32::MAX` for infinite). Returns true if signaled before timeout.
    pub fn wait_timeout<T>(&self, guard: &mut SrwGuard<'_, T>, timeout_ms: u32) -> bool {
        unsafe {
            SleepConditionVariableSRW(self.cv.get(), guard.owner.lock.get(), timeout_ms, 0) != 0
        }
    }

    pub fn notify_one(&self) {
        unsafe { WakeConditionVariable(self.cv.get()) };
    }

    pub fn notify_all(&self) {
        unsafe { WakeAllConditionVariable(self.cv.get()) };
    }
}

/// Win32 Event object (manual-reset or auto-reset).
pub struct Event {
    handle: HANDLE,
}

unsafe impl Send for Event {}
unsafe impl Sync for Event {}

impl Event {
    pub fn new(manual_reset: bool, initial_state: bool) -> Option<Self> {
        let h = unsafe {
            CreateEventW(
                ptr::null(),
                if manual_reset { 1 } else { 0 },
                if initial_state { 1 } else { 0 },
                ptr::null(),
            )
        };
        if h.is_null() {
            None
        } else {
            Some(Self { handle: h })
        }
    }

    pub fn set(&self) {
        unsafe { SetEvent(self.handle) };
    }

    pub fn reset(&self) {
        unsafe { ResetEvent(self.handle) };
    }

    pub fn wait(&self, timeout_ms: u32) -> bool {
        unsafe { WaitForSingleObject(self.handle, timeout_ms) == WAIT_OBJECT_0 }
    }

    pub fn raw(&self) -> HANDLE {
        self.handle
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { CloseHandle(self.handle) };
        }
    }
}

/// Named Win32 Mutex for single-instance enforcement.
pub struct NamedMutex {
    handle: HANDLE,
}

unsafe impl Send for NamedMutex {}
unsafe impl Sync for NamedMutex {}

impl NamedMutex {
    /// Returns `(Some(mutex), already_exists)`.
    pub fn create(name: &str) -> (Option<Self>, bool) {
        let w = wstr::to_wide(name);
        let h = unsafe { CreateMutexW(ptr::null(), 0, w.as_ptr()) };
        if h.is_null() {
            return (None, false);
        }
        let exists = unsafe { GetLastError() == ERROR_ALREADY_EXISTS };
        (Some(Self { handle: h }), exists)
    }
}

impl Drop for NamedMutex {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { CloseHandle(self.handle) };
        }
    }
}
