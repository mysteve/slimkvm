use alloc::string::String;
use alloc::vec::Vec;
use windows_sys::Win32::System::WindowsProgramming::{
    GetPrivateProfileStringW, WritePrivateProfileStringW,
};

use crate::sys::{fs, net, win, wstr};
use crate::util::encoding::{hex_decode_fixed, hex_encode};
use crate::util::log::LogLevel;

pub const DEFAULT_DISCOVERY_PORT: u16 = 47320;
pub const DEFAULT_CTRL_PORT: u16 = 47321;
pub const DEFAULT_DATA_PORT: u16 = 47322;

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct NodeId(pub [u8; 8]);

impl NodeId {
    pub fn to_hex(&self) -> String {
        hex_encode(&self.0)
    }

    pub fn from_hex(s: &str) -> Option<Self> {
        hex_decode_fixed::<8>(s).map(Self)
    }

    pub fn is_zero(&self) -> bool {
        self.0 == [0u8; 8]
    }
}

#[derive(Clone)]
pub struct PairedPeer {
    pub node_id: NodeId,
    pub name: String,
    pub pubkey: [u8; 32],
    pub last_ip: [u8; 4],
    pub ctrl_port: u16,
    pub data_port: u16,
    pub allow_control_me: bool,
    pub grid_x: i32,
    pub grid_y: i32,
}

#[derive(Copy, Clone, PartialEq, Eq)]
#[repr(u8)]
pub enum Language {
    Auto = 0,
    ZhCn = 1,
    EnUs = 2,
}

impl Language {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::ZhCn,
            2 => Self::EnUs,
            _ => Self::Auto,
        }
    }

    pub fn from_str_code(s: &str) -> Self {
        match s.trim() {
            "zh" | "zh-CN" | "1" => Self::ZhCn,
            "en" | "en-US" | "2" => Self::EnUs,
            _ => Self::Auto,
        }
    }

    pub fn as_str_code(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::ZhCn => "zh",
            Self::EnUs => "en",
        }
    }
}

#[derive(Clone)]
pub struct Options {
    pub edge_delay_ms: u32,
    pub dead_corner_px: i32,
    pub edge_modifier_vk: u16, // 0 = none, else VK_CONTROL / VK_MENU / VK_SHIFT
    pub proportional_mapping: bool,
    pub pixel_offset_y: i32,
    pub raw_input_mode: bool,
    pub game_mode_relative: bool,
    pub cursor_hide_edge_fallback: bool,
    pub draw_software_cursor: bool,
    pub disable_in_fullscreen: bool,
    pub focus_steal_on_leave: bool,
    pub clip_text: bool,
    pub clip_image: bool,
    pub clip_files: bool,
    pub clip_max_mb: u32,
    pub clip_target_only: bool,
    pub clip_exclude_history: bool,
    pub cut_delete_source: bool,
    pub autostart: bool,
    pub log_level: LogLevel,
    pub recv_confirm_gb: u32,
    pub language: Language,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            edge_delay_ms: 0,
            dead_corner_px: 16,
            edge_modifier_vk: 0,
            proportional_mapping: true,
            pixel_offset_y: 0,
            raw_input_mode: false,
            game_mode_relative: false,
            cursor_hide_edge_fallback: false,
            draw_software_cursor: false,
            disable_in_fullscreen: true,
            focus_steal_on_leave: false,
            clip_text: true,
            clip_image: true,
            clip_files: true,
            clip_max_mb: 50,
            clip_target_only: false,
            clip_exclude_history: false,
            cut_delete_source: false,
            autostart: false,
            log_level: LogLevel::Info,
            recv_confirm_gb: 2,
            language: Language::Auto,
        }
    }
}

#[derive(Clone)]
pub struct Config {
    pub portable: bool,
    pub config_dir: String,
    pub ini_path: String,
    pub key_path: String,
    pub recv_dir: String,
    pub local_name: String,
    pub ctrl_port: u16,
    pub data_port: u16,
    pub discovery_port: u16,
    pub local_grid_x: i32,
    pub local_grid_y: i32,
    pub layout_version: u64,
    pub layout_modified: u64,
    pub options: Options,
    pub peers: Vec<PairedPeer>,
    pub fullscreen_whitelist: Vec<String>,
}

