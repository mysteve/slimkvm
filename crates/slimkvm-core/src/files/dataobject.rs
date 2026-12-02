use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::mem::size_of;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use windows_sys::Win32::Foundation::{
    DV_E_FORMATETC, DV_E_LINDEX, DV_E_TYMED, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL,
    E_POINTER, FILETIME, S_FALSE, S_OK,
};
use windows_sys::Win32::System::Com::{
    CoWaitForMultipleHandles, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
    TYMED_ISTREAM,
};
use windows_sys::Win32::System::Memory::{
    GLOBAL_ALLOC_FLAGS, GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock,
};
use windows_sys::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_MOVE, OleSetClipboard};
use windows_sys::Win32::UI::Shell::{
    FD_ATTRIBUTES, FD_FILESIZE, FD_PROGRESSUI, FD_UNICODE, FD_WRITESTIME, FILEDESCRIPTORW,
    FILEGROUPDESCRIPTORW,
};
use windows_sys::core::{BOOL, GUID, HRESULT};

use crate::clip::formats::{format_ids, make_hglobal, make_hglobal_u32, read_hglobal};
use crate::config::NodeId;
use crate::files::path_check::{fits_file_descriptor_max_path, validate_manifest};
use crate::files::stream::{
    IID_IUNKNOWN, RemoteFileProvider, com_release_raw, create_mta_marshaled_stream, guid_eq,
};
use crate::net::frame::FileEntryMeta;
use crate::sys::sync::{Event, SrwLock};
use crate::sys::{thread, wstr};

// Verified Windows SDK 10.0.26100.0 COM GUIDs
pub const IID_IDATAOBJECT: GUID = GUID::from_u128(0x0000010e_0000_0000_c000_000000000046);
pub const IID_IENUMFORMATETC: GUID = GUID::from_u128(0x00000103_0000_0000_c000_000000000046);
pub const IID_IDATAOBJECT_ASYNC_CAPABILITY: GUID =
    GUID::from_u128(0x3d8b0590_f691_11d2_8ea9_006097df5bd4);

const OLE_E_ADVISENOTSUPPORTED: HRESULT = -2147221501i32;
const DATA_S_SAMEFORMATETC: HRESULT = 0x00040130i32;

// ---------- Hand-written IEnumFORMATETC (7 slots, objidl.h) ----------

#[repr(C)]
struct IEnumFormatEtcVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    next: unsafe extern "system" fn(*mut c_void, u32, *mut FORMATETC, *mut u32) -> HRESULT,
    skip: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT,
    reset: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    clone: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
}

#[repr(C)]
struct SlimEnumFormatEtc {
    vtbl: *const IEnumFormatEtcVtbl,
    ref_count: AtomicU32,
    formats: Vec<FORMATETC>,
    index: AtomicU32,
}

static ENUM_VTBL: IEnumFormatEtcVtbl = IEnumFormatEtcVtbl {
    query_interface: enum_qi,
    add_ref: enum_add_ref,
    release: enum_release,
    next: enum_next,
    skip: enum_skip,
    reset: enum_reset,
    clone: enum_clone,
};

impl SlimEnumFormatEtc {
    fn create(formats: Vec<FORMATETC>, start_idx: u32) -> *mut c_void {
        Box::into_raw(Box::new(Self {
            vtbl: &ENUM_VTBL,
            ref_count: AtomicU32::new(1),
            formats,
            index: AtomicU32::new(start_idx),
        })) as *mut c_void
    }
}

