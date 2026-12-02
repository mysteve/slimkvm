use alloc::string::String;
use alloc::vec::Vec;

use crate::config::NodeId;
use crate::net::crypto::Aes256Gcm;
use crate::sys::net::TcpStream;
use crate::sys::perf::{self, PerfSnapshot};

/// Protocol version & capability flags.
pub const PROTO_VERSION: u16 = 1;
pub const CAP_CLIPBOARD: u32 = 1 << 0;
pub const CAP_IMAGE_PNG: u32 = 1 << 1;
pub const CAP_VIRTUAL_FILES: u32 = 1 << 2;
pub const CAP_RAW_INPUT: u32 = 1 << 3;
pub const CAP_XPRESS_HUFF: u32 = 1 << 4;
pub const CAP_REMOTE_SCREEN: u32 = 1 << 5;
pub const CAP_TELEMETRY: u32 = 1 << 6;
pub const CAP_H264_STREAM: u32 = 1 << 7;
pub const CAP_ALL: u32 = CAP_CLIPBOARD
    | CAP_IMAGE_PNG
    | CAP_VIRTUAL_FILES
    | CAP_RAW_INPUT
    | CAP_XPRESS_HUFF
    | CAP_REMOTE_SCREEN
    | CAP_TELEMETRY
    | CAP_H264_STREAM;

/// Max plaintext payload size: 2 MiB + 16 KB framing overhead (accommodates 4K JPEG frames & 1 MiB file chunks).
pub const MAX_FRAME_LEN: usize = 2 * 1024 * 1024 + 16 * 1024;
pub const MAX_CIPHERTEXT_LEN: usize = MAX_FRAME_LEN + 16;

/// Message type IDs (Section 8.3 + P2P Remote Desktop / Direct File Push / Telemetry).
pub const MSG_HELLO: u8 = 0x01;
pub const MSG_PING: u8 = 0x02;
pub const MSG_PONG: u8 = 0x82;
pub const MSG_LAYOUT_SYNC: u8 = 0x03;
pub const MSG_ENTER: u8 = 0x10;
pub const MSG_LEAVE: u8 = 0x11;
pub const MSG_MOUSE_MOVE: u8 = 0x12;
pub const MSG_MOUSE_BUTTON: u8 = 0x13;
pub const MSG_MOUSE_WHEEL: u8 = 0x14;
pub const MSG_KEY: u8 = 0x15;
pub const MSG_EDGE_HIT: u8 = 0x16;
pub const MSG_SPECIAL_ACTION: u8 = 0x17;
pub const MSG_REMOTE_ABS_MOUSE: u8 = 0x18;
pub const MSG_CLIP_OFFER: u8 = 0x20;
pub const MSG_CLIP_FETCH: u8 = 0x21;
pub const MSG_CLIP_DATA: u8 = 0xA1;
pub const MSG_FILE_LIST: u8 = 0x30;
pub const MSG_FILE_LIST_RESP: u8 = 0xB0;
pub const MSG_FILE_READ: u8 = 0x31;
pub const MSG_FILE_CHUNK: u8 = 0xB1;
pub const MSG_FILE_CANCEL: u8 = 0x32;
pub const MSG_FILE_DONE: u8 = 0xB2;
pub const MSG_FILE_PUSH_BEGIN: u8 = 0x33;
pub const MSG_FILE_PUSH_CHUNK: u8 = 0x34;
pub const MSG_FILE_PUSH_END: u8 = 0x35;
pub const MSG_FILE_PUSH_ACK: u8 = 0xB5;
pub const MSG_SCREEN_REQ: u8 = 0x40;
pub const MSG_SCREEN_FRAME: u8 = 0xC0;
pub const MSG_TELEMETRY_REQ: u8 = 0x41;
pub const MSG_TELEMETRY_RESP: u8 = 0xC1;
pub const MSG_STREAM_START: u8 = 0x42;
pub const MSG_STREAM_STOP: u8 = 0x43;
pub const MSG_STREAM_KEYFRAME: u8 = 0x44;
pub const MSG_VIDEO_FRAME: u8 = 0xC2;
pub const MSG_REKEY: u8 = 0x7E;
pub const MSG_ERROR: u8 = 0x7F;

#[derive(Copy, Clone, PartialEq, Eq)]
#[repr(u8)]
pub enum Edge {
    Left = 0,
    Right = 1,
    Top = 2,
    Bottom = 3,
}

impl Edge {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Left),
            1 => Some(Self::Right),
            2 => Some(Self::Top),
            3 => Some(Self::Bottom),
            _ => None,
        }
    }

    pub fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            Self::Top => Self::Bottom,
            Self::Bottom => Self::Top,
        }
    }
}

