use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::config::{NodeId, PairedPeer};
use crate::net::crypto::X25519KeyPair;
use crate::net::frame::{
    CAP_ALL, FrameCipher, Message, MonitorRect, PROTO_VERSION, read_encrypted_msg,
    write_encrypted_msg,
};
use crate::net::handshake::{
    HANDSHAKE_PURPOSE_CTRL, HANDSHAKE_PURPOSE_DATA, HANDSHAKE_PURPOSE_PAIR, HandshakeError,
    SessionKeys, handshake_initiator, handshake_responder,
};
use crate::sys::net::{TcpListener, TcpStream};
use crate::sys::sync::{CondVar, SrwLock};
use crate::sys::{thread, win};

const HEARTBEAT_INTERVAL_MS: u64 = 500;
const HEARTBEAT_TIMEOUT_MS: u64 = 2000;
const RECONNECT_INTERVAL_MS: u64 = 2000;

/// Encrypted on-demand data channel session (TCP 47322).
pub struct DataSession {
    stream: Arc<TcpStream>,
    tx: FrameCipher,
    rx: FrameCipher,
    pub remote_node_id: NodeId,
}

/// Independent receive half of a full-duplex encrypted DataSession (used for push video streaming).
pub struct DataReader {
    stream: Arc<TcpStream>,
    rx: FrameCipher,
}

impl DataReader {
    pub fn recv(&mut self) -> Option<Message> {
        read_encrypted_msg(&self.stream, &mut self.rx)
    }

    pub fn shutdown(&self) {
        self.stream.shutdown();
    }
}

/// Independent send half of a full-duplex encrypted DataSession.
pub struct DataWriter {
    stream: Arc<TcpStream>,
    tx: FrameCipher,
}

impl DataWriter {
    pub fn send(&mut self, msg: &Message) -> bool {
        write_encrypted_msg(&self.stream, &mut self.tx, msg)
    }

    pub fn shutdown(&self) {
        self.stream.shutdown();
    }
}

impl DataSession {
    pub fn send(&mut self, msg: &Message) -> bool {
        write_encrypted_msg(&self.stream, &mut self.tx, msg)
    }

    pub fn recv(&mut self) -> Option<Message> {
        read_encrypted_msg(&self.stream, &mut self.rx)
    }

    pub fn request(&mut self, msg: &Message) -> Option<Message> {
        if !self.send(msg) {
            return None;
        }
        self.recv()
    }

    pub fn set_timeouts(&self, read_ms: u32, write_ms: u32) {
        self.stream.set_timeouts(read_ms, write_ms);
    }

    pub fn set_sndbuf(&self, bytes: i32) {
        self.stream.set_sndbuf(bytes);
    }

    pub fn has_readable_data(&self, timeout_ms: u32) -> bool {
        self.stream.has_readable_data(timeout_ms)
    }

    pub fn split(self) -> (DataReader, DataWriter) {
        (
            DataReader {
                stream: self.stream.clone(),
                rx: self.rx,
            },
            DataWriter {
                stream: self.stream,
                tx: self.tx,
            },
        )
    }

    pub fn shutdown(&self) {
        self.stream.shutdown();
    }
}

/// Active peer control channel with move-coalescing outbound queue.
struct PeerCtrlConn {
    node_id: NodeId,
    ip: [u8; 4],
    data_port: AtomicU32,
    rtt_us: AtomicU32,
    connected: AtomicBool,
    out_q: SrwLock<VecDeque<Message>>,
    out_cv: CondVar,
    stream: Arc<TcpStream>,
    last_rx_ms: AtomicU64,
    conn_seq: u64,
}

impl PeerCtrlConn {
    fn enqueue(&self, msg: Message) {
        if !self.connected.load(Ordering::Acquire) {
            return;
        }
        let mut q = self.out_q.lock();
        // Coalesce consecutive MouseMove messages without dropping delta (Section 4.6).
        // Never coalesce buttons or keys.
        if let Message::MouseMove { dx, dy } = msg {
            if let Some(Message::MouseMove {
                dx: prev_dx,
                dy: prev_dy,
            }) = q.back_mut()
            {
                *prev_dx = prev_dx.saturating_add(dx);
                *prev_dy = prev_dy.saturating_add(dy);
                return;
            }
        }
        if let Message::RemoteAbsMouse {
            norm_x,
            norm_y,
            monitor_idx,
        } = msg
        {
            if let Some(Message::RemoteAbsMouse {
                norm_x: px,
                norm_y: py,
                monitor_idx: pm,
            }) = q.back_mut()
            {
                *px = norm_x;
                *py = norm_y;
                *pm = monitor_idx;
                return;
            }
        }
        if q.len() > 2048 {
            // Drop oldest MouseMove if severely backed up, never drop key/leave/clip
            if let Some(pos) = q
                .iter()
                .position(|m| matches!(m, Message::MouseMove { .. }))
            {
                q.remove(pos);
            }
        }
        q.push_back(msg);
        self.out_cv.notify_one();
    }

