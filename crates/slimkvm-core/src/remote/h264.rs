use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr;
use windows_sys::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows_sys::core::{GUID, HRESULT};

use crate::remote::{ComObj, ComPtr, com_qi, com_release, get_proc, load_dll};

// SDK-verified Media Foundation IIDs & GUIDs (Windows SDK 10.0.26100.0)
const IID_IMFTRANSFORM: GUID = GUID::from_u128(0xbf94c121_5b05_4e6f_8000_ba598961414d);
const IID_IMFMEDIAEVENTGENERATOR: GUID = GUID::from_u128(0x2cd0bd52_bcd5_4b89_b62c_eadc0c031e7d);
const IID_ICODECAPI: GUID = GUID::from_u128(0x901db4c7_31ce_41a2_85dc_8fa0bf41b8da);

const MFT_CATEGORY_VIDEO_ENCODER: GUID = GUID::from_u128(0xf79eac7d_e545_4387_bdee_d647d7bde42a);
const MF_MEDIA_TYPE_VIDEO: GUID = GUID::from_u128(0x73646976_0000_0010_8000_00aa00389b71);
// DEFINE_MEDIATYPE_GUID(FCC('H264')) => 0x34363248, ...
const MF_VIDEO_FORMAT_H264: GUID = GUID::from_u128(0x34363248_0000_0010_8000_00aa00389b71);
// DEFINE_MEDIATYPE_GUID(FCC('NV12')) => 0x3231564E, ...
const MF_VIDEO_FORMAT_NV12: GUID = GUID::from_u128(0x3231564e_0000_0010_8000_00aa00389b71);

const MF_MT_MAJOR_TYPE: GUID = GUID::from_u128(0x48eba18e_f8c9_4687_bf11_0a74c9f96a8f);
const MF_MT_SUBTYPE: GUID = GUID::from_u128(0xf7e34c9a_42e8_4714_b74b_cb29d72c35e5);
const MF_MT_AVG_BITRATE: GUID = GUID::from_u128(0x20332624_fb0d_4d9e_bd0d_cbf6786c102e);
const MF_MT_INTERLACE_MODE: GUID = GUID::from_u128(0xe2724bb8_e676_4806_b4b2_a8d6efb44ccd);
const MF_MT_FRAME_SIZE: GUID = GUID::from_u128(0x1652c33d_d6b2_4012_b834_72030849a37d);
const MF_MT_FRAME_RATE: GUID = GUID::from_u128(0xc459a2e8_3d2c_4e44_b132_fee5156c7bb0);
const MF_MT_PIXEL_ASPECT_RATIO: GUID = GUID::from_u128(0xc6376a1e_8d0a_4027_be45_6d9a0ad39bb6);
const MF_MT_MPEG2_PROFILE: GUID = GUID::from_u128(0xad76a80b_2d5c_4e0b_b375_64e520137036);
const MF_MT_DEFAULT_STRIDE: GUID = GUID::from_u128(0x644b4e48_1e02_4516_b0eb_c01ca9d49ac6);

const MF_TRANSFORM_ASYNC: GUID = GUID::from_u128(0xf81a699a_649a_497d_8c73_29f8fed6ad7a);
const MF_TRANSFORM_ASYNC_UNLOCK: GUID = GUID::from_u128(0xe5666d6b_3422_4eb6_a421_da7db1f8e207);

const CODECAPI_AVLOWLATENCYMODE: GUID = GUID::from_u128(0x9c27891a_ed7a_40e1_88e8_b22727a024ee);
const CODECAPI_AVENC_COMMON_RATE_CONTROL_MODE: GUID =
    GUID::from_u128(0x1c0608e9_370c_4710_8a58_cb6181c42423);
const CODECAPI_AVENC_COMMON_MEAN_BITRATE: GUID =
    GUID::from_u128(0xf7222374_2144_4815_b550_a37f8e12ee52);
const CODECAPI_AVENC_COMMON_QUALITY_VS_SPEED: GUID =
    GUID::from_u128(0x98332df8_03cd_476b_89fa_3f9e442dec9f);
const CODECAPI_AVENC_MPV_GOP_SIZE: GUID = GUID::from_u128(0x95f31b26_95a4_41aa_9303_246a7fc6eef1);
const CODECAPI_AVENC_MPV_DEFAULT_B_PICTURE_COUNT: GUID =
    GUID::from_u128(0x8d390aac_dc5c_4200_b57f_814d04babab2);
const CODECAPI_AVENC_VIDEO_FORCE_KEY_FRAME: GUID =
    GUID::from_u128(0x398c1b98_8353_475a_9ef2_8f265d260345);

const MF_VERSION_WIN8: u32 = (0x0002 << 16) | 0x0070;
const MF_VERSION_VISTA: u32 = (0x0001 << 16) | 0x0070;
const MFSTARTUP_NOSOCKET: u32 = 1;

