use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, IDYES, MB_ICONQUESTION, MB_YESNO, MSG, MessageBoxW,
    TranslateMessage,
};

use crate::clip::formats::{
    CapturedOffer, FMT_NAME_FILES, FMT_NAME_PNG, FMT_NAME_TEXT, INLINE_TEXT_LIMIT,
};
use crate::clip::image::{
    CapturedScreenFrame, capture_interactive_region_png, capture_monitor_jpeg,
};
use crate::clip::monitor::{
    self, ClipMonitorCallback, post_apply_remote_clip, post_install_remote_files,
    serve_local_clip_fetch, set_synthetic_png_snapshot, set_synthetic_text_snapshot,
};
use crate::clip::render::{ActiveRemoteClip, ClipFetcher, DelayedRenderer};
use crate::config::{Config, DEFAULT_DATA_PORT, Language, NodeId, Options, PairedPeer};
use crate::files::dataobject::SlimDataObject;
use crate::files::path_check::is_safe_rel_path;
use crate::files::recv::{
    download_offer_to_dir, pick_folder_dialog, query_manifest_total_size, set_real_hdrop_clipboard,
};
use crate::files::source::FileOfferStore;
use crate::files::stream::RemoteFileProvider;
use crate::input::hook::{HookCallback, HookController, HookRuntimeConfig};
use crate::input::inject::Injector;
use crate::input::keymap::{HotkeyAction, get_local_lock_keys, get_local_modifiers};
use crate::input::ring::InputEvent;
use crate::layout::{LayoutState, MachineNode, enum_local_monitors, map_edge_entry, virtual_desktop_rect};
use crate::net::conn::{DataSession, DataWriter, NetHandler, NetManager};
use crate::net::crypto::{Sha256, X25519KeyPair, sha256};
use crate::net::discovery::{DiscoveredPeer, DiscoveryState, start_discovery};
use crate::net::frame::{
    CAP_ALL, ClipFormatDesc, Edge, FileEntryMeta, Message, MonitorRect, PROTO_VERSION,
};
use crate::net::handshake::SessionKeys;
use crate::remote::capture::ScreenCapturer;
use crate::remote::h264::MfH264Encoder;
use crate::remote::privacy::{self, PrivacyResult};
use crate::sys::compress::{compress_xpress_huff, decompress_xpress_huff, should_compress_ext};
use crate::sys::fs::File;
use crate::sys::perf::{self, PerfSnapshot};
use crate::sys::sync::SrwLock;
use crate::sys::{fs, thread, win, wstr};
use crate::ui::i18n;
use crate::ui::progress::ProgressDialog;
use crate::ui::tray::{
    ClipboardPreview, RemoteInputCmd, RemoteStreamControl, StreamConfig, TransferRecord,
    TrayStatus, UiBridge, UiSnapshot, VideoFramePacket, create_tray_window, destroy_tray_window,
    prompt_pair_blocking, refresh_tray_tooltip, set_tray_status, show_balloon, tray_hwnd,
};
use crate::ui::webui::WebUiServer;
use crate::util::encoding::ct_eq;
use crate::util::log;

const CLIP_CHUNK_SIZE: usize = 960 * 1024;
const MAX_CLIP_DATA_BYTES: usize = 64 * 1024 * 1024;
const MAX_POOLED_DATA_CONNS: usize = 4;

#[derive(Clone)]
struct RemoteFileOfferInfo {
    origin: NodeId,
    seq: u64,
    offer_id: u64,
    is_cut: bool,
}

pub struct App {
    pub local_node_id: NodeId,
    config: SrwLock<Config>,
    layout: SrwLock<LayoutState>,
    injector: Injector,
    file_offers: FileOfferStore,
    renderer: Arc<DelayedRenderer>,
    discovery: SrwLock<Option<Arc<DiscoveryState>>>,
    net: SrwLock<Option<Arc<NetManager>>>,
    hook: SrwLock<Option<HookController>>,
    webui: SrwLock<Option<Arc<WebUiServer>>>,
    tray_status: SrwLock<TrayStatus>,
    active_target: SrwLock<Option<NodeId>>,
    controlled_by: SrwLock<Option<NodeId>>,
    remote_file_offer: SrwLock<Option<RemoteFileOfferInfo>>,
    paused: AtomicBool,
    locked_local: AtomicBool,
    data_pool: SrwLock<Vec<(NodeId, DataSession)>>,
    clip_hwnd: SrwLock<usize>,
    clip_preview: SrwLock<ClipboardPreview>,
    transfers: SrwLock<Vec<TransferRecord>>,
    next_xfer_id: AtomicU64,
    privacy_owner: SrwLock<Option<NodeId>>,
    active_viewer_cb: SrwLock<Option<(NodeId, Arc<dyn Fn(VideoFramePacket) -> bool + Send + Sync>)>>,
}

impl App {
    pub fn init() -> Option<Arc<Self>> {
        win::enable_per_monitor_dpi_awareness();
        perf::init_perf_clock();
        let cfg = Config::load();
        log::set_level(cfg.options.log_level);
        i18n::set_language(cfg.options.language);
        let mut log_p = cfg.config_dir.clone();
        log_p.push_str("\\slimkvm.log");
        log::set_log_path(log_p);

        // Load or generate DPAPI-protected X25519 identity keypair (Section 9.1)
        let keypair = match cfg.load_identity_key() {
            Some(raw) => X25519KeyPair::from_raw(&raw),
            None => {
                let kp = X25519KeyPair::generate()?;
                let _ = cfg.save_identity_key(&kp.to_raw());
                kp
            }
        };
        let local_node_id = keypair.node_id();
        crate::log_info!(
            "SlimKVM starting: name={} id={} ctrl={} data={}",
            cfg.local_name,
            local_node_id.to_hex(),
            cfg.ctrl_port,
            cfg.data_port
        );

        let layout = LayoutState::from_config(local_node_id, &cfg);
        let renderer = DelayedRenderer::new();

        let app = Arc::new(Self {
            local_node_id,
            config: SrwLock::new(cfg.clone()),
            layout: SrwLock::new(layout),
            injector: Injector::new(),
            file_offers: FileOfferStore::new(),
            renderer: renderer.clone(),
            discovery: SrwLock::new(None),
            net: SrwLock::new(None),
            hook: SrwLock::new(None),
            webui: SrwLock::new(None),
            tray_status: SrwLock::new(TrayStatus::Disconnected),
            active_target: SrwLock::new(None),
            controlled_by: SrwLock::new(None),
            remote_file_offer: SrwLock::new(None),
            paused: AtomicBool::new(false),
            locked_local: AtomicBool::new(false),
            data_pool: SrwLock::new(Vec::new()),
            clip_hwnd: SrwLock::new(0),
            clip_preview: SrwLock::new(ClipboardPreview {
                kind: "empty",
                origin_name: String::new(),
                size_bytes: 0,
                text_snippet: String::new(),
                file_count: 0,
            }),
            transfers: SrwLock::new(Vec::new()),
            next_xfer_id: AtomicU64::new(1),
            privacy_owner: SrwLock::new(None),
            active_viewer_cb: SrwLock::new(None),
        });

        app.injector
            .set_software_cursor_enabled(cfg.options.draw_software_cursor);
        renderer.set_fetcher(app.clone());

        // Start networking
        let net_mgr = NetManager::new(keypair.clone(), cfg.ctrl_port, cfg.data_port, app.clone());
        let net_ok = net_mgr.start();
        *app.net.lock() = Some(net_mgr.clone());

        // Start UDP discovery
        let mut pub_fp = [0u8; 8];
        pub_fp.copy_from_slice(&local_node_id.0);
        let disc = DiscoveryState::new(
            local_node_id,
            pub_fp,
            cfg.local_name.clone(),
            cfg.ctrl_port,
            cfg.data_port,
            cfg.discovery_port,
        );
        *app.discovery.lock() = Some(disc.clone());
        let app_d = app.clone();
        start_discovery(disc, move |peer| {
            app_d.on_discovered_peer(peer);
        });

        // Start loopback-only micro Web UI server (127.0.0.1 + 128-bit session token)
        if let Some(wui) = WebUiServer::start(app.clone()) {
            *app.webui.lock() = Some(wui);
        }

        // Create Tray window & Clipboard monitor on main STA thread
        let _tray = create_tray_window(app.clone())?;
        if let Some(ch) = monitor::create_clipboard_window(renderer, app.clone()) {
            *app.clip_hwnd.lock() = ch as usize;
        }

        // Start dedicated low-level Hook thread
        let hook_cfg = hook_cfg_from_config(&cfg);
        if let Some(hc) = HookController::start(app.clone(), hook_cfg) {
            let mask = app.layout.lock().neighbor_mask(local_node_id);
            hc.refresh_desktop(mask);
            *app.hook.lock() = Some(hc);
        }

        if !net_ok {
            *app.tray_status.lock() = TrayStatus::Error;
            set_tray_status(TrayStatus::Error, "Port bind failed");
        } else {
            app.update_tray_visual();
        }

        // Warn on headless systems without a physical mouse (Section 4.4)
        if !win::has_physical_mouse() && !cfg.options.draw_software_cursor {
            show_balloon(i18n::app_title(), i18n::msg_no_mouse());
        }

        Some(app)
    }

    fn on_discovered_peer(&self, peer: &DiscoveredPeer) {
        let mut changed = false;
        {
            let mut cfg = self.config.lock();
            if let Some(p) = cfg.peers.iter_mut().find(|p| p.node_id == peer.node_id) {
                if p.last_ip != peer.ip || p.ctrl_port != peer.ctrl_port || p.data_port != peer.data_port {
                    p.last_ip = peer.ip;
                    p.ctrl_port = peer.ctrl_port;
                    p.data_port = peer.data_port;
                    changed = true;
                }
            }
            if changed {
                cfg.save();
            }
        }
    }