    fn close(&self) {
        self.connected.store(false, Ordering::Release);
        self.stream.shutdown();
        self.out_cv.notify_all();
    }
}

/// Callbacks delivered from networking threads into the application coordinator.
pub trait NetHandler: Send + Sync + 'static {
    fn is_paired(&self, pubkey: &[u8; 32]) -> bool;
    fn get_paired_peers(&self) -> Vec<PairedPeer>;
    fn local_name(&self) -> String;
    fn local_monitors(&self) -> Vec<MonitorRect>;
    fn on_unpaired_attempt(&self, ip: [u8; 4], pubkey: [u8; 32]);
    fn on_incoming_pair(&self, sas_code: u32, remote_name: &str, pubkey: &[u8; 32]) -> bool;
    fn on_paired_success(&self, peer_ip: [u8; 4], keys: &SessionKeys);
    fn on_peer_connected(&self, peer_id: NodeId, ip: [u8; 4]);
    fn on_peer_disconnected(&self, peer_id: NodeId);
    fn on_ctrl_message(&self, peer_id: NodeId, msg: Message);
    fn on_data_session(&self, peer_id: NodeId, session: DataSession);
}

pub struct NetManager {
    local_key: X25519KeyPair,
    local_node_id: NodeId,
    ctrl_port: u16,
    data_port: u16,
    handler: Arc<dyn NetHandler>,
    conns: SrwLock<Vec<Arc<PeerCtrlConn>>>,
    stop: AtomicBool,
    next_conn_seq: AtomicU64,
    ctrl_listener: SrwLock<Option<Arc<TcpListener>>>,
    data_listener: SrwLock<Option<Arc<TcpListener>>>,
}

impl NetManager {
    pub fn new(
        local_key: X25519KeyPair,
        ctrl_port: u16,
        data_port: u16,
        handler: Arc<dyn NetHandler>,
    ) -> Arc<Self> {
        let local_node_id = local_key.node_id();
        Arc::new(Self {
            local_key,
            local_node_id,
            ctrl_port,
            data_port,
            handler,
            conns: SrwLock::new(Vec::new()),
            stop: AtomicBool::new(false),
            next_conn_seq: AtomicU64::new(1),
            ctrl_listener: SrwLock::new(None),
            data_listener: SrwLock::new(None),
        })
    }

    pub fn local_node_id(&self) -> NodeId {
        self.local_node_id
    }

    pub fn start(self: &Arc<Self>) -> bool {
        let Some(ctrl_l) = TcpListener::bind(self.ctrl_port) else {
            crate::log_err!("Failed to bind TCP ctrl port {}", self.ctrl_port);
            return false;
        };
        let Some(data_l) = TcpListener::bind(self.data_port) else {
            crate::log_err!("Failed to bind TCP data port {}", self.data_port);
            return false;
        };
        let ctrl_l = Arc::new(ctrl_l);
        let data_l = Arc::new(data_l);
        *self.ctrl_listener.lock() = Some(ctrl_l.clone());
        *self.data_listener.lock() = Some(data_l.clone());

        // Control accept loop
        let mgr_c = self.clone();
        let _ = thread::spawn(move || {
            while !mgr_c.stop.load(Ordering::Acquire) {
                let Some((stream, ip, _port)) = ctrl_l.accept() else {
                    if mgr_c.stop.load(Ordering::Acquire) {
                        break;
                    }
                    thread::sleep_ms(50);
                    continue;
                };
                let mgr = mgr_c.clone();
                let _ = thread::spawn(move || mgr.handle_inbound_ctrl(stream, ip));
            }
        });

        // Data accept loop
        let mgr_d = self.clone();
        let _ = thread::spawn(move || {
            while !mgr_d.stop.load(Ordering::Acquire) {
                let Some((stream, ip, _port)) = data_l.accept() else {
                    if mgr_d.stop.load(Ordering::Acquire) {
                        break;
                    }
                    thread::sleep_ms(50);
                    continue;
                };
                let mgr = mgr_d.clone();
                let _ = thread::spawn(move || mgr.handle_inbound_data(stream, ip));
            }
        });

        // Reconnect supervisor thread (reconnects within 3s per Section 1.2)
        let mgr_r = self.clone();
        let _ = thread::spawn(move || {
            while !mgr_r.stop.load(Ordering::Acquire) {
                mgr_r.reconnect_missing_peers();
                for _ in 0..(RECONNECT_INTERVAL_MS / 100) {
                    if mgr_r.stop.load(Ordering::Acquire) {
                        break;
                    }
                    thread::sleep_ms(100);
                }
            }
        });

        true
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        if let Some(l) = self.ctrl_listener.lock().take() {
            l.close_now();
        }
        if let Some(l) = self.data_listener.lock().take() {
            l.close_now();
        }
        let conns: Vec<_> = self.conns.lock().drain(..).collect();
        for c in conns {
            c.close();
        }
    }

