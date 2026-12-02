use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::ptr;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, FILETIME, GENERIC_READ, GENERIC_WRITE, GetLastError,
    HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_ALWAYS, CreateDirectoryW, CreateFileW, DeleteFileW, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_NORMAL, FILE_BEGIN, FILE_FLAG_SEQUENTIAL_SCAN, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FIND_FIRST_EX_LARGE_FETCH, FindClose, FindExInfoBasic,
    FindExSearchNameMatch, FindFirstFileExW, FindNextFileW, GetFileAttributesW, GetFileSizeEx,
    INVALID_FILE_ATTRIBUTES, OPEN_EXISTING, ReadFile, RemoveDirectoryW, SetFilePointerEx,
    SetFileTime, WIN32_FIND_DATAW, WriteFile,
};
use windows_sys::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW,
    SHFileOperationW,
};

use crate::sys::wstr;

pub fn path_exists(path: &str) -> bool {
    let w = wstr::to_long_path_wide(path);
    unsafe { GetFileAttributesW(w.as_ptr()) != INVALID_FILE_ATTRIBUTES }
}

pub fn is_dir(path: &str) -> bool {
    let w = wstr::to_long_path_wide(path);
    let attr = unsafe { GetFileAttributesW(w.as_ptr()) };
    attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_DIRECTORY) != 0
}

pub fn ensure_dir_all(path: &str) -> bool {
    let norm: String = path.chars().map(|c| if c == '/' { '\\' } else { c }).collect();
    if norm.is_empty() {
        return false;
    }
    let bytes = norm.as_bytes();
    // Skip drive prefix like "C:\" or UNC prefix "\\server\share\"
    let mut start = 0usize;
    if norm.starts_with(r"\\?\") {
        start = 4;
    }
    if bytes.len() >= start + 3 && bytes[start + 1] == b':' && bytes[start + 2] == b'\\' {
        start += 3;
    }
    let mut cur = start;
    while cur <= bytes.len() {
        if cur == bytes.len() || bytes[cur] == b'\\' {
            let sub = &norm[..cur];
            if !sub.is_empty() && !sub.ends_with(':') {
                let w = wstr::to_long_path_wide(sub);
                let ok = unsafe { CreateDirectoryW(w.as_ptr(), ptr::null()) };
                if ok == 0 {
                    let err = unsafe { GetLastError() };
                    if err != ERROR_ALREADY_EXISTS && !is_dir(sub) {
                        return false;
                    }
                }
            }
        }
        cur += 1;
    }
    true
}

pub struct File {
    handle: HANDLE,
}

unsafe impl Send for File {}

impl File {
    pub fn open_read(path: &str) -> Option<Self> {
        let w = wstr::to_long_path_wide(path);
        let h = unsafe {
            CreateFileW(
                w.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_SEQUENTIAL_SCAN,
                ptr::null_mut(),
            )
        };
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Self { handle: h })
        }
    }

    pub fn create_write(path: &str) -> Option<Self> {
        if let Some(pos) = path.rfind(['\\', '/']) {
            let parent = &path[..pos];
            if !parent.is_empty() && !parent.ends_with(':') {
                ensure_dir_all(parent);
            }
        }
        let w = wstr::to_long_path_wide(path);
        let h = unsafe {
            CreateFileW(
                w.as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_READ,
                ptr::null(),
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                ptr::null_mut(),
            )
        };
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Self { handle: h })
        }
    }

    pub fn size(&self) -> u64 {
        let mut sz: i64 = 0;
        if unsafe { GetFileSizeEx(self.handle, &mut sz) } != 0 && sz >= 0 {
            sz as u64
        } else {
            0
        }
    }

    pub fn read_at(&self, offset: u64, buf: &mut [u8]) -> Option<usize> {
        let mut new_pos: i64 = 0;
        if unsafe { SetFilePointerEx(self.handle, offset as i64, &mut new_pos, FILE_BEGIN) } == 0 {
            return None;
        }
        let mut total = 0usize;
        while total < buf.len() {
            let mut got: u32 = 0;
            let want = (buf.len() - total).min(u32::MAX as usize) as u32;
            let ok = unsafe {
                ReadFile(
                    self.handle,
                    buf[total..].as_mut_ptr(),
                    want,
                    &mut got,
                    ptr::null_mut(),
                )
            };
            if ok == 0 {
                return None;
            }
            if got == 0 {
                break;
            }
            total += got as usize;
        }
        Some(total)
    }

    pub fn write_all(&self, data: &[u8]) -> bool {
        let mut off = 0usize;
        while off < data.len() {
            let mut written: u32 = 0;
            let chunk = (data.len() - off).min(u32::MAX as usize) as u32;
            let ok = unsafe {
                WriteFile(
                    self.handle,
                    data[off..].as_ptr(),
                    chunk,
                    &mut written,
                    ptr::null_mut(),
                )
            };
            if ok == 0 || written == 0 {
                return false;
            }
            off += written as usize;
        }
        true
    }

    pub fn set_mtime(&self, mtime_100ns: u64) {
        if mtime_100ns == 0 {
            return;
        }
        let ft = FILETIME {
            dwLowDateTime: mtime_100ns as u32,
            dwHighDateTime: (mtime_100ns >> 32) as u32,
        };
        unsafe { SetFileTime(self.handle, ptr::null(), ptr::null(), &ft) };
    }
}

