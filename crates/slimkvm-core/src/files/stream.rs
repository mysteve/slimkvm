use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use windows_sys::Win32::Foundation::{
    E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, FILETIME, S_FALSE, S_OK,
};
use windows_sys::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemAlloc,
    CoUninitialize, STATFLAG_NONAME, STATSTG, STREAM_SEEK_CUR, STREAM_SEEK_END, STREAM_SEEK_SET,
    STGTY_STREAM,
};
use windows_sys::core::{GUID, HRESULT};

use crate::config::NodeId;
use crate::net::frame::FileEntryMeta;
use crate::sys::sync::{CondVar, Event, SrwLock};
use crate::sys::{thread, wstr};

// Verified Windows SDK 10.0.26100.0 COM GUIDs
pub const IID_IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_c000_000000000046);
pub const IID_ISEQUENTIAL_STREAM: GUID = GUID::from_u128(0x0c733a30_2a1c_11ce_ade5_00aa0044773d);
pub const IID_ISTREAM: GUID = GUID::from_u128(0x0000000c_0000_0000_c000_000000000046);
pub const CLSID_STD_GLOBAL_INTERFACE_TABLE: GUID =
    GUID::from_u128(0x00000323_0000_0000_c000_000000000046);
pub const IID_IGLOBAL_INTERFACE_TABLE: GUID =
    GUID::from_u128(0x00000146_0000_0000_c000_000000000046);

pub const PREFETCH_CHUNK_SIZE: u32 = 1024 * 1024; // 1 MiB
const PREFETCH_WINDOW_CHUNKS: usize = 6; // 6 x 1 MiB in-flight/buffered (saturates GbE, <= 8 MB RAM)

#[inline]
pub fn guid_eq(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

/// Abstract remote file data provider (backed by `NetManager` in production, mockable in tests).
pub trait RemoteFileProvider: Send + Sync + 'static {
    fn fetch_file_list(&self, origin: NodeId, offer_id: u64) -> Option<Vec<FileEntryMeta>>;
    fn fetch_file_chunk(
        &self,
        origin: NodeId,
        offer_id: u64,
        index: u32,
        offset: u64,
        len: u32,
    ) -> Option<Vec<u8>>;
    fn send_file_cancel(&self, origin: NodeId, offer_id: u64, index: u32);
    fn send_file_done(&self, origin: NodeId, offer_id: u64, was_move: bool, succeeded: bool);
    fn on_long_paths_skipped(&self, skipped_count: usize);
}

// ---------- Hand-written COM IStream vtable (14 slots, verified vs objidl.h) ----------

#[repr(C)]
pub struct IStreamVtbl {
    pub query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    pub release: unsafe extern "system" fn(*mut c_void) -> u32,
    pub read: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *mut u32) -> HRESULT,
    pub write: unsafe extern "system" fn(*mut c_void, *const c_void, u32, *mut u32) -> HRESULT,
    pub seek: unsafe extern "system" fn(*mut c_void, i64, u32, *mut u64) -> HRESULT,
    pub set_size: unsafe extern "system" fn(*mut c_void, u64) -> HRESULT,
    pub copy_to: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        u64,
        *mut u64,
        *mut u64,
    ) -> HRESULT,
    pub commit: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT,
    pub revert: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    pub lock_region: unsafe extern "system" fn(*mut c_void, u64, u64, u32) -> HRESULT,
    pub unlock_region: unsafe extern "system" fn(*mut c_void, u64, u64, u32) -> HRESULT,
    pub stat: unsafe extern "system" fn(*mut c_void, *mut STATSTG, u32) -> HRESULT,
    pub clone: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
}

struct PrefetchChunk {
    offset: u64,
    data: Vec<u8>,
}

struct PrefetchShared {
    chunks: VecDeque<PrefetchChunk>,
    next_req_offset: u64,
    eof_reached: bool,
    failed: bool,
    generation: u64,
}

struct StreamState {
    provider: Arc<dyn RemoteFileProvider>,
    origin: NodeId,
    offer_id: u64,
    index: u32,
    name: String,
    total_size: u64,
    mtime: u64,
    pos: u64,
    completed: bool,
    cancelled: Arc<AtomicBool>,
    prefetch_started: bool,
    shared: Arc<(SrwLock<PrefetchShared>, CondVar)>,
}