impl Config {
    pub fn load() -> Self {
        let exe_dir = win::exe_dir();
        let mut portable_ini = exe_dir.clone();
        portable_ini.push_str("\\portable.ini");
        let portable = fs::path_exists(&portable_ini);

        let (config_dir, ini_path, recv_dir) = if portable {
            let mut r = exe_dir.clone();
            r.push_str("\\recv");
            (exe_dir, portable_ini, r)
        } else {
            let mut cdir = win::appdata_dir();
            if cdir.is_empty() {
                cdir = String::from(".");
            } else {
                cdir.push_str("\\SlimKVM");
            }
            fs::ensure_dir_all(&cdir);
            let mut ini = cdir.clone();
            ini.push_str("\\config.ini");

            let mut rdir = win::local_appdata_dir();
            if rdir.is_empty() {
                rdir = cdir.clone();
            } else {
                rdir.push_str("\\SlimKVM");
            }
            rdir.push_str("\\recv");
            (cdir, ini, rdir)
        };

        let mut key_path = config_dir.clone();
        key_path.push_str("\\key.bin");

        let mut cfg = Self {
            portable,
            config_dir,
            ini_path,
            key_path,
            recv_dir,
            local_name: win::computer_name(),
            ctrl_port: DEFAULT_CTRL_PORT,
            data_port: DEFAULT_DATA_PORT,
            discovery_port: DEFAULT_DISCOVERY_PORT,
            local_grid_x: 0,
            local_grid_y: 0,
            layout_version: 1,
            layout_modified: 0,
            options: Options::default(),
            peers: Vec::new(),
            fullscreen_whitelist: Vec::new(),
        };

        cfg.load_ini();
        cfg
    }

    pub fn load_from_dir(dir: &str) -> Self {
        fs::ensure_dir_all(dir);
        let mut ini = String::from(dir);
        ini.push_str("\\config.ini");
        let mut key = String::from(dir);
        key.push_str("\\key.bin");
        let mut recv = String::from(dir);
        recv.push_str("\\recv");
        let mut cfg = Self {
            portable: true,
            config_dir: String::from(dir),
            ini_path: ini,
            key_path: key,
            recv_dir: recv,
            local_name: win::computer_name(),
            ctrl_port: DEFAULT_CTRL_PORT,
            data_port: DEFAULT_DATA_PORT,
            discovery_port: DEFAULT_DISCOVERY_PORT,
            local_grid_x: 0,
            local_grid_y: 0,
            layout_version: 1,
            layout_modified: 0,
            options: Options::default(),
            peers: Vec::new(),
            fullscreen_whitelist: Vec::new(),
        };
        cfg.load_ini();
        cfg
    }