const MFT_ENUM_FLAG_SYNCMFT: u32 = 0x01;
const MFT_ENUM_FLAG_ASYNCMFT: u32 = 0x02;
const MFT_ENUM_FLAG_HARDWARE: u32 = 0x04;
const MFT_ENUM_FLAG_SORTANDFILTER: u32 = 0x40;

const MFT_OUTPUT_STREAM_PROVIDES_SAMPLES: u32 = 0x100;
const MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES: u32 = 0x200;

const MFT_MESSAGE_NOTIFY_BEGIN_STREAMING: u32 = 0x1000_0000;
const MFT_MESSAGE_NOTIFY_START_OF_STREAM: u32 = 0x1000_0003;

const ME_TRANSFORM_NEED_INPUT: u32 = 601;
const ME_TRANSFORM_HAVE_OUTPUT: u32 = 602;
const MF_EVENT_FLAG_NO_WAIT: u32 = 1;

const MF_E_NO_EVENTS_AVAILABLE: HRESULT = 0xC00D3E80u32 as i32;
const MF_E_TRANSFORM_STREAM_CHANGE: HRESULT = 0xC00D6D61u32 as i32;
const MF_E_TRANSFORM_NEED_MORE_INPUT: HRESULT = 0xC00D6D72u32 as i32;

