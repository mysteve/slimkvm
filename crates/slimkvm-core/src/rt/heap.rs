use core::alloc::{GlobalAlloc, Layout};
use core::ptr;
use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapAlloc, HeapFree, HeapReAlloc};

const HEAP_DEFAULT_ALIGN: usize = 16;

pub struct WinHeapAllocator;

unsafe impl GlobalAlloc for WinHeapAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let heap = unsafe { GetProcessHeap() };
        let size = layout.size().max(1);
        let align = layout.align();
        if align <= HEAP_DEFAULT_ALIGN {
            unsafe { HeapAlloc(heap, 0, size) as *mut u8 }
        } else {
            let total = match size
                .checked_add(align)
                .and_then(|v| v.checked_add(core::mem::size_of::<usize>()))
            {
                Some(t) => t,
                None => return ptr::null_mut(),
            };
            let raw = unsafe { HeapAlloc(heap, 0, total) as *mut u8 };
            if raw.is_null() {
                return ptr::null_mut();
            }
            let base = raw as usize + core::mem::size_of::<usize>();
            let aligned = (base + (align - 1)) & !(align - 1);
            unsafe {
                *((aligned - core::mem::size_of::<usize>()) as *mut usize) = raw as usize;
            }
            aligned as *mut u8
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ptr.is_null() {
            return;
        }
        let heap = unsafe { GetProcessHeap() };
        if layout.align() <= HEAP_DEFAULT_ALIGN {
            unsafe {
                HeapFree(heap, 0, ptr as *const core::ffi::c_void);
            }
        } else {
            let raw = unsafe { *((ptr as usize - core::mem::size_of::<usize>()) as *const usize) };
            unsafe {
                HeapFree(heap, 0, raw as *const core::ffi::c_void);
            }
        }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let size = new_size.max(1);
        if layout.align() <= HEAP_DEFAULT_ALIGN {
            let heap = unsafe { GetProcessHeap() };
            unsafe { HeapReAlloc(heap, 0, ptr as *const core::ffi::c_void, size) as *mut u8 }
        } else {
            let new_layout = match Layout::from_size_align(size, layout.align()) {
                Ok(l) => l,
                Err(_) => return ptr::null_mut(),
            };
            let new_ptr = unsafe { self.alloc(new_layout) };
            if !new_ptr.is_null() {
                let copy_len = layout.size().min(size);
                unsafe {
                    ptr::copy_nonoverlapping(ptr, new_ptr, copy_len);
                    self.dealloc(ptr, layout);
                }
            }
            new_ptr
        }
    }
}

#[global_allocator]
static ALLOCATOR: WinHeapAllocator = WinHeapAllocator;
