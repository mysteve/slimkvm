use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::mem::size_of;
use core::ptr;
use core::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Foundation::ERROR_BUFFER_OVERFLOW;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses,
    IP_ADAPTER_ADDRESSES_LH,
};
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, FIONBIO, INVALID_SOCKET, IN_ADDR, IPPROTO_TCP, IPPROTO_UDP, SD_BOTH, SOCK_DGRAM,
    SOCK_STREAM, SOCKADDR, SOCKADDR_IN, SOCKET, SOCKET_ERROR, SOL_SOCKET, SO_BROADCAST,
    SO_RCVTIMEO, SO_REUSEADDR, SO_SNDBUF, SO_SNDTIMEO, TCP_NODELAY, TIMEVAL, WSADATA, WSAStartup,
    accept, bind, closesocket, connect, freeaddrinfo, getaddrinfo, getsockname, ioctlsocket,
    listen, recv, recvfrom, select, send, sendto, setsockopt, shutdown, socket, ADDRINFOA, FD_SET,
};

static WSA_READY: AtomicBool = AtomicBool::new(false);

pub fn wsa_init() -> bool {
    if WSA_READY.load(Ordering::Acquire) {
        return true;
    }
    let mut data: WSADATA = unsafe { core::mem::zeroed() };
    let rc = unsafe { WSAStartup(0x0202, &mut data) };
    if rc == 0 {
        WSA_READY.store(true, Ordering::Release);
        true
    } else {
        false
    }
}

pub fn parse_ipv4(s: &str) -> Option<[u8; 4]> {
    let mut parts = [0u8; 4];
    let mut idx = 0usize;
    for tok in s.trim().split('.') {
        if idx >= 4 {
            return None;
        }
        let val: u16 = tok.parse().ok()?;
        if val > 255 {
            return None;
        }
        parts[idx] = val as u8;
        idx += 1;
    }
    if idx == 4 { Some(parts) } else { None }
}

pub fn format_ipv4(ip: [u8; 4]) -> String {
    let mut s = String::with_capacity(15);
    for i in 0..4 {
        if i > 0 {
            s.push('.');
        }
        push_u8(&mut s, ip[i]);
    }
    s
}

fn push_u8(out: &mut String, mut v: u8) {
    let mut buf = [0u8; 3];
    let mut n = 0;
    if v == 0 {
        out.push('0');
        return;
    }
    while v > 0 {
        buf[n] = b'0' + (v % 10);
        v /= 10;
        n += 1;
    }
    for i in (0..n).rev() {
        out.push(buf[i] as char);
    }
}

fn make_sockaddr_in(ip: [u8; 4], port: u16) -> SOCKADDR_IN {
    let mut addr: SOCKADDR_IN = unsafe { core::mem::zeroed() };
    addr.sin_family = AF_INET as u16;
    addr.sin_port = port.to_be();
    addr.sin_addr = IN_ADDR {
        S_un: windows_sys::Win32::Networking::WinSock::IN_ADDR_0 {
            S_addr: u32::from_ne_bytes(ip),
        },
    };
    addr
}

fn ip_from_sockaddr_in(addr: &SOCKADDR_IN) -> ([u8; 4], u16) {
    let ip = unsafe { addr.sin_addr.S_un.S_addr.to_ne_bytes() };
    let port = u16::from_be(addr.sin_port);
    (ip, port)
}

pub fn resolve_ipv4(host: &str) -> Option<[u8; 4]> {
    if let Some(ip) = parse_ipv4(host) {
        return Some(ip);
    }
    wsa_init();
    let mut c_host = Vec::with_capacity(host.len() + 1);
    c_host.extend_from_slice(host.as_bytes());
    c_host.push(0);

    let mut hints: ADDRINFOA = unsafe { core::mem::zeroed() };
    hints.ai_family = AF_INET as i32;
    hints.ai_socktype = SOCK_STREAM;
    let mut res: *mut ADDRINFOA = ptr::null_mut();
    let rc = unsafe { getaddrinfo(c_host.as_ptr(), ptr::null(), &hints, &mut res) };
    if rc != 0 || res.is_null() {
        return None;
    }
    let ip = unsafe {
        if (*res).ai_addr.is_null() {
            None
        } else {
            let sin = &*((*res).ai_addr as *const SOCKADDR_IN);
            Some(ip_from_sockaddr_in(sin).0)
        }
    };
    unsafe { freeaddrinfo(res) };
    ip
}