    fn update_tray_visual(&self) {
        let target = *self.active_target.lock();
        if let Some(tid) = target {
            let name = self
                .layout
                .lock()
                .nodes
                .iter()
                .find(|n| n.node_id == tid)
                .map(|n| n.name.clone())
                .unwrap_or_else(|| tid.to_hex());
            *self.tray_status.lock() = TrayStatus::ControllingRemote;
            set_tray_status(TrayStatus::ControllingRemote, &name);
            return;
        }
        let connected = self
            .net
            .lock()
            .as_ref()
            .map(|n| n.connected_peer_ids().len())
            .unwrap_or(0);
        if connected > 0 {
            *self.tray_status.lock() = TrayStatus::ConnectedLocal;
            set_tray_status(TrayStatus::ConnectedLocal, "");
        } else {
            *self.tray_status.lock() = TrayStatus::Disconnected;
            set_tray_status(TrayStatus::Disconnected, "");
        }
    }

    fn update_hook_neighbor_mask(&self) {
        let mask = self.layout.lock().neighbor_mask(self.local_node_id);
        if let Some(ref h) = *self.hook.lock() {
            h.refresh_desktop(mask);
        }
    }

    fn switch_to_remote(&self, target: NodeId, enter_edge: Edge, ratio_u16: u16) {
        if target == self.local_node_id {
            self.return_to_local(Some((enter_edge, ratio_u16)));
            return;
        }
        let prev = {
            let mut guard = self.active_target.lock();
            let old = *guard;
            *guard = Some(target);
            old
        };
        if let Some(old_id) = prev {
            if old_id != target {
                if let Some(ref net) = *self.net.lock() {
                    net.send_ctrl(old_id, Message::Leave { reason: 0 });
                }
            }
        }
        let opts = self.config.lock().options.clone();
        let flags = if opts.raw_input_mode || opts.game_mode_relative {
            1
        } else {
            0
        };
        let enter_msg = Message::Enter {
            edge: enter_edge,
            ratio_u16,
            modifiers: get_local_modifiers(),
            lock_keys: get_local_lock_keys(),
            flags,
        };
        let sent = self
            .net
            .lock()
            .as_ref()
            .map(|n| n.send_ctrl(target, enter_msg))
            .unwrap_or(false);
        if !sent {
            *self.active_target.lock() = None;
            return;
        }
        if prev.is_none() {
            if let Some(ref h) = *self.hook.lock() {
                h.enter_remote();
            }
        }
        self.update_tray_visual();
    }

    fn return_to_local(&self, entry: Option<(Edge, u16)>) {
        let prev = self.active_target.lock().take();
        if let Some(old_id) = prev {
            if let Some(ref net) = *self.net.lock() {
                net.send_ctrl(old_id, Message::Leave { reason: 1 });
            }
        }
        let restore_pos = entry.map(|(edge, ratio)| {
            let opts = self.config.lock().options.clone();
            map_edge_entry(
                edge,
                ratio,
                opts.proportional_mapping,
                opts.pixel_offset_y,
                virtual_desktop_rect(),
            )
        });
        if let Some(ref h) = *self.hook.lock() {
            h.leave_remote(restore_pos);
        }
        self.update_tray_visual();
    }

    fn acquire_data_session(&self, peer_id: NodeId, timeout_ms: u32) -> Option<DataSession> {
        // Reuse an idle encrypted data session from the pool if available
        {
            let mut pool = self.data_pool.lock();
            if let Some(pos) = pool.iter().position(|(id, _)| *id == peer_id) {
                let (_, sess) = pool.remove(pos);
                sess.set_timeouts(timeout_ms, timeout_ms);
                return Some(sess);
            }
        }
        let net = self.net.lock().clone()?;
        net.open_data_session(peer_id, timeout_ms)
    }

    fn release_data_session(&self, peer_id: NodeId, sess: DataSession) {
        let mut pool = self.data_pool.lock();
        let count_for_peer = pool.iter().filter(|(id, _)| *id == peer_id).count();
        if count_for_peer < MAX_POOLED_DATA_CONNS {
            pool.push((peer_id, sess));
        } else {
            sess.shutdown();
        }
    }

    fn drop_pooled_sessions(&self, peer_id: NodeId) {
        let mut pool = self.data_pool.lock();
        pool.retain(|(id, s)| {
            if *id == peer_id {
                s.shutdown();
                false
            } else {
                true
            }
        });
    }

    fn is_peer_allowed_to_control_me(&self, peer_id: NodeId) -> bool {
        if self.paused.load(Ordering::Acquire) {
            return false;
        }
        self.config
            .lock()
            .find_peer(peer_id)
            .map(|p| p.allow_control_me)
            .unwrap_or(false)
    }

    fn run_fallback_download(self: &Arc<Self>, owner: HWND, dest_override: Option<String>, copy_hdrop: bool) {
        let Some(info) = self.remote_file_offer.lock().clone() else {
            show_balloon(i18n::app_title(), i18n::msg_no_files());
            return;
        };

        let confirm_gb = self.config.lock().options.recv_confirm_gb as u64;
        let dest_dir = match dest_override {
            Some(d) => d,
            None => {
                let mut base = self.config.lock().recv_dir.clone();
                base.push('\\');
                base.push_str(&win::today_ymd());
                base.push('\\');
                let mut id_buf = String::new();
                let _ = core::fmt::Write::write_fmt(&mut id_buf, format_args!("{}", info.offer_id));
                base.push_str(&id_buf);
                base
            }
        };

        // Check total size threshold (> 2 GB default) before starting download (Section 7.6)
        let provider: Arc<dyn RemoteFileProvider> = self.clone();
        if let Some((_count, total_bytes)) = query_manifest_total_size(&provider, info.origin, info.offer_id) {
            if confirm_gb > 0 && total_bytes > confirm_gb * 1024 * 1024 * 1024 {
                let msg = i18n::msg_confirm_large();
                let title = i18n::app_title();
                let ans = unsafe {
                    MessageBoxW(
                        owner,
                        wstr::to_wide(msg).as_ptr(),
                        wstr::to_wide(title).as_ptr(),
                        MB_YESNO | MB_ICONQUESTION,
                    )
                };
                if ans != IDYES {
                    return;
                }
            }
        } else {
            show_balloon(i18n::app_title(), i18n::msg_src_offline());
            return;
        }

        let cancelled = Arc::new(AtomicBool::new(false));
        let dlg = ProgressDialog::create(owner, cancelled.clone());
        let app = self.clone();
        let clip_hwnd = *self.clip_hwnd.lock();

        let _ = thread::spawn(move || {
            let provider: Arc<dyn RemoteFileProvider> = app.clone();
            let res = download_offer_to_dir(
                &provider,
                info.origin,
                info.offer_id,
                &dest_dir,
                &cancelled,
                |p| {
                    if let Some(ref d) = dlg {
                        d.update(p);
                    }
                },
            );
            if let Some(ref d) = dlg {
                d.close();
            }
            match res {
                Some(paths) if !paths.is_empty() => {
                    if copy_hdrop && clip_hwnd != 0 {
                        let _ = set_real_hdrop_clipboard(
                            clip_hwnd as HWND,
                            &paths,
                            info.origin,
                            info.seq,
                        );
                    }
                    show_balloon(i18n::app_title(), i18n::msg_dl_done());
                }
                _ => {
                    if !cancelled.load(Ordering::Acquire) {
                        show_balloon(i18n::app_title(), i18n::msg_src_offline());
                    }
                }
            }
        });
    }

    fn trigger_builtin_screenshot(self: &Arc<Self>) {
        let app = self.clone();
        let _ = thread::spawn(move || {
            let Some(png) = capture_interactive_region_png() else {
                return;
            };
            let hash = sha256(&png);
            let size = png.len() as u64;
            let seq = set_synthetic_png_snapshot(png);
            let offer = Message::ClipOffer {
                origin: app.local_node_id,
                seq,
                timestamp: win::unix_time_secs(),
                offer_id: 0,
                is_cut: false,
                formats: alloc::vec![ClipFormatDesc {
                    format_id: 0,
                    name: String::from(FMT_NAME_PNG),
                    size,
                    hash,
                    compressed: false,
                    inline_payload: None,
                }],
            };
            let target = *app.active_target.lock();
            if let Some(ref net) = *app.net.lock() {
                if let Some(tid) = target {
                    net.send_ctrl(tid, offer);
                } else {
                    net.broadcast_ctrl(&offer);
                }
            }
        });
    }

    fn peer_display_name(&self, peer_id: NodeId) -> String {
        self.layout
            .lock()
            .nodes
            .iter()
            .find(|n| n.node_id == peer_id)
            .map(|n| n.name.clone())
            .unwrap_or_else(|| peer_id.to_hex())
    }

    fn push_transfer_record(&self, mut rec: TransferRecord) -> u64 {
        let id = self.next_xfer_id.fetch_add(1, Ordering::Relaxed);
        rec.id = id;
        let mut list = self.transfers.lock();
        list.insert(0, rec);
        if list.len() > 30 {
            list.truncate(30);
        }
        id
    }

    fn update_transfer_progress(&self, id: u64, done: u64, speed_bps: u64, status: u8) {
        let mut list = self.transfers.lock();
        if let Some(r) = list.iter_mut().find(|x| x.id == id) {
            r.done_bytes = done;
            r.speed_bps = speed_bps;
            r.status = status;
        }
    }

