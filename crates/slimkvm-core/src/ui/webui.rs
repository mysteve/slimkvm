use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::size_of;
use core::ptr;
use core::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Foundation::{CloseHandle, HWND};
use windows_sys::Win32::Networking::WinSock::recv;
use windows_sys::Win32::System::Environment::GetEnvironmentVariableW;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW,
};

use crate::config::{DEFAULT_CTRL_PORT, Language, NodeId, Options};
use crate::net::crypto::{random_bytes, sha1};
use crate::sys::net::{TcpListener, TcpStream, format_ipv4, resolve_ipv4};
use crate::sys::perf::PerfSnapshot;
use crate::sys::sync::SrwLock;
use crate::sys::{fs, thread, win, wstr};
use crate::ui::i18n;
use crate::ui::tray::{
    RemoteInputCmd, StreamConfig, TrayStatus, UiBridge, VideoFramePacket, tray_hwnd,
};
use crate::util::encoding::{ct_eq, hex_encode};
use crate::util::log::LogLevel;

/// Build-time RFC 1952 gzip-compressed modern single-file HTML/CSS/SVG/JS Web UI.
pub static WEBUI_HTML_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/webui.html.gz"));

const MAX_HTTP_HDR: usize = 16 * 1024;
const MAX_JSON_BODY: usize = 128 * 1024;

static ACTIVE_SERVER: SrwLock<Option<(u16, String)>> = SrwLock::new(None);
static EXTERNAL_OPEN_HANDLER: SrwLock<Option<fn()>> = SrwLock::new(None);

/// Register an external UI host callback (e.g. Tauri v2 window builder) for opening the Control Panel.
pub fn set_external_open_handler(cb: fn()) {
    *EXTERNAL_OPEN_HANDLER.lock() = Some(cb);
}

/// Return `(port, session_token)` of the currently active local WebUI server.
pub fn get_active_server_info() -> Option<(u16, String)> {
    ACTIVE_SERVER.lock().clone()
}

pub struct WebUiServer {
    port: u16,
    token: String,
    stop: Arc<AtomicBool>,
    opened_window: AtomicBool,
    listener: SrwLock<Option<Arc<TcpListener>>>,
}

impl WebUiServer {
    /// Start the loopback-only (`127.0.0.1:0`) micro HTTP/JSON UI server with a random 128-bit token.
    pub fn start(bridge: Arc<dyn UiBridge>) -> Option<Arc<Self>> {
        let listener = TcpListener::bind_loopback(0)?;
        let port = listener.local_port();
        if port == 0 {
            return None;
        }
        let mut tok_bytes = [0u8; 16];
        if !random_bytes(&mut tok_bytes) {
            return None;
        }
        let token = hex_encode(&tok_bytes);
        let listener = Arc::new(listener);
        let stop = Arc::new(AtomicBool::new(false));

        let srv = Arc::new(Self {
            port,
            token: token.clone(),
            stop: stop.clone(),
            opened_window: AtomicBool::new(false),
            listener: SrwLock::new(Some(listener.clone())),
        });

        let l_clone = listener.clone();
        let tok_clone = token.clone();
        *ACTIVE_SERVER.lock() = Some((port, token));
        let _ = thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                let Some((stream, ip, _)) = l_clone.accept() else {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    thread::sleep_ms(40);
                    continue;
                };
                // Double-check strictly loopback source
                if ip != [127, 0, 0, 1] {
                    continue;
                }
                let b = bridge.clone();
                let t = tok_clone.clone();
                let p = port;
                let _ = thread::spawn(move || {
                    handle_http_client(stream, p, &t, &b);
                });
            }
        });

        crate::log_info!("WebUI listening on 127.0.0.1:{}", port);
        Some(srv)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn url(&self) -> String {
        let mut s = String::with_capacity(64);
        s.push_str("http://127.0.0.1:");
        push_u64(&mut s, self.port as u64);
        s.push_str("/?token=");
        s.push_str(&self.token);
        s
    }

    /// Open Control Panel via registered external host (e.g. Tauri v2), native WebView2, or browser fallback.
    pub fn open_app_window(&self) {
        if let Some(cb) = *EXTERNAL_OPEN_HANDLER.lock() {
            cb();
            return;
        }
        let url = self.url();
        if crate::ui::window::open_or_focus(&url) {
            self.opened_window.store(true, Ordering::Release);
            return;
        }
        if !launch_browser_app_window(&url) {
            win::open_file_in_shell(&url);
        }
    }

    pub fn stop(&self) {
        {
            let mut g = ACTIVE_SERVER.lock();
            if let Some((p, _)) = *g {
                if p == self.port {
                    *g = None;
                }
            }
        }
        if self.opened_window.swap(false, Ordering::AcqRel) {
            crate::ui::window::close_if_open();
        }
        self.stop.store(true, Ordering::Release);
        if let Some(l) = self.listener.lock().take() {
            l.close_now();
        }
    }
}

fn env_str(name: &str) -> String {
    let w = wstr::to_wide(name);
    let mut buf = [0u16; 512];
    let n = unsafe { GetEnvironmentVariableW(w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if n == 0 || n as usize >= buf.len() {
        String::new()
    } else {
        wstr::from_wide(&buf[..n as usize])
    }
}

fn find_chromium_exe() -> Option<String> {
    let pf86 = env_str("ProgramFiles(x86)");
    let pf = env_str("ProgramFiles");
    let local = env_str("LOCALAPPDATA");
    let candidates = [
        (&pf86, "\\Microsoft\\Edge\\Application\\msedge.exe"),
        (&pf, "\\Microsoft\\Edge\\Application\\msedge.exe"),
        (&local, "\\Microsoft\\Edge\\Application\\msedge.exe"),
        (&pf, "\\Google\\Chrome\\Application\\chrome.exe"),
        (&pf86, "\\Google\\Chrome\\Application\\chrome.exe"),
        (&local, "\\Google\\Chrome\\Application\\chrome.exe"),
    ];
    for (base, rel) in candidates {
        if base.is_empty() {
            continue;
        }
        let mut p = base.clone();
        p.push_str(rel);
        if fs::path_exists(&p) {
            return Some(p);
        }
    }
    None
}

fn launch_browser_app_window(url: &str) -> bool {
    let Some(exe) = find_chromium_exe() else {
        return false;
    };
    let mut cmd = String::with_capacity(exe.len() + url.len() + 64);
    cmd.push('"');
    cmd.push_str(&exe);
    cmd.push_str("\" --app=\"");
    cmd.push_str(url);
    cmd.push_str("\" --window-size=980,680");

    let mut wcmd = wstr::to_wide(&cmd);
    let mut si: STARTUPINFOW = unsafe { core::mem::zeroed() };
    si.cb = size_of::<STARTUPINFOW>() as u32;
    let mut pi: PROCESS_INFORMATION = unsafe { core::mem::zeroed() };
    let ok = unsafe {
        CreateProcessW(
            ptr::null(),
            wcmd.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            0,
            ptr::null(),
            ptr::null(),
            &si,
            &mut pi,
        )
    };
    if ok != 0 {
        unsafe {
            CloseHandle(pi.hThread);
            CloseHandle(pi.hProcess);
        }
        true
    } else {
        false
    }
}

// ---------- Minimal HTTP/1.1 Loopback Request Handler ----------

struct HttpHead {
    hdr_str: String,
    content_len: u64,
    leftover: Vec<u8>,
}

fn read_http_head(stream: &TcpStream) -> Option<HttpHead> {
    stream.set_timeouts(15_000, 15_000);
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 2048];
    while buf.len() < MAX_HTTP_HDR {
        let n = unsafe { recv(stream.raw_socket(), tmp.as_mut_ptr(), tmp.len() as i32, 0) };
        if n <= 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n as usize]);
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            let hdr_str = String::from_utf8_lossy(&buf[..pos]).into_owned();
            let mut content_len: u64 = 0;
            for line in hdr_str.split("\r\n").skip(1) {
                if let Some((k, v)) = line.split_once(':') {
                    if k.trim().eq_ignore_ascii_case("content-length") {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
            }
            let leftover = buf[pos + 4..].to_vec();
            return Some(HttpHead {
                hdr_str,
                content_len,
                leftover,
            });
        }
    }
    None
}