impl StreamState {
    fn start_prefetch_if_needed(&mut self) {
        if self.prefetch_started || self.total_size == 0 {
            return;
        }
        self.prefetch_started = true;
        let provider = self.provider.clone();
        let origin = self.origin;
        let offer_id = self.offer_id;
        let index = self.index;
        let total_size = self.total_size;
        let cancelled = self.cancelled.clone();
        let shared = self.shared.clone();

        // Spawn 2 prefetch worker threads for pipelined 1 MiB reads (window <= 6 MiB)
        let workers = if total_size > PREFETCH_CHUNK_SIZE as u64 { 2 } else { 1 };
        for _ in 0..workers {
            let p = provider.clone();
            let c = cancelled.clone();
            let sh = shared.clone();
            let _ = thread::spawn(move || {
                while !c.load(Ordering::Acquire) {
                    let (req_off, req_len, gen_id) = {
                        let mut g = sh.0.lock();
                        loop {
                            if c.load(Ordering::Acquire) || g.failed {
                                return;
                            }
                            if g.next_req_offset >= total_size {
                                g.eof_reached = true;
                                sh.1.notify_all();
                                // Stay alive only until Seek resets next_req_offset or cancelled
                                sh.1.wait_timeout(&mut g, 250);
                                if c.load(Ordering::Acquire) {
                                    return;
                                }
                                continue;
                            }
                            if g.chunks.len() >= PREFETCH_WINDOW_CHUNKS {
                                sh.1.wait_timeout(&mut g, 100);
                                continue;
                            }
                            let off = g.next_req_offset;
                            let rem = (total_size - off).min(PREFETCH_CHUNK_SIZE as u64) as u32;
                            g.next_req_offset = off + rem as u64;
                            break (off, rem, g.generation);
                        }
                    };

                    match p.fetch_file_chunk(origin, offer_id, index, req_off, req_len) {
                        Some(data) => {
                            let mut g = sh.0.lock();
                            if g.generation != gen_id || c.load(Ordering::Acquire) {
                                continue;
                            }
                            // Insert sorted by offset so parallel workers stay strictly ordered
                            let pos = g
                                .chunks
                                .iter()
                                .position(|ch| ch.offset > req_off)
                                .unwrap_or(g.chunks.len());
                            g.chunks.insert(pos, PrefetchChunk { offset: req_off, data });
                            sh.1.notify_all();
                        }
                        None => {
                            let mut g = sh.0.lock();
                            if g.generation == gen_id {
                                g.failed = true;
                                sh.1.notify_all();
                            }
                            return;
                        }
                    }
                }
            });
        }
    }

    fn read_bytes(&mut self, dst: &mut [u8]) -> Result<usize, HRESULT> {
        if dst.is_empty() || self.pos >= self.total_size {
            if self.pos >= self.total_size {
                self.completed = true;
            }
            return Ok(0);
        }
        self.start_prefetch_if_needed();

        let mut written = 0usize;
        while written < dst.len() && self.pos < self.total_size {
            let mut g = self.shared.0.lock();
            loop {
                // Drop any stale chunks strictly before self.pos
                while let Some(front) = g.chunks.front() {
                    if front.offset + (front.data.len() as u64) <= self.pos {
                        g.chunks.pop_front();
                        self.shared.1.notify_all();
                    } else {
                        break;
                    }
                }

                // Check if chunk covering self.pos is ready at the front
                if let Some(front) = g.chunks.front() {
                    if front.offset <= self.pos && self.pos < front.offset + (front.data.len() as u64) {
                        let inner_off = (self.pos - front.offset) as usize;
                        let avail = front.data.len() - inner_off;
                        let take = avail.min(dst.len() - written);
                        dst[written..written + take]
                            .copy_from_slice(&front.data[inner_off..inner_off + take]);
                        written += take;
                        self.pos += take as u64;
                        if inner_off + take >= front.data.len() {
                            g.chunks.pop_front();
                            self.shared.1.notify_all();
                        }
                        break;
                    }
                }

                if g.failed || self.cancelled.load(Ordering::Acquire) {
                    return Err(-2147467259i32); // E_FAIL
                }
                if g.eof_reached && g.chunks.is_empty() {
                    self.completed = true;
                    return Ok(written);
                }
                self.shared.1.wait_timeout(&mut g, 500);
            }
        }
        if self.pos >= self.total_size {
            self.completed = true;
        }
        Ok(written)
    }

    fn seek(&mut self, offset: i64, origin: u32) -> Result<u64, HRESULT> {
        let base: i64 = match origin {
            x if x == STREAM_SEEK_SET => 0,
            x if x == STREAM_SEEK_CUR => self.pos as i64,
            x if x == STREAM_SEEK_END => self.total_size as i64,
            _ => return Err(E_INVALIDARG),
        };
        let new_pos = base.checked_add(offset).ok_or(E_INVALIDARG)?;
        if new_pos < 0 {
            return Err(E_INVALIDARG);
        }
        let new_pos_u = new_pos as u64;
        if new_pos_u != self.pos {
            self.pos = new_pos_u;
            // Clear prefetch buffer & restart from new position (Section 7.4)
            let mut g = self.shared.0.lock();
            g.chunks.clear();
            g.next_req_offset = new_pos_u.min(self.total_size);
            g.eof_reached = new_pos_u >= self.total_size;
            g.failed = false;
            g.generation = g.generation.wrapping_add(1);
            self.shared.1.notify_all();
        }
        Ok(self.pos)
    }
}