    pub fn is_peer_connected(&self, peer_id: NodeId) -> bool {
        self.conns
            .lock()
            .iter()
            .any(|c| c.node_id == peer_id && c.connected.load(Ordering::Acquire))
    }

    pub fn connected_peer_ids(&self) -> Vec<NodeId> {
        self.conns
            .lock()
            .iter()
            .filter(|c| c.connected.load(Ordering::Acquire))
            .map(|c| c.node_id)
            .collect()
    }

    pub fn peer_rtt_us(&self, peer_id: NodeId) -> u32 {
        self.conns
            .lock()
            .iter()
            .find(|c| c.node_id == peer_id)
            .map(|c| c.rtt_us.load(Ordering::Relaxed))
            .unwrap_or(0)
    }

    pub fn send_ctrl(&self, peer_id: NodeId, msg: Message) -> bool {
        let conn = self
            .conns
            .lock()
            .iter()
            .find(|c| c.node_id == peer_id && c.connected.load(Ordering::Acquire))
            .cloned();
        if let Some(c) = conn {
            c.enqueue(msg);
            true
        } else {
            false
        }
    }

    pub fn broadcast_ctrl(&self, msg: &Message) {
        let targets: Vec<_> = self
            .conns
            .lock()
            .iter()
            .filter(|c| c.connected.load(Ordering::Acquire))
            .cloned()
            .collect();
        for c in targets {
            c.enqueue(msg.clone());
        }
    }

    pub fn reconnect_now(self: &Arc<Self>) {
        let mgr = self.clone();
        let _ = thread::spawn(move || {
            mgr.reconnect_missing_peers();
        });
    }

    /// Initiate 6-digit SAS pairing with a remote peer.
    pub fn pair_with<FConfirm>(
        self: &Arc<Self>,
        ip: [u8; 4],
        ctrl_port: u16,
        confirm_cb: FConfirm,
    ) -> Result<SessionKeys, HandshakeError>
    where
        FConfirm: FnOnce(u32, &str, &[u8; 32]) -> bool,
    {
        let stream = TcpStream::connect_ipv4(ip, ctrl_port, 5000).ok_or(HandshakeError::Io)?;
        stream.set_nodelay(true);
        stream.set_timeouts(65_000, 10_000);
        let name = self.handler.local_name();
        let keys = handshake_initiator(
            &stream,
            &self.local_key,
            &name,
            HANDSHAKE_PURPOSE_PAIR,
            |_| true,
            confirm_cb,
        )?;
        self.handler.on_paired_success(ip, &keys);
        Ok(keys)
    }

    /// Open a new encrypted data channel to a paired peer (for clipboard fetch / file streaming).
    pub fn open_data_session(&self, peer_id: NodeId, timeout_ms: u32) -> Option<DataSession> {
        let (ip, data_port) = {
            let guard = self.conns.lock();
            if let Some(c) = guard.iter().find(|c| c.node_id == peer_id) {
                (c.ip, c.data_port.load(Ordering::Relaxed) as u16)
            } else {
                drop(guard);
                let peers = self.handler.get_paired_peers();
                let p = peers.into_iter().find(|p| p.node_id == peer_id)?;
                (p.last_ip, p.data_port)
            }
        };
        if ip == [0, 0, 0, 0] || data_port == 0 {
            return None;
        }
        let stream = TcpStream::connect_ipv4(ip, data_port, timeout_ms)?;
        stream.set_nodelay(true);
        stream.set_timeouts(timeout_ms, timeout_ms);
        let name = self.handler.local_name();
        let h = &self.handler;
        let keys = handshake_initiator(
            &stream,
            &self.local_key,
            &name,
            HANDSHAKE_PURPOSE_DATA,
            |pk| h.is_paired(pk),
            |_, _, _| false,
        )
        .ok()?;
        Some(DataSession {
            stream: Arc::new(stream),
            tx: keys.tx,
            rx: keys.rx,
            remote_node_id: keys.remote_node_id,
        })
    }