    fn load_ini(&mut self) {
        let ini = &self.ini_path;
        let name = ini_read_str(ini, "general", "name", &self.local_name);
        if !name.is_empty() {
            self.local_name = name;
        }
        self.ctrl_port = ini_read_u64(ini, "general", "ctrl_port", self.ctrl_port as u64) as u16;
        self.data_port = ini_read_u64(ini, "general", "data_port", self.data_port as u64) as u16;
        self.discovery_port =
            ini_read_u64(ini, "general", "discovery_port", self.discovery_port as u64) as u16;

        self.local_grid_x = ini_read_i64(ini, "layout", "local_x", 0) as i32;
        self.local_grid_y = ini_read_i64(ini, "layout", "local_y", 0) as i32;
        self.layout_version = ini_read_u64(ini, "layout", "version", 1);
        self.layout_modified = ini_read_u64(ini, "layout", "modified", 0);

        let o = &mut self.options;
        o.edge_delay_ms = ini_read_u64(ini, "options", "edge_delay_ms", o.edge_delay_ms as u64) as u32;
        o.dead_corner_px = ini_read_i64(ini, "options", "dead_corner_px", o.dead_corner_px as i64) as i32;
        o.edge_modifier_vk =
            ini_read_u64(ini, "options", "edge_modifier_vk", o.edge_modifier_vk as u64) as u16;
        o.proportional_mapping = ini_read_bool(ini, "options", "proportional", o.proportional_mapping);
        o.pixel_offset_y = ini_read_i64(ini, "options", "pixel_offset_y", o.pixel_offset_y as i64) as i32;
        o.raw_input_mode = ini_read_bool(ini, "options", "raw_input", o.raw_input_mode);
        o.game_mode_relative = ini_read_bool(ini, "options", "game_mode", o.game_mode_relative);
        o.cursor_hide_edge_fallback =
            ini_read_bool(ini, "options", "hide_edge", o.cursor_hide_edge_fallback);
        o.draw_software_cursor = ini_read_bool(ini, "options", "sw_cursor", o.draw_software_cursor);
        o.disable_in_fullscreen =
            ini_read_bool(ini, "options", "disable_fullscreen", o.disable_in_fullscreen);
        o.focus_steal_on_leave =
            ini_read_bool(ini, "options", "focus_steal", o.focus_steal_on_leave);
        o.clip_text = ini_read_bool(ini, "options", "clip_text", o.clip_text);
        o.clip_image = ini_read_bool(ini, "options", "clip_image", o.clip_image);
        o.clip_files = ini_read_bool(ini, "options", "clip_files", o.clip_files);
        o.clip_max_mb = ini_read_u64(ini, "options", "clip_max_mb", o.clip_max_mb as u64) as u32;
        o.clip_target_only = ini_read_bool(ini, "options", "clip_target_only", o.clip_target_only);
        o.clip_exclude_history =
            ini_read_bool(ini, "options", "clip_exclude_history", o.clip_exclude_history);
        o.cut_delete_source = ini_read_bool(ini, "options", "cut_delete", o.cut_delete_source);
        o.autostart = win::is_autostart();
        o.log_level = LogLevel::from_u8(
            ini_read_u64(ini, "options", "log_level", o.log_level as u64) as u8,
        );
        o.recv_confirm_gb =
            ini_read_u64(ini, "options", "recv_confirm_gb", o.recv_confirm_gb as u64) as u32;
        o.language = Language::from_str_code(&ini_read_str(ini, "options", "language", "auto"));

        let wl = ini_read_str(ini, "options", "fullscreen_whitelist", "");
        self.fullscreen_whitelist.clear();
        for item in wl.split(',') {
            let t = item.trim();
            if !t.is_empty() {
                self.fullscreen_whitelist.push(String::from(t));
            }
        }

        let peer_count = ini_read_u64(ini, "peers", "count", 0) as usize;
        self.peers.clear();
        for i in 0..peer_count.min(16) {
            let key = indexed_key("peer_", i);
            let line = ini_read_str(ini, "peers", &key, "");
            if let Some(peer) = parse_peer_line(&line) {
                self.peers.push(peer);
            }
        }
    }