pub struct TcpStream {
    sock: SOCKET,
    peer: [u8; 4],
}

unsafe impl Send for TcpStream {}
unsafe impl Sync for TcpStream {}

impl TcpStream {
    pub fn connect_ipv4(ip: [u8; 4], port: u16, timeout_ms: u32) -> Option<Self> {
        wsa_init();
        let sock = unsafe { socket(AF_INET as i32, SOCK_STREAM, IPPROTO_TCP) };
        if sock == INVALID_SOCKET {
            return None;
        }
        // Use non-blocking connect + select for bounded timeout.
        let mut nb: u32 = 1;
        unsafe { ioctlsocket(sock, FIONBIO, &mut nb) };

        let sin = make_sockaddr_in(ip, port);
        let rc = unsafe {
            connect(
                sock,
                &sin as *const SOCKADDR_IN as *const SOCKADDR,
                size_of::<SOCKADDR_IN>() as i32,
            )
        };
        if rc == SOCKET_ERROR {
            let mut wfds: FD_SET = unsafe { core::mem::zeroed() };
            wfds.fd_count = 1;
            wfds.fd_array[0] = sock;
            let mut efds: FD_SET = unsafe { core::mem::zeroed() };
            efds.fd_count = 1;
            efds.fd_array[0] = sock;
            let tv = TIMEVAL {
                tv_sec: (timeout_ms / 1000) as i32,
                tv_usec: ((timeout_ms % 1000) * 1000) as i32,
            };
            let sel = unsafe { select(0, ptr::null_mut(), &mut wfds, &mut efds, &tv) };
            if sel <= 0 || efds.fd_count > 0 || wfds.fd_count == 0 {
                unsafe { closesocket(sock) };
                return None;
            }
        }
        // Restore blocking mode.
        nb = 0;
        unsafe { ioctlsocket(sock, FIONBIO, &mut nb) };
        Some(Self { sock, peer: ip })
    }

    pub fn raw_socket(&self) -> SOCKET {
        self.sock
    }

    pub fn peer_ip(&self) -> [u8; 4] {
        self.peer
    }

    pub fn set_nodelay(&self, enable: bool) {
        let v: i32 = if enable { 1 } else { 0 };
        unsafe {
            setsockopt(
                self.sock,
                IPPROTO_TCP,
                TCP_NODELAY,
                &v as *const i32 as *const u8,
                size_of::<i32>() as i32,
            );
        }
    }

    pub fn set_sndbuf(&self, bytes: i32) {
        unsafe {
            setsockopt(
                self.sock,
                SOL_SOCKET,
                SO_SNDBUF,
                &bytes as *const i32 as *const u8,
                size_of::<i32>() as i32,
            );
        }
    }

    pub fn set_timeouts(&self, read_ms: u32, write_ms: u32) {
        unsafe {
            setsockopt(
                self.sock,
                SOL_SOCKET,
                SO_RCVTIMEO,
                &read_ms as *const u32 as *const u8,
                size_of::<u32>() as i32,
            );
            setsockopt(
                self.sock,
                SOL_SOCKET,
                SO_SNDTIMEO,
                &write_ms as *const u32 as *const u8,
                size_of::<u32>() as i32,
            );
        }
    }

    pub fn read_exact(&self, buf: &mut [u8]) -> bool {
        let mut off = 0usize;
        while off < buf.len() {
            let chunk = (buf.len() - off).min(i32::MAX as usize) as i32;
            let n = unsafe { recv(self.sock, buf[off..].as_mut_ptr(), chunk, 0) };
            if n <= 0 {
                return false;
            }
            off += n as usize;
        }
        true
    }

    pub fn write_all(&self, buf: &[u8]) -> bool {
        let mut off = 0usize;
        while off < buf.len() {
            let chunk = (buf.len() - off).min(i32::MAX as usize) as i32;
            let n = unsafe { send(self.sock, buf[off..].as_ptr(), chunk, 0) };
            if n <= 0 {
                return false;
            }
            off += n as usize;
        }
        true
    }

    pub fn shutdown(&self) {
        unsafe {
            shutdown(self.sock, SD_BOTH);
        }
    }

