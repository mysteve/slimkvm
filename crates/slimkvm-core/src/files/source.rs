use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::net::frame::FileEntryMeta;
use crate::sys::fs::{self, File};
use crate::sys::sync::SrwLock;
use crate::sys::win;

const OFFER_RETENTION_MS: u64 = 10 * 60 * 1000; // 10 minutes after overwrite (Section 7.3 #6)
const MAX_CHUNK_BYTES: usize = 1024 * 1024; // 1 MiB chunks

#[derive(Clone)]
struct AuthorizedItem {
    abs_path: String,
    rel_path: String,
    expected_size: u64,
    attrs: u32,
    mtime: u64,
    is_dir: bool,
}

struct FileOffer {
    offer_id: u64,
    top_level_paths: Vec<String>,
    is_cut: bool,
    manifest: Option<Vec<AuthorizedItem>>,
    expires_at_ms: Option<u64>, // None while active on clipboard; Some(t) once overwritten
}

/// Source-side authorized file offer store (Section 7.3 & 9.3).
/// Remote peers can ONLY read files by `(offer_id, index)` from an explicitly copied offer.
pub struct FileOfferStore {
    next_id: AtomicU64,
    offers: SrwLock<Vec<FileOffer>>,
}

impl FileOfferStore {
    pub fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            offers: SrwLock::new(Vec::new()),
        }
    }

    /// Record top-level CF_HDROP paths with ZERO recursive traversal at copy time (Section 7.3 #2).
    pub fn create_offer(&self, top_level_paths: Vec<String>, is_cut: bool) -> u64 {
        let now = win::tick_ms();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut guard = self.offers.lock();

        // Previous active offer gets 10-minute grace period for in-flight pastes
        for o in guard.iter_mut() {
            if o.expires_at_ms.is_none() {
                o.expires_at_ms = Some(now.saturating_add(OFFER_RETENTION_MS));
            }
        }
        // Prune expired offers
        guard.retain(|o| o.expires_at_ms.is_none_or(|exp| now < exp));

        guard.push(FileOffer {
            offer_id: id,
            top_level_paths,
            is_cut,
            manifest: None,
            expires_at_ms: None,
        });
        id
    }

    /// Mark any active offer as overwritten (starts 10-minute retention clock).
    pub fn mark_clipboard_overwritten(&self) {
        let now = win::tick_ms();
        let mut guard = self.offers.lock();
        for o in guard.iter_mut() {
            if o.expires_at_ms.is_none() {
                o.expires_at_ms = Some(now.saturating_add(OFFER_RETENTION_MS));
            }
        }
        guard.retain(|o| o.expires_at_ms.is_none_or(|exp| now < exp));
    }

    /// Lazily walk directories via `FindFirstFileExW` and build authorized whitelist (Section 7.3 #3-4).
    pub fn get_or_build_manifest(&self, offer_id: u64) -> Option<Vec<FileEntryMeta>> {
        let now = win::tick_ms();
        // Check if already built or extract top_level_paths to walk outside lock
        let paths_to_walk = {
            let guard = self.offers.lock();
            let offer = guard.iter().find(|o| o.offer_id == offer_id)?;
            if offer.expires_at_ms.is_some_and(|exp| now >= exp) {
                return None;
            }
            if let Some(ref items) = offer.manifest {
                return Some(items_to_meta(items));
            }
            offer.top_level_paths.clone()
        };

        // Walk directories outside lock so we never stall other operations
        let mut items = Vec::new();
        for abs in &paths_to_walk {
            let trimmed = abs.trim_end_matches(['\\', '/']);
            let base_name = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
            if base_name.is_empty() || base_name.contains(':') {
                continue;
            }
            let Some((size, attrs, mtime, is_dir)) = fs::stat_single(trimmed) else {
                continue;
            };
            items.push(AuthorizedItem {
                abs_path: String::from(trimmed),
                rel_path: String::from(base_name),
                expected_size: if is_dir { 0 } else { size },
                attrs,
                mtime,
                is_dir,
            });
            if is_dir {
                let mut walked = Vec::new();
                fs::walk_dir_recursive(trimmed, base_name, &mut walked);
                for w in walked {
                    items.push(AuthorizedItem {
                        abs_path: w.abs_path,
                        rel_path: w.rel_path,
                        expected_size: if w.is_dir { 0 } else { w.size },
                        attrs: w.attrs,
                        mtime: w.mtime,
                        is_dir: w.is_dir,
                    });
                }
            }
        }

        let meta = items_to_meta(&items);
        let mut guard = self.offers.lock();
        if let Some(offer) = guard.iter_mut().find(|o| o.offer_id == offer_id) {
            if offer.manifest.is_none() {
                offer.manifest = Some(items);
            }
            return Some(items_to_meta(offer.manifest.as_ref().unwrap()));
        }
        Some(meta)
    }

    /// Read an authorized chunk by `(offer_id, index, offset, len)` (Section 7.3 #5 & 12 #13).
    /// Returns `(bytes, eof, rel_path_for_compression_check)`.
    pub fn read_chunk(
        &self,
        offer_id: u64,
        index: u32,
        offset: u64,
        len: u32,
    ) -> Option<(Vec<u8>, bool, String)> {
        let now = win::tick_ms();
        let item = {
            let guard = self.offers.lock();
            let offer = guard.iter().find(|o| o.offer_id == offer_id)?;
            if offer.expires_at_ms.is_some_and(|exp| now >= exp) {
                return None;
            }
            let manifest = offer.manifest.as_ref()?;
            manifest.get(index as usize)?.clone()
        };

        if item.is_dir {
            return Some((Vec::new(), true, item.rel_path));
        }
        if offset >= item.expected_size {
            return Some((Vec::new(), true, item.rel_path));
        }

        let remaining = (item.expected_size - offset) as usize;
        let want = (len as usize).min(MAX_CHUNK_BYTES).min(remaining);
        let f = File::open_read(&item.abs_path)?;
        let mut buf = vec![0u8; want];
        let got = f.read_at(offset, &mut buf)?;
        if got < want {
            // File shrank between manifest creation and paste: zero-pad to manifest size & warn (Section 12 #13)
            crate::log_warn!(
                "File {} shrank during transfer (expected {}, got {} at offset {})",
                item.rel_path,
                want,
                got,
                offset
            );
            buf[got..].fill(0);
        }
        let eof = offset + (want as u64) >= item.expected_size;
        Some((buf, eof, item.rel_path))
    }

    /// Handle `FileDone` notification from receiver.
    /// Deletes source to Recycle Bin ONLY if user opted in AND paste succeeded with MOVE (Section 7.5).
    pub fn handle_file_done(
        &self,
        offer_id: u64,
        was_move: bool,
        succeeded: bool,
        allow_cut_delete: bool,
    ) {
        if !(was_move && succeeded && allow_cut_delete) {
            return;
        }
        let paths = {
            let guard = self.offers.lock();
            match guard.iter().find(|o| o.offer_id == offer_id) {
                Some(o) if o.is_cut => o.top_level_paths.clone(),
                _ => return,
            }
        };
        for p in paths {
            crate::log_info!("Cut completed remotely; recycling source: {}", p);
            let _ = fs::move_to_recycle_bin(&p);
        }
    }
}

fn items_to_meta(items: &[AuthorizedItem]) -> Vec<FileEntryMeta> {
    items
        .iter()
        .map(|it| FileEntryMeta {
            rel_path: it.rel_path.clone(),
            size: it.expected_size,
            attrs: it.attrs,
            mtime: it.mtime,
        })
        .collect()
}