unsafe extern "system" fn enum_qi(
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
    if guid_eq(iid, &IID_IUNKNOWN) || guid_eq(iid, &IID_IENUMFORMATETC) {
        unsafe {
            *ppv = this;
            enum_add_ref(this);
        }
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "system" fn enum_add_ref(this: *mut c_void) -> u32 {
    let me = unsafe { &*(this as *const SlimEnumFormatEtc) };
    me.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn enum_release(this: *mut c_void) -> u32 {
    let me = unsafe { &*(this as *const SlimEnumFormatEtc) };
    let prev = me.ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        core::sync::atomic::fence(Ordering::Acquire);
        unsafe { drop(Box::from_raw(this as *mut SlimEnumFormatEtc)) };
        0
    } else {
        prev - 1
    }
}

unsafe extern "system" fn enum_next(
    this: *mut c_void,
    celt: u32,
    rgelt: *mut FORMATETC,
    pcelt_fetched: *mut u32,
) -> HRESULT {
    if rgelt.is_null() {
        return E_POINTER;
    }
    if celt > 1 && pcelt_fetched.is_null() {
        return E_INVALIDARG;
    }
    let me = unsafe { &*(this as *const SlimEnumFormatEtc) };
    let mut fetched = 0u32;
    let mut cur = me.index.load(Ordering::Acquire) as usize;
    while fetched < celt && cur < me.formats.len() {
        unsafe {
            *rgelt.add(fetched as usize) = me.formats[cur];
        }
        cur += 1;
        fetched += 1;
    }
    me.index.store(cur as u32, Ordering::Release);
    if !pcelt_fetched.is_null() {
        unsafe { *pcelt_fetched = fetched };
    }
    if fetched == celt { S_OK } else { S_FALSE }
}

unsafe extern "system" fn enum_skip(this: *mut c_void, celt: u32) -> HRESULT {
    let me = unsafe { &*(this as *const SlimEnumFormatEtc) };
    let cur = me.index.load(Ordering::Acquire) as usize;
    let next = cur.saturating_add(celt as usize);
    if next <= me.formats.len() {
        me.index.store(next as u32, Ordering::Release);
        S_OK
    } else {
        me.index.store(me.formats.len() as u32, Ordering::Release);
        S_FALSE
    }
}

unsafe extern "system" fn enum_reset(this: *mut c_void) -> HRESULT {
    let me = unsafe { &*(this as *const SlimEnumFormatEtc) };
    me.index.store(0, Ordering::Release);
    S_OK
}

unsafe extern "system" fn enum_clone(this: *mut c_void, ppenum: *mut *mut c_void) -> HRESULT {
    if ppenum.is_null() {
        return E_POINTER;
    }
    let me = unsafe { &*(this as *const SlimEnumFormatEtc) };
    let idx = me.index.load(Ordering::Acquire);
    unsafe { *ppenum = SlimEnumFormatEtc::create(me.formats.clone(), idx) };
    S_OK
}

// ---------- Hand-written IDataObject (12 slots) + IDataObjectAsyncCapability (8 slots) ----------

#[repr(C)]
pub struct IDataObjectVtbl {
    pub query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    pub release: unsafe extern "system" fn(*mut c_void) -> u32,
    pub get_data: unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut STGMEDIUM) -> HRESULT,
    pub get_data_here:
        unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut STGMEDIUM) -> HRESULT,
    pub query_get_data: unsafe extern "system" fn(*mut c_void, *const FORMATETC) -> HRESULT,
    pub get_canonical_format_etc:
        unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut FORMATETC) -> HRESULT,
    pub set_data:
        unsafe extern "system" fn(*mut c_void, *const FORMATETC, *const STGMEDIUM, BOOL) -> HRESULT,
    pub enum_format_etc: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT,
    pub d_advise: unsafe extern "system" fn(
        *mut c_void,
        *const FORMATETC,
        u32,
        *mut c_void,
        *mut u32,
    ) -> HRESULT,
    pub d_unadvise: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT,
    pub enum_d_advise: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
}

#[repr(C)]
pub struct IDataObjectAsyncCapabilityVtbl {
    pub query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    pub release: unsafe extern "system" fn(*mut c_void) -> u32,
    pub set_async_mode: unsafe extern "system" fn(*mut c_void, BOOL) -> HRESULT,
    pub get_async_mode: unsafe extern "system" fn(*mut c_void, *mut BOOL) -> HRESULT,
    pub start_operation: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
    pub in_operation: unsafe extern "system" fn(*mut c_void, *mut BOOL) -> HRESULT,
    pub end_operation: unsafe extern "system" fn(*mut c_void, HRESULT, *mut c_void, u32) -> HRESULT,
}