    fn update_clip_preview_from_formats(&self, origin_name: &str, formats: &[ClipFormatDesc]) {
        if let Some(f) = formats.iter().find(|f| f.name == FMT_NAME_FILES) {
            *self.clip_preview.lock() = ClipboardPreview {
                kind: "files",
                origin_name: String::from(origin_name),
                size_bytes: 0,
                text_snippet: String::new(),
                file_count: f.size as usize,
            };
            return;
        }
        if let Some(f) = formats.iter().find(|f| f.name == FMT_NAME_PNG) {
            *self.clip_preview.lock() = ClipboardPreview {
                kind: "image",
                origin_name: String::from(origin_name),
                size_bytes: f.size,
                text_snippet: String::new(),
                file_count: 0,
            };
            return;
        }
        if let Some(f) = formats.iter().find(|f| f.name == FMT_NAME_TEXT) {
            let mut snippet = String::new();
            if let Some(ref payload) = f.inline_payload {
                let raw = if f.compressed {
                    decompress_xpress_huff(payload, 256 * 1024).unwrap_or_default()
                } else {
                    payload.clone()
                };
                if raw.len() >= 2 {
                    let units: Vec<u16> = raw
                        .chunks_exact(2)
                        .take(1024)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .collect();
                    snippet = wstr::from_wide(&units);
                }
            }
            *self.clip_preview.lock() = ClipboardPreview {
                kind: "text",
                origin_name: String::from(origin_name),
                size_bytes: f.size,
                text_snippet: snippet,
                file_count: 0,
            };
        }
    }
}

fn hook_cfg_from_config(cfg: &Config) -> HookRuntimeConfig {
    HookRuntimeConfig {
        disable_in_fullscreen: cfg.options.disable_in_fullscreen,
        focus_steal_on_leave: cfg.options.focus_steal_on_leave,
        cursor_hide_edge_fallback: cfg.options.cursor_hide_edge_fallback,
        raw_input_mode: cfg.options.raw_input_mode,
        edge_delay_ms: cfg.options.edge_delay_ms,
        dead_corner_px: cfg.options.dead_corner_px,
        edge_modifier_vk: cfg.options.edge_modifier_vk,
        fullscreen_whitelist: cfg.fullscreen_whitelist.clone(),
    }
}

// ---------- NetHandler Implementation ----------

impl NetHandler for App {
    fn is_paired(&self, pubkey: &[u8; 32]) -> bool {
        self.config.lock().find_peer_by_pubkey(pubkey).is_some()
    }

    fn get_paired_peers(&self) -> Vec<PairedPeer> {
        self.config.lock().peers.clone()
    }

    fn local_name(&self) -> String {
        self.config.lock().local_name.clone()
    }

    fn local_monitors(&self) -> Vec<MonitorRect> {
        enum_local_monitors()
    }

    fn on_unpaired_attempt(&self, ip: [u8; 4], _pubkey: [u8; 32]) {
        crate::log_warn!(
            "Rejected unpaired connection attempt from {}",
            crate::sys::net::format_ipv4(ip)
        );
        show_balloon(i18n::app_title(), i18n::msg_unpaired_try());
    }

    fn on_incoming_pair(&self, sas_code: u32, remote_name: &str, _pubkey: &[u8; 32]) -> bool {
        prompt_pair_blocking(sas_code, remote_name)
    }

    fn on_paired_success(&self, peer_ip: [u8; 4], keys: &SessionKeys) {
        let (gx, gy) = self.layout.lock().find_free_cell();
        let peer = PairedPeer {
            node_id: keys.remote_node_id,
            name: keys.remote_name.clone(),
            pubkey: keys.remote_pubkey,
            last_ip: peer_ip,
            ctrl_port: crate::config::DEFAULT_CTRL_PORT,
            data_port: DEFAULT_DATA_PORT,
            allow_control_me: true,
            grid_x: gx,
            grid_y: gy,
        };
        {
            let mut cfg = self.config.lock();
            cfg.upsert_peer(peer);
            cfg.save();
        }
        {
            let mut lay = self.layout.lock();
            lay.update_peer_info(keys.remote_node_id, keys.remote_name.clone(), Vec::new());
            lay.set_peer_online(keys.remote_node_id, false);
        }
        crate::log_info!(
            "Paired with {} ({})",
            keys.remote_name,
            keys.remote_node_id.to_hex()
        );
        if let Some(ref net) = *self.net.lock() {
            net.reconnect_now();
        }
    }

    fn on_peer_connected(&self, peer_id: NodeId, ip: [u8; 4]) {
        {
            let mut cfg = self.config.lock();
            if let Some(p) = cfg.peers.iter_mut().find(|p| p.node_id == peer_id) {
                if p.last_ip != ip {
                    p.last_ip = ip;
                    cfg.save();
                }
            }
        }
        self.layout.lock().set_peer_online(peer_id, true);
        self.update_hook_neighbor_mask();
        self.update_tray_visual();

        // Sync layout metadata upon connection
        let sync_msg = {
            let lay = self.layout.lock();
            Message::LayoutSync {
                version: lay.version,
                modified_ts: lay.modified_ts,
                entries: lay.to_sync_entries(),
            }
        };
        if let Some(ref net) = *self.net.lock() {
            net.send_ctrl(peer_id, sync_msg);
        }
    }

    fn on_peer_disconnected(&self, peer_id: NodeId) {
        self.clear_privacy_if_owned_by(peer_id);
        self.layout.lock().set_peer_online(peer_id, false);
        self.drop_pooled_sessions(peer_id);
        self.update_hook_neighbor_mask();

        // If we were controlling this peer -> immediately return LOCAL (Section 12 #1)
        if *self.active_target.lock() == Some(peer_id) {
            self.return_to_local(None);
        }
        // If this peer was controlling us -> immediately ReleaseAll (zero stuck keys!)
        if *self.controlled_by.lock() == Some(peer_id) {
            *self.controlled_by.lock() = None;
            self.injector.release_all();
            if let Some(ref h) = *self.hook.lock() {
                h.set_remote_controlling_us(false);
            }
        }
        self.update_tray_visual();
    }

    fn on_ctrl_message(&self, peer_id: NodeId, msg: Message) {
        match msg {
            Message::Hello {
                name,
                monitors,
                data_port,
                ..
            } => {
                if let Some(ref net) = *self.net.lock() {
                    net.update_peer_data_port(peer_id, data_port);
                }
                self.layout.lock().update_peer_info(peer_id, name, monitors);
                self.update_hook_neighbor_mask();
            }
            Message::LayoutSync {
                version,
                modified_ts,
                entries,
            } => {
                let updated = self.layout.lock().merge_sync(version, modified_ts, &entries);
                if updated {
                    let mut cfg = self.config.lock();
                    self.layout.lock().apply_to_config(&mut cfg);
                    cfg.save();
                    drop(cfg);
                    self.update_hook_neighbor_mask();
                }
            }
            Message::Enter {
                edge,
                ratio_u16,
                lock_keys,
                flags,
                ..
            } => {
                if !self.is_peer_allowed_to_control_me(peer_id) {
                    if let Some(ref net) = *self.net.lock() {
                        net.send_ctrl(peer_id, Message::Leave { reason: 3 });
                    }
                    return;
                }
                *self.controlled_by.lock() = Some(peer_id);
                if let Some(ref h) = *self.hook.lock() {
                    h.set_remote_controlling_us(true);
                }
                let opts = self.config.lock().options.clone();
                let rel = (flags & 1) != 0 || opts.game_mode_relative;
                self.injector.inject_enter(
                    edge,
                    ratio_u16,
                    lock_keys,
                    rel,
                    opts.proportional_mapping,
                    opts.pixel_offset_y,
                );
                // Prefetch remote screenshot <= 20 MB in background when cursor enters us (Section 6.3)
                self.renderer.prefetch_image_if_applicable();
            }
            Message::Leave { reason } => {
                if *self.controlled_by.lock() == Some(peer_id) {
                    *self.controlled_by.lock() = None;
                    self.injector.release_all();
                    if let Some(ref h) = *self.hook.lock() {
                        h.set_remote_controlling_us(false);
                    }
                }
                // If target yielded control back to us (e.g. local physical input on target)
                if reason == 3 && *self.active_target.lock() == Some(peer_id) {
                    self.return_to_local(None);
                }
            }
            Message::MouseMove { dx, dy } => {
                if *self.controlled_by.lock() != Some(peer_id) {
                    return;
                }
                perf::record_input_event();
                let mask = self.layout.lock().neighbor_mask(self.local_node_id);
                if let Some((hit_edge, ratio)) = self.injector.inject_move(dx as i32, dy as i32, mask)
                {
                    // Report EdgeHit back to input source (supports 3+ machine chaining, Section 4.2)
                    if let Some(ref net) = *self.net.lock() {
                        net.send_ctrl(
                            peer_id,
                            Message::EdgeHit {
                                edge: hit_edge,
                                ratio_u16: ratio,
                            },
                        );
                    }
                }
            }
            Message::RemoteAbsMouse {
                norm_x,
                norm_y,
                monitor_idx,
            } => {
                if !self.is_peer_allowed_to_control_me(peer_id) {
                    return;
                }
                perf::record_input_event();
                *self.controlled_by.lock() = Some(peer_id);
                self.injector.inject_abs_on_monitor(norm_x, norm_y, monitor_idx);
            }
            Message::MouseButton { button, down } => {
                if *self.controlled_by.lock() == Some(peer_id)
                    || self.is_peer_allowed_to_control_me(peer_id)
                {
                    perf::record_input_event();
                    self.injector.inject_button(button, down);
                }
            }
            Message::MouseWheel { horizontal, delta } => {
                if *self.controlled_by.lock() == Some(peer_id)
                    || self.is_peer_allowed_to_control_me(peer_id)
                {
                    perf::record_input_event();
                    self.injector.inject_wheel(horizontal, delta);
                }
            }
            Message::Key {
                scancode,
                extended,
                up,
            } => {
                if *self.controlled_by.lock() == Some(peer_id)
                    || self.is_peer_allowed_to_control_me(peer_id)
                {
                    perf::record_input_event();
                    self.injector.inject_key(scancode, extended, up);
                }
            }
            Message::EdgeHit { edge, ratio_u16 } => {
                // Target we are controlling hit its edge: route to next neighbor (LOCAL or 3rd PC!)
                if *self.active_target.lock() != Some(peer_id) {
                    return;
                }
                let next = self.layout.lock().neighbor(peer_id, edge);
                if let Some(next_id) = next {
                    self.switch_to_remote(next_id, edge.opposite(), ratio_u16);
                }
            }
            Message::SpecialAction { action, param } => {
                if action == 4 {
                    // Peer going to sleep
                    if *self.active_target.lock() == Some(peer_id) {
                        self.return_to_local(None);
                    }
                } else if action == 1 && self.is_peer_allowed_to_control_me(peer_id) {
                    // User-mode SAS fallback: open Task Manager (Ctrl+Shift+Esc)
                    self.injector.inject_key(0x1D, false, false);
                    self.injector.inject_key(0x2A, false, false);
                    self.injector.inject_key(0x01, false, false);
                    self.injector.inject_key(0x01, false, true);
                    self.injector.inject_key(0x2A, false, true);
                    self.injector.inject_key(0x1D, false, true);
                } else if action == 5 {
                    // Remote request to enable/disable local physical Privacy Screen
                    if !self.is_peer_allowed_to_control_me(peer_id) {
                        if let Some(ref net) = *self.net.lock() {
                            net.send_ctrl(peer_id, Message::SpecialAction { action: 6, param: 0 });
                        }
                        return;
                    }
                    let ack: u64 = if param != 0 {
                        match privacy::set_enabled(true) {
                            PrivacyResult::Active => {
                                *self.privacy_owner.lock() = Some(peer_id);
                                1
                            }
                            PrivacyResult::Unsupported => {
                                *self.privacy_owner.lock() = None;
                                2
                            }
                            PrivacyResult::Off => {
                                *self.privacy_owner.lock() = None;
                                0
                            }
                        }
                    } else {
                        let mut g = self.privacy_owner.lock();
                        if g.is_none() || *g == Some(peer_id) {
                            *g = None;
                            drop(g);
                            privacy::set_enabled(false);
                        }
                        0
                    };
                    if let Some(ref net) = *self.net.lock() {
                        net.send_ctrl(peer_id, Message::SpecialAction { action: 6, param: ack });
                    }
                } else if action == 6 {
                    // Remote Privacy Screen status ack -> forward immediately to active /ws/remote viewer
                    let cb_opt = self.active_viewer_cb.lock().clone();
                    if let Some((v_peer, cb)) = cb_opt {
                        if v_peer == peer_id {
                            let _ = cb(VideoFramePacket {
                                codec: 0xFE,
                                flags: (param & 0xFF) as u8,
                                width: 0,
                                height: 0,
                                encode_us: 0,
                                seq: 0,
                                rtt_us: 0,
                                data: Vec::new(),
                            });
                        }
                    }
                }
            }
            Message::ClipOffer {
                origin,
                seq,
                timestamp,
                offer_id,
                is_cut,
                formats,
            } => {
                if self.paused.load(Ordering::Acquire) || origin == self.local_node_id {
                    return;
                }
                if !self.renderer.should_accept(origin, seq, timestamp) {
                    return;
                }
                let opts = self.config.lock().options.clone();
                let is_files = formats.iter().any(|f| f.name == FMT_NAME_FILES);
                let origin_name = self
                    .layout
                    .lock()
                    .nodes
                    .iter()
                    .find(|n| n.node_id == origin)
                    .map(|n| n.name.clone())
                    .unwrap_or_else(|| origin.to_hex());
                self.update_clip_preview_from_formats(&origin_name, &formats);
                if is_files {
                    if !opts.clip_files {
                        return;
                    }
                    *self.remote_file_offer.lock() = Some(RemoteFileOfferInfo {
                        origin,
                        seq,
                        offer_id,
                        is_cut,
                    });
                    post_install_remote_files();
                } else {
                    *self.remote_file_offer.lock() = None;
                    post_apply_remote_clip(ActiveRemoteClip {
                        origin,
                        seq,
                        timestamp,
                        formats,
                    });
                }
            }
            _ => {}
        }
    }