    pub fn save(&self) {
        fs::ensure_dir_all(&self.config_dir);
        let ini = &self.ini_path;
        // Write UTF-16 LE BOM so WritePrivateProfileStringW preserves Unicode
        // (e.g. CJK hostnames) regardless of the host Windows ANSI codepage.
        let has_utf16_bom = fs::read_file_all(ini)
            .map(|b| b.len() >= 2 && b[0] == 0xFF && b[1] == 0xFE)
            .unwrap_or(false);
        if !has_utf16_bom {
            let _ = fs::write_file_all(ini, &[0xFF, 0xFE]);
        }
        ini_write_str(ini, "general", "name", &self.local_name);
        ini_write_u64(ini, "general", "ctrl_port", self.ctrl_port as u64);
        ini_write_u64(ini, "general", "data_port", self.data_port as u64);
        ini_write_u64(ini, "general", "discovery_port", self.discovery_port as u64);

        ini_write_i64(ini, "layout", "local_x", self.local_grid_x as i64);
        ini_write_i64(ini, "layout", "local_y", self.local_grid_y as i64);
        ini_write_u64(ini, "layout", "version", self.layout_version);
        ini_write_u64(ini, "layout", "modified", self.layout_modified);

        let o = &self.options;
        ini_write_u64(ini, "options", "edge_delay_ms", o.edge_delay_ms as u64);
        ini_write_i64(ini, "options", "dead_corner_px", o.dead_corner_px as i64);
        ini_write_u64(ini, "options", "edge_modifier_vk", o.edge_modifier_vk as u64);
        ini_write_bool(ini, "options", "proportional", o.proportional_mapping);
        ini_write_i64(ini, "options", "pixel_offset_y", o.pixel_offset_y as i64);
        ini_write_bool(ini, "options", "raw_input", o.raw_input_mode);
        ini_write_bool(ini, "options", "game_mode", o.game_mode_relative);
        ini_write_bool(ini, "options", "hide_edge", o.cursor_hide_edge_fallback);
        ini_write_bool(ini, "options", "sw_cursor", o.draw_software_cursor);
        ini_write_bool(ini, "options", "disable_fullscreen", o.disable_in_fullscreen);
        ini_write_bool(ini, "options", "focus_steal", o.focus_steal_on_leave);
        ini_write_bool(ini, "options", "clip_text", o.clip_text);
        ini_write_bool(ini, "options", "clip_image", o.clip_image);
        ini_write_bool(ini, "options", "clip_files", o.clip_files);
        ini_write_u64(ini, "options", "clip_max_mb", o.clip_max_mb as u64);
        ini_write_bool(ini, "options", "clip_target_only", o.clip_target_only);
        ini_write_bool(ini, "options", "clip_exclude_history", o.clip_exclude_history);
        ini_write_bool(ini, "options", "cut_delete", o.cut_delete_source);
        ini_write_u64(ini, "options", "log_level", o.log_level as u64);
        ini_write_u64(ini, "options", "recv_confirm_gb", o.recv_confirm_gb as u64);
        ini_write_str(ini, "options", "language", o.language.as_str_code());

        let mut wl = String::new();
        for (i, w) in self.fullscreen_whitelist.iter().enumerate() {
            if i > 0 {
                wl.push(',');
            }
            wl.push_str(w);
        }
        ini_write_str(ini, "options", "fullscreen_whitelist", &wl);

        ini_write_u64(ini, "peers", "count", self.peers.len() as u64);
        for (i, p) in self.peers.iter().enumerate() {
            let key = indexed_key("peer_", i);
            let val = format_peer_line(p);
            ini_write_str(ini, "peers", &key, &val);
        }
    }

    pub fn find_peer(&self, id: NodeId) -> Option<&PairedPeer> {
        self.peers.iter().find(|p| p.node_id == id)
    }

    pub fn find_peer_by_pubkey(&self, pubkey: &[u8; 32]) -> Option<&PairedPeer> {
        self.peers
            .iter()
            .find(|p| crate::util::encoding::ct_eq(&p.pubkey, pubkey))
    }

    pub fn upsert_peer(&mut self, peer: PairedPeer) {
        if let Some(existing) = self.peers.iter_mut().find(|p| p.node_id == peer.node_id) {
            *existing = peer;
        } else {
            self.peers.push(peer);
        }
    }

    pub fn remove_peer(&mut self, id: NodeId) {
        self.peers.retain(|p| p.node_id != id);
    }

    /// Save DPAPI-protected identity key blob (64 bytes: 32B priv + 32B pub).
    pub fn save_identity_key(&self, raw_keypair: &[u8; 64]) -> bool {
        fs::ensure_dir_all(&self.config_dir);
        match win::dpapi_protect(raw_keypair) {
            Some(blob) => fs::write_file_all(&self.key_path, &blob),
            None => false,
        }
    }

    /// Load DPAPI-protected identity key blob (64 bytes: 32B priv + 32B pub).
    pub fn load_identity_key(&self) -> Option<[u8; 64]> {
        let blob = fs::read_file_all(&self.key_path)?;
        let plain = win::dpapi_unprotect(&blob)?;
        if plain.len() != 64 {
            return None;
        }
        let mut out = [0u8; 64];
        out.copy_from_slice(&plain);
        Some(out)
    }
}

fn indexed_key(prefix: &str, idx: usize) -> String {
    let mut s = String::from(prefix);
    push_i64(&mut s, idx as i64);
    s
}