/// Shared manifest prefetch state so manifest loading runs in background without stalling STA.
pub struct ManifestLoader {
    provider: Arc<dyn RemoteFileProvider>,
    origin: NodeId,
    offer_id: u64,
    started: AtomicBool,
    done_ev: Arc<Event>,
    /// Validated manifest filtered to entries that fit MAX_PATH (`(original_index, meta)`).
    entries: SrwLock<Option<Result<Vec<(u32, FileEntryMeta)>, ()>>>,
}

impl ManifestLoader {
    pub fn new(provider: Arc<dyn RemoteFileProvider>, origin: NodeId, offer_id: u64) -> Arc<Self> {
        Arc::new(Self {
            provider,
            origin,
            offer_id,
            started: AtomicBool::new(false),
            done_ev: Arc::new(Event::new(true, false).expect("Event")),
            entries: SrwLock::new(None),
        })
    }

    pub fn start_prefetch(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::AcqRel) {
            return;
        }
        let me = self.clone();
        let _ = thread::spawn(move || {
            let fetched = me.provider.fetch_file_list(me.origin, me.offer_id);
            let res = match fetched {
                Some(raw) if validate_manifest(&raw) => {
                    let mut valid = Vec::with_capacity(raw.len());
                    let mut skipped = 0usize;
                    for (idx, meta) in raw.into_iter().enumerate() {
                        if fits_file_descriptor_max_path(&meta.rel_path) {
                            valid.push((idx as u32, meta));
                        } else {
                            skipped += 1;
                        }
                    }
                    if skipped > 0 {
                        me.provider.on_long_paths_skipped(skipped);
                    }
                    Ok(valid)
                }
                _ => Err(()),
            };
            *me.entries.lock() = Some(res);
            me.done_ev.set();
        });
    }

    /// Wait up to 10 seconds using `CoWaitForMultipleHandles` so COM/UI messages stay alive (Section 7.4).
    pub fn get_blocking_sta(self: &Arc<Self>) -> Option<Vec<(u32, FileEntryMeta)>> {
        self.start_prefetch();
        if let Some(ref res) = *self.entries.lock() {
            return res.as_ref().ok().cloned();
        }
        let h = self.done_ev.raw();
        let mut idx: u32 = 0;
        let _ = unsafe { CoWaitForMultipleHandles(0, 10_000, 1, &h, &mut idx) };
        self.entries
            .lock()
            .as_ref()
            .and_then(|r| r.as_ref().ok().cloned())
    }
}

#[repr(C)]
pub struct SlimDataObject {
    vtbl_data: *const IDataObjectVtbl,
    vtbl_async: *const IDataObjectAsyncCapabilityVtbl,
    ref_count: AtomicU32,
    provider: Arc<dyn RemoteFileProvider>,
    origin: NodeId,
    seq: u64,
    offer_id: u64,
    preferred_effect: u32,
    loader: Arc<ManifestLoader>,
    async_mode: AtomicBool,
    in_operation: AtomicBool,
    done_notified: AtomicBool,
}

static DATA_OBJ_VTBL: IDataObjectVtbl = IDataObjectVtbl {
    query_interface: dobj_qi,
    add_ref: dobj_add_ref,
    release: dobj_release,
    get_data: dobj_get_data,
    get_data_here: dobj_get_data_here,
    query_get_data: dobj_query_get_data,
    get_canonical_format_etc: dobj_get_canonical,
    set_data: dobj_set_data,
    enum_format_etc: dobj_enum_format_etc,
    d_advise: dobj_d_advise,
    d_unadvise: dobj_d_unadvise,
    enum_d_advise: dobj_enum_d_advise,
};