#[derive(Copy, Clone, PartialEq, Eq)]
pub struct MonitorRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub dpi: u16,
    pub is_primary: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct LayoutNodeEntry {
    pub node_id: NodeId,
    pub grid_x: i32,
    pub grid_y: i32,
    pub name: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ClipFormatDesc {
    pub format_id: u32,
    pub name: String,
    pub size: u64,
    pub hash: [u8; 32],
    pub compressed: bool,
    pub inline_payload: Option<Vec<u8>>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct FileEntryMeta {
    pub rel_path: String,
    pub size: u64,
    pub attrs: u32,
    pub mtime: u64,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Message {
    Hello {
        is_ack: bool,
        version: u16,
        caps: u32,
        node_id: NodeId,
        name: String,
        ctrl_port: u16,
        data_port: u16,
        monitors: Vec<MonitorRect>,
    },
    Ping {
        timestamp_us: u64,
    },
    Pong {
        timestamp_us: u64,
    },
    LayoutSync {
        version: u64,
        modified_ts: u64,
        entries: Vec<LayoutNodeEntry>,
    },
    Enter {
        edge: Edge,
        ratio_u16: u16,
        modifiers: u16,
        lock_keys: u8, // bit0=Caps, bit1=Num, bit2=Scroll
        flags: u8,     // bit0=relative_inject (raw/game mode)
    },
    Leave {
        reason: u8, // 0=edge, 1=hotkey, 2=disconnect, 3=local_priority
    },
    MouseMove {
        dx: i16,
        dy: i16,
    },
    MouseButton {
        button: u8, // 0=L, 1=R, 2=M, 3=X1, 4=X2
        down: bool,
    },
    MouseWheel {
        horizontal: bool,
        delta: i16,
    },
    Key {
        scancode: u16,
        extended: bool,
        up: bool,
    },
    EdgeHit {
        edge: Edge,
        ratio_u16: u16,
    },
    SpecialAction {
        action: u8, // 1=SAS, 2=LockScreen, 3=SwitchTo, 4=SleepNotify, 5=PrivacyScreen (1=on,0=off), 6=PrivacyAck (0=off,1=on,2=unsupported)
        param: u64,
    },
    RemoteAbsMouse {
        norm_x: u16,
        norm_y: u16,
        monitor_idx: u8,
    },
    ClipOffer {
        origin: NodeId,
        seq: u64,
        timestamp: u64,
        offer_id: u64,
        is_cut: bool,
        formats: Vec<ClipFormatDesc>,
    },
    ClipFetch {
        origin: NodeId,
        seq: u64,
        format_id: u32,
        format_name: String,
    },
    ClipData {
        origin: NodeId,
        seq: u64,
        format_id: u32,
        compressed: bool,
        chunk_index: u32,
        total_chunks: u32,
        data: Vec<u8>,
    },
    FileList {
        offer_id: u64,
    },
    FileListResp {
        offer_id: u64,
        entries: Vec<FileEntryMeta>,
    },
    FileRead {
        offer_id: u64,
        index: u32,
        offset: u64,
        len: u32,
    },
    FileChunk {
        offer_id: u64,
        index: u32,
        offset: u64,
        compressed: bool,
        eof: bool,
        data: Vec<u8>,
    },
    FileCancel {
        offer_id: u64,
        index: u32,
    },
    FileDone {
        offer_id: u64,
        was_move: bool,
        succeeded: bool,
    },
    FilePushBegin {
        transfer_id: u64,
        rel_path: String,
        total_size: u64,
    },
    FilePushChunk {
        transfer_id: u64,
        offset: u64,
        compressed: bool,
        data: Vec<u8>,
    },
    FilePushEnd {
        transfer_id: u64,
        sha256: [u8; 32],
    },
    FilePushAck {
        transfer_id: u64,
        ok: bool,
        saved_path: String,
    },
    ScreenReq {
        monitor_idx: u8,
        max_width: u16,
        quality: u8,
        last_hash: u64,
    },
    ScreenFrame {
        width: u16,
        height: u16,
        monitor_left: i32,
        monitor_top: i32,
        monitor_w: i32,
        monitor_h: i32,
        frame_hash: u64,
        unchanged: bool,
        encode_us: u32,
        jpeg_data: Vec<u8>,
    },
    TelemetryReq,
    TelemetryResp {
        snap: PerfSnapshot,
    },
    StreamStart {
        monitor_idx: u8,
        max_width: u16,
        bitrate_kbps: u32,
        fps: u8,
        codec: u8, // 0=JPEG, 1=H.264 Annex-B
    },
    StreamStop,
    StreamKeyframe,
    VideoFrame {
        codec: u8, // 0=JPEG, 1=H.264 SW, 2=H.264 HW
        flags: u8, // bit0=keyframe, bit1=dxgi
        width: u16,
        height: u16,
        encode_us: u32,
        seq: u32,
        data: Vec<u8>,
    },
    Rekey {
        generation: u32,
    },
    Error {
        code: u16,
        message: String,
    },
}

// ---------- Hand-written little-endian binary writer / reader ----------

pub struct BinWriter {
    buf: Vec<u8>,
}

impl BinWriter {
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
        }
    }

    pub fn into_vec(self) -> Vec<u8> {
        self.buf
    }

    #[inline]
    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    #[inline]
    pub fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn i16(&mut self, v: i16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn bytes_fixed(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }

    pub fn str_u16(&mut self, s: &str) {
        let b = s.as_bytes();
        let len = b.len().min(u16::MAX as usize);
        self.u16(len as u16);
        self.buf.extend_from_slice(&b[..len]);
    }

    pub fn bytes_u32(&mut self, b: &[u8]) {
        self.u32(b.len() as u32);
        self.buf.extend_from_slice(b);
    }
}

pub struct BinReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BinReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        if end > self.data.len() {
            return None;
        }
        let s = &self.data[self.pos..end];
        self.pos = end;
        Some(s)
    }

    pub fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    pub fn u16(&mut self) -> Option<u16> {
        let b = self.take(2)?;
        Some(u16::from_le_bytes([b[0], b[1]]))
    }

    pub fn i16(&mut self) -> Option<i16> {
        let b = self.take(2)?;
        Some(i16::from_le_bytes([b[0], b[1]]))
    }

    pub fn u32(&mut self) -> Option<u32> {
        let b = self.take(4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn i32(&mut self) -> Option<i32> {
        let b = self.take(4)?;
        Some(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn u64(&mut self) -> Option<u64> {
        let b = self.take(8)?;
        Some(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    pub fn fixed<const N: usize>(&mut self) -> Option<[u8; N]> {
        let b = self.take(N)?;
        let mut arr = [0u8; N];
        arr.copy_from_slice(b);
        Some(arr)
    }

    pub fn str_u16(&mut self) -> Option<String> {
        let len = self.u16()? as usize;
        let b = self.take(len)?;
        let s = core::str::from_utf8(b).ok()?;
        Some(String::from(s))
    }

    pub fn bytes_u32(&mut self, max_len: usize) -> Option<Vec<u8>> {
        let len = self.u32()? as usize;
        if len > max_len {
            return None;
        }
        Some(self.take(len)?.to_vec())
    }
}

impl Message {
    #[inline(never)]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = BinWriter::with_capacity(64);
        match self {
            Message::Hello {
                is_ack,
                version,
                caps,
                node_id,
                name,
                ctrl_port,
                data_port,
                monitors,
            } => {
                w.u8(MSG_HELLO);
                w.u8(if *is_ack { 1 } else { 0 });
                w.u16(*version);
                w.u32(*caps);
                w.bytes_fixed(&node_id.0);
                w.str_u16(name);
                w.u16(*ctrl_port);
                w.u16(*data_port);
                let count = monitors.len().min(16);
                w.u8(count as u8);
                for m in &monitors[..count] {
                    w.i32(m.left);
                    w.i32(m.top);
                    w.i32(m.right);
                    w.i32(m.bottom);
                    w.u16(m.dpi);
                    w.u8(if m.is_primary { 1 } else { 0 });
                }
            }
            Message::Ping { timestamp_us } => {
                w.u8(MSG_PING);
                w.u64(*timestamp_us);
            }
            Message::Pong { timestamp_us } => {
                w.u8(MSG_PONG);
                w.u64(*timestamp_us);
            }
            Message::LayoutSync {
                version,
                modified_ts,
                entries,
            } => {
                w.u8(MSG_LAYOUT_SYNC);
                w.u64(*version);
                w.u64(*modified_ts);
                let count = entries.len().min(32);
                w.u16(count as u16);
                for e in &entries[..count] {
                    w.bytes_fixed(&e.node_id.0);
                    w.i32(e.grid_x);
                    w.i32(e.grid_y);
                    w.str_u16(&e.name);
                }
            }
            Message::Enter {
                edge,
                ratio_u16,
                modifiers,
                lock_keys,
                flags,
            } => {
                w.u8(MSG_ENTER);
                w.u8(*edge as u8);
                w.u16(*ratio_u16);
                w.u16(*modifiers);
                w.u8(*lock_keys);
                w.u8(*flags);
            }
            Message::Leave { reason } => {
                w.u8(MSG_LEAVE);
                w.u8(*reason);
            }
            Message::MouseMove { dx, dy } => {
                w.u8(MSG_MOUSE_MOVE);
                w.i16(*dx);
                w.i16(*dy);
            }
            Message::MouseButton { button, down } => {
                w.u8(MSG_MOUSE_BUTTON);
                w.u8(*button);
                w.u8(if *down { 1 } else { 0 });
            }
            Message::MouseWheel { horizontal, delta } => {
                w.u8(MSG_MOUSE_WHEEL);
                w.u8(if *horizontal { 1 } else { 0 });
                w.i16(*delta);
            }
            Message::Key {
                scancode,
                extended,
                up,
            } => {
                w.u8(MSG_KEY);
                w.u16(*scancode);
                let mut f = 0u8;
                if *extended {
                    f |= 1;
                }
                if *up {
                    f |= 2;
                }
                w.u8(f);
            }
            Message::EdgeHit { edge, ratio_u16 } => {
                w.u8(MSG_EDGE_HIT);
                w.u8(*edge as u8);
                w.u16(*ratio_u16);
            }
            Message::SpecialAction { action, param } => {
                w.u8(MSG_SPECIAL_ACTION);
                w.u8(*action);
                w.u64(*param);
            }
            Message::RemoteAbsMouse {
                norm_x,
                norm_y,
                monitor_idx,
            } => {
                w.u8(MSG_REMOTE_ABS_MOUSE);
                w.u16(*norm_x);
                w.u16(*norm_y);
                w.u8(*monitor_idx);
            }
            Message::ClipOffer {
                origin,
                seq,
                timestamp,
                offer_id,
                is_cut,
                formats,
            } => {
                w.u8(MSG_CLIP_OFFER);
                w.bytes_fixed(&origin.0);
                w.u64(*seq);
                w.u64(*timestamp);
                w.u64(*offer_id);
                w.u8(if *is_cut { 1 } else { 0 });
                let count = formats.len().min(32);
                w.u16(count as u16);
                for f in &formats[..count] {
                    w.u32(f.format_id);
                    w.str_u16(&f.name);
                    w.u64(f.size);
                    w.bytes_fixed(&f.hash);
                    w.u8(if f.compressed { 1 } else { 0 });
                    match &f.inline_payload {
                        Some(p) => {
                            w.u8(1);
                            w.bytes_u32(p);
                        }
                        None => w.u8(0),
                    }
                }
            }
            Message::ClipFetch {
                origin,
                seq,
                format_id,
                format_name,
            } => {
                w.u8(MSG_CLIP_FETCH);
                w.bytes_fixed(&origin.0);
                w.u64(*seq);
                w.u32(*format_id);
                w.str_u16(format_name);
            }
            Message::ClipData {
                origin,
                seq,
                format_id,
                compressed,
                chunk_index,
                total_chunks,
                data,
            } => {
                w.u8(MSG_CLIP_DATA);
                w.bytes_fixed(&origin.0);
                w.u64(*seq);
                w.u32(*format_id);
                w.u8(if *compressed { 1 } else { 0 });
                w.u32(*chunk_index);
                w.u32(*total_chunks);
                w.bytes_u32(data);
            }
            Message::FileList { offer_id } => {
                w.u8(MSG_FILE_LIST);
                w.u64(*offer_id);
            }
            Message::FileListResp { offer_id, entries } => {
                w.u8(MSG_FILE_LIST_RESP);
                w.u64(*offer_id);
                w.u32(entries.len() as u32);
                for e in entries {
                    w.str_u16(&e.rel_path);
                    w.u64(e.size);
                    w.u32(e.attrs);
                    w.u64(e.mtime);
                }
            }
            Message::FileRead {
                offer_id,
                index,
                offset,
                len,
            } => {
                w.u8(MSG_FILE_READ);
                w.u64(*offer_id);
                w.u32(*index);
                w.u64(*offset);
                w.u32(*len);
            }
            Message::FileChunk {
                offer_id,
                index,
                offset,
                compressed,
                eof,
                data,
            } => {
                w.u8(MSG_FILE_CHUNK);
                w.u64(*offer_id);
                w.u32(*index);
                w.u64(*offset);
                let mut f = 0u8;
                if *compressed {
                    f |= 1;
                }
                if *eof {
                    f |= 2;
                }
                w.u8(f);
                w.bytes_u32(data);
            }
            Message::FileCancel { offer_id, index } => {
                w.u8(MSG_FILE_CANCEL);
                w.u64(*offer_id);
                w.u32(*index);
            }
            Message::FileDone {
                offer_id,
                was_move,
                succeeded,
            } => {
                w.u8(MSG_FILE_DONE);
                w.u64(*offer_id);
                w.u8(if *was_move { 1 } else { 0 });
                w.u8(if *succeeded { 1 } else { 0 });
            }
            Message::FilePushBegin {
                transfer_id,
                rel_path,
                total_size,
            } => {
                w.u8(MSG_FILE_PUSH_BEGIN);
                w.u64(*transfer_id);
                w.str_u16(rel_path);
                w.u64(*total_size);
            }
            Message::FilePushChunk {
                transfer_id,
                offset,
                compressed,
                data,
            } => {
                w.u8(MSG_FILE_PUSH_CHUNK);
                w.u64(*transfer_id);
                w.u64(*offset);
                w.u8(if *compressed { 1 } else { 0 });
                w.bytes_u32(data);
            }
            Message::FilePushEnd {
                transfer_id,
                sha256,
            } => {
                w.u8(MSG_FILE_PUSH_END);
                w.u64(*transfer_id);
                w.bytes_fixed(sha256);
            }
            Message::FilePushAck {
                transfer_id,
                ok,
                saved_path,
            } => {
                w.u8(MSG_FILE_PUSH_ACK);
                w.u64(*transfer_id);
                w.u8(if *ok { 1 } else { 0 });
                w.str_u16(saved_path);
            }
            Message::ScreenReq {
                monitor_idx,
                max_width,
                quality,
                last_hash,
            } => {
                w.u8(MSG_SCREEN_REQ);
                w.u8(*monitor_idx);
                w.u16(*max_width);
                w.u8(*quality);
                w.u64(*last_hash);
            }
            Message::ScreenFrame {
                width,
                height,
                monitor_left,
                monitor_top,
                monitor_w,
                monitor_h,
                frame_hash,
                unchanged,
                encode_us,
                jpeg_data,
            } => {
                w.u8(MSG_SCREEN_FRAME);
                w.u16(*width);
                w.u16(*height);
                w.i32(*monitor_left);
                w.i32(*monitor_top);
                w.i32(*monitor_w);
                w.i32(*monitor_h);
                w.u64(*frame_hash);
                w.u8(if *unchanged { 1 } else { 0 });
                w.u32(*encode_us);
                w.bytes_u32(jpeg_data);
            }
            Message::TelemetryReq => {
                w.u8(MSG_TELEMETRY_REQ);
            }
            Message::TelemetryResp { snap } => {
                w.u8(MSG_TELEMETRY_RESP);
                w.u16(snap.cpu_pct_10);
                w.u32(snap.mem_used_mb);
                w.u32(snap.mem_total_mb);
                w.u8(snap.mem_pct);
                w.u32(snap.proc_mem_kb);
                w.u64(snap.net_tx_bps);
                w.u64(snap.net_rx_bps);
                w.u64(snap.net_tx_total);
                w.u64(snap.net_rx_total);
                w.u32(snap.input_eps);
                w.u32(snap.last_encode_us);
                w.u64(snap.uptime_sec);
            }
            Message::StreamStart {
                monitor_idx,
                max_width,
                bitrate_kbps,
                fps,
                codec,
            } => {
                w.u8(MSG_STREAM_START);
                w.u8(*monitor_idx);
                w.u16(*max_width);
                w.u32(*bitrate_kbps);
                w.u8(*fps);
                w.u8(*codec);
            }
            Message::StreamStop => {
                w.u8(MSG_STREAM_STOP);
            }
            Message::StreamKeyframe => {
                w.u8(MSG_STREAM_KEYFRAME);
            }
            Message::VideoFrame {
                codec,
                flags,
                width,
                height,
                encode_us,
                seq,
                data,
            } => {
                w.u8(MSG_VIDEO_FRAME);
                w.u8(*codec);
                w.u8(*flags);
                w.u16(*width);
                w.u16(*height);
                w.u32(*encode_us);
                w.u32(*seq);
                w.bytes_u32(data);
            }
            Message::Rekey { generation } => {
                w.u8(MSG_REKEY);
                w.u32(*generation);
            }
            Message::Error { code, message } => {
                w.u8(MSG_ERROR);
                w.u16(*code);
                w.str_u16(message);
            }
        }
        w.into_vec()
    }

    #[inline(never)]
    pub fn decode(data: &[u8]) -> Option<Self> {
        let mut r = BinReader::new(data);
        let ty = r.u8()?;
        match ty {
            MSG_HELLO => {
                let is_ack = r.u8()? != 0;
                let version = r.u16()?;
                let caps = r.u32()?;
                let node_id = NodeId(r.fixed::<8>()?);
                let name = r.str_u16()?;
                let ctrl_port = r.u16()?;
                let data_port = r.u16()?;
                let count = r.u8()? as usize;
                if count > 16 {
                    return None;
                }
                let mut monitors = Vec::with_capacity(count);
                for _ in 0..count {
                    monitors.push(MonitorRect {
                        left: r.i32()?,
                        top: r.i32()?,
                        right: r.i32()?,
                        bottom: r.i32()?,
                        dpi: r.u16()?,
                        is_primary: r.u8()? != 0,
                    });
                }
                Some(Message::Hello {
                    is_ack,
                    version,
                    caps,
                    node_id,
                    name,
                    ctrl_port,
                    data_port,
                    monitors,
                })
            }
            MSG_PING => Some(Message::Ping {
                timestamp_us: r.u64()?,
            }),
            MSG_PONG => Some(Message::Pong {
                timestamp_us: r.u64()?,
            }),
            MSG_LAYOUT_SYNC => {
                let version = r.u64()?;
                let modified_ts = r.u64()?;
                let count = r.u16()? as usize;
                if count > 32 {
                    return None;
                }
                let mut entries = Vec::with_capacity(count);
                for _ in 0..count {
                    entries.push(LayoutNodeEntry {
                        node_id: NodeId(r.fixed::<8>()?),
                        grid_x: r.i32()?,
                        grid_y: r.i32()?,
                        name: r.str_u16()?,
                    });
                }
                Some(Message::LayoutSync {
                    version,
                    modified_ts,
                    entries,
                })
            }
            MSG_ENTER => Some(Message::Enter {
                edge: Edge::from_u8(r.u8()?)?,
                ratio_u16: r.u16()?,
                modifiers: r.u16()?,
                lock_keys: r.u8()?,
                flags: r.u8()?,
            }),
            MSG_LEAVE => Some(Message::Leave { reason: r.u8()? }),
            MSG_MOUSE_MOVE => Some(Message::MouseMove {
                dx: r.i16()?,
                dy: r.i16()?,
            }),
            MSG_MOUSE_BUTTON => Some(Message::MouseButton {
                button: r.u8()?,
                down: r.u8()? != 0,
            }),
            MSG_MOUSE_WHEEL => Some(Message::MouseWheel {
                horizontal: r.u8()? != 0,
                delta: r.i16()?,
            }),
            MSG_KEY => {
                let scancode = r.u16()?;
                let f = r.u8()?;
                Some(Message::Key {
                    scancode,
                    extended: (f & 1) != 0,
                    up: (f & 2) != 0,
                })
            }
            MSG_EDGE_HIT => Some(Message::EdgeHit {
                edge: Edge::from_u8(r.u8()?)?,
                ratio_u16: r.u16()?,
            }),
            MSG_SPECIAL_ACTION => Some(Message::SpecialAction {
                action: r.u8()?,
                param: r.u64()?,
            }),
            MSG_REMOTE_ABS_MOUSE => Some(Message::RemoteAbsMouse {
                norm_x: r.u16()?,
                norm_y: r.u16()?,
                monitor_idx: r.u8()?,
            }),
            MSG_CLIP_OFFER => {
                let origin = NodeId(r.fixed::<8>()?);
                let seq = r.u64()?;
                let timestamp = r.u64()?;
                let offer_id = r.u64()?;
                let is_cut = r.u8()? != 0;
                let count = r.u16()? as usize;
                if count > 32 {
                    return None;
                }
                let mut formats = Vec::with_capacity(count);
                for _ in 0..count {
                    let format_id = r.u32()?;
                    let name = r.str_u16()?;
                    let size = r.u64()?;
                    let hash = r.fixed::<32>()?;
                    let compressed = r.u8()? != 0;
                    let has_inline = r.u8()? != 0;
                    let inline_payload = if has_inline {
                        Some(r.bytes_u32(128 * 1024)?)
                    } else {
                        None
                    };
                    formats.push(ClipFormatDesc {
                        format_id,
                        name,
                        size,
                        hash,
                        compressed,
                        inline_payload,
                    });
                }
                Some(Message::ClipOffer {
                    origin,
                    seq,
                    timestamp,
                    offer_id,
                    is_cut,
                    formats,
                })
            }
            MSG_CLIP_FETCH => Some(Message::ClipFetch {
                origin: NodeId(r.fixed::<8>()?),
                seq: r.u64()?,
                format_id: r.u32()?,
                format_name: r.str_u16()?,
            }),
            MSG_CLIP_DATA => {
                let origin = NodeId(r.fixed::<8>()?);
                let seq = r.u64()?;
                let format_id = r.u32()?;
                let compressed = r.u8()? != 0;
                let chunk_index = r.u32()?;
                let total_chunks = r.u32()?;
                let data = r.bytes_u32(MAX_FRAME_LEN)?;
                Some(Message::ClipData {
                    origin,
                    seq,
                    format_id,
                    compressed,
                    chunk_index,
                    total_chunks,
                    data,
                })
            }
            MSG_FILE_LIST => Some(Message::FileList { offer_id: r.u64()? }),
            MSG_FILE_LIST_RESP => {
                let offer_id = r.u64()?;
                let count = r.u32()? as usize;
                if count > 50_000 {
                    return None;
                }
                let mut entries = Vec::with_capacity(count.min(1024));
                for _ in 0..count {
                    entries.push(FileEntryMeta {
                        rel_path: r.str_u16()?,
                        size: r.u64()?,
                        attrs: r.u32()?,
                        mtime: r.u64()?,
                    });
                }
                Some(Message::FileListResp { offer_id, entries })
            }
            MSG_FILE_READ => Some(Message::FileRead {
                offer_id: r.u64()?,
                index: r.u32()?,
                offset: r.u64()?,
                len: r.u32()?,
            }),
            MSG_FILE_CHUNK => {
                let offer_id = r.u64()?;
                let index = r.u32()?;
                let offset = r.u64()?;
                let f = r.u8()?;
                let data = r.bytes_u32(MAX_FRAME_LEN)?;
                Some(Message::FileChunk {
                    offer_id,
                    index,
                    offset,
                    compressed: (f & 1) != 0,
                    eof: (f & 2) != 0,
                    data,
                })
            }
            MSG_FILE_CANCEL => Some(Message::FileCancel {
                offer_id: r.u64()?,
                index: r.u32()?,
            }),
            MSG_FILE_DONE => Some(Message::FileDone {
                offer_id: r.u64()?,
                was_move: r.u8()? != 0,
                succeeded: r.u8()? != 0,
            }),
            MSG_FILE_PUSH_BEGIN => Some(Message::FilePushBegin {
                transfer_id: r.u64()?,
                rel_path: r.str_u16()?,
                total_size: r.u64()?,
            }),
            MSG_FILE_PUSH_CHUNK => Some(Message::FilePushChunk {
                transfer_id: r.u64()?,
                offset: r.u64()?,
                compressed: r.u8()? != 0,
                data: r.bytes_u32(MAX_FRAME_LEN)?,
            }),
            MSG_FILE_PUSH_END => Some(Message::FilePushEnd {
                transfer_id: r.u64()?,
                sha256: r.fixed::<32>()?,
            }),
            MSG_FILE_PUSH_ACK => Some(Message::FilePushAck {
                transfer_id: r.u64()?,
                ok: r.u8()? != 0,
                saved_path: r.str_u16()?,
            }),
            MSG_SCREEN_REQ => Some(Message::ScreenReq {
                monitor_idx: r.u8()?,
                max_width: r.u16()?,
                quality: r.u8()?,
                last_hash: r.u64()?,
            }),
            MSG_SCREEN_FRAME => Some(Message::ScreenFrame {
                width: r.u16()?,
                height: r.u16()?,
                monitor_left: r.i32()?,
                monitor_top: r.i32()?,
                monitor_w: r.i32()?,
                monitor_h: r.i32()?,
                frame_hash: r.u64()?,
                unchanged: r.u8()? != 0,
                encode_us: r.u32()?,
                jpeg_data: r.bytes_u32(MAX_FRAME_LEN)?,
            }),
            MSG_TELEMETRY_REQ => Some(Message::TelemetryReq),
            MSG_TELEMETRY_RESP => Some(Message::TelemetryResp {
                snap: PerfSnapshot {
                    cpu_pct_10: r.u16()?,
                    mem_used_mb: r.u32()?,
                    mem_total_mb: r.u32()?,
                    mem_pct: r.u8()?,
                    proc_mem_kb: r.u32()?,
                    net_tx_bps: r.u64()?,
                    net_rx_bps: r.u64()?,
                    net_tx_total: r.u64()?,
                    net_rx_total: r.u64()?,
                    input_eps: r.u32()?,
                    last_encode_us: r.u32()?,
                    uptime_sec: r.u64()?,
                },
            }),
            MSG_STREAM_START => Some(Message::StreamStart {
                monitor_idx: r.u8()?,
                max_width: r.u16()?,
                bitrate_kbps: r.u32()?,
                fps: r.u8()?,
                codec: r.u8()?,
            }),
            MSG_STREAM_STOP => Some(Message::StreamStop),
            MSG_STREAM_KEYFRAME => Some(Message::StreamKeyframe),
            MSG_VIDEO_FRAME => Some(Message::VideoFrame {
                codec: r.u8()?,
                flags: r.u8()?,
                width: r.u16()?,
                height: r.u16()?,
                encode_us: r.u32()?,
                seq: r.u32()?,
                data: r.bytes_u32(MAX_FRAME_LEN)?,
            }),
            MSG_REKEY => Some(Message::Rekey {
                generation: r.u32()?,
            }),
            MSG_ERROR => Some(Message::Error {
                code: r.u16()?,
                message: r.str_u16()?,
            }),
            _ => None,
        }
    }
}

// ---------- Encrypted Frame Transport (Section 8.2 & 9.2) ----------

/// Rekey threshold: 1 GiB or 1 hour per Section 9.2.
pub const REKEY_BYTES: u64 = 1024 * 1024 * 1024;
pub const REKEY_SECS: u64 = 3600;

pub struct FrameCipher {
    key_raw: [u8; 32],
    aead: Aes256Gcm,
    dir_prefix: [u8; 4],
    counter: u64,
    bytes_transferred: u64,
    created_ms: u64,
    generation: u32,
}

impl FrameCipher {
    pub fn new(key: [u8; 32], dir_prefix: [u8; 4]) -> Option<Self> {
        let aead = Aes256Gcm::new(&key)?;
        Some(Self {
            key_raw: key,
            aead,
            dir_prefix,
            counter: 0,
            bytes_transferred: 0,
            created_ms: crate::sys::win::tick_ms(),
            generation: 0,
        })
    }

    fn next_nonce(&mut self) -> Option<[u8; 12]> {
        if self.counter == u64::MAX {
            return None;
        }
        let mut nonce = [0u8; 12];
        nonce[..4].copy_from_slice(&self.dir_prefix);
        nonce[4..12].copy_from_slice(&self.counter.to_le_bytes());
        self.counter += 1;
        Some(nonce)
    }

    pub fn needs_rekey(&self) -> bool {
        self.bytes_transferred >= REKEY_BYTES
            || crate::sys::win::tick_ms().saturating_sub(self.created_ms) >= REKEY_SECS * 1000
    }

    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// Ratchet key via HKDF-SHA256 and reset counter (forward secrecy per Section 9.2).
    pub fn ratchet(&mut self) -> bool {
        let mut next_key = [0u8; 32];
        crate::net::crypto::hkdf_sha256(&[], &self.key_raw, b"slimkvm-rekey-v1", &mut next_key);
        if let Some(aead) = Aes256Gcm::new(&next_key) {
            self.key_raw = next_key;
            self.aead = aead;
            self.counter = 0;
            self.bytes_transferred = 0;
            self.created_ms = crate::sys::win::tick_ms();
            self.generation = self.generation.wrapping_add(1);
            true
        } else {
            false
        }
    }

    pub fn encrypt_frame(&mut self, plaintext: &[u8]) -> Option<Vec<u8>> {
        if plaintext.len() > MAX_FRAME_LEN {
            return None;
        }
        let nonce = self.next_nonce()?;
        let ct_len = (plaintext.len() + 16) as u32;
        let len_bytes = ct_len.to_le_bytes();
        // Bind plaintext length header into AAD so length tampering is caught.
        let ct = self.aead.seal(&nonce, &len_bytes, plaintext)?;
        let mut frame = Vec::with_capacity(4 + ct.len());
        frame.extend_from_slice(&len_bytes);
        frame.extend_from_slice(&ct);
        self.bytes_transferred += plaintext.len() as u64;
        perf::record_tx_bytes(frame.len() as u64);
        Some(frame)
    }

    pub fn decrypt_frame(&mut self, len_bytes: [u8; 4], ct_and_tag: &[u8]) -> Option<Vec<u8>> {
        if ct_and_tag.len() < 16 || ct_and_tag.len() > MAX_CIPHERTEXT_LEN {
            return None;
        }
        let nonce = self.next_nonce()?;
        let pt = self.aead.open(&nonce, &len_bytes, ct_and_tag)?;
        self.bytes_transferred += pt.len() as u64;
        perf::record_rx_bytes((4 + ct_and_tag.len()) as u64);
        Some(pt)
    }
}

pub fn write_encrypted_msg(stream: &TcpStream, tx: &mut FrameCipher, msg: &Message) -> bool {
    if tx.needs_rekey() {
        let next_gen = tx.generation().wrapping_add(1);
        let rekey_pt = Message::Rekey { generation: next_gen }.encode();
        let Some(frame) = tx.encrypt_frame(&rekey_pt) else {
            return false;
        };
        if !stream.write_all(&frame) {
            return false;
        }
        if !tx.ratchet() {
            return false;
        }
    }
    let pt = msg.encode();
    let Some(frame) = tx.encrypt_frame(&pt) else {
        return false;
    };
    stream.write_all(&frame)
}

pub fn read_encrypted_msg(stream: &TcpStream, rx: &mut FrameCipher) -> Option<Message> {
    loop {
        let mut len_bytes = [0u8; 4];
        if !stream.read_exact(&mut len_bytes) {
            return None;
        }
        let ct_len = u32::from_le_bytes(len_bytes) as usize;
        if ct_len < 16 || ct_len > MAX_CIPHERTEXT_LEN {
            return None;
        }
        let mut ct = alloc::vec![0u8; ct_len];
        if !stream.read_exact(&mut ct) {
            return None;
        }
        let pt = rx.decrypt_frame(len_bytes, &ct)?;
        let msg = Message::decode(&pt)?;
        if let Message::Rekey { .. } = msg {
            if !rx.ratchet() {
                return None;
            }
            continue;
        }
        return Some(msg);
    }
}