fn read_small_body(stream: &TcpStream, head: &HttpHead) -> Option<String> {
    let want = head.content_len.min(MAX_JSON_BODY as u64) as usize;
    let mut body = Vec::with_capacity(want);
    let take0 = head.leftover.len().min(want);
    body.extend_from_slice(&head.leftover[..take0]);
    let mut tmp = [0u8; 2048];
    while body.len() < want {
        let rem = (want - body.len()).min(tmp.len()) as i32;
        let n = unsafe { recv(stream.raw_socket(), tmp.as_mut_ptr(), rem, 0) };
        if n <= 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n as usize]);
    }
    Some(String::from_utf8_lossy(&body).into_owned())
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    for kv in query.split('&') {
        if let Some((k, v)) = kv.split_once('=') {
            if k == key {
                return Some(v);
            }
        }
    }
    None
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(hex_s) = core::str::from_utf8(&b[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex_s, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        } else if b[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    for i in 0..=(hay.len() - needle.len()) {
        if &hay[i..i + needle.len()] == needle {
            return Some(i);
        }
    }
    None
}

#[inline(never)]
fn send_http(stream: &TcpStream, status: &str, content_type: &str, extra_hdr: &str, body: &[u8]) {
    let mut hdr = String::with_capacity(256);
    hdr.push_str("HTTP/1.1 ");
    hdr.push_str(status);
    hdr.push_str("\r\nContent-Type: ");
    hdr.push_str(content_type);
    hdr.push_str("\r\nContent-Length: ");
    push_u64(&mut hdr, body.len() as u64);
    hdr.push_str("\r\nCache-Control: no-store\r\nX-Frame-Options: DENY\r\nX-Content-Type-Options: nosniff\r\n");
    hdr.push_str(extra_hdr);
    hdr.push_str("Connection: close\r\n\r\n");
    let _ = stream.write_all(hdr.as_bytes());
    if !body.is_empty() {
        let _ = stream.write_all(body);
    }
}

fn handle_http_client(stream: TcpStream, port: u16, token: &str, bridge: &Arc<dyn UiBridge>) {
    let Some(head) = read_http_head(&stream) else {
        return;
    };

    let mut lines = head.hdr_str.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));

    // Host header validation (DNS rebinding protection)
    let mut host_val = "";
    let mut req_tok = "";
    let mut origin_val = "";
    let mut upgrade_val = "";
    let mut ws_key = "";
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let kt = k.trim();
            let vt = v.trim();
            if kt.eq_ignore_ascii_case("host") {
                host_val = vt;
            } else if kt.eq_ignore_ascii_case("x-slimkvm-token") {
                req_tok = vt;
            } else if kt.eq_ignore_ascii_case("origin") {
                origin_val = vt;
            } else if kt.eq_ignore_ascii_case("upgrade") {
                upgrade_val = vt;
            } else if kt.eq_ignore_ascii_case("sec-websocket-key") {
                ws_key = vt;
            }
        }
    }

    let mut host_ip = String::from("127.0.0.1:");
    push_u64(&mut host_ip, port as u64);
    let mut host_lh = String::from("localhost:");
    push_u64(&mut host_lh, port as u64);
    if !host_val.is_empty() && host_val != host_ip && host_val != host_lh {
        send_http(&stream, "403 Forbidden", "text/plain", "", b"forbidden host");
        return;
    }
    let mut cors_hdr = String::new();
    if !origin_val.is_empty() {
        let mut orig_ip = String::from("http://");
        orig_ip.push_str(&host_ip);
        let mut orig_lh = String::from("http://");
        orig_lh.push_str(&host_lh);
        let allowed = origin_val == orig_ip
            || origin_val == orig_lh
            || origin_val == "http://tauri.localhost"
            || origin_val == "https://tauri.localhost"
            || origin_val == "tauri://localhost"
            || origin_val == "http://localhost:1420"
            || origin_val == "http://127.0.0.1:1420";
        if !allowed {
            send_http(&stream, "403 Forbidden", "text/plain", "", b"forbidden origin");
            return;
        }
        cors_hdr.push_str("Access-Control-Allow-Origin: ");
        cors_hdr.push_str(origin_val);
        cors_hdr.push_str("\r\nAccess-Control-Allow-Headers: X-SlimKVM-Token, Content-Type\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nVary: Origin\r\n");
    }

    if method == "OPTIONS" {
        send_http(&stream, "204 No Content", "text/plain", &cors_hdr, &[]);
        return;
    }

    // Serve gzipped single-file SPA on GET /
    if method == "GET" && (path == "/" || path == "/index.html") {
        let csp = "Content-Encoding: gzip\r\nContent-Security-Policy: default-src 'self' 'unsafe-inline' data: blob:; connect-src 'self' ws://127.0.0.1:* ws://localhost:*\r\n";
        send_http(
            &stream,
            "200 OK",
            "text/html; charset=utf-8",
            csp,
            WEBUI_HTML_GZ,
        );
        return;
    }

    // All /api/* and /ws/* endpoints strictly require valid 128-bit session token
    let query_tok = query_param(query, "token").unwrap_or("");
    let candidate = if !req_tok.is_empty() { req_tok } else { query_tok };
    if !ct_eq(candidate.as_bytes(), token.as_bytes()) {
        send_http(
            &stream,
            "403 Forbidden",
            "application/json",
            &cors_hdr,
            br#"{"error":"unauthorized"}"#,
        );
        return;
    }

    let cors = cors_hdr.as_str();

    // RFC 6455 WebSocket endpoint for 60 FPS push H.264 video + zero-overhead mouse/keyboard input
    if method == "GET" && path == "/ws/remote" && upgrade_val.eq_ignore_ascii_case("websocket") && !ws_key.is_empty() {
        handle_ws_remote(stream, query, ws_key, bridge);
        return;
    }

    // Streaming binary file upload directly into encrypted P2P Data Channel (zero full-file RAM buffer!)
    if method == "POST" && path == "/api/files/push" {
        let peer_hex = query_param(query, "peer").unwrap_or("");
        let name_enc = query_param(query, "name").unwrap_or("file.bin");
        let file_name = percent_decode(name_enc);
        let Some(peer_id) = NodeId::from_hex(peer_hex) else {
            send_http(&stream, "400 Bad Request", "application/json", "", br#"{"error":"bad_peer"}"#);
            return;
        };
        let total = head.content_len;
        let mut left_pos = 0usize;
        let mut remaining = total;
        let mut reader = |dst: &mut [u8]| -> Option<usize> {
            if remaining == 0 {
                return Some(0);
            }
            let max_take = (dst.len() as u64).min(remaining) as usize;
            if left_pos < head.leftover.len() {
                let avail = head.leftover.len() - left_pos;
                let n = avail.min(max_take);
                dst[..n].copy_from_slice(&head.leftover[left_pos..left_pos + n]);
                left_pos += n;
                remaining -= n as u64;
                return Some(n);
            }
            let n = unsafe { recv(stream.raw_socket(), dst.as_mut_ptr(), max_take as i32, 0) };
            if n <= 0 {
                return None;
            }
            let nu = n as usize;
            remaining = remaining.saturating_sub(nu as u64);
            Some(nu)
        };
        match bridge.push_file_stream(peer_id, &file_name, total, &mut reader) {
            Some(saved) => {
                let mut out = String::from("{\"ok\":true,\"saved_path\":");
                json_push_str(&mut out, &saved);
                out.push('}');
                send_http(&stream, "200 OK", "application/json; charset=utf-8", cors, out.as_bytes());
            }
            None => {
                send_http(&stream, "502 Bad Gateway", "application/json", cors, br#"{"error":"push_failed"}"#);
            }
        }
        return;
    }

    // Remote Desktop JPEG frame stream endpoint
    if method == "GET" && path == "/api/remote/frame" {
        let peer_hex = query_param(query, "peer").unwrap_or("");
        let Some(peer_id) = NodeId::from_hex(peer_hex) else {
            send_http(&stream, "400 Bad Request", "application/json", cors, br#"{"error":"bad_peer"}"#);
            return;
        };
        let mon: u8 = query_param(query, "mon").and_then(|s| s.parse().ok()).unwrap_or(0);
        let max_w: u16 = query_param(query, "w").and_then(|s| s.parse().ok()).unwrap_or(1280);
        let q: u8 = query_param(query, "q").and_then(|s| s.parse().ok()).unwrap_or(70);
        let last_h: u64 = query_param(query, "h").and_then(|s| s.parse().ok()).unwrap_or(0);

        let Some(frame) = bridge.fetch_remote_screen(peer_id, mon, max_w, q, last_h) else {
            send_http(&stream, "502 Bad Gateway", "application/json", cors, br#"{"error":"capture_failed"}"#);
            return;
        };
        let mut extra = String::with_capacity(128 + cors.len());
        extra.push_str(cors);
        push_kv_u64(&mut extra, "X-Frame-Hash: ", frame.frame_hash);
        push_kv_u64(&mut extra, "\r\nX-Encode-Us: ", frame.encode_us as u64);
        push_kv_u64(&mut extra, "\r\nX-Frame-W: ", frame.width as u64);
        push_kv_u64(&mut extra, "\r\nX-Frame-H: ", frame.height as u64);
        extra.push_str("\r\n");
        if frame.unchanged {
            send_http(&stream, "204 No Content", "image/jpeg", &extra, &[]);
        } else {
            send_http(&stream, "200 OK", "image/jpeg", &extra, &frame.jpeg_data);
        }
        return;
    }

    let body_str = read_small_body(&stream, &head).unwrap_or_default();
    let body = body_str.as_str();

    match (method, path) {
        ("GET", "/api/state") => {
            let json = build_state_json(bridge);
            send_http(
                &stream,
                "200 OK",
                "application/json; charset=utf-8",
                cors,
                json.as_bytes(),
            );
        }
        ("GET", "/api/perf") => {
            let remote_id = query_param(query, "peer").and_then(NodeId::from_hex);
            let json = build_perf_json(bridge, remote_id);
            send_http(
                &stream,
                "200 OK",
                "application/json; charset=utf-8",
                cors,
                json.as_bytes(),
            );
        }
        ("GET", "/api/clipboard") => {
            let json = build_clipboard_json(bridge);
            send_http(
                &stream,
                "200 OK",
                "application/json; charset=utf-8",
                cors,
                json.as_bytes(),
            );
        }
        ("POST", "/api/clipboard/push") => {
            let peer_id = json_get_str(body, "peer").and_then(|s| NodeId::from_hex(&s));
            let text = json_get_str(body, "text").unwrap_or_default();
            let ok = bridge.push_text_clipboard(peer_id, &text);
            let resp = if ok { br#"{"ok":true}"#.as_slice() } else { br#"{"ok":false}"#.as_slice() };
            send_http(&stream, "200 OK", "application/json", cors, resp);
        }
        ("POST", "/api/remote/input") => {
            let ok = handle_remote_input_json(bridge, body);
            let resp = if ok { br#"{"ok":true}"#.as_slice() } else { br#"{"ok":false}"#.as_slice() };
            send_http(&stream, "200 OK", "application/json", cors, resp);
        }
        ("POST", "/api/layout") => {
            apply_layout_from_json(bridge, body);
            send_http(&stream, "200 OK", "application/json", cors, br#"{"ok":true}"#);
        }
        ("POST", "/api/layout/reset") => {
            bridge.reset_layout_grid();
            send_http(&stream, "200 OK", "application/json", cors, br#"{"ok":true}"#);
        }
        ("POST", "/api/options") => {
            apply_options_from_json(bridge, body);
            send_http(&stream, "200 OK", "application/json", cors, br#"{"ok":true}"#);
        }
        ("POST", "/api/language") => {
            if let Some(code) = json_get_str(body, "language") {
                bridge.set_language(Language::from_str_code(&code));
            }
            send_http(&stream, "200 OK", "application/json", cors, br#"{"ok":true}"#);
        }
        ("POST", "/api/pair") => {
            let host = json_get_str(body, "ip").unwrap_or_default();
            let port_v = json_get_i64(body, "port").unwrap_or(DEFAULT_CTRL_PORT as i64) as u16;
            if let Some(ip) = resolve_ipv4(&host) {
                bridge.start_pair_with(ip, if port_v == 0 { DEFAULT_CTRL_PORT } else { port_v });
                send_http(&stream, "200 OK", "application/json", cors, br#"{"ok":true}"#);
            } else {
                send_http(
                    &stream,
                    "400 Bad Request",
                    "application/json",
                    cors,
                    br#"{"error":"invalid_ip"}"#,
                );
            }
        }
        ("POST", "/api/unpair") => {
            if let Some(hex) = json_get_str(body, "node_id") {
                if let Some(id) = NodeId::from_hex(&hex) {
                    bridge.unpair_peer(id);
                }
            }
            send_http(&stream, "200 OK", "application/json", cors, br#"{"ok":true}"#);
        }
        ("POST", "/api/peer/allow") => {
            if let (Some(hex), Some(allow)) = (
                json_get_str(body, "node_id"),
                json_get_bool(body, "allow"),
            ) {
                if let Some(id) = NodeId::from_hex(&hex) {
                    bridge.set_peer_allow_control(id, allow);
                }
            }
            send_http(&stream, "200 OK", "application/json", cors, br#"{"ok":true}"#);
        }
        ("POST", "/api/window") => {
            let op = json_get_str(body, "op").unwrap_or_default();
            let mut max_state = crate::ui::window::is_maximized();
            match op.as_str() {
                "drag" => crate::ui::window::send_drag(),
                "resize" => {
                    if let Some(dir) = json_get_i64(body, "dir") {
                        crate::ui::window::send_resize(dir.clamp(0, 32) as usize);
                    }
                }
                "min" => crate::ui::window::minimize(),
                "toggle_max" => {
                    max_state = crate::ui::window::toggle_maximize();
                }
                "fullscreen" => {
                    let on = json_get_bool(body, "on").unwrap_or(false);
                    crate::ui::window::set_fullscreen(on);
                }
                "theme" => {
                    let dark = json_get_bool(body, "dark").unwrap_or(false);
                    crate::ui::window::set_theme(dark);
                }
                "close" => crate::ui::window::close_if_open(),
                _ => {}
            }
            let mut out = String::from("{\"ok\":true,\"maximized\":");
            out.push_str(if max_state { "true" } else { "false" });
            out.push('}');
            send_http(&stream, "200 OK", "application/json", cors, out.as_bytes());
        }
        ("POST", "/api/action") => {
            let act = json_get_str(body, "action").unwrap_or_default();
            let owner: HWND = tray_hwnd();
            match act.as_str() {
                "toggle_pause" => bridge.toggle_pause(),
                "toggle_lock" => bridge.toggle_lock_local(),
                "refresh" => bridge.trigger_discovery_refresh(),
                "reconnect" => bridge.reconnect_now(),
                "clean_recv" => bridge.clean_recv_dir(),
                "open_log" => bridge.open_log(),
                "dl_copy" => bridge.trigger_download_and_copy(owner),
                "dl_folder" => bridge.trigger_download_to_folder(owner),
                _ => {}
            }
            send_http(&stream, "200 OK", "application/json", cors, br#"{"ok":true}"#);
        }
        _ => {
            send_http(&stream, "404 Not Found", "application/json", cors, br#"{"error":"not_found"}"#);
        }
    }
}

fn handle_remote_input_json(bridge: &Arc<dyn UiBridge>, body: &str) -> bool {
    let Some(peer_hex) = json_get_str(body, "peer") else {
        return false;
    };
    let Some(peer_id) = NodeId::from_hex(&peer_hex) else {
        return false;
    };
    let kind = json_get_str(body, "kind").unwrap_or_default();
    let cmd = match kind.as_str() {
        "move" => RemoteInputCmd::AbsMouse {
            norm_x: json_get_i64(body, "x").unwrap_or(0).clamp(0, 65535) as u16,
            norm_y: json_get_i64(body, "y").unwrap_or(0).clamp(0, 65535) as u16,
            monitor_idx: json_get_i64(body, "mon").unwrap_or(0).clamp(0, 255) as u8,
        },
        "btn" => RemoteInputCmd::Button {
            button: json_get_i64(body, "b").unwrap_or(0).clamp(0, 4) as u8,
            down: json_get_bool(body, "down").unwrap_or(false),
        },
        "wheel" => RemoteInputCmd::Wheel {
            horizontal: json_get_bool(body, "h").unwrap_or(false),
            delta: json_get_i64(body, "d").unwrap_or(0).clamp(-32768, 32767) as i16,
        },
        "key" => RemoteInputCmd::Key {
            scancode: json_get_i64(body, "sc").unwrap_or(0).clamp(0, 65535) as u16,
            extended: json_get_bool(body, "ext").unwrap_or(false),
            up: json_get_bool(body, "up").unwrap_or(false),
        },
        "release" => RemoteInputCmd::ReleaseAll,
        "sas" => RemoteInputCmd::Sas,
        "privacy" => RemoteInputCmd::PrivacyScreen {
            enabled: json_get_bool(body, "on").unwrap_or(false),
        },
        _ => return false,
    };
    bridge.send_remote_input(peer_id, cmd)
}

#[inline(never)]
fn push_u64(out: &mut String, mut v: u64) {
    let mut buf = [0u8; 20];
    let mut i = 20usize;
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    if let Ok(s) = core::str::from_utf8(&buf[i..]) {
        out.push_str(s);
    }
}

#[inline(never)]
fn push_i64(out: &mut String, v: i64) {
    if v < 0 {
        out.push('-');
        push_u64(out, v.unsigned_abs());
    } else {
        push_u64(out, v as u64);
    }
}

#[inline(never)]
fn push_kv_u64(out: &mut String, prefix: &str, v: u64) {
    out.push_str(prefix);
    push_u64(out, v);
}

#[inline(never)]
fn push_kv_bool(out: &mut String, prefix: &str, v: bool) {
    out.push_str(prefix);
    out.push_str(if v { "true" } else { "false" });
}

#[inline(never)]
fn push_perf_obj(out: &mut String, p: &PerfSnapshot) {
    push_kv_u64(out, "{\"cpu_pct_10\":", p.cpu_pct_10 as u64);
    push_kv_u64(out, ",\"mem_used_mb\":", p.mem_used_mb as u64);
    push_kv_u64(out, ",\"mem_total_mb\":", p.mem_total_mb as u64);
    push_kv_u64(out, ",\"mem_pct\":", p.mem_pct as u64);
    push_kv_u64(out, ",\"proc_mem_kb\":", p.proc_mem_kb as u64);
    push_kv_u64(out, ",\"net_tx_bps\":", p.net_tx_bps);
    push_kv_u64(out, ",\"net_rx_bps\":", p.net_rx_bps);
    push_kv_u64(out, ",\"net_tx_total\":", p.net_tx_total);
    push_kv_u64(out, ",\"net_rx_total\":", p.net_rx_total);
    push_kv_u64(out, ",\"input_eps\":", p.input_eps as u64);
    push_kv_u64(out, ",\"last_encode_us\":", p.last_encode_us as u64);
    push_kv_u64(out, ",\"uptime_sec\":", p.uptime_sec);
    out.push('}');
}

#[inline(never)]
fn build_perf_json(bridge: &Arc<dyn UiBridge>, remote_id: Option<NodeId>) -> String {
    let (local, remote) = bridge.get_perf_telemetry(remote_id);
    let paired = bridge.get_paired_peers_status();
    let xfers = bridge.get_transfer_history();
    let mut s = String::with_capacity(1536);
    s.push_str("{\"local\":");
    push_perf_obj(&mut s, &local);
    s.push_str(",\"remote\":");
    match remote {
        Some(r) => push_perf_obj(&mut s, &r),
        None => s.push_str("null"),
    }
    s.push_str(",\"peers\":[");
    for (i, (p, online, rtt_us)) in paired.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str("{\"node_id\":");
        json_push_str(&mut s, &p.node_id.to_hex());
        s.push_str(",\"name\":");
        json_push_str(&mut s, &p.name);
        push_kv_bool(&mut s, ",\"online\":", *online);
        push_kv_u64(&mut s, ",\"rtt_us\":", *rtt_us as u64);
        s.push('}');
    }
    s.push_str("],\"transfers\":[");
    for (i, x) in xfers.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        push_kv_u64(&mut s, "{\"id\":", x.id);
        s.push_str(",\"peer_name\":");
        json_push_str(&mut s, &x.peer_name);
        s.push_str(",\"file_name\":");
        json_push_str(&mut s, &x.file_name);
        push_kv_u64(&mut s, ",\"total_bytes\":", x.total_bytes);
        push_kv_u64(&mut s, ",\"done_bytes\":", x.done_bytes);
        push_kv_bool(&mut s, ",\"is_upload\":", x.is_upload);
        push_kv_u64(&mut s, ",\"status\":", x.status as u64);
        push_kv_u64(&mut s, ",\"speed_bps\":", x.speed_bps);
        s.push_str(",\"saved_path\":");
        json_push_str(&mut s, &x.saved_path);
        s.push('}');
    }
    s.push_str("]}");
    s
}

#[inline(never)]
fn build_clipboard_json(bridge: &Arc<dyn UiBridge>) -> String {
    let c = bridge.get_clipboard_preview();
    let mut s = String::with_capacity(512);
    s.push_str("{\"kind\":");
    json_push_str(&mut s, c.kind);
    s.push_str(",\"origin\":");
    json_push_str(&mut s, &c.origin_name);
    push_kv_u64(&mut s, ",\"size_bytes\":", c.size_bytes);
    push_kv_u64(&mut s, ",\"file_count\":", c.file_count as u64);
    s.push_str(",\"text\":");
    json_push_str(&mut s, &c.text_snippet);
    s.push('}');
    s
}

// ---------- Compact Hand-Written JSON Serializer & Parser (zero serde bloat!) ----------

#[inline(never)]
fn json_push_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                const HEX: &[u8; 16] = b"0123456789abcdef";
                let v = c as u32;
                out.push_str("\\u00");
                out.push(HEX[((v >> 4) & 0xF) as usize] as char);
                out.push(HEX[(v & 0xF) as usize] as char);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[inline(never)]
fn build_state_json(bridge: &Arc<dyn UiBridge>) -> String {
    let snap = bridge.get_ui_snapshot();
    let nodes = bridge.get_layout_nodes();
    let disc = bridge.get_discovered_peers();
    let paired = bridge.get_paired_peers_status();
    let o = bridge.get_options();
    let recv_bytes = bridge.recv_dir_size_bytes();

    let st_str = match snap.status {
        TrayStatus::Disconnected => "disconnected",
        TrayStatus::ConnectedLocal => "local",
        TrayStatus::ControllingRemote => "remote",
        TrayStatus::Error => "error",
    };

    let mut s = String::with_capacity(2048);
    s.push_str("{\"local_node_id\":");
    json_push_str(&mut s, &snap.local_node_id.to_hex());
    s.push_str(",\"local_name\":");
    json_push_str(&mut s, &snap.local_name);
    push_kv_u64(&mut s, ",\"ctrl_port\":", snap.ctrl_port as u64);
    push_kv_u64(&mut s, ",\"data_port\":", snap.data_port as u64);
    push_kv_u64(&mut s, ",\"discovery_port\":", snap.discovery_port as u64);
    push_kv_bool(&mut s, ",\"portable\":", snap.portable);
    s.push_str(",\"status\":");
    json_push_str(&mut s, st_str);
    s.push_str(",\"active_target_name\":");
    json_push_str(&mut s, &snap.active_target_name);
    push_kv_bool(&mut s, ",\"paused\":", bridge.is_paused());
    push_kv_bool(&mut s, ",\"locked_local\":", bridge.is_locked_local());
    push_kv_u64(&mut s, ",\"layout_version\":", snap.layout_version);
    push_kv_u64(&mut s, ",\"recv_bytes\":", recv_bytes);
    push_kv_bool(&mut s, ",\"native_window\":", crate::ui::window::is_open());
    push_kv_bool(&mut s, ",\"maximized\":", crate::ui::window::is_maximized());
    push_kv_bool(&mut s, ",\"fullscreen\":", crate::ui::window::is_fullscreen());
    s.push_str(",\"effective_lang\":");
    json_push_str(&mut s, i18n::effective_lang_code());

    // Nodes
    s.push_str(",\"nodes\":[");
    for (i, n) in nodes.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str("{\"node_id\":");
        json_push_str(&mut s, &n.node_id.to_hex());
        s.push_str(",\"name\":");
        json_push_str(&mut s, &n.name);
        s.push_str(",\"grid_x\":");
        push_i64(&mut s, n.grid_x as i64);
        s.push_str(",\"grid_y\":");
        push_i64(&mut s, n.grid_y as i64);
        push_kv_bool(&mut s, ",\"online\":", n.online);
        push_kv_bool(&mut s, ",\"is_local\":", n.is_local);
        s.push_str(",\"monitors\":[");
        for (mi, m) in n.monitors.iter().enumerate() {
            if mi > 0 {
                s.push(',');
            }
            push_kv_u64(&mut s, "{\"w\":", (m.right - m.left).max(1) as u64);
            push_kv_u64(&mut s, ",\"h\":", (m.bottom - m.top).max(1) as u64);
            push_kv_u64(&mut s, ",\"dpi\":", m.dpi as u64);
            s.push('}');
        }
        s.push_str("]}");
    }
    s.push(']');

    // Discovered
    s.push_str(",\"discovered\":[");
    for (i, d) in disc.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str("{\"node_id\":");
        json_push_str(&mut s, &d.node_id.to_hex());
        s.push_str(",\"name\":");
        json_push_str(&mut s, &d.name);
        s.push_str(",\"ip\":");
        json_push_str(&mut s, &format_ipv4(d.ip));
        push_kv_u64(&mut s, ",\"ctrl_port\":", d.ctrl_port as u64);
        s.push('}');
    }
    s.push(']');

    // Paired
    s.push_str(",\"paired\":[");
    for (i, (p, online, rtt_us)) in paired.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str("{\"node_id\":");
        json_push_str(&mut s, &p.node_id.to_hex());
        s.push_str(",\"name\":");
        json_push_str(&mut s, &p.name);
        s.push_str(",\"ip\":");
        json_push_str(&mut s, &format_ipv4(p.last_ip));
        push_kv_bool(&mut s, ",\"online\":", *online);
        push_kv_u64(&mut s, ",\"rtt_us\":", *rtt_us as u64);
        push_kv_bool(&mut s, ",\"allow_control_me\":", p.allow_control_me);
        s.push('}');
    }
    s.push(']');

    // Options
    s.push_str(",\"options\":{");
    push_kv_u64(&mut s, "\"edge_delay_ms\":", o.edge_delay_ms as u64);
    push_kv_u64(&mut s, ",\"dead_corner_px\":", o.dead_corner_px as u64);
    push_kv_bool(&mut s, ",\"proportional_mapping\":", o.proportional_mapping);
    push_kv_bool(&mut s, ",\"raw_input_mode\":", o.raw_input_mode);
    push_kv_bool(&mut s, ",\"game_mode_relative\":", o.game_mode_relative);
    push_kv_bool(&mut s, ",\"draw_software_cursor\":", o.draw_software_cursor);
    push_kv_bool(&mut s, ",\"disable_in_fullscreen\":", o.disable_in_fullscreen);
    push_kv_bool(&mut s, ",\"focus_steal_on_leave\":", o.focus_steal_on_leave);
    push_kv_bool(&mut s, ",\"clip_text\":", o.clip_text);
    push_kv_bool(&mut s, ",\"clip_image\":", o.clip_image);
    push_kv_bool(&mut s, ",\"clip_files\":", o.clip_files);
    push_kv_bool(&mut s, ",\"clip_target_only\":", o.clip_target_only);
    push_kv_bool(&mut s, ",\"clip_exclude_history\":", o.clip_exclude_history);
    push_kv_bool(&mut s, ",\"cut_delete_source\":", o.cut_delete_source);
    push_kv_bool(&mut s, ",\"autostart\":", o.autostart);
    push_kv_u64(&mut s, ",\"log_level\":", o.log_level as u64);
    s.push_str(",\"language\":");
    json_push_str(&mut s, o.language.as_str_code());
    s.push_str("}}");
    s
}

fn find_json_val<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let mut pat = String::with_capacity(key.len() + 2);
    pat.push('"');
    pat.push_str(key);
    pat.push('"');
    let mut rest = json;
    while let Some(pos) = rest.find(&pat) {
        let after = rest[pos + pat.len()..].trim_start();
        if let Some(after_colon) = after.strip_prefix(':') {
            return Some(after_colon.trim_start());
        }
        rest = &rest[pos + pat.len()..];
    }
    None
}

fn parse_json_string(s: &str) -> Option<(String, &str)> {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&b'"') {
        return None;
    }
    let mut out = String::new();
    let mut i = 1usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            return Some((out, &s[i + 1..]));
        }
        if b == b'\\' && i + 1 < bytes.len() {
            i += 1;
            match bytes[i] {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' if i + 4 < bytes.len() => {
                    if let Ok(hex_s) = core::str::from_utf8(&bytes[i + 1..i + 5]) {
                        if let Ok(code) = u16::from_str_radix(hex_s, 16) {
                            if let Some(ch) = char::from_u32(code as u32) {
                                out.push(ch);
                            }
                        }
                    }
                    i += 4;
                }
                other => out.push(other as char),
            }
            i += 1;
        } else {
            let ch = s[i..].chars().next()?;
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    None
}

fn json_get_str(json: &str, key: &str) -> Option<String> {
    let v = find_json_val(json, key)?;
    parse_json_string(v).map(|(s, _)| s)
}

fn json_get_bool(json: &str, key: &str) -> Option<bool> {
    let v = find_json_val(json, key)?;
    if v.starts_with("true") {
        Some(true)
    } else if v.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

fn json_get_i64(json: &str, key: &str) -> Option<i64> {
    let v = find_json_val(json, key)?;
    let end = v
        .find(|c: char| !c.is_ascii_digit() && c != '-')
        .unwrap_or(v.len());
    v[..end].parse().ok()
}

fn apply_options_from_json(bridge: &Arc<dyn UiBridge>, body: &str) {
    let mut o: Options = bridge.get_options();
    if let Some(v) = json_get_i64(body, "edge_delay_ms") {
        o.edge_delay_ms = v.clamp(0, 5000) as u32;
    }
    if let Some(v) = json_get_i64(body, "dead_corner_px") {
        o.dead_corner_px = v.clamp(0, 300) as i32;
    }
    if let Some(v) = json_get_bool(body, "proportional_mapping") {
        o.proportional_mapping = v;
    }
    if let Some(v) = json_get_bool(body, "raw_input_mode") {
        o.raw_input_mode = v;
    }
    if let Some(v) = json_get_bool(body, "game_mode_relative") {
        o.game_mode_relative = v;
    }
    if let Some(v) = json_get_bool(body, "draw_software_cursor") {
        o.draw_software_cursor = v;
    }
    if let Some(v) = json_get_bool(body, "disable_in_fullscreen") {
        o.disable_in_fullscreen = v;
    }
    if let Some(v) = json_get_bool(body, "focus_steal_on_leave") {
        o.focus_steal_on_leave = v;
    }
    if let Some(v) = json_get_bool(body, "clip_text") {
        o.clip_text = v;
    }
    if let Some(v) = json_get_bool(body, "clip_image") {
        o.clip_image = v;
    }
    if let Some(v) = json_get_bool(body, "clip_files") {
        o.clip_files = v;
    }
    if let Some(v) = json_get_bool(body, "clip_target_only") {
        o.clip_target_only = v;
    }
    if let Some(v) = json_get_bool(body, "clip_exclude_history") {
        o.clip_exclude_history = v;
    }
    if let Some(v) = json_get_bool(body, "cut_delete_source") {
        o.cut_delete_source = v;
    }
    if let Some(v) = json_get_bool(body, "autostart") {
        o.autostart = v;
    }
    if let Some(v) = json_get_i64(body, "log_level") {
        o.log_level = LogLevel::from_u8(v.clamp(0, 3) as u8);
    }
    if let Some(v) = json_get_str(body, "language") {
        o.language = Language::from_str_code(&v);
    }
    bridge.save_options(o);
}

fn apply_layout_from_json(bridge: &Arc<dyn UiBridge>, body: &str) {
    let mut nodes = bridge.get_layout_nodes();
    let Some(arr_start) = body.find('[') else {
        return;
    };
    let mut rest = &body[arr_start + 1..];
    while let Some(obj_s) = rest.find('{') {
        let sub = &rest[obj_s..];
        let Some(obj_e) = sub.find('}') else { break };
        let obj = &sub[..=obj_e];
        if let Some(hex) = json_get_str(obj, "node_id") {
            if let Some(id) = NodeId::from_hex(&hex) {
                if let Some(n) = nodes.iter_mut().find(|x| x.node_id == id) {
                    if let Some(gx) = json_get_i64(obj, "grid_x") {
                        n.grid_x = gx.clamp(0, 3) as i32;
                    }
                    if let Some(gy) = json_get_i64(obj, "grid_y") {
                        n.grid_y = gy.clamp(0, 1) as i32;
                    }
                    if let Some(name) = json_get_str(obj, "name") {
                        if !name.trim().is_empty() {
                            n.name = name;
                        }
                    }
                }
            }
        }
        rest = &sub[obj_e + 1..];
    }
    bridge.apply_layout_nodes(nodes);
}

// ---------- RFC 6455 WebSocket for 60 FPS Push Video + Zero-Overhead Input ----------

fn base64_encode(input: &[u8]) -> String {
    const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(((input.len() + 2) / 3) * 4);
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i] as u32;
        let b1 = if i + 1 < input.len() { input[i + 1] as u32 } else { 0 };
        let b2 = if i + 2 < input.len() { input[i + 2] as u32 } else { 0 };
        let v = (b0 << 16) | (b1 << 8) | b2;
        out.push(TBL[((v >> 18) & 63) as usize] as char);
        out.push(TBL[((v >> 12) & 63) as usize] as char);
        out.push(if i + 1 < input.len() { TBL[((v >> 6) & 63) as usize] as char } else { '=' });
        out.push(if i + 2 < input.len() { TBL[(v & 63) as usize] as char } else { '=' });
        i += 3;
    }
    out
}

fn ws_write_frame(stream: &TcpStream, opcode: u8, payload: &[u8]) -> bool {
    let mut hdr = [0u8; 10];
    hdr[0] = 0x80 | (opcode & 0x0F); // FIN=1
    let hdr_len = if payload.len() < 126 {
        hdr[1] = payload.len() as u8;
        2
    } else if payload.len() <= 65535 {
        hdr[1] = 126;
        let b = (payload.len() as u16).to_be_bytes();
        hdr[2] = b[0];
        hdr[3] = b[1];
        4
    } else {
        hdr[1] = 127;
        let b = (payload.len() as u64).to_be_bytes();
        hdr[2..10].copy_from_slice(&b);
        10
    };
    if !stream.write_all(&hdr[..hdr_len]) {
        return false;
    }
    if !payload.is_empty() && !stream.write_all(payload) {
        return false;
    }
    true
}

fn ws_read_frame(stream: &TcpStream) -> Option<(u8, Vec<u8>)> {
    let mut b2 = [0u8; 2];
    if !stream.read_exact(&mut b2) {
        return None;
    }
    let opcode = b2[0] & 0x0F;
    let masked = (b2[1] & 0x80) != 0;
    let mut len = (b2[1] & 0x7F) as u64;
    if len == 126 {
        let mut ext = [0u8; 2];
        if !stream.read_exact(&mut ext) {
            return None;
        }
        len = u16::from_be_bytes(ext) as u64;
    } else if len == 127 {
        let mut ext = [0u8; 8];
        if !stream.read_exact(&mut ext) {
            return None;
        }
        len = u64::from_be_bytes(ext);
    }
    if len > 256 * 1024 {
        return None;
    }
    let mut mask = [0u8; 4];
    if masked && !stream.read_exact(&mut mask) {
        return None;
    }
    let mut data = alloc::vec![0u8; len as usize];
    if len > 0 && !stream.read_exact(&mut data) {
        return None;
    }
    if masked {
        for (i, b) in data.iter_mut().enumerate() {
            *b ^= mask[i & 3];
        }
    }
    Some((opcode, data))
}

#[inline(never)]
fn handle_ws_remote(stream: TcpStream, query: &str, ws_key: &str, bridge: &Arc<dyn UiBridge>) {
    let peer_hex = query_param(query, "peer").unwrap_or("");
    let Some(peer_id) = NodeId::from_hex(peer_hex) else {
        send_http(&stream, "400 Bad Request", "application/json", "", br#"{"error":"bad_peer"}"#);
        return;
    };
    let cfg = StreamConfig {
        monitor_idx: query_param(query, "mon").and_then(|s| s.parse().ok()).unwrap_or(0),
        max_width: query_param(query, "w").and_then(|s| s.parse().ok()).unwrap_or(1920),
        bitrate_kbps: query_param(query, "kbps").and_then(|s| s.parse().ok()).unwrap_or(6000),
        fps: query_param(query, "fps").and_then(|s| s.parse().ok()).unwrap_or(60),
        codec: query_param(query, "codec").and_then(|s| s.parse().ok()).unwrap_or(1),
    };

    // RFC 6455 handshake: Sec-WebSocket-Accept = Base64(SHA1(key + GUID))
    let mut concat = String::with_capacity(ws_key.len() + 36);
    concat.push_str(ws_key);
    concat.push_str("258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    let accept = base64_encode(&sha1(concat.as_bytes()));

    let mut resp = String::with_capacity(192);
    resp.push_str("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ");
    resp.push_str(&accept);
    resp.push_str("\r\n\r\n");
    if !stream.write_all(resp.as_bytes()) {
        return;
    }

    stream.set_nodelay(true);
    // Infinite read timeout while WebSocket is live (browser may watch passively without sending input)
    stream.set_timeouts(0, 5_000);

    let ws_arc = Arc::new(stream);
    let ws_tx_lock = Arc::new(SrwLock::new(()));

    let ws_tx = ws_arc.clone();
    let tx_lock = ws_tx_lock.clone();
    let on_frame: Arc<dyn Fn(VideoFramePacket) -> bool + Send + Sync> = Arc::new(move |pkt| {
        let _g = tx_lock.lock();
        if pkt.codec == 0xFF {
            let _ = ws_write_frame(&ws_tx, 0x8, &[]);
            ws_tx.shutdown();
            return false;
        }
        if pkt.codec == 0xFE {
            let st = match pkt.flags {
                1 => "on",
                2 => "unsupported",
                _ => "off",
            };
            let mut msg = String::from("{\"kind\":\"privacy\",\"state\":\"");
            msg.push_str(st);
            msg.push_str("\"}");
            return ws_write_frame(&ws_tx, 0x1, msg.as_bytes());
        }
        if pkt.codec == 0xFD {
            let code = if pkt.flags == 1 {
                "control_disabled"
            } else {
                "capture_failed"
            };
            let mut msg = String::from("{\"kind\":\"error\",\"code\":\"");
            msg.push_str(code);
            msg.push_str("\"}");
            let _ = ws_write_frame(&ws_tx, 0x1, msg.as_bytes());
            return false;
        }
        // Binary WS Frame: 20-byte header + raw H.264 Annex-B (or JPEG) payload
        // [codec:u8, flags:u8, width:u16 LE, height:u16 LE, encode_us:u32 LE, seq:u32 LE, rtt_us:u32 LE, pad:u16]
        let mut buf = Vec::with_capacity(20 + pkt.data.len());
        buf.push(pkt.codec);
        buf.push(pkt.flags);
        buf.extend_from_slice(&pkt.width.to_le_bytes());
        buf.extend_from_slice(&pkt.height.to_le_bytes());
        buf.extend_from_slice(&pkt.encode_us.to_le_bytes());
        buf.extend_from_slice(&pkt.seq.to_le_bytes());
        buf.extend_from_slice(&pkt.rtt_us.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&pkt.data);
        ws_write_frame(&ws_tx, 0x2, &buf)
    });

    let Some(ctrl) = bridge.start_remote_stream(peer_id, cfg, on_frame) else {
        let _g = ws_tx_lock.lock();
        let _ = ws_write_frame(&ws_arc, 0x1, br#"{"kind":"error","code":"connect_failed"}"#);
        let _ = ws_write_frame(&ws_arc, 0x8, &[]);
        return;
    };

    // Main WebSocket receive loop (mouse moves, clicks, keys, live reconfig, keyframe requests)
    while let Some((opcode, payload)) = ws_read_frame(&ws_arc) {
        match opcode {
            0x1 => {
                if let Ok(txt) = core::str::from_utf8(&payload) {
                    let kind = json_get_str(txt, "kind").unwrap_or_default();
                    match kind.as_str() {
                        "move" => {
                            let cmd = RemoteInputCmd::AbsMouse {
                                norm_x: json_get_i64(txt, "x").unwrap_or(0).clamp(0, 65535) as u16,
                                norm_y: json_get_i64(txt, "y").unwrap_or(0).clamp(0, 65535) as u16,
                                monitor_idx: json_get_i64(txt, "mon").unwrap_or(0).clamp(0, 255) as u8,
                            };
                            bridge.send_remote_input(peer_id, cmd);
                        }
                        "btn" => {
                            let cmd = RemoteInputCmd::Button {
                                button: json_get_i64(txt, "b").unwrap_or(0).clamp(0, 4) as u8,
                                down: json_get_bool(txt, "down").unwrap_or(false),
                            };
                            bridge.send_remote_input(peer_id, cmd);
                        }
                        "wheel" => {
                            let cmd = RemoteInputCmd::Wheel {
                                horizontal: json_get_bool(txt, "h").unwrap_or(false),
                                delta: json_get_i64(txt, "d").unwrap_or(0).clamp(-32768, 32767) as i16,
                            };
                            bridge.send_remote_input(peer_id, cmd);
                        }
                        "key" => {
                            let cmd = RemoteInputCmd::Key {
                                scancode: json_get_i64(txt, "sc").unwrap_or(0).clamp(0, 65535) as u16,
                                extended: json_get_bool(txt, "ext").unwrap_or(false),
                                up: json_get_bool(txt, "up").unwrap_or(false),
                            };
                            bridge.send_remote_input(peer_id, cmd);
                        }
                        "release" => {
                            bridge.send_remote_input(peer_id, RemoteInputCmd::ReleaseAll);
                        }
                        "sas" => {
                            bridge.send_remote_input(peer_id, RemoteInputCmd::Sas);
                        }
                        "privacy" => {
                            let on = json_get_bool(txt, "on").unwrap_or(false);
                            bridge.send_remote_input(
                                peer_id,
                                RemoteInputCmd::PrivacyScreen { enabled: on },
                            );
                        }
                        "keyframe" => ctrl.request_keyframe(),
                        "reconfig" => {
                            ctrl.reconfigure(StreamConfig {
                                monitor_idx: json_get_i64(txt, "mon").unwrap_or(0).clamp(0, 255) as u8,
                                max_width: json_get_i64(txt, "w").unwrap_or(1920).clamp(0, 8192) as u16,
                                bitrate_kbps: json_get_i64(txt, "kbps").unwrap_or(6000).clamp(500, 25000) as u32,
                                fps: json_get_i64(txt, "fps").unwrap_or(60).clamp(10, 60) as u8,
                                codec: json_get_i64(txt, "codec").unwrap_or(1).clamp(0, 1) as u8,
                            });
                        }
                        "stop" => break,
                        _ => {}
                    }
                }
            }
            0x9 => {
                // Ping -> Pong
                let _g = ws_tx_lock.lock();
                if !ws_write_frame(&ws_arc, 0xA, &payload) {
                    break;
                }
            }
            0x8 => {
                let _g = ws_tx_lock.lock();
                let _ = ws_write_frame(&ws_arc, 0x8, &[]);
                break;
            }
            _ => {}
        }
    }

    // Always turn off remote privacy curtain when viewer disconnects
    bridge.send_remote_input(peer_id, RemoteInputCmd::PrivacyScreen { enabled: false });
    ctrl.stop();
    ws_arc.shutdown();
}