static ASYNC_CAP_VTBL: IDataObjectAsyncCapabilityVtbl = IDataObjectAsyncCapabilityVtbl {
    query_interface: async_qi,
    add_ref: async_add_ref,
    release: async_release,
    set_async_mode: async_set_mode,
    get_async_mode: async_get_mode,
    start_operation: async_start_op,
    in_operation: async_in_op,
    end_operation: async_end_op,
};

impl SlimDataObject {
    /// Construct a new virtual-file `IDataObject` (strictly WITHOUT `CF_HDROP`, per Section 7.4/7.6).
    /// Immediately begins prefetching the remote file manifest in background.
    pub fn create_raw(
        provider: Arc<dyn RemoteFileProvider>,
        origin: NodeId,
        seq: u64,
        offer_id: u64,
        is_cut: bool,
        allow_cut_delete: bool,
    ) -> *mut c_void {
        let loader = ManifestLoader::new(provider.clone(), origin, offer_id);
        loader.start_prefetch();
        let preferred_effect = if is_cut && allow_cut_delete {
            DROPEFFECT_MOVE
        } else {
            DROPEFFECT_COPY
        };
        let obj = Box::new(Self {
            vtbl_data: &DATA_OBJ_VTBL,
            vtbl_async: &ASYNC_CAP_VTBL,
            ref_count: AtomicU32::new(1),
            provider,
            origin,
            seq,
            offer_id,
            preferred_effect,
            loader,
            async_mode: AtomicBool::new(true), // Async mode supported by default
            in_operation: AtomicBool::new(false),
            done_notified: AtomicBool::new(false),
        });
        Box::into_raw(obj) as *mut c_void
    }

    /// Install this `SlimDataObject` onto the Windows clipboard via `OleSetClipboard` (STA thread only).
    pub fn install_on_clipboard(
        provider: Arc<dyn RemoteFileProvider>,
        origin: NodeId,
        seq: u64,
        offer_id: u64,
        is_cut: bool,
        allow_cut_delete: bool,
    ) -> bool {
        let raw = Self::create_raw(provider, origin, seq, offer_id, is_cut, allow_cut_delete);
        let hr = unsafe { OleSetClipboard(raw) };
        // OleSetClipboard takes its own AddRef on success; release our local ownership ref.
        unsafe { com_release_raw(raw) };
        hr >= 0
    }
}

fn supported_format_list() -> Vec<FORMATETC> {
    let ids = format_ids();
    let make = |cf: u32, tymed: u32| FORMATETC {
        cfFormat: cf as u16,
        ptd: ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT,
        lindex: -1,
        tymed,
    };
    // Advertise ONLY FileGroupDescriptorW, FileContents, PreferredDropEffect, SlimKVM.Origin.
    // Explicitly DO NOT advertise CF_HDROP (Section 7.4 / 7.6).
    alloc::vec![
        make(ids.file_descriptor_w, TYMED_HGLOBAL as u32),
        make(ids.file_contents, TYMED_ISTREAM as u32),
        make(ids.preferred_drop_effect, TYMED_HGLOBAL as u32),
        make(ids.origin, TYMED_HGLOBAL as u32),
    ]
}