    /// Non-blocking or timed poll via `select()` to check if incoming bytes are ready to read.
    pub fn has_readable_data(&self, timeout_ms: u32) -> bool {
        let mut rset: FD_SET = unsafe { core::mem::zeroed() };
        rset.fd_count = 1;
        rset.fd_array[0] = self.sock;
        let tv = TIMEVAL {
            tv_sec: (timeout_ms / 1000) as i32,
            tv_usec: ((timeout_ms % 1000) * 1000) as i32,
        };
        unsafe { select(0, &mut rset, ptr::null_mut(), ptr::null_mut(), &tv) > 0 }
    }
}

impl Drop for TcpStream {
    fn drop(&mut self) {
        if self.sock != INVALID_SOCKET {
            unsafe { closesocket(self.sock) };
        }
    }
}

pub struct TcpListener {
    sock: SOCKET,
}

unsafe impl Send for TcpListener {}
unsafe impl Sync for TcpListener {}

impl TcpListener {
    pub fn bind(port: u16) -> Option<Self> {
        Self::bind_addr([0, 0, 0, 0], port)
    }

    pub fn bind_loopback(port: u16) -> Option<Self> {
        Self::bind_addr([127, 0, 0, 1], port)
    }

    fn bind_addr(ip: [u8; 4], port: u16) -> Option<Self> {
        wsa_init();
        let sock = unsafe { socket(AF_INET as i32, SOCK_STREAM, IPPROTO_TCP) };
        if sock == INVALID_SOCKET {
            return None;
        }
        let reuse: i32 = 1;
        unsafe {
            setsockopt(
                sock,
                SOL_SOCKET,
                SO_REUSEADDR,
                &reuse as *const i32 as *const u8,
                size_of::<i32>() as i32,
            );
        }
        let sin = make_sockaddr_in(ip, port);
        if unsafe {
            bind(
                sock,
                &sin as *const SOCKADDR_IN as *const SOCKADDR,
                size_of::<SOCKADDR_IN>() as i32,
            )
        } == SOCKET_ERROR
        {
            unsafe { closesocket(sock) };
            return None;
        }
        if unsafe { listen(sock, 32) } == SOCKET_ERROR {
            unsafe { closesocket(sock) };
            return None;
        }
        Some(Self { sock })
    }

    pub fn local_port(&self) -> u16 {
        let mut sin: SOCKADDR_IN = unsafe { core::mem::zeroed() };
        let mut len = size_of::<SOCKADDR_IN>() as i32;
        if unsafe {
            getsockname(
                self.sock,
                &mut sin as *mut SOCKADDR_IN as *mut SOCKADDR,
                &mut len,
            )
        } == 0
        {
            u16::from_be(sin.sin_port)
        } else {
            0
        }
    }

    pub fn accept(&self) -> Option<(TcpStream, [u8; 4], u16)> {
        let mut sin: SOCKADDR_IN = unsafe { core::mem::zeroed() };
        let mut len = size_of::<SOCKADDR_IN>() as i32;
        let client = unsafe {
            accept(
                self.sock,
                &mut sin as *mut SOCKADDR_IN as *mut SOCKADDR,
                &mut len,
            )
        };
        if client == INVALID_SOCKET {
            return None;
        }
        let (ip, port) = ip_from_sockaddr_in(&sin);
        Some((TcpStream { sock: client, peer: ip }, ip, port))
    }

    pub fn close_now(&self) {
        unsafe {
            shutdown(self.sock, SD_BOTH);
            closesocket(self.sock);
        }
    }
}

impl Drop for TcpListener {
    fn drop(&mut self) {
        if self.sock != INVALID_SOCKET {
            unsafe { closesocket(self.sock) };
        }
    }
}

pub struct UdpSocket {
    sock: SOCKET,
}

unsafe impl Send for UdpSocket {}
unsafe impl Sync for UdpSocket {}

impl UdpSocket {
    pub fn bind(port: u16) -> Option<Self> {
        wsa_init();
        let sock = unsafe { socket(AF_INET as i32, SOCK_DGRAM, IPPROTO_UDP) };
        if sock == INVALID_SOCKET {
            return None;
        }
        let reuse: i32 = 1;
        unsafe {
            setsockopt(
                sock,
                SOL_SOCKET,
                SO_REUSEADDR,
                &reuse as *const i32 as *const u8,
                size_of::<i32>() as i32,
            );
        }
        let sin = make_sockaddr_in([0, 0, 0, 0], port);
        if unsafe {
            bind(
                sock,
                &sin as *const SOCKADDR_IN as *const SOCKADDR,
                size_of::<SOCKADDR_IN>() as i32,
            )
        } == SOCKET_ERROR
        {
            unsafe { closesocket(sock) };
            return None;
        }
        Some(Self { sock })
    }

