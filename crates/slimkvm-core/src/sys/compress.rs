use alloc::vec;
use alloc::vec::Vec;
use core::ptr;
use windows_sys::Win32::Storage::Compression::{
    COMPRESS_ALGORITHM_XPRESS_HUFF, CloseCompressor, CloseDecompressor, Compress,
    CreateCompressor, CreateDecompressor, Decompress,
};

/// Compress bytes using Windows Compression API (cabinet.dll, XPRESS_HUFF).
pub fn compress_xpress_huff(input: &[u8]) -> Option<Vec<u8>> {
    if input.is_empty() {
        return Some(Vec::new());
    }
    let mut handle: *mut core::ffi::c_void = ptr::null_mut();
    if unsafe { CreateCompressor(COMPRESS_ALGORITHM_XPRESS_HUFF, ptr::null(), &mut handle) } == 0 {
        return None;
    }
    let mut needed: usize = 0;
    unsafe {
        Compress(
            handle,
            input.as_ptr() as *const core::ffi::c_void,
            input.len(),
            ptr::null_mut(),
            0,
            &mut needed,
        );
    }
    if needed == 0 {
        unsafe { CloseCompressor(handle) };
        return None;
    }
    let mut out = vec![0u8; needed];
    let mut actual: usize = 0;
    let ok = unsafe {
        Compress(
            handle,
            input.as_ptr() as *const core::ffi::c_void,
            input.len(),
            out.as_mut_ptr() as *mut core::ffi::c_void,
            out.len(),
            &mut actual,
        )
    };
    unsafe { CloseCompressor(handle) };
    if ok == 0 {
        return None;
    }
    out.truncate(actual);
    Some(out)
}

/// Decompress XPRESS_HUFF payload with a hard maximum size limit to guard against zip bombs.
pub fn decompress_xpress_huff(input: &[u8], max_out: usize) -> Option<Vec<u8>> {
    if input.is_empty() {
        return Some(Vec::new());
    }
    let mut handle: *mut core::ffi::c_void = ptr::null_mut();
    if unsafe { CreateDecompressor(COMPRESS_ALGORITHM_XPRESS_HUFF, ptr::null(), &mut handle) } == 0
    {
        return None;
    }
    let mut needed: usize = 0;
    unsafe {
        Decompress(
            handle,
            input.as_ptr() as *const core::ffi::c_void,
            input.len(),
            ptr::null_mut(),
            0,
            &mut needed,
        );
    }
    if needed == 0 || needed > max_out {
        unsafe { CloseDecompressor(handle) };
        return None;
    }
    let mut out = vec![0u8; needed];
    let mut actual: usize = 0;
    let ok = unsafe {
        Decompress(
            handle,
            input.as_ptr() as *const core::ffi::c_void,
            input.len(),
            out.as_mut_ptr() as *mut core::ffi::c_void,
            out.len(),
            &mut actual,
        )
    };
    unsafe { CloseDecompressor(handle) };
    if ok == 0 {
        return None;
    }
    out.truncate(actual);
    Some(out)
}

/// Skip compression for already-compressed formats (Section 8.3).
pub fn should_compress_ext(name: &str) -> bool {
    let ext = match name.rfind('.') {
        Some(i) => &name[i + 1..],
        None => return true,
    };
    const SKIP: &[&str] = &[
        "png", "jpg", "jpeg", "webp", "gif", "heic", "avif", "zip", "7z", "rar", "gz", "bz2",
        "xz", "zst", "mp4", "mkv", "avi", "mov", "webm", "mp3", "aac", "flac", "ogg", "opus",
        "pdf", "docx", "xlsx", "pptx", "apk", "jar",
    ];
    for &s in SKIP {
        if ext.eq_ignore_ascii_case(s) {
            return false;
        }
    }
    true
}