impl Drop for File {
    fn drop(&mut self) {
        if !self.handle.is_null() && self.handle != INVALID_HANDLE_VALUE {
            unsafe { CloseHandle(self.handle) };
        }
    }
}

pub fn read_file_all(path: &str) -> Option<Vec<u8>> {
    let f = File::open_read(path)?;
    let sz = f.size();
    if sz > 256 * 1024 * 1024 {
        return None;
    }
    let mut buf = vec![0u8; sz as usize];
    let n = f.read_at(0, &mut buf)?;
    buf.truncate(n);
    Some(buf)
}

pub fn write_file_all(path: &str, data: &[u8]) -> bool {
    match File::create_write(path) {
        Some(f) => f.write_all(data),
        None => false,
    }
}

pub struct WalkEntry {
    pub abs_path: String,
    pub rel_path: String,
    pub size: u64,
    pub attrs: u32,
    pub mtime: u64,
    pub is_dir: bool,
}

/// Recursively walk a directory using `FindFirstFileExW` + `FIND_FIRST_EX_LARGE_FETCH`.
pub fn walk_dir_recursive(abs_root: &str, rel_prefix: &str, out: &mut Vec<WalkEntry>) {
    let mut pattern = String::from(abs_root);
    if !pattern.ends_with('\\') {
        pattern.push('\\');
    }
    pattern.push('*');
    let wpat = wstr::to_long_path_wide(&pattern);

    let mut data: WIN32_FIND_DATAW = unsafe { core::mem::zeroed() };
    let h = unsafe {
        FindFirstFileExW(
            wpat.as_ptr(),
            FindExInfoBasic,
            &mut data as *mut _ as *mut core::ffi::c_void,
            FindExSearchNameMatch,
            ptr::null(),
            FIND_FIRST_EX_LARGE_FETCH,
        )
    };
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        return;
    }

    loop {
        let name = wstr::from_wide(&data.cFileName);
        if name != "." && name != ".." {
            let mut abs_child = String::from(abs_root);
            if !abs_child.ends_with('\\') {
                abs_child.push('\\');
            }
            abs_child.push_str(&name);

            let mut rel_child = String::from(rel_prefix);
            if !rel_child.is_empty() {
                rel_child.push('\\');
            }
            rel_child.push_str(&name);

            let attrs = data.dwFileAttributes;
            let is_dir_entry = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
            let size = if is_dir_entry {
                0
            } else {
                ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64)
            };
            let mtime = ((data.ftLastWriteTime.dwHighDateTime as u64) << 32)
                | (data.ftLastWriteTime.dwLowDateTime as u64);

            out.push(WalkEntry {
                abs_path: abs_child.clone(),
                rel_path: rel_child.clone(),
                size,
                attrs,
                mtime,
                is_dir: is_dir_entry,
            });

            if is_dir_entry {
                walk_dir_recursive(&abs_child, &rel_child, out);
            }
        }
        if unsafe { FindNextFileW(h, &mut data) } == 0 {
            break;
        }
    }
    unsafe { FindClose(h) };
}

pub fn stat_single(path: &str) -> Option<(u64, u32, u64, bool)> {
    let w = wstr::to_long_path_wide(path);
    let mut data: WIN32_FIND_DATAW = unsafe { core::mem::zeroed() };
    let h = unsafe {
        FindFirstFileExW(
            w.as_ptr(),
            FindExInfoBasic,
            &mut data as *mut _ as *mut core::ffi::c_void,
            FindExSearchNameMatch,
            ptr::null(),
            0,
        )
    };
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        return None;
    }
    unsafe { FindClose(h) };
    let attrs = data.dwFileAttributes;
    let is_dir_entry = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
    let size = if is_dir_entry {
        0
    } else {
        ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64)
    };
    let mtime = ((data.ftLastWriteTime.dwHighDateTime as u64) << 32)
        | (data.ftLastWriteTime.dwLowDateTime as u64);
    Some((size, attrs, mtime, is_dir_entry))
}

pub fn dir_size_bytes(dir: &str) -> u64 {
    if !is_dir(dir) {
        return 0;
    }
    let mut entries = Vec::new();
    walk_dir_recursive(dir, "", &mut entries);
    entries.iter().map(|e| e.size).sum()
}

pub fn remove_dir_contents(dir: &str) {
    if !is_dir(dir) {
        return;
    }
    let mut entries = Vec::new();
    walk_dir_recursive(dir, "", &mut entries);
    // Delete files first, then directories deepest-first.
    for e in entries.iter().rev() {
        let w = wstr::to_long_path_wide(&e.abs_path);
        if e.is_dir {
            unsafe { RemoveDirectoryW(w.as_ptr()) };
        } else {
            unsafe { DeleteFileW(w.as_ptr()) };
        }
    }
}

pub fn delete_file(path: &str) -> bool {
    let w = wstr::to_long_path_wide(path);
    unsafe { DeleteFileW(w.as_ptr()) != 0 }
}

pub fn move_to_recycle_bin(path: &str) -> bool {
    let mut w: Vec<u16> = path.encode_utf16().collect();
    w.push(0);
    w.push(0); // Double-NUL terminated for SHFileOperationW
    let mut op: SHFILEOPSTRUCTW = unsafe { core::mem::zeroed() };
    op.wFunc = FO_DELETE;
    op.pFrom = w.as_ptr();
    op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT) as u16;
    unsafe { SHFileOperationW(&mut op) == 0 }
}