    pub fn set_broadcast(&self, enable: bool) {
        let v: i32 = if enable { 1 } else { 0 };
        unsafe {
            setsockopt(
                self.sock,
                SOL_SOCKET,
                SO_BROADCAST,
                &v as *const i32 as *const u8,
                size_of::<i32>() as i32,
            );
        }
    }

    pub fn set_recv_timeout(&self, ms: u32) {
        unsafe {
            setsockopt(
                self.sock,
                SOL_SOCKET,
                SO_RCVTIMEO,
                &ms as *const u32 as *const u8,
                size_of::<u32>() as i32,
            );
        }
    }

    pub fn send_to(&self, ip: [u8; 4], port: u16, data: &[u8]) -> bool {
        let sin = make_sockaddr_in(ip, port);
        let n = unsafe {
            sendto(
                self.sock,
                data.as_ptr(),
                data.len() as i32,
                0,
                &sin as *const SOCKADDR_IN as *const SOCKADDR,
                size_of::<SOCKADDR_IN>() as i32,
            )
        };
        n == data.len() as i32
    }

    pub fn recv_from(&self, buf: &mut [u8]) -> Option<(usize, [u8; 4], u16)> {
        let mut sin: SOCKADDR_IN = unsafe { core::mem::zeroed() };
        let mut len = size_of::<SOCKADDR_IN>() as i32;
        let n = unsafe {
            recvfrom(
                self.sock,
                buf.as_mut_ptr(),
                buf.len() as i32,
                0,
                &mut sin as *mut SOCKADDR_IN as *mut SOCKADDR,
                &mut len,
            )
        };
        if n <= 0 {
            return None;
        }
        let (ip, port) = ip_from_sockaddr_in(&sin);
        Some((n as usize, ip, port))
    }
}

impl Drop for UdpSocket {
    fn drop(&mut self) {
        if self.sock != INVALID_SOCKET {
            unsafe { closesocket(self.sock) };
        }
    }
}

/// Enumerate 255.255.255.255 plus all active IPv4 interface subnet broadcast addresses.
pub fn get_broadcast_addrs() -> Vec<[u8; 4]> {
    let mut addrs = Vec::new();
    addrs.push([255, 255, 255, 255]);

    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut sz: u32 = 16384;
    let mut buf = vec![0u8; sz as usize];
    let mut rc = unsafe {
        GetAdaptersAddresses(
            AF_INET as u32,
            flags,
            ptr::null(),
            buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
            &mut sz,
        )
    };
    if rc == ERROR_BUFFER_OVERFLOW {
        buf.resize(sz as usize, 0);
        rc = unsafe {
            GetAdaptersAddresses(
                AF_INET as u32,
                flags,
                ptr::null(),
                buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
                &mut sz,
            )
        };
    }
    if rc != 0 {
        return addrs;
    }

    unsafe {
        let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !cur.is_null() {
            // IfOperStatusUp == 1
            if (*cur).OperStatus == 1 {
                let mut uni = (*cur).FirstUnicastAddress;
                while !uni.is_null() {
                    let sa = (*uni).Address.lpSockaddr;
                    if !sa.is_null() && (*sa).sa_family == AF_INET as u16 {
                        let sin = &*(sa as *const SOCKADDR_IN);
                        let ip = ip_from_sockaddr_in(sin).0;
                        let prefix = (*uni).OnLinkPrefixLength;
                        if ip[0] != 127 && prefix <= 32 {
                            let ip_u32 = u32::from_be_bytes(ip);
                            let mask = if prefix == 0 {
                                0u32
                            } else {
                                !0u32 << (32 - prefix)
                            };
                            let bcast = (ip_u32 | !mask).to_be_bytes();
                            if !addrs.contains(&bcast) {
                                addrs.push(bcast);
                            }
                        }
                    }
                    uni = (*uni).Next;
                }
            }
            cur = (*cur).Next;
        }
    }
    addrs
}