fn format_peer_line(p: &PairedPeer) -> String {
    // id|pubkey_hex|ip|ctrl_port|data_port|allow|gx|gy|name
    let mut s = String::with_capacity(128);
    s.push_str(&p.node_id.to_hex());
    s.push('|');
    s.push_str(&hex_encode(&p.pubkey));
    s.push('|');
    s.push_str(&net::format_ipv4(p.last_ip));
    s.push('|');
    push_i64(&mut s, p.ctrl_port as i64);
    s.push('|');
    push_i64(&mut s, p.data_port as i64);
    s.push('|');
    s.push(if p.allow_control_me { '1' } else { '0' });
    s.push('|');
    push_i64(&mut s, p.grid_x as i64);
    s.push('|');
    push_i64(&mut s, p.grid_y as i64);
    s.push('|');
    for ch in p.name.chars() {
        if ch != '|' && ch != '\r' && ch != '\n' {
            s.push(ch);
        }
    }
    s
}

fn parse_peer_line(line: &str) -> Option<PairedPeer> {
    let mut it = line.splitn(9, '|');
    let node_id = NodeId::from_hex(it.next()?)?;
    let pubkey = hex_decode_fixed::<32>(it.next()?)?;
    let last_ip = net::parse_ipv4(it.next()?)?;
    let ctrl_port: u16 = it.next()?.parse().ok()?;
    let data_port: u16 = it.next()?.parse().ok()?;
    let allow_control_me = it.next()? != "0";
    let grid_x: i32 = it.next()?.parse().ok()?;
    let grid_y: i32 = it.next()?.parse().ok()?;
    let name = String::from(it.next().unwrap_or("Peer"));
    Some(PairedPeer {
        node_id,
        name,
        pubkey,
        last_ip,
        ctrl_port,
        data_port,
        allow_control_me,
        grid_x,
        grid_y,
    })
}

fn ini_read_str(path: &str, section: &str, key: &str, default: &str) -> String {
    let wp = wstr::to_wide(path);
    let ws = wstr::to_wide(section);
    let wk = wstr::to_wide(key);
    let wd = wstr::to_wide(default);
    let mut buf = [0u16; 512];
    let n = unsafe {
        GetPrivateProfileStringW(
            ws.as_ptr(),
            wk.as_ptr(),
            wd.as_ptr(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            wp.as_ptr(),
        )
    };
    wstr::from_wide(&buf[..n as usize])
}

fn ini_read_u64(path: &str, section: &str, key: &str, default: u64) -> u64 {
    let s = ini_read_str(path, section, key, "");
    s.trim().parse().unwrap_or(default)
}

fn ini_read_i64(path: &str, section: &str, key: &str, default: i64) -> i64 {
    let s = ini_read_str(path, section, key, "");
    s.trim().parse().unwrap_or(default)
}

fn ini_read_bool(path: &str, section: &str, key: &str, default: bool) -> bool {
    let s = ini_read_str(path, section, key, "");
    match s.trim() {
        "1" | "true" | "TRUE" => true,
        "0" | "false" | "FALSE" => false,
        _ => default,
    }
}

fn ini_write_str(path: &str, section: &str, key: &str, val: &str) {
    let wp = wstr::to_wide(path);
    let ws = wstr::to_wide(section);
    let wk = wstr::to_wide(key);
    let wv = wstr::to_wide(val);
    unsafe {
        WritePrivateProfileStringW(ws.as_ptr(), wk.as_ptr(), wv.as_ptr(), wp.as_ptr());
    }
}

fn ini_write_u64(path: &str, section: &str, key: &str, val: u64) {
    let mut s = String::new();
    push_u64(&mut s, val);
    ini_write_str(path, section, key, &s);
}

fn ini_write_i64(path: &str, section: &str, key: &str, val: i64) {
    let mut s = String::new();
    push_i64(&mut s, val);
    ini_write_str(path, section, key, &s);
}

fn ini_write_bool(path: &str, section: &str, key: &str, val: bool) {
    ini_write_str(path, section, key, if val { "1" } else { "0" });
}

fn push_u64(out: &mut String, mut v: u64) {
    if v == 0 {
        out.push('0');
        return;
    }
    let mut buf = [0u8; 20];
    let mut n = 0;
    while v > 0 {
        buf[n] = b'0' + (v % 10) as u8;
        v /= 10;
        n += 1;
    }
    for i in (0..n).rev() {
        out.push(buf[i] as char);
    }
}

fn push_i64(out: &mut String, v: i64) {
    if v < 0 {
        out.push('-');
        push_u64(out, v.unsigned_abs());
    } else {
        push_u64(out, v as u64);
    }
}