#[repr(C)]
struct MftRegisterTypeInfo {
    major_type: GUID,
    subtype: GUID,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
struct MftOutputStreamInfo {
    flags: u32,
    cb_size: u32,
    cb_alignment: u32,
}

#[repr(C)]
struct MftOutputDataBuffer {
    stream_id: u32,
    sample: *mut c_void,
    status: u32,
    events: *mut c_void,
}

/// 24-byte x64 VARIANT for ICodecAPI::SetValue (VT_UI4 = 19, VT_BOOL = 11)
#[repr(C)]
struct Variant24 {
    vt: u16,
    r1: u16,
    r2: u16,
    r3: u16,
    val: u64,
    pad: u64,
}

type FnMfStartup = unsafe extern "system" fn(u32, u32) -> HRESULT;
type FnMfShutdown = unsafe extern "system" fn() -> HRESULT;
type FnMftEnumEx = unsafe extern "system" fn(
    GUID,
    u32,
    *const MftRegisterTypeInfo,
    *const MftRegisterTypeInfo,
    *mut *mut *mut c_void,
    *mut u32,
) -> HRESULT;
type FnMfCreateMediaType = unsafe extern "system" fn(*mut *mut c_void) -> HRESULT;
type FnMfCreateSample = unsafe extern "system" fn(*mut *mut c_void) -> HRESULT;
type FnMfCreateMemoryBuffer = unsafe extern "system" fn(u32, *mut *mut c_void) -> HRESULT;

struct MfProcs {
    shutdown: FnMfShutdown,
    enum_ex: FnMftEnumEx,
    create_mt: FnMfCreateMediaType,
    create_sample: FnMfCreateSample,
    create_buf: FnMfCreateMemoryBuffer,
}

fn load_mf_procs() -> Option<MfProcs> {
    let dll = load_dll("mfplat.dll");
    unsafe {
        let startup: FnMfStartup = core::mem::transmute(get_proc(dll, b"MFStartup\0")?);
        let shutdown: FnMfShutdown = core::mem::transmute(get_proc(dll, b"MFShutdown\0")?);
        let enum_ex: FnMftEnumEx = core::mem::transmute(get_proc(dll, b"MFTEnumEx\0")?);
        let create_mt: FnMfCreateMediaType =
            core::mem::transmute(get_proc(dll, b"MFCreateMediaType\0")?);
        let create_sample: FnMfCreateSample =
            core::mem::transmute(get_proc(dll, b"MFCreateSample\0")?);
        let create_buf: FnMfCreateMemoryBuffer =
            core::mem::transmute(get_proc(dll, b"MFCreateMemoryBuffer\0")?);

        if startup(MF_VERSION_WIN8, MFSTARTUP_NOSOCKET) < 0
            && startup(MF_VERSION_VISTA, MFSTARTUP_NOSOCKET) < 0
        {
            return None;
        }
        Some(MfProcs {
            shutdown,
            enum_ex,
            create_mt,
            create_sample,
            create_buf,
        })
    }
}

unsafe fn attr_set_guid(attr: *mut c_void, key: &GUID, val: &GUID) -> HRESULT {
    unsafe {
        let vtbl = (*(attr as *const ComObj)).vtbl;
        let f: unsafe extern "system" fn(*mut c_void, *const GUID, *const GUID) -> HRESULT =
            core::mem::transmute(*vtbl.add(24));
        f(attr, key, val)
    }
}

unsafe fn attr_set_u32(attr: *mut c_void, key: &GUID, val: u32) -> HRESULT {
    unsafe {
        let vtbl = (*(attr as *const ComObj)).vtbl;
        let f: unsafe extern "system" fn(*mut c_void, *const GUID, u32) -> HRESULT =
            core::mem::transmute(*vtbl.add(21));
        f(attr, key, val)
    }
}

unsafe fn attr_set_u64(attr: *mut c_void, key: &GUID, val: u64) -> HRESULT {
    unsafe {
        let vtbl = (*(attr as *const ComObj)).vtbl;
        let f: unsafe extern "system" fn(*mut c_void, *const GUID, u64) -> HRESULT =
            core::mem::transmute(*vtbl.add(22));
        f(attr, key, val)
    }
}

unsafe fn attr_get_u32(attr: *mut c_void, key: &GUID) -> Option<u32> {
    let mut v = 0u32;
    let hr = unsafe {
        let vtbl = (*(attr as *const ComObj)).vtbl;
        let f: unsafe extern "system" fn(*mut c_void, *const GUID, *mut u32) -> HRESULT =
            core::mem::transmute(*vtbl.add(7));
        f(attr, key, &mut v)
    };
    if hr >= 0 { Some(v) } else { None }
}

unsafe fn codec_set_u32(api: *mut c_void, key: &GUID, val: u32) -> bool {
    let v = Variant24 {
        vt: 19, // VT_UI4
        r1: 0,
        r2: 0,
        r3: 0,
        val: val as u64,
        pad: 0,
    };
    unsafe {
        let vtbl = (*(api as *const ComObj)).vtbl;
        let f: unsafe extern "system" fn(*mut c_void, *const GUID, *const Variant24) -> HRESULT =
            core::mem::transmute(*vtbl.add(9));
        f(api, key, &v) >= 0
    }
}

unsafe fn codec_set_bool(api: *mut c_void, key: &GUID, val: bool) -> bool {
    let v = Variant24 {
        vt: 11, // VT_BOOL
        r1: 0,
        r2: 0,
        r3: 0,
        val: if val { 0xFFFF } else { 0 }, // VARIANT_TRUE = -1 (i16)
        pad: 0,
    };
    unsafe {
        let vtbl = (*(api as *const ComObj)).vtbl;
        let f: unsafe extern "system" fn(*mut c_void, *const GUID, *const Variant24) -> HRESULT =
            core::mem::transmute(*vtbl.add(9));
        f(api, key, &v) >= 0
    }
}

pub struct EncodedH264 {
    pub is_keyframe: bool,
    pub data: Vec<u8>,
}

/// Low-latency Windows Media Foundation H.264 encoder (Hardware GPU first, Microsoft Software MFT fallback).
pub struct MfH264Encoder {
    procs: MfProcs,
    co_uninit: bool,
    mft: ComPtr,
    codec_api: Option<ComPtr>,
    ev_gen: Option<ComPtr>,
    is_async: bool,
    pub is_hardware: bool,
    pending_need_input: u32,
    provides_samples: bool,
    out_buf_min_size: u32,
    width: u32,
    height: u32,
    fps: u32,
    frame_idx: u64,
    cached_sps: Vec<u8>,
    cached_pps: Vec<u8>,
}

impl MfH264Encoder {
    #[inline(never)]
    pub fn new(width: u32, height: u32, fps: u32, bitrate_kbps: u32) -> Option<Self> {
        let w = (width & !1).max(320);
        let h = (height & !1).max(180);
        let fps = fps.clamp(10, 60);
        let bitrate_bps = bitrate_kbps.clamp(500, 30_000) * 1000;

        let co_hr = unsafe { CoInitializeEx(ptr::null(), COINIT_MULTITHREADED as u32) };
        let co_uninit = co_hr == 0 || co_hr == 1;

        let Some(procs) = load_mf_procs() else {
            if co_uninit {
                unsafe { CoUninitialize() };
            }
            return None;
        };

        // Pass 1: Hardware GPU encoders (NVENC / Intel QSV / AMD AMF)
        if let Some(enc) = Self::try_enumerate(
            &procs,
            co_uninit,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            true,
            w,
            h,
            fps,
            bitrate_bps,
        ) {
            return Some(enc);
        }

        // Pass 2: Built-in Microsoft Software H.264 MFT (zero GPU requirement, works everywhere)
        if let Some(enc) = Self::try_enumerate(
            &procs,
            co_uninit,
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            false,
            w,
            h,
            fps,
            bitrate_bps,
        ) {
            return Some(enc);
        }

        unsafe { (procs.shutdown)() };
        if co_uninit {
            unsafe { CoUninitialize() };
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn try_enumerate(
        procs: &MfProcs,
        co_uninit: bool,
        flags: u32,
        is_hw: bool,
        w: u32,
        h: u32,
        fps: u32,
        bitrate_bps: u32,
    ) -> Option<Self> {
        let in_info = MftRegisterTypeInfo {
            major_type: MF_MEDIA_TYPE_VIDEO,
            subtype: MF_VIDEO_FORMAT_NV12,
        };
        let out_info = MftRegisterTypeInfo {
            major_type: MF_MEDIA_TYPE_VIDEO,
            subtype: MF_VIDEO_FORMAT_H264,
        };
        let mut acts_ptr: *mut *mut c_void = ptr::null_mut();
        let mut count: u32 = 0;
        let hr = unsafe {
            (procs.enum_ex)(
                MFT_CATEGORY_VIDEO_ENCODER,
                flags,
                &in_info,
                &out_info,
                &mut acts_ptr,
                &mut count,
            )
        };
        if hr < 0 || acts_ptr.is_null() || count == 0 {
            return None;
        }

        let mut chosen: Option<Self> = None;
        for i in 0..(count as usize) {
            let act = unsafe { *acts_ptr.add(i) };
            if act.is_null() {
                continue;
            }
            if chosen.is_none() {
                chosen = Self::try_activate_one(procs, co_uninit, act, is_hw, w, h, fps, bitrate_bps);
            }
            unsafe { com_release(act) };
        }
        unsafe { CoTaskMemFree(acts_ptr as *const c_void) };
        chosen
    }

    #[allow(clippy::too_many_arguments)]
    fn try_activate_one(
        procs: &MfProcs,
        co_uninit: bool,
        act: *mut c_void,
        is_hw: bool,
        w: u32,
        h: u32,
        fps: u32,
        bitrate_bps: u32,
    ) -> Option<Self> {
        // IMFActivate[33] = ActivateObject
        let mut mft_ptr: *mut c_void = ptr::null_mut();
        let hr = unsafe {
            let vtbl = (*(act as *const ComObj)).vtbl;
            let activate: unsafe extern "system" fn(
                *mut c_void,
                *const GUID,
                *mut *mut c_void,
            ) -> HRESULT = core::mem::transmute(*vtbl.add(33));
            activate(act, &IID_IMFTRANSFORM, &mut mft_ptr)
        };
        if hr < 0 || mft_ptr.is_null() {
            return None;
        }
        let mft = ComPtr(mft_ptr);

        // Unlock async MFTs if MF_TRANSFORM_ASYNC == 1
        let mut is_async = false;
        unsafe {
            let vtbl = (*(mft.0 as *const ComObj)).vtbl;
            let get_attrs: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                core::mem::transmute(*vtbl.add(8));
            let mut attrs_ptr: *mut c_void = ptr::null_mut();
            if get_attrs(mft.0, &mut attrs_ptr) >= 0 && !attrs_ptr.is_null() {
                let attrs = ComPtr(attrs_ptr);
                if attr_get_u32(attrs.0, &MF_TRANSFORM_ASYNC).unwrap_or(0) != 0 {
                    if attr_set_u32(attrs.0, &MF_TRANSFORM_ASYNC_UNLOCK, 1) < 0 {
                        return None;
                    }
                    is_async = true;
                }
                let _ = attr_set_u32(attrs.0, &CODECAPI_AVLOWLATENCYMODE, 1);
            }
        }

        // Configure ICodecAPI for zero-B-frame low-latency streaming
        let codec_api = unsafe { com_qi(mft.0, &IID_ICODECAPI) };
        if let Some(ref api) = codec_api {
            unsafe {
                let _ = codec_set_bool(api.0, &CODECAPI_AVLOWLATENCYMODE, true);
                if !codec_set_u32(api.0, &CODECAPI_AVENC_COMMON_RATE_CONTROL_MODE, 4) {
                    // Fallback to CBR if LowDelayVBR isn't supported
                    let _ = codec_set_u32(api.0, &CODECAPI_AVENC_COMMON_RATE_CONTROL_MODE, 0);
                }
                let _ = codec_set_u32(api.0, &CODECAPI_AVENC_COMMON_MEAN_BITRATE, bitrate_bps);
                let _ = codec_set_u32(api.0, &CODECAPI_AVENC_MPV_DEFAULT_B_PICTURE_COUNT, 0);
                let _ = codec_set_u32(api.0, &CODECAPI_AVENC_MPV_GOP_SIZE, fps * 2);
                let _ = codec_set_u32(api.0, &CODECAPI_AVENC_COMMON_QUALITY_VS_SPEED, 25);
            }
        }

        let frame_size = ((w as u64) << 32) | (h as u64);
        let frame_rate = ((fps as u64) << 32) | 1u64;
        let par = (1u64 << 32) | 1u64;

        // 1. Set Output Type (H.264) FIRST — try Baseline(66), then Main(77), then default
        let mut out_set = false;
        for prof in [Some(66u32), Some(77u32), None] {
            let mut mt_ptr: *mut c_void = ptr::null_mut();
            if unsafe { (procs.create_mt)(&mut mt_ptr) } < 0 || mt_ptr.is_null() {
                continue;
            }
            let mt = ComPtr(mt_ptr);
            unsafe {
                let _ = attr_set_guid(mt.0, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
                let _ = attr_set_guid(mt.0, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_H264);
                let _ = attr_set_u32(mt.0, &MF_MT_AVG_BITRATE, bitrate_bps);
                let _ = attr_set_u32(mt.0, &MF_MT_INTERLACE_MODE, 2); // Progressive
                let _ = attr_set_u64(mt.0, &MF_MT_FRAME_SIZE, frame_size);
                let _ = attr_set_u64(mt.0, &MF_MT_FRAME_RATE, frame_rate);
                let _ = attr_set_u64(mt.0, &MF_MT_PIXEL_ASPECT_RATIO, par);
                if let Some(p) = prof {
                    let _ = attr_set_u32(mt.0, &MF_MT_MPEG2_PROFILE, p);
                }
                // IMFTransform[16] = SetOutputType
                let vtbl = (*(mft.0 as *const ComObj)).vtbl;
                let set_out: unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32) -> HRESULT =
                    core::mem::transmute(*vtbl.add(16));
                if set_out(mft.0, 0, mt.0, 0) >= 0 {
                    out_set = true;
                    break;
                }
            }
        }
        if !out_set {
            return None;
        }

        // 2. Set Input Type (NV12)
        let mut in_mt_ptr: *mut c_void = ptr::null_mut();
        if unsafe { (procs.create_mt)(&mut in_mt_ptr) } < 0 || in_mt_ptr.is_null() {
            return None;
        }
        let in_mt = ComPtr(in_mt_ptr);
        let in_ok = unsafe {
            let _ = attr_set_guid(in_mt.0, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
            let _ = attr_set_guid(in_mt.0, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_NV12);
            let _ = attr_set_u32(in_mt.0, &MF_MT_INTERLACE_MODE, 2);
            let _ = attr_set_u64(in_mt.0, &MF_MT_FRAME_SIZE, frame_size);
            let _ = attr_set_u64(in_mt.0, &MF_MT_FRAME_RATE, frame_rate);
            let _ = attr_set_u64(in_mt.0, &MF_MT_PIXEL_ASPECT_RATIO, par);
            let _ = attr_set_u32(in_mt.0, &MF_MT_DEFAULT_STRIDE, w);
            // IMFTransform[15] = SetInputType
            let vtbl = (*(mft.0 as *const ComObj)).vtbl;
            let set_in: unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32) -> HRESULT =
                core::mem::transmute(*vtbl.add(15));
            set_in(mft.0, 0, in_mt.0, 0) >= 0
        };
        if !in_ok {
            return None;
        }

        // Re-apply low-latency & zero B-frames after media types are locked in
        if let Some(ref api) = codec_api {
            unsafe {
                let _ = codec_set_bool(api.0, &CODECAPI_AVLOWLATENCYMODE, true);
                let _ = codec_set_u32(api.0, &CODECAPI_AVENC_MPV_DEFAULT_B_PICTURE_COUNT, 0);
            }
        }

        let ev_gen = if is_async {
            Some(unsafe { com_qi(mft.0, &IID_IMFMEDIAEVENTGENERATOR)? })
        } else {
            None
        };

        // Start streaming
        unsafe {
            let vtbl = (*(mft.0 as *const ComObj)).vtbl;
            let proc_msg: unsafe extern "system" fn(*mut c_void, u32, usize) -> HRESULT =
                core::mem::transmute(*vtbl.add(23));
            let _ = proc_msg(mft.0, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = proc_msg(mft.0, MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
        }

        let (provides_samples, out_buf_min_size) = Self::query_out_stream_info(mft.0);

        Some(Self {
            procs: MfProcs {
                shutdown: procs.shutdown,
                enum_ex: procs.enum_ex,
                create_mt: procs.create_mt,
                create_sample: procs.create_sample,
                create_buf: procs.create_buf,
            },
            co_uninit,
            mft,
            codec_api,
            ev_gen,
            is_async,
            is_hardware: is_hw,
            pending_need_input: 0,
            provides_samples,
            out_buf_min_size,
            width: w,
            height: h,
            fps,
            frame_idx: 0,
            cached_sps: Vec::new(),
            cached_pps: Vec::new(),
        })
    }

    fn query_out_stream_info(mft: *mut c_void) -> (bool, u32) {
        let mut info = MftOutputStreamInfo::default();
        unsafe {
            let vtbl = (*(mft as *const ComObj)).vtbl;
            let get_info: unsafe extern "system" fn(*mut c_void, u32, *mut MftOutputStreamInfo) -> HRESULT =
                core::mem::transmute(*vtbl.add(7));
            let _ = get_info(mft, 0, &mut info);
        }
        let provides =
            (info.flags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES))
                != 0;
        (provides, info.cb_size.max(512 * 1024))
    }

    fn make_input_sample(&mut self, nv12: &[u8]) -> Option<ComPtr> {
        let mut buf_ptr: *mut c_void = ptr::null_mut();
        if unsafe { (self.procs.create_buf)(nv12.len() as u32, &mut buf_ptr) } < 0 || buf_ptr.is_null() {
            return None;
        }
        let buf = ComPtr(buf_ptr);

        unsafe {
            let bvtbl = (*(buf.0 as *const ComObj)).vtbl;
            let lock: unsafe extern "system" fn(*mut c_void, *mut *mut u8, *mut u32, *mut u32) -> HRESULT =
                core::mem::transmute(*bvtbl.add(3));
            let unlock: unsafe extern "system" fn(*mut c_void) -> HRESULT =
                core::mem::transmute(*bvtbl.add(4));
            let set_len: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT =
                core::mem::transmute(*bvtbl.add(6));

            let mut dst: *mut u8 = ptr::null_mut();
            if lock(buf.0, &mut dst, ptr::null_mut(), ptr::null_mut()) < 0 || dst.is_null() {
                return None;
            }
            ptr::copy_nonoverlapping(nv12.as_ptr(), dst, nv12.len());
            let _ = unlock(buf.0);
            let _ = set_len(buf.0, nv12.len() as u32);
        }

        let mut samp_ptr: *mut c_void = ptr::null_mut();
        if unsafe { (self.procs.create_sample)(&mut samp_ptr) } < 0 || samp_ptr.is_null() {
            return None;
        }
        let sample = ComPtr(samp_ptr);

        let dur = 10_000_000i64 / (self.fps as i64);
        let pts = (self.frame_idx as i64) * dur;
        self.frame_idx += 1;

        unsafe {
            let svtbl = (*(sample.0 as *const ComObj)).vtbl;
            let set_time: unsafe extern "system" fn(*mut c_void, i64) -> HRESULT =
                core::mem::transmute(*svtbl.add(36));
            let set_dur: unsafe extern "system" fn(*mut c_void, i64) -> HRESULT =
                core::mem::transmute(*svtbl.add(38));
            let add_buf: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT =
                core::mem::transmute(*svtbl.add(42));
            let _ = add_buf(sample.0, buf.0);
            let _ = set_time(sample.0, pts);
            let _ = set_dur(sample.0, dur);
        }
        Some(sample)
    }

    fn pull_one_output(&mut self, out_bytes: &mut Vec<u8>) -> HRESULT {
        let mut owned_sample: Option<ComPtr> = None;
        let sample_ptr = if self.provides_samples {
            ptr::null_mut()
        } else {
            let mut bp: *mut c_void = ptr::null_mut();
            let mut sp: *mut c_void = ptr::null_mut();
            if unsafe { (self.procs.create_buf)(self.out_buf_min_size, &mut bp) } < 0 || bp.is_null() {
                return -1;
            }
            let b = ComPtr(bp);
            if unsafe { (self.procs.create_sample)(&mut sp) } < 0 || sp.is_null() {
                return -1;
            }
            let s = ComPtr(sp);
            unsafe {
                let svtbl = (*(s.0 as *const ComObj)).vtbl;
                let add_buf: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT =
                    core::mem::transmute(*svtbl.add(42));
                let _ = add_buf(s.0, b.0);
            }
            let raw = s.0;
            owned_sample = Some(s);
            raw
        };

        let mut ob = MftOutputDataBuffer {
            stream_id: 0,
            sample: sample_ptr,
            status: 0,
            events: ptr::null_mut(),
        };
        let mut status: u32 = 0;

        // IMFTransform[25] = ProcessOutput
        let hr = unsafe {
            let vtbl = (*(self.mft.0 as *const ComObj)).vtbl;
            let proc_out: unsafe extern "system" fn(
                *mut c_void,
                u32,
                u32,
                *mut MftOutputDataBuffer,
                *mut u32,
            ) -> HRESULT = core::mem::transmute(*vtbl.add(25));
            proc_out(self.mft.0, 0, 1, &mut ob, &mut status)
        };
        if !ob.events.is_null() {
            unsafe { com_release(ob.events) };
        }

        if hr == MF_E_TRANSFORM_STREAM_CHANGE {
            // Re-negotiate output media type (common on first output sample!)
            unsafe {
                let vtbl = (*(self.mft.0 as *const ComObj)).vtbl;
                let get_out_avail: unsafe extern "system" fn(
                    *mut c_void,
                    u32,
                    u32,
                    *mut *mut c_void,
                ) -> HRESULT = core::mem::transmute(*vtbl.add(14));
                let set_out: unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32) -> HRESULT =
                    core::mem::transmute(*vtbl.add(16));
                let mut new_mt: *mut c_void = ptr::null_mut();
                if get_out_avail(self.mft.0, 0, 0, &mut new_mt) >= 0 && !new_mt.is_null() {
                    let mt = ComPtr(new_mt);
                    let _ = set_out(self.mft.0, 0, mt.0, 0);
                }
            }
            let (prov, min_sz) = Self::query_out_stream_info(self.mft.0);
            self.provides_samples = prov;
            self.out_buf_min_size = min_sz;
            return hr;
        }

        if hr >= 0 && !ob.sample.is_null() {
            unsafe {
                // IMFSample[41] = ConvertToContiguousBuffer
                let svtbl = (*(ob.sample as *const ComObj)).vtbl;
                let to_contig: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                    core::mem::transmute(*svtbl.add(41));
                let mut cbuf_ptr: *mut c_void = ptr::null_mut();
                if to_contig(ob.sample, &mut cbuf_ptr) >= 0 && !cbuf_ptr.is_null() {
                    let cbuf = ComPtr(cbuf_ptr);
                    let bvtbl = (*(cbuf.0 as *const ComObj)).vtbl;
                    let lock: unsafe extern "system" fn(
                        *mut c_void,
                        *mut *mut u8,
                        *mut u32,
                        *mut u32,
                    ) -> HRESULT = core::mem::transmute(*bvtbl.add(3));
                    let unlock: unsafe extern "system" fn(*mut c_void) -> HRESULT =
                        core::mem::transmute(*bvtbl.add(4));
                    let mut p: *mut u8 = ptr::null_mut();
                    let mut cur_len: u32 = 0;
                    if lock(cbuf.0, &mut p, ptr::null_mut(), &mut cur_len) >= 0
                        && !p.is_null()
                        && cur_len > 0
                    {
                        out_bytes.extend_from_slice(core::slice::from_raw_parts(p, cur_len as usize));
                        let _ = unlock(cbuf.0);
                    }
                }
                if self.provides_samples {
                    com_release(ob.sample);
                }
            }
        }
        drop(owned_sample);
        hr
    }

    /// Encode one NV12 frame into H.264 Annex-B bytes (with SPS/PPS prepended on IDR keyframes).
    #[inline(never)]
    pub fn encode_nv12(&mut self, nv12: &[u8], force_keyframe: bool) -> Option<EncodedH264> {
        let expected = (self.width as usize) * (self.height as usize) * 3 / 2;
        if nv12.len() < expected {
            return None;
        }
        if force_keyframe {
            if let Some(ref api) = self.codec_api {
                unsafe {
                    let _ = codec_set_u32(api.0, &CODECAPI_AVENC_VIDEO_FORCE_KEY_FRAME, 1);
                }
            }
        }

        let sample = self.make_input_sample(&nv12[..expected])?;
        let mut raw_out = Vec::new();

        if !self.is_async {
            // Synchronous MFT (Microsoft Software H.264 MFT)
            let hr_in = unsafe {
                let vtbl = (*(self.mft.0 as *const ComObj)).vtbl;
                let proc_in: unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32) -> HRESULT =
                    core::mem::transmute(*vtbl.add(24));
                proc_in(self.mft.0, 0, sample.0, 0)
            };
            if hr_in < 0 {
                return None;
            }
            for _ in 0..8 {
                let hr = self.pull_one_output(&mut raw_out);
                if hr == MF_E_TRANSFORM_STREAM_CHANGE {
                    continue;
                }
                if hr == MF_E_TRANSFORM_NEED_MORE_INPUT || hr < 0 {
                    break;
                }
            }
        } else {
            // Asynchronous Hardware MFT (NVENC / Intel QSV / AMD AMF)
            let ev_gen = self.ev_gen.as_ref()?.0;
            let mut fed = false;

            if self.pending_need_input > 0 {
                self.pending_need_input -= 1;
                let hr_in = unsafe {
                    let vtbl = (*(self.mft.0 as *const ComObj)).vtbl;
                    let proc_in: unsafe extern "system" fn(
                        *mut c_void,
                        u32,
                        *mut c_void,
                        u32,
                    ) -> HRESULT = core::mem::transmute(*vtbl.add(24));
                    proc_in(self.mft.0, 0, sample.0, 0)
                };
                if hr_in < 0 {
                    return None;
                }
                fed = true;
            }

            // Pump events until input is fed and output (or next need_input) arrives
            for _ in 0..16 {
                let flags = if fed && !raw_out.is_empty() {
                    MF_EVENT_FLAG_NO_WAIT
                } else {
                    0
                };
                let mut ev_ptr: *mut c_void = ptr::null_mut();
                // IMFMediaEventGenerator[3] = GetEvent
                let hr_ev = unsafe {
                    let vtbl = (*(ev_gen as *const ComObj)).vtbl;
                    let get_ev: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
                        core::mem::transmute(*vtbl.add(3));
                    get_ev(ev_gen, flags, &mut ev_ptr)
                };
                if hr_ev == MF_E_NO_EVENTS_AVAILABLE {
                    break;
                }
                if hr_ev < 0 || ev_ptr.is_null() {
                    break;
                }
                let ev = ComPtr(ev_ptr);
                let mut ev_type: u32 = 0;
                // IMFMediaEvent[33] = GetType
                unsafe {
                    let vtbl = (*(ev.0 as *const ComObj)).vtbl;
                    let get_ty: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT =
                        core::mem::transmute(*vtbl.add(33));
                    let _ = get_ty(ev.0, &mut ev_type);
                }

                if ev_type == ME_TRANSFORM_NEED_INPUT {
                    if !fed {
                        let hr_in = unsafe {
                            let vtbl = (*(self.mft.0 as *const ComObj)).vtbl;
                            let proc_in: unsafe extern "system" fn(
                                *mut c_void,
                                u32,
                                *mut c_void,
                                u32,
                            ) -> HRESULT = core::mem::transmute(*vtbl.add(24));
                            proc_in(self.mft.0, 0, sample.0, 0)
                        };
                        if hr_in < 0 {
                            return None;
                        }
                        fed = true;
                    } else {
                        // Encoder wants another frame before emitting first output (initial pipeline latency)
                        self.pending_need_input += 1;
                        if raw_out.is_empty() {
                            break;
                        }
                    }
                } else if ev_type == ME_TRANSFORM_HAVE_OUTPUT {
                    let hr = self.pull_one_output(&mut raw_out);
                    if hr == MF_E_TRANSFORM_STREAM_CHANGE {
                        let _ = self.pull_one_output(&mut raw_out);
                    }
                }
            }
        }

        if raw_out.is_empty() {
            return None;
        }
        Some(self.finalize_annex_b(raw_out))
    }

    /// Inspect Annex-B NAL units, cache SPS/PPS, detect IDR keyframes, and guarantee inband SPS+PPS on keyframes.
    fn finalize_annex_b(&mut self, raw: Vec<u8>) -> EncodedH264 {
        let mut has_sps = false;
        let mut has_pps = false;
        let mut is_key = false;

        // Locate all start codes (00 00 01 or 00 00 00 01)
        let mut starts: Vec<(usize, usize)> = Vec::new(); // (start_code_pos, nal_header_pos)
        let mut i = 0usize;
        while i + 3 < raw.len() {
            if raw[i] == 0 && raw[i + 1] == 0 {
                if raw[i + 2] == 1 {
                    starts.push((i, i + 3));
                    i += 3;
                    continue;
                } else if i + 4 < raw.len() && raw[i + 2] == 0 && raw[i + 3] == 1 {
                    starts.push((i, i + 4));
                    i += 4;
                    continue;
                }
            }
            i += 1;
        }

        for idx in 0..starts.len() {
            let (sc_pos, nal_pos) = starts[idx];
            let end_pos = if idx + 1 < starts.len() {
                starts[idx + 1].0
            } else {
                raw.len()
            };
            if nal_pos >= end_pos {
                continue;
            }
            let nal_type = raw[nal_pos] & 0x1F;
            match nal_type {
                7 => {
                    has_sps = true;
                    self.cached_sps.clear();
                    self.cached_sps.extend_from_slice(&[0, 0, 0, 1]);
                    self.cached_sps.extend_from_slice(&raw[nal_pos..end_pos]);
                }
                8 => {
                    has_pps = true;
                    self.cached_pps.clear();
                    self.cached_pps.extend_from_slice(&[0, 0, 0, 1]);
                    self.cached_pps.extend_from_slice(&raw[nal_pos..end_pos]);
                }
                5 => {
                    is_key = true;
                }
                _ => {
                    let _ = sc_pos;
                }
            }
        }

        if is_key && (!has_sps || !has_pps) && !self.cached_sps.is_empty() && !self.cached_pps.is_empty()
        {
            let mut out = Vec::with_capacity(self.cached_sps.len() + self.cached_pps.len() + raw.len());
            out.extend_from_slice(&self.cached_sps);
            out.extend_from_slice(&self.cached_pps);
            out.extend_from_slice(&raw);
            return EncodedH264 {
                is_keyframe: true,
                data: out,
            };
        }

        EncodedH264 {
            is_keyframe: is_key,
            data: raw,
        }
    }
}

impl Drop for MfH264Encoder {
    fn drop(&mut self) {
        // Drop COM pointers before MFShutdown / CoUninitialize
        self.ev_gen = None;
        self.codec_api = None;
        if !self.mft.0.is_null() {
            unsafe { com_release(self.mft.0) };
            self.mft.0 = ptr::null_mut();
        }
        unsafe { (self.procs.shutdown)() };
        if self.co_uninit {
            unsafe { CoUninitialize() };
        }
    }
}