    fn on_data_session(&self, peer_id: NodeId, mut session: DataSession) {
        // Active incoming push file state (per data connection)
        struct ActivePush {
            transfer_id: u64,
            rec_id: u64,
            file_name: String,
            full_path: String,
            file: File,
            hasher: Sha256,
            done: u64,
            start_ms: u64,
        }
        let mut active_push: Option<ActivePush> = None;

        // Loop serving sequential data requests over this encrypted data connection
        while let Some(msg) = session.recv() {
            match msg {
                Message::ScreenReq {
                    monitor_idx,
                    max_width,
                    quality,
                    last_hash,
                } => {
                    if !self.is_peer_allowed_to_control_me(peer_id) {
                        let _ = session.send(&Message::Error {
                            code: 403,
                            message: String::from("remote control disabled"),
                        });
                        continue;
                    }
                    if let Some(frame) = capture_monitor_jpeg(monitor_idx, max_width, quality, last_hash) {
                        let resp = Message::ScreenFrame {
                            width: frame.width,
                            height: frame.height,
                            monitor_left: frame.monitor_left,
                            monitor_top: frame.monitor_top,
                            monitor_w: frame.monitor_w,
                            monitor_h: frame.monitor_h,
                            frame_hash: frame.frame_hash,
                            unchanged: frame.unchanged,
                            encode_us: frame.encode_us,
                            jpeg_data: frame.jpeg_data,
                        };
                        if !session.send(&resp) {
                            return;
                        }
                    } else {
                        let _ = session.send(&Message::Error {
                            code: 500,
                            message: String::from("screen capture failed"),
                        });
                    }
                }
                Message::StreamStart {
                    monitor_idx,
                    max_width,
                    bitrate_kbps,
                    fps,
                    codec,
                } => {
                    if !self.is_peer_allowed_to_control_me(peer_id) {
                        let _ = session.send(&Message::Error {
                            code: 403,
                            message: String::from("remote control disabled"),
                        });
                        return;
                    }
                    self.run_video_push_stream(
                        peer_id,
                        &mut session,
                        StreamConfig {
                            monitor_idx,
                            max_width,
                            bitrate_kbps,
                            fps,
                            codec,
                        },
                    );
                    return;
                }
                Message::TelemetryReq => {
                    let snap = perf::sample_local_perf();
                    if !session.send(&Message::TelemetryResp { snap }) {
                        return;
                    }
                }
                Message::FilePushBegin {
                    transfer_id,
                    rel_path,
                    total_size,
                } => {
                    active_push = None;
                    if !is_safe_rel_path(&rel_path) {
                        let _ = session.send(&Message::FilePushAck {
                            transfer_id,
                            ok: false,
                            saved_path: String::from("unsafe_path"),
                        });
                        continue;
                    }
                    let mut dest = self.config.lock().recv_dir.clone();
                    dest.push('\\');
                    dest.push_str(&win::today_ymd());
                    dest.push('\\');
                    dest.push_str(&rel_path);
                    if let (Some(f), Some(h)) = (File::create_write(&dest), Sha256::new()) {
                        let pname = self.peer_display_name(peer_id);
                        let rec_id = self.push_transfer_record(TransferRecord {
                            id: 0,
                            peer_name: pname,
                            file_name: rel_path.clone(),
                            total_bytes: total_size,
                            done_bytes: 0,
                            is_upload: false,
                            status: 0,
                            speed_bps: 0,
                            saved_path: dest.clone(),
                        });
                        active_push = Some(ActivePush {
                            transfer_id,
                            rec_id,
                            file_name: rel_path,
                            full_path: dest,
                            file: f,
                            hasher: h,
                            done: 0,
                            start_ms: win::tick_ms(),
                        });
                    } else {
                        let _ = session.send(&Message::FilePushAck {
                            transfer_id,
                            ok: false,
                            saved_path: String::from("create_failed"),
                        });
                    }
                }
                Message::FilePushChunk {
                    transfer_id,
                    compressed,
                    data,
                    ..
                } => {
                    if let Some(ref mut ap) = active_push {
                        if ap.transfer_id == transfer_id {
                            let raw = if compressed {
                                decompress_xpress_huff(&data, 2 * 1024 * 1024).unwrap_or_default()
                            } else {
                                data
                            };
                            if !raw.is_empty() && ap.file.write_all(&raw) {
                                ap.hasher.update(&raw);
                                ap.done += raw.len() as u64;
                                let dt = win::tick_ms().saturating_sub(ap.start_ms).max(1);
                                let spd = win::mul_div_u64(ap.done, 1000, dt);
                                self.update_transfer_progress(ap.rec_id, ap.done, spd, 0);
                            }
                        }
                    }
                }
                Message::FilePushEnd {
                    transfer_id,
                    sha256: expected,
                } => {
                    if let Some(ap) = active_push.take() {
                        if ap.transfer_id == transfer_id {
                            let got = ap.hasher.finalize();
                            let ok = ct_eq(&got, &expected);
                            let full_path = ap.full_path;
                            let file_name = ap.file_name;
                            let done = ap.done;
                            let rec_id = ap.rec_id;
                            let start_ms = ap.start_ms;
                            drop(ap.file);
                            if !ok {
                                crate::sys::fs::delete_file(&full_path);
                            }
                            let dt = win::tick_ms().saturating_sub(start_ms).max(1);
                            let spd = win::mul_div_u64(done, 1000, dt);
                            self.update_transfer_progress(
                                rec_id,
                                done,
                                spd,
                                if ok { 1 } else { 2 },
                            );
                            if ok {
                                let mut note = String::from(i18n::msg_file_received_prefix());
                                note.push_str(&file_name);
                                show_balloon(i18n::app_title(), &note);
                            }
                            let _ = session.send(&Message::FilePushAck {
                                transfer_id,
                                ok,
                                saved_path: full_path,
                            });
                            continue;
                        }
                    }
                    let _ = session.send(&Message::FilePushAck {
                        transfer_id,
                        ok: false,
                        saved_path: String::new(),
                    });
                }
                Message::ClipFetch {
                    origin,
                    seq,
                    format_id,
                    format_name,
                } => {
                    if let Some((compressed, bytes)) = serve_local_clip_fetch(seq, &format_name) {
                        let total_chunks = ((bytes.len() + CLIP_CHUNK_SIZE - 1) / CLIP_CHUNK_SIZE).max(1);
                        for idx in 0..total_chunks {
                            let start = idx * CLIP_CHUNK_SIZE;
                            let end = (start + CLIP_CHUNK_SIZE).min(bytes.len());
                            let resp = Message::ClipData {
                                origin,
                                seq,
                                format_id,
                                compressed,
                                chunk_index: idx as u32,
                                total_chunks: total_chunks as u32,
                                data: bytes[start..end].to_vec(),
                            };
                            if !session.send(&resp) {
                                return;
                            }
                        }
                    } else {
                        let _ = session.send(&Message::Error {
                            code: 404,
                            message: String::from("clip unavailable"),
                        });
                    }
                }
                Message::FileList { offer_id } => {
                    if let Some(entries) = self.file_offers.get_or_build_manifest(offer_id) {
                        if !session.send(&Message::FileListResp { offer_id, entries }) {
                            return;
                        }
                    } else {
                        let _ = session.send(&Message::Error {
                            code: 404,
                            message: String::from("offer expired"),
                        });
                    }
                }
                Message::FileRead {
                    offer_id,
                    index,
                    offset,
                    len,
                } => {
                    if let Some((raw, eof, rel_path)) =
                        self.file_offers.read_chunk(offer_id, index, offset, len)
                    {
                        let (compressed, payload) = if raw.len() >= 1024 && should_compress_ext(&rel_path) {
                            match compress_xpress_huff(&raw) {
                                Some(c) if c.len() + 64 < raw.len() => (true, c),
                                _ => (false, raw),
                            }
                        } else {
                            (false, raw)
                        };
                        let resp = Message::FileChunk {
                            offer_id,
                            index,
                            offset,
                            compressed,
                            eof,
                            data: payload,
                        };
                        if !session.send(&resp) {
                            return;
                        }
                    } else {
                        let _ = session.send(&Message::Error {
                            code: 403,
                            message: String::from("unauthorized read"),
                        });
                    }
                }
                Message::FileCancel { .. } => {
                    // Acknowledged; nothing held open per-stream on source
                }
                Message::FileDone {
                    offer_id,
                    was_move,
                    succeeded,
                } => {
                    let allow_cut = self.config.lock().options.cut_delete_source;
                    self.file_offers
                        .handle_file_done(offer_id, was_move, succeeded, allow_cut);
                }
                _ => break,
            }
        }
    }
}