impl Drop for StreamState {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        self.shared.1.notify_all();
        if !self.completed && self.total_size > 0 {
            self.provider
                .send_file_cancel(self.origin, self.offer_id, self.index);
        }
    }
}

#[repr(C)]
pub struct SlimNetStream {
    vtbl: *const IStreamVtbl,
    ref_count: AtomicU32,
    state: SrwLock<StreamState>,
}

static STREAM_VTBL: IStreamVtbl = IStreamVtbl {
    query_interface: stream_qi,
    add_ref: stream_add_ref,
    release: stream_release,
    read: stream_read,
    write: stream_write,
    seek: stream_seek,
    set_size: stream_set_size,
    copy_to: stream_copy_to,
    commit: stream_commit,
    revert: stream_revert,
    lock_region: stream_lock_region,
    unlock_region: stream_unlock_region,
    stat: stream_stat,
    clone: stream_clone,
};

impl SlimNetStream {
    pub fn create_raw(
        provider: Arc<dyn RemoteFileProvider>,
        origin: NodeId,
        offer_id: u64,
        index: u32,
        entry: &FileEntryMeta,
    ) -> *mut c_void {
        let shared = Arc::new((
            SrwLock::new(PrefetchShared {
                chunks: VecDeque::new(),
                next_req_offset: 0,
                eof_reached: entry.size == 0,
                failed: false,
                generation: 1,
            }),
            CondVar::new(),
        ));
        let obj = Box::new(Self {
            vtbl: &STREAM_VTBL,
            ref_count: AtomicU32::new(1),
            state: SrwLock::new(StreamState {
                provider,
                origin,
                offer_id,
                index,
                name: entry.rel_path.clone(),
                total_size: entry.size,
                mtime: entry.mtime,
                pos: 0,
                completed: entry.size == 0,
                cancelled: Arc::new(AtomicBool::new(false)),
                prefetch_started: false,
                shared,
            }),
        });
        Box::into_raw(obj) as *mut c_void
    }
}

