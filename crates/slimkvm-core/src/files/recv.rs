use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::mem::size_of;
use core::ptr;
use core::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
use windows_sys::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree,
};
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, SetClipboardData};
use windows_sys::Win32::System::Memory::{
    GLOBAL_ALLOC_FLAGS, GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock,
};
use windows_sys::Win32::System::Ole::CF_HDROP;
use windows_sys::Win32::UI::Shell::DROPFILES;
use windows_sys::core::{GUID, HRESULT};

use crate::clip::formats::{format_ids, make_hglobal, open_clipboard_retry};
use crate::config::NodeId;
use crate::files::path_check::validate_manifest;
use crate::files::stream::{PREFETCH_CHUNK_SIZE, RemoteFileProvider, com_release_raw};
use crate::sys::fs::{self, File};
use crate::sys::{win, wstr};

// Verified Windows SDK 10.0.26100.0 IFileOpenDialog / IShellItem GUIDs
const CLSID_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xdc1c5a9c_e88a_4dde_a5a1_60f82a20aef7);
const IID_IFILE_OPEN_DIALOG: GUID = GUID::from_u128(0xd57c7288_d4ad_4768_be02_9d969532d960);
const FOS_PICKFOLDERS: u32 = 0x20;
const FOS_FORCEFILESYSTEM: u32 = 0x40;
const SIGDN_FILESYSPATH: u32 = 0x80058000;

#[repr(C)]
struct ComObj {
    vtbl: *const *const c_void,
}

/// Open Windows native Folder Picker (`IFileOpenDialog` + `FOS_PICKFOLDERS`, Section 7.6).
pub fn pick_folder_dialog(owner: HWND) -> Option<String> {
    let mut dlg: *mut c_void = ptr::null_mut();
    let hr = unsafe {
        CoCreateInstance(
            &CLSID_FILE_OPEN_DIALOG,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_IFILE_OPEN_DIALOG,
            &mut dlg,
        )
    };
    if hr < 0 || dlg.is_null() {
        return None;
    }

    let result = (|| -> Option<String> {
        unsafe {
            let vtbl = (*(dlg as *const ComObj)).vtbl;
            // [10] GetOptions, [9] SetOptions, [3] Show, [20] GetResult
            let get_opts: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT =
                core::mem::transmute(*vtbl.add(10));
            let set_opts: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT =
                core::mem::transmute(*vtbl.add(9));
            let show: unsafe extern "system" fn(*mut c_void, HWND) -> HRESULT =
                core::mem::transmute(*vtbl.add(3));
            let get_result: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                core::mem::transmute(*vtbl.add(20));

            let mut opts: u32 = 0;
            let _ = get_opts(dlg, &mut opts);
            let _ = set_opts(dlg, opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM);
            if show(dlg, owner) < 0 {
                return None;
            }
            let mut item: *mut c_void = ptr::null_mut();
            if get_result(dlg, &mut item) < 0 || item.is_null() {
                return None;
            }
            let ivtbl = (*(item as *const ComObj)).vtbl;
            // IShellItem[5] = GetDisplayName
            let get_name: unsafe extern "system" fn(*mut c_void, u32, *mut *mut u16) -> HRESULT =
                core::mem::transmute(*ivtbl.add(5));
            let mut psz: *mut u16 = ptr::null_mut();
            let path = if get_name(item, SIGDN_FILESYSPATH, &mut psz) >= 0 && !psz.is_null() {
                let s = wstr::from_wide_ptr(psz);
                CoTaskMemFree(psz as *const c_void);
                Some(s)
            } else {
                None
            };
            com_release_raw(item);
            path
        }
    })();

    unsafe { com_release_raw(dlg) };
    result
}

pub struct DownloadProgress {
    pub current_file: String,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub speed_bps: u64,
}