// ---------- HookCallback Implementation ----------

impl HookCallback for App {
    fn on_local_edge_hit(&self, edge: Edge, ratio_u16: u16) {
        if self.paused.load(Ordering::Acquire) || self.locked_local.load(Ordering::Acquire) {
            return;
        }
        let target = self.layout.lock().neighbor(self.local_node_id, edge);
        if let Some(tid) = target {
            self.switch_to_remote(tid, edge.opposite(), ratio_u16);
        }
    }

    fn on_hotkey(&self, action: HotkeyAction) {
        match action {
            HotkeyAction::ReturnLocal => {
                self.disable_local_privacy();
                self.return_to_local(None);
            }
            HotkeyAction::SwitchLeft => {
                let from = self.active_target.lock().unwrap_or(self.local_node_id);
                let next = self.layout.lock().neighbor(from, Edge::Left);
                if let Some(next) = next {
                    self.switch_to_remote(next, Edge::Right, 32768);
                }
            }
            HotkeyAction::SwitchRight => {
                let from = self.active_target.lock().unwrap_or(self.local_node_id);
                let next = self.layout.lock().neighbor(from, Edge::Right);
                if let Some(next) = next {
                    self.switch_to_remote(next, Edge::Left, 32768);
                }
            }
            HotkeyAction::SwitchSlot(n) => {
                let target = self.layout.lock().machine_by_slot(n as usize);
                if let Some(target) = target {
                    self.switch_to_remote(target, Edge::Left, 32768);
                }
            }
            HotkeyAction::SendSas => {
                let tid = *self.active_target.lock();
                if let Some(tid) = tid {
                    let net = self.net.lock().clone();
                    if let Some(net) = net {
                        net.send_ctrl(tid, Message::SpecialAction { action: 1, param: 0 });
                    }
                }
            }
            HotkeyAction::DownloadAndCopy => {
                let owner = tray_hwnd();
                if !owner.is_null() {
                    unsafe {
                        windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                            owner,
                            windows_sys::Win32::UI::WindowsAndMessaging::WM_COMMAND,
                            crate::ui::res_ids::IDM_DL_COPY as usize,
                            0,
                        );
                    }
                }
            }
            HotkeyAction::ScreenshotToTarget => {
                let app = GLOBAL_APP.lock().clone();
                if let Some(app) = app {
                    app.trigger_builtin_screenshot();
                }
            }
            HotkeyAction::ToggleLockLocal => {
                self.disable_local_privacy();
                self.toggle_lock_local();
            }
        }
    }

    fn on_input_event(&self, ev: InputEvent) {
        let Some(tid) = *self.active_target.lock() else {
            return;
        };
        let msg = match ev {
            InputEvent::None => return,
            InputEvent::MouseMove { dx, dy } => Message::MouseMove { dx, dy },
            InputEvent::MouseButton { button, down } => Message::MouseButton { button, down },
            InputEvent::MouseWheel { horizontal, delta } => {
                Message::MouseWheel { horizontal, delta }
            }
            InputEvent::Key {
                scancode,
                extended,
                up,
            } => Message::Key {
                scancode,
                extended,
                up,
            },
        };
        if let Some(ref net) = *self.net.lock() {
            net.send_ctrl(tid, msg);
        }
    }

    fn on_local_priority_yield(&self) {
        let src = self.controlled_by.lock().take();
        if let Some(src_id) = src {
            self.injector.release_all();
            let net = self.net.lock().clone();
            if let Some(net) = net {
                net.send_ctrl(src_id, Message::Leave { reason: 3 });
            }
        }
    }

    fn on_self_injected_cursor(&self, x: i32, y: i32) {
        self.injector.on_self_injected_pos(x, y);
    }
}

// ---------- Clipboard Monitor & Fetcher Implementations ----------

impl ClipMonitorCallback for App {
    fn get_options(&self) -> Options {
        self.config.lock().options.clone()
    }

    fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    fn on_local_clipboard_captured(&self, captured: CapturedOffer) {
        let local_name = self.config.lock().local_name.clone();
        self.update_clip_preview_from_formats(&local_name, &captured.formats);
        let offer_id = if !captured.snapshot.hdrop_paths.is_empty() {
            self.file_offers
                .create_offer(captured.snapshot.hdrop_paths, captured.snapshot.is_cut)
        } else {
            self.file_offers.mark_clipboard_overwritten();
            0
        };

        let msg = Message::ClipOffer {
            origin: self.local_node_id,
            seq: captured.snapshot.seq,
            timestamp: win::unix_time_secs(),
            offer_id,
            is_cut: captured.snapshot.is_cut,
            formats: captured.formats,
        };

        let target_only = self.config.lock().options.clip_target_only;
        if let Some(ref net) = *self.net.lock() {
            if target_only {
                if let Some(tid) = *self.active_target.lock() {
                    net.send_ctrl(tid, msg);
                }
            } else {
                net.broadcast_ctrl(&msg);
            }
        }
    }

    fn on_install_remote_file_object(&self, _hwnd: HWND) {
        let Some(info) = self.remote_file_offer.lock().clone() else {
            return;
        };
        let Some(app) = GLOBAL_APP.lock().clone() else {
            return;
        };
        let allow_cut = self.config.lock().options.cut_delete_source;
        let provider: Arc<dyn RemoteFileProvider> = app;
        let _ = SlimDataObject::install_on_clipboard(
            provider,
            info.origin,
            info.seq,
            info.offer_id,
            info.is_cut,
            allow_cut,
        );
    }
}

impl ClipFetcher for App {
    fn fetch_clip_format(
        &self,
        origin: NodeId,
        seq: u64,
        format_name: &str,
        timeout_ms: u32,
    ) -> Option<Vec<u8>> {
        let mut sess = self.acquire_data_session(origin, timeout_ms)?;
        let req = Message::ClipFetch {
            origin,
            seq,
            format_id: 0,
            format_name: String::from(format_name),
        };
        if !sess.send(&req) {
            return None;
        }
        let mut out = Vec::new();
        let mut was_compressed: bool;
        loop {
            let resp = sess.recv()?;
            match resp {
                Message::ClipData {
                    compressed,
                    chunk_index,
                    total_chunks,
                    data,
                    ..
                } => {
                    was_compressed = compressed;
                    if out.len() + data.len() > MAX_CLIP_DATA_BYTES {
                        return None;
                    }
                    out.extend_from_slice(&data);
                    if chunk_index + 1 >= total_chunks {
                        break;
                    }
                }
                _ => return None,
            }
        }
        self.release_data_session(origin, sess);
        if was_compressed {
            decompress_xpress_huff(&out, MAX_CLIP_DATA_BYTES)
        } else {
            Some(out)
        }
    }

    fn on_source_unreachable(&self) {
        show_balloon(i18n::app_title(), i18n::msg_src_offline());
    }
}

impl RemoteFileProvider for App {
    fn fetch_file_list(&self, origin: NodeId, offer_id: u64) -> Option<Vec<FileEntryMeta>> {
        let mut sess = self.acquire_data_session(origin, 10_000)?;
        let resp = sess.request(&Message::FileList { offer_id })?;
        self.release_data_session(origin, sess);
        match resp {
            Message::FileListResp { entries, .. } => Some(entries),
            _ => None,
        }
    }