unsafe extern "system" fn dobj_qi(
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
    let me = unsafe { &*(this as *const SlimDataObject) };
    if guid_eq(iid, &IID_IUNKNOWN) || guid_eq(iid, &IID_IDATAOBJECT) {
        unsafe {
            *ppv = this;
            dobj_add_ref(this);
        }
        S_OK
    } else if guid_eq(iid, &IID_IDATAOBJECT_ASYNC_CAPABILITY) {
        let async_ptr = (&me.vtbl_async as *const *const IDataObjectAsyncCapabilityVtbl) as *mut c_void;
        unsafe {
            *ppv = async_ptr;
            dobj_add_ref(this);
        }
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "system" fn dobj_add_ref(this: *mut c_void) -> u32 {
    let me = unsafe { &*(this as *const SlimDataObject) };
    me.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn dobj_release(this: *mut c_void) -> u32 {
    let me = unsafe { &*(this as *const SlimDataObject) };
    let prev = me.ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        core::sync::atomic::fence(Ordering::Acquire);
        unsafe { drop(Box::from_raw(this as *mut SlimDataObject)) };
        0
    } else {
        prev - 1
    }
}

unsafe extern "system" fn dobj_query_get_data(
    _this: *mut c_void,
    pformatetc: *const FORMATETC,
) -> HRESULT {
    if pformatetc.is_null() {
        return E_INVALIDARG;
    }
    let f = unsafe { &*pformatetc };
    let ids = format_ids();
    let cf = f.cfFormat as u32;
    if cf == ids.file_descriptor_w
        || cf == ids.preferred_drop_effect
        || cf == ids.origin
    {
        if (f.tymed & (TYMED_HGLOBAL as u32)) == 0 {
            return DV_E_TYMED;
        }
        S_OK
    } else if cf == ids.file_contents {
        if (f.tymed & (TYMED_ISTREAM as u32)) == 0 {
            return DV_E_TYMED;
        }
        S_OK
    } else {
        DV_E_FORMATETC
    }
}

unsafe extern "system" fn dobj_get_data(
    this: *mut c_void,
    pformatetc: *const FORMATETC,
    pmedium: *mut STGMEDIUM,
) -> HRESULT {
    if pformatetc.is_null() || pmedium.is_null() {
        return E_INVALIDARG;
    }
    let f = unsafe { &*pformatetc };
    let med = unsafe { &mut *pmedium };
    *med = unsafe { core::mem::zeroed() };

    let me = unsafe { &*(this as *const SlimDataObject) };
    let ids = format_ids();
    let cf = f.cfFormat as u32;

    if cf == ids.origin {
        if (f.tymed & (TYMED_HGLOBAL as u32)) == 0 {
            return DV_E_TYMED;
        }
        let mut marker = [0u8; 16];
        marker[..8].copy_from_slice(&me.origin.0);
        marker[8..16].copy_from_slice(&me.seq.to_le_bytes());
        med.tymed = TYMED_HGLOBAL as u32;
        med.u = STGMEDIUM_0 {
            hGlobal: make_hglobal(&marker),
        };
        return S_OK;
    }

    if cf == ids.preferred_drop_effect {
        if (f.tymed & (TYMED_HGLOBAL as u32)) == 0 {
            return DV_E_TYMED;
        }
        med.tymed = TYMED_HGLOBAL as u32;
        med.u = STGMEDIUM_0 {
            hGlobal: make_hglobal_u32(me.preferred_effect),
        };
        return S_OK;
    }

    if cf == ids.file_descriptor_w {
        if (f.tymed & (TYMED_HGLOBAL as u32)) == 0 {
            return DV_E_TYMED;
        }
        let Some(entries) = me.loader.get_blocking_sta() else {
            return E_FAIL;
        };
        let n = entries.len();
        let total_bytes = size_of::<u32>() + n * size_of::<FILEDESCRIPTORW>();
        let h = unsafe {
            GlobalAlloc((GMEM_MOVEABLE | GMEM_ZEROINIT) as GLOBAL_ALLOC_FLAGS, total_bytes.max(size_of::<FILEGROUPDESCRIPTORW>()))
        };
        if h.is_null() {
            return E_FAIL;
        }
        let p = unsafe { GlobalLock(h) as *mut FILEGROUPDESCRIPTORW };
        if p.is_null() {
            return E_FAIL;
        }
        unsafe {
            ptr::write_unaligned(&raw mut (*p).cItems, n as u32);
            let fgd_base = (&raw mut (*p).fgd) as *mut FILEDESCRIPTORW;
            for (i, (_, e)) in entries.iter().enumerate() {
                let mut fd: FILEDESCRIPTORW = core::mem::zeroed();
                fd.dwFlags = (FD_ATTRIBUTES | FD_FILESIZE | FD_WRITESTIME | FD_PROGRESSUI | FD_UNICODE) as u32;
                fd.dwFileAttributes = e.attrs;
                fd.nFileSizeHigh = (e.size >> 32) as u32;
                fd.nFileSizeLow = e.size as u32;
                fd.ftLastWriteTime = FILETIME {
                    dwLowDateTime: e.mtime as u32,
                    dwHighDateTime: (e.mtime >> 32) as u32,
                };
                let mut name_buf = [0u16; 260];
                wstr::copy_wide_fixed(&mut name_buf, &e.rel_path);
                fd.cFileName = name_buf;
                ptr::write_unaligned(fgd_base.add(i), fd);
            }
            GlobalUnlock(h);
        }
        med.tymed = TYMED_HGLOBAL as u32;
        med.u = STGMEDIUM_0 { hGlobal: h };
        return S_OK;
    }

    if cf == ids.file_contents {
        if (f.tymed & (TYMED_ISTREAM as u32)) == 0 {
            return DV_E_TYMED;
        }
        if f.lindex < 0 {
            return DV_E_LINDEX;
        }
        let Some(entries) = me.loader.get_blocking_sta() else {
            return E_FAIL;
        };
        let Some((orig_index, entry)) = entries.get(f.lindex as usize).cloned() else {
            return DV_E_LINDEX;
        };
        // Create SlimNetStream on dedicated MTA thread and marshal via IGlobalInterfaceTable (Section 7.4 v1.1)!
        let stm = create_mta_marshaled_stream(
            me.provider.clone(),
            me.origin,
            me.offer_id,
            orig_index,
            entry,
        );
        if stm.is_null() {
            return E_FAIL;
        }
        med.tymed = TYMED_ISTREAM as u32;
        med.u = STGMEDIUM_0 { pstm: stm };
        return S_OK;
    }

    DV_E_FORMATETC
}

unsafe extern "system" fn dobj_get_data_here(
    _: *mut c_void,
    _: *const FORMATETC,
    _: *mut STGMEDIUM,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn dobj_get_canonical(
    _: *mut c_void,
    pformatetc_in: *const FORMATETC,
    pformatetc_out: *mut FORMATETC,
) -> HRESULT {
    if !pformatetc_out.is_null() && !pformatetc_in.is_null() {
        unsafe {
            *pformatetc_out = *pformatetc_in;
            (*pformatetc_out).ptd = ptr::null_mut();
        }
    }
    DATA_S_SAMEFORMATETC
}

unsafe extern "system" fn dobj_set_data(
    this: *mut c_void,
    pformatetc: *const FORMATETC,
    pmedium: *const STGMEDIUM,
    f_release: BOOL,
) -> HRESULT {
    if pformatetc.is_null() || pmedium.is_null() {
        return E_INVALIDARG;
    }
    let f = unsafe { &*pformatetc };
    let med = unsafe { &*pmedium };
    let me = unsafe { &*(this as *const SlimDataObject) };
    let ids = format_ids();
    let cf = f.cfFormat as u32;

    if (cf == ids.performed_drop_effect || cf == ids.paste_succeeded)
        && (med.tymed & (TYMED_HGLOBAL as u32)) != 0
    {
        let h = unsafe { med.u.hGlobal };
        if let Some(b) = read_hglobal(h) {
            if b.len() >= 4 {
                let eff = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                let was_move = (eff & DROPEFFECT_MOVE) != 0;
                if !me.done_notified.swap(true, Ordering::AcqRel) {
                    me.provider
                        .send_file_done(me.origin, me.offer_id, was_move, true);
                }
            }
        }
        if f_release != 0 {
            unsafe {
                windows_sys::Win32::System::Ole::ReleaseStgMedium(pmedium as *mut STGMEDIUM);
            }
        }
        return S_OK;
    }

    if f_release != 0 {
        unsafe {
            windows_sys::Win32::System::Ole::ReleaseStgMedium(pmedium as *mut STGMEDIUM);
        }
    }
    S_OK
}

unsafe extern "system" fn dobj_enum_format_etc(
    _this: *mut c_void,
    dw_direction: u32,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if ppenum.is_null() {
        return E_POINTER;
    }
    // DATADIR_GET = 1
    if dw_direction != 1 {
        unsafe { *ppenum = ptr::null_mut() };
        return E_NOTIMPL;
    }
    unsafe { *ppenum = SlimEnumFormatEtc::create(supported_format_list(), 0) };
    S_OK
}

unsafe extern "system" fn dobj_d_advise(
    _: *mut c_void,
    _: *const FORMATETC,
    _: u32,
    _: *mut c_void,
    _: *mut u32,
) -> HRESULT {
    OLE_E_ADVISENOTSUPPORTED
}
unsafe extern "system" fn dobj_d_unadvise(_: *mut c_void, _: u32) -> HRESULT {
    OLE_E_ADVISENOTSUPPORTED
}
unsafe extern "system" fn dobj_enum_d_advise(_: *mut c_void, _: *mut *mut c_void) -> HRESULT {
    OLE_E_ADVISENOTSUPPORTED
}

// ---------- IDataObjectAsyncCapability thunks (offset -size_of::<usize>()) ----------

#[inline]
unsafe fn async_to_main(this_async: *mut c_void) -> *mut c_void {
    unsafe { (this_async as *mut u8).sub(size_of::<*const c_void>()) as *mut c_void }
}

unsafe extern "system" fn async_qi(
    this_async: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    unsafe { dobj_qi(async_to_main(this_async), riid, ppv) }
}

unsafe extern "system" fn async_add_ref(this_async: *mut c_void) -> u32 {
    unsafe { dobj_add_ref(async_to_main(this_async)) }
}

unsafe extern "system" fn async_release(this_async: *mut c_void) -> u32 {
    unsafe { dobj_release(async_to_main(this_async)) }
}

unsafe extern "system" fn async_set_mode(this_async: *mut c_void, f_do_op_async: BOOL) -> HRESULT {
    let me = unsafe { &*(async_to_main(this_async) as *const SlimDataObject) };
    me.async_mode.store(f_do_op_async != 0, Ordering::Release);
    S_OK
}

unsafe extern "system" fn async_get_mode(this_async: *mut c_void, pf_is_op_async: *mut BOOL) -> HRESULT {
    if pf_is_op_async.is_null() {
        return E_POINTER;
    }
    let me = unsafe { &*(async_to_main(this_async) as *const SlimDataObject) };
    unsafe {
        *pf_is_op_async = if me.async_mode.load(Ordering::Acquire) {
            1
        } else {
            0
        };
    }
    S_OK
}

unsafe extern "system" fn async_start_op(this_async: *mut c_void, _pbc: *mut c_void) -> HRESULT {
    let me = unsafe { &*(async_to_main(this_async) as *const SlimDataObject) };
    me.in_operation.store(true, Ordering::Release);
    S_OK
}

unsafe extern "system" fn async_in_op(this_async: *mut c_void, pf_in_async_op: *mut BOOL) -> HRESULT {
    if pf_in_async_op.is_null() {
        return E_POINTER;
    }
    let me = unsafe { &*(async_to_main(this_async) as *const SlimDataObject) };
    unsafe {
        *pf_in_async_op = if me.in_operation.load(Ordering::Acquire) {
            1
        } else {
            0
        };
    }
    S_OK
}

unsafe extern "system" fn async_end_op(
    this_async: *mut c_void,
    hresult: HRESULT,
    _pbc: *mut c_void,
    dw_effects: u32,
) -> HRESULT {
    let me = unsafe { &*(async_to_main(this_async) as *const SlimDataObject) };
    me.in_operation.store(false, Ordering::Release);
    let succeeded = hresult >= 0 && dw_effects != 0;
    let was_move = (dw_effects & DROPEFFECT_MOVE) != 0;
    if !me.done_notified.swap(true, Ordering::AcqRel) {
        me.provider
            .send_file_done(me.origin, me.offer_id, was_move, succeeded);
    }
    S_OK
}