/// Stream all files of an offer into `dest_dir` using `\\?\` long paths (Section 7.6).
/// Returns top-level downloaded absolute paths on success.
pub fn download_offer_to_dir<FProgress>(
    provider: &Arc<dyn RemoteFileProvider>,
    origin: NodeId,
    offer_id: u64,
    dest_dir: &str,
    cancelled: &AtomicBool,
    on_progress: FProgress,
) -> Option<Vec<String>>
where
    FProgress: Fn(DownloadProgress),
{
    let entries = provider.fetch_file_list(origin, offer_id)?;
    if !validate_manifest(&entries) {
        crate::log_err!("Rejected unsafe manifest in download_offer_to_dir");
        return None;
    }
    if !fs::ensure_dir_all(dest_dir) {
        return None;
    }

    let total_bytes: u64 = entries.iter().map(|e| e.size).sum();
    let start_ms = win::tick_ms();
    let mut done_bytes: u64 = 0;
    let mut top_paths: Vec<String> = Vec::new();

    for (idx, e) in entries.iter().enumerate() {
        if cancelled.load(Ordering::Acquire) {
            return None;
        }
        let mut full_path = String::from(dest_dir.trim_end_matches('\\'));
        full_path.push('\\');
        full_path.push_str(&e.rel_path);

        // Top-level entries have no backslash in rel_path
        if !e.rel_path.contains('\\') {
            top_paths.push(full_path.clone());
        }

        let is_dir = (e.attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
        if is_dir {
            fs::ensure_dir_all(&full_path);
            continue;
        }

        let f = File::create_write(&full_path)?;
        let mut offset: u64 = 0;
        while offset < e.size {
            if cancelled.load(Ordering::Acquire) {
                provider.send_file_cancel(origin, offer_id, idx as u32);
                return None;
            }
            let want = (e.size - offset).min(PREFETCH_CHUNK_SIZE as u64) as u32;
            let chunk = provider.fetch_file_chunk(origin, offer_id, idx as u32, offset, want)?;
            if chunk.is_empty() {
                return None;
            }
            if !f.write_all(&chunk) {
                return None;
            }
            offset += chunk.len() as u64;
            done_bytes += chunk.len() as u64;

            let elapsed_ms = win::tick_ms().saturating_sub(start_ms).max(1);
            let speed_bps = win::mul_div_u64(done_bytes, 1000, elapsed_ms);
            on_progress(DownloadProgress {
                current_file: e.rel_path.clone(),
                bytes_done: done_bytes,
                bytes_total: total_bytes,
                speed_bps,
            });
        }
        f.set_mtime(e.mtime);
    }

    provider.send_file_done(origin, offer_id, false, true);
    Some(top_paths)
}

/// Compute total manifest size (for >2 GB confirmation check in Section 7.6).
pub fn query_manifest_total_size(
    provider: &Arc<dyn RemoteFileProvider>,
    origin: NodeId,
    offer_id: u64,
) -> Option<(usize, u64)> {
    let entries = provider.fetch_file_list(origin, offer_id)?;
    if !validate_manifest(&entries) {
        return None;
    }
    let total: u64 = entries.iter().map(|e| e.size).sum();
    Some((entries.len(), total))
}

/// Put real downloaded paths onto Windows clipboard as standard `CF_HDROP` (Section 7.6).
/// Also attaches `SlimKVM.Origin` so our clipboard monitor does NOT re-broadcast them back!
pub fn set_real_hdrop_clipboard(hwnd: HWND, paths: &[String], origin: NodeId, seq: u64) -> bool {
    if paths.is_empty() {
        return false;
    }
    let mut wide_list: Vec<u16> = Vec::new();
    for p in paths {
        wide_list.extend(p.encode_utf16());
        wide_list.push(0);
    }
    wide_list.push(0); // Double-NUL terminator

    let total_bytes = size_of::<DROPFILES>() + wide_list.len() * 2;
    let h = unsafe { GlobalAlloc((GMEM_MOVEABLE | GMEM_ZEROINIT) as GLOBAL_ALLOC_FLAGS, total_bytes) };
    if h.is_null() {
        return false;
    }
    let p = unsafe { GlobalLock(h) as *mut u8 };
    if p.is_null() {
        return false;
    }
    unsafe {
        let df = DROPFILES {
            pFiles: size_of::<DROPFILES>() as u32,
            pt: POINT { x: 0, y: 0 },
            fNC: 0,
            fWide: 1,
        };
        ptr::copy_nonoverlapping(&df as *const DROPFILES as *const u8, p, size_of::<DROPFILES>());
        ptr::copy_nonoverlapping(
            wide_list.as_ptr() as *const u8,
            p.add(size_of::<DROPFILES>()),
            wide_list.len() * 2,
        );
        GlobalUnlock(h);
    }

    if !open_clipboard_retry(hwnd) {
        return false;
    }
    unsafe {
        EmptyClipboard();
        SetClipboardData(CF_HDROP as u32, h);
        let ids = format_ids();
        let mut marker = [0u8; 16];
        marker[..8].copy_from_slice(&origin.0);
        marker[8..16].copy_from_slice(&seq.to_le_bytes());
        SetClipboardData(ids.origin, make_hglobal(&marker));
        CloseClipboard();
    }
    true
}