    fn fetch_file_chunk(
        &self,
        origin: NodeId,
        offer_id: u64,
        index: u32,
        offset: u64,
        len: u32,
    ) -> Option<Vec<u8>> {
        let mut sess = self.acquire_data_session(origin, 15_000)?;
        let resp = sess.request(&Message::FileRead {
            offer_id,
            index,
            offset,
            len,
        })?;
        self.release_data_session(origin, sess);
        match resp {
            Message::FileChunk {
                compressed, data, ..
            } => {
                if compressed {
                    decompress_xpress_huff(&data, (len as usize).max(2 * 1024 * 1024))
                } else {
                    Some(data)
                }
            }
            _ => None,
        }
    }

    fn send_file_cancel(&self, origin: NodeId, offer_id: u64, index: u32) {
        if let Some(mut sess) = self.acquire_data_session(origin, 2000) {
            let _ = sess.send(&Message::FileCancel { offer_id, index });
            self.release_data_session(origin, sess);
        }
    }

    fn send_file_done(&self, origin: NodeId, offer_id: u64, was_move: bool, succeeded: bool) {
        if let Some(mut sess) = self.acquire_data_session(origin, 3000) {
            let _ = sess.send(&Message::FileDone {
                offer_id,
                was_move,
                succeeded,
            });
            self.release_data_session(origin, sess);
        }
    }

    fn on_long_paths_skipped(&self, _skipped_count: usize) {
        show_balloon(i18n::app_title(), i18n::msg_long_paths());
    }
}

// ---------- UiBridge Implementation ----------

impl UiBridge for App {
    fn get_ui_snapshot(&self) -> UiSnapshot {
        let cfg = self.config.lock().clone();
        let status = *self.tray_status.lock();
        let target = *self.active_target.lock();
        let (layout_version, active_target_name) = {
            let lay = self.layout.lock();
            let tname = target
                .and_then(|tid| lay.nodes.iter().find(|n| n.node_id == tid).map(|n| n.name.clone()))
                .unwrap_or_default();
            (lay.version, tname)
        };
        UiSnapshot {
            local_node_id: self.local_node_id,
            local_name: cfg.local_name,
            ctrl_port: cfg.ctrl_port,
            data_port: cfg.data_port,
            discovery_port: cfg.discovery_port,
            portable: cfg.portable,
            status,
            active_target_name,
            layout_version,
        }
    }

    fn open_control_panel(&self) {
        let wui = self.webui.lock().clone();
        if let Some(w) = wui {
            w.open_app_window();
        }
    }

    fn set_language(&self, lang: Language) {
        i18n::set_language(lang);
        {
            let mut cfg = self.config.lock();
            cfg.options.language = lang;
            cfg.save();
        }
        refresh_tray_tooltip();
    }

    fn get_layout_nodes(&self) -> Vec<MachineNode> {
        self.layout.lock().nodes.clone()
    }

    fn apply_layout_nodes(&self, nodes: Vec<MachineNode>) {
        let sync_msg = {
            let mut lay = self.layout.lock();
            for updated in &nodes {
                if let Some(cur) = lay.nodes.iter_mut().find(|n| n.node_id == updated.node_id) {
                    cur.grid_x = updated.grid_x;
                    cur.grid_y = updated.grid_y;
                    cur.name = updated.name.clone();
                }
            }
            lay.bump_version(win::unix_time_secs());
            let mut cfg = self.config.lock();
            lay.apply_to_config(&mut cfg);
            cfg.save();
            Message::LayoutSync {
                version: lay.version,
                modified_ts: lay.modified_ts,
                entries: lay.to_sync_entries(),
            }
        };
        self.update_hook_neighbor_mask();
        if let Some(ref net) = *self.net.lock() {
            net.broadcast_ctrl(&sync_msg);
        }
    }

    fn reset_layout_grid(&self) {
        let mut nodes = self.layout.lock().nodes.clone();
        for (i, n) in nodes.iter_mut().enumerate() {
            n.grid_x = (i as i32) % 4;
            n.grid_y = (i as i32) / 4;
        }
        self.apply_layout_nodes(nodes);
    }

    fn get_discovered_peers(&self) -> Vec<DiscoveredPeer> {
        self.discovery
            .lock()
            .as_ref()
            .map(|d| d.list_peers())
            .unwrap_or_default()
    }

    fn get_paired_peers_status(&self) -> Vec<(PairedPeer, bool, u32)> {
        let peers = self.config.lock().peers.clone();
        let net = self.net.lock().clone();
        peers
            .into_iter()
            .map(|p| {
                let (on, rtt) = match &net {
                    Some(n) => (n.is_peer_connected(p.node_id), n.peer_rtt_us(p.node_id)),
                    None => (false, 0),
                };
                (p, on, rtt)
            })
            .collect()
    }

    fn trigger_discovery_refresh(&self) {
        if let Some(ref d) = *self.discovery.lock() {
            d.trigger_broadcast();
        }
    }

    fn start_pair_with(&self, ip: [u8; 4], ctrl_port: u16) {
        let Some(net) = self.net.lock().clone() else {
            return;
        };
        let _ = thread::spawn(move || {
            let res = net.pair_with(ip, ctrl_port, |sas, rname, _pk| {
                prompt_pair_blocking(sas, rname)
            });
            if res.is_err() {
                crate::log_warn!(
                    "Pairing with {}:{} failed or was rejected",
                    crate::sys::net::format_ipv4(ip),
                    ctrl_port
                );
            }
        });
    }

    fn unpair_peer(&self, node_id: NodeId) {
        {
            let mut cfg = self.config.lock();
            cfg.remove_peer(node_id);
            cfg.save();
        }
        self.layout.lock().nodes.retain(|n| n.node_id != node_id);
        self.drop_pooled_sessions(node_id);
        self.update_hook_neighbor_mask();
    }

    fn set_peer_allow_control(&self, node_id: NodeId, allow: bool) {
        let mut cfg = self.config.lock();
        if let Some(p) = cfg.peers.iter_mut().find(|p| p.node_id == node_id) {
            p.allow_control_me = allow;
            cfg.save();
        }
    }

    fn get_options(&self) -> Options {
        self.config.lock().options.clone()
    }

    fn save_options(&self, opts: Options) {
        let _ = win::set_autostart(opts.autostart);
        log::set_level(opts.log_level);
        i18n::set_language(opts.language);
        self.injector
            .set_software_cursor_enabled(opts.draw_software_cursor);
        let hook_cfg = {
            let mut cfg = self.config.lock();
            cfg.options = opts;
            cfg.save();
            hook_cfg_from_config(&cfg)
        };
        if let Some(ref h) = *self.hook.lock() {
            h.update_config(hook_cfg);
        }
        refresh_tray_tooltip();
    }

    fn recv_dir_size_bytes(&self) -> u64 {
        let dir = self.config.lock().recv_dir.clone();
        fs::dir_size_bytes(&dir)
    }

    fn clean_recv_dir(&self) {
        let dir = self.config.lock().recv_dir.clone();
        fs::remove_dir_contents(&dir);
    }

    fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    fn toggle_pause(&self) {
        let now = !self.paused.load(Ordering::Acquire);
        self.paused.store(now, Ordering::Release);
        if let Some(ref h) = *self.hook.lock() {
            h.set_paused(now);
        }
        if now {
            self.return_to_local(None);
            self.injector.release_all();
        }
    }

    fn is_locked_local(&self) -> bool {
        self.locked_local.load(Ordering::Acquire)
    }

    fn toggle_lock_local(&self) {
        let now = !self.locked_local.load(Ordering::Acquire);
        self.locked_local.store(now, Ordering::Release);
        if let Some(ref h) = *self.hook.lock() {
            h.set_locked_local(now);
        }
        if now {
            self.return_to_local(None);
        }
    }

    fn trigger_download_and_copy(&self, owner: HWND) {
        let app = GLOBAL_APP.lock().clone();
        if let Some(app) = app {
            app.run_fallback_download(owner, None, true);
        }
    }

    fn trigger_download_to_folder(&self, owner: HWND) {
        if let Some(folder) = pick_folder_dialog(owner) {
            let app = GLOBAL_APP.lock().clone();
            if let Some(app) = app {
                app.run_fallback_download(owner, Some(folder), false);
            }
        }
    }

    fn reconnect_now(&self) {
        if let Some(ref d) = *self.discovery.lock() {
            d.trigger_broadcast();
        }
        if let Some(ref n) = *self.net.lock() {
            n.reconnect_now();
        }
    }

    fn open_log(&self) {
        if let Some(path) = log::flush_to_file() {
            win::open_file_in_shell(&path);
        }
    }

    fn on_display_change(&self) {
        self.layout.lock().refresh_local_monitors();
        self.injector.refresh_desktop();
        privacy::refresh_bounds();
        let mask = self.layout.lock().neighbor_mask(self.local_node_id);
        if let Some(ref h) = *self.hook.lock() {
            h.refresh_desktop(mask);
        }
        let cfg = self.config.lock().clone();
        let hello = Message::Hello {
            is_ack: true,
            version: PROTO_VERSION,
            caps: CAP_ALL,
            node_id: self.local_node_id,
            name: cfg.local_name,
            ctrl_port: cfg.ctrl_port,
            data_port: cfg.data_port,
            monitors: enum_local_monitors(),
        };
        if let Some(ref net) = *self.net.lock() {
            net.broadcast_ctrl(&hello);
        }
    }

    fn on_power_suspend(&self) {
        self.disable_local_privacy();
        self.return_to_local(None);
        self.injector.release_all();
        if let Some(ref net) = *self.net.lock() {
            net.broadcast_ctrl(&Message::SpecialAction {
                action: 4,
                param: 0,
            });
        }
    }

    fn on_power_resume(&self) {
        if let Some(ref h) = *self.hook.lock() {
            h.reinstall_hooks();
        }
        self.reconnect_now();
    }

