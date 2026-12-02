use crate::net::frame::FileEntryMeta;

const RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Strict security validation of a relative file path received from a remote peer (Section 9.3).
/// Rejects path traversal (`..`), drive prefixes, UNC/`\\?\`, absolute paths, control chars,
/// forbidden Windows chars, trailing dot/space, and reserved DOS device names (CON, NUL, COM1...).
pub fn is_safe_rel_path(path: &str) -> bool {
    if path.is_empty() || path.len() > 4096 {
        return false;
    }
    if path.starts_with('\\') || path.starts_with('/') || path.ends_with('\\') || path.ends_with('/') {
        return false;
    }
    if path.contains('/') || path.contains(':') || path.contains('\0') {
        return false;
    }
    for seg in path.split('\\') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return false;
        }
        if seg.ends_with('.') || seg.ends_with(' ') {
            return false;
        }
        for ch in seg.chars() {
            if (ch as u32) < 0x20 || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                return false;
            }
        }
        // Check reserved DOS device names (with or without extension, e.g. "CON" or "CON.txt")
        let stem = seg.split('.').next().unwrap_or(seg);
        for &res in RESERVED_NAMES {
            if stem.eq_ignore_ascii_case(res) {
                return false;
            }
        }
    }
    true
}

/// Validate an entire file manifest atomically; if ANY entry fails, reject the whole batch (Section 9.3).
pub fn validate_manifest(entries: &[FileEntryMeta]) -> bool {
    if entries.is_empty() || entries.len() > 50_000 {
        return false;
    }
    for e in entries {
        if !is_safe_rel_path(&e.rel_path) {
            return false;
        }
    }
    true
}

/// Check if a relative path fits inside `FILEDESCRIPTORW.cFileName` (`[u16; 260]` with NUL).
pub fn fits_file_descriptor_max_path(rel_path: &str) -> bool {
    rel_path.encode_utf16().count() < 260
}