    pub fn update_peer_data_port(&self, peer_id: NodeId, data_port: u16) {
        if let Some(c) = self.conns.lock().iter().find(|c| c.node_id == peer_id) {
            c.data_port.store(data_port as u32, Ordering::Relaxed);
        }
    }

    fn reconnect_missing_peers(self: &Arc<Self>) {
        let peers = self.handler.get_paired_peers();
        for p in peers {
            if self.stop.load(Ordering::Acquire) {
                break;
            }
            if p.node_id == self.local_node_id || p.last_ip == [0, 0, 0, 0] {
                continue;
            }
            if self.is_peer_connected(p.node_id) {
                continue;
            }
            let mgr = self.clone();
            let _ = thread::spawn(move || {
                mgr.dial_peer_ctrl(p);
            });
        }
    }

    fn dial_peer_ctrl(self: &Arc<Self>, peer: PairedPeer) {
        let Some(stream) = TcpStream::connect_ipv4(peer.last_ip, peer.ctrl_port, 1500) else {
            return;
        };
        stream.set_nodelay(true);
        stream.set_sndbuf(65536);
        stream.set_timeouts(HEARTBEAT_TIMEOUT_MS as u32 + 500, 2000);
        let name = self.handler.local_name();
        let h = &self.handler;
        let res = handshake_initiator(
            &stream,
            &self.local_key,
            &name,
            HANDSHAKE_PURPOSE_CTRL,
            |pk| h.is_paired(pk),
            |_, _, _| false,
        );
        if let Ok(keys) = res {
            self.activate_ctrl_conn(stream, peer.last_ip, peer.data_port, keys, true);
        }
    }

    fn handle_inbound_ctrl(self: &Arc<Self>, stream: TcpStream, ip: [u8; 4]) {
        stream.set_nodelay(true);
        stream.set_sndbuf(65536);
        stream.set_timeouts(65_000, 5000);
        let name = self.handler.local_name();
        let h = &self.handler;
        let res = handshake_responder(
            &stream,
            &self.local_key,
            &name,
            |pk| h.is_paired(pk),
            |sas, rname, pk| h.on_incoming_pair(sas, rname, pk),
        );
        match res {
            Ok(keys) => {
                if keys.purpose == HANDSHAKE_PURPOSE_PAIR {
                    self.handler.on_paired_success(ip, &keys);
                    // After pairing succeeds, close pairing socket; supervisor opens ctrl channel
                    stream.shutdown();
                    return;
                }
                stream.set_timeouts(HEARTBEAT_TIMEOUT_MS as u32 + 500, 2000);
                let dp = self
                    .handler
                    .get_paired_peers()
                    .iter()
                    .find(|p| p.node_id == keys.remote_node_id)
                    .map(|p| p.data_port)
                    .unwrap_or(crate::config::DEFAULT_DATA_PORT);
                self.activate_ctrl_conn(stream, ip, dp, keys, false);
            }
            Err(HandshakeError::UnpairedPeer(pk)) => {
                self.handler.on_unpaired_attempt(ip, pk);
            }
            Err(_) => {}
        }
    }

    fn handle_inbound_data(self: &Arc<Self>, stream: TcpStream, ip: [u8; 4]) {
        stream.set_nodelay(true);
        stream.set_timeouts(15_000, 15_000);
        let name = self.handler.local_name();
        let h = &self.handler;
        let res = handshake_responder(
            &stream,
            &self.local_key,
            &name,
            |pk| h.is_paired(pk),
            |_, _, _| false,
        );
        match res {
            Ok(keys) if keys.purpose == HANDSHAKE_PURPOSE_DATA => {
                let peer_id = keys.remote_node_id;
                let sess = DataSession {
                    stream: Arc::new(stream),
                    tx: keys.tx,
                    rx: keys.rx,
                    remote_node_id: peer_id,
                };
                self.handler.on_data_session(peer_id, sess);
            }
            Err(HandshakeError::UnpairedPeer(pk)) => {
                self.handler.on_unpaired_attempt(ip, pk);
            }
            _ => {}
        }
    }