    fn on_shutdown(&self) {
        self.disable_local_privacy();
        self.return_to_local(None);
        self.injector.release_all();
        self.injector.destroy_sw_cursor();
        if let Some(ref h) = *self.hook.lock() {
            h.stop();
        }
        if let Some(ref w) = *self.webui.lock() {
            w.stop();
        }
        if let Some(ref d) = *self.discovery.lock() {
            d.stop();
        }
        if let Some(ref n) = *self.net.lock() {
            n.stop();
        }
        monitor::destroy_clipboard_window();
        destroy_tray_window();
    }

    fn fetch_remote_screen(
        &self,
        peer_id: NodeId,
        monitor_idx: u8,
        max_width: u16,
        quality: u8,
        last_hash: u64,
    ) -> Option<CapturedScreenFrame> {
        let mut sess = self.acquire_data_session(peer_id, 4000)?;
        let req = Message::ScreenReq {
            monitor_idx,
            max_width,
            quality,
            last_hash,
        };
        let resp = match sess.request(&req) {
            Some(r) => {
                if matches!(r, Message::ScreenFrame { .. }) {
                    self.release_data_session(peer_id, sess);
                }
                r
            }
            None => {
                // Retry once on fresh connection if pooled socket closed
                let mut sess2 = self.net.lock().clone()?.open_data_session(peer_id, 4000)?;
                let r = sess2.request(&req)?;
                if matches!(r, Message::ScreenFrame { .. }) {
                    self.release_data_session(peer_id, sess2);
                }
                r
            }
        };
        match resp {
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
            } => Some(CapturedScreenFrame {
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
            }),
            _ => None,
        }
    }

    fn send_remote_input(&self, peer_id: NodeId, cmd: RemoteInputCmd) -> bool {
        perf::record_input_event();
        let msg = match cmd {
            RemoteInputCmd::AbsMouse {
                norm_x,
                norm_y,
                monitor_idx,
            } => Message::RemoteAbsMouse {
                norm_x,
                norm_y,
                monitor_idx,
            },
            RemoteInputCmd::Button { button, down } => Message::MouseButton { button, down },
            RemoteInputCmd::Wheel { horizontal, delta } => {
                Message::MouseWheel { horizontal, delta }
            }
            RemoteInputCmd::Key {
                scancode,
                extended,
                up,
            } => Message::Key {
                scancode,
                extended,
                up,
            },
            RemoteInputCmd::ReleaseAll => Message::Leave { reason: 1 },
            RemoteInputCmd::Sas => Message::SpecialAction {
                action: 1,
                param: 0,
            },
            RemoteInputCmd::PrivacyScreen { enabled } => Message::SpecialAction {
                action: 5,
                param: u64::from(enabled),
            },
        };
        let net = self.net.lock().clone();
        net.map(|n| n.send_ctrl(peer_id, msg)).unwrap_or(false)
    }

    fn push_file_stream(
        &self,
        peer_id: NodeId,
        file_name: &str,
        total_size: u64,
        read_chunk: &mut dyn FnMut(&mut [u8]) -> Option<usize>,
    ) -> Option<String> {
        let clean_name = file_name.replace('/', "\\");
        let base_only = clean_name.rsplit('\\').next().unwrap_or(&clean_name);
        if !is_safe_rel_path(base_only) {
            return None;
        }
        let mut sess = self.net.lock().clone()?.open_data_session(peer_id, 30_000)?;
        let transfer_id = self.next_xfer_id.fetch_add(1, Ordering::Relaxed);
        let pname = self.peer_display_name(peer_id);
        let rec_id = self.push_transfer_record(TransferRecord {
            id: 0,
            peer_name: pname,
            file_name: String::from(base_only),
            total_bytes: total_size,
            done_bytes: 0,
            is_upload: true,
            status: 0,
            speed_bps: 0,
            saved_path: String::new(),
        });

        if !sess.send(&Message::FilePushBegin {
            transfer_id,
            rel_path: String::from(base_only),
            total_size,
        }) {
            self.update_transfer_progress(rec_id, 0, 0, 2);
            return None;
        }

        let mut hasher = Sha256::new()?;
        let mut buf = alloc::vec![0u8; 512 * 1024];
        let mut offset: u64 = 0;
        let start_ms = win::tick_ms();
        let compressible = should_compress_ext(base_only);

        while offset < total_size {
            let want = ((total_size - offset) as usize).min(buf.len());
            let got = match read_chunk(&mut buf[..want]) {
                Some(n) if n > 0 => n,
                _ => {
                    self.update_transfer_progress(rec_id, offset, 0, 2);
                    return None;
                }
            };
            hasher.update(&buf[..got]);
            let (compressed, payload) = if compressible && got >= 1024 {
                match compress_xpress_huff(&buf[..got]) {
                    Some(c) if c.len() + 64 < got => (true, c),
                    _ => (false, buf[..got].to_vec()),
                }
            } else {
                (false, buf[..got].to_vec())
            };
            if !sess.send(&Message::FilePushChunk {
                transfer_id,
                offset,
                compressed,
                data: payload,
            }) {
                self.update_transfer_progress(rec_id, offset, 0, 2);
                return None;
            }
            offset += got as u64;
            let dt = win::tick_ms().saturating_sub(start_ms).max(1);
            let spd = win::mul_div_u64(offset, 1000, dt);
            self.update_transfer_progress(rec_id, offset, spd, 0);
        }

        let digest = hasher.finalize();
        let ack = sess.request(&Message::FilePushEnd {
            transfer_id,
            sha256: digest,
        });
        let dt = win::tick_ms().saturating_sub(start_ms).max(1);
        let spd = win::mul_div_u64(offset, 1000, dt);
        match ack {
            Some(Message::FilePushAck {
                ok: true,
                saved_path,
                ..
            }) => {
                self.update_transfer_progress(rec_id, offset, spd, 1);
                if let Some(r) = self.transfers.lock().iter_mut().find(|x| x.id == rec_id) {
                    r.saved_path = saved_path.clone();
                }
                Some(saved_path)
            }
            _ => {
                self.update_transfer_progress(rec_id, offset, spd, 2);
                None
            }
        }
    }

    fn get_transfer_history(&self) -> Vec<TransferRecord> {
        self.transfers.lock().clone()
    }

    fn get_clipboard_preview(&self) -> ClipboardPreview {
        self.clip_preview.lock().clone()
    }

    fn push_text_clipboard(&self, peer_id: Option<NodeId>, text: &str) -> bool {
        let wide = wstr::to_wide(text);
        let mut raw = Vec::with_capacity(wide.len() * 2);
        for u in wide {
            raw.extend_from_slice(&u.to_le_bytes());
        }
        let hash = sha256(&raw);
        let size = raw.len() as u64;
        let (compressed, inline_payload) = if raw.len() <= INLINE_TEXT_LIMIT {
            match compress_xpress_huff(&raw) {
                Some(c) if c.len() < raw.len() => (true, Some(c)),
                _ => (false, Some(raw.clone())),
            }
        } else {
            (false, None)
        };
        let seq = set_synthetic_text_snapshot(raw);
        let formats = alloc::vec![ClipFormatDesc {
            format_id: 13, // CF_UNICODETEXT
            name: String::from(FMT_NAME_TEXT),
            size,
            hash,
            compressed,
            inline_payload,
        }];
        let local_name = self.config.lock().local_name.clone();
        self.update_clip_preview_from_formats(&local_name, &formats);

        let offer = Message::ClipOffer {
            origin: self.local_node_id,
            seq,
            timestamp: win::unix_time_secs(),
            offer_id: 0,
            is_cut: false,
            formats,
        };
        let net = self.net.lock().clone();
        if let Some(net) = net {
            if let Some(pid) = peer_id {
                return net.send_ctrl(pid, offer);
            } else {
                net.broadcast_ctrl(&offer);
                return true;
            }
        }
        false
    }

    fn get_perf_telemetry(&self, remote_peer: Option<NodeId>) -> (PerfSnapshot, Option<PerfSnapshot>) {
        let local = perf::sample_local_perf();
        let remote = remote_peer.and_then(|pid| {
            let mut sess = self.acquire_data_session(pid, 2000)?;
            let resp = match sess.request(&Message::TelemetryReq) {
                Some(r) => {
                    if matches!(r, Message::TelemetryResp { .. }) {
                        self.release_data_session(pid, sess);
                    }
                    r
                }
                None => {
                    let mut sess2 = self.net.lock().clone()?.open_data_session(pid, 2000)?;
                    let r = sess2.request(&Message::TelemetryReq)?;
                    if matches!(r, Message::TelemetryResp { .. }) {
                        self.release_data_session(pid, sess2);
                    }
                    r
                }
            };
            match resp {
                Message::TelemetryResp { snap } => Some(snap),
                _ => None,
            }
        });
        (local, remote)
    }

    fn start_remote_stream(
        &self,
        peer_id: NodeId,
        cfg: StreamConfig,
        on_frame: Arc<dyn Fn(VideoFramePacket) -> bool + Send + Sync>,
    ) -> Option<Arc<dyn RemoteStreamControl>> {
        let net = self.net.lock().clone()?;
        let mut sess = net.open_data_session(peer_id, 5000)?;
        // Infinite read timeout so static desktop streams stay alive indefinitely until closed
        sess.set_timeouts(0, 5000);
        if !sess.send(&Message::StreamStart {
            monitor_idx: cfg.monitor_idx,
            max_width: cfg.max_width,
            bitrate_kbps: cfg.bitrate_kbps,
            fps: cfg.fps,
            codec: cfg.codec,
        }) {
            return None;
        }
        let (mut reader, writer) = sess.split();
        let stopped = Arc::new(AtomicBool::new(false));
        let ctrl = Arc::new(ActiveStreamCtrl {
            writer: SrwLock::new(writer),
            stopped: stopped.clone(),
        });

        *self.active_viewer_cb.lock() = Some((peer_id, on_frame.clone()));
        let app_ref = GLOBAL_APP.lock().clone();
        let ctrl_r = ctrl.clone();
        let _ = thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                let Some(msg) = reader.recv() else {
                    break;
                };
                if let Message::VideoFrame {
                    codec,
                    flags,
                    width,
                    height,
                    encode_us,
                    seq,
                    data,
                } = msg
                {
                    let rtt_us = net.peer_rtt_us(peer_id);
                    let keep_going = on_frame(VideoFramePacket {
                        codec,
                        flags,
                        width,
                        height,
                        encode_us,
                        seq,
                        rtt_us,
                        data,
                    });
                    if !keep_going {
                        break;
                    }
                } else if let Message::Error { code, .. } = msg {
                    let _ = on_frame(VideoFramePacket {
                        codec: 0xFD,
                        flags: if code == 403 { 1 } else { 2 },
                        width: 0,
                        height: 0,
                        encode_us: 0,
                        seq: 0,
                        rtt_us: 0,
                        data: Vec::new(),
                    });
                    break;
                }
            }
            if let Some(ref a) = app_ref {
                let mut g = a.active_viewer_cb.lock();
                if let Some((vp, _)) = *g {
                    if vp == peer_id {
                        *g = None;
                    }
                }
            }
            ctrl_r.stop();
            // Notify WebSocket callback of clean remote stream termination (codec 0xFF sentinel)
            let _ = on_frame(VideoFramePacket {
                codec: 0xFF,
                flags: 0,
                width: 0,
                height: 0,
                encode_us: 0,
                seq: 0,
                rtt_us: 0,
                data: Vec::new(),
            });
        });

        Some(ctrl)
    }
}

