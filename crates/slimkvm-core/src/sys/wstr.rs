use alloc::string::String;
use alloc::vec::Vec;

/// Convert UTF-8 string to NUL-terminated UTF-16 Vec.
pub fn to_wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

/// Convert NUL-terminated (or slice) UTF-16 buffer to UTF-8 String.
pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Convert raw NUL-terminated UTF-16 pointer to UTF-8 String.
pub unsafe fn from_wide_ptr(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    unsafe {
        while *ptr.add(len) != 0 {
            len += 1;
            if len > 65536 {
                break;
            }
        }
        from_wide(core::slice::from_raw_parts(ptr, len))
    }
}

/// Copy UTF-8 string into a fixed-size UTF-16 array with NUL terminator.
pub fn copy_wide_fixed<const N: usize>(dst: &mut [u16; N], s: &str) {
    dst.fill(0);
    if N == 0 {
        return;
    }
    let mut i = 0usize;
    for unit in s.encode_utf16() {
        if i + 1 >= N {
            break;
        }
        dst[i] = unit;
        i += 1;
    }
    dst[i] = 0;
}

/// Normalize path separators and add `\\?\` prefix for Windows long-path support (> 260 chars).
pub fn to_long_path_wide(path: &str) -> Vec<u16> {
    let normalized: String = path.chars().map(|c| if c == '/' { '\\' } else { c }).collect();
    if normalized.starts_with(r"\\?\") || normalized.starts_with(r"\\.\") {
        to_wide(&normalized)
    } else if let Some(rest) = normalized.strip_prefix(r"\\") {
        let mut s = String::with_capacity(8 + rest.len());
        s.push_str(r"\\?\UNC\");
        s.push_str(rest);
        to_wide(&s)
    } else if normalized.len() >= 2 && normalized.as_bytes()[1] == b':' {
        let mut s = String::with_capacity(4 + normalized.len());
        s.push_str(r"\\?\");
        s.push_str(&normalized);
        to_wide(&s)
    } else {
        to_wide(&normalized)
    }
}