    fn activate_ctrl_conn(
        self: &Arc<Self>,
        stream: TcpStream,
        ip: [u8; 4],
        data_port: u16,
        keys: SessionKeys,
        is_initiator: bool,
    ) {
        let peer_id = keys.remote_node_id;
        if peer_id == self.local_node_id {
            return;
        }
        let seq = self.next_conn_seq.fetch_add(1, Ordering::Relaxed);
        let conn = Arc::new(PeerCtrlConn {
            node_id: peer_id,
            ip,
            data_port: AtomicU32::new(data_port as u32),
            rtt_us: AtomicU32::new(0),
            connected: AtomicBool::new(true),
            out_q: SrwLock::new(VecDeque::new()),
            out_cv: CondVar::new(),
            stream: Arc::new(stream),
            last_rx_ms: AtomicU64::new(win::tick_ms()),
            conn_seq: seq,
        });

        // Deterministic tie-breaker for simultaneous mesh dials
        {
            let mut list = self.conns.lock();
            if let Some(pos) = list.iter().position(|c| c.node_id == peer_id) {
                let prefer_new = if self.local_node_id < peer_id {
                    is_initiator
                } else {
                    !is_initiator
                };
                if list[pos].connected.load(Ordering::Acquire) && !prefer_new {
                    conn.close();
                    return;
                }
                let old = list.remove(pos);
                old.close();
            }
            list.push(conn.clone());
        }

        // Queue initial Hello
        conn.enqueue(Message::Hello {
            is_ack: !is_initiator,
            version: PROTO_VERSION,
            caps: CAP_ALL,
            node_id: self.local_node_id,
            name: self.handler.local_name(),
            ctrl_port: self.ctrl_port,
            data_port: self.data_port,
            monitors: self.handler.local_monitors(),
        });

        self.handler.on_peer_connected(peer_id, ip);

        // Spawn writer thread (handles queued messages + 500ms heartbeat ping)
        let mut tx = keys.tx;
        let conn_w = conn.clone();
        let _ = thread::spawn(move || {
            let mut last_ping = win::tick_ms();
            while conn_w.connected.load(Ordering::Acquire) {
                let next_msg = {
                    let mut q = conn_w.out_q.lock();
                    if q.is_empty() {
                        conn_w.out_cv.wait_timeout(&mut q, 200);
                    }
                    q.pop_front()
                };
                if !conn_w.connected.load(Ordering::Acquire) {
                    break;
                }
                if let Some(m) = next_msg {
                    if !write_encrypted_msg(&conn_w.stream, &mut tx, &m) {
                        conn_w.close();
                        break;
                    }
                }
                let now = win::tick_ms();
                if now.saturating_sub(last_ping) >= HEARTBEAT_INTERVAL_MS {
                    let ping = Message::Ping {
                        timestamp_us: win::now_us(),
                    };
                    if !write_encrypted_msg(&conn_w.stream, &mut tx, &ping) {
                        conn_w.close();
                        break;
                    }
                    last_ping = now;
                }
                // Check heartbeat timeout (2 seconds)
                let last_rx = conn_w.last_rx_ms.load(Ordering::Acquire);
                if now.saturating_sub(last_rx) > HEARTBEAT_TIMEOUT_MS {
                    crate::log_warn!("Peer {} heartbeat timeout", peer_id.to_hex());
                    conn_w.close();
                    break;
                }
            }
        });

        // Reader loop on current thread
        let mut rx = keys.rx;
        while conn.connected.load(Ordering::Acquire) && !self.stop.load(Ordering::Acquire) {
            let Some(msg) = read_encrypted_msg(&conn.stream, &mut rx) else {
                break;
            };
            conn.last_rx_ms.store(win::tick_ms(), Ordering::Release);
            match msg {
                Message::Ping { timestamp_us } => {
                    conn.enqueue(Message::Pong { timestamp_us });
                }
                Message::Pong { timestamp_us } => {
                    let rtt = win::now_us().saturating_sub(timestamp_us) as u32;
                    conn.rtt_us.store(rtt, Ordering::Relaxed);
                }
                other => {
                    if let Message::Hello { data_port: dp, .. } = &other {
                        conn.data_port.store(*dp as u32, Ordering::Relaxed);
                    }
                    self.handler.on_ctrl_message(peer_id, other);
                }
            }
        }

        conn.close();
        let was_active = {
            let mut list = self.conns.lock();
            if let Some(pos) = list.iter().position(|c| c.conn_seq == conn.conn_seq) {
                list.remove(pos);
                true
            } else {
                false
            }
        };
        if was_active {
            self.handler.on_peer_disconnected(peer_id);
        }
    }
}
