use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr;
use core::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    CancelMibChangeNotify2, MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE, NotifyIpInterfaceChange,
};
use windows_sys::Win32::Networking::WinSock::AF_INET;

use crate::config::NodeId;
use crate::net::frame::{BinReader, BinWriter, PROTO_VERSION};
use crate::sys::net::{UdpSocket, get_broadcast_addrs};
use crate::sys::sync::SrwLock;
use crate::sys::{thread, win};

const MAGIC: &[u8; 4] = b"SKVM";
const FLAG_HELLO: u8 = 0;
const FLAG_REPLY: u8 = 1;
const BROADCAST_INTERVAL_MS: u64 = 5000;
const PEER_TTL_MS: u64 = 20_000;

#[derive(Clone)]
pub struct DiscoveredPeer {
    pub node_id: NodeId,
    pub pubkey_fp: [u8; 8],
    pub name: String,
    pub ip: [u8; 4],
    pub ctrl_port: u16,
    pub data_port: u16,
    pub last_seen_ms: u64,
}

pub struct DiscoveryState {
    local_node_id: NodeId,
    local_pubkey_fp: [u8; 8],
    local_name: SrwLock<String>,
    ctrl_port: u16,
    data_port: u16,
    discovery_port: u16,
    peers: SrwLock<Vec<DiscoveredPeer>>,
    stop: AtomicBool,
    trigger_now: AtomicBool,
    ip_changed: AtomicBool,
}

impl DiscoveryState {
    pub fn new(
        local_node_id: NodeId,
        local_pubkey_fp: [u8; 8],
        local_name: String,
        ctrl_port: u16,
        data_port: u16,
        discovery_port: u16,
    ) -> Arc<Self> {
        Arc::new(Self {
            local_node_id,
            local_pubkey_fp,
            local_name: SrwLock::new(local_name),
            ctrl_port,
            data_port,
            discovery_port,
            peers: SrwLock::new(Vec::new()),
            stop: AtomicBool::new(false),
            trigger_now: AtomicBool::new(true),
            ip_changed: AtomicBool::new(false),
        })
    }

    pub fn set_local_name(&self, name: String) {
        *self.local_name.lock() = name;
        self.trigger_now.store(true, Ordering::Release);
    }

    pub fn trigger_broadcast(&self) {
        self.trigger_now.store(true, Ordering::Release);
    }

    pub fn take_ip_changed(&self) -> bool {
        self.ip_changed.swap(false, Ordering::AcqRel)
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    pub fn list_peers(&self) -> Vec<DiscoveredPeer> {
        let now = win::tick_ms();
        let mut guard = self.peers.lock();
        guard.retain(|p| now.saturating_sub(p.last_seen_ms) <= PEER_TTL_MS);
        guard.clone()
    }

    fn encode_beacon(&self, flags: u8) -> Vec<u8> {
        let name = self.local_name.lock().clone();
        let mut w = BinWriter::with_capacity(64);
        w.bytes_fixed(MAGIC);
        w.u16(PROTO_VERSION);
        w.u8(flags);
        w.bytes_fixed(&self.local_node_id.0);
        w.bytes_fixed(&self.local_pubkey_fp);
        w.u16(self.ctrl_port);
        w.u16(self.data_port);
        let b = name.as_bytes();
        let nlen = b.len().min(64);
        w.u8(nlen as u8);
        w.bytes_fixed(&b[..nlen]);
        w.into_vec()
    }

    fn decode_beacon(data: &[u8], src_ip: [u8; 4]) -> Option<(u8, DiscoveredPeer)> {
        let mut r = BinReader::new(data);
        let magic = r.fixed::<4>()?;
        if &magic != MAGIC {
            return None;
        }
        let ver = r.u16()?;
        if ver != PROTO_VERSION {
            return None;
        }
        let flags = r.u8()?;
        let node_id = NodeId(r.fixed::<8>()?);
        let pubkey_fp = r.fixed::<8>()?;
        let ctrl_port = r.u16()?;
        let data_port = r.u16()?;
        let nlen = r.u8()? as usize;
        if nlen > 64 {
            return None;
        }
        let mut name_bytes = Vec::with_capacity(nlen);
        for _ in 0..nlen {
            name_bytes.push(r.u8()?);
        }
        let name = String::from_utf8_lossy(&name_bytes).into_owned();
        Some((
            flags,
            DiscoveredPeer {
                node_id,
                pubkey_fp,
                name,
                ip: src_ip,
                ctrl_port,
                data_port,
                last_seen_ms: win::tick_ms(),
            },
        ))
    }

    fn record_peer(&self, peer: DiscoveredPeer) -> bool {
        let mut guard = self.peers.lock();
        if let Some(existing) = guard.iter_mut().find(|p| p.node_id == peer.node_id) {
            let ip_diff = existing.ip != peer.ip;
            *existing = peer;
            ip_diff
        } else {
            guard.push(peer);
            true
        }
    }
}

unsafe extern "system" fn ip_change_cb(
    caller_context: *const c_void,
    _row: *const MIB_IPINTERFACE_ROW,
    _notification_type: MIB_NOTIFICATION_TYPE,
) {
    if caller_context.is_null() {
        return;
    }
    let state = unsafe { &*(caller_context as *const DiscoveryState) };
    state.ip_changed.store(true, Ordering::Release);
    state.trigger_now.store(true, Ordering::Release);
}

pub fn start_discovery<FOnPeer>(state: Arc<DiscoveryState>, on_peer: FOnPeer)
where
    FOnPeer: Fn(&DiscoveredPeer) + Send + Sync + 'static,
{
    let _ = thread::spawn(move || {
        let Some(sock) = UdpSocket::bind(state.discovery_port) else {
            crate::log_err!("UDP discovery bind failed on port {}", state.discovery_port);
            return;
        };
        sock.set_broadcast(true);
        sock.set_recv_timeout(250);

        // Watch for IP / adapter changes (Section 8.1)
        let mut notify_handle: HANDLE = ptr::null_mut();
        let raw_ctx = Arc::as_ptr(&state) as *const c_void;
        let has_notify = unsafe {
            NotifyIpInterfaceChange(
                AF_INET,
                Some(ip_change_cb),
                raw_ctx,
                false,
                &mut notify_handle,
            ) == 0
        };

        let mut last_bcast = 0u64;
        let mut buf = [0u8; 512];

        while !state.stop.load(Ordering::Acquire) {
            let now = win::tick_ms();
            let forced = state.trigger_now.swap(false, Ordering::AcqRel);
            if forced || now.saturating_sub(last_bcast) >= BROADCAST_INTERVAL_MS {
                let pkt = state.encode_beacon(FLAG_HELLO);
                for addr in get_broadcast_addrs() {
                    sock.send_to(addr, state.discovery_port, &pkt);
                }
                last_bcast = now;
            }

            if let Some((n, src_ip, src_port)) = sock.recv_from(&mut buf) {
                if let Some((flags, peer)) = DiscoveryState::decode_beacon(&buf[..n], src_ip) {
                    if peer.node_id == state.local_node_id {
                        continue;
                    }
                    let is_new = state.record_peer(peer.clone());
                    on_peer(&peer);
                    // Reply immediately on Hello to speed up discovery
                    if flags == FLAG_HELLO || is_new {
                        let reply = state.encode_beacon(FLAG_REPLY);
                        sock.send_to(src_ip, src_port, &reply);
                    }
                }
            }
        }

        if has_notify && !notify_handle.is_null() {
            unsafe {
                CancelMibChangeNotify2(notify_handle);
            }
        }
    });
}