struct ActiveStreamCtrl {
    writer: SrwLock<DataWriter>,
    stopped: Arc<AtomicBool>,
}

impl RemoteStreamControl for ActiveStreamCtrl {
    fn reconfigure(&self, cfg: StreamConfig) {
        if self.stopped.load(Ordering::Acquire) {
            return;
        }
        let _ = self.writer.lock().send(&Message::StreamStart {
            monitor_idx: cfg.monitor_idx,
            max_width: cfg.max_width,
            bitrate_kbps: cfg.bitrate_kbps,
            fps: cfg.fps,
            codec: cfg.codec,
        });
    }

    fn request_keyframe(&self) {
        if self.stopped.load(Ordering::Acquire) {
            return;
        }
        let _ = self.writer.lock().send(&Message::StreamKeyframe);
    }

    fn stop(&self) {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut w = self.writer.lock();
        let _ = w.send(&Message::StreamStop);
        w.shutdown();
    }
}

impl App {
    /// Host-side low-latency push streaming loop (DXGI GPU Capture + Media Foundation H.264 MFT,
    /// with seamless fallback to GDI DIBSection and JPEG push streaming).
    fn disable_local_privacy(&self) {
        let owner = self.privacy_owner.lock().take();
        if privacy::is_active() || owner.is_some() {
            privacy::set_enabled(false);
            if let Some(pid) = owner {
                if let Some(ref net) = *self.net.lock() {
                    net.send_ctrl(pid, Message::SpecialAction { action: 6, param: 0 });
                }
            }
        }
    }

    fn clear_privacy_if_owned_by(&self, peer_id: NodeId) {
        let owned = {
            let mut g = self.privacy_owner.lock();
            if *g == Some(peer_id) {
                *g = None;
                true
            } else {
                false
            }
        };
        if owned {
            privacy::set_enabled(false);
            if let Some(ref net) = *self.net.lock() {
                net.send_ctrl(peer_id, Message::SpecialAction { action: 6, param: 0 });
            }
        }
    }

    #[inline(never)]
    fn run_video_push_stream(&self, peer_id: NodeId, session: &mut DataSession, mut cfg: StreamConfig) {
        // Automatic safety fail-safe: always dismiss remote privacy curtain when stream ends
        struct PrivacyStreamGuard<'a>(&'a App, NodeId);
        impl Drop for PrivacyStreamGuard<'_> {
            fn drop(&mut self) {
                self.0.clear_privacy_if_owned_by(self.1);
            }
        }
        let _privacy_guard = PrivacyStreamGuard(self, peer_id);

        // Bound TCP send buffer to prevent bufferbloat while preserving full 60 FPS throughput
        session.set_sndbuf(256 * 1024);
        session.set_timeouts(10_000, 5_000);

        let mut seq: u32 = 0;
        let mut force_key = true;
        let mut need_init = true;
        let mut capturer: Option<ScreenCapturer> = None;
        let mut encoder: Option<MfH264Encoder> = None;
        let mut nv12_buf: Vec<u8> = Vec::new();
        let mut last_jpeg_hash: u64 = 0;

        loop {
            if !self.is_peer_allowed_to_control_me(peer_id) {
                break;
            }
            // Non-blocking check for live StreamStop / StreamKeyframe / StreamStart reconfigure
            while session.has_readable_data(0) {
                match session.recv() {
                    Some(Message::StreamStop) | None => return,
                    Some(Message::StreamKeyframe) => {
                        force_key = true;
                        last_jpeg_hash = 0;
                    }
                    Some(Message::StreamStart {
                        monitor_idx,
                        max_width,
                        bitrate_kbps,
                        fps,
                        codec,
                    }) => {
                        cfg = StreamConfig {
                            monitor_idx,
                            max_width,
                            bitrate_kbps,
                            fps,
                            codec,
                        };
                        need_init = true;
                        force_key = true;
                        last_jpeg_hash = 0;
                    }
                    Some(_) => {}
                }
            }

            let fps = cfg.fps.clamp(10, 60) as u64;
            let frame_ms = (1000 / fps).max(16);
            let t_loop = win::tick_ms();

            if need_init {
                need_init = false;
                encoder = None;
                capturer = None;
                if cfg.codec >= 1 {
                    if let Some(cap) = ScreenCapturer::new(cfg.monitor_idx, cfg.max_width) {
                        let enc = MfH264Encoder::new(
                            cap.enc_w,
                            cap.enc_h,
                            fps as u32,
                            cfg.bitrate_kbps.clamp(500, 25_000),
                        );
                        if enc.is_some() {
                            nv12_buf.resize(cap.nv12_len(), 0);
                            capturer = Some(cap);
                            encoder = enc;
                        }
                    }
                }
            }

            if let (Some(cap), Some(enc)) = (capturer.as_mut(), encoder.as_mut()) {
                let t0 = win::now_us();
                let wait_ms = if force_key { 0 } else { (frame_ms as u32).min(20) };
                if cap.capture_nv12(wait_ms, force_key, &mut nv12_buf) {
                    if let Some(pkt) = enc.encode_nv12(&nv12_buf, force_key) {
                        let enc_us = win::now_us().saturating_sub(t0) as u32;
                        perf::record_encode_us(enc_us);
                        if pkt.is_keyframe {
                            force_key = false;
                        }
                        let codec_id = if enc.is_hardware { 2 } else { 1 };
                        let flags = (pkt.is_keyframe as u8)
                            | ((cap.is_dxgi as u8) << 1)
                            | ((privacy::is_active() as u8) << 2);
                        seq = seq.wrapping_add(1);
                        let msg = Message::VideoFrame {
                            codec: codec_id,
                            flags,
                            width: cap.enc_w as u16,
                            height: cap.enc_h as u16,
                            encode_us: enc_us,
                            seq,
                            data: pkt.data,
                        };
                        if !session.send(&msg) {
                            return;
                        }
                    } else if force_key {
                        // Async HW MFT priming first frame: immediately pump one more frame
                        continue;
                    }
                }
            } else {
                // JPEG push fallback (still zero 1-RTT stall!)
                let q = if cfg.bitrate_kbps >= 9000 {
                    82
                } else if cfg.bitrate_kbps >= 4500 {
                    70
                } else {
                    58
                };
                if let Some(f) = capture_monitor_jpeg(
                    cfg.monitor_idx,
                    cfg.max_width,
                    q,
                    if force_key { 0 } else { last_jpeg_hash },
                ) {
                    last_jpeg_hash = f.frame_hash;
                    if !f.unchanged {
                        force_key = false;
                        seq = seq.wrapping_add(1);
                        let msg = Message::VideoFrame {
                            codec: 0,
                            flags: 1 | ((privacy::is_active() as u8) << 2),
                            width: f.width,
                            height: f.height,
                            encode_us: f.encode_us,
                            seq,
                            data: f.jpeg_data,
                        };
                        if !session.send(&msg) {
                            return;
                        }
                    }
                }
            }

            let spent = win::tick_ms().saturating_sub(t_loop);
            if spent < frame_ms {
                let rem = (frame_ms - spent) as u32;
                // Wait on socket readability so Stop/Reconfig wakes us instantly instead of sleeping blindly!
                if !session.has_readable_data(rem) {
                    // Normal pacing interval elapsed
                }
            }
        }
    }
}

static GLOBAL_APP: SrwLock<Option<Arc<App>>> = SrwLock::new(None);
static SHUTDOWN_CALLBACK: SrwLock<Option<fn()>> = SrwLock::new(None);

/// Register a callback invoked when the user exits via the SlimKVM tray menu (e.g. to quit Tauri).
pub fn set_shutdown_callback(cb: fn()) {
    *SHUTDOWN_CALLBACK.lock() = Some(cb);
}

/// Main application entry loop (must run on STA UI thread after OleInitialize).
pub fn run() {
    let Some(app) = App::init() else {
        return;
    };
    *GLOBAL_APP.lock() = Some(app.clone());

    let mut msg: MSG = unsafe { core::mem::zeroed() };
    while unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    app.on_shutdown();
    *GLOBAL_APP.lock() = None;
    if let Some(cb) = *SHUTDOWN_CALLBACK.lock() {
        cb();
    }
}