unsafe extern "system" fn stream_qi(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    unsafe { *ppv = ptr::null_mut() };
    if riid.is_null() {
        return E_INVALIDARG;
    }
    let iid = unsafe { &*riid };
    if guid_eq(iid, &IID_IUNKNOWN)
        || guid_eq(iid, &IID_ISEQUENTIAL_STREAM)
        || guid_eq(iid, &IID_ISTREAM)
    {
        unsafe {
            *ppv = this;
            stream_add_ref(this);
        }
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "system" fn stream_add_ref(this: *mut c_void) -> u32 {
    let me = unsafe { &*(this as *const SlimNetStream) };
    me.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn stream_release(this: *mut c_void) -> u32 {
    let me = unsafe { &*(this as *const SlimNetStream) };
    let prev = me.ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        core::sync::atomic::fence(Ordering::Acquire);
        unsafe { drop(Box::from_raw(this as *mut SlimNetStream)) };
        0
    } else {
        prev - 1
    }
}

unsafe extern "system" fn stream_read(
    this: *mut c_void,
    pv: *mut c_void,
    cb: u32,
    pcb_read: *mut u32,
) -> HRESULT {
    if pv.is_null() && cb > 0 {
        return E_POINTER;
    }
    let me = unsafe { &*(this as *const SlimNetStream) };
    let buf = if cb == 0 {
        &mut [][..]
    } else {
        unsafe { core::slice::from_raw_parts_mut(pv as *mut u8, cb as usize) }
    };
    let res = me.state.lock().read_bytes(buf);
    match res {
        Ok(n) => {
            if !pcb_read.is_null() {
                unsafe { *pcb_read = n as u32 };
            }
            if n < cb as usize { S_FALSE } else { S_OK }
        }
        Err(hr) => {
            if !pcb_read.is_null() {
                unsafe { *pcb_read = 0 };
            }
            hr
        }
    }
}

unsafe extern "system" fn stream_write(
    _: *mut c_void,
    _: *const c_void,
    _: u32,
    _: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn stream_seek(
    this: *mut c_void,
    dlib_move: i64,
    dw_origin: u32,
    plib_new_pos: *mut u64,
) -> HRESULT {
    let me = unsafe { &*(this as *const SlimNetStream) };
    match me.state.lock().seek(dlib_move, dw_origin) {
        Ok(pos) => {
            if !plib_new_pos.is_null() {
                unsafe { *plib_new_pos = pos };
            }
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "system" fn stream_set_size(_: *mut c_void, _: u64) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn stream_copy_to(
    this: *mut c_void,
    pstm: *mut c_void,
    cb: u64,
    pcb_read: *mut u64,
    pcb_written: *mut u64,
) -> HRESULT {
    if pstm.is_null() {
        return E_POINTER;
    }
    #[repr(C)]
    struct ComV {
        vtbl: *const *const c_void,
    }
    let write_fn: unsafe extern "system" fn(*mut c_void, *const c_void, u32, *mut u32) -> HRESULT =
        unsafe { core::mem::transmute(*(*(pstm as *const ComV)).vtbl.add(4)) };

    let mut total_r: u64 = 0;
    let mut total_w: u64 = 0;
    let mut tmp = alloc::vec![0u8; 64 * 1024];
    while total_r < cb {
        let want = ((cb - total_r) as usize).min(tmp.len()) as u32;
        let mut got: u32 = 0;
        let hr = unsafe { stream_read(this, tmp.as_mut_ptr() as *mut c_void, want, &mut got) };
        if hr < 0 {
            return hr;
        }
        if got == 0 {
            break;
        }
        total_r += got as u64;
        let mut w: u32 = 0;
        let whr = unsafe { write_fn(pstm, tmp.as_ptr() as *const c_void, got, &mut w) };
        total_w += w as u64;
        if whr < 0 {
            return whr;
        }
    }
    if !pcb_read.is_null() {
        unsafe { *pcb_read = total_r };
    }
    if !pcb_written.is_null() {
        unsafe { *pcb_written = total_w };
    }
    S_OK
}

unsafe extern "system" fn stream_commit(_: *mut c_void, _: u32) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "system" fn stream_revert(_: *mut c_void) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "system" fn stream_lock_region(_: *mut c_void, _: u64, _: u64, _: u32) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "system" fn stream_unlock_region(_: *mut c_void, _: u64, _: u64, _: u32) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn stream_stat(
    this: *mut c_void,
    pstatstg: *mut STATSTG,
    grf_stat_flag: u32,
) -> HRESULT {
    if pstatstg.is_null() {
        return E_POINTER;
    }
    let me = unsafe { &*(this as *const SlimNetStream) };
    let st = me.state.lock();
    let out = unsafe { &mut *pstatstg };
    *out = unsafe { core::mem::zeroed() };
    out.r#type = STGTY_STREAM as u32;
    out.cbSize = st.total_size;
    out.mtime = FILETIME {
        dwLowDateTime: st.mtime as u32,
        dwHighDateTime: (st.mtime >> 32) as u32,
    };
    if (grf_stat_flag & STATFLAG_NONAME as u32) == 0 {
        let base = st.name.rsplit('\\').next().unwrap_or(&st.name);
        let w = wstr::to_wide(base);
        let bytes = w.len() * 2;
        let mem = unsafe { CoTaskMemAlloc(bytes) as *mut u16 };
        if !mem.is_null() {
            unsafe { ptr::copy_nonoverlapping(w.as_ptr(), mem, w.len()) };
            out.pwcsName = mem;
        }
    }
    S_OK
}

unsafe extern "system" fn stream_clone(_: *mut c_void, _: *mut *mut c_void) -> HRESULT {
    E_NOTIMPL
}

// ---------- Dedicated MTA Thread + IGlobalInterfaceTable Host (Section 7.4 v1.1 fix) ----------

#[repr(C)]
struct GitObj {
    vtbl: *const *const c_void,
}

pub unsafe fn create_git() -> *mut c_void {
    let mut git: *mut c_void = ptr::null_mut();
    let hr = unsafe {
        CoCreateInstance(
            &CLSID_STD_GLOBAL_INTERFACE_TABLE,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_IGLOBAL_INTERFACE_TABLE,
            &mut git,
        )
    };
    if hr < 0 { ptr::null_mut() } else { git }
}

unsafe fn git_register(git: *mut c_void, obj: *mut c_void, iid: &GUID) -> Option<u32> {
    let mut cookie: u32 = 0;
    let hr: HRESULT = unsafe {
        let vtbl = (*(git as *const GitObj)).vtbl;
        let f: unsafe extern "system" fn(*mut c_void, *mut c_void, *const GUID, *mut u32) -> HRESULT =
            core::mem::transmute(*vtbl.add(3));
        f(git, obj, iid, &mut cookie)
    };
    if hr >= 0 { Some(cookie) } else { None }
}

pub unsafe fn git_get_and_revoke(git: *mut c_void, cookie: u32, iid: &GUID) -> *mut c_void {
    let mut out: *mut c_void = ptr::null_mut();
    unsafe {
        let vtbl = (*(git as *const GitObj)).vtbl;
        let get_fn: unsafe extern "system" fn(
            *mut c_void,
            u32,
            *const GUID,
            *mut *mut c_void,
        ) -> HRESULT = core::mem::transmute(*vtbl.add(5));
        let revoke_fn: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT =
            core::mem::transmute(*vtbl.add(4));
        let _ = get_fn(git, cookie, iid, &mut out);
        let _ = revoke_fn(git, cookie);
    }
    out
}

pub unsafe fn com_release_raw(obj: *mut c_void) {
    if !obj.is_null() {
        unsafe {
            let vtbl = (*(obj as *const GitObj)).vtbl;
            let rel: unsafe extern "system" fn(*mut c_void) -> u32 =
                core::mem::transmute(*vtbl.add(2));
            rel(obj);
        }
    }
}

struct MtaCreateReq {
    provider: Arc<dyn RemoteFileProvider>,
    origin: NodeId,
    offer_id: u64,
    index: u32,
    entry: FileEntryMeta,
    done_ev: Arc<Event>,
    result_cookie: Arc<AtomicU64>, // 0 = failed, else cookie | (1 << 32)
}

struct MtaHostInner {
    queue: VecDeque<MtaCreateReq>,
    started: bool,
}

static MTA_HOST: SrwLock<MtaHostInner> = SrwLock::new(MtaHostInner {
    queue: VecDeque::new(),
    started: false,
});
static MTA_CV: CondVar = CondVar::new();

fn ensure_mta_thread_started() {
    let mut g = MTA_HOST.lock();
    if g.started {
        return;
    }
    g.started = true;
    drop(g);

    let _ = thread::spawn(|| {
        let _ = unsafe { CoInitializeEx(ptr::null(), COINIT_MULTITHREADED as u32) };
        let git = unsafe { create_git() };
        loop {
            let req = {
                let mut g = MTA_HOST.lock();
                while g.queue.is_empty() {
                    MTA_CV.wait_timeout(&mut g, 5000);
                }
                g.queue.pop_front()
            };
            let Some(req) = req else { continue };
            if !git.is_null() {
                let raw_stm = SlimNetStream::create_raw(
                    req.provider,
                    req.origin,
                    req.offer_id,
                    req.index,
                    &req.entry,
                );
                if let Some(cookie) = unsafe { git_register(git, raw_stm, &IID_ISTREAM) } {
                    req.result_cookie
                        .store((cookie as u64) | (1u64 << 32), Ordering::Release);
                }
                // Release our creation reference; GIT now owns the MTA reference
                unsafe { com_release_raw(raw_stm) };
            }
            req.done_ev.set();
        }
        #[allow(unreachable_code)]
        unsafe {
            com_release_raw(git);
            CoUninitialize();
        }
    });
}

/// Create a `SlimNetStream` inside the dedicated MTA thread and return an `IStream*` marshaled
/// via `IGlobalInterfaceTable` to the caller's STA thread (Section 7.4 v1.1).
pub fn create_mta_marshaled_stream(
    provider: Arc<dyn RemoteFileProvider>,
    origin: NodeId,
    offer_id: u64,
    index: u32,
    entry: FileEntryMeta,
) -> *mut c_void {
    ensure_mta_thread_started();
    let Some(ev) = Event::new(true, false) else {
        return ptr::null_mut();
    };
    let ev = Arc::new(ev);
    let cookie_slot = Arc::new(AtomicU64::new(0));
    {
        let mut g = MTA_HOST.lock();
        g.queue.push_back(MtaCreateReq {
            provider,
            origin,
            offer_id,
            index,
            entry,
            done_ev: ev.clone(),
            result_cookie: cookie_slot.clone(),
        });
        MTA_CV.notify_one();
    }
    if !ev.wait(5000) {
        return ptr::null_mut();
    }
    let val = cookie_slot.load(Ordering::Acquire);
    if (val & (1u64 << 32)) == 0 {
        return ptr::null_mut();
    }
    let cookie = val as u32;
    let git = unsafe { create_git() };
    if git.is_null() {
        return ptr::null_mut();
    }
    let stm = unsafe { git_get_and_revoke(git, cookie, &IID_ISTREAM) };
    unsafe { com_release_raw(git) };
    stm
}
